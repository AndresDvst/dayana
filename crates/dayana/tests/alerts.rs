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

// =====================================================================================
// F5-U03 (RF-08.13, RF-08.11, D-8): UPower, disco y recordatorios. Sin bus, sin disco real.
//
// CONTRATO que fijan estas pruebas (para `gan-generator`), todo en `dayana::alerts`:
// - `BatteryWatch` (pura; `Default` + `new()`):
//   `update(&mut self, on_battery: bool, percentage: f64) -> Vec<(Level, String)>`. `percentage`
//   viene de UPower (0..100); en el texto se redondea al entero (`NN`).
//   - El PRIMER `update` solo fija el estado: no cuenta como «se desconectó». Si ese primero ya
//     está en batería y por debajo del 30 %, avisa del 30 %.
//   - `on_battery` de false a true: `(Level::Info, "Se desconectó el cargador (NN %)")`.
//   - En batería y por debajo del 30 %: `(Level::Warn, "Batería al NN %")`, UNA vez por descarga;
//     se rearma al pasar `on_battery` a false. Enchufar no avisa.
//   - Sin cambios, vacío.
// - `DiskSample { path: String, fsid: u64, percent: u8 }` (`Debug`, `Clone`, `PartialEq`, `Eq`):
//   una medida de `/home` o `/`; `fsid` es el `f_fsid` de statvfs. Quien llama pasa `/home` ANTES
//   que `/`.
// - `DiskWatch` (pura; `Default` + `new()`):
//   `update(&mut self, samples: &[DiskSample]) -> Vec<(Level, String)>`.
//   - Cuenta una sola vez cada `fsid` (la primera muestra, o sea `/home`).
//   - Avisa al llegar a `percent >= 90`: `(Level::Warn, "Disco al NN % en <ruta>")`.
//     Se rearma al bajar de 85 (entre 85 y 89 conserva el estado). Una vez por subida.
// - `disk_percent(blocks: u64, bfree: u64, bavail: u64) -> u8`, pura: como `df`,
//   `ceil(100 * (blocks - bfree) / ((blocks - bfree) + bavail))`; `0` si el denominador es 0.
//   (El envoltorio de `rustix::fs::statvfs` que la usa no se prueba aquí: toca el disco real.)
// - `remind_due(db: &Db, alerts: &AlertStore, now_utc: &str) -> Result<(), DbError>`: llama a
//   `db.take_due_reminders(now_utc)` y empuja `(Level::Info, "Recordatorio: " + clip(título))`
//   por cada fila. Si la BD falla, devuelve el error y no empuja nada.
// - `run_tick(db: &Db, alerts: &AlertStore, on_tick: impl FnMut(u64)) -> Infallible` (async):
//   `interval(60 s)` con `MissedTickBehavior::Skip`; el primer tic va al arrancar. En cada tic:
//   `remind_due` con la hora UTC de ahora (el error solo se registra con `warn!`) y después
//   `on_tick(n)`, con `n` = 0 en el primer tic y +1 en cada uno (U04 hace «cada 10» con `n % 10`
//   y U05b «cada 15»; `n` es el contador que expone el contrato).
// - `battery_branch(conn: zbus::Result<zbus::Connection>, alerts: Arc<AlertStore>) -> Infallible`
//   (async): `main` le pasa `Connection::system().await`. Con `Err`, o sin UPower o sin batería:
//   `info!` y pendiente para siempre, sin avisos. Conexión viva, proxies con `receive_*_changed`.
// - `main.rs`: las dos ramas en el `select!`.
// =====================================================================================

mod u03 {
    use std::cell::{Cell, RefCell};
    use std::sync::Arc;
    use std::time::Duration;

    use dayana::alerts::{
        AlertStore, BatteryWatch, DiskSample, DiskWatch, Level, battery_branch, clip, disk_percent,
        from_statvfs, remind_due, run_tick,
    };
    use dayana_common::db::{Db, NewNote, NoteSource};
    use tempfile::TempDir;

    // ---- BatteryWatch ----

    fn low(out: &[(Level, String)]) -> usize {
        out.iter()
            .filter(|(_, t)| t.starts_with("Batería al"))
            .count()
    }

