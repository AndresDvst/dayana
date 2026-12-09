//! W-06a (ADR-63, lección de AR-21): los textos y las tablas de la interfaz que la isla copia
//! (`model.js` y los `.tsv` de `extension/…/tests/`), puros y sin GTK, para que los lean la ventana
//! de Linux y la de Windows. `crates/dayana-common/tests/ui_text_island.rs` los compara con la isla.

use crate::dbus_api::{ApprovalWire, KIND_NORMAL, KIND_SUDO, MeetWire, WireState};
use crate::sha256::sha256;
use crate::{cut_chars, is_control_or_bidi, is_unsafe_char};

/// Etiqueta y clase CSS de un valor de la propiedad `State`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateView {
    pub label: String,
    pub class: String,
    /// El valor no está en la tabla: la ventana lo deja en el registro.
    pub unknown: bool,
}

/// La misma tabla que la isla (`LABELS` de `model.js`). Un valor desconocido no se muestra: la
/// clase nunca lleva texto de fuera.
pub fn state_view(state: &str) -> StateView {
    let (label, class) = match WireState::parse(state) {
        Some(WireState::Idle) => ("Dayana", "dayana-idle"),
        Some(WireState::Listening) => ("Escuchando", "dayana-listening"),
        Some(WireState::Thinking) => ("Pensando", "dayana-thinking"),
        Some(WireState::Approval) => ("Esperando aprobación", "dayana-approval"),
        Some(WireState::Speaking) => ("Hablando", "dayana-speaking"),
        Some(WireState::Muted) => ("Silenciada", "dayana-muted"),
        Some(WireState::PausedLocked) => ("En pausa", "dayana-paused-locked"),
        Some(WireState::Deaf) => ("Micrófono sin audio", "dayana-deaf"),
        Some(WireState::VoiceOff) => ("Voz no disponible", "dayana-voice-off"),
        None => ("Estado desconocido", "dayana-unknown"),
    };
    StateView {
        label: label.to_owned(),
        class: class.to_owned(),
        unknown: class == "dayana-unknown",
    }
}

/// El estado bajo «Dayana» en la barra lateral: en reposo «Escuchando», como el boceto (P5); el
/// resto, como [`state_view`].
pub fn sidebar_state_label(state: &str) -> String {
    match WireState::parse(state) {
        Some(WireState::Idle) => "Escuchando".to_owned(),
        _ => state_view(state).label,
    }
}

/// Los colores de estado del personaje: violeta (activa), ámbar (aprobación), rojo (sin audio) y
/// gris (callada o sin conexión). Es lo único que puede entrar en un SVG.
pub const STATE_COLORS: &[&str] = &["#A78BFA", "#F5B547", "#F87171", "#A1A1AA"];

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

/// La única clase de bucle: solo la llevan los estados que se mueven (F4.2: CPU cero en reposo).
pub const LOOP_CLASS: &str = "dayana-loop";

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

