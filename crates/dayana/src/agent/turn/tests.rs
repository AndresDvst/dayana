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
#[cfg(target_os = "linux")]
use crate::policy::risk::Recent;
use crate::policy::risk::{Reason, Risk};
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
        Reason::ClaudeSignature(crate::policy::risk::ClaudeSig::Unsigned),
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

// AR-23: NVIDIA, al rechazar el usuario una escritura, dijo «rechazada (probablemente por permisos
// o aprobación del sistema)». El texto debe dejar claro que lo rechazó el usuario, para que el
// modelo no lo atribuya a permisos del sistema.
#[test]
fn a_rejection_says_the_user_rejected_it() {
    let text = denied_text(Denied::Rejected);
    assert!(text.contains("el usuario rechazó"), "{text}");
    assert!(!text.contains("sistema"), "{text}");
}

// El texto no cita las frases a evitar («no digas que no existe…»): citarlas las pone en el contexto
// del modelo. Cada fragmento se busca por separado y entero (sin cruzar el salto de línea del literal).
#[test]
fn a_rejection_tells_the_model_not_to_invent_reasons() {
    let text = denied_text(Denied::Rejected);
    assert!(text.contains("no hubo ningún error"), "{text}");
    assert!(text.contains("sin inventar motivos"), "{text}");
    // Nada de citar las frases a evitar ni de atribuirlo al sistema.
    for cited in ["no digas", "no existe", "permisos", "sistema"] {
        assert!(!text.contains(cited), "{cited}: {text}");
    }
}

// Quien aprobó desde donde no debía no rechazó nada: su texto no hereda el del rechazo del usuario.
#[test]
fn a_wrong_approver_text_does_not_say_the_user_rejected() {
    let text = denied_text(Denied::WrongApprover);
    assert!(!text.contains("rechaz"), "{text}");
    assert!(!text.contains("a propósito"), "{text}");
    assert!(!text.contains("no hubo ningún error"), "{text}");
}

// Sin aprobador (`--text` en Windows) nadie contestó: afirmar un rechazo sería mentirle al modelo.
#[test]
fn the_no_approver_text_does_not_claim_a_rejection() {
    let text = denied_text(Denied::NoApprover);
    assert!(
        text.contains("no hay forma de aprobar en este modo; no se ejecutó"),
        "{text}"
    );
    assert!(!text.contains("rechaz"), "{text}");
    assert!(!text.contains("el usuario"), "{text}");
    // Como en el rechazo: que no lo rodee por otro camino.
    assert!(text.contains("no lo intentes por otro camino"), "{text}");
}

/// Pasa `tool` con `args` por `gate` con las `approvals` dadas. `answer` es lo que contesta la
/// ventana (`None`: nadie contesta; vale para `Approvals::rejecting`, que no pregunta).
async fn gate_with_approvals(
    approvals: std::sync::Arc<Approvals>,
    tool: &str,
    args: serde_json::Value,
    answer: Option<bool>,
) -> Gate {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Db::open(&dir.path().join("dayana.db")).expect("BD");
    let executor = Executor::new(NoRunner);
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
    let router = Router::new(Vec::new());
    let cancel = CancellationToken::new();
    let ctx = TurnCtx {
        db: &db,
        router: &router,
        tools: &tools,
        now: "2026-11-16 10:00",
        cancel: &cancel,
        tainted: Cell::new(false),
        expired: Cell::new(false),
        logged: Default::default(),
    };
    let env = crate::policy::risk::PolicyEnv::for_tests(dir.path(), 1);
    let action = tools::Action::parse(tool, &args, &env).expect("acción válida");
    let run = gate(
        &ctx,
        action,
        env,
        crate::policy::recipients::UnverifiedRecipients::none(),
    );
    let ask = async {
        let Some(yes) = answer else { return };
        let mut rx = approvals.watch();
        let view = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if let Some(v) = rx.borrow_and_update().clone() {
                    return v;
                }
                rx.changed().await.expect("canal");
            }
        })
        .await
        .expect("debía preguntar");
        assert!(approvals.answer(view.id, ApprovedBy::Window, yes));
    };
    let (gated, ()) = tokio::join!(
        async { tokio::time::timeout(std::time::Duration::from_secs(10), run).await },
        ask
    );
    gated.expect("`gate` no debía quedarse esperando")
}

/// Sin aprobador, lo crítico se deniega al momento con el texto de «sin aprobador»; con la
/// aprobación rechazada de verdad, con el del rechazo del usuario.
#[tokio::test]
async fn the_gate_without_an_approver_denies_without_saying_the_user_rejected() {
    let poweroff = json!({"action": "poweroff"});
    let gated = gate_with_approvals(Approvals::rejecting(), "system", poweroff, None).await;
    let Gate::Stop(out, entry) = gated else {
        panic!("sin aprobador debía parar");
    };
    assert_eq!(out.outcome, Outcome::NotExecuted, "{}", out.content);
    assert!(
        out.content.contains("no hay forma de aprobar"),
        "{}",
        out.content
    );
    assert!(!out.content.contains("rechaz"), "{}", out.content);
    // La fila sigue diciendo que no se aprobó, y por qué: nadie podía hacerlo.
    assert_eq!(entry.approval, Approval::Rejected);
    assert_eq!(entry.motive, Some("sin_aprobador"));
}

/// La gemela: con un aprobador de verdad que contesta «no», el texto es el del rechazo del usuario
/// y no el de «sin aprobador» (si `has_approver` valiera siempre `false`, esto fallaría).
#[tokio::test]
async fn the_gate_with_an_approver_that_says_no_says_the_user_rejected() {
    let poweroff = json!({"action": "poweroff"});
    let gated = gate_with_approvals(Approvals::new(), "system", poweroff, Some(false)).await;
    let Gate::Stop(out, entry) = gated else {
        panic!("un «no» debía parar");
    };
    assert_eq!(out.outcome, Outcome::NotExecuted, "{}", out.content);
    assert!(out.content.contains("a propósito"), "{}", out.content);
    assert!(
        !out.content.contains("no hay forma de aprobar"),
        "{}",
        out.content
    );
    assert_eq!(entry.approval, Approval::Rejected);
    assert_eq!(entry.motive, None);
}

/// El `sudo` también pasa por `approve`: sin aprobador no se abre ventana y el texto es el mismo.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_sudo_without_an_approver_is_denied_as_no_approver() {
    let args = json!({"command": "sudo ls", "why": "prueba"});
    let gated = gate_with_approvals(Approvals::rejecting(), "run_command", args, None).await;
    let Gate::Stop(out, entry) = gated else {
        panic!("sin aprobador debía parar");
    };
    assert_eq!(out.outcome, Outcome::NotExecuted, "{}", out.content);
    assert_eq!(out.content, denied_text(Denied::NoApprover));
    assert_eq!(entry.approval, Approval::Rejected);
    assert_eq!(entry.motive, Some("sin_aprobador"));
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
        denied_row(Denied::NoApprover, answered(&Decision::Rejected)),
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
            cancelled_after_answer(Some(Denied::NoApprover), Approval::Rejected, shown),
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

