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
//! - `save_config_with_alerts(path, providers, voice, Option<&AlertsConfig>) -> Result<Written,
//!   SaveConfigError>`: `None` = lo de `save_config` (conserva el `[alerts]` del archivo, incluida
//!   la salvada con `kept_alerts`); `Some` escribe esa lista (vacía incluida). Mantiene el `.bak`
//!   (ADR-30) y la comprobación de ida y vuelta. `save_config(..)` = `.., None`.
//! - `save_config` no cambia de firma: conserva el `[alerts]` del archivo actual si este es un
//!   `config.toml` válido (§0.2, punto 10); si no hay archivo o no es válido, no escribe `[alerts]`
//!   con entradas.

use dayana_common::config::{
    AlertsConfig, Config, ConfigError, Forge, ProviderConfig, ProviderKind, VoiceConfig, WatchRepo,
    render, render_with_alerts, save_config, save_config_with_alerts,
};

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
    AlertsConfig { watch_repos: items }
}

#[test]
fn save_with_some_replaces_the_list() {
    let d = tempfile::tempdir().expect("tempdir");
    let path = d.path().join("config.toml");
    std::fs::write(&path, two_repos()).expect("previo");
    let new = alerts_of(vec![repo(Forge::Github, "x/y")]);
    save_config_with_alerts(&path, &[prov()], &VoiceConfig::default(), Some(&new)).expect("guarda");
    assert_eq!(Config::load(&path).expect("se lee").alerts(), &new);
}

#[test]
fn save_with_some_empty_clears_the_list() {
    let d = tempfile::tempdir().expect("tempdir");
    let path = d.path().join("config.toml");
    std::fs::write(&path, two_repos()).expect("previo");
    let empty = AlertsConfig::default();
    save_config_with_alerts(&path, &[prov()], &VoiceConfig::default(), Some(&empty))
        .expect("guarda");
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
    save_config_with_alerts(&path, &[prov()], &VoiceConfig::default(), None).expect("guarda");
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
    save_config_with_alerts(&path, &[prov()], &VoiceConfig::default(), None).expect("guarda");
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
    save_config_with_alerts(&path, &[prov()], &VoiceConfig::default(), Some(&new)).expect("guarda");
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
    save_config_with_alerts(&path, &[prov()], &VoiceConfig::default(), Some(&new)).expect("guarda");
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
            save_config_with_alerts(&path, &[p], &VoiceConfig::default(), None).expect("guarda");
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
    use std::os::unix::fs::PermissionsExt;
    let d = tempfile::tempdir().expect("tempdir");
    let path = d.path().join("config.toml");
    let broken = "[alerts]\nwatch_repos = ['github:a/b']\nroto = [[[\n";
    std::fs::write(&path, broken).expect("previo roto");
    save_config(&path, &[prov()], &VoiceConfig::default()).expect("guarda");
    let copy = d.path().join("config.toml.ilegible");
    assert_eq!(std::fs::read_to_string(&copy).expect("copia"), broken);
    let mode = std::fs::metadata(&copy).expect("meta").permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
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
