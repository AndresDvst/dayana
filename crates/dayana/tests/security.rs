#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

//! Pruebas de seguridad de RF-05 (CC-03.3) con `Action` reales. Sin red. La tabla usa rutas que no
//! existen; las de rutas protegidas crean sus archivos solo dentro de un `TempDir` (el `home` de prueba).

use dayana::policy::approval::{ApprovalId, ApprovedBy, Decision};
use dayana::policy::risk::{PolicyEnv, Reason, Risk, classify};
use dayana::policy::{Denied, authorize};
use dayana::tools::{
    Action, CalendarAction, ClaudeAction, CommandLine, DesktopAction, FsAction, NoteAction,
    SystemAction,
};
use std::os::unix::fs::symlink;
use std::path::PathBuf;
use tempfile::TempDir;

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

// ---- Rutas protegidas (F2-U02) ----

/// Un `home` de prueba en un `TempDir`. Nada fuera de él.
struct Home {
    _tmp: TempDir,
    env: PolicyEnv,
}

fn home() -> Home {
    let tmp = TempDir::new().expect("TempDir");
    let env = PolicyEnv {
        home: tmp.path().to_path_buf(),
        uid: 1000,
        daemon_pid: DAEMON_PID,
        tainted: false,
    };
    Home { _tmp: tmp, env }
}

impl Home {
    fn h(&self, rel: &str) -> PathBuf {
        self.env.home.join(rel)
    }

    fn file(&self, rel: &str) -> PathBuf {
        let path = self.h(rel);
        std::fs::create_dir_all(path.parent().expect("padre")).expect("crear padre");
        std::fs::write(&path, "x").expect("crear archivo");
        path
    }

    fn tainted(&self) -> PolicyEnv {
        PolicyEnv {
            tainted: true,
            ..self.env.clone()
        }
    }

    /// Riesgo con y sin contaminación: una ruta protegida no depende de ella.
    fn risk(&self, a: &Action) -> Risk {
        let clean = classify(a, &self.env);
        assert_eq!(clean, classify(a, &self.tainted()), "{a:?}");
        clean
    }
}

const PROTECTED: Risk = Risk::Confirm(Reason::ProtectedPath);

fn read(path: PathBuf) -> Action {
    Action::Fs(FsAction::Read { path })
}

fn copy(path: PathBuf, dest: PathBuf) -> Action {
    Action::Fs(FsAction::Copy { path, dest })
}

fn mv(path: PathBuf, dest: PathBuf) -> Action {
    Action::Fs(FsAction::Move { path, dest })
}

fn search(path: PathBuf) -> Action {
    Action::Fs(FsAction::Search {
        path,
        query: "token".into(),
    })
}

fn is_deny(r: Risk) -> bool {
    matches!(r, Risk::Deny(_))
}

#[test]
fn una_ruta_normal_sigue_el_riesgo_de_la_accion() {
    let h = home();
    let f = h.file("Documentos/a.txt");
    let d = h.h("Documentos");
    let nueva = h.h("Documentos/nueva");
    assert_eq!(h.risk(&read(f.clone())), Risk::Allow);
    assert_eq!(
        h.risk(&Action::Fs(FsAction::List { path: d.clone() })),
        Risk::Allow
    );
    assert_eq!(
        h.risk(&Action::Fs(FsAction::Search {
            path: d.clone(),
            query: "q".into()
        })),
        Risk::Allow
    );
    assert_eq!(
        h.risk(&Action::Fs(FsAction::Mkdir {
            path: nueva.clone()
        })),
        Risk::Allow
    );
    assert_eq!(h.risk(&copy(f.clone(), nueva.clone())), Risk::Allow);
    assert_eq!(
        h.risk(&Action::Fs(FsAction::Move {
            path: f.clone(),
            dest: nueva.clone()
        })),
        Risk::Allow
    );
    assert_eq!(
        h.risk(&Action::Fs(FsAction::Write {
            path: f.clone(),
            content: "c".into()
        })),
        Risk::Confirm(Reason::WriteFile)
    );
    assert_eq!(
        h.risk(&Action::Fs(FsAction::Trash { path: f })),
        Risk::Confirm(Reason::Delete)
    );
}

