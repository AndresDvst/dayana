//! `screenshot` (F5-U06; RF-08.12, D-13, D-26, P-29, R-11, R-49, ADR-35): la captura la hace
//! xdg-desktop-portal (`org.freedesktop.portal.Screenshot`, sin diálogo), que deja un PNG en una
//! carpeta del usuario y devuelve su URI `file://`. Aquí se comprueba que ese archivo es la captura
//! pedida (archivo normal, del usuario, reciente, ≤ 8 MiB y PNG), se lee entero por un descriptor
//! sin seguir enlaces y se borra solo si sigue siendo el mismo inodo.

use std::collections::HashMap;
use std::fs::{self, File, Metadata};
use std::future::{Future, poll_fn};
use std::io::{self, Read};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use dayana_common::db::Outcome;
use rustix::fs::{Mode, OFlags};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use zbus::export::futures_core::Stream;
use zbus::{Connection, MatchRule, MessageStream, OwnedObjectPath, OwnedVariant, Variant};

use crate::alerts::{AlertStore, Level, clip};
use crate::exec::ToolOutput;
use crate::tools::done;
use crate::tools::fs::REOPEN;

/// Lo más que pesa una captura que se adjunta.
const MAX_CAPTURE: u64 = 8 * 1024 * 1024;
const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
/// Lo que el turno espera al portal (§0.2, punto 8).
const PORTAL_TIMEOUT: Duration = Duration::from_secs(30);
/// Lo que se sigue esperando, ya sin el turno, a una respuesta que llega tarde (el primer permiso
/// del portal, R-11) para borrar su PNG. El portal real cierra su `Request` al cumplirse.
const LATE_WAIT: Duration = Duration::from_secs(120);
/// Lo que espera el portal real antes de cerrar su `Request`: el plazo del turno más `LATE_WAIT`.
const REQUEST_LIFETIME: Duration = PORTAL_TIMEOUT.saturating_add(LATE_WAIT);
/// La limpieza tardía espera un poco más que `REQUEST_LIFETIME`, para que el portal real cierre su
/// `Request` antes de soltarlo; solo un doble que no acaba nunca llega a este tope.
const CLEANUP_LIMIT: Duration = REQUEST_LIFETIME.saturating_add(Duration::from_secs(5));
/// El `mtime` del archivo sale del reloj grueso del núcleo, que va hasta un tic por detrás del que
/// lee `SystemTime::now()`: sin este margen, una captura recién hecha podría parecer anterior.
const CLOCK_SLACK: Duration = Duration::from_secs(2);

const PORTAL_BUS: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const SCREENSHOT_IFACE: &str = "org.freedesktop.portal.Screenshot";
const REQUEST_IFACE: &str = "org.freedesktop.portal.Request";

const NO_PORTAL: &str = "no hay bus de sesión para pedir la captura; no se hizo";
const DENIED: &str = "no se concedió la captura";
const PORTAL_FAILED: &str = "el portal no hizo la captura; no se adjuntó nada";
const PORTAL_SLOW: &str = "el portal de capturas no respondió a tiempo; no se adjuntó nada";
const BAD_URI: &str = "el portal no devolvió un archivo local; no se adjuntó nada";
const CAPTURE_FAILED: &str = "no se pudo leer la captura; no se adjuntó nada";
const NOT_TAKEN: &str = "cancelado; no se adjuntó ninguna captura";
/// Ya hay una captura en vuelo, contando su limpieza tardía (M9 de la G2).
const BUSY: &str = "todavía estoy esperando la captura anterior; no se hizo otra";
/// El aviso de D-13: sale en cuanto el portal entrega la captura, se adjunte o no.
const TAKEN_ALERT: &str = "Capturé la pantalla";

/// Por qué no se hizo la captura.
#[derive(Debug, thiserror::Error)]
pub enum PortalError {
    /// El usuario (o la política del escritorio) no la concedió: `response == 1`.
    #[error("no se concedió la captura")]
    Denied,
    /// El bus o el portal fallaron, u otro final (`response == 2`); el texto va solo al registro.
    #[error("el portal falló: {0}")]
    Failed(String),
}

