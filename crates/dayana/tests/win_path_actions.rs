#![cfg(windows)]
#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

//! #115 (RF-05, ADR-68): TODA acción con ruta se clasifica con las reglas de Windows. Con un resolutor y
//! un lector de enlaces de mentira: sin disco, sin red. La política es de todo el proceso, así que este
//! binario instala la suya.

use std::ffi::OsString;
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, Once, PoisonError};

use dayana::policy::approval::describe;
use dayana::policy::risk::{PolicyEnv, Reason, Recent, Risk, classify};
use dayana::policy::windows::paths::{KnownFolders, PathResolver, Resolved, check_links};
use dayana::policy::windows::wiring::{self, WinPolicy};
use dayana::tools::{Action, ClaudeAction, DesktopAction, DriveAction, FolderRef, FsAction};
use dayana_common::config::AppsOff;
use dayana_common::paths::Paths;
use serde_json::json;

const FREE: &str = r"C:\Users\x\Documents\libre.txt";
const PROTECTED: Risk = Risk::Confirm(Reason::ProtectedPath);
const WRITE: Risk = Risk::Confirm(Reason::WriteFile);
const DELETE: Risk = Risk::Confirm(Reason::Delete);

/// Cada ruta que llegó al resolutor o al lector de enlaces, en minúsculas.
static SEEN: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn note(what: &str) {
    let mut seen = SEEN.lock().unwrap_or_else(PoisonError::into_inner);
    seen.push(what.to_lowercase());
}

fn seen_any(needle: &str) -> Vec<String> {
    let seen = SEEN.lock().unwrap_or_else(PoisonError::into_inner);
    seen.iter()
        .filter(|s| s.contains(needle))
        .cloned()
        .collect()
}

/// `red` es un enlace a una UNC y `union`, una unión local que lleva a `red`.
fn link(level: &str) -> io::Result<Option<String>> {
    note(level);
    Ok(match level.to_lowercase().as_str() {
        r"c:\users\x\red" => Some(r"\\?\UNC\dayana-unc\share".to_owned()),
        r"c:\users\x\union" => Some(r"C:\Users\x\red".to_owned()),
        _ => None,
    })
}

/// Como el resolutor real: mira los enlaces sin seguirlos y, si todo es local, da la identidad.
struct Double;

impl PathResolver for Double {
    fn resolve(&self, input: &str) -> io::Result<Resolved> {
        note(input);
        check_links(input, &link)?;
        let final_path = if input.eq_ignore_ascii_case(r"C:\Users\x\atajo.lnk") {
            r"D:\destino\real.txt"
        } else {
            input
        };
        Ok(Resolved {
            final_path: final_path.to_owned(),
            links: 1,
            handle: None,
        })
    }
}

fn env() -> PolicyEnv {
    static INSTALL: Once = Once::new();
    let (home, roaming, local) = (
        Path::new(r"C:\Users\x"),
        Path::new(r"C:\Users\x\AppData\Roaming"),
        Path::new(r"C:\Users\x\AppData\Local"),
    );
    INSTALL.call_once(|| {
        let kf = KnownFolders::new(
            r"C:\Users\x",
            r"C:\Users\x\AppData\Roaming",
            r"C:\Users\x\AppData\Local",
            r"C:\ProgramData",
            r"C:\Program Files",
            r"C:\Windows\System32",
        )
        .expect("carpetas de prueba válidas");
        let paths = Paths::resolve_windows(home, roaming, local);
        wiring::install(WinPolicy::new(kf, paths, Box::new(Double))).expect("una sola vez");
    });
    // Las carpetas «de Linux» a propósito: las reglas de Windows no dependen de ellas.
    PolicyEnv {
        home: home.to_path_buf(),
        config_dir: home.join(r".config\dayana"),
        data_dir: home.join(r".local\share\dayana"),
        uid: 0,
        daemon_pid: 1,
        tainted: false,
        apps_off: AppsOff::default(),
        recent: Recent::default(),
        claude_sig: dayana::policy::risk::ClaudeSig::Trusted,
    }
}

fn download(path: PathBuf) -> Action {
    let args = json!({ "action": "download", "id": "abc123", "path": r"C:\x" });
    let Action::Drive(DriveAction::Download { id, plan, .. }) =
        Action::parse("drive", &args, &env()).expect("bajada válida")
    else {
        panic!("no es una bajada");
    };
    Action::Drive(DriveAction::Download { id, path, plan })
}

/// Cada acción con ruta (menos `open`) con `path` en su sitio, y lo que se espera de ella: `read` para
/// las que solo leen, `source` para el origen de un `move`, `target` para lo que se crea, `write`,
/// `trash` y `download`.
struct Want {
    read: Risk,
    source: Risk,
    target: Risk,
    write: Risk,
    trash: Risk,
    download: Risk,
}

