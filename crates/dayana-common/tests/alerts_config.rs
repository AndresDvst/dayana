#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

//! F5-U04 (D-9, D-25, D-27): la sección `[alerts] watch_repos` de `config.toml`.
//!
//! CONTRATO que fijan estas pruebas (para `gan-generator`), en `dayana_common::config`:
//! - `Forge { Github, Gitlab }` (`Debug`, `Clone`, `Copy`, `PartialEq`, `Eq`).
//! - `WatchRepo` con campos privados: `new(forge, path) -> Result<_, InvalidWatchRepo>`, `forge()` y
//!   `path()` (A2 de la G2) (`Debug`, `Clone`, `PartialEq`, `Eq`, `Display` -> `github:a/b` /
//!   `gitlab:g/sub/p`). El `Deserialize` llama a `new` (para que toml dé la línea): `github:` con exactamente `dueño/repo`; `gitlab:` con 2 segmentos o más; cada segmento
//!   con `[A-Za-z0-9._-]`, sin empezar por `-` y sin ser `.` ni `..`.
//! - `AlertsConfig { pub watch_repos: Vec<WatchRepo> }` (`Debug`, `Clone`, `Default`, `PartialEq`,
//!   `Eq`; `#[serde(default)]` y `deny_unknown_fields`). Como mucho 10 entradas.
//! - `Config::alerts(&self) -> &AlertsConfig` (vacía si no hay sección).
//! - `ConfigError::Parse { line }` para todo lo inválido: el `Display` nombra `[alerts]` y
//!   `watch_repos`, y NUNCA el valor.
//! - `render_with_alerts(&[ProviderConfig], &VoiceConfig, &AlertsConfig) -> Result<String, RenderError>`
//!   escribe `[alerts]`. `render(p, v)` no cambia de firma (= `render_with_alerts` con la vacía).
//!
//! F5-U11 (RF-08.11), además:
//! - `impl FromStr for WatchRepo` (`Err = InvalidWatchRepo`): `github:dueño/repo`, `gitlab:a/b/c`; lo
//!   que no cumpla `new` o tenga otro prefijo da error. El `Deserialize` lo usa.
//! - `save_with(path, providers, voice, Option<&AlertsConfig>) -> Result<Written,
//!   SaveConfigError>`: `None` = lo de `save_config` (conserva el `[alerts]` del archivo, incluida
//!   la salvada con `kept_alerts`); `Some` escribe esa lista (vacía incluida). Mantiene el `.bak`
//!   (ADR-30) y la comprobación de ida y vuelta. `save_config(..)` = `.., None`.
//! - `save_config` no cambia de firma: conserva el `[alerts]` del archivo actual si este es un
//!   `config.toml` válido (§0.2, punto 10); si no hay archivo o no es válido, no escribe `[alerts]`
//!   con entradas.

use dayana_common::config::{
    AlertsConfig, Config, ConfigDraft, ConfigError, Forge, ProviderConfig, ProviderKind,
    VoiceConfig, WatchRepo, render, render_with_alerts, save_config,
};

/// Guardado con solo `[alerts]` (MB-01): `ConfigDraft` sin `[apps]` (`None` = conservar).
fn save_with(
    path: &std::path::Path,
    providers: &[ProviderConfig],
    voice: &VoiceConfig,
    alerts: Option<&AlertsConfig>,
) -> Result<dayana_common::fsutil::Written, dayana_common::config::SaveConfigError> {
    ConfigDraft {
        providers,
        voice,
        alerts,
        apps_off: None,
        island_position: None,
        accent: None,
        ram_total_mb: None,
    }
    .save(path)
}

const BASE: &str = "[[providers]]\nkind = 'groq'\nmodel = 'm'\n\n";

fn repo(forge: Forge, path: &str) -> WatchRepo {
    WatchRepo::new(forge, path).expect("repositorio válido")
}

fn prov() -> ProviderConfig {
    Config::parse(BASE).expect("base").providers()[0].clone()
}

/// `config.toml` con `watch_repos = [<items>]` en la línea 6 (en una sola línea).
fn with_items(items: &str) -> String {
    format!("{BASE}[alerts]\nwatch_repos = [{items}]\n")
}

