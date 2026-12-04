//! `process_list` y `process_kill` con `/proc` y `pidfd` (RF-07.9, RF-05.10, D-3, F2-U15b).
//!
//! Sin programas externos: se lee `/proc` (raíz inyectable para las pruebas) y la señal va por un
//! pidfd, que fija el proceso entre la comprobación y el envío. Al modelo le llegan textos fijos; el
//! detalle de los errores solo va a `tracing`.

use crate::exec::ToolOutput;
use crate::policy::Authorized;
use crate::policy::risk::PolicyEnv;
use crate::procfs::{self, PROC_ROOT};
use crate::tools::validate::clean_field;
use crate::tools::{Action, CANCELLED, Halted, SystemAction, blocking, done};
use dayana_common::db::Outcome;
use dayana_common::proc::pidfd_pid;
use rustix::io::Errno;
use rustix::process::{Pid, PidfdFlags, Signal, pidfd_open, pidfd_send_signal};
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::os::fd::AsFd;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::str::FromStr;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

/// Los que más memoria usan.
const MAX_LISTED: usize = 30;
/// Lista protegida (D-3): prefijos del *basename* del `exe`, sin distinguir mayúsculas. La segunda
/// mitad la amplió el usuario el 2026-11-12: llaveros, agentes, `sudo`, portales y demonios de sesión.
const PROTECTED: [&str; 21] = [
    "gnome-shell",
    "gnome-session",
    "systemd",
    "dbus",
    "pipewire",
    "wireplumber",
    "Xwayland",
    "polkit",
    "gdm",
    "gnome-keyring",
    "ssh-agent",
    "gpg-agent",
    "pkexec",
    "sudo",
    "xdg-",
    "at-spi",
    "ibus",
    "gsd-",
    "gvfs",
    "sshd",
    // El agente SSH y el diálogo del llavero en GNOME 48: `gcr-ssh-agent`, `gcr-prompter`.
    "gcr-",
];
/// Del mismo grupo D-3, con su propio texto; cubre también `dayana-ui`.
const SELF_PREFIX: &str = "dayana";

const NOT_MINE: &str = "ese proceso no es tuyo; no se cerró";
const UNKNOWN: &str = "no se pudo comprobar qué proceso es; no se cerró";
const MYSELF: &str = "no puedo cerrarme a mí misma";
const ANCESTOR: &str = "Dayana depende de ese proceso; no se cierra";
const CHAIN_UNKNOWN: &str = "no se pudo comprobar de qué procesos depende Dayana; no se cerró";
const CHANGED: &str = "el proceso cambió mientras se comprobaba; no se cerró";
const NO_SUCH: &str = "no existe ningún proceso con ese número";
const KILL_FAILED: &str = "no se pudo cerrar el proceso";
const LIST_FAILED: &str = "no se pudo leer la lista de procesos";
const NONE_MINE: &str = "no hay procesos tuyos";

/// Datos de un proceso leídos de `/proc/<pid>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcInfo {
    pub pid: u32,
    /// `Uid:` entero: real, efectivo, guardado y de archivos. `None` si falta o está mal formado.
    pub uids: Option<[u32; 4]>,
    pub name: String,
    /// Basename del `exe`, sin « (deleted)».
    pub exe: Option<String>,
    pub rss_kb: Option<u64>,
}

