#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

//! F1-U09a: cola de 4 y trabajador del demonio (RF-08.4, RNF-07). Proveedor simulado, BD
//! temporal y tiempo pausado; sin red ni D-Bus.

use crate::common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use common::fake_provider::Fake;
use common::fake_runner::FakeRunner;
use dayana::agent::session::Session;
use dayana::agent::turn::{OS_NAME, SYSTEM_TEXT, fill};
use dayana::agent::{Channel, Conversation, Native, Part, Role, ToolCtx, TurnChannel, TurnError};
use dayana::daemon::{
    EnqueueError, MAX_TEXT_BYTES, QUEUE_CAP, Reply, Request, SHUTDOWN_GRACE, TurnSlot, TurnState,
    drain_worker, enqueue, enqueue_with, run_worker,
};
use dayana::exec::Executor;
use dayana::policy::approval::{Approvals, ApprovedBy};
use dayana::policy::caller::SudoSlot;
use dayana::providers::{AssistantTurn, Provider, ProviderError, Router, Stop};
use dayana::tools::ToolSpec;
use dayana_common::config::{ProviderConfig, ProviderKind};
use dayana_common::db::Db;
use dayana_common::dbus_api::WireMood;
use rusqlite::Connection;
use tokio::sync::{mpsc, oneshot, watch};
use tokio_util::sync::CancellationToken;

const KIND: ProviderKind = ProviderKind::AiStudio;

fn text_reply(text: &str) -> Result<AssistantTurn, ProviderError> {
    AssistantTurn::new(
        vec![Part::Text(text.into())],
        Native {
            provider: KIND,
            model: format!("{}-model", KIND.name()),
            raw: serde_json::json!({"role": "assistant", "content": text}),
        },
        Stop::EndTurn,
    )
}

struct Env {
    _dir: tempfile::TempDir,
    path: std::path::PathBuf,
    db: Db,
    router: Router,
    /// Llamadas que recibió el proveedor simulado.
    calls: Arc<AtomicUsize>,
}

fn env(replies: Vec<Result<AssistantTurn, ProviderError>>, delay: Option<Duration>) -> Env {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("dayana.db");
    let db = Db::open(&path).expect("abrir BD");
    let mut fake = Fake::new(KIND, false, replies);
    if let Some(d) = delay {
        fake = fake.with_delay(d);
    }
    let calls = fake.counter();
    let cfg = ProviderConfig {
        kind: KIND,
        model: format!("{}-model", KIND.name()),
        images: false,
        project: None,
        location: None,
    };
    let router = Router::new(vec![(cfg, Ok(Box::new(fake) as Box<dyn Provider>))]);
    Env {
        _dir: dir,
        path,
        db,
        router,
        calls,
    }
}

/// Formato `AAAA-MM-DD HH:MM`.
fn is_minute_stamp(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 16
        && [4, 7, 10, 13].iter().zip(*b"-- :").all(|(i, c)| b[*i] == c)
        && b.iter()
            .enumerate()
            .all(|(i, c)| [4, 7, 10, 13].contains(&i) || c.is_ascii_digit())
}

/// `enqueue` sin cierre ni token: la forma de las pruebas anteriores a F2-U05b.
fn push(
    tx: &mpsc::Sender<Request>,
    text: &str,
    new_session: bool,
) -> Result<oneshot::Receiver<Reply>, EnqueueError> {
    enqueue(
        tx,
        &CancellationToken::new(),
        text,
        new_session,
        TurnChannel::Text,
    )
    .map(|(reply, _cancel)| reply)
}

/// Ejecutor y aprobaciones de prueba (F2-U07a): estas pruebas no usan herramientas.
struct Tools {
    exec: Executor<FakeRunner>,
    approvals: Arc<Approvals>,
    sudo: SudoSlot,
}

impl Tools {
    fn new() -> Tools {
        let approvals = Approvals::new();
        let sudo = SudoSlot::new(Arc::clone(&approvals));
        Tools {
            exec: Executor::new(FakeRunner::default()),
            approvals,
            sudo,
        }
    }

    fn ctx<'a>(&'a self, state: &'a watch::Sender<TurnState>) -> ToolCtx<'a, FakeRunner> {
        ToolCtx {
            executor: &self.exec,
            approvals: &self.approvals,
            sudo: &self.sudo,
            daemon_exe: std::path::Path::new("/nonexistent/bin/dayana"),
            home: std::path::Path::new("/home/prueba"),
            config_dir: std::path::Path::new("/home/prueba/.config/dayana"),
            data_dir: std::path::Path::new("/home/prueba/.local/share/dayana"),
            uid: 1000,
            daemon_pid: 1,
            state,
            apps_off: dayana_common::config::AppsOff::default(),
        }
    }
}

/// `run_worker` sin cierre ni ranura observados: la forma de las pruebas anteriores.
async fn plain_worker(
    rx: mpsc::Receiver<Request>,
    db: &Db,
    router: &Router,
    state: watch::Sender<TurnState>,
) {
    let slot = TurnSlot::default();
    let shutdown = CancellationToken::new();
    let tools = Tools::new();
    run_worker(
        rx,
        db,
        router,
        Conversation::new(),
        &tools.ctx(&state),
        &slot,
        &shutdown,
        tokio::sync::mpsc::channel(1).0,
    )
    .await;
}

// ---- cola ----

#[test]
fn enqueue_rejects_empty_and_blank_without_queueing() {
    let (tx, mut rx) = mpsc::channel::<Request>(QUEUE_CAP);
    assert_eq!(push(&tx, "", false).unwrap_err(), EnqueueError::Empty);
    assert_eq!(push(&tx, "   \n\t", true).unwrap_err(), EnqueueError::Empty);
    assert!(rx.try_recv().is_err(), "no debía encolar nada");
}

#[test]
fn enqueue_rejects_text_over_32_kib_in_bytes_without_queueing() {
    assert_eq!(MAX_TEXT_BYTES, 32 * 1024);
    let (tx, mut rx) = mpsc::channel::<Request>(QUEUE_CAP);
    let _at_limit = push(&tx, &"a".repeat(MAX_TEXT_BYTES), false).expect("en el límite cabe");
    assert_eq!(
        push(&tx, &"a".repeat(MAX_TEXT_BYTES + 1), false).unwrap_err(),
        EnqueueError::TooLong
    );
    // Se cuenta en bytes: 16 385 «ñ» son 32 770 bytes.
    assert_eq!(
        push(&tx, &"ñ".repeat(MAX_TEXT_BYTES / 2 + 1), false).unwrap_err(),
        EnqueueError::TooLong
    );
    let queued = rx.try_recv().expect("la del límite está en la cola");
    assert_eq!(queued.text.len(), MAX_TEXT_BYTES);
    assert!(rx.try_recv().is_err(), "las largas no debían encolarse");
}

#[test]
fn enqueue_is_busy_when_full_and_recovers_after_a_slot_frees() {
    assert_eq!(QUEUE_CAP, 4);
    let (tx, mut rx) = mpsc::channel::<Request>(QUEUE_CAP);
    let mut keep = Vec::new();
    for i in 0..QUEUE_CAP {
        keep.push(push(&tx, &format!("m{i}"), false).expect("cabe"));
    }
    assert_eq!(push(&tx, "m5", false).unwrap_err(), EnqueueError::Busy);
    let first = rx.try_recv().expect("hay una petición");
    assert_eq!(first.text, "m0");
    assert!(!first.new_session);
    push(&tx, "m5", true).expect("con plaza libre vuelve a aceptar");
}

