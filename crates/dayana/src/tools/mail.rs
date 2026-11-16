//! Validación de la herramienta `gmail` (MC-02, RF-07.16, ADR-50): destinatarios, asunto y cuerpo.
//! Lo que se aprueba y lo que se envía sale de esta `GmailAction`, nunca del texto crudo del modelo.

use dayana_common::{is_control_or_bidi, is_unsafe_char};
use serde_json::Value;

use super::{Args, ToolError};
use crate::policy::approval::approval_fits;

/// Acción de `gmail` ya analizada. Sin `bcc`, adjuntos ni borradores (se descartan en C1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GmailAction {
    Send {
        to: Vec<String>,
        cc: Vec<String>,
        subject: String,
        body: String,
    },
}

/// Destinatarios entre `to` y `cc` (ADR-50).
const MAX_RECIPIENTS: usize = 10;
/// Tope de una dirección (RFC 5321).
const MAX_ADDRESS_BYTES: usize = 254;
/// Tope del cuerpo, en bytes: con las cabeceras, el texto de aprobación cabe en 8 KiB.
const MAX_BODY_BYTES: usize = 4 * 1024;

pub(super) fn gmail_action(a: &Args, action: &str) -> Result<GmailAction, ToolError> {
    if action != "send" {
        return Err(a.unknown());
    }
    let to = addresses(a, "to")?;
    if to.is_empty() {
        return Err(a.wrong("to", "una lista con al menos una dirección"));
    }
    let cc = match a.lookup("cc") {
        None | Some(Value::Null) => Vec::new(),
        Some(_) => addresses(a, "cc")?,
    };
    if to.len() + cc.len() > MAX_RECIPIENTS {
        return Err(a.wrong("to", "una lista de 10 direcciones o menos, contando `cc`"));
    }
    let subject = a.text("subject")?;
    if subject.chars().any(is_unsafe_char) {
        return Err(a.wrong(
            "subject",
            "un texto de una línea sin caracteres de control ni invisibles",
        ));
    }
    let body = a.text("body")?;
    if body.len() > MAX_BODY_BYTES {
        return Err(a.wrong("body", "un texto de 4096 bytes o menos"));
    }
    if body.chars().any(|c| c != '\n' && is_control_or_bidi(c)) {
        return Err(a.wrong(
            "body",
            "un texto sin caracteres de control ni bidi (salvo saltos de línea)",
        ));
    }
    let mail = GmailAction::Send {
        to,
        cc,
        subject,
        body,
    };
    // Lo que no se puede enseñar entero no se pide: mejor que el modelo lo acorte que un `TooLong`.
    if !approval_fits(&mail) {
        return Err(a.wrong(
            "body",
            "más corto: el correo no cabe en la ventana de aprobación",
        ));
    }
    Ok(mail)
}

/// Una lista de direcciones `usuario@dominio` sueltas, sin nombre visible (ADR-50).
fn addresses(a: &Args, key: &str) -> Result<Vec<String>, ToolError> {
    let wrong = || {
        a.wrong(
            key,
            "una lista de direcciones `usuario@dominio` (ASCII, sin nombre)",
        )
    };
    let list = a.get(key)?.as_array().ok_or_else(wrong)?;
    list.iter()
        .map(|v| {
            v.as_str()
                .filter(|s| is_address(s))
                .map(str::to_owned)
                .ok_or_else(wrong)
        })
        .collect()
}

/// ASCII, un solo `@` y nada que abra otra dirección o cabecera (espacios, comas, `<`, CR/LF…).
fn is_address(s: &str) -> bool {
    let Some((local, domain)) = s.split_once('@') else {
        return false;
    };
    let local_ok = |b: u8| b.is_ascii_alphanumeric() || b"!#$%&'*+-/=?^_`{|}~.".contains(&b);
    let domain_ok = |b: u8| b.is_ascii_alphanumeric() || b == b'-' || b == b'.';
    s.len() <= MAX_ADDRESS_BYTES
        && !local.is_empty()
        && local.bytes().all(local_ok)
        && domain.bytes().all(domain_ok)
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && !domain.contains("..")
}

#[cfg(test)]
#[path = "mail_tests.rs"]
mod tests;
