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

//!
//! F5-U08b (RF-06.5, RF-07.13, CC-07.3, D-23, D-28): Meet por D-Bus y en el demonio. CONTRATO que
//! fijan las pruebas del final de este archivo (para `gan-generator`):
//! - `policy::caller::Method::{StartMeet, StopMeet}`: solo `Island` (tabla `expected` y
//!   `tests/security_callers.rs`).
//! - `meet::link() -> (MeetLink, MeetBranch)`. `MeetLink` (`Clone`) es el lado de `Service`;
//!   `MeetBranch` el de la rama de `main`. `MeetLink::view() -> watch::Receiver<MeetView>` es la
//!   vista persistente de Meet (`Off` al arrancar), que cruza reuniones.
//! - `Service::with_meet(self, MeetLink) -> Service` (no cambia `ServiceInit`). Sin enlace,
//!   `StartMeet` da `Failed` y `StopMeet` da `false`.
//! - `meet::Wires { view: watch::Sender<MeetView>, stop: CancellationToken, shutdown:
//!   CancellationToken }`: lo que la rama entrega a la fábrica de CADA reunión, para meterlo en
//!   `SessionDeps` (`view`, `stop`, `shutdown`). `stop` lo cancela `StopMeet`; `shutdown` es el del
//!   demonio.
//! - `meet::run_branch(cmds: MeetBranch, make: impl FnMut(Wires) -> Result<SessionDeps<'a, P>,
//!   MeetError>, alerts: &AlertStore, busy: watch::Sender<bool>, shutdown: CancellationToken)`:
//!   espera `StartMeet`, llama a `make` UNA vez por reunión, ejecuta `Session::start` y `run`, y
//!   mientras corre sigue atendiendo órdenes (un segundo `Start` da «ya hay una»; `Stop` cancela
//!   `stop`). Publica en `link.view()` lo que dice la vista de la sesión y en `busy` si Meet != Off
//!   (es el `watch::Receiver<bool>` que lee el controlador de voz, U03b: se cierra el `shortcut:`
//!   de `main.rs`). Al terminar una reunión: aviso `Info` «Reunión guardada en Notas» si
//!   `note_saved`, o `Warn` «No puedo escribir la transcripción». Con `shutdown` cancelado cierra la
//!   sesión (U08a) y DEVUELVE `()`. También devuelve si todos los `MeetLink` se sueltan.
//! - `StartMeet() -> ()`: `check_caller` primero. Errores `Failed`: «Ya estoy transcribiendo»; con
//!   `MeetError::NoEdge`, «No encuentro el audio de Microsoft Edge: entra en la llamada primero»;
//!   cualquier otro, un texto sin rutas. Contesta en <= 5 s aunque la rama no conteste.
//! - `StopMeet() -> b`: `check_caller` primero; `true` si había reunión y se pidió parar; `false` en
//!   `off`, sin error.
//! - Propiedad `Meet`, `(sxu)` = (`off`/`recording`/`finishing`, started_at, pending), de
//!   `MeetView`; `dbus::publish_meet(iface, rx: watch::Receiver<MeetView>)` emite
//!   `PropertiesChanged` de `Meet` con el valor nuevo.
//! - `ReloadConfig` con Meet != off: `LimitsExceeded("Dayana está ocupada")`. `SetMuted` y el
//!   bloqueo no tocan Meet.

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

use super::{CloseSlot, Service, ServiceInit, publish_alerts, publish_changes, publish_meet};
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
    store.snapshot().into_iter().map(|a| a.text).collect()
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
        let id = alerts.watch().borrow()[0].id;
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
        let alert_id = alerts.watch().borrow()[0].id;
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
        apps_off: dayana_common::config::AppsOff::default(),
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
        tokio::sync::mpsc::channel(1).0,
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
    assert_eq!(rows[0].level, Level::Warn);
    assert_eq!(
        rows[0].text,
        "La clave de groq no vale: corrígela en Ajustes"
    );
}

// ====================================================================================
// F5-U08b: Meet por D-Bus y en el demonio
// ====================================================================================

use std::io::{self, Read};
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream as StdUnix;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use dayana_voice::vad::{SpeechDetector, VadError};

use crate::exec::{CmdEnv, CmdMode, CmdOutput, CmdSpec, CommandRunner};
use crate::meet::capture::EdgeDump;
use crate::meet::queue::MeetQueue;
use crate::meet::session::{MeetError, SessionDeps};
use crate::meet::{self, MeetBranch, MeetLink, MeetState, MeetView, Wires};
use crate::voice::capture::{Source, poll_fd};
use crate::voice::stt::fallback::Fallback;
use crate::voice::stt::{Heard, SttError, Transcriber};

const EDGE_DUMP: &[u8] = include_bytes!("../../../tests/fixtures/pw_dump_one.json");
const NO_EDGE_DUMP: &[u8] = include_bytes!("../../../tests/fixtures/pw_dump_none.json");
const ALREADY: &str = "Ya estoy transcribiendo";
const NO_EDGE_TEXT: &str = "No encuentro el audio de Microsoft Edge: entra en la llamada primero";
const GOOD_CONFIG: &str = "[[providers]]\nkind = \"groq\"\nmodel = \"llama-x\"\n";
const FAKE_KEY: &str = "gsk_FAKEabcdef0123456789ABCDEFghijkl";

