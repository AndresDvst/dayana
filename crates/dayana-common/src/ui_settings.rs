//! Lógica pura y textos de Ajustes (proveedores, claves, voz, apps, avisos, isla, acento y el plan
//! de guardado), que comparten la ventana de GTK y la de Windows (W-11b). Movidos de `dayana-ui`
//! sin cambiar la conducta.

use std::path::Path;

use crate::accent::{Accent, Rgb, VIOLET};
use crate::config::{
    DEFAULT_WAKE_THRESHOLD, LENGTH_SCALE_RANGE, NOISE_SCALE_RANGE, NOISE_W_RANGE, VoiceConfig,
    WAKE_THRESHOLD_RANGE, is_voice_name,
};
use crate::island::IslandPosition;
use crate::ui_text::{one_line, provider_label, strip_unsafe};

/// El texto de `Providers` de la fila `index`, solo si en esa posición está en marcha el mismo
/// tipo con el mismo modelo (tal cual, sin recortar). Sin limpiar: lo limpia la vista.
pub fn provider_status(
    index: usize,
    kind: crate::config::ProviderKind,
    model: &str,
    live: &[(String, String, String)],
) -> Option<String> {
    live.get(index)
        .filter(|(name, live_model, _)| name == kind.name() && live_model == model)
        .map(|(_, _, status)| status.clone())
}

/// El proveedor cuya clave usa el Whisper elegido; `None` con el local.
pub fn stt_provider(
    choice: crate::config::SttChoice,
) -> Option<(crate::config::ProviderKind, &'static str)> {
    use crate::config::{ProviderKind, SttChoice};
    match choice {
        SttChoice::Local => None,
        SttChoice::Groq => Some((ProviderKind::Groq, "Groq")),
        SttChoice::OpenRouter => Some((ProviderKind::OpenRouter, "OpenRouter")),
        SttChoice::Nvidia => Some((ProviderKind::Nvidia, "Nvidia")),
    }
}

/// El aviso bajo `[voice].stt` (F3-U07b): con un Whisper remoto, el audio de la frase sale del
/// PC; si además falta su clave, también se dice. `has_key` es `None` si no se pudo leer
/// `secrets.toml`: entonces no se afirma que falte. `None` con el local.
pub fn stt_warning(choice: crate::config::SttChoice, has_key: Option<bool>) -> Option<String> {
    let (_, name) = stt_provider(choice)?;
    let mut text = format!("Con {name}, el audio de la frase sale del PC.");
    if has_key == Some(false) {
        text.push_str(&format!(" Además, falta la clave de {name}."));
    }
    Some(text)
}

/// `first` y después cada nota, en frases separadas.
pub fn with_notes(first: &str, notes: &[String]) -> String {
    let mut text = first.to_owned();
    for note in notes {
        text.push_str(&format!(" {note}."));
    }
    text
}

/// El aviso de un guardado cuya carpeta no se pudo sincronizar; `None` si todo se confirmó.
pub fn save_outcome(written: crate::fsutil::Written) -> Option<String> {
    let mut notes = Vec::new();
    if written.unreadable {
        notes.push(
            "El config.toml de antes no se pudo leer: quedó copiado en config.toml.ilegible y se \
             rescató lo que se pudo",
        );
    }
    if !written.dir_synced {
        notes.push("Guardado; no se pudo confirmar en disco");
    }
    (!notes.is_empty()).then(|| notes.join(". "))
}

/// «Añadir» mientras haya menos de 3 proveedores.
pub fn can_add(rows: usize) -> bool {
    rows < 3
}

/// El tooltip de «Añadir» cuando está apagado (AR-10d); encendido, ninguno.
pub fn add_tooltip(rows: usize) -> Option<&'static str> {
    (!can_add(rows)).then_some("Como mucho 3 proveedores (uno principal y dos de respaldo)")
}

/// La primera fila sin modelo y qué decir (AR-20): sin modelo, el proveedor no arranca.
pub fn missing_model(models: &[&str]) -> Option<(usize, String)> {
    let i = models.iter().position(|m| m.trim().is_empty())?;
    Some((
        i,
        format!(
            "Escribe el modelo del proveedor {} (por ejemplo, el id que da la página de modelos de NVIDIA)",
            i + 1
        ),
    ))
}

/// «Quitar» mientras quede más de uno.
pub fn can_remove(rows: usize) -> bool {
    rows > 1
}

/// La posición nueva de la fila `i` al subirla; en el borde o fuera de rango no cambia.
pub fn move_up(i: usize, rows: usize) -> usize {
    if i > 0 && i < rows { i - 1 } else { i }
}

