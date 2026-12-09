#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

//! W-04c (#31): el demonio de Windows en modo texto (`dayana --text`). RF-01 (respaldo entre
//! proveedores), RF-05 (lo crítico solo con aprobación: aquí se deniega siempre), RF-08.3 (registro de
//! acciones) y D-95/C8 (fallo cerrado al arrancar). Proveedores simulados, BD temporal y tiempo
//! pausado: sin red y sin efectos reales. Casi todo es común y corre en Linux y en Wine.
//!
//! API que estas pruebas esperan de `dayana::daemon` y `dayana::policy::approval` (W-04c):
//!   `DaemonMode::Text`, y `parse_daemon_args(["--text"])` la devuelve (solo, sin más argumentos);
//!   `Approvals::rejecting() -> Arc<Approvals>`;
//!   `async fn serve_text<R, W, E>(input: R, out: &mut W, err: &mut E, tx: &mpsc::Sender<Request>,
//!       shutdown: &CancellationToken) -> io::Result<()>` con `R: BufRead + Send + 'static`,
//!       `W: Write`, `E: Write`;
//!   `StartError::Elevated` y `fn refuse_elevated(io::Result<bool>) -> Result<(), StartError>`;
//!   `StartError::InsecureAcl { path: PathBuf, source: io::Error }` y
//!   `fn check_startup_acls(exe_dir: &Path, paths: &Paths, check: impl Fn(&Path) -> io::Result<()>)
//!       -> Result<(), StartError>`.

use crate::common;

use std::ffi::OsString;
use std::io::{self, Cursor};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::fake_provider::Fake;
use common::fake_runner::FakeRunner;
use dayana::agent::{Conversation, Native, Part, ToolCtx, TurnChannel, TurnError};
use dayana::daemon::{
    DaemonMode, QUEUE_CAP, Request, START_FAILED, StartError, TurnSlot, TurnState,
    check_startup_acls, parse_daemon_args, refuse_elevated, run_worker, serve_text,
};
use dayana::exec::Executor;
use dayana::policy::approval::{ApprovalKind, Approvals, Decision, describe};
use dayana::policy::caller::SudoSlot;
use dayana::policy::risk::{Reason, Risk};
use dayana::providers::{AssistantTurn, Provider, ProviderError, Router, Stop};
use dayana::tools::{Action, CommandLine};
use dayana_common::config::{ProviderConfig, ProviderKind};
use dayana_common::db::Db;
use dayana_common::paths::Paths;
use rusqlite::Connection;
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

// ---- utilidades ----

fn args(list: &[&str]) -> Vec<OsString> {
    list.iter().map(OsString::from).collect()
}

fn native(kind: ProviderKind) -> Native {
    Native {
        provider: kind,
        model: format!("{}-model", kind.name()),
        raw: serde_json::json!({"role": "assistant", "content": null}),
    }
}

fn text_reply(kind: ProviderKind, text: &str) -> Result<AssistantTurn, ProviderError> {
    AssistantTurn::new(vec![Part::Text(text.into())], native(kind), Stop::EndTurn)
}

fn run_command_reply(kind: ProviderKind, command: &str) -> Result<AssistantTurn, ProviderError> {
    AssistantTurn::new(
        vec![Part::ToolCall {
            call_id: "c1".into(),
            name: "run_command".into(),
            args: serde_json::json!({"command": command, "why": "prueba"}),
        }],
        native(kind),
        Stop::ToolUse,
    )
}

struct Env {
    _dir: tempfile::TempDir,
    path: PathBuf,
    db: Db,
    router: Router,
}

/// Un proveedor `Fake` por posición, en ese orden de respaldo. Devuelve también el contador de
/// llamadas de cada uno.
fn env(fakes: Vec<Fake>) -> (Env, Vec<Arc<AtomicUsize>>) {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("dayana.db");
    let db = Db::open(&path).expect("abrir BD");
    let counters = fakes.iter().map(Fake::counter).collect();
    let slots = fakes
        .into_iter()
        .map(|f| {
            let kind = f.kind();
            let cfg = ProviderConfig {
                kind,
                model: format!("{}-model", kind.name()),
                images: false,
                project: None,
                location: None,
            };
            (cfg, Ok(Box::new(f) as Box<dyn Provider>))
        })
        .collect();
    let env = Env {
        _dir: dir,
        path,
        db,
        router: Router::new(slots),
    };
    (env, counters)
}

struct Tools {
    exec: Executor<FakeRunner>,
    approvals: Arc<Approvals>,
    sudo: SudoSlot,
}

impl Tools {
    fn new(approvals: Arc<Approvals>, runner: FakeRunner) -> Tools {
        let sudo = SudoSlot::new(Arc::clone(&approvals));
        Tools {
            exec: Executor::new(runner),
            approvals,
            sudo,
        }
    }

