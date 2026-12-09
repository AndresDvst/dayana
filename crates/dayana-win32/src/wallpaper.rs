//! El fondo de pantalla con `IDesktopWallpaper` (W-10c; RF-07.3, ADR-70 M5). Solo lo llama el hijo
//! `dayana-win-ui --shell-op`: las extensiones del shell no se cargan en el demonio.

use std::io;
use std::path::Path;

use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows::Win32::UI::Shell::{DesktopWallpaper, IDesktopWallpaper};
use windows::core::{HSTRING, PCWSTR};

use crate::com::{ComGuard, com_code_err};
use crate::elevate::has_reparse_in_path;

/// Pone `path` de fondo en todos los monitores. Solo una ruta local sin puntos de reanálisis: una
/// UNC conectaría por SMB y filtraría NTLM. Que sea una imagen lo comprueba quien llama.
pub fn set_wallpaper(path: &Path) -> io::Result<()> {
    let rejected = |why: &str| io::Error::new(io::ErrorKind::InvalidInput, why.to_owned());
    let text = path
        .to_str()
        .ok_or_else(|| rejected("la ruta no es Unicode"))?;
    if text.replace('/', r"\").starts_with(r"\\") {
        return Err(rejected("ruta rechazada: UNC o de dispositivo"));
    }
    // Valida además la entrada (absoluta, sin flujos) y que exista.
    if has_reparse_in_path(path)? {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "la ruta pasa por un punto de reanálisis",
        ));
    }
    let _com = ComGuard::init()?;
    let desktop = desktop()?;
    let wide = HSTRING::from(text);
    // SAFETY: `desktop` está vivo; el monitor nulo son todos y `wide` termina en NUL y vive durante
    // la llamada.
    unsafe { desktop.SetWallpaper(PCWSTR::null(), &wide) }
        .map_err(|e| com_code_err("SetWallpaper", &e))
}

