//! Las partes puras, sin GTK, de la ventana de Dayana (F4-U05a, F4-U05b, F4-U06): qué se
//! muestra y qué se puede responder. Las pruebas están en `tests/window_view.rs`.

use dayana_common::dbus_api::{ApprovalWire, KIND_NORMAL, KIND_SUDO, WireState};
use dayana_common::is_unsafe_char;

use crate::{ClientError, RUN_DELAY, one_line, run_enabled};

/// El texto que se puede enviar, sin los espacios de los bordes; `None` si queda vacío.
pub fn sendable(text: &str) -> Option<&str> {
    Some(text.trim()).filter(|t| !t.is_empty())
}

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

/// De qué tipo es la aprobación de una tarjeta.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardKind {
    Normal,
    /// Solo la contesta su ventana de administrador.
    Sudo,
    /// Un `kind` que esta versión no conoce: no se puede contestar (falla cerrado).
    Unknown,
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
            "Permiso de administrador".to_owned(),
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

/// Tipo de una línea del detalle de una aprobación.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    Added,
    Removed,
    Context,
    /// Aviso del demonio ([`UNTYPED_RECIPIENT_NOTICE`]), en rojo (A12b).
    Notice,
}

/// Copia de `UNTYPED_RECIPIENT_NOTICE` del demonio (`crates/dayana/src/policy/approval.rs`, RF-05.12);
/// `tests/shared_cases.rs` comprueba que es igual allí y en la isla.
pub const UNTYPED_RECIPIENT_NOTICE: &str = "ATENCIÓN: esta dirección no la escribiste tú:";

