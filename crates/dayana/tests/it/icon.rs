#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

//! W-08b (#39, ADR-74), fase RED: el icono de Windows. `data/icons/dayana.ico` sale de `dayana.svg`
//! con un script y va al repositorio junto a `dayana.ico.sha256` (dos líneas, `svg <hex>` e `ico <hex>`).
//! Así el `.ico` se regenera si cambia el SVG y nadie lo toca a mano.

use std::path::PathBuf;

use dayana_common::sha256::sha256_hex;

fn icons_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../data/icons")
}

fn read(name: &str) -> Vec<u8> {
    let path = icons_dir().join(name);
    assert!(path.is_file(), "falta {}", path.display());
    std::fs::read(&path).expect("leer el archivo")
}

/// `(svg, ico)` del `.sha256`: exactamente dos líneas, en ese orden, con 64 dígitos hex en minúscula.
fn recorded_hashes() -> (String, String) {
    let text = String::from_utf8(read("dayana.ico.sha256")).expect("utf-8");
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 2, "{text:?}");
    let pick = |prefix: &str, line: &str| {
        let hex = line
            .strip_prefix(prefix)
            .unwrap_or_else(|| panic!("la línea debe empezar por {prefix:?}: {line:?}"))
            .trim()
            .to_owned();
        assert!(
            hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
            "{hex:?}"
        );
        hex
    };
    (pick("svg ", lines[0]), pick("ico ", lines[1]))
}

#[test]
fn ico_and_hash_file_exist() {
    for name in ["dayana.ico", "dayana.ico.sha256"] {
        assert!(icons_dir().join(name).is_file(), "falta data/icons/{name}");
    }
}

#[test]
fn recorded_svg_hash_matches_the_svg() {
    let (svg, _) = recorded_hashes();
    assert_eq!(
        svg,
        sha256_hex(&read("dayana.svg")),
        "dayana.svg cambió: hay que regenerar el .ico"
    );
}

#[test]
fn recorded_ico_hash_matches_the_ico() {
    let (_, ico) = recorded_hashes();
    assert_eq!(
        ico,
        sha256_hex(&read("dayana.ico")),
        "dayana.ico no coincide con su hash: no se toca a mano"
    );
}

/// ICONDIR: reservado 0, tipo 1, cinco imágenes cuadradas de 16, 24, 32, 48 y 256 px (el 0 del byte
/// de anchura es 256), cada una dentro del archivo.
#[test]
fn ico_header_has_the_five_sizes() {
    let ico = read("dayana.ico");
    assert!(ico.len() >= 6, "ico demasiado corto");
    let word = |at: usize| u16::from_le_bytes([ico[at], ico[at + 1]]);
    assert_eq!((word(0), word(2)), (0, 1), "ICONDIR: reservado y tipo");
    let count = usize::from(word(4));
    assert_eq!(count, 5);
    assert!(ico.len() >= 6 + 16 * count, "faltan entradas ICONDIRENTRY");
    let mut sizes = Vec::new();
    for i in 0..count {
        let e = &ico[6 + 16 * i..6 + 16 * (i + 1)];
        let side = |b: u8| if b == 0 { 256 } else { u32::from(b) };
        assert_eq!(side(e[0]), side(e[1]), "la imagen {i} no es cuadrada");
        sizes.push(side(e[0]));
        let len = u32::from_le_bytes([e[8], e[9], e[10], e[11]]) as usize;
        let at = u32::from_le_bytes([e[12], e[13], e[14], e[15]]) as usize;
        assert!(
            len > 0 && at + len <= ico.len(),
            "la imagen {i} se sale del archivo"
        );
    }
    sizes.sort_unstable();
    assert_eq!(sizes, [16, 24, 32, 48, 256]);
}
