//! El ejecutor de órdenes del controlador (F3-U07b): micrófono, transcriptor, habla y aprobación.

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::oneshot::error::RecvError;
use tokio::sync::{mpsc, watch};
use tokio::task::{Id, JoinHandle, JoinSet};
use tokio_util::sync::CancellationToken;

use super::super::capture::{self, AudioConfig, AudioEvent, AudioThread, EVENT_CHANNEL, Pieces};
use super::super::stt::fallback::Fallback;
use super::super::stt::{Heard, SttError};
use super::super::text::NO_PROVIDERS;
use super::super::tts::{SpeakEvent, Speaker, sentences};
use super::super::voice_loop::{
    Command, DictateError, Dictation, Event, LockState, Phase, ReplyError, VoiceLoop, step,
};
use super::super::{Controller, LauncherFactory, MediaPauser, voice_state};
use crate::agent::{TurnChannel, TurnError};
use crate::daemon::{
    DictationSlot, MAX_DICTATION_CHARS, Reply, Request, TurnSlot, VoiceLink, VoiceSample,
    VoiceState, enqueue, send_mood,
};
use crate::policy::approval::{ApprovalId, ApprovalKind, ApprovalView, Approvals, ApprovedBy};
use crate::providers::router::RouterError;
use dayana_common::dbus_api::WireMood;
use dayana_common::{cut_chars, is_unsafe_char};

/// Lo que se espera, como mucho, un sonido de escucha (MB-18).
const CUE_TIMEOUT: Duration = Duration::from_secs(1);
/// Tope de la causa de un pánico del hilo de audio en el registro.
const PANIC_CAUSE_CHARS: usize = 200;

/// Lo que devuelve el transcriptor al acabar su tarea: él mismo y, si era una transcripción, su
/// número de turno y lo oído.
pub(super) type SttResult = Option<(u64, Result<Heard, SttError>)>;
pub(super) type SttJob = Pin<Box<dyn Future<Output = (Fallback, SttResult)> + Send>>;
type ReplyJoin = (u64, Result<Reply, RecvError>);

/// El bucle de voz según el STT. El «sí / no» siempre lo oye el Whisper local: en Linux es
/// whisper-rs y da `no_speech`; en Windows es whisper-cli y da `None`, así que ahí la voz no puede
/// aprobar (#111).
fn stt_loop(stt: &Fallback) -> VoiceLoop {
    let mut lp = VoiceLoop::new(!stt.has_remote());
    lp.set_stt_gives_no_speech(cfg!(target_os = "linux"));
    lp
}

impl Exec {
    /// El estado de partida, sin hilo de audio: las piezas vuelven aparte para lanzarlo.
    pub(super) fn new(c: Controller) -> (Exec, Pieces) {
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
            announce,
            meet,
            media,
            mood,
        } = c;
        let x = Exec {
            // `stt = local` (o sin clave del remoto): «Dayana» arranca el ayudante.
            lp: stt_loop(&stt),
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
            previews: link.previews(),
            say: link.say_replies(),
            dictations: link.dictations(),
            dictation_cancel: link.dictation_cancels(),
            dictation: None,
            approval: approvals.watch(),
            link,
            approvals,
            queue,
            slot,
            shutdown,
            lock,
            lock_open: true,
            announce,
            meet,
            media,
            media_job: None,
            mood,
            own: None,
            replies: JoinSet::new(),
            reply_turns: HashMap::new(),
            queued: VecDeque::new(),
            gone: false,
            cue_failing: false,
        };
        (x, pieces)
    }
}

