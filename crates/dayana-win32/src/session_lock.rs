//! Bloqueo de la sesión de Windows (W-09a 2b, RF-05, ADR-69): estado inicial con
//! `WTSQuerySessionInformationW(WTSSessionInfoEx)` y cambios con `WTSRegisterSessionNotification`
//! en una ventana de mensajes. Falla cerrado: todo lo que no se sabe es `Unknown`, nunca `Unlocked`.

use std::cell::RefCell;
use std::ffi::c_void;
use std::io;
use std::mem::size_of;
use std::ptr;
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;

use windows_sys::Win32::Foundation::{ERROR_CLASS_ALREADY_EXISTS, HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::RemoteDesktop::{
    NOTIFY_FOR_THIS_SESSION, WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTS_SESSIONSTATE_LOCK,
    WTS_SESSIONSTATE_UNLOCK, WTSFreeMemory, WTSINFOEXW, WTSQuerySessionInformationW,
    WTSRegisterSessionNotification, WTSSessionInfoEx, WTSUnRegisterSessionNotification,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, HWND_MESSAGE,
    MSG, PostMessageW, PostQuitMessage, RegisterClassW, TranslateMessage, WM_CLOSE, WM_DESTROY,
    WM_WTSSESSION_CHANGE, WNDCLASSW, WTS_SESSION_LOCK, WTS_SESSION_UNLOCK,
};

use crate::{last_error, with_api};

/// `WTSINFOEX_LEVEL1`: el único nivel que define `WTSINFOEXW`.
const INFO_LEVEL_1: u32 = 1;
/// Tope para que el hilo del vigilante diga «registrado» o «error».
const START_TIMEOUT: Duration = Duration::from_secs(5);

/// Estado del bloqueo de la sesión actual.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SessionLock {
    Unknown,
    Locked,
    Unlocked,
}

/// `SessionFlags` de `WTSINFOEX_LEVEL1_W`: `WTS_SESSIONSTATE_LOCK` (0) → `Locked`,
/// `WTS_SESSIONSTATE_UNLOCK` (1) → `Unlocked`; cualquier otro valor (también `-1`, UNKNOWN) → `Unknown`.
/// (En Windows 7 y Server 2008 R2 los valores van al revés; no son objetivo, Windows 10 y 11.)
#[must_use]
pub fn lock_from_session_flags(flags: i32) -> SessionLock {
    match u32::try_from(flags) {
        Ok(WTS_SESSIONSTATE_LOCK) => SessionLock::Locked,
        Ok(WTS_SESSIONSTATE_UNLOCK) => SessionLock::Unlocked,
        _ => SessionLock::Unknown,
    }
}

/// `wParam` de `WM_WTSSESSION_CHANGE`: `WTS_SESSION_LOCK` (7) → `Locked`, `WTS_SESSION_UNLOCK` (8)
/// → `Unlocked`; el resto de códigos (logon, logoff, remoto…) no cambian el bloqueo: `None`.
#[must_use]
pub fn lock_from_session_change(code: usize) -> Option<SessionLock> {
    match u32::try_from(code) {
        Ok(WTS_SESSION_LOCK) => Some(SessionLock::Locked),
        Ok(WTS_SESSION_UNLOCK) => Some(SessionLock::Unlocked),
        _ => None,
    }
}

/// Comprueba los bytes que devolvió WTS antes de leer el búfer como `WTSINFOEXW` (lección del #76:
/// no fiarse de lo que Wine acepta). Menos de `size_of::<WTSINFOEXW>()` es un error, no un `Unknown`.
fn ensure_info_len(returned: u32) -> io::Result<()> {
    if (returned as usize) < size_of::<WTSINFOEXW>() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "WTSQuerySessionInformationW devolvió {returned} bytes y WTSINFOEXW necesita {}",
                size_of::<WTSINFOEXW>()
            ),
        ));
    }
    Ok(())
}

/// Búfer de WTS: se libera siempre con `WTSFreeMemory`, también si algo falla después.
struct WtsBuffer(*mut c_void);

impl Drop for WtsBuffer {
    fn drop(&mut self) {
        // SAFETY: el puntero lo devolvió `WTSQuerySessionInformationW` y no se libera en otro sitio.
        unsafe { WTSFreeMemory(self.0) };
    }
}

