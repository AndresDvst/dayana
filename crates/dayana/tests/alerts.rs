#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

//! F5-U01 (RF-08.11, ADR-32, ADR-36, F3.6): los avisos de la isla, el arranque degradado y los avisos
//! de proveedores y de la voz. Sin D-Bus, sin red, sin audio.
//!
//! CONTRATO que fijan estas pruebas (para `gan-generator`):
//! - `dayana::alerts` (`crates/dayana/src/alerts.rs`, `pub mod alerts;` en `lib.rs`):
//!   - `Level { Info, Warn }` (`Debug`, `Clone`, `Copy`, `PartialEq`, `Eq`) y `Level::as_str()`
//!     -> `"info"` / `"warn"`: lo que viaja por D-Bus.
//!   - `AlertStore`: un FIFO de 5 tras un `Mutex`. Nunca guarda nada en disco.
//!     - `AlertStore::new() -> Arc<AlertStore>` (vacío al arrancar).
//!     - `push(&self, level: Level, text: &str)`: añade al final; con 5 dentro, sale el más viejo.
//!       SIEMPRE limpia: `\n`/`\r` pasan a espacio y lo que cumple `is_unsafe_char` se quita; después
//!       recorta a 300 caracteres EN TOTAL (`cut_chars`: el último pasa a ser «…»; G2 M2, desvío del
//!       200 del plan). Si ya hay una fila con el mismo nivel y texto, no inserta otra (G2 M1). Los
//!       ids empiezan en 1, crecen de uno en uno y nunca se repiten mientras vive el proceso, ni
//!       tras un `dismiss`. El 0 no se da nunca (la isla rechaza el id 0).
//!     - `dismiss(&self, id: u64) -> bool`: `true` si existía (y lo quita); `false` si no.
//!     - `watch(&self) -> watch::Receiver<Vec<Alert>>` y `snapshot(&self) -> Vec<Alert>`, con
//!       `Alert = (u64, Level, String)`: `(id, nivel, texto)` del más viejo al más nuevo. El nivel
//!       solo pasa a texto en D-Bus (G2 M3). Cada `push` y cada `dismiss` que cambia algo lo marca.
//!   - `clip(external: &str) -> String`: para el trozo que viene de fuera (título, workflow, repo).
//!     Quita lo que cumple `dayana_common::is_unsafe_char` (control, bidi, `\n`, ancho cero) y
//!     recorta a 80 caracteres con `cut_chars` (el 80.º es «…» si sobraba).
//!   - `provider_alerts(before: &[SlotStatus], after: &[SlotStatus]) -> Vec<String>`, pura: compara
//!     por `kind` (G2 M4; la clave es de cada proveedor). Un proveedor que pasa a
//!     `Disabled { reason, .. }` con `reason.needs_user_fix()` (Auth | Payment) sin estarlo ya da
//!     «La clave de <proveedor> no vale: corrígela en Ajustes» (`<proveedor>` = `ProviderKind::name`),
//!     uno por proveedor. De `Disabled(ModelNotFound)` a `Disabled(Auth)` también avisa. Un `kind`
//!     que no estaba en `before` no tiene con qué compararse y no avisa.
//! - `dayana::daemon::load_degraded(paths: &Paths) -> Loaded` (ADR-36, §0.2 punto 13), su único
//!   constructor: los campos son privados (G2 M5), con `router()`, `voice()`, `secrets()`,
//!   `warnings()` y `push_warnings(&AlertStore)`:
//!   - nunca falla. `Config::load` y `Secrets::load` se cargan POR SEPARADO;
//!   - si falla `Config::load` -> `config: None`; si falla `Secrets::load` (incluido que
//!     `secrets.toml` NO exista) -> `Secrets::default()`;
//!   - cada fallo deja UN aviso en `warnings()`: el `Display` del error (`ConfigError` /
//!     `SecretsError`), que nunca lleva valores, primero el de config y después el de secretos.
//!     `push_warnings` los lleva al `AlertStore` como `Warn` en ese orden (G2 A2); `serve` los
//!     registra además con `tracing::warn!`;
//!   - `Loaded::router(&self) -> Router`: `Router::new(vec![])` con `config: None`; si no,
//!     `Router::from_config`. `Loaded::voice(&self) -> VoiceConfig`: `VoiceConfig::default()` con
//!     `config: None`; si no, el de la configuración;
//!   - `daemon::load_files` NO cambia: `ReloadConfig` sigue validando con el criterio estricto.
//!   - `main.rs`: `prepare()` devuelve `Loaded` en vez de `(Config, Secrets)`, `serve` lo recibe, y
//!     empuja los avisos con `push_warnings` cuando exista el `AlertStore`. El filtro de claves
//!     del registro sale de `loaded.secrets()`.
//! - `dayana::voice::run_branch(controller, stopped, link, alerts: Arc<AlertStore>)`: CUARTO
//!   parámetro. Si el controlador no arranca o termina con `Err(e)`, empuja un aviso `Warn` con el
//!   `Display` de `e` con la inicial en mayúscula («La voz no arrancó: falta …»). Excepción (O-10):
//!   con `VoiceError::Missing(start::DETECTOR)` NO avisa (el estado `voice_off` ya lo muestra).
//!   Sigue publicando `VoiceState::Off`, cancelando `stopped` y sin terminar nunca.
//! - Cableado D-Bus, en `crates/dayana/src/dbus_f5_tests.rs`.

