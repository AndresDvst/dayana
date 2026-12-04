//! Escritura: `mkdir`, `move`, `copy` y `write` (U09, U10).

use super::guard::*;
use super::{
    CHUNK, COPY_DEPTH, Ctx, EXISTS, MAX_VISITED, MIN_FREE_MIB, REOPEN, STALE, SUBDIR, Seal,
    TEMP_SEQ, free_space, room,
};
use crate::exec::ToolOutput;
use crate::policy::Authorized;
use crate::policy::paths::{Access, Protection, protection};
use crate::tools::{WritePlan, done};
use dayana_common::db::Outcome;
use rustix::fs::{
    AtFlags, CWD, Dir, FileType, Gid, Mode, OFlags, RawMode, RenameFlags, StatxFlags, fchmod,
    fchown, fstat, fstatvfs, fsync, mkdirat, openat, renameat_with, statat, statx, unlinkat,
};
use rustix::io::Errno;
use rustix::path::Arg;
use std::ffi::{OsStr, OsString};
use std::fmt::Display;
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use tokio_util::sync::CancellationToken;

/// `mkdir -p` (U09): sube hasta la primera carpeta que exista y baja creando lo que falta.
pub(super) fn mkdir_all(path: &Path, ctx: &Ctx) -> Result<String, ToolOutput> {
    let (mut base, mut missing) = (path, Vec::new());
    // Como `open_checked`, siguiendo los enlaces: `checked` clasifica la ruta real.
    let handle = loop {
        match openat(CWD, base, OFlags::PATH | OFlags::CLOEXEC, Mode::empty()) {
            Ok(handle) => break handle,
            // NOTDIR: un archivo a mitad de la ruta; al subir se llega a él y no es una carpeta.
            Err(Errno::NOENT | Errno::NOTDIR) => {
                let (parent, name) = split(base)?;
                missing.push(name);
                base = parent;
            }
            Err(e) => return Err(open_error(base, e)),
        }
    };
    let (dir, _, real) = checked(base, handle, Access::Write, &[FileType::Directory], ctx)?;
    if missing.is_empty() {
        return Ok("la carpeta ya existía; no se cambió nada".to_owned());
    }
    let real = missing.iter().rev().fold(real, |p, name| p.join(name));
    real_checked(path, &real, Access::Write, ctx)?;
    descend(dir, missing.into_iter().rev(), path)?;
    Ok("carpeta creada".to_owned())
}

/// Crea cada carpeta de `names` dentro de la anterior, desde `dir`, sin seguir enlaces: lo que
/// aparezca al bajar no es lo que se comprobó.
pub(super) fn descend<'n>(
    mut dir: OwnedFd,
    names: impl Iterator<Item = &'n OsStr>,
    path: &Path,
) -> Result<(), ToolOutput> {
    for name in names {
        match mkdirat(&dir, name, Mode::from_raw_mode(0o755)) {
            // Otro la creó a la vez: vale si es una carpeta de verdad, y eso lo mira `SUBDIR`.
            Ok(()) | Err(Errno::EXIST) => {}
            Err(e) => return Err(io_fail(path, "no se pudo crear la carpeta")(e)),
        }
        dir = openat(&dir, name, SUBDIR, Mode::empty()).map_err(io_fail(
            path,
            "una parte de la ruta no es una carpeta o es un enlace",
        ))?;
    }
    Ok(())
}

/// `rename` atómico y sin sobrescribir (U09). Se mueve el nombre: un enlace final se mueve él.
pub(super) fn move_path(path: &Path, dest: &Path, ctx: &Ctx) -> Result<String, ToolOutput> {
    // Como en `classify`: lo que cuelga del origen se lleva (Search) y el origen deja su sitio (Write).
    let (from, from_name, _) = parent_checked(path, &[Access::Search, Access::Write], ctx)?;
    let (to, to_name, _) = parent_checked(dest, &[Access::Write], ctx)?;
    renameat_with(&from, from_name, &to, to_name, RenameFlags::NOREPLACE)
        .map_err(|e| io_fail(path, move_text(e))(e))?;
    Ok("movido".to_owned())
}