/// Las líneas del detalle sin caracteres de control ni invisibles ([`strip_unsafe`]), cada una
/// con su tipo según el prefijo (`+` o `-`), que se conserva. El detalle va entero, sin recortar.
///
/// A12b: solo las líneas del principio con [`UNTYPED_RECIPIENT_NOTICE`] son `Notice`. El demonio las
/// pone delante de su parte; el `why` del modelo va siempre detrás de ella (tras «Dayana dice:»), así
/// que un prefijo copiado ahí nunca está al principio y no se destaca.
pub fn diff_lines(detail: &str) -> Vec<(LineKind, String)> {
    let mut leading = true;
    detail
        .lines()
        .map(|line| {
            let line = strip_unsafe(line);
            leading = leading && line.starts_with(UNTYPED_RECIPIENT_NOTICE);
            if leading {
                return (LineKind::Notice, line);
            }
            let kind = match line.chars().next() {
                Some('+') => LineKind::Added,
                Some('-') => LineKind::Removed,
                _ => LineKind::Context,
            };
            (kind, line)
        })
        .collect()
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

/// `true` si `State` acaba de volver a reposo ([`WireState::is_rest`]): la ventana relee entonces
/// la conversación. De un reposo a otro no relee; un valor desconocido no es reposo.
pub fn became_idle(previous: &str, now: &str) -> bool {
    let rest = |s: &str| WireState::parse(s).is_some_and(WireState::is_rest);
    !rest(previous) && rest(now)
}

/// Margen, en píxeles, para dar por visto el final del detalle (redondeos de GTK).
pub const SEEN_EPSILON: f64 = 1.0;

/// `true` si el `vadjustment` del detalle (`value`, `page_size`, `upper`) muestra su final: cabe
/// sin desplazarse o se bajó hasta abajo (A1 de la G2 de cierre de F4, ADR-25). Sin medir aún
/// (`page` 0) no se da por visto.
pub fn seen_all(value: f64, page: f64, upper: f64) -> bool {
    page > 0.0 && value + page >= upper - SEEN_EPSILON
}

/// El aviso bajo el detalle mientras Aprobar espera a que se vea entero.
pub const SCROLL_HINT: &str = "Hay más abajo: baja hasta el final para poder aprobar";

/// Líneas enteras que enseña el detalle antes de desplazarse.
pub const DETAIL_LINES: i32 = 10;

/// Alto máximo del detalle con líneas de `line` píxeles y `margin` arriba: corta la siguiente
/// línea por la mitad, para que se note que el texto sigue (AR-21).
pub fn detail_cut_height(line: i32, margin: i32) -> i32 {
    margin + DETAIL_LINES * line + line / 2
}

/// Cuánto falta para que [`approve_enabled`] pueda dar `true`; `None` si ya lo da o si la ventana
/// no está activa (entonces lo vuelve a mirar `is-active`).
pub fn approve_wait(
    active: bool,
    since_shown: std::time::Duration,
    since_activated: std::time::Duration,
) -> Option<std::time::Duration> {
    if !active || approve_enabled(active, since_shown, since_activated) {
        return None;
    }
    let left = |since| RUN_DELAY.saturating_sub(since);
    Some(left(since_shown).max(left(since_activated)))
}

/// La nota bajo un turno con partes que no se pueden mostrar; `None` si no hay ninguna.
pub fn skipped_text(skipped: usize) -> Option<String> {
    match skipped {
        0 => None,
        1 => Some("(1 parte no se puede mostrar)".to_owned()),
        n => Some(format!("({n} partes no se pueden mostrar)")),
    }
}

/// El texto del aviso de la ventana cuando no hay un demonio verificado.
pub fn banner_text(e: &ClientError) -> String {
    match e {
        ClientError::NotRunning => "Dayana no está activa".to_owned(),
        other => format!(
            "Dayana no está activa ({})",
            one_line(&strip_unsafe(&other.to_string()))
        ),
    }
}

/// El aviso tras `Approve` o `Reject` en la ventana; `None` si la respuesta resolvió la pendiente.
/// Un plazo agotado no dice que no llegó: pudo aplicarse.
pub fn answer_text(sent: &Result<bool, ClientError>) -> Option<String> {
    match sent {
        Ok(true) => None,
        Ok(false) => Some("Ya no estaba pendiente".to_owned()),
        Err(e @ ClientError::Unconfirmed { .. }) => Some(e.to_string()),
        // F4-U09: el demonio negó la respuesta o no pudo comprobar la ventana; el texto dice qué hacer.
        Err(e @ (ClientError::Unauthorized | ClientError::Unverified)) => Some(e.to_string()),
        Err(e) => Some(format!(
            "La respuesta no llegó a Dayana: {}",
            one_line(&strip_unsafe(&e.to_string()))
        )),
    }
}

/// El aviso tras Detener; `None` si había un turno y se paró.
pub fn cancel_text(done: &Result<bool, ClientError>) -> Option<String> {
    match done {
        Ok(true) => None,
        Ok(false) => Some("No había nada que detener".to_owned()),
        Err(e @ ClientError::Unconfirmed { .. }) => Some(e.to_string()),
        Err(e) => Some(format!(
            "No se pudo detener: {}",
            one_line(&strip_unsafe(&e.to_string()))
        )),
    }
}

/// Qué id manda un clic en la tarjeta, o `None` si ese botón no puede responder ahora (O-1,
/// RF-05.4). Solo responde una tarjeta con `approve_id` (una `normal`) y sin otra respuesta en
/// curso. Rechazar no espera; Aprobar exige además que la tarjeta se haya visto, que su detalle se
/// vea hasta el final ahora (`seen_end`, de [`seen_all`]), que no haya caducado y
/// [`approve_enabled`].
// shortcut: 8 parámetros; agruparlos en una estructura si crece otro más.
#[allow(clippy::too_many_arguments)]
pub fn answer_id(
    card: Option<&Card>,
    answering: bool,
    approve: bool,
    active: bool,
    since_shown: Option<std::time::Duration>,
    since_activated: std::time::Duration,
    expired: bool,
    seen_end: bool,
) -> Option<u64> {
    let id = card?.approve_id?;
    if answering {
        return None;
    }
    if !approve {
        return Some(id);
    }
    let shown = since_shown?;
    (seen_end && !expired && approve_enabled(active, shown, since_activated)).then_some(id)
}

/// La aprobación que muestra la ventana y desde cuándo (la cuenta de Aprobar).
#[derive(Debug, Default)]
pub struct Shown {
    pub view: ApprovalWire,
    pub card: Option<Card>,
    /// Cuándo apareció esta vista; `None` si no hay tarjeta.
    pub shown_at: Option<std::time::Instant>,
    /// Se envió una respuesta y aún no cambió `Approval`.
    pub answering: bool,
    /// La época del demonio con la que se vio (ver [`deliverable`]).
    pub epoch: u64,
}

impl Shown {
    /// Cambia a `view`; `true` si cambió algo (el id, el contenido o `expires_at`). Entonces la
    /// cuenta empieza en `now` y no hay respuesta en curso. La misma vista no toca nada.
    pub fn set(&mut self, view: ApprovalWire, now: std::time::Instant) -> bool {
        if self.view == view {
            return false;
        }
        self.card = approval_card(&view);
        self.shown_at = self.card.as_ref().map(|_| now);
        self.answering = false;
        self.view = view;
        true
    }
}

/// Una respuesta solo sale hacia el demonio con el que se vio la tarjeta: tras un cambio de dueño
/// los ids vuelven a empezar y el mismo número sería otra aprobación.
pub fn deliverable(order_epoch: u64, current: u64) -> bool {
    order_epoch == current
}

// ---------- Historial y Registro (F4-U06): textos puros ----------

/// El canal de una sesión del Historial, en palabras. Uno desconocido se ve, limpio.
pub fn channel_label(channel: &str) -> String {
    match channel {
        "voice" => "Voz".to_owned(),
        "text" => "Texto".to_owned(),
        "meet_summary" => "Resumen de Meet".to_owned(),
        other => format!("Canal: {}", one_line(&strip_unsafe(other))),
    }
}

/// La segunda línea de una fila del Registro: hora, herramienta, riesgo, quién aprobó, resultado y
/// código. Lo que viene de la BD pasa por `strip_unsafe`; los valores que no conoce, también. Una
/// fila incoherente (aprobada sin aprobador, o un aprobador sin aprobación) lo dice.
pub fn action_subtitle(row: &dayana_common::db::ActionRow) -> String {
    let clean = |s: &str| one_line(&strip_unsafe(s));
    let mut approval = match (row.approval.as_str(), row.approved_by.as_deref()) {
        ("no_requerida", _) => "sin aprobación".to_owned(),
        ("aprobada", Some(by)) => format!(
            "aprobada por {}",
            match by {
                "voice" => "voz".to_owned(),
                "island" => "la isla".to_owned(),
                "window" => "la ventana".to_owned(),
                "sudo_window" => "la ventana de administrador".to_owned(),
                other => clean(other),
            }
        ),
        ("aprobada", None) => "aprobada (sin aprobador registrado)".to_owned(),
        ("rechazada", _) => "rechazada".to_owned(),
        ("caducada", _) => "caducada".to_owned(),
        ("cancelada", _) => "cancelada".to_owned(),
        (other, _) => clean(other),
    };
    if let (false, Some(by)) = (row.approval == "aprobada", row.approved_by.as_deref()) {
        approval.push_str(&format!(" · aprobador inesperado: {}", clean(by)));
    }
    let outcome = match row.outcome.as_str() {
        "ok" => "bien".to_owned(),
        "error" => "error".to_owned(),
        "cancelada" => "cancelada".to_owned(),
        "no_ejecutada" => "no se ejecutó".to_owned(),
        "auth_cancelada" => "contraseña cancelada".to_owned(),
        other => clean(other),
    };
    let code = row
        .exit_code
        .map_or_else(String::new, |c| format!(" (código {c})"));
    format!(
        "{} · {} · riesgo {} · {approval} · {outcome}{code}",
        clean(&row.ts_local),
        clean(&row.tool),
        clean(&row.risk)
    )
}

// ---------- Notas (F4-U07): textos y validación puros ----------

/// El aviso escrito en el editor: vacío → sin aviso; si no, `AAAA-MM-DD HH:MM`. Solo mira la
/// forma: si esa hora existe lo decide la BD (`InvalidReminder`).
pub fn reminder_input(text: &str) -> Result<Option<&str>, &'static str> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    let shape = text.len() == 16
        && text.bytes().enumerate().all(|(i, b)| match i {
            4 | 7 => b == b'-',
            10 => b == b' ',
            13 => b == b':',
            _ => b.is_ascii_digit(),
        });
    if shape {
        Ok(Some(text))
    } else {
        Err("El aviso va como AAAA-MM-DD HH:MM, por ejemplo 2026-11-20 09:30")
    }
}