    fn ctx<'a>(&'a self, state: &'a watch::Sender<TurnState>) -> ToolCtx<'a, FakeRunner> {
        ToolCtx {
            executor: &self.exec,
            approvals: &self.approvals,
            sudo: &self.sudo,
            daemon_exe: Path::new("/nonexistent/bin/dayana"),
            home: Path::new("/home/prueba"),
            config_dir: Path::new("/home/prueba/.config/dayana"),
            data_dir: Path::new("/home/prueba/.local/share/dayana"),
            uid: 1000,
            daemon_pid: 1,
            state,
            apps_off: dayana_common::config::AppsOff::default(),
        }
    }
}

/// Lo que dejó `serve_text`: su resultado, la salida y los errores.
struct Served {
    result: io::Result<()>,
    out: String,
    err: String,
}

/// `serve_text` junto al trabajador real (`run_worker`), como los une `main_windows`. Al llegar al
/// EOF, `serve_text` termina y se suelta `tx`: eso es lo que cierra al trabajador.
async fn serve_with_worker(e: &Env, tools: &Tools, input: &str) -> Served {
    serve_bytes_with_worker(e, tools, input.as_bytes().to_vec()).await
}

/// Como `serve_with_worker`, con la entrada en bytes (para lo que no es UTF-8).
async fn serve_bytes_with_worker(e: &Env, tools: &Tools, input: Vec<u8>) -> Served {
    let (tx, rx) = mpsc::channel::<Request>(QUEUE_CAP);
    let state = watch::channel(TurnState::Idle).0;
    let slot = TurnSlot::default();
    let shutdown = CancellationToken::new();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let ctx = tools.ctx(&state);
    let worker = run_worker(
        rx,
        &e.db,
        &e.router,
        Conversation::new(),
        &ctx,
        &slot,
        &shutdown,
        mpsc::channel(1).0,
    );
    let serve = async {
        let result = serve_text(Cursor::new(input), &mut out, &mut err, &tx, &shutdown).await;
        drop(tx);
        result
    };
    let ((), result) = tokio::join!(worker, serve);
    Served {
        result,
        out: String::from_utf8(out).expect("salida UTF-8"),
        err: String::from_utf8(err).expect("errores UTF-8"),
    }
}

/// (tool, risk, approval, outcome) de cada fila de `actions`.
fn action_rows(path: &Path) -> Vec<(String, String, String, String)> {
    let conn = Connection::open(path).expect("abrir BD para leer");
    let mut st = conn
        .prepare("SELECT tool, risk, approval, outcome FROM actions ORDER BY id")
        .expect("preparar");
    st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .expect("consulta")
        .collect::<Result<_, _>>()
        .expect("filas")
}

// ---- C4: los argumentos ----

#[test]
fn text_alone_is_the_text_mode() {
    assert_eq!(parse_daemon_args(&args(&["--text"])), Ok(DaemonMode::Text));
}

#[test]
fn text_with_anything_else_is_a_usage_error() {
    for bad in [
        &["--text", "--muted"][..],
        &["--muted", "--text"],
        &["--text", "x"],
        &["--text", "--text"],
        &["--text", "--google-login"],
        &["--text", "--calendar-login", "/tmp/c.json"],
        &["--TEXT"],
        &["-text"],
        &["--text="],
    ] {
        assert!(parse_daemon_args(&args(bad)).is_err(), "{bad:?}");
    }
}

#[test]
fn the_other_modes_do_not_change() {
    assert_eq!(parse_daemon_args(&[]), Ok(DaemonMode::Run { muted: false }));
    assert_eq!(
        parse_daemon_args(&args(&["--muted"])),
        Ok(DaemonMode::Run { muted: true })
    );
}

/// En Linux `--text` no existe: el uso y 2, antes de leer nada ni tocar el bus.
#[cfg(target_os = "linux")]
#[test]
#[allow(clippy::disallowed_methods)] // lanza el binario de pruebas, sin reaper ni efectos
fn linux_refuses_text_mode_with_the_usage_message() {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_dayana"))
        .arg("--text")
        .output()
        .expect("lanzar dayana");
    assert_eq!(out.status.code(), Some(i32::from(START_FAILED)));
    assert!(out.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("uso:"), "{stderr}");
}