    #[test]
    fn unplugging_warns_once_with_the_percentage() {
        let mut w = BatteryWatch::new();
        assert!(w.update(false, 80.0).is_empty());
        let out = w.update(true, 80.0);
        assert_eq!(
            out,
            vec![(Level::Info, "Se desconectó el cargador (80 %)".to_string())]
        );
        assert!(w.update(true, 79.0).is_empty(), "sin cambios, nada");
    }

    #[test]
    fn the_first_observation_on_battery_is_not_an_unplug() {
        let mut w = BatteryWatch::new();
        assert!(w.update(true, 80.0).is_empty());
    }

    #[test]
    fn crossing_30_percent_warns_once_per_discharge() {
        let mut w = BatteryWatch::new();
        assert!(w.update(true, 31.0).is_empty());
        assert_eq!(
            w.update(true, 29.0),
            vec![(Level::Warn, "Batería al 29 %".to_string())]
        );
        assert!(w.update(true, 28.0).is_empty(), "una sola vez");
    }

    #[test]
    fn plugging_in_rearms_the_low_warning() {
        let mut w = BatteryWatch::new();
        w.update(true, 31.0);
        assert_eq!(low(&w.update(true, 29.0)), 1);
        assert!(w.update(false, 29.0).is_empty(), "enchufar no avisa");
        w.update(true, 31.0);
        assert_eq!(low(&w.update(true, 29.0)), 1, "otra descarga, otro aviso");
    }

    #[test]
    fn starting_at_25_on_battery_warns_once() {
        let mut w = BatteryWatch::new();
        assert_eq!(
            w.update(true, 25.0),
            vec![(Level::Warn, "Batería al 25 %".to_string())]
        );
        assert!(w.update(true, 24.0).is_empty());
    }

    #[test]
    fn unplugging_below_30_gives_both_alerts() {
        let mut w = BatteryWatch::new();
        assert!(w.update(false, 25.0).is_empty());
        assert_eq!(
            w.update(true, 25.0),
            vec![
                (Level::Info, "Se desconectó el cargador (25 %)".to_string()),
                (Level::Warn, "Batería al 25 %".to_string()),
            ]
        );
    }

    #[test]
    fn the_battery_text_rounds_down() {
        let mut w = BatteryWatch::new();
        w.update(false, 80.0);
        assert_eq!(
            w.update(true, 29.6),
            vec![
                (Level::Info, "Se desconectó el cargador (29 %)".to_string()),
                (Level::Warn, "Batería al 29 %".to_string()),
            ]
        );
    }

    #[test]
    fn exactly_30_percent_is_not_low() {
        let mut w = BatteryWatch::new();
        assert!(w.update(true, 30.0).is_empty());
        assert_eq!(low(&w.update(true, 29.9)), 1);
    }

    #[test]
    fn a_non_finite_percentage_is_ignored_and_others_are_clamped() {
        let mut w = BatteryWatch::new();
        w.update(false, 80.0);
        assert!(w.update(true, f64::NAN).is_empty(), "NaN no cuenta");
        assert!(w.update(true, f64::INFINITY).is_empty());
        // El NaN no fijó el estado: desenchufar aún avisa.
        assert_eq!(
            w.update(true, 150.0),
            vec![(Level::Info, "Se desconectó el cargador (100 %)".to_string())]
        );
        assert_eq!(
            w.update(true, -5.0),
            vec![(Level::Warn, "Batería al 0 %".to_string())]
        );
    }

    #[test]
    fn starting_at_25_on_mains_does_not_warn() {
        let mut w = BatteryWatch::new();
        assert!(w.update(false, 25.0).is_empty());
        assert!(w.update(false, 24.0).is_empty());
    }

    // ---- DiskWatch ----

    fn sample(path: &str, fsid: u64, percent: u8) -> DiskSample {
        DiskSample {
            path: path.to_string(),
            fsid,
            blocks: 1000,
            percent,
        }
    }

