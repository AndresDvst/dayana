//! El resolutor de rutas real de Windows (W-07b T3; ADR-68 M2): el [`PathResolver`] de la política sobre
//! `dayana_win32::open_final`. Abre la ruta UNA vez, de solo lectura, y entrega el *handle* (TOCTOU).
//! Antes mira los enlaces del camino sin seguirlos: uno hacia la red no se abre (#115).

use crate::policy::windows::paths::{PathResolver, Resolved, check_links, leads_off_disk};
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
        resolve_with(input, &link_target)
    }
}

/// El interior de [`RealResolver`], con el lector de enlaces aparte para probar el orden sin crear enlaces.
fn resolve_with(
    input: &str,
    link: &dyn Fn(&str) -> io::Result<Option<String>>,
) -> io::Result<Resolved> {
    // `CreateFileW` sigue los enlaces: se miran antes.
    check_links(input, link)?;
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

/// El destino de `level` si es un enlace simbólico o una unión, sin seguirlo. Sus antepasados ya se
/// miraron. Un enlace cuyo destino no se sabe leer se da por fuera del disco.
fn link_target(level: &str) -> io::Result<Option<String>> {
    if !std::fs::symlink_metadata(level)?.file_type().is_symlink() {
        return Ok(None);
    }
    let target = std::fs::read_link(level).map_err(|e| {
        tracing::warn!(path = ?level, error = %e, "no se pudo leer el destino del enlace");
        leads_off_disk()
    })?;
    target
        .into_os_string()
        .into_string()
        .map(Some)
        .map_err(|_| leads_off_disk())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::paths::{Access, Protection};
    use crate::policy::windows::paths::{KnownFolders, is_off_disk, protection_via};
    use dayana_common::paths::Paths;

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

    /// PC real (#115): una unión local se sigue y se resuelve a su destino. `mklink /J` falla en Wine 10.
    #[test]
    #[ignore = "PC real: `mklink /J` falla en Wine 10"]
    #[allow(clippy::disallowed_methods)] // preparación de la prueba, no `run_command`
    fn a_local_junction_is_followed_to_its_target() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("sin carpeta temporal: {e}"));
        let real = dir.path().join("real");
        std::fs::create_dir(&real).unwrap_or_else(|e| panic!("sin carpeta: {e}"));
        std::fs::write(real.join("x.txt"), "x").unwrap_or_else(|e| panic!("sin archivo: {e}"));
        let junction = dir.path().join("union");
        let done = std::process::Command::new("cmd.exe")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(&junction)
            .arg(&real)
            .status()
            .unwrap_or_else(|e| panic!("sin cmd: {e}"));
        assert!(done.success(), "mklink /J: {done}");
        let through = junction.join("x.txt");
        let r = RealResolver
            .resolve(&through.to_string_lossy())
            .unwrap_or_else(|e| panic!("no resolvió por la unión: {e}"));
        assert!(
            r.final_path.to_lowercase().ends_with(r"\real\x.txt"),
            "{}",
            r.final_path
        );
    }

    /// PC real (#129): una unión cuyo destino se borró se clasifica por ese destino y nunca es libre.
    /// Sin elevar y solo en su carpeta temporal: las carpetas conocidas de la prueba cuelgan de ella.
    #[test]
    #[ignore = "PC real: `mklink /J` falla en Wine 10"]
    #[allow(clippy::disallowed_methods)] // preparación de la prueba, no `run_command`
    fn a_dangling_junction_is_classified_by_its_target() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("sin carpeta temporal: {e}"));
        // La ruta larga: `%TEMP%` puede venir en 8.3.
        let base = RealResolver
            .resolve(&dir.path().to_string_lossy())
            .unwrap_or_else(|e| panic!("no resolvió: {e}"))
            .final_path;
        let sub = |name: &str| format!(r"{base}\{name}");
        let kf = KnownFolders::new(
            &base,
            &sub("roam"),
            &sub("local"),
            &sub("pd"),
            &sub("pf"),
            &sub("sys"),
        )
        .unwrap_or_else(|e| panic!("carpetas: {e}"));
        let paths = Paths::resolve_windows(
            Path::new(&base),
            Path::new(&sub("roam")),
            Path::new(&sub("local")),
        );
        for (name, target, want) in [
            ("a", sub("libre"), Protection::Confirm),
            ("b", sub(r"roam\gcloud"), Protection::Never),
        ] {
            std::fs::create_dir_all(&target).unwrap_or_else(|e| panic!("sin carpeta: {e}"));
            let junction = sub(name);
            let done = std::process::Command::new("cmd.exe")
                .args(["/d", "/c", "mklink", "/J"])
                .arg(&junction)
                .arg(&target)
                .status()
                .unwrap_or_else(|e| panic!("sin cmd: {e}"));
            assert!(done.success(), "mklink /J: {done}");
            std::fs::remove_dir(&target).unwrap_or_else(|e| panic!("no se borró: {e}"));
            for input in [junction.clone(), format!(r"{junction}\nuevo.txt")] {
                let got = protection_via(&input, Access::Write, &kf, &paths, &RealResolver);
                assert_eq!(got, want, "{input}");
            }
        }
    }

    /// PC real (#115): un enlace local hacia una UNC se rechaza sin abrirlo. Crear el enlace necesita
    /// consola elevada o el modo de desarrollador; no conecta con nada.
    #[test]
    #[ignore = "PC real: crear un enlace simbólico pide privilegio y Wine no los tiene"]
    fn a_local_link_to_the_network_is_refused_without_opening_it() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("sin carpeta temporal: {e}"));
        let link = dir.path().join("red");
        std::os::windows::fs::symlink_dir(r"\\dayana.invalid\share", &link)
            .unwrap_or_else(|e| panic!("sin enlace (¿privilegio?): {e}"));
        for input in [link.clone(), link.join("a.txt")] {
            let err = RealResolver
                .resolve(&input.to_string_lossy())
                .err()
                .unwrap_or_else(|| panic!("{input:?} no debía resolverse"));
            assert!(is_off_disk(&err), "{input:?}: {err}");
        }
    }

    /// Los enlaces se miran ANTES de abrir (#115): la ruta no existe, así que si `check_links` faltara o
    /// fuera detrás de `open_final` el error sería `NotFound`.
    #[test]
    fn a_link_to_the_network_is_refused_before_opening() {
        let link = |level: &str| {
            Ok(level
                .ends_with("dayana-115-no-existe")
                .then(|| r"\\srv\x".to_owned()))
        };
        let err = resolve_with(r"C:\dayana-115-no-existe\a.txt", &link)
            .err()
            .unwrap_or_else(|| panic!("no debía resolverse"));
        assert!(is_off_disk(&err), "{err}");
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
