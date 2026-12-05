//! Cómo quiere Windows que se vean las ventanas (W-11b #47, RF-06.9, RF-06.4, ADR-74): el color de
//! acento del sistema (`UISettings`) y el contraste alto (`SPI_GETHIGHCONTRAST`) con sus colores.
//! Los cambios en vivo llegan por [`crate::work_area::watch`] (`WM_SETTINGCHANGE`).

use std::io;
use std::ptr;

use windows::UI::ViewManagement::{UIColorType, UISettings};
use windows_sys::Win32::Graphics::Gdi::{COLOR_WINDOW, COLOR_WINDOWTEXT, GetSysColor};
use windows_sys::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows_sys::Win32::UI::WindowsAndMessaging::{SPI_GETHIGHCONTRAST, SystemParametersInfoW};

use crate::com::{ComGuard, com_err};
use crate::last_error;

/// Un color como (rojo, verde, azul).
pub type Rgb8 = (u8, u8, u8);

/// El color de acento que el usuario eligió en Windows. Se lee en un hilo propio: quien llama es el hilo
/// de la interfaz, que winit pone en STA (`OleInitialize`, y entra en pánico si ya está en el MTA).
pub fn accent_color() -> io::Result<Rgb8> {
    std::thread::Builder::new()
        .name("dayana-accent".to_owned())
        .spawn(read_accent)?
        .join()
        .map_err(|_panic| io::Error::other("el hilo que leía el acento entró en pánico"))?
}

fn read_accent() -> io::Result<Rgb8> {
    // El guardián antes que los objetos: se sueltan al revés. El MTA queda vivo todo el proceso (`com`).
    let _com = ComGuard::init()?;
    let settings = UISettings::new().map_err(|e| com_err("UISettings", e))?;
    let color = settings
        .GetColorValue(UIColorType::Accent)
        .map_err(|e| com_err("UISettings::GetColorValue", e))?;
    Ok((color.R, color.G, color.B))
}

/// `true` si Windows tiene puesto un tema de contraste.
pub fn high_contrast() -> io::Result<bool> {
    // Una estructura de tamaño fijo: se pasa con su `cbSize`, sin pedir antes el tamaño.
    let size = u32::try_from(size_of::<HIGHCONTRASTW>()).map_err(io::Error::other)?;
    let mut info = HIGHCONTRASTW {
        cbSize: size,
        dwFlags: 0,
        // Windows lo apunta al nombre del tema, que aquí no se lee ni se libera.
        lpszDefaultScheme: ptr::null_mut(),
    };
    // SAFETY: `info` es una `HIGHCONTRASTW` válida y escribible, de `size` bytes, que vive durante la
    // llamada; con `SPI_GET…` y sin banderas no se cambia nada del sistema.
    let ok = unsafe { SystemParametersInfoW(SPI_GETHIGHCONTRAST, size, (&raw mut info).cast(), 0) };
    if ok == 0 {
        return Err(last_error("SystemParametersInfoW"));
    }
    Ok(is_on(info.dwFlags))
}

/// (fondo, texto) de las ventanas según Windows: `COLOR_WINDOW` y `COLOR_WINDOWTEXT`.
#[must_use]
pub fn window_colors() -> (Rgb8, Rgb8) {
    // `GetSysColor` no tiene forma de fallar con un índice que existe.
    // SAFETY: no recibe punteros.
    let background = unsafe { GetSysColor(COLOR_WINDOW) };
    // SAFETY: no recibe punteros.
    let text = unsafe { GetSysColor(COLOR_WINDOWTEXT) };
    (rgb_of(background), rgb_of(text))
}

fn is_on(flags: u32) -> bool {
    flags & HCF_HIGHCONTRASTON != 0
}

/// Un `COLORREF` (`0x00BBGGRR`) en sus canales.
fn rgb_of(colorref: u32) -> Rgb8 {
    let [red, green, blue, _] = colorref.to_le_bytes();
    (red, green, blue)
}

#[cfg(test)]
#[allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje
mod tests {
    use super::*;

    #[test]
    fn only_the_on_flag_means_high_contrast() {
        // `HCF_HIGHCONTRASTON` es el bit 0; `HCF_AVAILABLE` (bit 1) solo dice que el equipo lo admite.
        assert!(is_on(0x1));
        assert!(is_on(0x7F));
        assert!(!is_on(0));
        assert!(!is_on(0x7E));
    }

    #[test]
    fn a_colorref_has_red_in_the_low_byte() {
        assert_eq!(rgb_of(0x0033_2211), (0x11, 0x22, 0x33));
        assert_eq!(rgb_of(0x00FF_0000), (0, 0, 0xFF));
        assert_eq!(rgb_of(0xFF00_00FF), (0xFF, 0, 0), "el byte alto no cuenta");
    }

    /// Lee el sistema de verdad varias veces en el mismo hilo y en hilos nuevos: la segunda llamada a
    /// WinRT es la que tumbaba el proceso (lección de W-12b).
    fn repeatedly<T: PartialEq + std::fmt::Debug + Send + 'static>(
        read: fn() -> io::Result<T>,
    ) -> T {
        let first = read().expect("primera lectura");
        for i in 0..3 {
            assert_eq!(read().expect("mismo hilo"), first, "{i}");
        }
        for i in 0..3 {
            let again = std::thread::spawn(move || [read(), read()])
                .join()
                .expect("el hilo no entra en pánico");
            for value in again {
                assert_eq!(value.expect("hilo nuevo"), first, "{i}");
            }
        }
        assert_eq!(read().expect("de vuelta en el primero"), first);
        first
    }

    /// winit pone el hilo de la interfaz en STA (`OleInitialize`) al crear la ventana, y la ventana lee
    /// el acento antes: leerlo no puede dejar a quien llama en el MTA (winit entraría en pánico).
    #[test]
    fn reading_the_accent_leaves_the_calling_thread_free_for_sta() {
        std::thread::spawn(|| {
            // En Wine puede fallar la lectura; aquí solo importa cómo queda el hilo.
            let read = accent_color();
            assert!(ComGuard::init_sta().is_ok(), "tras leer: {read:?}");
        })
        .join()
        .expect("el hilo no entra en pánico");
    }

    #[test]
    #[ignore = "lee el sistema real: en el PC (UISettings, WinRT)"]
    fn the_real_accent_is_read_again_and_again() {
        eprintln!("acento del sistema: {:?}", repeatedly(accent_color));
    }

    #[test]
    #[ignore = "lee el sistema real: en el PC (SPI_GETHIGHCONTRAST y GetSysColor)"]
    fn the_real_contrast_and_colors_are_read_again_and_again() {
        let on = repeatedly(high_contrast);
        let (background, text) = repeatedly(|| Ok(window_colors()));
        eprintln!("contraste alto: {on}; fondo {background:?}, texto {text:?}");
        assert_ne!(background, text, "un texto del color del fondo no se lee");
    }
}