    #[test]
    fn exactly_85_does_not_rearm() {
        let mut w = DiskWatch::new();
        assert_eq!(w.update(&[sample("/home", 1, 90)]).len(), 1);
        assert!(w.update(&[sample("/home", 1, 85)]).is_empty());
        assert!(
            w.update(&[sample("/home", 1, 90)]).is_empty(),
            "85 no rearma"
        );
    }

    #[test]
    fn rearming_one_filesystem_does_not_rearm_another() {
        let mut w = DiskWatch::new();
        assert_eq!(
            w.update(&[sample("/home", 1, 95), sample("/", 2, 95)])
                .len(),
            2
        );
        assert!(
            w.update(&[sample("/home", 1, 80), sample("/", 2, 95)])
                .is_empty()
        );
        assert_eq!(
            w.update(&[sample("/home", 1, 95), sample("/", 2, 95)]),
            vec![(Level::Warn, "Disco al 95 % en /home".to_string())],
            "solo /home se rearmó"
        );
    }

    #[test]
    fn fsid_zero_on_two_filesystems_is_told_apart_by_size() {
        let mut w = DiskWatch::new();
        let mut other = sample("/", 0, 92);
        other.blocks = 5000;
        assert_eq!(w.update(&[sample("/home", 0, 92), other]).len(), 2);
    }

    #[test]
    fn from_statvfs_keeps_each_field_in_its_place() {
        // (blocks, bfree, bavail) -> percent
        for (blocks, bfree, bavail, percent) in [
            (1000, 200, 150, 85),
            (100, 10, 10, 90),
            (1000, 300, 100, 88),
            (0, 0, 0, 0),
        ] {
            assert_eq!(
                from_statvfs("/home", 7, blocks, bfree, bavail),
                DiskSample {
                    path: "/home".to_string(),
                    fsid: 7,
                    blocks,
                    percent,
                },
                "blocks={blocks} bfree={bfree} bavail={bavail}"
            );
        }
    }

    #[test]
    fn disk_warns_when_it_reaches_90_and_only_once() {
        let mut w = DiskWatch::new();
        assert!(w.update(&[sample("/home", 1, 89)]).is_empty());
        assert_eq!(
            w.update(&[sample("/home", 1, 90)]),
            vec![(Level::Warn, "Disco al 90 % en /home".to_string())]
        );
        assert!(w.update(&[sample("/home", 1, 95)]).is_empty());
    }

    #[test]
    fn disk_rearms_below_85_and_not_before() {
        let mut w = DiskWatch::new();
        assert_eq!(w.update(&[sample("/home", 1, 91)]).len(), 1);
        assert!(w.update(&[sample("/home", 1, 86)]).is_empty());
        assert!(
            w.update(&[sample("/home", 1, 91)]).is_empty(),
            "entre 85 y 89 sigue sin rearmar"
        );
        assert!(w.update(&[sample("/home", 1, 84)]).is_empty());
        assert_eq!(w.update(&[sample("/home", 1, 91)]).len(), 1, "rearmado");
    }

    #[test]
    fn the_same_fsid_counts_once_under_home() {
        let mut w = DiskWatch::new();
        let out = w.update(&[sample("/home", 7, 93), sample("/", 7, 93)]);
        assert_eq!(
            out,
            vec![(Level::Warn, "Disco al 93 % en /home".to_string())]
        );
    }

    #[test]
    fn different_filesystems_warn_separately() {
        let mut w = DiskWatch::new();
        let out = w.update(&[sample("/home", 1, 92), sample("/", 2, 91)]);
        assert_eq!(out.len(), 2);
    }

    #[test]
    fn disk_percent_is_computed_like_df() {
        // usado = 800, disponible = 150: 800 / 950 = 84,2 % -> df redondea hacia arriba: 85.
        assert_eq!(disk_percent(1000, 200, 150), 85);
        // Exacto: usado 90, disponible 10 -> 90.
        assert_eq!(disk_percent(100, 10, 10), 90);
        // Los bloques reservados (bfree > bavail) no cuentan como libres para el usuario.
        assert_eq!(disk_percent(1000, 300, 100), 88); // 700 / 800 = 87,5 -> 88
        assert_eq!(disk_percent(0, 0, 0), 0, "sin división por cero");
        assert_eq!(disk_percent(100, 100, 100), 0);
    }

