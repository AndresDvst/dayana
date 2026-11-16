//! Drive (MC-03, MC-04 y MC-07, RF-07.17, ADR-50 a ADR-52): listar, subir, bajar (o exportar a PDF),
//! renombrar, mover, mandar a la papelera y compartir con el permiso `drive` (todo el Drive del
//! usuario: la barrera es la política de Dayana, no Google).
//! La cuenta, el *token* y los errores son de [`GoogleAuth`] (MB-10a). Lo que se sube o se baja
//! sale de la acción ya autorizada; el disco lo tocan `tools::fs::read_upload` y
//! `tools::fs::create_download_off`, con las mismas comprobaciones de ruta que `fs`.

use std::fmt;
use std::io::{ErrorKind, Write};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use reqwest::header::LOCATION;
use reqwest::{StatusCode, Url};
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use dayana_common::db::Outcome;
use dayana_common::{is_unsafe_char, truncate_chars};

use crate::exec::ToolOutput;
use crate::google::{GoogleAuth, GoogleError, read_capped};
use crate::policy::Authorized;
use crate::tools::fs::{
    NewDownload, PrepareError, check_download_off, create_download_off, read_upload,
};
use crate::tools::media::clean_field;
use crate::tools::{Action, CANCELLED, DriveAction, DriveId, DrivePlan, Halted, blocking, done};

/// Base de la API de Drive, sin barra final.
pub const API_BASE: &str = "https://www.googleapis.com/drive/v3";
/// Inicio de la subida reanudable; la `Location` que devuelve debe ser de este mismo origen y su ruta
/// empezar por `/upload/` (V-6).
pub const UPLOAD_BASE: &str =
    "https://www.googleapis.com/upload/drive/v3/files?uploadType=resumable";

/// Principio fijo de todo texto que dice que el archivo puede haber subido: el registro lo marca con
/// [`MOTIVE_UNKNOWN`].
pub const UNKNOWN_UPLOADED: &str = "no se sabe si se subió el archivo";
/// El `motivo` de `actions.detail_json` cuando no se sabe si el archivo se subió.
pub const MOTIVE_UNKNOWN: &str = "no_se_sabe_si_se_subio";

/// Principio fijo de todo texto que dice que un renombrado, la papelera o un permiso pueden haberse
/// aplicado (MC-04); el registro lo marca con [`MOTIVE_UNKNOWN_APPLIED`].
pub const UNKNOWN_APPLIED: &str = "no se sabe si se aplicó";
/// El `motivo` de `actions.detail_json` cuando no se sabe si se aplicó (MC-04).
pub const MOTIVE_UNKNOWN_APPLIED: &str = "no_se_sabe_si_se_aplico";

/// Un tipo propio de Google que no se exporta (carpeta, formulario, atajo, sitio) o un 403
/// `fileNotDownloadable`: texto fijo, sin nada del cuerpo.
pub const NOT_DOWNLOADABLE: &str = "ese archivo de Google (una carpeta, un formulario, un atajo o un sitio) no se puede bajar ni exportar a PDF; no se bajó";

/// Plazo de una petición que lleva o trae el archivo (desvío de ADR-52: sin cliente aparte).
const TRANSFER_TIMEOUT: Duration = Duration::from_secs(300);
/// Lo más que se baja (ADR-52).
const MAX_DOWNLOAD: u64 = 100 * 1024 * 1024;
const DOWNLOAD_TOO_BIG: &str = "el archivo pasa de 100 MiB";
/// Lo más que se guarda de una exportación a PDF (MC-07); Google corta en 10 MB.
const MAX_EXPORT: u64 = 10 * 1024 * 1024;
const EXPORT_TOO_BIG: &str = "el PDF exportado pasa de 10 MiB";
/// Un 403 `exportSizeLimitExceeded`: texto fijo, sin nada del cuerpo.
const EXPORT_LIMIT: &str =
    "el documento pasa del límite de 10 MB que pone Google para exportar a PDF; no se bajó";