/// La posición nueva de la fila `i` al bajarla; en el borde o fuera de rango no cambia.
pub fn move_down(i: usize, rows: usize) -> usize {
    if i + 1 < rows { i + 1 } else { i }
}

/// El estado de la clave de un proveedor. Solo recibe si existe (`None`: no se pudo leer
/// `secrets.toml`), nunca el valor.
pub fn key_subtitle(configured: Option<bool>) -> &'static str {
    match configured {
        Some(true) => "configurada ✓",
        Some(false) => "sin clave",
        None => "no se pudo leer",
    }
}

/// El estado en vivo de la fila: el de `Providers` si coincide; si no hay datos del demonio,
/// se dice; si los hay pero no coinciden, que no está en marcha así.
pub fn live_status(
    index: usize,
    kind: crate::config::ProviderKind,
    model: &str,
    live: &[(String, String, String)],
) -> String {
    if live.is_empty() {
        return "Sin datos de Dayana ahora".to_owned();
    }
    provider_status(index, kind, model, live).map_or_else(
        || "No está en marcha con este tipo y este modelo".to_owned(),
        |s| one_line(&strip_unsafe(&s)),
    )
}

/// Qué escribir al guardar Ajustes: las filas con clave tecleada, o por qué no se guarda nada.
/// El aviso solo lleva el número de fila y el proveedor, nunca la clave.
pub fn plan_save(rows: &[(crate::config::ProviderKind, &str)]) -> Result<Vec<usize>, String> {
    let typed: Vec<usize> = (0..rows.len()).filter(|&i| !rows[i].1.is_empty()).collect();
    if let Some(&i) = typed
        .iter()
        .find(|&&i| !crate::secrets::is_valid_key(rows[i].1))
    {
        return Err(format!(
            "La clave del proveedor {} no vale (solo letras y cifras ASCII y `._~+/=-`, sin espacios). No se guardó nada.",
            i + 1
        ));
    }
    for (n, &i) in typed.iter().enumerate() {
        if let Some(&j) = typed[n + 1..].iter().find(|&&j| rows[j].0 == rows[i].0) {
            return Err(format!(
                "Los proveedores {} y {} son los dos {} y tienen una clave tecleada: deja solo una. No se guardó nada.",
                i + 1,
                j + 1,
                provider_label(rows[i].0.name())
            ));
        }
    }
    Ok(typed)
}

/// Lo que muestra Ajustes, para saber si hay cambios sin guardar (ADR-42). Las filas de
/// repositorios van tal cual, vacías incluidas.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SettingsSnapshot {
    pub providers: Vec<crate::config::ProviderConfig>,
    pub stt: crate::config::SttChoice,
    pub watch_repos: Vec<String>,
    /// Las apps apagadas en la pestaña Apps; de serie, ninguna (como `[apps]` sin `off`).
    pub apps_off: crate::config::AppsOff,
    /// Los interruptores de la pestaña Avisos; de serie, encendidos (como `AlertsConfig`).
    pub alerts: AlertSwitches,
    /// La voz elegida en la pestaña Voz (MB-06).
    pub piper_voice: String,
    /// Velocidad, expresividad y variación tal como se guardarían ([`speech_to_save`]).
    pub length_scale: Option<f32>,
    pub noise_scale: Option<f32>,
    pub noise_w: Option<f32>,
    /// El umbral de «Dayana» tal como se guardaría ([`threshold_to_save`]).
    pub wake_threshold: Option<f32>,
    /// El borde de la isla en la pestaña Avisos (W-P8, RF-06.12).
    pub island_position: IslandPosition,
    /// El color de acento en Ajustes (W-P5, RF-06.9).
    pub accent: Accent,
}

/// Las opciones de `[ui] island_position`, en el orden de `IslandPosition::ALL` y del desplegable.
pub const ISLAND_POSITIONS: [(IslandPosition, &str); 4] = [
    (IslandPosition::Top, "Arriba"),
    (IslandPosition::Right, "Derecha"),
    (IslandPosition::Bottom, "Abajo"),
    (IslandPosition::Left, "Izquierda"),
];

/// El índice de `position` en [`ISLAND_POSITIONS`].
pub fn island_position_index(position: IslandPosition) -> u32 {
    match position {
        IslandPosition::Top => 0,
        IslandPosition::Right => 1,
        IslandPosition::Bottom => 2,
        IslandPosition::Left => 3,
    }
}