/// Texto fijo de un fallo de `rename`, sin `errno`.
pub(super) fn move_text(e: Errno) -> &'static str {
    match e {
        Errno::EXIST => EXISTS,
        // shortcut: no se mueve a otro disco (D-2); copiar y tirar el original si se pide a menudo
        Errno::XDEV => "no se puede mover a otro disco",
        Errno::INVAL => "no se pudo mover: ¿dentro de sí misma, o el disco no lo admite?",
        Errno::NOENT | Errno::NOTDIR => "no existe",
        Errno::ACCESS | Errno::PERM => "no hay permiso para moverlo",
        _ => "no se pudo mover",
    }
}

/// Copia un archivo, o una carpeta entera sin seguir sus enlaces, a un destino que no exista (U09).
pub(super) fn copy_path(path: &Path, dest: &Path, ctx: &Ctx) -> Result<String, ToolOutput> {
    // Como `read`: sigue el enlace final del origen.
    let want = [FileType::RegularFile, FileType::Directory];
    let (src, st, real_src) = open_checked(path, Access::Search, &want, ctx)?;
    let (to, name, real_dest) = parent_checked(dest, &[Access::Write], ctx)?;
    if FileType::from_raw_mode(st.st_mode) == FileType::RegularFile {
        copy_file(src, st.st_mode, to.as_fd(), name, dest, &ctx.cancel)?;
        return Ok("copiado".to_owned());
    }
    if real_dest.starts_with(&real_src) {
        return Err(done(
            Outcome::Error,
            "no se puede copiar una carpeta dentro de sí misma; no se copió nada",
        ));
    }
    let dir = Dir::new(src).map_err(io_fail(path, "no se pudo leer la carpeta"))?;
    let root =
        make_dir(to.as_fd(), name, st.st_mode, dest).map_err(|text| done(Outcome::Error, text))?;
    let mut copier = Copier {
        ctx,
        copied: 0,
        visited: 0,
        links: 0,
        protected: 0,
        vanished: 0,
    };
    copier.dir(dir, &real_src, root.as_fd(), 1)?;
    Ok(copier.summary())
}

pub(super) struct Copier<'a> {
    pub(super) ctx: &'a Ctx,
    /// Archivos y carpetas creados en el destino.
    pub(super) copied: usize,
    pub(super) visited: usize,
    /// Enlaces y archivos especiales saltados.
    pub(super) links: usize,
    /// Entradas protegidas saltadas (un `.env` o un `secrets.toml` dentro).
    pub(super) protected: usize,
    /// Entradas que se borraron mientras se copiaba.
    pub(super) vanished: usize,
}

