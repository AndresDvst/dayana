//! Cuenta de Google del demonio (MB-10a, ADR-44, ADR-49): el *access token* en memoria a partir del
//! *refresh token*, los permisos concedidos (`scope`), el GET autenticado con su reintento tras un
//! 401 y la revocación. Lo usan Calendar y, más adelante, Gmail y Drive.
//!
//! Secretos (§0.3): las `gcal_*` y el *access token* solo salen en el cuerpo de los POST de OAuth y
//! en la cabecera `Authorization`. De un error de Google solo se toma su código (`error` del token,
//! `reason` de la API), filtrado.

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex as StdMutex, PoisonError};
use std::time::Duration;

use dayana_common::config::App;
use dayana_common::secrets::{ApiKey, GoogleCreds, is_valid_key};
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderValue};
use reqwest::{StatusCode, Url};
use serde::Deserialize;
use tokio::sync::Mutex;
use tokio::time::Instant;

use crate::providers::http::{
    CONNECT_TIMEOUT, MSG_TIMEOUT, TOTAL_TIMEOUT, error_chain, http_client,
};

/// *Token endpoint* de Google.
pub const TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
/// Revocación de Google: quita **todos** los permisos del cliente en la cuenta (V-1).
pub const REVOKE_URL: &str = "https://oauth2.googleapis.com/revoke";

/// Se renueva el *access token* cuando le queda esto o menos.
const RENEW_BEFORE: Duration = Duration::from_secs(60);
/// Vida máxima que se cree de un *access token* (Google da 1 h): así `expires_in` no desborda.
const MAX_TOKEN_LIFE: Duration = Duration::from_secs(24 * 60 * 60);
/// Tope del cuerpo de las respuestas de OAuth y de los errores de la API.
const MAX_TOKEN_BODY: usize = 64 * 1024;
/// Lo más que espera una sesión nueva al *token* para decidir si ofrece una herramienta (R-2).
const OFFER_WAIT: Duration = Duration::from_secs(3);
/// Tras un fallo, no se vuelve a pedir el *token* para eso durante este tiempo (SF-M2).
const OFFER_RETRY: Duration = Duration::from_secs(5 * 60);

/// Una app de Google que Dayana puede usar, con el permiso que pide (V-2: cada *login* pide la
/// lista completa de las apps encendidas).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoogleApp {
    Calendar,
    Gmail,
    Drive,
}

impl GoogleApp {
    /// Todas las apps que Dayana conoce: solo sus *scopes* salen por D-Bus (SEC B2 de MB-10a).
    pub const ALL: [GoogleApp; 3] = [GoogleApp::Calendar, GoogleApp::Gmail, GoogleApp::Drive];

    /// El nombre de la app en la ventana y en `StartGoogleLogin`.
    pub const fn key(self) -> &'static str {
        match self {
            GoogleApp::Calendar => "calendar",
            GoogleApp::Gmail => "gmail",
            GoogleApp::Drive => "drive",
        }
    }

    /// Los *scopes* de OAuth de la app. Calendar: solo leer eventos (C4), nunca `calendar.readonly`.
    /// Gmail: enviar y leer (MC-05) y redactar borradores (MC-06); la herramienta se ofrece con
    /// cualquiera y cada acción da su `MissingPermission` si falta el suyo.
    pub const fn scopes(self) -> &'static [&'static str] {
        match self {
            GoogleApp::Calendar => &["https://www.googleapis.com/auth/calendar.events.readonly"],
            GoogleApp::Gmail => &[
                "https://www.googleapis.com/auth/gmail.send",
                "https://www.googleapis.com/auth/gmail.readonly",
                "https://www.googleapis.com/auth/gmail.compose",
            ],
            GoogleApp::Drive => &["https://www.googleapis.com/auth/drive"],
        }
    }

    /// La app de un nombre de la ventana (`"calendar"`); cualquier otro, `None` (MB-10b).
    pub fn from_key(key: &str) -> Option<GoogleApp> {
        GoogleApp::ALL.into_iter().find(|a| a.key() == key)
    }

    /// La app de Ajustes → Apps que enciende o apaga este permiso (MC-02: `partial` solo cuenta las
    /// encendidas).
    pub const fn app(self) -> App {
        match self {
            GoogleApp::Calendar => App::Calendar,
            GoogleApp::Gmail => App::Gmail,
            GoogleApp::Drive => App::Drive,
        }
    }

    /// El nombre para el usuario.
    pub const fn name(self) -> &'static str {
        match self {
            GoogleApp::Calendar => "Calendar",
            GoogleApp::Gmail => "Gmail",
            GoogleApp::Drive => "Drive",
        }
    }
}

