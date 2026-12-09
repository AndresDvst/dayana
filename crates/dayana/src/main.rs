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

/// `true` si stdin o stdout no tienen un manejador válido (subsistema GUI sin consola y sin
/// redirección, ADR-77): entonces hay que engancharse a la consola padre. `0` es el manejador nulo y
/// `-1` (`INVALID_HANDLE_VALUE`) el inválido. No se toca nada: solo se mira.
#[cfg(windows)]
fn missing_std_handle() -> bool {
    use std::os::windows::io::AsRawHandle;
    let bad = |h: std::os::windows::io::RawHandle| {
        let raw = h as isize;
        raw == 0 || raw == -1
    };
    bad(std::io::stdin().as_raw_handle()) || bad(std::io::stdout().as_raw_handle())
}

/// Lo primero de `main` (ADR-77): un exe del subsistema GUI no tiene consola, así que los modos que
/// escriben en ella (`--detect`, `--set-key`, `--init-config`, `--text`) se enganchan a la de quien
/// los lanza. Solo si hace falta (no para `--pipe`, que no muestra nada) y falta un manejador (si
/// llegan redirigidos, se usan tal cual). Sin consola padre se sigue igual: no es un error.
#[cfg(windows)]
fn attach_console_if_needed() {
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    if dayana::daemon::wants_console(&args) && missing_std_handle() {
        // Se descarta el error a propósito: sin consola padre se arranca igual, sin echar nada de menos.
        if dayana_win32::attach_parent_console().is_err() {}
    }
}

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
    // Como root, `--set-key` escribiría en el home de root: se trata igual que un token elevado.
    Ok((
        paths,
        dayana::setup::elevated_for_euid(rustix::process::geteuid().as_raw()),
    ))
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
    // Si no se puede saber, la orden falla con error de E/S (no escribe nada), como `daemon::refuse_elevated`.
    Ok((
        paths,
        dayana::setup::elevation_or_io(dayana_win32::is_elevated())?,
    ))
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
            // El uso de estas dos órdenes, no el del demonio.
            eprintln!("dayana: {}", dayana::setup::SetupError::from(e));
            return Some(std::process::ExitCode::from(EXIT_USAGE));
        }
    };
    let done = setup_env().and_then(|(paths, elevated)| match command {
        SetupCommand::SetKey(kind) => {
            dayana::setup::set_key(&paths, kind, std::io::stdin().lock(), elevated)
        }
        SetupCommand::InitConfig => {
            dayana::setup::init_config(&paths, std::io::stdin().lock(), elevated)
        }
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
    // Lo primero: los modos de consola se enganchan a la consola padre antes de atender nada (ADR-77).
    #[cfg(windows)]
    attach_console_if_needed();
    detect_if_asked()
        .or_else(setup_if_asked)
        .unwrap_or_else(imp::main)
}
