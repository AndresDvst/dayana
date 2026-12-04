//! MB-17a (ADR-47 §1–3): las reglas puras de la barra lateral y del personaje de la ventana. Las
//! pruebas están en `tests/window_view.rs` (módulo `mb17a`).

use dayana_common::accent::Rgb;
use dayana_common::config::ProviderKind;
use dayana_common::dbus_api::WireState;

use super::strip_unsafe;
use crate::{ClientError, one_line};

// Movidos a `dayana-common` (W-06a): los comparte la ventana de Windows.
pub use dayana_common::ui_text::{
    LOOP_CLASS, STATE_COLORS, character_classes, character_layers, character_parts, model_label,
    provider_label, provider_line, sidebar_state_label, state_color,
};

/// El color pedido no es un `#RRGGBB`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BadColor;

/// Las entradas de la barra lateral, en el orden del boceto: (nombre en la pila, título).
pub const fn sidebar_pages() -> [(&'static str, &'static str); 6] {
    [
        ("conversation", "Conversación"),
        ("history", "Historial"),
        ("notes", "Notas"),
        ("alerts", "Avisos"),
        ("log", "Registro"),
        ("settings", "Ajustes"),
    ]
}

/// El contador de Notas: oculto (`None`) a cero, como el de Avisos.
pub fn notes_badge_text(n: i64) -> Option<String> {
    (n > 0).then(|| n.to_string())
}

/// Con Contraste alto manda el tema del sistema: el CSS propio no se carga (D-60).
pub fn loads_custom_css(high_contrast: bool) -> bool {
    !high_contrast
}

/// Qué hacer con el CSS propio cuando Contraste alto vale `high_contrast` y el CSS está (o no)
/// cargado: `Some(true)` añadirlo, `Some(false)` quitarlo y `None` dejarlo como está.
pub fn css_transition(loaded: bool, high_contrast: bool) -> Option<bool> {
    let wanted = loads_custom_css(high_contrast);
    (wanted != loaded).then_some(wanted)
}

/// El aviso cuando Silenciar o Activar escucha no se confirma. Un plazo agotado no dice que no se
/// aplicó: pudo cambiar, y lo dice el estado de la barra lateral.
pub fn mute_error_text(e: &ClientError) -> String {
    match e {
        ClientError::Unconfirmed { .. } => {
            "No se confirmó el cambio del silencio; mira el estado de Dayana".to_owned()
        }
        other => format!(
            "No se pudo cambiar el silencio: {}",
            one_line(&strip_unsafe(&other.to_string()))
        ),
    }
}

/// `true` si `State` es `muted`: entonces el botón activa la escucha.
pub fn is_muted(state: Option<&str>) -> bool {
    state.and_then(WireState::parse) == Some(WireState::Muted)
}

/// Las etiquetas del desplegable «Tipo» de Ajustes, en el orden de `ProviderKind::ALL`.
pub fn kind_labels() -> [&'static str; ProviderKind::ALL.len()] {
    ProviderKind::ALL.map(|k| provider_label(k.name()))
}

/// El tipo de la posición `i` del desplegable «Tipo»; `None` fuera de rango.
pub fn kind_at(i: usize) -> Option<ProviderKind> {
    ProviderKind::ALL.get(i).copied()
}

/// La etiqueta de Silenciar según `State` (`buttonsFor` de la isla, sin Detener). Sin voz o con un
/// estado que no se conoce no hay botón.
pub fn mute_label(state: &str) -> Option<&'static str> {
    match WireState::parse(state)? {
        WireState::Muted => Some("Activar escucha"),
        WireState::VoiceOff => None,
        _ => Some("Silenciar"),
    }
}

/// `currentColor` pasa a `color`, que solo puede ser un `#RRGGBB` exacto (`Rgb::parse_hex`): con el
/// acento elegido ya no hay tabla, pero nada más que seis dígitos hexadecimales entra en el SVG.
pub fn tint_svg(svg: &str, color: &str) -> Result<String, BadColor> {
    if Rgb::parse_hex(color).is_none() {
        return Err(BadColor);
    }
    Ok(svg.replace("currentColor", color))
}

macro_rules! layer_files {
    ($($name:literal),* $(,)?) => {
        &[$(($name, include_str!(concat!(
            "../../../../extension/dayana@andresdvst.github.io/character/", $name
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

/// Lo de dentro del `<svg>` de una capa.
fn layer_body(name: &str) -> &'static str {
    // Sin capa o sin la forma `<svg …>…</svg>` queda vacía: los SVG son fijos (`include_str!`) y
    // `composed_has_exactly_the_layers_of_the_state` comprueba cada capa de cada estado.
    LAYER_FILES
        .iter()
        .find(|(file, _)| *file == name)
        .and_then(|(_, svg)| {
            let start = svg.find("<svg")?;
            let open = start + svg[start..].find('>')? + 1;
            let close = svg.rfind("</svg>")?;
            svg.get(open..close)
        })
        .unwrap_or("")
}

/// Las capas `layers` de `character/` en un solo `<svg viewBox="0 0 100 100">`; las de estado
/// (`*-symbolic.svg`, en el `#bebebe` simbólico de GTK) teñidas de `color` con [`tint_svg`].
pub fn compose_layers(layers: &[&str], color: &str) -> Result<String, BadColor> {
    let mut svg = String::from(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100">"#);
    for &name in layers {
        let body = layer_body(name);
        if name.ends_with("-symbolic.svg") {
            svg.push_str(&body.replace("#bebebe", "currentColor"));
        } else {
            svg.push_str(body);
        }
    }
    svg.push_str("</svg>\n");
    tint_svg(&svg, color)
}
