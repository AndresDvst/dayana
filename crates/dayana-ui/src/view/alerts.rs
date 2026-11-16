//! La página Avisos de la ventana (MB-17b, ADR-47 §5, D-64): la misma regla que `alertsView` de
//! la isla (`model.js`). Los casos compartidos están en `extension/…/tests/alerts_cases.tsv`.

use dayana_common::{cut_chars, is_unsafe_char};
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
pub struct AlertsView {
    pub items: Vec<AlertItem>,
    /// El número del contador; `None` sin avisos.
    pub badge: Option<usize>,
    /// Alguno es `warn`: el contador va en ámbar.
    pub warn: bool,
    /// Alguna fila no era válida: no se muestra ninguna.
    pub malformed: bool,
}

/// `None` = aún sin leer. Todo o nada: un id 0, mayor que 2^53-1 o repetido deja la lista vacía
/// y `malformed`. Cada carácter de [`is_unsafe_char`] pasa a espacio y el texto queda en
/// [`ALERT_MAX`] con «…».
pub fn alerts_view(alerts: Option<&[(u64, String, String)]>) -> AlertsView {
    let rows = alerts.unwrap_or_default();
    let mut seen = std::collections::HashSet::new();
    if !rows
        .iter()
        .all(|(id, _, _)| (1..=MAX_SAFE_ID).contains(id) && seen.insert(*id))
    {
        return AlertsView {
            items: Vec::new(),
            badge: None,
            warn: false,
            malformed: true,
        };
    }
    let items: Vec<AlertItem> = rows
        .iter()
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
        .collect();
    AlertsView {
        badge: (!items.is_empty()).then_some(items.len()),
        warn: items.iter().any(|i| i.level == AlertLevel::Warn),
        malformed: false,
        items,
    }
}

/// El texto de la página sin filas.
pub fn alerts_empty_text(view: &AlertsView) -> &'static str {
    if view.malformed {
        "Avisos ilegibles"
    } else {
        "Sin avisos"
    }
}

/// El nombre accesible del contador: el número y, en palabras, si alguno es importante (el ámbar
/// no se ve con un lector de pantalla). `None` sin avisos.
pub fn alerts_badge_name(view: &AlertsView) -> Option<String> {
    if view.malformed {
        return Some("Avisos ilegibles".to_owned());
    }
    let name = match (view.badge?, view.warn) {
        (1, false) => "1 aviso".to_owned(),
        (1, true) => "1 aviso (importante)".to_owned(),
        (n, false) => format!("{n} avisos"),
        (n, true) => format!("{n} avisos (alguno importante)"),
    };
    Some(name)
}

/// Lo que manda Entendido.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlertOrder {
    /// `DismissAlert(id)`.
    Dismiss { id: u64 },
}

/// Entendido quita el aviso de SU fila, por id (dos textos iguales no se mezclan).
pub fn dismiss_order(item: &AlertItem) -> AlertOrder {
    AlertOrder::Dismiss { id: item.id }
}

/// El aviso de un `DismissAlert` que falló, con un texto fijo: nunca repite el del error. `Ok`
/// (también `false`, «ya no estaba») no avisa: la lista llega de nuevo por `Alerts`.
pub fn dismiss_error_text(result: &zbus::Result<bool>) -> Option<&'static str> {
    let Err(e) = result else {
        return None;
    };
    // `fdo::Error::from` reconoce también el `MethodError` con el nombre de D-Bus.
    Some(match fdo::Error::from(e.clone()) {
        fdo::Error::AccessDenied(_) => "No se pudo quitar el aviso: abre la ventana desde la isla",
        _ => "No se pudo quitar el aviso",
    })
}
