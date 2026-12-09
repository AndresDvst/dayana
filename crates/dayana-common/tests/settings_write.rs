#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

//! F4-U08a: escritura segura de `config.toml` y `secrets.toml` (ADR-30, CC-03.5, D-19).
//! Solo API pública; todo en un `TempDir`, ninguna clave real.
//!
//! Contrato fijado (RED; los nombres de los tipos de error los decide el implementador, las
//! pruebas solo exigen `Debug` + `Display` en ellos):
//! - `fsutil::write_atomic(&Path, &[u8], access: FileAccess, before_rename: impl FnOnce(&Path) -> io::Result<()>)
//!   -> io::Result<()>`; el temporal es `.<nombre>.<pid>.tmp` en la misma carpeta.
//! - `SttChoice::name() -> &'static str` (`groq`, `local`, `nvidia`, `openrouter`).
//! - `config::render(&[ProviderConfig], &VoiceConfig) -> Result<String, RenderError>` con
//!   `RenderError::Unsupported { index, field }` (sin el valor).
//! - `config::save_config(&Path, &[ProviderConfig], &VoiceConfig) -> Result<(), E>`; el respaldo
//!   es `<path>.bak` (extensión añadida, p. ej. `config.toml.bak`) en 600.
//! - `secrets::{is_valid_key(&str) -> bool, save_key(&Path, ProviderKind, &str) -> Result<(), E>}`,
//!   `Secrets::set(&mut self, ProviderKind, ApiKey)` y `Secrets::render(&self) -> String`.
//! - `DayanaProxy::reload_config() -> zbus::Result<()>`.
//! - O-1 (G0 de F5): `_` es carácter válido de una clave.
//!
//! F5-U05a (ADR-33, RF-08.10), contrato fijado (RED):
//! - `secrets::GoogleCreds { pub client_id: ApiKey, pub secret: ApiKey, pub refresh: ApiKey }`
//!   (`Debug` + `Clone` + `PartialEq`; el `Debug` no enseña valores porque `ApiKey` da `***`).
//! - Claves de `secrets.toml`: `gcal_client_id`, `gcal_secret`, `gcal_refresh`.
//! - `Secrets::google(&self) -> Option<&GoogleCreds>`: `Some` solo con las tres (todo o nada).
//! - `Secrets::set_google(&mut self, GoogleCreds)`.
//! - `Secrets::keys()` también da las tres; `Secrets::render()` las escribe tras las de los
//!   proveedores, en ese orden.
//! - `secrets::save_google_since(&Path, GoogleCreds, since: u64) -> Result<Written, SaveKeyError>`
//!   (MB-10a; antes `save_google`): como `save_key` (conserva el resto, 600, comprueba el
//!   temporal); un valor no válido es `SaveKeyError::BadKey`.
//! - `UnknownKey` nombra las tres en `valid`; `BadKeyValue` usa el nombre `gcal_*` como proveedor.
//! - `config::{read_small_file, ReadError}` pasan a `pub` (C14).

use std::fmt::{Debug, Display};
use std::fs;
use std::io;
#[cfg(unix)]
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use dayana_common::config::{
    Config, ProviderConfig, ProviderKind, ReadError, RenderError, SttChoice, VoiceConfig,
    read_small_file, render, save_config,
};
use dayana_common::dbus_api::DayanaProxy;
#[cfg(unix)]
use dayana_common::fsutil::copy_atomic;
use dayana_common::fsutil::{FileAccess, Written, write_atomic};
use dayana_common::secrets::{
    ApiKey, GoogleCreds, Secrets, is_valid_key, remove_google, save_google_since, save_key,
};
use dayana_common::secrets::{SaveKeyError, SecretsError};
use tempfile::TempDir;

fn dir() -> TempDir {
    tempfile::tempdir().expect("tempdir")
}

#[cfg(unix)]
fn mode(path: &Path) -> u32 {
    fs::metadata(path).expect("metadata").permissions().mode() & 0o7777
}