#[cfg(target_os = "linux")]
/// Todo sale con código 0: un `lock` «funciona» sin lanzar nada.
struct OkRunner;

#[cfg(target_os = "linux")]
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

#[cfg(target_os = "linux")]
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

#[cfg(target_os = "linux")]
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
        folder: None,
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
        plan: None,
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
        folder: None,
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
    // MC-06 (M1): un borrador que quizá se creó lleva su motivo, no el del envío.
    let draft = tools::Action::parse(
        "gmail",
        &json!({"action": "draft", "to": ["a@b.com"], "subject": "s", "body": "b"}),
        &crate::policy::risk::PolicyEnv::for_tests("/home/prueba", 1),
    )
    .expect("borrador");
    let undrafted = out(
        &format!("{} (se canceló a mitad)", crate::gmail::UNKNOWN_DRAFTED),
        Outcome::Cancelled,
    );
    assert_eq!(
        motive(&draft, &undrafted),
        Some("no_se_sabe_si_se_creo_el_borrador")
    );
    assert_eq!(motive(&draft, &unsent), None);
    assert_eq!(motive(&mail, &undrafted), None);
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

// ================================================================ MC-04: preparación con red de `drive`
// `gate` pide a Drive el nombre, el tipo, el tamaño y el dueño antes de preguntar, solo en las
// acciones `Drive` con `id` y riesgo `Confirm`. Un servidor mínimo y local; sin red real.

const DRIVE_SCOPE: &str = "https://www.googleapis.com/auth/drive";

/// Acepta la primera conexión, no contesta y cancela entonces: la preparación ya está en vuelo, sin
/// esperar un tiempo fijo (R-6). La conexión queda abierta hasta el final de la prueba.
fn cancel_on_first_request(listener: tokio::net::TcpListener, cancel: CancellationToken) {
    tokio::spawn(async move {
        let held = listener.accept().await;
        cancel.cancel();
        std::future::pending::<()>().await;
        drop(held);
    });
}

/// Contesta lo que diga `routes` (`"MÉTODO /ruta"` → estado y cuerpo) y 500 a lo demás, una petición
/// por conexión. Devuelve la base y lo recibido (`"MÉTODO destino"`).
#[allow(clippy::let_underscore_must_use)] // el cliente puede cortar antes de leer
async fn mini_server(
    routes: Vec<(&'static str, u16, String)>,
) -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen2 = std::sync::Arc::clone(&seen);
    tokio::spawn(async move {
        loop {
            let (mut sock, _) = listener.accept().await.expect("accept");
            let mut buf = vec![0u8; 16384];
            let n = sock.read(&mut buf).await.unwrap_or(0);
            let head = String::from_utf8_lossy(&buf[..n]).into_owned();
            let mut line = head.lines().next().unwrap_or_default().split(' ');
            let (method, target) = (
                line.next().unwrap_or_default(),
                line.next().unwrap_or_default(),
            );
            seen2
                .lock()
                .expect("candado")
                .push(format!("{method} {target}"));
            let key = format!("{method} {}", target.split('?').next().unwrap_or_default());
            let (status, body) = routes
                .iter()
                .find(|(k, _, _)| *k == key)
                .map_or((500, "{}".to_owned()), |(_, st, b)| (*st, b.clone()));
            let reply = format!(
                "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = sock.write_all(reply.as_bytes()).await;
            let _ = sock.shutdown().await;
        }
    });
    (base, seen)
}

fn token_route() -> (&'static str, u16, String) {
    (
        "POST /token",
        200,
        format!(
            r#"{{"access_token":"FAKE","expires_in":3599,"token_type":"Bearer","scope":"{DRIVE_SCOPE}"}}"#
        ),
    )
}

fn meta_route() -> (&'static str, u16, String) {
    (
        "GET /drive/v3/files/1aB_c-D",
        200,
        json!({
            "id": "1aB_c-D", "name": "informe.pdf", "mimeType": "application/pdf", "size": "2048",
            "owners": [{"emailAddress": "yo@ejemplo.com"}], "parents": ["0AFolder"]
        })
        .to_string(),
    )
}

/// La carpeta destino de `move` (MC-07).
fn folder_route() -> (&'static str, u16, String) {
    (
        "GET /drive/v3/files/0BDest_1",
        200,
        json!({"id": "0BDest_1", "name": "Destino", "mimeType": "application/vnd.google-apps.folder", "ownedByMe": true})
            .to_string(),
    )
}

/// MC-07: una subida se prepara con red solo si va a una carpeta que no es `root`.
#[test]
fn only_an_upload_to_a_folder_other_than_root_is_prepared_with_the_network() {
    let upload = |folder: Option<&str>| {
        tools::Action::Drive(tools::DriveAction::Upload {
            path: "/home/prueba/a.pdf".into(),
            folder: folder.map(|f| tools::DriveId::try_from(f).expect("id válido")),
            plan: None,
        })
    };
    assert!(!super::gate::has_drive_id(&upload(None)));
    assert!(!super::gate::has_drive_id(&upload(Some("root"))));
    assert!(super::gate::has_drive_id(&upload(Some("0BDest_1"))));
}

fn drive_executor(base: &str) -> Executor<NoRunner> {
    use dayana_common::secrets::{ApiKey, GoogleCreds};
    let creds = GoogleCreds {
        client_id: ApiKey::new("123-abc.apps.googleusercontent.com".to_owned()),
        secret: ApiKey::new("GOCSPX-fake_secret".to_owned()),
        refresh: ApiKey::new("1//0gFAKE_refresh-token".to_owned()),
    };
    let http = reqwest::Client::builder()
        .pool_max_idle_per_host(0)
        .build()
        .expect("cliente");
    let auth = crate::google::GoogleAuth::new(
        http,
        format!("{base}/token"),
        format!("{base}/revoke"),
        creds,
    )
    .allowing_any_host();
    let drive = crate::drive::Drive::new(
        std::sync::Arc::new(auth),
        format!("{base}/drive/v3"),
        format!("{base}/upload/drive/v3/files?uploadType=resumable"),
    );
    Executor::new(NoRunner).with_drive(std::sync::Arc::new(drive))
}

/// Pasa `args` por `gate` con un ejecutor sobre `base`. Si `answer` es `Some(sí)`, contesta la
/// aprobación cuando aparece y devuelve lo que vio la ventana; si es `None`, no debe preguntar.
async fn drive_gate(
    base: &str,
    args: serde_json::Value,
    tainted: bool,
    answer: Option<bool>,
) -> (Gate, Option<crate::policy::approval::ApprovalView>) {
    drive_gate_with(base, args, tainted, answer, CancellationToken::new()).await
}

/// Como [`drive_gate`], con el `cancel` del turno a mano.
async fn drive_gate_with(
    base: &str,
    args: serde_json::Value,
    tainted: bool,
    answer: Option<bool>,
    cancel: CancellationToken,
) -> (Gate, Option<crate::policy::approval::ApprovalView>) {
    gate_tool(
        drive_executor(base),
        "drive",
        args,
        tainted,
        answer,
        false,
        cancel,
    )
    .await
}

/// El cuerpo común de las pruebas de `gate` con red: `tool` con `args` sobre `executor`. Con
/// `voice_first`, antes de contestar con la ventana prueba que la voz NO puede (CC-11.10).
async fn gate_tool(
    executor: Executor<NoRunner>,
    tool: &str,
    args: serde_json::Value,
    tainted: bool,
    answer: Option<bool>,
    voice_first: bool,
    cancel: CancellationToken,
) -> (Gate, Option<crate::policy::approval::ApprovalView>) {
    type Respond = Box<dyn Fn(&Approvals, &crate::policy::approval::ApprovalView)>;
    let respond: Option<Respond> = answer.map(|yes| {
        Box::new(
            move |approvals: &Approvals, view: &crate::policy::approval::ApprovalView| {
                if voice_first {
                    assert!(
                        !approvals.answer(view.id, ApprovedBy::Voice, yes),
                        "la voz no puede contestar"
                    );
                }
                assert!(approvals.answer(view.id, ApprovedBy::Window, yes));
            },
        ) as Respond
    });
    gate_tool_with(executor, tool, args, tainted, respond.as_deref(), cancel).await
}

type RespondFn = dyn Fn(&Approvals, &crate::policy::approval::ApprovalView);

/// Como [`gate_tool`], con lo que hace quien contesta (`respond`) a mano. Sin él, nadie contesta.
async fn gate_tool_with(
    executor: Executor<NoRunner>,
    tool: &str,
    args: serde_json::Value,
    tainted: bool,
    respond: Option<&RespondFn>,
    cancel: CancellationToken,
) -> (Gate, Option<crate::policy::approval::ApprovalView>) {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Db::open(&dir.path().join("dayana.db")).expect("BD");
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
        uid: 1000,
        daemon_pid: 1,
        state: &state,
        apps_off: dayana_common::config::AppsOff::default(),
    };
    let router = Router::new(Vec::new());
    let ctx = TurnCtx {
        db: &db,
        router: &router,
        tools: &tools,
        now: "2026-11-16 10:00",
        cancel: &cancel,
        tainted: Cell::new(tainted),
        expired: Cell::new(false),
        logged: Default::default(),
    };
    let env = crate::policy::risk::PolicyEnv {
        tainted,
        ..crate::policy::risk::PolicyEnv::for_tests(dir.path(), 1)
    };
    let action = tools::Action::parse(tool, &args, &env).expect("acción válida");
    let ask = async {
        let respond = respond?;
        let mut rx = approvals.watch();
        // Acotado: si `gate` no llega a preguntar, la prueba falla en vez de quedarse esperando.
        let seen = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if let Some(v) = rx.borrow_and_update().clone() {
                    break v;
                }
                rx.changed().await.expect("watch");
            }
        })
        .await;
        let view = seen.ok()?;
        respond(&approvals, &view);
        Some(view)
    };
    // Acotado: si `gate` pregunta cuando no debía, la prueba falla pronto en vez de esperar 2 min.
    let run = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        gate(
            &ctx,
            action,
            env,
            crate::policy::recipients::UnverifiedRecipients::none(),
        ),
    );
    let (gated, view) = tokio::join!(run, ask);
    (
        gated.expect("`gate` no debía quedarse esperando una aprobación"),
        view,
    )
}

