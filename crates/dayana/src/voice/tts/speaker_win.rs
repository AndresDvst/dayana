//! Piper en Windows como [`Speaker`]: `piper.exe` vivo con la barrera y WASAPI para la salida
//! (W-09b; RF-02.3, RF-03, RF-05, CC-01.3, ADR-69, ADR-67).
//!
//! La lógica va sobre [`Launcher`] y [`AudioOutput`] para probarla con dobles en cualquier SO.
//! Antes de lanzar se verifican `piper.exe`, sus DLL y la voz (`verified`) y sus descriptores se
//! retienen mientras el hijo vive. Todo fallo es cerrado. El texto entra por stdin (una frase por
//! línea) y el audio sale por stdout (`--output_file -`, un WAV por línea): nunca por archivos (N1).

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use dayana_common::config::{VoiceConfig, is_voice_name};
use dayana_voice::audio::player::PlayOutcome;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use super::{
    CUE_PLAY_TIMEOUT, Cue, Fut, LINE_TIMEOUT, PLAY_TIMEOUT, SpeakEvent, Speaker, TtsError,
    WRITE_TIMEOUT, cue_wav, sanitized_lines, send, voice_args,
};
use crate::daemon::VoiceSample;
use crate::voice::helper::{
    HelperChild, KillGuard, Launcher, Request, drain, settle, spawn_detached,
};
use crate::voice::verified::{PINNED, Pinned, Verified, VerifyError, check_bin_dir, verify};

/// El ejecutable de Piper.
pub const PIPER_EXE: &str = "piper.exe";
/// Límite de memoria del *job* de `piper.exe`.
pub const MEMORY_LIMIT: usize = 1 << 30;
/// Tope del audio de una frase (~190 s a 22 050 Hz): un tamaño mayor es una cabecera mala.
pub const MAX_WAV_BYTES: u32 = 8 << 20;
/// WAVs leídos por delante de lo que suena: una respuesta hablada entera (800 caracteres), para que
/// Piper no se quede bloqueado en stdout y siga leyendo su stdin.
const WAVS_AHEAD: usize = 16;
/// Plazo para el `\n` de una pareja `\r\n` partida entre dos lecturas.
const PAIR_WAIT: Duration = Duration::from_millis(500);
/// Plazo para que la salida de audio vuelva tras `stop`.
const STOP_GRACE: Duration = Duration::from_millis(500);
/// Plazo de verificar y lanzar Piper (hashes de las DLL y de la voz en un equipo lento).
const LAUNCH_TIMEOUT: Duration = Duration::from_secs(60);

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

/// El stdout de `piper.exe` sin la traducción del modo texto: la 2023.11.14-2 escribe el WAV de
/// `--output_file -` por `std::cout`, y en Windows cada 0x0A sale como 0x0D 0x0A. Quita ese 0x0D; un
/// 0x0A sin él es `InvalidData`. Un 0x0D al final de lo recibido solo se distingue por el byte
/// siguiente, así que se lee en un hilo aparte: si no llega en tres [`PAIR_WAIT`], era un dato (el
/// final de un WAV) y no se espera a la frase siguiente. Un `\n` aún más tardío queda suelto: falla
/// cerrado.
struct TextModeStdout {
    chunks: std::sync::mpsc::Receiver<io::Result<Vec<u8>>>,
    raw: VecDeque<u8>,
}

impl TextModeStdout {
    fn new(mut stdout: Box<dyn Read + Send>) -> TextModeStdout {
        let (tx, chunks) = std::sync::mpsc::sync_channel(4);
        // Acaba con la muerte del hijo o cuando ya nadie lee.
        std::thread::spawn(move || {
            let mut buf = [0u8; 8192];
            loop {
                let chunk = match stdout.read(&mut buf) {
                    Ok(0) => break,
                    read => read.map(|n| buf[..n].to_vec()),
                };
                let failed = chunk.is_err();
                if tx.send(chunk).is_err() || failed {
                    break;
                }
            }
        });
        TextModeStdout {
            chunks,
            raw: VecDeque::new(),
        }
    }
}