/// Tope de la respuesta de `files.list`.
const MAX_LIST_REPLY: usize = 256 * 1024;
/// Tope de la respuesta del PUT de la subida.
const MAX_UPLOAD_REPLY: usize = 64 * 1024;
/// Tope de la respuesta de la consulta de un archivo (MC-04).
const MAX_META_REPLY: usize = 256 * 1024;
/// Lo que lee la preparación con red de MC-04.
const META_FIELDS: &str = "id,name,mimeType,size,owners(emailAddress),parents";
/// Un 404: con `drive` puede ser un id que no existe o uno al que el usuario no tiene acceso.
const NOT_FOUND: &str = "ese archivo de Drive no existe o no tienes acceso; no se ejecutó";
/// `move` de un archivo sin carpetas visibles (uno que solo le compartieron al usuario).
const NOT_IN_DRIVE: &str = "este archivo no está en tu Drive (te lo compartieron), así que no se puede mover; no se ejecutó";
/// Lo que se pide a `files.list`.
const LIST_FIELDS: &str = "nextPageToken,files(id,name,mimeType,size,modifiedTime,ownedByMe,owners(displayName,emailAddress))";
/// Tope del dueño que se enseña en la lista: lo escribe un tercero.
const MAX_OWNER_CHARS: usize = 40;
const LEFT_REMOVED: &str = "se quitó el archivo a medias";
const LEFT_BEHIND: &str = "quedó un archivo a medias en el destino";

/// ¿Dice `out` de la herramienta `drive` que el archivo puede haberse subido?
pub fn upload_unknown(out: &ToolOutput) -> bool {
    matches!(out.outcome, Outcome::Error | Outcome::Cancelled)
        && out.content.starts_with(UNKNOWN_UPLOADED)
}

/// ¿Dice `out` de la herramienta `drive` que un renombrado, la papelera o un permiso pueden haberse
/// aplicado (MC-04)?
// shortcut: el «quizá aplicado» va en el prefijo del texto, no en el tipo; pasar a un campo de `ToolOutput` cuando se toque Gmail o la subida
pub fn applied_unknown(out: &ToolOutput) -> bool {
    matches!(out.outcome, Outcome::Error | Outcome::Cancelled)
        && out.content.starts_with(UNKNOWN_APPLIED)
}

/// Cliente de Drive sobre la cuenta de Google.
pub struct Drive {
    auth: Arc<GoogleAuth>,
    api_base: String,
    upload_base: String,
}

impl fmt::Debug for Drive {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Drive")
            .field("api_base", &self.api_base)
            .field("upload_base", &self.upload_base)
            .finish_non_exhaustive()
    }
}

impl Drive {
    /// `api_base` y `upload_base` son [`API_BASE`] y [`UPLOAD_BASE`] en producción.
    pub fn new(auth: Arc<GoogleAuth>, api_base: String, upload_base: String) -> Drive {
        Drive {
            auth,
            api_base,
            upload_base,
        }
    }

    /// La cuenta que usa: la misma que Calendar y Gmail.
    pub fn auth(&self) -> &Arc<GoogleAuth> {
        &self.auth
    }

    /// Ejecuta la acción `drive` ya autorizada.
    pub async fn run(&self, a: &Authorized, cancel: &CancellationToken) -> ToolOutput {
        let Action::Drive(action) = a.action() else {
            tracing::error!(
                action = a.action().kind(),
                "drive: la acción no es de Drive"
            );
            return done(
                Outcome::NotExecuted,
                "no es una acción de Drive; no se ejecutó",
            );
        };
        // Antes de empezar no salió nada.
        if cancel.is_cancelled() {
            return done(Outcome::Cancelled, CANCELLED);
        }
        match action {
            DriveAction::List { query, folder_id } => tokio::select! {
                biased;
                () = cancel.cancelled() => done(Outcome::Cancelled, CANCELLED),
                out = self.list(query.as_deref(), folder_id.as_ref()) => out,
            },
            DriveAction::Upload { .. } => self.upload(a, cancel).await.output(),
            // shortcut: un `move` limpio es `Allow` y no se prepara (RF-05.12): lee aquí sus carpetas y el registro no guarda las de origen; prepararlo también si se pide poder deshacerlo
            DriveAction::Move { id, to, plan: None } => {
                let plan = tokio::select! {
                    biased;
                    () = cancel.cancelled() => return done(Outcome::Cancelled, "cancelado; no se aplicó"),
                    plan = self.meta(id) => plan,
                };
                match plan {
                    Ok(plan) => {
                        let ready = DriveAction::Move {
                            id: id.clone(),
                            to: to.clone(),
                            plan: Some(plan),
                        };
                        self.change(&ready, cancel).await
                    }
                    Err(PrepareError::Forbidden(why)) => done(Outcome::Error, why),
                    Err(PrepareError::Refused(text) | PrepareError::Failed(text)) => {
                        done(Outcome::Error, text)
                    }
                }
            }
            DriveAction::Rename { .. }
            | DriveAction::Move { .. }
            | DriveAction::Trash { .. }
            | DriveAction::Share { .. } => self.change(action, cancel).await,
            DriveAction::Download { id, path, plan } => {
                match self.download(a, id, path, plan.as_ref(), cancel).await {
                    Ok(out) | Err(out) => out,
                }
            }
        }
    }

