//! MB-08b (RF-06.7, RF-05, ADR-45): `VoiceCatalog`, `DownloadVoice` y `DeleteVoice` por D-Bus. zbus de
//! verdad sobre `UnixStream::pair()` (`crate::test_pipe`), sin bus; la clase del emisor la fija
//! `test_caller` y «la ventana se fue» es `test_gone`. La red es un servidor local en 127.0.0.1 (el
//! `test_server` de proveedores atiende una sola conexión y aquí hacen falta el catálogo y los dos
//! archivos). Se declara desde `dbus.rs` (`#[cfg(test)] #[path] mod`). La tabla de quién llama,
//! también en `tests/security_callers.rs` y `policy/caller.rs`.
//!
//! CONTRATO que fijan estas pruebas (para `gan-generator`):
//! - Solo `Window`; el resto, `AccessDenied` ANTES que los argumentos y que el estado, sin llegar a
//!   `Voices` (ni red, ni borrado).
//! - Sin `with_voices`, los tres métodos dan `Failed`.
//! - `VoiceCatalog`: solo las voces `es`; de una en una (la segunda a la vez, `LimitsExceeded`).
//! - `voice_error_to_dbus`: `InvalidKey` → `InvalidArgs`; `Busy`, `TooLarge`, `NoSpace` →
//!   `LimitsExceeded`; el resto → `Failed`. Un texto fijo y distinto por variante, sin citar la
//!   clave, la URL ni la ruta que lleve el error; `Fetch`, `TooLarge` y `Cancelled` nombran la
//!   operación (catálogo o descarga).
//! - `VoiceCatalog`: si la ventana se va o el demonio se cierra, se cancela (texto del catálogo).
//! - `DeleteVoice` con `reloading`: `LimitsExceeded` sin borrar.
//! - `DeleteVoice`: la clave no válida es `InvalidArgs`; la voz con la que arrancó el demonio y la
//!   de `config.toml` (leído en cada borrado) son `Failed` y sus archivos siguen; con un
//!   `config.toml` ilegible, `Failed` sin borrar; una voz libre se borra; durante una descarga,
//!   `LimitsExceeded`.
//! - `DownloadVoice`: con `reloading`, `LimitsExceeded` sin tocar la red; si la ventana se va (o el
//!   demonio se cierra) se cancela y SE ESPERA a que acabe: no queda `.part`, `is_busy()` es falso
//!   y la siguiente descarga arranca.
//! - `ReloadConfig` con una descarga en curso, `LimitsExceeded`.
//! - `daemon::prepare_models_dir` (lo llama `serve` tras tomar el nombre del bus, y una prueba de
//!   fuente fija ese orden): `models_dir` en 0700 (la crea si falta) y sin los `.part` viejos; no
//!   toca las voces.
//! - RF-05: ni `tools` ni `agent` mencionan `voices::`, `DownloadVoice` ni `DeleteVoice`.

use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dayana_common::dbus_api::{INTERFACE, OBJECT_PATH};
use dayana_common::paths::Paths;
use serde_json::{Map, Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UnixStream};
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;
use zbus::fdo;
use zbus::{DynamicType, Message};

use super::voices::voice_error_to_dbus;
use super::{CloseSlot, ReloadRequest, Service, ServiceInit};
use crate::alerts::AlertStore;
use crate::daemon::{QUEUE_CAP, TurnSlot, TurnState, VoiceLink, prepare_models_dir};
use crate::policy::approval::{ApprovalId, Approvals};
use crate::policy::caller::{CallerClass, DaemonContext, SudoSlot};
use crate::providers::Router;
use crate::test_pipe::{GUID, Pipe};
use crate::voices::{Options, VoiceError, Voices, md5_hex};

const WAIT: Duration = Duration::from_secs(5);
const GOOD_CONFIG: &str = "[[providers]]\nkind = \"groq\"\nmodel = \"llama-x\"\n";
const FAKE_KEY: &str = "gsk_FAKEabcdef0123456789ABCDEFghijkl";
/// La voz con la que arrancó el demonio.
const RUNNING: &str = "es_ES-enuso-medium";
/// La que pone `config.toml`.
const CONFIGURED: &str = "es_ES-config-medium";
/// Una voz instalada y libre.
const FREE: &str = "es_ES-libre-medium";
/// La del catálogo del servidor local.
const KEY: &str = "es_ES-davefx-medium";
const REPO: &str = "/rhasspy/piper-voices/resolve/main";
const ONNX_PATH: &str = "es/es_ES/davefx/medium/es_ES-davefx-medium.onnx";
const JSON_PATH: &str = "es/es_ES/davefx/medium/es_ES-davefx-medium.onnx.json";
const ONNX_BYTES: &[u8] = b"onnx de prueba";
const JSON_BYTES: &[u8] = br#"{"audio":{"sample_rate":22050}}"#;

