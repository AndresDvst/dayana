//! MB-17e-d (RF-06.1, RF-05): `Send(s texto, b nueva_sesion, t resume, s ruta, b voz_alta) -> t` por
//! D-Bus, el método único de la ventana (sustituye a `SendTextAloud`; ADR-59 de PN.5). zbus de verdad
//! sobre `UnixStream::pair()` (`crate::test_pipe`), sin bus; la clase del emisor la fija
//! `test_caller`. Se declara desde `dbus.rs` (`#[cfg(test)] #[path] mod`).
//!
//! CONTRATO (para `gan-generator`):
//! - Solo `Window` (`check_caller(Method::Send)`, lo primero): cualquier otra clase recibe
//!   `AccessDenied` y la petición no llega a la cola ni se publica nada.
//! - Hace lo mismo que `SendText` (misma cola, mismo `Message` doble, misma respuesta: el id de la
//!   sesión) y, con `aloud=true`, además publica en `VoiceLink::say_replies()` la respuesta del
//!   asistente de ESE turno.
//! - Solo se publica con el turno en `Ok` y una respuesta que no esté vacía (ni solo espacios). Un
//!   error del turno, un emisor que desaparece o una respuesta vacía no publican nada.
//! - `SendText` no publica nada nunca.

// Este binario de pruebas no barre (`reaper::sweep`): no lanza hijos.
#![allow(clippy::disallowed_methods, clippy::expect_used)]

use super::*;
use std::path::PathBuf;
use std::time::Duration;

use dayana_common::dbus_api::{INTERFACE, OBJECT_PATH};
use tokio::net::UnixStream;
use tokio_util::sync::CancellationToken;
use zbus::Message;

use crate::agent::SessionId;
use crate::daemon::QUEUE_CAP;
use crate::test_pipe::{GUID, Pipe};

const WAIT: Duration = Duration::from_secs(5);

struct Fx {
    queue: mpsc::Receiver<Request>,
    voice: Arc<VoiceLink>,
    /// Creado al montar el servicio: `has_changed` dice si algo se publicó.
    said: watch::Receiver<Option<String>>,
}

fn fx(caller: CallerClass) -> (Fx, Service) {
    let (tx, queue) = mpsc::channel(QUEUE_CAP);
    let (_state_tx, state_rx) = watch::channel(TurnState::Idle);
    let approvals = Approvals::new();
    let voice = VoiceLink::new();
    let said = voice.say_replies();
    let mut service = Service::new(ServiceInit {
        tx,
        ctx: DaemonContext {
            pid: 1,
            exe: PathBuf::from("/nonexistent/dayana"),
            sudo: SudoSlot::new(Arc::clone(&approvals)),
        },
        state: state_rx,
        router: Arc::new(Router::new(Vec::new())),
        approvals,
        slot: Arc::new(TurnSlot::default()),
        shutdown: CancellationToken::new(),
        voice: Arc::clone(&voice),
        close: CloseSlot::new(),
        paths: Paths::resolve(std::path::Path::new("/nonexistent"), None, None),
        reload: mpsc::channel(1).0,
        alerts: crate::alerts::AlertStore::new(),
    });
    service.test_caller = Some(caller);
    (Fx { queue, voice, said }, service)
}

async fn connect(service: Service) -> (zbus::Connection, zbus::Connection) {
    let (a, b) = UnixStream::pair().expect("par de sockets");
    let server = zbus::connection::Builder::authenticated_socket(Pipe(a), GUID)
        .serve_at(OBJECT_PATH, service)
        .build();
    let client = zbus::connection::Builder::authenticated_socket(Pipe(b), GUID).build();
    tokio::try_join!(server, client).expect("conexiones")
}

