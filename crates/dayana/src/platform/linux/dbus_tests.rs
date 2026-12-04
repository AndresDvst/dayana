//! Cableado del servicio: zbus de verdad sobre `UnixStream::pair()`, en el proceso y sin bus
//! de sesión ni del sistema (CLAUDE.md §4). La clase del emisor la fija `test_caller`.
// Este binario de pruebas no barre (`reaper::sweep`): lanzar sin el registro no le quita un
// hijo a nadie.
#![allow(clippy::disallowed_methods)]

use super::*;
use dayana_common::dbus_api::KIND_NORMAL;
use std::collections::HashMap;
use std::future::poll_fn;
use std::path::PathBuf;
use std::pin::Pin;
use std::time::Duration;

use dayana_common::dbus_api::{INTERFACE, OBJECT_PATH};
use tokio::net::UnixStream;
use zbus::export::futures_core::Stream;
use zbus::message::Type;
use zbus::object_server::Interface;
use zbus::{Message, MessageStream, OwnedVariant};

use tokio_util::sync::CancellationToken;

use crate::agent::SessionId;
use crate::daemon::QUEUE_CAP;
use crate::policy::approval::{ApprovalText, ApprovedBy, Decision, describe};
use crate::policy::risk::{Reason, Risk};
use crate::tools::{Action, CommandLine};

use crate::test_pipe::{GUID, Pipe};

const WAIT: Duration = Duration::from_secs(5);

/// `Service` con un enrutador vacío (sin red) y la clase de emisor `caller`.
fn service(caller: CallerClass) -> (Service, mpsc::Receiver<Request>, watch::Sender<TurnState>) {
    let (service, rx, state, _approvals) = service_with_approvals(caller);
    (service, rx, state)
}

/// Como `service`, y además la máquina de aprobaciones que comparte con el servicio.
fn service_with_approvals(
    caller: CallerClass,
) -> (
    Service,
    mpsc::Receiver<Request>,
    watch::Sender<TurnState>,
    Arc<Approvals>,
) {
    let (service, rx, state, approvals, _voice) = build(Some(caller));
    (service, rx, state, approvals)
}

/// Como `service`, y además lo que el servicio comparte con la voz.
fn service_with_voice(
    caller: Option<CallerClass>,
) -> (
    Service,
    mpsc::Receiver<Request>,
    watch::Sender<TurnState>,
    Arc<VoiceLink>,
) {
    let (service, rx, state, _approvals, voice) = build(caller);
    (service, rx, state, voice)
}

/// `caller` en `None` es un emisor que no se reconoce (sin credenciales en el par de sockets).
fn build(
    caller: Option<CallerClass>,
) -> (
    Service,
    mpsc::Receiver<Request>,
    watch::Sender<TurnState>,
    Arc<Approvals>,
    Arc<VoiceLink>,
) {
    let (tx, rx) = mpsc::channel(QUEUE_CAP);
    let (state_tx, state_rx) = watch::channel(TurnState::Idle);
    let approvals = Approvals::new();
    let ctx = DaemonContext {
        pid: 1,
        exe: PathBuf::from("/nonexistent/dayana"),
        sudo: SudoSlot::new(Arc::clone(&approvals)),
    };
    let router = Arc::new(Router::new(Vec::new()));
    let slot = Arc::new(TurnSlot::default());
    let voice = VoiceLink::new();
    let mut service = Service::new(ServiceInit {
        tx,
        ctx,
        state: state_rx,
        router,
        approvals: Arc::clone(&approvals),
        slot,
        shutdown: CancellationToken::new(),
        voice: Arc::clone(&voice),
        close: CloseSlot::new(),
        paths: Paths::resolve(std::path::Path::new("/nonexistent"), None, None),
        reload: mpsc::channel(1).0,
        alerts: crate::alerts::AlertStore::new(),
    });
    service.test_caller = caller;
    (service, rx, state_tx, approvals, voice)
}

/// (servidor con `service` en `OBJECT_PATH`, cliente).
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

async fn call_send_text(client: &zbus::Connection, text: &str) -> zbus::Result<Message> {
    client
        .call_method(
            None::<&str>,
            OBJECT_PATH,
            Some(INTERFACE),
            "SendText",
            &(text, false),
        )
        .await
}

#[test]
fn interface_attribute_is_the_shared_constant() {
    assert_eq!(Service::name().as_str(), INTERFACE);
}

#[tokio::test]
async fn send_text_emits_user_then_assistant_message_before_the_reply() {
    let (service, mut rx, _state) = service(CallerClass::Window);
    let (_server, client) = connect(service).await;
    // Antes de llamar, como `dayana-ui`: así se ve también el orden respecto a la respuesta.
    let mut stream = MessageStream::from(&client);
    let worker = async {
        let req = rx.recv().await.expect("petición");
        assert_eq!(req.text, "hola");
        let done = Ok((SessionId(7), "respuesta".to_owned()));
        req.reply.send(done).expect("responder");
    };
    let (reply, ()) = tokio::join!(call_send_text(&client, "hola"), worker);
    let id: u64 = reply.expect("SendText").body().deserialize().expect("u64");
    assert_eq!(id, 7);
    let mut signals = Vec::new();
    loop {
        let msg = next(&mut stream).await;
        match msg.message_type() {
            Type::Signal => {
                let member = msg.header().member().map(|m| m.to_string());
                assert_eq!(member.as_deref(), Some("Message"));
                let body: (u64, String, String) = msg.body().deserialize().expect("cuerpo");
                signals.push(body);
            }
            Type::MethodReturn => break,
            other => panic!("mensaje inesperado: {other:?}"),
        }
    }
    // Los roles son las constantes que busca `dayana-ui` (H7).
    assert_eq!(
        signals,
        [
            (7, ROLE_USER.to_owned(), "hola".to_owned()),
            (7, ROLE_ASSISTANT.to_owned(), "respuesta".to_owned()),
        ]
    );
}

#[tokio::test]
async fn send_text_from_a_caller_without_permission_never_reaches_the_queue() {
    let (service, mut rx, _state) = service(CallerClass::Island);
    let (_server, client) = connect(service).await;
    // Con plazo: si no se comprobara el emisor, la llamada esperaría a un trabajador que no hay.
    let e = tokio::time::timeout(WAIT, call_send_text(&client, "hola"))
        .await
        .expect("debía denegarse sin esperar al turno")
        .expect_err("denegado");
    assert!(
        matches!(&e, zbus::Error::FDO(f) if matches!(**f, fdo::Error::AccessDenied(_))),
        "{e:?}"
    );
    assert!(rx.try_recv().is_err(), "la petición no debía encolarse");
}

/// Nombres de las propiedades del siguiente `PropertiesChanged` de la interfaz.
async fn changed(stream: &mut MessageStream) -> Vec<String> {
    let mut names: Vec<String> = changed_props(stream).await.into_keys().collect();
    names.sort();
    names
}

/// Propiedades (con su valor) del siguiente `PropertiesChanged` de la interfaz.
async fn changed_props(stream: &mut MessageStream) -> HashMap<String, OwnedVariant> {
    loop {
        let msg = next(stream).await;
        let member = msg.header().member().map(|m| m.to_string());
        if msg.message_type() != Type::Signal || member.as_deref() != Some("PropertiesChanged") {
            continue;
        }
        let (iface, props, _invalidated): (String, HashMap<String, OwnedVariant>, Vec<String>) =
            msg.body().deserialize().expect("cuerpo");
        assert_eq!(iface, INTERFACE);
        return props;
    }
}

