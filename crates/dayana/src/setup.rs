//! W-13b-1 (CC-05, RF-01, RF-02.1): `dayana --set-key <proveedor>` y `dayana --init-config`, las dos
//! órdenes que usa `install.ps1`. Se atienden antes del registro (`tracing`) y de cualquier ruta del
//! usuario, para que una clave no pueda acabar en un log. Los datos entran por stdin, nunca por argv.

use std::ffi::OsString;
use std::io::Read;

use dayana_common::config::{
    ConfigDraft, ProviderConfig, ProviderKind, SaveConfigError, SttChoice, VERTEX_LOCATION_SIGNS,
    VERTEX_PROJECT_SIGNS, VoiceConfig, check_vertex_chars,
};
use dayana_common::paths::Paths;
use dayana_common::secrets::{ApiKey, SaveKeyError, is_valid_key, save_key};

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
    #[error("la clave tiene caracteres que no se admiten")]
    InvalidKey,
    #[error("línea {line}{}: no válida", field.map(|f| format!(" ({f})")).unwrap_or_default())]
    Line {
        line: usize,
        field: Option<&'static str>,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum SetupError {
    #[error("uso: dayana --set-key <proveedor> | dayana --init-config")]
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
        match self {
            SetupError::Usage(_) | SetupError::Elevated | SetupError::Io(_) => EXIT_USAGE,
            SetupError::ConfigExists => EXIT_CONFIG_EXISTS,
            SetupError::Input(_) => EXIT_BAD_INPUT,
        }
    }
}

/// Lo que dice stdin de `--init-config`, ya validado: 3 proveedores distintos en orden de prioridad
/// (con `project` y `location` solo en Vertex), el Whisper elegido y la RAM informativa.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InitConfig {
    pub(crate) providers: Vec<ProviderConfig>,
    pub(crate) stt: SttChoice,
    pub(crate) ram_total_mb: Option<u64>,
}

/// `None` si el primer argumento no es de estas órdenes (sigue el camino normal). `Some(Err)` si
/// lo es pero la forma no es exactamente `--set-key <proveedor>` o `--init-config`.
pub fn parse_args(args: &[OsString]) -> Option<Result<SetupCommand, UsageError>> {
    let first = args.first()?;
    if first == "--set-key" {
        return Some(match args {
            // Un nombre que no es un proveedor (una clave pegada por error, por ejemplo) es uso mal formado.
            [_, name] => name
                .to_str()
                .and_then(ProviderKind::from_name)
                .map(SetupCommand::SetKey)
                .ok_or(UsageError),
            _ => Err(UsageError),
        });
    }
    if first == "--init-config" {
        return Some(if args.len() == 1 {
            Ok(SetupCommand::InitConfig)
        } else {
            Err(UsageError)
        });
    }
    None
}

/// Lee como mucho [`MAX_INPUT_BYTES`]; un byte más es `InputError::TooLarge`.
pub fn read_limited(input: impl Read) -> Result<Vec<u8>, SetupError> {
    let mut buf = Vec::new();
    // `take` con un byte de más: así se distingue «justo en el límite» de «se pasa».
    let read = input.take(MAX_INPUT_BYTES as u64 + 1).read_to_end(&mut buf);
    // Puede llevar una clave: se borra lo leído en los caminos de error (en el bueno, quien llama).
    let failed = match read {
        Err(e) => Some(SetupError::Io(format!("no se pudo leer la entrada: {e}"))),
        Ok(_) if buf.len() > MAX_INPUT_BYTES => Some(InputError::TooLarge.into()),
        Ok(_) => None,
    };
    match failed {
        Some(e) => {
            buf.fill(0);
            Err(e)
        }
        None => Ok(buf),
    }
}

/// Windows PowerShell 5.1 puede escribir un BOM UTF-8 al redirigir stdin.
fn strip_bom(input: &[u8]) -> &[u8] {
    input.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(input)
}