impl Read for TextModeStdout {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let mut n = 0;
        while n < out.len() {
            let (byte, used) = match (self.raw.front(), self.raw.get(1)) {
                (Some(b'\r'), Some(b'\n')) => (b'\n', 2),
                // Con algo ya entregado no se espera ni se falla: queda para la próxima llamada.
                (Some(b'\n'), _) | (Some(b'\r'), None) | (None, _) if n > 0 => break,
                (Some(b'\n'), _) => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "salida de piper corrupta: un salto de línea sin retorno de carro",
                    ));
                }
                (Some(b'\r'), None) => match self.chunks.recv_timeout(PAIR_WAIT * 3) {
                    Ok(chunk) => {
                        self.raw.extend(chunk?);
                        continue;
                    }
                    // No llega nada más (o la salida acabó): el 0x0D era un dato.
                    Err(_) => (b'\r', 1),
                },
                (Some(&byte), _) => (byte, 1),
                (None, _) => match self.chunks.recv() {
                    Ok(chunk) => {
                        self.raw.extend(chunk?);
                        continue;
                    }
                    // El hilo lector terminó: fin de la salida.
                    Err(_) => break,
                },
            };
            self.raw.drain(..used);
            out[n] = byte;
            n += 1;
        }
        Ok(n)
    }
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
    /// Piper vivo; `None` hasta el primer uso y tras `stop`, `release` o un fallo.
    piper: Option<Piper<L::Child>>,
    /// La tanda que está sonando.
    job: Option<Job>,
    /// Lo comparten las tandas encadenadas; `stop` lo cancela y pone uno nuevo.
    cancel: CancellationToken,
}

/// Los WAV de un Piper vivo, o el fallo de lectura. Se cierra cuando su stdout acaba.
type Wavs = mpsc::Receiver<io::Result<Wav>>;

/// Piper vivo. El guardia va primero: mata el árbol antes de soltar la tubería y los archivos.
struct Piper<C: HelperChild> {
    guard: KillGuard<C>,
    /// `None` mientras se escribe: si ese futuro se suelta a medias, este Piper ya no vale.
    stdin: Option<Box<dyn Write + Send>>,
    /// Los archivos verificados, retenidos mientras vive.
    _held: Vec<Verified>,
}

/// Una tanda sonando. Devuelve los WAV para la siguiente, o `None` si Piper falló o se cortó.
struct Job {
    task: JoinHandle<Option<Wavs>>,
    /// El token con el que se lanzó: si ya está cortado, la tanda es de un `stop` a medias.
    cancel: CancellationToken,
}

/// De dónde lee la tanda: ya libre, o cuando acabe la anterior.
enum Feed {
    Ready(Wavs),
    After(JoinHandle<Option<Wavs>>),
}

/// Lo que necesita la tarea que reproduce.
struct Batch<C, O> {
    child: Arc<C>,
    output: Arc<O>,
    events: mpsc::Sender<SpeakEvent>,
    cancel: CancellationToken,
}

/// Cómo acabó un audio.
enum Played {
    Done,
    Failed(String),
    /// Lo cortó `stop`.
    Stopped,
}

/// Corta el audio al soltarse: si se suelta la tarea o el futuro a medias, nada sigue sonando.
struct StopOnDrop<P: Playback>(Arc<P>);

impl<P: Playback> Drop for StopOnDrop<P> {
    fn drop(&mut self) {
        self.0.stop();
    }
}

/// Reproduce `playback` en un hilo bloqueante hasta que suena entero, `cancel` o `limit`.
async fn play<P: Playback>(playback: P, limit: Duration, cancel: &CancellationToken) -> Played {
    let playback = Arc::new(playback);
    let _stop = StopOnDrop(Arc::clone(&playback));
    let mut task = tokio::task::spawn_blocking({
        let playback = Arc::clone(&playback);
        move || playback.play()
    });
    let late = tokio::select! {
        biased;
        () = cancel.cancelled() => false,
        ended = &mut task => return match ended {
            Ok(Ok(PlayOutcome::Finished)) => Played::Done,
            Ok(Ok(PlayOutcome::Stopped)) => Played::Failed("el audio se cortó solo".into()),
            Ok(Err(e)) => Played::Failed(format!("la salida de audio falló: {e}")),
            Err(e) => Played::Failed(format!("la reproducción cayó: {e}")),
        },
        () = tokio::time::sleep(limit) => true,
    };
    playback.stop();
    // Una salida que ignora `stop` no retiene la voz: se suelta la tarea tras el plazo.
    match tokio::time::timeout(STOP_GRACE, task).await {
        Ok(Ok(Ok(_))) => {}
        Ok(Ok(Err(e))) => tracing::warn!("voz: la salida de audio falló al cortarla: {e}"),
        Ok(Err(e)) => tracing::error!("voz: la reproducción cayó: {e}"),
        Err(_) => tracing::warn!("voz: la salida de audio ignoró el corte; se suelta"),
    }
    if late {
        Played::Failed(format!("el audio no acabó en {limit:?}"))
    } else {
        Played::Stopped
    }
}