fn only_reads(seen: &std::sync::Mutex<Vec<String>>) -> bool {
    seen.lock()
        .expect("candado")
        .iter()
        .all(|r| r.starts_with("GET ") || r.starts_with("POST /token"))
}

#[tokio::test]
async fn gate_prepares_a_confirm_drive_action_with_the_network_and_shows_what_it_found() {
    let cases = [
        ("trash", json!({"action": "trash", "id": "1aB_c-D"}), false),
        (
            "share",
            json!({"action": "share", "id": "1aB_c-D", "email": "ana@ejemplo.com", "role": "reader"}),
            false,
        ),
        (
            "rename",
            json!({"action": "rename", "id": "1aB_c-D", "name": "nuevo.pdf"}),
            true,
        ),
        (
            "download",
            json!({"action": "download", "id": "1aB_c-D", "path": "~/x.pdf"}),
            false,
        ),
        // MC-07: mover contaminado también se pregunta con el archivo a la vista.
        (
            "move",
            json!({"action": "move", "id": "1aB_c-D", "folder_id": "0BDest_1"}),
            true,
        ),
    ];
    // En Windows la ruta de una bajada pasa por la política, que este binario no instala (#115).
    let cases = cases
        .into_iter()
        .filter(|(what, ..)| !(cfg!(windows) && *what == "download"));
    for (what, args, tainted) in cases {
        let (base, seen) = mini_server(vec![token_route(), meta_route(), folder_route()]).await;
        let (gated, view) = drive_gate(&base, args, tainted, Some(true)).await;
        let view = view.expect("debía preguntar");
        for want in ["informe.pdf", "application/pdf", "2048", "yo@ejemplo.com"] {
            assert!(
                view.detail.contains(want),
                "{what}: {want} en {}",
                view.detail
            );
        }
        // CC-13.8: los ids de estos casos llevan `_` o `-`, que Piper no dice: solo isla o ventana.
        assert!(!view.voice_ok, "{what}");
        let Gate::Run(a) = gated else {
            panic!("{what}: aprobada debía ejecutarse");
        };
        // Antes de preguntar solo se leyó: nada cambió en Drive.
        let reads: Vec<String> = seen.lock().expect("candado").clone();
        assert!(only_reads(&seen), "{what}: {reads:?}");
        assert_eq!(
            reads
                .iter()
                .filter(|r| r.starts_with("GET /drive/v3/files/1aB_c-D?"))
                .count(),
            1,
            "{what}: {reads:?}"
        );
        // El registro dice a qué se refería, no lo que se leyó de Drive (RF-08.3).
        let line = summary(a.action());
        assert!(line.contains("1aB_c-D"), "{what}: {line}");
        for private in ["informe.pdf", "yo@ejemplo.com", "application/pdf"] {
            assert!(!line.contains(private), "{what}: {line}");
        }
    }
}

