//! Núcleo de Google Calendar (F5-U05a, ADR-33): el *access token* en memoria, la lista de eventos
//! del calendario principal y las funciones puras que usan la herramienta y el aviso de −10 min.
//! Lo cablea U05b: la herramienta en `exec.rs` y el sondeo en `alerts::CalendarMonitor`.
//!
//! Secretos (§0.3): las `gcal_*` y el *access token* solo salen en el cuerpo del POST del token y en
//! la cabecera `Authorization`. De un error de Google solo se toma su código (`error` del token,
//! `reason` de la API), filtrado.

use std::fmt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use dayana_common::secrets::{ApiKey, GoogleCreds, is_valid_key};
use dayana_common::{localtime, sanitize_line};
use reqwest::Url;
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderValue};
use serde::Deserialize;
use tokio::sync::Mutex;
use tokio::time::Instant;

use crate::providers::http::{
    CONNECT_TIMEOUT, MSG_TIMEOUT, TOTAL_TIMEOUT, error_chain, http_client,
};

/// *Token endpoint* de Google.
pub const TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
/// Base de la API de Calendar, sin barra final.
pub const API_BASE: &str = "https://www.googleapis.com/calendar/v3";

/// Se renueva el *access token* cuando le queda esto o menos.
const RENEW_BEFORE: Duration = Duration::from_secs(60);
/// Vida máxima que se cree de un *access token* (Google da 1 h): así `expires_in` no desborda.
const MAX_TOKEN_LIFE: Duration = Duration::from_secs(24 * 60 * 60);
/// Tope de la lista de eventos.
const MAX_EVENTS_BODY: usize = 1024 * 1024;
/// Tope del cuerpo de la respuesta del token y de los errores de la API.
const MAX_TOKEN_BODY: usize = 64 * 1024;
/// Tope de líneas de [`format_events`] (y `maxResults` de la petición).
const MAX_EVENTS: usize = 50;
/// Tope de caracteres de un título de fuera.
const MAX_TITLE: usize = 80;
/// Solo los campos que se usan: sin descripción ni lugar (menos superficie de inyección).
const FIELDS: &str =
    "items(id,summary,status,start,end,organizer/self,attendees(self,responseStatus))";

/// Lo que se dice cuando Google ya no acepta el permiso (`invalid_grant`): el aviso de la isla y
/// la herramienta `calendar`, con el comando que lo arregla.
pub const CALENDAR_RECONNECT: &str =
    "Vuelve a conectar Google Calendar con `dayana --calendar-login` y reinicia Dayana";

/// Por qué no se pudo hablar con Google. Ningún texto lleva un secreto, la URL ni un cuerpo de
/// Google; de su error solo va el código (`invalid_client`…), ya filtrado.
#[derive(Debug, thiserror::Error)]
pub enum CalendarError {
    /// `invalid_grant`: el permiso se revocó o caducó. Calendar se apaga hasta reiniciar.
    #[error(
        "Google ya no acepta el permiso de Calendar: vuelve a conectarlo con `dayana --calendar-login`"
    )]
    Revoked,
    /// Google rechazó la petición del token con este código.
    #[error("Google rechazó la petición del token: {0}")]
    Google(String),
    /// Un estado de error sin código de OAuth; `reason` es el de la API (`accessNotConfigured`…).
    #[error("Google respondió con el estado HTTP {code}{}", reason_note(.reason))]
    Status { code: u16, reason: Option<String> },
    #[error("error de red con Google: {0}")]
    Network(&'static str),
    #[error("respuesta de Google no válida: {0}")]
    Invalid(&'static str),
}

fn reason_note(reason: &Option<String>) -> String {
    reason
        .as_ref()
        .map(|r| format!(" ({r})"))
        .unwrap_or_default()
}

impl CalendarError {
    /// `true` si vale la pena reintentar en el próximo tic. `false` si no se arregla solo: el
    /// permiso revocado o un cliente OAuth mal configurado (U05b apaga Calendar y avisa).
    pub fn is_transient(&self) -> bool {
        match self {
            CalendarError::Revoked => false,
            CalendarError::Google(code) => !matches!(
                code.as_str(),
                "invalid_client" | "unauthorized_client" | "invalid_request"
            ),
            CalendarError::Status { .. }
            | CalendarError::Network(_)
            | CalendarError::Invalid(_) => true,
        }
    }
}

/// Respuesta del asistente propio (`attendees[self].responseStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reply {
    Accepted,
    Tentative,
    NeedsAction,
    Declined,
}

/// Inicio o fin de un evento.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum When {
    /// Segundos Unix y `HH:MM` local.
    At {
        unix: i64,
        hhmm: String,
    },
    AllDay,
    /// Google no dio fecha o dio una que no se entiende: se lista, pero nunca avisa.
    Unknown,
}

