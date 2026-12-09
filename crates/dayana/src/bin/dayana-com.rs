//! Lanzador de consola de Dayana (#110, ADR-77). En Windows se instala como `dayana.com`, junto a
//! `dayana.exe`. Este programa es de CONSOLA (a propósito, sin `windows_subsystem`): lanza al hermano
//! `dayana` de su misma carpeta y ESPERA a que termine, cosa que PowerShell no hace con el exe GUI.
//! Reenvía argumentos, entorno y stdio, y sale con el código del hijo.

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::{Command, ExitStatus};

/// Como «orden no encontrada» de las shells: no se pudo lanzar al hermano.
const EXIT_NO_SIBLING: i32 = 127;

/// El hermano, SOLO junto al propio ejecutable: nunca por `PATH` ni por la carpeta de trabajo, para que
/// nadie pueda suplantar al `dayana` instalado dejando otro en un sitio que escribe.
fn sibling() -> std::io::Result<PathBuf> {
    let me = std::env::current_exe()?;
    let dir = me
        .parent()
        .ok_or_else(|| std::io::Error::other("el lanzador no tiene carpeta"))?;
    Ok(dir.join(format!("dayana{}", std::env::consts::EXE_SUFFIX)))
}

/// Código de salida del hijo; si lo mató una señal (solo Unix), `128 + señal`.
fn exit_code(status: ExitStatus) -> i32 {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(sig) = status.signal() {
            return 128 + sig;
        }
    }
    // Sin código ni señal no hay nada que reenviar: se cuenta como fallo, no como éxito.
    status.code().unwrap_or(1)
}

fn run() -> Result<i32, (PathBuf, std::io::Error)> {
    let path = sibling().map_err(|e| (PathBuf::from("dayana"), e))?;
    // Aquí no hay `reaper` ni demonio: el lanzador es un proceso corto que espera a su único hijo.
    #[allow(clippy::disallowed_methods)]
    let status = Command::new(&path)
        .args(std::env::args_os().skip(1).collect::<Vec<OsString>>())
        .status()
        .map_err(|e| (path.clone(), e))?;
    Ok(exit_code(status))
}

fn main() {
    let code = match run() {
        Ok(code) => code,
        Err((path, e)) => {
            eprintln!("No se pudo iniciar Dayana ({}): {e}", path.display());
            EXIT_NO_SIBLING
        }
    };
    std::process::exit(code);
}