    /// Preparación con red de MC-04: para una acción de `drive` con `id` pide nombre, tipo, tamaño y
    /// dueño y los guarda en su plan; el resto pasa igual. Solo lee: nada cambia antes del «sí».
    pub async fn prepare(
        &self,
        action: Action,
        cancel: &CancellationToken,
    ) -> Result<Action, PrepareError> {
        let Action::Drive(mut d) = action else {
            return Ok(action);
        };
        let is_move = matches!(d, DriveAction::Move { .. });
        let (id, slot) = match &mut d {
            DriveAction::Download { id, plan, .. }
            | DriveAction::Rename { id, plan, .. }
            | DriveAction::Move { id, plan, .. }
            | DriveAction::Trash { id, plan }
            | DriveAction::Share { id, plan, .. } => (id.clone(), plan),
            DriveAction::List { .. } | DriveAction::Upload { .. } => return Ok(Action::Drive(d)),
        };
        let plan = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(PrepareError::Failed(CANCELLED.to_owned())),
            plan = self.meta(&id) => plan?,
        };
        // Sin carpeta visible no hay de dónde quitarlo: ni se pregunta (MC-07, decisión 5).
        if is_move && plan.parents().is_empty() {
            return Err(PrepareError::Refused(NOT_IN_DRIVE.to_owned()));
        }
        *slot = Some(plan);
        Ok(Action::Drive(d))
    }

    /// GET `files/{id}?fields=…`: un 404 es «no existe o no tienes acceso»; el resto, un fallo sin
    /// nada del cuerpo de Google.
    async fn meta(&self, id: &DriveId) -> Result<DrivePlan, PrepareError> {
        let mut url = self
            .file_url(id)
            .map_err(|out| PrepareError::Failed(out.content))?;
        url.query_pairs_mut().append_pair("fields", META_FIELDS);
        let got = async {
            let mut resp = self.auth.get_authed(&url).await?;
            let bytes = read_capped(&mut resp, MAX_META_REPLY)
                .await?
                .ok_or(GoogleError::Invalid("respuesta de Drive demasiado grande"))?;
            // El error de serde cita el texto: se cambia por uno fijo.
            serde_json::from_slice::<Meta>(&bytes)
                .map_err(|_| GoogleError::Invalid("respuesta de Drive"))
        };
        match got.await {
            Ok(m) => {
                let owner = m.owners.iter().find_map(|o| o.email_address.as_deref());
                // Solo se enseña: un tamaño que no es un número sale como desconocido (`.ok()`).
                let size = m.size.as_deref().and_then(|s| s.parse::<u64>().ok());
                if m.size.is_some() && size.is_none() {
                    tracing::warn!(
                        "drive: el tamaño del archivo no es un número; sale como desconocido"
                    );
                }
                // Una carpeta con otra forma no se usa: iría en la consulta del PATCH de `move`.
                let parents: Vec<DriveId> = m
                    .parents
                    .iter()
                    .filter_map(|p| DriveId::try_from(p.as_str()).ok())
                    .collect();
                if parents.len() != m.parents.len() {
                    tracing::warn!("drive: Google dio una carpeta con un id raro; no se usa");
                }
                Ok(
                    DrivePlan::new(id.clone(), &m.name, m.mime_type.as_deref(), size, owner)
                        .with_parents(parents),
                )
            }
            Err(e) => {
                log_status("preparar", &e);
                Err(match e {
                    GoogleError::Status { code: 404, .. } => {
                        PrepareError::Refused(NOT_FOUND.to_owned())
                    }
                    e => PrepareError::Failed(format!(
                        "No pude consultar el archivo en Drive: {e}; no se ejecutó"
                    )),
                })
            }
        }
    }

    /// `rename` (PATCH `{name}`), `move` (PATCH `{}` con `addParents` y `removeParents`), `trash`
    /// (PATCH `{trashed: true}`, nunca DELETE) y `share` (POST `permissions` con `type=user`). Lo
    /// enviado es lo que se aprobó: sale de la acción. `move`, `trash` y `share` necesitan el plan de
    /// su archivo (las carpetas de origen o lo que vio el usuario).
    // shortcut: el nombre puede cambiar entre la preparación y la orden; Drive no ofrece If-Match, mejorar si hace falta
    // shortcut: si el demonio muere durante el PATCH o el POST no queda fila en el registro (como Gmail y la subida); mejorar con una fila previa «en_curso» para las acciones externas irreversibles
    async fn change(&self, d: &DriveAction, cancel: &CancellationToken) -> ToolOutput {
        let not_prepared = || {
            tracing::error!("drive: un cambio sin el plan de su archivo");
            done(Outcome::NotExecuted, "no preparado; no se ejecutó")
        };
        let (id, ok, body) = match d {
            // shortcut: un rename limpio es `Allow` y no se prepara (RF-05.12), así que el registro no guarda el nombre anterior; prepararlo también si se pide poder deshacerlo
            DriveAction::Rename { id, name, plan } => {
                if plan.as_ref().is_some_and(|p| p.id() != id) {
                    return not_prepared();
                }
                (
                    id,
                    format!("Renombrado a \"{}\" (id {id})", clean_field(name)),
                    serde_json::json!({ "name": name }),
                )
            }
            DriveAction::Move { id, to, plan } => {
                let Some(plan) = plan.as_ref().filter(|p| p.id() == id) else {
                    return not_prepared();
                };
                if plan.parents().is_empty() {
                    return done(Outcome::Error, NOT_IN_DRIVE);
                }
                (
                    id,
                    format!("Movido \"{}\" a la carpeta {to} (id {id})", plan.name()),
                    serde_json::json!({}),
                )
            }
            DriveAction::Trash { id, plan } => {
                let Some(plan) = plan.as_ref().filter(|p| p.id() == id) else {
                    return not_prepared();
                };
                (
                    id,
                    format!("En la papelera: {} (id {id})", plan.name()),
                    serde_json::json!({ "trashed": true }),
                )
            }
            DriveAction::Share {
                id,
                email,
                role,
                plan,
            } => {
                if !plan.as_ref().is_some_and(|p| p.id() == id) {
                    return not_prepared();
                }
                (
                    id,
                    format!("Compartido con {email} como {}", role.word()),
                    serde_json::json!({ "type": "user", "role": role.api(), "emailAddress": email }),
                )
            }
            DriveAction::List { .. }
            | DriveAction::Upload { .. }
            | DriveAction::Download { .. } => {
                tracing::error!("drive: `change` con una acción que no cambia nada");
                return done(
                    Outcome::NotExecuted,
                    "no es un cambio de Drive; no se ejecutó",
                );
            }
        };
        let mut url = match self.file_url(id) {
            Ok(url) => url,
            Err(out) => return out,
        };
        let share = matches!(d, DriveAction::Share { .. });
        if share {
            match url.path_segments_mut() {
                Ok(mut segments) => {
                    segments.push("permissions");
                }
                Err(()) => return done(Outcome::Error, "la dirección de Drive no es válida"),
            }
        }
        // Solo cambian las carpetas: ids ya validados, y se quitan todas las de origen.
        if let DriveAction::Move {
            to, plan: Some(p), ..
        } = d
        {
            let from: Vec<&str> = p.parents().iter().map(DriveId::as_str).collect();
            url.query_pairs_mut()
                .append_pair("addParents", to.as_str())
                .append_pair("removeParents", &from.join(","));
        }
        let sent = async {
            if share {
                self.auth.post_json_authed(&url, &body).await
            } else {
                self.auth.patch_json_authed(&url, &body).await
            }
        };
        // Con la petición en marcha, un «para» no sabe si Google ya la aplicó.
        let unknown = |outcome, why: &str| {
            done(
                outcome,
                format!("{UNKNOWN_APPLIED} ({why}); compruébalo en Drive antes de repetirlo"),
            )
        };
        // Ya cancelado: no sale nada, así que se sabe que no se aplicó.
        if cancel.is_cancelled() {
            return done(Outcome::Cancelled, "cancelado; no se aplicó");
        }
        let sent = tokio::select! {
            biased;
            () = cancel.cancelled() => return unknown(Outcome::Cancelled, "se canceló a mitad"),
            sent = sent => sent,
        };
        let e = match sent {
            // `authed` solo deja pasar un 2xx: ya está hecho.
            Ok(_) => return done(Outcome::Ok, ok),
            Err(e) => e,
        };
        log_status("cambiar", &e);
        match e {
            // Un corte, un plazo, un 408 o un 5xx con la conexión abierta: quizá se aplicó. El 401
            // ya lo reintentó `authed`; nada más se repite.
            // shortcut: un fallo al renovar el token también sale como «no se sabe» aunque no salió nada (seguro, pero impreciso); distinguir en `GoogleError` el error previo al envío
            GoogleError::Network(_) => unknown(Outcome::Error, &e.to_string()),
            GoogleError::Status { code, .. } if code == 408 || code >= 500 => {
                unknown(Outcome::Error, &e.to_string())
            }
            GoogleError::Status { code: 404, .. } => done(Outcome::Error, NOT_FOUND),
            e => done(
                Outcome::Error,
                format!("No pude hacerlo en Drive: {e}; no se aplicó"),
            ),
        }
    }

    fn files_url(&self) -> Result<Url, ToolOutput> {
        Url::parse(&format!("{}/files", self.api_base)).map_err(|_| {
            tracing::error!("drive: la URL de la API no es válida");
            done(Outcome::Error, "la dirección de Drive no es válida")
        })
    }

    /// `files/{id}`. `id` ya cumple su patrón (`DriveId`): un solo segmento, sin `/`, `?` ni `%`.
    fn file_url(&self, id: &DriveId) -> Result<Url, ToolOutput> {
        let mut url = self.files_url()?;
        url.path_segments_mut()
            .map_err(|()| done(Outcome::Error, "la dirección de Drive no es válida"))?
            .push(id.as_str());
        Ok(url)
    }

    async fn list(&self, query: Option<&str>, folder_id: Option<&DriveId>) -> ToolOutput {
        let mut url = match self.files_url() {
            Ok(url) => url,
            Err(out) => return out,
        };
        url.query_pairs_mut()
            .append_pair("q", &list_query(query, folder_id))
            .append_pair("pageSize", "25")
            .append_pair("orderBy", "modifiedTime desc")
            .append_pair("fields", LIST_FIELDS);
        let page = async {
            let mut resp = self.auth.get_authed(&url).await?;
            let bytes = read_capped(&mut resp, MAX_LIST_REPLY)
                .await?
                .ok_or(GoogleError::Invalid("respuesta de Drive demasiado grande"))?;
            // El error de serde cita el texto: se cambia por uno fijo.
            serde_json::from_slice::<Page>(&bytes)
                .map_err(|_| GoogleError::Invalid("respuesta de Drive"))
        };
        match page.await {
            Ok(page) => done(Outcome::Ok, format_page(&page)),
            Err(e) => done(Outcome::Error, format!("No pude listar Drive: {e}")),
        }
    }

    /// Sesión reanudable (POST) y un solo PUT con los bytes del archivo aprobado (V-6).
    async fn upload(&self, a: &Authorized, cancel: &CancellationToken) -> UploadEnd {
        let data = match read_upload(a, cancel).await {
            Ok(data) => data,
            Err(out) => return UploadEnd::NotSent(out.outcome, out.content),
        };
        let Action::Drive(DriveAction::Upload {
            plan: Some(plan),
            folder,
            ..
        }) = a.action()
        else {
            // `read_upload` ya lo exige; aquí solo se saca el nombre.
            return not_sent(Outcome::Error, "no preparado; no se subió nada");
        };
        let name = file_name(plan.real());
        let Ok(init) = Url::parse(&self.upload_base) else {
            tracing::error!("drive: la URL de subida no es válida");
            return not_sent(
                Outcome::Error,
                "la dirección de subida de Drive no es válida",
            );
        };
        let body = match folder {
            Some(folder) => serde_json::json!({ "name": name, "parents": [folder.as_str()] }),
            None => serde_json::json!({ "name": name }),
        };
        // Hasta el PUT no viaja el contenido: un fallo o un «para» aquí no subió nada.
        let session = tokio::select! {
            biased;
            () = cancel.cancelled() => return not_sent(Outcome::Cancelled, "cancelado; no se subió nada"),
            session = self.auth.post_json_authed(&init, &body) => session,
        };
        let session = match session {
            Ok(session) => session,
            Err(e) => {
                return not_sent(
                    Outcome::Error,
                    &format!("No pude subir el archivo a Drive: {e}"),
                );
            }
        };
        // Sin una `Location` legible y del mismo origen no se sigue nada; el motivo exacto da igual
        // (`.ok()`), porque el PUT no se hace en ningún caso.
        let location = session
            .headers()
            .get(LOCATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| Url::parse(v).ok())
            .filter(|loc| same_upload_origin(loc, &init));
        let Some(location) = location else {
            tracing::warn!("drive: la sesión de subida llega sin una `Location` de Google");
            return not_sent(
                Outcome::Error,
                "Drive no dio una dirección de subida válida; no se subió nada",
            );
        };
        let put = tokio::select! {
            biased;
            () = cancel.cancelled() => return UploadEnd::Unknown(Outcome::Cancelled, "se canceló a mitad".to_owned()),
            put = self.auth.put_authed(&location, data, TRANSFER_TIMEOUT) => put,
        };
        let mut resp = match put {
            Ok(resp) => resp,
            Err(e) => return put_failed(e),
        };
        let unknown = |why: &str| UploadEnd::Unknown(Outcome::Error, why.to_owned());
        // Con un 2xx el archivo puede estar ya en Drive: si la respuesta no se entiende, no se
        // repite a ciegas.
        if !matches!(resp.status().as_u16(), 200 | 201) {
            return unknown("Drive respondió con un estado inesperado");
        }
        let bytes = match read_capped(&mut resp, MAX_UPLOAD_REPLY).await {
            Ok(Some(bytes)) => bytes,
            Ok(None) => return unknown("respuesta de Drive demasiado grande"),
            Err(e) => return unknown(&e.to_string()),
        };
        let Ok(reply) = serde_json::from_slice::<Uploaded>(&bytes) else {
            return unknown("respuesta de Drive sin id");
        };
        match DriveId::try_from(reply.id.as_str()) {
            Ok(id) => UploadEnd::Uploaded { name, id },
            Err(()) => unknown("id de Drive con una forma rara"),
        }
    }

    /// GET `alt=media` (o `export` a PDF si el plan dice que es un documento de Google, MC-07) por
    /// trozos a un archivo nuevo; si no acaba entero, se quita ese archivo.
    async fn download(
        &self,
        a: &Authorized,
        id: &DriveId,
        path: &Path,
        plan: Option<&DrivePlan>,
        cancel: &CancellationToken,
    ) -> Result<ToolOutput, ToolOutput> {
        // Antes de pedir nada a Google: un destino que no vale no gasta la descarga (SEC-BAJO).
        check_download_off(a, path, cancel).await?;
        let plan = plan.filter(|p| p.id() == id);
        let export = plan.is_some_and(DrivePlan::exports_to_pdf);
        if !export && plan.is_some_and(DrivePlan::is_google_type) {
            return Err(done(Outcome::Error, NOT_DOWNLOADABLE));
        }
        let (max, too_big) = if export {
            (MAX_EXPORT, EXPORT_TOO_BIG)
        } else {
            (MAX_DOWNLOAD, DOWNLOAD_TOO_BIG)
        };
        let mut url = self.file_url(id)?;
        if export {
            url.path_segments_mut()
                .map_err(|()| done(Outcome::Error, "la dirección de Drive no es válida"))?
                .push("export");
            url.query_pairs_mut()
                .append_pair("mimeType", "application/pdf");
        } else {
            url.query_pairs_mut().append_pair("alt", "media");
        }
        let got = tokio::select! {
            biased;
            () = cancel.cancelled() => {
                return Err(done(Outcome::Cancelled, "cancelado; no se bajó nada"));
            }
            got = self.auth.get_authed_for(&url, TRANSFER_TIMEOUT) => got,
        };
        let mut resp = got.map_err(|e| match e {
            GoogleError::Status {
                code: 403,
                reason: Some(r),
            } if r == "fileNotDownloadable" => done(Outcome::Error, NOT_DOWNLOADABLE),
            GoogleError::Status {
                code: 403,
                reason: Some(r),
            } if r == "exportSizeLimitExceeded" => done(Outcome::Error, EXPORT_LIMIT),
            e => done(
                Outcome::Error,
                format!("No pude bajar el archivo de Drive: {e}"),
            ),
        })?;
        // `alt=media` y `export` contestan 200 con el archivo; otro 2xx no se sabe qué trae.
        if resp.status() != StatusCode::OK {
            return Err(done(
                Outcome::Error,
                "Drive respondió con un estado inesperado; no se bajó",
            ));
        }
        // Antes de crear nada: lo declarado ya pasa del tope.
        if resp.content_length().is_some_and(|n| n > max) {
            return Err(done(Outcome::Error, format!("{too_big}; no se bajó")));
        }
        let new = create_download_off(a, path, cancel).await?;
        let file = new.file().try_clone().map(Arc::new).map_err(|e| {
            tracing::warn!(?path, error = %e, "drive: no se pudo preparar el archivo nuevo");
            (Outcome::Error, "no se pudo escribir el archivo")
        });
        let filled = match file {
            Ok(file) => fill(&mut resp, file, cancel, (max, too_big)).await,
            Err(halt) => Err(halt),
        };
        match filled {
            Ok(total) => {
                new.keep();
                Ok(done(
                    Outcome::Ok,
                    format!("Bajado a {} ({total} bytes)", path.display()),
                ))
            }
            Err((outcome, why)) => Err(done(
                outcome,
                format!("{why}; {}", remove_partial(new).await),
            )),
        }
    }
}

