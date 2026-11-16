//! Comprobación y preparación de `write` (sello, plan y diff, F2-U10) y de la subida de `drive`
//! (archivo normal, tamaño y `(dev, ino)`, MC-03) antes de pedir aprobación.

use super::guard::*;
use super::{Ctx, MAX_UPLOAD, NOT_TEXT, REOPEN, Seal, WRITE_CAP};
use crate::exec::ToolOutput;
use crate::policy::paths::{Access, Protection, protection};
use crate::policy::risk::PolicyEnv;
use crate::tools::{Action, DriveAction, FsAction, UploadPlan, WritePlan, fingerprint};
use dayana_common::db::Outcome;
use rustix::fs::{
    AtFlags, CWD, FileType, Mode, OFlags, StatxFlags, flistxattr_query, openat, statx,
};
use rustix::io::Errno;
use rustix::process::getuid;
use similar::{ChangeTag, TextDiff};
use std::ffi::OsStr;
use std::fs::File;
use std::io::Read;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd};
use std::path::Path;
use tokio_util::sync::CancellationToken;

/// Por qué no se pudo preparar una acción; `gate` lo lleva a la fila de `actions`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PrepareError {
    /// Ruta prohibida, o la real no es la pedida: fila de denegación.
    #[error("no permitido: {0}")]
    Forbidden(&'static str),
    /// Así no se escribe (un enlace, un binario, sin cambios…): `no_ejecutada`.
    #[error("{0}")]
    Refused(String),
    /// Falló el disco al abrir, leer o comprobar: `error`.
    #[error("{0}")]
    Failed(String),
}

/// Prepara una acción antes de pedir aprobación: en `Write`, lee el original y calcula el diff
/// (F2-U10); en la subida de `drive`, sella el archivo (MC-03). Las demás pasan tal cual. Todo
/// rechazo llega antes de preguntar, con texto fijo.
pub fn prepare(action: Action, env: &PolicyEnv) -> Result<Action, PrepareError> {
    match action {
        Action::Fs(FsAction::Write { path, content, .. }) => {
            let plan = plan_write(&path, &content, env)?;
            Ok(Action::Fs(FsAction::Write {
                path,
                content,
                plan: Some(plan),
            }))
        }
        Action::Drive(DriveAction::Upload { path, folder, .. }) => {
            let plan = plan_upload(&path, env)?;
            Ok(Action::Drive(DriveAction::Upload {
                path,
                folder,
                plan: Some(plan),
            }))
        }
        other => Ok(other),
    }
}

/// Sello de la subida: un archivo normal (sin seguir el enlace final) de 25 MiB como mucho. Lo
/// protegido se prepara para que el usuario lo vea y decida; lo prohibido, nunca.
fn plan_upload(path: &Path, env: &PolicyEnv) -> Result<UploadPlan, PrepareError> {
    let protected = match protection(path, Access::Read, env) {
        Protection::Never => return Err(PrepareError::Forbidden("ruta prohibida al preparar")),
        Protection::Confirm => true,
        Protection::Free => false,
    };
    // Lo mismo que se volverá a mirar al subir, con lo protegido ya aprobado (solo si es la pedida).
    let ctx = Ctx {
        env: env.clone(),
        approved: true,
        cancel: CancellationToken::new(),
    };
    let checked = upload_checked(path, &ctx).map_err(|out| match out.outcome {
        Outcome::NotExecuted => {
            PrepareError::Forbidden("la ruta real es protegida y no es la pedida")
        }
        _ => PrepareError::Failed(out.content),
    });
    let (_, st, real) = checked.map_err(|e| hidden(e, path, protected))?;
    // Un tamaño negativo no existe; si llegara, pasa del tope y se rechaza (falla cerrado).
    let size = u64::try_from(st.st_size).unwrap_or(u64::MAX);
    if size > MAX_UPLOAD {
        let e = PrepareError::Refused("el archivo pasa de 25 MiB; no se subió nada".to_owned());
        return Err(hidden(e, path, protected));
    }
    Ok(UploadPlan {
        real,
        dev: st.st_dev,
        ino: st.st_ino,
        size,
        mtime: (st.st_mtime, st.st_mtime_nsec),
        ctime: (st.st_ctime, st.st_ctime_nsec),
        dest: None,
    })
}

fn plan_write(path: &Path, content: &str, env: &PolicyEnv) -> Result<WritePlan, PrepareError> {
    // Además del `classify` de `gate`: lo prohibido no se lee ni para el diff. Su motivo es otro, para
    // que la fila diga qué capa lo paró.
    let protected = match protection(path, Access::Write, env) {
        Protection::Never => return Err(PrepareError::Forbidden("ruta prohibida al preparar")),
        Protection::Confirm => true,
        Protection::Free => false,
    };
    if content.len() > WRITE_CAP {
        return Err(refused("el contenido nuevo pasa de 256 KiB"));
    }
    if content.contains('\0') {
        return Err(refused("el contenido nuevo lleva bytes nulos"));
    }
    let (seal, old, extra_attrs) =
        current(path, content, env).map_err(|e| hidden(e, path, protected))?;
    let diff = TextDiff::from_lines(old.as_str(), content);
    let (mut added, mut removed) = (0, 0);
    for change in diff.iter_all_changes() {
        match change.tag() {
            ChangeTag::Insert => added += 1,
            ChangeTag::Delete => removed += 1,
            ChangeTag::Equal => {}
        }
    }
    Ok(WritePlan {
        seal,
        fingerprint: fingerprint(path, content),
        diff: diff.unified_diff().context_radius(3).to_string(),
        added,
        removed,
        extra_attrs,
    })
}

