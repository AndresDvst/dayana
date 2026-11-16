//! Adaptador de Anthropic: API Messages por HTTP directo, sin SDK (F1-U11, CLAUDE.md §9).
//! Comparte con el compatible con OpenAI la capa HTTP y las ayudas de conversión.

use std::collections::HashSet;
use std::future::Future;
use std::pin::Pin;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use dayana_common::config::ProviderKind;
use dayana_common::secrets::ApiKey;
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use super::convert::{
    CONTINUE, NOT_FINISHED, check_assistant, check_calls, check_claimed, clean, foreign_text,
    invalid, take_result, user_content,
};
use super::http::{ANTHROPIC_TIMEOUT, key_header, post};
use super::{AssistantTurn, Provider, ProviderError, Stop};
use crate::agent::session::Session;
use crate::agent::{Native, Part, Role, Turn, valid_tool_name};

/// URL base de la API de Anthropic.
pub const BASE_URL: &str = "https://api.anthropic.com/v1";
/// Valor de la cabecera `anthropic-version`.
pub const API_VERSION: &str = "2026-10-21";
/// Sin streaming, el thinking cuenta dentro de este tope.
// shortcut: 16000 tokens sin streaming caben en `ANTHROPIC_TIMEOUT` (60 s, propio de Anthropic) solo si el modelo no piensa mucho; medirlo con una clave real y, si se corta, subirlo o pasar a streaming
const MAX_TOKENS: u32 = 16_000;

/// Mensaje en construcción: los `user` se pueden fundir; los `assistant` van cerrados.
enum Message {
    User(Vec<Value>),
    Assistant(Value),
}

/// Cuerpo de `POST /messages` a partir de la sesión. Al mismo modelo de Anthropic se le
/// reenvía el nativo (con su thinking y su firma); a otro, la conversión desde el neutro.
/// `Session::push` ya valida cada turno: estos `Invalid` son la red de seguridad.
pub fn build_request(
    session: &Session,
    model: &str,
    supports_images: bool,
) -> Result<Value, ProviderError> {
    let turns = session.turns();
    let mut messages = Vec::new();
    // (turno, parte) de los ToolResult ya colocados por el turno del asistente que los pidió.
    let mut claimed = HashSet::new();
    for (i, turn) in turns.iter().enumerate() {
        match turn.role {
            Role::User => {
                let blocks = match user_content(&turn.parts, supports_images, image_block)? {
                    Value::Array(blocks) => blocks,
                    text => vec![json!({"type": "text", "text": text})],
                };
                push_user(&mut messages, blocks);
            }
            Role::Assistant => {
                check_assistant(&turn.parts)?;
                user_before_assistant(&mut messages);
                match &turn.native {
                    // Un `assistant` vacío da 400: ese nativo va como un turno ajeno.
                    Some(n)
                        if n.provider == ProviderKind::Anthropic
                            && n.model == model
                            && n.raw["content"].as_array().is_some_and(|c| !c.is_empty()) =>
                    {
                        messages.push(Message::Assistant(n.raw.clone()));
                        let results = own_results(&turn.parts, turns, i, &mut claimed);
                        if !results.is_empty() {
                            push_user(&mut messages, results);
                        }
                    }
                    _ => {
                        let text = foreign_text(&turn.parts, turns, i, &mut claimed)?;
                        messages.push(Message::Assistant(json!({
                            "role": "assistant",
                            "content": [{"type": "text", "text": text}],
                        })));
                    }
                }
            }
            Role::Tool => check_claimed(&turn.parts, i, &claimed)?,
        }
    }
    // La API no acepta acabar en un `assistant` (sería un prefill).
    user_before_assistant(&mut messages);
    let messages: Vec<Value> = messages
        .into_iter()
        .map(|m| match m {
            Message::User(blocks) => json!({"role": "user", "content": blocks}),
            Message::Assistant(raw) => raw,
        })
        .collect();
    let mut body = Map::new();
    body.insert("model".into(), model.into());
    body.insert("max_tokens".into(), MAX_TOKENS.into());
    body.insert("thinking".into(), json!({"type": "adaptive"}));
    // shortcut: effort fijo "low" (en voz manda la latencia), medirlo con herramientas cuando haya clave de Anthropic
    body.insert("output_config".into(), json!({"effort": "low"}));
    body.insert("system".into(), session.system_prompt().into());
    body.insert("messages".into(), messages.into());
    if !session.tools().is_empty() {
        let tools: Vec<Value> = session
            .tools()
            .iter()
            .map(|t| {
                json!({"name": t.name, "description": t.description, "input_schema": t.parameters})
            })
            .collect();
        body.insert("tools".into(), tools.into());
    }
    Ok(Value::Object(body))
}

