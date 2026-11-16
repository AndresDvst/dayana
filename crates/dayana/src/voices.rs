//! Voces de Piper (MB-08a, ADR-45): catálogo de Hugging Face, descarga verificada y borrado.
//! Sin D-Bus: la conexión es de MB-08b. NO lo llama ninguna herramienta ni el agente (RF-05).
//!
//! Los cambios de nombre en la carpeta (`openat` del `.part`, `renameat` sin pisar, `unlinkat`) se
//! hacen en línea, relativos a un descriptor de `models_dir` sin seguir enlaces: son una sola
//! llamada al sistema local y así una cancelación (que suelta el futuro) nunca se cruza con ellos.
//! Lo que tarda (escribir y `fsync`) va a `spawn_blocking`, que no crea ni renombra nada.

use std::fs::File;
use std::io::{self, Write as _};
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use dayana_common::config::MAX_FILE_NAME_LEN;
use dayana_common::sanitize_line;
use reqwest::header::LOCATION;
use rustix::fs::{AtFlags, Mode, OFlags, RenameFlags};
use rustix::io::Errno;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::providers::http::{CONNECT_TIMEOUT, MSG_TIMEOUT, client_builder, error_chain};

/// Tope de un `voices.json`.
pub const MAX_CATALOG_BYTES: u64 = 4 * 1024 * 1024;
/// Tope de una voz (suma de sus dos archivos).
pub const MAX_VOICE_BYTES: u64 = 200 * 1024 * 1024;
/// Redirecciones que se siguen como mucho.
pub const MAX_REDIRECTS: usize = 5;
/// Largo máximo de la etiqueta, en caracteres.
pub const MAX_LABEL_CHARS: usize = 60;
/// Plazo del catálogo.
pub const CATALOG_TIMEOUT: Duration = Duration::from_secs(30);
/// Plazo de una descarga.
pub const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(15 * 60);

/// Búfer de escritura de una descarga (ADR-45: en reposo no queda nada).
const WRITE_BUF: usize = 64 * 1024;

/// Por qué falla una operación con voces.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum VoiceError {
    /// La clave no cumple la regla de `file_name` (→ `InvalidArgs` en D-Bus).
    #[error("clave de voz no válida")]
    InvalidKey,
    /// La voz no está en el catálogo (o su entrada no es segura).
    #[error("la voz no está en el catálogo")]
    NotFound,
    /// Red, estado HTTP, host o esquema no permitido, demasiadas redirecciones, JSON, plazo.
    #[error("no se pudo obtener: {0}")]
    Fetch(String),
    /// Catálogo de más de 4 MiB, o voz de más de 200 MB.
    #[error("demasiado grande")]
    TooLarge,
    /// La huella o el tamaño no coinciden con el catálogo.
    #[error("la descarga no coincide con el catálogo")]
    Mismatch,
    /// No hay espacio libre (tamaño + 10 %).
    #[error("sin espacio en disco")]
    NoSpace,
    /// Ya hay una descarga en curso (→ `LimitsExceeded`).
    #[error("ya hay una descarga en curso")]
    Busy,
    /// Ya existe `<clave>.onnx` o `<clave>.onnx.json`: no se pisa (hay que borrarla antes).
    #[error("la voz ya está instalada")]
    AlreadyInstalled,
    /// Se canceló el `CancellationToken`.
    #[error("descarga cancelada")]
    Cancelled,
    /// Es la voz en uso o la de `config.toml`.
    #[error("la voz está en uso")]
    InUse,
    /// Error de archivos.
    #[error("error de archivos: {0}")]
    Io(String),
}

/// Cómo se mide el espacio libre de una carpeta.
pub type FreeSpace = Arc<dyn Fn(&Path) -> io::Result<u64> + Send + Sync>;

/// Ajustes. `production()` es lo único que usa el demonio; las pruebas lo cambian para hablar
/// con un servidor local.
#[derive(Clone)]
pub struct Options {
    /// Base del repositorio, sin barra final: `https://huggingface.co/rhasspy/piper-voices`.
    pub base_url: String,
    /// Hosts permitidos: un nombre exacto, o `*.dominio` para solo sus subdominios. Cualquier
    /// otro patrón con `*` (`*`, `*hf.co`) no acepta nada.
    pub allowed_hosts: Vec<String>,
    /// `true` en producción: solo `https` y su puerto por defecto.
    pub https_only: bool,
    /// Bytes libres en la carpeta (inyectable; en producción, `free_bytes`).
    pub free_space: FreeSpace,
    /// Plazo total del catálogo, también dentro de una descarga.
    pub catalog_timeout: Duration,
    /// Plazo total de una descarga, catálogo incluido.
    pub download_timeout: Duration,
}

