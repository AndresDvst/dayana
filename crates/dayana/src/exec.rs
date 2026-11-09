//! Ejecutor de comandos (RF-07.1, F2.4): `CommandRunner` lanza procesos con contención y
//! `Executor::run` consume una `Authorized` y devuelve el resultado para el modelo y el registro.
//!
//! `run` toma la `Authorized` por valor: usarla después no compila.
//!
//! ```compile_fail,E0382
//! use dayana::exec::{CommandRunner, Executor};
//! use dayana::policy::Authorized;
//! use tokio_util::sync::CancellationToken;
//! async fn twice<R: CommandRunner>(ex: &Executor<R>, a: Authorized, c: &CancellationToken) {
//!     let _first = ex.run(a, c).await;
//!     let _again = a.risk();
//! }
//! ```
//!
//! Control positivo, con las mismas rutas `use`: sin el segundo uso, esto sí compila.
//!
//! ```
//! use dayana::exec::{CommandRunner, Executor};
//! use dayana::policy::Authorized;
//! use tokio_util::sync::CancellationToken;
//! async fn once<R: CommandRunner>(ex: &Executor<R>, a: Authorized, c: &CancellationToken) {
//!     let _first = ex.run(a, c).await;
//! }
//! let _ = once::<dayana::exec::RealRunner>;
//! ```

use crate::policy::Authorized;
use crate::tools::Action;
use dayana_common::db::Outcome;
use rustix::io::Errno;
use rustix::process::{Pid, Signal, kill_process_group};
use std::future::Future;
use std::io;
use std::os::unix::process::ExitStatusExt;
use std::path::PathBuf;
use std::process::{ExitStatus, Stdio};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::{Child, Command};
use tokio_util::sync::CancellationToken;

/// Bytes que se guardan de cada canal (stdout y stderr).
const CAP: u64 = 8192;
/// Margen entre SIGTERM y SIGKILL.
const GRACE: Duration = Duration::from_secs(2);
/// Margen para cerrar las tuberías una vez recogido el líder y muerto su grupo.
const PIPE_GRACE: Duration = Duration::from_secs(1);

/// Cómo se recoge un proceso.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CmdMode {
    /// Se captura la salida (hasta 8 KB por canal) y al terminar se mata el grupo.
    Capture,
    /// Salida descartada y sin `killpg` si termina bien (`systemd-run`, `wl-copy`; R-20).
    Detached,
}

/// Qué lanzar: el argv literal, sin shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CmdSpec {
    pub argv: Vec<String>,
    pub timeout: Duration,
    pub mode: CmdMode,
}

/// Resultado de un proceso. Para saber qué pasó, el llamador mira los campos en este orden y se
/// queda con el primero que diga algo: `launch_error` > `cancelled` > `timed_out` > `signal` >
/// `exit_code`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CmdOutput {
    pub stdout: Vec<u8>,
    /// Lo que escribió el proceso y, al final, los avisos de Dayana (líneas `dayana: …`).
    pub stderr: Vec<u8>,
    /// Bytes leídos y tirados por pasar de 8 KB, sumando stdout y stderr.
    pub discarded_bytes: usize,
    /// Por qué no llegó a lanzarse: argv vacío, `spawn` fallido o sin PID.
    pub launch_error: Option<String>,
    /// Señal que mató al líder del grupo.
    pub signal: Option<i32>,
    /// `None` si lo mató una señal o no llegó a lanzarse.
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub cancelled: bool,
}

/// Lanza comandos. Es un trait para poder sustituirlo por un doble de prueba que registra el argv.
/// Solo lo llama `Executor` (y los manejadores de `tools::*` a través de él); no es una frontera
/// de seguridad: lo es `Authorized`.
pub trait CommandRunner: Send + Sync {
    fn run(
        &self,
        spec: CmdSpec,
        cancel: &CancellationToken,
    ) -> impl Future<Output = CmdOutput> + Send;
}

/// Ejecutor real: grupo de procesos propio, stdin cerrado, sin variables de Dayana ni de secretos.
/// Solo lo llama `Executor` (y los manejadores de `tools::*` a través de él); no es una frontera
/// de seguridad: lo es `Authorized`.
#[derive(Debug, Clone)]
pub struct RealRunner {
    workdir: PathBuf,
}

impl RealRunner {
    /// `workdir` es el directorio de trabajo de los hijos (la carpeta personal en producción).
    pub fn new(workdir: PathBuf) -> RealRunner {
        RealRunner { workdir }
    }
}