/// Un evento de Google. El título ya viene limpio ([`parse_events`]): una línea, sin control,
/// bidi ni invisibles, 80 caracteres como mucho.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    pub id: String,
    pub title: String,
    pub start: When,
    pub end: When,
    /// `organizer.self`: lo creó el usuario.
    pub mine: bool,
    /// `None` si el usuario no figura como asistente (un evento propio sin invitados).
    pub response: Option<Reply>,
}

/// Cliente de Calendar con el *access token* en caché.
pub struct Calendar {
    http: reqwest::Client,
    token_url: String,
    api_base: String,
    creds: GoogleCreds,
    zone: Option<String>,
    /// El *token* y cuándo caduca. Con `tokio::time::Instant`, para que las pruebas muevan el reloj.
    token: Mutex<Option<(ApiKey, Instant)>>,
    revoked: AtomicBool,
}

impl fmt::Debug for Calendar {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Calendar")
            .field("zone", &self.zone)
            .field("revoked", &self.revoked)
            .finish_non_exhaustive()
    }
}

impl Calendar {
    /// `token_url` y `api_base` son [`TOKEN_URL`] y [`API_BASE`] en producción. `zone` es la zona
    /// IANA para `timeZone` (ver [`zone_from_link`]).
    pub fn new(
        http: reqwest::Client,
        token_url: String,
        api_base: String,
        creds: GoogleCreds,
        zone: Option<String>,
    ) -> Calendar {
        Calendar {
            http,
            token_url,
            api_base,
            creds,
            zone,
            token: Mutex::new(None),
            revoked: AtomicBool::new(false),
        }
    }

    /// El cliente del demonio (F5-U05b): Google de verdad, solo HTTPS y con los plazos de los
    /// proveedores. Solo falla si no se puede preparar el cliente HTTP.
    pub fn google(creds: GoogleCreds, zone: Option<String>) -> Result<Calendar, reqwest::Error> {
        let http = http_client(CONNECT_TIMEOUT, TOTAL_TIMEOUT, true)?;
        Ok(Calendar::new(
            http,
            TOKEN_URL.to_owned(),
            API_BASE.to_owned(),
            creds,
            zone,
        ))
    }

    /// El *access token* de la caché, o uno nuevo si le quedan 60 s o menos.
    pub async fn access_token(&self) -> Result<ApiKey, CalendarError> {
        if self.revoked.load(Ordering::Relaxed) {
            return Err(CalendarError::Revoked);
        }
        // El candado se mantiene durante la renovación: dos llamadas a la vez piden un solo token.
        let mut cached = self.token.lock().await;
        // Otra llamada pudo apagarlo mientras se esperaba el candado.
        if self.revoked.load(Ordering::Relaxed) {
            return Err(CalendarError::Revoked);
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
            Err(CalendarError::Google(code)) if code == "invalid_grant" => {
                self.revoked.store(true, Ordering::Relaxed);
                tracing::warn!("Google Calendar: invalid_grant, se apaga hasta reiniciar");
                return Err(CalendarError::Revoked);
            }
            other => other?,
        };
        let token = reply
            .access_token
            .filter(|t| is_valid_key(t))
            .ok_or(CalendarError::Invalid("sin access_token"))?;
        let token = ApiKey::new(token);
        // Sin `expires_in` cuenta como ya caducado: no se guarda y se pide otro la próxima vez.
        let lifetime = Duration::from_secs(reply.expires_in.unwrap_or(0)).min(MAX_TOKEN_LIFE);
        *cached = Some((token.clone(), Instant::now() + lifetime));
        Ok(token)
    }

