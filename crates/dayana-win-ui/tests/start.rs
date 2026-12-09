//! W-06b (tanda A), ADR-63, M1 y D-92: el arranque con dobles de la tubería.
//!
//! Contrato (los tipos de la tubería son los del comentario de #32):
//! - `dayana_win_ui::{Connector, Link, Nonce, Launch, LinkError, Event}`; `Nonce::new([u8; 32])` y
//!   `as_bytes()`, `LinkError::ServerMismatch`; `Event` es lo que devuelve `Link::next_event`.
//! - `Launch { pub nonce: Nonce, pub server_pid: NonZeroU32 }`: lo que da el demonio al lanzar al hijo.
//!   Desde el acceso directo de Inicio no hay demonio que lance: no hay ni PID ni nonce (`None`).
//! - `fn start(mode, launch: Option<Launch>, connector: &dyn Connector) -> Result<Start, LinkError>`.
//! - `Connector::connect(&self, &Launch) -> Result<Box<dyn Link>, LinkError>`: con rol; exige que el
//!   servidor sea `launch.server_pid` (si no, `ServerMismatch`) y manda el nonce.
//! - `Connector::open_window(&self) -> Result<(), LinkError>`: sin rol; solo `OpenWindow` (D-92).
//! - `enum Start { Show(Box<dyn Link>), Exit }`: `Show` es lo único que enseña la ventana.

use std::num::NonZeroU32;
use std::sync::{Arc, Mutex, PoisonError};

use dayana_common::dbus_api::ApprovalWire;
use dayana_win_ui::{Connector, Event, Launch, Link, LinkError, Mode, Nonce, Start, start};

const SERVER_PID: u32 = 4242;
// En una constante, un 0 no compila.
const SERVER_NONZERO: NonZeroU32 = NonZeroU32::new(SERVER_PID).unwrap();

// Las variantes de la tubería que `start` no usa quedan para las tandas siguientes.
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
enum Call {
    // El PID del servidor esperado y el nonce recibidos.
    Connect { server_pid: u32, nonce: [u8; 32] },
    OpenWindow,
    Approve { id: u64, digest: [u8; 32] },
    Reject { id: u64 },
    SendText(String),
    NextEvent,
}

type Log = Arc<Mutex<Vec<Call>>>;

/// Doble de `Connector`: apunta cada llamada y falla donde se le pide.
struct FakeConnector {
    log: Log,
    mismatch: bool,
    open_window_fails: bool,
}

struct FakeLink {
    log: Log,
}

fn push(log: &Log, call: Call) {
    log.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(call);
}

impl Connector for FakeConnector {
    fn connect(&self, launch: &Launch) -> Result<Box<dyn Link>, LinkError> {
        push(
            &self.log,
            Call::Connect {
                server_pid: launch.server_pid.get(),
                nonce: *launch.nonce.as_bytes(),
            },
        );
        if self.mismatch {
            return Err(LinkError::ServerMismatch);
        }
        Ok(Box::new(FakeLink {
            log: Arc::clone(&self.log),
        }))
    }

    fn open_window(&self) -> Result<(), LinkError> {
        push(&self.log, Call::OpenWindow);
        if self.open_window_fails {
            return Err(LinkError::Closed);
        }
        Ok(())
    }
}

impl Link for FakeLink {
    // El `id` que devuelve cada llamada es el de la petición (W-06b C); aquí no importa cuál.
    fn approve(&mut self, id: u64, digest: [u8; 32]) -> Result<u64, LinkError> {
        push(&self.log, Call::Approve { id, digest });
        Ok(1)
    }
    fn reject(&mut self, id: u64) -> Result<u64, LinkError> {
        push(&self.log, Call::Reject { id });
        Ok(1)
    }
    fn send_text(&mut self, text: &str) -> Result<u64, LinkError> {
        push(&self.log, Call::SendText(text.to_owned()));
        Ok(1)
    }
    fn resume_session(&mut self, _id: i64, _text: &str) -> Result<u64, LinkError> {
        Err(LinkError::Closed)
    }
    fn reload_ui(&mut self) -> Result<u64, LinkError> {
        Err(LinkError::Closed)
    }
    fn reload_config(&mut self) -> Result<u64, LinkError> {
        Err(LinkError::Closed)
    }
    fn start_meet(&mut self, _pid: u32) -> Result<u64, LinkError> {
        Err(LinkError::Closed)
    }
    fn stop_meet(&mut self) -> Result<u64, LinkError> {
        Err(LinkError::Closed)
    }
    fn next_event(&mut self) -> Result<Event, LinkError> {
        push(&self.log, Call::NextEvent);
        // No se construye ningún `Event`: ningún caso de arranque necesita uno.
        Err(LinkError::ServerMismatch)
    }
    fn take_initial_approval(&mut self) -> Option<ApprovalWire> {
        None
    }
    fn reader(&self) -> Option<Box<dyn Link + Send>> {
        None
    }
}

fn fake() -> (FakeConnector, Log) {
    let log: Log = Arc::default();
    let connector = FakeConnector {
        log: Arc::clone(&log),
        mismatch: false,
        open_window_fails: false,
    };
    (connector, log)
}