/// Qué contesta el `pw-dump` falso.
#[derive(Clone, Copy)]
enum Dump {
    Edge,
    NoEdge,
    /// No contesta nunca: solo la cancelación lo suelta.
    Hang,
    /// Contesta con Edge justo después del plazo de arranque, aunque lo corten.
    Late,
    /// No contesta nunca, ni a la cancelación.
    Deaf,
}

struct DumpRunner(Dump);

impl CommandRunner for DumpRunner {
    async fn run(&self, _spec: CmdSpec, cancel: &CancellationToken) -> CmdOutput {
        let stdout = match self.0 {
            Dump::Edge => EDGE_DUMP.to_vec(),
            Dump::NoEdge => NO_EDGE_DUMP.to_vec(),
            Dump::Hang => {
                cancel.cancelled().await;
                Vec::new()
            }
            Dump::Late => {
                tokio::time::sleep(Duration::from_millis(3600)).await;
                EDGE_DUMP.to_vec()
            }
            Dump::Deaf => std::future::pending::<Vec<u8>>().await,
        };
        CmdOutput {
            stdout,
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

/// Una fuente de audio muda: un extremo de socket cuyo otro extremo guarda la prueba.
struct Quiet(StdUnix);

impl Read for Quiet {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}

impl AsFd for Quiet {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

impl Source for Quiet {
    fn wait_readable(&mut self, timeout: Duration) -> io::Result<bool> {
        poll_fd(&self.0, timeout)
    }
}

struct NoVoice;

impl SpeechDetector for NoVoice {
    fn is_speech(&mut self, _frame: &[f32]) -> Result<bool, VadError> {
        Ok(false)
    }
    fn reset(&mut self) {}
}

struct NoStt;

impl Transcriber for NoStt {
    fn transcribe<'a>(
        &'a mut self,
        _audio: &'a [f32],
        _cancel: &'a CancellationToken,
    ) -> Pin<Box<dyn std::future::Future<Output = Result<Heard, SttError>> + Send + 'a>> {
        Box::pin(async { Err(SttError::Empty) })
    }
}

/// Todo lo de una prueba de Meet: casa, BD, `pw-dump` falso, la fábrica falsa que cuenta los
/// lanzamientos y los extremos del enlace. Cada `connect` es un emisor distinto del mismo demonio.
struct Fx {
    dir: tempfile::TempDir,
    db: Db,
    runner: DumpRunner,
    launched: AtomicUsize,
    peers: Arc<Mutex<Vec<StdUnix>>>,
    turn: watch::Sender<TurnState>,
    voice: watch::Sender<VoiceState>,
    link: MeetLink,
    branch: Mutex<Option<(MeetBranch, watch::Sender<bool>)>>,
    busy: watch::Receiver<bool>,
    alerts: Arc<AlertStore>,
    /// Lo que `alerts` pasa a la voz para decirlo (como en el demonio).
    announced: Mutex<Option<mpsc::Receiver<String>>>,
    shutdown: CancellationToken,
    /// Los receptores de `ReloadConfig`: vivos, para que una recarga aceptada se vea como `Ok`.
    reloads: Mutex<Vec<mpsc::Receiver<super::ReloadRequest>>>,
}

impl Fx {
    fn new(dump: Dump) -> Fx {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = Db::open(&dir.path().join("dayana.db")).expect("abrir BD");
        let (link, branch) = meet::link();
        let (busy_tx, busy) = watch::channel(false);
        let (announce, announced) = mpsc::channel(crate::alerts::ANNOUNCE_CAP);
        Fx {
            dir,
            db,
            runner: DumpRunner(dump),
            launched: AtomicUsize::new(0),
            peers: Arc::default(),
            turn: watch::Sender::new(TurnState::Idle),
            voice: watch::Sender::new(VoiceState::Idle),
            link,
            branch: Mutex::new(Some((branch, busy_tx))),
            busy,
            alerts: AlertStore::with_announcer(announce),
            announced: Mutex::new(Some(announced)),
            shutdown: CancellationToken::new(),
            reloads: Mutex::default(),
        }
    }

    fn launched(&self) -> usize {
        self.launched.load(Ordering::SeqCst)
    }

    fn view(&self) -> watch::Receiver<MeetView> {
        self.link.view()
    }

    fn meetings(&self) -> PathBuf {
        self.dir.path().join("Documentos/Reuniones")
    }

    /// Cuántos archivos hay en la carpeta de reuniones (0 si ni existe) y ninguno que no sea `.md`.
    fn md_files(&self) -> usize {
        let Ok(entries) = std::fs::read_dir(self.meetings()) else {
            return 0;
        };
        entries
            .map(|e| e.expect("entrada").path())
            .inspect(|p| assert_eq!(p.extension().and_then(|e| e.to_str()), Some("md"), "{p:?}"))
            .count()
    }

    fn the_md(&self) -> String {
        let mut files = std::fs::read_dir(self.meetings()).expect("carpeta de reuniones");
        let path = files.next().expect("un .md").expect("entrada").path();
        std::fs::read_to_string(path).expect("leer el .md")
    }

    /// Las notas guardadas: (título, cuerpo).
    fn notes(&self) -> Vec<(String, String)> {
        let conn = rusqlite::Connection::open(self.dir.path().join("dayana.db")).expect("BD");
        let mut st = conn
            .prepare("SELECT title, body FROM notes ORDER BY id")
            .expect("consulta");
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .expect("filas")
            .map(|r| r.expect("fila"))
            .collect()
    }

    /// La fábrica falsa de UNA reunión: cuenta el lanzamiento y mete las costuras en `SessionDeps`.
    fn deps(&self, wires: Wires) -> Result<SessionDeps<'_, EdgeDump<'_, DumpRunner>>, MeetError> {
        self.launched.fetch_add(1, Ordering::SeqCst);
        let (me_peers, others_peers) = (Arc::clone(&self.peers), Arc::clone(&self.peers));
        let quiet = move |peers: &Arc<Mutex<Vec<StdUnix>>>| -> io::Result<Box<dyn Source>> {
            let (a, b) = StdUnix::pair()?;
            peers.lock().expect("mutex").push(b);
            Ok(Box::new(Quiet(a)))
        };
        Ok(SessionDeps {
            presence: EdgeDump {
                runner: &self.runner,
                spec: CmdSpec {
                    argv: vec!["/usr/bin/pw-dump".to_owned()],
                    arg0: None,
                    pipe: Vec::new(),
                    env: CmdEnv::Clean(Vec::new()),
                    workdir: PathBuf::from("/"),
                    timeout: Duration::from_secs(5),
                    mode: CmdMode::CaptureUpTo(4 << 20),
                    read_only: Vec::new(),
                },
            },
            launch_me: Box::new(move || quiet(&me_peers)),
            launch_others: Box::new(move |_serial| quiet(&others_peers)),
            make_vad: Box::new(|| Ok(Box::new(NoVoice))),
            fallback: Fallback::new(None, Box::new(NoStt)),
            queue: MeetQueue::new(),
            turn: self.turn.subscribe(),
            voice: self.voice.subscribe(),
            db: &self.db,
            dir: self.dir.path().join("Documentos").join("Reuniones"),
            view: wires.view,
            stop: wires.stop,
            shutdown: wires.shutdown,
            wrap_file: None,
        })
    }

    /// La rama de Meet de `main`, con la fábrica falsa. Solo se puede pedir una vez.
    fn branch(&self) -> impl std::future::Future<Output = ()> + '_ {
        let (cmds, busy) = self
            .branch
            .lock()
            .expect("mutex")
            .take()
            .expect("la rama solo se pide una vez");
        meet::run_branch(
            cmds,
            |wires| self.deps(wires),
            &self.alerts,
            busy,
            self.shutdown.clone(),
        )
    }

    /// Un `Service` con archivos válidos, enlazado a Meet, y su cliente; el emisor es de la clase dada.
    async fn connect(&self, caller: CallerClass) -> (zbus::Connection, zbus::Connection) {
        connect(self.service(caller)).await
    }

    /// El `Service` de `connect`, para retocarlo antes de conectarlo.
    fn service(&self, caller: CallerClass) -> Service {
        let paths = Paths::resolve(
            self.dir.path(),
            Some(self.dir.path().as_os_str()),
            Some(self.dir.path().as_os_str()),
        );
        std::fs::create_dir_all(&paths.config_dir).expect("config_dir");
        std::fs::write(&paths.config_file, GOOD_CONFIG).expect("config.toml");
        std::fs::write(&paths.secrets_file, format!("groq = \"{FAKE_KEY}\"\n")).expect("secrets");
        std::fs::set_permissions(&paths.secrets_file, std::fs::Permissions::from_mode(0o600))
            .expect("chmod 600");
        let (tx, _queue) = mpsc::channel(QUEUE_CAP);
        let approvals = Approvals::new();
        let (reload, reload_rx) = mpsc::channel(1);
        self.reloads.lock().expect("mutex").push(reload_rx);
        let mut service = Service::new(ServiceInit {
            tx,
            ctx: DaemonContext {
                pid: 1,
                exe: PathBuf::from("/nonexistent/dayana"),
                sudo: SudoSlot::new(Arc::clone(&approvals)),
            },
            state: watch::channel(TurnState::Idle).1,
            router: empty_router(),
            approvals,
            slot: Arc::new(TurnSlot::default()),
            shutdown: CancellationToken::new(),
            voice: VoiceLink::new(),
            close: CloseSlot::new(),
            paths,
            reload,
            alerts: Arc::clone(&self.alerts),
        })
        .with_meet(self.link.clone());
        service.test_caller = Some(caller);
        service
    }

    /// La vista de Meet escrita a mano, sin rama (la rama queda sin usar en esa prueba).
    fn force_view(&self, state: MeetState) {
        let guard = self.branch.lock().expect("mutex");
        let (branch, _) = guard.as_ref().expect("la rama sin pedir");
        branch.view_for_test().send_replace(MeetView {
            state,
            started_at: 1,
            pending: 1,
        });
    }
}

async fn meet_call(
    client: &zbus::Connection,
    member: &str,
    limit: Duration,
) -> zbus::Result<Message> {
    let call = client.call_method(None::<&str>, OBJECT_PATH, Some(INTERFACE), member, &());
    tokio::time::timeout(limit, call)
        .await
        .unwrap_or_else(|_| panic!("{member} no respondió a tiempo"))
}

async fn start_meet(client: &zbus::Connection) -> zbus::Result<()> {
    meet_call(client, "StartMeet", WAIT).await.map(|_| ())
}

async fn stop_meet(client: &zbus::Connection) -> zbus::Result<bool> {
    let reply = meet_call(client, "StopMeet", WAIT).await?;
    Ok(reply.body().deserialize().expect("bool"))
}

async fn set_muted(client: &zbus::Connection, muted: bool) {
    client
        .call_method(
            None::<&str>,
            OBJECT_PATH,
            Some(INTERFACE),
            "SetMuted",
            &(muted,),
        )
        .await
        .expect("SetMuted");
}

async fn get_meet(client: &zbus::Connection) -> (String, i64, u32) {
    let reply = client
        .call_method(
            None::<&str>,
            OBJECT_PATH,
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &(INTERFACE, "Meet"),
        )
        .await
        .expect("Get Meet");
    let value: OwnedVariant = reply.body().deserialize().expect("variante");
    <(String, i64, u32)>::try_from(value).expect("(sxu)")
}

/// El error es `Failed` con exactamente este texto.
fn failed_with(e: &zbus::Error, text: &str) -> bool {
    matches!(e, zbus::Error::FDO(f) if matches!(&**f, fdo::Error::Failed(m) if m == text))
}

async fn wait_state(view: &mut watch::Receiver<MeetView>, state: MeetState) {
    tokio::time::timeout(WAIT, view.wait_for(|v| v.state == state))
        .await
        .unwrap_or_else(|_| panic!("Meet no llegó a {state:?}"))
        .expect("watch");
}

/// Da tiempo a que, si algo fuera a pasar (no debería), pase.
async fn quiet_period() {
    tokio::time::sleep(Duration::from_millis(300)).await;
}

/// Corre `seen` junto a la rama de Meet; la rama no puede terminar antes.
async fn with_branch<T>(fx: &Fx, seen: impl std::future::Future<Output = T>) -> T {
    tokio::select! {
        () = fx.branch() => panic!("la rama de Meet terminó"),
        out = seen => out,
    }
}

// ---- quién puede empezar y parar ----

#[tokio::test]
async fn start_meet_from_window_terminal_or_sudo_window_is_denied_with_no_launch_and_no_file() {
    let id = ApprovalId::new(7).expect("id");
    for caller in [
        CallerClass::Window,
        CallerClass::Terminal,
        CallerClass::SudoWindow(id),
    ] {
        let fx = Fx::new(Dump::Edge);
        let (_server, client) = fx.connect(caller).await;
        with_branch(&fx, async {
            let e = start_meet(&client).await.expect_err("denegado");
            assert!(denied(&e), "{caller:?}: {e:?}");
            quiet_period().await;
            assert_eq!(fx.launched(), 0, "{caller:?}: no debía lanzarse nada");
            assert!(
                !fx.dir.path().join("Documentos").exists(),
                "{caller:?}: ningún archivo nuevo"
            );
            assert_eq!(fx.view().borrow().state, MeetState::Off, "{caller:?}");
            assert!(!*fx.busy.borrow(), "{caller:?}");
        })
        .await;
    }
}

#[tokio::test]
async fn stop_meet_from_window_terminal_or_sudo_window_is_denied_and_it_keeps_recording() {
    let id = ApprovalId::new(7).expect("id");
    for caller in [
        CallerClass::Window,
        CallerClass::Terminal,
        CallerClass::SudoWindow(id),
    ] {
        let fx = Fx::new(Dump::Edge);
        let (_island_server, island) = fx.connect(CallerClass::Island).await;
        let (_server, client) = fx.connect(caller).await;
        with_branch(&fx, async {
            start_meet(&island).await.expect("StartMeet");
            let e = stop_meet(&client).await.expect_err("denegado");
            assert!(denied(&e), "{caller:?}: {e:?}");
            quiet_period().await;
            assert_eq!(fx.view().borrow().state, MeetState::Recording, "{caller:?}");
            assert_eq!(get_meet(&island).await.0, "recording", "{caller:?}");
        })
        .await;
    }
}

// ---- MB-03 (ADR-43): Meet apagada en Ajustes → Apps ----

/// Con `meet` apagada: la propiedad da `disabled`, `StartMeet` falla con el texto fijo, no se lanza
/// nada y la rama de Meet sigue viva (el `MeetLink` se conserva: si se soltara, el demonio acabaría
/// con `Ended::Meet`).
#[tokio::test]
async fn meet_switched_off_publishes_disabled_fails_start_and_keeps_the_branch_alive() {
    let fx = Fx::new(Dump::Edge);
    let (_server, client) = connect(fx.service(CallerClass::Island).with_meet_off(true)).await;
    with_branch(&fx, async {
        assert_eq!(get_meet(&client).await, ("disabled".to_owned(), 0, 0));
        let e = start_meet(&client).await.expect_err("Meet apagado");
        assert!(failed_with(&e, meet::DISABLED), "{e:?}");
        quiet_period().await;
        assert_eq!(fx.launched(), 0, "no debía lanzarse nada");
        assert_eq!(fx.view().borrow().state, MeetState::Off);
        assert!(!*fx.busy.borrow());
        assert_eq!(get_meet(&client).await.0, "disabled");
        // `StopMeet` sigue siendo inocuo.
        assert!(!stop_meet(&client).await.expect("StopMeet"));
    })
    .await;
}

/// El montaje de `serve` (`with_meet_app`): con `meet` apagada, `disabled` y la rama viva; con otra
/// app apagada, Meet como siempre.
#[tokio::test]
async fn with_meet_app_as_serve_mounts_it_disables_only_with_meet_off() {
    use dayana_common::config::{App, AppsOff};
    let fx = Fx::new(Dump::Edge);
    let off = AppsOff::default().with(App::Meet);
    let (_server, client) = connect(
        fx.service(CallerClass::Island)
            .with_meet_app(fx.link.clone(), off),
    )
    .await;
    with_branch(&fx, async {
        assert_eq!(get_meet(&client).await, ("disabled".to_owned(), 0, 0));
        let e = start_meet(&client).await.expect_err("Meet apagado");
        assert!(failed_with(&e, meet::DISABLED), "{e:?}");
        quiet_period().await;
        assert_eq!(fx.launched(), 0);
    })
    .await;

    let fx = Fx::new(Dump::Edge);
    let others = AppsOff::default().with(App::Music).with(App::Calendar);
    let (_server, client) = connect(
        fx.service(CallerClass::Island)
            .with_meet_app(fx.link.clone(), others),
    )
    .await;
    with_branch(&fx, async {
        assert_eq!(get_meet(&client).await.0, "off");
    })
    .await;
}

/// Con Meet apagado, quien no puede empezar recibe `AccessDenied` antes que el texto de apagado.
#[tokio::test]
async fn start_meet_switched_off_from_window_or_terminal_is_access_denied_first() {
    for caller in [CallerClass::Window, CallerClass::Terminal] {
        let fx = Fx::new(Dump::Edge);
        let (_server, client) = connect(fx.service(caller).with_meet_off(true)).await;
        with_branch(&fx, async {
            let e = start_meet(&client).await.expect_err("denegado");
            assert!(denied(&e), "{caller:?}: {e:?}");
            assert_eq!(fx.launched(), 0, "{caller:?}");
        })
        .await;
    }
}

// ---- StartMeet ----

#[tokio::test]
async fn start_meet_from_the_island_publishes_recording_with_a_start_time() {
    let fx = Fx::new(Dump::Edge);
    let (_server, client) = fx.connect(CallerClass::Island).await;
    with_branch(&fx, async {
        assert_eq!(get_meet(&client).await, ("off".to_owned(), 0, 0));
        start_meet(&client).await.expect("StartMeet");
        let (state, started_at, pending) = get_meet(&client).await;
        assert_eq!(state, "recording");
        assert!(started_at > 0, "started_at = {started_at}");
        assert_eq!(pending, 0);
        assert_eq!(fx.launched(), 1);
        assert_eq!(fx.md_files(), 1, "un solo .md y nada de audio");
        // Los avisos hablados se callan mientras hay Meet (U03b): el controlador lee este `bool`.
        assert!(
            *fx.busy.borrow(),
            "el controlador de voz debía recibir meet=true"
        );
    })
    .await;
}

#[tokio::test]
async fn meet_changes_are_published_with_the_new_value() {
    let fx = Fx::new(Dump::Edge);
    let (server, client) = fx.connect(CallerClass::Island).await;
    let iface = server
        .object_server()
        .interface::<_, Service>(OBJECT_PATH)
        .await
        .expect("interfaz");
    let mut stream = MessageStream::from(&client);
    let seen = async {
        start_meet(&client).await.expect("StartMeet");
        loop {
            let mut props = changed_props(&mut stream).await;
            if let Some(value) = props.remove("Meet") {
                break <(String, i64, u32)>::try_from(value).expect("(sxu)");
            }
        }
    };
    let (state, started_at, _) = tokio::select! {
        () = fx.branch() => panic!("la rama de Meet terminó"),
        () = publish_meet(iface, fx.view()) => panic!("el publicador terminó"),
        v = seen => v,
    };
    assert_eq!(state, "recording");
    assert!(started_at > 0);
}

#[tokio::test]
async fn a_second_start_meet_says_it_is_already_transcribing_and_launches_nothing() {
    let fx = Fx::new(Dump::Edge);
    let (_server, client) = fx.connect(CallerClass::Island).await;
    with_branch(&fx, async {
        start_meet(&client).await.expect("StartMeet");
        let e = start_meet(&client).await.expect_err("ya hay una");
        assert!(failed_with(&e, ALREADY), "{e:?}");
        assert_eq!(fx.launched(), 1);
        assert_eq!(fx.md_files(), 1);
        assert_eq!(get_meet(&client).await.0, "recording");
    })
    .await;
}

#[tokio::test]
async fn start_meet_without_edge_audio_says_so_and_creates_no_file() {
    let fx = Fx::new(Dump::NoEdge);
    let (_server, client) = fx.connect(CallerClass::Island).await;
    with_branch(&fx, async {
        let e = start_meet(&client).await.expect_err("sin Edge");
        assert!(failed_with(&e, NO_EDGE_TEXT), "{e:?}");
        assert_eq!(fx.md_files(), 0);
        assert_eq!(get_meet(&client).await.0, "off");
        assert!(!*fx.busy.borrow());
        assert!(
            fx.notes().is_empty(),
            "una reunión que no empezó no deja nota"
        );
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn start_meet_answers_within_five_seconds_even_if_pw_dump_never_does() {
    let fx = Fx::new(Dump::Hang);
    let (_server, client) = fx.connect(CallerClass::Island).await;
    with_branch(&fx, async {
        let t0 = tokio::time::Instant::now();
        let call = meet_call(&client, "StartMeet", Duration::from_secs(8)).await;
        let e = call.expect_err("sin respuesta del sistema");
        assert!(
            matches!(&e, zbus::Error::FDO(f) if matches!(**f, fdo::Error::Failed(_))),
            "{e:?}"
        );
        assert!(t0.elapsed() < Duration::from_secs(6), "{:?}", t0.elapsed());
        assert_eq!(get_meet(&client).await.0, "off");
        assert_eq!(fx.md_files(), 0);
    })
    .await;
}

// ---- StopMeet ----

#[tokio::test]
async fn stop_meet_while_off_is_false_without_error() {
    let fx = Fx::new(Dump::Edge);
    let (_server, client) = fx.connect(CallerClass::Island).await;
    with_branch(&fx, async {
        assert!(!stop_meet(&client).await.expect("StopMeet"));
        assert_eq!(get_meet(&client).await.0, "off");
        assert_eq!(fx.launched(), 0);
    })
    .await;
}

#[tokio::test]
async fn stop_meet_finishes_then_goes_off_and_leaves_the_note_and_the_alert() {
    let fx = Fx::new(Dump::Edge);
    let (_server, client) = fx.connect(CallerClass::Island).await;
    with_branch(&fx, async {
        let mut view = fx.view();
        start_meet(&client).await.expect("StartMeet");
        assert!(stop_meet(&client).await.expect("StopMeet"));
        // Con la cola vacía `finishing` dura un suspiro: tras responder es `finishing` u `off`.
        let state = get_meet(&client).await.0;
        assert!(state == "finishing" || state == "off", "{state}");
        wait_state(&mut view, MeetState::Off).await;
        assert_eq!(get_meet(&client).await, ("off".to_owned(), 0, 0));
        // Detenida, otra vez es `false`.
        assert!(!stop_meet(&client).await.expect("StopMeet"));
        let mut busy = fx.busy.clone();
        tokio::time::timeout(WAIT, busy.wait_for(|b| !*b))
            .await
            .expect("meet=false no llegó")
            .expect("watch");
        let notes = fx.notes();
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].0.starts_with("Reunión "), "{notes:?}");
        assert!(notes[0].1.starts_with("Transcripción: "), "{notes:?}");
        assert!(notes[0].1.ends_with(".md"), "{notes:?}");
        assert_eq!(fx.md_files(), 1);
        let texts: Vec<String> = fx.alerts.snapshot().into_iter().map(|a| a.text).collect();
        // Con la hora de inicio: la reunión siguiente no se queda sin aviso (M4 de la G2).
        assert_eq!(texts.len(), 1, "{texts:?}");
        assert!(
            texts[0].starts_with("Reunión guardada en Notas ("),
            "{texts:?}"
        );
    })
    .await;
}

/// PT M2 del cierre de F5: el aviso del final llega a la voz con `meet` ya en `false`, así que la
/// voz lo dice (el controlador calla los avisos mientras `meet` es `true`). Orden fijo en
/// `run_branch`: `busy = false` y después `report`.
#[tokio::test]
async fn the_end_of_meet_alert_reaches_the_announcer_with_meet_already_off() {
    let fx = Fx::new(Dump::Edge);
    let (_server, client) = fx.connect(CallerClass::Island).await;
    let mut announced = fx
        .announced
        .lock()
        .expect("mutex")
        .take()
        .expect("receptor");
    with_branch(&fx, async {
        start_meet(&client).await.expect("StartMeet");
        assert!(stop_meet(&client).await.expect("StopMeet"));
        // Como el controlador de voz: al recibir el aviso, mira `meet`.
        let text = tokio::time::timeout(WAIT, announced.recv())
            .await
            .expect("el aviso del final no llegó a la voz")
            .expect("canal");
        assert!(text.starts_with("Reunión guardada en Notas ("), "{text}");
        assert!(!*fx.busy.borrow(), "meet seguía en true al llegar el aviso");
    })
    .await;
}

#[tokio::test]
async fn after_one_meeting_ends_another_can_start_with_its_own_factory_call() {
    let fx = Fx::new(Dump::Edge);
    let (_server, client) = fx.connect(CallerClass::Island).await;
    with_branch(&fx, async {
        let mut view = fx.view();
        start_meet(&client).await.expect("StartMeet");
        stop_meet(&client).await.expect("StopMeet");
        wait_state(&mut view, MeetState::Off).await;
        // El `.md` lleva el minuto: dos en el mismo minuto son `_2`, y la vista sigue siendo la misma.
        start_meet(&client).await.expect("segundo StartMeet");
        assert_eq!(get_meet(&client).await.0, "recording");
        assert_eq!(fx.launched(), 2);
        assert_eq!(fx.md_files(), 2);
    })
    .await;
}

// ---- D-23 (CC-07.3) y D-28 ----

#[tokio::test]
async fn muting_and_the_lock_do_not_stop_meet() {
    let fx = Fx::new(Dump::Edge);
    let (_server, client) = fx.connect(CallerClass::Island).await;
    with_branch(&fx, async {
        start_meet(&client).await.expect("StartMeet");
        set_muted(&client, true).await;
        fx.voice.send_replace(VoiceState::Muted);
        quiet_period().await;
        assert_eq!(get_meet(&client).await.0, "recording", "silenciada");
        fx.voice.send_replace(VoiceState::PausedLocked);
        quiet_period().await;
        assert_eq!(get_meet(&client).await.0, "recording", "pantalla bloqueada");
        assert!(*fx.busy.borrow());
        set_muted(&client, false).await;
        assert_eq!(get_meet(&client).await.0, "recording");
    })
    .await;
}

#[tokio::test]
async fn reload_config_while_meet_is_running_is_limits_exceeded() {
    let fx = Fx::new(Dump::Edge);
    let (_island_server, island) = fx.connect(CallerClass::Island).await;
    let (_server, window) = fx.connect(CallerClass::Window).await;
    with_branch(&fx, async {
        start_meet(&island).await.expect("StartMeet");
        let e = meet_call(&window, "ReloadConfig", WAIT)
            .await
            .expect_err("Meet en marcha");
        assert!(
            matches!(&e, zbus::Error::FDO(f)
                if matches!(&**f, fdo::Error::LimitsExceeded(t) if t == "Dayana está ocupada")),
            "{e:?}"
        );
        assert_eq!(get_meet(&island).await.0, "recording");
    })
    .await;
}

// ---- cierre del demonio ----

#[tokio::test]
async fn shutdown_during_meet_closes_the_session_leaves_the_note_and_ends_the_branch() {
    let fx = Fx::new(Dump::Edge);
    let (_server, client) = fx.connect(CallerClass::Island).await;
    let branch = fx.branch();
    tokio::pin!(branch);
    tokio::select! {
        () = &mut branch => panic!("la rama de Meet terminó antes de tiempo"),
        () = async { start_meet(&client).await.expect("StartMeet") } => {}
    }
    fx.shutdown.cancel();
    // El mismo plazo que da `main` al cierre (A2 de la G2).
    tokio::time::timeout(crate::daemon::SHUTDOWN_GRACE, &mut branch)
        .await
        .expect("la rama no terminó dentro del plazo de cierre");
    assert_eq!(fx.view().borrow().state, MeetState::Off);
    assert_eq!(fx.notes().len(), 1, "la nota se escribe también al cerrar");
    assert!(
        fx.the_md()
            .contains("[Dayana se cerró: 0 partes sin transcribir]"),
        "falta la marca de cierre"
    );
}

// ---- G2 de F5-U08b: cierre durante el arranque, ReloadConfig y Service sin Meet ----

/// Espera a que la rama tome el `StartMeet` (marca «ocupado» antes de arrancar).
async fn wait_busy(fx: &Fx) {
    let mut busy = fx.busy.clone();
    tokio::time::timeout(WAIT, busy.wait_for(|b| *b))
        .await
        .expect("la rama no tomó el StartMeet")
        .expect("watch");
}

fn limits_exceeded(e: &zbus::Error, text: &str) -> bool {
    matches!(e, zbus::Error::FDO(f) if matches!(&**f, fdo::Error::LimitsExceeded(t) if t == text))
}

#[tokio::test(start_paused = true)]
async fn shutdown_while_a_meeting_starts_cuts_pw_dump_and_leaves_no_md() {
    let fx = Fx::new(Dump::Hang);
    let (_server, client) = fx.connect(CallerClass::Island).await;
    let branch = fx.branch();
    tokio::pin!(branch);
    let start = start_meet(&client);
    tokio::pin!(start);
    tokio::select! {
        () = &mut branch => panic!("la rama terminó antes de tiempo"),
        r = &mut start => panic!("StartMeet contestó antes del cierre: {r:?}"),
        () = wait_busy(&fx) => {}
    }
    fx.shutdown.cancel();
    let (ended, answer) = tokio::join!(
        tokio::time::timeout(crate::daemon::SHUTDOWN_GRACE, &mut branch),
        &mut start
    );
    ended.expect("la rama no terminó dentro del plazo de cierre");
    assert!(answer.is_err(), "la reunión no llegó a arrancar");
    assert_eq!(fx.md_files(), 0, "ningún .md");
    assert!(fx.notes().is_empty());
    assert_eq!(fx.view().borrow().state, MeetState::Off);
    assert!(!*fx.busy.borrow());
}

#[tokio::test(start_paused = true)]
async fn reload_config_while_a_meeting_is_starting_is_limits_exceeded() {
    let fx = Fx::new(Dump::Hang);
    let (_island_server, island) = fx.connect(CallerClass::Island).await;
    let (_server, window) = fx.connect(CallerClass::Window).await;
    with_branch(&fx, async {
        let start = start_meet(&island);
        tokio::pin!(start);
        tokio::select! {
            r = &mut start => panic!("StartMeet contestó antes: {r:?}"),
            () = wait_busy(&fx) => {}
        }
        assert_eq!(fx.view().borrow().state, MeetState::Off, "aún arrancando");
        let e = meet_call(&window, "ReloadConfig", WAIT)
            .await
            .expect_err("Meet arrancando");
        assert!(limits_exceeded(&e, "Dayana está ocupada"), "{e:?}");
        // El arranque colgado acaba en error, y entonces sí se puede recargar.
        start.await.expect_err("pw-dump colgado");
        assert!(!fx.link.is_on());
        meet_call(&window, "ReloadConfig", WAIT)
            .await
            .expect("sin Meet, ReloadConfig se acepta");
    })
    .await;
}

#[tokio::test]
async fn reload_config_while_meet_is_finishing_is_limits_exceeded() {
    let fx = Fx::new(Dump::Edge);
    let (_server, window) = fx.connect(CallerClass::Window).await;
    fx.force_view(MeetState::Finishing);
    let e = meet_call(&window, "ReloadConfig", WAIT)
        .await
        .expect_err("Meet terminando");
    assert!(limits_exceeded(&e, "Dayana está ocupada"), "{e:?}");
}

#[tokio::test]
async fn reload_config_without_meet_is_accepted() {
    let fx = Fx::new(Dump::Edge);
    let (_server, window) = fx.connect(CallerClass::Window).await;
    meet_call(&window, "ReloadConfig", WAIT)
        .await
        .expect("sin Meet, ReloadConfig se acepta");
}

#[tokio::test]
async fn after_a_meeting_ends_reload_config_is_accepted_again() {
    let fx = Fx::new(Dump::Edge);
    let (_island_server, island) = fx.connect(CallerClass::Island).await;
    let (_server, window) = fx.connect(CallerClass::Window).await;
    with_branch(&fx, async {
        let mut view = fx.view();
        start_meet(&island).await.expect("StartMeet");
        assert!(stop_meet(&island).await.expect("StopMeet"));
        wait_state(&mut view, MeetState::Off).await;
        meet_call(&window, "ReloadConfig", WAIT)
            .await
            .expect("tras la reunión, ReloadConfig se acepta");
    })
    .await;
}

#[tokio::test]
async fn start_meet_while_reloading_is_limits_exceeded_and_launches_nothing() {
    let fx = Fx::new(Dump::Edge);
    let service = fx.service(CallerClass::Island);
    service
        .reloading
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let (_server, client) = connect(service).await;
    with_branch(&fx, async {
        let e = start_meet(&client).await.expect_err("reiniciando");
        assert!(limits_exceeded(&e, "Dayana se está reiniciando"), "{e:?}");
        assert_eq!(fx.launched(), 0);
        assert_eq!(fx.md_files(), 0);
    })
    .await;
}

#[tokio::test]
async fn a_service_without_meet_says_so_and_shows_off() {
    let fx = Fx::new(Dump::Edge);
    let mut service = fx.service(CallerClass::Island);
    service.meet = None;
    let (_server, client) = connect(service).await;
    let e = start_meet(&client).await.expect_err("sin Meet");
    assert!(failed_with(&e, meet::UNAVAILABLE), "{e:?}");
    assert!(!stop_meet(&client).await.expect("StopMeet"));
    assert_eq!(get_meet(&client).await, ("off".to_owned(), 0, 0));
    assert_eq!(fx.launched(), 0);
}

// ---- M11 de la G2: arranque tardío, `CUT_GRACE` y `StopMeet` sin respuesta ----

#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Log {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("mutex").extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl tracing_subscriber::fmt::MakeWriter<'_> for Log {
    type Writer = Log;
    fn make_writer(&self) -> Log {
        self.clone()
    }
}

/// El registro de esta prueba (`#[tokio::test]` corre en un solo hilo). El despachador fijo evita
/// la caché de interés de `tracing-core` entre pruebas en paralelo (véase `tests/alerts.rs`,
/// `pin_dispatchers`).
fn capture() -> (Log, tracing::subscriber::DefaultGuard) {
    static OTHER: std::sync::OnceLock<tracing::Dispatch> = std::sync::OnceLock::new();
    OTHER.get_or_init(|| tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default()));
    let log = Log::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(log.clone())
        .with_ansi(false)
        .with_max_level(tracing::Level::WARN)
        .finish();
    (log, tracing::subscriber::set_default(subscriber))
}

