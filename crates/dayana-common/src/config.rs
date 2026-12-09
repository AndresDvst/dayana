//! `config.toml`: `[[providers]]` (F1), `[voice]` (F3), `[alerts]` (F5-U04), `[apps]` (MB-01) y
//! `[ui]` (W-P8) y `[ram]` (W-13a) (arquitectura §6.5).

use std::fs::{File, Metadata};
use std::io::{self, Read};
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::accent::Accent;
use crate::fsutil::{FileAccess, Written, copy_atomic, write_atomic, write_new};
use crate::island::IslandPosition;
use crate::ram::DEFAULT_TOPE_MB;

/// Tope de lectura de `config.toml` y `secrets.toml`: uno real ocupa unos cientos de bytes.
pub(crate) const MAX_FILE_LEN: u64 = 64 * 1024;

/// Proveedores soportados; el nombre serde es el de `config.toml` y `secrets.toml`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    Nvidia,
    #[serde(rename = "openrouter")]
    OpenRouter,
    AiStudio,
    Vertex,
    #[serde(rename = "openai")]
    OpenAi,
    Anthropic,
    Groq,
}

impl ProviderKind {
    /// Todos los proveedores, en el orden de la documentación.
    pub const ALL: [ProviderKind; 7] = [
        ProviderKind::Nvidia,
        ProviderKind::OpenRouter,
        ProviderKind::AiStudio,
        ProviderKind::Vertex,
        ProviderKind::OpenAi,
        ProviderKind::Anthropic,
        ProviderKind::Groq,
    ];

    /// Nombre en minúsculas (`ai_studio`, `openrouter`...).
    pub fn name(self) -> &'static str {
        match self {
            ProviderKind::Nvidia => "nvidia",
            ProviderKind::OpenRouter => "openrouter",
            ProviderKind::AiStudio => "ai_studio",
            ProviderKind::Vertex => "vertex",
            ProviderKind::OpenAi => "openai",
            ProviderKind::Anthropic => "anthropic",
            ProviderKind::Groq => "groq",
        }
    }

    /// Inverso de [`name`]: el proveedor con ese nombre en minúsculas, o `None` si no existe. Lo
    /// usa `Session::load` al retomar para traducir `native_provider` de la BD (ADR-59 de PN.5); un
    /// proveedor desconocido se carga sin nativo con `warn!`.
    #[must_use]
    pub fn from_name(name: &str) -> Option<ProviderKind> {
        ProviderKind::ALL.into_iter().find(|k| k.name() == name)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderConfig {
    pub kind: ProviderKind,
    pub model: String,
    #[serde(default)]
    pub images: bool,
    /// Solo Vertex, que lo exige junto con `location`.
    pub project: Option<String>,
    /// Solo Vertex, que lo exige junto con `project`.
    pub location: Option<String>,
}

/// Qué Whisper transcribe las órdenes (RF-02.1); una sola elección para todo (RF-02.1b).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SttChoice {
    /// CC-10.1: Groq por defecto, con el local de respaldo.
    #[default]
    Groq,
    Local,
    Nvidia,
    #[serde(rename = "openrouter")]
    OpenRouter,
}

impl SttChoice {
    /// El valor de `[voice].stt` en `config.toml`.
    pub fn name(self) -> &'static str {
        match self {
            SttChoice::Groq => "groq",
            SttChoice::Local => "local",
            SttChoice::Nvidia => "nvidia",
            SttChoice::OpenRouter => "openrouter",
        }
    }
}

/// Signos que admiten, además de `[a-z0-9]`, el proyecto y la ubicación de Vertex (van en la URL).
pub const VERTEX_PROJECT_SIGNS: &str = ".:-";
pub const VERTEX_LOCATION_SIGNS: &str = "-";

/// Archivo del modelo de Whisper por defecto, dentro de `Paths.models_dir`.
pub const DEFAULT_WHISPER_MODEL: &str = "ggml-small-q5_1.bin";
/// Voz de Piper por defecto (sin `.onnx`), dentro de `Paths.models_dir`: «Daniela», decidida en P-18.
pub const DEFAULT_PIPER_VOICE: &str = "es_AR-daniela-high";
/// Tope de longitud de `whisper_model` y `piper_voice` (decisión de F3-U01d: el plan pedía «un tope»).
pub const MAX_FILE_NAME_LEN: usize = 64;

/// Umbrales admitidos para `wake_threshold` (R-57: nunca por debajo de 0,30). Una sola regla para
/// el demonio (`DtwDetector::load`) y la ventana ([`VoiceConfig::with_wake_threshold`]).
pub const WAKE_THRESHOLD_RANGE: RangeInclusive<f32> = 0.30..=0.95;
/// El umbral que usa el demonio si `[voice]` no pone `wake_threshold`; es el que muestra Ajustes.
/// Copia de `dayana_voice::wake::DEFAULT_WAKE_THRESHOLD` (ese crate no depende de este);
/// `crates/dayana/tests/voice.rs` comprueba que son iguales. Decisión de Andrés del 2026-11-17 en
/// el PC (puntuaciones 0,60-0,65 con el micrófono limpio).
pub const DEFAULT_WAKE_THRESHOLD: f32 = 0.55;
/// Rangos de `length_scale`, `noise_scale` y `noise_w` de Piper (arquitectura §6.5).
pub const LENGTH_SCALE_RANGE: RangeInclusive<f32> = 0.5..=2.0;
pub const NOISE_SCALE_RANGE: RangeInclusive<f32> = 0.0..=1.5;
pub const NOISE_W_RANGE: RangeInclusive<f32> = 0.0..=1.5;

/// Sección `[voice]` de `config.toml`; opcional.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VoiceConfig {
    #[serde(default)]
    pub stt: SttChoice,
    /// Privado: solo lo construyen serde (validado) y `Default`, porque se une a `models_dir`.
    #[serde(
        default = "default_whisper_model",
        deserialize_with = "whisper_model_name"
    )]
    whisper_model: String,
    /// Privado por lo mismo: se une a `models_dir` (`<piper_voice>.onnx`).
    #[serde(default = "default_piper_voice", deserialize_with = "piper_voice_name")]
    piper_voice: String,
    /// Privado: serde exige que sea finito; el rango lo validan `with_wake_threshold` y
    /// `DtwDetector::load`.
    #[serde(default, deserialize_with = "finite_threshold")]
    wake_threshold: Option<f32>,
    /// Privados: finitos y en su rango; `None` = los de la voz de Piper.
    #[serde(default, deserialize_with = "length_scale")]
    length_scale: Option<f32>,
    #[serde(default, deserialize_with = "noise_scale")]
    noise_scale: Option<f32>,
    #[serde(default, deserialize_with = "noise_w")]
    noise_w: Option<f32>,
}

// NaN se rechaza al validar, así que la igualdad es total.
impl Eq for VoiceConfig {}

/// Un valor de `[voice]` que no cumple su regla. No lleva el valor.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("valor de [voice] no válido")]
pub struct InvalidVoice;

impl VoiceConfig {
    /// Umbral del detector de «Dayana»; `None` es el de `dayana_voice::wake::DEFAULT_WAKE_THRESHOLD`.
    #[must_use]
    pub fn wake_threshold(&self) -> Option<f32> {
        self.wake_threshold
    }

    /// Nombre de la voz de Piper, con la misma validación que `whisper_model`.
    #[must_use]
    pub fn piper_voice(&self) -> &str {
        &self.piper_voice
    }

    /// Nombre de archivo suelto: `[A-Za-z0-9._-]`, ni `.` ni `..`, de 1 a [`MAX_FILE_NAME_LEN`].
    #[must_use]
    pub fn whisper_model(&self) -> &str {
        &self.whisper_model
    }

    /// Velocidad de Piper (en [`LENGTH_SCALE_RANGE`]); `None` = la de la voz.
    #[must_use]
    pub fn length_scale(&self) -> Option<f32> {
        self.length_scale
    }

    /// Expresividad de Piper (en [`NOISE_SCALE_RANGE`]); `None` = la de la voz.
    #[must_use]
    pub fn noise_scale(&self) -> Option<f32> {
        self.noise_scale
    }

    /// Variación del ritmo de Piper (en [`NOISE_W_RANGE`]); `None` = la de la voz.
    #[must_use]
    pub fn noise_w(&self) -> Option<f32> {
        self.noise_w
    }

    /// La misma regla que serde para `piper_voice`.
    #[must_use = "un nombre no válido devuelve Err"]
    pub fn with_piper_voice(self, name: &str) -> Result<VoiceConfig, InvalidVoice> {
        if !is_voice_name(name) {
            return Err(InvalidVoice);
        }
        Ok(VoiceConfig {
            piper_voice: name.to_owned(),
            ..self
        })
    }

    /// Finito y dentro de [`WAKE_THRESHOLD_RANGE`]; `None` borra el umbral.
    #[must_use = "un umbral no válido devuelve Err"]
    pub fn with_wake_threshold(self, threshold: Option<f32>) -> Result<VoiceConfig, InvalidVoice> {
        Ok(VoiceConfig {
            wake_threshold: checked(threshold, &WAKE_THRESHOLD_RANGE)?,
            ..self
        })
    }

    /// Los tres parámetros de Piper; cada `None` borra el suyo. Uno malo basta para que no cambie nada.
    #[must_use = "un parámetro no válido devuelve Err"]
    pub fn with_speech(
        self,
        length: Option<f32>,
        noise: Option<f32>,
        noise_w: Option<f32>,
    ) -> Result<VoiceConfig, InvalidVoice> {
        Ok(VoiceConfig {
            length_scale: checked(length, &LENGTH_SCALE_RANGE)?,
            noise_scale: checked(noise, &NOISE_SCALE_RANGE)?,
            noise_w: checked(noise_w, &NOISE_W_RANGE)?,
            ..self
        })
    }
}

/// `contains` es falso con NaN e infinito si el rango es finito.
fn checked(value: Option<f32>, range: &RangeInclusive<f32>) -> Result<Option<f32>, InvalidVoice> {
    match value {
        Some(v) if !range.contains(&v) => Err(InvalidVoice),
        _ => Ok(value),
    }
}

impl Default for VoiceConfig {
    fn default() -> VoiceConfig {
        VoiceConfig {
            stt: SttChoice::default(),
            whisper_model: default_whisper_model(),
            piper_voice: default_piper_voice(),
            wake_threshold: None,
            length_scale: None,
            noise_scale: None,
            noise_w: None,
        }
    }
}

fn default_whisper_model() -> String {
    DEFAULT_WHISPER_MODEL.to_owned()
}

