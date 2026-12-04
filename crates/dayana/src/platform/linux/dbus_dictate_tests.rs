//! PN4b (RF-02.1, RF-05.4, CC-13.7, ADR-61): `Dictate() -> s` por D-Bus. zbus de verdad sobre
//! `UnixStream::pair()` (`crate::test_pipe`), sin bus; la clase del emisor la fija `test_caller` y la
//! desaparición de quien llama, `test_gone`. El controlador de voz lo hace la propia prueba, con
//! `VoiceLink::dictations()` y `take_dictation()`. Se declara desde `dbus.rs`.
//!
//! CONTRATO que fijan estas pruebas (para `gan-generator`):
//! - Solo `Window`; `Island`, `Terminal`, `SudoWindow` y un mensaje sin emisor, `AccessDenied`, lo
//!   primero que se mira (`check_caller`). Una llamada rechazada no publica ni ocupa el hueco.
//! - `VoiceLink::request_dictation()` toma el hueco y publica la petición en `dictations()`. Un
//!   dictado a la vez: el segundo, `Err(Busy)` hasta `finish_dictation()`. Sin controlador de voz
//!   suscrito no publica nada y da `Err(Unavailable)`; el hueco queda libre. `take_dictation()` da la
//!   petición una sola vez. `cancel_dictation()` despierta a `dictation_cancels()`.
//! - Con la voz en `Off`, `NotSupported` y no se publica nada. El resto del estado (Meet, aprobación,
//!   turno...) lo decide el bucle de voz, que contesta `Busy`: no se repite aquí.
//! - Contestación del controlador: `Ok(texto)` es la respuesta de la llamada; sin texto, un error
//!   distinto por motivo (TD M2): `Busy`, `LimitsExceeded`; `NothingHeard`, `TimedOut`; `Cancelled`,
//!   `Disconnected`; `Unavailable`, `NotSupported`; `Failed`, `Failed`. Un segundo `Dictate` con otro
//!   en marcha, `LimitsExceeded`.
//! - Si quien llamó se va (`sender_gone`), se llama a `cancel_dictation()`: el controlador corta la
//!   escucha y suelta el Whisper.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use dayana_common::dbus_api::{INTERFACE, OBJECT_PATH};
use dayana_common::paths::Paths;
use tokio::net::UnixStream;
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;
use zbus::Message;
use zbus::fdo;

use super::{CloseSlot, ReloadRequest, Service, ServiceInit};
use crate::alerts::AlertStore;
use crate::daemon::{DictationSlot, QUEUE_CAP, TurnSlot, TurnState, VoiceLink, VoiceState};
use crate::policy::approval::{ApprovalId, Approvals};
use crate::policy::caller::{CallerClass, DaemonContext, SudoSlot};
use crate::providers::Router;
use crate::test_pipe::{GUID, Pipe};
use crate::voice::voice_loop::DictateError;

const WAIT: Duration = Duration::from_secs(5);

struct Fx {
    _dir: tempfile::TempDir,
    voice: Arc<VoiceLink>,
    _turn: watch::Sender<TurnState>,
    _reload: mpsc::Receiver<ReloadRequest>,
}

impl Fx {
    /// Un `Service` sin controlador de voz suscrito: `subscribe` lo hace la prueba que lo necesite.
    fn new() -> (Fx, Service) {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = Paths::resolve(
            dir.path(),
            Some(dir.path().as_os_str()),
            Some(dir.path().as_os_str()),
        );
        let (tx, _queue) = mpsc::channel(QUEUE_CAP);
        let approvals = Approvals::new();
        let (reload, reload_rx) = mpsc::channel(1);
        let (turn, turn_rx) = watch::channel(TurnState::Idle);
        let voice = VoiceLink::new();
        let service = Service::new(ServiceInit {
            tx,
            ctx: DaemonContext {
                pid: 1,
                exe: PathBuf::from("/nonexistent/dayana"),
                sudo: SudoSlot::new(Arc::clone(&approvals)),
            },
            state: turn_rx,
            router: Arc::new(Router::new(Vec::new())),
            approvals,
            slot: Arc::new(TurnSlot::default()),
            shutdown: CancellationToken::new(),
            voice: Arc::clone(&voice),
            close: CloseSlot::new(),
            paths,
            reload,
            alerts: AlertStore::new(),
        });
        let fx = Fx {
            _dir: dir,
            voice,
            _turn: turn,
            _reload: reload_rx,
        };
        (fx, service)
    }

