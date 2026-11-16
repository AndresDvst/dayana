//! `fs{search, read, list, mkdir, move, copy, write, trash}` (RF-07.2, RF-07.10, RF-05.6, RF-05.8,
//! D-14, CC-09.9).
//!
//! - La ruta se abre primero con `O_PATH`, que no abre de verdad el objeto: sin efectos sobre un
//!   dispositivo ni una FIFO. Sigue los enlaces.
//! - La ruta real de ese descriptor (`/proc/self/fd/N`) se clasifica otra vez con `protection`
//!   (TOCTOU, G2 de U02): `Never` se niega siempre, y `Confirm` solo vale si se aprobó esa misma
//!   ruta. Después se mira el tipo y, solo si todo vale, se reabre el mismo objeto por
//!   `/proc/self/fd/N` para leerlo.
//! - `search` baja con `openat` sobre el descriptor del padre, sin seguir enlaces, y salta todo lo
//!   que no sea `Free`.
//! - Escrituras (U09): se abre la carpeta del destino y se opera con `*at` sobre ese descriptor y el
//!   nombre final, sin sobrescribir nunca; la ruta real (carpeta real + nombre) se clasifica otra vez.
//! - `write` (U10): [`prepare`] lee el original y calcula el diff antes de preguntar; al ejecutar,
//!   un temporal de la misma carpeta sustituye al original solo si su sello no cambió (R-19).
//! - Todo el disco va en `spawn_blocking`. Al modelo, textos fijos; el detalle, a `tracing`.

use crate::exec::{CmdEnv, CmdMode, CmdOutput, CmdSpec, CommandRunner, ToolOutput};
use crate::policy::blacklist::{SYSTEM_PATH, find_program};
use crate::policy::paths::{Access, Protection, protection};
use crate::policy::risk::PolicyEnv;
use crate::policy::{Authorized, Clearance};
use crate::tools::command::{clean_env, utf8};
use crate::tools::{Action, CANCELLED, FsAction, Halted, WritePlan, blocking, done, fingerprint};
use dayana_common::db::Outcome;
use dayana_common::is_control_or_bidi;
use rustix::fs::{
    AtFlags, CWD, Dir, FileType, Mode, OFlags, RawMode, RenameFlags, Stat, Statx, StatxFlags,
    fchmod, fstat, fsync, mkdirat, openat, renameat_with, statat, statx, unlinkat,
};
use rustix::io::Errno;
use rustix::path::Arg;
use rustix::process::getuid;
use similar::{ChangeTag, TextDiff};
use std::collections::BinaryHeap;
use std::ffi::OsStr;
use std::fmt::Display;
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

/// Lo más que se lee de un archivo.
const READ_CAP: usize = 8 * 1024;
/// Entradas que muestra `list`.
const LIST_CAP: usize = 200;
/// Resultados de `search`.
const SEARCH_HITS: usize = 50;
/// Niveles que baja `search`; los hijos directos de la raíz son el nivel 1.
const SEARCH_DEPTH: usize = 5;
/// Entradas que miran `search`, `list` y `copy` como mucho: `~` o una carpeta pueden tener millones.
const MAX_VISITED: usize = 10_000;
/// Niveles que baja `copy`; los hijos directos de la carpeta copiada son el nivel 1.
const COPY_DEPTH: usize = 32;
/// `gio trash` en el mismo disco es un `rename` y una nota: debería acabar enseguida.
const TRASH_TIMEOUT: Duration = Duration::from_secs(30);
/// Lo que espera una escritura cancelada a que su hilo diga qué hizo: puede haber cambiado ya el disco.
const WRITE_GRACE: Duration = Duration::from_secs(2);
/// Trozo de la copia de un archivo: entre uno y otro se mira si se canceló.
const CHUNK: u64 = 1024 * 1024;
/// Lo más que mide el original o el contenido nuevo de un `write` (256 KiB, incluidos): el diff de
/// los dos se calcula en memoria y sin plazo.
// shortcut: sin plazo, Myers con 1 MiB de líneas repetidas al azar tarda 8 s en release, y la feature `std` de `similar`, que lo da, mete `bstr` en Cargo.lock; con este tope el peor caso medido es de 1,2 s; activar `std` con un plazo de 2 s si hace falta escribir archivos mayores
pub(crate) const WRITE_CAP: usize = 256 * 1024;

/// Para leer lo ya comprobado. `NONBLOCK`: una FIFO no espera a quien escriba. `NOCTTY`: una
/// terminal no pasa a ser la terminal de control del demonio.
pub(crate) const REOPEN: OFlags = OFlags::RDONLY
    .union(OFlags::NONBLOCK)
    .union(OFlags::NOCTTY)
    .union(OFlags::CLOEXEC);
/// Al bajar en `search`: sin seguir enlaces y solo carpetas, así un enlace o un archivo no se abren.
const SUBDIR: OFlags = REOPEN.union(OFlags::NOFOLLOW).union(OFlags::DIRECTORY);

const CHANGED: &str = "la ruta cambió o es protegida; no se hizo nada. Vuelve a pedirlo";
const NOT_TEXT: &str = "no es texto (UTF-8 sin bytes nulos); no se leyó";
const HALF_DONE: &str = "cancelado; puede haber quedado hecho a medias: comprueba el destino";
const EXISTS: &str = "ya existe; no se sobrescribe";
const STALE: &str = "el archivo cambió desde que lo aprobaste; no se escribió";

/// Número del siguiente temporal de `write` en este proceso.
static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Lo que el trabajo de disco necesita de la `Authorized`, con dueño para `spawn_blocking`.
struct Ctx {
    env: PolicyEnv,
    /// Se aprobó una acción `Confirm`: lo protegido, nunca lo prohibido, puede abrirse.
    approved: bool,
    cancel: CancellationToken,
}

impl Ctx {
    fn new(a: &Authorized, cancel: &CancellationToken) -> Ctx {
        Ctx {
            env: a.env().clone(),
            approved: matches!(a.clearance(), Clearance::Approved(..)),
            cancel: cancel.clone(),
        }
    }
}

/// Sello del original de un `write` al prepararlo: `(dev, ino, tamaño, mtime, ctime, modo, enlaces)`.
/// Si al escribir no es el mismo, otro lo cambió (R-19). `ctime` no lo puede fijar el usuario.
// De `statx` y no de `Stat`: sus tipos no cambian con la arquitectura y el sello queda pequeño.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Seal {
    dev: (u32, u32),
    ino: u64,
    size: u64,
    mtime: (i64, u32),
    ctime: (i64, u32),
    mode: u16,
    nlink: u32,
}

impl Seal {
    fn of(st: &Statx) -> Seal {
        Seal {
            dev: (st.stx_dev_major, st.stx_dev_minor),
            ino: st.stx_ino,
            size: st.stx_size,
            mtime: (st.stx_mtime.tv_sec, st.stx_mtime.tv_nsec),
            ctime: (st.stx_ctime.tv_sec, st.stx_ctime.tv_nsec),
            mode: st.stx_mode,
            nlink: st.stx_nlink,
        }
    }

    /// Su dueño, que es el usuario del demonio, no tiene permiso de escritura.
    pub(super) fn read_only(&self) -> bool {
        self.mode & 0o200 == 0
    }

    pub(super) fn hard_linked(&self) -> bool {
        self.nlink > 1
    }
}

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
/// (F2-U10). Las demás pasan tal cual. Todo rechazo llega antes de preguntar, con texto fijo.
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
        other => Ok(other),
    }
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
    let (seal, old) = current(path, content, env).map_err(|e| hidden(e, path, protected))?;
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
    })
}

/// El sello y el texto del original de `path` (`None` y vacío si no existe), que `content` cambia.
fn current(
    path: &Path,
    content: &str,
    env: &PolicyEnv,
) -> Result<(Option<Seal>, String), PrepareError> {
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
        None => Ok((None, String::new())),
        Some((_, old)) if old == content => Err(refused("no hay cambios")),
        Some((seal, old)) => Ok((Some(seal), old)),
    }
}