fn names(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(dir)
        .expect("read_dir")
        .map(|e| {
            e.expect("entrada")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    v.sort();
    v
}

/// Texto de `Display` y de `Debug` de un error, juntos.
fn shown<E: Display + Debug>(e: &E) -> String {
    format!("{e} | {e:?}")
}

fn prov(kind: ProviderKind, model: &str) -> ProviderConfig {
    ProviderConfig {
        kind,
        model: model.to_owned(),
        images: false,
        project: None,
        location: None,
    }
}

fn vertex(images: bool) -> ProviderConfig {
    ProviderConfig {
        kind: ProviderKind::Vertex,
        model: "google/gemini-2.5-flash".to_owned(),
        images,
        project: Some("mi-proyecto-1".to_owned()),
        location: Some("europe-west1".to_owned()),
    }
}

/// `VoiceConfig` con valores propios: sus campos son privados, así que se parsea.
fn voice(stt: &str, whisper: &str, piper: &str) -> VoiceConfig {
    let text = format!(
        "[[providers]]\nkind = \"groq\"\nmodel = \"m\"\n\n[voice]\nstt = \"{stt}\"\nwhisper_model = \"{whisper}\"\npiper_voice = \"{piper}\"\n"
    );
    Config::parse(&text).expect("voz válida").voice().clone()
}

// ---------------------------------------------------------------- write_atomic

#[cfg(unix)]
#[test]
fn write_atomic_new_file_is_600() {
    let d = dir();
    let p = d.path().join("a.toml");
    write_atomic(&p, b"hola", FileAccess::Private, |_| Ok(())).expect("escribe");
    assert_eq!(fs::read(&p).expect("leer"), b"hola");
    assert_eq!(mode(&p), 0o600);
    assert_eq!(names(d.path()), ["a.toml"], "sin temporal");
}

#[cfg(unix)]
#[test]
fn write_atomic_normal_is_644() {
    let d = dir();
    let p = d.path().join("a.toml");
    write_atomic(&p, b"x", FileAccess::Normal, |_| Ok(())).expect("escribe");
    assert_eq!(mode(&p), 0o644);
}

#[cfg(unix)]
#[test]
fn write_atomic_private_and_normal_fix_the_mode_when_replacing() {
    // El modo del archivo de antes no se hereda: lo manda el acceso pedido, en los dos sentidos.
    let d = dir();
    let p = d.path().join("a.toml");
    fs::write(&p, "viejo").expect("previo");
    fs::set_permissions(&p, fs::Permissions::from_mode(0o666)).expect("chmod");
    write_atomic(&p, b"x", FileAccess::Private, |_| Ok(())).expect("escribe");
    assert_eq!(mode(&p), 0o600);
    write_atomic(&p, b"y", FileAccess::Normal, |_| Ok(())).expect("escribe");
    assert_eq!(mode(&p), 0o644);
    assert_eq!(fs::read(&p).expect("leer"), b"y");
}

#[cfg(unix)]
#[test]
fn copy_atomic_copies_with_the_requested_access() {
    let d = dir();
    let from = d.path().join("origen.toml");
    fs::write(&from, "contenido").expect("origen");
    fs::set_permissions(&from, fs::Permissions::from_mode(0o666)).expect("chmod");
    let private = d.path().join("privado.toml");
    copy_atomic(&from, &private, FileAccess::Private).expect("copia");
    assert_eq!(fs::read(&private).expect("leer"), b"contenido");
    assert_eq!(mode(&private), 0o600);
    let normal = d.path().join("normal.toml");
    copy_atomic(&from, &normal, FileAccess::Normal).expect("copia");
    assert_eq!(fs::read(&normal).expect("leer"), b"contenido");
    assert_eq!(mode(&normal), 0o644);
    assert_eq!(names(d.path()).len(), 3, "sin temporales");
}

#[cfg(unix)]
#[test]
fn copy_atomic_private_fixes_the_mode_of_an_existing_destination() {
    let d = dir();
    let from = d.path().join("origen.toml");
    fs::write(&from, "nuevo").expect("origen");
    let to = d.path().join("destino.toml");
    fs::write(&to, "viejo").expect("previo");
    fs::set_permissions(&to, fs::Permissions::from_mode(0o644)).expect("chmod");
    copy_atomic(&from, &to, FileAccess::Private).expect("copia");
    assert_eq!(mode(&to), 0o600);
    assert_eq!(fs::read(&to).expect("leer"), b"nuevo");
}

#[test]
fn write_atomic_replaces_content() {
    let d = dir();
    let p = d.path().join("a.toml");
    fs::write(&p, "viejo").expect("previo");
    write_atomic(&p, b"nuevo", FileAccess::Private, |_| Ok(())).expect("escribe");
    assert_eq!(fs::read(&p).expect("leer"), b"nuevo");
    #[cfg(unix)]
    assert_eq!(mode(&p), 0o600);
    assert_eq!(names(d.path()), ["a.toml"]);
}

#[cfg(unix)]
#[test]
fn write_atomic_refuses_a_symlink_and_leaves_the_target_intact() {
    let d = dir();
    let target = d.path().join("real.toml");
    fs::write(&target, "intacto").expect("previo");
    let link = d.path().join("link.toml");
    symlink(&target, &link).expect("symlink");
    assert!(write_atomic(&link, b"nuevo", FileAccess::Private, |_| Ok(())).is_err());
    assert_eq!(fs::read(&target).expect("leer"), b"intacto");
    assert!(fs::symlink_metadata(&link).expect("meta").is_symlink());
    assert_eq!(names(d.path()), ["link.toml", "real.toml"], "sin temporal");
}

#[test]
fn write_atomic_refuses_a_directory() {
    let d = dir();
    let sub = d.path().join("carpeta");
    fs::create_dir(&sub).expect("mkdir");
    assert!(write_atomic(&sub, b"x", FileAccess::Private, |_| Ok(())).is_err());
    assert!(sub.is_dir());
    assert_eq!(names(d.path()), ["carpeta"]);
}

#[cfg(unix)]
#[test]
fn write_atomic_in_a_read_only_directory_fails_and_keeps_the_original() {
    let d = dir();
    let p = d.path().join("a.toml");
    fs::write(&p, "original").expect("previo");
    fs::set_permissions(d.path(), fs::Permissions::from_mode(0o500)).expect("chmod");
    let probe = fs::write(d.path().join("sonda"), "x"); // root ignora chmod: no se puede probar
    if probe.is_ok() {
        fs::set_permissions(d.path(), fs::Permissions::from_mode(0o700)).expect("chmod");
        return;
    }
    let res = write_atomic(&p, b"nuevo", FileAccess::Private, |_| Ok(()));
    fs::set_permissions(d.path(), fs::Permissions::from_mode(0o700)).expect("chmod");
    assert!(res.is_err());
    assert_eq!(fs::read(&p).expect("leer"), b"original");
    assert_eq!(names(d.path()), ["a.toml"], "sin temporal");
}

#[test]
fn write_atomic_failing_hook_skips_rename_and_cleans_up() {
    let d = dir();
    let p = d.path().join("a.toml");
    fs::write(&p, "original").expect("previo");
    let parent = d.path().to_path_buf();
    let res = write_atomic(&p, b"nuevo", FileAccess::Private, |tmp| {
        assert_eq!(tmp.parent(), Some(parent.as_path()), "misma carpeta");
        assert_eq!(
            fs::read(tmp).expect("el temporal ya tiene el contenido"),
            b"nuevo"
        );
        Err(io::Error::other("rechazado"))
    });
    assert!(res.is_err());
    assert_eq!(fs::read(&p).expect("leer"), b"original");
    assert_eq!(names(d.path()), ["a.toml"], "sin temporal");
}

#[test]
fn write_atomic_failing_hook_on_a_new_file_leaves_nothing() {
    let d = dir();
    let p = d.path().join("nuevo.toml");
    let res = write_atomic(&p, b"x", FileAccess::Private, |_| {
        Err(io::Error::other("no"))
    });
    assert!(res.is_err());
    assert!(names(d.path()).is_empty());
}

// ---------------------------------------------------------------- render: ida y vuelta

#[test]
fn render_round_trips_through_config_parse() {
    let default_voice = VoiceConfig::default();
    let casos: Vec<(&str, Vec<ProviderConfig>, VoiceConfig)> = vec![
        (
            "1 proveedor",
            vec![prov(ProviderKind::Nvidia, "minimaxai/minimax-m3.1-flash")],
            default_voice.clone(),
        ),
        (
            "2 proveedores",
            vec![
                prov(ProviderKind::Groq, "llama"),
                prov(ProviderKind::OpenRouter, "a/b:free"),
            ],
            default_voice.clone(),
        ),
        (
            "3 proveedores con vertex",
            vec![
                prov(ProviderKind::Nvidia, "m1"),
                vertex(false),
                prov(ProviderKind::AiStudio, "gemini-3.6-flash"),
            ],
            default_voice.clone(),
        ),
        (
            "vertex con images true",
            vec![vertex(true)],
            default_voice.clone(),
        ),
        (
            "vertex con images false",
            vec![vertex(false)],
            default_voice.clone(),
        ),
        (
            "images true en no vertex",
            vec![ProviderConfig {
                images: true,
                ..prov(ProviderKind::OpenAi, "gpt")
            }],
            default_voice.clone(),
        ),
        (
            "stt groq",
            vec![prov(ProviderKind::Groq, "m")],
            voice("groq", "w.bin", "p"),
        ),
        (
            "stt local",
            vec![prov(ProviderKind::Groq, "m")],
            voice("local", "w.bin", "p"),
        ),
        (
            "stt nvidia",
            vec![prov(ProviderKind::Groq, "m")],
            voice("nvidia", "w.bin", "p"),
        ),
        (
            "stt openrouter",
            vec![prov(ProviderKind::Groq, "m")],
            voice("openrouter", "w.bin", "p"),
        ),
        (
            "voz no por defecto",
            vec![prov(ProviderKind::Groq, "m")],
            voice("local", "ggml-base-q5_1.bin", "es_ES-davefx-medium"),
        ),
    ];
    for (nombre, providers, voice) in casos {
        let text = render(&providers, &voice).unwrap_or_else(|e| panic!("{nombre}: {e}"));
        let back = Config::parse(&text).unwrap_or_else(|e| panic!("{nombre}: {e}\n{text}"));
        assert_eq!(back.providers(), providers.as_slice(), "{nombre}");
        assert_eq!(back.voice(), &voice, "{nombre}");
    }
}

#[test]
fn render_keeps_non_default_voice_names() {
    let v = voice("local", "ggml-base-q5_1.bin", "es_ES-davefx-medium");
    let back = Config::parse(&render(&[prov(ProviderKind::Groq, "m")], &v).expect("render"))
        .expect("parse");
    assert_eq!(back.voice().whisper_model(), "ggml-base-q5_1.bin");
    assert_eq!(back.voice().piper_voice(), "es_ES-davefx-medium");
}

#[test]
fn stt_choice_names_are_the_toml_values() {
    assert_eq!(SttChoice::Groq.name(), "groq");
    assert_eq!(SttChoice::Local.name(), "local");
    assert_eq!(SttChoice::Nvidia.name(), "nvidia");
    assert_eq!(SttChoice::OpenRouter.name(), "openrouter");
}

#[test]
fn render_rejects_quote_newline_and_control_chars_without_the_value() {
    for malo in ["SECRETO'x", "SECRETO\nx", "SECRETO\u{7}x"] {
        let e = render(&[prov(ProviderKind::Groq, malo)], &VoiceConfig::default())
            .expect_err("debía fallar");
        assert!(
            matches!(e, RenderError::Unsupported { index: 0, .. }),
            "{e:?}"
        );
        assert!(
            !shown(&e).contains("SECRETO"),
            "filtra el valor: {}",
            shown(&e)
        );
    }
}

#[test]
fn render_rejects_bad_project_and_location_with_their_index() {
    let mut p = vertex(false);
    p.project = Some("SECRETO'x".to_owned());
    let e =
        render(&[prov(ProviderKind::Groq, "m"), p], &VoiceConfig::default()).expect_err("project");
    assert!(
        matches!(e, RenderError::Unsupported { index: 1, .. }),
        "{e:?}"
    );
    assert!(!shown(&e).contains("SECRETO"));

    let mut p = vertex(false);
    p.location = Some("SECRETO\nx".to_owned());
    let e = render(&[p], &VoiceConfig::default()).expect_err("location");
    assert!(
        matches!(e, RenderError::Unsupported { index: 0, .. }),
        "{e:?}"
    );
    assert!(!shown(&e).contains("SECRETO"));
}

// ---------------------------------------------------------------- save_config

const PREVIO: &str =
    "# comentario del usuario\n[[providers]]\nkind = \"openai\"\nmodel = \"gpt-viejo\"\n";

fn config_with_previous(d: &TempDir) -> PathBuf {
    let p = d.path().join("config.toml");
    fs::write(&p, PREVIO).expect("previo");
    p
}

#[test]
fn save_config_invalid_input_writes_nothing_and_no_bak() {
    let casos: Vec<(&str, Vec<ProviderConfig>)> = vec![
        ("0 proveedores", vec![]),
        (
            "4 proveedores",
            vec![
                prov(ProviderKind::Groq, "a"),
                prov(ProviderKind::Nvidia, "b"),
                prov(ProviderKind::OpenAi, "c"),
                prov(ProviderKind::OpenRouter, "d"),
            ],
        ),
        ("modelo vacío", vec![prov(ProviderKind::Groq, "")]),
    ];
    for (nombre, providers) in casos {
        let d = dir();
        let p = config_with_previous(&d);
        assert!(
            save_config(&p, &providers, &VoiceConfig::default()).is_err(),
            "{nombre}"
        );
        assert_eq!(fs::read_to_string(&p).expect("leer"), PREVIO, "{nombre}");
        assert_eq!(
            names(d.path()),
            ["config.toml"],
            "{nombre}: sin .bak ni temporal"
        );

        let d = dir();
        let p = d.path().join("config.toml");
        assert!(
            save_config(&p, &providers, &VoiceConfig::default()).is_err(),
            "{nombre}"
        );
        assert!(names(d.path()).is_empty(), "{nombre}: no se crea nada");
    }
}

#[test]
fn save_config_valid_keeps_a_bak_with_the_previous_bytes() {
    let d = dir();
    let p = config_with_previous(&d);
    let providers = vec![prov(ProviderKind::Nvidia, "m1"), vertex(true)];
    let v = voice("local", "w.bin", "p");
    save_config(&p, &providers, &v).expect("guarda");

    let bak = d.path().join("config.toml.bak");
    assert_eq!(fs::read_to_string(&bak).expect("bak"), PREVIO);
    #[cfg(unix)]
    assert_eq!(mode(&bak), 0o600);
    #[cfg(unix)]
    assert_eq!(mode(&p), 0o600);
    let back = Config::load(&p).expect("se lee igual");
    assert_eq!(back.providers(), providers.as_slice());
    assert_eq!(back.voice(), &v);
    assert_eq!(names(d.path()), ["config.toml", "config.toml.bak"]);
}

#[test]
fn save_config_without_previous_file_makes_no_bak() {
    let d = dir();
    let p = d.path().join("config.toml");
    save_config(
        &p,
        &[prov(ProviderKind::Groq, "m")],
        &VoiceConfig::default(),
    )
    .expect("guarda");
    assert_eq!(names(d.path()), ["config.toml"]);
    #[cfg(unix)]
    assert_eq!(mode(&p), 0o600);
}

#[test]
fn save_config_twice_bak_is_the_one_before_the_last() {
    let d = dir();
    let p = d.path().join("config.toml");
    let v = VoiceConfig::default();
    save_config(&p, &[prov(ProviderKind::Groq, "uno")], &v).expect("1");
    let primero = fs::read(&p).expect("leer");
    save_config(&p, &[prov(ProviderKind::Groq, "dos")], &v).expect("2");
    assert_eq!(
        fs::read(d.path().join("config.toml.bak")).expect("bak"),
        primero
    );
}

/// F5-U04 amplía esto a sabiendas: hoy `Ajustes` solo edita `providers` y `voice`, y cualquier otra
/// sección hace fallar `Config::parse` (`deny_unknown_fields`). Si F5 añade una, `save_config`
/// debe conservarla y esta prueba debe cambiar con ella.
#[test]
fn an_unknown_config_section_fails_parse_today() {
    let texto = "[[providers]]\nkind = \"groq\"\nmodel = \"m\"\n\n[google]\nenabled = true\n";
    assert!(Config::parse(texto).is_err());
}

// ---------------------------------------------------------------- is_valid_key / Secrets

#[test]
fn is_valid_key_rules() {
    for ok in ["abc123", "a.b~c+d/e=f-g", "abc_def", "_", "SECRETO_OK-1"] {
        assert!(is_valid_key(ok), "{ok}");
    }
    for mal in ["", "a b", "a\"b", "clañe", "a\nb", "a'b", "a\\b", "a\tb"] {
        assert!(!is_valid_key(mal), "{mal:?}");
    }
}

#[test]
fn underscore_key_survives_the_log_filter_assumptions() {
    // El filtro del registro (`logging::redact`) sustituye la clave como texto literal. Eso solo
    // funciona si ni `Debug` ni JSON ni TOML la escapan: con `_` tiene que seguir siendo así.
    let k = "gsk_abc_DEF-123";
    assert!(is_valid_key(k));
    assert_eq!(format!("{k:?}"), format!("\"{k}\""));
    assert!(format!("{{\"k\":{k:?}}}").contains(k));
}

#[test]
fn secrets_render_follows_provider_order_and_round_trips() {
    let mut s = Secrets::default();
    for kind in ProviderKind::ALL.into_iter().rev() {
        s.set(kind, ApiKey::new(format!("clave-{}", kind.name())));
    }
    let text = s.render();
    let mut last = 0;
    for kind in ProviderKind::ALL {
        let pos = text
            .find(&format!("{} = \"clave-{}\"", kind.name(), kind.name()))
            .unwrap_or_else(|| panic!("falta {}: {text}", kind.name()));
        assert!(pos >= last, "fuera de orden: {}", kind.name());
        last = pos;
    }
    let d = dir();
    let p = secrets_file(&d, &text, 0o600);
    let back = Secrets::load(&p).expect("carga");
    for kind in ProviderKind::ALL {
        assert_eq!(
            back.get(kind).map(ApiKey::expose),
            Some(format!("clave-{}", kind.name()).as_str())
        );
    }
}

// ---------------------------------------------------------------- save_key

/// Deja `secrets.toml` como lo dejaría Dayana: en claro con ese modo en Unix; en Windows no hay modo y
/// el contenido va sellado con DPAPI (ADR-67).
fn secrets_file(d: &TempDir, contenido: &str, modo: u32) -> PathBuf {
    let p = d.path().join("secrets.toml");
    #[cfg(unix)]
    {
        fs::write(&p, contenido).expect("previo");
        fs::set_permissions(&p, fs::Permissions::from_mode(modo)).expect("chmod");
    }
    #[cfg(windows)]
    {
        assert_eq!(
            modo, 0o600,
            "en Windows no hay modos: una prueba con otro modo es solo de Unix"
        );
        fs::write(
            &p,
            dayana_win32::dpapi_protect(contenido.as_bytes()).expect("sellar"),
        )
        .expect("previo");
    }
    p
}

/// El contenido del archivo de secretos ya sin sellar (en Unix es el propio archivo).
fn read_plain(p: &Path) -> String {
    #[cfg(unix)]
    return fs::read_to_string(p).expect("leer");
    #[cfg(windows)]
    String::from_utf8(dayana_win32::dpapi_unprotect(&fs::read(p).expect("leer")).expect("desellar"))
        .expect("utf-8")
}

#[test]
fn save_key_creates_the_file_in_600_when_missing() {
    let d = dir();
    let p = d.path().join("secrets.toml");
    save_key(&p, ProviderKind::Nvidia, "nv-123").expect("guarda");
    #[cfg(unix)]
    assert_eq!(mode(&p), 0o600);
    let s = Secrets::load(&p).expect("carga");
    assert_eq!(
        s.get(ProviderKind::Nvidia).map(ApiKey::expose),
        Some("nv-123")
    );
    assert_eq!(names(d.path()), ["secrets.toml"], "sin .bak ni temporal");
}

#[test]
fn save_key_keeps_other_entries_even_if_not_in_providers() {
    // `groq` la usa el Whisper aunque Groq no esté entre los proveedores.
    let d = dir();
    let p = secrets_file(&d, "groq = \"groq-clave-1\"\nopenai = \"oa-1\"\n", 0o600);
    save_key(&p, ProviderKind::Nvidia, "nv-123").expect("guarda");
    let s = Secrets::load(&p).expect("carga");
    assert_eq!(
        s.get(ProviderKind::Groq).map(ApiKey::expose),
        Some("groq-clave-1")
    );
    assert_eq!(
        s.get(ProviderKind::OpenAi).map(ApiKey::expose),
        Some("oa-1")
    );
    assert_eq!(
        s.get(ProviderKind::Nvidia).map(ApiKey::expose),
        Some("nv-123")
    );
    #[cfg(unix)]
    assert_eq!(mode(&p), 0o600);
}

#[test]
fn save_key_replaces_only_its_own_entry() {
    let d = dir();
    let p = secrets_file(&d, "groq = \"vieja\"\nnvidia = \"otra\"\n", 0o600);
    save_key(&p, ProviderKind::Groq, "nueva").expect("guarda");
    let s = Secrets::load(&p).expect("carga");
    assert_eq!(s.get(ProviderKind::Groq).map(ApiKey::expose), Some("nueva"));
    assert_eq!(
        s.get(ProviderKind::Nvidia).map(ApiKey::expose),
        Some("otra")
    );
}

#[test]
fn save_key_accepts_underscore() {
    let d = dir();
    let p = d.path().join("secrets.toml");
    save_key(&p, ProviderKind::Groq, "gsk_abc_123").expect("guarda");
    let s = Secrets::load(&p).expect("`_` también se carga");
    assert_eq!(
        s.get(ProviderKind::Groq).map(ApiKey::expose),
        Some("gsk_abc_123")
    );
}

#[test]
fn save_key_rejects_bad_keys_without_the_value_and_without_touching_the_file() {
    for malo in ["SECRETO 1", "SECRETO\"1", "SECRETOñ1", "", "SECRETO\n1"] {
        let d = dir();
        let p = secrets_file(&d, "groq = \"previa-1\"\n", 0o600);
        let e = save_key(&p, ProviderKind::Nvidia, malo).expect_err("debía fallar");
        assert!(
            !shown(&e).contains("SECRETO"),
            "{malo:?} filtrado: {}",
            shown(&e)
        );
        assert_eq!(read_plain(&p), "groq = \"previa-1\"\n");
        assert_eq!(names(d.path()), ["secrets.toml"]);

        let d = dir();
        let p = d.path().join("secrets.toml");
        assert!(save_key(&p, ProviderKind::Nvidia, malo).is_err());
        assert!(names(d.path()).is_empty(), "no se crea el archivo");
    }
}

#[cfg(unix)]
#[test]
fn save_key_refuses_an_insecure_or_invalid_file_and_leaves_it_byte_identical() {
    let valida = "SECRETO_OK-1";
    let casos: Vec<(&str, String, u32)> = vec![
        ("644", "groq = \"previa-1\"\n".to_owned(), 0o644),
        ("640", "groq = \"previa-1\"\n".to_owned(), 0o640),
        (
            "toml roto",
            "esto no es toml {{{ SECRETO_ANTIGUO\n".to_owned(),
            0o600,
        ),
        (
            "nombre desconocido",
            "otro = \"previa-1\"\n".to_owned(),
            0o600,
        ),
        (
            "clave con espacio",
            "groq = \"con espacio\"\n".to_owned(),
            0o600,
        ),
        ("no utf-8", String::new(), 0o600),
    ];
    for (nombre, contenido, modo) in casos {
        let d = dir();
        let p = secrets_file(&d, &contenido, modo);
        if nombre == "no utf-8" {
            fs::write(&p, [0xff, 0xfe, b'=']).expect("bytes");
        }
        let antes = fs::read(&p).expect("leer");
        let e = save_key(&p, ProviderKind::Nvidia, valida).expect_err(nombre);
        assert!(!shown(&e).contains("SECRETO"), "{nombre}: {}", shown(&e));
        assert!(!shown(&e).contains("previa-1"), "{nombre}: {}", shown(&e));
        assert_eq!(
            fs::read(&p).expect("leer"),
            antes,
            "{nombre}: archivo cambiado"
        );
        assert_eq!(mode(&p), modo, "{nombre}: modo cambiado");
        assert_eq!(names(d.path()), ["secrets.toml"], "{nombre}: sin temporal");
    }
}

#[cfg(unix)]
#[test]
fn save_key_refuses_a_directory_and_a_symlink() {
    let d = dir();
    let sub = d.path().join("secrets.toml");
    fs::create_dir(&sub).expect("mkdir");
    let e = save_key(&sub, ProviderKind::Groq, "SECRETO_OK").expect_err("carpeta");
    assert!(!shown(&e).contains("SECRETO"));

    let d = dir();
    let real = d.path().join("real.toml");
    fs::write(&real, "groq = \"previa-1\"\n").expect("previo");
    fs::set_permissions(&real, fs::Permissions::from_mode(0o600)).expect("chmod");
    let link = d.path().join("secrets.toml");
    symlink(&real, &link).expect("symlink");
    let e = save_key(&link, ProviderKind::Groq, "SECRETO_OK").expect_err("enlace");
    assert!(!shown(&e).contains("SECRETO"));
    assert_eq!(
        fs::read_to_string(&real).expect("leer"),
        "groq = \"previa-1\"\n"
    );
}

#[cfg(unix)]
#[test]
fn save_key_result_is_always_600() {
    let d = dir();
    let p = d.path().join("secrets.toml");
    for (kind, k) in [
        (ProviderKind::Groq, "a-1"),
        (ProviderKind::Nvidia, "b-2"),
        (ProviderKind::Groq, "c_3"),
    ] {
        save_key(&p, kind, k).expect("guarda");
        assert_eq!(mode(&p), 0o600);
    }
}

// ---------------------------------------------------------------- reload_config

/// Contrato de compilación: `reload_config()` existe en el proxy, sin argumentos.
#[allow(dead_code)]
async fn reload_config_takes_no_arguments(proxy: &DayanaProxy<'_>) -> zbus::Result<()> {
    proxy.reload_config().await
}

// ---------------------------------------------------------------- G2 de F4-U08a

#[test]
fn write_atomic_reports_the_directory_sync_when_it_works() {
    let d = dir();
    let p = d.path().join("a.toml");
    let w = write_atomic(&p, b"x", FileAccess::Private, |_| Ok(())).expect("escribe");
    assert!(w.dir_synced, "en un TempDir la carpeta se sincroniza");
}

#[cfg(unix)]
#[test]
fn write_atomic_refuses_a_planted_temp_file_or_link_and_leaves_both_alone() {
    let tmp_name = format!(".a.toml.{}.tmp", std::process::id());
    // Como archivo normal.
    let d = dir();
    let p = d.path().join("a.toml");
    fs::write(&p, "original").expect("previo");
    let planted = d.path().join(&tmp_name);
    fs::write(&planted, "ajeno").expect("plantado");
    assert!(write_atomic(&p, b"nuevo", FileAccess::Private, |_| Ok(())).is_err());
    assert_eq!(fs::read(&p).expect("leer"), b"original");
    assert_eq!(fs::read(&planted).expect("sigue"), b"ajeno", "no se borra");
    // Como enlace a una «víctima».
    let d = dir();
    let p = d.path().join("a.toml");
    let victim = d.path().join("victima");
    fs::write(&victim, "intacta").expect("víctima");
    symlink(&victim, d.path().join(&tmp_name)).expect("enlace plantado");
    assert!(write_atomic(&p, b"nuevo", FileAccess::Private, |_| Ok(())).is_err());
    assert_eq!(fs::read(&victim).expect("leer"), b"intacta");
    assert!(
        fs::symlink_metadata(d.path().join(&tmp_name))
            .expect("sigue")
            .is_symlink()
    );
    assert!(!p.exists());
}

#[cfg(unix)]
/// Escribe con los dos accesos y exige el modo exacto, sea cual sea la `umask` del proceso.
fn assert_exact_modes() {
    let d = dir();
    // Con umask 0277 la carpeta nace con 0500: la umask solo debe afectar al archivo que se prueba.
    fs::set_permissions(d.path(), fs::Permissions::from_mode(0o700)).expect("chmod de la carpeta");
    let private = d.path().join("privado.toml");
    write_atomic(&private, b"x", FileAccess::Private, |_| Ok(())).expect("escribe");
    assert_eq!(mode(&private), 0o600, "la umask no recorta Private");
    let normal = d.path().join("normal.toml");
    write_atomic(&normal, b"x", FileAccess::Normal, |_| Ok(())).expect("escribe");
    assert_eq!(mode(&normal), 0o644, "la umask no recorta Normal");
}

#[cfg(unix)]
/// Con `umask 0277` el `open` deja 0o400 en los dos (quita el bit de escritura del dueño), así
/// que solo el `fchmod` posterior da 0o600 y 0o644. Con la `umask` de siempre (022), 0o644 saldría
/// solo y la prueba no vería si falta el `fchmod`. Como no hay `libc` ni `unsafe`, la `umask` se
/// fija en un hijo: el mismo binario de pruebas relanzado por `sh`, sin tocar a las demás pruebas.
#[test]
#[allow(clippy::disallowed_methods)] // el hijo es el propio binario de pruebas, sin `reaper`
fn write_atomic_sets_the_exact_mode_even_past_the_umask() {
    const CHILD: &str = "DAYANA_TEST_UMASK_CHILD";
    const NAME: &str = "write_atomic_sets_the_exact_mode_even_past_the_umask";
    if std::env::var_os(CHILD).is_some() {
        assert_exact_modes();
        return;
    }
    assert_exact_modes();
    let exe = std::env::current_exe().expect("ejecutable de pruebas");
    let out = std::process::Command::new("sh")
        .args(["-c", "umask 0277 && exec \"$0\" \"$@\""])
        .arg(&exe)
        .args(["--exact", NAME, "--test-threads=1"])
        .env(CHILD, "1")
        .output()
        .expect("lanza el hijo");
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "falló con umask 0277:\n{text}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        text.contains("1 passed"),
        "el hijo no corrió la prueba:\n{text}"
    );
}

#[cfg(unix)]
#[test]
fn write_atomic_says_when_the_temp_file_could_not_be_removed() {
    let d = dir();
    let p = d.path().join("a.toml");
    let probe_dir = d.path().to_path_buf();
    let res = write_atomic(&p, b"x", FileAccess::Private, |_| {
        fs::set_permissions(&probe_dir, fs::Permissions::from_mode(0o500))?;
        Err(io::Error::other("rechazado"))
    });
    let root = fs::write(d.path().join("sonda"), "x").is_ok(); // root ignora chmod
    fs::set_permissions(d.path(), fs::Permissions::from_mode(0o700)).expect("chmod");
    if root {
        return;
    }
    let e = res.expect_err("debía fallar");
    assert!(e.to_string().contains("rechazado"), "{e}");
    assert!(
        e.to_string().contains("no se pudo borrar el temporal"),
        "{e}"
    );
}

#[test]
fn a_missing_config_directory_is_a_clear_error_and_is_not_created() {
    let d = dir();
    let missing = d.path().join("no-existe");
    let e = save_config(
        &missing.join("config.toml"),
        &[prov(ProviderKind::Groq, "m")],
        &VoiceConfig::default(),
    )
    .expect_err("sin carpeta");
    assert!(shown(&e).contains("no-existe"), "{}", shown(&e));
    let e = save_key(
        &missing.join("secrets.toml"),
        ProviderKind::Groq,
        "SECRETO_OK",
    )
    .expect_err("sin carpeta");
    assert!(shown(&e).contains("no-existe"), "{}", shown(&e));
    assert!(!shown(&e).contains("SECRETO"));
    assert!(!missing.exists(), "no se crea la carpeta");
}

#[cfg(unix)]
#[test]
fn save_config_through_a_symlink_fails_without_touching_the_victim_or_making_a_bak() {
    let d = dir();
    let victim = d.path().join("victima.toml");
    fs::write(&victim, PREVIO).expect("víctima");
    let p = d.path().join("config.toml");
    symlink(&victim, &p).expect("enlace");
    assert!(
        save_config(
            &p,
            &[prov(ProviderKind::Groq, "m")],
            &VoiceConfig::default()
        )
        .is_err()
    );
    assert_eq!(fs::read_to_string(&victim).expect("leer"), PREVIO);
    assert_eq!(names(d.path()), ["config.toml", "victima.toml"], "sin .bak");
}

#[test]
fn saving_the_same_config_again_keeps_the_good_bak() {
    let d = dir();
    let p = config_with_previous(&d);
    let v = VoiceConfig::default();
    let providers = [prov(ProviderKind::Groq, "m")];
    save_config(&p, &providers, &v).expect("1");
    let bak = d.path().join("config.toml.bak");
    assert_eq!(fs::read_to_string(&bak).expect("bak"), PREVIO);
    save_config(&p, &providers, &v).expect("sin cambios");
    assert_eq!(
        fs::read_to_string(&bak).expect("bak"),
        PREVIO,
        "un guardado sin cambios no pisa el .bak"
    );
}

#[test]
fn a_broken_previous_config_does_not_overwrite_a_good_bak() {
    let d = dir();
    let p = config_with_previous(&d);
    let v = VoiceConfig::default();
    save_config(&p, &[prov(ProviderKind::Groq, "m")], &v).expect("1");
    let bak = d.path().join("config.toml.bak");
    fs::write(&p, "esto { no es toml").expect("romper");
    save_config(&p, &[prov(ProviderKind::Nvidia, "n")], &v).expect("se guarda igual");
    assert_eq!(
        fs::read_to_string(&bak).expect("bak"),
        PREVIO,
        "el .bak bueno sigue"
    );
    assert_eq!(
        Config::load(&p).expect("nuevo").providers(),
        [prov(ProviderKind::Nvidia, "n")]
    );
    // Sin .bak previo y con un config.toml roto, tampoco se crea; el roto va a `.ilegible` (M7).
    let d = dir();
    let p = d.path().join("config.toml");
    fs::write(&p, "roto {").expect("roto");
    save_config(&p, &[prov(ProviderKind::Groq, "m")], &v).expect("guarda");
    assert_eq!(names(d.path()), ["config.toml", "config.toml.ilegible"]);
}

#[test]
fn save_key_writes_exactly_the_expected_keys() {
    let d = dir();
    let p = secrets_file(&d, "groq = \"g-1\"\nanthropic = \"a-1\"\n", 0o600);
    save_key(&p, ProviderKind::Nvidia, "n-1").expect("guarda");
    let s = Secrets::load(&p).expect("carga");
    let present: Vec<&str> = ProviderKind::ALL
        .into_iter()
        .filter(|k| s.get(*k).is_some())
        .map(ProviderKind::name)
        .collect();
    assert_eq!(present, ["nvidia", "anthropic", "groq"]);
}

/// F3-U04b: `wake_threshold` sobrevive al camino de guardado de ajustes (render, relectura y archivo).
#[test]
fn wake_threshold_round_trips_through_save_config() {
    let d = dir();
    let path = d.path().join("config.toml");
    let text = "[[providers]]\nkind = \"groq\"\nmodel = \"m\"\n\n[voice]\nwake_threshold = 0.5\n";
    let voice = Config::parse(text).expect("válida").voice().clone();
    assert_eq!(voice.wake_threshold(), Some(0.5));
    let providers = vec![prov(ProviderKind::Groq, "m")];

    let rendered = render(&providers, &voice).expect("render");
    assert!(rendered.contains("wake_threshold = 0.5"), "{rendered}");

    save_config(&path, &providers, &voice).expect("guardar");
    let back = Config::parse(&fs::read_to_string(&path).expect("leer")).expect("relee");
    assert_eq!(back.voice().wake_threshold(), Some(0.5));
    assert_eq!(back.voice(), &voice);

    // Sin umbral no se escribe la línea y se vuelve a `None`.
    let none = VoiceConfig::default();
    assert!(
        !render(&providers, &none)
            .expect("render")
            .contains("wake_threshold")
    );
}

// ---------------------------------------------------------------- F5-U05a: gcal_*

const GCAL: &str = "gcal_client_id = \"123-abc.apps.googleusercontent.com\"\ngcal_secret = \"GOCSPX-fake_secret\"\ngcal_refresh = \"1//0gFAKE_refresh-token\"\n";

fn creds(id: &str, secret: &str, refresh: &str) -> GoogleCreds {
    GoogleCreds {
        client_id: ApiKey::new(id.to_owned()),
        secret: ApiKey::new(secret.to_owned()),
        refresh: ApiKey::new(refresh.to_owned()),
    }
}

fn expose(c: &GoogleCreds) -> [&str; 3] {
    [c.client_id.expose(), c.secret.expose(), c.refresh.expose()]
}

#[test]
fn google_triple_loads_renders_and_round_trips_next_to_a_provider_key() {
    let d = dir();
    let p = secrets_file(&d, &format!("groq = \"gsk_fake-1\"\n{GCAL}"), 0o600);
    let s = Secrets::load(&p).expect("carga");
    let g = s.google().expect("las tres");
    assert_eq!(
        expose(g),
        [
            "123-abc.apps.googleusercontent.com",
            "GOCSPX-fake_secret",
            "1//0gFAKE_refresh-token"
        ]
    );
    assert_eq!(
        s.get(ProviderKind::Groq).map(ApiKey::expose),
        Some("gsk_fake-1")
    );
    // `keys()` alimenta el filtro del registro: tiene que dar las cuatro.
    let all: Vec<&str> = s.keys().map(ApiKey::expose).collect();
    assert_eq!(all.len(), 4, "{} claves", all.len());
    for v in [
        "gsk_fake-1",
        "GOCSPX-fake_secret",
        "1//0gFAKE_refresh-token",
    ] {
        assert!(all.contains(&v), "falta una clave en keys()");
    }
    // Orden: proveedores primero y luego gcal_client_id, gcal_secret, gcal_refresh.
    assert_eq!(s.render(), format!("groq = \"gsk_fake-1\"\n{GCAL}"));
    // Ida y vuelta por el disco.
    let out = secrets_file(&d, &s.render(), 0o600);
    let back = Secrets::load(&out).expect("recarga");
    assert_eq!(back.google(), s.google());
    assert_eq!(back.render(), s.render());
}

#[test]
fn google_is_all_or_nothing_and_provider_keys_survive() {
    let lines: Vec<&str> = GCAL.lines().collect();
    // Las seis combinaciones incompletas (una o dos de las tres).
    for keep in [[0], [1], [2]]
        .iter()
        .map(|k| k.to_vec())
        .chain([[0, 1], [0, 2], [1, 2]].iter().map(|k| k.to_vec()))
    {
        let partial: String = keep.iter().map(|i| format!("{}\n", lines[*i])).collect();
        let d = dir();
        let p = secrets_file(&d, &format!("groq = \"gsk_fake-1\"\n{partial}"), 0o600);
        let s = Secrets::load(&p).expect("un conjunto incompleto no impide cargar");
        assert!(s.google().is_none(), "{keep:?}");
        assert_eq!(
            s.get(ProviderKind::Groq).map(ApiKey::expose),
            Some("gsk_fake-1")
        );
    }
}

#[test]
fn an_incomplete_gcal_trio_is_not_lost_when_another_key_is_saved() {
    // Decisión 6 del orquestador: `google()` es `None`, pero las `gcal_*` que hay se conservan.
    let d = dir();
    let only_id = "gcal_client_id = \"123-abc.apps.googleusercontent.com\"\n";
    let p = secrets_file(&d, only_id, 0o600);
    let s = Secrets::load(&p).expect("carga");
    assert!(s.google().is_none());
    assert_eq!(s.render(), only_id, "render la incluye");
    assert_eq!(
        s.keys().count(),
        1,
        "el filtro del registro también la conoce"
    );
    save_key(&p, ProviderKind::Groq, "gsk_fake-1").expect("guarda");
    assert_eq!(read_plain(&p), format!("groq = \"gsk_fake-1\"\n{only_id}"));
    let s = Secrets::load(&p).expect("recarga");
    assert!(s.google().is_none());
    // Y al completar el trío, la parcial se sustituye entera.
    save_google_since(&p, creds("id-1", "sec_1", "ref-1"), SINCE).expect("completa");
    let s = Secrets::load(&p).expect("recarga");
    assert_eq!(
        expose(s.google().expect("tres")),
        ["id-1", "sec_1", "ref-1"]
    );
}

#[test]
fn set_google_makes_google_available_and_render_writes_it() {
    let mut s = Secrets::default();
    assert!(s.google().is_none());
    s.set_google(creds("id-1", "sec_1", "ref/1"));
    assert_eq!(
        expose(s.google().expect("tres")),
        ["id-1", "sec_1", "ref/1"]
    );
    assert_eq!(
        s.render(),
        "gcal_client_id = \"id-1\"\ngcal_secret = \"sec_1\"\ngcal_refresh = \"ref/1\"\n"
    );
}

#[test]
fn save_google_keeps_every_other_entry_and_leaves_600() {
    let d = dir();
    let p = secrets_file(&d, "groq = \"groq-clave-1\"\nopenai = \"oa-1\"\n", 0o600);
    save_google_since(&p, creds("id-1", "sec_1", "1//ref_1"), SINCE).expect("guarda");
    #[cfg(unix)]
    assert_eq!(mode(&p), 0o600);
    let s = Secrets::load(&p).expect("carga");
    assert_eq!(
        s.get(ProviderKind::Groq).map(ApiKey::expose),
        Some("groq-clave-1")
    );
    assert_eq!(
        s.get(ProviderKind::OpenAi).map(ApiKey::expose),
        Some("oa-1")
    );
    assert_eq!(
        expose(s.google().expect("tres")),
        ["id-1", "sec_1", "1//ref_1"]
    );
    // Volver a guardar cambia solo las gcal_*.
    save_google_since(&p, creds("id-2", "sec_2", "1//ref_2"), SINCE).expect("cambia");
    let s = Secrets::load(&p).expect("carga");
    assert_eq!(
        expose(s.google().expect("tres")),
        ["id-2", "sec_2", "1//ref_2"]
    );
    assert_eq!(
        s.get(ProviderKind::Groq).map(ApiKey::expose),
        Some("groq-clave-1")
    );
    assert_eq!(names(d.path()), ["secrets.toml"], "sin temporales");
}

#[test]
fn save_google_creates_the_file_in_600_when_missing() {
    let d = dir();
    let p = d.path().join("secrets.toml");
    save_google_since(&p, creds("id-1", "sec_1", "ref-1"), SINCE).expect("guarda");
    #[cfg(unix)]
    assert_eq!(mode(&p), 0o600);
    assert!(Secrets::load(&p).expect("carga").google().is_some());
}

#[test]
fn save_google_rejects_bad_values_without_the_value_and_without_touching_the_file() {
    let previo = "groq = \"previa-1\"\n";
    for malo in ["SECRETO 1", "SECRETO\"1", "SECRETOñ1", "", "SECRETO\n1"] {
        for pos in 0..3 {
            let mut v = ["ok-1", "ok-2", "ok-3"];
            v[pos] = malo;
            let d = dir();
            let p = secrets_file(&d, previo, 0o600);
            let e =
                save_google_since(&p, creds(v[0], v[1], v[2]), SINCE).expect_err("debía fallar");
            assert!(matches!(e, SaveKeyError::BadKey), "{malo:?}/{pos}: {e:?}");
            assert!(!shown(&e).contains("SECRETO"), "filtrado: {}", shown(&e));
            assert_eq!(read_plain(&p), previo);
            assert_eq!(names(d.path()), ["secrets.toml"]);
        }
    }
}

#[cfg(unix)]
#[test]
fn save_google_refuses_an_insecure_file_and_leaves_it_byte_identical() {
    let d = dir();
    let p = secrets_file(&d, "groq = \"previa-1\"\n", 0o644);
    let e =
        save_google_since(&p, creds("id-1", "sec_1", "ref-1"), SINCE).expect_err("debía fallar");
    assert!(matches!(e, SaveKeyError::Load(_)), "{e:?}");
    assert_eq!(
        fs::read_to_string(&p).expect("leer"),
        "groq = \"previa-1\"\n"
    );
    assert_eq!(mode(&p), 0o644);
}

#[test]
fn gcal_values_with_underscore_and_slash_survive_save_and_load() {
    let d = dir();
    let p = d.path().join("secrets.toml");
    save_google_since(
        &p,
        creds("123-a_b.apps", "GOCSPX-a_b_c", "1//0g_x-Y_z"),
        SINCE,
    )
    .expect("guarda");
    let s = Secrets::load(&p).expect("carga");
    assert_eq!(
        expose(s.google().expect("tres")),
        ["123-a_b.apps", "GOCSPX-a_b_c", "1//0g_x-Y_z"]
    );
}

#[test]
fn gcal_errors_and_debug_never_show_a_value() {
    // Un valor mal copiado en una gcal_*: el error dice cuál es, no qué contiene.
    let d = dir();
    let p = secrets_file(&d, "gcal_secret = \"SECRETO 1\"\n", 0o600);
    let e = Secrets::load(&p).expect_err("valor no válido");
    assert!(matches!(e, SecretsError::BadKeyValue { .. }), "{e:?}");
    assert!(shown(&e).contains("gcal_secret"), "{}", shown(&e));
    assert!(!shown(&e).contains("SECRETO"), "{}", shown(&e));

    // Un nombre desconocido lista los válidos, y entre ellos están los tres.
    let p = secrets_file(&d, "gcal_otra = \"SECRETO-2\"\n", 0o600);
    let e = Secrets::load(&p).expect_err("nombre desconocido");
    let text = shown(&e);
    for name in ["gcal_client_id", "gcal_secret", "gcal_refresh"] {
        assert!(text.contains(name), "falta {name}: {text}");
    }
    assert!(!text.contains("SECRETO"), "{text}");

    // `Debug` de los secretos y de las credenciales.
    let p = secrets_file(&d, &format!("groq = \"SECRETO-3\"\n{GCAL}"), 0o600);
    let s = Secrets::load(&p).expect("carga");
    let dbg = format!("{s:?} {:?}", s.google());
    for v in [
        "SECRETO-3",
        "GOCSPX-fake_secret",
        "1//0gFAKE_refresh-token",
        "123-abc",
    ] {
        assert!(!dbg.contains(v), "Debug enseña un valor: {dbg}");
    }
    // Y los errores de guardado tampoco.
    let e = save_google_since(&p, creds("SECRETO 4", "b", "c"), SINCE).expect_err("malo");
    assert!(!shown(&e).contains("SECRETO"), "{}", shown(&e));
}

// ---------------------------------------------------------------- MB-10a: gcal_since y remove_google
//
// Contrato fijado (RED; ADR-44, ADR-49, decisión 1 del orquestador):
// - `secrets::save_google_since(&Path, GoogleCreds, since: u64) -> Result<Written, SaveKeyError>`:
//   escribe el trío y `gcal_since` (segundos Unix, como texto entre comillas). Sustituye a
//   `save_google`, que se quitó al quedarse sin llamadores (G2 de MB-10a).
// - `secrets::remove_google(&Path) -> Result<Written, SaveKeyError>`: borra `gcal_refresh` y
//   `gcal_since`, conserva el cliente (`gcal_client_id`, `gcal_secret`) y lo demás.
// - `Secrets::gcal_since(&self) -> Option<u64>`.
// - `Secrets::google_client(&self) -> Option<(&ApiKey, &ApiKey)>`: `(client_id, secret)`, con o sin
//   `gcal_refresh`.
// - `gcal_since` no es un secreto: no entra en `keys()` ni cuenta como «parcial».
// - Cliente solo (id + secret, sin refresh) = «desconectada»: `has_partial_google()` es `false`.
//   Es parcial si falta una parte del cliente o hay `gcal_refresh` sin el cliente entero.

const SINCE: u64 = 1_794_754_800;
const CLIENT: &str = "gcal_client_id = \"123-abc.apps.googleusercontent.com\"\ngcal_secret = \"GOCSPX-fake_secret\"\n";

#[test]
fn gcal_since_is_a_valid_name_outside_keys_and_not_partial() {
    let d = dir();
    let p = secrets_file(
        &d,
        &format!("groq = \"gsk_fake-1\"\n{GCAL}gcal_since = \"{SINCE}\"\n"),
        0o600,
    );
    let s = Secrets::load(&p).expect("gcal_since es un nombre válido");
    assert_eq!(s.gcal_since(), Some(SINCE));
    // Las cuatro claves de siempre; la fecha no es un secreto y no se tapa en el registro.
    assert_eq!(s.keys().count(), 4);
    assert!(s.keys().all(|k| k.expose() != SINCE.to_string()));
    // Sola, tampoco es parcial ni activa nada.
    let p = secrets_file(&d, &format!("gcal_since = \"{SINCE}\"\n"), 0o600);
    let s = Secrets::load(&p).expect("carga");
    assert_eq!(s.keys().count(), 0);
    assert!(!s.has_partial_google());
    assert!(s.google().is_none());
}

#[test]
fn a_gcal_since_that_is_not_a_number_reads_as_none_without_error() {
    let d = dir();
    let p = secrets_file(&d, &format!("{GCAL}gcal_since = \"abc\"\n"), 0o600);
    let s = Secrets::load(&p).expect("una fecha rara no impide cargar");
    assert_eq!(s.gcal_since(), None);
    assert!(s.google().is_some(), "la cuenta sigue conectada");
    assert!(!s.has_partial_google());
}

#[test]
fn render_writes_gcal_since_last_and_save_key_keeps_it() {
    let d = dir();
    let text = format!("groq = \"gsk_fake-1\"\n{GCAL}gcal_since = \"{SINCE}\"\n");
    let p = secrets_file(&d, &text, 0o600);
    assert_eq!(Secrets::load(&p).expect("carga").render(), text);
    save_key(&p, ProviderKind::OpenAi, "oa-1").expect("guarda otra");
    let s = Secrets::load(&p).expect("recarga");
    assert_eq!(s.gcal_since(), Some(SINCE), "otra clave no pierde la fecha");
    assert!(s.google().is_some());
}

#[test]
fn save_google_since_writes_the_trio_and_the_date_in_600() {
    let d = dir();
    let p = secrets_file(&d, "groq = \"gsk_fake-1\"\n", 0o600);
    save_google_since(&p, creds("id-1", "sec_1", "1//ref_1"), SINCE).expect("guarda");
    #[cfg(unix)]
    assert_eq!(mode(&p), 0o600);
    let s = Secrets::load(&p).expect("carga");
    assert_eq!(
        expose(s.google().expect("tres")),
        ["id-1", "sec_1", "1//ref_1"]
    );
    assert_eq!(s.gcal_since(), Some(SINCE));
    assert_eq!(
        s.get(ProviderKind::Groq).map(ApiKey::expose),
        Some("gsk_fake-1")
    );
    assert_eq!(names(d.path()), ["secrets.toml"], "sin temporales");
    // Un valor malo no toca el archivo.
    let before = read_plain(&p);
    let e = save_google_since(&p, creds("SECRETO 1", "b", "c"), SINCE).expect_err("malo");
    assert!(matches!(e, SaveKeyError::BadKey), "{e:?}");
    assert_eq!(read_plain(&p), before);
}

#[test]
fn remove_google_drops_refresh_and_since_but_keeps_the_client_and_the_rest() {
    let d = dir();
    let p = secrets_file(
        &d,
        &format!("groq = \"gsk_fake-1\"\nopenai = \"oa-1\"\n{GCAL}gcal_since = \"{SINCE}\"\n"),
        0o600,
    );
    remove_google(&p).expect("borra");
    #[cfg(unix)]
    assert_eq!(mode(&p), 0o600);
    assert_eq!(
        read_plain(&p),
        format!("openai = \"oa-1\"\ngroq = \"gsk_fake-1\"\n{CLIENT}")
    );
    let s = Secrets::load(&p).expect("recarga");
    assert!(s.google().is_none(), "desconectada");
    assert_eq!(s.gcal_since(), None);
    let (id, secret) = s.google_client().expect("el cliente se conserva");
    assert_eq!(
        [id.expose(), secret.expose()],
        ["123-abc.apps.googleusercontent.com", "GOCSPX-fake_secret"]
    );
    assert!(!s.has_partial_google(), "desconectada no es parcial");
    assert_eq!(names(d.path()), ["secrets.toml"], "sin temporales");
    // Idempotente: volver a desconectar no falla ni cambia nada.
    remove_google(&p).expect("otra vez");
    assert_eq!(
        read_plain(&p),
        format!("openai = \"oa-1\"\ngroq = \"gsk_fake-1\"\n{CLIENT}")
    );
}

#[test]
fn remove_google_without_a_secrets_file_creates_nothing() {
    let d = dir();
    let p = d.path().join("secrets.toml");
    remove_google(&p).expect("no hay nada que borrar");
    assert!(!p.exists(), "no se crea un secrets.toml vacío");
    assert!(names(d.path()).is_empty(), "sin temporales");
}

#[cfg(unix)]
#[test]
fn remove_google_refuses_an_insecure_file_and_leaves_it_byte_identical() {
    let d = dir();
    let text = format!("{GCAL}gcal_since = \"{SINCE}\"\n");
    let p = secrets_file(&d, &text, 0o644);
    let e = remove_google(&p).expect_err("debía fallar");
    assert!(matches!(e, SaveKeyError::Load(_)), "{e:?}");
    assert_eq!(fs::read_to_string(&p).expect("leer"), text);
    assert_eq!(mode(&p), 0o644);
}

#[test]
fn the_client_alone_is_disconnected_not_partial() {
    let d = dir();
    let p = secrets_file(&d, CLIENT, 0o600);
    let s = Secrets::load(&p).expect("carga");
    assert!(s.google().is_none());
    assert!(s.google_client().is_some());
    assert!(!s.has_partial_google());
    // Siguen siendo secretos: el filtro del registro las tapa.
    assert_eq!(s.keys().count(), 2);
    // Se reescribe tal cual al guardar otra clave.
    save_key(&p, ProviderKind::Groq, "gsk_fake-1").expect("guarda");
    assert_eq!(read_plain(&p), format!("groq = \"gsk_fake-1\"\n{CLIENT}"));
}

#[test]
fn a_missing_part_of_the_client_or_a_refresh_without_it_is_partial() {
    let lines: Vec<&str> = GCAL.lines().collect(); // [id, secret, refresh]
    for keep in [vec![0], vec![1], vec![2], vec![0, 2], vec![1, 2]] {
        let text: String = keep.iter().map(|i| format!("{}\n", lines[*i])).collect();
        let d = dir();
        let p = secrets_file(&d, &text, 0o600);
        let s = Secrets::load(&p).expect("carga");
        assert!(s.has_partial_google(), "{keep:?}");
        assert!(s.google().is_none(), "{keep:?}");
    }
    // Nada de nada, y el trío entero, no son parciales.
    for text in ["", GCAL] {
        let d = dir();
        let p = secrets_file(&d, text, 0o600);
        assert!(!Secrets::load(&p).expect("carga").has_partial_google());
    }
}

// ---------------------------------------------------------------- C14: read_small_file pública

#[test]
fn read_small_file_is_public_and_reads_a_small_regular_file() {
    let d = dir();
    let p = d.path().join("client.json");
    fs::write(&p, b"{}").expect("escribe");
    let ok = read_small_file(
        &p,
        |_| Ok::<(), String>(()),
        |_: ReadError| "falla".to_owned(),
    );
    assert_eq!(ok, Ok(b"{}".to_vec()));
    // Una carpeta no es un archivo normal.
    let dir_is_err = read_small_file(
        d.path(),
        |_| Ok::<(), String>(()),
        |_: ReadError| "falla".to_owned(),
    );
    assert_eq!(dir_is_err, Err("falla".to_owned()));
}

// ---------------------------------------------------------------- MB-01: R-65

/// R-65 (falla cerrado): un `config.toml` ilegible no vuelve a encender las apps apagadas al
/// guardar desde Ajustes (`apps_off: None`). Contrato en `tests/alerts_config.rs` (`ConfigDraft`).
#[test]
fn saving_over_an_unreadable_config_keeps_every_app_off_and_a_copy_of_the_file() {
    use dayana_common::config::AppsOff;
    let d = dir();
    let path = d.path().join("config.toml");
    let broken = "[apps]\noff = ['music']\nroto = [[[\n";
    fs::write(&path, broken).expect("previo roto");
    let written = draft_none(&path).expect("guardar");
    assert!(
        written.unreadable,
        "Ajustes tiene que poder avisar del rescate"
    );
    let back = Config::parse(&fs::read_to_string(&path).expect("leer")).expect("relee");
    assert_eq!(back.apps_off(), AppsOff::ALL);
    #[cfg(unix)]
    assert_eq!(mode(&path), 0o600);
    // Lo que había no se pierde: queda en `.ilegible` (600), no en `.bak`.
    let copy = d.path().join("config.toml.ilegible");
    assert_eq!(fs::read_to_string(&copy).expect("copia"), broken);
    #[cfg(unix)]
    assert_eq!(mode(&copy), 0o600);
    assert!(!d.path().join("config.toml.bak").exists());
    // Sobre uno válido ya no hay rescate.
    assert!(!draft_none(&path).expect("guardar").unreadable);
}

/// `ConfigDraft` con todo a `None`, como guarda hoy Ajustes sin repositorios.
fn draft_none(path: &Path) -> Result<Written, dayana_common::config::SaveConfigError> {
    dayana_common::config::ConfigDraft {
        providers: &[prov(ProviderKind::Groq, "m")],
        voice: &VoiceConfig::default(),
        alerts: None,
        apps_off: None,
        island_position: None,
        accent: None,
        ram_total_mb: None,
    }
    .save(path)
}

/// `save_new` sobre un enlace colgante: el destino «existe» (no se sigue el enlace), da
/// `AlreadyExists` y no escribe nada, ni el destino del enlace ni un temporal.
#[test]
#[cfg(unix)]
fn save_new_over_a_dangling_symlink_is_already_exists_and_writes_nothing() {
    let d = dir();
    let path = d.path().join("config.toml");
    let target = d.path().join("no-existe");
    std::os::unix::fs::symlink(&target, &path).expect("enlace");
    let e = dayana_common::config::ConfigDraft {
        providers: &[prov(ProviderKind::Groq, "m")],
        voice: &VoiceConfig::default(),
        alerts: None,
        apps_off: None,
        island_position: None,
        accent: None,
        ram_total_mb: None,
    }
    .save_new(&path)
    .expect_err("ya existe");
    assert!(
        matches!(&e, dayana_common::config::SaveConfigError::Write { source, .. }
            if source.kind() == std::io::ErrorKind::AlreadyExists),
        "{e}"
    );
    assert!(!target.exists(), "no debe seguir el enlace");
    assert_eq!(names(d.path()), vec!["config.toml".to_owned()]);
}

/// A1 de la G2: uno de más de 64 KiB existe aunque no se pueda leer: falla cerrado y se copia
/// entero a `.ilegible` (600), sin leerlo en memoria.
#[test]
fn saving_over_a_config_larger_than_64_kib_keeps_every_app_off_and_copies_it_whole() {
    use dayana_common::config::AppsOff;
    let d = dir();
    let path = d.path().join("config.toml");
    let big = format!("[apps]\noff = ['music']\n# {}\n", "x".repeat(70 * 1024));
    fs::write(&path, &big).expect("previo grande");
    let written = draft_none(&path).expect("guardar");
    assert!(written.unreadable);
    let back = Config::load(&path).expect("relee");
    assert_eq!(back.apps_off(), AppsOff::ALL);
    let copy = d.path().join("config.toml.ilegible");
    assert_eq!(fs::read_to_string(&copy).expect("copia"), big);
    #[cfg(unix)]
    assert_eq!(mode(&copy), 0o600);
    assert!(!d.path().join("config.toml.bak").exists());
}

/// SEC M-1: un FIFO en lugar de `config.toml` no se abre (bloquearía) ni se copia, y
/// `write_atomic` lo rechaza sin tocarlo.
#[test]
#[cfg(unix)]
// En `dayana-common` no hay `reaper` ni `sweep` que pueda recoger el `mkfifo`.
#[allow(clippy::disallowed_methods)]
fn saving_over_a_fifo_fails_without_opening_it_or_making_a_copy() {
    let d = dir();
    let path = d.path().join("config.toml");
    // Sin `nix` ni `rustix` en este crate: `mkfifo` de coreutils. Si no está, se salta.
    match std::process::Command::new("mkfifo").arg(&path).status() {
        Ok(status) if status.success() => {}
        otro => {
            eprintln!("se salta: no se pudo crear el FIFO ({otro:?})");
            return;
        }
    }
    assert!(draft_none(&path).is_err());
    use std::os::unix::fs::FileTypeExt;
    assert!(
        fs::symlink_metadata(&path)
            .expect("meta")
            .file_type()
            .is_fifo()
    );
    assert_eq!(names(d.path()), vec!["config.toml".to_owned()]);
}

// G2 de MB-05 parte 2 (PT B3): juntar dos guardados no pierde que el `config.toml` era ilegible.
#[test]
fn written_and_keeps_unreadable_and_needs_both_syncs() {
    let w = |dir_synced, unreadable| Written {
        dir_synced,
        unreadable,
        tmp_left: false,
    };
    assert_eq!(w(true, true).and(w(true, false)), w(true, true));
    assert_eq!(w(true, false).and(w(false, true)), w(false, true));
}

// Un temporal sobrante de cualquiera de los dos guardados se conserva al juntarlos.
#[test]
fn written_and_keeps_a_leftover_temp_from_either_side() {
    let w = |tmp_left| Written {
        dir_synced: true,
        unreadable: false,
        tmp_left,
    };
    assert!(w(true).and(w(false)).tmp_left);
    assert!(w(false).and(w(true)).tmp_left);
    assert!(!w(false).and(w(false)).tmp_left);
}

// ---------------------------------------------------------------- W-P8: [ui] island_position (RF-06.12, ADR-76)
//
// Contrato (RED): `Config::island_position() -> IslandPosition` (`dayana_common::island`); `[ui]
// island_position = "top"|"right"|"bottom"|"left"`, `top` sin la sección; un texto desconocido es `top`
// con un `warn!` sin el valor; otro tipo es `ConfigError::Parse`. `ConfigDraft.island_position: Option<IslandPosition>`
// (`None` conserva lo que hay en el archivo). Los `ConfigDraft { .. }` que ya existen (alerts_config.rs,
// este archivo) ganan `island_position: None`.

const W_P8_BASE: &str = "[[providers]]\nkind = \"groq\"\nmodel = \"m\"\n";

fn island_of(ui: &str) -> dayana_common::island::IslandPosition {
    Config::parse(&format!("{W_P8_BASE}{ui}"))
        .expect("config válido")
        .island_position()
}

#[test]
fn ui_island_position_is_read_and_defaults_to_top() {
    use dayana_common::island::IslandPosition as P;
    assert_eq!(island_of(""), P::Top);
    assert_eq!(island_of("\n[ui]\n"), P::Top);
    for (name, want) in [
        ("top", P::Top),
        ("right", P::Right),
        ("bottom", P::Bottom),
        ("left", P::Left),
    ] {
        assert_eq!(
            island_of(&format!("\n[ui]\nisland_position = \"{name}\"\n")),
            want,
            "{name}"
        );
    }
}

#[test]
fn ui_island_position_of_the_wrong_type_or_an_unknown_field_is_a_parse_error() {
    use dayana_common::config::ConfigError;
    let err = Config::parse(&format!("{W_P8_BASE}\n[ui]\nisland_position = 3\n"))
        .expect_err("no es texto");
    assert!(matches!(err, ConfigError::Parse { .. }), "{err:?}");
    let err =
        Config::parse(&format!("{W_P8_BASE}\n[ui]\nrota = true\n")).expect_err("campo desconocido");
    assert!(matches!(err, ConfigError::Parse { .. }), "{err:?}");
    assert!(err.to_string().contains("[ui]: island_position"), "{err}");
}

/// Un despachador de `tracing` mínimo que guarda el texto de cada evento (sin `tracing-subscriber`: no
/// hay crates nuevos).
#[derive(Clone, Default)]
struct Lines(std::sync::Arc<std::sync::Mutex<Vec<String>>>);

impl tracing::Subscriber for Lines {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        struct Text(String);
        impl tracing::field::Visit for Text {
            fn record_debug(&mut self, _: &tracing::field::Field, v: &dyn std::fmt::Debug) {
                self.0.push_str(&format!("{v:?} "));
            }
        }
        let mut text = Text(String::new());
        event.record(&mut text);
        self.0.lock().expect("registro").push(text.0);
    }
}