fn default_piper_voice() -> String {
    DEFAULT_PIPER_VOICE.to_owned()
}

/// Se valida al deserializar para que toml dé la línea del valor. Va en una ruta
/// (`models_dir/whisper_model`): sin `/` ni `..` no sale de la carpeta de modelos.
fn whisper_model_name<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    file_name(d, "whisper_model no válido")
}

fn piper_voice_name<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    file_name(d, "piper_voice no válido")
}

/// Solo finito: NaN rompería la igualdad y `inf` no es un umbral. El rango es de `DtwDetector::load`.
fn finite_threshold<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<f32>, D::Error> {
    let value = f32::deserialize(d)?;
    if value.is_finite() {
        Ok(Some(value))
    } else {
        Err(serde::de::Error::custom("wake_threshold no válido"))
    }
}

fn length_scale<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<f32>, D::Error> {
    in_range(d, &LENGTH_SCALE_RANGE)
}

fn noise_scale<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<f32>, D::Error> {
    in_range(d, &NOISE_SCALE_RANGE)
}

fn noise_w<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<f32>, D::Error> {
    in_range(d, &NOISE_W_RANGE)
}

/// La misma regla que los constructores; el error no cita el valor.
fn in_range<'de, D: serde::Deserializer<'de>>(
    d: D,
    range: &RangeInclusive<f32>,
) -> Result<Option<f32>, D::Error> {
    checked(Some(f32::deserialize(d)?), range).map_err(serde::de::Error::custom)
}

/// Nombre de archivo suelto válido para `piper_voice` (y `whisper_model`): de 1 a
/// [`MAX_FILE_NAME_LEN`] caracteres de `[A-Za-z0-9._-]`, ni `.` ni `..`. La misma regla para serde,
/// [`VoiceConfig::with_piper_voice`] y la lista de voces de Ajustes.
#[must_use]
pub fn is_voice_name(name: &str) -> bool {
    let allowed = |c: char| c.is_ascii_alphanumeric() || "._-".contains(c);
    (1..=MAX_FILE_NAME_LEN).contains(&name.len())
        && name.chars().all(allowed)
        && name != "."
        && name != ".."
}

fn file_name<'de, D: serde::Deserializer<'de>>(d: D, error: &str) -> Result<String, D::Error> {
    let name = String::deserialize(d)?;
    if is_voice_name(&name) {
        Ok(name)
    } else {
        // Sin citar el valor: el mensaje no llega al usuario (solo la línea), pero así no se filtra.
        Err(serde::de::Error::custom(error))
    }
}

/// Dónde vive un repositorio de `[alerts] watch_repos` (D-9).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Forge {
    Github,
    Gitlab,
}

impl Forge {
    /// El prefijo de `config.toml` (`github:` / `gitlab:`), sin los dos puntos.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Forge::Github => "github",
            Forge::Gitlab => "gitlab",
        }
    }
}

/// Un repositorio que vigilar: `github:dueño/repo` o `gitlab:grupo/…/proyecto`. Solo se construye
/// con [`WatchRepo::new`] (también serde, para que toml dé la línea), así que siempre es válido: va
/// tal cual en `--repo=` de `gh` / `glab` y en un literal `'…'` de `render`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchRepo {
    forge: Forge,
    path: String,
}

/// Un `watch_repos` que no cumple las reglas de [`WatchRepo::new`]. No lleva el valor.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("watch_repos no válido")]
pub struct InvalidWatchRepo;

impl WatchRepo {
    /// GitHub, exactamente `dueño/repo`; GitLab, 2 segmentos o más. Cada segmento con
    /// `[A-Za-z0-9._-]`, sin empezar por `-` (no se lee como opción) y sin ser `.` ni `..`.
    pub fn new(forge: Forge, path: &str) -> Result<WatchRepo, InvalidWatchRepo> {
        let segment = |s: &str| {
            !s.is_empty()
                && !s.starts_with('-')
                && s != "."
                && s != ".."
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
        };
        let count = path.split('/').count();
        let shape = match forge {
            Forge::Github => count == 2,
            Forge::Gitlab => count >= 2,
        };
        if shape && path.split('/').all(segment) {
            Ok(WatchRepo {
                forge,
                path: path.to_owned(),
            })
        } else {
            Err(InvalidWatchRepo)
        }
    }

    #[must_use]
    pub fn forge(&self) -> Forge {
        self.forge
    }

    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }
}

impl std::fmt::Display for WatchRepo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}", self.forge.name(), self.path)
    }
}

impl std::str::FromStr for WatchRepo {
    type Err = InvalidWatchRepo;

    fn from_str(text: &str) -> Result<WatchRepo, InvalidWatchRepo> {
        match text.split_once(':') {
            Some(("github", path)) => WatchRepo::new(Forge::Github, path),
            Some(("gitlab", path)) => WatchRepo::new(Forge::Gitlab, path),
            _ => Err(InvalidWatchRepo),
        }
    }
}

impl<'de> Deserialize<'de> for WatchRepo {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<WatchRepo, D::Error> {
        // Sin citar el valor, como `file_name`.
        String::deserialize(d)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

/// Cuántos repositorios se vigilan como mucho (D-9): cada uno es un `gh` / `glab` cada 10 min.
pub const MAX_WATCH_REPOS: usize = 10;

/// Sección `[alerts]` de `config.toml`; opcional. Los avisos de batería y disco y el decirlos en
/// voz alta, encendidos por defecto (RF-06.7).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AlertsConfig {
    #[serde(deserialize_with = "watch_repos")]
    pub watch_repos: Vec<WatchRepo>,
    pub battery: bool,
    pub disk: bool,
    pub speak: bool,
}

impl Default for AlertsConfig {
    fn default() -> AlertsConfig {
        AlertsConfig {
            watch_repos: Vec::new(),
            battery: true,
            disk: true,
            speak: true,
        }
    }
}

/// Sección `[ram]` de `config.toml`; opcional (W-13a, ADR-73). Aquí no se valida el rango de
/// `tope_mb`, porque no se sabe la RAM: lo hace `ram::checked_tope` donde se usa.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RamConfig {
    /// Informativa: la escribe el instalador (ADR-73). La validación del tope usa la RAM leída con
    /// `read_ram`, no esta.
    pub total_mb: Option<u64>,
    /// El tope de memoria en MB. No se valida aquí: validar siempre con `ram::tope_note`/`checked_tope`.
    pub tope_mb: u64,
}

impl Default for RamConfig {
    fn default() -> RamConfig {
        RamConfig {
            total_mb: None,
            tope_mb: DEFAULT_TOPE_MB,
        }
    }
}

fn watch_repos<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<WatchRepo>, D::Error> {
    let repos = Vec::<WatchRepo>::deserialize(d)?;
    if repos.len() > MAX_WATCH_REPOS {
        return Err(serde::de::Error::custom("demasiados watch_repos"));
    }
    Ok(repos)
}

/// `App`, `App::ALL` y `App::name` desde una sola lista: una app nueva no puede quedarse fuera de
/// `ALL` (y, con ella, encendida en `AppsOff::ALL`, R-65).
macro_rules! apps {
    ($($variant:ident => $name:literal),+ $(,)?) => {
        /// Una app que se puede apagar en `[apps] off` (ADR-43): sus herramientas no se ofrecen.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum App {
            $($variant),+
        }

        impl App {
            /// Todas, en el orden de la lista (el de [`AppsOff::iter`]).
            pub const ALL: [App; [$($name),+].len()] = [$(App::$variant),+];

            /// El valor de `[apps] off`.
            #[must_use]
            pub fn name(self) -> &'static str {
                match self {
                    $(App::$variant => $name),+
                }
            }
        }
    };
}

apps! {
    Music => "music",
    Apps => "apps",
    WifiBluetooth => "wifi_bluetooth",
    ClaudeCode => "claude_code",
    Screen => "screen",
    Meet => "meet",
    Terminal => "terminal",
    Calendar => "calendar",
    Github => "github",
    Gitlab => "gitlab",
    Gmail => "gmail",
    Drive => "drive",
}

// Cada app es un bit de `AppsOff(u16)`.
const _: () = assert!(App::ALL.len() <= 16);

impl App {
    /// La macro declara el enum y `ALL` con la misma lista y en el mismo orden, sin discriminantes
    /// explícitos: `self as u16` es la posición de `self` en `ALL` (lo prueba `cada_app_*`).
    fn bit(self) -> u16 {
        1 << (self as u16)
    }
}

impl<'de> Deserialize<'de> for App {
    /// Con `name()`, para que no haya una segunda lista de nombres. Sin citar el valor.
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<App, D::Error> {
        let text = String::deserialize(d)?;
        App::ALL
            .into_iter()
            .find(|app| app.name() == text)
            .ok_or_else(|| serde::de::Error::custom("app de [apps] desconocida"))
    }
}

/// Las apps apagadas de `[apps] off`. `default()` = ninguna.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AppsOff(u16);

impl AppsOff {
    /// Todas apagadas: lo que se guarda si `[apps]` no se puede leer (R-65, falla cerrado).
    pub const ALL: AppsOff = AppsOff(((1u32 << App::ALL.len()) - 1) as u16);

    #[must_use]
    pub fn with(self, app: App) -> AppsOff {
        AppsOff(self.0 | app.bit())
    }

    #[must_use]
    pub fn is_off(self, app: App) -> bool {
        self.0 & app.bit() != 0
    }

    #[must_use]
    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// En el orden de [`App::ALL`].
    pub fn iter(self) -> impl Iterator<Item = App> {
        App::ALL.into_iter().filter(move |app| self.is_off(*app))
    }
}

/// Sección `[apps]` de `config.toml`; opcional.
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct AppsSection {
    #[serde(deserialize_with = "apps_off")]
    off: AppsOff,
}

/// Repetidos valen como uno. Un nombre desconocido es error de serde, que toml sitúa en su línea.
fn apps_off<'de, D: serde::Deserializer<'de>>(d: D) -> Result<AppsOff, D::Error> {
    Ok(Vec::<App>::deserialize(d)?
        .into_iter()
        .fold(AppsOff::default(), AppsOff::with))
}

/// Sección `[ui]` de `config.toml`; opcional (RF-06.12).
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct UiSection {
    #[serde(deserialize_with = "island_position")]
    island_position: IslandPosition,
    #[serde(deserialize_with = "accent")]
    accent: Accent,
}

