//! Marca de la última entrada REAL sobre la ventana de Dayana, para aprobar acciones (M10, ADR-64).
//!
//! Un *hook* global de bajo nivel (ratón y teclado) NO descarta nada: solo observa y apunta la última
//! entrada no inyectada dirigida a la ventana propia: un CLIC (pulsar y soltar el botón izquierdo,
//! los dos reales y sobre ella, con la ventana en el mismo sitio) o Espacio/Intro con ella en primer
//! plano. Cada marca lleva dónde se pulsó y se soltó y el rectángulo de la ventana en ese momento.
//! «Aprobar» solo se acepta si consume una marca reciente (`take_real_input`). Aparte, un Tab real
//! con la ventana en primer plano apunta una marca de NAVEGACIÓN (`take_real_navigation`): sirve para
//! saber que el foco llegó a «Aprobar» por el teclado y no por UIA `SetFocus` ni un Tab inyectado.
//! Así, `SetCursorPos` + `PostMessage`, `BM_CLICK` o UIA `Invoke`, que no pasan por el *hook*, no
//! aprueban nada porque no hay entrada real detrás; y si Windows quita el *hook* (lo hace en silencio
//! si es lento), no hay marcas y no se aprueba (falla cerrado). Un pulsado o soltado inyectado o
//! ajeno borra el pulsado pendiente. Las ayudas técnicas que usan `SendInput` (teclado en pantalla,
//! Voice Access) siguen funcionando en la ventana, pero no aprueban; un lector de pantalla con Intro
//! físico + `Invoke` sí.
//!
//! Debe instalarse en el hilo de la interfaz (el de su bucle de mensajes, que los `WH_*_LL` necesitan),
//! y las *hook procs* y `take_real_input` corren en ese MISMO hilo: los atómicos con `Relaxed` bastan.
//!
//! LÍMITES (van a la bitácora y a la G3):
//! - Carrera tras una entrada real: un proceso que envíe un clic falso con `PostMessage` dentro de
//!   `max_age` de un clic real del usuario sobre la ventana podría usar su marca. Lo estrecha la
//!   ventana (tanda B2): descarta la marca al mostrar cada tarjeta, comprueba que pulsado y soltado
//!   caen sobre «Aprobar» y que la ventana no se movió. El teclado, igual, con Espacio/Intro reales.
//! - Carrera residual de Tab + `SetFocus`: un Tab real dentro de `max_age` seguido de un `SetFocus`
//!   hecho por otro proceso a «Aprobar» da un foco «de confianza» que no es el del usuario.
//! - *Cursor-jacking*: un proceso mueve el cursor con `SetCursorPos` sobre «Aprobar» y espera un clic
//!   real del usuario; el punto cae sobre el botón y la marca vale. No se puede distinguir de un clic
//!   legítimo desde aquí.
//! - Superposición transparente a clics: otra ventana (`WS_EX_TRANSPARENT`, `WS_EX_LAYERED`) encima de
//!   la de Dayana puede engañar al usuario sobre lo que pulsa mientras el clic llega de verdad a
//!   «Aprobar». Desde la app no hay arreglo completo.
//! - El desplazamiento del texto por UIA `ScrollPattern` no pasa por el *hook*: `seen_all` es una
//!   barrera de uso (que se vea el final), no de seguridad.
//! - El hardware emulado, RDP y las herramientas de control remoto que no marcan «inyectado» cuentan
//!   como reales; las que usan `SendInput` (TeamViewer, ayudas técnicas) no pueden aprobar.
//! - El toque y el lápiz sintéticos (`InjectTouchInput`) están por verificar en el PC (G3).
//! - Un proceso que inyecta código en Dayana queda fuera de este modelo.
//! - Si Windows quita el *hook*, no se puede aprobar desde la ventana hasta reinstalarlo (falla
//!   cerrado); lo reinstala quien lo usa (la ventana, tanda B2) al mostrar cada tarjeta.
//! - `take_real_input` consume la marca aunque haya caducado: solo se llama al decidir.
//! - DPI: `MSLLHOOKSTRUCT.pt` va en coordenadas físicas de pantalla y la interfaz (winit) es
//!   *per-monitor aware*, así que los dos coinciden.

use std::io;
use std::marker::PhantomData;
use std::num::NonZeroIsize;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, AtomicU64, Ordering};
use std::time::Duration;

use windows_sys::Win32::Foundation::{
    ERROR_INVALID_HOOK_HANDLE, GetLastError, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{VK_RETURN, VK_SPACE, VK_TAB};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GA_ROOT, GetAncestor, GetForegroundWindow, GetWindowRect,
    GetWindowThreadProcessId, HC_ACTION, HHOOK, HOOKPROC, IsWindow, KBDLLHOOKSTRUCT,
    LLKHF_INJECTED, LLKHF_LOWER_IL_INJECTED, LLMHF_INJECTED, LLMHF_LOWER_IL_INJECTED,
    MSLLHOOKSTRUCT, SetWindowsHookExW, UnhookWindowsHookEx, WH_KEYBOARD_LL, WH_MOUSE_LL,
    WINDOWS_HOOK_ID, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_SYSKEYDOWN, WindowFromPoint,
};

const MOUSE_INJECTED: u32 = LLMHF_INJECTED | LLMHF_LOWER_IL_INJECTED;
const KEY_INJECTED: u32 = LLKHF_INJECTED | LLKHF_LOWER_IL_INJECTED;

// Las *hook procs* no reciben datos de usuario: la ventana propia, el «solo uno» y la marca van en
// estáticos. `LAST_REAL_MS` es el `GetTickCount64` de la última entrada real (0 = ninguna).
static OWN_WINDOW: AtomicIsize = AtomicIsize::new(0);
static INSTALLED: AtomicBool = AtomicBool::new(false);
static LAST_REAL_MS: AtomicU64 = AtomicU64::new(0);
static LAST_HAS_POINT: AtomicBool = AtomicBool::new(false);
// Dónde se pulsó (`DX`, `DY`) y dónde se soltó (`X`, `Y`) el último clic marcado.
static LAST_DX: AtomicI32 = AtomicI32::new(0);
static LAST_DY: AtomicI32 = AtomicI32::new(0);
static LAST_X: AtomicI32 = AtomicI32::new(0);
static LAST_Y: AtomicI32 = AtomicI32::new(0);
static LAST_RECT: [AtomicI32; 4] = rect_cells();
// Un pulsado real sobre la ventana, a la espera de su soltado (0 = ninguno).
static PEND_MS: AtomicU64 = AtomicU64::new(0);
static PEND_X: AtomicI32 = AtomicI32::new(0);
static PEND_Y: AtomicI32 = AtomicI32::new(0);
static PEND_RECT: [AtomicI32; 4] = rect_cells();
// Último Tab real con la ventana propia en primer plano (0 = ninguno).
static NAV_MS: AtomicU64 = AtomicU64::new(0);

