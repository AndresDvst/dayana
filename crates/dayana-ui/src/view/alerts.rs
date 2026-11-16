//! La página Avisos de la ventana (MB-17b, ADR-47 §5, D-64): la misma regla que `alertsView` de
//! la isla (`model.js`). Los casos compartidos están en `extension/…/tests/alerts_cases.tsv`.

use dayana_common::{cut_chars, is_unsafe_char};

use crate::{one_line, strip_unsafe};
use zbus::fdo;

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

/// El texto de la página sin filas.
pub fn alerts_empty_text(view: &AlertsView) -> &'static str {
    match view {
        AlertsView::Unavailable => "Avisos no disponibles",
        AlertsView::Malformed => "Avisos ilegibles",
        AlertsView::List(_) => "Sin avisos",
    }
}

/// El nombre accesible del contador: el número y, en palabras, si alguno es importante (el ámbar
/// no se ve con un lector de pantalla). `None` sin avisos.
pub fn alerts_badge_name(view: &AlertsView) -> Option<String> {
    match view {
        AlertsView::Unavailable => Some("Avisos no disponibles".to_owned()),
        AlertsView::Malformed => Some("Avisos ilegibles".to_owned()),
        AlertsView::List(items) => match (items.len(), view.warn()) {
            (0, _) => None,
            (1, false) => Some("1 aviso".to_owned()),
            (1, true) => Some("1 aviso (importante)".to_owned()),
            (n, false) => Some(format!("{n} avisos")),
            (n, true) => Some(format!("{n} avisos (alguno importante)")),
        },
    }
}

/// Lo que se ve en el contador: el número, «?» si es ilegible y «–» si no está disponible (sin
/// número: no se sabe). `None`: oculto, sin avisos.
pub fn alerts_badge_text(view: &AlertsView) -> Option<String> {
    match view {
        AlertsView::Unavailable => Some("–".to_owned()),
        AlertsView::Malformed => Some("?".to_owned()),
        AlertsView::List(_) => view.badge().map(|n| n.to_string()),
    }
}

/// La tarjeta de avisos del resumen, arriba de Conversación.
pub fn alerts_card_text(view: &AlertsView) -> String {
    match alerts_badge_name(view) {
        Some(name) if view.badge().is_some() => format!("Avisos sin leer: {name}"),
        _ => alerts_empty_text(view).to_owned(),
    }
}

/// Entendido quita el aviso de SU fila: devuelve su id para `DismissAlert` (dos textos iguales no
/// se mezclan).
pub fn dismiss_order(item: &AlertItem) -> u64 {
    item.id
}

/// El nombre accesible del contador de notas.
pub fn notes_badge_name(notes: i64) -> String {
    match notes {
        1 => "1 nota".to_owned(),
        n => format!("{n} notas"),
    }
}

/// Caracteres del título del recordatorio en la tarjeta.
pub const REMINDER_TITLE_MAX: usize = 80;

/// La tarjeta del próximo recordatorio: `local` es su hora local y el título se limpia (una
/// línea, sin caracteres invisibles) y se recorta a [`REMINDER_TITLE_MAX`].
pub fn reminder_line(next: Option<(&str, &str)>) -> String {
    match next {
        Some((local, title)) => format!(
            "Próximo recordatorio: {local} · {}",
            cut_chars(one_line(&strip_unsafe(title)).chars(), REMINDER_TITLE_MAX)
        ),
        None => "Sin recordatorios pendientes".to_owned(),
    }
}

/// El aviso de un Entendido que no se pudo quitar, sin más detalle.
pub const DISMISS_FAILED: &str = "No se pudo quitar el aviso";

/// El aviso de un `DismissAlert` que falló, con un texto fijo: nunca repite el del error. `Ok`
/// (también `false`, «ya no estaba») no avisa: la lista llega de nuevo por `Alerts`.
pub fn dismiss_error_text(result: &zbus::Result<bool>) -> Option<&'static str> {
    let Err(e) = result else {
        return None;
    };
    // `fdo::Error::from` reconoce también el `MethodError` con el nombre de D-Bus.
    Some(match fdo::Error::from(e.clone()) {
        fdo::Error::AccessDenied(_) => "No se pudo quitar el aviso: abre la ventana desde la isla",
        _ => DISMISS_FAILED,
    })
}