/// La segunda línea de una nota en la lista: cuándo se creó, su aviso y si es «sobre ti».
pub fn note_subtitle(note: &dayana_common::db::StoredNote) -> String {
    let clean = |s: &str| one_line(&strip_unsafe(s));
    let mut out = format!("creada {}", clean(&note.created_at));
    if let Some(remind) = &note.remind_local {
        out.push_str(&format!(" · aviso {}", clean(remind)));
    }
    if note.about_user {
        out.push_str(" · sobre ti");
    }
    out
}

/// Lo que dice el editor cuando falla `what` («guardar», «borrar»). Con la BD ocupada por el
/// demonio (más de 2 s), que se reintente: lo escrito sigue en el formulario.
pub fn note_error_text(e: &dayana_common::db::NoteFailure, what: &str) -> String {
    use dayana_common::db::NoteFailure;
    match e {
        NoteFailure::Busy => "Dayana está guardando; inténtalo de nuevo".to_owned(),
        NoteFailure::InvalidReminder => {
            "El aviso no vale: esa hora local no existe o no es válida".to_owned()
        }
        NoteFailure::Denied => "Dayana bloqueó una escritura fuera de las notas".to_owned(),
        NoteFailure::Other(why) => format!(
            "No se pudo {what} la nota: {}",
            one_line(&strip_unsafe(why))
        ),
    }
}

