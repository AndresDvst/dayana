//! El ejecutor del controlador de voz (F3-U07b): el `select!` y las órdenes de `voice_loop::step`.

use std::collections::{HashMap, VecDeque};
use std::future::{Future, pending};
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Instant;

use tokio::sync::oneshot::error::RecvError;
use tokio::sync::{mpsc, watch};
use tokio::task::{Id, JoinSet};
use tokio::time::MissedTickBehavior;
use tokio_util::sync::CancellationToken;

use super::capture::{self, AudioConfig, AudioEvent, AudioThread, EVENT_CHANNEL, Pieces};
use super::stt::fallback::Fallback;
use super::stt::{Heard, SttError};
use super::tts::{SpeakEvent, Speaker, sentences};
use super::voice_loop::{
    Command, Event, LockState, Phase, ReplyError, VoiceApproval, VoiceLoop, step,
};
use super::{Controller, LauncherFactory, TICK, VoiceError, needs_tick, voice_state};
use crate::agent::{TurnChannel, TurnError};
use crate::daemon::{Reply, Request, TurnSlot, VoiceLink, VoiceState, enqueue};
use crate::policy::approval::{ApprovalId, ApprovalKind, ApprovalView, Approvals, ApprovedBy};
use dayana_common::{cut_chars, is_unsafe_char};

/// Tope de la causa de un pánico del hilo de audio en el registro.
const PANIC_CAUSE_CHARS: usize = 200;

/// Lo que devuelve el transcriptor al acabar su tarea: él mismo y, si era una transcripción, su
/// número de turno y lo oído.
type SttResult = Option<(u64, Result<Heard, SttError>)>;
type SttJob = Pin<Box<dyn Future<Output = (Fallback, SttResult)> + Send>>;
type ReplyJoin = (u64, Result<Reply, RecvError>);

/// Lo que despierta al controlador.
enum Got {
    Event(Event),
    Stt(Fallback, SttResult),
    AudioGone,
    Shutdown,
}

