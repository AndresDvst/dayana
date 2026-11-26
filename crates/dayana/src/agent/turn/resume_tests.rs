//! PN2a: tests de integración de retomar sesión (ADR-59 de PN.5, RF-01, RF-05).
//! Dentro del crate porque `SessionId` es `pub(crate)` y `Input.resume` lo necesita.
//! Doble de `Provider` mínimo, BD temporal y tiempo pausado; sin red ni D-Bus.

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use serde_json::json;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::agent::session::Session;
use crate::agent::turn::{Input, ResumeInput};
use crate::agent::{Channel, Conversation, Native, Part, Role, SessionId, ToolCtx, TurnError};
use crate::daemon::TurnState;
use crate::exec::{CmdOutput, CmdSpec, CommandRunner, Executor};
use crate::policy::approval::Approvals;
use crate::policy::caller::SudoSlot;
use crate::providers::{AssistantTurn, Provider, ProviderError, Router, Stop};
use dayana_common::config::{ProviderConfig, ProviderKind};
use dayana_common::db::Db;

const KIND: ProviderKind = ProviderKind::AiStudio;
const NOW: &str = "2026-11-04T10:00:00Z";

/// Si el bucle llegara a lanzar algo, la prueba falla aquí (los tests de retomar no ejecutan
/// herramientas: el asistente responde con texto o la sesión está cortada).
struct NoRunner;

impl CommandRunner for NoRunner {
    async fn run(&self, _spec: CmdSpec, _cancel: &CancellationToken) -> CmdOutput {
        panic!("no debía ejecutarse nada");
    }
}

type Reply = Result<AssistantTurn, ProviderError>;

fn native() -> Native {
    Native {
        provider: KIND,
        model: format!("{}-model", KIND.name()),
        raw: json!({"role": "assistant", "content": "x"}),
    }
}

fn text_reply(t: &str) -> Reply {
    AssistantTurn::new(vec![Part::Text(t.into())], native(), Stop::EndTurn)
}

fn tool_call(id: &str) -> Part {
    Part::ToolCall {
        call_id: id.into(),
        name: "run_command".into(),
        args: json!({"command": "echo hola", "why": "prueba"}),
    }
}

/// Doble mínimo de `Provider`: devuelve las respuestas programadas en orden; si la cola se
/// agota, `Transient("cola vacía")`.
struct FakeProvider {
    kind: ProviderKind,
    model: String,
    replies: Mutex<VecDeque<Reply>>,
}

impl FakeProvider {
    fn new(replies: Vec<Reply>) -> FakeProvider {
        FakeProvider {
            kind: KIND,
            model: format!("{}-model", KIND.name()),
            replies: Mutex::new(replies.into()),
        }
    }
}

impl Provider for FakeProvider {
    fn kind(&self) -> ProviderKind {
        self.kind
    }
    fn model(&self) -> &str {
        &self.model
    }
    fn supports_images(&self) -> bool {
        false
    }
    fn complete<'a>(
        &'a self,
        _session: &'a Session,
        _cancel: &'a CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Reply> + Send + 'a>> {
        Box::pin(async {
            self.replies
                .lock()
                .expect("replies")
                .pop_front()
                .unwrap_or_else(|| Err(ProviderError::Transient("cola vacía".into())))
        })
    }
}

struct Env {
    _dir: tempfile::TempDir,
    db_path: std::path::PathBuf,
    db: Db,
    router: Router,
    conv: Conversation,
    executor: Executor<NoRunner>,
    approvals: Arc<Approvals>,
    sudo: SudoSlot,
    state: watch::Sender<TurnState>,
    home: tempfile::TempDir,
    config_dir: std::path::PathBuf,
    data_dir: std::path::PathBuf,
}

fn env(replies: Vec<Reply>) -> Env {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("dayana.db");
    let db = Db::open(&db_path).expect("BD");
    let cfg = ProviderConfig {
        kind: KIND,
        model: format!("{}-model", KIND.name()),
        images: false,
        project: None,
        location: None,
    };
    let fake = FakeProvider::new(replies);
    let router = Router::new(vec![(cfg, Ok(Box::new(fake) as Box<dyn Provider>))]);
    let approvals = Approvals::new();
    let sudo = SudoSlot::new(Arc::clone(&approvals));
    let home = tempfile::tempdir().expect("home");
    let state = watch::channel(TurnState::Thinking).0;
    Env {
        _dir: dir,
        db_path,
        db,
        router,
        conv: Conversation::new(),
        executor: Executor::new(NoRunner),
        approvals,
        sudo,
        state,
        config_dir: home.path().join(".config/dayana"),
        data_dir: home.path().join(".local/share/dayana"),
        home,
    }
}

