//! `files.list` de Drive (MC-03 y MC-07): la consulta, los campos y una línea por archivo con su
//! dueño. Lo que llega lo escriben terceros: todo sale limpio y acotado.

use dayana_common::db::Outcome;
use dayana_common::{is_unsafe_char, truncate_chars};
use serde::Deserialize;

use super::Drive;
use crate::exec::ToolOutput;
use crate::google::{GoogleError, read_capped};
use crate::tools::validate::clean_field;
use crate::tools::{DriveId, done};

/// Tope de la respuesta de `files.list`.
const MAX_LIST_REPLY: usize = 256 * 1024;
/// Lo que se pide a `files.list`.
const LIST_FIELDS: &str = "nextPageToken,files(id,name,mimeType,size,modifiedTime,ownedByMe,owners(displayName,emailAddress))";
/// Tope del dueño que se enseña en la lista: lo escribe un tercero.
const MAX_OWNER_CHARS: usize = 40;

impl Drive {
    pub(super) async fn list(
        &self,
        query: Option<&str>,
        folder_id: Option<&DriveId>,
    ) -> ToolOutput {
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
}

/// El primer dueño tal como se enseña: el nombre (o, sin él, el correo) sin control, bidi ni ancho
/// cero y con [`MAX_OWNER_CHARS`] como mucho, más «…» si se cortó. Lo escribe un tercero.
pub(super) fn first_owner(owners: Option<&[Owner]>) -> Option<String> {
    let first = owners?.first()?;
    [&first.display_name, &first.email_address]
        .into_iter()
        .filter_map(|v| v.as_deref())
        .map(|v| truncate_chars(v.chars().filter(|c| !is_unsafe_char(*c)), MAX_OWNER_CHARS))
        .find(|v| !v.trim().is_empty())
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

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Owner {
    pub(super) display_name: Option<String>,
    pub(super) email_address: Option<String>,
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
        Some(false) => first_owner(f.owners.as_deref())
            .map_or_else(|| "de otro".to_owned(), |who| format!("de {who}")),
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
