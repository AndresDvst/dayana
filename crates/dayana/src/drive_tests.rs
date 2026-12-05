// En pruebas, un fallo de preparación debe abortar con mensaje; el servidor ignora a propósito
// los errores de escritura (el cliente puede cortar antes).
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::let_underscore_must_use
)]

//! MC-03 (RF-07.17, RF-05.12, ADR-50 a ADR-52): `Drive` contra servidores locales (`127.0.0.1`), sin
//! red real y sin tocar Drive de verdad. Se fija, siempre por `Executor::run` de una acción ya
//! autorizada (solo con `Granted` las que piden aprobación):
//! - `list`: el `q` lo arma el demonio con `\` y `'` escapadas; `pageSize=25`; los nombres salen sin
//!   control ni bidi; un `id` con forma rara se descarta; «(hay más)» con `nextPageToken`;
//! - `upload`: POST con `{name}` → `Location` (mismo origen y `/upload/…`, si no, no se hace el PUT)
//!   → un PUT con los bytes exactos; «Subido como "x" (id …)»; si el archivo cambió desde que se
//!   aprobó no se sube nada; un corte, plazo o 5xx durante el PUT dicen «no se sabe si se subió»,
//!   sin reintento (salvo el 401);
//! - `download`: archivo nuevo `0o600`; más de 100 MiB, cancelar o fallar lo borran (ese archivo);
//!   un destino que existe no se toca; 403 `fileNotDownloadable` da un texto fijo;
//! - `GoogleAuth::offered(GoogleApp)`: la oferta de la herramienta por permiso, con un solo fallo
//!   reciente compartido.

use std::collections::VecDeque;
use std::fs;
#[cfg(target_os = "linux")]
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
#[cfg(target_os = "linux")]
use std::time::Duration;

use dayana_common::db::Outcome;
use dayana_common::secrets::{ApiKey, GoogleCreds};
use reqwest::Url;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

use super::{
    Drive, MOTIVE_UNKNOWN, MOTIVE_UNKNOWN_APPLIED, NOT_DOWNLOADABLE, UNKNOWN_APPLIED,
    UNKNOWN_UPLOADED, upload_unknown,
};
use crate::exec::{Executor, RealRunner, ToolOutput};
use crate::google::{GoogleApp, GoogleAuth};
use crate::policy::approval::{ApprovalId, ApprovedBy, Decision, Granted, describe};
use crate::policy::risk::{PolicyEnv, Reason, Risk, classify};
use crate::policy::{Authorized, authorize};
use crate::tools::fs::PrepareError;
#[cfg(target_os = "linux")]
use crate::tools::fs::prepare;
use crate::tools::{Action, DriveAction, DriveId};

const ID: &str = "123-abc.apps.googleusercontent.com";
const SECRET: &str = "GOCSPX-fake_secret";
const REFRESH: &str = "1//0gFAKE_refresh-token";
const TOKEN_A: &str = "FAKE-ACCESS-A";
const TOKEN_B: &str = "FAKE-ACCESS-B";
const CAL: &str = "https://www.googleapis.com/auth/calendar.events.readonly";
const GMAIL: &str = "https://www.googleapis.com/auth/gmail.send";
const DRIVE: &str = "https://www.googleapis.com/auth/drive";
#[cfg(target_os = "linux")]
const MIB: usize = 1024 * 1024;

const INIT: &str = "/upload/drive/v3/files";
#[cfg(target_os = "linux")]
const SESSION: &str = "/upload/session/abc";
const FILES: &str = "/drive/v3/files";
const FILE_ID: &str = "1aB_c-D";
/// La carpeta destino de `move`.
const DEST: &str = "0BDest_1";

fn creds() -> GoogleCreds {
    GoogleCreds {
        client_id: ApiKey::new(ID.to_owned()),
        secret: ApiKey::new(SECRET.to_owned()),
        refresh: ApiKey::new(REFRESH.to_owned()),
    }
}

// ---------------------------------------------------------------- servidor con guion por método y ruta

#[derive(Clone, Debug)]
struct Seen {
    method: String,
    path: String,
    /// El destino de la petición, con su consulta.
    target: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Seen {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).expect("cuerpo JSON")
    }
    fn query(&self, key: &str) -> Option<String> {
        let url = Url::parse(&format!("http://x{}", self.target)).expect("URL");
        url.query_pairs()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.into_owned())
    }
}

/// Cómo contesta el servidor.
// shortcut: `Cut` y `Hold` solo los construyen las pruebas de subida y bajada de Linux; quitar el `allow` al portarlas.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[derive(Clone, Debug)]
enum Mode {
    /// Cabecera con `content-length`, cuerpo y cierre.
    Normal,
    /// Sin `content-length`: el cuerpo acaba al cerrar la conexión.
    NoLength,
    /// Lee la petición y corta la conexión sin contestar.
    Cut,
    /// Lee la petición y no contesta nunca.
    Hold,
    /// Cabecera con `content-length: n` y solo los primeros `sent` bytes del cuerpo; luego espera.
    Stall { declared: usize, sent: usize },
}

#[derive(Clone, Debug)]
struct Reply {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    mode: Mode,
}

/// `("MÉTODO /ruta", respuesta)`.
type Step = (String, Reply);

fn reply(status: u16, body: &[u8]) -> Reply {
    Reply {
        status,
        headers: Vec::new(),
        body: body.to_vec(),
        mode: Mode::Normal,
    }
}

fn step(method: &str, path: &str, r: Reply) -> Step {
    (format!("{method} {path}"), r)
}

struct Server {
    base: String,
    seen: Arc<Mutex<Vec<Seen>>>,
}

impl Server {
    fn on(&self, method: &str, path: &str) -> Vec<Seen> {
        self.seen
            .lock()
            .expect("candado")
            .iter()
            .filter(|s| s.method == method && s.path == path)
            .cloned()
            .collect()
    }
    fn total(&self) -> usize {
        self.seen.lock().expect("candado").len()
    }
    fn auth(&self) -> Arc<GoogleAuth> {
        // Sin tiempos de espera: así `tokio::time::pause` no adelanta temporizadores solo.
        let http = reqwest::Client::builder()
            .pool_max_idle_per_host(0)
            .build()
            .expect("cliente");
        Arc::new(
            GoogleAuth::new(
                http,
                format!("{}/token", self.base),
                format!("{}/revoke", self.base),
                creds(),
            )
            .allowing_any_host(),
        )
    }
    fn drive(&self) -> Drive {
        Drive::new(
            self.auth(),
            format!("{}/drive/v3", self.base),
            format!("{}{INIT}?uploadType=resumable", self.base),
        )
    }
    fn executor(&self) -> Executor<RealRunner> {
        Executor::new(RealRunner).with_drive(Arc::new(self.drive()))
    }
}

/// Una petición por conexión. El guion lo arma `script` con la base del propio servidor (para las
/// `Location`). Lo que no está en el guion da 500 con `{}`; queda anotado para que la prueba lo vea.
async fn serve(script: impl FnOnce(&str) -> Vec<Step>) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let queue: Arc<Mutex<VecDeque<Step>>> = Arc::new(Mutex::new(script(&base).into()));
    let seen2 = Arc::clone(&seen);
    tokio::spawn(async move {
        loop {
            let (mut sock, _) = listener.accept().await.expect("accept");
            let req = read_request(&mut sock).await;
            let key = format!("{} {}", req.method, req.path);
            seen2.lock().expect("candado").push(req);
            let r = {
                let mut q = queue.lock().expect("candado");
                let at = q.iter().position(|(k, _)| *k == key);
                at.and_then(|i| q.remove(i))
                    .map_or_else(|| reply(500, b"{}"), |(_, r)| r)
            };
            tokio::spawn(answer(sock, r));
        }
    });
    Server { base, seen }
}

async fn answer(mut sock: tokio::net::TcpStream, r: Reply) {
    let mut head = format!(
        "HTTP/1.1 {} X\r\ncontent-type: application/json\r\n",
        r.status
    );
    for (k, v) in &r.headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    match r.mode {
        // Se suelta el socket sin contestar.
        Mode::Cut => {}
        Mode::Hold => {
            let _held = sock;
            std::future::pending::<()>().await;
        }
        Mode::Normal => {
            head.push_str(&format!(
                "content-length: {}\r\nconnection: close\r\n\r\n",
                r.body.len()
            ));
            let _ = sock.write_all(head.as_bytes()).await;
            let _ = sock.write_all(&r.body).await;
            let _ = sock.shutdown().await;
        }
        Mode::NoLength => {
            head.push_str("connection: close\r\n\r\n");
            let _ = sock.write_all(head.as_bytes()).await;
            let _ = sock.write_all(&r.body).await;
            let _ = sock.shutdown().await;
        }
        Mode::Stall { declared, sent } => {
            head.push_str(&format!(
                "content-length: {declared}\r\nconnection: close\r\n\r\n"
            ));
            let _ = sock.write_all(head.as_bytes()).await;
            let _ = sock.write_all(&r.body[..sent.min(r.body.len())]).await;
            let _held = sock;
            std::future::pending::<()>().await;
        }
    }
}

async fn read_request(sock: &mut tokio::net::TcpStream) -> Seen {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 65536];
    let head_end = loop {
        let n = sock.read(&mut chunk).await.expect("leer");
        assert!(n > 0, "el cliente cerró antes de acabar la cabecera");
        buf.extend_from_slice(&chunk[..n]);
        if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break p + 4;
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let mut lines = head.split("\r\n");
    let request_line = lines.next().unwrap_or_default().to_owned();
    let mut parts = request_line.split(' ');
    let method = parts.next().unwrap_or_default().to_owned();
    let target = parts.next().unwrap_or_default().to_owned();
    let path = target.split('?').next().unwrap_or_default().to_owned();
    let headers: Vec<(String, String)> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned()))
        .collect();
    let len: usize = headers
        .iter()
        .find(|(k, _)| k == "content-length")
        .and_then(|(_, v)| v.parse().ok())
        .unwrap_or(0);
    while buf.len() < head_end + len {
        let n = sock.read(&mut chunk).await.expect("leer cuerpo");
        assert!(n > 0, "el cliente cerró antes de acabar el cuerpo");
        buf.extend_from_slice(&chunk[..n]);
    }
    Seen {
        method,
        path,
        target,
        headers,
        body: buf[head_end..head_end + len].to_vec(),
    }
}

fn token(access: &str, scope: &str) -> Step {
    step(
        "POST",
        "/token",
        reply(
            200,
            format!(
                r#"{{"access_token":"{access}","expires_in":3599,"token_type":"Bearer","scope":"{scope}"}}"#
            )
            .as_bytes(),
        ),
    )
}

#[cfg(target_os = "linux")]
fn init_ok(location: &str) -> Step {
    let mut r = reply(200, b"");
    r.headers.push(("location".to_owned(), location.to_owned()));
    step("POST", INIT, r)
}