/// El objeto del shell. Hace falta un [`ComGuard`] vivo en el hilo.
fn desktop() -> io::Result<IDesktopWallpaper> {
    // SAFETY: quien llama tiene COM iniciado y el CLSID es el de la implementación del shell.
    unsafe { CoCreateInstance(&DesktopWallpaper, None, CLSCTX_ALL) }
        .map_err(|e| com_code_err("CoCreateInstance", &e))
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::DSS_SLIDESHOW;
    use windows::core::PWSTR;

    use super::*;

    /// Copia una cadena que dio el shell y la libera.
    fn take(raw: PWSTR) -> String {
        // SAFETY: `raw` es una cadena terminada en NUL que acaba de dar `IDesktopWallpaper`.
        let text = unsafe { raw.to_string() };
        // SAFETY: la reservó el shell con `CoTaskMemAlloc` y no se vuelve a usar.
        unsafe { CoTaskMemFree(Some(raw.0.cast_const().cast())) };
        text.expect("UTF-16 válido")
    }

    #[derive(Debug, PartialEq, Eq)]
    struct Current {
        slideshow: bool,
        /// (monitor, imagen).
        monitors: Vec<(String, String)>,
    }

    /// El fondo de cada monitor. Solo lee.
    fn read() -> Current {
        let _com = ComGuard::init().expect("COM");
        let desktop = desktop().expect("IDesktopWallpaper");
        // SAFETY: `desktop` está vivo.
        let status = unsafe { desktop.GetStatus() }.expect("GetStatus");
        // SAFETY: `desktop` está vivo.
        let count = unsafe { desktop.GetMonitorDevicePathCount() }.expect("monitores");
        let monitors = (0..count)
            .map(|i| {
                // SAFETY: `desktop` está vivo e `i` es menor que el número de monitores.
                let id = take(unsafe { desktop.GetMonitorDevicePathAt(i) }.expect("monitor"));
                let wide = HSTRING::from(id.as_str());
                // SAFETY: `desktop` está vivo y `wide` termina en NUL y vive durante la llamada.
                let image = take(unsafe { desktop.GetWallpaper(&wide) }.expect("GetWallpaper"));
                (id, image)
            })
            .collect();
        Current {
            slideshow: status.0 & DSS_SLIDESHOW.0 != 0,
            monitors,
        }
    }

    /// Devuelve su imagen a cada monitor al soltarse, también si la prueba falla a medias.
    struct Restore(Vec<(String, String)>);

    impl Drop for Restore {
        fn drop(&mut self) {
            let _com = ComGuard::init().expect("COM");
            let desktop = desktop().expect("IDesktopWallpaper");
            for (id, image) in &self.0 {
                let (id, wide) = (HSTRING::from(id.as_str()), HSTRING::from(image.as_str()));
                // SAFETY: `desktop` está vivo; las dos cadenas terminan en NUL y viven durante la llamada.
                if let Err(e) = unsafe { desktop.SetWallpaper(&id, &wide) } {
                    eprintln!("NO SE RESTAURÓ el fondo, era {image}: {e}");
                }
            }
        }
    }

    /// Un BMP liso de 64 × 64 y 24 bits.
    fn bmp() -> Vec<u8> {
        const SIDE: u32 = 64;
        const HEADER: u32 = 54;
        let data = SIDE * SIDE * 3;
        let mut out = b"BM".to_vec();
        for field in [HEADER + data, 0, HEADER, 40, SIDE, SIDE] {
            out.extend(field.to_le_bytes());
        }
        out.extend(1u16.to_le_bytes());
        out.extend(24u16.to_le_bytes());
        for field in [0, data, 0, 0, 0, 0] {
            out.extend(u32::to_le_bytes(field));
        }
        out.resize((HEADER + data) as usize, 0x60);
        out
    }

    #[test]
    #[ignore = "PC: lee el fondo de pantalla del usuario sin cambiarlo"]
    fn reading_the_wallpaper_works_repeatedly_and_from_new_threads() {
        let first = read();
        assert!(!first.monitors.is_empty(), "sin monitores");
        for _ in 0..3 {
            assert_eq!(read(), first, "mismo hilo");
        }
        for _ in 0..3 {
            let again = std::thread::spawn(read).join().expect("sin pánico");
            assert_eq!(again, first, "hilo nuevo");
        }
    }

    /// El shell aplica el fondo de forma asíncrona (medido en el PC: `GetWallpaper` ve la imagen
    /// nueva tras ~300 ms), así que se sondea en vez de releer una sola vez.
    const APPLY_MAX: Duration = Duration::from_secs(2);
    const POLL: Duration = Duration::from_millis(50);
    /// Tiempo que se deja puesto el fondo nuevo para poder verlo en la G3.
    const HOLD: Duration = Duration::from_secs(3);

    /// Relee hasta que `expected` se cumpla o pasen `max`; dice si se cumplió.
    fn wait_until<T>(
        mut read: impl FnMut() -> T,
        expected: impl Fn(&T) -> bool,
        max: Duration,
    ) -> bool {
        let start = Instant::now();
        loop {
            if expected(&read()) {
                return true;
            }
            if start.elapsed() >= max {
                return false;
            }
            std::thread::sleep(POLL);
        }
    }

    #[test]
    fn wait_until_polls_until_the_value_changes_or_time_runs_out() {
        let mut calls = 0;
        let changed = wait_until(
            || {
                calls += 1;
                calls
            },
            |n| *n == 3,
            Duration::from_secs(5),
        );
        assert!(changed && calls == 3, "cambia al 3.er intento: {calls}");

        let mut calls = 0;
        let changed = wait_until(
            || {
                calls += 1;
                calls
            },
            |n| *n == 1,
            Duration::from_secs(5),
        );
        assert!(changed && calls == 1, "ya cambiado: {calls}");

        assert!(!wait_until(|| 0, |n| *n == 1, Duration::from_millis(120)));
    }

    #[test]
    #[ignore = "PC: cambia el fondo de pantalla del usuario y lo restaura"]
    fn sets_a_generated_image_and_restores_the_original() {
        let before = read();
        // Sin poder devolverlo tal cual, no se toca nada.
        assert!(
            !before.slideshow,
            "no se cambia nada: hay un pase de diapositivas y no se podría restaurar"
        );
        assert!(
            !before.monitors.is_empty()
                && before.monitors.iter().all(|(_, i)| Path::new(i).is_file()),
            "no se cambia nada: algún monitor no tiene una imagen que se pueda restaurar: {before:?}"
        );
        eprintln!("fondo original: {before:?}");
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("dayana-prueba.bmp");
        std::fs::write(&file, bmp()).expect("imagen");
        {
            let _restore = Restore(before.monitors.clone());
            set_wallpaper(&file).expect("poner el fondo");
            let want = file.to_str().expect("UTF-8");
            let applied = wait_until(
                read,
                |now| {
                    now.monitors
                        .iter()
                        .all(|(_, i)| i.eq_ignore_ascii_case(want))
                },
                APPLY_MAX,
            );
            if applied {
                std::thread::sleep(HOLD);
            }
            assert!(applied, "el fondo no cambió en {APPLY_MAX:?}: {:?}", read());
        }
        assert!(
            wait_until(read, |now| now.monitors == before.monitors, APPLY_MAX),
            "el fondo original no volvió en {APPLY_MAX:?}"
        );
    }

    /// Frontera del hijo: se rechaza por el texto, sin llegar a COM ni a la red.
    #[test]
    fn a_unc_device_relative_or_stream_path_is_rejected() {
        for bad in [
            r"\\srv\x\a.png",
            "//srv/x/a.png",
            r"\\?\C:\a.png",
            "a.png",
            r"C:\a.png:ads",
        ] {
            let err = set_wallpaper(Path::new(bad)).expect_err(bad);
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{bad}");
        }
    }
}