const fn rect_cells() -> [AtomicI32; 4] {
    [
        AtomicI32::new(0),
        AtomicI32::new(0),
        AtomicI32::new(0),
        AtomicI32::new(0),
    ]
}

type Rect = (i32, i32, i32, i32);

fn store_rect(cells: &[AtomicI32; 4], r: Rect) {
    cells[0].store(r.0, Ordering::Relaxed);
    cells[1].store(r.1, Ordering::Relaxed);
    cells[2].store(r.2, Ordering::Relaxed);
    cells[3].store(r.3, Ordering::Relaxed);
}

fn load_rect(cells: &[AtomicI32; 4]) -> Rect {
    (
        cells[0].load(Ordering::Relaxed),
        cells[1].load(Ordering::Relaxed),
        cells[2].load(Ordering::Relaxed),
        cells[3].load(Ordering::Relaxed),
    )
}

/// Un clic real: dónde se pulsó y dónde se soltó, en píxeles físicos de pantalla.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RealClick {
    pub down: (i32, i32),
    pub up: (i32, i32),
}

/// Entrada real consumida. `click: None` es una tecla de activación (Espacio o Intro). `window_rect`
/// es `(left, top, right, bottom)` de la ventana propia en el momento de la marca.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RealInput {
    pub click: Option<RealClick>,
    pub window_rect: (i32, i32, i32, i32),
}

/// Rectángulo `(left, top, right, bottom)` de la ventana propia; `None` si no se puede consultar.
type OwnRect = fn() -> Option<Rect>;

/// ¿Es un botón izquierdo real (no inyectado) sobre la ventana propia? La consulta de ventana solo se
/// hace si lo demás se cumple, para que el *hook* sea barato. El toque y el lápiz llegan promovidos a
/// botón izquierdo.
fn real_mouse_mark(
    msg: u32,
    flags: u32,
    own: isize,
    root_at_point: impl FnOnce() -> Option<NonZeroIsize>,
) -> bool {
    (msg == WM_LBUTTONDOWN || msg == WM_LBUTTONUP)
        && flags & MOUSE_INJECTED == 0
        && own != 0
        && root_at_point().map(NonZeroIsize::get) == Some(own)
}

/// ¿Es Espacio o Intro real (no inyectado), al PULSAR, con la ventana propia en primer plano? Son las
/// teclas que activan un botón. Al soltar no marca: una tecla pulsada en otra app y soltada con
/// Dayana ya delante no cuenta.
fn real_key_mark(
    msg: u32,
    vk: u32,
    flags: u32,
    own: isize,
    foreground_root: impl FnOnce() -> Option<NonZeroIsize>,
) -> bool {
    (vk == u32::from(VK_SPACE) || vk == u32::from(VK_RETURN))
        && real_key_down(msg, flags, own, foreground_root)
}

/// ¿Es un Tab real al pulsar, con la ventana propia en primer plano? Marca la navegación (el foco
/// llegó a «Aprobar» por una tecla de verdad), nunca una activación.
fn real_tab_mark(
    msg: u32,
    vk: u32,
    flags: u32,
    own: isize,
    foreground_root: impl FnOnce() -> Option<NonZeroIsize>,
) -> bool {
    vk == u32::from(VK_TAB) && real_key_down(msg, flags, own, foreground_root)
}

/// Pulsación (no suelta) real, no inyectada, con la ventana propia en primer plano.
fn real_key_down(
    msg: u32,
    flags: u32,
    own: isize,
    foreground_root: impl FnOnce() -> Option<NonZeroIsize>,
) -> bool {
    (msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN)
        && flags & KEY_INJECTED == 0
        && own != 0
        && foreground_root().map(NonZeroIsize::get) == Some(own)
}

/// ¿Sigue vigente una marca? `mark_ms == 0` es «ninguna».
fn fresh(mark_ms: u64, now_ms: u64, max_age: Duration) -> bool {
    mark_ms != 0 && now_ms >= mark_ms && u128::from(now_ms - mark_ms) <= max_age.as_millis()
}

/// Apunta la marca de activación: `click` = (pulsado, soltado) o `None` para una tecla, más el
/// rectángulo de la ventana en ese momento.
fn store_mark(now_ms: u64, click: Option<((i32, i32), (i32, i32))>, rect: Rect) {
    if let Some(((dx, dy), (x, y))) = click {
        LAST_DX.store(dx, Ordering::Relaxed);
        LAST_DY.store(dy, Ordering::Relaxed);
        LAST_X.store(x, Ordering::Relaxed);
        LAST_Y.store(y, Ordering::Relaxed);
    }
    store_rect(&LAST_RECT, rect);
    LAST_HAS_POINT.store(click.is_some(), Ordering::Relaxed);
    // `max(1)`: el 0 significa «ninguna marca».
    LAST_REAL_MS.store(now_ms.max(1), Ordering::Relaxed);
}

/// Consume la marca (la deja a 0) y la devuelve solo si sigue vigente.
fn take_mark(now_ms: u64, max_age: Duration) -> Option<RealInput> {
    let mark_ms = LAST_REAL_MS.swap(0, Ordering::Relaxed);
    fresh(mark_ms, now_ms, max_age).then(|| RealInput {
        click: LAST_HAS_POINT.load(Ordering::Relaxed).then(|| RealClick {
            down: (
                LAST_DX.load(Ordering::Relaxed),
                LAST_DY.load(Ordering::Relaxed),
            ),
            up: (
                LAST_X.load(Ordering::Relaxed),
                LAST_Y.load(Ordering::Relaxed),
            ),
        }),
        window_rect: load_rect(&LAST_RECT),
    })
}

/// Consume la marca de navegación (Tab) y dice si seguía vigente.
fn take_nav(now_ms: u64, max_age: Duration) -> bool {
    fresh(NAV_MS.swap(0, Ordering::Relaxed), now_ms, max_age)
}

/// Borra todas las marcas y el pulsado pendiente.
fn clear_marks() {
    LAST_REAL_MS.store(0, Ordering::SeqCst);
    PEND_MS.store(0, Ordering::SeqCst);
    NAV_MS.store(0, Ordering::SeqCst);
}

