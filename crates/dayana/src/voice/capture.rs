//! Captura del micrófono con `pw-record` e hilo de audio (F3-U02; RF-03.1, RF-02.1c, ADR-03, ADR-24,
//! R-30, R-34). El audio nace y muere en el hilo: solo salen eventos (`AudioEvent`).

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io::{self, Read};
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Child, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::mpsc::{Receiver, SendError, TryRecvError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use dayana_voice::segment::{
    MAX_PHRASE_FRAMES, MIN_PHRASE_FRAMES, Ring, SILENCE_FRAMES, SegEvent, Segmenter,
};
use dayana_voice::vad::{SpeechDetector, VadError};
use dayana_voice::wake::{FRAME_SAMPLES, Refractory, SAMPLE_RATE, WakeDetector};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;
use serde_json::Value;
use tokio::sync::mpsc;
use tokio::sync::mpsc::error::TrySendError;
use tokio_util::sync::CancellationToken;

use crate::exec::{CmdSpec, CommandRunner};
use crate::policy::blacklist::SYSTEM_PATH;
use crate::reaper::{self, Own};

/// Bytes de una trama: `FRAME_SAMPLES` muestras f32 little-endian.
pub const FRAME_BYTES: usize = FRAME_SAMPLES * 4;
/// Capacidad del canal de eventos del hilo hacia el demonio.
pub const EVENT_CHANNEL: usize = 8;
/// Espera máxima para recoger a `pw-record` tras matarlo.
const REAP_LIMIT: Duration = Duration::from_secs(2);
/// Límites de `AudioConfig::poll`: por encima, `stop` y el vigilante tardarían demasiado.
const POLL_MIN: Duration = Duration::from_millis(1);
const POLL_MAX: Duration = Duration::from_secs(5);
/// Fallos seguidos del VAD que dan la escucha por sorda: 31 tramas ≈ 1 s.
pub const VAD_FAIL_FRAMES: u32 = 31;
/// Plazo mínimo entre avisos de fallos del VAD: con fallos sueltos saldrían hasta ~16 por segundo.
const VAD_WARN_EVERY: Duration = Duration::from_secs(30);

// Durante una racha de fallos todo es silencio: la frase abierta se cierra (y se descarta) antes de
// llegar a `VadFailed`, así que nunca sale una frase truncada por el fallo.
const _: () = assert!(VAD_FAIL_FRAMES as usize > SILENCE_FRAMES);

/// Tramas desde el `SpeechStart` a partir de las que un descarte es «demasiado larga» (M8). Una
/// corta se descarta a lo sumo a `MIN + SILENCE` tramas; una larga, al pasar de `MAX`.
const LONG_FROM: u64 = (MAX_PHRASE_FRAMES / 2) as u64;
const _: () = assert!(MIN_PHRASE_FRAMES + SILENCE_FRAMES < MAX_PHRASE_FRAMES / 2);

// ---------------------------------------------------------------------------------------------
// Lector de tramas
// ---------------------------------------------------------------------------------------------

/// Resultado de una lectura del [`FrameReader`].
#[derive(Debug, PartialEq)]
pub enum Next {
    /// Una trama completa de `FRAME_SAMPLES` muestras.
    Frame(Vec<f32>),
    /// Aún no hay una trama entera (lectura parcial, `WouldBlock` o `Interrupted`): volver a probar.
    Pending,
    /// Fin del flujo. Un resto incompleto se descarta: el flujo está muerto.
    Eof,
}

/// Convierte bytes f32 LE en tramas. Hace UNA lectura por llamada y nunca pide más de lo que falta
/// para completar la trama, así que un resto parcial se conserva hasta que llegue lo demás.
pub struct FrameReader<R> {
    pub(crate) inner: R,
    buf: Vec<u8>,
}

impl<R: Read> FrameReader<R> {
    #[must_use]
    pub fn new(inner: R) -> FrameReader<R> {
        FrameReader {
            inner,
            buf: Vec::with_capacity(FRAME_BYTES),
        }
    }

    /// Bytes de una trama a medias que se conservan.
    #[cfg(test)]
    #[must_use]
    fn buffered(&self) -> usize {
        self.buf.len()
    }

    /// Una lectura y, si completa una trama, la devuelve. Los errores de E/S (salvo `WouldBlock` e
    /// `Interrupted`, que dan `Pending`) se propagan.
    pub(crate) fn next_frame(&mut self) -> io::Result<Next> {
        let have = self.buf.len();
        self.buf.resize(FRAME_BYTES, 0);
        let read = self.inner.read(&mut self.buf[have..]);
        match read {
            Ok(0) => {
                self.buf.clear();
                Ok(Next::Eof)
            }
            Ok(n) if have + n == FRAME_BYTES => {
                let frame = self
                    .buf
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|b| f32::from_le_bytes(*b))
                    .collect();
                self.buf.clear();
                Ok(Next::Frame(frame))
            }
            Ok(n) => {
                self.buf.truncate(have + n);
                Ok(Next::Pending)
            }
            Err(e) => {
                self.buf.truncate(have);
                match e.kind() {
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted => Ok(Next::Pending),
                    _ => Err(e),
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Vigilante (R-30), puro
// ---------------------------------------------------------------------------------------------

/// Plazos del vigilante. Todos deben ser > 0 (`spawn` lo comprueba).
#[derive(Debug, Clone, Copy)]
pub struct WatchdogTiming {
    /// Silencio (sin tramas) que dispara el primer relanzamiento.
    pub silence: Duration,
    /// Espera tras el primer relanzamiento antes del segundo.
    pub second: Duration,
    /// Espera entre los relanzamientos siguientes.
    pub then: Duration,
    /// Tramas seguidas (sin huecos mayores que esto) que dan por recuperada una caída.
    pub recovery: Duration,
}

impl Default for WatchdogTiming {
    /// 3 s, 3 s y 30 s (R-30); 1 s de tramas para darlo por recuperado.
    fn default() -> Self {
        WatchdogTiming {
            silence: Duration::from_secs(3),
            second: Duration::from_secs(3),
            then: Duration::from_secs(30),
            recovery: Duration::from_secs(1),
        }
    }
}

/// Qué debe hacer el hilo tras `Watchdog::check`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Aún no toca relanzar.
    Wait,
    /// Relanzar `pw-record`; `restarts` cuenta los de esta caída (desde 1). `log`: toca `error!`
    /// (el 1.º, el 3.º y luego cada 10.º —13, 23…, ≈ 5 min—; los demás no, para no inundar).
    Restart { restarts: u32, log: bool },
}

/// Decide cuándo relanzar. No lee el reloj: recibe los instantes.
///
/// Calendario desde el último instante con tramas o el último relanzamiento: relanzamiento 1 a
/// `silence`; 2 a `second`; del 3 en adelante, cada `then`. Una trama suelta lo pospone, pero la
/// cuenta solo vuelve a 0 tras `recovery` de tramas seguidas: una fuente que manda una trama y muere
/// no reinicia el calendario.
pub struct Watchdog {
    timing: WatchdogTiming,
    since: Instant,
    restarts: u32,
    /// Inicio de la racha de tramas en curso.
    streak: Option<Instant>,
}

impl Watchdog {
    /// Vigilante sin relanzamientos; el primer plazo cuenta desde `now`.
    #[must_use]
    pub fn new(timing: WatchdogTiming, now: Instant) -> Watchdog {
        Watchdog {
            timing,
            since: now,
            restarts: 0,
            streak: None,
        }
    }

    /// Llegó una trama en `now`. `true` si con ella se recupera una caída (había relanzamientos y
    /// ya van `recovery` de tramas seguidas): la cuenta vuelve a 0.
    pub fn frame(&mut self, now: Instant) -> bool {
        let start = match self.streak {
            Some(s) if now.saturating_duration_since(self.since) <= self.timing.recovery => s,
            _ => now,
        };
        self.streak = Some(start);
        self.since = now;
        if self.restarts > 0 && now.saturating_duration_since(start) >= self.timing.recovery {
            self.restarts = 0;
            return true;
        }
        false
    }

    /// `Restart` si toca (y apunta `now` como último relanzamiento); si no, `Wait`.
    pub fn check(&mut self, now: Instant) -> Verdict {
        let wait = match self.restarts {
            0 => self.timing.silence,
            1 => self.timing.second,
            _ => self.timing.then,
        };
        if now.saturating_duration_since(self.since) < wait {
            return Verdict::Wait;
        }
        self.since = now;
        self.streak = None;
        self.restarts = self.restarts.saturating_add(1);
        let n = self.restarts;
        Verdict::Restart {
            restarts: n,
            log: n == 1 || n % 10 == 3,
        }
    }
}

/// Límite de ritmo de los avisos de rachas de fallos del VAD. No lee el reloj: recibe los instantes.
#[derive(Debug, Default)]
struct VadReport {
    /// Último aviso (`warn!` de rachas o `error!` de `VadFailed`).
    last: Option<Instant>,
    /// Rachas cerradas y sus tramas desde el último `warn!`.
    streaks: u32,
    frames: u64,
}

impl VadReport {
    /// Se cerró en `now` una racha de `frames` tramas. `Some((rachas, tramas))` acumuladas, esta
    /// incluida, si ya pasó `VAD_WARN_EVERY` desde el último aviso (o no lo hubo); si no, `None`.
    fn closed(&mut self, frames: u32, now: Instant) -> Option<(u32, u64)> {
        self.streaks = self.streaks.saturating_add(1);
        self.frames = self.frames.saturating_add(u64::from(frames));
        if self
            .last
            .is_some_and(|t| now.saturating_duration_since(t) < VAD_WARN_EVERY)
        {
            return None;
        }
        self.last = Some(now);
        self.flush()
    }

    /// Salió otro aviso en `now`: los `warn!` siguientes esperan su plazo.
    fn alerted(&mut self, now: Instant) {
        self.last = Some(now);
    }

    /// Lo acumulado sin avisar, sin mirar el plazo (al terminar el hilo, para no perderlo).
    fn flush(&mut self) -> Option<(u32, u64)> {
        if self.streaks == 0 {
            return None;
        }
        let pending = (self.streaks, self.frames);
        (self.streaks, self.frames) = (0, 0);
        Some(pending)
    }
}

// ---------------------------------------------------------------------------------------------
// `pw-record`
// ---------------------------------------------------------------------------------------------

/// Orden ya resuelta: programa con ruta absoluta, argv y el entorno COMPLETO del hijo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordCommand {
    /// Ruta absoluta (`spawn_recorder` rechaza las relativas: nada de buscar en `PATH`).
    pub program: PathBuf,
    /// Argumentos, sin el programa.
    pub args: Vec<OsString>,
    /// Es todo el entorno: el hijo se lanza con `env_clear()`.
    pub env: Vec<(OsString, OsString)>,
}

/// Orden de `pw-record` (C7): programa buscado SOLO en `dirs` (en producción, `SYSTEM_PATH`, nunca el
/// `PATH` del usuario) y que sea un archivo ejecutable; argv `--raw --rate 16000 --channels 1
/// --format f32 -`; entorno solo `XDG_RUNTIME_DIR`. `NotFound` si no está en `dirs`.
pub fn pw_record(dirs: &[PathBuf], runtime_dir: &OsStr) -> io::Result<RecordCommand> {
    let program = find_program(dirs, "pw-record")?;
    let args = [
        "--raw",
        "--rate",
        "16000",
        "--channels",
        "1",
        "--format",
        "f32",
        "-",
    ]
    .map(OsString::from)
    .to_vec();
    // Sin `HOME`: así no lee `~/.config/pipewire/client.conf` (que puede lanzar programas). En R-4
    // (2026-11-15, PipeWire 1.4) graba igual sin él.
    let env = vec![(OsString::from("XDG_RUNTIME_DIR"), runtime_dir.to_owned())];
    Ok(RecordCommand { program, args, env })
}

/// Primer `dirs/name` que sea un archivo ejecutable; nunca se mira el `PATH`. `NotFound` si no hay.
pub(crate) fn find_program(dirs: &[PathBuf], name: &str) -> io::Result<PathBuf> {
    // `metadata` sigue los enlaces (Debian enlaza `pw-record` a `pw-cat`) y descarta las carpetas.
    dirs.iter()
        .map(|d| d.join(name))
        .find(|p| {
            p.metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("{name} no está en las carpetas del sistema"),
            )
        })
}

// ---------------------------------------------------------------------------------------------
// `pw-dump` y `--target` (la voz, M10, y Meet)
// ---------------------------------------------------------------------------------------------

/// El volcado de `pw-dump` no se pudo leer. Nunca cita el contenido (puede llevar nombres de
/// ventanas, de dispositivos o de personas).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DumpError {
    /// No es JSON; dónde falló, sin el texto.
    Json { line: usize, column: usize },
    /// Es JSON, pero no una lista de objetos.
    NotArray,
}

impl fmt::Display for DumpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DumpError::Json { line, column } => write!(
                f,
                "la salida de pw-dump no es JSON válido (línea {line}, columna {column})"
            ),
            DumpError::NotArray => f.write_str("la salida de pw-dump no es una lista"),
        }
    }
}