/// La clave de `--set-key`: se quita UN salto final (`\n` o `\r\n`) y lo que queda es una sola línea
/// que pasa `secrets::is_valid_key`.
pub fn parse_key(input: &[u8]) -> Result<ApiKey, InputError> {
    let text = std::str::from_utf8(strip_bom(input)).map_err(|_| InputError::NotUtf8)?;
    let key = text
        .strip_suffix("\r\n")
        .or_else(|| text.strip_suffix('\n'))
        .unwrap_or(text);
    if key.is_empty() {
        Err(InputError::Empty)
    } else if key.contains('\n') {
        Err(InputError::ExtraLine)
    } else if !is_valid_key(key) {
        Err(InputError::InvalidKey)
    } else {
        Ok(ApiKey::new(key.to_owned()))
    }
}

/// Los modelos ya nombrados en Vertex, NVIDIA, etc. caben en `[A-Za-z0-9._\-:/@]`; nada que un
/// literal TOML `'…'` o un URL tengan que escapar.
fn is_model(model: &str) -> bool {
    (1..=200).contains(&model.len())
        && model
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-:/@".contains(&b))
}

fn stt_from_name(name: &str) -> Option<SttChoice> {
    // Un `match` sobre cada variante: añadir una a `SttChoice` obliga a revisar esta lista.
    [
        SttChoice::Groq,
        SttChoice::Local,
        SttChoice::Nvidia,
        SttChoice::OpenRouter,
    ]
    .into_iter()
    .inspect(|s| match s {
        SttChoice::Groq | SttChoice::Local | SttChoice::Nvidia | SttChoice::OpenRouter => {}
    })
    .find(|s| s.name() == name)
}

/// El `clave=valor` de `--init-config` (ver `docs/planes/fase-W.md`, W-13b).
pub fn parse_init(input: &[u8]) -> Result<InitConfig, InputError> {
    let text = std::str::from_utf8(strip_bom(input)).map_err(|_| InputError::NotUtf8)?;
    let total = text.lines().count().max(1);
    let at = |line: usize, field: Option<&'static str>| InputError::Line { line, field };
    let mut providers: Vec<ProviderConfig> = Vec::new();
    let mut project: Option<(usize, &str)> = None;
    let mut location: Option<(usize, &str)> = None;
    let mut stt = None;
    let mut ram = None;
    let mut seen = false;
    for (i, raw) in text.lines().enumerate() {
        let line = i + 1;
        if raw.is_empty() {
            continue;
        }
        seen = true;
        // Nada de comentarios: una línea sin `=` no es válida. El mensaje no repite la línea.
        let (key, value) = raw.split_once('=').ok_or_else(|| at(line, None))?;
        match key {
            "provider" => {
                let (kind, model) = value
                    .split_once(' ')
                    .and_then(|(k, m)| Some((ProviderKind::from_name(k)?, m)))
                    .filter(|(kind, model)| {
                        providers.len() < 3
                            && is_model(model)
                            && providers.iter().all(|p| p.kind != *kind)
                    })
                    .ok_or_else(|| at(line, Some("provider")))?;
                providers.push(ProviderConfig {
                    kind,
                    model: model.to_owned(),
                    images: false,
                    project: None,
                    location: None,
                });
            }
            "vertex_project" | "vertex_location" => {
                let (slot, field, signs) = if key == "vertex_project" {
                    (&mut project, "vertex_project", VERTEX_PROJECT_SIGNS)
                } else {
                    (&mut location, "vertex_location", VERTEX_LOCATION_SIGNS)
                };
                if slot.is_some() || check_vertex_chars(0, field, value, signs).is_err() {
                    return Err(at(line, Some(field)));
                }
                *slot = Some((line, value));
            }
            "stt" => {
                if stt.is_some() {
                    return Err(at(line, Some("stt")));
                }
                stt = Some(stt_from_name(value).ok_or_else(|| at(line, Some("stt")))?);
            }
            "ram_total_mb" => {
                // Solo cifras: `u64::from_str` admitiría un `+`.
                let mb = value
                    .bytes()
                    .all(|b| b.is_ascii_digit())
                    .then(|| value.parse::<u64>().ok())
                    .flatten()
                    .filter(|mb| *mb > 0)
                    .filter(|_| ram.is_none())
                    .ok_or_else(|| at(line, Some("ram_total_mb")))?;
                ram = Some(mb);
            }
            // Desconocida: no se dice cuál, para no repetir lo que se pegó.
            _ => return Err(at(line, None)),
        }
    }
    if !seen {
        return Err(InputError::Empty);
    }
    if providers.len() != 3 {
        return Err(at(total, Some("provider")));
    }
    let stt = stt.ok_or_else(|| at(total, Some("stt")))?;
    match providers
        .iter_mut()
        .find(|p| p.kind == ProviderKind::Vertex)
    {
        Some(vertex) => {
            let (Some((_, project)), Some((_, location))) = (project, location) else {
                let field = if project.is_none() {
                    "vertex_project"
                } else {
                    "vertex_location"
                };
                return Err(at(total, Some(field)));
            };
            vertex.project = Some(project.to_owned());
            vertex.location = Some(location.to_owned());
        }
        None => {
            if let Some((line, field)) = project
                .map(|(l, _)| (l, "vertex_project"))
                .or(location.map(|(l, _)| (l, "vertex_location")))
            {
                return Err(at(line, Some(field)));
            }
        }
    }
    Ok(InitConfig {
        providers,
        stt,
        ram_total_mb: ram,
    })
}

