//! Lo que no se ve desde fuera: la tabla de lo denegado y una sesión con herramientas
//! congeladas distintas de las que conoce `parse` (G2 de U07a, PT m4 y m7).

use std::cell::Cell;
use std::path::Path;

use dayana_common::db::{Approval, Db, NewAction, Outcome};
use serde_json::json;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::agent::Channel;
use crate::agent::session::Session;
use crate::daemon::TurnState;
use crate::exec::{CommandRunner, Executor};
use crate::policy::Denied;
use crate::policy::approval::{ApprovalId, Approvals, Decision};
use crate::policy::caller::SudoSlot;
use crate::policy::risk::{Reason, Recent, Risk};
use crate::providers::Router;
use crate::tools::{self, UNKNOWN_TOOL};

use super::gate::*;
use super::steps::*;
use super::*;
use crate::exec::{CmdOutput, CmdSpec};
use crate::policy::approval::{ApprovedBy, Granted};
use crate::tools::ToolSpec;

/// Si el bucle llegara a lanzar algo, la prueba falla aquí.
struct NoRunner;

impl CommandRunner for NoRunner {
    async fn run(&self, _spec: CmdSpec, _cancel: &CancellationToken) -> CmdOutput {
        panic!("no debía ejecutarse nada");
    }
}

#[tokio::test]
async fn a_tool_missing_from_the_frozen_session_is_unknown_even_if_parse_knows_it() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("dayana.db");
    let db = Db::open(&path).expect("BD");
    let frozen: Vec<ToolSpec> = tools::specs()
        .into_iter()
        .filter(|t| t.name != "run_command")
        .collect();
    let s = Session::new(&db, Channel::Text, "p".into(), frozen.into(), "x", None).expect("sesión");
    let (executor, approvals) = (Executor::new(NoRunner), Approvals::new());
    let sudo = SudoSlot::new(std::sync::Arc::clone(&approvals));
    let state = watch::channel(TurnState::Thinking).0;
    let tools = ToolCtx {
        executor: &executor,
        approvals: &approvals,
        sudo: &sudo,
        daemon_exe: Path::new("/nonexistent/dayana"),
        home: dir.path(),
        config_dir: &dir.path().join(".config/dayana"),
        data_dir: &dir.path().join(".local/share/dayana"),
        uid: 1000,
        daemon_pid: 1,
        state: &state,
        apps_off: dayana_common::config::AppsOff::default(),
    };
    let (router, cancel) = (Router::new(Vec::new()), CancellationToken::new());
    let ctx = TurnCtx {
        db: &db,
        router: &router,
        tools: &tools,
        now: "2026-11-10 10:00",
        cancel: &cancel,
        tainted: Cell::new(false),
        expired: Cell::new(false),
        logged: Default::default(),
    };
    let args = json!({"command": "ls", "why": "prueba"});
    let (out, _, go_on) = call(&ctx, &s, "run_command", &args, true).await;
    assert!(go_on.is_ok());
    assert_eq!(out.content, UNKNOWN_TOOL);
    assert!(out.is_error());
    let conn = rusqlite::Connection::open(&path).expect("leer");
    let rows: i64 = conn
        .query_row("SELECT count(*) FROM actions", [], |r| r.get(0))
        .expect("contar");
    assert_eq!(rows, 0, "sin `Action` no hay fila");
}

// TD N3: todo `Confirm` pide aprobación en la fila; lo libre y lo prohibido, no.
#[test]
fn every_confirm_needs_approval_in_its_row_and_nothing_else_does() {
    for reason in [
        Reason::Sudo,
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
        let risk = Risk::Confirm(reason);
        assert_eq!(risk_columns(Some(risk)), (risk.as_log(), true), "{risk:?}");
    }
    assert_eq!(risk_columns(Some(Risk::Allow)), ("Allow".into(), false));
    assert_eq!(
        risk_columns(Some(Risk::Deny("x"))),
        ("Deny(\"x\")".into(), false)
    );
    assert_eq!(risk_columns(None), ("sin_clasificar".into(), false));
}

#[test]
fn a_rejection_tells_the_model_not_to_try_another_way() {
    let text = denied_text(Denied::Rejected);
    assert!(text.contains("otro camino"), "{text}");
    assert!(text.contains("no se ejecutó"), "{text}");
    assert_eq!(
        denied_text(Denied::Expired),
        "nadie lo aprobó a tiempo; no se ejecutó y no lo pidas otra vez en este turno"
    );
}