    // ---- recordatorios ----

    fn db_with(title: &str) -> (TempDir, Db) {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = Db::open(&dir.path().join("dayana.db")).expect("abrir");
        db.insert_note(&NewNote {
            created_at: "2026-11-04 10:00",
            title,
            body: "",
            remind_local: Some("2020-06-15 12:00"),
            source: NoteSource::Voice,
            about_user: false,
        })
        .expect("insert_note");
        (dir, db)
    }

    fn add(db: &Db, title: &str) {
        db.insert_note(&NewNote {
            created_at: "2026-11-04 10:00",
            title,
            body: "",
            remind_local: Some("2020-06-15 12:00"),
            source: NoteSource::Voice,
            about_user: false,
        })
        .expect("insert_note");
    }

    fn raw(dir: &TempDir) -> rusqlite::Connection {
        rusqlite::Connection::open(dir.path().join("dayana.db")).expect("conexión cruda")
    }

    fn texts_of(store: &AlertStore) -> Vec<(Level, String)> {
        store
            .snapshot()
            .into_iter()
            .map(|(_, l, t)| (l, t))
            .collect()
    }

    #[test]
    fn a_due_reminder_becomes_an_info_alert() {
        let (_d, db) = db_with("Llamar a Dayana");
        let store = AlertStore::new();
        remind_due(&db, &store, "2031-01-01T00:00:00Z").expect("remind_due");
        assert_eq!(
            texts_of(&store),
            vec![(Level::Info, "Recordatorio: Llamar a Dayana".to_string())]
        );
        remind_due(&db, &store, "2031-01-01T00:00:00Z").expect("remind_due 2");
        assert_eq!(store.snapshot().len(), 1, "ya avisado, no se repite");
    }

    #[test]
    fn a_reminder_not_yet_due_pushes_nothing() {
        let (_d, db) = db_with("Futuro");
        let store = AlertStore::new();
        remind_due(&db, &store, "2019-01-01T00:00:00Z").expect("remind_due");
        assert!(store.snapshot().is_empty());
    }

    #[test]
    fn the_reminder_title_is_clipped_to_80() {
        let long = "x".repeat(200);
        let (_d, db) = db_with(&long);
        let store = AlertStore::new();
        remind_due(&db, &store, "2031-01-01T00:00:00Z").expect("remind_due");
        let got = texts_of(&store);
        assert_eq!(got[0].1, format!("Recordatorio: {}", clip(&long)));
        assert_eq!(clip(&long).chars().count(), 80);
    }

    #[test]
    fn several_due_reminders_become_one_alert() {
        let (_d, db) = db_with("a");
        add(&db, "b");
        add(&db, "c");
        let store = AlertStore::new();
        remind_due(&db, &store, "2031-01-01T00:00:00Z").expect("remind_due");
        assert_eq!(
            texts_of(&store),
            vec![(Level::Info, "Recordatorios: a, b, c".to_string())]
        );
    }

    #[test]
    fn more_than_three_due_reminders_are_counted() {
        let (_d, db) = db_with("a");
        for t in ["b", "c", "d", "e", "f", "g"] {
            add(&db, t);
        }
        let store = AlertStore::new();
        // Cinco avisos previos: el de los recordatorios no debe echarlos a todos.
        for i in 0..4 {
            store.push(Level::Warn, &format!("otro {i}"));
        }
        remind_due(&db, &store, "2031-01-01T00:00:00Z").expect("remind_due");
        let got = texts_of(&store);
        assert_eq!(got.len(), 5);
        assert_eq!(
            got[4],
            (Level::Info, "Recordatorios: a, b, c (+4)".to_string())
        );
    }

    #[test]
    fn two_due_reminders_with_the_same_title_are_both_named() {
        let (_d, db) = db_with("Llamar");
        add(&db, "Llamar");
        let store = AlertStore::new();
        remind_due(&db, &store, "2031-01-01T00:00:00Z").expect("remind_due");
        assert_eq!(
            texts_of(&store),
            vec![(Level::Info, "Recordatorios: Llamar, Llamar".to_string())]
        );
    }

