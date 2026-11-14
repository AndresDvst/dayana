//! Voz de salida: Piper en modo carpeta y `pw-play` por frase (F3-U05; RF-02.3, RF-08.1, CC-01.3,
//! CC-10.3, ADR-04, R-8, R-24).

use std::ffi::{OsStr, OsString};
use std::fs::DirBuilder;
use std::future::Future;
use std::io::{self, Write};
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use rustix::fs::{AtFlags, FileType, Mode, OFlags, fstat, openat, statat, unlinkat};
use rustix::io::Errno;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use dayana_common::config::VoiceConfig;
use dayana_common::paths::Paths;

use super::capture::{RecordCommand, find_program};
use super::stt::local::{capture_stderr, report, stderr_text};
use crate::policy::blacklist::SYSTEM_PATH;
use crate::reaper::{self, Own};

/// Tope de caracteres de una frase: una más larga se parte.
pub const MAX_SENTENCE_CHARS: usize = 200;
/// Plazo de Piper por frase: carga la voz en ~3,2 s y va a RTF ~0,4 (C13); pasado esto se da por
/// colgado.
const LINE_TIMEOUT: Duration = Duration::from_secs(30);
/// Plazo para escribir las frases en el stdin de Piper (solo se llena si Piper no lee).
const WRITE_TIMEOUT: Duration = Duration::from_secs(2);
/// El pitido dura 150 ms; esto es solo para que un `pw-play` colgado no retenga al demonio.
const BEEP_TIMEOUT: Duration = Duration::from_secs(3);
/// Plazo de `pw-play` por frase en producción (SF A1): una frase de 200 caracteres dura unos 15 s.
pub const PLAY_TIMEOUT: Duration = Duration::from_secs(60);
/// Lo que se registra del stderr de un `pw-play` que falla.
const PLAY_STDERR_CAP: usize = 1024;
/// Tope de una línea de stdout de Piper (una ruta).
const MAX_LINE: u64 = 4096;
const BEEP_FILE: &str = "beep.wav";

/// Lo que el hablante cuenta al demonio.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpeakEvent {
    /// Empieza a sonar la frase `i` (índice en el `Vec` que se pasó a `speak`). Las frases que se
    /// descartan (ruta mala de Piper) no emiten nada.
    SentenceStarted(usize),
    /// Terminaron todas las frases pedidas a `speak`.
    Done,
}

#[derive(Debug, thiserror::Error)]
pub enum TtsError {
    /// La carpeta de trabajo no es segura (modo, dueño, no es una carpeta) o no se puede preparar.
    #[error("carpeta de voz no válida: {0}")]
    Folder(String),
    /// No se pudo lanzar Piper o `pw-play`.
    #[error("no se pudo lanzar la voz: {0}")]
    Helper(String),
}

type Fut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Quien habla. Los eventos llegan por el canal que da el constructor de cada implementación.
pub trait Speaker: Send {
    /// Encola las frases (una por línea para Piper) y vuelve sin esperar a que suenen.
    fn speak(&mut self, sentences: Vec<String>) -> Fut<'_, Result<(), TtsError>>;
    /// Pitido de «te oigo»; vuelve cuando termina de sonar.
    fn beep(&mut self) -> Fut<'_, Result<(), TtsError>>;
    /// Corta lo que suena (SIGKILL a `pw-play` y a Piper) y vacía la carpeta. Al volver no queda
    /// ningún hijo vivo ni zombi y no se emite ningún evento más, ni siquiera `Done`. Los que ya
    /// estaban en el canal siguen ahí: **el que llama lo vacía con `try_recv` justo después de
    /// `stop().await`** (contrato de U07b).
    fn stop(&mut self) -> Fut<'_, ()>;
    /// Mata Piper y vacía la carpeta (CC-01.3).
    fn release(&mut self) -> Fut<'_, ()>;
}