async fn call_send(client: &zbus::Connection, text: &str, aloud: bool) -> zbus::Result<Message> {
    // Cuerpo de `Send(s, b, t, s, b)`: `new_session=false`, `resume=0`, `path=""`, `aloud` variable.
    let body = (text, false, 0u64, "", aloud);
    let call = client.call_method(None::<&str>, OBJECT_PATH, Some(INTERFACE), "Send", &body);
    tokio::time::timeout(WAIT, call)
        .await
        .unwrap_or_else(|_| panic!("Send no respondió a tiempo"))
}

/// `SendText(s, b)` sigue para `Terminal`; no publica nada. Cuerpo de 2, no de 5.
async fn call_send_text(client: &zbus::Connection, text: &str) -> zbus::Result<Message> {
    let body = (text, false);
    let call = client.call_method(
        None::<&str>,
        OBJECT_PATH,
        Some(INTERFACE),
        "SendText",
        &body,
    );
    tokio::time::timeout(WAIT, call)
        .await
        .unwrap_or_else(|_| panic!("SendText no respondió a tiempo"))
}

/// Con plazo: si el servicio no encola, la prueba falla en vez de colgarse.
async fn next_request(queue: &mut mpsc::Receiver<Request>) -> Request {
    tokio::time::timeout(WAIT, queue.recv())
        .await
        .expect("la petición debía encolarse")
        .expect("cola cerrada")
}

fn session_of(reply: zbus::Result<Message>) -> u64 {
    reply.expect("respuesta").body().deserialize().expect("u64")
}

fn published(fx: &Fx) -> bool {
    fx.said.has_changed().expect("canal vivo")
}

#[test]
fn the_link_publishes_the_reply_to_say_and_the_last_one_wins() {
    let link = VoiceLink::new();
    let rx = link.say_replies();
    assert!(rx.borrow().is_none());
    link.say_reply("uno".into());
    link.say_reply("dos".into());
    assert_eq!(rx.borrow().as_deref(), Some("dos"));
}

/// Sin controlador de voz (voz apagada o que no arrancó) nadie la recogería: no se queda en RAM.
#[test]
fn without_a_voice_controller_the_reply_is_not_kept() {
    let link = VoiceLink::new();
    link.say_reply("uno".into());
    assert!(link.say_replies().borrow().is_none());
    // Y si el controlador se fue, tampoco.
    drop(link.say_replies());
    link.say_reply("dos".into());
    assert!(link.say_replies().borrow().is_none());
}

/// AR-02: vaciar el hueco no puede despertar al receptor. Si lo despierta, el controlador de voz
/// (que vacía en cada despertar) gira sin parar: CPU al 100 % y Piper sin tiempo.
#[tokio::test]
async fn taking_the_say_reply_does_not_wake_the_receiver_again() {
    let link = VoiceLink::new();
    let mut rx = link.say_replies();
    link.say_reply("uno".into());
    rx.changed().await.expect("canal vivo");
    assert_eq!(link.take_say_reply().as_deref(), Some("uno"));
    // El único aviso era el de «uno»: tras vaciar, el receptor se pone al día con el mismo vaciado.
    // Vaciar un hueco vacío no debe avisar: si avisara, la rama `say` del controlador giraría (AR-02).
    let _ = rx.borrow_and_update();
    assert_eq!(link.take_say_reply(), None, "ya vacío");
    assert!(
        !rx.has_changed().expect("canal vivo"),
        "vaciar un hueco vacío no debe avisar"
    );
    let waited = tokio::time::timeout(Duration::from_millis(1), rx.changed()).await;
    assert!(waited.is_err(), "no debe haber otro despertar: {waited:?}");
}

#[tokio::test]
async fn a_caller_without_permission_never_queues_nor_publishes() {
    for class in [
        CallerClass::Island,
        CallerClass::Terminal,
        CallerClass::SudoWindow(ApprovalId::new(7).expect("id")),
    ] {
        let (mut fx, service) = fx(class);
        let (_server, client) = connect(service).await;
        let e = call_send(&client, "hola", true)
            .await
            .expect_err("denegado");
        assert!(
            matches!(&e, zbus::Error::FDO(f) if matches!(**f, fdo::Error::AccessDenied(_))),
            "{class:?}: {e:?}"
        );
        assert!(fx.queue.try_recv().is_err(), "{class:?}: se encoló");
        assert!(!published(&fx), "{class:?}: se publicó");
    }
}

