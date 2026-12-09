//! Bandeja y avisos (W-08b, ADR-64): el bucle de mensajes donde vive la bandeja, si la sesión está
//! bloqueada y el *toast*. No hace nada crítico (RF-05): solo muestra y escucha.

use std::ffi::c_void;
use std::io;
use std::ptr::{null_mut, read_unaligned};
use std::sync::mpsc;
use std::thread::{self, JoinHandle, sleep};
use std::time::{Duration, Instant};

use windows::Data::Xml::Dom::XmlDocument;
use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};
use windows::core::HSTRING;
use windows_sys::Win32::System::RemoteDesktop::{
    WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTS_SESSIONSTATE_UNLOCK, WTSFreeMemory,
    WTSINFOEXW, WTSQuerySessionInformationW, WTSSessionInfoEx,
};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, MSG, PM_NOREMOVE, PeekMessageW, PostThreadMessageW,
    TranslateMessage, WM_QUIT, WM_USER,
};

use crate::com::{ComGuard, com_err};

/// Cuánto se espera al hilo del bucle al crearlo y al pararlo.
const LOOP_WAIT: Duration = Duration::from_secs(5);
const POLL_EVERY: Duration = Duration::from_millis(10);

/// Un hilo con su bucle de mensajes (`GetMessageW`/`DispatchMessageW`). La bandeja de `tray-icon` se
/// crea dentro de `setup`, en ese hilo, porque la ventana oculta solo recibe mensajes del hilo que la creó.
#[derive(Debug)]
pub struct MessageLoop {
    thread_id: u32,
    thread: JoinHandle<io::Result<()>>,
}

impl MessageLoop {
    /// Crea el hilo, ejecuta `setup` en él y entra en el bucle.
    pub fn spawn(setup: impl FnOnce() + Send + 'static) -> io::Result<MessageLoop> {
        let (tx, rx) = mpsc::channel::<u32>();
        let thread = thread::Builder::new()
            .name("tray-loop".to_owned())
            .spawn(move || run_loop(&tx, setup))?;
        match rx.recv_timeout(LOOP_WAIT) {
            Ok(thread_id) => Ok(MessageLoop { thread_id, thread }),
            // El hilo murió antes de dar su id: su error es el que importa.
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(join_error(thread.join())),
            Err(mpsc::RecvTimeoutError::Timeout) => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "el hilo de la bandeja no arrancó",
            )),
        }
    }

    /// Manda `WM_QUIT` al hilo y espera a que acabe, con plazo; si no acaba, `Err`.
    pub fn stop(self) -> io::Result<()> {
        // SAFETY: `PostThreadMessageW` no toca memoria del proceso; el id es el de nuestro hilo y, si ya
        // acabó, la llamada falla sin más.
        let posted = unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, 0, 0) };
        let post_err = (posted == 0).then(io::Error::last_os_error);
        let deadline = Instant::now() + LOOP_WAIT;
        while !self.thread.is_finished() {
            if Instant::now() >= deadline {
                return Err(post_err.unwrap_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::TimedOut,
                        "el hilo de la bandeja no acabó a tiempo",
                    )
                }));
            }
            sleep(POLL_EVERY);
        }
        join_error_or_ok(self.thread.join())
    }
}

type Joined = Result<io::Result<()>, Box<dyn std::any::Any + Send>>;

fn join_error_or_ok(joined: Joined) -> io::Result<()> {
    match joined {
        Ok(result) => result,
        Err(_) => Err(io::Error::other(
            "el hilo de la bandeja terminó con un pánico",
        )),
    }
}

fn join_error(joined: Joined) -> io::Error {
    match join_error_or_ok(joined) {
        Err(e) => e,
        Ok(()) => io::Error::other("el hilo de la bandeja terminó antes de arrancar"),
    }
}

