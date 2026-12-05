//! Quien eleva un `sudo` en Windows de verdad (W-08a, parte 3, #38; RF-05, ADR-66): cada método es una
//! lectura del sistema o una llamada de `dayana_win32::elevate`. Las decisiones están en
//! `tools::sudo_windows`.

use std::io::{self, Read};
use std::path::Path;
use std::time::Duration;

use dayana_common::sha256::Sha256;
use dayana_win32::elevate::{
    admin_only_exe, appx_package_dir, open_admin_exe, read_hklm_dword, shell_execute_runas,
    system_path,
};
use dayana_win32::{KnownFolder, known_folder};

use crate::policy::windows::elevate::ElevatedExe;
use crate::tools::sudo_windows::Elevator;

const UAC_KEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System";
/// La familia del paquete donde vive `winget.exe`.
const WINGET_FAMILY: &str = "Microsoft.DesktopAppInstaller_8wekyb3d8bbwe";

/// UAC, el PATH del sistema, `WindowsApps` y `ShellExecuteExW("runas")` de este equipo.
#[derive(Debug, Clone, Copy)]
pub struct RealElevator;

/// Un valor de UAC; si no se puede leer cuenta como ausente, y `uac_allows` niega.
fn uac_value(name: &str) -> Option<u32> {
    read_hklm_dword(UAC_KEY, name).unwrap_or_else(|e| {
        tracing::warn!(value = name, error = %e, "no se pudo leer la configuración de UAC");
        None
    })
}

/// Una ruta como texto; la que no es Unicode válido es un error, no un texto a medias.
fn text(path: std::path::PathBuf) -> io::Result<String> {
    path.into_os_string()
        .into_string()
        .map_err(|_| io::Error::other("una ruta del sistema no es Unicode válido"))
}

impl Elevator for RealElevator {
    fn uac(&self) -> (Option<u32>, Option<u32>) {
        (
            uac_value("EnableLUA"),
            uac_value("ConsentPromptBehaviorAdmin"),
        )
    }

    fn system_path(&self) -> io::Result<Vec<String>> {
        system_path()
    }

    fn exists(&self, path: &str) -> bool {
        Path::new(path).is_file()
    }

    fn admin_only(&self, exe: &str) -> io::Result<bool> {
        admin_only_exe(Path::new(exe))
    }

    fn appx_dir(&self) -> io::Result<Option<String>> {
        appx_package_dir(WINGET_FAMILY)?.map(text).transpose()
    }

    fn program_files(&self) -> Option<String> {
        match known_folder(KnownFolder::ProgramFiles).and_then(text) {
            Ok(dir) => Some(dir),
            Err(e) => {
                tracing::warn!(error = %e, "no se pudo leer la carpeta de programas");
                None
            }
        }
    }

    fn open_verified(&self, exe: &ElevatedExe) -> io::Result<(Box<dyn Send>, String)> {
        let mut file = open_admin_exe(Path::new(exe.path()))?;
        let mut hash = Sha256::new();
        let mut chunk = vec![0u8; 64 * 1024];
        loop {
            match file.read(&mut chunk)? {
                0 => break,
                read => hash.update(&chunk[..read]),
            }
        }
        Ok((Box::new(file), hash.finish_hex()))
    }

    fn runas(&self, exe: &ElevatedExe, params: &str, timeout: Duration) -> io::Result<u32> {
        shell_execute_runas(Path::new(exe.path()), params, timeout)
    }
}