/// Lee `<proc_root>/<pid>/status` (`Name:`, los cuatro `Uid:` y `VmRSS:`) y el *basename* de
/// `exe`. Un `status` que falta es error; un `exe` ilegible (hilo del núcleo, proceso ajeno o no
/// volcable) da `exe: None`, y un `Uid:` o un `VmRSS:` ausente o mal formado, `None`.
pub fn read_info_in(proc_root: &Path, pid: u32) -> io::Result<ProcInfo> {
    let dir = proc_root.join(pid.to_string());
    // `Name:` lo elige el propio proceso y puede no ser UTF-8: se sustituye en vez de fallar.
    let raw = fs::read(dir.join("status"))?;
    let status = String::from_utf8_lossy(&raw);
    let field = |key: &str| status.lines().find_map(|line| line.strip_prefix(key));
    // El núcleo escribe «Name:\t<nombre>»; el nombre puede llevar espacios.
    let name = match field("Name:") {
        Some(value) => value.trim_start_matches('\t').to_owned(),
        None => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("sin Name: en el status del PID {pid}"),
            ));
        }
    };
    let exe = match fs::read_link(dir.join("exe")) {
        Ok(link) => exe_name(link.as_os_str()),
        Err(e) => {
            tracing::debug!("process: sin exe legible para el PID {pid}: {e}");
            None
        }
    };
    let uids = parse_uids(field("Uid:"));
    if uids.is_none() {
        tracing::debug!("process: Uid: ausente o mal formado en el PID {pid}");
    }
    Ok(ProcInfo {
        pid,
        uids,
        name,
        exe,
        rss_kb: first_number(field("VmRSS:")),
    })
}

/// Primer número de un campo de `status`. `None` si falta o no es un número: `list_in` omite lo que
/// no tiene RSS.
fn first_number<T: FromStr>(value: Option<&str>) -> Option<T> {
    // `.ok()`: un número ilegible es «desconocido», y eso ya es un estado que se maneja.
    value?.split_whitespace().next()?.parse().ok()
}

/// Exactamente cuatro uid; si falta alguno, sobra o no es un número, `None`.
fn parse_uids(value: Option<&str>) -> Option<[u32; 4]> {
    let mut fields = value?.split_whitespace();
    let mut uids = [0; 4];
    for uid in &mut uids {
        // `.ok()`: un uid ilegible deja el proceso sin dueño conocido, y `refusal` lo rechaza.
        *uid = fields.next()?.parse().ok()?;
    }
    fields.next().is_none().then_some(uids)
}

/// Basename de un enlace `exe`, sin el « (deleted)» que añade el núcleo si el binario se borró.
fn exe_name(link: &OsStr) -> Option<String> {
    let bytes = link.as_bytes();
    let bytes = bytes.strip_suffix(b" (deleted)").unwrap_or(bytes);
    Path::new(OsStr::from_bytes(bytes))
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
}

/// Antecesores de `from` hacia arriba, sin incluirlo, hasta el 1 incluido.
///
/// Se para si un `PPid` no se puede leer, si es 0 (el padre está fuera de este espacio de PID), si
/// se repite (un ciclo, que solo da un `/proc` falso) o al pasar de [`procfs::MAX_ANCESTORS`] (como no llega al 1, `kill_in` rechaza). Quien necesite
/// la cadena entera mira que acabe en 1.
pub fn ancestors_in(proc_root: &Path, from: u32) -> Vec<u32> {
    let chain = procfs::ancestors(proc_root, from);
    if let Some(e) = &chain.broken {
        tracing::debug!("process: la cadena de antecesores del PID {from} se cortó: {e}");
    }
    chain.ids
}

/// Por qué no se cierra `info`, o `None` si se puede. El orden importa: primero lo que no es del
/// usuario o no se sabe qué es; después, la lista D-3 y los antecesores del demonio.
pub fn refusal(info: &ProcInfo, own_uid: u32, ancestors: &[u32]) -> Option<String> {
    // Los cuatro: un setuid de root lanzado por el usuario (`pkexec`, `sudo`, `passwd`) tiene su uid
    // real, pero lo que hace es de root, y cortarlo puede dejar a medias un `dpkg`.
    if info.uids != Some([own_uid; 4]) {
        return Some(NOT_MINE.to_owned());
    }
    let Some(exe) = info.exe.as_deref() else {
        return Some(UNKNOWN.to_owned());
    };
    if has_prefix(exe, SELF_PREFIX) {
        return Some(MYSELF.to_owned());
    }
    if is_protected(exe) {
        return Some(format!(
            "es un proceso del sistema ({}); no se cierra",
            clean_field(exe)
        ));
    }
    if ancestors.contains(&info.pid) {
        return Some(ANCESTOR.to_owned());
    }
    None
}

