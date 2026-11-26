//! Pruebas del ejecutor del controlador (F3-U07b).

// En pruebas, un fallo de preparación debe abortar con mensaje.
#![allow(clippy::expect_used)]

use std::sync::Mutex;
use std::time::Duration;

use dayana_voice::segment::{Ring, Segmenter};
use dayana_voice::vad::{SpeechDetector, VadError};
use dayana_voice::wake::{Refractory, WakeDetector};

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;

use dayana_common::dbus_api::WireMood;
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;

use super::Exec;
use crate::agent::TurnError;
use crate::daemon::{PreviewBusy, Request, TurnSlot, VoiceLink, VoiceSample, VoiceState};
use crate::policy::approval::describe;
use crate::policy::approval::{ApprovalKind, Approvals};
use crate::policy::risk::{Reason, Risk};
use crate::tools::{Action, CommandLine};
use crate::voice::capture::Launcher;
use crate::voice::capture::{AudioConfig, Pieces};
use crate::voice::stt::Transcriber;
use crate::voice::stt::fallback::Fallback;
use crate::voice::stt::{Heard, SttError};
use crate::voice::tts::TtsError;
use crate::voice::tts::{Cue, Speaker};
use crate::voice::voice_loop::ReplyError;
use crate::voice::voice_loop::{Command, Event, LockState, Phase};
use crate::voice::{Controller, LauncherFactory};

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
    fn speak_sample(&mut self, _: Vec<String>, _: VoiceSample) -> Fut<'_, Result<(), TtsError>> {
        Box::pin(async { Ok(()) })
    }
    fn stop(&mut self) -> Fut<'_, ()> {
        Box::pin(async {})
    }
    fn release(&mut self) -> Fut<'_, ()> {
        Box::pin(async {})
    }
    fn cue(&mut self, _: Cue) -> Fut<'_, Result<(), TtsError>> {
        Box::pin(async { Ok(()) })
    }
}

/// Un `Exec` sin hilo de audio (el micrófono nunca abre), sus piezas y el receptor de la cola.
fn exec() -> (Exec, Pieces, mpsc::Receiver<Request>) {
    let (queue, rx) = mpsc::channel(4);
    let (_, speak_events) = mpsc::channel(1);
    let launcher: LauncherFactory =
        Box::new(|| -> Launcher { Box::new(|| Err(io::Error::other("sin micrófono"))) });
    let c = Controller {
        mood: mpsc::channel(1).0,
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
        announce: mpsc::channel(1).1,
        meet: watch::channel(false).1,
        media: None,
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
    assert_eq!(*x.link.state().borrow(), VoiceState::Off);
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

/// Un `MediaPauser` cuyo `pause_playing` tarda, para ver que el orden se mantiene (MA-06).
struct SlowMedia {
    log: Mutex<Vec<String>>,
    meets: Mutex<Vec<bool>>,
}

impl crate::voice::MediaPauser for SlowMedia {
    fn pause_playing(&self, meet: bool) -> Fut<'_, ()> {
        Box::pin(async move {
            self.meets.lock().expect("mutex").push(meet);
            self.log.lock().expect("mutex").push("pausa empieza".into());
            tokio::time::sleep(Duration::from_millis(300)).await;
            self.log.lock().expect("mutex").push("pausa acaba".into());
        })
    }
    fn resume_paused(&self) -> Fut<'_, ()> {
        Box::pin(async move { self.log.lock().expect("mutex").push("reanuda".into()) })
    }
}

/// MA-06: `PauseMedia` y `ResumeMedia` no bloquean el bucle y llegan en orden aunque pausar tarde;
/// `pause_playing` recibe si hay una reunión (D-33).
#[tokio::test]
async fn pause_and_resume_media_run_in_order_without_blocking_the_loop() {
    let media = Arc::new(SlowMedia {
        log: Mutex::default(),
        meets: Mutex::default(),
    });
    let (mut x, _pieces, _queue) = exec();
    x.media = Some(media.clone());
    let started = std::time::Instant::now();
    x.exec(Command::PauseMedia).await;
    x.exec(Command::ResumeMedia).await;
    assert!(
        started.elapsed() < Duration::from_millis(150),
        "el bucle no espera a la pausa: {:?}",
        started.elapsed()
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while media.log.lock().expect("mutex").len() < 3 && std::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        *media.log.lock().expect("mutex"),
        ["pausa empieza", "pausa acaba", "reanuda"]
    );
    assert_eq!(*media.meets.lock().expect("mutex"), [false]);
}