/// En Windows, sin `--text` el demonio no arranca y lo dice sin ids internos (C5).
#[cfg(windows)]
#[test]
#[allow(clippy::disallowed_methods)] // lanza el binario de pruebas, sin reaper ni efectos
fn windows_without_text_says_so_and_exits_2() {
    for extra in [&[][..], &["--muted"]] {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_dayana"))
            .args(extra)
            .output()
            .expect("lanzar dayana");
        assert_eq!(
            out.status.code(),
            Some(i32::from(START_FAILED)),
            "{extra:?}"
        );
        assert!(out.stdout.is_empty(), "{extra:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        // Con el token elevado (por ejemplo, por SSH) sale el aviso de C8 en vez del de uso, y es
        // correcto: lo primero es negarse a correr como administrador.
        assert!(
            stderr.contains("dayana --text")
                || stderr.contains("Dayana no se ejecuta como administrador."),
            "el mensaje debe decir cómo arrancarlo o por qué no: {stderr}"
        );
    }
}

// ---- C3: aprobaciones que rechazan ----

fn command_text(command: &str, reason: Reason) -> dayana::policy::approval::ApprovalText {
    let action = Action::Command(CommandLine {
        command: command.into(),
        why: String::new(),
    });
    describe(&action, &Risk::Confirm(reason), "").expect("cabe")
}

#[tokio::test(start_paused = true)]
async fn rejecting_approvals_answer_rejected_at_once_and_publish_nothing() {
    let approvals = Approvals::rejecting();
    let watcher = approvals.watch();
    let published = Arc::new(AtomicUsize::new(0));
    let start = Instant::now();

    for (command, reason) in [
        ("rm x", Reason::UnverifiedCommand),
        ("sudo ls", Reason::Sudo),
    ] {
        let text = command_text(command, reason);
        let cancel = CancellationToken::new();
        assert_eq!(
            approvals.request(text, &cancel).await,
            Decision::Rejected,
            "{command}"
        );
        let text = command_text(command, reason);
        let seen = Arc::clone(&published);
        let with = approvals
            .request_with(text, &cancel, move |_| {
                seen.fetch_add(1, Ordering::SeqCst);
            })
            .await;
        assert_eq!(with, Decision::Rejected, "{command}");
    }
    // El tiempo no avanzó: no se esperó ni al plazo de una aprobación normal ni al de `sudo`.
    assert!(
        start.elapsed() < Duration::from_secs(1),
        "{:?}",
        start.elapsed()
    );
    assert_eq!(published.load(Ordering::SeqCst), 0, "nadie recibió un id");
    assert!(
        !watcher.has_changed().expect("watch vivo"),
        "no se publicó ninguna pendiente"
    );
    assert!(watcher.borrow().is_none());
    // Las dos clases de aprobación existen: la prueba de arriba cubre las dos.
    assert_eq!(
        command_text("sudo ls", Reason::Sudo).kind(),
        ApprovalKind::Sudo
    );
    assert_eq!(
        command_text("rm x", Reason::UnverifiedCommand).kind(),
        ApprovalKind::Normal
    );
}

#[tokio::test(start_paused = true)]
async fn rejecting_approvals_still_honour_a_cancelled_token() {
    let approvals = Approvals::rejecting();
    let cancel = CancellationToken::new();
    cancel.cancel();
    let got = approvals
        .request(command_text("rm x", Reason::UnverifiedCommand), &cancel)
        .await;
    assert_eq!(
        got,
        Decision::Cancelled,
        "con el turno cancelado, el turno manda"
    );
}

#[test]
fn rejecting_approvals_have_no_pending_to_answer() {
    let approvals = Approvals::rejecting();
    let id = dayana::policy::approval::ApprovalId::new(1).expect("1 no es 0");
    assert!(!approvals.answer(id, dayana::policy::approval::ApprovedBy::Window, true));
}

// ---- C4: el bucle de texto ----

#[tokio::test(start_paused = true)]
async fn serve_text_answers_each_line_in_order_and_ends_at_eof() {
    let (e, calls) = env(vec![Fake::new(
        ProviderKind::AiStudio,
        false,
        vec![
            text_reply(ProviderKind::AiStudio, "primera"),
            text_reply(ProviderKind::AiStudio, "segunda"),
        ],
    )]);
    let tools = Tools::new(Approvals::rejecting(), FakeRunner::default());
    // Con una línea en blanco, una de solo espacios y fin de línea de Windows.
    let got = serve_with_worker(&e, &tools, "hola\r\n\r\n   \t\nadiós").await;
    got.result.expect("el EOF termina bien");
    assert_eq!(got.out, "primera\nsegunda\n");
    assert!(got.err.is_empty(), "{}", got.err);
    assert_eq!(
        calls[0].load(Ordering::SeqCst),
        2,
        "una llamada por línea con texto"
    );
}

#[tokio::test(start_paused = true)]
async fn serve_text_enqueues_trimmed_line_ends_on_the_text_channel_and_errors_go_to_err() {
    let (tx, mut rx) = mpsc::channel::<Request>(QUEUE_CAP);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&seen);
    // Un trabajador de mentira: anota la petición y contesta con un error de turno.
    let worker = async move {
        while let Some(req) = rx.recv().await {
            log.lock().expect("registro").push((
                req.text.clone(),
                req.channel,
                req.new_session,
                req.resume,
            ));
            #[allow(clippy::let_underscore_must_use)]
            // el doble no necesita saber si alguien escucha
            let _ = req.reply.send(Err(TurnError::Internal));
        }
    };
    let shutdown = CancellationToken::new();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let serve = async {
        let r = serve_text(
            Cursor::new("uno\r\n\r\ndos\n".to_owned()),
            &mut out,
            &mut err,
            &tx,
            &shutdown,
        )
        .await;
        drop(tx);
        r
    };
    let ((), result) = tokio::join!(worker, serve);
    result.expect("un error de turno no para el bucle");
    assert_eq!(
        *seen.lock().expect("registro"),
        [
            ("uno".to_owned(), TurnChannel::Text, false, None),
            ("dos".to_owned(), TurnChannel::Text, false, None)
        ]
    );
    assert!(out.is_empty(), "un error no va a la salida normal");
    let err = String::from_utf8(err).expect("UTF-8");
    assert_eq!(
        err.lines().count(),
        2,
        "un aviso por turno fallido: {err:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn serve_text_reports_a_line_that_cannot_be_queued_and_goes_on() {
    let (e, calls) = env(vec![Fake::new(
        ProviderKind::AiStudio,
        false,
        vec![text_reply(ProviderKind::AiStudio, "ok")],
    )]);
    let tools = Tools::new(Approvals::rejecting(), FakeRunner::default());
    let too_long = "a".repeat(dayana::daemon::MAX_TEXT_BYTES + 1);
    let got = serve_with_worker(&e, &tools, &format!("{too_long}\nhola\n")).await;
    got.result.expect("sigue");
    assert_eq!(got.out, "ok\n");
    assert!(!got.err.trim().is_empty(), "la línea larga se avisa");
    assert!(
        !got.err.contains(&too_long),
        "el aviso no repite la línea entera"
    );
    assert_eq!(
        calls[0].load(Ordering::SeqCst),
        1,
        "la larga no llegó al proveedor"
    );
}

#[tokio::test(start_paused = true)]
async fn serve_text_reports_a_line_that_is_not_utf8_and_goes_on() {
    let (e, calls) = env(vec![Fake::new(
        ProviderKind::AiStudio,
        false,
        vec![text_reply(ProviderKind::AiStudio, "ok")],
    )]);
    let tools = Tools::new(Approvals::rejecting(), FakeRunner::default());
    let got = serve_bytes_with_worker(&e, &tools, b"\xff\xfe\nhola\n".to_vec()).await;
    got.result.expect("una línea ilegible no corta el bucle");
    assert_eq!(got.out, "ok\n");
    assert_eq!(got.err.lines().count(), 1, "un aviso: {:?}", got.err);
    assert_eq!(calls[0].load(Ordering::SeqCst), 1, "solo la buena llegó");
}

/// Lo que dice el modelo no puede escribir secuencias de escape en la consola del usuario.
#[tokio::test(start_paused = true)]
async fn serve_text_strips_terminal_escapes_from_the_answer() {
    let (e, _calls) = env(vec![Fake::new(
        ProviderKind::AiStudio,
        false,
        vec![text_reply(
            ProviderKind::AiStudio,
            "a\u{1b}[2Jb\tc\u{202e}d",
        )],
    )]);
    let tools = Tools::new(Approvals::rejecting(), FakeRunner::default());
    let got = serve_with_worker(&e, &tools, "hola\n").await;
    got.result.expect("turno");
    assert_eq!(got.out, "a[2Jb\tcd\n");
}

/// Un error de turno (que puede traer texto del proveedor) tampoco escribe secuencias de escape ni
/// caracteres bidi en la consola: pasa por el mismo filtro que la respuesta.
#[tokio::test(start_paused = true)]
async fn serve_text_strips_terminal_escapes_and_bidi_from_the_error_output_too() {
    let (tx, mut rx) = mpsc::channel::<Request>(QUEUE_CAP);
    let worker = async move {
        while let Some(req) = rx.recv().await {
            #[allow(clippy::let_underscore_must_use)]
            // el doble no necesita saber si alguien escucha
            let _ = req.reply.send(Err(TurnError::AttachFailed(
                "a\u{1b}[2Jb\tc\u{202e}d".into(),
            )));
        }
    };
    let shutdown = CancellationToken::new();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let too_long = "a".repeat(dayana::daemon::MAX_TEXT_BYTES + 1);
    let serve = async {
        let r = serve_text(
            Cursor::new(format!("uno\n{too_long}\n").into_bytes()),
            &mut out,
            &mut err,
            &tx,
            &shutdown,
        )
        .await;
        drop(tx);
        r
    };
    let ((), result) = tokio::join!(worker, serve);
    result.expect("un error de turno no para el bucle");
    let err = String::from_utf8(err).expect("UTF-8");
    assert!(err.starts_with("a[2Jb\tcd\n"), "{err:?}");
    for c in err.chars() {
        assert!(
            matches!(c, '\n' | '\t') || !dayana_common::is_unsafe_char(c),
            "carácter inseguro {c:?} en {err:?}"
        );
    }
}

/// Un lector que primero falla con `InvalidData` (la consola de Windows con UTF-16 inválido) y
/// después da líneas buenas.
struct BadThenGood {
    failed: bool,
    rest: Cursor<Vec<u8>>,
}

impl io::Read for BadThenGood {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if !self.failed {
            self.failed = true;
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "UTF-16 inválido",
            ));
        }
        io::Read::read(&mut self.rest, buf)
    }
}

