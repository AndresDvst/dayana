#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

//! F4-U09 (RF-05.4, RNF-04, R-22, R-36, P-26, ADR-28): quién llama, definido en positivo. Island,
//! Window y Terminal; `Terminal` (cualquier `dayana-ui` que no lanzó la isla) no decide nada.
//! La tabla de `classify` vive en `policy/caller.rs` (es privada); aquí, lo público. Sin D-Bus real.

mod common;
use common::policy_env::env_at;

use dayana::dbus::{
    CallerCheck, Peer, SenderDenied, ShellOwner, check_sender, in_time, shell_owner, verify_caller,
};
use dayana::exec::Executor;
use dayana::policy::approval::{ApprovalId, ApprovedBy};
use dayana::policy::authorize;
use dayana::policy::blacklist::classify_command_in;
use dayana::policy::caller::{CallerClass, Method, allowed, approver, may_read_sudo_request};
use dayana::policy::risk::{Reason, Risk, classify};
use dayana::tools::{Action, DesktopAction};
use dayana_common::db::Outcome;
use std::cell::Cell;
use std::io;
use std::path::PathBuf;
use std::time::Duration;
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;
use zbus::fdo::Error as Fdo;

const PID: u32 = 4242;
const OWN_UID: u32 = 1000;
const SHELL_PID: u32 = 777;
const METHODS: [Method; 21] = [
    Method::SendText,
    Method::Approve,
    Method::Reject,
    Method::Cancel,
    Method::GetSudoRequest,
    Method::SetMuted,
    Method::CloseAppDone,
    Method::ReloadConfig,
    Method::DismissAlert,
    Method::StartMeet,
    Method::StopMeet,
    Method::StartGoogleLogin,
    Method::FinishGoogleLogin,
    Method::DisconnectGoogle,
    Method::AccountStatus,
    Method::Dictate,
    Method::PreviewVoice,
    Method::Send,
    Method::VoiceCatalog,
    Method::DownloadVoice,
    Method::DeleteVoice,
];

fn id(n: u64) -> ApprovalId {
    ApprovalId::new(n).expect("el id de prueba no es 0")
}

fn pidfd(pid: u32) -> impl FnMut() -> Option<io::Result<i32>> {
    move || Some(Ok(i32::try_from(pid).expect("pid")))
}

// ---- Terminal no decide nada ----

#[test]
fn terminal_can_only_send_text_and_cancel() {
    for method in METHODS {
        // Sin `_ =>`: un método nuevo no compila hasta decidir qué hace Terminal con él.
        let want = match method {
            Method::SendText | Method::Cancel => true,
            Method::Approve
            | Method::Reject
            | Method::SetMuted
            | Method::GetSudoRequest
            | Method::CloseAppDone
            | Method::ReloadConfig
            | Method::DismissAlert
            | Method::StartMeet
            | Method::StopMeet
            | Method::StartGoogleLogin
            | Method::FinishGoogleLogin
            | Method::DisconnectGoogle
            | Method::AccountStatus
            | Method::Dictate
            | Method::PreviewVoice
            | Method::Send
            | Method::VoiceCatalog
            | Method::DownloadVoice
            | Method::DeleteVoice => false,
        };
        assert_eq!(allowed(method, CallerClass::Terminal), want, "{method:?}");
    }
}

#[test]
fn terminal_never_answers_an_approval_whatever_the_id() {
    for n in [1, 7, u64::MAX] {
        assert_eq!(approver(CallerClass::Terminal, id(n)), None, "{n}");
        assert!(!may_read_sudo_request(CallerClass::Terminal, id(n)), "{n}");
    }
}

#[test]
fn nobody_but_the_island_the_window_and_the_sudo_window_can_approve() {
    // Ninguna clase puede hacerse pasar por la voz, y Terminal no da ningún `by`.
    for class in [
        CallerClass::Island,
        CallerClass::Window,
        CallerClass::Terminal,
        CallerClass::SudoWindow(id(7)),
    ] {
        assert_ne!(approver(class, id(7)), Some(ApprovedBy::Voice), "{class:?}");
        let can_approve = allowed(Method::Approve, class) || allowed(Method::Reject, class);
        assert_eq!(
            can_approve,
            !matches!(class, CallerClass::Terminal),
            "{class:?}"
        );
    }
}

