#![allow(
    clippy::expect_used,
    clippy::let_underscore_must_use,
    clippy::disallowed_methods
)]
// Un `dayana` de corta vida que se espera aquí mismo; el cliente puede cortar antes de leer stdin.

//! W-13b-1 (CC-05, RF-05, CLAUDE.md §3.4): `dayana --set-key <proveedor>` y `dayana --init-config`
//! con el binario real, como las llama `install.ps1`. Códigos de salida: 2 uso, administrador o
//! E/S; 3 `config.toml` ya existe; 4 entrada no válida. La clave solo entra por stdin y no sale en
//! stdout, stderr ni en ningún archivo salvo `secrets.toml`.
//!
//! Redirección de rutas: en Linux, con `HOME` (sin `XDG_*`). En Windows las rutas las da el shell
//! (`SHGetKnownFolderPath`, A8) y no se pueden redirigir: aquí solo van las pruebas que no llegan a
//! ellas o que no escriben. Lo que escribe se cubre con las pruebas puras de `src/setup_tests.rs`,
//! que reciben las `Paths`.

use std::io::Write;
use std::process::{Command, Output, Stdio};

const KEY: &str = "fake-key-0123456789";

const GOOD: &str = "provider=vertex deepseek-ai/deepseek-v4.1-flash-maas\n\
provider=nvidia nvidia/nemotron-3.5-lightning-30b-a3b\n\
provider=ai_studio gemini-3.6-flash\n\
vertex_project=mi-proyecto\n\
vertex_location=global\n\
stt=local\n\
ram_total_mb=16000\n";

/// El exe a lanzar. `CARGO_BIN_EXE_dayana` se fija al compilar (en la VPS); en el PC se pasa `DAYANA_EXE`
/// con el exe de allí, y se valida para que un valor malo no acabe en un «No such file» sin nombre.
fn exe_path() -> std::ffi::OsString {
    let exe = pick_exe(std::env::var_os("DAYANA_EXE"), env!("CARGO_BIN_EXE_dayana"));
    exe.unwrap_or_else(|e| panic!("{e}"))
}

fn pick_exe(var: Option<std::ffi::OsString>, built: &str) -> Result<std::ffi::OsString, String> {
    let Some(exe) = var else {
        return Ok(built.into());
    };
    let path = std::path::Path::new(&exe);
    if !(path.is_absolute() && path.is_file()) {
        return Err(format!(
            "DAYANA_EXE debe ser la ruta absoluta de un dayana existente (vale {exe:?}); quítala para usar el exe compilado"
        ));
    }
    // Con la variable definida en la VPS, las pruebas usarían un exe viejo sin avisar.
    eprintln!("setup_cli: usando DAYANA_EXE = {exe:?}");
    Ok(exe)
}

/// El binario con el entorno vacío más lo que pida la prueba y `stdin` como entrada.
fn run(args: &[&str], stdin: &[u8], envs: &[(&str, &std::path::Path)]) -> Output {
    let exe = exe_path();
    let mut child = Command::new(exe)
        .args(args)
        .env_clear()
        .envs(envs.iter().map(|(k, v)| (*k, *v)))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("lanzar dayana");
    let mut input = child.stdin.take().expect("stdin");
    let _ = input.write_all(stdin);
    drop(input);
    child.wait_with_output().expect("esperar")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn assert_silent_about(out: &Output, secret: &str) {
    assert!(
        !text(&out.stdout).contains(secret),
        "stdout lleva el secreto"
    );
    assert!(
        !text(&out.stderr).contains(secret),
        "stderr lleva el secreto"
    );
}

mod exe_env {
    use super::*;

    #[test]
    fn dayana_exe_must_be_an_absolute_existing_file_naming_the_variable() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("dayana-falso");
        std::fs::write(&file, b"").expect("escribir");
        let bad = [
            std::ffi::OsString::new(),
            "dayana-falso".into(),
            dir.path().join("no-existe").into_os_string(),
            dir.path().as_os_str().to_owned(),
        ];
        for value in bad {
            let err = pick_exe(Some(value.clone()), "x").expect_err("debe rechazarla");
            assert!(
                err.contains("DAYANA_EXE") && err.contains("absoluta"),
                "{err}"
            );
        }
        assert_eq!(
            pick_exe(Some(file.clone().into_os_string()), "x"),
            Ok(file.into_os_string())
        );
        assert_eq!(pick_exe(None, "construido"), Ok("construido".into()));
    }
}

/// Pasa solo en Linux y en Windows: los argumentos mal formados no llegan a ninguna ruta.
mod usage {
    use super::*;