// ---- servidor local de varias conexiones ----

#[derive(Clone)]
enum Route {
    /// 200 con ese cuerpo.
    Ok(Vec<u8>),
    /// Acepta y no contesta nunca.
    Hang,
}

struct Server {
    /// `http://127.0.0.1:<puerto>`
    base: String,
    routes: Arc<Mutex<HashMap<String, Route>>>,
    hits: Arc<Mutex<Vec<String>>>,
}

impl Server {
    async fn start() -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let base = format!("http://{}", listener.local_addr().expect("addr"));
        let routes: Arc<Mutex<HashMap<String, Route>>> = Arc::default();
        let hits: Arc<Mutex<Vec<String>>> = Arc::default();
        let (r, h) = (Arc::clone(&routes), Arc::clone(&hits));
        tokio::spawn(async move {
            while let Ok((sock, _)) = listener.accept().await {
                tokio::spawn(handle(sock, Arc::clone(&r), Arc::clone(&h)));
            }
        });
        Server { base, routes, hits }
    }

    fn route(&self, path: &str, route: Route) {
        self.routes
            .lock()
            .expect("mutex")
            .insert(format!("{REPO}/{path}"), route);
    }

    fn hit(&self, needle: &str) -> bool {
        self.hits
            .lock()
            .expect("mutex")
            .iter()
            .any(|p| p.contains(needle))
    }

    fn hit_count(&self) -> usize {
        self.hits.lock().expect("mutex").len()
    }
}

async fn handle(
    mut sock: TcpStream,
    routes: Arc<Mutex<HashMap<String, Route>>>,
    hits: Arc<Mutex<Vec<String>>>,
) {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
        match sock.read(&mut chunk).await {
            Ok(n) if n > 0 => buf.extend_from_slice(&chunk[..n]),
            _ => return,
        }
    }
    let head = String::from_utf8_lossy(&buf).into_owned();
    let target = head.split_whitespace().nth(1).unwrap_or_default();
    let path = target.split('?').next().unwrap_or_default().to_owned();
    hits.lock().expect("mutex").push(path.clone());
    let route = routes.lock().expect("mutex").get(&path).cloned();
    match route {
        Some(Route::Ok(body)) => {
            let head = format!(
                "HTTP/1.1 200 X\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            if sock.write_all(head.as_bytes()).await.is_ok() {
                sock.write_all(&body).await.ok();
            }
            sock.shutdown().await.ok();
        }
        Some(Route::Hang) => while matches!(sock.read(&mut chunk).await, Ok(n) if n > 0) {},
        None => {
            sock.write_all(b"HTTP/1.1 404 X\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
                .await
                .ok();
            sock.shutdown().await.ok();
        }
    }
}

/// `voices.json` con la voz `es` del servidor y una `en` que no debe salir.
fn catalog_json() -> Vec<u8> {
    let entry = |key: &str, family: &str, onnx: &str, onnx_md5: &str, json_md5: &str| {
        let mut files = Map::new();
        files.insert(
            onnx.into(),
            json!({ "size_bytes": ONNX_BYTES.len(), "md5_digest": onnx_md5 }),
        );
        files.insert(
            format!("{onnx}.json"),
            json!({ "size_bytes": JSON_BYTES.len(), "md5_digest": json_md5 }),
        );
        let (lang, rest) = key.split_once('-').unwrap_or((key, "x-y"));
        let (name, quality) = rest.split_once('-').unwrap_or((rest, "y"));
        json!({
            "key": key, "name": name, "quality": quality,
            "language": { "code": lang, "family": family, "region": "XX" },
            "files": files,
        })
    };
    let mut all = Map::new();
    all.insert(
        KEY.into(),
        entry(
            KEY,
            "es",
            ONNX_PATH,
            &md5_hex(ONNX_BYTES),
            &md5_hex(JSON_BYTES),
        ),
    );
    all.insert(
        "en_US-lessac-medium".into(),
        entry(
            "en_US-lessac-medium",
            "en",
            "en/en_US/lessac/medium/en_US-lessac-medium.onnx",
            &md5_hex(b"x"),
            &md5_hex(b"y"),
        ),
    );
    serde_json::to_vec(&Value::Object(all)).expect("json")
}