#[test]
fn check_sender_denies_a_terminal_everything_but_send_text_and_cancel() {
    for method in METHODS {
        let r = check_sender(method, Some(PID), pidfd(PID), |_| {
            Some(CallerClass::Terminal)
        });
        let expected_ok = matches!(method, Method::SendText | Method::Cancel);
        assert_eq!(r.is_ok(), expected_ok, "{method:?}");
    }
}

#[test]
fn check_sender_denies_a_terminal_that_swaps_its_pid() {
    // Terminal sigue pasando por el pidfd: un PID reutilizado se deniega como con cualquier clase.
    let r = check_sender(Method::SendText, Some(PID), pidfd(PID + 1), |_| {
        Some(CallerClass::Terminal)
    });
    assert!(r.is_err());
}

// ---- el dueño verificado de org.gnome.Shell (la ancla de Island y Window) ----

type PidFd = Box<dyn Fn() -> Option<io::Result<i32>>>;
type Answer = Result<Peer<PidFd>, Fdo>;

/// Credenciales de prueba; `fd_pid` es lo que dice su pidfd (`None`: el bus no dio pidfd).
fn creds(uid: u32, pid: u32, fd_pid: Option<u32>) -> Answer {
    let fd = fd_pid.map(|p| i32::try_from(p).expect("pid"));
    Ok(Peer {
        uid: Some(uid),
        pid: Some(pid),
        pidfd: Box::new(move || fd.map(Ok)),
    })
}

/// Un dueño cuyo pidfd dice `first` la primera vez y `then` después: murió a mitad.
fn creds_moving(uid: u32, pid: u32, first: u32, then: u32) -> Answer {
    let calls = Cell::new(0);
    Ok(Peer {
        uid: Some(uid),
        pid: Some(pid),
        pidfd: Box::new(move || {
            calls.set(calls.get() + 1);
            let now = if calls.get() == 1 { first } else { then };
            Some(Ok(i32::try_from(now).expect("pid")))
        }),
    })
}

/// El emisor de las pruebas: un `dayana-ui` del uid propio, fijado por su pidfd.
fn sender() -> Answer {
    creds(OWN_UID, PID, Some(PID))
}

/// `verify_caller` con un `classify` doble: un `dayana-ui` cuyo padre es `SHELL_PID` es Window
/// solo si llega ese PID como dueño verificado; si no, Terminal (como `classify` de verdad). Guarda
/// lo que recibió.
fn check(
    method: Method,
    from: Answer,
    shell: Answer,
    is_shell: impl FnOnce(u32) -> bool,
    seen: &Cell<Option<(u32, Option<u32>)>>,
) -> CallerCheck {
    verify_caller(method, OWN_UID, from, shell, is_shell, |pid, shell_pid| {
        seen.set(Some((pid, shell_pid)));
        Some(if shell_pid == Some(SHELL_PID) {
            CallerClass::Window
        } else {
            CallerClass::Terminal
        })
    })
}

#[test]
fn classify_gets_the_verified_owner_pid_and_not_the_sender_pid() {
    let seen = Cell::new(None);
    let shell = creds(OWN_UID, SHELL_PID, Some(SHELL_PID));
    let got = check(Method::Approve, sender(), shell, |p| p == SHELL_PID, &seen);
    assert_eq!(got.verdict, Ok(CallerClass::Window));
    assert_eq!(got.shell, ShellOwner::Verified(SHELL_PID));
    assert_eq!(seen.get(), Some((PID, Some(SHELL_PID))));
}

