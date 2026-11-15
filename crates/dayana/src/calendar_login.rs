//! `dayana --calendar-login <client_secret_….json>` (F5-U05a, ADR-33, F5.3): el primer
//! consentimiento de Google Calendar con *loopback* + PKCE. Imprime la URL (no abre el navegador),
//! espera la redirección en `127.0.0.1` (una conexión ajena, como un *preconnect* o
//! `/favicon.ico`, recibe un 400 y se sigue esperando), cambia el código por el *refresh token* y lo guarda en
//! `secrets.toml` (600). Nunca imprime un *token*, el *secret* ni el código.

use std::fs::File;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::Path;
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use dayana_common::config::{ReadError, read_small_file};
use dayana_common::secrets::{
    ApiKey, GoogleCreds, SaveKeyError, Secrets, SecretsError, is_valid_key, save_google,
};
use reqwest::Url;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;
use serde::Deserialize;

use crate::calendar::{CalendarError, google_code, post_token};
use crate::daemon::ensure_private_dir;
use crate::providers::http::{CONNECT_TIMEOUT, MSG_TIMEOUT, TOTAL_TIMEOUT, http_client};

/// Pantalla de consentimiento de Google.
const AUTH_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
/// El único *scope*: leer eventos (C4). Nunca `calendar.readonly` ni `cloud-platform`.
const SCOPE: &str = "https://www.googleapis.com/auth/calendar.events.readonly";
/// Tope de la petición del navegador.
const MAX_REQUEST: usize = 8 * 1024;
/// Plazo para que el usuario acepte en el navegador.
const WAIT: Duration = Duration::from_secs(5 * 60);
/// Plazo total para leer la petición de una conexión (y de cada escritura de la respuesta).
const IO_TIMEOUT: Duration = Duration::from_secs(10);
/// Respuestas fijas al navegador: nunca repiten nada de la petición.
const REPLY_OK: &str = "Dayana: Google Calendar conectado. Ya puedes cerrar esta pestaña";
const REPLY_FAIL: &str = "Dayana: no se pudo conectar Google Calendar. Mira la terminal";

/// Por qué no vale el JSON del cliente. Nunca lleva un valor del archivo.
#[derive(Debug, thiserror::Error)]
pub enum ClientJsonError {
    #[error(
        "el JSON no es de un cliente OAuth «Aplicación de escritorio» (falta `installed` con `client_id` y `client_secret`)"
    )]
    NotInstalled,
    #[error(
        "el `client_id` o el `client_secret` del JSON está vacío o tiene caracteres no válidos: vuelve a descargarlo"
    )]
    BadValue,
}

/// Por qué no vale la redirección del navegador. Nunca lleva el código ni el `state`.
#[derive(Debug, thiserror::Error)]
pub enum RedirectError {
    #[error("la petición del navegador pasa de 8 KiB")]
    TooLarge,
    #[error("la petición del navegador no es un GET de HTTP")]
    NotGet,
    #[error("el `state` de la redirección no coincide: no es la respuesta a esta conexión")]
    State,
    #[error("Google no dio permiso: {0}")]
    Denied(String),
    #[error("la redirección no trae el código de autorización")]
    NoCode,
    #[error("la redirección repite `code`, `state` o `error`")]
    Repeated,
}

/// Por qué no terminó el *login*. Ningún texto lleva un secreto.
#[derive(Debug, thiserror::Error)]
pub enum LoginError {
    #[error("no ejecutes `dayana --calendar-login` como root")]
    Root,
    #[error("no se pudo leer {}: {reason}", path.display())]
    ReadJson {
        path: std::path::PathBuf,
        reason: String,
    },
    #[error(transparent)]
    ClientJson(#[from] ClientJsonError),
    #[error("no se puede guardar en secrets.toml: {0}")]
    Secrets(#[from] SaveKeyError),
    #[error("{0}")]
    Io(String),
    #[error("no llegó el navegador en 5 minutos: vuelve a ejecutar `dayana --calendar-login`")]
    Timeout,
    /// Se agotó el plazo de la petición que canjea el código; no es el `Timeout` del navegador.
    #[error(
        "Google tardó demasiado en canjear el código: vuelve a ejecutar `dayana --calendar-login`"
    )]
    ExchangeTimeout,
    #[error(transparent)]
    Redirect(#[from] RedirectError),
    #[error("{0}")]
    Token(#[from] CalendarError),
    #[error(
        "Google no devolvió un refresh_token: quita el acceso de Dayana en tu cuenta de Google y vuelve a ejecutar `dayana --calendar-login`"
    )]
    NoRefreshToken,
}

