// En pruebas, un fallo de preparación debe abortar con mensaje; el servidor ignora a propósito
// los errores de escritura (el cliente puede cortar antes).
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::let_underscore_must_use
)]

//! MB-10a (ADR-44, ADR-49, V-3): `GoogleAuth` contra un servidor local, sin red real.
//!
//! Contrato fijado (RED; el implementador mueve el código de `calendar.rs` tal cual salvo lo dicho):
//! - `GoogleAuth::new(http: reqwest::Client, token_url: String, revoke_url: String, creds:
//!   GoogleCreds) -> GoogleAuth` (`Debug` sin secretos). `GoogleAuth::google(creds) ->
//!   Result<GoogleAuth, reqwest::Error>` es el de producción (no se prueba: es HTTPS real).
//! - `async access_token(&self) -> Result<ApiKey, GoogleError>`: lo de `Calendar::access_token`
//!   (caché, renovar 60 s antes, `invalid_grant` => `Revoked`), y además guarda el `scope` de la
//!   respuesta.
//! - `granted(&self) -> Option<Vec<String>>`: los permisos del último `scope` recibido, separados por
//!   espacio; `None` mientras no se haya recibido ninguno (solo en memoria, decisión 2).
//! - `is_revoked(&self) -> bool`.
//! - `async get_authed(&self, url: &Url) -> Result<reqwest::Response, GoogleError>`: GET con
//!   `Authorization: Bearer`; un 401 vacía la caché y reintenta UNA vez; devuelve la respuesta solo
//!   si es 2xx. Si no: `Status { code, reason }` (como hoy) o, con un 403 cuyo motivo es
//!   `insufficientPermissions` o `ACCESS_TOKEN_SCOPE_INSUFFICIENT`, `GoogleError::MissingPermission`.
//! - `async revoke(&self) -> bool`: POST `x-www-form-urlencoded` a `revoke_url` con solo
//!   `token=<refresh>`. 200, o 400 `invalid_token`, => `true`; cualquier otra cosa o ningún
//!   servidor => `false`. Después de `revoke()` el `GoogleAuth` queda revocado, pase lo que pase.
//! - `GoogleError { Revoked, Google(String), Status { code, reason }, NoConnection, Network(&'static str),
//!   Invalid(&'static str), MissingPermission }` con `is_transient()`; `MissingPermission` no es
//!   transitoria. Ningún texto nombra `--calendar-login`.
//! - `GoogleApp::Calendar` (`Debug + Clone + Copy + PartialEq + Eq`) con `scope() -> &'static str` y
//!   `name() -> &'static str`.
//! - `google_code(&str) -> String` pasa a `crate::google` (`pub(crate)`).

use std::collections::VecDeque;
use std::fmt::{Debug, Display};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dayana_common::secrets::{ApiKey, GoogleCreds};
use reqwest::Url;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use super::{GoogleApi, GoogleApp, GoogleAuth, GoogleError};

const ID: &str = "123-abc.apps.googleusercontent.com";
const SECRET: &str = "GOCSPX-fake_secret";
const REFRESH: &str = "1//0gFAKE_refresh-token";
const TOKEN_A: &str = "FAKE-ACCESS-A";
const TOKEN_B: &str = "FAKE-ACCESS-B";
const CAL: &str = "https://www.googleapis.com/auth/calendar.events.readonly";
const OTHER: &str = "https://www.googleapis.com/auth/otro.permiso";

fn creds() -> GoogleCreds {
    GoogleCreds {
        client_id: ApiKey::new(ID.to_owned()),
        secret: ApiKey::new(SECRET.to_owned()),
        refresh: ApiKey::new(REFRESH.to_owned()),
    }
}

fn shown<E: Display + Debug>(e: &E) -> String {
    format!("{e} | {e:?}")
}

fn assert_clean(text: &str, extra: &[&str]) {
    for v in [ID, SECRET, REFRESH, TOKEN_A, TOKEN_B]
        .iter()
        .chain(extra.iter())
    {
        assert!(!text.contains(v), "`{v}` aparece en: {text}");
    }
}

// ---------------------------------------------------------------- servidor con guion por ruta

