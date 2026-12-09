//! Bandeja y avisos de Windows (W-08b, #39, ADR-64): la lógica pura, sin Win32, para probarla en Linux.
//! La bandeja (`tray-icon`) y el *toast* los cablea `main_windows.rs`; aquí solo se decide qué menú se
//! pinta, qué XML se manda y qué avisos tocan. RF-05: la bandeja no hace nada crítico.

use dayana_common::ui_text::TRAY_OPEN_ISLAND;

use crate::alerts::{Alert, SCREEN_TAKEN};

/// Lo único que la bandeja puede pedir. Sin Meet, sin aprobar y sin nada crítico (RF-05, M10).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    OpenWindow,
    /// Relanza la isla si se agotaron los reintentos (ADR-64).
    OpenIsland,
    ToggleMute,
}

/// El AppUserModelID de los *toasts*. El instalador (W-13b-1) registra
/// `HKCU\Software\Classes\AppUserModelId\<AUMID>`; sin esa clave, Windows no muestra el aviso.
pub const AUMID: &str = "io.github.andresdvst.Dayana";

const OPEN_ID: &str = "open_window";
const OPEN_ISLAND_ID: &str = "open_island";
const MUTE_ID: &str = "toggle_mute";
/// Lo que se dice con la sesión bloqueada: nada del aviso.
const LOCKED_TEXT: &str = "Dayana tiene un aviso";

/// El menú de la bandeja, en orden. El último texto depende de si Dayana está silenciada (voz y avisos).
#[must_use]
pub fn menu(muted: bool) -> [(TrayAction, &'static str); 3] {
    [
        (TrayAction::OpenWindow, "Abrir ventana"),
        (TrayAction::OpenIsland, TRAY_OPEN_ISLAND),
        (
            TrayAction::ToggleMute,
            if muted {
                "Activar escucha"
            } else {
                "Silenciar"
            },
        ),
    ]
}

/// El id de `tray-icon` (`MenuId`) de cada acción.
#[must_use]
pub fn action_id(action: TrayAction) -> &'static str {
    match action {
        TrayAction::OpenWindow => OPEN_ID,
        TrayAction::OpenIsland => OPEN_ISLAND_ID,
        TrayAction::ToggleMute => MUTE_ID,
    }
}

/// La acción de un id del menú; `None` si no es de ninguna (un id desconocido nunca hace nada).
#[must_use]
pub fn action_from_id(id: &str) -> Option<TrayAction> {
    match id {
        OPEN_ID => Some(TrayAction::OpenWindow),
        OPEN_ISLAND_ID => Some(TrayAction::OpenIsland),
        MUTE_ID => Some(TrayAction::ToggleMute),
        _ => None,
    }
}

/// ¿Es un carácter válido en XML 1.0? Rust ya excluye los sustitutos (U+D800..U+DFFF); quedan los
/// controles salvo tabulador, salto de línea y retorno, y los no-caracteres U+FFFE y U+FFFF.
fn is_xml_char(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\r') || (c >= ' ' && !matches!(c, '\u{FFFE}' | '\u{FFFF}'))
}

/// El XML del *toast*: plantilla `ToastGeneric`, título fijo «Dayana» y `text` escapado. Sin
/// `<actions>`, `activationType` ni `launch`: tocar el aviso no ejecuta nada.
#[must_use]
pub fn toast_xml(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&apos;"),
            // XML 1.0 no admite estos caracteres y `LoadXml` fallaría.
            c if !is_xml_char(c) => {}
            c => escaped.push(c),
        }
    }
    format!(
        "<toast><visual><binding template=\"ToastGeneric\"><text>Dayana</text><text>{escaped}</text></binding></visual></toast>"
    )
}

/// El texto del *toast*: con la sesión bloqueada, solo «Dayana tiene un aviso», sin nada del aviso.
/// `locked` es `None` si no se pudo saber: cuenta como bloqueada (falla cerrado, ADR-64).
#[must_use]
pub fn toast_text(locked: Option<bool>, alert_text: &str) -> String {
    if locked == Some(false) {
        alert_text
    } else {
        LOCKED_TEXT
    }
    .to_owned()
}