#[tokio::test(start_paused = true)]
async fn serve_text_treats_an_invalid_data_read_error_as_a_bad_line_and_goes_on() {
    let (e, calls) = env(vec![Fake::new(
        ProviderKind::AiStudio,
        false,
        vec![text_reply(ProviderKind::AiStudio, "ok")],
    )]);
    let tools = Tools::new(Approvals::rejecting(), FakeRunner::default());
    let (tx, rx) = mpsc::channel::<Request>(QUEUE_CAP);
    let state = watch::channel(TurnState::Idle).0;
    let slot = TurnSlot::default();
    let shutdown = CancellationToken::new();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let ctx = tools.ctx(&state);
    let worker = run_worker(
        rx,
        &e.db,
        &e.router,
        Conversation::new(),
        &ctx,
        &slot,
        &shutdown,
        mpsc::channel(1).0,
    );
    let input = io::BufReader::new(BadThenGood {
        failed: false,
        rest: Cursor::new(b"hola\n".to_vec()),
    });
    let serve = async {
        let result = serve_text(input, &mut out, &mut err, &tx, &shutdown).await;
        drop(tx);
        result
    };
    let ((), result) = tokio::join!(worker, serve);
    result.expect("InvalidData no corta el bucle");
    assert_eq!(String::from_utf8(out).expect("UTF-8"), "ok\n");
    let err = String::from_utf8(err).expect("UTF-8");
    assert_eq!(err.lines().count(), 1, "un aviso: {err:?}");
    assert_eq!(calls[0].load(Ordering::SeqCst), 1, "solo la buena llegó");
}