/// La posición del índice `index` del desplegable; `None` fuera de la lista (también con
/// `GTK_INVALID_LIST_POSITION`).
pub fn island_position_at(index: u32) -> Option<IslandPosition> {
    usize::try_from(index)
        .ok()
        .and_then(|i| ISLAND_POSITIONS.get(i))
        .map(|(p, _)| *p)
}

/// Lo que Guardar pasa a `ConfigDraft::island_position`: `None` si no se tocó el selector (se conserva lo que
/// haya en el archivo, aunque otro lo cambiara), `Some(now.island_position)` si cambió (ADR-76).
pub fn island_position_to_save(
    loaded: &SettingsSnapshot,
    now: &SettingsSnapshot,
) -> Option<IslandPosition> {
    (loaded.island_position != now.island_position).then_some(now.island_position)
}

/// Las opciones de `[ui] accent`, en el orden del desplegable: el del sistema y cinco fijos.
pub const ACCENTS: [(Accent, &str); 6] = [
    (Accent::System, "Del sistema"),
    (Accent::Color(VIOLET), "Violeta"),
    (Accent::Color(rgb(0x35, 0x84, 0xE4)), "Azul"),
    (Accent::Color(rgb(0x3A, 0x94, 0x4A)), "Verde"),
    (Accent::Color(rgb(0xED, 0x5B, 0x00)), "Naranja"),
    (Accent::Color(rgb(0xD5, 0x61, 0x99)), "Rosa"),
];

const fn rgb(r: u8, g: u8, b: u8) -> Rgb {
    Rgb { r, g, b }
}

/// El índice de `accent` en [`ACCENTS`]; `None` si es un `#RRGGBB` que la lista no tiene.
pub fn accent_index(accent: Accent) -> Option<u32> {
    ACCENTS
        .iter()
        .position(|(a, _)| *a == accent)
        .and_then(|i| u32::try_from(i).ok())
}

/// El acento del índice `index` del desplegable; `None` fuera de la lista (también con
/// `GTK_INVALID_LIST_POSITION`).
pub fn accent_at(index: u32) -> Option<Accent> {
    usize::try_from(index)
        .ok()
        .and_then(|i| ACCENTS.get(i))
        .map(|(a, _)| *a)
}

/// El acento de la fila `selected`; sin elección válida (un `#RRGGBB` del archivo que la lista no
/// trae, o `GTK_INVALID_LIST_POSITION`), el `loaded`: no se escribe nada que nadie eligió.
pub fn accent_choice(selected: u32, loaded: Accent) -> Accent {
    accent_at(selected).unwrap_or(loaded)
}

/// Lo que Guardar pasa a `ConfigDraft::accent`: `None` si no se tocó el selector (se conserva lo que
/// haya en el archivo), `Some(now.accent)` si cambió.
pub fn accent_to_save(loaded: &SettingsSnapshot, now: &SettingsSnapshot) -> Option<Accent> {
    (loaded.accent != now.accent).then_some(now.accent)
}

/// Los interruptores de `[alerts]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AlertSwitches {
    pub battery: bool,
    pub disk: bool,
    pub speak: bool,
}

impl Default for AlertSwitches {
    /// Los de `AlertsConfig::default()`: encendidos.
    fn default() -> AlertSwitches {
        AlertSwitches::from(&crate::config::AlertsConfig::default())
    }
}

impl From<&crate::config::AlertsConfig> for AlertSwitches {
    fn from(a: &crate::config::AlertsConfig) -> AlertSwitches {
        AlertSwitches {
            battery: a.battery,
            disk: a.disk,
            speak: a.speak,
        }
    }
}

impl SettingsSnapshot {
    /// `true` si `now` difiere de lo cargado (`self`) o hay alguna clave tecleada.
    pub fn has_unsaved(&self, now: &SettingsSnapshot, key_typed: bool) -> bool {
        self != now || key_typed
    }
}

/// Al cambiar el tipo de un proveedor (error 5, G3 de F5): lo de un tipo no vale para otro, así
/// que se vacían el modelo y lo de Vertex (`project`, `location`) y se apaga «Acepta imágenes».
/// Con el mismo tipo, nada.
pub fn on_kind_changed(p: &mut crate::config::ProviderConfig, kind: crate::config::ProviderKind) {
    if p.kind != kind {
        p.kind = kind;
        p.model.clear();
        p.images = false;
        p.project = None;
        p.location = None;
    }
}

/// Lo que hace la fila de un proveedor al cambiar su desplegable de tipo.
#[derive(Debug, Clone, PartialEq)]
pub struct KindEdit {
    /// Lo que debe mostrar la fila.
    pub config: crate::config::ProviderConfig,
    /// Vaciar la clave tecleada: la de un proveedor no se guarda como la de otro.
    pub clear_key: bool,
}

