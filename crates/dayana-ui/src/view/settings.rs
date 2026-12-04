//! Las partes puras de la página Ajustes (F4-U08b, F4.6): textos y reglas, sin GTK.

use dayana_common::accent::{Accent, Rgb, VIOLET};
use dayana_common::island::IslandPosition;

use crate::{ClientError, one_line, strip_unsafe};

/// El texto de `Providers` de la fila `index`, solo si en esa posición está en marcha el mismo
/// tipo con el mismo modelo (tal cual, sin recortar). Sin limpiar: lo limpia la vista.
pub fn provider_status(
    index: usize,
    kind: dayana_common::config::ProviderKind,
    model: &str,
    live: &[(String, String, String)],
) -> Option<String> {
    live.get(index)
        .filter(|(name, live_model, _)| name == kind.name() && live_model == model)
        .map(|(_, _, status)| status.clone())
}

/// El proveedor cuya clave usa el Whisper elegido; `None` con el local.
pub fn stt_provider(
    choice: dayana_common::config::SttChoice,
) -> Option<(dayana_common::config::ProviderKind, &'static str)> {
    use dayana_common::config::{ProviderKind, SttChoice};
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
pub fn stt_warning(
    choice: dayana_common::config::SttChoice,
    has_key: Option<bool>,
) -> Option<String> {
    let (_, name) = stt_provider(choice)?;
    let mut text = format!("Con {name}, el audio de la frase sale del PC.");
    if has_key == Some(false) {
        text.push_str(&format!(" Además, falta la clave de {name}."));
    }
    Some(text)
}

/// Lo que dice Ajustes tras pedir `ReloadConfig`, y si ofrece el botón Aplicar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReloadOutcome {
    pub text: String,
    pub offer_apply: bool,
}

/// Traduce la respuesta de `ReloadConfig`. Todos los textos son fijos: la ventana no puede
/// demostrar que lo que trae un error no lleve una clave, y el detalle ya va al registro del
/// demonio (RNF-05).
pub fn reload_outcome(result: &zbus::Result<()>) -> ReloadOutcome {
    use zbus::fdo::Error as Fdo;
    let fixed = |text: &str, offer_apply| ReloadOutcome {
        text: text.to_owned(),
        offer_apply,
    };
    let e = match result {
        // `Ok` solo dice que el reinicio quedó pedido: la ventana se reconecta al demonio nuevo.
        Ok(()) => return fixed("Reiniciando Dayana…", false),
        Err(e) => Fdo::from(e.clone()),
    };
    match e {
        Fdo::UnknownMethod(_) | Fdo::ServiceUnknown(_) | Fdo::NameHasNoOwner(_) => {
            fixed("Guardado; se aplicará al arrancar Dayana", false)
        }
        Fdo::LimitsExceeded(_) => fixed("Guardado. Dayana está ocupada", true),
        Fdo::AccessDenied(_) => fixed(
            "Guardado. Para aplicarlo, abre la ventana desde la isla",
            false,
        ),
        Fdo::Failed(m) if m == dayana_common::dbus_api::UNVERIFIED_CALLER => fixed(
            "Guardado. Dayana no pudo comprobar la ventana; inténtalo otra vez",
            true,
        ),
        // M4 de la G2 de cierre de F4: el demonio validó los archivos y no valen; reintentar no
        // sirve hasta corregirlos.
        Fdo::InvalidArgs(_) => fixed(
            "Guardado, pero config.toml o secrets.toml no son válidos: revísalos; no se aplicará \
             hasta corregirlos",
            false,
        ),
        Fdo::Failed(_) => fixed(
            "Guardado, pero Dayana no pudo aplicarlo ahora; se aplicará al arrancar.",
            true,
        ),
        _ => fixed("Guardado; no se pudo confirmar si Dayana lo aplicó", false),
    }
}

/// Cuánto espera Ajustes a que vuelva el demonio tras un `ReloadConfig` con `Ok`: un intento de
/// enlace (10 s, `OPEN_TIMEOUT` de la ventana) y un reintento (10 s, `RETRY_EVERY`).
pub const RELOAD_CONFIRM: std::time::Duration = std::time::Duration::from_secs(20);

