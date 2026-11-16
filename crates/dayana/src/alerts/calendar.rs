//! Reuniones de Google Calendar (F5-U05b, RF-08.10).

use std::collections::VecDeque;
use std::convert::Infallible;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use dayana_common::localtime::{next_local_midnight, utc_from_unix};
use tokio::sync::watch;

use super::{AlertStore, Level, SEEN_CAP, clip};
use crate::calendar::{CALENDAR_RECONNECT, Calendar, Event, When, is_wanted, should_alert};
use crate::google::GoogleError;
/// Cada cuántos segundos se refresca la caché de eventos (15 min). Por la hora y no por tics: tras
/// una suspensión, `run_tick` solo avanza un tic (`MissedTickBehavior::Skip`).
pub const CALENDAR_EVERY_SECS: i64 = 15 * 60;
/// Tras un sondeo fallido se reintenta antes (2 min): al arrancar con la red aún caída, la caché
/// está vacía y una reunión de los próximos 15 min no avisaría.
pub const CALENDAR_RETRY_SECS: i64 = 2 * 60;
/// Lo mínimo que mira cada sondeo hacia delante: los 11 min del aviso más los 15 hasta el
/// siguiente, con margen para un sondeo que falle. Desde MB-17d llega hasta la medianoche local.
const CALENDAR_AHEAD: i64 = 40 * 60;
/// Sondeos seguidos que fallan (por causas que pueden arreglarse solas) antes de avisar.
const CALENDAR_FAILS_TO_WARN: u32 = 3;

/// Sondea Google Calendar cada 15 minutos a una caché y, en cada tic, avisa de lo que empieza en
/// los próximos 11 minutos (una vez por `(id, inicio)`).
pub struct CalendarMonitor {
    calendar: Arc<Calendar>,
    /// Lo del último sondeo que fue bien: un fallo no la vacía.
    cache: Vec<Event>,
    /// La hora Unix del último sondeo; `None` antes del primero.
    polled_at: Option<i64>,
    /// Sondeos fallidos seguidos.
    fails: u32,
    /// Ya avisó «No puedo leer Google Calendar» en esta racha de fallos.
    told_failing: bool,
    /// Permiso revocado: ya avisó y no pide nada más a Google hasta reiniciar.
    off: bool,
    /// `(id, inicio)` ya avisados, por orden de entrada; al pasar de 200 sale el más viejo.
    // shortcut: solo en memoria; un reinicio o un ReloadConfig dentro de los 11 min previos repite el aviso; persistirlo si molesta.
    warned: VecDeque<(String, i64)>,
    /// Hubo al menos un sondeo bueno: sin él, una caché vacía es `Unknown` y no `None`.
    polled_ok: bool,
    /// Adonde se publica la próxima reunión de hoy (MB-17d). `None` = nadie la mira.
    next: Option<watch::Sender<NextMeeting>>,
    /// La medianoche local siguiente a una hora; en las pruebas, fija, para no depender de la zona.
    midnight: fn(i64) -> Option<i64>,
}

/// La próxima reunión de hoy (MB-17d, D-61), que la ventana lee de la propiedad `NextMeeting`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NextMeeting {
    /// La app `calendar` está apagada en Ajustes.
    Off,
    /// Sin credenciales, o el permiso se revocó (`invalid_grant`).
    Disconnected,
    /// Aún no hubo ningún sondeo bueno.
    Unknown,
    /// Sondeo bueno y hoy no queda ninguna.
    None,
    /// El inicio en segundos Unix y el título, ya saneado.
    At { start: i64, title: String },
}

/// La reunión que empieza antes dentro de `(now, day_end)` y que el usuario quiere (D-29), con el
/// título saneado como el de un aviso. Pura: solo da `None` o `At`.
#[must_use]
pub fn next_meeting(cache: &[Event], now: i64, day_end: i64) -> NextMeeting {
    cache
        .iter()
        .filter_map(|e| match e.start {
            When::At { unix, .. } if unix > now && unix < day_end && is_wanted(e) => {
                Some((unix, e))
            }
            _ => None,
        })
        .min_by_key(|(start, _)| *start)
        .map_or(NextMeeting::None, |(start, e)| NextMeeting::At {
            start,
            title: clip(&e.title),
        })
}

