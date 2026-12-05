//! Archivo de registro con rotación por tamaño (ADR-77, solo Windows): cada evento se añade al
//! final. Vive en `dayana-common` porque también lo usa la interfaz de Windows (`dayana-win-ui`).

use std::fs::OpenOptions;
use std::io::{self, Write};
use std::path::PathBuf;

/// Tope de tamaño del registro en producción (ADR-77): al pasar de aquí se rota a `<path>.1`.
pub const LOG_MAX_BYTES: u64 = 5 * 1024 * 1024;

/// Archivo de registro con rotación por tamaño (ADR-77, solo Windows): cada evento se añade al
/// final. Si al añadir se pasaría de `max_bytes`, el archivo se renombra a `<path>.1` (se reemplaza
/// el anterior si lo hubiera) y el evento abre un archivo nuevo. Un evento mayor que `max_bytes`
/// se escribe igual, en un archivo recién abierto.
pub struct LogFile {
    path: PathBuf,
    max_bytes: u64,
}

impl LogFile {
    pub fn new(path: PathBuf, max_bytes: u64) -> Self {
        Self { path, max_bytes }
    }

    /// Añade `data` al final del archivo, rotando antes si hiciera falta.
    /// Si `path` es un enlace simbólico, devuelve error y no escribe nada.
    pub fn append(&self, data: &[u8]) -> io::Result<()> {
        // Un enlace simbólico podría apuntar fuera de la carpeta privada (RF-05).
        // `symlink_metadata` no sigue el enlace; `NotFound` es un archivo que aún no existe.
        match std::fs::symlink_metadata(&self.path) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(io::Error::other("el registro es un enlace simbólico"));
            }
            Ok(meta) => {
                // El evento más lo que ya hay: si pasaría del tope, se rota antes de escribir.
                if meta.len() + data.len() as u64 > self.max_bytes {
                    self.rotate()?;
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        file.write_all(data)
    }

    /// Renombra el archivo actual a `<path>.1` (reemplaza el anterior si lo hubiera).
    fn rotate(&self) -> io::Result<()> {
        let mut backup = self.path.clone().into_os_string();
        backup.push(".1");
        std::fs::rename(&self.path, PathBuf::from(backup))
    }
}

/// Añade una línea suelta al registro de archivo (ADR-77), para avisos anteriores al registro:
/// se rota igual que los eventos, con el tope de producción.
pub fn append_file(path: &std::path::Path, data: &[u8]) -> io::Result<()> {
    LogFile::new(path.to_path_buf(), LOG_MAX_BYTES).append(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn logfile(dir: &std::path::Path, max: u64) -> LogFile {
        LogFile::new(dir.join("dayana.log"), max)
    }

    #[test]
    fn append_creates_the_file() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let f = logfile(tmp.path(), 100);
        f.append(b"hola").expect("append");
        assert_eq!(
            std::fs::read(tmp.path().join("dayana.log")).expect("lee"),
            b"hola"
        );
    }

    #[test]
    fn append_adds_at_the_end() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let f = logfile(tmp.path(), 100);
        f.append(b"uno ").expect("a");
        f.append(b"dos").expect("b");
        assert_eq!(
            std::fs::read(tmp.path().join("dayana.log")).expect("lee"),
            b"uno dos"
        );
    }

    #[test]
    fn append_rotates_when_the_next_event_would_pass_the_limit() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let f = logfile(tmp.path(), 5);
        f.append(b"12345").expect("justo");
        // Otra igual pasaría de 5: rota y empieza archivo nuevo.
        f.append(b"abcde").expect("rota");
        assert_eq!(
            std::fs::read(tmp.path().join("dayana.log.1")).expect("viejo"),
            b"12345"
        );
        assert_eq!(
            std::fs::read(tmp.path().join("dayana.log")).expect("nuevo"),
            b"abcde"
        );
    }

    #[test]
    fn append_fills_exactly_to_the_limit_without_rotating() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let f = logfile(tmp.path(), 5);
        f.append(b"123").expect("a");
        f.append(b"45").expect("b");
        assert_eq!(
            std::fs::read(tmp.path().join("dayana.log")).expect("lee"),
            b"12345"
        );
        assert!(!tmp.path().join("dayana.log.1").exists());
    }

    #[test]
    fn rotation_replaces_a_previous_backup() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let f = logfile(tmp.path(), 3);
        f.append(b"aaa").expect("1");
        f.append(b"bbb").expect("2");
        f.append(b"ccc").expect("3");
        assert_eq!(
            std::fs::read(tmp.path().join("dayana.log.1")).expect("viejo"),
            b"bbb"
        );
        assert_eq!(
            std::fs::read(tmp.path().join("dayana.log")).expect("nuevo"),
            b"ccc"
        );
    }

    #[test]
    fn a_single_event_bigger_than_the_limit_is_written_anyway() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let f = logfile(tmp.path(), 3);
        f.append(b"demasiado largo").expect("escribe");
        assert_eq!(
            std::fs::read(tmp.path().join("dayana.log")).expect("lee"),
            b"demasiado largo"
        );
    }

    #[cfg(unix)]
    #[test]
    fn append_refuses_a_symlink_without_writing() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let real = tmp.path().join("real.log");
        std::fs::write(&real, b"original").expect("real");
        let link = tmp.path().join("dayana.log");
        std::os::unix::fs::symlink(&real, &link).expect("enlace");
        let f = LogFile::new(link, 100);
        assert!(f.append(b"malo").is_err());
        assert_eq!(std::fs::read(&real).expect("real"), b"original");
    }
}