#[test]
fn valid_watch_repos_load() {
    let tabla: Vec<(&str, Vec<WatchRepo>)> = vec![
        ("'github:a/b'", vec![repo(Forge::Github, "a/b")]),
        ("'gitlab:g/sub/p'", vec![repo(Forge::Gitlab, "g/sub/p")]),
        ("'gitlab:g/p'", vec![repo(Forge::Gitlab, "g/p")]),
        (
            "'github:a.b_c-d/e.f'",
            vec![repo(Forge::Github, "a.b_c-d/e.f")],
        ),
        (
            "'github:a/b', 'gitlab:g/p'",
            vec![repo(Forge::Github, "a/b"), repo(Forge::Gitlab, "g/p")],
        ),
        ("", vec![]),
    ];
    for (items, want) in tabla {
        let c = Config::parse(&with_items(items)).unwrap_or_else(|e| panic!("{items}: {e}"));
        assert_eq!(c.alerts().watch_repos, want, "{items}");
    }
}

#[test]
fn a_missing_section_or_key_means_no_repos() {
    for text in [BASE.to_owned(), format!("{BASE}[alerts]\n")] {
        let c = Config::parse(&text).expect("válida");
        assert_eq!(c.alerts(), &AlertsConfig::default());
        assert!(c.alerts().watch_repos.is_empty());
    }
}

#[test]
fn exactly_ten_repos_are_allowed() {
    let items: Vec<String> = (0..10).map(|i| format!("'github:a/r{i}'")).collect();
    let c = Config::parse(&with_items(&items.join(", "))).expect("10 valen");
    assert_eq!(c.alerts().watch_repos.len(), 10);
}

#[test]
fn invalid_watch_repos_fail_with_the_line_of_the_key() {
    let eleven: Vec<String> = (0..11).map(|i| format!("'github:a/r{i}'")).collect();
    let mut malos: Vec<String> = [
        "github:-x/b",
        "github:a/..",
        "github:a/.",
        "github:a",
        "github:a/b/c",
        "github:",
        "github:/b",
        "github:a/",
        "github:a b/c",
        "github:ü/b",
        "gitlab:p",
        "gitlab:g//p",
        "gitlab:g/../p",
        "gitlab:g/-p",
        "bitbucket:a/b",
        "GitHub:a/b",
        "a/b",
        "",
    ]
    .iter()
    .map(|s| format!("'{s}'"))
    .collect();
    malos.push(eleven.join(", "));
    for items in malos {
        match Config::parse(&with_items(&items)) {
            Err(ConfigError::Parse { line: Some(6) }) => {}
            otro => panic!("{items}: se esperaba Parse en la línea 6, llegó {otro:?}"),
        }
    }
}

#[test]
fn an_unknown_key_in_alerts_fails() {
    let text = format!("{BASE}[alerts]\nwatch_repo = ['github:a/b']\n");
    assert!(matches!(
        Config::parse(&text),
        Err(ConfigError::Parse { line: Some(_) })
    ));
}

#[test]
fn the_parse_error_names_the_section_and_never_the_value() {
    // Un trozo que no sale en ningún texto fijo: si aparece, es que se coló el valor.
    let sentinel = "SENTINELA_9f3c";
    for value in [
        format!("github:{sentinel}/.."),
        format!("bitbucket:{sentinel}/b"),
        format!("gitlab:{sentinel}"),
    ] {
        let err = Config::parse(&with_items(&format!("'{value}'"))).expect_err("inválido");
        let shown = format!("{err} | {err:?}");
        assert!(!shown.contains(sentinel), "{shown}");
        let display = err.to_string();
        assert!(display.contains("[alerts]"), "{display}");
        assert!(display.contains("watch_repos"), "{display}");
    }
}

#[test]
fn watch_repo_displays_as_forge_colon_path() {
    assert_eq!(repo(Forge::Github, "a/b").to_string(), "github:a/b");
    assert_eq!(repo(Forge::Gitlab, "g/sub/p").to_string(), "gitlab:g/sub/p");
}

#[test]
fn render_with_alerts_round_trips_through_parse() {
    let v = VoiceConfig::default();
    let casos = vec![
        vec![],
        vec![repo(Forge::Github, "a/b")],
        vec![
            repo(Forge::Github, "a/b"),
            repo(Forge::Gitlab, "g/sub/p"),
            repo(Forge::Github, "x.y_z-1/w"),
        ],
    ];
    for repos in casos {
        let alerts = AlertsConfig {
            watch_repos: repos.clone(),
            ..AlertsConfig::default()
        };
        let text = render_with_alerts(&[prov()], &v, &alerts).expect("render");
        let back = Config::parse(&text).unwrap_or_else(|e| panic!("{e}\n{text}"));
        assert_eq!(back.alerts(), &alerts, "{text}");
        assert_eq!(back.providers(), &[prov()], "{text}");
        assert_eq!(back.voice(), &v, "{text}");
    }
}

