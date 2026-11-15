//! F2-U19 (R-21, CC-09.10, RF-05): el demonio como *subreaper*. Lo que se suelta de su árbol
//! (`setsid`, doble fork) sigue descendiendo de él, así que un `dayana-ui` suelto no pasa por
//! `Window`; y los huérfanos que adopta se recogen al morir, por SIGCHLD.
//!
//! El riesgo es quitarle un hijo a su dueño (tokio, `SudoSlot`), que lo recoge por su pid y se
//! quedaría sin código de salida (`ECHILD`). Por eso los hijos propios se lanzan con [`spawn_own`],
//! que los apunta en un registro, y [`sweep`] solo recoge zombis que no estén en él, siempre por pid
//! concreto (nunca `waitpid(-1)` ni `P_ALL`).

use std::collections::BTreeSet;
use std::fs;
use std::future::Future;
use std::io;
use std::os::fd::{BorrowedFd, RawFd};
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use rustix::io::{Errno, FdFlags, fcntl_setfd};
use rustix::process::{Pid, WaitOptions, getpid, set_child_subreaper, waitpid};
use tokio::signal::unix::{SignalKind, signal};

use crate::procfs::PROC_ROOT;
use crate::tools::process::vanished;

/// Pids de los hijos propios sin recoger. Global, como la bandera de *subreaper*: es del proceso.
static OWN: Mutex<BTreeSet<u32>> = Mutex::new(BTreeSet::new());

/// El candado del registro, también si está envenenado. Un pánico con él tomado (en el `spawn` o el
/// `pid` de [`spawn_own`], antes del `insert`) no deja el `BTreeSet` a medias: solo se toca con
/// `insert` y `remove`, que no saltan a mitad. El registro sigue completo (un hijo que se soltó en
/// el pánico ya no tiene dueño) y recuperarlo no puede quitarle un hijo a nadie. Negarse dejaría al
/// demonio vivo pero sin lanzar ni recoger, y systemd no lo reiniciaría.
fn registry() -> MutexGuard<'static, BTreeSet<u32>> {
    OWN.lock().unwrap_or_else(|poisoned| {
        tracing::error!("registro de hijos propios envenenado: se recupera, sigue completo");
        // Se avisa una vez por pánico, no en cada uso.
        OWN.clear_poison();
        poisoned.into_inner()
    })
}

/// Guarda del pid de un hijo propio: al soltarse lo borra del registro. Su dueño la guarda junto al
/// hijo y la suelta después de recogerlo.
#[derive(Debug)]
#[must_use = "al soltarla el hijo deja de ser propio"]
pub struct Own(u32);

impl Own {
    /// El pid del hijo, tal como quedó apuntado.
    #[must_use]
    pub fn pid(&self) -> u32 {
        self.0
    }
}

impl Drop for Own {
    fn drop(&mut self) {
        registry().remove(&self.0);
    }
}

/// Declara al proceso *subreaper* (`PR_SET_CHILD_SUBREAPER`): los huérfanos de sus descendientes
/// pasan a ser hijos suyos y no de `systemd --user` ni del PID 1.
pub fn become_subreaper() -> io::Result<()> {
    set_child_subreaper(Some(getpid())).map_err(io::Error::from)
}