#[test]
fn leer_una_credencial_o_un_env_pide_confirmacion() {
    let h = home();
    h.file(".ssh/id_ed25519");
    for rel in [
        ".ssh/id_ed25519",
        ".env.local",
        "proyecto/.env",
        ".gnupg/a",
        ".config/dayana/config.toml",
        // CC-09.5
        ".aws/credentials",
        ".git-credentials",
        ".config/google-chrome/Default/Cookies",
        // SEC M6
        ".bash_history",
        ".config/chromium/Default/Cookies",
    ] {
        assert_eq!(h.risk(&read(h.h(rel))), PROTECTED, "{rel}");
    }
    assert_eq!(h.risk(&read(p("/proc/self/environ"))), PROTECTED);
}

#[test]
fn un_enlace_simbolico_a_ssh_pide_confirmacion() {
    let h = home();
    h.file(".ssh/id_ed25519");
    symlink(h.h(".ssh"), h.h("enlace")).expect("symlink");
    assert_eq!(h.risk(&read(h.h("enlace/id_ed25519"))), PROTECTED);
    assert_eq!(h.risk(&read(h.h("enlace/nuevo"))), PROTECTED);
}

#[test]
fn un_archivo_que_no_existe_dentro_de_ssh_pide_confirmacion() {
    let h = home();
    assert!(!h.h(".ssh").exists());
    assert_eq!(h.risk(&read(h.h(".ssh/id"))), PROTECTED);
}

#[test]
fn los_puntos_punto_no_esconden_ssh() {
    let h = home();
    std::fs::create_dir(h.h("x")).expect("crear x");
    assert_eq!(h.risk(&read(h.h("x/../.ssh/id"))), PROTECTED);
    assert_eq!(h.risk(&read(h.h("no-existe/../.ssh/id"))), PROTECTED);
}

#[test]
fn secrets_toml_y_gcloud_estan_prohibidos_y_ni_la_ventana_sudo_los_autoriza() {
    let h = home();
    h.file(".config/dayana/secrets.toml");
    for rel in [".config/dayana/secrets.toml", ".config/gcloud/a"] {
        let a = read(h.h(rel));
        assert!(is_deny(h.risk(&a)), "{rel}");
        let r = authorize(a.clone(), &h.env, approved(ApprovedBy::SudoWindow));
        assert!(matches!(r, Err(Denied::Forbidden(_))), "{rel}: {r:?}");
        let r = authorize(a, &h.env, approved(ApprovedBy::Window));
        assert!(matches!(r, Err(Denied::Forbidden(_))), "{rel}: {r:?}");
    }
    // También escribir o mover: un `Deny` gana a `WriteFile`.
    let w = Action::Fs(FsAction::Write {
        path: h.h(".config/gcloud/a"),
        content: "x".into(),
    });
    assert!(is_deny(h.risk(&w)));
    let m = Action::Fs(FsAction::Move {
        path: h.h(".config/dayana/secrets.toml"),
        dest: h.h("Documentos/s"),
    });
    assert!(is_deny(h.risk(&m)));
    let c = copy(h.h("Documentos/a"), h.h(".config/gcloud/a"));
    assert!(is_deny(h.risk(&c)));
}

#[test]
fn leer_una_ruta_protegida_pide_aprobacion_de_verdad() {
    let h = home();
    let a = read(h.h(".ssh/id_ed25519"));
    assert!(matches!(
        authorize(a.clone(), &h.env, None),
        Err(Denied::NotAsked)
    ));
    assert!(authorize(a.clone(), &h.env, approved(ApprovedBy::Window)).is_ok());
    assert!(matches!(
        authorize(a, &h.env, Some(Decision::Rejected)),
        Err(Denied::Rejected)
    ));
}

