//! `PiperSpeaker`: Piper vivo en modo carpeta, las tandas de `speak` y su parada.

use std::io::{self, Write};
use std::os::fd::OwnedFd;
use std::process::Stdio;
use std::sync::Arc;

use rustix::fs::{AtFlags, Mode, OFlags, openat, unlinkat};
use rustix::io::Errno;
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use super::super::capture::find_program;
use super::super::stt::local::{capture_stderr, report};

use super::config::{PiperConfig, check_piper, empty, open_folder, pw_play};
use super::play::{Ctx, Feed, Out, Played, play, play_all};
use super::{
    CUE_PLAY_TIMEOUT, Cue, Fut, MAX_SENTENCE_CHARS, SpeakEvent, Speaker, TtsError, WRITE_TIMEOUT,
};
use crate::daemon::VoiceSample;
use crate::reaper::{self, Own};

/// El WAV del sonido de escucha (MB-18), dentro de la carpeta de voz.
const CUE_FILE: &str = "cue.wav";
/// Extremos de los pitidos de escucha. AR-19: Andrés los oyó chillones a 600-900 Hz.
const CUE_LOW_HZ: f32 = 350.0;
const CUE_HIGH_HZ: f32 = 520.0;

/// Borra el sonido al soltarse, también si se suelta a medias el futuro de `cue` (SF M2).
struct CueFile(Arc<OwnedFd>);

impl Drop for CueFile {
    fn drop(&mut self) {
        match unlinkat(&*self.0, CUE_FILE, AtFlags::empty()) {
            Ok(()) | Err(Errno::NOENT) => {}
            Err(e) => tracing::warn!("voz: no se pudo borrar el sonido de la carpeta de voz: {e}"),
        }
    }
}

/// Piper vivo. Su stdout va con la tanda que suena (ver [`Job`]).
pub(super) struct Piper {
    child: Child,
    _own: Own,
    stdin: ChildStdin,
    stderr: JoinHandle<Vec<u8>>,
}

/// Una tanda de `speak` sonando. Devuelve el stdout de Piper para la siguiente, o `None` si Piper
/// murió o se colgó a mitad.
pub(super) struct Job {
    task: JoinHandle<Option<Out>>,
    /// El token con el que se lanzó: si ya está cortado, la tanda es de un `stop` que se soltó a
    /// medias y no se le encadena nada.
    cancel: CancellationToken,
}

pub struct PiperSpeaker {
    cfg: PiperConfig,
    events: mpsc::Sender<SpeakEvent>,
    /// La carpeta abierta y comprobada; `None` hasta el primer uso y tras `release`.
    dir: Option<Arc<OwnedFd>>,
    piper: Option<Piper>,
    job: Option<Job>,
    /// Lo comparten las tandas encadenadas; `stop` lo cancela y pone uno nuevo.
    cancel: CancellationToken,
    /// La muestra con la que va el Piper vivo (MB-07b); `None` = la configuración. La borra `stop`,
    /// que es quien mata a Piper.
    sample: Option<VoiceSample>,
}

impl PiperSpeaker {
    #[must_use]
    pub fn new(cfg: PiperConfig) -> (PiperSpeaker, mpsc::Receiver<SpeakEvent>) {
        let (tx, rx) = mpsc::channel(32);
        (
            PiperSpeaker {
                cfg,
                events: tx,
                dir: None,
                piper: None,
                job: None,
                cancel: CancellationToken::new(),
                sample: None,
            },
            rx,
        )
    }

    /// La carpeta de trabajo, abierta y comprobada; la primera vez se vacía.
    fn folder(&mut self) -> Result<Arc<OwnedFd>, TtsError> {
        if let Some(fd) = &self.dir {
            return Ok(fd.clone());
        }
        let fd = Arc::new(open_folder(&self.cfg.dir).map_err(TtsError::Folder)?);
        empty(&fd);
        self.dir = Some(fd.clone());
        Ok(fd)
    }