use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use dayana::alerts::{Alert, AlertStore, Level, clip, provider_alerts};
use dayana::daemon::{VoiceLink, VoiceState, load_degraded};
use dayana::providers::{DisableReason, SlotState, SlotStatus};
use dayana::voice::start::{DETECTOR, HELPER, WAKE_DIR};
use dayana::voice::{VoiceError, run_branch};
use dayana_common::config::{ProviderKind, SttChoice, VoiceConfig};
use dayana_common::paths::Paths;
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;

type Row = Alert;

fn rows(store: &AlertStore) -> Vec<Row> {
    store.watch().borrow().clone()
}

fn ids(store: &AlertStore) -> Vec<u64> {
    rows(store).into_iter().map(|(id, _, _)| id).collect()
}

fn texts(store: &AlertStore) -> Vec<String> {
    rows(store).into_iter().map(|(_, _, t)| t).collect()
}

// ---- AlertStore ----

#[test]
fn a_new_store_is_empty() {
    let store = AlertStore::new();
    assert!(rows(&store).is_empty());
}

#[test]
fn level_has_its_wire_names() {
    assert_eq!(Level::Info.as_str(), "info");
    assert_eq!(Level::Warn.as_str(), "warn");
}

/// G2 de F5-U02 (A1): la isla compara el nivel con `ALERT_INFO` / `ALERT_WARN` de `model.js`. Si cambia
/// un lado sin el otro, todo se vería como info; y si cambia el formato de la línea, esto también falla.
#[test]
fn alert_levels_of_model_js_match_the_wire_names() {
    const MODEL_JS: &str = include_str!("../../../extension/dayana@andresdvst.github.io/model.js");
    let level = |name: &str| {
        let prefix = format!("export const {name} = '");
        MODEL_JS
            .lines()
            .find_map(|line| line.strip_prefix(prefix.as_str())?.strip_suffix("';"))
    };
    assert_eq!(level("ALERT_INFO"), Some(Level::Info.as_str()));
    assert_eq!(level("ALERT_WARN"), Some(Level::Warn.as_str()));
}

#[test]
fn push_keeps_the_order_and_the_level_of_each_alert() {
    let store = AlertStore::new();
    store.push(Level::Info, "uno");
    store.push(Level::Warn, "dos");
    let got = rows(&store);
    assert_eq!(got.len(), 2);
    assert_eq!((got[0].1.as_str(), got[0].2.as_str()), ("info", "uno"));
    assert_eq!((got[1].1.as_str(), got[1].2.as_str()), ("warn", "dos"));
}

#[test]
fn the_sixth_alert_pushes_out_the_oldest() {
    let store = AlertStore::new();
    for n in 1..=6 {
        store.push(Level::Info, &format!("aviso {n}"));
    }
    assert_eq!(
        texts(&store),
        ["aviso 2", "aviso 3", "aviso 4", "aviso 5", "aviso 6"]
    );
}

#[test]
fn ids_start_at_one_grow_and_are_never_reused_even_after_a_dismiss() {
    let store = AlertStore::new();
    store.push(Level::Info, "a");
    store.push(Level::Info, "b");
    let first = ids(&store);
    assert_eq!(first, [1, 2], "empiezan en 1 y crecen de uno en uno");
    assert!(store.dismiss(2));
    store.push(Level::Info, "c");
    // El 2 quedó libre, pero no se reutiliza.
    assert_eq!(ids(&store), [1, 3]);
    // Tampoco al vaciarlo todo.
    assert!(store.dismiss(1));
    assert!(store.dismiss(3));
    store.push(Level::Info, "d");
    assert_eq!(ids(&store), [4]);
}

