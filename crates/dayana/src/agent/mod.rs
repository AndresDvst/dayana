//! Tipos del agente: mensajes neutros y formato nativo por proveedor (arquitectura §5.1).

pub mod compact;
pub mod session;
pub mod turn;

use std::sync::Arc;

use dayana_common::config::ProviderKind;
use serde::{Deserialize, Serialize};

pub use dayana_common::db::Channel;
pub use turn::{Conversation, ToolCtx, TurnChannel, TurnError};

/// Solo el crate fabrica ids (los que devuelve la BD); fuera solo se leen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionId(pub(crate) i64);

impl SessionId {
    pub fn get(self) -> i64 {
        self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    User,
    Assistant,
    Tool,
}

impl Role {
    /// Texto que acepta el CHECK de la columna `turns.role`.
    pub fn as_str(self) -> &'static str {
        match self {
            Role::User => "user",
            Role::Assistant => "assistant",
            Role::Tool => "tool",
        }
    }
}

/// Pieza de un turno en formato neutro. En `parts_json`: `{"type": "text", "data": "hola"}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum Part {
    Text(String),
    /// Solo en memoria: serializarla o leerla da error, para no guardar ni recuperar una imagen
    /// vacía. `Session::push` la escribe como `Text("[imagen]")`.
    #[serde(skip)]
    Image {
        mime: String,
        data: Arc<[u8]>,
    },
    ToolCall {
        call_id: String,
        name: String,
        args: serde_json::Value,
    },
    ToolResult {
        call_id: String,
        content: String,
        is_error: bool,
    },
}

/// Tipos de imagen que aceptan los proveedores; el mime va dentro de una URL `data:`.
pub(crate) const IMAGE_MIMES: [&str; 4] = ["image/png", "image/jpeg", "image/webp", "image/gif"];

/// `^[A-Za-z0-9_-]{1,64}$`: el nombre de función que aceptan los proveedores. Solo ASCII.
pub(crate) fn valid_tool_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Formato nativo del proveedor que produjo el turno; se reenvía sin cambios a ese proveedor.
#[derive(Debug, Clone, PartialEq)]
pub struct Native {
    pub provider: ProviderKind,
    pub model: String,
    // Equivalente en valor, no byte a byte: las claves se ordenan; las firmas son cadenas y no cambian.
    pub raw: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Turn {
    pub seq: u32,
    pub role: Role,
    pub parts: Vec<Part>,
    pub native: Option<Native>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Formato fijado en la BD (lo lee la ventana con `json_extract`): no cambiarlo sin migrar.
    #[test]
    fn part_json_golden() -> Result<(), serde_json::Error> {
        assert_eq!(
            serde_json::to_string(&Part::Text("hola".into()))?,
            r#"{"type":"text","data":"hola"}"#
        );
        let call = Part::ToolCall {
            call_id: "c1".into(),
            name: "run".into(),
            args: json!({"cmd": "ls", "n": 3}),
        };
        assert_eq!(
            serde_json::to_string(&call)?,
            r#"{"type":"tool_call","data":{"call_id":"c1","name":"run","args":{"cmd":"ls","n":3}}}"#
        );
        let result = Part::ToolResult {
            call_id: "c1".into(),
            content: "ok".into(),
            is_error: false,
        };
        assert_eq!(
            serde_json::to_string(&result)?,
            r#"{"type":"tool_result","data":{"call_id":"c1","content":"ok","is_error":false}}"#
        );
        Ok(())
    }

    #[test]
    fn image_cannot_be_serialized_nor_deserialized() {
        let img = Part::Image {
            mime: "image/png".into(),
            data: Arc::from(vec![1u8, 2, 3]),
        };
        assert!(serde_json::to_string(&img).is_err());
        assert!(serde_json::from_str::<Part>(r#"{"type":"image","data":{"mime":"x"}}"#).is_err());
    }
}