/// Frases de `text`: parte por `.`, `?`, `!`, `…` y saltos de línea; quita `*`, `#`, `` ` `` y lo que
/// marque `is_unsafe_char`; sin frases vacías ni saltos de línea dentro; parte las de más de
/// [`MAX_SENTENCE_CHARS`].
#[must_use]
pub fn sentences(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if is_line_break(c) {
            flush(&mut cur, &mut out);
        } else if matches!(c, '*' | '#' | '`') {
            // Markdown: Piper lo leería en voz alta.
        } else if c.is_whitespace() {
            cur.push(' ');
        } else if !dayana_common::is_unsafe_char(c) {
            cur.push(c);
            // Solo si sigue un espacio o el final: «3.5» o «...» no parten.
            if matches!(c, '.' | '?' | '!' | '…') && chars.peek().is_none_or(|n| n.is_whitespace())
            {
                flush(&mut cur, &mut out);
            }
        }
    }
    flush(&mut cur, &mut out);
    out
}

fn is_line_break(c: char) -> bool {
    matches!(
        c,
        '\n' | '\r' | '\u{0B}' | '\u{0C}' | '\u{85}' | '\u{2028}' | '\u{2029}'
    )
}

/// Cierra la frase en curso: espacios simples, fuera si no tiene letras ni cifras, y partida en
/// trozos de [`MAX_SENTENCE_CHARS`], por un espacio si lo hay.
fn flush(cur: &mut String, out: &mut Vec<String>) {
    let joined = cur.split_whitespace().collect::<Vec<_>>().join(" ");
    cur.clear();
    if !joined.chars().any(char::is_alphanumeric) {
        return;
    }
    let mut rest = joined.as_str();
    while let Some((limit, _)) = rest.char_indices().nth(MAX_SENTENCE_CHARS) {
        let (head, tail) = if rest[limit..].starts_with(' ') {
            (&rest[..limit], &rest[limit + 1..])
        } else if let Some(space) = rest[..limit].rfind(' ') {
            (&rest[..space], &rest[space + 1..])
        } else {
            // Una «palabra» de más del tope: se corta sin perder nada.
            (&rest[..limit], &rest[limit..])
        };
        out.push(head.to_owned());
        rest = tail;
    }
    out.push(rest.to_owned());
}

/// Dónde está todo. En producción sale de [`PiperConfig::system`]; las pruebas ponen scripts falsos.
#[derive(Debug, Clone)]
pub struct PiperConfig {
    /// `data_dir/piper/piper`, ruta fija.
    pub piper: PathBuf,
    /// `models_dir/<voz>.onnx`.
    pub voice: PathBuf,
    /// Carpeta de trabajo (`$XDG_RUNTIME_DIR/dayana/tts`); tiene que ser absoluta.
    pub dir: PathBuf,
    /// Carpetas donde buscar `pw-play` (en producción, `SYSTEM_PATH`).
    pub play_dirs: Vec<PathBuf>,
    pub runtime_dir: OsString,
    pub home: OsString,
    /// Plazo de cada `pw-play` (en producción, [`PLAY_TIMEOUT`]).
    pub play_timeout: Duration,
}

impl PiperConfig {
    /// La de producción: rutas fijas de `paths`, la voz de `[voice]` y el entorno del demonio.
    pub fn system(paths: &Paths, voice: &VoiceConfig) -> Result<PiperConfig, TtsError> {
        PiperConfig::from_vars(paths, voice, |name| std::env::var_os(name))
    }

    /// Como `pw_record_env`: sin `XDG_RUNTIME_DIR` absoluto no hay carpeta, y nunca se cae a `/tmp`.
    fn from_vars(
        paths: &Paths,
        voice: &VoiceConfig,
        var: impl Fn(&str) -> Option<OsString>,
    ) -> Result<PiperConfig, TtsError> {
        let runtime_dir = var("XDG_RUNTIME_DIR")
            .filter(|v| Path::new(v).is_absolute())
            .ok_or_else(|| {
                TtsError::Folder("XDG_RUNTIME_DIR falta, está vacía o no es absoluta".into())
            })?;
        let home = var("HOME")
            .ok_or_else(|| TtsError::Helper("falta HOME en el entorno del demonio".into()))?;
        Ok(PiperConfig {
            piper: paths.data_dir.join("piper").join("piper"),
            voice: paths
                .models_dir
                .join(format!("{}.onnx", voice.piper_voice())),
            dir: Path::new(&runtime_dir).join("dayana").join("tts"),
            play_dirs: SYSTEM_PATH.iter().map(PathBuf::from).collect(),
            runtime_dir,
            home,
            play_timeout: PLAY_TIMEOUT,
        })
    }
}