/// D-3 entera: el propio Dayana y la lista del sistema.
fn is_protected(exe: &str) -> bool {
    has_prefix(exe, SELF_PREFIX) || PROTECTED.iter().any(|prefix| has_prefix(exe, prefix))
}

/// Prefijo ASCII sin distinguir mayúsculas. `get` da `None` si el corte no cae entre caracteres, y
/// entonces tampoco puede coincidir con un prefijo ASCII.
fn has_prefix(name: &str, prefix: &str) -> bool {
    name.get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

/// Los procesos de `own_uid` bajo `proc_root` que más memoria usan, uno por línea:
/// «1234 · firefox · 512 MB», con « (protegido)» si `process_kill` no lo cerraría por su `exe`. Los
/// que no tienen `VmRSS` (hilos del núcleo, zombis) no salen. Si alguno no se pudo leer, se dice al
/// final.
pub fn list_in(proc_root: &Path, own_uid: u32) -> ToolOutput {
    let entries = match fs::read_dir(proc_root) {
        Ok(entries) => entries,
        Err(e) => {
            tracing::warn!("process.list: no se pudo leer {}: {e}", proc_root.display());
            return done(Outcome::Error, LIST_FAILED);
        }
    };
    let mut own: Vec<(u64, ProcInfo)> = Vec::new();
    let mut unreadable = 0usize;
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(e) => {
                tracing::warn!(
                    "process.list: entrada ilegible en {}: {e}",
                    proc_root.display()
                );
                unreadable += 1;
                continue;
            }
        };
        // Solo las carpetas con nombre numérico son procesos (`self`, `sys`… no).
        let Some(Ok(pid)) = entry.file_name().to_str().map(str::parse::<u32>) else {
            continue;
        };
        match read_info_in(proc_root, pid) {
            // Sin dueño conocido no se sabe si es suyo; `read_info_in` ya dejó el `debug`.
            Ok(ProcInfo { uids: None, .. }) => unreadable += 1,
            Ok(info) if info.uids == Some([own_uid; 4]) => match info.rss_kb {
                Some(rss) => own.push((rss, info)),
                // Es suyo y no sale: que no parezca que no existe (G2 de F2, SF B4).
                None => unreadable += 1,
            },
            // De otro usuario, o setuid: no es suyo, y no falta nada.
            Ok(_) => {}
            // Terminó entre `read_dir` y la lectura: ya no está, no falta.
            Err(e) if vanished(&e) => {}
            Err(e) => {
                tracing::debug!("process.list: no se pudo leer el PID {pid}: {e}");
                unreadable += 1;
            }
        }
    }
    if unreadable > 0 {
        tracing::warn!("process.list: {unreadable} procesos no se pudieron leer");
    }
    if own.is_empty() {
        // Sin ninguno legible, «no hay procesos tuyos» podría ser falso.
        return if unreadable > 0 {
            done(Outcome::Error, LIST_FAILED)
        } else {
            done(Outcome::Ok, NONE_MINE)
        };
    }
    own.sort_by(|(a_rss, a), (b_rss, b)| b_rss.cmp(a_rss).then(a.pid.cmp(&b.pid)));
    let mut lines: Vec<String> = own
        .iter()
        .take(MAX_LISTED)
        .map(|(rss, info)| {
            // Sin `exe` legible (los no volcables, como `ssh-agent`) `kill_in` tampoco lo cierra.
            let mark = if info.exe.as_deref().is_none_or(is_protected) {
                " (protegido)"
            } else {
                ""
            };
            format!(
                "{} · {} · {} MB{mark}",
                info.pid,
                clean_field(&info.name),
                rss / 1024
            )
        })
        .collect();
    match unreadable {
        0 => {}
        1 => lines.push("(1 proceso no se pudo leer)".to_owned()),
        n => lines.push(format!("({n} procesos no se pudieron leer)")),
    }
    done(Outcome::Ok, lines.join("\n"))
}

