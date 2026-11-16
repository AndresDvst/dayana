//! Las cuentas por D-Bus (MB-10b, RF-06.7, RF-08.10, ADR-44): la ranura del *login* de Google y el
//! cuerpo de `StartGoogleLogin`, `FinishGoogleLogin`, `DisconnectGoogle` y `AccountStatus`. Ningún
//! error ni registro lleva un *token*, el *secret* ni el contenido del JSON del cliente.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use dayana_common::config::{App, AppsOff};
use dayana_common::secrets::{Secrets, SecretsError, remove_google};
use tokio::time::Instant;
use zbus::fdo;
use zbus::message::Header;

use super::Service;
use crate::accounts::{AccountRow, Forge, FreshLogin, forge_row, google_row};
use crate::calendar_login::{self, LoginError, PendingLogin, WAIT};
use crate::daemon::{self, lock_recovering};
use crate::exec::RealRunner;
use crate::google::{GoogleApp, GoogleAuth, GoogleError};
use crate::providers::http::{CONNECT_TIMEOUT, TOTAL_TIMEOUT, http_client};

/// Ya hay un *login* en marcha: lo dan `Start`, `Finish` y `Disconnect`.
const LOGIN_RUNNING: &str = "ya hay una conexión con Google en marcha";
/// El re-exec de `ReloadConfig` ya pedido cortaría lo que empiece ahora.
const RESTARTING: &str = "Dayana se está reiniciando";

/// En qué está el *login* de Google de la ventana. En reposo, `Idle`: nada abierto (CC-01).
// shortcut: un `Prepared` huérfano (la ventana nunca llama a `Finish`) se suelta solo cuando llega
// el siguiente `Start`, `Finish`, `ReloadConfig` o `DisconnectGoogle` pasado el plazo, no a los 5 min
// justos: hasta entonces el puerto sigue abierto; añadir un temporizador si eso llega a molestar.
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
#[must_use = "al soltarlo la ranura vuelve a `Idle`"]
pub(super) struct BackToIdle<'a>(&'a Mutex<LoginSlot>);

impl Drop for BackToIdle<'_> {
    fn drop(&mut self) {
        *lock_recovering(self.0, "de la ranura de login de Google") = LoginSlot::Idle;
    }
}

/// El texto de un fallo del *login* para la ventana. Los de `LoginError` hablan de la terminal
/// (`dayana --google-login`); estos, de Ajustes. Ninguno lleva un secreto.
pub(super) fn window_login_error(e: &LoginError) -> String {
    let again = "vuelve a pulsar «Conectar» en Ajustes";
    match e {
        LoginError::Root => "Dayana no puede conectar Google si se ejecuta como root".to_owned(),
        LoginError::Timeout => {
            format!("No llegó la respuesta del navegador en 5 minutos: {again}")
        }
        LoginError::ExchangeTimeout => {
            format!("Google tardó demasiado en canjear el código: {again}")
        }
        LoginError::Token(GoogleError::Revoked) => format!("Google no aceptó el código: {again}"),
        LoginError::Token(GoogleError::MissingPermission) => {
            format!("Falta un permiso de Google: {again} y marca todos los permisos")
        }
        LoginError::NoRefreshToken => "Google no dio un permiso duradero: quita el acceso de Dayana en tu cuenta de Google y vuelve a conectar".to_owned(),
        LoginError::NoClient => {
            "No hay un cliente OAuth guardado: elige el JSON del cliente de Google Cloud".to_owned()
        }
        // Sus textos ya valen para la ventana.
        LoginError::ReadJson { .. }
        | LoginError::ClientJson(_)
        | LoginError::Secrets(_)
        | LoginError::Io(_)
        | LoginError::Redirect(_)
        | LoginError::Token(_)
        | LoginError::Cancelled
        | LoginError::NoApps => e.to_string(),
    }
}

/// El `fdo::Error` de un fallo del *login*: el detalle, al registro; a la ventana, su texto.
fn login_failed(e: &LoginError) -> fdo::Error {
    tracing::warn!(fallo = %e, "no se pudo conectar la cuenta de Google");
    fdo::Error::Failed(window_login_error(e))
}

