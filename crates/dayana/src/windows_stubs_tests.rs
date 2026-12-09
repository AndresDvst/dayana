#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

//! Seguridad (RF-05, CC-03.3) de lo que en Windows falla cerrado: procesos, herramientas del PC,
//! archivos y subidas de Drive todavía no existen, y ninguno puede acabar en un éxito falso. Los
//! adjuntos solo admiten PDF (`pdf_windows`) y sin política cargada se rechazan.

use std::path::{Path, PathBuf};
use std::time::Duration;

use dayana_common::db::Outcome;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::exec::{CmdEnv, CmdMode, CmdSpec, CommandRunner, Executor, RealRunner};
use crate::policy::approval::{ApprovalId, ApprovedBy, Decision, Granted};
use crate::policy::risk::{PolicyEnv, Reason};
use crate::policy::{Authorized, Clearance, Denied, authorize};
use crate::tools::fs::{self, PrepareError};
use crate::tools::{Action, claude_code};

fn env() -> (tempfile::TempDir, PolicyEnv) {
    let dir = tempfile::tempdir().expect("tempdir");
    let env = PolicyEnv::for_tests(dir.path(), 1);
    (dir, env)
}

fn parse(tool: &str, args: serde_json::Value, env: &PolicyEnv) -> Action {
    Action::parse(tool, &args, env).expect("acción válida")
}

/// Como si la ventana hubiera aprobado: lo que se prueba es lo que ocurre después. Sin `authorize`,
/// que sin política niega toda ruta (#115).
fn approved(action: Action, env: &PolicyEnv) -> Authorized {
    let id = ApprovalId::new(1).expect("1 no es 0");
    let granted = Granted::for_tests(id, ApprovedBy::Window);
    let clearance = Clearance::Approved(Reason::ProtectedPath, granted);
    Authorized::for_tests(action, clearance, env.clone())
}

/// #115: sin la política instalada (aquí nadie la instala), ninguna acción con ruta se autoriza.
#[test]
fn a_path_action_without_the_installed_windows_policy_is_denied_even_if_approved() {
    let (_dir, env) = env();
    for (tool, args) in [
        ("fs", json!({ "action": "list", "path": "~" })),
        (
            "desktop",
            json!({ "action": "wallpaper", "path": "~/a.png" }),
        ),
        ("drive", json!({ "action": "upload", "path": "~/a.txt" })),
    ] {
        let id = ApprovalId::new(1).expect("1 no es 0");
        let granted = Granted::for_tests(id, ApprovedBy::Window);
        let action = parse(tool, args.clone(), &env);
        let denied = authorize(action, &env, Some(Decision::Approved(granted)))
            .expect_err("sin política de Windows no se autoriza");
        assert_eq!(
            denied,
            Denied::Forbidden(crate::policy::windows::wiring::NO_POLICY_PATH),
            "{tool} {args}"
        );
    }
}

fn spec() -> CmdSpec {
    CmdSpec {
        argv: vec![
            "cmd.exe".to_owned(),
            "/c".to_owned(),
            "echo hola".to_owned(),
        ],
        arg0: None,
        pipe: Vec::new(),
        env: CmdEnv::Clean(Vec::new()),
        workdir: PathBuf::from("."),
        timeout: Duration::from_secs(5),
        mode: CmdMode::Capture,
        read_only: Vec::new(),
    }
}

#[tokio::test]
async fn the_windows_runner_launches_nothing_and_says_so() {
    let out = RealRunner.run(spec(), &CancellationToken::new()).await;
    let why = out.launch_error.expect("no lanzó nada, y lo dice");
    assert!(why.contains("no se ejecutó"), "{why}");
    assert!(out.stdout.is_empty() && out.stderr.is_empty());
    assert_eq!((out.exit_code, out.signal), (None, None));
    assert!(!out.cancelled && !out.timed_out && !out.left_running);
}

#[tokio::test]
async fn the_windows_runner_reports_a_turn_already_cancelled() {
    let cancel = CancellationToken::new();
    cancel.cancel();
    let out = RealRunner.run(spec(), &cancel).await;
    assert!(out.cancelled);
    // W-07b T2: como el de Linux, un turno ya cancelado no lanza nada y no inventa un `launch_error`.
    assert_eq!(out.launch_error, None);
    assert!(out.stdout.is_empty() && out.stderr.is_empty());
}

