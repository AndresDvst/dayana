//! Voz del demonio (fase 3). Transcripción (U01d), captura (U02/U03), voz de Dayana (U05), textos (U06a), bucle (U06b)
//! controlador (U07b) y pausa con la pantalla bloqueada (U08).
//!
//! En Windows (W-09b) solo compila la parte portable: la captura (`capture`), la transcripción
//! (`stt`) que no dependen de PipeWire, `pw-record` ni del Whisper local, y la barrera de integridad
//! (`verified`). El resto (voz de Piper, detección, controlador y bucle) es de Linux por ahora.

pub mod capture;
#[cfg(target_os = "linux")]
pub use crate::platform::linux::voice::lock;
#[cfg(target_os = "linux")]
pub mod start;
pub mod stt;
#[cfg(target_os = "linux")]
pub mod text;
#[cfg(target_os = "linux")]
pub mod tts;
pub mod verified;
#[cfg(target_os = "linux")]
pub mod voice_loop;

#[cfg(target_os = "linux")]
mod controller;
#[cfg(target_os = "linux")]
mod daemon;
#[cfg(target_os = "linux")]
pub use daemon::*;