/// De lo protegido, el modelo no sabe si es un enlace, cuánto mide ni si ya tiene ese contenido: un
/// solo texto, y el detalle al registro.
fn hidden(e: PrepareError, path: &Path, protected: bool) -> PrepareError {
    let hide = |why: String| {
        tracing::info!(?path, %why, "fs.write: no se pudo preparar una ruta protegida");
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

/// El original `name` de `dir`, sin seguir un enlace final: su sello y su texto. `None` si no existe.
fn original(
    dir: BorrowedFd<'_>,
    name: &OsStr,
    path: &Path,
) -> Result<Option<(Seal, String)>, PrepareError> {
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
    Ok(Some((Seal::of(&st), text)))
}

/// Ejecuta una acción `fs` ya autorizada, menos `trash`, que lanza `gio` (ver [`trash`]).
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
    let writes = changes_disk(action);
    let (action, ctx) = (action.clone(), Ctx::new(a, cancel));
    match off_thread(move || work(action, &ctx), cancel, writes).await {
        Ok(out) | Err(out) => out,
    }
}

/// Lo que no es de solo lectura; ante la duda, sí: al cancelarlo hay que esperar a saber qué hizo.
fn changes_disk(action: &FsAction) -> bool {
    !matches!(
        action,
        FsAction::Search { .. } | FsAction::Read { .. } | FsAction::List { .. }
    )
}

/// Manda `path` a la papelera con `gio trash` (RF-05.8): solo con aprobación, y tras comprobar la
/// ruta real. Se tira el enlace, no su destino.
pub(crate) async fn trash<R: CommandRunner>(
    runner: &R,
    a: &Authorized,
    cancel: &CancellationToken,
) -> ToolOutput {
    let dirs = SYSTEM_PATH.iter().map(PathBuf::from).collect();
    trash_in(runner, a, cancel, dirs).await
}

/// [`trash`], buscando `gio` en `dirs`.
async fn trash_in<R: CommandRunner>(
    runner: &R,
    a: &Authorized,
    cancel: &CancellationToken,
    dirs: Vec<PathBuf>,
) -> ToolOutput {
    let Action::Fs(FsAction::Trash { path }) = a.action() else {
        tracing::error!(
            action = a.action().kind(),
            "fs.trash: la acción autorizada no es de papelera"
        );
        return done(
            Outcome::NotExecuted,
            "no es una acción de papelera; no se ejecutó",
        );
    };
    let (path, ctx) = (path.clone(), Ctx::new(a, cancel));
    // Se queda aunque `Clearance` impida un `Confirm` sin aprobar: lo que mira es que haya aprobación,
    // y un fallo de `classify` que diera `Allow` a un borrado llegaría aquí como `Free`.
    if !ctx.approved {
        tracing::error!(risk = ?a.risk(), "fs.trash: llegó al ejecutor sin aprobación");
        return done(Outcome::NotExecuted, "no está aprobado; no se ejecutó");
    }
    // Solo comprueba: al cancelar no hay nada hecho que esperar.
    let spec = match off_thread(move || trash_spec(&path, &ctx, &dirs), cancel, false).await {
        Ok(Ok(spec)) => spec,
        Ok(Err(out)) | Err(out) => return out,
    };
    // shortcut: entre la comprobación y `gio` queda una ventana, porque `gio` abre por ruta; el atacante sería el mismo usuario (§10.1); cerrarla si se reimplementa la papelera sobre el descriptor
    trash_text(&runner.run(spec, cancel).await)
}

/// El `gio trash -- <carpeta real + nombre>`, con el entorno mínimo de `run_command` y el `gio` de
/// `dirs`.
fn trash_spec(path: &Path, ctx: &Ctx, dirs: &[PathBuf]) -> Result<CmdSpec, ToolOutput> {
    let (_, _, real) = parent_checked(path, &[Access::Write], ctx)?;
    // Falla cerrado: sin `gio` no hay papelera, y borrar de verdad no es lo que se aprobó.
    let gio = match find_program("gio", &ctx.env, dirs) {
        Ok(found) => found.into_iter().next().ok_or_else(|| {
            done(
                Outcome::NotExecuted,
                "no está `gio` (paquete libglib2.0-bin); no se mandó nada a la papelera",
            )
        })?,
        Err(e) => {
            tracing::warn!("fs.trash: no se pudo buscar gio: {e}");
            return Err(done(
                Outcome::NotExecuted,
                "no se pudo buscar `gio`; no se mandó nada a la papelera",
            ));
        }
    };
    let refused = |why: &str| done(Outcome::Error, format!("{why}; no se ejecutó"));
    Ok(CmdSpec {
        argv: vec![
            utf8(gio).map_err(refused)?,
            "trash".to_owned(),
            "--".to_owned(),
            utf8(real).map_err(refused)?,
        ],
        arg0: None,
        pipe: Vec::new(),
        env: CmdEnv::Clean(clean_env(&ctx.env, false).map_err(refused)?),
        workdir: ctx.env.home.clone(),
        timeout: TRASH_TIMEOUT,
        mode: CmdMode::Capture,
        read_only: Vec::new(),
    })
}

/// Lo que llega al modelo de un `gio trash`, con textos fijos: lo que escribe `gio` puede llevar la
/// ruta real que hay tras un enlace, así que va solo al registro.
fn trash_text(out: &CmdOutput) -> ToolOutput {
    if !out.stdout.is_empty() || !out.stderr.is_empty() {
        tracing::warn!(
            stdout = %String::from_utf8_lossy(&out.stdout),
            stderr = %String::from_utf8_lossy(&out.stderr),
            "fs.trash: gio escribió"
        );
    }
    let maybe = "; puede que ya esté en la papelera";
    let (outcome, content) = if let Some(e) = &out.launch_error {
        // Ya es breve y sin rutas; no llegó a lanzarse.
        (
            Outcome::Error,
            format!("{e}; no se mandó nada a la papelera"),
        )
    } else if out.cancelled {
        (Outcome::Cancelled, format!("cancelado{maybe}"))
    } else if out.timed_out {
        (Outcome::Error, format!("se agotó el tiempo límite{maybe}"))
    } else {
        match (out.signal, out.exit_code) {
            // `gio` no dice nada al acabar bien: con "" el modelo no sabría qué pasó.
            (None, Some(0)) => (Outcome::Ok, "movido a la papelera".to_owned()),
            (None, Some(code)) => (
                Outcome::Error,
                format!("no se pudo mandar a la papelera (gio salió con el código {code})"),
            ),
            _ => (Outcome::Error, format!("gio no terminó bien{maybe}")),
        }
    };
    ToolOutput {
        content,
        outcome,
        exit_code: out.exit_code,
    }
}

/// Corre `job` con [`blocking`]: al cancelar se responde sin esperarlo, salvo en una escritura
/// (`writes`), que pudo cambiar ya el disco: se espera [`WRITE_GRACE`] a que diga qué hizo.
async fn off_thread<T: Send + 'static>(
    job: impl FnOnce() -> T + Send + 'static,
    cancel: &CancellationToken,
    writes: bool,
) -> Result<T, ToolOutput> {
    // Antes de empezar no hay nada hecho: también una escritura es solo «cancelado».
    if cancel.is_cancelled() {
        return Err(done(Outcome::Cancelled, CANCELLED));
    }
    let grace = if writes { WRITE_GRACE } else { Duration::ZERO };
    blocking(job, cancel, grace)
        .await
        .map_err(|halted| match halted {
            Halted::Cancelled if writes => done(Outcome::Cancelled, HALF_DONE),
            Halted::Cancelled => done(Outcome::Cancelled, CANCELLED),
            Halted::Failed(e) => {
                tracing::error!("fs: falló la tarea de disco: {e}");
                // Una escritura que se rompe a mitad pudo cambiar ya el disco.
                let text = if writes {
                    "no se pudo completar; puede haber quedado hecho a medias: comprueba el destino"
                } else {
                    "no se pudo completar"
                };
                done(Outcome::Error, text)
            }
        })
}