/// Deja en el registro el código y la razón de un estado de error de Google; nunca el cuerpo.
fn log_status(step: &str, e: &GoogleError) {
    if let GoogleError::Status { code, reason } = e {
        tracing::warn!(
            code,
            reason = reason.as_deref().unwrap_or("-"),
            "drive: Google respondió con un error al {step}"
        );
    }
}

/// Cómo acabó una subida; [`UploadEnd::output`] es el único sitio que la convierte en lo que lee el
/// modelo, con el prefijo fijo de «no se sabe» que mira el registro.
enum UploadEnd {
    Uploaded {
        name: String,
        id: DriveId,
    },
    /// El contenido no salió (`Error` o `Cancelled`), con su texto.
    NotSent(Outcome, String),
    /// El contenido pudo llegar: no se repite a ciegas.
    Unknown(Outcome, String),
}

impl UploadEnd {
    fn output(self) -> ToolOutput {
        match self {
            UploadEnd::Uploaded { name, id } => done(
                Outcome::Ok,
                format!("Subido como \"{}\" (id {id})", clean_field(&name)),
            ),
            UploadEnd::NotSent(outcome, why) => done(outcome, why),
            UploadEnd::Unknown(outcome, why) => done(
                outcome,
                format!(
                    "{UNKNOWN_UPLOADED} ({why}); compruébalo en Drive antes de volver a subirlo"
                ),
            ),
        }
    }
}

