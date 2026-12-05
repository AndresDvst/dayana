//! Lo de las herramientas de archivos que en Windows todavía no existe: cada paso **falla cerrado**
//! (RF-05). Nada se prepara, se sube ni se baja. `list` y `read` están en `windows.rs`.

use super::PrepareError;
use crate::exec::ToolOutput;
use crate::policy::Authorized;
use crate::policy::risk::PolicyEnv;
use crate::tools::{Action, DriveAction, FsAction};
use dayana_common::db::Outcome;
use std::fs::File;
use std::path::{Path, PathBuf};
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
        // Igual que `linux/prepare.rs`. La papelera pasa: `Executor::run` la manda al hijo, solo aprobada
        // (`shell_windows`). Del resto, `windows::run` solo ejecuta `list` y `read`, y los stubs de
        // subida y bajada paran lo demás.
        other => Ok(other),
    }
}

/// Un adjunto ya comprobado. En Windows solo se producirán PDF (`pdf_windows`, W-12c).
// shortcut: texto e imagen solo se construyen en Linux; quitar el `allow` cuando haya adjuntos.
#[allow(dead_code)]
pub(crate) enum Attached {
    Text(String),
    Image {
        mime: &'static str,
        data: Arc<[u8]>,
    },
    Protected,
    /// El *handle* abierto con las reglas de ADR-68 (nunca se reabre por la ruta) y su ruta final.
    Pdf {
        fd: File,
        real: PathBuf,
    },
}

/// Por qué no se puede adjuntar. Los mensajes son fijos y nunca llevan la ruta real.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// No es un PDF (o no hay política): los demás adjuntos aún no existen en Windows.
    Unsupported,
    /// Prohibida, no absoluta, UNC, no existe o no se pudo abrir.
    Unreadable,
    /// Un PDF en una ruta `Confirm`.
    PdfProtected,
}

impl Refusal {
    pub(crate) fn message(&self) -> &'static str {
        match self {
            Refusal::Unsupported => "Los adjuntos aún no están disponibles en Windows",
            Refusal::Unreadable => "Ese archivo no se puede leer",
            Refusal::PdfProtected => {
                "Ese PDF está en una carpeta protegida; cópialo a otra para adjuntarlo"
            }
        }
    }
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