/// Un plazo agotado al canjear el código da su propio texto; el resto de errores, tal cual.
fn exchange_error(e: CalendarError) -> LoginError {
    match e {
        CalendarError::Network(t) if t == MSG_TIMEOUT => LoginError::ExchangeTimeout,
        e => LoginError::Token(e),
    }
}

fn io_error(what: &str) -> impl Fn(io::Error) -> LoginError + '_ {
    move |e| LoginError::Io(format!("{what}: {e}"))
}

#[derive(Deserialize)]
struct ClientFile {
    installed: Option<Installed>,
}

#[derive(Deserialize)]
struct Installed {
    client_id: Option<String>,
    client_secret: Option<String>,
}

/// `installed.client_id` e `installed.client_secret` del JSON que descarga Google Cloud.
pub fn parse_client_json(bytes: &[u8]) -> Result<(ApiKey, ApiKey), ClientJsonError> {
    // El error de serde cita el texto: se cambia por uno fijo.
    let file: ClientFile =
        serde_json::from_slice(bytes).map_err(|_| ClientJsonError::NotInstalled)?;
    let Some(Installed {
        client_id: Some(id),
        client_secret: Some(secret),
    }) = file.installed
    else {
        return Err(ClientJsonError::NotInstalled);
    };
    if !is_valid_key(&id) || !is_valid_key(&secret) {
        return Err(ClientJsonError::BadValue);
    }
    Ok((ApiKey::new(id), ApiKey::new(secret)))
}

/// `(verifier, challenge)` de PKCE (RFC 7636, S256) a partir de 32 bytes aleatorios.
pub fn pkce(random: &[u8; 32]) -> (String, String) {
    let verifier = URL_SAFE_NO_PAD.encode(random);
    let challenge = URL_SAFE_NO_PAD.encode(dayana_voice::vad::sha256(verifier.as_bytes()));
    (verifier, challenge)
}

/// La URL de consentimiento: un solo *scope*, *offline* (para tener *refresh token*) y PKCE.
#[allow(clippy::expect_used)] // `AUTH_URL` es un literal válido (lo prueba `auth_url_…`): no puede fallar.
pub fn auth_url(client_id: &str, port: u16, state: &str, challenge: &str) -> String {
    // CC-03, `expect` justificado: `AUTH_URL` es una constante del código, no un dato de fuera, y
    // `auth_url_…` comprueba que se analiza; si fallara sería un error del programa, no del usuario.
    let mut url = Url::parse(AUTH_URL).expect("AUTH_URL es una URL válida");
    url.query_pairs_mut()
        .append_pair("client_id", client_id)
        .append_pair("redirect_uri", &redirect_uri(port))
        .append_pair("response_type", "code")
        .append_pair("scope", SCOPE)
        .append_pair("access_type", "offline")
        .append_pair("prompt", "consent")
        .append_pair("code_challenge", challenge)
        .append_pair("code_challenge_method", "S256")
        .append_pair("state", state);
    url.into()
}

fn redirect_uri(port: u16) -> String {
    format!("http://127.0.0.1:{port}")
}

/// El `code` de la petición del navegador (`GET /?state=…&code=…`). El `state` tiene que ser
/// `state`; un `error=…` de Google se devuelve con su código filtrado.
pub fn parse_redirect(request: &[u8], state: &str) -> Result<String, RedirectError> {
    if request.len() > MAX_REQUEST {
        return Err(RedirectError::TooLarge);
    }
    let text = std::str::from_utf8(request).map_err(|_| RedirectError::NotGet)?;
    // `split` siempre da al menos un trozo.
    let line = text.split("\r\n").next().unwrap_or_default();
    let mut parts = line.split(' ');
    let (Some("GET"), Some(target), Some(version)) = (parts.next(), parts.next(), parts.next())
    else {
        return Err(RedirectError::NotGet);
    };
    if !target.starts_with('/') || !version.starts_with("HTTP/") {
        return Err(RedirectError::NotGet);
    }
    let url =
        Url::parse(&format!("http://127.0.0.1{target}")).map_err(|_| RedirectError::NotGet)?;
    let (mut code, mut got_state, mut error) = (None, None, None);
    for (k, v) in url.query_pairs() {
        let slot = match k.as_ref() {
            "code" => &mut code,
            "state" => &mut got_state,
            "error" => &mut error,
            _ => continue,
        };
        if slot.replace(v.into_owned()).is_some() {
            return Err(RedirectError::Repeated);
        }
    }
    if got_state.as_deref() != Some(state) {
        return Err(RedirectError::State);
    }
    if let Some(error) = error {
        return Err(RedirectError::Denied(google_code(&error)));
    }
    code.filter(|c| !c.is_empty()).ok_or(RedirectError::NoCode)
}

