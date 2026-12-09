//! Aspecto de la ventana por DWM (W-06b, ADR-63): barra de título oscura y fondo Mica, más la
//! conversión de coordenadas de cliente a pantalla. Sin Mica (Windows 10, fallo de DWM) el llamador
//! deja el color sólido.

use std::io;
use std::num::NonZeroIsize;
use std::ptr;
use std::thread::sleep;
use std::time::{Duration, Instant};

use crate::last_error;
use windows_sys::Win32::Foundation::{GetLastError, HWND, POINT, RECT, SetLastError};
use windows_sys::Win32::Graphics::Dwm::{
    DWMSBT_MAINWINDOW, DWMWA_CLOAKED, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DwmGetWindowAttribute, DwmSetWindowAttribute,
};
use windows_sys::Win32::Graphics::Gdi::{
    ClientToScreen, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTONULL, MONITORINFO,
    MonitorFromWindow,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, EndMenu, GWL_EXSTYLE, GetForegroundWindow, GetWindowLongPtrW,
    GetWindowRect, HWND_TOPMOST, IsIconic, IsWindow, IsWindowVisible, IsZoomed,
    SET_WINDOW_POS_FLAGS, SPI_GETCLIENTAREAANIMATION, SPI_GETWORKAREA, SW_RESTORE,
    SWP_ASYNCWINDOWPOS, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
    SetForegroundWindow, SetProcessDPIAware, SetWindowLongPtrW, SetWindowPos, ShowWindowAsync,
    SystemParametersInfoW,
};
/// Los bits de [`window_ex_style`] que mira la isla.
pub use windows_sys::Win32::UI::WindowsAndMessaging::{
    WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
};

/// Los estilos de la isla (W-10a, ADR-64): siempre encima y fuera de Alt+Tab y de la barra de tareas.
const ISLAND_BITS: u32 = WS_EX_TOPMOST | WS_EX_TOOLWINDOW;

/// Los estilos extendidos que debe tener la isla partiendo de `current` (W-10a C3, RF-05).
///
/// Siempre `TOPMOST | TOOLWINDOW` y sin `APPWINDOW` (winit la fuerza a la barra de tareas). Con
/// `activatable` en falso se pone `NOACTIVATE`; en verdadero se quita, para que mientras la isla
/// muestre una tarjeta de aprobación se pueda activar. Función pura para probarla en Wine.
pub fn island_ex_style(current: u32, activatable: bool) -> u32 {
    let wanted = (current | ISLAND_BITS) & !WS_EX_APPWINDOW;
    if activatable {
        wanted & !WS_EX_NOACTIVATE
    } else {
        wanted | WS_EX_NOACTIVATE
    }
}

/// Comprueba que el HWND existe antes de pasárselo a DWM (que con uno inválido solo da un código).
fn ensure_window(hwnd: NonZeroIsize) -> io::Result<HWND> {
    let hwnd = hwnd.get() as HWND;
    // SAFETY: `IsWindow` acepta cualquier HWND.
    if unsafe { IsWindow(hwnd) } == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "el HWND no es una ventana",
        ));
    }
    Ok(hwnd)
}

/// Un atributo DWM de tipo `i32` (BOOL o enumeración).
fn set_dwm_i32(hwnd: HWND, attribute: i32, value: i32) -> io::Result<()> {
    // SAFETY: `value` vive durante la llamada y `cbattribute` es su tamaño (4 bytes, como pide DWM).
    let hr = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            attribute as u32,
            (&raw const value).cast(),
            size_of::<i32>() as u32,
        )
    };
    if hr < 0 {
        return Err(hresult_error(hr));
    }
    Ok(())
}

/// Un HRESULT de DWM como `io::Error`: los `0x8007xxxx` llevan un código de Win32 (`xxxx`); los
/// demás no son un código de Win32, así que se dejan como texto con el HRESULT entero.
fn hresult_error(hr: i32) -> io::Error {
    if (hr as u32) >> 16 == 0x8007 {
        io::Error::from_raw_os_error(hr & 0xFFFF)
    } else {
        io::Error::other(format!("DWM HRESULT {hr:#010x}"))
    }
}

/// Barra de título oscura si `dark`, y Mica como fondo del sistema. Si algo falla devuelve `Err` y
/// quien llama deja el color sólido.
pub fn set_backdrop(hwnd: NonZeroIsize, dark: bool) -> io::Result<()> {
    let hwnd = ensure_window(hwnd)?;
    set_dwm_i32(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, i32::from(dark))?;
    set_dwm_i32(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, DWMSBT_MAINWINDOW)
}

/// Pasa un punto de la zona cliente de la ventana a coordenadas de pantalla (físicas).
pub fn client_to_screen(hwnd: NonZeroIsize, x: i32, y: i32) -> io::Result<(i32, i32)> {
    let hwnd = ensure_window(hwnd)?;
    let mut point = POINT { x, y };
    // SAFETY: `point` es un `POINT` válido y exclusivo; `ClientToScreen` lo modifica en el sitio.
    let ok = unsafe { ClientToScreen(hwnd, &mut point) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((point.x, point.y))
}

/// ¿La ventana se ve de verdad? Visible, no minimizada, no *cloaked* (otro escritorio virtual,
/// ventana de UWP oculta) y en algún monitor. Un HWND inválido, o cualquier consulta que falle,
/// da `false`.
pub fn is_shown(hwnd: NonZeroIsize) -> bool {
    let hwnd = hwnd.get() as HWND;
    // SAFETY: `IsWindowVisible` acepta cualquier HWND (con uno inválido devuelve 0).
    let visible = unsafe { IsWindowVisible(hwnd) } != 0;
    // SAFETY: `IsIconic` acepta cualquier HWND (con uno inválido devuelve 0).
    let iconic = unsafe { IsIconic(hwnd) } != 0;
    visible && !iconic && !is_cloaked(hwnd) && on_a_monitor(hwnd)
}

/// `DWMWA_CLOAKED` == 0. Si la llamada falla, se cuenta como oculta.
fn is_cloaked(hwnd: HWND) -> bool {
    let mut cloaked: u32 = 0;
    // SAFETY: `cloaked` es un u32 válido y exclusivo durante la llamada, y `cbattribute` es su tamaño.
    let hr = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED as u32,
            (&raw mut cloaked).cast(),
            size_of::<u32>() as u32,
        )
    };
    hr < 0 || cloaked != 0
}

