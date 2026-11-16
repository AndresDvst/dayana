//! `dayana --google-login [<client_secret_….json>] [calendar]` (F5-U05a, ADR-33, MB-10a, ADR-49):
//! el consentimiento de Google con *loopback* + PKCE, en dos pasos. [`prepare`] comprueba todo y
//! abre el puerto; [`finish`] espera la redirección en `127.0.0.1` (una conexión ajena, como un
//! *preconnect* o `/favicon.ico`, recibe un 400 y se sigue esperando), cambia el código por el
//! *refresh token* y lo guarda en `secrets.toml` (600). Cada *login* pide la lista completa de
//! permisos de las apps (V-2). Nunca imprime un *token*, el *secret* ni el código.

use std::fmt;
use std::fs::File;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use dayana_common::config::{ReadError, read_small_file};
use dayana_common::secrets::{
    ApiKey, GoogleCreds, SaveKeyError, Secrets, SecretsError, is_valid_key, save_google_since,
};
use reqwest::Url;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;
use serde::Deserialize;

use crate::daemon::ensure_private_dir;
use crate::google::{GoogleApp, GoogleError, google_code, post_token};
use crate::providers::http::{CONNECT_TIMEOUT, MSG_TIMEOUT, TOTAL_TIMEOUT, http_client};

/// Pantalla de consentimiento de Google.
const AUTH_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
/// Tope de la petición del navegador.
const MAX_REQUEST: usize = 8 * 1024;
/// Plazo para que el usuario acepte en el navegador; pasado, la ranura de login del demonio caduca.
pub const WAIT: Duration = Duration::from_secs(5 * 60);
/// Cada cuánto mira la espera si se canceló.
const POLL_TICK: Duration = Duration::from_secs(1);
/// Plazo total para leer la petición de una conexión (y de cada escritura de la respuesta).
const IO_TIMEOUT: Duration = Duration::from_secs(10);
/// Respuestas fijas al navegador: nunca repiten nada de la petición.
const REPLY_OK: &str = "Dayana: Google conectado. Ya puedes cerrar esta pestaña";
const REPLY_FAIL: &str = "Dayana: no se pudo conectar Google. Mira la terminal";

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
    #[error("no ejecutes `dayana --google-login` como root")]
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
    #[error("no llegó el navegador en 5 minutos: vuelve a ejecutar `dayana --google-login`")]
    Timeout,
    /// Se agotó el plazo de la petición que canjea el código; no es el `Timeout` del navegador.
    #[error(
        "Google tardó demasiado en canjear el código: vuelve a ejecutar `dayana --google-login`"
    )]
    ExchangeTimeout,
    #[error(transparent)]
    Redirect(#[from] RedirectError),
    #[error("{0}")]
    Token(#[from] GoogleError),
    #[error(
        "Google no devolvió un refresh_token: quita el acceso de Dayana en tu cuenta de Google y vuelve a ejecutar `dayana --google-login`"
    )]
    NoRefreshToken,
    /// Sin JSON y sin cliente OAuth en `secrets.toml`.
    #[error(
        "no hay un cliente OAuth guardado: ejecuta `dayana --google-login <client_secret.json>` con el JSON de Google Cloud"
    )]
    NoClient,
    /// Quien esperaba (la ventana, MB-10b) levantó la bandera.
    #[error("se canceló la conexión con Google")]
    Cancelled,
    /// No se pidió ninguna app: no hay permisos que pedir.
    #[error("elige al menos una app de Google para conectar (por ejemplo, Calendar)")]
    NoApps,
}