#[derive(Clone, Debug)]
struct Seen {
    path: String,
    request_line: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Seen {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
    fn form(&self) -> Vec<(String, String)> {
        Url::parse(&format!(
            "http://x/?{}",
            String::from_utf8_lossy(&self.body)
        ))
        .expect("cuerpo")
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect()
    }
}

type Step = (&'static str, u16, Vec<u8>);

struct Server {
    base: String,
    seen: Arc<Mutex<Vec<Seen>>>,
}

impl Server {
    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }
    fn on(&self, path: &str) -> Vec<Seen> {
        self.seen
            .lock()
            .expect("candado")
            .iter()
            .filter(|s| s.path == path)
            .cloned()
            .collect()
    }
    fn auth(&self) -> GoogleAuth {
        // Sin tiempos de espera: así `tokio::time::pause` no adelanta temporizadores solo.
        let http = reqwest::Client::builder()
            .pool_max_idle_per_host(0)
            .build()
            .expect("cliente");
        GoogleAuth::new(http, self.url("/token"), self.url("/revoke"), creds()).allowing_any_host()
    }
}

/// Una petición por conexión. Cada ruta tiene su cola de respuestas, en orden; si se acaba, 500 con
/// `{}` (la petición de más queda anotada, para que la prueba la vea).
async fn serve(script: Vec<Step>) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let queue: Arc<Mutex<VecDeque<Step>>> = Arc::new(Mutex::new(script.into()));
    let seen2 = Arc::clone(&seen);
    tokio::spawn(async move {
        loop {
            let (mut sock, _) = listener.accept().await.expect("accept");
            let req = read_request(&mut sock).await;
            let path = req.path.clone();
            seen2.lock().expect("candado").push(req);
            let (status, body) = {
                let mut q = queue.lock().expect("candado");
                let at = q.iter().position(|(p, _, _)| *p == path);
                at.and_then(|i| q.remove(i))
                    .map_or((500, b"{}".to_vec()), |(_, s, b)| (s, b))
            };
            let head = format!(
                "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            let _ = sock.write_all(head.as_bytes()).await;
            let _ = sock.write_all(&body).await;
            let _ = sock.shutdown().await;
        }
    });
    Server { base, seen }
}

async fn read_request(sock: &mut tokio::net::TcpStream) -> Seen {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        let n = sock.read(&mut chunk).await.expect("leer");
        assert!(n > 0, "el cliente cerró antes de acabar la cabecera");
        buf.extend_from_slice(&chunk[..n]);
        if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break p + 4;
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let mut lines = head.split("\r\n");
    let request_line = lines.next().unwrap_or_default().to_owned();
    let path = request_line
        .split(' ')
        .nth(1)
        .unwrap_or_default()
        .split('?')
        .next()
        .unwrap_or_default()
        .to_owned();
    let headers: Vec<(String, String)> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned()))
        .collect();
    let len: usize = headers
        .iter()
        .find(|(k, _)| k == "content-length")
        .and_then(|(_, v)| v.parse().ok())
        .unwrap_or(0);
    while buf.len() < head_end + len {
        let n = sock.read(&mut chunk).await.expect("leer cuerpo");
        assert!(n > 0, "el cliente cerró antes de acabar el cuerpo");
        buf.extend_from_slice(&chunk[..n]);
    }
    Seen {
        path,
        request_line,
        headers,
        body: buf[head_end..head_end + len].to_vec(),
    }
}

fn token(access: &str, expires_in: u64, scope: &str) -> Step {
    (
        "/token",
        200,
        format!(
            r#"{{"access_token":"{access}","expires_in":{expires_in},"token_type":"Bearer","scope":"{scope}"}}"#
        )
        .into_bytes(),
    )
}

fn api(status: u16, body: &str) -> Step {
    ("/api", status, body.as_bytes().to_vec())
}

fn revoke_reply(status: u16, body: &str) -> Step {
    ("/revoke", status, body.as_bytes().to_vec())
}

fn api_url(s: &Server) -> Url {
    Url::parse(&s.url("/api")).expect("URL")
}

// ---------------------------------------------------------------- GoogleApp

#[test]
fn calendar_is_the_only_app_and_asks_for_read_only_events() {
    assert_eq!(GoogleApp::Calendar.scopes(), [CAL]);
    assert_eq!(GoogleApp::Calendar.name(), "Calendar");
}

// ---------------------------------------------------------------- scope concedido (V-3)