/// El cuerpo de `Controller::run`.
pub(super) async fn run(c: Controller) -> Result<(), VoiceError> {
    let (mut x, pieces) = Exec::new(c);
    x.spawn(pieces).map_err(VoiceError::Audio)?;
    // Los valores de partida (TD B3: `Lock` siempre al arrancar).
    let lock = *x.lock.borrow_and_update();
    x.handle(Event::Lock(lock)).await;
    let approval = voice_approval(x.approval.borrow_and_update().as_ref());
    x.handle(Event::Approval(approval)).await;
    let muted = *x.muted.borrow_and_update();
    x.handle(Event::Muted(muted)).await;
    if x.gone {
        x.stop_voice().await;
        return Ok(());
    }

    let mut tick = tokio::time::interval(TICK);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        let ticking = needs_tick(x.lp.phase());
        let got = tokio::select! {
            () = x.shutdown.cancelled() => Got::Shutdown,
            ev = recv_audio(&mut x.events) => match ev {
                Some(ev) => Got::Event(audio_event(ev)),
                None => Got::AudioGone,
            },
            (stt, out) = finish(&mut x.stt_job) => Got::Stt(stt, out),
            Some(joined) = x.replies.join_next_with_id(), if !x.replies.is_empty() => match joined {
                Ok((id, (turn, reply))) => {
                    x.reply_turns.remove(&id);
                    Got::Event(x.reply(turn, reply))
                }
                Err(e) => match x.reply_turns.remove(&e.id()) {
                    // La máquina no se queda en `Thinking` esperando un `Reply` que no llegará.
                    Some(turn) => {
                        tracing::error!("voz: la espera de la respuesta del turno cayó: {e}");
                        // Como en `reply`: no queda una petición propia vieja (SF MEDIO, ronda 2).
                        if x.own.as_ref().is_some_and(|(own, _)| *own == turn) {
                            x.own = None;
                        }
                        Got::Event(Event::Reply { turn, result: Err(ReplyError::Cancelled) })
                    }
                    None => {
                        tracing::error!("voz: la espera de una respuesta sin turno cayó: {e}");
                        continue;
                    }
                },
            },
            ev = recv_or_pending(&mut x.speak_events) => match x.speak_event(ev) {
                Some(ev) => Got::Event(ev),
                None => continue,
            },
            () = changed(&mut x.cancel) => Got::Event(Event::Cancel),
            () = changed(&mut x.muted) => Got::Event(Event::Muted(*x.muted.borrow_and_update())),
            () = changed(&mut x.approval) => Got::Event(Event::Approval(voice_approval(
                x.approval.borrow_and_update().as_ref(),
            ))),
            r = x.lock.changed(), if x.lock_open => match r {
                Ok(()) => Got::Event(Event::Lock(*x.lock.borrow_and_update())),
                Err(_) => {
                    // Falla cerrado (SF ALTO 1): sin fuente no se sabe si la pantalla sigue
                    // desbloqueada, así que no se aprueba por voz.
                    tracing::warn!("voz: la fuente de bloqueo se cerró; aprobaciones por voz desactivadas");
                    x.lock_open = false;
                    Got::Event(Event::Lock(LockState::Unknown))
                }
            },
            _ = tick.tick(), if ticking => {
                // Sin texto; las pruebas lo cuentan para ver que el reposo no gasta CPU (CC-01).
                tracing::trace!("voz: tick");
                Got::Event(Event::Tick)
            }
        };
        match got {
            Got::Event(ev) => x.handle(ev).await,
            Got::Stt(stt, out) => {
                x.stt_job = None;
                x.stt = Some(stt);
                if let Some((turn, result)) = out {
                    tracing::debug!(marca = "texto", "voz: latencia");
                    x.handle(Event::Heard { turn, result }).await;
                }
            }
            Got::AudioGone => {
                // Un pánico en el detector o en el VAD mata el hilo (SF MEDIO 2 de U02): no es una
                // parada pedida. Se recoge el hilo, ya terminado, para saber la causa.
                x.events = None;
                let cause = match x.thread.take() {
                    Some(thread) => stop_thread(thread)
                        .await
                        .err()
                        .unwrap_or_else(|| "terminó sin pedirlo".to_owned()),
                    None => "sin hilo".to_owned(),
                };
                x.audio_gone(&cause);
            }
            Got::Shutdown => {
                x.close().await;
                return Ok(());
            }
        }
        if x.gone {
            x.stop_voice().await;
            return Ok(());
        }
    }
}

impl Exec {
    /// El estado de partida, sin hilo de audio: las piezas vuelven aparte para lanzarlo.
    fn new(c: Controller) -> (Exec, Pieces) {
        let Controller {
            launcher,
            pieces,
            audio,
            stt,
            speaker,
            speak_events,
            link,
            approvals,
            queue,
            slot,
            shutdown,
            lock,
        } = c;
        let x = Exec {
            // `stt = local` (o sin clave del remoto): «Dayana» arranca el ayudante.
            lp: VoiceLoop::new(!stt.has_remote()),
            launcher,
            audio,
            thread: None,
            events: None,
            pieces: None,
            stt: Some(stt),
            stt_job: None,
            speaker,
            speak_events,
            sentences: Vec::new(),
            muted: link.muted(),
            cancel: link.cancelled(),
            approval: approvals.watch(),
            link,
            approvals,
            queue,
            slot,
            shutdown,
            lock,
            lock_open: true,
            own: None,
            replies: JoinSet::new(),
            reply_turns: HashMap::new(),
            queued: VecDeque::new(),
            gone: false,
        };
        (x, pieces)
    }
}

