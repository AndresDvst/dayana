//! `process_list` y `process_kill` en Windows (W-10c; RF-05.10, CC-12.4, ADR-70 M6). Quién no se
//! cierra lo decide `policy::windows::process`; aquí se abre el proceso una vez, se comprueba y se
//! termina con ese mismo *handle*. Al modelo le llegan textos fijos y nombres saneados.

use std::io;
use std::sync::Arc;
use std::time::Duration;

use super::{MAY_LAND, Os, call, failed};
use crate::exec::ToolOutput;
use crate::policy::windows::process::{ANCESTOR, CHAIN_UNKNOWN, UNKNOWN, ancestors, pid_refusal};
use crate::tools::validate::clean_field;
use crate::tools::{CANCELLED, Halted, blocking, done};
use dayana_common::db::Outcome;
use tokio_util::sync::CancellationToken;

/// Los que más memoria usan.
const MAX_LISTED: usize = 30;
/// Al cancelar, lo que se espera para saber si el cierre llegó a hacerse (y contarlo, CC-12.4).
const KILL_GRACE: Duration = Duration::from_secs(2);
const DENIED: &str = "no tengo permiso para cerrar ese proceso; no se cerró";
const NO_SUCH: &str = "no existe ningún proceso con ese número";
const KILL_FAILED: &str = "no se pudo cerrar el proceso";
const NONE_MINE: &str = "no hay procesos tuyos";
const LIST: &str = "leer la lista de procesos";

/// Los procesos que se dejan consultar y que más memoria usan: «1234 · firefox.exe · 512 MB», con
/// « (protegido)» si `process_kill` no lo cerraría por su imagen. Solo nombres: ni rutas ni líneas
/// de órdenes.
pub(super) async fn list(os: &Arc<dyn Os>, cancel: &CancellationToken) -> ToolOutput {
    call(os, cancel, None, LIST, list_now)
        .await
        .unwrap_or_else(|out| out)
}

fn list_now(os: &dyn Os) -> io::Result<ToolOutput> {
    let protected = os.protected()?;
    let mut seen = Vec::new();
    let mut unreadable = 0usize;
    for entry in os.processes()? {
        let read = os
            .process_open(entry.pid, false)
            .and_then(|handle| Ok((handle.memory()?, handle)));
        let (bytes, handle) = match read {
            Ok(read) => read,
            // Terminó ya, o es de otro usuario o del sistema: no falta nada suyo.
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied
                ) =>
            {
                continue;
            }
            Err(e) => {
                tracing::debug!("process.list: no se pudo leer el PID {}: {e}", entry.pid);
                unreadable += 1;
                continue;
            }
        };
        let marked = match handle.image() {
            Ok(image) => protected.refusal(&image).is_some(),
            // Sin imagen `process_kill` tampoco lo cierra.
            Err(e) => {
                tracing::debug!("process.list: sin imagen para el PID {}: {e}", entry.pid);
                true
            }
        };
        seen.push((bytes, entry.pid, entry.name, marked));
    }
    if unreadable > 0 {
        tracing::warn!("process.list: {unreadable} procesos no se pudieron leer");
    }
    if seen.is_empty() {
        // Sin ninguno legible, «no hay procesos tuyos» podría ser falso.
        return Ok(if unreadable > 0 {
            failed(LIST)
        } else {
            done(Outcome::Ok, NONE_MINE)
        });
    }
    seen.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    let mut lines: Vec<String> = seen
        .into_iter()
        .take(MAX_LISTED)
        .map(|(bytes, pid, name, marked)| {
            let mark = if marked { " (protegido)" } else { "" };
            format!(
                "{pid} · {} · {} MB{mark}",
                clean_field(&name),
                bytes / (1024 * 1024)
            )
        })
        .collect();
    match unreadable {
        0 => {}
        1 => lines.push("(1 proceso no se pudo leer)".to_owned()),
        n => lines.push(format!("({n} procesos no se pudieron leer)")),
    }
    Ok(done(Outcome::Ok, lines.join("\n")))
}

