//! Bloqueo de la sesión de Windows (W-09a 2b, RF-05, ADR-69): estado inicial con
//! `WTSQuerySessionInformationW(WTSSessionInfoEx)` y cambios con `WTSRegisterSessionNotification`
//! en una ventana de mensajes. Falla cerrado: todo lo que no se sabe es `Unknown`, nunca `Unlocked`.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::io;
use std::mem::size_of;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;
use std::time::Duration;

use windows_sys::Win32::Foundation::{ERROR_CLASS_ALREADY_EXISTS, HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::RemoteDesktop::{
    NOTIFY_FOR_THIS_SESSION, WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTS_SESSIONSTATE_LOCK,
    WTS_SESSIONSTATE_UNLOCK, WTSActive, WTSFreeMemory, WTSINFOEXW, WTSQuerySessionInformationW,
    WTSRegisterSessionNotification, WTSSessionInfoEx, WTSUnRegisterSessionNotification,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, HWND_MESSAGE,
    MSG, PostMessageW, PostQuitMessage, RegisterClassW, TranslateMessage, WM_APP, WM_CLOSE,
    WM_DESTROY, WM_WTSSESSION_CHANGE, WNDCLASSW, WTS_CONSOLE_CONNECT, WTS_CONSOLE_DISCONNECT,
    WTS_REMOTE_CONNECT, WTS_REMOTE_DISCONNECT, WTS_SESSION_LOCK, WTS_SESSION_LOGOFF,
    WTS_SESSION_LOGON, WTS_SESSION_UNLOCK,
};

use crate::{last_error, with_api};

/// `WTSINFOEX_LEVEL1`: el único nivel que define `WTSINFOEXW`.
const INFO_LEVEL_1: u32 = 1;
/// Tope para que el hilo del vigilante diga «registrado» o «error».
const START_TIMEOUT: Duration = Duration::from_secs(5);
/// Mensaje propio: «consulta a WTS». Se manda con `PostMessageW` y se atiende en el bucle, nunca
/// dentro del `wndproc`. Que otro proceso lo mande solo provoca una consulta de la verdad.
const WM_REQUERY: u32 = WM_APP + 1;

/// Estado del bloqueo de la sesión actual.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SessionLock {
    Unknown,
    Locked,
    Unlocked,
}

/// `SessionState` y `SessionFlags` de `WTSINFOEX_LEVEL1_W`: `WTS_SESSIONSTATE_LOCK` (0) → `Locked`;
/// `WTS_SESSIONSTATE_UNLOCK` (1) → `Unlocked` solo con la sesión activa (`WTSActive`), porque una
/// sesión desconectada puede seguir diciendo «desbloqueada»; si no está activa, `Unknown`. Cualquier
/// otro valor (también `-1`, UNKNOWN) → `Unknown`.
/// (En Windows 7 y Server 2008 R2 los valores van al revés; no son objetivo, Windows 10 y 11.)
#[must_use]
pub fn lock_from_session_info(state: i32, flags: i32) -> SessionLock {
    match u32::try_from(flags) {
        Ok(WTS_SESSIONSTATE_LOCK) => SessionLock::Locked,
        Ok(WTS_SESSIONSTATE_UNLOCK) if state == WTSActive => SessionLock::Unlocked,
        _ => SessionLock::Unknown,
    }
}

/// Qué hacer ante un aviso `WM_WTSSESSION_CHANGE`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ChangeReaction {
    /// Emitir `Locked` sin consultar: un 7 falso solo falla cerrado.
    EmitLocked,
    /// Emitir `Unknown` sin consultar.
    EmitUnknown,
    /// Preguntar a WTS el estado real.
    Requery,
}