#[test]
fn ids_do_not_repeat_when_old_alerts_are_pushed_out() {
    let store = AlertStore::new();
    for n in 0..8 {
        store.push(Level::Info, &format!("x{n}"));
    }
    assert_eq!(ids(&store), [4, 5, 6, 7, 8]);
}

#[test]
fn dismiss_removes_an_existing_alert_and_answers_true() {
    let store = AlertStore::new();
    store.push(Level::Info, "a");
    store.push(Level::Warn, "b");
    store.push(Level::Info, "c");
    assert!(store.dismiss(2));
    assert_eq!(texts(&store), ["a", "c"]);
}

#[test]
fn dismiss_of_an_unknown_id_answers_false_and_changes_nothing() {
    let store = AlertStore::new();
    store.push(Level::Info, "a");
    let mut rx = store.watch();
    rx.mark_unchanged();
    for unknown in [0, 2, 99, u64::MAX] {
        assert!(!store.dismiss(unknown), "{unknown}");
    }
    assert_eq!(texts(&store), ["a"]);
    assert!(
        !rx.has_changed().expect("watch"),
        "un descarte que no cambia nada no publica"
    );
    // Y el mismo id dos veces: la segunda ya no existe.
    assert!(store.dismiss(1));
    assert!(!store.dismiss(1));
}

#[test]
fn watch_changes_on_push_and_on_dismiss() {
    let store = AlertStore::new();
    let mut rx = store.watch();
    assert!(rx.borrow().is_empty());
    rx.mark_unchanged();
    store.push(Level::Warn, "a");
    assert!(rx.has_changed().expect("watch"), "push");
    assert_eq!(rx.borrow_and_update().len(), 1);
    assert!(store.dismiss(1));
    assert!(rx.has_changed().expect("watch"), "dismiss");
    assert!(rx.borrow_and_update().is_empty());
}

#[test]
fn push_cuts_the_total_to_300_chars_with_an_ellipsis() {
    let store = AlertStore::new();
    store.push(Level::Info, &"a".repeat(300));
    store.push(Level::Info, &"b".repeat(301));
    let got = texts(&store);
    assert_eq!(got[0], "a".repeat(300), "300 caben enteros");
    assert_eq!(got[1].chars().count(), 300);
    assert!(got[1].ends_with('…'));
    assert!(got[1].starts_with(&"b".repeat(299)));
}

#[test]
fn push_counts_chars_not_bytes() {
    let store = AlertStore::new();
    store.push(Level::Info, &"ñ".repeat(300));
    assert_eq!(texts(&store)[0], "ñ".repeat(300));
}

#[test]
fn push_always_cleans_control_bidi_and_newlines() {
    // G2 A1: los avisos de carga llevan rutas de XDG/HOME; nada de eso llega sucio a la isla.
    let store = AlertStore::new();
    store.push(
        Level::Warn,
        "no se pudo leer /home/x\n/\u{202e}cfg\r\u{0}\u{200b}\u{1b}[31m/secrets.toml",
    );
    let got = &texts(&store)[0];
    assert!(!got.chars().any(dayana_common::is_unsafe_char), "{got:?}");
    assert_eq!(got, "no se pudo leer /home/x /cfg [31m/secrets.toml");
}

#[test]
fn push_cuts_after_cleaning() {
    // Lo que se quita no cuenta para el tope de 300.
    let store = AlertStore::new();
    let text: String = "a"
        .repeat(300)
        .chars()
        .flat_map(|c| [c, '\u{202e}'])
        .collect();
    store.push(Level::Info, &text);
    assert_eq!(texts(&store)[0], "a".repeat(300));
}

