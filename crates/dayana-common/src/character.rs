//! W-10a (RF-06.4, RF-06.8, ADR-74): el color y los SVG de las capas del personaje, compartidos
//! por la ventana de Linux y la de Windows. Las pruebas están en `tests/character.rs`.

use crate::accent::{Rgb, accent_for};
use crate::ui_text::{STATE_COLORS, state_color};

const BLACK: Rgb = Rgb { r: 0, g: 0, b: 0 };

/// El color de las capas de estado del personaje: el acento (a 4,5:1 sobre negro) en los estados
/// activos y el de [`state_color`] en los demás.
pub fn character_color(state: Option<&str>, accent: Rgb) -> String {
    let color = state_color(state);
    if color == STATE_COLORS[0] {
        accent_for(BLACK, accent).to_hex()
    } else {
        color.to_owned()
    }
}

macro_rules! layer_files {
    ($($name:literal),* $(,)?) => {
        &[$(($name, include_str!(concat!(
            "../../../extension/dayana@andresdvst.github.io/character/", $name
        )))),*]
    };
}

/// Las capas de las posturas, las mismas que dibuja la isla.
const LAYER_FILES: &[(&str, &str)] = layer_files!(
    "arc-left-symbolic.svg",
    "arc-right-symbolic.svg",
    "body.svg",
    "body-dim.svg",
    "body-outline.svg",
    "eye-l-open.svg",
    "eye-r-open.svg",
    "eye-l-wide.svg",
    "eye-r-wide.svg",
    "eye-l-up.svg",
    "eye-r-up.svg",
    "eye-l-closed.svg",
    "eye-r-closed.svg",
    "eye-l-cross.svg",
    "eye-r-cross.svg",
    "eye-l-closed-dim.svg",
    "eye-r-closed-dim.svg",
    "eye-l-dot.svg",
    "eye-r-dot.svg",
    "dot-1-symbolic.svg",
    "dot-2-symbolic.svg",
    "dot-3-symbolic.svg",
    "badge-bang-symbolic.svg",
    "badge-cross-symbolic.svg",
    "badge-z-symbolic.svg",
    "z-symbolic.svg",
);

/// El SVG entero de la capa `name` de `character/`; `None` si la capa no existe.
pub fn layer_svg(name: &str) -> Option<&'static str> {
    LAYER_FILES
        .iter()
        .find(|(file, _)| *file == name)
        .map(|(_, svg)| *svg)
}
