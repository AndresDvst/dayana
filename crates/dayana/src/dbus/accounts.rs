//! Las cuentas por D-Bus (MB-10b, RF-06.7, RF-08.10, ADR-44): la ranura del *login* de Google y el
//! cuerpo de `StartGoogleLogin`, `DisconnectGoogle` y `AccountStatus`. Ningún error ni registro
//! lleva un *token*, el *secret* ni el contenido del JSON del cliente.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Mutex, MutexGuard};

use dayana_common::secrets::{Secrets, SecretsError, remove_google};
use tokio::time::Instant;
use zbus::fdo;

use super::Service;
use crate::accounts::{AccountRow, Forge, forge_row, google_row};
use crate::calendar_login::{self, PendingLogin, WAIT};
use crate::daemon::{self, lock_recovering};
use crate::exec::RealRunner;
use crate::google::{GoogleApp, GoogleAuth};
use crate::providers::http::{CONNECT_TIMEOUT, TOTAL_TIMEOUT, http_client};

/// En qué está el *login* de Google de la ventana. En reposo, `Idle`: nada abierto (CC-01).
pub(super) enum LoginSlot {
    Idle,
    /// `StartGoogleLogin` abrió el puerto; caduca a los [`WAIT`] de `since`.
    Prepared {
        // En una caja: la ranura vacía de reposo no paga el tamaño del login.
        pending: Box<PendingLogin>,
        since: Instant,
    },
    /// `FinishGoogleLogin` está esperando al navegador o canjeando el código.
    Finishing,
}

impl LoginSlot {
    /// Saca un `Prepared` caducado y deja `Idle`. Se devuelve para que quien llama decida cuándo se
    /// cierra su puerto (al soltarlo).
    fn take_stale(&mut self) -> Option<Box<PendingLogin>> {
        if !matches!(self, LoginSlot::Prepared { since, .. } if since.elapsed() >= WAIT) {
            return None;
        }
        match std::mem::replace(self, LoginSlot::Idle) {
            LoginSlot::Prepared { pending, .. } => Some(pending),
            // El `matches!` de arriba ya lo descarta; se deja la ranura como estaba.
            other => {
                *self = other;
                None
            }
        }
    }
}

/// Vuelve la ranura a `Idle` al soltarse: también si el futuro de `FinishGoogleLogin` se suelta.
pub(super) struct BackToIdle<'a>(&'a Mutex<LoginSlot>);

impl Drop for BackToIdle<'_> {
    fn drop(&mut self) {
        *lock_recovering(self.0, "de la ranura de login de Google") = LoginSlot::Idle;
    }
}

