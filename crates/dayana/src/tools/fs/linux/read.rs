//! Lectura: `read`, `list` y `search` (solo lectura, sin aprobación).

use super::guard::*;
use super::{Ctx, MAX_VISITED, NOT_TEXT, SEARCH_DEPTH, SEARCH_HITS, SUBDIR};
use crate::exec::ToolOutput;
use crate::policy::paths::{Access, Protection, protection};
use crate::tools::fs::text::{Listing, TextError, read_text};
use crate::tools::{CANCELLED, done};
use dayana_common::db::Outcome;
use rustix::fs::{AtFlags, Dir, FileType, Mode, openat, statat};
use rustix::io::Errno;
use rustix::path::Arg;
use std::ffi::OsStr;
use std::fs::File;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

pub(super) fn read(path: &Path, ctx: &Ctx) -> Result<String, ToolOutput> {
    let (fd, st, _) = open_checked(path, Access::Read, &[FileType::RegularFile], ctx)?;
    read_text(File::from(fd), st.st_size).map_err(|e| match e {
        TextError::Io(e) => io_fail(path, "no se pudo leer")(e),
        TextError::NotText => done(Outcome::Error, NOT_TEXT),
    })
}

pub(super) fn list(path: &Path, ctx: &Ctx) -> Result<String, ToolOutput> {
    let (fd, _, _) = open_checked(path, Access::Read, &[FileType::Directory], ctx)?;
    let mut dir = Dir::new(fd).map_err(io_fail(path, "no se pudo leer la carpeta"))?;
    let mut names = Listing::new();
    while let Some(entry) = dir.read() {
        if ctx.cancel.is_cancelled() {
            return Err(done(Outcome::Cancelled, CANCELLED));
        }
        let entry = entry.map_err(io_fail(path, "no se pudo leer la carpeta"))?;
        if matches!(entry.file_name().to_bytes(), b"." | b"..") {
            continue;
        }
        if !names.push(entry.file_name().to_owned()) {
            break;
        }
    }
    let fd = dir
        .fd()
        .map_err(io_fail(path, "no se pudo leer la carpeta"))?;
    Ok(names.render(|name| {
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
    }))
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
