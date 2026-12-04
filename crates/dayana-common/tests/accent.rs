//! W-P5 (RF-06.9, RF-06.4, ADR-74), fase RED: el color de acento. La tabla `accent_cases.tsv` es la
//! misma que leerá la prueba `gjs` de la isla, para que las dos copias de `accent_for` no diverjan.
//!
//! Contrato: `dayana_common::accent::{Rgb {r, g, b: u8}, contrast, accent_for, Accent}`.
//! - `Rgb::parse_hex(&str) -> Option<Rgb>`: solo `#RRGGBB` exacto (mayúsculas o minúsculas);
//!   `Rgb::to_hex(self) -> String` en mayúsculas.
//! - `contrast(Rgb, Rgb) -> f64`: WCAG 2.
//! - `accent_for(bg: Rgb, accent: Rgb) -> Rgb`: el algoritmo está en la cabecera de la tabla.
//! - `Accent::{System, Color(Rgb)}`, `Accent::parse(&str) -> Option<Accent>`, `Accent::as_config_str(self)
//!   -> String`, `Default` (`#A78BFA` fuera de Windows, `System` en Windows). Los tres tipos son
//!   `Clone + Copy + Debug + PartialEq + Eq`.

#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

use dayana_common::accent::{Accent, Rgb, accent_for, contrast};
use std::path::PathBuf;

const fn rgb(r: u8, g: u8, b: u8) -> Rgb {
    Rgb { r, g, b }
}

fn hex(text: &str) -> Rgb {
    Rgb::parse_hex(text).unwrap_or_else(|| panic!("hex válido: {text}"))
}

#[test]
fn parse_hex_accepts_only_an_exact_hash_and_six_hex_digits() {
    assert_eq!(Rgb::parse_hex("#A78BFA"), Some(rgb(0xA7, 0x8B, 0xFA)));
    assert_eq!(Rgb::parse_hex("#a78bfa"), Some(rgb(0xA7, 0x8B, 0xFA)));
    assert_eq!(Rgb::parse_hex("#000000"), Some(rgb(0, 0, 0)));
    assert_eq!(Rgb::parse_hex("#FfFfFf"), Some(rgb(255, 255, 255)));
    for bad in [
        "",
        "#",
        "#FFF",
        "A78BFA",
        "#A78BF",
        "#A78BFAA",
        " #A78BFA",
        "#A78BFA ",
        "#A78BFA\n",
        "#A78BGA",
        "#+78BFA",
        "#A78 FA",
        "##A78BFA",
        "#ÁA8BFA",
        "system",
    ] {
        assert_eq!(Rgb::parse_hex(bad), None, "{bad:?}");
    }
}

#[test]
fn to_hex_is_uppercase_and_round_trips() {
    assert_eq!(rgb(0xA7, 0x8B, 0xFA).to_hex(), "#A78BFA");
    assert_eq!(rgb(0, 0, 0).to_hex(), "#000000");
    assert_eq!(rgb(1, 2, 3).to_hex(), "#010203");
    assert_eq!(hex("#a78bfa").to_hex(), "#A78BFA");
}

#[test]
fn contrast_follows_wcag_2() {
    let (black, white) = (rgb(0, 0, 0), rgb(255, 255, 255));
    assert!((contrast(black, white) - 21.0).abs() < 1e-9);
    assert!((contrast(white, black) - 21.0).abs() < 1e-9, "simétrico");
    let violet = hex("#A78BFA");
    assert!((contrast(violet, violet) - 1.0).abs() < 1e-12);
    // Valor de referencia calculado a mano: violeta por defecto sobre el fondo de la isla.
    assert!((contrast(violet, hex("#0E0E10")) - 7.086).abs() < 1e-3);
}

/// Los fondos y los acentos de las pruebas de propiedades: la rejilla de 5 valores por canal, más los
/// fondos reales (isla, ventana clara y oscura de libadwaita).
fn colors() -> Vec<Rgb> {
    let steps = [0u8, 64, 128, 192, 255];
    let mut out = Vec::new();
    for r in steps {
        for g in steps {
            for b in steps {
                out.push(rgb(r, g, b));
            }
        }
    }
    out.extend(["#0E0E10", "#242424", "#FAFAFA", "#7A7A7A", "#7B7B7B"].map(hex));
    out
}

#[test]
fn accent_for_always_reaches_the_minimum_contrast_and_is_idempotent() {
    for bg in colors() {
        for accent in colors() {
            let used = accent_for(bg, accent);
            assert!(
                contrast(used, bg) >= 4.5,
                "{} sobre {} da {}",
                accent.to_hex(),
                bg.to_hex(),
                used.to_hex()
            );
            assert_eq!(accent_for(bg, used), used, "idempotente");
            if contrast(accent, bg) >= 4.5 {
                assert_eq!(used, accent, "si ya llega, no cambia");
            }
        }
    }
}

