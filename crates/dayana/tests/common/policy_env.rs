//! El `PolicyEnv` de las pruebas de integración.
#![allow(dead_code)] // cada archivo de pruebas usa solo una parte

use dayana::policy::risk::PolicyEnv;
use std::path::Path;

/// uid 1000, sin texto ajeno y las carpetas de Dayana donde las pone XDG bajo `home`.
pub fn env_at(home: impl AsRef<Path>, daemon_pid: u32) -> PolicyEnv {
    let home = home.as_ref();
    PolicyEnv {
        home: home.to_path_buf(),
        config_dir: home.join(".config/dayana"),
        data_dir: home.join(".local/share/dayana"),
        uid: 1000,
        daemon_pid,
        tainted: false,
        apps_off: dayana_common::config::AppsOff::default(),
        recent: dayana::policy::risk::Recent::default(),
    }
}

/// La ruta entrecomillada como lo haría la shell, para que una carpeta con espacios (`TMPDIR`)
/// llegue entera al comando.
pub fn quoted(path: impl AsRef<Path>) -> String {
    let path = path.as_ref().to_str().expect("ruta UTF-8");
    shlex::try_quote(path).expect("sin NUL").into_owned()
}
