//! MB-16 (RF-06.8, ADR-46, D-38): la señal `Mood(s)` por D-Bus. zbus de verdad sobre
//! `UnixStream::pair()` (`crate::test_pipe`), sin bus. Se declara desde `dbus.rs`
//! (`#[cfg(test)] #[path] mod mood_tests`).
//!
//! CONTRATO que fijan estas pruebas:
//! - `dayana_common::dbus_api::WireMood` (`Happy`, `Celebrate`, `Wink`; `ALL` y `as_str`): los
//!   nombres del cable, iguales a las claves de `MOODS` en `model.js`.
//! - Señal `Mood(s)` de `Service` (`#[zbus(signal)]`, sin propiedad: ADR-46). Va a todos.
//! - `dbus::publish_mood(iface: InterfaceRef<Service>, rx: mpsc::Receiver<WireMood>)`: UNA señal
//!   `Mood` por suceso, en orden, también si se repite. El tipo cerrado no deja mandar otro nombre.
//! - `agent::turn::mood::mood_for(&[(Outcome, Approval)]) -> Option<WireMood>` (ver
//!   `agent/turn/tests.rs`) y `Conversation::last_mood() -> Option<WireMood>` (ver
//!   `tests/turn.rs`). El trabajador manda con `try_send` la emoción de cada turno correcto
//!   (`tests/daemon.rs`).

use std::future::poll_fn;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use dayana_common::dbus_api::{INTERFACE, OBJECT_PATH, WireMood};
use dayana_common::paths::Paths;
use tokio::net::UnixStream;
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;
use zbus::export::futures_core::Stream;
use zbus::message::Type;
use zbus::{Message, MessageStream};

use super::{CloseSlot, Service, ServiceInit, publish_mood};
use crate::daemon::{QUEUE_CAP, TurnSlot, TurnState, VoiceLink};
use crate::policy::approval::Approvals;
use crate::policy::caller::{CallerClass, DaemonContext, SudoSlot};
use crate::providers::Router;
use crate::test_pipe::{GUID, Pipe};

const WAIT: Duration = Duration::from_secs(5);

fn service() -> Service {
    let approvals = Approvals::new();
    let mut service = Service::new(ServiceInit {
        tx: mpsc::channel(QUEUE_CAP).0,
        ctx: DaemonContext {
            pid: 1,
            exe: PathBuf::from("/nonexistent/dayana"),
            sudo: SudoSlot::new(Arc::clone(&approvals)),
        },
        state: watch::channel(TurnState::Idle).1,
        router: Arc::new(Router::new(Vec::new())),
        approvals,
        slot: Arc::new(TurnSlot::default()),
        shutdown: CancellationToken::new(),
        voice: VoiceLink::new(),
        close: CloseSlot::new(),
        paths: Paths::resolve(Path::new("/nonexistent"), None, None),
        reload: mpsc::channel(1).0,
        alerts: crate::alerts::AlertStore::new(),
    });
    service.test_caller = Some(CallerClass::Island);
    service
}

async fn next(stream: &mut MessageStream) -> Message {
    let item = poll_fn(|cx| Pin::new(&mut *stream).poll_next(cx));
    tokio::time::timeout(WAIT, item)
        .await
        .expect("el mensaje no llegó")
        .expect("el flujo terminó")
        .expect("mensaje ilegible")
}

/// El nombre de la siguiente señal `Mood` de la interfaz.
async fn next_mood(stream: &mut MessageStream) -> String {
    loop {
        let msg = next(stream).await;
        let header = msg.header();
        let is_mood = msg.message_type() == Type::Signal
            && header.member().map(|m| m.as_str()) == Some("Mood")
            && header.interface().map(|i| i.as_str()) == Some(INTERFACE);
        if is_mood {
            let (name,): (String,) = msg.body().deserialize().expect("cuerpo (s)");
            return name;
        }
    }
}

#[tokio::test]
async fn publish_mood_emits_one_signal_per_event_in_order_even_when_repeated() {
    let (tx, rx) = mpsc::channel(crate::daemon::MOOD_CAP);
    let (a, b) = UnixStream::pair().expect("par de sockets");
    let server = zbus::connection::Builder::authenticated_socket(Pipe(a), GUID)
        .serve_at(OBJECT_PATH, service())
        .build();
    let client = zbus::connection::Builder::authenticated_socket(Pipe(b), GUID).build();
    let (server, client) = tokio::try_join!(server, client).expect("conexiones");
    let iface = server
        .object_server()
        .interface::<_, Service>(OBJECT_PATH)
        .await
        .expect("interfaz");
    let mut stream = MessageStream::from(&client);

    // Todas las del cable y, al final, dos `happy` seguidos: dos señales, no una.
    let sent: Vec<WireMood> = WireMood::ALL
        .into_iter()
        .chain([WireMood::Happy, WireMood::Happy])
        .collect();
    for mood in &sent {
        tx.try_send(*mood).expect("cabe");
    }
    let seen = async {
        let mut got = Vec::new();
        for _ in &sent {
            got.push(next_mood(&mut stream).await);
        }
        got
    };
    let got = tokio::select! {
        got = seen => got,
        () = publish_mood(iface, rx) => panic!("el publicador terminó"),
    };
    let want: Vec<&str> = sent.iter().map(|m| m.as_str()).collect();
    assert_eq!(got, want);
}
