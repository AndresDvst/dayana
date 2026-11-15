//! Voces de Piper (MB-08a, ADR-45): catálogo de Hugging Face, descarga verificada y borrado.
//! Sin D-Bus: la conexión es de MB-08b. NO lo llama ninguna herramienta ni el agente (RF-05).
//!
//! ESQUELETO (fase RED): solo firmas; todo devuelve un error o un valor vacío.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use tokio_util::sync::CancellationToken;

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
    /// Hosts permitidos: `huggingface.co` exacto o `*.hf.co` (solo subdominios).
    pub allowed_hosts: Vec<String>,
    /// `true` en producción: solo `https`.
    pub https_only: bool,
    /// Bytes libres en la carpeta (inyectable; en producción, `free_bytes`).
    pub free_space: FreeSpace,
    pub catalog_timeout: Duration,
    pub download_timeout: Duration,
}

impl Options {
    /// Hugging Face, solo `https`, con los plazos de ADR-45.
    #[must_use]
    pub fn production() -> Self {
        Self {
            base_url: String::new(),
            allowed_hosts: Vec::new(),
            https_only: false,
            free_space: Arc::new(free_bytes),
            catalog_timeout: CATALOG_TIMEOUT,
            download_timeout: DOWNLOAD_TIMEOUT,
        }
    }

    /// ¿Se puede ir a esta URL (esquema y host)? Lo usan la primera petición y cada redirección.
    #[must_use]
    pub fn allows(&self, _url: &reqwest::Url) -> bool {
        true
    }
}

/// Una voz del catálogo: clave, etiqueta saneada (≤ 60 caracteres) y bytes de los dos archivos.
pub type CatalogEntry = (String, String, u64);

/// El gestor de voces de un `models_dir`. Una descarga a la vez.
pub struct Voices {
    #[allow(dead_code)]
    models_dir: PathBuf,
    #[allow(dead_code)]
    opts: Options,
    #[allow(dead_code)]
    busy: Arc<AtomicBool>,
}

impl Voices {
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
        Err(VoiceError::Io("sin implementar".into()))
    }

    /// Descarga `<clave>.onnx` y `<clave>.onnx.json` a `models_dir`, o no deja nada.
    pub async fn download(
        &self,
        _key: &str,
        _cancel: &CancellationToken,
    ) -> Result<(), VoiceError> {
        Err(VoiceError::Io("sin implementar".into()))
    }

    /// Borra los dos archivos (definitivo). `in_use` es la voz del demonio y `configured`, la
    /// de `config.toml`; ninguna se puede borrar.
    pub fn delete(&self, _key: &str, _in_use: &str, _configured: &str) -> Result<(), VoiceError> {
        Err(VoiceError::Io("sin implementar".into()))
    }
}

/// Borra los `*.part` de `models_dir` (sin seguir enlaces). Devuelve cuántos. Carpeta
/// inexistente: `Ok(0)`. Lo llamará `main.rs` al arrancar (MB-08b).
pub fn remove_stale_parts(_models_dir: &Path) -> io::Result<usize> {
    Err(io::Error::other("sin implementar"))
}

/// Bytes que puede usar un usuario normal en el sistema de archivos de `dir` (`statvfs`).
pub fn free_bytes(_dir: &Path) -> io::Result<u64> {
    Err(io::Error::other("sin implementar"))
}

/// MD5 incremental (RFC 1321). Solo para comprobar la huella del catálogo, no es seguridad.
#[derive(Default)]
pub struct Md5;

impl Md5 {
    #[must_use]
    pub fn new() -> Self {
        Self
    }

    pub fn update(&mut self, _data: &[u8]) {}

    /// La huella en hexadecimal minúscula.
    #[must_use]
    pub fn finalize_hex(self) -> String {
        String::new()
    }
}

/// MD5 de un bloque, en hexadecimal minúscula.
#[must_use]
pub fn md5_hex(data: &[u8]) -> String {
    let mut m = Md5::new();
    m.update(data);
    m.finalize_hex()
}