impl Copier<'_> {
    /// Copia lo que hay en `src`, que está en `path`, a `dst`; sus entradas son del nivel `depth`.
    fn dir(
        &mut self,
        mut src: Dir,
        path: &Path,
        dst: BorrowedFd<'_>,
        depth: usize,
    ) -> Result<(), ToolOutput> {
        while let Some(entry) = src.read() {
            if self.ctx.cancel.is_cancelled() {
                return Err(self.cancelled());
            }
            let entry = entry.map_err(self.fail(path, "no se pudo leer una carpeta del origen"))?;
            let name = entry.file_name();
            if matches!(name.to_bytes(), b"." | b"..") {
                continue;
            }
            if self.visited == MAX_VISITED {
                return Err(self.halt(&format!("se paró en el tope de {MAX_VISITED} entradas")));
            }
            self.visited += 1;
            let child = path.join(OsStr::from_bytes(name.to_bytes()));
            let fd = src
                .fd()
                .map_err(self.fail(path, "no se pudo leer una carpeta del origen"))?;
            let st = match statat(fd, name, AtFlags::SYMLINK_NOFOLLOW) {
                Ok(st) => st,
                Err(Errno::NOENT) => {
                    self.vanished += 1;
                    continue;
                }
                Err(e) => return Err(self.fail(&child, "no se pudo mirar una entrada")(e)),
            };
            let kind = FileType::from_raw_mode(st.st_mode);
            if !matches!(kind, FileType::RegularFile | FileType::Directory) {
                self.links += 1;
                continue;
            }
            // Como `search`: lo que no se leería sin preguntar tampoco se copia.
            if protection(&child, Access::Read, &self.ctx.env) != Protection::Free {
                self.protected += 1;
                continue;
            }
            // shortcut: sin prueba de la carrera en que una entrada pasa a ser un enlace entre `statat` y `openat` (hacen falta hilos); `NOFOLLOW` la cierra igual, probarla si cambia cómo se abre
            if kind == FileType::Directory {
                if depth == COPY_DEPTH {
                    return Err(self.halt(&format!("no se baja de {COPY_DEPTH} niveles")));
                }
                let sub = match openat(fd, name, SUBDIR, Mode::empty()).and_then(Dir::new) {
                    Ok(sub) => sub,
                    Err(Errno::NOENT) => {
                        self.vanished += 1;
                        continue;
                    }
                    Err(e) => {
                        return Err(
                            self.fail(&child, "no se pudo abrir una carpeta del origen")(e),
                        );
                    }
                };
                let made =
                    make_dir(dst, name, st.st_mode, &child).map_err(|text| self.halt(text))?;
                self.copied += 1;
                self.dir(sub, &child, made.as_fd(), depth + 1)?;
            } else {
                let file = match openat(fd, name, REOPEN.union(OFlags::NOFOLLOW), Mode::empty()) {
                    Ok(file) => file,
                    Err(Errno::NOENT) => {
                        self.vanished += 1;
                        continue;
                    }
                    Err(e) => {
                        return Err(self.fail(&child, "no se pudo abrir un archivo del origen")(
                            e,
                        ));
                    }
                };
                let st = fstat(&file).map_err(self.fail(&child, "no se pudo leer un archivo"))?;
                // Cambió entre mirarlo y abrirlo.
                if FileType::from_raw_mode(st.st_mode) != FileType::RegularFile {
                    self.links += 1;
                    continue;
                }
                copy_file(file, st.st_mode, dst, name, &child, &self.ctx.cancel).map_err(
                    |out| {
                        if out.outcome == Outcome::Cancelled {
                            self.cancelled()
                        } else {
                            self.halt(&out.content)
                        }
                    },
                )?;
                self.copied += 1;
            }
        }
        Ok(())
    }

    /// El texto de la copia terminada; «en parte» si se saltó algo.
    pub(super) fn summary(&self) -> String {
        let partly = if self.links + self.protected + self.vanished > 0 {
            " en parte"
        } else {
            ""
        };
        format!(
            "carpeta copiada{partly}: {}{}",
            entries(self.copied),
            self.skipped()
        )
    }

    /// La copia se para: lo copiado se queda y se dice cuánto es.
    // shortcut: no se limpia la carpeta copiada a medias (un archivo suelto sí, en `copy_file`); borrarla (a la papelera) si `copy` de carpetas se usa a diario
    fn halt(&self, why: &str) -> ToolOutput {
        done(
            Outcome::Error,
            format!(
                "copia incompleta: {}; {why}{}",
                copied(self.copied),
                self.skipped()
            ),
        )
    }

    /// Se canceló a mitad: lo copiado se queda, como en [`Copier::halt`].
    fn cancelled(&self) -> ToolOutput {
        done(
            Outcome::Cancelled,
            format!(
                "copia cancelada: {}; el destino quedó a medias{}",
                copied(self.copied),
                self.skipped()
            ),
        )
    }

    fn fail<E: Display>(&self, path: &Path, text: &'static str) -> impl FnOnce(E) -> ToolOutput {
        move |e| {
            tracing::warn!(?path, error = %e, "fs.copy: {text}");
            self.halt(text)
        }
    }

    fn skipped(&self) -> String {
        let mut text = String::new();
        if self.links > 0 {
            text.push_str(&format!(
                "\nno se copiaron (enlaces o archivos especiales): {}",
                self.links
            ));
        }
        if self.protected > 0 {
            text.push_str(&format!(
                "\nno se copiaron (protegidos): {}",
                self.protected
            ));
        }
        if self.vanished > 0 {
            text.push_str(&format!(
                "\nno se copiaron (desaparecieron mientras se copiaba): {}",
                self.vanished
            ));
        }
        text
    }
}