/// Estado actual de la sesión. Error si WTS falla o devuelve menos bytes de los esperados.
pub fn current_session_lock() -> io::Result<SessionLock> {
    let mut buf: *mut u16 = ptr::null_mut();
    let mut bytes = 0u32;
    // SAFETY: `buf` y `bytes` son locales escribibles; WTS reserva el búfer, que se libera abajo.
    let ok = unsafe {
        WTSQuerySessionInformationW(
            WTS_CURRENT_SERVER_HANDLE,
            WTS_CURRENT_SESSION,
            WTSSessionInfoEx,
            &mut buf,
            &mut bytes,
        )
    };
    if ok == 0 {
        return Err(last_error("WTSQuerySessionInformationW"));
    }
    let guard = WtsBuffer(buf.cast());
    ensure_info_len(bytes)?;
    if guard.0.is_null() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "WTSQuerySessionInformationW devolvió un búfer nulo",
        ));
    }
    // SAFETY: no es nulo y WTS lo reservó con al menos `size_of::<WTSINFOEXW>()` bytes (comprobado);
    // vive hasta que `guard` se suelta, después de la última lectura.
    let info = unsafe { &*guard.0.cast::<WTSINFOEXW>() };
    if info.Level != INFO_LEVEL_1 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("WTSINFOEXW de nivel {}: solo se conoce el 1", info.Level),
        ));
    }
    // SAFETY: con `Level == 1` la unión contiene `WTSINFOEX_LEVEL1_W`.
    let flags = unsafe { info.Data.WTSInfoExLevel1.SessionFlags };
    Ok(lock_from_session_flags(flags))
}

/// El aviso que recibe cada cambio.
type Callback = Box<dyn Fn(SessionLock)>;

thread_local! {
    /// El aviso del vigilante, para el procedimiento de ventana (solo existe en el hilo de la ventana).
    static CALLBACK: RefCell<Option<Callback>> = const { RefCell::new(None) };
}

fn emit(state: SessionLock) {
    CALLBACK.with(|c| {
        if let Some(cb) = c.borrow().as_ref() {
            cb(state);
        }
    });
}

/// Se ejecuta en el hilo de la ventana: `WM_WTSSESSION_CHANGE` llega aquí por `SendMessage`,
/// no por `GetMessageW`.
unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_WTSSESSION_CHANGE => {
            if let Some(state) = lock_from_session_change(wparam) {
                emit(state);
            }
            0
        }
        WM_CLOSE => {
            destroy(hwnd);
            0
        }
        WM_DESTROY => {
            // SAFETY: sin precondiciones; pone `WM_QUIT` en la cola de este hilo.
            unsafe { PostQuitMessage(0) };
            0
        }
        // SAFETY: es el procedimiento por defecto, con los mismos argumentos que recibimos.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// Desregistra el aviso y destruye la ventana; solo vale desde el hilo que la creó. Si algo falla
/// no hay nada más que hacer: la ventana se va con el hilo.
fn destroy(hwnd: HWND) {
    // SAFETY: `hwnd` es la ventana de este hilo.
    unsafe { WTSUnRegisterSessionNotification(hwnd) };
    // SAFETY: igual; `DestroyWindow` envía `WM_DESTROY`.
    unsafe { DestroyWindow(hwnd) };
}

/// Registra la clase (si ya existe, vale), crea la ventana de mensajes y pide los avisos de WTS.
fn create_registered_window() -> io::Result<HWND> {
    let class: Vec<u16> = "DayanaSessionLockWatcher\0".encode_utf16().collect();
    // SAFETY: con nulo devuelve el módulo del ejecutable; sin precondiciones.
    let module = unsafe { GetModuleHandleW(ptr::null()) };
    let wc = WNDCLASSW {
        style: 0,
        lpfnWndProc: Some(wndproc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: module,
        hIcon: ptr::null_mut(),
        hCursor: ptr::null_mut(),
        hbrBackground: ptr::null_mut(),
        lpszMenuName: ptr::null(),
        lpszClassName: class.as_ptr(),
    };
    // SAFETY: `wc` es válida y `class` (terminada en nulo) vive durante la llamada.
    if unsafe { RegisterClassW(&wc) } == 0 {
        let e = io::Error::last_os_error();
        if e.raw_os_error() != Some(ERROR_CLASS_ALREADY_EXISTS.cast_signed()) {
            return Err(with_api("RegisterClassW", e));
        }
    }
    // SAFETY: `class` terminada en nulo; los demás argumentos son nulos o 0, y `HWND_MESSAGE` es el padre.
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            class.as_ptr(),
            ptr::null(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            ptr::null_mut(),
            module,
            ptr::null(),
        )
    };
    if hwnd.is_null() {
        return Err(last_error("CreateWindowExW"));
    }
    // SAFETY: `hwnd` es la ventana recién creada en este hilo.
    if unsafe { WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION) } == 0 {
        let e = last_error("WTSRegisterSessionNotification");
        // SAFETY: igual; el error ya está guardado arriba.
        unsafe { DestroyWindow(hwnd) };
        return Err(e);
    }
    Ok(hwnd)
}

