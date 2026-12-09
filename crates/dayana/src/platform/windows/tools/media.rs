//! Música en Windows (`media_{play, pause, next, prev, status}`, SMTC; RF-07.5). Cada llamada mira las
//! sesiones de ese momento y elige una (CC-01: nada queda residente entre llamadas). Todo lo que manda
//! la app (id, título, artista) se sanea con `clean_field` antes de llegar al modelo.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use super::{Os, call, failed, raw};
use crate::exec::{ToolOutput, unavailable};
use crate::policy::Authorized;
use crate::tools::validate::{clean_field, player_tool_text};
use crate::tools::{Action, DesktopAction, done};
use crate::voice::MediaPauser;
use crate::voice::paused::{Order, PausedSet, PlaybackStatus, Players, Snapshot};
use dayana_common::db::Outcome;
use dayana_win32::media::{MediaOrder, MediaSession, MediaStatus};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

const NO_PLAYER: &str = "no hay ningún reproductor con música sonando ni en pausa";
const GONE: &str = "el reproductor ya no está abierto";
const REFUSED: &str = "el reproductor rechazó la orden";
const NOT_CONFIRMED: &str = "el reproductor no confirmó la orden; pudo llegar: no la repitas sin comprobarlo con media_status";
const MAYBE_SENT: &str = "cancelado; la orden pudo llegar ya al reproductor";

/// Tope de cada llamada a SMTC desde la voz: `dayana-win32` ya se corta a los 2 s en las esperas, pero
/// una llamada COM síncrona colgada no tiene plazo propio y la voz no puede quedarse esperándola.
const VOICE_WAIT: Duration = Duration::from_secs(3);

/// La pausa de la música al oír «Dayana» (MA-06) sobre SMTC. La lógica es [`PausedSet`].
#[derive(Debug)]
pub struct Pauser {
    os: Arc<dyn Os>,
    paused: PausedSet,
    /// Llamadas a SMTC que vencieron el plazo y siguen en vuelo: un `Pause` tardío no debe llegar
    /// después de reanudar (#118), así que la reanudación las espera.
    late: Mutex<Vec<JoinHandle<()>>>,
}

impl Pauser {
    pub(crate) fn new(os: Arc<dyn Os>) -> Pauser {
        Pauser {
            os,
            paused: PausedSet::default(),
            late: Mutex::default(),
        }
    }

    /// Una orden de música del usuario manda sobre la reanudación.
    pub(crate) fn forget_paused(&self) {
        self.paused.forget_paused();
    }

    /// `job` en un hilo bloqueante, con [`VOICE_WAIT`]. Sin respuesta es `TimedOut` (la llamada sigue
    /// por su cuenta). El error ya sale registrado.
    async fn smtc<T: Send + 'static>(
        &self,
        what: &str,
        job: impl FnOnce(&dyn Os) -> io::Result<T> + Send + 'static,
    ) -> io::Result<T> {
        let os = Arc::clone(&self.os);
        let mut task = tokio::task::spawn_blocking(move || job(&*os));
        let result = match tokio::time::timeout(VOICE_WAIT, &mut task).await {
            Ok(Ok(result)) => result,
            Ok(Err(e)) => Err(io::Error::other(e)),
            Err(_elapsed) => {
                self.keep_in_flight(task);
                Err(io::Error::new(io::ErrorKind::TimedOut, "sin respuesta"))
            }
        };
        if let Err(e) = &result {
            tracing::warn!(
                kind = ?e.kind(),
                "media: no se pudo {what}: {}",
                clean_field(&e.to_string())
            );
        }
        result
    }

    /// Guarda una llamada vencida para que [`Pauser::resume_paused`] la espere.
    fn keep_in_flight<T: Send + 'static>(&self, task: JoinHandle<io::Result<T>>) {
        let waiter = tokio::spawn(async move {
            if let Err(e) = task.await {
                tracing::warn!("media: la llamada a SMTC terminó mal: {e}");
            }
        });
        // Un candado envenenado no deja una lista a medias.
        let mut late = self.late.lock().unwrap_or_else(PoisonError::into_inner);
        late.retain(|h| !h.is_finished());
        late.push(waiter);
    }

    /// Las sesiones de este momento; vacío si SMTC falla (ya registrado).
    async fn sessions(&self) -> Vec<MediaSession> {
        self.smtc("consultar los reproductores", |os| os.media_sessions())
            .await
            .unwrap_or_default()
    }
}