/// El estado de trabajo del controlador.
pub(super) struct Exec {
    pub(super) lp: VoiceLoop,
    pub(super) launcher: LauncherFactory,
    pub(super) audio: AudioConfig,
    pub(super) thread: Option<AudioThread>,
    /// Uno por hilo lanzado: `None` del canal es el hilo caído.
    pub(super) events: Option<mpsc::Receiver<AudioEvent>>,
    /// Las piezas guardadas con el micrófono cerrado.
    pub(super) pieces: Option<Pieces>,
    /// Libre, o dentro de `stt_job` mientras trabaja: el `&mut Fallback` no se comparte.
    pub(super) stt: Option<Fallback>,
    pub(super) stt_job: Option<(CancellationToken, SttJob)>,
    pub(super) speaker: Box<dyn Speaker>,
    pub(super) speak_events: mpsc::Receiver<SpeakEvent>,
    /// Las frases del último `Speak`, para traducir `SentenceStarted(i)`.
    pub(super) sentences: Vec<String>,
    pub(super) muted: watch::Receiver<bool>,
    pub(super) cancel: watch::Receiver<()>,
    /// Las muestras de `PreviewVoice` (MB-07b).
    pub(super) previews: watch::Receiver<Option<VoiceSample>>,
    /// Las respuestas de `Send` con `aloud=true` (MB-17e, ADR-59 de PN.5); se vacían al recogerlas.
    pub(super) say: watch::Receiver<Option<String>>,
    /// Las peticiones de `Dictate` (PN4b); se vacían al recogerlas.
    pub(super) dictations: watch::Receiver<Option<DictationSlot>>,
    /// Quien dictaba se fue (`cancel_dictation`).
    pub(super) dictation_cancel: watch::Receiver<()>,
    /// Por dónde contestar al dictado en marcha: lo recoge `Event::Dictate`, lo gasta `Dictated`.
    pub(super) dictation: Option<DictationSlot>,
    pub(super) approval: watch::Receiver<Option<ApprovalView>>,
    pub(super) link: Arc<VoiceLink>,
    pub(super) approvals: Arc<Approvals>,
    pub(super) queue: mpsc::Sender<Request>,
    pub(super) slot: Arc<TurnSlot>,
    pub(super) shutdown: CancellationToken,
    pub(super) lock: watch::Receiver<LockState>,
    pub(super) lock_open: bool,
    pub(super) announce: mpsc::Receiver<String>,
    pub(super) meet: watch::Receiver<bool>,
    /// La música a pausar (MA-06) y la cola de sus órdenes, para que el orden se mantenga.
    pub(super) media: Option<Arc<dyn MediaPauser>>,
    pub(super) media_job: Option<JoinHandle<()>>,
    /// Hacia la señal `Mood` (MB-16): lleno o cerrado, el guiño se pierde sin frenar la voz.
    pub(super) mood: mpsc::Sender<WireMood>,
    /// La última petición propia encolada: su número y su token.
    pub(super) own: Option<(u64, CancellationToken)>,
    /// Una espera por cada `Enqueue` aceptado: cada uno da su `Reply`, también cancelado.
    pub(super) replies: JoinSet<ReplyJoin>,
    /// El turno de cada espera, para dar su `Reply` aunque la tarea caiga.
    pub(super) reply_turns: HashMap<Id, u64>,
    /// Los eventos que nacen al ejecutar órdenes (`Enqueued`): van tras la tanda en curso.
    pub(super) queued: VecDeque<Event>,
    /// El hilo de audio no se puede volver a lanzar: la voz se para y `run` termina.
    pub(super) gone: bool,
    /// El último sonido de escucha falló: los siguientes fallos van a `debug!` (SF M1).
    pub(super) cue_failing: bool,
}

