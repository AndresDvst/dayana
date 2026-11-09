#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

//! F1-U09a: cola de 4 y trabajador del demonio (RF-08.4, RNF-07). Proveedor simulado, BD
//! temporal y tiempo pausado; sin red ni D-Bus.

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use common::fake_provider::Fake;
use dayana::agent::turn::SYSTEM_TEXT;
use dayana::agent::{Conversation, Native, Part, TurnError};
use dayana::daemon::{
    EnqueueError, MAX_TEXT_BYTES, QUEUE_CAP, Reply, Request, State, enqueue, run_worker,
};
use dayana::providers::{AssistantTurn, Provider, ProviderError, Router, Stop};
use dayana_common::config::{ProviderConfig, ProviderKind};
use dayana_common::db::Db;
use rusqlite::Connection;
use tokio::sync::{mpsc, oneshot, watch};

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

// ---- cola ----

#[test]
fn enqueue_rejects_empty_and_blank_without_queueing() {
    let (tx, mut rx) = mpsc::channel::<Request>(QUEUE_CAP);
    assert_eq!(enqueue(&tx, "", false).unwrap_err(), EnqueueError::Empty);
    assert_eq!(
        enqueue(&tx, "   \n\t", true).unwrap_err(),
        EnqueueError::Empty
    );
    assert!(rx.try_recv().is_err(), "no debía encolar nada");
}

#[test]
fn enqueue_rejects_text_over_32_kib_in_bytes_without_queueing() {
    assert_eq!(MAX_TEXT_BYTES, 32 * 1024);
    let (tx, mut rx) = mpsc::channel::<Request>(QUEUE_CAP);
    let _at_limit = enqueue(&tx, &"a".repeat(MAX_TEXT_BYTES), false).expect("en el límite cabe");
    assert_eq!(
        enqueue(&tx, &"a".repeat(MAX_TEXT_BYTES + 1), false).unwrap_err(),
        EnqueueError::TooLong
    );
    // Se cuenta en bytes: 16 385 «ñ» son 32 770 bytes.
    assert_eq!(
        enqueue(&tx, &"ñ".repeat(MAX_TEXT_BYTES / 2 + 1), false).unwrap_err(),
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
        keep.push(enqueue(&tx, &format!("m{i}"), false).expect("cabe"));
    }
    assert_eq!(enqueue(&tx, "m5", false).unwrap_err(), EnqueueError::Busy);
    let first = rx.try_recv().expect("hay una petición");
    assert_eq!(first.text, "m0");
    assert!(!first.new_session);
    enqueue(&tx, "m5", true).expect("con plaza libre vuelve a aceptar");
}

#[test]
fn enqueue_reports_closed_when_worker_is_gone() {
    let (tx, rx) = mpsc::channel::<Request>(QUEUE_CAP);
    drop(rx);
    assert_eq!(
        enqueue(&tx, "hola", false).unwrap_err(),
        EnqueueError::Closed
    );
}

// ---- trabajador ----

async fn answer(rx: oneshot::Receiver<Reply>) -> Reply {
    rx.await.expect("el trabajador debe responder")
}

#[tokio::test(start_paused = true)]
async fn worker_serves_in_order_and_each_gets_its_reply() {
    let e = env(vec![text_reply("uno"), text_reply("dos")], None);
    let (tx, rx) = mpsc::channel(QUEUE_CAP);
    let (state, _watch) = watch::channel(State::Idle);
    let r1 = enqueue(&tx, "primero", true).expect("1");
    let r2 = enqueue(&tx, "segundo", false).expect("2");
    drop(tx);
    let worker = run_worker(rx, &e.db, &e.router, Conversation::new(), state);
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
    let (state, mut watcher) = watch::channel(State::Idle);
    let reply = enqueue(&tx, "hola", true).expect("encola");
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
    let worker = run_worker(rx, &e.db, &e.router, Conversation::new(), state);
    let (_, seen, r) = tokio::join!(worker, observer, answer(reply));
    r.expect("respuesta");
    assert_eq!(seen, vec![State::Idle, State::Thinking, State::Idle]);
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
    let (state, watcher) = watch::channel(State::Idle);
    let r1 = enqueue(&tx, "uno", true).expect("1");
    let r2 = enqueue(&tx, "dos", false).expect("2");
    drop(tx);
    let worker = run_worker(rx, &e.db, &e.router, Conversation::new(), state);
    let (_, a, b) = tokio::join!(worker, answer(r1), answer(r2));
    assert!(matches!(a, Err(TurnError::Router(_))), "{a:?}");
    // Un `Ok` tras el fallo prueba que el bucle siguió atendiendo.
    assert_eq!(b.expect("la segunda debe responder").1, "dos");
    assert_eq!(*watcher.borrow(), State::Idle);
}

#[tokio::test(start_paused = true)]
async fn worker_rejects_a_blank_request_built_without_enqueue() {
    let e = env(vec![text_reply("no debía llamarse")], None);
    let (tx, rx) = mpsc::channel(QUEUE_CAP);
    let (state, _watch) = watch::channel(State::Idle);
    let (reply, r) = oneshot::channel();
    tx.try_send(Request {
        text: "  \n".into(),
        new_session: true,
        reply,
    })
    .expect("cabe");
    drop(tx);
    let worker = run_worker(rx, &e.db, &e.router, Conversation::new(), state);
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
    let (state, watcher) = watch::channel(State::Idle);
    let _reply = enqueue(&tx, "hola", true).expect("encola");
    // Soltar el futuro a mitad del turno es lo mismo que abortar su tarea.
    let worker = run_worker(rx, &e.db, &e.router, Conversation::new(), state);
    let cut = tokio::time::timeout(Duration::from_millis(50), worker).await;
    assert!(cut.is_err(), "el turno debía seguir en curso");
    assert_eq!(
        e.calls.load(Ordering::SeqCst),
        1,
        "el turno debía haber empezado"
    );
    assert_eq!(*watcher.borrow(), State::Idle);
}

#[tokio::test(start_paused = true)]
async fn worker_ends_cleanly_when_channel_closes() {
    let e = env(vec![], None);
    let (tx, rx) = mpsc::channel::<Request>(QUEUE_CAP);
    let (state, watcher) = watch::channel(State::Idle);
    drop(tx);
    tokio::time::timeout(
        Duration::from_secs(1),
        run_worker(rx, &e.db, &e.router, Conversation::new(), state),
    )
    .await
    .expect("debía terminar sin peticiones");
    assert_eq!(*watcher.borrow(), State::Idle);
}

#[tokio::test(start_paused = true)]
async fn worker_uses_db_local_now_for_prompt_and_turns() {
    let e = env(vec![text_reply("ok")], None);
    let (tx, rx) = mpsc::channel(QUEUE_CAP);
    let (state, _watch) = watch::channel(State::Idle);
    let reply = enqueue(&tx, "hola", true).expect("encola");
    drop(tx);
    let before = e.db.local_now().expect("hora antes");
    let worker = run_worker(rx, &e.db, &e.router, Conversation::new(), state);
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
    assert_eq!(prompt, SYSTEM_TEXT.replace("{fecha_hora}", &stamps[0]));
}
