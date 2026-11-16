// En pruebas, un fallo de preparación debe abortar con mensaje; el servidor ignora a propósito
// los errores de escritura (el cliente puede cortar antes).
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::let_underscore_must_use
)]

//! MC-02 (RF-07.16, RF-05.11, ADR-50 a ADR-52): `Gmail` contra un servidor local (`127.0.0.1`), sin
//! red real y sin enviar nada de verdad. Se fija:
//! - `raw_message(&GmailAction) -> String`: base64 *url-safe* sin relleno de un mensaje con `CRLF`,
//!   asunto en palabras RFC 2047 de ≤75 caracteres cortadas en frontera de carácter y cuerpo en
//!   base64 a 76 columnas;
//! - `Gmail::send(&GmailAction) -> Result<String, SendError>`: POST JSON `{"raw": …}` con *bearer*; un
//!   401 se reintenta una vez; el 403 de permisos da `MissingPermission`; un 5xx o un corte NO se
//!   reintentan y dicen que no se sabe si se envió; el id se valida antes de mostrarse;
//! - `Executor::run` de una `Action::Gmail` solo con `Granted`: «Enviado a … (id …)», y lo que se
//!   envía es exactamente lo que `describe` enseñó;
//! - `gmail_offered(Option<&Gmail>) -> bool`: la herramienta solo se ofrece con el permiso.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use dayana_common::db::Outcome;
use dayana_common::secrets::{ApiKey, GoogleCreds};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

use super::{Gmail, SendError, gmail_offered, raw_message};
use crate::exec::{Executor, RealRunner};
use crate::google::{GoogleAuth, GoogleError};
use crate::policy::approval::{ApprovalId, ApprovedBy, Decision, Granted, describe};
use crate::policy::risk::{PolicyEnv, Reason, Risk};
use crate::policy::{Authorized, Denied, authorize};
use crate::tools::{Action, GmailAction, Mail};

const ID: &str = "123-abc.apps.googleusercontent.com";
const SECRET: &str = "GOCSPX-fake_secret";
const REFRESH: &str = "1//0gFAKE_refresh-token";
const TOKEN_A: &str = "FAKE-ACCESS-A";
const TOKEN_B: &str = "FAKE-ACCESS-B";
const CAL: &str = "https://www.googleapis.com/auth/calendar.events.readonly";
const SEND: &str = "https://www.googleapis.com/auth/gmail.send";
const SEND_PATH: &str = "/gmail/v1/users/me/messages/send";
const MSG_ID: &str = "18c3f0a1b2c3d4e5";

fn creds() -> GoogleCreds {
    GoogleCreds {
        client_id: ApiKey::new(ID.to_owned()),
        secret: ApiKey::new(SECRET.to_owned()),
        refresh: ApiKey::new(REFRESH.to_owned()),
    }
}

// ---------------------------------------------------------------- servidor con guion por ruta

#[derive(Clone, Debug)]
pub(crate) struct Seen {
    pub(crate) path: String,
    pub(crate) request_line: String,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) body: Vec<u8>,
}

impl Seen {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).expect("cuerpo JSON")
    }
}