#[test]
fn enqueue_reports_closed_when_worker_is_gone() {
    let (tx, rx) = mpsc::channel::<Request>(QUEUE_CAP);
    drop(rx);
    assert_eq!(push(&tx, "hola", false).unwrap_err(), EnqueueError::Closed);
}

// ---- trabajador ----

async fn answer(rx: oneshot::Receiver<Reply>) -> Reply {
    rx.await.expect("el trabajador debe responder")
}

#[tokio::test(start_paused = true)]
async fn worker_serves_in_order_and_each_gets_its_reply() {
    let e = env(vec![text_reply("uno"), text_reply("dos")], None);
    let (tx, rx) = mpsc::channel(QUEUE_CAP);
    let (state, _watch) = watch::channel(TurnState::Idle);
    let r1 = push(&tx, "primero", true).expect("1");
    let r2 = push(&tx, "segundo", false).expect("2");
    drop(tx);
    let worker = plain_worker(rx, &e.db, &e.router, state);
    let (_, a, b) = tokio::join!(worker, answer(r1), answer(r2));
    let (s1, a) = a.expect("1");
    let (s2, b) = b.expect("2");
    assert_eq!((a.as_str(), b.as_str()), ("uno", "dos"));
    // Misma sesión: la segunda petición no pidió una nueva.
    assert_eq!(s1, s2);
    let conn = Connection::open(&e.path).expect("leer");
    let id: i64 = conn
        .query_row("SELECT id FROM sessions", [], |r| r.get(0))
        .expect("una sola sesión");
    assert_eq!(s1.get(), id, "el SessionId debe ser el de la sesión actual");
}

#[tokio::test(start_paused = true)]
async fn worker_state_goes_idle_thinking_idle() {
    let e = env(vec![text_reply("ok")], Some(Duration::from_millis(100)));
    let (tx, rx) = mpsc::channel(QUEUE_CAP);
    let (state, mut watcher) = watch::channel(TurnState::Idle);
    let reply = push(&tx, "hola", true).expect("encola");
    drop(tx);
    // Fuera del `join!`: este sondea primero al trabajador, que publicaría `Thinking` antes.
    let first = *watcher.borrow_and_update();
    let observer = async {
        let mut seen = vec![first];
        while watcher.changed().await.is_ok() {
            seen.push(*watcher.borrow_and_update());
        }
        seen
    };
    let worker = plain_worker(rx, &e.db, &e.router, state);
    let (_, seen, r) = tokio::join!(worker, observer, answer(reply));
    r.expect("respuesta");
    assert_eq!(
        seen,
        vec![TurnState::Idle, TurnState::Thinking, TurnState::Idle]
    );
}

#[tokio::test(start_paused = true)]
async fn worker_survives_a_failed_turn() {
    // `Invalid` no enfría la posición: la segunda petición vuelve al mismo proveedor.
    let e = env(
        vec![
            Err(ProviderError::Invalid("rechazada".into())),
            text_reply("dos"),
        ],
        None,
    );
    let (tx, rx) = mpsc::channel(QUEUE_CAP);
    let (state, watcher) = watch::channel(TurnState::Idle);
    let r1 = push(&tx, "uno", true).expect("1");
    let r2 = push(&tx, "dos", false).expect("2");
    drop(tx);
    let worker = plain_worker(rx, &e.db, &e.router, state);
    let (_, a, b) = tokio::join!(worker, answer(r1), answer(r2));
    assert!(matches!(a, Err(TurnError::Router(_))), "{a:?}");
    // Un `Ok` tras el fallo prueba que el bucle siguió atendiendo.
    assert_eq!(b.expect("la segunda debe responder").1, "dos");
    assert_eq!(*watcher.borrow(), TurnState::Idle);
}

#[tokio::test(start_paused = true)]
async fn worker_rejects_a_blank_request_built_without_enqueue() {
    let e = env(vec![text_reply("no debía llamarse")], None);
    let (tx, rx) = mpsc::channel(QUEUE_CAP);
    let (state, _watch) = watch::channel(TurnState::Idle);
    let (reply, r) = oneshot::channel();
    tx.try_send(Request {
        text: "  \n".into(),
        new_session: true,
        channel: TurnChannel::Text,
        resume: None,
        attachment: None,
        reply,
        cancel: CancellationToken::new(),
    })
    .expect("cabe");
    drop(tx);
    let worker = plain_worker(rx, &e.db, &e.router, state);
    let (_, r) = tokio::join!(worker, answer(r));
    assert!(matches!(r, Err(TurnError::EmptyInput)), "{r:?}");
    assert_eq!(
        e.calls.load(Ordering::SeqCst),
        0,
        "no debía llamar al proveedor"
    );
}

#[tokio::test(start_paused = true)]
async fn state_returns_to_idle_when_the_worker_is_dropped_mid_turn() {
    let e = env(vec![text_reply("tarde")], Some(Duration::from_millis(100)));
    let (tx, rx) = mpsc::channel(QUEUE_CAP);
    let (state, watcher) = watch::channel(TurnState::Idle);
    let _reply = push(&tx, "hola", true).expect("encola");
    // Soltar el futuro a mitad del turno es lo mismo que abortar su tarea.
    let worker = plain_worker(rx, &e.db, &e.router, state);
    let cut = tokio::time::timeout(Duration::from_millis(50), worker).await;
    assert!(cut.is_err(), "el turno debía seguir en curso");
    assert_eq!(
        e.calls.load(Ordering::SeqCst),
        1,
        "el turno debía haber empezado"
    );
    assert_eq!(*watcher.borrow(), TurnState::Idle);
}

#[tokio::test(start_paused = true)]
async fn worker_ends_cleanly_when_channel_closes() {
    let e = env(vec![], None);
    let (tx, rx) = mpsc::channel::<Request>(QUEUE_CAP);
    let (state, watcher) = watch::channel(TurnState::Idle);
    drop(tx);
    tokio::time::timeout(
        Duration::from_secs(1),
        plain_worker(rx, &e.db, &e.router, state),
    )
    .await
    .expect("debía terminar sin peticiones");
    assert_eq!(*watcher.borrow(), TurnState::Idle);
}

#[tokio::test(start_paused = true)]
async fn worker_uses_db_local_now_for_prompt_and_turns() {
    let e = env(vec![text_reply("ok")], None);
    let (tx, rx) = mpsc::channel(QUEUE_CAP);
    let (state, _watch) = watch::channel(TurnState::Idle);
    let reply = push(&tx, "hola", true).expect("encola");
    drop(tx);
    let before = e.db.local_now().expect("hora antes");
    let worker = plain_worker(rx, &e.db, &e.router, state);
    let (_, r) = tokio::join!(worker, answer(reply));
    r.expect("respuesta");
    let after = e.db.local_now().expect("hora después");

    let conn = Connection::open(&e.path).expect("leer");
    let stamps: Vec<String> = conn
        .prepare("SELECT created_at FROM turns ORDER BY id")
        .expect("prep")
        .query_map([], |r| r.get(0))
        .expect("consulta")
        .collect::<Result<_, _>>()
        .expect("filas");
    assert!(!stamps.is_empty());
    for s in &stamps {
        assert!(is_minute_stamp(s), "created_at con formato inesperado: {s}");
        // Con `AAAA-MM-DD HH:MM` el orden de texto es el cronológico.
        assert!(
            before <= *s && *s <= after,
            "{s} no sale de local_now ({before}..{after})"
        );
    }
    let prompt: String = conn
        .query_row("SELECT system_prompt FROM sessions", [], |r| r.get(0))
        .expect("sesión");
    assert_eq!(prompt, fill(SYSTEM_TEXT, &stamps[0], OS_NAME, None));
}