fn not_sent(outcome: Outcome, why: &str) -> UploadEnd {
    UploadEnd::NotSent(outcome, why.to_owned())
}

/// Un PUT que falló: sin conexión no salió nada; un corte, un plazo o un 5xx con la conexión
/// abierta, quizá sí. El 401 ya lo reintentó `put_authed`.
fn put_failed(e: GoogleError) -> UploadEnd {
    match e {
        GoogleError::Network(_) => UploadEnd::Unknown(Outcome::Error, e.to_string()),
        GoogleError::Status { code, .. } if code >= 500 => {
            UploadEnd::Unknown(Outcome::Error, e.to_string())
        }
        e => not_sent(
            Outcome::Error,
            &format!("No pude subir el archivo a Drive: {e}"),
        ),
    }
}

/// Escribe el cuerpo en `file` trozo a trozo, con el tope (`cap`: bytes y texto) y mirando `cancel`
/// entre uno y otro.
async fn fill(
    resp: &mut reqwest::Response,
    file: Arc<std::fs::File>,
    cancel: &CancellationToken,
    (max, too_big): (u64, &'static str),
) -> Result<u64, (Outcome, &'static str)> {
    let mut total: u64 = 0;
    loop {
        let next = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err((Outcome::Cancelled, "cancelado")),
            next = resp.chunk() => next,
        };
        let chunk = match next {
            Ok(Some(chunk)) => chunk,
            Ok(None) => return Ok(total),
            Err(e) => {
                let why = if e.is_timeout() {
                    "se agotó el tiempo de la bajada"
                } else {
                    "se cortó la bajada"
                };
                tracing::warn!(error = %e, "drive: {why}");
                return Err((Outcome::Error, why));
            }
        };
        total += chunk.len() as u64;
        if total > max {
            return Err((Outcome::Error, too_big));
        }
        let file = Arc::clone(&file);
        // shortcut: un `spawn_blocking` por trozo (tokio sin la feature `fs`); juntar trozos si una bajada de 100 MiB se nota lenta
        let wrote = blocking(move || (&*file).write_all(&chunk), cancel, Duration::ZERO).await;
        match wrote {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                tracing::warn!(error = %e, "drive: no se pudo escribir la bajada");
                let why = if e.kind() == ErrorKind::StorageFull {
                    "no queda espacio en el disco"
                } else {
                    "no se pudo escribir el archivo"
                };
                return Err((Outcome::Error, why));
            }
            Err(Halted::Cancelled) => return Err((Outcome::Cancelled, "cancelado")),
            Err(Halted::Failed(e)) => {
                tracing::error!("drive: falló la tarea de disco: {e}");
                return Err((Outcome::Error, "no se pudo escribir el archivo"));
            }
        }
    }
}