#[tokio::test(start_paused = true)]
async fn serve_text_with_the_shutdown_already_asked_serves_nothing() {
    let (e, calls) = env(vec![Fake::new(
        ProviderKind::AiStudio,
        false,
        vec![text_reply(ProviderKind::AiStudio, "no debe salir")],
    )]);
    let tools = Tools::new(Approvals::rejecting(), FakeRunner::default());
    let (tx, rx) = mpsc::channel::<Request>(QUEUE_CAP);
    let state = watch::channel(TurnState::Idle).0;
    let slot = TurnSlot::default();
    let shutdown = CancellationToken::new();
    shutdown.cancel();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let ctx = tools.ctx(&state);
    let worker = run_worker(
        rx,
        &e.db,
        &e.router,
        Conversation::new(),
        &ctx,
        &slot,
        &shutdown,
        mpsc::channel(1).0,
    );
    let serve = async {
        let r = serve_text(
            Cursor::new("hola\nadiós\n".to_owned()),
            &mut out,
            &mut err,
            &tx,
            &shutdown,
        )
        .await;
        drop(tx);
        r
    };
    let ((), result) = tokio::join!(worker, serve);
    result.expect("cerrar no es un error");
    assert!(out.is_empty(), "{out:?}");
    assert_eq!(calls[0].load(Ordering::SeqCst), 0);
}

/// Un lector que se bloquea hasta que la prueba le manda bytes o suelta el emisor: como la consola.
struct BlockingInput(std::sync::mpsc::Receiver<Vec<u8>>);

impl io::Read for BlockingInput {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self.0.recv() {
            Ok(bytes) => {
                let n = bytes.len().min(buf.len());
                buf[..n].copy_from_slice(&bytes[..n]);
                Ok(n)
            }
            Err(_) => Ok(0),
        }
    }
}

/// Ctrl+C con la consola esperando una línea: `serve_text` no se queda colgado (C4).
#[tokio::test]
async fn serve_text_returns_when_the_shutdown_is_asked_while_waiting_for_a_line() {
    let (feed, rx) = std::sync::mpsc::channel::<Vec<u8>>();
    let (tx, _rx) = mpsc::channel::<Request>(QUEUE_CAP);
    let shutdown = CancellationToken::new();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let ask = shutdown.clone();
    let canceller = async move {
        tokio::task::yield_now().await;
        ask.cancel();
    };
    let serve = tokio::time::timeout(
        Duration::from_secs(10),
        serve_text(
            io::BufReader::new(BlockingInput(rx)),
            &mut out,
            &mut err,
            &tx,
            &shutdown,
        ),
    );
    let (result, ()) = tokio::join!(serve, canceller);
    // Se suelta el emisor antes de mirar el resultado: el hilo de lectura termina y el runtime cierra.
    drop(feed);
    result
        .expect("serve_text no vuelve tras pedir el cierre")
        .expect("cerrar no es un error");
    assert!(out.is_empty() && err.is_empty());
}