#[test]
fn plain_render_still_parses_and_has_no_repos() {
    let text = render(&[prov()], &VoiceConfig::default()).expect("render");
    let back = Config::parse(&text).expect("parse");
    assert!(back.alerts().watch_repos.is_empty());
}

#[test]
fn save_config_from_settings_keeps_the_watch_repos_of_the_file() {
    let d = tempfile::tempdir().expect("tempdir");
    let path = d.path().join("config.toml");
    std::fs::write(
        &path,
        format!("{BASE}[alerts]\nwatch_repos = ['github:a/b', 'gitlab:g/sub/p']\n"),
    )
    .expect("previo");

    // Ajustes solo conoce providers y voice.
    let new = ProviderConfig {
        kind: ProviderKind::Nvidia,
        model: "otro".to_owned(),
        ..prov()
    };
    save_config(&path, std::slice::from_ref(&new), &VoiceConfig::default()).expect("guarda");

    let back = Config::load(&path).expect("se lee");
    assert_eq!(back.providers(), &[new]);
    assert_eq!(
        back.alerts().watch_repos,
        vec![repo(Forge::Github, "a/b"), repo(Forge::Gitlab, "g/sub/p")]
    );
}

#[test]
fn save_config_twice_still_keeps_the_watch_repos() {
    let d = tempfile::tempdir().expect("tempdir");
    let path = d.path().join("config.toml");
    std::fs::write(&path, with_items("'github:a/b'")).expect("previo");
    for model in ["uno", "dos"] {
        let p = ProviderConfig {
            model: model.to_owned(),
            ..prov()
        };
        save_config(&path, &[p], &VoiceConfig::default()).expect("guarda");
    }
    let back = Config::load(&path).expect("se lee");
    assert_eq!(back.alerts().watch_repos, vec![repo(Forge::Github, "a/b")]);
}

#[test]
fn save_config_without_a_previous_file_writes_no_repos() {
    let d = tempfile::tempdir().expect("tempdir");
    let path = d.path().join("config.toml");
    save_config(&path, &[prov()], &VoiceConfig::default()).expect("guarda");
    assert!(
        Config::load(&path)
            .expect("se lee")
            .alerts()
            .watch_repos
            .is_empty()
    );
}

#[test]
fn save_config_over_a_broken_file_does_not_resurrect_anything() {
    let d = tempfile::tempdir().expect("tempdir");
    let path = d.path().join("config.toml");
    std::fs::write(&path, "esto no es toml [[[").expect("previo roto");
    save_config(&path, &[prov()], &VoiceConfig::default()).expect("guarda");
    assert!(
        Config::load(&path)
            .expect("se lee")
            .alerts()
            .watch_repos
            .is_empty()
    );
}

#[test]
fn watch_repo_new_validates_like_the_file() {
    assert_eq!(repo(Forge::Gitlab, "g/sub/p").path(), "g/sub/p");
    assert_eq!(repo(Forge::Github, "a/b").forge(), Forge::Github);
    for (forge, bad) in [
        (Forge::Github, "-x/b"),
        (Forge::Github, "a/.."),
        (Forge::Github, "a"),
        (Forge::Github, "a/b/c"),
        (Forge::Github, "a/b'"),
        (Forge::Gitlab, "p"),
        (Forge::Gitlab, "g//p"),
        (Forge::Gitlab, "g/p\n"),
    ] {
        assert!(WatchRepo::new(forge, bad).is_err(), "{forge:?} {bad:?}");
    }
}

#[test]
fn save_config_keeps_a_valid_alerts_section_of_a_file_broken_elsewhere() {
    // M2 de la G2: el archivo no vale entero (0 proveedores), pero su `[alerts]` sí.
    let d = tempfile::tempdir().expect("tempdir");
    let path = d.path().join("config.toml");
    std::fs::write(
        &path,
        "[voice]\nstt = 'groq'\n\n[alerts]\nwatch_repos = ['github:a/b']\n",
    )
    .expect("previo");
    save_config(&path, &[prov()], &VoiceConfig::default()).expect("guarda");
    let back = Config::load(&path).expect("se lee");
    assert_eq!(back.alerts().watch_repos, vec![repo(Forge::Github, "a/b")]);
}

#[test]
fn save_config_drops_an_invalid_alerts_section_and_still_saves() {
    let d = tempfile::tempdir().expect("tempdir");
    let path = d.path().join("config.toml");
    std::fs::write(&path, "[alerts]\nwatch_repos = ['bitbucket:a/b']\n").expect("previo");
    save_config(&path, &[prov()], &VoiceConfig::default()).expect("guarda");
    let back = Config::load(&path).expect("se lee");
    assert!(back.alerts().watch_repos.is_empty());
    assert_eq!(back.providers(), &[prov()]);
}