#[tokio::test]
async fn publisher_sends_state_on_every_change_and_providers_only_back_in_idle() {
    let (service, _rx, state) = service(CallerClass::Window);
    let watched = state.subscribe();
    let voice_rx = watch::channel(VoiceState::Idle).1;
    let (server, client) = connect(service).await;
    let iface = server
        .object_server()
        .interface::<_, Service>(OBJECT_PATH)
        .await
        .expect("interfaz");
    let mut stream = MessageStream::from(&client);
    let seen = async {
        state.send_replace(TurnState::Thinking);
        let thinking = changed(&mut stream).await;
        state.send_replace(TurnState::Idle);
        let idle = [changed(&mut stream).await, changed(&mut stream).await];
        (thinking, idle)
    };
    let (thinking, idle) = tokio::select! {
        () = publish_changes(iface, watched, voice_rx) => panic!("el publicador terminó"),
        seen = seen => seen,
    };
    assert_eq!(thinking, ["State"]);
    assert_eq!(idle, [vec!["State"], vec!["Providers"]]);
}

// ---- dos canales (F3-U07a, RF-03.4, RF-08.2) ----

async fn call_set_muted(client: &zbus::Connection, muted: bool) -> zbus::Result<Message> {
    let args = (muted,);
    let call = client.call_method(
        None::<&str>,
        OBJECT_PATH,
        Some(INTERFACE),
        "SetMuted",
        &args,
    );
    tokio::time::timeout(WAIT, call)
        .await
        .expect("SetMuted no respondió a tiempo")
}

#[tokio::test]
async fn set_muted_from_the_island_or_the_window_changes_the_watch() {
    for caller in [CallerClass::Island, CallerClass::Window] {
        let (service, _rx, _state, voice) = service_with_voice(Some(caller));
        let (_server, client) = connect(service).await;
        assert!(!*voice.muted().borrow(), "empieza sin silenciar");
        call_set_muted(&client, true)
            .await
            .unwrap_or_else(|e| panic!("{caller:?}: {e:?}"));
        assert!(
            *voice.muted().borrow(),
            "{caller:?}: debía quedar silenciada"
        );
        call_set_muted(&client, false)
            .await
            .expect("SetMuted false");
        assert!(!*voice.muted().borrow(), "{caller:?}: debía reactivarse");
    }
}

#[tokio::test]
async fn set_muted_from_the_sudo_window_or_an_unknown_sender_is_denied_and_changes_nothing() {
    for caller in [
        Some(CallerClass::SudoWindow(ApprovalId::new(7).expect("id"))),
        None,
    ] {
        let (service, _rx, _state, voice) = service_with_voice(caller);
        let (_server, client) = connect(service).await;
        let e = call_set_muted(&client, true).await.expect_err("denegado");
        assert!(is_access_denied(&e), "{caller:?}: {e:?}");
        assert!(!*voice.muted().borrow(), "{caller:?}: no debía cambiar");
    }
}

#[tokio::test]
async fn transcript_property_shows_what_the_voice_wrote() {
    let (service, _rx, _state, voice) = service_with_voice(Some(CallerClass::Window));
    let (_server, client) = connect(service).await;
    let get = |client: zbus::Connection| async move {
        let reply = client
            .call_method(
                None::<&str>,
                OBJECT_PATH,
                Some("org.freedesktop.DBus.Properties"),
                "Get",
                &(INTERFACE, "Transcript"),
            )
            .await
            .expect("Get");
        let value: OwnedVariant = reply.body().deserialize().expect("variante");
        String::try_from(value).expect("s")
    };
    assert_eq!(get(client.clone()).await, "");
    voice.set_transcript("abre el correo");
    assert_eq!(get(client).await, "abre el correo");
}

/// Plan, «Decisiones tras el RED de U07a»: la isla de F4 necesita el aviso para mostrarla.
#[tokio::test]
async fn transcript_changes_are_published_with_their_sanitized_value() {
    let (service, _rx, _state, voice) = service_with_voice(Some(CallerClass::Window));
    let (server, client) = connect(service).await;
    let iface = server
        .object_server()
        .interface::<_, Service>(OBJECT_PATH)
        .await
        .expect("interfaz");
    let mut stream = MessageStream::from(&client);
    let seen = async {
        voice.set_transcript("abre\u{202e} el correo");
        let props = changed_props(&mut stream).await;
        let names: Vec<_> = props.keys().cloned().collect();
        let value = props
            .get("Transcript")
            .expect("Transcript")
            .try_clone()
            .expect("fd");
        (names, String::try_from(value).expect("s"))
    };
    let (names, value) = tokio::select! {
        () = publish_transcript(iface, voice.transcript()) => panic!("el publicador terminó"),
        seen = seen => seen,
    };
    assert_eq!(names, ["Transcript"]);
    assert_eq!(value, "abre el correo");
}

#[tokio::test]
async fn cancel_wakes_the_voice_even_when_nobody_was_waiting() {
    let (service, _rx, _state, voice) = service_with_voice(Some(CallerClass::Island));
    let (_server, client) = connect(service).await;
    // Sin turno en curso: `Cancel()` da `false`, pero la voz se entera igualmente.
    let seen = voice.cancelled();
    let reply = client
        .call_method(None::<&str>, OBJECT_PATH, Some(INTERFACE), "Cancel", &())
        .await;
    assert!(!answered(reply), "no había turno publicado");
    assert!(
        seen.has_changed().expect("emisor vivo"),
        "Cancel() debía despertar a la voz aunque nadie esperase"
    );
}

/// M5 de la G2 de cierre de F4: cortar la voz que habla también es «detener», sin turno.
#[tokio::test]
async fn cancel_while_speaking_without_a_turn_is_true_and_wakes_the_voice() {
    let (service, _rx, _state, voice) = service_with_voice(Some(CallerClass::Window));
    let (_server, client) = connect(service).await;
    voice.set_state(VoiceState::Speaking);
    let seen = voice.cancelled();
    assert!(answered(call_cancel(&client).await), "cortó la voz");
    assert!(seen.has_changed().expect("emisor vivo"));
    // Sin hablar y sin turno, sigue siendo `false`.
    voice.set_state(VoiceState::Idle);
    assert!(!answered(call_cancel(&client).await));
}

#[tokio::test]
async fn cancel_denied_to_the_sudo_window_does_not_wake_the_voice() {
    let (service, _rx, _state, voice) = service_with_voice(Some(CallerClass::SudoWindow(
        ApprovalId::new(7).expect("id"),
    )));
    let (_server, client) = connect(service).await;
    let seen = voice.cancelled();
    let e = client
        .call_method(None::<&str>, OBJECT_PATH, Some(INTERFACE), "Cancel", &())
        .await
        .expect_err("denegado");
    assert!(is_access_denied(&e), "{e:?}");
    assert!(!seen.has_changed().expect("emisor vivo"));
}

