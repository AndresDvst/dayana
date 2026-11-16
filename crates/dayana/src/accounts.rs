//! Estado de las cuentas para la ventana (MB-10b, RF-06.7, RF-08.10, ADR-44): Google (de
//! `secrets.toml` y del estado de `GoogleAuth`) y GitHub / GitLab (de `gh` / `glab auth status`).
//! Funciones puras o genéricas en el lanzador, sin D-Bus: el `Service` las llama en cada
//! `AccountStatus`.

use std::path::{Path, PathBuf};
use std::time::Duration;

use dayana_common::secrets::Secrets;
use tokio_util::sync::CancellationToken;

use crate::alerts::minimal_env;
use crate::exec::{CmdEnv, CmdMode, CmdOutput, CmdSpec, CommandRunner};
use crate::google::GoogleApp;
use crate::policy::blacklist::find_in_dirs;

/// Las apps de Google que Dayana conoce: solo sus *scopes* salen por D-Bus (SEC B2 de MB-10a).
const KNOWN_APPS: [GoogleApp; 1] = [GoogleApp::Calendar];
/// Plazo de `auth status`: sin red, `gh` tarda en rendirse y la ventana espera la respuesta.
const AUTH_TIMEOUT: Duration = Duration::from_secs(5);
/// Lo que se guarda de su salida: solo se busca una frase.
const AUTH_OUTPUT: usize = 8 * 1024;
// shortcut: «no hay sesión» se reconoce por el texto en inglés de `gh` 2.46 y una suposición para
// `glab` (sin red ambos salen con 1); confirmarlo en la G3 con y sin red y ajustar si cambia el texto.
/// Frases de `gh` / `glab auth status` que dicen que no hay sesión.
const NO_SESSION: [&str; 2] = ["not logged in", "No token"];

/// Una fila de `AccountStatus` (`a(ssxas)`): `(id, estado, desde, concedidos)`. `id` es `google`,
/// `github` o `gitlab`; `estado`, `connected` / `disconnected` / `expired` / `partial` (Google) o
/// `connected` / `disconnected` / `unknown` / `missing_tool` (forjas); `desde`, segundos Unix de
/// `gcal_since` (0 si no hay); `concedidos`, los *scopes* conocidos (nunca uno ajeno).
pub type AccountRow = (String, String, i64, Vec<String>);

/// Las forjas cuya sesión se mira con `auth status`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Forge {
    GitHub,
    GitLab,
}

/// La fila de Google. `revoked` y `granted` vienen del `GoogleAuth` compartido (`granted` `None` =
/// permisos desconocidos); `fresh_login` es «hubo un `FinishGoogleLogin` bueno desde que arrancó el
/// demonio», que anula un `expired` viejo.
pub fn google_row(
    secrets: &Secrets,
    revoked: bool,
    granted: Option<&[String]>,
    fresh_login: bool,
) -> AccountRow {
    // Tras un login nuevo, lo concedido del compartido es del token viejo: se tiene por desconocido.
    let granted = granted.filter(|_| !fresh_login);
    let known: Vec<String> = granted
        .unwrap_or_default()
        .iter()
        .filter(|s| KNOWN_APPS.iter().any(|a| a.scope() == s.as_str()))
        .cloned()
        .collect();
    let lacks_one = granted.is_some()
        && KNOWN_APPS
            .iter()
            .any(|a| !known.iter().any(|s| s == a.scope()));
    let state = if secrets.has_partial_google() {
        "partial"
    } else if secrets.google().is_none() {
        "disconnected"
    } else if revoked && !fresh_login {
        "expired"
    } else if lacks_one {
        "partial"
    } else {
        "connected"
    };
    // CC-03, `.ok()` justificado: `gcal_since` lo escribe el demonio; uno fuera de `i64` es basura y
    // se muestra como «sin fecha» (0), igual que si faltara.
    let since = secrets
        .gcal_since()
        .and_then(|t| i64::try_from(t).ok())
        .unwrap_or(0);
    ("google".to_owned(), state.to_owned(), since, known)
}

/// La fila de `forge`: busca el programa en `dirs` (sin él, `missing_tool`, sin lanzar nada) y
/// lanza `<programa> auth status` con `runner` (desde `home`, entorno limpio, plazo corto).
pub async fn forge_row<R: CommandRunner>(
    runner: &R,
    forge: Forge,
    dirs: &[PathBuf],
    home: &Path,
    cancel: &CancellationToken,
) -> AccountRow {
    let (id, program) = match forge {
        Forge::GitHub => ("github", "gh"),
        Forge::GitLab => ("gitlab", "glab"),
    };
    let row = |state: &str| (id.to_owned(), state.to_owned(), 0, Vec::new());
    let found = match find_in_dirs(program, dirs) {
        // Una ruta que no es UTF-8 no puede ir en el argv: cuenta como si no estuviera.
        Ok(found) => found.iter().find_map(|p| p.to_str()).map(str::to_owned),
        Err(e) => {
            tracing::warn!(programa = program, error = %e, "no se pudo buscar el programa");
            return row("unknown");
        }
    };
    let Some(path) = found else {
        return row("missing_tool");
    };
    let spec = CmdSpec {
        argv: vec![path, "auth".to_owned(), "status".to_owned()],
        arg0: None,
        pipe: Vec::new(),
        // CC-03, `.ok()` justificado: una variable que falta o no es UTF-8 no se le pasa a `gh`.
        env: CmdEnv::Clean(minimal_env(home, &|name| std::env::var(name).ok())),
        workdir: home.to_path_buf(),
        timeout: AUTH_TIMEOUT,
        mode: CmdMode::CaptureUpTo(AUTH_OUTPUT),
    };
    row(auth_state(&runner.run(spec, cancel).await))
}

/// El estado de una salida de `auth status`, en el orden de [`CmdOutput`]. Sin red también sale con
/// 1, así que solo el texto de «no hay sesión» da `disconnected`; lo demás, `unknown`. La salida no
/// se registra: puede llevar el usuario o un trozo del *token*.
fn auth_state(out: &CmdOutput) -> &'static str {
    if out.launch_error.is_some()
        || out.left_running
        || out.cancelled
        || out.timed_out
        || out.signal.is_some()
    {
        return "unknown";
    }
    if out.exit_code == Some(0) {
        return "connected";
    }
    let said = |bytes: &[u8]| {
        let text = String::from_utf8_lossy(bytes);
        NO_SESSION.iter().any(|p| text.contains(p))
    };
    if said(&out.stdout) || said(&out.stderr) {
        "disconnected"
    } else {
        "unknown"
    }
}