impl std::error::Error for DumpError {}

/// `true` si el volcado trae un nodo (`PipeWire:Interface:Node`) con `node.name == name` exacto.
/// El error nunca cita el volcado.
pub fn has_node(json: &[u8], name: &str) -> Result<bool, DumpError> {
    Ok(parse_dump(json)?.iter().any(|node| {
        node["type"] == "PipeWire:Interface:Node" && node["info"]["props"]["node.name"] == name
    }))
}

/// El volcado como lista de objetos.
pub(crate) fn parse_dump(json: &[u8]) -> Result<Vec<Value>, DumpError> {
    // El error de serde puede citar trozos del volcado: solo se toma la posición.
    let dump: Value = serde_json::from_slice(json).map_err(|e| DumpError::Json {
        line: e.line(),
        column: e.column(),
    })?;
    match dump {
        Value::Array(nodes) => Ok(nodes),
        _ => Err(DumpError::NotArray),
    }
}

/// Ejecuta `pw-dump` (`spec`) y devuelve su salida. El error nunca cita el volcado.
pub async fn run_dump<R: CommandRunner>(
    runner: &R,
    spec: &CmdSpec,
    cancel: &CancellationToken,
) -> Result<Vec<u8>, String> {
    let out = runner.run(spec.clone(), cancel).await;
    if let Some(e) = out.launch_error {
        return Err(format!("pw-dump no se pudo lanzar: {e}"));
    }
    if out.timed_out || out.cancelled {
        return Err("pw-dump no respondió a tiempo".into());
    }
    if out.exit_code != Some(0) {
        return Err(format!("pw-dump falló (código {:?})", out.exit_code));
    }
    Ok(out.stdout)
}

/// `base` grabando la fuente de nombre `name`: `--target`, `<name>` antes del `-` final. `InvalidInput`
/// si `base` no acaba en `-`.
pub fn pw_record_source(base: RecordCommand, name: &str) -> io::Result<RecordCommand> {
    before_dash(base, [OsString::from("--target"), OsString::from(name)])
}