impl Service {
    fn login_lock(&self) -> MutexGuard<'_, LoginSlot> {
        lock_recovering(&self.login, "de la ranura de login de Google")
    }

    fn fresh_lock(&self) -> MutexGuard<'_, Option<FreshLogin>> {
        lock_recovering(&self.fresh_login, "del login nuevo de Google")
    }

    /// `true` si hay un *login* en marcha (`Prepared` en plazo o `Finishing`). Un `Prepared`
    /// caducado se suelta aquí, y con él su puerto.
    pub(super) fn login_busy(&self) -> bool {
        let mut slot = self.login_lock();
        drop(slot.take_stale());
        !matches!(*slot, LoginSlot::Idle)
    }

    /// Las URL de OAuth: las de Google, salvo en las pruebas.
    fn google_urls(&self) -> (&str, &str) {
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
        // Con el candado tomado: un `ReloadConfig` que ya vio la ranura libre deja la bandera puesta.
        if self.reloading.load(Ordering::SeqCst) {
            return Err(fdo::Error::LimitsExceeded(RESTARTING.into()));
        }
        // El caducado se suelta después de abrir el nuevo: así su puerto no se reutiliza.
        let stale = slot.take_stale();
        if !matches!(*slot, LoginSlot::Idle) {
            return Err(fdo::Error::LimitsExceeded(LOGIN_RUNNING.into()));
        }
        let pending = calendar_login::prepare(json, &self.paths.secrets_file, &apps)
            .map_err(|e| login_failed(&e))?;
        let url = pending.url().to_owned();
        *slot = LoginSlot::Prepared {
            pending: Box::new(pending),
            since: Instant::now(),
        };
        drop(stale);
        Ok(url)
    }

    /// Saca el `Prepared` para `FinishGoogleLogin` y deja `Finishing`; el guard vuelve a `Idle`.
    fn take_prepared(&self) -> fdo::Result<(PendingLogin, BackToIdle<'_>)> {
        let mut slot = self.login_lock();
        drop(slot.take_stale());
        match std::mem::replace(&mut *slot, LoginSlot::Finishing) {
            LoginSlot::Prepared { pending, .. } => Ok((*pending, BackToIdle(&self.login))),
            LoginSlot::Finishing => Err(fdo::Error::LimitsExceeded(LOGIN_RUNNING.into())),
            LoginSlot::Idle => {
                *slot = LoginSlot::Idle;
                Err(fdo::Error::Failed(
                    "no hay ninguna conexión con Google pendiente: vuelve a empezar".into(),
                ))
            }
        }
    }

    /// Cuerpo de `FinishGoogleLogin`, tras `check_caller`. Si la ventana se va, se suelta el futuro
    /// de `finish` (que levanta su bandera y cierra el puerto) y la ranura vuelve a `Idle`.
    pub(super) async fn finish_login(
        &self,
        hdr: &Header<'_>,
        conn: &zbus::Connection,
    ) -> fdo::Result<()> {
        let (pending, _back_to_idle) = self.take_prepared()?;
        let (token_url, _) = self.google_urls();
        // Lo que `finish` escribe para la terminal aquí sobra: lo concedido vuelve en el `Ok`.
        let mut out = Vec::new();
        let cancel = Arc::new(AtomicBool::new(false));
        let done = tokio::select! {
            // Si el login ya acabó, no hay nada que cancelar.
            biased;
            done = calendar_login::finish(pending, token_url, cancel, &mut out) => done,
            () = self.sender_gone(hdr, conn) => {
                tracing::info!("el emisor de FinishGoogleLogin se desconectó: login cancelado");
                return Err(fdo::Error::Failed("el emisor se desconectó".into()));
            }
        };
        let granted = done.map_err(|e| login_failed(&e))?;
        *self.fresh_lock() = Some(FreshLogin { granted });
        tracing::info!("cuenta de Google conectada desde Ajustes");
        Ok(())
    }

    /// Cuerpo de `DisconnectGoogle`: revoca a la vez con el *refresh token* de disco (tras un
    /// *login* sin recargar, el del demonio es el viejo) y con el compartido, que apaga el monitor de
    /// Calendar. Después borra `gcal_refresh` y `gcal_since` siempre; si eso falla, `Failed`. Con un
    /// *login* en marcha o un reinicio pedido, `LimitsExceeded`.
    pub(super) async fn disconnect(&self) -> fdo::Result<bool> {
        if self.reloading.load(Ordering::SeqCst) {
            return Err(fdo::Error::LimitsExceeded(RESTARTING.into()));
        }
        // El `Finish` en marcha guardaría el token nuevo justo después de borrarlo.
        if self.login_busy() {
            return Err(fdo::Error::LimitsExceeded(LOGIN_RUNNING.into()));
        }
        let (token_url, revoke_url) = self.google_urls();
        let from_disk = match Secrets::load(&self.paths.secrets_file) {
            Ok(secrets) => secrets.google().cloned(),
            // `remove_google` vuelve a cargarlo y devuelve el error a la ventana.
            Err(e) => {
                tracing::warn!(error = %e, "no se pudo leer secrets.toml para revocar en Google");
                None
            }
        };
        let disk = async {
            let creds = from_disk?;
            // Las pruebas hablan en claro con un servidor local; en producción, solo HTTPS.
            Some(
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
            )
        };
        // Si es el mismo token, Google contesta `invalid_token`, que cuenta como confirmado.
        let shared = async {
            match &self.google {
                Some(auth) => Some(auth.revoke().await),
                None => None,
            }
        };
        let (disk_ok, shared_ok) = tokio::join!(disk, shared);
        // El compartido ya está revocado: un login anterior no puede tapar el `expired`.
        *self.fresh_lock() = None;
        remove_google(&self.paths.secrets_file).map_err(|e| {
            tracing::error!(error = %e, "no se pudo borrar la cuenta de Google de secrets.toml");
            fdo::Error::Failed(format!("no se pudo borrar la cuenta de Google: {e}"))
        })?;
        let confirmed = disk_ok.or(shared_ok);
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
            self.fresh_lock().as_ref(),
            // RED (MC-02): el GREEN pasa las apps apagadas de la configuración; hoy, solo Calendar.
            AppsOff::default().with(App::Gmail),
        );
        // Las claves no esperan en memoria a `gh`.
        drop(secrets);
        let home = daemon::check_home(std::env::var_os("HOME"))
            .map_err(|e| fdo::Error::Failed(e.to_string()))?;
        let dirs = self.forge_dirs();
        // CC-03, `.ok()` justificado: una variable que falta o no es UTF-8 no se le pasa a `gh`.
        let lookup = |name: &str| std::env::var(name).ok();
        // Hija del cierre: al cerrar el demonio, los `auth status` en marcha se matan.
        let cancel = self.shutdown.child_token();
        // Una consulta a la vez: un bucle de llamadas no apila procesos `gh` / `glab`.
        let _one_at_a_time = self.forges.lock().await;
        let (github, gitlab) = tokio::join!(
            forge_row(&RealRunner, Forge::Github, &dirs, &home, &lookup, &cancel),
            forge_row(&RealRunner, Forge::Gitlab, &dirs, &home, &lookup, &cancel),
        );
        Ok(vec![google, github, gitlab])
    }
}
