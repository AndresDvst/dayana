//! El resolutor de rutas real de Windows (W-07b T3; ADR-68 M2): el [`PathResolver`] de la política sobre
//! `dayana_win32::open_final`. Abre la ruta UNA vez, de solo lectura, y entrega el *handle* (TOCTOU).

use crate::policy::windows::paths::{PathResolver, Resolved};
use std::io;
use std::path::Path;

/// Abre con `open_final`. Sin estado: se puede compartir entre hilos.
#[derive(Debug, Clone, Copy, Default)]
pub struct RealResolver;

impl PathResolver for RealResolver {
    /// `Resolved { final_path, links, handle: Some(file) }`. Un error de `open_final` se devuelve tal
    /// cual (`NotFound` sigue siendo `NotFound`: la política mira entonces la carpeta padre); un
    /// `final_path` que no sea UTF-8 da `InvalidData`.
    fn resolve(&self, input: &str) -> io::Result<Resolved> {
        let (file, path, links) = dayana_win32::open_final(Path::new(input))?;
        let final_path = path.into_os_string().into_string().map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "la ruta final no es UTF-8; no se puede clasificar",
            )
        })?;
        Ok(Resolved {
            final_path,
            links,
            handle: Some(file),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Real (Windows o Wine): un archivo normal da un solo enlace, su ruta final y un *handle* abierto.
    #[test]
    fn a_regular_file_resolves_with_one_link_and_an_open_handle() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("sin carpeta temporal: {e}"));
        let file = dir.path().join("Dayana-T3.txt");
        std::fs::write(&file, "hola").unwrap_or_else(|e| panic!("sin archivo: {e}"));
        let r = RealResolver
            .resolve(&file.to_string_lossy())
            .unwrap_or_else(|e| panic!("no resolvió: {e}"));
        assert_eq!(r.links, 1);
        assert!(!r.final_path.starts_with(r"\\?\"), "{}", r.final_path);
        assert!(
            r.final_path.to_lowercase().ends_with(r"\dayana-t3.txt"),
            "{}",
            r.final_path
        );
        let mut handle = r.handle.unwrap_or_else(|| panic!("sin handle"));
        let mut text = String::new();
        io::Read::read_to_string(&mut handle, &mut text)
            .unwrap_or_else(|e| panic!("el handle no se lee: {e}"));
        assert_eq!(text, "hola", "se lee con el handle que se abrió");
    }

    /// Una carpeta también se resuelve, con un solo enlace.
    #[test]
    fn a_directory_resolves_with_one_link() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("sin carpeta temporal: {e}"));
        let r = RealResolver
            .resolve(&dir.path().to_string_lossy())
            .unwrap_or_else(|e| panic!("no resolvió: {e}"));
        assert_eq!(r.links, 1);
        assert!(r.handle.is_some());
    }

    /// Lo que no existe sigue siendo `NotFound`: la política mira la carpeta padre (un archivo nuevo).
    #[test]
    fn a_missing_path_stays_not_found() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("sin carpeta temporal: {e}"));
        let missing = dir.path().join("no-existe.txt");
        let err = RealResolver
            .resolve(&missing.to_string_lossy())
            .err()
            .unwrap_or_else(|| panic!("una ruta inexistente no puede resolverse"));
        assert_eq!(err.kind(), io::ErrorKind::NotFound, "{err}");
    }

    /// Fallo cerrado: una UNC no se abre nunca (conecta por SMB y filtra NTLM) y una ruta relativa
    /// tampoco; el error llega como error, no como un `Resolved` inventado.
    #[test]
    fn a_unc_or_relative_path_is_an_error_and_never_opened() {
        for input in [r"\\srv\share\x", "//srv/share/x", "relativa.txt", ""] {
            let r = RealResolver.resolve(input);
            assert!(r.is_err(), "{input:?} no debía resolverse");
            let kind = r.err().map(|e| e.kind());
            assert_ne!(kind, Some(io::ErrorKind::NotFound), "{input:?}");
        }
    }
}