/// El *login* entero. `token_url` es [`crate::calendar::TOKEN_URL`] en producción. Antes de abrir
/// el puerto comprueba el JSON y que el `secrets.toml` que hay se puede cargar: así un fallo no
/// gasta un consentimiento de Google.
pub async fn run(
    json_path: &Path,
    secrets_path: &Path,
    token_url: &str,
    out: &mut impl Write,
) -> Result<(), LoginError> {
    check_uid(rustix::process::getuid().as_raw())?;
    let read_json = |reason: &str| LoginError::ReadJson {
        path: json_path.to_path_buf(),
        reason: reason.to_owned(),
    };
    let bytes = read_small_file(
        json_path,
        |_| Ok(()),
        |e| match e {
            ReadError::Io(e) => read_json(&e.to_string()),
            ReadError::NotAFile => read_json("no es un archivo normal"),
            ReadError::TooLarge => read_json("pasa de 64 KiB"),
        },
    )?;
    let (client_id, secret) = parse_client_json(&bytes)?;
    // Antes del puerto: sin la carpeta, el consentimiento se gastaría y no se podría guardar.
    if let Some(dir) = secrets_path.parent().filter(|d| !d.as_os_str().is_empty()) {
        ensure_private_dir(dir).map_err(|e| LoginError::Io(e.to_string()))?;
    }
    match Secrets::load(secrets_path) {
        Ok(_) => {}
        Err(SecretsError::Io { source, .. }) if source.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(SaveKeyError::Load(e).into()),
    }

    let (state_bytes, verifier_bytes) = (urandom()?, urandom()?);
    let state = URL_SAFE_NO_PAD.encode(state_bytes);
    let (verifier, challenge) = pkce(&verifier_bytes);
    let (listener, port) = listen().map_err(io_error("no se pudo abrir el puerto local"))?;
    let printed = writeln!(
        out,
        "Abre esta dirección en el navegador de este PC y acepta el acceso de solo lectura a Google Calendar:\n\n{}\n\nEsperando la respuesta (5 minutos como mucho)…",
        auth_url(client_id.expose(), port, &state, &challenge)
    )
    .and_then(|()| out.flush());
    printed.map_err(io_error("no se pudo escribir en la terminal"))?;

    // shortcut: espera bloqueando el hilo del runtime; es un modo de un solo uso que no corre nada más a la vez. Pasarlo a spawn_blocking si algún día comparte runtime con el demonio.
    let deadline = Instant::now() + WAIT;
    let (mut sock, code) = loop {
        let mut sock = accept_one(&listener, deadline)?;
        let parsed = match read_request(&mut sock, IO_TIMEOUT) {
            Ok(request) => parse_redirect(&request, &state),
            Err(e) => {
                turn_away(&mut sock, &format!("no se pudo leer la petición: {e}"));
                continue;
            }
        };
        match parsed {
            Ok(code) => break (sock, Ok(code)),
            // Con el `state` bueno: la respuesta de Google a esta conexión, aunque sea un «no».
            Err(e @ (RedirectError::Denied(_) | RedirectError::NoCode)) => break (sock, Err(e)),
            Err(e) => turn_away(&mut sock, &e.to_string()),
        }
    };
    let result: Result<(), LoginError> = async {
        let code = code?;
        let redirect = redirect_uri(port);
        let pairs = [
            ("grant_type", "authorization_code"),
            ("code", code.as_str()),
            ("code_verifier", verifier.as_str()),
            ("client_id", client_id.expose()),
            ("client_secret", secret.expose()),
            ("redirect_uri", redirect.as_str()),
        ];
        // Las pruebas hablan en claro con un servidor local; en producción, solo HTTPS.
        let http = http_client(CONNECT_TIMEOUT, TOTAL_TIMEOUT, !cfg!(test))
            .map_err(|_| LoginError::Io("no se pudo preparar el cliente HTTP".to_owned()))?;
        let refresh = post_token(&http, token_url, &pairs)
            .await
            .map_err(exchange_error)?
            .refresh_token
            .filter(|r| !r.is_empty())
            .ok_or(LoginError::NoRefreshToken)?;
        let creds = GoogleCreds {
            client_id: client_id.clone(),
            secret: secret.clone(),
            refresh: ApiKey::new(refresh),
        };
        save_google(secrets_path, creds)?;
        Ok(())
    }
    .await;
    let reply = match result {
        Ok(()) => ("200 OK", REPLY_OK),
        Err(_) => ("400 Bad Request", REPLY_FAIL),
    };
    if let Err(e) = respond(&mut sock, reply) {
        // Lo guardado ya está (o el error ya se devuelve): el navegador solo se queda sin el texto.
        tracing::warn!(fallo = %e, "no se pudo contestar al navegador");
    }
    result?;
    writeln!(
        out,
        "Listo. Reinicia Dayana para que lo use. Ya puedes borrar {}",
        json_path.display()
    )
    .map_err(io_error("no se pudo escribir en la terminal"))
}