impl CommandRunner for RealRunner {
    async fn run(&self, spec: CmdSpec, cancel: &CancellationToken) -> CmdOutput {
        let mut out = CmdOutput {
            stdout: Vec::new(),
            stderr: Vec::new(),
            discarded_bytes: 0,
            launch_error: None,
            signal: None,
            exit_code: None,
            timed_out: false,
            cancelled: false,
        };
        // Un turno ya cancelado no lanza nada: el comando podría tener efectos.
        if cancel.is_cancelled() {
            out.cancelled = true;
            return out;
        }
        let Some((program, args)) = spec.argv.split_first() else {
            out.launch_error = Some("argv vacío, no se lanzó nada".to_owned());
            return out;
        };
        let pipe = || match spec.mode {
            CmdMode::Capture => Stdio::piped(),
            CmdMode::Detached => Stdio::null(),
        };
        let mut cmd = Command::new(program);
        cmd.args(args)
            .current_dir(&self.workdir)
            .stdin(Stdio::null())
            .stdout(pipe())
            .stderr(pipe())
            .process_group(0)
            .kill_on_drop(true);
        for (key, _) in std::env::vars_os() {
            if is_withheld(&key.to_string_lossy()) {
                cmd.env_remove(key);
            }
        }
        let mut child = match cmd.spawn() {
            Ok(child) => child,
            Err(e) => {
                out.launch_error = Some(format!("no se pudo lanzar `{program}`: {e}"));
                return out;
            }
        };
        // Con `process_group(0)` el PID del hijo es el id de su grupo. Justo tras `spawn` siempre
        // existe; si no, sin grupo no hay contención y se aborta (`kill_on_drop` mata al hijo).
        // El `.ok()` no oculta nada: un id que no cabe en `i32` no es un PID y acaba en ese `else`.
        let Some(pgid) = child
            .id()
            .and_then(|id| i32::try_from(id).ok())
            .and_then(Pid::from_raw)
        else {
            out.launch_error = Some("no se pudo obtener el PID del proceso".to_owned());
            return out;
        };
        // Declarada después de `child`: al soltarse el futuro, el grupo cae antes que el hijo.
        let mut guard = GroupGuard(Some(pgid));
        let (child_out, child_err) = (child.stdout.take(), child.stderr.take());
        let (mut kept_out, mut kept_err) = (Vec::new(), Vec::new());
        let (mut lost_out, mut lost_err) = (0, 0);
        let ((status, killed), drained) = {
            let drains = async {
                tokio::join!(
                    drain(child_out, &mut kept_out, &mut lost_out),
                    drain(child_err, &mut kept_err, &mut lost_err),
                )
            };
            let supervised = supervise(&mut child, pgid, &spec, cancel, &mut out);
            tokio::pin!(drains, supervised);
            // Muerto el grupo, solo un proceso que salió de él (`setsid`, ADR-16: sin subreaper no
            // se le puede matar) mantiene abiertas las tuberías: se le da `PIPE_GRACE` y se sueltan.
            tokio::select! {
                sv = &mut supervised => (sv, tokio::time::timeout(PIPE_GRACE, drains).await),
                d = &mut drains => (supervised.await, Ok(d)),
            }
        };
        // `supervise` ya decidió qué matar.
        guard.0 = None;
        out.stdout = kept_out;
        out.stderr = kept_err;
        out.discarded_bytes = lost_out.saturating_add(lost_err);
        match drained {
            Ok((read_out, read_err)) => {
                for (channel, read) in [("stdout", read_out), ("stderr", read_err)] {
                    if let Err(e) = read {
                        note(&mut out.stderr, format!("error al leer {channel}: {e}"));
                    }
                }
            }
            Err(_elapsed) => note(
                &mut out.stderr,
                "las tuberías siguen abiertas por un proceso fuera del grupo (no se pudo matar)",
            ),
        }
        if let Err(e) = killed {
            let pgid = pgid.as_raw_pid();
            note(
                &mut out.stderr,
                format!("no se pudo matar el grupo {pgid}: {e}"),
            );
        }
        match status {
            Ok(s) => {
                out.exit_code = s.code();
                out.signal = s.signal();
            }
            Err(e) => note(&mut out.stderr, format!("error al esperar al proceso: {e}")),
        }
        out
    }
}

/// Variables que el hijo no hereda: las de Dayana y las que por su nombre parecen un secreto.
/// `CREDENTIAL` cubre `GOOGLE_APPLICATION_CREDENTIALS`; `SSH_AUTH_SOCK` se queda (git por SSH).
// shortcut: lista de nombres a quitar, no lista blanca; pasar a lista blanca si aparece una fuga.
fn is_withheld(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    name.starts_with("DAYANA_")
        || name.ends_with("_KEY")
        || [
            "TOKEN",
            "SECRET",
            "PASSWORD",
            "PASSWD",
            "API_KEY",
            "CREDENTIAL",
        ]
        .iter()
        .any(|word| name.contains(word))
}