/// El desplegable pasó de `shown` (el tipo que la fila tenía) a `new`; `on_screen` es lo que hay
/// en la fila (su `kind` no cuenta: ya es el nuevo). Con el mismo tipo no cambia nada.
#[must_use]
pub fn kind_edit(
    on_screen: &crate::config::ProviderConfig,
    shown: crate::config::ProviderKind,
    new: crate::config::ProviderKind,
) -> KindEdit {
    let mut config = crate::config::ProviderConfig {
        kind: shown,
        ..on_screen.clone()
    };
    on_kind_changed(&mut config, new);
    KindEdit {
        config,
        clear_key: shown != new,
    }
}

/// Sube o baja la fila `i` entera (tipo, modelo y clave juntos) y da su posición nueva; en el
/// borde o fuera de rango no cambia nada y da `i`.
#[must_use]
pub fn move_row<T>(rows: &mut [T], i: usize, up: bool) -> usize {
    let j = if up {
        move_up(i, rows.len())
    } else {
        move_down(i, rows.len())
    };
    if i != j {
        rows.swap(i, j);
    }
    j
}

/// `true` si cabe otra fila de repositorio (D-9: como mucho `MAX_WATCH_REPOS`).
#[must_use]
pub fn can_add_repo(rows: usize) -> bool {
    rows < crate::config::MAX_WATCH_REPOS
}

/// El texto de una fila de repositorio sin espacios alrededor; `None` si queda vacía (no cuenta).
fn repo_text(row: &str) -> Option<&str> {
    Some(row.trim()).filter(|t| !t.is_empty())
}

/// Las filas de «Repositorios vigilados» (RF-08.11), en orden y sin las vacías. El error nombra la
/// fila (contando las vacías) y nunca el texto tecleado, que acabaría en `--repo=` (CC-03.3).
pub fn parse_watch_repos(rows: &[String]) -> Result<Vec<crate::config::WatchRepo>, String> {
    check_watch_repos(rows).map_err(|(_, why)| why)
}

/// Como [`parse_watch_repos`], y el error lleva además el índice de la fila culpable (0 = la
/// primera), para marcarla; `None` si no es de una fila (más de `MAX_WATCH_REPOS`).
pub fn check_watch_repos(
    rows: &[String],
) -> Result<Vec<crate::config::WatchRepo>, (Option<usize>, String)> {
    use crate::config::{MAX_WATCH_REPOS, WatchRepo};
    let mut repos: Vec<WatchRepo> = Vec::new();
    for (i, text) in rows.iter().enumerate() {
        let Some(text) = repo_text(text) else {
            continue;
        };
        let fail = |why: &str| Err((Some(i), format!("Fila {}: {why}", i + 1)));
        match text.parse::<WatchRepo>() {
            Err(_) => return fail("usa github:dueño/repo o gitlab:grupo/proyecto"),
            Ok(repo) if repos.contains(&repo) => {
                return fail("ese repositorio ya está en la lista");
            }
            Ok(repo) => repos.push(repo),
        }
    }
    if repos.len() > MAX_WATCH_REPOS {
        return Err((None, format!("Como mucho {MAX_WATCH_REPOS} repositorios")));
    }
    Ok(repos)
}

/// Qué `[alerts]` se guarda (ADR-42, R-65): solo lo que el usuario cambió en Avisos (de
/// `loaded` a `now`) encima de `fresh`, el `[alerts]` releído justo antes de guardar (lo de
/// serie si no se pudo releer). Los repositorios cuentan como tocados si cambian las filas sin
/// espacios ni vacías; si no, se quedan los de `fresh` (o los de la página, si no se pudo
/// releer). Sin nada tocado, `None`: `ConfigDraft` conserva lo del archivo.
#[must_use]
pub fn alerts_merge(
    fresh: Option<&crate::config::AlertsConfig>,
    loaded: &SettingsSnapshot,
    now: &SettingsSnapshot,
    parsed: Vec<crate::config::WatchRepo>,
) -> Option<crate::config::AlertsConfig> {
    let norm = |rows: &[String]| -> Vec<String> {
        rows.iter()
            .filter_map(|r| repo_text(r).map(str::to_owned))
            .collect()
    };
    let repos_touched = norm(&loaded.watch_repos) != norm(&now.watch_repos);
    if !repos_touched && loaded.alerts == now.alerts {
        return None;
    }
    let base = fresh.cloned().unwrap_or_default();
    let pick = |was: bool, is: bool, file: bool| if was == is { file } else { is };
    let (was, is) = (loaded.alerts, now.alerts);
    Some(crate::config::AlertsConfig {
        watch_repos: if repos_touched || fresh.is_none() {
            parsed
        } else {
            base.watch_repos
        },
        battery: pick(was.battery, is.battery, base.battery),
        disk: pick(was.disk, is.disk, base.disk),
        speak: pick(was.speak, is.speak, base.speak),
    })
}