// ---------- F5-U11 ----------

#[test]
fn watch_repo_from_str_validates_like_new() {
    assert_eq!(
        "github:a/b".parse::<WatchRepo>(),
        Ok(repo(Forge::Github, "a/b"))
    );
    assert_eq!(
        "gitlab:g/sub/p".parse::<WatchRepo>(),
        Ok(repo(Forge::Gitlab, "g/sub/p"))
    );
    for bad in [
        "bitbucket:a/b",
        "github:-x/b",
        "github:a",
        "a/b",
        "",
        "github:",
        "GitHub:a/b",
    ] {
        assert!(bad.parse::<WatchRepo>().is_err(), "{bad:?}");
    }
}

fn two_repos() -> String {
    format!("{BASE}[alerts]\nwatch_repos = ['github:a/b', 'gitlab:g/sub/p']\n")
}

fn alerts_of(items: Vec<WatchRepo>) -> AlertsConfig {
    AlertsConfig {
        watch_repos: items,
        ..AlertsConfig::default()
    }
}

#[test]
fn save_with_some_replaces_the_list() {
    let d = tempfile::tempdir().expect("tempdir");
    let path = d.path().join("config.toml");
    std::fs::write(&path, two_repos()).expect("previo");
    let new = alerts_of(vec![repo(Forge::Github, "x/y")]);
    save_with(&path, &[prov()], &VoiceConfig::default(), Some(&new)).expect("guarda");
    assert_eq!(Config::load(&path).expect("se lee").alerts(), &new);
}

#[test]
fn save_with_some_empty_clears_the_list() {
    let d = tempfile::tempdir().expect("tempdir");
    let path = d.path().join("config.toml");
    std::fs::write(&path, two_repos()).expect("previo");
    let empty = AlertsConfig::default();
    save_with(&path, &[prov()], &VoiceConfig::default(), Some(&empty)).expect("guarda");
    assert!(
        Config::load(&path)
            .expect("se lee")
            .alerts()
            .watch_repos
            .is_empty()
    );
}

#[test]
fn save_with_none_keeps_the_list_of_the_file() {
    let d = tempfile::tempdir().expect("tempdir");
    let path = d.path().join("config.toml");
    std::fs::write(&path, two_repos()).expect("previo");
    save_with(&path, &[prov()], &VoiceConfig::default(), None).expect("guarda");
    assert_eq!(
        Config::load(&path).expect("se lee").alerts().watch_repos,
        vec![repo(Forge::Github, "a/b"), repo(Forge::Gitlab, "g/sub/p")]
    );
}

#[test]
fn save_with_none_over_a_file_broken_elsewhere_salvages_its_alerts() {
    let d = tempfile::tempdir().expect("tempdir");
    let path = d.path().join("config.toml");
    std::fs::write(
        &path,
        "[voice]\nstt = 'groq'\n\n[alerts]\nwatch_repos = ['github:a/b']\n",
    )
    .expect("previo");
    save_with(&path, &[prov()], &VoiceConfig::default(), None).expect("guarda");
    assert_eq!(
        Config::load(&path).expect("se lee").alerts().watch_repos,
        vec![repo(Forge::Github, "a/b")]
    );
}

#[test]
fn save_with_some_over_a_broken_file_writes_the_given_list_and_no_bak() {
    let d = tempfile::tempdir().expect("tempdir");
    let path = d.path().join("config.toml");
    std::fs::write(&path, "esto no es toml [[[").expect("previo roto");
    let new = alerts_of(vec![repo(Forge::Github, "x/y")]);
    save_with(&path, &[prov()], &VoiceConfig::default(), Some(&new)).expect("guarda");
    assert_eq!(Config::load(&path).expect("se lee").alerts(), &new);
    assert!(
        !d.path().join("config.toml.bak").exists(),
        "un archivo roto no pisa el .bak"
    );
}

#[test]
fn save_with_some_keeps_the_bak_of_the_previous_valid_file() {
    let d = tempfile::tempdir().expect("tempdir");
    let path = d.path().join("config.toml");
    let before = two_repos();
    std::fs::write(&path, &before).expect("previo");
    let new = alerts_of(vec![]);
    save_with(&path, &[prov()], &VoiceConfig::default(), Some(&new)).expect("guarda");
    let bak = std::fs::read_to_string(d.path().join("config.toml.bak")).expect(".bak");
    assert_eq!(bak, before);
}

