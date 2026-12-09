//! W-11b (#47, RF-06.7, RF-01.4, RF-02.1, RF-06.9, RF-06.12, ADR-63/73/74/76): los Ajustes de la
//! ventana de Windows sin Slint. La referencia de conducta es la de GTK
//! (`dayana-ui/src/window/settings/`). Corre en Linux y en Wine (allí las claves van con DPAPI).

#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

use std::path::PathBuf;

use dayana_common::accent::{Accent, Rgb};
use dayana_common::config::{App, Config, ProviderKind, SttChoice};
use dayana_common::island::IslandPosition;
use dayana_common::paths::Paths;
use dayana_common::secrets::Secrets;
use dayana_common::ui_settings::{ACCENTS, ISLAND_POSITIONS};
use dayana_common::ui_views::{RESTARTED_NOTE, RESTARTING_NOTE};
use dayana_win_ui::LinkError;
use dayana_win_ui::settings::{
    APPLIED_NOTE, APPLYING_NOTE, IDLE_SAVED_NOTE, NOT_APPLIED_NOTE, ReloadKind, SaveReport, Screen,
    SettingsModel, Shown, WINDOWS_APPS, accent_labels, accent_to_index, closed_note, row_config,
};
use tempfile::TempDir;

const KEY: &str = "sk-SECRETA-0123456789abcdef";

const FULL: &str = r##"[[providers]]
kind = 'groq'
model = 'llama'

[[providers]]
kind = 'vertex'
model = 'gemini'
project = 'mi-proyecto'
location = 'global'

[voice]
stt = 'local'
whisper_model = 'otro.bin'
piper_voice = 'es_AR-daniela-high'

[alerts]
watch_repos = ['github:a/b']
battery = false

[apps]
off = ['meet', 'calendar', 'music']

[ram]
total_mb = 16000

[ui]
island_position = "left"
accent = "#112233"
"##;

struct Home {
    _dir: TempDir,
    paths: Paths,
}

fn home(config: Option<&str>) -> Home {
    let dir = tempfile::tempdir().expect("tempdir");
    let roaming = dir.path().join("Roaming");
    let local = dir.path().join("Local");
    let paths = Paths::resolve_windows(dir.path(), &roaming, &local);
    for d in [&paths.config_dir, &paths.data_dir, &paths.models_dir] {
        std::fs::create_dir_all(d).expect("carpeta");
    }
    if let Some(text) = config {
        std::fs::write(&paths.config_file, text).expect("config");
    }
    Home { _dir: dir, paths }
}

fn loaded(h: &Home) -> (SettingsModel, Shown, String) {
    let mut model = SettingsModel::new(Some(h.paths.clone()));
    let (shown, message) = model.load();
    (model, shown, message)
}

fn config(h: &Home) -> Config {
    Config::load(&h.paths.config_file).expect("config válido")
}

fn beside(h: &Home, suffix: &str) -> PathBuf {
    let mut name = h.paths.config_file.clone().into_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

/// #117 (T9): lo que se decía antes de poder reiniciar Dayana desde la ventana. YA NO aparece.
const OLD_RESTART_NOTE: &str = "se aplicará al reiniciar Dayana";

/// Un Guardar que cambió algo más que `[ui]` (o una clave): pide a Dayana que valide y se reinicie, y
/// si lo acepta, dice «Reiniciando Dayana…» y no «se aplicará al reiniciar».
fn assert_asks_for_a_restart(report: &SaveReport) {
    assert!(
        !report.message.contains(OLD_RESTART_NOTE),
        "{}",
        report.message
    );
    let pending = report.reload.as_ref().expect("hay que pedir el reinicio");
    assert_eq!(pending.kind(), ReloadKind::Config);
    let done = pending.finished(Ok(()));
    assert!(done.starts_with(RESTARTING_NOTE), "{done}");
    assert!(!done.contains(OLD_RESTART_NOTE), "{done}");
}

/// Un Guardar que no cambió nada: no hay nada que aplicar ni que reiniciar.
fn assert_nothing_to_apply(report: &SaveReport) {
    assert!(report.reload.is_none(), "{:?}", report.reload);
    assert!(report.message.starts_with("Guardado"), "{}", report.message);
    assert!(!report.message.contains("reinici"), "{}", report.message);
}

fn no_keys(shown: &Shown) -> Vec<&'static str> {
    vec![""; shown.screen.providers.len()]
}