/// Solo estos estados se mueven (`animates` de `model.js`).
fn moves(state: Option<WireState>) -> bool {
    matches!(
        state,
        Some(WireState::Listening | WireState::Thinking | WireState::Speaking)
    )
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

/// Caracteres de cada campo de `Providers` en la barra lateral (`FIELD_MAX` de `model.js`).
pub const FIELD_MAX: usize = 40;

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

/// El Whisper local no se cargó por falta de RAM (W-13a, ADR-73): la voz y el dictado de la ventana;
/// no es «repítelo», repetir no lo arregla. La isla lo enseña como `Transcript` (copia en `model.js`, atada en `tests/ui_text_island.rs`).
pub const NO_MEMORY: &str = "No hay memoria para entenderte ahora";

/// La pista bajo los botones de la tarjeta de aprobación (ADR-47 §6).
pub const VOICE_HINT: &str = "Si Dayana te lo pregunta en voz alta, también vale «sí» / «no»";

/// El aviso bajo el detalle mientras Aprobar espera a que se vea entero.
pub const SCROLL_HINT: &str = "Hay más abajo: baja hasta el final para poder aprobar";

/// El texto de la bandeja de Windows que relanza la isla (W-10a, ADR-64).
pub const TRAY_OPEN_ISLAND: &str = "Abrir isla";

/// El nombre accesible tras la etiqueta de la isla: pulsar abre la ventana (W-10a, como `island.js`).
pub const OPEN_WINDOW_HINT: &str = "Abrir la ventana de Dayana";

/// El aviso cuando la isla cae en bucle y el demonio deja de relanzarla (W-10a, ADR-64).
pub const ISLAND_FAILED: &str = "La isla no arranca; Dayana sigue escuchando";

/// En Windows la isla solo dice «Voz no disponible» si falta el detector: este aviso nombra las
/// grabaciones y cómo hacerlas. En Linux no se usa: allí basta `voice_off` (O-10).
pub const MISSING_WAKE_RECORDINGS: &str = "La voz no arrancó: faltan tus grabaciones de «Dayana». Grábalas con dayana.exe --record-wake desde una PowerShell normal.";

/// Cuando una grabación no vale (el error ya la nombra). `--record-wake` no sustituye las que hay y
/// el detector no carga con una sola mala: primero hay que borrarla. El umbral no se arregla así.
pub const DELETE_WAKE_CLIP_HINT: &str = r"Borra ese archivo de %LOCALAPPDATA%\Dayana-models\wake y, si hace falta, graba otra vez con dayana.exe --record-wake desde una PowerShell normal.";

/// Cuando falla la carpeta de las grabaciones (por ejemplo, hay demasiadas).
pub const EMPTY_WAKE_FOLDER_HINT: &str = r"Borra los .wav de %LOCALAPPDATA%\Dayana-models\wake y vuelve a grabar con dayana.exe --record-wake desde una PowerShell normal.";

/// De qué tipo es la aprobación de una tarjeta.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardKind {
    Normal,
    /// Solo la contesta su ventana de administrador.
    Sudo,
    /// Un `kind` que esta versión no conoce: no se puede contestar (falla cerrado).
    Unknown,
}

/// La pista solo si la voz oye ahora (`heard`, de [`heard_state`]), Meet se sabe y no graba ni
/// termina, la tarjeta es `normal` y la voz puede contestarla (`voice_ok`; un correo no, CC-11.10).
/// Lo que no se sabe la oculta: un `sudo`, un tipo desconocido o
/// sin tarjeta, Meet sin leer o `Unknown`, y la voz silenciada, en pausa, sorda, apagada o sin leer.
pub fn voice_hint_visible(
    heard: Option<WireState>,
    meet: Option<MeetWire>,
    kind: Option<CardKind>,
    voice_ok: bool,
) -> bool {
    use WireState::*;
    voice_ok
        && kind == Some(CardKind::Normal)
        && meet.is_some_and(|m| m != MeetWire::Unknown && !m.is_active())
        && matches!(
            heard,
            Some(Idle | Listening | Thinking | Approval | Speaking)
        )
}

/// El último estado que dice algo de la voz. `Thinking` y `Approval` tapan a la voz en `State`
/// (`combined` del demonio): con ellos se queda el anterior. Uno desconocido o ninguno no se sabe.
// shortcut: silenciar desde la isla o por voz durante una aprobación no se ve (`State` sigue en
// `approval`) y la pista queda hasta que acabe; Silenciar en la ventana sí la oculta. Se cierra
// cuando el demonio publique el estado de la voz aparte.
pub fn heard_state(previous: Option<WireState>, state: Option<&str>) -> Option<WireState> {
    match state.and_then(WireState::parse) {
        Some(WireState::Thinking | WireState::Approval) => previous,
        other => other,
    }
}

/// Caracteres de un aviso, el mismo tope que el demonio y `ALERT_MAX` de `model.js`.
pub const ALERT_MAX: usize = 300;

/// El mayor id que la isla lee sin perder precisión (`Number.isSafeInteger`).
const MAX_SAFE_ID: u64 = (1 << 53) - 1;

/// El nivel de un aviso; uno desconocido es `Info`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlertLevel {
    Info,
    Warn,
}