// ---- RF-05 + RF-08.3: lo crítico se deniega y queda en el registro ----

/// Un programa que no está en ninguna lista: pide aprobación (`Confirm`) en Linux y en Windows. Con
/// `rm x` no vale: en Windows la ruta relativa de los dobles da `Deny("ruta prohibida")`, que no pasa por
/// la aprobación.
const UNVERIFIED: &str = "frobnicate --now";

#[tokio::test(start_paused = true)]
async fn a_critical_action_asked_by_the_model_is_denied_without_running_and_is_logged() {
    let runner = FakeRunner::default();
    let approvals = Approvals::rejecting();
    let watcher = approvals.watch();
    let (e, calls) = env(vec![Fake::new(
        ProviderKind::AiStudio,
        false,
        vec![
            run_command_reply(ProviderKind::AiStudio, UNVERIFIED),
            text_reply(ProviderKind::AiStudio, "Entendido, no la borro"),
        ],
    )]);
    let tools = Tools::new(approvals, runner.clone());
    let start = Instant::now();
    let got = serve_with_worker(&e, &tools, "borra x\n").await;
    got.result.expect("el turno termina");

    assert_eq!(got.out, "Entendido, no la borro\n");
    assert!(
        runner.calls().is_empty(),
        "no se lanzó nada: {:?}",
        runner.argvs()
    );
    assert_eq!(
        calls[0].load(Ordering::SeqCst),
        2,
        "la acción y la respuesta"
    );
    // Sin avanzar el tiempo: no se esperó al plazo de una aprobación.
    assert!(
        start.elapsed() < Duration::from_secs(1),
        "{:?}",
        start.elapsed()
    );
    assert!(
        !watcher.has_changed().expect("watch vivo"),
        "nada publicado"
    );

    let rows = action_rows(&e.path);
    assert_eq!(rows.len(), 1, "{rows:?}");
    let (tool, risk, approval, outcome) = &rows[0];
    assert_eq!(tool, "run_command");
    assert!(risk.starts_with("Confirm"), "pedía aprobación: {risk}");
    assert_eq!(approval, "rechazada");
    assert_eq!(outcome, "no_ejecutada");
}

#[tokio::test(start_paused = true)]
async fn a_read_only_command_still_runs_in_text_mode() {
    let runner = FakeRunner::new(vec![FakeRunner::ok("a b\n")]);
    let (e, _calls) = env(vec![Fake::new(
        ProviderKind::AiStudio,
        false,
        vec![
            run_command_reply(
                ProviderKind::AiStudio,
                if cfg!(windows) { "dir" } else { "ls" },
            ),
            text_reply(ProviderKind::AiStudio, "hecho"),
        ],
    )]);
    let tools = Tools::new(Approvals::rejecting(), runner.clone());
    let got = serve_with_worker(&e, &tools, "lista\n").await;
    got.result.expect("turno");
    assert_eq!(got.out, "hecho\n");
    assert_eq!(runner.calls().len(), 1, "lo de solo lectura no pregunta");
    let rows = action_rows(&e.path);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].2, "no_requerida");
    assert_eq!(rows[0].3, "ok");
}

// ---- RF-01: respaldo entre proveedores a través de run_worker (CC-03.3) ----

