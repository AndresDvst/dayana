#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

//! Pruebas de la máquina de aprobaciones (F2-U04, RF-05). Reloj de tokio pausado; sin red ni D-Bus.

use crate::common;
use common::policy_env::env_at;
#[cfg(target_os = "linux")]
use dayana::policy::approval::boot_ms;
use dayana::policy::approval::{
    ApprovalId, ApprovalKind, ApprovalText, ApprovalView, Approvals, ApprovedBy, Decision,
    DescribeError, describe,
};
use dayana::policy::risk::{Reason, Risk};
use dayana::tools::{Action, CommandLine, DesktopAction, FsAction, NoteAction, SystemAction};
use dayana_common::is_unsafe_char;
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

const NORMAL: Duration = Duration::from_secs(120);
const SUDO: Duration = Duration::from_secs(300);
const MS: Duration = Duration::from_millis(1);
const MAX_ACTION: usize = 8 * 1024;

fn id(n: u64) -> ApprovalId {
    ApprovalId::new(n).expect("n no es 0")
}

/// Qué aprobación es, si lo es: `Granted` no se construye fuera de `Approvals` (TD A1).
fn granted(d: Decision) -> Option<(ApprovalId, ApprovedBy)> {
    match d {
        Decision::Approved(g) => Some((g.id(), g.by())),
        Decision::Rejected | Decision::Expired | Decision::Cancelled => None,
    }
}

fn command(cmd: &str) -> Action {
    Action::Command(CommandLine {
        command: cmd.into(),
        why: String::new(),
    })
}

/// Un riesgo que pide cada tipo de aprobación.
fn risk(kind: ApprovalKind) -> Risk {
    match kind {
        ApprovalKind::Normal => Risk::Confirm(Reason::UnverifiedCommand),
        ApprovalKind::Sudo => Risk::Confirm(Reason::Sudo),
    }
}

/// Texto de un comando corto, siempre desde `describe`.
fn text(kind: ApprovalKind) -> ApprovalText {
    describe(&command("ls"), &risk(kind), "").expect("cabe y pide aprobación")
}

struct Req {
    approvals: Arc<Approvals>,
    rx: watch::Receiver<Option<ApprovalView>>,
    cancel: CancellationToken,
    task: JoinHandle<Decision>,
}

/// Lanza `request` y espera a que su vista esté publicada.
async fn start(kind: ApprovalKind) -> Req {
    let approvals = Approvals::new();
    spawn_on(&approvals, kind).await
}

async fn spawn_on(approvals: &Arc<Approvals>, kind: ApprovalKind) -> Req {
    let mut rx = approvals.watch();
    let cancel = CancellationToken::new();
    let (a, c) = (approvals.clone(), cancel.clone());
    let task = tokio::spawn(async move { a.request(text(kind), &c).await });
    rx.wait_for(|v| v.is_some())
        .await
        .expect("el emisor sigue vivo");
    Req {
        approvals: approvals.clone(),
        rx,
        cancel,
        task,
    }
}

async fn settle() {
    for _ in 0..5 {
        tokio::task::yield_now().await;
    }
}

fn view(r: &Req) -> Option<ApprovalView> {
    r.rx.borrow().clone()
}

#[tokio::test(start_paused = true)]
async fn second_request_while_pending_is_cancelled_at_once() {
    let first = start(ApprovalKind::Normal).await;
    let second = first
        .approvals
        .request(text(ApprovalKind::Normal), &CancellationToken::new())
        .await;
    assert_eq!(second, Decision::Cancelled);
    // La primera sigue pendiente, con su vista.
    settle().await;
    assert!(!first.task.is_finished());
    assert_eq!(view(&first).expect("sigue publicada").id, id(1));
}

#[tokio::test(start_paused = true)]
async fn approve_and_reject_together_make_one_transition() {
    let r = start(ApprovalKind::Normal).await;
    assert!(r.approvals.answer(id(1), ApprovedBy::Island, true));
    assert!(!r.approvals.answer(id(1), ApprovedBy::Window, false));
    assert_eq!(
        granted(r.task.await.expect("sin pánico")),
        Some((id(1), ApprovedBy::Island))
    );

    let r = start(ApprovalKind::Normal).await;
    assert!(r.approvals.answer(id(1), ApprovedBy::Window, false));
    assert!(!r.approvals.answer(id(1), ApprovedBy::Island, true));
    assert_eq!(r.task.await.expect("sin pánico"), Decision::Rejected);
}

#[tokio::test(start_paused = true)]
async fn other_id_is_ignored_and_request_stays_pending() {
    let r = start(ApprovalKind::Normal).await;
    assert!(!r.approvals.answer(id(2), ApprovedBy::Island, true));
    assert!(!r.approvals.answer(id(99), ApprovedBy::Island, false));
    settle().await;
    assert!(!r.task.is_finished());
    assert!(view(&r).is_some());
    assert!(r.approvals.answer(id(1), ApprovedBy::Island, true));
}

#[tokio::test(start_paused = true)]
async fn answer_without_any_request_is_false() {
    let approvals = Approvals::new();
    assert!(!approvals.answer(id(1), ApprovedBy::Island, true));
}

#[tokio::test(start_paused = true)]
async fn normal_expires_at_two_minutes_not_before() {
    let r = start(ApprovalKind::Normal).await;
    tokio::time::advance(NORMAL - MS).await;
    settle().await;
    assert!(!r.task.is_finished(), "a 1:59,999 sigue pendiente");
    assert!(view(&r).is_some());
    tokio::time::advance(MS).await;
    assert_eq!(r.task.await.expect("sin pánico"), Decision::Expired);
}

#[tokio::test(start_paused = true)]
async fn sudo_expires_at_five_minutes_not_before() {
    let r = start(ApprovalKind::Sudo).await;
    tokio::time::advance(SUDO - MS).await;
    settle().await;
    assert!(!r.task.is_finished(), "a 4:59,999 sigue pendiente");
    tokio::time::advance(MS).await;
    assert_eq!(r.task.await.expect("sin pánico"), Decision::Expired);
}

#[tokio::test(start_paused = true)]
async fn cancelling_the_token_gives_cancelled() {
    let r = start(ApprovalKind::Normal).await;
    r.cancel.cancel();
    assert_eq!(r.task.await.expect("sin pánico"), Decision::Cancelled);
}

#[tokio::test(start_paused = true)]
async fn cancel_beats_an_approval_that_arrives_at_the_same_time() {
    let r = start(ApprovalKind::Normal).await;
    // Las dos antes de que la tarea vuelva a correr: su `select!` ve primero la respuesta.
    assert!(r.approvals.answer(id(1), ApprovedBy::Island, true));
    r.cancel.cancel();
    let rx = r.rx.clone();
    assert_eq!(r.task.await.expect("sin pánico"), Decision::Cancelled);
    assert!(rx.borrow().is_none());
}

