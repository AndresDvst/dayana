//! `claude_code` en Windows (W-10c; RF-07.8, RF-05, RF-08.3, ADR-70): `new`, `continue` y `resume`
//! abren `%USERPROFILE%\.local\bin\claude.exe` en una consola nueva, con la carpeta como directorio
//! de trabajo ([`Os::claude_launch`]). La carpeta nunca es un argumento.
//!
//! `list_sessions` lista las de una carpeta dada por su ruta ([`Os::claude_sessions`], #125); no
//! lanza `claude.exe` ni lee su firma. Buscar una carpeta por su nombre, todavía no (#125, T7).

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use dayana_common::db::Outcome;
use tokio_util::sync::CancellationToken;

use super::{Os, SessionsDir};
use crate::exec::{ToolOutput, unavailable};
use crate::policy::Authorized;
use crate::policy::risk::{PolicyEnv, Reason, Risk, classify, folder_risk};
use crate::tools::claude_sessions::{
    MAX_SESSIONS, MAX_WALK, NO_SESSIONS, SESSIONS_FAILED, SESSIONS_NOT_DIR, WALK_TIME, list_footer,
    session_line, unsure,
};
use crate::tools::fs::PrepareError;
use crate::tools::validate::{clean_field, is_session_id};
use crate::tools::{Action, CANCELLED, ClaudeAction, FolderRef, Halted, blocking, done};

/// Lo que se espera tras un «para» a saber si la terminal llegó a abrirse.
const CANCEL_GRACE: Duration = Duration::from_secs(2);

const NO_SEARCH: &str = "buscar una carpeta por su nombre todavía no disponible en Windows; no se \
     ejecutó: usa su ruta completa";
const NOT_CLAUDE: &str = "no es una acción de Claude Code; no se ejecutó";
const UNRESOLVED: &str = "carpeta sin resolver; no se ejecutó";
const BAD_ID: &str = "identificador de sesión no válido; no se ejecutó";
const FOLDER_CHANGED: &str = "la carpeta cambió desde que se autorizó, o es protegida y pasa por un \
     enlace o una unión; no se ejecutó. Vuelve a pedirlo";
const NOT_A_FOLDER: &str = "la carpeta no existe o no es una carpeta; no se ejecutó";
const NOT_INSTALLED: &str = r"Claude Code no está en %USERPROFILE%\.local\bin\claude.exe (su instalador nativo); no se ejecutó";
const DENIED: &str = "claude.exe pasa por un enlace o Windows negó el acceso; no se ejecutó";
const SIG_CHANGED: &str =
    "la firma de claude.exe cambió desde que se autorizó; no se ejecutó. Vuelve a pedirlo";
const FAILED: &str = "no se pudo abrir Claude Code";
const UNKNOWN_END: &str = "cancelado; no se sabe si la terminal llegó a abrirse";

/// Antes de clasificar: lo que en Windows todavía no existe (buscar una carpeta por su nombre) se
/// rechaza sin tocar el disco ni preguntar al usuario; el resto pasa tal cual.
pub fn resolve(action: Action, env: &PolicyEnv) -> Result<Action, PrepareError> {
    resolve_with(action, env, MAX_WALK, WALK_TIME)
}

/// [`resolve`] con el tope de entradas y el plazo como parámetros, para probarlos pequeños (#125 T7).
// RED: todavía rechaza todo nombre con `NO_SEARCH`; el GREEN busca bajo `env.home`.
pub fn resolve_with(
    action: Action,
    _env: &PolicyEnv,
    _cap: usize,
    _time: Duration,
) -> Result<Action, PrepareError> {
    let why = match &action {
        Action::ClaudeCode(
            ClaudeAction::ListSessions {
                folder: FolderRef::Name(_),
            }
            | ClaudeAction::New {
                folder: FolderRef::Name(_),
            }
            | ClaudeAction::Continue {
                folder: FolderRef::Name(_),
            }
            | ClaudeAction::Resume {
                folder: FolderRef::Name(_),
                ..
            },
        ) => NO_SEARCH,
        _ => return Ok(action),
    };
    Err(PrepareError::Refused(why.to_owned()))
}