#[tokio::test]
async fn the_scope_of_each_token_reply_is_kept_in_memory_as_the_granted_permissions() {
    // `expires_in` de 30 s: siempre cuenta como caducado, así que cada llamada renueva.
    let s = serve(vec![
        token(TOKEN_A, 30, &format!("{CAL} {OTHER}")),
        token(TOKEN_B, 30, CAL),
    ])
    .await;
    let auth = s.auth();
    assert_eq!(auth.granted(), None, "antes del primer token no se sabe");
    auth.access_token().await.expect("token");
    assert_eq!(auth.granted(), Some(vec![CAL.to_owned(), OTHER.to_owned()]));
    // La renovación trae el `scope` actual: si el usuario quitó uno, se nota.
    auth.access_token().await.expect("renovado");
    assert_eq!(auth.granted(), Some(vec![CAL.to_owned()]));
}

#[tokio::test]
async fn invalid_grant_revokes_and_nothing_more_goes_to_the_network() {
    let body = br#"{"error":"invalid_grant","error_description":"SECRETDESC expired"}"#;
    let s = serve(vec![
        ("/token", 400, body.to_vec()),
        token(TOKEN_A, 3599, CAL),
        api(200, "{}"),
    ])
    .await;
    let auth = s.auth();
    assert!(!auth.is_revoked());
    let e = auth.access_token().await.expect_err("revocado");
    assert!(matches!(e, GoogleError::Revoked), "{e:?}");
    assert!(auth.is_revoked());
    assert_clean(&shown(&e), &["SECRETDESC"]);
    assert!(!e.is_transient());
    // Texto genérico: ya no manda al comando viejo.
    let text = e.to_string();
    assert!(!text.contains("--calendar-login"), "{text}");
    assert!(
        text.contains("dayana --google-login") || text.contains("Ajustes > Apps"),
        "{text}"
    );
    let e = auth.access_token().await.expect_err("sigue apagado");
    assert!(matches!(e, GoogleError::Revoked), "{e:?}");
    let e = auth.get_authed(&api_url(&s)).await.expect_err("apagado");
    assert!(matches!(e, GoogleError::Revoked), "{e:?}");
    assert_eq!(s.on("/token").len(), 1);
    assert!(s.on("/api").is_empty());
}

#[test]
fn debug_of_the_auth_shows_no_secret() {
    let http = reqwest::Client::new();
    let auth = GoogleAuth::new(
        http,
        "http://127.0.0.1:1/token".to_owned(),
        "http://127.0.0.1:1/revoke".to_owned(),
        creds(),
    );
    assert_clean(&format!("{auth:?}"), &[]);
}

// ---------------------------------------------------------------- get_authed: 401 y 403

