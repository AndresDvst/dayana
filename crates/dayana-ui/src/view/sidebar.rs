//! MB-17a (ADR-47 §1–3): las reglas puras de la barra lateral y del personaje de la ventana. Las
//! pruebas están en `tests/window_view.rs` (módulo `mb17a`).

use dayana_common::config::ProviderKind;
use dayana_common::dbus_api::WireState;
use dayana_common::{cut_chars, is_unsafe_char};

use super::{state_view, strip_unsafe};
use crate::{ClientError, one_line};

/// La única clase de bucle: solo la llevan los estados que se mueven (F4.2: CPU cero en reposo).
pub const LOOP_CLASS: &str = "dayana-loop";

/// Los colores de estado del personaje: violeta (activa), ámbar (aprobación), rojo (sin audio) y
/// gris (callada o sin conexión). Es lo único que puede entrar en un SVG.
pub const STATE_COLORS: &[&str] = &["#A78BFA", "#F5B547", "#F87171", "#A1A1AA"];

/// El color pedido no está en [`STATE_COLORS`].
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

/// El estado bajo «Dayana» en la barra lateral: en reposo «Escuchando», como el boceto (P5); el
/// resto, como [`state_view`].
pub fn sidebar_state_label(state: &str) -> String {
    match WireState::parse(state) {
        Some(WireState::Idle) => "Escuchando".to_owned(),
        _ => state_view(state).label,
    }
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

/// Caracteres de cada campo de `Providers` en la barra lateral (`FIELD_MAX` de `model.js`).
const FIELD_MAX: usize = 40;

/// Lo inseguro pasa a espacio (para no pegar palabras) y queda en [`FIELD_MAX`] con «…».
fn field(text: &str) -> String {
    cut_chars(
        text.chars()
            .map(|c| if is_unsafe_char(c) { ' ' } else { c }),
        FIELD_MAX,
    )
}

/// El nombre visible de un proveedor (`ProviderKind::name` o lo que diga el bus); uno que no se
/// conoce sale tal cual. La misma tabla que `PROVIDER_LABELS` de `model.js`.
pub fn provider_label(name: &str) -> &str {
    // «aistudio» es defensivo: ningún origen conocido lo manda, pero la isla lo acepta igual.
    match name {
        "nvidia" => "NVIDIA",
        "openrouter" => "OpenRouter",
        "ai_studio" | "aistudio" => "Google AI Studio",
        "vertex" => "Vertex AI",
        "openai" => "OpenAI",
        "anthropic" => "Anthropic",
        "groq" => "Groq",
        other => other,
    }
}

/// El nombre bonito de un modelo; uno que no se conoce sale con lo que va tras la última `/`.
pub fn model_label(id: &str) -> String {
    // shortcut: tabla de modelos en uso; añadir uno cuando se cambie de modelo
    match id {
        "deepseek-ai/deepseek-v4.1-flash-maas" => "DeepSeek V4.1 Flash".to_owned(),
        "nvidia/nemotron-3.5-lightning-30b-a3b" => "Nemotron 3.5 Lightning".to_owned(),
        "gemini-3.6-flash" => "Gemini 3.6 Flash".to_owned(),
        // Con «a/» lo de tras la barra queda vacío: entonces el id entero.
        other => match other.rsplit('/').next() {
            Some(tail) if !tail.is_empty() => tail.to_owned(),
            _ => other.to_owned(),
        },
    }
}

/// Las etiquetas del desplegable «Tipo» de Ajustes, en el orden de `ProviderKind::ALL`.
pub fn kind_labels() -> [&'static str; ProviderKind::ALL.len()] {
    ProviderKind::ALL.map(|k| provider_label(k.name()))
}

/// El tipo de la posición `i` del desplegable «Tipo»; `None` fuera de rango.
pub fn kind_at(i: usize) -> Option<ProviderKind> {
    ProviderKind::ALL.get(i).copied()
}

/// El pie de la barra lateral: la regla de `providerText` de la isla, más « · <modelo>». `None`
/// es «aún sin leer» (nada que mostrar).
pub fn provider_line(rows: Option<&[(String, String, String)]>) -> String {
    let Some(rows) = rows else {
        return String::new();
    };
    let rows: Vec<[String; 3]> = rows
        .iter()
        .map(|(p, m, s)| {
            [
                provider_label(&field(p)).to_owned(),
                field(&model_label(m)),
                field(s),
            ]
        })
        .collect();
    if let Some([provider, model, _]) = rows.iter().find(|[_, _, s]| s == "ok") {
        return if model.trim().is_empty() {
            format!("Usando {provider}")
        } else {
            format!("Usando {provider} · {model}")
        };
    }
    match rows.first() {
        Some([provider, _, status]) => format!("{provider}: {status}"),
        None => "Sin proveedores".to_owned(),
    }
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

/// Solo estos estados se mueven (`animates` de `model.js`).
fn moves(state: Option<WireState>) -> bool {
    matches!(
        state,
        Some(WireState::Listening | WireState::Thinking | WireState::Speaking)
    )
}

/// Las clases CSS de los acentos del personaje: la del estado ([`state_view`]) primero, o
/// `dayana-disconnected` sin conexión; y [`LOOP_CLASS`] al final solo si el estado se mueve y hay
/// animaciones.
pub fn character_classes(state: Option<&str>, animations: bool) -> Vec<String> {
    let Some(state) = state else {
        return vec!["dayana-disconnected".to_owned()];
    };
    let mut classes = vec![state_view(state).class];
    if animations && moves(WireState::parse(state)) {
        classes.push(LOOP_CLASS.to_owned());
    }
    classes
}

/// Las capas de [`character_layers`] partidas en (base, acentos): la base es lo que no es de color
/// de estado (cuerpo y ojos, quieta); los acentos, las `*-symbolic.svg` (arcos, puntos, insignia,
/// «z»), que son lo único que se mueve.
pub fn character_parts(state: Option<&str>) -> (Vec<&'static str>, Vec<&'static str>) {
    character_layers(state)
        .into_iter()
        .partition(|name| !name.ends_with("-symbolic.svg"))
}

/// Las capas de `character/` del estado, en el orden de `CHARACTER_LAYERS` de `model.js` y con
/// las posturas de `poseFor`. Nunca hay boca (CC-11.2): al hablar solo están los arcos.
pub fn character_layers(state: Option<&str>) -> Vec<&'static str> {
    const ARCS: [&str; 2] = ["arc-left-symbolic.svg", "arc-right-symbolic.svg"];
    const OPEN: [&str; 3] = ["body.svg", "eye-l-open.svg", "eye-r-open.svg"];
    const CLOSED: [&str; 3] = ["body.svg", "eye-l-closed.svg", "eye-r-closed.svg"];
    let layers: &[&[&str]] = match state.and_then(WireState::parse) {
        Some(WireState::Idle) => &[&OPEN],
        Some(WireState::Listening) => &[&ARCS, &["body.svg", "eye-l-wide.svg", "eye-r-wide.svg"]],
        Some(WireState::Thinking) => &[&[
            "body.svg",
            "eye-l-up.svg",
            "eye-r-up.svg",
            "dot-1-symbolic.svg",
            "dot-2-symbolic.svg",
            "dot-3-symbolic.svg",
        ]],
        Some(WireState::Speaking) => &[&ARCS, &OPEN],
        Some(WireState::Approval) => &[&OPEN, &["badge-bang-symbolic.svg"]],
        Some(WireState::Muted) => &[&CLOSED, &["badge-cross-symbolic.svg"]],
        Some(WireState::PausedLocked) => &[&CLOSED, &["badge-z-symbolic.svg", "z-symbolic.svg"]],
        Some(WireState::Deaf) => &[&[
            "body.svg",
            "eye-l-cross.svg",
            "eye-r-cross.svg",
            "badge-bang-symbolic.svg",
        ]],
        Some(WireState::VoiceOff) => &[&[
            "body-dim.svg",
            "eye-l-closed-dim.svg",
            "eye-r-closed-dim.svg",
        ]],
        // Sin conexión, conectando o un valor raro: todo igual (DISCONNECTED de `model.js`).
        None => &[&["body-outline.svg", "eye-l-dot.svg", "eye-r-dot.svg"]],
    };
    layers.concat()
}

/// El color de las capas de estado; siempre uno de [`STATE_COLORS`].
pub fn state_color(state: Option<&str>) -> &'static str {
    match state.and_then(WireState::parse) {
        Some(
            WireState::Idle | WireState::Listening | WireState::Thinking | WireState::Speaking,
        ) => STATE_COLORS[0],
        Some(WireState::Approval) => STATE_COLORS[1],
        Some(WireState::Deaf) => STATE_COLORS[2],
        _ => STATE_COLORS[3],
    }
}

/// `currentColor` pasa a `color`, que solo puede ser uno de [`STATE_COLORS`] (igualdad exacta):
/// nada de fuera entra en el SVG.
pub fn tint_svg(svg: &str, color: &str) -> Result<String, BadColor> {
    if !STATE_COLORS.contains(&color) {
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
