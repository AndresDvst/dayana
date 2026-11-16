//! Drive (MC-03, RF-07.17, ADR-50 a ADR-52): listar, subir y bajar con el permiso `drive.file`.
//! La cuenta, el *token* y los errores son de [`GoogleAuth`] (MB-10a). Lo que se sube o se baja
//! sale de la acción ya autorizada; el disco lo tocan `tools::fs::read_upload` y
//! `tools::fs::create_download_off`, con las mismas comprobaciones de ruta que `fs`.

use std::fmt;
use std::io::Write;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use reqwest::Url;
use reqwest::header::LOCATION;
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use dayana_common::db::Outcome;

use crate::exec::ToolOutput;
use crate::google::{GoogleAuth, GoogleError, MSG_CONNECT, read_capped};
use crate::policy::Authorized;
use crate::tools::drive::is_drive_id;
use crate::tools::fs::{NewDownload, create_download_off, read_upload};
use crate::tools::media::clean_field;
use crate::tools::{Action, CANCELLED, DriveAction, blocking, done};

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

/// Un 403 `fileNotDownloadable` (un documento nativo de Google): texto fijo, sin nada del cuerpo.
pub const NOT_DOWNLOADABLE: &str = "ese archivo no se puede bajar tal cual (es un documento de Google); exportar llega más adelante";

/// Plazo de una petición que lleva o trae el archivo (desvío de ADR-52: sin cliente aparte).
const TRANSFER_TIMEOUT: Duration = Duration::from_secs(300);
/// Lo más que se baja (ADR-52).
const MAX_DOWNLOAD: u64 = 100 * 1024 * 1024;
/// Tope de la respuesta de `files.list`.
const MAX_LIST_REPLY: usize = 256 * 1024;
/// Tope de la respuesta del PUT de la subida.
const MAX_UPLOAD_REPLY: usize = 64 * 1024;
/// Lo que se pide a `files.list`: sin `owners` mientras sea `drive.file` (MC-07 lo añade).
const LIST_FIELDS: &str = "nextPageToken,files(id,name,mimeType,size,modifiedTime,ownedByMe)";
const LEFT_REMOVED: &str = "se quitó el archivo a medias";
const LEFT_BEHIND: &str = "quedó un archivo a medias en el destino";

/// ¿Dice `out` de la herramienta `drive` que el archivo puede haberse subido?
pub fn upload_unknown(out: &ToolOutput) -> bool {
    matches!(out.outcome, Outcome::Error | Outcome::Cancelled)
        && out.content.starts_with(UNKNOWN_UPLOADED)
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

    /// Ejecuta la acción `drive` ya autorizada (`list`, `upload` o `download`).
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
                out = self.list(query.as_deref(), folder_id.as_deref()) => out,
            },
            DriveAction::Upload { .. } => match self.upload(a, cancel).await {
                Ok(out) | Err(out) => out,
            },
            DriveAction::Download { id, path } => match self.download(a, id, path, cancel).await {
                Ok(out) | Err(out) => out,
            },
        }
    }

    fn files_url(&self) -> Result<Url, ToolOutput> {
        Url::parse(&format!("{}/files", self.api_base)).map_err(|_| {
            tracing::error!("drive: la URL de la API no es válida");
            done(Outcome::Error, "la dirección de Drive no es válida")
        })
    }

    async fn list(&self, query: Option<&str>, folder_id: Option<&str>) -> ToolOutput {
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
    async fn upload(
        &self,
        a: &Authorized,
        cancel: &CancellationToken,
    ) -> Result<ToolOutput, ToolOutput> {
        let data = read_upload(a, cancel).await?;
        let Action::Drive(DriveAction::Upload {
            plan: Some(plan), ..
        }) = a.action()
        else {
            // `read_upload` ya lo exige; aquí solo se saca el nombre.
            return Err(done(Outcome::NotExecuted, "no preparado; no se subió nada"));
        };
        let name = file_name(plan.real());
        let init = Url::parse(&self.upload_base).map_err(|_| {
            tracing::error!("drive: la URL de subida no es válida");
            done(
                Outcome::Error,
                "la dirección de subida de Drive no es válida",
            )
        })?;
        let body = serde_json::json!({ "name": name });
        // Hasta el PUT no viaja el contenido: un fallo o un «para» aquí no subió nada.
        let session = tokio::select! {
            biased;
            () = cancel.cancelled() => {
                return Err(done(Outcome::Cancelled, "cancelado; no se subió nada"));
            }
            session = self.auth.post_json_authed(&init, &body) => session,
        };
        let session = session.map_err(|e| {
            done(
                Outcome::Error,
                format!("No pude subir el archivo a Drive: {e}"),
            )
        })?;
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
            return Err(done(
                Outcome::Error,
                "Drive no dio una dirección de subida válida; no se subió nada",
            ));
        };
        let unknown = |why: &str| {
            done(
                Outcome::Error,
                format!(
                    "{UNKNOWN_UPLOADED} ({why}); compruébalo en Drive antes de volver a subirlo"
                ),
            )
        };
        let put = tokio::select! {
            biased;
            () = cancel.cancelled() => {
                return Err(done(
                    Outcome::Cancelled,
                    format!("{UNKNOWN_UPLOADED}: se canceló a mitad; compruébalo en Drive antes de volver a subirlo"),
                ));
            }
            put = self.auth.put_authed(&location, data, TRANSFER_TIMEOUT) => put,
        };
        let mut resp = match put {
            Ok(resp) => resp,
            // Sin conexión no salió nada; un corte, un plazo o un 5xx después, quizá sí.
            Err(e @ GoogleError::Network(why)) if why != MSG_CONNECT => {
                return Err(unknown(&e.to_string()));
            }
            Err(e @ GoogleError::Status { code, .. }) if code >= 500 => {
                return Err(unknown(&e.to_string()));
            }
            Err(e) => {
                return Err(done(
                    Outcome::Error,
                    format!("No pude subir el archivo a Drive: {e}"),
                ));
            }
        };
        // Con un 2xx el archivo puede estar ya en Drive: si la respuesta no se entiende, no se
        // repite a ciegas.
        if !matches!(resp.status().as_u16(), 200 | 201) {
            return Err(unknown("Drive respondió con un estado inesperado"));
        }
        let bytes = read_capped(&mut resp, MAX_UPLOAD_REPLY)
            .await
            .map_err(|e| unknown(&e.to_string()))?
            .ok_or_else(|| unknown("respuesta de Drive demasiado grande"))?;
        let id = serde_json::from_slice::<Uploaded>(&bytes)
            .map(|u| u.id)
            .map_err(|_| unknown("respuesta de Drive sin id"))?;
        if !is_drive_id(&id) {
            return Err(unknown("id de Drive con una forma rara"));
        }
        Ok(done(
            Outcome::Ok,
            format!("Subido como \"{}\" (id {id})", clean_field(&name)),
        ))
    }

    /// GET `alt=media` por trozos a un archivo nuevo; si no acaba entero, se quita ese archivo.
    async fn download(
        &self,
        a: &Authorized,
        id: &str,
        path: &Path,
        cancel: &CancellationToken,
    ) -> Result<ToolOutput, ToolOutput> {
        let mut url = self.files_url()?;
        // `id` ya cumple su patrón (`tools::drive`): un solo segmento, sin `/`, `?` ni `%`.
        url.path_segments_mut()
            .map_err(|()| done(Outcome::Error, "la dirección de Drive no es válida"))?
            .push(id);
        url.query_pairs_mut().append_pair("alt", "media");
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
            e => done(
                Outcome::Error,
                format!("No pude bajar el archivo de Drive: {e}"),
            ),
        })?;
        // Antes de crear nada: lo declarado ya pasa del tope.
        if resp.content_length().is_some_and(|n| n > MAX_DOWNLOAD) {
            return Err(done(
                Outcome::Error,
                "el archivo pasa de 100 MiB; no se bajó",
            ));
        }
        let new = create_download_off(a, path, cancel).await?;
        let file = new.file().try_clone().map(Arc::new).map_err(|e| {
            tracing::warn!(?path, error = %e, "drive: no se pudo preparar el archivo nuevo");
            "no se pudo escribir el archivo"
        });
        let (outcome, why) = match file {
            Ok(file) => match fill(&mut resp, file, cancel).await {
                Ok(total) => {
                    return Ok(done(
                        Outcome::Ok,
                        format!("Bajado a {} ({total} bytes)", path.display()),
                    ));
                }
                Err(halt) => halt,
            },
            Err(why) => (Outcome::Error, why),
        };
        Err(done(
            outcome,
            format!("{why}; {}", remove_partial(new).await),
        ))
    }
}

