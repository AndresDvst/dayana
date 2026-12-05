//! Capa HTTP fina que comparten los adaptadores (arquitectura §6.1–6.3, F1-U05b): [`post`] la usan
//! el compatible con OpenAI y el de Anthropic. Todo lo demás (cuerpo, lectura, clasificación) ya
//! está hecho en funciones puras.

use std::error::Error as _;
use std::io;
use std::time::Duration;

use dayana_common::config::ProviderKind;
use dayana_common::secrets::ApiKey;
use reqwest::header::{HeaderValue, RETRY_AFTER};
use reqwest::redirect::Policy;
use tokio_util::sync::CancellationToken;

use super::convert::invalid;
use super::{ProviderError, classify_error};

/// Tiempo máximo para conectar.
pub(crate) const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Tiempo máximo de toda la petición. M12: en la prueba real del PC NVIDIA agotaba 60 s; con 25 s
/// contesta antes el siguiente proveedor.
// shortcut: una respuesta larga legítima (mucho código, sin streaming) puede pasar de 25 s y caer al siguiente proveedor; medirlo en el uso real y subirlo, o pasar a streaming, si pasa a menudo
pub(crate) const TOTAL_TIMEOUT: Duration = Duration::from_secs(25);
/// Plazo total de una petición a Anthropic, que sustituye a `TOTAL_TIMEOUT` en cada petición:
/// sin streaming, hasta `MAX_TOKENS` con thinking no cabe en 25 s.
pub(crate) const ANTHROPIC_TIMEOUT: Duration = Duration::from_secs(60);
/// Techo del cliente de la transcripción remota (el plazo de cada petición lo pone cada
/// transcriptor): el valor de antes de M12, para no cortar un audio largo de Meet.
#[cfg(any(target_os = "linux", windows, test))]
pub(crate) const STT_TIMEOUT: Duration = Duration::from_secs(60);
/// Plazo de cada petición al modelo en un turno, la de resumir incluida: caben 3 posiciones
/// colgadas hasta `TOTAL_TIMEOUT` y un reintento (3 × 25 s + 2 s ≤ 80 s; el enrutador no reintenta
/// un fallo lento). Esperar una aprobación o un comando no lo gasta: tienen sus propios plazos. El
/// cliente ya no tiene plazo (ADR-20): lo cancelan `Cancel()`, la desconexión y SIGTERM.
// shortcut: con Anthropic en la cadena (60 s) y una sola posición más colgada, 60 + 25 > 80 s: la
// siguiente puede no llegar a probarse; calcular el plazo del turno con el de cada posición si se
// configura Anthropic junto a otro proveedor.
pub const TURN_BUDGET: Duration = Duration::from_secs(80);
/// Una conexión ociosa más tiempo que esto se cierra: en reposo no quedan sockets abiertos (CC-01).
const POOL_IDLE_TIMEOUT: Duration = Duration::from_secs(30);
/// Tope de cuerpo leído de una respuesta de error.
pub(super) const MAX_ERROR_BODY: usize = 64 * 1024;
/// Tope de cuerpo leído de una respuesta 2xx.
pub(crate) const MAX_OK_BODY: usize = 4 * 1024 * 1024;

// Textos fijos de los fallos de red: el `Display` de reqwest puede llevar la URL.
pub(crate) const MSG_TIMEOUT: &str = "tiempo de espera agotado";
pub(super) const MSG_CONNECT: &str = "no se pudo conectar con el proveedor";
pub(super) const MSG_TLS: &str = "fallo de TLS o de certificado";
pub(super) const MSG_NETWORK: &str = "error de red";

/// Cliente HTTP compartido por todos los adaptadores. `https_only` solo es `false` en las
/// pruebas, que hablan en claro con un servidor local.
pub(crate) fn http_client(
    connect: Duration,
    total: Duration,
    https_only: bool,
) -> Result<reqwest::Client, reqwest::Error> {
    client_builder(connect, total, https_only).build()
}

/// La configuración de [`http_client`], para quien necesita añadirle algo (el gRPC de Riva).
pub(crate) fn client_builder(
    connect: Duration,
    total: Duration,
    https_only: bool,
) -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .connect_timeout(connect)
        .timeout(total)
        // Un endpoint de API no redirige: seguir una 3xx llevaría la petición a otro sitio.
        .redirect(Policy::none())
        // Pocas peticiones de un solo usuario: basta una conexión ociosa por host.
        .pool_max_idle_per_host(1)
        .pool_idle_timeout(POOL_IDLE_TIMEOUT)
        .https_only(https_only)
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
        // Se lee el mismo texto que lee `classify_error` (con `from_utf8_lossy`): lo que aquí no es
        // JSON tampoco lo es allí, no da mensaje y nada del cuerpo llega al error.
        let text = redact_key(&String::from_utf8_lossy(&bytes), key);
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

