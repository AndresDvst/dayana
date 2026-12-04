//! `media_{play, pause, next, prev, status}`: música por MPRIS (RF-07.5, REQ §5.5, F2-U14).
//!
//! - Cada llamada mira los reproductores de ese momento (`ListNames` + `PlaybackStatus`) y elige uno
//!   con [`select_player`]; entre llamadas solo queda el nombre del último que controló Dayana
//!   (CC-01: sin suscripciones ni tareas residentes).
//! - Las apps ajenas pueden no contestar y zbus no pone plazo: 1 s por lectura, 3 s en total para
//!   elegir (como mucho [`MAX_PLAYERS`] reproductores) y 3 s por orden.
//! - Todo lo que manda el reproductor (título, artistas, nombre de bus y detalle de sus errores) se
//!   sanea con [`clean_field`]; al modelo le llega entre comillas, como datos, y con textos fijos.

use crate::exec::ToolOutput;
use crate::policy::Authorized;
use crate::tools::{Action, CANCELLED, DesktopAction, done};
use dayana_common::db::Outcome;
use dayana_common::{is_unsafe_char, truncate_chars};
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use zbus::fdo;
use zbus::{Connection, OwnedVariant, Variant};

/// Prefijo de los nombres de bus MPRIS, con el punto.
const PREFIX: &str = "org.mpris.MediaPlayer2.";
const MPRIS_PATH: &str = "/org/mpris/MediaPlayer2";
const PLAYER_IFACE: &str = "org.mpris.MediaPlayer2.Player";
const PROPERTIES_IFACE: &str = "org.freedesktop.DBus.Properties";
const BUS_IFACE: &str = "org.freedesktop.DBus";
/// Plazo de cada lectura (`ListNames`, `PlaybackStatus`, `Metadata`).
const READ_WAIT: Duration = Duration::from_secs(1);
/// Plazo total para elegir reproductor: mil nombres que no contestan no deben colgar el turno.
const CHOOSE_WAIT: Duration = Duration::from_secs(3);
/// Reproductores que se consultan, los primeros por nombre; el resto cuenta como omitido.
const MAX_PLAYERS: usize = 8;
/// Plazo de cada orden (`Play`, `Pause`, `Next`, `Previous`).
const ORDER_WAIT: Duration = Duration::from_secs(3);
/// Caracteres que se guardan de cada campo ajeno; si hay más, se añade «…».
const MAX_FIELD: usize = 200;

pub(crate) const NO_PLAYER: &str = "no hay ningún reproductor con música sonando ni en pausa";
const NO_ANSWER: &str = "hay reproductores abiertos que no contestaron";
const NO_BUS: &str = "no hay conexión con el bus de sesión";
const NO_LIST: &str = "no se pudo consultar el bus de sesión";
const GONE: &str = "el reproductor ya no está abierto";
const SILENT: &str = "el reproductor no contestó";
const UNREADABLE: &str = "no se pudo leer del reproductor";
const REFUSED: &str = "el reproductor rechazó la orden";
const NOT_CONFIRMED: &str = "el reproductor no confirmó la orden; pudo llegar: no la repitas sin comprobarlo con media_status";
const MAYBE_SENT: &str = "cancelado; la orden pudo llegar ya al reproductor";

/// Qué llamada falló: decide el texto para el modelo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Call {
    /// `ListNames` al propio bus.
    List,
    /// `Get` de una propiedad del reproductor.
    Read,
    /// `Play`, `Pause`, `Next` o `Previous`.
    Order,
}

/// Un reproductor tal como lo ve la pausa de MA-06: su nombre de bus, su estado y su título.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Snapshot {
    pub(crate) bus_name: String,
    pub(crate) status: PlaybackStatus,
    pub(crate) title: Option<String>,
}

/// Una orden de la pausa de MA-06.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Order {
    Pause,
    Play,
}

/// Lo que la pausa de MA-06 necesita del bus: la `Session` real y un doble en las pruebas (CC-03).
pub(crate) trait Players: Send + Sync {
    /// Los reproductores que contestan a tiempo.
    fn list(&self) -> impl Future<Output = Vec<Snapshot>> + Send;
    /// El `PlaybackStatus` de `bus_name`; `None` si no se pudo leer.
    fn status(&self, bus_name: &str) -> impl Future<Output = Option<PlaybackStatus>> + Send;
    /// Manda `order`; `false` si no llegó.
    fn send(&self, bus_name: &str, order: Order) -> impl Future<Output = bool> + Send;
}

/// Los reproductores que Dayana pausó al oír «Dayana» (MA-06, RF-08.14).
// shortcut: la identidad es el nombre de bus y no su propietario único (`:1.N`); si otro proceso del mismo usuario toma el nombre, recibiría el `Play`: cambiar a `GetNameOwner` si se ve en la G3 (SEC M3)
#[derive(Debug, Default)]
pub(crate) struct PausedSet {
    names: Mutex<Vec<String>>,
    /// Sube con cada [`PausedSet::forget_paused`]: una pausa en vuelo que empezó antes no apunta.
    generation: AtomicU64,
}

impl PausedSet {
    // Como `Session::last`: un candado envenenado no deja una lista de nombres a medias.
    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<String>> {
        self.names.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Pausa los que están en `Playing`. Edge no se pausa con Meet (D-33).
    pub(crate) async fn pause_playing(&self, players: &impl Players, meet: bool) {
        let generation = self.generation.load(Ordering::SeqCst);
        let mut paused = 0;
        for p in players.list().await {
            if p.status != PlaybackStatus::Playing || keeps_playing(&p, meet) {
                continue;
            }
            if players.send(&p.bus_name, Order::Pause).await {
                let mut list = self.lock();
                // Con el candado: `forget_paused` sube la generación también con él.
                if self.generation.load(Ordering::SeqCst) == generation
                    && !list.contains(&p.bus_name)
                {
                    list.push(p.bus_name);
                }
                paused += 1;
            }
        }
        tracing::info!(pausados = paused, "media: música pausada al oír «Dayana»");
    }

    /// Reanuda solo los pausados por Dayana que siguen en `Paused`, y olvida la lista.
    pub(crate) async fn resume_paused(&self, players: &impl Players) {
        // Se olvida también lo que no se pueda reanudar: un nombre viejo no debe recibir un `Play`.
        let ours = std::mem::take(&mut *self.lock());
        if ours.is_empty() {
            return;
        }
        let (mut resumed, mut failed) = (0, 0);
        for name in &ours {
            match players.status(name).await {
                Some(PlaybackStatus::Paused) if players.send(name, Order::Play).await => {
                    resumed += 1;
                }
                Some(PlaybackStatus::Paused) | None => failed += 1,
                // Suena o se paró: lo cambió el usuario, no se toca.
                Some(_) => {}
            }
        }
        if failed > 0 {
            tracing::warn!(
                fallidos = failed,
                "media: no se pudo reanudar parte de la música pausada al oír «Dayana»"
            );
        }
        tracing::info!(reanudados = resumed, "media: música reanudada");
    }

    /// Olvida lo pausado: una orden de música del usuario manda sobre la reanudación.
    pub(crate) fn forget_paused(&self) {
        let mut list = self.lock();
        self.generation.fetch_add(1, Ordering::SeqCst);
        list.clear();
    }
}

/// D-33: Edge sigue sonando si hay una reunión o su pestaña es la de Meet. Sin título no se sabe:
/// sigue sonando (falla cerrado).
// shortcut: Edge se reconoce por su `label` («edge», error 17) y Meet por «Meet» en el título; comprobar ambos en la G3 en el PC (C-12)
fn keeps_playing(p: &Snapshot, meet: bool) -> bool {
    if !is_edge(&p.bus_name) {
        return false;
    }
    if meet {
        return true;
    }
    match p.title.as_deref() {
        Some(t) => t.contains("Meet"),
        None => {
            tracing::debug!("media: Edge sin título legible; no se pausa (D-33)");
            true
        }
    }
}

fn is_edge(bus_name: &str) -> bool {
    label(bus_name) == "edge"
}

/// El bus de sesión del demonio y el último reproductor que controló Dayana.
#[derive(Debug)]
pub(crate) struct Session {
    bus: Connection,
    /// Solo una preferencia para [`select_player`]; vive en memoria, sin persistir.
    last: Mutex<Option<String>>,
    /// Lo que pausó Dayana al oír «Dayana» (MA-06).
    paused: PausedSet,
}

impl Session {
    pub(crate) fn new(bus: Connection) -> Session {
        Session {
            bus,
            last: Mutex::new(None),
            paused: PausedSet::default(),
        }
    }