/// Qué avisos toca mostrar y el último id ya tratado. Muestra una vez cada aviso con `id > last_shown`
/// (por orden de id). Con `muted` solo muestra el de la captura de pantalla, pero el id avanza igual:
/// al quitar el silencio no salen de golpe los viejos.
#[must_use]
pub fn pending_toasts(alerts: &[Alert], last_shown: u64, muted: bool) -> (Vec<&Alert>, u64) {
    let mut fresh: Vec<&Alert> = alerts.iter().filter(|a| a.id > last_shown).collect();
    fresh.sort_by_key(|a| a.id);
    let last = fresh.last().map_or(last_shown, |a| a.id);
    if muted {
        // D-13: el aviso de la captura no se silencia; en Windows el *toast* es donde se ve.
        fresh.retain(|a| a.text == SCREEN_TAKEN);
    }
    (fresh, last)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::alerts::Level;

    const OPEN: &str = "Abrir ventana";

    #[test]
    fn menu_has_exactly_open_window_open_island_and_mute() {
        for muted in [false, true] {
            let actions: Vec<_> = menu(muted).iter().map(|(a, _)| *a).collect();
            assert_eq!(
                actions,
                [
                    TrayAction::OpenWindow,
                    TrayAction::OpenIsland,
                    TrayAction::ToggleMute
                ]
            );
        }
    }

    #[test]
    fn menu_texts_follow_the_mute_state() {
        assert_eq!(menu(false)[0].1, OPEN);
        assert_eq!(menu(true)[0].1, OPEN);
        assert_eq!(menu(false)[1].1, "Abrir isla");
        assert_eq!(menu(true)[1].1, "Abrir isla");
        assert_eq!(menu(false)[2].1, "Silenciar");
        assert_eq!(menu(true)[2].1, "Activar escucha");
    }

    /// RF-05: si alguien añade una acción (Meet, aprobar…), este `match` deja de compilar y obliga a
    /// revisar el menú. Los textos tampoco pueden prometer nada crítico.
    #[test]
    fn menu_offers_nothing_critical() {
        let harmless = |a: TrayAction| match a {
            TrayAction::OpenWindow | TrayAction::OpenIsland | TrayAction::ToggleMute => true,
        };
        for muted in [false, true] {
            for (action, label) in menu(muted) {
                assert!(harmless(action));
                assert!(!label.is_empty());
                let label = label.to_lowercase();
                for word in ["aprob", "meet", "sudo", "borrar", "apagar"] {
                    assert!(!label.contains(word), "{label}");
                }
            }
        }
    }

    #[test]
    fn menu_ids_round_trip_and_differ() {
        let ids = [TrayAction::OpenWindow, TrayAction::ToggleMute].map(action_id);
        assert_ne!(ids[0], ids[1]);
        assert_eq!(action_from_id(ids[0]), Some(TrayAction::OpenWindow));
        assert_eq!(action_from_id(ids[1]), Some(TrayAction::ToggleMute));
    }

    /// W-10a: «Abrir isla» tiene su id, distinto de los otros y que vuelve a su acción, y su texto sale
    /// de `ui_text`. No es crítico (RF-05): solo relanza la isla.
    #[test]
    fn open_island_has_its_own_id_and_its_text_from_ui_text() {
        let id = action_id(TrayAction::OpenIsland);
        assert_ne!(id, action_id(TrayAction::OpenWindow));
        assert_ne!(id, action_id(TrayAction::ToggleMute));
        assert_eq!(action_from_id(id), Some(TrayAction::OpenIsland));
        assert_eq!(action_from_id("open_island"), Some(TrayAction::OpenIsland));
        assert_eq!(dayana_common::ui_text::TRAY_OPEN_ISLAND, "Abrir isla");
    }

    #[test]
    fn unknown_menu_id_is_none() {
        for id in ["", "quit", "OpenWindow ", "1000"] {
            assert_eq!(action_from_id(id), None, "{id:?}");
        }
    }

    // ---- toast_xml ----

    #[test]
    fn toast_xml_is_a_generic_toast_with_fixed_title_and_text() {
        let xml = toast_xml("Batería baja: 10 %");
        assert!(xml.starts_with("<toast"), "{xml}");
        assert!(xml.ends_with("</toast>"), "{xml}");
        assert!(xml.contains("template=\"ToastGeneric\""), "{xml}");
        assert!(xml.contains("<text>Dayana</text>"), "{xml}");
        assert!(xml.contains("<text>Batería baja: 10 %</text>"), "{xml}");
    }

    #[test]
    fn toast_xml_never_activates_anything() {
        let xml = toast_xml("hola");
        assert!(xml.starts_with("<toast"), "{xml}");
        for banned in ["<actions", "activationType", "launch", "<action "] {
            assert!(!xml.contains(banned), "{banned}: {xml}");
        }
    }

    /// D-13: el aviso de la captura de pantalla sale aunque Dayana esté silenciada.
    #[test]
    fn the_screen_capture_notice_shows_even_when_muted() {
        let rows = [alert(1, "otra cosa"), alert(2, SCREEN_TAKEN)];
        let (shown, last) = pending_toasts(&rows, 0, true);
        let texts: Vec<&str> = shown.iter().map(|a| a.text.as_str()).collect();
        assert_eq!((texts, last), (vec![SCREEN_TAKEN], 2));
    }

    /// Con el silencio puesto, solo el texto exacto de la captura sale; el resto (también uno que se le
    /// parece) se calla, y el id avanza hasta el último aunque no se muestre.
    #[test]
    fn muted_silences_everything_but_the_exact_screen_notice() {
        let near = format!("{SCREEN_TAKEN}.");
        let rows = [
            alert(1, "Batería baja: 10 %"),
            alert(2, &near),
            alert(3, SCREEN_TAKEN),
            alert(4, "Recordatorio: algo"),
        ];
        let (shown, last) = pending_toasts(&rows, 0, true);
        let ids: Vec<u64> = shown.iter().map(|a| a.id).collect();
        assert_eq!((ids, last), (vec![3], 4));
        let (all, _) = pending_toasts(&rows, 0, false);
        assert_eq!(all.len(), 4, "sin silencio salen todos");
    }

    /// Un texto hostil no añade etiquetas, atributos ni comillas sin escapar: el XML tiene las mismas
    /// marcas que con un texto inocuo, y `&` solo aparece como inicio de una entidad.
    #[test]
    fn toast_xml_escapes_hostile_text() {
        let baseline = toast_xml("x");
        let hostile =
            "a<b>c&d\"e'f</text><actions><action content=\"x\" arguments=\"y\"/></actions><text>";
        let xml = toast_xml(hostile);
        for mark in ['<', '>', '"', '\''] {
            assert_eq!(
                xml.matches(mark).count(),
                baseline.matches(mark).count(),
                "{mark}: {xml}"
            );
        }
        assert!(!xml.contains("<actions"), "{xml}");
        assert!(!xml.contains("<action "), "{xml}");
        assert!(toast_xml("&").contains("&amp;"));
        for (i, _) in xml.match_indices('&') {
            let rest = &xml[i..];
            assert!(
                ["&lt;", "&gt;", "&amp;", "&quot;", "&apos;", "&#"]
                    .iter()
                    .any(|e| rest.starts_with(e)),
                "{rest}"
            );
        }
    }

    #[test]
    fn toast_xml_with_empty_text_is_still_well_formed() {
        let xml = toast_xml("");
        assert!(
            xml.starts_with("<toast") && xml.ends_with("</toast>"),
            "{xml}"
        );
        assert!(xml.contains("<text>Dayana</text>"), "{xml}");
        assert!(xml.contains("<text></text></binding>"), "{xml}");
        assert_eq!(
            xml.matches("<text>").count(),
            xml.matches("</text>").count()
        );
    }

    /// Unicode y emojis salen tal cual; lo que XML 1.0 no admite (controles, U+FFFE y U+FFFF, con los que
    /// `LoadXml` falla) no sale, y el resto del texto se conserva.
    #[test]
    fn toast_xml_keeps_unicode_and_drops_xml_invalid_chars() {
        assert!(toast_xml("añá 🎉 日本").contains("añá 🎉 日本"));
        let xml = toast_xml("a\u{0}b\u{1b}c\u{8}d\u{FFFE}e\u{FFFF}f\u{FFFD}g\t\n\r");
        assert!(
            xml.contains("<text>abcdef\u{FFFD}g\t\n\r</text>"),
            "{xml:?}"
        );
        assert!(xml.chars().all(is_xml_char), "{xml:?}");
    }

    // ---- toast_text ----

    #[test]
    fn locked_session_hides_the_alert_text() {
        let secret = "Recordatorio: llamar al banco, clave 1234";
        let shown = toast_text(Some(true), secret);
        assert_eq!(shown, "Dayana tiene un aviso");
        assert!(!shown.contains("banco"));
    }

    /// Si `current_session_lock` falla, no se sabe si está bloqueada: cuenta como bloqueada.
    #[test]
    fn unknown_lock_state_hides_the_alert_text() {
        let secret = "Recordatorio: llamar al banco, clave 1234";
        let shown = toast_text(None, secret);
        assert_eq!(shown, "Dayana tiene un aviso");
        assert!(!shown.contains("banco"));
    }

    #[test]
    fn unlocked_session_shows_the_alert_text() {
        assert_eq!(
            toast_text(Some(false), "Batería baja: 10 %"),
            "Batería baja: 10 %"
        );
    }

    // ---- pending_toasts ----

    fn alert(id: u64, text: &str) -> Alert {
        Alert {
            id,
            level: if id.is_multiple_of(2) {
                Level::Warn
            } else {
                Level::Info
            },
            text: text.to_owned(),
        }
    }

    fn ids(shown: &[&Alert]) -> Vec<u64> {
        shown.iter().map(|a| a.id).collect()
    }

    #[test]
    fn new_alerts_show_once_in_id_order_and_advance_the_cursor() {
        let alerts = [alert(3, "c"), alert(4, "d"), alert(5, "e")];
        let (shown, last) = pending_toasts(&alerts, 3, false);
        assert_eq!(ids(&shown), [4, 5]);
        assert_eq!(last, 5);
        // La segunda vuelta con el id nuevo no repite nada.
        let (again, last) = pending_toasts(&alerts, last, false);
        assert!(again.is_empty());
        assert_eq!(last, 5);
    }

    #[test]
    fn first_pass_from_zero_shows_everything() {
        let alerts = [alert(1, "a"), alert(2, "b")];
        let (shown, last) = pending_toasts(&alerts, 0, false);
        assert_eq!(ids(&shown), [1, 2]);
        assert_eq!(last, 2);
    }

    #[test]
    fn muted_shows_nothing_but_the_cursor_advances() {
        let alerts = [alert(8, "a"), alert(9, "b")];
        let (shown, last) = pending_toasts(&alerts, 7, true);
        assert!(shown.is_empty());
        assert_eq!(last, 9);
        // Al quitar el silencio no salen los avisos viejos; sí el siguiente.
        let more = [alert(8, "a"), alert(9, "b"), alert(10, "c")];
        let (shown, last) = pending_toasts(&more, last, false);
        assert_eq!(ids(&shown), [10]);
        assert_eq!(last, 10);
    }

    /// Desordenados y con un id repetido: salen por orden de id y el cursor es el mayor.
    #[test]
    fn unordered_and_repeated_ids_show_in_order_and_the_cursor_is_the_highest() {
        let alerts = [alert(7, "g"), alert(5, "e"), alert(7, "g2"), alert(6, "f")];
        let (shown, last) = pending_toasts(&alerts, 4, false);
        assert_eq!(ids(&shown), [5, 6, 7, 7]);
        assert_eq!(last, 7);
    }

    #[test]
    fn no_alerts_keeps_the_cursor() {
        let (shown, last) = pending_toasts(&[], 7, false);
        assert!(shown.is_empty());
        assert_eq!(last, 7);
    }

    /// Quitar un aviso (`dismiss`) no baja el cursor ni vuelve a mostrar los que quedan.
    #[test]
    fn cursor_never_goes_back_when_alerts_are_dismissed() {
        let alerts = [alert(2, "b")];
        let (shown, last) = pending_toasts(&alerts, 9, false);
        assert!(shown.is_empty());
        assert_eq!(last, 9);
    }

    /// «Abrir isla» distingue una cola llena (se descarta la pulsación, `warn`) de un supervisor muerto
    /// (`error`, con otro texto): el menú no puede quedar mudo sin que se note. La bandeja solo se
    /// compila en Windows, así que se lee su código de producción.
    #[test]
    fn open_island_tells_a_full_queue_from_a_dead_supervisor() {
        let source = include_str!("main_windows_tray.rs");
        let production = source
            .split(concat!("#[cfg", "(test)]"))
            .next()
            .unwrap_or(source);
        let full = production
            .find(concat!("TrySendError::", "Full("))
            .unwrap_or_else(|| panic!("falta la rama Full"));
        let closed = production
            .find(concat!("TrySendError::", "Closed("))
            .unwrap_or_else(|| panic!("falta la rama Closed"));
        assert!(full < closed, "la rama Full va antes que la Closed");
        let (full_arm, closed_arm) = (&production[full..closed], &production[closed..]);
        assert!(
            full_arm.contains(concat!("tracing::", "warn!")),
            "Full: warn"
        );
        assert!(
            closed_arm.contains(concat!("tracing::", "error!")),
            "Closed: error"
        );
    }
}