/// MA-06: sin reproductor (`media: None`) las dos órdenes no hacen nada ni fallan.
#[tokio::test]
async fn media_commands_without_a_player_do_nothing() {
    let (mut x, _pieces, _queue) = exec();
    x.exec(Command::PauseMedia).await;
    x.exec(Command::ResumeMedia).await;
    assert!(!x.gone);
}

/// MA-06 (ALTO 2 de PT): con una reunión en marcha, `pause_playing` recibe `meet = true` (D-33).
#[tokio::test]
async fn pause_media_passes_the_meet_state() {
    let media = Arc::new(SlowMedia {
        log: Mutex::default(),
        meets: Mutex::default(),
    });
    let (mut x, _pieces, _queue) = exec();
    let (_meet_tx, meet_rx) = watch::channel(true);
    x.meet = meet_rx;
    x.media = Some(media.clone());
    x.exec(Command::PauseMedia).await;
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while media.meets.lock().expect("mutex").is_empty() && std::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(*media.meets.lock().expect("mutex"), [true]);
}

/// R BAJO 3 de MB-16: con la cola de emociones cerrada o llena, el guiño se pierde sin bloquear la
/// voz ni cambiar su estado.
#[tokio::test]
async fn a_wink_with_the_mood_channel_closed_or_full_does_not_block_the_voice() {
    // Cerrada: `exec()` suelta el receptor.
    let (mut x, _pieces, _queue) = exec();
    let (state, phase) = (*x.link.state().borrow(), x.lp.phase());
    tokio::time::timeout(Duration::from_secs(1), x.exec(Command::Wink))
        .await
        .expect("con la cola cerrada no bloquea");
    assert_eq!((*x.link.state().borrow(), x.lp.phase()), (state, phase));
    assert!(!x.gone);

    // Llena: el hueco ya lo ocupa otra emoción, que no se pisa.
    let (tx, mut rx) = mpsc::channel(1);
    tx.try_send(WireMood::Happy).expect("cabe una");
    x.mood = tx;
    tokio::time::timeout(Duration::from_secs(1), x.exec(Command::Wink))
        .await
        .expect("con la cola llena no bloquea");
    assert_eq!((*x.link.state().borrow(), x.lp.phase()), (state, phase));
    assert!(!x.gone);
    assert_eq!(rx.try_recv().ok(), Some(WireMood::Happy));
    assert!(rx.try_recv().is_err(), "el guiño se descartó");
}

// ---- MB-07b: la muestra de voz de Ajustes ----

type Said = Arc<Mutex<Vec<(Vec<String>, VoiceSample)>>>;

/// Hablante que anota las muestras (y, con `fail`, no puede decirlas).
struct Sampler {
    said: Said,
    fail: bool,
}

impl Speaker for Sampler {
    fn speak(&mut self, _: Vec<String>) -> Fut<'_, Result<(), TtsError>> {
        Box::pin(async { Ok(()) })
    }
    fn speak_sample(
        &mut self,
        sentences: Vec<String>,
        sample: VoiceSample,
    ) -> Fut<'_, Result<(), TtsError>> {
        self.said.lock().expect("mutex").push((sentences, sample));
        let fail = self.fail;
        Box::pin(async move {
            if fail {
                Err(TtsError::Helper("piper de prueba que falla".into()))
            } else {
                Ok(())
            }
        })
    }
    fn stop(&mut self) -> Fut<'_, ()> {
        Box::pin(async {})
    }
    fn release(&mut self) -> Fut<'_, ()> {
        Box::pin(async {})
    }
    fn cue(&mut self, _: Cue) -> Fut<'_, Result<(), TtsError>> {
        Box::pin(async { Ok(()) })
    }
}