#[test]
fn save_with_none_behaves_like_save_config() {
    let run = |with: bool| {
        let d = tempfile::tempdir().expect("tempdir");
        let path = d.path().join("config.toml");
        std::fs::write(&path, two_repos()).expect("previo");
        let p = ProviderConfig {
            model: "otro".to_owned(),
            ..prov()
        };
        if with {
            save_with(&path, &[p], &VoiceConfig::default(), None).expect("guarda");
        } else {
            save_config(&path, &[p], &VoiceConfig::default()).expect("guarda");
        }
        (
            std::fs::read_to_string(&path).expect("config"),
            std::fs::read_to_string(d.path().join("config.toml.bak")).expect("bak"),
        )
    };
    assert_eq!(run(true), run(false));
}

// ---------- M7 del cierre de F5 ----------

#[test]
fn save_config_over_an_unreadable_file_keeps_a_copy_in_ilegible() {
    let d = tempfile::tempdir().expect("tempdir");
    let path = d.path().join("config.toml");
    let broken = "[alerts]\nwatch_repos = ['github:a/b']\nroto = [[[\n";
    std::fs::write(&path, broken).expect("previo roto");
    save_config(&path, &[prov()], &VoiceConfig::default()).expect("guarda");
    let copy = d.path().join("config.toml.ilegible");
    assert_eq!(std::fs::read_to_string(&copy).expect("copia"), broken);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&copy).expect("meta").permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    // ADR-30 sigue igual: un archivo roto no va a `.bak`.
    assert!(!d.path().join("config.toml.bak").exists());
    // Ya legible: el siguiente guardado va a `.bak` y no toca la copia.
    let mut other = prov();
    other.model = "otro".to_owned();
    save_config(&path, &[other], &VoiceConfig::default()).expect("guarda otra vez");
    assert!(d.path().join("config.toml.bak").exists());
    assert_eq!(std::fs::read_to_string(&copy).expect("copia"), broken);
}

#[test]
fn save_config_over_a_valid_or_missing_file_writes_no_ilegible() {
    let d = tempfile::tempdir().expect("tempdir");
    let path = d.path().join("config.toml");
    save_config(&path, &[prov()], &VoiceConfig::default()).expect("sin archivo");
    let mut other = prov();
    other.model = "otro".to_owned();
    save_config(&path, &[other], &VoiceConfig::default()).expect("sobre uno válido");
    assert!(!d.path().join("config.toml.ilegible").exists());
}

// ---------- MB-01 (RF-06.7): `[alerts] battery/disk/speak`, `[apps] off` y `ConfigDraft` ----------
//
// CONTRATO MB-01 (para `gan-generator`), en `dayana_common::config`:
// - `AlertsConfig` gana tres `pub bool`: `battery`, `disk` y `speak`; por defecto `true` (también
//   con `[alerts]` ausente o vacío). Sigue siendo `Default + Eq + deny_unknown_fields`. `render` los
//   escribe y `parse` los relee (ida y vuelta). Los literales `AlertsConfig { watch_repos }` de
//   otros crates pasan a `..AlertsConfig::default()`.
// - `App` (`Debug, Clone, Copy, PartialEq, Eq, Hash`), las que existen hoy (ADR-43): `Music`,
//   `Apps`, `WifiBluetooth`, `ClaudeCode`, `Screen`, `Meet`, `Terminal`, `Calendar`, `Github`,
//   `Gitlab`. `App::ALL: [App; 10]` y `App::name(self) -> &'static str` (`music`, `apps`,
//   `wifi_bluetooth`, `claude_code`, `screen`, `meet`, `terminal`, `calendar`, `github`, `gitlab`),
//   que es el valor de `[apps] off`. MC-02/MC-03 añadirán `gmail` y `drive`.
// - `AppsOff` (`Debug, Clone, Copy, Default, PartialEq, Eq`): `AppsOff::default()` = ninguna apagada,
//   `AppsOff::ALL`, `with(self, App) -> AppsOff`, `is_off(self, App) -> bool`,
//   `iter(self) -> impl Iterator<Item = App>` (en el orden de `App::ALL`) y `is_empty(self)`.
// - `[apps] off = ['music', ...]` en `config.toml` (sección opcional, `deny_unknown_fields`;
//   repetidos valen como uno). Un nombre desconocido o una clave desconocida es
//   `ConfigError::Parse { line: Some(línea de la clave) }` y el mensaje NO cita el valor; el
//   `Display` del error nombra `[apps]`. `Config::apps_off(&self) -> AppsOff`.
// - `render_with_alerts` no cambia de firma (= sin apps apagadas). Nuevo
//   `render_full(&[ProviderConfig], &VoiceConfig, &AlertsConfig, AppsOff) -> Result<String, RenderError>`:
//   escribe `[apps]` solo si hay alguna apagada.
// - `ConfigDraft<'a> { pub providers: &'a [ProviderConfig], pub voice: &'a VoiceConfig,
//   pub alerts: Option<&'a AlertsConfig>, pub apps_off: Option<AppsOff> }` y
//   `ConfigDraft::save(&self, path: &Path) -> Result<Written, SaveConfigError>`: sustituye a
//   `save_config_with_alerts` (que se borra). `None` conserva lo que hay en el archivo (alerts y
//   apps); `Some` escribe eso. `save_config(path, providers, voice)` no cambia (= todo `None`).
//   Mismas garantías de ADR-30 (`.bak`, `.ilegible`, ida y vuelta).
// - R-65 (falla cerrado), con `apps_off: None` y un archivo que existe pero no vale entero: se rescata
//   su `[apps]` si se lee (TOML válido y nombres válidos); si el archivo no es UTF-8, no es TOML o su
//   `[apps]` no es válido, se guarda con `AppsOff::ALL` apagadas. Sin archivo, o con un archivo roto
//   que no tiene `[apps]`, no se apaga nada.

