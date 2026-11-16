//! MB-10b (RF-06.7, RF-08.10, RF-05, ADR-44): las cuentas por D-Bus. zbus de verdad sobre
//! `UnixStream::pair()` (`crate::test_pipe`), sin bus; la clase del emisor la fija `test_caller`.
//! Se declara desde `dbus.rs` (`#[cfg(test)] #[path] mod`). Lo puro (`google_row`, `forge_row`,
//! `GoogleApp::from_key`) está en `tests/accounts.rs`; la tabla de quién llama, en
//! `tests/security_callers.rs` y `policy/caller.rs`.
//!
//! CONTRATO que fijan estas pruebas (para `gan-generator`):
//! - Métodos (solo `Window`; `Island`, `Terminal`, `SudoWindow` y un mensaje sin emisor, `AccessDenied`):
//!   `StartGoogleLogin(s client_json, as apps) -> s url`, `FinishGoogleLogin()`, `DisconnectGoogle()
//!   -> b`, `AccountStatus() -> a(ssxas)`. Todos empiezan por `check_caller`.
//! - Costuras de `Service` (no cambian `ServiceInit`): `with_google(Option<Arc<GoogleAuth>>)` (la
//!   cuenta compartida con Calendar) y, solo en pruebas, `with_google_urls(token_url, revoke_url)` y
//!   `with_forge_dirs(Vec<PathBuf>)` (dónde se buscan `gh` y `glab`; vacío = `missing_tool`).
//! - `StartGoogleLogin`: `calendar_login::prepare` con la ruta (`""` = `None`, el cliente guardado)
//!   y las apps por `GoogleApp::from_key` (desconocida = `InvalidArgs`). Devuelve `pending.url()`.
//!   Guarda el `PendingLogin` en una ranura con el `tokio::time::Instant` del `Start`: un segundo
//!   `Start` dentro de 5 min = `LimitsExceeded`; pasados, la ranura se suelta (el puerto se cierra).
//!   Los errores de `prepare` son `Failed` con su texto (nunca el contenido del JSON).
//! - `FinishGoogleLogin`: `calendar_login::finish` con el `token_url` del servicio; si `sender_gone`
//!   gana la carrera, se suelta el futuro y la ranura vuelve a libre (`Failed`). Sin `Start` previo,
//!   `Failed`. Éxito: guarda el trío y `gcal_since` y marca «login nuevo hecho».
//! - `ReloadConfig` con la ranura en `Prepared` (dentro del plazo) o `Finishing`:
//!   `LimitsExceeded("Dayana está ocupada")`; con un `Prepared` caducado, se acepta.
//! - `DisconnectGoogle`: revoca con el *refresh token* de DISCO (un `GoogleAuth` nuevo con las URL del
//!   servicio) y con el compartido si hay; después `secrets::remove_google` siempre. `true` si Google
//!   confirmó, `false` si no; si el borrado falla, `Failed` (nunca `true` ni `false`).
//! - `AccountStatus`: `[google, github, gitlab]`, con `Secrets::load` en cada llamada.
//! - G2 de MB-10b: los errores para la ventana no llevan el texto de la terminal ni secretos
//!   (`window_text`); con un login en marcha, `Start`, `Finish` y `DisconnectGoogle` dan
//!   `LimitsExceeded`; un `Finish` bueno guarda lo concedido (sin Calendar = `partial`) y
//!   `DisconnectGoogle` lo olvida.

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dayana_common::config::{App, AppsOff};
use dayana_common::dbus_api::{INTERFACE, OBJECT_PATH};
use dayana_common::paths::Paths;
use dayana_common::secrets::{ApiKey, GoogleCreds, Secrets};
use reqwest::Url;
use tokio::net::UnixStream;
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;
use zbus::fdo;
use zbus::{DynamicType, Message};

use super::{CloseSlot, LoginSlot, ReloadRequest, Service, ServiceInit};
use crate::accounts::AccountRow;
use crate::alerts::AlertStore;
use crate::calendar_login::{ClientJsonError, LoginError, RedirectError};
use crate::daemon::{QUEUE_CAP, TurnSlot, TurnState, VoiceLink, lock_recovering};
use crate::google::{GoogleAuth, GoogleError};
use crate::policy::approval::{ApprovalId, Approvals};
use crate::policy::caller::{CallerClass, DaemonContext, SudoSlot};
use crate::providers::Router;
use crate::providers::http::{CONNECT_TIMEOUT, TOTAL_TIMEOUT, http_client};
use crate::providers::test_server::{reply, serve};
use crate::test_pipe::{GUID, Pipe};

const WAIT: Duration = Duration::from_secs(5);
/// El plazo de `FinishGoogleLogin` (el de `calendar_login`): el `Prepared` caduca pasado esto.
const LOGIN_WINDOW: Duration = Duration::from_secs(5 * 60);
const ID: &str = "123-abc.apps.googleusercontent.com";
const SECRET: &str = "GOCSPX-fake_secret";
const REFRESH: &str = "1//0gFAKE_refresh-token";
const ACCESS: &str = "FAKE-ACCESS-TOKEN";
const CODE: &str = "4/0AFAKE-code_1";
const SINCE: i64 = 1_700_000_000;
const CAL: &str = "https://www.googleapis.com/auth/calendar.events.readonly";
const OTHER: &str = "https://www.googleapis.com/auth/otro.permiso";
const GOOD_CONFIG: &str = "[[providers]]\nkind = \"groq\"\nmodel = \"llama-x\"\n";
const FAKE_KEY: &str = "gsk_FAKEabcdef0123456789ABCDEFghijkl";
const BUSY: &str = "Dayana está ocupada";

fn client_secrets() -> String {
    format!("gcal_client_id = \"{ID}\"\ngcal_secret = \"{SECRET}\"\n")
}

fn full_secrets() -> String {
    format!(
        "{}gcal_refresh = \"{REFRESH}\"\ngcal_since = \"{SINCE}\"\n",
        client_secrets()
    )
}

