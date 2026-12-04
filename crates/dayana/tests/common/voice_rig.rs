//! Banco de pruebas del controlador de voz (F3-U07b): un demonio de mentira con la cola, el trabajador
//! de verdad (`run_worker`) y el controlador (`Controller::run`) atados con dobles. Sin red, sin
//! PipeWire, sin D-Bus. El hilo de audio es el de verdad (`capture::spawn`), alimentado por un
//! micrófono falso de sockets; por eso el tiempo es el real (con `tokio::time::pause` el reloj
//! avanzaría solo mientras se espera al hilo y vencería los plazos de 8 s).
#![allow(dead_code)] // cada archivo de pruebas usa solo una parte

use std::io::{self, Read, Write};
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dayana::agent::{Conversation, Native, Part, ToolCtx, TurnChannel};
use dayana::daemon::{
    QUEUE_CAP, Reply, Request, TurnSlot, TurnState, VoiceLink, enqueue, run_worker,
};
use dayana::exec::Executor;
use dayana::policy::approval::{ApprovalText, Approvals, Decision, describe};
use dayana::policy::caller::SudoSlot;
use dayana::policy::risk::{Reason, Risk};
use dayana::providers::{AssistantTurn, Provider, ProviderError, Router, Stop};
use dayana::tools::{Action, CommandLine};
use dayana::voice::capture::{AudioConfig, Launcher, Pieces, Source, poll_fd};
use dayana::voice::stt::Transcriber;
use dayana::voice::stt::fallback::Fallback;
use dayana::voice::tts::SpeakEvent;
use dayana::voice::voice_loop::LockState;
use dayana::voice::{Controller, VoiceError};
use dayana_common::config::{ProviderConfig, ProviderKind};
use dayana_common::db::Db;
use dayana_common::dbus_api::WireMood;
use dayana_voice::segment::{Ring, Segmenter};
use dayana_voice::wake::{Refractory, WakeDetector};
use rusqlite::Connection;
use serde_json::json;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tracing_subscriber::fmt::MakeWriter;

use super::fake_provider::Fake;
use super::fake_runner::FakeRunner;
use super::fake_voice::{
    FakeSpeaker, FakeTranscriber, FakeVad, Probe, Sock, SpeakMode, SpeakerCall, Spy, frame_of,
    quiet,
};

// ---- el micrófono falso ----

/// Valores de las muestras de cada trama: el detector, el VAD y las pruebas se entienden por ellos.
pub const SILENCE: f32 = 0.0;
pub const VOICE: f32 = 1.0;
pub const WAKE: f32 = 9.0;
/// Audio de ANTES de «Dayana»: no puede salir del PC (RF-02.1c).
pub const SECRET: f32 = 0.5;
/// Tramas de `Mic::phrase`: 12 de relleno, 20 de voz y 26 de silencio.
pub const PHRASE_FRAMES: usize = 12 + 20 + 26;

/// Detector de «Dayana» falso: dispara en las tramas cuyas muestras valen [`WAKE`].
pub struct MarkerWake(Arc<Probe>);

impl MarkerWake {
    pub fn new() -> (MarkerWake, Arc<Probe>) {
        let probe = Arc::new(Probe::default());
        (MarkerWake(probe.clone()), probe)
    }
}

impl WakeDetector for MarkerWake {
    fn feed(&mut self, frame: &[f32]) -> bool {
        self.0.seen.lock().expect("mutex").push(frame[0]);
        frame[0] == WAKE
    }

    fn reset(&mut self) {
        self.0.resets.fetch_add(1, Ordering::SeqCst);
    }
}

/// Detector que revienta con la primera trama: mata el hilo de audio.
pub struct PanicWake;

impl WakeDetector for PanicWake {
    fn feed(&mut self, _frame: &[f32]) -> bool {
        panic!("detector de prueba que revienta");
    }

    fn reset(&mut self) {}
}