/// El estado de trabajo del controlador.
struct Exec {
    lp: VoiceLoop,
    launcher: LauncherFactory,
    audio: AudioConfig,
    thread: Option<AudioThread>,
    /// Uno por hilo lanzado: `None` del canal es el hilo caído.
    events: Option<mpsc::Receiver<AudioEvent>>,
    /// Las piezas guardadas con el micrófono cerrado.
    pieces: Option<Pieces>,
    /// Libre, o dentro de `stt_job` mientras trabaja: el `&mut Fallback` no se comparte.
    stt: Option<Fallback>,
    stt_job: Option<(CancellationToken, SttJob)>,
    speaker: Box<dyn Speaker>,
    speak_events: mpsc::Receiver<SpeakEvent>,
    /// Las frases del último `Speak`, para traducir `SentenceStarted(i)`.
    sentences: Vec<String>,
    muted: watch::Receiver<bool>,
    cancel: watch::Receiver<()>,
    approval: watch::Receiver<Option<ApprovalView>>,
    link: Arc<VoiceLink>,
    approvals: Arc<Approvals>,
    queue: mpsc::Sender<Request>,
    slot: Arc<TurnSlot>,
    shutdown: CancellationToken,
    lock: watch::Receiver<LockState>,
    lock_open: bool,
    /// La última petición propia encolada: su número y su token.
    own: Option<(u64, CancellationToken)>,
    /// Una espera por cada `Enqueue` aceptado: cada uno da su `Reply`, también cancelado.
    replies: JoinSet<ReplyJoin>,
    /// El turno de cada espera, para dar su `Reply` aunque la tarea caiga.
    reply_turns: HashMap<Id, u64>,
    /// Los eventos que nacen al ejecutar órdenes (`Enqueued`): van tras la tanda en curso.
    queued: VecDeque<Event>,
    /// El hilo de audio no se puede volver a lanzar: la voz se para y `run` termina.
    gone: bool,
}

/// Con SIGTERM, `serve` suelta este futuro sin pasar por `close` (R MEDIO 2): el hilo de audio se
/// para aquí, y con él `pw-record`. El ayudante y piper caen con su propio `Drop` (`kill_on_drop`).
impl Drop for Exec {
    fn drop(&mut self) {
        // Bloquea como mucho ~2 s (recoger `pw-record`); solo pasa al cerrarse el demonio.
        if let Some(thread) = self.thread.take()
            && let Err(cause) = thread.stop()
        {
            tracing::error!(
                "voz: el hilo de audio se cayó al pararlo: {}",
                panic_cause(&*cause)
            );
        }
    }
}

impl Exec {
    async fn handle(&mut self, event: Event) {
        self.queued.push_back(event);
        while let Some(event) = self.queued.pop_front() {
            for cmd in step(&mut self.lp, Instant::now(), event) {
                self.exec(cmd).await;
                if self.gone {
                    return;
                }
            }
        }
    }

