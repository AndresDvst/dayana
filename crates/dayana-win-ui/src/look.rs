//! W-11b (#47, RF-06.9, RF-06.4, ADR-74): qué se pinta con el acento de `[ui]` y lo que dice Windows.
//! Puro (se prueba en Linux); leer Windows es [`read`].

use dayana_common::accent::{Accent, Rgb, accent_for};

use crate::tint;

/// Lo que Windows dice de sus colores. Por defecto, sin acento y sin contraste alto.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SystemLook {
    /// El color de acento de Windows; `None` si no se pudo leer.
    pub accent: Option<Rgb>,
    /// `Some` con un tema de contraste: sus colores mandan sobre cualquier acento.
    pub high_contrast: Option<SystemColors>,
}

/// Los colores de ventana del tema de contraste.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SystemColors {
    pub background: Rgb,
    pub text: Rgb,
}

/// Los colores de la píldora de la isla.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IslandColors {
    pub background: Rgb,
    pub text: Rgb,
    /// El de las capas de estado del personaje.
    pub tint: Rgb,
}

/// El acento de los marcos propios de la ventana, sobre cada fondo de Fluent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ring {
    pub on_dark: Rgb,
    pub on_light: Rgb,
}

const BLACK: Rgb = Rgb { r: 0, g: 0, b: 0 };
const WHITE: Rgb = Rgb {
    r: 255,
    g: 255,
    b: 255,
};
/// `Palette.background` de Fluent, oscuro y claro.
const DARK_BG: Rgb = Rgb {
    r: 0x1C,
    g: 0x1C,
    b: 0x1C,
};
const LIGHT_BG: Rgb = Rgb {
    r: 0xFA,
    g: 0xFA,
    b: 0xFA,
};

/// La píldora: negra con texto blanco y el personaje tintado con [`tint`]; con un tema de contraste,
/// solo sus colores.
// shortcut: las capas fijas del personaje (cuerpo y ojos) no se recolorean; en un tema de contraste claro el cuerpo se ve poco (es decorativo: el estado lo dice la etiqueta). Quitarlo o dibujar variantes si molesta.
#[must_use]
pub fn island_colors(state: Option<&str>, accent: Option<&str>, look: &SystemLook) -> IslandColors {
    match look.high_contrast {
        Some(colors) => IslandColors {
            background: colors.background,
            text: colors.text,
            tint: colors.text,
        },
        None => IslandColors {
            background: BLACK,
            text: WHITE,
            tint: tint(state, accent, look.accent),
        },
    }
}

/// El acento de los marcos propios de la ventana, legible a 4,5:1 sobre cada fondo (RF-06.4). `None`:
/// se quedan los de Slint (con un tema de contraste, sin acento válido, o `system` sin el de Windows).
// shortcut: Slint no deja cambiar el acento de sus controles (siguen el de Windows); un color fijo solo llega a los marcos propios hasta que Slint lo permita.
#[must_use]
pub fn window_ring(accent: Option<&str>, look: &SystemLook) -> Option<Ring> {
    if look.high_contrast.is_some() {
        return None;
    }
    let color = match Accent::parse(accent?)? {
        Accent::Color(color) => color,
        Accent::System => look.accent?,
    };
    Some(Ring {
        on_dark: accent_for(DARK_BG, color),
        on_light: accent_for(LIGHT_BG, color),
    })
}

/// Lo que dice Windows ahora. Lo que no se pueda leer se registra y queda como si no estuviera: sin
/// acento del sistema (el violeta de Dayana o el de Slint) y sin contraste alto, los colores de
/// siempre, que son legibles.
#[cfg(windows)]
#[must_use]
pub fn read() -> SystemLook {
    use dayana_win32::appearance;
    let rgb = |(r, g, b)| Rgb { r, g, b };
    let accent = match appearance::accent_color() {
        Ok(color) => Some(rgb(color)),
        Err(e) => {
            crate::diag!("dayana-win-ui: no se pudo leer el acento de Windows ({e})");
            None
        }
    };
    let high_contrast = match appearance::high_contrast() {
        Ok(on) => on.then(|| {
            let (background, text) = appearance::window_colors();
            SystemColors {
                background: rgb(background),
                text: rgb(text),
            }
        }),
        Err(e) => {
            crate::diag!("dayana-win-ui: no se sabe si hay contraste alto ({e})");
            None
        }
    };
    SystemLook {
        accent,
        high_contrast,
    }
}