/// Lanza un hijo propio con `spawn` y apunta su pid (`pid`) con el candado del registro tomado:
/// así `sweep` nunca ve a un hijo propio sin apuntar. Sin pid no hay nada que apuntar ni que
/// proteger, y da `Err` como un fallo de lanzamiento.
///
/// Justo antes marca `FD_CLOEXEC` en los descriptores ≥ 3 del demonio (ADR-22, R-35): el hijo solo
/// hereda 0, 1 y 2. Si no puede, no lanza nada y da `Err` (falla cerrado).
// shortcut: un `BTreeSet`, no un contador; si un pid recogido se reutilizase para otro hijo propio
// antes de soltar su `Own`, al soltarla el nuevo saldría del registro. Exige que el contador de pids
// dé la vuelta a `pid_max` (4 194 304 en Debian 13) dentro de esa ventana: en `exec.rs` dura hasta el
// final de `run` (incluidos el drenaje y `PIPE_GRACE`), no un instante. El fallo solo sería un
// `ECHILD` del dueño (sin código de salida, nunca un permiso). Pasar a contador si se ve alguna vez.
// Si `exec::supervise` deja de esperar al líder (estado `None`, M2), su `Own` se suelta antes de
// recogerlo: desde ahí `sweep` y la cola de huérfanos de tokio compiten por él, y el que pierde ve
// `ECHILD`, que ambos toleran.
pub fn spawn_own<C>(
    spawn: impl FnOnce() -> io::Result<C>,
    pid: impl FnOnce(&C) -> Option<u32>,
) -> io::Result<(C, Own)> {
    let mut own = registry();
    // Con el candado tomado, como el `spawn`: dos lanzamientos no se cruzan entre barrido y `fork`.
    mark_all_cloexec().map_err(|e| {
        // `other` y no el `kind` de `e`: un `NotFound` de `/proc` se contaría como «programa no
        // encontrado» (`exec::cause`).
        io::Error::other(format!("no se pudo marcar CLOEXEC en /proc/self/fd: {e}"))
    })?;
    let child = spawn()?;
    // Solo es `None` si el hijo ya está recogido (`tokio::process::Child`): no hay pid que apuntar.
    let Some(pid) = pid(&child) else {
        return Err(io::Error::other("el proceso se lanzó pero no tiene pid"));
    };
    own.insert(pid);
    Ok((child, Own(pid)))
}

/// `FD_CLOEXEC` en todos los descriptores ≥ 3 del demonio: antes de cada hijo y antes del re-exec
/// de `ReloadConfig` (F4-U10, C13), para que el demonio nuevo no herede los del viejo.
pub fn mark_all_cloexec() -> io::Result<()> {
    mark_cloexec_in(&Path::new(PROC_ROOT).join("self/fd"))
}

/// Pone `FD_CLOEXEC` en cada descriptor ≥ 3 que liste `dir` (en producción, `/proc/self/fd`). Marca,
/// no cierra: el padre los sigue usando. Se saltan los nombres que no son números y los < 3. `Err`
/// si no se puede leer `dir` o marcar un descriptor abierto: uno sin marcar podría heredarse.
fn mark_cloexec_in(dir: &Path) -> io::Result<()> {
    // El descriptor de este mismo `read_dir` sale en la lista; ya lleva `CLOEXEC` y marcarlo es inocuo.
    for entry in fs::read_dir(dir)? {
        // Sin `continue`: una entrada ilegible podría ser un descriptor sin marcar.
        let entry = entry?;
        let Some(Ok(n)) = entry.file_name().to_str().map(str::parse::<RawFd>) else {
            continue;
        };
        if n < 3 {
            continue;
        }
        // SAFETY: Excepción 1 de ADR-22 (CC-10.6), el único `unsafe` de producción. `n` sale de
        // `parse::<RawFd>` y es ≥ 3, así que nunca vale -1. No se garantiza que siga abierto: otro
        // hilo pudo cerrarlo o reabrirlo tras listarlo. Por eso el préstamo nunca se usa como
        // propietario (no cierra, no lee, no escribe): solo va a `fcntl(F_SETFD)`, que con un número
        // ya no válido falla limpio con `EBADF`. Si se reabrió con otro archivo, solo cambia su
        // herencia en un `exec`.
        #[allow(unsafe_code)]
        let fd = unsafe { BorrowedFd::borrow_raw(n) };
        // En Linux `FD_CLOEXEC` es el único indicador del descriptor: fijarlo no pisa ningún otro.
        match fcntl_setfd(fd, FdFlags::CLOEXEC) {
            Ok(()) => {}
            Err(Errno::BADF) => {
                tracing::debug!(fd = n, "reaper: el descriptor se cerró al marcarlo")
            }
            // El número va en el mensaje y el `errno` en el texto de `e` (`Display` de rustix).
            Err(e) => return Err(io::Error::other(format!("descriptor {n}: {e}"))),
        }
    }
    Ok(())
}

/// ¿Está `pid` en el registro de hijos propios? Solo para las pruebas.
#[doc(hidden)]
#[must_use]
pub fn is_own(pid: u32) -> bool {
    registry().contains(&pid)
}