    fn launch(&self) -> Result<(Piper, Out), TtsError> {
        // La muestra sustituye la voz (en la misma carpeta) y los tres parámetros, enteros.
        let mut cfg = self.cfg.clone();
        if let Some(s) = &self.sample {
            cfg.voice.set_file_name(format!("{}.onnx", s.voice));
            (cfg.length_scale, cfg.noise_scale, cfg.noise_w) =
                (Some(s.length_scale), Some(s.noise_scale), Some(s.noise_w));
        }
        check_piper(&cfg.piper).map_err(|e| TtsError::Helper(format!("piper: {e}")))?;
        let mut cmd = Command::new(&cfg.piper);
        cmd.current_dir("/")
            .arg("--model")
            .arg(&cfg.voice)
            .arg("--output_dir")
            .arg(&cfg.dir)
            .args(cfg.voice_args())
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[allow(clippy::disallowed_methods)]
        let (mut child, own) = reaper::spawn_own(|| cmd.spawn(), Child::id)
            .map_err(|e| TtsError::Helper(format!("piper: {e}")))?;
        let (Some(stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            // No pasa con `Stdio::piped()`; si pasara, `kill_on_drop` lo mata al salir.
            return Err(TtsError::Helper("piper se lanzó sin tuberías".into()));
        };
        let piper = Piper {
            child,
            _own: own,
            stdin,
            stderr: tokio::spawn(capture_stderr(stderr)),
        };
        Ok((piper, BufReader::new(stdout)))
    }

    /// Mata y recoge Piper. Con `reason`, registra su stderr (falló); sin él, lo descarta.
    async fn kill_piper(&mut self, reason: Option<&str>) {
        let Some(Piper {
            mut child,
            _own,
            stdin,
            stderr,
        }) = self.piper.take()
        else {
            return;
        };
        drop(stdin);
        if let Err(e) = child.start_kill() {
            tracing::debug!("voz: SIGKILL a piper: {e}");
        }
        // shortcut: sin plazo tras SIGKILL; un piper en estado D retiene la llamada. Ponerle plazo si se ve.
        if let Err(e) = child.wait().await {
            tracing::warn!("voz: no se pudo recoger piper: {e}");
        }
        drop(_own);
        match reason {
            Some(r) => drop(tokio::spawn(report(r.to_owned(), stderr))),
            None => stderr.abort(),
        }
    }

    async fn speak_inner(&mut self, sentences: Vec<String>) -> Result<(), TtsError> {
        // Una tanda ya cortada es de un `stop` que se soltó a medias: se termina ese `stop` (recoger
        // la tanda y su `pw-play`, matar piper) y se empieza limpio, sin encadenarse detrás.
        if self.job.as_ref().is_some_and(|j| j.cancel.is_cancelled()) {
            self.stop_inner().await;
        }
        let fd = self.folder()?;
        // Antes de lanzar Piper: sin `pw-play` no sonaría nada.
        find_program(&self.cfg.play_dirs, "pw-play")
            .map_err(|e| TtsError::Helper(e.to_string()))?;
        // Una tanda que aún suena se queda en `self.job` hasta pasar el último `.await` (SF MEDIO 1):
        // si este futuro se suelta a medias, `stop` sigue teniéndola para esperarla.
        let mut ready = None;
        if self.job.as_ref().is_some_and(|j| j.task.is_finished())
            && let Some(job) = self.job.take()
        {
            ready = match job.task.await {
                Ok(out) => out,
                Err(e) => {
                    tracing::error!("voz: la tarea que reproducía cayó: {e}");
                    None
                }
            };
        }
        let alive = self
            .piper
            .as_mut()
            .is_some_and(|p| matches!(p.child.try_wait(), Ok(None)));
        if self.job.is_none() && (ready.is_none() || !alive) {
            // Primera frase de la conversación, o Piper murió o se colgó: uno nuevo.
            self.kill_piper(Some("voz: piper falló o terminó; se lanza otro"))
                .await;
            let (piper, out) = self.launch()?;
            self.piper = Some(piper);
            ready = Some(out);
        }
        // Una frase por línea: un salto dentro descuadraría las rutas con las frases. Se sanea y se
        // recorta aquí también (SEC B3): el trait no obliga a pasar por `sentences`.
        let mut wanted = Vec::new();
        let mut text = String::new();
        for (i, s) in sentences.iter().enumerate() {
            let line: String = s
                .chars()
                .filter_map(|c| match c {
                    c if c.is_whitespace() => Some(' '),
                    c if dayana_common::is_unsafe_char(c) => None,
                    c => Some(c),
                })
                .take(MAX_SENTENCE_CHARS)
                .collect();
            if !line.trim().is_empty() {
                wanted.push(i);
                text.push_str(&line);
                text.push('\n');
            }
        }
        let written = match self.piper.as_mut() {
            Some(p) => {
                tokio::time::timeout(WRITE_TIMEOUT, async {
                    p.stdin.write_all(text.as_bytes()).await?;
                    p.stdin.flush().await
                })
                .await
            }
            None => Ok(Err(io::Error::other("sin piper"))),
        };
        let failure = match written {
            Ok(Ok(())) => None,
            Ok(Err(e)) => Some(e.to_string()),
            Err(_) => Some("piper no lee lo que se le escribe".to_owned()),
        };
        if let Some(e) = failure {
            // Se tira también la tanda anterior, si sonaba: Piper ya no está en orden.
            self.stop_inner().await;
            return Err(TtsError::Helper(format!("piper: {e}")));
        }
        // Ya sin `.await` por delante.
        let feed = match (ready, self.job.take()) {
            (Some(out), _) => Feed::Ready(out),
            (None, Some(job)) => Feed::After(job.task),
            // No pasa: sin tanda en curso, arriba se lanzó un piper nuevo.
            (None, None) => return Err(TtsError::Helper("piper: sin salida".into())),
        };
        let ctx = Ctx {
            fd,
            cfg: self.cfg.clone(),
            events: self.events.clone(),
            cancel: self.cancel.clone(),
        };
        self.job = Some(Job {
            task: tokio::spawn(play_all(feed, wanted, ctx)),
            cancel: self.cancel.clone(),
        });
        Ok(())
    }

    /// La muestra (MB-07b): un Piper propio, que el siguiente `speak` normal vuelve a cambiar.
    async fn sample_inner(
        &mut self,
        sentences: Vec<String>,
        sample: VoiceSample,
    ) -> Result<(), TtsError> {
        // Segunda barrera: el nombre ya llega validado de `PreviewVoice`, pero nunca es una ruta.
        if !dayana_common::config::is_voice_name(&sample.voice) {
            return Err(TtsError::Helper("la voz de la muestra no es válida".into()));
        }
        self.stop_inner().await;
        self.sample = Some(sample);
        self.speak_inner(sentences).await
    }

    /// El sonido de escucha (MB-18): el WAV se genera al vuelo, suena y se borra (CC-01).
    async fn cue_inner(&mut self, cue: Cue) -> Result<(), TtsError> {
        // Sin Piper vivo la carpeta se abre solo para el sonido y se suelta al acabar (CC-01).
        let opened = self.dir.is_none();
        let res = self.play_cue(cue).await;
        if opened {
            self.dir = None;
        }
        res
    }

    async fn play_cue(&mut self, cue: Cue) -> Result<(), TtsError> {
        let fd = self.folder()?;
        let path = self.cfg.dir.join(CUE_FILE);
        // Antes de escribir: sin `pw-play` no queda nada en la carpeta.
        let cmd = pw_play(
            &self.cfg.play_dirs,
            &self.cfg.runtime_dir,
            &self.cfg.home,
            &path,
        )
        .map_err(|e| TtsError::Helper(format!("pw-play: {e}")))?;
        let (from, to, ms) = match cue {
            Cue::Start => (CUE_LOW_HZ, CUE_HIGH_HZ, 140),
            Cue::End => (CUE_HIGH_HZ, CUE_LOW_HZ, 110),
        };
        let wav = dayana_voice::wav::wav_bytes(&dayana_voice::wav::tone(from, to, ms), 16_000)
            .ok_or_else(|| TtsError::Helper("el sonido no cabe en un WAV".into()))?;
        // Siempre nuevo y 0600: lo que hubiera con ese nombre se borra y `EXCL` no sigue enlaces.
        match unlinkat(&*fd, CUE_FILE, AtFlags::empty()) {
            Ok(()) | Err(Errno::NOENT) => {}
            Err(e) => {
                return Err(TtsError::Folder(format!(
                    "no se pudo preparar el sonido: {e}"
                )));
            }
        }
        let file = openat(
            &*fd,
            CUE_FILE,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )
        .map_err(|e| TtsError::Folder(format!("no se pudo crear el sonido: {e}")))?;
        let _unlink = CueFile(fd);
        std::fs::File::from(file)
            .write_all(&wav)
            .map_err(|e| TtsError::Helper(format!("no se pudo escribir el sonido: {e}")))?;
        let limit = self.cfg.play_timeout.min(CUE_PLAY_TIMEOUT);
        match play(&cmd, &self.cfg.dir, std::future::pending(), limit).await {
            Played::Done | Played::Stopped => Ok(()),
            Played::Failed(why) => Err(TtsError::Helper(why)),
        }
    }

    async fn stop_inner(&mut self) {
        // Renovado antes de esperar (R 2): si este futuro se suelta a medias, el hablante no se
        // queda con un token ya cortado que haría callar a todo `speak` posterior.
        std::mem::replace(&mut self.cancel, CancellationToken::new()).cancel();
        // Se espera con la tanda aún en `self.job` (SF BAJO 3): soltar `stop` a medias no la pierde.
        if let Some(job) = self.job.as_mut() {
            let joined = (&mut job.task).await;
            self.job = None;
            if let Err(e) = joined {
                tracing::error!("voz: la tarea que reproducía cayó: {e}");
            }
        }
        self.kill_piper(None).await;
        // Tras matar a Piper: si este futuro se suelta antes, el siguiente `speak` vuelve a parar.
        self.sample = None;
        // Ningún WAV de la respuesta cortada se queda en la RAM (tmpfs).
        if let Some(fd) = &self.dir {
            empty(fd);
        }
    }
}

impl Drop for PiperSpeaker {
    fn drop(&mut self) {
        // Antes de vaciar (SF MEDIO-BAJO 2): piper muerto ya no escribe WAV nuevos. `pw-play` vive
        // en la tarea; al abortarla, su `Child` cae con `kill_on_drop`. Ese SIGKILL llega cuando el
        // ejecutor suelta la tarea, no aquí, pero `pw-play` no escribe en la carpeta.
        self.cancel.cancel();
        if let Some(piper) = self.piper.as_mut()
            && let Err(e) = piper.child.start_kill()
        {
            tracing::debug!("voz: SIGKILL a piper: {e}");
        }
        if let Some(job) = self.job.take() {
            job.task.abort();
        }
        if let Some(fd) = self.dir.take() {
            let left = empty(&fd);
            if left > 0 {
                tracing::error!("voz: entradas sin borrar en la carpeta de voz: {left}");
            }
        }
    }
}

impl Speaker for PiperSpeaker {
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
        Box::pin(async move {
            self.stop_inner().await;
            if let Some(fd) = self.dir.take() {
                let left = empty(&fd);
                if left > 0 {
                    tracing::error!("voz: entradas sin borrar en la carpeta de voz: {left}");
                }
            }
        })
    }

    fn cue(&mut self, cue: Cue) -> Fut<'_, Result<(), TtsError>> {
        Box::pin(self.cue_inner(cue))
    }
}