/// Escritura atómica (U10): un temporal de la misma carpeta, con el modo del original o 0644, ocupa
/// el sitio del original con `rename` solo si este sigue como se preparó (R-19).
// shortcut: no se copian ACL ni xattr (se avisa en la ventana); copiarlos con fsetxattr si alguien edita así archivos con ACL
// shortcut: si el proceso muere entre crear el temporal y el `rename`, queda `.dayana-<pid>-<n>.tmp` en la carpeta; crearlo con `O_TMPFILE` y `linkat` si llega a pasar
// shortcut: un archivo nuevo no sella su carpeta: si entre preparar y escribir la cambian por otra que también es libre, se crea en la otra; sellar la carpeta (dev, ino) si importa
pub(super) fn write_file(
    path: &Path,
    content: &str,
    plan: &WritePlan,
    ctx: &Ctx,
) -> Result<String, ToolOutput> {
    let (dir, name, _) = parent_checked(path, &[Access::Write], ctx)?;
    let tmp_name = format!(
        ".dayana-{}-{}.tmp",
        std::process::id(),
        TEMP_SEQ.fetch_add(1, Ordering::Relaxed)
    );
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let tmp = openat(&dir, tmp_name.as_str(), flags, Mode::from_raw_mode(0o600)).map_err(
        io_fail(path, "no se pudo crear el temporal; no se escribió"),
    )?;
    let tmp = File::from(tmp);
    if let Err(out) = replace(dir.as_fd(), name, &tmp_name, &tmp, content, plan, path) {
        let left = if remove_created(dir.as_fd(), tmp_name.as_str(), &tmp, path) {
            ""
        } else {
            "; quedó un archivo temporal en la carpeta"
        };
        return Err(done(out.outcome, format!("{}{left}", out.content)));
    }
    // Sin esto, un corte de luz puede deshacer el `rename`.
    Ok(written(plan, fsync(&dir), path))
}

/// Lo que recibe el modelo tras el `rename`: el archivo ya cambió, así que es un éxito aunque el
/// `fsync` de la carpeta falle; solo se avisa.
pub(super) fn written(plan: &WritePlan, dir_synced: rustix::io::Result<()>, path: &Path) -> String {
    let text = format!("archivo escrito: +{}/\u{2212}{}", plan.added, plan.removed);
    match dir_synced {
        Ok(()) => text,
        Err(e) => {
            tracing::warn!(?path, error = %e, "fs.write: no se pudo confirmar en disco");
            format!("{text}; no se pudo confirmar en disco")
        }
    }
}

/// `EPERM` de `fchown`: sin ser del grupo, el archivo nuevo quedaría en otro; se falla cerrado.
const FOREIGN_GROUP: &str = "el original es de un grupo al que Dayana no pertenece; no se escribió para no cambiarle el grupo";