/// El proceso ya no existe: `ENOENT` al abrir o `ESRCH` al leer. También la usa `reaper::sweep`.
pub(crate) fn vanished(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::NotFound || e.raw_os_error() == Some(Errno::SRCH.raw_os_error())
}

/// [`list_in`] sobre `/proc`, en `spawn_blocking`: son cientos de lecturas y el demonio corre en
/// un solo hilo.
pub(crate) async fn list(env: &PolicyEnv, cancel: &CancellationToken) -> ToolOutput {
    let uid = env.uid;
    // Solo lee: no hay nada hecho que esperar.
    match blocking(
        move || list_in(Path::new(PROC_ROOT), uid),
        cancel,
        Duration::ZERO,
    )
    .await
    {
        Ok(out) => out,
        Err(Halted::Cancelled) => done(Outcome::Cancelled, CANCELLED),
        Err(Halted::Failed(e)) => {
            tracing::error!("process.list: falló la tarea de lectura: {e}");
            done(Outcome::Error, LIST_FAILED)
        }
    }
}

/// [`kill_in`] sobre `/proc`. La cancelación se mira antes de empezar: después son unas pocas
/// lecturas y una llamada al sistema, y no se deja a medias.
pub(crate) async fn kill(a: &Authorized, cancel: &CancellationToken) -> ToolOutput {
    if cancel.is_cancelled() {
        return done(Outcome::Cancelled, CANCELLED);
    }
    kill_in(Path::new(PROC_ROOT), a).await
}

/// Envía SIGTERM al proceso de la `process_kill` autorizada si es del usuario y no está protegido
/// (D-3), en este orden: abrir el pidfd, leer `/proc`, decidir con [`refusal`], comprobar que el
/// pidfd sigue siendo del mismo número y señalar por él. No espera a que termine. Pide la
/// `Authorized`, como `fs::trash`: no se señala nada sin pasar por `authorize` (G2 de F2, TD M2).
///
/// Sin `spawn_blocking`: son unas pocas lecturas de `/proc`, que el núcleo genera en memoria.
// Pública y oculta solo porque `tests/process.rs` la prueba con un `/proc` falso.
#[doc(hidden)]
pub async fn kill_in(proc_root: &Path, a: &Authorized) -> ToolOutput {
    let Action::System(SystemAction::ProcessKill { pid }) = a.action() else {
        tracing::error!(
            action = a.action().kind(),
            "process.kill: la acción autorizada no es process_kill"
        );
        return done(
            Outcome::NotExecuted,
            "no es una acción de cerrar un proceso; no se ejecutó",
        );
    };
    signal_in(proc_root, a.env(), *pid)
}

