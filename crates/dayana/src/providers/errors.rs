//! Clasificación de errores de los proveedores (arquitectura §6.3). Función pura, sin red.

use std::time::Duration;

use dayana_common::config::ProviderKind;
use serde_json::Value;

/// Qué hacer ante un fallo: el enrutador decide el enfriamiento según la clase.
///
/// El texto de `Transient` e `Invalid` viene de la red: no es confiable y no debe mostrarse
/// sin tratamiento (aquí se sanea y se recorta, pero sigue siendo texto del proveedor).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProviderError {
    /// Límite por minuto: enfriamiento corto.
    #[error("límite de peticiones por minuto")]
    RateLimited { retry_after: Option<Duration> },
    /// Cuota diaria o de presupuesto agotada: enfriamiento largo.
    #[error("cuota agotada")]
    QuotaExhausted,
    #[error("clave inválida o sin permiso")]
    Auth,
    #[error("sin saldo")]
    Payment,
    /// 404: configuración rota (modelo mal escrito); el enrutador la trata como `Auth`.
    #[error("modelo no encontrado")]
    ModelNotFound,
    #[error("petición demasiado grande")]
    RequestTooLarge,
    #[error("contexto demasiado largo")]
    ContextTooLong,
    #[error("fallo transitorio: {0}")]
    Transient(String),
    #[error("petición inválida: {0}")]
    Invalid(String),
    /// Lo pidió el usuario: el enrutador no enfría ni pasa a la siguiente posición.
    #[error("cancelado")]
    Cancelled,
}

/// Caracteres máximos del mensaje del proveedor que se copian a `Transient` / `Invalid`.
const MAX_TEXT: usize = 200;

/// Tope de `retry_after`: un valor enorme del servidor desbordaría `Instant + Duration`.
const MAX_RETRY_SECS: u64 = 86_400;

/// El mensaje de moderación de OpenRouter puede citar lo que dijo el usuario: no se copia.
const MODERATION_TEXT: &str = "contenido rechazado por moderación";

/// Clasifica una respuesta con estado distinto de 2xx. `retry_after` es el valor de la cabecera
/// `retry-after`, si llegó. Los textos llevan solo el mensaje de error saneado, nunca el cuerpo.
pub fn classify_error(
    kind: ProviderKind,
    status: u16,
    retry_after: Option<&str>,
    body: &str,
) -> ProviderError {
    // Un cuerpo que no es JSON no da pistas: queda Null y la clase sale solo del estado.
    let parsed = match serde_json::from_str::<Value>(body) {
        Ok(v) => v,
        Err(_) => Value::Null,
    };
    // Gemini (endpoint compatible con OpenAI) envuelve el error en un array. Indexar un
    // `Value` devuelve Null si falta la clave o la posición; nunca entra en pánico.
    let root = if parsed.is_array() {
        &parsed[0]
    } else {
        &parsed
    };
    let err = &root["error"];
    // `error.message`, `error` como cadena o problem+json en la raíz (NVIDIA); vacío = ausente.
    let message = [
        &err["message"],
        err,
        &root["message"],
        &root["detail"],
        &root["title"],
    ]
    .into_iter()
    .find_map(|v| v.as_str().filter(|m| !m.trim().is_empty()));
    // Sin mensaje no hay pistas de texto: las comprobaciones de `lower` dan false.
    let lower = message.map(str::to_lowercase).unwrap_or_default();

    match status {
        401 => ProviderError::Auth,
        402 => ProviderError::Payment,
        403 => forbidden(kind, err, message, &lower),
        404 => ProviderError::ModelNotFound,
        413 => ProviderError::RequestTooLarge,
        408 | 498 | 500..=599 => ProviderError::Transient(summary(message, status)),
        _ => match account_problem(kind, err, &lower) {
            Some(e) => e,
            None if status == 429 => too_many_requests(err, &lower, retry_after),
            None if is_context_too_long(err, &lower) => ProviderError::ContextTooLong,
            None => ProviderError::Invalid(summary(message, status)),
        },
    }
}

