//! W-08a, parte 2 (#38, RF-05, ADR-66 y ADR-72): los envoltorios de Win32 que necesita `sudo` con UAC,
//! `open` y la papelera. Fase RED: solo los esqueletos (`Unsupported`) y las pruebas.
//!
//! Las decisiones (qué es crítico, qué se rechaza, A4 y A6) son de la parte pura del crate `dayana`;
//! aquí solo se leen hechos del sistema y se llama a Win32. Todo falla cerrado: ante la duda, `Err` o
//! `false`, y nunca un borrado definitivo en silencio.
//!
//! FIRMAS que la implementación tiene que ofrecer (`pub` salvo que se diga):
//!   pub fn read_hklm_dword(subkey: &str, value: &str) -> io::Result<Option<u32>>
//!       // `RegGetValueW(HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD)`. `None` si no existe (`ERROR_FILE_NOT_FOUND`,
//!       // también con la clave ausente). NUL → `InvalidInput`. Otro tipo de valor u otro fallo → `Err`.
//!   pub fn system_path() -> io::Result<Vec<String>>                 // `Path` de HKLM, YA expandido y partido
//!   pub(crate) fn split_path_list(expanded: &str) -> Vec<String>    // pura: parte por `;` y quita vacíos
//!   pub fn grants_write_to_non_admins(owner, aces) -> Result<(), String>   // pura, sin contar al usuario
//!   pub fn admin_only_dir(path: &Path) -> io::Result<bool>
//!   pub fn has_reparse_in_path(path: &Path) -> io::Result<bool>
//!   pub(crate) fn drive_type_has_recycle_bin(drive_type: u32) -> bool        // pura: solo `DRIVE_FIXED`
//!   pub fn volume_has_recycle_bin(path: &Path) -> io::Result<bool>
//!   pub(crate) fn is_valid_family_name(family: &str) -> bool       // pura
//!   pub fn appx_package_dir(family: &str) -> io::Result<Option<PathBuf>>
//!   pub(crate) fn shell_error(code: u32) -> io::Error              // pura: conserva `raw_os_error`
//!   pub fn is_uac_cancelled(err: &io::Error) -> bool               // `raw_os_error() == Some(1223)`
//!   pub(crate) fn wait_or_kill(process: &OwnedHandle, timeout: Duration) -> io::Result<u32>   // R-133
//!   pub fn shell_execute_runas(exe: &Path, params: &str, timeout: Duration) -> io::Result<u32>
//!   pub fn shell_open(url: &str) -> io::Result<()>
//!   pub(crate) fn recycle_flags() -> u32                           // pura: las banderas de `IFileOperation`
//!   pub fn recycle(path: &Path) -> io::Result<()>

use std::io;
use std::os::windows::io::OwnedHandle;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::AceInfo;

fn unsupported<T>() -> io::Result<T> {
    Err(io::Error::from(io::ErrorKind::Unsupported))
}

/// `RegGetValueW` sobre HKLM con `RRF_RT_REG_DWORD`.
pub fn read_hklm_dword(_subkey: &str, _value: &str) -> io::Result<Option<u32>> {
    unsupported()
}

/// Parte una lista de rutas con `;` y quita los trozos vacíos. No recorta espacios ni comillas.
pub(crate) fn split_path_list(_expanded: &str) -> Vec<String> {
    vec!["sin implementar".to_owned()]
}

/// El `Path` del sistema (HKLM, `Session Manager\Environment`), ya expandido y partido.
pub fn system_path() -> io::Result<Vec<String>> {
    unsupported()
}

/// D-95 sin contar al usuario actual: solo SYSTEM, Administradores y TrustedInstaller son de confianza.
pub fn grants_write_to_non_admins(_owner: &str, _aces: Option<&[AceInfo]>) -> Result<(), String> {
    Err("sin implementar".to_owned())
}

/// `true` solo si el dueño y todas las ACE de escritura son de administradores.
pub fn admin_only_dir(_path: &Path) -> io::Result<bool> {
    unsupported()
}

/// ¿El destino o algún antepasado es un punto de reanálisis (enlace simbólico o unión)?
pub fn has_reparse_in_path(_path: &Path) -> io::Result<bool> {
    unsupported()
}

/// Solo un disco fijo tiene papelera.
pub(crate) fn drive_type_has_recycle_bin(_drive_type: u32) -> bool {
    true
}