/// Rectángulo de la ventana propia en pantalla (`GetWindowRect`); `None` si falla (fallo cerrado).
fn own_window_rect() -> Option<Rect> {
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: `GetWindowRect` acepta cualquier HWND (falla con 0 si no es válido) y `rect` es un
    // RECT válido y exclusivo durante la llamada.
    let ok = unsafe { GetWindowRect(OWN_WINDOW.load(Ordering::Relaxed) as HWND, &mut rect) };
    (ok != 0).then_some((rect.left, rect.top, rect.right, rect.bottom))
}

fn root_of(hwnd: HWND) -> Option<NonZeroIsize> {
    // SAFETY: `GetAncestor` acepta cualquier HWND, incluso nulo o inválido (devuelve nulo).
    NonZeroIsize::new(unsafe { GetAncestor(hwnd, GA_ROOT) } as isize)
}

fn point_in_rect(pt: POINT, r: &RECT) -> bool {
    pt.x >= r.left && pt.x < r.right && pt.y >= r.top && pt.y < r.bottom
}

/// Raíz de la ventana bajo `pt`, pero solo si el punto cae dentro de la ventana propia: así el *hook*
/// global no llama a `WindowFromPoint` (que puede mandar mensajes a otros procesos) con cada movimiento.
fn root_at(pt: POINT) -> Option<NonZeroIsize> {
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: `GetWindowRect` acepta cualquier HWND (falla con 0 si no es válido) y `rect` es un
    // RECT válido y exclusivo durante la llamada; no manda mensajes a otros procesos.
    let ok = unsafe { GetWindowRect(OWN_WINDOW.load(Ordering::Relaxed) as HWND, &mut rect) };
    if ok == 0 || !point_in_rect(pt, &rect) {
        return None;
    }
    // SAFETY: `WindowFromPoint` solo lee el punto, que se pasa por valor.
    let hwnd = unsafe { WindowFromPoint(pt) };
    root_of(hwnd)
}

fn foreground_root() -> Option<NonZeroIsize> {
    // SAFETY: `GetForegroundWindow` no tiene precondiciones.
    let hwnd = unsafe { GetForegroundWindow() };
    root_of(hwnd)
}

/// Cuerpo de la *hook proc* del ratón, separado para poder probarlo con una consulta de ventana falsa.
/// Un clic es pulsar y soltar, los dos reales y sobre la ventana propia, con la ventana en el mismo
/// sitio: cualquier otro pulsado o soltado (inyectado, ajeno) borra el pulsado pendiente (falla
/// cerrado). El *hook* es barato: `GetWindowRect` solo se pide cuando lo demás ya se cumple.
fn on_mouse(
    n_code: i32,
    msg: u32,
    info: &MSLLHOOKSTRUCT,
    now_ms: u64,
    root_at: fn(POINT) -> Option<NonZeroIsize>,
    own_rect: OwnRect,
) {
    if n_code != HC_ACTION as i32 || (msg != WM_LBUTTONDOWN && msg != WM_LBUTTONUP) {
        return;
    }
    let real = real_mouse_mark(msg, info.flags, OWN_WINDOW.load(Ordering::Relaxed), || {
        root_at(info.pt)
    });
    let rect = if real { own_rect() } else { None };
    let Some(rect) = rect else {
        PEND_MS.store(0, Ordering::Relaxed);
        return;
    };
    let point = (info.pt.x, info.pt.y);
    if msg == WM_LBUTTONDOWN {
        PEND_X.store(point.0, Ordering::Relaxed);
        PEND_Y.store(point.1, Ordering::Relaxed);
        store_rect(&PEND_RECT, rect);
        PEND_MS.store(now_ms.max(1), Ordering::Relaxed);
    } else if PEND_MS.swap(0, Ordering::Relaxed) != 0 && load_rect(&PEND_RECT) == rect {
        let down = (
            PEND_X.load(Ordering::Relaxed),
            PEND_Y.load(Ordering::Relaxed),
        );
        store_mark(now_ms, Some((down, point)), rect);
    }
}

/// Cuerpo de la *hook proc* del teclado, separado por lo mismo: Espacio e Intro marcan una activación
/// (con el rectángulo de la ventana) y Tab marca la navegación.
fn on_key(
    n_code: i32,
    msg: u32,
    info: &KBDLLHOOKSTRUCT,
    now_ms: u64,
    foreground_root: fn() -> Option<NonZeroIsize>,
    own_rect: OwnRect,
) {
    if n_code != HC_ACTION as i32 {
        return;
    }
    let own = OWN_WINDOW.load(Ordering::Relaxed);
    if real_key_mark(msg, info.vkCode, info.flags, own, foreground_root) {
        if let Some(rect) = own_rect() {
            store_mark(now_ms, None, rect);
        }
    } else if real_tab_mark(msg, info.vkCode, info.flags, own, foreground_root) {
        NAV_MS.store(now_ms.max(1), Ordering::Relaxed);
    }
}

fn call_next(n_code: i32, w_param: WPARAM, l_param: LPARAM) -> LRESULT {
    // SAFETY: desde Windows 8 `CallNextHookEx` ignora el HHOOK, así que el nulo vale; los demás
    // argumentos son los mismos que recibió la *hook proc*.
    unsafe { CallNextHookEx(ptr::null_mut(), n_code, w_param, l_param) }
}

fn tick_ms() -> u64 {
    // SAFETY: `GetTickCount64` no tiene precondiciones.
    unsafe { GetTickCount64() }
}

// Las *hook procs* solo observan: SIEMPRE devuelven `CallNextHookEx`, nunca descartan nada.
unsafe extern "system" fn mouse_proc(n_code: i32, w_param: WPARAM, l_param: LPARAM) -> LRESULT {
    // Con `n_code < 0` no se toca `l_param`: solo con HC_ACTION apunta a la estructura.
    if n_code == HC_ACTION as i32 {
        // SAFETY: con HC_ACTION, `l_param` apunta a un MSLLHOOKSTRUCT válido durante la llamada;
        // `as_ref` cubre además el nulo.
        if let Some(info) = unsafe { (l_param as *const MSLLHOOKSTRUCT).as_ref() } {
            on_mouse(
                n_code,
                w_param as u32,
                info,
                tick_ms(),
                root_at,
                own_window_rect,
            );
        }
    }
    call_next(n_code, w_param, l_param)
}