    /// Olvida lo pausado al oír «Dayana»: la orden de música del usuario manda (MA-06).
    pub(crate) fn forget_paused(&self) {
        self.paused.forget_paused();
    }

    /// Solo pruebas: la lista de lo pausado al oír «Dayana», para mirarla o poblarla.
    #[cfg(test)]
    pub(crate) fn paused(&self) -> std::sync::MutexGuard<'_, Vec<String>> {
        self.paused.lock()
    }

    // Un candado envenenado solo dice que otro hilo entró en pánico con él: un `Option<String>` no
    // queda a medias y el último es solo una preferencia, así que se sigue usando.
    fn last(&self) -> Option<String> {
        self.last
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn remember(&self, bus_name: &str) {
        *self.last.lock().unwrap_or_else(PoisonError::into_inner) = Some(bus_name.to_owned());
    }

    /// El reproductor elegido entre los que contestan a tiempo y cuántos se omitieron.
    async fn choose(&self) -> Result<(Option<PlayerInfo>, usize), ToolOutput> {
        let (found, skipped) = self.list_players().await?;
        Ok((
            select_player(&found, self.last().as_deref()).cloned(),
            skipped,
        ))
    }

    /// Los reproductores que contestan a tiempo y cuántos se omitieron (no contestaron,
    /// contestaron mal, no cupieron en el plazo total o pasaban de [`MAX_PLAYERS`]).
    async fn list_players(&self) -> Result<(Vec<PlayerInfo>, usize), ToolOutput> {
        let deadline = Instant::now() + CHOOSE_WAIT;
        let names = bounded(Call::List, "ListNames", BUS_IFACE, READ_WAIT, async {
            let reply = self
                .bus
                .call_method(
                    Some(BUS_IFACE),
                    "/org/freedesktop/DBus",
                    Some(BUS_IFACE),
                    "ListNames",
                    &(),
                )
                .await?;
            reply.body().deserialize::<Vec<String>>()
        })
        .await
        .map_err(|text| done(Outcome::Error, text))?;
        let (names, mut skipped) = first_by_name(players(&names));
        if skipped > 0 {
            tracing::warn!(
                omitidos = skipped,
                maximo = MAX_PLAYERS,
                "media: demasiados reproductores; se miran solo los primeros por nombre"
            );
        }
        let total = names.len();
        let mut found = Vec::new();
        // shortcut: se leen uno tras otro, con 3 s en total; con varios colgados, los últimos por nombre se quedan sin leer: leerlos en paralelo si en la G3 molesta
        for (i, bus_name) in names.into_iter().enumerate() {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                tracing::warn!(
                    omitidos = total - i,
                    "media: se acabó el plazo para leer los reproductores"
                );
                skipped += total - i;
                break;
            }
            let read = get(&self.bus, &bus_name, "PlaybackStatus");
            let Ok(value) = bounded(
                Call::Read,
                "PlaybackStatus",
                &bus_name,
                READ_WAIT.min(left),
                read,
            )
            .await
            else {
                // `bounded` ya dejó el detalle en el registro.
                skipped += 1;
                continue;
            };
            match &*value {
                Variant::Str(s) => found.push(PlayerInfo {
                    status: PlaybackStatus::parse(s),
                    bus_name,
                }),
                _ => {
                    tracing::warn!(
                        reproductor = %bus_name,
                        "media: PlaybackStatus no es texto; se omite el reproductor"
                    );
                    skipped += 1;
                }
            }
        }
        Ok((found, skipped))
    }
}

impl Players for Session {
    async fn list(&self) -> Vec<Snapshot> {
        // Sin lista no hay nada que pausar ni reanudar; `bounded` ya dejó el fallo en el registro.
        let Ok((found, _skipped)) = self.list_players().await else {
            return Vec::new();
        };
        let mut out = Vec::with_capacity(found.len());
        for p in found {
            // El título solo hace falta para D-33: no se lee el de los demás.
            let title = if p.status == PlaybackStatus::Playing && is_edge(&p.bus_name) {
                let read = metadata(&self.bus, &p.bus_name);
                match bounded(Call::Read, "Metadata", &p.bus_name, READ_WAIT, read).await {
                    // Saneado y con tope (SEC B2): lo escribe la app ajena.
                    Ok(meta) => track(&meta).0.map(|t| clean_field(&t)),
                    // `bounded` ya lo registró; sin título, Edge no se pausa (D-33).
                    Err(_text) => None,
                }
            } else {
                None
            };
            out.push(Snapshot {
                bus_name: p.bus_name,
                status: p.status,
                title,
            });
        }
        out
    }

    async fn status(&self, bus_name: &str) -> Option<PlaybackStatus> {
        let read = get(&self.bus, bus_name, "PlaybackStatus");
        // `bounded` ya dejó el fallo en el registro.
        let Ok(value) = bounded(Call::Read, "PlaybackStatus", bus_name, READ_WAIT, read).await
        else {
            return None;
        };
        match &*value {
            Variant::Str(s) => Some(PlaybackStatus::parse(s)),
            _ => {
                tracing::warn!(reproductor = %bus_name, "media: PlaybackStatus no es texto");
                None
            }
        }
    }

    async fn send(&self, bus_name: &str, order: Order) -> bool {
        let method = match order {
            Order::Pause => "Pause",
            Order::Play => "Play",
        };
        let call =
            self.bus
                .call_method(Some(bus_name), MPRIS_PATH, Some(PLAYER_IFACE), method, &());
        // Sin confirmar pudo llegar: cuenta como enviada, para no dejar la música en pausa.
        match bounded(Call::Order, method, bus_name, ORDER_WAIT, call).await {
            Ok(_reply) => true,
            Err(text) => text == NOT_CONFIRMED,
        }
    }
}

impl crate::voice::MediaPauser for Session {
    fn pause_playing(&self, meet: bool) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(async move { self.paused.pause_playing(self, meet).await })
    }

    fn resume_paused(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(async move { self.paused.resume_paused(self).await })
    }
}

