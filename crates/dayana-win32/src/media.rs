//! Música (W-10b, ADR-70) con SMTC (`GlobalSystemMediaTransportControlsSessionManager`, WinRT).
//! Ninguna prueba manda órdenes reales.

use std::io;
use std::time::Instant;

use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Session,
    GlobalSystemMediaTransportControlsSessionManager as Manager,
};

use crate::com::{ASYNC_TIMEOUT, ComGuard, com_err, wait};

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
pub(crate) fn media_status_from(smtc: i32) -> MediaStatus {
    match smtc {
        4 => MediaStatus::Playing,
        5 => MediaStatus::Paused,
        3 => MediaStatus::Stopped,
        _ => MediaStatus::Other,
    }
}

fn manager(deadline: Instant) -> io::Result<Manager> {
    let op = Manager::RequestAsync().map_err(|e| com_err("SMTC RequestAsync", e))?;
    wait("SMTC RequestAsync", &op, deadline)
}

fn describe(session: &Session, deadline: Instant) -> io::Result<MediaSession> {
    let app_id = session
        .SourceAppUserModelId()
        .map_err(|e| com_err("SourceAppUserModelId", e))?;
    let props = session
        .TryGetMediaPropertiesAsync()
        .map_err(|e| com_err("TryGetMediaPropertiesAsync", e))?;
    let props = wait("TryGetMediaPropertiesAsync", &props, deadline)?;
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

/// Regla del `app_id` de una sesión: ni vacío ni con NUL. La comparten `media_sessions` y `media_send`.
pub(crate) fn check_app_id(app_id: &str) -> io::Result<()> {
    if app_id.is_empty() || app_id.contains('\0') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "el app_id de la sesión de música está vacío o tiene un NUL",
        ));
    }
    Ok(())
}

/// Sesiones de música abiertas. Sin SMTC (Wine) es un `Err` limpio. Una sesión rota se salta; si fallan
/// todas, se devuelve el último error y no una lista vacía engañosa. Las sesiones con un `app_id` que
/// `media_send` rechazaría (vacío o con NUL) se descartan sin más: no cuentan como rotas ni dan error. El plazo (2 s) es de toda la llamada.
/// Bloqueante: llamar desde `spawn_blocking`.
pub fn media_sessions() -> io::Result<Vec<MediaSession>> {
    let deadline = Instant::now() + ASYNC_TIMEOUT;
    let _com = ComGuard::init()?;
    let sessions = manager(deadline)?
        .GetSessions()
        .map_err(|e| com_err("GetSessions", e))?;
    let mut found = Vec::new();
    let mut last_err = None;
    for session in sessions {
        match describe(&session, deadline) {
            Ok(described) if check_app_id(&described.app_id).is_ok() => found.push(described),
            // Un `app_id` que `media_send` rechazaría no se ofrece; no es una sesión rota.
            Ok(_) => {}
            Err(err) => last_err = Some(err),
        }
    }
    match last_err {
        Some(err) if found.is_empty() => Err(err),
        _ => Ok(found),
    }
}

/// Manda `order` a la sesión de `app_id`. `Ok(true)` si la app aceptó la orden y `Ok(false)` si la rechazó.
/// Sin sesión con ese `app_id` es `NotFound`; `app_id` vacío o con NUL, `InvalidInput`. Una sesión rota se
/// salta; si no se encuentra la buscada y alguna falló al leerse, manda ese error (podía ser ella). El plazo
/// (2 s) es de toda la llamada. Bloqueante: llamar desde `spawn_blocking`.
pub fn media_send(app_id: &str, order: MediaOrder) -> io::Result<bool> {
    check_app_id(app_id)?;
    let deadline = Instant::now() + ASYNC_TIMEOUT;
    let _com = ComGuard::init()?;
    let sessions = manager(deadline)?
        .GetSessions()
        .map_err(|e| com_err("GetSessions", e))?;
    let mut last_err = None;
    for session in sessions {
        let id = match session.SourceAppUserModelId() {
            Ok(id) => id,
            Err(err) => {
                last_err = Some(com_err("SourceAppUserModelId", err));
                continue;
            }
        };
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
        return wait(api, &op, deadline);
    }
    Err(last_err.unwrap_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            format!("no hay una sesión de música abierta para {app_id}"),
        )
    }))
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
    fn check_app_id_accepts_only_non_empty_without_nul() {
        for bad in ["", "\0", "Spotify\0.exe"] {
            let err = check_app_id(bad).expect_err("app_id no válido");
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{bad:?}");
        }
        assert!(check_app_id("Spotify.exe").is_ok());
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

    /// En Wine no hay SMTC: `Err` que nombra la API que falló, nunca `panic!`.
    #[test]
    fn media_sessions_does_not_panic_and_names_the_failing_api() {
        const APIS: [&str; 8] = [
            "CoInitializeEx",
            "SMTC RequestAsync",
            "GetSessions",
            "SourceAppUserModelId",
            "TryGetMediaPropertiesAsync",
            "GetPlaybackInfo",
            "Title",
            "Artist",
        ];
        if let Err(err) = media_sessions() {
            let msg = err.to_string();
            assert!(APIS.iter().any(|api| msg.contains(api)), "{msg}");
        }
    }

    #[test]
    #[ignore = "lista las sesiones reales de SMTC (solo lectura); se comprueba en el PC"]
    fn media_sessions_lists_the_real_sessions() {
        let sessions = media_sessions().expect("SMTC");
        assert!(sessions.iter().all(|s| !s.app_id.is_empty()));
    }

    #[test]
    #[ignore = "lista las sesiones reales de SMTC (solo lectura); se comprueba en el PC"]
    fn media_sessions_survive_20_reads_each_on_a_new_thread() {
        for _ in 0..20 {
            std::thread::spawn(media_sessions)
                .join()
                .expect("el hilo no debe caerse")
                .expect("SMTC");
        }
    }
}
