//! Validación de la herramienta `gmail` (MC-02, RF-07.16, ADR-50): destinatarios, asunto y cuerpo.
//! Lo que se aprueba y lo que se envía sale de esta `GmailAction`, nunca del texto crudo del modelo.

use std::fmt;

use dayana_common::{is_control_or_bidi, is_unsafe_char};
use serde_json::Value;

use super::{Args, ToolError};
use crate::policy::approval::{MAX_ACTION_BYTES, approval_len};

/// Acción de `gmail` ya analizada. Sin `bcc`, adjuntos ni borradores (se descartan en C1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GmailAction {
    Send(Mail),
    /// Listar (MC-05): `query` de Gmail ya validada, o la bandeja de entrada si falta.
    List {
        query: Option<String>,
    },
    /// Leer un correo (MC-05): `id` ya validado.
    Read {
        id: String,
    },
}

/// Un correo ya validado (ADR-50). Los campos son privados: solo sale de [`Mail::parse`], así que
/// lo que se enseña al aprobar y lo que se envía cumplen siempre la validación.
#[derive(Clone, PartialEq, Eq)]
pub struct Mail {
    to: Vec<String>,
    cc: Vec<String>,
    subject: String,
    body: String,
}

/// Sin el cuerpo: es privado y no sale por el registro ni por un `?action` (RF-08.3).
impl fmt::Debug for Mail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Mail")
            .field("to", &self.to)
            .field("cc", &self.cc)
            .field("subject", &self.subject)
            .finish_non_exhaustive()
    }
}

/// Destinatarios entre `to` y `cc` (ADR-50).
const MAX_RECIPIENTS: usize = 10;
/// Tope de una dirección (RFC 5321).
const MAX_ADDRESS_BYTES: usize = 254;
/// Tope del asunto, en caracteres.
const MAX_SUBJECT_CHARS: usize = 200;
/// Tope del cuerpo, en bytes: con las cabeceras, el texto de aprobación cabe en 8 KiB.
const MAX_BODY_BYTES: usize = 4 * 1024;

pub(super) fn gmail_action(a: &Args, action: &str) -> Result<GmailAction, ToolError> {
    match action {
        "send" => Mail::parse(a).map(GmailAction::Send),
        "list" => Ok(GmailAction::List {
            query: super::drive::query(a)?,
        }),
        "read" => {
            let id = a.text("id")?;
            if !is_message_id(&id) {
                return Err(a.wrong(
                    "id",
                    "un id de Gmail (letras, números, `-` y `_`, hasta 128)",
                ));
            }
            Ok(GmailAction::Read { id })
        }
        _ => Err(a.unknown()),
    }
}

/// Un id de mensaje de Gmail: `[A-Za-z0-9_-]{1,128}`. Viene del modelo o de Google, va en la ruta de
/// la API y se enseña al usuario y al modelo.
pub(crate) fn is_message_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

impl Mail {
    /// `to`, `cc` (opcional), `subject` y `body` del modelo, validados.
    pub(super) fn parse(a: &Args) -> Result<Mail, ToolError> {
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
        if subject.chars().count() > MAX_SUBJECT_CHARS {
            return Err(a.wrong("subject", "un texto de 200 caracteres o menos"));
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
        let mail = Mail {
            to,
            cc,
            subject,
            body,
        };
        // Lo que no se puede enseñar entero no se pide: mejor que el modelo lo acorte que un `TooLong`.
        let shown = approval_len(&mail);
        if shown > MAX_ACTION_BYTES {
            let recipients: usize = mail.to.iter().chain(&mail.cc).map(|s| s.len() + 2).sum();
            return Err(ToolError(format!(
                "el correo no cabe en la ventana de aprobación ({shown} bytes de {MAX_ACTION_BYTES}): \
                 `body` ocupa {} bytes y los destinatarios {recipients}; acórtalo para {}",
                mail.body.len(),
                a.ctx
            )));
        }
        Ok(mail)
    }

    pub fn to(&self) -> &[String] {
        &self.to
    }

    pub fn cc(&self) -> &[String] {
        &self.cc
    }

    pub fn subject(&self) -> &str {
        &self.subject
    }

    pub fn body(&self) -> &str {
        &self.body
    }

    /// Todos los destinatarios, `to` y luego `cc`.
    pub fn recipients(&self) -> impl Iterator<Item = &str> {
        self.to.iter().chain(&self.cc).map(String::as_str)
    }

    /// SOLO PRUEBAS de unidad: un correo sin validar, para probar lo que `parse` nunca dejaría pasar.
    #[cfg(test)]
    pub(crate) fn for_test(to: &[&str], cc: &[&str], subject: &str, body: &str) -> Mail {
        let own = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect();
        Mail {
            to: own(to),
            cc: own(cc),
            subject: subject.to_owned(),
            body: body.to_owned(),
        }
    }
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
pub(super) fn is_address(s: &str) -> bool {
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