#[test]
fn the_child_of_a_fake_owner_is_terminal_never_window() {
    // Mismo uid y fijado, pero su exe no es gnome-shell (`is_shell` da false).
    let seen = Cell::new(None);
    let fake = creds(OWN_UID, SHELL_PID, Some(SHELL_PID));
    let got = check(Method::Approve, sender(), fake, |_| false, &seen);
    assert_eq!(got.shell, ShellOwner::Absent);
    assert_eq!(
        seen.get(),
        Some((PID, None)),
        "classify no recibe al falso dueño"
    );
    assert!(
        matches!(got.verdict, Err(SenderDenied::Denied(_))),
        "{got:?}"
    );
    let seen = Cell::new(None);
    let fake = creds(OWN_UID, SHELL_PID, Some(SHELL_PID));
    let sent = check(Method::SendText, sender(), fake, |_| false, &seen);
    assert_eq!(sent.verdict, Ok(CallerClass::Terminal));
}

#[test]
fn the_child_of_an_owner_of_another_user_is_terminal_never_window() {
    let seen = Cell::new(None);
    let other = creds(OWN_UID + 1, SHELL_PID, Some(SHELL_PID));
    let got = check(Method::Approve, sender(), other, |_| true, &seen);
    assert_eq!(got.shell, ShellOwner::Absent);
    assert_eq!(seen.get(), Some((PID, None)));
    assert!(
        matches!(got.verdict, Err(SenderDenied::Denied(_))),
        "{got:?}"
    );
}

#[test]
fn without_an_owner_on_the_bus_approving_is_access_denied() {
    // La VPS: `NameHasNoOwner`. Se sabe que no hay isla, así que es «comprobado y denegado».
    let seen = Cell::new(None);
    let none = Err(Fdo::NameHasNoOwner("org.gnome.Shell".into()));
    let got = check(
        Method::Approve,
        sender(),
        none,
        |_| panic!("no hay dueño"),
        &seen,
    );
    assert_eq!(got.shell, ShellOwner::Absent);
    assert!(
        matches!(got.verdict, Err(SenderDenied::Denied(_))),
        "{got:?}"
    );
}

#[tokio::test]
async fn an_owner_that_cannot_be_checked_makes_a_denial_unverified() {
    let late: Answer = in_time(Duration::from_millis(50), std::future::pending()).await;
    let broken: Answer = Err(Fdo::Failed("bus roto".into()));
    for shell in [late, broken] {
        let seen = Cell::new(None);
        let got = check(Method::Approve, sender(), shell, |_| true, &seen);
        assert_eq!(got.shell, ShellOwner::Unknown);
        assert_eq!(seen.get(), Some((PID, None)));
        // Con el dueño quizá era Window: no es «denegado», es «no se pudo comprobar».
        assert!(
            matches!(got.verdict, Err(SenderDenied::Unverified(_))),
            "{got:?}"
        );
    }
    // Lo que Terminal puede hacer igual no depende del dueño.
    let seen = Cell::new(None);
    let broken: Answer = Err(Fdo::Failed("bus roto".into()));
    let sent = check(Method::SendText, sender(), broken, |_| true, &seen);
    assert_eq!(sent.verdict, Ok(CallerClass::Terminal));
}

#[test]
fn an_owner_that_changes_while_classifying_is_unverified() {
    // Su pidfd es el bueno al verificarlo y otro al volver a mirarlo: el PID ya no es suyo.
    let seen = Cell::new(None);
    let moving = creds_moving(OWN_UID, SHELL_PID, SHELL_PID, SHELL_PID + 1);
    let got = check(Method::Approve, sender(), moving, |_| true, &seen);
    assert_eq!(seen.get(), Some((PID, Some(SHELL_PID))));
    assert!(
        matches!(got.verdict, Err(SenderDenied::Unverified(_))),
        "{got:?}"
    );
}

#[test]
fn an_owner_without_pidfd_is_not_verified() {
    let seen = Cell::new(None);
    let no_fd = creds(OWN_UID, SHELL_PID, None);
    let got = check(Method::Approve, sender(), no_fd, |_| true, &seen);
    assert_eq!(got.shell, ShellOwner::Unknown);
    assert_eq!(seen.get(), Some((PID, None)));
    assert!(got.verdict.is_err());
}