/// Orden de `pw-play` para `wav`: programa buscado SOLO en `dirs`, argv `[wav]`, entorno solo
/// `XDG_RUNTIME_DIR` y `HOME`. `NotFound` si no está.
pub fn pw_play(
    dirs: &[PathBuf],
    runtime_dir: &std::ffi::OsStr,
    home: &std::ffi::OsStr,
    wav: &Path,
) -> io::Result<RecordCommand> {
    let program = find_program(dirs, "pw-play")?;
    // HOME por lo mismo que en `pw_record` (y con su mismo atajo pendiente de la G3 del PC).
    let env = vec![
        (OsString::from("XDG_RUNTIME_DIR"), runtime_dir.to_owned()),
        (OsString::from("HOME"), home.to_owned()),
    ];
    Ok(RecordCommand {
        program,
        args: vec![wav.as_os_str().to_owned()],
        env,
    })
}

/// Piper vivo. Su stdout va con la tanda que suena (ver [`Job`]).
struct Piper {
    child: Child,
    _own: Own,
    stdin: ChildStdin,
    stderr: JoinHandle<Vec<u8>>,
}

type Out = BufReader<ChildStdout>;

/// Una tanda de `speak` sonando. Devuelve el stdout de Piper para la siguiente, o `None` si Piper
/// murió o se colgó a mitad.
struct Job {
    task: JoinHandle<Option<Out>>,
    /// El token con el que se lanzó: si ya está cortado, la tanda es de un `stop` que se soltó a
    /// medias y no se le encadena nada.
    cancel: CancellationToken,
}

/// De dónde lee la tanda el stdout de Piper: ya libre, o cuando acabe la anterior.
enum Feed {
    Ready(Out),
    After(JoinHandle<Option<Out>>),
}

/// Lo que necesita la tarea que reproduce.
struct Ctx {
    fd: Arc<OwnedFd>,
    cfg: PiperConfig,
    events: mpsc::Sender<SpeakEvent>,
    cancel: CancellationToken,
}

pub struct PiperSpeaker {
    cfg: PiperConfig,
    events: mpsc::Sender<SpeakEvent>,
    /// La carpeta abierta y comprobada; `None` hasta el primer uso y tras `release`.
    dir: Option<Arc<OwnedFd>>,
    beep_ready: bool,
    piper: Option<Piper>,
    job: Option<Job>,
    /// Lo comparten las tandas encadenadas; `stop` lo cancela y pone uno nuevo.
    cancel: CancellationToken,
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
                beep_ready: false,
                piper: None,
                job: None,
                cancel: CancellationToken::new(),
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
        check_piper(&self.cfg.piper).map_err(|e| TtsError::Helper(format!("piper: {e}")))?;
        let mut cmd = Command::new(&self.cfg.piper);
        cmd.current_dir("/")
            .arg("--model")
            .arg(&self.cfg.voice)
            .arg("--output_dir")
            .arg(&self.cfg.dir)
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

    async fn beep_inner(&mut self) -> Result<(), TtsError> {
        let fd = self.folder()?;
        let wav = self.cfg.dir.join(BEEP_FILE);
        let cmd = pw_play(
            &self.cfg.play_dirs,
            &self.cfg.runtime_dir,
            &self.cfg.home,
            &wav,
        )
        .map_err(|e| TtsError::Helper(e.to_string()))?;
        if !self.beep_ready {
            write_beep(&fd).map_err(|e| TtsError::Folder(format!("{BEEP_FILE}: {e}")))?;
            self.beep_ready = true;
        }
        match play(&cmd, &self.cfg.dir, std::future::pending(), BEEP_TIMEOUT).await {
            Played::Done => Ok(()),
            Played::Failed(why) => Err(TtsError::Helper(why)),
            Played::Stopped => Err(TtsError::Helper("pitido cortado".into())),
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
        // Ningún WAV de la respuesta cortada se queda en la RAM (tmpfs).
        if let Some(fd) = &self.dir {
            empty(fd);
        }
        self.beep_ready = false;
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
        Box::pin(self.speak_inner(sentences))
    }

    fn beep(&mut self) -> Fut<'_, Result<(), TtsError>> {
        // shortcut: pitido mientras no hay isla; quitarlo en F4-U11, cuando la isla muestre «escuchando»
        Box::pin(self.beep_inner())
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
            self.beep_ready = false;
        })
    }
}

