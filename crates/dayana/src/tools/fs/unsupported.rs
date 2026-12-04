//! Las herramientas de archivos en Windows: todavía no existen, así que cada paso **falla
//! cerrado** (RF-05). Nada se prepara, se lee ni se escribe.

use super::PrepareError;
use crate::exec::ToolOutput;
use crate::policy::Authorized;
use crate::policy::risk::PolicyEnv;
use crate::tools::{Action, DriveAction, FsAction};
use dayana_common::db::Outcome;
use std::fs::File;
use std::path::Path;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

const NO_FILES: &str = "las herramientas de archivos aún no están disponibles en Windows";

/// Lo que recibe el modelo de una acción de archivos que no se puede hacer.
fn unavailable() -> ToolOutput {
    ToolOutput {
        content: format!("{NO_FILES}; no se ejecutó"),
        outcome: Outcome::NotExecuted,
        exit_code: None,
    }
}

/// Escribir y subir a Drive se rechazan antes de preguntar al usuario: aprobar algo que no se puede
/// hacer no tiene sentido. El resto pasa tal cual y lo para `Executor::run`.
pub fn prepare(action: Action, _env: &PolicyEnv) -> Result<Action, PrepareError> {
    match action {
        Action::Fs(FsAction::Write { .. }) => {
            Err(PrepareError::Refused(format!("{NO_FILES}; no se escribió")))
        }
        Action::Drive(DriveAction::Upload { .. }) => {
            Err(PrepareError::Refused(format!("{NO_FILES}; no se subió")))
        }
        // Igual que `linux/prepare.rs`: el resto lo paran `Executor::run` (`unavailable`) y los stubs de lectura/bajada.
        other => Ok(other),
    }
}

/// Un adjunto ya comprobado. En Windows no se produce ninguno.
// shortcut: solo se construye en Linux, sin uso en Windows; quitar el `allow` cuando haya adjuntos.
#[allow(dead_code)]
pub(crate) enum Attached {
    Text(String),
    Image { mime: &'static str, data: Arc<[u8]> },
    Protected,
}

/// Por qué no se puede adjuntar: en Windows, siempre este.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Refusal;

impl Refusal {
    pub(crate) fn message(&self) -> &'static str {
        "Los adjuntos aún no están disponibles en Windows"
    }
}

/// Nunca lee nada.
pub(crate) fn read_attachment(
    _path: &Path,
    _env: &PolicyEnv,
    _cancel: &CancellationToken,
) -> Result<Attached, Refusal> {
    Err(Refusal)
}

/// Nunca lee nada.
pub(crate) async fn read_upload(
    _a: &Authorized,
    _cancel: &CancellationToken,
) -> Result<Vec<u8>, ToolOutput> {
    Err(unavailable())
}

/// Un archivo de bajada: en Windows no se puede crear ninguno, así que el tipo no tiene valores.
pub(crate) enum NewDownload {}

impl NewDownload {
    pub(crate) fn file(&self) -> &File {
        match *self {}
    }

    pub(crate) fn keep(self) {
        match self {}
    }

    pub(crate) fn remove(self) -> bool {
        match self {}
    }
}

/// Nunca da el visto bueno a un destino.
pub(crate) async fn check_download_off(
    _a: &Authorized,
    _path: &Path,
    _cancel: &CancellationToken,
) -> Result<(), ToolOutput> {
    Err(unavailable())
}

/// Nunca crea nada.
pub(crate) async fn create_download_off(
    _a: &Authorized,
    _path: &Path,
    _cancel: &CancellationToken,
) -> Result<NewDownload, ToolOutput> {
    Err(unavailable())
}
