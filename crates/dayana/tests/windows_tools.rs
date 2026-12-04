#![cfg(windows)]
#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

//! W-10b parte 2 (#44): las herramientas del PC en Windows (música, volumen, micrófono, batería,
//! bloquear, suspender, apagar, reiniciar y cerrar sesión) sobre el trait `Os`. RF-05 (apagar,
//! reiniciar y cerrar sesión son críticos), RF-07, RF-08 (batería) y CC-12.4 (bloquear o suspender
//! repetido pide aprobación).
//!
//! Todo con un `FakeOs` que lleva la cuenta de sus llamadas y no toca Win32. Las únicas pruebas con el
//! sistema real (`RealOs`) son tres lecturas, con `#[ignore]`: `--include-ignored` en el PC. Ninguna
//! prueba bloquea, suspende, apaga, cambia el volumen ni manda órdenes de música.
//!
//! API que estas pruebas esperan (`dayana::platform::windows::tools`):
//!   `trait Os: Debug + Send + Sync + 'static` con los métodos de `dayana_win32` (`power_status`, `lock`,
//!   `suspend`, `end_session`, `speaker_volume`, `set_speaker_volume`, `step_speaker_volume`,
//!   `toggle_speaker_mute`, `set_microphone_mute`, `media_sessions`, `media_send`), `struct RealOs` y
//!   `Executor::with_os(Arc<dyn Os>)`. Sin `with_os`, todo da `NotExecuted`.
//!
//! Con el reloj parado (`start_paused`), un `spawn_blocking` en vuelo impide que el reloj de tokio
//! avance solo: un temporizador de tokio no vence mientras el hilo no vuelva. Por eso el plazo de
//! `suspend` es de reloj real y estas pruebas solo avanzan el tiempo a mano (`advance`), con un
//! `FakeOs` instantáneo o uno bloqueado a propósito.

mod common;

use std::io::{self, ErrorKind};
use std::path::Path;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::approve;
use common::fake_provider::Fake;
use common::fake_runner::FakeRunner;
use common::policy_env::env_at;
use dayana::agent::{Conversation, Native, Part, ToolCtx};
use dayana::daemon::{QUEUE_CAP, Request, TurnSlot, TurnState, run_worker, serve_text};
use dayana::exec::{Executor, ToolOutput};
use dayana::platform::windows::tools::{Os, RealOs};
use dayana::policy::approval::{Approvals, ApprovedBy};
use dayana::policy::caller::SudoSlot;
use dayana::policy::risk::{PolicyEnv, Reason, Risk, classify};
use dayana::policy::{Denied, authorize};
use dayana::providers::{AssistantTurn, Provider, ProviderError, Router, Stop};
use dayana::tools::{Action, DesktopAction, SystemAction};
use dayana_common::config::{ProviderConfig, ProviderKind};
use dayana_common::db::{Db, Outcome};
use dayana_win32::audio::VolumeStep;
use dayana_win32::media::{MediaOrder, MediaSession, MediaStatus};
use dayana_win32::power::{PowerStatus, SessionEnd};
use rusqlite::Connection;
use tokio::sync::{mpsc as tokio_mpsc, watch};
use tokio_util::sync::CancellationToken;

/// Lo que el `FakeOs` mete en sus errores: el detalle del sistema, que nunca debe llegar al modelo.
const MARKER: &str = "DETALLE-INTERNO-DE-WIN32";
const DAEMON_PID: u32 = 4242;

// ---- el doble del sistema ----

/// Un `Os` sin Win32: anota cada llamada y devuelve lo programado. `Result<_, ErrorKind>` para poder
/// repetir el mismo error en cada llamada.
#[derive(Debug)]
struct FakeOs {
    calls: Mutex<Vec<String>>,
    power: Result<PowerStatus, ErrorKind>,
    step: Result<u8, ErrorKind>,
    toggle: Result<bool, ErrorKind>,
    /// Lo que dan `lock`, `suspend`, `end_session`, `set_speaker_volume` y `set_microphone_mute`.
    unit: Result<(), ErrorKind>,
    sessions: Result<Vec<MediaSession>, ErrorKind>,
    send: Result<bool, ErrorKind>,
    /// Si lo hay, `lock`, `suspend` y `media_send` esperan a que se suelte el otro extremo (o a 30 s).
    gate: Mutex<Option<mpsc::Receiver<()>>>,
}

impl FakeOs {
    fn new() -> FakeOs {
        FakeOs {
            calls: Mutex::new(Vec::new()),
            power: Ok(power(None, None, None, None)),
            step: Ok(55),
            toggle: Ok(true),
            unit: Ok(()),
            sessions: Ok(Vec::new()),
            send: Ok(true),
            gate: Mutex::new(None),
        }
    }

    /// Un `FakeOs` cuyo `lock`, `suspend` y `media_send` se quedan esperando hasta soltar el `Sender`.
    fn gated() -> (FakeOs, mpsc::Sender<()>) {
        let (tx, rx) = mpsc::channel();
        let os = FakeOs {
            gate: Mutex::new(Some(rx)),
            ..FakeOs::new()
        };
        (os, tx)
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().expect("registro").clone()
    }

    fn note(&self, call: impl Into<String>) {
        self.calls.lock().expect("registro").push(call.into());
    }

