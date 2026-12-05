#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

//! W-13a (CC-05, ADR-73): la sección `[ram]` de `config.toml`.
//!
//! CONTRATO que fijan estas pruebas, en `dayana_common::config`:
//! - `RamConfig { pub total_mb: Option<u64>, pub tope_mb: u64 }` (`Debug`, `Clone`, `PartialEq`,
//!   `Eq`, `Default`: sin total y con `tope_mb = DEFAULT_TOPE_MB`), con `deny_unknown_fields`.
//! - `Config::ram(&self) -> &RamConfig`; la sección es opcional y `tope_mb` vale 1024 si falta, con
//!   o sin la sección. El rango de `tope_mb` NO se valida aquí (no se sabe la RAM): lo hace
//!   `ram::checked_tope` donde se usa.
//! - `ConfigDraft::save` conserva `[ram]` del archivo, como `[alerts]`, sin campo nuevo en el
//!   borrador.

use dayana_common::config::{
    Config, ConfigDraft, ConfigError, ProviderConfig, RamConfig, VoiceConfig, save_config,
};
use dayana_common::ram::DEFAULT_TOPE_MB;

const BASE: &str = "[[providers]]\nkind = 'groq'\nmodel = 'm'\n\n";

fn prov(model: &str) -> ProviderConfig {
    ProviderConfig {
        model: model.to_owned(),
        ..Config::parse(BASE).expect("base").providers()[0].clone()
    }
}

#[test]
fn without_the_section_the_tope_is_1024_and_there_is_no_total() {
    let ram = Config::parse(BASE).expect("válida").ram().clone();
    assert_eq!(
        ram,
        RamConfig {
            total_mb: None,
            tope_mb: DEFAULT_TOPE_MB
        }
    );
    assert_eq!(ram, RamConfig::default());
    assert_eq!(ram.tope_mb, 1024);
}

#[test]
fn the_section_is_read() {
    let text = format!("{BASE}[ram]\ntotal_mb = 8192\ntope_mb = 2048\n");
    let ram = Config::parse(&text).expect("válida").ram().clone();
    assert_eq!(ram.total_mb, Some(8192));
    assert_eq!(ram.tope_mb, 2048);
}

#[test]
fn a_missing_key_inside_the_section_takes_its_default() {
    let only_total = Config::parse(&format!("{BASE}[ram]\ntotal_mb = 4096\n")).expect("válida");
    assert_eq!(only_total.ram().total_mb, Some(4096));
    assert_eq!(only_total.ram().tope_mb, 1024);
    let only_tope = Config::parse(&format!("{BASE}[ram]\ntope_mb = 700\n")).expect("válida");
    assert_eq!(only_tope.ram().total_mb, None);
    assert_eq!(only_tope.ram().tope_mb, 700);
    let empty = Config::parse(&format!("{BASE}[ram]\n")).expect("válida");
    assert_eq!(empty.ram(), &RamConfig::default());
}

#[test]
fn an_out_of_range_tope_still_loads_it_is_checked_where_it_is_used() {
    for tope in [0, 511, 99_999_999] {
        let config = Config::parse(&format!("{BASE}[ram]\ntope_mb = {tope}\n")).expect("válida");
        assert_eq!(config.ram().tope_mb, tope);
    }
}

#[test]
fn an_unknown_key_or_a_wrong_type_in_ram_is_an_error_with_its_line() {
    for body in [
        "tope_gb = 1\n",
        "total_mb = 8192\nextra = true\n",
        "tope_mb = -1\n",
        "tope_mb = 'mucho'\n",
        "total_mb = 1.5\n",
    ] {
        let text = format!("{BASE}[ram]\n{body}");
        assert!(
            matches!(Config::parse(&text), Err(ConfigError::Parse { .. })),
            "{body:?}"
        );
    }
}

#[test]
fn save_keeps_the_ram_section_of_the_file_round_trip() {
    let d = tempfile::tempdir().expect("tempdir");
    let path = d.path().join("config.toml");
    std::fs::write(
        &path,
        format!("{BASE}[ram]\ntotal_mb = 8192\ntope_mb = 2048\n"),
    )
    .expect("previo");
    let want = RamConfig {
        total_mb: Some(8192),
        tope_mb: 2048,
    };
    // Dos guardados seguidos, el segundo ya sobre lo que escribió el primero.
    for model in ["uno", "dos"] {
        save_config(&path, &[prov(model)], &VoiceConfig::default()).expect("guarda");
        let back = Config::load(&path).expect("se lee");
        assert_eq!(back.providers(), &[prov(model)]);
        assert_eq!(back.ram(), &want, "{model}");
    }
    // También con un borrador completo: `None` en todo es conservar.
    ConfigDraft {
        providers: &[prov("tres")],
        voice: &VoiceConfig::default(),
        alerts: None,
        apps_off: None,
        island_position: None,
        accent: None,
        ram_total_mb: None,
    }
    .save(&path)
    .expect("guarda");
    assert_eq!(Config::load(&path).expect("se lee").ram(), &want);
}

#[test]
fn save_without_a_ram_section_does_not_invent_one_with_other_values() {
    let d = tempfile::tempdir().expect("tempdir");
    let path = d.path().join("config.toml");
    save_config(&path, &[prov("m")], &VoiceConfig::default()).expect("guarda");
    assert_eq!(
        Config::load(&path).expect("se lee").ram(),
        &RamConfig::default()
    );
}