#[test]
fn an_alert_with_the_same_level_and_text_is_not_pushed_twice() {
    // G2 M1: una clave que vuelve a fallar no echa el aviso de «config.toml inválido».
    let store = AlertStore::new();
    store.push(Level::Warn, "config.toml inválido");
    for _ in 0..6 {
        store.push(
            Level::Warn,
            "La clave de groq no vale: corrígela en Ajustes",
        );
    }
    assert_eq!(
        texts(&store),
        [
            "config.toml inválido",
            "La clave de groq no vale: corrígela en Ajustes"
        ]
    );
    let mut rx = store.watch();
    rx.mark_unchanged();
    store.push(Level::Warn, "config.toml inválido");
    assert!(!rx.has_changed().expect("watch"), "el repetido no publica");
    // Otro nivel con el mismo texto sí es otro aviso; y, descartado, puede volver.
    store.push(Level::Info, "config.toml inválido");
    assert_eq!(rows(&store).len(), 3);
    assert!(store.dismiss(1));
    store.push(Level::Warn, "config.toml inválido");
    assert_eq!(ids(&store), [2, 3, 4]);
}

#[test]
fn snapshot_is_what_watch_sees() {
    let store = AlertStore::new();
    store.push(Level::Warn, "a");
    store.push(Level::Info, "b");
    assert_eq!(store.snapshot(), rows(&store));
    assert_eq!(store.snapshot()[0].1, Level::Warn);
}

// ---- clip: el trozo de fuera ----

#[test]
fn clip_removes_control_bidi_and_newlines() {
    let dirty = "Rev\nisión\u{202e} del\r\tplan\u{0}\u{200b}\u{1b}[31m";
    let got = clip(dirty);
    assert!(
        !got.chars().any(dayana_common::is_unsafe_char),
        "{got:?} aún lleva algo inseguro"
    );
    assert!(got.contains("Revisión"), "{got:?}");
    assert!(got.contains("plan"), "{got:?}");
}

#[test]
fn clip_cuts_at_80_chars_with_an_ellipsis() {
    assert_eq!(clip(&"a".repeat(80)), "a".repeat(80), "80 caben enteros");
    let cut = clip(&"b".repeat(81));
    assert_eq!(cut.chars().count(), 80);
    assert!(cut.ends_with('…'));
    assert!(cut.starts_with(&"b".repeat(79)));
    assert_eq!(clip(""), "");
}

#[test]
fn clip_cuts_after_removing_the_unsafe_chars() {
    // 80 útiles entre caracteres de control: no deben contar para el tope.
    let text: String = "a"
        .repeat(80)
        .chars()
        .flat_map(|c| [c, '\u{202e}'])
        .collect();
    assert_eq!(clip(&text), "a".repeat(80));
}

// ---- provider_alerts ----

fn slot(kind: ProviderKind, state: SlotState) -> SlotStatus {
    SlotStatus {
        kind,
        model: "m".into(),
        state,
    }
}

fn disabled(reason: DisableReason) -> SlotState {
    SlotState::Disabled {
        reason,
        remaining: Duration::from_secs(1800),
    }
}

fn cooling() -> SlotState {
    SlotState::CoolingDown {
        remaining: Duration::from_secs(30),
    }
}

#[test]
fn provider_alerts_table() {
    use DisableReason::{Auth, ModelNotFound, Payment};
    use ProviderKind::Groq;
    // (antes, después, avisos esperados)
    let table = [
        (SlotState::Ready, disabled(Auth), 1),
        (SlotState::Ready, disabled(Payment), 1),
        (cooling(), disabled(Auth), 1),
        (SlotState::MissingKey, disabled(Payment), 1),
        (SlotState::Failed, disabled(Auth), 1),
        (disabled(Auth), disabled(Auth), 0),
        (disabled(Auth), disabled(Payment), 0),
        (disabled(Payment), disabled(Auth), 0),
        // G2 M4: de un desactivado que no era de la clave a uno que sí, avisa.
        (disabled(ModelNotFound), disabled(Auth), 1),
        (SlotState::Ready, disabled(ModelNotFound), 0),
        (SlotState::Ready, cooling(), 0),
        (SlotState::Ready, SlotState::MissingKey, 0),
        (SlotState::Ready, SlotState::Failed, 0),
        (SlotState::Ready, SlotState::Ready, 0),
        (disabled(Auth), SlotState::Ready, 0),
        (disabled(Auth), cooling(), 0),
    ];
    for (before, after, want) in table {
        let got = provider_alerts(&[slot(Groq, before.clone())], &[slot(Groq, after.clone())]);
        assert_eq!(got.len(), want, "{before:?} -> {after:?}: {got:?}");
    }
}

