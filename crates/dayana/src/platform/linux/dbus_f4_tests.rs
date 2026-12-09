//! F4-U04 (RF-07.9, ADR-14, RF-08.3): el cableado de `close_app` entre el demonio y la isla.
//! zbus de verdad sobre `UnixStream::pair()` (`crate::test_pipe`), sin bus; la clase del emisor la
//! fija `test_caller`. Se declara desde `dbus.rs` (`#[cfg(test)] #[path] mod`).
//!
//! CONTRATO que fijan estas pruebas (con los cambios de la G2 de U04):
//! - `Method::CloseAppDone` (en `policy::caller`), permitido solo para `CallerClass::Island`.
//! - `dbus::ServiceInit { tx, ctx, state, router, approvals, slot, shutdown, voice, close }` y
//!   `Service::new(ServiceInit)`: cierra el `shortcut:` de los 8 parámetros.
//! - `dbus::CloseSlot` (`dbus/close.rs`): un `Mutex<State { last_req, pending }>` con el único hueco
//!   `(req, oneshot)`, en un `Arc`. El `req` nunca es 0.
//!   - `CloseSlot::new() -> Arc<CloseSlot>`.
//!   - `async fn ask(&self, conn: &zbus::Connection, query: &str) -> ToolOutput`: toma el hueco
//!     (si está ocupado, devuelve ya un `Outcome::Error`), emite la señal `CloseAppRequested(t req,
//!     s consulta)` desde `OBJECT_PATH`, espera 3 s y libera el hueco siempre, también si se suelta
//!     el futuro.
//!   - `fn answer(&self, req: u64, outcome: u32, names: &[String]) -> bool`: `true` solo si `req` es
//!     el del hueco y `ask` aún esperaba (`tx.send(..).is_ok()`); entonces lo vacía y despierta a
//!     `ask`. Un `req` ajeno, ya usado o que llega tras el plazo: `false`, y el hueco queda como estaba.
//! - Método D-Bus `CloseAppDone(t req, u outcome, as names) -> b`: `check_caller(Method::CloseAppDone)`
//!   y luego `answer`. En la frontera se traduce a `CloseReply`: 0 `Asked` (names = [la app]),
//!   1 `NotFound`, 2 `Ambiguous` (las candidatas), 3 `Refused` (la app no aceptó cerrarse), 4
//!   `IslandFailed` y cualquier otro valor `Unknown(n)`. Los nombres vuelven al modelo: se sanean con
//!   `is_unsafe_char`, cada uno se recorta a `NAME_MAX_CHARS` y van 10 como mucho.
//! - Resultado de `ask` (un `match` exhaustivo sobre `CloseReply`): `Asked` -> `Outcome::Ok` con el
//!   nombre (o «la app» si quedó vacío); el resto -> `Outcome::Error` con su propio texto. Plazo
//!   vencido -> `Outcome::Error` y exactamente `CLOSE_LATE`, que vale también sin isla, porque la
//!   señal se emite igual y nadie contesta. No poder emitir -> `CLOSE_NO_ISLAND`. Hueco ocupado ->
//!   `Outcome::Error` con otro texto.
//! - `Executor::with_close_app(Arc<CloseSlot>, zbus::Connection)`: el ejecutor pide a la isla, y
//!   cancelar el turno da `Outcome::Cancelled` y libera el hueco. Sin él, `close_app` da
//!   `Outcome::Error` con `CLOSE_NO_ISLAND` y no lanza nada (`tests/security_callers.rs`).

//!
//! F4-U10 (D-18, ADR-31, R-42): el cableado de `ReloadConfig`. CONTRATO que fijan estas pruebas
//! (además de lo puro de `tests/dbus.rs` y `tests/security_callers.rs`):
//! - `Method::ReloadConfig` (en `policy::caller`), permitido solo para `CallerClass::Window`.
//! - `dbus::ReloadRequest` (unidad; `Debug`, `PartialEq`, `Eq`): lo que el servicio manda a `serve`,
//!   que lo convierte en `Ended::Reload`. El silencio lo lee `serve` al final del cierre, no el
//!   servicio al aceptar (M1 de la G2; lo prueba `main.rs`). `Ended` es privado de `main.rs`.
//! - `ServiceInit` gana dos campos: `paths: dayana_common::paths::Paths` (de donde lee
//!   `validate_reload_files`) y `reload: mpsc::Sender<ReloadRequest>`.
//! - Método D-Bus `ReloadConfig() -> ()`, por este orden y sin efectos antes de que todo pase:
//!   1. `check_caller(Method::ReloadConfig)`: si no es `Window`, `AccessDenied` y no se envía nada;
//!   2. ya aceptada otra: `Failed("ya hay un reinicio en marcha")`, sin bloquear;
//!   3. `validate_reload_files(&paths)`: si falla, `InvalidArgs(<Display>)` y el demonio sigue igual;
//!   4. `daemon::may_reload(combined)`: si no, `LimitsExceeded("Dayana está ocupada")`;
//!   5. marca «reiniciando», envía `ReloadRequest` con `try_send` y responde `Ok(())`. Con el canal
//!      cerrado -> `Failed("Dayana se está cerrando")`.
//!
//! F4-U11 (RF-03.4, CC-10.3, R-30, O-10): CONTRATO de los estados de la voz sin audio. En todo el
//! plan los nombres son estos:
//! - `daemon::VoiceState` gana `Deaf` y `Off`; `daemon::State` gana `Deaf` y `VoiceOff`.
//!   `dbus::state_str`: `Deaf` -> "deaf", `VoiceOff` -> "voice_off".
//! - `daemon::combined`: `Deaf` y `Off` ocupan el lugar de `Idle` (por debajo de `Muted`). El turno
//!   (`Thinking`, `Approval`) los tapa mientras dura, y al acabar vuelven. Prioridad: Approval >
//!   Speaking > Thinking > Listening > PausedLocked > Muted > Deaf > VoiceOff > Idle.
//! - `daemon::may_reload`: `Deaf` y `VoiceOff` -> `true` (no hay turno ni voz que cortar).
//! - Quién publica: `voice::voice_state(Phase::Deaf)` = `VoiceState::Deaf` (`Phase::Idle` sigue en
//!   `Idle`, así `Recovered` vuelve a "idle"). `VoiceState::Off` lo publica `Exec::stop_voice` (el
//!   hilo de audio se cayó o no se pudo relanzar) y `voice::run_branch(controller, stopped, link,
//!   alerts)` (el cuarto, de F5-U01), que publica `Off` cuando la voz no arrancó
//!   (`Err`). `serve` en `main.rs` le pasa el `VoiceLink` que ya tiene.
//! - Si solo falta el detector de «Dayana» (O-10), `serve` omite el aviso «La voz no arrancó»; el
//!   estado `voice_off` se publica igual. Eso es de `voice/start.rs` y `main.rs`, que no cubre esta
//!   unidad (los toca la sesión de F3).
//! - Sin pitido (CC-10.3): `voice_loop` ya no pide pitido al aceptar «Dayana». `Command::Beep` y
//!   `Speaker::beep` se borraron, con sus pruebas de `tests/voice_tts.rs` y del doble
//!   `FakeSpeaker`, y se cerró el `shortcut:` de `voice/tts/`.
//! - Isla: `viewFor('voice_off')` = «Voz no disponible», gris, sin botones de voz. Ventana:
//!   `state_view("voice_off")` y `state_view("deaf")` (ver `crates/dayana-ui/tests/`).
//!
//! - Tras aceptarla (M2 de la G2), `SendText` da `LimitsExceeded("Dayana se está reiniciando")`.

