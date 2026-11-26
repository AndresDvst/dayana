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

use crate::agent::Part;
use crate::alerts::AlertStore;
use crate::barrier;
use crate::calendar::{Calendar, format_events};
use crate::dbus::{CLOSE_NO_ISLAND, CloseSlot};
use crate::drive::Drive;
use crate::gmail::{Gmail, UNKNOWN_SENT};
use crate::google::GoogleError;
use crate::policy::Authorized;
use crate::policy::risk::{KILL_WINDOW, POWER_REPEAT, Recent};
use crate::reaper::{self, Own};
use crate::tools::command::SudoRequest;
use crate::tools::fs::PrepareError;
use crate::tools::{
    Action, CalendarAction, DesktopAction, FsAction, GmailAction, SystemAction, claude_code,
    command, desktop, fs, media, net, process, system,
};
use dayana_common::db::Outcome;
use dayana_common::localtime;
use rustix::io::Errno;
use rustix::process::{Pid, Signal, kill_process_group};
use std::collections::VecDeque;
use std::future::Future;
use std::io;
use std::os::unix::process::ExitStatusExt;
use std::path::PathBuf;
use std::pin::Pin;
use std::process::{ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::task::Poll;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::{Child, ChildStderr, Command};
use tokio_util::sync::CancellationToken;

/// Bytes que se guardan de cada canal (stdout y stderr).
const CAP: usize = 8192;
/// Tope de `CaptureUpTo` (M5 de la G2): 4 MiB, el mayor que se pide (`pw-dump`, §0.2 punto 2). Es
/// el mismo que ya limita el cuerpo de una respuesta de proveedor.
const CAP_UP_TO_MAX: usize = crate::providers::http::MAX_OK_BODY;
/// Margen entre SIGTERM y SIGKILL.
const GRACE: Duration = Duration::from_secs(2);
/// Margen para cerrar las tuberías una vez recogido el líder y muerto su grupo.
const PIPE_GRACE: Duration = Duration::from_secs(1);
/// Cuánto se espera al líder tras SIGKILL. Si no sale (estado D, o un hijo root que la señal no
/// alcanza), el turno vuelve sin él: el *subreaper* lo recoge cuando termine.
const KILL_GRACE: Duration = Duration::from_secs(3);
/// Bytes descartados por canal a partir de los que se mata el grupo (un `yes`, un `cat` de un
/// disco), solo en lo no aprobado: uno aprobado puede estar modificando algo y no se corta a medias
/// (`CmdMode::Approved`). El modelo solo ve el tope del canal; leer más solo gasta CPU. Con 64 MiB,
/// hasta a 10 MB/s (un equipo muy cargado; lo normal son cientos de MB/s) se corta en unos 7 s.
const MAX_DISCARD: usize = 64 << 20;
/// Lo que se anota si no se pudo parar el comando y se deja de esperarlo.
const LEFT_RUNNING: &str = "el comando sigue en segundo plano: no se pudo parar (probablemente de \
     administrador); el sistema lo recogerá al terminar";
/// Lo que se anota si se paró el comando por volumen de salida.
const FLOODED: &str = "salida demasiado grande: se paró el comando";
/// Lo que se anota si hubo que pararlo por volumen de salida y no se pudo (va con `LEFT_RUNNING`).
const FLOODED_UNSTOPPABLE: &str = "salida demasiado grande y no se pudo parar el comando";

/// Cómo se recoge un proceso.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CmdMode {
    /// Se captura la salida (hasta 8 KB por canal) y al terminar se mata el grupo.
    Capture,
    /// Como `Capture`; el volumen de salida no lo para, lo paran su plazo o la cancelación (lo
    /// aprobado: `sudo` y bash).
    Approved,
    /// Como `Capture`, con este tope de bytes por canal (`gh` / `glab`, 64 KiB; §0.2, punto 2), y
    /// como mucho 4 MiB.
    CaptureUpTo(usize),
    /// Salida descartada y sin `killpg` si termina bien (`systemd-run`, `wl-copy`; R-20).
    Detached,
}

/// Entorno del hijo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CmdEnv {
    /// Se vacía y se ponen solo estas variables (`run_command`, F2.4).
    Clean(Vec<(String, String)>),
}

/// Una etapa de una tubería: su argv y el `arg0` con que se lanza (el nombre escrito por el usuario).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stage {
    pub argv: Vec<String>,
    pub arg0: Option<String>,
}

/// Qué lanzar: el argv literal, sin shell.
// Oculta, como `CommandRunner` y `RealRunner` (G2 de F2, TD M3): no es API para lanzar procesos.
// Fuera de `exec` y `tools::*`, todo se lanza con `Executor::run` y una `Authorized`; solo el
// binario (que crea el `RealRunner`), las pruebas del ejecutor y de `reaper`, y los argv fijos que no
// llevan texto del modelo (los pipelines de `alerts` y `gh`/`glab auth status` de `AccountStatus`,
// MB-10b) las usan.
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CmdSpec {
    pub argv: Vec<String>,
    /// `argv[0]` es la ruta a ejecutar; `arg0` es lo que el programa ve como su nombre.
    pub arg0: Option<String>,
    /// Etapas siguientes de una tubería: van en el mismo grupo, con la salida de cada una en la
    /// entrada de la siguiente. Vacío si no hay tubería.
    pub pipe: Vec<Stage>,
    pub env: CmdEnv,
    /// Carpeta de trabajo del hijo: la `home` del `PolicyEnv` con que se clasificó (G2 de U06b).
    pub workdir: PathBuf,
    pub timeout: Duration,
    pub mode: CmdMode,
    /// Rutas que el hijo no puede escribir (Landlock, ADR-43b). Vacío: sin barrera, solo para lo
    /// que no es `run_command` (su `protected` nunca da vacío, y lo comprueban sus pruebas). Si no
    /// está vacío y la barrera no se aplica entera, no se lanza nada.
    pub read_only: Vec<PathBuf>,
}

/// Lo que se anota si no se pudo aplicar la barrera de `read_only` (ADR-43b): la categoría, sin
/// rutas. `partial`: ya se habían lanzado etapas anteriores de la tubería, que se paran.
fn barrier_failed(category: &str, partial: bool) -> String {
    let ran = if partial {
        "el comando no se ejecutó completo"
    } else {
        "el comando no se ejecutó"
    };
    format!("no se pudo proteger la configuración de Dayana (Landlock: {category}); {ran}")
}

/// Resultado de un proceso. Para saber qué pasó, el llamador mira los campos en este orden y se
/// queda con el primero que diga algo: `launch_error` > `left_running` > `cancelled` > `timed_out` >
/// `signal` > `exit_code`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CmdOutput {
    pub stdout: Vec<u8>,
    /// Lo que escribió el proceso y, al final, los avisos de Dayana (líneas `dayana: …`).
    pub stderr: Vec<u8>,
    /// Bytes leídos y tirados por pasar del tope del canal (8 KB o el de `CaptureUpTo`), sumando
    /// stdout y stderr.
    pub discarded_bytes: usize,
    /// Por qué no llegó a lanzarse (argv vacío, `spawn` fallido, sin PID…), en pocas palabras y sin
    /// rutas: llega tal cual al modelo. El detalle del sistema va al registro.
    pub launch_error: Option<String>,
    /// Señal que mató a la última etapa (al líder del grupo si no hay tubería).
    pub signal: Option<i32>,
    /// El de la última etapa. `None` si la mató una señal o no llegó a lanzarse.
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub cancelled: bool,
    /// No se pudo parar el comando (de root, o en estado D) y se dejó de esperarlo: sigue en segundo
    /// plano, sin código de salida. Lo recoge el *subreaper* cuando termine.
    pub left_running: bool,
}