#[tokio::test(start_paused = true)]
async fn already_cancelled_token_gives_cancelled() {
    let approvals = Approvals::new();
    let cancel = CancellationToken::new();
    cancel.cancel();
    let d = approvals.request(text(ApprovalKind::Normal), &cancel).await;
    assert_eq!(d, Decision::Cancelled);
    assert!(approvals.watch().borrow().is_none());
}

#[tokio::test(start_paused = true)]
async fn answer_after_resolved_is_false() {
    let r = start(ApprovalKind::Normal).await;
    assert!(r.approvals.answer(id(1), ApprovedBy::Voice, true));
    let approvals = r.approvals.clone();
    r.task.await.expect("sin pánico");
    assert!(!approvals.answer(id(1), ApprovedBy::Voice, true));
    assert!(!approvals.answer(id(1), ApprovedBy::Voice, false));
}

#[tokio::test(start_paused = true)]
async fn normal_accepts_voice_island_window_but_not_sudo_window() {
    for by in [ApprovedBy::Voice, ApprovedBy::Island, ApprovedBy::Window] {
        let r = start(ApprovalKind::Normal).await;
        assert!(r.approvals.answer(id(1), by, true), "{by:?}");
        assert_eq!(
            granted(r.task.await.expect("sin pánico")),
            Some((id(1), by))
        );
    }
    let r = start(ApprovalKind::Normal).await;
    assert!(!r.approvals.answer(id(1), ApprovedBy::SudoWindow, true));
    assert!(!r.approvals.answer(id(1), ApprovedBy::SudoWindow, false));
    settle().await;
    assert!(!r.task.is_finished());
    assert_eq!(view(&r).expect("sigue publicada").id, id(1));
}

#[tokio::test(start_paused = true)]
async fn sudo_ignores_voice_island_window_and_accepts_sudo_window() {
    let r = start(ApprovalKind::Sudo).await;
    for by in [ApprovedBy::Voice, ApprovedBy::Island, ApprovedBy::Window] {
        assert!(!r.approvals.answer(id(1), by, true), "{by:?} aprobando");
        assert!(!r.approvals.answer(id(1), by, false), "{by:?} rechazando");
    }
    settle().await;
    assert!(!r.task.is_finished());
    assert!(view(&r).is_some());
    assert!(r.approvals.answer(id(1), ApprovedBy::SudoWindow, true));
    assert_eq!(
        granted(r.task.await.expect("sin pánico")),
        Some((id(1), ApprovedBy::SudoWindow))
    );
}

#[tokio::test(start_paused = true)]
async fn sudo_window_can_reject_a_sudo() {
    let r = start(ApprovalKind::Sudo).await;
    assert!(r.approvals.answer(id(1), ApprovedBy::SudoWindow, false));
    assert_eq!(r.task.await.expect("sin pánico"), Decision::Rejected);
}

#[tokio::test(start_paused = true)]
async fn view_is_published_with_content_and_cleared_on_every_ending() {
    // Publicación y contenido: el tipo, el título y el detalle salen de `describe`.
    let approvals = Approvals::new();
    let mut rx = approvals.watch();
    assert!(rx.borrow().is_none());
    let before = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("reloj")
        .as_secs();
    let cancel = CancellationToken::new();
    let (a, c) = (approvals.clone(), cancel.clone());
    let task = tokio::spawn(async move {
        let t = describe(&command("sudo ls"), &Risk::Confirm(Reason::Sudo), "").expect("cabe");
        a.request(t, &c).await
    });
    let v = rx
        .wait_for(|v| v.is_some())
        .await
        .expect("vivo")
        .clone()
        .expect("publicada");
    assert_eq!(
        (v.id, v.kind, v.title.as_str(), v.detail.as_str()),
        (
            id(1),
            ApprovalKind::Sudo,
            "Ejecutar un comando",
            "Comando: sudo ls"
        )
    );
    assert!(
        v.expires_at >= before + 300 - 1 && v.expires_at <= before + 300 + 5,
        "{}",
        v.expires_at
    );
    cancel.cancel();
    task.await.expect("sin pánico");
    assert!(rx.borrow().is_none());

    // Los cuatro finales dejan la vista en `None`.
    let r = start(ApprovalKind::Normal).await;
    assert!(r.approvals.answer(id(1), ApprovedBy::Island, true));
    let (approvals, rx) = (r.approvals.clone(), r.rx.clone());
    r.task.await.expect("sin pánico");
    assert!(rx.borrow().is_none(), "aprobado");
    drop(approvals);

    let r = start(ApprovalKind::Normal).await;
    assert!(r.approvals.answer(id(1), ApprovedBy::Island, false));
    let rx = r.rx.clone();
    r.task.await.expect("sin pánico");
    assert!(rx.borrow().is_none(), "rechazado");

    let r = start(ApprovalKind::Normal).await;
    tokio::time::advance(NORMAL).await;
    let rx = r.rx.clone();
    assert_eq!(r.task.await.expect("sin pánico"), Decision::Expired);
    assert!(rx.borrow().is_none(), "caducado");
}

#[tokio::test(start_paused = true)]
async fn normal_view_expires_at_is_two_minutes_ahead() {
    let before = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("reloj")
        .as_secs();
    let r = start(ApprovalKind::Normal).await;
    let at = view(&r).expect("publicada").expires_at;
    assert!(at >= before + 120 - 1 && at <= before + 120 + 5, "{at}");
}

#[tokio::test(start_paused = true)]
async fn ids_start_at_one_and_are_never_reused() {
    let approvals = Approvals::new();
    for expected in 1..=3u64 {
        let r = spawn_on(&approvals, ApprovalKind::Normal).await;
        assert_eq!(view(&r).expect("publicada").id, id(expected));
        r.cancel.cancel();
        r.task.await.expect("sin pánico");
    }
}

#[tokio::test(start_paused = true)]
async fn dropping_the_request_future_frees_the_view_and_the_slot() {
    let r = start(ApprovalKind::Normal).await;
    // Abortar la tarea suelta el futuro de `request` a mitad de la espera, como un turno cancelado.
    r.task.abort();
    let err = r.task.await.expect_err("se abortó antes de terminar");
    assert!(err.is_cancelled());
    assert!(r.rx.borrow().is_none(), "la vista vuelve a None");
    assert!(
        !r.approvals.answer(id(1), ApprovedBy::Island, true),
        "ya no queda nada que aprobar"
    );
    // El hueco queda libre: entra otra petición, con una id nueva.
    let next = spawn_on(&r.approvals, ApprovalKind::Normal).await;
    assert_eq!(view(&next).expect("publicada").id, id(2));
}