fn forbidden(kind: ProviderKind, err: &Value, message: Option<&str>, lower: &str) -> ProviderError {
    if kind == ProviderKind::OpenRouter {
        let meta = &err["metadata"];
        if meta["limit_source"]
            .as_str()
            .is_some_and(|s| s.contains("budget"))
        {
            return ProviderError::QuotaExhausted;
        }
        if !meta["reasons"].is_null()
            || !meta["flagged_input"].is_null()
            || lower.contains("guardrail")
        {
            // La clave vale: lo rechazado es el contenido.
            return ProviderError::Invalid(MODERATION_TEXT.into());
        }
    }
    // shortcut: un 403 con JSON por región/WAF también desactiva el proveedor hasta recargar; distinguirlo si aparece en la práctica
    if message.is_some() || err["type"] == "permission_error" {
        ProviderError::Auth
    } else {
        // HTML de Cloudflare, de un proxy o un cuerpo vacío no prueban que la clave esté mal.
        ProviderError::Transient(summary(message, 403))
    }
}

/// Clave, saldo o cuota que algunos proveedores mandan con 400 o 429 en vez de 401/402.
/// Las frases solo cuentan en su proveedor: otro podría citar texto del usuario o de una
/// herramienta y desactivarse en vano.
fn account_problem(kind: ProviderKind, err: &Value, lower: &str) -> Option<ProviderError> {
    let google = matches!(kind, ProviderKind::AiStudio | ProviderKind::Vertex);
    let anthropic = kind == ProviderKind::Anthropic;
    if google
        && (details(err).any(|d| d["reason"] == "API_KEY_INVALID")
            || lower.contains("api key not valid")
            || lower.contains("pass a valid api key"))
    {
        Some(ProviderError::Auth)
    } else if err["code"] == "insufficient_quota"
        || err["type"] == "insufficient_quota"
        || (anthropic && lower.contains("credit balance is too low"))
    {
        Some(ProviderError::Payment)
    } else if anthropic && (lower.contains("usage limits") || lower.contains("regain access")) {
        Some(ProviderError::QuotaExhausted)
    } else {
        None
    }
}

fn too_many_requests(err: &Value, lower: &str, retry_after: Option<&str>) -> ProviderError {
    let daily_quota = details(err)
        .flat_map(|d| d["violations"].as_array().into_iter().flatten())
        .filter_map(|v| v["quotaId"].as_str())
        .any(|q| q.contains("PerDay") || q.contains("Daily"));
    // Gemini repite "exceeded your current quota" también en el límite por minuto: no sirve.
    if daily_quota || lower.contains("per day") || lower.contains("free-models-per-day") {
        return ProviderError::QuotaExhausted;
    }
    // La cabecera manda; si no llega, el `RetryInfo.retryDelay` de Gemini ("34s").
    // shortcut: un retryDelay con decimales ("34.5s") se descarta, redondear si Gemini los usa.
    let retry_after = retry_after.and_then(whole_secs).or_else(|| {
        details(err)
            .filter_map(|d| d["retryDelay"].as_str())
            .find_map(|s| s.strip_suffix('s').and_then(whole_secs))
    });
    ProviderError::RateLimited { retry_after }
}

fn is_context_too_long(err: &Value, lower: &str) -> bool {
    err["code"] == "context_length_exceeded"
        || [
            "exceeds the maximum number of tokens allowed",
            "prompt is too long",
            "maximum context length",
        ]
        .iter()
        .any(|p| lower.contains(p))
}

/// `error.details[]` de Google (QuotaFailure, RetryInfo, ErrorInfo); vacío en el resto.
fn details(err: &Value) -> impl Iterator<Item = &Value> {
    err["details"].as_array().into_iter().flatten()
}

/// Mensaje del proveedor sin caracteres de control, marcas bidi ni separadores de línea (que
/// podrían alterar un terminal o el orden visible del texto), recortado por caracteres.
/// Sin mensaje, texto fijo.
pub(crate) fn summary(message: Option<&str>, status: u16) -> String {
    match message {
        Some(m) => m
            .chars()
            .map(|c| {
                let unsafe_format = matches!(
                    c,
                    '\u{202A}'..='\u{202E}'
                        | '\u{2066}'..='\u{2069}'
                        | '\u{200E}'
                        | '\u{200F}'
                        | '\u{061C}'
                        | '\u{2028}'
                        | '\u{2029}'
                );
                if c.is_control() || unsafe_format {
                    ' '
                } else {
                    c
                }
            })
            .take(MAX_TEXT)
            .collect(),
        None => format!("HTTP {status} sin mensaje de error legible"),
    }
}