// ---- cancelación y cierre (F2-U05b, ADR-20, RF-08.1) ----

const HOUR: Duration = Duration::from_secs(3600);
const MARK: &str = "[respuesta cancelada]";

/// (rol, texto) de todos los turnos de la BD, por orden.
fn history(path: &std::path::Path) -> Vec<(String, String)> {
    let conn = Connection::open(path).expect("leer");
    let rows: Vec<(String, String)> = conn
        .prepare("SELECT role, parts_json FROM turns ORDER BY session_id, seq")
        .expect("prep")
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .expect("consulta")
        .collect::<Result<_, _>>()
        .expect("filas");
    rows.into_iter()
        .map(|(role, json)| {
            let parts: Vec<serde_json::Value> = serde_json::from_str(&json).expect("json");
            let text = parts.iter().filter_map(|p| p["data"].as_str()).collect();
            (role, text)
        })
        .collect()
}

/// El historial alterna usuario/asistente y acaba en el marcador de cancelación.
fn assert_valid_cancelled_history(path: &std::path::Path) {
    let h = history(path);
    assert_eq!(h.len(), 2, "{h:?}");
    assert_eq!(h[0].0, "user");
    assert_eq!(h[1], ("assistant".to_owned(), MARK.to_owned()));
}

/// Espera (con tiempo pausado) a que el trabajador publique el token del turno en curso.
async fn published(slot: &TurnSlot) {
    for _ in 0..1000 {
        if slot.is_published() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("el trabajador no publicó el token del turno");
}

#[test]
fn enqueue_gives_each_request_a_child_of_the_shutdown_token() {
    let (tx, mut rx) = mpsc::channel::<Request>(QUEUE_CAP);
    let shutdown = CancellationToken::new();
    let (_reply, returned) =
        enqueue(&tx, &shutdown, "hola", false, TurnChannel::Text).expect("encola");
    let queued = rx.try_recv().expect("en la cola");
    // El token devuelto es el de la petición: quien lo cancela cancela el turno.
    returned.cancel();
    assert!(queued.cancel.is_cancelled());
    assert!(
        !shutdown.is_cancelled(),
        "cancelar una petición no cierra el demonio"
    );
    // El de cierre cancela a todas las peticiones, también las que esperan en la cola.
    let (_reply2, second) =
        enqueue(&tx, &shutdown, "otra", false, TurnChannel::Text).expect("encola");
    shutdown.cancel();
    assert!(second.is_cancelled());
}

#[test]
fn enqueue_after_shutdown_is_closed_and_queues_nothing() {
    let (tx, mut rx) = mpsc::channel::<Request>(QUEUE_CAP);
    let shutdown = CancellationToken::new();
    shutdown.cancel();
    let refused = enqueue(&tx, &shutdown, "hola", false, TurnChannel::Text).map(|_| ());
    assert_eq!(refused, Err(EnqueueError::Closed));
    assert!(rx.try_recv().is_err(), "no debía encolar nada");
}

#[test]
fn cancelling_one_request_does_not_cancel_its_neighbours() {
    let (tx, _rx) = mpsc::channel::<Request>(QUEUE_CAP);
    let shutdown = CancellationToken::new();
    let (_r1, first) = enqueue(&tx, &shutdown, "uno", false, TurnChannel::Text).expect("1");
    let (_r2, second) = enqueue(&tx, &shutdown, "dos", false, TurnChannel::Text).expect("2");
    first.cancel();
    assert!(!second.is_cancelled());
}

#[tokio::test(start_paused = true)]
async fn worker_publishes_the_turn_token_while_it_runs_and_clears_it_after() {
    let e = env(vec![text_reply("ok")], Some(Duration::from_millis(100)));
    let (tx, rx) = mpsc::channel(QUEUE_CAP);
    let (state, _watch) = watch::channel(TurnState::Idle);
    let slot = TurnSlot::default();
    let shutdown = CancellationToken::new();
    assert!(!slot.is_published());
    let (reply, request_token) =
        enqueue(&tx, &shutdown, "hola", true, TurnChannel::Text).expect("encola");
    drop(tx);
    let tools = Tools::new();
    let ctx = tools.ctx(&state);
    let worker = run_worker(
        rx,
        &e.db,
        &e.router,
        Conversation::new(),
        &ctx,
        &slot,
        &shutdown,
        tokio::sync::mpsc::channel(1).0,
    );
    let observer = async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            slot.is_published(),
            "el token debía estar publicado a mitad del turno"
        );
        // Es el de la petición: cancelar el publicado cancela el de la petición.
        assert!(slot.cancel_for_test());
        assert!(request_token.is_cancelled());
    };
    let (_, (), r) = tokio::join!(worker, observer, answer(reply));
    assert!(matches!(r, Err(TurnError::Cancelled)), "{r:?}");
    assert!(
        !slot.is_published(),
        "al terminar el turno no debe quedar un token que Cancel() pueda alcanzar"
    );
}

#[tokio::test(start_paused = true)]
async fn cancelling_the_published_token_ends_the_turn_with_the_marker_and_the_worker_goes_on() {
    let e = env(vec![text_reply("tarde")], Some(HOUR));
    let (tx, rx) = mpsc::channel(QUEUE_CAP);
    let (state, watcher) = watch::channel(TurnState::Idle);
    let slot = TurnSlot::default();
    let shutdown = CancellationToken::new();
    let (reply, _token) = enqueue(&tx, &shutdown, "hola", true, TurnChannel::Text).expect("encola");
    let tools = Tools::new();
    let ctx = tools.ctx(&state);
    let worker = run_worker(
        rx,
        &e.db,
        &e.router,
        Conversation::new(),
        &ctx,
        &slot,
        &shutdown,
        tokio::sync::mpsc::channel(1).0,
    );
    let cancel = async {
        published(&slot).await;
        assert!(slot.cancel_for_test());
    };
    let session = async {
        let r = tokio::time::timeout(Duration::from_secs(30), answer(reply))
            .await
            .expect("Cancel() debía acabar el turno, no esperar a la hora del proveedor");
        // El bucle sigue vivo: se cierra soltando la cola.
        drop(tx);
        r
    };
    let (_, (), r) = tokio::join!(worker, cancel, session);
    assert!(matches!(r, Err(TurnError::Cancelled)), "{r:?}");
    assert_valid_cancelled_history(&e.path);
    assert_eq!(*watcher.borrow(), TurnState::Idle);
}