unsafe extern "system" fn keyboard_proc(n_code: i32, w_param: WPARAM, l_param: LPARAM) -> LRESULT {
    // Con `n_code < 0` no se toca `l_param`: solo con HC_ACTION apunta a la estructura.
    if n_code == HC_ACTION as i32 {
        // SAFETY: con HC_ACTION, `l_param` apunta a un KBDLLHOOKSTRUCT válido durante la llamada;
        // `as_ref` cubre además el nulo.
        if let Some(info) = unsafe { (l_param as *const KBDLLHOOKSTRUCT).as_ref() } {
            on_key(
                n_code,
                w_param as u32,
                info,
                tick_ms(),
                foreground_root,
                own_window_rect,
            );
        }
    }
    call_next(n_code, w_param, l_param)
}

fn set_hook(
    id: WINDOWS_HOOK_ID,
    proc_: HOOKPROC,
    module: windows_sys::Win32::Foundation::HMODULE,
) -> io::Result<HHOOK> {
    // SAFETY: `proc_` es una `extern "system" fn` con la firma del *hook*; hilo 0 = global.
    let hook = unsafe { SetWindowsHookExW(id, proc_, module, 0) };
    if hook.is_null() {
        Err(io::Error::last_os_error())
    } else {
        Ok(hook)
    }
}

/// ¿Ya no está el *hook*? `ERROR_INVALID_HOOK_HANDLE` significa que Windows lo quitó antes (por
/// lento): cuenta como quitado. Cualquier otro error, no (falla cerrado).
fn hook_gone(ok: bool, last_error: u32) -> bool {
    ok || last_error == ERROR_INVALID_HOOK_HANDLE
}

/// `true` si ya no queda instalado.
fn unhook(hook: HHOOK) -> bool {
    // SAFETY: `hook` salió de `SetWindowsHookExW`; si ya no existe, la llamada falla sin más.
    let ok = unsafe { UnhookWindowsHookEx(hook) } != 0;
    // SAFETY: `GetLastError` no tiene precondiciones; se lee justo tras la llamada que falló.
    let last_error = if ok { 0 } else { unsafe { GetLastError() } };
    hook_gone(ok, last_error)
}

fn reset_statics() {
    OWN_WINDOW.store(0, Ordering::SeqCst);
    clear_marks();
    INSTALLED.store(false, Ordering::SeqCst);
}

/// La ventana existe, es de nivel superior y es de este hilo y este proceso: el *hook* va en el hilo
/// de su bucle de mensajes.
fn is_own_top_level_window(own: NonZeroIsize) -> bool {
    let hwnd = own.get() as HWND;
    // SAFETY: `IsWindow` acepta cualquier HWND.
    if unsafe { IsWindow(hwnd) } == 0 {
        return false;
    }
    if root_of(hwnd) != Some(own) {
        return false;
    }
    let mut pid = 0u32;
    // SAFETY: `pid` es un u32 válido y exclusivo durante la llamada.
    let thread = unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    // SAFETY: `GetCurrentThreadId` no tiene precondiciones.
    let own_thread = unsafe { GetCurrentThreadId() };
    // SAFETY: `GetCurrentProcessId` no tiene precondiciones.
    let own_pid = unsafe { GetCurrentProcessId() };
    thread == own_thread && pid == own_pid
}

/// Mantiene vivos los dos *hooks*. Solo hay uno a la vez. No es `Send`: el *hook* pertenece al
/// hilo que lo instaló y necesita su bucle de mensajes.
pub struct InputGuard {
    mouse: HHOOK,
    keyboard: HHOOK,
    _not_send: PhantomData<*const ()>,
}

impl InputGuard {
    /// Instala los *hooks*. Si algo falla devuelve el error y no queda nada instalado: quien lo
    /// llame no debe habilitar «Aprobar» (falla cerrado). `own_window` debe ser una ventana de nivel
    /// superior de este hilo, o devuelve `InvalidInput`.
    pub fn install(own_window: NonZeroIsize) -> io::Result<InputGuard> {
        if !is_own_top_level_window(own_window) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "la ventana no existe, no es de nivel superior o no es de este hilo",
            ));
        }
        if INSTALLED
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "ya hay un InputGuard instalado",
            ));
        }
        // SAFETY: con nulo devuelve el módulo del ejecutable; no tiene más precondiciones.
        let module = unsafe { GetModuleHandleW(ptr::null()) };
        if module.is_null() {
            let e = io::Error::last_os_error();
            reset_statics();
            return Err(e);
        }
        OWN_WINDOW.store(own_window.get(), Ordering::SeqCst);
        clear_marks();
        let mouse = match set_hook(WH_MOUSE_LL, Some(mouse_proc), module) {
            Ok(h) => h,
            Err(e) => {
                reset_statics();
                return Err(e);
            }
        };
        let keyboard = match set_hook(WH_KEYBOARD_LL, Some(keyboard_proc), module) {
            Ok(h) => h,
            Err(e) => {
                // Si el primero no se quita, sigue vivo: los estáticos se quedan como están.
                if unhook(mouse) {
                    reset_statics();
                }
                return Err(e);
            }
        };
        Ok(InputGuard {
            mouse,
            keyboard,
            _not_send: PhantomData,
        })
    }

    /// Consume la marca de la última entrada real sobre la ventana y la devuelve si tiene como mucho
    /// `max_age`. Pide `&self` a propósito: no se puede aprobar sin un `InputGuard` vivo.
    pub fn take_real_input(&self, max_age: Duration) -> Option<RealInput> {
        take_mark(tick_ms(), max_age)
    }

    /// Consume la marca de navegación (Tab real con la ventana propia en primer plano) y dice si
    /// seguía vigente. No es una marca de activación: no cambia lo que devuelve `take_real_input`.
    pub fn take_real_navigation(&self, max_age: Duration) -> bool {
        take_nav(tick_ms(), max_age)
    }
}

