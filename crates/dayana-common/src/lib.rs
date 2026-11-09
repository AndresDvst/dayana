//! Código compartido por el demonio y la ventana: configuración, secretos, rutas, SQLite y tipos D-Bus.

pub mod config;
pub mod db;
pub mod dbus_api;
pub mod paths;
pub mod proc;
pub mod secrets;

/// Caracteres que un texto de fuera no debe llevar a una terminal ni al registro: los de control
/// (C0, DEL y C1), que mandan secuencias ANSI u OSC, y las marcas bidi y los separadores de
/// línea y de párrafo, que cambian el orden visible del texto o lo parten.
pub fn is_unsafe_char(c: char) -> bool {
    // `is_control` es exactamente U+0000–U+001F y U+007F–U+009F.
    c.is_control()
        || matches!(
            c,
            '\u{202A}'..='\u{202E}'
                | '\u{2066}'..='\u{2069}'
                | '\u{200E}'
                | '\u{200F}'
                | '\u{061C}'
                | '\u{2028}'
                | '\u{2029}'
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn controls_bidi_marks_and_separators_are_unsafe() {
        let unsafe_chars = [
            '\u{0}', '\n', '\t', '\u{1b}', '\u{7f}', '\u{9b}', '\u{202A}', '\u{202B}', '\u{202C}',
            '\u{202D}', '\u{202E}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}', '\u{200E}',
            '\u{200F}', '\u{061C}', '\u{2028}', '\u{2029}',
        ];
        for c in unsafe_chars {
            assert!(is_unsafe_char(c), "{c:?}");
        }
    }

    #[test]
    fn text_and_neighbours_of_the_ranges_are_safe() {
        // Los vecinos de cada rango, el ZWJ de los emojis y texto normal.
        for c in [
            'a', 'ñ', '€', ' ', '\u{202F}', '\u{2065}', '\u{206A}', '\u{2027}', '\u{200D}',
            '\u{061B}', '\u{a0}',
        ] {
            assert!(!is_unsafe_char(c), "{c:?}");
        }
    }
}