/// El cuerpo del hilo: fuerza su cola de mensajes, avisa del id, ejecuta `setup` y reparte mensajes.
fn run_loop(id_tx: &mpsc::Sender<u32>, setup: impl FnOnce()) -> io::Result<()> {
    let mut msg = MSG::default();
    // SAFETY: `msg` es un `MSG` válido y vivo; un filtro de un solo mensaje (`WM_USER`) con `PM_NOREMOVE`
    // no quita nada: solo crea la cola del hilo, para que el `PostThreadMessageW` de `stop` no se pierda.
    unsafe { PeekMessageW(&mut msg, null_mut(), WM_USER, WM_USER, PM_NOREMOVE) };
    // SAFETY: sin argumentos ni punteros.
    let thread_id = unsafe { GetCurrentThreadId() };
    if id_tx.send(thread_id).is_err() {
        // `spawn` ya se rindió: nadie va a parar este bucle.
        return Err(io::Error::other("nadie espera al hilo de la bandeja"));
    }
    setup();
    loop {
        // SAFETY: `msg` es válido y vivo; ventana nula = los mensajes de todo el hilo.
        let got = unsafe { GetMessageW(&mut msg, null_mut(), 0, 0) };
        match got {
            // `WM_QUIT`.
            0 => return Ok(()),
            -1 => {
                let e = io::Error::other(format!("GetMessageW: {}", io::Error::last_os_error()));
                // El error solo llega a quien llame a `stop`; mientras, el hilo (bandeja o vigilante) ya
                // está muerto y nadie lo sabría (#116).
                tracing::error!(error = %e, "el bucle de mensajes se paró: la bandeja o el vigilante ya no responden");
                return Err(e);
            }
            _ => {
                // SAFETY: `msg` lo acaba de rellenar `GetMessageW`. Lo que devuelve es solo informativo.
                unsafe { TranslateMessage(&msg) };
                // SAFETY: igual que arriba; reparte el mensaje a la ventana oculta de la bandeja.
                unsafe { DispatchMessageW(&msg) };
            }
        }
    }
}

/// Libera con `WTSFreeMemory` el búfer que devuelve `WTSQuerySessionInformationW`.
struct WtsBuffer(*mut c_void);

impl Drop for WtsBuffer {
    fn drop(&mut self) {
        // SAFETY: el puntero lo reservó `WTSQuerySessionInformationW` y solo se libera aquí, una vez.
        unsafe { WTSFreeMemory(self.0) };
    }
}

/// ¿La sesión está bloqueada? `WTSQuerySessionInformationW(WTSSessionInfoEx)`: `WTS_SESSIONSTATE_UNKNOWN`
/// cuenta como bloqueada (falla cerrado). Un fallo de la API es `Err` con el nombre de la API.
pub fn session_locked() -> io::Result<bool> {
    const API: &str = "WTSQuerySessionInformationW";
    let mut buffer: *mut u16 = null_mut();
    let mut len = 0u32;
    // SAFETY: servidor y sesión actuales; `buffer` y `len` son destinos válidos para escribir.
    let ok = unsafe {
        WTSQuerySessionInformationW(
            WTS_CURRENT_SERVER_HANDLE,
            WTS_CURRENT_SESSION,
            WTSSessionInfoEx,
            &mut buffer,
            &mut len,
        )
    };
    if ok == 0 {
        return Err(io::Error::other(format!(
            "{API}: {}",
            io::Error::last_os_error()
        )));
    }
    let buffer = WtsBuffer(buffer.cast());
    let expected = size_of::<WTSINFOEXW>();
    if buffer.0.is_null() || (len as usize) < expected {
        return Err(io::Error::other(format!(
            "{API}: devolvió {len} bytes y se esperaban {expected}"
        )));
    }
    // SAFETY: el búfer no es nulo y tiene al menos `size_of::<WTSINFOEXW>()` bytes; la lectura sin
    // alineación no supone nada sobre la dirección.
    let info = unsafe { read_unaligned(buffer.0.cast::<WTSINFOEXW>()) };
    if info.Level != 1 {
        return Err(io::Error::other(format!(
            "{API}: nivel {} y se esperaba 1",
            info.Level
        )));
    }
    // SAFETY: con `Level == 1` el miembro activo de la unión es `WTSInfoExLevel1`.
    let flags = unsafe { info.Data.WTSInfoExLevel1.SessionFlags };
    // Solo `UNLOCK` es desbloqueada; `LOCK` y cualquier otro valor (`UNKNOWN`) cuentan como bloqueada.
    Ok(flags.cast_unsigned() != WTS_SESSIONSTATE_UNLOCK)
}

/// Muestra un *toast* con `xml` (de `toast_xml`) a nombre de `aumid`. Todo error es `Err` que empieza por
/// `show_toast:` y nombra el paso (`LoadXml`, `CreateToastNotifierWithId`, `Show`…); nunca un pánico.
pub fn show_toast(aumid: &str, xml: &str) -> io::Result<()> {
    // WinRT necesita COM iniciado en el hilo; el guardián se declara antes que los objetos, que se
    // sueltan primero.
    let _com = ComGuard::init().map_err(|e| io::Error::other(format!("show_toast: {e}")))?;
    let doc = XmlDocument::new().map_err(|e| com_err("show_toast: XmlDocument", e))?;
    doc.LoadXml(&HSTRING::from(xml))
        .map_err(|e| com_err("show_toast: LoadXml", e))?;
    let toast = ToastNotification::CreateToastNotification(&doc)
        .map_err(|e| com_err("show_toast: CreateToastNotification", e))?;
    let notifier = ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(aumid))
        .map_err(|e| com_err("show_toast: CreateToastNotifierWithId", e))?;
    notifier
        .Show(&toast)
        .map_err(|e| com_err("show_toast: Show", e))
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