/// ¿Es `url` un destino al que se puede mandar el *bearer*: `https` y un `*.googleapis.com`, sin
/// puerto propio? Se aplica siempre en `get_authed` y `post_json_authed`, salvo en las pruebas
/// unitarias que lo apagan con `allowing_any_host` para hablar con `http://127.0.0.1`.
pub(crate) fn is_google_api_url(url: &Url) -> bool {
    url.scheme() == "https"
        && url.port().is_none()
        && url
            .host_str()
            .is_some_and(|h| h.ends_with(".googleapis.com"))
}

/// Por qué no se pudo hablar con Google. Ningún texto lleva un secreto, la URL ni un cuerpo de
/// Google; de su error solo va el código (`invalid_client`…), ya filtrado.
#[derive(Debug, thiserror::Error)]
pub enum GoogleError {
    /// `invalid_grant` o revocada a mano: la cuenta se apaga hasta reiniciar.
    #[error(
        "Google ya no acepta el permiso de la cuenta: vuelve a conectarla con `dayana --google-login` o en Ajustes > Apps"
    )]
    Revoked,
    /// Google rechazó la petición del token con este código.
    #[error("Google rechazó la petición del token: {0}")]
    Google(String),
    /// Un estado de error sin código de OAuth; `reason` es el de la API (`accessNotConfigured`…).
    #[error("Google respondió con el estado HTTP {code}{}", reason_note(.reason))]
    Status { code: u16, reason: Option<String> },
    /// No se llegó a abrir la conexión: nada salió (Gmail y Drive no dicen «no se sabe»).
    #[error("error de red con Google: {MSG_CONNECT}")]
    NoConnection,
    /// Un plazo o un corte con la conexión ya abierta: lo enviado pudo llegar.
    #[error("error de red con Google: {0}")]
    Network(&'static str),
    #[error("respuesta de Google no válida: {0}")]
    Invalid(&'static str),
    /// Un 403 porque el *token* no tiene el permiso de esa API (el usuario no lo marcó al conectar).
    #[error(
        "Falta un permiso de Google para esto: pulsa «Reconectar» en Ajustes > Apps (o ejecuta `dayana --google-login`) y marca todos los permisos"
    )]
    MissingPermission,
    /// Un 403 `accessNotConfigured`/`SERVICE_DISABLED`: la API no está activada en el proyecto de
    /// Google Cloud (AR-13). `api` es la API de la Biblioteca y `project`, el
    /// número del proyecto sacado del `client_id` (no es secreto). Nada del cuerpo de Google.
    #[error(
        "La API de {} no está activada en tu proyecto de Google Cloud: actívala en https://console.cloud.google.com/apis/library/{}{} y vuelve a probar",
        api.name(),
        api.library_id(),
        project.map(|p| format!("?project={p}")).unwrap_or_default()
    )]
    ApiOff {
        api: GoogleApi,
        project: Option<u64>,
    },
}

/// Las APIs de Google que usa Dayana, tal como salen en la Biblioteca de Google Cloud.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoogleApi {
    Gmail,
    Drive,
    Calendar,
}

impl GoogleApi {
    /// El identificador de la API en la Biblioteca (lo que va en el enlace).
    pub const fn library_id(self) -> &'static str {
        match self {
            GoogleApi::Gmail => "gmail.googleapis.com",
            GoogleApi::Drive => "drive.googleapis.com",
            GoogleApi::Calendar => "calendar-json.googleapis.com",
        }
    }

    /// El nombre para el usuario.
    pub const fn name(self) -> &'static str {
        match self {
            GoogleApi::Gmail => "Gmail",
            GoogleApi::Drive => "Drive",
            GoogleApi::Calendar => "Calendar",
        }
    }
}