/// TD M3: un receptor pedido después de un `Cancel()` no lo ve; el siguiente, sí.
#[tokio::test]
async fn a_cancelled_receiver_taken_after_a_cancel_does_not_see_it() {
    let (service, _rx, _state, voice) = service_with_voice(Some(CallerClass::Island));
    let (_server, client) = connect(service).await;
    let cancel = || client.call_method(None::<&str>, OBJECT_PATH, Some(INTERFACE), "Cancel", &());
    let old = voice.cancelled();
    assert!(!answered(cancel().await), "no había turno publicado");
    let fresh = voice.cancelled();
    assert!(old.has_changed().expect("vivo"), "el de antes sí lo ve");
    assert!(
        !fresh.has_changed().expect("vivo"),
        "una orden nueva no hereda un «para» viejo"
    );
    assert!(!answered(cancel().await));
    assert!(
        fresh.has_changed().expect("vivo"),
        "el siguiente Cancel() sí lo ve"
    );
}

/// P8: soltado el emisor de la voz, el publicador sigue con el del turno.
#[tokio::test]
async fn the_publisher_goes_on_with_the_turn_when_the_voice_sender_is_dropped() {
    let (service, _rx, turn) = service(CallerClass::Window);
    let voice = watch::Sender::new(VoiceState::Idle);
    let (turn_rx, voice_rx) = (turn.subscribe(), voice.subscribe());
    let (server, client) = connect(service).await;
    let iface = server
        .object_server()
        .interface::<_, Service>(OBJECT_PATH)
        .await
        .expect("interfaz");
    let mut stream = MessageStream::from(&client);
    let seen = async {
        voice.send_replace(VoiceState::Listening);
        let first = changed(&mut stream).await;
        drop(voice);
        // Deja al publicador ver el cierre antes del siguiente cambio del turno.
        tokio::task::yield_now().await;
        turn.send_replace(TurnState::Thinking);
        let thinking = changed(&mut stream).await;
        turn.send_replace(TurnState::Idle);
        let idle = (changed(&mut stream).await, changed(&mut stream).await);
        (first, thinking, idle)
    };
    let (first, thinking, idle) = tokio::select! {
        () = publish_changes(iface, turn_rx, voice_rx) => panic!("el publicador terminó"),
        seen = seen => seen,
    };
    assert_eq!(first, ["State"]);
    assert_eq!(thinking, ["State"]);
    assert_eq!(
        idle,
        (vec!["State".to_owned()], vec!["Providers".to_owned()])
    );
}

#[tokio::test]
async fn send_text_enqueues_a_text_request() {
    let (service, mut rx, _state) = service(CallerClass::Window);
    let (_server, client) = connect(service).await;
    let worker = async {
        let req = rx.recv().await.expect("petición");
        let channel = req.channel;
        let done = Ok((SessionId(1), "ok".to_owned()));
        req.reply.send(done).expect("responder");
        channel
    };
    let (_reply, channel) = tokio::join!(call_send_text(&client, "hola"), worker);
    assert_eq!(channel, TurnChannel::Text);
}

/// Un turno que acaba no pisa el estado de la voz, y `PropertiesChanged` sale con cualquiera de
/// las dos fuentes (los valores van en la propia señal).
#[tokio::test]
async fn state_is_the_combination_of_the_turn_and_the_voice() {
    let (service, _rx, turn, voice) = service_with_voice(Some(CallerClass::Window));
    let (turn_rx, voice_rx) = (turn.subscribe(), voice.state());
    let (server, client) = connect(service).await;
    let iface = server
        .object_server()
        .interface::<_, Service>(OBJECT_PATH)
        .await
        .expect("interfaz");
    let mut stream = MessageStream::from(&client);
    let state_of = |props: HashMap<String, OwnedVariant>| {
        let value = props.get("State").expect("State").try_clone().expect("fd");
        String::try_from(value).expect("s")
    };
    let seen = async {
        // La voz sola: cambia la propiedad.
        voice.set_state(VoiceState::Muted);
        let muted = state_of(changed_props(&mut stream).await);
        // El turno empieza y acaba: no pisa `Muted`.
        turn.send_replace(TurnState::Thinking);
        let thinking = state_of(changed_props(&mut stream).await);
        turn.send_replace(TurnState::Idle);
        let back = state_of(changed_props(&mut stream).await);
        let providers = changed(&mut stream).await;
        // Habla: pasa por delante de todo menos de la aprobación.
        voice.set_state(VoiceState::Speaking);
        let speaking = state_of(changed_props(&mut stream).await);
        (muted, thinking, back, providers, speaking)
    };
    let (muted, thinking, back, providers, speaking) = tokio::select! {
        () = publish_changes(iface, turn_rx, voice_rx) => panic!("el publicador terminó"),
        seen = seen => seen,
    };
    assert_eq!(muted, "muted");
    assert_eq!(thinking, "thinking");
    assert_eq!(back, "muted", "acabar el turno no debía pisar Muted");
    assert_eq!(
        providers,
        ["Providers"],
        "Providers sale al volver el turno a Idle"
    );
    assert_eq!(speaking, "speaking");
}

// ---- aprobaciones por D-Bus (F2-U05a, RF-05.4, R-15) ----

/// La propiedad `Approval` de una variante recibida, con la misma conversión que el proxy.
fn wire(value: &OwnedVariant) -> ApprovalWire {
    zbus::as_variant::deserialize_for_property(value).expect("(tsssxb)")
}

/// Texto de una aprobación `Normal` (`UnverifiedCommand`) o `Sudo`, sacado de `describe`.
fn approval_text(command: &str, why: &str, sudo: bool) -> ApprovalText {
    let action = Action::Command(CommandLine {
        command: command.to_owned(),
        why: String::new(),
    });
    let reason = if sudo {
        Reason::Sudo
    } else {
        Reason::UnverifiedCommand
    };
    describe(&action, &Risk::Confirm(reason), why).expect("el texto cabe")
}

/// Espera (con plazo) a que haya una aprobación pendiente y la devuelve.
async fn pending_view(approvals: &Approvals) -> ApprovalView {
    let mut view = approvals.watch();
    let seen = tokio::time::timeout(WAIT, view.wait_for(Option::is_some))
        .await
        .expect("no apareció ninguna aprobación")
        .expect("la vista se cerró");
    seen.clone().expect("hay vista")
}

async fn call_answer(client: &zbus::Connection, member: &str, id: u64) -> zbus::Result<Message> {
    // Con plazo: si el método entra en pánico, zbus no contesta y la prueba se colgaría.
    let args = (id,);
    let call = client.call_method(None::<&str>, OBJECT_PATH, Some(INTERFACE), member, &args);
    tokio::time::timeout(WAIT, call)
        .await
        .expect("el método no respondió a tiempo")
}

fn answered(reply: zbus::Result<Message>) -> bool {
    reply
        .expect("el método respondió")
        .body()
        .deserialize()
        .expect("bool")
}

fn is_access_denied(e: &zbus::Error) -> bool {
    matches!(e, zbus::Error::FDO(f) if matches!(**f, fdo::Error::AccessDenied(_)))
}

