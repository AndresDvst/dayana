//! Escritura en Windows: `mkdir`, `move`, `copy` y `write` (#131, tanda 3; RF-05, ADR-68).
//!
//! La carpeta madre de cada ruta se abre UNA vez con el resolutor de la política y se clasifica con
//! su ruta final más el nombre; el nombre final nunca se resuelve ni se sigue (un enlace se mueve
//! él mismo y no se escribe a través de él). Después todo se hace RELATIVO al *handle* de esa
//! carpeta (`create_in`, `rename_in`, `open_child_for_write`): nada se vuelve a abrir por la ruta
//! (TOCTOU). Nunca se pisa lo que existe, salvo `write`, que escribe sobre el mismo *handle* y solo
//! si el archivo sigue como se aprobó.
//!
//! El último componente tampoco se fía del texto: `SSH~1` es `.ssh` para NTFS. Por eso el elemento
//! se ABRE primero (origen del `move`, archivo del `write` y de su preparación) y se reclasifica con
//! su ruta final y sus enlaces ([`check_opened`]) ANTES de moverlo, escribirlo o leer su contenido.

use super::super::text::{CHANGED, MAX_VISITED, NOT_TEXT, io_fail};
use super::super::{PrepareError, Seal, WRITE_CAP};
use super::{
    NO_POLICY, UNCHECKED, allow, classifiable, is_free, loaded, open_checked, resolve, split,
    unresolved,
};
use crate::exec::ToolOutput;
use crate::policy::paths::{Access, Protection};
use crate::policy::windows::paths::{Resolved, norm, protection_windows};
use crate::policy::windows::wiring::{WinPolicy, openable};
use crate::tools::{WritePlan, done, fingerprint};
use dayana_common::db::Outcome;
use dayana_win32::{
    DirEntry, FileStamp, NewKind, copy_zone_identifier, create_in, file_stamp, list_dir,
    mark_for_deletion, open_child_dir, open_child_file, open_child_for_write, open_for_rename,
    rename_open, reopen_for_write,
};
use similar::{ChangeTag, TextDiff};
use std::ffi::{OsStr, OsString};
use std::fmt::Display;
use std::fs::File;
use std::io::{self, Read, Write};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use tokio_util::sync::CancellationToken;

const EXISTS: &str = "ya existe; no se sobrescribe";
const STALE: &str = "el archivo cambió desde que lo aprobaste; no se escribió";
const NOT_ADMITTED: &str = "ruta no admitida; no se ejecutó";
/// Carpetas anidadas que baja `copy` como mucho.
const COPY_DEPTH: usize = 32;
/// Lo que `copy` lee y escribe de cada vez, mirando la cancelación entre trozo y trozo.
const CHUNK: u64 = 1024 * 1024;

/// El texto de una ruta si se puede llegar a abrir (Unicode, sin control, sin UNC ni dispositivo).
fn admitted(path: &Path) -> Result<&str, ToolOutput> {
    openable(path).ok_or_else(|| {
        tracing::warn!(?path, "fs: ruta no admitida");
        done(Outcome::NotExecuted, NOT_ADMITTED)
    })
}

/// Una ruta cuya carpeta madre ya está abierta y clasificada.
struct Child {
    /// La carpeta madre, de solo lectura (la del resolutor).
    dir: File,
    name: OsString,
    /// La ruta final de la madre con el nombre añadido.
    real: PathBuf,
}

/// Abre la carpeta madre de `input` con el resolutor y clasifica `input` y la ruta real (la madre
/// final con el nombre añadido) para cada acceso de `access`: la peor decide. Lo protegido solo vale
/// aprobado y si la ruta real es la pedida. El nombre final no se abre aquí.
fn child_of(
    input: &str,
    access: &[Access],
    wp: Option<&WinPolicy>,
    approved: bool,
) -> Result<Child, ToolOutput> {
    let wp = loaded(wp)?;
    let path = Path::new(input);
    let Some((dir_text, name)) = split(input) else {
        tracing::warn!(?path, "fs: ruta sin carpeta madre o sin nombre");
        return Err(done(Outcome::NotExecuted, NOT_ADMITTED));
    };
    let mut parent = resolve(wp, &dir_text, path)?;
    let real = format!(r"{}\{name}", parent.final_path.trim_end_matches('\\'));
    allow(
        level(wp, input, &real, 1, access),
        approved,
        input,
        &real,
        path,
    )?;
    let Some(dir) = parent.handle.take() else {
        tracing::error!(?path, "fs: el resolutor no dio un handle");
        return Err(done(Outcome::Error, UNCHECKED));
    };
    Ok(Child {
        dir,
        name: OsString::from(name),
        real: PathBuf::from(real),
    })
}