    async fn exec(&mut self, cmd: Command) {
        match cmd {
            Command::SetMode(mode) => {
                if let Some(thread) = &self.thread
                    && let Err(e) = thread.set_mode(mode)
                {
                    // El hilo murió: lo dice el cierre de su canal de eventos.
                    tracing::debug!("voz: el hilo de audio no recibe el modo: {e}");
                }
            }
            Command::Beep => {
                if let Err(e) = self.speaker.beep().await {
                    tracing::warn!("voz: el pitido falló: {e}");
                }
            }
            Command::StartHelper => {
                self.chain(false, |mut stt, _, out| async move {
                    if let Err(e) = stt.start().await {
                        tracing::warn!("voz: no se pudo arrancar el Whisper local: {e}");
                    }
                    (stt, out)
                });
            }
            Command::ReleaseHelpers => {
                self.release_stt();
                self.speaker.release().await;
                self.drain_speech();
            }
            Command::Transcribe {
                audio,
                local_only,
                turn,
            } => {
                let chained = self.chain(true, move |mut stt, cancel, _| async move {
                    // CC-10.1: el «sí / no» nunca va al `Fallback`, solo al local.
                    let heard = if local_only {
                        stt.local_only(&audio.0, &cancel).await
                    } else {
                        stt.transcribe(&audio.0, &cancel).await
                    };
                    (stt, Some((turn, heard)))
                });
                if !chained {
                    let result = Err(SttError::Helper("el transcriptor no está".into()));
                    self.queued.push_back(Event::Heard { turn, result });
                }
            }
            Command::Enqueue {
                text,
                new_session,
                turn,
            } => {
                let result = enqueue(
                    &self.queue,
                    &self.shutdown,
                    &text,
                    new_session,
                    TurnChannel::Voice,
                )
                .map(|(reply, token)| {
                    self.own = Some((turn, token));
                    // Un `Cancel()` de antes de esta orden no la corta.
                    self.cancel = self.link.cancelled();
                    let task = self.replies.spawn(async move { (turn, reply.await) });
                    self.reply_turns.insert(task.id(), turn);
                });
                self.queued.push_back(Event::Enqueued { turn, result });
            }
            Command::CancelOwn { turn } => {
                if let Some((own, token)) = &self.own
                    && *own == turn
                {
                    token.cancel();
                }
            }
            Command::CancelTurnSlot => {
                if !self.slot.cancel() {
                    tracing::debug!("voz: «para» sin turno en curso");
                }
            }
            Command::Speak(text) => {
                self.sentences = sentences(&text);
                // Un fallo de Piper no da `SpeechDone`: la pregunta muda no cuenta como oída.
                if let Err(e) = self.speaker.speak(self.sentences.clone()).await {
                    tracing::warn!("voz: no se pudo hablar: {e}");
                }
            }
            Command::StopSpeaking => {
                tracing::debug!(marca = "para", "voz: latencia");
                self.speaker.stop().await;
                self.drain_speech();
            }
            Command::PublishState(phase) => {
                self.link.set_state(voice_state(phase));
                // Al volver al reposo, la transcripción deja de estar en el bus (SEC M2 de U07a).
                if matches!(phase, Phase::Idle | Phase::Deaf) {
                    self.link.set_transcript("");
                }
            }
            Command::PublishTranscript(text) => self.link.set_transcript(&text),
            Command::Answer { id, approve } => self.answer(id, approve),
            Command::CloseMic => self.close_mic().await,
            Command::OpenMic => self.open_mic(),
        }
    }

    /// Encadena una tarea del transcriptor tras la que esté en curso (con `cancel_prev`, cortándola
    /// antes). `then` recibe el transcriptor, su token y el resultado de la anterior. `false` si no
    /// hay transcriptor (no debería pasar: sale de toda tarea que acaba).
    fn chain<F, Fut>(&mut self, cancel_prev: bool, then: F) -> bool
    where
        F: FnOnce(Fallback, CancellationToken, SttResult) -> Fut + Send + 'static,
        Fut: Future<Output = (Fallback, SttResult)> + Send + 'static,
    {
        let prev: SttJob = match (self.stt.take(), self.stt_job.take()) {
            (Some(stt), _) => Box::pin(std::future::ready((stt, None))),
            (None, Some((token, job))) => {
                if cancel_prev {
                    token.cancel();
                }
                job
            }
            (None, None) => {
                debug_assert!(self.stt.is_some(), "voz: transcriptor perdido");
                tracing::error!("voz: el transcriptor no está; la orden se descarta");
                return false;
            }
        };
        let token = CancellationToken::new();
        let cancel = token.clone();
        self.stt_job = Some((
            token,
            Box::pin(async move {
                let (stt, out) = prev.await;
                then(stt, cancel, out).await
            }),
        ));
        true
    }

    /// Corta lo que esté en curso y suelta el ayudante (CC-01.3). Lo cortado ya es rezagado.
    fn release_stt(&mut self) {
        self.chain(true, |mut stt, _, out| async move {
            stt.release().await;
            (stt, out)
        });
    }

    /// El hilo de audio cayó o no se puede relanzar: un solo `error!`, y `run` para la voz.
    fn audio_gone(&mut self, cause: &str) {
        tracing::error!("voz: el hilo de audio se cayó ({cause}); la voz queda parada");
        self.gone = true;
    }

    /// Tras `audio_gone`: suelta el ayudante y piper y publica el reposo. El modo texto sigue.
    async fn stop_voice(&mut self) {
        self.close().await;
        self.link.set_state(VoiceState::Idle);
        self.link.set_transcript("");
    }