/// Pide una aprobación, deja que `answer` la conteste por D-Bus y devuelve la decisión.
async fn request_and_answer(
    caller: CallerClass,
    text: ApprovalText,
    member: &str,
) -> (Decision, bool) {
    let (service, _rx, _state, approvals) = service_with_approvals(caller);
    let (_server, client) = connect(service).await;
    let cancel = CancellationToken::new();
    let request = approvals.request(text, &cancel);
    let reply = async {
        let view = pending_view(&approvals).await;
        answered(call_answer(&client, member, view.id.get()).await)
    };
    tokio::time::timeout(WAIT, async { tokio::join!(request, reply) })
        .await
        .expect("la aprobación no se resolvió")
}

#[tokio::test]
async fn approve_is_served_while_send_text_is_still_pending() {
    // R-15: con `&mut self`, `Approve` esperaría al candado de escritura de `SendText`.
    let (service, mut rx, _state, approvals) = service_with_approvals(CallerClass::Window);
    let (_server, client) = connect(service).await;
    let worker = async {
        let req = rx.recv().await.expect("petición");
        let cancel = CancellationToken::new();
        let text = approval_text("ls", "", false);
        let decision = approvals.request(text, &cancel).await;
        req.reply
            .send(Ok((SessionId(1), "hecho".to_owned())))
            .expect("responder");
        decision
    };
    let approver = async {
        let view = pending_view(&approvals).await;
        answered(call_answer(&client, "Approve", view.id.get()).await)
    };
    let (sent, decision, resolved) = tokio::time::timeout(WAIT, async {
        tokio::join!(call_send_text(&client, "borra"), worker, approver)
    })
    .await
    .expect("Approve no se atendió mientras SendText seguía pendiente (R-15)");
    assert!(resolved, "Approve debía resolver la pendiente");
    let id: u64 = sent.expect("SendText").body().deserialize().expect("u64");
    assert_eq!(id, 1);
    assert!(matches!(
        &decision,
        Decision::Approved(granted) if granted.by() == ApprovedBy::Window
    ));
}

#[tokio::test]
async fn approve_from_the_island_reaches_approvals_with_by_island() {
    let text = approval_text("ls", "", false);
    let (decision, resolved) = request_and_answer(CallerClass::Island, text, "Approve").await;
    assert!(resolved);
    assert!(matches!(
        &decision,
        Decision::Approved(granted) if granted.by() == ApprovedBy::Island
    ));
}

#[tokio::test]
async fn approve_from_a_window_reaches_approvals_with_by_window() {
    let text = approval_text("ls", "", false);
    let (decision, resolved) = request_and_answer(CallerClass::Window, text, "Approve").await;
    assert!(resolved);
    assert!(matches!(
        &decision,
        Decision::Approved(granted) if granted.by() == ApprovedBy::Window
    ));
}

#[tokio::test]
async fn reject_from_a_window_gives_rejected() {
    let text = approval_text("ls", "", false);
    let (decision, resolved) = request_and_answer(CallerClass::Window, text, "Reject").await;
    assert!(resolved);
    assert_eq!(decision, Decision::Rejected);
}

#[tokio::test]
async fn the_sudo_window_with_its_own_id_approves_a_sudo_approval() {
    // Control positivo de la prueba siguiente. La primera aprobación tiene el id 1.
    let id = ApprovalId::new(1).expect("1 no es 0");
    let text = approval_text("sudo apt-get update", "", true);
    let (decision, resolved) =
        request_and_answer(CallerClass::SudoWindow(id), text, "Approve").await;
    assert!(resolved);
    assert!(matches!(
        &decision,
        Decision::Approved(granted) if granted.by() == ApprovedBy::SudoWindow
    ));
}

#[tokio::test]
async fn the_sudo_window_of_another_id_is_denied_and_the_pending_stays() {
    let other = ApprovalId::new(2).expect("2 no es 0");
    let (service, _rx, _state, approvals) = service_with_approvals(CallerClass::SudoWindow(other));
    let (_server, client) = connect(service).await;
    let cancel = CancellationToken::new();
    let text = approval_text("sudo apt-get update", "", true);
    let request = approvals.request(text, &cancel);
    let attempt = async {
        let before = pending_view(&approvals).await;
        assert_eq!(before.id.get(), 1);
        for member in ["Approve", "Reject"] {
            let e = call_answer(&client, member, before.id.get())
                .await
                .expect_err("una ventana de otro id no contesta");
            assert!(is_access_denied(&e), "{member}: {e:?}");
        }
        assert_eq!(approvals.watch().borrow().as_ref(), Some(&before));
        cancel.cancel();
    };
    let (decision, ()) = tokio::time::timeout(WAIT, async { tokio::join!(request, attempt) })
        .await
        .expect("la prueba no terminó");
    assert_eq!(decision, Decision::Cancelled, "nadie la había resuelto");
}

#[tokio::test]
async fn an_unrecognized_sender_cannot_approve_or_reject_and_the_pending_stays() {
    // CC-03.3: sin `test_caller`, `check_caller` hace la comprobación real; en el par de
    // sockets no hay emisor ni credenciales, como con un proceso que no se reconoce.
    let (mut service, _rx, _state, approvals) = service_with_approvals(CallerClass::Window);
    service.test_caller = None;
    let (_server, client) = connect(service).await;
    let cancel = CancellationToken::new();
    let request = approvals.request(approval_text("ls", "", false), &cancel);
    let attempt = async {
        let before = pending_view(&approvals).await;
        for member in ["Approve", "Reject"] {
            let e = call_answer(&client, member, before.id.get())
                .await
                .expect_err("un emisor no reconocido no contesta");
            assert!(is_access_denied(&e), "{member}: {e:?}");
            assert_eq!(
                approvals.watch().borrow().as_ref(),
                Some(&before),
                "{member}"
            );
        }
        cancel.cancel();
    };
    let (decision, ()) = tokio::time::timeout(WAIT, async { tokio::join!(request, attempt) })
        .await
        .expect("la prueba no terminó");
    assert_eq!(decision, Decision::Cancelled, "nadie la había aprobado");
}

// ---- F2-U11: GetSudoRequest ----

fn sudo_request() -> crate::policy::caller::SudoRequest {
    crate::policy::caller::SudoRequest::for_tests(
        &["/usr/bin/apt-get", "install", "-y", "wl-clipboard"],
        "para el portapapeles",
        &["wl-clipboard"],
    )
}

/// Un `Service` cuya ranura `sudo` ya tiene la ventana de `id` lanzada con un hijo inocuo, que
/// vive lo que viva el guard.
fn service_with_window(
    caller: CallerClass,
    id: u64,
) -> (Service, crate::policy::caller::SudoWindowGuard) {
    let (service, _rx, _state, _approvals) = service_with_approvals(caller);
    let id = ApprovalId::new(id).expect("id de prueba");
    let spawn = || std::process::Command::new("sleep").arg("2").spawn();
    let window = match service.ctx.sudo.launch(id, sudo_request(), spawn) {
        Ok(window) => window,
        Err(e) => panic!("no se pudo lanzar la ventana: {e:?}"),
    };
    (service, window)
}

#[tokio::test]
async fn get_sudo_request_gives_the_window_its_exact_command_why_and_packages() {
    let id = ApprovalId::new(1).expect("1 no es 0");
    let (service, _window) = service_with_window(CallerClass::SudoWindow(id), 1);
    let (_server, client) = connect(service).await;
    let reply = call_answer(&client, "GetSudoRequest", 1)
        .await
        .expect("la ventana de ese id puede leerla");
    let (shown, why, packages): (String, String, Vec<String>) =
        reply.body().deserialize().expect("(ssas)");
    assert_eq!(shown, "/usr/bin/apt-get install -y wl-clipboard");
    assert_eq!(why, "para el portapapeles");
    assert_eq!(packages, ["wl-clipboard"]);
}