/// El siguiente WAV con audio, o por qué Piper ya no vale.
async fn next_wav(wavs: &mut Wavs) -> Result<Wav, String> {
    match tokio::time::timeout(LINE_TIMEOUT, wavs.recv()).await {
        Ok(Some(Ok(wav))) if !wav.pcm.is_empty() => Ok(wav),
        Ok(Some(Ok(_))) => Err("piper dio un WAV sin audio".into()),
        Ok(Some(Err(e))) => Err(format!("salida de piper no válida: {e}")),
        Ok(None) => Err("piper terminó a mitad de la respuesta".into()),
        Err(_) => Err(format!("piper no respondió en {}s", LINE_TIMEOUT.as_secs())),
    }
}

/// La tanda: un WAV de Piper por cada frase de `wanted`, y a sonar.
async fn play_all<C: HelperChild, O: AudioOutput>(
    feed: Feed,
    wanted: Vec<usize>,
    batch: Batch<C, O>,
) -> Option<Wavs> {
    let mut wavs = match feed {
        Feed::Ready(wavs) => Some(wavs),
        // La anterior acaba sola (o con el corte, que también llega a ella).
        Feed::After(task) => match task.await {
            Ok(wavs) => wavs,
            Err(e) => {
                tracing::error!("voz: la tarea que reproducía cayó: {e}");
                None
            }
        },
    };
    if batch.cancel.is_cancelled() {
        return None;
    }
    // Solo `Done` si todas las frases pedidas sonaron enteras; sin ninguna, nada sonó (RF-05.4).
    let mut all_played = !wanted.is_empty();
    for i in wanted {
        let Some(source) = wavs.as_mut() else {
            tracing::error!("voz: piper ya no estaba en marcha; la respuesta no se dice entera");
            all_played = false;
            break;
        };
        let next = tokio::select! {
            biased;
            () = batch.cancel.cancelled() => return None,
            next = next_wav(source) => next,
        };
        let wav = match next {
            Ok(wav) => wav,
            Err(why) => {
                tracing::error!("voz: {why}");
                if let Err(e) = batch.child.kill() {
                    tracing::warn!("voz: no se pudo matar piper: {e}");
                }
                wavs = None;
                all_played = false;
                break;
            }
        };
        if !send(&batch.events, &batch.cancel, SpeakEvent::SentenceStarted(i)).await {
            return None;
        }
        match play(batch.output.prepare(wav), PLAY_TIMEOUT, &batch.cancel).await {
            Played::Done => {}
            // La frase se pierde, la respuesta sigue y acaba en `Failed`.
            Played::Failed(why) => {
                tracing::error!("voz: {why}");
                all_played = false;
            }
            Played::Stopped => return None,
        }
    }
    if batch.cancel.is_cancelled() {
        return None;
    }
    let end = if all_played {
        SpeakEvent::Done
    } else {
        SpeakEvent::Failed
    };
    send(&batch.events, &batch.cancel, end).await;
    wavs
}

/// Pasa los WAV de stdout al canal hasta su fin, el primer fallo o que nadie los espere.
fn read_wavs(stdout: Box<dyn Read + Send>, wavs: mpsc::Sender<io::Result<Wav>>) {
    let mut stdout = TextModeStdout::new(stdout);
    while let Some(item) = read_wav(&mut stdout).transpose() {
        let failed = item.is_err();
        if wavs.blocking_send(item).is_err() || failed {
            break;
        }
    }
}