/// Quien hace la captura: el portal real o un doble de prueba. Devuelve la URI del archivo. El
/// futuro debe acabar solo (el real, a los `REQUEST_LIFETIME`): si no, la limpieza tardía lo
/// suelta a los `CLEANUP_LIMIT`.
pub trait ScreenshotPortal: std::fmt::Debug + Send + Sync {
    fn screenshot(&self) -> Pin<Box<dyn Future<Output = Result<String, PortalError>> + Send + '_>>;
}

/// `(dev, ino)`.
type FileId = (u64, u64);

/// El permiso de borrar un archivo: solo lo da [`read_capture`] para la captura que acaba de leer.
/// Sin constructor público, nadie lo fabrica con un `stat` (RF-05).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaptureId(FileId);

/// Una captura leída: su PNG y el permiso de borrarla.
pub struct Capture {
    pub bytes: Vec<u8>,
    pub id: CaptureId,
}

/// Solo la longitud: el PNG no sale ni por un `{:?}` en el registro (TD M4).
impl std::fmt::Debug for Capture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Capture")
            .field("bytes", &self.bytes.len())
            .field("id", &self.id)
            .finish()
    }
}

/// Lo que se mira de los metadatos de la captura (separado para poder inyectar otro uid).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaptureMeta {
    pub is_file: bool,
    pub uid: u32,
    pub mtime: SystemTime,
    pub len: u64,
}

impl CaptureMeta {
    pub fn of(md: &Metadata) -> CaptureMeta {
        CaptureMeta {
            is_file: md.file_type().is_file(),
            uid: md.uid(),
            // En Linux `modified` siempre existe; si faltara, la época falla cerrado en `mtime ≥ since`.
            mtime: md.modified().unwrap_or(UNIX_EPOCH),
            len: md.len(),
        }
    }
}

/// Por qué [`check_capture`] rechaza un archivo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rejected {
    /// No es un PNG reciente del usuario: no es la captura pedida y no se borra.
    NotOurs(&'static str),
    /// Es la captura pedida, pero no se puede adjuntar (pasa de 8 MiB): se borra igual.
    Unusable(&'static str),
}

impl Rejected {
    pub fn reason(self) -> &'static str {
        match self {
            Rejected::NotOurs(why) | Rejected::Unusable(why) => why,
        }
    }
}

/// Un archivo que no es una captura adjuntable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaptureError {
    reason: &'static str,
    removable: Option<CaptureId>,
}

impl CaptureError {
    pub fn reason(&self) -> &'static str {
        self.reason
    }

    /// `Some`: es la captura pedida aunque no se adjunte, y con esto se borra.
    pub fn removable(&self) -> Option<CaptureId> {
        self.removable
    }
}

/// La ruta de una URI `file://` sin host, decodificada (espacios, tildes). Nada más vale.
pub fn portal_path(uri: &str) -> Result<PathBuf, &'static str> {
    let url = reqwest::Url::parse(uri).map_err(|_| "no es una URI")?;
    if url.scheme() != "file" || url.host().is_some() {
        return Err("no es una URI file:// local");
    }
    url.to_file_path().map_err(|()| "no es una ruta de archivo")
}

/// ¿Es `meta` + `head` la captura que se pidió en `since`? Es la pedida si es un archivo normal,
/// del usuario `uid`, con `mtime ≥ since` y la firma PNG; y se adjunta si además pesa ≤ 8 MiB.
pub fn check_capture(
    meta: &CaptureMeta,
    head: &[u8],
    uid: u32,
    since: SystemTime,
) -> Result<(), Rejected> {
    if !meta.is_file {
        return Err(Rejected::NotOurs("no es un archivo normal"));
    }
    if meta.uid != uid {
        return Err(Rejected::NotOurs("no es del usuario"));
    }
    if meta.mtime < since {
        return Err(Rejected::NotOurs("es anterior a la petición"));
    }
    if !head.starts_with(PNG_SIGNATURE) {
        return Err(Rejected::NotOurs("no es un PNG"));
    }
    if meta.len > MAX_CAPTURE {
        return Err(Rejected::Unusable("pesa más de 8 MiB"));
    }
    Ok(())
}

