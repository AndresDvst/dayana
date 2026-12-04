//! W-P5 (RF-06.9, RF-06.4, ADR-74): el CSS y los colores del personaje que salen del acento. Las
//! pruebas están en `tests/accent_view.rs`.

use dayana_common::accent::{Accent, Rgb, VIOLET, accent_for};

use dayana_common::ui_text::{STATE_COLORS, state_color};

const BLACK: Rgb = Rgb { r: 0, g: 0, b: 0 };
/// Fondo de las tarjetas: sobre él se lee el texto en color de acento.
const CARD_BG: Rgb = Rgb {
    r: 0x17,
    g: 0x17,
    b: 0x1A,
};
/// El texto oscuro de serie de la ventana (`--accent-fg-color` de `style.css`).
const DARK_TEXT: Rgb = Rgb {
    r: 0x0E,
    g: 0x0E,
    b: 0x10,
};

/// Un `gdk::RGBA` (cada canal de 0 a 1) a 8 bits: redondea y recorta; NaN es 0.
pub fn rgb_from_unit(r: f32, g: f32, b: f32) -> Rgb {
    // `as` de f32 a u8 satura y deja NaN en 0; el `clamp` y el `round` dejan el valor exacto.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let channel = |c: f32| (c.clamp(0.0, 1.0) * 255.0).round() as u8;
    Rgb {
        r: channel(r),
        g: channel(g),
        b: channel(b),
    }
}

/// El color que hay que poner encima de `style.css`: `None` si no llegó el acento, si no está
/// `style.css` (Contraste alto, D-60) o si el resuelto es el violeta (ya es el de `style.css`, y
/// regenerarlo cambiaría `--accent-color`); si no, el resuelto.
pub fn accent_to_apply(
    accent: Option<Accent>,
    custom_css: bool,
    system: Option<Rgb>,
) -> Option<Rgb> {
    let resolved = accent.filter(|_| custom_css)?.resolve(system);
    (resolved != VIOLET).then_some(resolved)
}

/// El CSS que pone `accent` donde `style.css` tiene el violeta. Solo `#RRGGBB` calculados aquí; no
/// toca «Aprobar» (RF-05) ni añade animaciones. Con Contraste alto no se carga (D-60).
pub fn accent_css(accent: Rgb) -> String {
    let bg = accent.to_hex();
    // Texto sobre el acento y acento como texto o punto, siempre a 4,5:1 (RF-06.4).
    let fg = accent_for(accent, DARK_TEXT).to_hex();
    let text = accent_for(CARD_BG, accent).to_hex();
    let dot = accent_for(BLACK, accent).to_hex();
    format!(
        ":root {{
  --accent-bg-color: {bg};
  --accent-fg-color: {fg};
  --accent-color: {text};
  --dayana-user-bubble-bg: {bg};
  --dayana-user-bubble-fg: {fg};
}}
.navigation-sidebar > row:selected .dayana-tile {{
  background-color: var(--accent-bg-color);
  color: var(--accent-fg-color);
}}
.dayana-idle .dayana-dot,
.dayana-listening .dayana-dot,
.dayana-thinking .dayana-dot,
.dayana-speaking .dayana-dot {{ background-color: {dot}; }}
"
    )
}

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
