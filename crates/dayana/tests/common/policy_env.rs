//! El `PolicyEnv` de las pruebas de integración.
#![allow(dead_code)] // cada archivo de pruebas usa solo una parte

use dayana::policy::risk::PolicyEnv;
use std::path::Path;

/// En Windows, `run_command` falla cerrado sin la política instalada (W-07b T3): toda prueba que
/// clasifica comandos la instala aquí, una vez por binario. En Linux no hace nada.
pub fn ensure_windows_policy() {
    #[cfg(windows)]
    super::real_policy::install();
}

/// uid 1000, sin texto ajeno y las carpetas de Dayana donde las pone XDG bajo `home`.
pub fn env_at(home: impl AsRef<Path>, daemon_pid: u32) -> PolicyEnv {
    ensure_windows_policy();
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
        claude_sig: dayana::policy::risk::ClaudeSig::Trusted,
    }
}

/// La ruta entrecomillada como lo haría la shell, para que una carpeta con espacios (`TMPDIR`)
/// llegue entera al comando.
pub fn quoted(path: impl AsRef<Path>) -> String {
    let path = path.as_ref().to_str().expect("ruta UTF-8");
    shlex::try_quote(path).expect("sin NUL").into_owned()
}