/// Lanza comandos. Es un trait para poder sustituirlo por un doble de prueba que registra el argv.
/// Solo lo llama `Executor` (y los manejadores de `tools::*` a través de él); no es una frontera
/// de seguridad: lo es `Authorized`.
// Oculto (TD M3, ver `CmdSpec`): público solo para el doble de prueba de `tests/common`.
#[doc(hidden)]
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
// Oculto (TD M3, ver `CmdSpec`): público solo para que el binario se lo dé a `Executor::new`.
#[doc(hidden)]
#[derive(Debug, Clone, Copy)]
pub struct RealRunner;

/// Cómo se manda una señal a un grupo: `signal_group`, o en las pruebas una que simula un grupo que
/// no se puede matar (EPERM de un hijo root) sin ser root.
type SignalFn = fn(Pid, Signal) -> Result<(), Errno>;

impl CommandRunner for RealRunner {
    async fn run(&self, spec: CmdSpec, cancel: &CancellationToken) -> CmdOutput {
        Self::run_real(spec, cancel, signal_group).await
    }
}

impl RealRunner {
    /// Como `run`, con `signal` en lugar de `killpg` (solo pruebas: feature `test-support`).
    #[cfg(feature = "test-support")]
    pub async fn run_with_signal(
        &self,
        spec: CmdSpec,
        cancel: &CancellationToken,
        signal: SignalFn,
    ) -> CmdOutput {
        Self::run_real(spec, cancel, signal).await
    }