/// Qué enseña la pestaña Apps y si avisa de que `[apps]` no se pudo leer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppsView {
    pub shown: crate::config::AppsOff,
    pub warn: bool,
}

/// `read` es el `[apps]` leído, o `None` si `config.toml` no se pudo leer: entonces todas
/// apagadas y aviso, porque es lo que se guardaría (R-65, falla cerrado).
#[must_use]
pub fn apps_to_show(read: Option<crate::config::AppsOff>) -> AppsView {
    match read {
        Some(shown) => AppsView { shown, warn: false },
        None => AppsView {
            shown: crate::config::AppsOff::ALL,
            warn: true,
        },
    }
}

/// Qué `[apps]` se guarda (ADR-43, R-65). Si al abrir no se pudo leer (`read_ok` falso), siempre
/// lo de la pantalla: lo que se ve es lo que se guarda (de partida, todas apagadas). Si se leyó y
/// no se tocó nada, `None`: `ConfigDraft` conserva el archivo. Si se tocó, solo las apps cambiadas
/// (de `loaded` a `now`) encima de `fresh`, el `[apps]` releído justo antes de guardar: una app
/// apagada fuera de la ventana mientras tanto no se reenciende. Sin relectura, encima de todas
/// apagadas.
#[must_use]
pub fn apps_merge(
    fresh: Option<crate::config::AppsOff>,
    loaded: crate::config::AppsOff,
    now: crate::config::AppsOff,
    read_ok: bool,
) -> Option<crate::config::AppsOff> {
    use crate::config::{App, AppsOff};
    if !read_ok {
        return Some(now);
    }
    if loaded == now {
        return None;
    }
    let base = fresh.unwrap_or(AppsOff::ALL);
    let off = |app: App| {
        if loaded.is_off(app) == now.is_off(app) {
            base.is_off(app)
        } else {
            now.is_off(app)
        }
    };
    Some(
        App::ALL
            .into_iter()
            .filter(|app| off(*app))
            .fold(AppsOff::default(), AppsOff::with),
    )
}

/// Una sección de la pestaña Apps (CC-11.8).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppSection {
    Media,
    Desktop,
    Google,
    Dev,
}

impl AppSection {
    /// Las secciones, en el orden de CC-11.8.
    pub const ALL: [AppSection; 4] = [
        AppSection::Media,
        AppSection::Desktop,
        AppSection::Google,
        AppSection::Dev,
    ];
}

/// Las apps en el orden en que se ven (CC-11.8). La longitud la comprueba el compilador y las
/// pruebas, que no se repita ninguna. La sección de cada una la da solo [`section_of`].
pub const DISPLAY_ORDER: [crate::config::App; crate::config::App::ALL.len()] = {
    use crate::config::App;
    [
        App::Music,
        App::Meet,
        App::Apps,
        App::Screen,
        App::WifiBluetooth,
        App::Terminal,
        App::Calendar,
        App::Gmail,
        App::Drive,
        App::ClaudeCode,
        App::Github,
        App::Gitlab,
    ]
};

/// La sección de cada app. Sin `_ =>`: una app nueva no compila sin su sección.
#[must_use]
pub fn section_of(app: crate::config::App) -> AppSection {
    use crate::config::App;
    match app {
        App::Music | App::Meet => AppSection::Media,
        App::Apps | App::Screen | App::WifiBluetooth | App::Terminal => AppSection::Desktop,
        App::Calendar | App::Gmail | App::Drive => AppSection::Google,
        App::ClaudeCode | App::Github | App::Gitlab => AppSection::Dev,
    }
}

#[must_use]
pub fn section_title(section: AppSection) -> &'static str {
    match section {
        AppSection::Media => "Multimedia",
        AppSection::Desktop => "Escritorio y sistema",
        AppSection::Google => "Cuentas de Google",
        AppSection::Dev => "Desarrollo",
    }
}

/// Las apps de `section`, en el orden de [`DISPLAY_ORDER`]: derivado de esa lista y de
/// [`section_of`], sin otra tabla.
pub fn apps_in(section: AppSection) -> impl Iterator<Item = crate::config::App> {
    DISPLAY_ORDER
        .into_iter()
        .filter(move |app| section_of(*app) == section)
}