/// ¿El volumen de `path` tiene papelera? Ante cualquier duda, `false`.
pub fn volume_has_recycle_bin(_path: &Path) -> io::Result<bool> {
    unsupported()
}

/// Un nombre de familia de paquete MSIX: `Nombre_IdEditor`, letras, cifras, `.`, `-` y `_`, de 1 a 64.
pub(crate) fn is_valid_family_name(_family: &str) -> bool {
    true
}

/// La carpeta del paquete instalado de esa familia (`None` si no está instalado).
pub fn appx_package_dir(_family: &str) -> io::Result<Option<PathBuf>> {
    unsupported()
}

/// Un error de `ShellExecuteExW` con su código de Win32 conservado en `raw_os_error`.
pub(crate) fn shell_error(_code: u32) -> io::Error {
    io::Error::other("sin implementar")
}

/// ¿El usuario canceló UAC (`ERROR_CANCELLED`, 1223)?
pub fn is_uac_cancelled(_err: &io::Error) -> bool {
    false
}

/// Espera a `process` hasta `timeout`. Si vence, `TerminateProcess` y `Err(TimedOut)`; si no se pudo
/// terminar, otro `Err` que lo diga (el proceso sigue vivo).
pub(crate) fn wait_or_kill(_process: &OwnedHandle, _timeout: Duration) -> io::Result<u32> {
    unsupported()
}

/// `ShellExecuteExW("runas")` y espera el código de salida (ADR-66, R-133).
pub fn shell_execute_runas(_exe: &Path, _params: &str, _timeout: Duration) -> io::Result<u32> {
    unsupported()
}

/// `ShellExecuteExW("open")`, sin esperar.
pub fn shell_open(_url: &str) -> io::Result<()> {
    unsupported()
}

/// Las banderas de `IFileOperation::SetOperationFlags` para la papelera.
pub(crate) fn recycle_flags() -> u32 {
    0
}

