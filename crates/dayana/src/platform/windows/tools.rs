//! Herramientas del PC en Windows (W-10b, ADR-70). Todo lo que toca Win32 pasa por [`Os`]: el demonio
//! usa [`RealOs`] y las pruebas, un doble que nunca llama al sistema.

use std::fmt::Debug;
use std::io;

use dayana_win32::audio::VolumeStep;
use dayana_win32::media::{MediaOrder, MediaSession};
use dayana_win32::power::{PowerStatus, SessionEnd};

pub mod media;
pub mod net;
pub mod system;

/// El sistema operativo visto por las herramientas: una función por cada llamada de `dayana-win32`.
/// Es síncrono y bloqueante (cada llamada va en `tools::blocking`). `Debug` porque lo guarda `Executor`.
// W-12b añadirá aquí los métodos de red (Wi-Fi, radio y Bluetooth).
pub trait Os: Debug + Send + Sync + 'static {
    fn power_status(&self) -> io::Result<PowerStatus>;
    fn lock(&self) -> io::Result<()>;
    fn suspend(&self) -> io::Result<()>;
    fn end_session(&self, end: SessionEnd) -> io::Result<()>;
    fn speaker_volume(&self) -> io::Result<u8>;
    fn set_speaker_volume(&self, percent: u8) -> io::Result<()>;
    fn step_speaker_volume(&self, step: VolumeStep) -> io::Result<u8>;
    fn toggle_speaker_mute(&self) -> io::Result<bool>;
    fn set_microphone_mute(&self, muted: bool) -> io::Result<()>;
    fn media_sessions(&self) -> io::Result<Vec<MediaSession>>;
    fn media_send(&self, app_id: &str, order: MediaOrder) -> io::Result<bool>;
}

/// El sistema de verdad, con `dayana-win32`. De momento (RED) nada está conectado.
#[derive(Debug, Clone, Copy)]
pub struct RealOs;

fn unsupported<T>() -> io::Result<T> {
    Err(io::ErrorKind::Unsupported.into())
}

impl Os for RealOs {
    fn power_status(&self) -> io::Result<PowerStatus> {
        unsupported()
    }
    fn lock(&self) -> io::Result<()> {
        unsupported()
    }
    fn suspend(&self) -> io::Result<()> {
        unsupported()
    }
    fn end_session(&self, _end: SessionEnd) -> io::Result<()> {
        unsupported()
    }
    fn speaker_volume(&self) -> io::Result<u8> {
        unsupported()
    }
    fn set_speaker_volume(&self, _percent: u8) -> io::Result<()> {
        unsupported()
    }
    fn step_speaker_volume(&self, _step: VolumeStep) -> io::Result<u8> {
        unsupported()
    }
    fn toggle_speaker_mute(&self) -> io::Result<bool> {
        unsupported()
    }
    fn set_microphone_mute(&self, _muted: bool) -> io::Result<()> {
        unsupported()
    }
    fn media_sessions(&self) -> io::Result<Vec<MediaSession>> {
        unsupported()
    }
    fn media_send(&self, _app_id: &str, _order: MediaOrder) -> io::Result<bool> {
        unsupported()
    }
}