#[tokio::test]
async fn a_good_turn_returns_the_session_and_publishes_the_answer_not_the_question() {
    let (mut fx, service) = fx(CallerClass::Window);
    let (_server, client) = connect(service).await;
    let worker = async {
        let req = next_request(&mut fx.queue).await;
        assert_eq!(req.text, "¿qué hora es?");
        req.reply
            .send(Ok((SessionId(7), "Son las tres.".to_owned())))
            .expect("responder");
    };
    let (reply, ()) = tokio::join!(call_send(&client, "¿qué hora es?", true), worker);
    assert_eq!(session_of(reply), 7);
    assert!(published(&fx));
    assert_eq!(fx.said.borrow().as_deref(), Some("Son las tres."));
}

#[tokio::test]
async fn send_text_publishes_nothing() {
    let (mut fx, service) = fx(CallerClass::Window);
    let (_server, client) = connect(service).await;
    let worker = async {
        let req = next_request(&mut fx.queue).await;
        req.reply
            .send(Ok((SessionId(7), "Son las tres.".to_owned())))
            .expect("responder");
    };
    let (reply, ()) = tokio::join!(call_send_text(&client, "hola"), worker);
    assert_eq!(session_of(reply), 7);
    assert!(!published(&fx), "SendText no habla");
    assert!(fx.voice.say_replies().borrow().is_none());
}

#[tokio::test]
async fn a_failed_turn_publishes_nothing() {
    let (mut fx, service) = fx(CallerClass::Window);
    let (_server, client) = connect(service).await;
    let worker = async {
        let req = next_request(&mut fx.queue).await;
        req.reply.send(Err(TurnError::Internal)).expect("responder");
    };
    let (reply, ()) = tokio::join!(call_send(&client, "hola", true), worker);
    assert!(reply.is_err());
    assert!(!published(&fx));
}

#[tokio::test]
async fn an_empty_answer_publishes_nothing() {
    for answer in ["", "   ", "\n\t"] {
        let (mut fx, service) = fx(CallerClass::Window);
        let (_server, client) = connect(service).await;
        let worker = async {
            let req = next_request(&mut fx.queue).await;
            req.reply
                .send(Ok((SessionId(7), answer.to_owned())))
                .expect("responder");
        };
        let (reply, ()) = tokio::join!(call_send(&client, "hola", true), worker);
        // El turno salió bien: el id llega, pero no hay nada que decir.
        assert_eq!(session_of(reply), 7, "{answer:?}");
        assert!(!published(&fx), "{answer:?}");
    }
}

#[tokio::test]
async fn a_sender_that_disappears_publishes_nothing() {
    let (mut fx, mut service) = fx(CallerClass::Window);
    let gone = CancellationToken::new();
    service.test_gone = Some(gone.clone());
    let (_server, client) = connect(service).await;
    let worker = async {
        let req = next_request(&mut fx.queue).await;
        gone.cancel();
        tokio::time::timeout(WAIT, req.cancel.cancelled())
            .await
            .expect("el turno debía cancelarse");
    };
    let (reply, ()) = tokio::join!(call_send(&client, "hola", true), worker);
    assert!(reply.is_err());
    assert!(!published(&fx));
}

