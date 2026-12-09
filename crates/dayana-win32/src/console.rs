//! La terminal de Claude Code (W-10c; RF-07.8, RF-05, ADR-70): `claude.exe` en una consola nueva,
//! fuera de la barrera y de todo *job* de Dayana, sin heredar *handles* y con una lista cerrada de
//! variables de entorno.
//!
//! Sin `wt.exe`: parte su línea de órdenes por `;`, y una carpeta puede llevarlo.
// #124: la firma Authenticode del exe se comprueba con el exe ya retenido (`launch_in`, `verify`).

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io;
use std::os::windows::io::OwnedHandle;
use std::path::{Path, PathBuf};
use std::ptr;

use windows_sys::Win32::System::Threading::{
    CREATE_NEW_CONSOLE, CREATE_UNICODE_ENVIRONMENT, CreateProcessW, PROCESS_INFORMATION,
    STARTUPINFOW,
};

use crate::authenticode::{self, ClaudeSig};
use crate::elevate::{has_reparse_in_path, open_deny_write};
use crate::{
    KnownFolder, adopt_handle, build_command_line, check_input_path, env_block, known_folder,
    last_error, to_u32, to_wide,
};

/// Lo que la terminal recibe del entorno del demonio, y nada más (como en Linux: ni claves ni lo que
/// el demonio tenga de sobra). Además van `USERPROFILE`, de las carpetas conocidas, y
/// `NoDefaultCurrentDirectoryInExePath=1` (ADR-75 M3): lo que `claude` lance no se busca antes en la
/// carpeta del proyecto.
const TERMINAL_VARS: [&str; 22] = [
    "ALLUSERSPROFILE",
    "APPDATA",
    "COMPUTERNAME",
    "ComSpec",
    "CommonProgramFiles",
    "HOMEDRIVE",
    "HOMEPATH",
    "LANG",
    "LOCALAPPDATA",
    "NUMBER_OF_PROCESSORS",
    "OS",
    "PATH",
    "PATHEXT",
    "PROCESSOR_ARCHITECTURE",
    "ProgramData",
    "ProgramFiles",
    "SystemDrive",
    "SystemRoot",
    "TEMP",
    "TMP",
    "USERNAME",
    "windir",
];

/// Lo que se le pasa a `CreateProcessW`.
struct Launch {
    exe: PathBuf,
    command_line: Vec<u16>,
    env: Vec<u16>,
    cwd: PathBuf,
}

/// Abre `<perfil>\.local\bin\claude.exe` con `args` en una consola nueva y visible, con `cwd` de
/// directorio de trabajo, y no lo espera. El perfil sale de las carpetas conocidas y el exe va por su
/// ruta exacta: ni PATH, ni `.cmd`, ni alias, ni la carpeta de trabajo.
///
/// `NotFound`: no está. `PermissionDenied`: su ruta pasa por un punto de reanálisis (o Windows lo
/// negó). `InvalidInput`: el exe o `cwd` no son lo que deben (UNC, dispositivo, no es una carpeta).
/// `InvalidData`: la firma del exe ya no es la que se autorizó (`approved`).
pub fn spawn_claude(args: &[OsString], cwd: &Path, approved: ClaudeSig) -> io::Result<()> {
    let profile = known_folder(KnownFolder::Profile)?;
    let lookup = |name: &str| std::env::var_os(name);
    launch_in(
        &profile,
        args,
        cwd,
        &lookup,
        authenticode::verify,
        approved,
        create_console,
    )
    .map(drop)
}