#[test]
fn an_unknown_island_position_is_top_with_a_warning_that_does_not_quote_the_value() {
    use dayana_common::island::IslandPosition as P;
    // Sin un segundo despachador vivo, el interés del `warn!` puede quedar en caché como «nunca»
    // (véase `pin_dispatchers` de crates/dayana/tests/alerts.rs).
    static OTHER: std::sync::OnceLock<tracing::Dispatch> = std::sync::OnceLock::new();
    OTHER.get_or_init(|| tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default()));
    let log = Lines::default();
    let got = tracing::subscriber::with_default(log.clone(), || {
        island_of("\n[ui]\nisland_position = \"bogus-valor-unico\"\n")
    });
    assert_eq!(got, P::Top);
    let lines = log.0.lock().expect("registro").clone();
    assert!(!lines.is_empty(), "tiene que avisar con un warn!");
    assert!(
        lines.iter().all(|l| !l.contains("bogus-valor-unico")),
        "el aviso no cita el valor: {lines:?}"
    );
    // Un valor válido no avisa.
    let quiet = Lines::default();
    let got = tracing::subscriber::with_default(quiet.clone(), || {
        island_of("\n[ui]\nisland_position = \"left\"\n")
    });
    assert_eq!(got, P::Left);
    let lines = quiet.0.lock().expect("registro").clone();
    assert!(lines.is_empty(), "un valor válido no avisa: {lines:?}");
}

