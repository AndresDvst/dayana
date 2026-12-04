//! Demonio de Dayana. En Linux vive en `main_linux.rs`; en Windows todavía no arranca.

#[cfg(target_os = "linux")]
#[path = "main_linux.rs"]
mod imp;

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    imp::main()
}

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    eprintln!("El demonio de Dayana aún no está disponible en Windows.");
    std::process::ExitCode::from(dayana::daemon::START_FAILED)
}