fn on_a_monitor(hwnd: HWND) -> bool {
    // SAFETY: `MonitorFromWindow` acepta cualquier HWND (con uno inválido devuelve nulo).
    !unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONULL) }.is_null()
}

/// `(left, top, right, bottom)` de la ventana en pantalla (`GetWindowRect`).
pub fn window_rect(hwnd: NonZeroIsize) -> io::Result<(i32, i32, i32, i32)> {
    let hwnd = ensure_window(hwnd)?;
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: `rect` es un `RECT` válido y exclusivo durante la llamada.
    let ok = unsafe { GetWindowRect(hwnd, &mut rect) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((rect.left, rect.top, rect.right, rect.bottom))
}

/// La ventana en primer plano; `None` si ahora no hay ninguna (sesión bloqueada o sin escritorio).
pub fn foreground_window() -> Option<NonZeroIsize> {
    // SAFETY: `GetForegroundWindow` no tiene precondiciones.
    NonZeroIsize::new(unsafe { GetForegroundWindow() } as isize)
}

/// ¿Es la ventana en primer plano? Un HWND inválido da `false`.
pub fn is_foreground(hwnd: NonZeroIsize) -> bool {
    foreground_window() == Some(hwnd)
}

/// Cuánto se espera, como mucho, a que una ventana restaurada deje de estar minimizada, y cada cuánto se mira.
const RESTORE_WAIT: Duration = Duration::from_millis(500);
const RESTORE_POLL: Duration = Duration::from_millis(10);

/// Mira `done` cada `step` hasta que dé `true` (devuelve `true`) o pase `wait` (devuelve `false`).
fn poll_until(wait: Duration, step: Duration, mut done: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + wait;
    loop {
        if done() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        sleep(step);
    }
}

/// Trae la ventana al frente: si está minimizada la restaura (`SW_RESTORE`), si quedó sin caber en el
/// área de trabajo la ajusta ([`fit_to_work_area`], #122) y la activa (`SetForegroundWindow`). Un
/// HWND inválido da `Err`. Si falla la restauración o el ajuste, se intenta igualmente el primer plano y
/// se devuelve el primer error al final. Si `SetForegroundWindow` devuelve 0 es porque Windows no le deja
/// robar el foco (documentación de Microsoft), y se avisa con un error en vez de fingir que se hizo.
pub fn bring_to_front(raw: NonZeroIsize) -> io::Result<()> {
    let hwnd = ensure_window(raw)?;
    let mut restore_error = None;
    // SAFETY: `IsIconic` acepta cualquier HWND (con uno inválido devuelve 0).
    if unsafe { IsIconic(hwnd) } != 0 {
        // Sin esperar a la otra ventana: quien llama (el demonio) tiene el candado de
        // `WindowLauncher::open` y con `ShowWindow` una ventana colgada lo bloquearía (#100, #127).
        // SAFETY: la ventana ya está validada; `SW_RESTORE` no tiene más precondiciones.
        if unsafe { ShowWindowAsync(hwnd, SW_RESTORE) } == 0 {
            restore_error = Some(last_error("ShowWindowAsync"));
        } else if !poll_until(RESTORE_WAIT, RESTORE_POLL, || {
            // SAFETY: `IsIconic` acepta cualquier HWND.
            unsafe { IsIconic(hwnd) == 0 }
        }) {
            // Solo se lee un indicador de la ventana, así que esta espera no depende de su hilo. Sin
            // restaurar, `fit_to_work_area_with` no la toca (#122).
            tracing::warn!("la ventana siguió minimizada tras pedir su restauración; no se ajusta");
        }
    }
    // Mínimo (0, 0): quien llama es otro proceso y el suyo lo impone la propia ventana.
    // shortcut: el demonio no declara su DPI y con escala trabaja en coordenadas virtualizadas
    // (±1 px); si se ve, declararlo en su manifiesto.
    let fitted = fit_to_work_area_with(raw, (0, 0), SWP_ASYNCWINDOWPOS);
    let problem = restore_error.or(fitted.err());
    // SAFETY: la ventana ya está validada; `SetForegroundWindow` no tiene más precondiciones.
    if unsafe { SetForegroundWindow(hwnd) } == 0 {
        return Err(io::Error::other(match problem {
            None => "no se pudo poner la ventana en primer plano".to_owned(),
            Some(e) => format!(
                "no se pudo poner la ventana en primer plano, ni restaurarla o ajustarla ({e})"
            ),
        }));
    }
    problem.map_or(Ok(()), Err)
}

/// Cede al proceso `pid` (el demonio) el permiso de poner una ventana en primer plano
/// (`AllowSetForegroundWindow`). Solo ese PID, nunca `ASFW_ANY`. 0 => `Err` con el código del sistema.
pub fn allow_set_foreground(pid: u32) -> io::Result<()> {
    // SAFETY: `AllowSetForegroundWindow` solo recibe un PID y no toca memoria.
    if unsafe { AllowSetForegroundWindow(pid) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Declara el proceso consciente del DPI del sistema: sin ello Windows le escala las coordenadas y no
/// coinciden con las que usa la isla. Lo usa su prueba real.
// shortcut: DPI del sistema, no por monitor; si cambia la escala sin cerrar sesión, pasar a `Win32_UI_HiDpi`
pub fn set_process_dpi_aware() -> io::Result<()> {
    // SAFETY: `SetProcessDPIAware` no tiene precondiciones.
    if unsafe { SetProcessDPIAware() } == 0 {
        return Err(io::Error::other("SetProcessDPIAware falló"));
    }
    Ok(())
}

/// Los estilos extendidos (`GWL_EXSTYLE`) de la ventana, para comprobarlos (W-10a). Un HWND inválido,
/// o una lectura que falla, da `Err`.
pub fn window_ex_style(hwnd: NonZeroIsize) -> io::Result<u32> {
    let hwnd = ensure_window(hwnd)?;
    // `GetWindowLongPtrW` puede devolver 0 por un estilo nulo o por un fallo; se limpia el error antes
    // para distinguirlos (documentación de Microsoft).
    // SAFETY: `SetLastError` no tiene precondiciones.
    unsafe { SetLastError(0) };
    // SAFETY: la ventana ya está validada y `GWL_EXSTYLE` no tiene más precondiciones.
    let current = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) };
    if current == 0 {
        // SAFETY: `GetLastError` no tiene precondiciones.
        let code = unsafe { GetLastError() };
        if code != 0 {
            return Err(io::Error::from_raw_os_error(code as i32));
        }
    }
    Ok((current as u64 & 0xFFFF_FFFF) as u32)
}

/// Estilos de la isla (W-10a, ADR-64): siempre encima y fuera de Alt+Tab y de la barra de tareas
/// (`WS_EX_TOPMOST | WS_EX_TOOLWINDOW`), y la coloca en la capa de las ventanas superiores
/// (`HWND_TOPMOST`) sin activarla. Quita `WS_EX_APPWINDOW`, que winit pone a las ventanas sin dueño y
/// las fuerza a la barra de tareas. Con `activatable` en falso añade `WS_EX_NOACTIVATE` (la isla no
/// roba el foco); con `true` lo quita, para poder activarla (W-10a C3, RF-05). Un HWND inválido da `Err`.
pub fn apply_island_styles(hwnd: NonZeroIsize, activatable: bool) -> io::Result<()> {
    let current = window_ex_style(hwnd)?;
    let hwnd = ensure_window(hwnd)?;
    // `WS_EX_TOPMOST` solo se pone con `SetWindowPos` (documentación de «Extended Window Styles»).
    let wanted = (island_ex_style(current, activatable) & !WS_EX_TOPMOST) as isize;
    // SAFETY: `SetLastError` no tiene precondiciones.
    unsafe { SetLastError(0) };
    // SAFETY: la ventana ya está validada y `GWL_EXSTYLE` admite el nuevo valor.
    let previous = unsafe { SetWindowLongPtrW(hwnd, GWL_EXSTYLE, wanted) };
    if previous == 0 {
        // SAFETY: `GetLastError` no tiene precondiciones.
        let code = unsafe { GetLastError() };
        if code != 0 {
            return Err(io::Error::from_raw_os_error(code as i32));
        }
    }
    // `SWP_FRAMECHANGED`: los estilos están en caché hasta el siguiente `SetWindowPos`.
    set_window_pos(
        hwnd,
        HWND_TOPMOST,
        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        (0, 0),
        (0, 0),
    )
}

/// El área de trabajo del monitor principal (la pantalla sin la barra de tareas), en píxeles físicos:
/// `(left, top, right, bottom)`, como [`window_rect`]. Es de `dayana-win32` y no de `dayana-common`
/// porque ese crate depende de este.
pub fn primary_work_area() -> io::Result<(i32, i32, i32, i32)> {
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: `rect` es un `RECT` válido y exclusivo durante la llamada; `SPI_GETWORKAREA` lo rellena.
    let ok = unsafe { SystemParametersInfoW(SPI_GETWORKAREA, 0, (&raw mut rect).cast(), 0) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((rect.left, rect.top, rect.right, rect.bottom))
}

/// El rect que debe tener la ventana `window` para caber en el área de trabajo `work` (#122), ambos
/// como `(left, top, right, bottom)`. Solo encoge lo que no cabe, sin bajar de `min` (ancho y alto
/// exteriores), y la mueve lo justo. Si ni el mínimo cabe, se pega arriba o a la izquierda para que
/// el título quede a la vista. Si ya cabe, devuelve `window`.
pub fn fit_rect(
    work: (i32, i32, i32, i32),
    window: (i32, i32, i32, i32),
    min: (i32, i32),
) -> (i32, i32, i32, i32) {
    // Un área vacía o invertida no se puede respetar (con min = 0 daría tamaño 0): la ventana se deja tal cual (#127).
    if is_empty_area(work) {
        return window;
    }
    let axis = |low: i32, high: i32, start: i32, end: i32, min: i32| {
        let len = (end - start).min((high - low).max(min));
        let start = start.min(high - len).max(low);
        (start, start + len)
    };
    let (left, right) = axis(work.0, work.2, window.0, window.2, min.0);
    let (top, bottom) = axis(work.1, work.3, window.1, window.3, min.1);
    (left, top, right, bottom)
}

/// ¿Un área de trabajo vacía o invertida? No se puede respetar.
fn is_empty_area(work: (i32, i32, i32, i32)) -> bool {
    work.2 <= work.0 || work.3 <= work.1
}

/// El área de trabajo (`rcWork`) del monitor donde está la ventana, o del más cercano si está fuera
/// de todos. Un HWND inválido da `Err`.
pub fn window_work_area(hwnd: NonZeroIsize) -> io::Result<(i32, i32, i32, i32)> {
    let hwnd = ensure_window(hwnd)?;
    // SAFETY: la ventana ya está validada; con `DEFAULTTONEAREST` siempre hay monitor.
    let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    // SAFETY: `MONITORINFO` son solo enteros y rectángulos: todo a cero es un valor válido.
    let mut info: MONITORINFO = unsafe { std::mem::zeroed() };
    info.cbSize = size_of::<MONITORINFO>() as u32;
    // SAFETY: `info` es válida, exclusiva y lleva su tamaño en `cbSize`.
    if unsafe { GetMonitorInfoW(monitor, &mut info) } == 0 {
        return Err(io::Error::other("GetMonitorInfoW falló"));
    }
    let work = info.rcWork;
    Ok((work.left, work.top, work.right, work.bottom))
}

/// Si la ventana no cabe en el área de trabajo de su monitor, la encoge y la recoloca ([`fit_rect`])
/// sin cambiar su orden ni el foco. Maximizada o minimizada no se toca: su sitio lo lleva Windows.
// shortcut: una ventana acoplada (Aero Snap) sobresale por sus bordes invisibles y se ajusta esos
// píxeles; si molesta, comparar con `DWMWA_EXTENDED_FRAME_BOUNDS`.
pub fn fit_to_work_area(hwnd: NonZeroIsize, min: (i32, i32)) -> io::Result<()> {
    fit_to_work_area_with(hwnd, min, 0)
}

/// [`fit_to_work_area`] con banderas de `SetWindowPos` de más: el demonio pasa `SWP_ASYNCWINDOWPOS` para no
/// esperar a la ventana de otro proceso (con ella, un fallo del otro hilo ya no vuelve como `Err`).
fn fit_to_work_area_with(
    hwnd: NonZeroIsize,
    min: (i32, i32),
    extra: SET_WINDOW_POS_FLAGS,
) -> io::Result<()> {
    let window = window_rect(hwnd)?;
    let raw = ensure_window(hwnd)?;
    // SAFETY: `IsZoomed` acepta cualquier HWND.
    let zoomed = unsafe { IsZoomed(raw) } != 0;
    // SAFETY: `IsIconic` acepta cualquier HWND.
    if zoomed || unsafe { IsIconic(raw) } != 0 {
        return Ok(());
    }
    let work = window_work_area(hwnd)?;
    if is_empty_area(work) {
        tracing::warn!(
            ?work,
            "el área de trabajo está vacía: la ventana no se ajusta"
        );
        return Ok(());
    }
    let new = fit_rect(work, window, min);
    if new == window {
        return Ok(());
    }
    set_window_pos(
        raw,
        ptr::null_mut(),
        SWP_NOZORDER | SWP_NOACTIVATE | extra,
        (new.0, new.1),
        (new.2 - new.0, new.3 - new.1),
    )
}

/// `true` si el sistema tiene las animaciones de la interfaz activadas
/// (`SPI_GETCLIENTAREAANIMATION`): con ellas el personaje de la isla se anima (F4.2).
pub fn animations_enabled() -> io::Result<bool> {
    // El parámetro de salida de esta consulta es un `BOOL` (un `i32`, no un `bool` de Rust).
    let mut enabled: i32 = 0;
    // SAFETY: `enabled` es un `i32` válido y exclusivo durante la llamada; con
    // `SPI_GETCLIENTAREAANIMATION` el sistema lo escribe y no lee punteros de entrada.
    let ok = unsafe {
        SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&raw mut enabled).cast(), 0)
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(enabled != 0)
}

/// Cierra el menú nativo (contextual o desplegable) abierto en este hilo, si lo hay (`EndMenu`, #113).
/// Sin menú abierto no hace nada. El resultado no dice nada útil: si no había menú, falla sin error.
pub fn end_menu() {
    // SAFETY: `EndMenu` no recibe punteros ni tiene precondiciones.
    unsafe { EndMenu() };
}

/// Mueve la esquina superior izquierda de la ventana a `(x, y)` (pantalla) sin cambiar su tamaño, su
/// orden ni el foco (`SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE`). Un HWND inválido da `Err`.
pub fn move_window(hwnd: NonZeroIsize, x: i32, y: i32) -> io::Result<()> {
    let hwnd = ensure_window(hwnd)?;
    set_window_pos(
        hwnd,
        ptr::null_mut(),
        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        (x, y),
        (0, 0),
    )
}

/// `SetWindowPos` con el origen y el tamaño dados (con `SWP_NOMOVE` o `SWP_NOSIZE` se ignoran).
fn set_window_pos(
    hwnd: HWND,
    insert_after: HWND,
    flags: SET_WINDOW_POS_FLAGS,
    (x, y): (i32, i32),
    (width, height): (i32, i32),
) -> io::Result<()> {
    // SAFETY: `hwnd` ya está validado e `insert_after` es nulo o `HWND_TOPMOST`; no recibe punteros a memoria.
    let ok = unsafe { SetWindowPos(hwnd, insert_after, x, y, width, height, flags) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje
mod tests {
    use super::*;

    // Un HWND inventado: las dos funciones fallan sin pánico.
    const FAKE: NonZeroIsize = NonZeroIsize::new(0x7777_7770).unwrap();

    /// Sin ningún menú abierto, `EndMenu` no tumba nada.
    #[test]
    fn end_menu_without_an_open_menu_is_harmless() {
        end_menu();
    }

    #[test]
    fn set_backdrop_with_invalid_hwnd_is_err() {
        assert!(set_backdrop(FAKE, true).is_err());
        assert!(set_backdrop(FAKE, false).is_err());
    }

    #[test]
    fn queries_with_invalid_hwnd_are_false() {
        assert!(!is_shown(FAKE));
        assert!(!is_foreground(FAKE));
    }

    #[test]
    fn window_rect_with_invalid_hwnd_is_err() {
        assert!(window_rect(FAKE).is_err());
    }

    #[test]
    fn bring_to_front_with_invalid_hwnd_is_err() {
        assert!(bring_to_front(FAKE).is_err());
    }

    #[test]
    fn allow_set_foreground_accepts_the_own_process() {
        // El propio proceso siempre existe; en Windows real el permiso puede negarse (acceso denegado, 5).
        let pid = std::process::id();
        match allow_set_foreground(pid) {
            Ok(()) => {}
            Err(e) if e.raw_os_error() == Some(5) => {}
            Err(e) => panic!("allow_set_foreground falló: {e}"),
        }
    }

    #[test]
    fn hresult_with_a_win32_facility_gives_the_win32_code() {
        // 0x80070057 = HRESULT_FROM_WIN32(ERROR_INVALID_PARAMETER).
        let e = hresult_error(0x8007_0057_u32 as i32);
        assert_eq!(e.raw_os_error(), Some(0x57));
    }

    #[test]
    fn any_other_hresult_is_text_with_the_whole_value() {
        let e = hresult_error(0x8898_0001_u32 as i32);
        assert_eq!(e.raw_os_error(), None);
        assert!(e.to_string().contains("0x88980001"), "{e}");
    }

    // ---- W-10a C3: el cálculo de bits de la isla (puro, corre en Wine) ----

    /// Sin activación la isla lleva `TOPMOST | TOOLWINDOW | NOACTIVATE` y nunca `APPWINDOW`, y respeta
    /// los estilos que ya tuviera (W-10a C3, ADR-64).
    #[test]
    fn island_ex_style_pins_the_fixed_bits_and_no_appwindow() {
        for activatable in [false, true] {
            let got = island_ex_style(0, activatable);
            assert_eq!(got & ISLAND_BITS, ISLAND_BITS, "{activatable}");
            assert_eq!(got & WS_EX_APPWINDOW, 0, "{activatable}");
        }
        assert_ne!(island_ex_style(0, false) & WS_EX_NOACTIVATE, 0);
        assert_eq!(island_ex_style(0, true) & WS_EX_NOACTIVATE, 0);
    }

    /// `NOACTIVATE` se pone con la isla no activable y se quita con la activable; el resto de bits no
    /// cambia entre ambos (W-10a C3, RF-05).
    #[test]
    fn island_ex_style_toggles_only_noactivate() {
        let other = 0x0010_0000; // WS_EX_CONTEXTHELP: ajeno a la isla y no lo quita
        for current in [0, other, WS_EX_APPWINDOW, WS_EX_NOACTIVATE | other] {
            let off = island_ex_style(current, true);
            let on = island_ex_style(current, false);
            assert_eq!(off & WS_EX_NOACTIVATE, 0, "{current:#x}");
            assert_ne!(on & WS_EX_NOACTIVATE, 0, "{current:#x}");
            assert_eq!(
                off & !WS_EX_NOACTIVATE,
                on & !WS_EX_NOACTIVATE,
                "solo cambia NOACTIVATE: {current:#x}"
            );
            assert_eq!(
                off & other,
                current & other,
                "conserva los ajenos: {current:#x}"
            );
        }
    }

    // ---- #122: la ventana cabe en el área de trabajo (puro, corre en Wine) ----

    /// El fallo del PC: 1366×768 con la barra abajo. Cabe de tamaño, así que solo sube.
    #[test]
    fn fit_rect_lifts_the_window_that_hangs_below_the_taskbar() {
        assert_eq!(
            fit_rect((0, 0, 1366, 736), (130, 130, 586, 809), (336, 399)),
            (130, 57, 586, 736)
        );
    }

    #[test]
    fn fit_rect_leaves_a_window_that_already_fits() {
        let work = (0, 0, 1366, 736);
        for window in [(130, 30, 586, 709), (0, 0, 1366, 736), (910, 57, 1366, 736)] {
            assert_eq!(fit_rect(work, window, (336, 399)), window);
        }
    }

    /// Barra arriba o a la izquierda, y un monitor a la izquierda del principal.
    #[test]
    fn fit_rect_respects_a_displaced_work_area() {
        let min = (336, 399);
        assert_eq!(
            fit_rect((0, 40, 1366, 768), (130, 0, 586, 679), min),
            (130, 40, 586, 719)
        );
        assert_eq!(
            fit_rect((62, 0, 1366, 768), (-8, 10, 448, 689), min),
            (62, 10, 518, 689)
        );
        assert_eq!(
            fit_rect((-1920, 0, 0, 1040), (-100, 500, 356, 1179), min),
            (-456, 361, 0, 1040)
        );
    }

    #[test]
    fn fit_rect_shrinks_a_window_larger_than_the_area() {
        assert_eq!(
            fit_rect((0, 0, 1366, 736), (-20, 100, 1580, 1000), (336, 399)),
            (0, 0, 1366, 736)
        );
    }

    /// 440×640 lógicos con su marco en 1366×768: al 125 % (área de 708) y al 150 % (área de 696).
    #[test]
    fn fit_rect_shrinks_the_scaled_window() {
        assert_eq!(
            fit_rect((0, 0, 1366, 708), (130, 130, 698, 978), (418, 498)),
            (130, 0, 698, 708)
        );
        assert_eq!(
            fit_rect((0, 0, 1366, 696), (130, 130, 812, 1148), (502, 598)),
            (130, 0, 812, 696)
        );
    }

    /// Al 200 % el mínimo no cabe: no se baja de él y el título queda a la vista.
    #[test]
    fn fit_rect_keeps_the_minimum_and_pins_the_title_when_it_cannot_fit() {
        assert_eq!(
            fit_rect((0, 0, 1366, 672), (130, 130, 1042, 1486), (672, 797)),
            (130, 0, 1042, 797)
        );
    }

    /// Un área vacía o invertida (monitor desconectado a medias, `rcWork` a cero) no se puede respetar:
    /// la ventana queda tal cual en vez de salir con tamaño 0 (#127).
    #[test]
    fn fit_rect_leaves_the_window_when_the_area_is_empty_or_inverted() {
        let window = (130, 130, 586, 809);
        for work in [
            (0, 0, 0, 0),
            (100, 100, 100, 700),
            (0, 50, 800, 50),
            (500, 500, 400, 400),
        ] {
            assert_eq!(fit_rect(work, window, (0, 0)), window, "{work:?}");
            assert_eq!(fit_rect(work, window, (336, 399)), window, "{work:?}");
        }
    }

    /// El camino del demonio (`bring_to_front`) no espera a otro proceso mientras tiene el candado de
    /// `WindowLauncher::open` (#100, #127): restaura con `ShowWindowAsync` y recoloca con
    /// `SWP_ASYNCWINDOWPOS`. Texto sobre el código de producción; `move_window` de la isla sigue síncrono.
    #[test]
    fn bring_to_front_never_waits_for_the_other_process() {
        let source = include_str!("window_style.rs");
        let production = source
            .split(concat!("#[cfg", "(test)]"))
            .next()
            .expect("split da al menos un trozo");
        let body = |from: &str, to: &str| {
            let start = production
                .find(from)
                .unwrap_or_else(|| panic!("falta `{from}`"));
            let end = production[start..]
                .find(to)
                .unwrap_or_else(|| panic!("falta `{to}`"))
                + start;
            &production[start..end]
        };
        let bring = body(
            concat!("pub fn bring_to_", "front("),
            concat!("pub fn allow_set_", "foreground("),
        );
        assert!(
            bring.contains(concat!("ShowWindow", "Async(")),
            "restaurar sin esperar"
        );
        assert!(
            !bring.contains(concat!("ShowWindow", "(hwnd")),
            "ni rastro del ShowWindow síncrono"
        );
        assert!(
            bring.contains(concat!("SWP_ASYNC", "WINDOWPOS")),
            "recolocar sin esperar"
        );
        let mv = body(
            concat!("pub fn move_", "window("),
            concat!("fn set_window_", "pos("),
        );
        assert!(
            !mv.contains(concat!("SWP_ASYNC", "WINDOWPOS")),
            "la isla conserva el síncrono y su error"
        );
    }

    /// PC: una ventana mayor que el área y fuera de ella queda exactamente en `rcWork` (#122).
    #[test]
    #[ignore = "necesita ventana: Windows real (G3 en el PC con --include-ignored); Wine sin pantalla no puede crearlas"]
    fn fit_to_work_area_shrinks_a_real_window() {
        let window = TestWindow::new();
        set_window_pos(
            window.0.get() as HWND,
            ptr::null_mut(),
            SWP_NOZORDER | SWP_NOACTIVATE,
            (100, 100),
            (5000, 3000),
        )
        .expect("agrandar");
        fit_to_work_area(window.0, (0, 0)).expect("ajustar");
        assert_eq!(
            window_rect(window.0).expect("rect"),
            window_work_area(window.0).expect("área")
        );
    }

    #[test]
    fn fit_to_work_area_with_invalid_hwnd_is_err() {
        assert!(fit_to_work_area(FAKE, (0, 0)).is_err());
    }

    #[test]
    fn client_to_screen_with_invalid_hwnd_is_err() {
        assert!(client_to_screen(FAKE, 10, 20).is_err());
    }

    // ---- W-10a B1: la isla. Wine sin pantalla no crea ventanas: las pruebas con `TestWindow` son `#[ignore]`
    // y van en el PC con `--include-ignored`; en Wine corren las de HWND inválido y la del área de trabajo. ----

    use std::ptr;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, SW_HIDE,
        SW_MINIMIZE, SW_SHOWNOACTIVATE, ShowWindow, WS_POPUP,
    };

    /// Una ventana `STATIC` invisible de 200×40 en (10, 20); se destruye al soltarla.
    struct TestWindow(NonZeroIsize);

    impl TestWindow {
        fn new() -> Self {
            let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
            // SAFETY: `class` es una cadena ancha terminada en NUL que vive durante la llamada; el resto de
            // punteros son nulos (sin padre, menú, instancia ni datos), que `CreateWindowExW` admite.
            let hwnd = unsafe {
                CreateWindowExW(
                    0,
                    class.as_ptr(),
                    ptr::null(),
                    WS_POPUP,
                    10,
                    20,
                    200,
                    40,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null(),
                )
            };
            Self(NonZeroIsize::new(hwnd as isize).expect("CreateWindowExW dio un HWND nulo"))
        }

        fn ex_style(&self) -> u32 {
            // SAFETY: la ventana es nuestra y sigue viva.
            unsafe { GetWindowLongPtrW(self.0.get() as HWND, GWL_EXSTYLE) as u32 }
        }

        fn add_ex_style(&self, bits: u32) {
            let wanted = (self.ex_style() | bits) as isize;
            // SAFETY: la ventana es nuestra y sigue viva.
            unsafe { SetWindowLongPtrW(self.0.get() as HWND, GWL_EXSTYLE, wanted) };
        }

        fn show_without_activating(&self) {
            // SAFETY: la ventana es nuestra y sigue viva.
            unsafe { ShowWindow(self.0.get() as HWND, SW_SHOWNOACTIVATE) };
        }

        fn hide(&self) {
            // SAFETY: la ventana es nuestra y sigue viva.
            unsafe { ShowWindow(self.0.get() as HWND, SW_HIDE) };
        }

        fn minimize(&self) {
            // SAFETY: la ventana es nuestra y sigue viva.
            unsafe { ShowWindow(self.0.get() as HWND, SW_MINIMIZE) };
        }
    }

    impl Drop for TestWindow {
        fn drop(&mut self) {
            // SAFETY: la ventana es nuestra, se crea y se destruye en el mismo hilo.
            unsafe { DestroyWindow(self.0.get() as HWND) };
        }
    }

    #[test]
    #[ignore = "necesita ventana: Windows real (G3 en el PC con --include-ignored); Wine sin pantalla no puede crearlas"]
    fn apply_island_styles_sets_topmost_noactivate_and_toolwindow() {
        let window = TestWindow::new();
        assert_eq!(
            window.ex_style() & (ISLAND_BITS | WS_EX_NOACTIVATE),
            0,
            "la ventana de prueba parte sin ellos"
        );
        apply_island_styles(window.0, false).expect("estilos de la isla");
        assert_eq!(window.ex_style() & ISLAND_BITS, ISLAND_BITS);
        assert_ne!(window.ex_style() & WS_EX_NOACTIVATE, 0);
    }

    /// PC: con una tarjeta de aprobación la isla se puede activar; después vuelve a no activarse
    /// (W-10a C3, RF-05).
    #[test]
    #[ignore = "PC: abre y cierra una ventana de prueba y mira sus estilos extendidos"]
    fn apply_island_styles_toggles_noactivate() {
        let window = TestWindow::new();
        apply_island_styles(window.0, true).expect("activatable");
        assert_eq!(window.ex_style() & WS_EX_NOACTIVATE, 0, "se puede activar");
        assert_eq!(window.ex_style() & ISLAND_BITS, ISLAND_BITS);
        // Reponerlo (sin tarjeta): vuelve a no activarse.
        apply_island_styles(window.0, false).expect("no activatable");
        assert_ne!(window.ex_style() & WS_EX_NOACTIVATE, 0);
        assert_eq!(window.ex_style() & ISLAND_BITS, ISLAND_BITS);
    }

    #[test]
    #[ignore = "necesita ventana: Windows real (G3 en el PC con --include-ignored); Wine sin pantalla no puede crearlas"]
    fn apply_island_styles_keeps_the_other_styles_and_can_repeat() {
        let window = TestWindow::new();
        let alone = ISLAND_BITS | WS_EX_NOACTIVATE;
        let others = window.ex_style() & !alone;
        apply_island_styles(window.0, false).expect("1.ª vez");
        let once = window.ex_style();
        assert_eq!(once & !alone, others, "no toca los demás estilos");
        apply_island_styles(window.0, false).expect("2.ª vez");
        assert_eq!(window.ex_style(), once, "repetirlo no cambia nada");
        assert_eq!(once & alone, alone);
    }

    #[test]
    #[ignore = "necesita ventana: Windows real (G3 en el PC con --include-ignored); Wine sin pantalla no puede crearlas"]
    fn apply_island_styles_removes_appwindow() {
        let window = TestWindow::new();
        window.add_ex_style(WS_EX_APPWINDOW);
        assert_ne!(window.ex_style() & WS_EX_APPWINDOW, 0, "preparación");
        apply_island_styles(window.0, false).expect("estilos de la isla");
        assert_eq!(window.ex_style() & WS_EX_APPWINDOW, 0);
        assert_eq!(window.ex_style() & ISLAND_BITS, ISLAND_BITS);
    }

    #[test]
    fn apply_island_styles_with_invalid_hwnd_is_err() {
        assert!(apply_island_styles(FAKE, false).is_err());
        assert!(apply_island_styles(FAKE, true).is_err());
    }

    #[test]
    fn animations_enabled_is_ok() {
        // Wine responde a esta consulta: se llama 3 veces y las 3 deben dar `Ok`.
        for i in 0..3 {
            animations_enabled().unwrap_or_else(|e| panic!("animaciones ({i}): {e}"));
        }
    }

    #[test]
    fn primary_work_area_has_a_positive_size() {
        let (left, top, right, bottom) = primary_work_area().expect("área de trabajo");
        assert!(
            right > left && bottom > top,
            "{left},{top},{right},{bottom}"
        );
    }

    #[test]
    #[ignore = "necesita ventana: Windows real (G3 en el PC con --include-ignored); Wine sin pantalla no puede crearlas"]
    fn move_window_puts_the_origin_where_asked_and_keeps_the_size() {
        let window = TestWindow::new();
        let (l, t, r, b) = window_rect(window.0).expect("rect inicial");
        move_window(window.0, 300, 400).expect("mover");
        let (l2, t2, r2, b2) = window_rect(window.0).expect("rect final");
        assert_eq!((l2, t2), (300, 400));
        assert_eq!((r2 - l2, b2 - t2), (r - l, b - t), "no cambia el tamaño");
        // Coordenadas negativas (un monitor a la izquierda del principal) también valen.
        move_window(window.0, -50, -60).expect("mover a negativas");
        let (l3, t3, _, _) = window_rect(window.0).expect("rect negativo");
        assert_eq!((l3, t3), (-50, -60));
    }

    #[test]
    fn move_window_with_invalid_hwnd_is_err() {
        assert!(move_window(FAKE, 1, 2).is_err());
    }

    /// PC: la isla nunca roba el foco al mostrarse (RF-06.2, ADR-64). Mostrar, ocultar y mostrar 5 veces
    /// con los estilos de la isla: la ventana en primer plano es la misma antes y después de cada paso.
    #[test]
    #[ignore = "PC: abre y cierra una ventana de prueba y mira el primer plano real"]
    fn showing_the_island_never_takes_the_foreground() {
        // SAFETY: `GetForegroundWindow` no tiene precondiciones.
        let foreground = || unsafe { GetForegroundWindow() } as isize;
        let window = TestWindow::new();
        apply_island_styles(window.0, false).expect("estilos de la isla");
        assert_eq!(window.ex_style() & ISLAND_BITS, ISLAND_BITS);
        let before = foreground();
        for round in 0..5 {
            window.show_without_activating();
            assert!(is_shown(window.0), "ronda {round}: la isla debía verse");
            assert!(
                !is_foreground(window.0),
                "ronda {round}: la isla tomó el foco"
            );
            assert_eq!(
                foreground(),
                before,
                "ronda {round}: cambió el primer plano al mostrar"
            );
            window.hide();
            assert_eq!(
                foreground(),
                before,
                "ronda {round}: cambió el primer plano al ocultar"
            );
        }
    }

    /// El sondeo devuelve `true` en cuanto la condición se cumple y `false` si vence el plazo.
    #[test]
    fn poll_until_stops_when_done_and_gives_up_at_the_deadline() {
        let step = Duration::from_millis(1);
        let mut calls = 0;
        assert!(poll_until(Duration::from_secs(5), step, || {
            calls += 1;
            calls == 3
        }));
        assert_eq!(calls, 3);
        assert!(!poll_until(Duration::from_millis(20), step, || false));
        assert!(
            poll_until(Duration::ZERO, step, || true),
            "una vez se mira siempre"
        );
    }

    /// Reparte los mensajes del hilo de la ventana de prueba.
    fn pump() {
        // SAFETY: `MSG` son enteros y punteros: a cero es un valor válido.
        let mut msg: MSG = unsafe { std::mem::zeroed() };
        // SAFETY: `msg` es válido y exclusivo; ventana nula = los mensajes de todo el hilo.
        while unsafe { PeekMessageW(&mut msg, ptr::null_mut(), 0, 0, PM_REMOVE) } != 0 {
            // SAFETY: `msg` lo acaba de rellenar `PeekMessageW`.
            unsafe { DispatchMessageW(&msg) };
        }
    }

    /// Llama a `bring_to_front` desde otro hilo, como el demonio (otro proceso), mientras este reparte
    /// los mensajes de la ventana; así la restauración y el ajuste asíncronos llegan. `Err` del primer
    /// plano (sin código del sistema) se ignora: lo puede negar Windows, y restaurar no.
    fn bring_from_another_thread(window: &TestWindow) {
        let hwnd = window.0;
        let caller = std::thread::spawn(move || bring_to_front(hwnd));
        while !caller.is_finished() {
            pump();
            sleep(Duration::from_millis(5));
        }
        match caller.join().expect("el hilo de bring_to_front") {
            Ok(()) => {}
            Err(e) if e.raw_os_error().is_none() => {}
            Err(e) => panic!("bring_to_front falló: {e}"),
        }
    }

    /// PC: una ventana minimizada vuelve a no estar minimizada tras `bring_to_front` (RF-06.2).
    #[test]
    #[ignore = "PC real: abre y minimiza una ventana de prueba y comprueba que se restaura (sin micro, cámara ni altavoz)"]
    fn bring_to_front_restores_a_minimized_window() {
        let window = TestWindow::new();
        window.show_without_activating();
        window.minimize();
        // SAFETY: la ventana es nuestra y sigue viva.
        let minimized = unsafe { IsIconic(window.0.get() as HWND) } != 0;
        assert!(minimized, "quedó minimizada");
        bring_from_another_thread(&window);
        let restored = poll_until(Duration::from_secs(2), Duration::from_millis(10), || {
            pump();
            // SAFETY: la ventana es nuestra y sigue viva.
            unsafe { IsIconic(window.0.get() as HWND) == 0 }
        });
        assert!(restored, "seguía minimizada tras traerla al frente");
    }

    /// PC (#122, ALTO de D3-T4): minimizada y colgando bajo el área de trabajo, tras `bring_to_front` queda
    /// entera dentro, con el ajuste asíncrono sondeado.
    #[test]
    #[ignore = "PC real: abre, desplaza y minimiza una ventana de prueba y comprueba que vuelve dentro del área (sin micro, cámara ni altavoz)"]
    fn bring_to_front_fits_a_minimized_window_that_hangs_outside() {
        let window = TestWindow::new();
        window.show_without_activating();
        let work = window_work_area(window.0).expect("área");
        let hwnd = window.0.get() as HWND;
        set_window_pos(
            hwnd,
            ptr::null_mut(),
            SWP_NOZORDER | SWP_NOACTIVATE,
            (work.0 + 50, work.3 - 20),
            (300, 200),
        )
        .expect("sacar la ventana por abajo");
        window.minimize();
        bring_from_another_thread(&window);
        let inside = |r: (i32, i32, i32, i32)| {
            r.0 >= work.0 && r.1 >= work.1 && r.2 <= work.2 && r.3 <= work.3
        };
        let fitted = poll_until(Duration::from_secs(2), Duration::from_millis(10), || {
            pump();
            window_rect(window.0).is_ok_and(inside)
        });
        assert!(
            fitted,
            "la ventana sigue fuera del área: {:?} no cabe en {work:?}",
            window_rect(window.0)
        );
    }
}