    /// Contrato de U05 (SF M6): tras `stop` o `release`, lo que quedó en el canal es del habla cortada.
    fn drain_speech(&mut self) {
        while self.speak_events.try_recv().is_ok() {}
    }

    fn speak_event(&mut self, ev: SpeakEvent) -> Option<Event> {
        match ev {
            SpeakEvent::SentenceStarted(i) => {
                if i == 0 {
                    tracing::debug!(marca = "primera frase", "voz: latencia");
                }
                let sentence = self.sentences.get(i).cloned();
                if sentence.is_none() {
                    tracing::debug!(i, "voz: frase fuera de la tanda actual");
                }
                sentence.map(Event::SentenceStarted)
            }
            SpeakEvent::Done => Some(Event::SpeechDone),
        }
    }

    fn reply(&mut self, turn: u64, reply: Result<Reply, RecvError>) -> Event {
        tracing::debug!(marca = "respuesta", "voz: latencia");
        if self.own.as_ref().is_some_and(|(own, _)| *own == turn) {
            self.own = None;
        }
        let result = match reply {
            Ok(Ok((_, text))) => Ok(text),
            Ok(Err(TurnError::Cancelled)) => Err(ReplyError::Cancelled),
            Ok(Err(e)) => Err(ReplyError::Other(e.to_string())),
            Err(_) => {
                // El trabajador soltó la petición sin responder: solo debería pasar al cerrarse.
                if self.shutdown.is_cancelled() {
                    tracing::debug!("voz: la petición de voz se quedó sin respuesta al cerrar");
                } else {
                    tracing::warn!("voz: el trabajador soltó la petición de voz sin responder");
                }
                Err(ReplyError::Cancelled)
            }
        };
        Event::Reply { turn, result }
    }

    /// Tercera capa de RF-05.4, además de `may_answer` y `authorize`: la voz nunca contesta un `sudo`.
    fn answer(&self, id: ApprovalId, approve: bool) {
        let kind = self
            .approval
            .borrow()
            .as_ref()
            .filter(|v| v.id == id)
            .map(|v| v.kind);
        match kind {
            Some(ApprovalKind::Normal) => {
                if !self.approvals.answer(id, ApprovedBy::Voice, approve) {
                    tracing::warn!(id = id.get(), "voz: la aprobación no aceptó la respuesta");
                }
            }
            Some(ApprovalKind::Sudo) => {
                tracing::warn!("voz: una aprobación de sudo no se contesta por voz");
            }
            None => tracing::warn!(id = id.get(), "voz: la aprobación ya no está pendiente"),
        }
    }

    fn spawn(&mut self, pieces: Pieces) -> io::Result<()> {
        let (tx, rx) = mpsc::channel(EVENT_CHANNEL);
        self.thread = Some(capture::spawn((self.launcher)(), pieces, tx, self.audio)?);
        self.events = Some(rx);
        Ok(())
    }

    /// Silenciar: para el hilo (R-34) y guarda sus piezas. Su canal se suelta después de parar, para
    /// que el hilo no lo tome por una caída del demonio.
    async fn close_mic(&mut self) {
        if let Some(thread) = self.thread.take() {
            match stop_thread(thread).await {
                Ok(pieces) => self.pieces = Some(pieces),
                // Sin piezas no se podría reabrir (SF ALTO 2).
                Err(cause) => self.audio_gone(&cause),
            }
        }
        self.events = None;
    }

    fn open_mic(&mut self) {
        // Ya abierto: relanzar sin piezas daría `audio_gone` y pararía la voz.
        if self.thread.is_some() {
            tracing::debug!("voz: OpenMic con el micrófono ya abierto; no se hace nada");
            return;
        }
        let Some(pieces) = self.pieces.take() else {
            self.audio_gone("no devolvió sus piezas al cerrar el micrófono");
            return;
        };
        if let Err(e) = self.spawn(pieces) {
            self.audio_gone(&format!("no se pudo relanzar: {e}"));
        }
    }

    /// Para todo y espera: el micrófono, el ayudante y piper.
    async fn close(&mut self) {
        self.close_mic().await;
        self.release_stt();
        if let Some((_, job)) = self.stt_job.take() {
            let (stt, _) = job.await;
            self.stt = Some(stt);
        }
        self.speaker.release().await;
        self.drain_speech();
    }
}

