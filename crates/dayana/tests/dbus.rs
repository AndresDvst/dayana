#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

//! F1-U09b: funciones puras del servidor D-Bus (RF-08.4, RNF-04, ADR-02). Sin D-Bus real.

use std::cell::Cell;
use std::io;
use std::os::fd::AsFd;
use std::time::Duration;

use dayana::agent::TurnError;
use dayana::daemon::{EnqueueError, StartError, State};
use dayana::dbus::{
    bus_error_to_start, check_sender, enqueue_error_to_dbus, pidfd_pid, providers_view, state_str,
    turn_error_to_dbus,
};
use dayana::policy::caller::{CallerClass, Method};
use dayana::providers::{DisableReason, RouterError, SlotState, SlotStatus};
use dayana_common::config::ProviderKind;
use zbus::fdo::Error as Fdo;

// ---- State y Providers ----

#[test]
fn state_str_maps_both_states() {
    assert_eq!(state_str(State::Idle), "idle");
    assert_eq!(state_str(State::Thinking), "thinking");
}

fn view_of(state: SlotState) -> (String, String, String) {
    let slot = SlotStatus {
        kind: ProviderKind::Groq,
        model: "m-1".into(),
        state,
    };
    let mut v = providers_view(&[slot]);
    assert_eq!(v.len(), 1);
    v.remove(0)
}

#[test]
fn providers_view_has_the_exact_text_for_every_slot_state() {
    let disabled = |reason| SlotState::Disabled {
        reason,
        remaining: Duration::from_secs(30 * 60),
    };
    let retry = "(se reintenta en 30 min; si cambiaste la clave, reinicia Dayana)";
    let cases = [
        (SlotState::Ready, "ok".to_owned()),
        (
            disabled(DisableReason::Auth),
            format!("clave inválida o sin permiso {retry}"),
        ),
        (
            disabled(DisableReason::Payment),
            format!("sin saldo {retry}"),
        ),
        (
            disabled(DisableReason::ModelNotFound),
            format!("modelo no encontrado {retry}"),
        ),
        (SlotState::MissingKey, "sin clave".to_owned()),
        (SlotState::Failed, "fallo interno".to_owned()),
    ];
    for (state, text) in cases {
        let (name, model, shown) = view_of(state.clone());
        assert_eq!(name, "groq");
        assert_eq!(model, "m-1");
        assert_eq!(shown, text, "{state:?}");
        assert_eq!(
            shown,
            state.to_string(),
            "el mismo formateador que el enrutador"
        );
    }
}

#[test]
fn providers_view_rounds_minutes_up_and_never_shows_0() {
    let ms = Duration::from_millis;
    for (left, text) in [
        (Duration::from_nanos(1), "1 min"),
        (ms(1_000), "1 min"),
        (ms(60_000), "1 min"),
        (ms(60_001), "2 min"),
        (ms(90_000), "2 min"),
        (ms(600_000), "10 min"),
    ] {
        let cooling = view_of(SlotState::CoolingDown { remaining: left }).2;
        assert_eq!(cooling, format!("enfriando ({text})"), "{left:?}");
        let state = SlotState::Disabled {
            reason: DisableReason::Auth,
            remaining: left,
        };
        let shown = view_of(state).2;
        assert!(
            shown.contains(&format!("se reintenta en {text};")),
            "{shown}"
        );
    }
}

#[test]
fn providers_view_keeps_order_and_empty_input() {
    assert!(providers_view(&[]).is_empty());
    let slots = [ProviderKind::Groq, ProviderKind::OpenRouter].map(|kind| SlotStatus {
        kind,
        model: "x".into(),
        state: SlotState::Ready,
    });
    let names: Vec<_> = providers_view(&slots).into_iter().map(|t| t.0).collect();
    assert_eq!(names, ["groq", "openrouter"]);
}

// ---- errores ----

#[test]
fn enqueue_errors_map_to_dbus_errors() {
    assert!(matches!(
        enqueue_error_to_dbus(EnqueueError::Empty),
        Fdo::InvalidArgs(_)
    ));
    assert!(matches!(
        enqueue_error_to_dbus(EnqueueError::TooLong),
        Fdo::InvalidArgs(m) if m == "el mensaje es demasiado largo (máx. 32 KiB)"
    ));
    assert!(matches!(
        enqueue_error_to_dbus(EnqueueError::Busy),
        Fdo::LimitsExceeded(m) if m == "Dayana está ocupada"
    ));
    assert!(matches!(
        enqueue_error_to_dbus(EnqueueError::Closed),
        Fdo::Failed(_)
    ));
}