fn draft_ui(path: &Path, ui: Option<dayana_common::island::IslandPosition>) {
    dayana_common::config::ConfigDraft {
        providers: &[prov(ProviderKind::Groq, "otro")],
        voice: &VoiceConfig::default(),
        alerts: None,
        apps_off: None,
        island_position: ui,
        accent: None,
        ram_total_mb: None,
    }
    .save(path)
    .expect("guardar");
}

#[test]
fn saving_from_settings_keeps_ui_unless_asked_to_change_it() {
    use dayana_common::island::IslandPosition as P;
    let d = dir();
    let path = d.path().join("config.toml");
    fs::write(
        &path,
        format!("{W_P8_BASE}\n[ui]\nisland_position = \"right\"\n"),
    )
    .expect("previo");
    draft_ui(&path, None);
    let back = Config::load(&path).expect("relee");
    assert_eq!(back.island_position(), P::Right, "None conserva [ui]");
    assert_eq!(
        back.providers()[0].model,
        "otro",
        "y sí guardó los proveedores"
    );
    draft_ui(&path, Some(P::Left));
    let text = fs::read_to_string(&path).expect("leer");
    assert!(text.contains("island_position = \"left\""), "{text}");
    assert_eq!(
        Config::parse(&text).expect("relee").island_position(),
        P::Left
    );
}

