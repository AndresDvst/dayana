//! Estado de las cuentas para la ventana (MB-10b, RF-06.7, RF-08.10, ADR-44): Google (de
//! `secrets.toml` y del estado de `GoogleAuth`) y GitHub / GitLab (de `gh` / `glab auth status`).
//! Funciones puras o genéricas en el lanzador, sin D-Bus: el `Service` las llama en cada
//! `AccountStatus`.

use std::path::{Path, PathBuf};
use std::time::Duration;

use dayana_common::config::AppsOff;
pub use dayana_common::config::Forge;
use dayana_common::secrets::Secrets;
use tokio_util::sync::CancellationToken;

use crate::alerts::minimal_env;
use crate::exec::{CmdEnv, CmdMode, CmdOutput, CmdSpec, CommandRunner};
use crate::google::GoogleApp;
use crate::policy::blacklist::find_in_dirs;

/// Plazo de `auth status`: sin red, `gh` tarda en rendirse y la ventana espera la respuesta.
const AUTH_TIMEOUT: Duration = Duration::from_secs(5);
/// Lo que se guarda de su salida: solo se busca una frase.
const AUTH_OUTPUT: usize = 8 * 1024;
// shortcut: «no hay sesión» se reconoce por el texto en inglés de `gh` 2.46 y una suposición para
// `glab` (sin red ambos salen con 1); confirmarlo en la G3 con y sin red y ajustar si cambia el texto.
/// Frases de `gh` / `glab auth status` que dicen que no hay sesión.
const NO_SESSION: [&str; 2] = ["not logged in", "No token"];

/// Una fila de `AccountStatus` (`a(ssxas)`): `(id, estado, desde, concedidos)`. `id` es `google`,
/// `github` o `gitlab`; `estado`, un [`AccountState::as_str`]; `desde`, segundos Unix de
/// `gcal_since` (0 si no hay); `concedidos`, los *scopes* conocidos (nunca uno ajeno).
pub type AccountRow = (String, String, i64, Vec<String>);

/// El estado de una cuenta. Google: `Connected`, `Disconnected`, `Expired` o `Partial`; las forjas:
/// `Connected`, `Disconnected`, `Unknown` o `MissingTool`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountState {
    Connected,
    Disconnected,
    Expired,
    Partial,
    Unknown,
    MissingTool,
}

impl AccountState {
    /// El texto del cable, el que lee la ventana.
    pub const fn as_str(self) -> &'static str {
        match self {
            AccountState::Connected => "connected",
            AccountState::Disconnected => "disconnected",
            AccountState::Expired => "expired",
            AccountState::Partial => "partial",
            AccountState::Unknown => "unknown",
            AccountState::MissingTool => "missing_tool",
        }
    }
}

/// Lo que dio el último `FinishGoogleLogin` bueno de este demonio: los *scopes* concedidos (`None`
/// = Google no lo dijo).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FreshLogin {
    pub granted: Option<Vec<String>>,
}

/// La fila de Google. `revoked` y `granted` vienen del `GoogleAuth` compartido (`granted` `None` =
/// permisos desconocidos); `fresh` es el login nuevo hecho desde que arrancó el demonio, si lo hubo:
/// anula un `expired` viejo y sus permisos sustituyen a los del compartido, que son del token viejo.
pub fn google_row(
    secrets: &Secrets,
    revoked: bool,
    granted: Option<&[String]>,
    fresh: Option<&FreshLogin>,
    apps_off: AppsOff,
) -> AccountRow {
    let granted = match fresh {
        Some(login) => login.granted.as_deref(),
        None => granted,
    };
    let known: Vec<String> = granted
        .unwrap_or_default()
        .iter()
        .filter(|s| {
            GoogleApp::ALL
                .iter()
                .any(|a| a.scopes().contains(&s.as_str()))
        })
        .cloned()
        .collect();
    let lacks_one = granted.is_some()
        && GoogleApp::ALL
            .iter()
            .filter(|a| !apps_off.is_off(a.app()))
            .flat_map(|a| a.scopes())
            .any(|sc| !known.iter().any(|s| s == sc));
    let state = if secrets.has_partial_google() {
        AccountState::Partial
    } else if secrets.google().is_none() {
        AccountState::Disconnected
    // shortcut: tras un login nuevo, `expired` no se vigila hasta `ReloadConfig` (el compartido es el
    // del token viejo); vale porque la ventana recarga justo después (ADR-44). Si deja de hacerlo,
    // cambiar el compartido por uno con el token nuevo al acabar `FinishGoogleLogin`.
    } else if revoked && fresh.is_none() {
        AccountState::Expired
    } else if lacks_one {
        AccountState::Partial
    } else {
        AccountState::Connected
    };
    // CC-03, `.ok()` justificado: `gcal_since` lo escribe el demonio; uno fuera de `i64` es basura y
    // se muestra como «sin fecha» (0), igual que si faltara.
    let since = secrets
        .gcal_since()
        .and_then(|t| i64::try_from(t).ok())
        .unwrap_or(0);
    ("google".to_owned(), state.as_str().to_owned(), since, known)
}