fn all(path: &Path, w: &Want) -> Vec<(Action, Risk)> {
    let p = || path.to_path_buf();
    let free = || PathBuf::from(FREE);
    let folder = || FolderRef::Path(p());
    let fs = Action::Fs;
    vec![
        (
            fs(FsAction::Search {
                path: p(),
                query: "q".into(),
            }),
            w.read,
        ),
        (fs(FsAction::Read { path: p() }), w.read),
        (fs(FsAction::List { path: p() }), w.read),
        (fs(FsAction::Mkdir { path: p() }), w.target),
        (
            fs(FsAction::Copy {
                path: p(),
                dest: free(),
            }),
            w.read,
        ),
        (
            fs(FsAction::Copy {
                path: free(),
                dest: p(),
            }),
            w.target,
        ),
        (
            fs(FsAction::Move {
                path: p(),
                dest: free(),
            }),
            w.source,
        ),
        (
            fs(FsAction::Move {
                path: free(),
                dest: p(),
            }),
            w.target,
        ),
        (fs(FsAction::write(p(), "x")), w.write),
        (fs(FsAction::Trash { path: p() }), w.trash),
        (
            Action::Desktop(DesktopAction::Wallpaper { path: p() }),
            w.read,
        ),
        (
            Action::Drive(DriveAction::Upload {
                path: p(),
                folder: None,
                plan: None,
            }),
            // Subir ya pide `External`; una ruta protegida o prohibida pesa más.
            w.read.worst(Risk::Confirm(Reason::External)),
        ),
        (download(p()), w.download),
        (
            Action::ClaudeCode(ClaudeAction::New { folder: folder() }),
            w.read,
        ),
        (
            Action::ClaudeCode(ClaudeAction::Continue { folder: folder() }),
            w.read,
        ),
        (
            Action::ClaudeCode(ClaudeAction::Resume {
                folder: folder(),
                session_id: "s".into(),
            }),
            w.read,
        ),
        (
            Action::ClaudeCode(ClaudeAction::ListSessions { folder: folder() }),
            w.read,
        ),
    ]
}

fn open(path: &Path) -> Action {
    Action::Desktop(DesktopAction::OpenPath {
        path: path.to_path_buf(),
    })
}

fn assert_all_denied(path: &Path) {
    let env = env();
    let deny = Risk::Deny("x");
    let w = Want {
        read: deny,
        source: deny,
        target: deny,
        write: deny,
        trash: deny,
        download: deny,
    };
    let actions = all(path, &w).into_iter().map(|(a, _)| a);
    for action in actions.chain([open(path)]) {
        let risk = classify(&action, &env);
        assert!(matches!(risk, Risk::Deny(_)), "{action:?}: {risk:?}");
    }
}

#[test]
fn a_network_or_device_path_is_denied_without_touching_any_reader() {
    for path in [
        r"\\dayana-red\share\a.txt",
        "//dayana-red/share/a.txt",
        r"\\?\UNC\dayana-red\share\a.txt",
        r"\??\UNC\dayana-red\share\a.txt",
        r"\\.\pipe\dayana-red",
    ] {
        assert_all_denied(Path::new(path));
    }
    assert_eq!(seen_any("dayana-red"), Vec::<String>::new());
}