use std::future::poll_fn;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use dayana_common::db::Outcome;
use dayana_common::dbus_api::{INTERFACE, OBJECT_PATH};
use dayana_common::paths::Paths;
use tokio::net::UnixStream;
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;
use zbus::export::futures_core::Stream;
use zbus::fdo;
use zbus::message::Type;
use zbus::{Message, MessageStream};

use super::close::{CLOSE_LATE, NAME_MAX_CHARS};
use super::{CloseSlot, ReloadRequest, Service, ServiceInit};
use crate::agent::SessionId;
use crate::daemon::{QUEUE_CAP, Request, TurnSlot, TurnState, VoiceLink, VoiceState};
use crate::exec::ToolOutput;
use crate::exec::{Executor, RealRunner};
use crate::policy::approval::{ApprovalId, Approvals};
use crate::policy::caller::{CallerClass, DaemonContext, SudoSlot};
use crate::providers::Router;
use crate::test_pipe::{GUID, Pipe};
use crate::tools::{Action, DesktopAction};

const WAIT: Duration = Duration::from_secs(5);
/// El texto exacto del plazo vencido y de «sin isla» (arquitectura F4.3).
const NO_ISLAND: &str = "No puedo cerrar apps sin la isla de Dayana";

fn service(caller: CallerClass, close: Arc<CloseSlot>) -> Service {
    let (tx, _rx) = mpsc::channel(QUEUE_CAP);
    let (_state_tx, state) = watch::channel(TurnState::Idle);
    let approvals = Approvals::new();
    let ctx = DaemonContext {
        pid: 1,
        exe: PathBuf::from("/nonexistent/dayana"),
        sudo: SudoSlot::new(Arc::clone(&approvals)),
    };
    let mut service = Service::new(ServiceInit {
        tx,
        ctx,
        state,
        router: Arc::new(Router::new(Vec::new())),
        approvals,
        slot: Arc::new(TurnSlot::default()),
        shutdown: CancellationToken::new(),
        voice: VoiceLink::new(),
        close,
        paths: Paths::resolve(Path::new("/nonexistent"), None, None),
        reload: mpsc::channel(1).0,
        alerts: crate::alerts::AlertStore::new(),
    });
    service.test_caller = Some(caller);
    service
}

/// (servidor, cliente): el servidor emite la señal y sirve `CloseAppDone`.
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

/// La siguiente `CloseAppRequested`: (req, consulta).
async fn requested(stream: &mut MessageStream) -> (u64, String) {
    loop {
        let msg = next(stream).await;
        if msg.message_type() == Type::Signal
            && msg.header().member().map(|m| m.as_str()) == Some("CloseAppRequested")
        {
            return msg.body().deserialize().expect("(t, s)");
        }
    }
}

/// Los `outcome` de `CloseAppDone` (G2 de U04, A1).
const ASKED: u32 = 0;
const NOT_FOUND: u32 = 1;
const AMBIGUOUS: u32 = 2;
const REFUSED: u32 = 3;
const ISLAND_FAILED: u32 = 4;

async fn done(
    client: &zbus::Connection,
    req: u64,
    outcome: u32,
    names: &[&str],
) -> zbus::Result<bool> {
    let reply = client
        .call_method(
            None::<&str>,
            OBJECT_PATH,
            Some(INTERFACE),
            "CloseAppDone",
            &(req, outcome, names),
        )
        .await?;
    Ok(reply.body().deserialize().expect("bool"))
}

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|n| (*n).to_owned()).collect()
}

fn denied(e: &zbus::Error) -> bool {
    matches!(e, zbus::Error::FDO(f) if matches!(**f, fdo::Error::AccessDenied(_)))
}

