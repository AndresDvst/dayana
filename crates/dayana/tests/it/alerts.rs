#![cfg(target_os = "linux")]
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
//!     - `push(&self, level: Level, text: &str)`: añade al final; con 5 dentro, sale uno (A2).
//!       SIEMPRE limpia: `\n`/`\r` pasan a espacio y lo que cumple `is_unsafe_char` se quita; después
//!       recorta a 300 caracteres EN TOTAL (`cut_chars`: el último pasa a ser «…»; G2 M2, desvío del
//!       200 del plan). Si ya hay una fila con el mismo nivel y texto, se quita y vuelve al final
//!       con un id nuevo (A1 del cierre de F5). Lleno, sale el Info más viejo (A2). Los
//!       ids empiezan en 1, crecen de uno en uno y nunca se repiten mientras vive el proceso, ni
//!       tras un `dismiss`. El 0 no se da nunca (la isla rechaza el id 0).
//!     - `dismiss(&self, id: u64) -> bool`: `true` si existía (y lo quita); `false` si no.
//!     - `watch(&self) -> watch::Receiver<Vec<Alert>>` y `snapshot(&self) -> Vec<Alert>`, con
//!       `Alert { id, level, text }` (TD M1 del cierre de F5) del más viejo al más nuevo. El nivel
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
use dayana::daemon::{GCAL_PARTIAL, VoiceLink, VoiceState, load_degraded};
use dayana::providers::{DisableReason, SlotState, SlotStatus};
use dayana::voice::start::{DETECTOR, HELPER, WAKE_DIR};
use dayana::voice::{VoiceError, run_branch};
use dayana_common::config::{ProviderKind, SttChoice, VoiceConfig};
use dayana_common::island::IslandPosition;
use dayana_common::paths::Paths;
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;

type Row = Alert;

fn rows(store: &AlertStore) -> Vec<Row> {
    store.watch().borrow().clone()
}

fn ids(store: &AlertStore) -> Vec<u64> {
    rows(store).into_iter().map(|a| a.id).collect()
}

fn texts(store: &AlertStore) -> Vec<String> {
    rows(store).into_iter().map(|a| a.text).collect()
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
    const MODEL_JS: &str =
        include_str!("../../../../extension/dayana@andresdvst.github.io/model.js");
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
    assert_eq!(
        (got[0].level.as_str(), got[0].text.as_str()),
        ("info", "uno")
    );
    assert_eq!(
        (got[1].level.as_str(), got[1].text.as_str()),
        ("warn", "dos")
    );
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

/// A1 del cierre de F5: un aviso repetido no se descarta en silencio. Se quita y vuelve al final
/// con un id nuevo (se publica y se dice otra vez), sin ocupar dos huecos: una clave que vuelve a
/// fallar no echa el aviso de «config.toml inválido» (G2 M1).
#[test]
fn a_repeated_alert_goes_back_to_the_end_with_a_new_id_and_takes_one_slot() {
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
    assert_eq!(ids(&store), [1, 7]);
    let mut rx = store.watch();
    rx.mark_unchanged();
    store.push(Level::Warn, "config.toml inválido");
    assert!(rx.has_changed().expect("watch"), "el repetido se publica");
    assert_eq!(ids(&store), [7, 8], "al final y con un id nuevo");
    // Otro nivel con el mismo texto es otro aviso.
    store.push(Level::Info, "config.toml inválido");
    assert_eq!(rows(&store).len(), 3);
}

/// A2 del cierre de F5: lleno, sale primero el Info más viejo; un Warn sobrevive a cinco Info.
#[test]
fn a_warn_survives_five_infos_and_the_oldest_info_goes_first() {
    let store = AlertStore::new();
    store.push(Level::Warn, "Batería al 20 %");
    for n in 1..=5 {
        store.push(Level::Info, &format!("info {n}"));
    }
    assert_eq!(
        texts(&store),
        ["Batería al 20 %", "info 2", "info 3", "info 4", "info 5"]
    );
    // Todos Warn: sale el Warn más viejo.
    let warns = AlertStore::new();
    for n in 1..=6 {
        warns.push(Level::Warn, &format!("warn {n}"));
    }
    assert_eq!(
        texts(&warns),
        ["warn 2", "warn 3", "warn 4", "warn 5", "warn 6"]
    );
}

/// M-SF: con la lista llena de Warn, un Info que llega se descarta con su `warn!` y los Warn se
/// quedan; tampoco se anuncia.
#[test]
fn an_info_never_pushes_out_a_warn_it_is_dropped_with_a_warn_log() {
    let (log, _guard) = capture_log();
    let (tx, mut said) = tokio::sync::mpsc::channel(8);
    let store = AlertStore::with_announcer(tx);
    for n in 1..=5 {
        store.push(Level::Warn, &format!("Disco al 9{n} % en /home"));
    }
    while said.try_recv().is_ok() {}
    let before = rows(&store);
    store.push(Level::Info, "Recordatorio: pan");
    assert_eq!(rows(&store), before, "los Warn se quedan");
    assert!(said.try_recv().is_err(), "el descartado no se dice");
    let text = log.text();
    assert!(text.contains("se quita uno sin leer"), "{text}");
    assert!(text.contains("nivel=\"info\""), "{text}");
    assert!(text.contains("categoria=\"Recordatorio\""), "{text}");
    assert!(!text.contains("pan"), "{text}");
}

/// PT BAJO: con todos Warn, el Warn que sale también deja su `warn!`.
#[test]
fn evicting_a_warn_logs_it_too() {
    let (log, _guard) = capture_log();
    let store = AlertStore::new();
    for n in 1..=6 {
        store.push(Level::Warn, &format!("Disco al 9{n} % en /home"));
    }
    let text = log.text();
    assert_eq!(text.matches("se quita uno sin leer").count(), 1, "{text}");
    assert!(text.contains("nivel=\"warn\""), "{text}");
    assert!(text.contains("categoria=\"Disco\""), "{text}");
}

/// A2: cada expulsión deja un `warn!` con el nivel y la categoría, nunca el texto; cada `push`, un
/// `info!` con el nivel.
#[test]
fn an_eviction_logs_level_and_category_but_never_the_text() {
    let (log, _guard) = capture_log();
    let store = AlertStore::new();
    store.push(Level::Info, "Recordatorio: cita-secreta-del-médico");
    for n in 0..5 {
        store.push(Level::Warn, &format!("Disco al 9{n} % en /home"));
    }
    let text = log.text();
    assert!(text.contains("se quita uno sin leer"), "{text}");
    assert!(text.contains("nivel=\"info\""), "{text}");
    assert!(text.contains("categoria=\"Recordatorio\""), "{text}");
    assert!(
        !text.contains("cita-secreta"),
        "el texto no va al registro: {text}"
    );
    assert_eq!(text.matches("aviso nuevo").count(), 6, "{text}");
    assert!(text.contains("INFO"), "{text}");
}

/// Un registro de `tracing` en memoria, solo para este hilo.
#[derive(Clone, Default)]
struct Log(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl Log {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().expect("log")).into_owned()
    }
}

impl std::io::Write for Log {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("log").extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl tracing_subscriber::fmt::MakeWriter<'_> for Log {
    type Writer = Log;
    fn make_writer(&self) -> Log {
        self.clone()
    }
}

/// Un despachador fijo para todo el binario, creado antes de cualquier registro de prueba. Sin él,
/// con un solo despachador vivo, `tracing-core` 0.1.36 pone `has_just_one` y calcula el interés de un
/// `tracing::…!` nuevo con el despachador DEL HILO que lo toca primero (`Rebuilder::JustOne`). Si es
/// otra prueba sin registro, queda en caché como «nunca» y la prueba que sí registra no lo ve (falló
/// 1 de 9 veces con carga). Con dos vivos, el interés se calcula con todos (`Rebuilder::Read`).
fn pin_dispatchers() {
    static OTHER: std::sync::OnceLock<tracing::Dispatch> = std::sync::OnceLock::new();
    OTHER.get_or_init(|| tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default()));
}

fn capture_log() -> (Log, tracing::subscriber::DefaultGuard) {
    pin_dispatchers();
    let log = Log::default();
    let sub = tracing_subscriber::fmt()
        .with_writer(log.clone())
        .with_max_level(tracing::Level::DEBUG)
        .with_ansi(false)
        .finish();
    (log, tracing::subscriber::set_default(sub))
}

