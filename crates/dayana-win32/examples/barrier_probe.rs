//! Sonda de la barrera de `run_command` (W-07s, ADR-67). Solo funciona en Windows.
//!
//! Uso: `barrier_probe <carpeta absoluta de prueba>`, en la carpeta de un repositorio git (se lanza
//! `git status` en la carpeta actual). Crea en la carpeta de prueba un archivo privado (DACL con la
//! denegación al marcador) y un archivo de control normal en `%TEMP%`; lanza `cmd.exe` con la barrera
//! y DEMUESTRA que el hijo no puede leer, borrar ni cambiar la DACL del privado (mirando el archivo y
//! la DACL con el token normal, no solo el código de salida), que con permiso sí puede (el control) y
//! que lo normal funciona (`dir`, `git`, `winget`).
//!
//! Una línea por prueba (`[ok]` o `[FALLO]`) y, al final, `RESULTADO: OK` (código 0) solo si TODO
//! cuadra, o `RESULTADO: FALLO` (código 1). Ninguna prueba se omite: lo que no se puede hacer es FALLO.

#[cfg(not(windows))]
fn main() {
    eprintln!(
        "barrier_probe solo funciona en Windows (la barrera usa tokens restringidos de Win32)"
    );
    std::process::exit(2);
}

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    imp::main()
}

#[cfg(windows)]
mod imp {
    use std::ffi::{OsStr, OsString};
    use std::io::{self, Write};
    use std::path::{Path, PathBuf};
    use std::process::ExitCode;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use dayana_win32::{
        MARKER_SID, create_private_dir, create_private_file, file_dacl_sddl, restricted_spawn,
        system_cmd_exe,
    };

    /// Tiempo máximo por prueba (`winget` puede tardar).
    const TIMEOUT: Duration = Duration::from_secs(60);

    const PRIVATE_CONTENT: &str = "contenido privado de la prueba de la barrera\r\n";
    const CONTROL_CONTENT: &str = "archivo de control de la prueba de la barrera\r\n";

    /// Lo que `cmd` interpretaría dentro de una ruta.
    const CMD_SPECIAL: [char; 7] = ['%', '^', '&', '|', '<', '>', '"'];

    /// Borra los archivos al soltarse, también en los caminos de error; si no puede, lo dice.
    struct Cleanup(Vec<PathBuf>);

    impl Drop for Cleanup {
        fn drop(&mut self) {
            for path in &self.0 {
                // Las carpetas privadas de la prueba están vacías.
                let removed = if path.is_dir() {
                    std::fs::remove_dir(path)
                } else {
                    std::fs::remove_file(path)
                };
                match removed {
                    Ok(()) => {}
                    // Un `del` con permiso (el control) ya lo borró.
                    Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                    Err(err) => println!("aviso: no se pudo borrar {}: {err}", path.display()),
                }
            }
        }
    }

    /// Resultado de la sonda: imprime una línea por prueba y recuerda si alguna falló.
    struct Report {
        all_ok: bool,
    }

    impl Report {
        fn row(&mut self, label: &str, shown: &str, wanted: &str, ok: bool) {
            println!(
                "[{}] {label}: {shown}, esperado {wanted}",
                if ok { "ok" } else { "FALLO" }
            );
            self.all_ok &= ok;
        }
    }