use dayana_common::config::{App, AppsOff, render_full};

fn with_apps(off: &str) -> String {
    format!("{BASE}[apps]\noff = [{off}]\n")
}

const APP_NAMES: [(&str, App); 12] = [
    ("music", App::Music),
    ("apps", App::Apps),
    ("wifi_bluetooth", App::WifiBluetooth),
    ("claude_code", App::ClaudeCode),
    ("screen", App::Screen),
    ("meet", App::Meet),
    ("terminal", App::Terminal),
    ("calendar", App::Calendar),
    ("github", App::Github),
    ("gitlab", App::Gitlab),
    ("gmail", App::Gmail),
    ("drive", App::Drive),
];

fn draft_save(
    path: &std::path::Path,
    alerts: Option<&AlertsConfig>,
    apps: Option<AppsOff>,
) -> Result<dayana_common::fsutil::Written, dayana_common::config::SaveConfigError> {
    ConfigDraft {
        providers: &[prov()],
        voice: &VoiceConfig::default(),
        alerts,
        apps_off: apps,
        island_position: None,
        accent: None,
        ram_total_mb: None,
    }
    .save(path)
}

#[test]
fn alerts_flags_default_to_true_with_or_without_the_section() {
    for text in [
        BASE.to_owned(),
        format!("{BASE}[alerts]\n"),
        with_items("'github:a/b'"),
    ] {
        let a = Config::parse(&text).expect("válida").alerts().clone();
        assert!(a.battery && a.disk && a.speak, "{text}");
    }
    let d = AlertsConfig::default();
    assert!(d.battery && d.disk && d.speak);
}

#[test]
fn alerts_flags_are_read_and_round_trip_through_render() {
    let text = format!("{BASE}[alerts]\nbattery = false\ndisk = true\nspeak = false\n");
    let a = Config::parse(&text).expect("válida").alerts().clone();
    assert!(!a.battery && a.disk && !a.speak);
    for (battery, disk, speak) in [
        (false, true, false),
        (true, false, true),
        (false, false, false),
    ] {
        let alerts = AlertsConfig {
            watch_repos: vec![repo(Forge::Github, "a/b")],
            battery,
            disk,
            speak,
        };
        let text = render_with_alerts(&[prov()], &VoiceConfig::default(), &alerts).expect("render");
        let back = Config::parse(&text).unwrap_or_else(|e| panic!("{e}\n{text}"));
        assert_eq!(back.alerts(), &alerts, "{text}");
    }
}

#[test]
fn a_non_boolean_alerts_flag_fails_on_its_line() {
    for body in ["battery = 'no'\n", "disk = 1\n", "speak = \"true\"\n"] {
        match Config::parse(&format!("{BASE}[alerts]\n{body}")) {
            Err(ConfigError::Parse { line: Some(6) }) => {}
            otro => panic!("{body}: se esperaba Parse en la línea 6, llegó {otro:?}"),
        }
    }
}

#[test]
fn no_new_keys_means_everything_is_as_before() {
    let c = Config::parse(BASE).expect("válida");
    assert!(c.apps_off().is_empty());
    assert_eq!(c.apps_off(), AppsOff::default());
    assert!(c.voice().length_scale().is_none());
    assert!(c.voice().noise_scale().is_none());
    assert!(c.voice().noise_w().is_none());
    // Ida y vuelta de una config «de antes»: sin claves nuevas, se relee igual.
    let alerts = AlertsConfig::default();
    let text = render_full(c.providers(), c.voice(), &alerts, AppsOff::default()).expect("render");
    let back = Config::parse(&text).expect("parse");
    assert_eq!(back, c, "{text}");
    assert!(
        !text.contains("[apps]"),
        "sin apagadas no se escribe [apps]: {text}"
    );
}

