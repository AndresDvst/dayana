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
use crate::agent::turn::Input;
use crate::agent::{Channel, Conversation, Native, Part, Role, SessionId, ToolCtx, TurnError};
use crate::daemon::TurnState;
use crate::exec::{CmdOutput, CmdSpec, CommandRunner, Executor};
use crate::policy::approval::{ApprovalView, Approvals, ApprovedBy};
use crate::policy::caller::SudoSlot;
use crate::providers::{AssistantTurn, Provider, ProviderError, Router, Stop};
use crate::tools::ToolSpec;
use dayana_common::SUMMARY_OPEN;
use dayana_common::config::{App, AppsOff, ProviderConfig, ProviderKind};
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

pub(super) type Reply = Result<AssistantTurn, ProviderError>;

fn native() -> Native {
    Native {
        provider: KIND,
        model: format!("{}-model", KIND.name()),
        raw: json!({"role": "assistant", "content": "x"}),
    }
}

pub(super) fn text_reply(t: &str) -> Reply {
    AssistantTurn::new(vec![Part::Text(t.into())], native(), Stop::EndTurn)
}

/// Respuesta del modelo que pide herramientas (`Stop::ToolUse`).
pub(super) fn calls_reply(parts: Vec<Part>) -> Reply {
    AssistantTurn::new(parts, native(), Stop::ToolUse)
}

fn tool_call(id: &str) -> Part {
    Part::ToolCall {
        call_id: id.into(),
        name: "run_command".into(),
        args: json!({"command": "echo hola", "why": "prueba"}),
    }
}

pub(super) fn open_url_call(id: &str) -> Part {
    Part::ToolCall {
        call_id: id.into(),
        name: "desktop".into(),
        args: json!({"action": "open_url", "url": "https://example.com"}),
    }
}

pub(super) fn notes_add_call(id: &str) -> Part {
    Part::ToolCall {
        call_id: id.into(),
        name: "notes".into(),
        args: json!({"action": "add", "title": "t", "body": "b"}),
    }
}

fn spec(name: &str) -> ToolSpec {
    ToolSpec {
        name: name.into(),
        description: format!("herramienta {name}"),
        parameters: json!({"type": "object", "properties": {}}),
    }
}

/// Doble mínimo de `Provider`: devuelve las respuestas programadas en orden; si la cola se
/// agota, `Transient("cola vacía")`.
pub(super) struct FakeProvider {
    kind: ProviderKind,
    model: String,
    replies: Mutex<VecDeque<Reply>>,
}

impl FakeProvider {
    pub(super) fn new(replies: Vec<Reply>) -> FakeProvider {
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
    apps_off: AppsOff,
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
        apps_off: AppsOff::default(),
    }
}

impl Env {
    async fn send(
        &mut self,
        text: &str,
        new_session: bool,
        resume: Option<i64>,
    ) -> Result<String, TurnError> {
        self.send_at(text, new_session, resume, NOW).await
    }

