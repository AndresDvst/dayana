//! La imagen de fondo de pantalla (RF-07.3, W-10c): la comparten Linux, el demonio de Windows y su
//! hijo `dayana-win-ui --shell-op`.

use std::io::{self, Read};
use std::path::Path;

/// Bytes de la cabecera de una imagen que se miran (E7).
pub const IMAGE_HEAD: u64 = 12;

/// ¿Empieza `head` (los primeros 12 bytes del archivo) con la cabecera de PNG, JPEG, WebP, GIF o
/// BMP? (E7) En BMP, «BM» solo es muy poco: también los 4 bytes reservados (6–9) a cero.
// shortcut: SVG, AVIF, HEIC, TIFF y JPEG XL no se aceptan aunque el escritorio los muestre; añadir su cabecera si el usuario los usa.
pub fn is_image(head: &[u8]) -> bool {
    head.starts_with(b"\x89PNG\r\n\x1a\n")
        || head.starts_with(b"\xFF\xD8\xFF")
        || (head.starts_with(b"RIFF") && head.get(8..12) == Some(b"WEBP"))
        || head.starts_with(b"GIF87a")
        || head.starts_with(b"GIF89a")
        || (head.starts_with(b"BM") && head.get(6..10) == Some(&[0; 4]))
}

/// `path` es un archivo regular local con cabecera de imagen. El texto va primero: un `stat` de una
/// UNC conectaría por SMB y filtraría NTLM. En Windows, además, ni él ni un antepasado puede ser un
/// punto de reanálisis (la regla de la papelera, W-08a).
///
/// Errores: `InvalidInput` (no es una ruta local), `PermissionDenied` (pasa por un punto de
/// reanálisis), `InvalidData` (no es una imagen) o el del disco.
pub fn check_image_file(path: &Path) -> io::Result<()> {
    let double = matches!(
        path.as_os_str().as_encoded_bytes(),
        [b'\\' | b'/', b'\\' | b'/', ..]
    );
    if double || !path.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "no es una ruta local",
        ));
    }
    #[cfg(windows)]
    if dayana_win32::elevate::has_reparse_in_path(path)? {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "la ruta pasa por un punto de reanálisis",
        ));
    }
    let not_image = || io::Error::new(io::ErrorKind::InvalidData, "no es una imagen");
    // `symlink_metadata` no sigue un enlace; una carpeta o una FIFO (abrirla colgaría) no se abren.
    if !std::fs::symlink_metadata(path)?.is_file() {
        return Err(not_image());
    }
    let mut head = Vec::new();
    std::fs::File::open(path)?
        .take(IMAGE_HEAD)
        .read_to_end(&mut head)?;
    if is_image(&head) {
        Ok(())
    } else {
        Err(not_image())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::ErrorKind;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\r";

    fn kind(path: &Path) -> Option<ErrorKind> {
        check_image_file(path).err().map(|e| e.kind())
    }

    #[test]
    fn is_image_accepts_the_header_of_each_supported_format() {
        let heads: [&[u8]; 6] = [
            b"\x89PNG\r\n\x1a\n\0\0\0\r",
            b"\xFF\xD8\xFF\xE0\0\x10JFIF\0\x01",
            b"RIFF\x24\0\0\0WEBPVP8 ",
            b"GIF87a\x01\0\x01\0\0\0",
            b"GIF89a\x01\0\x01\0\0\0",
            b"BM\x36\0\0\0\0\0\0\0\x36\0",
        ];
        for head in heads {
            assert!(is_image(head), "{head:?}");
        }
    }

    #[test]
    fn is_image_rejects_bm_without_zeros_other_formats_and_short_heads() {
        let heads: [&[u8]; 11] = [
            b"BM\x36\0\0\0\x01\0\0\0\x36\0",
            b"BM\x36\0\0\0",
            b"<svg xmlns=\"x\">",
            b"\0\0\0\x18ftypheic",
            b"II*\0\x08\0\0\0\x01\0\0\0",
            b"MM\0*\0\0\0\x08\0\x01\0\0",
            b"RIFF\x24\0\0\0WAVEfmt ",
            b"RIFF\x24\0\0\0",
            b"\xFF\xD8",
            b"\x89PNG\r\n",
            b"",
        ];
        for head in heads {
            assert!(!is_image(head), "{head:?}");
        }
    }

    #[test]
    fn a_regular_file_with_an_image_header_passes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("a.png");
        std::fs::write(&file, PNG).expect("escribir");
        assert_eq!(kind(&file), None);
    }

    /// Manda el contenido, no la extensión.
    #[test]
    fn what_is_not_an_image_is_invalid_data() {
        let dir = tempfile::tempdir().expect("tempdir");
        for (name, bytes) in [
            ("a.png", &b"MZ\x90\0 esto es un exe"[..]),
            ("b.png", b""),
            ("c.jpg", b"\xFF"),
        ] {
            let file = dir.path().join(name);
            std::fs::write(&file, bytes).expect("escribir");
            assert_eq!(kind(&file), Some(ErrorKind::InvalidData), "{name}");
        }
        assert_eq!(
            kind(dir.path()),
            Some(ErrorKind::InvalidData),
            "una carpeta"
        );
        assert_eq!(
            kind(&dir.path().join("no-existe.png")),
            Some(ErrorKind::NotFound)
        );
    }

    /// Por el texto, sin abrir nada: una UNC conectaría por SMB y filtraría NTLM.
    #[test]
    fn a_unc_or_relative_path_is_rejected_by_its_text() {
        for bad in [
            r"\\srv\x\a.png",
            "//srv/x/a.png",
            r"\/srv\a.png",
            r"\\?\C:\a.png",
            "a.png",
            "",
        ] {
            assert_eq!(
                kind(Path::new(bad)),
                Some(ErrorKind::InvalidInput),
                "{bad:?}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_link_to_an_image_is_not_a_regular_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("a.png");
        std::fs::write(&file, PNG).expect("escribir");
        let link = dir.path().join("b.png");
        std::os::unix::fs::symlink(&file, &link).expect("enlace");
        assert_eq!(kind(&link), Some(ErrorKind::InvalidData));
    }

    /// Un fondo que está dentro de una unión (o es una) se rechaza con `PermissionDenied` (lo que el
    /// modelo recibe como «pasa por un enlace o una unión»). No se puede doblar en Linux: la
    /// comprobación es la de Win32 (`has_reparse_in_path`).
    #[cfg(windows)]
    #[test]
    #[allow(clippy::disallowed_methods)] // prueba de PC: `cmd` corto y propio, sin el segador del demonio
    #[ignore = "PC real: `mklink /J` falla en Wine 10; una unión de verdad solo está en Windows"]
    fn an_image_behind_a_junction_is_permission_denied() {
        let dir = tempfile::tempdir().expect("tempdir");
        let real = dir.path().join("real");
        std::fs::create_dir(&real).expect("real");
        std::fs::write(real.join("a.png"), PNG).expect("imagen");
        let link = dir.path().join("enlace");
        let cmd = Path::new(&std::env::var_os("SystemRoot").expect("SystemRoot"))
            .join("System32")
            .join("cmd.exe");
        let made = std::process::Command::new(cmd)
            .args(["/d", "/c", "mklink", "/J"])
            .arg(&link)
            .arg(&real)
            .stdin(std::process::Stdio::null())
            .output()
            .expect("lanzar cmd");
        assert!(made.status.success(), "mklink /J falló");
        assert_eq!(kind(&real.join("a.png")), None, "sin unión pasa");
        assert_eq!(
            kind(&link.join("a.png")),
            Some(ErrorKind::PermissionDenied),
            "un antepasado es una unión"
        );
        assert_eq!(
            kind(&link),
            Some(ErrorKind::PermissionDenied),
            "la unión misma"
        );
    }
}