// ---- el montaje ----

struct Fx {
    _dir: tempfile::TempDir,
    paths: Paths,
    server: Server,
    voices: Arc<Voices>,
    shutdown: CancellationToken,
    reload_rx: Mutex<Vec<mpsc::Receiver<ReloadRequest>>>,
}

impl Fx {
    /// `models/` con las voces `RUNNING`, `CONFIGURED` y `FREE` instaladas, `config.toml` válido que
    /// pone `CONFIGURED`, el servidor con el catálogo y los dos archivos de `KEY`.
    async fn new() -> Fx {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = Paths::resolve(
            dir.path(),
            Some(dir.path().as_os_str()),
            Some(dir.path().as_os_str()),
        );
        std::fs::create_dir_all(&paths.models_dir).expect("models_dir");
        std::fs::create_dir_all(&paths.config_dir).expect("config_dir");
        for key in [RUNNING, CONFIGURED, FREE] {
            install(&paths.models_dir, key);
        }
        std::fs::write(
            &paths.config_file,
            format!("{GOOD_CONFIG}\n[voice]\npiper_voice = \"{CONFIGURED}\"\n"),
        )
        .expect("config.toml");
        std::fs::write(&paths.secrets_file, format!("groq = \"{FAKE_KEY}\"\n")).expect("secrets");
        std::fs::set_permissions(&paths.secrets_file, std::fs::Permissions::from_mode(0o600))
            .expect("chmod");
        let server = Server::start().await;
        server.route("voices.json", Route::Ok(catalog_json()));
        server.route(ONNX_PATH, Route::Ok(ONNX_BYTES.to_vec()));
        server.route(JSON_PATH, Route::Ok(JSON_BYTES.to_vec()));
        let opts = Options {
            base_url: format!("{}/rhasspy/piper-voices", server.base),
            allowed_hosts: vec!["127.0.0.1".into()],
            https_only: false,
            free_space: Arc::new(|_| Ok(u64::MAX)),
            ..Options::production()
        };
        let voices = Arc::new(Voices::new(paths.models_dir.clone(), opts));
        Fx {
            _dir: dir,
            paths,
            server,
            voices,
            shutdown: CancellationToken::new(),
            reload_rx: Mutex::default(),
        }
    }

    /// Un `Service` con las voces; `caller = None` = un mensaje que no se clasifica.
    fn service(&self, caller: Option<CallerClass>) -> Service {
        self.bare(caller)
            .with_voices(Arc::clone(&self.voices), RUNNING.into())
    }

    /// Un `Service` sin `with_voices`.
    fn bare(&self, caller: Option<CallerClass>) -> Service {
        let (tx, _queue) = mpsc::channel(QUEUE_CAP);
        let approvals = Approvals::new();
        let (reload, reload_rx) = mpsc::channel(1);
        self.reload_rx.lock().expect("mutex").push(reload_rx);
        let mut service = Service::new(ServiceInit {
            tx,
            ctx: DaemonContext {
                pid: 1,
                exe: PathBuf::from("/nonexistent/dayana"),
                sudo: SudoSlot::new(Arc::clone(&approvals)),
            },
            state: watch::channel(TurnState::Idle).1,
            router: Arc::new(Router::new(Vec::new())),
            approvals,
            slot: Arc::new(TurnSlot::default()),
            shutdown: self.shutdown.clone(),
            voice: VoiceLink::new(),
            close: CloseSlot::new(),
            paths: self.paths.clone(),
            reload,
            alerts: AlertStore::new(),
        });
        service.test_caller = caller;
        service
    }

    fn window(&self) -> Service {
        self.service(Some(CallerClass::Window))
    }

    fn installed(&self, key: &str) -> bool {
        ["onnx", "onnx.json"]
            .iter()
            .all(|e| self.paths.models_dir.join(format!("{key}.{e}")).is_file())
    }

    fn parts(&self) -> Vec<String> {
        part_names(&self.paths.models_dir)
    }
}

fn install(models: &Path, key: &str) {
    for ext in ["onnx", "onnx.json"] {
        std::fs::write(models.join(format!("{key}.{ext}")), b"x").expect("voz");
    }
}

fn part_names(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .expect("leer carpeta")
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| n.ends_with(".part"))
        .collect()
}

