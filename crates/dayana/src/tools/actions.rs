//! Los tipos de las acciones ya analizadas y el error de análisis.

use super::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};

/// Error de análisis con un texto fijo, pensado para el modelo: «falta `path` para fs.read».
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct ToolError(pub(super) String);

impl ToolError {
    /// El texto que se le devuelve al modelo.
    pub fn message(&self) -> &str {
        &self.0
    }
}

/// `run_command`; el análisis con `shlex` llega en F2-U06.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandLine {
    pub command: String,
    pub why: String,
}

/// Lo que la preparación de una escritura calculó: sello del original y diff. Campos privados:
/// solo lo construye `fs::prepare`.
#[derive(Clone, PartialEq, Eq)]
pub struct WritePlan {
    /// `None`: el archivo no existía al preparar.
    pub(super) seal: Option<fs::Seal>,
    /// Huella de la ruta y el contenido para los que se preparó: el diff solo vale para esa escritura.
    pub(super) fingerprint: u64,
    pub(super) diff: String,
    pub(super) added: usize,
    pub(super) removed: usize,
    /// El original tiene ACL o xattr, que el archivo nuevo no tendrá.
    pub(super) extra_attrs: bool,
}

impl WritePlan {
    /// Diff unificado con 3 líneas de contexto.
    pub fn diff(&self) -> &str {
        &self.diff
    }

    /// Líneas añadidas (`+N`).
    pub fn added(&self) -> usize {
        self.added
    }

    /// Líneas quitadas (`−M`).
    pub fn removed(&self) -> usize {
        self.removed
    }

    /// Se preparó para escribir `content` en `path`.
    pub fn is_for(&self, path: &Path, content: &str) -> bool {
        self.fingerprint == fingerprint(path, content)
    }

    /// El original no tenía permiso de escritura: aprobarlo lo sustituye igual.
    pub fn read_only(&self) -> bool {
        self.seal.is_some_and(|s| s.read_only())
    }

    /// El original tiene otros enlaces duros, que se quedarán con el contenido viejo.
    pub fn hard_linked(&self) -> bool {
        self.seal.is_some_and(|s| s.hard_linked())
    }

    /// El original tiene ACL o atributos extendidos, que no pasan al archivo nuevo.
    pub fn extra_attrs(&self) -> bool {
        self.extra_attrs
    }
}

/// A mano: el diff lleva el texto del original, que puede ser sensible, y un `{:?}` no debe volcarlo.
impl std::fmt::Debug for WritePlan {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WritePlan")
            .field("added", &self.added)
            .field("removed", &self.removed)
            .field("sealed", &self.seal.is_some())
            .finish_non_exhaustive()
    }
}

/// Huella de un `write`. Nunca sale del proceso: `DefaultHasher` basta.
pub(super) fn fingerprint(path: &Path, content: &str) -> u64 {
    let mut h = DefaultHasher::new();
    (path, content).hash(&mut h);
    h.finish()
}

impl FsAction {
    /// Escritura sin preparar (`plan: None`).
    pub fn write(path: impl Into<PathBuf>, content: impl Into<String>) -> FsAction {
        FsAction::Write {
            path: path.into(),
            content: content.into(),
            plan: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FsAction {
    Search {
        path: PathBuf,
        query: String,
    },
    Read {
        path: PathBuf,
    },
    List {
        path: PathBuf,
    },
    Mkdir {
        path: PathBuf,
    },
    Move {
        path: PathBuf,
        dest: PathBuf,
    },
    Copy {
        path: PathBuf,
        dest: PathBuf,
    },
    /// `plan` lo rellena solo la preparación (`fs::prepare`); `parse` pone siempre `None`.
    Write {
        path: PathBuf,
        content: String,
        plan: Option<WritePlan>,
    },
    Trash {
        path: PathBuf,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesktopAction {
    Wallpaper {
        path: PathBuf,
    },
    /// Abre una carpeta o un archivo con su aplicación (`gio open`, RF-07.15).
    OpenPath {
        path: PathBuf,
    },
    OpenUrl {
        url: String,
    },
    WebSearch {
        query: String,
    },
    /// Abre el primer vídeo de YouTube para `query`, o su búsqueda si no lo saca (RF-07.14).
    Youtube {
        query: String,
    },
    MediaPlay,
    MediaPause,
    MediaNext,
    MediaPrev,
    MediaStatus,
    OpenApp {
        name: String,
    },
    CloseApp {
        name: String,
    },
    ListApps,
    ClipboardRead,
    ClipboardWrite {
        content: String,
    },
    Screenshot,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SystemAction {
    VolumeUp,
    VolumeDown,
    /// Porcentaje; `parse` solo exige que quepa en `u8`, el rango 0..=100 lo valida F2-U15.
    VolumeSet {
        value: u8,
    },
    Mute,
    MicMute,
    MicUnmute,
    WifiList,
    WifiConnect {
        name: String,
    },
    WifiOn,
    WifiOff,
    BtList,
    BtConnect {
        name: String,
    },
    BtDisconnect {
        name: String,
    },
    Lock,
    Suspend,
    Poweroff,
    Reboot,
    Logout,
    ProcessList,
    ProcessKill {
        pid: u32,
    },
    Battery,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClaudeAction {
    New {
        folder: FolderRef,
    },
    Continue {
        folder: FolderRef,
    },
    /// `session_id` ya tiene forma de UUID (`parse` lo exige).
    Resume {
        folder: FolderRef,
        session_id: String,
    },
    ListSessions {
        folder: FolderRef,
    },
}

/// Carpeta de una acción de Claude Code: una ruta absoluta o un nombre que aún no se buscó (F2-U17,
/// D1). `claude_code::resolve` cambia los nombres por rutas antes de clasificar; un nombre sin
/// resolver que llega a `classify` es `Deny`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FolderRef {
    Path(PathBuf),
    /// Un solo componente, sin `/`, control ni bidi, que no es `.` ni `..`.
    Name(String),
}

impl FolderRef {
    /// La ruta, si ya está resuelta.
    pub fn path(&self) -> Option<&Path> {
        match self {
            FolderRef::Path(p) => Some(p),
            FolderRef::Name(_) => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoteAction {
    /// `about_user`: la nota habla del usuario. No cambia el riesgo, porque lo declara el modelo: con
    /// contaminación, toda nota pide aprobación (CC-09.1).
    Add {
        title: String,
        body: String,
        remind_at: Option<String>,
        about_user: bool,
    },
    List,
    Search {
        query: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CalendarAction {
    Today,
    Range { from: String, to: String },
}
