//! El ejecutor real de Linux: grupo de procesos propio, `killpg` y la barrera de Landlock.

use super::{CmdEnv, CmdMode, CmdOutput, CmdSpec, CommandRunner};
use crate::barrier;
use crate::reaper::{self, Own};
use rustix::io::Errno;
use rustix::process::{Pid, Signal, kill_process_group};
use std::future::Future;
use std::io;
use std::os::unix::process::ExitStatusExt;
use std::pin::Pin;
use std::process::{ExitStatus, Stdio};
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
            CmdMode::Capture | CmdMode::Unapproved | CmdMode::Approved | CmdMode::Detached => CAP,
        };
        let flood = if spec.mode == CmdMode::Approved {
            usize::MAX
        } else {
            MAX_DISCARD
        };
        let pipe = || match spec.mode {
            CmdMode::Capture
            | CmdMode::Unapproved
            | CmdMode::Approved
            | CmdMode::CaptureUpTo(_) => Stdio::piped(),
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
