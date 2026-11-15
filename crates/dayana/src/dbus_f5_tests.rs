//! F5-U01 (RF-08.11, ADR-32, ADR-36): el cableado D-Bus de los avisos. zbus de verdad sobre
//! `UnixStream::pair()` (`crate::test_pipe`), sin bus; la clase del emisor la fija `test_caller`.
//! Se declara desde `dbus.rs` (`#[cfg(test)] #[path] mod`). Lo puro está en `tests/alerts.rs`, que
//! fija el contrato de `AlertStore`, `clip`, `provider_alerts`, `load_degraded` y `run_branch`.
//!
//! CONTRATO que fijan estas pruebas (para `gan-generator`):
//! - `Method::DismissAlert` (en `policy::caller`): `Island` y `Window` sí; `Terminal` y `SudoWindow`
//!   no. `allowed` y la tabla `expected` de `caller.rs` ya lo dicen, sin `_ =>`.
//! - `ServiceInit` gana `alerts: Arc<AlertStore>`, y `Service` lo guarda. Los cinco constructores
//!   (`main.rs` y las pruebas) ya lo pasan, salvo `main.rs`.
//! - Propiedad `Alerts`, `a(tss)`: `(id, nivel, texto)` del más viejo al más nuevo, de
//!   `AlertStore::snapshot()`; el nivel pasa a texto aquí (G2 M3). Vacía al arrancar.
//! - Método `DismissAlert(t id) -> b`: `check_caller(Method::DismissAlert)` lo primero. `true` si el
//!   aviso existía y se quitó; `false` si no. Un emisor sin permiso recibe `AccessDenied` y el aviso
//!   sigue donde estaba.
//! - `dbus::publish_alerts(iface: InterfaceRef<Service>, rx: watch::Receiver<Vec<alerts::Alert>>)`:
//!   como `publish_transcript`. Cada cambio de `rx` emite `PropertiesChanged` de `Alerts` (y solo
//!   de `Alerts`), con el valor nuevo. No termina mientras `rx` viva.
//! - `dbus::publish_changes(iface, state, voice)` NO cambia de firma. Al arrancar guarda el
//!   `router.status()` de `Service` y, cada vez que el turno vuelve a `idle`, compara el guardado con
//!   el actual con `alerts::provider_alerts`, empuja cada texto como `Level::Warn` en
//!   `Service.alerts` y guarda el actual. `DisableReason::ModelNotFound` no avisa. Mientras el turno
//!   no está en `idle`, ningún evento compara ni avisa (G2 M6 c).
//! - `SendText` con el enrutador vacío (arranque degradado): el error es el texto que ya da el
//!   enrutador, «ningún proveedor disponible; revisa las claves y la configuración». No cambia.

use std::future::poll_fn;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use dayana_common::config::{ProviderConfig, ProviderKind};
use dayana_common::db::Db;
use dayana_common::dbus_api::{INTERFACE, OBJECT_PATH};
use dayana_common::paths::Paths;
use tokio::net::UnixStream;
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;
use zbus::export::futures_core::Stream;
use zbus::fdo;
use zbus::message::Type;
use zbus::{Message, MessageStream, OwnedVariant};

use super::{CloseSlot, Service, ServiceInit, publish_alerts, publish_changes};
use crate::agent::session::Session;
use crate::agent::{Channel, Conversation, ToolCtx};
use crate::alerts::{Alert, AlertStore, Level};
use crate::daemon::{QUEUE_CAP, Request, TurnSlot, TurnState, VoiceLink, VoiceState, run_worker};
use crate::exec::{Executor, RealRunner};
use crate::policy::approval::{ApprovalId, Approvals};
use crate::policy::caller::{CallerClass, DaemonContext, SudoSlot};
use crate::providers::{AssistantTurn, Provider, ProviderError, Router};
use crate::test_pipe::{GUID, Pipe};