impl Options {
    /// Hugging Face, solo `https`, con los plazos de ADR-45.
    #[must_use]
    pub fn production() -> Self {
        Self {
            base_url: "https://huggingface.co/rhasspy/piper-voices".into(),
            // La CDN de HF cambia de región (`us.gcp.cdn.hf.co`, `cdn-lfs.hf.co`…).
            allowed_hosts: vec!["huggingface.co".into(), "*.hf.co".into()],
            https_only: true,
            free_space: Arc::new(free_bytes),
            catalog_timeout: CATALOG_TIMEOUT,
            download_timeout: DOWNLOAD_TIMEOUT,
        }
    }

    /// ¿Se puede ir a esta URL (esquema y host)? Lo usan la primera petición y cada redirección.
    #[must_use]
    pub fn allows(&self, url: &reqwest::Url) -> bool {
        let scheme_ok = if self.https_only {
            // `port()` es `None` con el puerto por defecto (443).
            url.scheme() == "https" && url.port().is_none()
        } else {
            matches!(url.scheme(), "http" | "https")
        };
        // Con usuario en la URL, reqwest mandaría una cabecera `Authorization`.
        let no_credentials = url.username().is_empty() && url.password().is_none();
        let host_ok = url.host_str().is_some_and(|host| {
            self.allowed_hosts
                .iter()
                .any(|allowed| match allowed.strip_prefix('*') {
                    // `*.hf.co` → termina en `.hf.co`, así que `hf.co` y `evilhf.co` no valen.
                    Some(suffix) => {
                        suffix.len() > 1
                            && suffix.starts_with('.')
                            && host.ends_with(suffix)
                            && host.len() > suffix.len()
                    }
                    None => host == allowed,
                })
        });
        scheme_ok && no_credentials && host_ok
    }
}

/// Una voz del catálogo: clave, etiqueta saneada (≤ 60 caracteres) y bytes de los dos archivos.
pub type CatalogEntry = (String, String, u64);

/// Un archivo remoto de una voz, tal como lo publica `voices.json`.
struct RemoteFile {
    path: String,
    size: u64,
    md5: String,
}

/// Una voz `es` del catálogo cuya clave y rutas ya se comprobaron.
struct Entry {
    key: String,
    label: String,
    onnx: RemoteFile,
    json: RemoteFile,
}

/// El gestor de voces de un `models_dir`. Una descarga a la vez.
pub struct Voices {
    models_dir: PathBuf,
    opts: Options,
    busy: Arc<AtomicBool>,
}

/// Libera la marca de «descarga en curso» al salir por cualquier camino.
struct BusyGuard(Arc<AtomicBool>);

impl Drop for BusyGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// Los nombres creados en `models_dir` por una descarga que aún no ha terminado bien: al soltarse
/// (error, plazo, cancelación o futuro descartado) se borran todos, sin seguir enlaces.
struct Staged {
    dir: Arc<OwnedFd>,
    names: Vec<String>,
}

impl Drop for Staged {
    fn drop(&mut self) {
        for name in &self.names {
            unlink_or_warn(&self.dir, name, "un archivo a medias");
        }
    }
}