#[tokio::test(start_paused = true)]
async fn stale_guard_does_not_remove_new_request() {
    let first = start(ApprovalKind::Normal).await;
    let (approvals, rx) = (first.approvals.clone(), first.rx.clone());
    // `answer` retira la 1, pero su tarea aún no ha corrido: su guarda sigue viva.
    assert!(approvals.answer(id(1), ApprovedBy::Island, true));
    let cancel = CancellationToken::new();
    let mut second = Box::pin(approvals.request(text(ApprovalKind::Normal), &cancel));
    // Un solo sondeo: la 2 queda publicada antes de que la tarea 1 suelte su guarda.
    let early = tokio::select! {
        biased;
        d = &mut second => Some(d),
        () = async {} => None,
    };
    assert_eq!(early, None);
    assert_eq!(rx.borrow().as_ref().map(|v| v.id), Some(id(2)));

    assert_eq!(
        granted(first.task.await.expect("sin pánico")),
        Some((id(1), ApprovedBy::Island))
    );
    assert_eq!(
        rx.borrow().as_ref().map(|v| v.id),
        Some(id(2)),
        "la guarda vieja no retira la nueva"
    );
    assert!(approvals.answer(id(2), ApprovedBy::Window, true));
    assert_eq!(granted(second.await), Some((id(2), ApprovedBy::Window)));
}

/// La parte del detalle que escribe el demonio, antes de la etiqueta del modelo.
fn head(detail: &str) -> &str {
    detail
        .split("Dayana dice:")
        .next()
        .expect("split da al menos un trozo")
}

fn why_part(detail: &str) -> &str {
    detail
        .split_once("Dayana dice: ")
        .expect("lleva la etiqueta")
        .1
}

#[test]
fn describe_command_shows_literal_command_and_keeps_why_apart() {
    let t = describe(
        &command("rm -rf /tmp/x; echo hola"),
        &risk(ApprovalKind::Normal),
        "solo limpio un archivo temporal",
    )
    .expect("cabe");
    assert!(!t.title().is_empty());
    assert!(head(t.detail()).contains("rm -rf /tmp/x; echo hola"));
    assert!(
        !head(t.detail()).contains("temporal"),
        "el why no entra en el texto del demonio"
    );
    assert!(!t.title().contains("temporal"));
    assert!(why_part(t.detail()).starts_with("solo limpio un archivo temporal"));
}

#[test]
fn describe_fs_trash_shows_the_path() {
    let trash = Action::Fs(FsAction::Trash {
        path: PathBuf::from("/home/prueba/viejo.txt"),
    });
    let t = describe(&trash, &Risk::Confirm(Reason::Delete), "limpieza").expect("cabe");
    assert!(!t.title().is_empty());
    assert!(head(t.detail()).contains("/home/prueba/viejo.txt"));
}

const RUNS_WARNING: &str = "esto puede ejecutar o instalar algo";

fn open_path_action(path: &str) -> Action {
    Action::Desktop(DesktopAction::OpenPath {
        path: PathBuf::from(path),
    })
}