/// Recoge los hijos zombis que no son de nadie (los huérfanos adoptados) y devuelve cuántos. `Err`
/// solo si no se puede abrir `/proc`. E/S síncrona: fuera del hilo de tokio (`spawn_blocking`).
pub fn sweep() -> io::Result<usize> {
    // Fase 1, sin el candado (la E/S sobre `/proc` no frena a `spawn_own`).
    let candidates = zombie_children(std::process::id())?;
    let mut reaped = 0;
    // Fase 2, con el candado por cada candidato. Es igual de seguro que tenerlo durante todo el
    // barrido: un hijo propio se apunta con el mismo candado en el que nace, así que con él tomado
    // todo hijo propio está apuntado. Si el pid se ha reutilizado desde la fase 1, por un hijo propio
    // nuevo está apuntado y se salta; por un adoptado, se puede recoger igual que el anterior.
    for pid in candidates {
        let own = registry();
        if own.contains(&pid) {
            continue;
        }
        // Un pid de `/proc` siempre cabe en `i32` y es positivo; si no, no es un proceso.
        let Some(target) = i32::try_from(pid).ok().and_then(Pid::from_raw) else {
            continue;
        };
        // `Some(target)`: por su pid. `None` sería `waitpid(-1)` y podría robarle un hijo a su dueño.
        match waitpid(Some(target), WaitOptions::NOHANG) {
            Ok(Some(_)) => reaped += 1,
            // Un líder zombi con hilos vivos aún no se puede recoger: ya llegará su SIGCHLD.
            Ok(None) => {}
            // Ya no es hijo nuestro: lo recogió otro entre las dos fases.
            Err(Errno::CHILD) => tracing::debug!(pid, "reaper: ya no es hijo nuestro"),
            Err(e) => tracing::warn!(pid, "reaper: waitpid falló: {e}"),
        }
        drop(own);
    }
    Ok(reaped)
}

/// Los pids de `/proc` en estado `Z` cuyo `PPid` es `me`. Es defensa en profundidad: con `NOHANG`,
/// `waitpid` sobre un hijo vivo da `Ok(None)` y sobre uno ajeno `ECHILD`, así que solo evita
/// llamadas (y candados) de más. `Err` solo si no se puede abrir `/proc`.
fn zombie_children(me: u32) -> io::Result<Vec<u32>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(PROC_ROOT)? {
        let entry = match entry {
            Ok(entry) => entry,
            Err(e) => {
                tracing::debug!("reaper: entrada ilegible en /proc: {e}");
                continue;
            }
        };
        // Solo las carpetas con nombre numérico son procesos (`self`, `sys`… no).
        let Some(Ok(pid)) = entry.file_name().to_str().map(str::parse::<u32>) else {
            continue;
        };
        let stat = match fs::read(format!("{PROC_ROOT}/{pid}/stat")) {
            Ok(stat) => stat,
            // Terminó y lo recogió otro (su antiguo padre) entre `read_dir` y la lectura.
            Err(e) if vanished(&e) => continue,
            Err(e) => {
                tracing::debug!(pid, "reaper: no se pudo leer su stat: {e}");
                continue;
            }
        };
        if state_and_ppid(&stat) == Some((b'Z', me)) {
            found.push(pid);
        }
    }
    Ok(found)
}

/// Estado y `PPid` de un `/proc/<pid>/stat`. Van tras el último `)`: el nombre (`comm`) va entre
/// paréntesis y puede llevar `)`, espacios y bytes que no son UTF-8.
fn state_and_ppid(stat: &[u8]) -> Option<(u8, u32)> {
    let close = stat.iter().rposition(|&b| b == b')')?;
    let mut fields = stat
        .get(close + 1..)?
        .split(u8::is_ascii_whitespace)
        .filter(|f| !f.is_empty());
    let state = *fields.next()?.first()?;
    // `.ok()`: un `PPid` ilegible no se recoge, que es lo seguro.
    let ppid = std::str::from_utf8(fields.next()?).ok()?.parse().ok()?;
    Some((state, ppid))
}