#[test]
fn a_sender_without_credentials_or_pidfd_is_unverified_and_the_owner_is_not_examined() {
    let shell = || creds(OWN_UID, SHELL_PID, Some(SHELL_PID));
    for from in [
        Err(Fdo::TimedOut("plazo".into())),
        creds(OWN_UID, PID, None),
    ] {
        let seen = Cell::new(None);
        let got = check(
            Method::SendText,
            from,
            shell(),
            |_| panic!("sin fijar al emisor no se mira al dueño"),
            &seen,
        );
        assert_eq!(seen.get(), None, "no se clasifica");
        assert!(
            matches!(got.verdict, Err(SenderDenied::Unverified(_))),
            "{got:?}"
        );
    }
}

#[test]
fn only_the_real_gnome_shell_of_our_user_anchors_island_and_window() {
    let ok = shell_owner(OWN_UID, &creds(OWN_UID, SHELL_PID, Some(SHELL_PID)), |p| {
        p == SHELL_PID
    });
    assert_eq!(ok.pid(), Some(SHELL_PID));
}

#[test]
fn a_fake_owner_of_the_shell_name_anchors_nothing() {
    // Cualquier proceso del usuario puede pedir el nombre `org.gnome.Shell` si la isla no corre:
    // si su exe no es gnome-shell no hay ancla, y su hijo `dayana-ui` queda como Terminal.
    let fake = shell_owner(OWN_UID, &creds(OWN_UID, PID, Some(PID)), |_| false);
    assert_eq!(fake.pid(), None);
    let other_user = shell_owner(OWN_UID, &creds(0, SHELL_PID, Some(SHELL_PID)), |_| true);
    assert_eq!(other_user.pid(), None);
}

#[tokio::test]
async fn no_owner_error_or_timeout_anchors_nothing() {
    let none: Answer = Err(Fdo::NameHasNoOwner("org.gnome.Shell".into()));
    assert_eq!(shell_owner(OWN_UID, &none, |_| true).pid(), None);
    let late: Answer = in_time(Duration::from_millis(50), std::future::pending()).await;
    assert_eq!(shell_owner(OWN_UID, &late, |_| true).pid(), None);
}

// ---- el cableado real de `check_caller` (sin bus: una prueba de texto) ----

/// El cuerpo de `check_caller` en producción: desde su cabecera hasta la siguiente `fn` del mismo
/// nivel (o el final del `impl`), sin el bloque `#[cfg(test)]` de `test_caller`, que no llega al
/// binario y que se salta las credenciales a propósito.
fn check_caller_body() -> String {
    let src = include_str!("../src/platform/linux/dbus.rs");
    let start = src
        .find("    async fn check_caller(")
        .expect("dbus.rs debe tener check_caller");
    let rest = &src[start + 1..];
    let end = [
        "\n    fn ",
        "\n    async fn ",
        "\n    pub fn ",
        "\n    pub async fn ",
        "\n}\n",
    ]
    .iter()
    .filter_map(|next| rest.find(next))
    .min()
    .expect("check_caller debe terminar");
    let body = &rest[..end];
    assert_eq!(
        body.matches("#[cfg(test)]").count(),
        1,
        "solo se espera el bloque de test_caller"
    );
    let test_block = body.find("#[cfg(test)]").expect("bloque de pruebas");
    let after = &body[test_block..];
    let close = after
        .find("\n        }\n")
        .expect("el bloque de pruebas se cierra");
    let skipped = &after[..close];
    assert!(
        skipped.contains("self.test_caller"),
        "lo que se salta debe ser solo el atajo de test_caller: {skipped}"
    );
    format!("{}{}", &body[..test_block], &after[close..])
}

#[test]
fn check_caller_uses_the_real_shell_check_and_the_real_classify() {
    // Lo que `verify_caller` no puede ver con dobles: que producción le pase las de verdad. Con
    // `is_shell = |_| true` cualquier dueño del nombre haría Window a su hijo (R-22 abierto otra vez).
    let body = check_caller_body();
    for needed in ["verify_caller(", "is_gnome_shell", "classify_pid("] {
        assert!(
            body.contains(needed),
            "check_caller debe llamar a {needed}:\n{body}"
        );
    }
    for forbidden in ["|_| true", "|_| Some"] {
        assert!(
            !body.contains(forbidden),
            "check_caller no puede llevar {forbidden}:\n{body}"
        );
    }
}

