//! Núcleo de Google Calendar (F5-U05a, ADR-33): la lista de eventos del calendario principal y las
//! funciones puras que usan la herramienta y el aviso de −10 min. El *token* y sus errores son de la
//! cuenta, [`GoogleAuth`] (MB-10a). Lo cablea U05b: la herramienta en `exec.rs` y el sondeo en
//! `alerts::CalendarMonitor`.

use std::fmt;
use std::path::Path;
use std::sync::Arc;

use dayana_common::secrets::ApiKey;
use dayana_common::{localtime, sanitize_line};
use reqwest::Url;
use serde::Deserialize;

use crate::google::{GoogleAuth, GoogleError, read_capped};

/// Base de la API de Calendar, sin barra final.
pub const API_BASE: &str = "https://www.googleapis.com/calendar/v3";

/// Tope de la lista de eventos.
const MAX_EVENTS_BODY: usize = 1024 * 1024;
/// Tope de líneas de [`format_events`] (y `maxResults` de la petición).
// shortcut: una sola página de 50; con más de 50 eventos hasta la medianoche, los de después no avisan ni salen en NextMeeting; seguir `nextPageToken` si un día lo llena.
const MAX_EVENTS: usize = 50;
/// Tope de caracteres de un título de fuera.
const MAX_TITLE: usize = 80;
/// Solo los campos que se usan: sin descripción ni lugar (menos superficie de inyección).
const FIELDS: &str =
    "items(id,summary,status,start,end,organizer/self,attendees(self,responseStatus))";

/// Lo que se dice cuando Google ya no acepta el permiso (`invalid_grant`): el aviso de la isla y
/// la herramienta `calendar`, con el comando que lo arregla.
pub const CALENDAR_RECONNECT: &str = "Vuelve a conectar Google Calendar con `dayana --google-login` (o en Ajustes > Apps) y reinicia Dayana";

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

/// Cliente de Calendar sobre la cuenta de Google.
pub struct Calendar {
    auth: Arc<GoogleAuth>,
    api_base: String,
    zone: Option<String>,
}

impl fmt::Debug for Calendar {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Calendar")
            .field("zone", &self.zone)
            .field("auth", &self.auth)
            .finish_non_exhaustive()
    }
}

impl Calendar {
    /// `api_base` es [`API_BASE`] en producción. `zone` es la zona IANA para `timeZone` (ver
    /// [`zone_from_link`]).
    pub fn new(auth: Arc<GoogleAuth>, api_base: String, zone: Option<String>) -> Calendar {
        Calendar {
            auth,
            api_base,
            zone,
        }
    }

    /// La cuenta de Google que usa: la misma que ve `AccountStatus` y apaga `DisconnectGoogle` (MB-10b).
    pub fn auth(&self) -> &Arc<GoogleAuth> {
        &self.auth
    }

    /// El *access token* de la cuenta (ver [`GoogleAuth::access_token`]).
    pub async fn access_token(&self) -> Result<ApiKey, GoogleError> {
        self.auth.access_token().await
    }

    /// Los eventos de `primary` entre `time_min` y `time_max` (RFC 3339), en el orden de Google.
    /// Incluye los rechazados; los quita [`format_events`].
    pub async fn events(&self, time_min: &str, time_max: &str) -> Result<Vec<Event>, GoogleError> {
        let mut url = Url::parse(&format!("{}/calendars/primary/events", self.api_base))
            .map_err(|_| GoogleError::Invalid("URL de la API"))?;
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
        let mut resp = self.auth.get_authed(&url).await?;
        let body = read_capped(&mut resp, MAX_EVENTS_BODY)
            .await?
            .ok_or(GoogleError::Invalid("lista de eventos de más de 1 MiB"))?;
        parse_events(&body)
    }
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
pub(crate) fn parse_events(body: &[u8]) -> Result<Vec<Event>, GoogleError> {
    let items: Items =
        serde_json::from_slice(body).map_err(|_| GoogleError::Invalid("lista de eventos"))?;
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
            title: clean_title(i.summary.as_deref()),
            id: i.id,
        })
        .collect())
}

/// Un título ajeno en una sola línea, sin control, bidi ni invisibles, de 80 caracteres como mucho.
/// Sin título, o si tras sanear no queda nada visible, «(sin título)».
fn clean_title(title: Option<&str>) -> String {
    let clean = sanitize_line(title.unwrap_or(""), MAX_TITLE);
    if clean.trim().is_empty() {
        "(sin título)".to_owned()
    } else {
        clean
    }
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
    is_wanted(event) && (1..=ALERT_AHEAD).contains(&start.saturating_sub(now_unix))
}

/// D-29: aceptada, tentativa o suya sin invitados. Lo comparten el aviso y `NextMeeting` (MB-17d).
pub fn is_wanted(event: &Event) -> bool {
    match event.response {
        Some(Reply::Accepted | Reply::Tentative) => true,
        None => event.mine,
        Some(Reply::NeedsAction | Reply::Declined) => false,
    }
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