fn sample() -> VoiceSample {
    VoiceSample {
        voice: "otra".into(),
        length_scale: 1.25,
        noise_scale: 0.5,
        noise_w: 0.75,
    }
}

fn busy(link: &VoiceLink) -> bool {
    // Si el hueco estaba libre, la sonda lo toma: se devuelve enseguida.
    let taken = link.request_preview(sample()).is_err();
    if !taken {
        link.finish_preview();
    }
    taken
}

/// Pide la muestra como `PreviewVoice` y la entrega al bucle como el controlador.
async fn start_preview(x: &mut Exec, s: &VoiceSample) {
    x.link.request_preview(s.clone()).expect("hueco libre");
    x.handle(Event::Preview(s.clone())).await;
}

#[tokio::test]
async fn a_preview_is_said_with_the_fixed_phrase_and_its_slot_frees_when_it_ends() {
    let said = Said::default();
    let (mut x, _pieces, _queue) = exec();
    x.speaker = Box::new(Sampler {
        said: said.clone(),
        fail: false,
    });
    start_preview(&mut x, &sample()).await;
    assert_eq!(
        *said.lock().expect("mutex"),
        [(vec![crate::voice::text::PREVIEW.to_owned()], sample())]
    );
    assert!(x.lp.previewing());
    // Un evento cualquiera no libera el hueco: la muestra sigue sonando (y entre el `request` y el
    // evento de la muestra tampoco: no se libera por no estar sonando todavía).
    x.handle(Event::Tick).await;
    assert!(busy(&x.link), "el hueco se liberó con la muestra sonando");
    x.handle(Event::SpeechDone).await;
    assert!(!x.lp.previewing());
    assert!(!busy(&x.link), "el hueco sigue ocupado tras acabar");
}

#[tokio::test]
async fn a_preview_that_piper_cannot_say_frees_the_slot() {
    let (mut x, _pieces, _queue) = exec();
    x.speaker = Box::new(Sampler {
        said: Said::default(),
        fail: true,
    });
    start_preview(&mut x, &sample()).await;
    assert!(
        !x.lp.previewing(),
        "Piper falló: la muestra se da por acabada"
    );
    assert!(!busy(&x.link));
}

#[tokio::test]
async fn a_preview_discarded_by_the_loop_frees_the_slot_and_says_nothing() {
    let said = Said::default();
    let (mut x, _pieces, _queue) = exec();
    x.speaker = Box::new(Sampler {
        said: said.clone(),
        fail: false,
    });
    x.handle(Event::Wake).await;
    start_preview(&mut x, &sample()).await;
    assert!(said.lock().expect("mutex").is_empty());
    assert!(
        !busy(&x.link),
        "la muestra descartada dejó el hueco ocupado"
    );
}

#[tokio::test]
async fn cancelling_a_preview_frees_the_slot() {
    let (mut x, _pieces, _queue) = exec();
    x.speaker = Box::new(Sampler {
        said: Said::default(),
        fail: false,
    });
    start_preview(&mut x, &sample()).await;
    x.handle(Event::Cancel).await;
    assert!(!x.lp.previewing());
    assert!(!busy(&x.link));
}

/// PT ALTO: entre `request_preview` y el `Event::Preview` que lo entrega, otro evento (un `Tick`)
/// no libera el hueco; ni después, con la muestra ya sonando.
#[tokio::test]
async fn a_tick_between_the_request_and_the_preview_event_keeps_the_slot_taken() {
    let (mut x, _pieces, _queue) = exec();
    x.speaker = Box::new(Sampler {
        said: Said::default(),
        fail: false,
    });
    x.link.request_preview(sample()).expect("hueco libre");
    x.handle(Event::Tick).await;
    assert_eq!(
        x.link.request_preview(sample()),
        Err(PreviewBusy),
        "el Tick liberó el hueco antes de que llegara la muestra"
    );
    x.handle(Event::Preview(sample())).await;
    assert!(x.lp.previewing());
    assert_eq!(
        x.link.request_preview(sample()),
        Err(PreviewBusy),
        "el hueco se liberó con la muestra sonando"
    );
}

