//! `fs{search, read, list}` (RF-07.2, D-14, CC-09.9): herramientas de solo lectura de archivos.
//!
//! - La ruta se abre primero con `O_PATH`, que no abre de verdad el objeto: sin efectos sobre un
//!   dispositivo ni una FIFO. Sigue los enlaces.
//! - La ruta real de ese descriptor (`/proc/self/fd/N`) se clasifica otra vez con `protection`
//!   (TOCTOU, G2 de U02): `Never` se niega siempre, y `Confirm` solo vale si se aprobó esa misma
//!   ruta. Después se mira el tipo y, solo si todo vale, se reabre el mismo objeto por
//!   `/proc/self/fd/N` para leerlo.
//! - `search` baja con `openat` sobre el descriptor del padre, sin seguir enlaces, y salta todo lo
//!   que no sea `Free`.
//! - Todo el disco va en `spawn_blocking`. Al modelo, textos fijos; el detalle, a `tracing`.

use crate::exec::ToolOutput;
use crate::policy::Authorized;
use crate::policy::paths::{Access, Protection, protection};
use crate::policy::risk::{PolicyEnv, Risk};
use crate::tools::{Action, FsAction};
use dayana_common::db::Outcome;
use dayana_common::is_control_or_bidi;
use rustix::fs::{AtFlags, CWD, Dir, FileType, Mode, OFlags, Stat, fstat, openat, statat};
use rustix::io::Errno;
use std::collections::BinaryHeap;
use std::ffi::OsStr;
use std::fmt::Display;
use std::fs::File;
use std::io::Read;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use tokio_util::sync::CancellationToken;

/// Lo más que se lee de un archivo.
const READ_CAP: usize = 8 * 1024;
/// Entradas que muestra `list`.
const LIST_CAP: usize = 200;
/// Resultados de `search`.
const SEARCH_HITS: usize = 50;
/// Niveles que baja `search`; los hijos directos de la raíz son el nivel 1.
const SEARCH_DEPTH: usize = 5;
/// Entradas que miran `search` y `list` como mucho: `~` o una carpeta pueden tener millones.
const MAX_VISITED: usize = 10_000;

/// Para leer lo ya comprobado. `NONBLOCK`: una FIFO no espera a quien escriba. `NOCTTY`: una
/// terminal no pasa a ser la terminal de control del demonio.
const REOPEN: OFlags = OFlags::RDONLY
    .union(OFlags::NONBLOCK)
    .union(OFlags::NOCTTY)
    .union(OFlags::CLOEXEC);
/// Al bajar en `search`: sin seguir enlaces y solo carpetas, así un enlace o un archivo no se abren.
const SUBDIR: OFlags = REOPEN.union(OFlags::NOFOLLOW).union(OFlags::DIRECTORY);

const CHANGED: &str = "la ruta cambió o es protegida; no se leyó nada. Vuelve a pedirlo";
const NOT_TEXT: &str = "no es texto (UTF-8 sin bytes nulos); no se leyó";
const CANCELLED: &str = "[cancelado]";

/// Lo que el trabajo de disco necesita de la `Authorized`, con dueño para `spawn_blocking`.
struct Ctx {
    env: PolicyEnv,
    /// Se aprobó una acción `Confirm`: lo protegido, nunca lo prohibido, puede abrirse.
    approved: bool,
    cancel: CancellationToken,
}

/// Ejecuta una acción `fs` ya autorizada.
pub async fn run(a: &Authorized, cancel: &CancellationToken) -> ToolOutput {
    let Action::Fs(action) = a.action() else {
        tracing::error!(action = ?a.action(), "fs: la acción autorizada no es de archivos");
        return done(
            Outcome::NotExecuted,
            "no es una acción de archivos; no se ejecutó",
        );
    };
    if cancel.is_cancelled() {
        return done(Outcome::Cancelled, CANCELLED);
    }
    let (action, ctx) = (
        action.clone(),
        Ctx {
            env: a.env().clone(),
            approved: matches!((a.risk(), a.approval()), (Risk::Confirm(_), Some(_))),
            cancel: cancel.clone(),
        },
    );
    let job = tokio::task::spawn_blocking(move || work(action, &ctx));
    // Un montaje de red o FUSE puede colgar la llamada al sistema: se responde sin esperarla.
    // shortcut: al cancelar, el hilo bloqueado sigue hasta que el disco responda y su resultado se descarta; un hilo propio con tope si llegan a acumularse
    tokio::select! {
        joined = job => match joined {
            Ok(out) => out,
            Err(e) => {
                tracing::error!("fs: falló la tarea de disco: {e}");
                done(Outcome::Error, "no se pudo completar; no se leyó nada")
            }
        },
        () = cancel.cancelled() => done(Outcome::Cancelled, CANCELLED),
    }
}

