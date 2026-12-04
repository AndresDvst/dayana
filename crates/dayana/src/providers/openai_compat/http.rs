//! Proveedor compatible con OpenAI: la capa HTTP la aporta `providers::http`.

use dayana_common::config::ProviderKind;
use dayana_common::secrets::ApiKey;
use std::future::Future;
use std::pin::Pin;
use tokio_util::sync::CancellationToken;

use super::{build_request, parse_response};
use crate::agent::session::Session;
use crate::providers::http::{key_header, post};
use crate::providers::{AssistantTurn, Provider, ProviderError};

/// Proveedor compatible con OpenAI. `Debug` no muestra la clave (`ApiKey` imprime `***`).
#[derive(Debug)]
pub(crate) struct OpenAiCompat {
    kind: ProviderKind,
    model: String,
    supports_images: bool,
    key: ApiKey,
    /// `base_url` + `/chat/completions`.
    url: String,
    client: reqwest::Client,
}

impl OpenAiCompat {
    pub(crate) fn new(
        kind: ProviderKind,
        model: String,
        supports_images: bool,
        key: ApiKey,
        base_url: &str,
        client: reqwest::Client,
    ) -> Self {
        Self {
            kind,
            model,
            supports_images,
            key,
            url: format!("{}/chat/completions", base_url.trim_end_matches('/')),
            client,
        }
    }
}