#[tokio::test(start_paused = true)]
async fn a_meeting_that_starts_just_after_the_limit_is_discarded_with_its_md() {
    let fx = Fx::new(Dump::Late);
    let (_server, client) = fx.connect(CallerClass::Island).await;
    with_branch(&fx, async {
        let e = start_meet(&client).await.expect_err("tarde");
        assert!(failed_with(&e, meet::START_LATE), "{e:?}");
        assert_eq!(fx.launched(), 1);
        assert_eq!(fx.md_files(), 0, "el .md del arranque tardío se borra");
        assert!(fx.notes().is_empty());
        assert_eq!(fx.view().borrow().state, MeetState::Off);
        assert_eq!(get_meet(&client).await.0, "off");
        assert!(!*fx.busy.borrow());
        assert!(!fx.link.is_on());
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_start_that_ignores_the_cut_is_abandoned_after_the_grace_with_a_warn() {
    let (log, _guard) = capture();
    let fx = Fx::new(Dump::Deaf);
    let (_server, client) = fx.connect(CallerClass::Island).await;
    with_branch(&fx, async {
        let t0 = tokio::time::Instant::now();
        let e = start_meet(&client).await.expect_err("no suelta pw-dump");
        // La rama contesta antes que el plazo de D-Bus: el texto es el suyo, no «no respondió».
        assert!(failed_with(&e, meet::START_LATE), "{e:?}");
        assert!(t0.elapsed() < meet::ANSWER_WITHIN, "{:?}", t0.elapsed());
        assert_eq!(fx.md_files(), 0);
        assert!(!fx.link.is_on());
        // La rama sigue atendiendo.
        assert!(!stop_meet(&client).await.expect("StopMeet"));
    })
    .await;
    let text = String::from_utf8_lossy(&log.0.lock().expect("mutex")).into_owned();
    assert!(
        text.lines()
            .any(|l| l.contains("WARN") && l.contains("no soltó la consulta")),
        "{text}"
    );
}
