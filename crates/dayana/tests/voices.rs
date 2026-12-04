#![cfg(target_os = "linux")]
#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje
//! MB-08a (RF-06.7, RF-05): catálogo, descarga verificada y borrado de voces de Piper, sin D-Bus.
//! El servidor es local (127.0.0.1) y de varias conexiones: `providers::test_server` es `cfg(test)`
//! y atiende una sola, y aquí hacen falta el catálogo, las redirecciones y los dos archivos.
//! Nunca se toca la red real ni el `$HOME`.

use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dayana::voices::{
    CATALOG_TIMEOUT, DOWNLOAD_TIMEOUT, MAX_CATALOG_BYTES, MAX_LABEL_CHARS, MAX_VOICE_BYTES, Md5,
    Options, VoiceError, Voices, free_bytes, md5_hex, remove_stale_parts,
};
use serde_json::{Map, Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;

// ---------------------------------------------------------------- servidor local

#[derive(Clone)]
enum Route {
    Reply {
        status: u16,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
    },
    /// 200 sin `content-length`: el cuerpo acaba cuando se cierra la conexión.
    NoLength(Vec<u8>),
    /// Anuncia `declared` bytes, envía `sent` y se queda colgado.
    Partial { declared: usize, sent: Vec<u8> },
    /// Acepta y no contesta nunca.
    Hang,
    /// Ejecuta `before` al recibir la petición y luego contesta como `route`.
    Hook {
        route: Box<Route>,
        before: Arc<dyn Fn() + Send + Sync>,
    },
}

fn ok(body: &[u8]) -> Route {
    Route::Reply {
        status: 200,
        headers: Vec::new(),
        body: body.to_vec(),
    }
}

fn redirect(status: u16, location: &str) -> Route {
    Route::Reply {
        status,
        headers: vec![("location".into(), location.into())],
        body: Vec::new(),
    }
}

struct Server {
    /// `http://127.0.0.1:<puerto>`
    base: String,
    routes: Arc<Mutex<HashMap<String, Route>>>,
    hits: Arc<Mutex<Vec<String>>>,
}

impl Server {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let base = format!("http://{}", listener.local_addr().expect("addr"));
        let routes: Arc<Mutex<HashMap<String, Route>>> = Arc::default();
        let hits: Arc<Mutex<Vec<String>>> = Arc::default();
        let (r, h) = (routes.clone(), hits.clone());
        tokio::spawn(async move {
            loop {
                let Ok((sock, _)) = listener.accept().await else {
                    return;
                };
                tokio::spawn(handle(sock, r.clone(), h.clone()));
            }
        });
        Self { base, routes, hits }
    }

    fn route(&self, path: &str, route: Route) {
        self.routes
            .lock()
            .expect("lock")
            .insert(path.to_string(), route);
    }

    fn hits(&self) -> Vec<String> {
        self.hits.lock().expect("lock").clone()
    }

    /// ¿Llegó alguna petición cuya ruta contiene `needle`?
    fn hit(&self, needle: &str) -> bool {
        self.hits().iter().any(|p| p.contains(needle))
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
    let target = head
        .split_whitespace()
        .nth(1)
        .unwrap_or_default()
        .to_string();
    let path = target.split('?').next().unwrap_or_default().to_string();
    hits.lock().expect("lock").push(path.clone());
    let route = routes.lock().expect("lock").get(&path).cloned();
    let route = route.unwrap_or(Route::Reply {
        status: 404,
        headers: Vec::new(),
        body: Vec::new(),
    });
    let route = match route {
        Route::Hook { route, before } => {
            before();
            *route
        }
        other => other,
    };
    let mut linger = false;
    let out = match route {
        Route::Reply {
            status,
            headers,
            body,
        } => {
            let mut out = format!(
                "HTTP/1.1 {status} X\r\ncontent-length: {}\r\nconnection: close\r\n",
                body.len()
            );
            for (k, v) in headers {
                out.push_str(&format!("{k}: {v}\r\n"));
            }
            out.push_str("\r\n");
            let mut out = out.into_bytes();
            out.extend_from_slice(&body);
            out
        }
        Route::NoLength(body) => {
            let mut out = b"HTTP/1.1 200 X\r\nconnection: close\r\n\r\n".to_vec();
            out.extend_from_slice(&body);
            out
        }
        Route::Partial { declared, sent } => {
            linger = true;
            let mut out =
                format!("HTTP/1.1 200 X\r\ncontent-length: {declared}\r\n\r\n").into_bytes();
            out.extend_from_slice(&sent);
            out
        }
        Route::Hang => {
            linger = true;
            Vec::new()
        }
        Route::Hook { .. } => unreachable!("se resuelve arriba"),
    };
    // El cliente puede cortar antes de leerlo todo.
    if sock.write_all(&out).await.is_err() {
        return;
    }
    if linger {
        // Colgado hasta que el cliente cierre.
        while matches!(sock.read(&mut chunk).await, Ok(n) if n > 0) {}
    } else {
        sock.shutdown().await.ok();
        // Cerrar antes que el cliente con datos sin leer mandaría un RST.
        tokio::time::timeout(Duration::from_secs(5), async {
            while matches!(sock.read(&mut chunk).await, Ok(n) if n > 0) {}
        })
        .await
        .ok();
    }
}

// ---------------------------------------------------------------- datos de prueba

const KEY: &str = "es_ES-davefx-medium";
const REPO: &str = "/rhasspy/piper-voices/resolve/main";
const ONNX_PATH: &str = "es/es_ES/davefx/medium/es_ES-davefx-medium.onnx";
const JSON_PATH: &str = "es/es_ES/davefx/medium/es_ES-davefx-medium.onnx.json";
// md5 calculados aparte con hashlib de Python.
const ONNX_MD5: &str = "103b947e4d65bc6deac3128c1b0e2182";
const JSON_MD5: &str = "b8fdbf7aece2b82c578a5011911cf6cc";
const JSON_LEN: u64 = 31;
const BAD_MD5: &str = "00000000000000000000000000000000";

fn onnx_bytes() -> Vec<u8> {
    (0..2000u32).map(|i| (i % 251) as u8).collect()
}

fn json_bytes() -> Vec<u8> {
    br#"{"audio":{"sample_rate":22050}}"#.to_vec()
}

fn file_entry(size: u64, md5: &str) -> Value {
    json!({ "size_bytes": size, "md5_digest": md5 })
}

/// La voz `es_ES-davefx-medium` tal como la publica `voices.json`.
fn davefx() -> Value {
    let mut files = Map::new();
    files.insert(ONNX_PATH.into(), file_entry(2000, ONNX_MD5));
    files.insert(JSON_PATH.into(), file_entry(JSON_LEN, JSON_MD5));
    files.insert(
        "es/es_ES/davefx/medium/MODEL_CARD".into(),
        file_entry(99, BAD_MD5),
    );
    json!({
        "key": KEY,
        "name": "davefx",
        "language": { "code": "es_ES", "family": "es", "region": "ES" },
        "quality": "medium",
        "files": files,
    })
}

/// Una voz cualquiera con rutas coherentes con su clave.
fn voice(key: &str, family: &str, name: &str) -> Value {
    let (lang, rest) = key.split_once('-').unwrap_or((key, "x-y"));
    let (speaker, quality) = rest.split_once('-').unwrap_or((rest, "y"));
    let base = format!("{family}/{lang}/{speaker}/{quality}/{key}.onnx");
    let mut files = Map::new();
    files.insert(base.clone(), file_entry(10, BAD_MD5));
    files.insert(format!("{base}.json"), file_entry(5, BAD_MD5));
    json!({
        "key": key, "name": name, "quality": quality,
        "language": { "code": lang, "family": family, "region": "XX" },
        "files": files,
    })
}

fn catalog_json(voices: &[Value]) -> Vec<u8> {
    let mut m = Map::new();
    for v in voices {
        m.insert(v["key"].as_str().expect("key").to_string(), v.clone());
    }
    serde_json::to_vec(&Value::Object(m)).expect("json")
}

fn dir_names(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(dir)
        .expect("leer carpeta")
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

async fn wait_until(mut f: impl FnMut() -> bool) {
    for _ in 0..200 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("la condición no se cumplió a tiempo");
}

struct Env {
    server: Server,
    dir: TempDir,
    voices: Arc<Voices>,
}

impl Env {
    /// Servidor con el catálogo `[davefx]` y sus dos archivos buenos; `tweak` ajusta las opciones.
    async fn with(tweak: impl FnOnce(&mut Options)) -> Self {
        let server = Server::start().await;
        let dir = tempfile::tempdir().expect("tempdir");
        let mut opts = Options {
            base_url: format!("{}/rhasspy/piper-voices", server.base),
            allowed_hosts: vec!["127.0.0.1".into()],
            https_only: false,
            free_space: Arc::new(|_| Ok(u64::MAX)),
            ..Options::production()
        };
        tweak(&mut opts);
        let voices = Arc::new(Voices::new(dir.path().to_path_buf(), opts));
        server.route(
            &format!("{REPO}/voices.json"),
            ok(&catalog_json(&[davefx()])),
        );
        server.route(&format!("{REPO}/{ONNX_PATH}"), ok(&onnx_bytes()));
        server.route(&format!("{REPO}/{JSON_PATH}"), ok(&json_bytes()));
        Self {
            server,
            dir,
            voices,
        }
    }

    async fn new() -> Self {
        Self::with(|_| {}).await
    }

    fn set_catalog(&self, voices: &[Value]) {
        self.server
            .route(&format!("{REPO}/voices.json"), ok(&catalog_json(voices)));
    }

    fn onnx_route(&self, route: Route) {
        self.server.route(&format!("{REPO}/{ONNX_PATH}"), route);
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    async fn download(&self) -> Result<(), VoiceError> {
        self.voices.download(KEY, &CancellationToken::new()).await
    }

    /// Tras un fallo no puede quedar nada: ni los archivos, ni el `.part`.
    fn assert_empty(&self) {
        assert_eq!(dir_names(self.dir.path()), Vec::<String>::new());
    }
}

// ---------------------------------------------------------------- md5 (RFC 1321)

#[test]
fn md5_vectores_de_la_rfc_1321() {
    let digits = "1234567890".repeat(8);
    let cases: [(&str, &str); 7] = [
        ("", "d41d8cd98f00b204e9800998ecf8427e"),
        ("a", "0cc175b9c0f1b6a831c399e269772661"),
        ("abc", "900150983cd24fb0d6963f7d28e17f72"),
        ("message digest", "f96b697d7cb7938d525a2f31aaf161d0"),
        (
            "abcdefghijklmnopqrstuvwxyz",
            "c3fcd3d76192e4007dfb496cca67e13b",
        ),
        (
            "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789",
            "d174ab98d277d9f5a5611c2c9f419d9f",
        ),
        (digits.as_str(), "57edf4a22be3c955ac49da2e2107b67a"),
    ];
    for (input, want) in cases {
        assert_eq!(md5_hex(input.as_bytes()), want, "entrada {input:?}");
    }
}

#[test]
fn md5_incremental_da_lo_mismo_que_de_golpe_en_varios_bloques() {
    let million = vec![b'a'; 1_000_000];
    assert_eq!(md5_hex(&million), "7707d6ae4e027c70eea2a935c2296f21");
    // Trozos de tamaños que cruzan los límites de 64 bytes y del relleno (55, 56, 63, 64, 65).
    for step in [1usize, 3, 55, 56, 63, 64, 65, 4096] {
        let mut m = Md5::new();
        for part in million.chunks(step) {
            m.update(part);
        }
        assert_eq!(
            m.finalize_hex(),
            "7707d6ae4e027c70eea2a935c2296f21",
            "trozos de {step}"
        );
    }
}

// ---------------------------------------------------------------- opciones de producción

#[test]
fn produccion_solo_https_hacia_hugging_face() {
    let o = Options::production();
    assert_eq!(o.base_url, "https://huggingface.co/rhasspy/piper-voices");
    assert!(o.https_only);
    assert_eq!(o.catalog_timeout, CATALOG_TIMEOUT);
    assert_eq!(o.download_timeout, DOWNLOAD_TIMEOUT);
    assert_eq!(CATALOG_TIMEOUT, Duration::from_secs(30));
    assert_eq!(DOWNLOAD_TIMEOUT, Duration::from_secs(900));
    let url = |s: &str| reqwest::Url::parse(s).expect("url");
    for good in [
        "https://huggingface.co/rhasspy/piper-voices/resolve/main/voices.json",
        "https://huggingface.co/api/resolve-cache/x",
        "https://us.gcp.cdn.hf.co/xet-bridge-us/abc",
        "https://cdn-lfs.hf.co/x",
    ] {
        assert!(o.allows(&url(good)), "debería permitir {good}");
    }
    for bad in [
        "http://huggingface.co/x",
        "http://us.gcp.cdn.hf.co/x",
        "https://evil.example/x",
        "https://huggingface.co.evil.example/x",
        "https://evilhuggingface.co/x",
        "https://evilhf.co/x",
        "https://hf.co.evil.example/x",
        "https://x.hf.co.evil.example/x",
        "https://a.hf.co.evil/x",
        "https://huggingface.co.hf.co.evil/x",
        "https://www.huggingface.co/x",
        "https://127.0.0.1/x",
        "ftp://huggingface.co/x",
        "file:///etc/passwd",
        // Solo el puerto por defecto de https.
        "https://huggingface.co:8443/x",
        "https://us.gcp.cdn.hf.co:8443/x",
        // Con usuario en la URL, reqwest mandaría `Authorization`.
        "https://user:pw@huggingface.co/x",
    ] {
        assert!(!o.allows(&url(bad)), "debería rechazar {bad}");
    }
}

#[test]
fn un_comodin_que_no_empieza_por_asterisco_punto_no_acepta_nada() {
    let url = |s: &str| reqwest::Url::parse(s).expect("url");
    for pattern in ["*", "*hf.co", "*."] {
        let o = Options {
            allowed_hosts: vec![pattern.into()],
            ..Options::production()
        };
        for host in [
            "https://hf.co/x",
            "https://evilhf.co/x",
            "https://a.hf.co/x",
            "https://evil.example/x",
            "https://*/x",
        ] {
            assert!(!o.allows(&url(host)), "{pattern:?} aceptó {host}");
        }
    }
}

// ---------------------------------------------------------------- catálogo

#[tokio::test]
async fn catalogo_solo_voces_es_con_clave_etiqueta_y_bytes() {
    let env = Env::new().await;
    env.set_catalog(&[
        voice("en_US-amy-medium", "en", "amy"),
        davefx(),
        voice("es_AR-daniela-high", "es", "daniela"),
        voice("ca_ES-upc-medium", "ca", "upc"),
    ]);
    let got = env.voices.catalog().await.expect("catálogo");
    let keys: Vec<&str> = got.iter().map(|(k, _, _)| k.as_str()).collect();
    assert_eq!(keys, ["es_AR-daniela-high", KEY], "solo `es`, por clave");
    let (_, label, bytes) = &got[1];
    assert!(label.contains("davefx"), "etiqueta {label:?}");
    // .onnx + .onnx.json; el MODEL_CARD no cuenta.
    assert_eq!(*bytes, 2000 + JSON_LEN);
    assert_eq!(got[0].2, 15);
    assert!(env.server.hit("voices.json"));
}

#[tokio::test]
async fn catalogo_sanea_y_recorta_la_etiqueta() {
    let env = Env::new().await;
    let name = format!("da\u{202E}ve\nfx\u{0007}\u{2066}{}", "x".repeat(200));
    env.set_catalog(&[voice("es_ES-malo-medium", "es", &name)]);
    let got = env.voices.catalog().await.expect("catálogo");
    let label = &got[0].1;
    assert!(
        label.chars().all(|c| !dayana_common::is_control_or_bidi(c)),
        "etiqueta con control o bidi: {label:?}"
    );
    assert!(
        label.chars().count() <= MAX_LABEL_CHARS,
        "largo {}",
        label.chars().count()
    );
    assert!(!label.is_empty());
    assert_eq!(MAX_LABEL_CHARS, 60);
}

#[tokio::test]
async fn catalogo_salta_las_entradas_no_seguras_o_incompletas() {
    let env = Env::new().await;
    let mut sin_onnx = voice("es_ES-sinonnx-medium", "es", "sin");
    sin_onnx["files"] = json!({ "es/x/es_ES-sinonnx-medium.onnx.json": file_entry(5, BAD_MD5) });
    let mut ruta_mala = voice("es_ES-ruta-medium", "es", "ruta");
    ruta_mala["files"] = json!({
        "es/../../x/es_ES-ruta-medium.onnx": file_entry(5, BAD_MD5),
        "es/../../x/es_ES-ruta-medium.onnx.json": file_entry(5, BAD_MD5),
    });
    let mut otra_clave = voice("es_ES-otra-medium", "es", "otra");
    otra_clave["files"] = json!({
        "es/x/es_ES-distinta-medium.onnx": file_entry(5, BAD_MD5),
        "es/x/es_ES-distinta-medium.onnx.json": file_entry(5, BAD_MD5),
    });
    let mut clave_mala = voice("es_ES-ok-medium", "es", "mala");
    clave_mala["key"] = json!("../evil");
    env.set_catalog(&[davefx(), sin_onnx, ruta_mala, otra_clave, clave_mala]);
    let got = env.voices.catalog().await.expect("catálogo");
    let keys: Vec<&str> = got.iter().map(|(k, _, _)| k.as_str()).collect();
    assert_eq!(keys, [KEY]);
}

#[tokio::test]
async fn catalogo_de_mas_de_4_mib_es_error_con_o_sin_content_length() {
    assert_eq!(MAX_CATALOG_BYTES, 4 * 1024 * 1024);
    let big = vec![b' '; usize::try_from(MAX_CATALOG_BYTES).expect("usize") + 1];
    for route in [ok(&big), Route::NoLength(big.clone())] {
        let env = Env::new().await;
        env.server.route(&format!("{REPO}/voices.json"), route);
        assert_eq!(env.voices.catalog().await, Err(VoiceError::TooLarge));
    }
}

#[tokio::test]
async fn catalogo_con_estado_http_malo_o_json_roto_es_error() {
    let env = Env::new().await;
    env.server.route(
        &format!("{REPO}/voices.json"),
        Route::Reply {
            status: 500,
            headers: Vec::new(),
            body: b"{}".to_vec(),
        },
    );
    assert!(matches!(
        env.voices.catalog().await,
        Err(VoiceError::Fetch(_))
    ));
    env.server
        .route(&format!("{REPO}/voices.json"), ok(b"esto no es json"));
    assert!(matches!(
        env.voices.catalog().await,
        Err(VoiceError::Fetch(_))
    ));
}

#[tokio::test]
async fn catalogo_agota_el_plazo() {
    let env = Env::with(|o| o.catalog_timeout = Duration::from_millis(300)).await;
    env.server
        .route(&format!("{REPO}/voices.json"), Route::Hang);
    let t = std::time::Instant::now();
    assert!(matches!(
        env.voices.catalog().await,
        Err(VoiceError::Fetch(_))
    ));
    assert!(t.elapsed() < Duration::from_secs(5));
}

// ---------------------------------------------------------------- redirecciones

#[tokio::test]
async fn sigue_el_307_relativo_dentro_del_mismo_host() {
    let env = Env::new().await;
    let real = catalog_json(&[davefx()]);
    env.server.route(
        &format!("{REPO}/voices.json"),
        redirect(307, "/api/resolve-cache/voices.json"),
    );
    env.server
        .route("/api/resolve-cache/voices.json", ok(&real));
    let got = env.voices.catalog().await.expect("catálogo");
    assert_eq!(got.len(), 1);
    assert!(env.server.hit("/api/resolve-cache/voices.json"));
}

#[tokio::test]
async fn hasta_5_redirecciones_si_y_6_no() {
    let real = catalog_json(&[davefx()]);
    for (hops, expect_ok) in [(5usize, true), (6, false)] {
        let env = Env::new().await;
        env.server
            .route(&format!("{REPO}/voices.json"), redirect(302, "/r/1"));
        for i in 1..hops {
            env.server
                .route(&format!("/r/{i}"), redirect(302, &format!("/r/{}", i + 1)));
        }
        env.server.route(&format!("/r/{hops}"), ok(&real));
        let res = env.voices.catalog().await;
        if expect_ok {
            assert_eq!(res.expect("5 redirecciones valen").len(), 1);
        } else {
            assert!(matches!(res, Err(VoiceError::Fetch(_))), "{res:?}");
        }
    }
}

#[tokio::test]
async fn redirigir_a_un_host_que_no_es_de_hf_es_error_en_catalogo_y_descarga() {
    // Catálogo.
    let env = Env::new().await;
    env.server.route(
        &format!("{REPO}/voices.json"),
        redirect(302, "http://evil.example/voices.json"),
    );
    assert!(matches!(
        env.voices.catalog().await,
        Err(VoiceError::Fetch(_))
    ));
    // Descarga: el `.onnx` redirige fuera.
    let env = Env::new().await;
    env.onnx_route(redirect(302, "http://evil.example/model.onnx"));
    assert!(matches!(env.download().await, Err(VoiceError::Fetch(_))));
    env.assert_empty();
}

#[tokio::test]
async fn redirigir_a_file_es_error_y_no_deja_nada() {
    let env = Env::new().await;
    env.onnx_route(redirect(302, "file:///etc/passwd"));
    assert!(matches!(env.download().await, Err(VoiceError::Fetch(_))));
    env.assert_empty();
}

#[tokio::test]
async fn con_https_only_ni_la_primera_peticion_ni_una_redireccion_van_en_claro() {
    let env = Env::with(|o| o.https_only = true).await;
    // El servidor de la prueba habla `http`: nada puede salir.
    assert!(matches!(
        env.voices.catalog().await,
        Err(VoiceError::Fetch(_))
    ));
    assert!(matches!(env.download().await, Err(VoiceError::Fetch(_))));
    assert!(env.server.hits().is_empty(), "salió una petición en claro");
    env.assert_empty();
}

// ---------------------------------------------------------------- descarga: camino bueno

#[tokio::test]
async fn descarga_buena_deja_los_dos_archivos_a_600_y_ningun_part() {
    let env = Env::new().await;
    env.download().await.expect("descarga");
    assert_eq!(
        dir_names(env.dir.path()),
        [format!("{KEY}.onnx"), format!("{KEY}.onnx.json")]
    );
    assert_eq!(
        fs::read(env.path(&format!("{KEY}.onnx"))).expect("onnx"),
        onnx_bytes()
    );
    assert_eq!(
        fs::read(env.path(&format!("{KEY}.onnx.json"))).expect("json"),
        json_bytes()
    );
    for f in [format!("{KEY}.onnx"), format!("{KEY}.onnx.json")] {
        let mode = fs::metadata(env.path(&f))
            .expect("meta")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "{f}");
    }
    // La ruta remota sale del catálogo, bajo `resolve/main`.
    assert!(env.server.hit(&format!("{REPO}/{ONNX_PATH}")));
    assert!(env.server.hit(&format!("{REPO}/{JSON_PATH}")));
}

#[tokio::test]
async fn descarga_con_redireccion_a_la_cdn_funciona() {
    let env = Env::new().await;
    env.onnx_route(redirect(302, "/xet-bridge-us/abc?token=1"));
    env.server.route("/xet-bridge-us/abc", ok(&onnx_bytes()));
    env.download().await.expect("descarga");
    assert!(env.path(&format!("{KEY}.onnx")).exists());
    assert!(env.server.hit("/xet-bridge-us/abc"));
}

// ---------------------------------------------------------------- descarga: no deja nada

#[tokio::test]
async fn md5_distinta_no_deja_nada() {
    let env = Env::new().await;
    let mut bad = onnx_bytes();
    bad[10] ^= 0xFF;
    env.onnx_route(ok(&bad));
    assert_eq!(env.download().await, Err(VoiceError::Mismatch));
    env.assert_empty();
}

#[tokio::test]
async fn tamano_menor_o_mayor_que_el_del_catalogo_no_deja_nada() {
    let mut short = onnx_bytes();
    short.pop();
    let mut long = onnx_bytes();
    long.push(0);
    for body in [short, long] {
        let env = Env::new().await;
        env.onnx_route(ok(&body));
        assert_eq!(env.download().await, Err(VoiceError::Mismatch));
        env.assert_empty();
    }
}

#[tokio::test]
async fn cuerpo_sin_content_length_y_mayor_que_el_declarado_se_corta() {
    let env = Env::new().await;
    env.onnx_route(Route::NoLength(vec![7u8; 200_000]));
    assert_eq!(env.download().await, Err(VoiceError::Mismatch));
    env.assert_empty();
}

#[tokio::test]
async fn cuerpo_sin_content_length_y_menor_que_el_declarado_no_deja_nada() {
    let env = Env::new().await;
    let mut short = onnx_bytes();
    short.truncate(1999);
    env.onnx_route(Route::NoLength(short));
    assert_eq!(env.download().await, Err(VoiceError::Mismatch));
    env.assert_empty();
}

#[tokio::test]
async fn un_content_length_que_miente_no_cuela_bytes_de_mas() {
    // Dice 2000 (lo del catálogo) y manda 2000 buenos + 100 000 más: el cliente HTTP solo entrega
    // los 2000 del mensaje, así que el resto nunca llega al disco.
    let env = Env::new().await;
    let mut sent = onnx_bytes();
    sent.extend(std::iter::repeat_n(7u8, 100_000));
    env.onnx_route(Route::Partial {
        declared: 2000,
        sent,
    });
    env.download().await.expect("descarga");
    assert_eq!(
        fs::read(env.path(&format!("{KEY}.onnx"))).expect("onnx"),
        onnx_bytes()
    );
}

#[tokio::test]
async fn si_falla_el_segundo_archivo_no_queda_tampoco_el_primero() {
    let env = Env::new().await;
    let mut bad = json_bytes();
    bad[3] ^= 0x01;
    env.server.route(&format!("{REPO}/{JSON_PATH}"), ok(&bad));
    assert_eq!(env.download().await, Err(VoiceError::Mismatch));
    env.assert_empty();
}

#[tokio::test]
async fn estado_http_malo_en_el_archivo_no_deja_nada() {
    let env = Env::new().await;
    env.onnx_route(Route::Reply {
        status: 404,
        headers: Vec::new(),
        body: b"no".to_vec(),
    });
    assert!(matches!(env.download().await, Err(VoiceError::Fetch(_))));
    env.assert_empty();
}

#[tokio::test]
async fn mas_de_200_mb_se_rechaza_antes_de_descargar() {
    assert_eq!(MAX_VOICE_BYTES, 200 * 1024 * 1024);
    let env = Env::new().await;
    let mut v = davefx();
    v["files"][ONNX_PATH]["size_bytes"] = json!(MAX_VOICE_BYTES + 1);
    env.set_catalog(&[v]);
    assert_eq!(env.download().await, Err(VoiceError::TooLarge));
    assert!(!env.server.hit(".onnx"), "no debía pedir ningún archivo");
    env.assert_empty();
}

#[tokio::test]
async fn el_tope_de_200_mb_cuenta_la_suma_de_los_dos_archivos() {
    let env = Env::new().await;
    let mut v = davefx();
    v["files"][ONNX_PATH]["size_bytes"] = json!(MAX_VOICE_BYTES);
    v["files"][JSON_PATH]["size_bytes"] = json!(1);
    env.set_catalog(&[v]);
    assert_eq!(env.download().await, Err(VoiceError::TooLarge));
    assert!(!env.server.hit(".onnx"));
}

#[tokio::test]
async fn agotar_el_plazo_de_descarga_no_deja_nada() {
    let env = Env::with(|o| o.download_timeout = Duration::from_millis(400)).await;
    env.onnx_route(Route::Partial {
        declared: 2000,
        sent: onnx_bytes()[..100].to_vec(),
    });
    assert!(matches!(env.download().await, Err(VoiceError::Fetch(_))));
    env.assert_empty();
}

// ---------------------------------------------------------------- descarga: voz ya instalada

#[tokio::test]
async fn bajar_una_voz_ya_instalada_no_toca_la_red_ni_los_archivos() {
    for only in [Some(".onnx"), Some(".onnx.json"), None] {
        let env = Env::new().await;
        match only {
            Some(ext) => fs::write(env.path(&format!("{KEY}{ext}")), b"mia").expect("escribir"),
            None => installed(env.dir.path(), KEY),
        }
        let before: Vec<(String, Vec<u8>)> = dir_names(env.dir.path())
            .into_iter()
            .map(|n| {
                let bytes = fs::read(env.path(&n)).expect("leer");
                (n, bytes)
            })
            .collect();
        assert_eq!(env.download().await, Err(VoiceError::AlreadyInstalled));
        assert!(env.server.hits().is_empty(), "no debía pedir nada");
        for (n, bytes) in before {
            assert_eq!(fs::read(env.path(&n)).expect("leer"), bytes, "{n}");
        }
        assert_eq!(
            dir_names(env.dir.path()).len(),
            if only.is_some() { 1 } else { 2 }
        );
    }
}

#[tokio::test]
async fn un_enlace_con_el_nombre_final_cuenta_como_instalada_y_no_se_sigue() {
    let env = Env::new().await;
    let other = tempfile::tempdir().expect("tempdir");
    let victim = other.path().join("victima");
    fs::write(&victim, b"intacto").expect("escribir");
    symlink(&victim, env.path(&format!("{KEY}.onnx"))).expect("symlink");
    assert_eq!(env.download().await, Err(VoiceError::AlreadyInstalled));
    assert!(env.server.hits().is_empty());
    assert_eq!(fs::read(&victim).expect("leer"), b"intacto");
}

#[tokio::test]
async fn si_el_final_aparece_durante_la_descarga_no_se_pisa_ni_se_borra() {
    // Se crea `<clave>.onnx.json` justo cuando se pide ese archivo, ya pasada la comprobación
    // inicial: el primer rename sale bien y el segundo choca con `NOREPLACE`.
    let env = Env::new().await;
    let foreign = env.path(&format!("{KEY}.onnx.json"));
    let f2 = foreign.clone();
    env.server.route(
        &format!("{REPO}/{JSON_PATH}"),
        Route::Hook {
            route: Box::new(ok(&json_bytes())),
            before: Arc::new(move || fs::write(&f2, b"ajeno").expect("escribir")),
        },
    );
    assert_eq!(env.download().await, Err(VoiceError::AlreadyInstalled));
    assert!(env.server.hit(&format!("{REPO}/{JSON_PATH}")));
    assert_eq!(dir_names(env.dir.path()), [format!("{KEY}.onnx.json")]);
    assert_eq!(fs::read(&foreign).expect("leer"), b"ajeno");
}

#[tokio::test]
async fn un_part_huerfano_de_esa_voz_no_impide_la_descarga() {
    let env = Env::new().await;
    for ext in [".onnx.part", ".onnx.json.part"] {
        fs::write(env.path(&format!("{KEY}{ext}")), b"viejo").expect("escribir");
    }
    // El de otra voz no es asunto de esta descarga.
    fs::write(env.path("es_AR-otra-high.onnx.part"), b"otro").expect("escribir");
    env.download().await.expect("descarga");
    assert_eq!(
        dir_names(env.dir.path()),
        [
            "es_AR-otra-high.onnx.part".to_string(),
            format!("{KEY}.onnx"),
            format!("{KEY}.onnx.json")
        ]
    );
    assert_eq!(
        fs::read(env.path(&format!("{KEY}.onnx"))).expect("onnx"),
        onnx_bytes()
    );
}

// ---------------------------------------------------------------- descarga: espacio

#[tokio::test]
async fn sin_espacio_falla_antes_de_descargar_con_margen_del_10_por_ciento() {
    // Tamaño 2000 + 31 = 2031; con 10 %: 2031 + 203 = 2234.
    let needed = 2031 + 2031 / 10;
    let seen = Arc::new(Mutex::new(Vec::<PathBuf>::new()));
    let seen2 = seen.clone();
    let env = Env::with(move |o| {
        o.free_space = Arc::new(move |p| {
            seen2.lock().expect("lock").push(p.to_path_buf());
            Ok(needed - 1)
        });
    })
    .await;
    assert_eq!(env.download().await, Err(VoiceError::NoSpace));
    assert!(!env.server.hit(".onnx"), "no debía pedir ningún archivo");
    env.assert_empty();
    // Se midió la carpeta de las voces.
    assert_eq!(
        seen.lock().expect("lock").as_slice(),
        [env.dir.path().to_path_buf()]
    );
    // Justo lo necesario: sí cabe.
    let env = Env::with(move |o| o.free_space = Arc::new(move |_| Ok(needed))).await;
    env.download().await.expect("cabe justo");
}

#[tokio::test]
async fn si_no_se_puede_medir_el_espacio_es_error() {
    let env = Env::with(|o| {
        o.free_space = Arc::new(|_| Err(std::io::Error::other("statvfs roto")));
    })
    .await;
    assert!(matches!(env.download().await, Err(VoiceError::Io(m)) if m.contains("statvfs roto")));
    assert!(!env.server.hit(".onnx"));
}

#[test]
fn free_bytes_mide_una_carpeta_real_y_falla_si_no_existe() {
    let dir = tempfile::tempdir().expect("tempdir");
    assert!(free_bytes(dir.path()).expect("statvfs") > 0);
    assert!(free_bytes(&dir.path().join("no-existe")).is_err());
}

// ---------------------------------------------------------------- descarga: claves y catálogo

#[tokio::test]
async fn clave_invalida_es_error_de_argumento_sin_tocar_la_red() {
    let env = Env::new().await;
    let long = "a".repeat(65);
    for bad in [
        "",
        ".",
        "..",
        "../etc/passwd",
        "a/b",
        "es ES",
        "es_ES-x\0",
        "ñ",
        long.as_str(),
    ] {
        assert_eq!(
            env.voices.download(bad, &CancellationToken::new()).await,
            Err(VoiceError::InvalidKey),
            "clave {bad:?}"
        );
    }
    assert!(
        env.server.hits().is_empty(),
        "no debía haber ninguna petición"
    );
    env.assert_empty();
}

#[tokio::test]
async fn voz_que_no_esta_en_el_catalogo_no_se_descarga() {
    let env = Env::new().await;
    assert_eq!(
        env.voices
            .download("es_ES-otra-medium", &CancellationToken::new())
            .await,
        Err(VoiceError::NotFound)
    );
    assert!(!env.server.hit(".onnx"));
    env.assert_empty();
}

#[tokio::test]
async fn una_entrada_con_ruta_remota_no_segura_no_se_descarga() {
    for path in [
        "es/../../x/es_ES-davefx-medium.onnx",
        "es/es ES/es_ES-davefx-medium.onnx",
        "es/es_ES/es_ES-davefx-medium.onnx?x=1",
        "es/%2e%2e/es_ES-davefx-medium.onnx",
        "/es/es_ES-davefx-medium.onnx",
        "es/es_ES/otra.onnx",
    ] {
        let env = Env::new().await;
        let mut v = davefx();
        let files = v["files"].as_object_mut().expect("files");
        files.remove(ONNX_PATH);
        files.insert(path.into(), file_entry(2000, ONNX_MD5));
        env.set_catalog(&[v]);
        assert_eq!(
            env.download().await,
            Err(VoiceError::NotFound),
            "ruta {path:?}"
        );
        assert!(!env.server.hit(".onnx"), "ruta {path:?}");
        env.assert_empty();
    }
}

// ---------------------------------------------------------------- descarga: concurrencia y cancelación

#[tokio::test]
async fn una_segunda_descarga_a_la_vez_es_error_de_limite_y_se_libera_al_cancelar() {
    let env = Env::new().await;
    env.onnx_route(Route::Partial {
        declared: 2000,
        sent: onnx_bytes()[..100].to_vec(),
    });
    let token = CancellationToken::new();
    let (v, t) = (env.voices.clone(), token.clone());
    let first = tokio::spawn(async move { v.download(KEY, &t).await });
    wait_until(|| env.server.hit(".onnx")).await;
    let before = env.server.hits().len();
    assert_eq!(env.download().await, Err(VoiceError::Busy));
    assert_eq!(
        env.server.hits().len(),
        before,
        "la segunda no debía pedir nada"
    );
    token.cancel();
    assert_eq!(first.await.expect("tarea"), Err(VoiceError::Cancelled));
    env.assert_empty();
    // Libre otra vez.
    env.onnx_route(ok(&onnx_bytes()));
    env.download().await.expect("descarga tras cancelar");
}

#[tokio::test]
async fn borrar_durante_una_descarga_es_error_de_limite_y_no_borra() {
    let env = Env::new().await;
    installed(env.dir.path(), "es_AR-daniela-high");
    env.onnx_route(Route::Partial {
        declared: 2000,
        sent: onnx_bytes()[..100].to_vec(),
    });
    let token = CancellationToken::new();
    let (v, t) = (env.voices.clone(), token.clone());
    let first = tokio::spawn(async move { v.download(KEY, &t).await });
    wait_until(|| env.server.hit(".onnx")).await;
    assert_eq!(
        env.voices.delete("es_AR-daniela-high", "x", "y"),
        Err(VoiceError::Busy)
    );
    token.cancel();
    assert_eq!(first.await.expect("tarea"), Err(VoiceError::Cancelled));
    assert_eq!(
        dir_names(env.dir.path()),
        ["es_AR-daniela-high.onnx", "es_AR-daniela-high.onnx.json"]
    );
    // Libre otra vez.
    env.voices
        .delete("es_AR-daniela-high", "x", "y")
        .expect("borrar tras cancelar");
}

#[tokio::test]
async fn tambien_se_libera_tras_un_error() {
    let env = Env::new().await;
    env.onnx_route(ok(b"corto"));
    assert_eq!(env.download().await, Err(VoiceError::Mismatch));
    env.onnx_route(ok(&onnx_bytes()));
    env.download().await.expect("descarga tras el error");
}

#[tokio::test]
async fn cancelar_a_mitad_no_deja_part_y_el_part_era_600() {
    let env = Env::new().await;
    env.onnx_route(Route::Partial {
        declared: 2000,
        sent: onnx_bytes()[..100].to_vec(),
    });
    let token = CancellationToken::new();
    let (v, t) = (env.voices.clone(), token.clone());
    let task = tokio::spawn(async move { v.download(KEY, &t).await });
    let part = env.path(&format!("{KEY}.onnx.part"));
    wait_until(|| part.exists()).await;
    let mode = fs::metadata(&part).expect("meta").permissions().mode();
    assert_eq!(mode & 0o777, 0o600, "el .part debe ser 600");
    token.cancel();
    assert_eq!(task.await.expect("tarea"), Err(VoiceError::Cancelled));
    env.assert_empty();
}

#[tokio::test]
async fn un_token_ya_cancelado_no_pide_ni_deja_nada() {
    let env = Env::new().await;
    let token = CancellationToken::new();
    token.cancel();
    assert_eq!(
        env.voices.download(KEY, &token).await,
        Err(VoiceError::Cancelled)
    );
    assert!(!env.server.hit(".onnx"));
    env.assert_empty();
}

#[tokio::test]
async fn un_part_que_ya_existe_como_enlace_se_quita_sin_seguirlo() {
    let env = Env::new().await;
    let other = tempfile::tempdir().expect("tempdir");
    let victim = other.path().join("victima");
    fs::write(&victim, b"intacto").expect("escribir");
    symlink(&victim, env.path(&format!("{KEY}.onnx.part"))).expect("symlink");
    env.download().await.expect("descarga");
    assert_eq!(fs::read(&victim).expect("leer"), b"intacto");
    assert_eq!(
        dir_names(env.dir.path()),
        [format!("{KEY}.onnx"), format!("{KEY}.onnx.json")]
    );
}

// ---------------------------------------------------------------- .part viejos

#[test]
fn borra_los_part_viejos_y_nada_mas() {
    let dir = tempfile::tempdir().expect("tempdir");
    let other = tempfile::tempdir().expect("tempdir");
    let victim = other.path().join("victima.part");
    fs::write(&victim, b"intacto").expect("escribir");
    for f in ["a.onnx", "a.onnx.json", "otro.txt"] {
        fs::write(dir.path().join(f), b"x").expect("escribir");
    }
    for f in ["a.onnx.part", "b.onnx.json.part"] {
        fs::write(dir.path().join(f), b"x").expect("escribir");
    }
    symlink(&victim, dir.path().join("c.onnx.part")).expect("symlink");
    assert_eq!(remove_stale_parts(dir.path()).expect("limpiar"), 3);
    assert_eq!(dir_names(dir.path()), ["a.onnx", "a.onnx.json", "otro.txt"]);
    assert_eq!(
        fs::read(&victim).expect("leer"),
        b"intacto",
        "se siguió un enlace"
    );
}

#[test]
fn limpiar_una_carpeta_que_no_existe_no_es_error() {
    let dir = tempfile::tempdir().expect("tempdir");
    assert_eq!(
        remove_stale_parts(&dir.path().join("no-existe")).expect("ok"),
        0
    );
}

// ---------------------------------------------------------------- borrado

fn installed(dir: &Path, key: &str) {
    fs::write(dir.join(format!("{key}.onnx")), b"onnx").expect("escribir");
    fs::write(dir.join(format!("{key}.onnx.json")), b"{}").expect("escribir");
}

fn offline(dir: &Path) -> Voices {
    Voices::new(dir.to_path_buf(), Options::production())
}

#[test]
fn borrar_quita_los_dos_archivos_y_solo_los_de_esa_voz() {
    let dir = tempfile::tempdir().expect("tempdir");
    installed(dir.path(), KEY);
    installed(dir.path(), "es_AR-daniela-high");
    offline(dir.path())
        .delete(KEY, "es_AR-daniela-high", "es_AR-daniela-high")
        .expect("borrar");
    assert_eq!(
        dir_names(dir.path()),
        ["es_AR-daniela-high.onnx", "es_AR-daniela-high.onnx.json"]
    );
}

#[test]
fn borrar_la_voz_en_uso_o_la_de_config_es_error_y_no_borra() {
    let dir = tempfile::tempdir().expect("tempdir");
    installed(dir.path(), KEY);
    let v = offline(dir.path());
    assert_eq!(v.delete(KEY, KEY, "otra"), Err(VoiceError::InUse));
    assert_eq!(v.delete(KEY, "otra", KEY), Err(VoiceError::InUse));
    assert_eq!(dir_names(dir.path()).len(), 2);
}

#[test]
fn borrar_con_clave_invalida_o_inexistente_es_error() {
    let dir = tempfile::tempdir().expect("tempdir");
    let sub = dir.path().join("voces");
    fs::create_dir(&sub).expect("mkdir");
    fs::write(dir.path().join("victima.onnx"), b"intacto").expect("escribir");
    let v = offline(&sub);
    assert_eq!(
        v.delete("../victima", "x", "y"),
        Err(VoiceError::InvalidKey)
    );
    assert_eq!(v.delete("", "x", "y"), Err(VoiceError::InvalidKey));
    assert_eq!(
        v.delete("es_ES-nada-medium", "x", "y"),
        Err(VoiceError::NotFound)
    );
    assert_eq!(
        fs::read(dir.path().join("victima.onnx")).expect("leer"),
        b"intacto"
    );
}

#[test]
fn borrar_si_falta_uno_de_los_dos_quita_el_que_hay() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(dir.path().join(format!("{KEY}.onnx")), b"onnx").expect("escribir");
    offline(dir.path()).delete(KEY, "x", "y").expect("borrar");
    assert_eq!(dir_names(dir.path()), Vec::<String>::new());
}

#[test]
fn borrar_no_sigue_enlaces_simbolicos() {
    let dir = tempfile::tempdir().expect("tempdir");
    let other = tempfile::tempdir().expect("tempdir");
    let victim = other.path().join("victima");
    fs::write(&victim, b"intacto").expect("escribir");
    symlink(&victim, dir.path().join(format!("{KEY}.onnx"))).expect("symlink");
    symlink(&victim, dir.path().join(format!("{KEY}.onnx.json"))).expect("symlink");
    offline(dir.path()).delete(KEY, "x", "y").expect("borrar");
    assert_eq!(
        dir_names(dir.path()),
        Vec::<String>::new(),
        "se quitan los enlaces"
    );
    assert_eq!(fs::read(&victim).expect("leer"), b"intacto");
}

#[test]
fn borrar_con_models_dir_enlazado_es_error_y_no_borra_el_destino() {
    let dir = tempfile::tempdir().expect("tempdir");
    let real = dir.path().join("real");
    fs::create_dir(&real).expect("mkdir");
    installed(&real, KEY);
    let link = dir.path().join("voces");
    symlink(&real, &link).expect("symlink");
    assert!(matches!(
        offline(&link).delete(KEY, "x", "y"),
        Err(VoiceError::Io(_))
    ));
    assert_eq!(dir_names(&real).len(), 2);
}

#[test]
fn borrar_no_quita_una_carpeta_con_el_nombre_de_la_voz() {
    let dir = tempfile::tempdir().expect("tempdir");
    let d = dir.path().join(format!("{KEY}.onnx"));
    fs::create_dir(&d).expect("mkdir");
    fs::write(d.join("dentro"), b"x").expect("escribir");
    fs::write(dir.path().join(format!("{KEY}.onnx.json")), b"{}").expect("escribir");
    // Se intentan los dos archivos y se informa del fallo; la carpeta no se toca.
    assert!(matches!(
        offline(dir.path()).delete(KEY, "x", "y"),
        Err(VoiceError::Io(_))
    ));
    assert!(d.join("dentro").exists());
    assert!(!dir.path().join(format!("{KEY}.onnx.json")).exists());
}

// ---------------------------------------------------------------- RF-05: el modelo no llega aquí

#[test]
fn ni_las_herramientas_ni_el_agente_ni_la_politica_nombran_voices() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    fn walk(dir: &Path, hits: &mut Vec<String>) {
        for e in fs::read_dir(dir).expect("leer") {
            let p = e.expect("entrada").path();
            if p.is_dir() {
                walk(&p, hits);
            } else if p.extension().is_some_and(|x| x == "rs") {
                let text = fs::read_to_string(&p).expect("leer");
                if text.contains("voices::") {
                    hits.push(p.display().to_string());
                }
            }
        }
    }
    let mut hits = Vec::new();
    for sub in ["tools", "platform/linux/tools", "agent", "policy"] {
        let d = src.join(sub);
        assert!(d.is_dir(), "no existe {}", d.display());
        walk(&d, &mut hits);
    }
    assert!(
        hits.is_empty(),
        "RF-05: alcanzable desde el modelo: {hits:?}"
    );
}