/// La API de la Biblioteca de Google Cloud a la que va `url`, por su ruta; `None` si no se sabe.
fn api_service(url: &Url) -> Option<GoogleApi> {
    let path = url.path();
    if url.host_str() == Some("gmail.googleapis.com") || path.starts_with("/gmail/") {
        Some(GoogleApi::Gmail)
    } else if path.starts_with("/drive/") || path.starts_with("/upload/drive/") {
        Some(GoogleApi::Drive)
    } else if path.starts_with("/calendar/") {
        Some(GoogleApi::Calendar)
    } else {
        None
    }
}

/// El número de proyecto del `client_id` (`<número>-<…>.apps.googleusercontent.com`), si lo hay.
fn project_number(client_id: &str) -> Option<u64> {
    let (head, _) = client_id.split_once('-')?;
    // `parse` admite un `+` delante: se exige que sean solo cifras; si no cabe en u64, `None`.
    if !head.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    head.parse().ok()
}

fn reason_note(reason: &Option<String>) -> String {
    reason
        .as_ref()
        .map(|r| format!(" ({r})"))
        .unwrap_or_default()
}

impl GoogleError {
    /// `true` si vale la pena reintentar en el próximo tic. `false` si no se arregla solo: el
    /// permiso revocado o que falta, un cliente OAuth mal configurado o un 4xx (salvo 408 y 429:
    /// la API apagada en el proyecto, un 401 tras renovar el *token*…). El monitor de Calendar
    /// avisa de un error permanente al primer fallo.
    pub fn is_transient(&self) -> bool {
        match self {
            GoogleError::Revoked | GoogleError::MissingPermission | GoogleError::ApiOff { .. } => {
                false
            }
            GoogleError::Google(code) => !matches!(
                code.as_str(),
                "invalid_client" | "unauthorized_client" | "invalid_request"
            ),
            GoogleError::Status { code, .. } => {
                !(400..500).contains(code) || matches!(code, 408 | 429)
            }
            GoogleError::NoConnection | GoogleError::Network(_) | GoogleError::Invalid(_) => true,
        }
    }
}

/// La cuenta: el *access token* en caché, la bandera de revocada y lo concedido.
pub struct GoogleAuth {
    http: reqwest::Client,
    token_url: String,
    revoke_url: String,
    creds: GoogleCreds,
    /// El *token* y cuándo caduca. Con `tokio::time::Instant`, para que las pruebas muevan el reloj.
    token: Mutex<Option<(ApiKey, Instant)>>,
    revoked: AtomicBool,
    /// Los permisos del último `scope` recibido; solo en memoria (decisión 2 de MB-10a). `None`
    /// es «desconocido».
    granted: StdMutex<Option<Vec<String>>>,
    /// Cuándo falló por última vez saber los permisos para ofrecer una herramienta (`offered`), y si
    /// el fallo era transitorio: uno para toda la cuenta, porque el *token* es uno (MC-03, decisión 4).
    offer_failed: StdMutex<Option<(Instant, bool)>>,
    /// Solo en las pruebas unitarias: el *bearer* puede salir a cualquier destino. Si no, solo a
    /// [`is_google_api_url`].
    any_host: bool,
}

impl fmt::Debug for GoogleAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GoogleAuth")
            .field("revoked", &self.revoked)
            .finish_non_exhaustive()
    }
}

impl GoogleAuth {
    /// `token_url` y `revoke_url` son [`TOKEN_URL`] y [`REVOKE_URL`] en producción.
    pub fn new(
        http: reqwest::Client,
        token_url: String,
        revoke_url: String,
        creds: GoogleCreds,
    ) -> GoogleAuth {
        GoogleAuth {
            http,
            token_url,
            revoke_url,
            creds,
            token: Mutex::new(None),
            revoked: AtomicBool::new(false),
            granted: StdMutex::new(None),
            offer_failed: StdMutex::new(None),
            any_host: false,
        }
    }

    /// SOLO PRUEBAS: el *bearer* puede ir a los servidores locales de las pruebas.
    #[cfg(test)]
    pub(crate) fn allowing_any_host(self) -> GoogleAuth {
        GoogleAuth {
            any_host: true,
            ..self
        }
    }