    #[test]
    fn the_names_of_several_reminders_are_clipped_to_80() {
        let long = "x".repeat(200);
        let (_d, db) = db_with(&long);
        add(&db, "b");
        let store = AlertStore::new();
        remind_due(&db, &store, "2031-01-01T00:00:00Z").expect("remind_due");
        let got = texts_of(&store);
        let named = format!("{long}, b");
        assert_eq!(got[0].1, format!("Recordatorios: {}", clip(&named)));
        assert_eq!(clip(&named).chars().count(), 80);
    }

    #[test]
    fn a_title_with_a_newline_or_multibyte_is_clipped_by_characters() {
        let (_d, db) = db_with("Café\ncon Ñandú");
        let store = AlertStore::new();
        remind_due(&db, &store, "2031-01-01T00:00:00Z").expect("remind_due");
        assert_eq!(texts_of(&store)[0].1, "Recordatorio: Cafécon Ñandú");

        let long = "ñ".repeat(200);
        let (_d2, db2) = db_with(&long);
        let store2 = AlertStore::new();
        remind_due(&db2, &store2, "2031-01-01T00:00:00Z").expect("remind_due");
        assert_eq!(
            texts_of(&store2)[0].1,
            format!("Recordatorio: {}…", "ñ".repeat(79)),
            "80 caracteres, no 80 bytes"
        );
    }

    #[test]
    fn remind_due_with_a_busy_database_is_an_error_and_pushes_nothing() {
        let (d, db) = db_with("Llamar");
        let other = raw(&d);
        other
            .execute_batch("BEGIN IMMEDIATE")
            .expect("BEGIN IMMEDIATE");
        let store = AlertStore::new();
        let err = remind_due(&db, &store, "2031-01-01T00:00:00Z").expect_err("Busy");
        assert!(err.is_busy(), "se esperaba Busy, llegó {err:?}");
        assert!(store.snapshot().is_empty());
    }

    // ---- run_tick (reloj parado) ----

    const MS: Duration = Duration::from_millis(1);

