//! Captura de Meet (F5-U07; RF-07.13, RF-02.1c, CC-01, R-4, R-47): qué nodo de PipeWire es la
//! salida de Edge (`pw-dump`), la orden de `pw-record` que lo graba y el hilo de cada canal. El
//! audio nace y muere en memoria: del hilo solo salen `Segment` por el canal.

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::thread::JoinHandle;
use std::time::Duration;

use dayana_voice::segment::{Ring, SegEvent, Segmenter};
use dayana_voice::vad::SpeechDetector;
use dayana_voice::wake::{FRAME_SAMPLES, SAMPLE_RATE};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;
use serde_json::Value;
use tokio::sync::mpsc;

use super::{Channel, Segment};
use crate::exec::{CmdEnv, CmdMode, CmdSpec};
use crate::policy::blacklist::SYSTEM_PATH;
use crate::voice::capture::{
    FrameReader, Next, RecordCommand, Source, find_program, pw_record_system,
};

/// `application.name` del *stream* de salida de Edge: confirmado en R-4 (2026-11-15). Los nodos del
/// micrófono de Edge («Microsoft Edge input») son `Stream/Input/Audio` y no cuentan.
pub const EDGE_APP: &str = "Microsoft Edge";
/// Plazo y tope de salida de `pw-dump` (C2; en R-4 tardó 0,06 s y ocupó 206 KB).
const DUMP_TIMEOUT: Duration = Duration::from_secs(5);
const DUMP_CAP: usize = 4 * 1024 * 1024;
/// Fallos seguidos del VAD que dan el canal por caído: el hilo termina y la sesión lo marca en el `.md`.
const VAD_FAILURES_TO_QUIT: u64 = 50;
/// Un `object.serial` que no es número ya avisó (una vez por proceso, no en cada tic).
static BAD_SERIAL_WARNED: AtomicBool = AtomicBool::new(false);
/// Espera máxima de cada `poll` del hilo, como el de F3: `stop` tarda como mucho esto.
const POLL: Timespec = Timespec {
    tv_sec: 0,
    tv_nsec: 100_000_000,
};

// ---------------------------------------------------------------------------------------------
// `pw-dump`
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

/// El `object.serial` más alto de los nodos `Stream/Output/Audio` de `EDGE_APP`; `None` si no hay. El
/// serial puede venir como número o como texto con un número.
///
/// Límite conocido (SEC): otro proceso del usuario puede publicar un nodo falso «Microsoft Edge» con
/// un serial más alto y ganar. Solo metería audio en «Otros», y para eso ya ejecuta código como el
/// usuario.
pub fn edge_serial(json: &[u8]) -> Result<Option<u64>, DumpError> {
    // El error de serde puede citar trozos del volcado: solo se toma la posición.
    let dump: Value = serde_json::from_slice(json).map_err(|e| DumpError::Json {
        line: e.line(),
        column: e.column(),
    })?;
    let nodes = dump.as_array().ok_or(DumpError::NotArray)?;
    let mut serials = Vec::new();
    for node in nodes {
        let props = &node["info"]["props"];
        if node["type"] != "PipeWire:Interface:Node"
            || props["media.class"] != "Stream/Output/Audio"
            || props["application.name"] != EDGE_APP
        {
            continue;
        }
        let serial = &props["object.serial"];
        // Un texto que no es un número cuenta como «sin serial»: se avisa justo debajo.
        match serial
            .as_u64()
            .or_else(|| serial.as_str().and_then(|s| s.parse().ok()))
        {
            Some(serial) => serials.push(serial),
            // Mejor un aviso que un «no hay Edge» mudo; uno solo, no uno por tic.
            None => {
                if !BAD_SERIAL_WARNED.swap(true, Ordering::Relaxed) {
                    tracing::warn!(
                        "meet: un nodo de salida de Edge no trae object.serial numérico"
                    );
                }
            }
        }
    }
    let chosen = serials.iter().copied().max();
    if serials.len() > 1 {
        tracing::info!(
            ?serials,
            chosen,
            "meet: Edge tiene varios nodos de salida; se graba el más reciente"
        );
    }
    Ok(chosen)
}