// ---------------------------------------------------------------- W-P5: [ui] accent (RF-06.9, ADR-74)
//
// Contrato (RED): `Config::accent() -> Accent` (`dayana_common::accent`); `[ui] accent = "system" |
// "#RRGGBB"`, `Accent::default()` sin la clave; un texto que no es ninguno de los dos es el valor por
// defecto con un `warn!` sin el valor; otro tipo es `ConfigError::Parse`. `ConfigDraft.accent:
// Option<Accent>` con la semántica de `ui` (`None` conserva lo que hay en el archivo, también el de uno
// ilegible; `Some(el de por defecto)` no lo escribe). `[ui]` solo se escribe si alguna de sus claves no
// es la de por defecto. Los `ConfigDraft { .. }` que ya existen ganan `accent: None`.

fn accent_of(ui: &str) -> dayana_common::accent::Accent {
    Config::parse(&format!("{W_P8_BASE}{ui}"))
        .expect("config válido")
        .accent()
}

fn blue() -> dayana_common::accent::Accent {
    dayana_common::accent::Accent::Color(dayana_common::accent::Rgb {
        r: 0x35,
        g: 0x84,
        b: 0xE4,
    })
}

#[test]
fn ui_accent_is_read_and_defaults_to_the_default_accent() {
    use dayana_common::accent::Accent;
    assert_eq!(accent_of(""), Accent::default());
    assert_eq!(accent_of("\n[ui]\n"), Accent::default());
    assert_eq!(
        accent_of("\n[ui]\nisland_position = \"left\"\n"),
        Accent::default()
    );
    assert_eq!(accent_of("\n[ui]\naccent = \"system\"\n"), Accent::System);
    assert_eq!(accent_of("\n[ui]\naccent = \"#3584E4\"\n"), blue());
    assert_eq!(accent_of("\n[ui]\naccent = \"#3584e4\"\n"), blue());
}