impl Voices {
    /// Gestor de las voces de `models_dir`; no toca la carpeta ni la red hasta que se le pide.
    #[must_use]
    pub fn new(models_dir: PathBuf, opts: Options) -> Self {
        Self {
            models_dir,
            opts,
            busy: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Voces `es` de `voices.json`, ordenadas por clave. Se saltan las entradas con clave o
    /// rutas no seguras, o sin `.onnx` / `.onnx.json`.
    pub async fn catalog(&self) -> Result<Vec<CatalogEntry>, VoiceError> {
        let client = self.client(self.opts.catalog_timeout)?;
        let entries = tokio::time::timeout(self.opts.catalog_timeout, self.fetch_catalog(&client))
            .await
            .map_err(|_| VoiceError::Fetch(MSG_TIMEOUT.into()))??;
        Ok(entries
            .into_iter()
            .map(|e| (e.key, e.label, e.onnx.size.saturating_add(e.json.size)))
            .collect())
    }

    /// Descarga `<clave>.onnx` y `<clave>.onnx.json` a `models_dir`, o no deja nada. Nunca pisa
    /// una voz instalada ([`VoiceError::AlreadyInstalled`]).
    pub async fn download(&self, key: &str, cancel: &CancellationToken) -> Result<(), VoiceError> {
        if !valid_key(key) {
            return Err(VoiceError::InvalidKey);
        }
        let _busy = self.acquire()?;
        if cancel.is_cancelled() {
            return Err(VoiceError::Cancelled);
        }
        // Cancelar o agotar el plazo suelta `fetch_voice`: su `Staged` borra lo que hubiera creado.
        tokio::select! {
            biased;
            () = cancel.cancelled() => Err(VoiceError::Cancelled),
            () = tokio::time::sleep(self.opts.download_timeout) => {
                Err(VoiceError::Fetch(MSG_TIMEOUT.into()))
            }
            r = self.fetch_voice(key) => r,
        }
    }

    /// Borra los dos archivos (definitivo). `in_use` es la voz del demonio y `configured`, la
    /// de `config.toml`; ninguna se puede borrar. Con una descarga en curso, [`VoiceError::Busy`].
    pub fn delete(&self, key: &str, in_use: &str, configured: &str) -> Result<(), VoiceError> {
        if !valid_key(key) {
            return Err(VoiceError::InvalidKey);
        }
        if key == in_use || key == configured {
            return Err(VoiceError::InUse);
        }
        // La misma marca que `download`: tampoco empieza una descarga mientras se borra.
        let _busy = self.acquire()?;
        let dir = match open_dir(&self.models_dir) {
            Ok(dir) => dir,
            Err(Errno::NOENT) => return Err(VoiceError::NotFound),
            Err(e) => return Err(VoiceError::Io(format!("no se pudo abrir la carpeta: {e}"))),
        };
        // Se intentan los dos aunque falle uno: si falta uno, se quita el otro y vale.
        let (mut removed, mut failed) = (0, None);
        for name in [format!("{key}.onnx"), format!("{key}.onnx.json")] {
            // Sin `REMOVEDIR`: una carpeta con ese nombre da `EISDIR` y no se toca.
            match rustix::fs::unlinkat(&dir, name.as_str(), AtFlags::empty()) {
                Ok(()) => removed += 1,
                Err(Errno::NOENT) => {}
                Err(e) => failed = Some(e),
            }
        }
        match failed {
            Some(e) => Err(VoiceError::Io(format!("no se pudo borrar la voz: {e}"))),
            None if removed == 0 => Err(VoiceError::NotFound),
            None => Ok(()),
        }
    }

    fn acquire(&self) -> Result<BusyGuard, VoiceError> {
        self.busy
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| VoiceError::Busy)?;
        Ok(BusyGuard(self.busy.clone()))
    }

    /// ¿Hay una descarga o un borrado en curso? `ReloadConfig` no reinicia mientras tanto (MB-08b).
    #[must_use]
    pub fn is_busy(&self) -> bool {
        self.busy.load(Ordering::Acquire)
    }

    /// Un cliente por operación: al acabar no queda ninguna conexión abierta (CC-01).
    fn client(&self, total: Duration) -> Result<reqwest::Client, VoiceError> {
        client_builder(CONNECT_TIMEOUT, total, self.opts.https_only)
            .build()
            .map_err(fetch_error)
    }

    /// GET siguiendo a mano como mucho [`MAX_REDIRECTS`] redirecciones, cada una comprobada con
    /// [`Options::allows`]. Solo devuelve respuestas 2xx.
    async fn get(
        &self,
        client: &reqwest::Client,
        url: &str,
    ) -> Result<reqwest::Response, VoiceError> {
        let mut url = reqwest::Url::parse(url)
            .map_err(|_| VoiceError::Fetch("dirección no válida".into()))?;
        for _ in 0..=MAX_REDIRECTS {
            if !self.opts.allows(&url) {
                return Err(VoiceError::Fetch("destino no permitido".into()));
            }
            let resp = client.get(url.clone()).send().await.map_err(fetch_error)?;
            let status = resp.status();
            if status.is_success() {
                return Ok(resp);
            }
            if !status.is_redirection() {
                return Err(VoiceError::Fetch(format!(
                    "estado HTTP {}",
                    status.as_u16()
                )));
            }
            let location = resp
                .headers()
                .get(LOCATION)
                .ok_or_else(|| VoiceError::Fetch("redirección sin destino".into()))?
                .to_str()
                .map_err(|_| VoiceError::Fetch("redirección no válida".into()))?;
            // `join` resuelve también la `Location` relativa del 307 de HF.
            url = url
                .join(location)
                .map_err(|_| VoiceError::Fetch("redirección no válida".into()))?;
        }
        Err(VoiceError::Fetch("demasiadas redirecciones".into()))
    }

    async fn fetch_catalog(&self, client: &reqwest::Client) -> Result<Vec<Entry>, VoiceError> {
        let url = format!("{}/resolve/main/voices.json", self.opts.base_url);
        let mut resp = self.get(client, &url).await?;
        if resp.content_length().is_some_and(|n| n > MAX_CATALOG_BYTES) {
            return Err(VoiceError::TooLarge);
        }
        let mut body = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(fetch_error)? {
            if (body.len() + chunk.len()) as u64 > MAX_CATALOG_BYTES {
                return Err(VoiceError::TooLarge);
            }
            body.extend_from_slice(&chunk);
        }
        parse_catalog(&body)
    }

    /// Todo lo de una descarga, sin el plazo ni la cancelación (los pone [`Self::download`]).
    async fn fetch_voice(&self, key: &str) -> Result<(), VoiceError> {
        let dir = Arc::new(
            open_dir(&self.models_dir)
                .map_err(|e| VoiceError::Io(format!("no se pudo abrir la carpeta: {e}")))?,
        );
        let finals = [format!("{key}.onnx"), format!("{key}.onnx.json")];
        // Antes de la red: una voz instalada (o un enlace con su nombre) no se vuelve a bajar.
        for name in &finals {
            match rustix::fs::statat(&*dir, name.as_str(), AtFlags::SYMLINK_NOFOLLOW) {
                Ok(_) => return Err(VoiceError::AlreadyInstalled),
                Err(Errno::NOENT) => {}
                Err(e) => return Err(VoiceError::Io(format!("no se pudo mirar la carpeta: {e}"))),
            }
        }
        // Con la marca tomada, un `.part` de esta clave solo puede ser de una descarga muerta.
        for name in &finals {
            unlink_or_warn(&dir, &format!("{name}.part"), "un .part viejo");
        }
        let client = self.client(self.opts.download_timeout)?;
        let entries = tokio::time::timeout(self.opts.catalog_timeout, self.fetch_catalog(&client))
            .await
            .map_err(|_| VoiceError::Fetch(MSG_TIMEOUT.into()))??;
        let entry = entries
            .into_iter()
            .find(|e| e.key == key)
            .ok_or(VoiceError::NotFound)?;
        let total = entry
            .onnx
            .size
            .checked_add(entry.json.size)
            .filter(|t| *t <= MAX_VOICE_BYTES)
            .ok_or(VoiceError::TooLarge)?;
        let (measure, path) = (self.opts.free_space.clone(), self.models_dir.clone());
        let free = blocking(move || measure(&path))
            .await?
            .map_err(|e| VoiceError::Io(e.to_string()))?;
        if free < total.saturating_add(total / 10) {
            return Err(VoiceError::NoSpace);
        }

        let mut staged = Staged {
            dir: dir.clone(),
            names: Vec::new(),
        };
        // Primero los dos `.part` verificados; solo entonces se renombran.
        for (remote, name) in [&entry.onnx, &entry.json].into_iter().zip(&finals) {
            let part = format!("{name}.part");
            let file = create_part(&dir, &part)?;
            staged.names.push(part);
            self.fetch_file(&client, remote, file).await?;
        }
        for name in &finals {
            let part = format!("{name}.part");
            // `NOREPLACE`: si alguien creó el final tras la comprobación, no se pisa ni se borra.
            rustix::fs::renameat_with(
                &*dir,
                part.as_str(),
                &*dir,
                name.as_str(),
                RenameFlags::NOREPLACE,
            )
            .map_err(|e| match e {
                Errno::EXIST => VoiceError::AlreadyInstalled,
                e => VoiceError::Io(format!("no se pudo colocar la voz: {e}")),
            })?;
            // Este final es de esta descarga: si el segundo falla, `staged` lo quita.
            staged.names.retain(|n| *n != part);
            staged.names.push(name.clone());
        }
        let dir_fd = dir.clone();
        blocking(move || rustix::fs::fsync(&*dir_fd))
            .await?
            .map_err(|e| VoiceError::Io(format!("no se pudo sincronizar la carpeta: {e}")))?;
        staged.names.clear();
        Ok(())
    }

    /// Baja `remote` a `file` comprobando tamaño y md5 por el camino; al final, `fsync`.
    async fn fetch_file(
        &self,
        client: &reqwest::Client,
        remote: &RemoteFile,
        file: File,
    ) -> Result<(), VoiceError> {
        let url = format!("{}/resolve/main/{}", self.opts.base_url, remote.path);
        let mut resp = self.get(client, &url).await?;
        if resp.content_length().is_some_and(|n| n != remote.size) {
            return Err(VoiceError::Mismatch);
        }
        let mut state = (file, Md5::new(), Vec::with_capacity(WRITE_BUF));
        let mut got: u64 = 0;
        while let Some(chunk) = resp.chunk().await.map_err(fetch_error)? {
            got = got.saturating_add(chunk.len() as u64);
            // Sin `content-length`, el cuerpo se corta en cuanto pasa del tamaño del catálogo.
            if got > remote.size {
                return Err(VoiceError::Mismatch);
            }
            state.2.extend_from_slice(&chunk);
            if state.2.len() >= WRITE_BUF {
                state = write_out(state).await?;
            }
        }
        let (file, md5, _) = write_out(state).await?;
        if got != remote.size || md5.finalize_hex() != remote.md5 {
            return Err(VoiceError::Mismatch);
        }
        blocking(move || file.sync_all())
            .await?
            .map_err(|e| VoiceError::Io(format!("no se pudo sincronizar la voz: {e}")))
    }
}

/// Escribe el búfer y lo pasa por la md5, fuera del hilo del runtime. Lo devuelve vacío.
async fn write_out(
    (mut file, mut md5, mut buf): (File, Md5, Vec<u8>),
) -> Result<(File, Md5, Vec<u8>), VoiceError> {
    blocking(move || {
        md5.update(&buf);
        let written = file.write_all(&buf);
        buf.clear();
        written.map(|()| (file, md5, buf))
    })
    .await?
    .map_err(|e| VoiceError::Io(format!("no se pudo escribir la voz: {e}")))
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> T + Send + 'static,
) -> Result<T, VoiceError> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| VoiceError::Io(format!("la tarea de archivos falló: {e}")))
}

