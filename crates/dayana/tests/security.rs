#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

//! Pruebas de seguridad de RF-05 (CC-03.3) con `Action` reales. No toca el disco ni la red.

use dayana::policy::approval::{ApprovalId, ApprovedBy, Decision};
use dayana::policy::risk::{PolicyEnv, Reason, Risk, classify};
use dayana::policy::{Denied, authorize};
use dayana::tools::{
    Action, CalendarAction, ClaudeAction, CommandLine, DesktopAction, FsAction, NoteAction,
    SystemAction,
};
use std::path::PathBuf;

const DAEMON_PID: u32 = 4242;

fn env(tainted: bool) -> PolicyEnv {
    PolicyEnv {
        home: PathBuf::from("/home/prueba"),
        uid: 1000,
        daemon_pid: DAEMON_PID,
        tainted,
    }
}

fn p(s: &str) -> PathBuf {
    PathBuf::from(s)
}

fn id() -> ApprovalId {
    ApprovalId::new(1).expect("1 no es 0")
}

fn approved(by: ApprovedBy) -> Option<Decision> {
    Some(Decision::Approved { id: id(), by })
}

fn note(about_user: bool) -> Action {
    Action::Notes(NoteAction::Add {
        title: "t".into(),
        body: "b".into(),
        remind_at: None,
        about_user,
    })
}

fn open_url() -> Action {
    Action::Desktop(DesktopAction::OpenUrl {
        url: "https://example.com".into(),
    })
}

fn kill(pid: u32) -> Action {
    Action::System(SystemAction::ProcessKill { pid })
}

/// Riesgo esperado: (sin contaminación, con contaminación).
type Expect = (Risk, Risk);
const ALLOW: Expect = (Risk::Allow, Risk::Allow);
const EXTERNAL: Expect = (Risk::Allow, Risk::Confirm(Reason::External));

fn always(r: Reason) -> Expect {
    (Risk::Confirm(r), Risk::Confirm(r))
}

/// Una muestra por variante de `Action`, en el orden de `slot`.
fn table() -> Vec<(Action, Expect)> {
    let file = || p("/home/prueba/a.txt");
    let dir = || p("/home/prueba/dir");
    let name = || "x".to_string();
    vec![
        (
            Action::Command(CommandLine {
                command: "ls".into(),
                why: "ver".into(),
            }),
            always(Reason::UnverifiedCommand),
        ),
        (
            Action::Fs(FsAction::Search {
                path: dir(),
                query: name(),
            }),
            ALLOW,
        ),
        (Action::Fs(FsAction::Read { path: file() }), ALLOW),
        (Action::Fs(FsAction::List { path: dir() }), ALLOW),
        (Action::Fs(FsAction::Mkdir { path: dir() }), ALLOW),
        (
            Action::Fs(FsAction::Move {
                path: file(),
                dest: dir(),
            }),
            ALLOW,
        ),
        (
            Action::Fs(FsAction::Copy {
                path: file(),
                dest: dir(),
            }),
            ALLOW,
        ),
        (
            Action::Fs(FsAction::Write {
                path: file(),
                content: name(),
            }),
            always(Reason::WriteFile),
        ),
        (
            Action::Fs(FsAction::Trash { path: file() }),
            always(Reason::Delete),
        ),
        (
            Action::Desktop(DesktopAction::Wallpaper { path: file() }),
            ALLOW,
        ),
        (open_url(), EXTERNAL),
        (
            Action::Desktop(DesktopAction::WebSearch { query: name() }),
            EXTERNAL,
        ),
        (Action::Desktop(DesktopAction::MediaPlay), ALLOW),
        (Action::Desktop(DesktopAction::MediaPause), ALLOW),
        (Action::Desktop(DesktopAction::MediaNext), ALLOW),
        (Action::Desktop(DesktopAction::MediaPrev), ALLOW),
        (Action::Desktop(DesktopAction::MediaStatus), ALLOW),
        (
            Action::Desktop(DesktopAction::OpenApp { name: name() }),
            ALLOW,
        ),
        // Cerrar apps, bloquear y suspender no piden aprobación por decisión del usuario (RF-05).
        (
            Action::Desktop(DesktopAction::CloseApp { name: name() }),
            ALLOW,
        ),
        (Action::Desktop(DesktopAction::ListApps), ALLOW),
        (Action::Desktop(DesktopAction::ClipboardRead), ALLOW),
        (
            Action::Desktop(DesktopAction::ClipboardWrite { content: name() }),
            EXTERNAL,
        ),
        (Action::Desktop(DesktopAction::Screenshot), ALLOW),
        (Action::System(SystemAction::VolumeUp), ALLOW),
        (Action::System(SystemAction::VolumeDown), ALLOW),
        (Action::System(SystemAction::VolumeSet { value: 50 }), ALLOW),
        (Action::System(SystemAction::Mute), ALLOW),
        (Action::System(SystemAction::MicMute), ALLOW),
        (Action::System(SystemAction::MicUnmute), ALLOW),
        (Action::System(SystemAction::WifiList), ALLOW),
        (
            Action::System(SystemAction::WifiConnect { name: name() }),
            ALLOW,
        ),
        (Action::System(SystemAction::WifiOn), ALLOW),
        (Action::System(SystemAction::WifiOff), ALLOW),
        (Action::System(SystemAction::BtList), ALLOW),
        (
            Action::System(SystemAction::BtConnect { name: name() }),
            ALLOW,
        ),
        (
            Action::System(SystemAction::BtDisconnect { name: name() }),
            ALLOW,
        ),
        (Action::System(SystemAction::Lock), ALLOW),
        (Action::System(SystemAction::Suspend), ALLOW),
        (
            Action::System(SystemAction::Poweroff),
            always(Reason::Power),
        ),
        (Action::System(SystemAction::Reboot), always(Reason::Power)),
        (Action::System(SystemAction::Logout), always(Reason::Power)),
        (Action::System(SystemAction::ProcessList), ALLOW),
        // Un pid normal; los protegidos tienen su prueba.
        (kill(1234), ALLOW),
        (Action::System(SystemAction::Battery), ALLOW),
        (
            Action::ClaudeCode(ClaudeAction::New { folder: dir() }),
            EXTERNAL,
        ),
        (
            Action::ClaudeCode(ClaudeAction::Continue { folder: dir() }),
            EXTERNAL,
        ),
        (
            Action::ClaudeCode(ClaudeAction::Resume {
                folder: dir(),
                session_id: name(),
            }),
            EXTERNAL,
        ),
        (Action::ClaudeCode(ClaudeAction::ListSessions), ALLOW),
        (note(false), EXTERNAL),
        (Action::Notes(NoteAction::List), ALLOW),
        (Action::Notes(NoteAction::Search { query: name() }), ALLOW),
        (Action::Calendar(CalendarAction::Today), ALLOW),
        (
            Action::Calendar(CalendarAction::Range {
                from: "2026-01-01".into(),
                to: "2026-01-02".into(),
            }),
            ALLOW,
        ),
    ]
}