/// El cuerpo de [`kill_in`], con el número y el entorno ya sacados de la `Authorized`.
fn signal_in(proc_root: &Path, env: &PolicyEnv, pid: u32) -> ToolOutput {
    // Defensa en profundidad: `classify` ya rechaza el propio demonio, `pid <= 1` y `> i32::MAX`.
    if pid == env.daemon_pid {
        return refused(pid, MYSELF);
    }
    let target = match i32::try_from(pid).map(Pid::from_raw) {
        Ok(Some(target)) => target,
        // 0 o más de `i32::MAX`: no es el número de ningún proceso.
        Ok(None) | Err(_) => return no_such(pid),
    };
    // 1. El pidfd fija el proceso: desde aquí, el número no puede pasar a otro sin que se note.
    let fd = match pidfd_open(target, PidfdFlags::empty()) {
        Ok(fd) => fd,
        Err(Errno::SRCH) => return no_such(pid),
        Err(e) => {
            tracing::warn!("process.kill: pidfd_open({pid}) falló: {e}");
            return done(Outcome::Error, KILL_FAILED);
        }
    };
    // 2. Qué es y quién depende de él.
    let info = match read_info_in(proc_root, pid) {
        Ok(info) => info,
        Err(e) if vanished(&e) => return no_such(pid),
        Err(e) => {
            tracing::warn!("process.kill: no se pudo leer el PID {pid}: {e}");
            return refused(pid, UNKNOWN);
        }
    };
    let procfs::Chain {
        ids: ancestors,
        broken,
    } = procfs::ancestors(proc_root, env.daemon_pid);
    // 3. La decisión.
    if let Some(why) = refusal(&info, env.uid, &ancestors) {
        return refused(pid, &why);
    }
    // Sin la cadena entera hasta el 1 no se sabe si es un antecesor del demonio: no se cierra.
    if env.daemon_pid != 1 && ancestors.last() != Some(&1) {
        // Con el motivo del corte (G2 de F2, SF BAJO-2): `broken` es `None` solo si llegó al 1.
        tracing::warn!(
            motivo = ?broken,
            "process.kill: la cadena de padres del demonio no llega al 1: {ancestors:?}"
        );
        return refused(pid, CHAIN_UNKNOWN);
    }
    // 4. Si murió y el número se reutilizó mientras se leía `/proc`, lo leído era de otro.
    match pidfd_pid(fd.as_fd()) {
        Ok(now) if u32::try_from(now) == Ok(pid) => {}
        Ok(now) => {
            tracing::warn!("process.kill: el pidfd de {pid} ahora es de {now}");
            return refused(pid, CHANGED);
        }
        Err(e) => {
            tracing::warn!("process.kill: no se pudo leer el pidfd de {pid}: {e}");
            return refused(pid, UNKNOWN);
        }
    }
    // 5. La señal va al proceso fijado, no al número.
    // límite aceptado: el pidfd no ve un `execve`. Si el proceso pasa a otro programa entre la lectura
    // de `/proc` y la señal, la recibe igual. Hace falta código del usuario ya en marcha, que podría
    // cerrarlo sin Dayana (el mismo límite que en `policy::caller`).
    match pidfd_send_signal(&fd, Signal::TERM) {
        Ok(()) => {
            tracing::info!("process.kill: SIGTERM a {pid}");
            done(
                Outcome::Ok,
                format!(
                    "enviada la orden de cerrar a {pid} ({})",
                    clean_field(&info.name)
                ),
            )
        }
        Err(Errno::SRCH) => no_such(pid),
        Err(e) => {
            tracing::warn!("process.kill: pidfd_send_signal a {pid} falló: {e}");
            done(Outcome::Error, KILL_FAILED)
        }
    }
}

fn no_such(pid: u32) -> ToolOutput {
    tracing::info!("process.kill: no existe el PID {pid}");
    done(Outcome::Error, NO_SUCH)
}

fn refused(pid: u32, why: &str) -> ToolOutput {
    tracing::info!("process.kill: no se cierra {pid}: {why}");
    done(Outcome::NotExecuted, why)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(daemon_pid: u32) -> PolicyEnv {
        PolicyEnv::for_tests("/home/prueba", daemon_pid)
    }

    // `classify` ya niega estos números, así que por `kill_in` no llegan: se prueba la defensa de
    // dentro. Con un `/proc` vacío nada puede recibir una señal aunque faltara la comprobación: daría
    // «no existe» en lugar del texto esperado.
    #[test]
    fn el_propio_demonio_no_se_cierra_aunque_llegue_hasta_aqui() {
        let empty = tempfile::TempDir::new().expect("tempdir");
        let me = std::process::id();
        let out = signal_in(empty.path(), &env(me), me);
        assert_eq!(out.outcome, Outcome::NotExecuted, "{}", out.content);
        assert_eq!(out.content, MYSELF);
    }

    #[test]
    fn un_numero_fuera_de_rango_no_es_ningun_proceso() {
        let empty = tempfile::TempDir::new().expect("tempdir");
        // 0 no es un proceso; 2^31 no cabe en un `pid_t`. Ninguno llega a abrir un pidfd.
        for pid in [0, i32::MAX.unsigned_abs() + 1] {
            let out = signal_in(empty.path(), &env(4242), pid);
            assert_eq!(out.outcome, Outcome::Error, "{pid}");
            assert_eq!(out.content, NO_SUCH, "{pid}");
        }
    }
}