fn work(action: FsAction, ctx: &Ctx) -> ToolOutput {
    let result = match action {
        FsAction::Search { path, query } => search(&path, &query, ctx),
        FsAction::Read { path } => read(&path, ctx),
        FsAction::List { path } => list(&path, ctx),
        FsAction::Mkdir { path } => mkdir_all(&path, ctx),
        FsAction::Move { path, dest } => move_path(&path, &dest, ctx),
        FsAction::Copy { path, dest } => copy_path(&path, &dest, ctx),
        FsAction::Write {
            path,
            content,
            plan: Some(plan),
        } if plan.is_for(&path, &content) => write_file(&path, &content, &plan, ctx),
        // El usuario aprobó el diff de otra escritura.
        FsAction::Write { plan: Some(_), .. } => Err(done(
            Outcome::NotExecuted,
            "el plan no corresponde a esta escritura; no se escribió",
        )),
        // Sin preparar no hay sello ni diff: no se sabría qué vio el usuario al aprobarla.
        FsAction::Write { plan: None, .. } => {
            Err(done(Outcome::NotExecuted, "no preparado; no se escribió"))
        }
        // Necesita el ejecutor de comandos: `Executor::run` la manda a `trash`.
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

fn read(path: &Path, ctx: &Ctx) -> Result<String, ToolOutput> {
    let (fd, st, _) = open_checked(path, Access::Read, &[FileType::RegularFile], ctx)?;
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

fn search(path: &Path, query: &str, ctx: &Ctx) -> Result<String, ToolOutput> {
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

/// `mkdir -p` (U09): sube hasta la primera carpeta que exista y baja creando lo que falta.
fn mkdir_all(path: &Path, ctx: &Ctx) -> Result<String, ToolOutput> {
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
fn descend<'n>(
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
fn move_path(path: &Path, dest: &Path, ctx: &Ctx) -> Result<String, ToolOutput> {
    // Como en `classify`: lo que cuelga del origen se lleva (Search) y el origen deja su sitio (Write).
    let (from, from_name, _) = parent_checked(path, &[Access::Search, Access::Write], ctx)?;
    let (to, to_name, _) = parent_checked(dest, &[Access::Write], ctx)?;
    renameat_with(&from, from_name, &to, to_name, RenameFlags::NOREPLACE)
        .map_err(|e| io_fail(path, move_text(e))(e))?;
    Ok("movido".to_owned())
}

/// Texto fijo de un fallo de `rename`, sin `errno`.
fn move_text(e: Errno) -> &'static str {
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
fn copy_path(path: &Path, dest: &Path, ctx: &Ctx) -> Result<String, ToolOutput> {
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

struct Copier<'a> {
    ctx: &'a Ctx,
    /// Archivos y carpetas creados en el destino.
    copied: usize,
    visited: usize,
    /// Enlaces y archivos especiales saltados.
    links: usize,
    /// Entradas protegidas saltadas (un `.env` o un `secrets.toml` dentro).
    protected: usize,
    /// Entradas que se borraron mientras se copiaba.
    vanished: usize,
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
    fn summary(&self) -> String {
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
// shortcut: el nuevo inodo pierde el propietario, las ACL, los xattr y los enlaces duros del original; copiarlos (fchown, fsetxattr) si alguien edita así archivos compartidos
// shortcut: si el proceso muere entre crear el temporal y el `rename`, queda `.dayana-<pid>-<n>.tmp` en la carpeta; crearlo con `O_TMPFILE` y `linkat` si llega a pasar
// shortcut: un archivo nuevo no sella su carpeta: si entre preparar y escribir la cambian por otra que también es libre, se crea en la otra; sellar la carpeta (dev, ino) si importa
fn write_file(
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
fn written(plan: &WritePlan, dir_synced: rustix::io::Result<()>, path: &Path) -> String {
    let text = format!("archivo escrito: +{}/\u{2212}{}", plan.added, plan.removed);
    match dir_synced {
        Ok(()) => text,
        Err(e) => {
            tracing::warn!(?path, error = %e, "fs.write: no se pudo confirmar en disco");
            format!("{text}; no se pudo confirmar en disco")
        }
    }
}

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
    // Con `fchmod`, el modo no depende del umask.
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
// shortcut: sin tope de bytes, una copia enorme puede llenar el disco; mirar el espacio libre antes si llega a pasar
fn copy_file(
    src: OwnedFd,
    mode: RawMode,
    dir: BorrowedFd<'_>,
    name: impl Arg + Copy,
    path: &Path,
    cancel: &CancellationToken,
) -> Result<(), ToolOutput> {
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

/// La carpeta y el nombre final de `path`, que debe ser un nombre normal: ni `..`, ni `/`, ni vacío.
fn split(path: &Path) -> Result<(&Path, &OsStr), ToolOutput> {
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
fn parent_checked<'p>(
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
fn open_checked(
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
fn checked(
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
fn real_checked(path: &Path, real: &Path, access: Access, ctx: &Ctx) -> Result<(), ToolOutput> {
    if real_allowed(path, real, protection(real, access, &ctx.env), ctx.approved) {
        return Ok(());
    }
    tracing::warn!(?path, ?real, "fs: lo abierto no es lo que se autorizó");
    Err(done(Outcome::NotExecuted, CHANGED))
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

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

    use super::*;
    use crate::policy::approval::{ApprovalId, ApprovedBy, Decision, Granted};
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
        let env = PolicyEnv::for_tests(tmp.path(), 4242);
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
        let id = ApprovalId::new(1).expect("1 no es 0");
        Some(Decision::Approved(Granted::for_tests(
            id,
            ApprovedBy::Window,
        )))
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
            // U09: los errores de escritura tampoco llevan errno ni rutas.
            go(allow(&fx, mkdir(&f))).await,
            go(allow(&fx, move_to(&f, &f))).await,
            go(allow(&fx, copy_to(&f, &f))).await,
            go(allow(&fx, copy_to(&d, &fx.h("docs/dentro")))).await,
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

    // ---- F2-U09: mkdir, move y copy ----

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

    fn is_link(p: &Path) -> bool {
        fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink())
    }

    #[tokio::test]
    async fn mkdir_creates_a_nested_path() {
        let fx = fx();
        let d = fx.h("a/b/c");
        let out = go(allow(&fx, mkdir(&d))).await;
        assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
        assert!(d.is_dir());
    }

    #[tokio::test]
    async fn mkdir_of_an_existing_folder_is_a_success() {
        let fx = fx();
        let d = fx.dir("a/b");
        fx.file("a/b/x", "intacto");
        let out = go(allow(&fx, mkdir(&d))).await;
        assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
        assert!(out.content.contains("ya existía"), "{}", out.content);
        assert_eq!(fs::read_to_string(d.join("x")).expect("leer"), "intacto");
    }

    #[tokio::test]
    async fn mkdir_over_a_file_is_an_error() {
        let fx = fx();
        let f = fx.file("a.txt", "x");
        let out = go(allow(&fx, mkdir(&f))).await;
        assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
        assert!(f.is_file());
        // También si el archivo está a mitad de la ruta.
        // `a.txt/sub` no se resuelve (ENOTDIR): la política falla cerrado y pide aprobación.
        let out = go(confirmed(&fx, mkdir(&f.join("sub")))).await;
        assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    }

    #[tokio::test]
    async fn mkdir_through_a_link_to_a_free_folder_lands_in_the_real_one() {
        let fx = fx();
        fx.dir("real");
        fx.dir("docs");
        symlink(fx.h("real"), fx.h("docs/enlace")).expect("symlink");
        let out = go(allow(&fx, mkdir(&fx.h("docs/enlace/sub/x")))).await;
        assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
        assert!(fx.h("real/sub/x").is_dir());
        assert!(is_link(&fx.h("docs/enlace")), "el enlace no se toca");
    }

    #[tokio::test]
    async fn mkdir_through_a_link_to_ssh_is_refused_without_approval() {
        let fx = fx();
        fx.dir(".ssh");
        fx.dir("docs/enlace");
        let target = fx.h("docs/enlace/sub");
        // Se autoriza como `Allow` mientras `enlace` es una carpeta; luego pasa a llevar a `.ssh`.
        let auth = allow(&fx, mkdir(&target));
        fs::remove_dir(fx.h("docs/enlace")).expect("quitar");
        symlink(fx.h(".ssh"), fx.h("docs/enlace")).expect("symlink");
        assert!(authorize(Action::Fs(mkdir(&target)), &fx.env, None).is_err());
        let out = go(auth).await;
        assert_eq!(out.outcome, Outcome::NotExecuted, "{}", out.content);
        assert_eq!(fs::read_dir(fx.h(".ssh")).expect(".ssh").count(), 0);
    }

    #[tokio::test]
    async fn mkdir_does_not_follow_a_link_found_on_the_way_down() {
        let fx = fx();
        fx.dir("docs");
        // Roto: al subir no abre (NOENT), y al bajar `mkdirat` da EEXIST y `SUBDIR` no lo sigue.
        symlink(fx.h("destino"), fx.h("docs/roto")).expect("symlink");
        let out = go(allow(&fx, mkdir(&fx.h("docs/roto/x")))).await;
        assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
        assert!(
            fs::symlink_metadata(fx.h("destino")).is_err(),
            "se creó al otro lado del enlace"
        );
    }

    #[tokio::test]
    async fn move_renames_a_file() {
        let fx = fx();
        let src = fx.file("a.txt", "contenido");
        let dest = fx.h("b.txt");
        let out = go(allow(&fx, move_to(&src, &dest))).await;
        assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
        assert!(!src.exists());
        assert_eq!(fs::read_to_string(&dest).expect("leer"), "contenido");
    }

    #[tokio::test]
    async fn move_carries_a_whole_folder() {
        let fx = fx();
        let src = fx.dir("carpeta");
        fx.file("carpeta/uno.txt", "1");
        fx.file("carpeta/sub/dos.txt", "2");
        let dest = fx.h("nueva");
        let out = go(allow(&fx, move_to(&src, &dest))).await;
        assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
        assert!(!src.exists());
        assert_eq!(fs::read_to_string(dest.join("uno.txt")).expect("1"), "1");
        assert_eq!(
            fs::read_to_string(dest.join("sub/dos.txt")).expect("2"),
            "2"
        );
    }

    #[tokio::test]
    async fn move_onto_an_existing_destination_is_an_error_and_changes_nothing() {
        let fx = fx();
        let src = fx.file("a.txt", "origen");
        let dest_file = fx.file("b.txt", "destino");
        let dest_dir = fx.dir("carpeta");
        for dest in [&dest_file, &dest_dir] {
            let out = go(allow(&fx, move_to(&src, dest))).await;
            assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
            assert!(out.content.contains("ya existe"), "{}", out.content);
        }
        assert_eq!(fs::read_to_string(&src).expect("origen"), "origen");
        assert_eq!(fs::read_to_string(&dest_file).expect("destino"), "destino");
        assert_eq!(fs::read_dir(&dest_dir).expect("carpeta").count(), 0);
    }

    #[tokio::test]
    async fn move_of_a_link_moves_the_link_not_its_target() {
        let fx = fx();
        let target = fx.file("objetivo.txt", "x");
        let link = fx.h("enlace");
        symlink(&target, &link).expect("symlink");
        let dest = fx.h("movido");
        let out = go(allow(&fx, move_to(&link, &dest))).await;
        assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
        assert!(!is_link(&link), "el enlace sigue en su sitio");
        assert!(is_link(&dest), "en el destino debía llegar el enlace");
        assert_eq!(fs::read_link(&dest).expect("destino del enlace"), target);
        assert!(target.is_file(), "el objetivo no se toca");
    }

    #[tokio::test]
    async fn move_into_a_folder_that_is_a_link_to_a_free_folder_lands_in_the_real_one() {
        let fx = fx();
        let src = fx.file("a.txt", "x");
        fx.dir("real");
        symlink(fx.h("real"), fx.h("atajo")).expect("symlink");
        let out = go(allow(&fx, move_to(&src, &fx.h("atajo/a.txt")))).await;
        assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
        assert!(fx.h("real/a.txt").is_file());
    }

    #[tokio::test]
    async fn copy_keeps_the_content_of_a_file() {
        let fx = fx();
        let src = fx.file("a.txt", "hola ñandú 🙂");
        let dest = fx.h("copia/b.txt");
        fx.dir("copia");
        let out = go(allow(&fx, copy_to(&src, &dest))).await;
        assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
        assert_eq!(fs::read_to_string(&dest).expect("leer"), "hola ñandú 🙂");
        assert_eq!(fs::read_to_string(&src).expect("origen"), "hola ñandú 🙂");
    }

    #[tokio::test]
    async fn copy_of_a_folder_is_recursive() {
        let fx = fx();
        let src = fx.dir("carpeta");
        fx.file("carpeta/uno.txt", "1");
        fx.file("carpeta/sub/hondo/dos.txt", "2");
        fx.dir("carpeta/vacia");
        let dest = fx.h("copia");
        let out = go(allow(&fx, copy_to(&src, &dest))).await;
        assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
        assert!(
            out.content.starts_with("carpeta copiada: "),
            "{}",
            out.content
        );
        assert_eq!(fs::read_to_string(dest.join("uno.txt")).expect("1"), "1");
        let deep = dest.join("sub/hondo/dos.txt");
        assert_eq!(fs::read_to_string(deep).expect("2"), "2");
        assert!(dest.join("vacia").is_dir());
        assert!(src.join("uno.txt").is_file(), "el origen sigue");
    }

    #[tokio::test]
    async fn copy_onto_an_existing_destination_is_an_error_and_changes_nothing() {
        let fx = fx();
        let src = fx.file("a.txt", "origen");
        let dest_file = fx.file("b.txt", "destino");
        let folder = fx.file("carpeta/x", "dentro");
        let dest_dir = fx.dir("otra");
        fx.file("otra/y", "previo");
        for (from, to) in [(&src, &dest_file), (&fx.h("carpeta"), &dest_dir)] {
            let out = go(allow(&fx, copy_to(from, to))).await;
            assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
        }
        assert_eq!(fs::read_to_string(&dest_file).expect("destino"), "destino");
        assert_eq!(fs::read_dir(&dest_dir).expect("otra").count(), 1);
        assert!(!dest_dir.join("x").exists(), "no se mezcló nada");
        assert_eq!(fs::read_to_string(folder).expect("origen"), "dentro");
    }

    #[tokio::test]
    async fn copy_of_a_folder_skips_and_counts_links() {
        let fx = fx();
        let src = fx.dir("carpeta");
        let secret_like = fx.file("fuera/dato.txt", "NO-DEBE-COPIARSE");
        fx.file("carpeta/a.txt", "a");
        symlink(&secret_like, fx.h("carpeta/enlace-archivo")).expect("symlink");
        symlink(fx.h("fuera"), fx.h("carpeta/enlace-carpeta")).expect("symlink");
        let dest = fx.h("copia");
        let out = go(allow(&fx, copy_to(&src, &dest))).await;
        assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
        assert!(dest.join("a.txt").is_file());
        for name in ["enlace-archivo", "enlace-carpeta"] {
            assert!(fs::symlink_metadata(dest.join(name)).is_err(), "{name}");
        }
        assert!(
            out.content.starts_with("carpeta copiada en parte: "),
            "{}",
            out.content
        );
        assert!(out.content.contains("enlace"), "{}", out.content);
        assert!(
            out.content.contains('2'),
            "cuenta los saltados: {}",
            out.content
        );
    }

    #[tokio::test]
    async fn copy_of_a_folder_skips_and_counts_protected_files_inside() {
        let fx = fx();
        let src = fx.dir("proyecto");
        fx.file("proyecto/a.txt", "a");
        fx.file("proyecto/.env", "TOKEN=SECRETO");
        let dest = fx.h("copia");
        let out = go(allow(&fx, copy_to(&src, &dest))).await;
        assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
        assert!(dest.join("a.txt").is_file());
        assert!(!dest.join(".env").exists(), "el protegido se copió");
        assert!(out.content.contains("protegid"), "{}", out.content);
        assert!(out.content.contains('1'), "{}", out.content);
        assert!(!out.content.contains("SECRETO"), "{}", out.content);
    }

    #[tokio::test]
    async fn copy_into_itself_is_an_error_before_copying_anything() {
        let fx = fx();
        let src = fx.dir("carpeta");
        fx.file("carpeta/a.txt", "a");
        let dest = fx.h("carpeta/dentro");
        let out = go(allow(&fx, copy_to(&src, &dest))).await;
        assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
        assert!(!dest.exists(), "no se empezó a copiar");
        // Lo mismo si el destino llega a la carpeta por un enlace.
        symlink(&src, fx.h("atajo")).expect("symlink");
        let out = go(allow(&fx, copy_to(&src, &fx.h("atajo/otra")))).await;
        assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
        assert!(!src.join("otra").exists());
    }

    #[tokio::test]
    async fn copy_drops_setuid_and_sticky_and_keeps_the_other_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let fx = fx();
        let src = fx.file("a.sh", "#!/bin/sh\n");
        fs::set_permissions(&src, fs::Permissions::from_mode(0o4755)).expect("chmod");
        let dest = fx.h("b.sh");
        let out = go(allow(&fx, copy_to(&src, &dest))).await;
        assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
        let mode = fs::metadata(&dest).expect("stat").permissions().mode();
        assert_eq!(mode & 0o7000, 0, "setuid/setgid/sticky: {mode:o}");
        assert_eq!(
            mode & 0o700,
            0o700,
            "se conserva el modo del dueño: {mode:o}"
        );
    }

    #[tokio::test]
    async fn copy_into_a_folder_that_is_a_link_to_a_free_folder_lands_in_the_real_one() {
        let fx = fx();
        let src = fx.file("a.txt", "x");
        fx.dir("real");
        symlink(fx.h("real"), fx.h("atajo")).expect("symlink");
        let out = go(allow(&fx, copy_to(&src, &fx.h("atajo/a.txt")))).await;
        assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
        assert!(fx.h("real/a.txt").is_file());
    }

    // ---- F2-U09: las del GREEN ----

    #[test]
    fn rename_errors_get_fixed_texts_without_errno() {
        assert_eq!(move_text(Errno::XDEV), "no se puede mover a otro disco");
        assert_eq!(
            move_text(Errno::INVAL),
            "no se pudo mover: ¿dentro de sí misma, o el disco no lo admite?"
        );
        assert_eq!(move_text(Errno::EXIST), EXISTS);
        assert_eq!(move_text(Errno::IO), "no se pudo mover");
    }

    #[tokio::test]
    async fn a_final_name_that_is_dotdot_or_empty_is_an_error_and_changes_nothing() {
        for bad in ["", "/", "/a/..", ".."] {
            assert!(split(Path::new(bad)).is_err(), "{bad:?}");
        }
        assert!(split(Path::new("/a/b")).is_ok_and(|(p, n)| p == Path::new("/a") && n == "b"));
        let fx = fx();
        let src = fx.file("docs/a.txt", "x");
        // Dentro de `docs`: `home` es antepasado de la configuración y ya se niega al clasificar (MB-02).
        let up = fx.h("docs/sub/..");
        let before = fs::read_dir(&fx.env.home).expect("home").count();
        for action in [
            move_to(&src, &up),
            copy_to(&src, &up),
            mkdir(&fx.h("docs/nueva/..")),
        ] {
            let out = go(allow(&fx, action.clone())).await;
            assert_eq!(out.outcome, Outcome::Error, "{action:?}: {}", out.content);
        }
        assert_eq!(fs::read_to_string(&src).expect("origen"), "x");
        assert_eq!(fs::read_dir(&fx.env.home).expect("home").count(), before);
    }

    #[tokio::test]
    async fn copy_of_a_folder_stops_at_the_entry_cap_and_says_so() {
        let fx = fx();
        let src = fx.dir("grande");
        for i in 0..=MAX_VISITED {
            fx.file(&format!("grande/n{i:05}"), "");
        }
        let dest = fx.h("copia");
        let out = go(allow(&fx, copy_to(&src, &dest))).await;
        assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
        assert!(
            out.content.starts_with("copia incompleta"),
            "{}",
            out.content
        );
        assert!(out.content.contains("10000"), "{}", out.content);
        assert_eq!(fs::read_dir(&dest).expect("copia").count(), MAX_VISITED);
    }

    #[tokio::test]
    async fn copy_of_a_folder_stops_at_32_levels_and_says_so() {
        let fx = fx();
        let src = fx.dir("hondo");
        fx.dir(&format!("hondo/{}", "d/".repeat(COPY_DEPTH)));
        let out = go(allow(&fx, copy_to(&src, &fx.h("copia")))).await;
        assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
        assert!(
            out.content.starts_with("copia incompleta"),
            "{}",
            out.content
        );
        assert!(out.content.contains("32 niveles"), "{}", out.content);
    }

    // ---- F2-U09: G2, ronda 1 ----

    #[test]
    fn only_search_read_and_list_are_read_only_when_cancelled() {
        let p = Path::new("/h/a");
        for action in [search(p, "x"), read(p), list(p)] {
            assert!(!changes_disk(&action), "{action:?}");
        }
        for action in [
            mkdir(p),
            move_to(p, p),
            copy_to(p, p),
            FsAction::write(p, ""),
            FsAction::Trash {
                path: p.to_path_buf(),
            },
        ] {
            assert!(changes_disk(&action), "{action:?}");
        }
    }

    #[tokio::test]
    async fn a_cancelled_write_waits_for_what_its_thread_did() {
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let cancel = CancellationToken::new();
        let job = off_thread(move || rx.recv().map(|()| "hecho"), &cancel, true);
        let release = async {
            // Primero arranca el hilo; luego se cancela con él aún ocupado, y después acaba.
            tokio::time::sleep(Duration::from_millis(20)).await;
            cancel.cancel();
            tokio::time::sleep(Duration::from_millis(50)).await;
            tx.send(()).expect("soltar el hilo");
        };
        let (out, ()) = tokio::join!(job, release);
        assert!(matches!(out, Ok(Ok("hecho"))), "{out:?}");
    }

    #[tokio::test]
    async fn a_cancelled_write_that_does_not_answer_in_time_says_it_may_be_half_done() {
        // Una lectura no espera; una escritura, hasta `WRITE_GRACE` (2 s).
        for (writes, text) in [(false, CANCELLED), (true, HALF_DONE)] {
            let (tx, rx) = std::sync::mpsc::channel::<()>();
            let cancel = CancellationToken::new();
            let job = off_thread(move || rx.recv(), &cancel, writes);
            let (out, ()) = tokio::join!(job, async {
                tokio::time::sleep(Duration::from_millis(20)).await;
                cancel.cancel();
            });
            // El runtime no acaba con el hilo ocupado.
            tx.send(()).expect("soltar el hilo");
            let out = out.expect_err("debía responder sin el hilo");
            assert_eq!(
                (out.outcome, out.content.as_str()),
                (Outcome::Cancelled, text)
            );
        }
    }

    #[test]
    fn a_copy_with_a_cancelled_token_stops_at_once_and_says_so() {
        let fx = fx();
        let file = fx.file("a.txt", "contenido");
        let folder = fx.dir("carpeta");
        // Solo carpetas: sin mirar `cancel` en cada entrada, se copiarían todas.
        fx.dir("carpeta/uno");
        fx.dir("carpeta/dos");
        let cancel = CancellationToken::new();
        cancel.cancel();
        // Sin pasar por `run`, que ya lo mira antes de empezar.
        let ctx = Ctx {
            env: fx.env.clone(),
            approved: false,
            cancel,
        };
        let out = work(copy_to(&file, &fx.h("b.txt")), &ctx);
        assert_eq!(out.outcome, Outcome::Cancelled, "{}", out.content);
        assert_eq!(out.content, "copia cancelada; se quitó el archivo a medias");
        assert!(
            fs::symlink_metadata(fx.h("b.txt")).is_err(),
            "quedó a medias"
        );
        let out = work(copy_to(&folder, &fx.h("copia")), &ctx);
        assert_eq!(out.outcome, Outcome::Cancelled, "{}", out.content);
        assert_eq!(
            out.content,
            "copia cancelada: 0 entradas copiadas; el destino quedó a medias"
        );
        assert_eq!(fs::read_dir(fx.h("copia")).expect("copia").count(), 0);
    }

    #[test]
    fn a_file_copy_that_fails_midway_removes_what_it_created() {
        let fx = fx();
        let src = fx.file("a.txt", "x");
        let dest = fx.dir("destino");
        // Un descriptor `O_PATH` no se deja leer: falla al copiar, con el destino ya creado.
        let unreadable =
            openat(CWD, &src, OFlags::PATH | OFlags::CLOEXEC, Mode::empty()).expect("O_PATH");
        let dir = openat(CWD, &dest, SUBDIR, Mode::empty()).expect("destino");
        let out = copy_file(
            unreadable,
            0o644,
            dir.as_fd(),
            OsStr::new("b.txt"),
            &dest.join("b.txt"),
            &CancellationToken::new(),
        )
        .expect_err("debía fallar");
        assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
        assert_eq!(
            out.content,
            "no se pudo copiar el contenido; se quitó el archivo a medias"
        );
        assert_eq!(fs::read_dir(&dest).expect("destino").count(), 0);
    }

    #[test]
    fn a_folder_copy_that_skipped_something_says_in_part_and_why() {
        let fx = fx();
        let ctx = Ctx {
            env: fx.env.clone(),
            approved: false,
            cancel: CancellationToken::new(),
        };
        let copier = |links, protected, vanished| Copier {
            ctx: &ctx,
            copied: 3,
            visited: 0,
            links,
            protected,
            vanished,
        };
        assert_eq!(copier(0, 0, 0).summary(), "carpeta copiada: 3 entradas");
        for (c, why) in [
            (copier(1, 0, 0), "enlaces"),
            (copier(0, 1, 0), "protegidos"),
            (copier(0, 0, 1), "desaparecieron"),
        ] {
            let text = c.summary();
            assert!(
                text.starts_with("carpeta copiada en parte: 3 entradas\n"),
                "{text}"
            );
            assert!(text.contains(why), "{text}");
        }
    }

    #[tokio::test]
    async fn copy_of_a_folder_keeps_it_private_and_can_fill_a_read_only_one() {
        use std::os::unix::fs::PermissionsExt;
        // root se salta los permisos: la carpeta de solo lectura se llenaría igual.
        if rustix::process::geteuid().is_root() {
            return;
        }
        let fx = fx();
        let src = fx.dir("privada");
        fx.file("privada/solo-lectura/dentro.txt", "x");
        let read_only = fx.h("privada/solo-lectura");
        fs::set_permissions(&read_only, fs::Permissions::from_mode(0o500)).expect("chmod 500");
        fs::set_permissions(&src, fs::Permissions::from_mode(0o700)).expect("chmod 700");
        let dest = fx.h("copia");
        let out = go(allow(&fx, copy_to(&src, &dest))).await;
        // Antes de comprobar nada: si una aserción falla, el `TempDir` aún se puede borrar.
        fs::set_permissions(&read_only, fs::Permissions::from_mode(0o755)).expect("restaurar");
        assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
        let mode = |p: &Path| fs::metadata(p).expect("stat").permissions().mode() & 0o777;
        for d in [dest.clone(), dest.join("solo-lectura")] {
            assert_eq!(
                mode(&d) & 0o077,
                0,
                "{d:?} se abrió a otros: {:o}",
                mode(&d)
            );
        }
        let inside = dest.join("solo-lectura/dentro.txt");
        assert_eq!(fs::read_to_string(inside).expect("dentro"), "x");
    }

    #[test]
    fn mkdir_does_not_follow_a_live_link_that_appears_on_the_way_down() {
        let fx = fx();
        let docs = fx.dir("docs");
        let alive = fx.dir("vivo");
        // Al subir, un enlace se abre siguiéndolo y se comprueba; al bajar solo aparece por una
        // carrera, que aquí se simula entrando por `descend`.
        symlink(&alive, docs.join("l")).expect("symlink");
        let dir = openat(CWD, &docs, SUBDIR, Mode::empty()).expect("docs");
        let names = [OsStr::new("l"), OsStr::new("x")];
        let out = descend(dir, names.into_iter(), &docs.join("l/x")).expect_err("debía fallar");
        assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
        assert_eq!(
            fs::read_dir(&alive).expect("vivo").count(),
            0,
            "se creó allí"
        );
    }

    /// Si `trash` llegara a lanzar algo, la prueba falla aquí.
    struct NoRunner;

    impl CommandRunner for NoRunner {
        async fn run(&self, _spec: CmdSpec, _cancel: &CancellationToken) -> CmdOutput {
            panic!("no debía lanzarse nada");
        }
    }

    #[tokio::test]
    async fn trash_without_gio_or_unable_to_look_for_it_launches_nothing() {
        let fx = fx();
        let f = fx.file("docs/a.txt", "x");
        let empty = fx.dir("bin-vacio");
        let broken = fx.dir("bin-roto");
        // Un enlace roto hace fallar la búsqueda: no es lo mismo que no estar.
        symlink(fx.h("no-existe"), broken.join("gio")).expect("symlink");
        for (dir, text) in [
            (
                empty,
                "no está `gio` (paquete libglib2.0-bin); no se mandó nada a la papelera",
            ),
            (
                broken,
                "no se pudo buscar `gio`; no se mandó nada a la papelera",
            ),
        ] {
            let auth = confirmed(&fx, FsAction::Trash { path: f.clone() });
            let out = trash_in(&NoRunner, &auth, &CancellationToken::new(), vec![dir]).await;
            assert_eq!(
                (out.outcome, out.content.as_str()),
                (Outcome::NotExecuted, text)
            );
        }
        assert_eq!(fs::read_to_string(&f).expect("intacto"), "x");
    }

    #[test]
    fn trash_texts_are_fixed_and_never_carry_what_gio_wrote() {
        let gio = |exit_code| CmdOutput {
            stdout: b"/home/x/.ssh/id_ed25519".to_vec(),
            stderr: b"gio: /home/x/.ssh/id_ed25519: error".to_vec(),
            discarded_bytes: 0,
            launch_error: None,
            signal: None,
            exit_code,
            timed_out: false,
            cancelled: false,
            left_running: false,
        };
        let maybe = "; puede que ya esté en la papelera";
        for (out, outcome, text) in [
            (gio(Some(0)), Outcome::Ok, "movido a la papelera".to_owned()),
            (
                gio(Some(2)),
                Outcome::Error,
                "no se pudo mandar a la papelera (gio salió con el código 2)".to_owned(),
            ),
            (
                CmdOutput {
                    cancelled: true,
                    ..gio(None)
                },
                Outcome::Cancelled,
                format!("cancelado{maybe}"),
            ),
            (
                CmdOutput {
                    timed_out: true,
                    ..gio(None)
                },
                Outcome::Error,
                format!("se agotó el tiempo límite{maybe}"),
            ),
            (
                CmdOutput {
                    signal: Some(9),
                    ..gio(None)
                },
                Outcome::Error,
                format!("gio no terminó bien{maybe}"),
            ),
            (
                CmdOutput {
                    launch_error: Some("no se pudo lanzar".to_owned()),
                    ..gio(None)
                },
                Outcome::Error,
                "no se pudo lanzar; no se mandó nada a la papelera".to_owned(),
            ),
        ] {
            let got = trash_text(&out);
            assert_eq!((got.outcome, got.content), (outcome, text));
            assert_eq!(got.exit_code, out.exit_code);
        }
    }

    // ---- F2-U09: G2, ronda 2 ----

    #[tokio::test]
    async fn a_write_cancelled_through_run_waits_for_what_its_thread_did() {
        // Si `run` no pasara `changes_disk`, respondería «[cancelado]» sin esperar a la copia.
        let fx = fx();
        let src = fx.file("grande.bin", vec![0u8; 4 * CHUNK as usize]);
        let a = allow(&fx, copy_to(&src, &fx.h("copia.bin")));
        let cancel = CancellationToken::new();
        // `run` lanza el hilo y espera; luego se cancela, con la copia aún en marcha.
        let (out, ()) = tokio::join!(run(&a, &cancel), async {
            tokio::task::yield_now().await;
            cancel.cancel();
        });
        assert_ne!(out.content, CANCELLED, "no esperó al hilo");
    }

    #[test]
    fn a_cancelled_copy_does_not_remove_what_took_the_place_of_its_half_file() {
        use std::io::Write;
        let fx = fx();
        let dest = fx.h("b.txt");
        let other = fx.file("otro.txt", "del usuario");
        // El hilo crea `b.txt` y se queda leyendo de la tubería; mientras, otro inodo ocupa el nombre.
        let (rx, mut tx) = std::io::pipe().expect("tubería");
        let dir = File::open(&fx.env.home).expect("abrir el home");
        let cancel = CancellationToken::new();
        let copy = std::thread::spawn({
            let (dest, cancel) = (dest.clone(), cancel.clone());
            move || copy_file(rx.into(), 0o644, dir.as_fd(), "b.txt", &dest, &cancel)
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while fs::symlink_metadata(&dest).is_err() {
            assert!(std::time::Instant::now() < deadline, "no se creó b.txt");
            std::thread::sleep(Duration::from_millis(5));
        }
        fs::rename(&other, &dest).expect("sustituir b.txt");
        cancel.cancel();
        // Un byte y el fin de la tubería: la lectura acaba y el bucle ve `cancel`.
        tx.write_all(b"x").expect("escribir en la tubería");
        drop(tx);
        let out = copy
            .join()
            .expect("el hilo de la copia")
            .expect_err("debía cancelarse");
        assert_eq!(
            (out.outcome, out.content.as_str()),
            (
                Outcome::Cancelled,
                "copia cancelada; quedó un archivo a medias en el destino"
            )
        );
        assert_eq!(fs::read_to_string(&dest).expect("sigue ahí"), "del usuario");
    }

    #[tokio::test]
    async fn a_write_whose_thread_panics_says_to_check_the_destination() {
        for (writes, text) in [
            (false, "no se pudo completar"),
            (
                true,
                "no se pudo completar; puede haber quedado hecho a medias: comprueba el destino",
            ),
        ] {
            let cancel = CancellationToken::new();
            let job = off_thread(|| -> u8 { panic!("pánico de prueba") }, &cancel, writes);
            let out = job.await.expect_err("debía fallar");
            assert_eq!((out.outcome, out.content.as_str()), (Outcome::Error, text));
        }
    }

    // ---- F2-U10: `write` con diff (RED: `prepare` y `Write` aún no existen de verdad) ----

    /// Nombres de una carpeta, ordenados: sirve para ver que no sobra ningún temporal.
    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(dir)
            .expect("leer carpeta")
            .map(|e| {
                e.expect("entrada")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        v.sort();
        v
    }

    fn prepared(fx: &Fx, path: &Path, content: &str) -> Result<Action, PrepareError> {
        prepare(Action::Fs(FsAction::write(path, content)), &fx.env)
    }

    /// La escritura ya preparada, lista para autorizar.
    fn ready(fx: &Fx, path: &Path, content: &str) -> FsAction {
        match prepared(fx, path, content).expect("debía prepararse") {
            Action::Fs(a) => a,
            other => panic!("no es de archivos: {other:?}"),
        }
    }

    fn plan_of(action: &FsAction) -> &crate::tools::WritePlan {
        match action {
            FsAction::Write { plan: Some(p), .. } => p,
            other => panic!("sin plan: {other:?}"),
        }
    }

    #[test]
    fn prepare_of_an_existing_file_gives_the_plus_minus_diff() {
        let fx = fx();
        let f = fx.file("a.txt", "a\nb\nc\n");
        let w = ready(&fx, &f, "a\nB\nc\n");
        let plan = plan_of(&w);
        assert_eq!((plan.added(), plan.removed()), (1, 1));
        let lines: Vec<&str> = plan.diff().lines().collect();
        assert!(lines.contains(&"-b"), "{}", plan.diff());
        assert!(lines.contains(&"+B"), "{}", plan.diff());
        assert!(lines.contains(&" a"), "contexto: {}", plan.diff());
        assert_eq!(fs::read_to_string(&f).expect("leer"), "a\nb\nc\n");
    }

    #[test]
    fn prepare_of_a_new_file_is_all_additions_and_creates_nothing() {
        let fx = fx();
        let f = fx.h("nuevo.txt");
        let w = ready(&fx, &f, "x\ny\n");
        let plan = plan_of(&w);
        assert_eq!((plan.added(), plan.removed()), (2, 0));
        let lines: Vec<&str> = plan.diff().lines().collect();
        assert!(
            lines.contains(&"+x") && lines.contains(&"+y"),
            "{}",
            plan.diff()
        );
        assert!(
            !lines
                .iter()
                .any(|l| l.starts_with('-') && !l.starts_with("---")),
            "{}",
            plan.diff()
        );
        assert!(names(&fx.env.home).is_empty(), "preparar no escribe");
    }

    #[test]
    fn prepare_accepts_an_original_of_exactly_the_cap() {
        let fx = fx();
        let f = fx.file("a.txt", vec![b'a'; WRITE_CAP]);
        assert!(prepared(&fx, &f, "b\n").is_ok());
    }

    #[test]
    fn prepare_rejects_an_original_over_the_cap() {
        let fx = fx();
        // Control positivo: lo normal sí se prepara, así el rechazo no es un fallo general.
        assert!(prepared(&fx, &fx.file("ok.txt", "a\n"), "b\n").is_ok());
        let f = fx.file("a.txt", vec![b'a'; WRITE_CAP + 1]);
        assert_eq!(
            prepared(&fx, &f, "b\n"),
            Err(PrepareError::Refused(
                "el archivo pasa de 256 KiB; no se escribió".into()
            ))
        );
    }

    // PT B: el tope del contenido nuevo en `prepare`, que también recibe acciones hechas a mano.
    #[test]
    fn prepare_takes_new_content_of_exactly_the_cap_and_refuses_one_byte_more() {
        let fx = fx();
        let f = fx.h("nuevo.txt");
        assert!(prepared(&fx, &f, &"a".repeat(WRITE_CAP)).is_ok());
        assert_eq!(
            prepared(&fx, &f, &"a".repeat(WRITE_CAP + 1)),
            Err(PrepareError::Refused(
                "el contenido nuevo pasa de 256 KiB; no se escribió".into()
            ))
        );
        assert!(names(&fx.env.home).is_empty());
    }

    #[test]
    fn prepare_rejects_an_original_that_is_not_utf8_or_has_nul() {
        let fx = fx();
        // Control positivo: lo normal sí se prepara, así el rechazo no es un fallo general.
        assert!(prepared(&fx, &fx.file("ok.txt", "a\n"), "b\n").is_ok());
        for (name, bytes) in [("bin", vec![0xff, 0xfe, 0x41]), ("nul", b"a\0b".to_vec())] {
            let f = fx.file(name, &bytes);
            assert!(prepared(&fx, &f, "x\n").is_err(), "{name}");
            assert_eq!(fs::read(&f).expect("leer"), bytes, "{name}: intacto");
        }
    }

    #[test]
    fn prepare_rejects_new_content_with_nul() {
        let fx = fx();
        // Control positivo: lo normal sí se prepara, así el rechazo no es un fallo general.
        assert!(prepared(&fx, &fx.file("ok.txt", "a\n"), "b\n").is_ok());
        let f = fx.h("nuevo.txt");
        assert!(prepared(&fx, &f, "a\0b").is_err());
        assert!(!f.exists());
    }

    #[test]
    fn prepare_rejects_a_final_name_that_is_a_link() {
        let fx = fx();
        let real = fx.file("real.txt", "x\n");
        let link = fx.h("enlace.txt");
        symlink(&real, &link).expect("symlink");
        let err = prepared(&fx, &link, "y\n").expect_err("un enlace no se escribe");
        assert!(err.to_string().contains("enlace"), "{err}");
        // También un enlace roto.
        let dangling = fx.h("roto.txt");
        symlink(fx.h("no-existe"), &dangling).expect("symlink");
        assert!(prepared(&fx, &dangling, "y\n").is_err());
        assert_eq!(fs::read_to_string(&real).expect("leer"), "x\n");
    }

    #[test]
    fn prepare_leaves_other_actions_untouched() {
        let fx = fx();
        let a = Action::Fs(read(&fx.h("a")));
        assert_eq!(prepare(a.clone(), &fx.env), Ok(a));
    }

    #[tokio::test]
    async fn an_unapproved_write_changes_nothing() {
        let fx = fx();
        let f = fx.file("a.txt", "viejo\n");
        let n = fx.h("nuevo.txt");
        for (path, content) in [(&f, "nuevo\n"), (&n, "x\n")] {
            let w = ready(&fx, path, content);
            assert!(authorize(Action::Fs(w), &fx.env, None).is_err());
        }
        assert_eq!(names(&fx.env.home), ["a.txt"]);
        assert_eq!(fs::read_to_string(&f).expect("leer"), "viejo\n");
    }

    #[tokio::test]
    async fn an_approved_write_replaces_the_content_and_reports_the_diff() {
        let fx = fx();
        let f = fx.file("a.txt", "a\nb\n");
        let w = ready(&fx, &f, "a\nc\n");
        let out = go(confirmed(&fx, w)).await;
        assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
        assert_eq!(out.content, "archivo escrito: +1/\u{2212}1");
        assert_eq!(fs::read_to_string(&f).expect("leer"), "a\nc\n");
        assert_eq!(names(&fx.env.home), ["a.txt"], "sin temporales");
    }

    #[tokio::test]
    async fn an_approved_write_creates_a_new_file() {
        let fx = fx();
        let f = fx.h("nuevo.txt");
        let w = ready(&fx, &f, "x\n");
        let out = go(confirmed(&fx, w)).await;
        assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
        assert_eq!(out.content, "archivo escrito: +1/\u{2212}0");
        assert_eq!(fs::read_to_string(&f).expect("leer"), "x\n");
        assert_eq!(names(&fx.env.home), ["nuevo.txt"]);
    }

    #[tokio::test]
    async fn a_file_changed_after_preparing_is_not_overwritten() {
        let fx = fx();
        let f = fx.file("a.txt", "a\nb\n");
        let w = ready(&fx, &f, "a\nc\n");
        let auth = confirmed(&fx, w);
        // Otro proceso lo cambia entre la preparación y la escritura (R-19).
        fs::write(&f, "cambiado por otro\n").expect("cambiar");
        let out = go(auth).await;
        assert_ne!(out.outcome, Outcome::Ok, "{}", out.content);
        assert!(
            out.content
                .contains("el archivo cambió desde que lo aprobaste"),
            "{}",
            out.content
        );
        assert_eq!(fs::read_to_string(&f).expect("leer"), "cambiado por otro\n");
        // Un error no deja el temporal.
        assert_eq!(names(&fx.env.home), ["a.txt"]);
    }

    #[tokio::test]
    async fn a_new_file_that_appears_after_preparing_is_not_overwritten() {
        let fx = fx();
        let f = fx.h("nuevo.txt");
        let w = ready(&fx, &f, "x\n");
        let auth = confirmed(&fx, w);
        fs::write(&f, "llegó antes\n").expect("crear");
        let out = go(auth).await;
        assert_ne!(out.outcome, Outcome::Ok, "{}", out.content);
        assert!(
            out.content
                .contains("el archivo cambió desde que lo aprobaste"),
            "{}",
            out.content
        );
        assert_eq!(fs::read_to_string(&f).expect("leer"), "llegó antes\n");
        assert_eq!(names(&fx.env.home), ["nuevo.txt"]);
    }

    #[tokio::test]
    async fn a_write_keeps_the_mode_of_the_original_and_uses_0644_for_a_new_file() {
        use std::os::unix::fs::PermissionsExt;
        let fx = fx();
        let f = fx.file("a.txt", "a\n");
        fs::set_permissions(&f, fs::Permissions::from_mode(0o600)).expect("chmod");
        let w = ready(&fx, &f, "b\n");
        assert_eq!(go(confirmed(&fx, w)).await.outcome, Outcome::Ok);
        let mode = |p: &Path| fs::metadata(p).expect("stat").permissions().mode() & 0o777;
        assert_eq!(mode(&f), 0o600);

        let n = fx.h("nuevo.txt");
        let w = ready(&fx, &n, "b\n");
        assert_eq!(go(confirmed(&fx, w)).await.outcome, Outcome::Ok);
        assert_eq!(mode(&n), 0o644);
    }

    #[tokio::test]
    async fn an_unprepared_write_is_not_executed() {
        let fx = fx();
        let f = fx.file("a.txt", "viejo\n");
        let out = go(confirmed(&fx, FsAction::write(&f, "nuevo\n"))).await;
        assert_eq!(out.outcome, Outcome::NotExecuted, "{}", out.content);
        assert!(out.content.contains("no preparado"), "{}", out.content);
        assert_eq!(fs::read_to_string(&f).expect("leer"), "viejo\n");
        assert_eq!(names(&fx.env.home), ["a.txt"]);
    }

    // ---- G2 de U10, ronda 1 ----

    // TD M1 y SEC M1: el plan solo vale para la ruta y el contenido con que se preparó.
    #[tokio::test]
    async fn a_plan_for_another_content_or_path_is_not_executed() {
        let fx = fx();
        let f = fx.file("a.txt", "viejo\n");
        let g = fx.file("b.txt", "otro\n");
        let swapped = |mut w: FsAction, to: &Path, text: &str| {
            if let FsAction::Write { path, content, .. } = &mut w {
                *path = to.to_path_buf();
                *content = text.to_owned();
            }
            w
        };
        for w in [
            swapped(ready(&fx, &f, "nuevo\n"), &f, "cambiado\n"),
            swapped(ready(&fx, &f, "nuevo\n"), &g, "nuevo\n"),
        ] {
            let out = go(confirmed(&fx, w)).await;
            assert_eq!(out.outcome, Outcome::NotExecuted, "{}", out.content);
            assert!(out.content.contains("no corresponde"), "{}", out.content);
        }
        assert_eq!(fs::read_to_string(&f).expect("leer"), "viejo\n");
        assert_eq!(fs::read_to_string(&g).expect("leer"), "otro\n");
        assert_eq!(names(&fx.env.home), ["a.txt", "b.txt"], "sin temporales");
    }

    // TD M2: un `{:?}` del plan o de la acción no vuelca el original.
    #[test]
    fn the_debug_of_a_prepared_write_does_not_carry_the_original() {
        let fx = fx();
        let f = fx.file("a.txt", "VIEJO-SECRETO\n");
        let w = ready(&fx, &f, "nuevo\n");
        assert!(plan_of(&w).diff().contains("VIEJO-SECRETO"), "control");
        let shown = format!("{w:?}");
        assert!(!shown.contains("VIEJO-SECRETO"), "{shown}");
        assert!(
            shown.contains("added: 1") && shown.contains("removed: 1"),
            "{shown}"
        );
    }

    // SEC M2: de una ruta protegida, el modelo no sabe por qué no se preparó; de una libre, sí.
    #[test]
    fn a_protected_path_that_cannot_be_prepared_gives_one_fixed_text() {
        let fx = fx();
        let hidden = PrepareError::Refused("no se pudo preparar el cambio".into());
        let free = fx.file("docs/a.bin", [0xff, 0xfe]);
        assert_eq!(
            prepared(&fx, &free, "x\n"),
            Err(PrepareError::Refused(NOT_TEXT.into()))
        );
        let binary = fx.file(".ssh/known_hosts", [0xff, 0xfe]);
        let same = fx.file(".bashrc", "alias x=y\n");
        let big = fx.file(".ssh/config", vec![b'a'; WRITE_CAP + 1]);
        // Un enlace libre hacia lo protegido es protegido.
        let link = fx.h("docs/enlace");
        symlink(&binary, &link).expect("symlink");
        for (path, content) in [
            (&binary, "x\n"),
            (&same, "alias x=y\n"),
            (&big, "x\n"),
            (&link, "x\n"),
        ] {
            assert_eq!(
                prepared(&fx, path, content),
                Err(hidden.clone()),
                "{path:?}"
            );
        }
        // Un fallo de disco también se oculta, pero sigue siendo `Failed`. Root lee el `0o000`: ahí
        // no hay fallo que probar (G2 de F2, PT M-3).
        if rustix::process::geteuid().is_root() {
            eprintln!("se salta el fallo de disco: root lee los archivos en modo 0o000");
            return;
        }
        use std::os::unix::fs::PermissionsExt;
        let closed = fx.file(".ssh/cerrado", "x\n");
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).expect("chmod 000");
        assert_eq!(
            prepared(&fx, &closed, "y\n"),
            Err(PrepareError::Failed("no se pudo preparar el cambio".into()))
        );
    }

    // SF M1: el motivo llega con su tipo, para que `gate` haga la fila que toca.
    #[test]
    fn prepare_tells_forbidden_refused_and_failed_apart() {
        use std::os::unix::fs::PermissionsExt;
        let fx = fx();
        fx.file(".ssh/authorized_keys", "CLAVE\n");
        symlink(fx.h(".ssh"), fx.h("atajo")).expect("symlink");
        assert!(matches!(
            prepared(&fx, &fx.h("atajo/authorized_keys"), "x\n"),
            Err(PrepareError::Forbidden(_))
        ));
        let bin = fx.file("a.bin", [0xff]);
        assert!(matches!(
            prepared(&fx, &bin, "x\n"),
            Err(PrepareError::Refused(_))
        ));
        assert_eq!(
            fs::read_to_string(fx.h(".ssh/authorized_keys")).expect("leer"),
            "CLAVE\n"
        );
        // Root lee el `0o000`: ahí no hay fallo que probar (G2 de F2, PT M-3).
        if rustix::process::geteuid().is_root() {
            eprintln!("se salta el fallo de disco: root lee los archivos en modo 0o000");
            return;
        }
        let closed = fx.file("cerrado.txt", "x\n");
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).expect("chmod 000");
        assert_eq!(
            prepared(&fx, &closed, "y\n"),
            Err(PrepareError::Failed("no hay permiso para abrirlo".into()))
        );
    }

    // SF M3: tras el `rename` el archivo ya cambió: un `fsync` fallido de la carpeta no es un error.
    #[test]
    fn a_failed_folder_fsync_after_the_rename_is_still_a_success_with_a_warning() {
        let fx = fx();
        let f = fx.file("a.txt", "a\n");
        let w = ready(&fx, &f, "b\n");
        let plan = plan_of(&w);
        assert_eq!(written(plan, Ok(()), &f), "archivo escrito: +1/\u{2212}1");
        assert_eq!(
            written(plan, Err(Errno::IO), &f),
            "archivo escrito: +1/\u{2212}1; no se pudo confirmar en disco"
        );
    }

    // SF B6: escribir lo mismo que ya hay no pide aprobación; un archivo nuevo vacío sí se prepara.
    #[test]
    fn writing_the_same_content_is_refused_without_asking() {
        let fx = fx();
        let f = fx.file("a.txt", "igual\n");
        assert_eq!(
            prepared(&fx, &f, "igual\n"),
            Err(PrepareError::Refused(
                "no hay cambios; no se escribió".into()
            ))
        );
        assert!(prepared(&fx, &fx.h("vacio.txt"), "").is_ok());
        assert_eq!(names(&fx.env.home), ["a.txt"]);
    }

    // PT M: el mismo tamaño y el mismo `mtime` no bastan; cuenta el inodo.
    #[tokio::test]
    async fn a_replacement_with_the_same_size_and_mtime_but_another_inode_is_stale() {
        let fx = fx();
        let f = fx.file("a.txt", "abc\n");
        let auth = confirmed(&fx, ready(&fx, &f, "xyz\n"));
        let mtime = fs::metadata(&f).expect("stat").modified().expect("mtime");
        let other = fx.file("otro.txt", "ABC\n");
        fs::File::options()
            .write(true)
            .open(&other)
            .expect("abrir")
            .set_modified(mtime)
            .expect("mtime");
        fs::rename(&other, &f).expect("sustituir");
        let out = go(auth).await;
        assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
        assert!(
            out.content.contains("cambió desde que lo aprobaste"),
            "{}",
            out.content
        );
        assert_eq!(fs::read_to_string(&f).expect("leer"), "ABC\n");
        assert_eq!(names(&fx.env.home), ["a.txt"]);
    }

    // PT M: un cambio que solo toca `ctime` (chmod y vuelta) también invalida el sello.
    #[tokio::test]
    async fn a_change_of_only_the_ctime_is_stale() {
        use std::os::unix::fs::PermissionsExt;
        let fx = fx();
        let f = fx.file("a.txt", "abc\n");
        let auth = confirmed(&fx, ready(&fx, &f, "xyz\n"));
        let mode = fs::metadata(&f).expect("stat").permissions().mode();
        // `ctime` va por ticks del reloj del núcleo (hasta 10 ms): sin esperar, podría no cambiar.
        std::thread::sleep(Duration::from_millis(30));
        fs::set_permissions(&f, fs::Permissions::from_mode(0o600)).expect("chmod");
        fs::set_permissions(&f, fs::Permissions::from_mode(mode)).expect("chmod de vuelta");
        let out = go(auth).await;
        assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
        assert!(
            out.content.contains("cambió desde que lo aprobaste"),
            "{}",
            out.content
        );
        assert_eq!(fs::read_to_string(&f).expect("leer"), "abc\n");
    }
}
