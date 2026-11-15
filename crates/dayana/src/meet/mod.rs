//! Meet (F5-U07; RF-07.13, RF-02.1c, CC-01, R-4, R-47): núcleo todavía sin cablear. El audio vive
//! solo en memoria; lo único que sale de aquí hacia el `.md` son líneas de texto.

use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

use dayana_common::is_unsafe_char;

pub mod capture;
pub mod queue;
pub mod session;

/// En qué está Meet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MeetState {
    #[default]
    Off,
    Recording,
    /// Parada pedida: se vacía la cola antes de cerrar.
    Finishing,
}

/// Lo que se publica de Meet. `pending` = segmentos en la cola más el que está en curso.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MeetView {
    pub state: MeetState,
    /// Inicio de la reunión, en segundos desde 1970; 0 con `Off`.
    pub started_at: u64,
    pub pending: u32,
}

/// Por qué terminó una reunión.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndReason {
    /// Lo pidió el usuario.
    Stopped,
    /// 60 s sin el audio de Edge (D-10).
    NoEdge,
    /// No se pudo escribir el `.md`.
    WriteFailed,
    /// Dayana se cierra.
    Shutdown,
}

/// El final de una reunión.
#[derive(Debug)]
pub struct MeetEnd {
    pub path: PathBuf,
    pub reason: EndReason,
    /// Segmentos que quedaron sin hacer al cerrar (la cola más el que estaba en curso). No cuenta el
    /// transcrito cuya línea no se pudo escribir.
    pub untranscribed: usize,
    /// Segmentos perdidos durante la reunión, cada uno con su marca en el `.md` (`dropped_line` o
    /// `failed_line`).
    pub lost: usize,
    /// La nota de la reunión quedó guardada.
    pub note_saved: bool,
}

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

/// `[hh:mm:ss] Tú: texto`. El texto es de terceros: saltos, controles y bidi pasan a espacio, para
/// que no fabrique líneas falsas en el `.md`.
#[must_use]
pub fn line(offset: Duration, channel: Channel, text: &str) -> String {
    let text: String = text
        .chars()
        .map(|c| if is_unsafe_char(c) { ' ' } else { c })
        .collect();
    format!("[{}] {channel}: {text}", stamp(offset))
}

/// La captura del canal se cortó: no se pudo relanzar, el hilo cayó o el VAD se rompió (una vez
/// por caída).
#[must_use]
pub fn channel_lost_line(offset: Duration, channel: Channel) -> String {
    format!(
        "[{}] [sin audio de {channel}: se cortó la captura]",
        stamp(offset)
    )
}

/// La captura del canal volvió tras una caída.
#[must_use]
pub fn channel_back_line(offset: Duration, channel: Channel) -> String {
    format!("[{}] [vuelve el audio de {channel}]", stamp(offset))
}

/// La línea de un trozo que se tiró porque la cola iba llena.
#[must_use]
pub fn dropped_line(offset: Duration) -> String {
    format!("[{}] [audio no transcrito por retraso]", stamp(offset))
}

/// La línea de un trozo que Whisper no pudo transcribir: nunca se pierde en silencio.
#[must_use]
pub fn failed_line(offset: Duration) -> String {
    format!("[{}] [audio no transcrito: falló Whisper]", stamp(offset))
}

/// La última línea si Dayana se cierra con `n` trozos aún en la cola.
#[must_use]
pub fn closed_line(n: usize) -> String {
    format!("[Dayana se cerró: {n} partes sin transcribir]")
}