#[test]
fn a_link_that_leads_to_the_network_is_denied_without_following_it() {
    for path in [r"C:\Users\x\red\a.txt", r"C:\Users\x\union\a.txt"] {
        assert_all_denied(Path::new(path));
    }
    // El destino de red no se mira nunca, ni nada por debajo del enlace.
    assert_eq!(seen_any(r"dayana-unc"), Vec::<String>::new());
    let below: Vec<String> = seen_any(r"\red\a.txt\");
    assert_eq!(below, Vec::<String>::new());
}

#[test]
fn a_free_path_keeps_the_level_of_each_action() {
    let env = env();
    let w = Want {
        read: Risk::Allow,
        source: Risk::Allow,
        target: Risk::Allow,
        write: WRITE,
        trash: DELETE,
        download: WRITE,
    };
    for (action, want) in all(Path::new(r"C:\Users\x\Documents\otro.txt"), &w) {
        assert_eq!(classify(&action, &env), want, "{action:?}");
    }
}

#[test]
fn a_protected_path_asks_even_to_read_it() {
    let env = env();
    let w = Want {
        read: PROTECTED,
        source: PROTECTED,
        target: PROTECTED,
        write: WRITE,
        trash: DELETE,
        download: WRITE,
    };
    for path in [
        r"C:\Users\x\.ssh\config",
        r"C:\Users\x\Documents\.env",
        r"C:\Users\x\AppData\Local\Google\Chrome\User Data\x.txt",
    ] {
        for (action, want) in all(Path::new(path), &w) {
            assert_eq!(classify(&action, &env), want, "{action:?}");
        }
        assert_ne!(
            classify(&open(Path::new(path)), &env),
            Risk::Allow,
            "{path}"
        );
    }
}

/// El tipo de acceso llega de la acción a la política: buscar en un antepasado de lo protegido, escribir
/// donde solo escribir pregunta y la papelera (que es escribir) no valen lo mismo que leer.
#[test]
fn the_access_of_each_action_reaches_the_policy() {
    let env = env();
    let fs = |a| classify(&Action::Fs(a), &env);
    let profile = || PathBuf::from(r"C:\Users\x");
    let search = FsAction::Search {
        path: profile(),
        query: "q".into(),
    };
    assert_eq!(fs(search), PROTECTED);
    assert_eq!(fs(FsAction::List { path: profile() }), Risk::Allow);

    let startup = || {
        PathBuf::from(r"C:\Users\x\AppData\Roaming\Microsoft\Windows\Start Menu\Programs\Startup")
    };
    assert_eq!(fs(FsAction::Mkdir { path: startup() }), PROTECTED);
    let copy = FsAction::Copy {
        path: FREE.into(),
        dest: startup(),
    };
    assert_eq!(fs(copy), PROTECTED);
    assert_eq!(fs(FsAction::Read { path: startup() }), Risk::Allow);

    // `Delete` pesa más que `ProtectedPath`: que la papelera escribe solo se ve donde escribir es `Deny`.
    let inside = PathBuf::from(r"C:\Users\x\AppData\Roaming\Dayana\otro.txt");
    assert_eq!(
        fs(FsAction::Trash { path: inside }),
        Risk::Deny("ruta prohibida")
    );
}

/// ADR-43: la configuración de Dayana se lee con confirmación y no se cambia ni con ella.
#[test]
fn dayana_config_asks_to_read_and_is_never_changed() {
    let env = env();
    let deny = Risk::Deny("ruta prohibida");
    let w = Want {
        read: PROTECTED,
        source: deny,
        target: deny,
        write: deny,
        trash: deny,
        download: deny,
    };
    let config = Path::new(r"C:\Users\x\AppData\Roaming\Dayana\config.toml");
    for (action, want) in all(config, &w) {
        assert_eq!(classify(&action, &env), want, "{action:?}");
    }
    // Un antepasado de la configuración tampoco se crea, se llena ni se mueve.
    let above = PathBuf::from(r"C:\Users\x\AppData\Roaming");
    for action in [
        Action::Fs(FsAction::Mkdir {
            path: above.clone(),
        }),
        Action::Fs(FsAction::Move {
            path: above.clone(),
            dest: FREE.into(),
        }),
        download(above.clone()),
    ] {
        assert_eq!(classify(&action, &env), deny, "{action:?}");
    }
}

/// Lo que no se lee ni se escribe nunca (ADR-68): `secrets.bin` y `gcloud`.
#[test]
fn secrets_and_gcloud_are_never_used() {
    for path in [
        r"C:\Users\x\AppData\Local\Dayana\secrets.bin",
        r"C:\Users\x\AppData\Roaming\gcloud\credentials.db",
    ] {
        assert_all_denied(Path::new(path));
    }
}

/// Una ruta que no es Unicode no se clasifica con pérdida (podría nombrar otro archivo).
#[test]
fn a_path_that_is_not_unicode_is_denied() {
    let mut wide: Vec<u16> = r"C:\dayana-wtf\".encode_utf16().collect();
    wide.push(0xD800);
    assert_all_denied(&PathBuf::from(OsString::from_wide(&wide)));
    assert_eq!(seen_any("dayana-wtf"), Vec::<String>::new());
}

/// La ventana de aprobación saca el destino del resolutor de la política (que no sigue enlaces hacia la
/// red), no de `canonicalize`.
#[test]
fn the_approval_text_of_open_takes_the_target_from_the_policy_resolver() {
    env();
    let text = describe(
        &open(Path::new(r"C:\Users\x\atajo.lnk")),
        &Risk::Confirm(Reason::Execute),
        "",
    )
    .expect("texto de aprobación");
    assert!(
        // La ventana escribe cada barra doblada.
        text.detail().contains(r"Destino: D:\\destino\\real.txt"),
        "{}",
        text.detail()
    );
}