fn helper(e: impl std::fmt::Display) -> TtsError {
    TtsError::Helper(format!("piper: {e}"))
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
                sample: None,
                piper: None,
                job: None,
                cancel: CancellationToken::new(),
            },
            rx,
        )
    }

    /// Verifica y lanza un Piper con la voz de la muestra o la de la configuración. `&mut` para que
    /// el futuro sea `Send` sin que el stdin tenga que ser `Sync`.
    async fn launch(&mut self) -> Result<(Piper<L::Child>, Wavs), TtsError> {
        let (name, [length, noise, noise_w]) = match &self.sample {
            Some(s) => (
                s.voice.as_str(),
                [s.length_scale, s.noise_scale, s.noise_w].map(Some),
            ),
            None => (
                self.voice.piper_voice(),
                [
                    self.voice.length_scale(),
                    self.voice.noise_scale(),
                    self.voice.noise_w(),
                ],
            ),
        };
        let rows = self.files.voice(name).map_err(helper)?;
        let mut args = vec![
            "--model".into(),
            self.files.model_dir.join(rows[0].name).into(),
            "--output_file".into(),
            "-".into(),
        ];
        args.extend(voice_args(length, noise, noise_w));
        let request = Request {
            exe: self.files.bin_dir.join(PIPER_EXE),
            args,
            cwd: self.files.bin_dir.clone(),
            memory_limit: MEMORY_LIMIT,
        };
        let files = self.files.clone();
        let launcher = Arc::clone(&self.launcher);
        // Verificar y lanzar bloquean. Si este futuro se suelta, el hijo muere al soltarse.
        let mut launching = spawn_detached(move || {
            check_bin_dir(&files.bin_dir).map_err(helper)?;
            let held = files
                .binaries
                .iter()
                .map(|p| verify(&files.bin_dir, p))
                .chain(rows.iter().map(|p| verify(&files.model_dir, p)))
                .collect::<Result<Vec<_>, _>>()
                .map_err(helper)?;
            let child = launcher.launch(&request).map_err(helper)?;
            Ok::<_, TtsError>((child, held))
        })
        .map_err(helper)?;
        // shortcut: si vence, el hilo sigue y su hijo (si llega a lanzarse) se suelta al acabar sin
        // guardia; mejorarlo con un lanzador cancelable.
        let timed_out = || {
            helper(format!(
                "el lanzamiento no acabó en {}s",
                LAUNCH_TIMEOUT.as_secs()
            ))
        };
        let launched = match tokio::time::timeout(LAUNCH_TIMEOUT, &mut launching).await {
            Ok(done) => done.map_err(|_| helper("el lanzador no terminó"))?,
            Err(_) => settle(&mut launching).ok_or_else(timed_out)?,
        };
        let (mut child, held) = launched?;
        let (Some(stdin), Some(stdout), Some(stderr)) =
            (child.take_stdin(), child.take_stdout(), child.take_stderr())
        else {
            return Err(helper("se lanzó sin tuberías"));
        };
        let guard = KillGuard(Arc::new(child));
        let (tx, wavs) = mpsc::channel(WAVS_AHEAD);
        // Los dos acaban con la muerte del hijo.
        tokio::task::spawn_blocking(move || {
            let tail = drain(stderr);
            if !tail.is_empty() {
                tracing::debug!("voz: stderr de piper: {:?}", String::from_utf8_lossy(&tail));
            }
        });
        tokio::task::spawn_blocking(move || read_wavs(stdout, tx));
        let piper = Piper {
            guard,
            stdin: Some(stdin),
            _held: held,
        };
        Ok((piper, wavs))
    }

    async fn speak_inner(&mut self, sentences: Vec<String>) -> Result<(), TtsError> {
        // Un `stop` o un `speak` soltados a medias: se limpia antes de encadenar nada.
        if self.job.as_ref().is_some_and(|j| j.cancel.is_cancelled())
            || self.piper.as_ref().is_some_and(|p| p.stdin.is_none())
        {
            self.stop_inner().await;
        }
        // Una tanda que aún suena se queda en `self.job` hasta pasar el último `.await`.
        let mut ready = None;
        if self.job.as_ref().is_some_and(|j| j.task.is_finished())
            && let Some(job) = self.job.take()
        {
            ready = match job.task.await {
                Ok(wavs) => wavs,
                Err(e) => {
                    tracing::error!("voz: la tarea que reproducía cayó: {e}");
                    None
                }
            };
        }
        // `TimedOut` = sigue vivo.
        let alive = self.piper.as_ref().is_some_and(|p| {
            matches!(p.guard.0.wait(Duration::ZERO), Err(e) if e.kind() == io::ErrorKind::TimedOut)
        });
        if self.job.is_none() && (ready.is_none() || !alive) {
            if self.piper.is_some() {
                tracing::warn!(
                    "voz: se relanza piper ({})",
                    if alive {
                        "sin salida de la tanda anterior"
                    } else {
                        "el proceso terminó"
                    }
                );
            }
            self.piper = None;
            let (piper, wavs) = self.launch().await?;
            self.piper = Some(piper);
            ready = Some(wavs);
        }
        let (wanted, text) = sanitized_lines(&sentences);
        let Some(mut stdin) = self.piper.as_mut().and_then(|p| p.stdin.take()) else {
            self.stop_inner().await;
            return Err(helper("sin entrada"));
        };
        // shortcut: la tubería de Windows guarda ~4 KB; un texto mucho mayor que una respuesta
        // hablada (800 caracteres) podría agotar el plazo. Escribir frase a frase si pasa.
        let writing = tokio::task::spawn_blocking(move || {
            stdin.write_all(text.as_bytes())?;
            stdin.flush()?;
            Ok::<_, io::Error>(stdin)
        });
        let failure = match tokio::time::timeout(WRITE_TIMEOUT, writing).await {
            Ok(Ok(Ok(stdin))) => {
                if let Some(piper) = self.piper.as_mut() {
                    piper.stdin = Some(stdin);
                }
                None
            }
            Ok(Ok(Err(e))) => Some(e.to_string()),
            Ok(Err(e)) => Some(e.to_string()),
            Err(_) => Some("no lee lo que se le escribe".to_owned()),
        };
        if let Some(e) = failure {
            // Se tira también la tanda anterior, si sonaba: Piper ya no está en orden.
            self.stop_inner().await;
            return Err(helper(e));
        }
        // Ya sin `.await` por delante.
        let feed = match (ready, self.job.take()) {
            (Some(wavs), _) => Feed::Ready(wavs),
            (None, Some(job)) => Feed::After(job.task),
            (None, None) => return Err(helper("sin salida")),
        };
        let Some(piper) = self.piper.as_ref() else {
            return Err(helper("sin proceso"));
        };
        let batch = Batch {
            child: Arc::clone(&piper.guard.0),
            output: Arc::clone(&self.output),
            events: self.events.clone(),
            cancel: self.cancel.clone(),
        };
        self.job = Some(Job {
            task: tokio::spawn(play_all(feed, wanted, batch)),
            cancel: self.cancel.clone(),
        });
        Ok(())
    }

    async fn sample_inner(
        &mut self,
        sentences: Vec<String>,
        sample: VoiceSample,
    ) -> Result<(), TtsError> {
        // Segunda barrera: el nombre ya llega validado de `PreviewVoice`, pero nunca es una ruta.
        if !is_voice_name(&sample.voice) {
            return Err(TtsError::Helper("la voz de la muestra no es válida".into()));
        }
        self.stop_inner().await;
        self.sample = Some(sample);
        self.speak_inner(sentences).await
    }

    async fn cue_inner(&mut self, cue: Cue) -> Result<(), TtsError> {
        let bytes =
            cue_wav(cue).ok_or_else(|| TtsError::Helper("el sonido no cabe en un WAV".into()))?;
        let wav = read_wav(&mut bytes.as_slice())
            .map_err(|e| TtsError::Helper(format!("el sonido no es válido: {e}")))?
            .ok_or_else(|| TtsError::Helper("el sonido está vacío".into()))?;
        match play(self.output.prepare(wav), CUE_PLAY_TIMEOUT, &self.cancel).await {
            Played::Done | Played::Stopped => Ok(()),
            Played::Failed(why) => Err(TtsError::Helper(why)),
        }
    }

    async fn stop_inner(&mut self) {
        // Renovado antes de esperar: soltar `stop` a medias no deja un token ya cortado.
        std::mem::replace(&mut self.cancel, CancellationToken::new()).cancel();
        // Se espera con la tanda aún en `self.job`: soltar `stop` a medias no la pierde.
        if let Some(job) = self.job.as_mut() {
            let joined = (&mut job.task).await;
            self.job = None;
            if let Err(e) = joined {
                tracing::error!("voz: la tarea que reproducía cayó: {e}");
            }
        }
        // El guardia mata el árbol.
        self.piper = None;
        self.sample = None;
    }
}

