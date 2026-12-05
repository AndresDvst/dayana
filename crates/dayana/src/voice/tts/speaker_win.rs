//! Piper en Windows como [`Speaker`]: `piper.exe` vivo con la barrera y WASAPI para la salida
//! (W-09b; RF-02.3, RF-03, RF-05, CC-01.3, ADR-69, ADR-67).
//!
//! La lógica va sobre [`Launcher`] y [`AudioOutput`] para probarla con dobles en cualquier SO.
//! Antes de lanzar se verifican `piper.exe`, sus DLL y la voz (`verified`) y sus descriptores se
//! retienen mientras el hijo vive. Todo fallo es cerrado. El texto entra por stdin (una frase por
//! línea) y el audio sale por stdout (`--output_file -`, un WAV por línea): nunca por archivos (N1).

use std::io::{self, Read};
use std::path::PathBuf;
use std::sync::Arc;

use dayana_common::config::VoiceConfig;
use dayana_voice::audio::player::PlayOutcome;
use tokio::sync::mpsc;

use super::{Cue, Fut, SpeakEvent, Speaker, TtsError};
use crate::daemon::VoiceSample;
use crate::voice::helper::Launcher;
use crate::voice::verified::{Pinned, VerifyError};

/// El ejecutable de Piper.
pub const PIPER_EXE: &str = "piper.exe";
/// Límite de memoria del *job* de `piper.exe`.
pub const MEMORY_LIMIT: usize = 1 << 30;
/// Tope del audio de una frase (~190 s a 22 050 Hz): un tamaño mayor es una cabecera mala.
pub const MAX_WAV_BYTES: u32 = 8 << 20;

/// El audio de una frase: PCM i16 little-endian mono.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wav {
    pub pcm: Vec<u8>,
    pub sample_rate: u32,
}

/// El siguiente WAV de `reader`: cabecera canónica de 44 bytes (PCM, mono, 16 bits, de 8 000 a
/// 48 000 Hz) y sus datos. `None` si el fin llega justo antes de una cabecera.
///
/// # Errors
/// `InvalidData` si la cabecera no es esa o los datos pasan de [`MAX_WAV_BYTES`] (sin reservarlos);
/// `UnexpectedEof` si el fin llega a medias.
pub fn read_wav(_reader: &mut dyn Read) -> io::Result<Option<Wav>> {
    Err(io::Error::other("sin implementar (W-09b T4)"))
}

/// Un audio preparado para sonar.
pub trait Playback: Send + Sync + 'static {
    /// Bloquea hasta que suena entero (con el búfer ya vacío) o hasta `stop`.
    fn play(&self) -> io::Result<PlayOutcome>;
    /// Corta al momento, desde cualquier hilo; vale también antes de `play`.
    fn stop(&self);
}

/// La salida de audio.
pub trait AudioOutput: Send + Sync + 'static {
    type Playback: Playback;

    fn prepare(&self, wav: Wav) -> Self::Playback;
}

/// La salida real: un `WasapiPlayer` por audio.
#[cfg(windows)]
pub struct WasapiOutput;

#[cfg(windows)]
impl AudioOutput for WasapiOutput {
    type Playback = dayana_voice::audio::player::WasapiPlayer;

    fn prepare(&self, wav: Wav) -> Self::Playback {
        dayana_voice::audio::player::WasapiPlayer::new(wav.pcm, wav.sample_rate)
    }
}

#[cfg(windows)]
impl Playback for dayana_voice::audio::player::WasapiPlayer {
    fn play(&self) -> io::Result<PlayOutcome> {
        dayana_voice::audio::player::WasapiPlayer::play(self)
    }

    fn stop(&self) {
        dayana_voice::audio::player::WasapiPlayer::stop(self);
    }
}

/// Lo que se verifica antes de cada lanzamiento.
#[derive(Debug, Clone)]
pub struct PiperFiles {
    /// Carpeta de [`PIPER_EXE`], sus DLL y `libtashkeel_model.ort`; también la de trabajo del hijo.
    pub bin_dir: PathBuf,
    pub binaries: Vec<Pinned>,
    pub model_dir: PathBuf,
    /// Donde se buscan las filas de cada voz (en producción, `verified::PINNED`).
    pub voices: &'static [Pinned],
}

impl PiperFiles {
    /// El ejecutable, sus DLL y `libtashkeel_model.ort`, con sus filas de `verified::PINNED`.
    ///
    /// # Errors
    /// [`VerifyError::Unknown`] si falta alguno en la tabla.
    pub fn pinned(_bin_dir: PathBuf, _model_dir: PathBuf) -> Result<PiperFiles, VerifyError> {
        Err(VerifyError::Unknown("sin implementar (W-09b T4)".into()))
    }

    /// Las filas de `<name>.onnx` y `<name>.onnx.json`.
    ///
    /// # Errors
    /// [`VerifyError::Unknown`] con el nombre del archivo que no está en `voices`: no se carga.
    pub fn voice(&self, _name: &str) -> Result<[Pinned; 2], VerifyError> {
        Err(VerifyError::Unknown("sin implementar (W-09b T4)".into()))
    }
}

/// La voz de Windows. Los eventos llegan por el canal que da [`WinSpeaker::new`].
pub struct WinSpeaker<L: Launcher, O: AudioOutput> {
    launcher: Arc<L>,
    output: Arc<O>,
    files: PiperFiles,
    voice: VoiceConfig,
    events: mpsc::Sender<SpeakEvent>,
}

impl<L: Launcher, O: AudioOutput> WinSpeaker<L, O> {
    #[must_use]
    pub fn new(
        launcher: L,
        output: O,
        files: PiperFiles,
        voice: VoiceConfig,
    ) -> (WinSpeaker<L, O>, mpsc::Receiver<SpeakEvent>) {
        let (events, rx) = mpsc::channel(32);
        (
            WinSpeaker {
                launcher: Arc::new(launcher),
                output: Arc::new(output),
                files,
                voice,
                events,
            },
            rx,
        )
    }
}

fn pending() -> TtsError {
    TtsError::Helper("sin implementar (W-09b T4)".into())
}

impl<L: Launcher, O: AudioOutput> Speaker for WinSpeaker<L, O> {
    fn speak(&mut self, _sentences: Vec<String>) -> Fut<'_, Result<(), TtsError>> {
        Box::pin(async { Err(pending()) })
    }

    fn speak_sample(
        &mut self,
        _sentences: Vec<String>,
        _sample: VoiceSample,
    ) -> Fut<'_, Result<(), TtsError>> {
        Box::pin(async { Err(pending()) })
    }

    fn stop(&mut self) -> Fut<'_, ()> {
        Box::pin(async {})
    }

    fn release(&mut self) -> Fut<'_, ()> {
        Box::pin(async {})
    }

    fn cue(&mut self, _cue: Cue) -> Fut<'_, Result<(), TtsError>> {
        Box::pin(async { Err(pending()) })
    }
}

#[cfg(test)]
mod tests;