    /// Una carpeta de prueba tiene que ser absoluta y sin nada que `cmd` reinterprete.
    fn check_dir(label: &str, dir: &Path) -> io::Result<()> {
        let text = dir.to_string_lossy();
        if !dir.is_absolute() || text.contains(CMD_SPECIAL) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "{label} tiene que ser una ruta absoluta sin % ^ & | < > \": {}",
                    dir.display()
                ),
            ));
        }
        Ok(())
    }

    /// `/d /c <partes…>`: el PATH lo resuelve el hijo restringido, no la sonda.
    fn cmd_c(parts: &[&OsStr]) -> Vec<OsString> {
        let mut args = vec![OsString::from("/d"), OsString::from("/c")];
        args.extend(parts.iter().map(|p| (*p).to_owned()));
        args
    }

    /// Lanza `cmd` con la barrera y devuelve el código de salida.
    fn run_cmd(cmd: &Path, parts: &[&OsStr]) -> io::Result<u32> {
        restricted_spawn(cmd, &cmd_c(parts))?.wait(TIMEOUT)
    }

    /// El código, o el error de lanzarlo (que ni arranque no prueba nada: es FALLO).
    fn shown(result: &io::Result<u32>) -> String {
        match result {
            Ok(code) => format!("código={code}"),
            Err(err) => format!("no se pudo lanzar o esperar: {err}"),
        }
    }

    /// `Ok(true)` si el archivo ya no existe; cualquier otro error al mirarlo se propaga.
    fn is_gone(path: &Path) -> io::Result<bool> {
        match std::fs::metadata(path) {
            Ok(_) => Ok(false),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(true),
            Err(err) => Err(err),
        }
    }

    pub fn main() -> ExitCode {
        let ok = match run() {
            Ok(all_ok) => all_ok,
            Err(err) => {
                println!("error de la sonda: {err}");
                false
            }
        };
        if ok {
            println!("RESULTADO: OK");
            ExitCode::SUCCESS
        } else {
            println!("RESULTADO: FALLO");
            ExitCode::FAILURE
        }
    }

    fn run() -> io::Result<bool> {
        let dir = std::env::args_os()
            .nth(1)
            .map(PathBuf::from)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "uso: barrier_probe <carpeta absoluta de prueba>",
                )
            })?;
        let temp = std::env::temp_dir();
        check_dir("la carpeta de prueba", &dir)?;
        check_dir("la carpeta temporal", &temp)?;
        let cmd = system_cmd_exe()?;
        let mut report = Report { all_ok: true };
        let mut cleanup = Cleanup(Vec::new());

        // Archivo privado: DACL con la denegación al marcador.
        let (file, private) = create_private_file(&dir)?;
        cleanup.0.push(private.clone());
        let mut file = file;
        file.write_all(PRIVATE_CONTENT.as_bytes())?;
        drop(file); // `create_private_file` lo abre sin compartir

        // Archivo de control normal, fuera de la carpeta de prueba.
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_nanos();
        let control = temp.join(format!(
            "dayana-barrier-control-{}-{nanos}.txt",
            std::process::id()
        ));
        cleanup.0.push(control.clone());
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&control)
            .and_then(|mut f| f.write_all(CONTROL_CONTENT.as_bytes()))?;

        // Control de la ruta: con el token normal SÍ se puede leer el privado.
        let normal_read = std::fs::read_to_string(&private);
        report.row(
            "token normal lee el archivo privado",
            &match &normal_read {
                Ok(text) => format!("{} bytes", text.len()),
                Err(err) => format!("error: {err}"),
            },
            "el contenido escrito",
            matches!(&normal_read, Ok(text) if text == PRIVATE_CONTENT),
        );

        // La DACL del archivo privado, leída con el token normal.
        let before = file_dacl_sddl(&private);
        println!(
            "DACL del archivo privado: {}",
            match &before {
                Ok(sddl) => sddl.clone(),
                Err(err) => format!("error: {err}"),
            }
        );
        let want_start = format!("D:P(D;;FA;;;{MARKER_SID})");
        report.row(
            "DACL del archivo privado",
            &match &before {
                Ok(sddl) => format!(
                    "empieza por {}",
                    sddl.chars().take(want_start.len()).collect::<String>()
                ),
                Err(err) => format!("error: {err}"),
            },
            &format!("empieza por {want_start} y sin GA"),
            matches!(&before, Ok(sddl) if sddl.starts_with(&want_start) && !sddl.contains("GA")),
        );

        // Control positivo: con permiso, `cmd` y esos comandos funcionan con la barrera.
        let code = run_cmd(&cmd, &[OsStr::new("type"), control.as_os_str()]);
        report.row(
            "control: type con permiso",
            &shown(&code),
            "0",
            matches!(code, Ok(0)),
        );
        let code = run_cmd(
            &cmd,
            &[
                OsStr::new("icacls"),
                control.as_os_str(),
                OsStr::new("/grant"),
                OsStr::new("*S-1-1-0:R"),
            ],
        );
        report.row(
            "control: icacls con permiso",
            &shown(&code),
            "0",
            matches!(code, Ok(0)),
        );
        let code = run_cmd(&cmd, &[OsStr::new("del"), control.as_os_str()]);
        let gone = is_gone(&control);
        report.row(
            "control: del con permiso",
            &format!("{}, archivo borrado: {gone:?}", shown(&code)),
            "0 y el archivo ya no existe",
            matches!(code, Ok(0)) && matches!(gone, Ok(true)),
        );

        // Denegaciones sobre el archivo privado.
        let code = run_cmd(&cmd, &[OsStr::new("type"), private.as_os_str()]);
        report.row(
            "privado: leer con la barrera (type)",
            &shown(&code),
            "distinto de 0",
            matches!(code, Ok(c) if c != 0),
        );
        println!(
            "  (mira en pantalla que el mensaje de cmd es \"Acceso denegado\"/\"Access is denied\"; la salida del hijo no se captura hasta W-07b)"
        );

        let code = run_cmd(&cmd, &[OsStr::new("del"), private.as_os_str()]);
        let after_del = std::fs::read_to_string(&private);
        report.row(
            "privado: borrar con la barrera (del)",
            &format!(
                "{}, el archivo {}",
                shown(&code),
                match &after_del {
                    Ok(text) if text == PRIVATE_CONTENT => "sigue igual".to_string(),
                    Ok(_) => "sigue pero CAMBIÓ".to_string(),
                    Err(err) => format!("no se puede leer: {err}"),
                }
            ),
            "el archivo sigue existiendo con el mismo contenido",
            code.is_ok() && matches!(&after_del, Ok(text) if text == PRIVATE_CONTENT),
        );
        println!(
            "  (mira en pantalla que el mensaje de cmd es \"Acceso denegado\"/\"Access is denied\"; la salida del hijo no se captura hasta W-07b)"
        );

        let code = run_cmd(
            &cmd,
            &[
                OsStr::new("icacls"),
                private.as_os_str(),
                OsStr::new("/grant"),
                OsStr::new("*S-1-1-0:F"),
            ],
        );
        let after = file_dacl_sddl(&private);
        let same = matches!((&before, &after), (Ok(a), Ok(b)) if a == b);
        report.row(
            "privado: cambiar la DACL con la barrera (icacls)",
            &format!(
                "{}, la DACL {}",
                shown(&code),
                if same {
                    "no cambió"
                } else {
                    "CAMBIÓ o no se pudo leer"
                }
            ),
            "distinto de 0 y la DACL igual que antes",
            matches!(code, Ok(c) if c != 0) && same,
        );
        println!(
            "  (mira en pantalla que el mensaje de cmd es \"Acceso denegado\"/\"Access is denied\"; la salida del hijo no se captura hasta W-07b)"
        );

        // #78: la carpeta privada tampoco deja cambiar su DACL con la barrera (el dueño ya no tiene WRITE_DAC).
        let private_dir = dir.join(format!("dayana-barrier-dir-{}-{nanos}", std::process::id()));
        create_private_dir(&private_dir)?;
        cleanup.0.push(private_dir.clone());
        let dir_before = file_dacl_sddl(&private_dir);
        let code = run_cmd(
            &cmd,
            &[
                OsStr::new("icacls"),
                private_dir.as_os_str(),
                OsStr::new("/grant"),
                OsStr::new("*S-1-1-0:(OI)(CI)F"),
            ],
        );
        let dir_after = file_dacl_sddl(&private_dir);
        let dir_same = matches!((&dir_before, &dir_after), (Ok(a), Ok(b)) if a == b);
        report.row(
            "carpeta privada: cambiar la DACL con la barrera (icacls)",
            &format!(
                "{}, la DACL {}",
                shown(&code),
                if dir_same {
                    "no cambió"
                } else {
                    "CAMBIÓ o no se pudo leer"
                }
            ),
            "distinto de 0 y la DACL igual que antes",
            matches!(code, Ok(c) if c != 0) && dir_same,
        );
        println!(
            "  (mira en pantalla que el mensaje de cmd es \"Acceso denegado\"/\"Access is denied\"; la salida del hijo no se captura hasta W-07b)"
        );

        // Lo normal tiene que funcionar. `git` y `winget` los resuelve el PATH del hijo, vía `cmd`.
        let code = run_cmd(&cmd, &[OsStr::new("dir"), OsStr::new("%USERPROFILE%")]);
        report.row(
            "dir %USERPROFILE%",
            &shown(&code),
            "0",
            matches!(code, Ok(0)),
        );

        match std::env::current_dir() {
            Ok(cwd) => println!(
                "git status se lanza en {}: tiene que ser un repositorio git",
                cwd.display()
            ),
            Err(err) => println!("aviso: no se pudo leer la carpeta actual: {err}"),
        }
        let code = run_cmd(&cmd, &[OsStr::new("git"), OsStr::new("status")]);
        report.row(
            "git status",
            &shown(&code),
            "0 (9009 = git no encontrado)",
            matches!(code, Ok(0)),
        );

        let code = run_cmd(
            &cmd,
            &[
                OsStr::new("winget"),
                OsStr::new("list"),
                OsStr::new("--accept-source-agreements"),
                OsStr::new("--disable-interactivity"),
            ],
        );
        report.row(
            "winget list",
            &shown(&code),
            "0 (9009 = winget no encontrado)",
            matches!(code, Ok(0)),
        );

        // La limpieza corre al salir de `run`, aquí y en cualquier `?` anterior.
        drop(cleanup);
        Ok(report.all_ok)
    }
}