/// SF, R, PT: si la voz se para (hilo de audio caído) con la muestra pedida, el hueco no se queda
/// tomado para siempre.
#[tokio::test]
async fn stopping_the_voice_frees_the_preview_slot() {
    let (mut x, _pieces, _queue) = exec();
    x.speaker = Box::new(Sampler {
        said: Said::default(),
        fail: false,
    });
    start_preview(&mut x, &sample()).await;
    assert!(busy(&x.link));
    x.stop_voice().await;
    assert!(!busy(&x.link), "la voz parada dejó el hueco ocupado");
}

/// Meet que empieza con la muestra sonando: se corta, se suelta Piper y el hueco queda libre.
#[tokio::test]
async fn a_meeting_that_starts_cuts_the_preview_and_frees_the_slot() {
    let (mut x, _pieces, _queue) = exec();
    x.speaker = Box::new(Sampler {
        said: Said::default(),
        fail: false,
    });
    start_preview(&mut x, &sample()).await;
    x.handle(Event::Meet(true)).await;
    assert!(!x.lp.previewing());
    assert!(!busy(&x.link), "Meet dejó el hueco ocupado");
}

/// MC-02 (CC-11.10): de un correo la voz no recibe ni el título ni lo que se envía, y sabe que no
/// puede contestarla; el resto de aprobaciones llega igual que antes.
#[test]
fn a_mail_approval_reaches_the_voice_without_its_text_and_not_answerable() {
    use crate::policy::approval::{ApprovalId, ApprovalView};
    let view = |voice_ok| ApprovalView {
        id: ApprovalId::new(3).expect("id"),
        kind: ApprovalKind::Normal,
        title: "Enviar un correo".into(),
        detail: "Para: ana@ejemplo.com".into(),
        action: "Para: ana@ejemplo.com\nAsunto: Hola".into(),
        expires_at: 0,
        voice_ok,
    };
    let mail = super::voice_approval(Some(&view(false))).expect("pendiente");
    assert!(!mail.voice_ok);
    assert!(
        mail.title.is_empty() && mail.action_line.is_empty(),
        "{mail:?}"
    );
    let other = super::voice_approval(Some(&view(true))).expect("pendiente");
    assert!(other.voice_ok);
    assert_eq!(other.title, "Enviar un correo");
    assert_eq!(other.action_line, "Para: ana@ejemplo.com\nAsunto: Hola");
    assert!(super::voice_approval(None).is_none());
}

/// Hablante cuyo `cue` da, por orden, lo que tenga en la cola (`true` = suena bien).
struct Cues(std::collections::VecDeque<bool>);

impl Speaker for Cues {
    fn speak(&mut self, _: Vec<String>) -> Fut<'_, Result<(), TtsError>> {
        Box::pin(async { Ok(()) })
    }
    fn speak_sample(&mut self, _: Vec<String>, _: VoiceSample) -> Fut<'_, Result<(), TtsError>> {
        Box::pin(async { Ok(()) })
    }
    fn stop(&mut self) -> Fut<'_, ()> {
        Box::pin(async {})
    }
    fn release(&mut self) -> Fut<'_, ()> {
        Box::pin(async {})
    }
    fn cue(&mut self, _: Cue) -> Fut<'_, Result<(), TtsError>> {
        let ok = self.0.pop_front().expect("un resultado por sonido");
        Box::pin(async move {
            if ok {
                Ok(())
            } else {
                Err(TtsError::Helper("pw-play de prueba que falla".into()))
            }
        })
    }
}