/// La API exige alternar roles: un `user` seguido de otro se funde con él.
fn push_user(messages: &mut Vec<Message>, blocks: Vec<Value>) {
    match messages.last_mut() {
        Some(Message::User(last)) => last.extend(blocks),
        _ => messages.push(Message::User(blocks)),
    }
}

/// Un `assistant` solo puede ir tras un `user` (y la conversación debe acabar en uno): si no lo
/// hay, se intercala [`CONTINUE`]. Pasa, p. ej., si se cambió de proveedor a mitad de un bucle de
/// herramientas y el turno ajeno ya lleva su resultado como texto.
fn user_before_assistant(messages: &mut Vec<Message>) {
    if !matches!(messages.last(), Some(Message::User(_))) {
        messages.push(Message::User(vec![
            json!({"type": "text", "text": CONTINUE}),
        ]));
    }
}

fn image_block(mime: &str, data: &[u8]) -> Value {
    json!({"type": "image", "source": {
        "type": "base64", "media_type": mime, "data": STANDARD.encode(data),
    }})
}

/// Un bloque `tool_result` por cada llamada propia, en su orden. Si faltara alguno, la API daría
/// 400 en todas las peticiones siguientes: una ejecución interrumpida va como error.
fn own_results(
    parts: &[Part],
    turns: &[Turn],
    i: usize,
    claimed: &mut HashSet<(usize, usize)>,
) -> Vec<Value> {
    parts
        .iter()
        .filter_map(|p| match p {
            Part::ToolCall { call_id, .. } => Some(call_id),
            Part::Text(_) | Part::Image { .. } | Part::ToolResult { .. } => None,
        })
        .map(|id| {
            let (content, is_error) =
                take_result(turns, i, id, claimed).unwrap_or((NOT_FINISHED, true));
            json!({"type": "tool_result", "tool_use_id": id, "content": content, "is_error": is_error})
        })
        .collect()
}

/// Lee la respuesta 200; devuelve el turno y `usage.input_tokens`. En los `Invalid` nunca va el
/// cuerpo, solo textos fijos o saneados.
pub fn parse_response(
    model: &str,
    text: &str,
) -> Result<(AssistantTurn, Option<u64>), ProviderError> {
    // El error de serde da línea y columna, nunca el contenido del cuerpo.
    let mut v: Value =
        serde_json::from_str(text).map_err(|e| invalid(format!("la respuesta no es JSON: {e}")))?;
    // `get_mut` y no `v["content"]`: indexar para escribir entra en pánico si `v` no es un objeto.
    let Some(Value::Array(mut blocks)) = v.get_mut("content").map(Value::take) else {
        return Err(invalid("la respuesta no trae la lista content"));
    };
    let stop = match v["stop_reason"].as_str() {
        Some("end_turn" | "stop_sequence") => Stop::EndTurn,
        Some("tool_use") => Stop::ToolUse,
        Some("max_tokens" | "model_context_window_exceeded") => Stop::MaxTokens,
        Some("refusal") => Stop::Refusal,
        // shortcut: `stop_reason` no se tapa (Anthropic no refleja la clave ahí); pasarle
        // `redact_key` si alguna vez lo hace.
        Some(other) => {
            return Err(invalid(format!(
                "razón de fin desconocida: {}",
                clean(other)
            )));
        }
        None => return Err(invalid("la respuesta no trae stop_reason")),
    };
    // La salida parcial de un rechazo no es fiable y sus llamadas nunca se ejecutan.
    let parts = if stop == Stop::Refusal {
        // Un `tool_use` sin su `tool_result` daría 400 al reenviar el nativo.
        blocks.retain(|b| b["type"] != "tool_use");
        Vec::new()
    } else {
        parts(&blocks)?
    };
    if parts.is_empty() && stop == Stop::EndTurn {
        return Err(invalid("respuesta vacía"));
    }
    // El resto del content se guarda entero (thinking, redacted_thinking y tipos desconocidos
    // incluidos): quitar algún bloque rompería las firmas al reenviarlo.
    let native = Native {
        provider: ProviderKind::Anthropic,
        model: model.into(),
        raw: json!({"role": "assistant", "content": blocks}),
    };
    let turn = AssistantTurn::new(parts, native, stop)?;
    Ok((turn, v["usage"]["input_tokens"].as_u64()))
}