#[tokio::test(start_paused = true)]
async fn a_request_cancelled_while_it_waits_in_the_queue_ends_cancelled() {
    // Quien la pidió desapareció antes de que le tocara: no debe esperar a la hora del proveedor.
    let e = env(vec![text_reply("no debía llegar")], Some(HOUR));
    let (tx, rx) = mpsc::channel(QUEUE_CAP);
    let (state, _watch) = watch::channel(TurnState::Idle);
    let slot = TurnSlot::default();
    let shutdown = CancellationToken::new();
    let (reply, token) = enqueue(&tx, &shutdown, "hola", true, TurnChannel::Text).expect("encola");
    token.cancel();
    drop(tx);
    // Un centinela en la ranura: si el trabajador publicara el token, al retirarlo la vaciaría.
    let sentinel = CancellationToken::new();
    slot.publish_for_test(sentinel.clone());
    let tools = Tools::new();
    let ctx = tools.ctx(&state);
    let worker = run_worker(
        rx,
        &e.db,
        &e.router,
        Conversation::new(),
        &ctx,
        &slot,
        &shutdown,
        tokio::sync::mpsc::channel(1).0,
    );
    let (_, r) = tokio::time::timeout(Duration::from_secs(30), async {
        tokio::join!(worker, answer(reply))
    })
    .await
    .expect("una petición ya cancelada no debía esperar al proveedor");
    assert!(matches!(r, Err(TurnError::Cancelled)), "{r:?}");
    assert_eq!(e.calls.load(Ordering::SeqCst), 0, "ni proveedor");
    let conn = Connection::open(&e.path).expect("leer");
    let count = |table: &str| -> i64 {
        conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
            .expect("contar")
    };
    assert_eq!((count("sessions"), count("turns")), (0, 0), "ni BD");
    assert!(
        slot.cancel_for_test() && sentinel.is_cancelled(),
        "el trabajador no debía publicar el token de una petición ya cancelada"
    );
}

#[tokio::test(start_paused = true)]
async fn shutdown_cancels_the_turn_in_course_leaves_the_marker_and_the_worker_ends() {
    let e = env(vec![text_reply("tarde")], Some(HOUR));
    // `tx` sigue vivo: el trabajador solo puede terminar por el token de cierre.
    let (tx, rx) = mpsc::channel(QUEUE_CAP);
    let (state, watcher) = watch::channel(TurnState::Idle);
    let slot = TurnSlot::default();
    let shutdown = CancellationToken::new();
    let (reply, _token) = enqueue(&tx, &shutdown, "hola", true, TurnChannel::Text).expect("encola");
    let tools = Tools::new();
    let ctx = tools.ctx(&state);
    let worker = run_worker(
        rx,
        &e.db,
        &e.router,
        Conversation::new(),
        &ctx,
        &slot,
        &shutdown,
        tokio::sync::mpsc::channel(1).0,
    );
    let stop = async {
        published(&slot).await;
        shutdown.cancel();
    };
    let (_, (), r) = tokio::time::timeout(Duration::from_secs(30), async {
        tokio::join!(worker, stop, answer(reply))
    })
    .await
    .expect("el cierre debía terminar el turno y el bucle");
    assert!(matches!(r, Err(TurnError::Cancelled)), "{r:?}");
    assert_valid_cancelled_history(&e.path);
    assert_eq!(*watcher.borrow(), TurnState::Idle);
    drop(tx);
}

#[tokio::test(start_paused = true)]
async fn after_shutdown_the_queued_requests_are_not_accepted_and_the_queue_closes() {
    let e = env(
        vec![text_reply("tarde"), text_reply("no debía servirse")],
        Some(HOUR),
    );
    let (tx, rx) = mpsc::channel(QUEUE_CAP);
    let (state, _watch) = watch::channel(TurnState::Idle);
    let slot = TurnSlot::default();
    let shutdown = CancellationToken::new();
    let (first, _t1) = enqueue(&tx, &shutdown, "uno", true, TurnChannel::Text).expect("1");
    let (second, _t2) = enqueue(&tx, &shutdown, "dos", false, TurnChannel::Text).expect("2");
    let tools = Tools::new();
    let ctx = tools.ctx(&state);
    let worker = run_worker(
        rx,
        &e.db,
        &e.router,
        Conversation::new(),
        &ctx,
        &slot,
        &shutdown,
        tokio::sync::mpsc::channel(1).0,
    );
    let stop = async {
        published(&slot).await;
        shutdown.cancel();
    };
    let (_, (), first, second) = tokio::time::timeout(Duration::from_secs(30), async {
        tokio::join!(worker, stop, answer(first), second)
    })
    .await
    .expect("el cierre debía terminar");
    assert!(matches!(first, Err(TurnError::Cancelled)), "{first:?}");
    assert!(
        second.is_err(),
        "la petición de la cola no debía atenderse: {second:?}"
    );
    assert_eq!(
        e.calls.load(Ordering::SeqCst),
        1,
        "solo el turno en curso llamó al proveedor"
    );
    // El trabajador ya no existe: la cola está cerrada.
    assert_eq!(push(&tx, "tarde", false).unwrap_err(), EnqueueError::Closed);
}

#[tokio::test(start_paused = true)]
async fn a_worker_started_after_shutdown_serves_nothing() {
    let e = env(vec![text_reply("no debía servirse")], None);
    let (tx, rx) = mpsc::channel(QUEUE_CAP);
    let (state, _watch) = watch::channel(TurnState::Idle);
    let slot = TurnSlot::default();
    let shutdown = CancellationToken::new();
    let (reply, _token) = enqueue(&tx, &shutdown, "hola", true, TurnChannel::Text).expect("encola");
    shutdown.cancel();
    let tools = Tools::new();
    let ctx = tools.ctx(&state);
    tokio::time::timeout(
        Duration::from_secs(1),
        run_worker(
            rx,
            &e.db,
            &e.router,
            Conversation::new(),
            &ctx,
            &slot,
            &shutdown,
            tokio::sync::mpsc::channel(1).0,
        ),
    )
    .await
    .expect("con el cierre ya pedido el trabajador debía salir");
    assert!(reply.await.is_err(), "no debía haber respuesta");
    assert_eq!(e.calls.load(Ordering::SeqCst), 0);
    drop(tx);
}

#[test]
fn the_shutdown_grace_is_5_seconds_and_longer_than_the_2_seconds_of_the_process_groups() {
    assert_eq!(SHUTDOWN_GRACE, Duration::from_secs(5));
    // `exec::GRACE` (SIGTERM → SIGKILL de los grupos) es de 2 s: el cierre debe dejarle sitio.
    assert!(SHUTDOWN_GRACE > Duration::from_secs(2));
}

#[tokio::test(start_paused = true)]
async fn drain_worker_cancels_the_shutdown_token_and_returns_true_if_the_worker_ends_in_time() {
    let shutdown = CancellationToken::new();
    let worker = async {
        shutdown.cancelled().await;
        tokio::time::sleep(Duration::from_secs(1)).await;
    };
    let start = tokio::time::Instant::now();
    let in_time = drain_worker(&shutdown, worker, SHUTDOWN_GRACE).await;
    assert!(shutdown.is_cancelled());
    assert!(in_time, "el trabajador terminó en 1 s");
    assert!(
        start.elapsed() < SHUTDOWN_GRACE,
        "no debía esperar el plazo entero"
    );
}