/// Lo que mira cada sondeo hacia delante: hasta `day_end` (la medianoche local) y 40 min como
/// mínimo, también si `day_end` ya pasó.
#[must_use]
pub fn calendar_ahead(now: i64, day_end: i64) -> i64 {
    day_end.saturating_sub(now).max(CALENDAR_AHEAD)
}

/// El cable `(ssx)` = (estado, título, inicio); salvo `At`, título vacío e inicio 0.
#[must_use]
pub fn next_meeting_wire(view: &NextMeeting) -> (String, String, i64) {
    let state = match view {
        NextMeeting::At { start, title } => return ("event".to_owned(), title.clone(), *start),
        NextMeeting::None => "none",
        NextMeeting::Off => "off",
        NextMeeting::Disconnected => "disconnected",
        NextMeeting::Unknown => "unknown",
    };
    (state.to_owned(), String::new(), 0)
}

impl CalendarMonitor {
    #[must_use]
    pub fn new(calendar: Arc<Calendar>) -> Self {
        Self {
            calendar,
            cache: Vec::new(),
            polled_at: None,
            fails: 0,
            told_failing: false,
            off: false,
            warned: VecDeque::new(),
            polled_ok: false,
            next: None,
            midnight: next_local_midnight,
        }
    }

    /// Publica en `tx` la próxima reunión de hoy tras cada tic (MB-17d), solo si cambia.
    #[must_use]
    pub fn with_next(mut self, tx: watch::Sender<NextMeeting>) -> Self {
        self.next = Some(tx);
        self
    }