/// `stop` puede tardar ~2 s (recoger `pw-record`): fuera del hilo de tokio. `Err` lleva la causa
/// saneada, para un único `error!` de quien llama.
async fn stop_thread(thread: AudioThread) -> Result<Pieces, String> {
    match tokio::task::spawn_blocking(move || thread.stop()).await {
        Ok(Ok(pieces)) => Ok(pieces),
        Ok(Err(cause)) => Err(format!("pánico: {}", panic_cause(&*cause))),
        Err(e) => Err(format!("no se pudo esperar al hilo: {e}")),
    }
}

/// El texto del pánico, sin caracteres de control ni bidi y acotado.
fn panic_cause(cause: &(dyn std::any::Any + Send)) -> String {
    let text = cause
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| cause.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("sin mensaje");
    cut_chars(
        text.chars().filter(|c| !is_unsafe_char(*c)),
        PANIC_CAUSE_CHARS,
    )
}

/// El evento del hilo, con las marcas de latencia (sin texto ni audio).
fn audio_event(ev: AudioEvent) -> Event {
    match &ev {
        AudioEvent::Wake { .. } => tracing::debug!(marca = "detección", "voz: latencia"),
        AudioEvent::Phrase(_) => tracing::debug!(marca = "fin de frase", "voz: latencia"),
        _ => {}
    }
    Event::from(ev)
}

/// La parte de la aprobación que ve la voz: `action` es la parte del demonio, nunca el `why`.
fn voice_approval(view: Option<&ApprovalView>) -> Option<VoiceApproval> {
    view.map(|v| VoiceApproval {
        id: v.id,
        kind: v.kind,
        title: v.title.clone(),
        action_line: v.action.clone(),
    })
}

async fn recv_audio(rx: &mut Option<mpsc::Receiver<AudioEvent>>) -> Option<AudioEvent> {
    match rx {
        Some(rx) => rx.recv().await,
        None => pending().await,
    }
}

async fn finish(job: &mut Option<(CancellationToken, SttJob)>) -> (Fallback, SttResult) {
    match job {
        Some((_, job)) => job.as_mut().await,
        None => pending().await,
    }
}

/// Un canal cerrado ya no trae nada: queda en espera para siempre en vez de girar en vacío.
async fn recv_or_pending<T>(rx: &mut mpsc::Receiver<T>) -> T {
    match rx.recv().await {
        Some(v) => v,
        None => pending().await,
    }
}

async fn changed<T>(rx: &mut watch::Receiver<T>) {
    if rx.changed().await.is_err() {
        pending::<()>().await;
    }
}

#[cfg(test)]
mod tests {
    // En pruebas, un fallo de preparación debe abortar con mensaje.
    #![allow(clippy::expect_used)]

    use std::sync::Mutex;
    use std::time::Duration;

    use dayana_voice::segment::{Ring, Segmenter};
    use dayana_voice::vad::{SpeechDetector, VadError};
    use dayana_voice::wake::{Refractory, WakeDetector};

    use super::*;
    use crate::policy::approval::describe;
    use crate::policy::risk::{Reason, Risk};
    use crate::tools::{Action, CommandLine};
    use crate::voice::capture::Launcher;
    use crate::voice::stt::Transcriber;
    use crate::voice::tts::TtsError;

    /// Detector y VAD que nunca oyen nada.
    struct Deaf;

    impl WakeDetector for Deaf {
        fn feed(&mut self, _: &[f32]) -> bool {
            false
        }
        fn reset(&mut self) {}
    }

    impl SpeechDetector for Deaf {
        fn is_speech(&mut self, _: &[f32]) -> Result<bool, VadError> {
            Ok(false)
        }
        fn reset(&mut self) {}
    }

    /// Transcriptor y hablante que no hacen nada.
    struct Mute;

