//! Capa HTTP fina de los adaptadores (arquitectura §6.1–6.3, F1-U05b): [`post`] la comparten el
//! compatible con OpenAI y el de Anthropic. Todo lo demás (cuerpo, lectura, clasificación) ya
//! está hecho en funciones puras.

use std::error::Error as _;
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::time::Duration;

use dayana_common::config::ProviderKind;
use dayana_common::secrets::ApiKey;
use reqwest::header::{HeaderValue, RETRY_AFTER};
use reqwest::redirect::Policy;
use tokio_util::sync::CancellationToken;

use super::super::{AssistantTurn, Provider, ProviderError, classify_error};
use super::{build_request, invalid, parse_response};
use crate::agent::session::Session;

/// Tiempo máximo para conectar.
pub(crate) const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Tiempo máximo de toda la petición.
pub(crate) const TOTAL_TIMEOUT: Duration = Duration::from_secs(60);
/// Una conexión ociosa más tiempo que esto se cierra: en reposo no quedan sockets abiertos (CC-01).
const POOL_IDLE_TIMEOUT: Duration = Duration::from_secs(30);
/// Tope de cuerpo leído de una respuesta de error.
const MAX_ERROR_BODY: usize = 64 * 1024;
/// Tope de cuerpo leído de una respuesta 2xx.
const MAX_OK_BODY: usize = 4 * 1024 * 1024;

// Textos fijos de los fallos de red: el `Display` de reqwest puede llevar la URL.
const MSG_TIMEOUT: &str = "tiempo de espera agotado";
const MSG_CONNECT: &str = "no se pudo conectar con el proveedor";
const MSG_TLS: &str = "fallo de TLS o de certificado";
const MSG_NETWORK: &str = "error de red";

/// Cliente HTTP compartido por todos los adaptadores. `https_only` solo es `false` en las
/// pruebas, que hablan en claro con un servidor local.
pub(crate) fn http_client(
    connect: Duration,
    total: Duration,
    https_only: bool,
) -> Result<reqwest::Client, reqwest::Error> {
    reqwest::Client::builder()
        .connect_timeout(connect)
        .timeout(total)
        // Un endpoint de API no redirige: seguir una 3xx llevaría la petición a otro sitio.
        .redirect(Policy::none())
        // Pocas peticiones de un solo usuario: basta una conexión ociosa por host.
        .pool_max_idle_per_host(1)
        .pool_idle_timeout(POOL_IDLE_TIMEOUT)
        .https_only(https_only)
        .build()
}

/// El error y sus causas, sin la URL, para los registros. Nunca va en un `ProviderError`.
pub(crate) fn error_chain(e: reqwest::Error) -> String {
    let e = e.without_url();
    let mut text = e.to_string();
    let mut cause = e.source();
    while let Some(c) = cause {
        text.push_str(": ");
        text.push_str(&c.to_string());
        cause = c.source();
    }
    text
}

/// La clave como valor de cabecera marcado como sensible, para las que no van como Bearer.
/// Una clave que no vale como cabecera no puede autenticar: `Auth` sin conectar. El error de
/// `from_str` no lleva el valor, y se descarta igualmente.
pub(crate) fn key_header(kind: ProviderKind, key: &ApiKey) -> Result<HeaderValue, ProviderError> {
    let mut value = HeaderValue::from_str(key.expose()).map_err(|_| {
        tracing::warn!(
            proveedor = kind.name(),
            "la clave tiene caracteres que no valen en una cabecera"
        );
        ProviderError::Auth
    })?;
    value.set_sensitive(true);
    Ok(value)
}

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

/// Envía `request` (ya con su URL, su autenticación y su cuerpo) y devuelve el cuerpo 2xx como
/// texto. Un estado de error se clasifica con `kind`, con `key` tapada en el texto. Si `cancel`
/// se activa devuelve `Cancelled`; con el token ya activado no se llega a enviar nada.
pub(crate) async fn post(
    request: reqwest::RequestBuilder,
    kind: ProviderKind,
    key: &ApiKey,
    cancel: &CancellationToken,
) -> Result<String, ProviderError> {
    tokio::select! {
        biased;
        () = cancel.cancelled() => Err(ProviderError::Cancelled),
        result = send(request, kind, key) => result,
    }
}

