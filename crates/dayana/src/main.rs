//! Demonio de Dayana. En Linux vive en `main_linux.rs`; en Windows, en `main_windows.rs` (modo texto).

// Sin ventana de consola en Windows (ADR-77): solo el subsistema GUI. Los modos de consola se
// enganchan a la consola de quien los lanza (`attach_parent_console`).
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(target_os = "linux")]
#[path = "main_linux.rs"]
mod imp;

#[cfg(windows)]
#[path = "main_windows.rs"]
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

/// Las rutas del usuario y si el proceso va elevado, para las dos órdenes de `install.ps1`.
#[cfg(target_os = "linux")]
fn setup_env() -> Result<(dayana_common::paths::Paths, bool), dayana::setup::SetupError> {
    let io = |e: dayana::daemon::StartError| dayana::setup::SetupError::Io(e.to_string());
    let home = dayana::daemon::check_home(std::env::var_os("HOME")).map_err(io)?;
    let paths = dayana_common::paths::Paths::resolve(
        &home,
        std::env::var_os("XDG_CONFIG_HOME").as_deref(),
        std::env::var_os("XDG_DATA_HOME").as_deref(),
    );
    Ok((paths, false))
}

#[cfg(windows)]
fn setup_env() -> Result<(dayana_common::paths::Paths, bool), dayana::setup::SetupError> {
    use dayana::setup::SetupError;
    use dayana_win32::KnownFolder::{LocalAppData, Profile, RoamingAppData};
    // M3: ninguna DLL de fuera de System32 y de la carpeta del exe, también para DPAPI.
    dayana_win32::harden_dll_search().map_err(|e| SetupError::Io(e.to_string()))?;
    let folder = |f| dayana_win32::known_folder(f).map_err(|e| SetupError::Io(e.to_string()));
    let paths = dayana_common::paths::Paths::resolve_windows(
        &folder(Profile)?,
        &folder(RoamingAppData)?,
        &folder(LocalAppData)?,
    );
    // Si no se puede saber, se trata como elevado (falla cerrado, como `daemon::refuse_elevated`).
    Ok((paths, dayana_win32::is_elevated().unwrap_or(true)))
}

/// `dayana --set-key <proveedor>` y `dayana --init-config` (W-13b-1, CC-05): los datos entran por
/// stdin. Van antes del registro y de cualquier configuración, para que una clave no acabe en un log.
/// El error sale por stderr con su `Display`, que nunca lleva la clave ni valores de la entrada.
fn setup_if_asked() -> Option<std::process::ExitCode> {
    use dayana::setup::{EXIT_USAGE, SetupCommand};
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    let command = match dayana::setup::parse_args(&args)? {
        Ok(command) => command,
        Err(e) => {
            eprintln!("dayana: {e}");
            return Some(std::process::ExitCode::from(EXIT_USAGE));
        }
    };
    let done = setup_env().and_then(|(paths, elevated)| match command {
        SetupCommand::SetKey(kind) => {
            dayana::setup::set_key(&paths, kind, std::io::stdin().lock(), elevated)
        }
        SetupCommand::InitConfig => dayana::setup::init_config(&paths, std::io::stdin().lock()),
    });
    Some(match done {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("dayana: {e}");
            std::process::ExitCode::from(e.exit_code())
        }
    })
}

fn main() -> std::process::ExitCode {
    detect_if_asked()
        .or_else(setup_if_asked)
        .unwrap_or_else(imp::main)
}