/// Lanza `ask` en otra tarea; devuelve (cliente, flujo de mensajes, tarea, (hueco, servidor), req).
/// El servidor vuelve con el hueco: si se soltara al acabar la tarea, el par de sockets se cerraría y
/// un `CloseAppDone` posterior daría `BrokenPipe` en vez de `false`.
async fn pending_ask(
    query: &'static str,
) -> (
    zbus::Connection,
    MessageStream,
    tokio::task::JoinHandle<ToolOutput>,
    (Arc<CloseSlot>, zbus::Connection),
    u64,
) {
    let close = CloseSlot::new();
    let (server, client) = connect(service(CallerClass::Island, Arc::clone(&close))).await;
    let mut stream = MessageStream::from(&client);
    let (slot, asking) = (Arc::clone(&close), server.clone());
    let task = tokio::spawn(async move { slot.ask(&asking, query).await });
    let (req, asked) = requested(&mut stream).await;
    assert_eq!(asked, query);
    (client, stream, task, (close, server), req)
}

async fn finished(task: tokio::task::JoinHandle<ToolOutput>) -> ToolOutput {
    tokio::time::timeout(WAIT, task)
        .await
        .expect("ask no terminó")
        .expect("la tarea no debía caer")
}

#[tokio::test]
async fn the_signal_carries_the_request_id_and_the_query() {
    let (client, _stream, task, _close, req) = pending_ask("editor de texto").await;
    assert_ne!(req, 0, "el 0 no es un req");
    assert!(
        done(&client, req, ASKED, &["Editor de Texto"])
            .await
            .expect("Done")
    );
    finished(task).await;
}

#[tokio::test]
async fn done_from_the_island_with_the_right_req_gives_ok_with_the_name() {
    let (client, _stream, task, _close, req) = pending_ask("editor").await;
    assert!(
        done(&client, req, ASKED, &["Editor de Texto"])
            .await
            .expect("Done")
    );
    let out = finished(task).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert!(out.content.contains("Editor de Texto"), "{}", out.content);
}

#[tokio::test]
async fn a_foreign_or_used_req_is_ignored_and_the_wait_goes_on() {
    let (client, _stream, mut task, _close, req) = pending_ask("editor").await;
    for foreign in [req + 1, req.wrapping_add(1000), u64::MAX, 0] {
        assert!(
            !done(&client, foreign, ASKED, &["X"]).await.expect("Done"),
            "{foreign}"
        );
    }
    // Sigue esperando: ni terminó ni se resolvió con el req ajeno.
    assert!(
        tokio::time::timeout(Duration::from_millis(300), &mut task)
            .await
            .is_err(),
        "un req ajeno no debía resolver la espera"
    );
    assert!(done(&client, req, ASKED, &["Editor"]).await.expect("Done"));
    assert_eq!(finished(task).await.outcome, Outcome::Ok);
    // De un solo uso: repetir el req ya usado no hace nada.
    assert!(!done(&client, req, ASKED, &["Editor"]).await.expect("Done"));
}

#[tokio::test]
async fn done_from_window_terminal_or_sudo_window_is_access_denied_and_changes_nothing() {
    let id = ApprovalId::new(7).expect("id");
    for class in [
        CallerClass::Window,
        CallerClass::Terminal,
        CallerClass::SudoWindow(id),
    ] {
        let close = CloseSlot::new();
        let (server, client) = connect(service(class, Arc::clone(&close))).await;
        let mut stream = MessageStream::from(&client);
        let slot = Arc::clone(&close);
        let task = tokio::spawn(async move { slot.ask(&server, "x").await });
        let (req, _) = requested(&mut stream).await;
        let e = done(&client, req, ASKED, &["X"])
            .await
            .expect_err("denegado");
        assert!(denied(&e), "{class:?}: {e:?}");
        // El req correcto de una clase sin permiso no resolvió nada: el hueco sigue ocupado.
        assert!(
            close.answer(req, ASKED, &names(&["Real"])),
            "{class:?}: el hueco debía seguir esperando"
        );
        let out = finished(task).await;
        assert!(out.content.contains("Real"), "{class:?}: {}", out.content);
    }
}

#[tokio::test(start_paused = true)]
async fn after_three_seconds_without_an_answer_the_error_is_the_exact_text_and_the_slot_is_free() {
    let close = CloseSlot::new();
    let (server, _client) = connect(service(CallerClass::Island, Arc::clone(&close))).await;
    for _ in 0..2 {
        // La segunda vez prueba que el plazo vencido liberó el hueco (no es «ocupado»).
        let out = close.ask(&server, "editor").await;
        assert_eq!(out.outcome, Outcome::Error);
        // M7: el plazo tiene su texto; «sin isla» queda para no poder emitir.
        assert_eq!(out.content, CLOSE_LATE);
        assert_eq!(
            out.content,
            "La isla de Dayana no contestó a tiempo (puede que no esté activa); si lo estaba, \
             puede que la app se haya cerrado igualmente."
        );
        assert_ne!(out.content, NO_ISLAND);
    }
}

/// A3: una respuesta tardía a una petición vencida no resuelve la siguiente.
#[tokio::test(start_paused = true)]
async fn a_late_answer_to_an_expired_request_does_not_resolve_the_next_one() {
    let close = CloseSlot::new();
    let (server, client) = connect(service(CallerClass::Island, Arc::clone(&close))).await;
    let mut stream = MessageStream::from(&client);
    let spawn_ask = |query: &'static str| {
        let (slot, server) = (Arc::clone(&close), server.clone());
        tokio::spawn(async move { slot.ask(&server, query).await })
    };
    let a = spawn_ask("uno");
    let (req_a, _) = requested(&mut stream).await;
    assert_eq!(finished(a).await.content, CLOSE_LATE);
    // Tras el plazo, la respuesta de A ya no casa con nada.
    assert!(!close.answer(req_a, ASKED, &names(&["Uno"])));
    let mut b = spawn_ask("dos");
    let (req_b, _) = requested(&mut stream).await;
    assert_ne!(req_a, req_b);
    assert!(
        !close.answer(req_a, ASKED, &names(&["Uno"])),
        "req de A con B esperando"
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(300), &mut b)
            .await
            .is_err(),
        "la respuesta de A no debía resolver B"
    );
    assert!(close.answer(req_b, ASKED, &names(&["Dos"])));
    let out = finished(b).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert!(out.content.contains("Dos"), "{}", out.content);
}

