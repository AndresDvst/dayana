//! Avisos de la isla (F5-U01, RF-08.11, ADR-32): los últimos 5, en memoria (y en un archivo 0600 de
//! `XDG_RUNTIME_DIR` solo durante el re-exec de `ReloadConfig`, D2 del cierre de F5). La propiedad
//! D-Bus `Alerts` los publica y `DismissAlert` los quita. Desde F5-U03 (RF-08.13, D-8), también
//! la batería (UPower), el disco y los recordatorios; desde F5-U04 (D-9), los pipelines fallidos;
//! desde F5-U05b (RF-08.10, D-29), las reuniones de Google Calendar a −10 min.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use dayana_common::config::{AlertsConfig, App, AppsOff, Forge, ProviderKind, WatchRepo};
use dayana_common::sanitize_line;
use tokio::sync::{mpsc, watch};

use crate::providers::{SlotState, SlotStatus};

/// Cuántos avisos se guardan: el sexto echa al Info más viejo (o al Warn más viejo si no hay Info).
const CAP: usize = 5;
/// Ids vistos por repositorio o reunión; al entrar uno más sale el más viejo.
const SEEN_CAP: usize = 200;
/// Tope del texto entero de un aviso, en caracteres: cabe una ruta larga y la acción que la sigue
/// (p. ej. «chmod 600»). Desvío del 200 del plan, por M2 de la G2.
const TEXT_MAX: usize = 300;
/// Tope del trozo que viene de fuera (título, workflow, repo), en caracteres.
const EXTERNAL_MAX: usize = 80;
/// Avisos pendientes de decir en voz alta; los que no caben solo se ven (F5-U03b, §0.2 punto 6).
pub const ANNOUNCE_CAP: usize = 4;

/// El aviso de cada captura de pantalla (D-13).
pub(crate) const SCREEN_TAKEN: &str = "Capturé la pantalla";

/// Nivel de un aviso. Por D-Bus viaja como texto (`as_str`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// Para saber: no pide nada al usuario.
    Info,
    /// Algo no funciona y el usuario puede arreglarlo (una clave, la configuración, la voz).
    Warn,
}

impl Level {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Level::Info => "info",
            Level::Warn => "warn",
        }
    }
}

/// Un aviso de la isla. Por D-Bus viaja como `(id, nivel, texto)` (`a(tss)`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alert {
    pub id: u64,
    pub level: Level,
    pub text: String,
}

/// Los avisos vivos, del más viejo al más nuevo. El FIFO es el valor del `watch`: su candado de
/// escritura serializa `push` y `dismiss`, así que los ids entran en la lista en orden y cada cambio
/// llega a quien escucha.
#[derive(Debug)]
pub struct AlertStore {
    rows: watch::Sender<Vec<Alert>>,
    /// El próximo id; empieza en 1 (la isla rechaza el 0) y nunca se reutiliza.
    next: AtomicU64,
    /// A quién se le pasa cada aviso nuevo para decirlo en voz alta (F5-U03b).
    announce: Option<mpsc::Sender<String>>,
    /// Con `[alerts] speak = false` (MB-04): un emisor que nunca se usa, para que el receptor de la
    /// voz siga abierto y no reciba nada, en vez de dar `None` como si el anunciador hubiera caído.
    _held: Option<mpsc::Sender<String>>,
    /// Solo en las pruebas: se llama en el instante de cada aviso guardado (A4 de PT).
    #[cfg(test)]
    hook: Option<PushHook>,
}

/// Lo que llama `push` al guardar un aviso, en las pruebas de la librería.
#[cfg(test)]
pub(crate) struct PushHook(Box<dyn Fn() + Send + Sync>);

#[cfg(test)]
impl std::fmt::Debug for PushHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PushHook")
    }
}

impl AlertStore {
    #[must_use]
    pub fn new() -> Arc<Self> {
        Self::build(None, None)
    }

    /// Como `new`, pero cada aviso nuevo va también a `announce` (la voz decide si lo dice).
    #[must_use]
    pub fn with_announcer(announce: mpsc::Sender<String>) -> Arc<Self> {
        Self::build(Some(announce), None)
    }