/// Decide por el `wParam` de `WM_WTSSESSION_CHANGE`. Bloquear (7) da `Locked` sin consultar (los
/// `SessionFlags` pueden ir por detrás del aviso y un 7 falso solo falla cerrado); desconectar o
/// cerrar la sesión da `Unknown` sin consultar (WTS puede seguir diciendo «desbloqueada»); lo demás,
/// también el 8, se reconsulta: así `Unlocked` nunca sale de un `wParam` que otro proceso falsifique.
pub(crate) fn reaction_to_session_change(code: usize) -> ChangeReaction {
    match u32::try_from(code) {
        Ok(WTS_SESSION_LOCK) => ChangeReaction::EmitLocked,
        Ok(WTS_CONSOLE_DISCONNECT | WTS_REMOTE_DISCONNECT | WTS_SESSION_LOGOFF) => {
            ChangeReaction::EmitUnknown
        }
        _ => ChangeReaction::Requery,
    }
}

/// ¿Este aviso cambia la marca de «sesión desconectada»? `Some(true)` la pone (2, 4, 6),
/// `Some(false)` la quita (1, 3, 5) y `None` la deja como está.
pub(crate) fn disconnect_mark_change(code: usize) -> Option<bool> {
    match u32::try_from(code) {
        Ok(WTS_CONSOLE_DISCONNECT | WTS_REMOTE_DISCONNECT | WTS_SESSION_LOGOFF) => Some(true),
        Ok(WTS_CONSOLE_CONNECT | WTS_REMOTE_CONNECT | WTS_SESSION_LOGON) => Some(false),
        _ => None,
    }
}

/// ¿Este aviso cambia la marca de «sesión bloqueada»? `Some(true)` la pone (7), `Some(false)` la
/// quita (8, y 1, 3 y 5, que reconectan) y `None` la deja como está.
pub(crate) fn locked_mark_change(code: usize) -> Option<bool> {
    match u32::try_from(code) {
        Ok(WTS_SESSION_LOCK) => Some(true),
        Ok(WTS_SESSION_UNLOCK | WTS_CONSOLE_CONNECT | WTS_REMOTE_CONNECT | WTS_SESSION_LOGON) => {
            Some(false)
        }
        _ => None,
    }
}

/// Marcas del hilo de la ventana. Solo las cambian avisos de WTS dentro del `wndproc`, así que otro
/// proceso no las puede quitar con un `WM_REQUERY` propio.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct Marks {
    /// Un 7 sin su 8: los `SessionFlags` pueden ir por detrás del aviso.
    pub(crate) locked: bool,
    /// Un 2, 4 o 6 sin su 1, 3 o 5: WTS puede seguir diciendo «desbloqueada».
    pub(crate) disconnected: bool,
}

impl Marks {
    /// Las marcas tras un aviso `WM_WTSSESSION_CHANGE` con ese `wParam`.
    pub(crate) fn after(mut self, code: usize) -> Marks {
        if let Some(m) = disconnect_mark_change(code) {
            self.disconnected = m;
        }
        if let Some(m) = locked_mark_change(code) {
            self.locked = m;
        }
        self
    }
}

/// Lo que se emite tras una reconsulta, sin llamar a WTS si hay marcas: desconectada (gana) →
/// `Unknown`, bloqueada → `Locked`; si no, lo que diga WTS, y `Unknown` si la consulta falla
/// (nunca un `Unlocked` inventado).
pub(crate) fn state_after_requery(
    marks: Marks,
    query: impl FnOnce() -> io::Result<SessionLock>,
) -> SessionLock {
    if marks.disconnected {
        return SessionLock::Unknown;
    }
    if marks.locked {
        return SessionLock::Locked;
    }
    // El error no se pierde: se traduce en el estado más prudente, que es el que lee la voz.
    query().unwrap_or(SessionLock::Unknown)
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
    let level1 = unsafe { info.Data.WTSInfoExLevel1 };
    Ok(lock_from_session_info(
        level1.SessionState,
        level1.SessionFlags,
    ))
}

/// El aviso que recibe cada cambio.
type Callback = Box<dyn Fn(SessionLock)>;

