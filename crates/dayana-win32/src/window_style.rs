//! Aspecto de la ventana por DWM (W-06b, ADR-63): barra de título oscura y fondo Mica, más la
//! conversión de coordenadas de cliente a pantalla. Sin Mica (Windows 10, fallo de DWM) el llamador
//! deja el color sólido.

use std::io;
use std::num::NonZeroIsize;

use windows_sys::Win32::Foundation::{HWND, POINT};
use windows_sys::Win32::Graphics::Dwm::{
    DWMSBT_MAINWINDOW, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DwmSetWindowAttribute,
};
use windows_sys::Win32::Graphics::Gdi::ClientToScreen;
use windows_sys::Win32::UI::WindowsAndMessaging::IsWindow;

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
        return Err(io::Error::from_raw_os_error(hr));
    }
    Ok(())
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
    fn client_to_screen_with_invalid_hwnd_is_err() {
        assert!(client_to_screen(FAKE, 10, 20).is_err());
    }
}
