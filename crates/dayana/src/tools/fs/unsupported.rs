//! Lo de las herramientas de archivos que en Windows todavía no existe: cada paso **falla cerrado**
//! (RF-05). Nada se sube ni se baja. Las herramientas de archivos (`list`, `read`, `search`, `mkdir`,
//! `move`, `copy` y `write`) están en `windows.rs`; aquí solo se prepara su `write`.

use super::PrepareError;
use crate::exec::ToolOutput;
use crate::policy::Authorized;
use crate::policy::risk::PolicyEnv;
use crate::policy::windows::wiring;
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

/// Un `write` se prepara (diff y sello, `windows::plan_write`) antes de preguntar al usuario, y subir a
/// Drive se rechaza: aprobar algo que no se puede hacer no tiene sentido. El resto pasa tal cual.
pub fn prepare(action: Action, _env: &PolicyEnv) -> Result<Action, PrepareError> {
    match action {
        Action::Fs(FsAction::Write { path, content, .. }) => {
            let plan = super::windows::plan_write(&path, &content, wiring::get())?;
            Ok(Action::Fs(FsAction::Write {
                path,
                content,
                plan: Some(plan),
            }))
        }
        Action::Drive(DriveAction::Upload { .. }) => {
            Err(PrepareError::Refused(format!("{NO_FILES}; no se subió")))
        }
        // Igual que `linux/prepare.rs`. La papelera pasa: `Executor::run` la manda al hijo, solo aprobada
        // (`shell_windows`). Lo demás de archivos lo ejecuta `windows::run`, y los stubs de subida y
        // bajada paran lo que falta.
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
    /// Lo que no es un PDF: los demás adjuntos aún no existen en Windows.
    Unsupported,
    /// La política de rutas de Windows no está cargada: falla cerrado.
    NoPolicy,
    /// Abrir o leer el archivo tardó más del plazo (p. ej. un marcador de nube sin descargar).
    TimedOut,
    /// Prohibida, no absoluta, UNC, no existe o no se pudo abrir.
    Unreadable,
    /// Un PDF en una ruta `Confirm`: por su carpeta, su nombre o por ser un enlace duro.
    PdfProtected,
}

impl Refusal {
    pub(crate) fn message(&self) -> &'static str {
        match self {
            Refusal::Unsupported => "En Windows solo se pueden adjuntar PDF",
            Refusal::NoPolicy => {
                "No se pudo comprobar la ruta: falta la política de seguridad de Windows; reinicia Dayana"
            }
            Refusal::TimedOut => {
                "Windows tardó demasiado en abrir el archivo (¿está en la nube sin descargar?); \
                 descárgalo e inténtalo de nuevo"
            }
            Refusal::Unreadable => "Ese archivo no se puede leer",
            Refusal::PdfProtected => {
                "Ese PDF está protegido (por su carpeta, su nombre o por ser un enlace duro); \
                 cópialo a otra carpeta para adjuntarlo"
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