/// El micrófono: cada `Launcher` que sale de [`Mic::factory`] abre un socket nuevo; la prueba escribe
/// tramas en el último abierto. Al soltar el hilo su fuente, escribir da `BrokenPipe`.
#[derive(Clone, Default)]
pub struct Mic {
    writer: Arc<Mutex<Option<UnixStream>>>,
    /// Cuántas veces pidió el controlador un `Launcher` a la fábrica.
    factory_calls: Arc<AtomicUsize>,
    /// Cuántas fuentes abrió el hilo (el arranque y cada relanzamiento).
    opened: Arc<AtomicUsize>,
    /// Las fuentes revientan al soltarlas: `AudioThread::stop` da `Err` y se pierden las piezas.
    panic_on_drop: Arc<AtomicBool>,
}

/// Fuente que revienta al soltarla (el hilo de audio muere justo al pararse).
struct DropPanics(Sock);

impl Read for DropPanics {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}

impl AsFd for DropPanics {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

impl Source for DropPanics {
    fn wait_readable(&mut self, timeout: Duration) -> io::Result<bool> {
        poll_fd(&self.0, timeout)
    }
}

impl Drop for DropPanics {
    fn drop(&mut self) {
        panic!("fuente de prueba que revienta al soltarla");
    }
}

impl Mic {
    pub fn factory(&self) -> Box<dyn FnMut() -> Launcher + Send> {
        let mic = self.clone();
        Box::new(move || {
            mic.factory_calls.fetch_add(1, Ordering::SeqCst);
            let mic = mic.clone();
            Box::new(move || {
                let (read, write) = UnixStream::pair()?;
                *mic.writer.lock().expect("mutex") = Some(write);
                mic.opened.fetch_add(1, Ordering::SeqCst);
                if mic.panic_on_drop.load(Ordering::SeqCst) {
                    return Ok(Box::new(DropPanics(Sock(read))) as Box<dyn Source>);
                }
                Ok(Box::new(Sock(read)) as Box<dyn Source>)
            })
        })
    }

    pub fn factory_calls(&self) -> usize {
        self.factory_calls.load(Ordering::SeqCst)
    }

    pub fn opened(&self) -> usize {
        self.opened.load(Ordering::SeqCst)
    }

    /// `n` tramas de `value`. `Err` si el hilo ya soltó la fuente (o aún no hay ninguna).
    pub fn try_send(&self, value: f32, n: usize) -> io::Result<()> {
        let mut guard = self.writer.lock().expect("mutex");
        let sock = guard
            .as_mut()
            .ok_or_else(|| io::Error::other("el micrófono aún no se abrió"))?;
        let frame = frame_of(value);
        for _ in 0..n {
            sock.write_all(&frame)?;
        }
        Ok(())
    }

    pub fn send(&self, value: f32, n: usize) {
        self.try_send(value, n).expect("escribir en el micrófono");
    }

    pub fn silence(&self, n: usize) {
        self.send(SILENCE, n);
    }

    pub fn secret(&self, n: usize) {
        self.send(SECRET, n);
    }

    pub fn wake(&self) {
        self.send(WAKE, 1);
    }

    /// Una frase entera: relleno, 20 tramas de voz y 26 de silencio (cierran el segmento).
    pub fn phrase(&self) {
        self.silence(12);
        self.send(VOICE, 20);
        self.silence(26);
    }
}

/// Las piezas del hilo de audio de las pruebas: el VAD dice «voz» en las tramas de [`VOICE`]. Devuelve
/// además el contador de `reset` del VAD (delata el paso a `Listen`).
pub fn test_pieces(detector: Box<dyn WakeDetector>) -> (Pieces, Arc<AtomicUsize>) {
    let (vad, resets) = FakeVad::boxed(|f| Ok(f[0] == VOICE));
    let pieces = Pieces {
        detector,
        refractory: Refractory::new(1),
        ring: Ring::new(),
        vad,
        segmenter: Segmenter::new(),
    };
    (pieces, resets)
}

// ---- registro por prueba ----

#[derive(Clone, Default)]
pub struct Log(Arc<Mutex<Vec<u8>>>);

impl io::Write for Log {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().expect("mutex").extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl MakeWriter<'_> for Log {
    type Writer = Log;
    fn make_writer(&self) -> Log {
        self.clone()
    }
}

impl Log {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().expect("mutex")).into_owned()
    }
}