/// `uid` es el del usuario y el modo no deja escribir al grupo ni a otros.
pub(crate) fn check_owner(uid: u32, mode: u32) -> Result<(), &'static str> {
    if uid != rustix::process::getuid().as_raw() {
        Err("no es del usuario")
    } else if mode & 0o022 != 0 {
        Err("lo pueden escribir el grupo u otros")
    } else {
        Ok(())
    }
}

/// Como [`check_owner`], pero también vale root: los binarios pueden ir en una carpeta de root (P-21).
pub(crate) fn check_owner_or_root(uid: u32, mode: u32) -> Result<(), &'static str> {
    if uid != 0 {
        check_owner(uid, mode)
    } else if mode & 0o022 != 0 {
        Err("lo pueden escribir el grupo u otros")
    } else {
        Ok(())
    }
}

/// SEC M2: piper y su carpeta, del usuario y sin escritura ajena. No prueba su integridad (eso lo
/// hace el instalador con el sha256), solo que nadie más lo ha podido cambiar.
fn check_piper(piper: &Path) -> Result<(), String> {
    let folder = piper.parent().ok_or("sin carpeta")?;
    for (what, path) in [("el programa", piper), ("su carpeta", folder)] {
        let st = rustix::fs::stat(path).map_err(|e| format!("{what}: {e}"))?;
        check_owner(st.st_uid, st.st_mode).map_err(|e| format!("{what} {e}"))?;
    }
    Ok(())
}

/// Crea la carpeta si falta (0700) y la abre sin seguir enlaces; `fstat` sobre el descriptor
/// comprueba que es una carpeta del usuario con modo 0700. Si no, no se toca. Los mensajes no
/// llevan la ruta.
fn open_folder(dir: &Path) -> Result<OwnedFd, String> {
    if !dir.is_absolute() {
        return Err("la ruta no es absoluta".into());
    }
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(|e| format!("no se pudo crear: {e}"))?;
    let fd = rustix::fs::open(
        dir,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|e| format!("no se pudo abrir (¿es un enlace?): {e}"))?;
    let st = fstat(&fd).map_err(|e| format!("no se pudo leer: {e}"))?;
    if st.st_uid != rustix::process::getuid().as_raw() {
        return Err("no es del usuario".into());
    }
    let mode = st.st_mode & 0o7777;
    if mode != 0o700 {
        return Err(format!("modo {mode:o}, debe ser 700"));
    }
    Ok(fd)
}

/// Borra lo que haya en la carpeta, sin borrarla, y devuelve cuántas entradas no pudo quitar (una
/// carpeta ilegible cuenta como 1). Cada fallo se avisa.
fn empty(fd: &OwnedFd) -> usize {
    let mut dir = match rustix::fs::Dir::read_from(fd) {
        Ok(dir) => dir,
        Err(e) => {
            tracing::warn!("voz: no se pudo leer la carpeta de voz para vaciarla: {e}");
            return 1;
        }
    };
    let mut left = 0;
    while let Some(entry) = dir.read() {
        let entry = match entry {
            Ok(entry) => entry,
            Err(e) => {
                tracing::warn!("voz: no se pudo leer la carpeta de voz para vaciarla: {e}");
                return left + 1;
            }
        };
        let name = entry.file_name();
        if matches!(name.to_bytes(), b"." | b"..") {
            continue;
        }
        // `unlinkat` no sigue enlaces: borra el enlace, nunca su destino.
        // shortcut: una subcarpeta solo se quita si está vacía (Piper no las crea); hacerlo recursivo si aparecen.
        let removed = match unlinkat(fd, name, AtFlags::empty()) {
            Err(Errno::ISDIR) => unlinkat(fd, name, AtFlags::REMOVEDIR),
            r => r,
        };
        if let Err(e) = removed {
            tracing::warn!("voz: no se pudo vaciar una entrada de la carpeta de voz: {e}");
            left += 1;
        }
    }
    left
}

fn write_beep(fd: &OwnedFd) -> io::Result<()> {
    let bytes =
        dayana_voice::wav::wav_bytes(&dayana_voice::wav::beep(), dayana_voice::wav::BEEP_RATE)
            .ok_or_else(|| io::Error::other("el pitido no cabe en un WAV"))?;
    let file = openat(
        fd,
        BEEP_FILE,
        OFlags::WRONLY | OFlags::CREATE | OFlags::TRUNC | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_raw_mode(0o600),
    )?;
    std::fs::File::from(file).write_all(&bytes)
}