/// Si el token va elevado, para `main`: un error al preguntarlo es de E/S, no «elevado» (BAJO 10 de #93).
pub fn elevation_or_io(result: Result<bool, impl std::fmt::Display>) -> Result<bool, SetupError> {
    result.map_err(|e| SetupError::Io(format!("no se pudo saber si el token va elevado: {e}")))
}

/// `--set-key`: con `elevated` no lee ni escribe nada. Guarda con `secrets::save_key` en
/// `paths.secrets_file`, sin imprimir nada.
pub fn set_key(
    paths: &Paths,
    kind: ProviderKind,
    stdin: impl Read,
    elevated: bool,
) -> Result<(), SetupError> {
    if elevated {
        return Err(SetupError::Elevated);
    }
    let mut raw = read_limited(stdin)?;
    let parsed = parse_key(&raw);
    // El `Vec` de stdin tenía la clave en claro: se borra pase lo que pase.
    raw.fill(0);
    let key = parsed?;
    // shortcut: `Written::dir_synced` no se mira; un corte de luz justo ahora devolvería la clave de antes y el instalador la vuelve a pedir.
    save_key(&paths.secrets_file, kind, key.expose())
        .map(|_| ())
        .map_err(|e| match e {
            SaveKeyError::BadKey => InputError::InvalidKey.into(),
            // Ninguna variante lleva la clave.
            other => SetupError::Io(other.to_string()),
        })
}

/// `--init-config`: con `elevated` no lee ni escribe nada. Si `paths.config_file` existe (lo que
/// sea), `ConfigExists` sin leer stdin. No toca el archivo de secretos.
pub fn init_config(paths: &Paths, stdin: impl Read, elevated: bool) -> Result<(), SetupError> {
    if elevated {
        return Err(SetupError::Elevated);
    }
    // `symlink_metadata`: un enlace roto también cuenta, y no se sigue.
    match std::fs::symlink_metadata(&paths.config_file) {
        Ok(_) => return Err(SetupError::ConfigExists),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(SetupError::Io(format!("no se pudo mirar config.toml: {e}"))),
    }
    let init = parse_init(&read_limited(stdin)?)?;
    let mut voice = VoiceConfig::default();
    voice.stt = init.stt;
    // `save_new`: si otro proceso crea `config.toml` mientras se lee stdin, no se pisa ni se deja `.bak`.
    ConfigDraft {
        providers: &init.providers,
        voice: &voice,
        alerts: None,
        apps_off: None,
        island_position: None,
        accent: None,
        ram_total_mb: init.ram_total_mb,
    }
    .save_new(&paths.config_file)
    .map(|_| ())
    .map_err(|e| match e {
        SaveConfigError::Write { ref source, .. }
            if source.kind() == std::io::ErrorKind::AlreadyExists =>
        {
            SetupError::ConfigExists
        }
        other => SetupError::Io(other.to_string()),
    })
}

#[cfg(test)]
#[path = "setup_tests.rs"]
mod tests;