    fn window() -> (Fx, Service) {
        let (fx, mut service) = Fx::new();
        service.test_caller = Some(CallerClass::Window);
        (fx, service)
    }

    /// El controlador de voz (de mentira) suscrito a las peticiones.
    fn subscribe(&self) -> watch::Receiver<Option<DictationSlot>> {
        self.voice.dictations()
    }
}

async fn connect(service: Service) -> (zbus::Connection, zbus::Connection) {
    let (a, b) = UnixStream::pair().expect("par de sockets");
    let server = zbus::connection::Builder::authenticated_socket(Pipe(a), GUID)
        .serve_at(OBJECT_PATH, service)
        .build();
    let client = zbus::connection::Builder::authenticated_socket(Pipe(b), GUID).build();
    tokio::try_join!(server, client).expect("conexiones")
}

async fn dictate(client: &zbus::Connection) -> zbus::Result<String> {
    let call = client.call_method(None::<&str>, OBJECT_PATH, Some(INTERFACE), "Dictate", &());
    let msg: Message = tokio::time::timeout(WAIT, call)
        .await
        .expect("Dictate no respondió a tiempo")?;
    Ok(msg.body().deserialize().expect("s"))
}

/// El controlador de mentira espera la petición y la recoge, como `take_dictation` en el real.
async fn next_dictation(
    requests: &mut watch::Receiver<Option<DictationSlot>>,
    voice: &VoiceLink,
) -> DictationSlot {
    tokio::time::timeout(WAIT, async {
        loop {
            requests.changed().await.expect("canal vivo");
            if let Some(slot) = voice.take_dictation() {
                return slot;
            }
        }
    })
    .await
    .expect("la petición de dictado debía publicarse")
}

fn is_denied(e: &zbus::Error) -> bool {
    matches!(e, zbus::Error::FDO(f) if matches!(**f, fdo::Error::AccessDenied(_)))
}
fn is_limits(e: &zbus::Error) -> bool {
    matches!(e, zbus::Error::FDO(f) if matches!(**f, fdo::Error::LimitsExceeded(_)))
}
fn is_unavailable(e: &zbus::Error) -> bool {
    matches!(e, zbus::Error::FDO(f) if matches!(**f, fdo::Error::NotSupported(_)))
}

/// No se publicó nada (con la voz en `Off` el hueco ya no se puede volver a pedir).
fn unpublished(fx: &Fx, requests: &watch::Receiver<Option<DictationSlot>>, what: &str) {
    assert!(
        !requests.has_changed().expect("canal vivo"),
        "{what}: se publicó una petición"
    );
    assert!(
        fx.voice.take_dictation().is_none(),
        "{what}: quedó una petición"
    );
}

/// Nada se publicó y el hueco sigue libre (una llamada rechazada no deja huella).
fn untouched(fx: &Fx, requests: &watch::Receiver<Option<DictationSlot>>, what: &str) {
    assert!(
        !requests.has_changed().expect("canal vivo"),
        "{what}: se publicó una petición"
    );
    assert!(
        fx.voice.request_dictation().is_ok(),
        "{what}: el hueco quedó ocupado"
    );
    fx.voice.finish_dictation();
}

// ---- el hueco de dictado en `VoiceLink` ----

