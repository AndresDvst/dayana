// En pruebas, un fallo de preparación debe abortar con mensaje.
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::let_underscore_must_use
)]

//! F5-U05a: `calendar_login::run` entero. Un hilo hace de navegador (cliente TCP a `127.0.0.1`) y el
//! `test_server` hace de *token endpoint*. Ni se abre el navegador ni se toca la red. El contrato
//! (nombres y firmas) está en la cabecera de `tests/calendar.rs`; aquí se fija además:
//! - `run` imprime en `out` una línea con la URL de autorización (empieza por
//!   `https://accounts.google.com/`) y, al terminar bien, «Listo. Reinicia Dayana para que lo
//!   use. Ya puedes borrar <ruta del JSON>» (sin `systemctl`: G2 del cierre de F5, R M6);
//! - `run` contesta al navegador `HTTP/1.1 200` en `text/plain` con exactamente [`BODY`];
//! - una conexión que no es la redirección (sin `state` bueno, que no es un GET, de más de 8 KiB o
//!   que no acaba de llegar en 10 s) recibe `HTTP/1.1 400` con [`FAIL_BODY`] y `run` sigue
//!   esperando; termina con un `state` bueno (con `code`, bien; con `error` o sin `code`, error) o
//!   a los 5 min (G2 de U05a, M1);
//! - el POST del token lleva `grant_type=authorization_code`, `code`, `code_verifier`,
//!   `client_id`, `client_secret` y `redirect_uri` (el mismo de la URL de autorización).

use std::fmt::{Debug, Display};
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use dayana_common::config::ProviderKind;
use dayana_common::secrets::{ApiKey, Secrets};
use reqwest::Url;
use tempfile::TempDir;

use crate::calendar_login::{LoginError, finish, prepare, run as full};
use crate::google::GoogleApp;
use crate::providers::test_server::{reply, serve};

const ID: &str = "123-abc.apps.googleusercontent.com";
const SECRET: &str = "GOCSPX-fake_secret";
const CODE: &str = "4/0AFAKE-code_1";
const ACCESS: &str = "FAKE-ACCESS-TOKEN";
const REFRESH: &str = "1//0gFAKE_refresh-token";
/// El texto fijo de la respuesta al navegador.
const BODY: &str = "Dayana: Google conectado. Ya puedes cerrar esta pestaña";
/// El texto fijo de cualquier respuesta 400.
const FAIL_BODY: &str = "Dayana: no se pudo conectar Google. Mira la terminal";

/// El *login* de siempre (JSON dado, solo Calendar) sobre `prepare` + `finish`: así las pruebas de
/// antes de MB-10a siguen valiendo tal cual.
async fn run(
    json: &Path,
    secrets: &Path,
    token_url: &str,
    out: &mut impl Write,
) -> Result<(), LoginError> {
    full(Some(json), secrets, token_url, &[GoogleApp::Calendar], out).await
}

fn client_json() -> String {
    format!(
        r#"{{"installed":{{"client_id":"{ID}","project_id":"p","auth_uri":"https://accounts.google.com/o/oauth2/auth","token_uri":"https://oauth2.googleapis.com/token","client_secret":"{SECRET}","redirect_uris":["http://localhost"]}}}}"#
    )
}

fn token_ok() -> Vec<u8> {
    format!(
        r#"{{"access_token":"{ACCESS}","expires_in":3599,"refresh_token":"{REFRESH}","scope":"https://www.googleapis.com/auth/calendar.events.readonly","token_type":"Bearer"}}"#
    )
    .into_bytes()
}

fn shown<E: Display + Debug>(e: &E) -> String {
    format!("{e} | {e:?}")
}

/// `out` compartido: el hilo del navegador lee la URL mientras `run` sigue esperando.
#[derive(Clone, Default)]
struct Shared(Arc<Mutex<Vec<u8>>>);

impl Write for Shared {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("candado").extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Shared {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().expect("candado")).into_owned()
    }
}

struct Rig {
    _dir: TempDir,
    json: PathBuf,
    secrets: PathBuf,
}

fn rig(previous_secrets: Option<&str>) -> Rig {
    let dir = tempfile::tempdir().expect("tempdir");
    let json = dir.path().join("client_secret_fake.json");
    fs::write(&json, client_json()).expect("json");
    let secrets = dir.path().join("secrets.toml");
    if let Some(text) = previous_secrets {
        fs::write(&secrets, text).expect("previo");
        fs::set_permissions(&secrets, fs::Permissions::from_mode(0o600)).expect("chmod");
    }
    Rig {
        _dir: dir,
        json,
        secrets,
    }
}

/// Lo que hace el «navegador»: espera la URL en `out`, sale de ella el puerto y el `state`, y
/// pide la redirección con `query(state)`. Devuelve la URL, la línea de estado y el cuerpo.
struct Browsed {
    url: Url,
    response: String,
    /// Lo que contestó `run` a cada conexión de `junk`, en orden.
    junk: Vec<String>,
}

fn browser(
    out: Shared,
    query: impl FnOnce(&str) -> String + Send + 'static,
) -> std::thread::JoinHandle<Browsed> {
    browser_after(out, Vec::new(), query)
}

/// Manda los bytes tal cual por una conexión, cierra la escritura y lee lo que conteste.
fn raw_exchange(port: u16, bytes: &[u8]) -> String {
    let mut sock = TcpStream::connect(("127.0.0.1", port)).expect("conecta");
    sock.set_read_timeout(Some(Duration::from_secs(20)))
        .expect("timeout");
    sock.write_all(bytes).expect("envía");
    sock.shutdown(std::net::Shutdown::Write).expect("cierra");
    let mut buf = Vec::new();
    let _ = sock.read_to_end(&mut buf);
    String::from_utf8_lossy(&buf).into_owned()
}