/// Ejecuta una acción `media_*` autorizada (G2 de F2, TD M2). Sin bus de sesión falla cerrado.
pub(crate) async fn run(
    session: Option<&Session>,
    a: &Authorized,
    cancel: &CancellationToken,
) -> ToolOutput {
    let Action::Desktop(action) = a.action() else {
        tracing::error!(
            action = a.action().kind(),
            "media: la acción autorizada no es de escritorio"
        );
        return done(
            Outcome::NotExecuted,
            "no es una acción de música; no se ejecutó",
        );
    };
    // `None` es `media_status`.
    let order = match action {
        DesktopAction::MediaPlay
        | DesktopAction::MediaPause
        | DesktopAction::MediaNext
        | DesktopAction::MediaPrev
        | DesktopAction::MediaStatus => order_label(action),
        // Sin la acción en el registro: `ClipboardWrite` lleva el contenido.
        DesktopAction::Wallpaper { .. }
        | DesktopAction::OpenPath { .. }
        | DesktopAction::OpenUrl { .. }
        | DesktopAction::WebSearch { .. }
        | DesktopAction::Youtube { .. }
        | DesktopAction::OpenApp { .. }
        | DesktopAction::CloseApp { .. }
        | DesktopAction::ListApps
        | DesktopAction::ClipboardRead
        | DesktopAction::ClipboardWrite { .. }
        | DesktopAction::Screenshot => {
            tracing::error!("media: llegó una acción que no es de música");
            return done(
                Outcome::NotExecuted,
                "no es una acción de música; no se ejecutó",
            );
        }
    };
    let Some(session) = session else {
        tracing::warn!("media: el ejecutor no tiene bus de sesión");
        return done(Outcome::Error, NO_BUS);
    };
    let Some(chosen) = cancel.run_until_cancelled(session.choose()).await else {
        return done(Outcome::Cancelled, CANCELLED);
    };
    let (player, skipped) = match chosen {
        Ok((Some(player), skipped)) => (player, skipped),
        Ok((None, skipped)) => return no_player(order.is_none(), skipped),
        Err(out) => return out,
    };
    let name = label(&player.bus_name);
    let Some((method, said)) = order else {
        let read = bounded(
            Call::Read,
            "Metadata",
            &player.bus_name,
            READ_WAIT,
            metadata(&session.bus, &player.bus_name),
        );
        return match cancel.run_until_cancelled(read).await {
            None => done(Outcome::Cancelled, CANCELLED),
            Some(Ok(meta)) => {
                let (title, artists) = track(&meta);
                let text = status_text(&name, player.status, title.as_deref(), &artists);
                done(Outcome::Ok, with_skipped(text, skipped))
            }
            Some(Err(text)) => done(Outcome::Error, text),
        };
    };
    let call = bounded(
        Call::Order,
        method,
        &player.bus_name,
        ORDER_WAIT,
        session.bus.call_method(
            Some(player.bus_name.as_str()),
            MPRIS_PATH,
            Some(PLAYER_IFACE),
            method,
            &(),
        ),
    );
    match cancel.run_until_cancelled(call).await {
        None => done(Outcome::Cancelled, MAYBE_SENT),
        Some(Ok(_reply)) => {
            session.remember(&player.bus_name);
            done(Outcome::Ok, with_skipped(order_text(said, &name), skipped))
        }
        Some(Err(text)) => done(Outcome::Error, text),
    }
}

/// El método MPRIS de una orden de música y cómo se nombra en la respuesta; `None` si no es una
/// orden (`media_status` y lo que no es de música).
fn order_label(action: &DesktopAction) -> Option<(&'static str, &'static str)> {
    match action {
        DesktopAction::MediaPlay => Some(("Play", "Reproducir")),
        DesktopAction::MediaPause => Some(("Pause", "Pausa")),
        DesktopAction::MediaNext => Some(("Next", "Siguiente")),
        DesktopAction::MediaPrev => Some(("Previous", "Anterior")),
        _ => None,
    }
}

/// Solo consta que la orden salió: lo que suena se sabe con `media_status` (ADR-38, error 18).
fn order_text(order: &str, name: &str) -> String {
    format!(
        "orden {order} enviada a {name}; no sé qué suena: compruébalo con media_status antes de decirlo"
    )
}

/// Sin reproductor elegido. Si alguno no contestó, no se puede decir que no haya música.
fn no_player(is_status: bool, skipped: usize) -> ToolOutput {
    if skipped > 0 {
        done(Outcome::Error, NO_ANSWER)
    } else if is_status {
        // Para `media_status` es una respuesta; para una orden, no se hizo nada.
        done(Outcome::Ok, NO_PLAYER)
    } else {
        done(Outcome::Error, NO_PLAYER)
    }
}

/// `text` con cuántos reproductores no contestaron al elegir: el elegido puede no ser el que suena.
fn with_skipped(text: String, skipped: usize) -> String {
    match skipped {
        0 => text,
        1 => format!("{text} (además, 1 reproductor no contestó)"),
        n => format!("{text} (además, {n} reproductores no contestaron)"),
    }
}

/// Los [`MAX_PLAYERS`] primeros por nombre y cuántos quedan fuera.
fn first_by_name(mut names: Vec<String>) -> (Vec<String>, usize) {
    names.sort();
    let over = names.len().saturating_sub(MAX_PLAYERS);
    names.truncate(MAX_PLAYERS);
    (names, over)
}

/// `fut` con plazo `wait`. El fallo sale como el texto fijo para el modelo; el detalle, saneado, va
/// al registro.
async fn bounded<T>(
    call: Call,
    what: &str,
    dest: &str,
    wait: Duration,
    fut: impl Future<Output = zbus::Result<T>>,
) -> Result<T, &'static str> {
    match tokio::time::timeout(wait, fut).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(e)) => {
            // El detalle lo escribe la app ajena: sin controles y con tope, como el resto.
            tracing::warn!(
                reproductor = %dest,
                llamada = what,
                detalle = %clean_field(&e.to_string()),
                "media: falló la llamada"
            );
            Err(failure(Some(&e), call))
        }
        Err(_elapsed) => {
            tracing::warn!(
                reproductor = %dest,
                llamada = what,
                plazo_ms = wait.as_millis(),
                "media: no contestó a tiempo"
            );
            Err(failure(None, call))
        }
    }
}

/// El texto para el modelo de una llamada que falló; `None` es que venció nuestro plazo.
fn failure(e: Option<&zbus::Error>, call: Call) -> &'static str {
    let fdo = match e {
        // La orden pudo salir antes de que se cortara la conexión.
        Some(zbus::Error::InputOutput(_)) if call == Call::Order => return NOT_CONFIRMED,
        Some(zbus::Error::InputOutput(_)) => return NO_BUS,
        Some(zbus::Error::FDO(f)) => Some(&**f),
        _ => None,
    };
    let gone = matches!(
        fdo,
        Some(fdo::Error::ServiceUnknown(_) | fdo::Error::NameHasNoOwner(_))
    );
    let unanswered =
        e.is_none() || matches!(fdo, Some(fdo::Error::NoReply(_) | fdo::Error::Timeout(_)));
    match call {
        Call::List => NO_LIST,
        // Ahí la orden no llegó a nadie.
        Call::Read | Call::Order if gone => GONE,
        Call::Read if unanswered => SILENT,
        Call::Read => UNREADABLE,
        // Sin respuesta no se sabe si se aplicó: repetir un `Next` saltaría dos pistas.
        Call::Order if unanswered => NOT_CONFIRMED,
        Call::Order => REFUSED,
    }
}

/// `org.freedesktop.DBus.Properties.Get` de una propiedad del reproductor.
async fn get(bus: &Connection, dest: &str, prop: &str) -> zbus::Result<OwnedVariant> {
    let reply = bus
        .call_method(
            Some(dest),
            MPRIS_PATH,
            Some(PROPERTIES_IFACE),
            "Get",
            &(PLAYER_IFACE, prop),
        )
        .await?;
    reply.body().deserialize::<OwnedVariant>()
}