/// Un plazo agotado al canjear el código da su propio texto; el resto de errores, tal cual.
fn exchange_error(e: GoogleError) -> LoginError {
    match e {
        GoogleError::Network(t) if t == MSG_TIMEOUT => LoginError::ExchangeTimeout,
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

/// La URL de consentimiento de solo Calendar (ver [`consent_url`]).
pub fn auth_url(client_id: &str, port: u16, state: &str, challenge: &str) -> String {
    consent_url(client_id, port, state, challenge, &[GoogleApp::Calendar])
}

/// La URL de consentimiento: los permisos de `apps` (la lista completa, sin
/// `include_granted_scopes`: V-2), *offline* (para tener *refresh token*) y PKCE.
#[allow(clippy::expect_used)] // `AUTH_URL` es un literal válido (lo prueba `auth_url_…`): no puede fallar.
fn consent_url(
    client_id: &str,
    port: u16,
    state: &str,
    challenge: &str,
    apps: &[GoogleApp],
) -> String {
    let scope = apps
        .iter()
        .flat_map(|a| a.scopes())
        .copied()
        .collect::<Vec<_>>()
        .join(" ");
    // CC-03, `expect` justificado: `AUTH_URL` es una constante del código, no un dato de fuera, y
    // `auth_url_…` comprueba que se analiza; si fallara sería un error del programa, no del usuario.
    let mut url = Url::parse(AUTH_URL).expect("AUTH_URL es una URL válida");
    url.query_pairs_mut()
        .append_pair("client_id", client_id)
        .append_pair("redirect_uri", &redirect_uri(port))
        .append_pair("response_type", "code")
        .append_pair("scope", &scope)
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

/// Un *login* preparado: el puerto abierto y lo que hace falta para canjear el código.
pub struct PendingLogin {
    listener: TcpListener,
    port: u16,
    url: String,
    state: String,
    verifier: String,
    client_id: ApiKey,
    secret: ApiKey,
    secrets_path: PathBuf,
    apps: Vec<GoogleApp>,
    /// Plazo para que llegue el navegador ([`WAIT`]; las pruebas lo acortan).
    wait: Duration,
}

impl fmt::Debug for PendingLogin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PendingLogin")
            .field("port", &self.port)
            .field("apps", &self.apps)
            .finish_non_exhaustive()
    }
}

impl PendingLogin {
    /// La URL de consentimiento (sin secretos: `client_id`, PKCE, `state` y permisos).
    pub fn url(&self) -> &str {
        &self.url
    }

    /// El puerto de la redirección, en `127.0.0.1`.
    pub fn port(&self) -> u16 {
        self.port
    }
}

/// Primer paso: comprueba root, el cliente (el JSON o, sin él, el que hay en `secrets.toml`
/// aunque esté desconectado), la carpeta y que el `secrets.toml` que hay se puede cargar, y abre
/// el puerto. Así un fallo no gasta un consentimiento de Google.
pub fn prepare(
    json_path: Option<&Path>,
    secrets_path: &Path,
    apps: &[GoogleApp],
) -> Result<PendingLogin, LoginError> {
    check_uid(rustix::process::getuid().as_raw())?;
    let mut wanted: Vec<GoogleApp> = Vec::new();
    for app in apps {
        if !wanted.contains(app) {
            wanted.push(*app);
        }
    }
    if wanted.is_empty() {
        return Err(LoginError::NoApps);
    }
    let from_json = json_path.map(read_client).transpose()?;
    // Antes del puerto: sin la carpeta, el consentimiento se gastaría y no se podría guardar.
    if let Some(dir) = secrets_path.parent().filter(|d| !d.as_os_str().is_empty()) {
        ensure_private_dir(dir).map_err(|e| LoginError::Io(e.to_string()))?;
    }
    let stored = match Secrets::load(secrets_path) {
        Ok(stored) => Some(stored),
        Err(SecretsError::Io { source, .. }) if source.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(SaveKeyError::Load(e).into()),
    };
    let (client_id, secret) = match from_json {
        Some(client) => client,
        None => stored
            .as_ref()
            .and_then(Secrets::google_client)
            .map(|(id, secret)| (id.clone(), secret.clone()))
            .ok_or(LoginError::NoClient)?,
    };

    let (state_bytes, verifier_bytes) = (urandom()?, urandom()?);
    let state = URL_SAFE_NO_PAD.encode(state_bytes);
    let (verifier, challenge) = pkce(&verifier_bytes);
    let (listener, port) = listen().map_err(io_error("no se pudo abrir el puerto local"))?;
    Ok(PendingLogin {
        url: consent_url(client_id.expose(), port, &state, &challenge, &wanted),
        listener,
        port,
        state,
        verifier,
        client_id,
        secret,
        secrets_path: secrets_path.to_path_buf(),
        apps: wanted,
        wait: WAIT,
    })
}

/// `installed.client_id` e `installed.client_secret` del JSON en `path` (64 KiB como mucho).
fn read_client(path: &Path) -> Result<(ApiKey, ApiKey), LoginError> {
    let read_json = |reason: &str| LoginError::ReadJson {
        path: path.to_path_buf(),
        reason: reason.to_owned(),
    };
    let bytes = read_small_file(
        path,
        |_| Ok(()),
        |e| match e {
            ReadError::Io(e) => read_json(&e.to_string()),
            ReadError::NotAFile => read_json("no es un archivo normal"),
            ReadError::TooLarge => read_json("pasa de 64 KiB"),
        },
    )?;
    Ok(parse_client_json(&bytes)?)
}

/// Segundo paso: espera la redirección fuera del hilo del runtime (`poll` de 1 s que mira `cancel`,
/// hasta el plazo), canjea el código y, solo si llega bien, guarda el trío y `gcal_since`. Imprime
/// en `out` lo concedido y lo que falta, y lo devuelve: los *scopes* que dio Google, o `None` si
/// no lo dijo. `token_url` es [`crate::google::TOKEN_URL`] en producción.
pub async fn finish(
    pending: PendingLogin,
    token_url: &str,
    cancel: Arc<AtomicBool>,
    out: &mut impl Write,
) -> Result<Option<Vec<String>>, LoginError> {
    // Si el futuro se suelta a medias (la ventana se va, MB-10b), la espera ve la bandera en el
    // siguiente `poll` de 1 s y suelta el puerto y el hilo.
    let _cancel_on_drop = CancelOnDrop(Arc::clone(&cancel));
    let PendingLogin {
        listener,
        port,
        state,
        verifier,
        client_id,
        secret,
        secrets_path,
        apps,
        wait,
        ..
    } = pending;
    let (mut sock, code) = tokio::task::spawn_blocking(move || {
        wait_redirect(&listener, &state, Instant::now() + wait, &cancel)
    })
    .await
    .map_err(|_| LoginError::Io("se cortó la espera del navegador".to_owned()))??;
    let result: Result<Option<String>, LoginError> = async {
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
        let reply = post_token(&http, token_url, &pairs)
            .await
            .map_err(exchange_error)?;
        let refresh = reply
            .refresh_token
            .filter(|r| !r.is_empty())
            .ok_or(LoginError::NoRefreshToken)?;
        let since = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| LoginError::Io("el reloj del sistema está antes de 1970".to_owned()))?
            .as_secs();
        let creds = GoogleCreds {
            client_id: client_id.clone(),
            secret: secret.clone(),
            refresh: ApiKey::new(refresh),
        };
        // El token viejo solo se sustituye aquí, con el nuevo ya en la mano.
        save_google_since(&secrets_path, creds, since)?;
        Ok(reply.scope)
    }
    .await;
    let reply = match result {
        Ok(_) => ("200 OK", REPLY_OK),
        Err(_) => ("400 Bad Request", REPLY_FAIL),
    };
    match tokio::task::spawn_blocking(move || respond(&mut sock, reply)).await {
        Ok(Ok(())) => {}
        // Lo guardado ya está (o el error ya se devuelve): el navegador solo se queda sin el texto.
        Ok(Err(e)) => tracing::warn!(fallo = %e, "no se pudo contestar al navegador"),
        Err(e) => tracing::warn!(fallo = %e, "no se pudo contestar al navegador"),
    }
    let Some(scope) = result? else {
        writeln!(
            out,
            "Google no dijo qué permisos concedió: si algo no funciona, vuelve a ejecutar `dayana --google-login` y marca todos los permisos"
        )
        .map_err(io_error("no se pudo escribir en la terminal"))?;
        return Ok(None);
    };
    let granted: Vec<&str> = scope.split_whitespace().collect();
    let (have, lack): (Vec<GoogleApp>, Vec<GoogleApp>) = apps
        .iter()
        .partition(|a| a.scopes().iter().all(|sc| granted.contains(sc)));
    let names = |apps: &[GoogleApp]| apps.iter().map(|a| a.name()).collect::<Vec<_>>().join(", ");
    if !have.is_empty() {
        writeln!(out, "Concedido: {}", names(&have))
            .map_err(io_error("no se pudo escribir en la terminal"))?;
    }
    if !lack.is_empty() {
        writeln!(
            out,
            "Falta: {}. Para usarlo, vuelve a ejecutar `dayana --google-login` y marca todos los permisos",
            names(&lack)
        )
        .map_err(io_error("no se pudo escribir en la terminal"))?;
    }
    Ok(Some(granted.into_iter().map(str::to_owned).collect()))
}

