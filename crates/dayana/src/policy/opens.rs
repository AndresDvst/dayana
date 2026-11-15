//! Qué pasa al abrir una ruta con su aplicación (`desktop.open_path`, RF-07.15, CC-11.6).
//!
//! `gio` elige el manejador también por el contenido: un ELF o un `[Desktop Entry]` llamado `foto.dat`
//! se ejecutaría. Por eso es una lista blanca de datos: lo que no está en ella cuenta como ejecutable.
//! Lo usan `classify` y el ejecutor, que lo repite justo antes de abrir.

use super::risk::Reason;
use std::io;
use std::path::Path;

/// Mayor es más grave.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Opens {
    Nothing,
    Runs,
    Installs,
}

impl Opens {
    /// La aprobación que pide: `None` si no ejecuta ni instala nada.
    pub fn reason(self) -> Option<Reason> {
        match self {
            Opens::Nothing => None,
            Opens::Runs => Some(Reason::Execute),
            Opens::Installs => Some(Reason::Install),
        }
    }
}

/// Datos conocidos: con una de estas extensiones gana el glob y no el contenido (SEC A1 de MA-03).
/// Nada que ejecute: ni html ni scripts.
#[rustfmt::skip]
const DATA_EXT: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "bmp", "svg", "tif", "tiff", "heic", "avif", "ico",
    "mp3", "ogg", "oga", "opus", "flac", "wav", "m4a", "aac",
    "mp4", "mkv", "webm", "avi", "mov", "m4v",
    "pdf", "odt", "ods", "odp", "odg", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "rtf", "epub",
    "txt", "md", "csv", "log",
    "zip", "tar", "gz", "tgz", "xz", "bz2", "7z", "rar", "zst",
];
#[rustfmt::skip]
const INSTALLS_EXT: &[&str] = &[
    "deb", "rpm", "snap", "flatpak", "flatpakref", "flatpakrepo", "apk", "xpi", "crx", "oxt", "vsix",
];

/// Una carpeta no ejecuta nada. Un archivo, lo peor entre el nombre pedido y el de su ruta real;
/// con extensión de datos el bit `x` no cuenta (NTFS, FAT y USB lo ponen a todo). Lo que no existe
/// no se abre (el ejecutor lo repite), y cualquier otro error falla cerrado: `Runs`.
// shortcut: la lista blanca es fija; un tipo de datos que no esté pide aprobación de más. Ampliarla si molesta.
pub fn opens_as(path: &Path) -> Opens {
    let real = match std::fs::canonicalize(path) {
        Ok(real) => real,
        Err(e) if absent(&e) => return Opens::Nothing,
        Err(_) => return Opens::Runs,
    };
    match std::fs::metadata(&real) {
        Ok(m) if m.is_dir() => Opens::Nothing,
        Ok(_) => by_name(path).max(by_name(&real)),
        Err(e) if absent(&e) => Opens::Nothing,
        Err(_) => Opens::Runs,
    }
}

fn by_name(path: &Path) -> Opens {
    // Sin extensión, o una que no es UTF-8: no es ninguna de las listas.
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return Opens::Runs;
    };
    let listed = |list: &[&str]| list.iter().any(|x| ext.eq_ignore_ascii_case(x));
    if listed(DATA_EXT) {
        Opens::Nothing
    } else if listed(INSTALLS_EXT) {
        Opens::Installs
    } else {
        Opens::Runs
    }
}

/// `ENOENT` o `ENOTDIR`. Un bucle de enlaces no cuenta: falla cerrado.
fn absent(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}
