#![cfg(target_os = "linux")]
#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

//! W-P8 (RF-06.12, ADR-76): el selector «Posición de la isla» de Ajustes. Sin GTK: el camino puro
//! de la ventana (`SettingsSnapshot` -> `island_position_to_save` -> `ConfigDraft::save`) sobre un
//! archivo real en una carpeta temporal, y la tabla de opciones frente a la de la isla.

use std::fs;
use std::path::{Path, PathBuf};

use dayana_common::config::{
    AlertsConfig, Config, ConfigDraft, ProviderConfig, ProviderKind, VoiceConfig,
};
use dayana_common::island::IslandPosition;
use dayana_ui::{
    ISLAND_POSITIONS, SettingsSnapshot, island_position_at, island_position_index,
    island_position_to_save,
};

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let dir = std::env::temp_dir().join(format!("dayana-wp8-{}-{name}", std::process::id()));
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

/// Un `config.toml` con un proveedor, `[alerts]` cambiado y, si se pide, `[ui]`.
fn write_config(dir: &Dir, ui: Option<&str>) {
    let mut text = String::from(
        "[[providers]]\nkind = \"groq\"\nmodel = \"m1\"\n\n[alerts]\nbattery = false\n",
    );
    if let Some(ui) = ui {
        text.push_str(&format!("\n[ui]\nisland_position = \"{ui}\"\n"));
    }
    fs::write(dir.config(), text).expect("escribir config");
}

fn snap(island_position: IslandPosition) -> SettingsSnapshot {
    SettingsSnapshot {
        island_position,
        ..SettingsSnapshot::default()
    }
}

/// Lo que hace `Settings::reload`: la posición del archivo (`Top` si no se puede leer) en la
/// instantánea. `None` = ilegible.
fn snapshot_of(path: &Path) -> (SettingsSnapshot, Option<Config>) {
    let config = Config::load(path).ok();
    let island_position = config
        .as_ref()
        .map_or(IslandPosition::default(), Config::island_position);
    (
        SettingsSnapshot {
            island_position,
            ..SettingsSnapshot::default()
        },
        config,
    )
}

/// Un Guardar como el de `save.rs` para lo de `[ui]`: decide con `island_position_to_save` y
/// escribe. El resto del archivo, tal cual se leyó.
fn save(path: &Path, loaded: IslandPosition, now: IslandPosition) {
    let providers = [ProviderConfig {
        kind: ProviderKind::Groq,
        model: "m1".to_owned(),
        images: false,
        project: None,
        location: None,
    }];
    let voice = VoiceConfig::default();
    let alerts = Config::load(path)
        .map(|c| c.alerts().clone())
        .unwrap_or_else(|_| AlertsConfig::default());
    ConfigDraft {
        providers: &providers,
        voice: &voice,
        alerts: Some(&alerts),
        apps_off: None,
        island_position: island_position_to_save(&snap(loaded), &snap(now)),
        accent: None,
        ram_total_mb: None,
    }
    .save(path)
    .expect("guardar");
}

#[test]
fn saving_without_touching_the_selector_keeps_left_and_the_rest() {
    let dir = Dir::new("keep");
    write_config(&dir, Some("left"));
    let (loaded, config) = snapshot_of(&dir.config());
    assert_eq!(loaded.island_position, IslandPosition::Left);
    assert!(config.is_some());
    // Sin tocar el selector: `now == loaded` y la mezcla no pide nada.
    assert_eq!(
        island_position_to_save(&loaded, &snap(IslandPosition::Left)),
        None
    );
    save(&dir.config(), loaded.island_position, IslandPosition::Left);
    let back = Config::load(&dir.config()).expect("se lee");
    assert_eq!(back.island_position(), IslandPosition::Left);
    assert!(!back.alerts().battery, "el [alerts] del archivo se perdió");
    assert_eq!(back.providers()[0].model, "m1");
}

#[test]
fn an_untouched_selector_does_not_undo_a_change_made_elsewhere() {
    // La ventana abrió con `top`; otra herramienta puso `left`; Guardar sin tocar el selector no
    // lo devuelve a `top`.
    let dir = Dir::new("elsewhere");
    write_config(&dir, Some("left"));
    save(&dir.config(), IslandPosition::Top, IslandPosition::Top);
    let back = Config::load(&dir.config()).expect("se lee");
    assert_eq!(back.island_position(), IslandPosition::Left);
}

#[test]
fn changing_the_selector_is_saved_and_going_back_to_top_too() {
    let dir = Dir::new("change");
    write_config(&dir, None);
    let (loaded, _) = snapshot_of(&dir.config());
    assert_eq!(loaded.island_position, IslandPosition::Top);
    assert_eq!(
        island_position_to_save(&snap(IslandPosition::Top), &snap(IslandPosition::Bottom)),
        Some(IslandPosition::Bottom)
    );
    save(&dir.config(), IslandPosition::Top, IslandPosition::Bottom);
    let back = Config::load(&dir.config()).expect("se lee");
    assert_eq!(back.island_position(), IslandPosition::Bottom);
    assert!(!back.alerts().battery, "el [alerts] del archivo se perdió");
    // De vuelta a `top`: `Some(Top)` lo deja sin `[ui]` y se lee `top`.
    save(&dir.config(), IslandPosition::Bottom, IslandPosition::Top);
    let back = Config::load(&dir.config()).expect("se lee");
    assert_eq!(back.island_position(), IslandPosition::Top);
}