    /// La cuenta del demonio: Google de verdad, solo HTTPS y con los plazos de los proveedores.
    /// Solo falla si no se puede preparar el cliente HTTP.
    pub fn google(creds: GoogleCreds) -> Result<GoogleAuth, reqwest::Error> {
        let http = http_client(CONNECT_TIMEOUT, TOTAL_TIMEOUT, true)?;
        Ok(GoogleAuth::new(
            http,
            TOKEN_URL.to_owned(),
            REVOKE_URL.to_owned(),
            creds,
        ))
    }

    /// `true` tras un `invalid_grant` o un [`GoogleAuth::revoke`]: nada más sale a la red.
    pub fn is_revoked(&self) -> bool {
        self.revoked.load(Ordering::Relaxed)
    }

    /// Los permisos del último `scope` recibido. `None` es «desconocido»: aún no ha llegado ningún
    /// *token* (tras reiniciar, hasta la primera renovación), el último no traía `scope` o la cuenta
    /// está revocada.
    pub fn granted(&self) -> Option<Vec<String>> {
        self.granted
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn set_granted(&self, granted: Option<Vec<String>>) {
        *self.granted.lock().unwrap_or_else(PoisonError::into_inner) = granted;
    }

    /// El *access token* de la caché, o uno nuevo si le quedan 60 s o menos.
    pub async fn access_token(&self) -> Result<ApiKey, GoogleError> {
        if self.is_revoked() {
            return Err(GoogleError::Revoked);
        }
        // El candado se mantiene durante la renovación: dos llamadas a la vez piden un solo token.
        let mut cached = self.token.lock().await;
        // Otra llamada pudo apagarlo mientras se esperaba el candado.
        if self.is_revoked() {
            return Err(GoogleError::Revoked);
        }
        if let Some((token, expires)) = cached.as_ref()
            && Instant::now() + RENEW_BEFORE < *expires
        {
            return Ok(token.clone());
        }
        let pairs = [
            ("grant_type", "refresh_token"),
            ("client_id", self.creds.client_id.expose()),
            ("client_secret", self.creds.secret.expose()),
            ("refresh_token", self.creds.refresh.expose()),
        ];
        let reply = match post_token(&self.http, &self.token_url, &pairs).await {
            Err(GoogleError::Google(code)) if code == "invalid_grant" => {
                self.revoked.store(true, Ordering::Relaxed);
                self.set_granted(None);
                tracing::warn!("Google: invalid_grant, la cuenta se apaga hasta reiniciar");
                return Err(GoogleError::Revoked);
            }
            other => other?,
        };
        let token = reply
            .access_token
            .filter(|t| is_valid_key(t))
            .ok_or(GoogleError::Invalid("sin access_token"))?;
        let token = ApiKey::new(token);
        match reply.scope {
            Some(scope) => {
                self.set_granted(Some(scope.split_whitespace().map(str::to_owned).collect()))
            }
            None => {
                tracing::warn!(
                    "Google: el token llega sin `scope`; los permisos quedan desconocidos"
                );
                self.set_granted(None);
            }
        }
        // Sin `expires_in` cuenta como ya caducado: no se guarda y se pide otro la próxima vez.
        if reply.expires_in.is_none() {
            tracing::warn!("Google: el token llega sin `expires_in`; se pedirá otro cada vez");
        }
        let lifetime = Duration::from_secs(reply.expires_in.unwrap_or(0)).min(MAX_TOKEN_LIFE);
        *cached = Some((token.clone(), Instant::now() + lifetime));
        Ok(token)
    }

    /// GET a `url` con `Authorization: Bearer`. Un 401 vacía la caché y se reintenta una vez con un
    /// *token* nuevo (Google puede invalidarlo antes de su hora). Solo devuelve respuestas 2xx.
    pub async fn get_authed(&self, url: &Url) -> Result<reqwest::Response, GoogleError> {
        self.authed(url, |http, url| Some(http.get(url))).await
    }

    /// POST JSON a `url`, con los mismos 401 y 403 que [`GoogleAuth::get_authed`]. Solo el 401 se
    /// reintenta (Google no procesó nada); un corte o un 5xx los decide quien llama. Lleva el plazo
    /// de la API en la petición (el del cliente es el mismo), para que no dependa de quién lo creó.
    pub async fn post_json_authed(
        &self,
        url: &Url,
        body: &serde_json::Value,
    ) -> Result<reqwest::Response, GoogleError> {
        self.authed(url, |http, url| {
            Some(http.post(url).timeout(TOTAL_TIMEOUT).json(body))
        })
        .await
    }

    /// PATCH JSON a `url`, con los mismos 401 y 403 que [`GoogleAuth::get_authed`]. Solo el 401 se
    /// reintenta (MC-04); con su propio plazo, como [`GoogleAuth::post_json_authed`].
    pub async fn patch_json_authed(
        &self,
        url: &Url,
        body: &serde_json::Value,
    ) -> Result<reqwest::Response, GoogleError> {
        self.authed(url, |http, url| {
            Some(http.patch(url).timeout(TOTAL_TIMEOUT).json(body))
        })
        .await
    }

    /// GET con el plazo `timeout` de esa petición en lugar del del cliente (MC-03: una bajada de
    /// decenas de MiB no cabe en 25 s). Con el mismo bearer, 401 y filtro de destino.
    pub async fn get_authed_for(
        &self,
        url: &Url,
        timeout: Duration,
    ) -> Result<reqwest::Response, GoogleError> {
        self.authed(url, |http, url| Some(http.get(url).timeout(timeout)))
            .await
    }

    /// PUT de `body` con el plazo `timeout` de esa petición; el 401 se reintenta una vez; un corte o
    /// un 5xx los decide quien llama (MC-03).
    pub async fn put_authed(
        &self,
        url: &Url,
        body: Vec<u8>,
        timeout: Duration,
    ) -> Result<reqwest::Response, GoogleError> {
        // El `Vec` pasa a un cuerpo de `Bytes` sin copiarse, y cada intento clona ese cuerpo (una
        // cuenta de referencias), no los bytes: el 401 no duplica los 25 MiB.
        let template = self.http.put(url.clone()).timeout(timeout).body(body);
        // `try_clone` solo falla con un cuerpo en *stream*, que aquí no hay: `authed` lo da por inválido.
        self.authed(url, |_, _| template.try_clone()).await
    }

    /// ¿Se ofrece al modelo la herramienta de `app`? Con al menos uno de sus permisos concedido. Con los
    /// permisos desconocidos pide un *token* (3 s como mucho). Si falla, durante 5 minutos no se
    /// vuelve a pedir, con un solo «fallo reciente» para toda la cuenta (MC-03, decisión 4), y:
    /// - un fallo transitorio (plazo, red, 5xx) sí ofrece la herramienta, para no dejarla fuera de toda
    ///   la sesión por un tropiezo: si falta el permiso, su error lo explica al usarla (SF-M3);
    /// - uno permanente (revocada, sin `scope`, cliente mal configurado) no la ofrece.
    pub async fn offered(&self, app: GoogleApp) -> bool {
        if self.granted().is_none() {
            let failed = *self
                .offer_failed
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if let Some((at, transient)) = failed
                && at.elapsed() < OFFER_RETRY
            {
                return transient;
            }
            let (why, transient) = match tokio::time::timeout(OFFER_WAIT, self.access_token()).await
            {
                Ok(Ok(_)) if self.granted().is_some() => (None, false),
                Ok(Ok(_)) => (Some("el token llega sin `scope`".to_owned()), false),
                Ok(Err(e)) => (Some(e.to_string()), e.is_transient()),
                Err(_) => (Some("el token tardó más de 3 s".to_owned()), true),
            };
            if let Some(why) = why {
                tracing::warn!(
                    fallo = %why,
                    transitorio = transient,
                    "Google: no se saben los permisos de la cuenta; durante 5 min sus herramientas {}",
                    if transient { "se ofrecen igual" } else { "no se ofrecen" }
                );
                *self
                    .offer_failed
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner) = Some((Instant::now(), transient));
                return transient;
            }
        }
        self.granted()
            .is_some_and(|g| g.iter().any(|s| app.scopes().contains(&s.as_str())))
    }