    async fn send_at(
        &mut self,
        text: &str,
        new_session: bool,
        resume: Option<i64>,
        now: &str,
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
            apps_off: self.apps_off,
        };
        let cancel = CancellationToken::new();
        // El camino de producción (`daemon.rs`) trae la sesión ya cargada; aquí la cargamos igual
        // con `Session::load` antes de construir el `Input`, como hace `resolve_resume`.
        let resume = match resume {
            Some(id) => Some(Session::load(&self.db, SessionId(id))?),
            None => None,
        };
        let input = Input {
            text,
            new_session,
            resume,
            attachment: None,
        };
        self.conv
            .send(&self.db, &self.router, &tools, input, now, &cancel)
            .await
    }

    async fn send_ok(&mut self, text: &str) -> String {
        self.send(text, false, None).await.expect("turno")
    }

    /// Como `send`, rechazando en la ventana lo que pida aprobación (y comprobando que se publica
    /// `TurnState::Approval` mientras espera). Si el bucle no pregunta, `NoRunner` falla o la fila
    /// de `actions` sale «no_requerida».
    async fn send_rejecting(&mut self, text: &str, resume: Option<i64>) -> String {
        let approvals = Arc::clone(&self.approvals);
        let state = self.state.clone();
        let pump = reject_pending(&approvals, &state);
        tokio::pin!(pump);
        let send = self.send(text, false, resume);
        tokio::pin!(send);
        tokio::select! {
            res = &mut send => res.expect("turno"),
            () = &mut pump => unreachable!("el bombeo de rechazos no termina"),
        }
    }

    fn current_id(&self) -> i64 {
        self.conv.current().expect("sesión").id().get()
    }

    /// (herramienta, aprobación, resultado) de cada acción registrada, por orden.
    fn actions(&self) -> Vec<(String, String, String)> {
        let conn = rusqlite::Connection::open(&self.db_path).expect("abrir");
        let mut st = conn
            .prepare("SELECT tool, approval, outcome FROM actions ORDER BY id")
            .expect("preparar");
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .expect("consulta")
            .collect::<Result<_, _>>()
            .expect("filas")
    }

    /// Texto del último resultado de herramienta de la sesión.
    fn last_tool_result(&self, session: i64) -> String {
        let conn = rusqlite::Connection::open(&self.db_path).expect("abrir");
        let json: String = conn
            .query_row(
                "SELECT parts_json FROM turns WHERE session_id = ?1 AND role = 'tool' \
                 ORDER BY seq DESC LIMIT 1",
                [session],
                |r| r.get(0),
            )
            .expect("fila tool");
        let parts: Vec<Part> = serde_json::from_str(&json).expect("json");
        parts
            .into_iter()
            .find_map(|p| match p {
                Part::ToolResult { content, .. } => Some(content),
                _ => None,
            })
            .expect("resultado")
    }

    fn db_path(&self) -> &std::path::Path {
        &self.db_path
    }
}

/// Rechaza cada aprobación pendiente que aparezca y comprueba que mientras tanto se publicó
/// `TurnState::Approval`. No termina por sí solo: lo corta quien lo acompaña con `select!`.
pub(super) async fn reject_pending(approvals: &Approvals, state: &watch::Sender<TurnState>) {
    let mut w = approvals.watch();
    loop {
        let seen = w
            .wait_for(Option::is_some)
            .await
            .expect("watch de aprobaciones");
        assert_eq!(
            *state.borrow(),
            TurnState::Approval,
            "mientras se espera la decisión se publica `Approval`"
        );
        let view: ApprovalView = (*seen).clone().expect("hay una pendiente");
        drop(seen);
        assert!(approvals.answer(view.id, ApprovedBy::Window, false));
    }
}

/// Crea una sesión de texto con un `user` y un `assistant` (texto). Devuelve su id.
async fn simple_session(env: &mut Env) -> i64 {
    let _ = env.send_ok("hola").await;
    env.current_id()
}

/// Crea directamente en la BD una sesión terminada (user + assistant texto), con las herramientas
/// congeladas que se le den. No pasa por `conv`: sirve para retomarla desde cero o desde otra.
fn seed_session(e: &Env, tools: Vec<ToolSpec>) -> i64 {
    seed_session_at(e, tools, NOW)
}

/// Como `seed_session`, con otra fecha de inicio (para la rotación diaria).
fn seed_session_at(e: &Env, tools: Vec<ToolSpec>, started_at: &str) -> i64 {
    let mut s = Session::new(
        &e.db,
        Channel::Text,
        "Eres Dayana.".into(),
        Arc::from(tools),
        started_at,
        None,
    )
    .expect("sesión");
    s.push(
        &e.db,
        Role::User,
        vec![Part::Text("hola".into())],
        None,
        started_at,
    )
    .expect("user");
    s.push(
        &e.db,
        Role::Assistant,
        vec![Part::Text("hola de vuelta".into())],
        None,
        started_at,
    )
    .expect("assistant");
    s.id().get()
}

/// Partes del último turno `user` de la sesión.
fn last_user_parts(e: &Env, session: i64) -> Vec<Part> {
    let conn = rusqlite::Connection::open(&e.db_path).expect("abrir");
    let json: String = conn
        .query_row(
            "SELECT parts_json FROM turns WHERE session_id = ?1 AND role = 'user' \
             ORDER BY seq DESC LIMIT 1",
            [session],
            |r| r.get(0),
        )
        .expect("turno user");
    serde_json::from_str(&json).expect("json")
}

