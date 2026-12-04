//! W-P8 (RF-06.12, ADR-76): la propiedad `IslandPosition` por D-Bus. zbus de verdad sobre
//! `UnixStream::pair()` (`crate::test_pipe`), sin bus.
//!
//! CONTRATO que fijan estas pruebas:
//! - `Service::with_island_position(self, IslandPosition) -> Service`, como `with_meet`.
//! - Propiedad `IslandPosition` (`s`) = `IslandPosition::as_str()`; sin llamar al constructor, `"top"`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use dayana_common::dbus_api::{DayanaProxy, INTERFACE, OBJECT_PATH};
use dayana_common::island::IslandPosition;
use dayana_common::paths::Paths;
use tokio::net::UnixStream;
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;
use zbus::OwnedVariant;

use super::{CloseSlot, Service, ServiceInit};
use crate::alerts::AlertStore;
use crate::daemon::{QUEUE_CAP, TurnSlot, TurnState, VoiceLink};
use crate::policy::approval::Approvals;
use crate::policy::caller::{CallerClass, DaemonContext, SudoSlot};
use crate::providers::Router;
use crate::test_pipe::{GUID, Pipe};

fn service() -> Service {
    let (tx, _rx) = mpsc::channel(QUEUE_CAP);
    let approvals = Approvals::new();
    let mut service = Service::new(ServiceInit {
        tx,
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
        alerts: AlertStore::new(),
    });
    service.test_caller = Some(CallerClass::Window);
    service
}

/// Lo que publica el servidor, leído por `Properties.Get` y por el proxy del cliente (que deben
/// coincidir: así el nombre del servidor es el que pide `DayanaProxy`). También comprueba que
/// `Properties.Set` falla: la propiedad es de solo lectura.
async fn published(service: Service) -> String {
    let (a, b) = UnixStream::pair().expect("par de sockets");
    let server = zbus::connection::Builder::authenticated_socket(Pipe(a), GUID)
        .serve_at(OBJECT_PATH, service)
        .build();
    let client = zbus::connection::Builder::authenticated_socket(Pipe(b), GUID).build();
    let (_server, client) = tokio::try_join!(server, client).expect("conexiones");
    let reply = client
        .call_method(
            None::<&str>,
            OBJECT_PATH,
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &(INTERFACE, "IslandPosition"),
        )
        .await
        .expect("Get IslandPosition");
    let value: OwnedVariant = reply.body().deserialize().expect("variante");
    let got = String::try_from(value).expect("s");
    let proxy = DayanaProxy::builder(&client)
        .path(OBJECT_PATH)
        .cache_properties(zbus::proxy::CacheProperties::No)
        .build()
        .await
        .expect("proxy");
    assert_eq!(proxy.island_position().await.expect("proxy"), got);
    let set = client
        .call_method(
            None::<&str>,
            OBJECT_PATH,
            Some("org.freedesktop.DBus.Properties"),
            "Set",
            &(INTERFACE, "IslandPosition", zbus::Variant::from("left")),
        )
        .await;
    assert!(set.is_err(), "IslandPosition es de solo lectura");
    got
}

#[tokio::test]
async fn without_the_constructor_the_position_is_top() {
    assert_eq!(published(service()).await, "top");
}

#[tokio::test]
async fn each_position_travels_with_its_exact_name() {
    // Literales y no `as_str()`: es la función que produce los nombres.
    let names = ["top", "right", "bottom", "left"];
    assert_eq!(IslandPosition::ALL.len(), names.len());
    for (position, name) in IslandPosition::ALL.into_iter().zip(names) {
        assert_eq!(
            published(service().with_island_position(position)).await,
            name
        );
    }
}
