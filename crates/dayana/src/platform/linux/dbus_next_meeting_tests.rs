//! MB-17d (RF-06.1, ADR-47 §4, D-61): la propiedad `NextMeeting` por D-Bus. zbus de verdad sobre
//! `UnixStream::pair()` (`crate::test_pipe`), sin bus, como `dbus_f5_tests.rs`. Se declara desde
//! `dbus.rs` (`#[cfg(test)] #[path] mod next_meeting_tests`; `dbus_mpc_tests.rs` es de MB-10b). Lo
//! puro está en `tests/next_meeting.rs` y el monitor, en `calendar_tests.rs`.
//!
//! CONTRATO que fijan estas pruebas (para `gan-generator`):
//! - `Service::with_next_meeting(self, rx: watch::Receiver<alerts::NextMeeting>) -> Service` (no
//!   cambia `ServiceInit`, como `with_meet`).
//! - Propiedad `NextMeeting`, `(ssx)` = `alerts::next_meeting_wire(&*rx.borrow())`. Sin enlace
//!   (`with_next_meeting` sin llamar): `("unknown", "", 0)`, para que la ventana no pinte nada falso.
//!   Se lee con `Get` de cualquier clase de emisor, como `Alerts` (no hay método que la proteja).
//! - G2 (A2): `NextMeeting` vive en `dayana_common::dbus_api` y el cable sale de `to_wire()`.
//! - `dbus::publish_next_meeting(iface: InterfaceRef<Service>, rx: watch::Receiver<NextMeeting>)`,
//!   como `publish_alerts`: cada cambio de `rx` emite `PropertiesChanged` de `NextMeeting` (y solo de
//!   ella) con el valor nuevo. No termina mientras `rx` viva.
//! - `dayana-common::dbus_api::DayanaProxy`: `#[zbus(property)] fn next_meeting(&self) ->
//!   zbus::Result<(String, String, i64)>;`.

use std::future::poll_fn;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use dayana_common::dbus_api::{INTERFACE, OBJECT_PATH};
use dayana_common::paths::Paths;
use tokio::net::UnixStream;
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;
use zbus::export::futures_core::Stream;
use zbus::message::Type;
use zbus::{Message, MessageStream, OwnedVariant};

use super::{CloseSlot, Service, ServiceInit, publish_next_meeting};
use crate::alerts::{AlertStore, Meeting, NextMeeting};
use crate::daemon::{QUEUE_CAP, TurnSlot, TurnState, VoiceLink};
use crate::policy::approval::Approvals;
use crate::policy::caller::{CallerClass, DaemonContext, SudoSlot};
use crate::providers::Router;
use crate::test_pipe::{GUID, Pipe};

const WAIT: Duration = Duration::from_secs(5);
type Wire = (String, String, i64);

fn service(caller: CallerClass) -> Service {
    let (tx, _rx) = mpsc::channel(QUEUE_CAP);
    let (_state, state_rx) = watch::channel(TurnState::Idle);
    let approvals = Approvals::new();
    let ctx = DaemonContext {
        pid: 1,
        exe: PathBuf::from("/nonexistent/dayana"),
        sudo: SudoSlot::new(Arc::clone(&approvals)),
    };
    let mut service = Service::new(ServiceInit {
        tx,
        ctx,
        state: state_rx,
        router: Arc::new(Router::new(Vec::new())),
        approvals,
        slot: Arc::new(TurnSlot::default()),
        shutdown: CancellationToken::new(),
        voice: VoiceLink::new(),
        close: CloseSlot::new(),
        paths: Paths::resolve(Path::new("/nonexistent"), None, None),
        reload: mpsc::channel(1).0,
        alerts: AlertStore::new(),
    });
    service.test_caller = Some(caller);
    service
}

async fn connect(service: Service) -> (zbus::Connection, zbus::Connection) {
    let (a, b) = UnixStream::pair().expect("par de sockets");
    let server = zbus::connection::Builder::authenticated_socket(Pipe(a), GUID)
        .serve_at(OBJECT_PATH, service)
        .build();
    let client = zbus::connection::Builder::authenticated_socket(Pipe(b), GUID).build();
    tokio::try_join!(server, client).expect("conexiones")
}