/// La peor protección de `input` y de la ruta real `real` para cada acceso.
fn level(wp: &WinPolicy, input: &str, real: &str, links: u32, access: &[Access]) -> Protection {
    let resolved = Resolved {
        final_path: real.to_owned(),
        links,
        handle: None,
    };
    let all = access
        .iter()
        .map(|&a| protection_windows(input, &resolved, a, wp.kf(), wp.paths()));
    if all.clone().any(|p| p == Protection::Never) {
        Protection::Never
    } else if all.clone().any(|p| p == Protection::Confirm) {
        Protection::Confirm
    } else {
        Protection::Free
    }
}

/// Reclasifica el elemento ya ABIERTO con su ruta final `real` y su número de `links`, contra el texto
/// pedido `input`: un alias 8.3 o un enlace duro que llevan a algo protegido no pasan por libres. Lo
/// peor decide: `Never` se niega; `Confirm` solo vale aprobado y si la ruta real es la pedida.
pub(super) fn check_opened(
    wp: &WinPolicy,
    input: &str,
    real: &Path,
    links: u32,
    access: &[Access],
    approved: bool,
    path: &Path,
) -> Result<(), ToolOutput> {
    let Some(real) = classifiable(real) else {
        tracing::warn!(
            ?path,
            ?real,
            "fs: la ruta final abierta no se puede clasificar"
        );
        return Err(done(Outcome::NotExecuted, NOT_ADMITTED));
    };
    allow(
        level(wp, input, real, links, access),
        approved,
        input,
        real,
        path,
    )
}

/// La carpeta madre de `child` con permiso para añadir y borrar, sobre el mismo objeto.
fn writable(child: &Child, path: &Path) -> Result<File, ToolOutput> {
    reopen_for_write(&child.dir).map_err(io_fail(path, "no se pudo abrir la carpeta para escribir"))
}

// ---- mkdir ----

/// `mkdir -p`: sube hasta la primera carpeta que exista y baja creando lo que falta.
pub(super) fn mkdir(
    path: &Path,
    wp: Option<&WinPolicy>,
    approved: bool,
) -> Result<String, ToolOutput> {
    let wp = loaded(wp)?;
    let input = admitted(path)?;
    let (mut base, mut missing) = (input.to_owned(), Vec::<String>::new());
    let mut found = loop {
        match wp.resolver().resolve(&base) {
            Ok(found) => break found,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) =>
            {
                let Some((dir, name)) = split(&base) else {
                    return Err(done(Outcome::Error, "no existe"));
                };
                missing.push(name.to_owned());
                base = dir;
            }
            Err(e) => return Err(unresolved(path, &e)),
        }
    };
    let Some(handle) = found.handle.take() else {
        tracing::error!(?path, "fs: el resolutor no dio un handle");
        return Err(done(Outcome::Error, UNCHECKED));
    };
    // Cada carpeta que se va a crear se clasifica con su ruta real, por si el nombre de una es protegido.
    let mut real = found.final_path.clone();
    let mut worst = level(wp, input, &real, found.links, &[Access::Write]);
    for name in missing.iter().rev() {
        real = format!(r"{}\{name}", real.trim_end_matches('\\'));
        let this = level(wp, input, &real, 1, &[Access::Write]);
        worst = match (worst, this) {
            (Protection::Never, _) | (_, Protection::Never) => Protection::Never,
            (Protection::Confirm, _) | (_, Protection::Confirm) => Protection::Confirm,
            _ => Protection::Free,
        };
    }
    allow(worst, approved, input, &real, path)?;
    let is_dir = handle
        .metadata()
        .map_err(io_fail(path, "no se pudo comprobar la carpeta"))?
        .is_dir();
    if missing.is_empty() {
        return if is_dir {
            Ok("la carpeta ya existía; no se cambió nada".to_owned())
        } else {
            Err(done(Outcome::Error, "ya existe y no es una carpeta"))
        };
    }
    if !is_dir {
        return Err(done(
            Outcome::Error,
            "una parte de la ruta no es una carpeta",
        ));
    }
    let mut dir =
        reopen_for_write(&handle).map_err(io_fail(path, "no se pudo abrir la carpeta"))?;
    for name in missing.iter().rev() {
        dir = make_dir(&dir, OsStr::new(name))
            .map_err(io_fail(path, "no se pudo crear la carpeta"))?;
    }
    Ok("carpeta creada".to_owned())
}