#[tokio::test]
async fn a_401_clears_the_cache_and_is_retried_exactly_once_with_a_new_token() {
    let s = serve(vec![
        token(TOKEN_A, 3599, CAL),
        token(TOKEN_B, 3599, CAL),
        api(401, "{}"),
        api(200, r#"{"ok":true}"#),
    ])
    .await;
    let auth = s.auth();
    let resp = auth
        .get_authed(&api_url(&s))
        .await
        .expect("tras reintentar");
    assert_eq!(resp.status().as_u16(), 200);
    let sent = s.on("/api");
    assert_eq!(sent.len(), 2);
    assert_eq!(
        sent[0].header("authorization"),
        Some(format!("Bearer {TOKEN_A}").as_str())
    );
    assert_eq!(
        sent[1].header("authorization"),
        Some(format!("Bearer {TOKEN_B}").as_str())
    );
    assert_eq!(s.on("/token").len(), 2);
}

#[tokio::test]
async fn a_second_401_is_returned_and_not_retried_again() {
    let s = serve(vec![
        token(TOKEN_A, 3599, CAL),
        token(TOKEN_B, 3599, CAL),
        token("FAKE-ACCESS-C", 3599, CAL),
        api(401, "{}"),
        api(401, "{}"),
        api(200, "{}"),
    ])
    .await;
    let auth = s.auth();
    let e = auth
        .get_authed(&api_url(&s))
        .await
        .expect_err("401 dos veces");
    assert!(matches!(e, GoogleError::Status { code: 401, .. }), "{e:?}");
    assert_eq!(s.on("/api").len(), 2, "un solo reintento");
}

#[tokio::test]
async fn a_403_for_a_missing_scope_is_a_fixed_text_that_says_how_to_reconnect() {
    let old_style = r#"{"error":{"code":403,"message":"ECHOMARKER","errors":[{"reason":"insufficientPermissions","message":"ECHOMARKER"}]}}"#;
    let new_style = r#"{"error":{"code":403,"message":"ECHOMARKER","status":"PERMISSION_DENIED","details":[{"@type":"type.googleapis.com/google.rpc.ErrorInfo","reason":"ACCESS_TOKEN_SCOPE_INSUFFICIENT"}]}}"#;
    for body in [old_style, new_style] {
        let s = serve(vec![token(TOKEN_A, 3599, CAL), api(403, body)]).await;
        let auth = s.auth();
        let e = auth.get_authed(&api_url(&s)).await.expect_err("403");
        assert!(matches!(e, GoogleError::MissingPermission), "{body}: {e:?}");
        assert!(!e.is_transient(), "no se arregla solo");
        let text = e.to_string();
        assert!(text.contains("Falta un permiso de Google"), "{text}");
        assert!(text.contains("Reconectar"), "{text}");
        assert!(text.contains("Ajustes > Apps"), "{text}");
        assert_clean(&shown(&e), &["ECHOMARKER"]);
        assert_eq!(s.on("/api").len(), 1, "un 403 no se reintenta");
    }
}

#[tokio::test]
async fn a_403_api_off_on_an_unknown_service_stays_a_status() {
    let body = r#"{"error":{"errors":[{"reason":"accessNotConfigured","message":"ECHOMARKER"}]}}"#;
    let s = serve(vec![token(TOKEN_A, 3599, CAL), api(403, body)]).await;
    let e = s.auth().get_authed(&api_url(&s)).await.expect_err("403");
    match &e {
        GoogleError::Status { code, reason } => {
            assert_eq!(*code, 403);
            assert_eq!(reason.as_deref(), Some("accessNotConfigured"));
        }
        other => panic!("{other:?}"),
    }
    assert_clean(&shown(&e), &["ECHOMARKER"]);
}

const OLD_OFF: &str = r#"{"error":{"code":403,"message":"ECHOMARKER Gmail API has not been used","errors":[{"reason":"accessNotConfigured","message":"ECHOMARKER"}]}}"#;
const NEW_OFF: &str = r#"{"error":{"code":403,"message":"ECHOMARKER","details":[{"@type":"type.googleapis.com/google.rpc.ErrorInfo","reason":"SERVICE_DISABLED","metadata":{"consumer":"ECHOMARKER"}}]}}"#;

/// AR-13: un 403 de API apagada, en la ruta `path`, con la cuenta `client_id`.
async fn api_off(path: &'static str, body: &str, client_id: &str) -> GoogleError {
    let s = serve(vec![
        token(TOKEN_A, 3599, CAL),
        (path, 403, body.as_bytes().to_vec()),
    ])
    .await;
    let http = reqwest::Client::builder()
        .pool_max_idle_per_host(0)
        .build()
        .expect("cliente");
    let mut c = creds();
    c.client_id = ApiKey::new(client_id.to_owned());
    let auth = GoogleAuth::new(http, s.url("/token"), s.url("/revoke"), c).allowing_any_host();
    let url = Url::parse(&s.url(path)).expect("URL");
    let e = auth.get_authed(&url).await.expect_err("403");
    assert_eq!(s.on(path).len(), 1, "un 403 no se reintenta");
    e
}

#[tokio::test]
async fn a_403_access_not_configured_is_api_off_with_the_link() {
    for (path, name, api, service) in [
        (
            "/gmail/v1/users/me/messages",
            "Gmail",
            GoogleApi::Gmail,
            "gmail.googleapis.com",
        ),
        (
            "/drive/v3/files",
            "Drive",
            GoogleApi::Drive,
            "drive.googleapis.com",
        ),
        (
            "/upload/drive/v3/files",
            "Drive",
            GoogleApi::Drive,
            "drive.googleapis.com",
        ),
        (
            "/calendar/v3/calendars/primary/events",
            "Calendar",
            GoogleApi::Calendar,
            "calendar-json.googleapis.com",
        ),
    ] {
        for body in [OLD_OFF, NEW_OFF] {
            let e = api_off(path, body, ID).await;
            assert!(
                matches!(&e, GoogleError::ApiOff { api: a, project: Some(123) } if *a == api),
                "{path}: {e:?}"
            );
            assert_eq!(
                e.to_string(),
                format!(
                    "La API de {name} no está activada en tu proyecto de Google Cloud: actívala en https://console.cloud.google.com/apis/library/{service}?project=123 y vuelve a probar"
                )
            );
        }
    }
}

#[tokio::test]
async fn api_off_text_never_echoes_google_body_or_secrets() {
    for body in [OLD_OFF, NEW_OFF] {
        let e = api_off("/gmail/v1/users/me/messages", body, ID).await;
        assert!(matches!(e, GoogleError::ApiOff { .. }), "{e:?}");
        assert_clean(
            &shown(&e),
            &["ECHOMARKER", "SERVICE_DISABLED", "accessNotConfigured"],
        );
    }
}

#[tokio::test]
async fn api_off_without_numeric_client_id_has_a_link_without_project() {
    for id in [
        "abc-def.apps.googleusercontent.com",
        "123",
        "-1.apps",
        "12a-x",
        "+123-x.apps",
        "99999999999999999999999-x.apps",
    ] {
        let e = api_off("/drive/v3/files", OLD_OFF, id).await;
        assert!(
            matches!(&e, GoogleError::ApiOff { project: None, .. }),
            "{id}: {e:?}"
        );
        assert!(
            e.to_string().contains(
                "https://console.cloud.google.com/apis/library/drive.googleapis.com y vuelve"
            ),
            "{e}"
        );
    }
}

/// AR-13: un `reason` de API apagada en `details[]` cuenta aunque `errors[0]` diga otra cosa;
/// `Status` no entra en juego porque es `ApiOff`.
#[tokio::test]
async fn api_off_in_details_wins_over_another_errors_reason() {
    let body = r#"{"error":{"errors":[{"reason":"forbidden"}],"details":[{"reason":"SERVICE_DISABLED"}]}}"#;
    let e = api_off("/drive/v3/files", body, ID).await;
    assert!(
        matches!(
            e,
            GoogleError::ApiOff {
                api: GoogleApi::Drive,
                ..
            }
        ),
        "{e:?}"
    );
}

/// AR-13: el servicio se reconoce por el principio de la ruta, no porque la contenga, y solo
/// con un 403 de API apagada.
#[tokio::test]
async fn api_off_needs_a_known_path_prefix_a_403_and_the_right_reason() {
    let limit = r#"{"error":{"errors":[{"reason":"rateLimitExceeded"}]}}"#;
    for (path, code, body, reason) in [
        ("/other/drive/x", 403, OLD_OFF, "accessNotConfigured"),
        ("/foo/calendar/", 403, OLD_OFF, "accessNotConfigured"),
        ("/x/gmail/v1", 403, OLD_OFF, "accessNotConfigured"),
        ("/drive/v3/files/x", 403, limit, "rateLimitExceeded"),
        ("/drive/v3/files/x", 404, OLD_OFF, "accessNotConfigured"),
    ] {
        let s = serve(vec![
            token(TOKEN_A, 3599, CAL),
            (path, code, body.as_bytes().to_vec()),
        ])
        .await;
        let url = Url::parse(&s.url(path)).expect("URL");
        let e = s.auth().get_authed(&url).await.expect_err("error");
        match &e {
            GoogleError::Status { code: c, reason: r } => {
                assert_eq!(*c, code, "{path}");
                assert_eq!(r.as_deref(), Some(reason), "{path}");
            }
            other => panic!("{path} {code}: {other:?}"),
        }
    }
}

#[tokio::test]
async fn api_off_is_not_transient() {
    let e = api_off("/gmail/v1/users/me/messages", NEW_OFF, ID).await;
    assert!(matches!(e, GoogleError::ApiOff { .. }), "{e:?}");
    assert!(!e.is_transient());
}

// ---------------------------------------------------------------- revoke

#[tokio::test]
async fn revoke_posts_only_the_refresh_token_and_a_200_counts_as_revoked() {
    let s = serve(vec![revoke_reply(200, "")]).await;
    let auth = s.auth();
    assert!(auth.revoke().await, "Google lo confirmó");
    let reqs = s.on("/revoke");
    assert_eq!(reqs.len(), 1);
    let r = &reqs[0];
    assert!(
        r.request_line.starts_with("POST /revoke "),
        "{}",
        r.request_line
    );
    assert_eq!(
        r.header("content-type"),
        Some("application/x-www-form-urlencoded")
    );
    assert_eq!(
        r.form(),
        [("token".to_owned(), REFRESH.to_owned())],
        "solo `token`: ni el cliente ni el secret"
    );
    // Revocar todo apaga también la cuenta en memoria: nada más sale a /token.
    let e = auth.access_token().await.expect_err("revocado");
    assert!(matches!(e, GoogleError::Revoked), "{e:?}");
    assert!(auth.is_revoked());
    assert!(s.on("/token").is_empty());
}

#[tokio::test]
async fn a_400_invalid_token_means_it_was_already_revoked_and_counts_as_confirmed() {
    let s = serve(vec![revoke_reply(
        400,
        r#"{"error":"invalid_token","error_description":"Token expired or revoked"}"#,
    )])
    .await;
    assert!(s.auth().revoke().await);
}

#[tokio::test]
async fn any_other_answer_from_google_is_not_a_confirmation_but_the_auth_is_switched_off() {
    for (status, body) in [
        (400, r#"{"error":"invalid_request"}"#),
        (500, "{}"),
        (401, ""),
        (403, "no es JSON"),
    ] {
        let s = serve(vec![revoke_reply(status, body)]).await;
        let auth = s.auth();
        assert!(!auth.revoke().await, "{status} {body}");
        assert!(auth.is_revoked(), "se apaga aunque Google no confirme");
    }
}

#[tokio::test]
async fn revoke_with_nobody_listening_is_false_and_still_switches_off() {
    let free = crate::test_net::closed_port();
    let auth = GoogleAuth::new(
        reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .build()
            .expect("cliente"),
        format!("http://127.0.0.1:{free}/token"),
        format!("http://127.0.0.1:{free}/revoke"),
        creds(),
    );
    assert!(!auth.revoke().await);
    assert!(auth.is_revoked());
}

// ---------------------------------------------------------------- G2 de MB-10a

fn token_without_scope(access: &str) -> Step {
    (
        "/token",
        200,
        format!(r#"{{"access_token":"{access}","expires_in":30,"token_type":"Bearer"}}"#)
            .into_bytes(),
    )
}

#[tokio::test]
async fn invalid_grant_forgets_the_granted_permissions() {
    let s = serve(vec![
        token(TOKEN_A, 30, CAL),
        ("/token", 400, br#"{"error":"invalid_grant"}"#.to_vec()),
    ])
    .await;
    let auth = s.auth();
    auth.access_token().await.expect("token");
    assert_eq!(auth.granted(), Some(vec![CAL.to_owned()]));
    auth.access_token().await.expect_err("revocado");
    assert_eq!(auth.granted(), None, "revocada: desconocido");
}

#[tokio::test]
async fn revoke_forgets_the_granted_permissions() {
    let s = serve(vec![token(TOKEN_A, 3599, CAL), revoke_reply(200, "")]).await;
    let auth = s.auth();
    auth.access_token().await.expect("token");
    assert!(auth.granted().is_some());
    assert!(auth.revoke().await);
    assert_eq!(auth.granted(), None);
}

#[tokio::test]
async fn a_renewal_without_scope_makes_the_permissions_unknown() {
    let s = serve(vec![token(TOKEN_A, 30, CAL), token_without_scope(TOKEN_B)]).await;
    let auth = s.auth();
    auth.access_token().await.expect("token");
    assert_eq!(auth.granted(), Some(vec![CAL.to_owned()]));
    auth.access_token().await.expect("renovado sin scope");
    assert_eq!(auth.granted(), None, "no se arrastra el scope viejo");
}

#[tokio::test]
async fn insufficient_permissions_outside_a_403_is_not_missing_permission() {
    let body = r#"{"error":{"errors":[{"reason":"insufficientPermissions"}]}}"#;
    let s = serve(vec![token(TOKEN_A, 3599, CAL), api(400, body)]).await;
    let e = s.auth().get_authed(&api_url(&s)).await.expect_err("400");
    assert!(matches!(e, GoogleError::Status { code: 400, .. }), "{e:?}");
    // Un 401 se reintenta una vez; el segundo tampoco es `MissingPermission`.
    let s = serve(vec![
        token(TOKEN_A, 3599, CAL),
        token(TOKEN_B, 3599, CAL),
        api(401, body),
        api(401, body),
    ])
    .await;
    let e = s.auth().get_authed(&api_url(&s)).await.expect_err("401");
    assert!(matches!(e, GoogleError::Status { code: 401, .. }), "{e:?}");
}

#[tokio::test]
async fn a_4xx_is_permanent_except_408_and_429() {
    for (status, body, transient) in [
        (
            403,
            r#"{"error":{"errors":[{"reason":"accessNotConfigured"}]}}"#,
            false,
        ),
        (403, "{}", false),
        (404, "{}", false),
        (400, "{}", false),
        (408, "{}", true),
        (429, "{}", true),
        (500, "{}", true),
        (503, "{}", true),
    ] {
        let s = serve(vec![token(TOKEN_A, 3599, CAL), api(status, body)]).await;
        let e = s.auth().get_authed(&api_url(&s)).await.expect_err("error");
        assert!(
            matches!(e, GoogleError::Status { code, .. } if code == status),
            "{status}: {e:?}"
        );
        assert_eq!(e.is_transient(), transient, "{status} {body}");
    }
}

// ---------------------------------------------------------------- MC-02: a quién se manda el bearer

/// El *bearer* solo sale a `https://*.googleapis.com` (SEC B1 de MB-10a, aplazado a MC-02): una URL
/// que viniera de una respuesta de Google o del modelo no puede llevarse el *token*.
#[test]
fn el_bearer_solo_va_a_https_googleapis_com() {
    use super::is_google_api_url;
    let url = |u: &str| Url::parse(u).expect("URL");
    for bueno in [
        "https://gmail.googleapis.com/gmail/v1/users/me/messages/send",
        "https://www.googleapis.com/calendar/v3/calendars/primary/events",
        "https://oauth2.googleapis.com/token",
    ] {
        assert!(is_google_api_url(&url(bueno)), "{bueno}");
    }
    for malo in [
        "http://gmail.googleapis.com/x",
        "https://googleapis.com.evil.com/x",
        "https://gmail.googleapis.com.evil.com/x",
        "https://evilgoogleapis.com/x",
        "https://evil.com/gmail.googleapis.com",
        "https://evil.com/?h=gmail.googleapis.com",
        "https://gmail.googleapis.com@evil.com/x",
        "http://127.0.0.1:8080/x",
        "https://127.0.0.1/x",
        "ftp://gmail.googleapis.com/x",
        "file:///etc/passwd",
    ] {
        assert!(!is_google_api_url(&url(malo)), "{malo}");
    }
}

/// PT-A1 / TD-5 (MC-02): sin `allowing_any_host`, que es como sale de `GoogleAuth::new` y de
/// `GoogleAuth::google`, `get_authed`, `post_json_authed` y `patch_json_authed` no mandan nada a un destino que no sea
/// `https://*.googleapis.com`: ni la petición ni la del *token*.
#[tokio::test]
async fn by_default_the_bearer_never_leaves_for_a_host_that_is_not_googleapis() {
    let s = serve(vec![
        token(TOKEN_A, 3599, CAL),
        ("/api", 200, b"{}".to_vec()),
    ])
    .await;
    let http = reqwest::Client::builder()
        .pool_max_idle_per_host(0)
        .build()
        .expect("cliente");
    let auth = GoogleAuth::new(http, s.url("/token"), s.url("/revoke"), creds());
    let local = api_url(&s);
    let port = Url::parse("https://gmail.googleapis.com:8443/gmail/v1/users/me/messages/send")
        .expect("URL");
    for url in [&local, &port] {
        let got = auth.get_authed(url).await;
        assert!(
            matches!(got, Err(GoogleError::Invalid(_))),
            "GET {url}: {got:?}"
        );
        let got = auth
            .post_json_authed(url, &serde_json::json!({"raw": "x"}))
            .await;
        assert!(
            matches!(got, Err(GoogleError::Invalid(_))),
            "POST {url}: {got:?}"
        ); // MC-04: el PATCH de Drive, igual de cerrado.
        let got = auth
            .patch_json_authed(url, &serde_json::json!({"name": "x"}))
            .await;
        assert!(
            matches!(got, Err(GoogleError::Invalid(_))),
            "PATCH {url}: {got:?}"
        );
    }
    assert!(s.on("/token").is_empty(), "no se pidió ningún token");
    assert!(s.on("/api").is_empty(), "nada llegó al servidor");
    // La de producción sale igual de cerrada.
    assert!(!GoogleAuth::google(creds()).expect("cliente").any_host);
}