thread_local! {
    /// El aviso del vigilante, para el procedimiento de ventana (solo existe en el hilo de la ventana).
    static CALLBACK: RefCell<Option<Callback>> = const { RefCell::new(None) };
    /// «Parada pedida por `Drop`», para que el `wndproc` distinga un `WM_CLOSE` propio de uno ajeno.
    static STOP: RefCell<Option<Arc<AtomicBool>>> = const { RefCell::new(None) };
    /// Marcas de «bloqueada» y «desconectada»; ver `Marks`.
    static MARKS: Cell<Marks> = const { Cell::new(Marks { locked: false, disconnected: false }) };
}

fn stop_requested() -> bool {
    STOP.with(|s| {
        s.borrow()
            .as_ref()
            .is_some_and(|f| f.load(Ordering::Acquire))
    })
}

/// Pregunta a WTS y emite lo que diga, salvo con alguna marca puesta.
fn requery_and_emit() {
    emit(state_after_requery(
        MARKS.with(Cell::get),
        current_session_lock,
    ));
}

fn emit(state: SessionLock) {
    CALLBACK.with(|c| {
        if let Some(cb) = c.borrow().as_ref() {
            cb(state);
        }
    });
}

/// Se ejecuta en el hilo de la ventana: `WM_WTSSESSION_CHANGE` llega aquí por `SendMessage`,
/// no por `GetMessageW`. Aquí no se llama a WTS (riesgo de interbloqueo con el servicio que envía
/// el aviso): se apunta la consulta con `WM_REQUERY` y la atiende el bucle.
unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_WTSSESSION_CHANGE => {
            MARKS.with(|m| m.set(m.get().after(wparam)));
            match reaction_to_session_change(wparam) {
                ChangeReaction::EmitLocked => emit(SessionLock::Locked),
                ChangeReaction::EmitUnknown => emit(SessionLock::Unknown),
                ChangeReaction::Requery => {
                    // SAFETY: `hwnd` es la ventana de este hilo; `PostMessageW` solo encola.
                    if unsafe { PostMessageW(hwnd, WM_REQUERY, 0, 0) } == 0 {
                        // Sin poder apuntar la consulta no se sabe nada: falla cerrado.
                        emit(SessionLock::Unknown);
                    }
                }
            }
            0
        }
        // Solo `Drop` puede cerrar el vigilante; un `WM_CLOSE` ajeno se ignora.
        WM_CLOSE => {
            if stop_requested() {
                destroy(hwnd);
            }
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
fn watcher_thread(
    callback: Callback,
    stop: Arc<AtomicBool>,
    started: &mpsc::Sender<io::Result<isize>>,
) {
    CALLBACK.with(|c| *c.borrow_mut() = Some(callback));
    STOP.with(|s| *s.borrow_mut() = Some(stop));
    match create_registered_window() {
        Err(e) => {
            // Sin oyente, `start` ya se rindió: no hay a quién avisar.
            started.send(Err(e)).ok();
        }
        Ok(hwnd) => {
            if started.send(Ok(hwnd as isize)).is_err() {
                // `start` se rindió por el tope: no queda nadie que pare la ventana.
                destroy(hwnd);
            } else {
                message_loop();
                // Si el bucle acabó sin que lo pidiera `Drop` (`WM_QUIT` ajeno o error), el último
                // estado queda congelado: se avisa `Unknown` y se limpia la ventana.
                if !stop_requested() {
                    emit(SessionLock::Unknown);
                    destroy(hwnd);
                }
            }
        }
    }
    // Se suelta el aviso dentro del hilo: así, tras el `join`, ya no queda ningún clon suyo.
    CALLBACK.with(|c| c.borrow_mut().take());
    STOP.with(|s| s.borrow_mut().take());
}

/// Bucle de mensajes hasta `WM_QUIT` o error de `GetMessageW`; atiende `WM_REQUERY` aquí, fuera del
/// `wndproc` (un `WM_REQUERY` enviado con `SendMessage` no pasa por `GetMessageW`: no consulta).
fn message_loop() {
    // SAFETY: `MSG` es una estructura de enteros y punteros; ceros es un valor válido.
    let mut msg: MSG = unsafe { std::mem::zeroed() };
    loop {
        // SAFETY: `msg` es escribible; nulo = mensajes de cualquier ventana de este hilo.
        let r = unsafe { GetMessageW(&mut msg, ptr::null_mut(), 0, 0) };
        if r == 0 || r == -1 {
            return;
        }
        if msg.message == WM_REQUERY {
            requery_and_emit();
            continue;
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
    /// Lo pone `Drop` antes de pedir el cierre.
    stop: Arc<AtomicBool>,
}

impl SessionLockWatcher {
    /// Arranca el hilo y espera a que la ventana esté registrada. `on_change` corre en el hilo del
    /// vigilante, con lo que diga WTS tras cada aviso; si el bucle de mensajes muere o se desconecta la
    /// sesión, avisa `Unknown`.
    pub fn start(
        on_change: impl Fn(SessionLock) + Send + 'static,
    ) -> io::Result<SessionLockWatcher> {
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let thread = std::thread::Builder::new()
            .name("dayana-session-lock".into())
            .spawn(move || watcher_thread(Box::new(on_change), thread_stop, &tx))?;
        match rx.recv_timeout(START_TIMEOUT) {
            Ok(Ok(hwnd)) => Ok(SessionLockWatcher {
                hwnd,
                thread: Some(thread),
                stop,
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
        self.stop.store(true, Ordering::Release);
        if thread.is_finished() {
            // La ventana ya está destruida y su HWND podría estar reciclado: no se le manda
            // `WM_CLOSE` (llegaría a otra ventana del proceso); el `join` es inmediato.
            if thread.join().is_err() {
                // Entró en pánico; en `Drop` no hay a quién avisar.
            }
            return;
        }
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
    use windows_sys::Win32::UI::WindowsAndMessaging::{SendMessageW, WM_QUIT};

    use super::*;

    // --- Puras (también corren en Wine) ---

    #[test]
    fn solo_la_sesion_activa_con_flags_unlock_es_unlocked() {
        // SessionState 0 a 9 (WTSActive, Connected, ConnectQuery, Shadow, Disconnected, Idle,
        // Listen, Reset, Down, Init) y uno fuera de rango.
        for state in [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, -1, i32::MAX, i32::MIN] {
            assert_eq!(
                lock_from_session_info(state, 0),
                SessionLock::Locked,
                "LOCK con estado {state}"
            );
            let unlock = if state == 0 {
                SessionLock::Unlocked
            } else {
                SessionLock::Unknown
            };
            assert_eq!(
                lock_from_session_info(state, 1),
                unlock,
                "UNLOCK con estado {state}"
            );
            // -1 es WTS_SESSIONSTATE_UNKNOWN; el resto no existe: nunca `Unlocked`.
            for flags in [-1, 2, 3, 255, i32::MAX, i32::MIN] {
                assert_eq!(
                    lock_from_session_info(state, flags),
                    SessionLock::Unknown,
                    "flags {flags} con estado {state}"
                );
            }
        }
    }

    #[test]
    fn desconexion_y_cierre_de_sesion_son_unknown_sin_consultar() {
        // 2 consola desconectada, 4 remoto desconectado, 6 cierre de sesión: WTS puede seguir
        // diciendo «desbloqueada» con la sesión desconectada.
        for code in [2, 4, 6] {
            assert_eq!(
                reaction_to_session_change(code),
                ChangeReaction::EmitUnknown,
                "{code}"
            );
        }
    }

    #[test]
    fn bloquear_es_locked_sin_consultar() {
        assert_eq!(reaction_to_session_change(7), ChangeReaction::EmitLocked);
    }

    #[test]
    fn el_resto_de_codigos_reconsultan_a_wts() {
        // El 8 también: el `wParam` no es de fiar, lo que cuenta es lo que diga WTS.
        for code in [0, 1, 3, 5, 8, 9, 10, 11, 12, u32::MAX as usize] {
            assert_eq!(
                reaction_to_session_change(code),
                ChangeReaction::Requery,
                "{code}"
            );
        }
    }

    #[cfg(target_pointer_width = "64")]
    #[test]
    fn un_codigo_fuera_de_u32_reconsulta() {
        for code in [u32::MAX as usize + 1, usize::MAX] {
            assert_eq!(
                reaction_to_session_change(code),
                ChangeReaction::Requery,
                "{code}"
            );
            assert_eq!(disconnect_mark_change(code), None, "{code}");
            assert_eq!(locked_mark_change(code), None, "{code}");
        }
    }

    #[test]
    fn la_marca_de_desconectada_la_ponen_2_4_y_6_y_la_quitan_1_3_y_5() {
        for code in [2, 4, 6] {
            assert_eq!(disconnect_mark_change(code), Some(true), "{code}");
        }
        for code in [1, 3, 5] {
            assert_eq!(disconnect_mark_change(code), Some(false), "{code}");
        }
        for code in [0, 7, 8, 9, 10, 11, 12, u32::MAX as usize] {
            assert_eq!(disconnect_mark_change(code), None, "{code}");
        }
    }

    #[test]
    fn la_marca_de_bloqueada_la_pone_el_7_y_la_quitan_8_1_3_y_5() {
        assert_eq!(locked_mark_change(7), Some(true));
        for code in [8, 1, 3, 5] {
            assert_eq!(locked_mark_change(code), Some(false), "{code}");
        }
        for code in [0, 2, 4, 6, 9, 10, 11, 12, u32::MAX as usize] {
            assert_eq!(locked_mark_change(code), None, "{code}");
        }
    }

    #[test]
    fn las_marcas_siguen_a_los_avisos() {
        let m = Marks::default().after(7);
        assert_eq!((m.locked, m.disconnected), (true, false));
        // Un aviso sin efecto en las marcas no las toca.
        assert_eq!(m.after(9), m);
        let m = m.after(6);
        assert_eq!((m.locked, m.disconnected), (true, true));
        // Reconectar quita las dos; el 8 solo la de bloqueada.
        assert_eq!(m.after(5), Marks::default());
        assert!(m.after(8).disconnected);
        assert!(!m.after(8).locked);
    }

    #[test]
    fn con_alguna_marca_la_reconsulta_no_llama_a_wts() {
        let locked = Marks {
            locked: true,
            disconnected: false,
        };
        let s = state_after_requery(locked, || panic!("no debe consultar a WTS"));
        assert_eq!(s, SessionLock::Locked);
        let s = state_after_requery(locked, || Ok(SessionLock::Unlocked));
        assert_eq!(s, SessionLock::Locked);

        for locked in [false, true] {
            let marks = Marks {
                locked,
                disconnected: true,
            };
            let s = state_after_requery(marks, || panic!("no debe consultar a WTS"));
            assert_eq!(s, SessionLock::Unknown, "bloqueada {locked}");
            let s = state_after_requery(marks, || Ok(SessionLock::Unlocked));
            assert_eq!(s, SessionLock::Unknown, "bloqueada {locked}");
        }
    }

    #[test]
    fn sin_la_marca_la_reconsulta_emite_lo_de_wts_y_falla_cerrado() {
        for st in [
            SessionLock::Locked,
            SessionLock::Unlocked,
            SessionLock::Unknown,
        ] {
            assert_eq!(state_after_requery(Marks::default(), || Ok(st)), st);
        }
        let s = state_after_requery(Marks::default(), || Err(io::Error::other("WTS falló")));
        assert_eq!(s, SessionLock::Unknown);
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

    /// Arranca el vigilante real; el canal recibe lo que emite.
    fn start_watcher() -> (SessionLockWatcher, mpsc::Receiver<SessionLock>) {
        let (tx, rx) = mpsc::channel();
        let w = SessionLockWatcher::start(move |s| {
            tx.send(s).ok();
        })
        .unwrap();
        (w, rx)
    }

    /// Manda un mensaje con `SendMessageW`, como haría otro proceso del mismo usuario.
    fn send(w: &SessionLockWatcher, msg: u32, wparam: usize) {
        // SAFETY: `hwnd` es la ventana viva del vigilante; `SendMessageW` acepta cualquier mensaje.
        unsafe { SendMessageW(w.hwnd as HWND, msg, wparam, 0) };
    }

    const WAIT: Duration = Duration::from_secs(3);

    #[test]
    #[ignore = "PC real: ventana de mensajes y WTS; no bloquea la sesión"]
    fn un_aviso_de_bloqueo_falso_falla_cerrado_con_locked() {
        let (w, rx) = start_watcher();
        send(&w, WM_WTSSESSION_CHANGE, 7);
        // El 7 no consulta: un 7 falso solo bloquea la voz hasta el siguiente aviso.
        assert_eq!(rx.recv_timeout(WAIT).unwrap(), SessionLock::Locked);
    }

    #[test]
    #[ignore = "PC real: ventana de mensajes y WTS; no bloquea la sesión"]
    fn un_aviso_de_desbloqueo_falso_emite_lo_que_dice_wts() {
        // Con la sesión desbloqueada esta prueba no distingue el código viejo del nuevo: la
        // falsificación de `Unlocked` solo se ve con la sesión bloqueada (G3 a mano).
        let (w, rx) = start_watcher();
        let real = current_session_lock().unwrap();
        send(&w, WM_WTSSESSION_CHANGE, 8);
        assert_eq!(rx.recv_timeout(WAIT).unwrap(), real);
    }

    #[test]
    #[ignore = "PC real: ventana de mensajes y WTS; no bloquea la sesión"]
    fn un_cierre_de_sesion_emite_unknown() {
        let (w, rx) = start_watcher();
        send(&w, WM_WTSSESSION_CHANGE, 6);
        assert_eq!(rx.recv_timeout(WAIT).unwrap(), SessionLock::Unknown);
    }

    #[test]
    #[ignore = "PC real: ventana de mensajes y WTS; no bloquea la sesión"]
    fn tras_desconectar_un_requery_ajeno_sigue_siendo_unknown() {
        let (w, rx) = start_watcher();
        send(&w, WM_WTSSESSION_CHANGE, 6);
        assert_eq!(rx.recv_timeout(WAIT).unwrap(), SessionLock::Unknown);
        // Otro proceso del mismo usuario manda el mensaje privado y un 8: nada sale `Unlocked`.
        // SAFETY: `hwnd` es la ventana viva del vigilante.
        assert_ne!(unsafe { PostMessageW(w.hwnd as HWND, WM_REQUERY, 0, 0) }, 0);
        assert_eq!(rx.recv_timeout(WAIT).unwrap(), SessionLock::Unknown);
        send(&w, WM_WTSSESSION_CHANGE, 8);
        assert_eq!(rx.recv_timeout(WAIT).unwrap(), SessionLock::Unknown);
    }

    /// Encola `WM_REQUERY` con `PostMessageW`, como haría otro proceso del mismo usuario.
    fn post_requery(w: &SessionLockWatcher) {
        // SAFETY: `hwnd` es la ventana viva del vigilante.
        assert_ne!(unsafe { PostMessageW(w.hwnd as HWND, WM_REQUERY, 0, 0) }, 0);
    }

    #[test]
    #[ignore = "PC real: ventana de mensajes y WTS; no bloquea la sesión"]
    fn un_requery_tras_un_7_no_da_unlocked() {
        let (w, rx) = start_watcher();
        send(&w, WM_WTSSESSION_CHANGE, 7);
        assert_eq!(rx.recv_timeout(WAIT).unwrap(), SessionLock::Locked);
        // Con la marca de bloqueada, la reconsulta no pregunta a WTS (que podría ir por detrás).
        post_requery(&w);
        assert_eq!(rx.recv_timeout(WAIT).unwrap(), SessionLock::Locked);
    }

    #[test]
    #[ignore = "PC real: ventana de mensajes y WTS; no bloquea la sesión"]
    fn un_8_tras_un_7_quita_la_marca_y_reconsulta() {
        let (w, rx) = start_watcher();
        send(&w, WM_WTSSESSION_CHANGE, 7);
        assert_eq!(rx.recv_timeout(WAIT).unwrap(), SessionLock::Locked);
        send(&w, WM_WTSSESSION_CHANGE, 8);
        // En una sesión normal, WTS dice `Unlocked`.
        assert_eq!(rx.recv_timeout(WAIT).unwrap(), SessionLock::Unlocked);
        post_requery(&w);
        assert_eq!(rx.recv_timeout(WAIT).unwrap(), SessionLock::Unlocked);
    }

    #[test]
    #[ignore = "PC real: ventana de mensajes y WTS; no bloquea la sesión"]
    fn un_5_falso_tras_el_6_da_lo_que_dice_wts_con_la_sesion_activa() {
        // La sesión de la prueba sí está activa, así que `Unlocked` es lo correcto. El ataque con la
        // sesión de verdad desconectada (`SessionState` no activo → `Unknown`) solo se ve en la G3.
        let (w, rx) = start_watcher();
        send(&w, WM_WTSSESSION_CHANGE, 6);
        assert_eq!(rx.recv_timeout(WAIT).unwrap(), SessionLock::Unknown);
        send(&w, WM_WTSSESSION_CHANGE, 5);
        assert_eq!(rx.recv_timeout(WAIT).unwrap(), SessionLock::Unlocked);
    }

    #[test]
    #[ignore = "PC real: ventana de mensajes y WTS; no bloquea la sesión"]
    fn un_logon_tras_desconectar_quita_la_marca_y_reconsulta() {
        let (w, rx) = start_watcher();
        let real = current_session_lock().unwrap();
        send(&w, WM_WTSSESSION_CHANGE, 6);
        assert_eq!(rx.recv_timeout(WAIT).unwrap(), SessionLock::Unknown);
        send(&w, WM_WTSSESSION_CHANGE, 5);
        // En una sesión normal es `Unlocked`.
        assert_eq!(rx.recv_timeout(WAIT).unwrap(), real);
        assert_eq!(real, SessionLock::Unlocked);
    }

    #[test]
    #[ignore = "PC real: ventana de mensajes y WTS; no bloquea la sesión"]
    fn un_wm_close_ajeno_no_mata_al_vigilante() {
        let (w, rx) = start_watcher();
        // SAFETY: `hwnd` es la ventana viva del vigilante.
        assert_ne!(unsafe { PostMessageW(w.hwnd as HWND, WM_CLOSE, 0, 0) }, 0);
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(1) {
            assert!(!w.thread.as_ref().unwrap().is_finished(), "sigue vivo");
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(rx.try_recv().is_err(), "no emite nada por el WM_CLOSE");
        // Y un aviso posterior se sigue atendiendo.
        send(&w, WM_WTSSESSION_CHANGE, 8);
        assert_eq!(rx.recv_timeout(WAIT).unwrap(), SessionLock::Unlocked);
    }

    #[test]
    #[ignore = "PC real: ventana de mensajes y WTS; no bloquea la sesión"]
    fn un_wm_quit_ajeno_emite_unknown() {
        let (w, rx) = start_watcher();
        // SAFETY: `hwnd` es la ventana viva del vigilante.
        assert_ne!(unsafe { PostMessageW(w.hwnd as HWND, WM_QUIT, 0, 0) }, 0);
        assert_eq!(rx.recv_timeout(WAIT).unwrap(), SessionLock::Unknown);
    }
}
