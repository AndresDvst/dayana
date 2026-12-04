//! W-13b-1 (CC-05, RF-01, RF-02.1): `dayana --set-key <proveedor>` y `dayana --init-config`, las dos
//! órdenes que usa `install.ps1`. Se atienden antes del registro (`tracing`) y de cualquier ruta del
//! usuario, para que una clave no pueda acabar en un log. Los datos entran por stdin, nunca por argv.
//!
//! Estado RED: solo la forma (tipos y firmas). Las funciones con `todo!()` las escribe la GREEN.

use std::ffi::OsString;
use std::io::Read;

use dayana_common::config::{ProviderConfig, ProviderKind, SttChoice};
use dayana_common::paths::Paths;

pub use crate::daemon::UsageError;

/// Tope de lo que se lee de stdin en las dos órdenes.
pub const MAX_INPUT_BYTES: usize = 4096;
/// Argumentos mal formados, administrador o error de E/S: el mismo código que un arranque fallido.
pub const EXIT_USAGE: u8 = crate::daemon::START_FAILED;
/// `--init-config` con un `config.toml` que ya existe.
pub const EXIT_CONFIG_EXISTS: u8 = 3;
/// Lo que entra por stdin no es válido.
pub const EXIT_BAD_INPUT: u8 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetupCommand {
    SetKey(ProviderKind),
    InitConfig,
}

/// Por qué no vale lo leído de stdin. Ningún mensaje lleva un valor de la entrada: podría ser una
/// clave pegada donde no toca. `Line` dice solo la línea (desde 1) y, si el fallo es del valor de
/// una clave conocida, el nombre de esa clave; en una clave desconocida o en una línea sin `=`, solo
/// la línea.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum InputError {
    #[error("la entrada pasa de {MAX_INPUT_BYTES} bytes")]
    TooLarge,
    #[error("la entrada está vacía")]
    Empty,
    #[error("la entrada no es UTF-8")]
    NotUtf8,
    #[error("sobra una segunda línea")]
    ExtraLine,
    #[error("la clave tiene caracteres no válidos")]
    InvalidKey,
    #[error("línea {line}{}: no válida", field.map(|f| format!(" ({f})")).unwrap_or_default())]
    Line {
        line: usize,
        field: Option<&'static str>,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum SetupError {
    #[error(transparent)]
    Usage(#[from] UsageError),
    #[error("Dayana no escribe claves ni configuración con un token elevado")]
    Elevated,
    #[error("ya existe un config.toml: no se toca")]
    ConfigExists,
    #[error(transparent)]
    Input(#[from] InputError),
    /// Error de E/S o de escritura; el texto nunca lleva la clave.
    #[error("{0}")]
    Io(String),
}

impl SetupError {
    /// Uso, administrador y E/S: 2; `config.toml` existente: 3; entrada no válida: 4.
    pub fn exit_code(&self) -> u8 {
        todo!("W-13b-1 GREEN")
    }
}

/// Lo que dice stdin de `--init-config`, ya validado: 3 proveedores distintos en orden de prioridad
/// (con `project` y `location` solo en Vertex), el Whisper elegido y la RAM informativa.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InitConfig {
    pub providers: Vec<ProviderConfig>,
    pub stt: SttChoice,
    pub ram_total_mb: Option<u64>,
}

/// `None` si el primer argumento no es de estas órdenes (sigue el camino normal). `Some(Err)` si
/// lo es pero la forma no es exactamente `--set-key <proveedor>` o `--init-config`.
pub fn parse_args(_args: &[OsString]) -> Option<Result<SetupCommand, UsageError>> {
    todo!("W-13b-1 GREEN")
}

/// Lee como mucho [`MAX_INPUT_BYTES`]; un byte más es `InputError::TooLarge`.
pub fn read_limited(_input: impl Read) -> Result<Vec<u8>, SetupError> {
    todo!("W-13b-1 GREEN")
}

/// La clave de `--set-key`: se quita UN salto final (`\n` o `\r\n`) y lo que queda es una sola línea
/// que pasa `secrets::is_valid_key`.
pub fn parse_key(_input: &[u8]) -> Result<String, InputError> {
    todo!("W-13b-1 GREEN")
}

/// El `clave=valor` de `--init-config` (ver `docs/planes/fase-W.md`, W-13b).
pub fn parse_init(_input: &[u8]) -> Result<InitConfig, InputError> {
    todo!("W-13b-1 GREEN")
}

/// `--set-key`: con `elevated` no lee ni escribe nada. Guarda con `secrets::save_key` en
/// `paths.secrets_file`, sin imprimir nada.
pub fn set_key(
    _paths: &Paths,
    _kind: ProviderKind,
    _stdin: impl Read,
    _elevated: bool,
) -> Result<(), SetupError> {
    todo!("W-13b-1 GREEN")
}

/// `--init-config`: si `paths.config_file` existe (lo que sea), `ConfigExists` sin leer stdin. No toca
/// el archivo de secretos.
pub fn init_config(_paths: &Paths, _stdin: impl Read) -> Result<(), SetupError> {
    todo!("W-13b-1 GREEN")
}

#[cfg(test)]
#[path = "setup_tests.rs"]
mod tests;