#[test]
fn provider_alert_text_names_the_provider_and_never_the_key() {
    let got = provider_alerts(
        &[
            slot(ProviderKind::Nvidia, SlotState::Ready),
            slot(ProviderKind::Vertex, SlotState::Ready),
        ],
        &[
            slot(ProviderKind::Nvidia, SlotState::Ready),
            slot(ProviderKind::Vertex, disabled(DisableReason::Auth)),
        ],
    );
    assert_eq!(
        got,
        ["La clave de vertex no vale: corrígela en Ajustes".to_owned()]
    );
}

#[test]
fn provider_alerts_compare_by_kind_and_ignore_the_missing_ones() {
    use DisableReason::Auth;
    let ready = |k| slot(k, SlotState::Ready);
    let dead = |k| slot(k, disabled(Auth));
    // Dos proveedores que pasan a Disabled: dos avisos, en el orden de `after`.
    let got = provider_alerts(
        &[ready(ProviderKind::Groq), ready(ProviderKind::OpenRouter)],
        &[dead(ProviderKind::Groq), dead(ProviderKind::OpenRouter)],
    );
    assert_eq!(got.len(), 2, "{got:?}");
    assert!(
        got[0].contains("groq") && got[1].contains("openrouter"),
        "{got:?}"
    );
    // Por `kind`, no por posición: el orden de las listas no importa.
    let got = provider_alerts(
        &[ready(ProviderKind::OpenRouter), dead(ProviderKind::Groq)],
        &[dead(ProviderKind::Groq), dead(ProviderKind::OpenRouter)],
    );
    assert_eq!(
        got,
        ["La clave de openrouter no vale: corrígela en Ajustes".to_owned()]
    );
    // El mismo proveedor en dos posiciones (la clave es una): un solo aviso.
    let got = provider_alerts(
        &[ready(ProviderKind::Groq), ready(ProviderKind::Groq)],
        &[dead(ProviderKind::Groq), dead(ProviderKind::Groq)],
    );
    assert_eq!(got.len(), 1, "{got:?}");
    // Sin estado anterior (o más corto) no hay con qué comparar.
    assert!(provider_alerts(&[], &[dead(ProviderKind::Groq)]).is_empty());
    assert!(provider_alerts(&[ready(ProviderKind::Groq)], &[]).is_empty());
}

// ---- arranque degradado (ADR-36) ----

const FAKE_KEY: &str = "sk-FAKE-KEY-0123456789abcdef";
const GOOD_CONFIG: &str = "[[providers]]\nkind = \"groq\"\nmodel = \"m\"\n";

struct Home {
    _dir: TempDir,
    paths: Paths,
}

fn home() -> Home {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = Paths::resolve(dir.path(), None, None);
    std::fs::create_dir_all(&paths.config_dir).expect("config_dir");
    Home { _dir: dir, paths }
}

fn write(path: &std::path::Path, text: &str, mode: u32) {
    std::fs::write(path, text).expect("write");
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).expect("chmod");
}

#[test]
fn good_files_load_without_warnings() {
    let h = home();
    write(&h.paths.config_file, GOOD_CONFIG, 0o644);
    write(
        &h.paths.secrets_file,
        &format!("groq = \"{FAKE_KEY}\"\n"),
        0o600,
    );
    let loaded = load_degraded(&h.paths);
    assert!(!loaded.router().status().is_empty());
    assert_eq!(loaded.secrets().keys().count(), 1);
    assert!(loaded.warnings().is_empty(), "{:?}", loaded.warnings());
    assert_eq!(loaded.router().status().len(), 1);
}

#[test]
fn secrets_in_644_degrade_to_no_keys_and_warn_without_the_key() {
    let h = home();
    write(&h.paths.config_file, GOOD_CONFIG, 0o644);
    write(
        &h.paths.secrets_file,
        &format!("groq = \"{FAKE_KEY}\"\n"),
        0o644,
    );
    let loaded = load_degraded(&h.paths);
    assert!(
        !loaded.router().status().is_empty(),
        "la configuración sí cargó"
    );
    assert_eq!(loaded.secrets().keys().count(), 0, "con 644 no se lee nada");
    assert_eq!(loaded.warnings().len(), 1, "{:?}", loaded.warnings());
    assert!(
        loaded.warnings()[0].contains("permisos inseguros"),
        "{}",
        loaded.warnings()[0]
    );
    assert!(!loaded.warnings()[0].contains(FAKE_KEY));
    // Con la configuración buena y sin claves, la posición queda «sin clave».
    let status = loaded.router().status();
    assert_eq!(status.len(), 1);
    assert_eq!(status[0].state, SlotState::MissingKey);
}