/// `text` → `Text` y `tool_use` → `ToolCall`; el resto de bloques solo viaja en el nativo.
fn parts(blocks: &[Value]) -> Result<Vec<Part>, ProviderError> {
    let mut parts = Vec::new();
    for block in blocks {
        match block["type"].as_str() {
            Some("text") => match block["text"].as_str() {
                Some(t) => parts.push(Part::Text(t.into())),
                None => return Err(invalid("bloque de texto sin texto")),
            },
            Some("tool_use") => parts.push(tool_use(block)?),
            Some("thinking" | "redacted_thinking") => {}
            Some(t) => {
                tracing::warn!(tipo = %clean(t), "bloque desconocido: solo va en el nativo")
            }
            None => return Err(invalid("bloque sin type")),
        }
    }
    check_calls(&parts)?;
    Ok(parts)
}

/// Una llamada mal formada da `Invalid`: nunca se ejecuta una llamada a medias.
fn tool_use(block: &Value) -> Result<Part, ProviderError> {
    let (Some(id), Some(name)) = (
        block["id"].as_str().filter(|id| !id.is_empty()),
        block["name"].as_str(),
    ) else {
        return Err(invalid("llamada a herramienta sin id o nombre"));
    };
    if !valid_tool_name(name) {
        return Err(invalid(format!(
            "nombre de herramienta no válido: {}",
            clean(name)
        )));
    }
    if !block["input"].is_object() {
        return Err(invalid(
            "los argumentos de la llamada no son un objeto JSON",
        ));
    }
    Ok(Part::ToolCall {
        call_id: id.into(),
        name: name.into(),
        args: block["input"].clone(),
    })
}

/// Proveedor Anthropic. `Debug` no muestra la clave (`ApiKey` imprime `***`).
#[derive(Debug)]
pub(crate) struct Anthropic {
    model: String,
    supports_images: bool,
    key: ApiKey,
    /// `base_url` + `/messages`.
    url: String,
    client: reqwest::Client,
}

impl Anthropic {
    pub(crate) fn new(
        model: String,
        images: bool,
        key: ApiKey,
        base_url: &str,
        client: reqwest::Client,
    ) -> Self {
        Self {
            model,
            supports_images: images,
            key,
            url: format!("{}/messages", base_url.trim_end_matches('/')),
            client,
        }
    }
}

impl Provider for Anthropic {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Anthropic
    }

    fn model(&self) -> &str {
        &self.model
    }

    fn supports_images(&self) -> bool {
        self.supports_images
    }

    fn complete<'a>(
        &'a self,
        session: &'a Session,
        cancel: &'a CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<AssistantTurn, ProviderError>> + Send + 'a>> {
        Box::pin(async move {
            let body = build_request(session, &self.model, self.supports_images)?;
            let key = key_header(ProviderKind::Anthropic, &self.key)?;
            // `json` pone `content-type: application/json`. Sin `anthropic-beta`.
            let request = self
                .client
                .post(&self.url)
                .header("x-api-key", key)
                .header("anthropic-version", API_VERSION)
                // Sustituye al plazo total del cliente compartido (25 s), solo en esta petición.
                .timeout(ANTHROPIC_TIMEOUT)
                .json(&body);
            let text = post(request, ProviderKind::Anthropic, &self.key, cancel).await?;
            let (turn, input_tokens) = parse_response(&self.model, &text)?;
            if let Some(n) = input_tokens {
                tracing::debug!(input_tokens = n, "tokens de entrada");
            }
            Ok(turn)
        })
    }
}

#[cfg(test)]
mod tests {
    // En pruebas, un fallo de preparación debe abortar con mensaje.
    #![allow(clippy::expect_used, clippy::unwrap_used)]

    use std::time::{Duration, Instant};

    use serde_json::Value;
    use tempfile::TempDir;
    use tokio::net::TcpListener;

    use super::*;
    use crate::agent::Part;
    use crate::providers::Stop;
    use crate::providers::http::http_client;
    use crate::providers::test_server::{Mode, reply, serve, session};

    const KEY: &str = "sk-ant-test-clave-123";
    const MODEL: &str = "claude-opus-5-5";
    const TOOL_RESP: &str =
        include_str!("../../tests/fixtures/anthropic/respuesta-herramienta.json");
    const TOO_LONG: &str = include_str!("../../tests/fixtures/errors/anthropic_400_too_long.json");
    const OVERLOADED: &str = include_str!("../../tests/fixtures/errors/anthropic_529.json");
    const RATE_429: &str = include_str!("../../tests/fixtures/errors/anthropic_429.json");
    const AUTH_401: &str = include_str!("../../tests/fixtures/errors/anthropic_401.json");
    const USAGE_LIMITS: &str =
        include_str!("../../tests/fixtures/errors/anthropic_400_usage_limits.json");
    const LONG: Duration = Duration::from_secs(10);

