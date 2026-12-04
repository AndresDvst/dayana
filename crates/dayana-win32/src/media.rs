//! Música (W-10b, ADR-70) con SMTC (`GlobalSystemMediaTransportControlsSessionManager`, WinRT).
//! Ninguna prueba manda órdenes reales.
// STUB de la fase RED: los cuerpos no hacen nada real; la fase GREEN los implementa.

use std::io;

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
pub fn media_status_from(_smtc: i32) -> MediaStatus {
    unimplemented!("W-10b GREEN")
}

/// Sesiones de música abiertas. Sin SMTC (Wine) es un `Err` limpio.
pub fn media_sessions() -> io::Result<Vec<MediaSession>> {
    Err(io::Error::other("sin implementar"))
}

/// Manda `order` a la sesión de `app_id`. `Ok(false)` si esa sesión ya no existe; `app_id` vacío o con
/// NUL es `InvalidInput`.
pub fn media_send(_app_id: &str, _order: MediaOrder) -> io::Result<bool> {
    Err(io::Error::other("sin implementar"))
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