    fn hold(&self) {
        let rx = self.gate.lock().expect("puerta").take();
        if let Some(rx) = rx {
            // Se suelta al soltar el `Sender`; el tope evita colgar la prueba si se olvida.
            if let Err(mpsc::RecvTimeoutError::Timeout) = rx.recv_timeout(Duration::from_secs(30)) {
                panic!("el FakeOs esperó 30 s a que lo soltaran");
            }
        }
    }
}

fn fail(kind: ErrorKind) -> io::Error {
    io::Error::new(kind, MARKER)
}

fn lift<T: Clone>(r: &Result<T, ErrorKind>) -> io::Result<T> {
    r.clone().map_err(fail)
}

impl Os for FakeOs {
    fn power_status(&self) -> io::Result<PowerStatus> {
        self.note("power_status");
        lift(&self.power)
    }
    fn lock(&self) -> io::Result<()> {
        self.note("lock");
        self.hold();
        lift(&self.unit)
    }
    fn suspend(&self) -> io::Result<()> {
        self.note("suspend");
        self.hold();
        lift(&self.unit)
    }
    fn end_session(&self, end: SessionEnd) -> io::Result<()> {
        self.note(format!("end_session({end:?})"));
        lift(&self.unit)
    }
    fn speaker_volume(&self) -> io::Result<u8> {
        self.note("speaker_volume");
        lift(&self.step)
    }
    fn set_speaker_volume(&self, percent: u8) -> io::Result<()> {
        self.note(format!("set_speaker_volume({percent})"));
        lift(&self.unit)
    }
    fn step_speaker_volume(&self, step: VolumeStep) -> io::Result<u8> {
        self.note(format!("step_speaker_volume({step:?})"));
        lift(&self.step)
    }
    fn toggle_speaker_mute(&self) -> io::Result<bool> {
        self.note("toggle_speaker_mute");
        lift(&self.toggle)
    }
    fn set_microphone_mute(&self, muted: bool) -> io::Result<()> {
        self.note(format!("set_microphone_mute({muted})"));
        lift(&self.unit)
    }
    fn media_sessions(&self) -> io::Result<Vec<MediaSession>> {
        self.note("media_sessions");
        lift(&self.sessions)
    }
    fn media_send(&self, app_id: &str, order: MediaOrder) -> io::Result<bool> {
        self.note(format!("media_send({app_id}, {order:?})"));
        self.hold();
        lift(&self.send)
    }
}

// ---- utilidades ----

fn power(
    ac: Option<bool>,
    has_battery: Option<bool>,
    charging: Option<bool>,
    percent: Option<u8>,
) -> PowerStatus {
    PowerStatus {
        ac,
        has_battery,
        charging,
        percent,
    }
}

fn session(app_id: &str, title: &str, artist: &str, status: MediaStatus) -> MediaSession {
    MediaSession {
        app_id: app_id.to_owned(),
        title: title.to_owned(),
        artist: artist.to_owned(),
        status,
    }
}

fn sys(a: SystemAction) -> Action {
    Action::System(a)
}

fn music(a: DesktopAction) -> Action {
    Action::Desktop(a)
}

fn executor(os: &Arc<FakeOs>) -> Executor<FakeRunner> {
    Executor::new(FakeRunner::default()).with_os(os.clone())
}

/// El entorno de política con lo reciente que lleva el ejecutor, como lo copia el turno.
fn env_for(ex: &Executor<FakeRunner>) -> PolicyEnv {
    PolicyEnv {
        recent: ex.recent(),
        ..env_at("C:/prueba", DAEMON_PID)
    }
}

/// Una acción que tiene que ser `Allow` (sin aprobación), ejecutada.
async fn run_free(ex: &Executor<FakeRunner>, a: Action) -> ToolOutput {
    let auth = authorize(a.clone(), &env_for(ex), None).unwrap_or_else(|d| panic!("{a:?}: {d:?}"));
    ex.run(auth, &CancellationToken::new()).await
}

/// Una acción crítica con la aprobación de la ventana, ejecutada.
async fn run_approved(ex: &Executor<FakeRunner>, a: Action) -> ToolOutput {
    let auth = authorize(a, &env_for(ex), approve::approved(ApprovedBy::Window)).expect("aprobada");
    ex.run(auth, &CancellationToken::new()).await
}

fn assert_error_without_detail(out: &ToolOutput, what: &str) {
    assert_eq!(out.outcome, Outcome::Error, "{what}: {}", out.content);
    assert!(out.is_error(), "{what}");
    assert!(
        !out.content.contains(MARKER),
        "{what}: el detalle del sistema llegó al modelo: {}",
        out.content
    );
    assert!(
        out.content.starts_with("no se pudo"),
        "{what}: texto fijo «no se pudo …»: {}",
        out.content
    );
}

// ---- 1. RF-05: apagar, reiniciar y cerrar sesión ----

#[test]
fn poweroff_reboot_and_logout_are_critical_and_never_run_without_approval() {
    let env = env_at("C:/prueba", DAEMON_PID);
    for a in [
        SystemAction::Poweroff,
        SystemAction::Reboot,
        SystemAction::Logout,
    ] {
        assert_eq!(
            classify(&sys(a.clone()), &env),
            Risk::Confirm(Reason::Power),
            "{a:?}"
        );
        assert!(
            matches!(authorize(sys(a.clone()), &env, None), Err(Denied::NotAsked)),
            "{a:?} sin aprobación"
        );
    }
}

