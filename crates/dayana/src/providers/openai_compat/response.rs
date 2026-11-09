//! Lectura de la respuesta de `POST /chat/completions`.

use std::collections::HashSet;

use dayana_common::config::ProviderKind;
use serde_json::{Map, Value};

use super::{clean, invalid};
use crate::agent::{Native, Part, valid_tool_name};
use crate::providers::{AssistantTurn, ProviderError, Stop, classify_error};

/// Llamadas por respuesta: más que esto no es un uso normal, es un modelo desbocado.
const MAX_CALLS: usize = 16;

/// Lee `choices[0].message`. Devuelve el turno y `usage.prompt_tokens` si vino. En los
/// `Transient` / `Invalid` sí va el mensaje del proveedor, saneado y recortado; nunca el cuerpo.
pub fn parse_response(
    kind: ProviderKind,
    model: &str,
    body: &str,
) -> Result<(AssistantTurn, Option<u64>), ProviderError> {
    // El error de serde da línea y columna, nunca el contenido del cuerpo.
    let v: Value =
        serde_json::from_str(body).map_err(|e| invalid(format!("la respuesta no es JSON: {e}")))?;
    if !v["error"].is_null() {
        return Err(body_error(kind, &v["error"], body));
    }
    // Indexar un `Value` da Null si falta la clave o la posición; nunca entra en pánico.
    let choice = &v["choices"][0];
    let message = &choice["message"];
    if !message.is_object() {
        return Err(invalid("la respuesta no trae choices[0].message"));
    }
    if message["role"] != "assistant" {
        return Err(invalid("el mensaje de la respuesta no es del asistente"));
    }
    let mut stop = match choice["finish_reason"].as_str() {
        Some("stop") => Stop::EndTurn,
        Some("tool_calls") => Stop::ToolUse,
        Some("length") => Stop::MaxTokens,
        Some("content_filter") => Stop::Refusal,
        Some("error") => {
            return Err(ProviderError::Transient(
                "el proveedor cortó la respuesta con un error".into(),
            ));
        }
        Some(other) => {
            return Err(invalid(format!(
                "razón de fin desconocida: {}",
                clean(other)
            )));
        }
        None => return Err(invalid("la respuesta no trae finish_reason")),
    };
    let mut parts: Vec<Part> = text_field(message, "content")?
        .map(Part::Text)
        .into_iter()
        .collect();
    if let Some(refusal) = text_field(message, "refusal")? {
        parts.push(Part::Text(refusal));
        stop = Stop::Refusal;
    }
    parts.extend(tool_calls(&message["tool_calls"])?);
    if parts.is_empty() && stop == Stop::EndTurn {
        return Err(invalid("respuesta vacía"));
    }
    // El message se guarda entero, sin filtrar campos: quitar alguno podría romper las firmas.
    let native = Native {
        provider: kind,
        model: model.into(),
        raw: message.clone(),
    };
    let turn = AssistantTurn::new(parts, native, stop)?;
    Ok((turn, v["usage"]["prompt_tokens"].as_u64()))
}

/// Objeto `error` en una respuesta 2xx (OpenRouter manda así el fallo del proveedor de debajo):
/// manda aunque haya `choices`. Un `error.code` 4xx o 5xx, número o cadena, se clasifica como
/// ese estado; sin él no se sabe qué falló y se trata como transitorio.
fn body_error(kind: ProviderKind, err: &Value, body: &str) -> ProviderError {
    let code = match &err["code"] {
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.trim().to_owned(),
        _ => String::new(),
    };
    let status = match (code.as_str(), code.parse::<u16>()) {
        (_, Ok(status)) => status,
        ("", _) => 0,
        // Códigos de OpenAI en texto: dos tienen su estado propio; el resto va como un 400, y
        // `classify_error` sigue viendo el saldo (`insufficient_quota`), la cuota o el contexto.
        ("invalid_api_key", _) => 401,
        ("rate_limit_exceeded", _) => 429,
        _ => 400,
    };
    match status {
        400..=599 => classify_error(kind, status, None, body),
        _ => ProviderError::Transient(match err["message"].as_str() {
            Some(m) if !m.trim().is_empty() => clean(m),
            _ => "error del proveedor en una respuesta 200".into(),
        }),
    }
}

/// Campo de texto opcional del `message`: cadena o null; la cadena vacía cuenta como ausente.
fn text_field(message: &Value, key: &str) -> Result<Option<String>, ProviderError> {
    match &message[key] {
        Value::String(t) if !t.is_empty() => Ok(Some(t.clone())),
        Value::String(_) | Value::Null => Ok(None),
        _ => Err(invalid(format!("{key} no es texto"))),
    }
}

fn tool_calls(value: &Value) -> Result<Vec<Part>, ProviderError> {
    let calls = match value {
        Value::Null => return Ok(Vec::new()),
        Value::Array(calls) => calls,
        _ => return Err(invalid("tool_calls no es una lista")),
    };
    let parts = calls.iter().map(tool_call).collect::<Result<Vec<_>, _>>()?;
    check_calls(&parts)?;
    Ok(parts)
}

/// Las llamadas de una respuesta: como mucho [`MAX_CALLS`] y sin ids repetidos (con ids
/// repetidos, un resultado podría acabar en la llamada que no es).
pub(crate) fn check_calls(parts: &[Part]) -> Result<(), ProviderError> {
    let mut seen = HashSet::new();
    for part in parts {
        if let Part::ToolCall { call_id, .. } = part
            && !seen.insert(call_id)
        {
            return Err(invalid("dos llamadas con el mismo id en una respuesta"));
        }
    }
    if seen.len() > MAX_CALLS {
        return Err(invalid(format!(
            "más de {MAX_CALLS} llamadas a herramientas en una respuesta"
        )));
    }
    Ok(())
}

/// Una llamada mal formada da `Invalid`: nunca se ejecuta una llamada a medias.
fn tool_call(call: &Value) -> Result<Part, ProviderError> {
    let function = &call["function"];
    let (Some(id), Some(name), Some(args)) = (
        call["id"].as_str().filter(|id| !id.is_empty()),
        function["name"].as_str(),
        function["arguments"].as_str(),
    ) else {
        return Err(invalid("llamada a herramienta sin id, nombre o argumentos"));
    };
    if !valid_tool_name(name) {
        return Err(invalid(format!(
            "nombre de herramienta no válido: {}",
            clean(name)
        )));
    }
    // Algunos endpoints mandan "" en las herramientas sin parámetros.
    let args = if args.trim().is_empty() {
        Value::Object(Map::new())
    } else {
        serde_json::from_str(args)
            .map_err(|e| invalid(format!("los argumentos de la llamada no son JSON: {e}")))?
    };
    if !args.is_object() {
        return Err(invalid(
            "los argumentos de la llamada no son un objeto JSON",
        ));
    }
    Ok(Part::ToolCall {
        call_id: id.into(),
        name: name.into(),
        args,
    })
}