impl Provider for OpenAiCompat {
    fn kind(&self) -> ProviderKind {
        self.kind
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
            let body = build_request(session, self.kind, &self.model, self.supports_images)?;
            let request = self.client.post(&self.url);
            // Vertex con clave API estándar la quiere en `x-goog-api-key`, no como Bearer.
            let request = if self.kind == ProviderKind::Vertex {
                request.header("x-goog-api-key", key_header(self.kind, &self.key)?)
            } else {
                request.bearer_auth(self.key.expose())
            };
            let text = post(request.json(&body), self.kind, &self.key, cancel).await?;
            let (turn, prompt_tokens) = parse_response(self.kind, &self.model, &text, &self.key)?;
            if let Some(n) = prompt_tokens {
                tracing::debug!(prompt_tokens = n, "tokens de entrada");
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

    use serde_json::{Value, json};
    use tempfile::TempDir;
    use tokio::net::TcpListener;

    use super::*;
    use crate::agent::{Part, Role};
    use crate::providers::http::{
        MAX_ERROR_BODY, MAX_OK_BODY, MSG_CONNECT, MSG_NETWORK, MSG_TIMEOUT, MSG_TLS, http_client,
        is_timeout,
    };
    use crate::providers::test_server::{Mode, RESP1, reply, serve, session};
    use crate::providers::{Stop, classify_error};

    const KEY: &str = "sk-test-clave-123";
    const MODEL: &str = "gemini-3.6-flash";
    const GROQ_429: &str = include_str!("../../../tests/fixtures/errors/groq_429_tpm.json");
    const OR_403_MODERATION: &str =
        include_str!("../../../tests/fixtures/errors/openrouter_403_moderation.json");
    const LONG: Duration = Duration::from_secs(10);

    fn client(total: Duration, https_only: bool) -> reqwest::Client {
        http_client(Duration::from_secs(2), total, https_only).expect("cliente")
    }

    fn provider_with(kind: ProviderKind, base: &str, client: reqwest::Client) -> OpenAiCompat {
        OpenAiCompat::new(
            kind,
            MODEL.into(),
            false,
            ApiKey::new(KEY.into()),
            base,
            client,
        )
    }

    fn provider(kind: ProviderKind, base: &str, total: Duration) -> OpenAiCompat {
        provider_with(kind, base, client(total, false))
    }

    /// `complete` sin cancelar contra un servidor en `mode`; espera también al servidor para
    /// que un `assert!` suyo no se pierda.
    async fn fail(kind: ProviderKind, mode: Mode) -> ProviderError {
        let dir = TempDir::new().expect("tmp");
        let (_db, s) = session(&dir);
        let (base, srv) = serve(mode).await;
        let err = provider(kind, &base, LONG)
            .complete(&s, &CancellationToken::new())
            .await
            .expect_err("debía salir Err");
        srv.await.expect("servidor");
        err
    }

    /// Comprueba que no llega ninguna conexión a `l` en 50 ms.
    async fn no_connection(l: &TcpListener) {
        let accepted = tokio::time::timeout(Duration::from_millis(50), l.accept()).await;
        assert!(accepted.is_err(), "llegó una conexión");
    }

    fn rate_limited(secs: Option<u64>) -> ProviderError {
        ProviderError::RateLimited {
            retry_after: secs.map(Duration::from_secs),
        }
    }

    #[tokio::test]
    async fn complete_ok_envia_la_peticion_correcta_y_devuelve_la_llamada() {
        let dir = TempDir::new().expect("tmp");
        let (_db, s) = session(&dir);
        let (base, srv) = serve(reply(
            200,
            vec![("content-type", "application/json")],
            RESP1.as_bytes(),
        ))
        .await;
        let p = provider(ProviderKind::AiStudio, &base, LONG);

        let turn = p
            .complete(&s, &CancellationToken::new())
            .await
            .expect("debía salir Ok");

        assert_eq!(turn.stop(), Stop::ToolUse);
        assert!(
            turn.parts()
                .iter()
                .any(|x| matches!(x, Part::ToolCall { name, .. } if name == "get_time")),
            "{:?}",
            turn.parts()
        );
        assert_eq!(turn.native().provider, ProviderKind::AiStudio);

        let got = srv.await.expect("servidor");
        assert_eq!(got.request_line, "POST /chat/completions HTTP/1.1");
        assert_eq!(
            got.header("authorization"),
            Some(format!("Bearer {KEY}").as_str())
        );
        assert_eq!(got.header("content-type"), Some("application/json"));
        let sent: Value = serde_json::from_slice(&got.body).expect("cuerpo JSON");
        let expected = build_request(&s, ProviderKind::AiStudio, MODEL, false).expect("build");
        assert_eq!(sent, expected);
    }

    #[tokio::test]
    async fn new_no_duplica_la_barra_final_de_la_url_base() {
        let dir = TempDir::new().expect("tmp");
        let (_db, s) = session(&dir);
        let (base, srv) = serve(reply(200, vec![], RESP1.as_bytes())).await;
        let p = provider(ProviderKind::AiStudio, &format!("{base}/"), LONG);
        p.complete(&s, &CancellationToken::new()).await.expect("Ok");
        assert_eq!(
            srv.await.expect("srv").request_line,
            "POST /chat/completions HTTP/1.1"
        );
    }

    #[tokio::test]
    async fn complete_429_con_retry_after_es_rate_limited() {
        let err = fail(
            ProviderKind::Groq,
            reply(429, vec![("retry-after", "20")], GROQ_429.as_bytes()),
        )
        .await;
        assert_eq!(err, rate_limited(Some(20)));
    }

    #[tokio::test]
    async fn complete_429_sin_retry_after_o_no_ascii_no_tiene_plazo() {
        for headers in [vec![], vec![("retry-after", "2ñ")]] {
            let err = fail(ProviderKind::Groq, reply(429, headers, GROQ_429.as_bytes())).await;
            assert_eq!(err, rate_limited(None));
        }
    }

    #[tokio::test]
    async fn complete_401_es_auth() {
        let err = fail(
            ProviderKind::Groq,
            reply(401, vec![], b"{\"error\":{\"message\":\"bad key\"}}"),
        )
        .await;
        assert_eq!(err, ProviderError::Auth);
    }

    #[tokio::test]
    async fn cuerpo_de_error_cortado_se_clasifica_por_el_estado() {
        // `content-length: 100` y solo 10 bytes: la lectura del cuerpo falla a medias.
        let cases = [
            (
                &b"HTTP/1.1 401 X\r\ncontent-length: 100\r\n\r\n{\"error\":\""[..],
                ProviderError::Auth,
            ),
            (
                &b"HTTP/1.1 429 X\r\ncontent-length: 100\r\nretry-after: 20\r\n\r\n{\"error\":\""[..],
                rate_limited(Some(20)),
            ),
        ];
        for (raw, expected) in cases {
            let err = fail(ProviderKind::Groq, Mode::Raw(raw.to_vec())).await;
            assert_eq!(err, expected);
        }
    }

    #[tokio::test]
    async fn complete_500_con_el_mensaje_tras_el_tope_no_lo_lee() {
        // serde_json ordena las claves; el orden se fija a mano para que `error` quede detrás.
        let body = format!(
            r#"{{"relleno":"{}","error":{{"message":"MENSAJE-TRAS-EL-TOPE"}}}}"#,
            "x".repeat(MAX_ERROR_BODY)
        );
        assert!(body.find("MENSAJE").expect("mensaje") > MAX_ERROR_BODY);
        // Control: entero, el mensaje sí saldría.
        let whole = classify_error(ProviderKind::Groq, 500, None, &body);
        assert!(
            format!("{whole:?}").contains("MENSAJE-TRAS-EL-TOPE"),
            "{whole:?}"
        );

        let err = fail(ProviderKind::Groq, reply(500, vec![], body.as_bytes())).await;

        match err {
            ProviderError::Transient(t) => assert!(!t.contains("MENSAJE"), "{t}"),
            otro => panic!("se esperaba Transient, salió {otro:?}"),
        }
    }

    #[tokio::test]
    async fn complete_400_que_repite_la_clave_no_la_muestra() {
        let body =
            json!({"error": {"message": format!("la clave {KEY} no vale para este modelo")}})
                .to_string();

        let err = fail(ProviderKind::Groq, reply(400, vec![], body.as_bytes())).await;

        match err {
            ProviderError::Invalid(t) => {
                assert!(!t.contains(KEY) && t.contains("***"), "{t}");
            }
            otro => panic!("se esperaba Invalid, salió {otro:?}"),
        }
    }

    #[tokio::test]
    async fn complete_con_clave_vacia_no_enmascara_el_mensaje() {
        let dir = TempDir::new().expect("tmp");
        let (_db, s) = session(&dir);
        let (base, srv) = serve(reply(400, vec![], b"{\"error\":{\"message\":\"hola\"}}")).await;
        let p = OpenAiCompat::new(
            ProviderKind::Groq,
            MODEL.into(),
            false,
            ApiKey::new(String::new()),
            &base,
            client(LONG, false),
        );

        let err = p
            .complete(&s, &CancellationToken::new())
            .await
            .expect_err("Err");

        // Sin el guard, `replace("", "***")` intercalaría `***` entre cada carácter.
        assert_eq!(err, ProviderError::Invalid("hola".into()));
        srv.await.expect("servidor");
    }

    #[tokio::test]
    async fn complete_el_kind_llega_a_la_clasificacion() {
        let moderation = || reply(403, vec![], OR_403_MODERATION.as_bytes());
        assert_eq!(
            fail(ProviderKind::OpenRouter, moderation()).await,
            ProviderError::Invalid("contenido rechazado por moderación".into())
        );
        assert_eq!(
            fail(ProviderKind::Groq, moderation()).await,
            ProviderError::Auth
        );
    }

    #[tokio::test]
    async fn complete_no_sigue_redirecciones() {
        let other = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let raw = format!(
            "HTTP/1.1 302 X\r\nlocation: http://{}/chat/completions\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
            other.local_addr().expect("addr")
        );

        let err = fail(ProviderKind::Groq, Mode::Raw(raw.into_bytes())).await;

        assert!(matches!(err, ProviderError::Invalid(_)), "{err:?}");
        no_connection(&other).await;
    }

    #[tokio::test]
    async fn https_only_rechaza_http_sin_conectar() {
        let dir = TempDir::new().expect("tmp");
        let (_db, s) = session(&dir);
        let l = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let base = format!("http://{}", l.local_addr().expect("addr"));
        let p = provider_with(ProviderKind::Groq, &base, client(LONG, true));

        let err = p
            .complete(&s, &CancellationToken::new())
            .await
            .expect_err("Err");

        assert_eq!(err, ProviderError::Transient(MSG_NETWORK.into()));
        no_connection(&l).await;
    }

    #[tokio::test]
    async fn complete_cancelado_durante_la_espera_devuelve_cancelled_pronto() {
        let dir = TempDir::new().expect("tmp");
        let (_db, s) = session(&dir);
        let (base, srv) = serve(Mode::Hang).await;
        let p = provider(ProviderKind::Groq, &base, LONG);
        let cancel = CancellationToken::new();
        let c2 = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            c2.cancel();
        });

        let t = Instant::now();
        let err = p.complete(&s, &cancel).await.expect_err("Err");

        assert_eq!(err, ProviderError::Cancelled);
        assert!(
            t.elapsed() < Duration::from_secs(3),
            "tardó {:?}",
            t.elapsed()
        );
        srv.await.expect("servidor");
    }

