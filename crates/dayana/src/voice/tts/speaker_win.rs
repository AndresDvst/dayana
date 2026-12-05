//! Piper en Windows como [`Speaker`]: `piper.exe` vivo con la barrera y WASAPI para la salida
//! (W-09b; RF-02.3, RF-03, RF-05, CC-01.3, ADR-69, ADR-67).
//!
//! La lógica va sobre [`Launcher`] y [`AudioOutput`] para probarla con dobles en cualquier SO.
//! Antes de lanzar se verifican `piper.exe`, sus DLL y la voz (`verified`) y sus descriptores se
//! retienen mientras el hijo vive. Todo fallo es cerrado. El texto entra por stdin (una frase por
//! línea) y el audio sale por stdout (`--output_file -`, un WAV por línea): nunca por archivos (N1).

use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dayana_common::config::VoiceConfig;
use dayana_voice::audio::player::PlayOutcome;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use super::{CUE_PLAY_TIMEOUT, Cue, Fut, LINE_TIMEOUT, PLAY_TIMEOUT, SpeakEvent, Speaker, TtsError, WRITE_TIMEOUT, cue_wav, sanitized_lines, voice_args};
use crate::daemon::VoiceSample;
use crate::voice::helper::{HelperChild, KillGuard, Launcher, Request, drain};
use crate::voice::verified::{PINNED, Pinned, Verified, VerifyError, verify};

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
pub fn read_wav(reader: &mut dyn Read) -> io::Result<Option<Wav>> {
    let mut header = [0u8; 44];
    let mut filled = 0;
    while filled < header.len() {
        match reader.read(&mut header[filled..])? {
            0 if filled == 0 => return Ok(None),
            0 => return Err(io::ErrorKind::UnexpectedEof.into()),
            n => filled += n,
        }
    }
    let u32_at = |at: usize| u32::from_le_bytes(header[at..at + 4].try_into().unwrap_or([0; 4]));
    let u16_at = |at: usize| u16::from_le_bytes(header[at..at + 2].try_into().unwrap_or([0; 2]));
    let data = u32_at(40);
    let rate = u32_at(24);
    let bad = header[0..4] != *b"RIFF"
        || header[8..12] != *b"WAVE"
        || header[12..16] != *b"fmt "
        || header[36..40] != *b"data"
        || u32_at(4) != 36u32.wrapping_add(data)
        || u32_at(16) != 16
        || u16_at(20) != 1
        || u16_at(22) != 1
        || u16_at(34) != 16
        || u32_at(28) != rate.saturating_mul(2)
        || u16_at(32) != 2
        || !(8_000..=48_000).contains(&rate)
        || data > MAX_WAV_BYTES
        || data % 2 != 0;
    if bad {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "la cabecera no es la de piper",
        ));
    }
    // Se valida antes de reservar: un tamaño enorme se rechaza sin leer sus datos.
    let mut pcm = vec![0u8; data as usize];
    let mut got = 0;
    while got < pcm.len() {
        match reader.read(&mut pcm[got..])? {
            0 => return Err(io::ErrorKind::UnexpectedEof.into()),
            n => got += n,
        }
    }
    Ok(Some(Wav {
        pcm,
        sample_rate: rate,
    }))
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
    pub fn pinned(bin_dir: PathBuf, model_dir: PathBuf) -> Result<PiperFiles, VerifyError> {
        const BINARIES: &[&str] = &[
            PIPER_EXE,
            "espeak-ng.dll",
            "libtashkeel_model.ort",
            "onnxruntime.dll",
            "onnxruntime_providers_shared.dll",
            "piper_phonemize.dll",
        ];
        let row = |name: &str| {
            PINNED
                .iter()
                .find(|p| p.name == name)
                .copied()
                .ok_or_else(|| VerifyError::Unknown(name.to_owned()))
        };
        let mut binaries = Vec::with_capacity(BINARIES.len());
        for name in BINARIES {
            binaries.push(row(name)?);
        }
        Ok(PiperFiles {
            bin_dir,
            binaries,
            model_dir,
            voices: PINNED,
        })
    }

    /// Las filas de `<name>.onnx` y `<name>.onnx.json`.
    ///
    /// # Errors
    /// [`VerifyError::Unknown`] con el nombre del archivo que no está en `voices`: no se carga.
    pub fn voice(&self, name: &str) -> Result<[Pinned; 2], VerifyError> {
        let row = |file: &str| {
            self.voices
                .iter()
                .find(|p| p.name == file)
                .copied()
                .ok_or_else(|| VerifyError::Unknown(file.to_owned()))
        };
        Ok([
            row(&format!("{name}.onnx"))?,
            row(&format!("{name}.onnx.json"))?,
        ])
    }
}