// Un doble de proveedor y la BD de `text_mode.rs`, en pequeño: lo justo para pasar por el turno real.

fn native() -> Native {
    Native {
        provider: ProviderKind::AiStudio,
        model: "ai-studio-model".to_owned(),
        raw: serde_json::json!({"role": "assistant", "content": null}),
    }
}

fn system_call(action: &str) -> Result<AssistantTurn, ProviderError> {
    AssistantTurn::new(
        vec![Part::ToolCall {
            call_id: "c1".into(),
            name: "system".into(),
            args: serde_json::json!({ "action": action }),
        }],
        native(),
        Stop::ToolUse,
    )
}

fn text_reply(text: &str) -> Result<AssistantTurn, ProviderError> {
    AssistantTurn::new(vec![Part::Text(text.into())], native(), Stop::EndTurn)
}

/// (tool, risk, approval, outcome) de cada fila de `actions`.
fn action_rows(path: &Path) -> Vec<(String, String, String, String)> {
    let conn = Connection::open(path).expect("abrir BD para leer");
    let mut st = conn
        .prepare("SELECT tool, risk, approval, outcome FROM actions ORDER BY id")
        .expect("preparar");
    st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .expect("consulta")
        .collect::<Result<_, _>>()
        .expect("filas")
}

/// El modelo pide `action` con las aprobaciones de `main_windows` (`Approvals::rejecting`): el turno
/// termina, y devuelve las filas de `actions`, las llamadas del `FakeOs` y los procesos lanzados.
async fn ask_through_the_turn(
    action: &str,
) -> (Vec<(String, String, String, String)>, Vec<String>, usize) {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("dayana.db");
    let db = Db::open(&path).expect("abrir BD");
    let provider = Fake::new(
        ProviderKind::AiStudio,
        false,
        vec![system_call(action), text_reply("Entendido, no lo hago")],
    );
    let config = ProviderConfig {
        kind: ProviderKind::AiStudio,
        model: "ai-studio-model".to_owned(),
        images: false,
        project: None,
        location: None,
    };
    let router = Router::new(vec![(config, Ok(Box::new(provider) as Box<dyn Provider>))]);

    let os = Arc::new(FakeOs::new());
    let runner = FakeRunner::default();
    let executor = Executor::new(runner.clone()).with_os(os.clone());
    let approvals = Approvals::rejecting();
    let sudo = SudoSlot::new(Arc::clone(&approvals));
    let state = watch::channel(TurnState::Idle).0;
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
    let (tx, rx) = tokio_mpsc::channel::<Request>(QUEUE_CAP);
    let slot = TurnSlot::default();
    let shutdown = CancellationToken::new();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let worker = run_worker(
        rx,
        &db,
        &router,
        Conversation::new(),
        &tools,
        &slot,
        &shutdown,
        tokio_mpsc::channel(1).0,
    );
    let serve = async {
        let input = std::io::Cursor::new(b"hazlo\n".to_vec());
        let result = serve_text(input, &mut out, &mut err, &tx, &shutdown).await;
        drop(tx);
        result
    };
    let ((), served) = tokio::join!(worker, serve);
    served.expect("el turno termina");
    (action_rows(&path), os.calls(), runner.calls().len())
}

#[tokio::test(start_paused = true)]
async fn a_critical_session_action_asked_by_the_model_is_rejected_before_reaching_the_os() {
    for action in ["poweroff", "reboot", "logout"] {
        let (rows, os_calls, launched) = ask_through_the_turn(action).await;
        assert!(
            os_calls.is_empty(),
            "{action}: el FakeOs recibió {os_calls:?}"
        );
        assert_eq!(launched, 0, "{action}: no se lanza ningún proceso");
        assert_eq!(rows.len(), 1, "{action}: {rows:?}");
        let (tool, risk, approval, outcome) = &rows[0];
        assert_eq!(tool, "system", "{action}");
        assert_eq!(risk, "Confirm(Power)", "{action}");
        assert_eq!(approval, "rechazada", "{action}");
        assert_eq!(outcome, "no_ejecutada", "{action}");
    }
}

/// Bloquear y suspender son `Allow`: por el turno real sí llegan al `FakeOs`, una vez cada uno.
#[tokio::test]
async fn lock_and_suspend_asked_by_the_model_reach_the_os_once_through_the_turn() {
    for action in ["lock", "suspend"] {
        let (rows, os_calls, launched) = ask_through_the_turn(action).await;
        assert_eq!(os_calls, vec![action], "{action}");
        assert_eq!(launched, 0, "{action}: no se lanza ningún proceso");
        assert_eq!(rows.len(), 1, "{action}: {rows:?}");
        let (tool, _, _, outcome) = &rows[0];
        assert_eq!(tool, "system", "{action}");
        assert_eq!(outcome, "ok", "{action}");
    }
}

// ---- 2. Aprobadas: una sola llamada, con la orden correcta ----

#[tokio::test]
async fn an_approved_session_action_calls_the_os_once_and_does_not_claim_it_happened() {
    for (action, end, said) in [
        (SystemAction::Poweroff, "Poweroff", "apagando el equipo"),
        (SystemAction::Reboot, "Reboot", "reiniciando el equipo"),
        (SystemAction::Logout, "Logoff", "cerrando la sesión"),
    ] {
        let os = Arc::new(FakeOs::new());
        let ex = executor(&os);
        let out = run_approved(&ex, sys(action.clone())).await;
        assert_eq!(out.outcome, Outcome::Ok, "{action:?}: {}", out.content);
        assert_eq!(out.content, said, "{action:?}");
        assert_eq!(
            os.calls(),
            vec![format!("end_session({end})")],
            "{action:?}"
        );
    }
}

