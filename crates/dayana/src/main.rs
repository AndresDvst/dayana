//! Demonio de Dayana. En Linux vive en `main_linux.rs`; en Windows, en `main_windows.rs` (modo texto).

#[cfg(target_os = "linux")]
#[path = "main_linux.rs"]
mod imp;

#[cfg(windows)]
#[path = "main_windows.rs"]
mod imp;

fn main() -> std::process::ExitCode {
    imp::main()
}
