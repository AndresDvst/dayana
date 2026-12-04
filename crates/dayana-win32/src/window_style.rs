//! Aspecto de la ventana por DWM (W-06b, ADR-63): barra de título oscura y fondo Mica, más la
//! conversión de coordenadas de cliente a pantalla. Sin Mica (Windows 10, fallo de DWM) el llamador
//! deja el color sólido.

use std::io;
use std::num::NonZeroIsize;

use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
use windows_sys::Win32::Graphics::Dwm::{
    DWMSBT_MAINWINDOW, DWMWA_CLOAKED, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DwmGetWindowAttribute, DwmSetWindowAttribute,
};
use windows_sys::Win32::Graphics::Gdi::{ClientToScreen, MONITOR_DEFAULTTONULL, MonitorFromWindow};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowRect, IsIconic, IsWindow, IsWindowVisible,
};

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

/// ¿Es la ventana en primer plano? Un HWND inválido da `false`.
pub fn is_foreground(hwnd: NonZeroIsize) -> bool {
    // SAFETY: `GetForegroundWindow` no tiene precondiciones.
    let foreground = unsafe { GetForegroundWindow() };
    foreground as isize == hwnd.get()
}

#[cfg(test)]
mod tests {
    use super::*;

    // Un HWND inventado: las dos funciones fallan sin pánico.
    const FAKE: NonZeroIsize = NonZeroIsize::new(0x7777_7770).unwrap();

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

    #[test]
    fn client_to_screen_with_invalid_hwnd_is_err() {
        assert!(client_to_screen(FAKE, 10, 20).is_err());
    }
}