impl Drop for InputGuard {
    fn drop(&mut self) {
        // Se intentan quitar los dos. Si alguno falla NO se reinician los estáticos: `INSTALLED`
        // sigue a `true` (no se pueden apilar *hooks*, así que ningún `install` posterior funcionará
        // y no se podrá aprobar desde la ventana: falla cerrado). Desde `Drop` no se puede propagar
        // ni registrar (este crate no tiene `tracing`).
        let mouse_ok = unhook(self.mouse);
        let keyboard_ok = unhook(self.keyboard);
        if mouse_ok && keyboard_ok {
            reset_statics();
        } else {
            clear_marks();
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::sync::Mutex;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{VK_SHIFT, VK_TAB};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, GetDesktopWindow, WM_KEYUP, WM_MOUSEMOVE, WM_RBUTTONDOWN,
    };

    const OWN: NonZeroIsize = NonZeroIsize::new(0x1000).unwrap();
    const OTHER: NonZeroIsize = NonZeroIsize::new(0x2000).unwrap();
    const MAX: Duration = Duration::from_millis(500);

    // Los estáticos son únicos en el proceso y las pruebas corren en paralelo.
    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn lock() -> std::sync::MutexGuard<'static, ()> {
        TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    // Los valores documentados de Windows: si una constante cambiara, estas pruebas lo ven.
    #[test]
    fn flag_constants_have_documented_values() {
        assert_eq!(LLMHF_INJECTED, 0x01);
        assert_eq!(LLMHF_LOWER_IL_INJECTED, 0x02);
        assert_eq!(LLKHF_INJECTED, 0x10);
        assert_eq!(LLKHF_LOWER_IL_INJECTED, 0x02);
    }

    /// Ejecuta `real_mouse_mark` y dice si consultó la ventana.
    fn mouse(msg: u32, flags: u32, own: isize, root: Option<NonZeroIsize>) -> (bool, u32) {
        let calls = Cell::new(0);
        let r = real_mouse_mark(msg, flags, own, || {
            calls.set(calls.get() + 1);
            root
        });
        (r, calls.get())
    }

    fn key(vk: u32, flags: u32, own: isize, root: Option<NonZeroIsize>) -> (bool, u32) {
        key_msg(WM_KEYDOWN, vk, flags, own, root)
    }

    fn key_msg(
        msg: u32,
        vk: u32,
        flags: u32,
        own: isize,
        root: Option<NonZeroIsize>,
    ) -> (bool, u32) {
        let calls = Cell::new(0);
        let r = real_key_mark(msg, vk, flags, own, || {
            calls.set(calls.get() + 1);
            root
        });
        (r, calls.get())
    }

    #[test]
    fn real_mouse_mark_accepts_real_left_button_over_own_window() {
        assert!(mouse(WM_LBUTTONDOWN, 0, OWN.get(), Some(OWN)).0);
        assert!(mouse(WM_LBUTTONUP, 0, OWN.get(), Some(OWN)).0);
    }

    #[test]
    fn real_mouse_mark_rejects_injected_without_querying_the_window() {
        for flags in [
            LLMHF_INJECTED,
            LLMHF_LOWER_IL_INJECTED,
            LLMHF_INJECTED | LLMHF_LOWER_IL_INJECTED,
        ] {
            assert_eq!(
                mouse(WM_LBUTTONDOWN, flags, OWN.get(), Some(OWN)),
                (false, 0)
            );
        }
    }

    #[test]
    fn real_mouse_mark_rejects_other_messages_and_windows() {
        assert!(!mouse(WM_MOUSEMOVE, 0, OWN.get(), Some(OWN)).0);
        assert!(!mouse(WM_RBUTTONDOWN, 0, OWN.get(), Some(OWN)).0);
        assert!(!mouse(WM_LBUTTONDOWN, 0, OWN.get(), None).0);
        assert!(!mouse(WM_LBUTTONDOWN, 0, OWN.get(), Some(OTHER)).0);
        // Sin ventana propia no se compara ni un 0 con un 0.
        assert!(!mouse(WM_LBUTTONDOWN, 0, 0, None).0);
        assert!(!mouse(WM_LBUTTONDOWN, 0, 0, Some(OWN)).0);
    }

    #[test]
    fn real_key_mark_accepts_space_and_enter_with_own_window_foreground() {
        assert!(key(u32::from(VK_SPACE), 0, OWN.get(), Some(OWN)).0);
        assert!(key(u32::from(VK_RETURN), 0, OWN.get(), Some(OWN)).0);
        assert!(key_msg(WM_SYSKEYDOWN, u32::from(VK_SPACE), 0, OWN.get(), Some(OWN)).0);
    }

    #[test]
    fn real_key_mark_rejects_key_release() {
        assert_eq!(
            key_msg(WM_KEYUP, u32::from(VK_SPACE), 0, OWN.get(), Some(OWN)),
            (false, 0)
        );
    }

    #[test]
    fn hook_gone_only_for_ok_or_invalid_hook_handle() {
        assert!(hook_gone(true, 0));
        assert!(hook_gone(false, ERROR_INVALID_HOOK_HANDLE));
        assert!(!hook_gone(false, 0));
        assert!(!hook_gone(false, 5), "ACCESS_DENIED: sigue instalado");
    }

    #[test]
    fn point_in_rect_is_half_open() {
        let r = RECT {
            left: 10,
            top: 20,
            right: 110,
            bottom: 70,
        };
        assert!(point_in_rect(POINT { x: 10, y: 20 }, &r));
        assert!(point_in_rect(POINT { x: 109, y: 69 }, &r));
        assert!(!point_in_rect(POINT { x: 110, y: 30 }, &r));
        assert!(!point_in_rect(POINT { x: 50, y: 70 }, &r));
        assert!(!point_in_rect(POINT { x: 9, y: 30 }, &r));
        assert!(!point_in_rect(POINT { x: 50, y: 19 }, &r));
    }

    #[test]
    fn root_at_without_a_valid_own_window_is_none() {
        let _g = lock();
        reset_for_test();
        // 0x1000 no es una ventana: GetWindowRect falla y no se llama a WindowFromPoint.
        assert_eq!(root_at(POINT { x: 0, y: 0 }), None);
        OWN_WINDOW.store(0, Ordering::SeqCst);
        assert_eq!(root_at(POINT { x: 0, y: 0 }), None);
    }

    #[test]
    fn real_key_mark_rejects_other_keys_injected_and_other_windows() {
        assert!(!key(u32::from(VK_TAB), 0, OWN.get(), Some(OWN)).0);
        assert!(!key(u32::from(b'A'), 0, OWN.get(), Some(OWN)).0);
        for flags in [
            LLKHF_INJECTED,
            LLKHF_LOWER_IL_INJECTED,
            LLKHF_INJECTED | LLKHF_LOWER_IL_INJECTED,
        ] {
            assert_eq!(
                key(u32::from(VK_SPACE), flags, OWN.get(), Some(OWN)),
                (false, 0)
            );
        }
        assert!(!key(u32::from(VK_SPACE), 0, OWN.get(), None).0);
        assert!(!key(u32::from(VK_SPACE), 0, OWN.get(), Some(OTHER)).0);
        assert!(!key(u32::from(VK_SPACE), 0, 0, None).0);
    }

    #[test]
    fn fresh_checks_age_and_zero() {
        assert!(!fresh(0, 100, MAX));
        assert!(fresh(100, 200, MAX));
        assert!(fresh(100, 600, MAX), "justo en max_age vale");
        assert!(!fresh(100, 601, MAX));
        assert!(!fresh(200, 100, MAX), "now < mark no vale");
    }

    fn own_root(_: POINT) -> Option<NonZeroIsize> {
        Some(OWN)
    }
    fn other_root(_: POINT) -> Option<NonZeroIsize> {
        Some(OTHER)
    }
    fn own_foreground() -> Option<NonZeroIsize> {
        Some(OWN)
    }
    fn other_foreground() -> Option<NonZeroIsize> {
        Some(OTHER)
    }

    // El rectángulo de la ventana propia que «ve» el hook en cada prueba.
    const RECT_A: (i32, i32, i32, i32) = (10, 20, 110, 70);
    const RECT_B: (i32, i32, i32, i32) = (300, 400, 420, 470);
    fn rect_a() -> Option<(i32, i32, i32, i32)> {
        Some(RECT_A)
    }
    fn rect_b() -> Option<(i32, i32, i32, i32)> {
        Some(RECT_B)
    }
    fn no_rect() -> Option<(i32, i32, i32, i32)> {
        None
    }

    fn mouse_info(flags: u32, x: i32, y: i32) -> MSLLHOOKSTRUCT {
        MSLLHOOKSTRUCT {
            pt: POINT { x, y },
            mouseData: 0,
            flags,
            time: 0,
            dwExtraInfo: 0,
        }
    }

    fn key_info(vk: u32, flags: u32) -> KBDLLHOOKSTRUCT {
        KBDLLHOOKSTRUCT {
            vkCode: vk,
            scanCode: 0,
            flags,
            time: 0,
            dwExtraInfo: 0,
        }
    }

    // Los estáticos nuevos se limpian en `reset_statics` (lo comprueba una prueba aparte).
    fn reset_for_test() {
        reset_statics();
        OWN_WINDOW.store(OWN.get(), Ordering::SeqCst);
    }

    const HC: i32 = HC_ACTION as i32;

    /// Botón izquierdo real sobre la ventana propia, con su rectángulo `rect_a`.
    fn down(x: i32, y: i32, t: u64) {
        on_mouse(
            HC,
            WM_LBUTTONDOWN,
            &mouse_info(0, x, y),
            t,
            own_root,
            rect_a,
        );
    }
    fn up(x: i32, y: i32, t: u64) {
        on_mouse(HC, WM_LBUTTONUP, &mouse_info(0, x, y), t, own_root, rect_a);
    }
    fn key_down(vk: u16, t: u64) {
        on_key(
            HC,
            WM_KEYDOWN,
            &key_info(u32::from(vk), 0),
            t,
            own_foreground,
            rect_a,
        );
    }

    fn click(down: (i32, i32), up: (i32, i32)) -> Option<RealInput> {
        Some(RealInput {
            click: Some(RealClick { down, up }),
            window_rect: RECT_A,
        })
    }

    fn key_input(window_rect: (i32, i32, i32, i32)) -> Option<RealInput> {
        Some(RealInput {
            click: None,
            window_rect,
        })
    }

    #[test]
    fn a_real_press_alone_marks_nothing() {
        let _g = lock();
        reset_for_test();
        down(30, 40, 1000);
        assert_eq!(
            take_mark(1000, MAX),
            None,
            "pulsar solo apunta un pendiente"
        );
    }

    #[test]
    fn press_and_release_over_own_window_make_a_click_with_both_points_and_the_rect() {
        let _g = lock();
        reset_for_test();
        down(30, 40, 1000);
        up(35, 45, 1100);
        assert_eq!(take_mark(1200, MAX), click((30, 40), (35, 45)));
        assert_eq!(take_mark(1200, MAX), None, "la marca se consume una vez");
    }

    #[test]
    fn a_release_without_a_pending_press_marks_nothing() {
        let _g = lock();
        reset_for_test();
        up(35, 45, 1000);
        assert_eq!(take_mark(1000, MAX), None);
    }

    #[test]
    fn the_release_consumes_the_pending_press() {
        let _g = lock();
        reset_for_test();
        down(30, 40, 1000);
        up(31, 41, 1010);
        assert!(take_mark(1020, MAX).is_some());
        // Un segundo soltar sin pulsar de nuevo no vale: el pendiente ya se gastó.
        up(32, 42, 1030);
        assert_eq!(take_mark(1040, MAX), None);
    }

    #[test]
    fn an_injected_or_foreign_press_clears_the_pending_press() {
        let _g = lock();
        reset_for_test();
        down(30, 40, 1000);
        on_mouse(
            HC,
            WM_LBUTTONDOWN,
            &mouse_info(LLMHF_INJECTED, 30, 40),
            1010,
            own_root,
            rect_a,
        );
        up(35, 45, 1020);
        assert_eq!(take_mark(1030, MAX), None, "pulsado inyectado");

        reset_for_test();
        down(30, 40, 1000);
        on_mouse(
            HC,
            WM_LBUTTONDOWN,
            &mouse_info(0, 500, 500),
            1010,
            other_root,
            rect_a,
        );
        up(35, 45, 1020);
        assert_eq!(take_mark(1030, MAX), None, "pulsado fuera de la ventana");
    }

    #[test]
    fn a_drag_that_starts_outside_and_ends_inside_marks_nothing() {
        let _g = lock();
        reset_for_test();
        on_mouse(
            HC,
            WM_LBUTTONDOWN,
            &mouse_info(0, 500, 500),
            1000,
            other_root,
            rect_a,
        );
        up(35, 45, 1100);
        assert_eq!(take_mark(1100, MAX), None);
    }

    #[test]
    fn an_injected_release_or_a_negative_n_code_marks_nothing() {
        let _g = lock();
        reset_for_test();
        down(30, 40, 1000);
        on_mouse(
            HC,
            WM_LBUTTONUP,
            &mouse_info(LLMHF_INJECTED, 35, 45),
            1010,
            own_root,
            rect_a,
        );
        assert_eq!(take_mark(1020, MAX), None, "soltado inyectado");

        reset_for_test();
        on_mouse(
            -1,
            WM_LBUTTONDOWN,
            &mouse_info(0, 30, 40),
            1000,
            own_root,
            rect_a,
        );
        up(35, 45, 1010);
        assert_eq!(
            take_mark(1020, MAX),
            None,
            "n_code < 0 no apunta el pulsado"
        );
    }

    #[test]
    fn a_window_that_moves_between_press_and_release_marks_nothing() {
        let _g = lock();
        reset_for_test();
        on_mouse(
            HC,
            WM_LBUTTONDOWN,
            &mouse_info(0, 30, 40),
            1000,
            own_root,
            rect_a,
        );
        on_mouse(
            HC,
            WM_LBUTTONUP,
            &mouse_info(0, 30, 40),
            1010,
            own_root,
            rect_b,
        );
        assert_eq!(take_mark(1020, MAX), None);
    }

    #[test]
    fn the_mark_keeps_the_window_rect_of_the_moment_it_was_made() {
        let _g = lock();
        reset_for_test();
        on_mouse(
            HC,
            WM_LBUTTONDOWN,
            &mouse_info(0, 310, 410),
            1000,
            own_root,
            rect_b,
        );
        on_mouse(
            HC,
            WM_LBUTTONUP,
            &mouse_info(0, 311, 411),
            1010,
            own_root,
            rect_b,
        );
        assert_eq!(
            take_mark(1020, MAX),
            Some(RealInput {
                click: Some(RealClick {
                    down: (310, 410),
                    up: (311, 411)
                }),
                window_rect: RECT_B,
            })
        );
        reset_for_test();
        on_key(
            HC,
            WM_KEYDOWN,
            &key_info(u32::from(VK_SPACE), 0),
            1000,
            own_foreground,
            rect_b,
        );
        assert_eq!(take_mark(1010, MAX), key_input(RECT_B));
    }

    #[test]
    fn without_the_window_rect_there_is_no_mark() {
        let _g = lock();
        reset_for_test();
        down(30, 40, 1000);
        on_mouse(
            HC,
            WM_LBUTTONUP,
            &mouse_info(0, 35, 45),
            1010,
            own_root,
            no_rect,
        );
        assert_eq!(take_mark(1020, MAX), None, "clic sin rectángulo");

        reset_for_test();
        on_mouse(
            HC,
            WM_LBUTTONDOWN,
            &mouse_info(0, 30, 40),
            1000,
            own_root,
            no_rect,
        );
        up(35, 45, 1010);
        assert_eq!(take_mark(1020, MAX), None, "pulsado sin rectángulo");

        reset_for_test();
        on_key(
            HC,
            WM_KEYDOWN,
            &key_info(u32::from(VK_SPACE), 0),
            1000,
            own_foreground,
            no_rect,
        );
        assert_eq!(take_mark(1010, MAX), None, "tecla sin rectángulo");
    }

    #[test]
    fn reset_statics_clears_the_pending_press_and_the_navigation_mark() {
        let _g = lock();
        reset_for_test();
        down(30, 40, 1000);
        key_down(VK_TAB, 1000);
        reset_for_test();
        up(35, 45, 1010);
        assert_eq!(take_mark(1020, MAX), None, "el pendiente no sobrevive");
        assert!(!take_nav(1020, MAX), "la navegación no sobrevive");
    }

    #[test]
    fn on_key_marks_only_real_space_or_enter_with_own_foreground() {
        let _g = lock();
        reset_for_test();
        on_key(
            -1,
            WM_KEYDOWN,
            &key_info(u32::from(VK_SPACE), 0),
            1000,
            own_foreground,
            rect_a,
        );
        assert_eq!(take_mark(1000, MAX), None);
        on_key(
            HC,
            WM_KEYDOWN,
            &key_info(u32::from(VK_SPACE), LLKHF_INJECTED),
            1000,
            own_foreground,
            rect_a,
        );
        assert_eq!(take_mark(1000, MAX), None);
        on_key(
            HC,
            WM_KEYDOWN,
            &key_info(u32::from(VK_SPACE), 0),
            1000,
            other_foreground,
            rect_a,
        );
        assert_eq!(take_mark(1000, MAX), None);
        on_key(
            HC,
            WM_KEYUP,
            &key_info(u32::from(VK_SPACE), 0),
            1000,
            own_foreground,
            rect_a,
        );
        assert_eq!(take_mark(1000, MAX), None, "soltar no marca");
        on_key(
            HC,
            WM_KEYDOWN,
            &key_info(u32::from(VK_RETURN), 0),
            1000,
            own_foreground,
            rect_a,
        );
        assert_eq!(take_mark(1100, MAX), key_input(RECT_A));
        assert_eq!(take_mark(1100, MAX), None);
    }

    #[test]
    fn a_key_mark_after_a_click_mark_has_no_click_and_the_reverse_has() {
        let _g = lock();
        reset_for_test();
        down(7, 8, 1000);
        up(7, 8, 1005);
        key_down(VK_SPACE, 1010);
        assert_eq!(take_mark(1020, MAX), key_input(RECT_A));
        key_down(VK_SPACE, 1030);
        down(9, 10, 1035);
        up(9, 10, 1040);
        assert_eq!(take_mark(1050, MAX), click((9, 10), (9, 10)));
    }

    #[test]
    fn tab_marks_navigation_and_never_an_activation() {
        let _g = lock();
        reset_for_test();
        key_down(VK_TAB, 1000);
        assert_eq!(take_mark(1000, MAX), None, "Tab no es una activación");
        assert!(take_nav(1100, MAX));
        assert!(!take_nav(1100, MAX), "la navegación se consume una vez");
        // Una marca de activación vigente no cambia ni se pierde con un Tab.
        key_down(VK_SPACE, 1200);
        key_down(VK_TAB, 1210);
        assert_eq!(take_mark(1220, MAX), key_input(RECT_A));
        down(30, 40, 1300);
        up(31, 41, 1305);
        key_down(VK_TAB, 1310);
        assert_eq!(take_mark(1320, MAX), click((30, 40), (31, 41)));
    }

    #[test]
    fn navigation_marks_only_a_real_tab_press_with_own_foreground() {
        let _g = lock();
        reset_for_test();
        let tab = |msg, flags, root: fn() -> Option<NonZeroIsize>, n_code| {
            on_key(
                n_code,
                msg,
                &key_info(u32::from(VK_TAB), flags),
                1000,
                root,
                rect_a,
            );
            take_nav(1000, MAX)
        };
        assert!(
            !tab(WM_KEYDOWN, LLKHF_INJECTED, own_foreground, HC),
            "inyectado"
        );
        assert!(
            !tab(WM_KEYDOWN, 0, other_foreground, HC),
            "otra ventana delante"
        );
        assert!(!tab(WM_KEYUP, 0, own_foreground, HC), "soltar no marca");
        assert!(!tab(WM_KEYDOWN, 0, own_foreground, -1), "n_code < 0");
        assert!(
            tab(WM_KEYDOWN, 0, own_foreground, HC),
            "el caso bueno marca"
        );
        // Mayúsculas por sí sola no es navegación; Mayúsculas+Tab llega como un VK_TAB más.
        key_down(VK_SHIFT, 1010);
        assert!(!take_nav(1010, MAX));
        key_down(VK_TAB, 1020);
        assert!(take_nav(1020, MAX));
    }

    #[test]
    fn navigation_mark_expires() {
        let _g = lock();
        reset_for_test();
        key_down(VK_TAB, 1000);
        assert!(!take_nav(1501, MAX), "marca vieja");
        key_down(VK_TAB, 2000);
        assert!(take_nav(2500, MAX), "justo en max_age vale");
    }

    // Las procs de verdad (en Wine, sin pantalla): `CallNextHookEx` sin cadena devuelve 0 y no marcan.
    #[test]
    fn mouse_proc_passes_through_and_marks_nothing_for_injected_input() {
        let _g = lock();
        reset_for_test();
        let info = mouse_info(LLMHF_INJECTED, 1, 2);
        // SAFETY: `info` es un MSLLHOOKSTRUCT válido durante la llamada.
        let r = unsafe {
            mouse_proc(
                HC,
                WM_LBUTTONDOWN as WPARAM,
                &info as *const MSLLHOOKSTRUCT as LPARAM,
            )
        };
        assert_eq!(r, 0, "devuelve lo de CallNextHookEx, nunca 1");
        assert_eq!(take_mark(tick_ms(), MAX), None);
        // SAFETY: con n_code < 0 la proc no toca `l_param`.
        let r = unsafe { mouse_proc(-1, WM_LBUTTONDOWN as WPARAM, 0) };
        assert_eq!(r, 0);
        assert_eq!(take_mark(tick_ms(), MAX), None);
    }

    #[test]
    fn keyboard_proc_passes_through_and_marks_nothing_for_injected_input() {
        let _g = lock();
        reset_for_test();
        let info = key_info(u32::from(VK_SPACE), LLKHF_INJECTED);
        // SAFETY: `info` es un KBDLLHOOKSTRUCT válido durante la llamada.
        let r = unsafe {
            keyboard_proc(
                HC,
                WM_KEYDOWN as WPARAM,
                &info as *const KBDLLHOOKSTRUCT as LPARAM,
            )
        };
        assert_eq!(r, 0, "devuelve lo de CallNextHookEx, nunca 1");
        assert_eq!(take_mark(tick_ms(), MAX), None);
        // SAFETY: con n_code < 0 la proc no toca `l_param`.
        let r = unsafe { keyboard_proc(-1, WM_KEYDOWN as WPARAM, 0) };
        assert_eq!(r, 0);
        assert_eq!(take_mark(tick_ms(), MAX), None);
    }

    #[test]
    fn take_mark_rejects_old_marks_and_consumes_them() {
        let _g = lock();
        reset_for_test();
        down(5, 6, 990);
        up(5, 6, 1000);
        assert_eq!(take_mark(1501, MAX), None, "marca vieja");
        assert_eq!(take_mark(1001, MAX), None, "la vieja también se consumió");
    }

    #[test]
    fn take_mark_at_tick_zero_still_counts() {
        let _g = lock();
        reset_for_test();
        on_key(
            HC,
            WM_KEYDOWN,
            &key_info(u32::from(VK_SPACE), 0),
            0,
            own_foreground,
            rect_a,
        );
        // El 0 es «ninguna marca»: se guarda como 1.
        assert!(take_mark(1, MAX).is_some());
    }

    // `InputGuard` no es `Send`: el hook pertenece al hilo que lo instaló. Si lo fuera, la
    // llamada de abajo sería ambigua y no compilaría.
    trait AmbiguousIfSend<A> {
        fn check() {}
    }
    impl<T: ?Sized> AmbiguousIfSend<()> for T {}
    impl<T: ?Sized + Send> AmbiguousIfSend<u8> for T {}

    #[test]
    fn input_guard_is_not_send() {
        <InputGuard as AmbiguousIfSend<_>>::check();
    }

    #[test]
    fn install_rejects_missing_or_foreign_windows() {
        let _g = lock();
        let err = InputGuard::install(OWN).err().expect("ventana inventada");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        // SAFETY: `GetDesktopWindow` no tiene precondiciones.
        let desktop = unsafe { GetDesktopWindow() } as isize;
        if let Some(desktop) = NonZeroIsize::new(desktop) {
            let err = InputGuard::install(desktop)
                .err()
                .expect("el escritorio no es de este hilo");
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        }
        assert!(!INSTALLED.load(Ordering::SeqCst));
    }

    fn create_window() -> NonZeroIsize {
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        // SAFETY: `class` es una cadena ancha terminada en nulo; los demás argumentos son nulos o 0.
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                ptr::null(),
                0,
                0,
                0,
                10,
                10,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null(),
            )
        };
        NonZeroIsize::new(hwnd as isize)
            .unwrap_or_else(|| panic!("CreateWindowExW: {}", io::Error::last_os_error()))
    }

    // Una sola prueba usa `install` con éxito: el hook es único en el proceso.
    #[test]
    #[ignore = "necesita ventana: Windows real (G3 en el PC con --include-ignored); Wine sin pantalla no puede crearlas"]
    fn only_one_guard_at_a_time() {
        let _g = lock();
        let own = create_window();
        let first = InputGuard::install(own).expect("el primer install funciona");
        assert_eq!(first.take_real_input(MAX), None, "al instalar no hay marca");
        assert!(!first.take_real_navigation(MAX), "ni de navegación");
        assert_eq!(
            InputGuard::install(own).err().map(|e| e.kind()),
            Some(io::ErrorKind::AlreadyExists),
            "un segundo install con el primero vivo debe fallar"
        );
        drop(first);
        assert_eq!(OWN_WINDOW.load(Ordering::SeqCst), 0);
        assert_eq!(LAST_REAL_MS.load(Ordering::SeqCst), 0);
        let again = InputGuard::install(own);
        assert!(again.is_ok(), "tras soltarlo, install vuelve a funcionar");
        drop(again);
        // SAFETY: `own` es la ventana creada arriba en este hilo y sigue viva.
        assert_ne!(unsafe { DestroyWindow(own.get() as HWND) }, 0);
    }
}