/// Cómo acabó un `pw-play`.
enum Played {
    Done,
    /// No se lanzó, falló o pasó su plazo; el motivo lleva su stderr, saneado y sin la carpeta.
    Failed(String),
    /// Lo cortó `stop`.
    Stopped,
}

/// Lanza `cmd` y espera a que acabe, como mucho `limit` o hasta `stop`. Si no acaba solo, lo mata y
/// lo recoge antes de volver.
async fn play(
    cmd: &RecordCommand,
    dir: &Path,
    stop: impl Future<Output = ()>,
    limit: Duration,
) -> Played {
    let mut c = Command::new(&cmd.program);
    c.args(&cmd.args)
        .env_clear()
        .envs(cmd.env.iter().map(|(k, v)| (k, v)))
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[allow(clippy::disallowed_methods)]
    let (mut child, own) = match reaper::spawn_own(|| c.spawn(), Child::id) {
        Ok(spawned) => spawned,
        Err(e) => return Played::Failed(format!("no se pudo lanzar pw-play: {e}")),
    };
    let stderr = child.stderr.take().map(|s| tokio::spawn(capture_stderr(s)));
    let waited = tokio::select! {
        biased;
        () = stop => None,
        waited = tokio::time::timeout(limit, child.wait()) => Some(waited),
    };
    let (exited, played) = match waited {
        Some(Ok(Ok(status))) if status.success() => (true, Played::Done),
        Some(Ok(Ok(status))) => (
            true,
            Played::Failed(format!("pw-play terminó con {status}")),
        ),
        Some(Ok(Err(e))) => (
            false,
            Played::Failed(format!("no se pudo esperar a pw-play: {e}")),
        ),
        Some(Err(_)) => (
            false,
            Played::Failed(format!("pw-play no terminó en {limit:?}")),
        ),
        None => (false, Played::Stopped),
    };
    if !exited {
        if let Err(e) = child.start_kill() {
            tracing::debug!("voz: SIGKILL a pw-play: {e}");
        }
        // shortcut: sin plazo tras SIGKILL, como con piper.
        if let Err(e) = child.wait().await {
            tracing::warn!("voz: no se pudo recoger pw-play: {e}");
        }
    }
    drop(own);
    match (played, stderr) {
        (Played::Failed(why), Some(stderr)) => {
            // Ni rutas en el registro: la del WAV va dentro de la carpeta.
            let text = stderr_text(stderr, PLAY_STDERR_CAP)
                .await
                .replace(&*dir.to_string_lossy(), "<carpeta>");
            Played::Failed(format!("{why}; stderr: {text}"))
        }
        (played, Some(stderr)) => {
            stderr.abort();
            played
        }
        (played, None) => played,
    }
}

/// Envía `event` salvo que se haya cortado; `false` si se cortó.
async fn send(ctx: &Ctx, event: SpeakEvent) -> bool {
    tokio::select! {
        biased;
        () = ctx.cancel.cancelled() => false,
        sent = ctx.events.send(event) => {
            if sent.is_err() {
                tracing::debug!("voz: nadie escucha los eventos del hablante");
            }
            true
        }
    }
}

