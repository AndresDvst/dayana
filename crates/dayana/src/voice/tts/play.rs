//! Reproducción de cada tanda: `pw-play` por frase, leyendo de Piper los nombres de los WAV.

use std::ffi::OsStr;
use std::future::Future;
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use rustix::fs::{AtFlags, FileType, statat, unlinkat};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::{Child, ChildStdout, Command};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use super::super::capture::RecordCommand;
use super::super::stt::local::{capture_stderr, stderr_text};
use super::config::{PiperConfig, pw_play};
use super::{LINE_TIMEOUT, MAX_LINE, PLAY_STDERR_CAP, SpeakEvent};
use crate::reaper;

pub(super) type Out = BufReader<ChildStdout>;

/// De dónde lee la tanda el stdout de Piper: ya libre, o cuando acabe la anterior.
pub(super) enum Feed {
    Ready(Out),
    After(JoinHandle<Option<Out>>),
}

/// Lo que necesita la tarea que reproduce.
pub(super) struct Ctx {
    pub(super) fd: Arc<OwnedFd>,
    pub(super) cfg: PiperConfig,
    pub(super) events: mpsc::Sender<SpeakEvent>,
    pub(super) cancel: CancellationToken,
}

/// Cómo acabó un `pw-play`.
pub(super) enum Played {
    Done,
    /// No se lanzó, falló o pasó su plazo; el motivo lleva su stderr, saneado y sin la carpeta.
    Failed(String),
    /// Lo cortó `stop`.
    Stopped,
}

/// Lanza `cmd` y espera a que acabe, como mucho `limit` o hasta `stop`. Si no acaba solo, lo mata y
/// lo recoge antes de volver.
pub(super) async fn play(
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
        // shortcut: sin plazo tras SIGKILL, como con piper; ponerlo si un `pw-play` se queda en estado D y cuelga la voz.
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
pub(super) async fn play_all(feed: Feed, wanted: Vec<usize>, ctx: Ctx) -> Option<Out> {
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
    // Solo `Done` si todas las frases pedidas sonaron enteras; sin ninguna, nada sonó (RF-05.4).
    let mut all_played = !wanted.is_empty();
    for i in wanted {
        let Some(stdout) = out.as_mut() else {
            all_played = false;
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
                all_played = false;
                break;
            }
            Ok(Err(e)) => {
                tracing::error!("voz: salida de piper no válida: {e}");
                out = None;
                all_played = false;
                break;
            }
            Err(_) => {
                tracing::error!("voz: piper no respondió en {}s", LINE_TIMEOUT.as_secs());
                out = None;
                all_played = false;
                break;
            }
        };
        let Some(path) = checked(&ctx, &line) else {
            all_played = false;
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
                    // SF A1 y M1: la frase se pierde, la respuesta sigue y acaba en `Failed`.
                    Played::Failed(why) => {
                        tracing::error!("voz: {why}");
                        all_played = false;
                    }
                    Played::Stopped => return None,
                }
            }
            Err(e) => {
                tracing::error!("voz: {e}");
                all_played = false;
            }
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
    // G2 del cierre de F3 (ALTO): una pregunta que no sonó entera nunca da `Done`.
    let end = if all_played {
        SpeakEvent::Done
    } else {
        SpeakEvent::Failed
    };
    send(&ctx, end).await;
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