impl Env {
    async fn send(
        &mut self,
        text: &str,
        new_session: bool,
        resume: Option<i64>,
    ) -> Result<String, TurnError> {
        // Se construye aquí (no con `self.tools()`) para que cada campo se preste por separado
        // y `self.conv` pueda prestarse mutable después (NLL lo permite entre campos distintos).
        let tools = ToolCtx {
            executor: &self.executor,
            approvals: &self.approvals,
            sudo: &self.sudo,
            daemon_exe: std::path::Path::new("/nonexistent/bin/dayana"),
            home: self.home.path(),
            config_dir: &self.config_dir,
            data_dir: &self.data_dir,
            uid: 1000,
            daemon_pid: 1,
            state: &self.state,
            apps_off: dayana_common::config::AppsOff::default(),
        };
        let cancel = CancellationToken::new();
        let resume = resume.map(|id| ResumeInput::Id(SessionId(id)));
        let input = Input {
            text,
            new_session,
            resume,
            attachment: None,
        };
        self.conv
            .send(&self.db, &self.router, &tools, input, NOW, &cancel)
            .await
    }

    async fn send_ok(&mut self, text: &str) -> String {
        self.send(text, false, None).await.expect("turno")
    }

    fn current_id(&self) -> i64 {
        self.conv.current().expect("sesión").id().get()
    }

    fn db_path(&self) -> &std::path::Path {
        &self.db_path
    }
}

/// Crea una sesión de texto con un `user` y un `assistant` (texto). Devuelve su id.
async fn simple_session(env: &mut Env) -> i64 {
    let _ = env.send_ok("hola").await;
    env.current_id()
}

// ---- Tests ----

/// Retomar la misma sesión que ya está en memoria: sigue con ella, ahora tainted. No crea
/// una sesión nueva.
#[tokio::test(start_paused = true)]
async fn resume_continues_the_same_session_in_memory() {
    let mut e = env(vec![text_reply("hola"), text_reply("retomado")]);
    let id = simple_session(&mut e).await;
    let reply = e.send("¿qué tal?", false, Some(id)).await.expect("retomar");
    assert_eq!(reply, "retomado");
    assert_eq!(e.current_id(), id, "sigue siendo la misma sesión");
}

/// Retomar sin sesión en memoria (la primera vez): carga la sesión vieja de la BD. Sin el
/// brazo `slot.is_none()` de `Conversation::run`, `slot =>` crearía una nueva y el retomar
/// se perdería.
#[tokio::test(start_paused = true)]
async fn resume_loads_a_session_with_no_current_in_memory() {
    let mut e = env(vec![text_reply("retomado")]);
    // Crea la sesión directamente en la BD (sin pasar por `conv`).
    let mut s = Session::new(
        &e.db,
        Channel::Text,
        "Eres Dayana.".into(),
        Arc::from([]),
        NOW,
        None,
    )
    .expect("sesión");
    s.push(
        &e.db,
        Role::User,
        vec![Part::Text("hola".into())],
        None,
        NOW,
    )
    .expect("user");
    s.push(
        &e.db,
        Role::Assistant,
        vec![Part::Text("hola de vuelta".into())],
        None,
        NOW,
    )
    .expect("assistant");
    let id = s.id().get();

    // `conv` no tiene sesión en memoria (es la primera vez). Retoma `id`.
    let reply = e.send("¿qué tal?", false, Some(id)).await.expect("retomar");
    assert_eq!(reply, "retomado");
    assert_eq!(e.current_id(), id, "se cargó la vieja, no una nueva");
}

