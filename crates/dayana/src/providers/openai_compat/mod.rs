//! Adaptador compatible con OpenAI: partes puras (cuerpo de la petición y lectura de la respuesta)
//! y la capa HTTP fina que las une. La capa HTTP y las ayudas de conversión también las usa el
//! adaptador de Anthropic.

mod http;
mod request;
mod response;
#[cfg(test)]
pub(crate) mod test_server;

use dayana_common::config::ProviderKind;

use super::ProviderError;
use super::errors::summary;

pub(crate) use http::{
    CONNECT_TIMEOUT, OpenAiCompat, TOTAL_TIMEOUT, error_chain, http_client, post,
};
pub use request::build_request;
pub(crate) use request::{
    NOT_FINISHED, check_assistant, check_claimed, foreign_text, take_result, user_content,
};
pub(crate) use response::check_calls;
pub use response::parse_response;

/// URL base del endpoint compatible con OpenAI. `None` para Vertex (depende de proyecto y
/// región, F1-U12) y Anthropic (adaptador propio, con su `anthropic::BASE_URL`).
pub fn base_url(kind: ProviderKind) -> Option<&'static str> {
    match kind {
        ProviderKind::Nvidia => Some("https://integrate.api.nvidia.com/v1"),
        ProviderKind::OpenRouter => Some("https://openrouter.ai/api/v1"),
        ProviderKind::Groq => Some("https://api.groq.com/openai/v1"),
        ProviderKind::OpenAi => Some("https://api.openai.com/v1"),
        ProviderKind::AiStudio => Some("https://generativelanguage.googleapis.com/v1beta/openai"),
        ProviderKind::Vertex | ProviderKind::Anthropic => None,
    }
}

pub(crate) fn invalid(message: impl Into<String>) -> ProviderError {
    ProviderError::Invalid(message.into())
}

/// Texto de la red o del historial saneado y recortado para un mensaje de error.
pub(crate) fn clean(text: &str) -> String {
    // El estado solo se usa cuando no hay texto.
    summary(Some(text), 200)
}