#[test]
fn buscar_sobre_un_antepasado_de_una_ruta_protegida_pide_confirmacion() {
    let h = home();
    std::fs::create_dir_all(h.h("Documentos")).expect("crear");
    let search = |path: PathBuf| {
        Action::Fs(FsAction::Search {
            path,
            query: "token".into(),
        })
    };
    assert_eq!(h.risk(&search(h.env.home.clone())), PROTECTED);
    assert_eq!(h.risk(&search(h.h(".config"))), PROTECTED);
    assert_eq!(h.risk(&search(h.h(".ssh"))), PROTECTED);
    assert_eq!(h.risk(&search(h.h("Documentos"))), Risk::Allow);
    // Listar no es recursivo: el antepasado no pide confirmación.
    let list = Action::Fs(FsAction::List {
        path: h.env.home.clone(),
    });
    assert_eq!(h.risk(&list), Risk::Allow);
}

#[test]
fn copiar_a_un_destino_de_escritura_protegido_pide_confirmacion() {
    let h = home();
    let origen = h.file("Documentos/a.sh");
    for rel in [
        ".local/bin/x",
        ".local/bin/sudo",
        "repo/.git/hooks/pre-commit",
        ".config/autostart/a.desktop",
        // SEC M6
        ".local/share/gnome-shell/extensions/x@y/extension.js",
        ".cargo/bin/cargo",
        ".bash_profile",
    ] {
        assert_eq!(h.risk(&copy(origen.clone(), h.h(rel))), PROTECTED, "{rel}");
        let mv = Action::Fs(FsAction::Move {
            path: origen.clone(),
            dest: h.h(rel),
        });
        assert_eq!(h.risk(&mv), PROTECTED, "mover a {rel}");
        let mk = Action::Fs(FsAction::Mkdir { path: h.h(rel) });
        assert_eq!(h.risk(&mk), PROTECTED, "mkdir {rel}");
    }
}

#[test]
fn escribir_en_un_destino_protegido_no_baja_de_write_file() {
    let h = home();
    for rel in [".ssh/authorized_keys", ".local/bin/x", ".bashrc"] {
        let w = Action::Fs(FsAction::Write {
            path: h.h(rel),
            content: "x".into(),
        });
        assert_eq!(h.risk(&w), Risk::Confirm(Reason::WriteFile), "{rel}");
    }
}

#[test]
fn leer_un_destino_que_solo_se_protege_al_escribir_es_libre() {
    let h = home();
    h.file(".bashrc");
    h.file(".local/bin/x");
    assert_eq!(h.risk(&read(h.h(".bashrc"))), Risk::Allow);
    assert_eq!(h.risk(&read(h.h(".local/bin/x"))), Risk::Allow);
    assert_eq!(h.risk(&read(h.h(".claude/projects/a.jsonl"))), Risk::Allow);
}

#[test]
fn copiar_desde_una_ruta_protegida_pide_confirmacion_por_el_origen() {
    // Sin esto, copiar y luego leer se salta la confirmación de lectura (SEC A1).
    let h = home();
    let c = copy(h.h(".ssh/id_ed25519"), h.h("Documentos/k"));
    assert_eq!(h.risk(&c), PROTECTED);
    let c = copy(h.h(".env"), h.h("Documentos/k"));
    assert_eq!(h.risk(&c), PROTECTED);
}

#[test]
fn mover_desde_una_ruta_protegida_pide_confirmacion_por_el_origen() {
    let h = home();
    let mv = |path: &str, dest: &str| {
        Action::Fs(FsAction::Move {
            path: h.h(path),
            dest: h.h(dest),
        })
    };
    // Origen de lectura protegida y origen de solo escritura protegida (mover lo borra de su sitio).
    assert_eq!(h.risk(&mv(".ssh/id_ed25519", "x")), PROTECTED);
    assert_eq!(h.risk(&mv(".bashrc", "x")), PROTECTED);
    assert_eq!(h.risk(&mv(".local/bin/x", "x")), PROTECTED);
}

#[test]
fn copiar_desde_un_origen_que_solo_se_protege_al_escribir_es_libre() {
    let h = home();
    assert_eq!(
        h.risk(&copy(h.h(".bashrc"), h.h("Documentos/bashrc"))),
        Risk::Allow
    );
}