/// Lo que no se puede apagar (CC-11.8): se enseña sin interruptor.
pub const ALWAYS_ON: &[&str] = &[
    "Archivos",
    "Abrir carpetas",
    "Notas",
    "Fondo de pantalla",
    "Webs",
    "Portapapeles",
    "Volumen",
    "Energía",
    "Procesos",
    "Batería",
];

/// Un paso de Guardar, para quien lo ejecuta y para los fallos.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveStep {
    WriteConfig,
    /// La clave de la fila `i`.
    SaveKey(usize),
    Reload,
}

/// Un Guardar (ADR-42): una escritura de `config.toml` con `alerts` y `apps_off`, las claves
/// tecleadas de `keys` (filas) y un `ReloadConfig`, siempre en ese orden ([`run_steps`]).
#[derive(Debug, Clone, PartialEq)]
pub struct SavePlan {
    pub alerts: Option<crate::config::AlertsConfig>,
    pub apps_off: Option<crate::config::AppsOff>,
    pub keys: Vec<usize>,
}

/// El plan de un Guardar; o el error de [`plan_save`], sin plan.
pub fn save_steps(
    rows: &[(crate::config::ProviderKind, &str)],
    alerts: Option<crate::config::AlertsConfig>,
    apps_off: Option<crate::config::AppsOff>,
) -> Result<SavePlan, String> {
    Ok(SavePlan {
        alerts,
        apps_off,
        keys: plan_save(rows)?,
    })
}

/// Ejecuta `plan` con `exec`: la escritura, cada clave y la recarga, y da los pasos que fallaron.
/// Si falla la escritura, para ahí: sin configuración no se guarda ninguna clave ni se pide
/// `ReloadConfig`. Una clave que falla no para las demás.
pub fn run_steps<E>(
    plan: &SavePlan,
    mut exec: impl FnMut(SaveStep) -> Result<(), E>,
) -> Vec<(SaveStep, E)> {
    if let Err(e) = exec(SaveStep::WriteConfig) {
        return vec![(SaveStep::WriteConfig, e)];
    }
    let steps = plan
        .keys
        .iter()
        .map(|&i| SaveStep::SaveKey(i))
        .chain([SaveStep::Reload]);
    steps
        .filter_map(|step| exec(step).err().map(|e| (step, e)))
        .collect()
}

/// Lo que se ve en la carpeta de voces.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VoiceScan {
    /// Las voces completas, ordenadas (ver [`installed_voices`]).
    pub voices: Vec<String>,
    /// Por qué no se pudo listar la carpeta, sin la ruta; `None` si se listó o no existe (sin
    /// voces descargadas no hay carpeta, y no es un fallo).
    pub error: Option<&'static str>,
    /// Entradas de la carpeta que no se pudieron leer: no se sabe si eran voces.
    pub unreadable: usize,
}

impl VoiceScan {
    /// El aviso para la pestaña Voz, si algo no se pudo leer.
    pub fn note(&self) -> Option<String> {
        if let Some(why) = self.error {
            return Some(format!(
                "No se pudo leer la carpeta de voces ({why}): solo se muestra la configurada."
            ));
        }
        match self.unreadable {
            0 => None,
            1 => Some("1 entrada de la carpeta de voces no se pudo leer y no se muestra.".into()),
            n => Some(format!(
                "{n} entradas de la carpeta de voces no se pudieron leer y no se muestran."
            )),
        }
    }
}

/// Las voces de Piper de `dir` y lo que no se pudo leer. Un `X.onnx` cuenta si es un archivo
/// normal y no vacío (sin seguir enlaces: un enlace, roto o no, no cuenta), `X` cumple
/// [`is_voice_name`] y al lado hay un `X.onnx.json` también normal. Un `.part` a medio bajar no
/// termina en «.onnx» y no cuenta.
pub fn scan_voices(dir: &Path) -> VoiceScan {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return VoiceScan::default(),
        Err(e) => {
            return VoiceScan {
                error: Some(io_why(&e)),
                ..VoiceScan::default()
            };
        }
    };
    let mut scan = VoiceScan::default();
    for entry in entries {
        let Ok(entry) = entry else {
            scan.unreadable += 1;
            continue;
        };
        // Un nombre que no es UTF-8 tampoco cumple `is_voice_name`: no es una voz.
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let Some(stem) = name.strip_suffix(".onnx") else {
            continue;
        };
        let model = std::fs::symlink_metadata(entry.path());
        let json = std::fs::symlink_metadata(dir.join(format!("{stem}.onnx.json")));
        if is_voice_name(stem)
            && model.is_ok_and(|m| m.is_file() && m.len() > 0)
            && json.is_ok_and(|m| m.is_file())
        {
            scan.voices.push(stem.to_owned());
        }
    }
    scan.voices.sort();
    scan
}