/// Las propiedades (con su valor) del siguiente `PropertiesChanged` de la interfaz.
async fn changed_props(
    stream: &mut MessageStream,
) -> std::collections::HashMap<String, OwnedVariant> {
    loop {
        let item = poll_fn(|cx| Pin::new(&mut *stream).poll_next(cx));
        let msg: Message = tokio::time::timeout(WAIT, item)
            .await
            .expect("el mensaje no llegó")
            .expect("el flujo terminó")
            .expect("mensaje ilegible");
        let member = msg.header().member().map(|m| m.to_string());
        if msg.message_type() != Type::Signal || member.as_deref() != Some("PropertiesChanged") {
            continue;
        }
        let (iface, props, _): (
            String,
            std::collections::HashMap<String, OwnedVariant>,
            Vec<String>,
        ) = msg.body().deserialize().expect("cuerpo");
        assert_eq!(iface, INTERFACE);
        return props;
    }
}

async fn get_next_meeting(client: &zbus::Connection) -> Wire {
    let reply = client
        .call_method(
            None::<&str>,
            OBJECT_PATH,
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &(INTERFACE, "NextMeeting"),
        )
        .await
        .expect("Get NextMeeting");
    let value: OwnedVariant = reply.body().deserialize().expect("variante");
    Wire::try_from(value).expect("(ssx)")
}

fn wire(state: &str, title: &str, start: i64) -> Wire {
    (state.to_owned(), title.to_owned(), start)
}

#[tokio::test]
async fn without_a_link_the_property_is_unknown() {
    let (_server, client) = connect(service(CallerClass::Window)).await;
    assert_eq!(get_next_meeting(&client).await, wire("unknown", "", 0));
}

#[tokio::test]
async fn the_property_carries_each_state_in_the_ssx_form() {
    let cases = [
        (NextMeeting::Off, wire("off", "", 0)),
        (NextMeeting::Disconnected, wire("disconnected", "", 0)),
        (NextMeeting::Unknown, wire("unknown", "", 0)),
        (NextMeeting::NoneToday, wire("none", "", 0)),
        (
            NextMeeting::At(Meeting::new(1_794_762_000, "Standup <b>")),
            wire("event", "Standup <b>", 1_794_762_000),
        ),
    ];
    for (value, expected) in cases {
        let (_tx, rx) = watch::channel(value);
        let (_server, client) = connect(service(CallerClass::Window).with_next_meeting(rx)).await;
        assert_eq!(get_next_meeting(&client).await, expected);
    }
}

#[tokio::test]
async fn any_caller_class_can_read_it_like_alerts() {
    for caller in [CallerClass::Island, CallerClass::Terminal] {
        let (_tx, rx) = watch::channel(NextMeeting::NoneToday);
        let (_server, client) = connect(service(caller).with_next_meeting(rx)).await;
        assert_eq!(get_next_meeting(&client).await, wire("none", "", 0));
    }
}

#[tokio::test]
async fn a_change_is_published_with_the_new_value_and_only_that_property() {
    let (tx, rx) = watch::channel(NextMeeting::NoneToday);
    let (server, client) =
        connect(service(CallerClass::Window).with_next_meeting(rx.clone())).await;
    let iface = server
        .object_server()
        .interface::<_, Service>(OBJECT_PATH)
        .await
        .expect("interfaz");
    let mut stream = MessageStream::from(&client);
    let seen = async {
        tx.send_replace(NextMeeting::At(Meeting::new(1_794_762_000, "Standup")));
        let mut props = changed_props(&mut stream).await;
        assert_eq!(props.len(), 1, "solo NextMeeting");
        let value = props.remove("NextMeeting").expect("NextMeeting");
        Wire::try_from(value).expect("(ssx)")
    };
    let got = tokio::select! {
        () = publish_next_meeting(iface, rx) => panic!("el publicador terminó"),
        got = seen => got,
    };
    assert_eq!(got, wire("event", "Standup", 1_794_762_000));
}

/// PT 2.4: sin emisores, el publicador termina. Es lo que obliga a `serve` a guardar `next_tx` vivo
/// (si no, su rama del `select!` acabaría y con ella el demonio).
#[tokio::test]
async fn the_publisher_ends_when_the_last_sender_is_dropped() {
    let (tx, rx) = watch::channel(NextMeeting::Unknown);
    let (server, _client) =
        connect(service(CallerClass::Window).with_next_meeting(rx.clone())).await;
    let iface = server
        .object_server()
        .interface::<_, Service>(OBJECT_PATH)
        .await
        .expect("interfaz");
    drop(tx);
    tokio::time::timeout(WAIT, publish_next_meeting(iface, rx))
        .await
        .expect("el publicador debía terminar sin emisores");
}
