//! Bandeja y avisos (W-08b, ADR-64): el bucle de mensajes donde vive la bandeja, si la sesión está
//! bloqueada y el *toast*. No hace nada crítico (RF-05): solo muestra y escucha.

use std::io;

/// Un hilo con su bucle de mensajes (`GetMessageW`/`DispatchMessageW`). La bandeja de `tray-icon` se
/// crea dentro de `setup`, en ese hilo, porque la ventana oculta solo recibe mensajes del hilo que la creó.
#[derive(Debug)]
pub struct MessageLoop {
    _private: (),
}

impl MessageLoop {
    /// Crea el hilo, ejecuta `setup` en él y entra en el bucle.
    pub fn spawn(_setup: impl FnOnce() + Send + 'static) -> io::Result<MessageLoop> {
        // RED: la GREEN lo implementa.
        Err(io::ErrorKind::Unsupported.into())
    }

    /// Manda `WM_QUIT` al hilo y espera a que acabe, con plazo; si no acaba, `Err`.
    pub fn stop(self) -> io::Result<()> {
        Ok(())
    }
}

/// ¿La sesión está bloqueada? `WTSQuerySessionInformationW(WTSSessionInfoEx)`: `WTS_SESSIONSTATE_UNKNOWN`
/// cuenta como bloqueada (falla cerrado). Un fallo de la API es `Err` con el nombre de la API.
pub fn session_locked() -> io::Result<bool> {
    Err(io::ErrorKind::Unsupported.into())
}

/// Muestra un *toast* con `xml` (de `toast_xml`) a nombre de `aumid`. Todo error es `Err` que empieza por
/// `show_toast:` y nombra el paso (`LoadXml`, `CreateToastNotifierWithId`, `Show`…); nunca un pánico.
pub fn show_toast(_aumid: &str, _xml: &str) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::let_underscore_must_use)] // en pruebas, un fallo de preparación aborta
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc;
    use std::thread::{self, ThreadId};
    use std::time::{Duration, Instant};

    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::SetTimer;

    use super::*;

    const AUMID: &str = "io.github.andresdvst.Dayana";
    const TOAST: &str = "<toast><visual><binding template=\"ToastGeneric\"><text>Dayana</text><text>Prueba de W-08b</text></binding></visual></toast>";
    const TICKED_WAIT: Duration = Duration::from_secs(5);

    static TICKED: AtomicBool = AtomicBool::new(false);

    extern "system" fn on_tick(_hwnd: HWND, _msg: u32, _id: usize, _time: u32) {
        TICKED.store(true, Ordering::SeqCst);
    }

    fn started(setup: impl FnOnce() + Send + 'static) -> MessageLoop {
        match MessageLoop::spawn(setup) {
            Ok(l) => l,
            Err(err) => panic!("MessageLoop::spawn debía crear el hilo: {err}"),
        }
    }

    #[test]
    fn setup_runs_on_the_loop_thread_and_stop_returns_quickly() {
        let (tx, rx) = mpsc::channel::<ThreadId>();
        let looped = started(move || {
            let _ = tx.send(thread::current().id());
        });
        let loop_thread = rx.recv_timeout(TICKED_WAIT);
        assert!(loop_thread.is_ok(), "setup no corrió");
        assert_ne!(loop_thread.ok(), Some(thread::current().id()));
        let t0 = Instant::now();
        let stopped = looped.stop();
        assert!(stopped.is_ok(), "stop: {stopped:?}");
        assert!(
            t0.elapsed() < Duration::from_secs(5),
            "stop tardó {:?}",
            t0.elapsed()
        );
    }

    /// Demuestra que el hilo está de verdad en `GetMessageW`/`DispatchMessageW`: un temporizador del hilo
    /// (sin ventana) solo llega a su función si el bucle reparte mensajes.
    #[test]
    fn loop_dispatches_messages() {
        TICKED.store(false, Ordering::SeqCst);
        let looped = started(|| {
            // SAFETY: `SetTimer` con ventana nula crea un temporizador del hilo; `on_tick` es una
            // `TIMERPROC` válida con la firma exacta y no usa nada del hilo que llama.
            let id = unsafe { SetTimer(std::ptr::null_mut(), 0, 10, Some(on_tick)) };
            assert_ne!(id, 0, "SetTimer");
        });
        let t0 = Instant::now();
        while !TICKED.load(Ordering::SeqCst) && t0.elapsed() < TICKED_WAIT {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(
            TICKED.load(Ordering::SeqCst),
            "el bucle no repartió WM_TIMER"
        );
        assert!(looped.stop().is_ok());
    }

    /// En Wine puede dar `Ok` o `Err`, pero nunca `panic!`; si da `Err`, nombra la API que falló.
    #[test]
    fn session_locked_does_not_panic_and_names_the_api() {
        match session_locked() {
            Ok(_) => {}
            Err(err) => {
                let msg = err.to_string();
                assert!(msg.contains("WTSQuerySessionInformationW"), "{msg}");
            }
        }
    }

    #[test]
    #[ignore = "pide la sesión real; se comprueba en el PC (#39)"]
    fn session_locked_is_false_in_the_unlocked_session() {
        assert_eq!(session_locked().ok(), Some(false));
    }

    /// Un XML roto nunca da pánico ni `Ok`; el error dice de dónde viene (en Wine, aunque no haya WinRT).
    #[test]
    fn broken_xml_is_an_error_naming_show_toast() {
        let err = show_toast(AUMID, "<toast><visual>").expect_err("un XML roto no se muestra");
        let msg = err.to_string();
        assert!(msg.starts_with("show_toast"), "{msg}");
    }

    #[test]
    #[ignore = "necesita WinRT y el AUMID registrado a mano (HKCU\\Software\\Classes\\AppUserModelId); se comprueba en el PC (#39)"]
    fn show_toast_shows_a_valid_toast() {
        show_toast(AUMID, TOAST).expect("show_toast");
    }

    #[test]
    #[ignore = "necesita WinRT; se comprueba en el PC (#39)"]
    fn show_toast_rejects_broken_xml_at_load_xml() {
        let err = show_toast(AUMID, "<toast><visual>").expect_err("XML roto");
        assert!(err.to_string().contains("LoadXml"), "{err}");
    }
}