impl UiSection {
    /// Rescata cada clave de `[ui]` por separado, con la tolerancia de la lectura normal: un texto
    /// que no se reconoce, o un tipo erróneo, es el valor por defecto de esa clave y no pierde la otra.
    fn from_table(table: &toml::Table) -> UiSection {
        UiSection {
            island_position: rescue_key(table, "island_position", IslandPosition::parse),
            accent: rescue_key(table, "accent", Accent::parse),
        }
    }
}

fn rescue_key<T: Default>(table: &toml::Table, key: &str, parse: fn(&str) -> Option<T>) -> T {
    let Some(value) = table.get(key) else {
        return T::default();
    };
    match value.as_str().and_then(parse) {
        Some(parsed) => parsed,
        None => {
            // Sin el valor: podría ser algo pegado por error.
            tracing::warn!("[ui] {key} no es válido: se usa el valor por defecto");
            T::default()
        }
    }
}

/// A diferencia del resto de enums de la configuración, un texto desconocido no es error: ADR-76
/// prefiere la isla arriba a un demonio que no arranca. Otro tipo (`= 3`) sí es error de toml.
fn island_position<'de, D: serde::Deserializer<'de>>(d: D) -> Result<IslandPosition, D::Error> {
    match IslandPosition::parse(&String::deserialize(d)?) {
        Some(position) => Ok(position),
        None => {
            // Sin el valor: podría ser algo pegado por error.
            tracing::warn!(
                "[ui] island_position no es top, right, bottom ni left: la isla va arriba"
            );
            Ok(IslandPosition::Top)
        }
    }
}

/// Como [`island_position`]: un texto que no es `system` ni `#RRGGBB` es el acento por defecto.
fn accent<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Accent, D::Error> {
    match Accent::parse(&String::deserialize(d)?) {
        Some(accent) => Ok(accent),
        None => {
            // Sin el valor: podría ser algo pegado por error.
            tracing::warn!("[ui] accent no es system ni #RRGGBB: se usa el acento por defecto");
            Ok(Accent::default())
        }
    }
}

/// Solo se construye con [`Config::parse`], así que siempre está validada.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    providers: Vec<ProviderConfig>,
    voice: VoiceConfig,
    alerts: AlertsConfig,
    ram: RamConfig,
    apps_off: AppsOff,
    island_position: IslandPosition,
    accent: Accent,
}

/// Forma del archivo antes de validar; privada para que nadie se salte la validación.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    providers: Vec<ProviderConfig>,
    #[serde(default)]
    voice: VoiceConfig,
    #[serde(default)]
    alerts: AlertsConfig,
    #[serde(default)]
    ram: RamConfig,
    #[serde(default)]
    apps: AppsSection,
    #[serde(default)]
    ui: UiSection,
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("no se pudo leer {}: {source}", path.display())]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("{} no es un archivo normal (¿una carpeta o un FIFO?)", path.display())]
    NotAFile { path: PathBuf },
    #[error("{} ocupa más de 64 KiB: no parece un config.toml", path.display())]
    TooLarge { path: PathBuf },
    /// TOML inválido, campo desconocido o `kind` desconocido. Solo la línea: el mensaje de
    /// toml/serde cita el valor o el nombre del campo, y podría ser una clave pegada por error.
    #[error("config.toml inválido{}: formato o valor no válido (campos válidos: kind, model, images, project, location; en [voice]: stt, whisper_model, piper_voice, wake_threshold, length_scale, noise_scale, noise_w; en [alerts]: watch_repos (como mucho 10 de github:dueño/repo o gitlab:grupo/proyecto), battery, disk, speak; en [apps]: off, con music, apps, wifi_bluetooth, claude_code, screen, meet, terminal, calendar, github o gitlab; en [ui]: island_position, accent; en [ram]: total_mb, tope_mb)", line_note(.line))]
    Parse { line: Option<usize> },
    #[error("debe haber entre 1 y 3 proveedores, hay {0}")]
    ProviderCount(usize),
    #[error("el proveedor {index} ({kind}) tiene `model` vacío")]
    EmptyModel { index: usize, kind: &'static str },
    #[error("el proveedor {index} (vertex) necesita `project` y `location`, los dos no vacíos")]
    VertexIncomplete { index: usize },
    #[error(
        "el proveedor {index} (vertex) tiene `{field}` con caracteres no válidos: solo minúsculas, cifras y `{signs}`, y empieza por minúscula o cifra"
    )]
    VertexInvalidChars {
        index: usize,
        field: &'static str,
        signs: &'static str,
    },
    #[error("el proveedor {index} ({kind}) no admite `project` ni `location`: son solo de vertex")]
    VertexOnlyField { index: usize, kind: &'static str },
}

impl Config {
    /// Parsea y valida el contenido de un `config.toml`.
    pub fn parse(text: &str) -> Result<Config, ConfigError> {
        let raw: RawConfig = toml::from_str(text).map_err(|e| ConfigError::Parse {
            line: toml_error_line(text, &e),
        })?;
        let config = Config {
            providers: raw.providers,
            voice: raw.voice,
            alerts: raw.alerts,
            ram: raw.ram,
            apps_off: raw.apps.off,
            island_position: raw.ui.island_position,
            accent: raw.ui.accent,
        };
        if !(1..=3).contains(&config.providers.len()) {
            return Err(ConfigError::ProviderCount(config.providers.len()));
        }
        for (i, p) in config.providers.iter().enumerate() {
            // Desde 1, como cuenta el usuario las entradas del archivo.
            let index = i + 1;
            let kind = p.kind.name();
            if p.model.trim().is_empty() {
                return Err(ConfigError::EmptyModel { index, kind });
            }
            if p.kind != ProviderKind::Vertex {
                if p.project.is_some() || p.location.is_some() {
                    return Err(ConfigError::VertexOnlyField { index, kind });
                }
                continue;
            }
            let filled = |v: &str| !v.trim().is_empty();
            match (p.project.as_deref(), p.location.as_deref()) {
                (Some(project), Some(location)) if filled(project) && filled(location) => {
                    // Van en la URL de Vertex (`/projects/{project}/locations/{location}`).
                    check_vertex_chars(index, "project", project, VERTEX_PROJECT_SIGNS)?;
                    check_vertex_chars(index, "location", location, VERTEX_LOCATION_SIGNS)?;
                }
                _ => return Err(ConfigError::VertexIncomplete { index }),
            }
        }
        Ok(config)
    }

    /// La sección `[voice]`, con sus valores por defecto si no está (`groq` y
    /// [`DEFAULT_WHISPER_MODEL`]).
    pub fn voice(&self) -> &VoiceConfig {
        &self.voice
    }

    /// La sección `[alerts]`; vacía si no está.
    pub fn alerts(&self) -> &AlertsConfig {
        &self.alerts
    }

    /// La sección `[ram]`; la de por defecto si no está.
    pub fn ram(&self) -> &RamConfig {
        &self.ram
    }

    /// Las apps apagadas en `[apps] off`; ninguna si no está.
    pub fn apps_off(&self) -> AppsOff {
        self.apps_off
    }

    /// `[ui] island_position`; `Top` si no está o no se reconoce.
    pub fn island_position(&self) -> IslandPosition {
        self.island_position
    }

    /// `[ui] accent`; el de por defecto si no está o no se reconoce.
    pub fn accent(&self) -> Accent {
        self.accent
    }

    /// De 1 a 3 entradas, en orden de prioridad.
    pub fn providers(&self) -> &[ProviderConfig] {
        &self.providers
    }

    /// Lee el archivo (normal y de hasta 64 KiB) y lo valida con [`Config::parse`].
    pub fn load(path: &Path) -> Result<Config, ConfigError> {
        let path_buf = || path.to_path_buf();
        let bytes = read_small_file(
            path,
            |_| Ok(()),
            |e| match e {
                ReadError::Io(source) => ConfigError::Io {
                    path: path_buf(),
                    source,
                },
                ReadError::NotAFile => ConfigError::NotAFile { path: path_buf() },
                ReadError::TooLarge => ConfigError::TooLarge { path: path_buf() },
            },
        )?;
        let text = String::from_utf8(bytes).map_err(|_| ConfigError::Parse { line: None })?;
        Config::parse(&text)
    }
}

/// Por qué [`render`] no puede escribir un valor. Nunca lleva el valor.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RenderError {
    /// `index` cuenta desde 0, en el orden de `providers`.
    #[error(
        "el proveedor {} tiene en `{field}` una comilla simple, un salto de línea u otro carácter de control: no se puede guardar",
        .index + 1
    )]
    Unsupported { index: usize, field: &'static str },
}

