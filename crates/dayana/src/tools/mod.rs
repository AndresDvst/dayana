//! Herramientas que el agente ofrece al modelo.

use serde::{Deserialize, Serialize};

/// Descripción de una herramienta tal como se congela en la sesión.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    /// Esquema JSON de los parámetros.
    pub parameters: serde_json::Value,
}