#[test]
fn accent_for_moves_toward_white_on_a_dark_background_and_toward_black_on_a_light_one() {
    let dark = accent_for(hex("#0E0E10"), hex("#1E3A8A"));
    assert!(
        dark.r > 0x1E && dark.g > 0x3A && dark.b > 0x8A,
        "{}",
        dark.to_hex()
    );
    let light = accent_for(hex("#FFFFFF"), hex("#FACC15"));
    assert!(
        light.r < 0xFA && light.g < 0xCC && light.b < 0x15,
        "{}",
        light.to_hex()
    );
}

/// Las líneas de datos de `accent_cases.tsv`. Un comentario empieza por «# » (con espacio): un dato
/// empieza por «#» y el color, así que no vale el filtro `starts_with('#')` de las otras tablas.
fn rows() -> Vec<Vec<String>> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../extension/dayana@andresdvst.github.io/tests/accent_cases.tsv");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    text.lines()
        .filter(|l| !l.is_empty() && !l.starts_with("# "))
        .map(|l| l.split('\t').map(str::to_owned).collect())
        .collect()
}

#[test]
fn accent_for_matches_the_shared_table() {
    let rows = rows();
    assert_eq!(rows.len(), 13, "la tabla trae 13 casos");
    for row in rows {
        assert_eq!(row.len(), 3, "tres columnas: {row:?}");
        let got = accent_for(hex(&row[0]), hex(&row[1]));
        assert_eq!(got.to_hex(), row[2], "{row:?}");
    }
}

#[test]
fn the_default_accent_is_violet_outside_windows_and_the_system_one_on_windows() {
    if cfg!(windows) {
        assert_eq!(Accent::default(), Accent::System);
    } else {
        assert_eq!(Accent::default(), Accent::Color(rgb(0xA7, 0x8B, 0xFA)));
        assert_eq!(Accent::default().as_config_str(), "#A78BFA");
    }
}

#[test]
fn accent_parses_system_or_an_exact_hex_and_prints_what_it_parsed() {
    assert_eq!(Accent::parse("system"), Some(Accent::System));
    assert_eq!(
        Accent::parse("#3584E4"),
        Some(Accent::Color(rgb(0x35, 0x84, 0xE4)))
    );
    assert_eq!(Accent::parse("#3584e4"), Accent::parse("#3584E4"));
    for bad in [
        "", "violeta", "#FFF", "3584E4", "System", "SYSTEM", " system", "system ", "#GGGGGG",
    ] {
        assert_eq!(Accent::parse(bad), None, "{bad:?}");
    }
    assert_eq!(Accent::System.as_config_str(), "system");
    assert_eq!(
        Accent::Color(rgb(0x35, 0x84, 0xE4)).as_config_str(),
        "#3584E4"
    );
    for accent in [
        Accent::System,
        Accent::Color(rgb(1, 2, 3)),
        Accent::default(),
    ] {
        assert_eq!(Accent::parse(&accent.as_config_str()), Some(accent));
    }
}

#[test]
fn the_default_accent_is_the_one_of_the_platform() {
    let violet = Accent::Color(Rgb {
        r: 0xA7,
        g: 0x8B,
        b: 0xFA,
    });
    assert_eq!(Accent::platform_default(true), Accent::System);
    assert_eq!(Accent::platform_default(false), violet);
    assert_eq!(Accent::default(), Accent::platform_default(cfg!(windows)));
}

// ---------- W-P5 tanda 2: `Accent::resolve` ----------
//
// Contrato nuevo: `Accent::resolve(self, system: Option<Rgb>) -> Rgb`. Un color fijo gana siempre;
// `System` toma el del sistema y, si no hay (Linux, o no se pudo leer), el violeta de Dayana.

#[test]
fn resolve_a_fixed_color_ignores_the_system_one() {
    let blue = rgb(0x35, 0x84, 0xE4);
    assert_eq!(Accent::Color(blue).resolve(None), blue);
    assert_eq!(Accent::Color(blue).resolve(Some(rgb(1, 2, 3))), blue);
}

#[test]
fn resolve_system_takes_the_system_color_or_falls_back_to_violet() {
    let violet = rgb(0xA7, 0x8B, 0xFA);
    assert_eq!(
        Accent::System.resolve(Some(rgb(0x12, 0x34, 0x56))),
        rgb(0x12, 0x34, 0x56)
    );
    assert_eq!(Accent::System.resolve(None), violet);
    assert_eq!(violet, hex("#A78BFA"));
}