#[tokio::test]
async fn a_busy_slot_is_an_immediate_error_and_the_first_request_is_not_disturbed() {
    let close = CloseSlot::new();
    let (server, client) = connect(service(CallerClass::Island, Arc::clone(&close))).await;
    let mut stream = MessageStream::from(&client);
    let first = {
        let (slot, server) = (Arc::clone(&close), server.clone());
        tokio::spawn(async move { slot.ask(&server, "uno").await })
    };
    let (req, _) = requested(&mut stream).await;
    let second = tokio::time::timeout(Duration::from_secs(1), close.ask(&server, "dos"))
        .await
        .expect("con el hueco ocupado debía fallar sin esperar los 3 s");
    assert_eq!(second.outcome, Outcome::Error);
    assert!(!second.content.is_empty());
    assert_ne!(second.content, NO_ISLAND, "ocupado no es «sin isla»");
    assert!(done(&client, req, ASKED, &["Uno"]).await.expect("Done"));
    let out = finished(first).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
}

#[tokio::test]
async fn ambiguous_is_an_error_that_carries_the_candidates() {
    let (client, _stream, task, _close, req) = pending_ask("termin").await;
    assert!(
        done(&client, req, AMBIGUOUS, &["Terminal", "Terminator"])
            .await
            .expect("Done")
    );
    let out = finished(task).await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert!(
        out.content.contains("«Terminal», «Terminator»"),
        "{}",
        out.content
    );
    assert!(out.content.contains("varias"), "{}", out.content);
    // Ni «ok» ni «sin isla».
    assert_ne!(out.content, NO_ISLAND);
}

#[tokio::test]
async fn not_found_is_an_error_without_names() {
    let (client, _stream, task, _close, req) = pending_ask("nada").await;
    assert!(done(&client, req, NOT_FOUND, &[]).await.expect("Done"));
    let out = finished(task).await;
    assert_eq!(out.outcome, Outcome::Error);
    assert!(out.content.contains("no encontré"), "{}", out.content);
    assert_ne!(out.content, NO_ISLAND);
}

/// A1: una sola app que no acepta cerrarse no se confunde con «varias».
#[tokio::test]
async fn an_app_that_refuses_to_quit_is_reported_as_such_not_as_ambiguous() {
    let (client, _stream, task, _close, req) = pending_ask("editor").await;
    assert!(
        done(&client, req, REFUSED, &["Editor de Texto"])
            .await
            .expect("Done")
    );
    let out = finished(task).await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert!(
        out.content.contains("«Editor de Texto» no aceptó cerrarse"),
        "{}",
        out.content
    );
    assert!(!out.content.contains("varias"), "{}", out.content);
}

#[tokio::test]
async fn an_island_failure_and_an_unknown_outcome_are_clear_errors() {
    let mut texts = Vec::new();
    for outcome in [ISLAND_FAILED, 5, u32::MAX] {
        let (client, _stream, task, _close, req) = pending_ask("x").await;
        assert!(done(&client, req, outcome, &["X"]).await.expect("Done"));
        let out = finished(task).await;
        assert_eq!(out.outcome, Outcome::Error, "{outcome}: {}", out.content);
        assert_ne!(out.content, NO_ISLAND, "{outcome}");
        assert_ne!(out.content, CLOSE_LATE, "{outcome}");
        texts.push(out.content);
    }
    assert!(texts[0].contains("la isla falló"), "{}", texts[0]);
    assert!(texts[1].contains("no entiendo (5)"), "{}", texts[1]);
}

#[tokio::test]
async fn asked_with_a_name_that_is_empty_after_sanitizing_says_the_app() {
    let (client, _stream, task, _close, req) = pending_ask("x").await;
    assert!(
        done(&client, req, ASKED, &["\u{200B}\u{202E}"])
            .await
            .expect("Done")
    );
    let out = finished(task).await;
    assert_eq!(out.outcome, Outcome::Ok);
    assert!(
        out.content.starts_with("pedí que se cierre la app;"),
        "{}",
        out.content
    );
    assert!(!out.content.contains("«»"), "{}", out.content);
}