/// Quita el archivo a medias (solo si sigue siendo el creado) y dice qué pasó.
async fn remove_partial(new: NewDownload) -> &'static str {
    // Sin cancelación: ya se canceló o falló, y quitarlo es lo que evita dejar basura.
    match blocking(
        move || new.remove(),
        &CancellationToken::new(),
        Duration::ZERO,
    )
    .await
    {
        Ok(true) => LEFT_REMOVED,
        Ok(false) => LEFT_BEHIND,
        Err(e) => {
            tracing::error!(fallo = ?e, "drive: no se pudo quitar el archivo a medias");
            LEFT_BEHIND
        }
    }
}

/// `q` de `files.list`, armado aquí: el texto del modelo va entre comillas simples con `\` y `'`
/// escapadas; `folder_id` ya cumple su patrón.
fn list_query(query: Option<&str>, folder_id: Option<&DriveId>) -> String {
    let mut parts = Vec::new();
    if let Some(q) = query {
        let q = q.replace('\\', "\\\\").replace('\'', "\\'");
        parts.push(format!("name contains '{q}'"));
    }
    parts.push("trashed=false".to_owned());
    if let Some(folder) = folder_id {
        parts.push(format!("'{folder}' in parents"));
    }
    parts.join(" and ")
}

/// La sesión de subida va al mismo origen (esquema, *host* y puerto) que `upload_base`, a una ruta
/// `/upload/…` y sin credenciales en la URL: nunca se sigue otro destino (V-6).
fn same_upload_origin(loc: &Url, base: &Url) -> bool {
    loc.scheme() == base.scheme()
        && loc.host_str() == base.host_str()
        && loc.port_or_known_default() == base.port_or_known_default()
        && loc.username().is_empty()
        && loc.password().is_none()
        && loc.path().starts_with("/upload/")
}