/// Mete `extra` antes del último `-` de `base`; `InvalidInput` si no hay.
pub(crate) fn before_dash<const N: usize>(
    mut base: RecordCommand,
    extra: [OsString; N],
) -> io::Result<RecordCommand> {
    let at = base.args.iter().rposition(|a| a == "-").ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "la orden de pw-record no escribe en stdout («-»)",
        )
    })?;
    base.args.splice(at..at, extra);
    Ok(base)
}

/// Como [`pw_record`], con `SYSTEM_PATH` y el `XDG_RUNTIME_DIR` del demonio.
pub fn pw_record_system() -> io::Result<RecordCommand> {
    pw_record_env(&system_dirs(), |name| std::env::var_os(name))
}

fn system_dirs() -> Vec<PathBuf> {
    SYSTEM_PATH.iter().map(PathBuf::from).collect()
}

/// [`pw_record`] con las variables que da `var` (en producción, el entorno del demonio).
fn pw_record_env(
    dirs: &[PathBuf],
    var: impl Fn(&str) -> Option<OsString>,
) -> io::Result<RecordCommand> {
    // Sin `XDG_RUNTIME_DIR`, `pw-record` no encuentra PipeWire: mejor un error claro que un hijo mudo.
    let get = |name: &str| {
        var(name).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("falta {name} en el entorno del demonio"),
            )
        })
    };
    pw_record(dirs, &get("XDG_RUNTIME_DIR")?)
}

/// `pw-record` (o lo que haga de él) en marcha. Al soltarse mata al hijo y lo recoge (`std::process::Child`
/// no tiene `kill_on_drop`); luego suelta el `Own`.
pub struct Recorder {
    child: Child,
    stdout: ChildStdout,
    _own: Own,
}

impl Recorder {
    /// Pid del hijo (para las pruebas y el registro).
    #[must_use]
    pub fn pid(&self) -> u32 {
        self.child.id()
    }
}

impl Read for Recorder {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.stdout.read(buf)
    }
}

impl AsFd for Recorder {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.stdout.as_fd()
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        let pid = self.child.id();
        // `kill` sobre un hijo que ya salió es inocuo. Si falla, no se espera: no hay garantía de
        // que vaya a salir, y bloquear aquí dejaría el hilo de audio colgado.
        let limit = match self.child.kill() {
            Ok(()) => REAP_LIMIT,
            Err(e) => {
                tracing::warn!(pid, "voz: no se pudo matar a pw-record: {e}");
                Duration::ZERO
            }
        };
        let end = Instant::now() + limit;
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => {
                    tracing::debug!(pid, "voz: pw-record parado");
                    return;
                }
                Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(5)),
                Ok(None) => {
                    // El `Own` se suelta igual: el barrido del reaper lo recogerá cuando salga.
                    tracing::warn!(pid, "voz: pw-record no salió tras matarlo; se deja");
                    return;
                }
                Err(e) => {
                    tracing::warn!(pid, "voz: no se pudo recoger a pw-record: {e}");
                    return;
                }
            }
        }
    }
}

/// Lanza `cmd` con `env_clear()` + `cmd.env`, `current_dir("/")`, stdin y stderr a nulo y stdout
/// por tubería, dentro de `reaper::spawn_own`. `InvalidInput` si `cmd.program` no es absoluto.
pub fn spawn_recorder(cmd: &RecordCommand) -> io::Result<Recorder> {
    if !cmd.program.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "el programa de captura debe ir con ruta absoluta",
        ));
    }
    let mut c = Command::new(&cmd.program);
    c.args(&cmd.args)
        .env_clear()
        .envs(cmd.env.iter().map(|(k, v)| (k, v)))
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    // Como hijo propio (F2-U19): `reaper::sweep` no se lo quita.
    #[allow(clippy::disallowed_methods)]
    let (mut child, own) = reaper::spawn_own(|| c.spawn(), |c: &Child| Some(c.id()))?;
    let Some(stdout) = child.stdout.take() else {
        // No pasa con `Stdio::piped()`; si pasara, no se deja el hijo suelto.
        if let Err(e) = child.kill().and_then(|()| child.wait().map(drop)) {
            tracing::warn!(
                pid = child.id(),
                "voz: no se pudo matar al hijo sin stdout: {e}"
            );
        }
        return Err(io::Error::other("el hijo se lanzó sin stdout"));
    };
    tracing::info!(pid = child.id(), "voz: pw-record lanzado");
    Ok(Recorder {
        child,
        stdout,
        _own: own,
    })
}

// ---------------------------------------------------------------------------------------------
// Hilo de audio
// ---------------------------------------------------------------------------------------------

/// Modo del hilo. Arranca en `DetectorOnly`. Para pararlo: `AudioThread::stop` o soltarlo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Solo detector (en reposo).
    DetectorOnly,
    /// Escucha una orden: VAD y segmentador; el detector sigue viendo todas las tramas.
    Listen,
}

/// Lo que el hilo manda al demonio. Hasta U03 no llevaba audio; `Phrase` sí (la única vía por la que
/// sale audio del hilo, y solo desde «detección − 10 tramas»: RF-02.1c), así que ya no es `Copy`.
/// Cada `SpeechStart` se cierra con `Phrase`, `SpeechDiscarded` o `VadFailed` (o con un cambio de
/// modo o un relanzamiento, que tiran la frase en curso).
#[derive(Clone, PartialEq)]
pub enum AudioEvent {
    /// Activación aceptada por el filtro refractario; `at` = muestras alimentadas hasta el final de
    /// la trama que la disparó (el contador sigue aunque se relance `pw-record`).
    Wake { at: u64 },
    /// El micrófono no da audio y se relanza `pw-record` (para la isla, F4). Va con los
    /// relanzamientos que dejan `error!`: el 1.º de la caída, el 3.º y cada 10.º después.
    Deaf { restarts: u32 },
    /// Tras una caída, vuelve a llegar audio seguido.
    Recovered,
    /// Solo en `Listen`: el VAD oyó la primera trama con voz de una frase.
    SpeechStart,
    /// Solo en `Listen`: frase completa (f32 mono a 16 kHz, con el previo y el silencio final que
    /// fija `Segmenter`).
    Phrase(Vec<f32>),
    /// Solo en `Listen`: la frase del último `SpeechStart` se tiró (corta, larga o cerrada sobre una
    /// trama que el VAD no pudo evaluar).
    SpeechDiscarded,
    /// Solo en `Listen`: el VAD lleva `VAD_FAIL_FRAMES` tramas seguidas fallando; una vez por racha.
    VadFailed,
}

impl fmt::Debug for AudioEvent {
    /// `Phrase(<n> muestras)`: el audio no sale ni por un `{:?}` en el registro.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AudioEvent::Wake { at } => f.debug_struct("Wake").field("at", at).finish(),
            AudioEvent::Deaf { restarts } => {
                f.debug_struct("Deaf").field("restarts", restarts).finish()
            }
            AudioEvent::Recovered => f.write_str("Recovered"),
            AudioEvent::SpeechStart => f.write_str("SpeechStart"),
            AudioEvent::Phrase(audio) => write!(f, "Phrase({} muestras)", audio.len()),
            AudioEvent::SpeechDiscarded => f.write_str("SpeechDiscarded"),
            AudioEvent::VadFailed => f.write_str("VadFailed"),
        }
    }
}

/// Fuente de bytes con descriptor para `poll`: `Recorder` en producción, sockets en las pruebas.
pub trait Source: Read + AsFd + Send {
    /// Cómo salió el proceso detrás de la fuente, si lo hay y ya salió (solo para el registro).
    fn exit_status(&mut self) -> Option<ExitStatus> {
        None
    }
}