/// Lee entera la captura de `path` sin seguir enlaces, con los metadatos del mismo descriptor, y
/// la comprueba con [`check_capture`].
pub fn read_capture(path: &Path, uid: u32, since: SystemTime) -> Result<Capture, CaptureError> {
    let reject = |reason, removable| CaptureError { reason, removable };
    let unreadable = |e: io::Error| {
        tracing::warn!(path = ?path, error = %e, "captura: no se pudo leer");
        reject("no se pudo leer", None)
    };
    // `NOFOLLOW`: un enlace da `ELOOP` y su destino no se toca.
    let fd = rustix::fs::open(path, REOPEN.union(OFlags::NOFOLLOW), Mode::empty())
        .map_err(|e| unreadable(e.into()))?;
    let mut file = File::from(fd);
    let md = file.metadata().map_err(unreadable)?;
    let meta = CaptureMeta::of(&md);
    let id = CaptureId((md.dev(), md.ino()));
    if !meta.is_file {
        // Una FIFO o un dispositivo no se leen.
        return Err(reject("no es un archivo normal", None));
    }
    // Como mucho 8 MiB + 1: cabe en `usize` y en `u64`.
    let cap = usize::try_from(meta.len.min(MAX_CAPTURE) + 1).unwrap_or(0);
    let mut bytes = Vec::with_capacity(cap);
    (&mut file)
        .take(MAX_CAPTURE + 1)
        .read_to_end(&mut bytes)
        .map_err(unreadable)?;
    // Si creció tras el `fstat`, cuenta lo leído (como mucho 8 MiB + 1: cabe en `u64`).
    let read = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    let meta = CaptureMeta {
        len: meta.len.max(read),
        ..meta
    };
    match check_capture(&meta, &bytes, uid, since) {
        Ok(()) => Ok(Capture { bytes, id }),
        Err(Rejected::NotOurs(why)) => Err(reject(why, None)),
        Err(Rejected::Unusable(why)) => Err(reject(why, Some(id))),
    }
}

/// Borra `path` solo si sigue siendo el inodo de `id`. `Ok(false)`: ya es otro archivo y se deja.
// Entre el `lstat` y el `unlink` solo otro proceso del mismo usuario podría cambiarlo: Linux no
// borra por descriptor.
pub fn remove_capture(path: &Path, id: CaptureId) -> io::Result<bool> {
    let md = fs::symlink_metadata(path)?;
    if (md.dev(), md.ino()) != id.0 {
        return Ok(false);
    }
    fs::remove_file(path)?;
    Ok(true)
}

/// Lee la captura y borra el temporal si es la pedida (en un hilo bloqueante). Si no se puede
/// borrar, lo avisa: es un PNG de la pantalla que se queda en el disco.
fn read_and_remove(
    path: &Path,
    uid: u32,
    since: SystemTime,
    alerts: Option<&AlertStore>,
) -> Result<Capture, CaptureError> {
    let read = read_capture(path, uid, since);
    let id = match &read {
        Ok(capture) => Some(capture.id),
        Err(e) => e.removable,
    };
    let Some(id) = id else {
        if let Err(e) = &read {
            tracing::warn!(path = ?path, reason = e.reason, "captura: no es la pedida; no se borra");
        }
        return read;
    };
    match remove_capture(path, id) {
        Ok(true) => {}
        Ok(false) => tracing::warn!(path = ?path, "captura: el archivo cambió; no se borra"),
        Err(e) => {
            tracing::warn!(path = ?path, error = %e, "captura: no se pudo borrar");
            let folder = path.parent().unwrap_or(path).display().to_string();
            let text = format!("No pude borrar la captura de pantalla de {}", clip(&folder));
            match alerts {
                Some(alerts) => alerts.push(Level::Warn, &text),
                None => tracing::debug!("captura: sin almacén de avisos para «{text}»"),
            }
        }
    }
    read
}

