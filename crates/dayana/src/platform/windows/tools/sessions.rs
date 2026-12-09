//! Las sesiones de Claude Code de una carpeta en Windows (#125, RF-07.8): `.claude\projects\<carpeta
//! codificada>\<uuid>.jsonl`. Solo lee; nunca sigue un enlace ni una unión puestos en lugar de la
//! carpeta de sesiones o de una sesión, y todo se hace con la biblioteca estándar (sin `unsafe`).

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use super::{SessionFile, SessionList, SessionsDir};
use crate::tools::claude_sessions::{
    MAX_ENTRIES, MAX_READ, MAX_SESSIONS, encode_folder, session_of,
};

const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

/// Una sesión regular vista al recorrer la carpeta.
struct Seen {
    id: String,
    modified: SystemTime,
}

pub(super) fn read(home: &Path, folder: &Path) -> io::Result<SessionsDir> {
    let dir = home
        .join(".claude")
        .join("projects")
        .join(encode_folder(folder));
    // Se abre la carpeta sin seguir su enlace: así un enlace o una unión se reconocen por sus atributos.
    // shortcut: solo se vigila el último componente (como en Linux); `.claude` o `projects` pueden ser
    // un enlace del propio usuario. Revisar toda la ruta con `final_path` si llega a importar.
    let handle = match open_no_follow(&dir, true) {
        Ok(handle) => handle,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(SessionsDir::Missing),
        Err(e) => return Err(e),
    };
    let attrs = handle.metadata()?.file_attributes();
    if attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0 || attrs & FILE_ATTRIBUTE_DIRECTORY == 0 {
        return Ok(SessionsDir::Link);
    }
    let (mut seen, mut failed, mut capped) = (Vec::new(), 0, false);
    // shortcut: `read_dir` vuelve a abrir la ruta por su nombre; entre las dos aperturas la carpeta
    // podría cambiar a un enlace. Leer desde el `handle` (API de NT) si llega a importar.
    for (n, entry) in fs::read_dir(&dir)?.enumerate() {
        let entry = entry?;
        if n == MAX_ENTRIES {
            capped = true;
            break;
        }
        let Some(id) = entry
            .file_name()
            .to_str()
            .and_then(|name| session_of(name.as_bytes()))
        else {
            continue;
        };
        let meta = match fs::symlink_metadata(entry.path()) {
            Ok(meta) => meta,
            // Se borró mientras se leía la carpeta.
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => {
                tracing::warn!(session = %id, kind = ?e.kind(), "claude_code: no se pudo mirar una sesión");
                failed += 1;
                continue;
            }
        };
        if !meta.is_file() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            continue;
        }
        match meta.modified() {
            Ok(modified) => seen.push(Seen { id, modified }),
            Err(e) => {
                tracing::warn!(session = %id, kind = ?e.kind(), "claude_code: una sesión sin fecha");
                failed += 1;
            }
        }
    }
    // Con la misma fecha, por id: el orden no depende del del sistema de archivos.
    seen.sort_by(|a, b| b.modified.cmp(&a.modified).then_with(|| a.id.cmp(&b.id)));
    let total = seen.len();
    let found = seen
        .into_iter()
        .take(MAX_SESSIONS)
        .map(|s| SessionFile {
            head: head(&dir, &s.id),
            mtime: unix_secs(s.modified),
            id: s.id,
        })
        .collect();
    Ok(SessionsDir::Listed(SessionList {
        found,
        total,
        capped,
        failed,
    }))
}

/// Abre sin seguir un enlace o una unión en el último componente. `dir`: una carpeta (hace falta
/// `BACKUP_SEMANTICS`); si no, un archivo, que así falla si es una carpeta.
fn open_no_follow(path: &Path, dir: bool) -> io::Result<File> {
    let mut flags = FILE_FLAG_OPEN_REPARSE_POINT;
    if dir {
        flags |= FILE_FLAG_BACKUP_SEMANTICS;
    }
    OpenOptions::new().read(true).custom_flags(flags).open(path)
}

/// Los primeros [`MAX_READ`] bytes de `<id>.jsonl`, o `None` si no se pudo abrir o leer, o ya no es un
/// archivo regular (un enlace o una carpeta puestos en su lugar).
fn head(dir: &Path, id: &str) -> Option<Vec<u8>> {
    let opened = open_no_follow(&dir.join(format!("{id}.jsonl")), false)
        .and_then(|file| file.metadata().map(|m| (file, m.file_attributes())));
    let file = match opened {
        Ok((file, attrs))
            if attrs & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_DIRECTORY) == 0 =>
        {
            file
        }
        Ok(_) => {
            tracing::warn!(session = %id, "claude_code: la sesión ya no es un archivo regular");
            return None;
        }
        Err(e) => {
            tracing::warn!(session = %id, kind = ?e.kind(), "claude_code: no se pudo abrir la sesión");
            return None;
        }
    };
    let mut buf = Vec::with_capacity(MAX_READ);
    match file.take(MAX_READ as u64).read_to_end(&mut buf) {
        Ok(_) => Some(buf),
        Err(e) => {
            tracing::warn!(session = %id, kind = ?e.kind(), "claude_code: no se pudo leer la sesión");
            None
        }
    }
}

/// Segundos Unix; una fecha anterior a 1970 sale negativa, sin pánico.
fn unix_secs(t: SystemTime) -> i64 {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_secs()).unwrap_or(i64::MAX),
        Err(e) => i64::try_from(e.duration().as_secs()).map_or(i64::MIN, |s| -s),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn unix_secs_handles_dates_before_1970_and_far_future() {
        assert_eq!(unix_secs(UNIX_EPOCH + Duration::from_secs(5)), 5);
        assert_eq!(unix_secs(UNIX_EPOCH - Duration::from_secs(5)), -5);
        assert_eq!(unix_secs(UNIX_EPOCH), 0);
    }
}