    fn provider(base: &str) -> Anthropic {
        let client = http_client(Duration::from_secs(2), LONG, false).expect("cliente");
        Anthropic::new(MODEL.into(), false, ApiKey::new(KEY.into()), base, client)
    }

    /// `complete` sin cancelar contra un servidor en `mode`; espera también al servidor.
    async fn fail(mode: Mode) -> ProviderError {
        let dir = TempDir::new().expect("tmp");
        let (_db, s) = session(&dir);
        let (base, srv) = serve(mode).await;
        let err = provider(&base)
            .complete(&s, &CancellationToken::new())
            .await
            .expect_err("debía salir Err");
        srv.await.expect("servidor");
        err
    }

    #[tokio::test]
    async fn complete_ok_envia_cabeceras_y_cuerpo_y_devuelve_la_llamada() {
        let dir = TempDir::new().expect("tmp");
        let (_db, s) = session(&dir);
        let (base, srv) = serve(reply(
            200,
            vec![("content-type", "application/json")],
            TOOL_RESP.as_bytes(),
        ))
        .await;

        let turn = provider(&base)
            .complete(&s, &CancellationToken::new())
            .await
            .expect("debía salir Ok");

        assert_eq!(turn.stop(), Stop::ToolUse);
        assert!(
            turn.parts()
                .iter()
                .any(|p| matches!(p, Part::ToolCall { name, .. } if name == "get_time")),
            "{:?}",
            turn.parts()
        );
        assert_eq!(turn.native().provider, ProviderKind::Anthropic);

        let got = srv.await.expect("servidor");
        assert_eq!(got.request_line, "POST /messages HTTP/1.1");
        assert_eq!(got.header("x-api-key"), Some(KEY));
        assert_eq!(got.header("anthropic-version"), Some(API_VERSION));
        assert_eq!(got.header("content-type"), Some("application/json"));
        assert_eq!(got.header("anthropic-beta"), None);
        assert_eq!(got.header("authorization"), None);
        let sent: Value = serde_json::from_slice(&got.body).expect("cuerpo JSON");
        assert_eq!(sent, build_request(&s, MODEL, false).expect("build"));
    }

    #[tokio::test]
    async fn new_no_duplica_la_barra_final_de_la_url_base() {
        let dir = TempDir::new().expect("tmp");
        let (_db, s) = session(&dir);
        let (base, srv) = serve(reply(200, vec![], TOOL_RESP.as_bytes())).await;
        provider(&format!("{base}/"))
            .complete(&s, &CancellationToken::new())
            .await
            .expect("Ok");
        assert_eq!(
            srv.await.expect("srv").request_line,
            "POST /messages HTTP/1.1"
        );
    }

    // M12: el plazo propio de Anthropic manda sobre el del cliente compartido.
    #[tokio::test]
    async fn complete_usa_su_propio_plazo_y_no_el_del_cliente() {
        let dir = TempDir::new().expect("tmp");
        let (_db, s) = session(&dir);
        let (base, _srv) = serve(Mode::Hang).await;
        let client = http_client(Duration::from_secs(2), Duration::from_millis(100), false)
            .expect("cliente");
        let p = Anthropic::new(MODEL.into(), false, ApiKey::new(KEY.into()), &base, client);
        let waited = tokio::time::timeout(
            Duration::from_millis(500),
            p.complete(&s, &CancellationToken::new()),
        )
        .await;
        assert!(
            waited.is_err(),
            "cortó a los 100 ms del cliente: {waited:?}"
        );
    }

    #[tokio::test]
    async fn error_529_overloaded_es_transitorio() {
        let err = fail(reply(529, vec![], OVERLOADED.as_bytes())).await;
        assert!(matches!(err, ProviderError::Transient(_)), "{err:?}");
    }

    #[tokio::test]
    async fn error_429_con_retry_after_es_rate_limited_con_ese_plazo() {
        let err = fail(reply(429, vec![("retry-after", "7")], RATE_429.as_bytes())).await;
        assert_eq!(
            err,
            ProviderError::RateLimited {
                retry_after: Some(Duration::from_secs(7))
            }
        );
    }

    #[tokio::test]
    async fn error_400_prompt_too_long_es_context_too_long() {
        let err = fail(reply(400, vec![], TOO_LONG.as_bytes())).await;
        assert_eq!(err, ProviderError::ContextTooLong);
    }

