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
#[derive(Clone, PartialEq, Serialize, Deserialize)]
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

/// Como el derivado, salvo `Image`, que solo da su longitud: los píxeles de una captura no salen
/// ni por un `{:?}` en el registro (TD M4, como el `Segment` de Meet).
impl std::fmt::Debug for Part {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Part::Text(t) => f.debug_tuple("Text").field(t).finish(),
            Part::Image { mime, data } => f
                .debug_struct("Image")
                .field("mime", mime)
                .field("bytes", &data.len())
                .finish(),
            Part::ToolCall {
                call_id,
                name,
                args,
            } => f
                .debug_struct("ToolCall")
                .field("call_id", call_id)
                .field("name", name)
                .field("args", args)
                .finish(),
            Part::ToolResult {
                call_id,
                content,
                is_error,
            } => f
                .debug_struct("ToolResult")
                .field("call_id", call_id)
                .field("content", content)
                .field("is_error", is_error)
                .finish(),
        }
    }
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

    #[test]
    fn the_debug_of_an_image_gives_only_its_length() {
        let image = Part::Image {
            mime: "image/png".into(),
            data: Arc::from(vec![7_u8; 3]),
        };
        assert_eq!(
            format!("{image:?}"),
            r#"Image { mime: "image/png", bytes: 3 }"#
        );
        assert_eq!(
            format!("{:?}", Part::Text("hola".into())),
            r#"Text("hola")"#
        );
    }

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