/// La petición sigue en `request` tras soltarla el turno (cancelada o fuera de plazo): si llega
/// una captura, se lee y se borra, sin adjuntarla ni avisar de ella. `_busy` se suelta al acabar:
/// hasta entonces no se pide otra captura.
// shortcut: si el demonio se apaga en los 155 s de limpieza tardía, el PNG puede quedarse en ~/Imágenes; seguir la tarea con un TaskTracker si se ve en la práctica.
fn clean_late(
    mut request: JoinHandle<Result<String, PortalError>>,
    uid: u32,
    since: SystemTime,
    alerts: Option<Arc<AlertStore>>,
    busy: OwnedSemaphorePermit,
) {
    tokio::spawn(async move {
        let _busy = busy;
        let uri = match tokio::time::timeout(CLEANUP_LIMIT, &mut request).await {
            Ok(Ok(Ok(uri))) => uri,
            // Sin captura no hay nada que borrar.
            Ok(Ok(Err(e))) => return tracing::debug!(error = %e, "captura tardía: sin captura"),
            Ok(Err(e)) => return tracing::error!(error = %e, "captura tardía: falló la tarea"),
            Err(_) => {
                request.abort();
                return tracing::warn!("captura tardía: el portal no acabó; se suelta");
            }
        };
        let path = match portal_path(&uri) {
            Ok(path) => path,
            Err(why) => return tracing::warn!(uri = ?uri, why, "captura tardía: URI no válida"),
        };
        tracing::info!(path = ?path, "captura tardía: se borra sin adjuntarla");
        let job = move || read_and_remove(&path, uid, since, alerts.as_deref()).map(|_| ());
        match tokio::task::spawn_blocking(job).await {
            Ok(_) => {}
            Err(e) => tracing::error!(error = %e, "captura tardía: falló la tarea de borrado"),
        }
    });
}

