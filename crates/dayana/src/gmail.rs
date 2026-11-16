//! Gmail (MC-02, RF-07.16, ADR-50 a ADR-52): enviar un correo con el permiso `gmail.send`. El mensaje
//! MIME se arma aquí a partir de la `GmailAction` ya validada, la misma que se enseñó al aprobar.
//! La cuenta, el *token* y los errores son de [`GoogleAuth`] (MB-10a).

use std::fmt;
use std::sync::{Arc, Mutex as StdMutex, PoisonError};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use reqwest::Url;
use serde::Deserialize;
use tokio::time::Instant;

use dayana_common::db::Outcome;

use crate::exec::ToolOutput;
use crate::google::{GoogleApp, GoogleAuth, GoogleError, MSG_CONNECT, read_capped};
use crate::tools::{GmailAction, Mail};

/// Base de la API de Gmail, sin barra final.
pub const API_BASE: &str = "https://gmail.googleapis.com/gmail/v1";

/// Principio fijo de todo texto que dice que el correo puede haber salido: el registro lo marca
/// con [`MOTIVE_UNKNOWN`].
pub const UNKNOWN_SENT: &str = "no se sabe si se envió el correo";
/// El `motivo` de `actions.detail_json` cuando no se sabe si el correo salió (SF-M1).
pub const MOTIVE_UNKNOWN: &str = "no_se_sabe_si_se_envio";

/// ¿Dice `out` de la herramienta `gmail` que el correo puede haber salido?
pub fn sent_unknown(out: &ToolOutput) -> bool {
    matches!(out.outcome, Outcome::Error | Outcome::Cancelled)
        && out.content.starts_with(UNKNOWN_SENT)
}

/// Por qué no se pudo enviar.
#[derive(Debug, thiserror::Error)]
pub enum SendError {
    /// Google respondió que no (o ni llegó a recibirlo): el correo no salió.
    #[error("{0}")]
    Google(GoogleError),
    /// Un corte o un 5xx con el POST ya enviado: puede haber salido. No se reintenta.
    #[error("no se sabe si se envió el correo ({0}); compruébalo en Gmail antes de reenviarlo")]
    Unknown(GoogleError),
}

/// Cliente de Gmail sobre la cuenta de Google.
pub struct Gmail {
    auth: Arc<GoogleAuth>,
    api_base: String,
    /// Cuándo falló por última vez saber el permiso (`gmail_offered`).
    offer_failed: StdMutex<Option<Instant>>,
}

impl fmt::Debug for Gmail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Gmail")
            .field("api_base", &self.api_base)
            .field("auth", &self.auth)
            .finish_non_exhaustive()
    }
}

impl Gmail {
    /// `api_base` es [`API_BASE`] en producción.
    pub fn new(auth: Arc<GoogleAuth>, api_base: String) -> Gmail {
        Gmail {
            auth,
            api_base,
            offer_failed: StdMutex::new(None),
        }
    }

    fn failed_recently(&self) -> bool {
        let at = *self
            .offer_failed
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        at.is_some_and(|at| at.elapsed() < OFFER_RETRY)
    }

    fn note_failure(&self) {
        *self
            .offer_failed
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(Instant::now());
    }

    /// La cuenta que usa: la misma que Calendar y la que ve `AccountStatus`.
    pub fn auth(&self) -> &Arc<GoogleAuth> {
        &self.auth
    }

    /// Envía el correo y devuelve el id que dio Google, ya validado (`[A-Za-z0-9_-]{1,128}`).
    pub async fn send(&self, action: &GmailAction) -> Result<String, SendError> {
        let GmailAction::Send(mail) = action;
        let url = Url::parse(&format!("{}/users/me/messages/send", self.api_base))
            .map_err(|_| SendError::Google(GoogleError::Invalid("URL de Gmail")))?;
        // El token antes: así un fallo de red de aquí en adelante es del POST, y puede haber salido.
        self.auth.access_token().await.map_err(SendError::Google)?;
        let body = serde_json::json!({ "raw": mail_raw(mail) });
        let mut resp = match self.auth.post_json_authed(&url, &body).await {
            Ok(resp) => resp,
            // Sin conexión no salió nada; un corte después, quizá sí.
            Err(e @ GoogleError::Network(why)) if why != MSG_CONNECT => {
                return Err(SendError::Unknown(e));
            }
            Err(e @ GoogleError::Status { code, .. }) if code >= 500 => {
                return Err(SendError::Unknown(e));
            }
            Err(e) => return Err(SendError::Google(e)),
        };
        // Con el 2xx ya salió: si la respuesta no se entiende, que no se reenvíe a ciegas.
        let unknown = |why| SendError::Unknown(GoogleError::Invalid(why));
        let bytes = read_capped(&mut resp, MAX_REPLY)
            .await
            .map_err(SendError::Unknown)?
            .ok_or_else(|| unknown("respuesta de Gmail demasiado grande"))?;
        let reply: Sent =
            serde_json::from_slice(&bytes).map_err(|_| unknown("respuesta de Gmail sin id"))?;
        if is_message_id(&reply.id) {
            Ok(reply.id)
        } else {
            Err(unknown("id de Gmail con una forma rara"))
        }
    }
}

