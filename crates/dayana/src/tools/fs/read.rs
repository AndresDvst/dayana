//! Lectura: `read`, `list` y `search` (solo lectura, sin aprobación).

use super::guard::*;
use super::{Ctx, LIST_CAP, MAX_VISITED, NOT_TEXT, READ_CAP, SEARCH_DEPTH, SEARCH_HITS, SUBDIR};
use crate::exec::ToolOutput;
use crate::policy::paths::{Access, Protection, protection};
use crate::tools::{CANCELLED, done};
use dayana_common::db::Outcome;
use rustix::fs::{AtFlags, Dir, FileType, Mode, Stat, openat, statat};
use rustix::io::Errno;
use rustix::path::Arg;
use std::collections::BinaryHeap;
use std::ffi::OsStr;
use std::fs::File;
use std::io::Read;
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

pub(super) fn read(path: &Path, ctx: &Ctx) -> Result<String, ToolOutput> {
    let (fd, st, _) = open_checked(path, Access::Read, &[FileType::RegularFile], ctx)?;
    read_text(fd, &st).map_err(|e| match e {
        TextError::Io(e) => io_fail(path, "no se pudo leer")(e),
        TextError::NotText => done(Outcome::Error, NOT_TEXT),
    })
}

/// Por qué [`read_text`] no dio texto: el adjunto (PN4a) distingue un fallo de E/S de un archivo
/// que no es texto.
#[derive(Debug)]
pub(super) enum TextError {
    Io(std::io::Error),
    /// No es UTF-8 o lleva NUL.
    NotText,
}

/// El texto de un archivo ya abierto y comprobado (`REGULAR_FILE`), hasta [`READ_CAP`]: lo comparten
/// `read` y el adjunto de texto (PN4a). Un byte más que el tope para saber si queda algo aunque el
/// `fstat` diga 0 (procfs) o esté desfasado (un log que crece).
pub(super) fn read_text(fd: OwnedFd, st: &Stat) -> Result<String, TextError> {
    let file = File::from(fd);
    let mut buf = Vec::with_capacity(READ_CAP + 1);
    (&file)
        .take(READ_CAP as u64 + 1)
        .read_to_end(&mut buf)
        .map_err(TextError::Io)?;
    // Con "" el modelo entiende que el archivo no existe.
    if buf.is_empty() {
        return Ok("(archivo vacío)".to_owned());
    }
    let more = buf.len() > READ_CAP;
    buf.truncate(READ_CAP);
    let len = match std::str::from_utf8(&buf) {
        Ok(_) => buf.len(),
        // El tope cortó un carácter y quedan datos: se deja fuera entero.
        Err(e) if more && e.error_len().is_none() => e.valid_up_to(),
        Err(_) => return Err(TextError::NotText),
    };
    buf.truncate(len);
    let mut text = String::from_utf8(buf).map_err(|_| TextError::NotText)?;
    if text.contains('\0') {
        return Err(TextError::NotText);
    }
    if more {
        text.push_str(&tail(st.st_size, len));
    }
    Ok(text)
}

/// La cola de un `read` cortado por el tope, con `kept` bytes mostrados de un archivo que el `fstat`
/// dice que mide `size`.
pub(super) fn tail(size: i64, kept: usize) -> String {
    // Se leyó un byte más allá del tope: un tamaño que no llega ahí está desfasado.
    if size <= READ_CAP as i64 {
        return "\n(quedan más datos sin leer)".to_owned();
    }
    let rest = size.saturating_sub(kept as i64);
    let verb = if rest == 1 { "queda" } else { "quedan" };
    format!("\n({verb} {} sin leer)", bytes(rest))
}

pub(super) fn list(path: &Path, ctx: &Ctx) -> Result<String, ToolOutput> {
    let (fd, _, _) = open_checked(path, Access::Read, &[FileType::Directory], ctx)?;
    let mut dir = Dir::new(fd).map_err(io_fail(path, "no se pudo leer la carpeta"))?;
    // Los primeros por nombre sin guardarlos todos: una carpeta puede tener millones.
    let (mut first, mut total, mut capped) = (BinaryHeap::new(), 0usize, false);
    while let Some(entry) = dir.read() {
        if ctx.cancel.is_cancelled() {
            return Err(done(Outcome::Cancelled, CANCELLED));
        }
        let entry = entry.map_err(io_fail(path, "no se pudo leer la carpeta"))?;
        if matches!(entry.file_name().to_bytes(), b"." | b"..") {
            continue;
        }
        if total == MAX_VISITED {
            capped = true;
            break;
        }
        total += 1;
        first.push(entry.file_name().to_owned());
        if first.len() > LIST_CAP {
            first.pop();
        }
    }
    let first = first.into_sorted_vec();
    let fd = dir
        .fd()
        .map_err(io_fail(path, "no se pudo leer la carpeta"))?;
    let mut lines: Vec<String> = first
        .iter()
        .map(|name| {
            let shown = clean(&String::from_utf8_lossy(name.to_bytes()));
            match statat(fd, name.as_c_str(), AtFlags::SYMLINK_NOFOLLOW) {
                Ok(st) => match FileType::from_raw_mode(st.st_mode) {
                    FileType::RegularFile => format!("{shown}\tarchivo\t{}", bytes(st.st_size)),
                    FileType::Directory => format!("{shown}\tcarpeta"),
                    FileType::Symlink => format!("{shown}\tenlace"),
                    _ => format!("{shown}\totro"),
                },
                Err(e) => {
                    // Borrado entre leer la carpeta y mirarlo: normal. Lo demás no debería pasar.
                    if e == Errno::NOENT {
                        tracing::debug!(?path, "fs.list: una entrada desapareció");
                    } else {
                        tracing::warn!(?path, error = %e, "fs.list: no se pudo mirar una entrada");
                    }
                    format!("{shown}\t(no se pudo mirar)")
                }
            }
        })
        .collect();
    let hidden = total - first.len();
    if capped {
        lines.push(format!(
            "(+{hidden} más como mínimo: se dejó de contar a las {MAX_VISITED} entradas)"
        ));
    } else if hidden > 0 {
        lines.push(format!("(+{hidden} más)"));
    }
    if lines.is_empty() {
        lines.push("la carpeta está vacía".to_owned());
    }
    Ok(lines.join("\n"))
}