impl<L: Launcher, O: AudioOutput> Drop for WinSpeaker<L, O> {
    fn drop(&mut self) {
        // A Piper lo mata su guardia; el audio, el de la tarea.
        self.cancel.cancel();
        if let Some(job) = self.job.take() {
            job.task.abort();
        }
    }
}

impl<L: Launcher, O: AudioOutput> Speaker for WinSpeaker<L, O> {
    fn speak(&mut self, sentences: Vec<String>) -> Fut<'_, Result<(), TtsError>> {
        Box::pin(async move {
            // El Piper vivo lleva la voz de una muestra: se cambia por el de la configuración.
            if self.sample.is_some() {
                self.stop_inner().await;
            }
            self.speak_inner(sentences).await
        })
    }

    fn speak_sample(
        &mut self,
        sentences: Vec<String>,
        sample: VoiceSample,
    ) -> Fut<'_, Result<(), TtsError>> {
        Box::pin(self.sample_inner(sentences, sample))
    }

    fn stop(&mut self) -> Fut<'_, ()> {
        Box::pin(self.stop_inner())
    }

    fn release(&mut self) -> Fut<'_, ()> {
        Box::pin(self.stop_inner())
    }

    fn cue(&mut self, cue: Cue) -> Fut<'_, Result<(), TtsError>> {
        Box::pin(self.cue_inner(cue))
    }
}

#[cfg(test)]
mod tests;