    #[tokio::test(start_paused = true)]
    async fn the_first_tick_runs_at_startup_and_serves_overdue_reminders() {
        let (_d, db) = db_with("Vencido con el demonio apagado");
        let store = AlertStore::new();
        let ticks = RefCell::new(Vec::new());
        let fut = run_tick(&db, &store, |n| ticks.borrow_mut().push(n));
        tokio::pin!(fut);

        // 1 ms de reloj parado: solo cabe el tic de arranque, no el de 60 s.
        assert!(tokio::time::timeout(MS, fut.as_mut()).await.is_err());
        assert_eq!(*ticks.borrow(), vec![0]);
        assert_eq!(
            texts_of(&store),
            vec![(
                Level::Info,
                "Recordatorio: Vencido con el demonio apagado".to_string()
            )]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn the_tick_counter_grows_by_one_every_60_seconds() {
        let (_d, db) = db_with("x");
        let store = AlertStore::new();
        let ticks = RefCell::new(Vec::new());
        let fut = run_tick(&db, &store, |n| ticks.borrow_mut().push(n));
        tokio::pin!(fut);

        assert!(
            tokio::time::timeout(Duration::from_secs(130), fut.as_mut())
                .await
                .is_err()
        );
        assert_eq!(*ticks.borrow(), vec![0, 1, 2], "a los 0, 60 y 120 s");
    }

    #[tokio::test(start_paused = true)]
    async fn missed_ticks_are_skipped_not_replayed() {
        let (_d, db) = db_with("x");
        let store = AlertStore::new();
        let ticks = RefCell::new(Vec::new());
        let fut = run_tick(&db, &store, |n| ticks.borrow_mut().push(n));
        tokio::pin!(fut);

        assert!(tokio::time::timeout(MS, fut.as_mut()).await.is_err());
        // El demonio "se queda dormido" 200 s (tres tics perdidos): con `Skip` llega UNO, no tres.
        tokio::time::advance(Duration::from_secs(200)).await;
        assert!(tokio::time::timeout(MS, fut.as_mut()).await.is_err());
        assert_eq!(*ticks.borrow(), vec![0, 1]);
        // `Skip` vuelve a la rejilla de 60 s (el 240); `Delay` iría al 260.
        assert!(
            tokio::time::timeout(Duration::from_secs(45), fut.as_mut())
                .await
                .is_err()
        );
        assert_eq!(*ticks.borrow(), vec![0, 1, 2]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_busy_database_skips_the_reminder_but_not_the_tick() {
        let (d, db) = db_with("Llamar");
        let other = raw(&d);
        other
            .execute_batch("BEGIN IMMEDIATE")
            .expect("BEGIN IMMEDIATE");
        let store = AlertStore::new();
        let ticks = RefCell::new(Vec::new());
        let fut = run_tick(&db, &store, |n| ticks.borrow_mut().push(n));
        tokio::pin!(fut);

        assert!(tokio::time::timeout(MS, fut.as_mut()).await.is_err());
        assert_eq!(*ticks.borrow(), vec![0], "on_tick se llama igual");
        assert!(store.snapshot().is_empty());

        other.execute_batch("ROLLBACK").expect("ROLLBACK");
        assert!(
            tokio::time::timeout(Duration::from_secs(61), fut.as_mut())
                .await
                .is_err()
        );
        assert_eq!(*ticks.borrow(), vec![0, 1]);
        assert_eq!(
            texts_of(&store),
            vec![(Level::Info, "Recordatorio: Llamar".to_string())]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_database_failing_five_ticks_in_a_row_warns_once() {
        let (d, db) = db_with("x");
        raw(&d)
            .execute_batch("DROP TABLE notes")
            .expect("DROP TABLE");
        let store = AlertStore::new();
        let ticks = RefCell::new(Vec::new());
        let fut = run_tick(&db, &store, |n| ticks.borrow_mut().push(n));
        tokio::pin!(fut);

        // Tics a los 0, 60, 120 y 180 s: cuatro fallos, sin aviso.
        assert!(
            tokio::time::timeout(Duration::from_secs(181), fut.as_mut())
                .await
                .is_err()
        );
        assert!(store.snapshot().is_empty());
        assert_eq!(
            *ticks.borrow(),
            vec![0, 1, 2, 3],
            "on_tick también con la BD fallando"
        );
        // El quinto (240 s) avisa; los siguientes no repiten.
        assert!(
            tokio::time::timeout(Duration::from_secs(300), fut.as_mut())
                .await
                .is_err()
        );
        let got = texts_of(&store);
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0].0, Level::Warn);
        assert!(got[0].1.starts_with("No pude leer los recordatorios: "));
        assert_eq!(
            *ticks.borrow(),
            (0..9).collect::<Vec<u64>>(),
            "uno por tic, hasta los 480 s"
        );
    }

    // ---- battery_branch ----

    #[tokio::test(start_paused = true)]
    async fn battery_branch_with_a_connection_error_never_ends_and_pushes_nothing() {
        let store = AlertStore::new();
        let branch = battery_branch(
            || async { Err(zbus::Error::Failure("sin bus del sistema".into())) },
            Arc::clone(&store),
        );
        let ended = tokio::time::timeout(Duration::from_secs(3600), branch).await;
        assert!(ended.is_err(), "la rama no debe terminar nunca");
        assert!(store.snapshot().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn battery_branch_retries_after_30_s_then_60_s_then_every_5_min() {
        let store = AlertStore::new();
        let tries = Cell::new(0u32);
        let branch = battery_branch(
            || {
                tries.set(tries.get() + 1);
                async { Err(zbus::Error::Failure("sin bus del sistema".into())) }
            },
            Arc::clone(&store),
        );
        tokio::pin!(branch);

        // (cuánto avanzar, intentos esperados a esa hora): 0 s, 29 s, 30 s, 90 s, 390 s y 690 s.
        for (step, expected, why) in [
            (MS, 1, "al arrancar"),
            (Duration::from_secs(29), 1, "antes de 30 s no reintenta"),
            (Duration::from_secs(1), 2, "a los 30 s"),
            (Duration::from_secs(60), 3, "60 s después"),
            (Duration::from_secs(300), 4, "5 min después"),
            (Duration::from_secs(300), 5, "y cada 5 min"),
        ] {
            assert!(
                tokio::time::timeout(step, branch.as_mut()).await.is_err(),
                "no termina"
            );
            assert_eq!(tries.get(), expected, "{why}");
        }
        assert!(store.snapshot().is_empty());
    }
}

// ---- F5-U03b: avisos hablados (CC-07.4, D-24, §0.2 punto 6) ----
//
// CONTRATO: `AlertStore::with_announcer(tx: tokio::sync::mpsc::Sender<String>) -> Arc<AlertStore>`.
// Cada `push` que INSERTA hace `tx.try_send(texto_limpio)` (el texto ya saneado y recortado, el
// mismo que se guarda). Lo que `push` no inserta (repetido) no se anuncia. Si el canal está lleno o
// cerrado, `debug!` y el aviso solo se ve: `push` nunca espera ni falla. `new()` no anuncia nada.

#[test]
fn with_announcer_sends_the_stored_text_of_each_new_alert() {
    let (tx, mut rx) = tokio::sync::mpsc::channel(4);
    let store = AlertStore::with_announcer(tx);
    store.push(Level::Warn, "Batería\nal 20 %");
    store.push(Level::Warn, "Batería\nal 20 %"); // repetido: ni se guarda ni se dice
    store.push(Level::Info, "Recordatorio: pan");
    assert_eq!(rx.try_recv().ok().as_deref(), Some("Batería al 20 %"));
    assert_eq!(rx.try_recv().ok().as_deref(), Some("Recordatorio: pan"));
    assert!(rx.try_recv().is_err(), "el repetido no se anuncia");
    assert_eq!(store.snapshot().len(), 2);
}

#[test]
fn a_full_announce_channel_never_blocks_push_and_the_alert_is_still_stored() {
    let (tx, mut rx) = tokio::sync::mpsc::channel(4);
    let store = AlertStore::with_announcer(tx);
    // Nadie lee el canal: el quinto y el sexto no caben. Si `push` esperara, la prueba colgaría
    // (no hay runtime: `try_send` es lo único que sirve).
    for n in 0..6 {
        store.push(Level::Info, &format!("aviso {n}"));
    }
    let stored: Vec<String> = store.snapshot().into_iter().map(|(_, _, t)| t).collect();
    assert_eq!(
        stored.last().map(String::as_str),
        Some("aviso 5"),
        "el que no cupo se ve"
    );
    let mut said = Vec::new();
    while let Ok(t) = rx.try_recv() {
        said.push(t);
    }
    assert_eq!(said, ["aviso 0", "aviso 1", "aviso 2", "aviso 3"]);
}

#[test]
fn a_closed_announce_channel_does_not_stop_the_alerts() {
    let (tx, rx) = tokio::sync::mpsc::channel(4);
    drop(rx);
    let store = AlertStore::with_announcer(tx);
    store.push(Level::Warn, "sin oyente");
    assert_eq!(store.snapshot().len(), 1);
}

#[test]
fn a_store_without_announcer_says_nothing() {
    let store = AlertStore::new();
    store.push(Level::Warn, "solo se ve");
    assert_eq!(store.snapshot().len(), 1);
}

#[test]
fn startup_alerts_are_only_shown_and_later_ones_are_said() {
    // A1 de la G2: los avisos del arranque son técnicos y llevan rutas; no se dicen en voz alta.
    // Seis: más de los que caben en el canal, para que ninguno quede de los que no se vaciaron.
    let (store, mut rx) = dayana::alerts::announcing_store(|a| {
        for n in 0..6 {
            a.push(
                Level::Warn,
                &format!("arranque degradado {n}: /ruta/config.toml"),
            );
        }
    });
    assert!(rx.try_recv().is_err(), "lo del arranque no se dice");
    assert_eq!(store.snapshot().len(), 5, "pero se ve (tope del almacén)");
    store.push(Level::Warn, "Se desconectó el cargador");
    assert_eq!(
        rx.try_recv().ok().as_deref(),
        Some("Se desconectó el cargador")
    );
}
