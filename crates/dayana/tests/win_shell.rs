#![cfg(windows)]
#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

//! W-08a, parte 3 (#38; RF-05, ADR-66 y ADR-70): de `authorize` a la orden del hijo, con la política
//! REAL de Windows y `Executor::run`. El hijo es un doble que apunta las órdenes: aquí nada se borra
//! ni se abre.

mod common;

use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::policy_env::env_at;
use common::real_policy;
use dayana::exec::{Executor, RealRunner, ToolOutput};
use dayana::policy::approval::ApprovedBy;
use dayana::policy::risk::{PolicyEnv, Reason, Risk, classify};
use dayana::policy::{Authorized, Denied, authorize};
use dayana::tools::shell_windows::ShellOpRunner;
use dayana::tools::{Action, DesktopAction, FsAction};
use dayana_common::db::Outcome;
use dayana_common::shell_op::ShellOp;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Default)]
struct Rec(Mutex<Vec<ShellOp>>);

impl ShellOpRunner for Rec {
    fn run(&self, op: &ShellOp, _timeout: Duration) -> io::Result<u32> {
        self.0.lock().expect("cerrojo").push(op.clone());
        Ok(0)
    }
}

impl Rec {
    fn ops(&self) -> Vec<ShellOp> {
        self.0.lock().expect("cerrojo").clone()
    }
}

/// Una carpeta temporal y el entorno con la política real instalada.
fn setup() -> (tempfile::TempDir, PolicyEnv) {
    let env = env_at(&real_policy::install().profile, 1);
    (tempfile::tempdir().expect("tempdir"), env)
}

fn approved(action: Action, env: &PolicyEnv) -> Authorized {
    authorize(action, env, common::approve::approved(ApprovedBy::Window)).expect("aprobada")
}

async fn run(rec: &Arc<Rec>, a: Authorized) -> ToolOutput {
    Executor::new(RealRunner)
        .with_shell_op(rec.clone())
        .run(a, &CancellationToken::new())
        .await
}

fn text(path: &std::path::Path) -> String {
    path.to_str().expect("UTF-8").to_owned()
}

#[tokio::test]
async fn trash_is_not_authorized_without_approval_and_goes_to_the_child_with_it() {
    let (dir, env) = setup();
    let file = dir.path().join("a.txt");
    std::fs::write(&file, "x").expect("archivo");
    let action = Action::Fs(FsAction::Trash { path: file.clone() });
    assert_eq!(
        authorize(action.clone(), &env, None).expect_err("borrar pide aprobación"),
        Denied::NotAsked
    );

    let rec = Arc::new(Rec::default());
    let out = run(&rec, approved(action, &env)).await;
    assert_eq!(out.outcome, Outcome::Ok, "{out:?}");
    assert_eq!(rec.ops(), vec![ShellOp::Trash { path: text(&file) }]);
    assert!(file.exists(), "el doble no borra");
}

#[test]
fn what_open_never_opens_is_not_authorized_even_with_approval() {
    let (_dir, env) = setup();
    let long = format!("https://example.com/{}", "a".repeat(237));
    let url = |u: &str| Action::Desktop(DesktopAction::OpenUrl { url: u.into() });
    for action in [
        url("file:///C:/x"),
        url("ms-settings:"),
        url("search-ms:query=x"),
        url(r"\\srv\x"),
        url(&long),
        Action::Desktop(DesktopAction::OpenPath {
            path: r"\\srv\x".into(),
        }),
    ] {
        let denied = authorize(
            action.clone(),
            &env,
            common::approve::approved(ApprovedBy::Window),
        );
        assert!(
            matches!(denied, Err(Denied::Forbidden(_))),
            "{action:?}: {denied:?}"
        );
    }
}