fn work(action: FsAction, ctx: &Ctx) -> ToolOutput {
    let result = match action {
        FsAction::Search { path, query } => search(&path, &query, ctx),
        FsAction::Read { path } => read(&path, ctx),
        FsAction::List { path } => list(&path, ctx),
        // Escrituras: llegan en F2-U09 y F2-U10.
        FsAction::Mkdir { .. }
        | FsAction::Move { .. }
        | FsAction::Copy { .. }
        | FsAction::Write { .. }
        | FsAction::Trash { .. } => Err(done(Outcome::NotExecuted, "todavía no disponible")),
    };
    match result {
        Ok(content) => done(Outcome::Ok, content),
        Err(out) => out,
    }
}

fn read(path: &Path, ctx: &Ctx) -> Result<String, ToolOutput> {
    let (fd, st, _) = open_checked(path, Access::Read, FileType::RegularFile, ctx)?;
    let file = File::from(fd);
    // Un byte más que el tope: así se sabe si queda algo aunque el `fstat` diga 0 (procfs) o
    // esté desfasado (un log que crece).
    let mut buf = Vec::with_capacity(READ_CAP + 1);
    (&file)
        .take(READ_CAP as u64 + 1)
        .read_to_end(&mut buf)
        .map_err(io_fail(path, "no se pudo leer"))?;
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
        Err(_) => return Err(done(Outcome::Error, NOT_TEXT)),
    };
    buf.truncate(len);
    let mut text = String::from_utf8(buf).map_err(|_| done(Outcome::Error, NOT_TEXT))?;
    if text.contains('\0') {
        return Err(done(Outcome::Error, NOT_TEXT));
    }
    if more {
        text.push_str(&tail(st.st_size, len));
    }
    Ok(text)
}

/// La cola de un `read` cortado por el tope, con `kept` bytes mostrados de un archivo que el `fstat`
/// dice que mide `size`.
fn tail(size: i64, kept: usize) -> String {
    // Se leyó un byte más allá del tope: un tamaño que no llega ahí está desfasado.
    if size <= READ_CAP as i64 {
        return "\n(quedan más datos sin leer)".to_owned();
    }
    let rest = size.saturating_sub(kept as i64);
    let verb = if rest == 1 { "queda" } else { "quedan" };
    format!("\n({verb} {} sin leer)", bytes(rest))
}