/// Cuerpo del hilo: ventana, aviso a `start` y bucle de mensajes hasta `WM_QUIT`.
fn watcher_thread(callback: Callback, started: &mpsc::Sender<io::Result<isize>>) {
    CALLBACK.with(|c| *c.borrow_mut() = Some(callback));
    match create_registered_window() {
        Err(e) => {
            // Sin oyente, `start` ya se rindió: no hay a quién avisar.
            started.send(Err(e)).ok();
        }
        Ok(hwnd) => {
            if started.send(Ok(hwnd as isize)).is_err() {
                // `start` se rindió por el tope: no queda nadie que pare la ventana.
                destroy(hwnd);
            } else if message_loop() {
                emit(SessionLock::Unknown);
                destroy(hwnd);
            }
        }
    }
    // Se suelta el aviso dentro del hilo: así, tras el `join`, ya no queda ningún clon suyo.
    CALLBACK.with(|c| c.borrow_mut().take());
}

/// `true` si el bucle murió por un error (`GetMessageW` = -1); `false` si acabó con `WM_QUIT`.
fn message_loop() -> bool {
    // SAFETY: `MSG` es una estructura de enteros y punteros; ceros es un valor válido.
    let mut msg: MSG = unsafe { std::mem::zeroed() };
    loop {
        // SAFETY: `msg` es escribible; nulo = mensajes de cualquier ventana de este hilo.
        let r = unsafe { GetMessageW(&mut msg, ptr::null_mut(), 0, 0) };
        if r == 0 {
            return false;
        }
        if r == -1 {
            return true;
        }
        // SAFETY: `msg` lo acaba de rellenar `GetMessageW`.
        unsafe { TranslateMessage(&msg) };
        // SAFETY: igual.
        unsafe { DispatchMessageW(&msg) };
    }
}

/// Vigilante: un hilo con una ventana de mensajes que avisa de cada cambio de bloqueo.
/// `Drop` lo para (`WTSUnRegisterSessionNotification`, `DestroyWindow` y `join`).
pub struct SessionLockWatcher {
    /// `HWND` como entero para poder moverlo entre hilos.
    hwnd: isize,
    thread: Option<JoinHandle<()>>,
}

impl SessionLockWatcher {
    /// Arranca el hilo y espera a que la ventana esté registrada. `on_change` corre en el hilo del
    /// vigilante, solo con `Locked` o `Unlocked`; si el bucle de mensajes muere, avisa `Unknown`.
    pub fn start(
        on_change: impl Fn(SessionLock) + Send + 'static,
    ) -> io::Result<SessionLockWatcher> {
        let (tx, rx) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("dayana-session-lock".into())
            .spawn(move || watcher_thread(Box::new(on_change), &tx))?;
        match rx.recv_timeout(START_TIMEOUT) {
            Ok(Ok(hwnd)) => Ok(SessionLockWatcher {
                hwnd,
                thread: Some(thread),
            }),
            Ok(Err(e)) => {
                // El hilo ya salió tras avisar del error: el `join` no espera.
                if thread.join().is_err() {
                    return Err(io::Error::other("el hilo del vigilante entró en pánico"));
                }
                Err(e)
            }
            Err(_) => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "el vigilante del bloqueo no arrancó a tiempo",
            )),
        }
    }
}

impl Drop for SessionLockWatcher {
    fn drop(&mut self) {
        let Some(thread) = self.thread.take() else {
            return;
        };
        // `DestroyWindow` solo vale desde el hilo de la ventana: se le pide con `WM_CLOSE`.
        // SAFETY: `PostMessageW` acepta cualquier `HWND`; si ya no existe, devuelve 0.
        if unsafe { PostMessageW(self.hwnd as HWND, WM_CLOSE, 0, 0) } == 0 {
            // La ventana ya no existe (el hilo murió o salió): no se hace `join` para que `Drop`
            // no se cuelgue por si el hilo siguiera atascado.
            return;
        }
        if thread.join().is_err() {
            // Entró en pánico; en `Drop` no hay a quién avisar.
        }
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
                // Parado de verdad: el hilo terminó y soltó el aviso (con él, el emisor).
                assert_eq!(rx.try_recv(), Err(mpsc::TryRecvError::Disconnected));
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