/// La fila de `forge`: busca el programa en `dirs` (sin él, `missing_tool`, sin lanzar nada) y
/// lanza `<programa> auth status` con `runner`, desde `home` y con el entorno cerrado de
/// [`minimal_env`] (`lookup` da las pocas variables que pasan; en el demonio, las del proceso).
pub async fn forge_row<R: CommandRunner>(
    runner: &R,
    forge: Forge,
    dirs: &[PathBuf],
    home: &Path,
    lookup: &(dyn Fn(&str) -> Option<String> + Sync),
    cancel: &CancellationToken,
) -> AccountRow {
    let program = match forge {
        Forge::Github => "gh",
        Forge::Gitlab => "glab",
    };
    let row = |state: AccountState| {
        (
            forge.name().to_owned(),
            state.as_str().to_owned(),
            0,
            Vec::new(),
        )
    };
    let found = match find_in_dirs(program, dirs) {
        // Una ruta que no es UTF-8 no puede ir en el argv: cuenta como si no estuviera.
        Ok(found) => found.iter().find_map(|p| p.to_str()).map(str::to_owned),
        Err(e) => {
            tracing::warn!(programa = program, error = %e, "no se pudo buscar el programa");
            return row(AccountState::Unknown);
        }
    };
    let Some(path) = found else {
        return row(AccountState::MissingTool);
    };
    let spec = CmdSpec {
        argv: vec![path, "auth".to_owned(), "status".to_owned()],
        arg0: None,
        pipe: Vec::new(),
        env: CmdEnv::Clean(minimal_env(home, lookup)),
        workdir: home.to_path_buf(),
        timeout: AUTH_TIMEOUT,
        mode: CmdMode::CaptureUpTo(AUTH_OUTPUT),
        read_only: Vec::new(),
    };
    match auth_state(&runner.run(spec, cancel).await) {
        Ok(state) => row(state),
        Err(why) => {
            tracing::warn!(
                programa = program,
                motivo = %why,
                "no se sabe si hay sesión en la forja"
            );
            row(AccountState::Unknown)
        }
    }
}

/// El estado de una salida de `auth status`, en el orden de [`CmdOutput`]; `Err` es por qué no se
/// sabe (`unknown`). Sin red también sale con 1, así que solo el texto de «no hay sesión» da
/// `disconnected`. La salida nunca va en el motivo: puede llevar el usuario o un trozo del *token*.
fn auth_state(out: &CmdOutput) -> Result<AccountState, String> {
    if let Some(e) = &out.launch_error {
        return Err(e.clone());
    }
    if out.left_running {
        return Err("no se pudo parar".to_owned());
    }
    if out.cancelled {
        return Err("cancelado".to_owned());
    }
    if out.timed_out {
        return Err(format!("plazo de {} s vencido", AUTH_TIMEOUT.as_secs()));
    }
    if let Some(sig) = out.signal {
        return Err(format!("señal {sig}"));
    }
    if out.exit_code == Some(0) {
        return Ok(AccountState::Connected);
    }
    let said = |bytes: &[u8]| {
        let text = String::from_utf8_lossy(bytes);
        NO_SESSION.iter().any(|p| text.contains(p))
    };
    if said(&out.stdout) || said(&out.stderr) {
        Ok(AccountState::Disconnected)
    } else {
        let code = out
            .exit_code
            .map_or_else(|| "?".to_owned(), |c| c.to_string());
        Err(format!("código {code} sin el texto de «no hay sesión»"))
    }
}