/// Instala la escucha de SIGCHLD (dentro de un runtime de tokio) y devuelve el bucle que barre: uno
/// al empezar y otro por cada señal. Sin temporizador (CC-01): en reposo no gasta CPU. Las señales que
/// se juntan no pierden nada, porque cada barrido recoge a todos. Solo termina si se cierra el
/// controlador de señales de tokio.
pub fn watch() -> io::Result<impl Future<Output = ()>> {
    // Aquí y no dentro del bucle: un fallo sale al arrancar.
    let mut sigchld = signal(SignalKind::child())?;
    Ok(async move {
        loop {
            // shortcut: un barrido de `/proc` entero por cada SIGCHLD; si se ve coste (muchos hijos seguidos), agrupar las señales con una espera de 50 ms antes de barrer.
            match tokio::task::spawn_blocking(sweep).await {
                Ok(Ok(0)) => {}
                Ok(Ok(n)) => tracing::debug!(recogidos = n, "reaper: huérfanos recogidos"),
                // Sin `/proc` no se recoge nada en este barrido; el siguiente SIGCHLD lo reintenta.
                Ok(Err(e)) => tracing::error!("reaper: no se pudo leer /proc: {e}"),
                Err(e) if e.is_panic() => {
                    tracing::error!(error = %e, "reaper: el barrido entró en pánico");
                }
                Err(e) => tracing::warn!(error = %e, "reaper: el barrido falló"),
            }
            if sigchld.recv().await.is_none() {
                tracing::error!("reaper: se cerró la escucha de SIGCHLD");
                return;
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::os::fd::{AsFd, AsRawFd};

    #[test]
    fn the_cloexec_sweep_fails_closed_without_the_directory() {
        let dir = tempfile::TempDir::new().unwrap();
        assert!(mark_cloexec_in(&dir.path().join("no-existe")).is_err());
    }

    #[test]
    fn the_cloexec_sweep_skips_non_numbers_and_stdio_and_marks_from_3_up() {
        // Un descriptor sin `CLOEXEC` en un número conocido (≥ 50), no en el que toque. El borde
        // (el 3 exacto) va en `tests/cloexec_edge.rs`: aquí el 3 lo puede tener otra prueba.
        let file = rustix::io::fcntl_dupfd_cloexec(tempfile::tempfile().unwrap(), 50).unwrap();
        fcntl_setfd(&file, FdFlags::empty()).unwrap();
        let n = file.as_raw_fd();
        assert!(n >= 50, "el descriptor debía ser ≥ 50, es {n}");
        let stdio = || {
            [
                rustix::io::fcntl_getfd(io::stdin().as_fd()),
                rustix::io::fcntl_getfd(io::stdout().as_fd()),
                rustix::io::fcntl_getfd(io::stderr().as_fd()),
            ]
        };
        let before = stdio();
        // Un `/proc/self/fd` falso: stdio, nombres que no son descriptores y uno que no está
        // abierto (`EBADF`, que no aborta).
        let dir = tempfile::TempDir::new().unwrap();
        let n_name = n.to_string();
        for name in [
            "0",
            "1",
            "2",
            "-1",
            "abc",
            "7x",
            "99999999999",
            "999999",
            &n_name,
        ] {
            fs::write(dir.path().join(name), b"").unwrap();
        }
        mark_cloexec_in(dir.path()).unwrap();
        assert!(
            rustix::io::fcntl_getfd(&file)
                .unwrap()
                .contains(FdFlags::CLOEXEC),
            "el descriptor {n} quedó sin marcar"
        );
        assert_eq!(stdio(), before, "0, 1 y 2 no se tocan");
    }

    #[test]
    fn state_and_ppid_reads_past_the_last_parenthesis() {
        assert_eq!(state_and_ppid(b"42 (sleep) Z 7 42 42 0"), Some((b'Z', 7)));
        // `comm` con `) Z 1` dentro: manda el último `)`.
        assert_eq!(state_and_ppid(b"42 (a) Z 1 (b) S 9 0 0\n"), Some((b'S', 9)));
        assert_eq!(state_and_ppid(b"42 (\xff\xfe) Z 9 0"), Some((b'Z', 9)));
        assert_eq!(state_and_ppid(b"42 (sleep"), None);
        assert_eq!(state_and_ppid(b"42 (sleep) Z x"), None);
        assert_eq!(state_and_ppid(b"42 (sleep) Z"), None);
    }
}