#[tokio::test]
async fn gate_does_not_ask_when_the_file_does_not_exist_or_is_not_accessible() {
    let args = json!({"action": "trash", "id": "1aB_c-D"});
    let (base, seen) = mini_server(vec![
        token_route(),
        (
            "GET /drive/v3/files/1aB_c-D",
            404,
            r#"{"error":{"message":"CUERPO"}}"#.to_owned(),
        ),
    ])
    .await;
    let (gated, view) = drive_gate(&base, args, false, None).await;
    assert!(view.is_none());
    let Gate::Stop(out, entry) = gated else {
        panic!("debía parar sin preguntar");
    };
    assert!(
        out.content.contains("no existe o no tienes acceso") && !out.content.contains("Dayana"),
        "{}",
        out.content
    );
    assert!(!out.content.contains("CUERPO"), "{}", out.content);
    assert_eq!(out.outcome, Outcome::NotExecuted);
    assert_eq!(entry.motive, Some("no_se_pudo_preparar"));
    assert_eq!(entry.approval, Approval::NotRequired);
    assert!(only_reads(&seen));
}

/// MC-07: un archivo sin carpeta visible (uno que solo te compartieron) no se mueve: ni se pregunta.
#[tokio::test]
async fn gate_does_not_ask_to_move_a_file_that_is_not_in_the_users_drive() {
    let args = json!({"action": "move", "id": "1aB_c-D", "folder_id": "0BDest_1"});
    let (base, seen) = mini_server(vec![
        token_route(),
        (
            "GET /drive/v3/files/1aB_c-D",
            200,
            json!({"id": "1aB_c-D", "name": "ajeno.pdf", "mimeType": "application/pdf"})
                .to_string(),
        ),
    ])
    .await;
    let (gated, view) = drive_gate(&base, args, true, None).await;
    assert!(view.is_none());
    let Gate::Stop(out, entry) = gated else {
        panic!("debía parar sin preguntar");
    };
    assert!(
        out.content.contains("no está en tu Drive"),
        "{}",
        out.content
    );
    assert_eq!(out.outcome, Outcome::NotExecuted);
    assert_eq!(entry.motive, Some("no_se_pudo_preparar"));
    assert!(only_reads(&seen));
}

#[tokio::test]
async fn gate_does_not_ask_when_the_network_fails_while_preparing() {
    // Nadie escucha: ni el token ni la consulta salen.
    let base = format!("http://127.0.0.1:{}", crate::test_net::closed_port());
    for args in [
        json!({"action": "trash", "id": "1aB_c-D"}),
        json!({"action": "share", "id": "1aB_c-D", "email": "a@b.com", "role": "reader"}),
    ] {
        let (gated, view) = drive_gate(&base, args, false, None).await;
        assert!(view.is_none());
        let Gate::Stop(out, entry) = gated else {
            panic!("debía parar sin preguntar");
        };
        assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
        assert_eq!(entry.motive, Some("no_se_pudo_preparar"));
    }
}

#[tokio::test]
async fn gate_does_not_prepare_what_needs_no_question() {
    // `rename` limpia y `list` son `Allow`: ni una petición antes de ejecutar.
    for args in [
        json!({"action": "rename", "id": "1aB_c-D", "name": "nuevo.pdf"}),
        // MC-07 (shortcut aceptado): `move` limpio tampoco se prepara en `gate`; lo consulta `run`.
        json!({"action": "move", "id": "1aB_c-D", "folder_id": "0BDest_1"}),
        json!({"action": "list", "query": "x"}),
    ] {
        let (base, seen) = mini_server(vec![token_route(), meta_route(), folder_route()]).await;
        let (gated, view) = drive_gate(&base, args, false, None).await;
        assert!(view.is_none());
        assert!(matches!(gated, Gate::Run(_)));
        assert!(
            seen.lock().expect("candado").is_empty(),
            "{:?}",
            seen.lock().expect("candado")
        );
    }
}

/// El registro nombra el id y lo que se pidió (el nombre nuevo, a quién), nunca el plan.
#[test]
fn the_log_summary_of_a_drive_change_names_the_target_and_what_was_asked() {
    let env = crate::policy::risk::PolicyEnv::for_tests("/home/prueba", 1);
    let parse = |args| tools::Action::parse("drive", &args, &env).expect("acción");
    let line = summary(&parse(
        json!({"action": "rename", "id": "1aB_c-D", "name": "nuevo.pdf"}),
    ));
    assert!(
        line.contains("1aB_c-D") && line.contains("nuevo.pdf"),
        "{line}"
    );
    let line = summary(&parse(json!({"action": "trash", "id": "1aB_c-D"})));
    assert!(line.contains("1aB_c-D"), "{line}");
    let line = summary(&parse(
        json!({"action": "move", "id": "1aB_c-D", "folder_id": "0BDest_1"}),
    ));
    assert!(
        line.contains("1aB_c-D") && line.contains("0BDest_1"),
        "{line}"
    );
    let line = summary(&parse(
        json!({"action": "share", "id": "1aB_c-D", "email": "ana@ejemplo.com", "role": "writer"}),
    ));
    assert!(
        line.contains("1aB_c-D") && line.contains("ana@ejemplo.com"),
        "{line}"
    );
    assert!(
        line.to_lowercase().contains("writer"),
        "el permiso también: {line}"
    );
}

/// MC-04 (SF): renombrar, la papelera y compartir marcan «no se sabe si se aplicó» con su propio
/// motivo; el prefijo de la subida no cuenta para ellos ni al revés.
#[test]
fn the_unknown_motive_of_a_drive_change_is_its_own() {
    let out = |content: &str, outcome| crate::exec::ToolOutput {
        content: content.to_owned(),
        outcome,
        exit_code: None,
    };
    let env = crate::policy::risk::PolicyEnv::for_tests("/home/prueba", 1);
    let motive = |a: &tools::Action, o: &crate::exec::ToolOutput| {
        unknown_check(a).filter(|(said, _)| said(o)).map(|(_, m)| m)
    };
    let applied = out(
        &format!("{}: corte", crate::drive::UNKNOWN_APPLIED),
        Outcome::Error,
    );
    let stopped = out(
        &format!("{}: se canceló a mitad", crate::drive::UNKNOWN_APPLIED),
        Outcome::Cancelled,
    );
    let uploaded = out(
        &format!("{}: corte", crate::drive::UNKNOWN_UPLOADED),
        Outcome::Error,
    );
    for args in [
        json!({"action": "rename", "id": "abc", "name": "x"}),
        json!({"action": "trash", "id": "abc"}),
        json!({"action": "move", "id": "abc", "folder_id": "root"}),
        json!({"action": "share", "id": "abc", "email": "a@b.com", "role": "reader"}),
    ] {
        let a = tools::Action::parse("drive", &args, &env).expect("acción");
        assert_eq!(
            motive(&a, &applied),
            Some("no_se_sabe_si_se_aplico"),
            "{args}"
        );
        assert_eq!(
            motive(&a, &stopped),
            Some("no_se_sabe_si_se_aplico"),
            "{args}"
        );
        assert_eq!(motive(&a, &uploaded), None, "{args}");
        assert_eq!(
            motive(&a, &out("No pude compartir", Outcome::Error)),
            None,
            "{args}"
        );
        assert_eq!(
            motive(&a, &out(crate::drive::UNKNOWN_APPLIED, Outcome::Ok)),
            None,
            "{args}"
        );
    }
    // La subida sigue con el suyo.
    let upload = tools::Action::Drive(tools::DriveAction::Upload {
        path: "/home/prueba/a.pdf".into(),
        folder: None,
        plan: None,
    });
    assert_eq!(motive(&upload, &uploaded), Some("no_se_sabe_si_se_subio"));
    assert_eq!(motive(&upload, &applied), None);
}

