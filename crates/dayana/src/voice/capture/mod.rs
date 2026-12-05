//! Captura del micrófono con `pw-record` e hilo de audio (F3-U02; RF-03.1, RF-02.1c, ADR-03, ADR-24,
//! R-30, R-34). El audio nace y muere en el hilo: solo salen eventos (`AudioEvent`).
//!
//! En Windows (W-09b) solo compila lo portable: el lector de tramas (`frames`) y el trait `Source`
//! sin descriptor de archivo (lo implementa la fuente WASAPI). El hilo de audio, `pw-record` y el
//! vigilante son de Linux.

#[cfg(target_os = "linux")]
use std::time::Duration;

#[cfg(target_os = "linux")]
use dayana_voice::segment::{MAX_PHRASE_FRAMES, MIN_PHRASE_FRAMES, SILENCE_FRAMES};
use dayana_voice::wake::FRAME_SAMPLES;

mod frames;
#[cfg(target_os = "linux")]
mod record;
mod source;
#[cfg(target_os = "linux")]
mod thread;
#[cfg(target_os = "linux")]
mod watchdog;

pub use frames::{FrameReader, Next};
// El trait `Source` es portable: la fuente WASAPI (Windows) también lo implementa.
#[cfg(target_os = "linux")]
pub use record::{
    DumpError, RecordCommand, Recorder, has_node, poll_fd, pw_record, pw_record_source,
    pw_record_system, run_dump, spawn_recorder,
};
#[cfg(target_os = "linux")]
pub(crate) use record::{before_dash, find_program, parse_dump};
pub use source::Source;
#[cfg(target_os = "linux")]
pub use thread::{AudioConfig, AudioEvent, AudioThread, Launcher, Mode, Pieces, spawn};
#[cfg(target_os = "linux")]
pub use watchdog::{Verdict, Watchdog, WatchdogTiming};

/// Bytes de una trama: `FRAME_SAMPLES` muestras f32 little-endian.
pub const FRAME_BYTES: usize = FRAME_SAMPLES * 4;
/// Capacidad del canal de eventos del hilo hacia el demonio.
#[cfg(target_os = "linux")]
pub const EVENT_CHANNEL: usize = 8;
/// Espera máxima para recoger a `pw-record` tras matarlo.
#[cfg(target_os = "linux")]
pub(crate) const REAP_LIMIT: Duration = Duration::from_secs(2);
/// Límites de `AudioConfig::poll`: por encima, `stop` y el vigilante tardarían demasiado.
#[cfg(target_os = "linux")]
const POLL_MIN: Duration = Duration::from_millis(1);
#[cfg(target_os = "linux")]
const POLL_MAX: Duration = Duration::from_secs(5);
/// Fallos seguidos del VAD que dan la escucha por sorda: 31 tramas ≈ 1 s.
#[cfg(target_os = "linux")]
pub const VAD_FAIL_FRAMES: u32 = 31;
/// Plazo mínimo entre avisos de fallos del VAD: con fallos sueltos saldrían hasta ~16 por segundo.
#[cfg(target_os = "linux")]
const VAD_WARN_EVERY: Duration = Duration::from_secs(30);

// Durante una racha de fallos todo es silencio: la frase abierta se cierra (y se descarta) antes de
// llegar a `VadFailed`, así que nunca sale una frase truncada por el fallo.
#[cfg(target_os = "linux")]
const _: () = assert!(VAD_FAIL_FRAMES as usize > SILENCE_FRAMES);

/// Tramas desde el `SpeechStart` a partir de las que un descarte es «demasiado larga» (M8). Una
/// corta se descarta a lo sumo a `MIN + SILENCE` tramas; una larga, al pasar de `MAX`.
#[cfg(target_os = "linux")]
const LONG_FROM: u64 = (MAX_PHRASE_FRAMES / 2) as u64;
#[cfg(target_os = "linux")]
const _: () = assert!(MIN_PHRASE_FRAMES + SILENCE_FRAMES < MAX_PHRASE_FRAMES / 2);