#[tokio::test]
async fn a_free_url_and_a_folder_reach_the_child() {
    let (dir, env) = setup();
    let rec = Arc::new(Rec::default());
    for action in [
        Action::Desktop(DesktopAction::OpenUrl {
            url: "https://example.com/".into(),
        }),
        Action::Desktop(DesktopAction::OpenPath {
            path: dir.path().to_path_buf(),
        }),
    ] {
        let a = authorize(action, &env, None).expect("libre");
        let out = run(&rec, a).await;
        assert_eq!(out.outcome, Outcome::Ok, "{out:?}");
    }
    let folder = format!(r"{}\", text(dir.path()).trim_end_matches('\\'));
    assert_eq!(
        rec.ops(),
        vec![
            ShellOp::Open {
                target: "https://example.com/".to_owned()
            },
            ShellOp::Open { target: folder },
        ]
    );
}

#[tokio::test]
async fn a_shortcut_asks_before_reaching_the_child() {
    let (dir, env) = setup();
    let link = dir.path().join("x.lnk");
    std::fs::write(&link, "x").expect("archivo");
    let action = Action::Desktop(DesktopAction::OpenPath { path: link.clone() });
    assert_eq!(classify(&action, &env), Risk::Confirm(Reason::Execute));
    assert_eq!(
        authorize(action.clone(), &env, None).expect_err("pide aprobación"),
        Denied::NotAsked
    );
    let rec = Arc::new(Rec::default());
    let out = run(&rec, approved(action, &env)).await;
    assert_eq!(out.outcome, Outcome::Ok, "{out:?}");
    assert_eq!(
        rec.ops(),
        vec![ShellOp::Open {
            target: text(&link)
        }]
    );
}

/// TOCTOU: se autoriza una carpeta (libre) y, antes de ejecutar, es un archivo sin extensión.
#[tokio::test]
async fn a_target_that_changed_after_authorizing_never_reaches_the_child() {
    let (dir, env) = setup();
    let target = dir.path().join("cosa");
    std::fs::create_dir(&target).expect("carpeta");
    let action = Action::Desktop(DesktopAction::OpenPath {
        path: target.clone(),
    });
    let a = authorize(action, &env, None).expect("una carpeta es libre");
    std::fs::remove_dir(&target).expect("quitar");
    std::fs::write(&target, "x").expect("archivo");
    let rec = Arc::new(Rec::default());
    let out = run(&rec, a).await;
    assert_eq!(out.outcome, Outcome::Error, "{out:?}");
    assert!(rec.ops().is_empty(), "{:?}", rec.ops());
}

#[tokio::test]
async fn without_the_child_connected_nothing_is_executed() {
    let (_dir, env) = setup();
    let action = Action::Desktop(DesktopAction::OpenUrl {
        url: "https://example.com/".into(),
    });
    let a = authorize(action, &env, None).expect("libre");
    let out = Executor::new(RealRunner)
        .run(a, &CancellationToken::new())
        .await;
    assert_eq!(out.outcome, Outcome::NotExecuted, "{out:?}");
}

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\r";

fn wallpaper(path: impl Into<std::path::PathBuf>) -> Action {
    Action::Desktop(DesktopAction::Wallpaper { path: path.into() })
}

#[tokio::test]
async fn a_free_image_is_set_as_wallpaper_by_the_child() {
    let (dir, env) = setup();
    let file = dir.path().join("a.png");
    std::fs::write(&file, PNG).expect("imagen");
    let rec = Arc::new(Rec::default());
    let a = authorize(wallpaper(&file), &env, None).expect("libre");
    let out = run(&rec, a).await;
    assert_eq!(out.outcome, Outcome::Ok, "{out:?}");
    assert_eq!(rec.ops(), vec![ShellOp::Wallpaper { path: text(&file) }]);
}

/// RF-05: una imagen en una ruta protegida no sale sin aprobación.
#[tokio::test]
async fn a_protected_image_needs_approval_before_reaching_the_child() {
    let (dir, env) = setup();
    let file = dir.path().join(".env.png");
    std::fs::write(&file, PNG).expect("imagen");
    let action = wallpaper(&file);
    assert_eq!(
        classify(&action, &env),
        Risk::Confirm(Reason::ProtectedPath)
    );
    assert_eq!(
        authorize(action.clone(), &env, None).expect_err("pide aprobación"),
        Denied::NotAsked
    );
    let rec = Arc::new(Rec::default());
    let out = run(&rec, approved(action, &env)).await;
    assert_eq!(out.outcome, Outcome::Ok, "{out:?}");
    assert_eq!(rec.ops(), vec![ShellOp::Wallpaper { path: text(&file) }]);
}

#[test]
fn a_unc_or_forbidden_wallpaper_is_not_authorized_even_with_approval() {
    let (_dir, env) = setup();
    let real = real_policy::install();
    let secrets = real.paths.secrets_file.clone();
    let gcloud = real.profile.join(r"AppData\Roaming\gcloud\a.png");
    for path in [
        std::path::PathBuf::from(r"\\srv\x\a.png"),
        std::path::PathBuf::from("//srv/x/a.png"),
        std::path::PathBuf::from(r"\\?\C:\a.png"),
        secrets,
        gcloud,
    ] {
        let denied = authorize(
            wallpaper(&path),
            &env,
            common::approve::approved(ApprovedBy::Window),
        );
        assert!(
            matches!(denied, Err(Denied::Forbidden(_))),
            "{path:?}: {denied:?}"
        );
    }
}

#[tokio::test]
async fn a_wallpaper_that_stopped_being_an_image_never_reaches_the_child() {
    let (dir, env) = setup();
    let file = dir.path().join("a.png");
    std::fs::write(&file, PNG).expect("imagen");
    let a = authorize(wallpaper(&file), &env, None).expect("libre");
    std::fs::write(&file, "ya no").expect("cambiar");
    let rec = Arc::new(Rec::default());
    let out = run(&rec, a).await;
    assert_eq!(out.outcome, Outcome::Error, "{out:?}");
    assert!(rec.ops().is_empty(), "{:?}", rec.ops());
}