/// La única sesión con ese `app_id`: `media_send` va a la primera que lo tenga, así que con dos no se
/// sabe a cuál llegaría la orden.
// shortcut: dos sesiones de la misma app (dos perfiles del navegador) no se pausan; identificar la
// sesión en `dayana-win32` si en el PC pasa.
fn only<'a>(sessions: &'a [MediaSession], app_id: &str) -> Option<&'a MediaSession> {
    let mut same = sessions.iter().filter(|s| s.app_id == app_id);
    same.next().filter(|_| same.next().is_none())
}

/// D-33. Edge de escritorio es `MSEdge`; el de la tienda, `Microsoft.MicrosoftEdge…`.
// shortcut: una web instalada como app desde Edge lleva otro `app_id` y no cuenta como Edge; mirar en
// el PC el de Meet instalado.
fn is_edge(app_id: &str) -> bool {
    let id = app_id.to_ascii_lowercase();
    id.contains("msedge") || id.contains("microsoftedge")
}

fn playback(status: MediaStatus) -> PlaybackStatus {
    match status {
        MediaStatus::Playing => PlaybackStatus::Playing,
        MediaStatus::Paused => PlaybackStatus::Paused,
        MediaStatus::Stopped => PlaybackStatus::Stopped,
        MediaStatus::Other => PlaybackStatus::Other,
    }
}

impl Players for Pauser {
    async fn list(&self) -> Vec<Snapshot> {
        let sessions = self.sessions().await;
        sessions
            .iter()
            .filter(|s| {
                let alone = only(&sessions, &s.app_id).is_some();
                if !alone {
                    tracing::debug!("media: varias sesiones de la misma app; no se tocan");
                }
                alone
            })
            .map(|s| Snapshot {
                id: s.app_id.clone(),
                status: playback(s.status),
                title: Some(clean_field(&s.title)).filter(|t| !t.is_empty()),
                edge: is_edge(&s.app_id),
            })
            .collect()
    }

    async fn status(&self, id: &str) -> Option<PlaybackStatus> {
        only(&self.sessions().await, id).map(|s| playback(s.status))
    }

    async fn send(&self, id: &str, order: Order) -> bool {
        let order = match order {
            Order::Pause => MediaOrder::Pause,
            Order::Play => MediaOrder::Play,
        };
        let app_id = id.to_owned();
        match self
            .smtc("enviar la orden al reproductor", move |os| {
                os.media_send(&app_id, order)
            })
            .await
        {
            Ok(true) => true,
            Ok(false) => {
                tracing::warn!("media: el reproductor rechazó la orden");
                false
            }
            // Sin confirmar pudo llegar: cuenta como enviada, para no dejar la música en pausa.
            Err(e) => e.kind() == io::ErrorKind::TimedOut,
        }
    }
}

impl MediaPauser for Pauser {
    fn pause_playing(&self, meet: bool) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(async move { self.paused.pause_playing(self, meet).await })
    }

    fn resume_paused(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(async move {
            let late =
                std::mem::take(&mut *self.late.lock().unwrap_or_else(PoisonError::into_inner));
            for h in late {
                // Con plazo: una llamada colgada no deja la voz esperando.
                if tokio::time::timeout(VOICE_WAIT, h).await.is_err() {
                    tracing::warn!("media: una llamada a SMTC sigue sin responder al reanudar");
                }
            }
            self.paused.resume_paused(self).await
        })
    }
}

