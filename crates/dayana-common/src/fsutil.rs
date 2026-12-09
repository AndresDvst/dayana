//! Escritura atómica de archivos pequeños (F4-U08a, ADR-30): `config.toml` y `secrets.toml`. Solo
//! con la biblioteca estándar.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// Cómo se borra el temporal tras enlazar en `write_new`.
type Remove = fn(&Path) -> io::Result<()>;

/// Lo que hizo [`write_atomic`] cuando el archivo nuevo ya quedó en su sitio.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Written {
    /// `false` si no se pudo sincronizar la carpeta tras el `rename`: el archivo está escrito,
    /// pero un corte de luz justo ahora podría devolver el de antes. Quien guarda lo avisa.
    pub dir_synced: bool,
    /// `true` si el `config.toml` de antes no valía y quedó copiado en `config.toml.ilegible`
    /// (R-65): lo de dentro se rescató como se pudo y Ajustes debe avisarlo.
    pub unreadable: bool,
    /// `true` si `write_new` enlazó el destino pero no pudo borrar el temporal: el archivo está bien
    /// y queda `.<nombre>.<pid>.tmp` enlazado duro a su lado; se puede borrar a mano.
    pub tmp_left: bool,
}

impl Written {
    /// Los dos guardados de un paso (p. ej. el `.bak` y el archivo) quedaron confirmados.
    pub fn and(self, other: Written) -> Written {
        Written {
            dir_synced: self.dir_synced && other.dir_synced,
            unreadable: self.unreadable || other.unreadable,
            tmp_left: self.tmp_left || other.tmp_left,
        }
    }
}

/// Quién puede leer el archivo que se escribe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileAccess {
    /// Solo su dueño: secretos y datos del usuario.
    Private,
    /// Legible por otros; hoy no la usa ninguna llamada de producción.
    Normal,
}

impl FileAccess {
    #[cfg(unix)]
    fn mode(self) -> u32 {
        match self {
            FileAccess::Private => 0o600,
            FileAccess::Normal => 0o644,
        }
    }
}

/// Escribe `bytes` en `path` con el acceso `access`, de golpe: o queda el archivo nuevo entero, o el
/// de antes intacto. `before_rename` revisa el temporal ya escrito; si da error, no se reemplaza nada.
///
/// Un destino que existe y no es un archivo normal (un enlace, una carpeta…) se rechaza antes de
/// tocar nada. El temporal es `.<nombre>.<pid>.tmp`, en la misma carpeta (el `rename` no cruza de
/// sistema de archivos), creado con `create_new` y el modo de `access`. Si algo falla, se borra.
// shortcut: si el proceso muere entre crear el temporal y el rename, queda .<nombre>.<pid>.tmp en ~/.config/dayana; borrarlo al guardar si aparece alguno.
pub fn write_atomic(
    path: &Path,
    bytes: &[u8],
    access: FileAccess,
    before_rename: impl FnOnce(&Path) -> io::Result<()>,
) -> io::Result<Written> {
    replace(
        path,
        access,
        |file| file.write_all(bytes),
        before_rename,
        None,
    )
}

/// Como [`write_atomic`], pero sin reemplazar: si `path` existe (o aparece mientras se escribe el
/// temporal), da `ErrorKind::AlreadyExists` y no toca nada. El temporal se enlaza al destino con
/// `hard_link`, que falla si ya existe.
// shortcut: exige un sistema de archivos con enlaces duros (NTFS y los de Linux); en uno sin ellos da error de E/S, no sobrescribe.
pub fn write_new(path: &Path, bytes: &[u8], access: FileAccess) -> io::Result<Written> {
    write_new_with(path, bytes, access, remove_tmp)
}

fn remove_tmp(tmp: &Path) -> io::Result<()> {
    fs::remove_file(tmp)
}

/// `write_new` con el borrado del temporal inyectable (las pruebas lo hacen fallar).
fn write_new_with(
    path: &Path,
    bytes: &[u8],
    access: FileAccess,
    remove: Remove,
) -> io::Result<Written> {
    replace(
        path,
        access,
        |file| file.write_all(bytes),
        |_| Ok(()),
        Some(remove),
    )
}