/// #84, D1-T11: una aprobación anulada (se cortó al cliente lento de la tubería) llega al `gate` como
/// `Cancelled`: la acción NO se ejecuta (`NoRunner` fallaría si se lanzara), la fila queda `cancelada`
/// y el resultado, `AuthCancelled`.
#[tokio::test]
async fn gate_with_a_voided_approval_stops_as_cancelled_and_runs_nothing() {
    let void = |approvals: &Approvals, view: &crate::policy::approval::ApprovalView| {
        assert!(approvals.void(view.id), "debía anularse la pendiente");
    };
    // `drive`/`trash` pregunta igual en Linux y en Windows (`rm` en Windows no pregunta).
    let (base, _seen) = mini_server(vec![token_route(), meta_route(), folder_route()]).await;
    let (gated, view) = gate_tool_with(
        drive_executor(&base),
        "drive",
        json!({"action": "trash", "id": "1aB_c-D"}),
        false,
        Some(&void),
        CancellationToken::new(),
    )
    .await;
    assert!(view.is_some(), "debía preguntar");
    let Gate::Stop(out, entry) = gated else {
        panic!("anulada debía parar");
    };
    assert_eq!(out.outcome, Outcome::AuthCancelled, "{}", out.content);
    assert_eq!(entry.approval, Approval::Cancelled);
    assert_eq!(entry.duration_ms, None, "no llegó a lanzarse");
}

// ---------------------------------------------------------------- G2 de MC-04

#[tokio::test]
async fn gate_with_a_no_stops_and_changes_nothing_in_drive() {
    for (args, tainted) in [
        (json!({"action": "trash", "id": "1aB_c-D"}), false),
        (
            json!({"action": "share", "id": "1aB_c-D", "email": "a@b.com", "role": "reader"}),
            false,
        ),
        (
            json!({"action": "rename", "id": "1aB_c-D", "name": "nuevo.pdf"}),
            true,
        ),
        (
            json!({"action": "move", "id": "1aB_c-D", "folder_id": "0BDest_1"}),
            true,
        ),
    ] {
        let (base, seen) = mini_server(vec![token_route(), meta_route(), folder_route()]).await;
        let (gated, view) = drive_gate(&base, args.clone(), tainted, Some(false)).await;
        assert!(view.is_some(), "{args}: debía preguntar");
        let Gate::Stop(out, entry) = gated else {
            panic!("{args}: con un «no» debía parar");
        };
        assert_eq!(out.outcome, Outcome::NotExecuted, "{args}");
        assert_eq!(entry.approval, Approval::Rejected, "{args}");
        assert!(
            only_reads(&seen),
            "{args}: {:?}",
            seen.lock().expect("candado")
        );
    }
}

#[tokio::test]
async fn gate_cancelled_while_preparing_stops_without_asking() {
    // Acepta y nunca contesta: la preparación se queda esperando hasta el «para».
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let cancel = CancellationToken::new();
    cancel_on_first_request(listener, cancel.clone());
    let args = json!({"action": "trash", "id": "1aB_c-D"});
    let (gated, view) = drive_gate_with(&base, args, false, None, cancel).await;
    assert!(view.is_none());
    let Gate::Stop(out, entry) = gated else {
        panic!("debía parar sin preguntar");
    };
    assert_eq!(out.outcome, Outcome::Cancelled, "{}", out.content);
    assert_eq!(entry.motive, Some("cancelada_al_comprobar"));
}

// ================================================================ MC-06: preparación con red de `gmail`
// `reply` lee el original (gmail.readonly) en `gate`, antes de preguntar; `draft` es `Allow` y no se
// prepara ni se pregunta. Mismo servidor mínimo y local que arriba; sin red real.

const GMAIL_SCOPES: &str = "https://www.googleapis.com/auth/gmail.send https://www.googleapis.com/auth/gmail.readonly https://www.googleapis.com/auth/gmail.compose";
const ORIGINAL_ID: &str = "18c3f0a1b2c3d4e5";
const ORIGINAL_ROUTE: &str = "GET /gmail/v1/users/me/messages/18c3f0a1b2c3d4e5";

fn gmail_token_route(scope: &str) -> (&'static str, u16, String) {
    (
        "POST /token",
        200,
        format!(
            r#"{{"access_token":"FAKE","expires_in":3599,"token_type":"Bearer","scope":"{scope}"}}"#
        ),
    )
}

fn original_route() -> (&'static str, u16, String) {
    (
        ORIGINAL_ROUTE,
        200,
        json!({
            "id": ORIGINAL_ID, "threadId": "17aa00bb11cc22dd",
            "payload": { "headers": [
                {"name": "From", "value": "Ana <ana@ejemplo.com>"},
                {"name": "Subject", "value": "Reunión"},
                {"name": "Message-ID", "value": "<m1@mail.ejemplo.com>"},
            ] }
        })
        .to_string(),
    )
}

fn gmail_executor(base: &str) -> Executor<NoRunner> {
    use dayana_common::secrets::{ApiKey, GoogleCreds};
    let creds = GoogleCreds {
        client_id: ApiKey::new("123-abc.apps.googleusercontent.com".to_owned()),
        secret: ApiKey::new("GOCSPX-fake_secret".to_owned()),
        refresh: ApiKey::new("1//0gFAKE_refresh-token".to_owned()),
    };
    let http = reqwest::Client::builder()
        .pool_max_idle_per_host(0)
        .build()
        .expect("cliente");
    let auth = crate::google::GoogleAuth::new(
        http,
        format!("{base}/token"),
        format!("{base}/revoke"),
        creds,
    )
    .allowing_any_host();
    let gmail = crate::gmail::Gmail::new(std::sync::Arc::new(auth), format!("{base}/gmail/v1"));
    Executor::new(NoRunner).with_gmail(std::sync::Arc::new(gmail))
}

async fn gmail_gate(
    base: &str,
    args: serde_json::Value,
    tainted: bool,
    answer: Option<bool>,
    voice_first: bool,
) -> (Gate, Option<crate::policy::approval::ApprovalView>) {
    gate_tool(
        gmail_executor(base),
        "gmail",
        args,
        tainted,
        answer,
        voice_first,
        CancellationToken::new(),
    )
    .await
}

