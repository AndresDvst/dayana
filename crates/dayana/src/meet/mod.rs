//! Meet (F5-U07; RF-07.13, RF-02.1c, CC-01, R-4, R-47): núcleo todavía sin cablear. El audio vive
//! solo en memoria; lo único que sale de aquí hacia el `.md` son líneas de texto.

use std::fmt;
use std::time::Duration;

pub mod capture;
pub mod queue;

/// De quién es el audio: el micrófono (el usuario) o la salida de Edge (los demás).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    Me,
    Others,
}

impl fmt::Display for Channel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Channel::Me => "Tú",
            Channel::Others => "Otros",
        })
    }
}

/// Un trozo de voz de un canal: f32 mono a 16 kHz y su desfase desde el inicio de la reunión.
pub struct Segment {
    pub channel: Channel,
    pub offset: Duration,
    pub audio: Vec<f32>,
}

impl fmt::Debug for Segment {
    /// Solo la longitud: las muestras no salen ni por un `{:?}` en el registro (RF-07.13).
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Segment")
            .field("channel", &self.channel)
            .field("offset", &self.offset)
            .field("samples", &self.audio.len())
            .finish()
    }
}

/// `hh:mm:ss`; las horas pueden pasar de 99.
fn stamp(offset: Duration) -> String {
    let s = offset.as_secs();
    format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

/// `[hh:mm:ss] Tú: texto`.
#[must_use]
pub fn line(offset: Duration, channel: Channel, text: &str) -> String {
    format!("[{}] {channel}: {text}", stamp(offset))
}

/// La línea de un trozo que se tiró porque la cola iba llena.
#[must_use]
pub fn dropped_line(offset: Duration) -> String {
    format!("[{}] [audio no transcrito por retraso]", stamp(offset))
}

/// La última línea si Dayana se cierra con `n` trozos aún en la cola.
#[must_use]
pub fn closed_line(n: usize) -> String {
    format!("[Dayana se cerró: {n} partes sin transcribir]")
}
