//! Parte común de las sesiones de Claude Code: funciones puras, sin tocar el disco (RF-07.8).
//!
//! Las usan la herramienta de Linux y la de Windows; el acceso al disco vive en cada plataforma.

use crate::tools::validate::is_session_id;
use serde_json::Value;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Nombre con que Claude Code guarda las sesiones de una carpeta: todo lo que no es ASCII
/// alfanumérico pasa a `-` (D3).
// shortcut: hipótesis de R-13 sin confirmar más allá de `/` y el espacio: un `-` por unidad UTF-16 (la expresión regular de JavaScript sin la bandera `u`), y Claude Code podría acortar las rutas muy largas; la regla además pierde información (`a.b` y `a-b` dan lo mismo). Comprobarlo con carpetas reales en la G3 y corregir la regla si no coincide.
pub fn encode_folder(folder: &Path) -> String {
    let mut out = String::new();
    for c in folder.to_string_lossy().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else {
            out.extend(std::iter::repeat_n('-', c.len_utf16()));
        }
    }
    out
}

/// El texto sin sanear del primer mensaje del usuario en el comienzo de un `.jsonl` (D7). `None` si
/// no hay ninguno. La última línea se ignora si quedó cortada; las mal formadas, también.
pub fn first_user_message(head: &[u8]) -> Option<String> {
    head.split(|b| *b == b'\n').find_map(|line| {
        // Lo que no es UTF-8 o JSON (una línea rota, o la última, cortada) se ignora por diseño (D7).
        let line = std::str::from_utf8(line).ok()?;
        let value = serde_json::from_str::<Value>(line).ok()?;
        user_text(&value)
    })
}

/// El texto de una línea que es un mensaje escrito por el usuario: ni `isMeta`, ni un resultado de
/// herramienta, ni un envoltorio de órdenes o avisos (empiezan por `<`).
fn user_text(line: &Value) -> Option<String> {
    if line["type"] != "user" || line["message"]["role"] != "user" || line["isMeta"] == true {
        return None;
    }
    let text = match &line["message"]["content"] {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => {
            // Un `tool_result` lo pone Claude Code, aunque vaya junto a un texto.
            if blocks.iter().any(|b| b["type"] == "tool_result") {
                return None;
            }
            let texts: Vec<&str> = blocks
                .iter()
                .filter(|b| b["type"] == "text")
                .filter_map(|b| b["text"].as_str())
                .collect();
            texts.join(" ")
        }
        _ => return None,
    };
    let start = text.trim_start();
    (!start.is_empty() && !start.starts_with('<')).then_some(text)
}

/// «hace un momento», «hace 5 min», «hace 3 h», «hace 2 días» (D7).
pub fn age(elapsed: Duration) -> String {
    let secs = elapsed.as_secs();
    match secs {
        0..60 => "hace un momento".to_owned(),
        60..3_600 => format!("hace {} min", secs / 60),
        3_600..86_400 => format!("hace {} h", secs / 3_600),
        _ => match secs / 86_400 {
            1 => "hace 1 día".to_owned(),
            days => format!("hace {days} días"),
        },
    }
}

/// El id de un nombre `<uuid>.jsonl`.
pub fn session_of(name: &[u8]) -> Option<String> {
    // Un nombre que no es UTF-8 no es `<uuid>.jsonl`.
    let name = std::str::from_utf8(name).ok()?;
    name.strip_suffix(".jsonl")
        .filter(|id| is_session_id(id))
        .map(str::to_owned)
}

/// Tiempo desde `mtime` (segundos Unix). Un `mtime` futuro da cero, «hace un momento»; uno anterior a
/// 1970, o un reloj anterior a 1970, se cuentan desde 1970.
pub fn elapsed(now: SystemTime, mtime: i64) -> Duration {
    let now = now.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    Duration::from_secs(u64::try_from(mtime).map_or(now, |m| now.saturating_sub(m)))
}
