//! Adjuntos del chat (PN4a, ADR-61 puntos 1-9; el PDF, bloque P1-P10).
//!
//! Lee un archivo que el usuario adjuntó con el mismo camino probado que `fs read`
//! (`protection` y `open_checked`, TOCTOU incluido) y decide qué es por sus **bytes mágicos**, no
//! por la extensión. La política de rutas vive aquí y no en la ventana: el demonio es la frontera
//! de confianza (ADR-61 punto 2). Un rechazo no ejecutó nada y no escribe en la BD.

use super::Ctx;
use super::guard::open_checked;
use crate::policy::paths::{Access, Protection, protection};
use crate::policy::risk::PolicyEnv;
use rustix::fs::{FileType, Stat};
use std::io::Read;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

/// Lo más que puede medir una imagen adjunta (5 MiB): el límite común de los proveedores (ADR-61
/// punto 3).
// shortcut: imagen de 5 MiB como mucho, sin redimensionar; redimensionar si un proveedor la rechaza por tamaño
const IMAGE_MAX_BYTES: u64 = 5 * 1024 * 1024;
/// Los bytes mágicos están en los 12 primeros: `%PDF-`, PNG, JPEG, GIF y el `RIFF….WEBP` de WebP.
const MAGIC_LEN: usize = 12;

/// Un adjunto ya comprobado.
#[derive(Debug)]
pub(crate) enum Attached {
    /// Texto UTF-8 sin NUL, hasta `READ_CAP`, ya con «recortado: N de M bytes» si hacía falta.
    Text(String),
    /// Una imagen entera (≤ 5 MiB), con el mime que dicen sus bytes.
    Image { mime: &'static str, data: Arc<[u8]> },
    /// Un PDF abierto y comprobado: el llamador lanza `pdf::extract` con este descriptor.
    Pdf { fd: OwnedFd, real: PathBuf },
    /// Una ruta protegida (`Confirm`): **no se abre** (ADR-61 punto 3).
    Protected,
}

/// Por qué no se puede adjuntar. Los mensajes son fijos y nunca llevan la ruta real.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// Ruta `Never`.
    Never,
    /// Bajo el portal de documentos, que esconde la ruta real (R-117).
    Portal,
    /// Ni texto, ni imagen admitida, ni PDF.
    NotAdmitted,
    /// Una imagen de más de 5 MiB.
    TooBig,
    /// Un PDF en una ruta `Confirm`: `fs read` no lee PDF, así que no hay salida con aprobación.
    PdfProtected,
    /// No existe, no es un archivo normal, falló la E/S o la ruta cambió tras un enlace.
    Unreadable,
}

impl Refusal {
    /// El texto fijo que ve el usuario (ADR-61 y su bloque de PDF).
    pub(crate) fn message(&self) -> &'static str {
        match self {
            Refusal::Never | Refusal::Unreadable => "Ese archivo no se puede leer",
            Refusal::Portal => "Elige el archivo desde su carpeta",
            Refusal::NotAdmitted => "Solo puedo leer texto, imágenes (PNG, JPEG, WebP, GIF) o PDF",
            Refusal::TooBig => "La imagen pasa de 5 MB",
            Refusal::PdfProtected => {
                "Ese PDF está en una carpeta protegida; cópialo a otra para adjuntarlo"
            }
        }
    }
}

/// Lee el adjunto de `path` (bloqueante: va en `spawn_blocking`). No escribe nada en la BD.
///
/// El portal se mira sobre la ruta pedida **y** sobre la real, así que un enlace a
/// `/run/user/<uid>/doc/` tampoco se cuela. Un adjunto nunca trae aprobación (`approved = false`):
/// si la ruta real pasó a `Confirm` o `Never` tras un enlace, `open_checked` no abre y sale el
/// mensaje fijo de [`Refusal::Unreadable`], sin la ruta real.
pub(crate) fn read_attachment(
    path: &Path,
    env: &PolicyEnv,
    cancel: &CancellationToken,
) -> Result<Attached, Refusal> {
    if in_document_portal(path, env.uid) {
        return Err(Refusal::Portal);
    }
    match protection(path, Access::Read, env) {
        Protection::Never => return Err(Refusal::Never),
        // Sin abrir no hay bytes mágicos: el PDF se reconoce aquí por la extensión. Uno sin ella
        // va como `Protected` y `fs read` lo rechaza después por no ser texto (falla cerrado).
        Protection::Confirm if has_pdf_extension(path) => return Err(Refusal::PdfProtected),
        Protection::Confirm => return Ok(Attached::Protected),
        Protection::Free => {}
    }
    // `Ctx::new` exige una `Authorized`, que un adjunto no tiene: se arma a mano, sin aprobación.
    let ctx = Ctx {
        env: env.clone(),
        approved: false,
        cancel: cancel.clone(),
    };
    let (fd, st, real) = match open_checked(path, Access::Read, &[FileType::RegularFile], &ctx) {
        Ok(open) => open,
        Err(out) => {
            tracing::warn!(motivo = ?out.content, "adjunto: no se pudo abrir");
            return Err(Refusal::Unreadable);
        }
    };
    if in_document_portal(&real, env.uid) {
        return Err(Refusal::Portal);
    }
    let magic = read_magic(&fd).map_err(|e| {
        tracing::warn!(error = %e, "adjunto: no se pudieron leer los primeros bytes");
        Refusal::Unreadable
    })?;
    if let Some(mime) = image_mime(&magic) {
        return image(fd, &st, mime);
    }
    if magic.starts_with(b"%PDF-") {
        return Ok(Attached::Pdf { fd, real });
    }
    // Lo que no es imagen ni PDF se lee como texto; si no lo es, no se admite.
    super::read::read_text(fd, &st, path)
        .map(Attached::Text)
        .map_err(|_| Refusal::NotAdmitted)
}