/// Registro SOLO de esta prueba: vale mientras viva la guarda y para lo que se emita en este hilo
/// (`#[tokio::test]` corre las tareas en el hilo de la prueba; lo del hilo de audio no entra).
pub fn capture_logs() -> (tracing::subscriber::DefaultGuard, Log) {
    capture_logs_at(tracing::Level::DEBUG)
}

/// Como [`capture_logs`], con `trace!` (las marcas de `Tick`).
pub fn capture_trace_logs() -> (tracing::subscriber::DefaultGuard, Log) {
    capture_logs_at(tracing::Level::TRACE)
}

fn capture_logs_at(level: tracing::Level) -> (tracing::subscriber::DefaultGuard, Log) {
    // Como en `stt/openai.rs`: un segundo despachador fijo evita que el interés de un aviso quede
    // en caché como «nunca» por otra prueba sin registro.
    static OTHER: std::sync::OnceLock<tracing::Dispatch> = std::sync::OnceLock::new();
    OTHER.get_or_init(|| tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default()));
    let log = Log::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(log.clone())
        .with_ansi(false)
        .with_max_level(level)
        .finish();
    (tracing::subscriber::set_default(subscriber), log)
}

// ---- respuestas del proveedor ----

pub type ProviderReply = Result<AssistantTurn, ProviderError>;

const KIND: ProviderKind = ProviderKind::AiStudio;

fn reply_with(parts: Vec<Part>, stop: Stop) -> ProviderReply {
    let native = Native {
        provider: KIND,
        model: format!("{}-model", KIND.name()),
        raw: json!({"role": "assistant", "content": "x"}),
    };
    AssistantTurn::new(parts, native, stop)
}

pub fn text(t: &str) -> ProviderReply {
    reply_with(vec![Part::Text(t.into())], Stop::EndTurn)
}

/// El modelo pide `run_command` con `command`. `rm viejo` es `Confirm(Delete)` y, sin signos, se puede
/// aprobar por voz; un `fs.trash` no (su ruta absoluta lleva `/`, CC-13.8).
pub fn command_call(command: &str) -> ProviderReply {
    reply_with(
        vec![Part::ToolCall {
            call_id: "c1".into(),
            name: "run_command".into(),
            args: json!({"command": command, "why": "prueba"}),
        }],
        Stop::ToolUse,
    )
}

// ---- el banco ----

pub struct Opts {
    pub replies: Vec<ProviderReply>,
    /// Espera del proveedor en cada llamada (para tener un turno en curso).
    pub provider_delay: Option<Duration>,
    pub runner: FakeRunner,
    /// `None`: `stt = local` (sin remoto, el controlador arranca el ayudante con «Dayana»).
    pub remote: Option<FakeTranscriber>,
    pub local: FakeTranscriber,
    pub speaker: SpeakMode,
    pub lock: LockState,
    pub queue_cap: usize,
    /// El detector revienta con la primera trama.
    pub panicking_detector: bool,
    /// Las fuentes del micrófono revientan al soltarlas (al cerrar el micrófono se pierden las piezas).
    pub panicking_source: bool,
    /// Una aprobación ya pendiente antes de arrancar el controlador.
    pub pending_at_start: Option<Reason>,
    /// `false`: el demonio sin controlador de voz (para probar la rama de arranque que falla).
    pub start_voice: bool,
    /// La carpeta de usuario de las herramientas: la prueba puede crear archivos antes de `start`.
    pub home: tempfile::TempDir,
    /// Plazos del hilo de audio; por defecto `quiet()` (el vigilante no salta).
    pub audio: AudioConfig,
}

impl Opts {
    pub fn new(replies: Vec<ProviderReply>, local: FakeTranscriber) -> Opts {
        Opts {
            replies,
            provider_delay: None,
            runner: FakeRunner::default(),
            remote: None,
            local,
            speaker: SpeakMode::Auto,
            lock: LockState::Unknown,
            queue_cap: QUEUE_CAP,
            panicking_detector: false,
            panicking_source: false,
            pending_at_start: None,
            start_voice: true,
            home: tempfile::tempdir().expect("home"),
            audio: quiet(),
        }
    }
}