const WAIT: Duration = Duration::from_secs(5);
type Row = (u64, String, String);

/// Lo que el servicio comparte con la prueba.
struct Rig {
    service: Service,
    rx: mpsc::Receiver<Request>,
    state: watch::Sender<TurnState>,
    alerts: Arc<AlertStore>,
}

fn rig(caller: CallerClass, router: Arc<Router>) -> Rig {
    let (tx, rx) = mpsc::channel(QUEUE_CAP);
    let (state, state_rx) = watch::channel(TurnState::Idle);
    let approvals = Approvals::new();
    let ctx = DaemonContext {
        pid: 1,
        exe: PathBuf::from("/nonexistent/dayana"),
        sudo: SudoSlot::new(Arc::clone(&approvals)),
    };
    let alerts = AlertStore::new();
    let mut service = Service::new(ServiceInit {
        tx,
        ctx,
        state: state_rx,
        router,
        approvals,
        slot: Arc::new(TurnSlot::default()),
        shutdown: CancellationToken::new(),
        voice: VoiceLink::new(),
        close: CloseSlot::new(),
        paths: Paths::resolve(Path::new("/nonexistent"), None, None),
        reload: mpsc::channel(1).0,
        alerts: Arc::clone(&alerts),
    });
    service.test_caller = Some(caller);
    Rig {
        service,
        rx,
        state,
        alerts,
    }
}

fn empty_router() -> Arc<Router> {
    Arc::new(Router::new(Vec::new()))
}

async fn connect(service: Service) -> (zbus::Connection, zbus::Connection) {
    let (a, b) = UnixStream::pair().expect("par de sockets");
    let server = zbus::connection::Builder::authenticated_socket(Pipe(a), GUID)
        .serve_at(OBJECT_PATH, service)
        .build();
    let client = zbus::connection::Builder::authenticated_socket(Pipe(b), GUID).build();
    tokio::try_join!(server, client).expect("conexiones")
}

async fn next(stream: &mut MessageStream) -> Message {
    let item = poll_fn(|cx| Pin::new(&mut *stream).poll_next(cx));
    tokio::time::timeout(WAIT, item)
        .await
        .expect("el mensaje no llegó")
        .expect("el flujo terminó")
        .expect("mensaje ilegible")
}

/// Nombres de las propiedades del siguiente `PropertiesChanged` de la interfaz.
async fn changed(stream: &mut MessageStream) -> Vec<String> {
    let mut names: Vec<String> = changed_props(stream).await.into_keys().collect();
    names.sort();
    names
}

