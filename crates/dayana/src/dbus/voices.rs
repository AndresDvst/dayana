//! Las voces de Piper por D-Bus (MB-08b, RF-06.7, RF-05, ADR-45): el cuerpo de `VoiceCatalog`,
//! `DownloadVoice` y `DeleteVoice`. El texto de error que va por D-Bus no lleva la clave, la URL ni
//! la ruta; el registro local sí puede llevar la ruta de `config.toml` o de `models/` en los avisos
//! de E/S.

use std::io;
use std::path::Path;
use std::sync::atomic::Ordering;

use dayana_common::config::{Config, ConfigError, VoiceConfig};
use zbus::fdo;
use zbus::message::Header;

use super::Service;
use crate::voices::{CatalogEntry, VoiceError, Voices};

/// El error de D-Bus de `e` en la operación `op` (`"catálogo"`, `"descarga"` o `"borrado"`), con un
/// texto fijo por variante y operación. Único sitio que registra el fallo.
pub(super) fn voice_error_to_dbus(op: &str, e: &VoiceError) -> fdo::Error {
    use VoiceError as E;
    let catalog = op == "catálogo";
    match e {
        // El `String` interno (URL, ruta, errno) va solo al registro, nunca a la ventana.
        E::Fetch(_) | E::Mismatch | E::Io(_) | E::TooLarge | E::NoSpace => {
            tracing::warn!(operacion = op, "voces: {e}");
        }
        // `InvalidKey` no lleva la clave: el texto de la variante es fijo.
        E::Busy | E::InUse | E::AlreadyInstalled | E::Cancelled | E::InvalidKey | E::NotFound => {
            tracing::info!(operacion = op, "voces: {e}");
        }
    }
    match e {
        E::InvalidKey => fdo::Error::InvalidArgs("el nombre de la voz no es válido".into()),
        E::Busy => fdo::Error::LimitsExceeded(
            "ya hay una descarga o un borrado de voces en curso; espera a que acabe".into(),
        ),
        E::TooLarge if catalog => fdo::Error::LimitsExceeded(
            "el catálogo de voces es demasiado grande (más de 4 MB); no se pudo leer".into(),
        ),
        E::TooLarge => fdo::Error::LimitsExceeded(
            "el archivo es demasiado grande para descargarlo (más de 200 MB)".into(),
        ),
        E::NoSpace => {
            fdo::Error::LimitsExceeded("no hay espacio libre en el disco para esa voz".into())
        }
        E::NotFound if op == "borrado" => fdo::Error::Failed("esa voz no está instalada".into()),
        E::NotFound => fdo::Error::Failed("esa voz no está en el catálogo de Piper".into()),
        E::Fetch(_) if catalog => fdo::Error::Failed(
            "no se pudo hablar con el catálogo de voces; revisa la conexión a internet".into(),
        ),
        E::Fetch(_) => {
            fdo::Error::Failed("no se pudo descargar la voz; revisa la conexión a internet".into())
        }
        E::Mismatch => fdo::Error::Failed(
            "la descarga llegó dañada (no coincide con el catálogo); vuelve a intentarlo".into(),
        ),
        E::AlreadyInstalled => fdo::Error::Failed("esa voz ya está instalada".into()),
        E::Cancelled if catalog => {
            fdo::Error::Failed("se canceló la petición del catálogo de voces".into())
        }
        E::Cancelled => fdo::Error::Failed("la descarga se canceló".into()),
        E::InUse => fdo::Error::Failed(
            "esa voz está en uso o es la elegida en Ajustes; cambia de voz antes de borrarla"
                .into(),
        ),
        E::Io(_) => fdo::Error::Failed("falló un archivo en la carpeta de voces".into()),
    }
}