    /// `RealRunner::run`, con la señal de todos los `killpg` inyectada.
    // shortcut: un descriptor sin `CLOEXEC` abierto por otro hilo entre el barrido de `spawn_own` y
    // el `fork` no se cubre (ADR-22); mejorar si rustix ofrece `close_range` con
    // `CLOSE_RANGE_CLOEXEC`. Tampoco hay `setsid`: la tty de control solo existe si el demonio
    // arranca desde una terminal (ADR-22).
    async fn run_real(spec: CmdSpec, cancel: &CancellationToken, signal: SignalFn) -> CmdOutput {
        let mut out = CmdOutput {
            stdout: Vec::new(),
            stderr: Vec::new(),
            discarded_bytes: 0,
            launch_error: None,
            signal: None,
            exit_code: None,
            timed_out: false,
            cancelled: false,
            left_running: false,
        };
        // Un turno ya cancelado no lanza nada: el comando podría tener efectos.
        if cancel.is_cancelled() {
            out.cancelled = true;
            return out;
        }
        // `Detached` no captura ni recoge las etapas: las anteriores a la última quedarían sueltas o
        // las mataría `kill_on_drop` al acabar (TD M2).
        if spec.mode == CmdMode::Detached && !spec.pipe.is_empty() {
            out.launch_error =
                Some("una tubería no se puede lanzar sin capturar la salida".to_owned());
            return out;
        }
        // Lo que se guarda de cada canal; el resto se lee y se tira.
        let cap = match spec.mode {
            CmdMode::CaptureUpTo(cap) => cap.min(CAP_UP_TO_MAX),
            CmdMode::Capture | CmdMode::Approved | CmdMode::Detached => CAP,
        };
        let flood = if spec.mode == CmdMode::Approved {
            usize::MAX
        } else {
            MAX_DISCARD
        };
        let pipe = || match spec.mode {
            CmdMode::Capture | CmdMode::Approved | CmdMode::CaptureUpTo(_) => Stdio::piped(),
            // shortcut: en `Detached` se pierde el stderr, así que un `systemd-run` que falla solo deja su código, sin el porqué (R-20); llevarlo a un archivo del registro o a `journald` si hace falta diagnosticarlo.
            CmdMode::Detached => Stdio::null(),
        };
        let stages: Vec<(&Vec<String>, &Option<String>)> =
            std::iter::once((&spec.argv, &spec.arg0))
                .chain(spec.pipe.iter().map(|s| (&s.argv, &s.arg0)))
                .collect();
        let count = stages.len();
        // La barrera se prepara una vez, antes de lanzar ninguna etapa (SF): si falla, no corrió nada.
        let barrier = if spec.read_only.is_empty() {
            None
        } else {
            match barrier::prepare(&spec.read_only).await {
                Ok(prepared) => Some(prepared),
                Err(e) => {
                    tracing::warn!("ejecutor: no se pudo preparar la barrera Landlock: {e}");
                    out.launch_error = Some(barrier_failed(e.category(), false));
                    return out;
                }
            }
        };
        // Una guarda por etapa, declarada antes que `children`: se suelta después de los hijos.
        // `kill_on_drop` mata pero no recoge: si se suelta el futuro, el zombi lo recoge la cola de
        // huérfanos de tokio o `reaper::sweep`, y el que pierde recibe `ECHILD`, que ambos toleran.
        let mut owned: Vec<Own> = Vec::with_capacity(count);
        // Declarado después de `children`: al soltarse el futuro, el grupo cae antes que los hijos.
        let mut children: Vec<Child> = Vec::with_capacity(count);
        let mut guard = GroupGuard(None, signal);
        let mut stdin = Stdio::null();
        for (i, &(argv, arg0)) in stages.iter().enumerate() {
            let Some((program, args)) = argv.split_first() else {
                out.launch_error = Some("argv vacío, no se lanzó nada".to_owned());
                return out;
            };
            // La salida de cada etapa va a la entrada de la siguiente; la de la última, a Dayana. Los
            // extremos de `io::pipe` llevan `CLOEXEC`: ninguna otra etapa los hereda.
            let (stdout, next_stdin) = if i + 1 == count {
                (pipe(), Stdio::null())
            } else {
                match io::pipe() {
                    Ok((read, write)) => (Stdio::from(write), Stdio::from(read)),
                    Err(e) => {
                        tracing::warn!("ejecutor: no se pudo crear la tubería: {e}");
                        out.launch_error =
                            Some(format!("no se pudo crear la tubería: {}", cause(&e)));
                        return out;
                    }
                }
            };
            let mut cmd = Command::new(program);
            cmd.args(args)
                .current_dir(&spec.workdir)
                .stdin(stdin)
                .stdout(stdout)
                .stderr(pipe())
                // La primera etapa crea el grupo y las demás entran en él.
                .process_group(guard.0.map_or(0, Pid::as_raw_pid))
                .kill_on_drop(true);
            stdin = next_stdin;
            if let Some(arg0) = arg0 {
                cmd.arg0(arg0);
            }
            let CmdEnv::Clean(vars) = &spec.env;
            cmd.env_clear().envs(vars.iter().map(|(k, v)| (k, v)));
            // Como hijo propio (F2-U19): `reaper::sweep` no se lo quita a `supervise`. Es el único
            // `spawn` del ejecutor, y va dentro de `spawn_own`, que lo apunta.
            // Con `read_only`, en el hilo de la barrera (ADR-43b), que se lleva `cmd` y lo suelta al
            // lanzar: el `Err` de fuera es que no se pudo aplicar, y entonces esta etapa no se lanzó.
            #[allow(clippy::disallowed_methods)]
            let spawned = match &barrier {
                None => Ok(reaper::spawn_own(|| cmd.spawn(), Child::id)),
                Some(prepared) => {
                    prepared
                        .spawn(move || reaper::spawn_own(|| cmd.spawn(), Child::id))
                        .await
                }
            };
            let (child, own) = match spawned {
                Ok(Ok(spawned)) => spawned,
                Err(e) => {
                    tracing::warn!(program = %program, "ejecutor: no se pudo aplicar la barrera Landlock: {e}");
                    // Las etapas ya lanzadas mueren al volver (`kill_on_drop` y la guarda del grupo).
                    out.launch_error = Some(barrier_failed(e.category(), i > 0));
                    return out;
                }
                Ok(Err(e)) => {
                    // Al modelo, la causa sin rutas; al registro, el programa y el error entero (SF M3).
                    tracing::warn!(program = %program, "ejecutor: no se pudo lanzar: {e}");
                    let name = shown(program, arg0);
                    out.launch_error = Some(format!("no se pudo lanzar `{name}`: {}", cause(&e)));
                    return out;
                }
            };
            // Ya, antes de cualquier salida temprana: así la guarda nunca se suelta antes que `child`.
            let pid = own.pid();
            owned.push(own);
            // `cmd` se suelta al acabar la vuelta: con él se cierran las copias de Dayana de los
            // extremos de la tubería, y la etapa siguiente ve el EOF.
            if guard.0.is_none() {
                // Con `process_group(0)` el PID del hijo es el id de su grupo. Si no fuese un PID
                // válido, sin grupo no hay contención y se aborta (`kill_on_drop` mata al hijo). El
                // `.ok()` no oculta nada: un id que no cabe en `i32` no es un PID y acaba en el `else`.
                let Some(pgid) = i32::try_from(pid).ok().and_then(Pid::from_raw) else {
                    out.launch_error = Some("no se pudo obtener el PID del proceso".to_owned());
                    return out;
                };
                guard.0 = Some(pgid);
            }
            children.push(child);
        }
        // Se captura el stderr de todas las etapas y el stdout de la última, que es la que se espera:
        // su código es el del comando y, al salir ella, se mata lo que quede del grupo.
        let child_errs: Vec<ChildStderr> = children
            .iter_mut()
            .filter_map(|c| c.stderr.take())
            .collect();
        let (Some(pgid), Some(child)) = (guard.0, children.last_mut()) else {
            out.launch_error = Some("no había ninguna etapa que lanzar".to_owned());
            return out;
        };
        let child_out = child.stdout.take();
        let mut kept_out = Vec::new();
        let mut lost_out = 0;
        let mut kept_errs = vec![Vec::new(); child_errs.len()];
        let mut lost_errs = vec![0; child_errs.len()];
        // Lo cancela `drain` si no pudo parar una inundación: `supervise` deja de esperar.
        let stop = CancellationToken::new();
        let ((status, killed), drained) = {
            let drains = async {
                let errs = child_errs
                    .into_iter()
                    .zip(kept_errs.iter_mut().zip(lost_errs.iter_mut()))
                    .map(|(pipe, (kept, lost))| {
                        Box::pin(drain(
                            Some(pipe),
                            cap,
                            flood,
                            kept,
                            lost,
                            pgid,
                            signal,
                            &stop,
                        ))
                    })
                    .collect();
                tokio::join!(
                    drain(
                        child_out,
                        cap,
                        flood,
                        &mut kept_out,
                        &mut lost_out,
                        pgid,
                        signal,
                        &stop
                    ),
                    join_all(errs),
                )
            };
            let supervised = supervise(child, pgid, &spec, cancel, &stop, &mut out, signal);
            tokio::pin!(drains, supervised);
            // Muerto el grupo, solo un proceso que salió de él (`setsid`, ADR-16) mantiene abiertas
            // las tuberías: el *subreaper* lo adopta y lo recoge al morir, pero no lo mata (no es del
            // grupo). Se le da `PIPE_GRACE` y se sueltan. Si el líder sigue vivo (estado `None`), las
            // tiene abiertas él: esperarlas no sirve.
            // `.ok()`: `Elapsed` no lleva nada; `None` es «se soltaron sin EOF».
            tokio::select! {
                sv = &mut supervised => {
                    let d = match sv.0 {
                        Some(_) => tokio::time::timeout(PIPE_GRACE, drains).await.ok(),
                        None => None,
                    };
                    (sv, d)
                }
                d = &mut drains => (supervised.await, Some(d)),
            }
        };
        // `supervise` ya decidió qué matar.
        guard.0 = None;
        out.stdout = kept_out;
        out.discarded_bytes = lost_errs
            .iter()
            .fold(lost_out, |sum, lost| sum.saturating_add(*lost));
        // El stderr de todas las etapas cuenta como un solo canal de `cap` bytes. El de la última, que
        // da el código, se guarda entero; las anteriores llenan lo que quede, en orden (SF M2).
        if let Some((last, earlier)) = kept_errs.split_last_mut() {
            let mut room = cap.saturating_sub(last.len());
            for err in earlier {
                let keep = err.len().min(room);
                out.discarded_bytes = out.discarded_bytes.saturating_add(err.len() - keep);
                err.truncate(keep);
                room -= keep;
            }
        }
        out.stderr = kept_errs.concat();
        let mut flooded = false;
        match drained {
            Some((read_out, read_errs)) => {
                let reads = std::iter::once(("stdout", read_out))
                    .chain(read_errs.into_iter().map(|read| ("stderr", read)));
                for (channel, read) in reads {
                    match read {
                        Ok(Drained::Flooded) => flooded = true,
                        // `Unstoppable` ya lo dice `stop`.
                        Ok(Drained::Eof | Drained::Unstoppable) => {}
                        Err(e) => note(&mut out.stderr, format!("error al leer {channel}: {e}")),
                    }
                }
            }
            // Con el líder suelto (estado `None`) ni se esperaron: lo dice `LEFT_RUNNING`.
            None if status.is_some() => note(
                &mut out.stderr,
                "las tuberías siguen abiertas por un proceso fuera del grupo (no se pudo matar)",
            ),
            None => {}
        }
        if stop.is_cancelled() {
            note(&mut out.stderr, FLOODED_UNSTOPPABLE);
        } else if flooded {
            note(&mut out.stderr, FLOODED);
        }
        if let Err(e) = killed {
            let pgid = pgid.as_raw_pid();
            note(
                &mut out.stderr,
                format!("no se pudo matar el grupo {pgid}: {e}"),
            );
        }
        match status {
            Some(Ok(s)) => {
                out.exit_code = s.code();
                out.signal = s.signal();
            }
            Some(Err(e)) => note(&mut out.stderr, format!("error al esperar al proceso: {e}")),
            // Se suelta sin recoger: `kill_on_drop` le manda SIGKILL (inútil si es de root) y lo deja
            // en la cola de huérfanos de tokio; al soltarse su `Own` también lo puede recoger
            // `reaper::sweep`. Quien pierda recibe `ECHILD`, que ambos toleran.
            None => {
                out.left_running = true;
                note(&mut out.stderr, LEFT_RUNNING);
            }
        }
        // Las etapas anteriores ya recibieron el SIGKILL al grupo (o el TERM del plazo): se recogen
        // para no dejar zombis y, como bash sin `pipefail`, su fallo se cuenta sin cambiar el
        // resultado (SF M1, R M3). Con plazo o cancelación las mató Dayana: no hay nada que contar.
        let earlier = children.len().saturating_sub(1);
        for (i, (child, &(argv, arg0))) in
            children.iter_mut().zip(&stages).take(earlier).enumerate()
        {
            let name = argv.first().map_or("", |p| shown(p, arg0));
            match tokio::time::timeout(PIPE_GRACE, child.wait()).await {
                Ok(Ok(s)) => {
                    if let Some(why) = stage_failure(s)
                        && !out.timed_out
                        && !out.cancelled
                    {
                        push_line(
                            &mut out.stderr,
                            &format!("[etapa {} `{name}`: {why}]", i + 1),
                        );
                    }
                }
                Ok(Err(e)) => {
                    // Al modelo, la causa sin rutas; al registro, el error entero (SEC B1 de U06b).
                    tracing::warn!(stage = i + 1, "ejecutor: error al esperar a la etapa: {e}");
                    note(
                        &mut out.stderr,
                        format!(
                            "error al esperar a la etapa {} `{name}`: {}",
                            i + 1,
                            cause(&e)
                        ),
                    );
                }
                Err(_elapsed) => note(
                    &mut out.stderr,
                    format!("la etapa {} `{name}` no terminó tras matar su grupo", i + 1),
                ),
            }
        }
        out
    }
}