    async fn authed(
        &self,
        url: &Url,
        build: impl Fn(&reqwest::Client, Url) -> Option<reqwest::RequestBuilder>,
    ) -> Result<reqwest::Response, GoogleError> {
        if !self.any_host && !is_google_api_url(url) {
            tracing::error!("Google: un destino que no es de Google; el token no sale");
            return Err(GoogleError::Invalid("destino que no es de Google"));
        }
        let mut retried = false;
        let mut resp = loop {
            let token = self.access_token().await?;
            let mut auth = HeaderValue::from_str(&format!("Bearer {}", token.expose()))
                .map_err(|_| GoogleError::Invalid("access_token"))?;
            auth.set_sensitive(true);
            let resp = build(&self.http, url.clone())
                .ok_or(GoogleError::Invalid("petición a Google"))?
                .header(AUTHORIZATION, auth)
                .send()
                .await
                .map_err(network)?;
            if resp.status() != StatusCode::UNAUTHORIZED {
                break resp;
            }
            // El token de la caché ya no vale: fuera, y otro intento con uno nuevo.
            *self.token.lock().await = None;
            if retried {
                break resp;
            }
            retried = true;
        };
        let status = resp.status();
        if status.is_success() {
            return Ok(resp);
        }
        let (reason, api_off) = api_reason(&mut resp).await;
        let scope_missing = matches!(
            reason.as_deref(),
            Some("insufficientPermissions" | "ACCESS_TOKEN_SCOPE_INSUFFICIENT")
        );
        Err(if status == StatusCode::FORBIDDEN && scope_missing {
            GoogleError::MissingPermission
        } else if let Some(api) =
            api_service(url).filter(|_| status == StatusCode::FORBIDDEN && api_off)
        {
            GoogleError::ApiOff {
                api,
                project: project_number(self.creds.client_id.expose()),
            }
        } else {
            GoogleError::Status {
                code: status.as_u16(),
                reason,
            }
        })
    }