#[test]
fn ui_accent_and_island_position_are_independent() {
    use dayana_common::island::IslandPosition;
    let config = Config::parse(&format!(
        "{W_P8_BASE}\n[ui]\nisland_position = \"left\"\naccent = \"system\"\n"
    ))
    .expect("config válido");
    assert_eq!(config.island_position(), IslandPosition::Left);
    assert_eq!(config.accent(), dayana_common::accent::Accent::System);
}

#[test]
fn ui_accent_of_the_wrong_type_is_a_parse_error_and_the_message_names_the_key() {
    use dayana_common::config::ConfigError;
    let err = Config::parse(&format!("{W_P8_BASE}\n[ui]\naccent = 3\n")).expect_err("no es texto");
    assert!(matches!(err, ConfigError::Parse { .. }), "{err:?}");
    let err =
        Config::parse(&format!("{W_P8_BASE}\n[ui]\nrota = true\n")).expect_err("campo desconocido");
    assert!(
        err.to_string().contains("island_position, accent"),
        "la lista de campos válidos de [ui] nombra accent: {err}"
    );
}

#[test]
fn an_invalid_accent_is_the_default_with_a_warning_that_does_not_quote_the_value() {
    use dayana_common::accent::Accent;
    // Véase la nota de `pin_dispatchers` en la prueba de `island_position`.
    static OTHER: std::sync::OnceLock<tracing::Dispatch> = std::sync::OnceLock::new();
    OTHER.get_or_init(|| tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default()));
    for bad in ["violeta-valor-unico", "#FFF", "#GGGGGG", "", "3584E4"] {
        let log = Lines::default();
        let got = tracing::subscriber::with_default(log.clone(), || {
            accent_of(&format!("\n[ui]\naccent = \"{bad}\"\n"))
        });
        assert_eq!(got, Accent::default(), "{bad:?}");
        let lines = log.0.lock().expect("registro").clone();
        assert!(!lines.is_empty(), "{bad:?}: tiene que avisar con un warn!");
        assert!(
            lines.iter().all(|l| l.contains("accent")
                && !l.contains(&format!("\"{bad}\""))
                && (bad.is_empty() || !l.contains(bad))),
            "el aviso nombra la clave y no cita el valor ({bad:?}): {lines:?}"
        );
    }
    // Un valor válido, o sin la clave, no avisa.
    for ui in [
        "\n[ui]\naccent = \"system\"\n",
        "\n[ui]\naccent = \"#3584E4\"\n",
        "",
    ] {
        let quiet = Lines::default();
        tracing::subscriber::with_default(quiet.clone(), || accent_of(ui));
        let lines = quiet.0.lock().expect("registro").clone();
        assert!(lines.is_empty(), "{ui:?} no avisa: {lines:?}");
    }
}

