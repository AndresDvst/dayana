//! Comprobaciones de ruta con `O_PATH` y textos de error compartidos.

use super::{CHANGED, Ctx, REOPEN};
use crate::exec::ToolOutput;
use crate::policy::paths::{Access, Protection, protection};
use crate::tools::done;
use dayana_common::db::Outcome;
use dayana_common::is_control_or_bidi;
use rustix::fs::{CWD, FileType, Mode, OFlags, Stat, fstat, openat};
use rustix::io::Errno;
use std::ffi::OsStr;
use std::fmt::Display;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

/// La carpeta y el nombre final de `path`, que debe ser un nombre normal: ni `..`, ni `/`, ni vacío.
pub(super) fn split(path: &Path) -> Result<(&Path, &OsStr), ToolOutput> {
    match (path.parent(), path.components().next_back()) {
        (Some(parent), Some(Component::Normal(name))) => Ok((parent, name)),
        _ => Err(done(
            Outcome::Error,
            "la ruta debe acabar en un nombre (no en «..» ni en «/»); no se hizo nada",
        )),
    }
}

/// Abre con `Write` la carpeta de `path` y vuelve a clasificar con cada `access` su ruta real: la
/// carpeta real y el nombre final, cuyo enlace no se sigue para operar. Devuelve la carpeta, el
/// nombre y esa ruta real.
pub(super) fn parent_checked<'p>(
    path: &'p Path,
    access: &[Access],
    ctx: &Ctx,
) -> Result<(OwnedFd, &'p OsStr, PathBuf), ToolOutput> {
    let (parent, name) = split(path)?;
    let (dir, _, real) = open_checked(parent, Access::Write, &[FileType::Directory], ctx)?;
    let real = real.join(name);
    for &access in access {
        real_checked(path, &real, access, ctx)?;
    }
    Ok((dir, name, real))
}

/// Abre `path`, que debe ser de un tipo de `want`, y comprueba que lo abierto de verdad puede usarse
/// con `access`: entre autorizar y abrir, la ruta o una carpeta intermedia pudo pasar a ser un
/// enlace. Devuelve el descriptor para leer, su `fstat` y la ruta real.
pub(super) fn open_checked(
    path: &Path,
    access: Access,
    want: &[FileType],
    ctx: &Ctx,
) -> Result<(OwnedFd, Stat, PathBuf), ToolOutput> {
    let handle = openat(CWD, path, OFlags::PATH | OFlags::CLOEXEC, Mode::empty())
        .map_err(|e| open_error(path, e))?;
    checked(path, handle, access, want, ctx)
}

/// Lo de `open_checked` sobre un `handle` `O_PATH` ya abierto.
pub(super) fn checked(
    path: &Path,
    handle: OwnedFd,
    access: Access,
    want: &[FileType],
    ctx: &Ctx,
) -> Result<(OwnedFd, Stat, PathBuf), ToolOutput> {
    let magic = format!("/proc/self/fd/{}", handle.as_raw_fd());
    let real = std::fs::read_link(&magic).map_err(io_fail(path, "no se pudo comprobar la ruta"))?;
    real_checked(path, &real, access, ctx)?;
    // El tipo, después: de lo protegido no se le cuenta ni eso al modelo.
    let st = fstat(&handle).map_err(io_fail(path, "no se pudo leer"))?;
    let kind = FileType::from_raw_mode(st.st_mode);
    if !want.contains(&kind) {
        let text = match (want, kind) {
            ([FileType::RegularFile], FileType::Directory) => "es una carpeta",
            ([FileType::RegularFile], _) => "no es un archivo normal",
            ([FileType::Directory], _) => "no es una carpeta",
            _ => "no es un archivo ni una carpeta",
        };
        return Err(done(Outcome::Error, text));
    }
    let flags = if kind == FileType::Directory {
        REOPEN.union(OFlags::DIRECTORY)
    } else {
        REOPEN
    };
    // Por el descriptor y no por la ruta: se abre el mismo objeto que se acaba de comprobar.
    let fd = openat(CWD, &magic, flags, Mode::empty()).map_err(|e| open_error(path, e))?;
    Ok((fd, st, real))
}

/// `real`, la ruta real de lo que se pidió como `path`, puede usarse con `access`.
pub(super) fn real_checked(
    path: &Path,
    real: &Path,
    access: Access,
    ctx: &Ctx,
) -> Result<(), ToolOutput> {
    if real_allowed(path, real, protection(real, access, &ctx.env), ctx.approved) {
        return Ok(());
    }
    tracing::warn!(?path, ?real, "fs: lo abierto no es lo que se autorizó");
    Err(done(Outcome::NotExecuted, CHANGED))
}

/// Si lo abierto, cuya ruta real es `real` con protección `p`, puede leerse para una acción sobre
/// `requested`.
pub(super) fn real_allowed(requested: &Path, real: &Path, p: Protection, approved: bool) -> bool {
    // Lo borrado tras abrir sale como «… (deleted)»: ya no es una ruta que se pueda clasificar.
    if real.as_os_str().as_bytes().ends_with(b" (deleted)") {
        return false;
    }
    match p {
        Protection::Free => true,
        // La aprobación vale para la ruta que vio el usuario, no para otra a la que lleve un enlace.
        Protection::Confirm => approved && real == requested,
        Protection::Never => false,
    }
}

pub(super) fn open_error(path: &Path, e: Errno) -> ToolOutput {
    match e {
        Errno::NOENT | Errno::NOTDIR => {
            tracing::debug!(?path, error = %e, "fs: no existe");
            done(Outcome::Error, "no existe")
        }
        Errno::ACCESS | Errno::PERM => io_fail(path, "no hay permiso para abrirlo")(e),
        _ => io_fail(path, "no se pudo abrir")(e),
    }
}

/// Un fallo de E/S: el detalle, al registro; al modelo, `text`, sin `errno` ni rutas.
pub(super) fn io_fail<E: Display>(path: &Path, text: &'static str) -> impl FnOnce(E) -> ToolOutput {
    move |e| {
        tracing::warn!(?path, error = %e, "fs: {text}");
        done(Outcome::Error, text)
    }
}

/// Un nombre de archivo para el modelo: el control y el bidi engañan al mostrarse (U+FFFD).
pub(super) fn clean(text: &str) -> String {
    text.chars()
        .map(|c| if is_control_or_bidi(c) { '\u{FFFD}' } else { c })
        .collect()
}

pub(super) fn bytes(n: i64) -> String {
    if n == 1 {
        "1 byte".to_owned()
    } else {
        format!("{n} bytes")
    }
}