/// Cierra el proceso `pid`, ya autorizado, si no está protegido. `daemon_pid` sale del `PolicyEnv`
/// con que se autorizó.
pub(super) async fn kill(
    os: &Arc<dyn Os>,
    pid: u32,
    daemon_pid: u32,
    cancel: &CancellationToken,
) -> ToolOutput {
    if cancel.is_cancelled() {
        return done(Outcome::Cancelled, CANCELLED);
    }
    // Defensa en profundidad: `classify` ya niega el 0, el 1 y el demonio.
    if let Some(why) = pid_refusal(pid, daemon_pid) {
        return refused(pid, why);
    }
    let own = Arc::clone(os);
    let stop = cancel.clone();
    match blocking(
        move || kill_now(&*own, pid, daemon_pid, &stop),
        cancel,
        KILL_GRACE,
    )
    .await
    {
        Ok(out) => out,
        Err(Halted::Cancelled) => done(Outcome::Cancelled, MAY_LAND),
        Err(Halted::Failed(e)) => {
            tracing::error!("process.kill: falló la tarea: {e}");
            done(Outcome::Error, KILL_FAILED)
        }
    }
}

fn kill_now(os: &dyn Os, pid: u32, daemon_pid: u32, stop: &CancellationToken) -> ToolOutput {
    let protected = match os.protected() {
        Ok(protected) => protected,
        Err(e) => return unknown(pid, "las carpetas protegidas", &e),
    };
    // 1. Abrirlo fija el proceso: mientras el *handle* viva, el número no pasa a otro.
    let handle = match os.process_open(pid, true) {
        Ok(handle) => handle,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return no_such(pid),
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => return refused(pid, DENIED),
        Err(e) => {
            tracing::warn!("process.kill: no se pudo abrir el PID {pid}: {e}");
            return done(Outcome::Error, KILL_FAILED);
        }
    };
    // Windows ignora los dos bits bajos al abrir: `pid + 1` daría otro, quizá el propio demonio.
    match handle.pid() {
        Ok(real) if real == pid => {}
        Ok(real) => {
            tracing::warn!("process.kill: abrir {pid} dio el proceso {real}");
            return no_such(pid);
        }
        Err(e) => return unknown(pid, "su número", &e),
    }
    // 2. Qué es y quién depende de él.
    let image = match handle.image() {
        Ok(image) => image,
        // Terminó entre abrirlo y leer su imagen: ya no hay nada que cerrar.
        Err(e) if e.kind() == io::ErrorKind::NotFound => return no_such(pid),
        Err(e) => return unknown(pid, "su imagen", &e),
    };
    if let Some(why) = protected.refusal(&image) {
        return refused(pid, &why);
    }
    let table: Vec<(u32, u32)> = match os.processes() {
        Ok(all) => all.iter().map(|p| (p.pid, p.parent)).collect(),
        Err(e) => {
            tracing::warn!("process.kill: sin la instantánea de procesos: {e}");
            return refused(pid, CHAIN_UNKNOWN);
        }
    };
    let Some(chain) = ancestors(daemon_pid, &table) else {
        return refused(pid, CHAIN_UNKNOWN);
    };
    if chain.contains(&pid) {
        return refused(pid, ANCESTOR);
    }
    if stop.is_cancelled() {
        return done(Outcome::Cancelled, CANCELLED);
    }
    // 3. Se termina con el mismo *handle* con el que se comprobó.
    // shortcut: `TerminateProcess` sin `WM_CLOSE` previo: puede perder trabajo sin guardar; pedir
    // antes el cierre de sus ventanas si molesta en el PC.
    match handle.terminate() {
        Ok(()) => {
            tracing::info!("process.kill: terminado el {pid}");
            let name = image.rsplit(['\\', '/']).next().unwrap_or(&image);
            done(
                Outcome::Ok,
                format!("proceso {pid} ({}) cerrado", clean_field(name)),
            )
        }
        Err(e) => {
            tracing::warn!("process.kill: no se pudo terminar el {pid}: {e}");
            done(Outcome::Error, KILL_FAILED)
        }
    }
}

fn unknown(pid: u32, what: &str, e: &io::Error) -> ToolOutput {
    tracing::warn!(
        "process.kill: no se pudo leer {what} (PID {pid}): {}",
        clean_field(&e.to_string())
    );
    refused(pid, UNKNOWN)
}

fn no_such(pid: u32) -> ToolOutput {
    tracing::info!("process.kill: no existe el PID {pid}");
    done(Outcome::Error, NO_SUCH)
}

fn refused(pid: u32, why: &str) -> ToolOutput {
    tracing::info!("process.kill: no se cierra {pid}: {why}");
    done(Outcome::NotExecuted, why)
}