#[tokio::test]
async fn get_sudo_request_is_denied_to_the_island_a_window_and_unknown_senders() {
    for caller in [CallerClass::Island, CallerClass::Window] {
        let (service, ..) = service_with_approvals(caller);
        let (_server, client) = connect(service).await;
        let e = call_answer(&client, "GetSudoRequest", 1)
            .await
            .expect_err("solo la ventana sudo puede leerla");
        assert!(is_access_denied(&e), "{caller:?}: {e:?}");
    }
    // CC-03.3: sin `test_caller` la comprobación es la real y aquí no hay credenciales.
    let id = ApprovalId::new(1).expect("1 no es 0");
    let (mut service, ..) = service_with_approvals(CallerClass::SudoWindow(id));
    service.test_caller = None;
    let (_server, client) = connect(service).await;
    let e = call_answer(&client, "GetSudoRequest", 1)
        .await
        .expect_err("un emisor sin reconocer no la lee");
    assert!(is_access_denied(&e), "{e:?}");
}

#[tokio::test]
async fn get_sudo_request_is_denied_when_the_window_asks_for_another_id() {
    // La ventana del id 2 pide lo del 1, y la del 1 pide lo del 2 (que ni existe): siempre
    // `AccessDenied`, nunca el contenido ajeno ni un error que delate qué ids existen.
    for (own, asked) in [(2, 1), (1, 2)] {
        let own = ApprovalId::new(own).expect("id de prueba");
        let (service, _window) = service_with_window(CallerClass::SudoWindow(own), 1);
        let (_server, client) = connect(service).await;
        let e = call_answer(&client, "GetSudoRequest", asked)
            .await
            .expect_err("una ventana ajena no la lee");
        assert!(
            is_access_denied(&e),
            "propia {own:?}, pedida {asked}: {e:?}"
        );
    }
}

#[tokio::test]
async fn get_sudo_request_with_id_0_is_not_a_request() {
    let id = ApprovalId::new(1).expect("1 no es 0");
    let (service, _window) = service_with_window(CallerClass::SudoWindow(id), 1);
    let (_server, client) = connect(service).await;
    let e = call_answer(&client, "GetSudoRequest", 0)
        .await
        .expect_err("el id 0 no existe");
    assert!(
        matches!(&e, zbus::Error::FDO(f) if matches!(**f, fdo::Error::InvalidArgs(_) | fdo::Error::AccessDenied(_))),
        "{e:?}"
    );
}

#[tokio::test]
async fn approve_from_the_island_on_a_sudo_approval_changes_nothing() {
    // SEC M5: el `by` lo pone el demonio según el emisor; la Isla no puede aprobar un `sudo`.
    let (service, _rx, _state, approvals) = service_with_approvals(CallerClass::Island);
    let (_server, client) = connect(service).await;
    let cancel = CancellationToken::new();
    let text = approval_text("sudo apt-get update", "", true);
    let request = approvals.request(text, &cancel);
    let attempt = async {
        let before = pending_view(&approvals).await;
        for member in ["Approve", "Reject"] {
            let resolved = answered(call_answer(&client, member, before.id.get()).await);
            assert!(!resolved, "{member} de la Isla no debía resolver un sudo");
            assert_eq!(
                approvals.watch().borrow().as_ref(),
                Some(&before),
                "{member}"
            );
        }
        cancel.cancel();
    };
    let (decision, ()) = tokio::time::timeout(WAIT, async { tokio::join!(request, attempt) })
        .await
        .expect("la prueba no terminó");
    assert_eq!(
        decision,
        Decision::Cancelled,
        "la pendiente siguió viva hasta cancelarla"
    );
}

#[tokio::test]
async fn answering_a_stale_or_zero_id_is_not_a_resolution() {
    let (service, _rx, _state, approvals) = service_with_approvals(CallerClass::Window);
    let (_server, client) = connect(service).await;
    // Sin ninguna pendiente: `false`, no un error (la ventana dirá «caducó»).
    assert!(!answered(call_answer(&client, "Approve", 41).await));
    // El 0 es «ninguna»: nunca es un id real.
    let e = call_answer(&client, "Approve", 0).await.expect_err("id 0");
    assert!(
        matches!(&e, zbus::Error::FDO(f) if matches!(**f, fdo::Error::InvalidArgs(_))),
        "{e:?}"
    );
    assert!(approvals.watch().borrow().is_none());
}

#[tokio::test]
async fn approval_property_changes_are_emitted_on_request_and_on_resolve() {
    let (service, _rx, _state, approvals) = service_with_approvals(CallerClass::Window);
    let watched = approvals.watch();
    let (server, client) = connect(service).await;
    let iface = server
        .object_server()
        .interface::<_, Service>(OBJECT_PATH)
        .await
        .expect("interfaz");
    let mut stream = MessageStream::from(&client);
    let cancel = CancellationToken::new();
    let request = approvals.request(approval_text("ls", "", false), &cancel);
    let seen = async {
        let mut asked = changed_props(&mut stream).await;
        let shown = wire(&asked.remove("Approval").expect("la propiedad Approval"));
        assert!(asked.is_empty(), "solo Approval cambió: {asked:?}");
        assert_eq!(shown.id, 1);
        assert_eq!(shown.kind, KIND_NORMAL);
        assert_eq!(shown.title, "Ejecutar un comando");
        assert!(
            shown.voice_ok,
            "un comando sí se contesta por voz: {shown:?}"
        );
        assert!(shown.detail.contains("ls"), "{shown:?}");
        assert!(shown.expires_at > 0, "expires_at es tiempo Unix: {shown:?}");
        assert!(answered(call_answer(&client, "Approve", shown.id).await));
        let mut resolved = changed_props(&mut stream).await;
        let none = wire(&resolved.remove("Approval").expect("la propiedad Approval"));
        assert_eq!(none, ApprovalWire::default());
    };
    tokio::select! {
        () = publish_approval(iface, watched) => panic!("el publicador terminó"),
        (_, ()) = async { tokio::join!(request, seen) } => {},
        () = tokio::time::sleep(WAIT) => panic!("no llegaron los dos PropertiesChanged"),
    }
}

/// La propiedad `Approval` leída con `Get`, como la lee la ventana al conectarse.
async fn get_approval(client: &zbus::Connection) -> ApprovalWire {
    let reply = client
        .call_method(
            None::<&str>,
            OBJECT_PATH,
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &(INTERFACE, "Approval"),
        )
        .await
        .expect("Get Approval");
    let value: OwnedVariant = reply.body().deserialize().expect("variante");
    wire(&value)
}