/// Crea la carpeta `name` en `dir` y la devuelve abierta para crear dentro. Si otro la creó a la vez,
/// vale solo si es una carpeta de verdad (no un enlace).
fn make_dir(dir: &File, name: &OsStr) -> io::Result<File> {
    match create_in(dir, name, NewKind::Dir) {
        Ok((made, _)) => Ok(made),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            reopen_for_write(&open_child_dir(dir, name)?.0)
        }
        Err(e) => Err(e),
    }
}

// ---- move ----

/// `rename` sin pisar: se mueve el nombre, y un enlace se mueve él mismo.
pub(super) fn move_path(
    path: &Path,
    dest: &Path,
    wp: Option<&WinPolicy>,
    approved: bool,
) -> Result<String, ToolOutput> {
    // Los dos textos, antes de abrir nada: abrir una UNC filtra NTLM.
    let (from_text, to_text) = (admitted(path)?, admitted(dest)?);
    // Lo que cuelga del origen se lleva (Search) y el origen deja su sitio (Write).
    let from = child_of(from_text, &[Access::Search, Access::Write], wp, approved)?;
    let to = child_of(to_text, &[Access::Write], wp, approved)?;
    let (src_dir, dest_dir) = (writable(&from, path)?, writable(&to, dest)?);
    let fail = |e: io::Error| io_fail(path, move_text(e.kind()))(e);
    // El origen se abre y se reclasifica por lo abierto (alias 8.3, enlaces duros) antes de moverlo.
    let (source, real, links) = open_for_rename(&src_dir, &from.name).map_err(fail)?;
    check_opened(
        loaded(wp)?,
        from_text,
        &real,
        links,
        &[Access::Search, Access::Write],
        approved,
        path,
    )?;
    rename_open(&source, &dest_dir, &to.name).map_err(fail)?;
    Ok("movido".to_owned())
}

/// Texto fijo de un fallo de `rename`, sin código del sistema.
fn move_text(kind: io::ErrorKind) -> &'static str {
    match kind {
        io::ErrorKind::AlreadyExists => EXISTS,
        // shortcut: no se mueve a otro disco (D-2); copiar y tirar el original si se pide a menudo
        io::ErrorKind::CrossesDevices => "no se puede mover a otro disco",
        io::ErrorKind::NotFound => "no existe",
        io::ErrorKind::PermissionDenied => "no hay permiso para moverlo",
        _ => "no se pudo mover: ¿dentro de sí misma, o en uso?",
    }
}

// ---- copy ----

/// Copia un archivo, o una carpeta entera sin seguir sus enlaces, a un destino que no exista.
pub(super) fn copy_path(
    path: &Path,
    dest: &Path,
    wp: Option<&WinPolicy>,
    approved: bool,
    cancel: &CancellationToken,
) -> Result<String, ToolOutput> {
    copy_path_until(path, dest, wp, approved, &|| cancel.is_cancelled())
}

/// Como [`copy_path`], con la cancelación como una pregunta: las pruebas la activan a mitad de la copia.
pub(super) fn copy_path_until(
    path: &Path,
    dest: &Path,
    wp: Option<&WinPolicy>,
    approved: bool,
    cancelled: &dyn Fn() -> bool,
) -> Result<String, ToolOutput> {
    // Los dos textos, antes de abrir nada: abrir una UNC filtra NTLM.
    admitted(path)?;
    let to_text = admitted(dest)?;
    // Como `read`: el origen sigue el enlace final y se clasifica lo abierto.
    let (src, real_src) = open_checked(path, Access::Search, wp, approved)?;
    let meta = src
        .metadata()
        .map_err(io_fail(&real_src, "no se pudo leer el origen"))?;
    let to = child_of(to_text, &[Access::Write], wp, approved)?;
    let dir = writable(&to, dest)?;
    if meta.is_file() {
        let lost = copy_file(&src, &dir, &to.name, dest, cancelled)?;
        return Ok(if lost {
            "copiado; no se pudo copiar su marca de descarga (Zone.Identifier)".to_owned()
        } else {
            "copiado".to_owned()
        });
    }
    if !meta.is_dir() {
        return Err(done(Outcome::Error, "no es un archivo normal"));
    }
    let (wp, real_src) = (loaded(wp)?, real_src.to_string_lossy().into_owned());
    if norm(&to.real.to_string_lossy()).starts_with(&norm(&real_src)) {
        return Err(done(
            Outcome::Error,
            "no se puede copiar una carpeta dentro de sí misma; no se copió nada",
        ));
    }
    let (root, _) = create_in(&dir, &to.name, NewKind::Dir)
        .map_err(|e| done(Outcome::Error, create_text(dest, &e)))?;
    let mut copier = Copier {
        wp,
        cancelled,
        visited: 0,
        copied: 0,
        links: 0,
        protected: 0,
        vanished: 0,
        no_zone: 0,
    };
    copier.dir(&src, Path::new(&real_src), &root, 1)?;
    Ok(copier.summary())
}