/// El texto fijo de los plazos, o la cadena del error sin la URL.
fn fetch_error(e: reqwest::Error) -> VoiceError {
    if e.is_timeout() {
        VoiceError::Fetch(MSG_TIMEOUT.into())
    } else {
        VoiceError::Fetch(error_chain(e))
    }
}

fn open_dir(dir: &Path) -> Result<OwnedFd, Errno> {
    rustix::fs::open(
        dir,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
}

/// Un `.part` nuevo y 0600: nunca abre uno que ya exista ni sigue un enlace con ese nombre.
fn create_part(dir: &OwnedFd, name: &str) -> Result<File, VoiceError> {
    let io = |e: Errno| VoiceError::Io(format!("no se pudo crear el archivo temporal: {e}"));
    let mode = Mode::RUSR | Mode::WUSR;
    let fd = rustix::fs::openat(
        dir,
        name,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        mode,
    )
    .map_err(io)?;
    // La `umask` pudo recortarlo; Piper exige el archivo del usuario y 0600.
    if let Err(e) = rustix::fs::fchmod(&fd, mode) {
        unlink_or_warn(dir, name, "un archivo temporal");
        return Err(io(e));
    }
    Ok(File::from(fd))
}

/// Quita `name` de `dir` sin seguir enlaces; si no está, nada. Un fallo se avisa con el nombre,
/// que siempre sale de una clave ya validada.
fn unlink_or_warn(dir: &OwnedFd, name: &str, what: &str) {
    match rustix::fs::unlinkat(dir, name, AtFlags::empty()) {
        Ok(()) | Err(Errno::NOENT) => {}
        Err(e) => tracing::warn!("voces: no se pudo borrar {what} ({name}): {e}"),
    }
}

/// La regla de `file_name` de `dayana_common::config` (la de `piper_voice`), duplicada porque allí
/// es privada del deserializador.
fn valid_key(name: &str) -> bool {
    (1..=MAX_FILE_NAME_LEN).contains(&name.len())
        && name.chars().all(safe_char)
        && name != "."
        && name != ".."
}

fn safe_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || "._-".contains(c)
}

