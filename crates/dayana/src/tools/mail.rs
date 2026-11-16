//! Validación de la herramienta `gmail` (MC-02, RF-07.16, ADR-50): destinatarios, asunto y cuerpo.
//! Lo que se aprueba y lo que se envía sale de esta `GmailAction`, nunca del texto crudo del modelo.

use super::{Args, ToolError};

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

// RED (MC-02): esqueleto para que compile. La validación de ADR-50 la escribe el GREEN.
pub(super) fn gmail_action(a: &Args, _action: &str) -> Result<GmailAction, ToolError> {
    Err(a.unknown())
}

#[cfg(test)]
#[path = "mail_tests.rs"]
mod tests;