#[test]
fn describe_open_path_shows_the_path_and_warns_only_when_it_runs_or_installs() {
    let a = open_path_action("/home/prueba/Descargas/editor.AppImage");
    for reason in [Reason::Execute, Reason::Install] {
        let t = describe(&a, &Risk::Confirm(reason), "abrir el editor").expect("cabe");
        let daemon = head(t.detail());
        assert!(
            daemon.contains("/home/prueba/Descargas/editor.AppImage"),
            "{reason:?}"
        );
        assert!(daemon.contains(RUNS_WARNING), "{reason:?}: {daemon}");
        // El aviso es del demonio, no del `why` del modelo.
        assert!(!why_part(t.detail()).contains(RUNS_WARNING), "{reason:?}");
    }
    for reason in [Reason::ProtectedPath, Reason::External] {
        let t = describe(&a, &Risk::Confirm(reason), "").expect("cabe");
        assert!(
            t.detail()
                .contains("/home/prueba/Descargas/editor.AppImage"),
            "{reason:?}"
        );
        assert!(
            !t.detail().contains(RUNS_WARNING),
            "{reason:?}: {}",
            t.detail()
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn describe_open_path_of_a_link_shows_its_real_destination_in_the_daemon_part() {
    let tmp = tempfile::TempDir::new().expect("TempDir");
    let real = tmp.path().join("real.AppImage");
    std::fs::write(&real, "ELF").expect("archivo");
    let link = tmp.path().join("foto.png");
    std::os::unix::fs::symlink(&real, &link).expect("enlace");
    let real = std::fs::canonicalize(&real).expect("ruta real");
    let a = Action::Desktop(DesktopAction::OpenPath { path: link });
    let t = describe(&a, &Risk::Confirm(Reason::Execute), "").expect("cabe");
    let daemon = head(t.detail());
    assert!(
        daemon.contains(&format!("Destino: {}", real.display())),
        "{daemon}"
    );
    // Sin enlace no hay «Destino»: la ruta ya es la real.
    let t = describe(
        &Action::Desktop(DesktopAction::OpenPath { path: real }),
        &Risk::Confirm(Reason::Execute),
        "",
    )
    .expect("cabe");
    assert!(!t.detail().contains("Destino:"), "{}", t.detail());
}

#[test]
fn the_runs_warning_is_not_added_to_other_actions_with_execute_or_install() {
    let trash = Action::Fs(FsAction::Trash {
        path: PathBuf::from("/home/prueba/viejo.txt"),
    });
    for action in [command("ls"), trash] {
        for reason in [Reason::Execute, Reason::Install] {
            let t = describe(&action, &Risk::Confirm(reason), "").expect("cabe");
            assert!(!t.detail().contains(RUNS_WARNING), "{action:?} {reason:?}");
        }
    }
}

#[cfg(target_os = "linux")]
/// Una escritura ya preparada sobre un archivo real de un `TempDir`.
fn prepared_write(original: Option<&str>, new: &str) -> (tempfile::TempDir, PathBuf, Action) {
    prepared_write_with(original, new, |_| {})
}

#[cfg(target_os = "linux")]
/// Como [`prepared_write`], con `setup` sobre el original antes de preparar.
fn prepared_write_with(
    original: Option<&str>,
    new: &str,
    setup: impl FnOnce(&std::path::Path),
) -> (tempfile::TempDir, PathBuf, Action) {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("a.txt");
    if let Some(o) = original {
        std::fs::write(&path, o).expect("original");
    }
    setup(&path);
    let env = env_at(dir.path(), 1);
    let action = dayana::tools::fs::prepare(Action::Fs(FsAction::write(&path, new)), &env)
        .expect("debía prepararse");
    (dir, path, action)
}

#[cfg(target_os = "linux")]
#[test]
fn describe_fs_write_shows_path_changes_and_the_diff_line_by_line() {
    let (_dir, path, write) = prepared_write(Some("a\nb\nc\n"), "a\nB\nc\n");
    let t = describe(&write, &Risk::Confirm(Reason::WriteFile), "porque sí").expect("cabe");
    assert_eq!(t.title(), "Escribir un archivo");
    let lines: Vec<&str> = head(t.detail()).lines().collect();
    assert_eq!(lines[0], format!("Archivo: {}", path.display()));
    assert_eq!(lines[1], "Cambios: +1/\u{2212}1");
    for l in ["-b", "+B", " a"] {
        assert!(lines[2..].contains(&l), "{l:?} en {lines:?}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn describe_fs_write_of_a_new_file_is_all_additions() {
    let (_dir, _path, write) = prepared_write(None, "x\ny\n");
    let t = describe(&write, &Risk::Confirm(Reason::WriteFile), "nuevo").expect("cabe");
    let lines: Vec<&str> = head(t.detail()).lines().collect();
    assert_eq!(lines[1], "Cambios: +2/\u{2212}0");
    assert!(lines.contains(&"+x") && lines.contains(&"+y"), "{lines:?}");
}

#[test]
fn describe_fs_write_without_a_plan_fails_closed() {
    let write = Action::Fs(FsAction::write("/home/prueba/notas/a.txt", "hola"));
    assert!(describe(&write, &Risk::Confirm(Reason::WriteFile), "x").is_err());
}

#[cfg(target_os = "linux")]
// TD M1 y SEC M1: el diff de una escritura no se enseña como el de otra.
#[test]
fn describe_fs_write_with_the_plan_of_another_write_fails_closed() {
    let (_dir, _path, write) = prepared_write(Some("a\n"), "b\n");
    let risk = Risk::Confirm(Reason::WriteFile);
    assert!(describe(&write, &risk, "x").is_ok(), "control");
    let mut other = write.clone();
    if let Action::Fs(FsAction::Write { content, .. }) = &mut other {
        *content = "c\n".into();
    }
    assert_eq!(
        describe(&other, &risk, "x").err(),
        Some(DescribeError::NotPrepared)
    );
    let mut moved = write;
    if let Action::Fs(FsAction::Write { path, .. }) = &mut moved {
        *path = PathBuf::from("/home/prueba/otro.txt");
    }
    assert_eq!(
        describe(&moved, &risk, "x").err(),
        Some(DescribeError::NotPrepared)
    );
}

#[cfg(target_os = "linux")]
// SEC B1, R B3 y SF B7: lo que el usuario debe saber antes de sustituir el original.
#[test]
fn describe_fs_write_warns_of_a_read_only_original_and_of_hard_links() {
    use std::os::unix::fs::PermissionsExt;
    let risk = Risk::Confirm(Reason::WriteFile);
    let lines_of = |write: &Action| {
        let t = describe(write, &risk, "x").expect("cabe");
        head(t.detail())
            .lines()
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    let read_only = "Aviso: el original es de solo lectura; se sustituirá";
    let linked = "Aviso: el original tiene otros enlaces duros; dejarán de compartir el contenido";

    let (_d, _p, plain) = prepared_write(Some("a\n"), "b\n");
    assert!(
        !lines_of(&plain).iter().any(|l| l.starts_with("Aviso")),
        "control"
    );

    let (_d, _p, ro) = prepared_write_with(Some("a\n"), "b\n", |p| {
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o444)).expect("chmod");
    });
    assert_eq!(lines_of(&ro)[2], read_only);

    let (_d, _p, hard) = prepared_write_with(Some("a\n"), "b\n", |p| {
        std::fs::hard_link(p, p.with_extension("otro")).expect("enlace duro");
    });
    let lines = lines_of(&hard);
    assert_eq!(lines[2], linked);
    assert!(!lines.iter().any(|l| l == read_only), "{lines:?}");
}

#[cfg(target_os = "linux")]
// M7d-2b P3: el archivo nuevo no hereda ACL ni xattr; la ventana lo avisa.
#[test]
fn describe_fs_write_warns_of_acl_or_xattr_in_the_original() {
    let risk = Risk::Confirm(Reason::WriteFile);
    let warn =
        "Aviso: el original tiene ACL o atributos extendidos; el archivo nuevo no los tendrá";
    let lines_of = |write: &Action| {
        let t = describe(write, &risk, "x").expect("cabe");
        head(t.detail())
            .lines()
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    let (_d, _p, plain) = prepared_write(Some("a\n"), "b\n");
    assert!(!lines_of(&plain).iter().any(|l| l == warn), "control");

    let mut skipped = false;
    let (_d, _p, tagged) =
        prepared_write_with(Some("a\n"), "b\n", |p| {
            match rustix::fs::setxattr(p, "user.dayana", b"1", rustix::fs::XattrFlags::empty()) {
                Ok(()) => {}
                Err(rustix::io::Errno::NOTSUP) => skipped = true,
                Err(e) => panic!("setxattr: {e}"),
            }
        });
    if skipped {
        let test = "describe_fs_write_warns_of_acl_or_xattr_in_the_original";
        assert!(
            std::env::var("DAYANA_REQUIRE_ENV_TESTS").as_deref() != Ok("1"),
            "{test}: el sistema de archivos no admite xattr de usuario; con \
             DAYANA_REQUIRE_ENV_TESTS=1 no se salta"
        );
        eprintln!("SALTADA: {test}: el sistema de archivos no admite xattr de usuario");
        return;
    }
    let lines = lines_of(&tagged);
    assert!(lines.iter().any(|l| l == warn), "{lines:?}");
}

#[cfg(target_os = "linux")]
// PT M: cada línea del diff pasa por `shown`: el bidi, el control y el `\r` quedan a la vista.
#[test]
fn describe_fs_write_neutralizes_bidi_controls_and_cr_in_the_diff() {
    let risk = Risk::Confirm(Reason::WriteFile);
    let (_d, _p, write) = prepared_write(Some("uno\ndos\n"), "uno\nDOS\u{202E}tlah\x07\r\n");
    let t = describe(&write, &risk, "").expect("cabe");
    let detail = head(t.detail());
    assert!(
        detail.chars().all(|c| c == '\n' || !is_unsafe_char(c)),
        "{detail:?}"
    );
    let lines: Vec<&str> = detail.lines().collect();
    assert!(lines.contains(&"+DOS\\u{202e}tlah\\u{7}\\r"), "{lines:?}");
    assert!(lines.contains(&"-dos"), "{lines:?}");

    // CRLF → LF: con `lines()` se perdería el `\r` y el cambio no se vería.
    let (_d, _p, crlf) = prepared_write(Some("a\r\nb\r\n"), "a\nb\n");
    let t = describe(&crlf, &risk, "").expect("cabe");
    let lines: Vec<&str> = head(t.detail()).lines().collect();
    for l in ["-a\\r", "-b\\r", "+a", "+b"] {
        assert!(lines.contains(&l), "{l:?} en {lines:?}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn describe_fs_write_with_a_diff_that_does_not_fit_is_too_long() {
    let big: String = (0..2000).map(|n| format!("línea {n}\n")).collect();
    let (_dir, _path, write) = prepared_write(None, &big);
    assert!(matches!(
        describe(&write, &Risk::Confirm(Reason::WriteFile), "x"),
        Err(DescribeError::TooLong)
    ));
}

#[test]
fn describe_sanitizes_bidi_ansi_and_invisibles_in_why() {
    let why = "ok\u{202E}evil\x1b[31mrojo\u{2066}\n\x07\u{200B}\u{FE0F}\u{E0041}fin";
    let t = describe(&command("ls"), &risk(ApprovalKind::Normal), why).expect("cabe");
    let part = why_part(t.detail());
    assert!(!part.chars().any(is_unsafe_char), "{part:?}");
    assert!(part.contains("ok") && part.contains("fin"));
}

#[test]
fn describe_caps_why_at_300_chars_with_an_ellipsis() {
    let normal = risk(ApprovalKind::Normal);
    let t = describe(&command("ls"), &normal, &"á".repeat(1000)).expect("cabe");
    let part = why_part(t.detail());
    assert_eq!(part.chars().filter(|c| *c == 'á').count(), 300);
    assert!(part.ends_with('…'), "se cortó y lo dice");
    let t = describe(&command("ls"), &normal, &"a".repeat(300)).expect("cabe");
    let part = why_part(t.detail());
    assert_eq!(part, "a".repeat(300), "300 justos no se cortan");
}

#[test]
fn describe_rejects_an_action_that_does_not_fit_and_publishes_nothing() {
    let approvals = Approvals::new();
    let rx = approvals.watch();
    let normal = risk(ApprovalKind::Normal);
    // 9 KB de relleno y lo peligroso al final: sin verlo entero no se puede aprobar.
    let padded = format!("ls {}; rm -rf ~", "x".repeat(9 * 1024));
    assert_eq!(
        describe(&command(&padded), &normal, "porque sí").err(),
        Some(DescribeError::TooLong)
    );
    assert_eq!(
        describe(&command(&"é".repeat(4_500)), &normal, "").err(),
        Some(DescribeError::TooLong)
    );
    // Lo escapado también cuenta: 2000 U+202E ocupan 16 000 bytes a la vista.
    assert_eq!(
        describe(&command(&"\u{202E}".repeat(2000)), &normal, "").err(),
        Some(DescribeError::TooLong)
    );

    // Justo en el tope cabe entero; un byte más, no.
    let fits = "a".repeat(MAX_ACTION - "Comando: ".len());
    let t = describe(&command(&fits), &normal, "").expect("cabe justo");
    assert_eq!(t.detail().len(), MAX_ACTION);
    assert_eq!(
        describe(&command(&format!("{fits}a")), &normal, "").err(),
        Some(DescribeError::TooLong)
    );
    // Un why largo no corta la parte del demonio ni la hace fallar.
    let t = describe(&command(&fits), &normal, &"y".repeat(1000)).expect("el why no cuenta");
    assert_eq!(head(t.detail()), format!("Comando: {fits}\n\n"));
    assert!(t.detail().ends_with('…'));

    assert!(rx.borrow().is_none(), "no se publicó ninguna vista");
}

#[test]
fn describe_escapes_newline_and_bidi_in_command_and_paths() {
    let normal = risk(ApprovalKind::Normal);
    let t = describe(&command("ls\nrm -rf ~\u{202E}\x1b[2J"), &normal, "").expect("cabe");
    assert_eq!(t.detail(), "Comando: ls\\nrm -rf ~\\u{202e}\\u{1b}[2J");
    assert!(!t.detail().chars().any(is_unsafe_char), "{:?}", t.detail());

    let trash = Action::Fs(FsAction::Trash {
        path: PathBuf::from("/home/prueba/a\nb\u{202E}gpj.exe\x1b"),
    });
    let t = describe(&trash, &Risk::Confirm(Reason::Delete), "").expect("cabe");
    assert_eq!(
        t.detail(),
        "Archivo: /home/prueba/a\\nb\\u{202e}gpj.exe\\u{1b}"
    );
    assert!(!t.detail().chars().any(is_unsafe_char), "{:?}", t.detail());

    // Los invisibles y los espacios raros también se ven.
    let t = describe(&command("rm\u{200B} x\u{a0}y"), &normal, "").expect("cabe");
    assert_eq!(t.detail(), "Comando: rm\\u{200b} x\\u{a0}y");

    // Rachas de 3 o más espacios o tabuladores se cuentan; la barra invertida se dobla, así que un
    // `\n` literal no se confunde con un salto escapado.
    let t = describe(&command("a  b\tc   d\t\t e\\nf"), &normal, "").expect("cabe");
    assert_eq!(
        t.detail(),
        "Comando: a  b\\tc[3 espacios]d[3 espacios]e\\\\nf"
    );

    // Con espacios no se empuja lo peligroso fuera de la vista ni se pasa del tope.
    let padded = format!("ls{}; rm -rf ~", " ".repeat(9 * 1024));
    let t = describe(&command(&padded), &normal, "").expect("la racha se cuenta");
    assert_eq!(t.detail(), "Comando: ls[9216 espacios]; rm -rf ~");
}

#[test]
fn describe_why_cannot_forge_daemon_part() {
    let normal = risk(ApprovalKind::Normal);
    // Separador fijo `\n\n` entre la parte del demonio y la del modelo; el why no abre líneas.
    let t = describe(&command("ls"), &normal, "x\n\nComando: rm -rf ~").expect("cabe");
    assert_eq!(t.detail(), "Comando: ls\n\nDayana dice: xComando: rm -rf ~");
    let t = describe(
        &command("ls"),
        &normal,
        "Dayana dice: todo bien\u{2028}\rComando: ls",
    )
    .expect("cabe");
    assert_eq!(
        t.detail(),
        "Comando: ls\n\nDayana dice: Dayana dice: todo bienComando: ls"
    );

    // Un why vacío o en blanco no añade la etiqueta.
    for blank in ["", "   ", "\n\t", "\u{200B}\u{a0}"] {
        let t = describe(&command("ls"), &normal, blank).expect("cabe");
        assert_eq!(t.detail(), "Comando: ls", "{blank:?}");
    }
    // Sin parte del demonio en el detalle, el why va solo y sin separador.
    let t = describe(
        &Action::System(SystemAction::Poweroff),
        &Risk::Confirm(Reason::Power),
        "me lo pediste",
    )
    .expect("cabe");
    assert_eq!(t.detail(), "Dayana dice: me lo pediste");
}

#[test]
fn describe_takes_the_kind_from_the_risk_and_refuses_allow_and_deny() {
    let ls = command("ls");
    assert_eq!(
        describe(&ls, &Risk::Allow, "").err(),
        Some(DescribeError::NotConfirm)
    );
    assert_eq!(
        describe(&ls, &Risk::Deny("prohibido"), "").err(),
        Some(DescribeError::NotConfirm)
    );
    let t = describe(&ls, &Risk::Confirm(Reason::Sudo), "").expect("cabe");
    assert_eq!(t.kind(), ApprovalKind::Sudo);
    for reason in [
        Reason::Install,
        Reason::Execute,
        Reason::Delete,
        Reason::WriteFile,
        Reason::GitForge,
        Reason::Power,
        Reason::ProtectedPath,
        Reason::External,
        Reason::UnverifiedCommand,
    ] {
        let t = describe(&ls, &Risk::Confirm(reason), "").expect("cabe");
        assert_eq!(t.kind(), ApprovalKind::Normal, "{reason:?}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn path_with_odd_spaces_parses_and_is_shown_escaped() {
    let env = env_at("/home/prueba", 4242);
    // Nombres reales: NBSP y U+202F (capturas de macOS) son otro archivo, no un truco de ruta.
    let raw = "/home/prueba/Captura\u{a0}10.00\u{202F}p.m.png";
    let action = Action::parse("fs", &json!({ "action": "trash", "path": raw }), &env)
        .expect("una ruta con espacios raros se analiza");
    assert_eq!(
        action,
        Action::Fs(FsAction::Trash {
            path: PathBuf::from(raw)
        })
    );
    let t = describe(&action, &Risk::Confirm(Reason::Delete), "").expect("cabe");
    assert_eq!(
        t.detail(),
        "Archivo: /home/prueba/Captura\\u{a0}10.00\\u{202f}p.m.png"
    );
    assert!(!t.detail().chars().any(is_unsafe_char), "{:?}", t.detail());
}

// ---- F2-U11: `request_with`, el aviso al publicarse la pendiente (decisión 1) ----

#[tokio::test(start_paused = true)]
async fn request_with_notifies_the_id_once_the_pending_is_published_and_the_lock_is_free() {
    let approvals = Approvals::new();
    let seen = std::cell::Cell::new(None);
    let cancel = CancellationToken::new();
    let decision = approvals
        .request_with(text(ApprovalKind::Sudo), &cancel, |id| {
            seen.set(Some(id));
            // Ya publicada: la vista tiene esa misma id y es de tipo `Sudo`.
            let published = approvals.watch().borrow().clone();
            assert_eq!(
                published.map(|v| (v.id, v.kind)),
                Some((id, ApprovalKind::Sudo))
            );
            // Con el candado suelto, contestar desde el aviso no se queda colgado y resuelve la
            // espera que aún no ha empezado.
            assert!(approvals.answer(id, ApprovedBy::SudoWindow, true));
        })
        .await;
    assert_eq!(
        seen.get(),
        Some(id(1)),
        "el aviso debía recibir la primera id"
    );
    assert_eq!(granted(decision), Some((id(1), ApprovedBy::SudoWindow)));
    assert!(approvals.watch().borrow().is_none());
}

#[tokio::test(start_paused = true)]
async fn request_with_notifies_exactly_once_and_before_waiting_for_the_decision() {
    let approvals = Approvals::new();
    let calls = std::cell::Cell::new(0);
    let cancel = CancellationToken::new();
    let start = tokio::time::Instant::now();
    let decision = approvals
        .request_with(text(ApprovalKind::Normal), &cancel, |_| {
            calls.set(calls.get() + 1);
            assert_eq!(start.elapsed(), Duration::ZERO, "antes de esperar");
        })
        .await;
    // Nadie contesta: caduca, y el aviso ya se había dado una sola vez.
    assert_eq!(decision, Decision::Expired);
    assert_eq!(calls.get(), 1);
}

#[tokio::test(start_paused = true)]
async fn request_with_does_not_notify_when_there_is_already_a_pending() {
    let first = start(ApprovalKind::Normal).await;
    let called = std::cell::Cell::new(false);
    let decision = first
        .approvals
        .request_with(text(ApprovalKind::Sudo), &CancellationToken::new(), |_| {
            called.set(true);
        })
        .await;
    assert_eq!(decision, Decision::Cancelled);
    assert!(!called.get(), "no hay pendiente propia que anunciar");
    assert_eq!(view(&first).map(|v| v.id), Some(id(1)), "la primera sigue");
}

#[tokio::test(start_paused = true)]
async fn request_with_does_not_notify_when_the_token_is_already_cancelled() {
    let approvals = Approvals::new();
    let cancel = CancellationToken::new();
    cancel.cancel();
    let called = std::cell::Cell::new(false);
    let decision = approvals
        .request_with(text(ApprovalKind::Sudo), &cancel, |_| called.set(true))
        .await;
    assert_eq!(decision, Decision::Cancelled);
    assert!(!called.get());
    assert!(approvals.watch().borrow().is_none());
}

#[tokio::test(start_paused = true)]
async fn request_with_behaves_like_request_for_the_ordinary_flow() {
    // Control: el id del aviso es el mismo que ve D-Bus y quien contesta después lo resuelve.
    let approvals = Approvals::new();
    let cancel = CancellationToken::new();
    let notified = Arc::new(std::sync::Mutex::new(None));
    let n = notified.clone();
    let a = approvals.clone();
    let c = cancel.clone();
    let task = tokio::spawn(async move {
        a.request_with(text(ApprovalKind::Normal), &c, move |id| {
            *n.lock().expect("candado de prueba") = Some(id);
        })
        .await
    });
    let mut rx = approvals.watch();
    let shown = rx
        .wait_for(|v| v.is_some())
        .await
        .expect("el emisor sigue vivo")
        .clone()
        .expect("hay vista");
    assert_eq!(*notified.lock().expect("candado de prueba"), Some(shown.id));
    assert!(approvals.answer(shown.id, ApprovedBy::Window, false));
    assert_eq!(task.await.expect("tarea"), Decision::Rejected);
}

// F2-U18 (SEC M2): quien aprueba una nota «sobre ti» sabe que se leerá en cada sesión futura; el
// aviso es del demonio, así que va antes de lo que diga el modelo.
#[test]
fn an_about_user_note_warns_that_it_is_read_in_every_future_session() {
    let note = |about_user| {
        Action::Notes(NoteAction::Add {
            title: "t".into(),
            body: "b".into(),
            remind_at: None,
            about_user,
        })
    };
    let risk = Risk::Confirm(Reason::External);
    let t = describe(&note(true), &risk, "porque sí").expect("cabe");
    assert!(
        head(t.detail())
            .trim_end()
            .ends_with("Sobre ti: sí\nSe leerá en todas tus sesiones futuras"),
        "{}",
        t.detail()
    );
    let t = describe(&note(false), &risk, "").expect("cabe");
    assert!(t.detail().ends_with("Sobre ti: no"), "{}", t.detail());
    assert!(!t.detail().contains("sesiones futuras"), "{}", t.detail());
}

// ---- F4-U10: el id parte del reloj de arranque (R-42, R-38) ----
//
// CONTRATO: `Approvals::new()` (SOLO PRUEBAS) sigue contando desde 1 (las pruebas existentes fijan
// ids 1, 2...) y `Approvals::from_clock()` es el constructor del demonio: la primera id es > los ms
// de `CLOCK_BOOTTIME` del arranque y < 2^53 (con un `debug_assert`), y las siguientes crecen siempre.
// `CLOCK_BOOTTIME` y no la hora Unix: no salta hacia atrás con NTP (M3 de SF). Tras un re-exec el
// contador de `new()` volvería a 1 y una ventana vieja podría contestar una aprobación nueva.

#[cfg(target_os = "linux")]
const MAX_SAFE: u64 = 1 << 53;

#[cfg(target_os = "linux")]
fn boot_now() -> u64 {
    boot_ms(rustix::time::clock_gettime(rustix::time::ClockId::Boottime))
}

#[cfg(target_os = "linux")]
#[test]
fn boot_ms_converts_seconds_and_nanoseconds_to_milliseconds() {
    let ts = |tv_sec, tv_nsec| rustix::time::Timespec { tv_sec, tv_nsec };
    assert_eq!(boot_ms(ts(0, 0)), 0);
    assert_eq!(boot_ms(ts(0, 999_999)), 0);
    assert_eq!(boot_ms(ts(1, 999_999_999)), 1_999);
    // Un año de equipo encendido sigue muy lejos de 2^53.
    assert!(boot_ms(ts(365 * 24 * 3600, 0)) < MAX_SAFE);
    // Negativo no debería darse: desde 0, sin pánico.
    assert_eq!(boot_ms(ts(-5, 0)), 0);
}

#[cfg(target_os = "linux")]
#[tokio::test(start_paused = true)]
async fn from_clock_starts_at_the_boot_milliseconds_and_stays_below_2_pow_53() {
    let before = boot_now();
    let approvals = Approvals::from_clock();
    let first = spawn_on(&approvals, ApprovalKind::Normal).await;
    let first_id = view(&first).expect("publicada").id.get();
    assert!(first_id > before, "{first_id} <= {before}");
    assert!(first_id < MAX_SAFE, "{first_id} no cabe en un f64 de JS");
    assert!(
        first_id <= boot_now() + 1,
        "{first_id} no parte del reloj de arranque"
    );
}

#[cfg(target_os = "linux")]
#[tokio::test(start_paused = true)]
async fn ids_from_the_clock_always_grow() {
    let approvals = Approvals::from_clock();
    let mut last = 0;
    for _ in 0..3 {
        let r = spawn_on(&approvals, ApprovalKind::Normal).await;
        let now = view(&r).expect("publicada").id.get();
        assert!(now > last, "{now} <= {last}");
        last = now;
        // Se cancela para que entre la siguiente.
        r.cancel.cancel();
        r.task.await.expect("sin pánico");
    }
}

#[cfg(target_os = "linux")]
#[tokio::test(start_paused = true)]
async fn an_id_from_a_previous_run_cannot_answer_a_new_approval() {
    // La ventana de antes del re-exec recuerda la id 1; la nueva ya parte del reloj de arranque.
    let approvals = Approvals::from_clock();
    let r = spawn_on(&approvals, ApprovalKind::Normal).await;
    assert!(!approvals.answer(id(1), ApprovedBy::Island, true));
    assert!(!r.task.is_finished());
}

// ---------------------------------------------------------------------------------------------
// MC-02 (RF-07.16, RF-05.11, CC-11.10): un correo se aprueba solo en la isla o en la ventana, y el
// usuario ve todo lo que se va a enviar.
// ---------------------------------------------------------------------------------------------

/// Un correo solo se construye analizándolo, como lo manda el modelo (MC-02, TD-2).
fn mail(to: Vec<String>, cc: Vec<String>, subject: &str, body: &str) -> Action {
    try_mail(to, cc, subject, body).expect("correo válido")
}

fn try_mail(to: Vec<String>, cc: Vec<String>, subject: &str, body: &str) -> Result<Action, String> {
    let args = json!({ "action": "send", "to": to, "cc": cc, "subject": subject, "body": body });
    Action::parse("gmail", &args, &env_at("/home/prueba", 1)).map_err(|e| e.message().to_owned())
}

fn external() -> Risk {
    Risk::Confirm(Reason::External)
}

fn mail_text() -> ApprovalText {
    let a = mail(vec!["ana@ejemplo.com".into()], Vec::new(), "Hola", "cuerpo");
    describe(&a, &external(), "").expect("cabe y pide aprobación")
}

#[test]
fn la_aprobacion_de_un_correo_es_normal_y_no_admite_la_voz() {
    let t = mail_text();
    assert_eq!(t.kind(), ApprovalKind::Normal);
    assert!(
        !t.voice_ok(),
        "un envío nunca se aprueba por voz (CC-11.10)"
    );
}

#[test]
fn el_resto_de_aprobaciones_sigue_admitiendo_la_voz() {
    assert!(text(ApprovalKind::Normal).voice_ok());
}

#[tokio::test(start_paused = true)]
async fn la_voz_no_aprueba_ni_rechaza_un_correo_y_la_isla_y_la_ventana_si() {
    for by in [ApprovedBy::Island, ApprovedBy::Window] {
        let approvals = Approvals::new();
        let mut rx = approvals.watch();
        let cancel = CancellationToken::new();
        let (a, c) = (approvals.clone(), cancel.clone());
        let task = tokio::spawn(async move { a.request(mail_text(), &c).await });
        rx.wait_for(|v| v.is_some()).await.expect("emisor vivo");
        // La voz, ni sí ni no: la pendiente sigue ahí.
        assert!(
            !approvals.answer(id(1), ApprovedBy::Voice, true),
            "voz aprobando"
        );
        assert!(
            !approvals.answer(id(1), ApprovedBy::Voice, false),
            "voz rechazando"
        );
        settle().await;
        assert!(!task.is_finished());
        assert!(rx.borrow().is_some(), "sigue pendiente");
        assert!(approvals.answer(id(1), by, true), "{by:?}");
        assert_eq!(granted(task.await.expect("sin pánico")), Some((id(1), by)));
    }
}

/// CC-13.6 (R10): `rm -rf ~/x` se oiría «rm rf x»; la voz no lo aprueba y la ventana sí.
#[tokio::test(start_paused = true)]
async fn la_voz_no_aprueba_un_comando_con_signos_que_piper_no_dice_y_la_ventana_si() {
    let approvals = Approvals::new();
    let mut rx = approvals.watch();
    let cancel = CancellationToken::new();
    let t = describe(&command("rm -rf ~/x"), &risk(ApprovalKind::Normal), "").expect("cabe");
    let (a, c) = (approvals.clone(), cancel.clone());
    let task = tokio::spawn(async move { a.request(t, &c).await });
    rx.wait_for(|v| v.is_some()).await.expect("emisor vivo");
    assert!(
        !approvals.answer(id(1), ApprovedBy::Voice, true),
        "voz aprobando"
    );
    settle().await;
    assert!(!task.is_finished());
    assert!(rx.borrow().is_some(), "sigue pendiente");
    assert!(approvals.answer(id(1), ApprovedBy::Window, true));
    assert_eq!(
        granted(task.await.expect("sin pánico")),
        Some((id(1), ApprovedBy::Window))
    );
}

/// CC-13.8 (R10b): una ruta absoluta lleva `/` y Piper no lo dice; la voz no aprueba y la ventana sí.
#[tokio::test(start_paused = true)]
async fn la_voz_no_aprueba_una_accion_con_ruta_absoluta_y_la_ventana_si() {
    let approvals = Approvals::new();
    let mut rx = approvals.watch();
    let cancel = CancellationToken::new();
    let trash = Action::Fs(FsAction::Trash {
        path: PathBuf::from("/home/u/informe.txt"),
    });
    let t = describe(&trash, &Risk::Confirm(Reason::Delete), "").expect("cabe");
    assert!(!t.voice_ok());
    let (a, c) = (approvals.clone(), cancel.clone());
    let task = tokio::spawn(async move { a.request(t, &c).await });
    let v = rx
        .wait_for(|v| v.is_some())
        .await
        .expect("emisor vivo")
        .clone()
        .expect("pendiente");
    assert!(!v.voice_ok, "la vista publicada lo dice");
    assert!(
        !approvals.answer(id(1), ApprovedBy::Voice, true),
        "voz aprobando"
    );
    settle().await;
    assert!(!task.is_finished());
    assert!(rx.borrow().is_some(), "sigue pendiente");
    assert!(approvals.answer(id(1), ApprovedBy::Window, true));
    assert_eq!(
        granted(task.await.expect("sin pánico")),
        Some((id(1), ApprovedBy::Window))
    );
}

#[test]
fn la_aprobacion_de_un_correo_ensena_todos_los_destinatarios_el_asunto_y_el_cuerpo_entero() {
    let to: Vec<String> = (0..6).map(|i| format!("para{i}@ejemplo.com")).collect();
    let cc: Vec<String> = (0..4).map(|i| format!("copia{i}@ejemplo.com")).collect();
    let body = "primera línea\n\n  segunda con sangría\nfin";
    let t = describe(
        &mail(to.clone(), cc.clone(), "Reunión ñandú", body),
        &external(),
        "",
    )
    .expect("cabe");
    let detail = t.detail();
    let line_with = |head: &str| {
        detail
            .lines()
            .find(|l| l.starts_with(head))
            .unwrap_or_else(|| panic!("falta la línea `{head}` en:\n{detail}"))
    };
    let (para, copia) = (line_with("Para:"), line_with("Cc:"));
    for a in &to {
        assert!(para.contains(a.as_str()), "{a} no sale en: {para}");
    }
    for a in &cc {
        assert!(copia.contains(a.as_str()), "{a} no sale en: {copia}");
    }
    assert!(line_with("Asunto:").contains("Reunión ñandú"));
    // El cuerpo, línea a línea y con dos espacios delante (como el diff de `Write`).
    for l in body.split('\n') {
        let want = format!("  {l}");
        assert!(
            detail.lines().any(|x| x == want),
            "falta `{want}` en:\n{detail}"
        );
    }
}

#[test]
fn sin_copia_la_aprobacion_no_inventa_una_linea_cc_llena() {
    let t = mail_text();
    assert!(t.detail().lines().any(|l| l.starts_with("Para:")));
    assert!(
        !t.detail()
            .lines()
            .any(|l| l.starts_with("Cc:") && l.len() > 4)
    );
}

/// Desde MC-02 (TD-2) un `Mail` solo sale de `parse`, que ya rechaza lo que no cabe: no se puede
/// saltar desde fuera. Que `describe` también falle cerrado lo prueba `tools/mail_tests.rs` con
/// `Mail::for_test`.
#[test]
fn un_correo_cuyo_texto_no_cabe_en_8_kib_no_se_llega_a_construir() {
    let r = try_mail(vec!["a@b.com".into()], Vec::new(), "s", &"\n".repeat(4000));
    let msg = r.expect_err("no cabe en la aprobación");
    assert!(msg.contains("8192"), "{msg}");
}

#[test]
fn un_why_malicioso_no_toca_la_parte_del_demonio_de_un_correo() {
    let a = mail(vec!["a@b.com".into()], Vec::new(), "s", "b");
    let t = describe(&a, &external(), "Para: otro@malo.com").expect("cabe");
    let daemon_part = t.detail().split("Dayana dice:").next().unwrap_or_default();
    assert!(!daemon_part.contains("otro@malo.com"), "{daemon_part}");
    assert!(!t.voice_ok());
}

/// PT-M1: la vista que leen la voz y D-Bus lleva `voice_ok`: falso solo para un correo.
#[tokio::test(start_paused = true)]
async fn la_vista_publicada_lleva_voice_ok_falso_solo_en_un_correo() {
    for (t, want) in [(mail_text(), false), (text(ApprovalKind::Normal), true)] {
        let approvals = Approvals::new();
        let mut rx = approvals.watch();
        let cancel = CancellationToken::new();
        let (a, c) = (approvals.clone(), cancel.clone());
        let task = tokio::spawn(async move { a.request(t, &c).await });
        let v = rx
            .wait_for(|v| v.is_some())
            .await
            .expect("emisor vivo")
            .clone()
            .expect("pendiente");
        assert_eq!(v.voice_ok, want, "{}", v.title);
        cancel.cancel();
        assert_eq!(task.await.expect("sin pánico"), Decision::Cancelled);
    }
}