#[test]
fn reading_right_shows_right_and_has_unsaved_sees_the_change() {
    let dir = Dir::new("right");
    write_config(&dir, Some("right"));
    let (loaded, _) = snapshot_of(&dir.config());
    assert_eq!(loaded.island_position, IslandPosition::Right);
    let same = loaded.clone();
    assert!(!loaded.has_unsaved(&same, false));
    for other in IslandPosition::ALL
        .into_iter()
        .filter(|p| *p != IslandPosition::Right)
    {
        let now = SettingsSnapshot {
            island_position: other,
            ..loaded.clone()
        };
        assert!(
            loaded.has_unsaved(&now, false),
            "{other:?} no cuenta como cambio"
        );
    }
}

#[test]
fn an_invalid_ui_value_shows_top_and_saving_untouched_writes_no_ui() {
    // Un nombre desconocido se lee como `top` (con aviso en el registro): sin tocar el selector no
    // hay nada que guardar y el archivo queda normalizado, sin `[ui]` (ADR-76).
    let dir = Dir::new("invalid");
    write_config(&dir, Some("diagonal"));
    let (loaded, config) = snapshot_of(&dir.config());
    assert!(
        config.is_some(),
        "un nombre desconocido no invalida el archivo"
    );
    assert_eq!(loaded.island_position, IslandPosition::Top);
    save(&dir.config(), IslandPosition::Top, IslandPosition::Top);
    let text = fs::read_to_string(dir.config()).expect("leer");
    assert!(!text.contains("[ui]"), "no debía quedar [ui]:\n{text}");
}

#[test]
fn an_unreadable_file_saved_without_touching_the_selector_keeps_its_ui() {
    // El archivo no se lee (clave desconocida en [alerts]) pero su `[ui]` es de fiar: se muestra
    // `top`, no se toca el selector y `ConfigDraft` rescata `left` del `.ilegible`.
    let dir = Dir::new("unreadable");
    fs::write(
        dir.config(),
        "[alerts]\nbogus = 1\n\n[ui]\nisland_position = \"left\"\n",
    )
    .expect("escribir ilegible");
    let (loaded, config) = snapshot_of(&dir.config());
    assert!(config.is_none());
    assert_eq!(loaded.island_position, IslandPosition::Top);
    save(&dir.config(), IslandPosition::Top, IslandPosition::Top);
    let back = Config::load(&dir.config()).expect("el nuevo se lee");
    assert_eq!(back.island_position(), IslandPosition::Left);
    assert!(dir.0.join("config.toml.ilegible").exists());
}

/// Los nombres de `island_position_names.tsv` (un nombre por línea, sin comentarios).
fn shared_names() -> Vec<String> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../extension/dayana@andresdvst.github.io/tests/island_position_names.tsv");
    let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    text.lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(str::to_owned)
        .collect()
}

#[test]
fn selector_options_are_the_four_shared_names_in_order_with_spanish_labels() {
    let names: Vec<&str> = ISLAND_POSITIONS.iter().map(|(p, _)| p.as_str()).collect();
    assert_eq!(names, shared_names());
    let labels: Vec<&str> = ISLAND_POSITIONS.iter().map(|(_, l)| *l).collect();
    assert_eq!(labels, ["Arriba", "Derecha", "Abajo", "Izquierda"]);
}

#[test]
fn selector_index_matches_island_position_all() {
    for (i, position) in IslandPosition::ALL.into_iter().enumerate() {
        assert_eq!(ISLAND_POSITIONS[i].0, position);
        assert_eq!(island_position_index(position) as usize, i);
        assert_eq!(
            island_position_at(u32::try_from(i).expect("cabe")),
            Some(position)
        );
    }
    // Fuera de la lista (también `GTK_INVALID_LIST_POSITION`): ninguna, y quien llama avisa.
    assert_eq!(island_position_at(4), None);
    assert_eq!(island_position_at(u32::MAX), None);
}

#[test]
fn write_config_passes_the_island_position_to_the_draft() {
    // Sin esto, Guardar pisaría o ignoraría la posición de la isla aunque el selector funcione.
    let save_rs = include_str!("../src/window/settings/save.rs");
    // Solo líneas de código y solo producción: ni un comentario ni esta misma prueba la satisfacen.
    let code: String = save_rs
        .split(concat!("#[cfg(", "test)]"))
        .next()
        .unwrap_or(save_rs)
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        code.contains(concat!(
            "island_position: dayana_ui::",
            "island_position_to_save("
        )),
        "el ConfigDraft de write_config debe pasar `island_position:` con island_position_to_save(): sin eso \
         Guardar pisaría o ignoraría la posición de la isla (ADR-76)"
    );
}