/// El nombre con que se sube: el último componente de la ruta real. Un archivo normal siempre lo
/// tiene; «archivo» solo cubriría una ruta real `/`, que nunca es un archivo normal.
fn file_name(real: &Path) -> String {
    real.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "archivo".to_owned())
}

/// Lo único que se lee de la respuesta del PUT.
#[derive(Deserialize)]
struct Uploaded {
    id: String,
}

/// Lo que se lee de `files/{id}` al preparar (MC-04). Sin `name` no se entiende.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Meta {
    name: String,
    mime_type: Option<String>,
    size: Option<String>,
    #[serde(default)]
    owners: Vec<Owner>,
    #[serde(default)]
    parents: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Owner {
    display_name: Option<String>,
    email_address: Option<String>,
}

/// Sin `files` en un 200 no es «no hay archivos»: es una respuesta que no se entiende.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Page {
    files: Vec<FileMeta>,
    next_page_token: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FileMeta {
    id: Option<String>,
    name: Option<String>,
    mime_type: Option<String>,
    size: Option<String>,
    modified_time: Option<String>,
    owned_by_me: Option<bool>,
    owners: Option<Vec<Owner>>,
}

/// «tuyo», «de <nombre o correo del primer dueño>», «de otro» o «-» si Drive no lo dice. El nombre
/// lo escribe un tercero: sin control, bidi ni ancho cero y con [`MAX_OWNER_CHARS`] como mucho.
fn owner_text(f: &FileMeta) -> String {
    match f.owned_by_me {
        Some(true) => "tuyo".to_owned(),
        None => "-".to_owned(),
        Some(false) => {
            let first = f.owners.as_deref().and_then(<[Owner]>::first);
            let shown = first.and_then(|o| {
                [&o.display_name, &o.email_address]
                    .into_iter()
                    .filter_map(|v| v.as_deref())
                    .map(|v| {
                        truncate_chars(v.chars().filter(|c| !is_unsafe_char(*c)), MAX_OWNER_CHARS)
                    })
                    .find(|v| !v.trim().is_empty())
            });
            shown.map_or_else(|| "de otro".to_owned(), |who| format!("de {who}"))
        }
    }
}