/// Pide la captura a `portal`, la lee y borra el temporal. `Err`: lo que recibe el modelo.
/// `in_flight` (un permiso) es del ejecutor: como mucho una captura a la vez, con su limpieza.
pub(crate) async fn capture(
    portal: Option<&Arc<dyn ScreenshotPortal>>,
    alerts: Option<&Arc<AlertStore>>,
    in_flight: &Arc<Semaphore>,
    cancel: &CancellationToken,
) -> Result<Vec<u8>, ToolOutput> {
    let Some(portal) = portal else {
        tracing::warn!("captura: sin portal (sin bus de sesión)");
        return Err(done(Outcome::Error, NO_PORTAL));
    };
    if cancel.is_cancelled() {
        return Err(done(Outcome::Cancelled, NOT_TAKEN));
    }
    // Un portal colgado no apila diálogos de permiso ni tareas: la siguiente espera a que acabe.
    let Ok(busy) = Arc::clone(in_flight).try_acquire_owned() else {
        tracing::info!("captura: ya hay otra en vuelo");
        return Err(done(Outcome::NotExecuted, BUSY));
    };
    // Restar 2 s solo falla con el reloj en 1970: ahí la época es el único `since` posible.
    let since = SystemTime::now()
        .checked_sub(CLOCK_SLACK)
        .unwrap_or(UNIX_EPOCH);
    let uid = rustix::process::getuid().as_raw();
    // En su propia tarea: si el turno la suelta, sigue viva para borrar lo que deje (`clean_late`).
    let portal = Arc::clone(portal);
    let mut request = tokio::spawn(async move { portal.screenshot().await });
    let got = tokio::select! {
        biased;
        () = cancel.cancelled() => None,
        got = tokio::time::timeout(PORTAL_TIMEOUT, &mut request) => got.ok(),
    };
    let Some(got) = got else {
        let cancelled = cancel.is_cancelled();
        clean_late(request, uid, since, alerts.cloned(), busy);
        if cancelled {
            return Err(done(Outcome::Cancelled, NOT_TAKEN));
        }
        tracing::warn!("captura: el portal no contestó en 30 s");
        return Err(done(Outcome::Error, PORTAL_SLOW));
    };
    let uri = match got {
        Ok(Ok(uri)) => uri,
        Ok(Err(PortalError::Denied)) => return Err(done(Outcome::Error, DENIED)),
        Ok(Err(e)) => {
            tracing::warn!(error = %e, "captura: falló el portal");
            return Err(done(Outcome::Error, PORTAL_FAILED));
        }
        Err(e) => {
            tracing::error!(error = %e, "captura: falló la tarea del portal");
            return Err(done(Outcome::Error, PORTAL_FAILED));
        }
    };
    // D-13: la pantalla ya se capturó, aunque luego no se adjunte.
    match alerts {
        Some(alerts) => alerts.push(Level::Info, TAKEN_ALERT),
        None => tracing::debug!("captura: sin almacén de avisos"),
    }
    let path = portal_path(&uri).map_err(|why| {
        tracing::warn!(uri = ?uri, why, "captura: URI no válida");
        done(Outcome::Error, BAD_URI)
    })?;
    let alerts = alerts.cloned();
    // Sin `tools::blocking`: ya cancelado, ni lanzaría el hilo, y el temporal tiene que borrarse.
    let mut job =
        tokio::task::spawn_blocking(move || read_and_remove(&path, uid, since, alerts.as_deref()));
    let read = tokio::select! {
        biased;
        // El hilo sigue solo y borra el temporal.
        () = cancel.cancelled() => return Err(done(Outcome::Cancelled, NOT_TAKEN)),
        joined = &mut job => joined,
    };
    match read {
        Ok(Ok(capture)) => Ok(capture.bytes),
        Ok(Err(e)) => Err(done(
            Outcome::Error,
            format!("la captura no es válida ({}); no se adjuntó nada", e.reason),
        )),
        Err(e) => {
            tracing::error!(error = %e, "captura: falló la tarea de lectura");
            Err(done(Outcome::Error, CAPTURE_FAILED))
        }
    }
}

/// El portal real, sobre la conexión de sesión del demonio.
#[derive(Debug)]
pub struct DesktopPortal(pub Connection);

impl ScreenshotPortal for DesktopPortal {
    fn screenshot(&self) -> Pin<Box<dyn Future<Output = Result<String, PortalError>> + Send + '_>> {
        Box::pin(portal_screenshot(&self.0))
    }
}

/// Para que cada petición tenga su propio `handle_token` en la conexión.
static NEXT_TOKEN: AtomicU64 = AtomicU64::new(0);

/// El path de `Request` que tendrá la petición: el nombre único sin `:` y con `.` → `_`.
fn request_path(sender: &str, token: &str) -> String {
    let sender = sender.trim_start_matches(':').replace('.', "_");
    format!("{PORTAL_PATH}/request/{sender}/{token}")
}

/// La URI de la respuesta del portal: `1` es que no se concedió y `2`, otro final.
fn uri_of(response: u32, results: &HashMap<String, OwnedVariant>) -> Result<String, PortalError> {
    match response {
        0 => {}
        1 => return Err(PortalError::Denied),
        code => {
            return Err(PortalError::Failed(format!(
                "el portal terminó la petición con el código {code}"
            )));
        }
    }
    match results.get("uri").map(|v| &**v) {
        Some(Variant::Str(s)) => Ok(s.to_string()),
        other => Err(PortalError::Failed(format!(
            "respuesta sin `uri` de texto: {other:?}"
        ))),
    }
}

