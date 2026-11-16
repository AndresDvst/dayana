//! MB-16 (RF-06.8, ADR-46, D-38): la señal `Mood(s)` por D-Bus. zbus de verdad sobre
//! `UnixStream::pair()` (`crate::test_pipe`), sin bus. Se declara desde `dbus.rs`
//! (`#[cfg(test)] #[path] mod mood_tests`).
//!
//! CONTRATO que fijan estas pruebas (para `gan-generator`):
//! - `dayana_common::dbus_api::{MOOD_HAPPY, MOOD_CELEBRATE, MOOD_WINK}`: `&str` con los nombres del
//!   cable, iguales a las claves de `MOODS` en `model.js` (`happy`, `celebrate`, `wink`).
//! - Señal `Mood(s)` de `Service` (`#[zbus(signal)]`, sin propiedad: ADR-46). Va a todos.
//! - `dbus::publish_mood(iface: InterfaceRef<Service>, rx: watch::Receiver<String>)`: cada cambio de
//!   `rx` emite UNA señal `Mood` con ese nombre, salvo `""` ("sin emoción") y cualquier nombre que no
//!   esté en `MOOD_*`, que se descartan (con `tracing::warn!` el desconocido). No termina mientras
//!   `rx` viva. `watch::Sender<String>` y no `Option<&str>` para que el filtro sea comprobable.
//! - `agent::turn::mood::mood_for(&[(Outcome, Approval)]) -> Option<&'static str>` (ver
//!   `agent/turn/tests.rs`) y `Conversation::last_mood() -> Option<&'static str>` (ver
//!   `tests/turn.rs`). El hilo que ejecuta el turno envía `last_mood()` a ese `watch` al acabar.

use std::future::poll_fn;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use dayana_common::dbus_api::{INTERFACE, MOOD_CELEBRATE, MOOD_HAPPY, MOOD_WINK, OBJECT_PATH};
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
async fn publish_mood_emits_each_known_name_once_and_drops_the_rest() {
    let (tx, rx) = watch::channel(String::new());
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

    let seen = async {
        let mut got = Vec::new();
        // Cada envío espera a su señal, así `watch` (que junta valores) no se come ninguno.
        for name in [MOOD_HAPPY, MOOD_CELEBRATE, MOOD_WINK] {
            tx.send_replace(name.to_owned());
            got.push(next_mood(&mut stream).await);
        }
        // Lo que no se emite: "sin emoción", un nombre desconocido y uno con otra grafía. Si se
        // emitiera alguno, saldría antes que `happy` y el assert final lo vería.
        for junk in ["", "sad", "Happy", "happy ", "\u{0}"] {
            tx.send_replace(junk.to_owned());
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        tx.send_replace(MOOD_HAPPY.to_owned());
        got.push(next_mood(&mut stream).await);
        got
    };
    let got = tokio::select! {
        got = seen => got,
        () = publish_mood(iface, rx) => panic!("el publicador terminó"),
    };
    assert_eq!(
        got,
        [MOOD_HAPPY, MOOD_CELEBRATE, MOOD_WINK, MOOD_HAPPY],
        "una señal por nombre válido y ninguna por el resto"
    );
}