impl Source for Recorder {
    fn exit_status(&mut self) -> Option<ExitStatus> {
        // El EOF llega al cerrar el hijo su stdout, un instante antes de que salga: se le dan 50 ms.
        let end = Instant::now() + Duration::from_millis(50);
        loop {
            match self.child.try_wait() {
                Ok(Some(status)) => return Some(status),
                Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(2)),
                Ok(None) => return None,
                Err(e) => {
                    tracing::debug!(pid = self.pid(), "voz: try_wait de pw-record: {e}");
                    return None;
                }
            }
        }
    }
}

/// Abre una fuente nueva; el hilo la llama al principio y en cada relanzamiento. Un `Err` cuenta
/// como silencio: el vigilante decide cuándo reintentar.
pub type Launcher = Box<dyn FnMut() -> io::Result<Box<dyn Source>> + Send>;

/// Plazos del hilo.
#[derive(Debug, Clone, Copy)]
pub struct AudioConfig {
    /// Espera máxima de cada `poll` (100 ms en producción; entre 1 ms y 5 s).
    pub poll: Duration,
    pub watchdog: WatchdogTiming,
}

impl Default for AudioConfig {
    fn default() -> Self {
        AudioConfig {
            poll: Duration::from_millis(100),
            watchdog: WatchdogTiming::default(),
        }
    }
}

/// `InvalidInput` si `poll` no está entre 1 ms y 5 s o algún plazo del vigilante es 0.
fn validate(config: &AudioConfig) -> io::Result<()> {
    let w = config.watchdog;
    if !(POLL_MIN..=POLL_MAX).contains(&config.poll) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "poll debe estar entre 1 ms y 5 s",
        ));
    }
    if [w.silence, w.second, w.then, w.recovery].contains(&Duration::ZERO) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "los plazos del vigilante deben ser > 0",
        ));
    }
    Ok(())
}

/// Las piezas que el hilo toma prestadas y devuelve al pararse, para relanzarlo sin recargarlas.
pub struct Pieces {
    pub detector: Box<dyn WakeDetector>,
    pub refractory: Refractory,
    pub ring: Ring,
    /// Solo se usa en `Listen` (en producción, `Vad`). Un `Err` cuenta como silencio (falla cerrado).
    /// Al cerrarse una racha de fallos sale un `warn!` («el VAD falló en <n> tramas en <r> racha(s)»),
    /// como mucho uno cada `VAD_WARN_EVERY`: las rachas de entretanto se suman al siguiente, y lo que
    /// quede se avisa al terminar el hilo. A las `VAD_FAIL_FRAMES` tramas seguidas, además, `error!`
    /// y `AudioEvent::VadFailed`. El hilo llama a `reset()` al pasar a `Listen` y en cada
    /// relanzamiento de la fuente.
    pub vad: Box<dyn SpeechDetector>,
    /// Solo se usa en `Listen`. Al pasar a `Listen` el hilo llama a `begin(&ring)`; al volver a
    /// `DetectorOnly`, a `reset()`; y en cada relanzamiento de `pw-record` en `Listen`, a
    /// `begin(&ring)` con el anillo ya vacío (la frase en curso no cruza una caída).
    pub segmenter: Segmenter,
}

/// El hilo en marcha. Soltarlo lo para igual que `stop` (sin esperar ni devolver las piezas).
pub struct AudioThread {
    handle: JoinHandle<Pieces>,
    mode: std::sync::mpsc::Sender<Mode>,
}

/// Lanza el hilo. Por cada trama: `Ring::push`, `detector.feed`, y si detecta, `Refractory::accept`
/// con el contador de muestras; una aceptada va por `events.try_send(AudioEvent::Wake)`. En `Listen`
/// además, `vad` y `segmenter.push` (por ese orden): salen `SpeechStart`, `Phrase` y
/// `SpeechDiscarded`. Con el canal lleno el evento se descarta con UN `warn!` cuyo texto contiene
/// «canal de eventos lleno»; un `Phrase` perdido así deja su propio `error!` («se perdió una frase»).
/// `Deaf` y `Recovered` no se descartan: el último se reintenta en cada vuelta hasta que entre.
/// En cada relanzamiento con éxito salvo el primero del hilo, `detector.reset()` y `ring.clear()`;
/// también en el primero si el anillo trae audio de un hilo anterior. Al abrir la primera fuente del
/// hilo, `refractory.reset()`.
/// Si el demonio suelta el receptor de eventos, el hilo termina. `InvalidInput` si `config` no vale.
pub fn spawn(
    launcher: Launcher,
    pieces: Pieces,
    events: mpsc::Sender<AudioEvent>,
    config: AudioConfig,
) -> io::Result<AudioThread> {
    validate(&config)?;
    let timeout = Timespec::try_from(config.poll)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, format!("poll: {e}")))?;
    let (mode, modes) = std::sync::mpsc::channel();
    let worker = Worker {
        launcher,
        pieces,
        events,
        samples: 0,
        opened: false,
        warned_full: false,
        edge: None,
        vad_streak: 0,
        vad_error: String::new(),
        vad_report: VadReport::default(),
        speech_at: 0,
        mode: Mode::DetectorOnly,
        cause: SILENT.to_owned(),
    };
    let handle = std::thread::Builder::new()
        .name("dayana-audio".into())
        .spawn(move || worker.run(&modes, &timeout, config))?;
    Ok(AudioThread { handle, mode })
}

/// Motivo cuando la fuente está abierta pero no manda nada.
const SILENT: &str = "pw-record no manda tramas";
const CLOSED: &str = "voz: el demonio soltó el canal de eventos; el hilo de audio termina";

/// Estado del hilo de audio.
struct Worker {
    launcher: Launcher,
    pieces: Pieces,
    events: mpsc::Sender<AudioEvent>,
    /// Muestras alimentadas desde que arrancó el hilo; sigue tras un relanzamiento.
    samples: u64,
    /// Ya hubo una fuente abierta: las siguientes son un flujo nuevo y piden `detector.reset()`.
    opened: bool,
    /// Ya se avisó de que el canal está lleno (se vuelve a avisar tras un envío que entre).
    warned_full: bool,
    /// El último `Deaf` / `Recovered` que no cupo en el canal: se reintenta en cada vuelta hasta que
    /// entre. Si se perdiera, la isla se quedaría en «sin audio» (o al revés) para siempre.
    edge: Option<AudioEvent>,
    /// Tramas seguidas en que el VAD falló, y su último error (para el aviso al cerrarse la racha).
    vad_streak: u32,
    vad_error: String,
    vad_report: VadReport,
    /// `samples` al empezar la trama del último `SpeechStart`: la duración de un descarte (M8).
    speech_at: u64,
    /// El modo vigente; en `DetectorOnly` ni el VAD ni el segmentador corren.
    mode: Mode,
    /// Por qué murió (o no se abrió) la última fuente; va en el `error!` del vigilante.
    cause: String,
}

/// Qué pasó en una vuelta de lectura.
enum Step {
    Going,
    /// La fuente murió (EOF o error): se suelta y el vigilante decide cuándo relanzar.
    Dead,
    /// El demonio soltó el receptor de eventos: nadie escucha, el hilo termina.
    Closed,
}