/// Cómo se nombra un programa ante el modelo: su nombre escrito (`arg0`) o el último tramo de la ruta.
fn shown<'a>(program: &'a str, arg0: &'a Option<String>) -> &'a str {
    match arg0 {
        Some(name) => name,
        None => program.rsplit('/').next().unwrap_or(program),
    }
}

/// Causa breve de un fallo del sistema, sin rutas ni `os error`: va tal cual al modelo (SF M3).
fn cause(e: &io::Error) -> &'static str {
    match e.kind() {
        io::ErrorKind::NotFound => "no encontrado",
        io::ErrorKind::PermissionDenied => "sin permiso",
        io::ErrorKind::ArgumentListTooLong => "argumentos demasiado largos",
        io::ErrorKind::InvalidInput => "argumento no válido",
        // `ErrorKind` no es exhaustivo; el detalle queda en el registro.
        _ => "fallo del sistema",
    }
}

/// Qué contar de una etapa anterior a la última, o `None` si acabó como se espera: con 0, por el
/// SIGKILL que Dayana da al grupo al salir la última, o por SIGPIPE porque la siguiente dejó de leer
/// (bash tampoco lo cuenta).
fn stage_failure(s: ExitStatus) -> Option<String> {
    match (s.code(), s.signal()) {
        (Some(0), _) => None,
        (Some(code), _) => Some(format!("código {code}")),
        (None, Some(sig)) if sig == Signal::KILL.as_raw() || sig == Signal::PIPE.as_raw() => None,
        (None, Some(sig)) => Some(format!("señal {sig}")),
        (None, None) => Some("sin código de salida".to_owned()),
    }
}

/// Espera al líder con plazo, cancelación y `stop` (inundación que `drain` no pudo parar), y mata lo
/// que quede del grupo. Devuelve también el primer fallo de `killpg`. Estado `None`: no se pudo
/// parar al líder (EPERM o no salió en `KILL_GRACE` tras SIGKILL) y se dejó de esperarlo.
/// El `killpg` tras recoger al líder no alcanza a otro grupo: Linux no reutiliza el id mientras
/// quede un miembro, y uno ya vacío solo se reasigna tras dar la vuelta a `pid_max`.
async fn supervise(
    child: &mut Child,
    pgid: Pid,
    spec: &CmdSpec,
    cancel: &CancellationToken,
    stop: &CancellationToken,
    out: &mut CmdOutput,
    signal: SignalFn,
) -> (Option<io::Result<ExitStatus>>, Result<(), Errno>) {
    tokio::select! {
        status = child.wait() => {
            // R-20: en `Detached`, un final limpio deja vivo lo que lanzó (`wl-copy` sirviendo).
            let keep = spec.mode == CmdMode::Detached && matches!(&status, Ok(s) if s.success());
            // Nietos que siguen vivos, quizá con las tuberías abiertas: sin esto no hay EOF.
            let killed = if keep { Ok(()) } else { signal(pgid, Signal::KILL) };
            return (Some(status), killed);
        }
        () = tokio::time::sleep(spec.timeout) => out.timed_out = true,
        () = cancel.cancelled() => out.cancelled = true,
        () = stop.cancelled() => {}
    }
    let termed = signal(pgid, Signal::TERM);
    // Con EPERM la señal no llegó a nadie del grupo: esperar el margen no sirve.
    // `.ok()`: `Elapsed` no lleva nada; `None` es «no salió a tiempo».
    let early = match termed {
        Err(Errno::PERM) => None,
        _ => tokio::time::timeout(GRACE, child.wait()).await.ok(),
    };
    let killed = termed.and(signal(pgid, Signal::KILL));
    let status = match (early, killed) {
        (Some(status), _) => Some(status),
        (None, Err(Errno::PERM)) => None,
        (None, _) => tokio::time::timeout(KILL_GRACE, child.wait()).await.ok(),
    };
    // Puede haber salido justo ahora (un `pkexec` que acaba al cancelar): no perder su código (SF M1).
    let status = status.or_else(|| child.try_wait().transpose());
    (status, killed)
}

/// Guarda hasta `cap` bytes y lee el resto sin guardarlo, para que el hijo no se bloquee con la
/// tubería llena. Los bytes tirados se suman en `discarded` según se leen: si las tuberías se
/// sueltan antes del EOF, la cuenta sigue siendo exacta hasta ese momento. Pasados `flood`
/// mata el grupo con `signal`; si no puede, cancela `stop` para que `supervise` deje de esperar.
/// En `Detached` no hay tuberías (`pipe` es `None`): nunca mata el grupo que `supervise` conserva
/// (R-20).
// shortcut: 8 parámetros desde `flood` (lo aprobado no se corta por volumen); agruparlos en una
// estructura si crece otra vez.
#[allow(clippy::too_many_arguments)]
async fn drain<R: AsyncRead + Unpin>(
    pipe: Option<R>,
    cap: usize,
    flood: usize,
    kept: &mut Vec<u8>,
    discarded: &mut usize,
    pgid: Pid,
    signal: SignalFn,
    stop: &CancellationToken,
) -> io::Result<Drained> {
    let Some(mut pipe) = pipe else {
        return Ok(Drained::Eof);
    };
    // `usize` → `u64` no pierde nada en Linux (64 bits como mucho).
    (&mut pipe).take(cap as u64).read_to_end(kept).await?;
    let mut buf = [0; 4096];
    loop {
        match pipe.read(&mut buf).await? {
            0 => return Ok(Drained::Eof),
            n => *discarded = discarded.saturating_add(n),
        }
        if *discarded > flood {
            // SIGKILL antes de cerrar la tubería: así muere por la señal de Dayana y no por SIGPIPE.
            // El fallo lo anota `supervise`, que vuelve a intentarlo.
            return Ok(match signal(pgid, Signal::KILL) {
                Ok(()) => Drained::Flooded,
                Err(_) => {
                    stop.cancel();
                    Drained::Unstoppable
                }
            });
        }
    }
}

