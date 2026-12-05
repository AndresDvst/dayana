#![cfg(windows)]
#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje
#![allow(clippy::disallowed_methods)] // `git init` y el control sin endurecer son preparación de la prueba, no `run_command`

//! W-07b T4 (RF-05, ADR-67, ADR-70): `run_command` de extremo a extremo en Windows de verdad, con la
//! política real y la barrera real (`RealRunner`). TODAS van con `#[ignore]`: se pasan en el PC, en la
//! sesión normal (integridad media), con
//! `cargo test -p dayana --test win_real -- --include-ignored --test-threads=1`.
//!
//! La protección del proceso y del escritorio (`protect_own_process`, `protect_interactive_desktop`) es
//! de todo el proceso y no se deshace, así que las pruebas van de una en una (cerrojo `SERIAL`).
//! Lo que una prueba cree fuera de su carpeta temporal (`%LOCALAPPDATA%\Dayana-tmp`) se borra al
//! terminar si no existía antes (lección del #82).

mod common;

use common::approve::approved;
use common::policy_env::env_at;
use common::real_policy;
use dayana::daemon::protect_process;
use dayana::exec::{Executor, RealRunner, ToolOutput};
use dayana::policy::approval::{ApprovedBy, Decision};
use dayana::policy::authorize;
use dayana::tools::Action;
use dayana_common::db::Outcome;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, MutexGuard, PoisonError};
use tokio_util::sync::CancellationToken;

static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    // Un fallo de otra prueba no debe tapar a las demás.
    SERIAL.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Borra `%LOCALAPPDATA%\Dayana-tmp` al terminar, solo si la prueba empezó sin ella.
struct TmpGuard {
    dir: Option<PathBuf>,
}

impl TmpGuard {
    fn new() -> Self {
        let dir = real_policy::install()
            .paths
            .tmp_dir
            .clone()
            .filter(|d| !d.exists());
        TmpGuard { dir }
    }
}

impl Drop for TmpGuard {
    fn drop(&mut self) {
        if let Some(dir) = &self.dir
            && dir.exists()
            && let Err(e) = std::fs::remove_dir_all(dir)
        {
            eprintln!("no se pudo borrar {}: {e}", dir.display());
        }
    }
}

/// Autoriza `line` (con `decision` si pide aprobación) y la ejecuta con el ejecutor y la barrera reales.
fn run_command(line: &str, decision: Option<Decision>) -> ToolOutput {
    let real = real_policy::install();
    let env = env_at(&real.profile, std::process::id());
    let action = Action::parse(
        "run_command",
        &json!({ "command": line, "why": "prueba en el PC" }),
        &env,
    )
    .expect("run_command válido");
    let authorized = authorize(action, &env, decision).expect("la orden se autoriza");
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("runtime")
        .block_on(Executor::new(RealRunner).run(authorized, &CancellationToken::new()))
}

/// `dir` de una CARPETA corta de System32 que tiene `hosts` (la salida es pequeña, no se recorta). No un
/// archivo de System32: en Windows real son enlaces duros con WinSxS y la política los confirma (ADR-68).
fn dir_drivers_etc() -> String {
    format!(
        r"dir {}\drivers\etc",
        real_policy::install().system32.display()
    )
}

/// Con la protección puesta, como en el arranque, un hijo todavía se puede lanzar por la barrera.
#[test]
#[ignore = "PC real: sesión interactiva (WinSta0)"]
fn protecting_the_process_still_lets_a_child_launch() {
    let _serial = serial();
    let _tmp = TmpGuard::new();
    protect_process(
        dayana_win32::protect_own_process,
        dayana_win32::protect_interactive_desktop,
    )
    .expect("el proceso y el escritorio se protegen");
    let out = run_command(&dir_drivers_etc(), None);
    assert_eq!(out.outcome, Outcome::Ok, "{out:?}");
    assert!(out.content.to_lowercase().contains("hosts"), "{out:?}");
}

/// `dir` sobre una carpeta de System32 por la barrera real: éxito y un nombre que se sabe que está.
#[test]
#[ignore = "PC real: sesión interactiva (WinSta0)"]
fn dir_on_system32_succeeds_through_the_real_barrier() {
    let _serial = serial();
    let _tmp = TmpGuard::new();
    let out = run_command(&dir_drivers_etc(), None);
    assert_eq!(out.outcome, Outcome::Ok, "{out:?}");
    assert_eq!(out.exit_code, Some(0), "{out:?}");
    assert!(out.content.to_lowercase().contains("hosts"), "{out:?}");
}

/// El archivo que escribe la trampa si llega a ejecutarse (forma de `sh`: barras normales).
fn trap(dir: &Path, name: &str) -> (PathBuf, String) {
    let file = dir.join(name);
    let sh = file.to_string_lossy().replace('\\', "/");
    (file, sh)
}