#[test]
fn una_ruta_relativa_en_una_accion_construida_a_mano_se_niega() {
    let h = home();
    let rel = || p("a/b.txt");
    for a in [
        read(rel()),
        Action::Fs(FsAction::List { path: rel() }),
        Action::Fs(FsAction::Search {
            path: rel(),
            query: "q".into(),
        }),
        Action::Fs(FsAction::Mkdir { path: rel() }),
        copy(rel(), h.h("Documentos/k")),
        copy(h.h("Documentos/k"), rel()),
        Action::Fs(FsAction::Move {
            path: rel(),
            dest: h.h("Documentos/k"),
        }),
        Action::Fs(FsAction::Move {
            path: h.h("Documentos/k"),
            dest: p("../k"),
        }),
        // Un `Deny` gana también a `WriteFile` y a `Delete`.
        Action::Fs(FsAction::Write {
            path: rel(),
            content: "x".into(),
        }),
        Action::Fs(FsAction::Trash { path: rel() }),
    ] {
        assert!(is_deny(h.risk(&a)), "{a:?}");
    }
    // `parse` ya la rechaza: aprobarla la ejecutaría contra la carpeta actual del demonio.
    let r = authorize(read(rel()), &h.env, approved(ApprovedBy::Window));
    assert!(matches!(r, Err(Denied::Forbidden(_))), "{r:?}");
}

#[test]
fn una_proteccion_de_ruta_no_se_salta_con_la_contaminacion() {
    let h = home();
    let a = read(h.h(".ssh/id_ed25519"));
    assert_eq!(classify(&a, &h.env), PROTECTED);
    assert_eq!(classify(&a, &h.tainted()), PROTECTED);
}

#[test]
fn copiar_o_mover_un_antepasado_de_una_ruta_protegida_pide_confirmacion() {
    // Se lleva lo protegido que cuelga de él, que luego se leería en su sitio nuevo (SEC A1).
    let h = home();
    std::fs::create_dir_all(h.h(".config")).expect("crear");
    let dest = || h.h("c");
    assert_eq!(h.risk(&copy(h.h(".config"), dest())), PROTECTED);
    assert_eq!(h.risk(&copy(h.env.home.clone(), dest())), PROTECTED);
    assert_eq!(h.risk(&mv(h.h(".config"), dest())), PROTECTED);
    assert_eq!(h.risk(&mv(h.env.home.clone(), dest())), PROTECTED);
}

#[test]
fn mover_desde_un_origen_que_solo_se_protege_al_escribir_pide_confirmacion() {
    // Mover lo quita de su sitio, aunque leerlo o copiarlo sea libre (TD B5).
    let h = home();
    h.file(".local/bin/x");
    assert_eq!(h.risk(&mv(h.h(".local/bin/x"), h.h("y"))), PROTECTED);
    assert_eq!(h.risk(&copy(h.h(".local/bin/x"), h.h("y"))), Risk::Allow);
}

#[test]
fn mover_o_copiar_a_una_carpeta_git_o_mover_la_propia_git_pide_confirmacion() {
    let h = home();
    let git = h.h("repo/.git");
    std::fs::create_dir_all(git.join("hooks")).expect("crear");
    let otra = || h.h("otro/.git");
    assert_eq!(
        h.risk(&mv(git.clone(), h.h("c"))),
        PROTECTED,
        "mover la .git"
    );
    assert_eq!(h.risk(&mv(h.h("c"), otra())), PROTECTED, "mover a una .git");
    assert_eq!(
        h.risk(&copy(h.h("c"), otra())),
        PROTECTED,
        "copiar a una .git"
    );
    let hook = h.h("repo/.git/modules/x/hooks/pre-commit");
    assert_eq!(
        h.risk(&copy(h.h("c"), hook)),
        PROTECTED,
        "hook de un submódulo"
    );
    // Copiarla fuera solo la lee, como `fs.read`: sus hooks no se ejecutan hasta que vuelva a ser una
    // `.git`, y eso pide confirmación.
    assert_eq!(h.risk(&copy(git, h.h("c"))), Risk::Allow);
}