/// SF M1: un `pw-play` que falla en cada escucha no llena journald. El primer fallo es un `warn!`
/// con el sonido y `marca`; los siguientes, `debug!` hasta que vuelva a sonar bien.
#[tokio::test]
async fn a_cue_that_keeps_failing_warns_once_until_it_works_again() {
    let (log, _guard) = capture();
    let (mut x, _pieces, _queue) = exec();
    x.speaker = Box::new(Cues([false, false, true, false].into()));
    for cue in [Cue::Start, Cue::End, Cue::Start, Cue::End] {
        x.exec(Command::Cue(cue)).await;
    }
    let text = log.text();
    let lines: Vec<&str> = text
        .lines()
        .filter(|l| l.contains("marca=\"sonido\""))
        .collect();
    let warns: Vec<&str> = lines
        .iter()
        .copied()
        .filter(|l| l.contains("WARN"))
        .collect();
    assert_eq!(warns.len(), 2, "{text}");
    assert!(warns[0].contains("cue=Start"), "{text}");
    assert!(warns[1].contains("cue=End"), "{text}");
    assert_eq!(
        lines.len(),
        3,
        "el segundo fallo seguido va en debug: {text}"
    );
    assert!(
        lines[1].contains("DEBUG") && lines[1].contains("cue=End"),
        "{text}"
    );
}

/// AR-02: reproduce la rama `say` del bucle (`changed` + `take_say_reply`) con los campos reales de
/// `Exec`. Tras decir una frase, el bucle debe quedar en reposo: ni un despertar más. Hoy cada
/// vaciado avisa y la rama gira sin parar (CPU al 100 %).
#[tokio::test(start_paused = true)]
async fn the_say_branch_goes_back_to_rest_after_taking_the_reply() {
    let (mut x, _pieces, _queue) = exec();
    x.link.say_reply_for_test("Son las tres.".into());
    super::changed(&mut x.say).await;
    assert_eq!(x.link.take_say_reply().as_deref(), Some("Son las tres."));
    // Cuenta los despertares sin respuesta nueva en una ventana de tiempo (en pausa: no cuesta nada).
    // Se tolera uno: el aviso del propio vaciado de «Son las tres.» (Some -> None).
    let mut spurious = 0;
    while spurious < 5
        && tokio::time::timeout(Duration::from_millis(10), super::changed(&mut x.say))
            .await
            .is_ok()
    {
        assert_eq!(x.link.take_say_reply(), None);
        spurious += 1;
    }
    assert!(
        spurious <= 1,
        "la rama `say` gira sin parar: {spurious} despertares sin respuesta"
    );
}

/// AR-14: la voz dice una frase fija cuando fallan todos los proveedores, no el texto del router.
#[test]
fn a_router_failure_is_said_with_the_fixed_phrase_and_never_the_router_text() {
    use crate::providers::router::RouterError;
    let (mut x, _pieces, _queue) = exec();
    let err = RouterError::NoneAvailable {
        next: None,
        last: None,
        down: vec![],
    };
    let technical = err.to_string();
    let ev = x.reply(1, Ok(Err(TurnError::Router(err))));
    let Event::Reply { turn: 1, result } = ev else {
        panic!("se esperaba Event::Reply");
    };
    assert_eq!(
        result,
        Err(ReplyError::Other(crate::voice::text::NO_PROVIDERS.into()))
    );
    assert_ne!(technical, crate::voice::text::NO_PROVIDERS);
}

/// AR-14 (controles): lo demás no cambia.
#[test]
fn cancelled_and_timed_out_replies_keep_their_mapping() {
    let (mut x, _pieces, _queue) = exec();
    let Event::Reply { result, .. } = x.reply(1, Ok(Err(TurnError::Cancelled))) else {
        panic!("se esperaba Event::Reply");
    };
    assert_eq!(result, Err(ReplyError::Cancelled));
    let Event::Reply { result, .. } = x.reply(2, Ok(Err(TurnError::TimedOut))) else {
        panic!("se esperaba Event::Reply");
    };
    assert_eq!(
        result,
        Err(ReplyError::Other(TurnError::TimedOut.to_string()))
    );
}