/// `(ruta, estado, cuerpo)`. Estado 0 = leer la petición y cortar la conexión sin contestar; 1 =
/// leerla y no contestar.
pub(crate) type Step = (&'static str, u16, Vec<u8>);

pub(crate) struct Server {
    base: String,
    seen: Arc<Mutex<Vec<Seen>>>,
}

impl Server {
    fn api_base(&self) -> String {
        format!("{}/gmail/v1", self.base)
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
    fn total(&self) -> usize {
        self.seen.lock().expect("candado").len()
    }
    fn auth(&self) -> Arc<GoogleAuth> {
        // Sin tiempos de espera: así `tokio::time::pause` no adelanta temporizadores solo.
        let http = reqwest::Client::builder()
            .pool_max_idle_per_host(0)
            .build()
            .expect("cliente");
        Arc::new(
            GoogleAuth::new(
                http,
                format!("{}/token", self.base),
                format!("{}/revoke", self.base),
                creds(),
            )
            .allowing_any_host(),
        )
    }
    pub(crate) fn gmail(&self) -> Gmail {
        Gmail::new(self.auth(), self.api_base())
    }
}

/// Una petición por conexión. Cada ruta tiene su cola de respuestas, en orden; si se acaba, 500 con
/// `{}` (la petición de más queda anotada, para que la prueba la vea).
pub(crate) async fn serve(script: Vec<Step>) -> Server {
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
            if status == 0 {
                drop(sock);
                continue;
            }
            // 1 = leer la petición y no contestar nunca (la conexión sigue abierta).
            if status == 1 {
                tokio::spawn(async move {
                    let _held = sock;
                    std::future::pending::<()>().await;
                });
                continue;
            }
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

pub(crate) fn token(access: &str, scope: &str) -> Step {
    (
        "/token",
        200,
        format!(
            r#"{{"access_token":"{access}","expires_in":3599,"token_type":"Bearer","scope":"{scope}"}}"#
        )
        .into_bytes(),
    )
}

fn sent(id: &str) -> Step {
    (
        SEND_PATH,
        200,
        format!(r#"{{"id":"{id}","threadId":"{id}","labelIds":["SENT"]}}"#).into_bytes(),
    )
}

fn api(status: u16, body: &str) -> Step {
    (SEND_PATH, status, body.as_bytes().to_vec())
}

// ---------------------------------------------------------------- correos de ejemplo

fn mail(to: &[&str], cc: &[&str], subject: &str, body: &str) -> GmailAction {
    GmailAction::Send(Mail::for_test(to, cc, subject, body))
}

fn simple() -> GmailAction {
    mail(&["ana@ejemplo.com"], &[], "Hola", "cuerpo")
}

// ---------------------------------------------------------------- decodificador de pruebas

struct Decoded {
    /// Cabeceras desdobladas: (nombre en minúsculas, valor).
    headers: Vec<(String, String)>,
    /// Cada línea física de las cabeceras.
    header_lines: Vec<String>,
    /// El cuerpo base64, línea a línea (sin el `CRLF` final).
    body_lines: Vec<String>,
    /// El cuerpo ya decodificado, con `\n`.
    body: String,
}

impl Decoded {
    fn all(&self, name: &str) -> Vec<&str> {
        self.headers
            .iter()
            .filter(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
            .collect()
    }
    fn one(&self, name: &str) -> &str {
        let v = self.all(name);
        assert_eq!(
            v.len(),
            1,
            "la cabecera `{name}` debía salir una vez: {v:?}"
        );
        v[0]
    }
    fn addresses(&self, name: &str) -> Vec<String> {
        match self.all(name).as_slice() {
            [] => Vec::new(),
            [v] => v.split(',').map(|a| a.trim().to_owned()).collect(),
            otras => panic!("`{name}` repetida: {otras:?}"),
        }
    }
    fn subject(&self) -> String {
        decode_words(self.one("subject"))
    }
}

/// Lee `raw` como lo haría Gmail y comprueba la forma que fija ADR-50.
fn decode(raw: &str) -> Decoded {
    assert!(!raw.is_empty(), "raw vacío");
    assert!(
        raw.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
        "raw no es base64 url-safe sin relleno: {raw}"
    );
    let bytes = URL_SAFE_NO_PAD
        .decode(raw)
        .expect("base64 url-safe sin relleno");
    let text = String::from_utf8(bytes).expect("el mensaje es ASCII");
    for (i, c) in text.char_indices() {
        if c == '\n' {
            assert!(text[..i].ends_with('\r'), "`\\n` suelto en {i}");
        }
        if c == '\r' {
            assert!(text[i + 1..].starts_with('\n'), "`\\r` suelto en {i}");
        }
    }
    let (head, body_part) = text.split_once("\r\n\r\n").expect("cabeceras y cuerpo");
    let header_lines: Vec<String> = head.split("\r\n").map(str::to_owned).collect();
    let mut headers: Vec<(String, String)> = Vec::new();
    for line in &header_lines {
        if line.starts_with([' ', '\t']) {
            let last = headers.last_mut().expect("continuación sin cabecera");
            last.1.push_str(line);
        } else {
            let (k, v) = line.split_once(':').expect("cabecera con `:`");
            headers.push((k.to_ascii_lowercase(), v.trim_start().to_owned()));
        }
    }
    let mut body_lines: Vec<String> = body_part.split("\r\n").map(str::to_owned).collect();
    if body_lines.last().is_some_and(String::is_empty) {
        body_lines.pop();
    }
    let joined: String = body_lines.concat();
    let body = String::from_utf8(STANDARD.decode(joined).expect("cuerpo en base64"))
        .expect("cuerpo UTF-8")
        .replace("\r\n", "\n");
    Decoded {
        headers,
        header_lines,
        body_lines,
        body,
    }
}

/// Decodifica las palabras `=?UTF-8?B?…?=` de un valor (RFC 2047): entre dos palabras no queda
/// espacio; entre una palabra y texto llano, sí. Cada palabra mide 75 caracteres o menos y vale por
/// sí sola (UTF-8 completo: cortada en frontera de carácter).
fn decode_words(value: &str) -> String {
    let mut out = String::new();
    let mut prev_word = false;
    for (i, tok) in value.split_whitespace().enumerate() {
        let is_word = tok.starts_with("=?UTF-8?B?") && tok.ends_with("?=");
        if i > 0 && !(prev_word && is_word) {
            out.push(' ');
        }
        if is_word {
            assert!(
                tok.len() <= 75,
                "palabra de {} caracteres: {tok}",
                tok.len()
            );
            let b64 = &tok["=?UTF-8?B?".len()..tok.len() - 2];
            let bytes = STANDARD.decode(b64).expect("palabra en base64");
            out.push_str(
                &String::from_utf8(bytes).expect("palabra cortada en medio de un carácter"),
            );
        } else {
            out.push_str(tok);
        }
        prev_word = is_word;
    }
    out
}

// ================================================================ raw_message

#[test]
fn raw_es_base64_url_safe_sin_relleno_con_crlf_y_las_cabeceras_justas() {
    let a = mail(
        &["ana@ejemplo.com", "luis@ejemplo.com"],
        &["copia@ejemplo.com"],
        "Hola",
        "uno\ndos",
    );
    let d = decode(&raw_message(&a));
    assert_eq!(d.addresses("to"), ["ana@ejemplo.com", "luis@ejemplo.com"]);
    assert_eq!(d.addresses("cc"), ["copia@ejemplo.com"]);
    assert_eq!(d.subject(), "Hola");
    assert_eq!(d.one("mime-version"), "1.0");
    let ct = d.one("content-type").to_ascii_lowercase();
    assert!(ct.contains("text/plain") && ct.contains("utf-8"), "{ct}");
    assert_eq!(
        d.one("content-transfer-encoding").to_ascii_lowercase(),
        "base64"
    );
    // Ni `Bcc` ni nada que no sea de esa lista (Gmail pone `From` y `Date`).
    for (k, _) in &d.headers {
        assert!(
            [
                "to",
                "cc",
                "subject",
                "mime-version",
                "content-type",
                "content-transfer-encoding",
                "date",
                "from"
            ]
            .contains(&k.as_str()),
            "cabecera inesperada `{k}`"
        );
    }
    assert!(d.all("bcc").is_empty());
}

#[test]
fn sin_copia_no_sale_la_cabecera_cc() {
    let d = decode(&raw_message(&simple()));
    assert!(d.all("cc").is_empty(), "{:?}", d.headers);
    assert_eq!(d.addresses("to"), ["ana@ejemplo.com"]);
}

#[test]
fn un_asunto_ascii_se_lee_igual() {
    for subject in ["Hola", "Reunión de las 10", &"palabra ".repeat(40)] {
        let d = decode(&raw_message(&mail(
            &["a@b.com"],
            &[],
            subject.trim_end(),
            "b",
        )));
        assert_eq!(d.subject(), subject.trim_end());
    }
}

#[test]
fn un_asunto_largo_con_acentos_y_emojis_va_en_palabras_de_75_cortadas_en_frontera_de_caracter() {
    // 4 bytes por emoji: cualquier corte por bytes partiría uno.
    let subject = format!("{} ñandú {}", "🎉".repeat(60), "áé".repeat(80));
    let d = decode(&raw_message(&mail(&["a@b.com"], &[], &subject, "b")));
    // `decode_words` ya exige ≤75 por palabra y UTF-8 completo en cada una.
    assert_eq!(d.subject(), subject);
    let raw_subject = d.one("subject");
    assert!(
        raw_subject.matches("=?UTF-8?B?").count() > 1,
        "{raw_subject}"
    );
    // Se dobla con CRLF + espacio: ninguna línea física pasa de 998.
    assert!(d.header_lines.iter().all(|l| l.len() <= 998));
}

#[test]
fn un_asunto_que_parece_una_palabra_codificada_se_envia_como_texto_literal() {
    let subject = "=?UTF-8?B?aGFj?= y algo más";
    let d = decode(&raw_message(&mail(&["a@b.com"], &[], subject, "b")));
    assert_eq!(
        d.subject(),
        subject,
        "el destinatario debe leer lo mismo que se aprobó"
    );
}

#[test]
fn un_asunto_hostil_no_abre_una_cabecera_nueva() {
    let a = mail(&["a@b.com"], &[], "x\r\nBcc: oculto@malo.com", "b");
    let d = decode(&raw_message(&a));
    assert!(d.all("bcc").is_empty(), "{:?}", d.headers);
    assert!(
        !d.header_lines
            .iter()
            .any(|l| l.to_ascii_lowercase().starts_with("bcc")),
        "{:?}",
        d.header_lines
    );
}

#[test]
fn el_cuerpo_va_en_base64_a_76_columnas_y_se_lee_igual() {
    let largo = format!(
        "Línea con ñ y 🎉\n\n  sangría\n{}",
        "texto largo ".repeat(120)
    );
    for body in ["b".to_owned(), "a\nb".to_owned(), largo] {
        let d = decode(&raw_message(&mail(&["a@b.com"], &[], "s", &body)));
        assert!(
            d.body_lines.iter().all(|l| l.len() <= 76),
            "{:?}",
            d.body_lines
        );
        let (last, init) = d.body_lines.split_last().expect("hay cuerpo");
        assert!(
            init.iter().all(|l| l.len() == 76),
            "solo la última puede ser corta"
        );
        assert!(!last.is_empty());
        assert_eq!(d.body, body);
    }
}

// ================================================================ HTTP

#[tokio::test]
async fn send_hace_un_post_json_con_raw_y_bearer_y_devuelve_el_id() {
    let s = serve(vec![token(TOKEN_A, SEND), sent(MSG_ID)]).await;
    let a = mail(
        &["ana@ejemplo.com"],
        &["luis@ejemplo.com"],
        "Asunto ñ",
        "uno\ndos",
    );
    let id = s.gmail().send(&a).await.expect("enviado");
    assert_eq!(id, MSG_ID);
    let reqs = s.on(SEND_PATH);
    assert_eq!(reqs.len(), 1);
    let r = &reqs[0];
    assert!(r.request_line.starts_with("POST "), "{}", r.request_line);
    assert_eq!(
        r.header("authorization"),
        Some(format!("Bearer {TOKEN_A}").as_str())
    );
    assert!(
        r.header("content-type")
            .is_some_and(|c| c.starts_with("application/json")),
        "{:?}",
        r.header("content-type")
    );
    let body = r.json();
    let keys: Vec<&String> = body.as_object().expect("objeto").keys().collect();
    assert_eq!(keys, ["raw"], "solo `raw`: nada de `threadId` ni etiquetas");
    assert_eq!(body["raw"], raw_message(&a));
}

#[tokio::test]
async fn un_401_se_reintenta_una_sola_vez_con_un_token_nuevo() {
    let s = serve(vec![
        token(TOKEN_A, SEND),
        api(401, r#"{"error":{"code":401}}"#),
        token(TOKEN_B, SEND),
        sent(MSG_ID),
    ])
    .await;
    assert_eq!(s.gmail().send(&simple()).await.expect("enviado"), MSG_ID);
    let reqs = s.on(SEND_PATH);
    assert_eq!(reqs.len(), 2);
    assert_eq!(
        reqs[0].header("authorization"),
        Some(format!("Bearer {TOKEN_A}").as_str())
    );
    assert_eq!(
        reqs[1].header("authorization"),
        Some(format!("Bearer {TOKEN_B}").as_str())
    );
}

#[tokio::test]
async fn dos_401_seguidos_no_se_reintentan_una_tercera_vez() {
    let s = serve(vec![
        token(TOKEN_A, SEND),
        api(401, "{}"),
        token(TOKEN_B, SEND),
        api(401, "{}"),
    ])
    .await;
    let e = s.gmail().send(&simple()).await.expect_err("sin permiso");
    assert!(
        matches!(&e, SendError::Google(GoogleError::Status { code: 401, .. })),
        "{e:?}"
    );
    assert_eq!(s.on(SEND_PATH).len(), 2);
}

#[tokio::test]
async fn un_403_de_permisos_da_el_texto_fijo_de_missing_permission() {
    for reason in ["insufficientPermissions", "ACCESS_TOKEN_SCOPE_INSUFFICIENT"] {
        let body = format!(
            r#"{{"error":{{"code":403,"message":"ECHOMARKER","errors":[{{"reason":"{reason}"}}]}}}}"#
        );
        let s = serve(vec![token(TOKEN_A, CAL), api(403, &body)]).await;
        let e = s.gmail().send(&simple()).await.expect_err("sin permiso");
        assert_eq!(
            e.to_string(),
            GoogleError::MissingPermission.to_string(),
            "{reason}"
        );
        assert!(!e.to_string().contains("ECHOMARKER"));
        assert_eq!(s.on(SEND_PATH).len(), 1, "un 403 no se reintenta");
    }
}

#[tokio::test]
async fn un_5xx_no_se_reintenta_y_dice_que_no_se_sabe_si_se_envio() {
    for status in [500, 502, 503] {
        // El guion trae una segunda respuesta buena: si se reintentara, el envío saldría dos veces.
        let s = serve(vec![token(TOKEN_A, SEND), api(status, "{}"), sent(MSG_ID)]).await;
        let e = s.gmail().send(&simple()).await.expect_err("fallo");
        assert!(matches!(e, SendError::Unknown(_)), "{status}: {e:?}");
        assert!(
            e.to_string()
                .to_lowercase()
                .contains("no se sabe si se envió"),
            "{e}"
        );
        assert_eq!(s.on(SEND_PATH).len(), 1, "{status}: el POST no se repite");
    }
}

#[tokio::test]
async fn un_corte_a_mitad_del_post_no_se_reintenta_y_dice_que_no_se_sabe_si_se_envio() {
    let s = serve(vec![token(TOKEN_A, SEND), api(0, ""), sent(MSG_ID)]).await;
    let e = s.gmail().send(&simple()).await.expect_err("cortado");
    assert!(matches!(e, SendError::Unknown(_)), "{e:?}");
    assert!(
        e.to_string()
            .to_lowercase()
            .contains("no se sabe si se envió"),
        "{e}"
    );
    assert_eq!(s.on(SEND_PATH).len(), 1);
}

#[tokio::test]
async fn un_error_4xx_claro_dice_que_no_salio_nada_raro_y_no_repite() {
    let s = serve(vec![
        token(TOKEN_A, SEND),
        api(
            400,
            r#"{"error":{"errors":[{"reason":"invalidArgument"}]}}"#,
        ),
    ])
    .await;
    let e = s.gmail().send(&simple()).await.expect_err("rechazado");
    // Google dijo que no: no hay duda de que no se envió.
    assert!(
        matches!(e, SendError::Google(GoogleError::Status { code: 400, .. })),
        "{e:?}"
    );
    assert!(
        !e.to_string()
            .to_lowercase()
            .contains("no se sabe si se envió"),
        "{e}"
    );
    assert_eq!(s.on(SEND_PATH).len(), 1);
}

#[tokio::test]
async fn el_id_de_la_respuesta_se_valida_antes_de_mostrarse() {
    let largo = "a".repeat(129);
    for malo in [
        "<script>alert(1)</script>",
        "../../etc/passwd",
        "id con espacios",
        "id\\nsaltado",
        "",
        "ñandú",
        largo.as_str(),
    ] {
        let s = serve(vec![token(TOKEN_A, SEND), sent(malo)]).await;
        let r = s.gmail().send(&simple()).await;
        let e = r.expect_err(&format!("id `{malo}` no debía valer"));
        if !malo.is_empty() {
            assert!(
                !e.to_string().contains(malo),
                "el id malo llegó al texto: {e}"
            );
        }
    }
    // Sin `id`, o con uno que no es texto.
    for cuerpo in ["{}", r#"{"id":5}"#, r#"{"id":null}"#, "no es json", ""] {
        let s = serve(vec![token(TOKEN_A, SEND), api(200, cuerpo)]).await;
        assert!(s.gmail().send(&simple()).await.is_err(), "{cuerpo}");
    }
    // 128 caracteres y los de `-` y `_` valen.
    for bueno in ["a".repeat(128), "Ab_-09".to_owned()] {
        let s = serve(vec![token(TOKEN_A, SEND), sent(&bueno)]).await;
        assert_eq!(s.gmail().send(&simple()).await.expect("válido"), bueno);
    }
}

#[test]
fn los_errores_de_send_no_llevan_secretos() {
    for e in [
        SendError::Google(GoogleError::Revoked),
        SendError::Google(GoogleError::MissingPermission),
        SendError::Unknown(GoogleError::Network("no se pudo conectar con Google")),
    ] {
        let text = format!("{e} | {e:?}");
        for v in [ID, SECRET, REFRESH, TOKEN_A, TOKEN_B] {
            assert!(!text.contains(v), "`{v}` en: {text}");
        }
    }
}

// ================================================================ Executor: aprobación y envío

fn env() -> PolicyEnv {
    PolicyEnv::for_tests("/home/prueba", 1)
}

fn granted(by: ApprovedBy) -> Decision {
    Decision::Approved(Granted::for_tests(ApprovalId::new(1).expect("1"), by))
}

fn authorized(action: Action, tainted: bool, by: ApprovedBy) -> Authorized {
    let env = PolicyEnv { tainted, ..env() };
    authorize(action, &env, Some(granted(by))).expect("aprobado por la isla o la ventana")
}

fn executor(s: &Server) -> Executor<RealRunner> {
    Executor::new(RealRunner).with_gmail(Arc::new(s.gmail()))
}

fn gmail_action(a: GmailAction) -> Action {
    Action::Gmail(a)
}

/// Sin `Granted` no hay `Authorized`, y sin él el ejecutor no se puede llamar: no hace falta
/// servidor para saber que no sale nada (PT-B3).
#[test]
fn sin_granted_no_se_autoriza() {
    for tainted in [false, true] {
        let e = PolicyEnv { tainted, ..env() };
        let got = authorize(gmail_action(simple()), &e, None);
        assert_eq!(got.err(), Some(Denied::NotAsked), "tainted={tainted}");
        for no in [Decision::Rejected, Decision::Expired, Decision::Cancelled] {
            assert!(authorize(gmail_action(simple()), &e, Some(no)).is_err());
        }
    }
}

#[tokio::test]
async fn con_granted_se_envia_una_vez_y_el_resultado_es_enviado_a_con_el_id() {
    for by in [ApprovedBy::Island, ApprovedBy::Window] {
        let s = serve(vec![token(TOKEN_A, SEND), sent(MSG_ID)]).await;
        let a = mail(
            &["ana@ejemplo.com", "luis@ejemplo.com"],
            &["copia@ejemplo.com"],
            "Hola",
            "b",
        );
        let out = executor(&s)
            .run(
                authorized(gmail_action(a), false, by),
                &CancellationToken::new(),
            )
            .await;
        assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
        assert!(out.content.starts_with("Enviado a "), "{}", out.content);
        for who in ["ana@ejemplo.com", "luis@ejemplo.com", "copia@ejemplo.com"] {
            assert!(out.content.contains(who), "falta {who}: {}", out.content);
        }
        assert!(
            out.content.contains(&format!("(id {MSG_ID})")),
            "{}",
            out.content
        );
        assert_eq!(s.on(SEND_PATH).len(), 1, "{by:?}");
    }
}

#[tokio::test]
async fn sin_cliente_de_gmail_dice_como_conectarlo_y_no_sale_nada() {
    let s = serve(vec![]).await;
    let out = Executor::new(RealRunner)
        .run(
            authorized(gmail_action(simple()), false, ApprovedBy::Island),
            &CancellationToken::new(),
        )
        .await;
    assert_eq!(out.outcome, Outcome::Error);
    assert!(
        out.content.starts_with("Gmail no está conectado"),
        "{}",
        out.content
    );
    assert!(
        out.content.contains("dayana --google-login") || out.content.contains("Ajustes > Apps")
    );
    assert_eq!(s.total(), 0);
}

#[tokio::test]
async fn una_cuenta_revocada_o_sin_permiso_da_un_texto_que_no_nombra_calendar() {
    let s = serve(vec![(
        "/token",
        400,
        br#"{"error":"invalid_grant"}"#.to_vec(),
    )])
    .await;
    let out = executor(&s)
        .run(
            authorized(gmail_action(simple()), false, ApprovedBy::Island),
            &CancellationToken::new(),
        )
        .await;
    assert_eq!(out.outcome, Outcome::Error);
    assert!(!out.content.contains("Calendar"), "{}", out.content);
    assert!(
        out.content.contains("google-login") || out.content.contains("Ajustes"),
        "{}",
        out.content
    );

    let body = r#"{"error":{"errors":[{"reason":"insufficientPermissions"}]}}"#;
    let s = serve(vec![token(TOKEN_A, CAL), api(403, body)]).await;
    let out = executor(&s)
        .run(
            authorized(gmail_action(simple()), true, ApprovedBy::Window),
            &CancellationToken::new(),
        )
        .await;
    assert_eq!(out.content, GoogleError::MissingPermission.to_string());
}

#[tokio::test]
async fn un_corte_se_cuenta_al_modelo_como_no_se_sabe_si_se_envio() {
    let s = serve(vec![token(TOKEN_A, SEND), api(0, "")]).await;
    let out = executor(&s)
        .run(
            authorized(gmail_action(simple()), false, ApprovedBy::Island),
            &CancellationToken::new(),
        )
        .await;
    assert_eq!(out.outcome, Outcome::Error);
    assert!(
        out.content
            .to_lowercase()
            .contains("no se sabe si se envió"),
        "{}",
        out.content
    );
    assert_eq!(s.on(SEND_PATH).len(), 1);
}

#[tokio::test]
async fn lo_que_se_envia_es_exactamente_lo_que_se_enseno_al_aprobar() {
    let args = json!({
        "action": "send",
        "to": ["ana@ejemplo.com", "luis@ejemplo.com"],
        "cc": ["copia@ejemplo.com"],
        "subject": format!("Reunión ñandú 🎉 {}", "larga ".repeat(30)),
        "body": "Hola,\n\n  con sangría y ñ\nÚltima línea con \\ barra",
    });
    let action = Action::parse("gmail", &args, &env()).expect("válido");
    let Action::Gmail(GmailAction::Send(m)) = action.clone() else {
        panic!("{action:?}");
    };
    let (to, cc, subject, body) = (
        m.to().to_vec(),
        m.cc().to_vec(),
        m.subject().to_owned(),
        m.body().to_owned(),
    );
    // Lo que ve el usuario.
    let shown = describe(&action, &Risk::Confirm(Reason::External), "").expect("cabe");
    let detail = shown.detail();
    for who in to.iter().chain(&cc) {
        assert!(
            detail.contains(who.as_str()),
            "{who} no se enseñó:\n{detail}"
        );
    }
    assert!(detail.contains(&subject), "{detail}");
    for line in body.split('\n') {
        let want = if line.contains('\\') {
            line.replace('\\', "\\\\")
        } else {
            line.to_owned()
        };
        assert!(
            detail.lines().any(|l| l == format!("  {want}")),
            "falta `  {want}` en:\n{detail}"
        );
    }
    // Lo que sale.
    let s = serve(vec![token(TOKEN_A, SEND), sent(MSG_ID)]).await;
    let out = executor(&s)
        .run(
            authorized(action, false, ApprovedBy::Island),
            &CancellationToken::new(),
        )
        .await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    let reqs = s.on(SEND_PATH);
    assert_eq!(reqs.len(), 1);
    let raw = reqs[0].json()["raw"].as_str().expect("raw").to_owned();
    let d = decode(&raw);
    assert_eq!(d.addresses("to"), to);
    assert_eq!(d.addresses("cc"), cc);
    assert_eq!(d.subject(), subject);
    assert_eq!(d.body, body);
}

// ================================================================ ¿se ofrece la herramienta?

#[tokio::test]
async fn sin_cliente_de_gmail_no_se_ofrece() {
    assert!(!gmail_offered(None).await);
}

#[tokio::test]
async fn con_el_permiso_ya_concedido_se_ofrece_sin_pedir_nada() {
    let s = serve(vec![token(TOKEN_A, &format!("{CAL} {SEND}"))]).await;
    let g = s.gmail();
    g.auth().access_token().await.expect("token");
    assert_eq!(s.total(), 1);
    assert!(gmail_offered(Some(&g)).await);
    assert_eq!(s.total(), 1, "ya se sabía: no pide otro token");
}

#[tokio::test]
async fn con_los_permisos_conocidos_y_sin_gmail_send_no_se_ofrece() {
    let s = serve(vec![token(TOKEN_A, CAL)]).await;
    let g = s.gmail();
    g.auth().access_token().await.expect("token");
    assert!(!gmail_offered(Some(&g)).await);
}

#[tokio::test]
async fn con_los_permisos_desconocidos_pide_antes_un_token_y_decide_con_lo_que_trae() {
    let s = serve(vec![token(TOKEN_A, SEND)]).await;
    let g = s.gmail();
    assert_eq!(g.auth().granted(), None);
    assert!(gmail_offered(Some(&g)).await);
    assert_eq!(s.on("/token").len(), 1);
    // Ya conocidos: la segunda vez no vuelve a pedir.
    assert!(gmail_offered(Some(&g)).await);
    assert_eq!(s.on("/token").len(), 1);

    let s = serve(vec![token(TOKEN_A, CAL)]).await;
    assert!(!gmail_offered(Some(&s.gmail())).await);
}

/// Un fallo permanente no la ofrece; uno transitorio (un 5xx) sí, para no dejarla fuera de la sesión
/// por un tropiezo: si falta el permiso, lo dice su error al usarla (SF-M3 de MC-03).
#[tokio::test]
async fn si_el_token_falla_con_permisos_desconocidos_solo_un_fallo_transitorio_la_ofrece() {
    for (step, offered) in [
        (
            ("/token", 400, br#"{"error":"invalid_grant"}"#.to_vec()),
            false,
        ),
        (
            ("/token", 400, br#"{"error":"invalid_client"}"#.to_vec()),
            false,
        ),
        (("/token", 500, b"{}".to_vec()), true),
    ] {
        let s = serve(vec![step]).await;
        assert_eq!(gmail_offered(Some(&s.gmail())).await, offered);
    }
}

// ================================================================ G2 de MC-02

/// PT-M3: cancelar con el POST ya enviado y sin respuesta da `Cancelled` y «no se sabe si se
/// envió»; y el registro lo marca (`sent_unknown`).
#[tokio::test]
async fn cancelar_a_mitad_del_post_dice_que_no_se_sabe_si_se_envio() {
    let s = serve(vec![token(TOKEN_A, SEND), api(1, "")]).await;
    let cancel = CancellationToken::new();
    let ex = executor(&s);
    let run = ex.run(
        authorized(gmail_action(simple()), false, ApprovedBy::Island),
        &cancel,
    );
    let wait_post = async {
        while s.on(SEND_PATH).is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        cancel.cancel();
    };
    let (out, ()) = tokio::join!(run, wait_post);
    assert_eq!(out.outcome, Outcome::Cancelled, "{}", out.content);
    assert!(
        out.content.starts_with(super::UNKNOWN_SENT),
        "{}",
        out.content
    );
    assert!(super::sent_unknown(&out));
    assert_eq!(s.on(SEND_PATH).len(), 1);
}

/// SF-B3: cancelado antes de empezar, no sale nada y se dice que no se envió.
#[tokio::test]
async fn cancelado_antes_de_empezar_no_sale_nada() {
    let s = serve(vec![token(TOKEN_A, SEND), sent(MSG_ID)]).await;
    let cancel = CancellationToken::new();
    cancel.cancel();
    let out = executor(&s)
        .run(
            authorized(gmail_action(simple()), false, ApprovedBy::Island),
            &cancel,
        )
        .await;
    assert_eq!(out.outcome, Outcome::Cancelled);
    assert!(!super::sent_unknown(&out), "{}", out.content);
    assert_eq!(s.total(), 0);
}

/// SF-B1: sin poder conectar no salió nada: no es «no se sabe».
#[tokio::test]
async fn sin_poder_conectar_no_es_no_se_sabe() {
    let s = serve(vec![token(TOKEN_A, SEND)]).await;
    // Un puerto sin nadie escuchando para la API.
    let free = crate::test_net::closed_port();
    let g = Gmail::new(s.auth(), format!("http://127.0.0.1:{free}/gmail/v1"));
    let e = g.send(&simple()).await.expect_err("sin conexión");
    assert!(
        matches!(e, SendError::Google(GoogleError::NoConnection)),
        "{e:?}"
    );
    assert!(!e.to_string().starts_with(super::UNKNOWN_SENT), "{e}");
}

#[test]
fn los_textos_de_no_se_sabe_empiezan_por_el_marcador_del_registro() {
    let e = SendError::Unknown(GoogleError::Network("x"));
    assert!(e.to_string().starts_with(super::UNKNOWN_SENT), "{e}");
}

/// PT-M4: 10 direcciones de 254 bytes no hacen ninguna línea de más de 998, y el cuerpo va con
/// `CRLF` antes de normalizarlo.
#[test]
fn diez_direcciones_largas_no_pasan_de_998_columnas_y_el_cuerpo_va_en_crlf() {
    let long = format!(
        "u@{}.{}.{}.{}",
        "d".repeat(63),
        "d".repeat(63),
        "d".repeat(63),
        "d".repeat(60)
    );
    assert_eq!(long.len(), 254);
    let all: Vec<&str> = (0..10).map(|_| long.as_str()).collect();
    let (to, cc) = all.split_at(5);
    let d = decode(&raw_message(&mail(to, cc, "s", "uno\ndos\n")));
    assert!(
        d.header_lines.iter().all(|l| l.len() <= 998),
        "{:?}",
        d.header_lines.iter().map(String::len).collect::<Vec<_>>()
    );
    assert_eq!(d.addresses("to").len(), 5);
    assert_eq!(d.addresses("cc").len(), 5);
    let crude =
        String::from_utf8(STANDARD.decode(d.body_lines.concat()).expect("base64")).expect("UTF-8");
    assert_eq!(crude, "uno\r\ndos\r\n");
}