fn create_text(path: &Path, e: &io::Error) -> &'static str {
    tracing::warn!(?path, error = %e, "fs.copy: no se pudo crear el destino");
    if e.kind() == io::ErrorKind::AlreadyExists {
        EXISTS
    } else {
        "no se pudo crear el destino"
    }
}

/// Copia `src` (abierto) a un archivo NUEVO `name` de `dir`, por trozos y mirando `cancel`; si no
/// acaba, quita lo que creó. Devuelve `true` si no se pudo copiar su `Zone.Identifier`.
fn copy_file(
    src: &File,
    dir: &File,
    name: &OsStr,
    path: &Path,
    cancelled: &dyn Fn() -> bool,
) -> Result<bool, ToolOutput> {
    let (mut out, _) = create_in(dir, name, NewKind::File)
        .map_err(|e| done(Outcome::Error, create_text(path, &e)))?;
    let (outcome, why) = loop {
        if cancelled() {
            break (Outcome::Cancelled, "copia cancelada");
        }
        match io::copy(&mut src.take(CHUNK), &mut out) {
            Ok(0) => return Ok(copy_zone(src, &out, path)),
            Ok(_) => {}
            Err(e) => {
                tracing::warn!(?path, error = %e, "fs.copy: no se pudo copiar el contenido");
                break (Outcome::Error, "no se pudo copiar el contenido");
            }
        }
    };
    let left = match mark_for_deletion(&out) {
        Ok(()) => "se quitó el archivo a medias",
        Err(e) => {
            tracing::warn!(?path, error = %e, "fs.copy: no se pudo quitar el archivo a medias");
            "quedó un archivo a medias en el destino"
        }
    };
    Err(done(outcome, format!("{why}; {left}")))
}

/// La marca de «descargado de Internet» sigue al archivo; sin ella, SmartScreen deja de avisar.
/// `true` si no se pudo copiar (p. ej. un disco FAT, sin flujos): se avisa, no se tira la copia.
fn copy_zone(src: &File, out: &File, path: &Path) -> bool {
    match copy_zone_identifier(src, out) {
        Ok(()) => false,
        Err(e) => {
            tracing::warn!(?path, error = %e, "fs.copy: no se pudo copiar el Zone.Identifier");
            true
        }
    }
}

/// El estado de una copia de carpeta. Lo protegido, los enlaces y lo que desaparece se saltan y se
/// cuentan; una copia que se para se queda a medias y se dice cuánto es.
struct Copier<'a> {
    wp: &'a WinPolicy,
    cancelled: &'a dyn Fn() -> bool,
    visited: usize,
    copied: usize,
    links: usize,
    protected: usize,
    vanished: usize,
    no_zone: usize,
}