/// Abre la terminal de la acción autorizada. Justo antes vuelve a clasificar y mira la carpeta.
pub(crate) async fn run(
    os: Option<&Arc<dyn Os>>,
    a: &Authorized,
    cancel: &CancellationToken,
) -> ToolOutput {
    let Some(os) = os else {
        return unavailable();
    };
    if let Action::ClaudeCode(ClaudeAction::ListSessions { folder }) = a.action() {
        return list(os, a.env(), folder, cancel).await;
    }
    let (folder, args, opened) = match order(a.action()) {
        Ok(order) => order,
        Err(why) => return done(Outcome::NotExecuted, why),
    };
    if cancel.is_cancelled() {
        return done(Outcome::Cancelled, CANCELLED);
    }
    let (os, action, env) = (Arc::clone(os), a.action().clone(), a.env().clone());
    let (authorized, stop) = (a.risk(), cancel.clone());
    // Clasificar y mirar la carpeta leen el disco: fuera del hilo de tokio.
    let job = move || {
        // Primero: una UNC da `Deny` por su texto, antes de que nada la toque.
        let now = classify(&action, &env);
        if now != authorized {
            tracing::warn!(?authorized, ?now, "claude_code: el riesgo cambió");
            return done(Outcome::NotExecuted, FOLDER_CHANGED);
        }
        match std::fs::metadata(&folder) {
            Ok(m) if m.is_dir() => {}
            Ok(_) => return done(Outcome::Error, NOT_A_FOLDER),
            Err(e) => {
                tracing::warn!(kind = ?e.kind(), "claude_code: no se pudo mirar la carpeta");
                return done(Outcome::Error, NOT_A_FOLDER);
            }
        }
        // Como en Linux: la aprobación de una carpeta protegida vale para la que vio el usuario, no
        // para otra a la que lleve un enlace.
        // shortcut: entre esto y `CreateProcessW` la carpeta puede cambiar; retenerla abierta durante
        // el lanzamiento si llega a importar.
        // Por la CARPETA, no por `authorized`: una firma dudosa gana en `worst` a `ProtectedPath` (#124).
        if needs_link_check(authorized, folder_risk(&folder, &env)) {
            match dayana_win32::elevate::has_reparse_in_path(&folder) {
                Ok(false) => {}
                Ok(true) => return done(Outcome::NotExecuted, FOLDER_CHANGED),
                Err(e) => {
                    tracing::warn!(kind = ?e.kind(), "claude_code: no se pudo mirar la ruta");
                    return done(Outcome::NotExecuted, FOLDER_CHANGED);
                }
            }
        }
        // Un «para» durante las comprobaciones todavía llega a tiempo.
        if stop.is_cancelled() {
            return done(Outcome::Cancelled, CANCELLED);
        }
        // La firma que vio quien autorizó: se vuelve a comprobar sobre el exe retenido al lanzar.
        report(os.claude_launch(&args, &folder, env.claude_sig), opened)
    };
    match blocking(job, cancel, CANCEL_GRACE).await {
        Ok(out) => out,
        Err(Halted::Cancelled) => done(Outcome::Cancelled, UNKNOWN_END),
        Err(Halted::Failed(e)) => {
            tracing::error!("claude_code: falló la tarea de lanzamiento: {e}");
            done(Outcome::Error, FAILED)
        }
    }
}

/// `list_sessions`: solo lee el disco, y no lanza nada ni mira la firma de `claude.exe`.
async fn list(
    os: &Arc<dyn Os>,
    env: &PolicyEnv,
    folder: &FolderRef,
    cancel: &CancellationToken,
) -> ToolOutput {
    if cancel.is_cancelled() {
        return done(Outcome::Cancelled, CANCELLED);
    }
    // `classify` niega un nombre sin resolver, y `resolve` ya lo rechazó.
    let Some(folder) = folder.path().map(Path::to_path_buf) else {
        tracing::error!("claude_code: llegó al ejecutor una carpeta sin resolver");
        return done(Outcome::NotExecuted, UNRESOLVED);
    };
    let (os, home) = (Arc::clone(os), env.home.clone());
    // Solo lee: no hay nada hecho que esperar.
    let read = blocking(
        move || os.claude_sessions(&home, &folder),
        cancel,
        Duration::ZERO,
    )
    .await;
    match read {
        Ok(Ok(dir)) => sessions_text(dir),
        Ok(Err(e)) => {
            tracing::warn!(
                kind = ?e.kind(),
                "claude_code: no se pudieron leer las sesiones: {}",
                clean_field(&e.to_string())
            );
            done(Outcome::Error, SESSIONS_FAILED)
        }
        Err(Halted::Cancelled) => done(Outcome::Cancelled, CANCELLED),
        Err(Halted::Failed(e)) => {
            tracing::error!("claude_code: falló la tarea de lectura: {e}");
            done(Outcome::Error, SESSIONS_FAILED)
        }
    }
}

