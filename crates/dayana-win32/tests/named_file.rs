//! W-04a: `create_private_file_named` es la API pública con la que `dayana-common` crea `dayana.db`
//! (nombre fijo, `CREATE_NEW`, DACL privada). Esta prueba usa solo la API pública del crate: fija
//! que ya no es privada. La DACL no se puede leer en Wine; se comprueba en el PC (G3-E1).
#![cfg(windows)]

use std::io::ErrorKind;

#[test]
fn create_private_file_named_is_public_and_refuses_an_existing_name() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (file, path) =
        dayana_win32::create_private_file_named(dir.path(), "dayana.db").expect("crear");
    assert_eq!(path, dir.path().join("dayana.db"));
    assert!(path.is_file());
    drop(file);
    let again = dayana_win32::create_private_file_named(dir.path(), "dayana.db");
    assert_eq!(
        again.expect_err("CREATE_NEW debe fallar").kind(),
        ErrorKind::AlreadyExists
    );
}

/// Ninguna entrada que se salga de «un archivo en `dir`» crea nada: `InvalidInput` y `dir` vacía.
#[test]
fn create_private_file_named_rejects_names_that_are_not_a_single_plain_component() {
    let dir = tempfile::tempdir().expect("tempdir");
    for name in [
        "", ".", "..", "..\\x", "a\\b", "a/b", "x:flujo", "CON", "x.", "x ", "C:\\x",
    ] {
        let e = dayana_win32::create_private_file_named(dir.path(), name)
            .expect_err(&format!("{name:?} debe rechazarse"));
        assert_eq!(e.kind(), ErrorKind::InvalidInput, "{name:?}: {e}");
    }
    let leftovers = std::fs::read_dir(dir.path()).expect("leer").count();
    assert_eq!(leftovers, 0, "no se debe haber creado nada");
}