#[tokio::test(start_paused = true)]
async fn drain_worker_gives_up_after_exactly_the_grace_and_returns_false() {
    let shutdown = CancellationToken::new();
    let start = tokio::time::Instant::now();
    // Un trabajador que ignora el cierre: el proceso debe salir igualmente.
    let in_time = drain_worker(&shutdown, std::future::pending::<()>(), SHUTDOWN_GRACE).await;
    assert!(!in_time);
    assert!(shutdown.is_cancelled());
    assert_eq!(start.elapsed(), SHUTDOWN_GRACE);
}

#[tokio::test(start_paused = true)]
async fn sigterm_flow_with_the_real_worker_cancels_the_turn_and_ends_inside_the_grace() {
    let e = env(vec![text_reply("tarde")], Some(HOUR));
    let (tx, rx) = mpsc::channel(QUEUE_CAP);
    let (state, _watch) = watch::channel(TurnState::Idle);
    let slot = TurnSlot::default();
    let shutdown = CancellationToken::new();
    let (reply, _token) = enqueue(&tx, &shutdown, "hola", true, TurnChannel::Text).expect("encola");
    let tools = Tools::new();
    let ctx = tools.ctx(&state);
    let mut worker = std::pin::pin!(run_worker(
        rx,
        &e.db,
        &e.router,
        Conversation::new(),
        &ctx,
        &slot,
        &shutdown,
        tokio::sync::mpsc::channel(1).0,
    ));
    // Lo que hace `main`: el trabajador corre en un `select!` y, al llegar SIGTERM (aquí, a
    // 1 s con el turno en curso), se drena el mismo futuro.
    let sigterm = async {
        tokio::select! {
            () = &mut worker => panic!("el trabajador no debía terminar solo"),
            () = tokio::time::sleep(Duration::from_secs(1)) => {}
        }
        assert!(slot.is_published(), "turno en curso");
        drain_worker(&shutdown, &mut worker, SHUTDOWN_GRACE).await
    };
    let (in_time, r) = tokio::join!(sigterm, reply);
    assert!(in_time, "el cierre debía caber en el plazo");
    assert!(matches!(r, Ok(Err(TurnError::Cancelled))), "{r:?}");
    assert_valid_cancelled_history(&e.path);
    drop(tx);
}

#[tokio::test(start_paused = true)]
async fn at_startup_the_last_text_session_cut_by_shutdown_gets_the_marker_once() {
    let e = env(vec![], None);
    let now = e.db.local_now().expect("hora");
    // La anterior acaba en un turno de usuario porque se compactó y siguió en la siguiente.
    let user = |s: &mut Session, text: &str| {
        s.push(&e.db, Role::User, vec![Part::Text(text.into())], None, &now)
            .expect("turno de usuario");
    };
    let mut older = Session::new(
        &e.db,
        TurnChannel::Text.channel(),
        "p".into(),
        Vec::new().into(),
        &now,
        None,
    )
    .expect("sesión");
    user(&mut older, "compactada");
    // La última: el cierre agotó su plazo con el turno en curso.
    let mut last = Session::new(
        &e.db,
        TurnChannel::Text.channel(),
        "p".into(),
        Vec::new().into(),
        &now,
        None,
    )
    .expect("sesión");
    user(&mut last, "cortada");
    for _ in 0..2 {
        let (tx, rx) = mpsc::channel::<Request>(QUEUE_CAP);
        let (state, _watch) = watch::channel(TurnState::Idle);
        drop(tx);
        plain_worker(rx, &e.db, &e.router, state).await;
    }
    let by_session = |id: i64| -> Vec<(String, String)> {
        let conn = Connection::open(&e.path).expect("leer");
        conn.prepare("SELECT role, parts_json FROM turns WHERE session_id = ?1 ORDER BY seq")
            .expect("prep")
            .query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))
            .expect("consulta")
            .collect::<Result<_, _>>()
            .expect("filas")
    };
    // El mismo formato que guarda `Session::push`.
    let marker = format!(r#"[{{"type":"text","data":"{MARK}"}}]"#);
    // Una sola vez aunque el trabajador arranque dos veces, y sin `native`.
    assert_eq!(
        by_session(last.id().get()),
        [
            (
                "user".to_owned(),
                r#"[{"type":"text","data":"cortada"}]"#.to_owned()
            ),
            ("assistant".to_owned(), marker),
        ]
    );
    assert_eq!(
        by_session(older.id().get()).len(),
        1,
        "solo la última sesión"
    );
    let conn = Connection::open(&e.path).expect("leer");
    let natives: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM turns WHERE native_json IS NOT NULL",
            [],
            |r| r.get(0),
        )
        .expect("contar");
    assert_eq!(natives, 0);
}

#[tokio::test(start_paused = true)]
async fn at_startup_a_session_that_ends_in_an_answer_is_left_alone() {
    let e = env(vec![text_reply("hecho")], None);
    let (tx, rx) = mpsc::channel(QUEUE_CAP);
    let (state, _watch) = watch::channel(TurnState::Idle);
    let reply = push(&tx, "hola", true).expect("encola");
    drop(tx);
    let (_, r) = tokio::join!(plain_worker(rx, &e.db, &e.router, state), answer(reply));
    r.expect("respuesta");
    // Otro arranque sobre la misma BD: la sesión ya acaba en la respuesta.
    let (tx, rx) = mpsc::channel::<Request>(QUEUE_CAP);
    let (state, _watch) = watch::channel(TurnState::Idle);
    drop(tx);
    plain_worker(rx, &e.db, &e.router, state).await;
    let h = history(&e.path);
    assert_eq!(
        h,
        [
            ("user".to_owned(), "hola".to_owned()),
            ("assistant".to_owned(), "hecho".to_owned())
        ]
    );
}

// ---- MB-16 (RF-06.8, D-38): el trabajador manda la emoción de cada turno a `publish_mood` ----
//
// Es la mitad de punta a punta que el banco de D-Bus no alcanza: el proveedor simulado (`Fake`) solo
// existe en las pruebas de integración y `test_pipe` solo en las del crate. La otra mitad, del canal
// a la señal `Mood(s)`, la cubre `dbus_mood_tests.rs`; `main.rs::serve` solo los ata.

fn ls_call(id: &str) -> Result<AssistantTurn, ProviderError> {
    AssistantTurn::new(
        vec![Part::ToolCall {
            call_id: id.into(),
            name: "run_command".into(),
            args: serde_json::json!({"command": if cfg!(windows) { "dir" } else { "ls" }, "why": "prueba"}),
        }],
        Native {
            provider: KIND,
            model: format!("{}-model", KIND.name()),
            raw: serde_json::json!({"role": "assistant", "content": null}),
        },
        Stop::ToolUse,
    )
}

/// Respuesta del modelo que pide herramientas (`Stop::ToolUse`).
fn calls_reply(parts: Vec<Part>) -> Result<AssistantTurn, ProviderError> {
    AssistantTurn::new(
        parts,
        Native {
            provider: KIND,
            model: format!("{}-model", KIND.name()),
            raw: serde_json::json!({"role": "assistant", "content": null}),
        },
        Stop::ToolUse,
    )
}

/// El modelo pide abrir una URL (crítica: pide aprobación) al retomar.
fn open_url_call(id: &str) -> Part {
    Part::ToolCall {
        call_id: id.into(),
        name: "desktop".into(),
        args: serde_json::json!({"action": "open_url", "url": "https://example.com"}),
    }
}

