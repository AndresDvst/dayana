//! Escritura atómica de archivos pequeños (F4-U08a, ADR-30): `config.toml` y `secrets.toml`. Solo
//! con la biblioteca estándar.

use std::fs::{self, File, OpenOptions, Permissions};
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// Lo que hizo [`write_atomic`] cuando el archivo nuevo ya quedó en su sitio.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Written {
    /// `false` si no se pudo sincronizar la carpeta tras el `rename`: el archivo está escrito,
    /// pero un corte de luz justo ahora podría devolver el de antes. Quien guarda lo avisa.
    pub dir_synced: bool,
}

impl Written {
    /// Los dos guardados de un paso (p. ej. el `.bak` y el archivo) quedaron confirmados.
    pub fn and(self, other: Written) -> Written {
        Written {
            dir_synced: self.dir_synced && other.dir_synced,
        }
    }
}

/// Escribe `bytes` en `path` con `mode`, de golpe: o queda el archivo nuevo entero, o el de antes
/// intacto. `before_rename` revisa el temporal ya escrito; si da error, no se reemplaza nada.
///
/// Un destino que existe y no es un archivo normal (un enlace, una carpeta…) se rechaza antes de
/// tocar nada. El temporal es `.<nombre>.<pid>.tmp`, en la misma carpeta (el `rename` no cruza de
/// sistema de archivos), creado con `create_new` y `mode`. Si algo falla, se borra.
// shortcut: si el proceso muere entre crear el temporal y el rename, queda .<nombre>.<pid>.tmp en ~/.config/dayana; borrarlo al guardar si aparece alguno.
pub fn write_atomic(
    path: &Path,
    bytes: &[u8],
    mode: u32,
    before_rename: impl FnOnce(&Path) -> io::Result<()>,
) -> io::Result<Written> {
    match fs::symlink_metadata(path) {
        Ok(meta) if !meta.file_type().is_file() => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} no es un archivo normal", path.display()),
            ));
        }
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let (dir, tmp) = temp_path(path)?;
    // Sin crearla: la carpeta de configuración la crea el instalador.
    if !dir.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("la carpeta {} no existe", dir.display()),
        ));
    }
    // `create_new`: un temporal que ya existe (un archivo o un enlace plantado) da error y no se
    // toca: se sale aquí, antes de la rama que borra el temporal propio.
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(&tmp)?;
    let written = finish(file, &tmp, path, bytes, mode, before_rename);
    if let Err(e) = written {
        // El original no se tocó: solo queda quitar el temporal.
        return match fs::remove_file(&tmp) {
            Ok(()) => Err(e),
            Err(rm) => Err(io::Error::new(
                e.kind(),
                format!(
                    "{e}; además no se pudo borrar el temporal {}: {rm}",
                    tmp.display()
                ),
            )),
        };
    }
    // Sin esto, el `rename` podría no sobrevivir a un corte de luz. El archivo ya está en su
    // sitio: si falla, no es un error de escritura, se devuelve para que quien guarda lo avise.
    let dir_synced = File::open(&dir).and_then(|d| d.sync_all()).is_ok();
    Ok(Written { dir_synced })
}

/// La carpeta del destino y el temporal dentro de ella.
fn temp_path(path: &Path) -> io::Result<(PathBuf, PathBuf)> {
    let name = path.file_name().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} no es la ruta de un archivo", path.display()),
        )
    })?;
    let dir = match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let tmp = dir.join(format!(
        ".{}.{}.tmp",
        name.to_string_lossy(),
        std::process::id()
    ));
    Ok((dir, tmp))
}

/// Escribe, fija `mode` (la `umask` pudo recortarlo), sincroniza, revisa y reemplaza.
fn finish(
    mut file: File,
    tmp: &Path,
    path: &Path,
    bytes: &[u8],
    mode: u32,
    before_rename: impl FnOnce(&Path) -> io::Result<()>,
) -> io::Result<()> {
    file.write_all(bytes)?;
    file.set_permissions(Permissions::from_mode(mode))?;
    file.sync_all()?;
    drop(file);
    before_rename(tmp)?;
    fs::rename(tmp, path)
}