async fn connect(service: Service) -> (zbus::Connection, zbus::Connection) {
    let (a, b) = UnixStream::pair().expect("par de sockets");
    let server = zbus::connection::Builder::authenticated_socket(Pipe(a), GUID)
        .serve_at(OBJECT_PATH, service)
        .build();
    let client = zbus::connection::Builder::authenticated_socket(Pipe(b), GUID).build();
    tokio::try_join!(server, client).expect("conexiones")
}

async fn call<B>(client: &zbus::Connection, member: &str, body: &B) -> zbus::Result<Message>
where
    B: serde::Serialize + DynamicType,
{
    let call = client.call_method(None::<&str>, OBJECT_PATH, Some(INTERFACE), member, body);
    tokio::time::timeout(WAIT, call)
        .await
        .unwrap_or_else(|_| panic!("{member} no respondió a tiempo"))
}

async fn catalog(client: &zbus::Connection) -> zbus::Result<Vec<(String, String, u64)>> {
    let msg = call(client, "VoiceCatalog", &()).await?;
    Ok(msg.body().deserialize().expect("a(sst)"))
}

async fn download(client: &zbus::Connection, key: &str) -> zbus::Result<()> {
    call(client, "DownloadVoice", &key).await.map(|_| ())
}

async fn delete(client: &zbus::Connection, key: &str) -> zbus::Result<()> {
    call(client, "DeleteVoice", &key).await.map(|_| ())
}

async fn reload(client: &zbus::Connection) -> zbus::Result<()> {
    call(client, "ReloadConfig", &()).await.map(|_| ())
}

fn is_denied(e: &zbus::Error) -> bool {
    matches!(e, zbus::Error::FDO(f) if matches!(**f, fdo::Error::AccessDenied(_)))
}

fn is_limits(e: &zbus::Error) -> bool {
    matches!(e, zbus::Error::FDO(f) if matches!(**f, fdo::Error::LimitsExceeded(_)))
}

fn is_invalid_args(e: &zbus::Error) -> bool {
    matches!(e, zbus::Error::FDO(f) if matches!(**f, fdo::Error::InvalidArgs(_)))
}

fn is_failed(e: &zbus::Error) -> bool {
    matches!(e, zbus::Error::FDO(f) if matches!(**f, fdo::Error::Failed(_)))
}