#[tokio::test]
async fn a_failed_session_action_is_an_error_without_the_system_detail() {
    for action in [
        SystemAction::Poweroff,
        SystemAction::Reboot,
        SystemAction::Logout,
    ] {
        let os = Arc::new(FakeOs {
            unit: Err(ErrorKind::PermissionDenied),
            ..FakeOs::new()
        });
        let ex = executor(&os);
        let out = run_approved(&ex, sys(action.clone())).await;
        assert_error_without_detail(&out, &format!("{action:?}"));
        assert_eq!(os.calls().len(), 1, "{action:?}: no se reintenta");
    }
}

// ---- 3. CC-12.4: bloquear o suspender repetido ----

#[tokio::test(start_paused = true)]
async fn a_lock_or_suspend_makes_the_next_lock_or_suspend_ask_until_ten_minutes_pass() {
    for (first_action, name, said) in [
        (SystemAction::Lock, "lock", "pantalla bloqueada"),
        (SystemAction::Suspend, "suspend", "suspendiendo el equipo"),
    ] {
        for second in [SystemAction::Lock, SystemAction::Suspend] {
            let os = Arc::new(FakeOs::new());
            let ex = executor(&os);
            assert!(!ex.recent().power_recently);
            let first = run_free(&ex, sys(first_action.clone())).await;
            assert_eq!(first.outcome, Outcome::Ok, "{}", first.content);
            assert_eq!(first.content, said);
            assert!(ex.recent().power_recently);
            assert_eq!(
                classify(&sys(second.clone()), &env_for(&ex)),
                Risk::Confirm(Reason::Power),
                "{second:?} tras {name}"
            );
            assert!(
                matches!(
                    authorize(sys(second.clone()), &env_for(&ex), None),
                    Err(Denied::NotAsked)
                ),
                "{second:?} tras {name}"
            );
            tokio::time::advance(Duration::from_secs(599)).await;
            assert!(
                ex.recent().power_recently,
                "a los 9 min 59 s sigue el plazo"
            );
            // Justo 10 min: el plazo es `< POWER_REPEAT`, así que ya no pide aprobación.
            tokio::time::advance(Duration::from_secs(1)).await;
            assert!(!ex.recent().power_recently, "a los 10 min exactos");
            assert_eq!(
                classify(&sys(second.clone()), &env_for(&ex)),
                Risk::Allow,
                "{second:?} pasados 10 min"
            );
            assert_eq!(os.calls(), vec![name], "solo el primero llegó al sistema");
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_failed_lock_does_not_count() {
    let os = Arc::new(FakeOs {
        unit: Err(ErrorKind::Other),
        ..FakeOs::new()
    });
    let ex = executor(&os);
    let out = run_free(&ex, sys(SystemAction::Lock)).await;
    assert_error_without_detail(&out, "lock");
    assert!(!ex.recent().power_recently);
    assert_eq!(
        classify(&sys(SystemAction::Lock), &env_for(&ex)),
        Risk::Allow
    );
}

/// `SetSuspendState` no vuelve hasta que el equipo despierta: pasados unos 2 s sin error, se da por
/// iniciada (y cuenta para CC-12.4).
#[tokio::test(start_paused = true)]
async fn a_suspend_still_running_after_the_deadline_is_ok_and_counts() {
    let (fake, release) = FakeOs::gated();
    let os = Arc::new(fake);
    let ex = executor(&os);
    let out = run_free(&ex, sys(SystemAction::Suspend)).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(out.content, "suspendiendo el equipo");
    assert_eq!(os.calls(), vec!["suspend"]);
    assert!(ex.recent().power_recently, "suspender cuenta");
    assert!(matches!(
        authorize(sys(SystemAction::Lock), &env_for(&ex), None),
        Err(Denied::NotAsked)
    ));
    tokio::time::advance(Duration::from_secs(601)).await;
    assert!(!ex.recent().power_recently);
    // Se suelta el hilo bloqueado para que la prueba termine.
    drop(release);
}

/// Con tiempo real: la orden que termina bien antes del plazo es `Ok` y cuenta.
#[tokio::test]
async fn a_suspend_that_finishes_before_the_deadline_is_ok_and_counts() {
    let os = Arc::new(FakeOs::new());
    let ex = executor(&os);
    let out = run_free(&ex, sys(SystemAction::Suspend)).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(out.content, "suspendiendo el equipo");
    assert_eq!(os.calls(), vec!["suspend"]);
    assert!(ex.recent().power_recently);
}

/// Con tiempo real: un error antes del plazo es `Error` y no cuenta.
#[tokio::test]
async fn a_suspend_that_fails_before_the_deadline_is_an_error_and_does_not_count() {
    let os = Arc::new(FakeOs {
        unit: Err(ErrorKind::PermissionDenied),
        ..FakeOs::new()
    });
    let ex = executor(&os);
    let out = run_free(&ex, sys(SystemAction::Suspend)).await;
    assert_error_without_detail(&out, "suspend");
    assert!(!ex.recent().power_recently);
}

// ---- cancelar ----

#[tokio::test(start_paused = true)]
async fn an_order_cancelled_in_flight_says_it_may_have_reached_the_system() {
    for action in [SystemAction::Lock, SystemAction::Suspend] {
        let (fake, release) = FakeOs::gated();
        let os = Arc::new(fake);
        let ex = executor(&os);
        let cancel = CancellationToken::new();
        let auth = authorize(sys(action.clone()), &env_for(&ex), None).expect("Allow");
        let canceller = async {
            // La orden ya salió hacia el sistema cuando llega el «para»; con tope, para que un fallo no cuelgue.
            for _ in 0..5000 {
                if !os.calls().is_empty() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(1));
                tokio::task::yield_now().await;
            }
            cancel.cancel();
        };
        let (out, ()) = tokio::join!(ex.run(auth, &cancel), canceller);
        assert_eq!(
            out.outcome,
            Outcome::Cancelled,
            "{action:?}: {}",
            out.content
        );
        assert_eq!(out.content, "cancelado; la orden pudo llegar a ejecutarse");
        assert!(!ex.recent().power_recently, "lo cancelado no cuenta");
        drop(release);
    }
}

#[tokio::test]
async fn a_read_cancelled_before_it_starts_never_reaches_the_system() {
    let os = Arc::new(FakeOs::new());
    let ex = executor(&os);
    let cancel = CancellationToken::new();
    cancel.cancel();
    let auth = authorize(sys(SystemAction::Battery), &env_for(&ex), None).expect("Allow");
    let out = ex.run(auth, &cancel).await;
    assert_eq!(out.outcome, Outcome::Cancelled, "{}", out.content);
    assert_eq!(out.content, "[cancelado]");
    assert!(os.calls().is_empty());
}

// ---- 4. Volumen y micrófono ----

#[tokio::test]
async fn a_volume_over_100_is_an_error_and_never_reaches_the_system() {
    for value in [101, 200, u8::MAX] {
        let os = Arc::new(FakeOs::new());
        let ex = executor(&os);
        let out = run_free(&ex, sys(SystemAction::VolumeSet { value })).await;
        assert_eq!(out.outcome, Outcome::Error, "{value}: {}", out.content);
        assert_eq!(out.content, "el volumen va de 0 a 100; no se cambió");
        assert!(os.calls().is_empty(), "{value}: {:?}", os.calls());
    }
}

#[tokio::test]
async fn volume_set_passes_the_percentage_through_including_the_edges() {
    for value in [0, 1, 50, 100] {
        let os = Arc::new(FakeOs::new());
        let ex = executor(&os);
        let out = run_free(&ex, sys(SystemAction::VolumeSet { value })).await;
        assert_eq!(out.outcome, Outcome::Ok, "{value}: {}", out.content);
        assert_eq!(out.content, format!("volumen al {value} %"));
        assert_eq!(os.calls(), vec![format!("set_speaker_volume({value})")]);
    }
}

#[tokio::test]
async fn volume_up_and_down_take_one_step_each() {
    for (action, step, said) in [
        (SystemAction::VolumeUp, "Up", "volumen subido"),
        (SystemAction::VolumeDown, "Down", "volumen bajado"),
    ] {
        let os = Arc::new(FakeOs::new());
        let ex = executor(&os);
        let out = run_free(&ex, sys(action.clone())).await;
        assert_eq!(out.outcome, Outcome::Ok, "{action:?}: {}", out.content);
        assert!(out.content.starts_with(said), "{action:?}: {}", out.content);
        assert_eq!(os.calls(), vec![format!("step_speaker_volume({step})")]);
    }
}

#[tokio::test]
async fn mute_says_the_state_it_left_the_sound_in() {
    for (muted, said) in [(true, "sonido silenciado"), (false, "sonido activado")] {
        let os = Arc::new(FakeOs {
            toggle: Ok(muted),
            ..FakeOs::new()
        });
        let ex = executor(&os);
        let out = run_free(&ex, sys(SystemAction::Mute)).await;
        assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
        assert_eq!(out.content, said);
        assert_eq!(os.calls(), vec!["toggle_speaker_mute"]);
    }
}

#[tokio::test]
async fn the_microphone_is_muted_and_unmuted_with_its_own_texts() {
    for (action, muted, said) in [
        (SystemAction::MicMute, true, "micrófono silenciado"),
        (SystemAction::MicUnmute, false, "micrófono activado"),
    ] {
        let os = Arc::new(FakeOs::new());
        let ex = executor(&os);
        let out = run_free(&ex, sys(action.clone())).await;
        assert_eq!(out.outcome, Outcome::Ok, "{action:?}: {}", out.content);
        assert_eq!(out.content, said);
        assert_eq!(os.calls(), vec![format!("set_microphone_mute({muted})")]);
    }
}

#[tokio::test]
async fn a_system_error_is_a_fixed_error_text_never_ok() {
    for action in [
        SystemAction::VolumeUp,
        SystemAction::VolumeDown,
        SystemAction::VolumeSet { value: 10 },
        SystemAction::Mute,
        SystemAction::MicMute,
        SystemAction::MicUnmute,
        SystemAction::Lock,
    ] {
        let os = Arc::new(FakeOs {
            step: Err(ErrorKind::PermissionDenied),
            toggle: Err(ErrorKind::TimedOut),
            unit: Err(ErrorKind::Other),
            ..FakeOs::new()
        });
        let ex = executor(&os);
        let out = run_free(&ex, sys(action.clone())).await;
        assert_error_without_detail(&out, &format!("{action:?}"));
    }
}

// ---- 5. Batería (RF-08) ----

#[tokio::test]
async fn a_pc_without_battery_says_so() {
    let os = Arc::new(FakeOs {
        power: Ok(power(Some(true), Some(false), Some(false), None)),
        ..FakeOs::new()
    });
    let out = run_free(&executor(&os), sys(SystemAction::Battery)).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(out.content, "este equipo no tiene batería");
    assert_eq!(os.calls(), vec!["power_status"]);
}

#[tokio::test]
async fn the_battery_reports_the_percentage_and_how_it_is_charging() {
    for (status, said) in [
        (
            power(Some(true), Some(true), Some(true), Some(76)),
            "Batería: 76 % (cargando)",
        ),
        (
            power(Some(false), Some(true), Some(false), Some(40)),
            "Batería: 40 % (descargando)",
        ),
        (
            power(Some(true), Some(true), Some(false), Some(100)),
            "Batería: 100 % (sin cargar)",
        ),
        (
            power(None, Some(true), None, Some(50)),
            "Batería: 50 % (estado desconocido)",
        ),
        (
            power(None, Some(true), Some(false), Some(0)),
            "Batería: 0 % (estado desconocido)",
        ),
    ] {
        let os = Arc::new(FakeOs {
            power: Ok(status),
            ..FakeOs::new()
        });
        let out = run_free(&executor(&os), sys(SystemAction::Battery)).await;
        assert_eq!(out.outcome, Outcome::Ok, "{status:?}: {}", out.content);
        assert_eq!(out.content, said, "{status:?}");
    }
}

/// Lo que no se sabe no se inventa: ni «sin batería» ni un porcentaje por defecto.
#[tokio::test]
async fn an_unknown_battery_is_an_error_never_an_invented_value() {
    for (what, power) in [
        (
            "sin saber si hay batería",
            Ok(power(Some(true), None, None, None)),
        ),
        (
            "con batería y sin porcentaje",
            Ok(power(Some(false), Some(true), Some(false), None)),
        ),
        ("error del sistema", Err(ErrorKind::Other)),
    ] {
        let os = Arc::new(FakeOs {
            power,
            ..FakeOs::new()
        });
        let out = run_free(&executor(&os), sys(SystemAction::Battery)).await;
        assert_eq!(out.outcome, Outcome::Error, "{what}: {}", out.content);
        assert_eq!(out.content, "no se pudo leer la batería", "{what}");
    }
}

// ---- 6. Música ----

fn playing_order(os: &FakeOs) -> Vec<String> {
    os.calls()
        .into_iter()
        .filter(|c| c.starts_with("media_send"))
        .collect()
}

#[tokio::test]
async fn the_player_that_is_playing_is_chosen_before_one_that_is_paused() {
    let os = Arc::new(FakeOs {
        sessions: Ok(vec![
            session("a.paused", "x", "y", MediaStatus::Paused),
            session("z.playing", "x", "y", MediaStatus::Playing),
            session("b.stopped", "x", "y", MediaStatus::Stopped),
        ]),
        ..FakeOs::new()
    });
    let out = run_free(&executor(&os), music(DesktopAction::MediaPause)).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(playing_order(&os), vec!["media_send(z.playing, Pause)"]);
}

#[tokio::test]
async fn without_anything_playing_the_first_paused_by_name_is_chosen() {
    let os = Arc::new(FakeOs {
        sessions: Ok(vec![
            session("c.paused", "x", "y", MediaStatus::Paused),
            session("a.stopped", "x", "y", MediaStatus::Stopped),
            session("b.paused", "x", "y", MediaStatus::Paused),
        ]),
        ..FakeOs::new()
    });
    run_free(&executor(&os), music(DesktopAction::MediaPlay)).await;
    assert_eq!(playing_order(&os), vec!["media_send(b.paused, Play)"]);
}

#[tokio::test]
async fn with_two_playing_the_first_by_name_is_chosen() {
    let os = Arc::new(FakeOs {
        sessions: Ok(vec![
            session("z.app", "x", "y", MediaStatus::Playing),
            session("m.app", "x", "y", MediaStatus::Playing),
        ]),
        ..FakeOs::new()
    });
    run_free(&executor(&os), music(DesktopAction::MediaNext)).await;
    assert_eq!(playing_order(&os), vec!["media_send(m.app, Next)"]);
}

#[tokio::test]
async fn each_music_order_goes_to_its_own_smtc_order_and_says_so() {
    for (action, order, said) in [
        (DesktopAction::MediaPlay, "Play", "Reproducir"),
        (DesktopAction::MediaPause, "Pause", "Pausa"),
        (DesktopAction::MediaNext, "Next", "Siguiente"),
        (DesktopAction::MediaPrev, "Prev", "Anterior"),
    ] {
        let os = Arc::new(FakeOs {
            sessions: Ok(vec![session("Spotify.exe", "t", "a", MediaStatus::Playing)]),
            ..FakeOs::new()
        });
        let out = run_free(&executor(&os), music(action.clone())).await;
        assert_eq!(out.outcome, Outcome::Ok, "{action:?}: {}", out.content);
        assert!(
            out.content
                .starts_with(&format!("orden {said} enviada a Spotify.exe")),
            "{action:?}: {}",
            out.content
        );
        // Solo consta que la orden salió: no se afirma qué suena.
        assert!(!out.content.contains("Suena"), "{}", out.content);
        assert_eq!(
            os.calls(),
            vec![
                "media_sessions".to_owned(),
                format!("media_send(Spotify.exe, {order})")
            ],
            "{action:?}"
        );
    }
}

#[tokio::test]
async fn a_refused_unconfirmed_or_vanished_order_is_an_error_with_its_own_text() {
    for (send, said) in [
        (Ok(false), "el reproductor rechazó la orden"),
        (
            Err(ErrorKind::NotFound),
            "el reproductor ya no está abierto",
        ),
    ] {
        let os = Arc::new(FakeOs {
            sessions: Ok(vec![session("Spotify.exe", "t", "a", MediaStatus::Playing)]),
            send,
            ..FakeOs::new()
        });
        let out = run_free(&executor(&os), music(DesktopAction::MediaPause)).await;
        assert_eq!(out.outcome, Outcome::Error, "{send:?}: {}", out.content);
        assert_eq!(out.content, said, "{send:?}");
    }
    // Sin respuesta a tiempo la orden pudo llegar: el modelo no debe repetirla sin comprobarlo.
    let os = Arc::new(FakeOs {
        sessions: Ok(vec![session("Spotify.exe", "t", "a", MediaStatus::Playing)]),
        send: Err(ErrorKind::TimedOut),
        ..FakeOs::new()
    });
    let out = run_free(&executor(&os), music(DesktopAction::MediaPause)).await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert!(out.content.contains("pudo llegar"), "{}", out.content);
    assert!(out.content.contains("media_status"), "{}", out.content);
    assert!(!out.content.contains(MARKER));
}

/// Una orden de música cancelada con la llamada en vuelo pudo llegar ya al reproductor.
#[tokio::test(start_paused = true)]
async fn a_music_order_cancelled_in_flight_says_it_may_have_reached_the_player() {
    let (fake, release) = FakeOs::gated();
    let os = Arc::new(FakeOs {
        sessions: Ok(vec![session("Spotify.exe", "t", "a", MediaStatus::Playing)]),
        ..fake
    });
    let ex = executor(&os);
    let cancel = CancellationToken::new();
    let auth = authorize(music(DesktopAction::MediaNext), &env_for(&ex), None).expect("Allow");
    let canceller = async {
        // Con tope, para que un fallo no cuelgue la prueba.
        for _ in 0..5000 {
            if os.calls().iter().any(|c| c.starts_with("media_send")) {
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
            tokio::task::yield_now().await;
        }
        cancel.cancel();
    };
    let (out, ()) = tokio::join!(ex.run(auth, &cancel), canceller);
    assert_eq!(out.outcome, Outcome::Cancelled, "{}", out.content);
    assert_eq!(
        out.content,
        "cancelado; la orden pudo llegar ya al reproductor"
    );
    drop(release);
}

#[tokio::test]
async fn any_other_send_error_is_an_error_without_the_system_detail() {
    let os = Arc::new(FakeOs {
        sessions: Ok(vec![session("Spotify.exe", "t", "a", MediaStatus::Playing)]),
        send: Err(ErrorKind::PermissionDenied),
        ..FakeOs::new()
    });
    let out = run_free(&executor(&os), music(DesktopAction::MediaPlay)).await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert!(!out.content.contains(MARKER), "{}", out.content);
}

#[tokio::test]
async fn a_failure_listing_the_sessions_is_an_error_for_status_and_for_orders() {
    for action in [
        DesktopAction::MediaStatus,
        DesktopAction::MediaPlay,
        DesktopAction::MediaPause,
    ] {
        let os = Arc::new(FakeOs {
            sessions: Err(ErrorKind::Other),
            ..FakeOs::new()
        });
        let out = run_free(&executor(&os), music(action.clone())).await;
        assert_eq!(out.outcome, Outcome::Error, "{action:?}: {}", out.content);
        assert!(!out.content.contains(MARKER), "{action:?}: {}", out.content);
        assert!(
            playing_order(&os).is_empty(),
            "{action:?}: no se manda nada"
        );
    }
}

#[tokio::test]
async fn without_a_player_status_answers_and_orders_fail() {
    for sessions in [
        Vec::new(),
        vec![
            session("a.stopped", "t", "a", MediaStatus::Stopped),
            session("b.other", "t", "a", MediaStatus::Other),
        ],
    ] {
        let os = Arc::new(FakeOs {
            sessions: Ok(sessions.clone()),
            ..FakeOs::new()
        });
        let ex = executor(&os);
        let status = run_free(&ex, music(DesktopAction::MediaStatus)).await;
        assert_eq!(status.outcome, Outcome::Ok, "{}", status.content);
        assert_eq!(
            status.content,
            "no hay ningún reproductor con música sonando ni en pausa"
        );
        for action in [
            DesktopAction::MediaPlay,
            DesktopAction::MediaPause,
            DesktopAction::MediaNext,
            DesktopAction::MediaPrev,
        ] {
            let out = run_free(&ex, music(action.clone())).await;
            assert_eq!(out.outcome, Outcome::Error, "{action:?}: {}", out.content);
        }
        assert!(
            playing_order(&os).is_empty(),
            "{sessions:?}: no se manda nada"
        );
    }
}

#[tokio::test]
async fn media_status_describes_what_plays_and_sends_nothing() {
    for (status, track, said) in [
        (
            MediaStatus::Playing,
            ("Canción", "Artista"),
            "Suena en Spotify.exe: \"Canción\" — Artista",
        ),
        (
            MediaStatus::Paused,
            ("Canción", ""),
            "En pausa en Spotify.exe: \"Canción\"",
        ),
        (
            MediaStatus::Playing,
            ("", ""),
            "Suena en Spotify.exe: (sin título)",
        ),
    ] {
        let os = Arc::new(FakeOs {
            sessions: Ok(vec![session("Spotify.exe", track.0, track.1, status)]),
            ..FakeOs::new()
        });
        let out = run_free(&executor(&os), music(DesktopAction::MediaStatus)).await;
        assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
        assert_eq!(out.content, said);
        assert_eq!(os.calls(), vec!["media_sessions"]);
    }
}

/// El título, el artista y el nombre de la app son texto ajeno: no pueden llevar controles ni bidi.
#[tokio::test]
async fn text_from_the_player_is_cleaned_before_reaching_the_model() {
    let os = Arc::new(FakeOs {
        sessions: Ok(vec![session(
            "Spo\u{202E}tify.exe",
            "Can\u{202E}ción\u{7}",
            "Ar\u{1b}[31mtista\u{200B}",
            MediaStatus::Playing,
        )]),
        ..FakeOs::new()
    });
    let ex = executor(&os);
    for action in [DesktopAction::MediaStatus, DesktopAction::MediaPause] {
        let out = run_free(&ex, music(action.clone())).await;
        assert_eq!(out.outcome, Outcome::Ok, "{action:?}: {}", out.content);
        for bad in ['\u{202E}', '\u{7}', '\u{1b}', '\u{200B}'] {
            assert!(
                !out.content.contains(bad),
                "{action:?}: {bad:?} llegó al modelo: {}",
                out.content
            );
        }
        assert!(out.content.contains('\u{FFFD}'), "{}", out.content);
    }
    // La orden sí lleva el id tal cual: es lo que SMTC necesita para encontrar la sesión.
    assert_eq!(
        playing_order(&os),
        vec!["media_send(Spo\u{202E}tify.exe, Pause)"]
    );
}

// ---- 7. Sin `with_os`: nada se ejecuta ----

#[tokio::test]
async fn without_an_os_every_tool_is_not_executed() {
    let ex = Executor::new(FakeRunner::default());
    for a in [
        sys(SystemAction::Lock),
        sys(SystemAction::Suspend),
        sys(SystemAction::Battery),
        sys(SystemAction::VolumeUp),
        sys(SystemAction::VolumeSet { value: 10 }),
        sys(SystemAction::Mute),
        sys(SystemAction::MicMute),
        music(DesktopAction::MediaStatus),
        music(DesktopAction::MediaPlay),
    ] {
        let out = run_free(&ex, a.clone()).await;
        assert_eq!(out.outcome, Outcome::NotExecuted, "{a:?}: {}", out.content);
        assert!(
            out.content.contains("no se ejecutó"),
            "{a:?}: {}",
            out.content
        );
    }
    for a in [
        SystemAction::Poweroff,
        SystemAction::Reboot,
        SystemAction::Logout,
    ] {
        let out = run_approved(&ex, sys(a.clone())).await;
        assert_eq!(out.outcome, Outcome::NotExecuted, "{a:?}: {}", out.content);
    }
    assert!(!ex.recent().power_recently, "lo no ejecutado no cuenta");
}

/// Wi-Fi, Bluetooth (W-12b) y procesos (W-10c) todavía no existen en Windows: aun con sistema conectado,
/// no llegan a él. Las unidades W-12b y W-10c cambian esta prueba cuando las traigan.
#[tokio::test]
async fn wifi_bluetooth_and_processes_are_not_executed_yet() {
    let os = Arc::new(FakeOs::new());
    let ex = executor(&os);
    for a in [
        SystemAction::WifiList,
        SystemAction::WifiOn,
        SystemAction::BtList,
        SystemAction::ProcessList,
        SystemAction::ProcessKill { pid: 500 },
    ] {
        let out = run_free(&ex, sys(a.clone())).await;
        assert_eq!(out.outcome, Outcome::NotExecuted, "{a:?}: {}", out.content);
    }
    assert!(os.calls().is_empty(), "{:?}", os.calls());
}

// ---- 8. Con el sistema real: solo lecturas, para `--include-ignored` en el PC ----

#[test]
#[ignore = "usa el sistema real; solo lee. Se pasa en el PC con --include-ignored"]
fn the_real_os_reads_the_power_status() {
    let status = RealOs.power_status().expect("GetSystemPowerStatus");
    println!("{status:?}");
}

#[test]
#[ignore = "usa el sistema real; solo lee. Se pasa en el PC con --include-ignored"]
fn the_real_os_reads_the_speaker_volume() {
    let volume = RealOs.speaker_volume().expect("volumen del altavoz");
    assert!(volume <= 100, "{volume}");
}

#[test]
#[ignore = "usa el sistema real; solo lee. Se pasa en el PC con --include-ignored"]
fn the_real_os_lists_the_media_sessions() {
    let sessions = RealOs.media_sessions().expect("sesiones de SMTC");
    println!("{} sesiones", sessions.len());
}
