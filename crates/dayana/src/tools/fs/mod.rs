//! `fs{search, read, list, mkdir, move, copy, write, trash}` (RF-07.2, RF-07.10, RF-05.6, RF-05.8,
//! D-14, CC-09.9).
//!
//! El trabajo de disco completo es el de Linux (`linux.rs`: `openat`, descriptores, `/proc/self/fd`).
//! Aquí viven los tipos que el código común necesita en las dos plataformas, `text.rs`, el texto y
//! el formato de `read` y `list`, y `search.rs`, los topes y el texto de `search`. Windows tiene de
//! momento `list`, `read`, `search`, `mkdir`, `move`, `copy` y `write` (`windows.rs` y `windows/write.rs`,
//! ADR-68: se clasifica y se lee o se escribe con el mismo *handle*, relativo a la carpeta madre), el
//! PDF adjunto (`pdf_windows.rs`) y, para lo demás, *stubs* que **fallan cerrado** (`unsupported.rs`).
//!
//! En Linux:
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

#[cfg(target_os = "linux")]
mod linux;
mod pdf;
#[cfg(windows)]
mod pdf_windows;
#[cfg(any(target_os = "linux", windows))]
mod search;
mod text;
#[cfg(windows)]
mod unsupported;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "linux")]
pub(crate) use linux::{
    Attached, NewDownload, PdfError, REOPEN, check_download_off, create_download_off, extract,
    read_attachment, read_upload, trash,
};
#[cfg(all(test, target_os = "linux"))]
pub(crate) use linux::{PDF_TEST_DIRS, create_download};
#[cfg(target_os = "linux")]
pub use linux::{prepare, run};
#[cfg(windows)]
pub(crate) use pdf::PdfError;
#[cfg(windows)]
pub(crate) use pdf_windows::{extract, read_attachment};
#[cfg(windows)]
pub use unsupported::prepare;
#[cfg(windows)]
pub(crate) use unsupported::{
    Attached, NewDownload, check_download_off, create_download_off, read_upload,
};
#[cfg(windows)]
pub use windows::run;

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

/// Lo más que mide el original o el contenido nuevo de un `write` (256 KiB, incluidos): el diff de
/// los dos se calcula en memoria y sin plazo.
// shortcut: sin plazo, Myers con 1 MiB de líneas repetidas al azar tarda 8 s en release, y la feature `std` de `similar`, que lo da, mete `bstr` en Cargo.lock; con este tope el peor caso medido es de 1,2 s; activar `std` con un plazo de 2 s si hace falta escribir archivos mayores
pub(crate) const WRITE_CAP: usize = 256 * 1024;

/// Sello del original de un `write` al prepararlo: `(dev, ino, tamaño, mtime, ctime, modo, enlaces,
/// grupo)`.
/// Si al escribir no es el mismo, otro lo cambió (R-19). `ctime` no lo puede fijar el usuario.
/// En Windows (`windows/write.rs`, `seal_of`) se rellena con el volumen, el FileId, el tamaño, el
/// `LastWriteTime` y los enlaces (en `gid`); el resto, a 0.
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
    /// Su dueño, que es el usuario del demonio, no tiene permiso de escritura.
    pub(super) fn read_only(&self) -> bool {
        self.mode & 0o200 == 0
    }

    pub(super) fn hard_linked(&self) -> bool {
        self.nlink > 1
    }
}