#[test]
fn turn_error_becomes_failed_with_its_spanish_display() {
    let e = TurnError::StillTooLong;
    assert!(matches!(turn_error_to_dbus(&e), Fdo::Failed(m) if m == e.to_string()));
}

#[test]
fn timed_out_turn_has_its_own_dbus_error_and_text() {
    let e = TurnError::TimedOut;
    assert_eq!(
        e.to_string(),
        "la respuesta tardó demasiado; inténtalo de nuevo"
    );
    assert!(matches!(turn_error_to_dbus(&e), Fdo::TimedOut(m) if m == e.to_string()));
    let cancelled = turn_error_to_dbus(&TurnError::Cancelled);
    assert!(matches!(cancelled, Fdo::Failed(m) if m == "cancelado"));
}

#[test]
fn turn_error_from_the_router_carries_the_router_text() {
    let router = RouterError::NoneAvailable {
        next: Some((ProviderKind::Groq, Duration::from_secs(120))),
        last: None,
        down: vec![],
    };
    let expected = router.to_string();
    assert!(!expected.is_empty());
    let e = TurnError::Router(router);
    assert!(matches!(turn_error_to_dbus(&e), Fdo::Failed(m) if m == expected));
}

// ---- check_sender ----

const PID: u32 = 4242;

/// Lector de pidfd para `check_sender`: el bus no dio pidfd.
fn no_pidfd() -> Option<io::Result<i32>> {
    None
}

/// Lector de pidfd que siempre da `pid`.
fn pidfd_of(pid: i32) -> impl FnMut() -> Option<io::Result<i32>> {
    move || Some(Ok(pid))
}

#[test]
fn check_sender_denies_when_the_bus_gives_no_pid() {
    let r = check_sender(Method::SendText, None, no_pidfd, |_| {
        panic!("sin pid no se clasifica")
    });
    assert!(r.is_err());
}

#[test]
fn check_sender_accepts_a_window_for_send_text() {
    let r = check_sender(Method::SendText, Some(PID), no_pidfd, |p| {
        assert_eq!(p, PID, "debe clasificar el pid recibido");
        CallerClass::Window
    });
    assert_eq!(r.expect("permitida"), CallerClass::Window);
}

#[test]
fn check_sender_denies_island_and_denied_classes_for_send_text() {
    for class in [
        CallerClass::Island,
        CallerClass::Denied,
        CallerClass::SudoWindow(7),
    ] {
        let r = check_sender(Method::SendText, Some(PID), no_pidfd, |_| class);
        assert!(r.is_err(), "{class:?} no debía poder llamar a SendText");
    }
}

#[test]
fn check_sender_requires_pidfd_to_match_the_pid() {
    let window = |_| CallerClass::Window;
    let same = check_sender(Method::SendText, Some(PID), pidfd_of(PID as i32), window);
    assert_eq!(same.expect("coincide"), CallerClass::Window);
    let other = check_sender(
        Method::SendText,
        Some(PID),
        pidfd_of(PID as i32 + 1),
        window,
    );
    assert!(other.is_err(), "pid distinto del pidfd");
}

#[test]
fn check_sender_denies_a_pidfd_of_a_process_that_no_longer_exists() {
    // El kernel da `Pid: -1` cuando el proceso del pidfd ya se recogió.
    let r = check_sender(Method::SendText, Some(PID), pidfd_of(-1), |_| {
        CallerClass::Window
    });
    assert!(r.is_err(), "-1 no es un PID");
}

#[test]
fn check_sender_denies_when_the_pid_changes_after_classifying() {
    let classified = Cell::new(false);
    let reads = Cell::new(0);
    let read = || {
        reads.set(reads.get() + 1);
        // Antes de clasificar coincide; después, el PID ya es de otro proceso.
        Some(Ok(if classified.get() {
            PID as i32 + 1
        } else {
            PID as i32
        }))
    };
    let r = check_sender(Method::SendText, Some(PID), read, |_| {
        classified.set(true);
        CallerClass::Window
    });
    assert!(r.is_err(), "el pidfd debe releerse después de clasificar");
    assert_eq!(reads.get(), 2);
}

