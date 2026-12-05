//! Las partes puras, sin GTK, de la ventana de Dayana (F4-U05a, F4-U05b, F4-U06): qué se
//! muestra y qué se puede responder. Las pruebas están en `tests/window_view.rs`.

use dayana_common::dbus_api::{ApprovalWire, WireState};

use crate::{ClientError, RUN_DELAY, one_line};

// Movidos a `dayana-common` (W-06a): los comparte la ventana de Windows.
pub use dayana_common::ui_text::{
    Card, CardKind, SCROLL_HINT, SEEN_EPSILON, StateView, approval_card, approve_enabled, seen_all,
    state_view, strip_unsafe,
};

// Movidos a `dayana-common` (W-11a): los comparte la ventana de Windows.
pub use dayana_common::ui_views::{
    ABOUT_USER_LABEL, ABOUT_USER_NOTICE, CONTINUES_EARLIER, Cleaned, HISTORY_EMPTY,
    HISTORY_NO_TURNS, HISTORY_NOTHING_TO_READ, HISTORY_PICK, NO_PREVIEW, NOTE_ALREADY_GONE,
    NOTE_BODY_A11Y, NOTE_BODY_MAX, NOTE_DELETE_BODY, NOTE_DELETE_TITLE, NOTE_DELETED,
    NOTE_DISCARD_BODY, NOTE_GONE, NOTE_NEEDS_TITLE, NOTE_NEW_LABEL, NOTE_REMIND_A11Y,
    NOTE_REMIND_PLACEHOLDER, NOTE_SAVED, NOTE_TITLE_A11Y, NOTE_TITLE_MAX, NOTE_TITLE_PLACEHOLDER,
    NOTE_UNTITLED, NOTES_EMPTY, NoteForm, RESUME_LABEL, RESUME_TOOLTIP, channel_label,
    cleaned_notice, continues_from_text, editable_text, form_changed, more_text, note_error_text,
    note_subtitle, note_too_long, reminder_input, sendable, skipped_text,
};

/// Tipo de una línea del detalle de una aprobación.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    Added,
    Removed,
    Context,
    /// Aviso del demonio ([`UNTYPED_RECIPIENT_NOTICE`]), en rojo (A12b).
    Notice,
}

/// El prefijo del aviso, el mismo del demonio (RF-05.12); `tests/shared_cases.rs` lo compara con la isla.
pub use dayana_common::UNTYPED_RECIPIENT_NOTICE;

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

/// `true` si `State` acaba de volver a reposo ([`WireState::is_rest`]): la ventana relee entonces
/// la conversación. De un reposo a otro no relee; un valor desconocido no es reposo.
pub fn became_idle(previous: &str, now: &str) -> bool {
    let rest = |s: &str| WireState::parse(s).is_some_and(WireState::is_rest);
    !rest(previous) && rest(now)
}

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

mod accent;
mod settings;
mod voice;
pub use accent::*;
pub use settings::*;
pub use voice::*;

mod sidebar;
pub use sidebar::*;

mod alerts;
pub use alerts::*;

mod conversation;
pub use conversation::*;