/// G2 de AR-14: solo `NoneAvailable` es «ningún proveedor»; las demás del router dicen su texto.
#[test]
fn only_none_available_gives_the_no_providers_phrase() {
    use crate::providers::router::RouterError;
    let (mut x, _pieces, _queue) = exec();
    let Event::Reply { result, .. } =
        x.reply(1, Ok(Err(TurnError::Router(RouterError::NoImageProvider))))
    else {
        panic!("se esperaba Event::Reply");
    };
    assert_eq!(
        result,
        Err(ReplyError::Other(RouterError::NoImageProvider.to_string()))
    );
}

/// G2 de AR-14: un router cancelado es una cancelación más, en silencio.
#[test]
fn a_cancelled_router_is_a_silent_cancellation() {
    use crate::providers::router::RouterError;
    let (mut x, _pieces, _queue) = exec();
    let Event::Reply { result, .. } =
        x.reply(1, Ok(Err(TurnError::Router(RouterError::Cancelled))))
    else {
        panic!("se esperaba Event::Reply");
    };
    assert_eq!(result, Err(ReplyError::Cancelled));
}

// ======== PN4b: el dictado en el ejecutor (RF-02.1, RF-05.4, CC-01.3, CC-13.7) ========
//
// CONTRATO (para `gan-generator`): `Exec::handle(Event::Dictate)` recoge la petición que dejó
// `VoiceLink::request_dictation` (con `take_dictation`), igual que `Event::Preview` con la muestra. El
// resultado del bucle (`Command::Dictated`) llega a quien llamó UNA sola vez: `Ok(texto)` ya saneado
// (`\n` y `\t` a espacio, sin `is_unsafe_char`, como mucho `MAX_DICTATION_CHARS` = 2 000 caracteres
// con `cut_chars`) o `Err(motivo)`. Al contestar, `finish_dictation` libera el hueco. Si la voz se
// para (`stop_voice`), se contesta con un error y se libera. Lo dictado nunca va a la cola ni al
// registro.

use crate::voice::voice_loop::{Audio, DictateError};

type Answer = tokio::sync::oneshot::Receiver<Result<String, DictateError>>;

/// El controlador de voz de mentira que mantiene suscrito el enlace, y la respuesta esperada.
struct Started {
    _controller: watch::Receiver<Option<crate::daemon::DictationSlot>>,
    answer: Answer,
}

/// Pide el dictado como `Dictate` y se lo entrega al bucle como el controlador (pantalla desbloqueada).
async fn start_dictation(x: &mut Exec) -> Started {
    let controller = x.link.dictations();
    x.handle(Event::Lock(LockState::Unlocked)).await;
    let answer = x.link.request_dictation().expect("hueco libre");
    x.handle(Event::Dictate).await;
    Started {
        _controller: controller,
        answer,
    }
}

/// La frase llega entera y el Whisper devuelve `text` (el primer `Transcribe` es el turno 1).
async fn dictate_phrase(x: &mut Exec, text: &str) {
    x.handle(Event::SpeechStart).await;
    x.handle(Event::Phrase(Audio(vec![0.1; 8000]))).await;
    x.handle(Event::Heard {
        turn: 1,
        result: Ok(Heard {
            text: text.into(),
            no_speech: None,
        }),
    })
    .await;
}

/// El hueco no está tomado: otro `request_dictation` no da `Busy` (con la voz en `Off` da
/// `Unavailable`, que no lo toma).
fn slot_is_free(link: &VoiceLink) -> bool {
    match link.request_dictation() {
        Ok(_) => {
            link.finish_dictation();
            true
        }
        Err(e) => e != DictateError::Busy,
    }
}

#[tokio::test]
async fn a_dictated_phrase_reaches_the_caller_and_frees_the_slot() {
    let (mut x, _pieces, mut queue) = exec();
    let mut d = start_dictation(&mut x).await;
    assert!(d.answer.try_recv().is_err(), "aún no hay respuesta");
    assert!(!slot_is_free(&x.link), "ocupado mientras se dicta");
    dictate_phrase(&mut x, "escribe a Ana").await;
    assert_eq!(d.answer.try_recv(), Ok(Ok("escribe a Ana".to_owned())));
    assert!(
        slot_is_free(&x.link),
        "el dictado acabó y el hueco sigue ocupado"
    );
    // CC-10.2 / RF-05.4: no entró en la cola de órdenes.
    assert!(queue.try_recv().is_err(), "lo dictado se encoló como orden");
}