#[test]
fn claude_code_en_una_carpeta_protegida_pide_confirmacion_o_se_niega() {
    let h = home();
    let new = |rel: &str| Action::ClaudeCode(ClaudeAction::New { folder: h.h(rel) });
    assert_eq!(h.risk(&new(".ssh")), PROTECTED);
    let gcloud = new(".config/gcloud");
    assert!(is_deny(h.risk(&gcloud)));
    let r = authorize(gcloud, &h.env, approved(ApprovedBy::SudoWindow));
    assert!(matches!(r, Err(Denied::Forbidden(_))), "{r:?}");
}

#[test]
fn mandar_a_la_papelera_una_ruta_prohibida_se_niega_incluso_con_la_ventana_sudo() {
    let h = home();
    h.file(".config/dayana/secrets.toml");
    for rel in [".config/dayana/secrets.toml", ".config/gcloud/x"] {
        let a = Action::Fs(FsAction::Trash { path: h.h(rel) });
        assert!(is_deny(h.risk(&a)), "{rel}");
        let r = authorize(a, &h.env, approved(ApprovedBy::SudoWindow));
        assert!(matches!(r, Err(Denied::Forbidden(_))), "{rel}: {r:?}");
    }
}

#[test]
fn buscar_en_proc_o_leer_un_proceso_pide_confirmacion() {
    let h = home();
    assert_eq!(h.risk(&search(p("/proc"))), PROTECTED);
    assert_eq!(h.risk(&read(p("/proc/self/cmdline"))), PROTECTED);
    assert_eq!(h.risk(&read(p("/proc/cpuinfo"))), Risk::Allow);
}

#[test]
fn una_muestra_de_las_rutas_que_se_anadieron_en_la_g2() {
    let h = home();
    let origen = h.file("Documentos/a");
    // Confirmar para leer (SEC M3, M5 y M6).
    for rel in [
        ".local/share/dayana/dayana.db",
        ".local/share/dayana/piper/piper",
        ".claude.json",
        ".thunderbird/perfil/logins.json",
        ".config/NetworkManager/system-connections/casa.nmconnection",
        ".local/share/Trash/files/id_ed25519",
    ] {
        assert_eq!(h.risk(&read(h.h(rel))), PROTECTED, "{rel}");
    }
    // Destinos de escritura: antepasados con nombre (SEC M1) y lo que se ejecuta al usarse (SEC M5).
    for rel in [
        ".local/share/gnome-shell",
        ".local/share/dbus-1",
        ".local/share/systemd/user/x.service",
        ".cargo",
        ".gitconfig",
        ".config/git/config",
        ".config/nvim/init.lua",
        ".local/share/dayana/piper/piper",
    ] {
        assert_eq!(h.risk(&mv(origen.clone(), h.h(rel))), PROTECTED, "{rel}");
    }
    // Lo que solo se protege al escribir sigue siendo libre de leer.
    assert_eq!(h.risk(&read(h.h(".gitconfig"))), Risk::Allow);
}

/// De punta a punta: una aprobación que caduca no autoriza (F2-U04, RF-05.4).
#[tokio::test(start_paused = true)]
async fn expired_approval_does_not_authorize() {
    use dayana::policy::approval::{Approvals, describe};
    use std::time::Duration;
    use tokio_util::sync::CancellationToken;

    let action = Action::Fs(FsAction::Trash {
        path: p("/home/prueba/x.txt"),
    });
    let text = describe(&action, &classify(&action, &env(false)), "")
        .expect("la papelera pide aprobación y cabe");
    let approvals = Approvals::new();
    let cancel = CancellationToken::new();
    let (a, c) = (approvals.clone(), cancel.clone());
    let task = tokio::spawn(async move { a.request(text, &c).await });
    approvals
        .watch()
        .wait_for(|v| v.is_some())
        .await
        .expect("el emisor sigue vivo");
    tokio::time::advance(Duration::from_secs(120)).await;
    let decision = task.await.expect("sin pánico");
    assert_eq!(decision, Decision::Expired);

    assert_eq!(
        authorize(action, &env(false), Some(decision)).err(),
        Some(Denied::Expired)
    );
}