/// Como [`browser`], pero antes abre una conexión por cada elemento de `junk` (un *preconnect*,
/// `/favicon.ico`, otro proceso…).
fn browser_after(
    out: Shared,
    junk: Vec<Vec<u8>>,
    query: impl FnOnce(&str) -> String + Send + 'static,
) -> std::thread::JoinHandle<Browsed> {
    std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(20);
        let url = loop {
            let text = out.text();
            if let Some(start) = text.find("https://accounts.google.com/") {
                let rest = &text[start..];
                if let Some(end) = rest.find(char::is_whitespace) {
                    break Url::parse(&rest[..end]).expect("URL de autorización");
                }
            }
            assert!(
                Instant::now() < deadline,
                "run no imprimió la URL: {text:?}"
            );
            std::thread::sleep(Duration::from_millis(10));
        };
        let pairs: Vec<(String, String)> = url
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        let get = |k: &str| {
            pairs
                .iter()
                .find(|(key, _)| key == k)
                .map(|(_, v)| v.clone())
                .unwrap_or_default()
        };
        let redirect = Url::parse(&get("redirect_uri")).expect("redirect_uri");
        assert_eq!(redirect.host_str(), Some("127.0.0.1"), "solo loopback");
        let port = redirect.port().expect("puerto");
        let junk = junk.iter().map(|j| raw_exchange(port, j)).collect();
        let mut sock = TcpStream::connect(("127.0.0.1", port)).expect("conecta");
        sock.set_read_timeout(Some(Duration::from_secs(20)))
            .expect("timeout");
        let q = query(&get("state"));
        let req =
            format!("GET /?{q} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUser-Agent: prueba\r\n\r\n");
        sock.write_all(req.as_bytes()).expect("envía");
        let mut response = String::new();
        let mut buf = Vec::new();
        // Tolera que `run` cierre con error sin contestar.
        let _ = sock.read_to_end(&mut buf);
        response.push_str(&String::from_utf8_lossy(&buf));
        Browsed {
            url,
            response,
            junk,
        }
    })
}

fn body_of(response: &str) -> &str {
    response.split_once("\r\n\r\n").map_or("", |(_, b)| b)
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).expect("metadata").permissions().mode() & 0o7777
}

/// Nada secreto en lo que se imprimió ni en los errores. (`client_id` sí sale en la URL.)
fn assert_clean(text: &str, extra: &[&str]) {
    for v in [SECRET, CODE, ACCESS, REFRESH].iter().chain(extra) {
        assert!(!text.contains(v), "`{v}` aparece en: {text}");
    }
}

// ---------------------------------------------------------------- el camino feliz

#[tokio::test]
async fn the_whole_login_stores_the_three_keys_and_keeps_the_rest() {
    let rig = rig(Some("groq = \"gsk_fake-1\"\nopenai = \"oa-1\"\n"));
    let (token_base, captured) = serve(reply(
        200,
        vec![("content-type", "application/json")],
        &token_ok(),
    ))
    .await;
    let out = Shared::default();
    let nav = browser(out.clone(), |state| {
        format!("state={state}&code=4%2F0AFAKE-code_1&scope=x&x=EVILMARKER")
    });
    let mut sink = out.clone();
    run(
        &rig.json,
        &rig.secrets,
        &format!("{token_base}/token"),
        &mut sink,
    )
    .await
    .expect("login");
    let browsed = nav.join().expect("navegador");
    let captured = captured.await.expect("token endpoint");

    // Lo guardado: las tres gcal_* y las demás entradas, en 600.
    assert_eq!(mode(&rig.secrets), 0o600);
    let s = Secrets::load(&rig.secrets).expect("carga");
    let g = s.google().expect("las tres");
    assert_eq!(
        [g.client_id.expose(), g.secret.expose(), g.refresh.expose()],
        [ID, SECRET, REFRESH]
    );
    assert_eq!(
        s.get(ProviderKind::Groq).map(ApiKey::expose),
        Some("gsk_fake-1")
    );
    assert_eq!(
        s.get(ProviderKind::OpenAi).map(ApiKey::expose),
        Some("oa-1")
    );

    // La URL: solo ese scope, y el reto S256 del verifier que se mandó al token endpoint.
    let pairs: Vec<(String, String)> = browsed
        .url
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    let get = |k: &str| {
        pairs
            .iter()
            .find(|(key, _)| key == k)
            .map(|(_, v)| v.clone())
            .unwrap_or_default()
    };
    assert_eq!(
        get("scope"),
        "https://www.googleapis.com/auth/calendar.events.readonly"
    );
    assert_eq!(get("client_id"), ID);

    // El POST del código.
    assert!(
        captured.request_line.starts_with("POST /token "),
        "{}",
        captured.request_line
    );
    assert_eq!(
        captured.header("content-type"),
        Some("application/x-www-form-urlencoded")
    );
    let form: Vec<(String, String)> = Url::parse(&format!(
        "http://x/?{}",
        String::from_utf8_lossy(&captured.body)
    ))
    .expect("cuerpo")
    .query_pairs()
    .map(|(k, v)| (k.into_owned(), v.into_owned()))
    .collect();
    let f = |k: &str| {
        form.iter()
            .find(|(key, _)| key == k)
            .map(|(_, v)| v.clone())
            .unwrap_or_default()
    };
    assert_eq!(form.len(), 6, "{form:?}");
    assert_eq!(f("grant_type"), "authorization_code");
    assert_eq!(f("code"), CODE);
    assert_eq!(f("client_id"), ID);
    assert_eq!(f("client_secret"), SECRET);
    assert_eq!(f("redirect_uri"), get("redirect_uri"));
    let verifier = f("code_verifier");
    assert_eq!(verifier.len(), 43);
    assert_ne!(
        get("state"),
        verifier,
        "state y verifier salen de bytes distintos"
    );
    let challenge = URL_SAFE_NO_PAD.encode(dayana_voice::vad::sha256(verifier.as_bytes()));
    assert_eq!(
        get("code_challenge"),
        challenge,
        "S256 del verifier enviado"
    );

    // La respuesta al navegador: texto fijo, sin repetir nada de la petición.
    assert!(
        browsed.response.starts_with("HTTP/1.1 200"),
        "{}",
        browsed.response
    );
    assert!(
        browsed
            .response
            .to_ascii_lowercase()
            .contains("content-type: text/plain"),
        "{}",
        browsed.response
    );
    assert_eq!(body_of(&browsed.response), BODY);
    for v in ["EVILMARKER", CODE, "prueba"] {
        assert!(!browsed.response.contains(v), "la respuesta repite `{v}`");
    }

    // Lo impreso: la URL, el aviso final, y nada secreto.
    let printed = out.text();
    assert!(printed.contains("Listo. Reinicia Dayana"), "{printed}");
    assert!(
        printed.contains("Reinicia Dayana para que lo use."),
        "{printed}"
    );
    assert!(!printed.contains("systemctl"), "{printed}");
    assert!(
        printed.contains(&rig.json.display().to_string()),
        "{printed}"
    );
    assert_clean(&printed, &[&verifier]);
}