/// [`spawn_claude`] con el perfil, el entorno, la firma y la creación del proceso como parámetros: es
/// privada, así que solo las pruebas de este módulo pueden lanzar otro ejecutable.
fn launch_in<T>(
    profile: &Path,
    args: &[OsString],
    cwd: &Path,
    lookup: &dyn Fn(&str) -> Option<OsString>,
    verify: impl Fn(&File) -> ClaudeSig,
    approved: ClaudeSig,
    create: impl FnOnce(Launch) -> io::Result<T>,
) -> io::Result<T> {
    // `held` se retiene hasta el final: durante `create`, nadie escribe, borra ni mueve el exe.
    let (exe, held) = open_claude(profile)?;
    // La firma del archivo ya retenido: no puede cambiar hasta que el proceso existe. Si no es la que
    // vio quien autorizó, no se lanza nada.
    // shortcut: aprueba la categoría de firma, no la identidad del exe (uno distinto de la misma
    // categoría pasa); comparar FileId o fecha si llega a importar (#124, M1).
    if verify(&held) != approved {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "la firma de claude.exe no es la que se autorizó",
        ));
    }
    reject_remote(cwd)?;
    if !std::fs::metadata(cwd).map_err(not_a_folder)?.is_dir() {
        return Err(not_a_folder(io::Error::other("es un archivo")));
    }
    let mut vars: Vec<(OsString, OsString)> = TERMINAL_VARS
        .iter()
        .filter_map(|name| lookup(name).map(|value| (OsString::from(name), value)))
        .collect();
    vars.push(("USERPROFILE".into(), profile.into()));
    vars.push(("NoDefaultCurrentDirectoryInExePath".into(), "1".into()));
    create(Launch {
        command_line: build_command_line(&exe, args)?,
        env: env_block(&vars)?,
        exe,
        cwd: cwd.to_owned(),
    })
}

/// Abre `<perfil>\.local\bin\claude.exe` con las comprobaciones de siempre y lo RETIENE (nadie lo
/// escribe, lo borra ni mueve una carpeta suya mientras el `File` viva).
fn open_claude(profile: &Path) -> io::Result<(PathBuf, File)> {
    let exe = profile.join(r".local\bin\claude.exe");
    // Antes de abrirlo: a través de un enlace hacia una UNC, abrir ya conectaría.
    reject_remote(&exe)?;
    reject_reparse(&exe)?;
    let held = open_deny_write(&exe)?;
    // Otra vez con el archivo ya retenido: lo que cambiara entre la comprobación y la apertura.
    reject_reparse(&exe)?;
    Ok((exe, held))
}

/// La firma de `claude.exe` del perfil ahora (#124). Cualquier fallo al abrirlo o al leer su firma es
/// `Unknown`: falla cerrado, nunca `Trusted` por defecto. El archivo se suelta al volver; al lanzar se
/// vuelve a comprobar sobre el que se retiene (`spawn_claude`).
pub fn claude_signature() -> ClaudeSig {
    let Ok(profile) = known_folder(KnownFolder::Profile) else {
        return ClaudeSig::Unknown;
    };
    match open_claude(&profile) {
        Ok((_, held)) => authenticode::verify(&held),
        Err(_) => ClaudeSig::Unknown,
    }
}

/// Una ruta absoluta de disco local: ni UNC (abrirla filtra NTLM) ni de dispositivo.
fn reject_remote(path: &Path) -> io::Result<()> {
    check_input_path(path)?;
    if path.to_string_lossy().replace('/', r"\").starts_with(r"\\") {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "ruta rechazada: es de red",
        ));
    }
    Ok(())
}

fn reject_reparse(exe: &Path) -> io::Result<()> {
    if has_reparse_in_path(exe)? {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "claude.exe o una carpeta suya es un punto de reanálisis",
        ));
    }
    Ok(())
}

/// Con `InvalidInput` también si no existe: `NotFound` queda para «claude.exe no está».
fn not_a_folder(why: io::Error) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        format!("la carpeta de trabajo no es una carpeta: {why}"),
    )
}

/// `CreateProcessW` con la ruta del exe explícita (nunca se busca) en una consola nueva. Devuelve el
/// *handle* del proceso; soltarlo no lo mata.
fn create_console(mut launch: Launch) -> io::Result<OwnedHandle> {
    let exe = to_wide(OsStr::new(&launch.exe))?;
    let cwd = to_wide(OsStr::new(&launch.cwd))?;
    let startup = STARTUPINFOW {
        cb: to_u32(size_of::<STARTUPINFOW>())?,
        ..STARTUPINFOW::default()
    };
    let mut info = PROCESS_INFORMATION::default();
    // SAFETY: `exe`, `cwd` y `command_line` terminan en NUL y viven durante la llamada
    // (`command_line` es escribible, como exige la API); `env` es un bloque Unicode con doble NUL;
    // sin atributos de seguridad; `bInheritHandles` es FALSE; `startup` e `info` son válidos.
    let ok = unsafe {
        CreateProcessW(
            exe.as_ptr(),
            launch.command_line.as_mut_ptr(),
            ptr::null(),
            ptr::null(),
            0,
            CREATE_NEW_CONSOLE | CREATE_UNICODE_ENVIRONMENT,
            launch.env.as_ptr().cast(),
            cwd.as_ptr(),
            &startup,
            &mut info,
        )
    };
    if ok == 0 {
        return Err(last_error("CreateProcessW"));
    }
    // El proceso ya corre: los dos *handles* se adoptan para cerrarlos.
    drop(adopt_handle(info.hThread));
    adopt_handle(info.hProcess)
        .ok_or_else(|| io::Error::other("CreateProcessW no devolvió el handle del proceso"))
}