#[tokio::test]
async fn the_link_gives_one_dictation_slot_at_a_time_and_hands_the_request_over_once() {
    let link = VoiceLink::new();
    let mut requests = link.dictations();
    let mut answer = link.request_dictation().expect("hueco libre");
    assert!(requests.has_changed().expect("canal vivo"));
    assert!(matches!(link.request_dictation(), Err(DictateError::Busy)));
    let slot = next_dictation(&mut requests, &link).await;
    assert!(link.take_dictation().is_none(), "se entrega una sola vez");
    slot.send(Ok("hola".into())).expect("quien llamó espera");
    assert_eq!(answer.try_recv().expect("respuesta"), Ok("hola".into()));
    // Contestado no es libre: lo libera el controlador.
    assert!(matches!(link.request_dictation(), Err(DictateError::Busy)));
    link.finish_dictation();
    link.finish_dictation(); // liberar dos veces no rompe nada
    assert!(link.request_dictation().is_ok());
}

#[test]
fn without_a_voice_controller_a_dictation_is_not_published_and_the_slot_stays_free() {
    let link = VoiceLink::new();
    assert!(matches!(
        link.request_dictation(),
        Err(DictateError::Unavailable)
    ));
    assert!(link.take_dictation().is_none());
    let _controller = link.dictations();
    assert!(
        link.request_dictation().is_ok(),
        "el fallo no ocupó el hueco"
    );
}

#[tokio::test]
async fn cancelling_a_dictation_wakes_the_controller() {
    let link = VoiceLink::new();
    let cancels = link.dictation_cancels();
    assert!(!cancels.has_changed().expect("canal vivo"));
    link.cancel_dictation();
    assert!(cancels.has_changed().expect("canal vivo"));
}

// ---- quién llama ----

#[tokio::test]
async fn dictate_is_only_for_the_window() {
    for caller in [
        None,
        Some(CallerClass::Island),
        Some(CallerClass::Terminal),
        Some(CallerClass::SudoWindow(ApprovalId::new(7).expect("id"))),
    ] {
        let (fx, mut service) = Fx::new();
        service.test_caller = caller;
        let requests = fx.subscribe();
        let (_server, client) = connect(service).await;
        let e = dictate(&client).await.expect_err("debe denegarse");
        assert!(is_denied(&e), "{caller:?}: {e}");
        untouched(&fx, &requests, &format!("{caller:?}"));
    }
}

#[tokio::test]
async fn the_window_gets_the_dictated_text() {
    let (fx, service) = Fx::window();
    let mut requests = fx.subscribe();
    let (_server, client) = connect(service).await;
    let controller = async {
        let slot = next_dictation(&mut requests, &fx.voice).await;
        slot.send(Ok("escribe a Ana".into())).expect("espera");
    };
    let (text, ()) = tokio::join!(dictate(&client), controller);
    assert_eq!(text.expect("texto"), "escribe a Ana");
}

// ---- estado y errores ----

#[tokio::test]
async fn dictate_busy_is_limits_exceeded() {
    // El bucle de voz contesta `Busy` (Meet, aprobación, turno...).
    let (fx, service) = Fx::window();
    let mut requests = fx.subscribe();
    let (_server, client) = connect(service).await;
    let controller = async {
        let slot = next_dictation(&mut requests, &fx.voice).await;
        slot.send(Err(DictateError::Busy)).expect("espera");
    };
    let (r, ()) = tokio::join!(dictate(&client), controller);
    assert!(is_limits(&r.expect_err("ocupada")));

    // Otro `Dictate` con uno en marcha.
    let (fx, service) = Fx::window();
    let mut requests = fx.subscribe();
    let (_server, client) = connect(service).await;
    let first = tokio::spawn({
        let client = client.clone();
        async move { dictate(&client).await }
    });
    let slot = next_dictation(&mut requests, &fx.voice).await;
    let e = dictate(&client).await.expect_err("segundo");
    assert!(is_limits(&e), "{e}");
    slot.send(Ok("uno".into())).expect("espera");
    assert_eq!(first.await.expect("tarea").expect("texto"), "uno");
    // El hueco lo libera el controlador, no la llamada; tras liberarlo, otra vale.
    fx.voice.finish_dictation();
    let controller = async {
        let slot = next_dictation(&mut requests, &fx.voice).await;
        slot.send(Ok("dos".into())).expect("espera");
    };
    let (r, ()) = tokio::join!(dictate(&client), controller);
    assert_eq!(r.expect("texto"), "dos");
}

