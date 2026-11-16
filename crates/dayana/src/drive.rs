//! Drive (MC-03, RF-07.17, ADR-50 a ADR-52): listar, subir y bajar con el permiso `drive.file`.
//! La cuenta, el *token* y los errores son de [`GoogleAuth`] (MB-10a). RED: solo las firmas; la
//! implementación llega en el GREEN.

use std::fmt;
use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use dayana_common::db::Outcome;

use crate::exec::ToolOutput;
use crate::google::GoogleAuth;
use crate::policy::Authorized;

/// Base de la API de Drive, sin barra final.
pub const API_BASE: &str = "https://www.googleapis.com/drive/v3";
/// Inicio de la subida reanudable; la `Location` que devuelve debe ser de este mismo origen y su ruta
/// empezar por `/upload/` (V-6).
pub const UPLOAD_BASE: &str =
    "https://www.googleapis.com/upload/drive/v3/files?uploadType=resumable";

/// Principio fijo de todo texto que dice que el archivo puede haber subido: el registro lo marca con
/// [`MOTIVE_UNKNOWN`].
pub const UNKNOWN_UPLOADED: &str = "no se sabe si se subió el archivo";
/// El `motivo` de `actions.detail_json` cuando no se sabe si el archivo se subió.
pub const MOTIVE_UNKNOWN: &str = "no_se_sabe_si_se_subio";

/// Un 403 `fileNotDownloadable` (un documento nativo de Google): texto fijo, sin nada del cuerpo.
pub const NOT_DOWNLOADABLE: &str = "ese archivo no se puede bajar tal cual (es un documento de Google); exportar llega más adelante";

/// ¿Dice `out` de la herramienta `drive` que el archivo puede haberse subido?
pub fn upload_unknown(out: &ToolOutput) -> bool {
    matches!(out.outcome, Outcome::Error | Outcome::Cancelled)
        && out.content.starts_with(UNKNOWN_UPLOADED)
}

/// Cliente de Drive sobre la cuenta de Google.
pub struct Drive {
    auth: Arc<GoogleAuth>,
    api_base: String,
    upload_base: String,
}

impl fmt::Debug for Drive {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Drive")
            .field("api_base", &self.api_base)
            .field("upload_base", &self.upload_base)
            .finish_non_exhaustive()
    }
}

impl Drive {
    /// `api_base` y `upload_base` son [`API_BASE`] y [`UPLOAD_BASE`] en producción.
    pub fn new(auth: Arc<GoogleAuth>, api_base: String, upload_base: String) -> Drive {
        Drive {
            auth,
            api_base,
            upload_base,
        }
    }

    /// La cuenta que usa: la misma que Calendar y Gmail.
    pub fn auth(&self) -> &Arc<GoogleAuth> {
        &self.auth
    }

    /// Ejecuta la acción `drive` ya autorizada (`list`, `upload` o `download`).
    // RED (MC-03): sin implementar.
    pub async fn run(&self, _a: &Authorized, _cancel: &CancellationToken) -> ToolOutput {
        ToolOutput {
            content: "sin implementar".to_owned(),
            outcome: Outcome::Error,
            exit_code: None,
        }
    }
}

#[cfg(test)]
#[path = "drive_tests.rs"]
pub(crate) mod tests;