    #[test]
    fn set_key_with_the_key_in_argv_exits_2_and_never_repeats_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        for args in [
            &["--set-key", "vertex", KEY][..],
            &["--set-key", KEY],
            &["--set-key", "VERTEX", KEY],
            &["--set-key", "desconocido"],
            &["--set-key"],
        ] {
            let out = run(args, b"", &[("HOME", dir.path())]);
            assert_eq!(
                out.status.code(),
                Some(2),
                "{args:?}: {}",
                text(&out.stderr)
            );
            assert_silent_about(&out, KEY);
            assert_silent_about(&out, "desconocido");
        }
    }

    /// BAJO 11 de #93: el uso que se imprime es el de estas dos órdenes, no el del demonio.
    #[test]
    fn a_malformed_command_prints_the_usage_of_the_setup_commands() {
        let dir = tempfile::tempdir().expect("tempdir");
        for args in [&["--set-key"][..], &["--init-config", "extra"]] {
            let out = run(args, b"", &[("HOME", dir.path())]);
            let err = text(&out.stderr);
            assert!(
                err.contains("--set-key") && err.contains("--init-config"),
                "{args:?}: {err}"
            );
        }
    }

    /// MEDIO 9 de #93: con la entrada cerrada, `--set-key` lo atiende `setup_if_asked` (en Windows va antes
    /// de `imp::main`). El mensaje es el de la orden (elevado, entrada vacía o E/S), nunca el uso del demonio.
    #[test]
    fn set_key_with_closed_stdin_is_served_by_the_setup_command() {
        let dir = tempfile::tempdir().expect("tempdir");
        let out = run(&["--set-key", "vertex"], b"", &[("HOME", dir.path())]);
        let err = text(&out.stderr);
        assert!(err.starts_with("dayana: "), "{err}");
        // Cada código con su mensaje: 4 es entrada vacía; 2, un token elevado (en Windows, por SSH de administrador).
        let code = out.status.code();
        assert!(
            matches!(
                (
                    code,
                    ["la entrada está vacía", "token elevado"].map(|m| err.contains(m))
                ),
                (Some(4), [true, false]) | (Some(2), [false, true])
            ),
            "{code:?}: {err}"
        );
        assert!(
            !err.contains("uso:"),
            "salió un uso en vez del error de la orden: {err}"
        );
    }

    #[test]
    fn init_config_with_extra_arguments_exits_2() {
        let dir = tempfile::tempdir().expect("tempdir");
        let out = run(&["--init-config", KEY], b"", &[("HOME", dir.path())]);
        assert_eq!(out.status.code(), Some(2), "{}", text(&out.stderr));
        assert_silent_about(&out, KEY);
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use dayana_common::config::{Config, ProviderKind, SttChoice};
    use dayana_common::secrets::Secrets;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};

    /// Un `HOME` de prueba con `~/.config/dayana` ya creada (la crea el instalador).
    fn home() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("tempdir");
        let config = dir.path().join(".config/dayana");
        std::fs::create_dir_all(&config).expect("config");
        std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o700)).expect("chmod");
        (dir, config)
    }

    fn files(dir: &Path) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for entry in std::fs::read_dir(dir).expect("read_dir") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                out.extend(files(&path));
            } else {
                out.push(path);
            }
        }
        out
    }

    #[test]
    fn set_key_stores_the_key_in_a_600_secrets_file_and_prints_nothing() {
        let (home, config) = home();
        let out = run(
            &["--set-key", "vertex"],
            format!("{KEY}\r\n").as_bytes(),
            &[("HOME", home.path())],
        );
        assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
        assert!(
            out.stdout.is_empty() && out.stderr.is_empty(),
            "{}",
            text(&out.stderr)
        );
        let secrets_file = config.join("secrets.toml");
        let mode = std::fs::metadata(&secrets_file)
            .expect("meta")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        let secrets = Secrets::load(&secrets_file).expect("cargar");
        assert_eq!(
            secrets.get(ProviderKind::Vertex).map(|k| k.expose()),
            Some(KEY)
        );
        // En ningún otro archivo (registro, base de datos, configuración...).
        for file in files(home.path()) {
            let bytes = std::fs::read(&file).expect("leer");
            let has_key = bytes.windows(KEY.len()).any(|w| w == KEY.as_bytes());
            assert!(
                !has_key || file == secrets_file,
                "la clave está en {}",
                file.display()
            );
        }
    }

    #[test]
    fn set_key_keeps_the_key_of_another_provider() {
        let (home, config) = home();
        let env = [("HOME", home.path())];
        assert_eq!(
            run(&["--set-key", "groq"], b"fake-groq-0123456789\n", &env)
                .status
                .code(),
            Some(0)
        );
        assert_eq!(
            run(&["--set-key", "nvidia"], b"fake-nvidia-0123456789", &env)
                .status
                .code(),
            Some(0)
        );
        let secrets = Secrets::load(&config.join("secrets.toml")).expect("cargar");
        assert_eq!(
            secrets.get(ProviderKind::Groq).map(|k| k.expose()),
            Some("fake-groq-0123456789")
        );
        assert_eq!(
            secrets.get(ProviderKind::Nvidia).map(|k| k.expose()),
            Some("fake-nvidia-0123456789")
        );
    }

    #[test]
    fn set_key_with_bad_stdin_exits_4_writes_nothing_and_does_not_echo_it() {
        let big = format!("{}\n", "a".repeat(4096));
        for input in ["", "\n", "bad key 123\n", "una\ndos\n", big.as_str()] {
            let (home, config) = home();
            let out = run(
                &["--set-key", "vertex"],
                input.as_bytes(),
                &[("HOME", home.path())],
            );
            assert_eq!(
                out.status.code(),
                Some(4),
                "{:?}: {}",
                &input[..input.len().min(12)],
                text(&out.stderr)
            );
            assert!(!config.join("secrets.toml").exists());
            assert_silent_about(&out, "bad key");
            assert_silent_about(&out, "dos");
        }
    }

    #[test]
    fn init_config_writes_what_was_asked_and_never_touches_the_secrets() {
        let (home, config) = home();
        let out = run(
            &["--init-config"],
            GOOD.replace('\n', "\r\n").as_bytes(),
            &[("HOME", home.path())],
        );
        assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
        let written = std::fs::read_to_string(config.join("config.toml")).expect("config.toml");
        let parsed = Config::parse(&written).expect("válido");
        let kinds: Vec<_> = parsed.providers().iter().map(|p| p.kind).collect();
        assert_eq!(
            kinds,
            [
                ProviderKind::Vertex,
                ProviderKind::Nvidia,
                ProviderKind::AiStudio
            ]
        );
        assert_eq!(
            parsed.providers()[0].project.as_deref(),
            Some("mi-proyecto")
        );
        assert_eq!(parsed.voice().stt, SttChoice::Local);
        assert_eq!(parsed.ram().total_mb, Some(16000));
        assert!(!config.join("secrets.toml").exists());
    }

    #[test]
    fn init_config_with_an_existing_config_exits_3_and_leaves_it_identical() {
        let (home, config) = home();
        let original = b"# lo mio\n[[providers]]\nkind = \"groq\"\nmodel = \"x\"\n";
        std::fs::write(config.join("config.toml"), original).expect("escribir");
        let out = run(
            &["--init-config"],
            GOOD.as_bytes(),
            &[("HOME", home.path())],
        );
        assert_eq!(out.status.code(), Some(3), "{}", text(&out.stderr));
        assert_eq!(
            std::fs::read(config.join("config.toml")).expect("leer"),
            original
        );
    }

    #[test]
    fn init_config_with_a_secret_pasted_by_mistake_exits_4_without_echoing_it() {
        let (home, config) = home();
        for input in [format!("{GOOD}api_key={KEY}\n"), format!("{GOOD}{KEY}\n")] {
            let out = run(
                &["--init-config"],
                input.as_bytes(),
                &[("HOME", home.path())],
            );
            assert_eq!(out.status.code(), Some(4), "{}", text(&out.stderr));
            assert_silent_about(&out, KEY);
            assert!(!config.join("config.toml").exists());
        }
    }
}

