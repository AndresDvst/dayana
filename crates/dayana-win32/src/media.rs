//! Música (W-10b, ADR-70) con SMTC (`GlobalSystemMediaTransportControlsSessionManager`, WinRT).
//! Ninguna prueba manda órdenes reales.

use std::io;
use std::thread::sleep;
use std::time::{Duration, Instant};

use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Session,
    GlobalSystemMediaTransportControlsSessionManager as Manager,
};
use windows::core::RuntimeType;
use windows_future::{AsyncStatus, IAsyncOperation};

use crate::audio::{ComGuard, com_err};

/// Plazo de cada operación asíncrona de WinRT. `IAsyncOperation::get()` espera sin límite, y una app de
/// música que se porte mal dejaría colgado al demonio; pasado el plazo se cancela y se devuelve `TimedOut`.
const ASYNC_TIMEOUT: Duration = Duration::from_secs(2);
/// Cada cuánto se mira el estado de la operación mientras se espera.
const POLL_EVERY: Duration = Duration::from_millis(10);

/// Estado de reproducción propio, para no exponer tipos de `windows`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaStatus {
    Playing,
    Paused,
    Stopped,
    /// Cerrada, abriéndose, cambiando o un valor que no se conoce.
    Other,
}

/// Una sesión de SMTC: la app y lo que suena.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaSession {
    /// `SourceAppUserModelId`, la clave que usa `media_send`.
    pub app_id: String,
    pub title: String,
    pub artist: String,
    pub status: MediaStatus,
}

/// Orden de reproducción.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaOrder {
    Play,
    Pause,
    Next,
    Prev,
}

/// Traduce `GlobalSystemMediaTransportControlsSessionPlaybackStatus`: Closed 0, Opened 1, Changing 2,
/// Stopped 3, Playing 4, Paused 5. Cualquier otro valor es `Other`.
pub fn media_status_from(smtc: i32) -> MediaStatus {
    match smtc {
        4 => MediaStatus::Playing,
        5 => MediaStatus::Paused,
        3 => MediaStatus::Stopped,
        _ => MediaStatus::Other,
    }
}

/// Espera el resultado de `op` hasta `ASYNC_TIMEOUT`. Si se pasa, cancela y da `TimedOut`.
fn wait<T: RuntimeType>(api: &str, op: &IAsyncOperation<T>) -> io::Result<T> {
    let deadline = Instant::now() + ASYNC_TIMEOUT;
    loop {
        let status = op.Status().map_err(|e| com_err(api, e))?;
        // Completada, con error o cancelada: `GetResults` da el valor o el error que corresponda.
        if status != AsyncStatus::Started {
            return op.GetResults().map_err(|e| com_err(api, e));
        }
        if Instant::now() >= deadline {
            // El plazo ya venció: si `Cancel` falla, el error útil sigue siendo `TimedOut`.
            op.Cancel().ok();
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("{api}: sin respuesta en {} s", ASYNC_TIMEOUT.as_secs()),
            ));
        }
        sleep(POLL_EVERY);
    }
}

fn manager() -> io::Result<Manager> {
    let op = Manager::RequestAsync().map_err(|e| com_err("SMTC RequestAsync", e))?;
    wait("SMTC RequestAsync", &op)
}

fn describe(session: &Session) -> io::Result<MediaSession> {
    let app_id = session
        .SourceAppUserModelId()
        .map_err(|e| com_err("SourceAppUserModelId", e))?;
    let props = session
        .TryGetMediaPropertiesAsync()
        .map_err(|e| com_err("TryGetMediaPropertiesAsync", e))?;
    let props = wait("TryGetMediaPropertiesAsync", &props)?;
    let status = session
        .GetPlaybackInfo()
        .and_then(|info| info.PlaybackStatus())
        .map_err(|e| com_err("GetPlaybackInfo", e))?;
    Ok(MediaSession {
        app_id: app_id.to_string(),
        title: props.Title().map_err(|e| com_err("Title", e))?.to_string(),
        artist: props
            .Artist()
            .map_err(|e| com_err("Artist", e))?
            .to_string(),
        status: media_status_from(status.0),
    })
}

/// Sesiones de música abiertas. Sin SMTC (Wine) es un `Err` limpio.
pub fn media_sessions() -> io::Result<Vec<MediaSession>> {
    let _com = ComGuard::init()?;
    let sessions = manager()?
        .GetSessions()
        .map_err(|e| com_err("GetSessions", e))?;
    sessions.into_iter().map(|s| describe(&s)).collect()
}

/// Manda `order` a la sesión de `app_id`. `Ok(false)` si esa sesión ya no existe; `app_id` vacío o con
/// NUL es `InvalidInput`.
pub fn media_send(app_id: &str, order: MediaOrder) -> io::Result<bool> {
    if app_id.is_empty() || app_id.contains('\0') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "el app_id de la sesión de música está vacío o tiene un NUL",
        ));
    }
    let _com = ComGuard::init()?;
    let sessions = manager()?
        .GetSessions()
        .map_err(|e| com_err("GetSessions", e))?;
    for session in sessions {
        let id = session
            .SourceAppUserModelId()
            .map_err(|e| com_err("SourceAppUserModelId", e))?;
        if id != app_id {
            continue;
        }
        let (api, op) = match order {
            MediaOrder::Play => ("TryPlayAsync", session.TryPlayAsync()),
            MediaOrder::Pause => ("TryPauseAsync", session.TryPauseAsync()),
            MediaOrder::Next => ("TrySkipNextAsync", session.TrySkipNextAsync()),
            MediaOrder::Prev => ("TrySkipPreviousAsync", session.TrySkipPreviousAsync()),
        };
        let op = op.map_err(|e| com_err(api, e))?;
        return wait(api, &op);
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_status_from_translates_smtc_values() {
        assert_eq!(media_status_from(4), MediaStatus::Playing);
        assert_eq!(media_status_from(5), MediaStatus::Paused);
        assert_eq!(media_status_from(3), MediaStatus::Stopped);
        for other in [0, 1, 2, 6, 100, -1, i32::MAX, i32::MIN] {
            assert_eq!(media_status_from(other), MediaStatus::Other, "{other}");
        }
    }

    #[test]
    fn media_send_rejects_a_bad_app_id_before_touching_smtc() {
        for bad in ["", "Spotify\0.exe"] {
            let err = media_send(bad, MediaOrder::Pause).expect_err("app_id no válido");
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{bad:?}");
        }
    }

    /// Fija las firmas públicas sin ejecutar nada: ninguna prueba manda órdenes reales.
    #[test]
    fn public_signatures_are_fixed() {
        let _: fn() -> io::Result<Vec<MediaSession>> = media_sessions;
        let _: fn(&str, MediaOrder) -> io::Result<bool> = media_send;
    }

    /// En Wine no hay SMTC: `Err` con mensaje, nunca `panic!`.
    #[test]
    fn media_sessions_does_not_panic() {
        if let Err(err) = media_sessions() {
            assert!(!err.to_string().is_empty());
        }
    }

    #[test]
    #[ignore = "lista las sesiones reales de SMTC (solo lectura); se comprueba en el PC"]
    fn media_sessions_lists_the_real_sessions() {
        let sessions = media_sessions().expect("SMTC");
        assert!(sessions.iter().all(|s| !s.app_id.is_empty()));
    }
}