fn client_json() -> String {
    format!(
        r#"{{"installed":{{"client_id":"{ID}","client_secret":"{SECRET}","redirect_uris":["http://localhost"]}}}}"#
    )
}

/// Casa temporal con `config.toml` válido y, opcional, `secrets.toml`.
struct Fx {
    dir: tempfile::TempDir,
    paths: Paths,
    /// Los receptores de `ReloadConfig`: vivos, para que una recarga aceptada se vea como `Ok`.
    reloads: Mutex<Vec<mpsc::Receiver<ReloadRequest>>>,
}

impl Fx {
    /// `extra` va en `secrets.toml` junto a una clave de proveedor (la carga estricta la pide válida).
    fn new(extra: &str) -> Fx {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = Paths::resolve(
            dir.path(),
            Some(dir.path().as_os_str()),
            Some(dir.path().as_os_str()),
        );
        std::fs::create_dir_all(&paths.config_dir).expect("config_dir");
        std::fs::write(&paths.config_file, GOOD_CONFIG).expect("config.toml");
        let fx = Fx {
            dir,
            paths,
            reloads: Mutex::default(),
        };
        fx.set_secrets(extra);
        fx
    }

    fn set_secrets(&self, extra: &str) {
        let text = format!("groq = \"{FAKE_KEY}\"\n{extra}");
        std::fs::write(&self.paths.secrets_file, text).expect("secrets");
        self.chmod(0o600);
    }

    fn chmod(&self, mode: u32) {
        std::fs::set_permissions(
            &self.paths.secrets_file,
            std::fs::Permissions::from_mode(mode),
        )
        .expect("chmod");
    }

    /// `secrets.toml` tal como quedó en disco.
    fn disk(&self) -> Secrets {
        Secrets::load(&self.paths.secrets_file).expect("secrets.toml")
    }

    /// Un `Service` sin costuras de Google; `caller = None` = un mensaje que no se clasifica.
    fn service(&self, caller: Option<CallerClass>) -> Service {
        let (tx, _queue) = mpsc::channel(QUEUE_CAP);
        let approvals = Approvals::new();
        let (reload, reload_rx) = mpsc::channel(1);
        self.reloads.lock().expect("mutex").push(reload_rx);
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
            shutdown: CancellationToken::new(),
            voice: VoiceLink::new(),
            close: CloseSlot::new(),
            paths: self.paths.clone(),
            reload,
            alerts: AlertStore::new(),
        });
        service.test_caller = caller;
        // Gmail y Drive apagadas, como antes de MC-02: estas pruebas solo conceden Calendar. `partial`
        // con ellas encendidas lo prueba `tests/accounts.rs`.
        service.apps_off = AppsOff::default().with(App::Gmail).with(App::Drive);
        service
    }

    /// Una carpeta sin `gh` ni `glab`: `AccountStatus` no lanza nada.
    fn no_forges(&self) -> Vec<PathBuf> {
        let empty = self.dir.path().join("sin-forjas");
        std::fs::create_dir_all(&empty).expect("carpeta vacía");
        vec![empty]
    }

    fn json_file(&self) -> PathBuf {
        let path = self.dir.path().join("client_secret_fake.json");
        std::fs::write(&path, client_json()).expect("json");
        path
    }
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

async fn start(client: &zbus::Connection, json: &str, apps: &[&str]) -> zbus::Result<String> {
    let reply = call(client, "StartGoogleLogin", &(json, apps.to_vec())).await?;
    Ok(reply.body().deserialize().expect("url"))
}

async fn finish(client: &zbus::Connection) -> zbus::Result<()> {
    call(client, "FinishGoogleLogin", &()).await.map(|_| ())
}

async fn disconnect(client: &zbus::Connection) -> zbus::Result<bool> {
    let reply = call(client, "DisconnectGoogle", &()).await?;
    Ok(reply.body().deserialize().expect("bool"))
}

async fn status(client: &zbus::Connection) -> Vec<AccountRow> {
    let reply = call(client, "AccountStatus", &())
        .await
        .expect("AccountStatus");
    reply.body().deserialize().expect("a(ssxas)")
}

async fn reload(client: &zbus::Connection) -> zbus::Result<()> {
    call(client, "ReloadConfig", &()).await.map(|_| ())
}

fn is_denied(e: &zbus::Error) -> bool {
    matches!(e, zbus::Error::FDO(f) if matches!(**f, fdo::Error::AccessDenied(_)))
}

fn is_limits(e: &zbus::Error, text: &str) -> bool {
    matches!(e, zbus::Error::FDO(f) if matches!(&**f, fdo::Error::LimitsExceeded(t) if t == text))
}

fn is_invalid_args(e: &zbus::Error) -> bool {
    matches!(e, zbus::Error::FDO(f) if matches!(**f, fdo::Error::InvalidArgs(_)))
}

fn is_failed(e: &zbus::Error) -> bool {
    matches!(e, zbus::Error::FDO(f) if matches!(**f, fdo::Error::Failed(_)))
}

/// El texto de un error que llega a la ventana: nunca el de la terminal ni un secreto (SF-M4 de la
/// G2 de MB-10b).
fn window_text(e: &zbus::Error) -> String {
    let text = e.to_string();
    for bad in ["--google-login", "como root", CODE, SECRET, REFRESH, ACCESS] {
        assert!(
            !text.contains(bad),
            "`{bad}` en el error de la ventana: {text}"
        );
    }
    text
}

/// El `Service` que sirve `server`, para mirar o cambiar su estado desde la prueba.
async fn served(server: &zbus::Connection) -> zbus::object_server::InterfaceRef<Service> {
    server
        .object_server()
        .interface::<_, Service>(OBJECT_PATH)
        .await
        .expect("interfaz")
}