/// Por qué [`save_config`] no guardó. Ninguna variante lleva valores del archivo.
#[derive(Debug, thiserror::Error)]
pub enum SaveConfigError {
    #[error(transparent)]
    Render(#[from] RenderError),
    /// Lo escrito no es un `config.toml` válido (0 o 4 proveedores, un modelo vacío…).
    #[error(transparent)]
    Invalid(#[from] ConfigError),
    /// Lo escrito se lee distinto de lo que se quería guardar: no se escribe.
    #[error("config.toml no se leería igual que lo que se quiere guardar: no se escribe")]
    Mismatch,
    #[error("no se pudo escribir {}: {source}", path.display())]
    Write { path: PathBuf, source: io::Error },
}

/// `config.toml` a mano (D-19: no se conservan los comentarios), con literales `'…'`, que no
/// tienen escapes: un valor con `'`, salto de línea o control da error en vez de escribirse mal.
pub fn render(providers: &[ProviderConfig], voice: &VoiceConfig) -> Result<String, RenderError> {
    render_with_alerts(providers, voice, &AlertsConfig::default())
}

/// [`render`] con la sección `[alerts]` (F5-U04).
pub fn render_with_alerts(
    providers: &[ProviderConfig],
    voice: &VoiceConfig,
    alerts: &AlertsConfig,
) -> Result<String, RenderError> {
    render_full(providers, voice, alerts, AppsOff::default())
}

/// [`render_with_alerts`] con las apps apagadas (MB-01); `[apps]` solo se escribe si hay alguna.
pub fn render_full(
    providers: &[ProviderConfig],
    voice: &VoiceConfig,
    alerts: &AlertsConfig,
    apps_off: AppsOff,
) -> Result<String, RenderError> {
    let mut out = String::new();
    for (index, p) in providers.iter().enumerate() {
        let literal = |field: &'static str, value: &str| {
            if value.chars().any(|c| c == '\'' || c.is_control()) {
                Err(RenderError::Unsupported { index, field })
            } else {
                Ok(format!("'{value}'"))
            }
        };
        out.push_str("[[providers]]\n");
        out.push_str(&format!("kind = '{}'\n", p.kind.name()));
        out.push_str(&format!("model = {}\n", literal("model", &p.model)?));
        out.push_str(&format!("images = {}\n", p.images));
        if let Some(project) = &p.project {
            out.push_str(&format!("project = {}\n", literal("project", project)?));
        }
        if let Some(location) = &p.location {
            out.push_str(&format!("location = {}\n", literal("location", location)?));
        }
        out.push('\n');
    }
    // Los dos nombres ya están validados (`[A-Za-z0-9._-]`): no necesitan comprobarse aquí.
    out.push_str("[voice]\n");
    out.push_str(&format!("stt = '{}'\n", voice.stt.name()));
    out.push_str(&format!("whisper_model = '{}'\n", voice.whisper_model()));
    out.push_str(&format!("piper_voice = '{}'\n", voice.piper_voice()));
    // `{:?}` de f32 es la forma más corta que se relee igual y siempre lleva punto (TOML float).
    if let Some(threshold) = voice.wake_threshold() {
        out.push_str(&format!("wake_threshold = {threshold:?}\n"));
    }
    for (key, value) in [
        ("length_scale", voice.length_scale()),
        ("noise_scale", voice.noise_scale()),
        ("noise_w", voice.noise_w()),
    ] {
        if let Some(value) = value {
            out.push_str(&format!("{key} = {value:?}\n"));
        }
    }
    // `WatchRepo` ya está validado (`[A-Za-z0-9._-]` y `/`): cabe en un literal `'…'`.
    let items: Vec<String> = alerts
        .watch_repos
        .iter()
        .map(|r| format!("'{r}'"))
        .collect();
    out.push_str(&format!(
        "\n[alerts]\nwatch_repos = [{}]\nbattery = {}\ndisk = {}\nspeak = {}\n",
        items.join(", "),
        alerts.battery,
        alerts.disk,
        alerts.speak
    ));
    if !apps_off.is_empty() {
        let names: Vec<String> = apps_off.iter().map(|a| format!("'{}'", a.name())).collect();
        out.push_str(&format!("\n[apps]\noff = [{}]\n", names.join(", ")));
    }
    Ok(out)
}

/// Guarda `config.toml` (ADR-30) conservando el `[alerts]` y el `[apps]` del archivo:
/// [`ConfigDraft::save`] con los dos a `None`.
pub fn save_config(
    path: &Path,
    providers: &[ProviderConfig],
    voice: &VoiceConfig,
) -> Result<Written, SaveConfigError> {
    ConfigDraft {
        providers,
        voice,
        alerts: None,
        apps_off: None,
        island_position: None,
        accent: None,
        ram_total_mb: None,
    }
    .save(path)
}

/// Lo que se quiere guardar en `config.toml`. `None` conserva lo que hay en el archivo; `Some`
/// escribe eso (vacío incluido, RF-08.11). Quien pase `Some(apps_off)` tiene que haber cargado
/// antes el `[apps]` del archivo: si no, encendería las apps apagadas (R-65).
#[derive(Debug, Clone, Copy)]
pub struct ConfigDraft<'a> {
    pub providers: &'a [ProviderConfig],
    pub voice: &'a VoiceConfig,
    pub alerts: Option<&'a AlertsConfig>,
    pub apps_off: Option<AppsOff>,
    /// `[ui] island_position`: `None` conserva el del archivo; `Some(Top)` lo deja sin `[ui]`.
    pub island_position: Option<IslandPosition>,
    /// `[ui] accent`, con la misma semántica que `island_position`: `None` conserva el del archivo.
    /// Sin la clave, el acento es el de la plataforma ([`Accent::platform_default`]), y ese no se
    /// escribe.
    pub accent: Option<Accent>,
    /// `[ram] total_mb` (dato informativo, W-13b): `None` conserva el del archivo; `Some(n)` lo escribe.
    pub ram_total_mb: Option<u64>,
}

impl ConfigDraft<'_> {
    /// Lo escrito tiene que leerse con [`Config::parse`] igual que lo pedido, o no se escribe nada.
    /// Antes, los bytes que había van a `config.toml.bak` (600), salvo que sean iguales a los
    /// nuevos o no sean un `config.toml` válido: así un guardado sin cambios o un archivo roto no
    /// pisan una copia buena. Uno que no es válido (o que pasa de 64 KiB) va antes a
    /// `config.toml.ilegible` (600) y `Written::unreadable` lo dice; de él se rescatan `[alerts]`,
    /// `[ui]` y `[apps]` (R-65: si `[apps]` no se lee, todas apagadas).
    pub fn save(&self, path: &Path) -> Result<Written, SaveConfigError> {
        self.save_with(path, false)
    }

    /// Como [`save`](Self::save), pero solo si `path` no existe: nunca lo reemplaza ni deja `.bak`.
    /// Si existe, o aparece mientras se guarda, da `Write` con `ErrorKind::AlreadyExists`.
    pub fn save_new(&self, path: &Path) -> Result<Written, SaveConfigError> {
        self.save_with(path, true)
    }

    fn save_with(&self, path: &Path, only_new: bool) -> Result<Written, SaveConfigError> {
        let providers = self.providers;
        let voice = self.voice;
        let previous = if only_new {
            // Basta mirar si existe (un enlace roto también cuenta): no hace falta leerlo.
            let write_error = |source| SaveConfigError::Write {
                path: path.to_path_buf(),
                source,
            };
            match std::fs::symlink_metadata(path) {
                Ok(_) => return Err(write_error(io::Error::from(io::ErrorKind::AlreadyExists))),
                Err(e) if e.kind() == io::ErrorKind::NotFound => Previous::Missing,
                Err(e) => return Err(write_error(e)),
            }
        } else {
            previous_config(path)?
        };
        let bytes = match &previous {
            Previous::Bytes(bytes) => Some(bytes.as_slice()),
            _ => None,
        };
        // CC-03, el `.ok()` justificado: un archivo que no es UTF-8 no es una copia buena (ADR-30
        // no lo pasa a `.bak`); la causa se registra debajo.
        let previous_text = bytes.and_then(|bytes| std::str::from_utf8(bytes).ok());
        let previous_ok = match previous_text.map(Config::parse) {
            Some(Ok(config)) => Some(config),
            // `ConfigError` no lleva valores del archivo, solo la línea.
            Some(Err(e)) => {
                tracing::warn!("el config.toml actual no es válido: {e}");
                None
            }
            None => {
                match &previous {
                    Previous::Missing => {}
                    Previous::Bytes(_) => tracing::warn!("el config.toml actual no es UTF-8"),
                    Previous::TooLarge => {
                        tracing::warn!("el config.toml actual ocupa más de 64 KiB")
                    }
                    Previous::NotRegular => {
                        tracing::warn!("el config.toml actual no es un archivo normal")
                    }
                }
                None
            }
        };
        let exists = !matches!(previous, Previous::Missing);
        let alerts = match (self.alerts, &previous_ok) {
            (Some(alerts), _) => alerts.clone(),
            (None, Some(config)) => config.alerts().clone(),
            (None, None) => kept_section(
                exists,
                previous_text,
                "alerts",
                AlertsConfig::default(),
                "se guarda sin él",
            ),
        };
        let apps_off = match (self.apps_off, &previous_ok) {
            (Some(apps_off), _) => apps_off,
            (None, Some(config)) => config.apps_off(),
            // R-65, falla cerrado: lo que no se puede leer no vuelve a encender ninguna app.
            (None, None) => {
                kept_section(
                    exists,
                    previous_text,
                    "apps",
                    AppsSection { off: AppsOff::ALL },
                    "se guarda con todas las apps apagadas",
                )
                .off
            }
        };
        // Con `None`, un valor desconocido ya se leyó como el de por defecto y se guarda normalizado.
        // Solo si hace falta y una vez: el rescate avisa por el registro.
        let rescued = (previous_ok.is_none()
            && (self.island_position.is_none() || self.accent.is_none()))
        .then(|| {
            UiSection::from_table(&kept_section(
                exists,
                previous_text,
                "ui",
                toml::Table::new(),
                "se guarda con los valores de [ui] por defecto",
            ))
        });
        // Con `rescued == None` y sin archivo válido, `island_position` y `accent` son `Some`:
        // el valor por defecto no se alcanza.
        let island = match (self.island_position, &previous_ok, &rescued) {
            (Some(island), _, _) => island,
            (None, Some(config), _) => config.island_position(),
            (None, None, rescued) => rescued
                .as_ref()
                .map_or_else(Default::default, |u| u.island_position),
        };
        let accent = match (self.accent, &previous_ok, &rescued) {
            (Some(accent), _, _) => accent,
            (None, Some(config), _) => config.accent(),
            (None, None, rescued) => rescued.as_ref().map_or_else(Default::default, |u| u.accent),
        };
        let mut text = render_full(providers, voice, &alerts, apps_off)?;
        // `[ram]` se conserva como `[alerts]` salvo `total_mb`, que el borrador puede fijar; solo se
        // escribe si difiere de lo de por defecto.
        let mut ram = match &previous_ok {
            Some(config) => config.ram().clone(),
            None => kept_section(
                exists,
                previous_text,
                "ram",
                RamConfig::default(),
                "se guarda con los valores de [ram] por defecto",
            ),
        };
        if self.ram_total_mb.is_some() {
            ram.total_mb = self.ram_total_mb;
        }
        let mut ram_keys = String::new();
        if let Some(total) = ram.total_mb {
            ram_keys.push_str(&format!("total_mb = {total}\n"));
        }
        if ram.tope_mb != DEFAULT_TOPE_MB {
            ram_keys.push_str(&format!("tope_mb = {}\n", ram.tope_mb));
        }
        if !ram_keys.is_empty() {
            text.push_str(&format!("\n[ram]\n{ram_keys}"));
        }
        // Como `[apps]`, solo con las claves que no son las de por defecto, y con una sola cabecera.
        let mut ui = String::new();
        if island != IslandPosition::default() {
            ui.push_str(&format!("island_position = \"{}\"\n", island.as_str()));
        }
        if accent != Accent::default() {
            ui.push_str(&format!("accent = \"{}\"\n", accent.as_config_str()));
        }
        if !ui.is_empty() {
            text.push_str(&format!("\n[ui]\n{ui}"));
        }
        let back = Config::parse(&text)?;
        // Red de seguridad: hoy `render` y `parse` son inversas (lo prueba `settings_write.rs`) y no
        // se llega aquí; si un campo nuevo se olvidara en `render`, esto evita guardar otra cosa.
        if back.providers() != providers
            || back.voice() != voice
            || back.alerts() != &alerts
            || back.ram() != &ram
            || back.apps_off() != apps_off
            || back.island_position() != island
            || back.accent() != accent
        {
            return Err(SaveConfigError::Mismatch);
        }
        let fail = |path: &Path| {
            let path = path.to_path_buf();
            move |source| SaveConfigError::Write { path, source }
        };
        let beside = |suffix: &str| {
            let mut name = path.as_os_str().to_owned();
            name.push(suffix);
            PathBuf::from(name)
        };
        let unreadable = beside(".ilegible");
        // M7: un archivo ilegible no es una copia buena para `.bak` (ADR-30), pero se guarda aparte
        // antes de pisarlo, para no perder lo que tenía (sus `watch_repos`, por ejemplo).
        let copied = match previous {
            Previous::Bytes(previous) if previous != text.as_bytes() => {
                let (to, unreadable) = if previous_ok.is_some() {
                    (beside(".bak"), false)
                } else {
                    (unreadable, true)
                };
                let written = write_atomic(&to, &previous, FileAccess::Private, |_| Ok(()))
                    .map_err(fail(&to))?;
                Written {
                    unreadable,
                    ..written
                }
            }
            // Sin leerlo entero en memoria.
            Previous::TooLarge => Written {
                unreadable: true,
                ..copy_atomic(path, &unreadable, FileAccess::Private).map_err(fail(&unreadable))?
            },
            // `NotRegular`: no se abre (un FIFO bloquearía); `write_atomic` lo rechaza sin tocarlo.
            _ => Written {
                dir_synced: true,
                unreadable: false,
                tmp_left: false,
            },
        };
        let written = if only_new {
            write_new(path, text.as_bytes(), FileAccess::Private)
        } else {
            write_atomic(path, text.as_bytes(), FileAccess::Private, |_| Ok(()))
        }
        .map_err(fail(path))?;
        Ok(copied.and(written))
    }
}