/// TD M2: la ventana distingue cada motivo por la variante del error, sin mirar su texto.
#[tokio::test]
async fn a_dictation_that_gives_no_text_fails_with_its_own_error_name() {
    let names = |e: &zbus::Error| match e {
        zbus::Error::FDO(f) => match **f {
            fdo::Error::LimitsExceeded(_) => "LimitsExceeded",
            fdo::Error::TimedOut(_) => "TimedOut",
            fdo::Error::Disconnected(_) => "Disconnected",
            fdo::Error::NotSupported(_) => "NotSupported",
            fdo::Error::Failed(_) => "Failed",
            fdo::Error::NoMemory(_) => "NoMemory",
            _ => "otro",
        },
        _ => "no FDO",
    };
    for (why, want) in [
        (DictateError::Busy, "LimitsExceeded"),
        (DictateError::NothingHeard, "TimedOut"),
        (DictateError::Cancelled, "Disconnected"),
        (DictateError::Unavailable, "NotSupported"),
        (DictateError::Failed, "Failed"),
        (DictateError::NoMemory, "NoMemory"),
    ] {
        let (fx, service) = Fx::window();
        let mut requests = fx.subscribe();
        let (_server, client) = connect(service).await;
        let controller = async {
            let slot = next_dictation(&mut requests, &fx.voice).await;
            slot.send(Err(why)).expect("espera");
        };
        let (r, ()) = tokio::join!(dictate(&client), controller);
        let e = r.expect_err("sin texto");
        assert_eq!(names(&e), want, "{why:?}: {e}");
    }
}

#[tokio::test]
async fn dictate_with_voice_off_is_unavailable() {
    // Voz caída, con el controlador todavía suscrito.
    let (fx, service) = Fx::window();
    let requests = fx.subscribe();
    fx.voice.set_state_for_test(VoiceState::Off);
    let (_server, client) = connect(service).await;
    let e = dictate(&client).await.expect_err("sin voz");
    assert!(is_unavailable(&e), "{e}");
    unpublished(&fx, &requests, "voz apagada");

    // Sin controlador de voz: no se publica nada ni se queda esperando.
    let (fx, service) = Fx::window();
    let (_server, client) = connect(service).await;
    let e = dictate(&client).await.expect_err("sin controlador");
    assert!(is_unavailable(&e), "{e}");
    let _controller = fx.subscribe();
    assert!(
        fx.voice.request_dictation().is_ok(),
        "el hueco quedó ocupado"
    );
}

#[tokio::test]
async fn dictate_caller_gone_cancels_it() {
    let (fx, mut service) = Fx::window();
    let gone = CancellationToken::new();
    service.test_gone = Some(gone.clone());
    let mut requests = fx.subscribe();
    let cancels = fx.voice.dictation_cancels();
    let (_server, client) = connect(service).await;
    let controller = async {
        // La petición llegó y la ventana se va sin esperar la respuesta. La petición sigue viva: el
        // aviso viene de `cancel_dictation`, no de haberla soltado.
        let slot = next_dictation(&mut requests, &fx.voice).await;
        assert!(!cancels.has_changed().expect("canal vivo"));
        gone.cancel();
        slot
    };
    let (r, _slot) = tokio::join!(dictate(&client), controller);
    assert!(r.is_err());
    tokio::time::timeout(WAIT, async {
        while !cancels.has_changed().expect("canal vivo") {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("debía avisar al controlador de que se canceló");
}