impl Worker {
    fn run(mut self, modes: &Receiver<Mode>, timeout: &Timespec, config: AudioConfig) -> Pieces {
        let mut watchdog = Watchdog::new(config.watchdog, Instant::now());
        let mut reader = self.open();
        // Sin `AudioThread` (soltado o `stop`) nadie manda: el micrófono no se queda sin dueño.
        while self.apply_modes(modes) {
            if self.events.is_closed() {
                tracing::error!("{CLOSED}");
                break;
            }
            if let Some(edge) = self.edge.take()
                && let Step::Closed = self.emit(edge)
            {
                break;
            }
            match reader.as_mut() {
                Some(r) => match self.step(r, timeout, &mut watchdog) {
                    Step::Going => {}
                    Step::Dead => reader = None,
                    Step::Closed => break,
                },
                // Sin fuente no hay descriptor que esperar: se duerme lo mismo que un `poll`.
                None => std::thread::sleep(config.poll),
            }
            if let Verdict::Restart { restarts, log } = watchdog.check(Instant::now()) {
                if log {
                    tracing::error!(
                        restarts,
                        "voz: el micrófono no da audio; se relanza pw-record (relanzamiento \
                         {restarts}; último motivo: {})",
                        self.cause
                    );
                    if let Step::Closed = self.emit(AudioEvent::Deaf { restarts }) {
                        break;
                    }
                }
                // Primero muere el hijo viejo: nunca hay dos micrófonos abiertos.
                drop(reader.take());
                reader = self.open();
            }
        }
        // Mata y recoge al hijo antes de devolver las piezas.
        drop(reader);
        self.end_vad_streak();
        if let Some(lost) = self.vad_report.flush() {
            self.warn_vad(lost);
        }
        // Ningún audio se queda dentro de las piezas devueltas.
        self.pieces.segmenter.reset();
        self.pieces
    }

    /// Abre una fuente; un `Err` es silencio para el vigilante, que lo registra con el motivo.
    fn open(&mut self) -> Option<FrameReader<Box<dyn Source>>> {
        match (self.launcher)() {
            Ok(source) => {
                if !self.opened {
                    // Hilo nuevo: `samples` vuelve a 0; sin esto, una marca del hilo nuevo dentro de
                    // [última aceptada, última + ventana) se descartaría como repetida.
                    self.pieces.refractory.reset();
                }
                // Anillo con audio en la 1.ª fuente = piezas de un hilo anterior (cada trama pasa por
                // el anillo y solo se vacía aquí): también es un flujo nuevo. Contrato: el anillo
                // solo se vacía en `open()`; si algún día se vaciara al parar (privacidad), este
                // criterio fallaría y habría que pasar a un campo explícito en `Pieces`.
                if self.opened || !self.pieces.ring.is_empty() {
                    // Flujo nuevo: ni el estado del detector ni el audio previo a la caída se mezclan.
                    self.pieces.detector.reset();
                    self.pieces.vad.reset();
                    self.pieces.ring.clear();
                    if self.mode == Mode::Listen {
                        // La frase en curso no cruza la caída: se empieza con el anillo vacío.
                        self.pieces.segmenter.begin(&self.pieces.ring);
                    }
                }
                self.opened = true;
                SILENT.clone_into(&mut self.cause);
                Some(FrameReader::new(source))
            }
            Err(e) => {
                tracing::debug!("voz: no se pudo lanzar pw-record: {e}");
                self.cause = format!("no se pudo lanzar pw-record: {e}");
                None
            }
        }
    }

    /// Espera datos un `poll` como mucho y, si hay, hace una lectura.
    fn step(
        &mut self,
        reader: &mut FrameReader<Box<dyn Source>>,
        timeout: &Timespec,
        watchdog: &mut Watchdog,
    ) -> Step {
        let mut fds = [PollFd::new(&reader.inner, PollFlags::IN)];
        match poll(&mut fds, Some(timeout)) {
            Ok(0) | Err(Errno::INTR) => return Step::Going,
            Ok(_) => {}
            Err(e) => return self.died(reader, format!("poll de la captura falló: {e}")),
        }
        match reader.next_frame() {
            Ok(Next::Frame(frame)) => {
                if watchdog.frame(Instant::now()) {
                    tracing::info!("voz: el micrófono vuelve a dar audio");
                    if let Step::Closed = self.emit(AudioEvent::Recovered) {
                        return Step::Closed;
                    }
                }
                self.feed(&frame)
            }
            Ok(Next::Pending) => Step::Going,
            Ok(Next::Eof) => self.died(reader, "pw-record cerró su salida".to_owned()),
            Err(e) => self.died(reader, format!("error al leer de pw-record: {e}")),
        }
    }

    /// La fuente murió por `what`: se apunta el motivo (con el `ExitStatus` si el hijo ya salió).
    fn died(&mut self, reader: &mut FrameReader<Box<dyn Source>>, what: String) -> Step {
        self.cause = match reader.inner.exit_status() {
            Some(status) => format!("{what} ({status})"),
            None => what,
        };
        tracing::debug!("voz: la fuente de audio murió: {}", self.cause);
        Step::Dead
    }

    /// Aplica en orden los modos pendientes; `false` si se soltó el `AudioThread`. No se funden: un
    /// `DetectorOnly` y un `Listen` dentro del mismo `poll` también reinician la escucha (U07b).
    fn apply_modes(&mut self, modes: &Receiver<Mode>) -> bool {
        loop {
            match modes.try_recv() {
                Ok(m) => self.switch(m),
                Err(TryRecvError::Empty) => return true,
                Err(TryRecvError::Disconnected) => return false,
            }
        }
    }

    /// Cambia de modo: al entrar en `Listen` el segmentador parte del anillo; al salir, lo suelta.
    fn switch(&mut self, mode: Mode) {
        if mode == self.mode {
            return;
        }
        self.mode = mode;
        self.end_vad_streak();
        match mode {
            Mode::Listen => {
                // El estado de Silero de la escucha anterior no vale para este audio.
                self.pieces.vad.reset();
                self.pieces.segmenter.begin(&self.pieces.ring);
            }
            Mode::DetectorOnly => self.pieces.segmenter.reset(),
        }
    }

    /// Una trama: anillo, detector y, si es una activación nueva, el evento; en `Listen`, además,
    /// VAD y segmentador.
    fn feed(&mut self, frame: &[f32]) -> Step {
        let p = &mut self.pieces;
        p.ring.push(frame);
        self.samples = self.samples.saturating_add(FRAME_SAMPLES as u64);
        if p.detector.feed(frame)
            && p.refractory.accept(self.samples)
            && let Step::Closed = self.emit(AudioEvent::Wake { at: self.samples })
        {
            return Step::Closed;
        }
        if self.mode != Mode::Listen {
            return Step::Going;
        }
        let voice = match self.pieces.vad.is_speech(frame) {
            Ok(voice) => {
                self.end_vad_streak();
                voice
            }
            Err(e) => {
                if let Step::Closed = self.vad_failed(&e) {
                    return Step::Closed;
                }
                false
            }
        };
        let frames = self.samples.saturating_sub(self.speech_at) / FRAME_SAMPLES as u64;
        let event = match self.pieces.segmenter.push(frame, voice) {
            None => return Step::Going,
            Some(SegEvent::SpeechStart) => {
                // Desde el principio de esta trama, la primera con voz.
                self.speech_at = self.samples.saturating_sub(FRAME_SAMPLES as u64);
                AudioEvent::SpeechStart
            }
            // Cerrada sobre una trama sin veredicto: su silencio final no es fiable (puede ir truncada).
            Some(SegEvent::Phrase(_)) if self.vad_streak > 0 => {
                self.discarded("el VAD falló", SILENCE_FRAMES)
            }
            Some(SegEvent::Phrase(audio)) => AudioEvent::Phrase(audio),
            // Una larga se descarta al pasar del máximo; una corta, al cerrarla su silencio, mucho
            // antes (véase `LONG_FROM`).
            Some(SegEvent::Discarded) if frames >= LONG_FROM => {
                self.discarded("demasiado larga", 0)
            }
            Some(SegEvent::Discarded) => self.discarded("demasiado corta", SILENCE_FRAMES),
        };
        self.emit(event)
    }