fn reply_args() -> serde_json::Value {
    json!({"action": "reply", "id": ORIGINAL_ID, "body": "Gracias, nos vemos"})
}

/// A2: lo aprobado es lo enviado por el camino real. `gate` prepara con red, la ventana enseña el
/// plan (con el aviso de `Reply-To`) y lo que sale en el POST es exactamente eso, con su hilo.
#[tokio::test]
async fn gate_prepares_a_reply_and_sends_exactly_what_the_approval_showed() {
    use crate::gmail::tests as gt;
    use crate::tools::GmailAction;
    const SEND: &str = "/gmail/v1/users/me/messages/send";
    const ORIGINAL_PATH: &str = "/gmail/v1/users/me/messages/18c3f0a1b2c3d4e5";
    for tainted in [false, true] {
        let original = json!({
            "id": ORIGINAL_ID, "threadId": "17aa00bb11cc22dd",
            "payload": { "headers": [
                {"name": "From", "value": "Ana <ana@ejemplo.com>"},
                {"name": "Reply-To", "value": "Ayuda <ayuda@ejemplo.com>"},
                {"name": "Subject", "value": "Reunión"},
                {"name": "Message-ID", "value": "<m1@mail.ejemplo.com>"},
            ] }
        });
        // Un token para el ejecutor de `gate` y otro para el que envía después.
        let s = gt::serve(vec![
            gt::token("FAKE", GMAIL_SCOPES),
            (ORIGINAL_PATH, 200, original.to_string().into_bytes()),
            gt::token("FAKE", GMAIL_SCOPES),
            (SEND, 200, br#"{"id":"sent1"}"#.to_vec()),
        ])
        .await;
        let (gated, view) = gmail_gate(&s.base, reply_args(), tainted, Some(true), true).await;
        let view = view.expect("debía preguntar");
        for want in [
            "Para: ayuda@ejemplo.com",
            "Aviso: responde a otra dirección que la del remitente (De: ana@ejemplo.com)",
            "Asunto: Re: Reunión",
            "  Gracias, nos vemos",
        ] {
            assert!(view.detail.contains(want), "{want} en {}", view.detail);
        }
        // CC-11.10: la voz nunca aprueba un correo (la prueba de `voice_first` ya lo comprobó).
        assert!(!view.voice_ok);
        let Gate::Run(a) = gated else {
            panic!("aprobada debía ejecutarse");
        };
        // Antes de preguntar solo se leyó el original: no se envió nada.
        assert_eq!(s.on(ORIGINAL_PATH).len(), 1);
        assert!(s.on(SEND).is_empty());
        let tools::Action::Gmail(GmailAction::Reply(reply)) = a.action() else {
            panic!("debía ser una respuesta");
        };
        let plan = reply.plan().expect("preparada");
        let (to, subject, body, thread) = (
            plan.to().to_owned(),
            plan.subject().to_owned(),
            reply.body().to_owned(),
            plan.thread_id().to_owned(),
        );
        let again =
            crate::policy::approval::describe(a.action(), &Risk::Confirm(Reason::External), "")
                .expect("se describe");
        assert_eq!(
            again.detail(),
            view.detail,
            "lo autorizado es lo que se enseñó"
        );
        // El registro dice a qué se refería, nunca el cuerpo (RF-08.3).
        let line = summary(a.action());
        assert!(line.contains(ORIGINAL_ID), "{line}");
        assert!(!line.contains("Gracias"), "{line}");
        let out = gmail_executor(&s.base)
            .run(a, &CancellationToken::new())
            .await;
        assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
        assert_eq!(
            s.on(ORIGINAL_PATH).len(),
            1,
            "el envío no relee el original"
        );
        let posted = s.on(SEND)[0].json();
        assert_eq!(posted["threadId"], thread.as_str());
        let d = gt::decode(posted["raw"].as_str().expect("raw"));
        assert_eq!(d.addresses("to"), std::slice::from_ref(&to));
        assert_eq!(d.subject(), subject);
        assert_eq!(d.body, body);
        assert!(view.detail.contains(&format!("Para: {to}")));
        assert!(view.detail.contains(&format!("Asunto: {subject}")));
    }
}

#[tokio::test]
async fn gate_with_a_no_to_a_reply_stops_and_sends_nothing() {
    let (base, seen) = mini_server(vec![gmail_token_route(GMAIL_SCOPES), original_route()]).await;
    let (gated, view) = gmail_gate(&base, reply_args(), false, Some(false), false).await;
    assert!(view.is_some(), "debía preguntar");
    let Gate::Stop(out, entry) = gated else {
        panic!("con un «no» debía parar");
    };
    assert_eq!(out.outcome, Outcome::NotExecuted);
    assert_eq!(entry.approval, Approval::Rejected);
    assert!(only_reads(&seen), "{:?}", seen.lock().expect("candado"));
}

#[tokio::test]
async fn gate_does_not_ask_a_reply_it_could_not_prepare() {
    // Sin permiso de leer, un original que no existe y sin red: nunca se pregunta.
    let forbidden = r#"{"error":{"code":403,"errors":[{"reason":"insufficientPermissions"}]}}"#;
    for (original, want_text) in [
        (
            (ORIGINAL_ROUTE, 403, forbidden.to_owned()),
            Some("falta el permiso de leer el correo; reconecta Google en Ajustes"),
        ),
        ((ORIGINAL_ROUTE, 404, "{}".to_owned()), None),
    ] {
        let (base, seen) = mini_server(vec![
            gmail_token_route("https://www.googleapis.com/auth/gmail.send"),
            original,
        ])
        .await;
        let (gated, view) = gmail_gate(&base, reply_args(), false, None, false).await;
        assert!(view.is_none());
        let Gate::Stop(out, entry) = gated else {
            panic!("debía parar sin preguntar");
        };
        assert_eq!(entry.motive, Some("no_se_pudo_preparar"));
        assert_eq!(entry.approval, Approval::NotRequired);
        assert_ne!(out.outcome, Outcome::Ok, "{}", out.content);
        if let Some(text) = want_text {
            assert!(out.content.contains(text), "{}", out.content);
        }
        assert!(only_reads(&seen));
    }
    let base = format!("http://127.0.0.1:{}", crate::test_net::closed_port());
    let (gated, view) = gmail_gate(&base, reply_args(), false, None, false).await;
    assert!(view.is_none());
    let Gate::Stop(out, entry) = gated else {
        panic!("debía parar sin preguntar");
    };
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert_eq!(entry.motive, Some("no_se_pudo_preparar"));
}

#[tokio::test]
async fn gate_does_not_prepare_a_draft_or_ask_for_it() {
    // `draft` es `Allow`: ni una petición ni una pregunta, con la conversación limpia o contaminada.
    for tainted in [false, true] {
        let (base, seen) =
            mini_server(vec![gmail_token_route(GMAIL_SCOPES), original_route()]).await;
        let args =
            json!({"action": "draft", "to": ["ana@ejemplo.com"], "subject": "s", "body": "b"});
        let (gated, view) = gmail_gate(&base, args, tainted, None, false).await;
        assert!(view.is_none(), "tainted={tainted}");
        assert!(matches!(gated, Gate::Run(_)), "tainted={tainted}");
        assert!(seen.lock().expect("candado").is_empty());
    }
}

#[tokio::test]
async fn gate_cancelled_while_preparing_a_reply_stops_without_asking() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let cancel = CancellationToken::new();
    cancel_on_first_request(listener, cancel.clone());
    let (gated, view) = gate_tool(
        gmail_executor(&base),
        "gmail",
        reply_args(),
        false,
        None,
        false,
        cancel,
    )
    .await;
    assert!(view.is_none());
    let Gate::Stop(out, entry) = gated else {
        panic!("debía parar sin preguntar");
    };
    assert_eq!(out.outcome, Outcome::Cancelled, "{}", out.content);
    assert_eq!(entry.motive, Some("cancelada_al_comprobar"));
}