/// Espera (hasta `WAIT`) a que `cond` sea cierta.
async fn until(what: &str, cond: impl Fn() -> bool) {
    let deadline = std::time::Instant::now() + WAIT;
    while !cond() {
        assert!(std::time::Instant::now() < deadline, "no llegó: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Deja una descarga de `KEY` colgada en el `.onnx` y espera a que haya empezado a escribir.
async fn hanging_download(
    fx: &Fx,
    service: Service,
) -> (
    zbus::Connection,
    zbus::Connection,
    tokio::task::JoinHandle<zbus::Result<()>>,
    CancellationToken,
) {
    fx.server.route(ONNX_PATH, Route::Hang);
    let gone = service.test_gone.clone().expect("test_gone");
    let (server, client) = connect(service).await;
    let task = tokio::spawn({
        let client = client.clone();
        async move { download(&client, KEY).await }
    });
    until("la petición del .onnx", || {
        fx.server.hit("davefx-medium.onnx")
    })
    .await;
    (server, client, task, gone)
}

// ---- quién llama ----

#[tokio::test]
async fn only_the_window_reaches_the_voices() {
    for caller in [
        None,
        Some(CallerClass::Island),
        Some(CallerClass::Terminal),
        Some(CallerClass::SudoWindow(ApprovalId::new(7).expect("id"))),
    ] {
        let fx = Fx::new().await;
        let (_server, client) = connect(fx.service(caller)).await;
        let e = catalog(&client).await.expect_err("catálogo");
        assert!(is_denied(&e), "{caller:?} catálogo: {e}");
        // AccessDenied va antes que InvalidArgs: con una clave mala también.
        for key in [KEY, FREE, "../x"] {
            let e = download(&client, key).await.expect_err("descarga");
            assert!(is_denied(&e), "{caller:?} descarga {key}: {e}");
            let e = delete(&client, key).await.expect_err("borrado");
            assert!(is_denied(&e), "{caller:?} borrado {key}: {e}");
        }
        assert_eq!(fx.server.hit_count(), 0, "{caller:?}: llegó a la red");
        assert!(fx.installed(FREE), "{caller:?}: se borró una voz");
        assert!(!fx.voices.is_busy());
    }
}

#[tokio::test]
async fn the_window_lists_downloads_and_deletes() {
    let fx = Fx::new().await;
    let (_server, client) = connect(fx.window()).await;
    assert!(!fx.installed(KEY));
    download(&client, KEY).await.expect("descarga");
    assert!(fx.installed(KEY));
    assert!(fx.parts().is_empty());
    assert!(!fx.voices.is_busy());
    delete(&client, KEY).await.expect("borrado");
    assert!(!fx.installed(KEY));
    delete(&client, FREE).await.expect("borrado de una libre");
    assert!(!fx.installed(FREE));
}

#[tokio::test]
async fn without_voices_the_three_methods_fail() {
    let fx = Fx::new().await;
    let (_server, client) = connect(fx.bare(Some(CallerClass::Window))).await;
    let e = catalog(&client).await.expect_err("catálogo");
    assert!(is_failed(&e), "{e}");
    let e = download(&client, KEY).await.expect_err("descarga");
    assert!(is_failed(&e), "{e}");
    let e = delete(&client, FREE).await.expect_err("borrado");
    assert!(is_failed(&e), "{e}");
    assert!(fx.installed(FREE));
    assert_eq!(fx.server.hit_count(), 0);
}

// ---- el catálogo ----

#[tokio::test]
async fn the_catalog_has_only_spanish_voices() {
    let fx = Fx::new().await;
    let (_server, client) = connect(fx.window()).await;
    let got = catalog(&client).await.expect("catálogo");
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0].0, KEY);
    let bytes = (ONNX_BYTES.len() + JSON_BYTES.len()) as u64;
    assert_eq!(got[0].2, bytes);
    // Y se puede pedir otra vez: la guarda se suelta.
    assert_eq!(catalog(&client).await.expect("otra vez"), got);
}

#[tokio::test]
async fn a_second_catalog_at_the_same_time_is_limits_exceeded() {
    let fx = Fx::new().await;
    fx.server.route("voices.json", Route::Hang);
    let (_server, client) = connect(fx.window()).await;
    let first = tokio::spawn({
        let client = client.clone();
        async move { catalog(&client).await }
    });
    until("el catálogo colgado", || fx.server.hit("voices.json")).await;
    let e = catalog(&client).await.expect_err("segundo");
    assert!(is_limits(&e), "{e}");
    first.abort();
}

#[tokio::test]
async fn the_catalog_is_cancelled_when_the_window_goes_or_the_daemon_closes() {
    let expected = voice_error_to_dbus("catálogo", &VoiceError::Cancelled).to_string();
    for by_shutdown in [false, true] {
        let fx = Fx::new().await;
        fx.server.route("voices.json", Route::Hang);
        let service = fx.window();
        let gone = service.test_gone.clone().expect("test_gone");
        let (_server, client) = connect(service).await;
        let task = tokio::spawn({
            let client = client.clone();
            async move { catalog(&client).await }
        });
        until("el catálogo colgado", || fx.server.hit("voices.json")).await;
        if by_shutdown {
            fx.shutdown.cancel();
        } else {
            gone.cancel();
        }
        let e = task.await.expect("tarea").expect_err("cancelado");
        assert!(is_failed(&e), "{by_shutdown}: {e}");
        assert!(e.to_string().contains(&*expected), "{by_shutdown}: {e}");
        if !by_shutdown {
            // La guarda se soltó: el siguiente catálogo arranca.
            fx.server.route("voices.json", Route::Ok(catalog_json()));
            let (_server, client) = connect(fx.window()).await;
            catalog(&client).await.expect("el siguiente");
        }
    }
}

// ---- errores ----

#[test]
fn every_error_variant_maps_to_its_dbus_class() {
    let limits = [VoiceError::Busy, VoiceError::TooLarge, VoiceError::NoSpace];
    let failed = [
        VoiceError::NotFound,
        VoiceError::Fetch("x".into()),
        VoiceError::Mismatch,
        VoiceError::AlreadyInstalled,
        VoiceError::Cancelled,
        VoiceError::InUse,
        VoiceError::Io("x".into()),
    ];
    for op in ["catálogo", "descarga", "borrado"] {
        assert!(matches!(
            voice_error_to_dbus(op, &VoiceError::InvalidKey),
            fdo::Error::InvalidArgs(_)
        ));
        for e in &limits {
            assert!(
                matches!(voice_error_to_dbus(op, e), fdo::Error::LimitsExceeded(_)),
                "{op} {e:?}"
            );
        }
        for e in &failed {
            assert!(
                matches!(voice_error_to_dbus(op, e), fdo::Error::Failed(_)),
                "{op} {e:?}"
            );
        }
    }
}

#[test]
fn error_texts_are_fixed_distinct_and_quote_nothing() {
    const SECRET: &str = "https://secreto.example/ruta?token=ABC123 /home/yo/.local/models/x";
    let variants = |payload: &str| {
        vec![
            VoiceError::InvalidKey,
            VoiceError::NotFound,
            VoiceError::Fetch(payload.into()),
            VoiceError::TooLarge,
            VoiceError::Mismatch,
            VoiceError::NoSpace,
            VoiceError::Busy,
            VoiceError::AlreadyInstalled,
            VoiceError::Cancelled,
            VoiceError::InUse,
            VoiceError::Io(payload.into()),
        ]
    };
    for op in ["catálogo", "descarga", "borrado"] {
        let mut seen = Vec::new();
        for (e, other) in variants(SECRET).iter().zip(variants("otro")) {
            let text = voice_error_to_dbus(op, e).to_string();
            for leaked in ["secreto", "ABC123", "/home/yo", "token"] {
                assert!(!text.contains(leaked), "{op} {e:?} cita {leaked}: {text}");
            }
            // Fijo: no depende de lo que lleve el error.
            assert_eq!(voice_error_to_dbus(op, &other).to_string(), text);
            assert!(
                !seen.contains(&text),
                "{op}: texto repetido para {e:?}: {text}"
            );
            seen.push(text);
        }
    }
}

#[test]
fn error_texts_name_their_operation() {
    for e in [
        VoiceError::Fetch("x".into()),
        VoiceError::TooLarge,
        VoiceError::Cancelled,
    ] {
        let cat = voice_error_to_dbus("catálogo", &e).to_string();
        let dl = voice_error_to_dbus("descarga", &e).to_string();
        assert!(cat.contains("catálogo"), "{e:?} en el catálogo: {cat}");
        assert!(!dl.contains("catálogo"), "{e:?} en la descarga: {dl}");
    }
    let cancelled = voice_error_to_dbus("descarga", &VoiceError::Cancelled).to_string();
    assert!(cancelled.contains("descarga"), "{cancelled}");
    let missing = voice_error_to_dbus("borrado", &VoiceError::NotFound).to_string();
    assert!(missing.contains("no está instalada"), "{missing}");
}

#[tokio::test]
async fn a_bad_key_is_invalid_args_without_quoting_it() {
    let fx = Fx::new().await;
    let (_server, client) = connect(fx.window()).await;
    for key in ["", "..", "../etc/passwd", "a/b", "con espacio-marcador"] {
        let e = download(&client, key).await.expect_err("descarga");
        assert!(is_invalid_args(&e), "{key:?}: {e}");
        let e = delete(&client, key).await.expect_err("borrado");
        assert!(is_invalid_args(&e), "{key:?}: {e}");
        assert!(!e.to_string().contains("marcador"), "cita la clave: {e}");
    }
    assert_eq!(fx.server.hit_count(), 0);
}

// ---- borrar ----

#[tokio::test]
async fn the_running_and_the_configured_voice_are_not_deleted() {
    let fx = Fx::new().await;
    let (_server, client) = connect(fx.window()).await;
    for key in [RUNNING, CONFIGURED] {
        let e = delete(&client, key).await.expect_err(key);
        assert!(is_failed(&e), "{key}: {e}");
        assert!(fx.installed(key), "{key}: se borró");
    }
    // Control: el rechazo es por la voz, no porque el borrado no funcione.
    delete(&client, FREE).await.expect("una libre sí");
}

#[tokio::test]
async fn the_configured_voice_is_read_at_every_delete() {
    let fx = Fx::new().await;
    let (_server, client) = connect(fx.window()).await;
    // Ajustes cambió la voz después de arrancar: ahora FREE es la configurada.
    std::fs::write(
        &fx.paths.config_file,
        format!("{GOOD_CONFIG}\n[voice]\npiper_voice = \"{FREE}\"\n"),
    )
    .expect("config.toml");
    let e = delete(&client, FREE).await.expect_err("ahora está en uso");
    assert!(is_failed(&e), "{e}");
    assert!(fx.installed(FREE));
    // Y la anterior ya queda libre.
    delete(&client, CONFIGURED)
        .await
        .expect("ya no es la configurada");
    assert!(!fx.installed(CONFIGURED));
}

#[tokio::test]
async fn an_unreadable_config_fails_without_deleting() {
    for bad in ["[[[ no es toml", "[voice]\npiper_voice = \"../x\"\n"] {
        let fx = Fx::new().await;
        std::fs::write(&fx.paths.config_file, bad).expect("config.toml");
        let (_server, client) = connect(fx.window()).await;
        let e = delete(&client, FREE).await.expect_err("ilegible");
        assert!(is_failed(&e), "{bad:?}: {e}");
        assert!(fx.installed(FREE), "{bad:?}: se borró");
        // Control: con el archivo arreglado, el mismo borrado vale.
        std::fs::write(&fx.paths.config_file, GOOD_CONFIG).expect("config.toml");
        delete(&client, FREE).await.expect("config legible");
    }
}

#[tokio::test]
async fn without_config_the_default_voice_is_protected() {
    let fx = Fx::new().await;
    // Sin `config.toml`, el demonio arrancaría con la voz por defecto: esa no se borra.
    let default = dayana_common::config::VoiceConfig::default()
        .piper_voice()
        .to_owned();
    install(&fx.paths.models_dir, &default);
    std::fs::remove_file(&fx.paths.config_file).expect("quitar config.toml");
    let (_server, client) = connect(fx.window()).await;
    let e = delete(&client, &default)
        .await
        .expect_err("la de por defecto");
    assert!(is_failed(&e), "{e}");
    assert!(fx.installed(&default));
    // Control: sin archivo no se bloquea todo, una libre sí se borra.
    delete(&client, FREE)
        .await
        .expect("una libre sin config.toml");
    assert!(!fx.installed(FREE));
}

#[tokio::test]
async fn deleting_a_voice_that_is_not_installed_fails() {
    let fx = Fx::new().await;
    let (_server, client) = connect(fx.window()).await;
    let e = delete(&client, "es_ES-noexiste-medium")
        .await
        .expect_err("no instalada");
    assert!(is_failed(&e), "{e}");
}

#[tokio::test]
async fn deleting_during_a_download_is_limits_exceeded() {
    let fx = Fx::new().await;
    let (_srv, client, task, gone) = hanging_download(&fx, fx.window()).await;
    assert!(fx.voices.is_busy());
    let e = delete(&client, FREE).await.expect_err("descarga en curso");
    assert!(is_limits(&e), "{e}");
    assert!(fx.installed(FREE));
    gone.cancel();
    assert!(task.await.expect("tarea").is_err());
}

#[tokio::test]
async fn deleting_while_reloading_is_limits_exceeded_and_deletes_nothing() {
    let fx = Fx::new().await;
    let service = fx.window();
    service.reloading.store(true, Ordering::SeqCst);
    let (_server, client) = connect(service).await;
    let e = delete(&client, FREE).await.expect_err("reiniciando");
    assert!(is_limits(&e), "{e}");
    assert!(fx.installed(FREE));
}

// ---- cancelar ----

#[tokio::test]
async fn when_the_window_goes_away_the_download_is_cancelled_and_cleaned() {
    let fx = Fx::new().await;
    let (_srv, _client, task, gone) = hanging_download(&fx, fx.window()).await;
    until("el .part", || !fx.parts().is_empty()).await;
    gone.cancel();
    let e = task.await.expect("tarea").expect_err("cancelada");
    assert!(is_failed(&e), "{e}");
    // La llamada solo acaba cuando la descarga ya limpió: nada de carreras.
    assert!(fx.parts().is_empty(), "queda un .part: {:?}", fx.parts());
    assert!(!fx.installed(KEY));
    assert!(!fx.voices.is_busy(), "sigue ocupada");
    // La siguiente arranca (otra ventana, otra conexión).
    fx.server.route(ONNX_PATH, Route::Ok(ONNX_BYTES.to_vec()));
    let (_server, client) = connect(fx.window()).await;
    download(&client, KEY).await.expect("la siguiente");
    assert!(fx.installed(KEY));
}

#[tokio::test]
async fn closing_the_daemon_cancels_the_download_too() {
    let fx = Fx::new().await;
    let (_srv, _client, task, _gone) = hanging_download(&fx, fx.window()).await;
    until("el .part", || !fx.parts().is_empty()).await;
    fx.shutdown.cancel();
    assert!(task.await.expect("tarea").is_err());
    assert!(fx.parts().is_empty());
    assert!(!fx.voices.is_busy());
}

// ---- ReloadConfig ----

#[tokio::test]
async fn reload_config_during_a_download_is_limits_exceeded() {
    let fx = Fx::new().await;
    let (_srv, client, task, gone) = hanging_download(&fx, fx.window()).await;
    let e = reload(&client).await.expect_err("descarga en curso");
    assert!(is_limits(&e), "{e}");
    gone.cancel();
    assert!(task.await.expect("tarea").is_err());
    // Control: sin descarga, el reinicio se acepta.
    let (_server, client) = connect(fx.window()).await;
    reload(&client).await.expect("sin descarga");
}

#[tokio::test]
async fn a_download_while_reloading_is_limits_exceeded_and_touches_nothing() {
    let fx = Fx::new().await;
    let service = fx.window();
    service.reloading.store(true, Ordering::SeqCst);
    let (_server, client) = connect(service).await;
    let e = download(&client, KEY).await.expect_err("reiniciando");
    assert!(is_limits(&e), "{e}");
    assert_eq!(fx.server.hit_count(), 0);
    assert!(fx.parts().is_empty());
    assert!(!fx.voices.is_busy());
}

// ---- al arrancar ----

#[test]
fn startup_makes_models_private_and_removes_stale_parts() {
    let tmp = tempfile::tempdir().expect("tmp");
    let models = tmp.path().join("models");
    std::fs::create_dir(&models).expect("mkdir");
    std::fs::set_permissions(&models, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    install(&models, FREE);
    for part in ["a.onnx.part", "a.onnx.json.part"] {
        std::fs::write(models.join(part), b"x").expect("part");
    }
    prepare_models_dir(&models);
    let mode = std::fs::metadata(&models)
        .expect("meta")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o700);
    assert!(part_names(&models).is_empty());
    for ext in ["onnx", "onnx.json"] {
        assert!(models.join(format!("{FREE}.{ext}")).is_file(), "{ext}");
    }
}

#[test]
fn startup_creates_a_missing_models_dir_as_0700() {
    let tmp = tempfile::tempdir().expect("tmp");
    let models = tmp.path().join("falta").join("models");
    prepare_models_dir(&models);
    let mode = std::fs::metadata(&models)
        .expect("meta")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o700);
}