/// La tanda: por cada frase de `wanted`, la ruta que da Piper, comprobada, a `pw-play` y borrada.
async fn play_all(feed: Feed, wanted: Vec<usize>, ctx: Ctx) -> Option<Out> {
    let mut out = match feed {
        Feed::Ready(out) => Some(out),
        // La anterior acaba sola (o con el corte, que también llega a ella).
        Feed::After(task) => match task.await {
            Ok(out) => out,
            Err(e) => {
                tracing::error!("voz: la tarea que reproducía cayó: {e}");
                None
            }
        },
    };
    if ctx.cancel.is_cancelled() {
        return None;
    }
    if out.is_none() && !wanted.is_empty() {
        tracing::error!("voz: piper ya no estaba en marcha al empezar la respuesta");
    }
    for i in wanted {
        let Some(stdout) = out.as_mut() else {
            break;
        };
        let line = tokio::select! {
            biased;
            () = ctx.cancel.cancelled() => return None,
            line = tokio::time::timeout(LINE_TIMEOUT, read_line(stdout)) => line,
        };
        let line = match line {
            Ok(Ok(Some(line))) => line,
            Ok(Ok(None)) => {
                tracing::error!("voz: piper terminó a mitad de la respuesta");
                out = None;
                break;
            }
            Ok(Err(e)) => {
                tracing::error!("voz: salida de piper no válida: {e}");
                out = None;
                break;
            }
            Err(_) => {
                tracing::error!("voz: piper no respondió en {}s", LINE_TIMEOUT.as_secs());
                out = None;
                break;
            }
        };
        let Some(path) = checked(&ctx, &line) else {
            continue;
        };
        if !send(&ctx, SpeakEvent::SentenceStarted(i)).await {
            return None;
        }
        match pw_play(
            &ctx.cfg.play_dirs,
            &ctx.cfg.runtime_dir,
            &ctx.cfg.home,
            &path,
        ) {
            Ok(cmd) => {
                let stop = ctx.cancel.cancelled();
                match play(&cmd, &ctx.cfg.dir, stop, ctx.cfg.play_timeout).await {
                    Played::Done => {}
                    // SF A1 y M1: la frase se pierde, la respuesta sigue.
                    Played::Failed(why) => tracing::error!("voz: {why}"),
                    Played::Stopped => return None,
                }
            }
            Err(e) => tracing::error!("voz: {e}"),
        }
        if let Some(name) = path.file_name()
            && let Err(e) = unlinkat(&*ctx.fd, name, AtFlags::empty())
        {
            tracing::warn!("voz: no se pudo borrar un WAV de la carpeta de voz: {e}");
        }
    }
    if ctx.cancel.is_cancelled() {
        return None;
    }
    // Sin evento de fallo: con Piper roto la tanda también acaba en `Done` (decisión del RED).
    send(&ctx, SpeakEvent::Done).await;
    out
}

/// Una línea de stdout de Piper, sin el `\n`. `None` en el EOF; `Err` si pasa de [`MAX_LINE`] o
/// llega cortada.
async fn read_line(stdout: &mut Out) -> io::Result<Option<Vec<u8>>> {
    let mut line = Vec::new();
    if (&mut *stdout)
        .take(MAX_LINE)
        .read_until(b'\n', &mut line)
        .await?
        == 0
    {
        return Ok(None);
    }
    if line.pop() != Some(b'\n') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "línea sin fin o demasiado larga",
        ));
    }
    Ok(Some(line))
}