impl Service {
    fn login_lock(&self) -> MutexGuard<'_, LoginSlot> {
        lock_recovering(&self.login, "de la ranura de login de Google")
    }

    /// `true` si hay un *login* en marcha (`Prepared` en plazo o `Finishing`). Un `Prepared`
    /// caducado se suelta aquí, y con él su puerto.
    pub(super) fn login_busy(&self) -> bool {
        let mut slot = self.login_lock();
        drop(slot.take_stale());
        !matches!(*slot, LoginSlot::Idle)
    }

    /// Las URL de OAuth: las de Google, salvo en las pruebas.
    pub(super) fn google_urls(&self) -> (&str, &str) {
        #[cfg(test)]
        if let Some((token, revoke)) = &self.test_google_urls {
            return (token, revoke);
        }
        (crate::google::TOKEN_URL, crate::google::REVOKE_URL)
    }

    /// Donde se buscan `gh` y `glab`: el `PATH` fijo del sistema, salvo en las pruebas.
    fn forge_dirs(&self) -> Vec<PathBuf> {
        #[cfg(test)]
        if let Some(dirs) = &self.test_forge_dirs {
            return dirs.clone();
        }
        crate::policy::blacklist::SYSTEM_PATH
            .iter()
            .map(PathBuf::from)
            .collect()
    }

    /// Cuerpo de `StartGoogleLogin`, tras `check_caller`.
    pub(super) fn start_login(&self, client_json: &str, apps: &[String]) -> fdo::Result<String> {
        let apps = apps
            .iter()
            .map(String::as_str)
            .map(GoogleApp::from_key)
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| fdo::Error::InvalidArgs("app de Google desconocida".into()))?;
        let json = (!client_json.is_empty()).then(|| Path::new(client_json));
        // El candado se mantiene durante `prepare` (síncrono): dos `Start` a la vez no abren dos.
        let mut slot = self.login_lock();
        // El caducado se suelta después de abrir el nuevo: así su puerto no se reutiliza.
        let stale = slot.take_stale();
        if !matches!(*slot, LoginSlot::Idle) {
            return Err(fdo::Error::LimitsExceeded(
                "ya hay una conexión con Google en marcha".into(),
            ));
        }
        let pending = calendar_login::prepare(json, &self.paths.secrets_file, &apps)
            .map_err(|e| fdo::Error::Failed(e.to_string()))?;
        let url = pending.url().to_owned();
        *slot = LoginSlot::Prepared {
            pending: Box::new(pending),
            since: Instant::now(),
        };
        drop(stale);
        Ok(url)
    }

    /// Saca el `Prepared` para `FinishGoogleLogin` y deja `Finishing`; el guard vuelve a `Idle`.
    pub(super) fn take_prepared(&self) -> fdo::Result<(PendingLogin, BackToIdle<'_>)> {
        let mut slot = self.login_lock();
        drop(slot.take_stale());
        match std::mem::replace(&mut *slot, LoginSlot::Finishing) {
            LoginSlot::Prepared { pending, .. } => Ok((*pending, BackToIdle(&self.login))),
            other => {
                *slot = other;
                Err(fdo::Error::Failed(
                    "no hay ninguna conexión con Google pendiente: vuelve a empezar".into(),
                ))
            }
        }
    }

    /// Cuerpo de `DisconnectGoogle`: revoca con el *refresh token* de disco (tras un *login* sin
    /// recargar, el del demonio es el viejo) y con el compartido, que apaga el monitor de Calendar.
    /// Después borra `gcal_refresh` y `gcal_since` siempre; si eso falla, `Failed`.
    pub(super) async fn disconnect(&self) -> fdo::Result<bool> {
        let (token_url, revoke_url) = self.google_urls();
        let from_disk = match Secrets::load(&self.paths.secrets_file) {
            Ok(secrets) => secrets.google().cloned(),
            // `remove_google` vuelve a cargarlo y devuelve el error a la ventana.
            Err(e) => {
                tracing::warn!(error = %e, "no se pudo leer secrets.toml para revocar en Google");
                None
            }
        };
        let mut confirmed = None;
        if let Some(creds) = from_disk {
            // Las pruebas hablan en claro con un servidor local; en producción, solo HTTPS.
            confirmed = Some(
                match http_client(CONNECT_TIMEOUT, TOTAL_TIMEOUT, !cfg!(test)) {
                    Ok(http) => {
                        GoogleAuth::new(http, token_url.to_owned(), revoke_url.to_owned(), creds)
                            .revoke()
                            .await
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "no se pudo preparar el cliente HTTP para revocar");
                        false
                    }
                },
            );
        }
        if let Some(shared) = &self.google {
            // Si es el mismo token, Google ya contesta `invalid_token`, que cuenta como confirmado.
            let shared_ok = shared.revoke().await;
            confirmed.get_or_insert(shared_ok);
        }
        remove_google(&self.paths.secrets_file).map_err(|e| {
            tracing::error!(error = %e, "no se pudo borrar la cuenta de Google de secrets.toml");
            fdo::Error::Failed(format!("no se pudo borrar la cuenta de Google: {e}"))
        })?;
        tracing::info!(
            confirmado = ?confirmed,
            "cuenta de Google desconectada desde Ajustes"
        );
        // Sin ningún *token* no quedaba permiso que revocar en Google.
        Ok(confirmed.unwrap_or(true))
    }

    /// Cuerpo de `AccountStatus`: `secrets.toml` se lee en cada llamada (tras un `Finish`, lo
    /// cargado al arrancar está desfasado) y `gh` / `glab` se miran a la vez.
    pub(super) async fn account_rows(&self) -> fdo::Result<Vec<AccountRow>> {
        let secrets = match Secrets::load(&self.paths.secrets_file) {
            Ok(secrets) => secrets,
            // Sin archivo no hay ninguna cuenta: no es un fallo.
            Err(SecretsError::Io { source, .. }) if source.kind() == io::ErrorKind::NotFound => {
                Secrets::default()
            }
            Err(e) => return Err(fdo::Error::Failed(e.to_string())),
        };
        let shared = self.google.as_deref();
        let granted = shared.and_then(GoogleAuth::granted);
        let google = google_row(
            &secrets,
            shared.is_some_and(GoogleAuth::is_revoked),
            granted.as_deref(),
            self.fresh_login.load(Ordering::SeqCst),
        );
        // Las claves no esperan en memoria a `gh`.
        drop(secrets);
        let home = daemon::check_home(std::env::var_os("HOME"))
            .map_err(|e| fdo::Error::Failed(e.to_string()))?;
        let dirs = self.forge_dirs();
        // Hija del cierre: al cerrar el demonio, los `auth status` en marcha se matan.
        let cancel = self.shutdown.child_token();
        let (github, gitlab) = tokio::join!(
            forge_row(&RealRunner, Forge::GitHub, &dirs, &home, &cancel),
            forge_row(&RealRunner, Forge::GitLab, &dirs, &home, &cancel),
        );
        Ok(vec![google, github, gitlab])
    }
}