#[test]
fn an_invalid_secrets_file_with_a_fake_key_never_leaks_it() {
    let bad = [
        // Comilla sin cerrar: el error de toml citaría el fragmento.
        format!("groq = \"{FAKE_KEY}\n"),
        // La clave pegada a la izquierda del `=`.
        format!("{FAKE_KEY} = \"x\"\n"),
        // Valor con espacios.
        format!("groq = \"{FAKE_KEY} con espacios\"\n"),
        // Un valor que no es texto.
        format!("groq = [\"{FAKE_KEY}\"]\n"),
    ];
    for text in bad {
        let h = home();
        write(&h.paths.config_file, GOOD_CONFIG, 0o644);
        write(&h.paths.secrets_file, &text, 0o600);
        let loaded = load_degraded(&h.paths);
        assert_eq!(loaded.secrets().keys().count(), 0, "{text:?}");
        assert_eq!(
            loaded.warnings().len(),
            1,
            "{text:?}: {:?}",
            loaded.warnings()
        );
        assert!(
            !loaded.warnings()[0].contains(FAKE_KEY)
                && !loaded.warnings()[0].contains("0123456789"),
            "el aviso lleva la clave: {}",
            loaded.warnings()[0]
        );
        assert!(!loaded.warnings()[0].is_empty());
    }
}

#[test]
fn a_missing_secrets_file_also_degrades_with_its_own_warning() {
    let h = home();
    write(&h.paths.config_file, GOOD_CONFIG, 0o644);
    let loaded = load_degraded(&h.paths);
    assert!(!loaded.router().status().is_empty());
    assert_eq!(loaded.secrets().keys().count(), 0);
    assert_eq!(loaded.warnings().len(), 1, "{:?}", loaded.warnings());
}

#[test]
fn a_bad_config_degrades_to_an_empty_router_and_the_default_voice() {
    let h = home();
    // Una clave real entre un TOML roto: ni el aviso ni nada la lleva.
    write(
        &h.paths.config_file,
        &format!("[[providers\nkind = \"{FAKE_KEY}\"\n"),
        0o644,
    );
    write(
        &h.paths.secrets_file,
        &format!("groq = \"{FAKE_KEY}\"\n"),
        0o600,
    );
    let loaded = load_degraded(&h.paths);
    assert!(loaded.router().status().is_empty());
    assert_eq!(loaded.warnings().len(), 1, "{:?}", loaded.warnings());
    assert!(!loaded.warnings()[0].contains(FAKE_KEY));
    // Los secretos sí cargaron: el filtro del registro los sigue conociendo.
    assert_eq!(loaded.secrets().keys().count(), 1);
    assert!(loaded.router().status().is_empty(), "enrutador vacío");
    assert_eq!(loaded.voice(), VoiceConfig::default());
}

#[test]
fn a_missing_config_and_missing_secrets_leave_two_warnings_and_the_daemon_still_starts() {
    let h = home();
    let loaded = load_degraded(&h.paths);
    assert!(loaded.router().status().is_empty());
    assert_eq!(loaded.secrets().keys().count(), 0);
    assert_eq!(loaded.warnings().len(), 2, "{:?}", loaded.warnings());
    assert!(loaded.router().status().is_empty());
}

#[test]
fn a_good_config_keeps_its_own_voice_section() {
    let h = home();
    write(
        &h.paths.config_file,
        &format!("{GOOD_CONFIG}\n[voice]\nstt = \"local\"\n"),
        0o644,
    );
    write(
        &h.paths.secrets_file,
        &format!("groq = \"{FAKE_KEY}\"\n"),
        0o600,
    );
    let loaded = load_degraded(&h.paths);
    assert_ne!(loaded.voice(), VoiceConfig::default());
    assert_eq!(loaded.voice().stt, SttChoice::Local);
}