#[test]
fn without_config_a_blank_row_and_nothing_unsaved() {
    let h = home(None);
    let (model, shown, message) = loaded(&h);
    assert_eq!(shown.screen.providers.len(), 1);
    assert!(shown.screen.providers[0].model.is_empty());
    assert!(shown.screen.apps_off.is_empty());
    assert!(shown.sections_read);
    assert!(message.contains("Todavía no hay config.toml"), "{message}");
    assert!(!model.has_unsaved(&shown.screen, false));
    assert!(model.has_unsaved(&shown.screen, true), "una clave tecleada");
}

#[test]
fn saving_untouched_keeps_everything_that_is_not_shown() {
    let h = home(Some(FULL));
    let before = config(&h);
    let (mut model, shown, _) = loaded(&h);
    assert_eq!(shown.screen.providers, before.providers());
    assert!(!model.has_unsaved(&shown.screen, false));
    let report = model.save(&shown.screen, &no_keys(&shown));
    assert_nothing_to_apply(&report);
    assert!(report.saved_keys.is_empty());
    assert_eq!(config(&h), before);
    assert!(
        !h.paths.secrets_file.exists(),
        "sin clave no se crea el archivo"
    );
    let after = report.shown.expect("se vuelve a pintar");
    assert!(!model.has_unsaved(&after.screen, false));
}

#[test]
fn what_is_changed_is_written_and_hidden_apps_stay_off() {
    let h = home(Some(FULL));
    let (mut model, shown, _) = loaded(&h);
    // Otro apaga Drive (que Windows no muestra) mientras la pestaña está abierta.
    std::fs::write(
        &h.paths.config_file,
        FULL.replace("'music']", "'music', 'drive']"),
    )
    .expect("config");
    let mut now = shown.screen.clone();
    let allowed: Vec<bool> = WINDOWS_APPS
        .iter()
        .map(|a| *a == App::Music || !now.apps_off.is_off(*a))
        .collect();
    now.apps_off = model.apps_off(&allowed);
    assert!(!now.apps_off.is_off(App::Music));
    assert!(now.apps_off.is_off(App::Meet), "oculta: sigue apagada");
    now.stt = SttChoice::OpenRouter;
    now.speech.0 = 1.25;
    now.sensitivity = 0.30;
    now.alerts.disk = false;
    now.watch_repos.push("gitlab:g/p".to_owned());
    assert!(model.has_unsaved(&now, false));
    let report = model.save(&now, &no_keys(&shown));
    assert_asks_for_a_restart(&report);
    let c = config(&h);
    for off in [App::Meet, App::Calendar, App::Drive] {
        assert!(c.apps_off().is_off(off), "{off:?}");
    }
    assert!(!c.apps_off().is_off(App::Music));
    assert_eq!(c.voice().stt, SttChoice::OpenRouter);
    assert_eq!(c.voice().length_scale(), Some(1.25));
    assert_eq!(c.voice().wake_threshold(), Some(0.7));
    assert_eq!(c.voice().noise_scale(), None, "sin tocar no se escribe");
    assert_eq!(c.voice().whisper_model(), "otro.bin");
    assert!(!c.alerts().disk);
    assert!(!c.alerts().battery);
    assert_eq!(c.alerts().watch_repos.len(), 2);
    assert_eq!(c.island_position(), IslandPosition::Left);
    assert_eq!(
        c.accent(),
        Accent::Color(Rgb {
            r: 0x11,
            g: 0x22,
            b: 0x33
        })
    );
    assert_eq!(c.ram().total_mb, Some(16000));
}