/// Cómo terminó `drain`.
enum Drained {
    Eof,
    /// Pasó de `flood` y se mató el grupo.
    Flooded,
    /// Pasó de `flood` y no se pudo matar el grupo.
    Unstoppable,
}

/// Espera a la vez a todos los futuros, en el orden en que se dan (`join_all` sin dependencias):
/// los stderr de una tubería se leen a la vez para que ninguna etapa se bloquee con el suyo lleno.
async fn join_all<F: Future + Unpin>(mut futs: Vec<F>) -> Vec<F::Output> {
    let mut done: Vec<Option<F::Output>> = futs.iter().map(|_| None).collect();
    std::future::poll_fn(|cx| {
        let mut pending = false;
        for (fut, slot) in futs.iter_mut().zip(done.iter_mut()) {
            if slot.is_none() {
                match Pin::new(fut).poll(cx) {
                    Poll::Ready(v) => *slot = Some(v),
                    Poll::Pending => pending = true,
                }
            }
        }
        if pending {
            Poll::Pending
        } else {
            Poll::Ready(())
        }
    })
    .await;
    // Aquí todos son `Some`: `poll_fn` solo termina cuando no queda ninguno pendiente.
    done.into_iter().flatten().collect()
}

/// Mata el grupo con SIGKILL si el futuro se suelta a medias: `kill_on_drop` solo alcanza a cada hijo.
struct GroupGuard(Option<Pid>, SignalFn);

