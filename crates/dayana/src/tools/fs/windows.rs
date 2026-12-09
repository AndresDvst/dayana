//! `fs.list`, `fs.read`, `fs.search`, `fs.mkdir`, `fs.move`, `fs.copy` y `fs.write` en Windows (#131;
//! RF-05, ADR-68 M2): la ruta se abre UNA vez con el resolutor de la política, se clasifica lo abierto
//! y se lee o se recorre con ese mismo *handle*; nunca se vuelve a abrir por la ruta (TOCTOU).
//! `search` abre cada subcarpeta relativa al *handle* de su madre, no sigue ningún enlace y salta todo
//! lo que no sea libre, como en Linux. Las escrituras (`write.rs`) abren la carpeta madre del destino y
//! operan relativas a ella. La papelera (`trash`) va por `shell_windows`.

mod write;

use super::search::{Search, Stop};
use super::text::{CHANGED, Listing, NOT_TEXT, TextError, bytes, clean, io_fail, read_text};
use crate::exec::ToolOutput;
use crate::policy::paths::{Access, Protection};
use crate::policy::windows::paths::{Resolved, norm, protection_windows, text_check};
use crate::policy::windows::wiring::{self, WinPolicy, openable};
use crate::policy::{Authorized, Clearance};
use crate::tools::{Action, CANCELLED, FsAction, Halted, blocking, done};
use dayana_common::db::Outcome;
use dayana_win32::DirEntry;
use std::fs::File;
use std::io;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

pub(super) use write::plan_write;

const NO_POLICY: &str = "la política de Windows no está cargada; no se ejecutó";
const UNCHECKED: &str = "no se pudo comprobar la ruta";
const HALF_DONE: &str = "cancelado; puede haber quedado hecho a medias: comprueba el destino";
/// Lo que se le sigue esperando a una escritura cancelada, para saber qué hizo.
const WRITE_GRACE: Duration = Duration::from_secs(2);

/// Ejecuta una acción `fs` ya autorizada, menos `trash`, que va por `shell_windows`.
pub async fn run(a: &Authorized, cancel: &CancellationToken) -> ToolOutput {
    let Action::Fs(action) = a.action() else {
        tracing::error!(
            action = a.action().kind(),
            "fs: la acción autorizada no es de archivos"
        );
        return done(
            Outcome::NotExecuted,
            "no es una acción de archivos; no se ejecutó",
        );
    };
    let approved = matches!(a.clearance(), Clearance::Approved(..));
    let writes = changes_disk(action);
    let (action, stop) = (action.clone(), cancel.clone());
    let job = move || work(&action, wiring::get(), approved, &stop);
    // Una lectura cancelada no deja nada que esperar; una escritura pudo cambiar ya el disco.
    let grace = if writes { WRITE_GRACE } else { Duration::ZERO };
    match blocking(job, cancel, grace).await {
        Ok(out) => out,
        Err(Halted::Cancelled) if writes => done(Outcome::Cancelled, HALF_DONE),
        Err(Halted::Cancelled) => done(Outcome::Cancelled, CANCELLED),
        Err(Halted::Failed(e)) => {
            tracing::error!("fs: falló la tarea de disco: {e}");
            let text = if writes {
                "no se pudo completar; puede haber quedado hecho a medias: comprueba el destino"
            } else {
                "no se pudo completar"
            };
            done(Outcome::Error, text)
        }
    }
}

/// Lo que cambia el disco. `trash` no pasa por aquí (la lanza `shell_windows`).
fn changes_disk(action: &FsAction) -> bool {
    matches!(
        action,
        FsAction::Mkdir { .. }
            | FsAction::Move { .. }
            | FsAction::Copy { .. }
            | FsAction::Write { .. }
    )
}

fn work(
    action: &FsAction,
    wp: Option<&WinPolicy>,
    approved: bool,
    cancel: &CancellationToken,
) -> ToolOutput {
    // Antes de empezar no hay nada hecho: también una escritura es solo «cancelado».
    if changes_disk(action) && cancel.is_cancelled() {
        return done(Outcome::Cancelled, CANCELLED);
    }
    let result = match action {
        FsAction::Read { path } => read(path, wp, approved),
        FsAction::List { path } => list(path, wp, approved, cancel),
        FsAction::Search { path, query } => search(path, query, wp, approved, cancel),
        FsAction::Mkdir { path } => write::mkdir(path, wp, approved),
        FsAction::Move { path, dest } => write::move_path(path, dest, wp, approved),
        FsAction::Copy { path, dest } => write::copy_path(path, dest, wp, approved, cancel),
        FsAction::Write {
            path,
            content,
            plan: Some(plan),
        } if plan.is_for(path, content) => write::write_file(path, content, plan, wp, approved),
        // El usuario aprobó el diff de otra escritura.
        FsAction::Write { plan: Some(_), .. } => Err(done(
            Outcome::NotExecuted,
            "el plan no corresponde a esta escritura; no se escribió",
        )),
        // Sin preparar no hay sello ni diff: no se sabría qué vio el usuario al aprobarla.
        FsAction::Write { plan: None, .. } => {
            Err(done(Outcome::NotExecuted, "no preparado; no se escribió"))
        }
        // Necesita el ejecutor de comandos: `Executor::run` la manda a `shell_windows`.
        FsAction::Trash { .. } => Err(done(
            Outcome::NotExecuted,
            "la papelera no va por aquí; no se ejecutó",
        )),
    };
    match result {
        Ok(content) => done(Outcome::Ok, content),
        Err(out) => out,
    }
}

/// La política; sin ella, nada se abre (fallo cerrado).
fn loaded(wp: Option<&WinPolicy>) -> Result<&WinPolicy, ToolOutput> {
    wp.ok_or_else(|| {
        tracing::error!("fs: la política de Windows no está cargada");
        done(Outcome::NotExecuted, NO_POLICY)
    })
}

/// Abre `path` con el resolutor y comprueba que lo abierto puede usarse con `access`. Devuelve el
/// *handle* (con el que hay que leer) y la ruta final. Sin política, falla cerrado.
fn open_checked(
    path: &Path,
    access: Access,
    wp: Option<&WinPolicy>,
    approved: bool,
) -> Result<(File, PathBuf), ToolOutput> {
    let wp = loaded(wp)?;
    // El texto decide antes de abrir: abrir una UNC conecta por SMB y filtra NTLM.
    let Some(input) = openable(path) else {
        tracing::warn!(?path, "fs: ruta no admitida");
        return Err(done(
            Outcome::NotExecuted,
            "ruta no admitida; no se ejecutó",
        ));
    };
    let resolved = resolve(wp, input, path)?;
    let level = protection_windows(input, &resolved, access, wp.kf(), wp.paths());
    allow(level, approved, input, &resolved.final_path, path)?;
    // Sin *handle* no se reabre por la ruta (TOCTOU).
    let Some(handle) = resolved.handle else {
        tracing::error!(?path, "fs: el resolutor no dio un handle");
        return Err(done(Outcome::Error, UNCHECKED));
    };
    Ok((handle, PathBuf::from(resolved.final_path)))
}

/// Abre `input` (el texto de `path`) con el resolutor, UNA vez.
fn resolve(wp: &WinPolicy, input: &str, path: &Path) -> Result<Resolved, ToolOutput> {
    wp.resolver()
        .resolve(input)
        .map_err(|e| unresolved(path, &e))
}

/// Lo que recibe el modelo cuando el resolutor no abre `path`.
fn unresolved(path: &Path, e: &io::Error) -> ToolOutput {
    if e.kind() == io::ErrorKind::NotFound {
        tracing::debug!(?path, error = %e, "fs: no existe");
        done(Outcome::Error, "no existe")
    } else {
        tracing::warn!(?path, error = %e, "fs: no se pudo abrir");
        done(Outcome::NotExecuted, format!("{UNCHECKED}; no se ejecutó"))
    }
}

/// Decide qué se hace con la protección de una ruta: `Never` se niega siempre; lo que pide confirmación
/// solo vale aprobado y si la ruta final es la que vio el usuario, no otra a la que lleve un enlace.
fn allow(
    level: Protection,
    approved: bool,
    input: &str,
    real: &str,
    path: &Path,
) -> Result<(), ToolOutput> {
    match level {
        Protection::Free => Ok(()),
        Protection::Confirm if approved && norm(real) == norm(input) => Ok(()),
        Protection::Confirm => {
            tracing::warn!(?path, ?real, "fs: lo abierto no es lo que se autorizó");
            Err(done(Outcome::NotExecuted, CHANGED))
        }
        Protection::Never => {
            tracing::warn!(?path, ?real, "fs: ruta prohibida");
            Err(done(Outcome::NotExecuted, "ruta prohibida; no se ejecutó"))
        }
    }
}