#[test]
fn a_bad_config_line_that_carries_the_key_never_leaks_it() {
    // G2 M6 (a): la clave falsa en la misma línea que falla.
    let bad = [
        format!("[[providers]]\nkind = \"{FAKE_KEY}\"\nmodel = \"m\"\n"),
        format!("[[providers]]\nkind = \"groq\"\nmodel = \"m\"\n{FAKE_KEY} = \"x\"\n"),
        format!("[[providers]]\nkind = \"groq\"\nmodel = {FAKE_KEY}\n"),
    ];
    for text in bad {
        let h = home();
        write(&h.paths.config_file, &text, 0o644);
        write(
            &h.paths.secrets_file,
            &format!("groq = \"{FAKE_KEY}\"\n"),
            0o600,
        );
        let loaded = load_degraded(&h.paths);
        assert!(loaded.router().status().is_empty(), "{text:?}");
        assert_eq!(
            loaded.warnings().len(),
            1,
            "{text:?}: {:?}",
            loaded.warnings()
        );
        let warning = &loaded.warnings()[0];
        assert!(
            !warning.contains(FAKE_KEY) && !warning.contains("0123456789"),
            "el aviso lleva la clave: {warning}"
        );
    }
}

#[test]
fn push_warnings_brings_the_load_failures_to_the_store_config_first() {
    // G2 A2: el camino de `serve`, de `load_degraded` al `watch` de la isla.
    let h = home();
    write(&h.paths.config_file, "[[providers\n", 0o644);
    write(
        &h.paths.secrets_file,
        &format!("groq = \"{FAKE_KEY}\"\n"),
        0o644,
    );
    let loaded = load_degraded(&h.paths);
    let store = AlertStore::new();
    let rx = store.watch();
    loaded.push_warnings(&store);
    let got = rx.borrow().clone();
    assert_eq!(got.len(), 2, "{got:?}");
    assert!(got.iter().all(|(_, level, _)| *level == Level::Warn));
    assert!(got[0].2.contains("config.toml"), "{got:?}");
    assert!(got[1].2.contains("permisos inseguros"), "{got:?}");
    assert!(got.iter().all(|(_, _, t)| !t.contains(FAKE_KEY)));
}

#[test]
fn push_warnings_without_failures_pushes_nothing() {
    let h = home();
    write(&h.paths.config_file, GOOD_CONFIG, 0o644);
    write(
        &h.paths.secrets_file,
        &format!("groq = \"{FAKE_KEY}\"\n"),
        0o600,
    );
    let store = AlertStore::new();
    load_degraded(&h.paths).push_warnings(&store);
    assert!(rows(&store).is_empty());
}

// ---- el aviso de la voz (F3.6, O-10) ----

/// Lanza `run_branch` con un controlador que ya falló y espera a que quede inerte.
async fn fail_voice(error: VoiceError) -> (std::sync::Arc<AlertStore>, std::sync::Arc<VoiceLink>) {
    let (store, link) = (AlertStore::new(), VoiceLink::new());
    let stopped = CancellationToken::new();
    let branch = tokio::spawn(run_branch(
        Err(error),
        stopped.clone(),
        link.clone(),
        store.clone(),
    ));
    tokio::time::timeout(Duration::from_secs(5), stopped.cancelled())
        .await
        .expect("la rama no quedó inerte");
    assert!(!branch.is_finished(), "la rama no termina nunca");
    branch.abort();
    (store, link)
}

#[tokio::test]
async fn a_voice_that_did_not_start_pushes_a_warn_with_a_capital_letter() {
    let (store, link) = fail_voice(VoiceError::Missing(HELPER)).await;
    let got = rows(&store);
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0].1, Level::Warn);
    assert_eq!(got[0].2, format!("La voz no arrancó: falta {HELPER}"));
    // Sigue publicando `voice_off` (F4-U11).
    assert_eq!(*link.state().borrow(), VoiceState::Off);
}

#[tokio::test]
async fn other_voice_errors_also_warn_with_their_own_display() {
    let (store, _link) = fail_voice(VoiceError::Audio(std::io::Error::other("sin hilos"))).await;
    assert_eq!(
        texts(&store),
        ["La voz no arrancó: no se pudo lanzar el hilo de audio: sin hilos"]
    );
}

#[tokio::test]
async fn a_missing_wake_dir_is_not_silenced_only_the_missing_detector_is() {
    // O-10: sin el detector no hay nada que avisar; con la carpeta mal puesta, sí.
    let (store, link) = fail_voice(VoiceError::Missing(DETECTOR)).await;
    assert!(rows(&store).is_empty(), "{:?}", rows(&store));
    assert_eq!(*link.state().borrow(), VoiceState::Off, "voice_off igual");

    let (store, _link) = fail_voice(VoiceError::Missing(WAKE_DIR)).await;
    assert_eq!(rows(&store).len(), 1);
}
