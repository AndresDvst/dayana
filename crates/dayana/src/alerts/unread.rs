//! Avisos sin leer entre el demonio viejo y el nuevo del re-exec de `ReloadConfig` (D2 del cierre de F5).

use std::ffi::OsStr;
use std::io::{self, Read};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use dayana_common::fsutil::{FileAccess, write_atomic};
use rustix::fs::{Mode, OFlags};
use rustix::io::Errno;

use super::{AlertStore, CAP, Level};
use crate::daemon::ensure_private_dir;
impl AlertStore {
    /// D2 (cierre de F5): antes del re-exec de `ReloadConfig`, los avisos sin leer van a `path`
    /// (0600, de golpe con `write_atomic`); la carpeta se crea privada si falta. Sin avisos no
    /// escribe nada.
    pub fn save_unread(&self, path: &Path) -> io::Result<()> {
        let rows: Vec<Saved> = self
            .snapshot()
            .into_iter()
            .map(|a| Saved {
                level: a.level.as_str().to_owned(),
                text: a.text,
            })
            .collect();
        if rows.is_empty() {
            return Ok(());
        }
        if let Some(dir) = path.parent() {
            ensure_private_dir(dir).map_err(io::Error::other)?;
        }
        let bytes = serde_json::to_vec(&rows)?;
        let written = write_atomic(path, &bytes, FileAccess::Private, |_| Ok(()))?;
        if !written.dir_synced {
            tracing::debug!("avisos guardados sin sincronizar la carpeta (está en memoria)");
        }
        Ok(())
    }
}

/// Lo que se guarda de un aviso entre el demonio viejo y el nuevo: el id no (el nuevo da otros).
#[derive(serde::Serialize, serde::Deserialize)]
struct Saved {
    level: String,
    text: String,
}

/// Nombre del archivo de los avisos sin leer, dentro de `$XDG_RUNTIME_DIR/dayana`.
const UNREAD_FILE: &str = "alerts-unread.json";
/// Tope del archivo al leerlo: 5 avisos de 300 caracteres caben de sobra.
const UNREAD_MAX_BYTES: u64 = 16 * 1024;
/// Más viejo que esto, el archivo no es de este re-exec y se descarta.
const UNREAD_MAX_AGE: Duration = Duration::from_secs(10 * 60);

/// `$XDG_RUNTIME_DIR/dayana/alerts-unread.json`; `None` si la variable falta o no es absoluta.
#[must_use]
pub fn unread_file(runtime_dir: Option<&OsStr>) -> Option<PathBuf> {
    let dir = Path::new(runtime_dir?);
    dir.is_absolute()
        .then(|| dir.join("dayana").join(UNREAD_FILE))
}

/// Los avisos que dejó el demonio anterior en `path`, del más viejo al más nuevo, y el archivo se
/// borra. Es una frontera de confianza: solo un archivo normal y propio de 16 KiB como mucho, con
/// niveles conocidos, los 5 últimos, y el texto lo vuelve a sanear `push`. Si está mal, `warn!` y
/// nada. Sin archivo, nada.
pub fn take_unread(path: &Path) -> Vec<(Level, String)> {
    let read = read_unread(path);
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => tracing::warn!(error = %e, "no se pudo borrar el archivo de avisos sin leer"),
    }
    match read {
        Ok(rows) => {
            if !rows.is_empty() {
                tracing::info!(avisos = rows.len(), "avisos sin leer del demonio anterior");
            }
            rows
        }
        Err(e) => {
            tracing::warn!(error = %e, "el archivo de avisos sin leer está mal; se ignora");
            Vec::new()
        }
    }
}

fn read_unread(path: &Path) -> io::Result<Vec<(Level, String)>> {
    // `NOFOLLOW`: un enlace plantado en lugar del archivo no se sigue. `NONBLOCK`: una FIFO
    // plantada no deja el arranque esperando a un escritor (M-PT3).
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
    let file = match rustix::fs::open(path, flags, Mode::empty()) {
        Ok(fd) => std::fs::File::from(fd),
        Err(Errno::NOENT) => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::other("no es un archivo normal"));
    }
    if meta.uid() != rustix::process::getuid().as_raw() {
        return Err(io::Error::other("es de otro usuario"));
    }
    // El re-exec tarda segundos: uno más viejo es de un reinicio que no llegó a leerlo (SF BAJO).
    if meta
        .modified()?
        .elapsed()
        .is_ok_and(|age| age > UNREAD_MAX_AGE)
    {
        tracing::info!("el archivo de avisos sin leer es viejo; se descarta");
        return Ok(Vec::new());
    }
    let mut bytes = Vec::new();
    file.take(UNREAD_MAX_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > UNREAD_MAX_BYTES {
        return Err(io::Error::other("es demasiado grande"));
    }
    // Sin el error de serde, que puede citar trozos del archivo: solo dónde falló.
    let rows: Vec<Saved> = serde_json::from_slice(&bytes).map_err(|e| {
        io::Error::other(format!(
            "no es JSON de avisos (línea {}, columna {})",
            e.line(),
            e.column()
        ))
    })?;
    let mut out = rows
        .into_iter()
        .map(|r| match r.level.as_str() {
            "info" => Ok((Level::Info, r.text)),
            "warn" => Ok((Level::Warn, r.text)),
            _ => Err(io::Error::other("un aviso tiene un nivel desconocido")),
        })
        .collect::<io::Result<Vec<_>>>()?;
    let extra = out.len().saturating_sub(CAP);
    out.drain(..extra);
    Ok(out)
}

/// Lo que el arranque pasa a [`announcing_store`]: los avisos que dejó el demonio anterior en
/// `path` (leídos y borrados ya, con [`take_unread`]), puestos sin anunciarse. Sin `path` (sin
/// `XDG_RUNTIME_DIR`) no hay nada que leer.
pub fn restore_unread(path: Option<&Path>) -> impl Fn(&AlertStore) + use<> {
    let unread = path.map(take_unread).unwrap_or_default();
    move |alerts: &AlertStore| {
        for (level, text) in &unread {
            alerts.push(*level, text);
        }
    }
}

/// D2: antes del re-exec, los avisos sin leer van a `path` para el demonio nuevo. Si no se puede (o
/// no hay `path`), se pierden con un `warn!`: el reinicio no espera por ellos.
pub fn save_unread_for_reexec(alerts: &AlertStore, path: Option<&Path>) {
    let Some(path) = path else {
        tracing::warn!("sin XDG_RUNTIME_DIR: los avisos sin leer no sobreviven al reinicio");
        return;
    };
    if let Err(e) = alerts.save_unread(path) {
        tracing::warn!(error = %e, "no se pudieron guardar los avisos sin leer para el reinicio");
    }
}
