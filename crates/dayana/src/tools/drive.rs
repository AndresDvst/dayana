//! Validación de la herramienta `drive` (MC-03, MC-04 y MC-07, RF-07.17, ADR-50): `list`, `upload`,
//! `download`, `rename`, `move`, `trash` y `share`.
//! Lo que se aprueba y lo que se sube o baja sale de esta `DriveAction`, nunca del texto crudo del
//! modelo.

use std::fmt;
use std::path::{Path, PathBuf};

use dayana_common::{is_control_or_bidi, is_unsafe_char};

use super::claude_code::clean_title;
use super::mail::is_address;
use super::{Args, ToolError};

/// Tope de `query`, en caracteres.
const MAX_QUERY_CHARS: usize = 200;
/// Tope del nombre nuevo de `rename`, en caracteres.
const MAX_NAME_CHARS: usize = 200;

/// Acción de `drive` ya analizada. Sin crear carpetas ni borrar del todo.
#[derive(Clone, PartialEq, Eq)]
pub enum DriveAction {
    /// `query` (≤ 200 caracteres, sin control) y `folder_id` (`[A-Za-z0-9_-]{1,128}`) son opcionales.
    List {
        query: Option<String>,
        folder_id: Option<DriveId>,
    },
    /// `plan` lo rellena solo `fs::prepare` (y su carpeta, `Drive::prepare`); `parse` pone siempre
    /// `None`. `folder`: la carpeta de destino (`folder_id` del modelo, MC-07); sin ella, la raíz.
    Upload {
        path: PathBuf,
        folder: Option<DriveId>,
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
    /// Mueve a otra carpeta (MC-07): `to` es la carpeta destino (`folder_id` del modelo).
    Move {
        id: DriveId,
        to: DriveId,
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

impl ShareRole {
    /// El `role` de la API de Drive.
    pub fn api(self) -> &'static str {
        match self {
            ShareRole::Reader => "reader",
            ShareRole::Commenter => "commenter",
            ShareRole::Writer => "writer",
        }
    }

    /// Cómo se le dice al usuario.
    pub fn word(self) -> &'static str {
        match self {
            ShareRole::Reader => "lector",
            ShareRole::Commenter => "comentarista",
            ShareRole::Writer => "editor",
        }
    }
}

/// Lo que la preparación con red de MC-04 leyó del archivo `id`: nombre, tipo, tamaño y dueño, ya
/// limpios (vienen de Google). Solo lo construye `Drive::prepare`; un plan con otro `id` que el de
/// la acción no vale ni para preguntar ni para ejecutar.
#[derive(Clone, PartialEq, Eq)]
pub struct DrivePlan {
    id: DriveId,
    name: String,
    mime: Option<String>,
    size: Option<u64>,
    owner: Option<String>,
    parents: Vec<DriveId>,
    /// La carpeta destino de `move` (MC-07); `None` en lo demás y con destino `root`.
    dest: Option<DriveFolder>,
}

impl DrivePlan {
    /// Limpia lo que llega de Google: sin saltos, control, bidi ni ancho cero, y acotado.
    pub(crate) fn new(
        id: DriveId,
        name: &str,
        mime: Option<&str>,
        size: Option<u64>,
        owner: Option<&str>,
    ) -> DrivePlan {
        DrivePlan {
            id,
            name: clean_title(name),
            mime: mime.map(clean_title),
            size,
            owner: owner.map(clean_title),
            parents: Vec::new(),
            dest: None,
        }
    }

    /// Las carpetas que Drive dice que contienen el archivo (MC-07, `move`).
    pub(crate) fn with_parents(mut self, parents: Vec<DriveId>) -> DrivePlan {
        self.parents = parents;
        self
    }

    pub fn parents(&self) -> &[DriveId] {
        &self.parents
    }

    /// La carpeta destino de `move`, leída al preparar (MC-07).
    pub(crate) fn with_dest(mut self, dest: Option<DriveFolder>) -> DrivePlan {
        self.dest = dest;
        self
    }

    pub fn dest(&self) -> Option<&DriveFolder> {
        self.dest.as_ref()
    }

    /// El archivo del que se leyó.
    pub fn id(&self) -> &DriveId {
        &self.id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn mime(&self) -> Option<&str> {
        self.mime.as_deref()
    }

    pub fn size(&self) -> Option<u64> {
        self.size
    }

    pub fn owner(&self) -> Option<&str> {
        self.owner.as_deref()
    }

    /// ¿Es un documento de Google que se guarda exportado a PDF (MC-07)? Lista cerrada: carpetas,
    /// formularios, atajos o sitios no se exportan.
    pub fn exports_to_pdf(&self) -> bool {
        matches!(
            self.mime(),
            Some(
                "application/vnd.google-apps.document"
                    | "application/vnd.google-apps.spreadsheet"
                    | "application/vnd.google-apps.presentation"
                    | "application/vnd.google-apps.drawing"
            )
        )
    }

    /// ¿Es otro tipo propio de Google (carpeta, formulario…), que ni se baja ni se exporta?
    pub fn is_google_type(&self) -> bool {
        self.mime()
            .is_some_and(|m| m.starts_with("application/vnd.google-apps."))
    }
}

impl fmt::Debug for DrivePlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DrivePlan").finish_non_exhaustive()
    }
}