#[test]
fn snapshot_is_what_watch_sees() {
    let store = AlertStore::new();
    store.push(Level::Warn, "a");
    store.push(Level::Info, "b");
    assert_eq!(store.snapshot(), rows(&store));
    assert_eq!(store.snapshot()[0].level, Level::Warn);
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
    // Los saltos pasan a espacio (`sanitize_line`, TD M5 del cierre de F5).
    assert!(got.starts_with("Rev isión del plan"), "{got:?}");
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
fn loaded_alerts_come_from_the_config_or_are_empty_if_it_is_broken() {
    // M6 de la G2 (F5-U04): `Loaded::alerts()`.
    let h = home();
    write(
        &h.paths.config_file,
        &format!("{GOOD_CONFIG}\n[alerts]\nwatch_repos = ['github:a/b']\n"),
        0o644,
    );
    write(&h.paths.secrets_file, "", 0o600);
    let repos = load_degraded(&h.paths).alerts().watch_repos;
    let shown: Vec<String> = repos.iter().map(ToString::to_string).collect();
    assert_eq!(shown, ["github:a/b"]);

    write(
        &h.paths.config_file,
        "[alerts]\nwatch_repos = ['github:a/b']\n",
        0o644,
    );
    let loaded = load_degraded(&h.paths);
    assert!(!loaded.warnings().is_empty(), "sin proveedores no vale");
    assert!(loaded.alerts().watch_repos.is_empty());
}

#[test]
fn loaded_island_position_comes_from_ui_and_defaults_to_top() {
    // W-P8 (RF-06.12): `Loaded::island_position()`.
    let h = home();
    write(&h.paths.secrets_file, "", 0o600);
    write(
        &h.paths.config_file,
        &format!("{GOOD_CONFIG}\n[ui]\nisland_position = \"left\"\n"),
        0o644,
    );
    assert_eq!(
        load_degraded(&h.paths).island_position(),
        IslandPosition::Left
    );

    write(&h.paths.config_file, GOOD_CONFIG, 0o644);
    assert_eq!(
        load_degraded(&h.paths).island_position(),
        IslandPosition::Top
    );

    // Sin configuración válida (carga degradada): arriba.
    write(&h.paths.config_file, "esto no es toml [", 0o644);
    let loaded = load_degraded(&h.paths);
    assert!(!loaded.warnings().is_empty());
    assert_eq!(loaded.island_position(), IslandPosition::Top);
}

#[test]
fn loaded_accent_comes_from_ui_and_defaults_to_the_default_accent() {
    // W-P5 (RF-06.9): `Loaded::accent() -> Accent`.
    use dayana_common::accent::{Accent, Rgb};
    let h = home();
    write(&h.paths.secrets_file, "", 0o600);
    write(
        &h.paths.config_file,
        &format!("{GOOD_CONFIG}\n[ui]\naccent = \"#3584E4\"\n"),
        0o644,
    );
    assert_eq!(
        load_degraded(&h.paths).accent(),
        Accent::Color(Rgb {
            r: 0x35,
            g: 0x84,
            b: 0xE4
        })
    );
    write(
        &h.paths.config_file,
        &format!("{GOOD_CONFIG}\n[ui]\naccent = \"system\"\n"),
        0o644,
    );
    assert_eq!(load_degraded(&h.paths).accent(), Accent::System);

    write(&h.paths.config_file, GOOD_CONFIG, 0o644);
    assert_eq!(load_degraded(&h.paths).accent(), Accent::default());

    // Sin configuración válida (carga degradada): el valor por defecto.
    write(&h.paths.config_file, "esto no es toml [", 0o644);
    let loaded = load_degraded(&h.paths);
    assert!(!loaded.warnings().is_empty());
    assert_eq!(loaded.accent(), Accent::default());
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

/// M2 de la G2 (F5-U05b): un trío `gcal_*` incompleto avisa sin nombrar valores, y Calendar queda
/// sin conectar.
#[test]
fn an_incomplete_google_trio_warns_without_its_values() {
    let h = home();
    write(&h.paths.config_file, GOOD_CONFIG, 0o644);
    write(
        &h.paths.secrets_file,
        "gcal_client_id = \"FAKE-CLIENT-ID-1\"\ngcal_refresh = \"FAKE-REFRESH-1\"\n",
        0o600,
    );
    let loaded = load_degraded(&h.paths);
    assert!(loaded.secrets().google().is_none());
    assert_eq!(loaded.warnings(), [GCAL_PARTIAL]);
    assert!(!GCAL_PARTIAL.contains("FAKE"));
    // MB-10a: el aviso ya no nombra `--calendar-login`.
    assert!(!GCAL_PARTIAL.contains("--calendar-login"), "{GCAL_PARTIAL}");
    assert!(
        GCAL_PARTIAL.contains("dayana --google-login") || GCAL_PARTIAL.contains("Ajustes > Apps"),
        "{GCAL_PARTIAL}"
    );

    // MB-10a (decisión 1): el cliente solo, sin `gcal_refresh`, es «desconectada» y no avisa.
    write(
        &h.paths.secrets_file,
        "gcal_client_id = \"FAKE-CLIENT-ID-1\"\ngcal_secret = \"FAKE-SECRET-1\"\n",
        0o600,
    );
    let loaded = load_degraded(&h.paths);
    assert!(loaded.secrets().google().is_none());
    assert!(loaded.warnings().is_empty(), "{:?}", loaded.warnings());

    // Con las tres, o sin ninguna, no hay aviso.
    write(
        &h.paths.secrets_file,
        "gcal_client_id = \"FAKE-CLIENT-ID-1\"\ngcal_secret = \"FAKE-SECRET-1\"\ngcal_refresh = \"FAKE-REFRESH-1\"\n",
        0o600,
    );
    let loaded = load_degraded(&h.paths);
    assert!(loaded.secrets().google().is_some());
    assert!(loaded.warnings().is_empty(), "{:?}", loaded.warnings());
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
    assert!(got.iter().all(|a| a.level == Level::Warn));
    assert!(got[0].text.contains("config.toml"), "{got:?}");
    assert!(got[1].text.contains("permisos inseguros"), "{got:?}");
    assert!(got.iter().all(|a| !a.text.contains(FAKE_KEY)));
}

/// MB-03 (R-65): sin configuración todas las apps quedan apagadas, y el aviso lo dice.
#[test]
fn a_broken_config_warns_that_every_app_stays_off() {
    let h = home();
    write(&h.paths.config_file, "[[providers\n", 0o644);
    write(&h.paths.secrets_file, "", 0o600);
    let loaded = load_degraded(&h.paths);
    assert_eq!(loaded.apps_off(), dayana_common::config::AppsOff::ALL);
    assert!(
        loaded.warnings()[0].contains("todas las apps quedan apagadas"),
        "{:?}",
        loaded.warnings()
    );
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
    assert_eq!(got[0].level, Level::Warn);
    assert_eq!(got[0].text, format!("La voz no arrancó: falta {HELPER}"));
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
        // Bajar de golpe por debajo del 10 % da solo el aviso crítico (D3).
        assert_eq!(
            w.update(true, -5.0),
            vec![(Level::Warn, "Batería crítica al 0 %".to_string())]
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
            .map(|a| (a.level, a.text))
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
        assert_eq!(texts_of(&store)[0].1, "Recordatorio: Café con Ñandú");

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

    // ---- Cierre de F5 (A1, D2, D3) ----

    /// Un almacén que anuncia, como el del demonio, y lo que va diciendo.
    fn announcing() -> (Arc<AlertStore>, tokio::sync::mpsc::Receiver<String>) {
        let (tx, rx) = tokio::sync::mpsc::channel(8);
        (AlertStore::with_announcer(tx), rx)
    }

    fn said(rx: &mut tokio::sync::mpsc::Receiver<String>) -> Vec<String> {
        let mut out = Vec::new();
        while let Ok(t) = rx.try_recv() {
            out.push(t);
        }
        out
    }

    /// A1: la segunda batería baja (otra descarga) se ve y se dice otra vez, sin ocupar dos huecos.
    #[test]
    fn a_second_low_battery_is_shown_and_said_again() {
        let (store, mut rx) = announcing();
        let mut w = BatteryWatch::new();
        for (on, pct) in [
            (true, 31.0),
            (true, 29.0),
            (false, 29.0),
            (true, 31.0),
            (true, 29.0),
        ] {
            for (level, text) in w.update(on, pct) {
                store.push(level, &text);
            }
        }
        assert_eq!(
            said(&mut rx),
            [
                "Batería al 29 %",
                "Se desconectó el cargador (31 %)",
                "Batería al 29 %"
            ]
        );
        assert_eq!(
            texts_of(&store),
            [
                (Level::Info, "Se desconectó el cargador (31 %)".to_owned()),
                (Level::Warn, "Batería al 29 %".to_owned())
            ]
        );
        assert_eq!(store.snapshot()[1].id, 3, "con un id nuevo");
    }

    /// A1: el disco que vuelve a llenarse tras rearmarse se ve y se dice otra vez.
    #[test]
    fn a_disk_that_fills_up_again_is_shown_and_said_again() {
        let (store, mut rx) = announcing();
        let mut w = DiskWatch::new();
        for pct in [92, 80, 92] {
            for (level, text) in w.update(&[sample("/home", 1, pct)]) {
                store.push(level, &text);
            }
        }
        assert_eq!(
            said(&mut rx),
            ["Disco al 92 % en /home", "Disco al 92 % en /home"]
        );
        assert_eq!(store.snapshot().len(), 1);
    }

    /// A1: dos recordatorios con el mismo título, en tics distintos: los dos se ven y se dicen, y
    /// ninguno se pierde (las dos notas quedan avisadas).
    #[test]
    fn a_second_reminder_with_the_same_title_is_shown_and_said() {
        let (_d, db) = db_with("Tomar la pastilla");
        let (store, mut rx) = announcing();
        remind_due(&db, &store, "2031-01-01T00:00:00Z").expect("remind_due");
        add(&db, "Tomar la pastilla");
        remind_due(&db, &store, "2031-01-01T00:01:00Z").expect("remind_due");
        assert_eq!(
            said(&mut rx),
            [
                "Recordatorio: Tomar la pastilla",
                "Recordatorio: Tomar la pastilla"
            ]
        );
        assert_eq!(
            texts_of(&store),
            [(Level::Info, "Recordatorio: Tomar la pastilla".to_owned())]
        );
        assert!(
            db.take_due_reminders("2031-01-01T00:02:00Z")
                .expect("BD")
                .is_empty(),
            "ninguno quedó sin avisar"
        );
    }

    /// D3: por debajo del 10 %, un Warn «Batería crítica» una vez por descarga, además del del
    /// 30 %; el cargador lo rearma.
    #[test]
    fn critical_battery_warns_once_per_discharge_besides_the_low_one() {
        let mut w = BatteryWatch::new();
        assert!(w.update(true, 50.0).is_empty());
        assert_eq!(
            w.update(true, 29.0),
            [(Level::Warn, "Batería al 29 %".to_owned())]
        );
        assert!(
            w.update(true, 10.0).is_empty(),
            "el 10 % justo no es crítico"
        );
        assert_eq!(
            w.update(true, 9.6),
            [(Level::Warn, "Batería crítica al 9 %".to_owned())]
        );
        assert!(w.update(true, 5.0).is_empty(), "una sola vez");
        assert!(w.update(false, 5.0).is_empty(), "enchufar no avisa");
        assert_eq!(
            w.update(true, 8.0),
            [
                (Level::Info, "Se desconectó el cargador (8 %)".to_owned()),
                (Level::Warn, "Batería crítica al 8 %".to_owned())
            ],
            "otra descarga, otro aviso"
        );
    }

    /// D2: los avisos sin leer van de un demonio al siguiente por un archivo 0600; al leerlo se
    /// borra, y vuelven con el mismo nivel y texto, en orden y sin anunciarse.
    #[test]
    fn unread_alerts_survive_the_reexec_in_a_0600_file_and_are_not_announced() {
        use dayana::alerts::{
            announcing_store, restore_unread, save_unread_for_reexec, take_unread, unread_file,
        };
        use std::os::unix::fs::PermissionsExt;
        let run = tempfile::tempdir().expect("tempdir");
        let path = unread_file(Some(run.path().as_os_str())).expect("ruta");
        assert_eq!(path, run.path().join("dayana").join("alerts-unread.json"));
        assert_eq!(unread_file(None), None);
        assert_eq!(unread_file(Some(std::ffi::OsStr::new("relativa"))), None);

        let old = AlertStore::new();
        old.push(Level::Warn, "Batería al 20 %");
        old.push(Level::Info, "Reunión guardada en Notas (10:00)");
        // El camino de `main`: `save_unread_for_reexec` al salir y `restore_unread` al arrancar.
        save_unread_for_reexec(&old, Some(&path));
        let mode = std::fs::metadata(&path)
            .expect("archivo")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "{mode:o}");
        let dir_mode = std::fs::metadata(path.parent().expect("carpeta"))
            .expect("carpeta")
            .permissions()
            .mode();
        assert_eq!(dir_mode & 0o777, 0o700, "{dir_mode:o}");

        let restore = restore_unread(Some(&path));
        assert!(!path.exists(), "se borra al leerlo");
        let (store, mut rx) = announcing_store(restore);
        assert_eq!(
            texts_of(&store),
            [
                (Level::Warn, "Batería al 20 %".to_owned()),
                (Level::Info, "Reunión guardada en Notas (10:00)".to_owned())
            ]
        );
        assert!(
            rx.try_recv().is_err(),
            "los de antes del reinicio no se anuncian"
        );
        // Sin archivo (arranque normal), nada.
        assert!(take_unread(&path).is_empty());
        // Sin avisos no se escribe nada.
        AlertStore::new().save_unread(&path).expect("vacío");
        assert!(!path.exists());
    }

    /// M-PT1: sin `XDG_RUNTIME_DIR`, guardar no escribe nada y deja un `warn!`; restaurar no da
    /// nada.
    #[test]
    fn without_a_runtime_dir_saving_warns_and_restoring_gives_nothing() {
        use dayana::alerts::{announcing_store, restore_unread, save_unread_for_reexec};
        let (log, _guard) = super::capture_log();
        let store = AlertStore::new();
        store.push(Level::Warn, "Batería al 20 %");
        save_unread_for_reexec(&store, None);
        assert!(
            log.text().contains("no sobreviven al reinicio"),
            "{}",
            log.text()
        );
        let (restored, _rx) = announcing_store(restore_unread(None));
        assert!(restored.snapshot().is_empty());
    }

    /// M-PT3 y R B1: un directorio o una FIFO en el sitio del archivo no reviven nada ni bloquean
    /// el arranque; un enlace plantado se borra (no su destino); uno de más de 10 min se descarta.
    #[test]
    fn a_directory_a_fifo_a_link_or_an_old_file_revive_nothing() {
        use dayana::alerts::{take_unread, unread_file};
        let run = tempfile::tempdir().expect("tempdir");
        let path = unread_file(Some(run.path().as_os_str())).expect("ruta");
        let dir = path.parent().expect("carpeta").to_path_buf();
        std::fs::create_dir_all(&dir).expect("carpeta");

        std::fs::create_dir(&path).expect("directorio plantado");
        assert!(
            take_unread(&path).is_empty(),
            "un directorio no revive nada"
        );
        std::fs::remove_dir(&path).expect("quitar directorio");

        rustix::fs::mknodat(
            rustix::fs::CWD,
            &path,
            rustix::fs::FileType::Fifo,
            rustix::fs::Mode::from_raw_mode(0o600),
            0,
        )
        .expect("FIFO plantada");
        // Sin `NONBLOCK`, abrir una FIFO sin escritor esperaría para siempre: la prueba colgaría.
        assert!(take_unread(&path).is_empty(), "una FIFO no revive nada");
        assert!(
            std::fs::symlink_metadata(&path).is_err(),
            "la FIFO se borra"
        );

        let target = run.path().join("otro.json");
        std::fs::write(&target, r#"[{"level":"warn","text":"plantado"}]"#).expect("escribir");
        std::os::unix::fs::symlink(&target, &path).expect("enlace");
        assert!(take_unread(&path).is_empty());
        assert!(
            std::fs::symlink_metadata(&path).is_err(),
            "el enlace se borra"
        );
        assert!(target.exists(), "su destino no");

        std::fs::write(&path, r#"[{"level":"warn","text":"de ayer"}]"#).expect("escribir");
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(11 * 60);
        std::fs::File::options()
            .write(true)
            .open(&path)
            .expect("abrir")
            .set_modified(old)
            .expect("mtime");
        assert!(take_unread(&path).is_empty(), "de más de 10 min no revive");
        assert!(!path.exists());
    }

    /// M-PT3: `save_unread` sustituye un archivo anterior; en una carpeta sin permiso de escritura
    /// da `Err`.
    #[test]
    fn save_unread_replaces_a_previous_file_and_fails_without_write_permission() {
        use dayana::alerts::{take_unread, unread_file};
        use std::os::unix::fs::PermissionsExt;
        let run = tempfile::tempdir().expect("tempdir");
        let path = unread_file(Some(run.path().as_os_str())).expect("ruta");
        let store = AlertStore::new();
        store.push(Level::Warn, "primero");
        store.save_unread(&path).expect("guardar");
        let store = AlertStore::new();
        store.push(Level::Info, "segundo");
        store.save_unread(&path).expect("sustituir");
        assert_eq!(take_unread(&path), [(Level::Info, "segundo".to_owned())]);

        let locked = tempfile::tempdir().expect("tempdir");
        std::fs::set_permissions(locked.path(), std::fs::Permissions::from_mode(0o500))
            .expect("chmod");
        let path = unread_file(Some(locked.path().as_os_str())).expect("ruta");
        let saved = store.save_unread(&path);
        std::fs::set_permissions(locked.path(), std::fs::Permissions::from_mode(0o700))
            .expect("chmod");
        assert!(saved.is_err(), "{saved:?}");
    }

    /// PT BAJO: del 50 % al 8 % de golpe, solo «Batería crítica».
    #[test]
    fn jumping_from_50_to_8_percent_gives_only_the_critical_alert() {
        let mut w = BatteryWatch::new();
        assert!(w.update(true, 50.0).is_empty());
        assert_eq!(
            w.update(true, 8.0),
            [(Level::Warn, "Batería crítica al 8 %".to_owned())]
        );
        assert!(w.update(true, 7.0).is_empty());
    }

    /// D2, frontera de confianza: un archivo roto, ajeno a lo esperado o un enlace se ignoran con
    /// un `warn!` y se borran; uno con más de 5 da los 5 últimos, saneados.
    #[test]
    fn a_broken_unread_file_is_ignored_and_a_long_one_is_capped_and_cleaned() {
        use dayana::alerts::{take_unread, unread_file};
        let run = tempfile::tempdir().expect("tempdir");
        let path = unread_file(Some(run.path().as_os_str())).expect("ruta");
        std::fs::create_dir_all(path.parent().expect("carpeta")).expect("carpeta");
        for broken in [
            "no es json",
            r#"{"level":"warn","text":"x"}"#,
            r#"[{"level":"grave","text":"x"}]"#,
            r#"[{"level":"warn"}]"#,
        ] {
            std::fs::write(&path, broken).expect("escribir");
            assert!(take_unread(&path).is_empty(), "{broken}");
            assert!(!path.exists(), "el roto también se borra: {broken}");
        }
        std::fs::write(&path, vec![b' '; 20 * 1024]).expect("escribir");
        assert!(take_unread(&path).is_empty(), "demasiado grande");
        // Un enlace no se sigue.
        let target = run.path().join("otro.json");
        std::fs::write(&target, r#"[{"level":"warn","text":"plantado"}]"#).expect("escribir");
        std::os::unix::fs::symlink(&target, &path).expect("enlace");
        assert!(take_unread(&path).is_empty(), "un enlace no se sigue");
        assert!(target.exists(), "no se borra el destino del enlace");

        let rows: Vec<serde_json::Value> = (1..=7)
            .map(|n| serde_json::json!({"level": "info", "text": format!("aviso {n}\n\u{202e}x")}))
            .collect();
        std::fs::write(&path, serde_json::to_vec(&rows).expect("json")).expect("escribir");
        let unread = take_unread(&path);
        assert_eq!(unread.len(), 5, "{unread:?}");
        assert_eq!(unread[0].1.split('\n').next(), Some("aviso 3"));
        let store = AlertStore::new();
        for (level, text) in &unread {
            store.push(*level, text);
        }
        assert_eq!(
            texts_of(&store)[0],
            (Level::Info, "aviso 3 x".to_owned()),
            "saneado al entrar"
        );
    }
}

// ---- F5-U03b: avisos hablados (CC-07.4, D-24, §0.2 punto 6) ----
//
// CONTRATO: `AlertStore::with_announcer(tx: tokio::sync::mpsc::Sender<String>) -> Arc<AlertStore>`.
// Cada `push` hace `tx.try_send(texto_limpio)` (el texto ya saneado y recortado, el mismo que se
// guarda). Un repetido vuelve a ponerse y también se anuncia (A1 del cierre de F5). Si el canal está
// lleno o cerrado, `debug!` y el aviso solo se ve: `push` nunca espera ni falla. `new()` no anuncia.

#[test]
fn with_announcer_sends_the_stored_text_of_each_alert_also_a_repeated_one() {
    let (tx, mut rx) = tokio::sync::mpsc::channel(4);
    let store = AlertStore::with_announcer(tx);
    store.push(Level::Warn, "Batería\nal 20 %");
    store.push(Level::Warn, "Batería\nal 20 %"); // repetido: un hueco, y se dice otra vez
    store.push(Level::Info, "Recordatorio: pan");
    assert_eq!(rx.try_recv().ok().as_deref(), Some("Batería al 20 %"));
    assert_eq!(rx.try_recv().ok().as_deref(), Some("Batería al 20 %"));
    assert_eq!(rx.try_recv().ok().as_deref(), Some("Recordatorio: pan"));
    assert!(rx.try_recv().is_err());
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
    let stored: Vec<String> = store.snapshot().into_iter().map(|a| a.text).collect();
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

// =====================================================================================
// F5-U04 (RF-08.11, D-9, D-25, D-27, R-50): pipelines fallidos de `[alerts] watch_repos`.
// Sin red, sin `gh` ni `glab` reales: `FakeRunner` y los fixtures `gh_runs.json` / `glab_ci.json`.
//
// CONTRATO que fijan estas pruebas (para `gan-generator`):
// - `dayana_common::config`: `Forge`, `WatchRepo`, `AlertsConfig` (ver `dayana-common/tests/alerts_config.rs`).
// - `dayana::exec::CmdMode::CaptureUpTo(usize)`: NO existe todavía en `main` (§0.2, punto 2; la iba a
//   añadir U07). Lo añade quien llegue primero: como `Capture`, pero con ese tope por canal en
//   `RealRunner`.
// - `dayana::alerts`:
//   - `Run { pub id: u64, pub state: RunState, pub workflow: String, pub branch: String }` (`Debug`,
//     `Clone`, `PartialEq`, `Eq`). Los textos van SIN sanear: se sanean al montar el aviso.
//   - `parse_runs(forge: Forge, json: &[u8]) -> Result<Vec<Run>, serde_json::Error>`, pura; solo
//     extrae los campos que necesita (la salida es ajena):
//       gh:   `databaseId` -> id, `workflowName` -> workflow, `headBranch` -> branch;
//             failed = `conclusion` en {failure, timed_out, startup_failure}.
//       glab: `id` -> id, `name` -> workflow (vacío o ausente -> «pipeline #<id>»), `ref` -> branch;
//             failed = `status == "failed"`.
//     Lo que no es una lista de objetos con esos campos es `Err`.
//   - `PipelineWatch` (por repositorio; `Default` + `new()`): `new_failures(&mut self, &[Run]) -> Vec<Run>`.
//     La PRIMERA llamada solo fija la base y devuelve vacío. Después devuelve, en orden, los `failed`
//     cuyo id no se ha visto, y marca vistos todos los ids nuevos (fallidos o no). Guarda como mucho
//     200 ids: al entrar el 201, sale el más viejo (por orden de entrada).
//   - `PipelineMonitor<R: CommandRunner>`:
//       `new(runner: R, repos: &[WatchRepo], home: PathBuf, dirs: &[PathBuf],
//            lookup: &dyn Fn(&str) -> Option<String>)`
//       `dirs` son las carpetas donde se buscan `gh` y `glab` (en producción, `SYSTEM_PATH`), con
//       `policy::blacklist::find_program`; argv[0] es la PRIMERA ruta absoluta que da (convención
//       del proyecto: «sus programas van por ruta absoluta»). Se busca en cada sondeo.
//       `async fn on_tick(&mut self, n: u64, alerts: &AlertStore)`:
//     - solo hace algo si `n % 10 == 0` (`run_tick` cuenta desde 0, cada 60 s: el sondeo va cada
//       10 min). Cada repositorio, EN SERIE y en el orden de `repos`; una sola `CancellationToken`
//       propia, que nunca se cancela.
//     - `CmdSpec { argv, arg0: None, pipe: vec![], env: CmdEnv::Clean(..), workdir: home,
//       timeout: 30 s, mode: CmdMode::CaptureUpTo(64 * 1024) }`. argv[0] es la ruta absoluta
//       de `gh` / `glab` (ver `dirs`).
//       gh:   gh run list --repo=<path> --limit=10 --json=databaseId,conclusion,workflowName,headBranch
//       glab: glab ci list --repo=<path> --per-page=10 --output=json
//     - entorno, en este orden y nada más: `HOME` (= `home`), `PATH` (= `SYSTEM_PATH` unido con `:`;
//       NUNCA el de `lookup`), `LANG`, `XDG_RUNTIME_DIR` y `DBUS_SESSION_BUS_ADDRESS` (de `lookup`, y
//       se omiten si no las da), `GH_PROMPT_DISABLED=1`, `GH_NO_UPDATE_NOTIFIER=1`, `NO_COLOR=1`.
//     - la base de un repositorio se fija en su primer sondeo CORRECTO (uno que falla no la fija).
//     - aviso por cada fallo nuevo: `(Level::Warn, "Falló «<workflow>» en <path> (<rama>)")`, con
//       `<workflow>`, `<path>` y `<rama>` pasados por `clip`.
//     - sondeo que falla (salida distinta de 0, plazo vencido, señal, JSON que no es lo esperado o
//       `launch_error`): un `tracing::warn!` con el campo `repo` = `WatchRepo` en `Display`
//       (`github:a/b`), UNA vez por repositorio hasta el siguiente sondeo correcto, y ningún aviso.
//     - falta `glab` (`find_program` no lo halla en `dirs`; NO se llama al runner): UN aviso
//       `Level::Info`, de texto `No puedo vigilar gitlab:…: falta glab` (el `…` es literal), una sola
//       vez en la vida del monitor aunque haya varios repositorios de GitLab y varios sondeos.
//     - falta `gh`: igual que un sondeo que falla (un `warn!` por repositorio hasta el siguiente
//       sondeo correcto), sin llamar al runner; al tercero seguido, «No puedo comprobar <repo>»
//       (SF M4 del cierre de F5). Falta `glab` no lo repite: ya avisó.
// - `main.rs`: crea el monitor con `RealRunner`, `config.alerts().watch_repos`, la `home`,
//   `SYSTEM_PATH` y `std::env::var`, y lo llama con el mismo `n` de `run_tick` (una rama propia del `select!` o un
//   gancho asíncrono; `run_tick` y sus pruebas de U03 no se tocan aquí).
// =====================================================================================

// Con su propio nombre y `#[path]`, para no chocar con un `mod common;` de otra unidad.
use crate::common::fake_runner as u04_fake_runner;

mod u04 {
    use std::io;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use dayana::alerts::{
        AlertStore, Level, PipelineMonitor, PipelineWatch, Run, RunState, clip, parse_runs,
        pipeline_branch, send_pipeline_tick,
    };
    use dayana::exec::{CmdEnv, CmdMode, CmdOutput};
    use dayana::policy::blacklist::SYSTEM_PATH;
    use dayana_common::config::{Forge, WatchRepo};
    use tracing_subscriber::fmt::MakeWriter;

    use super::u04_fake_runner::FakeRunner;

    fn repo(forge: Forge, path: &str) -> WatchRepo {
        WatchRepo::new(forge, path).expect("repositorio válido")
    }

    fn home() -> PathBuf {
        PathBuf::from("/home/prueba")
    }

    fn lookup(name: &str) -> Option<String> {
        match name {
            "LANG" => Some("es_ES.UTF-8".to_owned()),
            "XDG_RUNTIME_DIR" => Some("/run/user/1000".to_owned()),
            "DBUS_SESSION_BUS_ADDRESS" => Some("unix:path=/run/user/1000/bus".to_owned()),
            // Lo que NO debe pasar a `gh`: un PATH ajeno, claves y lo demás del entorno.
            "PATH" => Some("/evil/bin".to_owned()),
            "GH_TOKEN" => Some("ghp_SECRETO".to_owned()),
            "ANTHROPIC_API_KEY" => Some("sk-SECRETO".to_owned()),
            "TERM" => Some("xterm".to_owned()),
            "LD_PRELOAD" => Some("/evil.so".to_owned()),
            _ => None,
        }
    }

    /// Una carpeta con ejecutables falsos de estos programas (bajo `CARGO_TARGET_TMPDIR`; no se
    /// ejecutan nunca: solo se buscan). Se reescribe igual en cada llamada y se comparte.
    fn bin_dir(programs: &[&str]) -> PathBuf {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("u04-bin-{}", programs.join("-")));
        std::fs::create_dir_all(&dir).expect("crear la carpeta");
        for p in programs {
            let file = dir.join(p);
            std::fs::write(&file, "#!/bin/sh\n").expect("escribir");
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        }
        dir
    }

    /// La carpeta con `gh` y `glab`.
    fn full() -> PathBuf {
        bin_dir(&["gh", "glab"])
    }

    fn monitor(runner: &FakeRunner, repos: &[WatchRepo]) -> PipelineMonitor<FakeRunner> {
        monitor_in(runner, repos, &full())
    }

    fn monitor_in(
        runner: &FakeRunner,
        repos: &[WatchRepo],
        dir: &std::path::Path,
    ) -> PipelineMonitor<FakeRunner> {
        PipelineMonitor::new(runner.clone(), repos, home(), &[dir.to_path_buf()], &lookup)
    }

    fn prog(name: &str) -> String {
        full().join(name).to_string_lossy().into_owned()
    }

    fn fixture(name: &str) -> Vec<u8> {
        let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
        std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
    }

    fn texts(store: &AlertStore) -> Vec<(Level, String)> {
        store
            .snapshot()
            .into_iter()
            .map(|a| (a.level, a.text))
            .collect()
    }

    /// Una lista de `gh` con estos (id, conclusion).
    fn gh_json(runs: &[(u64, &str)]) -> String {
        let items: Vec<String> = runs
            .iter()
            .map(|(id, c)| {
                format!(
                    r#"{{"conclusion":"{c}","databaseId":{id},"headBranch":"main","workflowName":"CI"}}"#
                )
            })
            .collect();
        format!("[{}]", items.join(","))
    }

    fn exit(code: i32) -> CmdOutput {
        CmdOutput {
            exit_code: Some(code),
            stderr: b"boom".to_vec(),
            ..FakeRunner::ok("")
        }
    }

    fn timed_out() -> CmdOutput {
        CmdOutput {
            exit_code: None,
            timed_out: true,
            ..FakeRunner::ok("")
        }
    }

    // ---- registro de `tracing` de ESTE hilo (no global: no choca con otras pruebas) ----

    #[derive(Clone, Default)]
    struct Log(Arc<Mutex<Vec<u8>>>);

    impl io::Write for Log {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.lock().expect("mutex").extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl MakeWriter<'_> for Log {
        type Writer = Log;
        fn make_writer(&self) -> Log {
            self.clone()
        }
    }

    impl Log {
        fn text(&self) -> String {
            String::from_utf8_lossy(&self.0.lock().expect("mutex")).into_owned()
        }

        /// Cuántas líneas WARN nombran este repositorio.
        fn warns_for(&self, repo: &str) -> usize {
            String::from_utf8_lossy(&self.0.lock().expect("mutex"))
                .lines()
                .filter(|l| l.contains("WARN") && l.contains(repo))
                .count()
        }
    }

    /// `#[tokio::test]` corre en el hilo de la prueba, así que un registro de hilo lo ve todo. Con
    /// `pin_dispatchers`, también lo que otra prueba registra primero (ver su comentario).
    fn capture() -> (Log, tracing::subscriber::DefaultGuard) {
        super::pin_dispatchers();
        let log = Log::default();
        let sub = tracing_subscriber::fmt()
            .with_writer(log.clone())
            .with_ansi(false)
            .with_max_level(tracing::Level::DEBUG)
            .finish();
        (log, tracing::subscriber::set_default(sub))
    }

    // ---- parse_runs y los fixtures ----

    #[test]
    fn the_gh_fixture_is_read_and_classified() {
        let runs = parse_runs(Forge::Github, &fixture("gh_runs.json")).expect("gh_runs.json");
        assert_eq!(runs.len(), 7);
        let failed: Vec<u64> = runs
            .iter()
            .filter(|r| r.state == RunState::Failed)
            .map(|r| r.id)
            .collect();
        // failure, timed_out y startup_failure; no success, "", cancelled ni skipped.
        assert_eq!(failed, vec![9006, 9003, 9002]);
        assert_eq!(
            runs[0],
            Run {
                id: 9006,
                state: RunState::Failed,
                workflow: "CI".to_owned(),
                branch: "main".to_owned(),
            }
        );
        assert_eq!(runs[3].branch, "release/1.2");
        assert_eq!(runs[3].workflow, "Nightly");
        // `""`: en curso (A1 de la G2).
        let pending: Vec<u64> = runs
            .iter()
            .filter(|r| r.state == RunState::Running)
            .map(|r| r.id)
            .collect();
        assert_eq!(pending, vec![9004]);
    }

    #[test]
    fn the_glab_fixture_is_read_and_classified() {
        let runs = parse_runs(Forge::Gitlab, &fixture("glab_ci.json")).expect("glab_ci.json");
        assert_eq!(runs.len(), 7);
        let failed: Vec<u64> = runs
            .iter()
            .filter(|r| r.state == RunState::Failed)
            .map(|r| r.id)
            .collect();
        assert_eq!(failed, vec![5007, 5004, 5003], "solo status = failed");
        assert_eq!(runs[0].workflow, "build");
        assert_eq!(runs[0].branch, "main");
        // `name` ausente o vacío: «pipeline #<id>».
        assert_eq!(runs[3].workflow, "pipeline #5004");
        assert_eq!(runs[3].branch, "fix/a-b");
        assert_eq!(runs[4].workflow, "pipeline #5003");
        assert_eq!(runs[2].workflow, "pipeline #5005");
        let pending: Vec<u64> = runs
            .iter()
            .filter(|r| r.state == RunState::Running)
            .map(|r| r.id)
            .collect();
        assert_eq!(pending, vec![5005], "running");
    }

    #[test]
    fn gh_null_conclusion_and_every_glab_pending_status_are_not_finished() {
        let gh = r#"[{"conclusion":null,"databaseId":1,"headBranch":"m","workflowName":"CI"},
                     {"databaseId":2,"headBranch":"m","workflowName":"CI"}]"#;
        let runs = parse_runs(Forge::Github, gh.as_bytes()).expect("null y ausente valen");
        assert!(runs.iter().all(|r| r.state == RunState::Running));
        for status in [
            "created",
            "pending",
            "running",
            "preparing",
            "waiting_for_resource",
            "scheduled",
            "manual",
        ] {
            let json = format!(r#"[{{"id":1,"ref":"m","status":"{status}"}}]"#);
            let runs = parse_runs(Forge::Gitlab, json.as_bytes()).expect("glab");
            assert_eq!(runs[0].state, RunState::Running, "{status}");
        }
        for status in ["failed", "success", "canceled", "skipped"] {
            let json = format!(r#"[{{"id":1,"ref":"m","status":"{status}"}}]"#);
            let runs = parse_runs(Forge::Gitlab, json.as_bytes()).expect("glab");
            assert_ne!(runs[0].state, RunState::Running, "{status}");
        }
    }

    #[test]
    fn parse_runs_rejects_what_is_not_a_list_of_runs() {
        for forge in [Forge::Github, Forge::Gitlab] {
            for bad in [
                "",
                "no es json",
                "{}",
                "null",
                "42",
                r#"["a","b"]"#,
                r#"[{"nada":1}]"#,
                r#"[{"databaseId":"x","conclusion":"failure","workflowName":"CI","headBranch":"m"}]"#,
            ] {
                assert!(
                    parse_runs(forge, bad.as_bytes()).is_err(),
                    "{forge:?} {bad:?}"
                );
            }
        }
        assert!(parse_runs(Forge::Github, b"[]").expect("vacía").is_empty());
        assert!(parse_runs(Forge::Gitlab, b"[]").expect("vacía").is_empty());
    }

    #[test]
    fn parse_runs_ignores_extra_fields() {
        let json = r#"[{"conclusion":"failure","databaseId":1,"headBranch":"m","workflowName":"CI","extra":{"x":[1,2]},"url":"https://x"}]"#;
        let runs = parse_runs(Forge::Github, json.as_bytes()).expect("campos de más");
        assert_eq!(runs.len(), 1);
    }

    // ---- PipelineWatch (pura) ----

    fn run(id: u64, failed: bool) -> Run {
        Run {
            id,
            state: if failed {
                RunState::Failed
            } else {
                RunState::Passed
            },
            workflow: "CI".to_owned(),
            branch: "main".to_owned(),
        }
    }

    #[test]
    fn the_first_pass_only_sets_the_baseline() {
        let mut w = PipelineWatch::new();
        assert!(w.new_failures(&[run(1, true), run(2, true)]).is_empty());
        // Lo de la base ya está visto aunque falle.
        assert!(w.new_failures(&[run(1, true), run(2, true)]).is_empty());
    }

    #[test]
    fn a_new_failure_is_reported_once() {
        let mut w = PipelineWatch::new();
        w.new_failures(&[run(1, false)]);
        let got = w.new_failures(&[run(2, true), run(1, false)]);
        assert_eq!(got, vec![run(2, true)]);
        assert!(w.new_failures(&[run(2, true), run(1, false)]).is_empty());
    }

    #[test]
    fn a_new_success_reports_nothing_and_is_not_reported_later() {
        let mut w = PipelineWatch::new();
        w.new_failures(&[]);
        assert!(w.new_failures(&[run(5, false)]).is_empty());
        // Ya visto: aunque ahora llegara como fallo, no vuelve a salir.
        assert!(w.new_failures(&[run(5, true)]).is_empty());
    }

    fn running(id: u64) -> Run {
        Run {
            state: RunState::Running,
            ..run(id, false)
        }
    }

    #[test]
    fn a_run_in_progress_is_looked_at_again_until_it_finishes() {
        let mut w = PipelineWatch::new();
        w.new_failures(&[run(1, false)]);
        assert!(w.new_failures(&[running(2), run(1, false)]).is_empty());
        assert!(w.new_failures(&[running(2), run(1, false)]).is_empty());
        assert_eq!(
            w.new_failures(&[run(2, true), run(1, false)]),
            vec![run(2, true)]
        );
    }

    #[test]
    fn a_run_in_progress_in_the_baseline_that_fails_later_is_reported() {
        let mut w = PipelineWatch::new();
        assert!(w.new_failures(&[running(1)]).is_empty());
        assert_eq!(w.new_failures(&[run(1, true)]), vec![run(1, true)]);
        assert!(w.new_failures(&[run(1, true)]).is_empty(), "una vez");
    }

    #[test]
    fn several_new_failures_come_back_in_order() {
        let mut w = PipelineWatch::new();
        w.new_failures(&[]);
        let got = w.new_failures(&[run(9, true), run(8, false), run(7, true)]);
        assert_eq!(got, vec![run(9, true), run(7, true)]);
    }

    #[test]
    fn the_201st_id_pushes_out_the_oldest() {
        let mut w = PipelineWatch::new();
        w.new_failures(&[run(1, false)]);
        // 200 ids más, de diez en diez como los daría `--limit=10`: con el 201.º (el 201) sale el 1.
        for start in (2..=201).step_by(10) {
            let batch: Vec<Run> = (start..start + 10)
                .take_while(|id| *id <= 201)
                .map(|id| run(id, false))
                .collect();
            assert!(w.new_failures(&batch).is_empty());
        }
        // El 2 sigue visto…
        assert!(w.new_failures(&[run(2, true)]).is_empty(), "el 2 sigue");
        // …y el 1, que salió, vuelve a ser nuevo.
        assert_eq!(w.new_failures(&[run(1, true)]), vec![run(1, true)]);
    }

    #[test]
    fn exactly_200_ids_keep_the_oldest() {
        let mut w = PipelineWatch::new();
        w.new_failures(&[run(1, false)]);
        let batch: Vec<Run> = (2..=200).map(|id| run(id, false)).collect();
        w.new_failures(&batch); // 200 ids en total
        assert!(w.new_failures(&[run(1, true)]).is_empty(), "el 1 sigue");
    }

    // ---- PipelineMonitor: argv, entorno y límites ----

    #[tokio::test]
    async fn gh_gets_the_exact_argv_env_timeout_and_mode() {
        let runner = FakeRunner::new(vec![FakeRunner::ok("[]")]);
        let store = AlertStore::new();
        let mut m = monitor(&runner, &[repo(Forge::Github, "a/b")]);
        m.on_tick(0, &store).await;

        let calls = runner.calls();
        assert_eq!(calls.len(), 1);
        let c = &calls[0];
        assert_eq!(
            c.argv,
            [
                prog("gh").as_str(),
                "run",
                "list",
                "--repo=a/b",
                "--limit=10",
                "--json=databaseId,conclusion,workflowName,headBranch"
            ]
        );
        assert_eq!(c.arg0, None);
        assert!(c.pipe.is_empty());
        assert_eq!(c.workdir, home());
        assert_eq!(c.timeout, Duration::from_secs(30));
        assert_eq!(c.mode, CmdMode::CaptureUpTo(64 * 1024));
        let CmdEnv::Clean(env) = &c.env;
        let want: Vec<(String, String)> = [
            ("HOME", "/home/prueba".to_owned()),
            ("PATH", SYSTEM_PATH.join(":")),
            ("LANG", "es_ES.UTF-8".to_owned()),
            ("XDG_RUNTIME_DIR", "/run/user/1000".to_owned()),
            (
                "DBUS_SESSION_BUS_ADDRESS",
                "unix:path=/run/user/1000/bus".to_owned(),
            ),
            ("GH_PROMPT_DISABLED", "1".to_owned()),
            ("GH_NO_UPDATE_NOTIFIER", "1".to_owned()),
            ("NO_COLOR", "1".to_owned()),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v))
        .collect();
        assert_eq!(env, &want);
        // Ni claves ni nada que no esté en la lista.
        let shown = format!("{env:?}");
        for forbidden in ["SECRETO", "GH_TOKEN", "TERM", "LD_PRELOAD", "evil"] {
            assert!(!shown.contains(forbidden), "{forbidden} en {shown}");
        }
    }

    #[tokio::test]
    async fn glab_gets_the_exact_argv_with_the_same_env_and_limits() {
        let runner = FakeRunner::new(vec![FakeRunner::ok("[]")]);
        let store = AlertStore::new();
        let mut m = monitor(&runner, &[repo(Forge::Gitlab, "g/sub/p")]);
        m.on_tick(0, &store).await;

        let calls = runner.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(
            calls[0].argv,
            [
                prog("glab").as_str(),
                "ci",
                "list",
                "--repo=g/sub/p",
                "--per-page=10",
                "--output=json"
            ]
        );
        assert_eq!(calls[0].timeout, Duration::from_secs(30));
        assert_eq!(calls[0].mode, CmdMode::CaptureUpTo(64 * 1024));
        let CmdEnv::Clean(env) = &calls[0].env;
        let keys: Vec<&str> = env.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(
            keys,
            [
                "HOME",
                "PATH",
                "LANG",
                "XDG_RUNTIME_DIR",
                "DBUS_SESSION_BUS_ADDRESS",
                "GH_PROMPT_DISABLED",
                "GH_NO_UPDATE_NOTIFIER",
                "NO_COLOR"
            ]
        );
    }

    #[tokio::test]
    async fn variables_the_daemon_does_not_have_are_left_out() {
        let runner = FakeRunner::new(vec![FakeRunner::ok("[]")]);
        let store = AlertStore::new();
        let none = |_: &str| None;
        let mut m = PipelineMonitor::new(
            runner.clone(),
            &[repo(Forge::Github, "a/b")],
            home(),
            &[full()],
            &none,
        );
        m.on_tick(0, &store).await;
        let CmdEnv::Clean(env) = &runner.calls()[0].env;
        let keys: Vec<&str> = env.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(
            keys,
            [
                "HOME",
                "PATH",
                "GH_PROMPT_DISABLED",
                "GH_NO_UPDATE_NOTIFIER",
                "NO_COLOR"
            ]
        );
    }

    #[tokio::test]
    async fn it_polls_every_10_ticks_and_in_series_in_the_order_of_the_config() {
        let repos = [
            repo(Forge::Github, "a/b"),
            repo(Forge::Gitlab, "g/p"),
            repo(Forge::Github, "c/d"),
        ];
        let runner = FakeRunner::new((0..9).map(|_| FakeRunner::ok("[]")).collect());
        let store = AlertStore::new();
        let mut m = monitor(&runner, &repos);
        for n in 0..=25 {
            m.on_tick(n, &store).await;
        }
        // n = 0, 10 y 20: tres pasadas de tres repositorios.
        let flat: Vec<String> = runner.argvs().into_iter().map(|a| a[3].clone()).collect();
        assert_eq!(
            flat,
            [
                "--repo=a/b",
                "--repo=g/p",
                "--repo=c/d",
                "--repo=a/b",
                "--repo=g/p",
                "--repo=c/d",
                "--repo=a/b",
                "--repo=g/p",
                "--repo=c/d",
            ]
        );
    }

    #[tokio::test]
    async fn no_repos_means_no_commands() {
        let runner = FakeRunner::new(vec![]);
        let store = AlertStore::new();
        let mut m = monitor(&runner, &[]);
        for n in 0..30 {
            m.on_tick(n, &store).await;
        }
        assert!(runner.calls().is_empty());
        assert!(store.snapshot().is_empty());
    }

    #[tokio::test]
    async fn no_argv_outside_the_expected_ones_in_a_long_run() {
        let repos: Vec<WatchRepo> = (0..10)
            .map(|i| {
                if i % 2 == 0 {
                    repo(Forge::Github, &format!("dueno-{i}/repo.{i}"))
                } else {
                    repo(Forge::Gitlab, &format!("grupo/sub_{i}/p-{i}"))
                }
            })
            .collect();
        // Respuestas de todo tipo: ok, basura, error, plazo.
        let outs: Vec<CmdOutput> = (0..60)
            .map(|i| match i % 5 {
                0 => FakeRunner::ok("[]"),
                1 => FakeRunner::ok("basura"),
                2 => exit(1),
                3 => timed_out(),
                _ => exit(2),
            })
            .collect();
        let runner = FakeRunner::new(outs);
        let store = AlertStore::new();
        let mut m = monitor(&runner, &repos);
        for n in 0..60 {
            m.on_tick(n, &store).await;
        }
        let allowed: Vec<Vec<String>> = repos
            .iter()
            .map(|r| match r.forge() {
                Forge::Github => [
                    prog("gh").as_str(),
                    "run",
                    "list",
                    &format!("--repo={}", r.path()),
                    "--limit=10",
                    "--json=databaseId,conclusion,workflowName,headBranch",
                ]
                .map(str::to_owned)
                .to_vec(),
                Forge::Gitlab => [
                    prog("glab").as_str(),
                    "ci",
                    "list",
                    &format!("--repo={}", r.path()),
                    "--per-page=10",
                    "--output=json",
                ]
                .map(str::to_owned)
                .to_vec(),
            })
            .collect();
        let got = runner.argvs();
        assert_eq!(got.len(), 60, "6 pasadas de 10 repositorios");
        for (i, argv) in got.iter().enumerate() {
            assert_eq!(argv, &allowed[i % 10], "llamada {i}");
        }
        for call in runner.calls() {
            assert_eq!(call.timeout, Duration::from_secs(30));
            assert_eq!(call.mode, CmdMode::CaptureUpTo(64 * 1024));
        }
    }

    // ---- los avisos ----

    #[tokio::test]
    async fn the_first_pass_does_not_alert() {
        let json = String::from_utf8(fixture("gh_runs.json")).expect("utf8");
        let runner = FakeRunner::new(vec![FakeRunner::ok(&json)]);
        let store = AlertStore::new();
        let mut m = monitor(&runner, &[repo(Forge::Github, "a/b")]);
        m.on_tick(0, &store).await;
        assert!(store.snapshot().is_empty(), "{:?}", texts(&store));
    }

    #[tokio::test]
    async fn a_new_failure_alerts_once_even_if_it_comes_twice() {
        let runner = FakeRunner::new(vec![
            FakeRunner::ok(&gh_json(&[(1, "success")])),
            FakeRunner::ok(&gh_json(&[(2, "failure"), (1, "success")])),
            FakeRunner::ok(&gh_json(&[(2, "failure"), (1, "success")])),
        ]);
        let store = AlertStore::new();
        let mut m = monitor(&runner, &[repo(Forge::Github, "a/b")]);
        m.on_tick(0, &store).await;
        m.on_tick(10, &store).await;
        assert_eq!(
            texts(&store),
            vec![(Level::Warn, "Falló «CI» en a/b (main)".to_owned())]
        );
        // El mismo fallo otra vez: el id ya está visto. Se quita el aviso para que no lo tape el
        // anti-duplicados del almacén.
        let id = store.snapshot()[0].id;
        assert!(store.dismiss(id));
        m.on_tick(20, &store).await;
        assert!(store.snapshot().is_empty(), "no se repite");
    }

    #[tokio::test]
    async fn a_new_success_does_not_alert() {
        let runner = FakeRunner::new(vec![
            FakeRunner::ok(&gh_json(&[(1, "failure")])),
            FakeRunner::ok(&gh_json(&[(2, "success"), (1, "failure")])),
        ]);
        let store = AlertStore::new();
        let mut m = monitor(&runner, &[repo(Forge::Github, "a/b")]);
        m.on_tick(0, &store).await;
        m.on_tick(10, &store).await;
        assert!(store.snapshot().is_empty());
    }

    #[tokio::test]
    async fn every_kind_of_gh_failure_alerts_but_not_the_rest() {
        let base = FakeRunner::ok(&gh_json(&[(1, "success")]));
        let all = r#"[
            {"conclusion":"failure","databaseId":10,"headBranch":"m","workflowName":"F"},
            {"conclusion":"timed_out","databaseId":11,"headBranch":"m","workflowName":"T"},
            {"conclusion":"startup_failure","databaseId":12,"headBranch":"m","workflowName":"S"},
            {"conclusion":"cancelled","databaseId":13,"headBranch":"m","workflowName":"C"},
            {"conclusion":"skipped","databaseId":14,"headBranch":"m","workflowName":"K"},
            {"conclusion":"","databaseId":15,"headBranch":"m","workflowName":"P"},
            {"conclusion":"success","databaseId":16,"headBranch":"m","workflowName":"O"}
        ]"#;
        let runner = FakeRunner::new(vec![base, FakeRunner::ok(all)]);
        let store = AlertStore::new();
        let mut m = monitor(&runner, &[repo(Forge::Github, "a/b")]);
        m.on_tick(0, &store).await;
        m.on_tick(10, &store).await;
        // Un solo aviso por repositorio y sondeo (M4 de la G2), con el más nuevo; `P` está en curso.
        let got: Vec<String> = texts(&store).into_iter().map(|(_, t)| t).collect();
        assert_eq!(got, ["Fallaron 3 pipelines en a/b; el último, «F» (m)"]);
    }

    #[tokio::test]
    async fn a_glab_failure_names_the_pipeline_when_it_has_no_name() {
        let first = r#"[{"id":1,"name":"build","ref":"main","status":"success"}]"#;
        let second = r#"[
            {"id":3,"ref":"fix/x","status":"failed"},
            {"id":2,"name":"build","ref":"main","status":"failed"},
            {"id":1,"name":"build","ref":"main","status":"success"}
        ]"#;
        let runner = FakeRunner::new(vec![FakeRunner::ok(first), FakeRunner::ok(second)]);
        let store = AlertStore::new();
        let mut m = monitor(&runner, &[repo(Forge::Gitlab, "g/sub/p")]);
        m.on_tick(0, &store).await;
        m.on_tick(10, &store).await;
        assert_eq!(
            texts(&store),
            vec![(
                Level::Warn,
                "Fallaron 2 pipelines en g/sub/p; el último, «pipeline #3» (fix/x)".to_owned()
            )]
        );
    }

    #[tokio::test]
    async fn each_repo_keeps_its_own_baseline() {
        let runner = FakeRunner::new(vec![
            FakeRunner::ok(&gh_json(&[(1, "failure")])), // a/b, base
            FakeRunner::ok(&gh_json(&[(1, "failure")])), // c/d, base: el mismo id 1, otro repo
            FakeRunner::ok(&gh_json(&[(1, "failure")])), // a/b: nada nuevo
            FakeRunner::ok(&gh_json(&[(2, "failure"), (1, "failure")])), // c/d: el 2 es nuevo
        ]);
        let store = AlertStore::new();
        let mut m = monitor(
            &runner,
            &[repo(Forge::Github, "a/b"), repo(Forge::Github, "c/d")],
        );
        m.on_tick(0, &store).await;
        m.on_tick(10, &store).await;
        assert_eq!(
            texts(&store),
            vec![(Level::Warn, "Falló «CI» en c/d (main)".to_owned())]
        );
    }

    #[tokio::test]
    async fn a_hostile_workflow_name_is_cleaned_and_clipped() {
        let evil = format!(
            "A\u{0007}\u{001b}[31m\u{202e}B\u{200b}\n{}",
            "x".repeat(10_240)
        );
        let json = serde_json::json!([{
            "conclusion": "failure", "databaseId": 2, "headBranch": "m\u{0000}ain",
            "workflowName": evil,
        }])
        .to_string();
        let runner = FakeRunner::new(vec![
            FakeRunner::ok(&gh_json(&[(1, "success")])),
            FakeRunner::ok(&json),
        ]);
        let store = AlertStore::new();
        let mut m = monitor(&runner, &[repo(Forge::Github, "a/b")]);
        m.on_tick(0, &store).await;
        m.on_tick(10, &store).await;

        let alerts = texts(&store);
        assert_eq!(alerts.len(), 1);
        let (level, text) = &alerts[0];
        assert_eq!(*level, Level::Warn);
        assert!(!text.chars().any(dayana_common::is_unsafe_char), "{text:?}");
        assert!(text.chars().count() <= 300, "{}", text.chars().count());
        let clipped = clip(&evil);
        assert_eq!(clipped.chars().count(), 80);
        assert_eq!(text, &format!("Falló «{clipped}» en a/b (main)"));
        assert!(!text.contains('\u{0000}'));
    }

    #[tokio::test]
    async fn without_glab_there_is_a_single_info_alert_even_after_two_polls() {
        let (log, _guard) = capture();
        let runner = FakeRunner::new(vec![]);
        let store = AlertStore::new();
        let repos = [repo(Forge::Gitlab, "g/p"), repo(Forge::Gitlab, "h/q")];
        let mut m = monitor_in(&runner, &repos, &bin_dir(&["gh"]));
        m.on_tick(0, &store).await;
        let first = texts(&store);
        assert_eq!(first.len(), 1, "{first:?}");
        assert_eq!(first[0].0, Level::Info);
        assert!(
            first[0].1.starts_with("No puedo vigilar gitlab:"),
            "{first:?}"
        );
        assert!(first[0].1.ends_with("falta glab"), "{first:?}");

        // Si el usuario lo descarta, el segundo sondeo no lo vuelve a sacar.
        assert!(store.dismiss(store.snapshot()[0].id));
        m.on_tick(10, &store).await;
        assert!(store.snapshot().is_empty(), "{:?}", texts(&store));
        assert!(runner.calls().is_empty(), "sin programa no se lanza nada");
        // M3 de la G2: también queda en el registro, una vez por repositorio.
        assert_eq!(log.warns_for("gitlab:g/p"), 1);
        assert_eq!(log.warns_for("gitlab:h/q"), 1);
    }

    #[tokio::test]
    async fn a_missing_glab_does_not_block_the_github_repos() {
        let runner = FakeRunner::new(vec![
            FakeRunner::ok(&gh_json(&[(1, "success")])),
            FakeRunner::ok(&gh_json(&[(2, "failure"), (1, "success")])),
        ]);
        let store = AlertStore::new();
        let mut m = monitor_in(
            &runner,
            &[repo(Forge::Gitlab, "g/p"), repo(Forge::Github, "a/b")],
            &bin_dir(&["gh"]),
        );
        m.on_tick(0, &store).await;
        m.on_tick(10, &store).await;
        let got = texts(&store);
        assert_eq!(got.len(), 2, "{got:?}");
        assert!(got.contains(&(Level::Warn, "Falló «CI» en a/b (main)".to_owned())));
        assert_eq!(runner.calls().len(), 2, "gh se sondea igualmente");
    }

    #[tokio::test]
    async fn glab_is_found_in_the_first_folder_that_has_it() {
        let runner = FakeRunner::new(vec![FakeRunner::ok("[]")]);
        let store = AlertStore::new();
        let empty = bin_dir(&["otro"]);
        let with = bin_dir(&["gh", "glab"]);
        let mut m = PipelineMonitor::new(
            runner.clone(),
            &[repo(Forge::Gitlab, "g/p")],
            home(),
            &[empty, with.clone()],
            &lookup,
        );
        m.on_tick(0, &store).await;
        assert_eq!(runner.argvs()[0][0], with.join("glab").to_string_lossy());
        assert!(store.snapshot().is_empty());
    }

    #[tokio::test]
    async fn garbage_json_warns_and_never_alerts() {
        let (log, _guard) = capture();
        let r = repo(Forge::Github, "basura-json/r1");
        let runner = FakeRunner::new(vec![
            FakeRunner::ok("<html>502 Bad Gateway</html>"),
            FakeRunner::ok(r#"{"message":"rate limited"}"#),
        ]);
        let store = AlertStore::new();
        let mut m = monitor(&runner, &[r]);
        m.on_tick(0, &store).await;
        assert!(store.snapshot().is_empty());
        assert_eq!(log.warns_for("github:basura-json/r1"), 1);
        m.on_tick(10, &store).await;
        assert!(store.snapshot().is_empty());
    }

    #[tokio::test]
    async fn a_failing_poll_warns_once_per_repo_until_the_next_success() {
        let (log, _guard) = capture();
        let r = repo(Forge::Github, "warn-una-vez/r2");
        let name = "github:warn-una-vez/r2";
        let runner = FakeRunner::new(vec![
            FakeRunner::ok(&gh_json(&[(1, "success")])), // base
            exit(1),
            timed_out(),
            exit(4),
            FakeRunner::ok(&gh_json(&[(1, "success")])), // vuelve
            exit(1),
            exit(1),
        ]);
        let store = AlertStore::new();
        let mut m = monitor(&runner, &[r]);
        m.on_tick(0, &store).await;
        assert_eq!(log.warns_for(name), 0);
        for n in [10, 20, 30] {
            m.on_tick(n, &store).await;
        }
        assert_eq!(log.warns_for(name), 1, "tres fallos seguidos, un solo warn");
        // SF M4 del cierre de F5: al tercero seguido, un aviso en la isla (uno por racha).
        assert_eq!(
            texts(&store),
            [(Level::Warn, format!("No puedo comprobar {name}"))]
        );
        m.on_tick(40, &store).await; // éxito: rearma
        assert_eq!(log.warns_for(name), 1);
        assert!(
            log.text().contains("los pipelines vuelven a leerse"),
            "{}",
            log.text()
        );
        m.on_tick(50, &store).await;
        m.on_tick(60, &store).await;
        assert_eq!(log.warns_for(name), 2, "tras el éxito, un warn más");
        assert_eq!(
            store.snapshot().len(),
            1,
            "dos fallos no avisan: {:?}",
            texts(&store)
        );
    }

    #[tokio::test]
    async fn the_failing_warn_is_per_repo() {
        let (log, _guard) = capture();
        let runner = FakeRunner::new(vec![exit(1), exit(1), exit(1), exit(1)]);
        let store = AlertStore::new();
        let mut m = monitor(
            &runner,
            &[
                repo(Forge::Github, "por-repo/uno"),
                repo(Forge::Github, "por-repo/dos"),
            ],
        );
        m.on_tick(0, &store).await;
        m.on_tick(10, &store).await;
        assert_eq!(log.warns_for("github:por-repo/uno"), 1);
        assert_eq!(log.warns_for("github:por-repo/dos"), 1);
        assert!(store.snapshot().is_empty());
    }

    #[tokio::test]
    async fn a_failed_poll_does_not_set_the_baseline() {
        let runner = FakeRunner::new(vec![
            exit(1),
            // El primer sondeo CORRECTO es la base, aunque traiga un fallo.
            FakeRunner::ok(&gh_json(&[(1, "failure")])),
            FakeRunner::ok(&gh_json(&[(2, "failure"), (1, "failure")])),
        ]);
        let store = AlertStore::new();
        let mut m = monitor(&runner, &[repo(Forge::Github, "a/b")]);
        m.on_tick(0, &store).await;
        m.on_tick(10, &store).await;
        assert!(store.snapshot().is_empty(), "{:?}", texts(&store));
        m.on_tick(20, &store).await;
        assert_eq!(texts(&store).len(), 1);
    }

    #[tokio::test]
    async fn a_missing_gh_warns_once_but_does_not_alert_nor_launch() {
        let (log, _guard) = capture();
        let runner = FakeRunner::new(vec![]);
        let store = AlertStore::new();
        let mut m = monitor_in(
            &runner,
            &[repo(Forge::Github, "sin-gh/r3")],
            &bin_dir(&["glab"]),
        );
        m.on_tick(0, &store).await;
        m.on_tick(10, &store).await;
        assert!(store.snapshot().is_empty());
        assert!(runner.calls().is_empty());
        assert_eq!(log.warns_for("github:sin-gh/r3"), 1);
    }

    // ---- G2 de F5-U04: A1, M1, M4 y M6 ----

    #[tokio::test]
    async fn gh_in_progress_then_failed_alerts_once() {
        let runner = FakeRunner::new(vec![
            FakeRunner::ok(&gh_json(&[(1, "success")])),
            FakeRunner::ok(&gh_json(&[(2, ""), (1, "success")])),
            FakeRunner::ok(&gh_json(&[(2, "failure"), (1, "success")])),
            FakeRunner::ok(&gh_json(&[(2, "failure"), (1, "success")])),
        ]);
        let store = AlertStore::new();
        let mut m = monitor(&runner, &[repo(Forge::Github, "a/b")]);
        m.on_tick(0, &store).await;
        m.on_tick(10, &store).await;
        assert!(store.snapshot().is_empty());
        m.on_tick(20, &store).await;
        assert_eq!(
            texts(&store),
            vec![(Level::Warn, "Falló «CI» en a/b (main)".to_owned())]
        );
        assert!(store.dismiss(store.snapshot()[0].id));
        m.on_tick(30, &store).await;
        assert!(store.snapshot().is_empty(), "una sola vez");
    }

    #[tokio::test]
    async fn glab_running_then_failed_alerts_once() {
        let at = |status: &str| {
            format!(r#"[{{"id":7,"name":"build","ref":"main","status":"{status}"}}]"#)
        };
        let runner = FakeRunner::new(vec![
            FakeRunner::ok("[]"),
            FakeRunner::ok(&at("running")),
            FakeRunner::ok(&at("failed")),
        ]);
        let store = AlertStore::new();
        let mut m = monitor(&runner, &[repo(Forge::Gitlab, "g/p")]);
        for n in [0, 10, 20] {
            m.on_tick(n, &store).await;
        }
        assert_eq!(
            texts(&store),
            vec![(Level::Warn, "Falló «build» en g/p (main)".to_owned())]
        );
    }

    #[tokio::test]
    async fn in_progress_in_the_baseline_then_failed_alerts_once() {
        let runner = FakeRunner::new(vec![
            FakeRunner::ok(&gh_json(&[(1, "")])),
            FakeRunner::ok(&gh_json(&[(1, "failure")])),
        ]);
        let store = AlertStore::new();
        let mut m = monitor(&runner, &[repo(Forge::Github, "a/b")]);
        m.on_tick(0, &store).await;
        m.on_tick(10, &store).await;
        assert_eq!(texts(&store).len(), 1, "{:?}", texts(&store));
    }

    #[tokio::test]
    async fn a_batch_of_failures_is_one_alert_and_keeps_the_other_alerts() {
        let ten: Vec<(u64, &str)> = (2..12).map(|id| (id, "failure")).collect();
        let runner = FakeRunner::new(vec![
            FakeRunner::ok(&gh_json(&[(1, "success")])),
            FakeRunner::ok(&gh_json(&ten)),
        ]);
        let store = AlertStore::new();
        for t in [
            "Batería al 20 %",
            "Disco al 91 % en /home",
            "Recordatorio: pan",
        ] {
            store.push(Level::Warn, t);
        }
        let mut m = monitor(&runner, &[repo(Forge::Github, "a/b")]);
        m.on_tick(0, &store).await;
        m.on_tick(10, &store).await;
        let got: Vec<String> = texts(&store).into_iter().map(|(_, t)| t).collect();
        assert_eq!(
            got,
            [
                "Batería al 20 %",
                "Disco al 91 % en /home",
                "Recordatorio: pan",
                "Fallaron 10 pipelines en a/b; el último, «CI» (main)"
            ]
        );
    }

    #[tokio::test]
    async fn every_kind_of_failed_poll_warns_and_never_alerts() {
        let (log, _guard) = capture();
        let name = "github:clases-de-fallo/r4";
        let ok = || FakeRunner::ok(&gh_json(&[(1, "success")]));
        let bad = [
            CmdOutput {
                launch_error: Some("no se pudo lanzar `gh`: no encontrado".to_owned()),
                exit_code: None,
                ..FakeRunner::ok("")
            },
            CmdOutput {
                signal: Some(9),
                exit_code: None,
                ..FakeRunner::ok("")
            },
            CmdOutput {
                cancelled: true,
                exit_code: None,
                ..FakeRunner::ok("")
            },
            CmdOutput {
                exit_code: None,
                ..FakeRunner::ok("")
            },
        ];
        let mut outs = Vec::new();
        for b in bad {
            outs.push(ok());
            outs.push(b);
        }
        let runner = FakeRunner::new(outs);
        let store = AlertStore::new();
        let mut m = monitor(&runner, &[repo(Forge::Github, "clases-de-fallo/r4")]);
        for n in 0..8 {
            m.on_tick(n * 10, &store).await;
        }
        assert_eq!(
            log.warns_for(name),
            4,
            "un warn por clase (rearmado por el éxito)"
        );
        assert!(store.snapshot().is_empty(), "{:?}", texts(&store));
    }

    #[tokio::test]
    async fn the_stderr_of_gh_never_reaches_the_log() {
        // M1 de la G2: recortado, un token a medias escaparía al filtro del registro.
        let (log, _guard) = capture();
        let runner = FakeRunner::new(vec![CmdOutput {
            exit_code: Some(1),
            stderr: b"HTTP 401: token ghp_SECRETO_A_MEDIAS".to_vec(),
            ..FakeRunner::ok("")
        }]);
        let store = AlertStore::new();
        let mut m = monitor(&runner, &[repo(Forge::Github, "sin-stderr/r5")]);
        m.on_tick(0, &store).await;
        assert_eq!(log.warns_for("github:sin-stderr/r5"), 1);
        assert!(!log.text().contains("SECRETO"), "{}", log.text());
    }

    #[tokio::test]
    async fn a_cut_output_warns_that_it_was_cut_and_never_alerts() {
        let (log, _guard) = capture();
        let runner = FakeRunner::new(vec![CmdOutput {
            discarded_bytes: 100,
            ..FakeRunner::ok(r#"[{"conclusion":"failure","databaseId":1,"headBra"#)
        }]);
        let store = AlertStore::new();
        let mut m = monitor(&runner, &[repo(Forge::Github, "recortada/r6")]);
        m.on_tick(0, &store).await;
        assert_eq!(log.warns_for("github:recortada/r6"), 1);
        assert!(log.text().contains("salida recortada"), "{}", log.text());
        assert!(store.snapshot().is_empty());
    }

    #[tokio::test]
    async fn control_characters_in_the_branch_are_cleaned() {
        let gh = serde_json::json!([{
            "conclusion": "failure", "databaseId": 2, "headBranch": "ma\u{1b}i\u{202e}n\n",
            "workflowName": "CI",
        }])
        .to_string();
        let glab = serde_json::json!([{
            "id": 2, "name": "build", "ref": "de\u{0007}v\u{200b}", "status": "failed",
        }])
        .to_string();
        let runner = FakeRunner::new(vec![
            FakeRunner::ok("[]"),
            FakeRunner::ok("[]"),
            FakeRunner::ok(&gh),
            FakeRunner::ok(&glab),
        ]);
        let store = AlertStore::new();
        let mut m = monitor(
            &runner,
            &[repo(Forge::Github, "a/b"), repo(Forge::Gitlab, "g/p")],
        );
        m.on_tick(0, &store).await;
        m.on_tick(10, &store).await;
        let got: Vec<String> = texts(&store).into_iter().map(|(_, t)| t).collect();
        assert_eq!(
            got,
            ["Falló «CI» en a/b (main)", "Falló «build» en g/p (dev)"]
        );
    }

    // ---- A3 de la G2: la rama del `select!` ----

    #[test]
    fn only_multiples_of_10_reach_the_branch() {
        let (tx, mut rx) = tokio::sync::watch::channel(0_u64);
        rx.mark_unchanged();
        for n in [1, 9, 11, 19] {
            send_pipeline_tick(&tx, n);
            assert!(!rx.has_changed().expect("abierto"), "{n}");
        }
        for n in [0, 10, 20] {
            send_pipeline_tick(&tx, n);
            assert!(rx.has_changed().expect("abierto"), "{n}");
            assert_eq!(*rx.borrow_and_update(), n);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn the_branch_polls_on_10_not_on_11_and_a_long_poll_does_not_lose_the_next_one() {
        let outs: Vec<CmdOutput> = (0..4).map(|_| FakeRunner::ok("[]")).collect();
        // Cada sondeo tarda 90 s (tiempo de tokio, en pausa).
        let runner = FakeRunner::new(outs).with_delay(Duration::from_secs(90));
        let store = AlertStore::new();
        let m = monitor(&runner, &[repo(Forge::Github, "a/b")]);
        let (tx, rx) = tokio::sync::watch::channel(0_u64);
        let branch = tokio::spawn(pipeline_branch(rx, m, Arc::clone(&store)));
        let step = |s| tokio::time::sleep(Duration::from_secs(s));

        send_pipeline_tick(&tx, 10);
        step(1).await;
        assert_eq!(runner.calls().len(), 1, "el 10 sondea");
        step(100).await;
        send_pipeline_tick(&tx, 11);
        step(100).await;
        assert_eq!(runner.calls().len(), 1, "el 11 no");

        // Mientras sondea el 20 llegan el 21, el 22… y el 30: el 30 no se pierde.
        send_pipeline_tick(&tx, 20);
        step(1).await;
        assert_eq!(runner.calls().len(), 2);
        for n in [21, 22, 30, 31, 32] {
            send_pipeline_tick(&tx, n);
        }
        step(200).await;
        assert_eq!(runner.calls().len(), 3, "el 30 sondea al acabar el 20");
        assert!(!branch.is_finished());
        branch.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn without_repos_the_branch_does_nothing_and_never_ends() {
        let runner = FakeRunner::new(vec![]);
        let store = AlertStore::new();
        let (tx, rx) = tokio::sync::watch::channel(0_u64);
        let branch = tokio::spawn(pipeline_branch(
            rx,
            monitor(&runner, &[]),
            Arc::clone(&store),
        ));
        send_pipeline_tick(&tx, 10);
        drop(tx);
        tokio::time::sleep(Duration::from_secs(3600)).await;
        assert!(!branch.is_finished());
        assert!(runner.calls().is_empty());
        branch.abort();
    }

    /// A1 del cierre de F5: otro fallo del mismo workflow en la misma rama (otro id) da el mismo
    /// texto, y se ve y se dice otra vez.
    #[tokio::test]
    async fn a_second_failure_with_the_same_text_is_shown_and_said_again() {
        let runner = FakeRunner::new(vec![
            FakeRunner::ok(&gh_json(&[(1, "success")])),
            FakeRunner::ok(&gh_json(&[(2, "failure"), (1, "success")])),
            FakeRunner::ok(&gh_json(&[(3, "failure"), (2, "failure")])),
        ]);
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        let store = AlertStore::with_announcer(tx);
        let mut m = monitor(&runner, &[repo(Forge::Github, "a/b")]);
        for n in [0, 10, 20] {
            m.on_tick(n, &store).await;
        }
        let mut said = Vec::new();
        while let Ok(t) = rx.try_recv() {
            said.push(t);
        }
        assert_eq!(
            said,
            ["Falló «CI» en a/b (main)", "Falló «CI» en a/b (main)"]
        );
        assert_eq!(store.snapshot().len(), 1);
    }
}

// =====================================================================================
// MB-04 (RF-08.11, CC-07.4, MB.2): qué fuentes de aviso se encienden según `[alerts]` y `[apps]`.
//
// CONTRATO que fijan estas pruebas (para `gan-generator`), todo en `dayana::alerts`:
// - `Sources { battery: bool, disk: bool, speak: bool, repos: Vec<WatchRepo> }`
//   (`Debug`, `Clone`, `PartialEq`, `Eq`; campos públicos).
// - `alert_sources(alerts: &AlertsConfig, off: AppsOff) -> Sources`, pura. `battery`, `disk` y `speak`
//   salen tal cual de `AlertsConfig`; `repos` es `watch_repos` SIN los de una forja apagada en
//   `[apps]` (`App::Github` / `App::Gitlab`), en el mismo orden. `off` es el conjunto de las
//   APAGADAS (`Config::apps_off()`): `AppsOff::ALL` (config ilegible) deja `repos` vacío.
// - `battery_branch_if(on: bool, connect, alerts) -> Infallible`: con `on` igual que `battery_branch`;
//   con `false` NO llama nunca a `connect` y queda pendiente para siempre.
// - `DiskWatch::off() -> DiskWatch`: su `measure()` no hace `statvfs` y da `vec![]`.
// - `announcing_store_if(speak: bool, quiet) -> (Arc<AlertStore>, mpsc::Receiver<String>)`: con
//   `false` el almacén NO lleva anunciador (se ve, no se dice) y el receptor no recibe nunca.
// - `main.rs::serve` llama una vez a `alert_sources(loaded.alerts(), loaded.apps_off())` y pasa:
//   `speak` a `announcing_store_if` (:263), `repos` a `PipelineMonitor::new` (:433), `disk` para
//   elegir `DiskWatch::new()` o `off()` (:427) y `battery` a `battery_branch_if` (:491).
// =====================================================================================
mod mb04 {
    use std::cell::Cell;
    use std::time::Duration;

    use dayana::alerts::{
        AlertStore, DiskWatch, Level, Sources, alert_sources, announcing_store_if,
        battery_branch_if,
    };
    use dayana_common::config::{AlertsConfig, App, AppsOff, Forge, WatchRepo};

    fn repo(forge: Forge, path: &str) -> WatchRepo {
        WatchRepo::new(forge, path).expect("repositorio válido")
    }

    fn two_repos() -> AlertsConfig {
        AlertsConfig {
            watch_repos: vec![repo(Forge::Github, "a/b"), repo(Forge::Gitlab, "c/d")],
            ..AlertsConfig::default()
        }
    }

    #[test]
    fn by_default_everything_is_on_as_today() {
        let cfg = two_repos();
        let s = alert_sources(&cfg, AppsOff::default());
        assert_eq!(
            s,
            Sources {
                battery: true,
                disk: true,
                speak: true,
                repos: cfg.watch_repos.clone(),
                skipped: Vec::new(),
            }
        );
    }

    #[test]
    fn each_switch_turns_off_only_its_source() {
        let on = |c: AlertsConfig| alert_sources(&c, AppsOff::default());
        let base = AlertsConfig::default();
        let s = on(AlertsConfig {
            battery: false,
            ..base.clone()
        });
        assert!(!s.battery && s.disk && s.speak);
        let s = on(AlertsConfig {
            disk: false,
            ..base.clone()
        });
        assert!(s.battery && !s.disk && s.speak);
        let s = on(AlertsConfig {
            speak: false,
            ..base
        });
        assert!(s.battery && s.disk && !s.speak);
    }

    #[test]
    fn a_forge_off_in_apps_drops_only_its_repos_in_order() {
        let cfg = AlertsConfig {
            watch_repos: vec![
                repo(Forge::Github, "a/b"),
                repo(Forge::Gitlab, "c/d"),
                repo(Forge::Github, "e/f"),
            ],
            ..AlertsConfig::default()
        };
        let gh_off = alert_sources(&cfg, AppsOff::default().with(App::Github));
        assert_eq!(gh_off.repos, vec![repo(Forge::Gitlab, "c/d")]);
        let gl_off = alert_sources(&cfg, AppsOff::default().with(App::Gitlab));
        assert_eq!(
            gl_off.repos,
            vec![repo(Forge::Github, "a/b"), repo(Forge::Github, "e/f")]
        );
        let both = AppsOff::default().with(App::Github).with(App::Gitlab);
        assert!(alert_sources(&cfg, both).repos.is_empty());
    }

    /// G2 (SF ALTO): lo que se descarta queda en `skipped`, en orden, para que se pueda registrar.
    #[test]
    fn the_dropped_repos_are_kept_in_skipped_in_order() {
        let cfg = AlertsConfig {
            watch_repos: vec![
                repo(Forge::Github, "a/b"),
                repo(Forge::Gitlab, "c/d"),
                repo(Forge::Github, "e/f"),
            ],
            ..AlertsConfig::default()
        };
        let gh_off = alert_sources(&cfg, AppsOff::default().with(App::Github));
        assert_eq!(
            gh_off.skipped,
            vec![repo(Forge::Github, "a/b"), repo(Forge::Github, "e/f")]
        );
        assert!(alert_sources(&cfg, AppsOff::default()).skipped.is_empty());
        assert_eq!(alert_sources(&cfg, AppsOff::ALL).skipped, cfg.watch_repos);
    }

    /// G2 (PT M2, SF M3): sin `config.toml` legible, todas las apps apagadas (R-65), con su aviso.
    #[test]
    fn loaded_apps_off_is_all_when_the_config_is_broken() {
        let h = super::home();
        super::write(&h.paths.config_file, "esto no es toml [[[", 0o644);
        super::write(&h.paths.secrets_file, "", 0o600);
        let loaded = super::load_degraded(&h.paths);
        assert!(!loaded.warnings().is_empty());
        assert_eq!(loaded.apps_off(), AppsOff::ALL);

        super::write(&h.paths.config_file, super::GOOD_CONFIG, 0o644);
        assert_eq!(
            super::load_degraded(&h.paths).apps_off(),
            AppsOff::default()
        );
    }

    #[test]
    fn an_unrelated_app_off_keeps_the_repos() {
        let cfg = two_repos();
        let s = alert_sources(&cfg, AppsOff::default().with(App::Music));
        assert_eq!(s.repos, cfg.watch_repos);
    }

    /// R-65: con `[apps]` ilegible (todas apagadas) no se vigila ninguna forja.
    #[test]
    fn unreadable_apps_fail_closed_for_repos() {
        let s = alert_sources(&two_repos(), AppsOff::ALL);
        assert!(s.repos.is_empty());
        assert!(
            s.battery && s.disk && s.speak,
            "los interruptores no dependen de [apps]"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn battery_off_never_connects_to_upower() {
        let store = AlertStore::new();
        let tries = Cell::new(0u32);
        let branch = battery_branch_if(
            false,
            || {
                tries.set(tries.get() + 1);
                async { Err(zbus::Error::Failure("sin bus".into())) }
            },
            store.clone(),
        );
        let ended = tokio::time::timeout(Duration::from_secs(3600), branch).await;
        assert!(ended.is_err(), "la rama no debe terminar nunca");
        assert_eq!(
            tries.get(),
            0,
            "con battery = false no hay ninguna conexión"
        );
        assert!(store.snapshot().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn battery_on_still_connects() {
        let store = AlertStore::new();
        let tries = Cell::new(0u32);
        let branch = battery_branch_if(
            true,
            || {
                tries.set(tries.get() + 1);
                async { Err(zbus::Error::Failure("sin bus".into())) }
            },
            store,
        );
        assert!(
            tokio::time::timeout(Duration::from_secs(1), branch)
                .await
                .is_err()
        );
        assert!(tries.get() >= 1);
    }

    #[test]
    fn disk_off_measures_nothing_and_on_still_does() {
        assert!(DiskWatch::off().measure().is_empty());
        assert!(
            !DiskWatch::new().measure().is_empty(),
            "el disco encendido sigue midiendo / y /home"
        );
    }

    #[tokio::test]
    async fn speak_off_shows_alerts_but_never_says_them() {
        let (store, mut rx) = announcing_store_if(false, |_| {});
        store.push(Level::Warn, "Batería: cargador desconectado");
        assert_eq!(store.snapshot().len(), 1, "el aviso se ve");
        assert!(rx.try_recv().is_err(), "pero no llega al anunciador");
    }

    /// Con `speak = false` el canal de la voz sigue abierto: vacío, no cerrado (la voz no lo toma
    /// por un anunciador caído).
    #[tokio::test]
    async fn speak_off_keeps_the_voice_channel_open() {
        let (store, mut rx) = announcing_store_if(false, |_| {});
        store.push(Level::Warn, "Disco al 95 % en /home");
        assert_eq!(
            rx.try_recv(),
            Err(tokio::sync::mpsc::error::TryRecvError::Empty)
        );
    }

    #[tokio::test]
    async fn speak_on_says_alerts_and_keeps_the_quiet_ones_silent() {
        let (store, mut rx) = announcing_store_if(true, |a| a.push(Level::Info, "del arranque"));
        assert_eq!(store.snapshot().len(), 1);
        assert!(rx.try_recv().is_err(), "lo de `quiet` solo se ve");
        store.push(Level::Info, "dicho");
        assert_eq!(rx.try_recv().ok().as_deref(), Some("dicho"));
    }
}
