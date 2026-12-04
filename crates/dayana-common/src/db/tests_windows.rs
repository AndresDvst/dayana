//! W-04a: `Db` en Windows, sin modos de Unix. Solo la lógica (corre en Wine); que `dayana.db` nazca
//! con la DACL privada se comprueba en el PC (G3-E1).
// clippy solo reconoce `cfg(test)` a secas para `allow-expect-in-tests`.
#![allow(clippy::expect_used)]

use super::*;
use tempfile::TempDir;

fn path_in(dir: &TempDir) -> std::path::PathBuf {
    dir.path().join("dayana.db")
}

#[test]
fn open_creates_the_file_and_it_works() {
    let dir = TempDir::new().expect("tmp");
    let path = path_in(&dir);
    let db = Db::open(&path).expect("abrir una ruta nueva");
    assert!(path.is_file());
    let sid = db
        .insert_session("2026-11-04T10:00:00Z", Channel::Text, "sys", "[]", None)
        .expect("escribir");
    assert!(sid > 0);
}

#[test]
fn reopening_works_and_keeps_the_data() {
    let dir = TempDir::new().expect("tmp");
    let path = path_in(&dir);
    drop(Db::open(&path).expect("crear"));
    let db = Db::open(&path).expect("volver a abrir");
    db.insert_session("2026-11-04T10:00:00Z", Channel::Text, "sys", "[]", None)
        .expect("escribir");
    drop(db);
    Db::open_existing(&path).expect("abrir la que ya existe");
}

#[test]
fn an_existing_regular_file_is_accepted() {
    let dir = TempDir::new().expect("tmp");
    let path = path_in(&dir);
    std::fs::File::create(&path).expect("preparar");
    Db::open(&path).expect("un archivo normal vale");
}

#[test]
fn a_directory_is_rejected_as_insecure() {
    let dir = TempDir::new().expect("tmp");
    let path = path_in(&dir);
    std::fs::create_dir(&path).expect("preparar");
    let r = Db::open(&path);
    assert!(
        matches!(&r, Err(DbError::InsecureFile { reason, .. }) if reason == "es un directorio"),
        "{r:?}"
    );
    // `open_existing` no abre el archivo, pero da el mismo motivo.
    let r = Db::open_existing(&path);
    assert!(
        matches!(&r, Err(DbError::InsecureFile { reason, .. }) if reason == "es un directorio"),
        "{r:?}"
    );
}

/// #69: `CreateFile` sobre una carpeta da acceso denegado en Windows real, pero Wine la abre. El creador
/// de la prueba hace lo que Windows (devuelve `PermissionDenied`): el tipo se tiene que mirar antes.
#[test]
fn a_directory_is_rejected_before_trying_to_create_it() {
    let dir = TempDir::new().expect("tmp");
    let path = path_in(&dir);
    std::fs::create_dir(&path).expect("preparar");
    let r = prepare_file_with(&path, |_, _| {
        Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied))
    });
    assert!(
        matches!(&r, Err(DbError::InsecureFile { reason, .. }) if reason == "es un directorio"),
        "{r:?}"
    );
}

#[test]
fn a_relative_path_is_still_rejected() {
    let r = Db::open(Path::new("dayana.db"));
    assert!(matches!(r, Err(DbError::RelativePath { .. })), "{r:?}");
}

#[test]
fn a_missing_parent_folder_is_an_io_error_not_an_insecure_file() {
    let dir = TempDir::new().expect("tmp");
    let path = dir.path().join("no-existe").join("dayana.db");
    let r = Db::open(&path);
    assert!(matches!(r, Err(DbError::Io { .. })), "{r:?}");
}