/// Copia `from` en `path` como [`write_atomic`], sin leerlo entero en memoria (un `config.toml`
/// ilegible puede ser grande). `from` tiene que ser un archivo normal.
// shortcut: queda la carrera entre el `symlink_metadata` de quien llama y este `open`, como en `read_small_file`; O_NONBLOCK si algún día se usa libc.
pub fn copy_atomic(from: &Path, path: &Path, access: FileAccess) -> io::Result<Written> {
    let mut source = File::open(from)?;
    if !source.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} no es un archivo normal", from.display()),
        ));
    }
    replace(
        path,
        access,
        |file| io::copy(&mut source, file).map(|_| ()),
        |_| Ok(()),
        None,
    )
}

/// Lo común de [`write_atomic`], [`write_new`] y [`copy_atomic`]: `fill` escribe el temporal;
/// `exclusive` (con la función que borra el temporal tras enlazar) no reemplaza un destino que ya existe.
fn replace(
    path: &Path,
    access: FileAccess,
    fill: impl FnOnce(&mut File) -> io::Result<()>,
    before_rename: impl FnOnce(&Path) -> io::Result<()>,
    exclusive: Option<Remove>,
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
    let (file, tmp) = create_temp(&tmp, &dir, access)?;
    let tmp_left = match finish(file, &tmp, path, fill, access, before_rename, exclusive) {
        Ok(tmp_left) => tmp_left,
        Err(e) => {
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
    };
    // Sin esto, el `rename` podría no sobrevivir a un corte de luz. El archivo ya está en su
    // sitio: si falla, no es un error de escritura, se devuelve para que quien guarda lo avise.
    // En Windows, `replace_file` ya esperó al disco (WRITE_THROUGH) y no se abre la carpeta: es lo
    // que documenta Windows, pero no está probado contra cortes de luz (G3-E1).
    #[cfg(unix)]
    let dir_synced = File::open(&dir).and_then(|d| d.sync_all()).is_ok();
    #[cfg(windows)]
    let dir_synced = true;
    Ok(Written {
        dir_synced,
        unreadable: false,
        tmp_left,
    })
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

/// Crea el temporal. `create_new`: uno que ya existe (un archivo o un enlace plantado) da error y
/// no se toca: se sale antes de la rama que borra el temporal propio.
#[cfg(unix)]
fn create_temp(tmp: &Path, _dir: &Path, access: FileAccess) -> io::Result<(File, PathBuf)> {
    use std::os::unix::fs::OpenOptionsExt;
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(access.mode())
        .open(tmp)?;
    Ok((file, tmp.to_path_buf()))
}

/// En Windows, `Private` nace con la DACL privada y un nombre aleatorio (`create_private_file`);
/// `Normal`, con `create_new` y la DACL heredada de la carpeta.
#[cfg(windows)]
fn create_temp(tmp: &Path, dir: &Path, access: FileAccess) -> io::Result<(File, PathBuf)> {
    match access {
        FileAccess::Private => dayana_win32::create_private_file(dir),
        FileAccess::Normal => {
            let file = OpenOptions::new().write(true).create_new(true).open(tmp)?;
            Ok((file, tmp.to_path_buf()))
        }
    }
}

/// Escribe, fija el modo (la `umask` pudo recortarlo), sincroniza, revisa y reemplaza. El `File` se
/// suelta antes del gancho y del reemplazo: en Windows un temporal abierto no se puede mover.
/// Devuelve `true` si el temporal quedó sin borrar tras enlazar (solo `exclusive`).
fn finish(
    mut file: File,
    tmp: &Path,
    path: &Path,
    fill: impl FnOnce(&mut File) -> io::Result<()>,
    access: FileAccess,
    before_rename: impl FnOnce(&Path) -> io::Result<()>,
    exclusive: Option<Remove>,
) -> io::Result<bool> {
    fill(&mut file)?;
    fix_mode(&file, access)?;
    file.sync_all()?;
    drop(file);
    before_rename(tmp)?;
    if let Some(remove) = exclusive {
        return link_exclusive(tmp, path, remove);
    }
    move_into_place(tmp, path).map(|()| false)
}

/// `hard_link` falla con `AlreadyExists` si el destino existe. Una vez enlazado, el archivo ya está
/// en su sitio: que el temporal no se borre es un aviso (`true`), no un error; si no, el reintento
/// daría `AlreadyExists` por un guardado que sí se hizo.
fn link_exclusive(
    tmp: &Path,
    path: &Path,
    remove: impl FnOnce(&Path) -> io::Result<()>,
) -> io::Result<bool> {
    fs::hard_link(tmp, path)?;
    Ok(match remove(tmp) {
        Ok(()) => false,
        Err(e) => {
            tracing::warn!("no se pudo borrar el temporal {}: {e}", tmp.display());
            true
        }
    })
}

#[cfg(unix)]
fn fix_mode(file: &File, access: FileAccess) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    file.set_permissions(fs::Permissions::from_mode(access.mode()))
}

/// En Windows la DACL se puso al crear el temporal.
#[cfg(windows)]
fn fix_mode(_file: &File, _access: FileAccess) -> io::Result<()> {
    Ok(())
}

#[cfg(unix)]
fn move_into_place(tmp: &Path, path: &Path) -> io::Result<()> {
    fs::rename(tmp, path)
}

#[cfg(windows)]
fn move_into_place(tmp: &Path, path: &Path) -> io::Result<()> {
    dayana_win32::replace_file(tmp, path)
}

/// W-04a: `write_atomic` y `copy_atomic` en Windows (`create_private_file` + `sync_all` +
/// `MoveFileExW`). Corren en Wine (`--lib`); la DACL del temporal no se puede comprobar allí (G3-E1).
#[cfg(all(test, windows))]
// clippy solo reconoce `cfg(test)` a secas para `allow-expect-in-tests`.
#[allow(clippy::expect_used)]
mod windows_tests {
    use super::*;
    use std::os::windows::fs::OpenOptionsExt;

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .expect("leer la carpeta")
            .map(|e| {
                e.expect("entrada")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        names
    }

    /// Abre `path` sin compartirlo: mientras viva, nadie más puede abrirlo ni reemplazarlo.
    fn hold(path: &Path) -> File {
        OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(path)
            .expect("abrir sin compartir")
    }

    #[test]
    fn write_atomic_creates_a_new_file_and_confirms_the_directory() {
        let dir = tempfile::tempdir().expect("tmp");
        let path = dir.path().join("secrets.bin");
        for access in [FileAccess::Private, FileAccess::Normal] {
            if path.exists() {
                fs::remove_file(&path).expect("quitar el de antes");
            }
            let written = write_atomic(&path, b"hola", access, |_| Ok(())).expect("escribir");
            assert!(
                written.dir_synced,
                "{access:?}: en Windows WRITE_THROUGH ya confirma"
            );
            assert!(!written.unreadable);
            assert_eq!(fs::read(&path).expect("leer"), b"hola");
            assert_eq!(
                names(dir.path()),
                ["secrets.bin"],
                "{access:?}: no debe quedar ningún temporal"
            );
        }
    }

    #[test]
    fn write_atomic_replaces_an_existing_file() {
        let dir = tempfile::tempdir().expect("tmp");
        let path = dir.path().join("config.toml");
        fs::write(&path, b"viejo").expect("preparar");
        let written =
            write_atomic(&path, b"nuevo", FileAccess::Private, |_| Ok(())).expect("escribir");
        assert!(written.dir_synced);
        assert_eq!(fs::read(&path).expect("leer"), b"nuevo");
        assert_eq!(names(dir.path()), ["config.toml"]);
    }

    #[test]
    fn write_atomic_hook_sees_the_temp_and_a_failure_keeps_the_old_file() {
        let dir = tempfile::tempdir().expect("tmp");
        let path = dir.path().join("config.toml");
        fs::write(&path, b"viejo").expect("preparar");
        let r = write_atomic(&path, b"nuevo", FileAccess::Private, |tmp| {
            assert_eq!(fs::read(tmp).expect("el gancho lee el temporal"), b"nuevo");
            Err(io::Error::other("no vale"))
        });
        assert!(r.is_err());
        assert_eq!(fs::read(&path).expect("leer"), b"viejo");
        assert_eq!(
            names(dir.path()),
            ["config.toml"],
            "no debe quedar ningún temporal"
        );
    }

    #[test]
    fn write_atomic_failed_replace_keeps_the_old_file_and_removes_the_temp() {
        let dir = tempfile::tempdir().expect("tmp");
        let path = dir.path().join("config.toml");
        fs::write(&path, b"viejo").expect("preparar");
        // Un destino abierto sin compartir: `MoveFileExW` da ERROR_SHARING_VIOLATION.
        let held = hold(&path);
        let r = write_atomic(&path, b"nuevo", FileAccess::Private, |_| Ok(()));
        drop(held);
        let e = r.expect_err("el reemplazo no podía salir bien");
        assert!(e.to_string().contains("MoveFileExW"), "{e}");
        assert_eq!(fs::read(&path).expect("leer"), b"viejo");
        assert_eq!(
            names(dir.path()),
            ["config.toml"],
            "no debe quedar ningún temporal"
        );
    }

    #[test]
    fn write_atomic_read_only_destination_fails_and_keeps_the_old_file() {
        let dir = tempfile::tempdir().expect("tmp");
        let path = dir.path().join("config.toml");
        fs::write(&path, b"viejo").expect("preparar");
        let mut perms = fs::metadata(&path).expect("metadata").permissions();
        perms.set_readonly(true);
        fs::set_permissions(&path, perms).expect("solo lectura");
        // `MOVEFILE_REPLACE_EXISTING` no reemplaza un destino de solo lectura (ACCESS_DENIED).
        let r = write_atomic(&path, b"nuevo", FileAccess::Private, |_| Ok(()));
        let mut perms = fs::metadata(&path).expect("metadata").permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        // solo Windows, para poder borrar la carpeta temporal
        perms.set_readonly(false);
        fs::set_permissions(&path, perms).expect("quitar solo lectura");
        let e = r.expect_err("el reemplazo no podía salir bien");
        assert!(e.to_string().contains("MoveFileExW"), "{e}");
        assert_eq!(fs::read(&path).expect("leer"), b"viejo");
        assert_eq!(
            names(dir.path()),
            ["config.toml"],
            "no debe quedar ningún temporal"
        );
    }

    #[test]
    fn copy_atomic_copies_into_a_new_and_an_existing_destination() {
        let dir = tempfile::tempdir().expect("tmp");
        let from = dir.path().join("origen.toml");
        let to = dir.path().join("copia.toml");
        fs::write(&from, b"contenido").expect("preparar");
        let written = copy_atomic(&from, &to, FileAccess::Private).expect("copiar");
        assert!(written.dir_synced);
        assert_eq!(fs::read(&to).expect("leer"), b"contenido");
        fs::write(&from, b"otro").expect("preparar");
        copy_atomic(&from, &to, FileAccess::Normal).expect("copiar encima");
        assert_eq!(fs::read(&to).expect("leer"), b"otro");
        assert_eq!(names(dir.path()), ["copia.toml", "origen.toml"]);
    }

    #[test]
    fn copy_atomic_failed_replace_keeps_the_old_file_and_removes_the_temp() {
        let dir = tempfile::tempdir().expect("tmp");
        let from = dir.path().join("origen.toml");
        let to = dir.path().join("copia.toml");
        fs::write(&from, b"nuevo").expect("preparar");
        fs::write(&to, b"viejo").expect("preparar");
        let held = hold(&to);
        let r = copy_atomic(&from, &to, FileAccess::Private);
        drop(held);
        let e = r.expect_err("el reemplazo no podía salir bien");
        assert!(e.to_string().contains("MoveFileExW"), "{e}");
        assert_eq!(fs::read(&to).expect("leer"), b"viejo");
        assert_eq!(
            names(dir.path()),
            ["copia.toml", "origen.toml"],
            "no debe quedar ningún temporal"
        );
    }

    #[test]
    fn copy_atomic_private_replaces_an_existing_destination_without_a_temp() {
        let dir = tempfile::tempdir().expect("tmp");
        let from = dir.path().join("origen.toml");
        let to = dir.path().join("copia.toml");
        fs::write(&from, b"nuevo").expect("preparar");
        fs::write(&to, b"viejo").expect("preparar");
        copy_atomic(&from, &to, FileAccess::Private).expect("copiar encima");
        assert_eq!(fs::read(&to).expect("leer"), b"nuevo");
        assert_eq!(
            names(dir.path()),
            ["copia.toml", "origen.toml"],
            "no debe quedar ningún temporal"
        );
    }
}

/// Windows: el motivo de un fallo de `check_local_volume` (#79), compartido por los dos crates que la
/// llaman. `PermissionDenied` es el veredicto; cualquier otro error es que no se pudo comprobar.
pub fn remote_volume_reason(e: &io::Error) -> String {
    if e.kind() == io::ErrorKind::PermissionDenied {
        "está en un volumen remoto".to_owned()
    } else {
        format!("no se pudo comprobar su volumen: {e}")
    }
}

#[cfg(test)]
mod remote_volume_reason_tests {
    use super::*;

    #[test]
    fn el_veredicto_y_el_fallo_de_comprobacion_se_distinguen() {
        let denied = io::Error::from(io::ErrorKind::PermissionDenied);
        assert_eq!(remote_volume_reason(&denied), "está en un volumen remoto");
        let other = io::Error::other("boom");
        assert!(remote_volume_reason(&other).starts_with("no se pudo comprobar su volumen"));
    }
}

#[cfg(test)]
mod write_new_tests {
    use super::*;

    #[test]
    fn write_new_creates_the_file_and_never_replaces_an_existing_one() {
        let dir = tempfile::tempdir().expect("tmp");
        let path = dir.path().join("config.toml");
        write_new(&path, b"nuevo", FileAccess::Private).expect("crear");
        assert_eq!(fs::read(&path).expect("leer"), b"nuevo");
        let e = write_new(&path, b"otro", FileAccess::Private).expect_err("ya existe");
        assert_eq!(e.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&path).expect("leer"), b"nuevo");
        // Ni temporales sueltos.
        assert_eq!(fs::read_dir(dir.path()).expect("leer carpeta").count(), 1);
        assert!(
            !write_new(&dir.path().join("b"), b"x", FileAccess::Private)
                .expect("crear")
                .tmp_left
        );
    }

    #[test]
    fn a_temp_that_cannot_be_removed_after_linking_is_a_warning_not_an_error() {
        let dir = tempfile::tempdir().expect("tmp");
        let (tmp, path) = (dir.path().join(".tmp"), dir.path().join("config.toml"));
        fs::write(&tmp, b"nuevo").expect("temporal");
        let left = link_exclusive(&tmp, &path, |_| {
            Err(io::Error::from(io::ErrorKind::PermissionDenied))
        })
        .expect("el destino quedó enlazado: no es un error");
        assert!(left);
        assert_eq!(fs::read(&path).expect("leer"), b"nuevo");
        assert!(tmp.exists(), "el temporal sobrante sigue ahí");
    }

    #[test]
    fn write_new_reports_tmp_left_when_the_temp_cannot_be_removed() {
        let dir = tempfile::tempdir().expect("tmp");
        let path = dir.path().join("config.toml");
        let written = write_new_with(&path, b"nuevo", FileAccess::Private, |_| {
            Err(io::Error::from(io::ErrorKind::PermissionDenied))
        })
        .expect("el destino quedó escrito: no es un error");
        assert!(written.tmp_left);
        assert_eq!(fs::read(&path).expect("leer"), b"nuevo");
        // El reintento ve el destino: `AlreadyExists`, como siempre.
        let e = write_new(&path, b"otro", FileAccess::Private).expect_err("existe");
        assert_eq!(e.kind(), io::ErrorKind::AlreadyExists);
    }

    #[test]
    fn a_destination_created_before_the_link_is_never_replaced() {
        let dir = tempfile::tempdir().expect("tmp");
        let path = dir.path().join("config.toml");
        // El gancho crea el destino entre el temporal escrito y el enlace.
        let e = replace(
            &path,
            FileAccess::Private,
            |file| file.write_all(b"nuevo"),
            |_| fs::write(&path, b"ajeno"),
            Some(remove_tmp),
        )
        .expect_err("ya existe");
        assert_eq!(e.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&path).expect("leer"), b"ajeno");
        assert_eq!(fs::read_dir(dir.path()).expect("leer carpeta").count(), 1);
    }
}