// ---- lista negra (R-36): gnome-shell y mutter piden aprobación ----

fn risk(cmd: &str, dirs: &[PathBuf]) -> Risk {
    classify_command_in(cmd, &env_at("/home/prueba", PID), dirs)
}

#[test]
fn gnome_shell_and_mutter_ask_for_approval() {
    let dir = TempDir::new().expect("TempDir");
    for name in ["gnome-shell", "mutter", "ls"] {
        std::fs::write(dir.path().join(name), b"").expect("crear el programa");
    }
    let dirs = [dir.path().to_path_buf()];
    let unv = Risk::Confirm(Reason::UnverifiedCommand);
    // Control: un programa corriente de ese mismo directorio sigue sin preguntar.
    assert_eq!(risk("ls", &dirs), Risk::Allow);
    for cmd in ["gnome-shell --headless", "gnome-shell", "mutter --wayland"] {
        assert_eq!(risk(cmd, &dirs), unv, "{cmd}");
    }
    // También dado por ruta absoluta: lanzar un `gnome-shell` propio no se salta la lista.
    for name in ["gnome-shell", "mutter"] {
        // Entrecomillada: `TMPDIR` puede llevar espacios.
        let path = dir.path().join(name);
        let by_path = format!(
            "{} --wayland",
            shlex::try_quote(&path.to_string_lossy()).expect("sin NUL")
        );
        assert_eq!(risk(&by_path, &[]), unv, "{by_path}");
    }
}

#[test]
fn the_gnome_session_family_asks_for_approval_too() {
    // El prefijo `gnome-session` (R-36): la sesión propia lanzaría su propio gnome-shell.
    let dir = TempDir::new().expect("TempDir");
    for name in ["gnome-session", "gnome-session-binary"] {
        std::fs::write(dir.path().join(name), b"").expect("crear el programa");
    }
    let dirs = [dir.path().to_path_buf()];
    for cmd in ["gnome-session-binary", "gnome-session --session=x"] {
        assert_eq!(
            risk(cmd, &dirs),
            Risk::Confirm(Reason::UnverifiedCommand),
            "{cmd}"
        );
    }
}

#[test]
fn enabling_a_gnome_shell_extension_asks_for_approval() {
    // Una extensión es código dentro de gnome-shell, que es la Island (R 4 de la G2 de F4-U09).
    let dir = TempDir::new().expect("TempDir");
    for name in ["gnome-extensions", "gsettings", "dconf"] {
        std::fs::write(dir.path().join(name), b"").expect("crear el programa");
    }
    let dirs = [dir.path().to_path_buf()];
    for cmd in [
        "gnome-extensions enable x@y",
        "gnome-extensions install x.zip",
        "gsettings set org.gnome.shell enabled-extensions ['x@y']",
        "dconf write /org/gnome/shell/enabled-extensions ['x@y']",
    ] {
        assert!(
            matches!(risk(cmd, &dirs), Risk::Confirm(_)),
            "{cmd}: {:?}",
            risk(cmd, &dirs)
        );
    }
}

#[test]
fn gnome_session_quit_keeps_asking_for_power() {
    // No se cambia: ya estaba en `POWER` y sigue pidiendo aprobación como apagado.
    let dir = TempDir::new().expect("TempDir");
    std::fs::write(dir.path().join("gnome-session-quit"), b"").expect("crear el programa");
    assert_eq!(
        risk("gnome-session-quit", &[dir.path().to_path_buf()]),
        Risk::Confirm(Reason::Power)
    );
}

// ---- F4-U04: close_app (RF-07.9, ADR-14) ----

#[test]
fn close_app_done_is_only_for_the_island() {
    for class in [
        CallerClass::Island,
        CallerClass::Window,
        CallerClass::Terminal,
        CallerClass::SudoWindow(id(7)),
    ] {
        // Sin `_ =>`: una clase nueva no compila hasta decidir si puede responder a `close_app`.
        let want = match class {
            CallerClass::Island => true,
            CallerClass::Window | CallerClass::Terminal | CallerClass::SudoWindow(_) => false,
        };
        assert_eq!(allowed(Method::CloseAppDone, class), want, "{class:?}");
        let r = check_sender(Method::CloseAppDone, Some(PID), pidfd(PID), |_| Some(class));
        assert_eq!(r.is_ok(), want, "check_sender {class:?}");
    }
}