#[test]
fn the_island_selector_writes_only_the_four_values() {
    let h = home(Some(FULL));
    let (mut model, shown, _) = loaded(&h);
    // Un índice que no es de la lista deja lo cargado.
    for index in [-1, 4, 99] {
        assert_eq!(model.island_from_index(index), IslandPosition::Left);
    }
    for (index, (position, _)) in ISLAND_POSITIONS.iter().enumerate() {
        let mut now = shown.screen.clone();
        now.island_position = model.island_from_index(i32::try_from(index).expect("i32"));
        assert_eq!(now.island_position, *position);
        let report = model.save(&now, &no_keys(&shown));
        assert!(report.shown.is_some(), "{}", report.message);
        assert_eq!(config(&h).island_position(), *position);
        let text = std::fs::read_to_string(&h.paths.config_file).expect("config");
        let written = text.lines().find(|l| l.starts_with("island_position"));
        let expected = (*position != IslandPosition::Top)
            .then(|| format!("island_position = \"{}\"", position.as_str()));
        assert_eq!(written, expected.as_deref());
    }
}

#[test]
fn a_custom_accent_has_its_own_row_and_is_kept() {
    let custom = Accent::Color(Rgb {
        r: 0x11,
        g: 0x22,
        b: 0x33,
    });
    let h = home(Some(FULL));
    let (model, shown, _) = loaded(&h);
    assert_eq!(shown.screen.accent, custom);
    let labels = accent_labels(custom);
    assert_eq!(labels.len(), ACCENTS.len() + 1);
    assert!(labels[ACCENTS.len()].contains("#112233"), "{labels:?}");
    let index = accent_to_index(custom);
    assert_eq!(usize::try_from(index), Ok(ACCENTS.len()));
    assert_eq!(model.accent_from_index(index), custom);
    assert_eq!(model.accent_from_index(-1), custom);
    assert_eq!(model.accent_from_index(0), Accent::System);
    assert_eq!(accent_labels(Accent::System).len(), ACCENTS.len());
    assert_eq!(accent_to_index(ACCENTS[2].0), 2);
}