/// PN2a: `SendTextAloud` se sustituyó por `Send`. Llamarlo devuelve `UnknownMethod` (zbus lo
/// traduce a `Error::FDO(UnknownMethod)`); no encola ni publica nada.
#[tokio::test]
async fn send_text_aloud_is_gone() {
    let (mut fx, service) = fx(CallerClass::Window);
    let (_server, client) = connect(service).await;
    // Cuerpo viejo de `SendTextAloud(s, b)`.
    let body = ("hola", true);
    let call = client.call_method(
        None::<&str>,
        OBJECT_PATH,
        Some(INTERFACE),
        "SendTextAloud",
        &body,
    );
    let reply = tokio::time::timeout(WAIT, call)
        .await
        .expect("SendTextAloud debe responder (con error), no colgarse");
    let e = reply.expect_err("SendTextAloud ya no existe");
    assert!(
        matches!(&e, zbus::Error::FDO(f) if matches!(**f, fdo::Error::UnknownMethod(_))),
        "el método retirado debe dar UnknownMethod: {e:?}"
    );
    assert!(fx.queue.try_recv().is_err(), "no se encola nada");
    assert!(!published(&fx), "no se publica nada");
}

/// `Send` con un cuerpo cualquiera, para las pruebas de argumentos inválidos.
async fn call_send_body(
    client: &zbus::Connection,
    text: &str,
    new_session: bool,
    resume: u64,
    path: &str,
    aloud: bool,
) -> zbus::Result<Message> {
    let body = (text, new_session, resume, path, aloud);
    let call = client.call_method(None::<&str>, OBJECT_PATH, Some(INTERFACE), "Send", &body);
    tokio::time::timeout(WAIT, call)
        .await
        .unwrap_or_else(|_| panic!("Send no respondió a tiempo"))
}

fn assert_invalid_args(reply: zbus::Result<Message>, what: &str) {
    let e = reply.expect_err(what);
    assert!(
        matches!(&e, zbus::Error::FDO(f) if matches!(**f, fdo::Error::InvalidArgs(_))),
        "{what}: se esperaba InvalidArgs, salió {e:?}"
    );
}

/// Retomar y abrir sesión nueva son excluyentes: `InvalidArgs` y nada se encola.
#[tokio::test]
async fn send_new_session_with_resume_is_invalid_args() {
    let (mut fx, service) = fx(CallerClass::Window);
    let (_server, client) = connect(service).await;
    let reply = call_send_body(&client, "hola", true, 7, "", false).await;
    assert_invalid_args(reply, "new_session + resume");
    assert!(fx.queue.try_recv().is_err(), "no se encola nada");
}

/// Un id que no cabe en `i64` no es un rowid de SQLite: `InvalidArgs` sin llegar al trabajador.
#[tokio::test]
async fn send_resume_over_i64_max_is_invalid_args() {
    let (mut fx, service) = fx(CallerClass::Window);
    let (_server, client) = connect(service).await;
    let reply = call_send_body(&client, "hola", false, u64::MAX, "", false).await;
    assert_invalid_args(reply, "resume > i64::MAX");
    assert!(fx.queue.try_recv().is_err(), "no se encola nada");
}

/// `path` es de PN4a (adjuntos): una ruta absoluta se acepta y se encola con el adjunto.
#[tokio::test]
async fn send_with_an_absolute_path_enqueues_the_attachment() {
    let (mut fx, service) = fx(CallerClass::Window);
    let (_server, client) = connect(service).await;
    let worker = async {
        let req = next_request(&mut fx.queue).await;
        assert_eq!(req.attachment.as_deref(), Some("/tmp/a.png"));
        req.reply
            .send(Ok((SessionId(1), "ok".into())))
            .expect("responder");
    };
    let (reply, ()) = tokio::join!(
        call_send_body(&client, "hola", false, 0, "/tmp/a.png", false),
        worker
    );
    reply.expect("send válido");
}