    fn build(
        announce: Option<mpsc::Sender<String>>,
        held: Option<mpsc::Sender<String>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            rows: watch::Sender::new(Vec::new()),
            next: AtomicU64::new(1),
            announce,
            _held: held,
            #[cfg(test)]
            hook: None,
        })
    }

    /// Un almacén que llama a `hook` en el instante de guardar cada aviso.
    #[cfg(test)]
    pub(crate) fn with_push_hook(hook: impl Fn() + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self {
            rows: watch::Sender::new(Vec::new()),
            next: AtomicU64::new(1),
            announce: None,
            _held: None,
            hook: Some(PushHook(Box::new(hook))),
        })
    }

    /// Añade un aviso, saneado con [`sanitize_line`] a 300 caracteres. Uno igual (nivel y texto) se
    /// quita y vuelve al final con un id nuevo: así se publica y se dice otra vez (la segunda
    /// batería baja, el mismo recordatorio, otra captura) sin ocupar dos huecos. Lleno, sale el
    /// Info más viejo; si todos son Warn, sale el Warn más viejo para otro Warn, y un Info que
    /// llega se descarta (M-SF): un Info nunca echa a un Warn. Lo que sale deja un `warn!`.
    pub fn push(&self, level: Level, text: &str) {
        self.try_push(level, text);
    }

    /// Si un aviso de `level` entraría ahora: con la lista llena de `Warn`, un `Info` se descarta.
    pub fn accepts(&self, level: Level) -> bool {
        let rows = self.rows.borrow();
        level == Level::Warn || rows.len() < CAP || rows.iter().any(|a| a.level == Level::Info)
    }

    /// Como [`AlertStore::push`], y dice si el aviso quedó guardado.
    pub fn try_push(&self, level: Level, text: &str) -> bool {
        let text = sanitize_line(text, TEXT_MAX);
        let stored = self.rows.send_if_modified(|rows| {
            if let Some(i) = rows.iter().position(|a| a.level == level && a.text == text) {
                rows.remove(i);
            }
            if rows.len() >= CAP {
                let oldest_info = rows.iter().position(|a| a.level == Level::Info);
                let (out_level, out_text) = match oldest_info {
                    Some(i) => {
                        let out = rows.remove(i);
                        (out.level, out.text)
                    }
                    None if level == Level::Info => (level, text.clone()),
                    None => {
                        let out = rows.remove(0);
                        (out.level, out.text)
                    }
                };
                // Sin el texto: puede llevar un título o un repositorio de fuera.
                tracing::warn!(
                    nivel = out_level.as_str(),
                    categoria = category(&out_text),
                    "avisos llenos: se quita uno sin leer"
                );
                if oldest_info.is_none() && level == Level::Info {
                    return false;
                }
            }
            // Dentro del candado: el id y la posición en la lista van a la par.
            let id = self.next.fetch_add(1, Ordering::Relaxed);
            rows.push(Alert {
                id,
                level,
                text: text.clone(),
            });
            true
        });
        if !stored {
            return false;
        }
        #[cfg(test)]
        if let Some(hook) = &self.hook {
            (hook.0)();
        }
        tracing::info!(
            nivel = level.as_str(),
            categoria = category(&text),
            "aviso nuevo"
        );
        // `try_send`: `push` nunca espera (se llama sin runtime y desde cualquier tarea). Lo que no
        // cabe o no tiene oyente solo se ve (§0.2, punto 6).
        if let Some(tx) = &self.announce
            && let Err(e) = tx.try_send(text)
        {
            tracing::debug!("aviso sin decir en voz alta: {e}");
        }
        true
    }

    /// Quita el aviso `id`. `false` si no existía (y entonces no publica nada).
    pub fn dismiss(&self, id: u64) -> bool {
        self.rows.send_if_modified(|rows| {
            let before = rows.len();
            rows.retain(|a| a.id != id);
            rows.len() != before
        })
    }

    /// Los avisos de ahora, sin crear un receptor.
    #[must_use]
    pub fn snapshot(&self) -> Vec<Alert> {
        self.rows.borrow().clone()
    }

    #[must_use]
    pub fn watch(&self) -> watch::Receiver<Vec<Alert>> {
        self.rows.subscribe()
    }
}

