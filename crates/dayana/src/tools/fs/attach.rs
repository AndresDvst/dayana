//! Adjuntos del chat (PN4a, ADR-61 puntos 1-9; PN4p para el PDF).
//!
//! Lee un archivo que el usuario adjuntó, con el mismo camino probado que `fs read`
//! (`open_checked`/`protection`, TOCTOU incluido), y decide qué es por sus **bytes mágicos**, no por
//! la extensión. La política de rutas vive aquí y no en la ventana: el demonio es la frontera de
//! confianza (ADR-61 punto 2).
//!
//! Un rechazo (`Never`, el portal, un tipo no admitido, un tamaño, sin visión) no ejecutó nada y no
//! escribe en la BD: solo deja un `warn!` al llamador. El texto se lee como extracto (8 KiB) y la
//! imagen va entera si pesa 5 MiB o menos. Un PDF se devuelve abierto para que el llamador lance
//! `pdf::extract` (async, con el `CommandRunner`).

use super::guard::open_checked;
use super::{Ctx, READ_CAP};
use crate::policy::paths::{Access, Protection, protection};
use crate::policy::risk::PolicyEnv;
use crate::tools::fs::pdf::PdfError;
use rustix::fs::{FileType, Stat};
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

/// Lo más que puede medir una imagen adjunta (5 MiB): el límite común de los proveedores (ADR-61
/// punto 3).
const IMAGE_MAX_BYTES: u64 = 5 * 1024 * 1024;
/// Los bytes mágicos se leen de los primeros 12: `%PDF-`, PNG/JPEG/GIF y el `RIFF….WEBP` de WebP.
const MAGIC_LEN: usize = 12;

/// Lo que se pudo leer de un adjunto, ya comprobado.
#[derive(Debug)]
pub(crate) enum Attached {
    /// Un archivo de texto (UTF-8 sin NUL), hasta [`READ_CAP`]. `body` ya viene con «recortado».
    Text {
        name: String,
        path: PathBuf,
        body: String,
    },
    /// Una imagen entera (≤ 5 MiB), con su mime real (por bytes mágicos).
    Image {
        name: String,
        path: PathBuf,
        mime: &'static str,
        data: Arc<[u8]>,
    },
    /// Un PDF abierto y comprobado: el llamador lanza `pdf::extract` con este descriptor.
    Pdf {
        name: String,
        path: PathBuf,
        fd: OwnedFd,
        real: PathBuf,
    },
    /// Un archivo de una ruta protegida (`Confirm`): **no se abre**. El llamador usa el texto fijo
    /// de ADR-61 punto 3.
    Protected { path: PathBuf },
}

/// Por qué no se pudo leer un adjunto. Los mensajes son fijos (ADR-61): el llamador los pasa a
/// `TurnError::AttachRefused` (o `AttachFailed` con un `PdfError`).
#[derive(Debug)]
pub(crate) enum Refusal {
    /// Ruta `Never`: no se lee nunca.
    Never,
    /// Una ruta bajo `$XDG_RUNTIME_DIR/doc/`: el portal de documentos esconde la ruta real.
    Portal,
    /// Un tipo que no es texto ni imagen admitida.
    NotAdmitted,
    /// Una imagen que pasa de 5 MiB.
    TooBig,
    /// Un PDF en una ruta protegida (`Confirm`).
    PdfProtected,
    /// El archivo abrió pero leerlo falló (I/O, no es texto, una carpeta).
    Unreadable,
    /// `pdftotext` no pudo con el PDF (PN4p).
    Pdf(PdfError),
}

impl Refusal {
    /// El texto fijo que ve el usuario, según ADR-61.
    pub(crate) fn message(&self) -> String {
        match self {
            Refusal::Never => "Ese archivo no se puede leer".to_owned(),
            Refusal::Portal => "Elige el archivo desde su carpeta".to_owned(),
            Refusal::NotAdmitted => {
                "Solo puedo leer texto, imágenes (PNG, JPEG, WebP, GIF) o PDF".to_owned()
            }
            Refusal::TooBig => "La imagen pasa de 5 MB".to_owned(),
            Refusal::PdfProtected => {
                "Ese PDF está en una carpeta protegida; cópialo a otra para adjuntarlo".to_owned()
            }
            Refusal::Unreadable => "Ese archivo no se puede leer".to_owned(),
            Refusal::Pdf(e) => e.message().to_owned(),
        }
    }
}