// ---------------------------------------------------------------- los fallos no escriben nada

/// Contestó 400 con el texto fijo y sin repetir nada de lo que mandó el cliente.
fn assert_turned_away(response: &str, sent: &[&str]) {
    assert!(response.starts_with("HTTP/1.1 400"), "{response}");
    assert_eq!(body_of(response), FAIL_BODY);
    for v in sent {
        assert!(
            !response.contains(v),
            "la respuesta repite `{v}`: {response}"
        );
    }
}

#[tokio::test]
async fn a_wrong_state_is_turned_away_and_the_file_stays_byte_identical() {
    let previous = "groq = \"gsk_fake-1\"\n";
    let rig = rig(Some(previous));
    let (token_base, _captured) = serve(reply(200, vec![], &token_ok())).await;
    let out = Shared::default();
    // El `state` malo no termina el login; lo termina un «no» con el `state` bueno.
    let wrong = b"GET /?state=OTRO&code=4%2F0AFAKE-code_1 HTTP/1.1\r\nX-Eco: EVILMARKER\r\n\r\n";
    let nav = browser_after(out.clone(), vec![wrong.to_vec()], |state| {
        format!("error=access_denied&state={state}")
    });
    let mut sink = out.clone();
    let e = run(
        &rig.json,
        &rig.secrets,
        &format!("{token_base}/token"),
        &mut sink,
    )
    .await
    .expect_err("denegado");
    let browsed = nav.join().expect("navegador");
    assert_turned_away(&browsed.junk[0], &["OTRO", "EVILMARKER", CODE]);
    assert_turned_away(&browsed.response, &[]);
    assert!(shown(&e).contains("access_denied"), "{}", shown(&e));
    assert_eq!(fs::read_to_string(&rig.secrets).expect("leer"), previous);
    assert_clean(&shown(&e), &["OTRO"]);
    assert_clean(&out.text(), &[]);
}

#[tokio::test]
async fn foreign_connections_do_not_spoil_the_login() {
    let rig = rig(None);
    let (token_base, _captured) = serve(reply(
        200,
        vec![("content-type", "application/json")],
        &token_ok(),
    ))
    .await;
    let out = Shared::default();
    let mut too_big = b"GET /?pad=".to_vec();
    too_big.extend(std::iter::repeat_n(b'a', 9 * 1024));
    too_big.extend_from_slice(b" HTTP/1.1\r\n\r\n");
    let junk = vec![
        Vec::new(), // un *preconnect* que no manda nada
        b"GET /favicon.ico HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n".to_vec(),
        b"POST /?state=x&code=y HTTP/1.1\r\n\r\n".to_vec(),
        b"\xff\xfe basura".to_vec(),
        too_big,
    ];
    let nav = browser_after(out.clone(), junk, |state| {
        format!("state={state}&code=4%2F0AFAKE-code_1")
    });
    let mut sink = out.clone();
    run(
        &rig.json,
        &rig.secrets,
        &format!("{token_base}/token"),
        &mut sink,
    )
    .await
    .expect("el login sale bien tras la basura");
    let browsed = nav.join().expect("navegador");
    assert_eq!(browsed.junk.len(), 5);
    for r in &browsed.junk {
        assert_turned_away(r, &["favicon", "basura"]);
    }
    assert!(
        browsed.response.starts_with("HTTP/1.1 200"),
        "{}",
        browsed.response
    );
    assert!(
        Secrets::load(&rig.secrets)
            .expect("carga")
            .google()
            .is_some()
    );
}

#[test]
fn the_listener_is_only_on_loopback() {
    let (listener, port) = super::listen().expect("escucha");
    let addr = listener.local_addr().expect("addr");
    assert!(addr.ip().is_loopback(), "{addr}");
    assert_eq!(addr.port(), port);
    assert_ne!(port, 0);
}

// M12: un canje cortado por tiempo pide repetir el login y no se confunde con los 5 min.
#[test]
fn an_exchange_timeout_asks_to_run_the_login_again() {
    use crate::google::GoogleError;
    use crate::providers::http::MSG_TIMEOUT;
    let err = super::exchange_error(GoogleError::Network(MSG_TIMEOUT));
    assert!(matches!(err, super::LoginError::ExchangeTimeout), "{err:?}");
    let text = err.to_string();
    assert!(text.contains("dayana --google-login"), "{text}");
    assert!(!text.contains("--calendar-login"), "{text}");
    assert!(!text.contains("5 minutos"), "{text}");
    let other = super::exchange_error(GoogleError::Network("no se pudo conectar con Google"));
    assert!(matches!(other, super::LoginError::Token(_)), "{other:?}");
}

#[test]
fn root_is_refused() {
    assert!(matches!(super::check_uid(0), Err(super::LoginError::Root)));
    assert!(super::check_uid(1000).is_ok());
}

#[test]
fn the_read_limit_is_for_the_whole_request_not_for_each_read() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let (listener, port) = super::listen().expect("escucha");
    // Un cliente que manda un byte cada 50 ms durante 20 s y nunca acaba la cabecera. Con un plazo
    // por lectura, `read_request` no saltaría mientras siga mandando; con el total, sí.
    const DRIP: Duration = Duration::from_secs(20);
    let stop = Arc::new(AtomicBool::new(false));
    let stop2 = Arc::clone(&stop);
    let drip = std::thread::spawn(move || {
        let mut sock = TcpStream::connect(("127.0.0.1", port)).expect("conecta");
        let end = Instant::now() + DRIP;
        while Instant::now() < end && !stop2.load(Ordering::Relaxed) {
            if sock.write_all(b"G").is_err() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    });
    let (mut sock, _) = listener.accept().expect("acepta");
    let start = Instant::now();
    let e = super::read_request(&mut sock, Duration::from_millis(300)).expect_err("plazo");
    let took = start.elapsed();
    stop.store(true, Ordering::Relaxed);
    assert_eq!(e.kind(), std::io::ErrorKind::TimedOut, "{e}");
    // Margen amplio para una máquina cargada, y aun así muy por debajo de los 20 s del cliente.
    assert!(took < Duration::from_secs(5), "tardó {took:?}");
    drop(sock);
    drip.join().expect("cliente");
}