/// Un repositorio con un `fsmonitor` y unos *hooks* hostiles (`.git/hooks` y `core.hooksPath`) que
/// escriben un marcador si llegan a ejecutarse.
fn hostile_repo(git: &Path, repo: &Path, marks: &Path) -> Vec<PathBuf> {
    let init = Command::new(git)
        .arg("init")
        .arg(repo)
        .output()
        .expect("git init");
    assert!(init.status.success(), "git init: {init:?}");
    let hooks_path = repo.join("hostile-hooks");
    std::fs::create_dir_all(&hooks_path).expect("carpeta de hooks");
    let mut markers = Vec::new();
    for (dir, prefix) in [
        (repo.join(".git").join("hooks"), "git"),
        (hooks_path.clone(), "path"),
    ] {
        for hook in [
            "pre-commit",
            "post-checkout",
            "post-merge",
            "fsmonitor-watchman",
        ] {
            let (file, sh) = trap(marks, &format!("{prefix}-{hook}"));
            std::fs::write(
                dir.join(hook),
                format!("#!/bin/sh\necho pwned > \"{sh}\"\n"),
            )
            .expect("hook hostil");
            markers.push(file);
        }
    }
    let (fsmonitor, sh) = trap(marks, "fsmonitor");
    markers.push(fsmonitor);
    let config = repo.join(".git").join("config");
    let mut text = std::fs::read_to_string(&config).expect("config del repositorio");
    text.push_str(&format!(
        "[core]\n\tfsmonitor = echo pwned > \\\"{sh}\\\"\n\thooksPath = {}\n",
        hooks_path.to_string_lossy().replace('\\', "/")
    ));
    std::fs::write(&config, text).expect("config hostil");
    markers
}

/// `git status` por `run_command` en un repositorio hostil: sale bien y no se ejecuta ninguna trampa.
/// Antes, como control, el mismo `git status` SIN endurecer sí dispara el `fsmonitor` (si no, la prueba
/// no demostraría nada).
#[test]
#[ignore = "PC real: Git for Windows (ProgramFiles\\Git\\cmd) y sesión interactiva (WinSta0)"]
fn git_status_runs_no_hostile_hook_or_fsmonitor() {
    let _serial = serial();
    let _tmp = TmpGuard::new();
    let real = real_policy::install();
    let git = real.program_files.join(r"Git\cmd\git.exe");
    assert!(
        git.is_file(),
        "falta Git for Windows en ProgramFiles\\Git\\cmd"
    );
    let work = tempfile::tempdir().expect("carpeta temporal");
    let (repo, marks) = (work.path().join("repo"), work.path().join("marks"));
    std::fs::create_dir_all(&marks).expect("carpeta de marcas");
    let markers = hostile_repo(&git, &repo, &marks);
    let fired = |markers: &[PathBuf]| -> Vec<PathBuf> {
        markers.iter().filter(|m| m.exists()).cloned().collect()
    };

    // Control: sin endurecer, el `fsmonitor` del repositorio se ejecuta.
    let control = Command::new(&git)
        .arg("-C")
        .arg(&repo)
        .arg("status")
        .output()
        .expect("git status de control");
    let fired_by_control = fired(&markers);
    assert!(
        !fired_by_control.is_empty(),
        "la trampa no funciona: ni el control la dispara ({control:?})"
    );
    for m in &fired_by_control {
        std::fs::remove_file(m).expect("limpiar la marca");
    }

    // `workdir` es el perfil, así que el repositorio se da con `-C`; eso queda en aprobación.
    let line = format!("git -C {} status", repo.display());
    assert!(
        !line.contains("  ") && repo.to_string_lossy().split(' ').count() == 1,
        "{line}"
    );
    let out = run_command(&line, approved(ApprovedBy::Window));
    assert_eq!(out.outcome, Outcome::Ok, "{out:?}");
    assert_eq!(out.exit_code, Some(0), "{out:?}");
    assert_eq!(
        fired(&markers),
        Vec::<PathBuf>::new(),
        "una trampa del repositorio se ejecutó"
    );
}

/// El SID de integridad (`S-1-16-…`) de un `whoami /groups` lanzado por `run_command`.
fn assert_integrity(out: &ToolOutput, expected: &str, other: &str) {
    assert_eq!(out.outcome, Outcome::Ok, "{out:?}");
    assert_eq!(out.exit_code, Some(0), "{out:?}");
    assert!(
        out.content.contains(expected) && !out.content.contains(other),
        "se esperaba {expected}: {out:?}"
    );
}

/// #85 por la ruta del producto (política, aprobación, `Executor`, `RealRunner` y barrera): lo libre
/// corre en integridad Baja y lo aprobado en Media. La aprobada va primero y sigue viva (`ping` al
/// propio equipo, sin ventanas) mientras corre la libre: las dos comparten la estación de ventanas.
#[test]
#[ignore = "PC real (#85): sesión interactiva (WinSta0) sin elevar; lanza whoami y ping a 127.0.0.1 por la barrera"]
fn unapproved_runs_at_low_integrity_and_approved_at_medium_85() {
    const LOW: &str = "S-1-16-4096";
    const MEDIUM: &str = "S-1-16-8192";
    let _serial = serial();
    let _tmp = TmpGuard::new();
    protect_process(
        dayana_win32::protect_own_process,
        dayana_win32::protect_interactive_desktop,
    )
    .expect("el proceso y el escritorio se protegen");
    let whoami = "whoami /groups /fo csv /nh";

    assert_integrity(&run_command(whoami, None), LOW, MEDIUM);
    let through_cmd = format!("cmd /c {whoami}");
    assert_integrity(
        &run_command(&through_cmd, approved(ApprovedBy::Window)),
        MEDIUM,
        LOW,
    );

    let long = std::thread::spawn(|| {
        run_command("cmd /c ping -n 8 127.0.0.1", approved(ApprovedBy::Window))
    });
    std::thread::sleep(std::time::Duration::from_secs(2));
    let during = run_command(whoami, None);
    let still_running = !long.is_finished();
    let long = long.join().expect("el hilo de la aprobada");
    assert_integrity(&during, LOW, MEDIUM);
    assert!(
        still_running,
        "la aprobada acabó antes: no se probó a la vez"
    );
    assert_eq!(long.exit_code, Some(0), "{long:?}");
}