#[cfg(test)]
mod tests {
    use std::fs::OpenOptions;
    use std::time::Duration;

    use super::*;
    use crate::wait_process;

    const ID: &str = "0b9e5a52-7c1d-4f4e-9a3b-1c2d3e4f5a6b";
    const SHARING_VIOLATION: i32 = 32;

    /// Un perfil de mentira con `.local\bin` y, si se pide, un archivo ahí.
    fn profile(file: Option<&str>) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("tempdir");
        let bin = dir.path().join(".local").join("bin");
        std::fs::create_dir_all(&bin).expect("bin");
        if let Some(name) = file {
            std::fs::write(bin.join(name), b"no soy un exe").expect("archivo");
        }
        let exe = bin.join("claude.exe");
        (dir, exe)
    }

    fn no_env(_: &str) -> Option<OsString> {
        None
    }

    /// El `verify` de las pruebas que no miran la firma.
    fn trusted(_: &File) -> ClaudeSig {
        ClaudeSig::Trusted
    }

    /// El error de `launch_in` cuando no debe llegar a crear nada.
    fn refused(profile: &Path, cwd: &Path) -> io::Error {
        launch_in(
            profile,
            &[],
            cwd,
            &no_env,
            trusted,
            ClaudeSig::Trusted,
            |l| -> io::Result<()> { panic!("se iba a lanzar {}", l.exe.display()) },
        )
        .expect_err("se rechaza")
    }

    #[test]
    fn only_the_exact_exe_of_the_profile_is_launched() {
        // Ni un `.cmd` en su sitio ni un `claude.exe` plantado en la carpeta del proyecto.
        let (dir, _) = profile(Some("claude.cmd"));
        let work = tempfile::tempdir().expect("tempdir");
        std::fs::write(work.path().join("claude.exe"), b"plantado").expect("plantado");
        assert_eq!(
            refused(dir.path(), work.path()).kind(),
            io::ErrorKind::NotFound
        );
        let (dir, exe) = profile(None);
        std::fs::create_dir(&exe).expect("claude.exe es una carpeta");
        // Win32 no abre una carpeta sin `BACKUP_SEMANTICS`: acceso denegado.
        assert_eq!(
            refused(dir.path(), work.path()).kind(),
            io::ErrorKind::PermissionDenied
        );
    }

    #[test]
    fn the_working_folder_must_be_a_local_real_directory() {
        let (dir, _) = profile(Some("claude.exe"));
        let work = tempfile::tempdir().expect("tempdir");
        let file = work.path().join("a.txt");
        std::fs::write(&file, b"x").expect("archivo");
        for bad in [
            file,
            work.path().join("no-existe"),
            PathBuf::from(r"\\srv\recurso"),
            PathBuf::from("//srv/recurso"),
            PathBuf::from(r"\\?\C:\Windows"),
            PathBuf::from(r"\\.\C:\Windows"),
            PathBuf::from("relativa"),
            PathBuf::from("C:relativa"),
        ] {
            let err = refused(dir.path(), &bad);
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{bad:?}: {err}");
        }
    }

    #[test]
    fn launches_the_profile_exe_in_the_folder_and_holds_it_meanwhile() {
        let (dir, exe) = profile(Some("claude.exe"));
        let work = tempfile::tempdir().expect("tempdir");
        let cwd = work.path().join("pro; yecto con espacios");
        std::fs::create_dir(&cwd).expect("carpeta");
        std::fs::write(cwd.join("claude.exe"), b"plantado").expect("plantado");
        let cwd = PathBuf::from(format!(r"{}\", cwd.display()));
        let args = ["--resume", ID].map(OsString::from);
        let got = launch_in(
            dir.path(),
            &args,
            &cwd,
            &no_env,
            trusted,
            ClaudeSig::Trusted,
            |l| {
                assert_eq!(l.exe, exe);
                assert_eq!(l.cwd.as_os_str(), cwd.as_os_str());
                let line = String::from_utf16(&l.command_line).expect("UTF-16");
                assert_eq!(line, format!("\"{}\" --resume {ID}\0", exe.display()));
                let write = OpenOptions::new()
                    .write(true)
                    .open(&exe)
                    .expect_err("retenido: no se escribe");
                assert_eq!(write.raw_os_error(), Some(SHARING_VIOLATION), "{write}");
                std::fs::remove_file(&exe).expect_err("retenido: no se borra");
                Ok(7)
            },
        );
        assert_eq!(got.expect("se lanza"), 7);
        std::fs::remove_file(&exe).expect("ya suelto");
    }

    #[test]
    fn a_failed_creation_is_an_error() {
        let (dir, _) = profile(Some("claude.exe"));
        let got = launch_in(
            dir.path(),
            &[],
            dir.path(),
            &no_env,
            trusted,
            ClaudeSig::Trusted,
            |_| Err::<(), _>(io::Error::from(io::ErrorKind::PermissionDenied)),
        );
        assert_eq!(
            got.expect_err("falla").kind(),
            io::ErrorKind::PermissionDenied
        );
    }

    #[test]
    fn the_terminal_gets_a_closed_list_of_variables() {
        let (dir, _) = profile(Some("claude.exe"));
        let lookup = |name: &str| Some(OsString::from(format!("de-{name}")));
        let block = launch_in(
            dir.path(),
            &[],
            dir.path(),
            &lookup,
            trusted,
            ClaudeSig::Trusted,
            |l| Ok(l.env),
        )
        .expect("se lanza");
        let text = String::from_utf16(&block).expect("UTF-16");
        let vars: Vec<&str> = text.split('\0').filter(|v| !v.is_empty()).collect();
        let mut names: Vec<&str> = vars
            .iter()
            .map(|v| v.split_once('=').expect("NOMBRE=valor").0)
            .collect();
        names.sort_unstable();
        let mut want: Vec<&str> = TERMINAL_VARS.to_vec();
        want.extend(["USERPROFILE", "NoDefaultCurrentDirectoryInExePath"]);
        want.sort_unstable();
        assert_eq!(names, want);
        for forbidden in ["KEY", "TOKEN", "SECRET", "ORT_"] {
            assert!(!names.iter().any(|n| n.to_uppercase().contains(forbidden)));
        }
        // El perfil es el de la API de carpetas conocidas, no el del entorno.
        let profile_var = format!("USERPROFILE={}", dir.path().display());
        assert!(vars.contains(&profile_var.as_str()), "{vars:?}");
        assert!(vars.contains(&"NoDefaultCurrentDirectoryInExePath=1"));
        assert!(vars.contains(&"PATH=de-PATH"));
    }

    #[test]
    fn launch_refuses_when_signature_differs_from_approved() {
        // Lo que se aprobó era `Trusted` y el exe retenido ya no lo es (o al revés): no se lanza nada.
        for (found, approved) in [
            (ClaudeSig::Unsigned, ClaudeSig::Trusted),
            (ClaudeSig::OtherSigner, ClaudeSig::Trusted),
            (ClaudeSig::Invalid, ClaudeSig::Unsigned),
            (ClaudeSig::Unknown, ClaudeSig::Trusted),
            (ClaudeSig::Trusted, ClaudeSig::Unsigned),
        ] {
            let (dir, _) = profile(Some("claude.exe"));
            let created = std::cell::Cell::new(false);
            let got = launch_in(
                dir.path(),
                &[],
                dir.path(),
                &no_env,
                |_| found,
                approved,
                |_| {
                    created.set(true);
                    Ok(())
                },
            );
            let err = got.expect_err(&format!("hallada {found:?}, aprobada {approved:?}"));
            assert_eq!(
                err.kind(),
                io::ErrorKind::InvalidData,
                "{found:?}/{approved:?}"
            );
            assert!(
                !created.get(),
                "se creó el proceso con {found:?}/{approved:?}"
            );
        }
    }

    #[test]
    fn launch_goes_when_signature_matches() {
        // También una firma dudosa: lo aprobado por el usuario era justo eso.
        for sig in [
            ClaudeSig::Trusted,
            ClaudeSig::Unsigned,
            ClaudeSig::Invalid,
            ClaudeSig::OtherSigner,
            ClaudeSig::Unknown,
        ] {
            let (dir, _) = profile(Some("claude.exe"));
            let got = launch_in(
                dir.path(),
                &[],
                dir.path(),
                &no_env,
                |_| sig,
                sig,
                |_| Ok(5),
            );
            assert_eq!(got.expect("se lanza"), 5, "{sig:?}");
        }
    }

    #[test]
    fn verify_runs_on_held_handle_after_open() {
        let (dir, exe) = profile(Some("claude.exe"));
        let calls = std::cell::Cell::new(0);
        let got = launch_in(
            dir.path(),
            &[],
            dir.path(),
            &no_env,
            |held: &File| {
                calls.set(calls.get() + 1);
                // El mismo archivo, ya retenido: nadie lo escribe entre la firma y el lanzamiento.
                let write = OpenOptions::new()
                    .write(true)
                    .open(&exe)
                    .expect_err("retenido: no se escribe");
                assert_eq!(write.raw_os_error(), Some(SHARING_VIOLATION), "{write}");
                // Y es de verdad el handle del exe, no otro.
                let len = held.metadata().expect("metadatos").len();
                assert_eq!(len, b"no soy un exe".len() as u64);
                ClaudeSig::Trusted
            },
            ClaudeSig::Trusted,
            |_| Ok(()),
        );
        got.expect("se lanza");
        assert_eq!(calls.get(), 1, "verify se llama una sola vez");
    }

    #[test]
    #[ignore = "PC real: `mklink /J` falla en Wine 10; una unión de verdad solo está en Windows"]
    fn a_junction_anywhere_in_the_path_of_the_exe_is_refused() {
        let (real, _) = profile(Some("claude.exe"));
        let dir = tempfile::tempdir().expect("tempdir");
        let link = dir.path().join(".local");
        crate::elevate::tests::make_junction(&link, &real.path().join(".local"));
        assert_eq!(
            refused(dir.path(), real.path()).kind(),
            io::ErrorKind::PermissionDenied
        );
    }

    const STAND_IN: &str = "stand_in.txt";

    /// El `claude.exe` de la prueba real: una copia de este binario. Con otro nombre no hace nada.
    #[test]
    #[ignore = "PC: abre una terminal y lanza un ejecutable de prueba"]
    fn claude_stand_in() {
        let exe = std::env::current_exe().expect("exe");
        if !exe.file_name().is_some_and(|n| n == "claude.exe") {
            return;
        }
        let mut out = vec![std::env::current_dir().expect("cwd").display().to_string()];
        out.extend(std::env::args().skip(1));
        std::fs::write(STAND_IN, out.join("\n")).expect("escribir");
    }

    #[test]
    #[ignore = "PC: abre una terminal y lanza un ejecutable de prueba"]
    fn a_real_console_runs_the_profile_exe_in_the_folder_with_its_arguments() {
        let (dir, exe) = profile(None);
        std::fs::copy(std::env::current_exe().expect("exe"), &exe).expect("copiar");
        let work = tempfile::tempdir().expect("tempdir");
        let cwd = work.path().join("pro; yecto con espacios");
        std::fs::create_dir(&cwd).expect("carpeta");
        // Si se buscara en la carpeta de trabajo, se ejecutaría este y no habría `stand_in.txt`.
        std::fs::write(cwd.join("claude.exe"), b"plantado").expect("plantado");
        let given = PathBuf::from(format!(r"{}\", cwd.display()));
        let args = [
            "--exact",
            "console::tests::claude_stand_in",
            "--ignored",
            "--",
            "--resume",
            ID,
            "a;b",
            r#"con "comillas" y espacios"#,
            r"barra final con espacio\",
        ]
        .map(OsString::from);
        let lookup = |n: &str| std::env::var_os(n);
        // El sustituto no está firmado: se autoriza tal cual es.
        let process = launch_in(
            dir.path(),
            &args,
            &given,
            &lookup,
            crate::authenticode::verify,
            ClaudeSig::Unsigned,
            create_console,
        )
        .expect("lanza");
        assert_eq!(
            wait_process(&process, Duration::from_secs(30)).expect("termina"),
            0
        );
        let text = std::fs::read_to_string(cwd.join(STAND_IN)).expect("el sustituto escribió");
        let mut lines = text.lines();
        let ran_in = PathBuf::from(lines.next().expect("cwd"));
        assert_eq!(
            crate::final_path(&ran_in).expect("final"),
            crate::final_path(&cwd).expect("final")
        );
        let got: Vec<OsString> = lines.map(OsString::from).collect();
        assert_eq!(got, args);
    }
}
