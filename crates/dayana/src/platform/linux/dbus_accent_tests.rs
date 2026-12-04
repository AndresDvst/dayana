//! W-P5 (RF-06.9, ADR-74): la propiedad `Accent` por D-Bus. zbus de verdad sobre
//! `UnixStream::pair()` (`crate::test_pipe`), sin bus.
//!
//! CONTRATO que fijan estas pruebas:
//! - `Service::with_accent(self, Accent) -> Service`, como `with_island_position`.
//! - Propiedad `Accent` (`s`) = `Accent::as_config_str()` (`system` o `#RRGGBB`), de solo lectura; sin
//!   llamar al constructor, `Accent::default().as_config_str()` (`#A78BFA` fuera de Windows).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use dayana_common::accent::{Accent, Rgb};
use dayana_common::dbus_api::{DayanaProxy, INTERFACE, OBJECT_PATH};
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
            &(INTERFACE, "Accent"),
        )
        .await
        .expect("Get Accent");
    let value: OwnedVariant = reply.body().deserialize().expect("variante");
    let got = String::try_from(value).expect("s");
    let proxy = DayanaProxy::builder(&client)
        .path(OBJECT_PATH)
        .cache_properties(zbus::proxy::CacheProperties::No)
        .build()
        .await
        .expect("proxy");
    assert_eq!(proxy.accent().await.expect("proxy"), got);
    let set = client
        .call_method(
            None::<&str>,
            OBJECT_PATH,
            Some("org.freedesktop.DBus.Properties"),
            "Set",
            &(INTERFACE, "Accent", zbus::Variant::from("system")),
        )
        .await;
    assert!(set.is_err(), "Accent es de solo lectura");
    got
}

#[tokio::test]
async fn without_the_constructor_the_accent_is_the_default_one() {
    // Literal y no `Accent::default()`: así un cambio del valor por defecto no pasa sin avisar.
    let want = if cfg!(windows) { "system" } else { "#A78BFA" };
    assert_eq!(published(service()).await, want);
}

#[tokio::test]
async fn the_accent_travels_as_system_or_an_uppercase_hex() {
    // Literales y no `as_config_str()`: es la función que produce los textos.
    assert_eq!(
        published(service().with_accent(Accent::System)).await,
        "system"
    );
    let blue = Accent::Color(Rgb {
        r: 0x35,
        g: 0x84,
        b: 0xE4,
    });
    assert_eq!(published(service().with_accent(blue)).await, "#3584E4");
    let dark = Accent::Color(Rgb { r: 0, g: 1, b: 2 });
    assert_eq!(published(service().with_accent(dark)).await, "#000102");
}