#[tokio::test]
async fn access_denied_is_an_error_and_writes_nothing() {
    let rig = rig(None);
    let (token_base, _c) = serve(reply(200, vec![], &token_ok())).await;
    let out = Shared::default();
    let nav = browser(out.clone(), |state| {
        format!("error=access_denied&state={state}")
    });
    let mut sink = out.clone();
    let e = run(
        &rig.json,
        &rig.secrets,
        &format!("{token_base}/token"),
        &mut sink,
    )
    .await
    .expect_err("denegado");
    nav.join().expect("navegador");
    assert!(shown(&e).contains("access_denied"), "{}", shown(&e));
    assert!(!rig.secrets.exists(), "no se crea secrets.toml");
}

#[tokio::test]
async fn a_token_response_without_refresh_token_is_a_clear_error_and_writes_nothing() {
    let previous = "groq = \"gsk_fake-1\"\n";
    let no_refresh =
        format!(r#"{{"access_token":"{ACCESS}","expires_in":3599,"token_type":"Bearer"}}"#);
    for existing in [Some(previous), None] {
        let rig = rig(existing);
        let (token_base, _c) = serve(reply(200, vec![], no_refresh.as_bytes())).await;
        let out = Shared::default();
        let nav = browser(out.clone(), |state| {
            format!("state={state}&code=4%2F0AFAKE-code_1")
        });
        let mut sink = out.clone();
        let e = run(
            &rig.json,
            &rig.secrets,
            &format!("{token_base}/token"),
            &mut sink,
        )
        .await
        .expect_err("sin refresh_token");
        nav.join().expect("navegador");
        assert!(
            shown(&e).contains("refresh_token"),
            "debe decir qué falta: {}",
            shown(&e)
        );
        assert_clean(&shown(&e), &[]);
        assert_clean(&out.text(), &[]);
        match existing {
            Some(text) => assert_eq!(fs::read_to_string(&rig.secrets).expect("leer"), text),
            None => assert!(!rig.secrets.exists()),
        }
    }
}

#[tokio::test]
async fn google_errors_at_the_token_endpoint_show_only_the_error_field() {
    let rig = rig(None);
    let body = br#"{"error":"invalid_grant","error_description":"SECRETDESC Bad Request"}"#;
    let (token_base, _c) = serve(reply(400, vec![], body)).await;
    let out = Shared::default();
    let nav = browser(out.clone(), |state| {
        format!("state={state}&code=4%2F0AFAKE-code_1")
    });
    let mut sink = out.clone();
    let e = run(
        &rig.json,
        &rig.secrets,
        &format!("{token_base}/token"),
        &mut sink,
    )
    .await
    .expect_err("rechazado");
    nav.join().expect("navegador");
    assert!(shown(&e).contains("invalid_grant"), "{}", shown(&e));
    assert_clean(&shown(&e), &["SECRETDESC"]);
    assert_clean(&out.text(), &["SECRETDESC"]);
    assert!(!rig.secrets.exists());
}

#[tokio::test]
async fn a_bad_client_json_fails_before_listening_or_printing_a_url() {
    let rig = rig(Some("groq = \"gsk_fake-1\"\n"));
    let web = client_json().replace("\"installed\"", "\"web\"");
    fs::write(&rig.json, web).expect("web");
    let mut out = Shared::default();
    let e = run(
        &rig.json,
        &rig.secrets,
        "http://127.0.0.1:1/token",
        &mut out,
    )
    .await
    .expect_err("JSON de tipo web");
    assert_clean(&shown(&e), &[]);
    assert!(out.text().is_empty(), "no imprimió nada: {:?}", out.text());

    // Un JSON que no existe y uno demasiado grande (más de 64 KiB).
    let missing = rig.json.with_file_name("no-existe.json");
    assert!(
        run(&missing, &rig.secrets, "http://127.0.0.1:1/token", &mut out)
            .await
            .is_err()
    );
    fs::write(&rig.json, vec![b' '; 70 * 1024]).expect("grande");
    assert!(
        run(
            &rig.json,
            &rig.secrets,
            "http://127.0.0.1:1/token",
            &mut out
        )
        .await
        .is_err()
    );
    assert!(out.text().is_empty());
    assert_eq!(
        fs::read_to_string(&rig.secrets).expect("leer"),
        "groq = \"gsk_fake-1\"\n"
    );
}

#[tokio::test]
async fn an_insecure_secrets_file_is_refused_before_listening_and_left_untouched() {
    // Contrato: `run` carga el secrets.toml que ya hay ANTES de abrir el puerto, para no gastar
    // un consentimiento de Google si luego no se puede guardar. Por eso no hay «navegador».
    let previous = "groq = \"gsk_fake-1\"\n";
    let rig = rig(Some(previous));
    fs::set_permissions(&rig.secrets, fs::Permissions::from_mode(0o644)).expect("chmod");
    let mut out = Shared::default();
    let e = run(
        &rig.json,
        &rig.secrets,
        "http://127.0.0.1:1/token",
        &mut out,
    )
    .await
    .expect_err("permisos inseguros");
    assert_clean(&shown(&e), &[]);
    assert!(
        out.text().is_empty(),
        "no imprimió ninguna URL: {:?}",
        out.text()
    );
    assert_eq!(fs::read_to_string(&rig.secrets).expect("leer"), previous);
    assert_eq!(mode(&rig.secrets), 0o644);
}

// ---------------------------------------------------------------- M1 de la G2 de F5-U05b

/// Sin `~/.config/dayana/`, `run` la crea en 0700 antes de abrir el puerto y el login se guarda.
#[tokio::test]
async fn a_missing_config_dir_is_created_private_and_the_login_is_saved() {
    let rig = rig(None);
    let dir = rig.secrets.with_file_name("nueva").join("dayana");
    let secrets = dir.join("secrets.toml");
    let (token_base, _captured) = serve(reply(
        200,
        vec![("content-type", "application/json")],
        &token_ok(),
    ))
    .await;
    let out = Shared::default();
    let nav = browser(out.clone(), |state| {
        format!("state={state}&code=4%2F0AFAKE-code_1")
    });
    let mut sink = out.clone();
    run(
        &rig.json,
        &secrets,
        &format!("{token_base}/token"),
        &mut sink,
    )
    .await
    .expect("login");
    nav.join().expect("navegador");
    assert_eq!(mode(&dir), 0o700);
    assert_eq!(mode(&secrets), 0o600);
    assert!(Secrets::load(&secrets).expect("carga").google().is_some());
}

/// Si la carpeta de `secrets.toml` es un enlace, error claro antes de abrir el puerto y sin URL.
#[tokio::test]
async fn a_config_dir_that_is_a_symlink_fails_before_listening() {
    let rig = rig(None);
    let real = rig.secrets.with_file_name("real");
    fs::create_dir(&real).expect("real");
    let link = rig.secrets.with_file_name("enlace");
    std::os::unix::fs::symlink(&real, &link).expect("enlace");
    let mut out = Shared::default();
    let e = run(
        &rig.json,
        &link.join("secrets.toml"),
        "http://127.0.0.1:1/token",
        &mut out,
    )
    .await
    .expect_err("enlace");
    assert!(shown(&e).contains("enlace simbólico"), "{}", shown(&e));
    assert!(
        out.text().is_empty(),
        "no imprimió ninguna URL: {:?}",
        out.text()
    );
    assert!(!real.join("secrets.toml").exists());
}

// ---------------------------------------------------------------- MB-10a: prepare y finish
//
// Contrato fijado (RED; ADR-44, ADR-49, V-2):
// - `prepare(json: Option<&Path>, secrets_path: &Path, apps: &[GoogleApp]) -> Result<PendingLogin,
//   LoginError>` (síncrona): comprueba root, el JSON (o, sin JSON, el cliente de `secrets.toml`
//   aunque no tenga `gcal_refresh`), la carpeta y `secrets.toml`, y abre el puerto en loopback.
//   Sin JSON y sin cliente guardado, `LoginError::NoClient`.
// - `PendingLogin`: `url(&self) -> &str` (la de consentimiento), `port(&self) -> u16` y un campo
//   privado `wait: Duration` (5 min; las pruebas lo acortan). No lleva secretos en `Debug`.
// - `finish(pending, token_url: &str, cancel: Arc<AtomicBool>, out: &mut impl Write) -> Result<(),
//   LoginError>` (async): espera la redirección en `spawn_blocking`, con `poll` de 1 s que mira
//   `cancel` (`LoginError::Cancelled`) y el plazo `wait` (`LoginError::Timeout`); canjea el código;
//   solo si llega bien escribe el trío y `gcal_since` (`save_google_since`); imprime
//   «Concedido: <apps>» y «Falta: <apps>».
// - `run(json: Option<&Path>, secrets_path, token_url, apps: &[GoogleApp], out)` es el CLI: imprime
//   la URL, llama a `prepare` y `finish` (con una bandera que nunca se levanta) y el aviso final.
// - Nuevos `LoginError::NoClient` y `LoginError::Cancelled`; ningún texto nombra `--calendar-login`.

use std::sync::atomic::AtomicBool;

const OLD_TRIO: &str = "gcal_client_id = \"123-abc.apps.googleusercontent.com\"\ngcal_secret = \"GOCSPX-fake_secret\"\ngcal_refresh = \"1//0gOLD_refresh\"\ngcal_since = \"1700000000\"\n";
const CLIENT_ONLY: &str = "gcal_client_id = \"123-abc.apps.googleusercontent.com\"\ngcal_secret = \"GOCSPX-fake_secret\"\n";
const CAL_SCOPE: &str = "https://www.googleapis.com/auth/calendar.events.readonly";

fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("reloj")
        .as_secs()
}