/// Con SIGTERM, `serve` suelta este futuro sin pasar por `close` (R MEDIO 2): el hilo de audio se
/// para aquí, y con él `pw-record`. El ayudante y piper caen con su propio `Drop` (`kill_on_drop`).
impl Drop for Exec {
    fn drop(&mut self) {
        if let Some(job) = self.media_job.take() {
            job.abort();
        }
        // PN4b: también sin `close()` (SIGTERM, `spawn` fallido). Primero se suelta el receptor, para
        // que un `request_dictation` posterior vea que no hay controlador y retire su petición.
        self.dictations = watch::channel(None).1;
        self.drop_dictation();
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
    pub(super) async fn handle(&mut self, event: Event) {
        self.queued.push_back(event);
        while let Some(event) = self.queued.pop_front() {
            // PN4b: un `Dictate` lleva consigo la petición de `request_dictation`; sin ella (o si quien
            // la pidió ya se fue) no se abre el micrófono.
            if matches!(event, Event::Dictate) {
                // Un aviso de corte viejo (de un dictado ya acabado) no corta este. Va antes que
                // `is_closed`: quien se va cierra su respuesta y después avisa, así que un aviso
                // de este dictado que se borre aquí se ve en `is_closed`.
                self.dictation_cancel.mark_unchanged();
                match self.link.take_dictation() {
                    Some(slot) if !slot.is_closed() => self.dictation = Some(slot),
                    Some(_) => {
                        tracing::debug!("voz: quien dictaba se fue antes de empezar");
                        self.link.finish_dictation();
                        continue;
                    }
                    None => {
                        tracing::debug!("voz: dictado sin petición; no se abre la escucha");
                        continue;
                    }
                }
            }
            // El hueco de `PreviewVoice` se libera cuando la muestra acaba o se corta, o si el bucle
            // la descarta; no por otro evento que llegue entre `request_preview` y la muestra.
            let sample = matches!(event, Event::Preview(_));
            let was = self.lp.previewing();
            let cmds = step(&mut self.lp, Instant::now(), event);
            if !self.lp.previewing() && (was || sample) {
                self.link.finish_preview();
            }
            // MB-16: el guiño solo acompaña a un «Aquí estoy» que Piper pudo empezar a decir.
            let mut spoke = false;
            for cmd in cmds {
                match cmd {
                    Command::Speak(text) => spoke = self.say(text).await,
                    Command::Wink if !spoke => {
                        tracing::debug!("voz: sin «Aquí estoy» no hay guiño")
                    }
                    cmd => self.exec(cmd).await,
                }
                if self.gone {
                    return;
                }
            }
        }
    }

    pub(super) async fn exec(&mut self, cmd: Command) {
        match cmd {
            Command::Dictated(result) => self.dictated(result),
            Command::SetMode(mode) => {
                if let Some(thread) = &self.thread
                    && let Err(e) = thread.set_mode(mode)
                {
                    // El hilo murió: lo dice el cierre de su canal de eventos.
                    tracing::debug!("voz: el hilo de audio no recibe el modo: {e}");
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
                self.say(text).await;
            }
            Command::Preview { text, sample } => {
                // Una sola tanda: la frase es fija y corta, y `speak_sample` la sanea igual.
                self.sentences = vec![text];
                if let Err(e) = self
                    .speaker
                    .speak_sample(self.sentences.clone(), sample)
                    .await
                {
                    tracing::warn!("voz: no se pudo decir la muestra: {e}");
                    self.queued.push_back(Event::SpeechFailed);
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
            Command::PauseMedia => self.media(true),
            Command::ResumeMedia => self.media(false),
            Command::Wink => send_mood(&self.mood, Some(WireMood::Wink)),
            // En línea: el de empezar debe acabar antes de abrir la escucha (MB-18). Un `pw-play`
            // colgado no frena la voz más de `CUE_TIMEOUT`; sin sonido, la voz sigue igual.
            Command::Cue(cue) => {
                let why = match tokio::time::timeout(CUE_TIMEOUT, self.speaker.cue(cue)).await {
                    Ok(Ok(())) => {
                        self.cue_failing = false;
                        return;
                    }
                    Ok(Err(e)) => e.to_string(),
                    Err(_) => "no acabó a tiempo".to_owned(),
                };
                // Un `pw-play` roto falla en cada escucha: solo el primero de la racha llega a
                // journald como aviso (SF M1).
                if std::mem::replace(&mut self.cue_failing, true) {
                    tracing::debug!(
                        marca = "sonido",
                        cue = ?cue,
                        error = %why,
                        "voz: el sonido de escucha falló"
                    );
                } else {
                    tracing::warn!(
                        marca = "sonido",
                        cue = ?cue,
                        error = %why,
                        "voz: el sonido de escucha falló"
                    );
                }
            }
        }
    }

    /// `Command::Dictated`: contesta una vez a quien dictaba, con el texto saneado, y libera el hueco.
    /// Lo dictado no va al registro ni a la cola (RF-05.4, CC-10.2).
    fn dictated(&mut self, result: Result<Dictation, DictateError>) {
        let Some(slot) = self.dictation.take() else {
            tracing::debug!("voz: resultado de un dictado que nadie espera");
            return;
        };
        let result = result.and_then(|d| d.into_clean(MAX_DICTATION_CHARS));
        if slot.send(result).is_err() {
            tracing::debug!("voz: quien dictaba ya no espera la respuesta");
        }
        self.link.finish_dictation();
    }

    /// `Command::Speak`; `false` si Piper no pudo empezar a decirlo.
    async fn say(&mut self, text: String) -> bool {
        self.sentences = sentences(&text);
        // Ningún fallo de Piper da `SpeechDone` (aquí ni en `SpeakEvent::Failed`): la
        // pregunta muda no cuenta como oída, y la voz vuelve al reposo sin esperar 60 s.
        match self.speaker.speak(self.sentences.clone()).await {
            Ok(()) => true,
            Err(e) => {
                tracing::warn!("voz: no se pudo hablar: {e}");
                self.queued.push_back(Event::SpeechFailed);
                false
            }
        }
    }

    /// MA-06: pausa (`pause`) o reanuda la música en segundo plano, tras la orden anterior para que
    /// un `ResumeMedia` no adelante a su `PauseMedia`. Los plazos los pone `tools::media`.
    fn media(&mut self, pause: bool) {
        let Some(media) = self.media.clone() else {
            return;
        };
        let meet = *self.meet.borrow();
        let prev = self.media_job.take();
        self.media_job = Some(tokio::spawn(async move {
            if let Some(prev) = prev
                && let Err(e) = prev.await
            {
                tracing::warn!("voz: la orden de música anterior falló: {e}");
            }
            if pause {
                media.pause_playing(meet).await;
            } else {
                media.resume_paused().await;
            }
        }));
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
    pub(super) fn audio_gone(&mut self, cause: &str) {
        tracing::error!("voz: el hilo de audio se cayó ({cause}); la voz queda parada");
        self.gone = true;
    }

    /// Tras `audio_gone`: suelta el ayudante y piper y publica la voz fuera (R-30). El modo texto sigue.
    pub(super) async fn stop_voice(&mut self) {
        self.close().await;
        // Una muestra pedida o sonando ya no acabará: el hueco no se queda tomado.
        self.link.finish_preview();
        self.link.set_state(VoiceState::Off);
        self.link.set_transcript("");
        // Un `Dictate` publicado durante el cierre, antes del `Off`, no lo recogió nadie.
        self.drop_dictation();
    }

    /// PN4b: un dictado en marcha o aún sin recoger ya no acabará: quien espera recibe
    /// `Unavailable` y el hueco no se queda tomado.
    fn drop_dictation(&mut self) {
        if let Some(slot) = self.dictation.take().or_else(|| self.link.take_dictation()) {
            if slot.send(Err(DictateError::Unavailable)).is_err() {
                tracing::debug!("voz: quien dictaba ya no espera la respuesta");
            }
            self.link.finish_dictation();
        }
    }

    /// Contrato de U05 (SF M6): tras `stop` o `release`, lo que quedó en el canal es del habla cortada.
    fn drain_speech(&mut self) {
        while self.speak_events.try_recv().is_ok() {}
    }

    pub(super) fn speak_event(&mut self, ev: SpeakEvent) -> Option<Event> {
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
            SpeakEvent::Failed => Some(Event::SpeechFailed),
        }
    }

    pub(super) fn reply(&mut self, turn: u64, reply: Result<Reply, RecvError>) -> Event {
        tracing::debug!(marca = "respuesta", "voz: latencia");
        if self.own.as_ref().is_some_and(|(own, _)| *own == turn) {
            self.own = None;
        }
        let result = match reply {
            Ok(Ok((_, text))) => Ok(text),
            Ok(Err(TurnError::Cancelled | TurnError::Router(RouterError::Cancelled))) => {
                Err(ReplyError::Cancelled)
            }
            // La voz no lee el texto técnico del router (largo, con `;`); el detalle va al registro.
            Ok(Err(TurnError::Router(e @ RouterError::NoneAvailable { .. }))) => {
                tracing::warn!(error = %e, "voz: ningún proveedor contestó");
                Err(ReplyError::Other(NO_PROVIDERS.into()))
            }
            // shortcut: Internal, StillTooLong e Invalid se dicen con su texto fijo (largo);
            // acortarlos si molestan en voz.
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
        // D1 (SEC BAJO): Meet pudo empezar después de que la máquina decidiera y antes de que su
        // `Event::Meet` llegara por el `select!`; con Meet, nada se aprueba por voz.
        if *self.meet.borrow() {
            tracing::warn!(
                id = id.get(),
                "voz: hay una reunión; la respuesta no se envía"
            );
            return;
        }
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

    pub(super) fn spawn(&mut self, pieces: Pieces) -> io::Result<()> {
        let (tx, rx) = mpsc::channel(EVENT_CHANNEL);
        self.thread = Some(capture::spawn((self.launcher)(), pieces, tx, self.audio)?);
        self.events = Some(rx);
        Ok(())
    }

    /// Silenciar: para el hilo (R-34) y guarda sus piezas. Su canal se suelta después de parar, para
    /// que el hilo no lo tome por una caída del demonio.
    pub(super) async fn close_mic(&mut self) {
        if let Some(thread) = self.thread.take() {
            match stop_thread(thread).await {
                Ok(pieces) => self.pieces = Some(pieces),
                // Sin piezas no se podría reabrir (SF ALTO 2).
                Err(cause) => self.audio_gone(&cause),
            }
        }
        self.events = None;
    }

    pub(super) fn open_mic(&mut self) {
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
    pub(super) async fn close(&mut self) {
        self.drop_dictation();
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
pub(super) async fn stop_thread(thread: AudioThread) -> Result<Pieces, String> {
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