/// El sello y el texto del original de `path` (`None` y vacío si no existe), que `content` cambia,
/// y si tiene ACL o xattr.
fn current(
    path: &Path,
    content: &str,
    env: &PolicyEnv,
) -> Result<(Option<Seal>, String, bool), PrepareError> {
    // El diff solo va a la ventana del usuario, nunca al modelo: lo `Confirm` se lee para mostrarlo
    // si su ruta real es la pedida, como al ejecutar lo aprobado.
    let ctx = Ctx {
        env: env.clone(),
        approved: true,
        cancel: CancellationToken::new(),
    };
    let (dir, name, _) =
        parent_checked(path, &[Access::Write, Access::Read], &ctx).map_err(|out| {
            match out.outcome {
                // Solo `real_checked` da `NotExecuted`: la ruta real es prohibida o no es la pedida.
                Outcome::NotExecuted => {
                    PrepareError::Forbidden("la ruta real es protegida y no es la pedida")
                }
                _ => PrepareError::Failed(out.content),
            }
        })?;
    match original(dir.as_fd(), name, path)? {
        None => Ok((None, String::new(), false)),
        Some((_, old, _)) if old == content => Err(refused("no hay cambios")),
        Some((seal, old, extra)) => Ok((Some(seal), old, extra)),
    }
}

/// De lo protegido, el modelo no sabe si es un enlace, cuánto mide ni si ya tiene ese contenido: un
/// solo texto, y el detalle al registro.
fn hidden(e: PrepareError, path: &Path, protected: bool) -> PrepareError {
    let hide = |why: String| {
        tracing::info!(?path, %why, "fs: no se pudo preparar una ruta protegida");
        "no se pudo preparar el cambio".to_owned()
    };
    match e {
        PrepareError::Refused(why) if protected => PrepareError::Refused(hide(why)),
        PrepareError::Failed(why) if protected => PrepareError::Failed(hide(why)),
        e => e,
    }
}

fn refused(why: &str) -> PrepareError {
    PrepareError::Refused(format!("{why}; no se escribió"))
}

/// El texto de un fallo de E/S ya registrado por `open_error` o `io_fail`.
fn failed(out: ToolOutput) -> PrepareError {
    PrepareError::Failed(out.content)
}

/// El original `name` de `dir`, sin seguir un enlace final: su sello, su texto y si tiene ACL o
/// xattr. `None` si no existe.
fn original(
    dir: BorrowedFd<'_>,
    name: &OsStr,
    path: &Path,
) -> Result<Option<(Seal, String, bool)>, PrepareError> {
    let handle = match openat(
        dir,
        name,
        OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    ) {
        Ok(handle) => handle,
        Err(Errno::NOENT) => return Ok(None),
        Err(e) => return Err(failed(open_error(path, e))),
    };
    let st = statx(&handle, "", AtFlags::EMPTY_PATH, StatxFlags::BASIC_STATS)
        .map_err(|e| failed(io_fail(path, "no se pudo leer")(e)))?;
    match FileType::from_raw_mode(st.stx_mode.into()) {
        FileType::RegularFile => {}
        // Lo aprobado sería el enlace, y lo escrito, otro sitio.
        FileType::Symlink => return Err(refused("es un enlace; usa la ruta real")),
        FileType::Directory => return Err(refused("es una carpeta")),
        _ => return Err(refused("no es un archivo normal")),
    }
    // Al sustituirlo pasaría a ser del usuario del demonio.
    if st.stx_uid != getuid().as_raw() {
        return Err(refused("es de otro usuario"));
    }
    if st.stx_size > WRITE_CAP as u64 {
        return Err(refused("el archivo pasa de 256 KiB"));
    }
    // Por el descriptor y no por la ruta, como en `checked`: se lee lo que se acaba de mirar.
    let magic = format!("/proc/self/fd/{}", handle.as_raw_fd());
    let file = File::from(
        openat(CWD, &magic, REOPEN, Mode::empty()).map_err(|e| failed(open_error(path, e)))?,
    );
    // Las ACL también son xattr (`system.posix_acl_*`). Ante la duda, se avisa.
    let extra_attrs = match flistxattr_query(&file) {
        Ok(n) => n > 0,
        // shortcut: `NOTSUP` en NFS, CIFS o FUSE puede esconder ACL reales; avisar también si el sistema de archivos es de red
        Err(Errno::NOTSUP) => {
            tracing::debug!(
                ?path,
                "fs.write: el sistema de archivos no da xattr; no se avisa"
            );
            false
        }
        Err(e) => {
            tracing::warn!(?path, error = %e, "fs.write: no se pudieron mirar los xattr; se avisa");
            true
        }
    };
    let mut buf = Vec::new();
    // Un byte más que el tope: un archivo que crece tras el `statx` también se rechaza.
    (&file)
        .take(WRITE_CAP as u64 + 1)
        .read_to_end(&mut buf)
        .map_err(|e| failed(io_fail(path, "no se pudo leer")(e)))?;
    if buf.len() > WRITE_CAP {
        return Err(refused("el archivo pasa de 256 KiB"));
    }
    let not_text = || PrepareError::Refused(NOT_TEXT.to_owned());
    let text = String::from_utf8(buf).map_err(|_| not_text())?;
    if text.contains('\0') {
        return Err(not_text());
    }
    Ok(Some((Seal::of(&st), text, extra_attrs)))
}
