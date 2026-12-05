//! W-10a (RF-06.4, RF-06.8): los SVG y el color del personaje que comparten las dos ventanas.

use dayana_common::accent::{Rgb, VIOLET, accent_for};
use dayana_common::character::{character_color, layer_svg};
use dayana_common::dbus_api::WireState;
use dayana_common::ui_text::character_layers;

const BLACK: Rgb = Rgb { r: 0, g: 0, b: 0 };
const DARK: Rgb = Rgb {
    r: 0x10,
    g: 0x10,
    b: 0x60,
};

#[test]
fn every_layer_of_every_state_has_its_svg() {
    let states = WireState::ALL
        .iter()
        .map(|s| Some(s.as_str()))
        .chain([None]);
    for state in states {
        let layers = character_layers(state);
        assert!(!layers.is_empty(), "{state:?}");
        for name in layers {
            let svg = layer_svg(name).unwrap_or_default();
            assert!(
                svg.contains("<svg") && svg.contains("</svg>"),
                "{state:?}: {name}"
            );
        }
    }
}

#[test]
fn an_unknown_layer_has_no_svg() {
    assert_eq!(layer_svg("no-existe.svg"), None);
}

#[test]
fn the_active_color_is_the_accent_readable_on_black() {
    for accent in [VIOLET, DARK] {
        assert_eq!(
            character_color(Some("idle"), accent),
            accent_for(BLACK, accent).to_hex()
        );
    }
}

#[test]
fn the_approval_color_ignores_the_accent() {
    assert_eq!(
        character_color(Some("approval"), VIOLET),
        character_color(Some("approval"), DARK)
    );
}