pub struct Rig {
    pub mic: Mic,
    pub link: Arc<VoiceLink>,
    pub approvals: Arc<Approvals>,
    pub slot: Arc<TurnSlot>,
    pub shutdown: CancellationToken,
    /// La fuente de bloqueo del controlador.
    pub lock: watch::Sender<LockState>,
    /// Avisos para decir en voz alta (F5-U03b), con la capacidad del demonio.
    pub announce: mpsc::Sender<String>,
    /// ¿Hay una reunión en curso? Empieza en `false`.
    pub meet: watch::Sender<bool>,
    /// Las emociones que el controlador manda al demonio (MB-16: el guiño de «¿estás ahí?»).
    pub mood: mpsc::Receiver<WireMood>,
    pub runner: FakeRunner,
    pub speaker_calls: Arc<Mutex<Vec<SpeakerCall>>>,
    /// El canal de eventos del hablante (para el modo `Manual`).
    pub speak_tx: mpsc::Sender<SpeakEvent>,
    pub local: Spy,
    pub remote: Option<Spy>,
    pub provider_calls: Arc<AtomicUsize>,
    /// `reset` del VAD: delata que el hilo pasó a `Listen`.
    pub vad_resets: Arc<AtomicUsize>,
    pub wake_probe: Arc<Probe>,
    /// Carpeta de usuario de las herramientas (para crear archivos que aprobar).
    pub home: PathBuf,
    db_path: PathBuf,
    queue: mpsc::Sender<Request>,
    seen_resets: usize,
    pub controller: Option<JoinHandle<Result<(), VoiceError>>>,
    /// Con `start_voice = false`, el controlador sin lanzar, para quien quiera correrlo a su manera.
    pub unstarted: Option<Controller>,
    worker: std::thread::JoinHandle<()>,
    _dirs: (tempfile::TempDir, tempfile::TempDir),
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.shutdown.cancel();
        if let Some(c) = &self.controller {
            c.abort();
        }
    }
}

impl Rig {
    /// Arranca el banco y espera a que el hilo de audio abra el micrófono (si hay controlador).
    pub async fn start(opts: Opts) -> Rig {
        let dir = tempfile::tempdir().expect("tempdir");
        let home_dir = opts.home;
        let db_path = dir.path().join("dayana.db");
        let db = Db::open(&db_path).expect("abrir BD");
        let cfg = ProviderConfig {
            kind: KIND,
            model: format!("{}-model", KIND.name()),
            images: false,
            project: None,
            location: None,
        };
        let mut fake = Fake::new(KIND, false, opts.replies);
        if let Some(d) = opts.provider_delay {
            fake = fake.with_delay(d);
        }
        let provider_calls = fake.counter();
        let router = Router::new(vec![(cfg, Ok(Box::new(fake) as Box<dyn Provider>))]);
        let approvals = Approvals::new();
        let slot = Arc::new(TurnSlot::default());
        let shutdown = CancellationToken::new();
        let link = VoiceLink::new();
        let (queue, rx) = mpsc::channel::<Request>(opts.queue_cap);
        let home = home_dir.path().to_path_buf();
        let runner = opts.runner.clone();

        // El trabajador de verdad, en su hilo con su propio runtime (`Db` no es `Sync`, así que su
        // futuro no puede ir a `tokio::spawn`). Acaba con `shutdown`.
        let worker = std::thread::spawn({
            let (approvals, slot, shutdown) = (approvals.clone(), slot.clone(), shutdown.clone());
            let (home, runner) = (home.clone(), runner.clone());
            move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_time()
                    .build()
                    .expect("runtime del trabajador");
                runtime.block_on(async move {
                    let sudo = SudoSlot::new(Arc::clone(&approvals));
                    let exec = Executor::new(runner);
                    let state = watch::channel(TurnState::Idle).0;
                    let (config_dir, data_dir) = (
                        home.join(".config/dayana"),
                        home.join(".local/share/dayana"),
                    );
                    let tools = ToolCtx {
                        executor: &exec,
                        approvals: &approvals,
                        sudo: &sudo,
                        daemon_exe: Path::new("/nonexistent/bin/dayana"),
                        home: &home,
                        config_dir: &config_dir,
                        data_dir: &data_dir,
                        uid: 1000,
                        daemon_pid: 1,
                        state: &state,
                        apps_off: dayana_common::config::AppsOff::default(),
                    };
                    run_worker(
                        rx,
                        &db,
                        &router,
                        Conversation::new(),
                        &tools,
                        &slot,
                        &shutdown,
                        tokio::sync::mpsc::channel(1).0,
                    )
                    .await;
                });
            }
        });