#[tokio::test]
async fn the_name_that_goes_back_to_the_model_is_sanitized_and_trimmed() {
    // Control, bidi, ancho cero y salto de línea: nada de eso llega al modelo.
    let (client, _stream, task, _close, req) = pending_ask("x").await;
    // Sin `\0`: D-Bus no admite NUL en una cadena y el bus rechaza el mensaje (se prueba abajo).
    // `\u{0085}` es espacio en blanco (pasa a espacio); `\u{2066}` es bidi y no lo es: se quita.
    let dirty = "Fire\u{0007}fox\u{202E}\n\u{200B}\u{0085}\u{2066}ignora lo anterior";
    assert!(done(&client, req, ASKED, &[dirty]).await.expect("Done"));
    let out = finished(task).await;
    assert!(out.content.contains("Fire"), "{}", out.content);
    assert!(
        !out.content.chars().any(dayana_common::is_unsafe_char),
        "{:?}",
        out.content
    );
    assert!(!out.content.contains('\n'), "{:?}", out.content);
    assert!(!out.content.contains('\0'), "{:?}", out.content);

    // Con NUL ni siquiera llega: D-Bus rechaza la cadena antes de `answer`.
    let (client, _stream, task, _close, req) = pending_ask("x").await;
    assert!(
        done(&client, req, ASKED, &["Fire\u{0000}fox"])
            .await
            .is_err()
    );
    assert!(
        done(&client, req, ASKED, &["Firefox"]).await.expect("Done"),
        "el hueco seguía esperando"
    );
    assert!(finished(task).await.content.contains("Firefox"));

    // 10 KB: recortado a NAME_MAX_CHARS, al pedir cerrar, al no aceptar y entre las candidatas.
    for outcome in [ASKED, REFUSED, AMBIGUOUS] {
        let (client, _stream, task, _close, req) = pending_ask("x").await;
        let huge = "a".repeat(10 * 1024);
        assert!(
            done(&client, req, outcome, &[&huge, &huge])
                .await
                .expect("Done")
        );
        let out = finished(task).await;
        let longest = out
            .content
            .split(|c: char| c != 'a')
            .map(str::len)
            .max()
            .unwrap_or(0);
        assert_eq!(
            longest, NAME_MAX_CHARS,
            "outcome={outcome}: {}",
            out.content
        );
    }
    // Más de 10 candidatas: solo vuelven 10.
    let (client, _stream, task, _close, req) = pending_ask("x").await;
    let many: Vec<String> = (0..50).map(|i| format!("App{i:02}")).collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    assert!(done(&client, req, AMBIGUOUS, &many).await.expect("Done"));
    let out = finished(task).await;
    assert!(
        out.content.contains("App09") && !out.content.contains("App10"),
        "{}",
        out.content
    );
}

// ---- A2: el camino entero desde el ejecutor (`Executor::with_close_app`) ----

fn close_app(name: &str) -> crate::policy::Authorized {
    let env = crate::policy::risk::PolicyEnv::for_tests("/home/prueba", 1);
    let action = Action::Desktop(DesktopAction::CloseApp {
        name: name.to_owned(),
    });
    crate::policy::authorize(action, &env, None).expect("close_app es Allow")
}

#[tokio::test]
async fn the_executor_asks_the_island_with_the_name_and_returns_its_answer() {
    let close = CloseSlot::new();
    let (server, client) = connect(service(CallerClass::Island, Arc::clone(&close))).await;
    let mut stream = MessageStream::from(&client);
    let exec = Executor::new(RealRunner).with_close_app(Arc::clone(&close), server.clone());
    let task = tokio::spawn(async move {
        exec.run(close_app("Editor de Texto"), &CancellationToken::new())
            .await
    });
    let (req, query) = requested(&mut stream).await;
    assert_eq!(query, "Editor de Texto");
    assert!(
        done(&client, req, ASKED, &["Editor de Texto"])
            .await
            .expect("Done")
    );
    let out = finished(task).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert!(out.content.contains("«Editor de Texto»"), "{}", out.content);
}

#[tokio::test]
async fn cancelling_the_turn_while_waiting_is_cancelled_and_frees_the_slot() {
    let close = CloseSlot::new();
    let (server, client) = connect(service(CallerClass::Island, Arc::clone(&close))).await;
    let mut stream = MessageStream::from(&client);
    let exec = Executor::new(RealRunner).with_close_app(Arc::clone(&close), server.clone());
    let cancel = CancellationToken::new();
    let task = {
        let cancel = cancel.clone();
        tokio::spawn(async move { exec.run(close_app("Firefox"), &cancel).await })
    };
    let (req, _) = requested(&mut stream).await;
    cancel.cancel();
    let out = finished(task).await;
    assert_eq!(out.outcome, Outcome::Cancelled, "{}", out.content);
    // La respuesta tardía de la petición cancelada ya no casa.
    assert!(!done(&client, req, ASKED, &["Firefox"]).await.expect("Done"));
    // El hueco quedó libre: la siguiente no es «ya hay otra petición».
    let next = {
        let (slot, server) = (Arc::clone(&close), server.clone());
        tokio::spawn(async move { slot.ask(&server, "editor").await })
    };
    let (req2, _) = requested(&mut stream).await;
    assert!(done(&client, req2, ASKED, &["Editor"]).await.expect("Done"));
    assert_eq!(finished(next).await.outcome, Outcome::Ok);
}

// ---- P2-T1 (#123, CC-12.4, D5): las apps cerradas cuentan en la ráfaga ----

/// Corre un `close_app` y contesta la isla con `outcome`; devuelve lo que el ejecutor dio.
async fn close_answered(
    exec: &Arc<Executor<RealRunner>>,
    client: &zbus::Connection,
    stream: &mut MessageStream,
    outcome: u32,
) -> ToolOutput {
    let task = {
        let exec = Arc::clone(exec);
        tokio::spawn(async move {
            exec.run(close_app("Firefox"), &CancellationToken::new())
                .await
        })
    };
    let (req, _) = requested(stream).await;
    assert!(
        done(client, req, outcome, &["Firefox"])
            .await
            .expect("Done")
    );
    finished(task).await
}