/// Una fila de la página: su id (el de Entendido), su nivel y el texto ya saneado.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlertItem {
    pub id: u64,
    pub level: AlertLevel,
    pub label: String,
}

/// Lo que se muestra de la propiedad `Alerts`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AlertsView {
    /// Aún sin leer: sin demonio, cambiando de demonio o la lectura falló. No es «sin avisos».
    Unavailable,
    /// Alguna fila no era válida: no se muestra ninguna.
    Malformed,
    /// Las filas leídas, del más viejo al más nuevo; vacía es «sin avisos».
    List(Vec<AlertItem>),
}

impl AlertsView {
    /// Las filas que se ven (ninguna si no está [`AlertsView::List`]).
    pub fn items(&self) -> &[AlertItem] {
        match self {
            AlertsView::List(items) => items,
            AlertsView::Unavailable | AlertsView::Malformed => &[],
        }
    }

    /// El número del contador; `None` si no hay filas.
    pub fn badge(&self) -> Option<usize> {
        let n = self.items().len();
        (n > 0).then_some(n)
    }

    /// Alguno es `warn`: el contador va en ámbar.
    pub fn warn(&self) -> bool {
        self.items().iter().any(|i| i.level == AlertLevel::Warn)
    }
}

/// `None` = aún sin leer ([`AlertsView::Unavailable`]). Todo o nada: un id 0, mayor que 2^53-1 o
/// repetido da [`AlertsView::Malformed`]. Cada carácter de [`is_unsafe_char`] pasa a espacio y el
/// texto queda en [`ALERT_MAX`] con «…».
pub fn alerts_view(alerts: Option<&[(u64, String, String)]>) -> AlertsView {
    let Some(rows) = alerts else {
        return AlertsView::Unavailable;
    };
    let mut seen = std::collections::HashSet::new();
    if !rows
        .iter()
        .all(|(id, _, _)| (1..=MAX_SAFE_ID).contains(id) && seen.insert(*id))
    {
        return AlertsView::Malformed;
    }
    AlertsView::List(
        rows.iter()
            .map(|(id, level, text)| AlertItem {
                id: *id,
                level: if level == "warn" {
                    AlertLevel::Warn
                } else {
                    AlertLevel::Info
                },
                label: cut_chars(
                    text.chars()
                        .map(|c| if is_unsafe_char(c) { ' ' } else { c }),
                    ALERT_MAX,
                ),
            })
            .collect(),
    )
}

/// Como [`strip_controls`], y además quita lo invisible de [`is_unsafe_char`] (ancho cero,
/// selectores de variación, etiquetas…): nada puede esconderse en lo que se aprueba. Un espacio
/// raro pasa a espacio normal, para no pegar palabras.
pub fn strip_unsafe(text: &str) -> String {
    text.chars()
        .filter_map(|c| match c {
            '\n' | '\t' => Some(c),
            c if !is_unsafe_char(c) => Some(c),
            c if c.is_whitespace() => Some(' '),
            _ => None,
        })
        .collect()
}

/// Quita los caracteres de [`is_control_or_bidi`] salvo `\n` y `\t`: el texto de fuera no puede
/// mandar secuencias ANSI u OSC a la terminal ni cambiar con marcas bidi el orden visible.
pub fn strip_controls(text: &str) -> String {
    text.chars()
        .filter(|c| !is_control_or_bidi(*c) || matches!(c, '\n' | '\t'))
        .collect()
}

