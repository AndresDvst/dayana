//! `fs.list` y `fs.read` en Windows (#131; RF-05, ADR-68 M2): la ruta se abre UNA vez con el resolutor
//! de la política, se clasifica lo abierto y se lee o se recorre con ese mismo *handle*; nunca se vuelve
//! a abrir por la ruta (TOCTOU). `search`, `mkdir`, `move`, `copy` y `write` todavía no se ejecutan.

use super::text::{CHANGED, Listing, NOT_TEXT, TextError, bytes, clean, io_fail, read_text};
use crate::exec::{ToolOutput, unavailable};
use crate::policy::paths::{Access, Protection};
use crate::policy::windows::paths::{norm, protection_windows};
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

const NO_POLICY: &str = "la política de Windows no está cargada; no se ejecutó";
const UNCHECKED: &str = "no se pudo comprobar la ruta";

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
    let (action, stop) = (action.clone(), cancel.clone());
    let job = move || work(&action, wiring::get(), approved, &stop);
    // Solo lecturas: al cancelar no hay nada que esperar.
    match blocking(job, cancel, Duration::ZERO).await {
        Ok(out) => out,
        Err(Halted::Cancelled) => done(Outcome::Cancelled, CANCELLED),
        Err(Halted::Failed(e)) => {
            tracing::error!("fs: falló la tarea de disco: {e}");
            done(Outcome::Error, "no se pudo completar")
        }
    }
}

fn work(
    action: &FsAction,
    wp: Option<&WinPolicy>,
    approved: bool,
    cancel: &CancellationToken,
) -> ToolOutput {
    let result = match action {
        FsAction::Read { path } => read(path, wp, approved),
        FsAction::List { path } => list(path, wp, approved, cancel),
        FsAction::Search { .. }
        | FsAction::Mkdir { .. }
        | FsAction::Move { .. }
        | FsAction::Copy { .. }
        | FsAction::Write { .. }
        | FsAction::Trash { .. } => Err(unavailable()),
    };
    match result {
        Ok(content) => done(Outcome::Ok, content),
        Err(out) => out,
    }
}

/// Abre `path` con el resolutor y comprueba que lo abierto puede usarse con `access`. Devuelve el
/// *handle* (con el que hay que leer) y la ruta final. Sin política, falla cerrado.
fn open_checked(
    path: &Path,
    access: Access,
    wp: Option<&WinPolicy>,
    approved: bool,
) -> Result<(File, PathBuf), ToolOutput> {
    let Some(wp) = wp else {
        tracing::error!("fs: la política de Windows no está cargada");
        return Err(done(Outcome::NotExecuted, NO_POLICY));
    };
    // El texto decide antes de abrir: abrir una UNC conecta por SMB y filtra NTLM.
    let Some(input) = openable(path) else {
        tracing::warn!(?path, "fs: ruta no admitida");
        return Err(done(
            Outcome::NotExecuted,
            "ruta no admitida; no se ejecutó",
        ));
    };
    let resolved = wp.resolver().resolve(input).map_err(|e| {
        if e.kind() == io::ErrorKind::NotFound {
            tracing::debug!(?path, error = %e, "fs: no existe");
            done(Outcome::Error, "no existe")
        } else {
            tracing::warn!(?path, error = %e, "fs: no se pudo abrir");
            done(Outcome::NotExecuted, format!("{UNCHECKED}; no se ejecutó"))
        }
    })?;
    match protection_windows(input, &resolved, access, wp.kf(), wp.paths()) {
        Protection::Free => {}
        // La aprobación vale para la ruta que vio el usuario, no para otra a la que lleve un enlace.
        Protection::Confirm if approved && norm(&resolved.final_path) == norm(input) => {}
        Protection::Confirm => {
            tracing::warn!(?path, real = ?resolved.final_path, "fs: lo abierto no es lo que se autorizó");
            return Err(done(Outcome::NotExecuted, CHANGED));
        }
        Protection::Never => {
            tracing::warn!(?path, real = ?resolved.final_path, "fs: ruta prohibida");
            return Err(done(Outcome::NotExecuted, "ruta prohibida; no se ejecutó"));
        }
    }
    // Sin *handle* no se reabre por la ruta (TOCTOU).
    let Some(handle) = resolved.handle else {
        tracing::error!(?path, "fs: el resolutor no dio un handle");
        return Err(done(Outcome::Error, UNCHECKED));
    };
    Ok((handle, PathBuf::from(resolved.final_path)))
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

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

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
        for action in [read(&file), list(&f.root)] {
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
            for action in [read(input), list(input)] {
                denied(&f.go(action, true));
            }
        }
    }

    #[test]
    fn what_is_not_read_or_list_still_does_not_run() {
        let f = fx_with(|_| Box::new(Forbidden));
        let a = f.root.join("a");
        let b = f.root.join("b");
        for action in [
            FsAction::Search {
                path: a.clone(),
                query: "x".to_owned(),
            },
            FsAction::Mkdir { path: a.clone() },
            FsAction::Move {
                path: a.clone(),
                dest: b.clone(),
            },
            FsAction::Copy {
                path: a.clone(),
                dest: b.clone(),
            },
            FsAction::write(a.clone(), "x"),
            FsAction::Trash { path: a.clone() },
        ] {
            let out = f.go(action, true);
            is(&out, Outcome::NotExecuted, "no se ejecutó");
        }
        assert!(!a.exists() && !b.exists());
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