    #[tokio::test]
    async fn la_clave_repetida_en_el_cuerpo_de_error_no_sale_en_el_error() {
        let body = format!(
            "{{\"type\":\"error\",\"error\":{{\"type\":\"invalid_request_error\",\"message\":\"bad request near {KEY}\"}}}}"
        );
        let err = fail(reply(400, vec![], body.as_bytes())).await;
        let shown = format!("{err} {err:?}");
        assert!(!shown.contains(KEY), "{shown}");
    }

    #[tokio::test]
    async fn complete_cancelado_durante_la_espera_devuelve_cancelled_pronto() {
        let dir = TempDir::new().expect("tmp");
        let (_db, s) = session(&dir);
        let (base, srv) = serve(Mode::Hang).await;
        let p = provider(&base);
        let cancel = CancellationToken::new();
        let c2 = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            c2.cancel();
        });
        let t0 = Instant::now();

        let err = p.complete(&s, &cancel).await.expect_err("Err");

        assert_eq!(err, ProviderError::Cancelled);
        assert!(
            t0.elapsed() < Duration::from_secs(5),
            "tardó {:?}",
            t0.elapsed()
        );
        drop(p);
        srv.await.expect("servidor");
    }

    #[test]
    fn mime_de_imagen_no_admitido_es_invalid() {
        let dir = TempDir::new().expect("tmp");
        let (db, mut s) = session(&dir);
        // `push` ya lo rechaza: se salta la validación para probar la red de seguridad.
        s.push_unchecked(
            &db,
            crate::agent::Role::User,
            vec![Part::Image {
                mime: "image/svg+xml".into(),
                data: std::sync::Arc::from(&b"x"[..]),
            }],
            None,
            "2026-11-04T10:00:00Z",
        )
        .expect("push_unchecked");
        let r = build_request(&s, MODEL, true);
        assert!(matches!(r, Err(ProviderError::Invalid(_))), "{r:?}");
    }

    #[tokio::test]
    async fn error_401_es_auth_y_se_clasifica_como_anthropic() {
        let err = fail(reply(401, vec![], AUTH_401.as_bytes())).await;
        assert_eq!(err, ProviderError::Auth);
        // Esta frase solo es cuota agotada con `kind = Anthropic`; con otro sería `Invalid`.
        let err = fail(reply(400, vec![], USAGE_LIMITS.as_bytes())).await;
        assert_eq!(err, ProviderError::QuotaExhausted);
    }

    #[tokio::test]
    async fn clave_que_no_vale_como_cabecera_es_auth_sin_conectar() {
        let dir = TempDir::new().expect("tmp");
        let (_db, s) = session(&dir);
        let l = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let base = format!("http://{}", l.local_addr().expect("addr"));
        let client = http_client(Duration::from_secs(2), LONG, false).expect("cliente");
        let key = ApiKey::new("sk-ant-mala\nX-Otra: 1".into());
        let p = Anthropic::new(MODEL.into(), false, key, &base, client);

        let err = p
            .complete(&s, &CancellationToken::new())
            .await
            .expect_err("Err");

        assert_eq!(err, ProviderError::Auth);
        let shown = format!("{err} {err:?}");
        assert!(!shown.contains("sk-ant-mala"), "{shown}");
        let accepted = tokio::time::timeout(Duration::from_millis(50), l.accept()).await;
        assert!(accepted.is_err(), "llegó una conexión");
    }

    #[test]
    fn historial_mal_formado_por_la_via_de_anthropic_es_invalid() {
        use crate::agent::Role::{Assistant, Tool};
        let result = || Part::ToolResult {
            call_id: "c1".into(),
            content: "ok".into(),
            is_error: false,
        };
        let image = Part::Image {
            mime: "image/png".into(),
            data: std::sync::Arc::from(&b"x"[..]),
        };
        let casos = [
            (
                "imagen en asistente",
                Assistant,
                vec![Part::Text("a".into()), image],
            ),
            (
                "resultado en asistente",
                Assistant,
                vec![Part::Text("a".into()), result()],
            ),
            // Tras el turno de usuario de `session`: ningún asistente lo pidió.
            ("resultado huérfano", Tool, vec![result()]),
        ];
        for (caso, role, parts) in casos {
            let dir = TempDir::new().expect("tmp");
            let (db, mut s) = session(&dir);
            s.push_unchecked(&db, role, parts, None, "2026-11-04T10:00:00Z")
                .expect("push_unchecked");
            let r = build_request(&s, MODEL, true);
            assert!(matches!(r, Err(ProviderError::Invalid(_))), "{caso}: {r:?}");
        }
    }
}