/// Espera al líder con plazo y cancelación, y mata lo que quede del grupo. Devuelve también el
/// primer fallo de `killpg`.
/// El `killpg` tras recoger al líder no alcanza a otro grupo: Linux no reutiliza el id mientras
/// quede un miembro, y uno ya vacío solo se reasigna tras dar la vuelta a `pid_max`.
async fn supervise(
    child: &mut Child,
    pgid: Pid,
    spec: &CmdSpec,
    cancel: &CancellationToken,
    out: &mut CmdOutput,
) -> (io::Result<ExitStatus>, Result<(), Errno>) {
    tokio::select! {
        status = child.wait() => {
            // R-20: en `Detached`, un final limpio deja vivo lo que lanzó (`wl-copy` sirviendo).
            let keep = spec.mode == CmdMode::Detached && matches!(&status, Ok(s) if s.success());
            // Nietos que siguen vivos, quizá con las tuberías abiertas: sin esto no hay EOF.
            let killed = if keep { Ok(()) } else { signal_group(pgid, Signal::KILL) };
            return (status, killed);
        }
        () = tokio::time::sleep(spec.timeout) => out.timed_out = true,
        () = cancel.cancelled() => out.cancelled = true,
    }
    let termed = signal_group(pgid, Signal::TERM);
    let early = tokio::time::timeout(GRACE, child.wait()).await;
    let killed = termed.and(signal_group(pgid, Signal::KILL));
    let status = match early {
        Ok(status) => status,
        // shortcut: sin plazo tras SIGKILL; un líder en estado D (E/S colgada en el núcleo) retiene
        // el turno hasta que salga de ahí. Ponerle plazo si se ve un turno colgado así.
        Err(_elapsed) => child.wait().await,
    };
    (status, killed)
}

/// Guarda hasta `CAP` bytes y lee el resto sin guardarlo, para que el hijo no se bloquee con la
/// tubería llena. Los bytes tirados se suman en `discarded` según se leen: si las tuberías se
/// sueltan antes del EOF, la cuenta sigue siendo exacta hasta ese momento.
// shortcut: lo que sobra se lee a toda velocidad, así que un `yes` gasta CPU hasta el plazo; dejar
// de leer y matar el grupo pasado cierto volumen si se ve en la práctica.
async fn drain<R: AsyncRead + Unpin>(
    pipe: Option<R>,
    kept: &mut Vec<u8>,
    discarded: &mut usize,
) -> io::Result<()> {
    let Some(mut pipe) = pipe else {
        return Ok(());
    };
    (&mut pipe).take(CAP).read_to_end(kept).await?;
    let mut buf = [0; 4096];
    loop {
        match pipe.read(&mut buf).await? {
            0 => return Ok(()),
            n => *discarded = discarded.saturating_add(n),
        }
    }
}

/// Mata el grupo con SIGKILL si el futuro se suelta a medias: `kill_on_drop` solo alcanza al líder.
struct GroupGuard(Option<Pid>);

impl Drop for GroupGuard {
    fn drop(&mut self) {
        if let Some(pgid) = self.0
            && let Err(e) = signal_group(pgid, Signal::KILL)
        {
            // En un `Drop` no hay resultado donde anotarlo: queda en el registro.
            tracing::warn!(
                pgid = pgid.as_raw_pid(),
                "killpg falló al soltar el ejecutor: {e}"
            );
        }
    }
}

/// `Err` si `killpg` falla; ESRCH (el grupo ya no existe) no es un fallo.
fn signal_group(pgid: Pid, sig: Signal) -> Result<(), Errno> {
    match kill_process_group(pgid, sig) {
        Ok(()) | Err(Errno::SRCH) => Ok(()),
        Err(e) => Err(e),
    }
}

/// Registra un fallo en el log y lo añade al final de stderr, en su propia línea.
fn note(stderr: &mut Vec<u8>, msg: impl std::fmt::Display) {
    tracing::warn!("ejecutor: {msg}");
    if !stderr.is_empty() && !stderr.ends_with(b"\n") {
        stderr.push(b'\n');
    }
    stderr.extend_from_slice(format!("dayana: {msg}\n").as_bytes());
}

/// Lo que se le devuelve al modelo y se guarda en `actions`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolOutput {
    pub content: String,
    pub outcome: Outcome,
    pub exit_code: Option<i32>,
}

impl ToolOutput {
    /// Al modelo se le marca como error todo lo que no acabó bien.
    pub fn is_error(&self) -> bool {
        self.outcome != Outcome::Ok
    }
}

/// Despacha una acción autorizada a su manejador.
#[derive(Debug)]
pub struct Executor<R: CommandRunner> {
    #[expect(dead_code, reason = "lo usará el primer manejador (F2-U06)")]
    runner: R,
}

impl<R: CommandRunner> Executor<R> {
    pub fn new(runner: R) -> Executor<R> {
        Executor { runner }
    }

    /// Consume la autorización: una `Authorized` se usa una sola vez.
    pub async fn run(&self, a: Authorized, _cancel: &CancellationToken) -> ToolOutput {
        // Sin `_ =>`: una variante nueva de `Action` no compila hasta tener su brazo.
        // shortcut: los subenums van con `(_)` porque aún no hay manejadores; desglosar cada uno
        // sin comodín cuando llegue el primero de su grupo (F2-U06+).
        match a.action() {
            Action::Command(_)
            | Action::Fs(_)
            | Action::Desktop(_)
            | Action::System(_)
            | Action::ClaudeCode(_)
            | Action::Notes(_)
            | Action::Calendar(_) => ToolOutput {
                content: "todavía no disponible".to_owned(),
                outcome: Outcome::NotExecuted,
                exit_code: None,
            },
        }
    }
}
