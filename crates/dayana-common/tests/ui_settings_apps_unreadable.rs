#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

//! AR-07 (RF-05, R-65): un `config.toml` ilegible + Guardar deja las apps como se ven (de partida,
//! todas apagadas). Sin GTK: el camino puro de la ventana (`apps_to_show` -> `apps_merge` ->
//! `save_steps` -> `ConfigDraft::save`) sobre un archivo real en una carpeta temporal.

use std::fs;
use std::path::{Path, PathBuf};

use dayana_common::config::{
    App, AppsOff, Config, ConfigDraft, ConfigError, ProviderConfig, ProviderKind, VoiceConfig,
};
use dayana_common::ui_settings::{apps_merge, apps_to_show, save_steps};

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let dir = std::env::temp_dir().join(format!("dayana-ar07-{}-{name}", std::process::id()));
        if dir.exists() {
            fs::remove_dir_all(&dir).expect("limpiar carpeta vieja");
        }
        fs::create_dir_all(&dir).expect("crear carpeta");
        Dir(dir)
    }

    fn config(&self) -> PathBuf {
        self.0.join("config.toml")
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        // Limpieza al final de la prueba: si falla, solo queda basura en la carpeta temporal.
        if fs::remove_dir_all(&self.0).is_err() {
            eprintln!("no se pudo borrar {}", self.0.display());
        }
    }
}

fn provider(model: &str) -> ProviderConfig {
    ProviderConfig {
        kind: ProviderKind::ALL[0],
        model: model.to_owned(),
        images: false,
        project: None,
        location: None,
    }
}

/// Lo que hace `Settings::read_config` con un archivo: `None` = ilegible.
// shortcut: copia de Settings::read_config (dayana-ui/src/window/settings/mod.rs), si cambia allí hay que cambiarla aquí
fn read_apps(path: &Path) -> Option<AppsOff> {
    match Config::load(path) {
        Ok(config) => Some(config.apps_off()),
        Err(ConfigError::Io { source, .. }) if source.kind() == std::io::ErrorKind::NotFound => {
            Some(AppsOff::default())
        }
        Err(_) => None,
    }
}

/// Un Guardar de la ventana, tal cual `save.rs`: relee, mezcla y escribe. `Err` = no se guardó.
fn save(
    path: &Path,
    loaded: AppsOff,
    now: AppsOff,
    sections_read: bool,
    model: &str,
) -> Result<(), String> {
    let fresh = read_apps(path);
    let apps_off = apps_merge(fresh, loaded, now, sections_read);
    let rows = [(ProviderKind::ALL[0], "")];
    let plan = save_steps(&rows, None, apps_off)?;
    let providers = [provider(model)];
    let voice = VoiceConfig::default();
    ConfigDraft {
        providers: &providers,
        voice: &voice,
        alerts: plan.alerts.as_ref(),
        apps_off: plan.apps_off,
        island_position: None,
        accent: None,
        ram_total_mb: None,
    }
    .save(path)
    .map(|_| ())
    .map_err(|e| e.to_string())
}

fn oversized(dir: &Dir) {
    fs::write(dir.config(), "#".repeat(70_000)).expect("escribir ilegible");
}

#[test]
fn unreadable_oversized_config_saved_twice_keeps_only_hand_enabled_apps_on() {
    let dir = Dir::new("twice");
    oversized(&dir);
    // Al abrir: ilegible -> todas apagadas, y `loaded` también (snapshot de la pantalla).
    let view = apps_to_show(read_apps(&dir.config()));
    assert!(view.warn);
    assert_eq!(view.shown, AppsOff::ALL);
    // 1.er Guardar: el modelo está vacío, no se escribe nada y el archivo sigue igual.
    let first = save(&dir.config(), view.shown, view.shown, false, "");
    assert!(first.is_err(), "con model vacío no debe guardar: {first:?}");
    assert_eq!(fs::metadata(dir.config()).expect("meta").len(), 70_000);
    // Se enciende «Música» a mano antes del 2.º Guardar: así el resultado no coincide con el de la
    // segunda capa (`kept_section`, que también daría ALL) y mata las mutaciones de `apps_merge`.
    let now = App::ALL
        .into_iter()
        .filter(|a| *a != App::Music)
        .fold(AppsOff::default(), AppsOff::with);
    save(&dir.config(), view.shown, now, false, "m").expect("el 2.º Guardar");
    let text = fs::read_to_string(dir.config()).expect("leer");
    assert!(text.contains("[apps]"), "falta [apps]:\n{text}");
    let config = Config::load(&dir.config()).expect("el nuevo se lee");
    assert_eq!(config.apps_off(), now);
    assert!(!config.apps_off().is_off(App::Music));
    // Rescate de datos: el archivo ilegible se copia antes de pisarlo.
    let rescued = dir.0.join("config.toml.ilegible");
    assert_eq!(
        fs::metadata(rescued).expect("falta .ilegible").len(),
        70_000
    );
    // 3.er Guardar, ya con lectura buena y sin cambios: `apps_merge` da `None` y se conserva [apps].
    assert_eq!(apps_merge(read_apps(&dir.config()), now, now, true), None);
    save(&dir.config(), now, now, true, "m2").expect("el 3.er Guardar");
    let config = Config::load(&dir.config()).expect("se lee");
    assert_eq!(config.apps_off(), now);
    assert_eq!(config.providers()[0].model, "m2");
}

#[test]
fn apps_merge_after_failed_save_still_uses_screen() {
    let dir = Dir::new("failed");
    oversized(&dir);
    let shown = AppsOff::ALL;
    // Un Guardar que no escribió no cambia `sections_read` (lo cambia solo `set_sections`): sigue
    // en `false`, y la mezcla da lo de la pantalla aunque `fresh` fuera `Some` y `loaded == now`.
    assert!(save(&dir.config(), shown, shown, false, "").is_err());
    assert_eq!(apps_merge(None, shown, shown, false), Some(shown));
    assert_eq!(
        apps_merge(Some(AppsOff::default()), shown, shown, false),
        Some(shown)
    );
}

#[test]
fn apps_on_by_hand_are_the_only_ones_on() {
    let dir = Dir::new("manual");
    oversized(&dir);
    let loaded = AppsOff::ALL;
    // Se enciende «Música» a mano: es la única fuera de `off`.
    let now = App::ALL
        .into_iter()
        .filter(|a| *a != App::Music)
        .fold(AppsOff::default(), AppsOff::with);
    save(&dir.config(), loaded, now, false, "m").expect("guardar");
    let apps = Config::load(&dir.config()).expect("se lee").apps_off();
    assert!(!apps.is_off(App::Music));
    for app in App::ALL.into_iter().filter(|a| *a != App::Music) {
        assert!(apps.is_off(app), "{app:?} debería seguir apagada");
    }
}
