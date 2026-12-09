//! Archivo de registro con rotación por tamaño (ADR-77, solo Windows): cada evento se añade al
//! final. Vive en `dayana-common` porque también lo usa la interfaz de Windows (`dayana-win-ui`).

use std::fs::OpenOptions;
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

/// Tope de tamaño del registro en producción (ADR-77): al pasar de aquí se rota a `<path>.1`.
pub const LOG_MAX_BYTES: u64 = 5 * 1024 * 1024;

/// Archivo de registro con rotación por tamaño (ADR-77, solo Windows): cada evento se añade al
/// final. Si al añadir se pasaría de `max_bytes`, el archivo se renombra a `<path>.1` (se reemplaza
/// el anterior si lo hubiera) y el evento abre un archivo nuevo. Un evento mayor que `max_bytes`
/// se escribe igual, en un archivo recién abierto.
///
/// La comprobación de tamaño, la rotación y la escritura van bajo un candado de archivo
/// (`<path>.lock`) que vale entre instancias y entre procesos (la isla y la ventana comparten
/// `dayana-ui.log`): sin él, dos rotaciones seguidas moverían el archivo NUEVO sobre el `.1` y
/// perderían el viejo.
pub struct LogFile {
    path: PathBuf,
    max_bytes: u64,
    /// Ya se avisó (una vez por instancia) de que la rotación falla.
    rotate_warned: AtomicBool,
}

impl LogFile {
    pub fn new(path: PathBuf, max_bytes: u64) -> Self {
        Self {
            path,
            max_bytes,
            rotate_warned: AtomicBool::new(false),
        }
    }

    /// Añade `data` al final del archivo, rotando antes si hiciera falta.
    /// Si `path` es un enlace simbólico, devuelve error y no escribe nada.
    /// Si la rotación falla, el evento se escribe igual en el archivo actual y la rotación se
    /// reintenta en el siguiente.
    // shortcut: si `rename` falla siempre (p. ej. `.1` bloqueado), el archivo crece sin límite;
    // mejorar si se ve en la práctica (truncar o borrar el `.1`).
    pub fn append(&self, data: &[u8]) -> io::Result<()> {
        let mut lock_path = self.path.clone().into_os_string();
        lock_path.push(".lock");
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(PathBuf::from(lock_path))?;
        lock.lock()?; // se suelta al cerrar `lock` (al salir de la función)

        let mut event = Vec::new();
        // Un enlace simbólico podría apuntar fuera de la carpeta privada (RF-05).
        // `symlink_metadata` no sigue el enlace; `NotFound` es un archivo que aún no existe.
        match std::fs::symlink_metadata(&self.path) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(io::Error::other("el registro es un enlace simbólico"));
            }
            Ok(meta) => {
                // El evento más lo que ya hay: si pasaría del tope, se rota antes de escribir.
                if meta.len() + data.len() as u64 > self.max_bytes
                    && let Err(e) = self.rotate()
                    // El registro no se corta por esto, pero el fallo se deja dicho (una vez).
                    && !self.rotate_warned.swap(true, Ordering::Relaxed)
                {
                    event.extend_from_slice(
                        format!(
                            "aviso: no se pudo rotar el registro ({e}); sigue en este archivo\n"
                        )
                        .as_bytes(),
                    );
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        event.extend_from_slice(data);
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        file.write_all(&event)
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

    /// Varias instancias (la isla y la ventana comparten `dayana-ui.log`; aquí, hilos con su propia
    /// `LogFile`) no pueden rotar a la vez: la segunda rotación movería el archivo NUEVO sobre el `.1` y
    /// perdería el viejo. Con 90 bytes viejos, tope 100 y 5 eventos de 20, solo hay UNA rotación.
    #[test]
    fn concurrent_instances_rotate_once_and_lose_nothing() {
        use std::sync::{Arc, Barrier};
        for round in 0..300 {
            let tmp = tempfile::tempdir().expect("tempdir");
            let path = tmp.path().join("dayana.log");
            std::fs::write(&path, [b'o'; 90]).expect("viejo");
            let barrier = Arc::new(Barrier::new(5));
            std::thread::scope(|s| {
                for i in 0..5u8 {
                    let barrier = Arc::clone(&barrier);
                    let path = path.clone();
                    s.spawn(move || {
                        let f = LogFile::new(path, 100);
                        barrier.wait();
                        f.append(&[b'a' + i; 20]).expect("append");
                    });
                }
            });
            assert_eq!(
                std::fs::read(tmp.path().join("dayana.log.1")).expect("copia"),
                vec![b'o'; 90],
                "ronda {round}: el `.1` debe ser el archivo viejo, intacto"
            );
            let log = std::fs::read(&path).expect("log");
            assert_eq!(log.len(), 100, "ronda {round}: los 5 eventos, completos");
            let mut seen: Vec<u8> = log
                .chunks(20)
                .map(|c| {
                    assert!(c.iter().all(|b| *b == c[0]), "evento partido: {c:?}");
                    c[0]
                })
                .collect();
            seen.sort_unstable();
            assert_eq!(seen, b"abcde", "ronda {round}: un evento por hilo");
        }
    }

    /// Si `rename` falla (aquí, `.1` es una carpeta con algo dentro) el evento se escribe igual en el archivo
    /// actual y `append` da `Ok`: el registro no se corta para siempre. El fallo no se traga: queda UNA línea
    /// que dice que no se pudo «rotar» (no una por evento), y la rotación se reintenta en el siguiente evento.
    #[test]
    fn a_failed_rotation_does_not_stop_the_log_and_is_retried() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let f = logfile(tmp.path(), 10);
        let backup = tmp.path().join("dayana.log.1");
        std::fs::create_dir(&backup).expect("estorbo");
        std::fs::write(backup.join("x"), b"x").expect("estorbo lleno");
        f.append(b"1234567890").expect("justo al tope");

        f.append(b"abc").expect("la rotación falla, el evento no");
        f.append(b"def").expect("sigue registrando");
        let log = std::fs::read_to_string(tmp.path().join("dayana.log")).expect("lee");
        assert!(log.starts_with("1234567890"), "lo anterior sigue: {log:?}");
        assert!(log.ends_with("def"), "el último evento llegó: {log:?}");
        assert!(log.contains("abc"), "el primero también: {log:?}");
        assert_eq!(
            log.lines().filter(|l| l.contains("rotar")).count(),
            1,
            "el fallo se avisa una sola vez: {log:?}"
        );

        // Se quita el estorbo: el siguiente evento rota de verdad.
        std::fs::remove_file(backup.join("x")).expect("quita");
        std::fs::remove_dir(&backup).expect("quita");
        f.append(b"ghi").expect("rota");
        let old = std::fs::read_to_string(&backup).expect("copia");
        assert!(
            old.starts_with("1234567890") && old.ends_with("def"),
            "{old:?}"
        );
        assert_eq!(
            std::fs::read(tmp.path().join("dayana.log")).expect("nuevo"),
            b"ghi"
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