impl Drop for GroupGuard {
    fn drop(&mut self) {
        if let Some(pgid) = self.0
            && let Err(e) = (self.1)(pgid, Signal::KILL)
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
    push_line(stderr, &format!("dayana: {msg}"));
}

/// Añade `line` al final de `buf`, en su propia línea.
fn push_line(buf: &mut Vec<u8>, line: &str) {
    if !buf.is_empty() && !buf.ends_with(b"\n") {
        buf.push(b'\n');
    }
    buf.extend_from_slice(line.as_bytes());
    buf.push(b'\n');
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

/// Despacha una acción autorizada a su manejador. El entorno de cada acción viaja en su
/// `Authorized` (`a.env()`), no aquí.
#[derive(Debug)]
pub struct Executor<R: CommandRunner> {
    runner: R,
    /// Dónde se buscan `pkexec` y el programa de un `sudo`: `SYSTEM_PATH`.
    sudo_dirs: Vec<PathBuf>,
    /// Dónde se buscan `systemd-run`, `gnome-terminal` y, tras `~/.local/bin`, `claude`:
    /// `SYSTEM_PATH` (F2-U17).
    claude_dirs: Vec<PathBuf>,
    /// Dónde se buscan `wpctl`, `loginctl`, `systemctl` y `gnome-session-quit`: `SYSTEM_PATH` (M3).
    system_dirs: Vec<PathBuf>,
    /// Bus de sesión para la música (MPRIS); sin él, `media_*` falla cerrado.
    session: Option<Arc<media::Session>>,
    /// Dónde se buscan `xdg-open`, `gio`, `gsettings`, `wl-copy` y `wl-paste` (F2-U13).
    desktop_bins: Vec<PathBuf>,
    /// Carpetas de `.desktop`. `None` (producción): se calculan en cada acción desde `XDG_DATA_HOME`
    /// y `XDG_DATA_DIRS` del demonio y la `home` de la política. `Some`: las de `with_desktop_dirs`,
    /// para que las pruebas no lean `/usr/share`.
    desktop_apps: Option<Vec<PathBuf>>,
    /// `close_app` (F4-U04): el hueco que contesta la isla y la conexión por la que se le pide. Sin
    /// él, «sin isla».
    close_app: Option<(Arc<CloseSlot>, zbus::Connection)>,
    /// Google Calendar (F5-U05b), el mismo cliente que el aviso de −10 min. Sin él (sin `gcal_*`),
    /// «no está conectado».
    calendar: Option<Arc<Calendar>>,
    /// Gmail (MC-02), con la misma cuenta de Google. Sin él, «no está conectado».
    gmail: Option<Arc<Gmail>>,
    /// Drive (MC-03), con la misma cuenta de Google. Sin él, «no está conectado».
    drive: Option<Arc<Drive>>,
    /// Quien hace las capturas (F5-U06). Sin él (sin bus de sesión), `screenshot` falla cerrado.
    screenshot: Option<Arc<dyn desktop::ScreenshotPortal>>,
    /// Donde va el aviso «Capturé la pantalla» (D-13).
    alerts: Option<Arc<AlertStore>>,
    /// Una sola captura en vuelo, contando su limpieza tardía (M9 de la G2).
    shot_in_flight: Arc<tokio::sync::Semaphore>,
    /// Cierres y `lock`/`suspend` que salieron con `Ok` (CC-12.4). Uno solo para voz y texto: el
    /// demonio tiene un único `Executor`. Solo en memoria: un reinicio lo vacía.
    // shortcut: dos turnos a la vez (voz y texto) leen `recent` antes de que se anote el otro y
    // pueden colar un cierre o un lock de más; aceptado para una política heurística. Mejorar si
    // se ve en uso real (p. ej. reservar el hueco en `classify`).
    recent: Mutex<RecentLog>,
}

/// Cuándo salieron con `Ok` los últimos cierres y el último `lock`/`suspend` (CC-12.4).
#[derive(Debug, Default)]
// shortcut: `tokio::time::Instant` (CLOCK_MONOTONIC) no avanza en la suspensión: tras un suspend
// el plazo de 10 min cuenta tiempo despierto (falla cerrado: solo molesta). Pasar a CLOCK_BOOTTIME
// si molesta en la G3.
struct RecentLog {
    /// Solo los de `KILL_WINDOW`, como mucho `u8::MAX`.
    kills: VecDeque<tokio::time::Instant>,
    power: Option<tokio::time::Instant>,
}

impl RecentLog {
    fn prune(&mut self, now: tokio::time::Instant) {
        while self
            .kills
            .front()
            .is_some_and(|t| now.duration_since(*t) >= KILL_WINDOW)
        {
            self.kills.pop_front();
        }
    }

    fn snapshot(&mut self, now: tokio::time::Instant) -> Recent {
        self.prune(now);
        Recent {
            // inalcanzable: `note_recent` topa en 255; si se alcanzara, `u8::MAX` falla cerrado
            kills_last_minute: u8::try_from(self.kills.len()).unwrap_or(u8::MAX),
            power_recently: self
                .power
                .is_some_and(|t| now.duration_since(t) < POWER_REPEAT),
        }
    }
}

impl<R: CommandRunner> Executor<R> {
    pub fn new(runner: R) -> Executor<R> {
        Executor {
            runner,
            sudo_dirs: command::system_dirs(),
            claude_dirs: command::system_dirs(),
            system_dirs: command::system_dirs(),
            session: None,
            desktop_bins: command::system_dirs(),
            desktop_apps: None,
            close_app: None,
            calendar: None,
            gmail: None,
            drive: None,
            screenshot: None,
            alerts: None,
            shot_in_flight: Arc::new(tokio::sync::Semaphore::new(1)),
            recent: Mutex::new(RecentLog::default()),
        }
    }

    /// El *runner* de comandos, para el adjunto de PDF (PN4p/PN4a): `pdf::extract` lo necesita
    /// fuera de `run`. Una línea, como preveía C7.
    pub(crate) fn runner(&self) -> &R {
        &self.runner
    }

    /// Lo reciente para `PolicyEnv::recent` (CC-12.4). Con el registro envenenado falla cerrado:
    /// todo cuenta como reciente y pide aprobación.
    pub fn recent(&self) -> Recent {
        match self.recent.lock() {
            Ok(mut log) => log.snapshot(tokio::time::Instant::now()),
            Err(_) => {
                tracing::warn!("ejecutor: registro de lo reciente envenenado; se pide aprobación");
                Recent {
                    kills_last_minute: u8::MAX,
                    power_recently: true,
                }
            }
        }
    }

    /// Anota un cierre o un `lock`/`suspend` que salió con `Ok`; lo demás no cuenta.
    fn note_recent(&self, action: &Action, out: &ToolOutput) {
        if out.outcome != Outcome::Ok {
            return;
        }
        let kill = match action {
            Action::System(SystemAction::ProcessKill { .. }) => true,
            Action::System(SystemAction::Lock | SystemAction::Suspend) => false,
            _ => return,
        };
        let Ok(mut log) = self.recent.lock() else {
            // `recent()` ya falla cerrado con el registro envenenado.
            tracing::warn!("ejecutor: registro de lo reciente envenenado; no se anota");
            return;
        };
        let now = tokio::time::Instant::now();
        if kill {
            log.prune(now);
            if log.kills.len() >= usize::from(u8::MAX) {
                log.kills.pop_front();
            }
            log.kills.push_back(now);
        } else {
            log.power = Some(now);
        }
    }

    /// Busca `pkexec` y el programa de un `sudo` en `dirs` y no en `SYSTEM_PATH`: para probar el
    /// turno entero con un `pkexec` falso, sin instalarlo.
    #[must_use]
    pub fn with_sudo_dirs(self, dirs: Vec<PathBuf>) -> Executor<R> {
        Executor {
            sudo_dirs: dirs,
            ..self
        }
    }

    /// Como [`Executor::with_sudo_dirs`], para Claude Code: busca sus programas en `dirs` y no en
    /// `SYSTEM_PATH`, para probar el turno entero con programas falsos (F2-U17).
    #[must_use]
    pub fn with_claude_dirs(self, dirs: Vec<PathBuf>) -> Executor<R> {
        Executor {
            claude_dirs: dirs,
            ..self
        }
    }

    /// Como [`Executor::with_sudo_dirs`], para las acciones de sistema (volumen, bloquear, suspender,
    /// apagar, reiniciar, cerrar sesión): busca sus programas en `dirs` (M3).
    #[must_use]
    pub fn with_system_dirs(self, dirs: Vec<PathBuf>) -> Executor<R> {
        Executor {
            system_dirs: dirs,
            ..self
        }
    }

    /// Como [`Executor::with_claude_dirs`], para el escritorio: busca sus programas en `bins` y los
    /// `.desktop` en `apps`, y no en `SYSTEM_PATH` ni en `/usr/share`, para probar el turno entero
    /// con programas y aplicaciones falsos (F2-U13).
    #[must_use]
    pub fn with_desktop_dirs(self, bins: Vec<PathBuf>, apps: Vec<PathBuf>) -> Executor<R> {
        Executor {
            desktop_bins: bins,
            desktop_apps: Some(apps),
            ..self
        }
    }

    /// Conecta el bus de sesión que usarán las acciones de escritorio (música por MPRIS).
    #[must_use]
    pub fn with_session_bus(self, bus: zbus::Connection) -> Executor<R> {
        Executor {
            session: Some(Arc::new(media::Session::new(bus))),
            ..self
        }
    }

    /// La música del bus de sesión, para que la voz la pause al oír «Dayana» (MA-06): la misma
    /// `Session` que usan las acciones `media_*`, para que una orden del usuario olvide la pausa.
    pub fn media_pauser(&self) -> Option<Arc<dyn crate::voice::MediaPauser>> {
        self.session
            .clone()
            .map(|s| s as Arc<dyn crate::voice::MediaPauser>)
    }

    /// Solo pruebas: la `Session` MPRIS, para mirar lo pausado al oír «Dayana» (MA-06).
    #[cfg(test)]
    pub(crate) fn media_session(&self) -> Option<&media::Session> {
        self.session.as_deref()
    }

    /// `close_app` pide a la isla por `bus` y espera su `CloseAppDone` en `slot`, el mismo que
    /// tiene el servicio D-Bus (F4-U04, ADR-14).
    #[must_use]
    pub fn with_close_app(self, slot: Arc<CloseSlot>, bus: zbus::Connection) -> Executor<R> {
        Executor {
            close_app: Some((slot, bus)),
            ..self
        }
    }

    /// Conecta Google Calendar para la herramienta `calendar` (F5-U05b).
    #[must_use]
    pub fn with_calendar(self, calendar: Arc<Calendar>) -> Executor<R> {
        Executor {
            calendar: Some(calendar),
            ..self
        }
    }

    /// Conecta Gmail para la herramienta `gmail` (MC-02).
    #[must_use]
    pub fn with_gmail(self, gmail: Arc<Gmail>) -> Executor<R> {
        Executor {
            gmail: Some(gmail),
            ..self
        }
    }

    /// El cliente de Gmail, si lo hay: la sesión mira su permiso para ofrecer la herramienta.
    pub fn gmail(&self) -> Option<&Arc<Gmail>> {
        self.gmail.as_ref()
    }

    /// Conecta Drive para la herramienta `drive` (MC-03).
    #[must_use]
    pub fn with_drive(self, drive: Arc<Drive>) -> Executor<R> {
        Executor {
            drive: Some(drive),
            ..self
        }
    }

    /// La preparación con red de una acción de `drive` (MC-04): la llama `gate` antes de preguntar.
    pub async fn prepare_drive(
        &self,
        action: Action,
        cancel: &CancellationToken,
    ) -> Result<Action, PrepareError> {
        match self.drive.as_deref() {
            Some(drive) => drive.prepare(action, cancel).await,
            None => Err(PrepareError::Failed(DRIVE_NOT_CONNECTED.to_owned())),
        }
    }

    /// La preparación con red de una acción de `gmail` (MC-06): la llama `gate` antes de preguntar.
    pub async fn prepare_gmail(
        &self,
        action: Action,
        cancel: &CancellationToken,
    ) -> Result<Action, PrepareError> {
        match self.gmail.as_deref() {
            Some(gmail) => gmail.prepare(action, cancel).await,
            None => Err(PrepareError::Failed(GMAIL_NOT_CONNECTED.to_owned())),
        }
    }

    /// El cliente de Drive, si lo hay: la sesión mira su permiso para ofrecer la herramienta.
    pub fn drive(&self) -> Option<&Arc<Drive>> {
        self.drive.as_ref()
    }

    /// Quien hace las capturas de `screenshot` (F5-U06).
    #[must_use]
    pub fn with_screenshot_portal(self, portal: Arc<dyn desktop::ScreenshotPortal>) -> Executor<R> {
        Executor {
            screenshot: Some(portal),
            ..self
        }
    }

    /// Donde se avisa de lo que hace el ejecutor (la captura, D-13).
    #[must_use]
    pub fn with_alerts(self, alerts: Arc<AlertStore>) -> Executor<R> {
        Executor {
            alerts: Some(alerts),
            ..self
        }
    }

    /// Consume la autorización: una `Authorized` se usa una sola vez. Un `Confirm(Sudo)` no se
    /// ejecuta por aquí, sino por [`Executor::run_sudo`], ni `screenshot`, que va por
    /// [`Executor::run_screenshot`].
    pub async fn run(&self, a: Authorized, cancel: &CancellationToken) -> ToolOutput {
        // MA-06: si el usuario pide música, manda él; Dayana no reanuda lo que pausó al oírla.
        if let Some(session) = &self.session
            && matches!(
                a.action(),
                Action::Desktop(
                    DesktopAction::MediaPlay
                        | DesktopAction::MediaPause
                        | DesktopAction::MediaNext
                        | DesktopAction::MediaPrev
                        | DesktopAction::Youtube { .. }
                )
            )
        {
            // shortcut: el orden (antes del match) no lo fija ninguna prueba; si se moviera detrás, una orden lenta como Youtube dejaría un hueco en el que un ResumeMedia reanudaría lo que el usuario acaba de cambiar. Probarlo con un brazo que bloquee si se toca este orden.
            session.forget_paused();
        }
        // Sin `_ =>`: una variante nueva de `Action` no compila hasta tener su brazo.
        // shortcut: `Command`, `Fs`, `Notes` y `ClaudeCode` van con `(_)` y los reparte su módulo; una
        // variante nueva de esos subenums no pide brazo aquí, desglosarlos si alguna necesita otro manejador.
        let out = match a.action() {
            Action::Command(_) => command::run(&self.runner, &a, cancel).await,
            // Lanza `gio`: necesita el runner.
            Action::Fs(FsAction::Trash { .. }) => fs::trash(&self.runner, &a, cancel).await,
            Action::Fs(_) => fs::run(&a, cancel).await,
            Action::Desktop(
                DesktopAction::MediaPlay
                | DesktopAction::MediaPause
                | DesktopAction::MediaNext
                | DesktopAction::MediaPrev
                | DesktopAction::MediaStatus,
            ) => media::run(self.session.as_deref(), &a, cancel).await,
            // Lanzan `gsettings`, `xdg-open`, `gio`, `wl-copy` o `wl-paste`, o leen los `.desktop`
            // (`youtube` además pide la página de resultados).
            Action::Desktop(
                DesktopAction::Wallpaper { .. }
                | DesktopAction::OpenPath { .. }
                | DesktopAction::OpenUrl { .. }
                | DesktopAction::WebSearch { .. }
                | DesktopAction::Youtube { .. }
                | DesktopAction::OpenApp { .. }
                | DesktopAction::ListApps
                | DesktopAction::ClipboardRead
                | DesktopAction::ClipboardWrite { .. },
            ) => {
                desktop::run(
                    &self.runner,
                    &a,
                    cancel,
                    &self.desktop_bins,
                    self.desktop_apps.as_deref(),
                )
                .await
            }
            // Lanzan `wpctl`, `loginctl`, `systemctl` o `gnome-session-quit`: necesitan el runner.
            Action::System(
                SystemAction::VolumeUp
                | SystemAction::VolumeDown
                | SystemAction::VolumeSet { .. }
                | SystemAction::Mute
                | SystemAction::MicMute
                | SystemAction::MicUnmute
                | SystemAction::Lock
                | SystemAction::Suspend
                | SystemAction::Poweroff
                | SystemAction::Reboot
                | SystemAction::Logout,
            ) => system::run_in(&self.runner, &a, cancel, &self.system_dirs).await,
            // Lanzan `nmcli` o `bluetoothctl`.
            Action::System(
                SystemAction::WifiList
                | SystemAction::WifiConnect { .. }
                | SystemAction::WifiOn
                | SystemAction::WifiOff
                | SystemAction::BtList
                | SystemAction::BtConnect { .. }
                | SystemAction::BtDisconnect { .. },
            ) => net::run(&self.runner, &a, cancel).await,
            // Solo lee sysfs.
            Action::System(SystemAction::Battery) => system::battery(cancel).await,
            // Leen `/proc`; `process_kill` señala por pidfd tras comprobar D-3.
            Action::System(SystemAction::ProcessList) => process::list(a.env(), cancel).await,
            Action::System(SystemAction::ProcessKill { .. }) => process::kill(&a, cancel).await,
            Action::ClaudeCode(_) => {
                claude_code::run(&self.runner, &a, cancel, &self.claude_dirs).await
            }
            // Las ejecuta el turno con su `Db` (F2-U18, N1): llegar aquí es un fallo de programa.
            Action::Notes(_) => {
                tracing::error!("ejecutor: una acción de notas llegó al ejecutor");
                ToolOutput {
                    content: "las notas las ejecuta el turno; no se ejecutó".to_owned(),
                    outcome: Outcome::Error,
                    exit_code: None,
                }
            }
            // El demonio no cierra nada: se lo pide a la isla (F4-U04). Sin ella, error y nada más.
            Action::Desktop(DesktopAction::CloseApp { name }) => match &self.close_app {
                Some((slot, bus)) => tokio::select! {
                    out = slot.ask(bus, name) => out,
                    // Soltar `ask` libera el hueco; la isla, si contesta tarde, ya no casa.
                    () = cancel.cancelled() => ToolOutput {
                        content: "cancelado; no se sabe si la app llegó a cerrarse".to_owned(),
                        outcome: Outcome::Cancelled,
                        exit_code: None,
                    },
                },
                None => ToolOutput {
                    content: CLOSE_NO_ISLAND.to_owned(),
                    outcome: Outcome::Error,
                    exit_code: None,
                },
            },
            Action::Calendar(action) => {
                calendar_tool(self.calendar.as_deref(), action, cancel).await
            }
            Action::Gmail(action) => gmail_tool(self.gmail.as_deref(), action, cancel).await,
            Action::Drive(_) => match self.drive.as_deref() {
                Some(drive) => drive.run(&a, cancel).await,
                None => ToolOutput {
                    content: DRIVE_NOT_CONNECTED.to_owned(),
                    outcome: Outcome::Error,
                    exit_code: None,
                },
            },
            // Da una imagen además del texto: el turno la pide por `run_screenshot` (F5-U06).
            Action::Desktop(DesktopAction::Screenshot) => {
                tracing::error!("ejecutor: una captura llegó a `run`");
                ToolOutput {
                    content: "la captura la ejecuta el turno; no se ejecutó".to_owned(),
                    outcome: Outcome::Error,
                    exit_code: None,
                }
            }
        };
        self.note_recent(a.action(), &out);
        out
    }

    /// Un `Confirm(Sudo)` aprobado por su ventana, con `shown`, la copia de lo que mostró que tomó
    /// el turno al abrirla (F2-U11): solo se ejecuta si coincide con ella.
    pub async fn run_sudo(
        &self,
        a: Authorized,
        shown: &SudoRequest,
        cancel: &CancellationToken,
    ) -> ToolOutput {
        command::run_sudo_in(&self.runner, &a, cancel, shown, &self.sudo_dirs).await
    }

    /// `screenshot` (F5-U06): el PNG para el turno siguiente, o lo que recibe el modelo si no se
    /// pudo. El temporal del portal ya está borrado.
    pub async fn run_screenshot(
        &self,
        a: Authorized,
        cancel: &CancellationToken,
    ) -> Result<Part, ToolOutput> {
        if !matches!(a.action(), Action::Desktop(DesktopAction::Screenshot)) {
            tracing::error!(action = ?a.action(), "ejecutor: no es una captura y llegó a `run_screenshot`");
            return Err(ToolOutput {
                content: "esta acción no va por aquí; no se ejecutó".to_owned(),
                outcome: Outcome::Error,
                exit_code: None,
            });
        }
        let (portal, alerts) = (self.screenshot.as_ref(), self.alerts.as_ref());
        let png = desktop::capture(portal, alerts, &self.shot_in_flight, cancel).await?;
        Ok(Part::Image {
            mime: "image/png".to_owned(),
            data: Arc::from(png),
        })
    }
}

/// El resultado de una captura lograda: la imagen va en el turno siguiente, no en `tool_result`.
pub const SCREENSHOT_ATTACHED: &str = "captura adjunta en el mensaje siguiente";

/// Sin credenciales `gcal_*`.
pub const CALENDAR_NOT_CONNECTED: &str = "Google Calendar no está conectado: ejecuta `dayana --google-login` en una terminal o conéctalo en Ajustes > Apps";
/// Sin credenciales de Google para enviar correos.
pub const GMAIL_NOT_CONNECTED: &str = "Gmail no está conectado: ejecuta `dayana --google-login` en una terminal o conéctalo en Ajustes > Apps";
/// Sin credenciales de Google para Drive.
pub const DRIVE_NOT_CONNECTED: &str = "Drive no está conectado: ejecuta `dayana --google-login` en una terminal o conéctalo en Ajustes > Apps";
/// Google ya no acepta el permiso (`invalid_grant`): el mismo texto que el aviso de la isla.
pub use crate::calendar::CALENDAR_RECONNECT;

/// La herramienta `gmail`: envía o responde lo aprobado, sin reintentar (MC-02, MC-06), lista y lee
/// (MC-05) o crea un borrador (MC-06). Los textos de [`GoogleError`] y [`SendError`] no llevan
/// secretos ni nombran Calendar.
async fn gmail_tool(
    gmail: Option<&Gmail>,
    action: &GmailAction,
    cancel: &CancellationToken,
) -> ToolOutput {
    let done = |outcome, content: String| ToolOutput {
        content,
        outcome,
        exit_code: None,
    };
    let Some(gmail) = gmail else {
        return done(Outcome::Error, GMAIL_NOT_CONNECTED.to_owned());
    };
    let (verb, who) = match action {
        GmailAction::Send(mail) => ("Enviado", mail.recipients().collect::<Vec<_>>().join(", ")),
        // Solo se envía lo que enseñó la aprobación: sin plan no hay nada que enviar.
        GmailAction::Reply(reply) => match reply.plan() {
            Some(plan) => ("Respondido", plan.to().to_owned()),
            None => {
                return done(
                    Outcome::Error,
                    "la respuesta no se preparó; no se envió el correo".to_owned(),
                );
            }
        },
        GmailAction::List { query } => {
            return gmail_reading(cancel, gmail.list(query.as_deref())).await;
        }
        GmailAction::Read { id } => return gmail_reading(cancel, gmail.read(id)).await,
        GmailAction::Draft(mail) => {
            // Un borrador a medias no envía nada: el «para» solo puede dejarlo creado.
            if cancel.is_cancelled() {
                return done(
                    Outcome::Cancelled,
                    "cancelado; no se creó el borrador".to_owned(),
                );
            }
            return tokio::select! {
                biased;
                () = cancel.cancelled() => done(
                    Outcome::Cancelled,
                    format!("{} (se canceló a mitad)", crate::gmail::UNKNOWN_DRAFTED),
                ),
                out = gmail.draft(mail) => out,
            };
        }
    };
    // Cancelado antes de empezar: seguro que no salió.
    if cancel.is_cancelled() {
        return done(
            Outcome::Cancelled,
            "cancelado; no se envió el correo".to_owned(),
        );
    }
    let sent = tokio::select! {
        biased;
        () = cancel.cancelled() => return done(
            Outcome::Cancelled,
            format!("{UNKNOWN_SENT}: se canceló a mitad; compruébalo en Gmail antes de reenviarlo"),
        ),
        sent = gmail.send(action) => sent,
    };
    match sent {
        Ok(id) => done(Outcome::Ok, format!("{verb} a {who} (id {id})")),
        Err(e) => done(Outcome::Error, e.to_string()),
    }
}

/// `list` y `read` de Gmail solo leen: un «para» corta sin dejar nada a medias y sin hablar de envíos
/// (no es «no se sabe si se envió»). Cancelado antes de empezar, no sale ninguna petición.
async fn gmail_reading(
    cancel: &CancellationToken,
    work: impl Future<Output = ToolOutput>,
) -> ToolOutput {
    tokio::select! {
        biased;
        () = cancel.cancelled() => crate::tools::done(Outcome::Cancelled, crate::tools::CANCELLED),
        out = work => out,
    }
}

/// La herramienta `calendar`: los eventos de los días pedidos, de medianoche local a medianoche
/// local, con [`format_events`]. Los errores de [`GoogleError`] no llevan secretos ni la URL.
async fn calendar_tool(
    calendar: Option<&Calendar>,
    action: &CalendarAction,
    cancel: &CancellationToken,
) -> ToolOutput {
    let done = |outcome, content: String| ToolOutput {
        content,
        outcome,
        exit_code: None,
    };
    let Some(calendar) = calendar else {
        return done(Outcome::Error, CALENDAR_NOT_CONNECTED.to_owned());
    };
    let days = match action {
        CalendarAction::Today => localtime::today().map(|d| (d.clone(), d)),
        CalendarAction::Range { from, to } => Some((from.clone(), to.clone())),
    };
    // `Range` ya llega validado (`tools::calendar_action`); `None` aquí es que SQLite no abrió.
    let Some(range) = days.and_then(|(from, to)| localtime::day_bounds_utc(&from, &to)) else {
        return done(
            Outcome::Error,
            "no se pudieron calcular las fechas del calendario".to_owned(),
        );
    };
    let listed = tokio::select! {
        listed = calendar.events(&range.min, &range.max) => listed,
        () = cancel.cancelled() => return done(Outcome::Cancelled, "cancelado".to_owned()),
    };
    match listed {
        Ok(events) => done(Outcome::Ok, format_events(&events)),
        Err(GoogleError::Revoked) => done(Outcome::Error, CALENDAR_RECONNECT.to_owned()),
        Err(e) => done(Outcome::Error, format!("No pude leer Google Calendar: {e}")),
    }
}