#[test]
fn denied_rows_follow_the_answer_and_a_wrong_approver_is_a_rejection() {
    let window = Approval::Approved(ApprovedBy::Window);
    let not_run = Outcome::NotExecuted;
    assert_eq!(
        denied_row(Denied::WrongApprover, window),
        (Approval::Rejected, not_run)
    );
    assert_eq!(
        denied_row(Denied::Forbidden("x"), window),
        (window, not_run)
    );
    assert_eq!(
        denied_row(Denied::NotAsked, Approval::NotRequired),
        (Approval::NotRequired, not_run)
    );
    assert_eq!(
        denied_row(Denied::Forbidden("x"), Approval::NotRequired),
        (Approval::NotRequired, not_run)
    );
    assert_eq!(
        denied_row(Denied::Rejected, answered(&Decision::Rejected)),
        (Approval::Rejected, not_run)
    );
    assert_eq!(
        denied_row(Denied::Expired, answered(&Decision::Expired)),
        (Approval::Expired, not_run)
    );
    assert_eq!(
        denied_row(Denied::Cancelled, answered(&Decision::Cancelled)),
        (Approval::Cancelled, Outcome::AuthCancelled)
    );
    // Quién aprobó llega tal cual a la fila.
    for by in [
        ApprovedBy::Voice,
        ApprovedBy::Island,
        ApprovedBy::Window,
        ApprovedBy::SudoWindow,
    ] {
        let id = ApprovalId::new(1).expect("1 no es 0");
        let decision = Decision::Approved(Granted::for_tests(id, by));
        assert_eq!(
            denied_row(Denied::Forbidden("x"), answered(&decision)).0,
            Approval::Approved(by)
        );
    }
    // Un «no» a quien no podía aprobar no lleva motivo de reclasificación.
    let Gate::Stop(_, entry) = denied(Denied::WrongApprover, window, Risk::Allow) else {
        panic!("debía denegarse");
    };
    assert_eq!(entry.motive, None);
}

// G2 de F2, R M1: «para» mientras se comprueba o se reautoriza no ejecuta nada y deja una fila
// veraz que la BD acepta: tras aprobar, `cancelada` con quien aprobó; sin aprobar, lo que contestó;
// antes de clasificar, `sin_clasificar` y no crítica (TD N4).
#[test]
fn a_cancel_while_checking_leaves_a_true_row_the_database_accepts() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Db::open(&dir.path().join("dayana.db")).expect("BD");
    let id = ApprovalId::new(1).expect("1 no es 0");
    let decision = Decision::Approved(Granted::for_tests(id, ApprovedBy::Window));
    let (approved, shown) = (answered(&decision), Risk::Confirm(Reason::Delete));
    let cases = [
        (
            cancelled_unchecked(),
            Approval::NotRequired,
            Outcome::Cancelled,
        ),
        (
            cancelled_after_answer(None, approved, shown),
            approved,
            Outcome::Cancelled,
        ),
        (
            cancelled_after_answer(Some(Denied::Rejected), Approval::Rejected, shown),
            Approval::Rejected,
            Outcome::NotExecuted,
        ),
        (
            cancelled_after_answer(Some(Denied::Cancelled), Approval::Cancelled, shown),
            Approval::Cancelled,
            Outcome::AuthCancelled,
        ),
    ];
    for (gate, approval, outcome) in cases {
        let Gate::Stop(out, entry) = gate else {
            panic!("no debía ejecutarse");
        };
        assert_eq!((entry.approval, out.outcome), (approval, outcome));
        assert_eq!(entry.duration_ms, None, "no llegó a lanzarse");
        let (risk, needs_approval) = risk_columns(entry.risk);
        // Sin aprobación es la de antes de clasificar: ni libre, ni prohibida, ni crítica.
        if approval == Approval::NotRequired {
            assert_eq!(entry.risk, None);
            assert_eq!((risk.as_str(), needs_approval), ("sin_clasificar", false));
        } else {
            assert_eq!((entry.risk, needs_approval), (Some(shown), true));
        }
        let row = NewAction {
            ts: "2026-11-12 10:00",
            session_id: None,
            tool: "fs",
            summary: "x",
            detail_json: None,
            risk: &risk,
            needs_approval,
            approval: entry.approval,
            outcome: out.outcome,
            exit_code: out.exit_code,
            duration_ms: entry.duration_ms,
        };
        db.insert_action(&row)
            .unwrap_or_else(|e| panic!("{approval:?}/{outcome:?}: {e}"));
    }
}