    /// `info!` con el motivo y lo que duró la voz desde el `SpeechStart`, sin las `silence` tramas
    /// de silencio que la cerraron (nunca el audio).
    fn discarded(&self, why: &str, silence: usize) -> AudioEvent {
        let spoken = self
            .samples
            .saturating_sub(self.speech_at)
            .saturating_sub((silence * FRAME_SAMPLES) as u64);
        let secs = spoken as f64 / f64::from(SAMPLE_RATE);
        tracing::info!("voz: frase descartada: {why} ({secs:.1} s)");
        AudioEvent::SpeechDiscarded
    }

    /// Una trama en que el VAD falló: cuenta para la racha; a las `VAD_FAIL_FRAMES`, `error!` y
    /// `VadFailed` (una vez por racha).
    fn vad_failed(&mut self, e: &VadError) -> Step {
        self.vad_streak = self.vad_streak.saturating_add(1);
        self.vad_error = e.to_string();
        if self.vad_streak != VAD_FAIL_FRAMES {
            return Step::Going;
        }
        tracing::error!(
            "voz: el VAD lleva {VAD_FAIL_FRAMES} tramas seguidas fallando ({}); la escucha no oye",
            self.vad_error
        );
        self.vad_report.alerted(Instant::now());
        self.emit(AudioEvent::VadFailed)
    }

    /// Cierra la racha de fallos del VAD, si la hay; avisa si `VadReport` lo permite.
    fn end_vad_streak(&mut self) {
        if self.vad_streak > 0 {
            let frames = std::mem::take(&mut self.vad_streak);
            if let Some(lost) = self.vad_report.closed(frames, Instant::now()) {
                self.warn_vad(lost);
            }
        }
    }

    fn warn_vad(&self, (streaks, frames): (u32, u64)) {
        tracing::warn!(
            "voz: el VAD falló en {frames} tramas en {streaks} racha(s) desde el último aviso \
             (último error: {}); contaron como silencio",
            self.vad_error
        );
    }

    /// `try_send`: con el canal lleno se descarta (un solo `warn!` hasta que vuelva a entrar uno),
    /// salvo `Deaf` / `Recovered`, que quedan en `edge` para la vuelta siguiente. Un borde nuevo
    /// sustituye al pendiente: solo cuenta el último nivel, y así no llegan desordenados.
    fn emit(&mut self, event: AudioEvent) -> Step {
        if matches!(event, AudioEvent::Deaf { .. } | AudioEvent::Recovered) {
            self.edge = None;
        }
        match self.events.try_send(event) {
            Ok(()) => self.warned_full = false,
            Err(TrySendError::Full(edge @ (AudioEvent::Deaf { .. } | AudioEvent::Recovered))) => {
                self.edge = Some(edge);
            }
            Err(TrySendError::Full(AudioEvent::Phrase(audio))) => {
                tracing::error!(
                    samples = audio.len(),
                    "voz: se perdió una frase: el canal de eventos está lleno"
                );
            }
            Err(TrySendError::Full(_)) => {
                if !self.warned_full {
                    tracing::warn!("voz: canal de eventos lleno; se descartan eventos");
                    self.warned_full = true;
                }
            }
            Err(TrySendError::Closed(_)) => {
                tracing::error!("{CLOSED}");
                return Step::Closed;
            }
        }
        Step::Going
    }
}

impl AudioThread {
    /// Cambia el modo. Error si el hilo ya terminó.
    pub fn set_mode(&self, mode: Mode) -> Result<(), SendError<Mode>> {
        self.mode.send(mode)
    }