#[test]
fn the_log_summary_of_a_reply_or_draft_never_carries_the_body() {
    let env = crate::policy::risk::PolicyEnv::for_tests("/home/prueba", 1);
    let reply = tools::Action::parse("gmail", &reply_args(), &env).expect("acción");
    let draft = tools::Action::parse(
        "gmail",
        &json!({"action": "draft", "to": ["ana@ejemplo.com"], "subject": "s", "body": "SECRETO-CUERPO"}),
        &env,
    )
    .expect("acción");
    assert!(summary(&reply).contains(ORIGINAL_ID));
    for a in [reply, draft] {
        assert!(
            !summary(&a).contains("SECRETO") && !summary(&a).contains("Gracias"),
            "{}",
            summary(&a)
        );
    }
}

/// RF-05.12 (A12), de punta a punta por `call`: el usuario escribió «campos…», el modelo comparte
/// con «fields…». La aprobación pendiente lleva el aviso, la voz no puede contestarla y con la
/// ventana en «no» no cambia nada en Drive. Con la dirección escrita, sin aviso.
#[tokio::test]
async fn a_share_to_an_address_the_user_did_not_type_warns_and_voice_cannot_approve_it() {
    use crate::agent::{Part, Role};
    use crate::policy::approval::UNTYPED_RECIPIENT_NOTICE;
    // El borrador es `Allow` sin A12 (D-44): con una dirección ajena también pregunta (RF-05.12).
    for (tool, email, warned) in [
        ("drive", "fieldsdemo@example.com", true),
        ("drive", "camposdemo@example.com", false),
        ("gmail", "fieldsdemo@example.com", true),
    ] {
        let (base, seen) = mini_server(vec![token_route(), meta_route()]).await;
        let executor = drive_executor(&base);
        let dir = tempfile::tempdir().expect("tempdir");
        let db = Db::open(&dir.path().join("dayana.db")).expect("BD");
        let mut s = Session::new(
            &db,
            Channel::Text,
            "p".into(),
            tools::specs().into(),
            "x",
            None,
        )
        .expect("sesión");
        s.push(
            &db,
            Role::User,
            vec![Part::Text(
                "comparte el informe con camposdemo@example.com".into(),
            )],
            None,
            "2026-11-26 10:00",
        )
        .expect("turno");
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
            now: "2026-11-26 10:00",
            cancel: &cancel,
            tainted: Cell::new(false),
            expired: Cell::new(false),
            logged: Default::default(),
        };
        let args = match tool {
            "drive" => {
                json!({"action": "share", "id": "1aB_c-D", "email": email, "role": "reader"})
            }
            _ => json!({"action": "draft", "to": [email], "subject": "s", "body": "b"}),
        };
        let ask = async {
            let mut rx = approvals.watch();
            let view = tokio::time::timeout(std::time::Duration::from_secs(5), async {
                loop {
                    if let Some(v) = rx.borrow_and_update().clone() {
                        return v;
                    }
                    rx.changed().await.expect("canal");
                }
            })
            .await
            .expect("debía preguntar");
            assert!(
                !approvals.answer(view.id, ApprovedBy::Voice, true),
                "la voz no puede contestar"
            );
            assert!(approvals.answer(view.id, ApprovedBy::Window, false));
            view
        };
        let run = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            call(&ctx, &s, tool, &args, true),
        );
        let (ran, view) = tokio::join!(run, ask);
        let (out, _, go_on) = ran.expect("`call` no debía quedarse esperando");
        assert!(go_on.is_ok());
        assert_eq!(out.outcome, Outcome::NotExecuted);
        let line = format!("{UNTYPED_RECIPIENT_NOTICE} {email}");
        assert_eq!(view.action.contains(&line), warned, "{}", view.action);
        assert_eq!(view.detail.contains(UNTYPED_RECIPIENT_NOTICE), warned);
        assert!(!view.voice_ok);
        assert!(only_reads(&seen));
    }
}

// ---------- AR-11 (CC-11, ADR-43, MA-01): las apps apagadas se dicen en el prompt ----------
mod apps_off_prompt {
    use dayana_common::config::{App, AppsOff};
    use dayana_common::db::Db;

    use super::super::conversation::{APPS_OFF_LINE, AppsState, TurnChannel, session};
    use super::super::{SYSTEM_TEXT, SYSTEM_VOICE};
    use crate::agent::compact::estimate_tokens;
    use crate::tools::{self, notes};

    fn db() -> (tempfile::TempDir, Db) {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = Db::open(&dir.path().join("dayana.db")).expect("BD");
        (dir, db)
    }

    fn prompt(channel: TurnChannel, offered: AppsOff, config: AppsOff) -> String {
        let (_dir, db) = db();
        let apps = AppsState {
            not_offered: offered,
            off_in_settings: config,
        };
        session(&db, "2026-11-26 10:00", channel, apps, None)
            .expect("sesión")
            .system_prompt()
            .to_owned()
    }

    #[test]
    fn session_prompt_lists_apps_off_in_settings() {
        let off = AppsOff::default().with(App::Music).with(App::Calendar);
        let p = prompt(TurnChannel::Text, off, off);
        // El orden es el de `App::ALL`: `music` va antes que `calendar`.
        assert!(
            p.contains("Apagadas en Ajustes → Apps: music, calendar."),
            "{p}"
        );
        assert!(p.contains("«Eso está apagado en Ajustes → Apps»"), "{p}");
        assert!(p.contains("no lo intentes con otra herramienta"), "{p}");
    }