#[tokio::test]
async fn dictated_text_is_sanitized_and_cut_to_2000_chars() {
    let (mut x, _pieces, _queue) = exec();
    let mut d = start_dictation(&mut x).await;
    dictate_phrase(&mut x, "uno\ndos\ttres\u{202e}\u{200b}fin\r").await;
    assert_eq!(d.answer.try_recv(), Ok(Ok("uno dos tresfin".to_owned())));

    let (mut x, _pieces, _queue) = exec();
    let mut d = start_dictation(&mut x).await;
    dictate_phrase(&mut x, &"a".repeat(3_000)).await;
    let Ok(Ok(text)) = d.answer.try_recv() else {
        panic!("se esperaba el texto");
    };
    assert_eq!(text.chars().count(), 2_000);
    assert!(text.ends_with('…'), "{}", &text[text.len() - 8..]);
    assert!(text.starts_with("aaaa"));
}

#[tokio::test]
async fn a_dictation_the_loop_refuses_answers_busy_and_frees_the_slot() {
    let (mut x, _pieces, _queue) = exec();
    let controller = x.link.dictations();
    // Sin saber si la pantalla está desbloqueada el bucle dice `Busy`.
    let mut answer = x.link.request_dictation().expect("hueco libre");
    x.handle(Event::Dictate).await;
    assert_eq!(answer.try_recv(), Ok(Err(DictateError::Busy)));
    assert!(slot_is_free(&x.link), "el rechazo dejó el hueco ocupado");
    drop(controller);
}

#[tokio::test]
async fn cancel_during_a_dictation_answers_cancelled_and_frees_the_slot() {
    let (mut x, _pieces, _queue) = exec();
    let mut d = start_dictation(&mut x).await;
    x.handle(Event::Cancel).await;
    assert_eq!(d.answer.try_recv(), Ok(Err(DictateError::Cancelled)));
    assert!(slot_is_free(&x.link));
}

#[tokio::test]
async fn a_dictation_that_hears_nothing_answers_and_frees_the_slot() {
    let (mut x, _pieces, _queue) = exec();
    let mut d = start_dictation(&mut x).await;
    x.handle(Event::SpeechStart).await;
    x.handle(Event::Phrase(Audio(vec![0.1; 8000]))).await;
    x.handle(Event::Heard {
        turn: 1,
        result: Err(SttError::Empty),
    })
    .await;
    assert_eq!(d.answer.try_recv(), Ok(Err(DictateError::NothingHeard)));
    assert!(slot_is_free(&x.link));
}

/// SF, R: si la voz se para (hilo de audio caído) con un dictado en marcha, quien espera recibe un
/// error y el hueco no se queda tomado para siempre.
#[tokio::test]
async fn stopping_the_voice_answers_a_running_dictation_and_frees_the_slot() {
    let (mut x, _pieces, _queue) = exec();
    let mut d = start_dictation(&mut x).await;
    x.stop_voice().await;
    assert!(
        matches!(d.answer.try_recv(), Ok(Err(_))),
        "quien dictaba se quedó sin respuesta"
    );
    assert!(slot_is_free(&x.link), "la voz parada dejó el hueco ocupado");
}

/// R ALTO (ronda 1): un `Dictate` publicado cuando `close()` ya barrió (la voz se está parando) no
/// lo recoge nadie. Al caer el ejecutor, quien espera recibe `Unavailable` y el hueco no se queda
/// tomado para siempre. También vale para un `Exec` que cae sin `close()` (SIGTERM, `spawn` fallido).
#[tokio::test]
async fn a_dictation_published_after_close_is_answered_when_the_executor_drops() {
    let (mut x, _pieces, _queue) = exec();
    let link = Arc::clone(&x.link);
    let _daemon = link.dictations();
    x.close().await;
    let mut answer = link.request_dictation().expect("hueco libre");
    drop(x);
    assert_eq!(answer.try_recv(), Ok(Err(DictateError::Unavailable)));
    assert!(slot_is_free(&link), "el hueco quedó tomado");
}

