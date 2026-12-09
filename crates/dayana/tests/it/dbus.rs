#![cfg(target_os = "linux")]
#![allow(clippy::expect_used)]
// en pruebas, un fallo de preparación debe abortar con mensaje
// Este binario de pruebas no barre (`reaper::sweep`): lanzar sin el registro no le quita un hijo a
// nadie.
#![allow(clippy::disallowed_methods)]

//! F1-U09b: funciones puras del servidor D-Bus (RF-08.4, RNF-04, ADR-02). Sin D-Bus real.

use std::cell::Cell;
use std::io;
use std::os::fd::AsFd;
use std::time::Duration;

use dayana::agent::TurnError;
use dayana::daemon::{
    DaemonMode, EnqueueError, StartError, State, load_files, may_reload, parse_daemon_args,
};
use dayana::dbus::{
    Peer, SenderDenied, ShellOwner, bus_error_to_start, check_sender, denied_to_dbus,
    enqueue_error_to_dbus, in_time, pidfd_pid, providers_view, shell_owner, state_str,
    turn_error_to_dbus, validate_reload_files,
};
use dayana::google::GoogleApp;
use dayana::policy::approval::{ApprovalId, ApprovalKind, ApprovalView};
use dayana::policy::caller::{CallerClass, Method};
use dayana::providers::{DisableReason, RouterError, SlotState, SlotStatus};
use dayana_common::config::ProviderKind;
use dayana_common::dbus_api::{ApprovalWire, KIND_NORMAL, KIND_SUDO, UNVERIFIED_CALLER};
use dayana_common::paths::Paths;
use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt;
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
    let retry = |hint: &str| format!("(se reintenta en 30 min; {hint})");
    let cases = [
        (SlotState::Ready, "ok".to_owned()),
        (
            disabled(DisableReason::Auth),
            format!(
                "clave inválida o sin permiso {}",
                retry("si cambiaste la clave, guárdala en Ajustes")
            ),
        ),
        (
            disabled(DisableReason::Payment),
            format!("sin saldo {}", retry("revisa el saldo del proveedor")),
        ),
        (
            disabled(DisableReason::ModelNotFound),
            format!(
                "modelo no encontrado {}",
                retry("revisa el nombre del modelo en Ajustes")
            ),
        ),
        (SlotState::MissingKey, "sin clave".to_owned()),
        (
            SlotState::Failed,
            "fallo interno; revisa el registro".to_owned(),
        ),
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

/// PN4a (decisión 1): un rechazo del adjunto va como `InvalidArgs` y un `pdftotext` fallido como
/// `Failed`, los dos con su texto fijo.
#[test]
fn attachment_errors_map_to_invalid_args_and_failed() {
    let refused = TurnError::AttachRefused("La imagen pasa de 5 MB");
    assert!(
        matches!(turn_error_to_dbus(&refused), Fdo::InvalidArgs(m) if m == "La imagen pasa de 5 MB")
    );
    let failed = TurnError::AttachFailed("`pdftotext` falló (código 99); no se leyó el PDF".into());
    assert!(matches!(turn_error_to_dbus(&failed), Fdo::Failed(m) if m.contains("código 99")));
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

fn id(n: u64) -> ApprovalId {
    ApprovalId::new(n).expect("el id de prueba no es 0")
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
    let r = check_sender(Method::SendText, Some(PID), pidfd_of(PID as i32), |p| {
        assert_eq!(p, PID, "debe clasificar el pid recibido");
        Some(CallerClass::Window)
    });
    assert_eq!(r.expect("permitida"), CallerClass::Window);
}

#[test]
fn check_sender_denies_island_and_sudo_window_for_send_text() {
    for class in [CallerClass::Island, CallerClass::SudoWindow(id(7))] {
        let r = check_sender(Method::SendText, Some(PID), pidfd_of(PID as i32), |_| {
            Some(class)
        });
        assert!(r.is_err(), "{class:?} no debía poder llamar a SendText");
    }
}

#[test]
fn check_sender_lets_island_window_and_terminal_cancel_but_not_the_sudo_window() {
    for class in [
        CallerClass::Island,
        CallerClass::Window,
        CallerClass::Terminal,
    ] {
        let r = check_sender(Method::Cancel, Some(PID), pidfd_of(PID as i32), |_| {
            Some(class)
        });
        assert_eq!(r.expect("permitida"), class);
    }
    let r = check_sender(Method::Cancel, Some(PID), pidfd_of(PID as i32), |_| {
        Some(CallerClass::SudoWindow(id(7)))
    });
    assert!(r.is_err(), "la ventana sudo no cancela turnos");
}

#[test]
fn check_sender_lets_a_terminal_send_text_and_nothing_that_decides() {
    let r = check_sender(Method::SendText, Some(PID), pidfd_of(PID as i32), |_| {
        Some(CallerClass::Terminal)
    });
    assert_eq!(r.expect("permitida"), CallerClass::Terminal);
    for method in [
        Method::Approve,
        Method::Reject,
        Method::SetMuted,
        Method::GetSudoRequest,
    ] {
        let r = check_sender(method, Some(PID), pidfd_of(PID as i32), |_| {
            Some(CallerClass::Terminal)
        });
        assert!(r.is_err(), "Terminal no debía poder llamar a {method:?}");
    }
}

#[test]
fn check_sender_denies_an_unrecognized_sender_for_every_method() {
    for method in [
        Method::SendText,
        Method::Approve,
        Method::Reject,
        Method::Cancel,
    ] {
        let r = check_sender(method, Some(PID), pidfd_of(PID as i32), |_| None);
        assert!(r.is_err(), "{method:?}");
    }
}

#[test]
fn check_sender_lets_island_window_and_sudo_window_approve_and_reject() {
    for method in [Method::Approve, Method::Reject] {
        for class in [
            CallerClass::Island,
            CallerClass::Window,
            CallerClass::SudoWindow(id(7)),
        ] {
            let r = check_sender(method, Some(PID), pidfd_of(PID as i32), |_| Some(class));
            assert_eq!(r.expect("permitida"), class, "{method:?}");
        }
    }
}

#[test]
fn check_sender_requires_pidfd_to_match_the_pid() {
    let window = |_| Some(CallerClass::Window);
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
        Some(CallerClass::Window)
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
        Some(CallerClass::Window)
    });
    assert!(r.is_err(), "el pidfd debe releerse después de clasificar");
    assert_eq!(reads.get(), 2);
}