/// Como [`strip_controls`], y además `\n` y `\t` pasan a espacio.
pub fn one_line(s: &str) -> String {
    strip_controls(s)
        .chars()
        .map(|c| if matches!(c, '\n' | '\t') { ' ' } else { c })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voice_hint_visible_table() {
        use CardKind::{Normal, Sudo, Unknown as Odd};
        use MeetWire::*;
        use WireState::*;
        let n = Some(Normal);
        // Visible: voz que oye, Meet conocido y quieto, tarjeta normal.
        for heard in [Idle, Listening, Thinking, Approval, Speaking] {
            for meet in [Off, Disabled] {
                assert!(
                    voice_hint_visible(Some(heard), Some(meet), n, true),
                    "{heard:?} {meet:?}"
                );
            }
        }
        let hidden = [
            (Some(Idle), Some(Recording), n, true),
            (Some(Idle), Some(Finishing), n, true),
            (Some(Idle), Some(MeetWire::Unknown), n, true),
            (Some(Idle), None, n, true),
            (Some(Idle), Some(Off), Some(Sudo), true),
            (Some(Idle), Some(Off), Some(Odd), true),
            (Some(Idle), Some(Off), None, true),
            (Some(Muted), Some(Off), n, true),
            (Some(PausedLocked), Some(Off), n, true),
            (Some(Deaf), Some(Off), n, true),
            (Some(VoiceOff), Some(Off), n, true),
            (None, Some(Off), n, true),
            (Some(Idle), Some(Off), n, false),
            (Some(Approval), Some(Disabled), n, false),
        ];
        for (heard, meet, kind, voice_ok) in hidden {
            assert!(
                !voice_hint_visible(heard, meet, kind, voice_ok),
                "{heard:?} {meet:?} {kind:?} {voice_ok}"
            );
        }
    }

    fn pending(kind: &str, id: u64, detail: &str) -> ApprovalWire {
        ApprovalWire {
            id,
            kind: kind.to_owned(),
            title: "Ejecutar un comando".to_owned(),
            detail: detail.to_owned(),
            ..ApprovalWire::default()
        }
    }

    /// ADR-66, RF-05.5: la tarjeta de `--sudo` enseña el detalle (con el exe y sus parámetros), trae el
    /// id para aprobar y su *digest* no es el de la tarjeta genérica que ven la isla y la ventana.
    #[test]
    fn the_sudo_card_shows_the_detail_and_signs_it() {
        let wire = pending(
            KIND_SUDO,
            7,
            "Programa: C:\\x.exe\u{202E}\nParámetros exactos: a",
        );
        let card = sudo_card(&wire).expect("tarjeta de sudo");
        assert_eq!(card.kind, CardKind::Sudo);
        assert_eq!(card.approve_id, Some(7));
        assert_eq!(card.title, "Permiso de administrador");
        assert_eq!(card.text, "Programa: C:\\x.exe\nParámetros exactos: a");
        let generic = approval_card(&wire).expect("tarjeta genérica");
        assert_eq!(generic.approve_id, None, "fuera de `--sudo` no hay botones");
        assert_ne!(shown_digest(&card), shown_digest(&generic));
        let other = sudo_card(&pending(
            KIND_SUDO,
            7,
            "Programa: C:\\x.exe\nParámetros exactos: b",
        ))
        .expect("tarjeta");
        assert_ne!(shown_digest(&card), shown_digest(&other));
    }

    #[test]
    fn only_a_pending_sudo_with_a_detail_gets_a_sudo_card() {
        for wire in [
            pending(KIND_NORMAL, 7, "algo"),
            pending("otra", 7, "algo"),
            pending(KIND_SUDO, 0, "algo"),
            pending(KIND_SUDO, 7, ""),
            pending(KIND_SUDO, 7, " \n\u{200B}"),
        ] {
            assert_eq!(sudo_card(&wire), None, "{wire:?}");
        }
    }

    #[test]
    fn heard_state_keeps_the_voice_under_thinking_and_approval() {
        use WireState::*;
        assert_eq!(heard_state(Some(Muted), Some("approval")), Some(Muted));
        assert_eq!(heard_state(Some(Idle), Some("thinking")), Some(Idle));
        assert_eq!(heard_state(None, Some("approval")), None);
        assert_eq!(heard_state(Some(Idle), Some("muted")), Some(Muted));
        assert_eq!(heard_state(Some(Idle), Some("algo-nuevo")), None);
        assert_eq!(heard_state(Some(Idle), None), None);
    }
}

/// Retardo antes de poder pulsar «Ejecutar» o «Aprobar».
pub const RUN_DELAY: std::time::Duration = std::time::Duration::from_millis(1500);