/// Llena el temporal y lo pone en lugar de `name` si este no cambió desde la preparación.
fn replace(
    dir: BorrowedFd<'_>,
    name: &OsStr,
    tmp_name: &str,
    tmp: &File,
    content: &str,
    plan: &WritePlan,
    path: &Path,
) -> Result<(), ToolOutput> {
    if let Some(seal) = plan.seal {
        // Solo si difiere: el grupo con que nace el temporal (el egid, o el de la carpeta si tiene
        // setgid) suele ser ya el del original. Si `fstat` falla, se intenta igual.
        if fstat(tmp).map(|st| st.st_gid) != Ok(seal.gid) {
            // shortcut: escribir un archivo de un grupo ajeno no se puede; ofrecerlo con un aviso en la ventana si alguien lo necesita
            fchown(tmp, None, Some(Gid::from_raw(seal.gid))).map_err(|e| match e {
                Errno::PERM => io_fail(path, FOREIGN_GROUP)(e),
                e => io_fail(
                    path,
                    "no se pudo conservar el grupo del original; no se escribió",
                )(e),
            })?;
        }
    }
    // Con `fchmod`, el modo no depende del umask (y va tras `fchown`, que quitaría un setgid).
    let mode = plan.seal.map_or(0o644, |s| RawMode::from(s.mode) & 0o777);
    fchmod(tmp, Mode::from_raw_mode(mode)).map_err(io_fail(path, "no se pudo escribir"))?;
    (&*tmp)
        .write_all(content.as_bytes())
        .and_then(|()| tmp.sync_all())
        .map_err(io_fail(path, "no se pudo escribir"))?;
    let now = match statx(
        dir,
        name,
        AtFlags::SYMLINK_NOFOLLOW,
        StatxFlags::BASIC_STATS,
    ) {
        Ok(st) => Some(Seal::of(&st)),
        Err(Errno::NOENT) => None,
        Err(e) => {
            return Err(io_fail(
                path,
                "no se pudo comprobar el archivo; no se escribió",
            )(e));
        }
    };
    if now != plan.seal {
        return Err(done(Outcome::Error, STALE));
    }
    // shortcut: entre `statx` y `rename` queda una ventana mínima en que otro puede cambiarlo y perder su cambio; el atacante sería el mismo usuario (§10.1); cerrarla si Linux da un `rename` condicionado al inodo
    // El único `rename` que sustituye del módulo: lo nuevo, sin sobrescribir lo que haya aparecido.
    // shortcut: `NOREPLACE` da `EINVAL` en FUSE y vfat, y ahí un archivo nuevo no se crea; caer a `linkat` + `unlinkat` del temporal si alguien escribe en esos discos
    let flags = if plan.seal.is_some() {
        RenameFlags::empty()
    } else {
        RenameFlags::NOREPLACE
    };
    renameat_with(dir, tmp_name, dir, name, flags).map_err(|e| match e {
        Errno::EXIST => done(Outcome::Error, STALE),
        e => io_fail(path, "no se pudo escribir")(e),
    })
}

/// Copia `src` a un archivo nuevo `name` de `dir`, sin sobrescribir, con su modo sin setuid, setgid
/// ni sticky (el umask recorta el resto). Por trozos, mirando `cancel` entre uno y otro; si no acaba,
/// quita lo que creó.
// shortcut: el espacio se mira una vez por archivo; si otro proceso llena el disco a la vez o el origen crece, el ENOSPC sigue quitando el archivo a medias, y un disco FUSE que diga 0 libres niega toda copia; mirarlo si pasa
pub(super) fn copy_file(
    src: OwnedFd,
    mode: RawMode,
    dir: BorrowedFd<'_>,
    name: impl Arg + Copy,
    path: &Path,
    cancel: &CancellationToken,
) -> Result<(), ToolOutput> {
    let unchecked = "no se pudo comprobar el espacio libre; no se copió";
    // Un tamaño negativo no existe; si llegara, no cabe (falla cerrado).
    let size = fstat(&src)
        .map(|st| u64::try_from(st.st_size).unwrap_or(u64::MAX))
        .map_err(io_fail(path, unchecked))?;
    let free = fstatvfs(dir)
        .map(|st| free_space(&st))
        .map_err(io_fail(path, unchecked))?;
    if !room(size, free) {
        tracing::info!(?path, size, free, "fs.copy: no cabe; no se copió");
        return Err(done(
            Outcome::Error,
            format!(
                "no hay espacio: el disco del destino se quedaría con menos de {MIN_FREE_MIB} MiB libres; no se copió"
            ),
        ));
    }
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let out = openat(dir, name, flags, Mode::from_raw_mode(mode & 0o777))
        .map_err(|e| done(Outcome::Error, create_text(path, e)))?;
    let (src, out) = (File::from(src), File::from(out));
    let (outcome, why) = loop {
        if cancel.is_cancelled() {
            break (Outcome::Cancelled, "copia cancelada");
        }
        match std::io::copy(&mut (&src).take(CHUNK), &mut &out) {
            Ok(0) => return Ok(()),
            Ok(_) => {}
            Err(e) => {
                tracing::warn!(?path, error = %e, "fs.copy: no se pudo copiar el contenido");
                break (Outcome::Error, "no se pudo copiar el contenido");
            }
        }
    };
    let left = if remove_created(dir, name, &out, path) {
        "se quitó el archivo a medias"
    } else {
        "quedó un archivo a medias en el destino"
    };
    Err(done(outcome, format!("{why}; {left}")))
}