/// Escribe el cuerpo en `file` trozo a trozo, con el tope y mirando `cancel` entre uno y otro.
async fn fill(
    resp: &mut reqwest::Response,
    file: Arc<std::fs::File>,
    cancel: &CancellationToken,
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
                tracing::warn!(error = %e, "drive: se cortó la bajada");
                return Err((Outcome::Error, "se cortó la bajada"));
            }
        };
        total += chunk.len() as u64;
        if total > MAX_DOWNLOAD {
            return Err((Outcome::Error, "el archivo pasa de 100 MiB"));
        }
        let file = Arc::clone(&file);
        let wrote = blocking(move || (&*file).write_all(&chunk), cancel, Duration::ZERO).await;
        match wrote {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                tracing::warn!(error = %e, "drive: no se pudo escribir la bajada");
                return Err((Outcome::Error, "no se pudo escribir el archivo"));
            }
            Err(crate::tools::Halted::Cancelled) => {
                return Err((Outcome::Cancelled, "cancelado"));
            }
            Err(crate::tools::Halted::Failed(e)) => {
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
fn list_query(query: Option<&str>, folder_id: Option<&str>) -> String {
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

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Page {
    #[serde(default)]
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
}

/// Una línea por archivo (`id · nombre · tipo · tamaño · fecha · tuyo`), sin control ni bidi; los
/// ids con otra forma se descartan. El token de la página siguiente no se sigue: solo se avisa.
fn format_page(page: &Page) -> String {
    let mut lines: Vec<String> = page
        .files
        .iter()
        .filter_map(|f| {
            let id = f.id.as_deref().filter(|id| is_drive_id(id))?;
            let field =
                |v: &Option<String>| v.as_deref().map_or_else(|| "-".to_owned(), clean_field);
            // Solo se enseña: un tamaño que no es un número sale como «-» (`.ok()`).
            let size = f
                .size
                .as_deref()
                .and_then(|s| s.parse::<u64>().ok())
                .map_or_else(|| "-".to_owned(), |n| format!("{n} bytes"));
            let owner = match f.owned_by_me {
                Some(true) => "tuyo",
                Some(false) => "de otro",
                None => "-",
            };
            Some(format!(
                "{id} · {} · {} · {size} · {} · {owner}",
                field(&f.name),
                field(&f.mime_type),
                field(&f.modified_time),
            ))
        })
        .collect();
    if lines.is_empty() {
        lines.push(
            "No hay archivos que coincidan (Drive solo deja ver los que subió Dayana).".to_owned(),
        );
    }
    if page.next_page_token.is_some() {
        lines.push("(hay más)".to_owned());
    }
    lines.join("\n")
}

#[cfg(test)]
#[path = "drive_tests.rs"]
pub(crate) mod tests;