/// `Send("", ruta)` con una ruta de justo 4096 bytes: se encola sin texto y con el adjunto, y la
/// señal del usuario no sale vacía, sino «(adjunto: <nombre>)».
#[tokio::test]
async fn send_with_only_an_attachment_of_4096_bytes_signals_its_name() {
    use std::future::poll_fn;
    use std::pin::Pin;
    use zbus::export::futures_core::Stream;

    let (mut fx, service) = fx(CallerClass::Window);
    let (_server, client) = connect(service).await;
    let mut stream = zbus::MessageStream::from(&client);
    let path = format!("/{}/foto.png", "a".repeat(4096 - "//foto.png".len()));
    assert_eq!(path.len(), 4096);
    let worker = async {
        let req = next_request(&mut fx.queue).await;
        assert_eq!(req.text, "");
        assert_eq!(req.attachment.as_deref(), Some(path.as_str()));
        req.reply
            .send(Ok((SessionId(1), "ok".into())))
            .expect("responder");
    };
    let (reply, ()) = tokio::join!(call_send_body(&client, "", false, 0, &path, false), worker);
    reply.expect("send válido");
    let user = loop {
        let item = poll_fn(|cx| Pin::new(&mut stream).poll_next(cx));
        let msg = tokio::time::timeout(WAIT, item)
            .await
            .expect("la señal no llegó")
            .expect("el flujo terminó")
            .expect("mensaje ilegible");
        if msg.header().member().map(|m| m.as_str()) == Some("Message") {
            let (_, role, text): (u64, String, String) = msg.body().deserialize().expect("cuerpo");
            if role == "user" {
                break text;
            }
        }
    };
    assert_eq!(user, "(adjunto: foto.png)");
}

/// Una ruta relativa no es un adjunto válido: `InvalidArgs` y nada se encola.
#[tokio::test]
async fn send_with_a_relative_attachment_path_is_invalid_args() {
    let (mut fx, service) = fx(CallerClass::Window);
    let (_server, client) = connect(service).await;
    let reply = call_send_body(&client, "hola", false, 0, "a.png", false).await;
    assert_invalid_args(reply, "path relativo");
    assert!(fx.queue.try_recv().is_err(), "no se encola nada");
}

/// Una ruta de adjunto de más de 4096 bytes: `InvalidArgs` y nada se encola.
#[tokio::test]
async fn send_with_a_too_long_attachment_path_is_invalid_args() {
    let (mut fx, service) = fx(CallerClass::Window);
    let (_server, client) = connect(service).await;
    // 4097 bytes: uno más que el tope.
    let long = format!("/{}", "a".repeat(4096));
    let reply = call_send_body(&client, "hola", false, 0, &long, false).await;
    assert_invalid_args(reply, "path largo");
    assert!(fx.queue.try_recv().is_err(), "no se encola nada");
}

/// El trabajador no pudo retomar (`Refused`): la ventana recibe `InvalidArgs`, no `Failed`, y no
/// se publica nada.
#[tokio::test]
async fn a_refused_turn_is_invalid_args_and_publishes_nothing() {
    let (mut fx, service) = fx(CallerClass::Window);
    let (_server, client) = connect(service).await;
    let worker = async {
        let req = next_request(&mut fx.queue).await;
        assert_eq!(req.resume, Some(SessionId(7)));
        req.reply
            .send(Err(TurnError::Refused("no se puede retomar")))
            .expect("responder");
    };
    let (reply, ()) = tokio::join!(
        call_send_body(&client, "continúa", false, 7, "", true),
        worker
    );
    assert_invalid_args(reply, "Refused");
    assert!(!published(&fx));
}

/// Primero quién llama (MEDIO 5): un emisor no autorizado recibe `AccessDenied` aunque los
/// argumentos sean inválidos; no se le revela nada sobre ellos.
#[tokio::test]
async fn an_unauthorized_caller_gets_access_denied_even_with_invalid_args() {
    let (mut fx, service) = fx(CallerClass::Island);
    let (_server, client) = connect(service).await;
    let reply = call_send_body(&client, "hola", true, u64::MAX, "/x", false).await;
    let e = reply.expect_err("denegado");
    assert!(
        matches!(&e, zbus::Error::FDO(f) if matches!(**f, fdo::Error::AccessDenied(_))),
        "se esperaba AccessDenied, salió {e:?}"
    );
    assert!(fx.queue.try_recv().is_err(), "no se encola nada");
}