/// `true` si el volcado trae un nodo (`PipeWire:Interface:Node`) con `node.name == name` exacto.
/// El error nunca cita el volcado.
pub fn has_node(json: &[u8], name: &str) -> Result<bool, DumpError> {
    let _ = (json, name);
    todo!("M10: buscar el nodo por nombre")
}

/// Orden de `pw-dump`: programa buscado SOLO en `dirs`, entorno solo `XDG_RUNTIME_DIR` y `HOME`,
/// 5 s y salida hasta 4 MiB. `NotFound` si no está en `dirs`; `InvalidInput` si una variable no es
/// UTF-8.
pub fn pw_dump_spec_in(dirs: &[PathBuf], runtime_dir: &OsStr, home: &OsStr) -> io::Result<CmdSpec> {
    let program = find_program(dirs, "pw-dump")?;
    let utf8 = |name: &str, value: &OsStr| {
        value
            .to_str()
            .map(|v| (name.to_owned(), v.to_owned()))
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, format!("{name} no es UTF-8"))
            })
    };
    let argv = vec![program.into_os_string().into_string().map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "la ruta de pw-dump no es UTF-8",
        )
    })?];
    Ok(CmdSpec {
        argv,
        arg0: None,
        pipe: Vec::new(),
        env: CmdEnv::Clean(vec![
            utf8("XDG_RUNTIME_DIR", runtime_dir)?,
            utf8("HOME", home)?,
        ]),
        workdir: PathBuf::from("/"),
        timeout: DUMP_TIMEOUT,
        mode: CmdMode::CaptureUpTo(DUMP_CAP),
    })
}

/// Como [`pw_dump_spec_in`], con `SYSTEM_PATH` y el `XDG_RUNTIME_DIR` y `HOME` del demonio
/// (`NotFound` si falta alguna).
pub fn pw_dump_spec() -> io::Result<CmdSpec> {
    let get = |name: &str| {
        std::env::var_os(name).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("falta {name} en el entorno del demonio"),
            )
        })
    };
    let dirs: Vec<PathBuf> = SYSTEM_PATH.iter().map(PathBuf::from).collect();
    pw_dump_spec_in(&dirs, &get("XDG_RUNTIME_DIR")?, &get("HOME")?)
}

// ---------------------------------------------------------------------------------------------
// `pw-record --target`
// ---------------------------------------------------------------------------------------------

/// `base` grabando solo el nodo `serial`: `--target=<serial>`, `-P` y `{ node.dont-reconnect = true }`
/// antes del `-` final. Sin `dont-reconnect`, al cerrarse el nodo de Edge PipeWire lo engancharía a
/// otra fuente (§0.2, punto 1). `InvalidInput` si `base` no acaba en `-` (no saldría por stdout).
pub fn pw_record_target_with(mut base: RecordCommand, serial: u64) -> io::Result<RecordCommand> {
    let at = base.args.iter().rposition(|a| a == "-").ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "la orden de pw-record no escribe en stdout («-»)",
        )
    })?;
    let extra = [
        OsString::from(format!("--target={serial}")),
        OsString::from("-P"),
        OsString::from("{ node.dont-reconnect = true }"),
    ];
    base.args.splice(at..at, extra);
    Ok(base)
}

/// `base` grabando la fuente de nombre `name`: `--target`, `<name>` antes del `-` final. `InvalidInput`
/// si `base` no acaba en `-`.
pub fn pw_record_source(base: RecordCommand, name: &str) -> io::Result<RecordCommand> {
    let _ = (base, name);
    todo!("M10: insertar --target <name>")
}

/// [`pw_record_system`] + [`pw_record_target_with`].
pub fn pw_record_target(serial: u64) -> io::Result<RecordCommand> {
    pw_record_system().and_then(|base| pw_record_target_with(base, serial))
}

// ---------------------------------------------------------------------------------------------
// Hilo de un canal
// ---------------------------------------------------------------------------------------------