/// Un archivo recién creado para una bajada de `drive` (MC-03), con lo necesario para quitar justo ese.
/// Si se suelta sin [`NewDownload::keep`] (un fallo, un «para», un pánico o el futuro abortado), se
/// quita al soltarse: una bajada a medias no se queda con el nombre del archivo pedido.
pub(crate) struct NewDownload {
    file: File,
    dir: OwnedFd,
    name: OsString,
    path: PathBuf,
    /// `false` tras `keep` o `remove`: ya no hay nada que quitar al soltarlo.
    armed: bool,
}

impl NewDownload {
    /// El archivo, abierto solo para escribir.
    pub(crate) fn file(&self) -> &File {
        &self.file
    }

    /// La bajada acabó entera: el archivo se queda.
    pub(crate) fn keep(mut self) {
        self.armed = false;
    }

    /// Quita el archivo creado si su `(dev, ino)` sigue siendo el de este; dice si lo quitó.
    pub(crate) fn remove(mut self) -> bool {
        self.armed = false;
        self.remove_now()
    }

    fn remove_now(&self) -> bool {
        remove_created(
            self.dir.as_fd(),
            self.name.as_os_str(),
            &self.file,
            &self.path,
        )
    }
}

impl Drop for NewDownload {
    fn drop(&mut self) {
        // Un `statat` y un `unlinkat` sobre la carpeta ya abierta: no espera a la red.
        if self.armed && !self.remove_now() {
            tracing::warn!(path = ?self.path, "drive: quedó un archivo a medias en el destino");
        }
    }
}

/// Crea `path` con `O_EXCL|O_NOFOLLOW` y modo `0o600` tras reclasificar su carpeta real con `Write`:
/// un destino que ya existe (también un enlace) da «ya existe; no se sobrescribe». La bajada usa
/// [`create_download_off`]; esta, síncrona, es para las pruebas.
#[cfg(test)]
pub(crate) fn create_download(a: &Authorized, path: &Path) -> Result<NewDownload, ToolOutput> {
    create_new(path, &Ctx::new(a, &CancellationToken::new()))
}

/// Antes de pedir el archivo a Google: la carpeta real de `path` admite escribir y el nombre no existe
/// (sin seguir un enlace final). Al crearlo se vuelve a mirar todo.
pub(crate) async fn check_download_off(
    a: &Authorized,
    path: &Path,
    cancel: &CancellationToken,
) -> Result<(), ToolOutput> {
    let (path, ctx) = (path.to_path_buf(), Ctx::new(a, cancel));
    super::off_thread(move || dest_checked(&path, &ctx).map(drop), cancel, false).await?
}