/// Lo que dice Ajustes al volver el demonio tras un `ReloadConfig` con `Ok` (G3 de F5, SF M1).
pub const RELOAD_APPLIED: &str = "Aplicado";

/// Lo que dice Ajustes si el demonio no vuelve antes de [`RELOAD_CONFIRM`].
pub const RELOAD_UNCONFIRMED: &str = "Dayana no confirmó el reinicio; revisa si se aplicó";

/// La espera de Ajustes tras un `ReloadConfig` con `Ok`: el texto «Reiniciando Dayana…» se
/// sustituye al volver el demonio (`Up`) o al vencer el plazo, lo que llegue antes. Cada espera
/// tiene su ronda: el plazo de una espera vieja no pisa la nueva.
#[derive(Debug, Default)]
pub struct ReloadWait {
    round: u64,
    /// La ronda que se espera y las notas del guardado, que no se pierden con el texto nuevo.
    waiting: Option<(u64, Vec<String>)>,
}

impl ReloadWait {
    /// Empieza a esperar (sustituye a otra espera); da la ronda para el plazo.
    pub fn start(&mut self, notes: Vec<String>) -> u64 {
        self.round += 1;
        self.waiting = Some((self.round, notes));
        self.round
    }

    /// Otra respuesta de `ReloadConfig` (un error): ya no se espera nada.
    pub fn cancel(&mut self) {
        self.waiting = None;
    }

    /// Volvió el demonio: «Aplicado», con las notas, si se esperaba.
    pub fn up(&mut self) -> Option<String> {
        let (_, notes) = self.waiting.take()?;
        Some(with_notes(RELOAD_APPLIED, &notes))
    }

    /// Venció el plazo de la ronda `round`: el aviso, solo si aún se esperaba esa ronda.
    pub fn expired(&mut self, round: u64) -> Option<String> {
        let (_, notes) = self.waiting.take_if(|(r, _)| *r == round)?;
        Some(with_notes(RELOAD_UNCONFIRMED, &notes))
    }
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
pub fn save_outcome(written: dayana_common::fsutil::Written) -> Option<String> {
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

/// El error que recibe `ReloadConfig` cuando el hilo de D-Bus no tiene un demonio verificado. Sin
/// el texto de `why`: solo «no está» (se aplicará al arrancar) o «no se sabe».
pub fn reload_refusal(why: &ClientError) -> zbus::Error {
    match why {
        ClientError::NotRunning => {
            zbus::Error::FDO(Box::new(zbus::fdo::Error::ServiceUnknown(String::new())))
        }
        _ => zbus::Error::Failure(String::new()),
    }
}

/// El estado en vivo de la fila: el de `Providers` si coincide; si no hay datos del demonio,
/// se dice; si los hay pero no coinciden, que no está en marcha así.
pub fn live_status(
    index: usize,
    kind: dayana_common::config::ProviderKind,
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
pub fn plan_save(
    rows: &[(dayana_common::config::ProviderKind, &str)],
) -> Result<Vec<usize>, String> {
    let typed: Vec<usize> = (0..rows.len()).filter(|&i| !rows[i].1.is_empty()).collect();
    if let Some(&i) = typed
        .iter()
        .find(|&&i| !dayana_common::secrets::is_valid_key(rows[i].1))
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
                crate::provider_label(rows[i].0.name())
            ));
        }
    }
    Ok(typed)
}

/// Lo que muestra Ajustes, para saber si hay cambios sin guardar (ADR-42). Las filas de
/// repositorios van tal cual, vacías incluidas.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SettingsSnapshot {
    pub providers: Vec<dayana_common::config::ProviderConfig>,
    pub stt: dayana_common::config::SttChoice,
    pub watch_repos: Vec<String>,
    /// Las apps apagadas en la pestaña Apps; de serie, ninguna (como `[apps]` sin `off`).
    pub apps_off: dayana_common::config::AppsOff,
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
        AlertSwitches::from(&dayana_common::config::AlertsConfig::default())
    }
}