/// Las propiedades (con su valor) del siguiente `PropertiesChanged` de la interfaz.
async fn changed_props(
    stream: &mut MessageStream,
) -> std::collections::HashMap<String, OwnedVariant> {
    loop {
        let msg = next(stream).await;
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

async fn get_alerts(client: &zbus::Connection) -> Vec<Row> {
    let reply = client
        .call_method(
            None::<&str>,
            OBJECT_PATH,
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &(INTERFACE, "Alerts"),
        )
        .await
        .expect("Get");
    let value: OwnedVariant = reply.body().deserialize().expect("variante");
    Vec::<Row>::try_from(value).expect("a(tss)")
}

async fn dismiss(client: &zbus::Connection, id: u64) -> zbus::Result<bool> {
    let args = (id,);
    let call = client.call_method(
        None::<&str>,
        OBJECT_PATH,
        Some(INTERFACE),
        "DismissAlert",
        &args,
    );
    let reply = tokio::time::timeout(WAIT, call)
        .await
        .expect("DismissAlert no respondió a tiempo")?;
    Ok(reply.body().deserialize().expect("bool"))
}

fn denied(e: &zbus::Error) -> bool {
    matches!(e, zbus::Error::FDO(f) if matches!(**f, fdo::Error::AccessDenied(_)))
}

fn texts(rows: &[Row]) -> Vec<&str> {
    rows.iter().map(|(_, _, t)| t.as_str()).collect()
}

fn store_texts(store: &AlertStore) -> Vec<String> {
    store.snapshot().into_iter().map(|(_, _, t)| t).collect()
}

// ---- la propiedad Alerts ----

#[tokio::test]
async fn alerts_is_empty_at_start_and_lists_three_oldest_first() {
    let r = rig(CallerClass::Window, empty_router());
    let alerts = Arc::clone(&r.alerts);
    let (_server, client) = connect(r.service).await;
    assert!(get_alerts(&client).await.is_empty());

    alerts.push(Level::Info, "uno");
    alerts.push(Level::Warn, "dos");
    alerts.push(Level::Info, "tres");
    let got = get_alerts(&client).await;
    assert_eq!(texts(&got), ["uno", "dos", "tres"]);
    assert_eq!(
        got.iter().map(|(_, l, _)| l.as_str()).collect::<Vec<_>>(),
        ["info", "warn", "info"]
    );
    assert!(got.windows(2).all(|w| w[0].0 < w[1].0), "ids crecientes");
    assert!(got.iter().all(|(id, _, _)| *id != 0));
}

#[tokio::test]
async fn alerts_changes_are_published_on_push_and_on_dismiss() {
    let r = rig(CallerClass::Window, empty_router());
    let alerts = Arc::clone(&r.alerts);
    let (server, client) = connect(r.service).await;
    let iface = server
        .object_server()
        .interface::<_, Service>(OBJECT_PATH)
        .await
        .expect("interfaz");
    let mut stream = MessageStream::from(&client);
    let seen = async {
        alerts.push(Level::Warn, "a");
        let pushed = changed(&mut stream).await;
        let id = alerts.watch().borrow()[0].0;
        assert!(alerts.dismiss(id));
        let dismissed = changed(&mut stream).await;
        (pushed, dismissed)
    };
    let (pushed, dismissed) = tokio::select! {
        () = publish_alerts(iface, alerts.watch()) => panic!("el publicador terminó"),
        seen = seen => seen,
    };
    assert_eq!(pushed, ["Alerts"]);
    assert_eq!(dismissed, ["Alerts"]);
}

#[tokio::test]
async fn alerts_changed_carries_the_new_value() {
    // G2 M6 (b): la isla no tiene que volver a pedir la propiedad.
    let r = rig(CallerClass::Window, empty_router());
    let alerts = Arc::clone(&r.alerts);
    let (server, client) = connect(r.service).await;
    let iface = server
        .object_server()
        .interface::<_, Service>(OBJECT_PATH)
        .await
        .expect("interfaz");
    let mut stream = MessageStream::from(&client);
    let seen = async {
        alerts.push(Level::Warn, "uno");
        let first = changed_props(&mut stream).await;
        alerts.push(Level::Info, "dos");
        let second = changed_props(&mut stream).await;
        (first, second)
    };
    let (mut first, mut second) = tokio::select! {
        () = publish_alerts(iface, alerts.watch()) => panic!("el publicador terminó"),
        seen = seen => seen,
    };
    let value = |props: &mut std::collections::HashMap<String, OwnedVariant>| {
        Vec::<Row>::try_from(props.remove("Alerts").expect("Alerts en la señal")).expect("a(tss)")
    };
    assert_eq!(
        value(&mut first),
        [(1, "warn".to_owned(), "uno".to_owned())]
    );
    assert_eq!(
        value(&mut second),
        [
            (1, "warn".to_owned(), "uno".to_owned()),
            (2, "info".to_owned(), "dos".to_owned())
        ]
    );
}

// ---- DismissAlert ----

#[tokio::test]
async fn dismiss_from_the_island_or_the_window_removes_the_alert() {
    for caller in [CallerClass::Island, CallerClass::Window] {
        let r = rig(caller, empty_router());
        let alerts = Arc::clone(&r.alerts);
        let (_server, client) = connect(r.service).await;
        alerts.push(Level::Info, "uno");
        alerts.push(Level::Warn, "dos");
        let first = get_alerts(&client).await[0].0;
        assert!(
            dismiss(&client, first).await.expect("DismissAlert"),
            "{caller:?}"
        );
        assert_eq!(texts(&get_alerts(&client).await), ["dos"], "{caller:?}");
        // Ya no existe, y uno que nunca existió: `false`, sin error.
        assert!(
            !dismiss(&client, first).await.expect("DismissAlert"),
            "{caller:?}"
        );
        assert!(
            !dismiss(&client, 0).await.expect("DismissAlert"),
            "{caller:?}"
        );
        assert!(
            !dismiss(&client, u64::MAX).await.expect("DismissAlert"),
            "{caller:?}"
        );
        assert_eq!(texts(&get_alerts(&client).await), ["dos"], "{caller:?}");
    }
}

#[tokio::test]
async fn dismiss_from_a_terminal_or_the_sudo_window_is_access_denied_and_the_alert_stays() {
    let id = ApprovalId::new(7).expect("id");
    for caller in [CallerClass::Terminal, CallerClass::SudoWindow(id)] {
        let r = rig(caller, empty_router());
        let alerts = Arc::clone(&r.alerts);
        let (_server, client) = connect(r.service).await;
        alerts.push(Level::Warn, "sigue");
        let alert_id = alerts.watch().borrow()[0].0;
        let e = dismiss(&client, alert_id).await.expect_err("denegado");
        assert!(denied(&e), "{caller:?}: {e:?}");
        assert_eq!(
            store_texts(&alerts),
            ["sigue"],
            "{caller:?}: el aviso debía seguir"
        );
    }
}

// ---- arranque degradado: SendText con el enrutador vacío ----

#[tokio::test]
async fn send_text_with_an_empty_router_says_no_provider_is_available() {
    let r = rig(CallerClass::Window, empty_router());
    let (mut rx, state) = (r.rx, r.state);
    let (_server, client) = connect(r.service).await;

    let dir = tempfile::tempdir().expect("tempdir");
    let db = Db::open(&dir.path().join("dayana.db")).expect("abrir BD");
    let router = Router::new(Vec::new());
    let approvals = Approvals::new();
    let sudo = SudoSlot::new(Arc::clone(&approvals));
    let executor = Executor::new(RealRunner);
    let tools = ToolCtx {
        executor: &executor,
        approvals: &approvals,
        sudo: &sudo,
        daemon_exe: Path::new("/nonexistent/bin/dayana"),
        home: Path::new("/home/prueba"),
        config_dir: Path::new("/home/prueba/.config/dayana"),
        data_dir: Path::new("/home/prueba/.local/share/dayana"),
        uid: 1000,
        daemon_pid: 1,
        state: &state,
    };
    let (slot, shutdown) = (TurnSlot::default(), CancellationToken::new());
    // El trabajador real de `serve`, pero con la cola que alimenta este servicio.
    let (fwd_tx, fwd_rx) = mpsc::channel::<Request>(QUEUE_CAP);
    let forward = async {
        while let Some(req) = rx.recv().await {
            if fwd_tx.send(req).await.is_err() {
                break;
            }
        }
    };
    let worker = run_worker(
        fwd_rx,
        &db,
        &router,
        Conversation::new(),
        &tools,
        &slot,
        &shutdown,
    );
    let call = client.call_method(
        None::<&str>,
        OBJECT_PATH,
        Some(INTERFACE),
        "SendText",
        &("hola", false),
    );
    let e = tokio::select! {
        () = worker => panic!("el trabajador terminó"),
        () = forward => panic!("la cola se cerró"),
        r = tokio::time::timeout(WAIT, call) => r.expect("SendText no respondió").expect_err("sin proveedor"),
    };
    assert!(
        matches!(&e, zbus::Error::FDO(f) if matches!(&**f, fdo::Error::Failed(m)
            if m == "ningún proveedor disponible; revisa las claves y la configuración")),
        "{e:?}"
    );
}

// ---- avisos de proveedores en publish_changes ----

/// Un proveedor cuya clave siempre es inválida: la primera petición lo deja `Disabled(Auth)`.
struct BadKey;

impl Provider for BadKey {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Groq
    }
    fn model(&self) -> &str {
        "m"
    }
    fn supports_images(&self) -> bool {
        false
    }
    fn complete<'a>(
        &'a self,
        _session: &'a Session,
        _cancel: &'a CancellationToken,
    ) -> Pin<Box<dyn std::future::Future<Output = Result<AssistantTurn, ProviderError>> + Send + 'a>>
    {
        Box::pin(async { Err(ProviderError::Auth) })
    }
}