/// Lee el adjunto en `path` (bloqueante): `spawn_blocking` como el resto del disco. Devuelve el
/// archivo comprobado o un [`Refusal`]. No escribe nada en la BD.
///
/// El rechazo del portal y la comprobación de bytes mágicos van sobre la ruta **pedida y la real**,
/// así que un enlace a `/run/user/<uid>/doc/` tampoco se cuela.
pub(crate) fn read_attachment(
    path: &Path,
    env: &PolicyEnv,
    cancel: &CancellationToken,
) -> Result<Attached, Refusal> {
    if cancel.is_cancelled() {
        // Cancelado antes de abrir: se trata como rechazo de lectura, sin fila.
        return Err(Refusal::Unreadable);
    }
    match protection(path, Access::Read, env) {
        Protection::Never => return Err(Refusal::Never),
        Protection::Confirm => {
            // No se abre: el llamador decide el texto fijo. Un PDF en `Confirm` no tiene salida
            // (`fs read` no lee PDF), así que se rechaza por su extensión; el resto, con el texto
            // fijo de ADR-61 punto 3 (el llamador lo pone desde `Attached::Protected`).
            if path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
            {
                return Err(Refusal::PdfProtected);
            }
            return Ok(Attached::Protected {
                path: path.to_path_buf(),
            });
        }
        Protection::Free => {}
    }
    // `approved = false`: un adjunto nunca trae una aprobación. El `Ctx` se arma a mano porque
    // `Ctx::new` (privado) exige una `Authorized` y no hay ninguna aquí.
    let ctx = Ctx {
        env: env.clone(),
        approved: false,
        cancel: cancel.clone(),
    };
    let (fd, st, real) = match open_checked(path, Access::Read, &[FileType::RegularFile], &ctx) {
        Ok(open) => open,
        Err(_) => return Err(Refusal::Unreadable),
    };
    // Portal de documentos: si la ruta pedida o la real caen bajo `/run/user/<uid>/doc/`.
    if in_document_portal(path, env.uid) || in_document_portal(&real, env.uid) {
        return Err(Refusal::Portal);
    }
    let magic = read_magic(&fd).map_err(|_| Refusal::Unreadable)?;
    if let Some(mime) = image_mime(&magic) {
        return image(fd, st, &real, mime);
    }
    if magic.starts_with(b"%PDF-") {
        return Ok(Attached::Pdf {
            name: file_name(&real),
            path: real.clone(),
            fd,
            real,
        });
    }
    text(fd, st, path)
}

/// La ruta está bajo el portal de documentos del usuario, `$XDG_RUNTIME_DIR/doc/` (ADR-61 punto 3,
/// R-117). El `uid` viene del `PolicyEnv`; el directorio real (`/run/user/<uid>/doc/`).
fn in_document_portal(path: &Path, uid: u32) -> bool {
    let portal = PathBuf::from(format!("/run/user/{uid}/doc"));
    path.starts_with(&portal)
}

/// Los primeros [`MAGIC_LEN`] bytes del descriptor, sin mover su desplazamiento (`pread`).
fn read_magic(fd: &OwnedFd) -> Result<Vec<u8>, std::io::Error> {
    let mut buf = vec![0u8; MAGIC_LEN];
    // `pread`/`read_at` deja el offset donde estaba: el descriptor se reutiliza para leer entero.
    let n = rustix::fs::pread(fd, &mut buf, 0).map_err(std::io::Error::from)?;
    buf.truncate(n);
    Ok(buf)
}

/// El mime de una imagen por sus bytes mágicos: PNG, JPEG, WebP o GIF.
fn image_mime(magic: &[u8]) -> Option<&'static str> {
    if magic.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some("image/png")
    } else if magic.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if magic.starts_with(b"RIFF") && magic.get(8..12) == Some(b"WEBP") {
        Some("image/webp")
    } else if magic.starts_with(b"GIF87a") || magic.starts_with(b"GIF89a") {
        Some("image/gif")
    } else {
        None
    }
}

/// La imagen entera si pesa ≤ 5 MiB; si no, [`Refusal::TooBig`]. Se lee un byte más que el tope, así
/// un `fstat` desfasado no deja pasar una imagen mayor.
fn image(
    fd: OwnedFd,
    st: Stat,
    real: &Path,
    mime: &'static str,
) -> Result<Attached, Refusal> {
    if st.st_size < 0 || st.st_size as u64 > IMAGE_MAX_BYTES {
        return Err(Refusal::TooBig);
    }
    let mut data = Vec::with_capacity(st.st_size as usize);
    use std::io::Read;
    match (&std::fs::File::from(fd)).take(IMAGE_MAX_BYTES + 1).read_to_end(&mut data) {
        Ok(_) if data.len() as u64 <= IMAGE_MAX_BYTES => Ok(Attached::Image {
            name: file_name(real),
            path: real.to_path_buf(),
            mime,
            data: Arc::from(data),
        }),
        // Creció entre el `fstat` y la lectura: se rechaza, no se trocea una imagen.
        Ok(_) => Err(Refusal::TooBig),
        Err(_) => Err(Refusal::Unreadable),
    }
}

/// El texto del adjunto con la misma lógica que `fs read` (8 KiB, UTF-8 sin NUL, «recortado»).
fn text(fd: OwnedFd, st: Stat, path: &Path) -> Result<Attached, Refusal> {
    // Un tipo que no es texto ni imagen: PNG/JPEG/WebP/GIF y PDF ya se descartaron arriba. Un fallo
    // de lectura o un contenido que no es texto caen en el mismo rechazo fijo.
    match super::read::read_text(fd, &st, path) {
        Ok(body) => Ok(Attached::Text {
            name: file_name(path),
            path: path.to_path_buf(),
            body,
        }),
        Err(_) => Err(Refusal::NotAdmitted),
    }
}

/// El nombre final de una ruta, sin el directorio; `?` si no tiene.
fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "(sin nombre)".to_owned())
}
