//! MB-07b (RF-06.7, CC-01.3, RF-05, ADR-45): `PreviewVoice(s voz, d length_scale, d noise_scale, d
//! noise_w)` por D-Bus. zbus de verdad sobre `UnixStream::pair()` (`crate::test_pipe`), sin bus; la
//! clase del emisor la fija `test_caller`. Se declara desde `dbus.rs` (`#[cfg(test)] #[path] mod`).
//! La tabla de quién llama, también en `tests/security_callers.rs` y `policy/caller.rs`.
//!
//! CONTRATO que fijan estas pruebas (para `gan-generator`):
//! - Solo `Window`; `Island`, `Terminal`, `SudoWindow` y un mensaje sin emisor, `AccessDenied`. Es lo
//!   primero que se mira (`check_caller`), antes que los argumentos y que el estado.
//! - Argumentos, en la frontera y antes de tocar nada: la voz cumple `is_voice_name` y existen
//!   `models_dir/<voz>.onnx` y `.onnx.json`; los tres valores son finitos y están dentro de
//!   `LENGTH_SCALE_RANGE`, `NOISE_SCALE_RANGE` y `NOISE_W_RANGE` (extremos incluidos). Si no,
//!   `InvalidArgs` SIN citar la voz ni los valores. Una llamada inválida no ocupa el hueco.
//! - Estado: si `may_reload(combined(turno, voz))` es falso (turno, aprobación, escucha o habla) o
//!   `MeetLink::is_on`, `LimitsExceeded`. Con la voz en `Off`, `Failed` (no hay quien la diga: el
//!   hueco no se ocupa). Con el micrófono sin audio (`Deaf`), `LimitsExceeded`: el bucle no la
//!   diría. Reposo (`Idle`, `Muted`, `PausedLocked`) vale.
//! - Una muestra a la vez: `VoiceLink::request_preview` toma el hueco (`PreviewBusy` si está tomado)
//!   y publica la muestra en `VoiceLink::previews()`; la segunda llamada, `LimitsExceeded`, hasta que
//!   la voz llame a `finish_preview`.
//! - No escribe `config.toml` ni `secrets.toml`.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use dayana_common::dbus_api::{INTERFACE, OBJECT_PATH};
use dayana_common::paths::Paths;
use tokio::net::UnixStream;
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;
use zbus::fdo;
use zbus::{DynamicType, Message};

use super::{CloseSlot, ReloadRequest, Service, ServiceInit};
use crate::alerts::AlertStore;
use crate::daemon::{
    PreviewBusy, QUEUE_CAP, TurnSlot, TurnState, VoiceLink, VoiceSample, VoiceState,
};
use crate::meet::{self, MeetBranch, MeetLink, MeetState, MeetView};
use crate::policy::approval::{ApprovalId, Approvals};
use crate::policy::caller::{CallerClass, DaemonContext, SudoSlot};
use crate::providers::Router;
use crate::test_pipe::{GUID, Pipe};

const WAIT: Duration = Duration::from_secs(5);
const VOICE: &str = "es_AR-daniela-high";

fn sample(voice: &str) -> VoiceSample {
    VoiceSample {
        voice: voice.to_owned(),
        length_scale: 1.25,
        noise_scale: 0.5,
        noise_w: 0.75,
    }
}

/// Un `Service` con `models_dir` en una carpeta temporal con la voz [`VOICE`] instalada, y las
/// costuras de estado (turno, voz y Meet) en manos de la prueba.
struct Fx {
    _dir: tempfile::TempDir,
    paths: Paths,
    voice: Arc<VoiceLink>,
    turn: watch::Sender<TurnState>,
    meet_link: MeetLink,
    /// La rama de Meet: viva, para escribir su vista a mano.
    meet_branch: MeetBranch,
    _reload: mpsc::Receiver<ReloadRequest>,
    /// Un receptor de las muestras creado al montar el servicio: `has_changed` dice si algo se publicó.
    seen: std::cell::RefCell<watch::Receiver<Option<VoiceSample>>>,
}

