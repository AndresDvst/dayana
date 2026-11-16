//! Validación de la herramienta `drive` (MC-03, RF-07.17, ADR-50): `list`, `upload` y `download`.
//! Lo que se aprueba y lo que se sube o baja sale de esta `DriveAction`, nunca del texto crudo del
//! modelo.

use std::fmt;
use std::path::{Path, PathBuf};

use dayana_common::is_control_or_bidi;

use super::{Args, ToolError};

/// Tope de `query`, en caracteres.
const MAX_QUERY_CHARS: usize = 200;

/// Acción de `drive` ya analizada. Sin `folder_id` en `upload` (C1), sin crear carpetas ni compartir.
#[derive(Clone, PartialEq, Eq)]
pub enum DriveAction {
    /// `query` (≤ 200 caracteres, sin control) y `folder_id` (`[A-Za-z0-9_-]{1,128}`) son opcionales.
    List {
        query: Option<String>,
        folder_id: Option<DriveId>,
    },
    /// `plan` lo rellena solo `fs::prepare`; `parse` pone siempre `None`.
    Upload {
        path: PathBuf,
        plan: Option<UploadPlan>,
    },
    /// `id` con `[A-Za-z0-9_-]{1,128}`; `path` es el archivo destino, que no debe existir.
    Download {
        id: DriveId,
        path: PathBuf,
        /// Lo rellena solo `Drive::prepare` (MC-04); `parse` pone siempre `None`.
        plan: Option<DrivePlan>,
    },
    /// Cambia el nombre. `name`: ≤ 200 caracteres, sin `/` ni `is_unsafe_char` (MC-04).
    Rename {
        id: DriveId,
        name: String,
        plan: Option<DrivePlan>,
    },
    /// A la papelera de Drive, nunca borrado del todo (MC-04).
    Trash {
        id: DriveId,
        plan: Option<DrivePlan>,
    },
    /// Comparte con una sola persona (`type=user`), sin enlaces públicos ni propiedad (MC-04).
    Share {
        id: DriveId,
        email: String,
        role: ShareRole,
        plan: Option<DrivePlan>,
    },
}

/// Los únicos permisos que Dayana da al compartir (MC-04).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShareRole {
    Reader,
    Commenter,
    Writer,
}

/// Lo que la preparación con red de MC-04 leyó del archivo: nombre, tipo, tamaño y dueño. Solo lo
/// construye `Drive::prepare`.
#[derive(Clone, PartialEq, Eq)]
pub struct DrivePlan {
    pub(crate) name: String,
}

impl fmt::Debug for DrivePlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DrivePlan").finish_non_exhaustive()
    }
}

/// Un id de Drive (o `root`), `[A-Za-z0-9_-]{1,128}`: viene del modelo o de Google y va en la URL,
/// en `q` y al usuario, así que solo existe ya validado.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriveId(String);

impl DriveId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<&str> for DriveId {
    type Error = ();

    fn try_from(id: &str) -> Result<DriveId, ()> {
        let ok = (1..=128).contains(&id.len())
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        if ok {
            Ok(DriveId(id.to_owned()))
        } else {
            Err(())
        }
    }
}

impl fmt::Display for DriveId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

// A mano: el registro (`gate::summary`) dice lo mismo con plan o sin él (RF-08.3).
impl fmt::Debug for DriveAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DriveAction::List { query, folder_id } => f
                .debug_struct("List")
                .field("query", query)
                .field("folder_id", folder_id)
                .finish(),
            DriveAction::Upload { path, .. } => f
                .debug_struct("Upload")
                .field("path", path)
                .finish_non_exhaustive(),
            DriveAction::Download { id, path, .. } => f
                .debug_struct("Download")
                .field("id", id)
                .field("path", path)
                .finish_non_exhaustive(),
            // STUB (RED de MC-04): el GREEN añade el nombre nuevo, el correo y el permiso.
            DriveAction::Rename { id, .. } => f
                .debug_struct("Rename")
                .field("id", id)
                .finish_non_exhaustive(),
            DriveAction::Trash { id, .. } => f
                .debug_struct("Trash")
                .field("id", id)
                .finish_non_exhaustive(),
            DriveAction::Share { id, .. } => f
                .debug_struct("Share")
                .field("id", id)
                .finish_non_exhaustive(),
        }
    }
}