/// La primera palabra del aviso, sin puntuación: dice de qué es («Batería», «Recordatorio»,
/// «Reunión»…) sin el resto, que puede venir de fuera. Todos los avisos empiezan por texto propio.
fn category(text: &str) -> &str {
    let word = text.split_once(' ').map_or(text, |(word, _)| word);
    word.trim_end_matches([':', ',', '.'])
}

/// El almacén del demonio y el receptor de su anunciante (F5-U03b). Lo que guarda `quiet` solo se
/// ve: se vacía del canal antes de devolverlo (los avisos del arranque no se dicen).
#[must_use]
pub fn announcing_store(
    quiet: impl FnOnce(&AlertStore),
) -> (Arc<AlertStore>, mpsc::Receiver<String>) {
    announcing_store_if(true, quiet)
}

/// Como [`announcing_store`], pero con `speak = false` (MB-04) el almacén no lleva anunciador: los
/// avisos se ven y no se dicen. El receptor sigue abierto y no recibe nunca.
#[must_use]
pub fn announcing_store_if(
    speak: bool,
    quiet: impl FnOnce(&AlertStore),
) -> (Arc<AlertStore>, mpsc::Receiver<String>) {
    let (tx, mut rx) = mpsc::channel(ANNOUNCE_CAP);
    let store = if speak {
        AlertStore::with_announcer(tx)
    } else {
        AlertStore::build(None, Some(tx))
    };
    quiet(&store);
    while rx.try_recv().is_ok() {}
    (store, rx)
}

/// Qué fuentes de aviso se encienden (MB-04, RF-08.11).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sources {
    pub battery: bool,
    pub disk: bool,
    pub speak: bool,
    /// `watch_repos` sin los de una forja apagada en `[apps]`, en el mismo orden.
    pub repos: Vec<WatchRepo>,
    /// Los de una forja apagada, en el mismo orden: no se vigilan y [`log_sources`] lo dice.
    pub skipped: Vec<WatchRepo>,
}

/// Las fuentes de `[alerts]` y `[apps]`. `off` son las apps APAGADAS: con `AppsOff::ALL` (`[apps]`
/// ilegible, R-65) no se vigila ninguna forja. Pura.
#[must_use]
pub fn alert_sources(alerts: &AlertsConfig, off: AppsOff) -> Sources {
    let (repos, skipped) = alerts
        .watch_repos
        .iter()
        .cloned()
        .partition(|repo| !off.is_off(forge_app(repo.forge())));
    Sources {
        battery: alerts.battery,
        disk: alerts.disk,
        speak: alerts.speak,
        repos,
        skipped,
    }
}

fn forge_app(forge: Forge) -> App {
    match forge {
        Forge::Github => App::Github,
        Forge::Gitlab => App::Gitlab,
    }
}

/// Deja en el registro, al arrancar, cada fuente apagada: un `info!` por interruptor de `[alerts]`
/// y por forja apagada (con cuántos repositorios no se vigilan, sin nombrarlos). Con todas las
/// apps apagadas (`AppsOff::ALL`) y repositorios, uno solo para todos.
pub fn log_sources(sources: &Sources, off: AppsOff) {
    if !sources.battery {
        tracing::info!("avisos de la batería apagados en [alerts] (battery = false)");
    }
    if !sources.disk {
        tracing::info!("avisos de disco apagados en [alerts] (disk = false)");
    }
    if !sources.speak {
        tracing::info!("los avisos no se dicen en voz alta: [alerts] speak = false");
    }
    if sources.skipped.is_empty() {
        return;
    }
    if off == AppsOff::ALL {
        tracing::info!(
            repositorios = sources.skipped.len(),
            "todas las apps apagadas en [apps]: ningún repositorio de watch_repos se vigila"
        );
        return;
    }
    for (forge, name) in [(Forge::Github, "GitHub"), (Forge::Gitlab, "GitLab")] {
        let n = sources
            .skipped
            .iter()
            .filter(|r| r.forge() == forge)
            .count();
        if n > 0 {
            let plural = if n == 1 { "" } else { "s" };
            tracing::info!("{name} apagado en [apps]: {n} repositorio{plural} sin vigilar");
        }
    }
}