/// Espera, sondeando, a que `FinishGoogleLogin` tome la ranura (en lugar de dormir un rato fijo).
async fn until_finishing(server: &zbus::Connection) {
    let iface = served(server).await;
    let deadline = std::time::Instant::now() + WAIT;
    loop {
        let finishing = matches!(
            *lock_recovering(&iface.get().await.login, "prueba"),
            LoginSlot::Finishing
        );
        if finishing {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "Finish no tomó la ranura"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Cambia la clase del emisor del `Service` ya servido.
async fn set_caller(server: &zbus::Connection, caller: CallerClass) {
    served(server).await.get_mut().await.test_caller = Some(caller);
}

/// El servidor de OAuth simulado que contesta el canje con `scope`.
async fn token_server(scope: &str) -> String {
    let (base, _captured) = serve(reply(
        200,
        vec![("content-type", "application/json")],
        &token_json(scope),
    ))
    .await;
    base
}

/// `Start` + el navegador + `Finish`, como la ventana.
async fn login(client: &zbus::Connection) -> zbus::Result<()> {
    let url = start(client, "", &["calendar"]).await?;
    let done = tokio::spawn({
        let client = client.clone();
        async move { finish(&client).await }
    });
    // Fuera del hilo del runtime: el `join` bloquea y el canje necesita ese hilo.
    let browser = browse(&url);
    tokio::task::spawn_blocking(move || browser.join())
        .await
        .expect("tarea")
        .expect("navegador");
    done.await.expect("tarea")
}

fn param(url: &str, key: &str) -> String {
    Url::parse(url)
        .expect("URL")
        .query_pairs()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
        .unwrap_or_default()
}

fn port_of(url: &str) -> u16 {
    Url::parse(&param(url, "redirect_uri"))
        .expect("redirect_uri")
        .port()
        .expect("puerto")
}

/// ¿Acepta alguien conexiones en ese puerto de `127.0.0.1`?
fn listening(port: u16) -> bool {
    std::net::TcpStream::connect(("127.0.0.1", port)).is_ok()
}

/// Un puerto en el que no escucha nadie.
fn closed_port() -> u16 {
    let l = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    l.local_addr().expect("addr").port()
}

fn creds() -> GoogleCreds {
    GoogleCreds {
        client_id: ApiKey::new(ID.to_owned()),
        secret: ApiKey::new(SECRET.to_owned()),
        refresh: ApiKey::new(REFRESH.to_owned()),
    }
}

fn auth_at(token_url: &str, revoke_url: &str) -> Arc<GoogleAuth> {
    let http = http_client(CONNECT_TIMEOUT, TOTAL_TIMEOUT, false).expect("cliente HTTP");
    Arc::new(GoogleAuth::new(
        http,
        token_url.to_owned(),
        revoke_url.to_owned(),
        creds(),
    ))
}

fn token_json(scope: &str) -> Vec<u8> {
    format!(
        r#"{{"access_token":"{ACCESS}","expires_in":3599,"refresh_token":"{REFRESH}","scope":"{scope}","token_type":"Bearer"}}"#
    )
    .into_bytes()
}

/// El «navegador»: pide la redirección con un `state` bueno y un código.
fn browse(url: &str) -> std::thread::JoinHandle<String> {
    use std::io::{Read, Write};
    let (port, state) = (port_of(url), param(url, "state"));
    std::thread::spawn(move || {
        let mut sock = std::net::TcpStream::connect(("127.0.0.1", port)).expect("conecta");
        sock.set_read_timeout(Some(Duration::from_secs(20)))
            .expect("timeout");
        let req =
            format!("GET /?code={CODE}&state={state} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n");
        sock.write_all(req.as_bytes()).expect("envía");
        let mut buf = Vec::new();
        // `finish` puede cerrar sin contestar si fallara; la prueba mira el resultado de `Finish`.
        if let Err(e) = sock.read_to_end(&mut buf) {
            eprintln!("el navegador no pudo leer la respuesta: {e}");
        }
        String::from_utf8_lossy(&buf).into_owned()
    })
}

// ================================================================ quién llama

/// Los cuatro métodos con un cuerpo válido, para llamarlos igual desde cualquier clase.
async fn call_all_four(client: &zbus::Connection) -> Vec<(&'static str, zbus::Error)> {
    let mut denied = Vec::new();
    let mut note = |name, r: zbus::Result<Message>| {
        if let Err(e) = r {
            denied.push((name, e));
        }
    };
    note(
        "StartGoogleLogin",
        call(client, "StartGoogleLogin", &("", vec!["calendar"])).await,
    );
    note(
        "FinishGoogleLogin",
        call(client, "FinishGoogleLogin", &()).await,
    );
    note(
        "DisconnectGoogle",
        call(client, "DisconnectGoogle", &()).await,
    );
    note("AccountStatus", call(client, "AccountStatus", &()).await);
    denied
}

#[tokio::test]
async fn the_four_account_methods_deny_everyone_but_the_window_with_access_denied() {
    let fx = Fx::new(&full_secrets());
    for caller in [
        Some(CallerClass::Island),
        Some(CallerClass::Terminal),
        Some(CallerClass::SudoWindow(ApprovalId::new(7).expect("id"))),
        // «Ninguna»: sin `test_caller` y sin emisor (un par sin bus no manda `Hello`).
        None,
    ] {
        let (_server, client) = connect(fx.service(caller)).await;
        let errors = call_all_four(&client).await;
        assert_eq!(errors.len(), 4, "{caller:?}: faltan respuestas");
        for (name, e) in errors {
            assert!(is_denied(&e), "{caller:?} {name}: {e:?}");
        }
    }
    // Nada cambió en disco por los intentos denegados.
    assert!(fx.disk().google().is_some(), "la cuenta debe seguir");
}

#[tokio::test]
async fn the_window_is_allowed_and_gets_something_other_than_access_denied() {
    let fx = Fx::new(&full_secrets());
    let service = fx
        .service(Some(CallerClass::Window))
        .with_forge_dirs(fx.no_forges());
    let (_server, client) = connect(service).await;
    // `AccountStatus` es el único que no necesita nada más: contesta con tres filas.
    assert_eq!(status(&client).await.len(), 3);
}

// ================================================================ StartGoogleLogin

#[tokio::test]
async fn start_returns_the_consent_url_without_any_secret() {
    let fx = Fx::new(&full_secrets());
    let (_server, client) = connect(fx.service(Some(CallerClass::Window))).await;
    let json = fx.json_file();
    let url = start(&client, json.to_str().expect("utf8"), &["calendar"])
        .await
        .expect("Start");
    assert!(url.starts_with("https://accounts.google.com/"), "{url}");
    assert!(
        url.contains("calendar.events.readonly"),
        "falta el permiso: {url}"
    );
    for secret in [SECRET, REFRESH, CODE, ACCESS] {
        assert!(!url.contains(secret), "`{secret}` en la URL");
    }
    assert!(listening(port_of(&url)), "el puerto debe estar abierto");
}

#[tokio::test]
async fn start_with_an_empty_path_reuses_the_stored_client() {
    // Cliente guardado y desconectado (sin `gcal_refresh`).
    let fx = Fx::new(&client_secrets());
    let (_server, client) = connect(fx.service(Some(CallerClass::Window))).await;
    let url = start(&client, "", &["calendar"]).await.expect("Start");
    assert_eq!(param(&url, "client_id"), ID);
    assert!(!url.contains(SECRET));
}

#[tokio::test]
async fn start_with_an_empty_path_and_no_stored_client_is_an_error() {
    let fx = Fx::new("");
    let (_server, client) = connect(fx.service(Some(CallerClass::Window))).await;
    let e = start(&client, "", &["calendar"])
        .await
        .expect_err("sin cliente");
    assert!(!window_text(&e).contains(SECRET));
    assert!(!is_denied(&e), "{e:?}");
}

#[tokio::test]
async fn start_with_an_unknown_app_is_invalid_args_and_opens_no_port() {
    let fx = Fx::new(&client_secrets());
    let (_server, client) = connect(fx.service(Some(CallerClass::Window))).await;
    for apps in [
        vec!["Gmail"],
        vec!["calendar", "Drive"],
        vec!["drive "],
        vec![""],
    ] {
        let e = start(&client, "", &apps)
            .await
            .expect_err("app desconocida");
        assert!(is_invalid_args(&e), "{apps:?}: {e:?}");
    }
    // Una app desconocida no debe haber dejado la ranura tomada.
    start(&client, "", &["calendar"])
        .await
        .expect("Start tras los errores");
}

#[tokio::test]
async fn start_with_no_apps_is_an_error() {
    let fx = Fx::new(&client_secrets());
    let (_server, client) = connect(fx.service(Some(CallerClass::Window))).await;
    let e = start(&client, "", &[]).await.expect_err("sin apps");
    window_text(&e);
    assert!(!is_denied(&e), "{e:?}");
}

#[tokio::test]
async fn start_reads_the_json_with_a_cap_and_never_echoes_its_content() {
    let fx = Fx::new("");
    let (_server, client) = connect(fx.service(Some(CallerClass::Window))).await;

    // Demasiado grande (pasa de 64 KiB), con un marcador que no debe salir en el error.
    let big = fx.dir.path().join("grande.json");
    let marker = "MARCADOR-SECRETO-DEL-ARCHIVO";
    std::fs::write(
        &big,
        format!("{{\"x\":\"{marker}{}\"}}", "a".repeat(70 * 1024)),
    )
    .expect("grande");
    let e = start(&client, big.to_str().expect("utf8"), &["calendar"])
        .await
        .expect_err("archivo grande");
    assert!(!window_text(&e).contains(marker), "{e:?}");

    // Una carpeta no es un archivo normal.
    let e = start(
        &client,
        fx.dir.path().to_str().expect("utf8"),
        &["calendar"],
    )
    .await
    .expect_err("una carpeta");
    window_text(&e);

    // Un JSON que no es de un cliente OAuth: error sin repetir su contenido.
    let wrong = fx.dir.path().join("otro.json");
    std::fs::write(
        &wrong,
        format!("{{\"installed\":{{\"client_id\":\"{marker}\"}}}}"),
    )
    .expect("otro");
    let e = start(&client, wrong.to_str().expect("utf8"), &["calendar"])
        .await
        .expect_err("JSON ajeno");
    assert!(!window_text(&e).contains(marker), "{e:?}");

    // Ninguno de los tres fallos dejó la ranura tomada.
    let ok = fx.json_file();
    start(&client, ok.to_str().expect("utf8"), &["calendar"])
        .await
        .expect("Start tras los errores");
}

#[tokio::test(start_paused = true)]
async fn a_second_start_within_the_window_is_limits_exceeded_and_after_it_the_slot_is_free() {
    let fx = Fx::new(&client_secrets());
    let (_server, client) = connect(fx.service(Some(CallerClass::Window))).await;
    let first = start(&client, "", &["calendar"])
        .await
        .expect("primer Start");
    let port = port_of(&first);

    let e = start(&client, "", &["calendar"])
        .await
        .expect_err("segundo Start");
    assert!(
        matches!(&e, zbus::Error::FDO(f) if matches!(**f, fdo::Error::LimitsExceeded(_))),
        "{e:?}"
    );
    assert!(listening(port), "el primer login sigue abierto");

    tokio::time::advance(LOGIN_WINDOW + Duration::from_secs(1)).await;
    let second = start(&client, "", &["calendar"])
        .await
        .expect("Start tras el plazo");
    assert_ne!(param(&first, "state"), param(&second, "state"));
    assert!(
        !listening(port),
        "el puerto del login caducado debe cerrarse"
    );
}

// ================================================================ FinishGoogleLogin

#[tokio::test]
async fn finish_without_a_start_is_an_error() {
    let fx = Fx::new(&client_secrets());
    let (_server, client) = connect(fx.service(Some(CallerClass::Window))).await;
    let e = finish(&client).await.expect_err("sin Start");
    window_text(&e);
    assert!(is_failed(&e), "{e:?}");
    // El error no deja la ranura tomada (PT M1).
    start(&client, "", &["calendar"])
        .await
        .expect("Start tras el error");
    let fx = Fx::new(&client_secrets());
    let (_server, client) = connect(fx.service(Some(CallerClass::Window))).await;
    finish(&client).await.expect_err("sin Start");
    reload(&client).await.expect("ReloadConfig tras el error");
}

#[tokio::test]
async fn finish_stores_the_trio_and_since_and_the_status_becomes_connected() {
    let fx = Fx::new(&client_secrets());
    let (token_base, _captured) = serve(reply(
        200,
        vec![("content-type", "application/json")],
        &token_json(CAL),
    ))
    .await;
    let service = fx
        .service(Some(CallerClass::Window))
        .with_google_urls(
            format!("{token_base}/token"),
            format!("{token_base}/revoke"),
        )
        .with_forge_dirs(fx.no_forges());
    let (_server, client) = connect(service).await;

    assert_eq!(status(&client).await[0].1, "disconnected");
    let url = start(&client, "", &["calendar"]).await.expect("Start");
    let done = tokio::spawn({
        let client = client.clone();
        async move { finish(&client).await }
    });
    // Fuera del hilo del runtime: el `join` bloquea y el canje del código necesita ese hilo para
    // contestar al navegador.
    let browser = browse(&url);
    let page = tokio::task::spawn_blocking(move || browser.join())
        .await
        .expect("tarea")
        .expect("navegador");
    done.await.expect("tarea").expect("Finish");
    assert!(page.starts_with("HTTP/1.1 200"), "{page}");

    let disk = fx.disk();
    let g = disk.google().expect("el trío completo");
    assert_eq!(g.refresh.expose(), REFRESH);
    assert_eq!(g.client_id.expose(), ID, "el cliente se conserva");
    assert!(disk.gcal_since().is_some_and(|t| t > 1_700_000_000));
    let google = &status(&client).await[0];
    assert_eq!(google.1, "connected");
    assert!(google.2 > SINCE - 1, "desde = gcal_since");
    // Tras el login, la ranura queda libre.
    start(&client, "", &["calendar"]).await.expect("otro Start");
}

#[tokio::test]
async fn finish_is_cancelled_when_the_window_goes_away_and_frees_the_slot() {
    let fx = Fx::new(&client_secrets());
    let service = fx.service(Some(CallerClass::Window));
    let gone = service.test_gone.clone().expect("test_gone");
    let (server, client) = connect(service).await;
    let url = start(&client, "", &["calendar"]).await.expect("Start");
    let done = tokio::spawn({
        let client = client.clone();
        async move { finish(&client).await }
    });
    until_finishing(&server).await;
    gone.cancel();
    let e = done.await.expect("tarea").expect_err("la ventana se fue");
    assert!(window_text(&e).contains("emisor"), "{e:?}");
    assert!(is_failed(&e), "{e:?}");
    // El `Start` de la ventana nueva no choca con el login abandonado.
    start(&client, "", &["calendar"])
        .await
        .expect("Start tras la cancelación");
    // Y el puerto viejo se suelta (la espera ve la bandera en su siguiente `poll` de 1 s).
    let port = port_of(&url);
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while listening(port) && std::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        !listening(port),
        "el puerto del login cancelado sigue abierto"
    );
}

#[tokio::test]
async fn during_finishing_start_finish_and_disconnect_are_limits_exceeded() {
    let fx = Fx::new(&full_secrets());
    let service = fx.service(Some(CallerClass::Window));
    let gone = service.test_gone.clone().expect("test_gone");
    let (server, client) = connect(service).await;
    start(&client, "", &["calendar"]).await.expect("Start");
    let done = tokio::spawn({
        let client = client.clone();
        async move { finish(&client).await }
    });
    until_finishing(&server).await;
    let running = "ya hay una conexión con Google en marcha";
    let e = start(&client, "", &["calendar"])
        .await
        .expect_err("Start durante Finish");
    assert!(is_limits(&e, running), "{e:?}");
    let e = finish(&client).await.expect_err("Finish durante Finish");
    assert!(is_limits(&e, running), "{e:?}");
    // SEC-M1: el `Finish` en marcha guardaría el token justo después de borrarlo.
    let e = disconnect(&client)
        .await
        .expect_err("Disconnect durante Finish");
    assert!(is_limits(&e, running), "{e:?}");
    assert!(fx.disk().google().is_some(), "la cuenta sigue en disco");
    gone.cancel();
    done.await.expect("tarea").expect_err("cancelado");
}

#[tokio::test]
async fn disconnect_with_a_prepared_login_is_limits_exceeded() {
    let fx = Fx::new(&full_secrets());
    let (_server, client) = connect(fx.service(Some(CallerClass::Window))).await;
    start(&client, "", &["calendar"]).await.expect("Start");
    let e = disconnect(&client).await.expect_err("login preparado");
    assert!(
        matches!(&e, zbus::Error::FDO(f) if matches!(**f, fdo::Error::LimitsExceeded(_))),
        "{e:?}"
    );
    assert!(fx.disk().google().is_some());
}

#[tokio::test(start_paused = true)]
async fn finish_with_an_expired_prepared_login_is_failed_and_closes_the_port() {
    let fx = Fx::new(&client_secrets());
    let (_server, client) = connect(fx.service(Some(CallerClass::Window))).await;
    let url = start(&client, "", &["calendar"]).await.expect("Start");
    tokio::time::advance(LOGIN_WINDOW + Duration::from_secs(1)).await;
    let e = finish(&client).await.expect_err("caducado");
    assert!(is_failed(&e), "{e:?}");
    window_text(&e);
    assert!(!listening(port_of(&url)), "se suelta el puerto");
}

#[tokio::test]
async fn with_a_window_login_prepared_the_island_is_denied_and_the_window_still_finishes() {
    let fx = Fx::new(&client_secrets());
    let token_base = token_server(CAL).await;
    let service = fx
        .service(Some(CallerClass::Window))
        .with_google_urls(
            format!("{token_base}/token"),
            format!("{token_base}/revoke"),
        )
        .with_forge_dirs(fx.no_forges());
    let (server, client) = connect(service).await;
    let url = start(&client, "", &["calendar"]).await.expect("Start");

    set_caller(&server, CallerClass::Island).await;
    let e = start(&client, "", &["calendar"]).await.expect_err("isla");
    assert!(is_denied(&e), "{e:?}");
    let e = finish(&client).await.expect_err("isla");
    assert!(is_denied(&e), "{e:?}");
    assert!(
        listening(port_of(&url)),
        "el login de la ventana sigue abierto"
    );

    set_caller(&server, CallerClass::Window).await;
    let done = tokio::spawn({
        let client = client.clone();
        async move { finish(&client).await }
    });
    let browser = browse(&url);
    tokio::task::spawn_blocking(move || browser.join())
        .await
        .expect("tarea")
        .expect("navegador");
    done.await.expect("tarea").expect("Finish de la ventana");
    assert_eq!(status(&client).await[0].1, "connected");
}

#[tokio::test]
async fn a_failed_finish_is_failed_without_secrets_frees_the_slot_and_is_no_fresh_login() {
    let fx = Fx::new(&full_secrets());
    let (token_base, _captured) = serve(reply(
        400,
        vec![("content-type", "application/json")],
        br#"{"error":"invalid_grant"}"#,
    ))
    .await;
    let dead = format!("http://127.0.0.1:{}", closed_port());
    // El compartido, revocado: tras un Finish fallido sigue `expired`.
    let shared = auth_at(&format!("{dead}/token"), &format!("{dead}/revoke"));
    assert!(!shared.revoke().await);
    let service = fx
        .service(Some(CallerClass::Window))
        .with_google(Some(shared))
        .with_google_urls(format!("{token_base}/token"), format!("{dead}/revoke"))
        .with_forge_dirs(fx.no_forges());
    let (_server, client) = connect(service).await;
    let e = login(&client).await.expect_err("Google rechaza el código");
    assert!(is_failed(&e), "{e:?}");
    window_text(&e);
    assert_eq!(fx.disk().google().expect("trío").refresh.expose(), REFRESH);
    assert_eq!(status(&client).await[0].1, "expired", "sin login nuevo");
    start(&client, "", &["calendar"])
        .await
        .expect("la ranura quedó libre");
}

#[tokio::test]
async fn a_good_finish_without_the_calendar_scope_is_partial() {
    // SF-A1 de la G2: el «Falta: Calendar» ya no se pierde en la salida de la terminal.
    let fx = Fx::new(&client_secrets());
    let token_base = token_server(OTHER).await;
    let service = fx
        .service(Some(CallerClass::Window))
        .with_google_urls(
            format!("{token_base}/token"),
            format!("{token_base}/revoke"),
        )
        .with_forge_dirs(fx.no_forges());
    let (_server, client) = connect(service).await;
    login(&client).await.expect("Finish");
    let google = status(&client).await.remove(0);
    assert_eq!(google.1, "partial");
    assert!(
        google.3.is_empty(),
        "un scope ajeno no sale: {:?}",
        google.3
    );
}

#[test]
fn no_login_error_reaches_the_window_with_terminal_wording() {
    let errors = [
        LoginError::Root,
        LoginError::ReadJson {
            path: PathBuf::from("/tmp/x.json"),
            reason: "pasa de 64 KiB".into(),
        },
        LoginError::ClientJson(ClientJsonError::NotInstalled),
        LoginError::Secrets(dayana_common::secrets::SaveKeyError::BadKey),
        LoginError::Io("no se pudo abrir el puerto local".into()),
        LoginError::Timeout,
        LoginError::ExchangeTimeout,
        LoginError::Redirect(RedirectError::State),
        LoginError::Token(GoogleError::Revoked),
        LoginError::Token(GoogleError::MissingPermission),
        LoginError::Token(GoogleError::Google("invalid_client".into())),
        LoginError::NoRefreshToken,
        LoginError::NoClient,
        LoginError::Cancelled,
        LoginError::NoApps,
    ];
    for e in &errors {
        let text = super::accounts::window_login_error(e);
        assert!(!text.is_empty(), "{e:?}");
        for bad in ["--google-login", "terminal", "no ejecutes"] {
            assert!(!text.contains(bad), "{e:?}: {text}");
        }
    }
}

// ================================================================ ReloadConfig ocupado

#[tokio::test]
async fn reload_config_during_a_prepared_login_is_limits_exceeded() {
    let fx = Fx::new(&client_secrets());
    let (_server, client) = connect(fx.service(Some(CallerClass::Window))).await;
    start(&client, "", &["calendar"]).await.expect("Start");
    let e = reload(&client).await.expect_err("login preparado");
    assert!(is_limits(&e, BUSY), "{e:?}");
}

#[tokio::test]
async fn reload_config_while_finishing_is_limits_exceeded_and_works_after_it_ends() {
    let fx = Fx::new(&client_secrets());
    let service = fx.service(Some(CallerClass::Window));
    let gone = service.test_gone.clone().expect("test_gone");
    let (server, client) = connect(service).await;
    start(&client, "", &["calendar"]).await.expect("Start");
    let done = tokio::spawn({
        let client = client.clone();
        async move { finish(&client).await }
    });
    until_finishing(&server).await;
    let e = reload(&client).await.expect_err("Finish en marcha");
    assert!(is_limits(&e, BUSY), "{e:?}");

    gone.cancel();
    done.await.expect("tarea").expect_err("cancelado");
    reload(&client)
        .await
        .expect("sin login, ReloadConfig se acepta");
}

#[tokio::test(start_paused = true)]
async fn reload_config_treats_an_expired_prepared_login_as_free() {
    let fx = Fx::new(&client_secrets());
    let (_server, client) = connect(fx.service(Some(CallerClass::Window))).await;
    let url = start(&client, "", &["calendar"]).await.expect("Start");
    tokio::time::advance(LOGIN_WINDOW + Duration::from_secs(1)).await;
    reload(&client)
        .await
        .expect("el Prepared caducado no bloquea");
    assert!(!listening(port_of(&url)), "se suelta el puerto");
}

// ================================================================ DisconnectGoogle

#[tokio::test]
async fn disconnect_with_the_network_down_is_false_but_clears_refresh_and_since() {
    let fx = Fx::new(&full_secrets());
    let dead = format!("http://127.0.0.1:{}", closed_port());
    let service = fx
        .service(Some(CallerClass::Window))
        .with_google_urls(format!("{dead}/token"), format!("{dead}/revoke"));
    let (_server, client) = connect(service).await;
    assert!(
        !disconnect(&client).await.expect("Disconnect"),
        "Google no confirmó"
    );
    let disk = fx.disk();
    assert!(disk.google().is_none(), "sin gcal_refresh");
    assert_eq!(disk.gcal_since(), None, "sin gcal_since");
    let (id, secret) = disk.google_client().expect("el cliente se conserva");
    assert_eq!((id.expose(), secret.expose()), (ID, SECRET));
    assert!(!disk.has_partial_google(), "desconectada no es un fallo");
    let text = std::fs::read_to_string(&fx.paths.secrets_file).expect("leer");
    assert!(!text.contains(REFRESH), "el refresh sigue en el archivo");
    assert!(text.contains(FAKE_KEY), "las demás claves se conservan");
}

#[tokio::test]
async fn disconnect_when_google_confirms_is_true_and_posts_the_disk_refresh_token() {
    let fx = Fx::new(&full_secrets());
    let (base, captured) = serve(reply(200, vec![], b"")).await;
    let service = fx
        .service(Some(CallerClass::Window))
        .with_google_urls(format!("{base}/token"), format!("{base}/revoke"));
    let (_server, client) = connect(service).await;
    assert!(disconnect(&client).await.expect("Disconnect"));
    let seen = captured.await.expect("servidor");
    assert!(
        seen.request_line.starts_with("POST /revoke "),
        "{}",
        seen.request_line
    );
    let body = String::from_utf8_lossy(&seen.body).into_owned();
    let sent = Url::parse(&format!("http://x/?{body}"))
        .expect("form")
        .query_pairs()
        .find(|(k, _)| k == "token")
        .map(|(_, v)| v.into_owned());
    assert_eq!(
        sent.as_deref(),
        Some(REFRESH),
        "se revoca el token de disco"
    );
    assert!(!body.contains(SECRET), "el secret no se manda a revocar");
    assert!(fx.disk().google().is_none());
}

#[tokio::test]
async fn disconnect_also_switches_off_the_shared_auth() {
    let fx = Fx::new(&full_secrets());
    let dead = format!("http://127.0.0.1:{}", closed_port());
    let shared = auth_at(&format!("{dead}/token"), &format!("{dead}/revoke"));
    let service = fx
        .service(Some(CallerClass::Window))
        .with_google(Some(Arc::clone(&shared)))
        .with_google_urls(format!("{dead}/token"), format!("{dead}/revoke"));
    let (_server, client) = connect(service).await;
    assert!(!shared.is_revoked());
    disconnect(&client).await.expect("Disconnect");
    assert!(shared.is_revoked(), "el monitor de Calendar debe apagarse");
}

#[tokio::test]
async fn disconnect_with_an_unwritable_secrets_file_is_failed_not_a_bool() {
    let fx = Fx::new(&full_secrets());
    fx.chmod(0o644); // `rewrite` carga estricto: no se puede borrar.
    let dead = format!("http://127.0.0.1:{}", closed_port());
    let service = fx
        .service(Some(CallerClass::Window))
        .with_google_urls(format!("{dead}/token"), format!("{dead}/revoke"));
    let (_server, client) = connect(service).await;
    let e = disconnect(&client).await.expect_err("el borrado falla");
    assert!(is_failed(&e), "{e:?}");
    let text = window_text(&e);
    assert!(!text.contains(REFRESH) && !text.contains(SECRET), "{text}");
}

#[tokio::test]
async fn disconnect_without_any_token_is_true() {
    let fx = Fx::new(&client_secrets());
    let (_server, client) = connect(fx.service(Some(CallerClass::Window))).await;
    assert!(
        disconnect(&client).await.expect("Disconnect"),
        "no quedaba permiso que revocar"
    );
    assert!(
        fx.disk().google_client().is_some(),
        "el cliente se conserva"
    );
}

#[tokio::test]
async fn disconnect_with_a_good_disk_token_and_a_shared_auth_without_network_is_true() {
    let fx = Fx::new(&full_secrets());
    let (base, _captured) = serve(reply(200, vec![], b"")).await;
    let dead = format!("http://127.0.0.1:{}", closed_port());
    let shared = auth_at(&format!("{dead}/token"), &format!("{dead}/revoke"));
    let service = fx
        .service(Some(CallerClass::Window))
        .with_google(Some(Arc::clone(&shared)))
        .with_google_urls(format!("{base}/token"), format!("{base}/revoke"));
    let (_server, client) = connect(service).await;
    assert!(
        disconnect(&client).await.expect("Disconnect"),
        "manda la revocación del token de disco"
    );
    assert!(shared.is_revoked());
    assert!(fx.disk().google().is_none());
}

#[tokio::test]
async fn disconnect_forgets_the_fresh_login() {
    // SEC-M2 de la G2: tras desconectar, un login anterior ya no tapa el `expired` del compartido.
    let fx = Fx::new(&client_secrets());
    let token_base = token_server(CAL).await;
    let dead = format!("http://127.0.0.1:{}", closed_port());
    let shared = auth_at(&format!("{dead}/token"), &format!("{dead}/revoke"));
    let service = fx
        .service(Some(CallerClass::Window))
        .with_google(Some(shared))
        .with_google_urls(format!("{token_base}/token"), format!("{dead}/revoke"))
        .with_forge_dirs(fx.no_forges());
    let (_server, client) = connect(service).await;
    login(&client).await.expect("Finish");
    assert_eq!(status(&client).await[0].1, "connected");
    disconnect(&client).await.expect("Disconnect");
    assert_eq!(status(&client).await[0].1, "disconnected");
    // Vuelve a haber un trío en disco (por otro camino) sin un login nuevo en este demonio.
    fx.set_secrets(&full_secrets());
    assert_eq!(status(&client).await[0].1, "expired");
}

// ================================================================ AccountStatus

#[tokio::test]
async fn account_status_lists_google_github_gitlab_and_the_forges_without_tools_are_missing() {
    let fx = Fx::new(&full_secrets());
    let service = fx
        .service(Some(CallerClass::Window))
        .with_forge_dirs(fx.no_forges());
    let (_server, client) = connect(service).await;
    let rows = status(&client).await;
    assert_eq!(
        rows.iter().map(|r| r.0.as_str()).collect::<Vec<_>>(),
        ["google", "github", "gitlab"]
    );
    assert_eq!(rows[0].1, "connected");
    assert_eq!(rows[0].2, SINCE);
    for forge in &rows[1..] {
        assert_eq!(
            (forge.1.as_str(), forge.2),
            ("missing_tool", 0),
            "{forge:?}"
        );
        assert!(forge.3.is_empty());
    }
}

#[tokio::test]
async fn account_status_reads_secrets_toml_on_every_call() {
    let fx = Fx::new("");
    let service = fx
        .service(Some(CallerClass::Window))
        .with_forge_dirs(fx.no_forges());
    let (_server, client) = connect(service).await;
    let before = status(&client).await.remove(0);
    assert_eq!((before.1.as_str(), before.2), ("disconnected", 0));

    fx.set_secrets(&full_secrets());
    let after = status(&client).await.remove(0);
    assert_eq!((after.1.as_str(), after.2), ("connected", SINCE));

    fx.set_secrets(&client_secrets());
    let gone = status(&client).await.remove(0);
    assert_eq!((gone.1.as_str(), gone.2), ("disconnected", 0));
}

#[tokio::test]
async fn account_status_google_only_lists_the_scopes_dayana_knows() {
    let fx = Fx::new(&full_secrets());
    let (base, _captured) = serve(reply(
        200,
        vec![("content-type", "application/json")],
        &token_json(&format!("{CAL} {OTHER}")),
    ))
    .await;
    let shared = auth_at(&format!("{base}/token"), &format!("{base}/revoke"));
    shared.access_token().await.expect("token");
    assert_eq!(
        shared.granted().expect("scope").len(),
        2,
        "Google mandó dos"
    );
    let service = fx
        .service(Some(CallerClass::Window))
        .with_google(Some(shared))
        .with_forge_dirs(fx.no_forges());
    let (_server, client) = connect(service).await;
    let google = status(&client).await.remove(0);
    assert_eq!(google.1, "connected");
    assert_eq!(google.3, [CAL], "un scope ajeno no sale por D-Bus");
}

#[tokio::test]
async fn account_status_is_expired_only_until_a_good_login_and_not_after() {
    let fx = Fx::new(&full_secrets());
    let (token_base, _captured) = serve(reply(
        200,
        vec![("content-type", "application/json")],
        &token_json(CAL),
    ))
    .await;
    let dead = format!("http://127.0.0.1:{}", closed_port());
    // El compartido, revocado (como tras un `invalid_grant`).
    let shared = auth_at(&format!("{dead}/token"), &format!("{dead}/revoke"));
    assert!(!shared.revoke().await);
    let service = fx
        .service(Some(CallerClass::Window))
        .with_google(Some(shared))
        .with_google_urls(format!("{token_base}/token"), format!("{dead}/revoke"))
        .with_forge_dirs(fx.no_forges());
    let (_server, client) = connect(service).await;
    assert_eq!(status(&client).await[0].1, "expired");

    // Reconecta sin recargar: el compartido sigue revocado, pero el disco ya tiene el token nuevo.
    let url = start(&client, "", &["calendar"]).await.expect("Start");
    let done = tokio::spawn({
        let client = client.clone();
        async move { finish(&client).await }
    });
    // Fuera del hilo del runtime, como en `finish_stores_the_trio_…`.
    let browser = browse(&url);
    tokio::task::spawn_blocking(move || browser.join())
        .await
        .expect("tarea")
        .expect("navegador");
    done.await.expect("tarea").expect("Finish");
    assert_eq!(
        status(&client).await[0].1,
        "connected",
        "no es `expired` tras un Finish bueno"
    );
}

#[tokio::test]
async fn account_status_without_secrets_toml_gives_three_rows_and_google_disconnected() {
    let fx = Fx::new("");
    std::fs::remove_file(&fx.paths.secrets_file).expect("borrar");
    let service = fx
        .service(Some(CallerClass::Window))
        .with_forge_dirs(fx.no_forges());
    let (_server, client) = connect(service).await;
    let rows = status(&client).await;
    assert_eq!(rows.len(), 3);
    assert_eq!((rows[0].1.as_str(), rows[0].2), ("disconnected", 0));
}

#[tokio::test]
async fn account_status_with_an_unsafe_secrets_toml_is_failed() {
    let fx = Fx::new(&full_secrets());
    fx.chmod(0o644);
    let service = fx
        .service(Some(CallerClass::Window))
        .with_forge_dirs(fx.no_forges());
    let (_server, client) = connect(service).await;
    let e = call(&client, "AccountStatus", &()).await.expect_err("644");
    assert!(is_failed(&e), "{e:?}");
    window_text(&e);
}