/// Lo único que se lee de la respuesta de `send`.
#[derive(Deserialize)]
struct Sent {
    id: String,
}

/// Tope de la respuesta de `send`.
const MAX_REPLY: usize = 64 * 1024;
/// Bytes de texto por palabra RFC 2047: 45 dan 60 de base64, y con `=?UTF-8?B?` y `?=`, 72 ≤ 75.
const WORD_BYTES: usize = 45;
/// Columnas del cuerpo en base64 (RFC 2045).
const BODY_COLUMNS: usize = 76;

/// El id viene de fuera y se enseña al usuario y al modelo.
fn is_message_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// El mensaje RFC 5322 de `action`, con `CRLF`, el asunto en palabras RFC 2047 de 75 caracteres como
/// mucho y el cuerpo en base64 a 76 columnas; todo en base64 *url-safe* sin relleno, como pide `raw`.
pub fn raw_message(action: &GmailAction) -> String {
    let GmailAction::Send(mail) = action;
    mail_raw(mail)
}

fn mail_raw(mail: &Mail) -> String {
    let (to, cc, subject, body) = (mail.to(), mail.cc(), mail.subject(), mail.body());
    // Las direcciones ya vienen validadas (`tools::mail`): ASCII sin espacios, comas ni CR/LF. Una
    // por línea, para no pasar de 998 columnas con 10 largas.
    let mut msg = format!("To: {}\r\n", to.join(",\r\n "));
    if !cc.is_empty() {
        msg.push_str(&format!("Cc: {}\r\n", cc.join(",\r\n ")));
    }
    // El asunto siempre codificado: un CR/LF o un `=?…?=` del texto no pueden ser cabecera ni se
    // decodifican como otra cosa.
    msg.push_str(&format!("Subject: {}\r\n", encoded_words(subject)));
    msg.push_str(
        "MIME-Version: 1.0\r\nContent-Type: text/plain; charset=UTF-8\r\n\
         Content-Transfer-Encoding: base64\r\n\r\n",
    );
    let b64 = STANDARD.encode(body.replace('\n', "\r\n"));
    for line in b64.as_bytes().chunks(BODY_COLUMNS) {
        // base64 es ASCII: cada trozo es UTF-8 válido.
        msg.push_str(&String::from_utf8_lossy(line));
        msg.push_str("\r\n");
    }
    URL_SAFE_NO_PAD.encode(msg)
}

/// `text` en palabras `=?UTF-8?B?…?=` de `WORD_BYTES` como mucho, cortadas en frontera de carácter
/// y separadas por `CRLF` + espacio.
fn encoded_words(text: &str) -> String {
    let mut words = Vec::new();
    let mut start = 0;
    for (i, c) in text.char_indices() {
        if i + c.len_utf8() - start > WORD_BYTES {
            words.push(&text[start..i]);
            start = i;
        }
    }
    if start < text.len() {
        words.push(&text[start..]);
    }
    words
        .iter()
        .map(|w| format!("=?UTF-8?B?{}?=", STANDARD.encode(w)))
        .collect::<Vec<_>>()
        .join("\r\n ")
}

/// Lo más que espera la sesión nueva al *token* para decidir si ofrece `gmail` (R-2).
const OFFER_WAIT: Duration = Duration::from_secs(3);
/// Tras un fallo, no se vuelve a pedir el *token* para eso durante este tiempo (SF-M2).
const OFFER_RETRY: Duration = Duration::from_secs(5 * 60);

/// ¿Se ofrece la herramienta `gmail` al modelo? Solo con cliente y con el permiso `gmail.send`
/// concedido. Con los permisos desconocidos se pide antes un *token* (3 s como mucho); si falla,
/// vence o no trae `scope`, no se ofrece y no se vuelve a probar en 5 minutos.
pub async fn gmail_offered(gmail: Option<&Gmail>) -> bool {
    let Some(gmail) = gmail else {
        return false;
    };
    let auth = gmail.auth();
    if auth.granted().is_none() {
        if gmail.failed_recently() {
            return false;
        }
        let why = match tokio::time::timeout(OFFER_WAIT, auth.access_token()).await {
            Ok(Ok(_)) if auth.granted().is_some() => None,
            Ok(Ok(_)) => Some("el token llega sin `scope`".to_owned()),
            Ok(Err(e)) => Some(e.to_string()),
            Err(_) => Some("el token tardó más de 3 s".to_owned()),
        };
        if let Some(why) = why {
            tracing::warn!(fallo = %why, "Gmail: no se sabe si hay permiso; la herramienta no se ofrece en 5 min");
            gmail.note_failure();
            return false;
        }
    }
    auth.granted()
        .is_some_and(|g| g.iter().any(|s| s == GoogleApp::Gmail.scope()))
}

#[cfg(test)]
#[path = "gmail_tests.rs"]
pub(crate) mod tests;