fn draft_accent(
    path: &Path,
    ui: Option<dayana_common::island::IslandPosition>,
    accent: Option<dayana_common::accent::Accent>,
) {
    dayana_common::config::ConfigDraft {
        providers: &[prov(ProviderKind::Groq, "otro")],
        voice: &VoiceConfig::default(),
        alerts: None,
        apps_off: None,
        island_position: ui,
        accent,
        ram_total_mb: None,
    }
    .save(path)
    .expect("guardar");
}

#[test]
fn saving_with_accent_none_keeps_the_accent_and_the_island_position_of_the_file() {
    use dayana_common::island::IslandPosition as P;
    let d = dir();
    let path = d.path().join("config.toml");
    fs::write(
        &path,
        format!("{W_P8_BASE}\n[ui]\nisland_position = \"right\"\naccent = \"#3584E4\"\n"),
    )
    .expect("previo");
    draft_accent(&path, None, None);
    let back = Config::load(&path).expect("relee");
    assert_eq!(back.accent(), blue(), "None conserva el acento");
    assert_eq!(back.island_position(), P::Right, "y la posición");
    assert_eq!(
        back.providers()[0].model,
        "otro",
        "y sí guardó los proveedores"
    );
    // Pedir solo uno conserva el otro.
    draft_accent(&path, Some(P::Left), None);
    let back = Config::load(&path).expect("relee");
    assert_eq!((back.island_position(), back.accent()), (P::Left, blue()));
    draft_accent(&path, None, Some(dayana_common::accent::Accent::System));
    let back = Config::load(&path).expect("relee");
    assert_eq!(
        (back.island_position(), back.accent()),
        (P::Left, dayana_common::accent::Accent::System)
    );
}

