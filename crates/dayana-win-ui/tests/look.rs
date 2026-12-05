//! W-11b (#47, RF-06.9, RF-06.4, ADR-74): qué colores se pintan según el acento de `[ui]` y lo que
//! dice Windows (acento del sistema y alto contraste). Puro: corre en Linux y en Wine.

use dayana_common::accent::{Rgb, VIOLET, contrast};
use dayana_win_ui::{SystemColors, SystemLook, island_colors, window_ring};

const fn rgb(r: u8, g: u8, b: u8) -> Rgb {
    Rgb { r, g, b }
}

const BLACK: Rgb = rgb(0, 0, 0);
const WHITE: Rgb = rgb(255, 255, 255);
/// Los fondos de la ventana en Fluent (`Palette.background`).
const DARK_BG: Rgb = rgb(0x1C, 0x1C, 0x1C);
const LIGHT_BG: Rgb = rgb(0xFA, 0xFA, 0xFA);
const SYSTEM: Rgb = rgb(0x38, 0xBD, 0xF8);
const HC: SystemColors = SystemColors {
    background: rgb(0xFF, 0xFF, 0xFF),
    text: rgb(0x00, 0x00, 0x80),
};

fn normal(accent: Option<Rgb>) -> SystemLook {
    SystemLook {
        accent,
        high_contrast: None,
    }
}

const CONTRAST: SystemLook = SystemLook {
    accent: Some(SYSTEM),
    high_contrast: Some(HC),
};

/// Con alto contraste no cuenta ningún acento: la isla usa los colores del sistema y la ventana se
/// queda con los de Slint.
#[test]
fn with_high_contrast_every_accent_is_ignored() {
    for accent in [
        None,
        Some("system"),
        Some("#FF00FF"),
        Some("#A78BFA"),
        Some("rojo"),
    ] {
        for state in [None, Some("listening"), Some("approval"), Some("muted")] {
            let colors = island_colors(state, accent, &CONTRAST);
            assert_eq!(colors.background, HC.background, "{accent:?} {state:?}");
            assert_eq!(colors.text, HC.text, "{accent:?} {state:?}");
            assert_eq!(colors.tint, HC.text, "{accent:?} {state:?}");
        }
        assert_eq!(window_ring(accent, &CONTRAST), None, "{accent:?}");
    }
}

/// `system` es el acento de Windows, en la isla y en la ventana; sin él, el violeta en la isla y el
/// de Slint en la ventana.
#[test]
fn system_uses_the_accent_of_windows() {
    let look = normal(Some(SYSTEM));
    let colors = island_colors(Some("listening"), Some("system"), &look);
    assert_eq!(
        (colors.background, colors.text, colors.tint),
        (BLACK, WHITE, SYSTEM)
    );
    let ring = window_ring(Some("system"), &look).expect("hay acento");
    assert_eq!(ring.on_dark, SYSTEM);
    assert!(contrast(ring.on_light, LIGHT_BG) >= 4.5, "{ring:?}");

    let none = normal(None);
    assert_eq!(
        island_colors(Some("listening"), Some("system"), &none).tint,
        VIOLET
    );
    assert_eq!(window_ring(Some("system"), &none), None);
}

/// Un acento fijo no mira el del sistema, y siempre llega a 4,5:1 sobre su fondo (RF-06.4).
#[test]
fn a_fixed_accent_is_always_legible() {
    for text in [
        "#000000", "#FFFFFF", "#1C1C1C", "#FAFAFA", "#123456", "#FFFF00",
    ] {
        let look = normal(Some(SYSTEM));
        let ring = window_ring(Some(text), &look).expect("hay acento");
        assert!(contrast(ring.on_dark, DARK_BG) >= 4.5, "{text} {ring:?}");
        assert!(contrast(ring.on_light, LIGHT_BG) >= 4.5, "{text} {ring:?}");
        let tint = island_colors(Some("listening"), Some(text), &look).tint;
        assert!(contrast(tint, BLACK) >= 4.5, "{text} {tint:?}");
    }
}

/// Un color de estado propio (`approval`, ámbar) no cambia con ningún acento (RF-05: no se confunde).
#[test]
fn no_accent_recolors_a_fixed_state() {
    let amber = Rgb::parse_hex("#F5B547").expect("ámbar");
    for accent in [Some("system"), Some("#FF0000")] {
        let tint = island_colors(Some("approval"), accent, &normal(Some(SYSTEM))).tint;
        assert_eq!(tint, amber, "{accent:?}");
    }
}

/// Antes de que llegue el acento, o con uno que no se entiende, la ventana no pinta nada suyo.
#[test]
fn without_a_valid_accent_the_window_keeps_slints() {
    for accent in [None, Some(""), Some("rojo")] {
        assert_eq!(
            window_ring(accent, &normal(Some(SYSTEM))),
            None,
            "{accent:?}"
        );
    }
}