/// Envía la petición y lee la respuesta con tope de tamaño.
async fn send(
    request: reqwest::RequestBuilder,
    kind: ProviderKind,
    key: &ApiKey,
) -> Result<String, ProviderError> {
    let mut resp = request.send().await.map_err(network)?;
    let status = resp.status();
    let mut bytes = Vec::new();
    if !status.is_success() {
        // Una cabecera que no es ASCII visible no da un plazo fiable: cuenta como ausente.
        // shortcut: un retry-after con fecha HTTP también se descarta (classify_error solo
        // lee segundos); interpretarlo si algún proveedor lo manda así.
        let retry_after = match resp.headers().get(RETRY_AFTER).map(|v| v.to_str()) {
            Some(Ok(v)) => {
                if v.trim().parse::<u64>().is_err() {
                    // `to_str` solo acepta ASCII visible: el valor es seguro para el registro.
                    tracing::debug!(valor = v, "retry-after que no son segundos: se ignora");
                }
                Some(v.to_owned())
            }
            Some(Err(_)) => {
                tracing::debug!("retry-after que no es ASCII visible: se ignora");
                None
            }
            None => None,
        };
        // El estado ya llegó y es lo que manda: un cuerpo cortado se clasifica con lo leído.
        if let Err(e) = read_capped(&mut resp, MAX_ERROR_BODY, &mut bytes).await {
            tracing::warn!(fallo = %e, estado = status.as_u16(), "cuerpo de error cortado");
        }
        let mut text = String::from_utf8_lossy(&bytes).into_owned();
        // Algunos proveedores repiten la clave en el mensaje de un 400.
        // shortcut: sustitución textual sobre el JSON crudo: no ve una clave con `"`, `\`,
        // `/` o no ASCII escapados, un cuerpo cortado a mitad de la clave deja un prefijo y
        // una clave muy corta tapa también texto ajeno (se acepta: la seguridad va antes que
        // la clasificación). Mejorarlo si llegan claves con esos caracteres o al recortar el
        // mensaje en classify_error.
        let key = key.expose();
        if !key.is_empty() {
            text = text.replace(key, "***");
        }
        return Err(classify_error(
            kind,
            status.as_u16(),
            retry_after.as_deref(),
            &text,
        ));
    }
    if read_capped(&mut resp, MAX_OK_BODY, &mut bytes).await? {
        return Err(invalid("respuesta demasiado grande"));
    }
    String::from_utf8(bytes).map_err(|_| invalid("la respuesta no es UTF-8"))
}