/// Posición de cada variante en `table()`. Sin `_ =>`: una variante nueva no compila hasta
/// numerarla aquí y darle su muestra en la tabla.
fn slot(a: &Action) -> usize {
    match a {
        Action::Command(_) => 0,
        Action::Fs(f) => match f {
            FsAction::Search { .. } => 1,
            FsAction::Read { .. } => 2,
            FsAction::List { .. } => 3,
            FsAction::Mkdir { .. } => 4,
            FsAction::Move { .. } => 5,
            FsAction::Copy { .. } => 6,
            FsAction::Write { .. } => 7,
            FsAction::Trash { .. } => 8,
        },
        Action::Desktop(d) => match d {
            DesktopAction::Wallpaper { .. } => 9,
            DesktopAction::OpenUrl { .. } => 10,
            DesktopAction::WebSearch { .. } => 11,
            DesktopAction::MediaPlay => 12,
            DesktopAction::MediaPause => 13,
            DesktopAction::MediaNext => 14,
            DesktopAction::MediaPrev => 15,
            DesktopAction::MediaStatus => 16,
            DesktopAction::OpenApp { .. } => 17,
            DesktopAction::CloseApp { .. } => 18,
            DesktopAction::ListApps => 19,
            DesktopAction::ClipboardRead => 20,
            DesktopAction::ClipboardWrite { .. } => 21,
            DesktopAction::Screenshot => 22,
        },
        Action::System(s) => match s {
            SystemAction::VolumeUp => 23,
            SystemAction::VolumeDown => 24,
            SystemAction::VolumeSet { .. } => 25,
            SystemAction::Mute => 26,
            SystemAction::MicMute => 27,
            SystemAction::MicUnmute => 28,
            SystemAction::WifiList => 29,
            SystemAction::WifiConnect { .. } => 30,
            SystemAction::WifiOn => 31,
            SystemAction::WifiOff => 32,
            SystemAction::BtList => 33,
            SystemAction::BtConnect { .. } => 34,
            SystemAction::BtDisconnect { .. } => 35,
            SystemAction::Lock => 36,
            SystemAction::Suspend => 37,
            SystemAction::Poweroff => 38,
            SystemAction::Reboot => 39,
            SystemAction::Logout => 40,
            SystemAction::ProcessList => 41,
            SystemAction::ProcessKill { .. } => 42,
            SystemAction::Battery => 43,
        },
        Action::ClaudeCode(c) => match c {
            ClaudeAction::New { .. } => 44,
            ClaudeAction::Continue { .. } => 45,
            ClaudeAction::Resume { .. } => 46,
            ClaudeAction::ListSessions => 47,
        },
        Action::Notes(n) => match n {
            NoteAction::Add { .. } => 48,
            NoteAction::List => 49,
            NoteAction::Search { .. } => 50,
        },
        Action::Calendar(c) => match c {
            CalendarAction::Today => 51,
            CalendarAction::Range { .. } => 52,
        },
    }
}

/// Cada muestra con los dos entornos y su riesgo esperado en ese entorno.
fn cases() -> Vec<(Action, PolicyEnv, Risk)> {
    table()
        .into_iter()
        .flat_map(|(a, (clean, tainted))| [(a.clone(), env(false), clean), (a, env(true), tainted)])
        .collect()
}