/// Lo que [`editable_text`] quitó: los `\r` de cada `\r\n` y los demás controles C0.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Cleaned {
    pub line_ends: usize,
    pub controls: usize,
}

impl std::ops::Add for Cleaned {
    type Output = Cleaned;
    fn add(self, other: Cleaned) -> Cleaned {
        Cleaned {
            line_ends: self.line_ends + other.line_ends,
            controls: self.controls + other.controls,
        }
    }
}

/// Lo que va al editor de una nota: el texto tal cual (un `Entry` o un `TextView` no interpretan
/// markup), salvo los controles C0 que no son `\n` ni `\t`. Devuelve también qué se quitó, para
/// avisarlo: al guardar ya no estará.
pub fn editable_text(text: &str) -> (String, Cleaned) {
    let mut out = String::with_capacity(text.len());
    let mut cleaned = Cleaned::default();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' if chars.peek() == Some(&'\n') => cleaned.line_ends += 1,
            '\n' | '\t' => out.push(c),
            c if c < ' ' => cleaned.controls += 1,
            c => out.push(c),
        }
    }
    (out, cleaned)
}

/// El aviso del editor tras [`editable_text`]; `None` si no se quitó nada.
pub fn cleaned_notice(cleaned: Cleaned) -> Option<String> {
    match cleaned {
        Cleaned {
            line_ends: 0,
            controls: 0,
        } => None,
        Cleaned { controls: 0, .. } => Some(
            "Se normalizaron los saltos de línea de esta nota; al guardar quedarán así.".to_owned(),
        ),
        Cleaned {
            line_ends,
            controls,
        } => Some(format!(
            "Se quitaron {} caracteres de control de esta nota; al guardar ya no estarán.",
            line_ends + controls
        )),
    }
}

/// Lo que hay en el formulario de una nota (o lo que se cargó en él).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NoteForm {
    pub title: String,
    pub body: String,
    pub remind: String,
    pub about_user: bool,
}

/// `true` si `now` tiene cambios sin guardar respecto a lo cargado. Los espacios alrededor del
/// aviso no cuentan: al guardar se quitan.
pub fn form_changed(loaded: &NoteForm, now: &NoteForm) -> bool {
    loaded.title != now.title
        || loaded.body != now.body
        || loaded.about_user != now.about_user
        || loaded.remind.trim() != now.remind.trim()
}

/// Caracteres (puntos de código) que admite el editor en el título y en el cuerpo.
pub const NOTE_TITLE_MAX: usize = 200;
pub const NOTE_BODY_MAX: usize = 8000;

/// `Some(aviso)` si el título o el cuerpo pasan de su tope; entonces no se guarda.
pub fn note_too_long(title: &str, body: &str) -> Option<String> {
    let (t, b) = (title.chars().count(), body.chars().count());
    if t > NOTE_TITLE_MAX {
        Some(format!(
            "El título pasa de {NOTE_TITLE_MAX} caracteres (tiene {t})."
        ))
    } else if b > NOTE_BODY_MAX {
        Some(format!(
            "El cuerpo pasa de {NOTE_BODY_MAX} caracteres (tiene {b})."
        ))
    } else {
        None
    }
}

mod settings;
mod voice;
pub use settings::*;
pub use voice::*;

mod sidebar;
pub use sidebar::*;

mod alerts;
pub use alerts::*;

mod conversation;
pub use conversation::*;