/// Retomar una sesión cortada: el turno del asistente con llamadas sin respuesta se cierra con
/// `cancelado` y `[respuesta cancelada]`. La nueva petición no reejecuta las llamadas viejas:
/// el historial enviado al proveedor lleva el `cancelado`, no la llamada sin resultado.
#[tokio::test(start_paused = true)]
async fn resume_closes_a_cut_session_and_does_not_re_execute_old_calls() {
    let mut e = env(vec![text_reply("retomado")]);
    // Crea la sesión cortada directamente (sin pasar por el proveedor, para que `NoRunner`
    // no se llame con la herramienta vieja).
    let mut s = Session::new(
        &e.db,
        Channel::Text,
        "Eres Dayana.".into(),
        Arc::from([]),
        NOW,
        None,
    )
    .expect("sesión");
    s.push(
        &e.db,
        Role::User,
        vec![Part::Text("haz algo".into())],
        None,
        NOW,
    )
    .expect("user");
    s.push(&e.db, Role::Assistant, vec![tool_call("c1")], None, NOW)
        .expect("assistant");
    // c1 sin respuesta → sesión cortada.
    let id = s.id().get();

    // `conv` no tiene sesión en memoria (primera vez). Retoma: cierra el corte y envía.
    let reply = e.send("continúa", false, Some(id)).await.expect("retomar");
    assert_eq!(reply, "retomado");

    // Verifica en la BD: 2 viejos + cancelado(c1) + [respuesta cancelada] + user + assistant.
    let conn = rusqlite::Connection::open(e.db_path()).expect("leer");
    let rows: Vec<(i64, String, String)> = conn
        .prepare("SELECT seq, role, parts_json FROM turns WHERE session_id = ?1 ORDER BY seq")
        .expect("prep")
        .query_map([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .expect("q")
        .collect::<Result<_, _>>()
        .expect("filas");
    assert_eq!(rows.len(), 6, "se cierra el cortado y se añaden los nuevos");
    let roles: Vec<&str> = rows.iter().map(|r| r.1.as_str()).collect();
    assert_eq!(
        roles,
        [
            "user",
            "assistant",
            "tool",
            "assistant",
            "user",
            "assistant"
        ],
        "el cierre va antes del nuevo user"
    );
    let cancel: Vec<Part> = serde_json::from_str(&rows[2].2).expect("json");
    assert_eq!(
        cancel,
        vec![Part::ToolResult {
            call_id: "c1".into(),
            content: "cancelado".into(),
            is_error: true,
        }]
    );
    let marker: Vec<Part> = serde_json::from_str(&rows[3].2).expect("json");
    assert_eq!(marker, vec![Part::Text("[respuesta cancelada]".into())]);
}

/// La nota `RESUME_OPEN` va delante del primer `user` tras retomar (cuando no se compacta).
#[tokio::test(start_paused = true)]
async fn resume_note_prepends_resume_open_before_the_user_text() {
    let mut e = env(vec![text_reply("hola"), text_reply("retomado")]);
    let id = simple_session(&mut e).await;

    let _ = e.send("¿qué tal?", false, Some(id)).await.expect("retomar");
    let conn = rusqlite::Connection::open(e.db_path()).expect("leer");
    let user_parts: Vec<Part> = conn
        .query_row(
            "SELECT parts_json FROM turns WHERE session_id = ?1 AND role = 'user' ORDER BY seq DESC LIMIT 1",
            [id],
            |r| {
                let json: String = r.get(0)?;
                Ok(serde_json::from_str::<Vec<Part>>(&json).expect("json"))
            },
        )
        .expect("fila");
    assert_eq!(user_parts.len(), 2, "nota RESUME_OPEN + texto del usuario");
    match &user_parts[0] {
        Part::Text(t) => assert!(
            t.starts_with(RESUME_OPEN_START),
            "la primera parte es la nota RESUME_OPEN: {t}"
        ),
        other => panic!("se esperaba Text, salió {other:?}"),
    }
    assert_eq!(user_parts[1], Part::Text("¿qué tal?".into()));
}

/// `new_session = true` ignora `resume` y empieza una sesión nueva.
#[tokio::test(start_paused = true)]
async fn new_session_with_resume_starts_fresh() {
    let mut e = env(vec![text_reply("hola"), text_reply("nueva")]);
    let id = simple_session(&mut e).await;

    let reply = e
        .send("empezar de nuevo", true, Some(id))
        .await
        .expect("turno");
    assert_eq!(reply, "nueva");
    let new_id = e.current_id();
    assert_ne!(new_id, id, "se creó una sesión nueva, no se retomó");
}

/// Retomar una sesión que no existe falla con un error (no crea una sesión nueva en silencio).
#[tokio::test(start_paused = true)]
async fn resume_a_nonexistent_session_fails() {
    let mut e = env(vec![]);
    let err = e.send("continúa", false, Some(999_999)).await;
    assert!(err.is_err(), "retomar una sesión que no existe debe fallar");
}

const RESUME_OPEN_START: &str = "[Conversación retomada el";