/// Solo segundos enteros; una fecha HTTP, un decimal o un negativo no son un fallo del
/// proveedor, así que se ignoran y el enrutador aplica su enfriamiento por defecto.
fn whole_secs(s: &str) -> Option<Duration> {
    match s.trim().parse::<u64>() {
        Ok(n) => Some(Duration::from_secs(n.min(MAX_RETRY_SECS))),
        Err(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ProviderError::{
        Auth, ContextTooLong, Invalid, ModelNotFound, Payment, QuotaExhausted, RequestTooLarge,
        Transient,
    };
    use ProviderKind::{AiStudio, Anthropic, Groq, Nvidia, OpenAi, OpenRouter, Vertex};
    use serde_json::json;

    const S: Option<Duration> = None;

    fn secs(n: u64) -> Option<Duration> {
        Some(Duration::from_secs(n))
    }

    fn rl(d: Option<Duration>) -> ProviderError {
        ProviderError::RateLimited { retry_after: d }
    }

    /// Cuerpo `{"error":{"message":…}}` bien escapado.
    fn cuerpo(msg: &str) -> String {
        json!({"error": {"message": msg}}).to_string()
    }

    /// Texto de `Invalid` o `Transient`; cualquier otra clase hace fallar la prueba.
    fn texto(e: ProviderError) -> String {
        match e {
            Invalid(t) | Transient(t) => t,
            otro => panic!("se esperaba Invalid o Transient, salió {otro:?}"),
        }
    }

    /// Una prueba por fixture: nombre, proveedor, estado, cabecera retry-after y clase esperada.
    macro_rules! caso {
        ($name:ident, $file:literal, $kind:expr, $status:expr, $ra:expr, $esperado:expr) => {
            #[test]
            fn $name() {
                let body = include_str!(concat!("../../tests/fixtures/errors/", $file, ".json"));
                assert_eq!(classify_error($kind, $status, $ra, body), $esperado);
            }
        };
    }

    // Gemini (AI Studio y Vertex)
    caso!(
        errors_gemini_429_diario_con_retry_delay_es_cuota,
        "gemini_429_daily",
        AiStudio,
        429,
        None,
        QuotaExhausted
    );
    caso!(
        errors_gemini_429_diario_en_objeto_es_cuota,
        "gemini_429_daily_object",
        Vertex,
        429,
        None,
        QuotaExhausted
    );
    caso!(
        errors_gemini_429_por_minuto_usa_retry_delay_del_cuerpo,
        "gemini_429_minute",
        AiStudio,
        429,
        None,
        rl(secs(34))
    );
    caso!(
        errors_gemini_429_por_minuto_prefiere_cabecera,
        "gemini_429_minute",
        Vertex,
        429,
        Some("7"),
        rl(secs(7))
    );
    caso!(
        errors_gemini_400_contexto_largo,
        "gemini_400_context",
        AiStudio,
        400,
        None,
        ContextTooLong
    );
    caso!(
        errors_gemini_400_clave_no_valida_es_auth,
        "gemini_400_api_key",
        AiStudio,
        400,
        None,
        Auth
    );
    caso!(
        errors_gemini_402_es_pago,
        "gemini_402",
        AiStudio,
        402,
        None,
        Payment
    );
    caso!(
        errors_gemini_403_es_auth,
        "gemini_403",
        Vertex,
        403,
        None,
        Auth
    );

    // Groq
    caso!(
        errors_groq_429_tpm_con_cabecera_20s,
        "groq_429_tpm",
        Groq,
        429,
        Some("20"),
        rl(secs(20))
    );
    caso!(
        errors_groq_429_tpm_sin_cabecera_es_none,
        "groq_429_tpm",
        Groq,
        429,
        None,
        rl(S)
    );
    caso!(
        errors_groq_429_tokens_por_dia_es_cuota,
        "groq_429_tpd",
        Groq,
        429,
        Some("20"),
        QuotaExhausted
    );
    caso!(
        errors_groq_429_peticiones_por_dia_es_cuota,
        "groq_429_rpd",
        Groq,
        429,
        None,
        QuotaExhausted
    );
    caso!(
        errors_groq_413_peticion_grande,
        "groq_413",
        Groq,
        413,
        None,
        RequestTooLarge
    );
    caso!(
        errors_groq_498_es_transitorio,
        "groq_498",
        Groq,
        498,
        None,
        Transient("Flex tier capacity exceeded, please try again later.".into())
    );
    caso!(
        errors_groq_400_contexto_largo,
        "groq_400_context",
        Groq,
        400,
        None,
        ContextTooLong
    );

    // OpenAI
    caso!(
        errors_openai_429_rate_limit,
        "openai_429_rate",
        OpenAi,
        429,
        None,
        rl(S)
    );
    caso!(
        errors_openai_429_insufficient_quota_es_pago,
        "openai_429_insufficient_quota",
        OpenAi,
        429,
        None,
        Payment
    );
    caso!(
        errors_openai_400_contexto_largo,
        "openai_400_context",
        OpenAi,
        400,
        None,
        ContextTooLong
    );

    // OpenRouter
    caso!(
        errors_openrouter_429_por_dia_es_cuota,
        "openrouter_429_perday",
        OpenRouter,
        429,
        None,
        QuotaExhausted
    );
    caso!(
        errors_openrouter_429_otro_con_retry_after_60,
        "openrouter_429_other",
        OpenRouter,
        429,
        Some("60"),
        rl(secs(60))
    );
    caso!(
        errors_openrouter_402_es_pago,
        "openrouter_402",
        OpenRouter,
        402,
        None,
        Payment
    );
    caso!(
        errors_openrouter_403_moderacion_no_es_auth,
        "openrouter_403_moderation",
        OpenRouter,
        403,
        None,
        Invalid("contenido rechazado por moderación".into())
    );
    caso!(
        errors_openrouter_403_presupuesto_es_cuota,
        "openrouter_403_budget",
        OpenRouter,
        403,
        None,
        QuotaExhausted
    );
    caso!(
        errors_openrouter_401_es_auth,
        "openrouter_401",
        OpenRouter,
        401,
        None,
        Auth
    );
    caso!(
        errors_openrouter_502_es_transitorio,
        "openrouter_502",
        OpenRouter,
        502,
        None,
        Transient("Provider returned error".into())
    );

    // Anthropic
    caso!(
        errors_anthropic_400_prompt_too_long,
        "anthropic_400_too_long",
        Anthropic,
        400,
        None,
        ContextTooLong
    );
    caso!(
        errors_anthropic_400_otro_es_invalid,
        "anthropic_400_other",
        Anthropic,
        400,
        None,
        Invalid("messages.0.content: Input should be a valid list".into())
    );
    caso!(
        errors_anthropic_400_sin_credito_es_pago,
        "anthropic_400_credit",
        Anthropic,
        400,
        None,
        Payment
    );
    caso!(
        errors_anthropic_400_limite_de_uso_es_cuota,
        "anthropic_400_usage_limits",
        Anthropic,
        400,
        None,
        QuotaExhausted
    );
    caso!(
        errors_anthropic_429_limite_de_uso_es_cuota,
        "anthropic_400_usage_limits",
        Anthropic,
        429,
        Some("30"),
        QuotaExhausted
    );
    caso!(
        errors_anthropic_401_es_auth,
        "anthropic_401",
        Anthropic,
        401,
        None,
        Auth
    );
    caso!(
        errors_anthropic_403_permission_error_es_auth,
        "anthropic_403",
        Anthropic,
        403,
        None,
        Auth
    );
    caso!(
        errors_anthropic_402_es_pago,
        "anthropic_402",
        Anthropic,
        402,
        None,
        Payment
    );
    caso!(
        errors_anthropic_413_peticion_grande,
        "anthropic_413",
        Anthropic,
        413,
        None,
        RequestTooLarge
    );
    caso!(
        errors_anthropic_429_con_retry_after,
        "anthropic_429",
        Anthropic,
        429,
        Some("12"),
        rl(secs(12))
    );
    caso!(
        errors_anthropic_500_es_transitorio,
        "anthropic_500",
        Anthropic,
        500,
        None,
        Transient("Internal server error".into())
    );
    caso!(
        errors_anthropic_529_es_transitorio,
        "anthropic_529",
        Anthropic,
        529,
        None,
        Transient("Overloaded".into())
    );

    // NVIDIA (problem+json)
    caso!(
        errors_nvidia_401_es_auth,
        "nvidia_401",
        Nvidia,
        401,
        None,
        Auth
    );
    caso!(
        errors_nvidia_429_es_limite_por_minuto,
        "nvidia_429",
        Nvidia,
        429,
        None,
        rl(S)
    );

    // Real (V-R3): firma de pensamiento ausente
    #[test]
    fn errors_gemini_400_thought_signature_real_es_invalid() {
        let body = include_str!("../../tests/fixtures/errors/gemini_400_thought_signature.json");
        let t = texto(classify_error(AiStudio, 400, None, body));
        assert!(t.starts_with("Function call is missing a thought_signature"));
    }

    // Genéricos por estado, con cuerpo vacío
    #[test]
    fn errors_estado_generico_sin_cuerpo() {
        let clase = |status| classify_error(Groq, status, None, "");
        assert_eq!(clase(401), Auth);
        assert_eq!(clase(402), Payment);
        assert_eq!(clase(404), ModelNotFound);
        assert!(matches!(clase(422), Invalid(_)));
        assert_eq!(clase(429), rl(S));
        for status in [403, 408, 500, 502, 503, 504, 529, 599] {
            let e = classify_error(OpenAi, status, None, "");
            assert!(matches!(e, Transient(_)), "estado {status}: {e:?}");
        }
    }

    #[test]
    fn errors_404_con_cuerpo_es_modelo_no_encontrado() {
        let body = r#"{"type":"error","error":{"type":"not_found_error","message":"model: x"}}"#;
        assert_eq!(classify_error(Anthropic, 404, None, body), ModelNotFound);
    }

    #[test]
    fn errors_413_manda_sobre_el_texto_de_contexto() {
        let body = cuerpo("prompt is too long: 300000 tokens > 200000 maximum");
        assert_eq!(classify_error(Anthropic, 413, None, &body), RequestTooLarge);
    }

    #[test]
    fn errors_retry_after_no_numerico_es_none_sin_panico() {
        for ra in ["", "abc", "-5", "1.5e3x", "Wed, 21 Oct 2026 07:28:00 GMT"] {
            assert_eq!(
                classify_error(Groq, 429, Some(ra), "{}"),
                rl(S),
                "retry-after {ra:?}"
            );
        }
    }

    #[test]
    fn errors_retry_after_tiene_tope_de_un_dia() {
        let dia = secs(86_400);
        for (ra, esperado) in [
            ("99999999999", dia),
            ("86400", dia),
            ("86401", dia),
            ("18446744073709551616", S),
            (" 7 ", secs(7)),
        ] {
            assert_eq!(
                classify_error(Groq, 429, Some(ra), "{}"),
                rl(esperado),
                "retry-after {ra:?}"
            );
        }
    }

    #[test]
    fn errors_retry_delay_del_cuerpo_tiene_tope_y_descarta_decimales() {
        let con = |delay: &str| {
            json!([{"error": {"code": 429, "details": [{"retryDelay": delay}]}}]).to_string()
        };
        assert_eq!(
            classify_error(AiStudio, 429, None, &con("99999999999s")),
            rl(secs(86_400))
        );
        assert_eq!(classify_error(AiStudio, 429, None, &con("34.5s")), rl(S));
        assert_eq!(classify_error(AiStudio, 429, None, &con("34")), rl(S));
    }

    #[test]
    fn errors_openrouter_free_models_per_day_aislado_es_cuota() {
        let body = cuerpo("Rate limit exceeded: free-models-per-day");
        assert_eq!(classify_error(OpenRouter, 429, None, &body), QuotaExhausted);
    }

    fn or403(metadata: Value, msg: &str) -> String {
        json!({"error": {"code": 403, "message": msg, "metadata": metadata}}).to_string()
    }

    #[test]
    fn errors_openrouter_403_cada_senal_de_moderacion_da_texto_fijo() {
        let original = "Your input was flagged: insulto del usuario";
        for (meta, msg) in [
            (json!({"reasons": ["harassment"]}), original),
            (json!({"flagged_input": "insulto del usuario"}), original),
            (json!({}), "Blocked by Guardrail policy"),
        ] {
            let t = texto(classify_error(OpenRouter, 403, None, &or403(meta, msg)));
            assert_eq!(t, "contenido rechazado por moderación");
            assert!(!t.contains("insulto") && !t.contains("Guardrail"));
        }
    }

    #[test]
    fn errors_openrouter_403_presupuesto_manda_sobre_moderacion() {
        let body = or403(
            json!({"limit_source": "api_key_budget", "reasons": ["x"]}),
            "Key limit exceeded",
        );
        assert_eq!(classify_error(OpenRouter, 403, None, &body), QuotaExhausted);
    }

    #[test]
    fn errors_403_con_senales_de_openrouter_en_otro_proveedor_es_auth() {
        for meta in [
            json!({"reasons": ["harassment"]}),
            json!({"limit_source": "api_key_budget"}),
        ] {
            let body = or403(meta, "guardrail");
            assert_eq!(classify_error(Groq, 403, None, &body), Auth);
        }
    }

    #[test]
    fn errors_403_sin_json_o_sin_mensaje_es_transitorio() {
        for body in [
            "<html>Cloudflare: Access denied</html>",
            "",
            "{}",
            r#"{"error":{"message":""}}"#,
        ] {
            let t = texto(classify_error(OpenAi, 403, None, body));
            assert!(
                t.contains("403") && !t.contains("Cloudflare"),
                "{body:?}: {t}"
            );
        }
    }

    #[test]
    fn errors_insufficient_quota_en_code_o_type_es_pago_aunque_diga_per_day() {
        for body in [
            json!({"error": {"message": "m", "code": "insufficient_quota"}}),
            json!({"error": {"message": "m", "type": "insufficient_quota"}}),
            json!({"error": {"message": "limit per day", "code": "insufficient_quota"}}),
        ] {
            let e = classify_error(OpenAi, 429, None, &body.to_string());
            assert_eq!(e, Payment, "{body}");
        }
    }

    #[test]
    fn errors_contexto_por_texto_y_sin_distinguir_mayusculas() {
        for msg in [
            "This model's maximum context length is 8192 tokens.",
            "Prompt Is Too Long: 1 > 0",
        ] {
            let e = classify_error(OpenAi, 400, None, &cuerpo(msg));
            assert_eq!(e, ContextTooLong, "{msg}");
        }
        let body = cuerpo("Limit reached on Tokens Per Day (TPD)");
        assert_eq!(classify_error(Groq, 429, Some("5"), &body), QuotaExhausted);
    }

    #[test]
    fn errors_clave_no_valida_en_400_es_auth() {
        let por_texto = cuerpo("API key not valid. Please pass a valid API key.");
        let por_razon = json!([{"error": {"code": 400, "message": "x",
            "details": [{"reason": "API_KEY_INVALID"}]}}])
        .to_string();
        for body in [por_texto, por_razon] {
            assert_eq!(classify_error(Vertex, 400, None, &body), Auth, "{body}");
        }
    }

    #[test]
    fn errors_mensaje_en_otras_formas_de_cuerpo() {
        for (body, esperado) in [
            (r#"{"error":"modelo roto"}"#, "modelo roto"),
            (r#"{"message":"en la raiz"}"#, "en la raiz"),
            (
                r#"{"status":400,"title":"Bad Request","detail":"detalle"}"#,
                "detalle",
            ),
            (r#"{"title":"Solo titulo"}"#, "Solo titulo"),
            (
                r#"{"error":{"message":"  "},"detail":"respaldo"}"#,
                "respaldo",
            ),
        ] {
            let e = classify_error(Nvidia, 400, None, body);
            assert_eq!(e, Invalid(esperado.into()), "{body}");
        }
    }

    #[test]
    fn errors_mensaje_vacio_da_texto_fijo() {
        for status in [400, 500] {
            let t = texto(classify_error(
                Groq,
                status,
                None,
                r#"{"error":{"message":""}}"#,
            ));
            assert_eq!(t, format!("HTTP {status} sin mensaje de error legible"));
        }
    }

    #[test]
    fn errors_cuerpo_no_json_vacio_o_truncado_no_entra_en_panico() {
        for body in [
            "",
            "<html>502 Bad Gateway</html>",
            "{\"error\":{\"message\":\"tru",
            "[",
            "null",
            "[]",
            "\u{1F980}\u{0}",
        ] {
            for status in [400u16, 401, 429, 500] {
                let e = classify_error(OpenRouter, status, None, body);
                let esperado = match status {
                    400 => matches!(e, Invalid(_)),
                    401 => e == Auth,
                    429 => e == rl(S),
                    _ => matches!(e, Transient(_)),
                };
                assert!(esperado, "estado {status}, cuerpo {body:?}: {e:?}");
            }
        }
    }

    #[test]
    fn errors_texto_se_recorta_y_no_incluye_el_cuerpo() {
        let largo = "x".repeat(5000);
        let body = format!(r#"{{"error":{{"message":"{largo}","secreto":"NO-DEBE-SALIR"}}}}"#);
        for status in [400, 500] {
            let t = texto(classify_error(Groq, status, None, &body));
            assert_eq!(t, "x".repeat(200), "estado {status}");
        }
    }

    #[test]
    fn errors_recorte_respeta_limites_de_caracter_unicode() {
        let t = texto(classify_error(Groq, 400, None, &cuerpo(&"ñ🦀".repeat(300))));
        assert_eq!(t, "ñ🦀".repeat(100));
    }

    #[test]
    fn errors_recorte_en_el_borde_de_200() {
        for (n, esperado) in [(199, 199), (200, 200), (201, 200)] {
            let t = texto(classify_error(Groq, 400, None, &cuerpo(&"a".repeat(n))));
            assert_eq!(t.chars().count(), esperado, "mensaje de {n}");
        }
    }

    #[test]
    fn errors_texto_saneado_sin_controles_ni_bidi() {
        let msg = "\u{1b}[31mrojo\n\rlinea\u{202E}x\u{2066}y\u{7f}\u{202A}a\u{2069}b\u{200F}c\u{2028}d\u{200E}e\u{061C}f\u{2029}g";
        let t = texto(classify_error(Groq, 400, None, &cuerpo(msg)));
        assert_eq!(t, " [31mrojo  linea x y  a b c d e f g");
    }

    #[test]
    fn errors_openrouter_403_limit_source_sin_budget_no_es_cuota() {
        let body = or403(json!({"limit_source": "otro", "reasons": ["x"]}), "flagged");
        assert_eq!(
            classify_error(OpenRouter, 403, None, &body),
            Invalid(MODERATION_TEXT.into())
        );
    }

    #[test]
    fn errors_403_permission_error_sin_mensaje_es_auth() {
        let body = r#"{"type":"error","error":{"type":"permission_error"}}"#;
        assert_eq!(classify_error(Anthropic, 403, None, body), Auth);
    }

    #[test]
    fn errors_frases_de_cuenta_solo_cuentan_en_su_proveedor() {
        for (kind, msg, esperado) in [
            (
                Anthropic,
                "You have reached your usage limits",
                QuotaExhausted,
            ),
            (Anthropic, "You will regain access tomorrow", QuotaExhausted),
            (Anthropic, "Your credit balance is too low", Payment),
            (AiStudio, "API key not valid", Auth),
            (Vertex, "Please pass a valid API key", Auth),
        ] {
            assert_eq!(
                classify_error(kind, 400, None, &cuerpo(msg)),
                esperado,
                "{msg}"
            );
            // Otro proveedor que cite la misma frase no se desactiva.
            let otro = classify_error(Groq, 400, None, &cuerpo(msg));
            assert_eq!(otro, Invalid(msg.into()), "{msg}");
            assert_eq!(
                classify_error(OpenAi, 429, None, &cuerpo(msg)),
                rl(S),
                "{msg}"
            );
        }
        let por_razon =
            json!({"error": {"message": "x", "details": [{"reason": "API_KEY_INVALID"}]}});
        assert_eq!(
            classify_error(AiStudio, 400, None, &por_razon.to_string()),
            Auth
        );
        assert_eq!(
            classify_error(Groq, 400, None, &por_razon.to_string()),
            Invalid("x".into())
        );
    }

    #[test]
    fn errors_cuerpo_no_json_da_texto_fijo_con_el_estado() {
        let t = texto(classify_error(Groq, 500, None, "<html>secreto</html>"));
        assert!(t.contains("500"));
        assert!(!t.contains("secreto"));
    }
}
