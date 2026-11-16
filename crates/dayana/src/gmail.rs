//! Gmail (MC-02, RF-07.16, ADR-50 a ADR-52): enviar un correo con el permiso `gmail.send`. El mensaje
//! MIME se arma aquí a partir de la `GmailAction` ya validada, la misma que se enseñó al aprobar.
//! La cuenta, el *token* y los errores son de [`GoogleAuth`] (MB-10a).

use std::fmt;
use std::sync::Arc;

use crate::google::{GoogleAuth, GoogleError};
use crate::tools::GmailAction;

/// Base de la API de Gmail, sin barra final.
pub const API_BASE: &str = "https://gmail.googleapis.com/gmail/v1";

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
        Gmail { auth, api_base }
    }

    /// La cuenta que usa: la misma que Calendar y la que ve `AccountStatus`.
    pub fn auth(&self) -> &Arc<GoogleAuth> {
        &self.auth
    }

    /// Envía el correo y devuelve el id que dio Google, ya validado (`[A-Za-z0-9_-]{1,128}`).
    // RED (MC-02): esqueleto; el GREEN hace el POST con `GoogleAuth::post_json_authed`.
    pub async fn send(&self, _action: &GmailAction) -> Result<String, SendError> {
        Err(SendError::Google(GoogleError::Invalid(
            "MC-02 sin implementar",
        )))
    }
}

/// El mensaje RFC 5322 de `action`, con `CRLF`, el asunto en palabras RFC 2047 de 75 caracteres como
/// mucho y el cuerpo en base64 a 76 columnas; todo en base64 *url-safe* sin relleno, como pide `raw`.
// RED (MC-02): esqueleto.
pub fn raw_message(_action: &GmailAction) -> String {
    String::new()
}

/// ¿Se ofrece la herramienta `gmail` al modelo? Solo con cliente y con el permiso `gmail.send`
/// concedido. Con los permisos desconocidos se pide antes un *token*; si falla, no se ofrece.
// RED (MC-02): esqueleto que siempre la ofrece.
pub async fn gmail_offered(_gmail: Option<&Gmail>) -> bool {
    true
}

#[cfg(test)]
#[path = "gmail_tests.rs"]
pub(crate) mod tests;