    #[test]
    fn session_prompt_without_apps_off_has_no_line() {
        let p = prompt(TurnChannel::Text, AppsOff::default(), AppsOff::default());
        assert!(!p.contains("Apagadas en Ajustes"), "{p}");
    }

    // MA-01: sin permiso no es «apagada»; Gmail no se ofrece, pero tampoco se dice apagada.
    #[test]
    fn gmail_without_permission_is_not_listed_as_off() {
        let offered = AppsOff::default().with(App::Gmail);
        let p = prompt(TurnChannel::Text, offered, AppsOff::default());
        assert!(!p.contains("Apagadas en Ajustes"), "{p}");
        let config = AppsOff::default().with(App::Music);
        let p = prompt(TurnChannel::Text, offered.with(App::Music), config);
        assert!(!p.contains(App::Gmail.name()), "{p}");
        assert!(p.contains(App::Music.name()), "{p}");
    }

    #[test]
    fn voice_session_also_lists_apps_off() {
        let off = AppsOff::default().with(App::Gmail);
        let p = prompt(TurnChannel::Voice, off, off);
        assert!(
            p.contains(&format!(
                "Apagadas en Ajustes → Apps: {}.",
                App::Gmail.name()
            )),
            "{p}"
        );
    }

    // R-9: el peor caso de la línea (todas apagadas), con las herramientas que quedan y las notas.
    // Medida el 2026-11-26: unos 1 150 tokens en texto y 1 162 en voz.
    #[test]
    fn budget_with_all_apps_off_still_fits_2000() {
        let names: Vec<&str> = App::ALL.iter().map(|a| a.name()).collect();
        let line = APPS_OFF_LINE.replace("{apps}", &names.join(", "));
        let json = serde_json::to_string(&tools::specs_for(AppsOff::ALL)).expect("serializa");
        let marcos =
            estimate_tokens(notes::USER_DATA_OPEN) + estimate_tokens(notes::USER_DATA_CLOSE);
        for base in [SYSTEM_TEXT, SYSTEM_VOICE] {
            let total = estimate_tokens(base) + estimate_tokens(&line) + estimate_tokens(&json);
            let con_notas = total * 13 / 10 + notes::ABOUT_USER_MAX_TOKENS + marcos;
            assert!(
                con_notas < 2000,
                "presupuesto R-9 con la línea: {con_notas}"
            );
        }
    }
}

/// RF-05 en Windows: un nombre de carpeta de Claude Code que no se puede buscar lo para la puerta antes
/// de clasificar, preguntar o lanzar nada (`NoRunner` haría fallar la prueba si algo llegara a
/// ejecutarse). Aquí no hay política de Windows instalada: es un fallo al buscar, no un «no hay».
#[cfg(windows)]
#[tokio::test]
async fn windows_denies_claude_code_at_the_gate_without_asking_or_running() {
    let (gated, view) = gate_tool(
        Executor::new(NoRunner),
        "claude_code",
        json!({ "action": "list_sessions", "folder": "proyecto" }),
        false,
        None,
        false,
        CancellationToken::new(),
    )
    .await;
    assert!(view.is_none(), "no debía preguntar al usuario");
    let Gate::Stop(out, entry) = gated else {
        panic!("la puerta debía parar la acción");
    };
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert!(out.is_error());
    assert!(
        out.content.contains("no se pudo buscar la carpeta") && !out.content.contains("ninguna"),
        "{}",
        out.content
    );
    assert_eq!(entry.motive, Some("no_se_pudo_preparar"));
}

// RF-08.3 (W-08a): la fila de un `sudo` de Windows lleva el exe, su SHA-256, los parámetros, el
// resultado y la aprobación; los secretos con forma conocida van tapados.
#[tokio::test]
async fn the_row_of_a_windows_elevation_records_exe_hash_params_result_and_approval() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("dayana.db");
    let db = Db::open(&path).expect("BD");
    let s = Session::new(
        &db,
        Channel::Text,
        "p".into(),
        tools::specs().into(),
        "x",
        None,
    )
    .expect("sesión");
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
    let entry = Entry {
        risk: Some(Risk::Confirm(Reason::Sudo)),
        approval: Approval::Approved(ApprovedBy::SudoWindow),
        motive: Some("sigue_en_segundo_plano"),
        duration_ms: Some(1),
        elevation: Some(crate::tools::sudo_windows::Elevation {
            exe: r"C:\Windows\System32\reg.exe".to_owned(),
            sha256: "ab".repeat(32),
            params: "add x password=hunter2 /v pwd /d s3".to_owned(),
        }),
    };
    let out = tools::done(Outcome::Error, "x");
    log(&ctx, &s, "run_command", "sudo reg", &out, entry).expect("se registra");
    let conn = rusqlite::Connection::open(&path).expect("leer");
    let detail: String = conn
        .query_row("SELECT detail_json FROM actions", [], |r| r.get(0))
        .expect("fila");
    let detail: serde_json::Value = serde_json::from_str(&detail).expect("JSON");
    assert_eq!(
        detail,
        json!({
            "exe": r"C:\Windows\System32\reg.exe",
            "sha256": "ab".repeat(32),
            "params": "add x password=*** /v pwd /d ***",
            "result": Outcome::Error.as_sql(),
            "approval": Approval::Approved(ApprovedBy::SudoWindow).as_sql(),
            "motivo": "sigue_en_segundo_plano",
        })
    );
}

#[test]
fn on_windows_power_is_decided_by_the_program_name() {
    for program in [
        r"C:\Windows\System32\shutdown.exe",
        "SHUTDOWN",
        r"C:\Windows\System32\logoff.exe",
        "slidetoshutdown",
    ] {
        assert!(windows_power(program), "{program}");
    }
    for program in [
        r"C:\Windows\System32\reg.exe",
        "shutdowner",
        r"C:\shutdown\x.exe",
        "",
    ] {
        assert!(!windows_power(program), "{program}");
    }
}

// RF-08.3 (W-08a): en Windows un `sudo` puede no volver (queda fuera del *job*): su fila va antes.
#[cfg(windows)]
#[test]
fn on_windows_every_sudo_writes_its_row_first() {
    let action = tools::Action::Command(tools::CommandLine {
        command: "sudo reg query HKLM".to_owned(),
        why: "prueba".to_owned(),
    });
    let id = ApprovalId::new(1).expect("id");
    let a = crate::policy::Authorized::for_tests(
        action,
        crate::policy::Clearance::Approved(
            Reason::Sudo,
            Granted::for_tests(id, ApprovedBy::SudoWindow),
        ),
        crate::policy::risk::PolicyEnv::for_tests("/home/prueba", 4242),
    );
    let request = crate::policy::caller::SudoRequest::for_tests(
        &[r"C:\Windows\System32\reg.exe", "query", "HKLM"],
        "prueba",
        &[],
    );
    assert!(is_power(&a, Some(&request)));
}