impl Copier<'_> {
    /// Copia las entradas de `src`, cuya ruta final es `real`, a `dst` (nuevo y abierto para escribir).
    fn dir(&mut self, src: &File, real: &Path, dst: &File, depth: usize) -> Result<(), ToolOutput> {
        let mut entries = Vec::new();
        list_dir(src, |entry| {
            entries.push(entry);
            if entries.len() > MAX_VISITED {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        })
        .map_err(self.fail(real, "no se pudo leer una carpeta del origen"))?;
        for entry in entries {
            self.entry(src, real, dst, depth, &entry)?;
        }
        Ok(())
    }

    fn entry(
        &mut self,
        src: &File,
        real: &Path,
        dst: &File,
        depth: usize,
        entry: &DirEntry,
    ) -> Result<(), ToolOutput> {
        if (self.cancelled)() {
            return Err(self.cancel_output());
        }
        self.visited += 1;
        if self.visited > MAX_VISITED {
            return Err(self.halt("la carpeta tiene demasiadas entradas"));
        }
        if entry.is_link() {
            self.links += 1;
            return Ok(());
        }
        let child = real.join(&entry.name);
        if !classifiable(&child).is_some_and(|text| is_free(self.wp, text, 1)) {
            self.protected += 1;
            return Ok(());
        }
        if entry.is_dir() {
            self.sub(src, &child, dst, depth, entry)
        } else {
            self.file(src, &child, dst, entry)
        }
    }

    fn sub(
        &mut self,
        src: &File,
        child: &Path,
        dst: &File,
        depth: usize,
        entry: &DirEntry,
    ) -> Result<(), ToolOutput> {
        if depth >= COPY_DEPTH {
            return Err(self.halt("hay carpetas demasiado profundas"));
        }
        let (sub, sub_real) = match open_child_dir(src, &entry.name) {
            Ok(opened) => opened,
            // Ya no está, o pasó a ser un enlace: no queda nada que copiar.
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) =>
            {
                self.vanished += 1;
                return Ok(());
            }
            Err(e) => {
                return Err(self.fail(child, "no se pudo abrir una carpeta del origen")(
                    e,
                ));
            }
        };
        // Lo abierto se clasifica otra vez, por su ruta final real.
        if !classifiable(&sub_real).is_some_and(|text| is_free(self.wp, text, 1)) {
            self.protected += 1;
            return Ok(());
        }
        let (made, _) = create_in(dst, &entry.name, NewKind::Dir)
            .map_err(self.fail(child, "no se pudo crear una carpeta del destino"))?;
        self.dir(&sub, &sub_real, &made, depth + 1)
    }

    fn file(
        &mut self,
        src: &File,
        child: &Path,
        dst: &File,
        entry: &DirEntry,
    ) -> Result<(), ToolOutput> {
        let (file, real, links) = match open_child_file(src, &entry.name) {
            Ok(opened) => opened,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                self.vanished += 1;
                return Ok(());
            }
            // Pasó a ser un enlace o una carpeta.
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::InvalidInput | io::ErrorKind::IsADirectory
                ) =>
            {
                self.links += 1;
                return Ok(());
            }
            Err(e) => {
                return Err(self.fail(child, "no se pudo abrir un archivo del origen")(
                    e,
                ));
            }
        };
        // Otro nombre del mismo archivo puede llevar a algo protegido: con enlaces duros se salta.
        if !classifiable(&real).is_some_and(|text| is_free(self.wp, text, links)) {
            self.protected += 1;
            return Ok(());
        }
        let lost = copy_file(&file, dst, &entry.name, child, self.cancelled).map_err(|out| {
            if out.outcome == Outcome::Cancelled {
                self.cancel_output()
            } else {
                self.halt(&out.content)
            }
        })?;
        self.copied += 1;
        self.no_zone += usize::from(lost);
        Ok(())
    }

    /// El texto de la copia terminada; «en parte» si se saltó algo.
    fn summary(&self) -> String {
        let partly = if self.links + self.protected + self.vanished > 0 {
            " en parte"
        } else {
            ""
        };
        format!(
            "carpeta copiada{partly}: {}{}",
            copied(self.copied),
            self.skipped()
        )
    }

    fn skipped(&self) -> String {
        [
            (self.links, "no se copiaron (enlaces)"),
            (self.protected, "no se copiaron (protegidos)"),
            (
                self.vanished,
                "no se copiaron (desaparecieron mientras se copiaba)",
            ),
            (self.no_zone, "sin su marca de descarga (Zone.Identifier)"),
        ]
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, what)| format!("\n{what}: {n}"))
        .collect()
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
    fn cancel_output(&self) -> ToolOutput {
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
}

fn copied(n: usize) -> String {
    format!("{n} {}", if n == 1 { "archivo" } else { "archivos" })
}

// ---- write ----

/// El sello del original que guarda `WritePlan`, con los campos de Linux que Windows no tiene a 0:
/// `dev` es el volumen, `ino` el FileId, `mtime` el `LastWriteTime` y `gid` el número de enlaces. Como
/// se escribe sobre el mismo archivo, un enlace duro no «deja de compartir» nada: `nlink` es 1 y no
/// sale el aviso de Linux.
fn seal_of(stamp: FileStamp) -> Seal {
    Seal {
        dev: (stamp.volume, 0),
        ino: stamp.id,
        size: stamp.size,
        mtime: (stamp.written, 0),
        ctime: (0, 0),
        mode: 0o644,
        nlink: 1,
        gid: stamp.links,
    }
}

