#![cfg(unix)]
#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje
#![allow(clippy::disallowed_methods)] // lanzar el binario bajo prueba es la prueba, no `run_command`

//! #110 (W1-T8, ADR-77): el lanzador de consola `dayana-com` (en Windows se instala como `dayana.com`).
//! Es un programa de consola que lanza a su HERMANO `dayana` (`dayana.exe` en Windows) en su misma
//! carpeta, ESPERA a que termine y reenvía argumentos, entorno, stdio y código de salida. Así,
//! `dayana.com --text` en PowerShell espera, cosa que el exe GUI (ADR-77) no hace.
//!
//! Contrato que fijan estas pruebas:
//! - el hermano se busca SOLO junto al propio ejecutable (`current_exe`): ni `PATH` ni la carpeta de trabajo;
//! - los argumentos viajan tal cual (`args_os`), sin shell ni reinterpretación;
//! - sale con el código del hijo; si el hijo muere por una señal, con `128 + señal`;
//! - si no puede lanzar al hermano (falta, o es una carpeta), avisa por stderr y sale con 127.
//!
//! El «hermano» de las pruebas es `/bin/sh` enlazado como `dayana` en una carpeta propia: el script entra
//! por los argumentos (`-c '…' sh <args>`) y así no se escribe ningún ejecutable (evita `ETXTBSY`). El
//! lanzador va como enlace duro dentro de `CARGO_TARGET_TMPDIR` (mismo disco que `target`), para que su
//! `current_exe` caiga en esa carpeta. En Windows se prueba a mano en el PC (G3): `dayana.com --text`.

use std::ffi::OsStr;
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

/// Código de salida cuando no se pudo lanzar al hermano (como «orden no encontrada» de las shells).
const EXIT_NO_SIBLING: i32 = 127;

/// Carpeta nueva con el lanzador dentro (enlace duro al binario de la compilación), sin hermano todavía.
fn dir_with_launcher() -> (tempfile::TempDir, PathBuf) {
    // Cargo compila `src/bin/dayana-com.rs` antes de las pruebas de integración y da su ruta.
    let built = env!("CARGO_BIN_EXE_dayana-com");
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("tempdir");
    let launcher = dir.path().join("dayana-com");
    std::fs::hard_link(built, &launcher).expect("enlace duro del lanzador");
    (dir, launcher)
}

/// Como `dir_with_launcher`, con `/bin/sh` enlazado como el hermano `dayana`.
fn rig() -> (tempfile::TempDir, PathBuf) {
    let (dir, launcher) = dir_with_launcher();
    symlink("/bin/sh", dir.path().join("dayana")).expect("hermano falso");
    (dir, launcher)
}

/// Lanza `launcher` con `args`, `stdin` por la tubería y todo capturado.
fn run(launcher: &Path, args: &[&OsStr], stdin: &[u8]) -> Output {
    let mut child = Command::new(launcher)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("lanzar el lanzador");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(stdin)
        .expect("escribir stdin");
    child.wait_with_output().expect("esperar")
}

/// `sh -c <script> sh <extra…>`: lo que recibe el hermano falso.
fn sh(script: &str, extra: &[&OsStr]) -> Vec<std::ffi::OsString> {
    let mut v: Vec<std::ffi::OsString> = vec!["-c".into(), script.into(), "sh".into()];
    v.extend(extra.iter().map(|s| (*s).to_owned()));
    v
}

fn run_sh(launcher: &Path, script: &str, extra: &[&OsStr], stdin: &[u8]) -> Output {
    let args = sh(script, extra);
    let refs: Vec<&OsStr> = args.iter().map(std::ffi::OsString::as_os_str).collect();
    run(launcher, &refs, stdin)
}