impl Fx {
    fn new() -> (Fx, Service) {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = Paths::resolve(
            dir.path(),
            Some(dir.path().as_os_str()),
            Some(dir.path().as_os_str()),
        );
        std::fs::create_dir_all(&paths.models_dir).expect("models_dir");
        for ext in ["onnx", "onnx.json"] {
            std::fs::write(paths.models_dir.join(format!("{VOICE}.{ext}")), b"x").expect("voz");
        }
        let (tx, _queue) = mpsc::channel(QUEUE_CAP);
        let approvals = Approvals::new();
        let (reload, reload_rx) = mpsc::channel(1);
        let (turn, turn_rx) = watch::channel(TurnState::Idle);
        let voice = VoiceLink::new();
        let seen = voice.previews();
        let (meet_link, meet_branch) = meet::link();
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
            paths: paths.clone(),
            reload,
            alerts: AlertStore::new(),
        })
        .with_meet(meet_link.clone());
        let fx = Fx {
            _dir: dir,
            paths,
            voice,
            turn,
            meet_link,
            meet_branch,
            _reload: reload_rx,
            seen: std::cell::RefCell::new(seen),
        };
        (fx, service)
    }

    fn window() -> (Fx, Service) {
        let (fx, mut service) = Fx::new();
        service.test_caller = Some(CallerClass::Window);
        (fx, service)
    }

    fn meet(&self, state: MeetState) {
        self.meet_branch.view_for_test().send_replace(MeetView {
            state,
            started_at: 1,
            pending: 1,
        });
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

async fn call<B>(client: &zbus::Connection, member: &str, body: &B) -> zbus::Result<Message>
where
    B: serde::Serialize + DynamicType,
{
    let call = client.call_method(None::<&str>, OBJECT_PATH, Some(INTERFACE), member, body);
    tokio::time::timeout(WAIT, call)
        .await
        .unwrap_or_else(|_| panic!("{member} no respondió a tiempo"))
}

async fn preview(
    client: &zbus::Connection,
    voice: &str,
    l: f64,
    n: f64,
    w: f64,
) -> zbus::Result<()> {
    call(client, "PreviewVoice", &(voice, l, n, w))
        .await
        .map(|_| ())
}

/// La muestra buena de siempre.
async fn ok_preview(client: &zbus::Connection) -> zbus::Result<()> {
    preview(client, VOICE, 1.25, 0.5, 0.75).await
}

fn is_denied(e: &zbus::Error) -> bool {
    matches!(e, zbus::Error::FDO(f) if matches!(**f, fdo::Error::AccessDenied(_)))
}

fn is_limits(e: &zbus::Error) -> bool {
    matches!(e, zbus::Error::FDO(f) if matches!(**f, fdo::Error::LimitsExceeded(_)))
}

fn is_invalid_args(e: &zbus::Error) -> bool {
    matches!(e, zbus::Error::FDO(f) if matches!(**f, fdo::Error::InvalidArgs(_)))
}

fn is_failed(e: &zbus::Error) -> bool {
    matches!(e, zbus::Error::FDO(f) if matches!(**f, fdo::Error::Failed(_)))
}

/// Nada se publicó para decir y el hueco sigue libre (una llamada rechazada no deja huella).
fn untouched(fx: &Fx, what: &str) {
    let published = fx.seen.borrow().has_changed().expect("canal vivo");
    assert!(!published, "{what}: se publicó una muestra");
    assert_eq!(
        fx.voice.request_preview(sample("x")),
        Ok(()),
        "{what}: el hueco quedó ocupado"
    );
    fx.voice.finish_preview();
    // La sonda de arriba también se publicó: se da por vista.
    fx.seen.borrow_mut().mark_unchanged();
}

// ---- el hueco de la muestra en `VoiceLink` ----

#[test]
fn the_link_gives_one_preview_slot_at_a_time_and_publishes_the_sample() {
    let link = VoiceLink::new();
    let rx = link.previews();
    assert!(rx.borrow().is_none());
    assert_eq!(link.request_preview(sample("a")), Ok(()));
    assert_eq!(*rx.borrow(), Some(sample("a")));
    assert_eq!(link.request_preview(sample("b")), Err(PreviewBusy));
    assert_eq!(
        *rx.borrow(),
        Some(sample("a")),
        "la segunda no sustituye a la primera"
    );
    link.finish_preview();
    assert_eq!(link.request_preview(sample("b")), Ok(()));
    assert_eq!(*rx.borrow(), Some(sample("b")));
    // Liberar dos veces no rompe nada.
    link.finish_preview();
    link.finish_preview();
    assert_eq!(link.request_preview(sample("c")), Ok(()));
}

// ---- quién llama ----

#[tokio::test]
async fn only_the_window_can_preview_a_voice() {
    for caller in [
        None,
        Some(CallerClass::Island),
        Some(CallerClass::Terminal),
        Some(CallerClass::SudoWindow(ApprovalId::new(7).expect("id"))),
    ] {
        let (fx, mut service) = Fx::new();
        service.test_caller = caller;
        let (_server, client) = connect(service).await;
        let e = ok_preview(&client).await.expect_err("debe denegarse");
        assert!(is_denied(&e), "{caller:?}: {e}");
        untouched(&fx, &format!("{caller:?}"));
    }
    let (fx, service) = Fx::window();
    let (_server, client) = connect(service).await;
    ok_preview(&client).await.expect("la ventana puede");
    assert_eq!(
        *fx.voice.previews().borrow(),
        Some(VoiceSample {
            voice: VOICE.into(),
            length_scale: 1.25,
            noise_scale: 0.5,
            noise_w: 0.75,
        })
    );
}

#[tokio::test]
async fn a_denied_caller_is_denied_even_with_bad_arguments() {
    let (_fx, mut service) = Fx::new();
    service.test_caller = Some(CallerClass::Island);
    let (_server, client) = connect(service).await;
    let e = preview(&client, "../x", f64::NAN, 9.0, -1.0)
        .await
        .expect_err("error");
    assert!(is_denied(&e), "AccessDenied antes que InvalidArgs: {e}");
}

// ---- argumentos ----

#[tokio::test]
async fn values_that_are_not_finite_or_out_of_range_are_invalid_args_without_quoting_them() {
    // (length, noise, noise_w); rangos: 0.5..=2.0, 0.0..=1.5, 0.0..=1.5.
    let bad: [(f64, f64, f64); 12] = [
        (f64::NAN, 0.5, 0.5),
        (1.0, f64::NAN, 0.5),
        (1.0, 0.5, f64::NAN),
        (f64::INFINITY, 0.5, 0.5),
        (1.0, f64::NEG_INFINITY, 0.5),
        (1.0, 0.5, f64::INFINITY),
        (0.49, 0.5, 0.5),
        (2.01, 0.5, 0.5),
        (1.0, -0.01, 0.5),
        (1.0, 1.51, 0.5),
        (1.0, 0.5, -0.01),
        (1.0, 0.5, 987.654_321),
    ];
    let (fx, service) = Fx::window();
    let (_server, client) = connect(service).await;
    for (l, n, w) in bad {
        let e = preview(&client, VOICE, l, n, w)
            .await
            .expect_err("fuera de rango");
        assert!(is_invalid_args(&e), "({l}, {n}, {w}): {e}");
        for number in ["987.654321", "-0.01", "2.01", "1.51", "0.49"] {
            assert!(
                !e.to_string().contains(number),
                "cita el valor {number}: {e}"
            );
        }
        untouched(&fx, &format!("({l}, {n}, {w})"));
    }
}

#[tokio::test]
async fn the_edges_of_every_range_are_accepted() {
    let (fx, service) = Fx::window();
    let (_server, client) = connect(service).await;
    for (l, n, w) in [(0.5, 0.0, 0.0), (2.0, 1.5, 1.5)] {
        preview(&client, VOICE, l, n, w)
            .await
            .expect("extremo válido");
        fx.voice.finish_preview();
    }
}

#[tokio::test]
async fn a_voice_that_is_not_a_plain_installed_name_is_invalid_args_without_quoting_it() {
    let (fx, service) = Fx::window();
    // Solo el `.onnx` y solo el `.json`: una voz a medias no se puede decir.
    std::fs::write(fx.paths.models_dir.join("solo-onnx.onnx"), b"x").expect("onnx");
    std::fs::write(fx.paths.models_dir.join("solo-json.onnx.json"), b"x").expect("json");
    // Una voz completa FUERA de `models_dir`: `../x` no la alcanza aunque sus dos archivos existan.
    let outside = fx.paths.models_dir.parent().expect("carpeta padre");
    for ext in ["onnx", "onnx.json"] {
        std::fs::write(outside.join(format!("x.{ext}")), b"x").expect("voz de fuera");
    }
    assert!(
        fx.paths.models_dir.join("../x.onnx").is_file(),
        "la trampa existe"
    );
    let long = "a".repeat(65);
    let names = [
        "",
        ".",
        "..",
        "../x",
        "a/b",
        "/etc/passwd",
        "voz con espacio",
        "voz\nnueva",
        "eñe",
        "no-instalada-marcador",
        "solo-onnx",
        "solo-json",
        long.as_str(),
    ];
    let (_server, client) = connect(service).await;
    for name in names {
        let e = preview(&client, name, 1.0, 0.5, 0.5).await.expect_err(name);
        assert!(is_invalid_args(&e), "{name:?}: {e}");
        for quoted in ["no-instalada-marcador", "solo-onnx", "solo-json", "passwd"] {
            assert!(!e.to_string().contains(quoted), "cita la voz {quoted}: {e}");
        }
        untouched(&fx, &format!("{name:?}"));
    }
}

// ---- estado ----

#[tokio::test]
async fn a_conversation_makes_the_preview_wait_with_limits_exceeded() {
    for voice_state in [VoiceState::Listening, VoiceState::Speaking] {
        let (fx, service) = Fx::window();
        let (_server, client) = connect(service).await;
        fx.voice.set_state_for_test(voice_state);
        let e = ok_preview(&client).await.expect_err("ocupada");
        assert!(is_limits(&e), "{voice_state:?}: {e}");
        untouched(&fx, &format!("{voice_state:?}"));
        fx.voice.set_state_for_test(VoiceState::Idle);
        ok_preview(&client).await.expect("en reposo ya vale");
    }
    for turn in [TurnState::Thinking, TurnState::Approval] {
        let (fx, service) = Fx::window();
        let (_server, client) = connect(service).await;
        fx.turn.send_replace(turn);
        let e = ok_preview(&client).await.expect_err("ocupada");
        assert!(is_limits(&e), "{turn:?}: {e}");
        untouched(&fx, &format!("{turn:?}"));
    }
}

#[tokio::test]
async fn a_meeting_makes_the_preview_wait_with_limits_exceeded() {
    for state in [MeetState::Recording, MeetState::Finishing] {
        let (fx, service) = Fx::window();
        let (_server, client) = connect(service).await;
        fx.meet(state);
        assert!(fx.meet_link.is_on());
        let e = ok_preview(&client).await.expect_err("Meet en marcha");
        assert!(is_limits(&e), "{state:?}: {e}");
        untouched(&fx, &format!("{state:?}"));
    }
}

#[tokio::test]
async fn at_rest_muted_or_paused_the_preview_is_accepted() {
    for voice_state in [
        VoiceState::Idle,
        VoiceState::Muted,
        VoiceState::PausedLocked,
    ] {
        let (fx, service) = Fx::window();
        let (_server, client) = connect(service).await;
        fx.voice.set_state_for_test(voice_state);
        ok_preview(&client)
            .await
            .unwrap_or_else(|e| panic!("{voice_state:?}: {e}"));
        assert!(fx.voice.previews().borrow().is_some(), "{voice_state:?}");
    }
}

#[tokio::test]
async fn with_a_deaf_microphone_the_preview_is_limits_exceeded_and_does_not_take_the_slot() {
    let (fx, service) = Fx::window();
    let (_server, client) = connect(service).await;
    fx.voice.set_state_for_test(VoiceState::Deaf);
    let e = ok_preview(&client).await.expect_err("sin audio");
    assert!(is_limits(&e), "{e}");
    untouched(&fx, "micrófono sin audio");
}

#[tokio::test]
async fn without_a_voice_the_preview_fails_and_does_not_take_the_slot() {
    let (fx, service) = Fx::window();
    let (_server, client) = connect(service).await;
    fx.voice.set_state_for_test(VoiceState::Off);
    let e = ok_preview(&client).await.expect_err("sin voz");
    assert!(is_failed(&e), "{e}");
    untouched(&fx, "voz apagada");
}

#[tokio::test]
async fn a_second_preview_while_one_sounds_is_limits_exceeded_until_the_voice_frees_the_slot() {
    let (fx, service) = Fx::window();
    let (_server, client) = connect(service).await;
    ok_preview(&client).await.expect("primera");
    let e = preview(&client, VOICE, 1.0, 1.0, 1.0)
        .await
        .expect_err("segunda");
    assert!(is_limits(&e), "{e}");
    assert_eq!(
        fx.voice
            .previews()
            .borrow()
            .as_ref()
            .map(|s| s.length_scale),
        Some(1.25),
        "la segunda no sustituye a la primera"
    );
    fx.voice.finish_preview();
    preview(&client, VOICE, 1.0, 1.0, 1.0)
        .await
        .expect("tercera, con el hueco libre");
}

#[tokio::test]
async fn previewing_does_not_write_the_configuration() {
    let (fx, service) = Fx::window();
    let (_server, client) = connect(service).await;
    ok_preview(&client).await.expect("muestra");
    assert!(!fx.paths.config_file.exists(), "se escribió config.toml");
    assert!(!fx.paths.secrets_file.exists(), "se escribió secrets.toml");
}