fn list(path: &Path, ctx: &Ctx) -> Result<String, ToolOutput> {
    let (fd, _, _) = open_checked(path, Access::Read, FileType::Directory, ctx)?;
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

fn search(path: &Path, query: &str, ctx: &Ctx) -> Result<String, ToolOutput> {
    let (fd, _, root) = open_checked(path, Access::Search, FileType::Directory, ctx)?;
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

/// Abre `path`, que debe ser de tipo `want`, y comprueba que lo abierto de verdad puede usarse con
/// `access`: entre autorizar y abrir, la ruta o una carpeta intermedia pudo pasar a ser un enlace.
/// Devuelve el descriptor para leer, su `fstat` y la ruta real.
fn open_checked(
    path: &Path,
    access: Access,
    want: FileType,
    ctx: &Ctx,
) -> Result<(OwnedFd, Stat, PathBuf), ToolOutput> {
    let handle = openat(CWD, path, OFlags::PATH | OFlags::CLOEXEC, Mode::empty())
        .map_err(|e| open_error(path, e))?;
    let magic = format!("/proc/self/fd/{}", handle.as_raw_fd());
    let real = std::fs::read_link(&magic).map_err(io_fail(path, "no se pudo comprobar la ruta"))?;
    let p = protection(&real, access, &ctx.env);
    if !real_allowed(path, &real, p, ctx.approved) {
        tracing::warn!(?path, ?real, "fs: lo abierto no es lo que se autorizó");
        return Err(done(Outcome::NotExecuted, CHANGED));
    }
    // El tipo, después: de lo protegido no se le cuenta ni eso al modelo.
    let st = fstat(&handle).map_err(io_fail(path, "no se pudo leer"))?;
    let kind = FileType::from_raw_mode(st.st_mode);
    if kind != want {
        let text = match (want, kind) {
            (FileType::RegularFile, FileType::Directory) => "es una carpeta",
            (FileType::RegularFile, _) => "no es un archivo normal",
            _ => "no es una carpeta",
        };
        return Err(done(Outcome::Error, text));
    }
    let flags = if want == FileType::Directory {
        REOPEN.union(OFlags::DIRECTORY)
    } else {
        REOPEN
    };
    // Por el descriptor y no por la ruta: se abre el mismo objeto que se acaba de comprobar.
    let fd = openat(CWD, &magic, flags, Mode::empty()).map_err(|e| open_error(path, e))?;
    Ok((fd, st, real))
}

/// Si lo abierto, cuya ruta real es `real` con protección `p`, puede leerse para una acción sobre
/// `requested`.
fn real_allowed(requested: &Path, real: &Path, p: Protection, approved: bool) -> bool {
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

fn open_error(path: &Path, e: Errno) -> ToolOutput {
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
fn io_fail<E: Display>(path: &Path, text: &'static str) -> impl FnOnce(E) -> ToolOutput {
    move |e| {
        tracing::warn!(?path, error = %e, "fs: {text}");
        done(Outcome::Error, text)
    }
}

/// Un nombre de archivo para el modelo: el control y el bidi engañan al mostrarse (U+FFFD).
fn clean(text: &str) -> String {
    text.chars()
        .map(|c| if is_control_or_bidi(c) { '\u{FFFD}' } else { c })
        .collect()
}

fn bytes(n: i64) -> String {
    if n == 1 {
        "1 byte".to_owned()
    } else {
        format!("{n} bytes")
    }
}

fn done(outcome: Outcome, content: impl Into<String>) -> ToolOutput {
    ToolOutput {
        content: content.into(),
        outcome,
        exit_code: None,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

    use super::*;
    use crate::policy::approval::{ApprovalId, ApprovedBy, Decision};
    use crate::policy::authorize;
    use crate::policy::risk::PolicyEnv;
    use rustix::fs::{CWD, FileType, Mode, mknodat};
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::path::{Path, PathBuf};
    use std::time::Duration;
    use tempfile::TempDir;

    /// Un `home` de mentira. Nada fuera del `TempDir`.
    struct Fx {
        _tmp: TempDir,
        env: PolicyEnv,
    }

    fn fx() -> Fx {
        let tmp = TempDir::new().expect("TempDir");
        let env = PolicyEnv {
            home: tmp.path().to_path_buf(),
            uid: 1000,
            daemon_pid: 4242,
            tainted: false,
        };
        Fx { _tmp: tmp, env }
    }

    impl Fx {
        fn h(&self, rel: &str) -> PathBuf {
            self.env.home.join(rel)
        }

        fn dir(&self, rel: &str) -> PathBuf {
            let p = self.h(rel);
            fs::create_dir_all(&p).expect("crear carpeta");
            p
        }

        fn file(&self, rel: &str, content: impl AsRef<[u8]>) -> PathBuf {
            let p = self.h(rel);
            fs::create_dir_all(p.parent().expect("padre")).expect("crear padre");
            fs::write(&p, content).expect("crear archivo");
            p
        }
    }

    fn approval() -> Option<Decision> {
        Some(Decision::Approved {
            id: ApprovalId::new(1).expect("1 no es 0"),
            by: ApprovedBy::Window,
        })
    }

    /// Autoriza sin aprobación (riesgo `Allow`).
    fn allow(fx: &Fx, action: FsAction) -> Authorized {
        authorize(Action::Fs(action), &fx.env, None).expect("debía ser Allow")
    }

    /// Autoriza con una aprobación (riesgo `Confirm`).
    fn confirmed(fx: &Fx, action: FsAction) -> Authorized {
        authorize(Action::Fs(action), &fx.env, approval()).expect("debía autorizarse")
    }

    async fn go(a: Authorized) -> ToolOutput {
        run(&a, &CancellationToken::new()).await
    }

    fn search(path: &Path, query: &str) -> FsAction {
        FsAction::Search {
            path: path.to_path_buf(),
            query: query.to_owned(),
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

    /// Las líneas de resultado de `search`: rutas absolutas.
    fn hits(out: &ToolOutput) -> Vec<&str> {
        out.content.lines().filter(|l| l.starts_with('/')).collect()
    }

    /// La última línea que no es una ruta (el aviso de tope), si hay.
    fn notice(out: &ToolOutput) -> Option<&str> {
        out.content.lines().rfind(|l| !l.starts_with('/'))
    }

    // ---- search ----

    #[tokio::test]
    async fn search_matches_without_case_and_returns_absolute_paths() {
        let fx = fx();
        let root = fx.dir("docs");
        let hit = fx.file("docs/sub/Informe-Final.TXT", "x");
        fx.file("docs/otro.txt", "x");
        let out = go(allow(&fx, search(&root, "informe"))).await;
        assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
        assert_eq!(hits(&out), [hit.to_str().expect("utf8")]);
        assert_eq!(notice(&out), None, "sin tope no hay aviso: {}", out.content);
    }

    #[tokio::test]
    async fn search_matches_unicode_case_insensitively() {
        let fx = fx();
        let root = fx.dir("docs");
        fx.file("docs/ÁRBOL.txt", "x");
        let out = go(allow(&fx, search(&root, "árbol"))).await;
        assert_eq!(hits(&out).len(), 1, "{}", out.content);
    }

    #[tokio::test]
    async fn search_goes_down_five_levels_and_no_further() {
        let fx = fx();
        let root = fx.dir("docs");
        // Lo que está directamente en la raíz es el nivel 1.
        for (level, rel) in [
            (1, "hit1"),
            (2, "a/hit2"),
            (3, "a/b/hit3"),
            (4, "a/b/c/hit4"),
            (5, "a/b/c/d/hit5"),
            (6, "a/b/c/d/e/hit6"),
        ] {
            fx.file(&format!("docs/{rel}"), format!("n{level}"));
        }
        let out = go(allow(&fx, search(&root, "hit"))).await;
        let found = hits(&out);
        for n in 1..=5 {
            assert!(found.iter().any(|l| l.ends_with(&format!("hit{n}"))), "{n}");
        }
        assert!(!found.iter().any(|l| l.ends_with("hit6")), "{found:?}");
        assert_eq!(
            notice(&out),
            Some("(no se bajó de 5 niveles)"),
            "{}",
            out.content
        );
    }

    #[tokio::test]
    async fn search_stops_at_50_results_and_says_so() {
        let fx = fx();
        let root = fx.dir("docs");
        for i in 0..60 {
            fx.file(&format!("docs/m{i:02}.txt"), "x");
        }
        let out = go(allow(&fx, search(&root, "m"))).await;
        assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
        assert_eq!(hits(&out).len(), 50, "{}", out.content);
        let last = notice(&out).expect("línea final de tope");
        assert!(last.contains("50"), "{last}");
        assert_eq!(out.content.lines().last(), Some(last), "va al final");
    }

    #[tokio::test]
    async fn search_stops_after_10000_visited_entries_and_says_so() {
        let fx = fx();
        let root = fx.dir("docs");
        for i in 0..10_050 {
            fx.file(&format!("docs/n{i}"), "");
        }
        let out = go(allow(&fx, search(&root, "zzz-no-existe"))).await;
        assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
        assert!(hits(&out).is_empty());
        let last = notice(&out).expect("línea final de tope");
        assert!(
            last.contains("10000") || last.contains("10.000"),
            "el aviso nombra el tope de entradas: {last}"
        );
    }

    #[tokio::test]
    async fn search_survives_a_symlink_loop() {
        let fx = fx();
        let root = fx.dir("docs");
        fx.file("docs/sub/objetivo.txt", "x");
        symlink(&root, fx.h("docs/sub/vuelta")).expect("symlink");
        symlink(fx.h("docs/sub"), fx.h("docs/otra")).expect("symlink");
        let out = tokio::time::timeout(
            Duration::from_secs(10),
            go(allow(&fx, search(&root, "objetivo"))),
        )
        .await
        .expect("el ciclo de enlaces colgó la búsqueda");
        assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
        assert_eq!(
            hits(&out).len(),
            1,
            "no entra por los enlaces: {}",
            out.content
        );
    }

    #[tokio::test]
    async fn search_does_not_follow_a_link_to_a_protected_folder() {
        let fx = fx();
        fx.file(".ssh/clave-privada", "SECRETO-SSH");
        let root = fx.dir("trabajo");
        fx.file("trabajo/clave-normal", "x");
        symlink(fx.h(".ssh"), fx.h("trabajo/clave-enlace")).expect("symlink");
        let out = go(allow(&fx, search(&root, "clave"))).await;
        assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
        let found = hits(&out);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].ends_with("clave-normal"));
        assert!(!out.content.contains(".ssh"), "{}", out.content);
        assert!(!out.content.contains("clave-privada"), "{}", out.content);
        assert!(!out.content.contains("clave-enlace"), "{}", out.content);
    }

    #[tokio::test]
    async fn search_from_the_approved_home_skips_protected_entries() {
        let fx = fx();
        fx.file(".ssh/token-ssh", "SECRETO");
        fx.file(".env", "SECRETO");
        fx.file(".config/dayana/token-dayana", "SECRETO");
        fx.file("docs/token-docs", "x");
        // Buscar desde el `home` es `Confirm`: contiene raíces protegidas.
        for query in ["token", "ssh", "env", "dayana"] {
            let out = go(confirmed(&fx, search(&fx.env.home, query))).await;
            assert_eq!(out.outcome, Outcome::Ok, "{query}: {}", out.content);
            for l in hits(&out) {
                assert!(
                    !l.contains(".ssh") && !l.contains(".env") && !l.contains(".config/dayana"),
                    "{query}: {l}"
                );
            }
            assert_eq!(hits(&out).len(), usize::from(query == "token"), "{query}");
        }
    }

    #[tokio::test]
    async fn search_on_a_missing_path_is_an_error() {
        let fx = fx();
        let out = go(allow(&fx, search(&fx.h("no-existe"), "x"))).await;
        assert_eq!(out.outcome, Outcome::Error);
        assert!(out.is_error());
    }

    #[tokio::test]
    async fn search_with_a_cancelled_token_is_cancelled() {
        let fx = fx();
        let root = fx.dir("docs");
        fx.file("docs/a", "x");
        fx.file("docs/b", "x");
        let cancel = CancellationToken::new();
        cancel.cancel();
        let out = run(&allow(&fx, search(&root, "a")), &cancel).await;
        assert_eq!(out.outcome, Outcome::Cancelled, "{}", out.content);
    }

    // ---- read ----

    #[tokio::test]
    async fn read_returns_utf8_text() {
        let fx = fx();
        let f = fx.file("docs/a.txt", "hola ñandú 🙂\nsegunda línea\n");
        let out = go(allow(&fx, read(&f))).await;
        assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
        assert_eq!(out.content, "hola ñandú 🙂\nsegunda línea\n");
        assert_eq!(out.exit_code, None);
    }

    #[tokio::test]
    async fn read_of_an_empty_file_says_so() {
        let fx = fx();
        let f = fx.file("docs/vacio.txt", "");
        let out = go(allow(&fx, read(&f))).await;
        assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
        assert_eq!(out.content, "(archivo vacío)");
    }

    #[tokio::test]
    async fn read_of_a_procfs_file_trusts_the_bytes_not_fstat() {
        let fx = fx();
        // `/proc/self/status` pide confirmación (`in_proc_pid`); `/proc/version` es libre.
        let f = Path::new("/proc/version");
        let size = fs::metadata(f).expect("stat de /proc/version").len();
        assert_eq!(size, 0, "la prueba necesita un archivo que diga 0 bytes");
        let out = go(allow(&fx, read(f))).await;
        assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
        assert_ne!(out.content, "(archivo vacío)");
        assert!(out.content.contains("Linux"), "{}", out.content);
    }

    #[tokio::test]
    async fn read_gives_the_first_8_kb_and_counts_the_rest() {
        let fx = fx();
        let f = fx.file("docs/grande.txt", "Q".repeat(10_000));
        let out = go(allow(&fx, read(&f))).await;
        assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
        let (text, tail) = out.content.split_at(8192);
        assert!(text.bytes().all(|b| b == b'Q'));
        assert!(!tail.contains('Q'), "solo 8 KB de contenido");
        assert!(tail.contains("1808"), "bytes sin leer: {tail}");
    }

    #[tokio::test]
    async fn read_of_exactly_8_kb_has_no_tail() {
        let fx = fx();
        let f = fx.file("docs/justo.txt", "Q".repeat(8192));
        let out = go(allow(&fx, read(&f))).await;
        assert_eq!(out.content, "Q".repeat(8192));
    }

    #[tokio::test]
    async fn read_cut_inside_a_multibyte_char_is_not_an_error() {
        let fx = fx();
        // 8191 bytes y luego 'é' (2 bytes): el byte 8192 cae a mitad del carácter.
        let f = fx.file(
            "docs/utf8.txt",
            format!("{}{}", "Q".repeat(8191), "é".repeat(100)),
        );
        let out = go(allow(&fx, read(&f))).await;
        assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
        assert!(out.content.starts_with(&"Q".repeat(8191)));
        assert!(
            !out.content.contains('é'),
            "el carácter cortado se descarta"
        );
        assert!(!out.content.contains('\u{FFFD}'));
        assert!(
            out.content.contains("200"),
            "8391 - 8191 sin leer: {}",
            out.content
        );
    }

    #[tokio::test]
    async fn read_of_binary_or_invalid_utf8_is_not_text() {
        let fx = fx();
        for (name, bytes) in [
            ("nul.bin", b"abc\0def".to_vec()),
            ("latin1.txt", vec![b'a', 0xE9, b'b']),
        ] {
            let f = fx.file(&format!("docs/{name}"), bytes);
            let out = go(allow(&fx, read(&f))).await;
            assert_eq!(out.outcome, Outcome::Error, "{name}");
            assert!(
                out.content.contains("no es texto"),
                "{name}: {}",
                out.content
            );
        }
    }

    #[tokio::test]
    async fn read_of_a_folder_is_an_error() {
        let fx = fx();
        let d = fx.dir("docs");
        let out = go(allow(&fx, read(&d))).await;
        assert_eq!(out.outcome, Outcome::Error);
    }

    #[tokio::test]
    async fn read_of_a_fifo_is_an_error_and_does_not_hang() {
        let fx = fx();
        let fifo = fx.h("docs/tuberia");
        fx.dir("docs");
        mknodat(CWD, &fifo, FileType::Fifo, Mode::from_raw_mode(0o600), 0).expect("mkfifo");
        let out = tokio::time::timeout(Duration::from_secs(10), go(allow(&fx, read(&fifo))))
            .await
            .expect("abrir una FIFO colgó la lectura");
        assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    }

    #[tokio::test]
    async fn read_of_a_missing_file_is_an_error() {
        let fx = fx();
        let out = go(allow(&fx, read(&fx.h("docs/no-existe")))).await;
        assert_eq!(out.outcome, Outcome::Error);
    }

    #[tokio::test]
    async fn read_of_a_protected_file_works_once_approved() {
        let fx = fx();
        let f = fx.file(".ssh/config", "Host ejemplo\n");
        let out = go(confirmed(&fx, read(&f))).await;
        assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
        assert_eq!(out.content, "Host ejemplo\n");
    }

    #[tokio::test]
    async fn read_with_a_cancelled_token_is_cancelled() {
        let fx = fx();
        let f = fx.file("docs/a.txt", "x");
        let cancel = CancellationToken::new();
        cancel.cancel();
        let out = run(&allow(&fx, read(&f)), &cancel).await;
        assert_eq!(out.outcome, Outcome::Cancelled, "{}", out.content);
    }

    // ---- list ----

    #[tokio::test]
    async fn list_gives_name_kind_and_size_sorted_by_name() {
        let fx = fx();
        let d = fx.dir("docs");
        fx.file("docs/b.txt", "x".repeat(1234));
        fx.file("docs/a.txt", "x");
        fx.dir("docs/c-carpeta");
        symlink(fx.h("docs/a.txt"), fx.h("docs/d-enlace")).expect("symlink");
        let out = go(allow(&fx, list(&d))).await;
        assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
        let lines: Vec<&str> = out.content.lines().collect();
        assert_eq!(lines.len(), 4, "{}", out.content);
        for (line, name) in lines
            .iter()
            .zip(["a.txt", "b.txt", "c-carpeta", "d-enlace"])
        {
            assert!(line.contains(name), "{line} debía llevar {name}");
        }
        assert!(lines[0].ends_with("\t1 byte"), "singular: {}", lines[0]);
        assert!(
            lines[1].contains("1234"),
            "tamaño del archivo: {}",
            lines[1]
        );
        assert!(lines[2].contains("carpeta"), "{}", lines[2]);
        assert!(lines[3].contains("enlace"), "{}", lines[3]);
        assert!(
            !lines[2].chars().any(|c| c.is_ascii_digit()),
            "una carpeta no lleva tamaño"
        );
    }

    #[tokio::test]
    async fn list_stops_at_200_entries_and_counts_the_rest() {
        let fx = fx();
        let d = fx.dir("docs");
        for i in 0..205 {
            fx.file(&format!("docs/f{i:03}"), "");
        }
        let out = go(allow(&fx, list(&d))).await;
        assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
        assert!(out.content.contains("f199"));
        assert!(!out.content.contains("f200"), "va ordenado y corta en 200");
        assert!(
            out.content.contains("(+5 más)"),
            "{}",
            out.content.lines().last().unwrap_or("")
        );
    }

    #[tokio::test]
    async fn list_shows_protected_names_too() {
        let fx = fx();
        fx.file(".ssh/id", "x");
        fx.file(".env", "x");
        let out = go(allow(&fx, list(&fx.env.home))).await;
        assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
        assert!(out.content.contains(".ssh") && out.content.contains(".env"));
        assert_eq!(
            out.content.lines().count(),
            2,
            "no entra en .ssh: {}",
            out.content
        );
    }

    #[tokio::test]
    async fn list_of_a_file_is_an_error() {
        let fx = fx();
        let f = fx.file("docs/a.txt", "x");
        let out = go(allow(&fx, list(&f))).await;
        assert_eq!(out.outcome, Outcome::Error);
    }

    #[tokio::test]
    async fn list_replaces_control_characters_in_names() {
        let fx = fx();
        let d = fx.dir("docs");
        fx.file("docs/a\u{7}b\u{202E}c", "x");
        let out = go(allow(&fx, list(&d))).await;
        assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
        assert!(
            out.content.contains("a\u{FFFD}b\u{FFFD}c"),
            "{:?}",
            out.content
        );
        assert!(!out.content.contains('\u{7}') && !out.content.contains('\u{202E}'));
    }

    // ---- errores ----

    #[tokio::test]
    async fn error_texts_do_not_leak_errno_or_system_paths() {
        let fx = fx();
        let d = fx.dir("docs");
        let f = fx.file("docs/a.txt", "x");
        let missing = fx.h("docs/no-existe");
        let outs = [
            go(allow(&fx, read(&missing))).await,
            go(allow(&fx, list(&missing))).await,
            go(allow(&fx, search(&missing, "x"))).await,
            go(allow(&fx, read(&d))).await,
            go(allow(&fx, list(&f))).await,
        ];
        for out in outs {
            assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
            let text = out.content.to_lowercase();
            assert!(
                !text.contains("errno") && !text.contains("os error"),
                "{text}"
            );
            assert!(
                !out.content.contains(fx.env.home.to_str().expect("utf8")),
                "{text}"
            );
        }
    }

    // ---- G2 de U08, ronda 1 ----

    #[tokio::test]
    async fn search_matches_a_query_in_capitals() {
        let fx = fx();
        let root = fx.dir("docs");
        fx.file("docs/informe-final.txt", "x");
        let out = go(allow(&fx, search(&root, "INFORME"))).await;
        assert_eq!(hits(&out).len(), 1, "{}", out.content);
    }

    #[tokio::test]
    async fn search_says_how_many_folders_it_could_not_read() {
        use std::os::unix::fs::PermissionsExt;
        // root se salta los permisos: la carpeta se leería igual.
        if rustix::process::geteuid().is_root() {
            return;
        }
        let fx = fx();
        let root = fx.dir("docs");
        fx.file("docs/abierta/dentro.txt", "x");
        fx.file("docs/cerrada/dentro.txt", "x");
        let closed = fx.h("docs/cerrada");
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).expect("chmod 000");
        let out = go(allow(&fx, search(&root, "dentro"))).await;
        // Antes de comprobar nada: si una aserción falla, el `TempDir` aún se puede borrar.
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o755)).expect("restaurar");
        assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
        assert_eq!(hits(&out).len(), 1, "{}", out.content);
        assert_eq!(
            notice(&out),
            Some("1 carpeta no se pudo leer; el resultado puede estar incompleto"),
            "{}",
            out.content
        );
    }

    #[tokio::test]
    async fn list_and_search_look_at_the_token_on_every_entry() {
        let fx = fx();
        let d = fx.dir("docs");
        fx.file("docs/a", "x");
        let cancel = CancellationToken::new();
        cancel.cancel();
        let out = run(&allow(&fx, list(&d)), &cancel).await;
        assert_eq!(out.outcome, Outcome::Cancelled, "{}", out.content);
        // Sin pasar por `run`, que ya lo mira antes de empezar: queda la comprobación de cada entrada.
        let ctx = Ctx {
            env: fx.env.clone(),
            approved: false,
            cancel,
        };
        for action in [list(&d), search(&d, "a")] {
            let out = work(action.clone(), &ctx);
            assert_eq!(
                out.outcome,
                Outcome::Cancelled,
                "{action:?}: {}",
                out.content
            );
        }
    }

    #[tokio::test]
    async fn list_stops_counting_after_10000_entries_and_says_so() {
        let fx = fx();
        let d = fx.dir("docs");
        for i in 0..10_005 {
            fx.file(&format!("docs/n{i:05}"), "");
        }
        let out = go(allow(&fx, list(&d))).await;
        assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
        let last = out.content.lines().last().expect("líneas");
        assert!(last.contains("10000") && last.contains("más"), "{last}");
        assert_eq!(out.content.lines().count(), 201, "200 entradas y el aviso");
    }

    #[tokio::test]
    async fn read_of_a_file_ending_in_a_cut_char_without_more_data_is_not_text() {
        let fx = fx();
        // Lo cortado no lo cortó el tope: el archivo acaba así (también si mide justo 8 KB).
        let mut exact = b"Q".repeat(8191);
        exact.push(0xC3);
        for (name, bytes) in [("corto.txt", b"abc\xC3".to_vec()), ("justo.txt", exact)] {
            let f = fx.file(&format!("docs/{name}"), bytes);
            let out = go(allow(&fx, read(&f))).await;
            assert_eq!(out.outcome, Outcome::Error, "{name}: {}", out.content);
            assert!(
                out.content.contains("no es texto"),
                "{name}: {}",
                out.content
            );
        }
    }

    #[test]
    fn the_tail_of_a_cut_read_trusts_fstat_only_when_it_fits() {
        assert_eq!(tail(10_000, 8192), "\n(quedan 1808 bytes sin leer)");
        assert_eq!(tail(8193, 8192), "\n(queda 1 byte sin leer)");
        // procfs dice 0; un log que creció después del `fstat` dice menos de lo que se leyó.
        assert_eq!(tail(0, 8192), "\n(quedan más datos sin leer)");
        assert_eq!(tail(8192, 8191), "\n(quedan más datos sin leer)");
    }

    #[tokio::test]
    async fn list_of_a_broken_link_says_it_is_a_link() {
        let fx = fx();
        let d = fx.dir("docs");
        symlink(fx.h("docs/no-existe"), fx.h("docs/roto")).expect("symlink");
        let out = go(allow(&fx, list(&d))).await;
        assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
        assert_eq!(out.content, "roto\tenlace");
    }

    #[test]
    fn real_path_check_lets_through_only_what_was_authorized() {
        use Protection::{Confirm, Free, Never};
        let asked = Path::new("/h/.ssh/x");
        let other = Path::new("/h/.ssh/y");
        let deleted = Path::new("/h/docs/x (deleted)");
        for (real, p, approved, ok) in [
            (asked, Free, false, true),
            // Un enlace hacia algo libre vale.
            (other, Free, false, true),
            (asked, Confirm, true, true),
            (asked, Confirm, false, false),
            // Aprobado para `x`, no para lo que haya al otro lado de un enlace.
            (other, Confirm, true, false),
            (asked, Never, true, false),
            (deleted, Free, true, false),
        ] {
            assert_eq!(
                real_allowed(asked, real, p, approved),
                ok,
                "{real:?} {p:?} aprobado={approved}"
            );
        }
    }
}