/// Solo los nombres de [`scan_voices`]: una carpeta que no existe o no se lee da `vec![]`.
pub fn installed_voices(dir: &Path) -> Vec<String> {
    scan_voices(dir).voices
}

/// El motivo de un fallo de lectura, en palabras y sin la ruta.
fn io_why(e: &std::io::Error) -> &'static str {
    match e.kind() {
        std::io::ErrorKind::PermissionDenied => "sin permiso",
        std::io::ErrorKind::NotADirectory => "no es una carpeta",
        _ => "error de lectura",
    }
}

/// El rango y el paso de un `SpinRow` de la pestaña Voz.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spin {
    /// El mínimo, el de su rango de `dayana-common`.
    pub min: f64,
    /// El máximo, el de su rango de `dayana-common`.
    pub max: f64,
    /// Lo que suben o bajan los botones + y −.
    pub step: f64,
}

const fn spin(range: &std::ops::RangeInclusive<f32>, step: f64) -> Spin {
    Spin {
        min: *range.start() as f64,
        max: *range.end() as f64,
        step,
    }
}

/// Velocidad de Piper (`length_scale`).
pub const LENGTH_SPIN: Spin = spin(&LENGTH_SCALE_RANGE, 0.05);

/// Expresividad de Piper (`noise_scale`).
pub const NOISE_SPIN: Spin = spin(&NOISE_SCALE_RANGE, 0.05);

/// Variación del ritmo de Piper (`noise_w`).
pub const NOISE_W_SPIN: Spin = spin(&NOISE_W_RANGE, 0.05);

/// Sensibilidad de «Dayana»: 1 − el umbral (`wake_threshold`, 0,30–0,95), en 2 decimales exactos
/// (`1.0 - 0.95_f32` no da 0,05 justo); una prueba lo ata a [`WAKE_THRESHOLD_RANGE`].
pub const SENSITIVITY_SPIN: Spin = Spin {
    min: 0.05,
    max: 0.70,
    step: 0.01,
};

/// Los decimales que enseñan los 4 `SpinRow`.
pub const SPIN_DIGITS: u32 = 2;

/// Lo mostrado y lo cargado (redondeado a [`SPIN_DIGITS`]) son lo mismo si difieren menos que
/// esto: solo absorbe el redondeo f32/f64; un 0,01 tecleado ya es un cambio.
pub const UNTOUCHED_TOLERANCE: f64 = 0.005;

// shortcut: valores de serie fijos de Piper (1,0/0,667/0,8; el umbral sale de DEFAULT_WAKE_THRESHOLD); cada voz trae los suyos en su .onnx.json; leerlos de ahí si se quiere mostrar el valor real de la voz elegida
/// Lo que muestran velocidad, expresividad y variación si `config.toml` no pone nada.
pub const SPEECH_DEFAULT: (f64, f64, f64) = (1.0, 0.667, 0.8);

/// Lo que muestra el umbral si `config.toml` no pone nada: el del demonio.
pub const WAKE_THRESHOLD_DEFAULT: f64 = DEFAULT_WAKE_THRESHOLD as f64;

/// Lo que va a `with_speech`, parámetro a parámetro ([`param_to_save`]).
pub fn speech_to_save(
    read: (Option<f32>, Option<f32>, Option<f32>),
    shown: (f64, f64, f64),
) -> (Option<f32>, Option<f32>, Option<f32>) {
    let (l, n, w) = SPEECH_DEFAULT;
    (
        param_to_save(read.0, shown.0, l),
        param_to_save(read.1, shown.1, n),
        param_to_save(read.2, shown.2, w),
    )
}

/// Lo que enseña el control de sensibilidad para un umbral leído (o el de serie).
pub fn sensitivity_shown(threshold: Option<f32>) -> f64 {
    on_screen(1.0 - threshold.map_or(WAKE_THRESHOLD_DEFAULT, f64::from))
}

/// Lo que va a `with_wake_threshold`: `shown` es la sensibilidad del control. Sin tocar, `read`
/// tal cual; si no, `1 − shown`. `read` ya pasó por [`clamp_threshold`].
pub fn threshold_to_save(read: Option<f32>, shown: f64) -> Option<f32> {
    if (shown - sensitivity_shown(read)).abs() < UNTOUCHED_TOLERANCE {
        read
    } else {
        // Del rango acotado del control, a 2 decimales: cabe en f32 sin más que el redondeo.
        Some(on_screen(1.0 - shown) as f32)
    }
}

