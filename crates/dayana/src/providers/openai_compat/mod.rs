//! Adaptador compatible con OpenAI: partes puras (cuerpo de la petición y lectura de la respuesta)
//! y la capa HTTP fina que las une (la capa HTTP y las ayudas de conversión son comunes, en
//! `providers::http` y `providers::convert`).

mod http;
mod request;
mod response;

use dayana_common::config::ProviderKind;

pub(crate) use http::OpenAiCompat;
pub use request::build_request;
pub use response::parse_response;

/// URL base fija del endpoint compatible con OpenAI. `None` para Vertex (depende de `project` y
/// `location`: `vertex_base_url`) y Anthropic (adaptador propio, con su `anthropic::BASE_URL`).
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

/// URL base del endpoint compatible con OpenAI de Vertex AI. `project` y `location` ya llegan
/// validados por `Config` (solo minúsculas, cifras y signos permitidos).
pub(crate) fn vertex_base_url(project: &str, location: &str) -> String {
    // `global` no tiene host regional.
    let host = match location {
        "global" => "aiplatform.googleapis.com".to_owned(),
        region => format!("{region}-aiplatform.googleapis.com"),
    };
    format!("https://{host}/v1/projects/{project}/locations/{location}/endpoints/openapi")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vertex_base_url_global_usa_el_host_sin_region() {
        assert_eq!(
            vertex_base_url("mi-proyecto", "global"),
            "https://aiplatform.googleapis.com/v1/projects/mi-proyecto/locations/global/endpoints/openapi"
        );
    }

    #[test]
    fn vertex_base_url_con_region_antepone_la_region_al_host() {
        assert_eq!(
            vertex_base_url("mi-proyecto", "europe-west1"),
            "https://europe-west1-aiplatform.googleapis.com/v1/projects/mi-proyecto/locations/europe-west1/endpoints/openapi"
        );
    }
}