#[test]
fn a_typed_key_goes_only_to_the_private_secrets_file() {
    let h = home(Some(FULL));
    let (mut model, shown, message) = loaded(&h);
    assert!(model.key_label(ProviderKind::Groq).contains("sin clave"));
    assert!(
        model.stt_note(SttChoice::Groq).contains("falta la clave"),
        "el Whisper remoto sin clave se dice"
    );
    assert!(model.has_unsaved(&shown.screen, true));
    let report = model.save(&shown.screen, &[KEY, ""]);
    assert_asks_for_a_restart(&report);
    assert_eq!(report.saved_keys, [0]);
    let secrets = Secrets::load(&h.paths.secrets_file).expect("secretos");
    assert_eq!(
        secrets.get(ProviderKind::Groq).map(|k| k.expose()),
        Some(KEY)
    );
    assert!(model.key_label(ProviderKind::Groq).contains("configurada"));
    let text = std::fs::read_to_string(&h.paths.config_file).expect("config");
    let after = report.shown.expect("se vuelve a pintar");
    let (again, reloaded, again_message) = loaded(&h);
    for seen in [
        text,
        message,
        report.message.clone(),
        again_message,
        format!("{after:?}"),
        format!("{reloaded:?}"),
        again.key_label(ProviderKind::Groq),
        again.stt_note(SttChoice::Groq),
    ] {
        assert!(!seen.contains("SECRETA"), "{seen}");
    }
    // En Windows el archivo va cifrado con DPAPI; en Unix, en claro con modo 600.
    #[cfg(windows)]
    {
        let bytes = std::fs::read(&h.paths.secrets_file).expect("secretos");
        assert!(!bytes.windows(7).any(|w| w == b"SECRETA"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for path in [&h.paths.secrets_file, &h.paths.config_file] {
            let mode = std::fs::metadata(path).expect("modo").permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "{}", path.display());
        }
    }
}

#[test]
fn an_invalid_key_saves_nothing_and_is_not_shown() {
    let h = home(Some(FULL));
    let (mut model, shown, _) = loaded(&h);
    let mut now = shown.screen.clone();
    now.stt = SttChoice::Groq;
    let report = model.save(&now, &["SECRETA con espacios", ""]);
    assert!(
        report.message.contains("No se guardó nada"),
        "{}",
        report.message
    );
    assert!(!report.message.contains("SECRETA"));
    assert!(report.saved_keys.is_empty() && report.shown.is_none());
    assert_eq!(
        std::fs::read_to_string(&h.paths.config_file).expect("config"),
        FULL
    );
    assert!(!h.paths.secrets_file.exists());
}

#[test]
fn a_broken_secrets_file_is_not_touched() {
    let h = home(Some(FULL));
    std::fs::write(&h.paths.secrets_file, b"basura SECRETA vieja").expect("secretos");
    let (mut model, shown, message) = loaded(&h);
    assert!(
        message.contains("No se pudieron leer las claves guardadas"),
        "{message}"
    );
    assert!(
        model
            .key_label(ProviderKind::Groq)
            .contains("no se pudo leer")
    );
    let report = model.save(&shown.screen, &[KEY, ""]);
    assert!(
        report.message.contains("no estas claves"),
        "{}",
        report.message
    );
    assert!(
        report.saved_keys.is_empty(),
        "el campo se queda para reintentar"
    );
    for seen in [&message, &report.message] {
        assert!(!seen.contains("SECRETA"), "{seen}");
    }
    assert_eq!(
        std::fs::read(&h.paths.secrets_file).expect("secretos"),
        b"basura SECRETA vieja"
    );
}

#[test]
fn an_unreadable_config_is_copied_aside_and_apps_stay_off() {
    let broken = "[[providers]\nkind = 'groq'\n[alerts]\nwatch_repos = ['github:a/b']\n";
    let h = home(Some(broken));
    let (mut model, shown, message) = loaded(&h);
    assert!(message.contains("No se pudo leer config.toml"), "{message}");
    assert!(message.contains("config.toml.ilegible"), "{message}");
    assert!(!shown.sections_read);
    for app in App::ALL {
        assert!(shown.screen.apps_off.is_off(app), "{app:?}");
    }
    // Sin rellenar el proveedor no se escribe nada.
    let report = model.save(&shown.screen, &no_keys(&shown));
    assert!(report.shown.is_none(), "{}", report.message);
    assert_eq!(
        std::fs::read_to_string(&h.paths.config_file).expect("config"),
        broken
    );
    let mut now = shown.screen.clone();
    now.providers = vec![row_config(ProviderKind::Groq, "llama", false, "", "")];
    now.apps_off = model.apps_off(&[true; 16]);
    let report = model.save(&now, &[""]);
    assert_asks_for_a_restart(&report);
    assert!(
        report.message.contains("config.toml.ilegible"),
        "{}",
        report.message
    );
    assert_eq!(
        std::fs::read_to_string(beside(&h, ".ilegible")).expect("copia"),
        broken
    );
    let c = config(&h);
    assert!(c.apps_off().is_off(App::Meet), "oculta: sigue apagada");
    assert!(!c.apps_off().is_off(App::Terminal));
}

#[test]
fn a_config_that_cannot_be_written_saves_no_key() {
    let h = home(None);
    std::fs::create_dir(&h.paths.config_file).expect("carpeta en su sitio");
    let (mut model, shown, _) = loaded(&h);
    let mut now = shown.screen.clone();
    now.providers[0].model = "llama".to_owned();
    let report = model.save(&now, &[KEY]);
    assert!(
        report.message.contains("No se guardó nada"),
        "{}",
        report.message
    );
    assert!(report.saved_keys.is_empty() && report.shown.is_none());
    assert!(h.paths.config_file.is_dir());
    assert!(!h.paths.secrets_file.exists());
}

#[test]
fn a_missing_model_or_a_bad_repo_saves_nothing() {
    let h = home(Some(FULL));
    let (mut model, shown, _) = loaded(&h);
    let mut now = shown.screen.clone();
    now.providers[1].model = "  ".to_owned();
    let report = model.save(&now, &no_keys(&shown));
    assert!(report.message.contains("proveedor 2"), "{}", report.message);
    let mut now = shown.screen.clone();
    now.watch_repos.push("--repo=malo".to_owned());
    let report = model.save(&now, &no_keys(&shown));
    assert!(report.message.contains("Fila 2"), "{}", report.message);
    assert!(!report.message.contains("malo"), "{}", report.message);
    assert_eq!(
        std::fs::read_to_string(&h.paths.config_file).expect("config"),
        FULL
    );
}

/// #120: Piper en Windows solo carga la voz fijada; las demás instaladas no se ofrecen (no sonarían).
#[test]
fn only_the_pinned_voice_is_offered_and_the_configured_one_is_never_lost() {
    let h = home(Some(FULL));
    for name in ["es_ES-otra-low.onnx", "es_ES-otra-low.onnx.json"] {
        std::fs::write(h.paths.models_dir.join(name), b"x").expect("voz");
    }
    let (_, shown, _) = loaded(&h);
    assert_eq!(shown.voices, ["es_AR-daniela-high"]);
    assert_eq!(shown.voice_labels[0], "es_AR-daniela-high (no instalada)");
}

/// Una voz configurada que Windows no carga no se pierde al guardar, pero se rotula.
#[test]
fn a_configured_voice_that_windows_cannot_load_is_kept_and_labelled() {
    let text = FULL.replace("es_AR-daniela-high", "es_ES-otra-low");
    let h = home(Some(&text));
    let (mut model, shown, _) = loaded(&h);
    assert_eq!(shown.voices, ["es_ES-otra-low"]);
    assert_eq!(
        shown.voice_labels[0],
        "es_ES-otra-low (no disponible en Windows)"
    );
    model.save(&shown.screen.clone(), &no_keys(&shown));
    assert_eq!(config(&h).voice().piper_voice(), "es_ES-otra-low");
}

#[test]
fn an_out_of_range_threshold_and_a_bad_ram_cap_are_told() {
    let text = FULL
        .replace("stt = 'local'", "stt = 'local'\nwake_threshold = 0.99")
        .replace("total_mb = 16000", "tope_mb = 1");
    let h = home(Some(&text));
    let (model, shown, message) = loaded(&h);
    assert!(
        message.contains("tope_mb no válido: se usa 1024"),
        "{message}"
    );
    assert!(message.contains("El umbral de config.toml"), "{message}");
    assert!(model.has_unsaved(&shown.screen, false), "queda por guardar");
}

#[test]
fn only_vertex_rows_carry_project_and_location() {
    let vertex = row_config(ProviderKind::Vertex, "m", true, "p", "l");
    assert_eq!(vertex.project.as_deref(), Some("p"));
    assert_eq!(vertex.location.as_deref(), Some("l"));
    let groq = row_config(ProviderKind::Groq, "m", false, "p", "l");
    assert_eq!((groq.project, groq.location), (None, None));
}

#[test]
fn the_apps_of_windows() {
    assert_eq!(
        WINDOWS_APPS.to_vec(),
        [
            App::Music,
            App::Apps,
            App::Screen,
            App::WifiBluetooth,
            App::Terminal,
            App::ClaudeCode,
            App::Github,
            App::Gitlab
        ]
    );
}

#[test]
fn without_folders_nothing_is_written() {
    let mut model = SettingsModel::new(None);
    let (shown, message) = model.load();
    assert!(message.contains("No se sabe dónde"), "{message}");
    let report = model.save(&shown.screen, &no_keys(&shown));
    assert!(
        report.message.contains("No se sabe dónde"),
        "{}",
        report.message
    );
    assert!(report.shown.is_none());
}

// ---- W-11b: aplicar en caliente el acento y la posición ----

/// Sin cambios no se pide nada. Con cambios que no son de `[ui]`, se pide `reload_config` (valida y
/// reinicia, #117 T9), no `reload_ui`, y ya no se dice «se aplicará al reiniciar».
#[test]
fn a_save_that_does_not_touch_ui_asks_for_a_config_reload() {
    let h = home(Some(FULL));
    let (mut model, shown, _) = loaded(&h);
    let report = model.save(&shown.screen, &no_keys(&shown));
    assert_nothing_to_apply(&report);
    let mut now = shown.screen.clone();
    now.alerts.disk = false;
    let report = model.save(&now, &no_keys(&shown));
    assert_asks_for_a_restart(&report);
}

/// Si Dayana rechaza el reinicio (ocupada, archivos que no valen…), lo guardado sigue guardado: se dice
/// por qué, sin la promesa vieja, y el texto del demonio llega entero (es fijo, sin secretos).
#[test]
fn a_restart_that_dayana_refuses_says_why_and_the_save_stays() {
    let h = home(Some(FULL));
    let (mut model, shown, _) = loaded(&h);
    let mut now = shown.screen.clone();
    now.alerts.disk = false;
    let report = model.save(&now, &no_keys(&shown));
    let pending = report.reload.expect("hay que pedir el reinicio");
    for why in ["Dayana está ocupada", "ya hay un reinicio en marcha"] {
        let failed = pending.finished(Err(why));
        assert!(failed.starts_with("Guardado"), "{failed}");
        assert!(failed.contains(why), "{failed}");
        assert!(!failed.contains(OLD_RESTART_NOTE), "{failed}");
        assert!(!failed.contains("aplicaron"), "{failed}");
    }
    assert!(!config(&h).alerts().disk, "lo guardado sigue guardado");
}

/// Solo el acento o solo la posición: se pide recargar, no se finge que ya está y, si sale bien, no se
/// pide reiniciar. Si falla, se dice y se pide reiniciar.
#[test]
fn a_save_of_only_ui_is_applied_without_asking_for_a_restart() {
    for change_position in [true, false] {
        let h = home(Some(FULL));
        let (mut model, shown, _) = loaded(&h);
        let mut now = shown.screen.clone();
        if change_position {
            now.island_position = IslandPosition::Right;
        } else {
            now.accent = Accent::System;
        }
        let report = model.save(&now, &no_keys(&shown));
        assert!(
            report.message.starts_with(APPLYING_NOTE),
            "{}",
            report.message
        );
        assert!(!report.message.contains("aplicaron"), "{}", report.message);
        let pending = report.reload.expect("hay que recargar");
        // Solo `[ui]`: se aplica en caliente, con `reload_ui`.
        assert_eq!(pending.kind(), ReloadKind::Ui);
        let done = pending.finished(Ok(()));
        assert!(done.starts_with(APPLIED_NOTE), "{done}");
        assert!(!done.contains("reiniciar"), "{done}");
        let failed = pending.finished(Err("la tubería se cerró"));
        // #120: no promete «reiniciar» lo que no se pudo aplicar (sin nada más pendiente).
        assert!(failed.starts_with(NOT_APPLIED_NOTE), "{failed}");
        assert!(!failed.contains(OLD_RESTART_NOTE), "{failed}");
        assert!(!failed.contains("reiniciar"), "{failed}");
        assert!(failed.contains("la tubería se cerró"), "{failed}");
        assert!(!failed.contains("aplicaron"), "{failed}");
        // Guardar otra vez sin tocar nada ya no pide recargar.
        let after = report.shown.expect("se vuelve a pintar");
        assert!(model.save(&after.screen, &no_keys(&after)).reload.is_none());
    }
}

/// Junto con otra cosa (o con una clave), se pide `reload_config`: el reinicio ya aplica también el
/// acento y la posición, y no queda nada «para el reinicio».
#[test]
fn ui_plus_anything_else_asks_for_a_config_reload() {
    for with_key in [false, true] {
        let h = home(Some(FULL));
        let (mut model, shown, _) = loaded(&h);
        let mut now = shown.screen.clone();
        now.island_position = IslandPosition::Bottom;
        let mut keys = no_keys(&shown);
        if with_key {
            keys[0] = KEY;
        } else {
            now.alerts.disk = false;
        }
        let report = model.save(&now, &keys);
        assert_asks_for_a_restart(&report);
        let pending = report.reload.expect("hay que recargar");
        let done = pending.finished(Ok(()));
        assert!(!done.contains("SECRETA"), "{done}");
        // Si no se pudo reiniciar, se dice de eso (no del acento ni de la posición, que ya van con él).
        let failed = pending.finished(Err("la tubería se cerró"));
        assert!(failed.contains("No se pudo reiniciar"), "{failed}");
        assert!(!failed.contains("SECRETA"), "{failed}");
    }
}

/// Con un `config.toml` ilegible el Guardar lo sustituye entero: aunque en la pantalla solo cambie la
/// posición, no es solo `[ui]` y pide `reload_config`. Y un segundo Guardar (solo `[ui]`) antes de la
/// respuesta no lo olvida: la llamada sigue siendo la del reinicio.
#[test]
fn a_replaced_or_still_pending_config_still_asks_for_a_restart() {
    let h = home(Some(FULL));
    let (mut model, shown, _) = loaded(&h);
    std::fs::write(&h.paths.config_file, "[[[").expect("roto");
    let mut now = shown.screen.clone();
    now.island_position = IslandPosition::Bottom;
    let report = model.save(&now, &no_keys(&shown));
    let first = report.reload.expect("hay que recargar");
    assert_eq!(first.kind(), ReloadKind::Config);
    let after = report.shown.expect("se vuelve a pintar");
    let mut next = after.screen.clone();
    next.island_position = IslandPosition::Right;
    let second = model
        .save(&next, &no_keys(&after))
        .reload
        .expect("hay que recargar");
    assert_eq!(second.kind(), ReloadKind::Ui);
    let both = second.after(Some(first));
    assert_eq!(both.kind(), ReloadKind::Config);
    assert!(both.finished(Ok(())).starts_with(RESTARTING_NOTE));
}

/// Un Guardar que no escribe nada no pide recargar.
#[test]
fn a_refused_save_asks_for_nothing() {
    let h = home(Some(FULL));
    let (mut model, shown, _) = loaded(&h);
    let mut now = shown.screen.clone();
    now.island_position = IslandPosition::Right;
    now.providers[0].model.clear();
    assert!(model.save(&now, &no_keys(&shown)).reload.is_none());
}

// ---- W-11b: lo que Windows todavía no aplica ----

/// Los avisos de batería y de disco y los repositorios se guardan, pero el demonio de Windows no los
/// lee: Guardar lo dice. Lo que sí se aplica (también la voz y «en voz alta») no lleva ese aviso.
#[test]
fn a_save_of_something_windows_does_not_read_says_so() {
    let idle: [fn(&mut Screen); 3] = [
        |s| s.alerts.battery = true,
        |s| s.alerts.disk = false,
        |s| s.watch_repos.push("gitlab:g/p".to_owned()),
    ];
    let read: [fn(&mut Screen); 10] = [
        |_| {},
        |s| s.stt = SttChoice::Groq,
        |s| s.piper_voice = "es_ES-otra-low".to_owned(),
        |s| s.speech.0 = 1.25,
        |s| s.speech.1 = 0.4,
        |s| s.speech.2 = 0.5,
        |s| s.sensitivity = 0.30,
        |s| s.alerts.speak = false,
        |s| s.providers[0].model = "otro".to_owned(),
        |s| s.apps_off = s.apps_off.with(App::Terminal),
    ];
    let cases = idle.iter().map(|c| (c, true));
    for (i, (change, expected)) in cases.chain(read.iter().map(|c| (c, false))).enumerate() {
        let h = home(Some(FULL));
        let (mut model, shown, _) = loaded(&h);
        let mut now = shown.screen.clone();
        change(&mut now);
        assert_eq!(
            now != shown.screen,
            i != idle.len(),
            "caso {i}: no cambia nada"
        );
        let report = model.save(&now, &no_keys(&shown));
        assert!(report.shown.is_some(), "caso {i}: {}", report.message);
        assert_eq!(
            report.message.contains(IDLE_SAVED_NOTE),
            expected,
            "caso {i}: {}",
            report.message
        );
    }
    // Junto con la posición, el aviso sigue ahí cuando Dayana contesta.
    let h = home(Some(FULL));
    let (mut model, shown, _) = loaded(&h);
    let mut now = shown.screen.clone();
    now.island_position = IslandPosition::Right;
    now.alerts.disk = false;
    let pending = model
        .save(&now, &no_keys(&shown))
        .reload
        .expect("hay que recargar");
    let done = pending.finished(Ok(()));
    assert!(done.contains(IDLE_SAVED_NOTE), "{done}");
}

/// Las notas dan por leídas la voz y «en voz alta» (W-09c, #108) y por ignorado el resto de los
/// avisos: si `main_windows.rs` cambia en eso, esta prueba falla y hay que revisarlas.
#[test]
fn the_daemon_of_windows_still_ignores_what_the_notes_say() {
    let source = include_str!("../../dayana/src/main_windows.rs");
    let production = source.split("#[cfg(test)]").next().unwrap_or(source);
    for read in ["loaded.voice()", "loaded.alerts().speak"] {
        assert!(
            production.contains(read),
            "main_windows.rs ya no lee {read}: Ajustes da por hecho que sí"
        );
    }
    // La única lectura de `[alerts]` es la de `speak`: ni batería, ni disco, ni repositorios.
    assert_eq!(
        production.matches("loaded.alerts()").count(),
        1,
        "main_windows.rs lee más de [alerts]: revisa las notas *_IDLE_* de dayana-win-ui/src/settings.rs"
    );
}

/// #117 T9b: solo cuando Dayana aceptó reiniciarse la tubería va a cerrarse a propósito. Un Guardar de
/// solo `[ui]`, o un reinicio rechazado, no.
#[test]
fn only_an_accepted_restart_expects_the_pipe_to_close() {
    let h = home(Some(FULL));
    let (mut model, shown, _) = loaded(&h);
    let restart = model
        .save(&shown.screen, &[KEY, ""])
        .reload
        .expect("hay que pedir el reinicio");
    assert_eq!(restart.kind(), ReloadKind::Config);
    assert!(restart.restarts(Ok(())));
    assert!(!restart.restarts(Err("config.toml o los secretos no son válidos")));
    let (_, shown, _) = loaded(&h);
    let mut next = shown.screen.clone();
    next.island_position = IslandPosition::Right;
    let live = model
        .save(&next, &no_keys(&shown))
        .reload
        .expect("hay que recargar");
    assert_eq!(live.kind(), ReloadKind::Ui);
    assert!(!live.restarts(Ok(())));
}

/// #117 T9b: durante el reinicio, el cierre de la tubería se dice como reinicio y no como un error.
#[test]
fn a_closed_pipe_during_a_restart_is_not_shown_as_an_error() {
    let during = closed_note(true, &LinkError::Closed);
    assert_eq!(during, RESTARTED_NOTE);
    assert!(!during.contains("tubería"), "{during}");
    assert_eq!(
        closed_note(false, &LinkError::Closed),
        "la tubería con Dayana se cerró"
    );
}