/// `input` partido en su carpeta madre y su nombre final: lo único que se resuelve es la madre.
fn split(input: &str) -> Option<(String, &str)> {
    let (dir, name) = input
        .trim_end_matches(['\\', '/'])
        .rsplit_once(['\\', '/'])?;
    if name.is_empty() || name == "." || name == ".." {
        return None;
    }
    // `C:` es la unidad actual, no su raíz.
    let dir = if dir.ends_with(':') {
        format!(r"{dir}\")
    } else {
        dir.to_owned()
    };
    Some((dir, name))
}

fn read(path: &Path, wp: Option<&WinPolicy>, approved: bool) -> Result<String, ToolOutput> {
    let (file, real) = open_checked(path, Access::Read, wp, approved)?;
    // El tipo, después: de lo protegido no se le cuenta ni eso al modelo.
    let meta = file.metadata().map_err(io_fail(&real, "no se pudo leer"))?;
    if meta.is_dir() {
        return Err(done(Outcome::Error, "es una carpeta"));
    }
    if !meta.is_file() {
        return Err(done(Outcome::Error, "no es un archivo normal"));
    }
    let size = i64::try_from(meta.len()).map_err(io_fail(&real, "no se pudo leer"))?;
    read_text(file, size).map_err(|e| match e {
        TextError::Io(e) => io_fail(&real, "no se pudo leer")(e),
        TextError::NotText => done(Outcome::Error, NOT_TEXT),
    })
}

fn list(
    path: &Path,
    wp: Option<&WinPolicy>,
    approved: bool,
    cancel: &CancellationToken,
) -> Result<String, ToolOutput> {
    const UNREADABLE: &str = "no se pudo leer la carpeta";
    let (dir, real) = open_checked(path, Access::Read, wp, approved)?;
    if !dir.metadata().map_err(io_fail(&real, UNREADABLE))?.is_dir() {
        return Err(done(Outcome::Error, "no es una carpeta"));
    }
    let (mut entries, mut cancelled) = (Listing::new(), false);
    dayana_win32::list_dir(&dir, |entry| {
        cancelled = cancel.is_cancelled();
        if cancelled || !entries.push(entry) {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    })
    .map_err(io_fail(&real, UNREADABLE))?;
    if cancelled {
        return Err(done(Outcome::Cancelled, CANCELLED));
    }
    Ok(entries.render(line))
}

/// La línea de una entrada. Un enlace o una unión se nombra como tal y no se sigue.
fn line(entry: &DirEntry) -> String {
    let shown = clean(&entry.name.to_string_lossy());
    if entry.is_link() {
        format!("{shown}\tenlace")
    } else if entry.is_dir() {
        format!("{shown}\tcarpeta")
    } else {
        format!("{shown}\tarchivo\t{}", bytes(entry.size))
    }
}

fn search(
    path: &Path,
    query: &str,
    wp: Option<&WinPolicy>,
    approved: bool,
    cancel: &CancellationToken,
) -> Result<String, ToolOutput> {
    let wp = loaded(wp)?;
    let (dir, real) = open_checked(path, Access::Search, Some(wp), approved)?;
    let meta = dir
        .metadata()
        .map_err(io_fail(&real, "no se pudo leer la carpeta"))?;
    if !meta.is_dir() {
        return Err(done(Outcome::Error, "no es una carpeta"));
    }
    let mut walk = Walk {
        wp,
        cancel,
        found: Search::new(query),
    };
    let end = walk.dir(&dir, &real, 1);
    walk.found.finish(end)
}

struct Walk<'a> {
    wp: &'a WinPolicy,
    cancel: &'a CancellationToken,
    found: Search,
}

impl Walk<'_> {
    /// Recorre `dir`, cuya ruta final es `path`; sus entradas son del nivel `depth`. Quedan abiertos
    /// a la vez, como mucho, los *handles* de un nivel por cada profundidad.
    fn dir(&mut self, dir: &File, path: &Path, depth: usize) -> Result<(), Stop> {
        let mut end = Ok(());
        let listed = dayana_win32::list_dir(dir, |entry| {
            end = self.entry(dir, path, depth, &entry);
            if end.is_ok() {
                ControlFlow::Continue(())
            } else {
                ControlFlow::Break(())
            }
        });
        // Se sigue con lo demás, como en Linux, y se avisa al final.
        if let Err(e) = listed {
            tracing::warn!(?path, error = %e, "fs.search: no se pudo leer la carpeta");
            self.found.unreadable += 1;
        }
        end
    }

    fn entry(
        &mut self,
        dir: &File,
        path: &Path,
        depth: usize,
        entry: &DirEntry,
    ) -> Result<(), Stop> {
        if self.cancel.is_cancelled() {
            return Err(Stop::Cancelled);
        }
        self.found.visit()?;
        let link = entry.is_link();
        let hit = self.found.matches(&entry.name.to_string_lossy());
        let enter = self.found.enter(entry.is_dir() && !link, depth);
        if !(hit || enter) {
            return Ok(());
        }
        let child = path.join(&entry.name);
        let Some(text) = classifiable(&child) else {
            tracing::warn!(path = ?child, "fs.search: nombre que no se puede clasificar");
            self.found.unchecked += 1;
            return Ok(());
        };
        // Antes de abrirla: lo protegido ni se abre ni se nombra.
        if !self.free(text) {
            return Ok(());
        }
        // Adónde lleva un enlace solo se sabe abriendo otra ruta: ni se sigue ni se da por libre.
        if link {
            if hit {
                self.found.unchecked += 1;
            }
            return Ok(());
        }
        if hit {
            self.found.hit(text)?;
        }
        if enter {
            self.sub(dir, &child, entry, depth)?;
        }
        Ok(())
    }

    /// Entra en la subcarpeta `entry` de `dir`, que está en `child`.
    fn sub(
        &mut self,
        dir: &File,
        child: &Path,
        entry: &DirEntry,
        depth: usize,
    ) -> Result<(), Stop> {
        match dayana_win32::open_child_dir(dir, &entry.name) {
            // Se clasifica otra vez lo abierto: por su ruta final real, no por la que se esperaba.
            Ok((sub, real)) => match classifiable(&real) {
                Some(text) if self.free(text) => return self.dir(&sub, &real, depth + 1),
                Some(_) => {
                    tracing::warn!(path = ?child, ?real, "fs.search: lo abierto es protegido")
                }
                None => {
                    tracing::warn!(path = ?child, ?real, "fs.search: ruta que no se puede clasificar");
                    self.found.unchecked += 1;
                }
            },
            // Ya no está, o ya no es una carpeta (pasó a ser un enlace): no queda nada que leer.
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) =>
            {
                tracing::debug!(path = ?child, error = %e, "fs.search: no es una carpeta");
            }
            Err(e) => {
                tracing::warn!(path = ?child, error = %e, "fs.search: no se pudo abrir la carpeta");
                self.found.unreadable += 1;
            }
        }
        Ok(())
    }

    /// La ruta final `path` puede nombrarse y recorrerse sin preguntar. Como en Linux, aunque se
    /// aprobara la búsqueda.
    fn free(&self, path: &str) -> bool {
        // `links` 1: la búsqueda solo mira nombres, así que, como en Linux, un enlace duro se nombra;
        // leerlo sí pide aprobación.
        is_free(self.wp, path, 1)
    }
}

/// La ruta final `path`, con `links` enlaces, se puede leer sin preguntar.
fn is_free(wp: &WinPolicy, path: &str, links: u32) -> bool {
    let resolved = Resolved {
        final_path: path.to_owned(),
        links,
        handle: None,
    };
    protection_windows(path, &resolved, Access::Read, wp.kf(), wp.paths()) == Protection::Free
}