/// Sin controlador de voz (ya cayó), `request_dictation` no publica nada: el hueco sigue libre.
#[tokio::test]
async fn after_the_executor_drops_a_dictation_is_unavailable_and_unpublished() {
    let (x, _pieces, _queue) = exec();
    let link = Arc::clone(&x.link);
    drop(x);
    assert_eq!(
        link.request_dictation().err(),
        Some(DictateError::Unavailable)
    );
    assert!(link.take_dictation().is_none());
}

/// Con la voz ya en `Off` (tras `stop_voice`), `Unavailable` sin publicar ni tomar el hueco.
#[tokio::test]
async fn after_stop_voice_a_dictation_is_unavailable() {
    let (mut x, _pieces, _queue) = exec();
    x.stop_voice().await;
    assert_eq!(
        x.link.request_dictation().err(),
        Some(DictateError::Unavailable)
    );
    assert!(x.link.take_dictation().is_none());
    assert!(slot_is_free(&x.link));
}

/// PT MEDIO: `stop_voice` con una petición publicada y aún sin recoger también contesta y libera.
#[tokio::test]
async fn stop_voice_answers_a_dictation_not_yet_picked_up() {
    let (mut x, _pieces, _queue) = exec();
    let mut answer = x.link.request_dictation().expect("hueco libre");
    x.stop_voice().await;
    assert_eq!(answer.try_recv(), Ok(Err(DictateError::Unavailable)));
    assert!(slot_is_free(&x.link));
}

/// PT MEDIO: `Event::Dictate` sin petición no abre la escucha; con la de alguien que ya se fue,
/// tampoco, y libera su hueco.
#[tokio::test]
async fn a_dictate_without_a_live_request_opens_nothing() {
    let (mut x, _pieces, _queue) = exec();
    x.handle(Event::Lock(LockState::Unlocked)).await;
    x.handle(Event::Dictate).await;
    assert_eq!(x.lp.phase(), Phase::Idle, "sin petición");
    assert!(x.dictation.is_none());

    let answer = x.link.request_dictation().expect("hueco libre");
    drop(answer);
    x.handle(Event::Dictate).await;
    assert_eq!(x.lp.phase(), Phase::Idle, "quien la pidió ya se fue");
    assert!(x.dictation.is_none());
    assert!(slot_is_free(&x.link), "el hueco quedó tomado");
}

/// SF MEDIO: lo que queda limpio vacío no es un texto: `NothingHeard`, nunca `Ok("")`.
#[tokio::test]
async fn a_dictation_that_cleans_to_nothing_is_nothing_heard() {
    for said in ["\u{200b}\u{202e}", "\n\t ", "\r"] {
        let (mut x, _pieces, _queue) = exec();
        let mut d = start_dictation(&mut x).await;
        dictate_phrase(&mut x, said).await;
        assert_eq!(
            d.answer.try_recv(),
            Ok(Err(DictateError::NothingHeard)),
            "{said:?}"
        );
        assert!(slot_is_free(&x.link));
    }
}

/// SF MEDIO: el aviso de corte de un dictado ya acabado no corta el siguiente.
#[tokio::test]
async fn an_old_cancel_mark_does_not_cut_the_next_dictation() {
    let (mut x, _pieces, _queue) = exec();
    let mut d = start_dictation(&mut x).await;
    dictate_phrase(&mut x, "uno").await;
    assert_eq!(d.answer.try_recv(), Ok(Ok("uno".to_owned())));
    // La ventana del primero se va tarde: el aviso queda sin ver por el `select!`.
    x.link.cancel_dictation();
    let answer = x.link.request_dictation().expect("hueco libre");
    x.handle(Event::Dictate).await;
    assert_eq!(x.lp.phase(), Phase::Listening);
    assert!(
        !x.dictation_cancel.has_changed().expect("canal vivo"),
        "el aviso viejo cortaría este dictado en el `select!`"
    );
    drop(answer);
}