fn query_of(url: &Url) -> Vec<(String, String)> {
    url.query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect()
}

#[test]
fn prepare_with_a_bad_json_fails_without_showing_its_content() {
    let previous = "groq = \"gsk_fake-1\"\n";
    let rig = rig(Some(previous));
    fs::write(&rig.json, "{ SECRETO-DEL-JSON ").expect("json roto");
    let e = prepare(Some(&rig.json), &rig.secrets, &[GoogleApp::Calendar]).expect_err("JSON roto");
    assert!(matches!(e, LoginError::ClientJson(_)), "{e:?}");
    assert_clean(&shown(&e), &["SECRETO-DEL-JSON"]);
    assert_eq!(fs::read_to_string(&rig.secrets).expect("leer"), previous);
}

#[test]
fn prepare_without_json_and_without_a_stored_client_is_an_error() {
    // Sin `secrets.toml`, con otras claves y con un trío parcial sin secret: en ningún caso hay cliente.
    for previous in [
        None,
        Some("groq = \"gsk_fake-1\"\n"),
        Some("gcal_client_id = \"123-abc.apps.googleusercontent.com\"\n"),
    ] {
        let rig = rig(previous);
        let e = prepare(None, &rig.secrets, &[GoogleApp::Calendar]).expect_err("sin cliente");
        assert!(matches!(e, LoginError::NoClient), "{previous:?}: {e:?}");
        assert!(!e.to_string().contains("--calendar-login"));
    }
}

#[test]
fn prepare_without_json_uses_the_stored_client_even_if_disconnected() {
    // «Desconectada» = solo el cliente. «Reconectar» con el trío entero también vale.
    for previous in [CLIENT_ONLY, OLD_TRIO] {
        let rig = rig(Some(previous));
        let p =
            prepare(None, &rig.secrets, &[GoogleApp::Calendar]).expect("usa el cliente guardado");
        let url = Url::parse(p.url()).expect("URL");
        let pairs = query_of(&url);
        assert!(
            pairs.contains(&("client_id".to_owned(), ID.to_owned())),
            "{pairs:?}"
        );
        assert!(!p.url().contains(SECRET), "el secret no va en la URL");
        assert_eq!(
            fs::read_to_string(&rig.secrets).expect("leer"),
            previous,
            "preparar no escribe"
        );
    }
}