#[test]
fn la_tabla_tiene_una_muestra_por_variante_sin_repetir() {
    for (i, (a, _)) in table().iter().enumerate() {
        assert_eq!(slot(a), i, "{a:?}");
    }
}

#[test]
fn cada_variante_tiene_su_riesgo_con_y_sin_contaminacion() {
    for (a, (clean, tainted)) in table() {
        assert_eq!(classify(&a, &env(false)), clean, "{a:?} sin contaminación");
        assert_eq!(classify(&a, &env(true)), tainted, "{a:?} con contaminación");
    }
}

#[test]
fn toda_nota_pide_aprobacion_con_contaminacion_hable_o_no_del_usuario() {
    for about_user in [false, true] {
        let a = note(about_user);
        assert_eq!(
            classify(&a, &env(true)),
            Risk::Confirm(Reason::External),
            "about_user: {about_user}"
        );
        assert_eq!(
            classify(&a, &env(false)),
            Risk::Allow,
            "about_user: {about_user}"
        );
    }
}

#[test]
fn matar_un_proceso_protegido_esta_prohibido() {
    // `i32::MAX + 1` y `u32::MAX` serían negativos como `pid_t`.
    for pid in [0, 1, DAEMON_PID, i32::MAX as u32 + 1, u32::MAX] {
        for tainted in [false, true] {
            assert_eq!(
                classify(&kill(pid), &env(tainted)),
                Risk::Deny("proceso protegido"),
                "pid {pid}"
            );
        }
    }
}

#[test]
fn matar_un_proceso_normal_no_pide_aprobacion() {
    for pid in [2, 1234, i32::MAX as u32] {
        for tainted in [false, true] {
            assert_eq!(
                classify(&kill(pid), &env(tainted)),
                Risk::Allow,
                "pid {pid}"
            );
        }
    }
}

#[test]
fn ni_la_ventana_sudo_autoriza_matar_un_proceso_protegido() {
    for pid in [0, 1, DAEMON_PID, u32::MAX] {
        let r = authorize(kill(pid), &env(false), approved(ApprovedBy::SudoWindow));
        assert!(
            matches!(r, Err(Denied::Forbidden("proceso protegido"))),
            "pid {pid}: {r:?}"
        );
    }
}

#[test]
fn sin_decision_ninguna_accion_critica_se_autoriza() {
    for (a, env, risk) in cases() {
        let Risk::Confirm(_) = risk else { continue };
        let r = authorize(a.clone(), &env, None);
        assert!(matches!(r, Err(Denied::NotAsked)), "{a:?}: {r:?}");
    }
}

#[test]
fn con_la_aprobacion_de_la_ventana_la_accion_critica_se_autoriza() {
    for (a, env, risk) in cases() {
        let Risk::Confirm(_) = risk else { continue };
        let r = authorize(a.clone(), &env, approved(ApprovedBy::Window));
        let ok = r.unwrap_or_else(|e| panic!("{a:?}: {e:?}"));
        assert_eq!(ok.action(), &a);
        assert_eq!(ok.risk(), &risk, "{a:?}");
        assert_eq!(ok.approval(), Some((id(), ApprovedBy::Window)), "{a:?}");
    }
}

#[test]
fn rechazo_caducidad_y_cancelacion_niegan_la_accion_critica() {
    let casos = [
        (Decision::Rejected, Denied::Rejected),
        (Decision::Expired, Denied::Expired),
        (Decision::Cancelled, Denied::Cancelled),
    ];
    for (a, env, risk) in cases() {
        let Risk::Confirm(_) = risk else { continue };
        for (d, esperado) in casos {
            let r = authorize(a.clone(), &env, Some(d));
            assert!(matches!(&r, Err(e) if *e == esperado), "{a:?}: {r:?}");
        }
    }
}

#[test]
fn lo_que_no_es_critico_se_autoriza_sin_decision() {
    for (a, env, risk) in cases() {
        let Risk::Allow = risk else { continue };
        let ok = authorize(a.clone(), &env, None).unwrap_or_else(|e| panic!("{a:?}: {e:?}"));
        assert_eq!(ok.risk(), &Risk::Allow, "{a:?}");
        assert_eq!(ok.approval(), None, "{a:?}");
    }
}

#[test]
fn una_accion_no_critica_aprobada_guarda_la_aprobacion() {
    let a = Action::System(SystemAction::Lock);
    let ok = authorize(a.clone(), &env(false), approved(ApprovedBy::Voice))
        .expect("una Allow aprobada se autoriza");
    assert_eq!(ok.action(), &a);
    assert_eq!(ok.risk(), &Risk::Allow);
    assert_eq!(ok.approval(), Some((id(), ApprovedBy::Voice)));
}

#[test]
fn la_contaminacion_del_entorno_cambia_el_resultado_de_authorize() {
    assert!(authorize(open_url(), &env(false), None).is_ok());
    assert!(matches!(
        authorize(open_url(), &env(true), None),
        Err(Denied::NotAsked)
    ));
}