/// Ruta remota relativa a `resolve/main`: segmentos `[A-Za-z0-9._-]` (ni vacíos, ni `.`, ni `..`)
/// y el último es justo `target`.
fn safe_remote_path(path: &str, target: &str) -> bool {
    path.split('/')
        .all(|s| !s.is_empty() && s != "." && s != ".." && s.chars().all(safe_char))
        && path.rsplit('/').next() == Some(target)
}

/// El único archivo de `files` que termina en `target`, si su ruta es segura.
fn remote_file(files: &serde_json::Map<String, Value>, target: &str) -> Option<RemoteFile> {
    let mut found = files
        .iter()
        .filter(|(path, _)| path.rsplit('/').next() == Some(target));
    let (path, meta) = found.next()?;
    if found.next().is_some() || !safe_remote_path(path, target) {
        return None;
    }
    let md5 = meta["md5_digest"].as_str()?.to_ascii_lowercase();
    if md5.len() != 32 || !md5.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    Some(RemoteFile {
        path: path.clone(),
        size: meta["size_bytes"].as_u64()?,
        md5,
    })
}

fn parse_entry(voice: &Value) -> Option<Entry> {
    let key = voice["key"].as_str().filter(|k| valid_key(k))?;
    if voice["language"]["family"].as_str() != Some("es") {
        return None;
    }
    let files = voice["files"].as_object()?;
    let onnx = remote_file(files, &format!("{key}.onnx"))?;
    let json = remote_file(files, &format!("{key}.onnx.json"))?;
    let parts: Vec<&str> = [
        &voice["name"],
        &voice["language"]["code"],
        &voice["quality"],
    ]
    .into_iter()
    .filter_map(Value::as_str)
    .collect();
    let label = sanitize_line(&parts.join(" · "), MAX_LABEL_CHARS);
    let label = if label.trim().is_empty() {
        key.to_string()
    } else {
        label
    };
    Some(Entry {
        key: key.to_string(),
        label,
        onnx,
        json,
    })
}