/// La voz de Windows. Los eventos llegan por el canal que da [`WinSpeaker::new`].
pub struct WinSpeaker<L: Launcher, O: AudioOutput> {
    launcher: Arc<L>,
    output: Arc<O>,
    files: PiperFiles,
    voice: VoiceConfig,
    events: mpsc::Sender<SpeakEvent>,
    /// La muestra con la que va el Piper vivo (MB-07b); `None` = la configuración.
    sample: Option<VoiceSample>,
    /// Piper vivo; `None` hasta el primer uso y tras `stop`/`release`/muerte.
    piper: Option<Piper<L::Child>>,
    /// La tanda que está sonando.
    job: Option<Job>,
    /// Lo comparten las tandas encadenadas; `stop` lo cancela y pone uno nuevo.
    cancel: CancellationToken,
    /// El audio que suena ahora (o el sonido de escucha), para cortarlo desde `stop`.
    playing: Arc<Playing<O::Playback>>,
}

/// La salida bloqueante del hijo: WAVs ya parseados, o el fallo de lectura.
type Wavs = mpsc::Receiver<io::Result<Option<Wav>>>;

/// Piper vivo: su hijo (con la barrera), su stdin, el canal de WAVs y los archivos verificados que
/// se retienen mientras vive.
struct Piper<C: HelperChild> {
    child: Arc<C>,
    stdin: Box<dyn Write + Send>,
    _held: Vec<Verified>,
    // El guardia mata el árbol al soltarse (stop, release o relanzar).
    _guard: KillGuard<C>,
}

/// Una tanda sonando. Devuelve el canal de WAVs para la siguiente, o `None` si Piper murió, se
/// colgó o la tanda falló.
struct Job {
    task: JoinHandle<Option<Wavs>>,
    /// El token con el que se lanzó: si ya está cortado, la tanda es de un `stop` a medias.
    cancel: CancellationToken,
}

/// El deslizador del audio en curso, compartido para poder cortarlo desde `stop`.
#[derive(Default)]
struct Playing<P> {
    current: Mutex<Option<Arc<P>>>,
}

impl<P: Playback> Playing<P> {
    fn set(&self, playback: Arc<P>) {
        match self.current.lock() {
            Ok(mut slot) => *slot = Some(playback),
            Err(e) => tracing::warn!("voz: no se pudo guardar el audio en curso: {e}"),
        }
    }

    /// Corta el audio en curso y lo olvida.
    fn stop(&self) {
        match self.current.lock() {
            Ok(mut slot) => {
                if let Some(p) = slot.take() {
                    p.stop();
                }
            }
            Err(e) => tracing::warn!("voz: no se pudo cortar el audio en curso: {e}"),
        }
    }

    /// Olvida el audio en curso, ya terminado.
    fn clear(&self) {
        match self.current.lock() {
            Ok(mut slot) => *slot = None,
            Err(e) => tracing::warn!("voz: no se pudo soltar el audio en curso: {e}"),
        }
    }
}
</｜DSML｜ parameter><parameter name="oldString">/// La voz de Windows. Los eventos llegan por el canal que da [`WinSpeaker::new`].
pub struct WinSpeaker<L: Launcher, O: AudioOutput> {
    launcher: Arc<L>,
    output: Arc<O>,
    files: PiperFiles,
    voice: VoiceConfig,
    events: mpsc::Sender<SpeakEvent>,
}
</parameter><parameter name="path">crates/dayana/src/voice/tts/speaker_win.rs</parameter>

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