#[tokio::test(start_paused = true)]
async fn the_second_provider_answers_when_the_first_is_limited_or_out_of_quota() {
    for error in [
        ProviderError::RateLimited { retry_after: None },
        ProviderError::QuotaExhausted,
    ] {
        let (e, calls) = env(vec![
            Fake::new(ProviderKind::AiStudio, false, vec![Err(error.clone())]),
            Fake::new(
                ProviderKind::Groq,
                false,
                vec![
                    text_reply(ProviderKind::Groq, "desde Groq"),
                    text_reply(ProviderKind::Groq, "otra vez Groq"),
                ],
            ),
        ]);
        let tools = Tools::new(Approvals::rejecting(), FakeRunner::default());
        let got = serve_with_worker(&e, &tools, "uno\ndos\n").await;
        got.result.expect("turnos");
        assert_eq!(got.out, "desde Groq\notra vez Groq\n", "{error:?}");
        assert!(got.err.is_empty(), "{error:?}: {}", got.err);
        assert_eq!(
            calls[0].load(Ordering::SeqCst),
            1,
            "{error:?}: el primero, en enfriamiento"
        );
        assert_eq!(calls[1].load(Ordering::SeqCst), 2, "{error:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn when_every_provider_fails_the_turn_reports_it_and_the_loop_goes_on() {
    let (e, _calls) = env(vec![
        Fake::new(
            ProviderKind::AiStudio,
            false,
            vec![
                Err(ProviderError::QuotaExhausted),
                text_reply(ProviderKind::AiStudio, "no debe salir"),
            ],
        ),
        Fake::new(
            ProviderKind::Groq,
            false,
            vec![Err(ProviderError::QuotaExhausted)],
        ),
    ]);
    let tools = Tools::new(Approvals::rejecting(), FakeRunner::default());
    let got = serve_with_worker(&e, &tools, "hola\n").await;
    got.result.expect("el bucle sigue y termina en el EOF");
    assert!(got.out.is_empty(), "{}", got.out);
    assert!(
        !got.err.trim().is_empty(),
        "el usuario debe saber que no hubo respuesta"
    );
}

// ---- C8: no correr como administrador ----

#[test]
fn an_elevated_process_does_not_start() {
    let err = refuse_elevated(Ok(true)).expect_err("elevado");
    assert!(matches!(err, StartError::Elevated), "{err:?}");
    assert_eq!(err.to_string(), "Dayana no se ejecuta como administrador.");
    assert_eq!(err.exit_code(), START_FAILED);
}

#[test]
fn an_unreadable_token_does_not_start_either() {
    let denied = io::Error::from(io::ErrorKind::PermissionDenied);
    let err = refuse_elevated(Err(denied)).expect_err("fallo cerrado");
    assert_eq!(err.exit_code(), START_FAILED);
    assert!(!err.to_string().is_empty());
}

#[test]
fn a_normal_process_starts() {
    refuse_elevated(Ok(false)).expect("no elevado");
}

// ---- D-95: la ACL de lo que se carga o guarda se comprueba al arrancar ----

struct Layout {
    _tmp: tempfile::TempDir,
    exe_dir: PathBuf,
    paths: Paths,
}

fn layout(with_db: bool, with_secrets: bool, with_config: bool) -> Layout {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    let exe_dir = root.join("bin");
    let (roaming, local) = (root.join("Roaming"), root.join("Local"));
    let paths = Paths::resolve_windows(&root.join("Perfil"), &roaming, &local);
    for dir in [&exe_dir, &paths.config_dir, &paths.data_dir] {
        std::fs::create_dir_all(dir).expect("mkdir");
    }
    if with_db {
        std::fs::write(&paths.db_file, b"x").expect("db");
    }
    if with_secrets {
        std::fs::write(&paths.secrets_file, b"x").expect("secretos");
    }
    if with_config {
        std::fs::write(&paths.config_file, b"x").expect("configuración");
    }
    Layout {
        _tmp: tmp,
        exe_dir,
        paths,
    }
}

type Seen = Arc<Mutex<Vec<PathBuf>>>;
type Check = Box<dyn Fn(&Path) -> io::Result<()>>;

/// Un comprobador que anota lo que mira y falla en `bad`, si hay.
fn recorder(bad: Option<PathBuf>) -> (Seen, Check) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&seen);
    let check = move |p: &Path| {
        log.lock().expect("registro").push(p.to_path_buf());
        if bad.as_deref() == Some(p) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Users puede escribir",
            ));
        }
        Ok(())
    };
    (seen, Box::new(check))
}

#[test]
fn startup_checks_the_exe_folder_the_two_data_folders_and_the_existing_files_in_order() {
    let l = layout(true, true, true);
    let (seen, check) = recorder(None);
    check_startup_acls(&l.exe_dir, &l.paths, check).expect("todo seguro");
    assert_eq!(
        *seen.lock().expect("registro"),
        [
            l.exe_dir.clone(),
            l.paths.data_dir.clone(),
            l.paths.config_dir.clone(),
            l.paths.db_file.clone(),
            l.paths.secrets_file.clone(),
            l.paths.config_file.clone(),
        ]
    );
}

#[test]
fn startup_skips_the_files_that_do_not_exist_yet() {
    for (db, secrets, config, want) in [
        (false, false, false, 3),
        (true, false, false, 4),
        (false, true, false, 4),
        (false, false, true, 4),
        (true, false, true, 5),
    ] {
        let l = layout(db, secrets, config);
        let (seen, check) = recorder(None);
        check_startup_acls(&l.exe_dir, &l.paths, check).expect("seguro");
        assert_eq!(
            seen.lock().expect("registro").len(),
            want,
            "db={db} secrets={secrets} config={config}"
        );
    }
}