/// La carpeta destino de `move` o de `upload` tal como la leyó la preparación (MC-07): su id, su
/// nombre y de quién es, ya limpios (vienen de Google). La aprobación la enseña legible.
#[derive(Clone, PartialEq, Eq)]
pub struct DriveFolder {
    id: DriveId,
    name: String,
    owner: String,
}

impl DriveFolder {
    /// `owner`: «tuya», «de <dueño>» o «de otro».
    pub(crate) fn new(id: DriveId, name: &str, owner: &str) -> DriveFolder {
        DriveFolder {
            id,
            name: clean_title(name),
            owner: clean_title(owner),
        }
    }

    pub fn id(&self) -> &DriveId {
        &self.id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn owner(&self) -> &str {
        &self.owner
    }
}

impl fmt::Debug for DriveFolder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DriveFolder")
            .field("id", &self.id)
            .finish_non_exhaustive()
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

    /// `root`: la raíz de Drive («Mi unidad»).
    pub fn is_root(&self) -> bool {
        self.0 == "root"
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
            DriveAction::Upload { path, folder, .. } => f
                .debug_struct("Upload")
                .field("path", path)
                .field("folder", folder)
                .finish_non_exhaustive(),
            DriveAction::Download { id, path, .. } => f
                .debug_struct("Download")
                .field("id", id)
                .field("path", path)
                .finish_non_exhaustive(),
            // Lo que se pidió (el nombre nuevo, a quién y con qué permiso), nunca el plan.
            DriveAction::Rename { id, name, .. } => f
                .debug_struct("Rename")
                .field("id", id)
                .field("name", name)
                .finish_non_exhaustive(),
            DriveAction::Move { id, to, .. } => f
                .debug_struct("Move")
                .field("id", id)
                .field("to", to)
                .finish_non_exhaustive(),
            DriveAction::Trash { id, .. } => f
                .debug_struct("Trash")
                .field("id", id)
                .finish_non_exhaustive(),
            DriveAction::Share {
                id, email, role, ..
            } => f
                .debug_struct("Share")
                .field("id", id)
                .field("email", email)
                .field("role", role)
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
    /// La carpeta de `folder_id`, leída con red al preparar (MC-07); `None` sin carpeta o con `root`.
    pub(super) dest: Option<DriveFolder>,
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

    pub(crate) fn with_dest(mut self, dest: Option<DriveFolder>) -> UploadPlan {
        self.dest = dest;
        self
    }

    pub fn dest(&self) -> Option<&DriveFolder> {
        self.dest.as_ref()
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
            folder: opt_id(a, "folder_id")?,
            plan: None,
        }),
        "download" => Ok(DriveAction::Download {
            id: id(a, "id")?,
            path: a.path("path")?,
            plan: None,
        }),
        // shortcut: `name` y `email` son `String` validados solo aquí, en `parse`; pasar a un tipo propio si alguien más construye `DriveAction`
        "rename" => Ok(DriveAction::Rename {
            id: file_id(a)?,
            name: new_name(a)?,
            plan: None,
        }),
        "move" => Ok(DriveAction::Move {
            id: file_id(a)?,
            to: id(a, "folder_id")?,
            plan: None,
        }),
        "trash" => Ok(DriveAction::Trash {
            id: file_id(a)?,
            plan: None,
        }),
        "share" => Ok(DriveAction::Share {
            id: file_id(a)?,
            email: email(a)?,
            role: role(a)?,
            plan: None,
        }),
        _ => Err(a.unknown()),
    }
}

/// `""` cuenta como ausente, como en `reject_unread`: hay modelos que rellenan todo el esquema.
/// También la usa `gmail list` (MC-05): la misma regla.
pub(super) fn query(a: &Args) -> Result<Option<String>, ToolError> {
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

/// El nombre nuevo: un solo componente (sin `/`), visible y de 200 caracteres como mucho.
fn new_name(a: &Args) -> Result<String, ToolError> {
    let name = a.text("name")?;
    if name.trim().is_empty()
        || name.chars().count() > MAX_NAME_CHARS
        || name.chars().any(|c| c == '/' || is_unsafe_char(c))
    {
        return Err(a.wrong(
            "name",
            "un nombre de 200 caracteres o menos, sin `/` ni caracteres de control o invisibles",
        ));
    }
    Ok(name)
}

/// Una sola dirección (la misma regla que `gmail`), nunca una lista ni un nombre con `<…>`.
fn email(a: &Args) -> Result<String, ToolError> {
    let email = a.text("email")?;
    if !is_address(&email) {
        return Err(a.wrong("email", "una sola dirección de correo"));
    }
    Ok(email)
}

/// Cerrado y obligatorio: sin `role` no hay un permiso por defecto.
fn role(a: &Args) -> Result<ShareRole, ToolError> {
    match a.text("role")?.as_str() {
        "reader" => Ok(ShareRole::Reader),
        "commenter" => Ok(ShareRole::Commenter),
        "writer" => Ok(ShareRole::Writer),
        _ => Err(a.wrong("role", "`reader`, `commenter` o `writer`")),
    }
}

/// El archivo que se cambia: `root` es la carpeta raíz de Drive, nunca un archivo de Dayana.
fn file_id(a: &Args) -> Result<DriveId, ToolError> {
    let id = id(a, "id")?;
    if id.as_str() == "root" {
        return Err(a.wrong("id", "el id de un archivo (no `root`)"));
    }
    Ok(id)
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