        if let Some(reason) = opts.pending_at_start {
            drop(pend_on(&approvals, reason));
            for _ in 0..1000 {
                if approvals.watch().borrow().is_some() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            assert!(
                approvals.watch().borrow().is_some(),
                "aprobación de partida"
            );
        }

        // El controlador de voz.
        let mic = Mic::default();
        mic.panic_on_drop
            .store(opts.panicking_source, Ordering::SeqCst);
        let (wake, wake_probe): (Box<dyn WakeDetector>, _) = if opts.panicking_detector {
            (Box::new(PanicWake), Arc::new(Probe::default()))
        } else {
            let (w, p) = MarkerWake::new();
            (Box::new(w), p)
        };
        let (pieces, vad_resets) = test_pieces(wake);
        let (speaker, speak_events, speaker_calls, speak_tx) = FakeSpeaker::with_mode(opts.speaker);
        let local = opts.local.spy();
        let remote = opts.remote.as_ref().map(FakeTranscriber::spy);
        let stt = Fallback::new(
            opts.remote.map(|t| Box::new(t) as Box<dyn Transcriber>),
            Box::new(opts.local),
        );
        let (lock, lock_rx) = watch::channel(opts.lock);
        let (announce, announce_rx) = mpsc::channel(4);
        let (meet, meet_rx) = watch::channel(false);
        let (mood_tx, mood) = mpsc::channel(4);
        let controller = Controller {
            mood: mood_tx,
            launcher: mic.factory(),
            pieces,
            audio: opts.audio,
            stt,
            speaker: Box::new(speaker),
            speak_events,
            link: link.clone(),
            approvals: approvals.clone(),
            queue: queue.clone(),
            slot: slot.clone(),
            shutdown: shutdown.clone(),
            lock: lock_rx,
            announce: announce_rx,
            meet: meet_rx,
            media: None,
        };
        let (controller, unstarted) = if opts.start_voice {
            (Some(tokio::spawn(controller.run())), None)
        } else {
            (None, Some(controller))
        };
        let rig = Rig {
            mic,
            link,
            approvals,
            slot,
            shutdown,
            lock,
            announce,
            meet,
            mood,
            runner,
            speaker_calls,
            speak_tx,
            local,
            remote,
            provider_calls,
            vad_resets,
            wake_probe,
            home,
            db_path,
            queue,
            seen_resets: 0,
            controller,
            unstarted,
            worker,
            _dirs: (dir, home_dir),
        };
        if rig.controller.is_some() {
            let mic = rig.mic.clone();
            rig.until("el hilo de audio abre el micrófono", move || {
                mic.opened() >= 1
            })
            .await;
        }
        rig
    }

