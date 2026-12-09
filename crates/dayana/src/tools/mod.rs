//! Herramientas que el agente ofrece al modelo.

use crate::exec::ToolOutput;
use dayana_common::config::App;
use dayana_common::db::Outcome;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

mod actions;
mod parse;
mod specs;
#[cfg(test)]
mod tests;
pub(crate) mod validate;

pub mod command;
mod command_windows;
pub mod drive;
pub mod fs;
pub mod mail;
pub mod notes;
#[cfg(target_os = "linux")]
pub mod process;
pub mod shell_windows;
pub mod sudo_windows;

#[cfg(target_os = "linux")]
pub use crate::platform::linux::tools::{claude_code, desktop, media, net, system};

#[cfg(windows)]
pub use crate::platform::windows::tools::{media, net, system};

/// Claude Code en Windows: todavía no existe, así que `resolve` falla cerrado (RF-05).
#[cfg(windows)]
pub(crate) mod claude_code {
    use super::Action;
    use super::fs::PrepareError;
    use crate::policy::risk::PolicyEnv;

    /// Rechaza toda acción de Claude Code antes de preguntar al usuario; el resto pasa tal cual.
    pub(crate) fn resolve(action: Action, _env: &PolicyEnv) -> Result<Action, PrepareError> {
        match action {
            Action::ClaudeCode(_) => Err(PrepareError::Refused(
                "Claude Code aún no está disponible en Windows; no se ejecutó".to_owned(),
            )),
            other => Ok(other),
        }
    }
}

#[cfg(any(target_os = "linux", windows))]
use actions::fingerprint;
pub use actions::{
    CalendarAction, ClaudeAction, CommandLine, DesktopAction, FolderRef, FsAction, NoteAction,
    SystemAction, ToolError, WritePlan,
};
pub use drive::{DriveAction, DriveFolder, DriveId, DrivePlan, ShareRole, UploadPlan};
pub use mail::{GmailAction, Mail, Reply, ReplyPlan};
use parse::Args;
use specs::app_of;
pub use specs::{ToolSpec, specs, specs_for};

/// Lo que se responde cuando una herramienta no existe: lo comparten `Action::parse` y el turno.
pub(crate) const UNKNOWN_TOOL: &str = "herramienta desconocida";

/// Por qué [`blocking`] no trae lo que devolvió el trabajo.
#[derive(Debug)]
pub(crate) enum Halted {
    /// Se canceló antes de que acabara (o de que empezara) y no acabó dentro de la espera.
    Cancelled,
    /// La tarea se rompió (un pánico): quien llama lo registra con su contexto.
    Failed(tokio::task::JoinError),
}

/// Lo que se responde cuando «para» llega a media herramienta.
pub(crate) const CANCELLED: &str = "[cancelado]";

/// Respuesta de una herramienta que no devuelve código de salida.
pub(crate) fn done(outcome: Outcome, content: impl Into<String>) -> ToolOutput {
    ToolOutput {
        content: content.into(),
        outcome,
        exit_code: None,
    }
}

/// Corre `job` en `spawn_blocking`, fuera del hilo de tokio. Un montaje de red o FUSE puede colgar
/// la llamada al sistema, y «para» tiene que responder: al cancelar se deja de esperar, salvo
/// `grace`, lo que se le sigue esperando a un trabajo que pudo cambiar ya algo para saber qué hizo.
/// Con el token ya cancelado no se lanza.
pub(crate) async fn blocking<T: Send + 'static>(
    job: impl FnOnce() -> T + Send + 'static,
    cancel: &CancellationToken,
    grace: Duration,
) -> Result<T, Halted> {
    if cancel.is_cancelled() {
        return Err(Halted::Cancelled);
    }
    let mut job = tokio::task::spawn_blocking(job);
    // shortcut: al cancelar, el hilo bloqueado sigue hasta que el disco responda y, pasada la espera, su resultado se descarta (lo que haga después queda hecho); un hilo propio con tope si llegan a acumularse
    let joined = tokio::select! {
        // Primero la cancelación: un «para» que llega a la vez que el resultado gana.
        biased;
        () = cancel.cancelled() => {
            if grace.is_zero() {
                return Err(Halted::Cancelled);
            }
            match tokio::time::timeout(grace, job).await {
                Ok(joined) => joined,
                Err(_) => return Err(Halted::Cancelled),
            }
        }
        joined = &mut job => joined,
    };
    joined.map_err(Halted::Failed)
}

/// Acción ya analizada: una variante por cada valor de `action` de `specs()`, con parámetros
/// tipados y rutas absolutas. El riesgo se calcula sobre esto, nunca sobre el nombre de la herramienta.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Command(CommandLine),
    Fs(FsAction),
    Desktop(DesktopAction),
    System(SystemAction),
    ClaudeCode(ClaudeAction),
    Notes(NoteAction),
    Calendar(CalendarAction),
    Gmail(GmailAction),
    Drive(DriveAction),
}

impl Action {
    /// El nombre de la variante, sin su contenido: es lo que va al registro en las ramas que no
    /// deberían ocurrir. Un `write` lleva el texto; el portapapeles, lo copiado; un comando, quizá un
    /// secreto (G2 de F2: TD B1, SEC B1).
    pub fn kind(&self) -> &'static str {
        match self {
            Action::Command(_) => "Command",
            Action::Fs(_) => "Fs",
            Action::Desktop(_) => "Desktop",
            Action::System(_) => "System",
            Action::ClaudeCode(_) => "ClaudeCode",
            Action::Notes(_) => "Notes",
            Action::Calendar(_) => "Calendar",
            Action::Gmail(_) => "Gmail",
            Action::Drive(_) => "Drive",
        }
    }

    /// La app de Ajustes → Apps a la que pertenece la acción; `None` = núcleo, sin interruptor (ADR-43).
    pub fn app(&self) -> Option<App> {
        app_of(self)
    }
}