#[cfg(target_os = "linux")]
fn put_ok(id: &str, name: &str) -> Step {
    step(
        "PUT",
        SESSION,
        reply(
            200,
            format!(r#"{{"id":"{id}","name":"{name}"}}"#).as_bytes(),
        ),
    )
}

#[cfg(target_os = "linux")]
fn put_with(r: Reply) -> Step {
    step("PUT", SESSION, r)
}

#[cfg(target_os = "linux")]
fn mode(status: u16, m: Mode) -> Reply {
    Reply {
        mode: m,
        ..reply(status, b"")
    }
}

// ---------------------------------------------------------------- entorno y autorización

struct Home {
    _tmp: TempDir,
    env: PolicyEnv,
}

fn home() -> Home {
    let tmp = TempDir::new().expect("TempDir");
    let env = PolicyEnv::for_tests(tmp.path(), 4242);
    Home { _tmp: tmp, env }
}

fn granted() -> Option<Decision> {
    let id = ApprovalId::new(1).expect("1 no es 0");
    Some(Decision::Approved(Granted::for_tests(
        id,
        ApprovedBy::Island,
    )))
}

impl Home {
    fn h(&self, rel: &str) -> PathBuf {
        self.env.home.join(rel)
    }

    fn file(&self, rel: &str, content: impl AsRef<[u8]>) -> PathBuf {
        let p = self.h(rel);
        fs::create_dir_all(p.parent().expect("padre")).expect("crear padre");
        fs::write(&p, content).expect("crear archivo");
        p
    }

    #[cfg(target_os = "linux")]
    /// Lo que hace `gate`: preparar y luego autorizar con la aprobación.
    fn upload(&self, path: &Path) -> Authorized {
        let raw = Action::Drive(DriveAction::Upload {
            path: path.to_path_buf(),
            folder: None,
            plan: None,
        });
        let ready = prepare(raw, &self.env).expect("preparar");
        authorize(ready, &self.env, granted()).expect("aprobada")
    }

    #[cfg(target_os = "linux")]
    fn download(&self, id: &str, path: &Path) -> Authorized {
        let action = Action::Drive(DriveAction::Download {
            id: DriveId::try_from(id).expect("id válido"),
            path: path.to_path_buf(),
            plan: None,
        });
        authorize(action, &self.env, granted()).expect("aprobada")
    }

    /// `list` es `Allow`: no necesita aprobación.
    fn list(&self, query: Option<&str>, folder_id: Option<&str>) -> Authorized {
        let action = Action::Drive(DriveAction::List {
            query: query.map(str::to_owned),
            folder_id: folder_id.map(|f| DriveId::try_from(f).expect("id válido")),
        });
        authorize(action, &self.env, None).expect("Allow")
    }
}

async fn run(s: &Server, a: Authorized) -> ToolOutput {
    s.executor().run(a, &CancellationToken::new()).await
}

// ================================================================ list

fn files_reply(body: Value) -> Step {
    step("GET", FILES, reply(200, body.to_string().as_bytes()))
}

#[tokio::test]
async fn list_arma_el_q_en_el_demonio_con_las_barras_y_comillas_escapadas() {
    let s = serve(|_| vec![token(TOKEN_A, DRIVE), files_reply(json!({"files": []}))]).await;
    let h = home();
    let out = run(&s, h.list(Some(r"O'Brien \ x"), None)).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    let reqs = s.on("GET", FILES);
    assert_eq!(reqs.len(), 1);
    let r = &reqs[0];
    assert_eq!(
        r.query("q").as_deref(),
        Some(r"name contains 'O\'Brien \\ x' and trashed=false")
    );
    assert_eq!(r.query("pageSize").as_deref(), Some("25"));
    let fields = r.query("fields").expect("fields");
    assert!(fields.starts_with("nextPageToken,files("), "{fields}");
    assert_eq!(
        r.header("authorization"),
        Some(format!("Bearer {TOKEN_A}").as_str())
    );
    assert_eq!(r.method, "GET");
}

#[tokio::test]
async fn list_con_carpeta_la_pone_en_el_q_y_sin_query_solo_filtra_la_papelera() {
    // `run` arma cada vez un ejecutor con su propia cuenta: un token por llamada.
    let s = serve(|_| {
        let mut steps = Vec::new();
        for _ in 0..3 {
            steps.push(token(TOKEN_A, DRIVE));
            steps.push(files_reply(json!({"files": []})));
        }
        steps
    })
    .await;
    let h = home();
    for (q, folder) in [
        (Some("x"), Some("root")),
        (None, Some("F1_a-b")),
        (None, None),
    ] {
        let out = run(&s, h.list(q, folder)).await;
        assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    }
    let qs: Vec<String> = s
        .on("GET", FILES)
        .iter()
        .map(|r| r.query("q").expect("q"))
        .collect();
    assert_eq!(
        qs,
        [
            "name contains 'x' and trashed=false and 'root' in parents",
            "trashed=false and 'F1_a-b' in parents",
            "trashed=false",
        ]
    );
}

#[tokio::test]
async fn list_enseña_una_linea_por_archivo_sin_control_ni_bidi_y_descarta_los_id_raros() {
    let body = json!({"files": [
        {"id": "ID_1", "name": "informe\u{202e}.pdf\nSEGUNDA-LINEA", "mimeType": "application/pdf",
         "size": "2048", "modifiedTime": "2026-11-10T10:00:00.000Z", "ownedByMe": true},
        {"id": "../etc", "name": "TRAMPA", "mimeType": "x"},
        {"id": "ID_3", "name": "sin tamaño", "mimeType": "application/vnd.google-apps.folder",
         "modifiedTime": "2026-11-11T10:00:00.000Z", "ownedByMe": false},
        {"id": "a b", "name": "TRAMPA2"},
    ]});
    let s = serve(|_| vec![token(TOKEN_A, DRIVE), files_reply(body)]).await;
    let out = run(&s, home().list(None, None)).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    let c = &out.content;
    assert!(c.contains("ID_1") && c.contains("ID_3"), "{c}");
    assert!(!c.contains("TRAMPA") && !c.contains("../etc"), "{c}");
    assert!(!c.contains('\u{202e}'), "bidi: {c:?}");
    // Dos archivos válidos = dos líneas: el salto del nombre no abre una tercera. Los dos ids raros
    // se cuentan en una línea aparte (SF-M1).
    assert_eq!(c.lines().filter(|l| l.contains(" · ")).count(), 2, "{c:?}");
    assert_eq!(
        c.lines().last(),
        Some("(2 entradas ignoradas por tener un id raro)"),
        "{c:?}"
    );
    assert!(c.contains("application/pdf") && c.contains("2048"), "{c}");
    assert!(!c.contains("(hay más)"), "{c}");
}

#[tokio::test]
async fn list_con_next_page_token_acaba_en_hay_mas_y_sin_resultados_lo_dice() {
    let one =
        json!({"files": [{"id": "ID_1", "name": "a", "mimeType": "x"}], "nextPageToken": "T"});
    let s = serve(|_| vec![token(TOKEN_A, DRIVE), files_reply(one)]).await;
    let out = run(&s, home().list(None, None)).await;
    assert_eq!(
        out.content.lines().last(),
        Some("(hay más)"),
        "{}",
        out.content
    );
    // El token de la página no se sigue ni se enseña: solo se avisa.
    assert!(!out.content.contains("\"T\""), "{}", out.content);
    assert_eq!(s.on("GET", FILES).len(), 1);

    let s = serve(|_| vec![token(TOKEN_A, DRIVE), files_reply(json!({"files": []}))]).await;
    let out = run(&s, home().list(Some("nada"), None)).await;
    assert_eq!(out.outcome, Outcome::Ok);
    assert!(
        out.content.to_lowercase().contains("no hay"),
        "{}",
        out.content
    );
    assert!(!out.content.contains("(hay más)"));
}

#[tokio::test]
async fn sin_cliente_de_drive_dice_como_conectarlo_y_no_sale_nada() {
    let s = serve(|_| vec![]).await;
    let out = Executor::new(RealRunner)
        .run(home().list(None, None), &CancellationToken::new())
        .await;
    assert_eq!(out.outcome, Outcome::Error);
    assert!(
        out.content.starts_with("Drive no está conectado"),
        "{}",
        out.content
    );
    assert!(
        out.content.contains("dayana --google-login") || out.content.contains("Ajustes > Apps"),
        "{}",
        out.content
    );
    assert_eq!(s.total(), 0);
}

// ================================================================ upload

#[cfg(target_os = "linux")]
/// Un servidor listo para una subida entera con éxito.
async fn upload_server(name: &str) -> Server {
    let name = name.to_owned();
    serve(move |base| {
        vec![
            token(TOKEN_A, DRIVE),
            init_ok(&format!("{base}{SESSION}")),
            put_ok(FILE_ID, &name),
        ]
    })
    .await
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn subir_hace_un_post_con_el_nombre_y_un_put_con_los_bytes_exactos() {
    let h = home();
    let bytes: Vec<u8> = (0..=255u8).cycle().take(70_000).collect();
    let f = h.file("Documentos/informe.pdf", &bytes);
    let s = upload_server("informe.pdf").await;
    let out = run(&s, h.upload(&f)).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert!(
        out.content
            .contains(&format!("Subido como \"informe.pdf\" (id {FILE_ID})")),
        "{}",
        out.content
    );
    let init = s.on("POST", INIT);
    assert_eq!(init.len(), 1);
    assert_eq!(init[0].json()["name"], "informe.pdf");
    assert!(
        init[0].json().get("parents").is_none(),
        "sin carpeta, a la raíz"
    );
    assert_eq!(init[0].query("uploadType").as_deref(), Some("resumable"));
    let put = s.on("PUT", SESSION);
    assert_eq!(put.len(), 1);
    assert_eq!(put[0].body, bytes);
    assert_eq!(put[0].header("content-length"), Some("70000"));
    for r in [&init[0], &put[0]] {
        assert_eq!(
            r.header("authorization"),
            Some(format!("Bearer {TOKEN_A}").as_str())
        );
    }
}

#[cfg(target_os = "linux")]
/// V-6: nunca se sigue otro origen ni otra ruta; el PUT no se hace y el bearer no sale.
#[tokio::test]
async fn una_location_ajena_se_rechaza_sin_hacer_el_put() {
    let h = home();
    let f = h.file("a.txt", b"secreto del usuario");
    let other = serve(|_| vec![]).await;
    let port = |base: &str| base.rsplit(':').next().expect("puerto").to_owned();
    type Location = Box<dyn Fn(&str) -> String>;
    let cases: Vec<Location> = vec![
        // Otro puerto, que además es otro servidor local.
        Box::new({
            let o = other.base.clone();
            move |_| format!("{o}{SESSION}")
        }),
        // Otro host con el mismo puerto.
        Box::new(move |b| format!("http://localhost:{}{SESSION}", port(b))),
        // Otro esquema.
        Box::new(move |b| format!("https://127.0.0.1:{}{SESSION}", port(b))),
        // Misma procedencia, otra ruta.
        Box::new(|b| format!("{b}/otra/sesion")),
        Box::new(|b| format!("{b}/uploadx/sesion")),
        // Credenciales en la URL.
        Box::new(move |b| format!("http://u:p@127.0.0.1:{}{SESSION}", port(b))),
    ];
    for (i, location) in cases.iter().enumerate() {
        let s = serve(|base| vec![token(TOKEN_A, DRIVE), init_ok(&location(base))]).await;
        let out = run(&s, h.upload(&f)).await;
        assert_eq!(out.outcome, Outcome::Error, "caso {i}: {}", out.content);
        assert!(
            !upload_unknown(&out),
            "caso {i}: nada se envió: {}",
            out.content
        );
        // Llegó a pedir la sesión: se rechazó por la `Location`, no por no hacer nada.
        assert_eq!(s.on("POST", INIT).len(), 1, "caso {i}");
        let puts = s
            .seen
            .lock()
            .expect("candado")
            .iter()
            .filter(|r| r.method == "PUT")
            .count();
        assert_eq!(puts, 0, "caso {i}");
        assert_eq!(
            other.total(),
            0,
            "caso {i}: el otro servidor no recibe nada"
        );
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn si_el_archivo_cambia_de_tamano_tras_aprobar_no_se_sube_nada() {
    let h = home();
    let f = h.file("a.txt", b"uno");
    let a = h.upload(&f);
    fs::write(&f, b"uno y mas").expect("cambiar");
    let s = upload_server("a.txt").await;
    let out = run(&s, a).await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert!(
        out.content
            .contains("el archivo cambió desde que lo aprobaste"),
        "{}",
        out.content
    );
    assert!(!upload_unknown(&out));
    assert!(s.on("POST", INIT).is_empty() && s.on("PUT", SESSION).is_empty());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn si_otro_archivo_del_mismo_tamano_ocupa_su_sitio_tampoco_se_sube() {
    let h = home();
    let f = h.file("a.txt", b"AAAA");
    let a = h.upload(&f);
    let other = h.file("otro.txt", b"BBBB");
    fs::rename(&other, &f).expect("sustituir");
    let s = upload_server("a.txt").await;
    let out = run(&s, a).await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert!(
        out.content
            .contains("el archivo cambió desde que lo aprobaste"),
        "{}",
        out.content
    );
    assert!(s.on("POST", INIT).is_empty() && s.on("PUT", SESSION).is_empty());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn sin_plan_no_se_sube_nada() {
    let h = home();
    let f = h.file("a.txt", b"x");
    let raw = Action::Drive(DriveAction::Upload {
        path: f,
        folder: None,
        plan: None,
    });
    let a = authorize(raw, &h.env, granted()).expect("aprobada");
    let s = upload_server("a.txt").await;
    let out = run(&s, a).await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert_eq!(s.total(), 0);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn un_5xx_o_un_corte_durante_el_put_dicen_que_no_se_sabe_y_no_se_reintentan() {
    let h = home();
    let f = h.file("a.txt", b"contenido");
    let cases = [("5xx", reply(503, b"{}")), ("corte", mode(200, Mode::Cut))];
    for (name, r) in cases {
        let s = serve(|base| {
            vec![
                token(TOKEN_A, DRIVE),
                init_ok(&format!("{base}{SESSION}")),
                put_with(r),
            ]
        })
        .await;
        let out = run(&s, h.upload(&f)).await;
        assert_eq!(out.outcome, Outcome::Error, "{name}: {}", out.content);
        assert!(
            out.content.starts_with(UNKNOWN_UPLOADED),
            "{name}: {}",
            out.content
        );
        assert!(upload_unknown(&out), "{name}");
        assert_eq!(s.on("PUT", SESSION).len(), 1, "{name}: sin reintento");
    }
}

#[cfg(target_os = "linux")]
#[tokio::test(start_paused = true)]
async fn un_plazo_agotado_durante_el_put_dice_que_no_se_sabe() {
    let h = home();
    let f = h.file("a.txt", b"contenido");
    let s = serve(|base| {
        vec![
            token(TOKEN_A, DRIVE),
            init_ok(&format!("{base}{SESSION}")),
            put_with(mode(200, Mode::Hold)),
        ]
    })
    .await;
    let out = run(&s, h.upload(&f)).await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert!(upload_unknown(&out), "{}", out.content);
    assert_eq!(s.on("PUT", SESSION).len(), 1);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn un_401_en_el_put_se_reintenta_una_vez_con_un_token_nuevo() {
    let h = home();
    let f = h.file("a.txt", b"contenido");
    let s = serve(|base| {
        vec![
            token(TOKEN_A, DRIVE),
            init_ok(&format!("{base}{SESSION}")),
            put_with(reply(401, b"{}")),
            token(TOKEN_B, DRIVE),
            put_ok(FILE_ID, "a.txt"),
        ]
    })
    .await;
    let out = run(&s, h.upload(&f)).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    let puts = s.on("PUT", SESSION);
    assert_eq!(puts.len(), 2);
    assert_eq!(
        puts[1].header("authorization"),
        Some(format!("Bearer {TOKEN_B}").as_str())
    );
    assert_eq!(puts[1].body, b"contenido");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn si_el_post_inicial_falla_no_salio_nada_y_no_hay_put() {
    let h = home();
    let f = h.file("a.txt", b"x");
    for status in [403, 404, 500] {
        let s = serve(|_| {
            vec![
                token(TOKEN_A, DRIVE),
                step("POST", INIT, reply(status, b"{}")),
            ]
        })
        .await;
        let out = run(&s, h.upload(&f)).await;
        assert_eq!(out.outcome, Outcome::Error, "{status}: {}", out.content);
        assert!(!upload_unknown(&out), "{status}: {}", out.content);
        assert_eq!(
            s.on("POST", INIT).len(),
            1,
            "{status}: llegó a pedir la sesión"
        );
        assert!(s.on("PUT", SESSION).is_empty(), "{status}");
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn un_put_que_acaba_bien_con_un_id_raro_dice_que_no_se_sabe_y_no_lo_repite() {
    let h = home();
    let f = h.file("a.txt", b"x");
    for body in [
        &br#"{"id":"../x","name":"a.txt"}"#[..],
        b"no es json",
        b"{}",
    ] {
        let s = serve(|base| {
            vec![
                token(TOKEN_A, DRIVE),
                init_ok(&format!("{base}{SESSION}")),
                put_with(reply(200, body)),
            ]
        })
        .await;
        let out = run(&s, h.upload(&f)).await;
        assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
        assert!(upload_unknown(&out), "{}", out.content);
        assert!(!out.content.contains("../x"), "{}", out.content);
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn solo_se_aceptan_200_y_201_en_el_put() {
    let h = home();
    let f = h.file("a.txt", b"x");
    for (status, ok) in [(200, true), (201, true), (308, false), (204, false)] {
        let s = serve(|base| {
            vec![
                token(TOKEN_A, DRIVE),
                init_ok(&format!("{base}{SESSION}")),
                put_with(reply(
                    status,
                    format!(r#"{{"id":"{FILE_ID}","name":"a.txt"}}"#).as_bytes(),
                )),
            ]
        })
        .await;
        let out = run(&s, h.upload(&f)).await;
        assert_eq!(out.outcome == Outcome::Ok, ok, "{status}: {}", out.content);
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn cancelar_a_mitad_del_put_dice_que_no_se_sabe_y_antes_de_empezar_no_sale_nada() {
    let h = home();
    let f = h.file("a.txt", b"x");
    let s = serve(|base| {
        vec![
            token(TOKEN_A, DRIVE),
            init_ok(&format!("{base}{SESSION}")),
            put_with(mode(200, Mode::Hold)),
        ]
    })
    .await;
    let cancel = CancellationToken::new();
    let ex = s.executor();
    let go = ex.run(h.upload(&f), &cancel);
    let wait_put = async {
        // Acotado: sin implementación, el PUT nunca llega y la prueba debe fallar, no colgarse.
        for _ in 0..400 {
            if !s.on("PUT", SESSION).is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        cancel.cancel();
    };
    let (out, ()) = tokio::join!(go, wait_put);
    assert_eq!(out.outcome, Outcome::Cancelled, "{}", out.content);
    assert!(upload_unknown(&out), "{}", out.content);

    let s = upload_server("a.txt").await;
    let cancel = CancellationToken::new();
    cancel.cancel();
    let out = s.executor().run(h.upload(&f), &cancel).await;
    assert_eq!(out.outcome, Outcome::Cancelled);
    assert!(!upload_unknown(&out), "{}", out.content);
    assert_eq!(s.total(), 0);
}

#[test]
fn el_motivo_y_el_prefijo_del_registro_son_los_fijos() {
    assert_eq!(MOTIVE_UNKNOWN, "no_se_sabe_si_se_subio");
    assert_eq!(UNKNOWN_UPLOADED, "no se sabe si se subió el archivo");
    let ok = ToolOutput {
        content: format!("{UNKNOWN_UPLOADED}: corte"),
        outcome: Outcome::Error,
        exit_code: None,
    };
    assert!(upload_unknown(&ok));
    for (content, outcome) in [
        (format!("{UNKNOWN_UPLOADED}: x"), Outcome::Ok),
        ("falló".to_owned(), Outcome::Error),
    ] {
        let out = ToolOutput {
            content,
            outcome,
            exit_code: None,
        };
        assert!(!upload_unknown(&out));
    }
}

// ================================================================ download

#[cfg(target_os = "linux")]
fn media(r: Reply) -> Step {
    step("GET", &format!("{FILES}/{FILE_ID}"), r)
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn bajar_crea_el_archivo_con_modo_0600_y_los_bytes_exactos() {
    let h = home();
    fs::create_dir_all(h.h("Descargas")).expect("carpeta");
    let dest = h.h("Descargas/x.pdf");
    let bytes: Vec<u8> = (0..=255u8).cycle().take(300_000).collect();
    let s = serve(|_| vec![token(TOKEN_A, DRIVE), media(reply(200, &bytes))]).await;
    let out = run(&s, h.download(FILE_ID, &dest)).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert!(out.content.starts_with("Bajado a "), "{}", out.content);
    assert_eq!(fs::read(&dest).expect("leer"), bytes);
    assert_eq!(
        fs::metadata(&dest).expect("meta").permissions().mode() & 0o777,
        0o600
    );
    let req = &s.on("GET", &format!("{FILES}/{FILE_ID}"))[0];
    assert_eq!(req.query("alt").as_deref(), Some("media"));
    assert_eq!(
        req.header("authorization"),
        Some(format!("Bearer {TOKEN_A}").as_str())
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn un_destino_que_ya_existe_da_error_sin_tocarlo() {
    let h = home();
    let dest = h.file("Descargas/x.pdf", b"viejo");
    let s = serve(|_| vec![token(TOKEN_A, DRIVE), media(reply(200, b"NUEVO"))]).await;
    let out = run(&s, h.download(FILE_ID, &dest)).await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert!(out.content.contains("ya existe"), "{}", out.content);
    assert_eq!(fs::read(&dest).expect("leer"), b"viejo");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn mas_de_100_mib_declarados_se_rechazan_antes_de_crear_el_archivo() {
    let h = home();
    fs::create_dir_all(h.h("Descargas")).expect("carpeta");
    let dest = h.h("Descargas/x.bin");
    let big = Mode::Stall {
        declared: 100 * MIB + 1,
        sent: 0,
    };
    let s = serve(|_| vec![token(TOKEN_A, DRIVE), media(mode(200, big))]).await;
    let out = run(&s, h.download(FILE_ID, &dest)).await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert!(!dest.exists(), "no se creó nada");
    assert_eq!(
        s.on("GET", &format!("{FILES}/{FILE_ID}")).len(),
        1,
        "llegó a pedirlo"
    );
    assert!(out.content.contains("100 MiB"), "{}", out.content);
    // 100 MiB justos sí caben: se llega a crear el archivo (aquí el servidor se queda a medias).
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn sin_content_length_y_pasados_100_mib_se_borra_ese_archivo() {
    let h = home();
    fs::create_dir_all(h.h("Descargas")).expect("carpeta");
    let dest = h.h("Descargas/x.bin");
    let body = vec![7u8; 100 * MIB + 1];
    let r = Reply {
        mode: Mode::NoLength,
        ..reply(200, &body)
    };
    let s = serve(|_| vec![token(TOKEN_A, DRIVE), media(r)]).await;
    let out = run(&s, h.download(FILE_ID, &dest)).await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert!(
        out.content.contains("se quitó el archivo a medias"),
        "{}",
        out.content
    );
    assert!(!dest.exists(), "el archivo a medias se borró");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn cancelar_a_mitad_de_la_bajada_borra_el_archivo() {
    let h = home();
    fs::create_dir_all(h.h("Descargas")).expect("carpeta");
    let dest = h.h("Descargas/x.bin");
    let r = Reply {
        mode: Mode::Stall {
            declared: 10_000,
            sent: 100,
        },
        ..reply(200, &[1u8; 100])
    };
    let s = serve(|_| vec![token(TOKEN_A, DRIVE), media(r)]).await;
    let cancel = CancellationToken::new();
    let ex = s.executor();
    let go = ex.run(h.download(FILE_ID, &dest), &cancel);
    let wait_partial = async {
        // Hay algo escrito: se cancela con el archivo a medias.
        for _ in 0..400 {
            if fs::metadata(&dest).is_ok_and(|m| m.len() > 0) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        cancel.cancel();
    };
    let (out, ()) = tokio::join!(go, wait_partial);
    assert_eq!(out.outcome, Outcome::Cancelled, "{}", out.content);
    assert!(
        out.content.contains("se quitó el archivo a medias"),
        "{}",
        out.content
    );
    assert!(!dest.exists());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn un_403_file_not_downloadable_da_el_texto_fijo_y_no_deja_archivo() {
    let h = home();
    fs::create_dir_all(h.h("Descargas")).expect("carpeta");
    let dest = h.h("Descargas/x.doc");
    let body =
        br#"{"error":{"errors":[{"reason":"fileNotDownloadable","message":"SECRETO-DE-GOOGLE"}]}}"#;
    let s = serve(|_| vec![token(TOKEN_A, DRIVE), media(reply(403, body))]).await;
    let out = run(&s, h.download(FILE_ID, &dest)).await;
    assert_eq!(out.outcome, Outcome::Error);
    assert_eq!(out.content, NOT_DOWNLOADABLE);
    assert!(!dest.exists());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn otros_errores_de_la_bajada_no_dejan_archivo_ni_repiten_el_cuerpo_de_google() {
    let h = home();
    fs::create_dir_all(h.h("Descargas")).expect("carpeta");
    for status in [404, 500] {
        let dest = h.h(&format!("Descargas/x{status}.bin"));
        let s = serve(|_| vec![token(TOKEN_A, DRIVE), media(reply(status, b"CUERPO-AJENO"))]).await;
        let out = run(&s, h.download(FILE_ID, &dest)).await;
        assert_eq!(out.outcome, Outcome::Error, "{status}");
        assert!(!out.content.contains("CUERPO-AJENO"), "{}", out.content);
        assert_eq!(
            s.on("GET", &format!("{FILES}/{FILE_ID}")).len(),
            1,
            "{status}"
        );
        assert!(!dest.exists(), "{status}");
    }
}

// ================================================================ ¿se ofrece la herramienta?

#[tokio::test]
async fn con_el_permiso_conocido_se_ofrece_sin_pedir_nada_y_sin_el_no() {
    let s = serve(|_| vec![token(TOKEN_A, &format!("{CAL} {DRIVE}"))]).await;
    let auth = s.auth();
    auth.access_token().await.expect("token");
    assert_eq!(s.total(), 1);
    assert!(auth.offered(GoogleApp::Drive).await);
    assert!(auth.offered(GoogleApp::Calendar).await);
    assert!(!auth.offered(GoogleApp::Gmail).await);
    assert_eq!(s.total(), 1, "ya se sabía: no pide otro token");
}

#[tokio::test]
async fn con_los_permisos_desconocidos_pide_un_token_y_decide_con_lo_que_trae() {
    let s = serve(|_| vec![token(TOKEN_A, &format!("{GMAIL} {DRIVE}"))]).await;
    let auth = s.auth();
    assert_eq!(auth.granted(), None);
    assert!(auth.offered(GoogleApp::Drive).await);
    assert!(auth.offered(GoogleApp::Gmail).await);
    assert!(!auth.offered(GoogleApp::Calendar).await);
    assert_eq!(s.on("POST", "/token").len(), 1);
}

/// Un solo «fallo reciente» para toda la cuenta: un token y un plazo de 3 s, no uno por app. Uno
/// permanente no ofrece nada; uno transitorio (un 5xx) ofrece las herramientas (SF-M3).
#[tokio::test]
async fn un_fallo_del_token_se_comparte_entre_apps_y_no_se_vuelve_a_pedir() {
    for (status, body, offered) in [
        (400, &br#"{"error":"invalid_client"}"#[..], false),
        (500, &b"{}"[..], true),
    ] {
        let s = serve(|_| {
            vec![
                step("POST", "/token", reply(status, body)),
                token(TOKEN_A, DRIVE),
            ]
        })
        .await;
        let auth = s.auth();
        for app in [GoogleApp::Gmail, GoogleApp::Drive, GoogleApp::Calendar] {
            assert_eq!(auth.offered(app).await, offered, "{status} {app:?}");
        }
        assert_eq!(
            s.on("POST", "/token").len(),
            1,
            "{status}: los demás no pagan otra espera"
        );
    }
}

#[tokio::test]
async fn un_token_sin_scope_o_revocado_no_ofrece_nada() {
    let s = serve(|_| {
        vec![step(
            "POST",
            "/token",
            reply(
                200,
                br#"{"access_token":"X","expires_in":3599,"token_type":"Bearer"}"#,
            ),
        )]
    })
    .await;
    assert!(!s.auth().offered(GoogleApp::Drive).await);
    assert_eq!(
        s.on("POST", "/token").len(),
        1,
        "pidió el token para decidir"
    );
    let s = serve(|_| {
        vec![step(
            "POST",
            "/token",
            reply(400, br#"{"error":"invalid_grant"}"#),
        )]
    })
    .await;
    assert!(!s.auth().offered(GoogleApp::Drive).await);
    assert_eq!(s.on("POST", "/token").len(), 1);
}

// ================================================================ G2 de MC-03

#[cfg(target_os = "linux")]
/// PT-A1: aprobada con `enl` como carpeta normal; antes de bajar, `enl` pasa a ser un enlace a la
/// configuración de Dayana. Se reclasifica la carpeta real: no se crea nada y ni se pide el archivo.
#[tokio::test]
async fn bajar_por_una_carpeta_que_paso_a_ser_un_enlace_a_la_configuracion_no_crea_nada() {
    let h = home();
    fs::create_dir_all(h.h("Descargas/enl")).expect("carpeta");
    fs::create_dir_all(h.h(".config/dayana")).expect("configuración");
    let a = h.download(FILE_ID, &h.h("Descargas/enl/config.toml"));
    fs::remove_dir(h.h("Descargas/enl")).expect("quitar");
    std::os::unix::fs::symlink(h.h(".config/dayana"), h.h("Descargas/enl")).expect("enlace");
    let s = serve(|_| vec![token(TOKEN_A, DRIVE), media(reply(200, b"PISADO"))]).await;
    let out = run(&s, a).await;
    assert_eq!(out.outcome, Outcome::NotExecuted, "{}", out.content);
    assert!(!h.h(".config/dayana/config.toml").exists());
    assert_eq!(s.total(), 0, "el destino se mira antes de pedir nada");
}

#[cfg(target_os = "linux")]
/// PT-A1: preparada con `enl` como carpeta normal; luego `enl` lleva a la configuración de Dayana.
/// Lo que hay detrás es el MISMO archivo (un enlace duro, con su `(dev, ino, tamaño, mtime, ctime)`
/// intacto): solo la reclasificación con `Read` de la ruta real lo para, y antes de comparar el sello,
/// así que es `NotExecuted` y no «cambió desde que lo aprobaste».
#[tokio::test]
async fn subir_por_una_carpeta_que_paso_a_ser_un_enlace_a_la_configuracion_no_sube_nada() {
    use std::os::unix::fs::MetadataExt;
    let h = home();
    let f = h.file("enl/secrets.toml", b"publico");
    fs::create_dir_all(h.h(".config/dayana")).expect("configuración");
    let inside = h.h(".config/dayana/secrets.toml");
    // Antes de preparar: crear el enlace duro cambia el `ctime`, y así ya va en el sello.
    fs::hard_link(&f, &inside).expect("enlace duro");
    let a = h.upload(&f);
    let seal = |m: &fs::Metadata| {
        (
            m.dev(),
            m.ino(),
            m.len(),
            m.mtime(),
            m.mtime_nsec(),
            m.ctime(),
            m.ctime_nsec(),
        )
    };
    let before = seal(&fs::metadata(&f).expect("meta"));
    // Renombrar la carpeta no toca el inodo del archivo (quitar `enl/secrets.toml` sí cambiaría su
    // `ctime`).
    fs::rename(h.h("enl"), h.h("enl-viejo")).expect("apartar");
    std::os::unix::fs::symlink(h.h(".config/dayana"), h.h("enl")).expect("enlace");
    assert_eq!(
        seal(&fs::metadata(&f).expect("meta")),
        before,
        "el mismo archivo"
    );
    let s = upload_server("secrets.toml").await;
    let out = run(&s, a).await;
    assert_eq!(out.outcome, Outcome::NotExecuted, "{}", out.content);
    assert!(
        !out.content.contains("cambió desde que lo aprobaste"),
        "lo paró la reclasificación, no el sello: {}",
        out.content
    );
    assert!(!upload_unknown(&out), "{}", out.content);
    assert_eq!(s.total(), 0, "ni el token");
}

#[cfg(target_os = "linux")]
/// PT-A1 (M-2): un destino protegido POR NOMBRE (`.env`) en una carpeta libre. Aprobado para esa
/// ruta, se crea. Si tras aprobar su carpeta pasa a ser otra (libre también), el nombre sigue siendo
/// protegido pero la ruta real ya no es la aprobada: no se crea nada ni se pide el archivo.
#[tokio::test]
async fn bajar_a_un_destino_protegido_por_nombre_solo_vale_en_la_ruta_aprobada() {
    let h = home();
    fs::create_dir_all(h.h("Descargas")).expect("carpeta");
    let env_file = h.h("Descargas/.env");
    let s = serve(|_| vec![token(TOKEN_A, DRIVE), media(reply(200, b"A=1"))]).await;
    let out = run(&s, h.download(FILE_ID, &env_file)).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(fs::read(&env_file).expect("leer"), b"A=1");

    fs::create_dir_all(h.h("d")).expect("carpeta");
    let a = h.download(FILE_ID, &h.h("d/.env"));
    fs::rename(h.h("d"), h.h("e")).expect("mover");
    std::os::unix::fs::symlink(h.h("e"), h.h("d")).expect("enlace");
    let s = serve(|_| vec![token(TOKEN_A, DRIVE), media(reply(200, b"B=2"))]).await;
    let out = run(&s, a).await;
    assert_eq!(out.outcome, Outcome::NotExecuted, "{}", out.content);
    assert!(!h.h("e/.env").exists(), "no se creó en la carpeta real");
    assert_eq!(s.total(), 0);
}

#[cfg(target_os = "linux")]
/// PT-A1: el plan guarda la ruta real y `read_upload` la compara. Mover la carpeta y repuntar el
/// enlace conserva `(dev, ino, tamaño, mtime, ctime)` del archivo, pero no su ruta real.
#[tokio::test]
async fn si_la_ruta_real_cambia_aunque_sea_el_mismo_archivo_no_se_sube() {
    let h = home();
    h.file("real1/a.txt", b"uno");
    std::os::unix::fs::symlink(h.h("real1"), h.h("atajo")).expect("enlace");
    let a = h.upload(&h.h("atajo/a.txt"));
    let before = fs::metadata(h.h("real1/a.txt")).expect("meta");
    fs::rename(h.h("real1"), h.h("real2")).expect("mover");
    fs::remove_file(h.h("atajo")).expect("quitar enlace");
    std::os::unix::fs::symlink(h.h("real2"), h.h("atajo")).expect("enlace");
    let after = fs::metadata(h.h("real2/a.txt")).expect("meta");
    use std::os::unix::fs::MetadataExt;
    let seal = |m: &fs::Metadata| {
        (
            m.dev(),
            m.ino(),
            m.len(),
            m.mtime(),
            m.mtime_nsec(),
            m.ctime(),
            m.ctime_nsec(),
        )
    };
    assert_eq!(seal(&before), seal(&after), "el mismo archivo, intacto");
    let s = upload_server("a.txt").await;
    let out = run(&s, a).await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert!(
        out.content
            .contains("el archivo cambió desde que lo aprobaste"),
        "{}",
        out.content
    );
    assert_eq!(s.total(), 0);
}

#[cfg(target_os = "linux")]
/// SEC-M2: un cambio en sitio del mismo tamaño, con el `mtime` devuelto a su valor, se ve por `ctime`.
#[tokio::test]
async fn un_cambio_en_sitio_del_mismo_tamano_tampoco_se_sube() {
    let h = home();
    let f = h.file("a.txt", b"AAAA");
    let a = h.upload(&f);
    let mtime = fs::metadata(&f).expect("meta").modified().expect("mtime");
    // Más que el grano del reloj del núcleo (4-10 ms): el `ctime` nuevo no puede coincidir.
    std::thread::sleep(Duration::from_millis(50));
    fs::write(&f, b"BBBB").expect("cambiar");
    fs::File::options()
        .write(true)
        .open(&f)
        .expect("abrir")
        .set_modified(mtime)
        .expect("devolver el mtime");
    let s = upload_server("a.txt").await;
    let out = run(&s, a).await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert!(
        out.content
            .contains("el archivo cambió desde que lo aprobaste"),
        "{}",
        out.content
    );
    assert_eq!(s.total(), 0);
}

#[cfg(target_os = "linux")]
/// PT-M3: con el cliente de producción (sin seguir redirecciones), un 307 del PUT hacia otro servidor
/// no se sigue: ni los bytes ni el *bearer* salen hacia allí.
#[tokio::test]
async fn un_307_del_put_hacia_otro_servidor_no_se_sigue() {
    let h = home();
    let f = h.file("a.txt", b"secreto del usuario");
    let other = serve(|_| vec![]).await;
    let to = format!("{}{SESSION}", other.base);
    let s = serve(|base| {
        let mut r = reply(307, b"");
        r.headers.push(("location".to_owned(), to.clone()));
        vec![
            token(TOKEN_A, DRIVE),
            init_ok(&format!("{base}{SESSION}")),
            put_with(r),
        ]
    })
    .await;
    let http = crate::providers::http::client_builder(
        Duration::from_secs(5),
        Duration::from_secs(30),
        false,
    )
    .build()
    .expect("cliente");
    let auth = GoogleAuth::new(
        http,
        format!("{}/token", s.base),
        format!("{}/revoke", s.base),
        creds(),
    )
    .allowing_any_host();
    let drive = Drive::new(
        Arc::new(auth),
        format!("{}/drive/v3", s.base),
        format!("{}{INIT}?uploadType=resumable", s.base),
    );
    let out = Executor::new(RealRunner)
        .with_drive(Arc::new(drive))
        .run(h.upload(&f), &CancellationToken::new())
        .await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert_eq!(s.on("PUT", SESSION).len(), 1);
    assert_eq!(other.total(), 0, "el otro servidor no recibe nada");
}

/// PT-B1: sin conexión al PUT no salió nada; un corte, un plazo o un 5xx con la conexión abierta, sí
/// pudo (el 401 ya se reintentó dentro).
#[test]
fn sin_conexion_al_put_no_es_no_se_sabe_y_un_corte_o_un_5xx_si() {
    use crate::google::GoogleError;
    let unknown = |e| matches!(super::put_failed(e), super::UploadEnd::Unknown(..));
    assert!(!unknown(GoogleError::NoConnection));
    assert!(!unknown(GoogleError::Status {
        code: 403,
        reason: None
    }));
    assert!(!unknown(GoogleError::MissingPermission));
    assert!(unknown(GoogleError::Network(
        "se cortó la conexión con Google"
    )));
    assert!(unknown(GoogleError::Network("tiempo de espera agotado")));
    assert!(unknown(GoogleError::Status {
        code: 503,
        reason: None
    }));
    let out = super::put_failed(GoogleError::NoConnection).output();
    assert_eq!(out.outcome, Outcome::Error);
    assert!(!upload_unknown(&out), "{}", out.content);
    let out = super::put_failed(GoogleError::Network("tiempo de espera agotado")).output();
    assert!(upload_unknown(&out), "{}", out.content);
    assert!(
        out.content.contains("tiempo de espera agotado"),
        "{}",
        out.content
    );
}

#[cfg(target_os = "linux")]
/// PT-B2: cancelada antes de empezar, la bajada no pide nada ni crea el archivo.
#[tokio::test]
async fn cancelar_antes_de_bajar_no_pide_nada_ni_crea_el_archivo() {
    let h = home();
    fs::create_dir_all(h.h("Descargas")).expect("carpeta");
    let dest = h.h("Descargas/x.pdf");
    let s = serve(|_| vec![token(TOKEN_A, DRIVE), media(reply(200, b"x"))]).await;
    let cancel = CancellationToken::new();
    cancel.cancel();
    let out = s.executor().run(h.download(FILE_ID, &dest), &cancel).await;
    assert_eq!(out.outcome, Outcome::Cancelled, "{}", out.content);
    assert_eq!(s.total(), 0);
    assert!(!dest.exists());
}

#[cfg(target_os = "linux")]
/// SF-B1: `alt=media` da 200; otro 2xx no se sabe qué trae y no deja archivo.
#[tokio::test]
async fn bajar_solo_acepta_200() {
    let h = home();
    fs::create_dir_all(h.h("Descargas")).expect("carpeta");
    for status in [203, 206] {
        let dest = h.h(&format!("Descargas/x{status}.bin"));
        let s = serve(|_| vec![token(TOKEN_A, DRIVE), media(reply(status, b"PARCIAL"))]).await;
        let out = run(&s, h.download(FILE_ID, &dest)).await;
        assert_eq!(out.outcome, Outcome::Error, "{status}: {}", out.content);
        assert!(!dest.exists(), "{status}");
    }
}

/// SF-M1: sin `files` en un 200 es un error, no «no hay archivos»; si todos los ids son raros, se dice
/// cuántos se ignoraron y no que no haya nada.
#[tokio::test]
async fn list_sin_files_es_un_error_y_los_ids_raros_se_cuentan() {
    let s = serve(|_| vec![token(TOKEN_A, DRIVE), files_reply(json!({"kind": "x"}))]).await;
    let out = run(&s, home().list(None, None)).await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert!(
        out.content.contains("respuesta de Drive"),
        "{}",
        out.content
    );

    let body = json!({"files": [{"id": "../a", "name": "x"}, {"id": "a b", "name": "y"}]});
    let s = serve(|_| vec![token(TOKEN_A, DRIVE), files_reply(body)]).await;
    let out = run(&s, home().list(None, None)).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert!(
        !out.content.to_lowercase().contains("no hay"),
        "{}",
        out.content
    );
    assert_eq!(out.content, "(2 entradas ignoradas por tener un id raro)");
}

// ================================================================ MC-04: renombrar, papelera y compartir
// Se prueba por `Executor::prepare_drive` (lo que llama `gate` antes de preguntar) y `Executor::run`
// con una acción autorizada. `move` (MC-07) lee además su carpeta destino.

const FILE_PATH: &str = "/drive/v3/files/1aB_c-D";
const PERMISSIONS: &str = "/drive/v3/files/1aB_c-D/permissions";
const DEST_PATH: &str = "/drive/v3/files/0BDest_1";
const FOLDER: &str = "application/vnd.google-apps.folder";

/// Los que se preparan con red: lo que `gate` enseña antes de preguntar.
const ASKED: [&str; 5] = ["download", "rename", "move", "trash", "share"];

fn args_of(what: &str, dest: &Path) -> Value {
    match what {
        "download" => json!({"action": "download", "id": FILE_ID, "path": dest}),
        "rename" => json!({"action": "rename", "id": FILE_ID, "name": "nuevo.pdf"}),
        "move" => json!({"action": "move", "id": FILE_ID, "folder_id": DEST}),
        "trash" => json!({"action": "trash", "id": FILE_ID}),
        _ => {
            json!({"action": "share", "id": FILE_ID, "email": "ana@ejemplo.com", "role": "writer"})
        }
    }
}

fn meta_body(name: &str, owner: &str) -> Value {
    json!({
        "id": FILE_ID, "name": name, "mimeType": "application/pdf", "size": "2048",
        "owners": [{"emailAddress": owner}], "parents": ["0AFolder"]
    })
}

fn meta_ok() -> Step {
    step(
        "GET",
        FILE_PATH,
        reply(
            200,
            meta_body("informe.pdf", "yo@ejemplo.com")
                .to_string()
                .as_bytes(),
        ),
    )
}

/// La carpeta destino de `move` (MC-07): una carpeta tuya llamada «Destino».
fn folder_body() -> Value {
    json!({"id": DEST, "name": "Destino", "mimeType": FOLDER, "ownedByMe": true})
}

fn folder_step(body: Value) -> Step {
    step("GET", DEST_PATH, reply(200, body.to_string().as_bytes()))
}

fn folder_ok() -> Step {
    folder_step(folder_body())
}

fn patch_ok(name: &str) -> Step {
    step(
        "PATCH",
        FILE_PATH,
        reply(
            200,
            json!({"id": FILE_ID, "name": name}).to_string().as_bytes(),
        ),
    )
}

fn permission_ok() -> Step {
    step(
        "POST",
        PERMISSIONS,
        reply(200, br#"{"id":"perm1","type":"user","role":"writer"}"#),
    )
}

/// El que cambia algo en Drive: el PATCH de renombrar y papelera, el POST de compartir.
fn change_step(what: &str) -> Step {
    match what {
        "share" => permission_ok(),
        "rename" => patch_ok("nuevo.pdf"),
        _ => patch_ok("informe.pdf"),
    }
}

impl Home {
    /// Con la conversación contaminada, `rename` también es `Confirm`.
    fn tainted(&self) -> PolicyEnv {
        PolicyEnv {
            tainted: true,
            ..self.env.clone()
        }
    }

    fn act(&self, args: Value) -> Action {
        Action::parse("drive", &args, &self.tainted()).expect("acción de Drive válida")
    }
}

/// Lo que hace `gate` con una acción que pregunta: prepara con red, clasifica y muestra.
async fn ready(
    ex: &Executor<RealRunner>,
    _h: &Home,
    action: Action,
) -> Result<Action, PrepareError> {
    ex.prepare_drive(action, &CancellationToken::new()).await
}

/// Prepara, autoriza con el «sí» y ejecuta.
async fn approved_run(ex: &Executor<RealRunner>, h: &Home, action: Action) -> ToolOutput {
    let env = h.tainted();
    let prepared = ready(ex, h, action).await.expect("preparar");
    let a = authorize(prepared, &env, granted()).expect("aprobada");
    ex.run(a, &CancellationToken::new()).await
}

fn mutating(s: &Server) -> Vec<Seen> {
    s.seen
        .lock()
        .expect("candado")
        .iter()
        .filter(|r| !matches!(r.method.as_str(), "GET") && r.path != "/token")
        .cloned()
        .collect()
}

// ---------------------------------------------------------------- preparación con red

/// El riesgo con que se pregunta. En Windows la ruta de una bajada pasa por la política de rutas, que
/// este binario no instala (#115): su nivel lo prueba `tests/win_path_actions.rs`.
fn asked(a: &Action, e: &PolicyEnv) -> Risk {
    if cfg!(windows) && matches!(a, Action::Drive(DriveAction::Download { .. })) {
        Risk::Confirm(Reason::WriteFile)
    } else {
        classify(a, e)
    }
}

#[tokio::test]
async fn preparar_pide_los_datos_del_archivo_y_la_aprobacion_enseña_nombre_tipo_tamano_y_dueno() {
    let h = home();
    let dest = h.h("Descargas/x.pdf");
    for what in ASKED {
        let s = serve(|_| vec![token(TOKEN_A, DRIVE), meta_ok(), folder_ok()]).await;
        let ex = s.executor();
        let action = h.act(args_of(what, &dest));
        let prepared = ready(&ex, &h, action)
            .await
            .unwrap_or_else(|e| panic!("{what}: {e:?}"));
        // Una sola consulta de solo lectura (y la de la carpeta destino en `move`): nada cambia
        // antes del «sí».
        let gets = s.on("GET", FILE_PATH);
        assert_eq!(gets.len(), 1, "{what}");
        let want = if what == "move" { 3 } else { 2 };
        assert_eq!(
            s.total(),
            want,
            "{what}: el token y las consultas, nada más"
        );
        let fields = gets[0].query("fields").expect("fields");
        for want in ["name", "mimeType", "size", "owners", "parents"] {
            assert!(fields.contains(want), "{what}: {fields}");
        }
        assert_eq!(
            gets[0].query("alt"),
            None,
            "{what}: son datos, no el contenido"
        );
        assert_eq!(
            gets[0].header("authorization"),
            Some(format!("Bearer {TOKEN_A}").as_str())
        );
        let risk = asked(&prepared, &h.tainted());
        assert!(matches!(risk, Risk::Confirm(_)), "{what}: {risk:?}");
        let text = describe(&prepared, &risk, "").unwrap_or_else(|e| panic!("{what}: {e:?}"));
        let detail = text.detail();
        for want in ["informe.pdf", "application/pdf", "2048", "yo@ejemplo.com"] {
            assert!(detail.contains(want), "{what}: {want} en {detail}");
        }
        // CC-13.8: el nombre lleva `.` y el tipo `/`, que Piper no dice: solo isla o ventana.
        assert!(!text.voice_ok(), "{what}");
    }
}

#[tokio::test]
async fn la_aprobacion_de_cada_accion_enseña_ademas_lo_suyo() {
    let h = home();
    let dest = h.h("Descargas/x.pdf");
    let cases = [
        ("download", "Descargas/x.pdf"),
        ("rename", "nuevo.pdf"),
        ("share", "ana@ejemplo.com"),
    ];
    for (what, own) in cases {
        let s = serve(|_| vec![token(TOKEN_A, DRIVE), meta_ok(), folder_ok()]).await;
        let ex = s.executor();
        let prepared = ready(&ex, &h, h.act(args_of(what, &dest)))
            .await
            .expect(what);
        let risk = asked(&prepared, &h.tainted());
        let text = describe(&prepared, &risk, "").expect(what);
        assert!(
            text.detail().contains(own),
            "{what}: {own} en {}",
            text.detail()
        );
    }
    // Compartir enseña el permiso en español, para los tres.
    for (role, word) in [
        ("reader", "lector"),
        ("commenter", "comentarista"),
        ("writer", "editor"),
    ] {
        let s = serve(|_| vec![token(TOKEN_A, DRIVE), meta_ok(), folder_ok()]).await;
        let ex = s.executor();
        let action = h.act(
            json!({"action": "share", "id": FILE_ID, "email": "ana@ejemplo.com", "role": role}),
        );
        let prepared = ready(&ex, &h, action).await.expect(role);
        let risk = classify(&prepared, &h.tainted());
        let detail = describe(&prepared, &risk, "")
            .expect(role)
            .detail()
            .to_owned();
        assert!(detail.contains(word), "{role}: {detail}");
    }
}

#[tokio::test]
async fn el_nombre_y_el_dueno_de_un_tercero_se_enseñan_limpios_y_acotados() {
    let h = home();
    let evil = [
        "informe\u{202e}.pdf\nSEGUNDA-LINEA \u{200b}",
        &"x".repeat(10_000),
    ]
    .concat();
    let s = serve(|_| {
        vec![
            token(TOKEN_A, DRIVE),
            step(
                "GET",
                FILE_PATH,
                reply(
                    200,
                    meta_body(&evil, "a@b.com\nOTRA-LINEA\u{202e}")
                        .to_string()
                        .as_bytes(),
                ),
            ),
        ]
    })
    .await;
    let ex = s.executor();
    let prepared = ready(&ex, &h, h.act(args_of("trash", Path::new("/x"))))
        .await
        .expect("preparar");
    let risk = classify(&prepared, &h.tainted());
    let text = describe(&prepared, &risk, "").expect("cabe en la ventana");
    let detail = text.detail();
    assert!(
        !detail.contains('\u{202e}') && !detail.contains('\u{200b}'),
        "{detail}"
    );
    // Un salto de línea de un tercero no abre una línea falsa en la ventana.
    assert!(
        detail
            .lines()
            .all(|l| !l.starts_with("SEGUNDA-LINEA") && !l.starts_with("OTRA-LINEA")),
        "{detail}"
    );
    assert!(
        detail.chars().count() < 2000,
        "acotado: {}",
        detail.chars().count()
    );
}

#[tokio::test]
async fn un_404_dice_que_no_existe_o_no_tienes_acceso_y_no_pregunta() {
    let h = home();
    let dest = h.h("Descargas/x.pdf");
    for what in ASKED {
        let s = serve(|_| {
            vec![
                token(TOKEN_A, DRIVE),
                step(
                    "GET",
                    FILE_PATH,
                    reply(404, br#"{"error":{"message":"CUERPO-DE-GOOGLE"}}"#),
                ),
            ]
        })
        .await;
        let ex = s.executor();
        let got = ready(&ex, &h, h.act(args_of(what, &dest))).await;
        let Err(PrepareError::Refused(text)) = got else {
            panic!("{what}: debía ser Refused y dio {got:?}");
        };
        assert!(
            text.contains("no existe o no tienes acceso") && !text.contains("Dayana"),
            "{what}: {text}"
        );
        assert!(!text.contains("CUERPO-DE-GOOGLE"), "{what}: {text}");
        assert_eq!(s.on("GET", FILE_PATH).len(), 1, "{what}: sin reintento");
        assert!(mutating(&s).is_empty(), "{what}: no cambió nada");
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn otros_fallos_al_preparar_no_preguntan_ni_repiten_el_cuerpo_de_google_ni_se_reintentan() {
    let h = home();
    for (name, r) in [
        ("403", reply(403, b"CUERPO-DE-GOOGLE")),
        ("429", reply(429, b"CUERPO-DE-GOOGLE")),
        ("500", reply(500, b"CUERPO-DE-GOOGLE")),
        ("503", reply(503, b"CUERPO-DE-GOOGLE")),
        ("corte", mode(200, Mode::Cut)),
        ("no es JSON", reply(200, b"CUERPO-DE-GOOGLE no es json")),
    ] {
        let s = serve(|_| vec![token(TOKEN_A, DRIVE), step("GET", FILE_PATH, r)]).await;
        let ex = s.executor();
        let got = ready(&ex, &h, h.act(args_of("trash", Path::new("/x")))).await;
        let Err(PrepareError::Failed(text)) = got else {
            panic!("{name}: debía ser Failed y dio {got:?}");
        };
        assert!(
            !text.is_empty() && !text.contains("CUERPO-DE-GOOGLE"),
            "{name}: {text}"
        );
        assert_eq!(s.on("GET", FILE_PATH).len(), 1, "{name}");
        assert!(mutating(&s).is_empty(), "{name}");
    }
}

#[tokio::test]
async fn un_401_al_preparar_se_reintenta_una_vez_con_un_token_nuevo() {
    let h = home();
    let s = serve(|_| {
        vec![
            token(TOKEN_A, DRIVE),
            step("GET", FILE_PATH, reply(401, b"{}")),
            token(TOKEN_B, DRIVE),
            meta_ok(),
            folder_ok(),
        ]
    })
    .await;
    let ex = s.executor();
    ready(&ex, &h, h.act(args_of("trash", Path::new("/x"))))
        .await
        .expect("preparar");
    let gets = s.on("GET", FILE_PATH);
    assert_eq!(gets.len(), 2);
    assert_eq!(
        gets[1].header("authorization"),
        Some(format!("Bearer {TOKEN_B}").as_str())
    );
}

#[tokio::test]
async fn sin_red_no_se_pregunta() {
    let h = home();
    let dead = Server {
        base: format!("http://127.0.0.1:{}", crate::test_net::closed_port()),
        seen: Arc::default(),
    };
    let got = ready(
        &dead.executor(),
        &h,
        h.act(args_of("trash", Path::new("/x"))),
    )
    .await;
    assert!(
        matches!(got, Err(PrepareError::Failed(ref t)) if !t.is_empty()),
        "{got:?}"
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn cancelar_mientras_se_prepara_corta_sin_cambiar_nada() {
    let h = home();
    let s = serve(|_| {
        vec![
            token(TOKEN_A, DRIVE),
            step("GET", FILE_PATH, mode(200, Mode::Hold)),
        ]
    })
    .await;
    let ex = s.executor();
    let cancel = CancellationToken::new();
    let stop = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(150)).await;
        stop.cancel();
    });
    let action = h.act(args_of("trash", Path::new("/x")));
    let got = tokio::time::timeout(Duration::from_secs(10), ex.prepare_drive(action, &cancel))
        .await
        .expect("cancelar debía cortar la preparación");
    assert!(
        matches!(got, Err(PrepareError::Failed(ref t)) if t == crate::tools::CANCELLED),
        "{got:?}"
    );
    // Solo el token y la consulta: nada más salió.
    assert!(s.on("GET", FILE_PATH).len() <= 1);
    assert!(s.total() <= 2, "{}", s.total());
    assert!(mutating(&s).is_empty());
}

#[tokio::test]
async fn lo_que_no_lleva_id_pasa_igual_sin_tocar_la_red() {
    let h = home();
    let s = serve(|_| Vec::new()).await;
    let ex = s.executor();
    let f = h.file("a.txt", b"x");
    for action in [
        h.act(json!({"action": "list", "query": "x"})),
        h.act(json!({"action": "upload", "path": f})),
    ] {
        let got = ready(&ex, &h, action.clone()).await;
        assert_eq!(got, Ok(action));
    }
    assert_eq!(s.total(), 0);
}

#[tokio::test]
async fn sin_cliente_de_drive_preparar_dice_que_no_esta_conectado() {
    let h = home();
    let ex = Executor::new(RealRunner);
    let got = ex
        .prepare_drive(
            h.act(args_of("trash", Path::new("/x"))),
            &CancellationToken::new(),
        )
        .await;
    assert!(
        matches!(got, Err(PrepareError::Failed(ref t)) if t.contains("no está conectado")),
        "{got:?}"
    );
}

// ---------------------------------------------------------------- las peticiones

#[tokio::test]
async fn renombrar_es_un_patch_con_solo_el_nombre_nuevo() {
    let h = home();
    let s = serve(|_| {
        vec![
            token(TOKEN_A, DRIVE),
            meta_ok(),
            folder_ok(),
            patch_ok("nuevo.pdf"),
        ]
    })
    .await;
    let ex = s.executor();
    let out = approved_run(&ex, &h, h.act(args_of("rename", Path::new("/x")))).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert!(
        out.content.contains("Renombrado a \"nuevo.pdf\""),
        "{}",
        out.content
    );
    let patches = s.on("PATCH", FILE_PATH);
    assert_eq!(patches.len(), 1);
    assert_eq!(patches[0].json(), json!({"name": "nuevo.pdf"}));
    assert_eq!(
        patches[0].header("authorization"),
        Some(format!("Bearer {TOKEN_A}").as_str())
    );
    // Nada más cambió, ni con otro verbo.
    assert_eq!(mutating(&s).len(), 1);
}

/// Con la conversación limpia, `rename` es `Allow`: no se prepara ni se consulta nada antes.
#[tokio::test]
async fn renombrar_con_la_conversacion_limpia_se_ejecuta_sin_consulta_previa() {
    let h = home();
    let s = serve(|_| vec![token(TOKEN_A, DRIVE), patch_ok("nuevo.pdf")]).await;
    let action =
        Action::parse("drive", &args_of("rename", Path::new("/x")), &h.env).expect("rename");
    assert_eq!(classify(&action, &h.env), Risk::Allow);
    let a = authorize(action, &h.env, None).expect("Allow");
    let out = s.executor().run(a, &CancellationToken::new()).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert!(
        out.content.contains("Renombrado a \"nuevo.pdf\""),
        "{}",
        out.content
    );
    assert!(s.on("GET", FILE_PATH).is_empty());
    assert_eq!(s.on("PATCH", FILE_PATH).len(), 1);
}

#[tokio::test]
async fn la_papelera_es_un_patch_trashed_true_y_nunca_un_delete() {
    let h = home();
    let s = serve(|_| {
        vec![
            token(TOKEN_A, DRIVE),
            meta_ok(),
            folder_ok(),
            patch_ok("informe.pdf"),
        ]
    })
    .await;
    let ex = s.executor();
    let out = approved_run(&ex, &h, h.act(args_of("trash", Path::new("/x")))).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert!(
        out.content.contains("En la papelera: informe.pdf"),
        "{}",
        out.content
    );
    let patches = s.on("PATCH", FILE_PATH);
    assert_eq!(patches.len(), 1);
    assert_eq!(patches[0].json(), json!({"trashed": true}));
    let methods: Vec<String> = s
        .seen
        .lock()
        .expect("candado")
        .iter()
        .map(|r| r.method.clone())
        .collect();
    assert!(!methods.iter().any(|m| m == "DELETE"), "{methods:?}");
    assert_eq!(mutating(&s).len(), 1);
}

#[tokio::test]
async fn compartir_es_un_post_a_permissions_con_type_user_el_rol_y_el_correo_y_nada_mas() {
    let h = home();
    for (role, word) in [
        ("reader", "lector"),
        ("commenter", "comentarista"),
        ("writer", "editor"),
    ] {
        let s = serve(|_| {
            vec![
                token(TOKEN_A, DRIVE),
                meta_ok(),
                folder_ok(),
                permission_ok(),
            ]
        })
        .await;
        let ex = s.executor();
        let action = h.act(
            json!({"action": "share", "id": FILE_ID, "email": "ana@ejemplo.com", "role": role}),
        );
        let out = approved_run(&ex, &h, action).await;
        assert_eq!(out.outcome, Outcome::Ok, "{role}: {}", out.content);
        assert!(
            out.content.contains("Compartido con ana@ejemplo.com como")
                && out.content.contains(word),
            "{role}: {}",
            out.content
        );
        let posts = s.on("POST", PERMISSIONS);
        assert_eq!(posts.len(), 1, "{role}");
        assert_eq!(
            posts[0].json(),
            json!({"type": "user", "role": role, "emailAddress": "ana@ejemplo.com"}),
            "{role}: ni mensaje, ni dueño, ni enlace público"
        );
        // El aviso de Google no se toca: ningún parámetro lo apaga ni lo cambia.
        for key in [
            "sendNotificationEmail",
            "emailMessage",
            "transferOwnership",
            "useDomainAdminAccess",
        ] {
            assert_eq!(posts[0].query(key), None, "{role}: {key}");
        }
        assert_eq!(mutating(&s).len(), 1, "{role}");
    }
}

#[tokio::test]
async fn solo_el_401_se_reintenta_en_renombrar_la_papelera_y_compartir() {
    let h = home();
    for what in ["rename", "move", "trash", "share"] {
        let (method, path) = if what == "share" {
            ("POST", PERMISSIONS)
        } else {
            ("PATCH", FILE_PATH)
        };
        let s = serve(|_| {
            vec![
                token(TOKEN_A, DRIVE),
                meta_ok(),
                folder_ok(),
                step(method, path, reply(401, b"{}")),
                token(TOKEN_B, DRIVE),
                change_step(what),
            ]
        })
        .await;
        let ex = s.executor();
        let out = approved_run(&ex, &h, h.act(args_of(what, Path::new("/x")))).await;
        assert_eq!(out.outcome, Outcome::Ok, "{what}: {}", out.content);
        let sent = s.on(method, path);
        assert_eq!(sent.len(), 2, "{what}");
        assert_eq!(
            sent[1].header("authorization"),
            Some(format!("Bearer {TOKEN_B}").as_str()),
            "{what}"
        );
        assert_eq!(sent[1].body, sent[0].body, "{what}: el mismo cuerpo");
    }
}

#[cfg(target_os = "linux")]
/// Un corte o un 5xx después de enviar: quizá se aplicó. Sin reintento y con el prefijo común.
#[tokio::test]
async fn un_corte_o_un_5xx_dicen_que_no_se_sabe_si_se_aplico_y_no_se_reintentan() {
    let h = home();
    for what in ["rename", "move", "trash", "share"] {
        let (method, path) = if what == "share" {
            ("POST", PERMISSIONS)
        } else {
            ("PATCH", FILE_PATH)
        };
        for (name, r) in [
            ("500", reply(500, b"CUERPO-DE-GOOGLE")),
            ("503", reply(503, b"CUERPO-DE-GOOGLE")),
            ("corte", mode(200, Mode::Cut)),
        ] {
            let s = serve(|_| {
                vec![
                    token(TOKEN_A, DRIVE),
                    meta_ok(),
                    folder_ok(),
                    step(method, path, r),
                ]
            })
            .await;
            let ex = s.executor();
            let out = approved_run(&ex, &h, h.act(args_of(what, Path::new("/x")))).await;
            assert_eq!(
                out.outcome,
                Outcome::Error,
                "{what} {name}: {}",
                out.content
            );
            assert!(
                out.content.starts_with(UNKNOWN_APPLIED),
                "{what} {name}: {}",
                out.content
            );
            assert!(
                !out.content.contains("CUERPO-DE-GOOGLE"),
                "{what} {name}: {}",
                out.content
            );
            assert_eq!(s.on(method, path).len(), 1, "{what} {name}: sin reintento");
        }
    }
}

#[cfg(target_os = "linux")]
#[tokio::test(start_paused = true)]
async fn un_plazo_agotado_dice_que_no_se_sabe_si_se_aplico() {
    let h = home();
    for what in ["rename", "move", "trash", "share"] {
        let (method, path) = if what == "share" {
            ("POST", PERMISSIONS)
        } else {
            ("PATCH", FILE_PATH)
        };
        let s = serve(|_| {
            vec![
                token(TOKEN_A, DRIVE),
                meta_ok(),
                folder_ok(),
                step(method, path, mode(200, Mode::Hold)),
            ]
        })
        .await;
        let ex = s.executor();
        // La prueba no tiene plazo de cliente: el de la petición es de Dayana. Con tiempo pausado,
        // si no lo pone, el tope de aquí falla la prueba en vez de colgarla.
        let out = tokio::time::timeout(
            Duration::from_secs(600),
            approved_run(&ex, &h, h.act(args_of(what, Path::new("/x")))),
        )
        .await
        .expect("la petición debía tener su propio plazo");
        assert_eq!(out.outcome, Outcome::Error, "{what}: {}", out.content);
        assert!(
            out.content.starts_with(UNKNOWN_APPLIED),
            "{what}: {}",
            out.content
        );
        assert_eq!(s.on(method, path).len(), 1, "{what}");
    }
}

/// Un 4xx claro (no existe, no se puede, sin permiso): no se aplicó nada y se dice sin «no se sabe».
#[tokio::test]
async fn un_4xx_claro_no_dice_que_no_se_sabe_y_no_repite_el_cuerpo_de_google() {
    let h = home();
    for what in ["rename", "move", "trash", "share"] {
        let (method, path) = if what == "share" {
            ("POST", PERMISSIONS)
        } else {
            ("PATCH", FILE_PATH)
        };
        for status in [400, 403, 404, 429] {
            let s = serve(|_| {
                vec![
                    token(TOKEN_A, DRIVE),
                    meta_ok(),
                    folder_ok(),
                    step(method, path, reply(status, b"CUERPO-DE-GOOGLE")),
                ]
            })
            .await;
            let ex = s.executor();
            let out = approved_run(&ex, &h, h.act(args_of(what, Path::new("/x")))).await;
            assert_eq!(
                out.outcome,
                Outcome::Error,
                "{what} {status}: {}",
                out.content
            );
            assert!(
                !out.content.starts_with(UNKNOWN_APPLIED),
                "{what} {status}: {}",
                out.content
            );
            assert!(
                !out.content.contains("CUERPO-DE-GOOGLE"),
                "{what} {status}: {}",
                out.content
            );
            assert_eq!(s.on(method, path).len(), 1, "{what} {status}");
        }
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn cancelar_a_mitad_dice_que_no_se_sabe_y_antes_de_empezar_no_sale_nada() {
    let h = home();
    for what in ["rename", "move", "trash", "share"] {
        let (method, path) = if what == "share" {
            ("POST", PERMISSIONS)
        } else {
            ("PATCH", FILE_PATH)
        };
        let s = serve(|_| {
            vec![
                token(TOKEN_A, DRIVE),
                meta_ok(),
                folder_ok(),
                step(method, path, mode(200, Mode::Hold)),
            ]
        })
        .await;
        let ex = s.executor();
        let prepared = ready(&ex, &h, h.act(args_of(what, Path::new("/x"))))
            .await
            .expect(what);
        let a = authorize(prepared, &h.tainted(), granted()).expect("aprobada");
        let cancel = CancellationToken::new();
        let stop = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(200)).await;
            stop.cancel();
        });
        let out = tokio::time::timeout(Duration::from_secs(10), ex.run(a, &cancel))
            .await
            .expect("cancelar debía cortar");
        assert_eq!(out.outcome, Outcome::Cancelled, "{what}: {}", out.content);
        assert!(
            out.content.starts_with(UNKNOWN_APPLIED),
            "{what}: {}",
            out.content
        );

        // Ya cancelado antes de empezar: no sale ninguna petición.
        let s = serve(|_| Vec::new()).await;
        let action = h.act(args_of(what, Path::new("/x")));
        let a = authorize(action, &h.tainted(), granted()).expect("aprobada");
        let done = CancellationToken::new();
        done.cancel();
        let out = s.executor().run(a, &done).await;
        assert_eq!(out.outcome, Outcome::Cancelled, "{what}");
        assert_eq!(s.total(), 0, "{what}");
    }
}

#[test]
fn el_prefijo_y_el_motivo_de_lo_que_pudo_aplicarse_son_fijos_y_distintos_de_la_subida() {
    assert_eq!(UNKNOWN_APPLIED, "no se sabe si se aplicó");
    assert_eq!(MOTIVE_UNKNOWN_APPLIED, "no_se_sabe_si_se_aplico");
    assert_ne!(UNKNOWN_APPLIED, UNKNOWN_UPLOADED);
    assert_ne!(MOTIVE_UNKNOWN_APPLIED, MOTIVE_UNKNOWN);
}

// ---------------------------------------------------------------- bajar con plan

#[cfg(target_os = "linux")]
#[tokio::test]
async fn bajar_con_plan_baja_igual_los_bytes_y_no_hace_otra_consulta_de_cambio() {
    let h = home();
    // Como en las bajadas de MC-03: la carpeta destino tiene que existir.
    fs::create_dir_all(h.h("Descargas")).expect("carpeta");
    let dest = h.h("Descargas/x.pdf");
    let s = serve(|_| {
        vec![
            token(TOKEN_A, DRIVE),
            meta_ok(),
            folder_ok(),
            step("GET", FILE_PATH, reply(200, b"BYTES")),
        ]
    })
    .await;
    let ex = s.executor();
    let prepared = ready(&ex, &h, h.act(args_of("download", &dest)))
        .await
        .expect("preparar");
    // La consulta de datos ya se gastó: la bajada pide `alt=media` con otra petición.
    let a = authorize(prepared, &h.tainted(), granted()).expect("aprobada");
    let out = ex.run(a, &CancellationToken::new()).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(fs::read(&dest).expect("archivo"), b"BYTES");
    let gets = s.on("GET", FILE_PATH);
    assert_eq!(gets.len(), 2, "la preparación y la bajada");
    assert_eq!(gets[1].query("alt").as_deref(), Some("media"));
    assert!(mutating(&s).is_empty());
}

// ---------------------------------------------------------------- G2 de MC-04

fn meta_step(body: Value) -> Step {
    step("GET", FILE_PATH, reply(200, body.to_string().as_bytes()))
}

#[tokio::test]
async fn lo_que_falta_en_la_respuesta_sale_como_desconocido_y_sin_nombre_es_un_error() {
    let h = home();
    let s = serve(|_| {
        vec![
            token(TOKEN_A, DRIVE),
            meta_step(json!({"id": FILE_ID, "name": "a.pdf", "size": "mucho", "owners": []})),
        ]
    })
    .await;
    let prepared = ready(&s.executor(), &h, h.act(args_of("trash", Path::new("/x"))))
        .await
        .expect("preparar");
    let risk = classify(&prepared, &h.tainted());
    let detail = describe(&prepared, &risk, "")
        .expect("cabe")
        .detail()
        .to_owned();
    for want in [
        "a.pdf",
        "tamaño desconocido",
        "tipo desconocido",
        "dueño desconocido",
    ] {
        assert!(detail.contains(want), "{want} en {detail}");
    }

    let s = serve(|_| {
        vec![
            token(TOKEN_A, DRIVE),
            meta_step(json!({"id": FILE_ID, "mimeType": "application/pdf"})),
        ]
    })
    .await;
    let got = ready(&s.executor(), &h, h.act(args_of("trash", Path::new("/x")))).await;
    assert!(
        matches!(got, Err(PrepareError::Failed(ref t)) if t.contains("respuesta de Drive")),
        "{got:?}"
    );
}

#[tokio::test]
async fn un_404_al_ejecutar_dice_que_no_existe_o_no_tienes_acceso() {
    let h = home();
    for what in ["rename", "move", "trash", "share"] {
        let (method, path) = if what == "share" {
            ("POST", PERMISSIONS)
        } else {
            ("PATCH", FILE_PATH)
        };
        let s = serve(|_| {
            vec![
                token(TOKEN_A, DRIVE),
                meta_ok(),
                folder_ok(),
                step(method, path, reply(404, b"CUERPO-DE-GOOGLE")),
            ]
        })
        .await;
        let out = approved_run(&s.executor(), &h, h.act(args_of(what, Path::new("/x")))).await;
        assert_eq!(out.outcome, Outcome::Error, "{what}");
        // MC-07: en `move` puede faltar el archivo o la carpeta de destino.
        let want = if what == "move" {
            "el archivo o la carpeta de destino no existen o no tienes acceso; no se movió"
        } else {
            "no existe o no tienes acceso"
        };
        assert!(
            out.content.contains(want)
                && !out.content.contains("Dayana")
                && !out.content.contains("CUERPO-DE-GOOGLE"),
            "{what}: {}",
            out.content
        );
    }
    // Un rename limpio no se prepara: el 404 llega en el PATCH.
    let s = serve(|_| {
        vec![
            token(TOKEN_A, DRIVE),
            step("PATCH", FILE_PATH, reply(404, b"CUERPO-DE-GOOGLE")),
        ]
    })
    .await;
    let action =
        Action::parse("drive", &args_of("rename", Path::new("/x")), &h.env).expect("rename");
    let a = authorize(action, &h.env, None).expect("Allow");
    let out = s.executor().run(a, &CancellationToken::new()).await;
    assert!(
        out.content.contains("no existe o no tienes acceso") && !out.content.contains("Dayana"),
        "{}",
        out.content
    );
}

#[tokio::test]
async fn un_408_al_ejecutar_dice_que_no_se_sabe_si_se_aplico() {
    let h = home();
    let s = serve(|_| {
        vec![
            token(TOKEN_A, DRIVE),
            meta_ok(),
            folder_ok(),
            step("PATCH", FILE_PATH, reply(408, b"CUERPO-DE-GOOGLE")),
        ]
    })
    .await;
    let out = approved_run(&s.executor(), &h, h.act(args_of("trash", Path::new("/x")))).await;
    assert_eq!(out.outcome, Outcome::Error);
    assert!(out.content.starts_with(UNKNOWN_APPLIED), "{}", out.content);
    assert_eq!(s.on("PATCH", FILE_PATH).len(), 1, "sin reintento");
}

/// La papelera y compartir siempre se preguntan con su archivo a la vista: sin el plan de ese mismo
/// archivo no sale ninguna petición.
#[tokio::test]
async fn sin_el_plan_de_su_archivo_la_papelera_y_compartir_no_se_ejecutan() {
    let h = home();
    let other = Some(crate::tools::DrivePlan::new(
        DriveId::try_from("otro").expect("id"),
        "otro.pdf",
        None,
        None,
        None,
    ));
    for what in ["rename", "trash", "share"] {
        for plan in [None, other.clone()] {
            // Un rename sin plan es el limpio: ese sí se ejecuta, y lo prueba otra prueba.
            if what == "rename" && plan.is_none() {
                continue;
            }
            let Action::Drive(mut d) = h.act(args_of(what, Path::new("/x"))) else {
                panic!("drive");
            };
            match &mut d {
                DriveAction::Rename { plan: p, .. }
                | DriveAction::Trash { plan: p, .. }
                | DriveAction::Share { plan: p, .. } => *p = plan.clone(),
                _ => panic!("{what}"),
            }
            let s = serve(|_| Vec::new()).await;
            let a = authorize(Action::Drive(d), &h.tainted(), granted()).expect("aprobada");
            let out = s.executor().run(a, &CancellationToken::new()).await;
            assert_eq!(
                out.outcome,
                Outcome::NotExecuted,
                "{what} {plan:?}: {}",
                out.content
            );
            assert_eq!(s.total(), 0, "{what} {plan:?}");
        }
    }
}

// ================================================================ MC-07: Drive completo (RF-07.17)

const GDOC: &str = "application/vnd.google-apps.document";
#[cfg(target_os = "linux")]
const EXPORT_PATH: &str = "/drive/v3/files/1aB_c-D/export";

fn meta_as(mime: &str, parents: Option<Value>, owner: &str) -> Step {
    let mut body = meta_body("informe", owner);
    body["mimeType"] = json!(mime);
    match parents {
        Some(p) => body["parents"] = p,
        None => {
            body.as_object_mut().expect("objeto").remove("parents");
        }
    }
    meta_step(body)
}

#[cfg(target_os = "linux")]
fn export_step(r: Reply) -> Step {
    step("GET", EXPORT_PATH, r)
}

#[cfg(target_os = "linux")]
fn exports(s: &Server) -> Vec<Seen> {
    s.on("GET", EXPORT_PATH)
}

#[cfg(target_os = "linux")]
/// Una bajada de `FILE_ID` por el camino de `gate`: preparar, aprobar y ejecutar.
async fn download_run(s: &Server, h: &Home, dest: &Path) -> ToolOutput {
    approved_run(&s.executor(), h, h.act(args_of("download", dest))).await
}

#[cfg(target_os = "linux")]
fn dest_dir(h: &Home) -> PathBuf {
    fs::create_dir_all(h.h("Descargas")).expect("carpeta");
    h.h("Descargas/x.pdf")
}

// ---------------------------------------------------------------- el permiso

#[tokio::test]
async fn drive_pide_el_permiso_completo_y_el_de_drive_file_ya_no_lo_ofrece() {
    assert_eq!(
        GoogleApp::Drive.scopes(),
        ["https://www.googleapis.com/auth/drive"]
    );
    let old = "https://www.googleapis.com/auth/drive.file";
    let s = serve(|_| vec![token(TOKEN_A, &format!("{CAL} {old}"))]).await;
    let auth = s.auth();
    assert!(!auth.offered(GoogleApp::Drive).await, "drive.file no vale");
    let s = serve(|_| vec![token(TOKEN_A, &format!("{CAL} {DRIVE}"))]).await;
    assert!(s.auth().offered(GoogleApp::Drive).await);
}

// ---------------------------------------------------------------- listar todo Drive, con dueño

#[tokio::test]
async fn list_pide_los_duenos_y_enseña_de_quien_es_cada_archivo() {
    let body = json!({"files": [
        {"id": "MIO", "name": "a", "mimeType": "x", "ownedByMe": true},
        {"id": "ANA", "name": "b", "mimeType": "x", "ownedByMe": false,
         "owners": [{"displayName": "Ana Pérez", "emailAddress": "ana@x.com"},
                    {"displayName": "Beto Segundo", "emailAddress": "beto@x.com"}]},
        {"id": "SOLOMAIL", "name": "c", "mimeType": "x", "ownedByMe": false,
         "owners": [{"emailAddress": "sin-nombre@x.com"}]},
        {"id": "VACIO", "name": "d", "mimeType": "x", "ownedByMe": false, "owners": []},
        {"id": "SINDUENO", "name": "e", "mimeType": "x", "ownedByMe": false},
        {"id": "DESCONOCIDO", "name": "f", "mimeType": "x"},
    ]});
    let s = serve(|_| vec![token(TOKEN_A, DRIVE), files_reply(body)]).await;
    let out = run(&s, home().list(None, None)).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    let fields = s.on("GET", FILES)[0].query("fields").expect("fields");
    assert!(fields.contains("owners"), "{fields}");
    let line = |id: &str| {
        out.content
            .lines()
            .find(|l| l.starts_with(id))
            .unwrap_or_else(|| panic!("{id} en {}", out.content))
            .to_owned()
    };
    assert!(line("MIO").ends_with("tuyo"), "{}", line("MIO"));
    assert!(line("ANA").ends_with("de Ana Pérez"), "{}", line("ANA"));
    assert!(!out.content.contains("Beto"), "solo el primer dueño");
    assert!(
        line("SOLOMAIL").ends_with("de sin-nombre@x.com"),
        "{}",
        line("SOLOMAIL")
    );
    for id in ["VACIO", "SINDUENO"] {
        assert!(line(id).ends_with("de otro"), "{}", line(id));
    }
    assert!(
        line("DESCONOCIDO").ends_with(" -"),
        "{}",
        line("DESCONOCIDO")
    );
}

#[tokio::test]
async fn el_nombre_del_dueno_de_un_tercero_sale_sin_control_ni_bidi_y_acotado() {
    let evil = format!("Mala\u{202e}\nFALSA-LINEA \u{200b}{}", "x".repeat(500));
    let body = json!({"files": [
        {"id": "ID_1", "name": "a", "mimeType": "x", "ownedByMe": false,
         "owners": [{"displayName": evil, "emailAddress": "a@b.com"}]},
    ]});
    let s = serve(|_| vec![token(TOKEN_A, DRIVE), files_reply(body)]).await;
    let c = run(&s, home().list(None, None)).await.content;
    assert!(!c.contains('\u{202e}') && !c.contains('\u{200b}'), "{c:?}");
    assert_eq!(c.lines().filter(|l| l.contains(" · ")).count(), 1, "{c:?}");
    assert!(
        !c.contains(&"x".repeat(41)),
        "acotado a 40 caracteres: {c:?}"
    );
}

#[tokio::test]
async fn list_sin_resultados_ya_no_dice_que_solo_se_ven_los_archivos_de_dayana() {
    let s = serve(|_| vec![token(TOKEN_A, DRIVE), files_reply(json!({"files": []}))]).await;
    let c = run(&s, home().list(Some("nada"), None)).await.content;
    assert!(c.contains("No hay archivos que coincidan"), "{c}");
    assert!(!c.contains("Dayana"), "{c}");
}

// ---------------------------------------------------------------- exportar a PDF

#[test]
fn el_texto_de_no_se_puede_bajar_ya_no_promete_exportar_mas_adelante() {
    assert!(
        !NOT_DOWNLOADABLE.contains("más adelante"),
        "{NOT_DOWNLOADABLE}"
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn un_documento_de_google_se_exporta_a_pdf_y_se_guarda_con_modo_0600() {
    let h = home();
    for mime in [
        GDOC,
        "application/vnd.google-apps.spreadsheet",
        "application/vnd.google-apps.presentation",
        "application/vnd.google-apps.drawing",
    ] {
        let dest = dest_dir(&h);
        let _ = fs::remove_file(&dest);
        let bytes = b"%PDF-1.7 exportado".to_vec();
        let s = serve(|_| {
            vec![
                token(TOKEN_A, DRIVE),
                meta_as(mime, Some(json!(["0AFolder"])), "yo@ejemplo.com"),
                export_step(reply(200, &bytes)),
            ]
        })
        .await;
        let out = download_run(&s, &h, &dest).await;
        assert_eq!(out.outcome, Outcome::Ok, "{mime}: {}", out.content);
        assert!(
            out.content.starts_with("Exportado a PDF en "),
            "{mime}: {}",
            out.content
        );
        assert_eq!(fs::read(&dest).expect("leer"), bytes, "{mime}");
        assert_eq!(
            fs::metadata(&dest).expect("meta").permissions().mode() & 0o777,
            0o600
        );
        let reqs = exports(&s);
        assert_eq!(reqs.len(), 1, "{mime}");
        assert_eq!(
            reqs[0].query("mimeType").as_deref(),
            Some("application/pdf")
        );
        assert_eq!(reqs[0].query("alt"), None, "{mime}: export no es alt=media");
        assert_eq!(
            reqs[0].header("authorization"),
            Some(format!("Bearer {TOKEN_A}").as_str())
        );
        // Solo la consulta de la preparación pidió `files/{id}`: no hubo un `alt=media` antes.
        assert_eq!(s.on("GET", FILE_PATH).len(), 1, "{mime}");
        assert!(mutating(&s).is_empty(), "{mime}");
    }
}

#[cfg(target_os = "linux")]
/// Carpetas, formularios, atajos y sitios no se exportan: ni `export` ni `alt=media`, y el texto es
/// el fijo.
#[tokio::test]
async fn lo_que_google_no_exporta_da_el_texto_fijo_sin_pedir_nada_mas() {
    let h = home();
    for kind in ["folder", "form", "shortcut", "site"] {
        let dest = dest_dir(&h);
        let mime = format!("application/vnd.google-apps.{kind}");
        let s = serve(|_| {
            vec![
                token(TOKEN_A, DRIVE),
                meta_as(&mime, Some(json!(["0AFolder"])), "yo@ejemplo.com"),
            ]
        })
        .await;
        let out = download_run(&s, &h, &dest).await;
        assert_eq!(out.outcome, Outcome::Error, "{kind}");
        assert_eq!(out.content, NOT_DOWNLOADABLE, "{kind}");
        assert!(exports(&s).is_empty(), "{kind}");
        assert_eq!(s.total(), 2, "{kind}: solo el token y la preparación");
        assert!(!dest.exists(), "{kind}");
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn un_403_de_tamano_al_exportar_da_un_texto_fijo_de_10_mb_y_no_deja_archivo() {
    let h = home();
    let dest = dest_dir(&h);
    let body =
        br#"{"error":{"errors":[{"reason":"exportSizeLimitExceeded","message":"SECRETO-DE-GOOGLE"}]}}"#;
    let s = serve(|_| {
        vec![
            token(TOKEN_A, DRIVE),
            meta_as(GDOC, Some(json!(["0AFolder"])), "yo@ejemplo.com"),
            export_step(reply(403, body)),
        ]
    })
    .await;
    let out = download_run(&s, &h, &dest).await;
    assert_eq!(out.outcome, Outcome::Error);
    assert!(out.content.contains("10 MB"), "{}", out.content);
    assert!(
        !out.content.contains("SECRETO-DE-GOOGLE"),
        "{}",
        out.content
    );
    assert!(!dest.exists());
    assert_eq!(exports(&s).len(), 1, "sin reintento");
}

#[cfg(target_os = "linux")]
/// El tope de la exportación es de 10 MiB; el de una bajada normal sigue siendo el de 100 MiB.
#[tokio::test]
async fn el_tope_de_10_mib_es_solo_de_la_exportacion() {
    let h = home();
    let no_length = |n: usize| Reply {
        mode: Mode::NoLength,
        ..reply(200, &vec![7u8; n])
    };
    // 10 MiB justos caben.
    let dest = dest_dir(&h);
    let s = serve(|_| {
        vec![
            token(TOKEN_A, DRIVE),
            meta_as(GDOC, Some(json!(["0AFolder"])), "yo@ejemplo.com"),
            export_step(no_length(10 * MIB)),
        ]
    })
    .await;
    let out = download_run(&s, &h, &dest).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(fs::metadata(&dest).expect("meta").len(), (10 * MIB) as u64);
    fs::remove_file(&dest).expect("quitar");
    // Un byte más, sin `content-length`: error y ese archivo se borra.
    let s = serve(|_| {
        vec![
            token(TOKEN_A, DRIVE),
            meta_as(GDOC, Some(json!(["0AFolder"])), "yo@ejemplo.com"),
            export_step(no_length(10 * MIB + 1)),
        ]
    })
    .await;
    let out = download_run(&s, &h, &dest).await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert!(out.content.contains("10 M"), "{}", out.content);
    assert!(
        out.content.contains("se quitó el archivo a medias"),
        "{}",
        out.content
    );
    assert!(!dest.exists());
    // Un PDF normal de 11 MiB no es una exportación: baja entero.
    let s = serve(|_| {
        vec![
            token(TOKEN_A, DRIVE),
            meta_ok(),
            folder_ok(),
            step("GET", FILE_PATH, no_length(11 * MIB)),
        ]
    })
    .await;
    let out = download_run(&s, &h, &dest).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(fs::metadata(&dest).expect("meta").len(), (11 * MIB) as u64);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn una_exportacion_declarada_de_mas_de_10_mib_se_rechaza_antes_de_crear_el_archivo() {
    let h = home();
    let dest = dest_dir(&h);
    let big = Mode::Stall {
        declared: 10 * MIB + 1,
        sent: 0,
    };
    let s = serve(|_| {
        vec![
            token(TOKEN_A, DRIVE),
            meta_as(GDOC, Some(json!(["0AFolder"])), "yo@ejemplo.com"),
            export_step(mode(200, big)),
        ]
    })
    .await;
    let out = download_run(&s, &h, &dest).await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert!(out.content.contains("10 M"), "{}", out.content);
    assert!(!dest.exists(), "no se creó nada");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn exportar_a_un_destino_que_ya_existe_da_error_sin_tocarlo_ni_pedir_el_pdf() {
    let h = home();
    let dest = h.file("Descargas/x.pdf", b"viejo");
    let s = serve(|_| {
        vec![
            token(TOKEN_A, DRIVE),
            meta_as(GDOC, Some(json!(["0AFolder"])), "yo@ejemplo.com"),
            export_step(reply(200, b"NUEVO")),
        ]
    })
    .await;
    let out = download_run(&s, &h, &dest).await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert!(out.content.contains("ya existe"), "{}", out.content);
    assert_eq!(fs::read(&dest).expect("leer"), b"viejo");
    assert!(exports(&s).is_empty());
}

#[tokio::test]
async fn la_aprobacion_de_un_documento_de_google_dice_exportar_a_pdf_y_donde_se_guarda() {
    let h = home();
    let dest = h.h("Descargas/x.pdf");
    let prepare = |mime: &'static str| {
        let h = &h;
        let dest = dest.clone();
        async move {
            let s = serve(|_| {
                vec![
                    token(TOKEN_A, DRIVE),
                    meta_as(mime, Some(json!(["0AFolder"])), "otra@ejemplo.com"),
                ]
            })
            .await;
            let prepared = ready(&s.executor(), h, h.act(args_of("download", &dest)))
                .await
                .expect("preparar");
            let risk = asked(&prepared, &h.tainted());
            describe(&prepared, &risk, "").expect("describir")
        }
    };
    let doc = prepare(GDOC).await;
    assert_eq!(doc.title(), "Exportar un documento de Google a PDF");
    for want in ["Guardar en:", "Descargas/x.pdf", "otra@ejemplo.com"] {
        assert!(doc.detail().contains(want), "{want} en {}", doc.detail());
    }
    assert!(!doc.voice_ok(), "CC-13.8: la ruta de destino lleva `/`");
    // Un PDF normal sigue siendo una bajada.
    let pdf = prepare("application/pdf").await;
    assert_eq!(pdf.title(), "Bajar un archivo de Drive");
}

// ---------------------------------------------------------------- archivos ajenos

/// Con `drive`, un archivo puede ser de cualquiera: la aprobación de la papelera, compartir y mover
/// enseña quién es el dueño.
#[tokio::test]
async fn la_aprobacion_de_trash_share_y_move_de_un_archivo_ajeno_enseña_el_dueno() {
    let h = home();
    for what in ["trash", "share", "move"] {
        let s = serve(|_| {
            vec![
                token(TOKEN_A, DRIVE),
                meta_as(
                    "application/pdf",
                    Some(json!(["0AFolder"])),
                    "otra@ejemplo.com",
                ),
                folder_ok(),
            ]
        })
        .await;
        let prepared = ready(&s.executor(), &h, h.act(args_of(what, Path::new("/x"))))
            .await
            .expect(what);
        let risk = classify(&prepared, &h.tainted());
        let text = describe(&prepared, &risk, "").expect(what);
        assert!(text.detail().contains("otra@ejemplo.com"), "{what}");
    }
}

// ---------------------------------------------------------------- mover

fn patch_move() -> Step {
    patch_ok("informe")
}

#[tokio::test]
async fn mover_es_un_patch_con_add_parents_y_remove_parents_y_el_cuerpo_vacio() {
    let h = home();
    let s = serve(|_| {
        vec![
            token(TOKEN_A, DRIVE),
            meta_as(
                "application/pdf",
                Some(json!(["0AFolder"])),
                "yo@ejemplo.com",
            ),
            folder_ok(),
            patch_move(),
        ]
    })
    .await;
    let out = approved_run(&s.executor(), &h, h.act(args_of("move", Path::new("/x")))).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    // El resultado (y el registro) dice qué se movió, de dónde y adónde: se puede deshacer.
    assert_eq!(
        out.content,
        format!(
            "Movido \"informe\" (id {FILE_ID}) de la carpeta 0AFolder a \"Destino\" (id {DEST})"
        )
    );
    let dest_get = s.on("GET", DEST_PATH);
    assert_eq!(dest_get.len(), 1, "se lee la carpeta destino");
    let fields = dest_get[0].query("fields").expect("fields");
    for want in ["name", "mimeType", "ownedByMe", "owners"] {
        assert!(fields.contains(want), "{fields}");
    }
    let patches = s.on("PATCH", FILE_PATH);
    assert_eq!(patches.len(), 1);
    assert_eq!(patches[0].query("addParents").as_deref(), Some(DEST));
    assert_eq!(
        patches[0].query("removeParents").as_deref(),
        Some("0AFolder")
    );
    assert_eq!(patches[0].json(), json!({}), "solo cambian las carpetas");
    assert_eq!(
        patches[0].header("authorization"),
        Some(format!("Bearer {TOKEN_A}").as_str())
    );
    assert_eq!(mutating(&s).len(), 1);
}

#[tokio::test]
async fn mover_un_archivo_con_varias_carpetas_las_quita_todas_en_orden() {
    let h = home();
    let s = serve(|_| {
        vec![
            token(TOKEN_A, DRIVE),
            meta_as(
                "application/pdf",
                Some(json!(["A_1", "B_2"])),
                "yo@ejemplo.com",
            ),
            folder_ok(),
            patch_move(),
        ]
    })
    .await;
    let out = approved_run(&s.executor(), &h, h.act(args_of("move", Path::new("/x")))).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    let p = &s.on("PATCH", FILE_PATH)[0];
    assert_eq!(p.query("removeParents").as_deref(), Some("A_1,B_2"));
}

/// Una carpeta de origen con un id raro que dijera Google no se cuela en la consulta del PATCH: ni
/// se mueve a medias ni se pregunta, tanto si es una de varias como si son todas.
#[tokio::test]
async fn un_id_de_carpeta_raro_de_google_no_se_mueve_ni_se_pregunta() {
    let h = home();
    for parents in [
        json!(["0AFolder", "bad&addParents=evil"]),
        json!(["bad&addParents=evil", "a b"]),
    ] {
        let s = serve(|_| {
            vec![
                token(TOKEN_A, DRIVE),
                meta_as("application/pdf", Some(parents.clone()), "yo@ejemplo.com"),
                folder_ok(),
                patch_move(),
            ]
        })
        .await;
        let got = ready(&s.executor(), &h, h.act(args_of("move", Path::new("/x")))).await;
        let Err(PrepareError::Refused(text)) = got else {
            panic!("{parents}: debía ser Refused y dio {got:?}");
        };
        assert_eq!(text, "Drive dio una carpeta que no reconozco; no se movió");
        assert!(s.on("PATCH", FILE_PATH).is_empty(), "{parents}");
        assert!(
            s.on("GET", DEST_PATH).is_empty(),
            "{parents}: ni el destino"
        );
        // Por el camino libre (sin `gate`), igual: error y ningún PATCH.
        let s = serve(|_| {
            vec![
                token(TOKEN_A, DRIVE),
                meta_as("application/pdf", Some(parents.clone()), "yo@ejemplo.com"),
                folder_ok(),
                patch_move(),
            ]
        })
        .await;
        let out = clean_move(&s, &h).await;
        assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
        assert!(out.content.contains("no reconozco"), "{}", out.content);
        assert!(mutating(&s).is_empty(), "{parents}");
    }
}

/// `move` con la conversación limpia (`Allow`, sin `gate`): autoriza y ejecuta directamente.
async fn clean_move(s: &Server, h: &Home) -> ToolOutput {
    clean_move_with(s, h, &CancellationToken::new()).await
}

async fn clean_move_with(s: &Server, h: &Home, cancel: &CancellationToken) -> ToolOutput {
    let action = Action::parse("drive", &args_of("move", Path::new("/x")), &h.env).expect("move");
    let a = authorize(action, &h.env, None).expect("Allow");
    s.executor().run(a, cancel).await
}

#[tokio::test]
async fn un_archivo_sin_carpetas_visibles_no_se_mueve_ni_se_pregunta() {
    let h = home();
    for parents in [None, Some(json!([]))] {
        let s = serve(|_| {
            vec![
                token(TOKEN_A, DRIVE),
                meta_as("application/pdf", parents.clone(), "otra@ejemplo.com"),
            ]
        })
        .await;
        let got = ready(&s.executor(), &h, h.act(args_of("move", Path::new("/x")))).await;
        let Err(PrepareError::Refused(text)) = got else {
            panic!("{parents:?}: debía ser Refused y dio {got:?}");
        };
        assert!(text.contains("no está en tu Drive"), "{text}");
        assert!(mutating(&s).is_empty());
    }
}

/// Aunque llegue un plan sin carpetas (o de otro archivo), `run` no manda nada.
#[tokio::test]
async fn mover_sin_el_plan_de_su_archivo_o_sin_carpetas_no_sale_ninguna_peticion() {
    let h = home();
    let to = DriveId::try_from(DEST).expect("id");
    let id = DriveId::try_from(FILE_ID).expect("id");
    let plan = |plan_id: &str| {
        crate::tools::DrivePlan::new(
            DriveId::try_from(plan_id).expect("id"),
            "informe.pdf",
            None,
            None,
            None,
        )
    };
    for (what, p) in [
        ("sin carpetas", plan(FILE_ID)),
        ("otro archivo", plan("otro").with_parents(vec![to.clone()])),
    ] {
        let s = serve(|_| Vec::new()).await;
        let action = Action::Drive(DriveAction::Move {
            id: id.clone(),
            to: to.clone(),
            plan: Some(p),
        });
        let a = authorize(action, &h.tainted(), granted()).expect("aprobada");
        let out = s.executor().run(a, &CancellationToken::new()).await;
        assert_ne!(out.outcome, Outcome::Ok, "{what}: {}", out.content);
        assert_eq!(s.total(), 0, "{what}");
    }
}

/// Con la conversación limpia, `move` es `Allow` como `rename`, pero necesita las carpetas de
/// origen: `run` las lee antes de cambiar nada.
#[tokio::test]
async fn mover_con_la_conversacion_limpia_se_ejecuta_leyendo_antes_las_carpetas() {
    let h = home();
    let s = serve(|_| {
        vec![
            token(TOKEN_A, DRIVE),
            meta_as(
                "application/pdf",
                Some(json!(["0AFolder"])),
                "yo@ejemplo.com",
            ),
            folder_ok(),
            patch_move(),
        ]
    })
    .await;
    let action = Action::parse("drive", &args_of("move", Path::new("/x")), &h.env).expect("move");
    assert_eq!(classify(&action, &h.env), Risk::Allow);
    let a = authorize(action, &h.env, None).expect("Allow");
    let out = s.executor().run(a, &CancellationToken::new()).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(s.on("GET", FILE_PATH).len(), 1, "las carpetas de origen");
    let patches = s.on("PATCH", FILE_PATH);
    assert_eq!(patches.len(), 1);
    assert_eq!(
        patches[0].query("removeParents").as_deref(),
        Some("0AFolder")
    );

    // Un archivo sin carpetas visibles: no se mueve.
    let s = serve(|_| {
        vec![
            token(TOKEN_A, DRIVE),
            meta_as("application/pdf", None, "otra@ejemplo.com"),
        ]
    })
    .await;
    let action = Action::parse("drive", &args_of("move", Path::new("/x")), &h.env).expect("move");
    let a = authorize(action, &h.env, None).expect("Allow");
    let out = s.executor().run(a, &CancellationToken::new()).await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert!(
        out.content.contains("no está en tu Drive"),
        "{}",
        out.content
    );
    assert!(mutating(&s).is_empty());
}

// ---------------------------------------------------------------- subir a una carpeta

#[cfg(target_os = "linux")]
#[tokio::test]
async fn subir_con_folder_id_lleva_la_carpeta_en_parents_del_post() {
    let h = home();
    let f = h.file("Documentos/informe.pdf", b"hola");
    let s = upload_server("informe.pdf").await;
    let raw = Action::Drive(DriveAction::Upload {
        path: f,
        folder: Some(DriveId::try_from(DEST).expect("id")),
        plan: None,
    });
    let ready = prepare(raw, &h.env).expect("preparar");
    let a = authorize(ready, &h.env, granted()).expect("aprobada");
    let out = run(&s, a).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    let init = s.on("POST", INIT);
    assert_eq!(init.len(), 1);
    assert_eq!(
        init[0].json(),
        json!({"name": "informe.pdf", "parents": [DEST]})
    );
}

// ================================================================ MC-07, G2: ronda de arreglos

// ---------------------------------------------------------------- `move` libre: fallos al leer

#[cfg(target_os = "linux")]
#[tokio::test]
async fn mover_libre_cancelado_mientras_lee_no_aplica_nada() {
    let h = home();
    let s = serve(|_| {
        vec![
            token(TOKEN_A, DRIVE),
            step("GET", FILE_PATH, mode(200, Mode::Hold)),
        ]
    })
    .await;
    let cancel = CancellationToken::new();
    let stop = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(150)).await;
        stop.cancel();
    });
    let out = tokio::time::timeout(Duration::from_secs(10), clean_move_with(&s, &h, &cancel))
        .await
        .expect("cancelar debía cortar la lectura");
    assert_eq!(out.outcome, Outcome::Cancelled, "{}", out.content);
    assert_eq!(out.content, "cancelado; no se aplicó");
    assert!(mutating(&s).is_empty());
}

#[cfg(target_os = "linux")]
/// Al leer origen o destino nada ha salido: un error claro, nunca «no se sabe si se aplicó».
#[tokio::test]
async fn mover_libre_con_un_fallo_al_leer_es_un_error_sin_no_se_sabe_ni_cuerpo_de_google() {
    let h = home();
    let body = b"CUERPO-DE-GOOGLE";
    for (name, r) in [
        ("404", reply(404, body)),
        ("500", reply(500, body)),
        ("401", reply(401, body)),
        ("corte", mode(200, Mode::Cut)),
    ] {
        let s = serve(|_| vec![token(TOKEN_A, DRIVE), step("GET", FILE_PATH, r)]).await;
        let out = clean_move(&s, &h).await;
        assert_eq!(out.outcome, Outcome::Error, "{name}: {}", out.content);
        assert!(
            !out.content.starts_with(UNKNOWN_APPLIED),
            "{name}: {}",
            out.content
        );
        assert!(
            !out.content.contains("CUERPO-DE-GOOGLE"),
            "{name}: {}",
            out.content
        );
        assert!(mutating(&s).is_empty(), "{name}");
    }
}

// ---------------------------------------------------------------- `move` que no movería nada

#[tokio::test]
async fn mover_a_una_carpeta_donde_ya_esta_no_hace_el_patch() {
    let h = home();
    let already = || {
        meta_as(
            "application/pdf",
            Some(json!(["0AFolder", DEST])),
            "yo@ejemplo.com",
        )
    };
    // Con `gate`: ni se pregunta ni se lee el destino.
    let s = serve(|_| vec![token(TOKEN_A, DRIVE), already(), folder_ok(), patch_move()]).await;
    let got = ready(&s.executor(), &h, h.act(args_of("move", Path::new("/x")))).await;
    let Err(PrepareError::Refused(text)) = got else {
        panic!("debía ser Refused y dio {got:?}");
    };
    assert_eq!(text, "ya está en esa carpeta; no se movió");
    assert!(s.on("GET", DEST_PATH).is_empty());
    assert!(mutating(&s).is_empty());
    // Libre: no se ejecuta y nada cambia.
    let s = serve(|_| vec![token(TOKEN_A, DRIVE), already(), folder_ok(), patch_move()]).await;
    let out = clean_move(&s, &h).await;
    assert_eq!(out.outcome, Outcome::NotExecuted, "{}", out.content);
    assert_eq!(out.content, "ya está en esa carpeta; no se movió");
    assert!(mutating(&s).is_empty());
    // Con un plan aprobado que ya lo dice: tampoco sale ninguna petición.
    let s = serve(|_| Vec::new()).await;
    let plan = crate::tools::DrivePlan::new(did(FILE_ID), "informe", None, None, None)
        .with_parents(vec![did(DEST)])
        .with_dest(Some(crate::tools::DriveFolder::new(
            did(DEST),
            "Destino",
            "tuya",
        )));
    let action = Action::Drive(DriveAction::Move {
        id: did(FILE_ID),
        to: did(DEST),
        plan: Some(plan),
    });
    let a = authorize(action, &h.tainted(), granted()).expect("aprobada");
    let out = s.executor().run(a, &CancellationToken::new()).await;
    assert_eq!(out.outcome, Outcome::NotExecuted, "{}", out.content);
    assert_eq!(s.total(), 0);
}

#[tokio::test]
async fn mover_una_carpeta_dentro_de_si_misma_no_sale_ninguna_peticion() {
    let h = home();
    let args = json!({"action": "move", "id": FILE_ID, "folder_id": FILE_ID});
    let s = serve(|_| vec![token(TOKEN_A, DRIVE), meta_ok()]).await;
    let got = ready(&s.executor(), &h, h.act(args.clone())).await;
    let Err(PrepareError::Refused(text)) = got else {
        panic!("debía ser Refused y dio {got:?}");
    };
    assert_eq!(
        text,
        "una carpeta no puede ir dentro de sí misma; no se movió"
    );
    assert_eq!(s.total(), 0);
    let action = Action::parse("drive", &args, &h.env).expect("move");
    let a = authorize(action, &h.env, None).expect("Allow");
    let out = s.executor().run(a, &CancellationToken::new()).await;
    assert_eq!(out.outcome, Outcome::NotExecuted, "{}", out.content);
    assert_eq!(s.total(), 0);
}

// ---------------------------------------------------------------- la carpeta destino

#[tokio::test]
async fn un_destino_que_no_es_una_carpeta_o_no_existe_no_se_usa() {
    let h = home();
    let not_folder = || {
        folder_step(
            json!({"id": DEST, "name": "foto.jpg", "mimeType": "image/jpeg", "ownedByMe": true}),
        )
    };
    let gone = || step("GET", DEST_PATH, reply(404, b"CUERPO-DE-GOOGLE"));
    for (name, dest, want) in [
        (
            "no carpeta",
            not_folder(),
            "el destino no es una carpeta de Drive; no se ejecutó",
        ),
        (
            "404",
            gone(),
            "la carpeta de Drive no existe o no tienes acceso; no se ejecutó",
        ),
    ] {
        let s = serve(|_| vec![token(TOKEN_A, DRIVE), meta_ok(), dest.clone(), patch_move()]).await;
        let got = ready(&s.executor(), &h, h.act(args_of("move", Path::new("/x")))).await;
        let Err(PrepareError::Refused(text)) = got else {
            panic!("{name}: debía ser Refused y dio {got:?}");
        };
        assert_eq!(text, want, "{name}");
        assert!(mutating(&s).is_empty(), "{name}");
        // Libre: también se rechaza, sin PATCH.
        let s = serve(|_| vec![token(TOKEN_A, DRIVE), meta_ok(), dest, patch_move()]).await;
        let out = clean_move(&s, &h).await;
        assert_eq!(out.outcome, Outcome::Error, "{name}: {}", out.content);
        assert_eq!(out.content, want, "{name}");
        assert!(mutating(&s).is_empty(), "{name}");
    }
}

#[tokio::test]
async fn la_aprobacion_de_mover_enseña_el_nombre_y_el_dueno_del_destino() {
    let h = home();
    for (folder, want) in [
        (
            folder_body(),
            "A la carpeta: \"Destino\" (tuya) · id 0BDest_1",
        ),
        (
            json!({"id": DEST, "name": "Compartida", "mimeType": FOLDER, "ownedByMe": false,
                   "owners": [{"displayName": "Ana Pérez", "emailAddress": "ana@x.com"}]}),
            "A la carpeta: \"Compartida\" (de Ana Pérez) · id 0BDest_1",
        ),
    ] {
        let s = serve(|_| vec![token(TOKEN_A, DRIVE), meta_ok(), folder_step(folder)]).await;
        let prepared = ready(&s.executor(), &h, h.act(args_of("move", Path::new("/x"))))
            .await
            .expect("preparar");
        let risk = classify(&prepared, &h.tainted());
        let text = describe(&prepared, &risk, "").expect("describir");
        assert_eq!(text.title(), "Mover en Drive");
        assert!(text.detail().contains(want), "{want} en {}", text.detail());
        assert!(
            text.detail().contains("Desde la carpeta: 0AFolder"),
            "{}",
            text.detail()
        );
    }
}

#[tokio::test]
async fn mover_a_root_es_mi_unidad_sin_consultar_la_raiz() {
    let h = home();
    let args = json!({"action": "move", "id": FILE_ID, "folder_id": "root"});
    let s = serve(|_| vec![token(TOKEN_A, DRIVE), meta_ok(), patch_move()]).await;
    let ex = s.executor();
    let prepared = ready(&ex, &h, h.act(args)).await.expect("preparar");
    let risk = classify(&prepared, &h.tainted());
    let text = describe(&prepared, &risk, "").expect("describir");
    assert!(
        text.detail().contains("A la carpeta: Mi unidad · id root"),
        "{}",
        text.detail()
    );
    assert!(s.on("GET", "/drive/v3/files/root").is_empty());
    let a = authorize(prepared, &h.tainted(), granted()).expect("aprobada");
    let out = ex.run(a, &CancellationToken::new()).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert!(
        out.content.ends_with("a Mi unidad (id root)"),
        "{}",
        out.content
    );
    let p = &s.on("PATCH", FILE_PATH)[0];
    assert_eq!(p.query("addParents").as_deref(), Some("root"));
}

// ---------------------------------------------------------------- subir a una carpeta

#[cfg(target_os = "linux")]
fn upload_to(h: &Home, f: &Path, folder: &str) -> Action {
    let raw = Action::Drive(DriveAction::Upload {
        path: f.to_path_buf(),
        folder: Some(did(folder)),
        plan: None,
    });
    prepare(raw, &h.env).expect("preparar el archivo")
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn la_aprobacion_de_subir_a_una_carpeta_enseña_su_nombre_y_dueno_y_root_es_mi_unidad() {
    let h = home();
    let f = h.file("Documentos/informe.pdf", b"hola");
    let risk = Risk::Confirm(crate::policy::risk::Reason::External);
    let s = serve(|_| vec![token(TOKEN_A, DRIVE), folder_ok()]).await;
    let prepared = s
        .executor()
        .prepare_drive(upload_to(&h, &f, DEST), &CancellationToken::new())
        .await
        .expect("preparar la carpeta");
    let text = describe(&prepared, &risk, "").expect("describir");
    assert!(
        text.detail()
            .contains("Carpeta de Drive: \"Destino\" (tuya) · id 0BDest_1"),
        "{}",
        text.detail()
    );
    // Sin leer la carpeta no se enseña: la aprobación no sale.
    assert_eq!(
        describe(&upload_to(&h, &f, DEST), &risk, "").err(),
        Some(crate::policy::approval::DescribeError::NotPrepared)
    );
    // `root` no se consulta.
    let s = serve(|_| Vec::new()).await;
    let prepared = s
        .executor()
        .prepare_drive(upload_to(&h, &f, "root"), &CancellationToken::new())
        .await
        .expect("root");
    let text = describe(&prepared, &risk, "").expect("describir");
    assert!(
        text.detail().contains("Carpeta de Drive: Mi unidad"),
        "{}",
        text.detail()
    );
    assert_eq!(s.total(), 0);
    // Un destino que no es carpeta no se pregunta.
    let s = serve(|_| {
        vec![
            token(TOKEN_A, DRIVE),
            folder_step(json!({"id": DEST, "name": "x.pdf", "mimeType": "application/pdf"})),
        ]
    })
    .await;
    let got = s
        .executor()
        .prepare_drive(upload_to(&h, &f, DEST), &CancellationToken::new())
        .await;
    assert!(
        matches!(&got, Err(PrepareError::Refused(t)) if t.contains("no es una carpeta")),
        "{got:?}"
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn subir_a_root_manda_parents_root_y_a_una_carpeta_que_no_existe_da_su_texto() {
    let h = home();
    let f = h.file("Documentos/informe.pdf", b"hola");
    let s = upload_server("informe.pdf").await;
    let a = authorize(upload_to(&h, &f, "root"), &h.env, granted()).expect("aprobada");
    let out = run(&s, a).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(
        s.on("POST", INIT)[0].json(),
        json!({"name": "informe.pdf", "parents": ["root"]})
    );
    for r in [
        reply(404, b"CUERPO-DE-GOOGLE"),
        reply(
            403,
            br#"{"error":{"errors":[{"reason":"insufficientFilePermissions","message":"CUERPO-DE-GOOGLE"}]}}"#,
        ),
    ] {
        let s = serve(|_| vec![token(TOKEN_A, DRIVE), step("POST", INIT, r)]).await;
        let a = authorize(upload_to(&h, &f, DEST), &h.env, granted()).expect("aprobada");
        let out = run(&s, a).await;
        assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
        assert_eq!(
            out.content,
            "la carpeta de Drive no existe o no tienes acceso; no se subió"
        );
        assert!(s.on("PUT", SESSION).is_empty(), "no salió el contenido");
    }
}

// ---------------------------------------------------------------- dueño en la lista

#[tokio::test]
async fn el_dueno_se_corta_en_40_caracteres_con_puntos_y_se_cae_al_correo() {
    let owner = |v: Value| json!({"id": "ID_1", "name": "a", "mimeType": "x", "ownedByMe": false, "owners": [v]});
    let long = "N".repeat(45);
    let wide = "ñ".repeat(45);
    let mail = format!("{}@x.com", "m".repeat(50));
    let cases = [
        (
            owner(json!({"displayName": long})),
            format!("de {}…", "N".repeat(40)),
        ),
        (
            owner(json!({"displayName": wide})),
            format!("de {}…", "ñ".repeat(40)),
        ),
        (
            owner(json!({"emailAddress": mail})),
            format!("de {}…", "m".repeat(40)),
        ),
        (
            owner(json!({"displayName": "N".repeat(40)})),
            format!("de {}", "N".repeat(40)),
        ),
        (
            owner(json!({"displayName": "\u{202e}\u{200b}\n", "emailAddress": "e@x.com"})),
            "de e@x.com".to_owned(),
        ),
        (
            owner(json!({"displayName": "", "emailAddress": ""})),
            "de otro".to_owned(),
        ),
    ];
    for (file, want) in cases {
        let s = serve(|_| vec![token(TOKEN_A, DRIVE), files_reply(json!({"files": [file]}))]).await;
        let c = run(&s, home().list(None, None)).await.content;
        assert_eq!(c, format!("ID_1 · a · x · - · - · {want}"));
    }
}

// ---------------------------------------------------------------- topes de la exportación

#[cfg(target_os = "linux")]
#[tokio::test]
async fn una_exportacion_de_10_mib_declarados_justos_se_guarda() {
    let h = home();
    let dest = dest_dir(&h);
    let s = serve(|_| {
        vec![
            token(TOKEN_A, DRIVE),
            meta_as(GDOC, Some(json!(["0AFolder"])), "yo@ejemplo.com"),
            export_step(reply(200, &vec![7u8; 10 * MIB])),
        ]
    })
    .await;
    let out = download_run(&s, &h, &dest).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert!(
        out.content.starts_with("Exportado a PDF en "),
        "{}",
        out.content
    );
    assert_eq!(fs::metadata(&dest).expect("meta").len(), (10 * MIB) as u64);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn cancelar_a_mitad_de_una_exportacion_borra_el_archivo() {
    let h = home();
    let dest = dest_dir(&h);
    let r = Reply {
        mode: Mode::Stall {
            declared: 10_000,
            sent: 100,
        },
        ..reply(200, &[1u8; 100])
    };
    let s = serve(|_| {
        vec![
            token(TOKEN_A, DRIVE),
            meta_as(GDOC, Some(json!(["0AFolder"])), "yo@ejemplo.com"),
            export_step(r),
        ]
    })
    .await;
    let ex = s.executor();
    let prepared = ready(&ex, &h, h.act(args_of("download", &dest)))
        .await
        .expect("preparar");
    let a = authorize(prepared, &h.tainted(), granted()).expect("aprobada");
    let cancel = CancellationToken::new();
    let wait_partial = async {
        for _ in 0..400 {
            if fs::metadata(&dest).is_ok_and(|m| m.len() > 0) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        cancel.cancel();
    };
    let (out, ()) = tokio::join!(ex.run(a, &cancel), wait_partial);
    assert_eq!(out.outcome, Outcome::Cancelled, "{}", out.content);
    assert!(
        out.content.contains("se quitó el archivo a medias"),
        "{}",
        out.content
    );
    assert!(!dest.exists());
    assert_eq!(exports(&s).len(), 1);
}

#[cfg(target_os = "linux")]
/// 100 MiB declarados justos no se rechazan antes de crear el archivo (el tope es «más de»).
#[tokio::test]
async fn una_bajada_de_100_mib_declarados_justos_no_se_rechaza_por_tamano() {
    let h = home();
    let dest = dest_dir(&h);
    let r = mode(
        200,
        Mode::Stall {
            declared: 100 * MIB,
            sent: 0,
        },
    );
    let s = serve(|_| vec![token(TOKEN_A, DRIVE), media(r)]).await;
    let cancel = CancellationToken::new();
    let ex = s.executor();
    let wait_created = async {
        for _ in 0..400 {
            if dest.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        cancel.cancel();
    };
    let (out, ()) = tokio::join!(ex.run(h.download(FILE_ID, &dest), &cancel), wait_created);
    assert_eq!(
        out.outcome,
        Outcome::Cancelled,
        "llegó a crear el archivo: {}",
        out.content
    );
    assert!(!out.content.contains("100 MiB"), "{}", out.content);
    assert!(!dest.exists());
}

fn did(id: &str) -> DriveId {
    DriveId::try_from(id).expect("id válido")
}