    #[tokio::test]
    async fn complete_cancelado_durante_la_lectura_del_cuerpo_devuelve_cancelled_pronto() {
        let dir = TempDir::new().expect("tmp");
        let (_db, s) = session(&dir);
        // Cabeceras y el principio del cuerpo; el resto no llega nunca.
        let (base, srv) = serve(Mode::RawThenHang(
            b"HTTP/1.1 200 X\r\ncontent-length: 100000\r\n\r\n{\"choices\":".to_vec(),
        ))
        .await;
        let p = provider(ProviderKind::Groq, &base, LONG);
        let cancel = CancellationToken::new();
        let c2 = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            c2.cancel();
        });

        let t = Instant::now();
        let err = p.complete(&s, &cancel).await.expect_err("Err");

        assert_eq!(err, ProviderError::Cancelled);
        assert!(
            t.elapsed() < Duration::from_secs(3),
            "tardó {:?}",
            t.elapsed()
        );
        srv.await.expect("servidor");
    }

    #[tokio::test]
    async fn complete_ya_cancelado_no_llega_a_conectar() {
        let dir = TempDir::new().expect("tmp");
        let (_db, s) = session(&dir);
        let l = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let base = format!("http://{}", l.local_addr().expect("addr"));
        let p = provider(ProviderKind::Groq, &base, LONG);
        let cancel = CancellationToken::new();
        cancel.cancel();

        // Sin `biased`, `select!` sondea las ramas en orden aleatorio: una sola llamada solo
        // conectaría a veces; con 20, casi seguro alguna.
        for _ in 0..20 {
            let err = p.complete(&s, &cancel).await.expect_err("Err");
            assert_eq!(err, ProviderError::Cancelled);
        }
        no_connection(&l).await;
    }

    #[tokio::test]
    async fn complete_tiempo_total_agotado_es_transient_con_texto_fijo_sin_url() {
        let dir = TempDir::new().expect("tmp");
        let (_db, s) = session(&dir);
        let (base, srv) = serve(Mode::Hang).await;
        let p = provider(ProviderKind::Groq, &base, Duration::from_millis(200));

        let err = p
            .complete(&s, &CancellationToken::new())
            .await
            .expect_err("Err");

        assert_eq!(err, ProviderError::Transient(MSG_TIMEOUT.into()));
        // M12: el enrutador lo reconoce como plazo agotado; otro fallo de red no.
        assert!(is_timeout(&err));
        assert!(!is_timeout(&ProviderError::Transient(MSG_NETWORK.into())));
        let shown = format!("{err} {err:?}");
        assert!(
            !shown.contains("127.0.0.1") && !shown.contains(KEY),
            "{shown}"
        );
        srv.await.expect("servidor");
    }

    #[tokio::test]
    async fn complete_conexion_rechazada_es_transient_sin_url_ni_clave() {
        let dir = TempDir::new().expect("tmp");
        let (_db, s) = session(&dir);
        // Puerto 1 (tcpmux): reservado y sin servicio; no choca con otras pruebas en paralelo.
        let p = provider(ProviderKind::Groq, "http://127.0.0.1:1", LONG);

        let err = p
            .complete(&s, &CancellationToken::new())
            .await
            .expect_err("Err");

        assert_eq!(err, ProviderError::Transient(MSG_CONNECT.into()));
        let shown = format!("{err} {err:?}");
        assert!(
            !shown.contains("127.0.0.1") && !shown.contains(KEY),
            "{shown}"
        );
    }

    #[tokio::test]
    async fn complete_https_contra_un_servidor_sin_tls_es_fallo_de_tls() {
        let dir = TempDir::new().expect("tmp");
        let (_db, s) = session(&dir);
        let (base, srv) = serve(Mode::Greeting(b"HTTP/1.1 400 Bad Request\r\n\r\n".to_vec())).await;
        let base = base.replacen("http://", "https://", 1);
        let p = provider(ProviderKind::Groq, &base, LONG);

        let err = p
            .complete(&s, &CancellationToken::new())
            .await
            .expect_err("Err");

        assert_eq!(err, ProviderError::Transient(MSG_TLS.into()));
        srv.await.expect("servidor");
    }

    #[tokio::test]
    async fn complete_2xx_que_no_es_json_es_error_sin_panico() {
        let err = fail(ProviderKind::Groq, reply(200, vec![], b"<html>hola</html>")).await;
        assert!(matches!(err, ProviderError::Invalid(_)), "{err:?}");
    }

    #[tokio::test]
    async fn complete_2xx_con_cuerpo_cortado_es_transient() {
        // En 2xx no hay estado que mande: un cuerpo a medias no se puede leer.
        let raw = b"HTTP/1.1 200 X\r\ncontent-length: 100\r\n\r\n{\"choices\":";
        let err = fail(ProviderKind::Groq, Mode::Raw(raw.to_vec())).await;
        assert_eq!(err, ProviderError::Transient(MSG_NETWORK.into()));
    }

    #[tokio::test]
    async fn complete_2xx_que_no_es_utf8_es_invalid() {
        let err = fail(ProviderKind::Groq, reply(200, vec![], &[0xFF, 0xFE])).await;
        assert_eq!(
            err,
            ProviderError::Invalid("la respuesta no es UTF-8".into())
        );
    }

    #[tokio::test]
    async fn complete_2xx_json_valido_mayor_que_el_tope_es_invalid() {
        // Espacios delante: sigue siendo JSON válido y, sin tope, se leería bien.
        let body = format!("{}{RESP1}", " ".repeat(MAX_OK_BODY));
        assert!(
            parse_response(
                ProviderKind::AiStudio,
                MODEL,
                &body,
                &ApiKey::new(KEY.into())
            )
            .is_ok()
        );

        let err = fail(ProviderKind::AiStudio, reply(200, vec![], body.as_bytes())).await;

        assert_eq!(
            err,
            ProviderError::Invalid("respuesta demasiado grande".into())
        );
    }

    /// PROV-200: `complete` con clave `key` contra un 200 con `body`; devuelve el error mostrado.
    async fn error_200_shown(key: &str, body: &[u8]) -> String {
        let dir = TempDir::new().expect("tmp");
        let (_db, s) = session(&dir);
        let (base, srv) = serve(reply(200, vec![], body)).await;
        let p = OpenAiCompat::new(
            ProviderKind::Groq,
            MODEL.into(),
            false,
            ApiKey::new(key.into()),
            &base,
            client(LONG, false),
        );
        let err = p
            .complete(&s, &CancellationToken::new())
            .await
            .expect_err("debía salir Err");
        srv.await.expect("servidor");
        format!("{err} {err:?}")
    }

    // PROV-200: el error de un 200 con `code` pasa por `classify_error` con el cuerpo crudo.
    #[tokio::test]
    async fn complete_2xx_con_error_y_code_no_muestra_la_clave() {
        let shown = error_200_shown(
            KEY,
            br#"{"error":{"code":400,"message":"la clave sk-test-clave-123 no vale"}}"#,
        )
        .await;
        assert!(!shown.contains("clave-123"), "{shown}");
        assert!(shown.contains("***"), "{shown}");
    }

    // PROV-200: JSON escribe `/` como `\/`; el texto crudo no casa con la clave.
    #[tokio::test]
    async fn complete_2xx_con_error_oculta_la_clave_con_barra_escapada() {
        let shown = error_200_shown(
            "sk-test/clave-123",
            br#"{"error":{"code":400,"message":"la clave sk-test\/clave-123 no vale"}}"#,
        )
        .await;
        assert!(!shown.contains("clave-123"), "{shown}");
    }

    // PROV-200: una letra escrita como `\u0073` tampoco casa en crudo.
    #[tokio::test]
    async fn complete_2xx_con_error_oculta_la_clave_con_escape_unicode() {
        // Raw string: el cuerpo lleva los 6 bytes `\u0073`, no una `s` ya resuelta.
        let body: &[u8] =
            br#"{"error":{"code":400,"message":"la clave \u0073k-test-clave-123 no vale"}}"#;
        // Guarda: si el cuerpo pierde el escape o lleva la clave en claro, la prueba no prueba nada.
        let text = std::str::from_utf8(body).expect("utf8");
        assert!(text.contains(r"\u0073"), "el cuerpo debe llevar el escape");
        assert!(
            !text.contains(KEY),
            "el cuerpo no debe llevar la clave en claro"
        );
        let shown = error_200_shown(KEY, body).await;
        assert!(!shown.contains("clave-123"), "{shown}");
    }

    // PROV-200: rama sin `code` (`clean(m)`).
    #[tokio::test]
    async fn complete_2xx_con_error_sin_code_no_muestra_la_clave() {
        let shown = error_200_shown(
            KEY,
            br#"{"error":{"message":"la clave sk-test-clave-123 no vale"}}"#,
        )
        .await;
        assert!(!shown.contains("clave-123"), "{shown}");
        assert!(shown.contains("***"), "{shown}");
    }

    // PROV-200: sin `code`, un `message` que es JSON válido no se reserializa (serde quitaría
    // los espacios); solo se tapa la clave.
    #[tokio::test]
    async fn complete_2xx_con_error_sin_code_conserva_un_mensaje_con_forma_json() {
        let shown = error_200_shown(
            KEY,
            br#"{"error":{"message":"{\"a\": 1, \"k\": \"sk-test-clave-123\"}"}}"#,
        )
        .await;
        assert!(!shown.contains("clave-123"), "{shown}");
        assert!(shown.contains(r#"{"a": 1, "k": "***"}"#), "{shown}");
    }

    // PROV-200: rama sin `code` con la clave escapada.
    #[tokio::test]
    async fn complete_2xx_con_error_sin_code_oculta_la_clave_escapada() {
        let shown = error_200_shown(
            "sk-test/clave-123",
            br#"{"error":{"message":"la clave sk-test\/clave-123 no vale"}}"#,
        )
        .await;
        assert!(!shown.contains("clave-123"), "{shown}");
    }

    // PROV-200, control: sin la clave en el cuerpo, el mensaje se conserva en las dos ramas.
    #[tokio::test]
    async fn complete_2xx_con_error_sin_la_clave_conserva_el_mensaje() {
        let con_code = error_200_shown(
            KEY,
            br#"{"error":{"code":400,"message":"modelo inexistente"}}"#,
        )
        .await;
        assert!(con_code.contains("modelo inexistente"), "{con_code}");
        let sin_code = error_200_shown(KEY, br#"{"error":{"message":"modelo inexistente"}}"#).await;
        assert!(sin_code.contains("modelo inexistente"), "{sin_code}");
    }

    // PROV-200, control: un 200 correcto no se toca; `Native.raw` es el `message` tal cual
    // (CLAUDE.md §9), también si el contenido menciona la clave.
    #[tokio::test]
    async fn complete_2xx_correcto_conserva_native_raw_sin_cambios() {
        // Raw string: el cuerpo lleva los bytes `\/` tal cual, no una `/` ya resuelta.
        let body: &[u8] = br#"{"choices":[{"index":0,"finish_reason":"stop","message":{"role":"assistant","content":"tu clave es sk-test-clave-123 en https:\/\/ejemplo.test"}}]}"#;
        let text = std::str::from_utf8(body).expect("utf8");
        assert!(text.contains(KEY), "el cuerpo debe llevar la clave");
        assert!(text.contains(r"\/"), "el cuerpo debe llevar el escape");
        let dir = TempDir::new().expect("tmp");
        let (_db, s) = session(&dir);
        let (base, srv) = serve(reply(200, vec![], body)).await;
        let turn = provider(ProviderKind::AiStudio, &base, LONG)
            .complete(&s, &CancellationToken::new())
            .await
            .expect("Ok");
        srv.await.expect("servidor");

        let v: Value = serde_json::from_str(text).expect("cuerpo");
        assert_eq!(turn.native().raw, v["choices"][0]["message"]);
        let content = turn.native().raw["content"].as_str().expect("content");
        assert!(content.contains(KEY), "{content}");
        assert!(!content.contains("***"), "{content}");
    }

    // AR-04 (H1, no regresión): DeepSeek devuelve `reasoning_content` junto a `tool_calls`; el
    // mensaje se guarda en el nativo y se reenvía tal cual al mismo proveedor y modelo.
    #[tokio::test]
    async fn reasoning_content_con_tool_calls_se_reenvia_tal_cual_al_mismo_modelo() {
        let body = br#"{"choices":[{"index":0,"finish_reason":"tool_calls","message":{"role":"assistant","content":"","reasoning_content":"El usuario quiere una nota.","tool_calls":[{"id":"call_1","type":"function","function":{"name":"notes","arguments":"{\"action\":\"add\",\"title\":\"comprar pan\"}"}}]}}]}"#;
        let dir = TempDir::new().expect("tmp");
        let (db, mut s) = session(&dir);
        let (base, srv) = serve(reply(200, vec![], body)).await;
        let turn = provider(ProviderKind::Vertex, &base, LONG)
            .complete(&s, &CancellationToken::new())
            .await
            .expect("Ok");
        srv.await.expect("servidor");
        let raw = turn.native().raw.clone();
        assert_eq!(raw["reasoning_content"], "El usuario quiere una nota.");

        s.push(
            &db,
            Role::Assistant,
            turn.parts().to_vec(),
            Some(turn.native().clone()),
            "2026-11-04T10:00:01Z",
        )
        .expect("turno del asistente");
        s.push(
            &db,
            Role::Tool,
            vec![Part::ToolResult {
                call_id: "call_1".into(),
                content: "nota guardada (#1)".into(),
                is_error: false,
            }],
            None,
            "2026-11-04T10:00:02Z",
        )
        .expect("resultado");
        let (base, srv) = serve(reply(200, vec![], RESP1.as_bytes())).await;
        provider(ProviderKind::Vertex, &base, LONG)
            .complete(&s, &CancellationToken::new())
            .await
            .expect("Ok");
        let sent: Value = serde_json::from_slice(&srv.await.expect("servidor").body).expect("JSON");
        let assistant: Vec<&Value> = sent["messages"]
            .as_array()
            .expect("messages")
            .iter()
            .filter(|m| m["role"] == "assistant")
            .collect();
        assert_eq!(assistant, vec![&raw], "{sent}");
    }

    /// Un Vertex con clave `key` contra un servidor local; devuelve lo recibido.
    async fn vertex_request(key: &str) -> crate::providers::test_server::Captured {
        let dir = TempDir::new().expect("tmp");
        let (_db, s) = session(&dir);
        let (base, srv) = serve(reply(200, vec![], RESP1.as_bytes())).await;
        let p = OpenAiCompat::new(
            ProviderKind::Vertex,
            MODEL.into(),
            false,
            ApiKey::new(key.into()),
            &base,
            client(LONG, false),
        );
        p.complete(&s, &CancellationToken::new())
            .await
            .expect("complete");
        srv.await.expect("servidor")
    }

    #[tokio::test]
    async fn vertex_envia_x_goog_api_key_y_no_authorization() {
        let got = vertex_request(KEY).await;
        assert_eq!(got.request_line, "POST /chat/completions HTTP/1.1");
        assert_eq!(got.header("x-goog-api-key"), Some(KEY));
        assert_eq!(got.header("authorization"), None);
    }

    #[tokio::test]
    async fn los_demas_kinds_siguen_enviando_bearer_y_no_x_goog_api_key() {
        let dir = TempDir::new().expect("tmp");
        let (_db, s) = session(&dir);
        let (base, srv) = serve(reply(200, vec![], RESP1.as_bytes())).await;
        provider(ProviderKind::Groq, &base, LONG)
            .complete(&s, &CancellationToken::new())
            .await
            .expect("complete");
        let got = srv.await.expect("servidor");
        assert_eq!(
            got.header("authorization"),
            Some(format!("Bearer {KEY}").as_str())
        );
        assert_eq!(got.header("x-goog-api-key"), None);
    }

    #[tokio::test]
    async fn vertex_con_clave_que_no_vale_como_cabecera_es_auth_sin_conectar_ni_filtrarla() {
        const BAD: &str = "clave-mala\nsecreta";
        let dir = TempDir::new().expect("tmp");
        let (_db, s) = session(&dir);
        let l = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let base = format!("http://{}", l.local_addr().expect("addr"));
        let p = OpenAiCompat::new(
            ProviderKind::Vertex,
            MODEL.into(),
            false,
            ApiKey::new(BAD.into()),
            &base,
            client(LONG, false),
        );

        let err = p
            .complete(&s, &CancellationToken::new())
            .await
            .expect_err("Err");

        assert_eq!(err, ProviderError::Auth);
        let shown = format!("{err} {err:?}");
        assert!(
            !shown.contains("clave-mala") && !shown.contains("secreta"),
            "{shown}"
        );
        no_connection(&l).await;
    }

    #[tokio::test]
    async fn vertex_401_es_auth_sin_la_clave_en_el_error() {
        let body = json!({"error": {"message": format!("API key {KEY} not valid")}}).to_string();
        let err = fail(ProviderKind::Vertex, reply(401, vec![], body.as_bytes())).await;
        assert_eq!(err, ProviderError::Auth);
        let shown = format!("{err} {err:?}");
        assert!(!shown.contains(KEY), "{shown}");
    }

    #[test]
    fn debug_no_muestra_la_clave() {
        let p = provider_sin_red();
        let shown = format!("{p:?}");
        assert!(!shown.contains(KEY), "{shown}");
        assert!(shown.contains("***"), "{shown}");
    }

    fn provider_sin_red() -> OpenAiCompat {
        OpenAiCompat::new(
            ProviderKind::Groq,
            MODEL.into(),
            true,
            ApiKey::new(KEY.into()),
            "http://127.0.0.1:1",
            client(LONG, false),
        )
    }

    #[test]
    fn getters_devuelven_lo_configurado() {
        let p = provider_sin_red();
        assert_eq!(
            (p.kind(), p.model(), p.supports_images()),
            (ProviderKind::Groq, MODEL, true)
        );
    }
}