/// Escribe `content` en `path`: un archivo nuevo se crea sin pisar nada; uno que existe se trunca y se
/// escribe sobre el MISMO *handle* (conserva DACL, atributos, `Zone.Identifier`, FileId y enlaces
/// duros), solo si su sello es el de `plan` (R-19).
// shortcut: no es atómico: un corte entre truncar y escribir deja el archivo vacío o a medias (se avisa si el error es nuestro); no hay temporal + rename porque perdería DACL, flujos y enlaces duros (sonda del #131)
pub(super) fn write_file(
    path: &Path,
    content: &str,
    plan: &WritePlan,
    wp: Option<&WinPolicy>,
    approved: bool,
) -> Result<String, ToolOutput> {
    let input = admitted(path)?;
    let to = child_of(input, &[Access::Write], wp, approved)?;
    let mut file = match open_child_for_write(&to.dir, &to.name) {
        Ok((file, real)) => {
            let stamp = file_stamp(&file).map_err(io_fail(
                path,
                "no se pudo comprobar el archivo; no se escribió",
            ))?;
            // Antes que el sello: un alias 8.3 a lo protegido no debe ni decir si «cambió».
            check_opened(
                loaded(wp)?,
                input,
                &real,
                stamp.links,
                &[Access::Write],
                approved,
                path,
            )?;
            if plan.seal != Some(seal_of(stamp)) {
                return Err(done(Outcome::Error, STALE));
            }
            // Otro nombre del mismo archivo puede llevar a algo protegido: con enlaces, solo aprobado.
            if stamp.links > 1 && !approved {
                return Err(done(Outcome::NotExecuted, CHANGED));
            }
            file.set_len(0).map_err(io_fail(
                path,
                "no se pudo vaciar el archivo; no se escribió",
            ))?;
            file
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            // Existía al preparar y ya no está: otro lo cambió.
            if plan.seal.is_some() {
                return Err(done(Outcome::Error, STALE));
            }
            let dir = writable(&to, path)?;
            let (file, _) =
                create_in(&dir, &to.name, NewKind::File).map_err(|e| match e.kind() {
                    // Apareció uno entre la preparación y ahora.
                    io::ErrorKind::AlreadyExists => done(Outcome::Error, STALE),
                    _ => io_fail(path, "no se pudo crear el archivo")(e),
                })?;
            file
        }
        Err(e) => return Err(io_fail(path, write_text(&e))(e)),
    };
    if let Err(e) = file
        .write_all(content.as_bytes())
        .and_then(|()| file.sync_all())
    {
        tracing::warn!(?path, error = %e, "fs.write: no se pudo escribir");
        // Si el archivo era nuevo, no se deja a medias; si existía, ya estaba vaciado.
        let left = if plan.seal.is_none() && mark_for_deletion(&file).is_ok() {
            "se quitó el archivo a medias"
        } else {
            "el archivo pudo quedar vacío o a medias: comprueba el destino"
        };
        return Err(done(Outcome::Error, format!("no se pudo escribir; {left}")));
    }
    Ok(format!(
        "archivo escrito: +{}/\u{2212}{}",
        plan.added(),
        plan.removed()
    ))
}

/// Por qué no se pudo abrir el archivo existente para escribirlo.
fn write_text(e: &io::Error) -> &'static str {
    match e.kind() {
        io::ErrorKind::IsADirectory => "es una carpeta; no se escribió",
        io::ErrorKind::InvalidInput => "es un enlace; usa la ruta real; no se escribió",
        io::ErrorKind::PermissionDenied => {
            "no hay permiso para escribirlo (¿solo lectura o en uso?); no se escribió"
        }
        _ => "no se pudo abrir el archivo; no se escribió",
    }
}