/// La sección `key` de un `config.toml` que no vale entero (otra sección rota): si la tabla se lee
/// y la sección es válida, se conserva. Si la sección no vale, o el archivo no se puede leer como
/// TOML, `warn!` y `unreadable`. Sin archivo, o con un archivo sin esa sección, `T::default()`.
fn kept_section<T: serde::de::DeserializeOwned + Default>(
    exists: bool,
    text: Option<&str>,
    key: &str,
    unreadable: T,
    consequence: &str,
) -> T {
    let Some(text) = text else {
        if exists {
            // No es UTF-8, pasa de 64 KiB o no es un archivo normal: la causa ya está registrada.
            tracing::warn!("el config.toml actual no se puede leer ([{key}]): {consequence}");
            return unreadable;
        }
        return T::default();
    };
    match toml::from_str::<toml::Table>(text) {
        Err(e) => {
            // Solo la línea: el mensaje de toml citaría el valor.
            let line = line_note(&toml_error_line(text, &e));
            tracing::warn!("el config.toml actual no es TOML{line} ([{key}]): {consequence}");
            unreadable
        }
        Ok(mut table) => match table.remove(key) {
            None => T::default(),
            Some(value) => match value.try_into::<T>() {
                Ok(section) => section,
                Err(_) => {
                    // Sin el error de toml, que citaría el valor.
                    tracing::warn!("el [{key}] del config.toml actual no es válido: {consequence}");
                    unreadable
                }
            },
        },
    }
}

/// El `config.toml` que había antes de guardar.
enum Previous {
    Missing,
    /// Un archivo normal de hasta [`MAX_FILE_LEN`] bytes.
    Bytes(Vec<u8>),
    /// Un archivo normal más grande: no puede ser válido, pero existe (R-65).
    TooLarge,
    /// Existe y no es un archivo normal (enlace, carpeta, FIFO, dispositivo): `write_atomic` lo
    /// rechazará sin tocar nada.
    NotRegular,
}

/// Mira el `config.toml` que hay; solo «no existe» cuenta como que no hay nada.
fn previous_config(path: &Path) -> Result<Previous, SaveConfigError> {
    let fail = |source| SaveConfigError::Write {
        path: path.to_path_buf(),
        source,
    };
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_file() => {}
        Ok(_) => return Ok(Previous::NotRegular),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Previous::Missing),
        Err(e) => return Err(fail(e)),
    }
    match read_small_file(path, |_| Ok(()), |e| e) {
        Ok(bytes) => Ok(Previous::Bytes(bytes)),
        Err(ReadError::TooLarge) => Ok(Previous::TooLarge),
        // Cambió entre `symlink_metadata` y `open`.
        Err(ReadError::NotAFile) => Ok(Previous::NotRegular),
        Err(ReadError::Io(e)) => Err(fail(e)),
    }
}

/// La regla de `project` y `location` de Vertex (van en la URL): minúsculas, cifras y `signs`, sin
/// empezar por un signo. La comparte `dayana --init-config`.
pub fn check_vertex_chars(
    index: usize,
    field: &'static str,
    value: &str,
    signs: &'static str,
) -> Result<(), ConfigError> {
    let alnum = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    // Empezar por un signo permitiría `.` o `..`, que cambian la ruta de la URL.
    if value.starts_with(alnum) && value.chars().all(|c| alnum(c) || signs.contains(c)) {
        Ok(())
    } else {
        Err(ConfigError::VertexInvalidChars {
            index,
            field,
            signs,
        })
    }
}

/// Por qué [`read_small_file`] no leyó el archivo.
#[derive(Debug)]
pub enum ReadError {
    Io(io::Error),
    NotAFile,
    TooLarge,
}

/// Lee un archivo normal (ni carpeta, ni FIFO, ni dispositivo) de hasta [`MAX_FILE_LEN`]
/// bytes. El tipo y `check` se miran antes de abrir, porque `open` se queda bloqueado en un
/// FIFO, y otra vez sobre el archivo ya abierto, que es el que se lee de verdad.
pub fn read_small_file<E>(
    path: &Path,
    check: impl Fn(&Metadata) -> Result<(), E>,
    fail: impl Fn(ReadError) -> E,
) -> Result<Vec<u8>, E> {
    let checked = |meta: io::Result<Metadata>| {
        let meta = meta.map_err(|e| fail(ReadError::Io(e)))?;
        if !meta.is_file() {
            return Err(fail(ReadError::NotAFile));
        }
        check(&meta)
    };
    // shortcut: queda una carrera entre metadata y open, aceptable porque el atacante sería el mismo usuario; O_NONBLOCK si algún día se usa libc.
    checked(std::fs::metadata(path))?;
    let file = File::open(path).map_err(|e| fail(ReadError::Io(e)))?;
    checked(file.metadata())?;
    let mut bytes = Vec::new();
    // Un byte de más, para distinguir «justo el tope» de «más grande».
    file.take(MAX_FILE_LEN + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| fail(ReadError::Io(e)))?;
    if bytes.len() as u64 > MAX_FILE_LEN {
        return Err(fail(ReadError::TooLarge));
    }
    Ok(bytes)
}

/// Línea (desde 1) donde toml sitúa el error, sin citar el texto.
pub(crate) fn toml_error_line(text: &str, error: &toml::de::Error) -> Option<usize> {
    line_at(text, error.span()?.start)
}

/// Línea (desde 1) del byte `offset` de `text`.
pub(crate) fn line_at(text: &str, offset: usize) -> Option<usize> {
    let before = text.as_bytes().get(..offset)?;
    Some(before.iter().filter(|b| **b == b'\n').count() + 1)
}

