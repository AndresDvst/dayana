//! Demonio de Dayana. En Linux vive en `main_linux.rs`; en Windows todavía no arranca.

#[cfg(target_os = "linux")]
#[path = "main_linux.rs"]
mod imp;

/// `dayana --detect` (W-13a, CC-05): lo que leen los instaladores. Va antes de cualquier ruta o
/// configuración del usuario, porque se llama recién compilado. Con cualquier otro argumento, `None`.
fn detect_if_asked() -> Option<std::process::ExitCode> {
    use std::io::Write;
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some(std::ffi::OsStr::new("--detect")) || args.next().is_some() {
        return None;
    }
    let done =
        dayana_common::detect::run().and_then(|text| std::io::stdout().write_all(text.as_bytes()));
    Some(match done {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("no se pudo detectar el equipo: {e}");
            std::process::ExitCode::from(dayana::daemon::START_FAILED)
        }
    })
}

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    detect_if_asked().unwrap_or_else(imp::main)
}

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    if let Some(code) = detect_if_asked() {
        return code;
    }
    eprintln!("El demonio de Dayana aún no está disponible en Windows.");
    std::process::ExitCode::from(dayana::daemon::START_FAILED)
}