fn parse_catalog(body: &[u8]) -> Result<Vec<Entry>, VoiceError> {
    // Sin el error de serde, que puede citar trozos del cuerpo.
    let root: Value = serde_json::from_slice(body)
        .map_err(|_| VoiceError::Fetch("el catálogo no es JSON válido".into()))?;
    let voices = root
        .as_object()
        .ok_or_else(|| VoiceError::Fetch("el catálogo no tiene la forma esperada".into()))?;
    let mut entries: Vec<Entry> = voices.values().filter_map(parse_entry).collect();
    tracing::debug!(
        "voces: {} entradas del catálogo omitidas (otro idioma, incompletas o no seguras)",
        voices.len() - entries.len()
    );
    entries.sort_by(|a, b| a.key.cmp(&b.key));
    Ok(entries)
}

/// Borra los `*.onnx.part` y `*.onnx.json.part` de `models_dir` (sin seguir enlaces). Devuelve
/// cuántos. Carpeta inexistente: `Ok(0)`. Lo llamará `main.rs` al arrancar (MB-08b).
pub fn remove_stale_parts(models_dir: &Path) -> io::Result<usize> {
    let dir = match open_dir(models_dir) {
        Ok(dir) => dir,
        Err(Errno::NOENT) => return Ok(0),
        Err(e) => return Err(e.into()),
    };
    let mut removed = 0;
    for entry in rustix::fs::Dir::read_from(&dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let bytes = name.to_bytes();
        if !(bytes.ends_with(b".onnx.part") || bytes.ends_with(b".onnx.json.part")) {
            continue;
        }
        // `unlinkat` sin `REMOVEDIR` quita el enlace, nunca su destino, y no toca carpetas.
        match rustix::fs::unlinkat(&dir, name, AtFlags::empty()) {
            Ok(()) => removed += 1,
            // El nombre viene del disco, no de una clave: saneado antes de ir al registro.
            Err(e) => tracing::warn!(
                "voces: no se pudo borrar un .part viejo ({}): {e}",
                sanitize_line(&name.to_string_lossy(), MAX_FILE_NAME_LEN + 16)
            ),
        }
    }
    Ok(removed)
}