/// MC-02 (RF-07.16, RF-08.3): la fila del registro de un correo lleva a quién y el asunto, y nunca
/// el cuerpo, que es privado y puede ser largo.
#[test]
fn the_log_summary_of_a_mail_names_recipients_and_subject_but_never_the_body() {
    let body = "CUERPO-SECRETO-1234 con muchas palabras privadas";
    let mail = |body: &str| {
        tools::Action::Gmail(tools::GmailAction::Send(tools::Mail::for_test(
            &["ana@ejemplo.com", "luis@ejemplo.com"],
            &["copia@ejemplo.com"],
            "Asunto visible",
            body,
        )))
    };
    let action = mail(body);
    let line = summary(&action);
    for needle in [
        "ana@ejemplo.com",
        "luis@ejemplo.com",
        "copia@ejemplo.com",
        "Asunto visible",
    ] {
        assert!(line.contains(needle), "falta `{needle}` en: {line}");
    }
    assert!(
        !line.contains("CUERPO-SECRETO"),
        "el cuerpo llegó al registro: {line}"
    );
    assert!(!line.contains("palabras privadas"), "{line}");
    // Un cuerpo vacío o enorme no cambia lo que se registra.
    for other in [String::new(), "x".repeat(4096)] {
        assert_eq!(summary(&mail(&other)), line);
    }
}

// ---------- F6-SECa (CC-12.4): el turno copia lo reciente del ejecutor ----------

/// Todo sale con código 0: un `lock` «funciona» sin lanzar nada.
struct OkRunner;

impl CommandRunner for OkRunner {
    async fn run(&self, _spec: CmdSpec, _cancel: &CancellationToken) -> CmdOutput {
        CmdOutput {
            stdout: Vec::new(),
            stderr: Vec::new(),
            discarded_bytes: 0,
            launch_error: None,
            signal: None,
            exit_code: Some(0),
            timed_out: false,
            cancelled: false,
            left_running: false,
        }
    }
}

#[tokio::test(start_paused = true)]
async fn policy_env_copies_what_the_executor_ran_recently() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().expect("tempdir");
    // `system::run_in` busca `loginctl` en las carpetas del ejecutor antes de llamar al runner.
    let bin = dir.path().join("loginctl");
    std::fs::write(&bin, "#!/bin/sh\nexit 0\n").expect("escribir loginctl");
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).expect("permisos");
    let executor = Executor::new(OkRunner).with_system_dirs(vec![dir.path().to_path_buf()]);
    let approvals = Approvals::new();
    let sudo = SudoSlot::new(std::sync::Arc::clone(&approvals));
    let state = watch::channel(TurnState::Thinking).0;
    let tools = ToolCtx {
        executor: &executor,
        approvals: &approvals,
        sudo: &sudo,
        daemon_exe: Path::new("/nonexistent/dayana"),
        home: dir.path(),
        config_dir: &dir.path().join(".config/dayana"),
        data_dir: &dir.path().join(".local/share/dayana"),
        // los reales: `process::kill` solo cierra procesos del usuario con la cadena del demonio
        uid: rustix::process::getuid().as_raw(),
        daemon_pid: std::process::id(),
        state: &state,
        apps_off: dayana_common::config::AppsOff::default(),
    };
    assert_eq!(tools.policy_env(false).recent, Recent::default());
    let lock = crate::tools::Action::System(crate::tools::SystemAction::Lock);
    let a = crate::policy::authorize(lock, &tools.policy_env(false), None).expect("Allow");
    let out = executor.run(a, &CancellationToken::new()).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    // un cierre real de un `sleep` hijo, para que también cuente `kills_last_minute`
    #[allow(clippy::disallowed_methods)] // dentro de `spawn_own`, como el ejecutor
    let (mut child, _own) = crate::reaper::spawn_own(
        || std::process::Command::new("sleep").arg("1000").spawn(),
        |c: &std::process::Child| Some(c.id()),
    )
    .expect("lanzar sleep");
    // `spawn` vuelve antes del `execve`: hasta entonces `/proc` da el ejecutable de la prueba.
    let status = format!("/proc/{}/status", child.id());
    for _ in 0..5000 {
        if std::fs::read_to_string(&status).is_ok_and(|st| st.starts_with("Name:\tsleep\n")) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let kill =
        crate::tools::Action::System(crate::tools::SystemAction::ProcessKill { pid: child.id() });
    let a = crate::policy::authorize(kill, &tools.policy_env(false), None).expect("Allow");
    let out = executor.run(a, &CancellationToken::new()).await;
    if child.kill().is_err() {
        // ya lo cerró el ejecutor
    }
    child.wait().expect("recoger sleep");
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(tools.policy_env(false).recent, executor.recent());
    let got = tools.policy_env(true).recent;
    assert!(got.power_recently);
    assert_eq!(got.kills_last_minute, 1);
}