    /// Revoca el *refresh token* en Google (quita todos los permisos, V-1). `true` si Google lo
    /// confirma: 200, o 400 `invalid_token` (ya estaba revocado). Pase lo que pase, la cuenta queda
    /// apagada en memoria; borrar `secrets.toml` es cosa de quien llama.
    pub async fn revoke(&self) -> bool {
        self.revoked.store(true, Ordering::Relaxed);
        self.set_granted(None);
        *self.token.lock().await = None;
        let pairs = [("token", self.creds.refresh.expose())];
        match post_form(&self.http, &self.revoke_url, &pairs).await {
            Ok((status, _)) if status == StatusCode::OK => true,
            Ok((status, body))
                if status == StatusCode::BAD_REQUEST
                    && serde_json::from_slice::<serde_json::Value>(&body).is_ok_and(|v| {
                        v.get("error").and_then(serde_json::Value::as_str) == Some("invalid_token")
                    }) =>
            {
                true
            }
            Ok((status, _)) => {
                tracing::warn!(estado = status.as_u16(), "Google no confirmó la revocación");
                false
            }
            Err(e) => {
                tracing::warn!(fallo = %e, "no se pudo revocar en Google");
                false
            }
        }
    }
}

/// El `reason` de un error de la API, filtrado: el de `error.errors[0]` (forma antigua) o el
/// primero de `error.details[]` (forma nueva, `google.rpc.ErrorInfo`). El resto del cuerpo no se
/// usa: el mensaje puede repetir texto ajeno. El `bool` dice si alguna de las dos formas marca la
/// API como apagada (`accessNotConfigured`/`SERVICE_DISABLED`), aunque la otra diga otra cosa.
async fn api_reason(resp: &mut reqwest::Response) -> (Option<String>, bool) {
    // Un cuerpo ilegible o cortado solo deja el error sin `reason` (`.ok()`: el estado ya basta).
    let Some(bytes) = read_capped(resp, MAX_TOKEN_BODY).await.ok().flatten() else {
        return (None, false);
    };
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return (None, false);
    };
    let Some(error) = v.get("error") else {
        return (None, false);
    };
    let old = error
        .get("errors")
        .and_then(|e| e.get(0)?.get("reason")?.as_str());
    let new = error
        .get("details")
        .and_then(|d| d.as_array()?.iter().find_map(|d| d.get("reason")?.as_str()));
    let off = |r: Option<&str>| matches!(r, Some("accessNotConfigured" | "SERVICE_DISABLED"));
    let api_off = off(old) || off(new);
    (old.or(new).and_then(|r| short_code(r, true)), api_off)
}

