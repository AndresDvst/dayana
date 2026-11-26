#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

//! AR-07 (RF-05, R-65): un `config.toml` ilegible + Guardar deja las apps como se ven (de partida,
//! todas apagadas). Sin GTK: el camino puro de la ventana (`apps_to_show` -> `apps_merge` ->
//! `save_steps` -> `ConfigDraft::save`) sobre un archivo real en una carpeta temporal.

use std::fs;
use std::path::{Path, PathBuf};

use dayana_common::config::{
    App, AppsOff, Config, ConfigDraft, ProviderConfig, ProviderKind, VoiceConfig,
};
use dayana_ui::{apps_merge, apps_to_show, save_steps};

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
fn read_apps(path: &Path) -> Option<AppsOff> {
    Config::load(path).ok().map(|c| c.apps_off())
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
    }
    .save(path)
    .map(|_| ())
    .map_err(|e| e.to_string())
}

fn oversized(dir: &Dir) {
    fs::write(dir.config(), "#".repeat(70_000)).expect("escribir ilegible");
}

#[test]
fn unreadable_oversized_config_saved_twice_keeps_all_apps_off() {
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
    // 2.º Guardar con el modelo escrito.
    save(&dir.config(), view.shown, view.shown, false, "m").expect("el 2.º Guardar");
    let text = fs::read_to_string(dir.config()).expect("leer");
    assert!(text.contains("[apps]"), "falta [apps]:\n{text}");
    let config = Config::load(&dir.config()).expect("el nuevo se lee");
    assert_eq!(config.apps_off(), AppsOff::ALL);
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
