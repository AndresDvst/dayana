//! RF-05 de punta a punta (CC-03.3, A2 de la G2 de cierre de F4): una acción crítica pide su
//! aprobación a `Approvals`; se contesta (o no) por el servicio D-Bus real, con zbus sobre
//! `UnixStream::pair()` (`crate::test_pipe`); y la decisión pasa por `authorize` hasta el
//! `Executor`, con un runner que cuenta lo que lanzaría. Es el mismo camino que sigue
//! `agent::turn::approve` (su pegamento lo cubre `tests/turn.rs`). Se declara desde `dbus.rs`:
//! la clase del emisor la fija `test_caller`, que solo existe en las pruebas unitarias.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use dayana_common::dbus_api::{ApprovalWire, INTERFACE, KIND_NORMAL, KIND_SUDO, OBJECT_PATH};
use dayana_common::paths::Paths;
use tokio::net::UnixStream;
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;
use zbus::fdo;

use super::{CloseSlot, Service, ServiceInit};
use crate::daemon::{QUEUE_CAP, TurnSlot, TurnState, VoiceLink};
use crate::exec::{CmdOutput, CmdSpec, CommandRunner, Executor};
use crate::policy::approval::{Approvals, Decision, describe};
use crate::policy::authorize;
use crate::policy::caller::{CallerClass, DaemonContext, SudoSlot};
use crate::policy::risk::{PolicyEnv, Reason, Risk, classify};
use crate::providers::Router;
use crate::test_pipe::{GUID, Pipe};
use crate::tools::{Action, CommandLine};

const WAIT: Duration = Duration::from_secs(5);

/// Cuenta los lanzamientos; nunca lanza nada.
#[derive(Clone, Default)]
struct Counting(Arc<AtomicUsize>);