/// El *login* entero en la terminal: imprime la URL, espera (sin cancelación) y el aviso final.
/// `token_url` es [`crate::google::TOKEN_URL`] en producción.
pub async fn run(
    json_path: Option<&Path>,
    secrets_path: &Path,
    token_url: &str,
    apps: &[GoogleApp],
    out: &mut impl Write,
) -> Result<(), LoginError> {
    let pending = prepare(json_path, secrets_path, apps)?;
    let names = apps.iter().map(|a| a.name()).collect::<Vec<_>>().join(", ");
    let printed = writeln!(
        out,
        "Abre esta dirección en el navegador de este PC y acepta los permisos de Google ({names}):\n\n{}\n\nEsperando la respuesta (5 minutos como mucho)…",
        pending.url()
    )
    .and_then(|()| out.flush());
    printed.map_err(io_error("no se pudo escribir en la terminal"))?;
    finish(pending, token_url, Arc::new(AtomicBool::new(false)), out).await?;
    let tail = json_path.map_or(String::new(), |j| {
        format!(" Ya puedes borrar {}", j.display())
    });
    writeln!(out, "Listo. Reinicia Dayana para que lo use.{tail}")
        .map_err(io_error("no se pudo escribir en la terminal"))
}

/// Levanta la bandera al soltarse: así abortar [`finish`] también para la espera bloqueante.
struct CancelOnDrop(Arc<AtomicBool>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// Espera conexiones hasta la redirección con el `state` bueno; las ajenas reciben un 400.
fn wait_redirect(
    listener: &TcpListener,
    state: &str,
    deadline: Instant,
    cancel: &AtomicBool,
) -> Result<(TcpStream, Result<String, RedirectError>), LoginError> {
    loop {
        let mut sock = accept_one(listener, deadline, cancel)?;
        let parsed = match read_request(&mut sock, IO_TIMEOUT) {
            Ok(request) => parse_redirect(&request, state),
            Err(e) => {
                turn_away(&mut sock, &format!("no se pudo leer la petición: {e}"));
                continue;
            }
        };
        match parsed {
            Ok(code) => return Ok((sock, Ok(code))),
            // Con el `state` bueno: la respuesta de Google a esta conexión, aunque sea un «no».
            Err(e @ (RedirectError::Denied(_) | RedirectError::NoCode)) => {
                return Ok((sock, Err(e)));
            }
            Err(e) => turn_away(&mut sock, &e.to_string()),
        }
    }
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
        "google-login: conexión ajena, se sigue esperando"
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

/// Espera una conexión hasta `deadline`, mirando `cancel` cada [`POLL_TICK`].
fn accept_one(
    listener: &TcpListener,
    deadline: Instant,
    cancel: &AtomicBool,
) -> Result<TcpStream, LoginError> {
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(LoginError::Cancelled);
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(LoginError::Timeout);
        }
        let tick = left.min(POLL_TICK);
        let timeout = Timespec {
            tv_sec: i64::try_from(tick.as_secs()).unwrap_or(i64::MAX),
            tv_nsec: i64::from(tick.subsec_nanos()),
        };
        let mut fds = [PollFd::new(listener, PollFlags::IN)];
        match poll(&mut fds, Some(&timeout)) {
            Ok(0) | Err(Errno::INTR) => continue,
            Ok(_) => {}
            Err(e) => return Err(LoginError::Io(format!("poll del puerto local falló: {e}"))),
        }
        match listener.accept() {
            Ok((sock, _)) => {
                sock.set_write_timeout(Some(IO_TIMEOUT))
                    .map_err(io_error("no se pudo preparar la conexión del navegador"))?;
                return Ok(sock);
            }
            // Una conexión que se cortó antes de aceptarla, o una señal: se sigue esperando.
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::ConnectionAborted | io::ErrorKind::Interrupted
                ) =>
            {
                tracing::debug!(fallo = %e, "google-login: conexión perdida al aceptar");
            }
            Err(e) => return Err(io_error("no se pudo aceptar la conexión del navegador")(e)),
        }
    }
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
