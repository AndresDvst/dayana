//! Validación de la herramienta `gmail` (MC-02, RF-07.16, ADR-50): destinatarios, asunto y cuerpo.
//! Lo que se aprueba y lo que se envía sale de esta `GmailAction`, nunca del texto crudo del modelo.

use std::fmt;

use dayana_common::{is_control_or_bidi, is_unsafe_char};
use serde_json::Value;

use super::{Args, ToolError};
use crate::policy::approval::{MAX_ACTION_BYTES, approval_len};

/// Acción de `gmail` ya analizada. Sin `bcc` ni adjuntos.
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
    /// Responder a un correo (MC-06): `id` del original y cuerpo; el destinatario lo pone la preparación.
    Reply(Reply),
    /// Crear un borrador (MC-06): nunca se envía, así que no pide aprobación.
    Draft(Mail),
}

/// Una respuesta (MC-06). Sin `to`, `cc` ni asunto del modelo: salen del original que lee la
/// preparación y se guardan en su plan.
#[derive(Clone, PartialEq, Eq)]
pub struct Reply {
    id: String,
    body: String,
    plan: Option<ReplyPlan>,
}

/// Sin el cuerpo: no sale por el registro (RF-08.3).
impl fmt::Debug for Reply {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Reply")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl Reply {
    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn body(&self) -> &str {
        &self.body
    }

    pub fn plan(&self) -> Option<&ReplyPlan> {
        self.plan.as_ref()
    }

    /// SOLO PRUEBAS de unidad: una respuesta sin preparar.
    #[cfg(test)]
    pub(crate) fn for_test(id: &str, body: &str) -> Reply {
        Reply {
            id: id.to_owned(),
            body: body.to_owned(),
            plan: None,
        }
    }

    /// La misma respuesta con el plan que leyó la preparación (`Gmail::prepare`).
    pub(crate) fn with_plan(self, plan: ReplyPlan) -> Reply {
        Reply {
            plan: Some(plan),
            ..self
        }
    }
}

/// Lo que la preparación leyó del original (MC-06): a quién va, el asunto y el hilo. Campos privados:
/// solo lo construye la preparación.
#[derive(Clone, PartialEq, Eq)]
pub struct ReplyPlan {
    to: String,
    subject: String,
    thread_id: String,
    in_reply_to: Option<String>,
    references: Vec<String>,
    /// La dirección de `From` cuando `Reply-To` va a otra: la aprobación lo avisa.
    differs_from: Option<String>,
}

impl fmt::Debug for ReplyPlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReplyPlan").finish_non_exhaustive()
    }
}

impl ReplyPlan {
    pub fn to(&self) -> &str {
        &self.to
    }

    pub fn subject(&self) -> &str {
        &self.subject
    }

    pub fn thread_id(&self) -> &str {
        &self.thread_id
    }

    pub fn in_reply_to(&self) -> Option<&str> {
        self.in_reply_to.as_deref()
    }

    pub fn references(&self) -> &[String] {
        &self.references
    }

    pub fn differs_from(&self) -> Option<&str> {
        self.differs_from.as_deref()
    }

    /// Solo `Gmail::prepare`, con todo ya validado: `to` por [`is_address`], `thread_id` por
    /// [`is_message_id`] y las cabeceras del hilo como `msg-id` simples.
    pub(crate) fn new(
        to: String,
        subject: String,
        thread_id: String,
        in_reply_to: Option<String>,
        references: Vec<String>,
        differs_from: Option<String>,
    ) -> ReplyPlan {
        ReplyPlan {
            to,
            subject,
            thread_id,
            in_reply_to,
            references,
            differs_from,
        }
    }

    /// SOLO PRUEBAS de unidad: un plan sin pasar por la preparación.
    #[cfg(test)]
    pub(crate) fn for_test(
        to: &str,
        subject: &str,
        thread_id: &str,
        in_reply_to: Option<&str>,
        references: &[&str],
        differs_from: Option<&str>,
    ) -> ReplyPlan {
        ReplyPlan {
            to: to.to_owned(),
            subject: subject.to_owned(),
            thread_id: thread_id.to_owned(),
            in_reply_to: in_reply_to.map(str::to_owned),
            references: references.iter().map(|s| (*s).to_owned()).collect(),
            differs_from: differs_from.map(str::to_owned),
        }
    }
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
/// Margen de la aprobación de `reply` (MC-06, decisión 4) para el `Para`, el aviso y el asunto, que
/// pone después la preparación. Si aun así no cabe, `describe` da `TooLong` y no se pregunta.
const REPLY_MARGIN: usize = 1024;

pub(super) fn gmail_action(a: &Args, action: &str) -> Result<GmailAction, ToolError> {
    match action {
        "send" => Mail::parse(a).map(GmailAction::Send),
        "list" => Ok(GmailAction::List {
            query: super::drive::query(a)?,
        }),
        "read" => Ok(GmailAction::Read { id: message_id(a)? }),
        "reply" => {
            let id = message_id(a)?;
            // El cuerpo como el de un correo; el resto del texto lo pone la preparación.
            let probe = Mail {
                to: Vec::new(),
                cc: Vec::new(),
                subject: String::new(),
                body: body(a)?,
            };
            let shown = approval_len(&probe) + REPLY_MARGIN;
            if shown > MAX_ACTION_BYTES {
                return Err(ToolError(format!(
                    "la respuesta no cabe en la ventana de aprobación ({shown} bytes de \
                     {MAX_ACTION_BYTES}, con {REPLY_MARGIN} para el destinatario y el asunto): \
                     `body` ocupa {} bytes; acórtalo para {}",
                    probe.body.len(),
                    a.ctx
                )));
            }
            Ok(GmailAction::Reply(Reply {
                id,
                body: probe.body,
                plan: None,
            }))
        }
        "draft" => Mail::parse(a).map(GmailAction::Draft),
        _ => Err(a.unknown()),
    }
}

/// El `id` de un correo de Gmail, validado.
fn message_id(a: &Args) -> Result<String, ToolError> {
    let id = a.text("id")?;
    if is_message_id(&id) {
        Ok(id)
    } else {
        Err(a.wrong(
            "id",
            "un id de Gmail (letras, números, `-` y `_`, hasta 128)",
        ))
    }
}

/// El `body` de un correo o una respuesta: 4 KiB como mucho y sin control ni bidi salvo `\n`.
fn body(a: &Args) -> Result<String, ToolError> {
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
    Ok(body)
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
        let body = body(a)?;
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
pub(crate) fn is_address(s: &str) -> bool {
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