/// `true` si ya pasó [`RUN_DELAY`]: antes no se puede aprobar.
pub fn run_enabled(elapsed: std::time::Duration) -> bool {
    elapsed >= RUN_DELAY
}

/// «Aprobar» de la ventana (O-1): con la ventana activa y [`RUN_DELAY`] desde que se vio la
/// tarjeta y desde la última activación, para que el clic que la trae al frente no apruebe.
pub fn approve_enabled(
    active: bool,
    since_shown: std::time::Duration,
    since_activated: std::time::Duration,
) -> bool {
    active && run_enabled(since_shown) && run_enabled(since_activated)
}

/// Margen, en píxeles, para dar por visto el final del detalle (redondeos de GTK).
pub const SEEN_EPSILON: f64 = 1.0;

/// `true` si el `vadjustment` del detalle (`value`, `page_size`, `upper`) muestra su final: cabe
/// sin desplazarse o se bajó hasta abajo (A1 de la G2 de cierre de F4, ADR-25). Sin medir aún
/// (`page` 0) no se da por visto.
pub fn seen_all(value: f64, page: f64, upper: f64) -> bool {
    page > 0.0 && value + page >= upper - SEEN_EPSILON
}

/// La tarjeta de una aprobación pendiente en la ventana (RF-05.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Card {
    pub kind: CardKind,
    /// El id que responden Aprobar y Rechazar; `None` (sin botones) salvo en las `normal`.
    pub approve_id: Option<u64>,
    pub title: String,
    pub text: String,
}

/// La tarjeta de la ventana `--sudo` de Windows (W-08a, RF-05.5, ADR-66): solo un `sudo` pendiente con
/// detalle. El texto es el detalle entero (el `.exe` y sus parámetros) y trae el id para aprobar; su
/// *digest* es el que exige el demonio. Las demás superficies pintan [`approval_card`], sin botones.
#[must_use]
pub fn sudo_card(view: &ApprovalWire) -> Option<Card> {
    let text = strip_unsafe(&view.detail);
    (view.id != 0 && view.kind == KIND_SUDO && !text.trim().is_empty()).then(|| Card {
        kind: CardKind::Sudo,
        approve_id: Some(view.id),
        title: SUDO_TITLE.to_owned(),
        text,
    })
}

/// El título fijo de un `sudo`.
const SUDO_TITLE: &str = "Permiso de administrador";

/// `None` sin pendiente (id 0). Una `normal` muestra su título y su detalle, limpios, con botones.
/// Un `sudo` remite a su ventana de administrador con un título fijo, sin botones ni nada de lo
/// que trae (el título también puede llevar el comando). Un tipo desconocido no se puede responder.
pub fn approval_card(view: &ApprovalWire) -> Option<Card> {
    if view.id == 0 {
        return None;
    }
    let title = || one_line(&strip_unsafe(&view.title));
    let (kind, approve_id, title, text) = match view.kind.as_str() {
        KIND_NORMAL => (
            CardKind::Normal,
            Some(view.id),
            title(),
            strip_unsafe(&view.detail),
        ),
        KIND_SUDO => (
            CardKind::Sudo,
            None,
            SUDO_TITLE.to_owned(),
            "Necesita permisos de administrador. Revisa la ventana de administrador.".to_owned(),
        ),
        _ => (
            CardKind::Unknown,
            None,
            title(),
            "Tipo de aprobación desconocido: no se puede responder desde aquí".to_owned(),
        ),
    };
    Some(Card {
        kind,
        approve_id,
        title,
        text,
    })
}

/// M10: el SHA-256 de lo que la ventana MUESTRA (`título ‖ 0x00 ‖ texto`, UTF-8, ya limpio). El
/// demonio calcula el mismo valor con esta función para comprobar que se aprobó lo que se vio.
/// El separador 0x00 es inequívoco solo para tarjetas de `approval_card` y `sudo_card`, que quitan los
/// controles (NUL incluido) del título y del texto.
pub fn shown_digest(card: &Card) -> [u8; 32] {
    let bytes = [card.title.as_bytes(), &[0u8], card.text.as_bytes()].concat();
    sha256(&bytes)
}