#[test]
fn each_app_name_is_read_and_has_its_name() {
    assert_eq!(App::ALL.len(), APP_NAMES.len());
    for (name, app) in APP_NAMES {
        assert_eq!(app.name(), name);
        assert!(App::ALL.contains(&app), "{name}");
        let c = Config::parse(&with_apps(&format!("'{name}'"))).expect(name);
        assert!(c.apps_off().is_off(app), "{name}");
        assert_eq!(c.apps_off().iter().collect::<Vec<_>>(), vec![app], "{name}");
    }
}

#[test]
fn apps_off_several_duplicates_and_empty() {
    let c = Config::parse(&with_apps("'music', 'terminal', 'music'")).expect("válida");
    assert_eq!(
        c.apps_off(),
        AppsOff::default().with(App::Music).with(App::Terminal)
    );
    assert!(!c.apps_off().is_off(App::Meet));
    assert!(
        Config::parse(&with_apps(""))
            .expect("vacía")
            .apps_off()
            .is_empty()
    );
    assert!(
        Config::parse(&format!("{BASE}[apps]\n"))
            .expect("[apps] vacío")
            .apps_off()
            .is_empty()
    );
}

#[test]
fn appset_is_copy_and_all_has_every_app() {
    let a = AppsOff::default().with(App::Screen);
    let b = a; // Copy: `a` sigue usable.
    assert_eq!(a, b);
    assert!(AppsOff::default().is_empty());
    assert!(!a.is_empty());
    assert_eq!(AppsOff::ALL.iter().collect::<Vec<_>>(), App::ALL.to_vec());
    // `with` no muta el original.
    assert!(a.with(App::Meet).is_off(App::Meet));
    assert!(!a.is_off(App::Meet));
}

#[test]
fn an_unknown_app_name_fails_on_its_line_and_never_shows_the_value() {
    let sentinel = "SENTINELA_app_7d1e";
    for items in [
        format!("'{sentinel}'"),
        format!("'music', '{sentinel}'"),
        "'Music'".to_owned(),
        "'wifi'".to_owned(),
        "''".to_owned(),
        "5".to_owned(),
    ] {
        let err = Config::parse(&with_apps(&items)).expect_err(&items);
        assert!(
            matches!(err, ConfigError::Parse { line: Some(6) }),
            "{items}: {err:?}"
        );
        let shown = format!("{err} | {err:?}");
        assert!(!shown.contains(sentinel), "{shown}");
        assert!(err.to_string().contains("[apps]"), "{err}");
    }
    // Clave desconocida y `off` que no es una lista.
    for body in ["on = ['music']\n", "off = 'music'\n"] {
        let r = Config::parse(&format!("{BASE}[apps]\n{body}"));
        assert!(
            matches!(r, Err(ConfigError::Parse { line: Some(6) })),
            "{body}: {r:?}"
        );
    }
}

#[test]
fn render_full_writes_apps_and_round_trips() {
    for apps in [
        AppsOff::default().with(App::Music),
        AppsOff::default()
            .with(App::Github)
            .with(App::Gitlab)
            .with(App::Meet),
        AppsOff::ALL,
    ] {
        let alerts = AlertsConfig::default();
        let text = render_full(&[prov()], &VoiceConfig::default(), &alerts, apps).expect("render");
        let back = Config::parse(&text).unwrap_or_else(|e| panic!("{e}\n{text}"));
        assert_eq!(back.apps_off(), apps, "{text}");
        assert_eq!(back.alerts(), &alerts, "{text}");
    }
}

#[test]
fn draft_with_none_keeps_alerts_and_apps_of_the_file() {
    let d = tempfile::tempdir().expect("tempdir");
    let path = d.path().join("config.toml");
    std::fs::write(
        &path,
        format!(
            "{BASE}[alerts]\nwatch_repos = ['github:a/b']\nbattery = false\n\n[apps]\noff = ['music', 'meet']\n"
        ),
    )
    .expect("previo");
    let mut other = prov();
    other.model = "otro".to_owned();
    ConfigDraft {
        providers: &[other],
        voice: &VoiceConfig::default(),
        alerts: None,
        apps_off: None,
        island_position: None,
        accent: None,
        ram_total_mb: None,
    }
    .save(&path)
    .expect("guarda");
    let back = Config::load(&path).expect("se lee");
    assert_eq!(back.providers()[0].model, "otro");
    assert_eq!(back.alerts().watch_repos, vec![repo(Forge::Github, "a/b")]);
    assert!(!back.alerts().battery, "battery = false se conserva");
    assert_eq!(
        back.apps_off(),
        AppsOff::default().with(App::Music).with(App::Meet)
    );
}