/// El hilo de un canal en marcha; solo existe durante Meet (CC-01). Soltarlo lo para igual que
/// `stop`, sin esperar.
pub struct ChannelThread {
    /// `None` si el VAD se rompió (`VAD_FAILURES_TO_QUIT`).
    handle: JoinHandle<Option<Box<dyn SpeechDetector>>>,
    /// Bandera de parada: al soltarse, el hilo ve `Disconnected` en su próxima vuelta.
    stop: std::sync::mpsc::Sender<()>,
    /// El VAD falló en alguna trama (contó como silencio): hubo un hueco de audio (SF M5).
    vad_failed: Arc<AtomicBool>,
}

impl ChannelThread {
    /// Lanza el hilo: `FrameReader` → VAD → `Segmenter::cutting()` (con anillo vacío). Cada frase sale
    /// como `Segment` con `blocking_send`: el consumidor tiene que vaciar `tx` sin parar, porque con
    /// el canal lleno el hilo espera ahí (y `stop` con él). Termina al pararlo o soltarlo, si se
    /// suelta el receptor o en el EOF de `source`. El EOF NO indica que Edge colgó: con
    /// `dont-reconnect`, `pw-record` sigue vivo y mudo cuando su nodo desaparece (R-4); eso lo ve la
    /// vigilancia con `pw-dump` (U08a), que para el canal, y al soltar la fuente se mata al hijo.
    pub fn spawn(
        channel: Channel,
        source: Box<dyn Source>,
        vad: Box<dyn SpeechDetector>,
        base: Duration,
        tx: mpsc::Sender<Segment>,
    ) -> io::Result<ChannelThread> {
        let (stop, stopped) = std::sync::mpsc::channel();
        let vad_failed = Arc::new(AtomicBool::new(false));
        let worker = Worker {
            channel,
            vad,
            base,
            tx,
            frames: 0,
            vad_failures: 0,
            vad_streak: 0,
            vad_failed: Arc::clone(&vad_failed),
        };
        let handle = std::thread::Builder::new()
            .name("dayana-meet".into())
            .spawn(move || worker.run(FrameReader::new(source), &stopped))?;
        Ok(ChannelThread {
            handle,
            stop,
            vad_failed,
        })
    }

    /// La marca de «el VAD falló en alguna trama», para leerla después de `stop`.
    #[must_use]
    pub fn vad_failed_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.vad_failed)
    }

    /// El hilo ya terminó (parado, sin receptor o EOF).
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.handle.is_finished()
    }

    /// Para el hilo (espera como mucho un `poll`, más lo que tarde en soltar la fuente, que mata y
    /// recoge a `pw-record`: no espera su EOF) y devuelve el VAD para reutilizarlo. `None` si el
    /// hilo cayó por un pánico o se le rompió el VAD: el canal está caído y hace falta un VAD nuevo.
    /// Desde código async, con `spawn_blocking`.
    pub fn stop(self) -> Option<Box<dyn SpeechDetector>> {
        let ChannelThread { handle, stop, .. } = self;
        drop(stop);
        match handle.join() {
            Ok(vad) => vad,
            // El pánico de un canal no tumba al demonio: se registra y el canal cuenta como caído.
            Err(_) => {
                tracing::error!("meet: el hilo de captura terminó con un pánico");
                None
            }
        }
    }
}

struct Worker {
    channel: Channel,
    vad: Box<dyn SpeechDetector>,
    base: Duration,
    tx: mpsc::Sender<Segment>,
    /// Tramas vistas desde que arrancó el hilo.
    frames: u64,
    vad_failures: u64,
    /// Fallos seguidos del VAD; con `VAD_FAILURES_TO_QUIT` el hilo termina.
    vad_streak: u64,
    /// La de `ChannelThread`: se pone con el primer fallo del VAD.
    vad_failed: Arc<AtomicBool>,
}