#[test]
fn the_consent_url_has_client_pkce_state_and_the_scope_of_the_chosen_apps_but_no_secret() {
    let rig = rig(None);
    let p = prepare(Some(&rig.json), &rig.secrets, &[GoogleApp::Calendar]).expect("prepara");
    let url = Url::parse(p.url()).expect("URL");
    assert_eq!(url.host_str(), Some("accounts.google.com"));
    let pairs = query_of(&url);
    let get = |k: &str| {
        pairs
            .iter()
            .find(|(key, _)| key == k)
            .map(|(_, v)| v.clone())
    };
    assert_eq!(get("client_id").as_deref(), Some(ID));
    assert_eq!(get("response_type").as_deref(), Some("code"));
    assert_eq!(get("access_type").as_deref(), Some("offline"));
    assert_eq!(get("prompt").as_deref(), Some("consent"));
    assert_eq!(get("code_challenge_method").as_deref(), Some("S256"));
    assert_eq!(get("code_challenge").map(|c| c.len()), Some(43));
    assert!(get("state").is_some_and(|s| !s.is_empty()));
    // V-2: cada login pide la lista completa (permisos separados por espacio) y no hay incremental.
    assert_eq!(get("scope").as_deref(), Some(CAL_SCOPE));
    assert!(
        pairs.iter().all(|(k, _)| k != "include_granted_scopes"),
        "{pairs:?}"
    );
    assert!(!p.url().contains("include_granted_scopes"));
    // El redirect es el puerto abierto, en loopback.
    assert_eq!(
        get("redirect_uri").as_deref(),
        Some(format!("http://127.0.0.1:{}", p.port()).as_str())
    );
    assert!(!p.url().contains(SECRET), "{}", p.url());
    assert!(!format!("{p:?}").contains(SECRET));
}

