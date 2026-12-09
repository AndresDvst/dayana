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
use crate::tools::fs::text::{TextError, read_text};
use rustix::fs::{FileType, Stat};
use std::fs::File;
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

/// Un adjunto ya comprobado. Su `Debug` (a mano) no vuelca ni los bytes ni la ruta real.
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

impl std::fmt::Debug for Attached {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Attached::Text(t) => write!(f, "Text({} bytes)", t.len()),
            Attached::Image { mime, data } => write!(f, "Image({mime}, {} bytes)", data.len()),
            Attached::Pdf { .. } => f.write_str("Pdf"),
            Attached::Protected => f.write_str("Protected"),
        }
    }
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
    /// No es absoluta, no existe, no es un archivo normal, falló la E/S, cambió mientras se leía o
    /// la ruta cambió tras un enlace.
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
    let portal = PathBuf::from(format!("/run/user/{}/doc", env.uid));
    read_attachment_in(path, env, cancel, &portal)
}

/// [`read_attachment`] con la raíz del portal como parámetro, para probar el enlace a él con un
/// `TempDir` (en la VPS no se puede crear `/run/user/<uid>/doc`).
fn read_attachment_in(
    path: &Path,
    env: &PolicyEnv,
    cancel: &CancellationToken,
    portal: &Path,
) -> Result<Attached, Refusal> {
    // La frontera de confianza es el demonio, no D-Bus: una ruta relativa dependería del `cwd`.
    if !path.is_absolute() {
        tracing::warn!("adjunto: la ruta no es absoluta");
        return Err(Refusal::Unreadable);
    }
    if path.starts_with(portal) {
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
    if real.starts_with(portal) {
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
    text(fd, &st)
}

/// Lo que no es imagen ni PDF se lee como texto: si no lo es, no se admite; si falla la E/S, no se
/// puede leer (y se avisa sin el contenido).
fn text(fd: OwnedFd, st: &Stat) -> Result<Attached, Refusal> {
    read_text(File::from(fd), st.st_size)
        .map(Attached::Text)
        .map_err(|e| match e {
            TextError::NotText => Refusal::NotAdmitted,
            TextError::Io(e) => {
                tracing::warn!(error = %e, "adjunto: no se pudo leer el texto");
                Refusal::Unreadable
            }
        })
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

/// La imagen entera, o [`Refusal::TooBig`] si el `fstat` pasa de 5 MiB.
fn image(fd: OwnedFd, st: &Stat, mime: &'static str) -> Result<Attached, Refusal> {
    let size = match usize::try_from(st.st_size) {
        Ok(n) if n as u64 <= IMAGE_MAX_BYTES => n,
        _ => return Err(Refusal::TooBig),
    };
    let data = read_exact_size(std::fs::File::from(fd), size)?;
    Ok(Attached::Image { mime, data })
}

/// Lee exactamente `size` bytes (el `fstat`, ya ≤ 5 MiB) directos a un `Arc<[u8]>`, sin la copia de
/// pasar un `Vec` a `Arc`, y uno más para saber si el archivo creció tras el `fstat`. Los dos
/// búferes son el tope: como mucho se piden `size + 1` bytes, así que un archivo que crece no se lee
/// entero. Si cambió de tamaño mientras se leía, se rechaza entero (no se trocea una imagen).
fn read_exact_size(mut r: impl Read, size: usize) -> Result<Arc<[u8]>, Refusal> {
    let unreadable = |e: std::io::Error| {
        tracing::warn!(error = %e, "adjunto: no se pudo leer la imagen");
        Refusal::Unreadable
    };
    // `repeat_n` sabe su longitud: el `Arc` se reserva una sola vez, ya con su tamaño final.
    let mut data: Arc<[u8]> = std::iter::repeat_n(0u8, size).collect();
    // Recién creado, este `Arc` es el único: `get_mut` siempre da `Some`.
    let Some(buf) = Arc::get_mut(&mut data) else {
        return Err(Refusal::Unreadable);
    };
    r.read_exact(buf).map_err(|e| {
        if e.kind() == std::io::ErrorKind::UnexpectedEof {
            tracing::warn!("adjunto: la imagen encogió mientras se leía");
            Refusal::Unreadable
        } else {
            unreadable(e)
        }
    })?;
    let mut extra = [0u8; 1];
    if r.read(&mut extra).map_err(unreadable)? > 0 {
        tracing::warn!("adjunto: la imagen creció mientras se leía");
        return Err(Refusal::Unreadable);
    }
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy(home: &Path) -> PolicyEnv {
        PolicyEnv {
            home: home.to_path_buf(),
            config_dir: home.join(".config/dayana"),
            data_dir: home.join(".local/share/dayana"),
            uid: 1000,
            daemon_pid: 1,
            tainted: true,
            apps_off: Default::default(),
            recent: Default::default(),
            claude_sig: crate::policy::risk::ClaudeSig::Trusted,
        }
    }

    /// El portal, pedido directamente o como ruta **real** tras un enlace simbólico desde una
    /// carpeta `Free`, se rechaza; la misma ruta fuera del portal sí se lee.
    #[test]
    fn the_portal_is_refused_on_the_requested_or_the_real_path() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let portal = tmp.path().join("doc");
        let home = tmp.path().join("home");
        std::fs::create_dir_all(portal.join("ab12")).expect("mkdir portal");
        std::fs::create_dir_all(&home).expect("mkdir home");
        let inside = portal.join("ab12/notas.txt");
        std::fs::write(&inside, "del portal").expect("escribir");
        let link = home.join("enlace.txt");
        std::os::unix::fs::symlink(&inside, &link).expect("enlace");
        let (env, cancel) = (policy(&home), CancellationToken::new());
        let read = |p: &Path| read_attachment_in(p, &env, &cancel, &portal);

        assert_eq!(read(&inside).map(|_| ()), Err(Refusal::Portal));
        assert_eq!(read(&link).map(|_| ()), Err(Refusal::Portal));
        // Sin el portal en medio, el mismo enlace se lee: el rechazo es por la ruta real.
        let other = tmp.path().join("otra");
        assert!(matches!(
            read_attachment_in(&link, &env, &cancel, &other),
            Ok(Attached::Text(t)) if t == "del portal"
        ));
        // La raíz de verdad sale del `uid` del `PolicyEnv`.
        assert_eq!(
            read_attachment(Path::new("/run/user/1000/doc/ab12/x.txt"), &env, &cancel).map(|_| ()),
            Err(Refusal::Portal)
        );
    }

    #[test]
    fn a_relative_path_is_refused_by_the_daemon_itself() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let env = policy(tmp.path());
        assert_eq!(
            read_attachment(Path::new("notas.txt"), &env, &CancellationToken::new()).map(|_| ()),
            Err(Refusal::Unreadable)
        );
    }

    /// No texto ≠ fallo de E/S: un descriptor de solo escritura no se puede leer (EBADF).
    #[test]
    fn not_text_and_an_io_error_are_different_refusals() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let p = tmp.path().join("x");
        std::fs::write(&p, [0u8, 1, 2]).expect("escribir");
        let open = |write: bool| {
            let f = std::fs::OpenOptions::new()
                .read(!write)
                .write(write)
                .open(&p)
                .expect("abrir");
            let st = rustix::fs::fstat(&f).expect("fstat");
            (OwnedFd::from(f), st)
        };
        let (fd, st) = open(false);
        assert_eq!(text(fd, &st).map(|_| ()), Err(Refusal::NotAdmitted));
        let (fd, st) = open(true);
        assert_eq!(text(fd, &st).map(|_| ()), Err(Refusal::Unreadable));
    }

    /// Un lector que cuenta lo que entrega y nunca se acaba (como un archivo que no para de crecer).
    struct Endless(u64);

    impl Read for Endless {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            buf.fill(0);
            self.0 += buf.len() as u64;
            Ok(buf.len())
        }
    }

    #[test]
    fn image_that_grows_after_fstat_is_refused_reading_at_most_one_byte_more() {
        // El `fstat` dijo 5 MiB, pero el archivo no deja de crecer: se piden como mucho 5 MiB + 1.
        let mut grown = Endless(0);
        let size = IMAGE_MAX_BYTES as usize;
        assert_eq!(
            read_exact_size(&mut grown, size).map(|_| ()),
            Err(Refusal::Unreadable)
        );
        assert!(grown.0 <= IMAGE_MAX_BYTES + 1, "leyó {} bytes", grown.0);
        // Exacto: se lee entero, directo al `Arc`.
        let exact = std::io::repeat(7).take(IMAGE_MAX_BYTES);
        let data = read_exact_size(exact, size).expect("cabe");
        assert_eq!(data.len() as u64, IMAGE_MAX_BYTES);
        assert!(data.iter().all(|b| *b == 7));
        // Encogió tras el `fstat`: tampoco se trocea.
        let short = std::io::repeat(7).take(10);
        assert_eq!(
            read_exact_size(short, 11).map(|_| ()),
            Err(Refusal::Unreadable)
        );
    }

    #[test]
    fn debug_never_dumps_the_bytes() {
        let img = Attached::Image {
            mime: "image/png",
            data: Arc::from(&b"SECRETO"[..]),
        };
        assert_eq!(format!("{img:?}"), "Image(image/png, 7 bytes)");
        assert_eq!(
            format!("{:?}", Attached::Text("SECRETO".into())),
            "Text(7 bytes)"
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