#[test]
fn check_sender_denies_when_the_pidfd_cannot_be_read() {
    let gone = || Some(Err(io::Error::from(io::ErrorKind::NotFound)));
    let r = check_sender(Method::SendText, Some(PID), gone, |_| {
        Some(CallerClass::Window)
    });
    assert!(r.is_err(), "el proceso murió: no se puede afirmar quién es");
}

#[test]
fn check_sender_without_pidfd_is_denied_for_every_method_and_class() {
    // F2.6: sin `ProcessFD` se deniega todo, aunque el clasificador diga que es la ventana.
    for method in [
        Method::SendText,
        Method::Approve,
        Method::Reject,
        Method::Cancel,
    ] {
        let r = check_sender(method, Some(PID), no_pidfd, |_| Some(CallerClass::Window));
        let denied = r.expect_err("sin pidfd debía denegarse");
        let text = denied.to_string();
        assert!(
            !text.is_empty() && !text.contains(&PID.to_string()),
            "{text}"
        );
    }
}

#[test]
fn denied_reason_is_a_fixed_text_without_message_data() {
    let reasons: Vec<_> = [
        check_sender(Method::SendText, None, no_pidfd, |_| {
            Some(CallerClass::Window)
        }),
        check_sender(Method::SendText, Some(PID), pidfd_of(PID as i32), |_| None),
        check_sender(Method::SendText, Some(PID), pidfd_of(1), |_| {
            Some(CallerClass::Window)
        }),
        check_sender(
            Method::SendText,
            Some(PID),
            || Some(Err(io::Error::other("secreto-en-el-error"))),
            |_| Some(CallerClass::Window),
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

// ---- shell_owner: el dueño verificado de `org.gnome.Shell` (F4-U09, ADR-28) ----
//
// `answer` son las credenciales de `GetConnectionCredentials("org.gnome.Shell")` (uid, pid y su
// pidfd); `is_shell(pid)` comprueba que `/proc/<pid>/exe` es gnome-shell por inodo. Todo lo externo
// va inyectado.

const OWN_UID: u32 = 1000;
const SHELL_PID: u32 = 4321;
const PLAZO: Duration = Duration::from_millis(50);

type PidFd = Box<dyn Fn() -> Option<io::Result<i32>>>;

/// Credenciales de prueba con un pidfd que apunta a `fd_pid` (`None`: el bus no dio pidfd).
fn creds(uid: Option<u32>, pid: Option<u32>, fd_pid: Option<u32>) -> Result<Peer<PidFd>, Fdo> {
    let fd = fd_pid.map(|p| i32::try_from(p).expect("pid"));
    Ok(Peer {
        uid,
        pid,
        pidfd: Box::new(move || fd.map(Ok)),
    })
}

/// Las del dueño con su pidfd correcto.
fn shell_creds(uid: Option<u32>, pid: Option<u32>) -> Result<Peer<PidFd>, Fdo> {
    creds(uid, pid, pid)
}

#[test]
fn the_owner_is_verified_when_uid_and_exe_match() {
    let got = shell_owner(
        OWN_UID,
        &shell_creds(Some(OWN_UID), Some(SHELL_PID)),
        |pid| pid == SHELL_PID,
    );
    assert_eq!(got, ShellOwner::Verified(SHELL_PID));
    assert_eq!(got.pid(), Some(SHELL_PID));
}

#[test]
fn an_owner_with_another_uid_is_not_verified() {
    let got = shell_owner(
        OWN_UID,
        &shell_creds(Some(OWN_UID + 1), Some(SHELL_PID)),
        |_| true,
    );
    assert_eq!(got, ShellOwner::Absent);
    assert_eq!(got.pid(), None);
}

#[test]
fn an_owner_without_uid_or_pid_is_not_verified() {
    let no_uid = shell_owner(OWN_UID, &shell_creds(None, Some(SHELL_PID)), |_| true);
    assert_eq!(no_uid.pid(), None);
    let no_pid = shell_owner(OWN_UID, &shell_creds(Some(OWN_UID), None), |_| true);
    assert_eq!(no_pid, ShellOwner::Unknown, "sin PID no se sabe quién es");
}

#[test]
fn an_owner_whose_exe_is_not_gnome_shell_is_not_verified() {
    // Un falso dueño del nombre: mismo uid, pero su exe no es gnome-shell.
    let got = shell_owner(
        OWN_UID,
        &shell_creds(Some(OWN_UID), Some(SHELL_PID)),
        |_| false,
    );
    assert_eq!(got, ShellOwner::Absent);
}

#[test]
fn the_exe_is_checked_against_the_pid_the_bus_returned() {
    let seen = Cell::new(0);
    let got = shell_owner(
        OWN_UID,
        &shell_creds(Some(OWN_UID), Some(SHELL_PID)),
        |pid| {
            seen.set(pid);
            true
        },
    );
    assert_eq!(got, ShellOwner::Verified(SHELL_PID));
    assert_eq!(seen.get(), SHELL_PID);
}

#[test]
fn an_owner_not_pinned_by_its_pidfd_is_not_verified() {
    // Sin pidfd, o con uno de otro proceso (el dueño murió y su PID se reutilizó): no se mira /proc.
    for fd_pid in [None, Some(SHELL_PID + 1)] {
        let got = shell_owner(
            OWN_UID,
            &creds(Some(OWN_UID), Some(SHELL_PID), fd_pid),
            |_| panic!("sin fijar el proceso no se mira su exe"),
        );
        assert_eq!(got, ShellOwner::Unknown, "{fd_pid:?}");
    }
}

#[test]
fn no_owner_on_the_bus_is_absent_and_other_bus_errors_are_unknown() {
    // `NameHasNoOwner`, como en la VPS sin escritorio: se sabe que no hay isla.
    let none = shell_owner(
        OWN_UID,
        &Err::<Peer<PidFd>, _>(Fdo::NameHasNoOwner("org.gnome.Shell".into())),
        |_| panic!("sin credenciales no se mira /proc"),
    );
    assert_eq!(none, ShellOwner::Absent);
    // Cualquier otro error del bus: no se sabe.
    let other = shell_owner(
        OWN_UID,
        &Err::<Peer<PidFd>, _>(Fdo::Failed("bus roto".into())),
        |_| panic!("sin credenciales no se mira /proc"),
    );
    assert_eq!(other, ShellOwner::Unknown);
}

#[tokio::test]
async fn a_bus_that_does_not_answer_in_time_means_no_owner() {
    let late = in_time(PLAZO, std::future::pending::<Result<Peer<PidFd>, Fdo>>()).await;
    assert!(
        matches!(late, Err(Fdo::TimedOut(_))),
        "debía agotar el plazo"
    );
    let got = shell_owner(OWN_UID, &late, |_| {
        panic!("sin credenciales no se mira /proc")
    });
    assert_eq!(got, ShellOwner::Unknown);
}

#[tokio::test]
async fn in_time_passes_through_an_answer_that_arrives() {
    let ok = in_time(PLAZO, async { Ok::<_, Fdo>(7) }).await;
    assert_eq!(ok.expect("a tiempo"), 7);
}

// ---- denegado (AccessDenied) frente a no verificado (Failed) (F4-U09, SF 2) ----

#[test]
fn a_verified_denial_is_access_denied_and_an_unverified_one_is_failed() {
    assert!(matches!(
        denied_to_dbus(SenderDenied::Denied("emisor no reconocido")),
        Fdo::AccessDenied(_)
    ));
    match denied_to_dbus(SenderDenied::Unverified("sin credenciales del emisor")) {
        Fdo::Failed(text) => assert_eq!(text, UNVERIFIED_CALLER),
        other => panic!("debía ser Failed: {other:?}"),
    }
}

#[test]
fn check_sender_tells_unverified_from_denied() {
    // Sin PID o sin poder fijar el proceso: no se sabe quién es.
    for r in [
        check_sender(Method::Approve, None, no_pidfd, |_| {
            Some(CallerClass::Window)
        }),
        check_sender(Method::Approve, Some(PID), no_pidfd, |_| {
            Some(CallerClass::Window)
        }),
        check_sender(Method::Approve, Some(PID), pidfd_of(1), |_| {
            Some(CallerClass::Window)
        }),
    ] {
        assert!(matches!(r, Err(SenderDenied::Unverified(_))), "{r:?}");
    }
    // Fijado y no reconocido, o reconocido y sin permiso: comprobado y denegado.
    for r in [
        check_sender(Method::Approve, Some(PID), pidfd_of(PID as i32), |_| None),
        check_sender(Method::Approve, Some(PID), pidfd_of(PID as i32), |_| {
            Some(CallerClass::Terminal)
        }),
    ] {
        assert!(matches!(r, Err(SenderDenied::Denied(_))), "{r:?}");
    }
}

// ---- Approval (tsssxb, ApprovalWire) ----

fn view(kind: ApprovalKind, detail: &str, expires_at: u64) -> ApprovalView {
    ApprovalView {
        id: id(5),
        kind,
        title: "Ejecutar un comando".into(),
        detail: detail.into(),
        action: String::new(),
        expires_at,
        voice_ok: true,
    }
}

#[test]
fn state_approval_is_published_as_approval() {
    assert_eq!(state_str(State::Approval), "approval");
}

#[test]
fn no_pending_approval_is_the_all_zero_wire() {
    let none = ApprovalWire {
        id: 0,
        kind: String::new(),
        title: String::new(),
        detail: String::new(),
        expires_at: 0,
        voice_ok: false,
    };
    assert_eq!(ApprovalWire::default(), none);
    assert_eq!(ApprovalWire::default(), none);
}

#[test]
fn a_pending_approval_maps_each_field_and_the_kind_name() {
    let normal = view(ApprovalKind::Normal, "Comando: ls", 1_800_000_000);
    assert_eq!(
        ApprovalWire::from(&normal),
        ApprovalWire {
            id: 5,
            kind: "normal".to_owned(),
            title: "Ejecutar un comando".to_owned(),
            detail: "Comando: ls".to_owned(),
            expires_at: 1_800_000_000,
            voice_ok: true,
        }
    );
    assert_eq!(KIND_NORMAL, "normal");
    let sudo = view(ApprovalKind::Sudo, "x", 1);
    assert_eq!(ApprovalWire::from(&sudo).kind, KIND_SUDO);
    assert_eq!(KIND_SUDO, "sudo");
}

#[test]
fn the_wire_carries_whether_the_approval_can_be_answered_by_voice() {
    // CC-11.10: un correo no se contesta por voz; la pista de la UI depende de este dato.
    let mut mail = view(ApprovalKind::Normal, "Para: a@b.c", 1);
    mail.voice_ok = false;
    assert!(!ApprovalWire::from(&mail).voice_ok);
    assert!(ApprovalWire::from(&view(ApprovalKind::Normal, "ls", 1)).voice_ok);
}

#[test]
fn expires_at_beyond_i64_saturates_instead_of_panicking() {
    let far = view(ApprovalKind::Normal, "", u64::MAX);
    assert_eq!(ApprovalWire::from(&far).expires_at, i64::MAX);
}

#[test]
fn the_approval_detail_is_never_cut_or_changed() {
    // ~9,5 KB con multibyte y saltos: ni se recorta ni se normaliza (G2 de F2-U04).
    let detail = format!("{}\nñ{}", "a".repeat(8 * 1024), "é".repeat(600));
    assert!(detail.len() > 9 * 1024);
    let shown = ApprovalWire::from(&view(ApprovalKind::Normal, &detail, 1));
    assert_eq!(shown.detail, detail);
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

// ---- F4-U10: ReloadConfig, lo puro (D-18, ADR-31, R-42) ----
//
// CONTRATO que fijan estas pruebas y las de `dbus_f4_tests.rs`:
// - `daemon::may_reload(State) -> bool`: `Idle`, `Muted`, `PausedLocked`, `Deaf` y `VoiceOff` (U11, O-10).
// - `daemon::parse_daemon_args(&[OsString]) -> Result<bool, UsageError>`: el `bool` es «arranca
//   silenciada». (F5-U05b lo cambia: ahora devuelve `Result<DaemonMode, UsageError>`, ver abajo.) `daemon::UsageError` implementa `Debug`; `main` sale con él con un error de uso.
// - `dbus::validate_reload_files(&Paths) -> Result<(), fdo::Error>`: `Config::load` y `Secrets::load`
//   sobre `paths.config_file` y `paths.secrets_file`; si fallan, `fdo::Error::InvalidArgs(<Display>)` y nada más
//   (M4 de la G2 de cierre: la ventana lo distingue de `Failed`).

#[test]
fn reload_is_allowed_only_when_nothing_is_running() {
    for state in [
        State::Idle,
        State::Thinking,
        State::Approval,
        State::Listening,
        State::Speaking,
        State::Muted,
        State::PausedLocked,
        State::Deaf,
        State::VoiceOff,
    ] {
        // Sin `_ =>`: un estado nuevo no compila hasta decidir si deja recargar.
        let want = match state {
            // Deaf y VoiceOff (U11, O-10): no hay turno ni voz en curso que el re-exec corte.
            State::Idle | State::Muted | State::PausedLocked | State::Deaf | State::VoiceOff => {
                true
            }
            State::Thinking | State::Approval | State::Listening | State::Speaking => false,
        };
        assert_eq!(may_reload(state), want, "{state:?}");
    }
}

fn args(list: &[&str]) -> Vec<OsString> {
    list.iter().map(OsString::from).collect()
}

#[test]
fn daemon_args_default_to_not_muted_and_accept_only_muted() {
    assert_eq!(
        parse_daemon_args(&args(&[])).ok(),
        Some(DaemonMode::Run { muted: false })
    );
    assert_eq!(
        parse_daemon_args(&args(&["--muted"])).ok(),
        Some(DaemonMode::Run { muted: true })
    );
}

// MB-10a (ADR-49). Contrato: `daemon::DaemonMode { Run { muted: bool }, GoogleLogin { json:
// Option<PathBuf>, apps: Vec<GoogleApp> } }` (`Debug + PartialEq + Eq`) y `google::GoogleApp`
// (`Debug + Clone + Copy + PartialEq + Eq`, hoy solo `Calendar`).
// - `--google-login [<json>] [calendar]`: el JSON es opcional (como mucho uno, no vacío ni con forma
//   de opción) y `calendar` nombra una app. Sin ninguna app, `apps` es `[Calendar]`.
// - `--calendar-login <json>` sigue como alias: `GoogleLogin { json: Some(json), apps: [Calendar] }`.
// - El login es excluyente con `--muted`.
#[test]
fn google_login_takes_an_optional_json_and_the_list_of_apps() {
    let both = || vec![GoogleApp::Calendar, GoogleApp::Gmail, GoogleApp::Drive];
    let login = |json: Option<&str>, apps: Vec<GoogleApp>| DaemonMode::GoogleLogin {
        json: json.map(Into::into),
        apps,
    };
    for (given, want) in [
        // MC-02: sin apps pide todas las de `GoogleApp::ALL`.
        (vec!["--google-login"], login(None, both())),
        (
            vec!["--google-login", "calendar"],
            login(None, vec![GoogleApp::Calendar]),
        ),
        (
            vec!["--google-login", "gmail"],
            login(None, vec![GoogleApp::Gmail]),
        ),
        (
            vec!["--google-login", "drive"],
            login(None, vec![GoogleApp::Drive]),
        ),
        (
            vec!["--google-login", "gmail", "calendar", "gmail"],
            login(None, vec![GoogleApp::Gmail, GoogleApp::Calendar]),
        ),
        (
            vec!["--google-login", "/tmp/client.json"],
            login(Some("/tmp/client.json"), both()),
        ),
        (
            vec!["--google-login", "/tmp/client.json", "calendar"],
            login(Some("/tmp/client.json"), vec![GoogleApp::Calendar]),
        ),
        (
            vec!["--google-login", "calendar", "/tmp/client.json", "gmail"],
            login(
                Some("/tmp/client.json"),
                vec![GoogleApp::Calendar, GoogleApp::Gmail],
            ),
        ),
    ] {
        assert_eq!(
            parse_daemon_args(&args(&given)).ok(),
            Some(want),
            "{given:?}"
        );
    }
}

#[test]
fn calendar_login_with_exactly_one_path_is_still_an_alias_of_google_login() {
    assert_eq!(
        parse_daemon_args(&args(&["--calendar-login", "/tmp/client.json"])).ok(),
        Some(DaemonMode::GoogleLogin {
            json: Some("/tmp/client.json".into()),
            apps: vec![GoogleApp::Calendar],
        })
    );
}

#[test]
fn bad_login_arguments_are_a_usage_error() {
    for bad in [
        vec!["--calendar-login"],
        vec!["--calendar-login", "a", "b"],
        vec!["--calendar-login", "a", "--muted"],
        vec!["--muted", "--calendar-login", "a"],
        vec!["--calendar-login", "--muted"],
        vec!["a", "--calendar-login"],
        vec!["--calendar-login", ""],
        vec!["--calendar-login", "-x"],
        vec!["--google-login", "a", "b"],
        vec!["--google-login", "a", "--muted"],
        vec!["--muted", "--google-login"],
        vec!["--google-login", "--muted"],
        vec!["a", "--google-login"],
        vec!["--google-login", ""],
        vec!["--google-login", "-x"],
    ] {
        assert!(parse_daemon_args(&args(&bad)).is_err(), "{bad:?}");
    }
}

#[test]
fn any_other_daemon_arg_is_a_usage_error() {
    for bad in [
        vec!["--mute"],
        vec!["muted"],
        vec!["--muted", "--muted"],
        vec!["--muted", "x"],
        vec![""],
        vec!["-h"],
    ] {
        assert!(parse_daemon_args(&args(&bad)).is_err(), "{bad:?}");
    }
    // Bytes que no son UTF-8: tampoco es `--muted`.
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        assert!(parse_daemon_args(&[OsString::from_vec(vec![0xff, 0xfe])]).is_err());
    }
}

/// Un `config_dir` temporal con un `config.toml` válido y los secretos que se le den (modo 600).
fn reload_dir(config: &str, secrets: &str) -> (tempfile::TempDir, Paths) {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = Paths::resolve(
        dir.path(),
        Some(dir.path().as_os_str()),
        Some(dir.path().as_os_str()),
    );
    std::fs::create_dir_all(&paths.config_dir).expect("config_dir");
    std::fs::write(&paths.config_file, config).expect("config.toml");
    std::fs::write(&paths.secrets_file, secrets).expect("secrets.toml");
    std::fs::set_permissions(&paths.secrets_file, std::fs::Permissions::from_mode(0o600))
        .expect("chmod 600");
    (dir, paths)
}

const GOOD_CONFIG: &str = "[[providers]]\nkind = \"groq\"\nmodel = \"llama-x\"\n";
const FAKE_KEY: &str = "gsk_FAKEabcdef0123456789ABCDEFghijkl";

#[test]
fn valid_files_pass_the_reload_check() {
    let (_dir, paths) = reload_dir(GOOD_CONFIG, &format!("groq = \"{FAKE_KEY}\"\n"));
    assert!(validate_reload_files(&paths).is_ok());
}

#[test]
fn an_invalid_secrets_file_fails_without_leaking_the_key() {
    // Sin comillas: TOML inválido, y el mensaje de toml citaría el fragmento con la clave.
    let (_dir, paths) = reload_dir(GOOD_CONFIG, &format!("groq = {FAKE_KEY}\n"));
    let e = validate_reload_files(&paths).expect_err("secrets.toml inválido");
    let Fdo::InvalidArgs(text) = &e else {
        panic!("debe ser InvalidArgs, no {e:?}");
    };
    assert!(text.contains("secrets.toml"), "{text}");
    for leaked in [FAKE_KEY, "FAKEabcdef", "gsk_"] {
        assert!(!text.contains(leaked), "el texto lleva la clave: {text}");
    }
}

#[test]
fn a_secret_with_a_bad_value_or_open_permissions_fails_without_the_value() {
    let (_dir, paths) = reload_dir(GOOD_CONFIG, "groq = \"mala clave con espacios\"\n");
    let e = validate_reload_files(&paths).expect_err("clave no válida");
    let Fdo::InvalidArgs(text) = &e else {
        panic!("debe ser InvalidArgs, no {e:?}");
    };
    assert!(!text.contains("mala clave"), "{text}");

    let (_dir, paths) = reload_dir(GOOD_CONFIG, &format!("groq = \"{FAKE_KEY}\"\n"));
    std::fs::set_permissions(&paths.secrets_file, std::fs::Permissions::from_mode(0o644))
        .expect("chmod 644");
    let e = validate_reload_files(&paths).expect_err("permisos abiertos");
    let Fdo::InvalidArgs(text) = &e else {
        panic!("debe ser InvalidArgs, no {e:?}");
    };
    assert!(!text.contains(FAKE_KEY), "{text}");
}

#[test]
fn an_invalid_or_missing_config_fails_with_invalid_args() {
    let secrets = format!("groq = \"{FAKE_KEY}\"\n");
    // Un campo desconocido cuyo valor parece una clave: el texto no lo repite.
    let (_dir, paths) = reload_dir(&format!("clave = \"{FAKE_KEY}\"\n"), &secrets);
    let e = validate_reload_files(&paths).expect_err("config inválido");
    assert!(
        matches!(&e, Fdo::InvalidArgs(t) if !t.contains(FAKE_KEY)),
        "{e:?}"
    );

    let (_dir, paths) = reload_dir(GOOD_CONFIG, &secrets);
    std::fs::remove_file(&paths.config_file).expect("borrar config.toml");
    let e = validate_reload_files(&paths).expect_err("sin config.toml");
    assert!(matches!(e, Fdo::InvalidArgs(_)), "{e:?}");
}

/// M5 de la G2: la recarga acepta lo mismo que el arranque (`daemon::load_files`, la misma lectura).
/// Sin `secrets.toml` el arranque no sigue, así que la recarga tampoco: `InvalidArgs` con la ruta.
#[test]
fn a_missing_secrets_file_fails_like_the_startup_does() {
    let (_dir, paths) = reload_dir(GOOD_CONFIG, "");
    std::fs::remove_file(&paths.secrets_file).expect("borrar secrets.toml");
    assert!(load_files(&paths).is_err(), "el arranque tampoco sigue");
    let e = validate_reload_files(&paths).expect_err("sin secrets.toml");
    let Fdo::InvalidArgs(text) = &e else {
        panic!("debe ser InvalidArgs, no {e:?}");
    };
    assert!(text.contains("secrets.toml"), "{text}");
    // Y con los dos válidos, los dos aceptan.
    let (_dir, paths) = reload_dir(GOOD_CONFIG, &format!("groq = \"{FAKE_KEY}\"\n"));
    assert!(load_files(&paths).is_ok());
    assert!(validate_reload_files(&paths).is_ok());
}

// MC-03: el uso que se enseña al equivocarse nombra las tres apps de Google.
#[test]
fn the_usage_text_names_calendar_gmail_and_drive() {
    let text = dayana::daemon::UsageError.to_string();
    for app in ["calendar", "gmail", "drive"] {
        assert!(text.contains(app), "{text}");
    }
}
