//! Reuniones de Google Calendar (F5-U05b, RF-08.10).

use std::collections::VecDeque;
use std::convert::Infallible;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use dayana_common::localtime::utc_from_unix;
use tokio::sync::watch;

use super::pipelines::SEEN_CAP;
use super::{AlertStore, Level, clip};
use crate::calendar::{CALENDAR_RECONNECT, Calendar, CalendarError, Event, When, should_alert};
/// Cada cuántos segundos se refresca la caché de eventos (15 min). Por la hora y no por tics: tras
/// una suspensión, `run_tick` solo avanza un tic (`MissedTickBehavior::Skip`).
pub const CALENDAR_EVERY_SECS: i64 = 15 * 60;
/// Tras un sondeo fallido se reintenta antes (2 min): al arrancar con la red aún caída, la caché
/// está vacía y una reunión de los próximos 15 min no avisaría.
pub const CALENDAR_RETRY_SECS: i64 = 2 * 60;
/// Lo que mira cada sondeo hacia delante: los 11 min del aviso más los 15 hasta el siguiente, con
/// margen para un sondeo que falle.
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
        }
    }

    /// El tic con la hora `now_unix`: sondea si es el primero, si han pasado 15 min desde el último
    /// (2 si falló) o si el reloj fue hacia atrás, y después avisa desde la caché.
    pub async fn on_tick(&mut self, now_unix: i64, alerts: &AlertStore) {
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
        let listed = match utc_from_unix(now_unix).zip(utc_from_unix(now_unix + CALENDAR_AHEAD)) {
            Some((min, max)) => self.calendar.events(&min, &max).await,
            None => Err(CalendarError::Invalid(
                "no se pudo escribir la hora de ahora",
            )),
        };
        match listed {
            Ok(events) => {
                tracing::debug!(eventos = events.len(), "Google Calendar sondeado");
                self.cache = events;
                self.fails = 0;
                self.told_failing = false;
            }
            Err(CalendarError::Revoked) => {
                self.off = true;
                self.cache.clear();
                alerts.push(Level::Warn, CALENDAR_RECONNECT);
            }
            // Lo que no se arregla solo (`invalid_client`…) avisa al primer fallo; lo demás, al
            // tercero seguido. Se sigue sondeando: el usuario puede arreglarlo sin reiniciar.
            Err(e) => {
                self.fails = self.fails.saturating_add(1);
                // El `Display` de `CalendarError` no lleva secretos, URL ni cuerpos de Google.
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
