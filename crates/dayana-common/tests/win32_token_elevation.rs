//! #76: `TokenElevation` es de tamaño fijo y `token_info` (dos pasadas) falla con ERROR_BAD_LENGTH
//! en Windows real, aunque Wine lo acepte. Prueba de texto sobre el código de producción de
//! `dayana-win32` (que no compila en Linux): `TokenElevation` nunca se pasa a `token_info`.

const LIB_RS: &str = include_str!("../../dayana-win32/src/lib.rs");

/// El código de producción: hasta el primer módulo de pruebas.
fn production() -> &'static str {
    let marker = concat!("#[cfg", "(test)]");
    match LIB_RS.split_once(marker) {
        Some((prod, _)) => prod,
        None => panic!("lib.rs debía tener un módulo de pruebas"),
    }
}

#[test]
fn token_elevation_never_goes_through_token_info() {
    let call = concat!("token_info", "(");
    let class = concat!("Token", "Elevation");
    let bad: Vec<&str> = production()
        .lines()
        .filter(|l| l.contains(call) && l.contains(class))
        .collect();
    assert!(
        bad.is_empty(),
        "TokenElevation pasa por token_info: {bad:?}"
    );
}

#[test]
fn is_elevated_asks_with_the_exact_struct_size() {
    let prod = production();
    assert!(prod.contains(concat!("size_of::<TOKEN_", "ELEVATION>()")));
    assert!(prod.contains(concat!("            Token", "Elevation,")));
}
