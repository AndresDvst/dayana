//! Voz del demonio (fase 3). Transcripción (U01d), captura (U02/U03), voz de Dayana (U05), textos (U06a), bucle (U06b)
//! controlador (U07b) y pausa con la pantalla bloqueada (U08).
//!
//! En Windows compila lo portable: el hilo de audio (`capture`), la transcripción (`stt`) sin el
//! Whisper local de Linux, la barrera de integridad (`verified`), los textos (`text`), la voz de
//! Piper (`tts`, con su `speaker_win`), el bucle (`voice_loop`), el controlador y el arranque
//! (`start`, W-09c). Son de Linux `pw-record` y la fuente de bloqueo (`lock`).

pub mod capture;
#[cfg(any(windows, test))]
pub mod helper;
pub(crate) mod paused;
pub mod record_wake;
#[cfg(target_os = "linux")]
pub use crate::platform::linux::voice::lock;
pub mod start;
pub mod stt;
pub mod text;
pub mod tts;
pub mod verified;
pub mod voice_loop;

mod controller;
mod daemon;
pub use daemon::*;
