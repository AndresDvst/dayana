//! Comprobaciones de ruta con `O_PATH`, la lectura de una subida de `drive` y textos de error
//! compartidos.

use super::{CHANGED, Ctx, REOPEN, off_thread};
use crate::exec::ToolOutput;
use crate::policy::Authorized;
use crate::policy::paths::{Access, Protection, protection};
use crate::tools::{Action, DriveAction, done};
use dayana_common::db::Outcome;
use dayana_common::is_control_or_bidi;
use rustix::fs::{CWD, FileType, Mode, OFlags, Stat, fstat, openat};
use rustix::io::Errno;
use std::ffi::OsStr;
use std::fmt::Display;
use std::fs::File;
use std::io::Read;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use tokio_util::sync::CancellationToken;

/// Lo que se responde si el archivo de una subida ya no es el que se aprobó.
const STALE_UPLOAD: &str = "el archivo cambió desde que lo aprobaste; no se subió nada";

/// El archivo de una subida: normal, sin seguir el enlace final (lo aprobado sería el enlace y lo
/// subido, otro archivo), y con su ruta real clasificada con `Read`.
pub(super) fn upload_checked(
    path: &Path,
    ctx: &Ctx,
) -> Result<(OwnedFd, Stat, PathBuf), ToolOutput> {
    let handle = openat(
        CWD,
        path,
        OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|e| open_error(path, e))?;
    checked(path, handle, Access::Read, &[FileType::RegularFile], ctx)
}

/// Los bytes de la subida aprobada en `a`, leídos del descriptor que se acaba de comprobar. Si el
/// archivo no es el del plan (otro `(dev, ino)`, tamaño, `mtime`, `ctime` u otra ruta real), no se
/// lee nada.
// shortcut: los 25 MiB van enteros a memoria (reqwest sin la feature `stream`); leer por trozos si sube el tope
pub(crate) async fn read_upload(
    a: &Authorized,
    cancel: &CancellationToken,
) -> Result<Vec<u8>, ToolOutput> {
    let Action::Drive(DriveAction::Upload {
        path,
        plan: Some(plan),
        ..
    }) = a.action()
    else {
        // Sin plan no se sabría qué vio el usuario al aprobarla.
        return Err(done(Outcome::Error, "no preparado; no se subió nada"));
    };
    let (path, plan, ctx) = (path.clone(), plan.clone(), Ctx::new(a, cancel));
    let job = move || {
        let (fd, st, real) = upload_checked(&path, &ctx)?;
        // Un tamaño negativo (que no existe) da `None` y no casa con el plan: falla cerrado.
        let now = (
            st.st_dev,
            st.st_ino,
            u64::try_from(st.st_size).ok(),
            (st.st_mtime, st.st_mtime_nsec),
            (st.st_ctime, st.st_ctime_nsec),
        );
        let sealed = (plan.dev, plan.ino, Some(plan.size), plan.mtime, plan.ctime);
        if now != sealed || real != plan.real {
            tracing::warn!(
                ?path,
                "drive: el archivo de la subida cambió tras aprobarla"
            );
            return Err(done(Outcome::Error, STALE_UPLOAD));
        }
        // El tamaño ya casa con el plan (≤ 25 MiB): una sola reserva, sin copias al crecer. Es solo
        // una reserva: si no cupiera en `usize`, 0 y `read_to_end` crece como siempre.
        let mut data = Vec::with_capacity(usize::try_from(plan.size + 1).unwrap_or(0));
        // Un byte más que lo aprobado: si creció tras el `fstat`, tampoco se sube.
        (&File::from(fd))
            .take(plan.size + 1)
            .read_to_end(&mut data)
            .map_err(io_fail(&path, "no se pudo leer; no se subió nada"))?;
        if data.len() as u64 != plan.size {
            return Err(done(Outcome::Error, STALE_UPLOAD));
        }
        Ok(data)
    };
    off_thread(job, cancel, false).await?
}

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