/// `Screenshot("", {handle_token, interactive: false})` y su `Request.Response`, a la que se
/// suscribe antes de llamar para no perderla.
async fn portal_screenshot(bus: &Connection) -> Result<String, PortalError> {
    let failed = |e: zbus::Error| PortalError::Failed(e.to_string());
    let sender = bus
        .unique_name()
        .ok_or_else(|| PortalError::Failed("la conexión no tiene nombre único".into()))?;
    let token = format!("dayana{}", NEXT_TOKEN.fetch_add(1, Ordering::Relaxed));
    let path = request_path(sender.as_str(), &token);
    let rule = MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender(PORTAL_BUS)
        .interface(REQUEST_IFACE)
        .member("Response")
        .path(path.as_str())
        .build()
        .map_err(failed)?;
    let mut responses = MessageStream::for_match_rule(rule, bus, None)
        .await
        .map_err(failed)?;
    let options = HashMap::from([
        ("handle_token", Variant::from(token.as_str())),
        ("interactive", Variant::from(false)),
    ]);
    let handle: OwnedObjectPath = bus
        .call_method(
            Some(PORTAL_BUS),
            PORTAL_PATH,
            Some(SCREENSHOT_IFACE),
            "Screenshot",
            &("", options),
        )
        .await
        .map_err(failed)?
        .body()
        .deserialize()
        .map_err(failed)?;
    // Un portal anterior a `handle_token` usa otro path: su respuesta nunca llegaría a la suscripción.
    if handle.as_str() != path {
        return Err(PortalError::Failed(format!(
            "el portal usó el path {handle}, no {path}"
        )));
    }
    let next = poll_fn(|cx| Pin::new(&mut responses).poll_next(cx));
    let Ok(msg) = tokio::time::timeout(REQUEST_LIFETIME, next).await else {
        // Nadie espera ya: que el portal cierre su diálogo, si lo hay. Su fallo no cambia nada.
        if let Err(e) = bus
            .call_method(
                Some(PORTAL_BUS),
                path.as_str(),
                Some(REQUEST_IFACE),
                "Close",
                &(),
            )
            .await
        {
            tracing::debug!(error = %e, "captura: no se pudo cerrar la petición del portal");
        }
        return Err(PortalError::Failed("el portal no contestó".into()));
    };
    let msg = msg
        .ok_or_else(|| PortalError::Failed("se cerró el flujo de respuestas".into()))?
        .map_err(failed)?;
    let (response, results): (u32, HashMap<String, OwnedVariant>) =
        msg.body().deserialize().map_err(failed)?;
    tracing::info!(response, "captura: el portal contestó");
    uri_of(response, &results)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_debug_of_a_capture_gives_only_its_length() {
        let capture = Capture {
            bytes: vec![0x89; 5],
            id: CaptureId((1, 2)),
        };
        assert_eq!(
            format!("{capture:?}"),
            "Capture { bytes: 5, id: CaptureId((1, 2)) }"
        );
    }

    fn ov(v: Variant<'_>) -> OwnedVariant {
        OwnedVariant::try_from(v).expect("valor sin descriptores de fichero")
    }

    #[test]
    fn request_path_follows_the_portal_rule() {
        assert_eq!(
            request_path(":1.42", "dayana7"),
            "/org/freedesktop/portal/desktop/request/1_42/dayana7"
        );
    }

    #[test]
    fn uri_of_takes_the_uri_only_when_granted() {
        let uri = "file:///home/u/Im%C3%A1genes/a.png";
        let results = HashMap::from([("uri".to_owned(), ov(Variant::from(uri)))]);
        assert_eq!(uri_of(0, &results).expect("concedida"), uri);
        assert!(matches!(uri_of(1, &results), Err(PortalError::Denied)));
        assert!(matches!(uri_of(2, &results), Err(PortalError::Failed(_))));
        let no_uri = HashMap::from([("uri".to_owned(), ov(Variant::from(7u32)))]);
        assert!(matches!(uri_of(0, &no_uri), Err(PortalError::Failed(_))));
        assert!(matches!(
            uri_of(0, &HashMap::new()),
            Err(PortalError::Failed(_))
        ));
    }
}