/// Prepara un `write` antes de pedir aprobación: lee el original por su *handle*, calcula el diff
/// (mismos topes y texto que Linux: 256 KiB, sin bytes nulos, lo prohibido ni se lee) y lo sella para
/// detectar que cambió entre la aprobación y la escritura (R-19). Sin política, falla cerrado.
pub(in crate::tools::fs) fn plan_write(
    path: &Path,
    content: &str,
    wp: Option<&WinPolicy>,
) -> Result<WritePlan, PrepareError> {
    let wp = wp.ok_or_else(|| PrepareError::Failed(NO_POLICY.to_owned()))?;
    let input = openable(path).ok_or(PrepareError::Forbidden("ruta prohibida al preparar"))?;
    // Lo prohibido no se lee ni para el diff; su motivo es otro que el de la ruta real, para que la
    // fila diga qué capa lo paró.
    let protected = match level(wp, input, input, 1, &[Access::Write]) {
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
    let (seal, old, protected) =
        current(input, wp, path, protected).map_err(|e| hidden(e, path, protected))?;
    if seal.is_some() && old == content {
        return Err(hidden(refused("no hay cambios"), path, protected));
    }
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
        extra_attrs: false,
    })
}

/// Un fallo de `allow` visto desde la preparación.
fn forbidden(out: ToolOutput) -> PrepareError {
    match out.outcome {
        // Solo `allow` da `NotExecuted`: la ruta real es prohibida o no es la pedida.
        Outcome::NotExecuted => {
            PrepareError::Forbidden("la ruta real es protegida y no es la pedida")
        }
        _ => PrepareError::Failed(out.content),
    }
}

/// El sello y el texto del original de `input` (`None` y vacío si no existe) y si, ya abierto, resultó
/// protegido (alias 8.3 o enlaces duros a lo protegido): de eso no se cuenta nada al modelo.
fn current(
    input: &str,
    wp: &WinPolicy,
    path: &Path,
    protected: bool,
) -> Result<(Option<Seal>, String, bool), PrepareError> {
    // El diff solo va a la ventana del usuario, nunca al modelo: lo `Confirm` se lee para mostrarlo si
    // su ruta real es la pedida, como al ejecutar lo aprobado.
    let to = child_of(input, &[Access::Write, Access::Read], Some(wp), true).map_err(forbidden)?;
    let (file, real, links) = match open_child_file(&to.dir, &to.name) {
        Ok(opened) => opened,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Ok((None, String::new(), protected));
        }
        Err(e) if e.kind() == io::ErrorKind::IsADirectory => return Err(refused("es una carpeta")),
        // Lo aprobado sería el enlace, y lo escrito, otro sitio.
        Err(e) if e.kind() == io::ErrorKind::InvalidInput => {
            return Err(refused("es un enlace; usa la ruta real"));
        }
        Err(e) => return Err(failed(input, &e, "no se pudo leer")),
    };
    // Antes de leer el contenido: lo abierto se clasifica con su ruta final y sus enlaces.
    let access = [Access::Write, Access::Read];
    check_opened(wp, input, &real, links, &access, true, path).map_err(forbidden)?;
    let protected =
        protected || level(wp, input, &real.to_string_lossy(), links, &access) != Protection::Free;
    read_opened(input, &file)
        .map(|(seal, text)| (seal, text, protected))
        .map_err(|e| hidden(e, path, protected))
}

/// El sello y el texto del archivo ya abierto y clasificado.
fn read_opened(input: &str, file: &File) -> Result<(Option<Seal>, String), PrepareError> {
    let stamp = file_stamp(file).map_err(|e| failed(input, &e, "no se pudo leer"))?;
    if stamp.size > WRITE_CAP as u64 {
        return Err(refused("el archivo pasa de 256 KiB"));
    }
    let mut buf = Vec::new();
    // Un byte más que el tope: un archivo que crece tras el sello también se rechaza.
    file.take(WRITE_CAP as u64 + 1)
        .read_to_end(&mut buf)
        .map_err(|e| failed(input, &e, "no se pudo leer"))?;
    if buf.len() > WRITE_CAP {
        return Err(refused("el archivo pasa de 256 KiB"));
    }
    let not_text = || PrepareError::Refused(NOT_TEXT.to_owned());
    let text = String::from_utf8(buf).map_err(|_| not_text())?;
    if text.contains('\0') {
        return Err(not_text());
    }
    Ok((Some(seal_of(stamp)), text))
}

fn refused(why: &str) -> PrepareError {
    PrepareError::Refused(format!("{why}; no se escribió"))
}

fn failed(path: &str, e: &io::Error, text: &'static str) -> PrepareError {
    tracing::warn!(path, error = %e, "fs.write: {text}");
    PrepareError::Failed(text.to_owned())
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