#[test]
fn close_app_is_allow_with_or_without_foreign_text() {
    // Ya era `Allow` antes de U04: la prueba fija que no cambia (la protección es la isla, no un aviso).
    let action = Action::Desktop(DesktopAction::CloseApp {
        name: "Editor de Texto".to_owned(),
    });
    let home = TempDir::new().expect("TempDir");
    for tainted in [false, true] {
        let env = dayana::policy::risk::PolicyEnv {
            tainted,
            ..env_at(home.path(), 1)
        };
        assert_eq!(classify(&action, &env), Risk::Allow, "tainted={tainted}");
    }
}

#[tokio::test]
async fn close_app_without_the_island_is_an_error_without_effects() {
    let home = TempDir::new().expect("TempDir");
    let fake = common::fake_runner::FakeRunner::default();
    // Sin `with_close_app`: no hay isla a la que pedírselo.
    let executor = Executor::new(fake.clone());
    let env = env_at(home.path(), 1);
    let action = Action::Desktop(DesktopAction::CloseApp {
        name: "firefox".to_owned(),
    });
    let auth = authorize(action, &env, None).expect("close_app es Allow: no pide aprobación");
    let out = executor.run(auth, &CancellationToken::new()).await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert_eq!(out.content, "No puedo cerrar apps sin la isla de Dayana");
    assert!(fake.calls().is_empty(), "se lanzó algo: {:?}", fake.argvs());
}

// ---- F4-U10: ReloadConfig (D-18, ADR-31) ----

#[test]
fn reload_config_is_only_for_the_window() {
    for class in [
        CallerClass::Island,
        CallerClass::Window,
        CallerClass::Terminal,
        CallerClass::SudoWindow(id(7)),
    ] {
        // Sin `_ =>`: una clase nueva no compila hasta decidir si puede reiniciar el demonio.
        // No existe una clase `Cli`: la línea de comandos entra como `Terminal`.
        let want = match class {
            CallerClass::Window => true,
            CallerClass::Island | CallerClass::Terminal | CallerClass::SudoWindow(_) => false,
        };
        assert_eq!(allowed(Method::ReloadConfig, class), want, "{class:?}");
        let r = check_sender(Method::ReloadConfig, Some(PID), pidfd(PID), |_| Some(class));
        assert_eq!(r.is_ok(), want, "check_sender {class:?}");
        if !want {
            assert!(
                matches!(r, Err(SenderDenied::Denied(_))),
                "{class:?} debe recibir AccessDenied: {r:?}"
            );
        }
    }
}

// ---- F5-U01 (ADR-32): DismissAlert es de la isla y de la ventana ----

#[test]
fn dismiss_alert_is_allowed_for_the_island_and_the_window_only() {
    // Sin `_ =>`: una clase nueva no compila hasta decidir su permiso.
    for class in [
        CallerClass::Island,
        CallerClass::Window,
        CallerClass::Terminal,
        CallerClass::SudoWindow(id(7)),
    ] {
        let want = match class {
            CallerClass::Island | CallerClass::Window => true,
            CallerClass::Terminal | CallerClass::SudoWindow(_) => false,
        };
        assert_eq!(allowed(Method::DismissAlert, class), want, "{class:?}");
        let r = check_sender(Method::DismissAlert, Some(PID), pidfd(PID), |_| Some(class));
        assert_eq!(r.is_ok(), want, "{class:?}");
    }
}

// ---- F5-U08b (RF-06.5, CC-07.3): empezar y parar Meet es solo de la isla ----