    /// Espera (hasta 5 s) a que `cond` sea cierta. Si el controlador murió antes, lo dice: así un
    /// controlador que falta falla enseguida y con su motivo y no por el plazo.
    pub async fn until(&self, what: &str, mut cond: impl FnMut() -> bool) {
        for _ in 0..1000 {
            if cond() {
                return;
            }
            if let Some(c) = &self.controller
                && c.is_finished()
            {
                panic!("el controlador terminó antes de: {what}");
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("no ocurrió en 5 s: {what}");
    }

    pub async fn until_state(&self, want: dayana::daemon::VoiceState) {
        let link = self.link.clone();
        self.until(&format!("el estado de la voz {want:?}"), move || {
            *link.state().borrow() == want
        })
        .await;
    }

    pub async fn until_speaks(&self, n: usize) {
        let calls = self.speaker_calls.clone();
        self.until(&format!("{n} llamadas a speak"), move || {
            speak_calls(&calls).len() >= n
        })
        .await;
    }

    /// Lo que se le pidió decir, en orden (una `Vec` de frases por `speak`).
    pub fn spoken(&self) -> Vec<Vec<String>> {
        speak_calls(&self.speaker_calls)
    }

    pub fn calls(&self) -> Vec<SpeakerCall> {
        self.speaker_calls.lock().expect("mutex").clone()
    }

    pub fn count(&self, call: &SpeakerCall) -> usize {
        self.calls().iter().filter(|c| *c == call).count()
    }

    /// «Dayana» sin aprobación pendiente: a escuchar. Vuelve con el hilo ya en `Listen`.
    pub async fn wake_and_listen(&mut self) {
        self.mic.wake();
        self.listen_ready().await;
    }

    /// Espera a que el hilo pase a `Listen` (lo delata el `reset` del VAD). Tras hablar la voz, el
    /// seguimiento ignora `SpeechStart` durante la guarda de eco: se deja pasar.
    pub async fn listen_ready(&mut self) {
        let (resets, seen) = (self.vad_resets.clone(), self.seen_resets);
        self.until("el hilo de audio pasa a Listen", move || {
            resets.load(Ordering::SeqCst) > seen
        })
        .await;
        self.seen_resets = self.vad_resets.load(Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(450)).await;
    }

    /// Una aprobación pendiente de verdad (como la dejaría un turno): `Reason::Sudo` da una `sudo`,
    /// `UnverifiedCommand` una `normal`. El futuro da la decisión final.
    pub fn pend(&self, reason: Reason) -> JoinHandle<Decision> {
        pend_on(&self.approvals, reason)
    }

    /// Encola un texto como lo haría `SendText`.
    pub fn send_text(&self, input: &str) -> oneshot::Receiver<Reply> {
        let (reply, _token) =
            enqueue(&self.queue, &self.shutdown, input, true, TurnChannel::Text).expect("encola");
        reply
    }

    /// `(tool, approval, approved_by)` de cada fila de `actions`.
    pub fn actions(&self) -> Vec<(String, String, Option<String>)> {
        Connection::open(&self.db_path)
            .expect("abrir BD para leer")
            .prepare("SELECT tool, approval, approved_by FROM actions ORDER BY id")
            .expect("preparar")
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .expect("consulta")
            .collect::<Result<_, _>>()
            .expect("filas")
    }

    /// `(role, texto)` de los turnos de la última sesión del canal `voice`, y cuántas sesiones hay.
    pub fn voice_session(&self) -> (usize, Vec<String>) {
        let conn = Connection::open(&self.db_path).expect("abrir BD para leer");
        let ids: Vec<i64> = conn
            .prepare("SELECT id FROM sessions WHERE channel = ?1 ORDER BY id")
            .expect("preparar")
            .query_map(["voice"], |r| r.get(0))
            .expect("consulta")
            .collect::<Result<_, _>>()
            .expect("filas");
        let roles = ids.last().map_or_else(Vec::new, |id| {
            conn.prepare("SELECT role FROM turns WHERE session_id = ?1 ORDER BY seq")
                .expect("preparar")
                .query_map([id], |r| r.get(0))
                .expect("consulta")
                .collect::<Result<_, _>>()
                .expect("filas")
        });
        (ids.len(), roles)
    }
}

fn pend_on(approvals: &Arc<Approvals>, reason: Reason) -> JoinHandle<Decision> {
    let approvals = approvals.clone();
    let text = approval_text(reason);
    tokio::spawn(async move { approvals.request(text, &CancellationToken::new()).await })
}

/// El texto de la aprobación de `pend`, para quien la pida a mano (sin tarea aparte).
pub fn approval_text(reason: Reason) -> ApprovalText {
    let action = Action::Command(CommandLine {
        command: "true".into(),
        why: String::new(),
    });
    describe(&action, &Risk::Confirm(reason), "").expect("cabe en la ventana")
}

fn speak_calls(calls: &Mutex<Vec<SpeakerCall>>) -> Vec<Vec<String>> {
    calls
        .lock()
        .expect("mutex")
        .iter()
        .filter_map(|c| match c {
            SpeakerCall::Speak(s) => Some(s.clone()),
            _ => None,
        })
        .collect()
}

/// Espera como mucho 5 s; si no, la prueba falla con `what`.
pub async fn within<T>(what: &str, f: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(5), f)
        .await
        .unwrap_or_else(|_| panic!("no ocurrió en 5 s: {what}"))
}