pub(super) fn search(path: &Path, query: &str, ctx: &Ctx) -> Result<String, ToolOutput> {
    let (fd, _, root) = open_checked(path, Access::Search, &[FileType::Directory], ctx)?;
    let dir = Dir::new(fd).map_err(io_fail(path, "no se pudo leer la carpeta"))?;
    let mut walk = Walk {
        query: query.to_lowercase(),
        ctx,
        hits: Vec::new(),
        visited: 0,
        deep: false,
        unreadable: 0,
    };
    let notice = match walk.dir(dir, &root, 1) {
        Ok(()) if walk.deep => Some(format!("(no se bajó de {SEARCH_DEPTH} niveles)")),
        Ok(()) => None,
        Err(Stop::Hits) => Some(format!(
            "(hay más de {SEARCH_HITS} resultados; afina la búsqueda)"
        )),
        Err(Stop::Visited) => Some(format!(
            "(se paró tras mirar {MAX_VISITED} entradas; busca en una carpeta más concreta)"
        )),
        Err(Stop::Cancelled) => return Err(done(Outcome::Cancelled, CANCELLED)),
    };
    let mut lines = walk.hits;
    if lines.is_empty() {
        lines.push("no hay resultados".to_owned());
    }
    // Antes del aviso de tope, que va siempre el último.
    let unreadable = match walk.unreadable {
        0 => None,
        1 => Some("1 carpeta no se pudo leer".to_owned()),
        n => Some(format!("{n} carpetas no se pudieron leer")),
    };
    lines.extend(unreadable.map(|t| format!("{t}; el resultado puede estar incompleto")));
    lines.extend(notice);
    Ok(lines.join("\n"))
}

/// Por qué un recorrido de `search` acabó antes de tiempo.
enum Stop {
    Hits,
    Visited,
    Cancelled,
}

struct Walk<'a> {
    query: String,
    ctx: &'a Ctx,
    hits: Vec<String>,
    visited: usize,
    /// Quedó alguna carpeta sin recorrer por el tope de niveles.
    deep: bool,
    /// Carpetas que no se pudieron abrir o leer enteras.
    unreadable: usize,
}

impl Walk<'_> {
    /// Recorre `dir`, que está en `path`; sus entradas son del nivel `depth`.
    fn dir(&mut self, mut dir: Dir, path: &Path, depth: usize) -> Result<(), Stop> {
        while let Some(entry) = dir.read() {
            if self.ctx.cancel.is_cancelled() {
                return Err(Stop::Cancelled);
            }
            let entry = match entry {
                Ok(entry) => entry,
                // Se sigue con lo demás, como `find`, y se avisa al final.
                Err(e) => {
                    tracing::warn!(?path, error = %e, "fs.search: no se pudo leer la carpeta");
                    self.unreadable += 1;
                    return Ok(());
                }
            };
            let name = entry.file_name();
            if matches!(name.to_bytes(), b"." | b"..") {
                continue;
            }
            if self.visited == MAX_VISITED {
                return Err(Stop::Visited);
            }
            self.visited += 1;
            let hit = String::from_utf8_lossy(name.to_bytes())
                .to_lowercase()
                .contains(&self.query);
            // Un tipo desconocido se prueba como carpeta: `openat` con `DIRECTORY` decide.
            let is_dir = matches!(entry.file_type(), FileType::Directory | FileType::Unknown);
            self.deep |= is_dir && depth == SEARCH_DEPTH;
            let enter = is_dir && depth < SEARCH_DEPTH;
            let child = path.join(OsStr::from_bytes(name.to_bytes()));
            // Lo que ni sale ni se recorre no hace falta clasificarlo. `protection` resuelve los
            // enlaces: uno hacia lo protegido tampoco sale.
            if !(hit || enter)
                || protection(&child, Access::Read, &self.ctx.env) != Protection::Free
            {
                continue;
            }
            if hit {
                if self.hits.len() == SEARCH_HITS {
                    return Err(Stop::Hits);
                }
                self.hits.push(clean(&child.to_string_lossy()));
            }
            if enter {
                // Sobre el descriptor del padre y sin seguir enlaces: se entra en lo clasificado.
                let sub = dir
                    .fd()
                    .and_then(|fd| openat(fd, name, SUBDIR, Mode::empty()))
                    .and_then(Dir::new);
                match sub {
                    Ok(sub) => self.dir(sub, &child, depth + 1)?,
                    // No era una carpeta (tipo desconocido, o pasó a ser un enlace) o ya no está:
                    // no queda nada que leer.
                    Err(e @ (Errno::NOTDIR | Errno::NOENT)) => {
                        tracing::debug!(path = ?child, error = %e, "fs.search: no es una carpeta");
                    }
                    Err(e) => {
                        tracing::warn!(path = ?child, error = %e, "fs.search: no se pudo abrir la carpeta");
                        self.unreadable += 1;
                    }
                }
            }
        }
        Ok(())
    }
}
