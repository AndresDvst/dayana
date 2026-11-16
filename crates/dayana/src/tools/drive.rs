//! Validación de la herramienta `drive` (MC-03, RF-07.17, ADR-50): `list`, `upload` y `download`.
//! Lo que se aprueba y lo que se sube o baja sale de esta `DriveAction`, nunca del texto crudo del
//! modelo. RED: solo las firmas; la implementación llega en el GREEN.

use std::fs::File;
use std::path::{Path, PathBuf};

use dayana_common::db::Outcome;

use super::{Args, ToolError, done};
use crate::exec::ToolOutput;
use crate::policy::Authorized;

/// Acción de `drive` ya analizada. Sin `folder_id` en `upload` (C1), sin crear carpetas ni compartir.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DriveAction {
    /// `query` (≤ 200 caracteres, sin control) y `folder_id` (`[A-Za-z0-9_-]{1,128}`) son opcionales.
    List {
        query: Option<String>,
        folder_id: Option<String>,
    },
    /// `plan` lo rellena solo `fs::prepare`; `parse` pone siempre `None`.
    Upload {
        path: PathBuf,
        plan: Option<UploadPlan>,
    },
    /// `id` con `[A-Za-z0-9_-]{1,128}`; `path` es el archivo destino, que no debe existir.
    Download { id: String, path: PathBuf },
}

/// Lo que la preparación de una subida calculó: ruta real y `(dev, ino, tamaño)` del archivo.
/// Campos privados y `Debug` a mano en el GREEN: solo lo construye `fs::prepare`.
// RED: sin campos todavía.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadPlan;

pub(super) fn drive_action(a: &Args, _action: &str) -> Result<DriveAction, ToolError> {
    // RED (MC-03): sin implementar.
    Err(a.unknown())
}

/// Un archivo recién creado para una bajada, con lo necesario para quitar justo ese.
// RED: el GREEN lo mueve a `tools/fs/` (`write.rs`) y le añade la carpeta, el nombre y la ruta.
#[allow(dead_code)]
pub(crate) struct NewDownload {
    file: File,
}

#[allow(dead_code)]
impl NewDownload {
    /// El archivo, abierto solo para escribir.
    pub(crate) fn file(&self) -> &File {
        &self.file
    }

    /// Quita el archivo creado si su `(dev, ino)` sigue siendo el de este; dice si lo quitó.
    pub(crate) fn remove(self) -> bool {
        false
    }
}

/// Crea `path` con `O_EXCL|O_NOFOLLOW` y modo `0o600` tras reclasificar su carpeta real con `Write`
/// (`on_target`): un destino que ya existe da «ya existe; no se sobrescribe».
// RED (MC-03): sin implementar.
#[allow(dead_code)]
pub(crate) fn create_download(_a: &Authorized, _path: &Path) -> Result<NewDownload, ToolOutput> {
    Err(done(Outcome::Error, "sin implementar"))
}

#[cfg(test)]
#[path = "drive_tests.rs"]
mod tests;