/// Lo que la preparación de una subida calculó: ruta real y `(dev, ino, tamaño, mtime, ctime)` del
/// archivo. Solo lo construye `fs::prepare`; al subir, el archivo abierto tiene que seguir siendo
/// este. `ctime` no lo puede fijar el usuario: un cambio en sitio del mismo tamaño también se ve.
#[derive(Clone, PartialEq, Eq)]
pub struct UploadPlan {
    pub(super) real: PathBuf,
    pub(super) dev: u64,
    pub(super) ino: u64,
    pub(super) size: u64,
    pub(super) mtime: (i64, u64),
    pub(super) ctime: (i64, u64),
}

impl UploadPlan {
    /// La ruta real del archivo (tras los enlaces de las carpetas; el final no se sigue).
    pub fn real(&self) -> &Path {
        &self.real
    }

    /// Bytes que tenía al prepararlo, los que se enseñan y los que se suben.
    pub fn size(&self) -> u64 {
        self.size
    }
}

impl fmt::Debug for UploadPlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UploadPlan")
            .field("size", &self.size)
            .finish_non_exhaustive()
    }
}

pub(super) fn drive_action(a: &Args, action: &str) -> Result<DriveAction, ToolError> {
    match action {
        "list" => Ok(DriveAction::List {
            query: query(a)?,
            folder_id: opt_id(a, "folder_id")?,
        }),
        "upload" => Ok(DriveAction::Upload {
            path: a.path("path")?,
            plan: None,
        }),
        "download" => Ok(DriveAction::Download {
            id: id(a, "id")?,
            path: a.path("path")?,
            plan: None,
        }),
        // STUB (RED de MC-04): lee las claves sin validar nada más que el id.
        "rename" => Ok(DriveAction::Rename {
            id: id(a, "id")?,
            name: a.text("name")?,
            plan: None,
        }),
        "trash" => Ok(DriveAction::Trash {
            id: id(a, "id")?,
            plan: None,
        }),
        "share" => Ok(DriveAction::Share {
            id: id(a, "id")?,
            email: a.text("email")?,
            role: match a.text("role")?.as_str() {
                "commenter" => ShareRole::Commenter,
                "writer" => ShareRole::Writer,
                _ => ShareRole::Reader,
            },
            plan: None,
        }),
        _ => Err(a.unknown()),
    }
}

/// `""` cuenta como ausente, como en `reject_unread`: hay modelos que rellenan todo el esquema.
fn query(a: &Args) -> Result<Option<String>, ToolError> {
    let Some(q) = a.opt_text("query")?.filter(|q| !q.is_empty()) else {
        return Ok(None);
    };
    if q.chars().any(is_control_or_bidi) || q.chars().count() > MAX_QUERY_CHARS {
        return Err(a.wrong(
            "query",
            "un texto de 200 caracteres o menos sin caracteres de control ni bidi",
        ));
    }
    Ok(Some(q))
}

fn opt_id(a: &Args, key: &str) -> Result<Option<DriveId>, ToolError> {
    match a.opt_text(key)?.filter(|v| !v.is_empty()) {
        None => Ok(None),
        Some(_) => id(a, key).map(Some),
    }
}

fn id(a: &Args, key: &str) -> Result<DriveId, ToolError> {
    DriveId::try_from(a.text(key)?.as_str()).map_err(|()| {
        a.wrong(
            key,
            "un id de Drive (letras, números, `-` y `_`, hasta 128)",
        )
    })
}

#[cfg(test)]
#[path = "drive_tests.rs"]
mod tests;