/// Una línea por archivo (`id · nombre · tipo · tamaño · fecha · dueño`), sin control ni bidi; los
/// ids con otra forma se descartan y se cuentan. El token de la página siguiente no se sigue: solo
/// se avisa.
fn format_page(page: &Page) -> String {
    let mut ignored = 0;
    let mut lines: Vec<String> = Vec::new();
    for f in &page.files {
        // Un id ausente o raro no se enseña: solo se cuenta (`.ok()`).
        let Some(id) = f.id.as_deref().and_then(|id| DriveId::try_from(id).ok()) else {
            ignored += 1;
            continue;
        };
        let field = |v: &Option<String>| v.as_deref().map_or_else(|| "-".to_owned(), clean_field);
        // Solo se enseña: un tamaño que no es un número sale como «-» (`.ok()`).
        let size = f
            .size
            .as_deref()
            .and_then(|s| s.parse::<u64>().ok())
            .map_or_else(|| "-".to_owned(), |n| format!("{n} bytes"));
        let owner = owner_text(f);
        lines.push(format!(
            "{id} · {} · {} · {size} · {} · {owner}",
            field(&f.name),
            field(&f.mime_type),
            field(&f.modified_time),
        ));
    }
    if page.files.is_empty() {
        lines.push("No hay archivos que coincidan.".to_owned());
    }
    match ignored {
        0 => {}
        1 => lines.push("(1 entrada ignorada por tener un id raro)".to_owned()),
        n => lines.push(format!("({n} entradas ignoradas por tener un id raro)")),
    }
    if page.next_page_token.is_some() {
        lines.push("(hay más)".to_owned());
    }
    lines.join("\n")
}

#[cfg(test)]
#[path = "drive_tests.rs"]
pub(crate) mod tests;