/// MB-15v (CC-11.10): un envío de correo real sale por `Approval` con `voice_ok = false`, para que
/// la ventana y la isla no prometan «sí» / «no» por voz; un comando, con `true`.
#[tokio::test]
async fn the_approval_property_says_a_mail_cannot_be_answered_by_voice_and_a_command_can() {
    let mail = Action::Gmail(crate::tools::GmailAction::Send(
        crate::tools::Mail::for_test(&["ana@ejemplo.com"], &[], "Asunto", "Cuerpo"),
    ));
    // El mismo riesgo que le da `classify` a Gmail (policy/risk.rs).
    let mail = describe(&mail, &Risk::Confirm(Reason::External), "").expect("el texto cabe");
    for (text, voice_ok) in [
        (mail, false),
        (approval_text("ls", "", false), true),
        // CC-13.6 (R10): `/`, `~` y `-` no suenan en Piper.
        (approval_text("rm -rf ~/x", "", false), false),
    ] {
        let (service, _rx, _state, approvals) = service_with_approvals(CallerClass::Window);
        let (_server, client) = connect(service).await;
        let cancel = CancellationToken::new();
        let request = approvals.request(text, &cancel);
        let read = async {
            pending_view(&approvals).await;
            let shown = get_approval(&client).await;
            assert_eq!(shown.kind, KIND_NORMAL, "{shown:?}");
            assert_eq!(shown.voice_ok, voice_ok, "{shown:?}");
            cancel.cancel();
        };
        tokio::time::timeout(WAIT, async { tokio::join!(request, read) })
            .await
            .expect("la prueba no terminó");
    }
}

#[tokio::test]
async fn a_detail_of_about_9_5_kb_crosses_the_approval_property_whole() {
    // G2 de F2-U04: ni D-Bus ni la propiedad recortan la parte del demonio (A1).
    let (service, _rx, _state, approvals) = service_with_approvals(CallerClass::Window);
    let (_server, client) = connect(service).await;
    let cancel = CancellationToken::new();
    // 8 KiB de acción (el tope) más 300 caracteres de `why` de 2 bytes cada uno.
    let command = "a".repeat(8 * 1024 - "Comando: ".len());
    let text = approval_text(&command, &"ñ".repeat(300), false);
    assert!(text.detail().len() > 8 * 1024, "{}", text.detail().len());
    let expected = text.detail().to_owned();
    let request = approvals.request(text, &cancel);
    let read = async {
        pending_view(&approvals).await;
        let shown = get_approval(&client).await;
        assert_eq!(shown.detail, expected, "el detalle debía llegar entero");
        assert_eq!(shown.detail.len(), expected.len());
        cancel.cancel();
    };
    tokio::time::timeout(WAIT, async { tokio::join!(request, read) })
        .await
        .expect("la prueba no terminó");
}

#[tokio::test]
async fn message_goes_only_to_the_sender_of_send_text() {
    let (service, mut rx, _state) = service(CallerClass::Window);
    let (_server, client) = connect(service).await;
    let mut stream = MessageStream::from(&client);
    // Llamada con emisor: la conexión de prueba no tiene bus que le dé nombre único.
    let call = Message::method_call(OBJECT_PATH, "SendText")
        .interface(INTERFACE)
        .sender(":1.77")
        .build(&("hola", false))
        .expect("mensaje");
    let worker = async {
        let req = rx.recv().await.expect("petición");
        req.reply
            .send(Ok((SessionId(3), "hecha".to_owned())))
            .expect("responder");
    };
    let (sent, ()) = tokio::join!(client.send(&call), worker);
    sent.expect("enviar");
    for _ in 0..2 {
        let msg = next(&mut stream).await;
        assert_eq!(msg.message_type(), Type::Signal);
        let destination = msg.header().destination().map(|d| d.to_string());
        assert_eq!(destination.as_deref(), Some(":1.77"), "Message sin destino");
    }
}

// ---- cancelación (F2-U05b, RF-08.1, ADR-20) ----

/// Un `Cancel()` con plazo: si el método entra en pánico, zbus no contesta.
async fn call_cancel(client: &zbus::Connection) -> zbus::Result<Message> {
    let call = client.call_method(None::<&str>, OBJECT_PATH, Some(INTERFACE), "Cancel", &());
    tokio::time::timeout(WAIT, call)
        .await
        .expect("Cancel no respondió a tiempo")
}

/// Como el trabajador: publica un token como el del turno en curso y lo devuelve.
fn publish_turn(slot: &TurnSlot) -> CancellationToken {
    let token = CancellationToken::new();
    slot.publish_for_test(token.clone());
    token
}

#[tokio::test]
async fn cancel_from_the_island_or_a_window_cancels_the_running_turn() {
    for class in [CallerClass::Island, CallerClass::Window] {
        let (service, _rx, _state) = service(class);
        let slot = Arc::clone(&service.slot);
        let shutdown = service.shutdown.clone();
        let (_server, client) = connect(service).await;
        let turn = publish_turn(&slot);
        assert!(
            answered(call_cancel(&client).await),
            "{class:?}: había un turno"
        );
        assert!(turn.is_cancelled(), "{class:?}");
        // Solo el turno en curso: el cierre del demonio sigue vivo.
        assert!(!shutdown.is_cancelled(), "{class:?}");
    }
}

#[tokio::test]
async fn cancel_without_a_running_turn_is_false_and_breaks_nothing() {
    let (service, _rx, _state) = service(CallerClass::Window);
    let slot = Arc::clone(&service.slot);
    let (_server, client) = connect(service).await;
    assert!(!answered(call_cancel(&client).await));
    assert!(!slot.is_published());
    // Y se puede repetir: sigue sin ser un error.
    assert!(!answered(call_cancel(&client).await));
}

#[tokio::test]
async fn cancel_from_the_sudo_window_is_denied_and_the_turn_goes_on() {
    let id = ApprovalId::new(1).expect("1 no es 0");
    let (service, _rx, _state) = service(CallerClass::SudoWindow(id));
    let slot = Arc::clone(&service.slot);
    let (_server, client) = connect(service).await;
    let turn = publish_turn(&slot);
    let e = call_cancel(&client).await.expect_err("denegado");
    assert!(is_access_denied(&e), "{e:?}");
    assert!(!turn.is_cancelled(), "una denegación no cancela nada");
}

#[tokio::test]
async fn cancel_from_an_unrecognized_sender_is_denied_and_the_turn_goes_on() {
    // CC-03.3: sin `test_caller` la comprobación es la real y aquí no hay credenciales.
    let (mut service, _rx, _state) = service(CallerClass::Window);
    service.test_caller = None;
    let slot = Arc::clone(&service.slot);
    let (_server, client) = connect(service).await;
    let turn = publish_turn(&slot);
    let e = call_cancel(&client).await.expect_err("denegado");
    assert!(is_access_denied(&e), "{e:?}");
    assert!(!turn.is_cancelled());
}

#[tokio::test]
async fn cancel_is_served_while_send_text_is_pending_and_ends_that_turn() {
    // R-15, igual que `Approve`: con `&mut self` esperaría al candado de `SendText`.
    let (service, mut rx, _state) = service(CallerClass::Window);
    let slot = Arc::clone(&service.slot);
    let (_server, client) = connect(service).await;
    let worker = async {
        let req = rx.recv().await.expect("petición");
        slot.publish_for_test(req.cancel.clone());
        req.cancel.cancelled().await;
        req.reply
            .send(Err(TurnError::Cancelled))
            .expect("responder");
    };
    let canceller = async {
        // Espera a que el turno esté publicado, como la Isla al ver `State = thinking`.
        while !slot.is_published() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        answered(call_cancel(&client).await)
    };
    let (sent, (), cancelled) = tokio::time::timeout(WAIT, async {
        tokio::join!(call_send_text(&client, "hola"), worker, canceller)
    })
    .await
    .expect("Cancel no se atendió mientras SendText seguía pendiente (R-15)");
    assert!(cancelled);
    let e = sent.expect_err("un turno cancelado no devuelve id de sesión");
    assert!(
        matches!(&e, zbus::Error::FDO(f) if matches!(**f, fdo::Error::Failed(_))),
        "{e:?}"
    );
}

