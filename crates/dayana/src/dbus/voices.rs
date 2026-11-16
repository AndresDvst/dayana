//! Las voces de Piper por D-Bus (MB-08b, RF-06.7, RF-05, ADR-45): el cuerpo de `VoiceCatalog`,
//! `DownloadVoice` y `DeleteVoice`. Ningún error ni registro lleva la clave cruda, la URL ni la ruta.
//! ESQUELETO RED: nada de esto hace lo que dice todavía.

use zbus::fdo;
use zbus::message::Header;

use super::Service;
use crate::voices::VoiceError;

/// El error de D-Bus de `e` en la operación `op` (`"catálogo"`, `"descarga"` o `"borrado"`), con un
/// texto fijo por variante. Único sitio que registra el fallo. ESQUELETO RED.
#[allow(dead_code)] // ESQUELETO RED
pub(super) fn voice_error_to_dbus(_op: &str, _e: &VoiceError) -> fdo::Error {
    fdo::Error::Failed("ESQUELETO RED".into())
}

impl Service {
    /// ¿Hay una descarga o un borrado de voces en curso? ESQUELETO RED.
    pub(super) fn voices_busy(&self) -> bool {
        false
    }

    /// ESQUELETO RED.
    pub(super) async fn voice_catalog_body(&self) -> fdo::Result<Vec<(String, String, u64)>> {
        Err(fdo::Error::Failed("ESQUELETO RED".into()))
    }

    /// ESQUELETO RED.
    pub(super) async fn download_voice_body(
        &self,
        _key: &str,
        _hdr: &Header<'_>,
        _conn: &zbus::Connection,
    ) -> fdo::Result<()> {
        Err(fdo::Error::Failed("ESQUELETO RED".into()))
    }

    /// ESQUELETO RED.
    pub(super) fn delete_voice_body(&self, _key: &str) -> fdo::Result<()> {
        Err(fdo::Error::Failed("ESQUELETO RED".into()))
    }
}