/// ¿Está `path` bajo el portal de documentos del usuario (`/run/user/<uid>/doc/`, R-117)? El `uid`
/// sale del `PolicyEnv`, no de `$XDG_RUNTIME_DIR`, que puede faltar en el demonio.
fn in_document_portal(path: &Path, uid: u32) -> bool {
    path.starts_with(format!("/run/user/{uid}/doc"))
}

fn has_pdf_extension(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
}

/// Los primeros [`MAGIC_LEN`] bytes con `pread`: el desplazamiento del descriptor no se mueve y la
/// lectura entera empieza en 0.
fn read_magic(fd: &OwnedFd) -> rustix::io::Result<Vec<u8>> {
    let mut buf = vec![0u8; MAGIC_LEN];
    let n = rustix::io::pread(fd, &mut buf, 0)?;
    buf.truncate(n);
    Ok(buf)
}

/// El mime de una imagen admitida por sus bytes mágicos.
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

/// La imagen entera, o [`Refusal::TooBig`] si el `fstat` o la lectura pasan de 5 MiB.
fn image(fd: OwnedFd, st: &Stat, mime: &'static str) -> Result<Attached, Refusal> {
    if u64::try_from(st.st_size).map_or(true, |n| n > IMAGE_MAX_BYTES) {
        return Err(Refusal::TooBig);
    }
    let data = read_capped(std::fs::File::from(fd))?;
    Ok(Attached::Image {
        mime,
        data: Arc::from(data),
    })
}

/// Lee como mucho 5 MiB + 1 bytes: si sale el byte de más, el archivo creció tras el `fstat` y se
/// rechaza entero (no se trocea una imagen).
fn read_capped(r: impl Read) -> Result<Vec<u8>, Refusal> {
    let mut data = Vec::new();
    r.take(IMAGE_MAX_BYTES + 1)
        .read_to_end(&mut data)
        .map_err(|e| {
            tracing::warn!(error = %e, "adjunto: no se pudo leer la imagen");
            Refusal::Unreadable
        })?;
    if data.len() as u64 > IMAGE_MAX_BYTES {
        return Err(Refusal::TooBig);
    }
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_portal_is_refused_on_the_requested_or_the_real_path() {
        assert!(in_document_portal(Path::new("/run/user/1000/doc"), 1000));
        assert!(in_document_portal(
            Path::new("/run/user/1000/doc/ab12/foto.png"),
            1000
        ));
        // La comprobación de la ruta real tras `open_checked` usa la misma función.
        assert!(!in_document_portal(
            Path::new("/run/user/1000/docs/x"),
            1000
        ));
        assert!(!in_document_portal(Path::new("/run/user/1001/doc/x"), 1000));
        assert!(!in_document_portal(Path::new("/home/u/doc/x"), 1000));
    }

    #[test]
    fn image_over_5_mib_read_by_take_is_refused_even_if_fstat_lied() {
        // El `fstat` dijo que cabía, pero el archivo creció: la lectura trae el byte de más.
        let grown = std::io::repeat(0).take(IMAGE_MAX_BYTES + 100);
        assert_eq!(read_capped(grown), Err(Refusal::TooBig));
        let exact = std::io::repeat(0).take(IMAGE_MAX_BYTES);
        assert_eq!(
            read_capped(exact).map(|d| d.len() as u64),
            Ok(IMAGE_MAX_BYTES)
        );
    }

    #[test]
    fn magic_bytes_decide_the_image_type() {
        let cases: [(&[u8], Option<&str>); 7] = [
            (b"\x89PNG\r\n\x1a\nxxxx", Some("image/png")),
            (b"\xFF\xD8\xFF\xE0", Some("image/jpeg")),
            (b"RIFF\0\0\0\0WEBP", Some("image/webp")),
            (b"RIFF\0\0\0\0WAVE", None),
            (b"GIF89a", Some("image/gif")),
            (b"GIF87a", Some("image/gif")),
            (b"%PDF-1.7", None),
        ];
        for (magic, want) in cases {
            assert_eq!(image_mime(magic), want, "{magic:?}");
        }
    }
}