/// Windows: no se puede redirigir `Roaming` ni `Local`, así que no se escribe nada. Con `#[ignore]`
/// para el PC: sin administrador (por SSH el token va elevado y el código sería 2) y sin depender de
/// qué haya en las carpetas reales.
#[cfg(windows)]
mod windows {
    use super::*;

    /// Sin `DAYANA_EXE` se lanzaría el exe de la VPS (`CARGO_BIN_EXE_dayana`), que en el PC no existe.
    fn require_exe_env() {
        assert!(
            std::env::var_os("DAYANA_EXE").is_some(),
            "define DAYANA_EXE con la ruta absoluta de dayana.exe del PC"
        );
    }

    #[test]
    #[ignore = "PC, sesión SIN elevar; la entrada mala se rechaza antes de tocar disco; necesita DAYANA_EXE (ruta absoluta de dayana.exe); filtro exacto: setup_cli::windows::set_key_with_bad_stdin_exits_4_without_echoing_it"]
    fn set_key_with_bad_stdin_exits_4_without_echoing_it() {
        require_exe_env();
        for input in ["", "bad key 123\n", "una\ndos\n"] {
            let out = run(&["--set-key", "vertex"], input.as_bytes(), &[]);
            assert_eq!(out.status.code(), Some(4), "{}", text(&out.stderr));
            assert_silent_about(&out, "bad key");
            assert_silent_about(&out, "dos");
        }
    }

    /// Con el token elevado (SSH de administrador) las dos órdenes se niegan sin leer stdin ni tocar nada.
    /// Sin esa sesión escribirían en las carpetas reales: por eso la prueba lo comprueba antes de lanzar nada.
    #[test]
    #[ignore = "PC, sesión ELEVADA (no se puede con la anterior); necesita DAYANA_EXE (ruta absoluta de dayana.exe); filtro exacto: setup_cli::windows::an_elevated_token_is_refused_by_both_commands"]
    fn an_elevated_token_is_refused_by_both_commands() {
        require_exe_env();
        assert!(
            dayana_win32::is_elevated().expect("saber si el token va elevado"),
            "esta prueba exige una sesión elevada: sin ella las órdenes escribirían de verdad"
        );
        for (args, input) in [
            (&["--set-key", "vertex"][..], KEY),
            (&["--init-config"][..], GOOD),
        ] {
            let out = run(args, input.as_bytes(), &[]);
            let err = text(&out.stderr);
            assert_eq!(out.status.code(), Some(2), "{args:?}: {err}");
            assert!(err.contains("token elevado"), "{args:?}: {err}");
            assert_silent_about(&out, KEY);
        }
    }
}