/// Una línea por sesión (como en Linux) y los avisos de lo que no se pudo mirar.
fn sessions_text(dir: SessionsDir) -> ToolOutput {
    let list = match dir {
        SessionsDir::Missing => return done(Outcome::Ok, NO_SESSIONS),
        SessionsDir::Link => return done(Outcome::Error, SESSIONS_NOT_DIR),
        SessionsDir::Listed(list) => list,
    };
    if list.found.is_empty() {
        return match unsure(list.failed, list.capped) {
            Some(why) => done(Outcome::Error, why),
            None => done(Outcome::Ok, NO_SESSIONS),
        };
    }
    let now = SystemTime::now();
    let mut lines: Vec<String> = list
        .found
        .iter()
        // Defensa en profundidad: `Os` ya da como mucho 10, pero no se confía en ello.
        .take(MAX_SESSIONS)
        .map(|s| session_line(now, &s.id, s.mtime, s.head.as_deref()))
        .collect();
    let shown = lines.len();
    lines.extend(list_footer(list.total, shown, list.failed, list.capped));
    done(Outcome::Ok, lines.join("\n"))
}

/// ¿Hay que comprobar que la carpeta no pasa por un enlace o una unión? Sí si lo autorizado era una
/// carpeta protegida, o si la carpeta lo es aunque otro motivo (la firma de `claude.exe`) ganara al
/// autorizar. `folder` es el riesgo de la carpeta sola.
fn needs_link_check(authorized: Risk, folder: Risk) -> bool {
    let protected = Risk::Confirm(Reason::ProtectedPath);
    authorized == protected || folder == protected
}

/// La carpeta, los argumentos de `claude` y el texto de éxito.
fn order(action: &Action) -> Result<(PathBuf, Vec<OsString>, &'static str), &'static str> {
    let Action::ClaudeCode(claude) = action else {
        tracing::error!(action = action.kind(), "claude_code: acción ajena");
        return Err(NOT_CLAUDE);
    };
    let (folder, args, opened): (_, &[&str], _) = match claude {
        ClaudeAction::New { folder } => (folder, &[], "terminal abierta con Claude Code"),
        ClaudeAction::Continue { folder } => (
            folder,
            &["--continue"],
            "terminal abierta para continuar la última sesión de Claude Code; no compruebo que exista",
        ),
        // `parse` ya lo exige, pero aquí empiezan los argumentos: con `-` delante sería una opción.
        ClaudeAction::Resume { session_id, .. } if !is_session_id(session_id) => {
            return Err(BAD_ID);
        }
        ClaudeAction::Resume { folder, session_id } => (
            folder,
            &["--resume", session_id],
            "terminal abierta para retomar la sesión de Claude Code; no compruebo que exista",
        ),
        // `run` lo atiende antes de llegar aquí.
        ClaudeAction::ListSessions { .. } => return Err(NOT_CLAUDE),
    };
    // `classify` niega un nombre sin resolver, y `parse` solo da rutas Unicode.
    let Some(folder) = folder.path().and_then(|p| p.to_str()) else {
        tracing::error!("claude_code: llegó al ejecutor una carpeta sin resolver");
        return Err(UNRESOLVED);
    };
    let args = args.iter().map(OsString::from).collect();
    Ok((PathBuf::from(folder.replace('/', r"\")), args, opened))
}

/// Lo que recibe el modelo; el detalle del sistema solo va a `tracing`.
fn report(launched: io::Result<()>, opened: &str) -> ToolOutput {
    let Err(e) = launched else {
        return done(Outcome::Ok, opened);
    };
    tracing::warn!(
        "claude_code: no se pudo lanzar: {}",
        clean_field(&e.to_string())
    );
    let why = match e.kind() {
        // `launch_in` rechaza con `InvalidData` una firma distinta de la aprobada (#124).
        io::ErrorKind::InvalidData => return done(Outcome::NotExecuted, SIG_CHANGED),
        io::ErrorKind::NotFound => NOT_INSTALLED,
        io::ErrorKind::PermissionDenied => DENIED,
        _ => FAILED,
    };
    done(Outcome::Error, why)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::risk::ClaudeSig;

    const PROTECTED: Risk = Risk::Confirm(Reason::ProtectedPath);

    #[test]
    fn a_protected_folder_is_link_checked_whatever_won_in_the_risk() {
        for sig in [
            ClaudeSig::Unsigned,
            ClaudeSig::Invalid,
            ClaudeSig::OtherSigner,
            ClaudeSig::Unknown,
        ] {
            let won = Risk::Confirm(Reason::ClaudeSignature(sig));
            assert!(needs_link_check(won, PROTECTED), "{sig:?}");
        }
        assert!(needs_link_check(PROTECTED, PROTECTED));
    }

    #[test]
    fn a_free_folder_is_not_link_checked() {
        let doubtful = Risk::Confirm(Reason::ClaudeSignature(ClaudeSig::Unsigned));
        for authorized in [Risk::Allow, Risk::Confirm(Reason::External), doubtful] {
            assert!(!needs_link_check(authorized, Risk::Allow), "{authorized:?}");
        }
    }
}