#[test]
fn draft_with_some_replaces_apps_and_some_empty_turns_them_all_on() {
    let d = tempfile::tempdir().expect("tempdir");
    let path = d.path().join("config.toml");
    std::fs::write(&path, with_apps("'music'")).expect("previo");
    let new = AppsOff::default().with(App::Terminal);
    draft_save(&path, None, Some(new)).expect("guarda");
    assert_eq!(Config::load(&path).expect("se lee").apps_off(), new);
    draft_save(&path, None, Some(AppsOff::default())).expect("guarda");
    assert!(Config::load(&path).expect("se lee").apps_off().is_empty());
}

#[test]
fn draft_keeps_the_bak_of_the_previous_valid_file() {
    let d = tempfile::tempdir().expect("tempdir");
    let path = d.path().join("config.toml");
    let before = with_apps("'music'");
    std::fs::write(&path, &before).expect("previo");
    draft_save(&path, None, Some(AppsOff::default())).expect("guarda");
    assert_eq!(
        std::fs::read_to_string(d.path().join("config.toml.bak")).expect(".bak"),
        before
    );
}

#[test]
fn draft_without_a_file_turns_nothing_off() {
    let d = tempfile::tempdir().expect("tempdir");
    let path = d.path().join("config.toml");
    draft_save(&path, None, None).expect("guarda");
    let back = Config::load(&path).expect("se lee");
    assert!(back.apps_off().is_empty());
    assert!(back.alerts().battery && back.alerts().disk && back.alerts().speak);
}

#[test]
fn draft_over_a_file_broken_elsewhere_salvages_its_apps() {
    let d = tempfile::tempdir().expect("tempdir");
    let path = d.path().join("config.toml");
    // `[voice]` roto (stt desconocido), pero `[apps]` es válida.
    std::fs::write(
        &path,
        "[voice]\nstt = 'nada'\n\n[apps]\noff = ['music', 'terminal']\n",
    )
    .expect("previo");
    draft_save(&path, None, None).expect("guarda");
    assert_eq!(
        Config::load(&path).expect("se lee").apps_off(),
        AppsOff::default().with(App::Music).with(App::Terminal)
    );
}

#[test]
fn draft_over_an_unreadable_file_fails_closed_with_all_apps_off() {
    let d = tempfile::tempdir().expect("tempdir");
    let path = d.path().join("config.toml");
    let casos: Vec<(&str, Vec<u8>)> = vec![
        ("no es toml", b"esto no es toml [[[".to_vec()),
        ("no es utf-8", vec![0xff, 0xfe, 0x00, 0x9f]),
        (
            "[apps] con un nombre desconocido y otra sección rota",
            b"[voice]\nstt = 'nada'\n\n[apps]\noff = ['music', 'inventada']\n".to_vec(),
        ),
        (
            "[apps] con un tipo que no es lista y otra sección rota",
            b"[voice]\nstt = 'nada'\n\n[apps]\noff = 5\n".to_vec(),
        ),
    ];
    for (caso, bytes) in casos {
        std::fs::write(&path, &bytes).expect("previo roto");
        draft_save(&path, None, None).expect("guarda");
        assert_eq!(
            Config::load(&path).expect("se lee").apps_off(),
            AppsOff::ALL,
            "{caso}: debía quedar con todas las apps apagadas"
        );
    }
}

#[test]
fn draft_with_some_over_an_unreadable_file_writes_what_it_is_given() {
    let d = tempfile::tempdir().expect("tempdir");
    let path = d.path().join("config.toml");
    std::fs::write(&path, "esto no es toml [[[").expect("previo roto");
    draft_save(&path, None, Some(AppsOff::default())).expect("guarda");
    assert!(Config::load(&path).expect("se lee").apps_off().is_empty());
}

#[test]
fn draft_over_a_broken_file_without_apps_turns_nothing_off() {
    let d = tempfile::tempdir().expect("tempdir");
    let path = d.path().join("config.toml");
    std::fs::write(&path, "[voice]\nstt = 'nada'\n").expect("previo roto, sin [apps]");
    draft_save(&path, None, None).expect("guarda");
    assert!(Config::load(&path).expect("se lee").apps_off().is_empty());
}