fn calls(log: &Log) -> Vec<Call> {
    log.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

fn launch() -> Launch {
    Launch {
        nonce: Nonce::new([7; 32]),
        server_pid: SERVER_NONZERO,
    }
}

fn sudo_mode() -> Mode {
    match dayana_win_ui::parse_args([
        std::ffi::OsString::from("--sudo"),
        std::ffi::OsString::from("5"),
    ]) {
        Ok(args) => args.mode,
        Err(e) => panic!("`--sudo 5` debía analizarse: {e:?}"),
    }
}

/// W-08a: el modo de la orden de un solo uso, armado desde sus argumentos como lo lanza el demonio.
fn shell_op_mode() -> Mode {
    match dayana_win_ui::parse_args([
        std::ffi::OsString::from("--shell-op"),
        std::ffi::OsString::from("--op-handle"),
        std::ffi::OsString::from("9"),
    ]) {
        Ok(args) => args.mode,
        Err(e) => panic!("`--shell-op --op-handle 9` debía analizarse: {e:?}"),
    }
}

#[test]
fn window_with_a_launch_connects_once_and_shows() {
    let (connector, log) = fake();
    let Ok(Start::Show(mut link)) = start(Mode::Window, Some(launch()), &connector) else {
        panic!("`--window` lanzado por el demonio debía mostrar la ventana");
    };
    // Solo se conectó, con el PID esperado y el nonce recibido; nada más.
    assert_eq!(
        calls(&log),
        [Call::Connect {
            server_pid: SERVER_PID,
            nonce: [7; 32]
        }]
    );
    // El enlace que se muestra es el que dio `connect`.
    assert!(link.send_text("hola").is_ok());
    assert_eq!(calls(&log).last(), Some(&Call::SendText("hola".to_owned())));
}

#[test]
fn window_without_a_launch_only_asks_the_daemon_to_open_the_window() {
    let (connector, log) = fake();
    let started = start(Mode::Window, None, &connector);
    assert!(
        matches!(started, Ok(Start::Exit)),
        "desde Inicio no se muestra nada"
    );
    // Solo `OpenWindow`: sin conexión con rol, ni aprobar, ni enviar texto, ni leer (M1, D-92).
    assert_eq!(calls(&log), [Call::OpenWindow]);
}

#[test]
fn a_failed_open_window_returns_the_connector_error() {
    let (mut connector, log) = fake();
    connector.open_window_fails = true;
    assert!(matches!(
        start(Mode::Window, None, &connector),
        Err(LinkError::Closed)
    ));
    assert_eq!(calls(&log), [Call::OpenWindow]);
}

#[test]
fn a_server_mismatch_returns_the_error_and_shows_nothing() {
    let (mut connector, log) = fake();
    connector.mismatch = true;
    let started = start(Mode::Window, Some(launch()), &connector);
    assert!(matches!(started, Err(LinkError::ServerMismatch)));
    // Solo el intento de conexión: el doble no recibe nada más.
    assert_eq!(
        calls(&log),
        [Call::Connect {
            server_pid: SERVER_PID,
            nonce: [7; 32]
        }]
    );
}

/// W-10a: la isla lanzada por el demonio se conecta como la ventana (con su nonce y el PID esperado) y se
/// muestra; ni abre la ventana ni hace nada más con la tubería.
#[test]
fn island_with_a_launch_connects_once_and_shows() {
    let (connector, log) = fake();
    let Ok(Start::Show(mut link)) = start(Mode::Island, Some(launch()), &connector) else {
        panic!("`--island` lanzada por el demonio debía mostrarse");
    };
    assert_eq!(
        calls(&log),
        [Call::Connect {
            server_pid: SERVER_PID,
            nonce: [7; 32]
        }]
    );
    // El enlace es el que dio `connect`.
    assert!(link.send_text("hola").is_ok());
    assert_eq!(calls(&log).last(), Some(&Call::SendText("hola".to_owned())));
}

/// W-10a: sin demonio que la lance no hay isla: no muestra nada ni pide abrir la ventana.
#[test]
fn island_without_a_launch_shows_nothing_and_does_not_open_the_window() {
    let (connector, log) = fake();
    let started = start(Mode::Island, None, &connector);
    assert!(matches!(started, Ok(Start::Exit)));
    assert_eq!(calls(&log), [], "ni conectar ni `OpenWindow`");
}

#[test]
fn island_with_a_server_mismatch_returns_the_error_and_shows_nothing() {
    let (mut connector, log) = fake();
    connector.mismatch = true;
    let started = start(Mode::Island, Some(launch()), &connector);
    assert!(matches!(started, Err(LinkError::ServerMismatch)));
    assert_eq!(
        calls(&log),
        [Call::Connect {
            server_pid: SERVER_PID,
            nonce: [7; 32]
        }]
    );
}

/// W-08a: la ventana `--sudo` lanzada por el demonio se conecta como las demás.
#[test]
fn sudo_with_a_launch_connects_once_and_shows() {
    let (connector, log) = fake();
    let started = start(sudo_mode(), Some(launch()), &connector);
    assert!(matches!(started, Ok(Start::Show(_))));
    assert_eq!(
        calls(&log),
        [Call::Connect {
            server_pid: SERVER_PID,
            nonce: [7; 32]
        }]
    );
}

/// RF-05: sin el demonio que la lance, `--sudo` no muestra nada ni toca la tubería; la orden de un solo
/// uso tampoco pasa por aquí.
#[test]
fn modes_without_a_role_exit_without_calling_the_connector() {
    for (mode, launch) in [
        (sudo_mode(), None),
        (shell_op_mode(), None),
        (shell_op_mode(), Some(launch())),
    ] {
        let (connector, log) = fake();
        let started = start(mode.clone(), launch, &connector);
        assert!(matches!(started, Ok(Start::Exit)), "{mode:?}");
        assert_eq!(calls(&log), [], "{mode:?} no debía ni conectar");
    }
}

#[test]
fn the_nonce_debug_does_not_show_its_value() {
    let shown = format!("{:?}", Nonce::new([7; 32]));
    assert!(!shown.contains("7, 7"), "{shown}");
    assert!(!shown.contains('7'), "{shown}");
}
