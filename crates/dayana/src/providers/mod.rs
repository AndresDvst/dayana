//! Interfaz común de los proveedores de IA (arquitectura §6.1).

pub mod anthropic;
pub mod build;
pub(crate) mod convert;
pub mod errors;
pub(crate) mod http;
pub mod openai_compat;
pub mod router;
#[cfg(test)]
pub(crate) mod test_server;

use std::future::Future;
use std::pin::Pin;

use dayana_common::config::ProviderKind;
use tokio_util::sync::CancellationToken;

use crate::agent::session::Session;
use crate::agent::{Native, Part};

pub use build::{BuildError, build};
pub use errors::{ProviderError, classify_error};
pub use http::TURN_BUDGET;
pub use router::{DisableReason, Router, RouterError, Slot, SlotState, SlotStatus};

/// Por qué terminó el turno del modelo.
///
/// Una razón de fin desconocida para el adaptador es `Err(Invalid)`, nunca `EndTurn`;
/// `content_filter` es `Refusal`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    EndTurn,
    ToolUse,
    Refusal,
    MaxTokens,
}

/// Respuesta del modelo: formato neutro y el nativo para reenviarlo sin cambios.
/// Solo se construye con [`AssistantTurn::new`], que la valida.
#[derive(Debug, Clone, PartialEq)]
pub struct AssistantTurn {
    parts: Vec<Part>,
    native: Native,
    stop: Stop,
}

impl AssistantTurn {
    /// Solo admite `Text` y `ToolCall`; `ToolUse` exige al menos un `ToolCall`, y `MaxTokens` o
    /// `Refusal` no pueden traer ninguno. Algunos
    /// endpoints compatibles con OpenAI mandan `tool_calls` con `finish_reason: "stop"`: se
    /// corrige a `ToolUse`. Las partes vacías valen (`Refusal` o `MaxTokens` pueden no traer nada).
    pub fn new(parts: Vec<Part>, native: Native, stop: Stop) -> Result<Self, ProviderError> {
        if parts
            .iter()
            .any(|p| !matches!(p, Part::Text(_) | Part::ToolCall { .. }))
        {
            return Err(ProviderError::Invalid(
                "el modelo devolvió una parte que no es texto ni llamada a herramienta".into(),
            ));
        }
        let has_call = parts.iter().any(|p| matches!(p, Part::ToolCall { .. }));
        let stop = match (stop, has_call) {
            (Stop::ToolUse, false) => {
                return Err(ProviderError::Invalid(
                    "el modelo pidió usar herramientas sin llamar a ninguna".into(),
                ));
            }
            // Con MaxTokens los argumentos pueden venir cortados: no deben ejecutarse (RF-05).
            (Stop::MaxTokens | Stop::Refusal, true) => {
                return Err(ProviderError::Invalid(
                    "llamada a herramienta en un turno cortado o rechazado".into(),
                ));
            }
            (Stop::EndTurn, true) => Stop::ToolUse,
            (stop, _) => stop,
        };
        Ok(Self {
            parts,
            native,
            stop,
        })
    }

    pub fn parts(&self) -> &[Part] {
        &self.parts
    }

    pub fn native(&self) -> &Native {
        &self.native
    }

    pub fn stop(&self) -> Stop {
        self.stop
    }
}

pub trait Provider: Send + Sync {
    fn kind(&self) -> ProviderKind;
    fn model(&self) -> &str;
    fn supports_images(&self) -> bool;
    /// Una petición al modelo; si `cancel` se activa devuelve `ProviderError::Cancelled`.
    fn complete<'a>(
        &'a self,
        session: &'a Session,
        cancel: &'a CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<AssistantTurn, ProviderError>> + Send + 'a>>;
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    fn native() -> Native {
        Native {
            provider: ProviderKind::Groq,
            model: "m".into(),
            raw: serde_json::Value::Null,
        }
    }

    fn call() -> Part {
        Part::ToolCall {
            call_id: "c1".into(),
            name: "get_time".into(),
            args: serde_json::json!({}),
        }
    }

    #[test]
    fn assistant_turn_rechaza_partes_que_no_son_texto_ni_llamada() {
        let image = Part::Image {
            mime: "image/png".into(),
            data: Arc::from(&b"x"[..]),
        };
        let result = Part::ToolResult {
            call_id: "c1".into(),
            content: "ok".into(),
            is_error: false,
        };
        for part in [image, result] {
            let turn = AssistantTurn::new(
                vec![Part::Text("hola".into()), part],
                native(),
                Stop::EndTurn,
            );
            assert!(matches!(turn, Err(ProviderError::Invalid(_))), "{turn:?}");
        }
    }

    #[test]
    fn assistant_turn_tool_use_sin_llamadas_es_invalid() {
        let turn = AssistantTurn::new(vec![Part::Text("hola".into())], native(), Stop::ToolUse);
        assert!(matches!(turn, Err(ProviderError::Invalid(_))), "{turn:?}");
    }

    #[test]
    fn assistant_turn_llamada_con_max_tokens_o_refusal_es_invalid() {
        for stop in [Stop::MaxTokens, Stop::Refusal] {
            let turn = AssistantTurn::new(vec![Part::Text("a".into()), call()], native(), stop);
            assert!(
                matches!(turn, Err(ProviderError::Invalid(_))),
                "{stop:?}: {turn:?}"
            );
        }
    }

    #[test]
    fn assistant_turn_llamada_con_end_turn_pasa_a_tool_use() {
        let turn = match AssistantTurn::new(vec![call()], native(), Stop::EndTurn) {
            Ok(t) => t,
            Err(e) => panic!("se esperaba Ok, salió {e:?}"),
        };
        assert_eq!(turn.stop(), Stop::ToolUse);
        assert_eq!(turn.parts(), &[call()]);
        assert_eq!(turn.native(), &native());
    }

    #[test]
    fn assistant_turn_vacio_con_refusal_o_max_tokens_vale() {
        for stop in [Stop::Refusal, Stop::MaxTokens] {
            match AssistantTurn::new(Vec::new(), native(), stop) {
                Ok(t) => assert_eq!((t.stop(), t.parts().len()), (stop, 0)),
                Err(e) => panic!("{stop:?}: se esperaba Ok, salió {e:?}"),
            }
        }
    }
}