    /// El hilo ya terminó (parado, sin receptor de eventos o por un pánico).
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.handle.is_finished()
    }

    /// Para el hilo, espera a que mate y recoja a `pw-record` y devuelve las piezas. Puede bloquear
    /// hasta ~2 s (la recogida del hijo): desde código async, llamarlo con `spawn_blocking`.
    pub fn stop(self) -> std::thread::Result<Pieces> {
        let AudioThread { handle, mode } = self;
        // Al caer el emisor, el hilo ve `Disconnected` en su próxima vuelta (≤ un `poll`).
        drop(mode);
        handle.join()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    // ---- lector de tramas ----

    fn bytes(samples: impl IntoIterator<Item = f32>) -> Vec<u8> {
        samples.into_iter().flat_map(f32::to_le_bytes).collect()
    }

    /// Entrega como mucho `chunk` bytes por lectura.
    struct Chunked<R>(R, usize);
    impl<R: Read> Read for Chunked<R> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = buf.len().min(self.1);
            self.0.read(&mut buf[..n])
        }
    }

    fn frame_of(v: f32) -> Vec<f32> {
        vec![v; FRAME_SAMPLES]
    }

    #[test]
    fn frame_bytes_son_2048() {
        assert_eq!(FRAME_BYTES, 2048);
    }

    #[test]
    fn bytes_f32_le_dan_tramas_de_512_y_luego_eof() {
        let data = bytes(frame_of(0.25).into_iter().chain(frame_of(-0.5)));
        let mut r = FrameReader::new(Cursor::new(data));
        assert_eq!(r.next_frame().unwrap(), Next::Frame(frame_of(0.25)));
        assert_eq!(r.next_frame().unwrap(), Next::Frame(frame_of(-0.5)));
        assert_eq!(r.next_frame().unwrap(), Next::Eof);
    }

    #[test]
    fn el_valor_se_decodifica_little_endian() {
        let mut data = bytes(frame_of(0.0));
        data[..4].copy_from_slice(&1.5f32.to_le_bytes());
        let mut r = FrameReader::new(Cursor::new(data));
        let Next::Frame(f) = r.next_frame().unwrap() else {
            panic!("debía dar trama")
        };
        assert_eq!((f[0], f[1], f.len()), (1.5, 0.0, FRAME_SAMPLES));
    }

    #[test]
    fn un_resto_incompleto_no_da_trama_y_acaba_en_eof() {
        // 511 muestras + 3 bytes: nunca llega a una trama.
        let mut data = bytes(std::iter::repeat_n(0.1, FRAME_SAMPLES - 1));
        data.extend_from_slice(&[1, 2, 3]);
        let mut r = FrameReader::new(Cursor::new(data));
        let mut frames = 0;
        loop {
            match r.next_frame().unwrap() {
                Next::Frame(_) => frames += 1,
                Next::Pending => {}
                Next::Eof => break,
            }
        }
        assert_eq!(frames, 0);
    }

    #[test]
    fn un_resto_parcial_se_conserva_y_se_completa_cuando_llega_lo_demas() {
        let data = bytes(frame_of(0.75));
        let mut r = FrameReader::new(Chunked(Cursor::new(data), 1000));
        assert_eq!(r.next_frame().unwrap(), Next::Pending);
        assert_eq!(r.buffered(), 1000);
        assert_eq!(r.next_frame().unwrap(), Next::Pending);
        assert_eq!(r.buffered(), 2000);
        assert_eq!(r.next_frame().unwrap(), Next::Frame(frame_of(0.75)));
        assert_eq!(r.buffered(), 0);
    }

    #[test]
    fn no_lee_mas_de_lo_que_falta_para_la_trama() {
        // 1,5 tramas de golpe: la 2.ª mitad se queda en el origen, no en el búfer del lector.
        let mut src = Cursor::new(bytes(std::iter::repeat_n(0.5, FRAME_SAMPLES * 3 / 2)));
        let mut r = FrameReader::new(&mut src);
        assert!(matches!(r.next_frame().unwrap(), Next::Frame(_)));
        assert_eq!(r.buffered(), 0);
        assert_eq!(src.position(), FRAME_BYTES as u64);
    }

    #[test]
    fn wouldblock_e_interrupted_son_pending_y_otro_error_se_propaga() {
        struct Fails(io::ErrorKind);
        impl Read for Fails {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(self.0.into())
            }
        }
        for kind in [io::ErrorKind::WouldBlock, io::ErrorKind::Interrupted] {
            let mut r = FrameReader::new(Fails(kind));
            assert_eq!(r.next_frame().unwrap(), Next::Pending, "{kind:?}");
        }
        let mut r = FrameReader::new(Fails(io::ErrorKind::BrokenPipe));
        assert_eq!(
            r.next_frame().unwrap_err().kind(),
            io::ErrorKind::BrokenPipe
        );
    }

    #[test]
    fn tras_un_resto_parcial_y_wouldblock_se_conserva_lo_leido() {
        /// Devuelve los resultados programados, en orden.
        struct Script(std::collections::VecDeque<io::Result<Vec<u8>>>);
        impl Read for Script {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                let chunk = self.0.pop_front().unwrap_or(Ok(Vec::new()))?;
                buf[..chunk.len()].copy_from_slice(&chunk);
                Ok(chunk.len())
            }
        }
        let data = bytes(frame_of(0.5));
        let mut r = FrameReader::new(Script(
            [
                Ok(data[..1000].to_vec()),
                Err(io::ErrorKind::WouldBlock.into()),
                Ok(data[1000..].to_vec()),
            ]
            .into(),
        ));
        assert_eq!(r.next_frame().unwrap(), Next::Pending);
        assert_eq!(r.next_frame().unwrap(), Next::Pending);
        assert_eq!(
            r.buffered(),
            1000,
            "el WouldBlock no debe dejar ceros en el búfer"
        );
        assert_eq!(r.next_frame().unwrap(), Next::Frame(frame_of(0.5)));
    }

    // ---- vigilante: tabla de instantes ----

    fn at(t0: Instant, ms: u64) -> Instant {
        t0 + Duration::from_millis(ms)
    }
    fn restart(restarts: u32, log: bool) -> Verdict {
        Verdict::Restart { restarts, log }
    }

    #[test]
    fn plazos_por_defecto_son_3_3_30_y_1_s_para_recuperarse() {
        let t = WatchdogTiming::default();
        assert_eq!(
            (t.silence.as_secs(), t.second.as_secs(), t.then.as_secs()),
            (3, 3, 30)
        );
        assert_eq!(t.recovery, Duration::from_secs(1));
    }

    #[test]
    fn poll_por_defecto_100_ms_y_canal_de_8() {
        assert_eq!(AudioConfig::default().poll, Duration::from_millis(100));
        assert_eq!(EVENT_CHANNEL, 8);
    }

    #[test]
    fn con_2_9_s_sin_tramas_no_pasa_nada_y_con_3_s_se_relanza() {
        let t0 = Instant::now();
        let mut w = Watchdog::new(WatchdogTiming::default(), t0);
        assert_eq!(w.check(at(t0, 0)), Verdict::Wait);
        assert_eq!(w.check(at(t0, 2_900)), Verdict::Wait);
        assert_eq!(w.check(at(t0, 3_000)), restart(1, true));
    }

    #[test]
    fn tras_relanzar_se_espera_otra_vez_sin_repetir_el_aviso_inmediato() {
        let t0 = Instant::now();
        let mut w = Watchdog::new(WatchdogTiming::default(), t0);
        assert_eq!(w.check(at(t0, 3_000)), restart(1, true));
        assert_eq!(w.check(at(t0, 3_001)), Verdict::Wait);
    }

    #[test]
    fn calendario_3_3_30_con_aviso_en_el_1_el_3_y_cada_10_despues() {
        let t0 = Instant::now();
        let mut w = Watchdog::new(WatchdogTiming::default(), t0);
        assert_eq!(w.check(at(t0, 2_900)), Verdict::Wait);
        assert_eq!(w.check(at(t0, 3_000)), restart(1, true));
        assert_eq!(w.check(at(t0, 5_900)), Verdict::Wait);
        assert_eq!(w.check(at(t0, 6_000)), restart(2, false), "3 s después");
        let mut t = 6_000;
        for n in 3..=40u32 {
            assert_eq!(
                w.check(at(t0, t + 29_999)),
                Verdict::Wait,
                "antes del {n}.º"
            );
            t += 30_000;
            let log = matches!(n, 3 | 13 | 23 | 33);
            assert_eq!(w.check(at(t0, t)), restart(n, log), "{n}.º relanzamiento");
        }
    }

    #[test]
    fn tabla_con_plazos_distintos_para_cada_tramo() {
        let timing = WatchdogTiming {
            silence: Duration::from_millis(1_000),
            second: Duration::from_millis(2_000),
            then: Duration::from_millis(5_000),
            recovery: Duration::from_millis(500),
        };
        let t0 = Instant::now();
        let mut w = Watchdog::new(timing, t0);
        let table = [
            (999, Verdict::Wait),
            (1_000, restart(1, true)), // silence
            (2_999, Verdict::Wait),
            (3_000, restart(2, false)), // second
            (7_999, Verdict::Wait),
            (8_000, restart(3, true)), // then
            (12_999, Verdict::Wait),
            (13_000, restart(4, false)), // then
        ];
        for (ms, want) in table {
            assert_eq!(w.check(at(t0, ms)), want, "a los {ms} ms");
        }
    }

    #[test]
    fn tras_1_s_de_tramas_seguidas_se_recupera_y_el_calendario_vuelve_a_empezar() {
        let t0 = Instant::now();
        let mut w = Watchdog::new(WatchdogTiming::default(), t0);
        assert_eq!(w.check(at(t0, 3_000)), restart(1, true));
        assert_eq!(w.check(at(t0, 6_000)), restart(2, false));
        // Tramas cada 32 ms desde los 7 s: a los 8 s ya va 1 s seguido.
        let mut recovered = Vec::new();
        for ms in (7_000..=8_100).step_by(32) {
            if w.frame(at(t0, ms)) {
                recovered.push(ms);
            }
        }
        assert_eq!(
            recovered,
            vec![8_024],
            "una sola recuperación, al cumplir 1 s"
        );
        // Última trama a los 8 088 ms. Vuelve a ser el 1.er relanzamiento de una caída nueva.
        assert_eq!(w.check(at(t0, 11_087)), Verdict::Wait);
        assert_eq!(w.check(at(t0, 11_088)), restart(1, true));
    }

    #[test]
    fn una_fuente_que_manda_una_trama_y_muere_no_reinicia_el_calendario() {
        let t0 = Instant::now();
        let mut w = Watchdog::new(WatchdogTiming::default(), t0);
        assert_eq!(w.check(at(t0, 3_000)), restart(1, true));
        assert!(!w.frame(at(t0, 3_100)), "una trama no es recuperarse");
        // Pospone (3 s desde la trama) pero cuenta como el 2.º, sin `error!`.
        assert_eq!(w.check(at(t0, 6_099)), Verdict::Wait);
        assert_eq!(w.check(at(t0, 6_100)), restart(2, false));
        assert!(!w.frame(at(t0, 6_200)));
        assert_eq!(w.check(at(t0, 36_200)), restart(3, true));
    }

    #[test]
    fn un_hueco_en_las_tramas_reinicia_la_racha() {
        let t0 = Instant::now();
        let mut w = Watchdog::new(WatchdogTiming::default(), t0);
        assert_eq!(w.check(at(t0, 3_000)), restart(1, true));
        assert!(!w.frame(at(t0, 3_100)));
        assert!(!w.frame(at(t0, 3_900)));
        // 1,2 s sin tramas: la racha empieza de nuevo a los 5,1 s.
        assert!(!w.frame(at(t0, 5_100)));
        assert!(!w.frame(at(t0, 6_000)));
        assert!(w.frame(at(t0, 6_100)));
    }

    #[test]
    fn una_trama_posterga_el_primer_relanzamiento() {
        let t0 = Instant::now();
        let mut w = Watchdog::new(WatchdogTiming::default(), t0);
        assert!(!w.frame(at(t0, 2_000)), "sin caída no hay recuperación");
        assert_eq!(w.check(at(t0, 4_999)), Verdict::Wait);
        assert_eq!(w.check(at(t0, 5_000)), restart(1, true));
    }

    // ---- límite de avisos del VAD ----

    #[test]
    fn el_primer_cierre_avisa_y_los_de_los_30_s_siguientes_se_suman_al_siguiente_aviso() {
        let t0 = Instant::now();
        let mut r = VadReport::default();
        assert_eq!(r.closed(1, at(t0, 0)), Some((1, 1)));
        // Fallo sí, fallo no, cada 64 ms: ningún aviso hasta cumplirse el plazo.
        let mut warned = Vec::new();
        for k in 1..=468u64 {
            if let Some(lost) = r.closed(2, at(t0, k * 64)) {
                warned.push((k * 64, lost));
            }
        }
        assert_eq!(warned, vec![], "como mucho 1 aviso cada 30 s");
        assert_eq!(
            r.closed(3, at(t0, 30_000)),
            Some((469, 939)),
            "lleva el total"
        );
        assert_eq!(r.closed(1, at(t0, 30_001)), None);
        assert_eq!(r.flush(), Some((1, 1)), "lo pendiente sale al terminar");
        assert_eq!(r.flush(), None);
    }

    #[test]
    fn el_error_de_vad_failed_tambien_abre_el_plazo() {
        let t0 = Instant::now();
        let mut r = VadReport::default();
        r.alerted(at(t0, 0));
        assert_eq!(r.closed(40, at(t0, 29_999)), None);
        assert_eq!(r.closed(1, at(t0, 30_000)), Some((2, 41)));
    }

    // ---- validación de `AudioConfig` ----

    #[test]
    fn poll_fuera_de_1_ms_a_5_s_o_plazos_a_cero_no_valen() {
        let ok = AudioConfig::default();
        assert!(validate(&ok).is_ok());
        for poll in [Duration::from_millis(1), Duration::from_secs(5)] {
            assert!(validate(&AudioConfig { poll, ..ok }).is_ok(), "{poll:?}");
        }
        for poll in [
            Duration::ZERO,
            Duration::from_micros(999),
            Duration::from_millis(5_001),
        ] {
            let err = validate(&AudioConfig { poll, ..ok }).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{poll:?}");
        }
        let zeroed: [fn(&mut WatchdogTiming); 4] = [
            |w| w.silence = Duration::ZERO,
            |w| w.second = Duration::ZERO,
            |w| w.then = Duration::ZERO,
            |w| w.recovery = Duration::ZERO,
        ];
        for (i, zero) in zeroed.iter().enumerate() {
            let mut cfg = ok;
            zero(&mut cfg.watchdog);
            let err = validate(&cfg).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "plazo {i}");
        }
    }

    // ---- orden de pw-record ----

    fn exe_in(dir: &std::path::Path, name: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let p = dir.join(name);
        std::fs::write(&p, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    fn os(s: &str) -> OsString {
        OsString::from(s)
    }

    #[test]
    fn argv_exacto_de_c7() {
        let d = tempfile::tempdir().unwrap();
        let prog = exe_in(d.path(), "pw-record");
        let c = pw_record(&[d.path().to_path_buf()], OsStr::new("/run/user/1000")).unwrap();
        assert_eq!(c.program, prog);
        let want: Vec<OsString> = [
            "--raw",
            "--rate",
            "16000",
            "--channels",
            "1",
            "--format",
            "f32",
            "-",
        ]
        .map(os)
        .to_vec();
        assert_eq!(c.args, want);
    }

    #[test]
    fn entorno_exacto_solo_runtime_dir() {
        let d = tempfile::tempdir().unwrap();
        exe_in(d.path(), "pw-record");
        let c = pw_record(&[d.path().to_path_buf()], OsStr::new("/run/user/1000")).unwrap();
        assert_eq!(c.env, vec![(os("XDG_RUNTIME_DIR"), os("/run/user/1000"))]);
    }

    #[test]
    fn se_resuelve_en_el_primer_directorio_que_lo_tiene() {
        let (a, b, c) = (
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
        );
        let in_b = exe_in(b.path(), "pw-record");
        exe_in(c.path(), "pw-record");
        let dirs = [
            a.path().to_path_buf(),
            b.path().to_path_buf(),
            c.path().to_path_buf(),
        ];
        let cmd = pw_record(&dirs, OsStr::new("/r")).unwrap();
        assert_eq!(cmd.program, in_b);
    }

    #[test]
    fn fuera_de_los_directorios_dados_no_se_encuentra() {
        // Un `pw-record` en una carpeta que no está en `dirs` (como el PATH del usuario) no vale.
        let (listed, elsewhere) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        exe_in(elsewhere.path(), "pw-record");
        let err = pw_record(&[listed.path().to_path_buf()], OsStr::new("/r")).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn un_directorio_llamado_pw_record_no_vale() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join("pw-record")).unwrap();
        let err = pw_record(&[d.path().to_path_buf()], OsStr::new("/r")).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn un_pw_record_sin_bit_de_ejecucion_se_salta() {
        use std::os::unix::fs::PermissionsExt;
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let plain = a.path().join("pw-record");
        std::fs::write(&plain, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&plain, std::fs::Permissions::from_mode(0o644)).unwrap();
        let in_b = exe_in(b.path(), "pw-record");
        let dirs = [a.path().to_path_buf(), b.path().to_path_buf()];
        let cmd = pw_record(&dirs, OsStr::new("/r")).unwrap();
        assert_eq!(cmd.program, in_b);
        let err = pw_record(&dirs[..1], OsStr::new("/r")).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn el_sistema_busca_solo_en_system_path() {
        let want: Vec<PathBuf> = SYSTEM_PATH.iter().map(PathBuf::from).collect();
        assert_eq!(system_dirs(), want);
    }

    #[test]
    fn las_variables_salen_del_buscador_sin_cruzarse_y_sin_mirar_path() {
        let (d, user_path) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        exe_in(d.path(), "pw-record");
        exe_in(user_path.path(), "otro");
        let user = user_path.path().as_os_str().to_owned();
        let var = |name: &str| match name {
            "XDG_RUNTIME_DIR" => Some(os("/run/user/77")),
            "HOME" => Some(os("/home/setenta")),
            "PATH" => Some(user.clone()),
            _ => None,
        };
        let c = pw_record_env(&[d.path().to_path_buf()], var).unwrap();
        // `HOME` está en el entorno del demonio, pero no pasa al hijo.
        assert_eq!(c.env, vec![(os("XDG_RUNTIME_DIR"), os("/run/user/77"))]);
        // Un `pw-record` en el `PATH` del usuario no cuenta.
        exe_in(user_path.path(), "pw-record");
        let only_path = pw_record_env(&[], var).unwrap_err();
        assert_eq!(only_path.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn sin_xdg_runtime_dir_da_error_que_lo_nombra_y_sin_home_no() {
        let d = tempfile::tempdir().unwrap();
        exe_in(d.path(), "pw-record");
        let dirs = [d.path().to_path_buf()];
        let var = |name: &str| (name != "XDG_RUNTIME_DIR").then(|| os("/x"));
        let err = pw_record_env(&dirs, var).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
        assert!(err.to_string().contains("XDG_RUNTIME_DIR"), "{err}");
        let var = |name: &str| (name != "HOME").then(|| os("/x"));
        assert!(pw_record_env(&dirs, var).is_ok());
    }
}