    /// Los eventos de `primary` entre `time_min` y `time_max` (RFC 3339), en el orden de Google.
    /// Incluye los rechazados; los quita [`format_events`]. Un 401 vacía la caché y se reintenta
    /// una vez con un *token* nuevo (Google puede invalidarlo antes de su hora).
    pub async fn events(
        &self,
        time_min: &str,
        time_max: &str,
    ) -> Result<Vec<Event>, CalendarError> {
        let mut url = Url::parse(&format!("{}/calendars/primary/events", self.api_base))
            .map_err(|_| CalendarError::Invalid("URL de la API"))?;
        {
            let mut q = url.query_pairs_mut();
            q.append_pair("timeMin", time_min)
                .append_pair("timeMax", time_max)
                .append_pair("singleEvents", "true")
                .append_pair("orderBy", "startTime")
                .append_pair("maxResults", &MAX_EVENTS.to_string())
                .append_pair("fields", FIELDS);
            if let Some(zone) = &self.zone {
                q.append_pair("timeZone", zone);
            }
        }
        let mut retried = false;
        let mut resp = loop {
            let token = self.access_token().await?;
            let mut auth = HeaderValue::from_str(&format!("Bearer {}", token.expose()))
                .map_err(|_| CalendarError::Invalid("access_token"))?;
            auth.set_sensitive(true);
            let resp = self
                .http
                .get(url.clone())
                .header(AUTHORIZATION, auth)
                .send()
                .await
                .map_err(network)?;
            if resp.status() != reqwest::StatusCode::UNAUTHORIZED {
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
        if !status.is_success() {
            return Err(CalendarError::Status {
                code: status.as_u16(),
                reason: api_reason(&mut resp).await,
            });
        }
        let body = read_capped(&mut resp, MAX_EVENTS_BODY)
            .await?
            .ok_or(CalendarError::Invalid("lista de eventos de más de 1 MiB"))?;
        parse_events(&body)
    }
}

/// El `reason` de un error de la API (`{"error":{"errors":[{"reason":…}]}}`), filtrado. El resto
/// del cuerpo no se usa: el mensaje puede repetir texto ajeno.
async fn api_reason(resp: &mut reqwest::Response) -> Option<String> {
    // Un cuerpo ilegible o cortado solo deja el error sin `reason` (`.ok()`: el estado ya basta).
    let bytes = read_capped(resp, MAX_TOKEN_BODY).await.ok()??;
    let v: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let reason = v
        .get("error")?
        .get("errors")?
        .get(0)?
        .get("reason")?
        .as_str()?;
    short_code(reason, true)
}

/// Lo que se lee de la respuesta del token (refresco o código).
#[derive(Deserialize)]
pub(crate) struct TokenReply {
    pub(crate) access_token: Option<String>,
    pub(crate) expires_in: Option<u64>,
    pub(crate) refresh_token: Option<String>,
}

/// POST `x-www-form-urlencoded` al *token endpoint*. De un error de Google solo se queda el código
/// (`CalendarError::Google`); el cuerpo nunca sale de aquí.
pub(crate) async fn post_token(
    http: &reqwest::Client,
    token_url: &str,
    pairs: &[(&str, &str)],
) -> Result<TokenReply, CalendarError> {
    let url = Url::parse(token_url).map_err(|_| CalendarError::Invalid("URL del token"))?;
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
        .ok_or(CalendarError::Invalid(
            "respuesta del token demasiado grande",
        ))?;
    if !status.is_success() {
        let code = serde_json::from_slice::<serde_json::Value>(&bytes)
            .ok()
            .and_then(|v| v.get("error")?.as_str().map(google_code));
        // Sin JSON o sin `error` legible, solo el estado (`.ok()`: el cuerpo no se usa).
        return Err(code.map_or(
            CalendarError::Status {
                code: status.as_u16(),
                reason: None,
            },
            CalendarError::Google,
        ));
    }
    // El error de serde cita el texto: se cambia por uno fijo.
    serde_json::from_slice(&bytes).map_err(|_| CalendarError::Invalid("respuesta del token"))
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
async fn read_capped(
    resp: &mut reqwest::Response,
    limit: usize,
) -> Result<Option<Vec<u8>>, CalendarError> {
    let mut body = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(network)? {
        if chunk.len() > limit - body.len() {
            return Ok(None);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(Some(body))
}

/// Texto fijo: el `Display` de reqwest puede llevar la URL. La causa (sin URL) va al registro.
fn network(e: reqwest::Error) -> CalendarError {
    let timeout = e.is_timeout();
    tracing::warn!(causa = %error_chain(e), "fallo de red con Google");
    CalendarError::Network(if timeout {
        MSG_TIMEOUT
    } else {
        "no se pudo conectar con Google"
    })
}

#[derive(Deserialize)]
struct Items {
    #[serde(default)]
    items: Vec<Item>,
}

#[derive(Deserialize)]
struct Item {
    #[serde(default)]
    id: String,
    summary: Option<String>,
    status: Option<String>,
    #[serde(default)]
    start: Time,
    #[serde(default)]
    end: Time,
    organizer: Option<Person>,
    #[serde(default)]
    attendees: Vec<Person>,
}

#[derive(Deserialize, Default)]
struct Time {
    #[serde(rename = "dateTime")]
    date_time: Option<String>,
    date: Option<String>,
}

#[derive(Deserialize)]
struct Person {
    #[serde(rename = "self", default)]
    me: bool,
    #[serde(rename = "responseStatus")]
    response: Option<String>,
}

/// La lista de Google, sin los cancelados y con los títulos ya limpios (el único sitio donde se
/// limpian: de aquí salen la herramienta y el aviso).
pub(crate) fn parse_events(body: &[u8]) -> Result<Vec<Event>, CalendarError> {
    let items: Items =
        serde_json::from_slice(body).map_err(|_| CalendarError::Invalid("lista de eventos"))?;
    let when = |t: &Time| match (&t.date_time, &t.date) {
        (Some(dt), _) => match localtime::event_time(dt) {
            Some((unix, hhmm)) => When::At { unix, hhmm },
            None => {
                tracing::warn!("Google Calendar: un evento trae una hora que no se entiende");
                When::Unknown
            }
        },
        (None, Some(_)) => When::AllDay,
        (None, None) => {
            tracing::warn!("Google Calendar: un evento no trae fecha");
            When::Unknown
        }
    };
    Ok(items
        .items
        .into_iter()
        .filter(|i| i.status.as_deref() != Some("cancelled"))
        .map(|i| Event {
            start: when(&i.start),
            end: when(&i.end),
            mine: i.organizer.is_some_and(|o| o.me),
            response: i.attendees.iter().find(|a| a.me).and_then(|a| {
                match a.response.as_deref()? {
                    "accepted" => Some(Reply::Accepted),
                    "tentative" => Some(Reply::Tentative),
                    "needsAction" => Some(Reply::NeedsAction),
                    "declined" => Some(Reply::Declined),
                    _ => None,
                }
            }),
            title: clean_title(i.summary.as_deref().unwrap_or("(sin título)")),
            id: i.id,
        })
        .collect())
}

/// Un título ajeno en una sola línea, sin control, bidi ni invisibles, de 80 caracteres como mucho.
fn clean_title(title: &str) -> String {
    sanitize_line(title, MAX_TITLE)
}

/// Una línea por evento, sin los rechazados y 50 como mucho (con «… y N más» si sobran):
/// «10:00–10:30 · Título (aceptada)», «todo el día · Título» o «hora desconocida · Título». Es lo
/// que recibe el modelo (resultado de herramienta, contamina).
pub fn format_events(events: &[Event]) -> String {
    let visible: Vec<&Event> = events
        .iter()
        .filter(|e| e.response != Some(Reply::Declined))
        .collect();
    let mut lines: Vec<String> = visible
        .iter()
        .take(MAX_EVENTS)
        .map(|e| {
            let when = match (&e.start, &e.end) {
                (When::At { hhmm: a, .. }, When::At { hhmm: b, .. }) => format!("{a}–{b}"),
                (When::At { hhmm, .. }, _) => hhmm.clone(),
                (When::AllDay, _) => "todo el día".to_owned(),
                (When::Unknown, _) => "hora desconocida".to_owned(),
            };
            let reply = match e.response {
                Some(Reply::Accepted) => " (aceptada)",
                Some(Reply::NeedsAction) => " (pendiente)",
                Some(Reply::Tentative) => " (tentativa)",
                Some(Reply::Declined) | None => "",
            };
            format!("{when} · {}{reply}", e.title)
        })
        .collect();
    if visible.len() > MAX_EVENTS {
        lines.push(format!("… y {} más", visible.len() - MAX_EVENTS));
    }
    if lines.is_empty() {
        "No hay eventos".to_owned()
    } else {
        lines.join("\n")
    }
}

/// Hasta cuántos segundos antes del inicio avisa [`should_alert`]: el primer tic dentro de los 11
/// minutos (con el tic de 60 s, a unos 10).
pub const ALERT_AHEAD: i64 = 660;

/// ¿Toca el aviso de −10 min? El inicio cae en `(now, now + 660 s]` y el usuario lo aceptó, lo dejó
/// en tentativo o es suyo sin invitados (D-29). Abierta por abajo: con un tic perdido, al arrancar
/// o al volver de suspender aún avisa si no ha empezado. Quien llama recuerda lo ya avisado.
pub fn should_alert(event: &Event, now_unix: i64) -> bool {
    let When::At { unix: start, .. } = event.start else {
        return false;
    };
    let wanted = match event.response {
        Some(Reply::Accepted | Reply::Tentative) => true,
        None => event.mine,
        Some(Reply::NeedsAction | Reply::Declined) => false,
    };
    wanted && (1..=ALERT_AHEAD).contains(&start.saturating_sub(now_unix))
}

// shortcut: sin timeZone si /etc/localtime no es un enlace legible (R-51); las horas salen en la zona del calendario; leer TZ del entorno si el usuario lo ve
/// La zona IANA del destino de `/etc/localtime` (`/usr/share/zoneinfo/<zona>` o la forma relativa
/// `../usr/share/zoneinfo/<zona>` de `timedatectl`). Solo `[A-Za-z0-9/_+-]`, sin partes vacías:
/// va a una URL.
pub fn zone_from_link(link: &Path) -> Option<String> {
    let link = link.to_str()?;
    let zone = link
        .strip_prefix("/usr/share/zoneinfo/")
        .or_else(|| link.strip_prefix("../usr/share/zoneinfo/"))?;
    let ok = !zone.split('/').any(str::is_empty)
        && zone
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/_+-".contains(&b));
    ok.then(|| zone.to_owned())
}

#[cfg(test)]
#[path = "calendar_tests.rs"]
mod tests;