/// Por debajo de esta sensibilidad (umbral por encima de 0,65) avisa.
const LOW_SENSITIVITY: f64 = 0.35;

/// El aviso bajo el control si la sensibilidad es tan baja que cuesta activarla.
pub fn sensitivity_note(shown: f64) -> Option<&'static str> {
    (shown < LOW_SENSITIVITY - UNTOUCHED_TOLERANCE)
        .then_some("Con tan poca sensibilidad a muchas voces les cuesta activarla")
}

/// Lo que enseña un `SpinRow` con [`SPIN_DIGITS`] decimales.
fn on_screen(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

/// Sin tocar (lo mostrado es lo que el control enseñaba al cargar: lo leído, o `default` si no
/// había nada, redondeado), `read` tal cual; si no, lo que se ve.
fn param_to_save(read: Option<f32>, shown: f64, default: f64) -> Option<f32> {
    let base = on_screen(read.map_or(default, f64::from));
    if (shown - base).abs() < UNTOUCHED_TOLERANCE {
        read
    } else {
        // De un `SpinRow` acotado a un rango de 2 decimales: cabe en f32 sin más que el redondeo.
        Some(on_screen(shown) as f32)
    }
}

/// Un umbral leído fuera de [`WAKE_THRESHOLD_RANGE`] (serde solo pide que sea finito) pasa al más
/// cercano, que es lo que el control puede enseñar y lo que se guardará, con el aviso.
pub fn clamp_threshold(read: Option<f32>) -> (Option<f32>, Option<String>) {
    let (low, high) = (*WAKE_THRESHOLD_RANGE.start(), *WAKE_THRESHOLD_RANGE.end());
    match read {
        Some(t) if !WAKE_THRESHOLD_RANGE.contains(&t) => {
            let near = t.clamp(low, high);
            let note = format!(
                "El umbral de config.toml ({}) está fuera de {}–{}: se guardará {} (sensibilidad {}).",
                comma(t),
                comma(low),
                comma(high),
                comma(near),
                comma(1.0 - near)
            );
            (Some(near), Some(note))
        }
        _ => (read, None),
    }
}

/// `0,30` en vez de `0.3`.
fn comma(v: f32) -> String {
    format!("{v:.2}").replace('.', ",")
}

/// Qué campo de la pestaña Voz no es válido; el `Display` es el texto para el usuario.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum VoiceFieldError {
    #[error("la voz elegida no es válida")]
    Voice,
    #[error("la velocidad no es válida")]
    Speed,
    #[error("la expresividad no es válida")]
    Expressiveness,
    #[error("la variación no es válida")]
    Variation,
    #[error("la sensibilidad de «Dayana» no es válida")]
    Sensitivity,
}

/// La `[voice]` que se escribe: la releída justo antes (`fresh`; si no se pudo releer, la de
/// pantalla, `screen`) con encima solo los campos que el usuario cambió (`now` frente a
/// `loaded`). Lo que otro cambió en el archivo y aquí no se tocó se queda.
pub fn apply_voice_tab(
    fresh: Option<VoiceConfig>,
    screen: &VoiceConfig,
    loaded: &SettingsSnapshot,
    now: &SettingsSnapshot,
) -> Result<VoiceConfig, VoiceFieldError> {
    use VoiceFieldError as E;
    let mut v = fresh.unwrap_or_else(|| screen.clone());
    if now.stt != loaded.stt {
        v.stt = now.stt;
    }
    if now.piper_voice != loaded.piper_voice {
        v = v.with_piper_voice(&now.piper_voice).map_err(|_| E::Voice)?;
    }
    if now.length_scale != loaded.length_scale {
        let (n, w) = (v.noise_scale(), v.noise_w());
        v = v
            .with_speech(now.length_scale, n, w)
            .map_err(|_| E::Speed)?;
    }
    if now.noise_scale != loaded.noise_scale {
        let (l, w) = (v.length_scale(), v.noise_w());
        v = v
            .with_speech(l, now.noise_scale, w)
            .map_err(|_| E::Expressiveness)?;
    }
    if now.noise_w != loaded.noise_w {
        let (l, n) = (v.length_scale(), v.noise_scale());
        v = v.with_speech(l, n, now.noise_w).map_err(|_| E::Variation)?;
    }
    if now.wake_threshold != loaded.wake_threshold {
        v = v
            .with_wake_threshold(now.wake_threshold)
            .map_err(|_| E::Sensitivity)?;
    }
    Ok(v)
}