/// Bytes que puede usar un usuario normal en el sistema de archivos de `dir` (`statvfs`).
pub fn free_bytes(dir: &Path) -> io::Result<u64> {
    let st = rustix::fs::statvfs(dir)?;
    Ok(st.f_bavail.saturating_mul(st.f_frsize))
}

/// Desplazamientos de cada paso (RFC 1321, §3.4).
const S: [u32; 64] = [
    7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9,
    14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10, 15,
    21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
];

/// `floor(|sin(i + 1)| · 2^32)` (RFC 1321, §3.4).
const T: [u32; 64] = [
    0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613, 0xfd469501,
    0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193, 0xa679438e, 0x49b40821,
    0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d, 0x02441453, 0xd8a1e681, 0xe7d3fbc8,
    0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed, 0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a,
    0xfffa3942, 0x8771f681, 0x6d9d6122, 0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70,
    0x289b7ec6, 0xeaa127fa, 0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665,
    0xf4292244, 0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
    0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb, 0xeb86d391,
];

/// MD5 incremental (RFC 1321). Solo para comprobar la huella del catálogo, no es seguridad.
/// A mano, como el `sha256` de `dayana-voice/src/vad/sha256.rs`: no justifica una dependencia (D-35).
pub struct Md5 {
    state: [u32; 4],
    buf: [u8; 64],
    buf_len: usize,
    /// Bytes recibidos (la RFC usa la longitud módulo 2^64 bits).
    len: u64,
}

impl Default for Md5 {
    fn default() -> Self {
        Self::new()
    }
}

impl Md5 {
    /// Una huella vacía, con el estado inicial de la RFC.
    #[must_use]
    pub fn new() -> Self {
        Self {
            state: [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476],
            buf: [0; 64],
            buf_len: 0,
            len: 0,
        }
    }

    /// Añade `data` a la huella; se puede llamar con trozos de cualquier tamaño.
    pub fn update(&mut self, mut data: &[u8]) {
        self.len = self.len.wrapping_add(data.len() as u64);
        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len < 64 {
                return;
            }
            let block = self.buf;
            md5_block(&mut self.state, &block);
            self.buf_len = 0;
        }
        let (blocks, rest) = data.as_chunks::<64>();
        for block in blocks {
            md5_block(&mut self.state, block);
        }
        self.buf[..rest.len()].copy_from_slice(rest);
        self.buf_len = rest.len();
    }

    /// La huella en hexadecimal minúscula.
    #[must_use]
    pub fn finalize_hex(mut self) -> String {
        // Relleno: 0x80, ceros hasta 56 mod 64 y la longitud en bits (little endian).
        let bits = self.len.wrapping_mul(8);
        let mut pad = [0u8; 64];
        pad[0] = 0x80;
        let pad_len = if self.buf_len < 56 {
            56 - self.buf_len
        } else {
            120 - self.buf_len
        };
        self.update(&pad[..pad_len]);
        self.update(&bits.to_le_bytes());
        self.state
            .iter()
            .flat_map(|w| w.to_le_bytes())
            .map(|b| format!("{b:02x}"))
            .collect()
    }
}

/// Las cuatro rondas sobre un bloque de 64 bytes (RFC 1321, §3.4).
fn md5_block(state: &mut [u32; 4], block: &[u8; 64]) {
    let mut m = [0u32; 16];
    for (word, bytes) in m.iter_mut().zip(block.as_chunks::<4>().0) {
        *word = u32::from_le_bytes(*bytes);
    }
    let [mut a, mut b, mut c, mut d] = *state;
    for i in 0..64 {
        let (f, g) = match i / 16 {
            0 => ((b & c) | (!b & d), i),
            1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
            2 => (b ^ c ^ d, (3 * i + 5) % 16),
            _ => (c ^ (b | !d), (7 * i) % 16),
        };
        let f = f.wrapping_add(a).wrapping_add(T[i]).wrapping_add(m[g]);
        a = d;
        d = c;
        c = b;
        b = b.wrapping_add(f.rotate_left(S[i]));
    }
    for (s, v) in state.iter_mut().zip([a, b, c, d]) {
        *s = s.wrapping_add(v);
    }
}

/// MD5 de un bloque, en hexadecimal minúscula.
#[must_use]
pub fn md5_hex(data: &[u8]) -> String {
    let mut m = Md5::new();
    m.update(data);
    m.finalize_hex()
}