/// El modelo pide añadir una nota (pide aprobación) al retomar.
fn notes_add_call(id: &str) -> Part {
    Part::ToolCall {
        call_id: id.into(),
        name: "notes".into(),
        args: serde_json::json!({"action": "add", "title": "t", "body": "b"}),
    }
}

fn spec(name: &str) -> ToolSpec {
    ToolSpec {
        name: name.into(),
        description: format!("herramienta {name}"),
        parameters: serde_json::json!({"type": "object", "properties": {}}),
    }
}

/// Un suceso por turno correcto con emoción, también dos `Happy` seguidos; ninguno sin acciones,
/// ni antes ni después de uno contento.
#[tokio::test(start_paused = true)]
async fn the_worker_sends_one_mood_event_per_happy_turn_and_none_without_actions() {
    let e = env(
        vec![
            text_reply("Hola"),
            ls_call("c1"),
            text_reply("Hecho"),
            ls_call("c2"),
            text_reply("Otra vez"),
            text_reply("Adiós"),
        ],
        None,
    );
    let approvals = Approvals::new();
    let tools = Tools {
        exec: Executor::new(FakeRunner::new(vec![
            FakeRunner::ok("a"),
            FakeRunner::ok("b"),
        ])),
        sudo: SudoSlot::new(Arc::clone(&approvals)),
        approvals,
    };
    let (state, _watch) = watch::channel(TurnState::Idle);
    let ctx = tools.ctx(&state);
    let (slot, shutdown) = (TurnSlot::default(), CancellationToken::new());
    let (mood_tx, mut mood) = mpsc::channel(dayana::daemon::MOOD_CAP);
    let (tx, rx) = mpsc::channel(QUEUE_CAP);
    let worker = run_worker(
        rx,
        &e.db,
        &e.router,
        Conversation::new(),
        &ctx,
        &slot,
        &shutdown,
        mood_tx,
    );
    let script = async {
        let mut turn = async |text: &str| {
            answer(push(&tx, text, false).expect("encola"))
                .await
                .expect("turno");
            mood.try_recv()
        };
        let none = Err(mpsc::error::TryRecvError::Empty);
        assert_eq!(turn("hola").await, none, "sin acciones");
        assert_eq!(turn("lista").await, Ok(WireMood::Happy));
        assert_eq!(
            turn("otra").await,
            Ok(WireMood::Happy),
            "el segundo también"
        );
        assert_eq!(turn("adiós").await, none, "tras uno contento, sin acciones");
        drop(tx);
    };
    tokio::join!(worker, script);
}

// ---- retomar dentro de la vieja: la voz y el trabajador (ADR-59 de PN.5, R-121..R-131) ----

/// Sesión de otro canal (Meet) con un turno: `resume_target` la rechaza (no es texto ni voz).
fn seed_meet_session(db: &Db) -> dayana::agent::SessionId {
    let mut s = Session::new(
        db,
        Channel::MeetSummary,
        "resumen".into(),
        Arc::from([]),
        "2026-11-26 10:00",
        None,
    )
    .expect("sesión meet");
    s.push(
        db,
        Role::User,
        vec![Part::Text("reunión".into())],
        None,
        "2026-11-26 10:00",
    )
    .expect("turno meet");
    s.id()
}

/// (sesiones, turnos) de la BD, para comprobar que un rechazo no escribe nada.
fn db_counts(path: &std::path::Path) -> (i64, i64) {
    let conn = Connection::open(path).expect("abrir");
    let count = |table: &str| -> i64 {
        conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
            .expect("contar")
    };
    (count("sessions"), count("turns"))
}

/// Retomar la sesión de la voz la suelta: si no, el siguiente turno de voz escribiría con su
/// `next_seq` viejo y chocaría en `UNIQUE(session_id, seq)` (fallo interno).
#[tokio::test(start_paused = true)]
async fn resuming_the_voice_session_releases_it_and_the_voice_continues_cleanly() {
    let e = env(
        vec![text_reply("uno"), text_reply("dos"), text_reply("tres")],
        None,
    );
    let (tx, rx) = mpsc::channel(QUEUE_CAP);
    let (state, _watch) = watch::channel(TurnState::Idle);
    let slot = TurnSlot::default();
    let shutdown = CancellationToken::new();
    let tools = Tools::new();
    let ctx = tools.ctx(&state);
    let worker = run_worker(
        rx,
        &e.db,
        &e.router,
        Conversation::new(),
        &ctx,
        &slot,
        &shutdown,
        tokio::sync::mpsc::channel(1).0,
    );
    let script = async {
        // La voz abre su sesión.
        let (voice, _) = answer(
            enqueue(&tx, &shutdown, "hola", true, TurnChannel::Voice)
                .expect("voz")
                .0,
        )
        .await
        .expect("turno de voz");
        // El texto retoma esa misma sesión.
        let (resumed, _) = answer(
            enqueue_with(
                &tx,
                &shutdown,
                "continúa",
                false,
                TurnChannel::Text,
                Some(voice),
            )
            .expect("retoma")
            .0,
        )
        .await
        .expect("turno de texto");
        assert_eq!(resumed, voice, "retoma la misma sesión");
        // La voz ya no la tiene: abre otra en vez de chocar con el `next_seq` viejo.
        let (next, _) = answer(
            enqueue(&tx, &shutdown, "sigo", false, TurnChannel::Voice)
                .expect("voz 2")
                .0,
        )
        .await
        .expect("la voz debe poder seguir tras soltarla");
        assert_ne!(next, voice, "tras soltarla, la voz abre otra sesión");
        drop(tx);
    };
    tokio::join!(worker, script);
}

/// Un rechazo al retomar (sesión de otro canal) no suelta la voz ni escribe en la BD: la voz
/// sigue con su sesión y el turno siguiente no falla.
#[tokio::test(start_paused = true)]
async fn a_refused_resume_leaves_the_voice_session_and_the_db_untouched() {
    let e = env(vec![text_reply("uno"), text_reply("dos")], None);
    let (tx, rx) = mpsc::channel(QUEUE_CAP);
    let (state, _watch) = watch::channel(TurnState::Idle);
    let slot = TurnSlot::default();
    let shutdown = CancellationToken::new();
    let tools = Tools::new();
    let ctx = tools.ctx(&state);
    let meet = seed_meet_session(&e.db);
    let worker = run_worker(
        rx,
        &e.db,
        &e.router,
        Conversation::new(),
        &ctx,
        &slot,
        &shutdown,
        tokio::sync::mpsc::channel(1).0,
    );
    let script = async {
        let (voice, _) = answer(
            enqueue(&tx, &shutdown, "hola", true, TurnChannel::Voice)
                .expect("voz")
                .0,
        )
        .await
        .expect("turno de voz");
        let before = db_counts(&e.path);
        let refused = answer(
            enqueue_with(
                &tx,
                &shutdown,
                "retoma",
                false,
                TurnChannel::Text,
                Some(meet),
            )
            .expect("retoma")
            .0,
        )
        .await;
        assert!(matches!(refused, Err(TurnError::Refused(_))), "{refused:?}");
        assert_eq!(db_counts(&e.path), before, "el rechazo no escribe nada");
        // La voz sigue con la suya.
        let (again, _) = answer(
            enqueue(&tx, &shutdown, "adiós", false, TurnChannel::Voice)
                .expect("voz 2")
                .0,
        )
        .await
        .expect("la voz sigue viva");
        assert_eq!(again, voice, "el rechazo no soltó la voz");
        drop(tx);
    };
    tokio::join!(worker, script);
}