#[tokio::test]
async fn when_the_sender_of_send_text_disappears_its_turn_is_cancelled() {
    let (mut service, mut rx, _state) = service(CallerClass::Window);
    // Cancelar `gone` hace de `NameOwnerChanged` del emisor (no hay bus en el par de sockets).
    let gone = CancellationToken::new();
    service.test_gone = Some(gone.clone());
    let (_server, client) = connect(service).await;
    let worker = async {
        let req = rx.recv().await.expect("petición");
        assert!(
            !req.cancel.is_cancelled(),
            "mientras el emisor siga, el turno sigue"
        );
        gone.cancel();
        tokio::time::timeout(WAIT, req.cancel.cancelled())
            .await
            .expect("al desaparecer el emisor el turno debía cancelarse");
    };
    let (sent, ()) = tokio::time::timeout(WAIT, async {
        tokio::join!(call_send_text(&client, "hola"), worker)
    })
    .await
    .expect("SendText debía terminar al cancelarse el turno");
    assert!(
        sent.is_err(),
        "no hay respuesta que dar a un emisor que ya no está"
    );
}

#[tokio::test]
async fn a_request_waiting_in_the_queue_when_shutdown_arrives_gets_closed() {
    let (service, rx, _state) = service(CallerClass::Window);
    let shutdown = service.shutdown.clone();
    let (_server, client) = connect(service).await;
    // Lo que hace el trabajador al cerrar: suelta la cola con lo que quedaba, sin responder.
    let worker = async {
        while rx.is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        shutdown.cancel();
        drop(rx);
    };
    let (sent, ()) = tokio::time::timeout(WAIT, async {
        tokio::join!(call_send_text(&client, "hola"), worker)
    })
    .await
    .expect("SendText debía terminar al cerrarse la cola");
    let e = sent.expect_err("sin respuesta del trabajador");
    // El texto de `Closed`, no el `Failed` genérico de un trabajador que muere.
    let closed = EnqueueError::Closed.to_string();
    assert!(
        matches!(&e, zbus::Error::FDO(f) if matches!(&**f, fdo::Error::Failed(m) if *m == closed)),
        "{e:?}"
    );
}

#[tokio::test]
async fn cancel_resolves_a_pending_approval_as_cancelled_and_never_authorizes_it() {
    // CC-03.3: cancelar nunca aprueba. La aprobación pendiente usa el token del turno.
    for (sudo, caller) in [(false, CallerClass::Island), (true, CallerClass::Window)] {
        let (service, _rx, _state, approvals) = service_with_approvals(caller);
        let slot = Arc::clone(&service.slot);
        let (_server, client) = connect(service).await;
        let turn = publish_turn(&slot);
        let text = approval_text(if sudo { "sudo apt-get update" } else { "ls" }, "", sudo);
        let request = approvals.request(text, &turn);
        let cancel = async {
            let before = pending_view(&approvals).await;
            assert!(answered(call_cancel(&client).await));
            before
        };
        let (decision, before) =
            tokio::time::timeout(WAIT, async { tokio::join!(request, cancel) })
                .await
                .expect("la aprobación debía resolverse al cancelar");
        assert_eq!(decision, Decision::Cancelled, "sudo={sudo}");
        assert!(approvals.watch().borrow().is_none(), "ya no hay pendiente");
        // Responder tarde a la cancelada no la revive ni autoriza nada.
        assert!(!answered(
            call_answer(&client, "Approve", before.id.get()).await
        ));
    }
}

// ---- el cierre y el emisor que desaparece ----

/// `Stream` sobre un canal: el `NameOwnerChanged` de las pruebas.
struct Events(mpsc::UnboundedReceiver<OwnerChange>);

impl Stream for Events {
    type Item = OwnerChange;