impl From<&dayana_common::config::AlertsConfig> for AlertSwitches {
    fn from(a: &dayana_common::config::AlertsConfig) -> AlertSwitches {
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
pub fn on_kind_changed(
    p: &mut dayana_common::config::ProviderConfig,
    kind: dayana_common::config::ProviderKind,
) {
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
    pub config: dayana_common::config::ProviderConfig,
    /// Vaciar la clave tecleada: la de un proveedor no se guarda como la de otro.
    pub clear_key: bool,
}

/// El desplegable pasó de `shown` (el tipo que la fila tenía) a `new`; `on_screen` es lo que hay
/// en la fila (su `kind` no cuenta: ya es el nuevo). Con el mismo tipo no cambia nada.
#[must_use]
pub fn kind_edit(
    on_screen: &dayana_common::config::ProviderConfig,
    shown: dayana_common::config::ProviderKind,
    new: dayana_common::config::ProviderKind,
) -> KindEdit {
    let mut config = dayana_common::config::ProviderConfig {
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
    rows < dayana_common::config::MAX_WATCH_REPOS
}

/// El texto de una fila de repositorio sin espacios alrededor; `None` si queda vacía (no cuenta).
fn repo_text(row: &str) -> Option<&str> {
    Some(row.trim()).filter(|t| !t.is_empty())
}

/// Las filas de «Repositorios vigilados» (RF-08.11), en orden y sin las vacías. El error nombra la
/// fila (contando las vacías) y nunca el texto tecleado, que acabaría en `--repo=` (CC-03.3).
pub fn parse_watch_repos(rows: &[String]) -> Result<Vec<dayana_common::config::WatchRepo>, String> {
    check_watch_repos(rows).map_err(|(_, why)| why)
}

/// Como [`parse_watch_repos`], y el error lleva además el índice de la fila culpable (0 = la
/// primera), para marcarla; `None` si no es de una fila (más de `MAX_WATCH_REPOS`).
pub fn check_watch_repos(
    rows: &[String],
) -> Result<Vec<dayana_common::config::WatchRepo>, (Option<usize>, String)> {
    use dayana_common::config::{MAX_WATCH_REPOS, WatchRepo};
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
    fresh: Option<&dayana_common::config::AlertsConfig>,
    loaded: &SettingsSnapshot,
    now: &SettingsSnapshot,
    parsed: Vec<dayana_common::config::WatchRepo>,
) -> Option<dayana_common::config::AlertsConfig> {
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
    Some(dayana_common::config::AlertsConfig {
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
    pub shown: dayana_common::config::AppsOff,
    pub warn: bool,
}

/// `read` es el `[apps]` leído, o `None` si `config.toml` no se pudo leer: entonces todas
/// apagadas y aviso, porque es lo que se guardaría (R-65, falla cerrado).
#[must_use]
pub fn apps_to_show(read: Option<dayana_common::config::AppsOff>) -> AppsView {
    match read {
        Some(shown) => AppsView { shown, warn: false },
        None => AppsView {
            shown: dayana_common::config::AppsOff::ALL,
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
    fresh: Option<dayana_common::config::AppsOff>,
    loaded: dayana_common::config::AppsOff,
    now: dayana_common::config::AppsOff,
    read_ok: bool,
) -> Option<dayana_common::config::AppsOff> {
    use dayana_common::config::{App, AppsOff};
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
pub const DISPLAY_ORDER: [dayana_common::config::App; dayana_common::config::App::ALL.len()] = {
    use dayana_common::config::App;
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
pub fn section_of(app: dayana_common::config::App) -> AppSection {
    use dayana_common::config::App;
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
pub fn apps_in(section: AppSection) -> impl Iterator<Item = dayana_common::config::App> {
    DISPLAY_ORDER
        .into_iter()
        .filter(move |app| section_of(*app) == section)
}

/// El nombre de cada app en Ajustes. Sin `_ =>`: una app nueva no compila sin su nombre.
#[must_use]
pub fn app_label(app: dayana_common::config::App) -> &'static str {
    use dayana_common::config::App;
    match app {
        App::Music => "Música y YouTube",
        App::Apps => "Abrir y cerrar apps",
        App::WifiBluetooth => "Wi-Fi y Bluetooth",
        App::ClaudeCode => "Claude Code",
        App::Screen => "Mirar la pantalla",
        App::Meet => "Meet",
        App::Terminal => "Terminal",
        App::Calendar => "Calendar",
        App::Gmail => "Gmail",
        App::Drive => "Drive",
        App::Github => "GitHub",
        App::Gitlab => "GitLab",
    }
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
    pub alerts: Option<dayana_common::config::AlertsConfig>,
    pub apps_off: Option<dayana_common::config::AppsOff>,
    pub keys: Vec<usize>,
}

/// El plan de un Guardar; o el error de [`plan_save`], sin plan.
pub fn save_steps(
    rows: &[(dayana_common::config::ProviderKind, &str)],
    alerts: Option<dayana_common::config::AlertsConfig>,
    apps_off: Option<dayana_common::config::AppsOff>,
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

/// MB-11 (RF-06.7, RF-08.10, ADR-44): la fila de la cuenta de Google en Apps.
///
/// Una fila de `AccountStatus` (`a(ssxas)`): `(id, estado, desde, concedidos)`.
pub type AccountRow = (String, String, i64, Vec<String>);

/// Días que dura el permiso de Google mientras la app de Google Cloud sigue en «Testing».
pub const GOOGLE_TOKEN_DAYS: i64 = 7;

const DAY_SECS: i64 = 86_400;

/// Los días que faltan para que caduque un permiso dado en `since` (segundos Unix), redondeados
/// hacia arriba; 0 o menos si ya caducó. `None` si no se sabe cuándo se dio (`since <= 0`).
#[must_use]
pub fn google_expiry_days(since: i64, now: i64) -> Option<i64> {
    if since <= 0 {
        return None;
    }
    // Saturando: un `since` absurdo del cable no desborda.
    let left = since
        .saturating_add(GOOGLE_TOKEN_DAYS * DAY_SECS)
        .saturating_sub(now);
    Some(left.saturating_add(DAY_SECS - 1).div_euclid(DAY_SECS))
}

/// Lo que dice la fila cuando no se sabe el estado de la cuenta: nunca «Sin conectar».
pub const ACCOUNT_UNKNOWN: &str = "No se pudo comprobar";

/// Los estados que publica `AccountStatus` (MB-10b); otro es un demonio de otra versión.
const ACCOUNT_STATES: [&str; 6] = [
    "connected",
    "disconnected",
    "expired",
    "partial",
    "missing_tool",
    "unknown",
];

/// La fila de la cuenta de Google: subtítulo, botones y, si algo no cuadra, qué dejar en el registro.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountView {
    pub text: String,
    pub actions: AccountActions,
    pub warning: Option<&'static str>,
}

/// La fila de Google a partir de `AccountStatus` (`None`: falló o no se pudo pedir). Sin la fila
/// `"google"`, o con un fallo, se ve como desconocido y sin botones, nunca como «Sin conectar».
#[must_use]
pub fn account_view(rows: Option<&[AccountRow]>, now: i64, testing: bool) -> AccountView {
    let unknown = |warning| AccountView {
        text: ACCOUNT_UNKNOWN.to_owned(),
        actions: AccountActions::default(),
        warning,
    };
    let Some(rows) = rows else {
        return unknown(None);
    };
    let Some((_, state, since, _)) = rows.iter().find(|(id, ..)| id == "google") else {
        return unknown(Some("AccountStatus no trae la fila de Google"));
    };
    AccountView {
        text: account_status_text(state, *since, now, testing),
        actions: account_actions(state),
        warning: (!ACCOUNT_STATES.contains(&state.as_str()))
            .then_some("AccountStatus trae un estado de Google desconocido"),
    }
}

/// El aviso de la cuenta tras un *login* bueno cuyo `ReloadConfig` no se hizo: la cuenta quedó
/// guardada, pero el demonio que corre no la usa hasta reiniciarse.
#[must_use]
pub fn login_unapplied_text(offer_apply: bool) -> &'static str {
    if offer_apply {
        "Cuenta de Google conectada; Dayana la usará al reiniciarse: pulsa Aplicar."
    } else {
        "Cuenta de Google conectada; Dayana la usará cuando vuelva a arrancar."
    }
}

/// El subtítulo de la fila según el estado de `AccountStatus`. `testing` lo decide quien llama: el
/// demonio no sabe si la app de Google sigue en «Testing». Un estado desconocido nunca se repite.
#[must_use]
pub fn account_status_text(state: &str, since: i64, now: i64, testing: bool) -> String {
    let fixed = match state {
        "connected" => {
            return match google_expiry_days(since, now).filter(|_| testing) {
                None => "Conectado".to_owned(),
                Some(days) if days <= 0 => "Caducada".to_owned(),
                Some(1) => "Conectado · caduca en 1 día".to_owned(),
                Some(days) => format!("Conectado · caduca en {days} días"),
            };
        }
        "disconnected" => "Sin conectar",
        "expired" => "Caducada: vuelve a conectar",
        "partial" => "Permisos incompletos: vuelve a conectar",
        "missing_tool" => "Falta la herramienta en el PC",
        _ => ACCOUNT_UNKNOWN,
    };
    fixed.to_owned()
}

/// El aviso tras `DisconnectGoogle`: su `bool` dice si Google confirmó que quitó el permiso.
#[must_use]
pub fn disconnect_outcome_text(erased_remotely: bool) -> &'static str {
    if erased_remotely {
        "Cuenta de Google desconectada"
    } else {
        "Borrado del PC; quítale el acceso a Dayana en tu cuenta de Google"
    }
}

/// Qué botones enseña la fila de la cuenta.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AccountActions {
    pub connect: bool,
    pub reconnect: bool,
    pub disconnect: bool,
}

/// Los botones de cada estado. Sin saber el estado (`unknown`, otro), ninguno.
#[must_use]
pub fn account_actions(state: &str) -> AccountActions {
    match state {
        "disconnected" => AccountActions {
            connect: true,
            ..AccountActions::default()
        },
        "connected" | "expired" | "partial" => AccountActions {
            connect: false,
            reconnect: true,
            disconnect: true,
        },
        _ => AccountActions::default(),
    }
}

/// Las apps de «Cuentas de Google» encendidas en `off`, por el nombre que entiende el demonio.
#[must_use]
pub fn google_apps_to_request(off: dayana_common::config::AppsOff) -> Vec<&'static str> {
    apps_in(AppSection::Google)
        .filter(|app| !off.is_off(*app))
        .map(dayana_common::config::App::name)
        .collect()
}

/// Sin ninguna app de Google encendida no hay nada que pedirle a Google.
#[must_use]
pub fn can_connect(apps: &[&str]) -> bool {
    !apps.is_empty()
}

/// Tope del texto de un error de la cuenta, en caracteres.
const ACCOUNT_ERROR_MAX: usize = 300;

/// Un fallo de `StartGoogleLogin`, `FinishGoogleLogin`, `DisconnectGoogle` o `AccountStatus`. Los
/// `Failed`, `LimitsExceeded` e `InvalidArgs` del demonio ya traen un texto para la ventana, sin
/// secretos (MB-10b): se enseña saneado, en una línea y recortado. El resto, con textos fijos.
#[must_use]
pub fn account_error_text(e: &zbus::Error) -> String {
    use zbus::fdo::Error as Fdo;
    let fixed = match Fdo::from(e.clone()) {
        Fdo::AccessDenied(_) => {
            "Esta ventana no se abrió desde la isla: ciérrala y vuelve a abrirla desde la isla"
        }
        Fdo::Failed(m) if m == dayana_common::dbus_api::UNVERIFIED_CALLER => {
            "Dayana no pudo comprobar la ventana; inténtalo otra vez"
        }
        Fdo::NoReply(_) | Fdo::Timeout(_) => "Dayana no contestó a tiempo; inténtalo otra vez",
        Fdo::Failed(m) | Fdo::LimitsExceeded(m) | Fdo::InvalidArgs(m) => {
            let text = dayana_common::cut_chars(
                one_line(&strip_unsafe(m.trim())).chars(),
                ACCOUNT_ERROR_MAX,
            );
            let mut chars = text.chars();
            if let Some(first) = chars.next() {
                return first.to_uppercase().chain(chars).collect();
            }
            "No se pudo hablar con Dayana de la cuenta de Google"
        }
        _ => "No se pudo hablar con Dayana de la cuenta de Google",
    };
    fixed.to_owned()
}

/// La URL que se abre en el navegador: solo la de consentimiento de Google, por HTTPS. Otra cosa
/// (un `file:`, otra web) no se abre aunque venga del demonio.
#[must_use]
pub fn is_consent_url(url: &str) -> bool {
    url.starts_with("https://accounts.google.com/")
        && !url
            .chars()
            .any(|c| c.is_whitespace() || dayana_common::is_unsafe_char(c))
}