#[test]
fn models_are_prepared_after_taking_the_bus_name() {
    // Si se subiera, un segundo Dayana (que no consigue el nombre) borraría el `.part` de la
    // descarga viva del primero.
    let main = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src")
        .join("main_linux.rs");
    let text = std::fs::read_to_string(&main).expect("leer main_linux.rs");
    let line_of = |needle: &str| {
        let hits: Vec<usize> = text
            .lines()
            .enumerate()
            .filter(|(_, l)| l.contains(needle))
            .map(|(i, _)| i)
            .collect();
        assert_eq!(hits.len(), 1, "{needle} en main.rs: {hits:?}");
        hits[0]
    };
    let name = line_of(".name(BUS_NAME)");
    let prepare = line_of("prepare_models_dir(");
    assert!(
        name < prepare,
        "prepare_models_dir (línea {prepare}) va antes del nombre del bus (línea {name})"
    );
}

// ---- RF-05 ----

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("leer carpeta") {
        let path = entry.expect("entrada").path();
        if path.is_dir() {
            sources(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

#[test]
fn neither_the_tools_nor_the_agent_reach_the_voices() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    for dir in ["tools", "platform/linux/tools", "agent"] {
        sources(&src.join(dir), &mut files);
    }
    assert!(!files.is_empty());
    for file in files {
        let text = std::fs::read_to_string(&file).expect("leer");
        for forbidden in ["voices::", "DownloadVoice", "DeleteVoice", "VoiceCatalog"] {
            assert!(
                !text.contains(forbidden),
                "{} menciona {forbidden}",
                file.display()
            );
        }
    }
    // `policy` puede nombrar los métodos (su tabla), pero no el gestor.
    let mut policy = Vec::new();
    sources(&src.join("policy"), &mut policy);
    for file in policy {
        let text = std::fs::read_to_string(&file).expect("leer");
        assert!(
            !text.contains("voices::"),
            "{} usa voices::",
            file.display()
        );
    }
}