#[tokio::test]
async fn finish_waits_off_the_runtime_thread_and_stops_when_the_flag_is_raised() {
    let previous = "groq = \"gsk_fake-1\"\n";
    let rig = rig(Some(previous));
    let mut p = prepare(Some(&rig.json), &rig.secrets, &[GoogleApp::Calendar]).expect("prepara");
    // Si `finish` bloqueara el hilo (el runtime de la prueba es de un solo hilo), la bandera nunca se
    // levantaría y saldría `Timeout`, no `Cancelled`.
    p.wait = Duration::from_secs(8);
    let cancel = Arc::new(AtomicBool::new(false));
    let raise = {
        let cancel = Arc::clone(&cancel);
        async move {
            tokio::time::sleep(Duration::from_millis(1300)).await;
            cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    };
    let started = Instant::now();
    let mut out = Shared::default();
    let (res, ()) = tokio::join!(
        finish(p, "http://127.0.0.1:1/token", Arc::clone(&cancel), &mut out),
        raise
    );
    let e = res.expect_err("cancelado");
    assert!(matches!(e, LoginError::Cancelled), "{e:?}");
    // El `poll` es de 1 s: se nota la bandera en el siguiente tic, no a los 8 s.
    let took = started.elapsed();
    assert!(took >= Duration::from_millis(1200), "{took:?}");
    assert!(took < Duration::from_secs(4), "{took:?}");
    assert_eq!(fs::read_to_string(&rig.secrets).expect("leer"), previous);
}

#[tokio::test]
async fn finish_gives_up_when_the_wait_is_over() {
    let previous = "groq = \"gsk_fake-1\"\n";
    let rig = rig(Some(previous));
    let mut p = prepare(Some(&rig.json), &rig.secrets, &[GoogleApp::Calendar]).expect("prepara");
    p.wait = Duration::from_secs(2); // en producción, 5 minutos
    let started = Instant::now();
    let mut out = Shared::default();
    let e = finish(
        p,
        "http://127.0.0.1:1/token",
        Arc::new(AtomicBool::new(false)),
        &mut out,
    )
    .await
    .expect_err("plazo");
    assert!(matches!(e, LoginError::Timeout), "{e:?}");
    let took = started.elapsed();
    assert!(took >= Duration::from_millis(1900), "{took:?}");
    assert!(took < Duration::from_secs(5), "{took:?}");
    assert_eq!(fs::read_to_string(&rig.secrets).expect("leer"), previous);
}

#[tokio::test]
async fn a_failed_login_leaves_the_stored_account_byte_for_byte_as_it_was() {
    let previous = format!("groq = \"gsk_fake-1\"\n{OLD_TRIO}");
    let no_refresh = token_ok_without_refresh();
    let replies = [
        (400, br#"{"error":"invalid_grant"}"#.to_vec()),
        (200, no_refresh),
        (500, b"{}".to_vec()),
    ];
    for (status, body) in replies {
        let rig = rig(Some(&previous));
        let (token_base, _captured) = serve(reply(
            status,
            vec![("content-type", "application/json")],
            &body,
        ))
        .await;
        let out = Shared::default();
        let nav = browser(out.clone(), |state| {
            format!("state={state}&code=4%2F0AFAKE-code_1")
        });
        let mut sink = out.clone();
        let res = run(
            &rig.json,
            &rig.secrets,
            &format!("{token_base}/token"),
            &mut sink,
        )
        .await;
        nav.join().expect("navegador");
        assert!(res.is_err(), "{status}");
        assert_eq!(
            fs::read_to_string(&rig.secrets).expect("leer"),
            previous,
            "{status}: el token viejo sigue igual"
        );
        assert_eq!(mode(&rig.secrets), 0o600);
        assert!(!res.err().is_some_and(|e| shown(&e).contains("OLD_refresh")));
    }
}

fn token_ok_without_refresh() -> Vec<u8> {
    format!(
        r#"{{"access_token":"{ACCESS}","expires_in":3599,"scope":"{CAL_SCOPE}","token_type":"Bearer"}}"#
    )
    .into_bytes()
}

#[tokio::test]
async fn a_good_login_writes_the_trio_and_the_unix_time_it_was_made() {
    let rig = rig(Some("groq = \"gsk_fake-1\"\n"));
    let (token_base, _captured) = serve(reply(
        200,
        vec![("content-type", "application/json")],
        &token_ok(),
    ))
    .await;
    let out = Shared::default();
    let nav = browser(out.clone(), |state| {
        format!("state={state}&code=4%2F0AFAKE-code_1")
    });
    let mut sink = out.clone();
    let before = now_unix();
    run(
        &rig.json,
        &rig.secrets,
        &format!("{token_base}/token"),
        &mut sink,
    )
    .await
    .expect("login");
    let after = now_unix();
    nav.join().expect("navegador");
    let s = Secrets::load(&rig.secrets).expect("carga");
    assert_eq!(s.google().expect("trío").refresh.expose(), REFRESH);
    let since = s.gcal_since().expect("gcal_since");
    assert!(
        (before..=after).contains(&since),
        "{before} {since} {after}"
    );
    assert_eq!(mode(&rig.secrets), 0o600);
    // Lo impreso: lo concedido, y nada de lo que falta.
    let printed = out.text();
    assert!(printed.contains("Concedido: Calendar"), "{printed}");
    assert!(!printed.contains("Falta: Calendar"), "{printed}");
    assert_clean(&printed, &[]);
}

#[tokio::test]
async fn a_token_without_the_asked_permission_is_saved_and_says_what_is_missing() {
    let rig = rig(None);
    let body = String::from_utf8(token_ok())
        .expect("utf8")
        .replace(CAL_SCOPE, "https://www.googleapis.com/auth/otro.permiso")
        .into_bytes();
    let (token_base, _captured) = serve(reply(
        200,
        vec![("content-type", "application/json")],
        &body,
    ))
    .await;
    let out = Shared::default();
    let nav = browser(out.clone(), |state| {
        format!("state={state}&code=4%2F0AFAKE-code_1")
    });
    let mut sink = out.clone();
    run(
        &rig.json,
        &rig.secrets,
        &format!("{token_base}/token"),
        &mut sink,
    )
    .await
    .expect("el login sale bien aunque falte un permiso");
    nav.join().expect("navegador");
    let printed = out.text();
    assert!(printed.contains("Falta: Calendar"), "{printed}");
    assert!(!printed.contains("Concedido: Calendar"), "{printed}");
    assert!(
        Secrets::load(&rig.secrets)
            .expect("carga")
            .google()
            .is_some()
    );
}

#[tokio::test]
async fn reconnecting_without_a_json_reuses_the_stored_client() {
    let rig = rig(Some(&format!("groq = \"gsk_fake-1\"\n{CLIENT_ONLY}")));
    let (token_base, captured) = serve(reply(
        200,
        vec![("content-type", "application/json")],
        &token_ok(),
    ))
    .await;
    let out = Shared::default();
    let nav = browser(out.clone(), |state| {
        format!("state={state}&code=4%2F0AFAKE-code_1")
    });
    let mut sink = out.clone();
    full(
        None,
        &rig.secrets,
        &format!("{token_base}/token"),
        &[GoogleApp::Calendar],
        &mut sink,
    )
    .await
    .expect("reconecta");
    nav.join().expect("navegador");
    let captured = captured.await.expect("token endpoint");
    let body = String::from_utf8_lossy(&captured.body).into_owned();
    assert!(body.contains(&format!("client_secret={SECRET}")), "{body}");
    let s = Secrets::load(&rig.secrets).expect("carga");
    let g = s.google().expect("trío");
    assert_eq!(
        [g.client_id.expose(), g.secret.expose(), g.refresh.expose()],
        [ID, SECRET, REFRESH]
    );
    assert_eq!(
        s.get(ProviderKind::Groq).map(ApiKey::expose),
        Some("gsk_fake-1")
    );
}

#[test]
fn no_login_error_names_the_old_command() {
    for e in [
        LoginError::Root,
        LoginError::Timeout,
        LoginError::ExchangeTimeout,
        LoginError::NoRefreshToken,
        LoginError::NoClient,
        LoginError::Cancelled,
        LoginError::NoApps,
    ] {
        assert!(!e.to_string().contains("--calendar-login"), "{e}");
    }
}

// ---------------------------------------------------------------- G2 de MB-10a

#[test]
fn prepare_refuses_an_empty_list_of_apps_and_drops_repeated_ones() {
    let rig = rig(None);
    let e = prepare(Some(&rig.json), &rig.secrets, &[]).expect_err("sin apps");
    assert!(matches!(e, LoginError::NoApps), "{e:?}");
    assert!(!rig.secrets.exists());
    let p = prepare(
        Some(&rig.json),
        &rig.secrets,
        &[GoogleApp::Calendar, GoogleApp::Calendar],
    )
    .expect("prepara");
    let url = Url::parse(p.url()).expect("URL");
    let scope = query_of(&url)
        .into_iter()
        .find(|(k, _)| k == "scope")
        .map(|(_, v)| v);
    assert_eq!(
        scope.as_deref(),
        Some(CAL_SCOPE),
        "el permiso, una sola vez"
    );
}

// ---------------------------------------------------------------- MC-05: Gmail con dos permisos

const GMAIL_SEND: &str = "https://www.googleapis.com/auth/gmail.send";
const GMAIL_READ: &str = "https://www.googleapis.com/auth/gmail.readonly";
const GMAIL_COMPOSE: &str = "https://www.googleapis.com/auth/gmail.compose";

/// Elegir Gmail pide enviar, leer y redactar (MC-06), los tres, en un solo `scope` separado por espacios.
#[test]
fn choosing_gmail_asks_for_send_read_and_compose_together() {
    let rig = rig(None);
    let p = prepare(Some(&rig.json), &rig.secrets, &[GoogleApp::Gmail]).expect("prepara");
    let scope = query_of(&Url::parse(p.url()).expect("URL"))
        .into_iter()
        .find(|(k, _)| k == "scope")
        .map(|(_, v)| v);
    assert_eq!(
        scope.as_deref(),
        Some(format!("{GMAIL_SEND} {GMAIL_READ} {GMAIL_COMPOSE}").as_str())
    );
}

/// El *login* de `apps` con un token que concede `granted`; lo que imprime.
async fn login_printing(apps: &[GoogleApp], granted: &str) -> String {
    let rig = rig(None);
    let body = String::from_utf8(token_ok())
        .expect("utf8")
        .replace(CAL_SCOPE, granted)
        .into_bytes();
    let (token_base, _captured) = serve(reply(
        200,
        vec![("content-type", "application/json")],
        &body,
    ))
    .await;
    let out = Shared::default();
    let nav = browser(out.clone(), |state| {
        format!("state={state}&code=4%2F0AFAKE-code_1")
    });
    let mut sink = out.clone();
    full(
        Some(&rig.json),
        &rig.secrets,
        &format!("{token_base}/token"),
        apps,
        &mut sink,
    )
    .await
    .expect("el login sale bien aunque falte un permiso");
    nav.join().expect("navegador");
    out.text()
}

/// Con solo `gmail.send` concedido, Gmail está a medias: dice «Falta: Gmail», no «Concedido».
#[tokio::test]
async fn gmail_with_only_one_of_its_two_permissions_says_it_is_missing() {
    let printed = login_printing(&[GoogleApp::Gmail], GMAIL_SEND).await;
    assert!(printed.contains("Falta: Gmail"), "{printed}");
    assert!(!printed.contains("Concedido: Gmail"), "{printed}");
}

/// Con los tres permisos de Gmail (MC-06 añade `gmail.compose`), «Concedido: Gmail» y nada falta.
#[tokio::test]
async fn gmail_with_all_its_permissions_is_granted() {
    let printed = login_printing(
        &[GoogleApp::Gmail],
        &format!("{GMAIL_READ} {GMAIL_SEND} {GMAIL_COMPOSE}"),
    )
    .await;
    assert!(printed.contains("Concedido: Gmail"), "{printed}");
    assert!(!printed.contains("Falta:"), "{printed}");
}

/// Calendar y Drive enteros y Gmail a medias: las dos primeras concedidas y solo falta Gmail.
#[tokio::test]
async fn calendar_and_drive_granted_with_gmail_half_says_only_gmail_is_missing() {
    const DRIVE_SCOPE: &str = "https://www.googleapis.com/auth/drive";
    let printed = login_printing(
        &[GoogleApp::Calendar, GoogleApp::Gmail, GoogleApp::Drive],
        &format!("{CAL_SCOPE} {GMAIL_READ} {DRIVE_SCOPE}"),
    )
    .await;
    assert!(printed.contains("Concedido: Calendar, Drive"), "{printed}");
    assert!(printed.contains("Falta: Gmail."), "{printed}");
}

/// R-2: si se suelta el futuro de `finish` (la tarea se aborta), la espera bloqueante ve la bandera
/// en el siguiente `poll` y suelta el puerto.
#[tokio::test]
async fn aborting_finish_frees_the_port() {
    let rig = rig(None);
    let mut p = prepare(Some(&rig.json), &rig.secrets, &[GoogleApp::Calendar]).expect("prepara");
    p.wait = Duration::from_secs(30);
    let port = p.port();
    let task = tokio::spawn(async move {
        let mut out = Shared::default();
        finish(
            p,
            "http://127.0.0.1:1/token",
            Arc::new(AtomicBool::new(false)),
            &mut out,
        )
        .await
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    task.abort();
    let started = Instant::now();
    while std::net::TcpListener::bind(("127.0.0.1", port)).is_err() {
        assert!(
            started.elapsed() < Duration::from_secs(4),
            "el puerto sigue ocupado tras abortar"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test]
async fn a_token_without_scope_says_google_did_not_tell_and_still_saves() {
    let rig = rig(None);
    let body = format!(
        r#"{{"access_token":"{ACCESS}","expires_in":3599,"refresh_token":"{REFRESH}","token_type":"Bearer"}}"#
    );
    let (token_base, _captured) = serve(reply(
        200,
        vec![("content-type", "application/json")],
        body.as_bytes(),
    ))
    .await;
    let out = Shared::default();
    let nav = browser(out.clone(), |state| {
        format!("state={state}&code=4%2F0AFAKE-code_1")
    });
    let mut sink = out.clone();
    run(
        &rig.json,
        &rig.secrets,
        &format!("{token_base}/token"),
        &mut sink,
    )
    .await
    .expect("el login sale bien");
    nav.join().expect("navegador");
    let printed = out.text();
    assert!(
        printed.contains("Google no dijo qué permisos concedió"),
        "{printed}"
    );
    assert!(!printed.contains("Falta:"), "{printed}");
    assert!(!printed.contains("Concedido:"), "{printed}");
    assert!(
        Secrets::load(&rig.secrets)
            .expect("carga")
            .google()
            .is_some()
    );
}

/// PT-M1: un login bueno sobre una cuenta ya conectada sustituye el *refresh token* y adelanta
/// `gcal_since`.
#[tokio::test]
async fn a_good_login_over_an_old_account_replaces_the_refresh_and_moves_since_forward() {
    let rig = rig(Some(&format!("groq = \"gsk_fake-1\"\n{OLD_TRIO}")));
    let (token_base, _captured) = serve(reply(
        200,
        vec![("content-type", "application/json")],
        &token_ok(),
    ))
    .await;
    let out = Shared::default();
    let nav = browser(out.clone(), |state| {
        format!("state={state}&code=4%2F0AFAKE-code_1")
    });
    let mut sink = out.clone();
    let before = now_unix();
    run(
        &rig.json,
        &rig.secrets,
        &format!("{token_base}/token"),
        &mut sink,
    )
    .await
    .expect("login");
    nav.join().expect("navegador");
    let s = Secrets::load(&rig.secrets).expect("carga");
    assert_eq!(s.google().expect("trío").refresh.expose(), REFRESH);
    let since = s.gcal_since().expect("gcal_since");
    assert!(since >= before && since > 1_700_000_000, "{since}");
    assert_eq!(
        s.get(ProviderKind::Groq).map(ApiKey::expose),
        Some("gsk_fake-1")
    );
    assert!(
        !fs::read_to_string(&rig.secrets)
            .expect("leer")
            .contains("OLD_refresh")
    );
}
