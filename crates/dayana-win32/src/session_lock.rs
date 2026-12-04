//! Bloqueo de la sesión de Windows (W-09a 2b, RF-05, ADR-69): estado inicial con
//! `WTSQuerySessionInformationW(WTSSessionInfoEx)` y cambios con `WTSRegisterSessionNotification`
//! en una ventana de mensajes. Falla cerrado: todo lo que no se sabe es `Unknown`, nunca `Unlocked`.
//!
//! ESQUELETO (RED): las funciones puras son `todo!()` y las que tocan Win32 devuelven un error.

use std::io;

/// Estado del bloqueo de la sesión actual.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SessionLock {
    Unknown,
    Locked,
    Unlocked,
}

/// `SessionFlags` de `WTSINFOEX_LEVEL1_W`: `WTS_SESSIONSTATE_LOCK` (0) → `Locked`,
/// `WTS_SESSIONSTATE_UNLOCK` (1) → `Unlocked`; cualquier otro valor (también `-1`, UNKNOWN) → `Unknown`.
#[must_use]
pub fn lock_from_session_flags(_flags: i32) -> SessionLock {
    todo!("W-09a 2b GREEN")
}

/// `wParam` de `WM_WTSSESSION_CHANGE`: `WTS_SESSION_LOCK` (7) → `Locked`, `WTS_SESSION_UNLOCK` (8)
/// → `Unlocked`; el resto de códigos (logon, logoff, remoto…) no cambian el bloqueo: `None`.
#[must_use]
pub fn lock_from_session_change(_code: usize) -> Option<SessionLock> {
    todo!("W-09a 2b GREEN")
}

/// Comprueba los bytes que devolvió WTS antes de leer el búfer como `WTSINFOEXW` (lección del #76:
/// no fiarse de lo que Wine acepta). Menos de `size_of::<WTSINFOEXW>()` es un error, no un `Unknown`.
#[allow(dead_code)] // esqueleto RED: la GREEN lo usa en `current_session_lock` y quita este `allow`
fn ensure_info_len(_returned: u32) -> io::Result<()> {
    todo!("W-09a 2b GREEN")
}

/// Estado actual de la sesión. Error si WTS falla o devuelve menos bytes de los esperados.
pub fn current_session_lock() -> io::Result<SessionLock> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "current_session_lock: esqueleto sin implementar",
    ))
}

/// Vigilante: un hilo con una ventana de mensajes que avisa de cada cambio de bloqueo.
/// `Drop` lo para (`WTSUnRegisterSessionNotification`, `DestroyWindow` y `join`).
pub struct SessionLockWatcher {
    _private: (),
}

impl SessionLockWatcher {
    /// Arranca el hilo y espera a que la ventana esté registrada. `on_change` corre en el hilo del
    /// vigilante, solo con `Locked` o `Unlocked`; si el bucle de mensajes muere, avisa `Unknown`.
    pub fn start(
        _on_change: impl Fn(SessionLock) + Send + 'static,
    ) -> io::Result<SessionLockWatcher> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "SessionLockWatcher: esqueleto sin implementar",
        ))
    }
}

impl Drop for SessionLockWatcher {
    fn drop(&mut self) {
        // Esqueleto: la GREEN desregistra la notificación, destruye la ventana y espera al hilo.
    }
}

#[cfg(test)]
mod tests {
    use std::mem::size_of;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use windows_sys::Win32::System::RemoteDesktop::WTSINFOEXW;

    use super::*;

    // --- Puras (también corren en Wine) ---

    #[test]
    fn flags_de_sesion_a_estado() {
        assert_eq!(lock_from_session_flags(0), SessionLock::Locked);
        assert_eq!(lock_from_session_flags(1), SessionLock::Unlocked);
    }

    #[test]
    fn flags_desconocidos_fallan_cerrado() {
        // -1 es WTS_SESSIONSTATE_UNKNOWN; el resto no existe: nunca `Unlocked`.
        for flags in [-1, 2, 3, 255, i32::MAX, i32::MIN] {
            assert_eq!(
                lock_from_session_flags(flags),
                SessionLock::Unknown,
                "{flags}"
            );
        }
    }

    #[test]
    fn codigo_de_cambio_de_sesion_a_estado() {
        assert_eq!(lock_from_session_change(7), Some(SessionLock::Locked));
        assert_eq!(lock_from_session_change(8), Some(SessionLock::Unlocked));
    }

    #[test]
    fn el_resto_de_codigos_de_sesion_no_cambian_el_bloqueo() {
        // 1 conectar, 2 desconectar, 5 inicio de sesión, 6 cierre, 9 control remoto, y uno inventado.
        for code in [0, 1, 2, 3, 4, 5, 6, 9, 10, usize::MAX] {
            assert_eq!(lock_from_session_change(code), None, "{code}");
        }
    }

    #[test]
    fn menos_bytes_de_los_esperados_es_un_error() {
        let need = u32::try_from(size_of::<WTSINFOEXW>()).unwrap();
        assert!(ensure_info_len(need).is_ok());
        assert!(ensure_info_len(need + 100).is_ok());
        for short in [0, 1, need - 1] {
            let e = ensure_info_len(short).unwrap_err();
            assert_eq!(e.kind(), io::ErrorKind::InvalidData, "{short}");
        }
    }

    // --- Wine: sin pánico ni estados inventados (Wine no tiene sesión real) ---

    #[test]
    fn el_vigilante_no_inventa_eventos_y_se_para_limpio() {
        let (tx, rx) = mpsc::channel();
        match SessionLockWatcher::start(move |s| {
            // El receptor puede haber desaparecido ya al parar; no es un fallo.
            tx.send(s).ok();
        }) {
            // Sin sesión real no hay cambios: ni `Locked` ni `Unlocked` por sí solos.
            Ok(w) => {
                assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());
                let t = Instant::now();
                drop(w);
                assert!(
                    t.elapsed() < Duration::from_secs(5),
                    "Drop no espera para siempre"
                );
            }
            Err(e) => assert!(!e.to_string().is_empty(), "el error es claro"),
        }
    }

    // --- PC real (la orquestadora las pasa sin elevar; ninguna bloquea la sesión) ---

    #[test]
    #[ignore = "PC real: consulta WTS de la sesión interactiva desbloqueada"]
    fn la_sesion_normal_esta_desbloqueada() {
        assert_eq!(current_session_lock().unwrap(), SessionLock::Unlocked);
    }

    #[test]
    #[ignore = "PC real: ventana de mensajes y WTS"]
    fn el_vigilante_arranca_y_se_para_limpio_en_el_pc() {
        let (tx, rx) = mpsc::channel();
        let w = SessionLockWatcher::start(move |s| {
            tx.send(s).ok();
        })
        .unwrap();
        // Nadie bloquea durante la prueba: no llega ningún aviso.
        assert!(rx.recv_timeout(Duration::from_millis(500)).is_err());
        let t = Instant::now();
        drop(w);
        assert!(t.elapsed() < Duration::from_secs(2));
    }
}