/// Retomar una sesión que no se puede retomar (sin turnos o inexistente; T8, #117: la ventana de Windows lo pide por la tubería): el
/// trabajador real la rechaza con `Refused` y su texto fijo, sin crear sesión ni escribir turnos.
#[tokio::test(start_paused = true)]
async fn a_resume_of_a_session_with_no_turns_is_refused_and_writes_nothing() {
    let e = env(vec![text_reply("uno")], None);
    let (tx, rx) = mpsc::channel(QUEUE_CAP);
    let (state, _watch) = watch::channel(TurnState::Idle);
    let slot = TurnSlot::default();
    let shutdown = CancellationToken::new();
    let tools = Tools::new();
    let ctx = tools.ctx(&state);
    // Fuera del crate no se fabrica un `SessionId` de una fila que no existe, así que se usa una sesión
    // de texto sin turnos: `resume_target` da `None` igual que con un id inexistente (misma rama).
    let empty = Session::new(
        &e.db,
        Channel::Text,
        "sys".into(),
        Arc::from([]),
        "2026-11-26 10:00",
        None,
    )
    .expect("sesión sin turnos")
    .id();
    let worker = run_worker(
        rx,
        &e.db,
        &e.router,
        Conversation::new(),
        &ctx,
        &slot,
        &shutdown,
        tokio::sync::mpsc::channel(1).0,
    );
    let script = async {
        let before = db_counts(&e.path);
        let refused = answer(
            enqueue_with(
                &tx,
                &shutdown,
                "retoma",
                false,
                TurnChannel::Text,
                Some(empty),
            )
            .expect("retoma")
            .0,
        )
        .await;
        let Err(TurnError::Refused(text)) = refused else {
            panic!("se esperaba `Refused`: {refused:?}");
        };
        assert_eq!(
            text,
            "esa conversación no se puede retomar (no existe o no tiene turnos)"
        );
        assert_eq!(db_counts(&e.path), before, "el rechazo no escribe nada");
        drop(tx);
    };
    tokio::join!(worker, script);
}

/// Si `Session::load` falla al retomar la sesión de la voz (pasa `resume_target`, pero tiene un
/// turno con `parts_json` que no es una lista de partes), la voz NO se suelta: la petición da error, la BD no cambia y la siguiente
/// orden de voz sigue en la misma sesión. Con la voz soltada antes de cargar (el orden antiguo),
/// la voz abría otra sesión.
#[tokio::test(start_paused = true)]
async fn a_failed_load_on_resume_keeps_the_voice_session_and_the_db_untouched() {
    let e = env(vec![text_reply("uno"), text_reply("dos")], None);
    let (tx, rx) = mpsc::channel(QUEUE_CAP);
    let (state, _watch) = watch::channel(TurnState::Idle);
    let slot = TurnSlot::default();
    let shutdown = CancellationToken::new();
    let tools = Tools::new();
    let ctx = tools.ctx(&state);
    let worker = run_worker(
        rx,
        &e.db,
        &e.router,
        Conversation::new(),
        &ctx,
        &slot,
        &shutdown,
        tokio::sync::mpsc::channel(1).0,
    );
    let script = async {
        let (voice, _) = answer(
            enqueue(&tx, &shutdown, "hola", true, TurnChannel::Voice)
                .expect("voz")
                .0,
        )
        .await
        .expect("turno de voz");
        // Un turno no válido (la BD solo exige JSON) en un `seq` lejano, para que el siguiente
        // turno de la voz (seq 2) no choque con él: la sesión tiene turnos, pero no se carga.
        Connection::open(&e.path)
            .expect("abrir")
            .execute(
                "INSERT INTO turns(session_id, seq, role, parts_json, created_at) \
                 VALUES (?1, 1000, 'user', '{}', '2026-11-26 10:00')",
                [voice.get()],
            )
            .expect("turno no válido");
        let before = db_counts(&e.path);
        let failed = answer(
            enqueue_with(
                &tx,
                &shutdown,
                "retoma",
                false,
                TurnChannel::Text,
                Some(voice),
            )
            .expect("retoma")
            .0,
        )
        .await;
        assert!(matches!(failed, Err(TurnError::Refused(_))), "{failed:?}");
        assert_eq!(
            db_counts(&e.path),
            before,
            "la carga fallida no escribe nada"
        );
        // La voz sigue con la suya: la carga fallida no la soltó.
        let (again, _) = answer(
            enqueue(&tx, &shutdown, "sigo", false, TurnChannel::Voice)
                .expect("voz 2")
                .0,
        )
        .await
        .expect("la voz sigue viva");
        assert_eq!(again, voice, "la carga fallida no soltó la voz");
        drop(tx);
    };
    tokio::join!(worker, script);
}

/// Retomar otra sesión (no la de la voz) no suelta la voz: sigue con la suya.
#[tokio::test(start_paused = true)]
async fn resuming_another_session_does_not_release_the_voice() {
    let e = env(
        vec![
            text_reply("voz"),
            text_reply("otro"),
            text_reply("retoma el otro"),
            text_reply("voz otra vez"),
        ],
        None,
    );
    let (tx, rx) = mpsc::channel(QUEUE_CAP);
    let (state, _watch) = watch::channel(TurnState::Idle);
    let slot = TurnSlot::default();
    let shutdown = CancellationToken::new();
    let tools = Tools::new();
    let ctx = tools.ctx(&state);
    let worker = run_worker(
        rx,
        &e.db,
        &e.router,
        Conversation::new(),
        &ctx,
        &slot,
        &shutdown,
        tokio::sync::mpsc::channel(1).0,
    );
    let script = async {
        let (voice, _) = answer(
            enqueue(&tx, &shutdown, "hola", true, TurnChannel::Voice)
                .expect("voz")
                .0,
        )
        .await
        .expect("turno de voz");
        // Una sesión de texto que no es la de la voz.
        let (text, _) = answer(
            enqueue(&tx, &shutdown, "otro", true, TurnChannel::Text)
                .expect("texto")
                .0,
        )
        .await
        .expect("turno de texto");
        assert_ne!(text, voice);
        let (resumed, _) = answer(
            enqueue_with(
                &tx,
                &shutdown,
                "retoma el otro",
                false,
                TurnChannel::Text,
                Some(text),
            )
            .expect("retoma")
            .0,
        )
        .await
        .expect("retoma el otro");
        assert_eq!(resumed, text);
        // La voz sigue con la suya: no se soltó.
        let (again, _) = answer(
            enqueue(&tx, &shutdown, "sigo", false, TurnChannel::Voice)
                .expect("voz 2")
                .0,
        )
        .await
        .expect("la voz sigue");
        assert_eq!(again, voice, "retomar otra sesión no toca la voz");
        drop(tx);
    };
    tokio::join!(worker, script);
}