/// `Metadata` del reproductor como diccionario; si no lo es, es un error.
async fn metadata(bus: &Connection, dest: &str) -> zbus::Result<HashMap<String, OwnedVariant>> {
    HashMap::try_from(get(bus, dest, "Metadata").await?)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PlaybackStatus {
    Playing,
    Paused,
    Stopped,
    Other,
}

impl PlaybackStatus {
    /// El valor de la propiedad `PlaybackStatus`, tal cual lo define MPRIS.
    pub(crate) fn parse(s: &str) -> Self {
        match s {
            "Playing" => PlaybackStatus::Playing,
            "Paused" => PlaybackStatus::Paused,
            "Stopped" => PlaybackStatus::Stopped,
            _ => PlaybackStatus::Other,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PlayerInfo {
    pub(crate) bus_name: String,
    pub(crate) status: PlaybackStatus,
}

/// Los nombres de bus de reproductores MPRIS, sin `playerctld`: es un intermediario de los demás y
/// saldría repetido.
pub(crate) fn players(names: &[String]) -> Vec<String> {
    names
        .iter()
        .filter(|n| {
            n.strip_prefix(PREFIX)
                .is_some_and(|rest| !rest.is_empty() && rest != "playerctld")
        })
        .cloned()
        .collect()
}

/// El reproductor sobre el que actuar (decisión 4 del plan): el que suena (y, si suenan varios, el
/// último que controló Dayana o el primero por nombre); si no suena ninguno, el último si está en
/// pausa, y si no, el primero en pausa por nombre. Parados y desconocidos, nunca.
pub(crate) fn select_player<'a>(
    players: &'a [PlayerInfo],
    last: Option<&str>,
) -> Option<&'a PlayerInfo> {
    let last_in = |status| {
        players
            .iter()
            .find(|p| p.status == status && Some(p.bus_name.as_str()) == last)
    };
    let first_in = |status| {
        players
            .iter()
            .filter(|p| p.status == status)
            .min_by(|a, b| a.bus_name.cmp(&b.bus_name))
    };
    last_in(PlaybackStatus::Playing)
        .or_else(|| first_in(PlaybackStatus::Playing))
        .or_else(|| last_in(PlaybackStatus::Paused))
        // shortcut: con varios en pausa y sin último, gana el primero por nombre y no el que sonó más tarde; mejorarlo si en la G3 elige mal (PropertiesChanged o la hora de la pista)
        .or_else(|| first_in(PlaybackStatus::Paused))
}

/// `xesam:title` (`s`) y `xesam:artist` (`as`; algunos mandan `s`), sin sanear. Lo que falta, está
/// vacío o es de otro tipo se omite.
pub(crate) fn track(metadata: &HashMap<String, OwnedVariant>) -> (Option<String>, Vec<String>) {
    let title = metadata
        .get("xesam:title")
        .and_then(|v| text(v))
        .filter(|t| !t.is_empty())
        .map(str::to_owned);
    let artists = match metadata.get("xesam:artist").map(|v| &**v) {
        Some(Variant::Array(list)) => list
            .inner()
            .iter()
            .filter_map(text)
            .filter(|a| !a.is_empty())
            .map(str::to_owned)
            .collect(),
        Some(Variant::Str(s)) if !s.is_empty() => vec![(**s).to_owned()],
        _ => Vec::new(),
    };
    (title, artists)
}

fn text<'v>(v: &'v Variant<'_>) -> Option<&'v str> {
    match v {
        Variant::Str(s) => Some(&**s),
        // Un `av` no es lo que pide MPRIS, pero se acepta su texto: zbus envuelve cada elemento.
        Variant::Variant(inner) => match &**inner {
            Variant::Str(s) => Some(&**s),
            _ => None,
        },
        _ => None,
    }
}

/// El nombre corto y saneado del reproductor: sin el prefijo MPRIS ni el `.instanceNNN`.
pub(crate) fn label(bus_name: &str) -> String {
    // Sin el prefijo no es un fallo: `players` ya solo deja pasar nombres MPRIS, y si no, se
    // enseña el nombre entero (saneado).
    let short = bus_name.strip_prefix(PREFIX).unwrap_or(bus_name);
    let short = short
        .split_once(".instance")
        .map_or(short, |(head, _)| head);
    clean_field(short)
}

/// Texto ajeno listo para el modelo: lo de `is_unsafe_char` pasa a U+FFFD y se corta a 200
/// caracteres (no bytes), con «…».
pub(crate) fn clean_field(s: &str) -> String {
    truncate_chars(
        s.chars()
            .map(|c| if is_unsafe_char(c) { '\u{FFFD}' } else { c }),
        MAX_FIELD,
    )
}

/// «Suena en chromium: "título" — artista1, artista2». `label` llega ya saneado por [`label`];
/// título y artistas se sanean aquí, y los artistas juntos cuentan como un solo campo, para que una
/// lista enorme no llegue entera al modelo.
pub(crate) fn status_text(
    label: &str,
    status: PlaybackStatus,
    title: Option<&str>,
    artists: &[String],
) -> String {
    let state = match status {
        PlaybackStatus::Playing => "Suena en",
        PlaybackStatus::Paused => "En pausa en",
        PlaybackStatus::Stopped => "Parado en",
        PlaybackStatus::Other => "Estado desconocido en",
    };
    let mut out = match title {
        Some(t) => format!("{state} {label}: \"{}\"", clean_field(t)),
        None => format!("{state} {label}: (sin título)"),
    };
    if !artists.is_empty() {
        out.push_str(" — ");
        out.push_str(&clean_field(&artists.join(", ")));
    }
    out
}

#[cfg(test)]
#[allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje
mod tests {
    use super::*;
    use zbus::Variant as Value;

    const P: &str = "org.mpris.MediaPlayer2.";

    #[test]
    fn la_respuesta_de_una_orden_no_dice_que_suena() {
        assert_eq!(
            order_text("Reproducir", "edge"),
            "orden Reproducir enviada a edge; no sé qué suena: compruébalo con media_status antes de decirlo"
        );
        assert_eq!(
            order_text("Pausa", "spotify"),
            "orden Pausa enviada a spotify; no sé qué suena: compruébalo con media_status antes de decirlo"
        );
        assert!(!order_text("Siguiente", "vlc").contains("reproduciendo"));
    }

    /// Un Play↔Pause o un Next↔Previous cambiados mandarían la orden contraria a la que se dice.
    #[test]
    fn cada_orden_de_musica_tiene_su_metodo_mpris_y_su_etiqueta() {
        assert_eq!(
            order_label(&DesktopAction::MediaPlay),
            Some(("Play", "Reproducir"))
        );
        assert_eq!(
            order_label(&DesktopAction::MediaPause),
            Some(("Pause", "Pausa"))
        );
        assert_eq!(
            order_label(&DesktopAction::MediaNext),
            Some(("Next", "Siguiente"))
        );
        assert_eq!(
            order_label(&DesktopAction::MediaPrev),
            Some(("Previous", "Anterior"))
        );
        assert_eq!(order_label(&DesktopAction::MediaStatus), None);
    }

    fn ov(v: Value<'_>) -> OwnedVariant {
        OwnedVariant::try_from(v).expect("valor sin descriptores de fichero")
    }

    fn meta(entries: Vec<(&str, OwnedVariant)>) -> HashMap<String, OwnedVariant> {
        entries
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v))
            .collect()
    }

    fn info(short: &str, status: PlaybackStatus) -> PlayerInfo {
        PlayerInfo {
            bus_name: format!("{P}{short}"),
            status,
        }
    }

    fn strings(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_owned()).collect()
    }

    // ---- PlaybackStatus::parse ----

    #[test]
    fn parse_exact_statuses() {
        assert_eq!(PlaybackStatus::parse("Playing"), PlaybackStatus::Playing);
        assert_eq!(PlaybackStatus::parse("Paused"), PlaybackStatus::Paused);
        assert_eq!(PlaybackStatus::parse("Stopped"), PlaybackStatus::Stopped);
    }

    #[test]
    fn parse_unknown_statuses_are_other() {
        for s in ["playing", "", "Buffering"] {
            assert_eq!(PlaybackStatus::parse(s), PlaybackStatus::Other, "{s:?}");
        }
    }

    // ---- players ----

    #[test]
    fn players_keeps_only_real_mpris_players() {
        let names = strings(&[
            "org.freedesktop.DBus",
            "org.mpris.MediaPlayer2.chromium.instance123",
            "org.mpris.MediaPlayer2.vlc",
            "org.mpris.MediaPlayer2.playerctld",
            "org.mpris.MediaPlayer2",
            "org.mpris.MediaPlayer2X.y",
            ":1.42",
        ]);
        assert_eq!(
            players(&names),
            strings(&[
                "org.mpris.MediaPlayer2.chromium.instance123",
                "org.mpris.MediaPlayer2.vlc"
            ])
        );
    }

    // ---- select_player ----

    fn selected(list: &[PlayerInfo], last: Option<&str>) -> Option<String> {
        select_player(list, last).map(|p| p.bus_name.clone())
    }

    fn full(short: &str) -> String {
        format!("{P}{short}")
    }

    #[test]
    fn select_none_when_empty_or_nothing_active() {
        assert_eq!(selected(&[], None), None);
        let list = [
            info("a", PlaybackStatus::Stopped),
            info("b", PlaybackStatus::Other),
        ];
        assert_eq!(selected(&list, Some(&full("a"))), None);
    }

    #[test]
    fn select_playing_beats_paused_even_if_last_is_paused() {
        let list = [
            info("a", PlaybackStatus::Paused),
            info("b", PlaybackStatus::Playing),
            info("c", PlaybackStatus::Paused),
        ];
        assert_eq!(selected(&list, Some(&full("a"))), Some(full("b")));
    }

    #[test]
    fn select_two_playing_prefers_last() {
        let list = [
            info("c", PlaybackStatus::Playing),
            info("b", PlaybackStatus::Playing),
        ];
        assert_eq!(selected(&list, Some(&full("c"))), Some(full("c")));
    }

    #[test]
    fn select_two_playing_without_last_picks_first_by_name() {
        let list = [
            info("c", PlaybackStatus::Playing),
            info("b", PlaybackStatus::Playing),
        ];
        assert_eq!(selected(&list, None), Some(full("b")));
        assert_eq!(selected(&list, Some(&full("zzz"))), Some(full("b")));
    }

    #[test]
    fn select_paused_uses_last_when_it_is_paused() {
        let list = [
            info("a", PlaybackStatus::Paused),
            info("b", PlaybackStatus::Paused),
        ];
        assert_eq!(selected(&list, Some(&full("b"))), Some(full("b")));
    }

    #[test]
    fn select_paused_ignores_last_if_stopped_or_absent() {
        let list = [
            info("c", PlaybackStatus::Paused),
            info("a", PlaybackStatus::Stopped),
            info("b", PlaybackStatus::Paused),
        ];
        assert_eq!(selected(&list, Some(&full("a"))), Some(full("b")));
        assert_eq!(selected(&list, Some(&full("ausente"))), Some(full("b")));
    }

    #[test]
    fn select_several_paused_without_last_picks_first_by_name() {
        let list = [
            info("c", PlaybackStatus::Paused),
            info("a", PlaybackStatus::Paused),
            info("b", PlaybackStatus::Paused),
        ];
        assert_eq!(selected(&list, None), Some(full("a")));
    }

    // ---- track ----

    #[test]
    fn track_title_and_artist_array() {
        let m = meta(vec![
            ("xesam:title", ov(Value::from("Canción"))),
            ("xesam:artist", ov(Value::from(vec!["A", "B"]))),
        ]);
        assert_eq!(
            track(&m),
            (Some("Canción".to_owned()), strings(&["A", "B"]))
        );
    }

    #[test]
    fn track_artist_as_plain_string() {
        let m = meta(vec![
            ("xesam:title", ov(Value::from("T"))),
            ("xesam:artist", ov(Value::from("Solo"))),
        ]);
        assert_eq!(track(&m), (Some("T".to_owned()), strings(&["Solo"])));
    }

    #[test]
    fn track_without_or_empty_artist_is_empty() {
        let none = meta(vec![("xesam:title", ov(Value::from("T")))]);
        assert_eq!(track(&none).1, Vec::<String>::new());
        let empty = meta(vec![
            ("xesam:title", ov(Value::from("T"))),
            ("xesam:artist", ov(Value::from(Vec::<&str>::new()))),
        ]);
        assert_eq!(track(&empty).1, Vec::<String>::new());
    }

    #[test]
    fn track_without_title_is_none() {
        let m = meta(vec![("xesam:artist", ov(Value::from(vec!["A"])))]);
        assert_eq!(track(&m), (None, strings(&["A"])));
    }

    #[test]
    fn track_title_of_wrong_type_is_none_without_panic() {
        let m = meta(vec![("xesam:title", ov(Value::from(7u32)))]);
        assert_eq!(track(&m).0, None);
    }

    #[test]
    fn track_ignores_extra_keys() {
        let m = meta(vec![
            ("mpris:trackid", ov(Value::from("/org/mpris/track/1"))),
            ("xesam:album", ov(Value::from("Disco"))),
            ("xesam:title", ov(Value::from("T"))),
        ]);
        assert_eq!(track(&m), (Some("T".to_owned()), Vec::<String>::new()));
    }

    #[test]
    fn track_empty_title_is_none() {
        let m = meta(vec![("xesam:title", ov(Value::from("")))]);
        assert_eq!(track(&m).0, None);
    }

    #[test]
    fn track_empty_plain_string_artist_is_empty() {
        let m = meta(vec![("xesam:artist", ov(Value::from("")))]);
        assert_eq!(track(&m).1, Vec::<String>::new());
    }

    #[test]
    fn track_artist_list_keeps_only_valid_text() {
        // `as` con un elemento vacío.
        let m = meta(vec![("xesam:artist", ov(Value::from(vec!["", "A"])))]);
        assert_eq!(track(&m).1, strings(&["A"]));
        // `av` con un vacío y uno que no es texto.
        let mixed = vec![Value::from(""), Value::from(7u32), Value::from("B")];
        let m = meta(vec![("xesam:artist", ov(Value::from(mixed)))]);
        assert_eq!(track(&m).1, strings(&["B"]));
    }

    #[test]
    fn track_artist_of_wrong_type_is_empty() {
        let m = meta(vec![("xesam:artist", ov(Value::from(7u32)))]);
        assert_eq!(track(&m).1, Vec::<String>::new());
        let numbers = meta(vec![("xesam:artist", ov(Value::from(vec![1u32, 2])))]);
        assert_eq!(track(&numbers).1, Vec::<String>::new());
    }

    // ---- label ----

    #[test]
    fn label_strips_prefix_and_instance_suffix() {
        assert_eq!(
            label("org.mpris.MediaPlayer2.chromium.instance123"),
            "chromium"
        );
        assert_eq!(label("org.mpris.MediaPlayer2.vlc"), "vlc");
        assert_eq!(
            label("org.mpris.MediaPlayer2.firefox.instance_1_234"),
            "firefox"
        );
    }

    #[test]
    fn label_is_cleaned_of_control_chars() {
        assert_eq!(label("org.mpris.MediaPlayer2.vl\u{1b}c"), "vl\u{FFFD}c");
    }

    // ---- clean_field ----

    #[test]
    fn clean_field_replaces_unsafe_chars() {
        assert_eq!(clean_field("\u{202E}x\u{1b}y"), "\u{FFFD}x\u{FFFD}y");
    }

    #[test]
    fn clean_field_truncates_by_chars_not_bytes() {
        let ok = "ñ".repeat(200);
        assert_eq!(clean_field(&ok), ok);
        let long = "ñ".repeat(201);
        assert_eq!(clean_field(&long), format!("{}…", "ñ".repeat(200)));
    }

    // ---- status_text ----

    #[test]
    fn status_text_playing_with_artists() {
        assert_eq!(
            status_text(
                "chromium",
                PlaybackStatus::Playing,
                Some("Canción"),
                &strings(&["A", "B"])
            ),
            "Suena en chromium: \"Canción\" — A, B"
        );
    }

    #[test]
    fn status_text_paused_without_artists() {
        assert_eq!(
            status_text("vlc", PlaybackStatus::Paused, Some("X"), &[]),
            "En pausa en vlc: \"X\""
        );
    }

    #[test]
    fn status_text_without_title() {
        assert_eq!(
            status_text("chromium", PlaybackStatus::Playing, None, &[]),
            "Suena en chromium: (sin título)"
        );
    }

    #[test]
    fn status_text_cleans_title_and_artists() {
        let t = status_text(
            "vlc",
            PlaybackStatus::Playing,
            Some("a\u{202E}b"),
            &strings(&["c\u{1b}d"]),
        );
        assert!(t.contains("a\u{FFFD}b"), "{t}");
        assert!(t.contains("c\u{FFFD}d"), "{t}");
        assert!(!t.contains('\u{202E}') && !t.contains('\u{1b}'), "{t}");
    }

    #[test]
    fn status_text_caps_a_huge_artist_list() {
        let many = vec!["x".repeat(50); 1000];
        let t = status_text("vlc", PlaybackStatus::Playing, Some("T"), &many);
        let artists = t.split(" — ").nth(1).expect("lleva artistas");
        assert_eq!(artists.chars().count(), MAX_FIELD + 1, "{t}");
        assert!(artists.ends_with('…'), "{t}");
    }

    // ---- failure ----

    fn fdo_error(e: fdo::Error) -> zbus::Error {
        zbus::Error::FDO(Box::new(e))
    }

    fn io_error() -> zbus::Error {
        zbus::Error::InputOutput(std::sync::Arc::new(std::io::Error::other("caído")))
    }

    #[test]
    fn failure_of_an_order() {
        let order = |e: Option<zbus::Error>| failure(e.as_ref(), Call::Order);
        // El reproductor ya no está: la orden no llegó.
        for e in [
            fdo::Error::ServiceUnknown("x".into()),
            fdo::Error::NameHasNoOwner("x".into()),
        ] {
            assert_eq!(order(Some(fdo_error(e))), GONE);
        }
        // Sin respuesta: pudo llegar.
        assert_eq!(order(None), NOT_CONFIRMED);
        for e in [
            fdo::Error::NoReply("x".into()),
            fdo::Error::Timeout("x".into()),
        ] {
            assert_eq!(order(Some(fdo_error(e))), NOT_CONFIRMED);
        }
        assert_eq!(
            order(Some(fdo_error(fdo::Error::AccessDenied("x".into())))),
            REFUSED
        );
        assert_eq!(order(Some(zbus::Error::IncorrectType)), REFUSED);
        // Sin conexión a mitad de la orden: también pudo llegar.
        assert_eq!(order(Some(io_error())), NOT_CONFIRMED);
    }

    #[test]
    fn failure_of_a_read_never_talks_of_an_order() {
        let read = |e: Option<zbus::Error>| failure(e.as_ref(), Call::Read);
        assert_eq!(
            read(Some(fdo_error(fdo::Error::ServiceUnknown("x".into())))),
            GONE
        );
        assert_eq!(read(None), SILENT);
        assert_eq!(
            read(Some(fdo_error(fdo::Error::NoReply("x".into())))),
            SILENT
        );
        assert_eq!(
            read(Some(fdo_error(fdo::Error::AccessDenied("x".into())))),
            UNREADABLE
        );
        assert_eq!(read(Some(zbus::Error::IncorrectType)), UNREADABLE);
        assert_eq!(read(Some(io_error())), NO_BUS);
    }

    #[test]
    fn failure_of_list_names_is_about_the_bus() {
        let list = |e: Option<zbus::Error>| failure(e.as_ref(), Call::List);
        assert_eq!(list(None), NO_LIST);
        assert_eq!(
            list(Some(fdo_error(fdo::Error::Failed("x".into())))),
            NO_LIST
        );
        assert_eq!(list(Some(io_error())), NO_BUS);
    }

    // ---- no_player ----

    #[test]
    fn no_player_depends_on_skipped_and_on_the_kind_of_call() {
        let status = no_player(true, 0);
        assert_eq!(
            (status.outcome, status.content.as_str()),
            (Outcome::Ok, NO_PLAYER)
        );
        let order = no_player(false, 0);
        assert_eq!(
            (order.outcome, order.content.as_str()),
            (Outcome::Error, NO_PLAYER)
        );
        for is_status in [true, false] {
            let out = no_player(is_status, 1);
            assert_eq!(
                (out.outcome, out.content.as_str()),
                (Outcome::Error, NO_ANSWER),
                "is_status={is_status}"
            );
        }
    }

    // ---- with_skipped ----

    #[test]
    fn with_skipped_adds_how_many_did_not_answer() {
        assert_eq!(
            with_skipped("en pausa (vlc)".to_owned(), 0),
            "en pausa (vlc)"
        );
        assert_eq!(
            with_skipped("en pausa (vlc)".to_owned(), 1),
            "en pausa (vlc) (además, 1 reproductor no contestó)"
        );
        assert_eq!(
            with_skipped("en pausa (vlc)".to_owned(), 3),
            "en pausa (vlc) (además, 3 reproductores no contestaron)"
        );
    }

    // ---- first_by_name ----

    #[test]
    fn first_by_name_keeps_the_first_max_players_sorted() {
        let few = strings(&["b", "a"]);
        assert_eq!(first_by_name(few), (strings(&["a", "b"]), 0));
        let many: Vec<String> = (0..MAX_PLAYERS + 2)
            .rev()
            .map(|i| format!("p{i:02}"))
            .collect();
        let (kept, over) = first_by_name(many);
        let expected: Vec<String> = (0..MAX_PLAYERS).map(|i| format!("p{i:02}")).collect();
        assert_eq!((kept, over), (expected, 2));
    }

    // ---- run sin bus ----

    /// Las de música y `list_apps` son `Allow`: se autorizan sin decisión.
    fn authorized(action: DesktopAction) -> Authorized {
        let env = crate::policy::risk::PolicyEnv::for_tests("/home/prueba", 4242);
        crate::policy::authorize(Action::Desktop(action), &env, None).expect("Allow")
    }

    #[tokio::test]
    async fn every_media_action_without_bus_fails_closed() {
        for action in [
            DesktopAction::MediaPlay,
            DesktopAction::MediaPause,
            DesktopAction::MediaNext,
            DesktopAction::MediaPrev,
            DesktopAction::MediaStatus,
        ] {
            let a = authorized(action.clone());
            let out = run(None, &a, &CancellationToken::new()).await;
            assert_eq!(out.outcome, Outcome::Error, "{action:?}");
            assert_eq!(out.content, NO_BUS, "{action:?}");
        }
    }

    #[tokio::test]
    async fn a_non_media_action_is_not_executed() {
        let a = authorized(DesktopAction::ListApps);
        let out = run(None, &a, &CancellationToken::new()).await;
        assert_eq!(out.outcome, Outcome::NotExecuted, "{}", out.content);
    }

    // ---- MA-06: pausar y reanudar con un doble de `Players` (sin D-Bus real, CC-03) ----

    const SPOTIFY: &str = "org.mpris.MediaPlayer2.spotify";
    const VLC: &str = "org.mpris.MediaPlayer2.vlc";
    const MPD: &str = "org.mpris.MediaPlayer2.mpd";
    const EDGE: &str = "org.mpris.MediaPlayer2.edge";

    fn snap(bus_name: &str, status: PlaybackStatus, title: &str) -> Snapshot {
        Snapshot {
            bus_name: bus_name.to_owned(),
            status,
            title: Some(title.to_owned()),
        }
    }

    /// Reproductores en memoria: `Pause` los deja en `Paused` y `Play` en `Playing`.
    #[derive(Default)]
    struct Fake {
        players: Mutex<Vec<Snapshot>>,
        sent: Mutex<Vec<(String, Order)>>,
        /// `list` devuelve vacío, como la `Session` sin `ListNames`.
        list_fails: bool,
        /// `send` no llega (y no cambia el estado).
        send_fails: bool,
        /// Se llama dentro de cada `send`, antes de contestar.
        on_send: Option<Box<dyn Fn() + Send + Sync>>,
    }

    impl Fake {
        fn with(players: Vec<Snapshot>) -> Fake {
            Fake {
                players: Mutex::new(players),
                ..Fake::default()
            }
        }
        /// Lo que hace el usuario a mano, fuera de Dayana.
        fn set(&self, bus_name: &str, status: PlaybackStatus) {
            for p in self.players.lock().expect("mutex").iter_mut() {
                if p.bus_name == bus_name {
                    p.status = status;
                }
            }
        }
        fn sent(&self) -> Vec<(String, Order)> {
            self.sent.lock().expect("mutex").clone()
        }
    }

    impl Players for Fake {
        async fn list(&self) -> Vec<Snapshot> {
            if self.list_fails {
                return Vec::new();
            }
            self.players.lock().expect("mutex").clone()
        }
        /// `None` si ya no está, como un reproductor que se cerró.
        async fn status(&self, bus_name: &str) -> Option<PlaybackStatus> {
            let players = self.players.lock().expect("mutex");
            players
                .iter()
                .find(|p| p.bus_name == bus_name)
                .map(|p| p.status)
        }
        async fn send(&self, bus_name: &str, order: Order) -> bool {
            if let Some(hook) = &self.on_send {
                hook();
            }
            self.sent
                .lock()
                .expect("mutex")
                .push((bus_name.to_owned(), order));
            if self.send_fails {
                return false;
            }
            let status = match order {
                Order::Pause => PlaybackStatus::Paused,
                Order::Play => PlaybackStatus::Playing,
            };
            self.set(bus_name, status);
            true
        }
    }

    fn order(bus_name: &str, order: Order) -> (String, Order) {
        (bus_name.to_owned(), order)
    }

    #[tokio::test]
    async fn pause_playing_only_pauses_what_is_playing() {
        let fake = Fake::with(vec![
            snap(SPOTIFY, PlaybackStatus::Playing, "a"),
            snap(VLC, PlaybackStatus::Paused, "b"),
            snap(MPD, PlaybackStatus::Stopped, "c"),
        ]);
        PausedSet::default().pause_playing(&fake, false).await;
        assert_eq!(fake.sent(), vec![order(SPOTIFY, Order::Pause)]);
    }

    #[tokio::test]
    async fn resume_only_plays_what_dayana_paused_and_is_still_paused() {
        let fake = Fake::with(vec![
            snap(SPOTIFY, PlaybackStatus::Playing, "a"),
            snap(VLC, PlaybackStatus::Playing, "b"),
            snap(MPD, PlaybackStatus::Playing, "c"),
        ]);
        let paused = PausedSet::default();
        paused.pause_playing(&fake, false).await;
        // El usuario retoma uno a mano y para otro: Dayana no los toca.
        fake.set(VLC, PlaybackStatus::Playing);
        fake.set(MPD, PlaybackStatus::Stopped);
        let before = fake.sent().len();
        paused.resume_paused(&fake).await;
        assert_eq!(fake.sent()[before..], [order(SPOTIFY, Order::Play)]);
    }

    #[tokio::test]
    async fn what_the_user_paused_before_is_never_resumed() {
        let fake = Fake::with(vec![
            snap(SPOTIFY, PlaybackStatus::Playing, "a"),
            snap(VLC, PlaybackStatus::Paused, "b"),
        ]);
        let paused = PausedSet::default();
        paused.pause_playing(&fake, false).await;
        paused.resume_paused(&fake).await;
        assert_eq!(
            fake.sent(),
            vec![order(SPOTIFY, Order::Pause), order(SPOTIFY, Order::Play)]
        );
    }

    #[tokio::test]
    async fn after_forget_paused_nothing_is_resumed() {
        let fake = Fake::with(vec![snap(SPOTIFY, PlaybackStatus::Playing, "a")]);
        let paused = PausedSet::default();
        paused.pause_playing(&fake, false).await;
        paused.forget_paused();
        paused.resume_paused(&fake).await;
        assert_eq!(fake.sent(), vec![order(SPOTIFY, Order::Pause)]);
    }

    #[tokio::test]
    async fn resume_without_a_previous_pause_does_nothing() {
        let fake = Fake::with(vec![snap(VLC, PlaybackStatus::Paused, "b")]);
        PausedSet::default().resume_paused(&fake).await;
        assert!(fake.sent().is_empty());
    }

    #[tokio::test]
    async fn a_second_resume_does_nothing() {
        let fake = Fake::with(vec![snap(SPOTIFY, PlaybackStatus::Playing, "a")]);
        let paused = PausedSet::default();
        paused.pause_playing(&fake, false).await;
        paused.resume_paused(&fake).await;
        // Otro `Pause` a mano y un `resume` de más: la lista ya se olvidó.
        fake.set(SPOTIFY, PlaybackStatus::Paused);
        paused.resume_paused(&fake).await;
        assert_eq!(
            fake.sent(),
            vec![order(SPOTIFY, Order::Pause), order(SPOTIFY, Order::Play)]
        );
    }

    #[tokio::test]
    async fn edge_is_not_paused_while_meet_is_on() {
        let fake = Fake::with(vec![snap(EDGE, PlaybackStatus::Playing, "Música")]);
        PausedSet::default().pause_playing(&fake, true).await;
        assert!(fake.sent().is_empty());
    }

    #[tokio::test]
    async fn edge_with_meet_in_the_title_is_not_paused() {
        let fake = Fake::with(vec![snap(
            EDGE,
            PlaybackStatus::Playing,
            "Reunión - Meet - abc-defg",
        )]);
        PausedSet::default().pause_playing(&fake, false).await;
        assert!(fake.sent().is_empty());
    }

    #[tokio::test]
    async fn edge_playing_music_without_meet_is_paused() {
        let fake = Fake::with(vec![snap(EDGE, PlaybackStatus::Playing, "Una canción")]);
        PausedSet::default().pause_playing(&fake, false).await;
        assert_eq!(fake.sent(), vec![order(EDGE, Order::Pause)]);
    }

    #[tokio::test]
    async fn only_edge_gets_the_meet_exception() {
        let fake = Fake::with(vec![snap(
            SPOTIFY,
            PlaybackStatus::Playing,
            "Meet me halfway",
        )]);
        PausedSet::default().pause_playing(&fake, true).await;
        assert_eq!(fake.sent(), vec![order(SPOTIFY, Order::Pause)]);
    }

    /// El registro de lo que pasa dentro de `f`, con un despachador fijo para que el interés de un
    /// `tracing::…!` no quede en caché como «nunca» por otra prueba (lección de F5,
    /// `pin_dispatchers` en `tests/alerts.rs`).
    async fn capture<F: Future<Output = ()>>(f: F) -> String {
        static OTHER: std::sync::OnceLock<tracing::Dispatch> = std::sync::OnceLock::new();
        OTHER.get_or_init(|| tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default()));
        let buf = std::sync::Arc::new(Mutex::new(Vec::<u8>::new()));
        let writer = {
            let buf = buf.clone();
            move || LogWriter(buf.clone())
        };
        let subscriber = tracing_subscriber::fmt()
            .with_writer(writer)
            .with_ansi(false)
            .with_max_level(tracing::Level::TRACE)
            .finish();
        let guard = tracing::subscriber::set_default(subscriber);
        f.await;
        drop(guard);
        String::from_utf8_lossy(&buf.lock().expect("mutex")).into_owned()
    }

    /// El título lo escribe una app ajena: no sale por el registro (ni al pausar ni al reanudar).
    #[tokio::test]
    async fn the_log_never_has_titles() {
        let fake = Fake::with(vec![snap(
            SPOTIFY,
            PlaybackStatus::Playing,
            "TITULO-SECRETO-123",
        )]);
        let paused = PausedSet::default();
        let text = capture(async {
            paused.pause_playing(&fake, false).await;
            paused.resume_paused(&fake).await;
        })
        .await;
        assert_eq!(fake.sent().len(), 2, "se pausó y se reanudó");
        assert!(!text.contains("TITULO-SECRETO-123"), "{text}");
    }

    struct LogWriter(std::sync::Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for LogWriter {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().expect("mutex").extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// Punto 3 (G2): reanudar ya no depende de listar el bus entero; basta leer cada estado.
    #[tokio::test]
    async fn resume_does_not_need_the_list() {
        let mut fake = Fake::with(vec![snap(SPOTIFY, PlaybackStatus::Playing, "a")]);
        let paused = PausedSet::default();
        paused.pause_playing(&fake, false).await;
        fake.list_fails = true;
        paused.resume_paused(&fake).await;
        assert_eq!(
            fake.sent(),
            vec![order(SPOTIFY, Order::Pause), order(SPOTIFY, Order::Play)]
        );
    }

    /// Punto 3 (G2): si no se puede leer el estado (el reproductor se cerró), un `warn` con el
    /// número, sin nombres, y la lista se olvida igualmente.
    #[tokio::test]
    async fn an_unreadable_status_warns_and_is_forgotten() {
        let fake = Fake::with(vec![
            snap(SPOTIFY, PlaybackStatus::Playing, "a"),
            snap(VLC, PlaybackStatus::Playing, "b"),
        ]);
        let paused = PausedSet::default();
        paused.pause_playing(&fake, false).await;
        fake.players
            .lock()
            .expect("mutex")
            .retain(|p| p.bus_name != SPOTIFY);
        let text = capture(paused.resume_paused(&fake)).await;
        assert!(text.contains("WARN"), "{text}");
        assert!(text.contains("fallidos=1"), "{text}");
        assert!(!text.contains(SPOTIFY), "sin nombres: {text}");
        assert!(paused.lock().is_empty(), "la lista se olvida");
        assert_eq!(fake.sent().last(), Some(&order(VLC, Order::Play)));
    }

    /// Punto 3 (G2): un `Play` que no llega también da el `warn` y se olvida.
    #[tokio::test]
    async fn a_failed_play_warns_and_is_forgotten() {
        let mut fake = Fake::with(vec![snap(SPOTIFY, PlaybackStatus::Playing, "a")]);
        let paused = PausedSet::default();
        paused.pause_playing(&fake, false).await;
        fake.send_fails = true;
        let text = capture(paused.resume_paused(&fake)).await;
        assert!(text.contains("fallidos=1"), "{text}");
        assert!(paused.lock().is_empty());
    }

    /// Punto 4 (G2): una orden del usuario que llega mientras se manda el `Pause` gana: esa pausa
    /// no se apunta y luego no se reanuda.
    #[tokio::test]
    async fn forget_during_a_pause_in_flight_wins() {
        let paused = std::sync::Arc::new(PausedSet::default());
        let mut fake = Fake::with(vec![snap(SPOTIFY, PlaybackStatus::Playing, "a")]);
        let during = std::sync::Arc::clone(&paused);
        fake.on_send = Some(Box::new(move || during.forget_paused()));
        paused.pause_playing(&fake, false).await;
        assert!(paused.lock().is_empty(), "la pausa en vuelo no se apunta");
        fake.on_send = None;
        paused.resume_paused(&fake).await;
        assert_eq!(fake.sent(), vec![order(SPOTIFY, Order::Pause)]);
    }

    /// Punto 5 (G2): sin título no se sabe si es Meet: Edge sigue sonando (falla cerrado).
    #[tokio::test]
    async fn edge_without_a_title_is_not_paused() {
        let fake = Fake::with(vec![Snapshot {
            bus_name: EDGE.to_owned(),
            status: PlaybackStatus::Playing,
            title: None,
        }]);
        PausedSet::default().pause_playing(&fake, false).await;
        assert!(fake.sent().is_empty());
    }

    /// Punto 6 (G2): un `Pause` que no llega no entra en la lista: luego no hay `Play`.
    #[tokio::test]
    async fn a_failed_pause_is_not_remembered() {
        let mut fake = Fake::with(vec![snap(SPOTIFY, PlaybackStatus::Playing, "a")]);
        fake.send_fails = true;
        let paused = PausedSet::default();
        paused.pause_playing(&fake, false).await;
        assert!(paused.lock().is_empty());
        // El usuario lo pausa a mano: no es de Dayana.
        fake.set(SPOTIFY, PlaybackStatus::Paused);
        fake.send_fails = false;
        paused.resume_paused(&fake).await;
        assert_eq!(fake.sent(), vec![order(SPOTIFY, Order::Pause)]);
    }

    // ---- MA-06, ALTO 1 de PT: una orden de música por `Executor::run` olvida la pausa ----

    struct NoRunner;

    impl crate::exec::CommandRunner for NoRunner {
        async fn run(
            &self,
            _spec: crate::exec::CmdSpec,
            _cancel: &CancellationToken,
        ) -> crate::exec::CmdOutput {
            panic!("no debía lanzarse nada");
        }
    }

    /// Un `Executor` con `Session` sobre un bus en el proceso (`test_pipe`, sin bus real) y la
    /// lista de lo pausado ya con un reproductor.
    async fn executor_with_paused() -> (crate::exec::Executor<NoRunner>, zbus::Connection) {
        use crate::test_pipe::{GUID, Pipe};
        let (a, b) = tokio::net::UnixStream::pair().expect("par de sockets");
        let peer = zbus::connection::Builder::authenticated_socket(Pipe(a), GUID).build();
        let ours = zbus::connection::Builder::authenticated_socket(Pipe(b), GUID).build();
        let (peer, ours) = tokio::try_join!(peer, ours).expect("conexiones");
        let ex = crate::exec::Executor::new(NoRunner).with_session_bus(ours);
        (ex, peer)
    }

    fn seed(ex: &crate::exec::Executor<NoRunner>) {
        let session = ex.media_session().expect("con bus");
        let mut list = session.paused();
        list.clear();
        list.push(SPOTIFY.to_owned());
    }

    #[tokio::test]
    async fn a_music_order_from_the_user_forgets_the_pause() {
        let (ex, _peer) = executor_with_paused().await;
        // Cancelado de antemano: cada brazo vuelve sin tocar el bus ni la red. Solo demuestra que
        // la pausa se olvida, no cuándo: con el token ya cancelado todos los brazos vuelven enseguida.
        let cancel = CancellationToken::new();
        cancel.cancel();
        for action in [
            DesktopAction::MediaPlay,
            DesktopAction::MediaPause,
            DesktopAction::MediaNext,
            DesktopAction::MediaPrev,
            DesktopAction::Youtube {
                query: "la odisea".into(),
            },
        ] {
            seed(&ex);
            let out = ex.run(authorized(action.clone()), &cancel).await;
            assert_eq!(
                out.outcome,
                Outcome::Cancelled,
                "{action:?}: {}",
                out.content
            );
            let session = ex.media_session().expect("con bus");
            assert!(session.paused().is_empty(), "{action:?} no olvidó la pausa");
        }
    }

    #[tokio::test]
    async fn media_status_does_not_forget_the_pause() {
        let (ex, _peer) = executor_with_paused().await;
        let cancel = CancellationToken::new();
        cancel.cancel();
        seed(&ex);
        let out = ex
            .run(authorized(DesktopAction::MediaStatus), &cancel)
            .await;
        assert_eq!(out.outcome, Outcome::Cancelled, "{}", out.content);
        let session = ex.media_session().expect("con bus");
        assert_eq!(*session.paused(), [SPOTIFY.to_owned()]);
    }
}