#[test]
fn arguments_arrive_exactly_as_given() {
    let (_dir, launcher) = rig();
    let extra: Vec<&OsStr> = [
        "--text",
        "con espacio",
        "",
        "\"comillas\" y 'simples'",
        "a;b && c | d",
        "ñandú 🙂",
        "--",
        "$HOME",
    ]
    .iter()
    .map(OsStr::new)
    .collect();
    let out = run_sh(&launcher, r#"printf '%s\n' "$@""#, &extra, b"");
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(
        String::from_utf8(out.stdout).expect("utf8"),
        "--text\ncon espacio\n\n\"comillas\" y 'simples'\na;b && c | d\nñandú 🙂\n--\n$HOME\n",
        "cada argumento, uno por línea, sin tocar (el vacío incluido)"
    );
}

#[test]
fn a_non_utf8_argument_is_not_lost_or_altered() {
    let (_dir, launcher) = rig();
    let raw = OsStr::from_bytes(b"\xff\xfe-x");
    let out = run_sh(&launcher, r#"printf '%s' "$1""#, &[raw], b"");
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(out.stdout, b"\xff\xfe-x");
}

#[test]
fn the_exit_code_of_the_child_is_the_launchers() {
    let (_dir, launcher) = rig();
    for code in [0, 1, 4, 7, 255] {
        let out = run_sh(&launcher, &format!("exit {code}"), &[], b"");
        assert_eq!(out.status.code(), Some(code), "con `exit {code}`: {out:?}");
    }
}

/// El motivo del lanzador (#110): que la terminal espere. Si volviera antes que el hijo, PowerShell
/// mezclaría su prompt con la salida.
#[test]
fn it_waits_for_the_child_to_finish() {
    let (_dir, launcher) = rig();
    let start = Instant::now();
    let out = run_sh(&launcher, "sleep 0.6; echo listo", &[], b"");
    assert!(
        start.elapsed() >= Duration::from_millis(550),
        "salió en {:?}, antes de que acabara el hijo",
        start.elapsed()
    );
    assert_eq!(out.stdout, b"listo\n");
}

#[test]
fn stdin_stdout_and_stderr_are_forwarded_separately() {
    let (_dir, launcher) = rig();
    let out = run_sh(
        &launcher,
        r#"read l; echo "sale:$l"; echo "error:$l" >&2; exit 3"#,
        &[],
        b"hola\n",
    );
    assert_eq!(out.status.code(), Some(3));
    assert_eq!(out.stdout, b"sale:hola\n");
    assert_eq!(out.stderr, b"error:hola\n");
}

#[test]
fn the_environment_is_inherited() {
    let (_dir, launcher) = rig();
    let args = sh(r#"printf '%s' "$DAYANA_PRUEBA_LANZADOR""#, &[]);
    let out = Command::new(&launcher)
        .args(&args)
        .env("DAYANA_PRUEBA_LANZADOR", "valor")
        .output()
        .expect("lanzar");
    assert_eq!(out.stdout, b"valor");
}

/// Un hijo muerto por una señal no puede parecer un éxito (ni quedar sin código).
#[test]
fn a_child_killed_by_a_signal_is_a_failure() {
    let (_dir, launcher) = rig();
    let out = run_sh(&launcher, "kill -9 $$", &[], b"");
    assert_eq!(out.status.code(), Some(128 + 9), "{out:?}");
}

#[test]
fn a_missing_sibling_fails_with_127_and_says_which() {
    let (dir, launcher) = dir_with_launcher();
    let out = run(&launcher, &[OsStr::new("--text")], b"");
    assert_eq!(out.status.code(), Some(EXIT_NO_SIBLING), "{out:?}");
    assert!(out.stdout.is_empty(), "nada por stdout");
    let err = String::from_utf8(out.stderr).expect("utf8");
    assert!(
        err.contains(&*dir.path().join("dayana").to_string_lossy()),
        "el aviso debe nombrar la ruta del hermano que busca: {err:?}"
    );
}

#[test]
fn a_sibling_that_cannot_run_fails_with_127() {
    let (dir, launcher) = dir_with_launcher();
    std::fs::create_dir(dir.path().join("dayana")).expect("carpeta con el nombre del hermano");
    let out = run(&launcher, &[], b"");
    assert_eq!(out.status.code(), Some(EXIT_NO_SIBLING), "{out:?}");
    assert!(!out.stderr.is_empty(), "debe avisar por stderr");
}

/// Seguridad: el hermano NO se busca en `PATH` ni en la carpeta de trabajo (quien lance el lanzador no
/// debe poder suplantar al exe de Program Files dejando un `dayana` en otro sitio).
#[test]
fn the_sibling_is_never_looked_up_in_path_or_cwd() {
    use std::os::unix::fs::PermissionsExt;
    let (_dir, launcher) = dir_with_launcher();
    let decoy = tempfile::tempdir().expect("señuelo");
    let marker = decoy.path().join("ejecutado");
    let script = decoy.path().join("dayana");
    std::fs::write(
        &script,
        format!("#!/bin/sh\ntouch '{}'\n", marker.display()),
    )
    .expect("señuelo");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let out = Command::new(&launcher)
        .current_dir(decoy.path())
        .env("PATH", decoy.path())
        .output()
        .expect("lanzar");
    assert_eq!(out.status.code(), Some(EXIT_NO_SIBLING), "{out:?}");
    assert!(!marker.exists(), "se ejecutó el `dayana` del señuelo");
}