/// La carpeta de `path`, ya reclasificada con `Write`, y su nombre final, que no debe existir.
fn dest_checked<'p>(path: &'p Path, ctx: &Ctx) -> Result<(OwnedFd, &'p OsStr), ToolOutput> {
    let (dir, name, _) = parent_checked(path, &[Access::Write], ctx)?;
    match statat(&dir, name, AtFlags::SYMLINK_NOFOLLOW) {
        Err(Errno::NOENT) => Ok((dir, name)),
        Ok(_) => Err(done(Outcome::Error, create_text(path, Errno::EXIST))),
        Err(e) => Err(io_fail(path, "no se pudo comprobar el destino")(e)),
    }
}

/// [`create_download`] fuera del hilo de tokio, como todo el disco.
pub(crate) async fn create_download_off(
    a: &Authorized,
    path: &Path,
    cancel: &CancellationToken,
) -> Result<NewDownload, ToolOutput> {
    let (path, ctx) = (path.to_path_buf(), Ctx::new(a, cancel));
    super::off_thread(move || create_new(&path, &ctx), cancel, true).await?
}

fn create_new(path: &Path, ctx: &Ctx) -> Result<NewDownload, ToolOutput> {
    let (dir, name) = dest_checked(path, ctx)?;
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let fd = openat(&dir, name, flags, Mode::from_raw_mode(0o600))
        .map_err(|e| done(Outcome::Error, create_text(path, e)))?;
    Ok(NewDownload {
        file: File::from(fd),
        name: name.to_owned(),
        dir,
        path: path.to_path_buf(),
        armed: true,
    })
}

/// Quita `name` de `dir` si sigue siendo `file`, que acaba de crear `copy` o `write` con `EXCL`: así
/// no se borra lo que otro haya puesto en su sitio. Dice si lo quitó.
fn remove_created(dir: BorrowedFd<'_>, name: impl Arg + Copy, file: &File, path: &Path) -> bool {
    // shortcut: entre mirarlo y quitarlo queda una ventana mínima; el atacante sería el mismo usuario (§10.1); cerrarla si Linux da un `unlink` por descriptor
    let removed = match (fstat(file), statat(dir, name, AtFlags::SYMLINK_NOFOLLOW)) {
        (Ok(a), Ok(b)) if (a.st_dev, a.st_ino) == (b.st_dev, b.st_ino) => {
            unlinkat(dir, name, AtFlags::empty())
        }
        (Ok(_), Ok(_)) => {
            tracing::warn!(?path, "fs: en su sitio ya hay otra cosa; no se quita");
            return false;
        }
        (Err(e), _) | (_, Err(e)) => Err(e),
    };
    match removed {
        Ok(()) => true,
        Err(e) => {
            tracing::warn!(?path, error = %e, "fs: no se pudo quitar el archivo a medias");
            false
        }
    }
}

/// Crea la carpeta `name` en `dir`, que no debe existir, y la abre sin seguir enlaces. Lleva el modo
/// `mode` del origen, más lo que necesita su dueño para llenarla (el umask recorta el resto).
fn make_dir(
    dir: BorrowedFd<'_>,
    name: impl Arg + Copy,
    mode: RawMode,
    path: &Path,
) -> Result<OwnedFd, &'static str> {
    mkdirat(dir, name, Mode::from_raw_mode((mode & 0o777) | 0o700))
        .map_err(|e| create_text(path, e))?;
    openat(dir, name, SUBDIR, Mode::empty()).map_err(|e| {
        tracing::warn!(?path, error = %e, "fs.copy: no se pudo abrir la carpeta creada");
        "no se pudo abrir la carpeta creada"
    })
}

fn create_text(path: &Path, e: Errno) -> &'static str {
    let text = if e == Errno::EXIST {
        EXISTS
    } else {
        "no se pudo crear el destino"
    };
    tracing::warn!(?path, error = %e, "fs: {text}");
    text
}

fn entries(n: usize) -> String {
    if n == 1 {
        "1 entrada".to_owned()
    } else {
        format!("{n} entradas")
    }
}

fn copied(n: usize) -> String {
    if n == 1 {
        "1 entrada copiada".to_owned()
    } else {
        format!("{n} entradas copiadas")
    }
}