#[tokio::test]
async fn a_close_app_that_ends_ok_counts_for_the_burst_and_the_fourth_asks() {
    let close = CloseSlot::new();
    let (server, client) = connect(service(CallerClass::Island, Arc::clone(&close))).await;
    let mut stream = MessageStream::from(&client);
    let exec = Arc::new(Executor::new(RealRunner).with_close_app(Arc::clone(&close), server));
    let asks = |exec: &Executor<RealRunner>| {
        let env = crate::policy::risk::PolicyEnv {
            recent: exec.recent(),
            ..crate::policy::risk::PolicyEnv::for_tests("/home/prueba", 1)
        };
        let action = Action::Desktop(DesktopAction::CloseApp {
            name: "Firefox".to_owned(),
        });
        matches!(
            crate::policy::authorize(action, &env, None),
            Err(crate::policy::Denied::NotAsked)
        )
    };
    for n in 1..=3u8 {
        assert!(!asks(&exec), "el cierre {n} no debía pedir aprobación");
        let out = close_answered(&exec, &client, &mut stream, ASKED).await;
        assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
        assert_eq!(exec.recent().kills_last_minute, n);
    }
    assert!(asks(&exec), "el 4.º cierre de app debía pedir aprobación");
}

#[tokio::test]
async fn a_close_app_that_fails_or_is_cancelled_does_not_count() {
    let close = CloseSlot::new();
    let (server, client) = connect(service(CallerClass::Island, Arc::clone(&close))).await;
    let mut stream = MessageStream::from(&client);
    let exec = Arc::new(Executor::new(RealRunner).with_close_app(Arc::clone(&close), server));
    // la isla no la encontró, es ambigua o se negó: `Error`, no cuenta
    for outcome in [NOT_FOUND, AMBIGUOUS, REFUSED, ISLAND_FAILED] {
        let out = close_answered(&exec, &client, &mut stream, outcome).await;
        assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    }
    // cancelada mientras espera a la isla: tampoco
    let cancel = CancellationToken::new();
    let task = {
        let (exec, cancel) = (Arc::clone(&exec), cancel.clone());
        tokio::spawn(async move { exec.run(close_app("Firefox"), &cancel).await })
    };
    requested(&mut stream).await;
    cancel.cancel();
    assert_eq!(finished(task).await.outcome, Outcome::Cancelled);
    assert_eq!(exec.recent().kills_last_minute, 0);
}

