#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

//! W-07b T3 (RF-05, ADR-67): la conexión de la política de Windows con el arranque. Corre en Linux y en
//! Wine; sin disco ni procesos reales (resolutor de mentira).
//!
//! API que estas pruebas esperan:
//!   `dayana::policy::windows::wiring::{WinPolicy, install, get, command_risk, AlreadyInstalled, NO_POLICY}`;
//!   `dayana::daemon::{protect_process, StartError::Protect}`.
//!
//! La política global (`install`) es de TODO el proceso: se prueba en UN solo test, que va por orden. Los
//! demás tests de este archivo no la tocan.

use std::cell::Cell;
use std::io;

use dayana::daemon::{START_FAILED, StartError, protect_process};
use dayana::policy::risk::Risk;
use dayana::policy::windows::paths::{KnownFolders, PathResolver, Resolved};
use dayana::policy::windows::wiring::{
    AlreadyInstalled, NO_POLICY, WinPolicy, command_risk, get, install,
};
use dayana_common::config::AppsOff;
use dayana_common::paths::Paths;
use std::path::Path;

/// Todo se resuelve a sí mismo, con un solo enlace.
struct Identity;

impl PathResolver for Identity {
    fn resolve(&self, input: &str) -> io::Result<Resolved> {
        Ok(Resolved {
            final_path: input.to_owned(),
            links: 1,
            handle: None,
        })
    }
}

fn policy() -> WinPolicy {
    let kf = KnownFolders::new(
        r"C:\Users\x",
        r"C:\Users\x\AppData\Roaming",
        r"C:\Users\x\AppData\Local",
        r"C:\ProgramData",
        r"C:\Program Files",
        r"C:\Windows\System32",
    )
    .expect("carpetas de prueba válidas");
    let paths = Paths::resolve_windows(
        Path::new(r"C:\Users\x"),
        Path::new(r"C:\Users\x\AppData\Roaming"),
        Path::new(r"C:\Users\x\AppData\Local"),
    );
    WinPolicy::new(kf, paths, Box::new(Identity))
}

/// La política se instala una vez: antes no hay nada y se niega; después se usa; una segunda vez falla y
/// no cambia la primera.
#[test]
fn the_policy_is_installed_once_and_denies_until_then() {
    assert!(get().is_none(), "nadie la instaló todavía");
    for line in ["dir x", "git status", ""] {
        assert_eq!(
            command_risk(line, AppsOff::default()),
            Risk::Deny(NO_POLICY),
            "{line:?}: sin política, se niega (fallo cerrado)"
        );
    }

    install(policy()).expect("la primera instalación");
    assert!(get().is_some());
    // Con ella, `dir x` es una orden interna de solo lectura sobre una ruta libre.
    assert_eq!(command_risk("dir x", AppsOff::default()), Risk::Allow);
    #[cfg(windows)]
    trash_of_an_ancestor_of_dayana_is_denied();

    assert_eq!(install(policy()), Err(AlreadyInstalled));
    assert!(get().is_some());
}

/// La rama Windows de `Trash` en `classify` (W-08a): un antepasado de lo de Dayana no se puede ni aprobar,
/// se escriba como se escriba. Va dentro de la prueba que instala la política.
#[cfg(windows)]
fn trash_of_an_ancestor_of_dayana_is_denied() {
    use dayana::policy::risk::{PolicyEnv, Reason, Recent, classify};
    use dayana::tools::{Action, FsAction};

    let paths = policy().paths().clone();
    let env = PolicyEnv {
        home: paths.home.clone(),
        config_dir: paths.config_dir,
        data_dir: paths.data_dir,
        uid: 0,
        daemon_pid: 1,
        tainted: false,
        apps_off: AppsOff::default(),
        recent: Recent::default(),
        claude_sig: dayana::policy::risk::ClaudeSig::Trusted,
    };
    let risk = |path: &str| classify(&Action::Fs(FsAction::Trash { path: path.into() }), &env);
    for path in [
        r"c:\users\x\appdata\roaming",
        r"C:\USERS\X\APPDATA\LOCAL",
        r"c:\users\x\appdata\local",
        r"C:\USERS\X",
    ] {
        assert_eq!(risk(path), Risk::Deny("ruta prohibida"), "{path}");
    }
    assert_eq!(
        risk(r"C:\Users\x\AppData\Local2"),
        Risk::Confirm(Reason::Delete)
    );
}

// ---- protect_process: el arranque aborta si no se puede proteger ----

#[test]
fn both_protections_run_in_order_when_everything_works() {
    let order = Cell::new(0);
    protect_process(
        || {
            assert_eq!(order.replace(1), 0, "primero el proceso");
            Ok(())
        },
        || {
            assert_eq!(order.replace(2), 1, "después el escritorio");
            Ok(())
        },
    )
    .expect("las dos salieron bien");
    assert_eq!(order.get(), 2);
}

#[test]
fn a_failed_process_protection_aborts_and_the_desktop_is_not_touched() {
    let desktop_ran = Cell::new(false);
    let err = protect_process(
        || Err(io::Error::from(io::ErrorKind::PermissionDenied)),
        || {
            desktop_ran.set(true);
            Ok(())
        },
    )
    .expect_err("debe abortar");
    assert!(matches!(err, StartError::Protect { .. }), "{err:?}");
    assert!(!desktop_ran.get(), "tras el primer fallo no se sigue");
    assert_eq!(err.exit_code(), START_FAILED);
    let text = err.to_string();
    assert!(text.contains("proceso"), "{text}");
}

#[test]
fn a_failed_desktop_protection_aborts_too() {
    let err = protect_process(|| Ok(()), || Err(io::Error::other("sin WinSta0")))
        .expect_err("debe abortar");
    assert!(matches!(err, StartError::Protect { .. }), "{err:?}");
    assert_eq!(err.exit_code(), START_FAILED);
    let text = err.to_string();
    assert!(
        text.contains("escritorio") && text.contains("sin WinSta0"),
        "{text}"
    );
}
