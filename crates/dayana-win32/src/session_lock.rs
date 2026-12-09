//! Bloqueo de la sesión de Windows (W-09a 2b, RF-05, ADR-69): estado inicial con
//! `WTSQuerySessionInformationW(WTSSessionInfoEx)` y cambios con `WTSRegisterSessionNotification`
//! en una ventana de mensajes. Falla cerrado: todo lo que no se sabe es `Unknown`, nunca `Unlocked`.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::io;
use std::mem::size_of;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{ERROR_CLASS_ALREADY_EXISTS, HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::RemoteDesktop::{
    NOTIFY_FOR_THIS_SESSION, WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTS_SESSIONSTATE_LOCK,
    WTS_SESSIONSTATE_UNLOCK, WTSActive, WTSFreeMemory, WTSINFOEXW, WTSQuerySessionInformationW,
    WTSRegisterSessionNotification, WTSSessionInfoEx, WTSUnRegisterSessionNotification,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, HWND_MESSAGE,
    IsWindow, MSG, PostMessageW, PostQuitMessage, RegisterClassW, TranslateMessage, WM_APP,
    WM_CLOSE, WM_DESTROY, WM_WTSSESSION_CHANGE, WNDCLASSW, WTS_CONSOLE_CONNECT,
    WTS_CONSOLE_DISCONNECT, WTS_REMOTE_CONNECT, WTS_REMOTE_DISCONNECT, WTS_SESSION_LOCK,
    WTS_SESSION_LOGOFF, WTS_SESSION_LOGON, WTS_SESSION_UNLOCK,
};

use crate::{last_error, with_api};

/// `WTSINFOEX_LEVEL1`: el único nivel que define `WTSINFOEXW`.
const INFO_LEVEL_1: u32 = 1;
/// Tope para que el hilo del vigilante diga «registrado» o «error».
const START_TIMEOUT: Duration = Duration::from_secs(5);
/// Tope de `Drop` para pedir el cierre y esperar al hilo; si vence, el hilo se suelta (#86, #89).
const DROP_TIMEOUT: Duration = Duration::from_secs(3);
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
/// (nunca un `Unlocked` inventado). Devuelve también por qué falló la consulta (#112: el crate no
/// tiene `tracing`, la causa tiene que viajar en el valor de retorno).
pub(crate) fn requery_state(
    marks: Marks,
    query: impl FnOnce() -> io::Result<SessionLock>,
) -> (SessionLock, Option<io::Error>) {
    if marks.disconnected {
        return (SessionLock::Unknown, None);
    }
    if marks.locked {
        return (SessionLock::Locked, None);
    }
    match query() {
        Ok(state) => (state, None),
        Err(e) => (SessionLock::Unknown, Some(e)),
    }
}

/// Solo el estado de `requery_state`.
#[cfg(test)]
pub(crate) fn state_after_requery(
    marks: Marks,
    query: impl FnOnce() -> io::Result<SessionLock>,
) -> SessionLock {
    requery_state(marks, query).0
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
    #[cfg(test)]
    assert!(!PANIC_IN_QUERY.with(Cell::get), "pánico inyectado");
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
    /// Dónde apuntar la última causa de un fallo de WTS al reconsultar; ver `SessionLockWatcher::last_error`.
    static LAST_ERROR: RefCell<Option<LastError>> = const { RefCell::new(None) };
    /// Solo pruebas: hace que la consulta a WTS de este hilo entre en pánico (#86).
    #[cfg(test)]
    static PANIC_IN_QUERY: Cell<bool> = const { Cell::new(false) };
}

/// Última causa de un fallo de WTS, compartida entre el hilo de la ventana y el vigilante.
type LastError = Arc<Mutex<Option<String>>>;

fn stop_requested() -> bool {
    STOP.with(|s| {
        s.borrow()
            .as_ref()
            .is_some_and(|f| f.load(Ordering::Acquire))
    })
}

/// Pregunta a WTS y emite lo que diga, salvo con alguna marca puesta. Si WTS falla, emite `Unknown`
/// y guarda la causa.
fn requery_and_emit() {
    let (state, cause) = requery_state(MARKS.with(Cell::get), current_session_lock);
    record_cause(cause);
    emit(state);
}

/// Apunta la causa del fallo de WTS para `last_error`.
// shortcut: solo guarda la última causa, sin histórico; mejorar si W-09b la necesita.
fn record_cause(cause: Option<io::Error>) {
    let Some(cause) = cause else {
        return;
    };
    LAST_ERROR.with(|slot| {
        if let Some(shared) = slot.borrow().as_ref() {
            // Un envenenamiento no quita validez al dato: se sobrescribe.
            let mut guard = shared
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *guard = Some(cause.to_string());
        }
    });
}

/// Avisa al callback. Un pánico suyo no puede cruzar el `extern "system" wndproc` (abortaría el
/// proceso, #86): se contiene y, ante la duda, se avisa `Unknown` una sola vez (falla cerrado).
fn emit(state: SessionLock) {
    // Tras `Drop` ya no hay a quién avisar.
    if stop_requested() {
        return;
    }
    if call_callback(state).is_err() {
        record_cause(Some(io::Error::other("el aviso entró en pánico")));
        if state != SessionLock::Unknown && call_callback(SessionLock::Unknown).is_err() {
            // El aviso falla también con `Unknown`: no hay a quién más avisar ni se reintenta.
        }
    }
}

fn call_callback(state: SessionLock) -> std::thread::Result<()> {
    catch_unwind(AssertUnwindSafe(|| {
        CALLBACK.with(|c| {
            if let Some(cb) = c.borrow().as_ref() {
                cb(state);
            }
        });
    }))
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
    last_error: LastError,
    started: &mpsc::Sender<io::Result<isize>>,
) {
    CALLBACK.with(|c| *c.borrow_mut() = Some(callback));
    LAST_ERROR.with(|e| *e.borrow_mut() = Some(last_error));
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
                // Un pánico fuera del aviso (WTS, marcas) mataría el hilo con el último estado,
                // quizá `Unlocked`, congelado: se contiene y se trata como un bucle que murió.
                let panicked = catch_unwind(AssertUnwindSafe(message_loop)).is_err();
                if panicked {
                    record_cause(Some(io::Error::other(
                        "el vigilante del bloqueo entró en pánico",
                    )));
                }
                // Si el bucle acabó sin que lo pidiera `Drop` (`WM_QUIT` ajeno, error o pánico), el
                // último estado queda congelado: se avisa `Unknown` y se limpia la ventana.
                if panicked || !stop_requested() {
                    emit(SessionLock::Unknown);
                    destroy(hwnd);
                }
            }
        }
    }
    // Se suelta el aviso dentro del hilo: así, tras el `join`, ya no queda ningún clon suyo.
    CALLBACK.with(|c| c.borrow_mut().take());
    STOP.with(|s| s.borrow_mut().take());
    LAST_ERROR.with(|e| e.borrow_mut().take());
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
    /// Última causa de un fallo de WTS al reconsultar (#112).
    last_error: LastError,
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
        let last_error: LastError = Arc::new(Mutex::new(None));
        let thread_last_error = Arc::clone(&last_error);
        let thread = std::thread::Builder::new()
            .name("dayana-session-lock".into())
            .spawn(move || {
                watcher_thread(Box::new(on_change), thread_stop, thread_last_error, &tx);
            })?;
        match rx.recv_timeout(START_TIMEOUT) {
            Ok(Ok(hwnd)) => Ok(SessionLockWatcher {
                hwnd,
                thread: Some(thread),
                stop,
                last_error,
            }),
            Ok(Err(e)) => {
                // El hilo ya salió tras avisar del error: el `join` no espera.
                if thread.join().is_err() {
                    return Err(io::Error::other("el hilo del vigilante entró en pánico"));
                }
                Err(e)
            }
            Err(e) => Err(start_failure(e)),
        }
    }

    /// Por qué falló la última reconsulta a WTS (el estado emitido fue `Unknown`), si alguna falló.
    #[must_use]
    pub fn last_error(&self) -> Option<String> {
        self.last_error
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

/// El error de `start` cuando el hilo no avisó: tope vencido o hilo muerto sin avisar.
fn start_failure(cause: mpsc::RecvTimeoutError) -> io::Error {
    match cause {
        mpsc::RecvTimeoutError::Timeout => io::Error::new(
            io::ErrorKind::TimedOut,
            "el vigilante del bloqueo no arrancó a tiempo",
        ),
        mpsc::RecvTimeoutError::Disconnected => io::Error::new(
            io::ErrorKind::BrokenPipe,
            "el hilo del vigilante del bloqueo murió sin avisar",
        ),
    }
}

/// Espera al hilo hasta `deadline`; si vence, lo suelta (sigue solo y acaba con el `WM_CLOSE`).
fn join_until(thread: JoinHandle<()>, deadline: Instant) {
    while !thread.is_finished() {
        if Instant::now() >= deadline {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    if thread.join().is_err() {
        // Entró en pánico; en `Drop` no hay a quién avisar.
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
            join_until(thread, Instant::now());
            return;
        }
        let deadline = Instant::now() + DROP_TIMEOUT;
        let hwnd = self.hwnd as HWND;
        // `DestroyWindow` solo vale desde el hilo de la ventana: se le pide con `WM_CLOSE`. Con la
        // cola llena (aviso atascado) `PostMessageW` falla aunque la ventana viva: se reintenta
        // hasta el tope; si la ventana ya no existe, no (#89).
        // SAFETY: `PostMessageW` e `IsWindow` aceptan cualquier `HWND`.
        while unsafe { PostMessageW(hwnd, WM_CLOSE, 0, 0) } == 0 {
            // SAFETY: igual.
            if unsafe { IsWindow(hwnd) } == 0 || Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        // Con tope: un aviso colgado no puede colgar a quien suelta el vigilante (#86).
        join_until(thread, deadline);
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
        // Wine sí arranca el vigilante: un `Err` aquí es un fallo, no algo que aceptar.
        let w = SessionLockWatcher::start(move |s| {
            // El receptor puede haber desaparecido ya al parar; no es un fallo.
            tx.send(s).ok();
        })
        .unwrap();
        // Sin sesión real no hay cambios: ni `Locked` ni `Unlocked` por sí solos.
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

    // --- #86 y #89: contrato de `emit`, `start_failure` y `requery_state` (puras) ---

    /// Instala `cb` como aviso del hilo de la prueba, igual que hace el hilo del vigilante.
    fn set_callback(cb: impl Fn(SessionLock) + 'static) {
        CALLBACK.with(|c| *c.borrow_mut() = Some(Box::new(cb)));
    }

    #[test]
    fn un_panico_del_callback_no_sale_de_emit_y_se_avisa_unknown() {
        // Un pánico que cruce el `extern "system" wndproc` aborta el proceso (#86): `emit` lo contiene
        // y, ante la duda, avisa `Unknown`.
        let (tx, rx) = mpsc::channel();
        set_callback(move |s| {
            assert_ne!(s, SessionLock::Locked, "el aviso falla con Locked");
            tx.send(s).unwrap();
        });
        emit(SessionLock::Locked);
        assert_eq!(rx.try_recv(), Ok(SessionLock::Unknown));
    }

    #[test]
    fn un_callback_que_siempre_falla_no_tumba_a_emit() {
        // También el aviso de `Unknown` puede fallar: no hay recursión y `emit` vuelve.
        set_callback(|_| panic!("el aviso siempre falla"));
        let r = std::panic::catch_unwind(|| emit(SessionLock::Locked));
        assert!(r.is_ok(), "emit no deja pasar el pánico");
    }

    #[test]
    fn si_el_hilo_murio_sin_avisar_el_error_no_dice_tope_vencido() {
        let e = start_failure(mpsc::RecvTimeoutError::Timeout);
        assert_eq!(e.kind(), io::ErrorKind::TimedOut);
        let e = start_failure(mpsc::RecvTimeoutError::Disconnected);
        assert_ne!(e.kind(), io::ErrorKind::TimedOut);
        assert!(!e.to_string().contains("a tiempo"), "{e}");
    }

    #[test]
    fn la_reconsulta_que_falla_devuelve_la_causa_y_emite_unknown() {
        let (s, cause) = requery_state(Marks::default(), || {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "WTS: sin permiso",
            ))
        });
        assert_eq!(s, SessionLock::Unknown);
        let cause = cause.expect("la causa del fallo de WTS no se pierde");
        assert_eq!(cause.kind(), io::ErrorKind::PermissionDenied);
        assert!(cause.to_string().contains("sin permiso"), "{cause}");
    }

    #[test]
    fn sin_fallo_de_wts_no_hay_causa() {
        let (s, cause) = requery_state(Marks::default(), || Ok(SessionLock::Unlocked));
        assert_eq!((s, cause.is_none()), (SessionLock::Unlocked, true));
        // Con una marca no se consulta y tampoco hay error que contar.
        let marks = Marks {
            locked: true,
            disconnected: false,
        };
        let (s, cause) = requery_state(marks, || panic!("no debe consultar a WTS"));
        assert_eq!((s, cause.is_none()), (SessionLock::Locked, true));
    }

    #[test]
    fn la_causa_del_fallo_de_wts_queda_en_last_error() {
        let shared: LastError = Arc::new(Mutex::new(None));
        LAST_ERROR.with(|e| *e.borrow_mut() = Some(Arc::clone(&shared)));
        record_cause(None);
        assert_eq!(*shared.lock().unwrap(), None);
        record_cause(Some(io::Error::other("WTS falló")));
        assert_eq!(shared.lock().unwrap().as_deref(), Some("WTS falló"));
        // Una reconsulta buena no borra la última causa.
        record_cause(None);
        assert!(shared.lock().unwrap().is_some());
    }

    // --- #86 y #89 con el vigilante real (corren en Wine: ni el 6, ni el 7, ni WM_QUIT usan WTS) ---

    #[test]
    fn un_requery_enviado_con_sendmessage_no_consulta() {
        let (w, rx) = start_watcher();
        // `SendMessageW` no pasa por `GetMessageW`: el `wndproc` no atiende `WM_REQUERY`.
        send(&w, WM_REQUERY, 0);
        assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());
        // Control: encolado con `PostMessageW` sí consulta (y emite algo, sea lo que sea).
        post_requery(&w);
        assert!(rx.recv_timeout(WAIT).is_ok(), "el requery encolado emite");
    }

    /// Encola un bloqueo (7) con `PostMessageW`: el aviso entra por el bucle, no por `SendMessage`.
    fn post_lock(w: &SessionLockWatcher) {
        // SAFETY: `hwnd` es la ventana viva del vigilante.
        let posted = unsafe { PostMessageW(w.hwnd as HWND, WM_WTSSESSION_CHANGE, 7, 0) };
        assert_ne!(posted, 0);
    }

    /// Callback que se queda parado en su primera llamada hasta que se suelta `gate`. `entered`
    /// avisa de que ya está dentro y `probe` (con un clon en el aviso) dice si el aviso sigue vivo.
    fn blocking_watcher(
        gate: mpsc::Receiver<()>,
        entered: mpsc::Sender<()>,
        probe: Arc<()>,
    ) -> SessionLockWatcher {
        let gate = std::sync::Mutex::new(gate);
        let first = AtomicBool::new(true);
        SessionLockWatcher::start(move |_| {
            let _alive = &probe;
            if first.swap(false, Ordering::SeqCst) {
                entered.send(()).unwrap();
                gate.lock().unwrap().recv().ok();
            }
        })
        .unwrap()
    }

    #[test]
    fn drop_vuelve_aunque_el_callback_este_bloqueado() {
        let (gate_tx, gate_rx) = mpsc::channel();
        let (entered_tx, entered_rx) = mpsc::channel();
        let w = blocking_watcher(gate_rx, entered_tx, Arc::new(()));
        post_lock(&w);
        entered_rx.recv_timeout(WAIT).unwrap();
        let (done_tx, done_rx) = mpsc::channel();
        let dropper = std::thread::spawn(move || {
            drop(w);
            done_tx.send(()).unwrap();
        });
        // Hoy el `join` no tiene tope: se cuelga hasta que el aviso vuelva. El tope esperado es de
        // pocos segundos; 10 s da margen a un PC cargado.
        let returned = done_rx.recv_timeout(Duration::from_secs(10));
        // Se suelta el aviso antes de afirmar, para no dejar el hilo colgado si falla.
        gate_tx.send(()).unwrap();
        dropper.join().unwrap();
        assert!(returned.is_ok(), "Drop no vuelve con el aviso bloqueado");
    }

    #[test]
    #[ignore = "PC real: llena la cola de mensajes (en Wine no tiene tope y la prueba no aplica)"]
    fn drop_con_la_cola_llena_espera_al_hilo() {
        let (gate_tx, gate_rx) = mpsc::channel();
        let (entered_tx, entered_rx) = mpsc::channel();
        let probe = Arc::new(());
        let w = blocking_watcher(gate_rx, entered_tx, Arc::clone(&probe));
        // Con la marca de bloqueada puesta, los `WM_REQUERY` siguientes no consultan a WTS.
        post_lock(&w);
        entered_rx.recv_timeout(WAIT).unwrap();
        // Con el aviso parado, nadie vacía la cola: se llena (tope de Windows, 10 000).
        let mut posted = 0u32;
        // SAFETY: igual.
        while unsafe { PostMessageW(w.hwnd as HWND, WM_REQUERY, 0, 0) } != 0 {
            posted += 1;
            assert!(posted < 100_000, "la cola no se llenó");
        }
        // ERROR_NOT_ENOUGH_QUOTA: es cola llena, no «ventana muerta».
        assert_eq!(io::Error::last_os_error().raw_os_error(), Some(1816));
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            gate_tx.send(()).unwrap();
        });
        drop(w);
        release.join().unwrap();
        // `Drop` reintenta y espera al hilo: al volver ya no queda ningún clon del aviso.
        assert_eq!(
            Arc::strong_count(&probe),
            1,
            "el hilo seguía vivo tras Drop"
        );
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

    const WAIT: Duration = Duration::from_secs(10);

    #[test]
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
    fn un_panico_fuera_del_callback_emite_unknown_y_drop_vuelve() {
        let (tx, rx) = mpsc::channel();
        let w = SessionLockWatcher::start(move |s| {
            if s == SessionLock::Locked {
                // Corre en el hilo del vigilante: la siguiente consulta a WTS entra en pánico.
                PANIC_IN_QUERY.with(|p| p.set(true));
            }
            tx.send(s).ok();
        })
        .unwrap();
        send(&w, WM_WTSSESSION_CHANGE, 7);
        assert_eq!(rx.recv_timeout(WAIT).unwrap(), SessionLock::Locked);
        // El 8 quita la marca y reconsulta: ahí panica, fuera de `call_callback`.
        send(&w, WM_WTSSESSION_CHANGE, 8);
        assert_eq!(rx.recv_timeout(WAIT).unwrap(), SessionLock::Unknown);
        assert!(w.last_error().is_some_and(|e| e.contains("pánico")));
        let t = Instant::now();
        drop(w);
        assert!(t.elapsed() < Duration::from_secs(5), "Drop vuelve");
    }

    #[test]
    fn un_wm_quit_ajeno_emite_unknown() {
        let (w, rx) = start_watcher();
        // SAFETY: `hwnd` es la ventana viva del vigilante.
        assert_ne!(unsafe { PostMessageW(w.hwnd as HWND, WM_QUIT, 0, 0) }, 0);
        assert_eq!(rx.recv_timeout(WAIT).unwrap(), SessionLock::Unknown);
    }
}