/// Cambia la clave por `***` en un cuerpo de error. Algunos proveedores repiten la clave en el
/// mensaje: serde reescribe el JSON sin `\/` ni `\u…` en los caracteres de una clave
/// (`Secrets::load` solo admite `[A-Za-z0-9._~+/=-]`), así el `replace` la encuentra. Un texto que
/// no es JSON se tapa tal cual. Solo para errores: el cuerpo de una respuesta correcta no se toca.
pub(crate) fn redact_key(body: &str, key: &ApiKey) -> String {
    let text = match serde_json::from_str::<serde_json::Value>(body) {
        Ok(v) => v.to_string(),
        Err(_) => body.to_owned(),
    };
    replace_key(&text, key)
}

/// Cambia la clave por `***` en un texto ya decodificado, sin reserializarlo.
// shortcut: el `replace` es literal: tapa la clave en claro y, vía `redact_key`, la escapada en
// JSON, pero no en base64, codificada en URL (`%2F`), con otras mayúsculas ni partida entre
// campos; y una clave muy corta tapa también texto ajeno (la seguridad va antes que la
// clasificación). Mejorarlo si un proveedor la refleja de otra forma o el registro sale tapado
// de más.
pub(crate) fn replace_key(text: &str, key: &ApiKey) -> String {
    let key = key.expose();
    if key.is_empty() {
        return text.to_owned();
    }
    text.replace(key, "***")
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
pub(crate) fn network(e: reqwest::Error) -> ProviderError {
    let (timeout, connect, invalid_data) = (e.is_timeout(), e.is_connect(), invalid_data(&e));
    let chain = error_chain(e);
    tracing::warn!(causa = %chain, "fallo de red con el proveedor");
    // Un plazo de conexión agotado también es `is_timeout`: el servidor no responde, como un
    // rechazo, y escala como cualquier transitorio. Solo el de la respuesta es `MSG_TIMEOUT`.
    let text = if timeout && !connect {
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

/// ¿Es el plazo agotado de [`network`]? Se enfría poco y sin subir la escala: una respuesta lenta
/// no es un proveedor caído. Un 504 cuyo mensaje fuera este mismo texto contaría igual, sin daño.
pub(crate) fn is_timeout(err: &ProviderError) -> bool {
    matches!(err, ProviderError::Transient(t) if t == MSG_TIMEOUT)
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

#[cfg(test)]
mod tests {
    // En pruebas, un fallo de preparación debe abortar con mensaje.
    #![allow(clippy::expect_used, clippy::unwrap_used)]

    use super::*;
    use crate::providers::test_server::{reply, serve};

    const KEY: &str = "sk-test-clave-123";
    const LONG: Duration = Duration::from_secs(10);

    fn client(total: Duration, https_only: bool) -> reqwest::Client {
        http_client(Duration::from_secs(2), total, https_only).expect("cliente")
    }

    #[test]
    fn constantes_de_tiempo_y_de_tamano() {
        assert_eq!(CONNECT_TIMEOUT, Duration::from_secs(10));
        assert_eq!(TOTAL_TIMEOUT, Duration::from_secs(25));
        assert_eq!(TURN_BUDGET, Duration::from_secs(80));
        assert_eq!(ANTHROPIC_TIMEOUT, Duration::from_secs(60));
        assert_eq!(STT_TIMEOUT, Duration::from_secs(60));
        // Una petición colgada de Anthropic, sola, aún cabe en el plazo del turno.
        assert!(ANTHROPIC_TIMEOUT < TURN_BUDGET);
        assert_eq!(MAX_ERROR_BODY, 64 * 1024);
        assert_eq!(MAX_OK_BODY, 4 * 1024 * 1024);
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

    /// POST al servidor de prueba, que contesta 400 con `body`; devuelve el texto del error.
    async fn post_error_text(key: &str, body: &[u8]) -> String {
        let (base, srv) = serve(reply(400, vec![], body)).await;
        let req = client(LONG, false).post(&base).body("{}");
        let err = post(
            req,
            ProviderKind::Vertex,
            &ApiKey::new(key.into()),
            &CancellationToken::new(),
        )
        .await
        .expect_err("un 400");
        srv.await.expect("servidor");
        err.to_string()
    }

    // M7d-2a P5: JSON permite escribir `/` como `\/`; el texto crudo no casa con la clave.
    #[tokio::test]
    async fn post_hides_a_key_written_with_an_escaped_slash() {
        let text = post_error_text(
            "sk-test/clave-123",
            br#"{"error":{"message":"la clave sk-test\/clave-123 no vale"}}"#,
        )
        .await;
        assert!(!text.contains("clave-123"), "{text}");
        assert!(text.contains("***"), "{text}");
    }

    // M7d-2a P5: una letra escrita como `\u0073` tampoco casa con la clave en crudo.
    #[tokio::test]
    async fn post_hides_a_key_written_with_unicode_escapes() {
        let text = post_error_text(
            KEY,
            br#"{"error":{"message":"la clave sk-te\u0073t-clave-123 no vale"}}"#,
        )
        .await;
        assert!(!text.contains("clave-123"), "{text}");
        assert!(text.contains("***"), "{text}");
    }

    // G2 de M7d-2a (SF, SEC, PT MEDIO): un JSON con un byte que no es UTF-8 dentro de una cadena
    // falla en `from_slice`, pero `classify_error` lo lee tras `from_utf8_lossy` y saca su mensaje
    // (con la clave ya desescapada) al error.
    #[tokio::test]
    async fn post_hides_an_escaped_key_in_json_with_invalid_utf8() {
        let mut body = br#"{"error":{"message":"la clave sk-test\/clave-123 no vale "#.to_vec();
        body.push(0xff);
        body.extend_from_slice(br#""}}"#);
        let text = post_error_text("sk-test/clave-123", &body).await;
        assert!(!text.contains("clave-123"), "{text}");
        assert!(
            text.contains("la clave"),
            "el mensaje sigue llegando: {text}"
        );
    }

    // Lo que no es JSON no da mensaje en `classify_error`: nada del cuerpo llega al error.
    #[tokio::test]
    async fn post_never_shows_a_body_that_is_not_json() {
        for body in [
            format!("<html><body>clave {KEY} no vale</body></html>"),
            format!("la clave {KEY} no vale"),
        ] {
            let text = post_error_text(KEY, body.as_bytes()).await;
            assert!(!text.contains("clave-123"), "{text}");
            assert!(text.contains("sin mensaje de error legible"), "{text}");
        }
    }

    // Un JSON cortado en `MAX_ERROR_BODY` no se puede leer: la clave escapada del principio no sale.
    #[tokio::test]
    async fn post_never_shows_a_json_cut_at_max_error_body() {
        let body = format!(
            r#"{{"error":{{"message":"sk-test\/clave-123 {}"}}}}"#,
            "x".repeat(MAX_ERROR_BODY)
        );
        let text = post_error_text("sk-test/clave-123", body.as_bytes()).await;
        assert!(!text.contains("clave-123"), "{text}");
        assert!(text.contains("sin mensaje de error legible"), "{text}");
    }

    // Control: un JSON sin la clave llega con su mensaje.
    #[tokio::test]
    async fn post_shows_the_message_of_a_json_without_the_key() {
        let text = post_error_text(KEY, br#"{"error":{"message":"modelo sin permiso"}}"#).await;
        assert!(text.contains("modelo sin permiso"), "{text}");
        assert!(!text.contains("***"), "{text}");
    }

    // Control: la clave justo en el corte de 200 caracteres no deja ni su prefijo.
    #[tokio::test]
    async fn post_hides_the_key_at_the_200_char_cut() {
        let body = format!(r#"{{"error":{{"message":"{}{KEY}"}}}}"#, "x".repeat(190));
        let text = post_error_text(KEY, body.as_bytes()).await;
        assert!(!text.contains("sk-test"), "{text}");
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

    // M12: un plazo de CONEXIÓN agotado es un fallo de conexión, no `MSG_TIMEOUT`.
    #[tokio::test]
    async fn plazo_de_conexion_agotado_no_es_msg_timeout() {
        // Cola de aceptación mínima y llena (nadie acepta): Linux descarta el SYN siguiente y
        // la conexión se queda esperando hasta el plazo, sin salir de 127.0.0.1.
        let sock = tokio::net::TcpSocket::new_v4().expect("socket");
        sock.bind("127.0.0.1:0".parse().expect("addr"))
            .expect("bind");
        let addr = sock.local_addr().expect("addr");
        let _listener = sock.listen(0).expect("listen");
        let mut fillers = Vec::new();
        for _ in 0..4 {
            let short = Duration::from_millis(100);
            if let Ok(Ok(c)) =
                tokio::time::timeout(short, tokio::net::TcpStream::connect(addr)).await
            {
                fillers.push(c);
            }
        }
        let c = http_client(Duration::from_millis(200), LONG, false).expect("cliente");
        let err = c
            .get(format!("http://{addr}"))
            .send()
            .await
            .expect_err("sin conexión");
        assert!(err.is_timeout() && err.is_connect(), "{err:?}");
        assert_eq!(network(err), ProviderError::Transient(MSG_CONNECT.into()));
    }

    // M12: un servidor que acepta y no contesta agota el plazo de la RESPUESTA.
    #[tokio::test]
    async fn plazo_de_respuesta_agotado_es_msg_timeout() {
        let (base, srv) = serve(crate::providers::test_server::Mode::Hang).await;
        let err = client(Duration::from_millis(200), false)
            .get(&base)
            .send()
            .await
            .expect_err("sin respuesta");
        assert!(err.is_timeout() && !err.is_connect(), "{err:?}");
        assert!(is_timeout(&network(err)));
        srv.await.expect("servidor");
    }

    #[test]
    fn key_header_marca_la_clave_como_sensible() {
        let v = key_header(ProviderKind::Vertex, &ApiKey::new(KEY.into())).expect("cabecera");
        assert!(v.is_sensitive());
        assert_eq!(v.to_str().expect("ascii"), KEY);
        assert!(!format!("{v:?}").contains(KEY));
    }
}