#[tokio::test]
async fn every_pc_tool_group_comes_back_not_executed_and_as_an_error() {
    let (_dir, env) = env();
    let cases = [
        ("fs", json!({ "action": "list", "path": "~" })),
        // `trash` pide la política instalada (aquí nadie la instala): va en `tests/security.rs`.
        ("desktop", json!({ "action": "clipboard_read" })),
        // Sin `with_os` (este `Executor` no lo lleva), hasta la batería queda sin ejecutar.
        ("system", json!({ "action": "battery" })),
        (
            "claude_code",
            json!({ "action": "list_sessions", "folder": "~" }),
        ),
    ];
    for (tool, args) in cases {
        let a = approved(parse(tool, args.clone(), &env), &env);
        let out = Executor::new(RealRunner)
            .run(a, &CancellationToken::new())
            .await;
        assert_eq!(
            out.outcome,
            Outcome::NotExecuted,
            "{tool} {args}: {}",
            out.content
        );
        assert!(out.is_error(), "{tool} {args}");
        assert!(out.content.contains("no se ejecutó"), "{}", out.content);
    }
}

/// W-07b T3: con el ejecutor de Windows, `run_command` ya no es un «no se ejecutó» fijo: lo clasifica la
/// política de Windows (`wiring`). Sin política instalada (aquí nadie la instala) es `Deny`, ni aprobado
/// se autoriza, y por tanto nada llega al ejecutor (fallo cerrado).
#[test]
fn run_command_without_the_installed_windows_policy_is_denied_even_if_approved() {
    let (_dir, env) = env();
    let command = json!({ "command": "echo hola", "why": "probar" });
    let action = parse("run_command", command, &env);
    let id = ApprovalId::new(1).expect("1 no es 0");
    let granted = Granted::for_tests(id, ApprovedBy::Window);
    let denied = authorize(action, &env, Some(Decision::Approved(granted)))
        .expect_err("sin política de Windows no se autoriza");
    assert_eq!(
        denied,
        Denied::Forbidden(crate::policy::windows::wiring::NO_POLICY)
    );
}

#[test]
fn preparing_an_upload_is_refused_a_write_fails_closed_without_policy_and_a_read_passes_unchanged()
{
    let (_dir, env) = env();
    let upload = parse(
        "drive",
        json!({ "action": "upload", "path": "~/a.txt" }),
        &env,
    );
    let got = fs::prepare(upload, &env);
    assert!(matches!(got, Err(PrepareError::Refused(_))), "{got:?}");
    // Un `write` se prepara con la política de rutas; aquí nadie la instala y falla cerrado.
    let write = parse(
        "fs",
        json!({ "action": "write", "path": "~/a.txt", "content": "x" }),
        &env,
    );
    let got = fs::prepare(write, &env);
    assert!(matches!(got, Err(PrepareError::Failed(_))), "{got:?}");
    let read = parse("fs", json!({ "action": "read", "path": "~/a.txt" }), &env);
    assert_eq!(fs::prepare(read.clone(), &env), Ok(read));
}

#[test]
fn claude_code_is_refused_before_it_is_classified_and_the_rest_passes() {
    let (_dir, env) = env();
    let claude = parse(
        "claude_code",
        json!({ "action": "list_sessions", "folder": "~" }),
        &env,
    );
    assert!(matches!(
        claude_code::resolve(claude, &env),
        Err(PrepareError::Refused(_))
    ));
    let other = parse("fs", json!({ "action": "list", "path": "~" }), &env);
    assert_eq!(claude_code::resolve(other.clone(), &env), Ok(other));
}

#[tokio::test]
async fn attachments_and_drive_files_are_refused() {
    let (_dir, env) = env();
    let cancel = CancellationToken::new();
    // Aquí nadie instala la política de Windows: el adjunto falla cerrado, con su propio motivo.
    let read = fs::read_attachment(Path::new("C:\\Users\\x\\a.pdf"), &env, &cancel);
    let why = read.err().expect("sin política no se adjunta nada");
    assert!(why.message().contains("política"), "{}", why.message());

    let upload = approved(
        parse(
            "drive",
            json!({ "action": "upload", "path": "~/a.txt" }),
            &env,
        ),
        &env,
    );
    let up = fs::read_upload(&upload, &cancel).await;
    assert!(
        matches!(&up, Err(o) if o.outcome == Outcome::NotExecuted),
        "{up:?}"
    );

    let target = env.home.join("b.txt");
    let check = fs::check_download_off(&upload, &target, &cancel).await;
    assert!(
        matches!(&check, Err(o) if o.outcome == Outcome::NotExecuted),
        "{check:?}"
    );
    assert!(
        fs::create_download_off(&upload, &target, &cancel)
            .await
            .is_err()
    );
    assert!(!target.exists(), "no se creó nada");
}

#[tokio::test]
async fn screenshot_never_comes_back_as_an_image_with_the_windows_runner() {
    let (_dir, env) = env();
    let a = approved(
        parse("desktop", json!({ "action": "screenshot" }), &env),
        &env,
    );
    let out = Executor::new(RealRunner)
        .run_screenshot(a, &CancellationToken::new())
        .await
        .expect_err("en Windows no hay capturas");
    assert_eq!(out.outcome, Outcome::NotExecuted, "{}", out.content);
    assert!(out.is_error());
    assert!(out.content.contains("no se ejecutó"), "{}", out.content);
}
