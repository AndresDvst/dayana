//! Avisos de diagnóstico de la interfaz de Windows (W-06b, ADR-77). Con subsistema GUI no hay
//! consola: `eprintln!` y los pánicos se pierden salvo que se redirijan aquí.

use std::io::Write;

/// Escribe una línea de diagnóstico: a stderr si tiene manejador válido (consola) y, si no (Windows
/// sin consola), al registro de la interfaz. Siempre acaba en salto de línea. Nunca lleva el nonce
/// ni lo recibido: los textos son los que ya había.
pub fn diag(msg: &str) {
    let mut line = String::with_capacity(msg.len() + 1);
    line.push_str(msg);
    line.push('\n');
    // Con consola o redirección basta stderr. Sin manejador válido (GUI), se cae al archivo.
    if write_stderr(line.as_bytes()).is_ok() {
        return;
    }
    write_to_ui_log(&line);
}

/// Escribe por una copia del manejador: `std::io::stderr()` da `Ok` con un manejador nulo o inválido
/// (la biblioteca estándar se traga ERROR_INVALID_HANDLE) y el aviso se perdería sin llegar al archivo.
#[cfg(windows)]
fn write_stderr(bytes: &[u8]) -> std::io::Result<()> {
    use std::os::windows::io::AsHandle;
    let handle = std::io::stderr().as_handle().try_clone_to_owned()?;
    std::fs::File::from(handle).write_all(bytes)
}

#[cfg(not(windows))]
fn write_stderr(bytes: &[u8]) -> std::io::Result<()> {
    std::io::stderr().write_all(bytes)
}

/// Copia `line` al registro `<LocalAppData>\Dayana\dayana-ui.log`, solo si esa carpeta ya existe
/// (la crea el demonio). Un fallo se descarta: el diagnóstico no puede tumbar lo que se está avisando.
#[cfg(windows)]
fn write_to_ui_log(line: &str) {
    let Ok(local) = dayana_win32::known_folder(dayana_win32::KnownFolder::LocalAppData) else {
        return;
    };
    let dir = local.join("Dayana");
    if !dir.is_dir() {
        return;
    }
    if dayana_common::log_file::append_file(&dir.join("dayana-ui.log"), line.as_bytes()).is_err() {}
}

/// Fuera de Windows no hay carpeta de la interfaz: si stderr falló, no queda a dónde ir.
#[cfg(not(windows))]
fn write_to_ui_log(_line: &str) {}

/// Macro de diagnóstico con formato (`diag!("no se pudo {}", e)`). Llama a [`diag`].
#[macro_export]
macro_rules! diag {
    ($($arg:tt)*) => {
        $crate::diag::diag(&format!($($arg)*))
    };
}