    fn poll_next(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<OwnerChange>> {
        self.0.poll_recv(cx)
    }
}

fn change(name: &str, new_owner: Option<&str>) -> OwnerChange {
    OwnerChange {
        name: name.to_owned(),
        new_owner: new_owner.map(str::to_owned),
    }
}

/// `true` si `wait_sender_gone` termina con estos eventos antes de 60 s de tiempo pausado.
async fn gone_after(events: Vec<OwnerChange>, close: bool) -> bool {
    let (tx, rx) = mpsc::unbounded_channel();
    for event in events {
        tx.send(event).expect("canal abierto");
    }
    // Cerrar el canal es agotar el flujo; si no, el flujo sigue abierto y sin eventos.
    let _keep_open = (!close).then(|| tx.clone());
    drop(tx);
    tokio::time::timeout(
        Duration::from_secs(60),
        wait_sender_gone(Events(rx), ":1.77"),
    )
    .await
    .is_ok()
}

#[tokio::test(start_paused = true)]
async fn wait_sender_gone_ends_when_the_sender_loses_its_owner() {
    assert!(gone_after(vec![change(":1.77", None)], false).await);
}

#[tokio::test(start_paused = true)]
async fn wait_sender_gone_ignores_other_names_and_changes_with_a_new_owner() {
    let noise = vec![
        change(":1.78", None),
        change("io.github.andresdvst.Dayana", None),
        change(":1.77", Some(":1.99")),
    ];
    assert!(
        !gone_after(noise, false).await,
        "ninguno era la desaparición del emisor"
    );
}

#[tokio::test(start_paused = true)]
async fn wait_sender_gone_ends_on_the_matching_event_after_unrelated_ones() {
    let events = vec![change(":1.78", None), change(":1.77", None)];
    assert!(gone_after(events, false).await);
}

#[tokio::test(start_paused = true)]
async fn wait_sender_gone_does_not_cancel_when_the_stream_just_ends() {
    // El flujo agotado es un bus caído, que ya trata `main`; no equivale a «el emisor se fue».
    assert!(!gone_after(vec![], true).await);
}

// ---- límite de avisos de denegación (SEC B1 de F2-U05a) ----

fn at(base: Instant, secs: u64) -> Instant {
    base + Duration::from_secs(secs)
}

/// Una denegación del mismo emisor y método: lo que miden las pruebas del ritmo.
fn deny(limiter: &mut DenyLimiter, now: Instant) -> DenyWarn {
    limiter.check(now, Some(1), Method::Cancel)
}

/// Cuántas suprimidas resume `warn`, o `None` si no es un resumen.
fn summarized(warn: &DenyWarn) -> Option<u32> {
    match warn {
        DenyWarn::Summary(s) => Some(s.count),
        DenyWarn::Log | DenyWarn::Skip => None,
    }
}

#[test]
fn deny_limiter_logs_the_first_n_and_skips_the_rest_of_the_window() {
    assert_eq!(DENY_WARN_PER_WINDOW, 5);
    assert_eq!(DENY_WARN_WINDOW, Duration::from_secs(60));
    let base = Instant::now();
    let mut limiter = DenyLimiter::default();
    for i in 0..DENY_WARN_PER_WINDOW {
        assert_eq!(
            deny(&mut limiter, at(base, u64::from(i))),
            DenyWarn::Log,
            "{i}"
        );
    }
    for i in 0..100 {
        assert_eq!(
            deny(&mut limiter, at(base, 10 + i % 40)),
            DenyWarn::Skip,
            "{i}"
        );
    }
}

#[test]
fn deny_limiter_summarizes_the_suppressed_ones_when_the_next_window_opens() {
    let base = Instant::now();
    let mut limiter = DenyLimiter::default();
    for _ in 0..DENY_WARN_PER_WINDOW + 7 {
        deny(&mut limiter, base);
    }
    assert_eq!(summarized(&deny(&mut limiter, at(base, 60))), Some(7));
    // La denegación del resumen es la primera de la ventana nueva: caben N - 1 más.
    for i in 1..DENY_WARN_PER_WINDOW {
        assert_eq!(deny(&mut limiter, at(base, 61)), DenyWarn::Log, "{i}");
    }
    assert_eq!(deny(&mut limiter, at(base, 62)), DenyWarn::Skip);
    // Y el resumen no se repite: lo suprimido ya se contó.
    assert_eq!(summarized(&deny(&mut limiter, at(base, 121))), Some(1));
}

#[test]
fn deny_limiter_does_not_summarize_a_window_with_nothing_suppressed() {
    let base = Instant::now();
    let mut limiter = DenyLimiter::default();
    for _ in 0..DENY_WARN_PER_WINDOW {
        assert_eq!(deny(&mut limiter, base), DenyWarn::Log);
    }
    assert_eq!(deny(&mut limiter, at(base, 600)), DenyWarn::Log);
    assert_eq!(limiter.take_summary(), None);
}

#[test]
fn deny_limiter_window_ends_at_60_seconds_and_not_before() {
    let base = Instant::now();
    let mut limiter = DenyLimiter::default();
    for _ in 0..DENY_WARN_PER_WINDOW {
        deny(&mut limiter, base);
    }
    assert_eq!(deny(&mut limiter, at(base, 59)), DenyWarn::Skip);
    assert_eq!(summarized(&deny(&mut limiter, at(base, 60))), Some(1));
}

#[test]
fn the_summary_lists_up_to_8_distinct_pids_and_the_methods() {
    assert_eq!(DENY_SUMMARY_LIST, 8);
    let base = Instant::now();
    let mut limiter = DenyLimiter::default();
    for _ in 0..DENY_WARN_PER_WINDOW {
        deny(&mut limiter, base);
    }
    // 12 PID distintos, cada uno dos veces, y uno sin PID; dos métodos.
    for round in 0..2 {
        for pid in 100..112 {
            let method = if pid % 2 == 0 {
                Method::Approve
            } else {
                Method::SendText
            };
            assert_eq!(
                limiter.check(base, Some(pid), method),
                DenyWarn::Skip,
                "{round}"
            );
        }
    }
    limiter.check(base, None, Method::Approve);
    let DenyWarn::Summary(s) = limiter.check(at(base, 60), Some(1), Method::Cancel) else {
        panic!("se esperaba el resumen");
    };
    assert_eq!(s.count, 25);
    let listed: Vec<Option<u32>> = (100..108).map(Some).collect();
    assert_eq!(s.pids, listed, "solo los 8 primeros distintos");
    // 4 PID que no cupieron × 2 rondas, y el que llegó sin PID.
    assert_eq!(s.unlisted, 9);
    assert_eq!(s.methods, [Method::Approve, Method::SendText]);
    let text = s.to_string();
    assert!(text.contains("se suprimieron 25"), "{text}");
    assert!(
        text.contains("PID: 100, 101, 102, 103, 104, 105, 106, 107 y 9 más"),
        "{text}"
    );
    assert!(text.contains("métodos: Approve, SendText"), "{text}");
    assert!(!text.contains("108"), "{text}");
}

#[test]
fn the_shell_owner_warns_once_per_change_of_reason_and_pid() {
    // SF 3: un falso dueño insistente no llena el registro; un cambio sí vuelve a avisar.
    let mut last = None;
    assert!(first_change(&mut last, ("no es gnome-shell", Some(7))));
    assert!(!first_change(&mut last, ("no es gnome-shell", Some(7))));
    assert!(
        first_change(&mut last, ("no es gnome-shell", Some(8))),
        "otro PID"
    );
    assert!(
        first_change(&mut last, ("otro usuario", Some(8))),
        "otro motivo"
    );
    assert!(first_change(&mut last, ("verificado", Some(8))));
    assert!(
        first_change(&mut last, ("otro usuario", Some(8))),
        "vuelve tras verificar"
    );
}

#[test]
fn deny_warning_gives_the_line_then_nothing_then_the_line_with_the_summary() {
    let base = Instant::now();
    let mut limiter = DenyLimiter::default();
    let first = deny_warning(
        &mut limiter,
        base,
        Some(42),
        Method::Approve,
        "emisor no reconocido",
    );
    let first = first.expect("el primero se registra");
    assert!(first.contains("PID 42"), "{first}");
    assert!(first.contains("Approve"), "{first}");
    assert!(first.contains("emisor no reconocido"), "{first}");
    for _ in 1..DENY_WARN_PER_WINDOW {
        assert!(deny_warning(&mut limiter, base, Some(42), Method::Approve, "x").is_some());
    }
    assert_eq!(
        deny_warning(&mut limiter, base, None, Method::Cancel, "x"),
        None
    );
    let next = deny_warning(
        &mut limiter,
        at(base, 60),
        Some(7),
        Method::Reject,
        "motivo",
    );
    let next = next.expect("al abrirse la ventana se registra con el resumen");
    assert!(next.contains("PID 7"), "{next}");
    assert!(next.contains("se suprimieron 1"), "{next}");
    assert!(next.contains("PID: desconocido"), "{next}");
    assert!(next.contains("métodos: Cancel"), "{next}");
}

#[tokio::test]
async fn denied_calls_go_through_the_limiter_and_the_close_flushes_its_summary() {
    // Sin `test_caller`, la comprobación es la real y aquí deniega («mensaje sin emisor»).
    let (mut service, _rx, _state) = service(CallerClass::Window);
    service.test_caller = None;
    let (server, client) = connect(service).await;
    let iface = server
        .object_server()
        .interface::<_, Service>(OBJECT_PATH)
        .await
        .expect("interfaz");
    for _ in 0..DENY_WARN_PER_WINDOW {
        let e = call_cancel(&client).await.expect_err("denegado");
        assert!(is_access_denied(&e), "{e:?}");
    }
    assert_eq!(
        iface.get().await.take_deny_summary(),
        None,
        "aún no hay suprimidos"
    );
    for _ in 0..3 {
        call_cancel(&client).await.expect_err("denegado");
    }
    let summary = iface.get().await.take_deny_summary();
    let summary = summary.expect("las 3 de más debían quedar en el limitador");
    assert!(summary.contains("se suprimieron 3"), "{summary}");
    assert!(summary.contains("métodos: Cancel"), "{summary}");
    // Volcado una vez: no se repite.
    assert_eq!(iface.get().await.take_deny_summary(), None);
}