impl CommandRunner for Counting {
    async fn run(&self, _spec: CmdSpec, _cancel: &CancellationToken) -> CmdOutput {
        self.0.fetch_add(1, Ordering::SeqCst);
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

/// Lo que comparten el servicio, la aprobación y el ejecutor de cada caso.
struct Rig {
    approvals: Arc<Approvals>,
    slot: Arc<TurnSlot>,
    client: zbus::Connection,
    _server: zbus::Connection,
    _home: tempfile::TempDir,
    env: PolicyEnv,
    runs: Arc<AtomicUsize>,
    executor: Executor<Counting>,
}

async fn rig(caller: CallerClass) -> Rig {
    let approvals = Approvals::new();
    let slot = Arc::new(TurnSlot::default());
    let mut service = Service::new(ServiceInit {
        tx: mpsc::channel(QUEUE_CAP).0,
        ctx: DaemonContext {
            pid: 1,
            exe: PathBuf::from("/nonexistent/dayana"),
            sudo: SudoSlot::new(Arc::clone(&approvals)),
        },
        state: watch::channel(TurnState::Idle).1,
        router: Arc::new(Router::new(Vec::new())),
        approvals: Arc::clone(&approvals),
        slot: Arc::clone(&slot),
        shutdown: CancellationToken::new(),
        voice: VoiceLink::new(),
        close: CloseSlot::new(),
        paths: Paths::resolve(Path::new("/nonexistent"), None, None),
        reload: mpsc::channel(1).0,
        alerts: crate::alerts::AlertStore::new(),
    });
    service.test_caller = Some(caller);
    let (a, b) = UnixStream::pair().expect("par de sockets");
    let server = zbus::connection::Builder::authenticated_socket(Pipe(a), GUID)
        .serve_at(OBJECT_PATH, service)
        .build();
    let client = zbus::connection::Builder::authenticated_socket(Pipe(b), GUID).build();
    let (server, client) = tokio::try_join!(server, client).expect("conexiones");
    let home = tempfile::tempdir().expect("home");
    let env = PolicyEnv {
        home: home.path().to_path_buf(),
        config_dir: home.path().join(".config/dayana"),
        data_dir: home.path().join(".local/share/dayana"),
        uid: 1000,
        daemon_pid: 1,
        tainted: false,
        apps_off: dayana_common::config::AppsOff::default(),
        recent: crate::policy::risk::Recent::default(),
        claude_sig: crate::policy::risk::ClaudeSig::Trusted,
    };
    let runs = Arc::new(AtomicUsize::new(0));
    Rig {
        approvals,
        slot,
        client,
        _server: server,
        _home: home,
        env,
        executor: Executor::new(Counting(Arc::clone(&runs))),
        runs,
    }
}

/// `cp a b` pide aprobación normal; `sudo apt-get install -y x`, la de administrador.
fn critical(sudo: bool) -> Action {
    let command = if sudo {
        "sudo apt-get install -y x"
    } else {
        "cp a b"
    };
    Action::Command(CommandLine {
        command: command.into(),
        why: "prueba".into(),
    })
}

impl Rig {
    /// La acción, su riesgo (que debe ser crítico) y su texto, ya pedida a `Approvals` con `turn`.
    fn ask(
        &self,
        action: &Action,
        turn: &CancellationToken,
    ) -> impl Future<Output = Decision> + use<> {
        let risk = classify(action, &self.env);
        assert!(matches!(risk, Risk::Confirm(_)), "{risk:?}");
        let text = describe(action, &risk, "").expect("cabe");
        let (approvals, turn) = (Arc::clone(&self.approvals), turn.clone());
        async move { approvals.request(text, &turn).await }
    }

    /// La pendiente, leída de la propiedad `Approval` por D-Bus.
    async fn pending(&self) -> ApprovalWire {
        let mut view = self.approvals.watch();
        tokio::time::timeout(WAIT, view.wait_for(Option::is_some))
            .await
            .expect("no apareció ninguna aprobación")
            .expect("la vista se cerró");
        let reply = self
            .client
            .call_method(
                None::<&str>,
                OBJECT_PATH,
                Some("org.freedesktop.DBus.Properties"),
                "Get",
                &(INTERFACE, "Approval"),
            )
            .await
            .expect("Get Approval");
        let value: zbus::OwnedVariant = reply.body().deserialize().expect("variante");
        zbus::as_variant::deserialize_for_property(&value).expect("(tsssxb)")
    }

    /// `Approve` / `Reject` por D-Bus.
    async fn answer(&self, member: &str, id: u64) -> zbus::Result<bool> {
        let args = (id,);
        let call =
            self.client
                .call_method(None::<&str>, OBJECT_PATH, Some(INTERFACE), member, &args);
        let reply = tokio::time::timeout(WAIT, call)
            .await
            .expect("el método no respondió a tiempo")?;
        reply.body().deserialize()
    }

    /// Lo que hace el turno con la decisión: `authorize` y, si autoriza, el ejecutor. Devuelve
    /// cuántas veces se lanzó algo.
    async fn finish(&self, action: Action, decision: Decision) -> usize {
        if let Ok(a) = authorize(action, &self.env, Some(decision)) {
            self.executor.run(a, &CancellationToken::new()).await;
        }
        self.runs.load(Ordering::SeqCst)
    }
}

#[tokio::test(start_paused = true)]
async fn an_unanswered_critical_action_expires_and_nothing_runs() {
    let rig = rig(CallerClass::Island).await;
    let action = critical(false);
    let request = tokio::spawn(rig.ask(&action, &CancellationToken::new()));
    // Sin leer la propiedad: con el reloj parado, tokio adelantaría la caducidad a mitad del `Get`.
    let id = {
        let mut view = rig.approvals.watch();
        let seen = view.wait_for(Option::is_some).await.expect("vista viva");
        seen.as_ref().expect("pendiente").id.get()
    };
    tokio::time::advance(Duration::from_secs(121)).await;
    let decision = request.await.expect("sin pánico");
    assert_eq!(decision, Decision::Expired);
    // Contestar tarde por D-Bus no la revive.
    assert_eq!(rig.answer("Approve", id).await.ok(), Some(false));
    assert_eq!(rig.finish(action, decision).await, 0);
}

#[tokio::test]
async fn a_reject_from_the_island_runs_nothing() {
    let rig = rig(CallerClass::Island).await;
    let action = critical(false);
    let request = rig.ask(&action, &CancellationToken::new());
    let reply = async {
        let view = rig.pending().await;
        assert_eq!(view.kind, KIND_NORMAL);
        rig.answer("Reject", view.id).await.expect("Reject")
    };
    let (decision, resolved) = tokio::join!(request, reply);
    assert!(resolved);
    assert_eq!(decision, Decision::Rejected);
    assert_eq!(rig.finish(action, decision).await, 0);
}

#[tokio::test]
async fn an_approve_from_the_island_or_the_window_runs_it_once() {
    for caller in [CallerClass::Island, CallerClass::Window] {
        let rig = rig(caller).await;
        let action = critical(false);
        let request = rig.ask(&action, &CancellationToken::new());
        let reply = async {
            let view = rig.pending().await;
            rig.answer("Approve", view.id).await.expect("Approve")
        };
        let (decision, resolved) = tokio::join!(request, reply);
        assert!(resolved, "{caller:?}");
        assert!(matches!(decision, Decision::Approved(_)), "{caller:?}");
        assert_eq!(rig.finish(action, decision).await, 1, "{caller:?}");
    }
}

#[tokio::test]
async fn a_sudo_approved_from_the_island_or_the_window_does_not_resolve_and_runs_nothing() {
    for caller in [CallerClass::Island, CallerClass::Window] {
        let rig = rig(caller).await;
        let action = critical(true);
        assert_eq!(
            classify(&action, &rig.env),
            Risk::Confirm(Reason::Sudo),
            "{caller:?}"
        );
        let turn = CancellationToken::new();
        let request = rig.ask(&action, &turn);
        let attempt = async {
            let view = rig.pending().await;
            assert_eq!(view.kind, KIND_SUDO);
            // Solo la ventana sudo de ese id lo contesta: aquí `false` y la pendiente sigue.
            assert_eq!(rig.answer("Approve", view.id).await.ok(), Some(false));
            assert_eq!(rig.pending().await, view, "{caller:?}");
            turn.cancel();
        };
        let (decision, ()) = tokio::time::timeout(WAIT, async { tokio::join!(request, attempt) })
            .await
            .expect("la prueba no terminó");
        assert_eq!(decision, Decision::Cancelled, "{caller:?}");
        assert_eq!(rig.finish(action, decision).await, 0, "{caller:?}");
    }
}

#[tokio::test]
async fn cancel_over_dbus_resolves_it_as_cancelled_and_nothing_runs() {
    let rig = rig(CallerClass::Window).await;
    let action = critical(false);
    // El token del turno es el que publica el trabajador y corta `Cancel()`.
    let turn = CancellationToken::new();
    rig.slot.publish_for_test(turn.clone());
    let request = rig.ask(&action, &turn);
    let cancel = async {
        let view = rig.pending().await;
        let call =
            rig.client
                .call_method(None::<&str>, OBJECT_PATH, Some(INTERFACE), "Cancel", &());
        let reply = tokio::time::timeout(WAIT, call)
            .await
            .expect("Cancel respondió")
            .expect("Cancel");
        assert!(reply.body().deserialize::<bool>().expect("bool"));
        view.id
    };
    let (decision, id) = tokio::join!(request, cancel);
    assert_eq!(decision, Decision::Cancelled);
    // Aprobar después no la revive.
    assert_eq!(rig.answer("Approve", id).await.ok(), Some(false));
    assert_eq!(rig.finish(action, decision).await, 0);
}

/// Un emisor que no puede contestar aprobaciones (`Terminal`) recibe `AccessDenied` y no se lanza
/// nada.
#[tokio::test]
async fn an_answer_from_a_terminal_is_access_denied_and_nothing_runs() {
    let rig = rig(CallerClass::Terminal).await;
    let action = critical(false);
    let turn = CancellationToken::new();
    let request = rig.ask(&action, &turn);
    let attempt = async {
        let view = rig.pending().await;
        let e = rig.answer("Approve", view.id).await.expect_err("denegado");
        assert!(
            matches!(&e, zbus::Error::FDO(f) if matches!(**f, fdo::Error::AccessDenied(_))),
            "{e:?}"
        );
        turn.cancel();
    };
    let (decision, ()) = tokio::join!(request, attempt);
    assert_eq!(decision, Decision::Cancelled);
    assert_eq!(rig.finish(action, decision).await, 0);
}