/// Lo que se lee de la respuesta del token (refresco o código).
#[derive(Deserialize)]
pub(crate) struct TokenReply {
    pub(crate) access_token: Option<String>,
    pub(crate) expires_in: Option<u64>,
    #[cfg(target_os = "linux")]
    pub(crate) refresh_token: Option<String>,
    /// Los permisos concedidos, separados por espacio.
    pub(crate) scope: Option<String>,
}

/// POST `x-www-form-urlencoded` al *token endpoint*. De un error de Google solo se queda el código
/// (`GoogleError::Google`); el cuerpo nunca sale de aquí.
pub(crate) async fn post_token(
    http: &reqwest::Client,
    token_url: &str,
    pairs: &[(&str, &str)],
) -> Result<TokenReply, GoogleError> {
    let (status, bytes) = post_form(http, token_url, pairs).await?;
    if !status.is_success() {
        let code = serde_json::from_slice::<serde_json::Value>(&bytes)
            .ok()
            .and_then(|v| v.get("error")?.as_str().map(google_code));
        // Sin JSON o sin `error` legible, solo el estado (`.ok()`: el cuerpo no se usa).
        return Err(code.map_or(
            GoogleError::Status {
                code: status.as_u16(),
                reason: None,
            },
            GoogleError::Google,
        ));
    }
    // El error de serde cita el texto: se cambia por uno fijo.
    serde_json::from_slice(&bytes).map_err(|_| GoogleError::Invalid("respuesta del token"))
}

/// POST `x-www-form-urlencoded` con `pairs`: el estado y el cuerpo (64 KiB como mucho).
async fn post_form(
    http: &reqwest::Client,
    url: &str,
    pairs: &[(&str, &str)],
) -> Result<(StatusCode, Vec<u8>), GoogleError> {
    let url = Url::parse(url).map_err(|_| GoogleError::Invalid("URL de OAuth"))?;
    // C3: sin la feature `form` de reqwest; el cuerpo es la query de una URL auxiliar.
    let mut aux = url.clone();
    aux.query_pairs_mut().clear().extend_pairs(pairs);
    // Tras `query_pairs_mut`, `query()` siempre es `Some`.
    let body = aux.query().unwrap_or_default().to_owned();
    let mut resp = http
        .post(url)
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(body)
        .send()
        .await
        .map_err(network)?;
    let status = resp.status();
    let bytes = read_capped(&mut resp, MAX_TOKEN_BODY)
        .await?
        .ok_or(GoogleError::Invalid("respuesta de OAuth demasiado grande"))?;
    Ok((status, bytes))
}

/// Un código de error de OAuth (`invalid_grant`…) solo si tiene esa forma: es texto de fuera.
pub(crate) fn google_code(code: &str) -> String {
    short_code(code, false).unwrap_or_else(|| "código no reconocido".to_owned())
}

/// `code` si es `[a-z_]{1,64}` (con `camel`, también mayúsculas: los `reason` de la API).
fn short_code(code: &str, camel: bool) -> Option<String> {
    let ok = (1..=64).contains(&code.len())
        && code
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b == b'_' || (camel && b.is_ascii_uppercase()));
    ok.then(|| code.to_owned())
}

/// El cuerpo hasta `limit` bytes; `None` si había más.
pub(crate) async fn read_capped(
    resp: &mut reqwest::Response,
    limit: usize,
) -> Result<Option<Vec<u8>>, GoogleError> {
    let mut body = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(network)? {
        if chunk.len() > limit - body.len() {
            return Ok(None);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(Some(body))
}

/// El texto de [`GoogleError::NoConnection`].
pub const MSG_CONNECT: &str = "no se pudo conectar con Google";

/// Texto fijo: el `Display` de reqwest puede llevar la URL. La causa (sin URL) va al registro.
fn network(e: reqwest::Error) -> GoogleError {
    // Primero la conexión: un plazo de conexión agotado tampoco envió nada.
    let connect = e.is_connect();
    let why = if e.is_timeout() {
        MSG_TIMEOUT
    } else {
        "se cortó la conexión con Google"
    };
    tracing::warn!(causa = %error_chain(e), "fallo de red con Google");
    if connect {
        GoogleError::NoConnection
    } else {
        GoogleError::Network(why)
    }
}

#[cfg(test)]
#[path = "google_tests.rs"]
mod tests;