// ---------- MB-16 (RF-06.8, ADR-46, D-38): la tabla de `mood_for` ----------
//
// CONTRATO (para `gan-generator`): módulo nuevo `agent/turn/mood.rs`, declarado con `mod mood;`:
//   pub(super) fn mood_for(actions: &[(Outcome, Approval)]) -> Option<WireMood>
// Cada par es el `outcome` y el `approval` de una fila de `actions` del turno. Devuelve
// `Some(Happy)`, `Some(Celebrate)` o `None`; nunca `Wink` (el guiño es de la voz).
// «Crítica» = `approval != NotRequired`.

mod mood_table {
    use dayana_common::dbus_api::WireMood;

    use super::super::mood::mood_for;
    use super::*;

    const FREE: Approval = Approval::NotRequired;
    const YES: Approval = Approval::Approved(ApprovedBy::Window);

    #[test]
    fn no_actions_gives_no_mood() {
        assert_eq!(mood_for(&[]), None);
    }

    #[test]
    fn all_ok_without_approvals_is_happy() {
        assert_eq!(mood_for(&[(Outcome::Ok, FREE)]), Some(WireMood::Happy));
        let three = [(Outcome::Ok, FREE); 3];
        assert_eq!(mood_for(&three), Some(WireMood::Happy));
    }

    #[test]
    fn an_approved_critical_ok_makes_it_celebrate() {
        assert_eq!(mood_for(&[(Outcome::Ok, YES)]), Some(WireMood::Celebrate));
        let mixed = [(Outcome::Ok, FREE), (Outcome::Ok, YES), (Outcome::Ok, FREE)];
        assert_eq!(mood_for(&mixed), Some(WireMood::Celebrate));
        for by in [
            ApprovedBy::Voice,
            ApprovedBy::Island,
            ApprovedBy::Window,
            ApprovedBy::SudoWindow,
        ] {
            let one = [(Outcome::Ok, Approval::Approved(by))];
            assert_eq!(mood_for(&one), Some(WireMood::Celebrate), "{by:?}");
        }
    }

    /// Un fallo, un rechazo o una caducidad en CUALQUIER acción: ninguna emoción alegre, aunque el
    /// resto haya salido bien y aunque haya una crítica aprobada.
    #[test]
    fn any_failure_rejection_or_expiry_gives_no_mood() {
        let bad_outcomes = [
            Outcome::Error,
            Outcome::Cancelled,
            Outcome::NotExecuted,
            Outcome::AuthCancelled,
        ];
        let bad_approvals = [Approval::Rejected, Approval::Expired, Approval::Cancelled];
        let mut bad: Vec<(Outcome, Approval)> = Vec::new();
        for o in bad_outcomes {
            bad.extend([(o, FREE), (o, YES)]);
        }
        for a in bad_approvals {
            // Lo normal tras un rechazo o caducidad: la acción no se ejecutó.
            bad.push((Outcome::NotExecuted, a));
            // Y por si llegara con un `ok` incoherente: la aprobación mala manda.
            bad.push((Outcome::Ok, a));
        }
        for b in &bad {
            assert_eq!(mood_for(&[*b]), None, "sola: {b:?}");
            // En cualquier posición, entre acciones buenas.
            let sandwich = [(Outcome::Ok, YES), *b, (Outcome::Ok, FREE)];
            assert_eq!(mood_for(&sandwich), None, "con otras ok: {b:?}");
            assert_eq!(
                mood_for(&[*b, (Outcome::Ok, YES)]),
                None,
                "al principio: {b:?}"
            );
            assert_eq!(mood_for(&[(Outcome::Ok, YES), *b]), None, "al final: {b:?}");
        }
    }

    #[test]
    fn mood_for_never_returns_the_wink() {
        let all = [
            Outcome::Ok,
            Outcome::Error,
            Outcome::Cancelled,
            Outcome::NotExecuted,
            Outcome::AuthCancelled,
        ];
        let approvals = [
            FREE,
            YES,
            Approval::Rejected,
            Approval::Expired,
            Approval::Cancelled,
        ];
        for o in all {
            for a in approvals {
                assert_ne!(mood_for(&[(o, a)]), Some(WireMood::Wink), "{o:?}/{a:?}");
            }
        }
    }
}