/// Añade el cuerpo a `body` hasta `limit` bytes y dice si quedaba más. Si la lectura falla,
/// `body` conserva lo leído hasta el corte.
async fn read_capped(
    resp: &mut reqwest::Response,
    limit: usize,
    body: &mut Vec<u8>,
) -> Result<bool, ProviderError> {
    while let Some(chunk) = resp.chunk().await.map_err(network)? {
        let room = limit.saturating_sub(body.len());
        if chunk.len() > room {
            body.extend_from_slice(&chunk[..room]);
            return Ok(true);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(false)
}

/// Texto fijo por clase; la causa completa (sin URL) solo va al registro.
fn network(e: reqwest::Error) -> ProviderError {
    let (timeout, connect, invalid_data) = (e.is_timeout(), e.is_connect(), invalid_data(&e));
    let chain = error_chain(e);
    tracing::warn!(causa = %chain, "fallo de red con el proveedor");
    let text = if timeout {
        MSG_TIMEOUT
    } else if connect && (invalid_data || is_tls(&chain)) {
        MSG_TLS
    } else if connect {
        MSG_CONNECT
    } else {
        MSG_NETWORK
    };
    ProviderError::Transient(text.into())
}

/// Algún `io::Error` de la cadena es `InvalidData`: así envuelve tokio-rustls los fallos de
/// TLS, cuyo texto ("received corrupt message…") no siempre nombra TLS.
fn invalid_data(e: &reqwest::Error) -> bool {
    std::iter::successors(e.source(), |&c| match c.downcast_ref::<io::Error>() {
        // `io::Error::source` se salta el error envuelto (y aquí va un `io::Error` dentro de
        // otro): se baja por `get_ref`.
        Some(io) => io
            .get_ref()
            .map(|inner| inner as &(dyn std::error::Error + 'static)),
        None => c.source(),
    })
    .any(|c| {
        c.downcast_ref::<io::Error>()
            .is_some_and(|io| io.kind() == io::ErrorKind::InvalidData)
    })
}

/// La cadena de causas habla de TLS o de certificados ("rustls" ya contiene "tls").
fn is_tls(chain: &str) -> bool {
    let lower = chain.to_lowercase();
    lower.contains("tls") || lower.contains("certificate")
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
            let (turn, prompt_tokens) = parse_response(self.kind, &self.model, &text)?;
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

    use std::time::Instant;

    use serde_json::{Value, json};
    use tempfile::TempDir;
    use tokio::net::TcpListener;

    use super::*;
    use crate::agent::Part;
    use crate::providers::Stop;
    use crate::providers::openai_compat::test_server::{Mode, RESP1, reply, serve, session};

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

    #[test]
    fn constantes_de_tiempo_y_de_tamano() {
        assert_eq!(CONNECT_TIMEOUT, Duration::from_secs(10));
        assert_eq!(TOTAL_TIMEOUT, Duration::from_secs(60));
        assert_eq!(MAX_ERROR_BODY, 64 * 1024);
        assert_eq!(MAX_OK_BODY, 4 * 1024 * 1024);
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

    #[test]
    fn is_tls_reconoce_fallos_de_tls_y_de_certificado() {
        assert!(is_tls("invalid peer certificate: UnknownIssuer"));
        assert!(is_tls("received fatal alert: HandshakeFailure (rustls)"));
        assert!(is_tls("TLS handshake eof"));
        assert!(!is_tls(
            "tcp connect error: Connection refused (os error 111)"
        ));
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
        assert!(parse_response(ProviderKind::AiStudio, MODEL, &body).is_ok());

        let err = fail(ProviderKind::AiStudio, reply(200, vec![], body.as_bytes())).await;

        assert_eq!(
            err,
            ProviderError::Invalid("respuesta demasiado grande".into())
        );
    }

    /// `read_capped` sobre un GET al servidor de prueba que devuelve `body`.
    async fn capped(body: &[u8], limit: usize) -> (Vec<u8>, bool) {
        let (base, srv) = serve(reply(200, vec![], body)).await;
        let mut resp = client(LONG, false).get(&base).send().await.expect("GET");
        let mut got = Vec::new();
        let truncated = read_capped(&mut resp, limit, &mut got).await.expect("leer");
        drop(resp);
        srv.await.expect("servidor");
        (got, truncated)
    }

    #[tokio::test]
    async fn read_capped_corta_en_el_limite() {
        assert_eq!(
            capped(b"0123456789", 10).await,
            (b"0123456789".to_vec(), false)
        );
        assert_eq!(
            capped(b"0123456789A", 10).await,
            (b"0123456789".to_vec(), true)
        );
    }

    /// Un Vertex con clave `key` contra un servidor local; devuelve lo recibido.
    async fn vertex_request(key: &str) -> crate::providers::openai_compat::test_server::Captured {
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
    fn key_header_marca_la_clave_como_sensible() {
        let v = key_header(ProviderKind::Vertex, &ApiKey::new(KEY.into())).expect("cabecera");
        assert!(v.is_sensitive());
        assert_eq!(v.to_str().expect("ascii"), KEY);
        assert!(!format!("{v:?}").contains(KEY));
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