    /// Solo en las pruebas: la medianoche fija, para que no dependan de la zona del proceso.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn with_midnight(mut self, midnight: fn(i64) -> Option<i64>) -> Self {
        self.midnight = midnight;
        self
    }

    /// El tic con la hora `now_unix`: sondea si es el primero, si han pasado 15 min desde el último
    /// (2 si falló) o si el reloj fue hacia atrás, avisa desde la caché y publica la próxima reunión.
    pub async fn on_tick(&mut self, now_unix: i64, alerts: &AlertStore) {
        self.tick(now_unix, alerts).await;
        self.publish_next(now_unix);
    }

    /// Lo que publica `on_tick` en `next`, con `send_if_modified`: dos tics iguales, un solo aviso.
    fn publish_next(&self, now_unix: i64) {
        let Some(tx) = &self.next else {
            return;
        };
        let view = if self.off {
            NextMeeting::Disconnected
        } else if !self.polled_ok {
            NextMeeting::Unknown
        } else {
            match (self.midnight)(now_unix) {
                Some(day_end) => next_meeting(&self.cache, now_unix, day_end),
                // SQLite en memoria no abrió: sin el fin del día no se sabe qué es «hoy».
                None => NextMeeting::Unknown,
            }
        };
        tx.send_if_modified(|current| {
            let changed = *current != view;
            if changed {
                *current = view;
            }
            changed
        });
    }

    async fn tick(&mut self, now_unix: i64, alerts: &AlertStore) {
        if self.off {
            return;
        }
        let wait = if self.fails == 0 {
            CALENDAR_EVERY_SECS
        } else {
            CALENDAR_RETRY_SECS
        };
        if self
            .polled_at
            .is_none_or(|last| now_unix < last || now_unix - last >= wait)
        {
            self.polled_at = Some(now_unix);
            self.poll(now_unix, alerts).await;
            if self.off {
                return;
            }
        }
        for event in &self.cache {
            let When::At { unix: start, hhmm } = &event.start else {
                continue;
            };
            let key = (event.id.clone(), *start);
            if !should_alert(event, now_unix) || self.warned.contains(&key) {
                continue;
            }
            if self.warned.len() >= SEEN_CAP {
                self.warned.pop_front();
            }
            self.warned.push_back(key);
            // Hacia arriba y 10 como mucho: el primer tic de la ventana cae entre 10 y 11 min.
            let minutes = ((start - now_unix + 59) / 60).min(10);
            let unit = if minutes == 1 { "minuto" } else { "minutos" };
            let text = format!(
                "Reunión en {minutes} {unit} ({hhmm}): {}",
                clip(&event.title)
            );
            // Uno igual de otro día (un «Standup» diario sin descartar) lo reemplaza `push`.
            alerts.push(Level::Info, &text);
        }
    }

    async fn poll(&mut self, now_unix: i64, alerts: &AlertStore) {
        // Sin la medianoche (SQLite no abrió), el mínimo de siempre: los avisos siguen.
        let ahead =
            (self.midnight)(now_unix).map_or(CALENDAR_AHEAD, |end| calendar_ahead(now_unix, end));
        let listed = match utc_from_unix(now_unix).zip(utc_from_unix(now_unix + ahead)) {
            Some((min, max)) => self.calendar.events(&min, &max).await,
            None => Err(GoogleError::Invalid("no se pudo escribir la hora de ahora")),
        };
        match listed {
            Ok(events) => {
                tracing::debug!(eventos = events.len(), "Google Calendar sondeado");
                self.cache = events;
                self.fails = 0;
                self.told_failing = false;
                self.polled_ok = true;
            }
            Err(GoogleError::Revoked) => {
                self.off = true;
                self.cache.clear();
                alerts.push(Level::Warn, CALENDAR_RECONNECT);
            }
            // Lo que no se arregla solo (`invalid_client`…) avisa al primer fallo; lo demás, al
            // tercero seguido. Se sigue sondeando: el usuario puede arreglarlo sin reiniciar.
            Err(e) => {
                self.fails = self.fails.saturating_add(1);
                // El `Display` de `GoogleError` no lleva secretos, URL ni cuerpos de Google.
                tracing::warn!(error = %e, fallos = self.fails, "no se pudo leer Google Calendar");
                if !self.told_failing && (self.fails >= CALENDAR_FAILS_TO_WARN || !e.is_transient())
                {
                    self.told_failing = true;
                    alerts.push(Level::Warn, "No puedo leer Google Calendar");
                }
            }
        }
    }
}

/// Lo que `run_tick` le pasa a [`calendar_branch`] en cada tic: la hora Unix.
pub fn send_calendar_tick(tx: &watch::Sender<i64>) {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_secs()));
    match now {
        Ok(Ok(now)) => {
            tx.send_replace(now);
        }
        // Un reloj antes de 1970 (o pasado el año 292 mil millones): sin hora no se avisa de nada.
        _ => tracing::warn!(
            "el reloj del sistema no da una hora válida; Calendar espera al próximo tic"
        ),
    }
}

/// La rama de Calendar del `select!` de `serve`: cada hora que llega por `ticks`, un
/// [`CalendarMonitor::on_tick`], en serie. Si un sondeo tarda, los tics de entretanto se funden en
/// el último, y no se pierde nada: el monitor sondea y avisa por la hora. Sin monitor (sin
/// `gcal_*`) no hace nada (CC-01). NO TERMINA NUNCA.
pub async fn calendar_branch(
    mut ticks: watch::Receiver<i64>,
    monitor: Option<CalendarMonitor>,
    alerts: Arc<AlertStore>,
) -> Infallible {
    if let Some(mut monitor) = monitor {
        tracing::info!("se vigila Google Calendar");
        while ticks.changed().await.is_ok() {
            let now = *ticks.borrow_and_update();
            monitor.on_tick(now, &alerts).await;
        }
    }
    // Sin monitor, o si se soltara el emisor (vive en `run_tick`, que no termina).
    std::future::pending().await
}
