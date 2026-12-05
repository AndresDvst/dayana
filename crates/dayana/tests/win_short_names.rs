#![cfg(windows)]
#![allow(clippy::expect_used)]

//! #70: nombres cortos 8.3 en el resolutor real (solo en PC Windows real; Wine no los genera igual).

use dayana::platform::windows::path_resolver::RealResolver;
use dayana::policy::windows::paths::PathResolver;

#[test]
#[ignore = "PC real: nombres cortos 8.3 de verdad (Wine no los genera igual)"]
fn progra_short_name_resolves_to_program_files_before_policy() {
    let resolved = RealResolver
        .resolve(r"C:\PROGRA~1")
        .expect("PROGRA~1 debe existir en un Windows real");
    assert!(
        resolved.final_path.contains("Program Files"),
        "ruta final: {}",
        resolved.final_path
    );
}
