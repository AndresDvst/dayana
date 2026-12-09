#![cfg(windows)]
#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

//! W-07b T4 (RF-05, ADR-67, ADR-68): en Windows `run_command` se clasifica y se despacha con la política
//! de Windows, no con la lista negra de Linux ni con `bash`. Corre en Wine y sin `#[ignore]`: la política
//! es la real del equipo (carpetas conocidas y `RealResolver`), pero el ejecutor es un doble que apunta
//! lo que recibe, así que no se lanza ningún proceso.
//!
//! La política es de todo el proceso: este binario la instala una vez (`common::real_policy`) y todos sus
//! tests la comparten.

use crate::common;

use common::fake_runner::FakeRunner;
use common::policy_env::env_at;
use common::real_policy;
use dayana::exec::{CmdEnv, CmdMode, Executor};
use dayana::policy::authorize;
use dayana::policy::risk::{PolicyEnv, Reason, Risk, classify};
use dayana::tools::Action;
use dayana_common::db::Outcome;
use serde_json::json;
use tokio_util::sync::CancellationToken;

/// El `run_command` de `line`, ya con la política real instalada.
fn command(line: &str) -> (Action, PolicyEnv) {
    let real = real_policy::install();
    let env = env_at(&real.profile, 1);
    let action = Action::parse(
        "run_command",
        &json!({ "command": line, "why": "prueba" }),
        &env,
    )
    .expect("run_command válido");
    (action, env)
}

/// `dir` sobre System32, que existe en Windows y en Wine.
fn dir_system32() -> String {
    format!("dir {}", real_policy::install().system32.display())
}

/// En Linux `ls` es de solo lectura y da `Allow`; en Windows no es una orden interna ni un `.exe` del
/// PATH del sistema, así que no se fía. Es la prueba de que aquí no se llama a `classify_command`.
#[test]
fn ls_is_not_allowed_on_windows() {
    let (action, env) = command("ls");
    let risk = classify(&action, &env);
    assert_ne!(risk, Risk::Allow, "ls no es de Windows");
    assert_eq!(risk, Risk::Confirm(Reason::UnverifiedCommand));
}

/// Una orden interna de solo lectura sobre una carpeta del sistema es libre.
#[test]
fn dir_on_a_system_folder_is_allowed() {
    let (action, env) = command(&dir_system32());
    assert_eq!(classify(&action, &env), Risk::Allow);
}

/// Lo que recibe el ejecutor: `cmd.exe /d /c dir …` de System32 (nunca `bash`), en el perfil, con el
/// entorno vacío y en modo `Unapproved` (integridad Baja, #85).
#[tokio::test]
async fn a_free_command_reaches_the_runner_as_cmd_from_system32() {
    let real = real_policy::install();
    let line = dir_system32();
    let (action, env) = command(&line);
    let authorized = authorize(action, &env, None).expect("dir sobre System32 es libre");

    let runner = FakeRunner::new(vec![FakeRunner::ok("hecho")]);
    let out = Executor::new(runner.clone())
        .run(authorized, &CancellationToken::new())
        .await;
    assert_eq!(out.outcome, Outcome::Ok, "{out:?}");
    assert_eq!(out.content, "hecho");

    let calls = runner.calls();
    assert_eq!(calls.len(), 1, "se lanza una sola vez: {calls:?}");
    let spec = &calls[0];
    let cmd = format!(r"{}\cmd.exe", real.system32.display());
    assert_eq!(
        spec.argv,
        vec![
            cmd,
            "/d".to_owned(),
            "/c".to_owned(),
            "dir".to_owned(),
            real.system32.to_string_lossy().into_owned(),
        ]
    );
    assert!(
        !spec.argv.iter().any(|a| a.to_lowercase().contains("bash")),
        "{:?}",
        spec.argv
    );
    assert_eq!(spec.workdir, real.profile);
    assert_eq!(spec.env, CmdEnv::Clean(Vec::new()));
    assert_eq!(spec.mode, CmdMode::Unapproved);
    assert!(spec.mode.low_integrity());
    assert!(spec.pipe.is_empty() && spec.read_only.is_empty() && spec.arg0.is_none());
}

/// Fallo cerrado de punta a punta: una orden que la política no encuentra no llega al ejecutor.
#[tokio::test]
async fn a_program_that_is_not_in_the_system_path_never_reaches_the_runner() {
    let (action, env) = command("ls");
    // Sin aprobación no se autoriza.
    assert!(authorize(action, &env, None).is_err());

    // Aprobada, la política vuelve a buscar el programa al ejecutar y no lo halla: no se lanza.
    let (action, env) = command("ls");
    let approved = authorize(
        action,
        &env,
        common::approve::approved(dayana::policy::approval::ApprovedBy::Window),
    )
    .expect("aprobada por la ventana");
    let runner = FakeRunner::new(vec![FakeRunner::ok("no debe verse")]);
    let out = Executor::new(runner.clone())
        .run(approved, &CancellationToken::new())
        .await;
    assert_ne!(out.outcome, Outcome::Ok, "{out:?}");
    assert!(runner.calls().is_empty(), "{:?}", runner.calls());
}

/// Lo aprobado llega al ejecutor en modo `Approved`: sigue en integridad Media (#85).
#[tokio::test]
async fn an_approved_command_reaches_the_runner_at_medium_integrity() {
    let (action, env) = command("cmd /c echo hola");
    let approved = authorize(
        action,
        &env,
        common::approve::approved(dayana::policy::approval::ApprovedBy::Window),
    )
    .expect("aprobada por la ventana");
    let runner = FakeRunner::new(vec![FakeRunner::ok("hola")]);
    let out = Executor::new(runner.clone())
        .run(approved, &CancellationToken::new())
        .await;
    assert_eq!(out.outcome, Outcome::Ok, "{out:?}");
    let calls = runner.calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(calls[0].mode, CmdMode::Approved);
    assert!(!calls[0].mode.low_integrity());
}

/// Las órdenes de la prueba del PC del #85 (`win_real`) se clasifican como allí se supone.
#[test]
fn the_pc_test_commands_of_85_classify_as_expected() {
    let (action, env) = command("whoami /groups /fo csv /nh");
    assert_eq!(classify(&action, &env), Risk::Allow);
    for line in [
        "cmd /c whoami /groups /fo csv /nh",
        "cmd /c ping -n 8 127.0.0.1",
    ] {
        let (action, env) = command(line);
        assert_eq!(
            classify(&action, &env),
            Risk::Confirm(Reason::UnverifiedCommand),
            "{line}"
        );
    }
}