/// El trozo de un aviso que viene de fuera (título, workflow, repo): sin espacios en los bordes y
/// [`sanitize_line`] a 80.
#[must_use]
pub fn clip(external: &str) -> String {
    sanitize_line(external.trim(), EXTERNAL_MAX)
}

/// Un aviso por cada proveedor que acaba de quedar desactivado por la clave o el saldo. Compara por
/// `kind`, porque la clave es de cada proveedor: uno que ya estaba así no vuelve a avisar, y uno que
/// no estaba en `before` no tiene con qué compararse.
#[must_use]
pub fn provider_alerts(before: &[SlotStatus], after: &[SlotStatus]) -> Vec<String> {
    let user_fix = |s: &SlotStatus| matches!(s.state, SlotState::Disabled { reason, .. } if reason.needs_user_fix());
    let mut kinds: Vec<ProviderKind> = Vec::new();
    for kind in after.iter().filter(|s| user_fix(s)).map(|s| s.kind) {
        let known = before.iter().any(|s| s.kind == kind);
        let already = before.iter().any(|s| s.kind == kind && user_fix(s));
        if known && !already && !kinds.contains(&kind) {
            kinds.push(kind);
        }
    }
    kinds
        .into_iter()
        .map(|kind| format!("La clave de {} no vale: corrígela en Ajustes", kind.name()))
        .collect()
}

mod calendar;
mod pipelines;
#[cfg(target_os = "linux")]
mod tick;
#[cfg(target_os = "linux")]
mod unread;

#[cfg(target_os = "linux")]
pub use crate::platform::linux::alerts::battery::{
    BatteryWatch, battery_branch, battery_branch_if,
};
pub use calendar::{
    CalendarMonitor, Meeting, NextMeeting, calendar_ahead, calendar_branch, initial_next_meeting,
    next_meeting, send_calendar_tick,
};
pub use pipelines::{
    PipelineMonitor, PipelineWatch, Run, RunState, minimal_env, parse_runs, pipeline_branch,
    send_pipeline_tick,
};
#[cfg(target_os = "linux")]
pub use tick::{DiskSample, DiskWatch, disk_percent, from_statvfs, remind_due, run_tick};
#[cfg(target_os = "linux")]
pub use unread::{restore_unread, save_unread_for_reexec, take_unread, unread_file};

#[cfg(test)]
mod tests {
    use super::*;

    fn full_of(level: Level) -> Arc<AlertStore> {
        let store = AlertStore::new();
        for i in 0..CAP {
            store.push(level, &format!("aviso {i}"));
        }
        store
    }

    #[test]
    fn accepts_a_warn_always_and_an_info_only_if_there_is_room_or_an_info_to_evict() {
        let warns = full_of(Level::Warn);
        assert!(!warns.accepts(Level::Info), "un Info no echa a un Warn");
        assert!(warns.accepts(Level::Warn), "un Warn siempre entra");
        warns.push(Level::Warn, "otro");
        assert_eq!(warns.snapshot().len(), CAP);

        let mixed = full_of(Level::Warn);
        mixed.dismiss(1);
        mixed.push(Level::Info, "uno");
        assert!(
            mixed.accepts(Level::Info),
            "con un Info dentro, otro Info entra"
        );

        assert!(AlertStore::new().accepts(Level::Info), "con hueco entra");
    }

    #[test]
    fn try_push_says_false_when_an_info_is_dropped_by_a_full_warn_list() {
        let warns = full_of(Level::Warn);
        assert!(!warns.try_push(Level::Info, "no cabe"));
        assert!(warns.try_push(Level::Warn, "sí cabe"));
    }

    #[test]
    fn the_screen_notice_survives_sanitizing_unchanged() {
        let store = AlertStore::new();
        assert!(store.try_push(Level::Info, SCREEN_TAKEN));
        let rows = store.snapshot();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].text, SCREEN_TAKEN);
        assert_eq!(rows[0].level, Level::Info);
    }

    #[test]
    fn try_push_sanitizes_the_text_before_storing_it() {
        let store = AlertStore::new();
        assert!(store.try_push(Level::Info, "a\nb\u{202e}c"));
        assert_eq!(store.snapshot()[0].text, "a bc");
    }
}