    impl Transcriber for Mute {
        fn transcribe<'a>(
            &'a mut self,
            _: &'a [f32],
            _: &'a CancellationToken,
        ) -> Pin<Box<dyn Future<Output = Result<Heard, SttError>> + Send + 'a>> {
            Box::pin(async { Err(SttError::Empty) })
        }
    }

    type Fut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

    impl Speaker for Mute {
        fn speak(&mut self, _: Vec<String>) -> Fut<'_, Result<(), TtsError>> {
            Box::pin(async { Ok(()) })
        }
        fn beep(&mut self) -> Fut<'_, Result<(), TtsError>> {
            Box::pin(async { Ok(()) })
        }
        fn stop(&mut self) -> Fut<'_, ()> {
            Box::pin(async {})
        }
        fn release(&mut self) -> Fut<'_, ()> {
            Box::pin(async {})
        }
    }

    /// Un `Exec` sin hilo de audio (el micrófono nunca abre), sus piezas y el receptor de la cola.
    fn exec() -> (Exec, Pieces, mpsc::Receiver<Request>) {
        let (queue, rx) = mpsc::channel(4);
        let (_, speak_events) = mpsc::channel(1);
        let launcher: LauncherFactory =
            Box::new(|| -> Launcher { Box::new(|| Err(io::Error::other("sin micrófono"))) });
        let c = Controller {
            launcher,
            pieces: Pieces {
                detector: Box::new(Deaf),
                refractory: Refractory::new(1),
                ring: Ring::new(),
                vad: Box::new(Deaf),
                segmenter: Segmenter::new(),
            },
            audio: AudioConfig {
                poll: Duration::from_millis(5),
                ..AudioConfig::default()
            },
            stt: Fallback::new(None, Box::new(Mute)),
            speaker: Box::new(Mute),
            speak_events,
            link: VoiceLink::new(),
            approvals: Approvals::new(),
            queue,
            slot: Arc::new(TurnSlot::default()),
            shutdown: CancellationToken::new(),
            lock: watch::channel(LockState::Unknown).1,
        };
        let (x, pieces) = Exec::new(c);
        (x, pieces, rx)
    }

    #[derive(Clone, Default)]
    struct Log(Arc<Mutex<Vec<u8>>>);

    impl io::Write for Log {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            self.0.lock().expect("mutex").extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl tracing_subscriber::fmt::MakeWriter<'_> for Log {
        type Writer = Log;
        fn make_writer(&self) -> Log {
            self.clone()
        }
    }

    impl Log {
        fn text(&self) -> String {
            String::from_utf8_lossy(&self.0.lock().expect("mutex")).into_owned()
        }

        fn errors(&self) -> usize {
            self.text().lines().filter(|l| l.contains("ERROR")).count()
        }
    }

    /// Registro de esta prueba (hilo actual). Como en `stt/openai.rs`: un segundo despachador fijo
    /// evita que el interés de un aviso quede en caché como «nunca» por otra prueba sin registro.
    fn capture() -> (Log, tracing::subscriber::DefaultGuard) {
        static OTHER: std::sync::OnceLock<tracing::Dispatch> = std::sync::OnceLock::new();
        OTHER.get_or_init(|| tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default()));
        let log = Log::default();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(log.clone())
            .with_ansi(false)
            .with_max_level(tracing::Level::DEBUG)
            .finish();
        (log, tracing::subscriber::set_default(subscriber))
    }

    /// PT ALTO M4 (a): el hilo no se puede volver a lanzar al quitar el silencio → `AudioGone`.
    #[tokio::test]
    async fn a_thread_that_cannot_be_relaunched_on_open_mic_stops_the_voice() {
        let (log, _guard) = capture();
        let (mut x, pieces, _queue) = exec();
        x.spawn(pieces).expect("hilo de audio");
        x.handle(Event::Muted(true)).await;
        assert!(
            x.pieces.is_some() && !x.gone,
            "al silenciar, el hilo devolvió sus piezas"
        );

        // `capture::spawn` rechaza un `poll` de 0: el hilo nuevo no se puede lanzar.
        x.audio.poll = Duration::ZERO;
        x.handle(Event::Muted(false)).await;
        assert!(x.gone, "se trata como el hilo caído");
        assert!(x.thread.is_none());
        assert_eq!(log.errors(), 1, "{}", log.text());
        assert!(log.text().contains("no se pudo relanzar"), "{}", log.text());

        // Lo que hace `run` con `gone`: voz parada, reposo y sin transcripción.
        x.link.set_transcript("algo");
        x.stop_voice().await;
        assert_eq!(*x.link.state().borrow(), VoiceState::Idle);
        assert_eq!(*x.link.transcript().borrow(), "");
    }

    /// PT ALTO M4 (b): al quitar el silencio no hay piezas guardadas (se perdieron) → `AudioGone`.
    #[tokio::test]
    async fn lost_pieces_on_open_mic_stop_the_voice() {
        let (log, _guard) = capture();
        let (mut x, pieces, _queue) = exec();
        drop(pieces);
        x.handle(Event::Muted(true)).await;
        x.handle(Event::Muted(false)).await;
        assert!(x.gone, "sin piezas no se puede reabrir");
        assert_eq!(log.errors(), 1, "{}", log.text());
        assert!(
            log.text().contains("no devolvió sus piezas"),
            "{}",
            log.text()
        );
    }

    /// `OpenMic` es idempotente: con el micrófono ya abierto no relanza ni da `gone`.
    #[tokio::test]
    async fn open_mic_with_the_mic_already_open_does_nothing() {
        let (mut x, pieces, _queue) = exec();
        x.spawn(pieces).expect("hilo de audio");
        x.exec(Command::OpenMic).await;
        assert!(
            !x.gone && x.thread.is_some(),
            "sigue abierto y la voz, viva"
        );
        x.close_mic().await;
    }

    /// PT MEDIO M2/M19: tercera capa de RF-05.4. Aunque llegase un `Answer` para un `sudo`, `Exec`
    /// no llama a `Approvals::answer` (que lo rechazaría con su propio aviso).
    #[tokio::test]
    async fn a_forced_answer_to_a_sudo_never_reaches_approvals() {
        let (log, _guard) = capture();
        let (mut x, _pieces, _queue) = exec();
        let approvals = x.approvals.clone();
        let action = Action::Command(CommandLine {
            command: "true".into(),
            why: String::new(),
        });
        let text = describe(&action, &Risk::Confirm(Reason::Sudo), "").expect("cabe");
        let pending =
            tokio::spawn(async move { approvals.request(text, &CancellationToken::new()).await });
        let id = loop {
            let shown = x
                .approvals
                .watch()
                .borrow()
                .as_ref()
                .map(|v| (v.id, v.kind));
            if let Some((id, kind)) = shown {
                assert_eq!(kind, ApprovalKind::Sudo);
                break id;
            }
            tokio::task::yield_now().await;
        };

        x.exec(Command::Answer { id, approve: true }).await;
        tokio::task::yield_now().await;
        assert!(x.approvals.watch().borrow().is_some(), "sigue pendiente");
        assert!(!pending.is_finished());
        let text = log.text();
        assert!(
            text.contains("una aprobación de sudo no se contesta por voz"),
            "{text}"
        );
        assert!(
            !text.contains("respuesta sin permiso"),
            "no se llamó a Approvals::answer: {text}"
        );
        pending.abort();
    }

    /// PT MEDIO M13: un `Cancel()` de antes de una orden de voz no la corta al encolarla.
    #[tokio::test]
    async fn a_cancel_from_before_a_voice_order_does_not_reach_it() {
        let (mut x, _pieces, _queue) = exec();
        x.link.cancel_for_test();
        x.exec(Command::Enqueue {
            text: "dime algo".into(),
            new_session: true,
            turn: 1,
        })
        .await;
        let (turn, token) = x.own.as_ref().expect("encolada");
        assert_eq!(*turn, 1);
        assert!(!token.is_cancelled());
        assert!(
            !x.cancel.has_changed().expect("VoiceLink vivo"),
            "el receptor de la orden no ve el Cancel() de antes (no daría Event::Cancel)"
        );
    }
}
