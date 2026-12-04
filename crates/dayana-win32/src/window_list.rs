//! Ventanas de primer nivel y vida de un proceso (W-12a, RF-07.13, ADR-69): de aquí sale el PID de la app
//! de la reunión para el loopback por proceso. Solo lee; no toca ninguna ventana ni proceso.

use std::io;

/// Una ventana visible con título.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowInfo {
    pub pid: u32,
    /// Es de terceros: quien lo muestre lo sanea.
    pub title: String,
}

/// Ventanas de primer nivel visibles y con título (`EnumWindows` + `IsWindowVisible` + `GetWindowTextW`
/// + `GetWindowThreadProcessId`).
pub fn visible_windows() -> io::Result<Vec<WindowInfo>> {
    unimplemented!("W-12a tanda A: visible_windows")
}

/// Si el proceso sigue vivo (`OpenProcess` + `WaitForSingleObject(0)`). Un PID que no existe da
/// `Ok(false)`; acceso denegado da `Ok(true)` (existe).
pub fn process_alive(_pid: u32) -> io::Result<bool> {
    unimplemented!("W-12a tanda A: process_alive")
}

/// Qué dice el error de `OpenProcess`: `ERROR_INVALID_PARAMETER` → no existe, `ERROR_ACCESS_DENIED` →
/// existe; cualquier otro código no decide nada. Se decide con el código ANTES de envolver el error.
// La GREEN la llama desde `process_alive`; mientras tanto solo la usan las pruebas.
#[allow(dead_code)]
fn alive_from_open_error(_code: u32) -> Option<bool> {
    unimplemented!("W-12a tanda A: alive_from_open_error")
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use windows_sys::Win32::Foundation::{
        ERROR_ACCESS_DENIED, ERROR_INVALID_PARAMETER, ERROR_NOT_FOUND, SetLastError,
    };

    use super::*;

    /// Un PID que no puede existir (los PID de Windows son múltiplos de 4 y pequeños).
    const MISSING_PID: u32 = 0xFFFF_FFF0;

    #[test]
    fn the_own_process_is_alive() {
        assert!(process_alive(std::process::id()).unwrap());
    }

    // Se espera al hijo en la misma prueba: no hay nada que registrar en el reaper.
    #[allow(clippy::disallowed_methods)]
    #[test]
    fn a_child_that_exited_is_not_alive() {
        let mut child = Command::new("cmd")
            .args(["/c", "exit", "0"])
            .spawn()
            .unwrap();
        let pid = child.id();
        child.wait().unwrap();
        assert!(!process_alive(pid).unwrap());
    }

    #[test]
    fn a_pid_that_does_not_exist_is_not_alive() {
        assert!(!process_alive(MISSING_PID).unwrap());
    }

    #[test]
    fn visible_windows_does_not_fail() {
        // En Wine puede venir vacía.
        assert!(visible_windows().is_ok());
    }

    #[test]
    fn the_open_error_code_decides_existence() {
        assert_eq!(alive_from_open_error(ERROR_INVALID_PARAMETER), Some(false));
        assert_eq!(alive_from_open_error(ERROR_ACCESS_DENIED), Some(true));
        assert_eq!(alive_from_open_error(ERROR_NOT_FOUND), None);
    }

    /// Mismo camino que producción: el código sale de `last_os_error()` tras un fallo del sistema,
    /// no de un error fabricado aparte (lección de #92).
    #[test]
    fn the_decision_reads_the_code_the_way_production_does() {
        for (code, expected) in [
            (ERROR_INVALID_PARAMETER, Some(false)),
            (ERROR_ACCESS_DENIED, Some(true)),
            (ERROR_NOT_FOUND, None),
        ] {
            // SAFETY: `SetLastError` solo escribe el código de error del hilo actual.
            unsafe { SetLastError(code) };
            let read = io::Error::last_os_error()
                .raw_os_error()
                .map(i32::cast_unsigned);
            assert_eq!(read.and_then(alive_from_open_error), expected, "{code}");
        }
    }

    /// Una ventana con título y PID de verdad. 3 veces en el mismo hilo y 2 en hilos nuevos, por si la
    /// segunda llamada se cae (lección de W-12b).
    #[test]
    #[ignore = "PC real: lista las ventanas del escritorio interactivo"]
    fn visible_windows_lists_some_titled_window() {
        fn once() {
            let windows = visible_windows().unwrap();
            assert!(
                windows.iter().any(|w| w.pid > 0 && !w.title.is_empty()),
                "{} ventanas, ninguna con PID y título",
                windows.len()
            );
        }
        for _ in 0..3 {
            once();
        }
        for _ in 0..2 {
            std::thread::spawn(once).join().unwrap();
        }
    }
}