/// El texto de `path` si la política puede clasificarlo: Unicode y sin nada que Win32 lea como otra
/// ruta (punto o espacio final, nombre reservado).
fn classifiable(path: &Path) -> Option<&str> {
    path.to_str().filter(|t| text_check(t).is_none())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

    use super::super::PrepareError;
    use super::*;
    use crate::platform::windows::path_resolver::RealResolver;
    use crate::policy::windows::fakes::FakeResolver;
    use crate::policy::windows::paths::{PathResolver, Resolved};
    use crate::tools::fs::pdf_windows::tests::{policy, put};
    use dayana_common::db::Outcome;
    use std::ffi::OsString;
    use std::io;
    use std::os::windows::ffi::OsStringExt;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tempfile::TempDir;

    /// Una carpeta temporal en su forma final (`%TEMP%` puede venir en 8.3, y lo aprobado exige que
    /// la ruta final sea la pedida) y una política cuyas carpetas conocidas cuelgan de ella.
    struct Fx {
        _tmp: TempDir,
        root: PathBuf,
        wp: WinPolicy,
    }

    fn fx_with(resolver: impl FnOnce(&Path) -> Box<dyn PathResolver + Send + Sync>) -> Fx {
        let tmp = TempDir::new().expect("TempDir");
        let root = dayana_win32::final_path(tmp.path()).expect("final_path");
        let wp = policy(&root, resolver(&root));
        Fx {
            _tmp: tmp,
            root,
            wp,
        }
    }

    fn fx() -> Fx {
        fx_with(|_| Box::new(RealResolver))
    }

    impl Fx {
        fn put(&self, parts: &[&str], content: &[u8]) -> PathBuf {
            put(&self.root, parts, content)
        }

        fn dir(&self, name: &str) -> PathBuf {
            let p = self.root.join("home").join(name);
            std::fs::create_dir_all(&p).expect("carpeta");
            p
        }

        fn go(&self, action: FsAction, approved: bool) -> ToolOutput {
            work(&action, Some(&self.wp), approved, &CancellationToken::new())
        }
    }

    fn read(path: &Path) -> FsAction {
        FsAction::Read {
            path: path.to_path_buf(),
        }
    }

    fn search(path: &Path, query: &str) -> FsAction {
        FsAction::Search {
            path: path.to_path_buf(),
            query: query.to_owned(),
        }
    }

    fn list(path: &Path) -> FsAction {
        FsAction::List {
            path: path.to_path_buf(),
        }
    }

    #[track_caller]
    fn is(out: &ToolOutput, outcome: Outcome, text: &str) {
        assert_eq!(out.outcome, outcome, "{}", out.content);
        assert!(out.content.contains(text), "{:?} sin {text:?}", out.content);
    }

    #[track_caller]
    fn denied(out: &ToolOutput) {
        is(out, Outcome::NotExecuted, "no se");
        assert!(!out.content.contains("SECRETO"), "{}", out.content);
    }

    /// Un resolutor que no debe llegar a usarse.
    struct Forbidden;

    impl PathResolver for Forbidden {
        fn resolve(&self, input: &str) -> io::Result<Resolved> {
            panic!("no se puede resolver {input:?}");
        }
    }

    /// Abre de verdad `open` aunque se pida otra ruta; con `keep`, dice que la final es la pedida.
    struct Swap {
        open: PathBuf,
        keep: bool,
    }

    impl PathResolver for Swap {
        fn resolve(&self, input: &str) -> io::Result<Resolved> {
            let mut r = RealResolver.resolve(&self.open.to_string_lossy())?;
            if self.keep {
                r.final_path = input.to_owned();
            }
            Ok(r)
        }
    }

    // ---- fallo cerrado ----

    #[test]
    fn without_a_policy_nothing_is_opened() {
        let f = fx();
        let file = f.put(&["a.txt"], b"SECRETO");
        for action in [read(&file), list(&f.root), search(&f.root, "a")] {
            for approved in [false, true] {
                let out = work(&action, None, approved, &CancellationToken::new());
                denied(&out);
                assert!(out.content.contains("no se ejecutó"), "{}", out.content);
            }
        }
    }

    /// Abrir una UNC conecta por SMB y filtra NTLM: ni aprobada llega al resolutor.
    #[test]
    fn a_rejected_text_never_reaches_the_resolver_even_if_approved() {
        let f = fx_with(|_| Box::new(Forbidden));
        let lone = OsString::from_wide(&[b'C'.into(), b':'.into(), b'\\'.into(), 0xD800]);
        let inputs = [
            PathBuf::from(r"\\srv\share\a.txt"),
            PathBuf::from("//srv/share/a.txt"),
            PathBuf::from(r"\\?\C:\a.txt"),
            PathBuf::from(r"C:\x\a.txt:flujo"),
            PathBuf::from("a.txt"),
            PathBuf::from(r"C:a.txt"),
            PathBuf::from(r"C:\x\CON.txt"),
            PathBuf::from("C:\\x\\a\n.txt"),
            PathBuf::from(lone),
        ];
        for input in &inputs {
            for action in [read(input), list(input), search(input, "a")] {
                denied(&f.go(action, true));
            }
        }
    }

    // ---- rutas protegidas ----

    #[test]
    fn ssh_is_read_and_listed_only_with_approval() {
        let f = fx();
        let key = f.put(&[".ssh", "config"], b"SECRETO");
        let ssh = f.root.join("home").join(".ssh");
        denied(&f.go(read(&key), false));
        let listed = f.go(list(&ssh), false);
        denied(&listed);
        assert!(!listed.content.contains("config"), "{}", listed.content);
        is(&f.go(read(&key), true), Outcome::Ok, "SECRETO");
        is(
            &f.go(list(&ssh), true),
            Outcome::Ok,
            "config\tarchivo\t7 bytes",
        );
    }

    /// La aprobación vale para la ruta que vio el usuario, no para otra a la que lleve un enlace.
    #[test]
    fn approved_but_with_another_final_path_is_denied() {
        let tmp = TempDir::new().expect("TempDir");
        let root = dayana_win32::final_path(tmp.path()).expect("final_path");
        let other = put(&root, &[".ssh", "otra"], b"SECRETO");
        let wp = policy(
            &root,
            Box::new(Swap {
                open: other,
                keep: false,
            }),
        );
        let cancel = CancellationToken::new();
        for asked in [
            root.join("home").join(".ssh").join("pedida"),
            root.join("home").join("libre.txt"),
        ] {
            for approved in [false, true] {
                denied(&work(&read(&asked), Some(&wp), approved, &cancel));
            }
        }
    }

    #[test]
    fn approved_ignores_case_and_slashes_when_comparing_the_final_path() {
        let f = fx();
        f.put(&[".ssh", "config"], b"SECRETO");
        let asked = format!("{}/HOME/.SSH/Config", f.root.display());
        is(&f.go(read(Path::new(&asked)), true), Outcome::Ok, "SECRETO");
    }

    #[test]
    fn secrets_bin_is_never_read_even_if_approved() {
        let f = fx();
        let secrets = f.put(&["AppData", "Local", "Dayana", "secrets.bin"], b"SECRETO");
        for approved in [false, true] {
            denied(&f.go(read(&secrets), approved));
        }
    }

    #[test]
    fn a_hard_link_asks_for_approval() {
        let f = fx();
        let first = f.put(&["uno.txt"], b"SECRETO");
        let second = f.root.join("home").join("dos.txt");
        std::fs::hard_link(&first, &second).expect("enlace duro");
        denied(&f.go(read(&second), false));
        is(&f.go(read(&second), true), Outcome::Ok, "SECRETO");
    }

    // ---- el mismo handle ----

    #[test]
    fn a_resolver_without_a_handle_reads_nothing() {
        let f = fx_with(|_| Box::new(FakeResolver::identity()));
        let file = f.put(&["a.txt"], b"SECRETO");
        for action in [read(&file), list(&f.root)] {
            let out = f.go(action, true);
            is(&out, Outcome::Error, "no se pudo comprobar la ruta");
            assert!(!out.content.contains("SECRETO"));
        }
    }

    #[test]
    fn it_reads_from_the_handle_it_was_given_not_from_the_path() {
        let tmp = TempDir::new().expect("TempDir");
        let root = dayana_win32::final_path(tmp.path()).expect("final_path");
        let asked = put(&root, &["pedida.txt"], b"por la ruta");
        let given = put(&root, &["entregada.txt"], b"por el handle");
        let wp = policy(
            &root,
            Box::new(Swap {
                open: given,
                keep: true,
            }),
        );
        let out = work(&read(&asked), Some(&wp), false, &CancellationToken::new());
        assert_eq!(
            (out.outcome, out.content.as_str()),
            (Outcome::Ok, "por el handle")
        );
    }

    #[test]
    fn it_lists_the_handle_it_was_given_not_the_path() {
        let tmp = TempDir::new().expect("TempDir");
        let root = dayana_win32::final_path(tmp.path()).expect("final_path");
        put(&root, &["pedida", "por-la-ruta.txt"], b"");
        let file = put(&root, &["entregada", "por-el-handle.txt"], b"x");
        let wp = policy(
            &root,
            Box::new(Swap {
                open: file.parent().expect("padre").to_path_buf(),
                keep: true,
            }),
        );
        let asked = root.join("home").join("pedida");
        let out = work(&list(&asked), Some(&wp), false, &CancellationToken::new());
        assert_eq!(
            (out.outcome, out.content.as_str()),
            (Outcome::Ok, "por-el-handle.txt\tarchivo\t1 byte")
        );
    }

    /// A la primera abre `first`; después, lo pedido. Cuenta las llamadas.
    struct FirstThenAsked {
        first: PathBuf,
        calls: Arc<AtomicUsize>,
    }

    impl PathResolver for FirstThenAsked {
        fn resolve(&self, input: &str) -> io::Result<Resolved> {
            match self.calls.fetch_add(1, Ordering::SeqCst) {
                0 => RealResolver.resolve(&self.first.to_string_lossy()),
                _ => RealResolver.resolve(input),
            }
        }
    }

    /// Se clasifica lo abierto: una segunda resolución podría dar por libre el *handle* de `.ssh`.
    #[test]
    fn the_path_is_resolved_only_once_and_what_was_opened_is_classified() {
        let tmp = TempDir::new().expect("TempDir");
        let root = dayana_win32::final_path(tmp.path()).expect("final_path");
        let key = put(&root, &[".ssh", "config"], b"SECRETO");
        let asked = put(&root, &["libre.txt"], b"libre");
        let calls = Arc::new(AtomicUsize::new(0));
        let wp = policy(
            &root,
            Box::new(FirstThenAsked {
                first: key,
                calls: calls.clone(),
            }),
        );
        denied(&work(
            &read(&asked),
            Some(&wp),
            false,
            &CancellationToken::new(),
        ));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    // ---- read ----

    #[test]
    fn read_caps_the_text_and_says_what_is_left() {
        let f = fx();
        let big = f.put(&["grande.txt"], &b"Q".repeat(10_000));
        let out = f.go(read(&big), false);
        assert_eq!(out.outcome, Outcome::Ok);
        assert_eq!(
            out.content,
            format!("{}\n(quedan 1808 bytes sin leer)", "Q".repeat(8192))
        );
    }

    #[test]
    fn read_refuses_binary_and_names_the_empty_file() {
        let f = fx();
        let bin = f.put(&["a.bin"], b"a\0b");
        is(&f.go(read(&bin), false), Outcome::Error, "no es texto");
        let empty = f.put(&["vacio.txt"], b"");
        is(&f.go(read(&empty), false), Outcome::Ok, "(archivo vacío)");
    }

    #[test]
    fn a_missing_path_a_folder_as_file_and_a_file_as_folder() {
        let f = fx();
        let file = f.put(&["a.txt"], b"x");
        let dir = f.dir("carpeta");
        let missing = dir.join("no-esta");
        is(&f.go(read(&missing), false), Outcome::Error, "no existe");
        is(&f.go(list(&missing), false), Outcome::Error, "no existe");
        is(&f.go(read(&dir), false), Outcome::Error, "es una carpeta");
        is(
            &f.go(list(&file), false),
            Outcome::Error,
            "no es una carpeta",
        );
    }

    // ---- list ----

    #[test]
    fn list_shows_names_kinds_and_sizes_in_order() {
        let f = fx();
        let dir = f.dir("docs");
        f.put(&["docs", "b.txt"], b"x");
        f.put(&["docs", "año ñ.txt"], b"hola");
        f.dir(r"docs\sub");
        let out = f.go(list(&dir), false);
        assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
        assert_eq!(
            out.content,
            "año ñ.txt\tarchivo\t4 bytes\nb.txt\tarchivo\t1 byte\nsub\tcarpeta"
        );
    }

    #[test]
    fn list_of_an_empty_folder_says_so() {
        let f = fx();
        let dir = f.dir("vacia");
        let out = f.go(list(&dir), false);
        assert_eq!(
            (out.outcome, out.content.as_str()),
            (Outcome::Ok, "la carpeta está vacía")
        );
    }

    #[test]
    fn list_shows_200_entries_and_counts_the_rest() {
        let f = fx();
        let dir = f.dir("muchas");
        for i in 0..205 {
            f.put(&["muchas", &format!("n{i:04}")], b"");
        }
        let out = f.go(list(&dir), false);
        assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
        let lines: Vec<&str> = out.content.lines().collect();
        assert_eq!(lines.len(), 201, "{}", out.content);
        assert!(lines[0].starts_with("n0000\t"), "{}", lines[0]);
        assert!(lines[199].starts_with("n0199\t"), "{}", lines[199]);
        assert_eq!(lines[200], "(+5 más)");
    }

    #[test]
    fn list_stops_when_cancelled() {
        let f = fx();
        f.put(&["docs", "a"], b"");
        let cancel = CancellationToken::new();
        cancel.cancel();
        let out = work(
            &list(&f.root.join("home").join("docs")),
            Some(&f.wp),
            false,
            &cancel,
        );
        assert_eq!(out.outcome, Outcome::Cancelled, "{}", out.content);
    }

    /// Solo la etiqueta «name surrogate» es un enlace: los de la nube (OneDrive) son archivos o
    /// carpetas.
    #[test]
    fn only_a_name_surrogate_reparse_point_is_shown_as_a_link() {
        let entry = |attributes, reparse_tag| dayana_win32::DirEntry {
            name: OsString::from("a\u{202E}b"),
            attributes,
            reparse_tag,
            size: 3,
        };
        const REPARSE: u32 = 0x400;
        const DIR: u32 = 0x10;
        for (attributes, tag, want) in [
            (REPARSE | DIR, 0xA000_0003, "enlace"),
            (REPARSE, 0xA000_000C, "enlace"),
            (REPARSE | DIR, 0x9000_001A, "carpeta"),
            (REPARSE, 0x9000_001A, "archivo\t3 bytes"),
            (DIR, 0, "carpeta"),
            (0x20, 0, "archivo\t3 bytes"),
        ] {
            assert_eq!(
                line(&entry(attributes, tag)),
                format!("a\u{FFFD}b\t{want}"),
                "{attributes:#x} {tag:#x}"
            );
        }
    }

    // ---- search ----

    /// Las líneas que son rutas (las demás son avisos).
    fn hits<'a>(out: &'a ToolOutput, root: &Path) -> Vec<&'a str> {
        let root = root.to_str().expect("utf8");
        out.content
            .lines()
            .filter(|l| l.starts_with(root))
            .collect()
    }

    #[track_caller]
    fn found(out: &ToolOutput, want: &[&Path]) {
        assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
        let mut got: Vec<&str> = out.content.lines().collect();
        got.sort_unstable();
        let mut want: Vec<&str> = want.iter().map(|p| p.to_str().expect("utf8")).collect();
        want.sort_unstable();
        assert_eq!(got, want);
    }

    #[test]
    fn search_matches_without_case_in_unicode_and_returns_full_paths() {
        let f = fx();
        let docs = f.dir("docs");
        let deep = f.put(&["docs", "sub", "Informe-ÁRBOL.TXT"], b"x");
        let top = f.put(&["docs", "árbol.md"], b"x");
        f.put(&["docs", "otro.txt"], b"x");
        let folder = f.dir(r"docs\Árboles");
        for query in ["árbol", "ÁRBOL"] {
            found(&f.go(search(&docs, query), false), &[&deep, &top, &folder]);
        }
        let none = f.go(search(&docs, "zzz"), false);
        assert_eq!(
            (none.outcome, none.content.as_str()),
            (Outcome::Ok, "no hay resultados")
        );
    }

    #[test]
    fn search_goes_down_five_levels_and_says_so() {
        let f = fx();
        let docs = f.dir("docs");
        let mut parts = vec!["docs"];
        for (level, dir) in ["a", "b", "c", "d", "e", "f"].into_iter().enumerate() {
            f.put(
                &[&parts[..], &[&format!("hit{}", level + 1)]].concat(),
                b"x",
            );
            parts.push(dir);
        }
        let out = f.go(search(&docs, "hit"), false);
        assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
        assert_eq!(hits(&out, &docs).len(), 5, "{}", out.content);
        assert!(!out.content.contains("hit6"), "{}", out.content);
        assert_eq!(
            out.content.lines().last(),
            Some("(no se bajó de 5 niveles)")
        );
    }

    #[test]
    fn search_stops_at_50_results_and_says_so() {
        let f = fx();
        let docs = f.dir("docs");
        for i in 0..60 {
            f.put(&["docs", &format!("m{i:02}")], b"");
        }
        let out = f.go(search(&docs, "m"), false);
        assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
        assert_eq!(hits(&out, &docs).len(), 50, "{}", out.content);
        assert_eq!(
            out.content.lines().last(),
            Some("(hay más de 50 resultados; afina la búsqueda)")
        );
    }

    #[test]
    fn search_stops_after_10000_entries_and_says_so() {
        let f = fx();
        let docs = f.dir("docs");
        // Repartidas en dos niveles: el tope cuenta todo el recorrido, no cada carpeta.
        for d in 0..2 {
            for i in 0..5_010 {
                f.put(&["docs", &format!("d{d}"), &format!("n{i}")], b"");
            }
        }
        let out = f.go(search(&docs, "zzz"), false);
        assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
        assert_eq!(
            out.content,
            "no hay resultados\n(se paró tras mirar 10000 entradas; busca en una carpeta más concreta)"
        );
    }

    #[test]
    fn search_from_the_approved_home_never_shows_nor_enters_what_is_protected() {
        let f = fx();
        let home = f.root.join("home");
        f.put(&[".ssh", "token-ssh"], b"SECRETO");
        f.put(&[".env.token"], b"SECRETO");
        f.put(&["AppData", "Local", "Dayana", "token-dayana"], b"SECRETO");
        f.put(&["AppData", "Local", "Dayana", "secrets.bin"], b"SECRETO");
        f.put(
            &["AppData", "Roaming", "gcloud", "token-gcloud"],
            b"SECRETO",
        );
        f.put(&["docs", "id_token"], b"SECRETO");
        let free = f.put(&["docs", "token-docs"], b"x");
        // El `home` contiene raíces protegidas: sin aprobación no se recorre.
        denied(&f.go(search(&home, "token"), false));
        found(&f.go(search(&home, "token"), true), &[&free]);
        for query in ["ssh", "env", "dayana", "secrets", "gcloud"] {
            let out = f.go(search(&home, query), true);
            assert_eq!(
                (out.outcome, out.content.as_str()),
                (Outcome::Ok, "no hay resultados"),
                "{query}"
            );
        }
        // Como en Linux: ni aprobada la carpeta protegida se muestra lo que cuelga de ella.
        let ssh = home.join(".ssh");
        denied(&f.go(search(&ssh, "token"), false));
        let out = f.go(search(&ssh, "token"), true);
        assert_eq!(out.content, "no hay resultados", "{:?}", out.outcome);
    }

    /// Como en Linux, la búsqueda solo mira nombres: un enlace duro se nombra; leerlo pide aprobación.
    #[test]
    fn search_names_a_hard_link_like_linux_and_reading_it_still_asks() {
        let f = fx();
        let key = f.put(&[".ssh", "config"], b"SECRETO");
        let docs = f.dir("docs");
        let alias = docs.join("alias.txt");
        std::fs::hard_link(&key, &alias).expect("enlace duro");
        found(&f.go(search(&docs, "alias"), false), &[&alias]);
        denied(&f.go(read(&alias), false));
    }

    /// La raíz es el *handle* entregado y las hijas se abren desde él: la ruta pedida no se vuelve a
    /// usar para abrir nada.
    #[test]
    fn search_walks_the_handle_it_was_given_not_the_path() {
        let tmp = TempDir::new().expect("TempDir");
        let root = dayana_win32::final_path(tmp.path()).expect("final_path");
        put(&root, &["pedida", "sub", "dato-por-la-ruta"], b"");
        put(&root, &["entregada", "sub", "dato-por-el-handle"], b"");
        let home = root.join("home");
        let wp = policy(
            &root,
            Box::new(Swap {
                open: home.join("entregada"),
                keep: true,
            }),
        );
        let out = work(
            &search(&home.join("pedida"), "dato"),
            Some(&wp),
            false,
            &CancellationToken::new(),
        );
        found(&out, &[&home.join(r"entregada\sub\dato-por-el-handle")]);
    }

    /// Cada hija abierta se vuelve a clasificar por su ruta final: aquí el nombre bajo la ruta pedida
    /// parece libre, pero lo abierto es `.ssh`.
    #[test]
    fn search_classifies_the_real_path_of_each_opened_folder() {
        let tmp = TempDir::new().expect("TempDir");
        let root = dayana_win32::final_path(tmp.path()).expect("final_path");
        put(&root, &[".ssh", "dato-secreto"], b"SECRETO");
        let home = root.join("home");
        let wp = policy(
            &root,
            Box::new(Swap {
                open: home.clone(),
                keep: true,
            }),
        );
        let out = work(
            &search(&home.join("libre"), "dato"),
            Some(&wp),
            false,
            &CancellationToken::new(),
        );
        assert_eq!(
            (out.outcome, out.content.as_str()),
            (Outcome::Ok, "no hay resultados")
        );
    }

    #[test]
    fn search_says_how_many_folders_it_could_not_read() {
        use std::os::windows::fs::OpenOptionsExt;
        const BACKUP_SEMANTICS: u32 = 0x0200_0000;
        let f = fx();
        let docs = f.dir("docs");
        let hit = f.put(&["docs", "abierta", "dentro.txt"], b"x");
        f.put(&["docs", "cerrada", "dentro.txt"], b"x");
        // Abierta sin compartir: nadie más puede abrirla.
        let _lock = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .custom_flags(BACKUP_SEMANTICS)
            .open(docs.join("cerrada"))
            .expect("bloquear");
        let out = f.go(search(&docs, "dentro"), false);
        assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
        assert_eq!(
            out.content,
            format!(
                "{}\n1 carpeta no se pudo leer; el resultado puede estar incompleto",
                hit.display()
            )
        );
    }

    /// Un enlace no se sigue ni se resuelve: si su nombre casa, se cuenta; lo protegido ni eso.
    #[test]
    fn a_link_is_never_followed_and_a_matching_one_is_announced() {
        let f = fx();
        let docs = f.dir("docs");
        f.put(&["docs", "x", "dentro"], b"");
        let (handle, _, _) = dayana_win32::open_final(&docs).expect("open_final");
        let link = |name: &str| dayana_win32::DirEntry {
            name: OsString::from(name),
            attributes: 0x400 | 0x10,
            reparse_tag: 0xA000_0003,
            size: 0,
        };
        let cancel = CancellationToken::new();
        let go = |query: &str, name: &str| {
            let mut walk = Walk {
                wp: &f.wp,
                cancel: &cancel,
                found: Search::new(query),
            };
            let end = walk.entry(&handle, &docs, 1, &link(name));
            walk.found.finish(end).expect("sin cancelar")
        };
        assert_eq!(go("dentro", "x"), "no hay resultados");
        assert_eq!(
            go("x", "x"),
            "no hay resultados\n1 entrada no se comprobó (enlace o nombre no admitido); \
             el resultado puede estar incompleto"
        );
        assert_eq!(go("env", ".env"), "no hay resultados");
    }

    /// Win32 leería `raro.` como otra ruta: no se clasifica ni se recorre, y se dice.
    #[test]
    fn search_announces_a_name_that_cannot_be_classified() {
        let f = fx();
        let docs = f.dir("docs");
        let odd = PathBuf::from(format!(r"\\?\{}\raro.", docs.display()));
        std::fs::create_dir(&odd).expect("carpeta rara");
        std::fs::write(odd.join("dentro"), b"x").expect("archivo");
        let out = f.go(search(&docs, "dentro"), false);
        std::fs::remove_dir_all(&odd).expect("limpiar");
        assert_eq!(
            out.content,
            "no hay resultados\n1 entrada no se comprobó (enlace o nombre no admitido); \
             el resultado puede estar incompleto",
            "{:?}",
            out.outcome
        );
    }

    #[test]
    fn search_of_a_missing_path_or_a_file_is_an_error() {
        let f = fx();
        let file = f.put(&["a.txt"], b"x");
        is(
            &f.go(search(&file, "a"), false),
            Outcome::Error,
            "no es una carpeta",
        );
        is(
            &f.go(search(&f.root.join("home").join("no-esta"), "a"), false),
            Outcome::Error,
            "no existe",
        );
    }

    #[test]
    fn search_looks_at_the_token_on_every_entry() {
        let f = fx();
        f.put(&["docs", "a"], b"");
        let cancel = CancellationToken::new();
        cancel.cancel();
        let out = work(
            &search(&f.root.join("home").join("docs"), "a"),
            Some(&f.wp),
            false,
            &cancel,
        );
        assert_eq!(
            (out.outcome, out.content.as_str()),
            (Outcome::Cancelled, CANCELLED)
        );
    }

    // ---- escritura (#131, tanda 3) ----

    fn mkdir(path: &Path) -> FsAction {
        FsAction::Mkdir {
            path: path.to_path_buf(),
        }
    }

    fn move_to(path: &Path, dest: &Path) -> FsAction {
        FsAction::Move {
            path: path.to_path_buf(),
            dest: dest.to_path_buf(),
        }
    }

    fn copy_to(path: &Path, dest: &Path) -> FsAction {
        FsAction::Copy {
            path: path.to_path_buf(),
            dest: dest.to_path_buf(),
        }
    }

    /// Un `write` ya preparado, como llega a `run` tras la aprobación.
    fn prepared(f: &Fx, path: &Path, content: &str) -> FsAction {
        let plan = plan_write(path, content, Some(&f.wp)).expect("plan");
        FsAction::Write {
            path: path.to_path_buf(),
            content: content.to_owned(),
            plan: Some(plan),
        }
    }

    fn text(path: &Path) -> String {
        std::fs::read_to_string(path).expect("leer")
    }

    /// Las cuatro escrituras sobre `a` y `b` (que no existen), cada una con su nombre para el mensaje.
    fn writes(f: &Fx, a: &Path, b: &Path) -> Vec<(&'static str, FsAction)> {
        vec![
            ("mkdir", mkdir(a)),
            ("move", move_to(a, b)),
            ("copy", copy_to(a, b)),
            ("write", prepared(f, a, "x")),
        ]
    }

    // -- fallo cerrado, ruta no admitida y cancelación --

    #[test]
    fn writes_without_a_policy_do_nothing_and_say_why() {
        let f = fx();
        let (a, b) = (f.root.join("home").join("a"), f.root.join("home").join("b"));
        std::fs::create_dir_all(f.root.join("home")).expect("home");
        for (name, action) in writes(&f, &a, &b) {
            for approved in [false, true] {
                let out = work(&action, None, approved, &CancellationToken::new());
                is(&out, Outcome::NotExecuted, NO_POLICY);
                assert!(!a.exists() && !b.exists(), "{name}");
            }
        }
    }

    /// Abrir una UNC conecta por SMB y filtra NTLM: ni aprobada llega al resolutor, ni en origen ni en destino.
    #[test]
    fn a_rejected_text_never_reaches_the_resolver_in_a_write_even_if_approved() {
        let f = fx_with(|_| Box::new(Forbidden));
        let ok = f.root.join("home").join("ok");
        for bad in [
            PathBuf::from(r"\\srv\share\a"),
            PathBuf::from("//srv/share/a"),
            PathBuf::from(r"\\?\C:\a"),
            PathBuf::from(r"C:\x\a:flujo"),
            PathBuf::from("a"),
            PathBuf::from(r"C:\x\CON"),
            PathBuf::from("C:\\x\\a\n"),
        ] {
            let actions = [
                mkdir(&bad),
                move_to(&bad, &ok),
                move_to(&ok, &bad),
                copy_to(&bad, &ok),
                copy_to(&ok, &bad),
            ];
            for action in actions {
                let out = f.go(action, true);
                is(&out, Outcome::NotExecuted, "ruta no admitida");
            }
        }
    }

    #[test]
    fn a_cancelled_write_does_nothing() {
        let f = fx();
        let docs = f.dir("docs");
        let (a, b) = (docs.join("a"), docs.join("b"));
        std::fs::write(&a, "x").expect("a");
        let cancel = CancellationToken::new();
        cancel.cancel();
        let actions = [
            mkdir(&docs.join("nueva")),
            move_to(&a, &b),
            copy_to(&a, &b),
            prepared(&f, &docs.join("c.txt"), "x"),
        ];
        for action in actions {
            let out = work(&action, Some(&f.wp), true, &cancel);
            assert_eq!(out.outcome, Outcome::Cancelled, "{}", out.content);
        }
        assert!(a.exists() && !b.exists() && !docs.join("nueva").exists());
        assert!(!docs.join("c.txt").exists());
    }

    #[test]
    fn trash_does_not_go_through_here() {
        let f = fx();
        let file = f.put(&["a.txt"], b"x");
        let out = f.go(FsAction::Trash { path: file.clone() }, true);
        is(&out, Outcome::NotExecuted, "la papelera no va por aquí");
        assert!(file.exists());
    }

    // -- mkdir --

    #[test]
    fn mkdir_creates_the_folder_and_the_missing_parents() {
        let f = fx();
        let docs = f.dir("docs");
        let deep = docs.join("a").join("b año ñ").join("c");
        is(&f.go(mkdir(&deep), false), Outcome::Ok, "carpeta creada");
        assert!(deep.is_dir());
        // Otra vez: ya existía y no pasa nada.
        is(&f.go(mkdir(&deep), false), Outcome::Ok, "ya existía");
    }

    #[test]
    fn mkdir_over_a_file_is_an_error_and_changes_nothing() {
        let f = fx();
        let file = f.put(&["docs", "a.txt"], b"x");
        let under = file.join("dentro");
        for path in [&file, &under] {
            assert_eq!(f.go(mkdir(path), false).outcome, Outcome::Error);
        }
        assert_eq!(text(&file), "x");
        assert!(!under.exists());
    }

    // -- move --

    #[test]
    fn move_renames_a_file_and_carries_a_whole_folder() {
        let f = fx();
        let docs = f.dir("docs");
        let file = f.put(&["docs", "a.txt"], b"contenido");
        let sub = f.put(&["docs", "carpeta", "sub", "b.txt"], b"hondo");
        let outside = f.dir("otra");
        is(
            &f.go(move_to(&file, &docs.join("año.txt")), false),
            Outcome::Ok,
            "movido",
        );
        is(
            &f.go(move_to(&docs.join("carpeta"), &outside.join("c")), false),
            Outcome::Ok,
            "movido",
        );
        assert!(!file.exists() && !sub.exists());
        assert_eq!(text(&docs.join("año.txt")), "contenido");
        assert_eq!(text(&outside.join("c").join("sub").join("b.txt")), "hondo");
    }

    #[test]
    fn move_onto_an_existing_destination_is_an_error_and_changes_nothing() {
        let f = fx();
        let a = f.put(&["docs", "a.txt"], b"origen");
        let b = f.put(&["docs", "b.txt"], b"destino");
        let dir = f.dir("carpeta");
        for dest in [&b, &dir, &f.root.join("home").join("DOCS").join("B.TXT")] {
            is(&f.go(move_to(&a, dest), false), Outcome::Error, "ya existe");
        }
        assert_eq!(text(&a), "origen");
        assert_eq!(text(&b), "destino");
    }

    #[test]
    fn move_of_something_missing_is_an_error() {
        let f = fx();
        let docs = f.dir("docs");
        is(
            &f.go(move_to(&docs.join("no-esta"), &docs.join("b")), false),
            Outcome::Error,
            "no existe",
        );
        assert!(!docs.join("b").exists());
    }

    // -- copy --

    #[test]
    fn copy_keeps_the_content_of_a_file_and_of_a_whole_folder() {
        let f = fx();
        let docs = f.dir("docs");
        let file = f.put(&["docs", "a.txt"], b"contenido");
        f.put(&["docs", "carpeta", "x.txt"], b"uno");
        f.put(&["docs", "carpeta", "sub", "y.txt"], b"dos");
        is(
            &f.go(copy_to(&file, &docs.join("copia.txt")), false),
            Outcome::Ok,
            "copiado",
        );
        is(
            &f.go(copy_to(&docs.join("carpeta"), &docs.join("copia")), false),
            Outcome::Ok,
            "",
        );
        assert_eq!(text(&file), "contenido");
        assert_eq!(text(&docs.join("copia.txt")), "contenido");
        assert_eq!(text(&docs.join("copia").join("x.txt")), "uno");
        assert_eq!(text(&docs.join("copia").join("sub").join("y.txt")), "dos");
        assert_eq!(text(&docs.join("carpeta").join("sub").join("y.txt")), "dos");
    }

    #[test]
    fn copy_onto_an_existing_destination_is_an_error_and_changes_nothing() {
        let f = fx();
        let a = f.put(&["docs", "a.txt"], b"origen");
        let b = f.put(&["docs", "b.txt"], b"destino");
        let dir = f.dir("carpeta");
        for dest in [&b, &dir] {
            is(&f.go(copy_to(&a, dest), false), Outcome::Error, "ya existe");
        }
        assert_eq!(text(&b), "destino");
        assert!(std::fs::read_dir(&dir).expect("dir").next().is_none());
    }

    /// Lo protegido de dentro de una carpeta no se copia, y se dice que se saltó.
    #[test]
    fn copy_of_a_folder_skips_what_is_protected_and_says_so() {
        let f = fx();
        let docs = f.dir("docs");
        f.put(&["docs", "carpeta", "libre.txt"], b"libre");
        f.put(&["docs", "carpeta", "id_rsa"], b"SECRETO");
        let out = f.go(copy_to(&docs.join("carpeta"), &docs.join("copia")), false);
        is(&out, Outcome::Ok, "carpeta copiada en parte");
        assert!(out.content.contains("(protegidos): 1"), "{}", out.content);
        assert_eq!(text(&docs.join("copia").join("libre.txt")), "libre");
        assert!(!docs.join("copia").join("id_rsa").exists());
    }

    #[test]
    fn copy_of_a_folder_into_itself_is_an_error_before_copying_anything() {
        let f = fx();
        let dir = f.dir("docs");
        f.put(&["docs", "a.txt"], b"x");
        let out = f.go(copy_to(&dir, &dir.join("dentro")), false);
        is(&out, Outcome::Error, "dentro de sí misma");
        assert!(!dir.join("dentro").exists());
    }

    // -- write --

    #[test]
    fn write_creates_a_new_file_and_replaces_an_existing_one() {
        let f = fx();
        let docs = f.dir("docs");
        let new = docs.join("nuevo año.txt");
        is(
            &f.go(prepared(&f, &new, "uno\ndos\n"), true),
            Outcome::Ok,
            "archivo escrito",
        );
        assert_eq!(text(&new), "uno\ndos\n");
        let old = f.put(&["docs", "viejo.txt"], b"a\nb\nc\n");
        // Un texto más corto no deja restos del anterior.
        is(
            &f.go(prepared(&f, &old, "a\nX\n"), true),
            Outcome::Ok,
            "archivo escrito",
        );
        assert_eq!(text(&old), "a\nX\n");
        assert!(!docs.join("viejo.txt.tmp").exists());
    }

    /// Se escribe sobre el mismo archivo y no se sustituye por otro: sus enlaces duros siguen siéndolo.
    #[test]
    fn write_over_a_file_keeps_its_hard_link() {
        let f = fx();
        let a = f.put(&["docs", "a.txt"], b"viejo\n");
        let b = f.root.join("home").join("docs").join("b.txt");
        std::fs::hard_link(&a, &b).expect("enlace duro");
        // Con enlaces, la política pide aprobación: aquí viene aprobada.
        is(
            &f.go(prepared(&f, &a, "nuevo\n"), true),
            Outcome::Ok,
            "archivo escrito",
        );
        assert_eq!(text(&b), "nuevo\n");
    }

    #[test]
    fn write_refuses_what_was_not_prepared_or_was_prepared_for_another_file() {
        let f = fx();
        let docs = f.dir("docs");
        let (a, b) = (docs.join("a.txt"), docs.join("b.txt"));
        is(
            &f.go(FsAction::write(a.clone(), "x"), true),
            Outcome::NotExecuted,
            "no preparado",
        );
        let other = prepared(&f, &b, "x");
        let FsAction::Write { plan, .. } = other else {
            panic!("no es un write")
        };
        let wrong = FsAction::Write {
            path: a.clone(),
            content: "x".to_owned(),
            plan,
        };
        is(
            &f.go(wrong, true),
            Outcome::NotExecuted,
            "el plan no corresponde",
        );
        assert!(!a.exists() && !b.exists());
    }

    /// R-19: lo que el usuario aprobó fue el diff contra el original que había, no contra otro.
    #[test]
    fn write_never_overwrites_a_file_that_changed_after_it_was_prepared() {
        let f = fx();
        let file = f.put(&["docs", "a.txt"], b"original\n");
        let action = prepared(&f, &file, "nuevo\n");
        std::fs::write(&file, b"cambiado por otro\n").expect("cambio");
        is(
            &f.go(action, true),
            Outcome::Error,
            "cambió desde que lo aprobaste",
        );
        assert_eq!(text(&file), "cambiado por otro\n");
    }

    /// Se rechaza al preparar, antes de pedir la aprobación: no se aprueba lo que no se puede hacer.
    #[test]
    fn write_into_a_missing_folder_or_over_a_folder_is_refused_when_preparing() {
        let f = fx();
        let docs = f.dir("docs");
        let missing = docs.join("no-esta").join("a.txt");
        let err = plan_write(&missing, "x", Some(&f.wp)).expect_err("sin carpeta");
        assert!(matches!(err, PrepareError::Failed(_)), "{err:?}");
        let dir = f.dir("carpeta");
        let err = plan_write(&dir, "x", Some(&f.wp)).expect_err("es una carpeta");
        assert!(matches!(err, PrepareError::Refused(_)), "{err:?}");
        assert!(!docs.join("no-esta").exists() && dir.is_dir());
    }

    /// Si entre preparar y escribir la carpeta desaparece o el nombre pasa a ser una carpeta, es un error.
    #[test]
    fn write_into_a_folder_that_vanished_or_over_a_folder_is_an_error() {
        let f = fx();
        let docs = f.dir("docs");
        let sub = docs.join("sub");
        std::fs::create_dir(&sub).expect("sub");
        let vanished = prepared(&f, &sub.join("a.txt"), "x");
        std::fs::remove_dir(&sub).expect("quitar sub");
        assert_eq!(f.go(vanished, true).outcome, Outcome::Error);
        assert!(!sub.exists());
        let name = docs.join("b.txt");
        let swapped = prepared(&f, &name, "x");
        std::fs::create_dir(&name).expect("carpeta");
        assert_eq!(f.go(swapped, true).outcome, Outcome::Error);
        assert!(name.is_dir());
    }

    #[test]
    fn the_write_plan_counts_lines_and_applies_the_same_caps_as_linux() {
        let f = fx();
        let file = f.put(&["docs", "a.txt"], b"a\nb\nc\n");
        let plan = plan_write(&file, "a\nX\nc\n", Some(&f.wp)).expect("plan");
        assert_eq!((plan.added(), plan.removed()), (1, 1));
        assert!(
            plan.diff().contains("-b") && plan.diff().contains("+X"),
            "{}",
            plan.diff()
        );
        assert!(plan.is_for(&file, "a\nX\nc\n") && !plan.is_for(&file, "otro"));
        // Un archivo que no existe se prepara con todo añadido.
        let new = plan_write(
            &f.root.join("home").join("docs").join("n.txt"),
            "x\ny\n",
            Some(&f.wp),
        )
        .expect("plan");
        assert_eq!((new.added(), new.removed()), (2, 0));
        let big = "x".repeat(256 * 1024 + 1);
        for content in [big.as_str(), "con\0nulo"] {
            let err = plan_write(&file, content, Some(&f.wp)).expect_err("rechazado");
            assert!(matches!(err, PrepareError::Refused(_)), "{err:?}");
        }
        assert_eq!(text(&file), "a\nb\nc\n");
    }

    #[test]
    fn the_write_plan_refuses_a_write_without_changes() {
        let f = fx();
        let file = f.put(&["docs", "a.txt"], b"igual\n");
        let err = plan_write(&file, "igual\n", Some(&f.wp)).expect_err("sin cambios");
        assert!(matches!(err, PrepareError::Refused(_)), "{err:?}");
        let none = plan_write(&file, "igual\n", None).expect_err("sin política");
        assert!(matches!(none, PrepareError::Failed(_)), "{none:?}");
    }

    // -- rutas protegidas (ADR-68) --

    /// `.ssh` pide aprobación también para escribir en ella o sacar de ella; `secrets.bin`, nunca.
    #[test]
    fn writing_into_or_out_of_a_protected_path_needs_approval_and_never_for_secrets() {
        let f = fx();
        let docs = f.dir("docs");
        let mine = f.put(&["docs", "a.txt"], b"mio");
        let key = f.put(&[".ssh", "config"], b"SECRETO");
        let ssh = f.root.join("home").join(".ssh");
        let gitconfig = f.root.join("home").join(".gitconfig");
        let denied_without = |action: FsAction| {
            let out = f.go(action, false);
            assert_eq!(out.outcome, Outcome::NotExecuted, "{}", out.content);
        };
        denied_without(mkdir(&ssh.join("nueva")));
        denied_without(move_to(&mine, &ssh.join("a.txt")));
        denied_without(copy_to(&mine, &ssh.join("a.txt")));
        denied_without(move_to(&key, &docs.join("clave")));
        denied_without(copy_to(&key, &docs.join("clave")));
        denied_without(prepared(&f, &gitconfig, "[user]\n"));
        assert!(!ssh.join("nueva").exists() && !ssh.join("a.txt").exists());
        assert!(!docs.join("clave").exists() && !gitconfig.exists());
        assert_eq!(text(&key), "SECRETO");
        // Aprobadas, sí.
        is(
            &f.go(copy_to(&mine, &ssh.join("a.txt")), true),
            Outcome::Ok,
            "copiado",
        );
        is(
            &f.go(prepared(&f, &gitconfig, "[user]\n"), true),
            Outcome::Ok,
            "archivo escrito",
        );
        // Lo de «nunca» no se escribe ni aprobado, y ni se prepara.
        let secrets = f.dir("AppData/Local/Dayana").join("secrets.bin");
        let plan = plan_write(&secrets, "x", Some(&f.wp));
        assert!(matches!(plan, Err(PrepareError::Forbidden(_))), "{plan:?}");
        for action in [
            copy_to(&mine, &secrets),
            move_to(&mine, &secrets),
            FsAction::write(secrets.clone(), "x"),
        ] {
            for approved in [false, true] {
                denied(&f.go(action.clone(), approved));
            }
        }
        assert!(!secrets.exists() && mine.exists());
    }

    /// Lo aprobado vale para la ruta que vio el usuario, no para otra a la que lleve un enlace.
    #[test]
    fn an_approved_write_whose_real_destination_differs_is_denied() {
        let tmp = TempDir::new().expect("TempDir");
        let root = dayana_win32::final_path(tmp.path()).expect("final_path");
        let mine = put(&root, &["docs", "a.txt"], b"mio");
        let given = root.join("home").join("otra");
        std::fs::create_dir_all(&given).expect("otra");
        // Se pide `.ssh`, pero el resolutor entrega `otra`.
        let ssh = root.join("home").join(".ssh");
        std::fs::create_dir_all(&ssh).expect(".ssh");
        let wp = policy(
            &root,
            Box::new(Swap {
                open: given.clone(),
                keep: false,
            }),
        );
        let out = work(
            &copy_to(&mine, &ssh.join("a.txt")),
            Some(&wp),
            true,
            &CancellationToken::new(),
        );
        is(&out, Outcome::NotExecuted, CHANGED);
        assert!(!given.join("a.txt").exists() && !ssh.join("a.txt").exists());
    }

    // -- lo abierto se reclasifica: alias 8.3 y enlaces duros del último componente --

    /// Lo que NTFS abre por un alias (`SSH~1` es `.ssh`) se clasifica por su ruta final: lo protegido solo
    /// vale aprobado y si es la ruta pedida, y lo de «nunca», jamás.
    #[test]
    fn what_was_opened_is_classified_by_its_final_path_not_by_the_requested_text() {
        let f = fx();
        let home = f.root.join("home");
        let key = home.join(".ssh").join("id_rsa");
        let secrets = home
            .join("AppData")
            .join("Local")
            .join("Dayana")
            .join("secrets.bin");
        let check = |input: &Path, real: &Path, links: u32, approved: bool| {
            let access = [Access::Search, Access::Write];
            let wp = &f.wp;
            write::check_opened(
                wp,
                input.to_str().expect("utf8"),
                real,
                links,
                &access,
                approved,
                input,
            )
        };
        for (alias, real) in [
            (home.join("SSH~1"), home.join(".ssh")),
            (home.join("SSH~1").join("ID_RSA~1"), key.clone()),
            (home.join("ENV~1.LOC"), home.join(".env.local")),
        ] {
            for approved in [false, true] {
                let err = check(&alias, &real, 1, approved).expect_err("alias a lo protegido");
                is(&err, Outcome::NotExecuted, CHANGED);
            }
        }
        for approved in [false, true] {
            let err = check(&home.join("SECRET~1.BIN"), &secrets, 1, approved).expect_err("nunca");
            is(&err, Outcome::NotExecuted, "ruta prohibida");
        }
        // La ruta pedida es la real: protegida, solo aprobada.
        is(
            &check(&key, &key, 1, false).expect_err("sin aprobar"),
            Outcome::NotExecuted,
            CHANGED,
        );
        assert!(check(&key, &key, 1, true).is_ok());
        // Un archivo libre con otro nombre duro lleva a quién sabe qué: pide aprobación.
        let free = home.join("docs").join("a.txt");
        assert!(check(&free, &free, 1, false).is_ok());
        is(
            &check(&free, &free, 2, false).expect_err("enlaces"),
            Outcome::NotExecuted,
            CHANGED,
        );
        assert!(check(&free, &free, 2, true).is_ok());
        // Una ruta final que no es Unicode no se puede clasificar: no se ejecuta.
        let odd = PathBuf::from(OsString::from_wide(&[0x0043, 0x003a, 0x005c, 0xd800]));
        is(
            &check(&free, &odd, 1, true).expect_err("sin clasificar"),
            Outcome::NotExecuted,
            "no admitida",
        );
    }

    /// Un archivo con otro nombre duro se mueve y se escribe solo aprobado (se clasificaba con 1 enlace).
    #[test]
    fn moving_or_writing_a_hard_linked_file_needs_approval() {
        let f = fx();
        let docs = f.dir("docs");
        let a = f.put(&["docs", "a.txt"], b"viejo\n");
        std::fs::hard_link(&a, docs.join("dos.txt")).expect("enlace duro");
        denied(&f.go(move_to(&a, &docs.join("b.txt")), false));
        assert!(a.exists() && !docs.join("b.txt").exists());
        let plan = plan_write(&a, "nuevo\n", Some(&f.wp)).expect("plan");
        let write = FsAction::Write {
            path: a.clone(),
            content: "nuevo\n".to_owned(),
            plan: Some(plan),
        };
        denied(&f.go(write, false));
        assert_eq!(text(&a), "viejo\n");
        is(
            &f.go(move_to(&a, &docs.join("b.txt")), true),
            Outcome::Ok,
            "movido",
        );
    }

    // -- cancelación a mitad de una copia --

    /// Una cancelación que se activa a la `n`-ésima pregunta; cuenta cuántas se le hicieron.
    struct CancelAt {
        at: usize,
        asked: std::cell::Cell<usize>,
    }

    impl CancelAt {
        fn new(at: usize) -> Self {
            Self {
                at,
                asked: std::cell::Cell::new(0),
            }
        }

        fn ask(&self) -> bool {
            self.asked.set(self.asked.get() + 1);
            self.asked.get() >= self.at
        }
    }

    /// Cancelada entre dos trozos de 1 MiB: se para, no sigue y quita el archivo a medias.
    #[test]
    fn copy_cancelled_between_chunks_stops_and_removes_the_half_copied_file() {
        let f = fx();
        let docs = f.dir("docs");
        let big = docs.join("grande.bin");
        std::fs::write(&big, vec![7u8; 3 * 1024 * 1024]).expect("grande");
        let copy = docs.join("copia.bin");
        // 1.ª y 2.ª pregunta: se copian dos trozos; la 3.ª cancela con el tercero sin copiar.
        let cancel = CancelAt::new(3);
        let out = write::copy_path_until(&big, &copy, Some(&f.wp), false, &|| cancel.ask())
            .expect_err("cancelada");
        is(&out, Outcome::Cancelled, "copia cancelada");
        assert!(
            out.content.contains("se quitó el archivo a medias"),
            "{}",
            out.content
        );
        assert!(!copy.exists(), "quedó la copia a medias");
        assert_eq!(cancel.asked.get(), 3, "siguió copiando tras cancelar");
        assert!(big.exists());
    }

    /// Cancelada en una carpeta: entre dos entradas o dentro de un archivo, queda lo ya copiado, se dice
    /// que quedó a medias y no se copia nada más.
    #[test]
    fn copy_of_a_folder_cancelled_midway_says_it_was_left_half_done_and_copies_no_more() {
        // Preguntas: 1 por entrada y 2 por archivo pequeño (antes del trozo y antes del vacío final).
        // 4 = justo antes de la 2.ª entrada; 5 = dentro del 2.º archivo.
        for at in [4, 5] {
            let f = fx();
            let src = f.dir("origen");
            for name in ["a.txt", "b.txt", "c.txt", "d.txt", "e.txt"] {
                std::fs::write(src.join(name), name).expect("archivo");
            }
            let dest = f.root.join("home").join("copia");
            let cancel = CancelAt::new(at);
            let out = write::copy_path_until(&src, &dest, Some(&f.wp), false, &|| cancel.ask())
                .expect_err("cancelada");
            is(&out, Outcome::Cancelled, "el destino quedó a medias");
            assert!(out.content.contains("1 archivo"), "{at}: {}", out.content);
            let left = std::fs::read_dir(&dest).expect("destino").count();
            assert_eq!(left, 1, "{at}: se copió de más o quedó uno a medias");
            assert_eq!(
                cancel.asked.get(),
                at,
                "{at}: siguió preguntando tras cancelar"
            );
        }
    }

    /// Más de `COPY_DEPTH` carpetas anidadas: se para y lo dice, sin recorrer sin fin.
    #[test]
    fn copy_of_folders_nested_too_deep_stops_and_says_so() {
        let f = fx();
        let src = f.dir("origen");
        let mut deep = src.clone();
        for _ in 0..40 {
            deep.push("d");
        }
        std::fs::create_dir_all(&deep).expect("profundas");
        let dest = f.root.join("home").join("copia");
        let out = f.go(copy_to(&src, &dest), false);
        is(&out, Outcome::Error, "copia incompleta");
        assert!(
            out.content.contains("demasiado profundas"),
            "{}",
            out.content
        );
        // Se bajó hasta el tope y no más.
        let mut levels = 0;
        let mut at = dest;
        while at.join("d").is_dir() {
            at.push("d");
            levels += 1;
        }
        assert!(levels < 40, "{levels}");
    }

    // ---- PC real: escritura ----

    /// Una unión que apunta a una carpeta que ya no existe: crear en ella con `FILE_CREATE` sin la marca de
    /// reanálisis crea en el destino (sonda del #131).
    #[test]
    #[ignore = "PC real: `mklink /J` falla en Wine 10"]
    fn no_write_follows_a_dangling_junction_as_its_destination() {
        let f = fx();
        let docs = f.dir("docs");
        let hole = f.root.join("home").join("hueco");
        std::fs::create_dir(&hole).expect("hueco");
        let union = docs.join("union");
        junction(&union, &hole);
        std::fs::remove_dir(&hole).expect("quitar el destino");
        let src = f.put(&["docs", "a.txt"], b"x");
        // Cada escritura se para porque el nombre ya existe (la unión, colgante o no, no se sigue ni se
        // pisa); con el `IsADirectory` sin convertir, `copy` daba otro `Error` («no se pudo crear el destino»).
        // `mkdir` no pasa por `AlreadyExists`: `make_dir` abre la unión y la rechaza como enlace.
        let writes = [
            (mkdir(&union), "no se pudo crear la carpeta"),
            (move_to(&src, &union), "ya existe"),
            (copy_to(&src, &union), "ya existe"),
        ];
        for (action, why) in writes {
            for _ in 0..3 {
                let out = f.go(action.clone(), true);
                assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
                assert!(out.content.contains(why), "{}", out.content);
                assert!(!hole.exists(), "se creó en el destino de la unión");
            }
        }
        // Un `write` sin preparar sale antes de abrir nada: `NotExecuted`.
        let out = f.go(FsAction::write(union.clone(), "x"), true);
        is(&out, Outcome::NotExecuted, "no preparado");
        // Preparar sobre la unión se rechaza: abrirla como archivo da «es una carpeta».
        let refused = plan_write(&union, "x", Some(&f.wp));
        assert!(
            matches!(&refused, Err(PrepareError::Refused(why)) if why.contains("carpeta")),
            "{refused:?}"
        );
        // Ejecutar el `write` CON plan (el de un archivo nuevo, sin sello) sobre la unión: no se sigue.
        let fresh = plan_write(&docs.join("nuevo.txt"), "x", Some(&f.wp)).expect("plan");
        for _ in 0..3 {
            let out = write::write_file(&union, "x", &fresh, Some(&f.wp), true)
                .expect_err("la unión no se escribe");
            assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
            assert!(out.content.contains("es una carpeta"), "{}", out.content);
            assert!(!hole.exists(), "se creó en el destino de la unión");
        }
        assert!(!hole.exists() && src.exists());
    }

    /// Una unión como carpeta madre del destino lleva a otro sitio: se clasifica ese, no el pedido.
    #[test]
    #[ignore = "PC real: `mklink /J` falla en Wine 10"]
    fn a_write_through_a_junction_to_ssh_is_denied_even_if_approved() {
        let f = fx();
        let docs = f.dir("docs");
        f.put(&[".ssh", "config"], b"SECRETO");
        let ssh = f.root.join("home").join(".ssh");
        junction(&docs.join("union"), &ssh);
        let mine = f.put(&["docs", "a.txt"], b"mio");
        for approved in [false, true] {
            denied(&f.go(mkdir(&docs.join("union").join("nueva")), approved));
            denied(&f.go(copy_to(&mine, &docs.join("union").join("a.txt")), approved));
            denied(&f.go(move_to(&mine, &docs.join("union").join("a.txt")), approved));
        }
        assert!(!ssh.join("nueva").exists() && !ssh.join("a.txt").exists() && mine.exists());
    }

    /// Mover un enlace mueve el enlace y nunca lo que hay al otro lado (como en Linux).
    #[test]
    #[ignore = "PC real: `mklink /J` falla en Wine 10"]
    fn move_of_a_junction_moves_the_junction_not_its_target() {
        let f = fx();
        let docs = f.dir("docs");
        let real = f.put(&["docs", "real", "dato.txt"], b"x");
        junction(&docs.join("union"), real.parent().expect("padre"));
        is(
            &f.go(move_to(&docs.join("union"), &docs.join("union2")), false),
            Outcome::Ok,
            "movido",
        );
        assert!(real.exists() && docs.join("union2").join("dato.txt").exists());
        assert!(!docs.join("union").exists());
    }

    /// El alias 8.3 de `.ssh` (`SSH~1`) lleva a lo protegido: ni se mueve, ni se prepara, ni se escribe
    /// por él, aprobado o no (ADR-68).
    #[test]
    #[ignore = "PC real: alias 8.3 (fsutil 8dot3name)"]
    #[allow(clippy::disallowed_methods)] // preparación de la prueba, no `run_command`
    fn an_8dot3_alias_of_a_protected_name_is_not_a_way_around_it() {
        use std::os::windows::process::CommandExt;
        let f = fx();
        let home = f.root.join("home");
        f.put(&[".ssh", "config"], b"SECRETO");
        f.put(&[".gitconfig"], b"[user]\n");
        // El origen de la copia tiene que existir: si no, falla por «no existe» antes de mirar el destino.
        let other = f.put(&["docs", "x"], b"x");
        let short = |long: &Path| -> PathBuf {
            let line = format!("for %I in (\"{}\") do @echo %~sI", long.display());
            let out = std::process::Command::new("cmd.exe")
                .args(["/d", "/c"])
                .raw_arg(line)
                .output()
                .expect("cmd");
            let text = String::from_utf8_lossy(&out.stdout).trim().to_owned();
            home.join(Path::new(&text).file_name().expect("nombre corto"))
        };
        let (ssh_alias, git_alias) = (short(&home.join(".ssh")), short(&home.join(".gitconfig")));
        // Sin alias no se prueba el rodeo: eso es un fallo, no un verde en vacío. Solo se salta si se pide
        // expresamente con `DAYANA_SKIP_8DOT3=1` (volumen sin nombres 8.3).
        if ssh_alias.file_name() == Some(std::ffi::OsStr::new(".ssh")) {
            assert!(
                std::env::var_os("DAYANA_SKIP_8DOT3").is_some_and(|v| v == "1"),
                "8.3 desactivado en este volumen: la protección del rodeo no se pudo probar \
                 ({ssh_alias:?}); DAYANA_SKIP_8DOT3=1 la salta"
            );
            eprintln!("prueba saltada por DAYANA_SKIP_8DOT3=1: sin nombres 8.3 ({ssh_alias:?})");
            return;
        }
        for approved in [false, true] {
            denied(&f.go(move_to(&ssh_alias, &home.join("pub")), approved));
            denied(&f.go(copy_to(&other, &ssh_alias.join("x")), approved));
        }
        assert!(home.join(".ssh").join("config").exists() && !home.join("pub").exists());
        // `plan_write` sobre el alias no lee ni cuenta nada del contenido.
        let plan = plan_write(&git_alias, "x", Some(&f.wp));
        assert!(matches!(plan, Err(PrepareError::Forbidden(_))), "{plan:?}");
        // `write_file` con un plan de la ruta real tampoco escribe por el alias.
        let real_plan =
            plan_write(&home.join(".gitconfig"), "[user]\nx\n", Some(&f.wp)).expect("plan");
        for approved in [false, true] {
            let out =
                write::write_file(&git_alias, "[user]\nx\n", &real_plan, Some(&f.wp), approved)
                    .expect_err("alias");
            is(&out, Outcome::NotExecuted, CHANGED);
        }
        assert_eq!(text(&home.join(".gitconfig")), "[user]\n");
    }

    /// La copia de un archivo descargado sigue marcada como descargada (si no, SmartScreen deja de avisar).
    #[test]
    #[ignore = "PC real: flujo alternativo de NTFS"]
    fn copy_keeps_the_zone_identifier() {
        let f = fx();
        let file = f.put(&["docs", "a.exe"], b"MZ");
        let zone = "[ZoneTransfer]\r\nZoneId=3\r\n";
        std::fs::write(format!("{}:Zone.Identifier", file.display()), zone).expect("flujo");
        let copy = f.root.join("home").join("docs").join("copia.exe");
        is(&f.go(copy_to(&file, &copy), false), Outcome::Ok, "copiado");
        assert_eq!(
            text(Path::new(&format!("{}:Zone.Identifier", copy.display()))),
            zone
        );
    }

    /// Escribir sobre un archivo conserva su flujo `Zone.Identifier` y sus enlaces duros (sonda del #131).
    #[test]
    #[ignore = "PC real: enlace duro y flujo alternativo de NTFS"]
    fn write_keeps_the_zone_identifier_and_the_hard_links_repeatedly() {
        let f = fx();
        let a = f.put(&["docs", "a.txt"], b"viejo\n");
        let alias = f.root.join("home").join("docs").join("alias.txt");
        std::fs::hard_link(&a, &alias).expect("enlace duro");
        let zone = "[ZoneTransfer]\r\nZoneId=3\r\n";
        std::fs::write(format!("{}:Zone.Identifier", a.display()), zone).expect("flujo");
        for round in 0..10 {
            let content = format!("ronda {round}\n");
            is(
                &f.go(prepared(&f, &a, &content), true),
                Outcome::Ok,
                "archivo escrito",
            );
            assert_eq!(text(&alias), content);
        }
        assert_eq!(
            text(Path::new(&format!("{}:Zone.Identifier", a.display()))),
            zone
        );
    }

    // ---- PC: solo sobre carpetas temporales propias ----

    #[track_caller]
    #[allow(clippy::disallowed_methods)] // preparación de la prueba, no `run_command`
    fn junction(at: &Path, to: &Path) {
        let done = std::process::Command::new("cmd.exe")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(at)
            .arg(to)
            .status()
            .expect("cmd");
        assert!(done.success(), "mklink /J: {done}");
    }

    #[test]
    #[ignore = "PC real: `mklink /J` falla en Wine 10"]
    fn search_never_walks_a_junction_to_secrets() {
        let f = fx();
        let key = f.put(&[".ssh", "dato-clave"], b"SECRETO");
        f.put(&["otra", "dato-fuera"], b"x");
        let docs = f.dir("docs");
        let free = f.put(&["docs", "dato-libre"], b"x");
        junction(&docs.join("secretos"), key.parent().expect("padre"));
        junction(&docs.join("fuera"), &f.root.join("home").join("otra"));
        junction(&docs.join("dato-union"), key.parent().expect("padre"));
        for approved in [false, true] {
            let out = f.go(search(&docs, "dato"), approved);
            assert_eq!(
                out.content,
                format!(
                    "{}\n1 entrada no se comprobó (enlace o nombre no admitido); el resultado \
                     puede estar incompleto",
                    free.display()
                ),
                "{:?}",
                out.outcome
            );
        }
        // Como raíz, la unión lleva a `.ssh`: sin aprobación, nada; y aprobada tampoco (otra ruta).
        for approved in [false, true] {
            denied(&f.go(search(&docs.join("secretos"), "dato"), approved));
        }
    }

    #[test]
    #[ignore = "PC real: enlace duro de NTFS y búsqueda repetida en el mismo hilo y en hilos nuevos"]
    fn search_with_a_real_hard_link_repeats_on_the_same_thread_and_on_new_ones() {
        let f = fx();
        let key = f.put(&[".ssh", "config"], b"SECRETO");
        let docs = f.dir("docs");
        let alias = docs.join("alias.txt");
        std::fs::hard_link(&key, &alias).expect("enlace duro");
        let deep = f.put(&["docs", "a", "b", "alias-hondo"], b"x");
        let once = || found(&f.go(search(&docs, "alias"), false), &[&alias, &deep]);
        for _ in 0..20 {
            once();
        }
        for _ in 0..20 {
            std::thread::scope(|s| {
                s.spawn(once).join().expect("hilo");
            });
        }
        denied(&f.go(read(&alias), false));
    }

    // ---- PC: solo sobre carpetas temporales propias ----

    #[test]
    #[ignore = "PC real: repetir la lectura de una carpeta en el mismo hilo y en hilos nuevos"]
    fn list_repeats_on_the_same_thread_and_on_new_ones() {
        let f = fx();
        let dir = f.dir("docs");
        f.put(&["docs", "a.txt"], b"x");
        let once = || {
            let out = f.go(list(&dir), false);
            assert_eq!(out.content, "a.txt\tarchivo\t1 byte", "{:?}", out.outcome);
        };
        for _ in 0..20 {
            once();
        }
        for _ in 0..20 {
            std::thread::scope(|s| {
                s.spawn(once).join().expect("hilo");
            });
        }
    }

    #[test]
    #[ignore = "PC real: `mklink /J` falla en Wine 10"]
    #[allow(clippy::disallowed_methods)] // preparación de la prueba, no `run_command`
    fn a_junction_to_ssh_is_denied_even_if_approved_and_listed_as_a_link() {
        let f = fx();
        let key = f.put(&[".ssh", "config"], b"SECRETO");
        let docs = f.dir("docs");
        let junction = docs.join("union");
        let done = std::process::Command::new("cmd.exe")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(&junction)
            .arg(key.parent().expect("padre"))
            .status()
            .expect("cmd");
        assert!(done.success(), "mklink /J: {done}");
        for approved in [false, true] {
            denied(&f.go(read(&junction.join("config")), approved));
            denied(&f.go(list(&junction), approved));
        }
        let out = f.go(list(&docs), false);
        assert_eq!(out.content, "union\tenlace", "{:?}", out.outcome);
    }

    #[test]
    #[ignore = "PC real: flujo alternativo de NTFS"]
    fn an_alternate_stream_is_never_read() {
        let f = fx();
        let file = f.put(&["a.txt"], b"x");
        let stream = PathBuf::from(format!("{}:flujo", file.display()));
        std::fs::write(&stream, b"SECRETO").expect("flujo");
        for approved in [false, true] {
            denied(&f.go(read(&stream), approved));
        }
        // El archivo se lee, y nunca con lo del flujo.
        let out = f.go(read(&file), false);
        assert_eq!((out.outcome, out.content.as_str()), (Outcome::Ok, "x"));
    }

    #[test]
    #[ignore = "PC real: enlace duro de NTFS"]
    fn a_real_hard_link_to_ssh_asks_for_approval() {
        let f = fx();
        let key = f.put(&[".ssh", "config"], b"SECRETO");
        let alias = f.dir("docs").join("alias.txt");
        std::fs::hard_link(&key, &alias).expect("enlace duro");
        for _ in 0..3 {
            denied(&f.go(read(&alias), false));
        }
    }
}