/// La ruta que dio Piper si es `<carpeta>/<nombre>` y, mirado en la carpeta abierta sin seguir
/// enlaces, un archivo normal. Si no, un `warn!` (sin la ruta: la escribe un hijo) y `None`.
fn checked(ctx: &Ctx, line: &[u8]) -> Option<PathBuf> {
    let path = Path::new(OsStr::from_bytes(line));
    let reason = match path.file_name() {
        _ if !path.is_absolute() => Some("no es absoluta"),
        None => Some("sin nombre de archivo"),
        Some(name) if ctx.cfg.dir.join(name) != path => Some("fuera de la carpeta"),
        Some(name) if name == BEEP_FILE => Some("es el pitido"),
        Some(name) => match statat(&*ctx.fd, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(st) if FileType::from_raw_mode(st.st_mode) == FileType::RegularFile => None,
            Ok(_) => Some("no es un archivo normal"),
            Err(_) => Some("no existe"),
        },
    };
    match reason {
        None => Some(path.to_path_buf()),
        Some(reason) => {
            tracing::warn!("voz: piper dio una ruta no válida ({reason}); se salta la frase");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths() -> Paths {
        let p = PathBuf::from;
        Paths {
            config_dir: p("/c"),
            data_dir: p("/d"),
            config_file: p("/c/config.toml"),
            secrets_file: p("/c/secrets.toml"),
            db_file: p("/d/db"),
            models_dir: p("/d/models"),
        }
    }

    fn vars<'a>(list: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<OsString> + 'a {
        move |name| {
            list.iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| OsString::from(v))
        }
    }

    #[test]
    fn la_config_de_produccion_sale_de_las_rutas_fijas_y_de_xdg_runtime_dir() {
        let cfg = PiperConfig::from_vars(
            &paths(),
            &VoiceConfig::default(),
            vars(&[("XDG_RUNTIME_DIR", "/run/user/7"), ("HOME", "/home/u")]),
        )
        .expect("config");
        assert_eq!(cfg.piper, Path::new("/d/piper/piper"));
        assert_eq!(cfg.voice, Path::new("/d/models/es_MX-claude-high.onnx"));
        assert_eq!(cfg.dir, Path::new("/run/user/7/dayana/tts"));
        assert_eq!(
            cfg.play_dirs,
            SYSTEM_PATH.iter().map(PathBuf::from).collect::<Vec<_>>()
        );
        assert_eq!(
            (cfg.runtime_dir.as_os_str(), cfg.home.as_os_str()),
            (OsStr::new("/run/user/7"), OsStr::new("/home/u"))
        );
        assert_eq!(cfg.play_timeout, PLAY_TIMEOUT);
        assert_eq!(PLAY_TIMEOUT, Duration::from_secs(60));
    }

    #[test]
    fn sin_xdg_runtime_dir_absoluto_no_hay_config_ni_alternativa_en_tmp() {
        for rt in [None, Some(""), Some("run/user/7"), Some("./x")] {
            let mut list = vec![("HOME", "/home/u")];
            if let Some(rt) = rt {
                list.push(("XDG_RUNTIME_DIR", rt));
            }
            let r = PiperConfig::from_vars(&paths(), &VoiceConfig::default(), vars(&list));
            assert!(matches!(r, Err(TtsError::Folder(_))), "{rt:?}: {r:?}");
        }
        let r = PiperConfig::from_vars(
            &paths(),
            &VoiceConfig::default(),
            vars(&[("XDG_RUNTIME_DIR", "/run/user/7")]),
        );
        assert!(matches!(r, Err(TtsError::Helper(_))), "sin HOME: {r:?}");
    }

    /// PT MEDIO M9: el ayudante puede ser de root (P-21), pero nunca escribible por el grupo u otros.
    #[test]
    fn check_owner_or_root_acepta_el_usuario_o_root_sin_escritura_ajena() {
        let me = rustix::process::getuid().as_raw();
        assert_eq!(check_owner_or_root(me, 0o100755), Ok(()), "uid propio");
        assert_eq!(check_owner_or_root(0, 0o100755), Ok(()), "root con 755");
        assert_eq!(check_owner_or_root(0, 0o040755), Ok(()), "carpeta de root");
        // Ni el propio ni root: un uid ajeno distinto de 0.
        let other = (1..).find(|u| *u != me).unwrap_or(1);
        assert!(check_owner_or_root(other, 0o100755).is_err(), "uid ajeno");
        for mode in [0o100775, 0o100757, 0o100777, 0o040770, 0o100722] {
            assert!(check_owner_or_root(0, mode).is_err(), "root, modo {mode:o}");
            assert!(
                check_owner_or_root(me, mode).is_err(),
                "propio, modo {mode:o}"
            );
        }
    }

    #[test]
    fn check_owner_exige_el_usuario_y_nada_de_escritura_ajena() {
        let me = rustix::process::getuid().as_raw();
        assert_eq!(check_owner(me, 0o100755), Ok(()));
        assert_eq!(check_owner(me, 0o040700), Ok(()));
        assert_eq!(check_owner(me, 0o100555), Ok(()));
        assert!(
            check_owner(me.wrapping_add(1), 0o100755).is_err(),
            "uid ajeno"
        );
        if me != 0 {
            assert!(check_owner(0, 0o100755).is_err(), "de root");
        }
        for mode in [0o100775, 0o100757, 0o100777, 0o040770, 0o100722] {
            assert!(check_owner(me, mode).is_err(), "modo {mode:o}");
        }
    }

    #[test]
    fn open_folder_exige_una_ruta_absoluta_y_no_crea_nada_si_no_lo_es() {
        let top = Path::new("dayana-u05-relativa-no-crear");
        let failed = open_folder(&top.join("tts")).is_err();
        let created = top.exists();
        if created {
            std::fs::remove_dir_all(top).expect("limpiar");
        }
        assert!(failed && !created, "falló: {failed}, creó: {created}");
    }
}