/// Manda `path` a la papelera con `IFileOperation`, en un hilo STA propio. Nunca borra de forma definitiva.
pub fn recycle(_path: &Path) -> io::Result<()> {
    unsupported()
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::os::windows::fs::MetadataExt;

    use windows_sys::Win32::Storage::FileSystem::{
        DRIVE_CDROM, DRIVE_FIXED, DRIVE_NO_ROOT_DIR, DRIVE_RAMDISK, DRIVE_REMOTE, DRIVE_REMOVABLE,
        DRIVE_UNKNOWN,
    };

    use super::*;
    use crate::{KnownFolder, known_folder, spawn_child, system_cmd_exe, system_dir};

    const SYSTEM: &str = "S-1-5-18";
    const ADMINS: &str = "S-1-5-32-544";
    const TRUSTED_INSTALLER: &str =
        "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";
    const USERS: &str = "S-1-5-32-545";
    const AUTHENTICATED: &str = "S-1-5-11";
    const ME: &str = "S-1-5-21-1111-2222-3333-1001";
    const CREATOR_OWNER: &str = "S-1-3-0";

    /// `FILE_ALL_ACCESS`, `FILE_GENERIC_READ | FILE_GENERIC_EXECUTE` y `FILE_ADD_FILE`.
    const FULL: u32 = 0x001F_01FF;
    const READ_EXEC: u32 = 0x0012_00A9;
    const ADD_FILE: u32 = 0x2;

    fn ace(sid: &str, allow: bool, inherit_only: bool, mask: u32) -> AceInfo {
        AceInfo {
            sid: sid.to_owned(),
            allow,
            inherit_only,
            mask,
        }
    }

    fn allow(sid: &str, mask: u32) -> AceInfo {
        ace(sid, true, false, mask)
    }

    /// Una carpeta de sistema típica: todo para los administradores y solo lectura para los demás.
    fn system_like_aces() -> Vec<AceInfo> {
        vec![
            allow(TRUSTED_INSTALLER, FULL),
            allow(SYSTEM, FULL),
            allow(ADMINS, FULL),
            allow(USERS, READ_EXEC),
            allow(AUTHENTICATED, READ_EXEC),
        ]
    }

    // ---------- read_hklm_dword ----------

    #[test]
    fn read_hklm_dword_rejects_nul_in_either_name() {
        let err = read_hklm_dword("SOFTWARE\0X", "v").expect_err("NUL en la clave");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        let err = read_hklm_dword("SOFTWARE", "v\0x").expect_err("NUL en el valor");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn read_hklm_dword_missing_key_or_value_is_none() {
        // Ni la clave ni el valor existen: `ERROR_FILE_NOT_FOUND` es `None`, no un error.
        let got = read_hklm_dword(r"SOFTWARE\Dayana-no-existe-w08a", "EnableLUA")
            .expect("una clave ausente no es un error");
        assert_eq!(got, None);
        let got = read_hklm_dword(
            r"SOFTWARE\Microsoft\Windows\CurrentVersion",
            "Dayana-no-existe-w08a",
        )
        .expect("un valor ausente no es un error");
        assert_eq!(got, None);
    }

    #[test]
    #[ignore = "PC real: lee el registro de verdad (Wine no trae las políticas de UAC)"]
    fn read_hklm_dword_enable_lua_is_zero_or_one() {
        let subkey = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System";
        // Varias veces: la API no guarda estado entre llamadas.
        for _ in 0..3 {
            let lua = read_hklm_dword(subkey, "EnableLUA")
                .expect("EnableLUA se puede leer")
                .expect("EnableLUA existe en Windows");
            assert!(lua <= 1, "EnableLUA = {lua}");
            let consent =
                read_hklm_dword(subkey, "ConsentPromptBehaviorAdmin").expect("se puede leer");
            assert!(consent.is_none_or(|v| v <= 5), "consent = {consent:?}");
        }
    }

    #[test]
    #[ignore = "PC real: `Path` es REG_EXPAND_SZ y se pide como DWORD"]
    fn read_hklm_dword_wrong_type_is_err_not_none() {
        let err = read_hklm_dword(
            r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment",
            "Path",
        )
        .expect_err("un valor de otro tipo es un error (ERROR_UNSUPPORTED_TYPE), no None");
        assert_ne!(err.kind(), io::ErrorKind::NotFound);
    }

    // ---------- system_path ----------

    #[test]
    fn split_path_list_drops_empty_pieces_and_keeps_order_and_spaces() {
        assert_eq!(
            split_path_list(r"C:\Windows\system32;;C:\Program Files\x;"),
            vec![r"C:\Windows\system32", r"C:\Program Files\x"]
        );
        assert_eq!(split_path_list(r";;C:\a"), vec![r"C:\a"]);
    }

    #[test]
    fn split_path_list_of_nothing_is_empty() {
        assert!(split_path_list("").is_empty());
        assert!(split_path_list(";;;").is_empty());
    }

    #[test]
    #[ignore = "PC real: lee `HKLM\\SYSTEM\\…\\Session Manager\\Environment\\Path`"]
    fn system_path_is_expanded_and_has_system32() {
        let sys = system_dir().expect("system_dir");
        for _ in 0..3 {
            let entries = system_path().expect("system_path");
            assert!(!entries.is_empty());
            assert!(entries.iter().all(|e| !e.is_empty()), "sin vacíos");
            assert!(
                entries.iter().all(|e| !e.contains('%')),
                "%SystemRoot% tiene que venir expandido: {entries:?}"
            );
            assert!(
                entries
                    .iter()
                    .any(|e| e.eq_ignore_ascii_case(&sys.to_string_lossy())),
                "System32 tiene que estar: {entries:?}"
            );
        }
    }

    // ---------- admin_only_dir ----------

    #[test]
    fn non_admins_accepts_a_system_style_dacl() {
        let aces = system_like_aces();
        assert_eq!(
            grants_write_to_non_admins(TRUSTED_INSTALLER, Some(&aces)),
            Ok(())
        );
        assert_eq!(grants_write_to_non_admins(ADMINS, Some(&aces)), Ok(()));
    }

    #[test]
    fn non_admins_rejects_the_current_user_as_owner() {
        // Aquí el usuario NO cuenta como de confianza (a diferencia de `grants_write_to_others`).
        let aces = system_like_aces();
        let why = grants_write_to_non_admins(ME, Some(&aces)).expect_err("dueño = usuario");
        assert!(why.contains(ME), "el motivo nombra al dueño: {why}");
    }

    #[test]
    fn non_admins_rejects_a_user_ace_with_write() {
        let mut aces = system_like_aces();
        aces.push(allow(ME, FULL));
        let why = grants_write_to_non_admins(SYSTEM, Some(&aces)).expect_err("el usuario escribe");
        assert!(why.contains(ME), "el motivo nombra la ACE: {why}");
    }

    #[test]
    fn non_admins_rejects_users_group_adding_files() {
        let mut aces = system_like_aces();
        aces.push(allow(USERS, ADD_FILE));
        let why = grants_write_to_non_admins(SYSTEM, Some(&aces)).expect_err("Users puede añadir");
        assert!(why.contains(USERS), "{why}");
    }

    #[test]
    fn non_admins_rejects_inherit_only_write_for_others_but_not_creator_owner() {
        let mut aces = system_like_aces();
        aces.push(ace(USERS, true, true, FULL));
        assert!(grants_write_to_non_admins(SYSTEM, Some(&aces)).is_err());
        let mut aces = system_like_aces();
        aces.push(ace(CREATOR_OWNER, true, true, FULL));
        assert_eq!(grants_write_to_non_admins(SYSTEM, Some(&aces)), Ok(()));
    }

    #[test]
    fn non_admins_ignores_deny_aces() {
        let mut aces = system_like_aces();
        aces.push(ace(USERS, false, false, FULL));
        assert_eq!(grants_write_to_non_admins(SYSTEM, Some(&aces)), Ok(()));
    }

    #[test]
    fn non_admins_null_dacl_is_unsafe_and_empty_dacl_is_safe() {
        assert!(grants_write_to_non_admins(SYSTEM, None).is_err());
        assert_eq!(grants_write_to_non_admins(SYSTEM, Some(&[])), Ok(()));
    }

    #[test]
    fn admin_only_dir_rejects_relative_and_missing_paths() {
        let err = admin_only_dir(Path::new("relativa")).expect_err("relativa");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        let dir = tempfile::tempdir().expect("tempdir");
        let err = admin_only_dir(&dir.path().join("no-existe")).expect_err("no existe");
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    #[ignore = "PC real: la DACL de System32 y la del perfil (Wine no guarda las DACL)"]
    fn admin_only_dir_system32_true_and_user_folders_false() {
        let sys = system_dir().expect("system_dir");
        let local = known_folder(KnownFolder::LocalAppData).expect("LocalAppData");
        let tmp = tempfile::tempdir().expect("tempdir");
        for _ in 0..3 {
            assert!(admin_only_dir(&sys).expect("System32"), "System32");
            assert!(
                !admin_only_dir(&local).expect("LocalAppData"),
                "%LOCALAPPDATA% lo escribe el usuario"
            );
            assert!(
                !admin_only_dir(tmp.path()).expect("tempdir"),
                "una carpeta temporal del usuario"
            );
        }
    }

    // ---------- has_reparse_in_path ----------

    #[test]
    fn has_reparse_in_path_plain_nested_folders_are_false() {
        let dir = tempfile::tempdir().expect("tempdir");
        let nested = dir.path().join("a").join("b");
        std::fs::create_dir_all(&nested).expect("create_dir_all");
        let file = nested.join("x.txt");
        std::fs::write(&file, b"x").expect("write");
        assert!(!has_reparse_in_path(&file).expect("archivo"));
        assert!(!has_reparse_in_path(&nested).expect("carpeta"));
    }

    #[test]
    fn has_reparse_in_path_fails_closed_on_relative_and_missing() {
        let err = has_reparse_in_path(Path::new("relativa")).expect_err("relativa");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        let dir = tempfile::tempdir().expect("tempdir");
        let err =
            has_reparse_in_path(&dir.path().join("no").join("existe")).expect_err("no existe");
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    }

    /// `mklink /J enlace destino` con `cmd`, que no pide privilegios.
    fn make_junction(link: &Path, target: &Path) {
        let cmd = system_cmd_exe().expect("cmd.exe");
        let args = [
            OsString::from("/d"),
            OsString::from("/c"),
            OsString::from("mklink"),
            OsString::from("/J"),
            link.as_os_str().to_owned(),
            target.as_os_str().to_owned(),
        ];
        let child = spawn_child(&cmd, &args, &[]).expect("lanzar cmd");
        assert_eq!(child.wait(Duration::from_secs(20)).expect("cmd termina"), 0);
        let attrs = std::fs::symlink_metadata(link)
            .expect("la unión existe")
            .file_attributes();
        assert_ne!(attrs & 0x400, 0, "FILE_ATTRIBUTE_REPARSE_POINT");
    }

    #[test]
    #[ignore = "PC real: `mklink /J` falla en Wine 10; una unión de verdad solo está en Windows"]
    fn has_reparse_in_path_sees_a_junction_as_target_and_as_ancestor() {
        let dir = tempfile::tempdir().expect("tempdir");
        let real = dir.path().join("real");
        std::fs::create_dir(&real).expect("real");
        std::fs::write(real.join("x.txt"), b"x").expect("x.txt");
        let link = dir.path().join("enlace");
        make_junction(&link, &real);
        for _ in 0..3 {
            assert!(has_reparse_in_path(&link).expect("la unión misma"));
            assert!(
                has_reparse_in_path(&link.join("x.txt")).expect("pasa por la unión"),
                "una unión en un antepasado cuenta"
            );
            assert!(!has_reparse_in_path(&real.join("x.txt")).expect("sin unión"));
        }
    }

    // ---------- volume_has_recycle_bin ----------

    #[test]
    fn only_fixed_drives_have_a_recycle_bin() {
        assert!(drive_type_has_recycle_bin(DRIVE_FIXED));
        for t in [
            DRIVE_UNKNOWN,
            DRIVE_NO_ROOT_DIR,
            DRIVE_REMOVABLE,
            DRIVE_REMOTE,
            DRIVE_CDROM,
            DRIVE_RAMDISK,
        ] {
            assert!(!drive_type_has_recycle_bin(t), "tipo {t}");
        }
        // Un valor que no existe también es `false` (fallo cerrado).
        assert!(!drive_type_has_recycle_bin(u32::MAX));
    }

    #[test]
    fn volume_has_recycle_bin_rejects_relative_and_nul() {
        let err = volume_has_recycle_bin(Path::new("relativa")).expect_err("relativa");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        let err = volume_has_recycle_bin(Path::new("C:\\a\0b")).expect_err("NUL");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    #[ignore = "PC real: `SHQueryRecycleBinW` y `GetDriveTypeW` de verdad"]
    fn volume_has_recycle_bin_c_drive_is_true_and_unc_is_false() {
        let sys = system_dir().expect("system_dir");
        for _ in 0..3 {
            assert!(volume_has_recycle_bin(Path::new(r"C:\")).expect(r"C:\"));
            assert!(volume_has_recycle_bin(&sys).expect("System32 está en C:"));
            // Una ruta de red no tiene papelera: `false` o `Err`, nunca `true`.
            let net = volume_has_recycle_bin(Path::new(r"\\localhost\C$\Windows"));
            assert!(!net.unwrap_or(false));
        }
    }

    // ---------- appx_package_dir ----------

    #[test]
    fn family_name_accepts_the_real_one_and_rejects_the_rest() {
        assert!(is_valid_family_name(
            "Microsoft.DesktopAppInstaller_8wekyb3d8bbwe"
        ));
        assert!(!is_valid_family_name(""));
        for bad in [
            r"..\x_8wekyb3d8bbwe",
            "a/b",
            "a b",
            "a\0b",
            "a*",
            "Nombre_ñ",
            "a:b",
        ] {
            assert!(!is_valid_family_name(bad), "{bad:?}");
        }
        assert!(is_valid_family_name(&"a".repeat(64)));
        assert!(!is_valid_family_name(&"a".repeat(65)));
    }

    #[test]
    fn appx_package_dir_rejects_a_bad_family_name() {
        for bad in ["", r"..\x", "a\0b", "a b"] {
            let err = appx_package_dir(bad).expect_err(bad);
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{bad:?}");
        }
    }

    #[test]
    #[ignore = "PC real: App Installer (winget) en %ProgramFiles%\\WindowsApps"]
    fn appx_package_dir_finds_winget_and_none_for_unknown() {
        for _ in 0..3 {
            let dir = appx_package_dir("Microsoft.DesktopAppInstaller_8wekyb3d8bbwe")
                .expect("consulta")
                .expect("App Installer está instalado");
            let text = dir.to_string_lossy().to_ascii_lowercase();
            assert!(text.contains(r"\windowsapps\"), "{text}");
            assert!(dir.join("winget.exe").is_file(), "{dir:?}");
            assert_eq!(
                appx_package_dir("Dayana.NoExiste_8wekyb3d8bbwe").expect("consulta"),
                None
            );
        }
    }

    // ---------- shell_execute_runas y shell_open ----------

    #[test]
    fn shell_error_keeps_the_win32_code_and_uac_cancel_is_told_apart() {
        let cancelled = shell_error(1223);
        assert_eq!(cancelled.raw_os_error(), Some(1223));
        assert!(is_uac_cancelled(&cancelled));
        let denied = shell_error(5);
        assert_eq!(denied.raw_os_error(), Some(5));
        assert!(!is_uac_cancelled(&denied));
        assert!(!is_uac_cancelled(&io::Error::other("otra cosa")));
    }

    #[test]
    fn runas_rejects_relative_exe_and_nul_without_launching_anything() {
        let t = Duration::from_secs(1);
        let err = shell_execute_runas(Path::new("whoami.exe"), "", t).expect_err("relativa");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        let err = shell_execute_runas(Path::new(r"C:\Windows\System32\a\0b.exe"), "", t)
            .expect_err("NUL en el exe");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        let err = shell_execute_runas(Path::new(r"C:\Windows\System32\whoami.exe"), "/all\0x", t)
            .expect_err("NUL en los parámetros");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        // Nada de rutas de dispositivo: `check_input_path` las rechaza antes de lanzar.
        let err = shell_execute_runas(Path::new(r"\\?\C:\Windows\System32\whoami.exe"), "", t)
            .expect_err("prefijo de dispositivo");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn wait_or_kill_returns_the_exit_code() {
        let cmd = system_cmd_exe().expect("cmd.exe");
        let args = ["/d", "/c", "exit", "7"].map(OsString::from);
        let child = spawn_child(&cmd, &args, &[]).expect("lanzar cmd");
        assert_eq!(
            wait_or_kill(&child.handle, Duration::from_secs(20)).expect("termina solo"),
            7
        );
    }

    #[test]
    fn wait_or_kill_terminates_the_process_when_the_time_is_up() {
        // R-133: `ping -n 30` dura unos 30 s; con 300 ms de plazo se termina y se avisa con `TimedOut`.
        let cmd = system_cmd_exe().expect("cmd.exe");
        let args = ["/d", "/c", "ping", "-n", "30", "127.0.0.1"].map(OsString::from);
        let child = spawn_child(&cmd, &args, &[]).expect("lanzar cmd");
        let spare = child.handle.try_clone().expect("duplicar el handle");
        let started = std::time::Instant::now();
        let err = wait_or_kill(&child.handle, Duration::from_millis(300)).expect_err("vence");
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "no espera al ping"
        );
        // Ya está muerto: esperar de nuevo da el código enseguida, sin esperar los 30 s.
        let code = crate::wait_process(&spare, Duration::from_secs(5))
            .expect("el proceso murió al vencer el plazo");
        assert_ne!(code, 0, "terminado a la fuerza, no por su propio pie");
    }

    #[test]
    fn shell_open_rejects_nul() {
        let err = shell_open("https://exa\0mple.com").expect_err("NUL");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    #[ignore = "PC real: UAC interactivo (pide el consentimiento); solo se pasa a mano"]
    fn runas_whoami_gives_the_exit_code_or_a_cancel() {
        let whoami = system_dir().expect("system_dir").join("whoami.exe");
        match shell_execute_runas(&whoami, "/priv", Duration::from_secs(60)) {
            Ok(code) => assert_eq!(code, 0, "whoami /priv termina bien"),
            Err(e) => assert!(is_uac_cancelled(&e), "solo vale cancelar UAC: {e}"),
        }
    }

    #[test]
    #[ignore = "PC real: UAC interactivo; comprueba R-133 con un proceso elevado de verdad"]
    fn runas_timeout_ends_the_elevated_process_or_says_it_is_still_alive() {
        // Un proceso elevado puede no dejarse terminar desde uno sin elevar: si no se pudo, el error
        // tiene que decirlo (no `TimedOut` a secas) y la prueba lo deja anotado para ADR-66.
        let ping = system_dir().expect("system_dir").join("ping.exe");
        match shell_execute_runas(&ping, "-n 60 127.0.0.1", Duration::from_secs(3)) {
            Ok(code) => panic!("no debería terminar en 3 s (código {code})"),
            Err(e) if is_uac_cancelled(&e) => {}
            Err(e) if e.kind() == io::ErrorKind::TimedOut => {}
            Err(e) => assert!(e.to_string().contains("sigue vivo"), "{e}"),
        }
    }

    #[test]
    #[ignore = "PC real: abre el navegador (Wine no tiene shell de verdad)"]
    fn shell_open_https_url_returns_without_waiting() {
        let started = std::time::Instant::now();
        shell_open("https://example.com").expect("abrir");
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    // ---------- recycle ----------

    #[test]
    fn recycle_flags_always_recycle_and_never_delete_silently() {
        const FOF_ALLOWUNDO: u32 = 0x0040;
        const FOF_NOCONFIRMATION: u32 = 0x0010;
        const FOF_NOERRORUI: u32 = 0x0400;
        const FOF_WANTNUKEWARNING: u32 = 0x4000;
        const FOFX_RECYCLEONDELETE: u32 = 0x0008_0000;
        let f = recycle_flags();
        assert_ne!(f & FOFX_RECYCLEONDELETE, 0, "FOFX_RECYCLEONDELETE");
        assert_ne!(f & FOF_ALLOWUNDO, 0, "FOF_ALLOWUNDO");
        assert_ne!(
            f & FOF_WANTNUKEWARNING,
            0,
            "FOF_WANTNUKEWARNING avisa si no cabe en la papelera"
        );
        assert_ne!(
            f & FOF_NOERRORUI,
            0,
            "FOF_NOERRORUI: el demonio no muestra diálogos de error"
        );
        assert_eq!(
            f & FOF_NOCONFIRMATION,
            0,
            "FOF_NOCONFIRMATION permitiría borrar de verdad en silencio"
        );
    }

    #[test]
    fn recycle_rejects_relative_and_missing_paths_and_touches_nothing() {
        let err = recycle(Path::new("relativa.txt")).expect_err("relativa");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        let dir = tempfile::tempdir().expect("tempdir");
        let err = recycle(&dir.path().join("no-existe.txt")).expect_err("no existe");
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
        assert!(dir.path().is_dir(), "la carpeta sigue ahí");
    }

    /// Cuántos elementos hay en la papelera de `root`: la señal de que el archivo acabó ahí.
    fn recycle_bin_items(root: &str) -> i64 {
        use windows_sys::Win32::UI::Shell::{SHQUERYRBINFO, SHQueryRecycleBinW};
        let wide: Vec<u16> = root.encode_utf16().chain(Some(0)).collect();
        let mut info = SHQUERYRBINFO {
            cbSize: u32::try_from(size_of::<SHQUERYRBINFO>()).expect("cabe en u32"),
            i64Size: 0,
            i64NumItems: 0,
        };
        // SAFETY: `wide` termina en NUL y vive durante la llamada; `info` lleva su `cbSize` puesto.
        let hr = unsafe { SHQueryRecycleBinW(wide.as_ptr(), &mut info) };
        assert!(hr >= 0, "SHQueryRecycleBinW falló: {hr:#x}");
        info.i64NumItems
    }

    fn recycle_one_temp_file(dir: &Path, name: &str) {
        let file = dir.join(name);
        std::fs::write(&file, b"dayana w-08a").expect("write");
        let before = recycle_bin_items(r"C:\");
        recycle(&file).expect("a la papelera");
        assert!(!file.exists(), "el archivo ya no está en su sitio");
        assert_eq!(
            recycle_bin_items(r"C:\"),
            before + 1,
            "y está en la papelera"
        );
    }

    #[test]
    #[ignore = "PC real: IFileOperation y la papelera de C: (Wine no tiene papelera)"]
    fn recycle_sends_a_temp_file_to_the_bin_repeatedly_and_from_new_threads() {
        let dir = tempfile::tempdir().expect("tempdir");
        // COM real: la llamada se repite en el mismo hilo y en hilos nuevos.
        for i in 0..3 {
            recycle_one_temp_file(dir.path(), &format!("mismo-hilo-{i}.txt"));
        }
        for i in 0..3 {
            let path = dir.path().to_owned();
            std::thread::spawn(move || {
                recycle_one_temp_file(&path, &format!("hilo-nuevo-{i}.txt"))
            })
            .join()
            .expect("el hilo no entra en pánico");
        }
    }

    #[test]
    #[ignore = "PC real: una unión (`mklink /J`) en un antepasado no se sigue"]
    fn recycle_refuses_a_path_through_a_junction_and_leaves_the_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let real = dir.path().join("real");
        std::fs::create_dir(&real).expect("real");
        let file = real.join("x.txt");
        std::fs::write(&file, b"x").expect("x.txt");
        let link = dir.path().join("enlace");
        make_junction(&link, &real);
        let err = recycle(&link.join("x.txt")).expect_err("pasa por una unión");
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert!(file.exists(), "no se tocó nada");
    }
}