#[test]
fn check_sender_denies_when_the_pidfd_cannot_be_read() {
    let gone = || Some(Err(io::Error::from(io::ErrorKind::NotFound)));
    let r = check_sender(Method::SendText, Some(PID), gone, |_| CallerClass::Window);
    assert!(r.is_err(), "el proceso murió: no se puede afirmar quién es");
}

#[test]
fn check_sender_without_pidfd_relies_on_the_classifier_alone() {
    assert!(
        check_sender(Method::SendText, Some(PID), no_pidfd, |_| {
            CallerClass::Window
        })
        .is_ok()
    );
    assert!(
        check_sender(Method::SendText, Some(PID), no_pidfd, |_| {
            CallerClass::Denied
        })
        .is_err()
    );
}

#[test]
fn denied_reason_is_a_fixed_text_without_message_data() {
    let reasons: Vec<_> = [
        check_sender(Method::SendText, None, no_pidfd, |_| CallerClass::Window),
        check_sender(Method::SendText, Some(PID), no_pidfd, |_| {
            CallerClass::Denied
        }),
        check_sender(Method::SendText, Some(PID), pidfd_of(1), |_| {
            CallerClass::Window
        }),
        check_sender(
            Method::SendText,
            Some(PID),
            || Some(Err(io::Error::other("secreto-en-el-error"))),
            |_| CallerClass::Window,
        ),
    ]
    .into_iter()
    .map(|r| r.expect_err("debía denegar"))
    .collect();
    for d in reasons {
        let text = d.to_string();
        assert!(!text.is_empty());
        assert!(!text.contains(&PID.to_string()), "{text}");
        assert!(!text.contains("secreto"), "{text}");
    }
}

// ---- pidfd_pid ----

#[test]
fn pidfd_pid_of_our_own_process_is_our_pid() {
    let me = rustix::process::getpid();
    let fd = rustix::process::pidfd_open(me, rustix::process::PidfdFlags::empty())
        .expect("pidfd_open del propio proceso");
    let pid = pidfd_pid(fd.as_fd()).expect("leer fdinfo");
    assert_eq!(pid as u32, std::process::id());
}

#[test]
fn pidfd_pid_of_a_child_is_the_child_pid_not_ours() {
    let mut child = std::process::Command::new("sleep")
        .arg("5")
        .spawn()
        .expect("lanzar sleep");
    let raw = i32::try_from(child.id()).expect("pid cabe en i32");
    let read = rustix::process::Pid::from_raw(raw)
        .ok_or_else(|| io::Error::other("pid 0"))
        .and_then(|pid| {
            rustix::process::pidfd_open(pid, rustix::process::PidfdFlags::empty())
                .map_err(io::Error::from)
        })
        .and_then(|fd| pidfd_pid(fd.as_fd()));
    // Primero se recoge al hijo, para no dejarlo vivo si la comprobación falla.
    child.kill().expect("matar sleep");
    child.wait().expect("recoger sleep");
    let pid = read.expect("pidfd del hijo");
    assert_eq!(pid, raw);
    assert_ne!(pid as u32, std::process::id());
}

#[test]
fn pidfd_pid_fails_on_an_fd_without_a_pid_line() {
    let file = std::fs::File::open("/dev/null").expect("abrir");
    assert!(pidfd_pid(file.as_fd()).is_err());
}

// ---- arranque ----

#[test]
fn name_taken_means_already_running_with_exit_code_2() {
    let e = bus_error_to_start(zbus::Error::NameTaken);
    assert!(matches!(e, StartError::AlreadyRunning), "{e:?}");
    assert!(e.to_string().contains("ya hay un Dayana en marcha"));
    assert_eq!(e.exit_code(), 2);
}

#[test]
fn any_other_bus_error_is_a_generic_start_error_with_exit_code_2() {
    let e = bus_error_to_start(zbus::Error::Failure("sin bus".into()));
    assert!(!matches!(e, StartError::AlreadyRunning), "{e:?}");
    assert!(!e.to_string().contains("ya hay un Dayana"));
    assert_eq!(e.exit_code(), 2);
}