/// Se niega a correr como root.
fn check_uid(uid: u32) -> Result<(), LoginError> {
    crate::daemon::refuse_root(uid).map_err(|_| LoginError::Root)
}

/// El puerto de la redirección, **solo en loopback**.
fn listen() -> io::Result<(TcpListener, u16)> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let port = listener.local_addr()?.port();
    Ok((listener, port))
}

/// Una conexión que no es la redirección esperada: 400 con el texto fijo, y se sigue esperando.
/// `why` no lleva nada de la petición (los `RedirectError` no citan valores).
fn turn_away(sock: &mut TcpStream, why: &str) {
    tracing::info!(
        motivo = why,
        "calendar-login: conexión ajena, se sigue esperando"
    );
    if let Err(e) = respond(sock, ("400 Bad Request", REPLY_FAIL)) {
        tracing::debug!(fallo = %e, "no se pudo contestar a la conexión ajena");
    }
}

/// 32 bytes de `/dev/urandom`.
fn urandom() -> Result<[u8; 32], LoginError> {
    let mut buf = [0u8; 32];
    File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut buf))
        .map_err(io_error("no se pudo leer /dev/urandom"))?;
    Ok(buf)
}

/// Espera una conexión hasta `deadline`.
fn accept_one(listener: &TcpListener, deadline: Instant) -> Result<TcpStream, LoginError> {
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(LoginError::Timeout);
        }
        let timeout = Timespec {
            tv_sec: i64::try_from(left.as_secs()).unwrap_or(i64::MAX),
            tv_nsec: i64::from(left.subsec_nanos()),
        };
        let mut fds = [PollFd::new(listener, PollFlags::IN)];
        match poll(&mut fds, Some(&timeout)) {
            Ok(0) | Err(Errno::INTR) => continue,
            Ok(_) => break,
            Err(e) => return Err(LoginError::Io(format!("poll del puerto local falló: {e}"))),
        }
    }
    let (sock, _) = listener
        .accept()
        .map_err(io_error("no se pudo aceptar la conexión del navegador"))?;
    sock.set_write_timeout(Some(IO_TIMEOUT))
        .map_err(io_error("no se pudo preparar la conexión del navegador"))?;
    Ok(sock)
}

/// La cabecera de la petición, hasta `\r\n\r\n` y como mucho un byte más que [`MAX_REQUEST`] (para
/// que [`parse_redirect`] vea que se pasa). `limit` vale para la petición entera: un cliente que
/// manda un byte de vez en cuando no la alarga.
fn read_request(sock: &mut TcpStream, limit: Duration) -> io::Result<Vec<u8>> {
    let deadline = Instant::now() + limit;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 2048];
    while buf.len() <= MAX_REQUEST && !buf.windows(4).any(|w| w == b"\r\n\r\n") {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        sock.set_read_timeout(Some(left))?;
        let n = sock.read(&mut chunk).map_err(|e| match e.kind() {
            // Con SO_RCVTIMEO, Linux da EAGAIN al vencer el plazo dentro de `read`: es el mismo
            // fallo que vencerlo entre dos lecturas.
            io::ErrorKind::WouldBlock => io::ErrorKind::TimedOut.into(),
            _ => e,
        })?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    buf.truncate(MAX_REQUEST + 1);
    Ok(buf)
}

fn respond(sock: &mut TcpStream, (status, body): (&str, &str)) -> io::Result<()> {
    let head = format!(
        "HTTP/1.1 {status}\r\ncontent-type: text/plain; charset=utf-8\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        body.len()
    );
    sock.write_all(head.as_bytes())?;
    sock.write_all(body.as_bytes())?;
    sock.flush()
}

#[cfg(test)]
#[path = "calendar_login_tests.rs"]
mod tests;
