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

use crate::exec::ToolOutput;
use crate::policy::risk::PolicyEnv;
use crate::policy::{Authorized, Clearance};
use crate::tools::{Action, CANCELLED, FsAction, Halted, blocking, done};
use dayana_common::db::Outcome;
use rustix::fs::{OFlags, StatVfs, Statx};
use std::sync::atomic::AtomicU64;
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
/// Lo que `copy` deja libre como mínimo en el disco del destino: sin espacio fallan SQLite y `actions`.
/// En MiB, para que el texto de `copy_file` diga siempre la misma cifra.
const MIN_FREE_MIB: u64 = 512;
const MIN_FREE: u64 = MIN_FREE_MIB << 20;
/// Lo más que mide el original o el contenido nuevo de un `write` (256 KiB, incluidos): el diff de
/// los dos se calcula en memoria y sin plazo.
// shortcut: sin plazo, Myers con 1 MiB de líneas repetidas al azar tarda 8 s en release, y la feature `std` de `similar`, que lo da, mete `bstr` en Cargo.lock; con este tope el peor caso medido es de 1,2 s; activar `std` con un plazo de 2 s si hace falta escribir archivos mayores
pub(crate) const WRITE_CAP: usize = 256 * 1024;
/// Lo más que mide un archivo que se sube a Drive (MC-03, ADR-52): se lee entero a memoria.
const MAX_UPLOAD: u64 = 25 * 1024 * 1024;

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

/// Copiar `size` bytes deja al menos [`MIN_FREE`] de los `free` que hay. Sin `saturating_add`: con él,
/// un tamaño enorme cabría en un disco que diga `u64::MAX` libres.
fn room(size: u64, free: u64) -> bool {
    size.checked_add(MIN_FREE).is_some_and(|need| need <= free)
}

/// Los bytes libres para el usuario de un disco; 0 si la cuenta desborda, porque entonces no se sabe
/// cuánto hay (falla cerrado).
fn free_space(st: &StatVfs) -> u64 {
    st.f_bavail.checked_mul(st.f_frsize).unwrap_or(0)
}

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

/// Sello del original de un `write` al prepararlo: `(dev, ino, tamaño, mtime, ctime, modo, enlaces,
/// grupo)`.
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
    /// El inodo nuevo nace con el egid del demonio (o el grupo de la carpeta, si tiene setgid);
    /// `replace` le pone este.
    gid: u32,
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
            gid: st.stx_gid,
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

mod attach;
mod guard;
mod pdf;
mod prepare;
mod read;
mod trash;
mod write;

pub(crate) use attach::{Attached, read_attachment};
pub(crate) use guard::read_upload;
#[cfg(test)]
pub(crate) use pdf::TEST_DIRS as PDF_TEST_DIRS;
pub(crate) use pdf::{PdfError, extract};
pub use prepare::{PrepareError, prepare};
use read::{list, read, search};
pub(crate) use trash::trash;
#[cfg(test)]
pub(crate) use write::create_download;
pub(crate) use write::{NewDownload, check_download_off, create_download_off};
use write::{copy_path, mkdir_all, move_path, write_file};

#[cfg(test)]
mod tests;