/// MC-03 (RF-08.3): la fila del registro de `drive` lleva la ruta, el id o la consulta, y nunca el
/// contenido del archivo ni lo que `fs::prepare` calculó (el plan es privado).
#[test]
fn the_log_summary_of_a_drive_action_names_the_target_but_never_content_or_plan() {
    let dir = tempfile::TempDir::new().expect("tmp");
    let path = dir.path().join("informe.pdf");
    std::fs::write(&path, "CONTENIDO-SECRETO-1234").expect("archivo");
    let env = crate::policy::risk::PolicyEnv::for_tests(dir.path(), 1);
    let raw = tools::Action::Drive(tools::DriveAction::Upload {
        path: path.clone(),
        plan: None,
    });
    let prepared = tools::fs::prepare(raw.clone(), &env).expect("preparar");
    let line = summary(&raw);
    assert!(line.contains("informe.pdf"), "{line}");
    assert!(!line.contains("CONTENIDO-SECRETO"), "{line}");
    // Con o sin plan, la misma línea: el plan no sale por el registro.
    assert_eq!(summary(&prepared), line);
    let down = tools::Action::Drive(tools::DriveAction::Download {
        id: tools::DriveId::try_from("1aB_c-D").expect("id válido"),
        path: path.clone(),
    });
    let line = summary(&down);
    assert!(
        line.contains("1aB_c-D") && line.contains("informe.pdf"),
        "{line}"
    );
    let list = tools::Action::Drive(tools::DriveAction::List {
        query: Some("factura".into()),
        folder_id: Some(tools::DriveId::try_from("root").expect("id válido")),
    });
    let line = summary(&list);
    assert!(line.contains("factura") && line.contains("root"), "{line}");
}

/// MC-03 (SF): el registro marca «puede haber subido» solo en `drive` y solo con el prefijo fijo;
/// el de Gmail sigue con el suyo. Desde `tests/turn.rs` no se llega al PUT: el *bearer* nunca sale
/// a un servidor local (`is_google_api_url`).
#[test]
fn the_unknown_motive_is_the_one_of_the_tool_that_may_have_sent_something() {
    let out = |content: &str, outcome| crate::exec::ToolOutput {
        content: content.to_owned(),
        outcome,
        exit_code: None,
    };
    let motive = |a: &tools::Action, o: &crate::exec::ToolOutput| {
        unknown_check(a).filter(|(said, _)| said(o)).map(|(_, m)| m)
    };
    let upload = tools::Action::Drive(tools::DriveAction::Upload {
        path: "/home/prueba/a.pdf".into(),
        plan: None,
    });
    let cut = out(
        &format!("{}: corte", crate::drive::UNKNOWN_UPLOADED),
        Outcome::Error,
    );
    assert_eq!(motive(&upload, &cut), Some("no_se_sabe_si_se_subio"));
    let stopped = out(
        &format!("{}: se canceló a mitad", crate::drive::UNKNOWN_UPLOADED),
        Outcome::Cancelled,
    );
    assert_eq!(motive(&upload, &stopped), Some("no_se_sabe_si_se_subio"));
    assert_eq!(motive(&upload, &out("No pude subir", Outcome::Error)), None);
    let mail = tools::Action::parse(
        "gmail",
        &json!({"action": "send", "to": ["a@b.com"], "subject": "s", "body": "b"}),
        &crate::policy::risk::PolicyEnv::for_tests("/home/prueba", 1),
    )
    .expect("correo");
    let unsent = out(
        &format!("{}: corte", crate::gmail::UNKNOWN_SENT),
        Outcome::Error,
    );
    assert_eq!(motive(&mail, &unsent), Some("no_se_sabe_si_se_envio"));
    // El prefijo de otra herramienta no cuenta.
    assert_eq!(motive(&mail, &cut), None);
    assert_eq!(motive(&upload, &unsent), None);
    let list = tools::Action::Drive(tools::DriveAction::List {
        query: None,
        folder_id: None,
    });
    assert!(
        unknown_check(&list).is_some(),
        "lo decide la salida, no la acción"
    );
    assert_eq!(motive(&list, &out("No hay archivos", Outcome::Ok)), None);
    let read = tools::Action::Fs(tools::FsAction::Read {
        path: "/home/prueba/a".into(),
    });
    assert!(unknown_check(&read).is_none());
}