impl Worker {
    fn run(
        mut self,
        mut reader: FrameReader<Box<dyn Source>>,
        stopped: &Receiver<()>,
    ) -> Option<Box<dyn SpeechDetector>> {
        let mut seg = Segmenter::cutting();
        seg.begin(&Ring::new());
        while matches!(stopped.try_recv(), Err(TryRecvError::Empty)) {
            let mut fds = [PollFd::new(&reader.inner, PollFlags::IN)];
            match poll(&mut fds, Some(&POLL)) {
                Ok(0) | Err(Errno::INTR) => continue,
                Ok(_) => {}
                Err(e) => {
                    tracing::warn!(channel = %self.channel, "meet: poll de la captura falló: {e}");
                    break;
                }
            }
            match reader.next_frame() {
                Ok(Next::Frame(frame)) => {
                    if !self.feed(&mut seg, &frame) {
                        // Nadie recibe: la frase a medias tampoco tiene adónde ir.
                        seg.reset();
                        break;
                    }
                    if self.vad_streak >= VAD_FAILURES_TO_QUIT {
                        tracing::error!(
                            channel = %self.channel,
                            "meet: el VAD falla seguido; el canal se da por caído"
                        );
                        break;
                    }
                }
                Ok(Next::Pending) => {}
                Ok(Next::Eof) => {
                    // `stop` no da EOF (suelta la fuente después): este cierre vino de fuera.
                    if matches!(stopped.try_recv(), Err(TryRecvError::Empty)) {
                        tracing::warn!(channel = %self.channel, "meet: la captura cerró su salida");
                    } else {
                        tracing::info!(channel = %self.channel, "meet: la captura cerró al parar");
                    }
                    break;
                }
                Err(e) => {
                    tracing::warn!(channel = %self.channel, "meet: error al leer la captura: {e}");
                    break;
                }
            }
        }
        // La frase en curso al parar, al cambiar de nodo o con el EOF de `pw-record` no se pierde.
        if let Some(SegEvent::Phrase(audio)) = seg.finish() {
            // El hilo termina igual: un `false` (nadie recibe) ya quedó registrado en `send`.
            self.send(audio);
        }
        // La fuente (y `pw-record` con ella) se suelta antes de que el hilo dé por terminado.
        drop(reader);
        if self.frames == 0 {
            tracing::warn!(channel = %self.channel, "meet: la captura terminó sin dar ninguna trama");
        }
        if self.vad_failures > 0 {
            tracing::warn!(
                channel = %self.channel,
                frames = self.vad_failures,
                "meet: el VAD falló en algunas tramas; contaron como silencio"
            );
        }
        (self.vad_streak < VAD_FAILURES_TO_QUIT).then_some(self.vad)
    }

    /// Una trama: VAD y segmentador. `false` si nadie recibe ya los segmentos.
    fn feed(&mut self, seg: &mut Segmenter, frame: &[f32]) -> bool {
        self.frames = self.frames.saturating_add(1);
        let voice = match self.vad.is_speech(frame) {
            Ok(voice) => {
                self.vad_streak = 0;
                voice
            }
            Err(e) => {
                if self.vad_failures == 0 {
                    tracing::warn!(channel = %self.channel, "meet: el VAD falló: {e}");
                    self.vad_failed.store(true, Ordering::SeqCst);
                }
                self.vad_failures = self.vad_failures.saturating_add(1);
                self.vad_streak = self.vad_streak.saturating_add(1);
                false
            }
        };
        match seg.push(frame, voice) {
            Some(SegEvent::Phrase(audio)) => self.send(audio),
            _ => true,
        }
    }

    /// Envía la frase que acaba en la última trama vista. `false` si nadie recibe ya los segmentos.
    fn send(&mut self, audio: Vec<f32>) -> bool {
        // Desde las tramas vistas, no desde `SpeechStart`: el segmento acaba en esta trama.
        let start = (self.frames * FRAME_SAMPLES as u64).saturating_sub(audio.len() as u64);
        let offset =
            self.base + Duration::from_nanos(start * 1_000_000_000 / u64::from(SAMPLE_RATE));
        let segment = Segment {
            channel: self.channel,
            offset,
            audio,
        };
        if let Err(lost) = self.tx.blocking_send(segment) {
            tracing::warn!(
                channel = %self.channel,
                segment = ?lost.0,
                "meet: nadie recibe los segmentos; el hilo termina"
            );
            return false;
        }
        true
    }
}