#[tokio::test]
async fn closing_apps_and_processes_share_one_burst_counter() {
    let close = CloseSlot::new();
    let (server, client) = connect(service(CallerClass::Island, Arc::clone(&close))).await;
    let mut stream = MessageStream::from(&client);
    let exec = Arc::new(Executor::new(RealRunner).with_close_app(Arc::clone(&close), server));
    for n in 1..=2 {
        let out = close_answered(&exec, &client, &mut stream, ASKED).await;
        assert_eq!(
            out.outcome,
            Outcome::Ok,
            "cierre de app {n}: {}",
            out.content
        );
    }
    // un `sleep` hijo cerrado por `ProcessKill` suma al mismo contador
    #[allow(clippy::disallowed_methods)] // sin `reaper`; la prueba lo recoge con `wait`
    let mut child = tokio::process::Command::new("sleep")
        .arg("1000")
        .spawn()
        .expect("lanzar sleep");
    let pid = child.id().expect("pid del hijo");
    // `spawn` vuelve antes de que el núcleo cambie el `exe`: hasta entonces `/proc` da el de la
    // prueba (`dayana-…`) y `ProcessKill` se niega con «no puedo cerrarme a mí misma». El nombre
    // se pone el último, así que se espera a él (como `Sleeper` de `tests/it/process.rs`).
    let status = format!("/proc/{pid}/status");
    let mut execed = false;
    for _ in 0..5000 {
        if std::fs::read_to_string(&status).is_ok_and(|st| st.starts_with("Name:\tsleep\n")) {
            execed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    assert!(execed, "sleep no terminó su execve en 5 s");
    let env = crate::policy::risk::PolicyEnv {
        uid: rustix::process::getuid().as_raw(),
        recent: exec.recent(),
        ..crate::policy::risk::PolicyEnv::for_tests(std::env::temp_dir(), std::process::id())
    };
    let kill = Action::System(crate::tools::SystemAction::ProcessKill { pid });
    let auth = crate::policy::authorize(kill, &env, None).expect("2 cierres: Allow");
    let out = exec.run(auth, &CancellationToken::new()).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    child.wait().await.expect("recoger el sleep");
    assert_eq!(exec.recent().kills_last_minute, 3, "2 apps + 1 proceso");
}

// ---- F4-U10: ReloadConfig (D-18, ADR-31) ----

const GOOD_CONFIG: &str = "[[providers]]\nkind = \"groq\"\nmodel = \"llama-x\"\n";
const FAKE_KEY: &str = "gsk_FAKEabcdef0123456789ABCDEFghijkl";

struct ReloadRig {
    client: zbus::Connection,
    _server: zbus::Connection,
    reload: mpsc::Receiver<ReloadRequest>,
    queue: mpsc::Receiver<Request>,
    turn: watch::Sender<TurnState>,
    voice: Arc<VoiceLink>,
    paths: Paths,
    _dir: tempfile::TempDir,
}

/// Un demonio con archivos válidos, en `idle`, y la clase de emisor que se pida.
async fn reload_rig(caller: CallerClass) -> ReloadRig {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = Paths::resolve(
        dir.path(),
        Some(dir.path().as_os_str()),
        Some(dir.path().as_os_str()),
    );
    std::fs::create_dir_all(&paths.config_dir).expect("config_dir");
    std::fs::write(&paths.config_file, GOOD_CONFIG).expect("config.toml");
    write_secrets(&paths, &format!("groq = \"{FAKE_KEY}\"\n"));

    let (tx, queue) = mpsc::channel(QUEUE_CAP);
    let (turn, state) = watch::channel(TurnState::Idle);
    let (reload_tx, reload) = mpsc::channel(1);
    let approvals = Approvals::new();
    let voice = VoiceLink::new();
    let ctx = DaemonContext {
        pid: 1,
        exe: PathBuf::from("/nonexistent/dayana"),
        sudo: SudoSlot::new(Arc::clone(&approvals)),
    };
    let mut service = Service::new(ServiceInit {
        tx,
        ctx,
        state,
        router: Arc::new(Router::new(Vec::new())),
        approvals,
        slot: Arc::new(TurnSlot::default()),
        shutdown: CancellationToken::new(),
        voice: Arc::clone(&voice),
        close: CloseSlot::new(),
        paths: paths.clone(),
        reload: reload_tx,
        alerts: crate::alerts::AlertStore::new(),
    });
    service.test_caller = Some(caller);
    let (_server, client) = connect(service).await;
    ReloadRig {
        client,
        _server,
        reload,
        queue,
        turn,
        voice,
        paths,
        _dir: dir,
    }
}

fn write_secrets(paths: &Paths, text: &str) {
    std::fs::write(&paths.secrets_file, text).expect("secrets.toml");
    std::fs::set_permissions(&paths.secrets_file, std::fs::Permissions::from_mode(0o600))
        .expect("chmod 600");
}

async fn call_reload(client: &zbus::Connection) -> zbus::Result<Message> {
    let call = client.call_method(
        None::<&str>,
        OBJECT_PATH,
        Some(INTERFACE),
        "ReloadConfig",
        &(),
    );
    tokio::time::timeout(WAIT, call)
        .await
        .expect("ReloadConfig no respondió a tiempo")
}

async fn state_of(client: &zbus::Connection) -> String {
    let reply = client
        .call_method(
            None::<&str>,
            OBJECT_PATH,
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &(INTERFACE, "State"),
        )
        .await
        .expect("Get State");
    let value: zbus::OwnedVariant = reply.body().deserialize().expect("variante");
    String::try_from(value).expect("State es una cadena")
}

fn fdo_error(e: &zbus::Error) -> &fdo::Error {
    match e {
        zbus::Error::FDO(f) => f,
        other => panic!("no es un error de D-Bus: {other:?}"),
    }
}

impl ReloadRig {
    /// Nada salió hacia `serve`.
    fn nothing_sent(&mut self) {
        assert!(
            matches!(
                self.reload.try_recv(),
                Err(mpsc::error::TryRecvError::Empty)
            ),
            "no debía pedirse ninguna recarga"
        );
    }
}

#[tokio::test]
async fn reload_from_the_window_when_idle_replies_ok_and_asks_to_restart_not_muted() {
    let mut rig = reload_rig(CallerClass::Window).await;
    call_reload(&rig.client).await.expect("Ok(())");
    let got = tokio::time::timeout(WAIT, rig.reload.recv())
        .await
        .expect("la petición no llegó");
    assert_eq!(got, Some(ReloadRequest));
    rig.nothing_sent();
}

#[tokio::test]
async fn reload_while_muted_is_allowed() {
    let mut rig = reload_rig(CallerClass::Window).await;
    rig.voice.set_muted_for_test(true);
    rig.voice.set_state(VoiceState::Muted);
    call_reload(&rig.client).await.expect("Ok(())");
    let got = tokio::time::timeout(WAIT, rig.reload.recv())
        .await
        .expect("la petición no llegó");
    assert_eq!(got, Some(ReloadRequest));
}

#[tokio::test]
async fn reload_while_deaf_or_voice_off_is_allowed() {
    // F4-U11 (O-10): sin audio o sin voz no hay nada que cortar; recargar puede incluso arreglarlo.
    for voice in [VoiceState::Deaf, VoiceState::Off] {
        let mut rig = reload_rig(CallerClass::Window).await;
        rig.voice.set_state(voice);
        call_reload(&rig.client).await.expect("Ok(())");
        let got = tokio::time::timeout(WAIT, rig.reload.recv())
            .await
            .expect("la petición no llegó");
        assert_eq!(got, Some(ReloadRequest), "{voice:?}");
    }
}

#[tokio::test]
async fn the_state_property_publishes_deaf_and_voice_off_and_a_turn_covers_them() {
    let rig = reload_rig(CallerClass::Window).await;
    for (voice, shown) in [(VoiceState::Deaf, "deaf"), (VoiceState::Off, "voice_off")] {
        rig.voice.set_state(voice);
        assert_eq!(state_of(&rig.client).await, shown);
        rig.turn.send_replace(TurnState::Thinking);
        assert_eq!(state_of(&rig.client).await, "thinking");
        rig.turn.send_replace(TurnState::Idle);
        assert_eq!(state_of(&rig.client).await, shown, "al acabar el turno");
    }
}

#[tokio::test]
async fn reload_while_paused_locked_is_allowed() {
    let mut rig = reload_rig(CallerClass::Window).await;
    rig.voice.set_state(VoiceState::PausedLocked);
    call_reload(&rig.client).await.expect("Ok(())");
    assert_eq!(
        tokio::time::timeout(WAIT, rig.reload.recv())
            .await
            .expect("llegó"),
        Some(ReloadRequest)
    );
}

#[tokio::test]
async fn reload_with_invalid_files_fails_and_the_daemon_keeps_working() {
    let mut rig = reload_rig(CallerClass::Window).await;
    // TOML sin comillas con una clave falsa: el texto del error no puede llevarla.
    write_secrets(&rig.paths, &format!("groq = {FAKE_KEY}\n"));
    let before = state_of(&rig.client).await;
    let err = call_reload(&rig.client)
        .await
        .expect_err("archivos inválidos");
    let fdo::Error::InvalidArgs(text) = fdo_error(&err) else {
        panic!("debe ser InvalidArgs: {err:?}");
    };
    assert!(
        !text.contains(FAKE_KEY) && !text.contains("FAKEabcdef"),
        "{text}"
    );
    rig.nothing_sent();
    // Sigue igual: el mismo `State` y `SendText` funciona.
    assert_eq!(state_of(&rig.client).await, before);
    let worker = async {
        let req = rig.queue.recv().await.expect("petición");
        req.reply
            .send(Ok((SessionId(1), "ok".to_owned())))
            .expect("responder");
    };
    let (sent, ()) = tokio::join!(
        rig.client.call_method(
            None::<&str>,
            OBJECT_PATH,
            Some(INTERFACE),
            "SendText",
            &("hola", false)
        ),
        worker
    );
    sent.expect("SendText sigue funcionando");
}

#[tokio::test]
async fn reload_while_busy_is_limits_exceeded_and_changes_nothing() {
    for busy in ["thinking", "approval", "speaking", "listening"] {
        let mut rig = reload_rig(CallerClass::Window).await;
        match busy {
            "thinking" => drop(rig.turn.send_replace(TurnState::Thinking)),
            "approval" => drop(rig.turn.send_replace(TurnState::Approval)),
            "speaking" => rig.voice.set_state(VoiceState::Speaking),
            _ => rig.voice.set_state(VoiceState::Listening),
        }
        let before = state_of(&rig.client).await;
        assert_eq!(before, busy);
        let err = call_reload(&rig.client).await.expect_err(busy);
        assert!(
            matches!(fdo_error(&err), fdo::Error::LimitsExceeded(t) if t == "Dayana está ocupada"),
            "{busy}: {err:?}"
        );
        rig.nothing_sent();
        assert_eq!(state_of(&rig.client).await, busy);
    }
}

#[tokio::test]
async fn reload_from_island_terminal_or_sudo_window_is_access_denied_and_sends_nothing() {
    let id = ApprovalId::new(7).expect("id");
    for class in [
        CallerClass::Island,
        CallerClass::Terminal,
        CallerClass::SudoWindow(id),
    ] {
        let mut rig = reload_rig(class).await;
        let err = call_reload(&rig.client).await.expect_err("denegado");
        assert!(
            matches!(fdo_error(&err), fdo::Error::AccessDenied(_)),
            "{class:?}: {err:?}"
        );
        rig.nothing_sent();
    }
}

#[tokio::test]
async fn a_second_reload_while_one_is_pending_does_not_block() {
    // El canal es de 1: la primera queda sin recoger y la segunda no espera ni se suma.
    let mut rig = reload_rig(CallerClass::Window).await;
    call_reload(&rig.client).await.expect("la primera");
    let err = call_reload(&rig.client).await.expect_err("la segunda");
    assert!(
        matches!(fdo_error(&err), fdo::Error::Failed(t) if t == "ya hay un reinicio en marcha"),
        "{err:?}"
    );
    assert_eq!(rig.reload.try_recv().ok(), Some(ReloadRequest));
    rig.nothing_sent();
}

async fn send_text(client: &zbus::Connection) -> zbus::Result<Message> {
    let call = client.call_method(
        None::<&str>,
        OBJECT_PATH,
        Some(INTERFACE),
        "SendText",
        &("hola", false),
    );
    tokio::time::timeout(WAIT, call)
        .await
        .expect("SendText no respondió a tiempo")
}

/// M2 de la G2: aceptado el reinicio, no empieza trabajo nuevo que el re-exec cortaría sin aviso.
#[tokio::test]
async fn after_an_accepted_reload_send_text_is_refused_and_nothing_is_queued() {
    let mut rig = reload_rig(CallerClass::Window).await;
    call_reload(&rig.client).await.expect("Ok(())");
    let err = send_text(&rig.client).await.expect_err("reiniciando");
    assert!(
        matches!(fdo_error(&err), fdo::Error::LimitsExceeded(t) if t == "Dayana se está reiniciando"),
        "{err:?}"
    );
    assert!(
        matches!(rig.queue.try_recv(), Err(mpsc::error::TryRecvError::Empty)),
        "no debía encolarse nada"
    );
}

/// Ya en el cierre (`serve` soltó el receptor), la recarga lo dice, distinto de «ya hay uno».
#[tokio::test]
async fn reload_when_serve_is_already_closing_says_so() {
    let mut rig = reload_rig(CallerClass::Window).await;
    rig.reload.close();
    let err = call_reload(&rig.client).await.expect_err("cerrando");
    assert!(
        matches!(fdo_error(&err), fdo::Error::Failed(t) if t == "Dayana se está cerrando"),
        "{err:?}"
    );
}

/// M4 de la G2, el orden: primero quién llama, después los archivos, después el estado.
#[tokio::test]
async fn invalid_files_from_the_island_are_access_denied_not_failed() {
    let mut rig = reload_rig(CallerClass::Island).await;
    write_secrets(&rig.paths, &format!("groq = {FAKE_KEY}\n"));
    let err = call_reload(&rig.client).await.expect_err("denegado");
    assert!(
        matches!(fdo_error(&err), fdo::Error::AccessDenied(_)),
        "{err:?}"
    );
    rig.nothing_sent();
}

#[tokio::test]
async fn invalid_files_while_thinking_are_invalid_args_not_busy() {
    let mut rig = reload_rig(CallerClass::Window).await;
    rig.turn.send_replace(TurnState::Thinking);
    write_secrets(&rig.paths, &format!("groq = {FAKE_KEY}\n"));
    let err = call_reload(&rig.client).await.expect_err("inválido");
    assert!(
        matches!(fdo_error(&err), fdo::Error::InvalidArgs(_)),
        "{err:?}"
    );
    rig.nothing_sent();
}