// ---- Tests ----

/// Retomar la misma sesión que ya está en memoria la recarga de la BD y sigue con ella, ahora
/// tainted. No crea una sesión nueva. El camino es uno solo: `Session::load`.
#[tokio::test(start_paused = true)]
async fn resume_continues_the_same_session_in_memory() {
    let mut e = env(vec![text_reply("hola"), text_reply("retomado")]);
    let id = simple_session(&mut e).await;
    let reply = e.send("¿qué tal?", false, Some(id)).await.expect("retomar");
    assert_eq!(reply, "retomado");
    assert_eq!(e.current_id(), id, "sigue siendo la misma sesión");
}

/// Retomar sin sesión en memoria (la primera vez): carga la sesión vieja de la BD. Sin el
/// brazo de `Conversation::run` que adopta la sesión cargada, `slot =>` crearía una nueva y el
/// retomar se perdería.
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
    s.push(
        &e.db,
        Role::Assistant,
        vec![tool_call("c1"), tool_call("c2")],
        None,
        NOW,
    )
    .expect("assistant");
    // c1 y c2 sin respuesta → sesión cortada.
    let id = s.id().get();

    // `conv` no tiene sesión en memoria (primera vez). Retoma: cierra el corte y envía.
    let reply = e.send("continúa", false, Some(id)).await.expect("retomar");
    assert_eq!(reply, "retomado");

    // Verifica en la BD: 2 viejos + cancelado(c1) + cancelado(c2) + [respuesta cancelada] +
    // user + assistant.
    let conn = rusqlite::Connection::open(e.db_path()).expect("leer");
    let rows: Vec<(i64, String, String)> = conn
        .prepare("SELECT seq, role, parts_json FROM turns WHERE session_id = ?1 ORDER BY seq")
        .expect("prep")
        .query_map([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .expect("q")
        .collect::<Result<_, _>>()
        .expect("filas");
    assert_eq!(rows.len(), 7, "se cierra el cortado y se añaden los nuevos");
    let roles: Vec<&str> = rows.iter().map(|r| r.1.as_str()).collect();
    assert_eq!(
        roles,
        [
            "user",
            "assistant",
            "tool",
            "tool",
            "assistant",
            "user",
            "assistant"
        ],
        "el cierre va antes del nuevo user"
    );
    for (row, call) in rows[2..4].iter().zip(["c1", "c2"]) {
        let cancel: Vec<Part> = serde_json::from_str(&row.2).expect("json");
        assert_eq!(
            cancel,
            vec![Part::ToolResult {
                call_id: call.into(),
                content: "cancelado".into(),
                is_error: true,
            }]
        );
    }
    let marker: Vec<Part> = serde_json::from_str(&rows[4].2).expect("json");
    assert_eq!(marker, vec![Part::Text("[respuesta cancelada]".into())]);
    // El doble de comandos no recibió nada y no hay acción registrada: las llamadas viejas no
    // se ejecutan nunca (nada de `argv`).
    assert!(
        e.actions().is_empty(),
        "no se ejecuta nada viejo: {:?}",
        e.actions()
    );
}

/// R-108: una llamada destructiva (borrar a la papelera) que quedó sin respuesta en el historial
/// congelado NO se ejecuta al retomar sin una orden nueva. Solo se cierra como cancelada.
#[tokio::test(start_paused = true)]
async fn old_unanswered_delete_is_not_run_without_a_new_order() {
    let mut e = env(vec![text_reply("vale")]);
    let mut s = Session::new(
        &e.db,
        Channel::Text,
        "Eres Dayana.".into(),
        Arc::from([spec("fs")]),
        NOW,
        None,
    )
    .expect("sesión");
    s.push(
        &e.db,
        Role::User,
        vec![Part::Text("borra eso".into())],
        None,
        NOW,
    )
    .expect("user");
    s.push(
        &e.db,
        Role::Assistant,
        vec![Part::ToolCall {
            call_id: "c1".into(),
            name: "fs".into(),
            args: json!({"action": "trash", "path": "/home/prueba/viejo.txt"}),
        }],
        None,
        NOW,
    )
    .expect("assistant");
    let id = s.id().get();

    let reply = e.send("sigue", false, Some(id)).await.expect("retomar");
    assert_eq!(reply, "vale");
    // Ni fila de acción ni ejecución: `NoRunner` habría hecho saltar la prueba.
    assert!(
        e.actions().is_empty(),
        "la llamada destructiva vieja no se ejecuta: {:?}",
        e.actions()
    );
    assert_eq!(
        e.last_tool_result(id),
        "cancelado",
        "se cierra como cancelada, sin ejecutar"
    );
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

/// Retomar una sesión que no existe se rechaza (`Refused`) y no toca la BD: no crea una sesión
/// nueva en silencio ni escribe turnos.
#[tokio::test(start_paused = true)]
async fn resume_a_nonexistent_session_fails() {
    let mut e = env(vec![]);
    let before = counts(e.db_path());
    let err = e
        .send("continúa", false, Some(999_999))
        .await
        .expect_err("retomar una sesión que no existe debe fallar");
    assert!(
        matches!(err, TurnError::Refused(_)),
        "un id inexistente es un rechazo, no un fallo interno: {err:?}"
    );
    assert_eq!(counts(e.db_path()), before, "no se escribió nada");
}

// ---- CRÍTICO (ronda 1): retomar deja la conversación `tainted` (RF-05, ADR-18, ADR-59) ----

/// Retomar una sesión sin historial de resultados también la deja contaminada: el historial está
/// congelado y podría traerlos. `open_url` y `notes add` deben pedir aprobación y no ejecutarse sin
/// ella. Sin `self.tainted = true` al retomar, `NoRunner` se lanzaría (o `notes` escribiría) y la
/// fila saldría «no_requerida».
async fn assert_resume_asks_and_does_not_run(e: &mut Env, resume: i64, expected_current: i64) {
    let reply = e.send_rejecting("abre y apunta", Some(resume)).await;
    assert_eq!(reply, "ok");
    assert_eq!(e.current_id(), expected_current, "retoma esa sesión");
    let actions = e.actions();
    assert_eq!(actions.len(), 2, "se preguntó por las dos: {actions:?}");
    assert_eq!(actions[0].0, "desktop", "{actions:?}");
    assert_eq!(
        actions[0].1, "rechazada",
        "open_url pide aprobación: {actions:?}"
    );
    assert_eq!(actions[0].2, "no_ejecutada", "{actions:?}");
    assert_eq!(actions[1].0, "notes", "{actions:?}");
    assert_eq!(
        actions[1].1, "rechazada",
        "notes add pide aprobación: {actions:?}"
    );
    assert_eq!(actions[1].2, "no_ejecutada", "{actions:?}");
}

/// Cómo retomar: sin nada en memoria (carga la cabeza), sustituyendo otra en memoria, o la misma
/// que ya está en memoria.
#[tokio::test(start_paused = true)]
async fn resumed_session_with_no_current_memory_is_tainted() {
    let mut e = env(vec![
        calls_reply(vec![open_url_call("c1")]),
        calls_reply(vec![notes_add_call("c2")]),
        text_reply("ok"),
    ]);
    let id = seed_session(&e, vec![spec("desktop"), spec("notes")]);
    assert_resume_asks_and_does_not_run(&mut e, id, id).await;
}

#[tokio::test(start_paused = true)]
async fn resumed_session_replacing_another_in_memory_is_tainted() {
    let mut e = env(vec![
        text_reply("hola"),
        calls_reply(vec![open_url_call("c1")]),
        calls_reply(vec![notes_add_call("c2")]),
        text_reply("ok"),
    ]);
    let first = simple_session(&mut e).await;
    let target = seed_session(&e, vec![spec("desktop"), spec("notes")]);
    assert_ne!(first, target);
    assert_resume_asks_and_does_not_run(&mut e, target, target).await;
}

#[tokio::test(start_paused = true)]
async fn resumed_session_already_in_memory_is_tainted() {
    let mut e = env(vec![
        text_reply("hola"),
        calls_reply(vec![open_url_call("c1")]),
        calls_reply(vec![notes_add_call("c2")]),
        text_reply("ok"),
    ]);
    let id = simple_session(&mut e).await;
    assert_resume_asks_and_does_not_run(&mut e, id, id).await;
}

// ---- CRÍTICO (ronda 1): el historial congelado no ejecuta nada raro al retomar ----

/// Una herramienta que estaba en las herramientas congeladas de la sesión pero que hoy ya no
/// existe no se ejecuta: el turno la trata como desconocida.
#[tokio::test(start_paused = true)]
async fn frozen_tool_that_no_longer_exists_is_unknown_tool() {
    let mut e = env(vec![
        calls_reply(vec![Part::ToolCall {
            call_id: "c1".into(),
            name: "viejita".into(),
            args: json!({}),
        }]),
        text_reply("ok"),
    ]);
    let id = seed_session(&e, vec![spec("viejita")]);
    let reply = e
        .send("usa la vieja", false, Some(id))
        .await
        .expect("turno");
    assert_eq!(reply, "ok");
    let result = e.last_tool_result(id);
    assert!(
        result.contains("herramienta desconocida"),
        "una herramienta retirada no se ejecuta: {result}"
    );
    assert!(e.actions().is_empty(), "no se registra ni se ejecuta nada");
}

/// Los argumentos congelados de ayer se revalidan hoy: los que ya no encajan no ejecutan nada.
#[tokio::test(start_paused = true)]
async fn frozen_tool_with_old_args_is_not_executed() {
    let mut e = env(vec![
        calls_reply(vec![Part::ToolCall {
            call_id: "c1".into(),
            name: "run_command".into(),
            // Antes `run_command` no pedía `why`; hoy es obligatorio.
            args: json!({"command": "ls"}),
        }]),
        text_reply("ok"),
    ]);
    let id = seed_session(&e, vec![spec("run_command")]);
    let reply = e.send("lista", false, Some(id)).await.expect("turno");
    assert_eq!(reply, "ok");
    let result = e.last_tool_result(id);
    assert!(
        !result.is_empty() && result != "herramienta desconocida",
        "se rechazó por los argumentos: {result}"
    );
    assert!(
        e.actions().is_empty(),
        "los argumentos viejos no ejecutan nada"
    );
}

/// Una app apagada hoy manda sobre lo congelado: aunque la sesión vieja ofreciera la herramienta,
/// la política de hoy la niega y no se pregunta (la negación gana a cualquier aprobación).
#[tokio::test(start_paused = true)]
async fn app_off_today_in_frozen_tools_is_denied_even_if_approved() {
    let mut e = env(vec![calls_reply(vec![tool_call("c1")]), text_reply("ok")]);
    e.apps_off = AppsOff::default().with(App::Terminal);
    let id = seed_session(&e, vec![spec("run_command")]);
    let reply = e.send("lista", false, Some(id)).await.expect("turno");
    assert_eq!(reply, "ok");
    let result = e.last_tool_result(id);
    assert!(
        result.contains(crate::policy::risk::APP_OFF),
        "la app apagada se niega: {result}"
    );
    let actions = e.actions();
    assert_eq!(actions.len(), 1, "{actions:?}");
    assert_eq!(actions[0].1, "no_requerida", "no se pregunta: {actions:?}");
    assert_eq!(actions[0].2, "no_ejecutada", "{actions:?}");
    assert!(
        e.approvals.watch().borrow().is_none(),
        "nunca hubo una pregunta pendiente"
    );
}

/// (sesiones, turnos) de la BD.
fn counts(path: &std::path::Path) -> (i64, i64) {
    let conn = rusqlite::Connection::open(path).expect("leer");
    let sessions: i64 = conn
        .query_row("SELECT COUNT(*) FROM sessions", [], |r| r.get(0))
        .expect("contar sesiones");
    let turns: i64 = conn
        .query_row("SELECT COUNT(*) FROM turns", [], |r| r.get(0))
        .expect("contar turnos");
    (sessions, turns)
}

const RESUME_OPEN_START: &str = "[Conversación retomada el";

// ---- ALTO (ronda 1): fecha, compactación al retomar e `Internal` ----

/// Sesión larga para forzar la compactación al primer envío: `estimate_session` cuenta los
/// caracteres del texto / 4; 20 000 superan `COMPACT_AT` (4 000) de sobra, y sigue bajo 1 MiB.
fn seed_long_session(e: &Env) -> i64 {
    let mut s = Session::new(
        &e.db,
        Channel::Text,
        "Eres Dayana.".into(),
        Vec::new().into(),
        NOW,
        None,
    )
    .expect("sesión larga");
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
        vec![Part::Text("x".repeat(20_000))],
        None,
        NOW,
    )
    .expect("assistant largo");
    s.id().get()
}

/// (compacted_from, system_prompt) de una sesión.
fn session_row(e: &Env, id: i64) -> (Option<i64>, String) {
    let conn = rusqlite::Connection::open(e.db_path()).expect("abrir");
    conn.query_row(
        "SELECT compacted_from, system_prompt FROM sessions WHERE id = ?1",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .expect("fila de sesión")
}

/// Retomar una sesión de ayer no la rota en el primer envío (compara con `resumed_at`, no con el
/// inicio) y la nota `RESUME_OPEN` lleva la fecha de hoy y la de inicio. Sin `resumed_at` la rama
/// `same_day(started_at)` abriría una sesión nueva.
#[tokio::test(start_paused = true)]
async fn resumed_yesterday_session_does_not_rotate_on_first_send_and_note_has_today() {
    let mut e = env(vec![text_reply("retomado"), text_reply("sigo")]);
    let yesterday = "2026-11-03 10:00";
    let id = seed_session_at(&e, vec![], yesterday);
    let _ = e
        .send_at("¿seguimos?", false, Some(id), NOW)
        .await
        .expect("retomar");
    assert_eq!(e.current_id(), id, "no rota el primer envío tras retomar");
    let parts = last_user_parts(&e, id);
    match &parts[0] {
        Part::Text(t) => {
            assert!(
                t.starts_with("[Conversación retomada el 2026-11-04"),
                "la nota lleva la fecha de hoy: {t}"
            );
            assert!(
                t.contains(yesterday),
                "y la de inicio de la sesión vieja: {t}"
            );
        }
        other => panic!("se esperaba la nota, salió {other:?}"),
    }
    // El mismo día, el envío siguiente tampoco rota: compara con `resumed_at`, no con el inicio
    // (que es de ayer). Sin `resumed_at` se abriría una sesión nueva y se perdería el hilo.
    let _ = e
        .send_at("otra", false, None, NOW)
        .await
        .expect("siguiente");
    assert_eq!(
        e.current_id(),
        id,
        "sigue en la retomada el mismo día de hoy"
    );
}

/// La sesión retomada hoy rota al día siguiente: `same_day(resumed_at)` deja de valer.
#[tokio::test(start_paused = true)]
async fn resumed_session_rotates_the_next_day() {
    let mut e = env(vec![text_reply("hoy"), text_reply("mañana")]);
    let id = seed_session_at(&e, vec![], NOW);
    let _ = e
        .send_at("hoy", false, Some(id), NOW)
        .await
        .expect("retomar hoy");
    assert_eq!(e.current_id(), id);
    let _ = e
        .send_at("mañana", false, None, "2026-11-05T10:00:00Z")
        .await
        .expect("al día siguiente");
    assert_ne!(e.current_id(), id, "al día siguiente se abre otra sesión");
}

/// Si el primer envío tras retomar compacta, la nota de retomar no va: la sesión nueva ya trae el
/// prompt de hoy. El primer turno `user` empieza por el marco del resumen.
#[tokio::test(start_paused = true)]
async fn resume_note_is_absent_when_the_first_send_compacts() {
    let mut e = env(vec![text_reply("resumen"), text_reply("respuesta")]);
    let id = seed_long_session(&e);
    let _ = e
        .send("sigue", false, Some(id))
        .await
        .expect("retomar largo");
    let new_id = e.current_id();
    assert_ne!(new_id, id, "compactó a una sesión nueva");
    let parts = last_user_parts(&e, new_id);
    match &parts[0] {
        Part::Text(t) => assert!(
            t.starts_with(SUMMARY_OPEN),
            "el primer user lleva el resumen, no la nota de retomar: {t}"
        ),
        other => panic!("se esperaba Text, salió {other:?}"),
    }
    assert!(
        !parts
            .iter()
            .any(|p| matches!(p, Part::Text(t) if t.starts_with("[Conversación retomada el"))),
        "la nota RESUME_OPEN no va cuando se compacta: {parts:?}"
    );
}

/// Una sesión larga retomada compacta en el primer envío: `compacted_from` apunta a la retomada y
/// el prompt de la sesión nueva lleva la fecha de hoy (`{fecha_hora}` ya sustituido).
#[tokio::test(start_paused = true)]
async fn long_resumed_session_compacts_on_first_send_with_today_prompt() {
    let mut e = env(vec![text_reply("resumen"), text_reply("respuesta")]);
    let id = seed_long_session(&e);
    let _ = e
        .send("sigue", false, Some(id))
        .await
        .expect("retomar largo");
    let new_id = e.current_id();
    assert_ne!(new_id, id);
    let (from, prompt) = session_row(&e, new_id);
    assert_eq!(from, Some(id), "la nueva sesión continúa la retomada");
    assert!(
        prompt.contains("Fecha y hora actuales: 2026-11-04") || prompt.contains("2026-11-04"),
        "el prompt de hoy: {prompt}"
    );
    assert!(
        !prompt.contains("2026-11-03"),
        "no conserva la fecha vieja: {prompt}"
    );
}

/// Tras retomar, un `Internal` en el turno descarta la sesión de memoria: el envío siguiente abre
/// una nueva (no sigue con la retomada). Un `call_id` vacío hace fallar el `push` del asistente
/// (→ `Internal`) sin tocar herramientas.
#[tokio::test(start_paused = true)]
async fn internal_after_resume_drops_it() {
    let mut e = env(vec![calls_reply(vec![tool_call("")]), text_reply("nueva")]);
    let id = seed_session(&e, vec![spec("run_command")]);
    let err = e
        .send("rompe", false, Some(id))
        .await
        .expect_err("debe dar Internal");
    assert!(matches!(err, TurnError::Internal), "{err:?}");
    let _ = e.send("otra", false, None).await.expect("turno siguiente");
    assert_ne!(
        e.current_id(),
        id,
        "tras `Internal` no se sigue con la sesión retomada"
    );
}

// ---- AR-11 (CC-11, MA-01): la línea de apps apagadas llega al prompt guardado por `send` ----

const APPS_LINE_START: &str = "Apagadas en Ajustes → Apps:";

fn music_off_line() -> String {
    format!("{APPS_LINE_START} {}.", App::Music.name())
}

/// Sesión nueva: con Música apagada el prompt lo dice; Gmail, sin cliente (sin permiso), no
/// aparece como apagada (MA-01).
#[tokio::test(start_paused = true)]
async fn new_session_prompt_lists_apps_off() {
    let mut e = env(vec![text_reply("hola")]);
    e.apps_off = AppsOff::default().with(App::Music);
    let _ = e.send_ok("hola").await;
    let (_, prompt) = session_row(&e, e.current_id());
    assert!(prompt.contains(&music_off_line()), "{prompt}");
    assert!(!prompt.contains(App::Gmail.name()), "{prompt}");
}

/// Con la configuración por defecto, ninguna línea (Gmail sin permiso tampoco cuenta).
#[tokio::test(start_paused = true)]
async fn new_session_prompt_without_apps_off_has_no_line() {
    let mut e = env(vec![text_reply("hola")]);
    let _ = e.send_ok("hola").await;
    let (_, prompt) = session_row(&e, e.current_id());
    assert!(!prompt.contains(APPS_LINE_START), "{prompt}");
}

/// `new_session = true` abre otra sesión con la línea.
#[tokio::test(start_paused = true)]
async fn requested_new_session_prompt_lists_apps_off() {
    let mut e = env(vec![text_reply("uno"), text_reply("dos")]);
    let _ = e.send_ok("uno").await;
    let first = e.current_id();
    e.apps_off = AppsOff::default().with(App::Music);
    let _ = e.send("dos", true, None).await.expect("nueva");
    assert_ne!(e.current_id(), first);
    let (_, prompt) = session_row(&e, e.current_id());
    assert!(prompt.contains(&music_off_line()), "{prompt}");
}

/// Una sesión retomada que compacta abre otra con el prompt de hoy, línea incluida.
#[tokio::test(start_paused = true)]
async fn resumed_session_that_compacts_lists_apps_off() {
    let mut e = env(vec![text_reply("resumen"), text_reply("respuesta")]);
    e.apps_off = AppsOff::default().with(App::Music);
    let id = seed_long_session(&e);
    let _ = e.send("sigue", false, Some(id)).await.expect("retomar");
    assert_ne!(e.current_id(), id);
    let (_, prompt) = session_row(&e, e.current_id());
    assert!(prompt.contains(&music_off_line()), "{prompt}");
}

/// El `ContextTooLong` del proveedor compacta y reintenta (ruta `StillTooLong`): la sesión nueva
/// también lleva la línea.
#[tokio::test(start_paused = true)]
async fn context_too_long_compaction_lists_apps_off() {
    let mut e = env(vec![
        text_reply("hola"),
        Err(ProviderError::ContextTooLong),
        text_reply("resumen"),
        text_reply("respuesta"),
    ]);
    let _ = e.send_ok("hola").await;
    let first = e.current_id();
    e.apps_off = AppsOff::default().with(App::Music);
    let reply = e.send("otra", false, None).await.expect("reintento");
    assert_eq!(reply, "respuesta");
    let new_id = e.current_id();
    assert_ne!(new_id, first, "compactó a otra sesión");
    let (from, prompt) = session_row(&e, new_id);
    assert_eq!(from, Some(first));
    assert!(prompt.contains(&music_off_line()), "{prompt}");
}

// ---- AR-12 (MA-01): aviso si se da algo por hecho sin herramientas ----

/// Partes del último turno `assistant` de la sesión y si guardó su nativo.
fn last_assistant(e: &Env, session: i64) -> (Vec<Part>, bool) {
    let conn = rusqlite::Connection::open(&e.db_path).expect("abrir");
    let (json, native): (String, Option<String>) = conn
        .query_row(
            "SELECT parts_json, native_json FROM turns WHERE session_id = ?1 \
             AND role = 'assistant' ORDER BY seq DESC LIMIT 1",
            [session],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("turno assistant");
    (serde_json::from_str(&json).expect("json"), native.is_some())
}

/// La respuesta siguiente de la cola sale en el turno siguiente: el turno probado no pidió de más.
async fn assert_no_extra_request(e: &mut Env) {
    assert_eq!(e.send_ok("otra").await, "sentinela");
}

#[tokio::test(start_paused = true)]
async fn reply_claiming_an_action_without_tools_gets_the_notice() {
    let claim = "Ya los moví a la papelera.";
    let mut e = env(vec![text_reply(claim), text_reply("sentinela")]);
    let out = e.send_ok("mueve los pdf a la papelera").await;
    assert_eq!(out, format!("{claim}{}", super::UNVERIFIED));
    let (parts, native) = last_assistant(&e, e.current_id());
    assert!(
        matches!(&parts[..], [Part::Text(t)] if t == claim),
        "{parts:?}"
    );
    assert!(native, "el nativo se guarda sin tocar");
    assert_no_extra_request(&mut e).await;
}

#[tokio::test(start_paused = true)]
async fn reply_after_a_tool_call_gets_no_notice() {
    let unknown = Part::ToolCall {
        call_id: "c1".into(),
        name: "no_existe".into(),
        args: json!({}),
    };
    let mut e = env(vec![
        calls_reply(vec![unknown]),
        text_reply("Ya los moví."),
        text_reply("sentinela"),
    ]);
    assert_eq!(e.send_ok("muévelos").await, "Ya los moví.");
    assert_no_extra_request(&mut e).await;
}

#[tokio::test(start_paused = true)]
async fn plain_answer_without_claims_gets_no_notice() {
    let mut e = env(vec![text_reply("Son las diez."), text_reply("sentinela")]);
    assert_eq!(e.send_ok("¿qué hora es?").await, "Son las diez.");
    assert_no_extra_request(&mut e).await;
}