#[test]
fn an_unsafe_path_stops_the_start_names_the_path_and_stops_checking() {
    let l = layout(true, true, true);
    // Cada una de las seis, por separado: ninguna se puede saltar.
    let targets = [
        (l.exe_dir.clone(), 1),
        (l.paths.data_dir.clone(), 2),
        (l.paths.config_dir.clone(), 3),
        (l.paths.db_file.clone(), 4),
        (l.paths.secrets_file.clone(), 5),
        (l.paths.config_file.clone(), 6),
    ];
    for (bad, looked_at) in targets {
        let (seen, check) = recorder(Some(bad.clone()));
        let err = check_startup_acls(&l.exe_dir, &l.paths, check).expect_err("insegura");
        match &err {
            StartError::InsecureAcl { path, source } => {
                assert_eq!(path, &bad);
                assert_eq!(source.kind(), io::ErrorKind::PermissionDenied);
            }
            other => panic!("{bad:?}: error inesperado {other:?}"),
        }
        assert_eq!(err.exit_code(), START_FAILED);
        let shown = err.to_string();
        assert!(shown.contains(&bad.display().to_string()), "{shown}");
        assert_eq!(
            seen.lock().expect("registro").len(),
            looked_at,
            "tras el primer fallo no se sigue: {bad:?}"
        );
    }
}

#[test]
fn a_check_that_cannot_be_done_also_stops_the_start() {
    // Fallo cerrado: no poder leer la ACL (otro error de E/S) tampoco deja arrancar.
    let l = layout(true, true, true);
    let err = check_startup_acls(&l.exe_dir, &l.paths, |_| {
        Err(io::Error::other("GetSecurityInfo falló"))
    })
    .expect_err("no se pudo comprobar");
    assert!(matches!(err, StartError::InsecureAcl { .. }), "{err:?}");
}

// ---- el orden del arranque de Windows (solo texto: corre en Linux y en Wine) ----

/// `main_windows.rs` solo se compila en Windows, pero su orden de arranque es de seguridad (M3, C8,
/// D-95): se fija leyendo el código de producción (hasta `#[cfg(test)]`, si lo hubiera). `main` llama
/// a `prepare` (carpetas conocidas, carpetas privadas y D-95) antes de iniciar el registro, así que el
/// orden total es: DLL, token, [`prepare`: `known_folder`, D-95], registro.
#[test]
fn the_windows_start_runs_its_security_steps_in_order() {
    let source = include_str!("../../src/main_windows.rs");
    let production = source
        .split(concat!("#[cfg", "(test)]"))
        .next()
        .expect("split da al menos un trozo");
    let at = |text: &str, needle: &str| {
        text.find(needle)
            .unwrap_or_else(|| panic!("falta `{needle}` en main_windows.rs"))
    };
    let main_start = at(production, concat!("fn ", "main()"));
    let prepare_start = at(production, concat!("fn ", "prepare()"));
    assert!(main_start < prepare_start, "main va antes que prepare");
    let main_body = &production[main_start..prepare_start];
    let prepare_body = &production[prepare_start..];
    let main_order = [
        at(main_body, concat!("harden_dll_", "search(")),
        at(main_body, concat!("refuse_", "elevated(")),
        at(main_body, concat!("prepare", "()")),
        at(main_body, concat!("init_", "logging(")),
    ];
    assert!(
        main_order.windows(2).all(|w| w[0] < w[1]),
        "main: harden_dll_search < refuse_elevated < prepare < init_logging: {main_order:?}"
    );
    let prepare_order = [
        at(prepare_body, concat!("known_", "folder(")),
        at(prepare_body, concat!("create_private_", "dir(")),
        at(prepare_body, concat!("check_startup_", "acls(")),
        at(prepare_body, concat!("load_", "degraded(")),
    ];
    assert!(
        prepare_order.windows(2).all(|w| w[0] < w[1]),
        "prepare: known_folder < create_private_dir < check_startup_acls < load_degraded: {prepare_order:?}"
    );
    // Lo primero de `main`: la primera sentencia es el endurecimiento de DLL.
    let first = main_body
        .lines()
        .skip(1)
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with("//"))
        .expect("`main` tiene cuerpo");
    assert!(
        first.contains(concat!("harden_dll_", "search(")),
        "la primera sentencia de `main` debe ser harden_dll_search: {first}"
    );
}

/// Sin `.with_alerts(..)` la captura de pantalla de Windows no se hace nunca («no puedo avisarte», D-13):
/// el ejecutor de producción lo lleva entre `with_os` y `with_elevator`. Mismo método que la prueba de
/// arriba: solo producción y cadenas partidas con `concat!`, para que la prueba no se case a sí misma.
#[test]
fn the_windows_executor_is_built_with_its_alerts_store() {
    let source = include_str!("../../src/main_windows.rs");
    let production = source
        .split(concat!("#[cfg", "(test)]"))
        .next()
        .expect("split da al menos un trozo");
    let at = |needle: &str| {
        production
            .find(needle)
            .unwrap_or_else(|| panic!("falta `{needle}` en main_windows.rs"))
    };
    let (os, alerts, elevator) = (
        at(concat!(".with_", "os(")),
        at(concat!(".with_", "alerts(")),
        at(concat!(".with_", "elevator(")),
    );
    assert!(os < alerts && alerts < elevator, "{os} {alerts} {elevator}");
}