/// CRÍTICO (ronda 2, C-1): retomar en el trabajador deja la conversación contaminada (`tainted`),
/// así que `open_url` y `notes add` piden aprobación y no se ejecutan sin ella. Es la mitad de
/// punta a punta: el trabajador carga la sesión con `Session::load` (el camino de producción) y
/// sin `self.tainted = true` al retomar los lanzamientos saldrían como «no_requerida» y `notes`
/// escribiría. Sin la contaminación, `FakeRunner` registraría el `open_url` y la fila sería
/// `no_requerida`.
#[tokio::test(start_paused = true)]
async fn resumed_session_through_the_worker_asks_and_runs_nothing() {
    let e = env(
        vec![
            calls_reply(vec![open_url_call("c1")]),
            calls_reply(vec![notes_add_call("c2")]),
            text_reply("ok"),
        ],
        None,
    );
    let runner = FakeRunner::default();
    let approvals = Approvals::new();
    let tools = Tools {
        exec: Executor::new(runner.clone()),
        sudo: SudoSlot::new(Arc::clone(&approvals)),
        approvals: Arc::clone(&approvals),
    };
    let id = seed_text_session_with(
        &e.db,
        "2026-11-26 10:00",
        vec![spec("desktop"), spec("notes")],
        None,
    );
    let (tx, rx) = mpsc::channel(QUEUE_CAP);
    let (state, _watch) = watch::channel(TurnState::Idle);
    let slot = TurnSlot::default();
    let shutdown = CancellationToken::new();
    let ctx = tools.ctx(&state);
    let worker = run_worker(
        rx,
        &e.db,
        &e.router,
        Conversation::new(),
        &ctx,
        &slot,
        &shutdown,
        tokio::sync::mpsc::channel(1).0,
    );
    // Rechaza cada aprobación pendiente. No termina por sí solo: lo corta el `select!` de abajo
    // cuando el turno acaba (si no, `join!` esperaría para siempre).
    let reject = async {
        let mut w = approvals.watch();
        loop {
            let seen = w
                .wait_for(Option::is_some)
                .await
                .expect("watch de aprobaciones");
            let view = (*seen).clone().expect("hay una pendiente");
            drop(seen);
            assert!(approvals.answer(view.id, ApprovedBy::Window, false));
        }
    };
    let script = async {
        let (reply, _) = enqueue_with(
            &tx,
            &shutdown,
            "abre y apunta",
            false,
            TurnChannel::Text,
            Some(id),
        )
        .expect("retomar");
        drop(tx);
        let turn = answer(reply);
        tokio::pin!(turn);
        tokio::pin!(reject);
        // El rechazo acompaña al turno: deja de sondearse cuando el turno termina.
        let reply = tokio::select! {
            r = &mut turn => r.expect("turno"),
            () = &mut reject => unreachable!("el bombeo de rechazos no termina"),
        };
        assert_eq!((reply.0).get(), id.get(), "retoma la sesión pedida");
        let actions = db_actions(&e.path);
        assert_eq!(actions.len(), 2, "se preguntó por las dos: {actions:?}");
        assert_eq!(
            actions[0],
            (
                "desktop".to_owned(),
                "rechazada".to_owned(),
                "no_ejecutada".to_owned()
            )
        );
        assert_eq!(
            actions[1],
            (
                "notes".to_owned(),
                "rechazada".to_owned(),
                "no_ejecutada".to_owned()
            )
        );
        assert!(
            runner.argvs().is_empty(),
            "no se lanzó nada: {:?}",
            runner.argvs()
        );
    };
    tokio::join!(worker, script);
}

/// (herramienta, aprobación, resultado) de cada acción registrada, por orden.
fn db_actions(path: &std::path::Path) -> Vec<(String, String, String)> {
    let conn = Connection::open(path).expect("abrir");
    let mut st = conn
        .prepare("SELECT tool, approval, outcome FROM actions ORDER BY id")
        .expect("preparar");
    st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .expect("consulta")
        .collect::<Result<_, _>>()
        .expect("filas")
}

/// Sesión de texto terminada (user + assistant) con un inicio dado; `parent` la marca como
/// continuación de otra (un eslabón de la cadena de compactaciones).
fn seed_text_session(
    db: &Db,
    started_at: &str,
    parent: Option<dayana::agent::SessionId>,
) -> dayana::agent::SessionId {
    seed_text_session_with(db, started_at, Vec::new(), parent)
}

/// Como `seed_text_session`, con las herramientas congeladas que se le den.
fn seed_text_session_with(
    db: &Db,
    started_at: &str,
    tools: Vec<ToolSpec>,
    parent: Option<dayana::agent::SessionId>,
) -> dayana::agent::SessionId {
    let mut s = Session::new(
        db,
        Channel::Text,
        "Eres Dayana.".into(),
        Arc::from(tools),
        started_at,
        parent,
    )
    .expect("sesión de texto");
    s.push(
        db,
        Role::User,
        vec![Part::Text("hola".into())],
        None,
        started_at,
    )
    .expect("user");
    s.push(
        db,
        Role::Assistant,
        vec![Part::Text("hola de vuelta".into())],
        None,
        started_at,
    )
    .expect("assistant");
    s.id()
}

/// Turnos de una sesión concreta.
fn session_turns(path: &std::path::Path, id: dayana::agent::SessionId) -> i64 {
    let conn = Connection::open(path).expect("abrir");
    conn.query_row(
        "SELECT COUNT(*) FROM turns WHERE session_id = ?1",
        [id.get()],
        |r| r.get(0),
    )
    .expect("contar turnos")
}

/// Retomar un eslabón viejo de la cadena aterriza en la cabeza (la continuación), y solo ella
/// recibe el turno nuevo: el padre queda intacto.
#[tokio::test(start_paused = true)]
async fn resume_with_continuation_appends_only_to_the_chain_head() {
    let e = env(vec![text_reply("sigo")], None);
    let (tx, rx) = mpsc::channel(QUEUE_CAP);
    let (state, _watch) = watch::channel(TurnState::Idle);
    let slot = TurnSlot::default();
    let shutdown = CancellationToken::new();
    let tools = Tools::new();
    let ctx = tools.ctx(&state);
    let parent = seed_text_session(&e.db, "2026-11-01 10:00", None);
    let child = seed_text_session(&e.db, "2026-11-02 10:00", Some(parent));
    let parent_before = session_turns(&e.path, parent);
    let child_before = session_turns(&e.path, child);
    let worker = run_worker(
        rx,
        &e.db,
        &e.router,
        Conversation::new(),
        &ctx,
        &slot,
        &shutdown,
        tokio::sync::mpsc::channel(1).0,
    );
    let script = async {
        let (resumed, _) = answer(
            enqueue_with(
                &tx,
                &shutdown,
                "continúa",
                false,
                TurnChannel::Text,
                Some(parent),
            )
            .expect("retomar")
            .0,
        )
        .await
        .expect("turno de retomar");
        assert_eq!(
            resumed, child,
            "retoma la cabeza de la cadena, no el eslabón"
        );
        assert_eq!(
            session_turns(&e.path, parent),
            parent_before,
            "el padre no recibe nada"
        );
        assert!(
            session_turns(&e.path, child) > child_before,
            "el turno nuevo va solo a la cabeza"
        );
        drop(tx);
    };
    tokio::join!(worker, script);
}