/// La voz de `config.toml`, leído en cada borrado. Sin archivo, la que usa el demonio por defecto
/// (la misma que al arrancar sin él). Ilegible o no válido: `Failed`, para no borrar a ciegas.
fn configured_voice(config_file: &Path) -> fdo::Result<String> {
    match Config::load(config_file) {
        Ok(config) => Ok(config.voice().piper_voice().to_owned()),
        Err(ConfigError::Io { source, .. }) if source.kind() == io::ErrorKind::NotFound => {
            Ok(VoiceConfig::default().piper_voice().to_owned())
        }
        Err(e) => {
            tracing::warn!("voces: no se borra, no se pudo leer la configuración: {e}");
            Err(fdo::Error::Failed(
                "no se pudo leer config.toml; arréglalo en Ajustes antes de borrar una voz".into(),
            ))
        }
    }
}

impl Service {
    /// ¿Hay una descarga o un borrado de voces en curso?
    pub(super) fn voices_busy(&self) -> bool {
        self.voices.as_ref().is_some_and(|(v, _)| v.is_busy())
    }

    /// El gestor y la voz con la que arrancó el demonio; sin `with_voices`, `Failed`.
    fn voices_or_fail(&self) -> fdo::Result<(&Voices, &str)> {
        self.voices
            .as_ref()
            .map(|(v, running)| (v.as_ref(), running.as_str()))
            .ok_or_else(|| fdo::Error::Failed("las voces no están disponibles".into()))
    }

    /// Si la ventana se va o el demonio se cierra, se suelta la petición: solo lee, no deja archivos.
    pub(super) async fn voice_catalog_body(
        &self,
        hdr: &Header<'_>,
        conn: &zbus::Connection,
    ) -> fdo::Result<Vec<CatalogEntry>> {
        let (voices, _) = self.voices_or_fail()?;
        let Ok(_gate) = self.catalog_gate.try_lock() else {
            return Err(fdo::Error::LimitsExceeded(
                "ya se está pidiendo el catálogo de voces".into(),
            ));
        };
        let result = tokio::select! {
            biased;
            r = voices.catalog() => r,
            () = self.sender_gone(hdr, conn) => Err(VoiceError::Cancelled),
            () = self.shutdown.cancelled() => Err(VoiceError::Cancelled),
        };
        result.map_err(|e| voice_error_to_dbus("catálogo", &e))
    }

    /// Si la ventana se va o el demonio se cierra, se cancela y se ESPERA a la descarga: así su
    /// `Staged` ya limpió cuando la llamada acaba.
    pub(super) async fn download_voice_body(
        &self,
        key: &str,
        hdr: &Header<'_>,
        conn: &zbus::Connection,
    ) -> fdo::Result<()> {
        let (voices, _) = self.voices_or_fail()?;
        if self.reloading.load(Ordering::SeqCst) {
            return Err(fdo::Error::LimitsExceeded(
                "Dayana se está reiniciando".into(),
            ));
        }
        // shortcut: un `ReloadConfig` entre este `load` y la marca `busy` de `download` no ve la
        // descarga; el reinicio la cancela por `shutdown` y su `Staged` limpia, sin perder datos.
        // Mejorarlo dentro de `Voices` (marca y comprobación juntas) si se ve en el uso real.
        let cancel = self.shutdown.child_token();
        let dl = voices.download(key, &cancel);
        tokio::pin!(dl);
        let result = tokio::select! {
            biased;
            r = &mut dl => r,
            () = self.sender_gone(hdr, conn) => {
                cancel.cancel();
                dl.await
            }
        };
        result.map_err(|e| voice_error_to_dbus("descarga", &e))?;
        // La clave ya pasó la validación de `download`.
        tracing::info!(voz = key, "voces: voz descargada");
        Ok(())
    }

    pub(super) fn delete_voice_body(&self, key: &str) -> fdo::Result<()> {
        let (voices, running) = self.voices_or_fail()?;
        if self.reloading.load(Ordering::SeqCst) {
            return Err(fdo::Error::LimitsExceeded(
                "Dayana se está reiniciando".into(),
            ));
        }
        let configured = configured_voice(&self.paths.config_file)?;
        voices
            .delete(key, running, &configured)
            .map_err(|e| voice_error_to_dbus("borrado", &e))?;
        tracing::info!(voz = key, "voces: voz borrada");
        Ok(())
    }
}