#[test]
fn start_and_stop_meet_are_allowed_for_the_island_only() {
    for method in [Method::StartMeet, Method::StopMeet] {
        // Sin `_ =>`: una clase nueva no compila hasta decidir su permiso.
        for class in [
            CallerClass::Island,
            CallerClass::Window,
            CallerClass::Terminal,
            CallerClass::SudoWindow(id(7)),
        ] {
            let want = match class {
                CallerClass::Island => true,
                CallerClass::Window | CallerClass::Terminal | CallerClass::SudoWindow(_) => false,
            };
            assert_eq!(allowed(method, class), want, "{method:?} {class:?}");
            let r = check_sender(method, Some(PID), pidfd(PID), |_| Some(class));
            assert_eq!(r.is_ok(), want, "{method:?} {class:?}");
        }
    }
}

// ---- MB-10b (RF-06.7, RF-08.10): las cuentas son solo de la ventana ----

/// Un método por prueba, para que un fallo diga cuál. `Method` no es de la ventana por casualidad:
/// la isla, la terminal, la ventana `sudo` y «ninguna» (sin emisor) reciben `AccessDenied`.
fn accounts_method_is_only_for_the_window(method: Method) {
    for class in [
        CallerClass::Island,
        CallerClass::Window,
        CallerClass::Terminal,
        CallerClass::SudoWindow(id(7)),
    ] {
        // Sin `_ =>`: una clase nueva no compila hasta decidir si puede tocar las cuentas.
        let want = match class {
            CallerClass::Window => true,
            CallerClass::Island | CallerClass::Terminal | CallerClass::SudoWindow(_) => false,
        };
        assert_eq!(allowed(method, class), want, "{method:?} {class:?}");
        let r = check_sender(method, Some(PID), pidfd(PID), |_| Some(class));
        assert_eq!(r.is_ok(), want, "check_sender {method:?} {class:?}");
        if !want {
            assert!(
                matches!(r, Err(SenderDenied::Denied(_))),
                "{method:?} {class:?} debe recibir AccessDenied: {r:?}"
            );
        }
    }
    // Sin clase (el PID no se clasifica): también denegado.
    let none = check_sender(method, Some(PID), pidfd(PID), |_| None);
    assert!(
        none.is_err(),
        "{method:?} sin clase debe denegarse: {none:?}"
    );
}

#[test]
fn start_google_login_is_only_for_the_window() {
    accounts_method_is_only_for_the_window(Method::StartGoogleLogin);
}

#[test]
fn finish_google_login_is_only_for_the_window() {
    accounts_method_is_only_for_the_window(Method::FinishGoogleLogin);
}

#[test]
fn disconnect_google_is_only_for_the_window() {
    accounts_method_is_only_for_the_window(Method::DisconnectGoogle);
}

#[test]
fn account_status_is_only_for_the_window() {
    accounts_method_is_only_for_the_window(Method::AccountStatus);
}

// MB-07b (RF-06.7): cada muestra lanza un Piper, así que solo la ventana de ajustes la pide.
#[test]
fn preview_voice_is_only_for_the_window() {
    accounts_method_is_only_for_the_window(Method::PreviewVoice);
}

// PN4b (RF-05.4, CC-13.7): dictar abre el micrófono; solo la ventana, nunca la isla, `dayana-ui` suelto
// (`Terminal`) ni la ventana `sudo`.
#[test]
fn dictate_is_only_for_the_window() {
    accounts_method_is_only_for_the_window(Method::Dictate);
}

// MB-17e (RF-06.1, RF-05, ADR-59 de PN.5): `Send` es solo de la ventana. `Terminal` puede
// `SendText`, pero no `Send` (voz alta y retomar sesiones).
#[test]
fn send_is_only_for_the_window() {
    accounts_method_is_only_for_the_window(Method::Send);
}

// MB-08b (RF-06.7, RF-05): la red y el borrado de voces son solo de la ventana de ajustes.
#[test]
fn voice_catalog_is_only_for_the_window() {
    accounts_method_is_only_for_the_window(Method::VoiceCatalog);
}

#[test]
fn download_voice_is_only_for_the_window() {
    accounts_method_is_only_for_the_window(Method::DownloadVoice);
}

#[test]
fn delete_voice_is_only_for_the_window() {
    accounts_method_is_only_for_the_window(Method::DeleteVoice);
}