pub(crate) fn line_note(line: &Option<usize>) -> String {
    line.map_or_else(String::new, |n| format!(" (línea {n})"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prov(kind: &str) -> String {
        format!("[[providers]]\nkind = \"{kind}\"\nmodel = \"m-{kind}\"\n")
    }

    fn err(text: &str) -> String {
        Config::parse(text).expect_err("debía fallar").to_string()
    }

    #[test]
    fn carga_1_2_y_3_proveedores_conservando_el_orden() {
        let orden = ["groq", "ai_studio", "openrouter"];
        for n in 1..=3 {
            let texto: String = orden[..n].iter().map(|k| prov(k)).collect();
            let c = Config::parse(&texto).expect("válida");
            assert_eq!(c.providers().len(), n);
            let esperados = [
                ProviderKind::Groq,
                ProviderKind::AiStudio,
                ProviderKind::OpenRouter,
            ];
            for (p, e) in c.providers().iter().zip(esperados) {
                assert_eq!(p.kind, e);
            }
        }
    }

    #[test]
    fn images_es_false_por_defecto_y_se_respeta_si_se_indica() {
        let c = Config::parse(&format!(
            "{}images = true\n{}",
            prov("groq"),
            prov("nvidia")
        ))
        .expect("válida");
        assert!(c.providers()[0].images);
        assert!(!c.providers()[1].images);
    }

    #[test]
    fn los_siete_nombres_de_kind_son_validos() {
        for k in ProviderKind::ALL {
            let texto = if k == ProviderKind::Vertex {
                format!("{}project = \"p\"\nlocation = \"l\"\n", prov(k.name()))
            } else {
                prov(k.name())
            };
            let c = Config::parse(&texto).expect("válida");
            assert_eq!(c.providers()[0].kind, k);
        }
        assert_eq!(ProviderKind::AiStudio.name(), "ai_studio");
    }

    #[test]
    fn cero_proveedores_es_error() {
        assert!(err("providers = []\n").contains("entre 1 y 3"));
    }

    #[test]
    fn cuatro_proveedores_es_error() {
        let texto: String = ["groq", "nvidia", "openai", "anthropic"]
            .iter()
            .map(|k| prov(k))
            .collect();
        assert!(err(&texto).contains("entre 1 y 3"));
    }

    #[test]
    fn campo_desconocido_es_error_y_da_su_linea() {
        let texto = format!("{}colour = \"rojo\"\n", prov("groq"));
        assert!(err(&texto).contains("línea 4"));
    }

    #[test]
    fn seccion_de_nivel_superior_desconocida_es_error() {
        let texto = format!("{}\n[wake]\nwake_threshold = 0.5\n", prov("groq"));
        assert!(matches!(
            Config::parse(&texto),
            Err(ConfigError::Parse { line: Some(5) })
        ));
    }

    #[test]
    fn kind_desconocido_es_error_y_da_su_linea() {
        assert!(err(&prov("gemini")).contains("línea 2"));
    }

    #[test]
    fn model_vacio_es_error() {
        let texto = "[[providers]]\nkind = \"groq\"\nmodel = \"\"\n";
        assert!(matches!(
            Config::parse(texto),
            Err(ConfigError::EmptyModel { .. })
        ));
    }

    #[test]
    fn vertex_con_project_y_location_es_valido() {
        let con = format!(
            "{}project = \"p\"\nlocation = \"us-central1\"\n",
            prov("vertex")
        );
        let c = Config::parse(&con).expect("válida");
        assert_eq!(c.providers()[0].project.as_deref(), Some("p"));
        assert_eq!(c.providers()[0].location.as_deref(), Some("us-central1"));
    }

    #[test]
    fn vertex_sin_project_sin_location_o_sin_ninguno_es_error() {
        // La URL de Vertex lleva los dos (F1-U12): ya no se admite "ninguno".
        for extra in ["", "project = \"p\"\n", "location = \"l\"\n"] {
            let texto = format!("{}{extra}", prov("vertex"));
            assert!(
                matches!(
                    Config::parse(&texto),
                    Err(ConfigError::VertexIncomplete { index: 1 })
                ),
                "{extra:?}"
            );
        }
    }

    #[test]
    fn project_o_location_fuera_de_vertex_es_error() {
        for extra in ["project = \"p\"\n", "location = \"l\"\n"] {
            let texto = format!("{}{extra}", prov("groq"));
            assert!(matches!(
                Config::parse(&texto),
                Err(ConfigError::VertexOnlyField { .. })
            ));
        }
    }

    #[test]
    fn load_lee_un_archivo_y_si_no_existe_el_error_lleva_la_ruta() {
        let dir = tempfile::tempdir().expect("tmp");
        let ruta = dir.path().join("config.toml");
        std::fs::write(&ruta, prov("groq")).expect("escribir");
        assert_eq!(Config::load(&ruta).expect("carga").providers().len(), 1);

        let falta = dir.path().join("no-existe.toml");
        let e = Config::load(&falta).expect_err("falta").to_string();
        assert!(e.contains("no-existe.toml"));
    }

    #[test]
    fn load_rechaza_un_archivo_de_64_kib_o_mas() {
        let dir = tempfile::tempdir().expect("tmp");
        let ruta = dir.path().join("config.toml");
        for (relleno, cabe) in [(64 * 1024 - 100, true), (64 * 1024, false)] {
            let texto = format!("{}# {}\n", prov("groq"), "x".repeat(relleno));
            std::fs::write(&ruta, &texto).expect("escribir");
            let r = Config::load(&ruta);
            if cabe {
                assert!(r.is_ok(), "{} bytes: {r:?}", texto.len());
            } else {
                assert!(
                    matches!(&r, Err(ConfigError::TooLarge { .. })),
                    "{} bytes: {r:?}",
                    texto.len()
                );
            }
        }
    }

    #[test]
    fn load_acepta_justo_64_kib_y_rechaza_un_byte_mas() {
        // B1 de la G2: el tope es «hasta 64 KiB», no «menos de».
        let dir = tempfile::tempdir().expect("tmp");
        let ruta = dir.path().join("config.toml");
        let cabeza = format!("{}# ", prov("groq"));
        for (largo, cabe) in [(64 * 1024, true), (64 * 1024 + 1, false)] {
            let texto = format!("{cabeza}{}\n", "x".repeat(largo - cabeza.len() - 1));
            assert_eq!(texto.len(), largo);
            std::fs::write(&ruta, &texto).expect("escribir");
            let r = Config::load(&ruta);
            assert_eq!(r.is_ok(), cabe, "{largo} bytes: {r:?}");
            if !cabe {
                assert!(matches!(&r, Err(ConfigError::TooLarge { .. })), "{r:?}");
            }
        }
    }

    #[test]
    fn load_rechaza_una_carpeta_o_un_dispositivo() {
        let dir = tempfile::tempdir().expect("tmp");
        #[cfg(unix)]
        let rutas = [dir.path(), Path::new("/dev/null")];
        #[cfg(not(unix))]
        let rutas = [dir.path()];
        for ruta in rutas {
            let r = Config::load(ruta);
            assert!(
                matches!(&r, Err(ConfigError::NotAFile { .. })),
                "{}: {r:?}",
                ruta.display()
            );
        }
    }

    #[test]
    fn load_de_un_archivo_que_no_es_utf8_es_parse_sin_linea() {
        let dir = tempfile::tempdir().expect("tmp");
        let ruta = dir.path().join("config.toml");
        std::fs::write(&ruta, b"kind = \"\xff\"\n").expect("escribir");
        assert!(matches!(
            Config::load(&ruta),
            Err(ConfigError::Parse { line: None })
        ));
    }

    #[test]
    fn clave_pegada_en_config_da_error_con_la_linea_sin_el_valor() {
        let texto = format!("{}api_key = \"sk-SECRETO\"\n", prov("groq"));
        let e = err(&texto);
        assert!(e.contains("línea 4"), "{e}");
        assert!(!e.contains("sk-SECRETO"), "filtra el valor: {e}");
    }

    #[test]
    fn una_clave_en_cualquier_sitio_del_config_no_sale_en_el_error() {
        let k = "sk-secreta-123";
        for texto in [
            // Tipo incorrecto: serde citaría `invalid type: string "sk-…"`.
            format!("{}images = \"{k}\"\n", prov("groq")),
            // Variante desconocida: `unknown variant `sk-…``.
            format!("[[providers]]\nkind = \"{k}\"\nmodel = \"m\"\n"),
            // Como nombre de campo: `unknown field `sk-…``.
            format!("{}{k} = 1\n", prov("groq")),
        ] {
            let e = err(&texto);
            assert!(!e.contains(k), "filtra la clave: {e}");
            assert!(e.contains("línea"), "{e}");
        }
    }

    #[test]
    fn model_solo_con_espacios_o_tabulador_es_vacio() {
        for model in ["   ", "\\t"] {
            let texto = format!("[[providers]]\nkind = \"groq\"\nmodel = \"{model}\"\n");
            assert!(
                matches!(Config::parse(&texto), Err(ConfigError::EmptyModel { .. })),
                "model = {model:?}"
            );
        }
    }

    #[test]
    fn el_error_senala_el_indice_y_el_kind_de_la_entrada_culpable() {
        let texto = format!("{}{}project = \"p\"\n", prov("groq"), prov("vertex"));
        assert!(matches!(
            Config::parse(&texto),
            Err(ConfigError::VertexIncomplete { index: 2 })
        ));
        let texto = format!(
            "{}{}[[providers]]\nkind = \"nvidia\"\nmodel = \"\"\n",
            prov("groq"),
            prov("ai_studio")
        );
        assert!(matches!(
            Config::parse(&texto),
            Err(ConfigError::EmptyModel {
                index: 3,
                kind: "nvidia"
            })
        ));
    }

    #[test]
    fn vertex_con_project_o_location_en_blanco_es_incompleto() {
        for extra in [
            "project = \"  \"\nlocation = \"l\"\n",
            "project = \"p\"\nlocation = \"\"\n",
            "project = \"\"\nlocation = \" \"\n",
        ] {
            let texto = format!("{}{extra}", prov("vertex"));
            assert!(
                matches!(
                    Config::parse(&texto),
                    Err(ConfigError::VertexIncomplete { index: 1 })
                ),
                "{extra}"
            );
        }
    }

    #[test]
    fn vertex_rechaza_caracteres_que_romperian_la_url_y_nombra_el_campo() {
        for malo in ["x/../y", "a?b"] {
            for (campo, texto) in [
                (
                    "project",
                    format!("project = \"{malo}\"\nlocation = \"us-central1\"\n"),
                ),
                (
                    "location",
                    format!("project = \"p\"\nlocation = \"{malo}\"\n"),
                ),
            ] {
                let texto = format!("{}{}{texto}", prov("groq"), prov("vertex"));
                let r = Config::parse(&texto);
                assert!(
                    matches!(&r, Err(ConfigError::VertexInvalidChars { index: 2, field, .. }) if *field == campo),
                    "{campo} = {malo:?}: {r:?}"
                );
                let e = r.expect_err("debía fallar").to_string();
                assert!(e.contains(campo) && e.contains("proveedor 2"), "{e}");
            }
        }
        // Un ID de proyecto con dominio es válido.
        let bueno = format!(
            "{}project = \"ejemplo.com:mi-proyecto-1\"\nlocation = \"europe-west4\"\n",
            prov("vertex")
        );
        assert!(Config::parse(&bueno).is_ok());
    }

    #[test]
    fn vertex_rechaza_project_o_location_que_empiezan_por_un_signo() {
        let casos = [
            ("project", ".."),
            ("project", "."),
            ("project", "-x"),
            ("project", ":x"),
            ("location", "-x"),
        ];
        for (campo, malo) in casos {
            let (project, location) = if campo == "project" {
                (malo, "us-central1")
            } else {
                ("p", malo)
            };
            let texto = format!(
                "{}project = \"{project}\"\nlocation = \"{location}\"\n",
                prov("vertex")
            );
            let r = Config::parse(&texto);
            assert!(
                matches!(&r, Err(ConfigError::VertexInvalidChars { index: 1, field, .. }) if *field == campo),
                "{campo} = {malo:?}: {r:?}"
            );
        }
    }

    #[test]
    fn all_esta_sincronizado_con_las_variantes() {
        // `match` exhaustivo sin `_`: una variante nueva no compila hasta darle aquí su
        // posición, que debe ser la misma que en `ProviderKind::ALL` (añádela allí también).
        fn posicion(k: ProviderKind) -> usize {
            match k {
                ProviderKind::Nvidia => 0,
                ProviderKind::OpenRouter => 1,
                ProviderKind::AiStudio => 2,
                ProviderKind::Vertex => 3,
                ProviderKind::OpenAi => 4,
                ProviderKind::Anthropic => 5,
                ProviderKind::Groq => 6,
            }
        }
        for (i, k) in ProviderKind::ALL.into_iter().enumerate() {
            assert_eq!(posicion(k), i, "{k:?}");
        }
    }

    // ---- F3-U01d: sección [voice] ----

    /// `[voice]` queda en la línea 5; lo que viene después, desde la 6.
    fn con_voice(cuerpo: &str) -> String {
        format!("{}\n[voice]\n{cuerpo}", prov("groq"))
    }

    #[test]
    fn sin_voice_los_valores_por_defecto_son_groq_y_small_q5_1() {
        let c = Config::parse(&prov("groq")).expect("válida");
        assert_eq!(c.voice().stt, SttChoice::Groq);
        assert_eq!(c.voice().whisper_model(), "ggml-small-q5_1.bin");
        assert_eq!(DEFAULT_WHISPER_MODEL, "ggml-small-q5_1.bin");
    }

    #[test]
    fn voice_vacio_o_a_medias_rellena_lo_que_falta() {
        let c = Config::parse(&con_voice("")).expect("[voice] vacío");
        assert_eq!(c.voice().stt, SttChoice::Groq);
        assert_eq!(c.voice().whisper_model(), DEFAULT_WHISPER_MODEL);
        let c = Config::parse(&con_voice("stt = \"local\"\n")).expect("solo stt");
        assert_eq!(c.voice().stt, SttChoice::Local);
        assert_eq!(c.voice().whisper_model(), DEFAULT_WHISPER_MODEL);
        let c = Config::parse(&con_voice("whisper_model = \"otro.bin\"\n")).expect("solo modelo");
        assert_eq!(c.voice().stt, SttChoice::Groq);
        assert_eq!(c.voice().whisper_model(), "otro.bin");
    }

    #[test]
    fn cada_valor_de_stt_se_acepta() {
        for (valor, esperado) in [
            ("groq", SttChoice::Groq),
            ("local", SttChoice::Local),
            ("nvidia", SttChoice::Nvidia),
            ("openrouter", SttChoice::OpenRouter),
        ] {
            let c = Config::parse(&con_voice(&format!("stt = \"{valor}\"\n"))).expect(valor);
            assert_eq!(c.voice().stt, esperado, "{valor}");
        }
    }

    // ---- F3-U04b: wake_threshold ----

    #[test]
    fn sin_wake_threshold_es_none() {
        let c = Config::parse(&con_voice("")).expect("[voice] vacío");
        assert_eq!(c.voice().wake_threshold(), None);
        assert_eq!(VoiceConfig::default().wake_threshold(), None);
    }

    #[test]
    fn wake_threshold_en_voice_se_lee() {
        let c = Config::parse(&con_voice("wake_threshold = 0.5\n")).expect("válida");
        assert_eq!(c.voice().wake_threshold(), Some(0.5));
    }

    #[test]
    fn wake_threshold_no_finito_o_de_texto_es_error_en_su_linea_y_sin_citar_el_valor() {
        for cuerpo in [
            "wake_threshold = nan\n",
            "wake_threshold = inf\n",
            "wake_threshold = -inf\n",
            "wake_threshold = \"0.5\"\n",
        ] {
            let e = err(&con_voice(cuerpo));
            assert!(e.contains("línea 6"), "{cuerpo:?}: {e}");
            assert!(!e.contains("0.5"), "filtra el valor: {e}");
        }
    }

    #[test]
    fn wake_threshold_fuera_de_rango_si_parsea_el_rango_no_es_de_config() {
        for (cuerpo, esperado) in [("0.2", 0.2), ("0.96", 0.96)] {
            let c =
                Config::parse(&con_voice(&format!("wake_threshold = {cuerpo}\n"))).expect(cuerpo);
            assert_eq!(c.voice().wake_threshold(), Some(esperado), "{cuerpo}");
        }
    }

    #[test]
    fn el_umbral_fuera_de_rango_lo_acepta_serde_y_lo_rechaza_el_constructor() {
        // M5 de la G2: la asimetría es a propósito (decisión del orquestador en MB-01).
        let c = Config::parse(&con_voice("wake_threshold = 0.1\n")).expect("serde lo acepta");
        assert_eq!(c.voice().wake_threshold(), Some(0.1));
        assert_eq!(
            VoiceConfig::default().with_wake_threshold(Some(0.1)),
            Err(InvalidVoice)
        );
    }

    #[test]
    fn render_de_wake_threshold_va_y_vuelve_y_none_no_lo_escribe() {
        for (cuerpo, valor) in [
            ("0.5", 0.5_f32),
            ("0.84", 0.84),
            ("0.3", 0.3),
            ("0.95", 0.95),
            ("0.1", 0.1),
        ] {
            let c =
                Config::parse(&con_voice(&format!("wake_threshold = {cuerpo}\n"))).expect(cuerpo);
            let texto = render(c.providers(), c.voice()).expect("render");
            assert!(
                texto.contains(&format!("wake_threshold = {cuerpo}\n")),
                "{texto}"
            );
            let back = Config::parse(&texto).expect("se relee");
            // f32 exacto: el valor escrito se relee bit a bit igual.
            assert_eq!(
                back.voice().wake_threshold().map(f32::to_bits),
                Some(valor.to_bits()),
                "{cuerpo}"
            );
        }
        let c = Config::parse(&con_voice("")).expect("válida");

        let sin = render(c.providers(), &VoiceConfig::default()).expect("render");
        assert!(!sin.contains("wake_threshold"), "{sin}");
        let back = Config::parse(&sin).expect("se relee");
        assert_eq!(back.voice().wake_threshold(), None);
    }

    #[test]
    fn voice_no_cambia_los_proveedores() {
        let c = Config::parse(&con_voice("stt = \"local\"\n")).expect("válida");
        assert_eq!(c.providers().len(), 1);
        assert_eq!(c.providers()[0].kind, ProviderKind::Groq);
    }

    #[test]
    fn stt_o_campo_desconocido_es_error_en_su_linea_y_sin_citar_el_valor() {
        let secreto = "sk-secreta-123";
        for cuerpo in [
            format!("stt = \"{secreto}\"\n"),
            "stt = \"Groq\"\n".to_string(), // mayúsculas: no es un valor
            "stt = \"\"\n".to_string(),
            "stt = 3\n".to_string(),
            format!("{secreto} = 1\n"),
        ] {
            let e = err(&con_voice(&cuerpo));
            assert!(e.contains("línea 6"), "{cuerpo:?}: {e}");
            assert!(!e.contains(secreto), "filtra el valor: {e}");
        }
    }

    #[test]
    fn whisper_model_no_valido_es_error_en_su_linea_y_sin_citar_el_valor() {
        let largo = "a".repeat(MAX_FILE_NAME_LEN + 1);
        for valor in [
            "",
            ".",
            "..",
            "../SECRETO.bin",
            "SECRETO/x.bin",
            "/etc/SECRETO",
            "a\\\\SECRETO", // `\\` en TOML es una barra invertida
            "SECRETO con espacio",
            "SECRETOñ.bin",
            "SECRETO:x",
            "SECRETO\\nx", // salto de línea
            "SECRETO\\u0000x",
            "SECRETO*.bin",
            largo.as_str(),
        ] {
            let e = err(&con_voice(&format!("whisper_model = \"{valor}\"\n")));
            assert!(e.contains("línea 6"), "{valor:?}: {e}");
            assert!(!e.contains("SECRETO"), "filtra el valor {valor:?}: {e}");
            assert!(!e.contains(&largo), "filtra el valor largo: {e}");
        }
        // un número no es un nombre
        assert!(err(&con_voice("whisper_model = 5\n")).contains("línea 6"));
    }

    #[test]
    fn whisper_model_acepta_los_limites_y_los_caracteres_permitidos() {
        let justo = "a".repeat(MAX_FILE_NAME_LEN);
        for valor in [
            "a",
            "ggml-small-q5_1.bin",
            "Model_V2.3-final.BIN",
            "0",
            ".oculto", // empieza por punto pero no es `.` ni `..`
            "...",
            justo.as_str(),
        ] {
            let c = Config::parse(&con_voice(&format!("whisper_model = \"{valor}\"\n")))
                .unwrap_or_else(|e| panic!("{valor:?}: {e}"));
            assert_eq!(c.voice().whisper_model(), valor);
        }
    }

    #[test]
    fn el_mensaje_de_parse_lista_tambien_los_campos_de_voice() {
        let e = err("providers = 5\n");
        for campo in [
            "kind",
            "model",
            "images",
            "project",
            "location",
            "stt",
            "whisper_model",
            "wake_threshold",
        ] {
            assert!(e.contains(campo), "falta {campo}: {e}");
        }
    }

    #[test]
    fn dos_secciones_voice_son_un_error() {
        let texto = format!(
            "{}\n[voice]\nstt = \"local\"\n[voice]\nstt = \"groq\"\n",
            prov("groq")
        );
        assert!(matches!(
            Config::parse(&texto),
            Err(ConfigError::Parse { line: Some(_) })
        ));
    }

    // ---- F3-U05: piper_voice ----

    #[test]
    fn piper_voice_por_defecto_es_daniela() {
        assert_eq!(DEFAULT_PIPER_VOICE, "es_AR-daniela-high");
        let c = Config::parse(&prov("groq")).expect("sin [voice]");
        // Literal (no la constante): fija la voz por defecto cuando falta `piper_voice` (P-18).
        assert_eq!(c.voice().piper_voice(), "es_AR-daniela-high");
        let c = Config::parse(&con_voice("")).expect("[voice] vacío");
        assert_eq!(c.voice().piper_voice(), DEFAULT_PIPER_VOICE);
        let c = Config::parse(&con_voice("stt = \"local\"\n")).expect("solo stt");
        assert_eq!(c.voice().piper_voice(), DEFAULT_PIPER_VOICE);
        assert_eq!(VoiceConfig::default().piper_voice(), DEFAULT_PIPER_VOICE);
    }

    #[test]
    fn piper_voice_valido_se_respeta_y_no_toca_whisper_model() {
        let largo = "a".repeat(MAX_FILE_NAME_LEN);
        for valor in [
            "es_ES-davefx-medium",
            "a",
            "Voz_2.1-x",
            ".oculta",
            largo.as_str(),
        ] {
            let c = Config::parse(&con_voice(&format!("piper_voice = \"{valor}\"\n")))
                .unwrap_or_else(|e| panic!("{valor:?}: {e}"));
            assert_eq!(c.voice().piper_voice(), valor);
            assert_eq!(c.voice().whisper_model(), DEFAULT_WHISPER_MODEL);
        }
    }

    #[test]
    fn piper_voice_no_valido_es_error_en_su_linea_y_sin_citar_el_valor() {
        let largo = "a".repeat(MAX_FILE_NAME_LEN + 1);
        for valor in [
            "",
            ".",
            "..",
            "../SECRETO",
            "SECRETO/x",
            "/etc/SECRETO",
            "SECRETO con espacio",
            "SECRETOñ",
            "SECRETO\\nx",
            "SECRETO\\u0000x",
            largo.as_str(),
        ] {
            let e = err(&con_voice(&format!("piper_voice = \"{valor}\"\n")));
            assert!(e.contains("línea 6"), "{valor:?}: {e}");
            assert!(!e.contains("SECRETO"), "filtra el valor {valor:?}: {e}");
        }
        assert!(err(&con_voice("piper_voice = 5\n")).contains("línea 6"));
    }

    #[test]
    fn el_mensaje_de_parse_lista_piper_voice() {
        assert!(err("providers = 5\n").contains("piper_voice"));
    }
    // ---- MB-01 (RF-06.7): length_scale, noise_scale, noise_w y los constructores ----
    //
    // CONTRATO MB-01 (para `gan-generator`), en este módulo:
    // - `VoiceConfig::{length_scale, noise_scale, noise_w}(&self) -> Option<f32>`; `None` por defecto
    //   (Piper usa los de la voz). Claves de `[voice]` con el mismo nombre. Rangos (arquitectura §6.5):
    //   `LENGTH_SCALE_RANGE` 0.5..=2.0, `NOISE_SCALE_RANGE` 0.0..=1.5 y `NOISE_W_RANGE` 0.0..=1.5
    //   (`pub const`, `RangeInclusive<f32>`). NaN, infinito o fuera de rango: error con serde (línea
    //   de la clave, sin citar el valor) y `Err(InvalidVoice)` en los constructores.
    // - `pub const WAKE_THRESHOLD_RANGE: RangeInclusive<f32> = 0.30..=0.95` aquí; `dayana-voice`
    //   la importa y borra la suya.
    // - Constructores (`#[must_use]` sobre el `Result`), valor por valor, sin mutar `self`:
    //   `with_piper_voice(self, &str) -> Result<VoiceConfig, InvalidVoice>` (misma regla que serde),
    //   `with_wake_threshold(self, Option<f32>) -> Result<VoiceConfig, InvalidVoice>` (finito y
    //   dentro de `WAKE_THRESHOLD_RANGE`; `None` borra el umbral) y
    //   `with_speech(self, length: Option<f32>, noise: Option<f32>, noise_w: Option<f32>) ->
    //   Result<VoiceConfig, InvalidVoice>`. `InvalidVoice`: `Debug + Display + Error`, sin el valor.
    // - `render` escribe las tres claves solo si están puestas (`{:?}` de f32).
    // - El mensaje de `ConfigError::Parse` lista también `length_scale, noise_scale, noise_w`, `[apps]: off`
    //   y `battery, disk, speak`.
    // - serde de `wake_threshold` NO cambia: solo exige finito (prueba de arriba); el rango es del
    //   constructor y de `DtwDetector::load`.

    #[test]
    fn speech_params_son_none_por_defecto() {
        for v in [
            Config::parse(&con_voice(""))
                .expect("[voice] vacío")
                .voice()
                .clone(),
            VoiceConfig::default(),
        ] {
            assert_eq!(
                (v.length_scale(), v.noise_scale(), v.noise_w()),
                (None, None, None)
            );
        }
    }

    #[test]
    fn speech_params_otros_limites_y_un_entero_toml() {
        let c = Config::parse(&con_voice(
            "length_scale = 1\nnoise_scale = 1.5\nnoise_w = 0.0\n",
        ))
        .expect("límites");
        let v = c.voice();
        assert_eq!(
            (v.length_scale(), v.noise_scale(), v.noise_w()),
            (Some(1.0), Some(1.5), Some(0.0))
        );
    }

    #[test]
    fn cada_app_esta_una_vez_en_all_con_su_bit_y_su_nombre() {
        // A2 de la G2: `AppsOff::ALL` tiene que apagarlas todas (R-65).
        let mut bits = Vec::new();
        for (i, app) in App::ALL.into_iter().enumerate() {
            assert_eq!(App::ALL.iter().filter(|a| **a == app).count(), 1, "{app:?}");
            assert_eq!(app as usize, i, "{app:?}: el bit es su posición en ALL");
            assert!(!bits.contains(&app.bit()), "{app:?}");
            bits.push(app.bit());
            assert!(AppsOff::ALL.is_off(app), "{app:?}");
            let texto = format!("{}\n[apps]\noff = ['{}']\n", prov("groq"), app.name());
            let leida = Config::parse(&texto).expect("nombre válido").apps_off();
            assert_eq!(leida.iter().collect::<Vec<_>>(), vec![app]);
        }
        assert_eq!(AppsOff::ALL.iter().count(), App::ALL.len());
        assert_eq!(
            AppsOff::ALL,
            App::ALL.into_iter().fold(AppsOff::default(), AppsOff::with)
        );
    }

    #[test]
    fn speech_params_validos_se_leen_incluidos_los_limites() {
        let c = Config::parse(&con_voice(
            "length_scale = 0.5\nnoise_scale = 0.0\nnoise_w = 1.5\n",
        ))
        .expect("límites");
        let v = c.voice();
        assert_eq!(
            (v.length_scale(), v.noise_scale(), v.noise_w()),
            (Some(0.5), Some(0.0), Some(1.5))
        );
        let c = Config::parse(&con_voice("length_scale = 2.0\nnoise_scale = 1.5\n")).expect("máx");
        assert_eq!(
            (c.voice().length_scale(), c.voice().noise_scale()),
            (Some(2.0), Some(1.5))
        );
    }

    #[test]
    fn speech_params_no_validos_son_error_con_serde_en_su_linea_y_sin_citar_el_valor() {
        for cuerpo in [
            "length_scale = nan\n",
            "length_scale = inf\n",
            "length_scale = -inf\n",
            "length_scale = 0.49\n",
            "length_scale = 2.01\n",
            "length_scale = 0.0\n",
            "length_scale = \"1.0\"\n",
            "noise_scale = -0.01\n",
            "noise_scale = 1.51\n",
            "noise_scale = nan\n",
            "noise_w = -0.01\n",
            "noise_w = 1.51\n",
            "noise_w = inf\n",
        ] {
            let e = err(&con_voice(cuerpo));
            assert!(e.contains("línea 6"), "{cuerpo:?}: {e}");
        }
    }

    #[test]
    fn with_speech_acepta_validos_y_none_y_rechaza_lo_demas() {
        let base = VoiceConfig::default();
        let v = base
            .clone()
            .with_speech(Some(1.2), Some(0.3), Some(0.8))
            .expect("válidos");
        assert_eq!(
            (v.length_scale(), v.noise_scale(), v.noise_w()),
            (Some(1.2), Some(0.3), Some(0.8))
        );
        let v = v.with_speech(None, None, None).expect("None borra");
        assert_eq!(
            (v.length_scale(), v.noise_scale(), v.noise_w()),
            (None, None, None)
        );
        for (l, n, w) in [
            (Some(f32::NAN), None, None),
            (Some(f32::INFINITY), None, None),
            (Some(0.49), None, None),
            (Some(2.01), None, None),
            (None, Some(f32::NEG_INFINITY), None),
            (None, Some(-0.01), None),
            (None, Some(1.51), None),
            (None, None, Some(f32::NAN)),
            (None, None, Some(1.51)),
            (Some(1.0), Some(0.5), Some(-1.0)), // uno malo basta
        ] {
            let e = base.clone().with_speech(l, n, w).expect_err("debía fallar");
            assert!(!format!("{e} {e:?}").contains("NaN"), "no cita el valor");
        }
    }

    #[test]
    fn with_wake_threshold_valida_finito_y_rango_y_none_lo_borra() {
        assert!(WAKE_THRESHOLD_RANGE.contains(&0.30) && WAKE_THRESHOLD_RANGE.contains(&0.95));
        assert_eq!(WAKE_THRESHOLD_RANGE, 0.30..=0.95);
        for ok in [0.30, 0.5, 0.95] {
            let v = VoiceConfig::default()
                .with_wake_threshold(Some(ok))
                .expect("en rango");
            assert_eq!(v.wake_threshold(), Some(ok));
        }
        let v = VoiceConfig::default()
            .with_wake_threshold(Some(0.5))
            .expect("en rango");
        assert_eq!(
            v.with_wake_threshold(None).expect("None").wake_threshold(),
            None
        );
        for mal in [
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            0.29,
            0.96,
            -1.0,
            0.0,
        ] {
            assert!(
                VoiceConfig::default()
                    .with_wake_threshold(Some(mal))
                    .is_err(),
                "{mal}"
            );
        }
    }

    #[test]
    fn with_piper_voice_usa_la_misma_regla_que_serde() {
        let v = VoiceConfig::default()
            .with_piper_voice("es_ES-davefx-medium")
            .expect("válida");
        assert_eq!(v.piper_voice(), "es_ES-davefx-medium");
        let largo = "a".repeat(MAX_FILE_NAME_LEN + 1);
        for mal in [
            "",
            ".",
            "..",
            "a/b",
            "../x",
            "a b",
            "ñ",
            "a\0b",
            largo.as_str(),
        ] {
            assert!(
                VoiceConfig::default().with_piper_voice(mal).is_err(),
                "{mal:?}"
            );
        }
        // Un fallo no deja nada a medias: `with_*` consume `self`, así que se prueba con un clon.
        let base = VoiceConfig::default();
        assert!(base.clone().with_piper_voice("a/b").is_err());
        assert_eq!(base.piper_voice(), DEFAULT_PIPER_VOICE);
    }

    #[test]
    fn los_builders_conservan_lo_demas_y_hacen_ida_y_vuelta_por_render() {
        let v = Config::parse(&con_voice(
            "stt = \"local\"\nwhisper_model = \"otro.bin\"\n",
        ))
        .expect("válida")
        .voice()
        .clone()
        .with_piper_voice("mi-voz")
        .and_then(|v| v.with_wake_threshold(Some(0.6)))
        .and_then(|v| v.with_speech(Some(1.25), Some(0.4), Some(0.9)))
        .expect("válidos");
        assert_eq!(v.stt, SttChoice::Local);
        assert_eq!(v.whisper_model(), "otro.bin");
        let proveedores = Config::parse(&prov("groq"))
            .expect("válida")
            .providers()
            .to_vec();
        let texto = render(&proveedores, &v).expect("render");
        for clave in ["length_scale = 1.25", "noise_scale = 0.4", "noise_w = 0.9"] {
            assert!(texto.contains(clave), "{clave}: {texto}");
        }
        assert_eq!(Config::parse(&texto).expect("relee").voice(), &v, "{texto}");
        // Sin ellos no se escriben.
        let sin = render(&proveedores, &VoiceConfig::default()).expect("render");
        assert!(
            !sin.contains("length_scale") && !sin.contains("noise"),
            "{sin}"
        );
    }

    #[test]
    fn el_mensaje_de_parse_lista_los_parametros_de_habla_y_apps() {
        let e = err("providers = 5\n");
        for campo in [
            "length_scale",
            "noise_scale",
            "noise_w",
            "[apps]",
            "off",
            "battery",
            "disk",
            "speak",
        ] {
            assert!(e.contains(campo), "falta {campo}: {e}");
        }
    }
}