#[tokio::test]
async fn back_in_idle_a_slot_that_went_disabled_by_auth_pushes_one_warn() {
    let config = ProviderConfig {
        kind: ProviderKind::Groq,
        model: "m".into(),
        images: false,
        project: None,
        location: None,
    };
    let router = Arc::new(Router::new(vec![(
        config,
        Ok(Box::new(BadKey) as Box<dyn Provider>),
    )]));
    let r = rig(CallerClass::Window, Arc::clone(&router));
    let (state, alerts) = (r.state.clone(), Arc::clone(&r.alerts));
    let watched = state.subscribe();
    let voice_rx = watch::channel(VoiceState::Idle).1;
    let (server, client) = connect(r.service).await;
    let iface = server
        .object_server()
        .interface::<_, Service>(OBJECT_PATH)
        .await
        .expect("interfaz");
    let mut stream = MessageStream::from(&client);

    let dir = tempfile::tempdir().expect("tempdir");
    let db = Db::open(&dir.path().join("dayana.db")).expect("abrir BD");
    let session = Session::new(
        &db,
        Channel::Text,
        "Eres Dayana.".into(),
        Vec::new().into(),
        "2026-11-15 10:00",
        None,
    )
    .expect("sesión");

    let seen = async {
        // Cuando sale `State`, el publicador ya corre y ya guardó el estado de partida (`Ready`).
        state.send_replace(TurnState::Thinking);
        while !changed(&mut stream).await.contains(&"State".to_owned()) {}
        assert!(
            alerts.watch().borrow().is_empty(),
            "sin cambio de proveedor no hay aviso"
        );
        router
            .complete(&session, &CancellationToken::new())
            .await
            .expect_err("la clave es inválida");
        // Mientras no está en `idle` no avisa, ni con un evento de por medio (G2 M6 c): tras
        // recibir el `State` de `approval`, el publicador ya pasó por su vuelta y no comparó.
        state.send_replace(TurnState::Approval);
        while !changed(&mut stream).await.contains(&"State".to_owned()) {}
        assert!(alerts.snapshot().is_empty(), "avisó fuera de idle");
        state.send_replace(TurnState::Idle);
        let mut rx = alerts.watch();
        tokio::time::timeout(WAIT, rx.wait_for(|rows| !rows.is_empty()))
            .await
            .expect("el aviso no llegó")
            .expect("watch");
        // Otra vuelta a idle con el mismo estado: no se repite.
        state.send_replace(TurnState::Thinking);
        state.send_replace(TurnState::Idle);
        tokio::time::sleep(Duration::from_millis(200)).await;
        let rows: Vec<Alert> = alerts.snapshot();
        rows
    };
    let rows = tokio::select! {
        () = publish_changes(iface, watched, voice_rx) => panic!("el publicador terminó"),
        seen_rows = seen => seen_rows,
    };
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].1, Level::Warn);
    assert_eq!(rows[0].2, "La clave de groq no vale: corrígela en Ajustes");
}
