//! Servidor HTTP mínimo en 127.0.0.1 para las pruebas del adaptador y de la fábrica.

// En pruebas, un fallo de preparación debe abortar con mensaje; el servidor ignora a propósito
// los errores de escritura (el cliente puede cortar antes).
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::let_underscore_must_use
)]

use std::sync::Arc;
use std::time::Duration;

use dayana_common::db::Db;
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

use crate::agent::session::Session;
use crate::agent::{Channel, Part, Role};

pub(crate) const RESP1: &str =
    include_str!("../../tests/fixtures/openai/respuesta-1-con-firma.json");
const T0: &str = "2026-11-04T10:00:00Z";

/// Qué hace el servidor con la única conexión que acepta, después de leer la petición.
pub(crate) enum Mode {
    /// Respuesta completa con `content-length` correcto.
    Reply {
        status: u16,
        headers: Vec<(&'static str, &'static str)>,
        body: Vec<u8>,
    },
    /// Escribe estos bytes tal cual y cierra: respuestas cortadas o hechas a mano.
    Raw(Vec<u8>),
    /// Escribe estos bytes tal cual y no cierra hasta que lo haga el cliente.
    RawThenHang(Vec<u8>),
    /// No lee ni contesta nunca (no captura nada); termina cuando el cliente cierra.
    Hang,
    /// Escribe estos bytes nada más aceptar, sin leer la petición, y cierra (p. ej. texto en
    /// claro a un cliente que espera TLS). No captura nada.
    Greeting(Vec<u8>),
}

/// Lo que llegó al servidor.
pub(crate) struct Captured {
    pub(crate) request_line: String,
    /// Nombres en minúsculas.
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) body: Vec<u8>,
}

impl Captured {
    pub(crate) fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
}

pub(crate) fn reply(status: u16, headers: Vec<(&'static str, &'static str)>, body: &[u8]) -> Mode {
    Mode::Reply {
        status,
        headers,
        body: body.to_vec(),
    }
}

/// Levanta el servidor en 127.0.0.1:0. Devuelve la URL base y la tarea con lo capturado; la
/// tarea termina cuando el cliente cierra la conexión (o a los 10 s).
pub(crate) async fn serve(mode: Mode) -> (String, JoinHandle<Captured>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let task = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.expect("accept");
        let captured = match mode {
            // `Hang` tampoco lee: con la máquina cargada, un cliente con plazo corto corta antes de
            // acabar la cabecera y leerla haría entrar en pánico a la tarea del servidor.
            Mode::Greeting(_) | Mode::Hang => Captured {
                request_line: String::new(),
                headers: Vec::new(),
                body: Vec::new(),
            },
            _ => read_request(&mut sock).await,
        };
        let (out, close) = match mode {
            Mode::Reply {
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
                (out, true)
            }
            Mode::Raw(bytes) => (bytes, true),
            Mode::RawThenHang(bytes) => (bytes, false),
            Mode::Hang => (Vec::new(), false),
            Mode::Greeting(bytes) => (bytes, true),
        };
        let _ = sock.write_all(&out).await;
        if close {
            let _ = sock.shutdown().await;
        }
        // Cerrar antes que el cliente con datos sin leer mandaría un RST y cortaría su lectura.
        let _ = tokio::time::timeout(Duration::from_secs(10), drain(&mut sock)).await;
        captured
    });
    (base, task)
}

async fn read_request(sock: &mut TcpStream) -> Captured {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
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
    let request_line = lines.next().unwrap_or_default().to_string();
    let headers: Vec<(String, String)> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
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
    Captured {
        request_line,
        headers,
        body: buf[head_end..head_end + len].to_vec(),
    }
}

/// Lee y descarta hasta que el cliente cierra (o falla la conexión).
async fn drain(sock: &mut TcpStream) {
    let mut chunk = [0u8; 4096];
    while let Ok(n) = sock.read(&mut chunk).await {
        if n == 0 {
            break;
        }
    }
}

/// Sesión con un turno de usuario, guardada en una BD temporal.
pub(crate) fn session(dir: &TempDir) -> (Db, Session) {
    let db = Db::open(&dir.path().join("dayana.db")).expect("abrir BD");
    let mut s = Session::new(
        &db,
        Channel::Text,
        "Eres Dayana.".into(),
        Arc::from([]),
        T0,
        None,
    )
    .expect("sesión");
    s.push(
        &db,
        Role::User,
        vec![Part::Text("¿Qué hora es?".into())],
        None,
        T0,
    )
    .expect("push");
    (db, s)
}