#[test]
fn saving_some_accent_writes_it_and_ui_has_both_keys_under_one_header() {
    use dayana_common::accent::{Accent, VIOLET};
    use dayana_common::island::IslandPosition as P;
    let d = dir();
    let path = d.path().join("config.toml");
    // Un acento que no sea el de la plataforma: el por defecto no se escribe (ADR-74).
    let some = if Accent::default() == Accent::System {
        Accent::Color(VIOLET)
    } else {
        Accent::System
    };
    draft_accent(&path, Some(P::Left), Some(some));
    let text = fs::read_to_string(&path).expect("leer");
    assert_eq!(text.matches("[ui]").count(), 1, "{text}");
    assert!(text.contains("island_position = \"left\""), "{text}");
    assert!(
        text.contains(&format!("accent = \"{}\"", some.as_config_str())),
        "{text}"
    );
    let back = Config::parse(&text).expect("relee");
    assert_eq!((back.island_position(), back.accent()), (P::Left, some));
    draft_accent(&path, Some(P::Top), Some(blue()));
    let text = fs::read_to_string(&path).expect("leer");
    assert!(text.contains("accent = \"#3584E4\""), "{text}");
    assert!(
        !text.contains("island_position"),
        "la posición por defecto no se escribe: {text}"
    );
    assert_eq!(Config::parse(&text).expect("relee").accent(), blue());
}

#[cfg(not(windows))]
#[test]
fn saving_the_default_accent_and_the_default_position_writes_no_ui() {
    use dayana_common::accent::Accent;
    use dayana_common::island::IslandPosition as P;
    let d = dir();
    let path = d.path().join("config.toml");
    // Sobre un archivo que sí tenía los dos.
    fs::write(
        &path,
        format!("{W_P8_BASE}\n[ui]\nisland_position = \"right\"\naccent = \"system\"\n"),
    )
    .expect("previo");
    draft_accent(&path, Some(P::Top), Some(Accent::default()));
    let text = fs::read_to_string(&path).expect("leer");
    assert!(!text.contains("[ui]"), "{text}");
    assert!(!text.contains("accent"), "{text}");
    assert_eq!(
        Config::parse(&text).expect("relee").accent(),
        Accent::default()
    );
}

#[test]
fn an_unreadable_file_keeps_its_accent_when_saving_with_none() {
    use dayana_common::island::IslandPosition as P;
    let d = dir();
    let path = d.path().join("config.toml");
    // No se lee (clave desconocida en [alerts]) pero su `[ui]` es de fiar: se rescata entero.
    fs::write(
        &path,
        "[alerts]\nbogus = 1\n\n[ui]\nisland_position = \"left\"\naccent = \"#3584E4\"\n",
    )
    .expect("previo ilegible");
    draft_accent(&path, None, None);
    let back = Config::load(&path).expect("el nuevo se lee");
    assert_eq!((back.island_position(), back.accent()), (P::Left, blue()));
    assert!(d.path().join("config.toml.ilegible").exists());
}

#[test]
fn saving_the_default_accent_over_a_system_accent_leaves_only_the_island_position() {
    use dayana_common::accent::Accent;
    use dayana_common::island::IslandPosition as P;
    let d = dir();
    let path = d.path().join("config.toml");
    fs::write(&path, format!("{W_P8_BASE}\n[ui]\naccent = \"system\"\n")).expect("previo");
    draft_accent(&path, Some(P::Left), Some(Accent::default()));
    let text = fs::read_to_string(&path).expect("leer");
    assert!(
        text.ends_with("\n[ui]\nisland_position = \"left\"\n"),
        "{text}"
    );
}

#[test]
fn saving_with_none_over_an_invalid_accent_writes_it_normalized() {
    use dayana_common::accent::Accent;
    let d = dir();
    let path = d.path().join("config.toml");
    // Un valor desconocido se lee como el de por defecto, y se guarda sin la clave.
    fs::write(&path, format!("{W_P8_BASE}\n[ui]\naccent = \"violeta\"\n")).expect("previo");
    draft_accent(&path, None, None);
    let text = fs::read_to_string(&path).expect("leer");
    assert!(
        !text.contains("accent") && !text.contains("violeta"),
        "{text}"
    );
    assert_eq!(
        Config::load(&path).expect("relee").accent(),
        Accent::default()
    );
}

#[test]
fn an_unreadable_file_rescues_each_ui_key_on_its_own() {
    use dayana_common::accent::Accent;
    use dayana_common::island::IslandPosition as P;
    let d = dir();
    let path = d.path().join("config.toml");
    // `accent = 5` tiene un tipo erróneo: `left` se conserva y el acento es el de por defecto.
    fs::write(
        &path,
        "[alerts]\nbogus = 1\n\n[ui]\nisland_position = \"left\"\naccent = 5\n",
    )
    .expect("previo ilegible");
    draft_accent(&path, None, None);
    let back = Config::load(&path).expect("el nuevo se lee");
    assert_eq!(
        (back.island_position(), back.accent()),
        (P::Left, Accent::default())
    );
    // Y al revés: una posición con un tipo erróneo no pierde un acento válido.
    fs::write(
        &path,
        "[alerts]\nbogus = 1\n\n[ui]\nisland_position = 7\naccent = \"#3584E4\"\n",
    )
    .expect("previo ilegible");
    draft_accent(&path, None, None);
    let back = Config::load(&path).expect("el nuevo se lee");
    assert_eq!((back.island_position(), back.accent()), (P::Top, blue()));
}