pub(crate) async fn run(
    os: Option<&Arc<dyn Os>>,
    a: &Authorized,
    cancel: &CancellationToken,
) -> ToolOutput {
    let Action::Desktop(action) = a.action() else {
        tracing::error!(
            action = a.action().kind(),
            "media: la acción autorizada no es de música"
        );
        return done(
            Outcome::NotExecuted,
            "no es una acción de música; no se ejecutó",
        );
    };
    let order = match action {
        DesktopAction::MediaStatus => None,
        DesktopAction::MediaPlay => Some((MediaOrder::Play, "Reproducir")),
        DesktopAction::MediaPause => Some((MediaOrder::Pause, "Pausa")),
        DesktopAction::MediaNext => Some((MediaOrder::Next, "Siguiente")),
        DesktopAction::MediaPrev => Some((MediaOrder::Prev, "Anterior")),
        // Explícitas, para que una variante nueva no compile sin decidir qué hace aquí.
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
        | DesktopAction::Screenshot => return unavailable(),
    };
    let Some(os) = os else {
        return unavailable();
    };
    let sessions = match call(os, cancel, None, "consultar los reproductores", |os| {
        os.media_sessions()
    })
    .await
    {
        Ok(sessions) => sessions,
        Err(out) => return out,
    };
    let Some(player) = select_player(&sessions) else {
        // Para `media_status` es una respuesta; para una orden, no se hizo nada.
        let outcome = if order.is_none() {
            Outcome::Ok
        } else {
            Outcome::Error
        };
        return done(outcome, NO_PLAYER);
    };
    let label = clean_field(&player.app_id);
    let Some((order, said)) = order else {
        return done(Outcome::Ok, player_tool_text(status_text(&label, player)));
    };
    // El id va tal cual: es lo que SMTC necesita para encontrar la sesión.
    let app_id = player.app_id.clone();
    match raw(
        os,
        cancel,
        Some(MAYBE_SENT),
        "enviar la orden al reproductor",
        move |os| os.media_send(&app_id, order),
    )
    .await
    {
        Ok(Ok(true)) => done(Outcome::Ok, order_text(said, &label)),
        Ok(Ok(false)) => done(Outcome::Error, REFUSED),
        Ok(Err(e)) => {
            tracing::warn!(
                kind = ?e.kind(),
                "media: falló la orden: {}",
                clean_field(&e.to_string())
            );
            match e.kind() {
                io::ErrorKind::NotFound => done(Outcome::Error, GONE),
                io::ErrorKind::TimedOut => done(Outcome::Error, NOT_CONFIRMED),
                _ => failed("enviar la orden al reproductor"),
            }
        }
        Err(out) => out,
    }
}

/// El reproductor sobre el que actuar: el que suena y, si no suena ninguno, uno en pausa; en los dos
/// casos, el primero por nombre. Parados y desconocidos, nunca.
// shortcut: no recuerda el último que controló Dayana (sin estado residente, CC-01); si en la prueba real
// elige mal entre varios, guardar su id entre llamadas.
fn select_player(sessions: &[MediaSession]) -> Option<&MediaSession> {
    let first_in = |status| {
        sessions
            .iter()
            .filter(|s| s.status == status)
            .min_by(|a, b| a.app_id.cmp(&b.app_id))
    };
    first_in(MediaStatus::Playing).or_else(|| first_in(MediaStatus::Paused))
}

/// «Suena en Spotify.exe: "título" — artista». Título y artista se sanean aquí.
fn status_text(label: &str, player: &MediaSession) -> String {
    let state = if player.status == MediaStatus::Playing {
        "Suena en"
    } else {
        "En pausa en"
    };
    let mut out = if player.title.is_empty() {
        format!("{state} {label}: (sin título)")
    } else {
        format!("{state} {label}: \"{}\"", clean_field(&player.title))
    };
    if !player.artist.is_empty() {
        out.push_str(" — ");
        out.push_str(&clean_field(&player.artist));
    }
    out
}

/// Solo consta que la orden salió: lo que suena se sabe con `media_status`.
// A2: el nombre de la app es dato ajeno, así que esta rama lleva el mismo marco que la de estado.
fn order_text(order: &str, name: &str) -> String {
    player_tool_text(format!(
        "orden {order} enviada a {name}; no sé qué suena: compruébalo con media_status antes de decirlo"
    ))
}
