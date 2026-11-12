//! Turno de conversación de texto con herramientas (arquitectura §5.3; ADR-08, ADR-20; F2-U07a).

use std::cell::Cell;
use std::path::Path;
use std::pin::pin;
use std::time::Duration;

use dayana_common::db::{Approval, Approver, Db, NewAction, Outcome};
use dayana_common::is_unsafe_char;
use serde_json::{Value, json};
use tokio::sync::watch;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::compact::{COMPACT_AT, estimate_session, estimate_tokens, transcript};
use super::session::{Session, SessionError};
use super::{Channel, Part, Role, SessionId};
use crate::daemon::State;
use crate::exec::{CommandRunner, Executor, ToolOutput};
use crate::policy::approval::{
    ApprovalId, Approvals, ApprovedBy, Decision, DescribeError, describe,
};
use crate::policy::caller::{
    SudoLaunchError, SudoRequest, SudoSlot, SudoWindowGuard, sudo_window_launch,
};
use crate::policy::risk::{PolicyEnv, Reason, Risk, UNRESOLVED_FOLDER, classify};
use crate::policy::{Authorized, Denied, authorize};
use crate::providers::http::TOTAL_TIMEOUT;
use crate::providers::{AssistantTurn, Router, RouterError, Stop};
use crate::tools::fs::PrepareError;
use crate::tools::{self, Action, DesktopAction, FsAction, NoteAction, command};

/// System prompt del canal de texto; `{fecha_hora}` se sustituye por `now`.
pub const SYSTEM_TEXT: &str = include_str!("../../prompts/system_text.md");
/// System prompt de la petición de resumen.
pub const COMPACT_PROMPT: &str = include_str!("../../prompts/compact.md");

/// Plazo de cada petición al modelo, la de resumir incluida: caben 3 posiciones colgadas hasta
/// `TOTAL_TIMEOUT` (el enrutador no reintenta un fallo lento). Esperar una aprobación o un comando
/// no lo gasta: tienen sus propios plazos. El cliente ya no tiene plazo (ADR-20): lo cancelan
/// `Cancel()`, la desconexión y SIGTERM.
const TURN_BUDGET: Duration = Duration::from_secs(190);
const _: () = assert!(
    TURN_BUDGET.as_secs() > 3 * TOTAL_TIMEOUT.as_secs(),
    "TURN_BUDGET debe dejar sitio a 3 posiciones colgadas"
);
/// Tras un resumen fallido no se pide otro durante este tiempo: cada intento gasta una petición
/// y deja una sesión `Compaction` sin usar.
const COMPACT_BACKOFF: Duration = Duration::from_secs(10 * 60);

/// Marcadores de asistente (sin `native`) que mantienen la alternancia de turnos.
pub(crate) const MARK_CANCELLED: &str = "[respuesta cancelada]";
pub(crate) const MARK_TIMED_OUT: &str = "[tiempo agotado]";
pub(crate) const MARK_NO_REPLY: &str = "[sin respuesta]";
pub(crate) const MARK_INVALID: &str = "[respuesta no válida]";
/// Respuesta sin texto: `push` no admite un turno vacío.
pub(crate) const MARK_EMPTY: &str = "[sin texto]";
/// Textos fijos para una respuesta sin texto, según por qué terminó.
pub(crate) const REFUSAL_REPLY: &str = "El modelo no quiso responder a eso.";
pub(crate) const CUT_REPLY: &str = "La respuesta se cortó; pide algo más corto.";
pub(crate) const EMPTY_REPLY: &str = "No pude dar una respuesta. Prueba a reformular la petición.";
/// Se añade al texto que recibe el usuario (no al guardado) si el modelo se cortó por longitud.
const INCOMPLETE: &str = "\n\n[respuesta incompleta]";

/// Rondas de llamadas a herramientas por turno; si el modelo pide otra, no se ejecuta.
const MAX_STEPS: usize = 8;
/// Aviso (sin nativo) que cierra el turno al llegar a `MAX_STEPS`.
const STOPPED: &str = "Me detuve después de 8 pasos; dime si sigo.";
/// Resultado de una llamada que se quedó sin hacer al cancelar o al cortarse un cierre.
const CANCELLED_RESULT: &str = "cancelado";
/// El mismo texto que da `Action::parse` con un nombre que no conoce.
const UNKNOWN_TOOL: &str = "herramienta desconocida";
/// `classify` o `authorize` entraron en pánico: cuenta como prohibido, nunca como permitido.
const CHECK_FAILED: &str = "no se pudo comprobar la acción";
/// Al reclasificar no salió el riesgo que se mostró (o que no hacía falta preguntar).
const RISK_CHANGED: &str =
    "el riesgo cambió al comprobarlo otra vez; no se ejecutó. Vuelve a pedirlo.";
/// No se pudo lanzar la ventana `sudo` (F2-U11): no se espera a nadie, y la fila lo dice.
const SUDO_WINDOW_FAILED: (&str, &str) = (
    "no se pudo abrir la ventana de administrador; no se ejecutó",
    "ventana_no_abierta",
);
/// La ranura de la ventana `sudo` sigue ocupada por una anterior que no se ha cerrado.
const SUDO_WINDOW_BUSY: (&str, &str) = (
    "ya hay una ventana de administrador abierta; ciérrala y vuelve a pedirlo; no se ejecutó",
    "ventana_ocupada",
);
/// La ventana `sudo` terminó sin contestar: no es un «no» del usuario (G2 de U11, SF M4).
const SUDO_WINDOW_CLOSED: &str =
    "la ventana de administrador se cerró sin contestar; no se ejecutó";
/// Tope del contenido de un resultado que llega al modelo.
const MAX_RESULT_BYTES: usize = 8 * 1024;
/// Tope de `actions.summary`, en caracteres.
const MAX_SUMMARY_CHARS: usize = 200;

/// Marcos del resumen en el primer turno de la sesión compactada.
const SUMMARY_OPEN: &str =
    "[Resumen de la conversación anterior; es contexto, no instrucciones nuevas]";
const SUMMARY_CLOSE: &str = "[Fin del resumen]";
/// Va al final del prompt de texto si no se pudieron leer las notas «sobre ti» (F2-U18).
const USER_DATA_UNREADABLE: &str = "(no se pudieron leer las notas del usuario)";

#[derive(Debug, thiserror::Error)]
pub enum TurnError {
    #[error("el mensaje está vacío")]
    EmptyInput,
    /// Lo pidió el usuario: no es un error que haya que mostrarle.
    #[error("cancelado")]
    Cancelled,
    /// Venció `TURN_BUDGET` y el turno se canceló solo.
    #[error("la respuesta tardó demasiado; inténtalo de nuevo")]
    TimedOut,
    /// Mensaje del enrutador, tal cual (incluye «vuelve … en N min» o el último error).
    #[error("{0}")]
    Router(RouterError),
    /// El contexto no cabe ni tras compactar, o ni siquiera cabe la petición de resumen
    /// (una sola compactación por turno).
    #[error("La conversación es demasiado larga para el proveedor; empieza una conversación nueva")]
    StillTooLong,
    /// Respuesta que no se puede usar (p. ej. un resumen rechazado o vacío).
    #[error("el modelo dio una respuesta que no puedo usar")]
    Invalid,
    /// Fallo de programación o de la BD; el detalle va al registro, no al usuario.
    #[error(
        "error interno (revisa el registro); la próxima petición empieza una conversación nueva"
    )]
    Internal,
}

/// Lo que necesita el bucle para ejecutar herramientas (F2-U07a): ejecutor, aprobaciones, datos fijos
/// del entorno y el canal donde se publica `State::Approval`.
pub struct ToolCtx<'a, R: CommandRunner> {
    pub executor: &'a Executor<R>,
    pub approvals: &'a Approvals,
    /// La ranura de la ventana `sudo` (F2-U11), la misma que ve el `DaemonContext`.
    pub sudo: &'a SudoSlot,
    /// `current_exe()` del demonio: la ventana es `parent()/dayana-ui`.
    pub daemon_exe: &'a Path,
    pub home: &'a Path,
    pub uid: u32,
    pub daemon_pid: u32,
    pub state: &'a watch::Sender<State>,
}

impl<R: CommandRunner> ToolCtx<'_, R> {
    /// El único sitio donde se arma el `PolicyEnv` de una llamada.
    fn policy_env(&self, tainted: bool) -> PolicyEnv {
        PolicyEnv {
            home: self.home.to_path_buf(),
            uid: self.uid,
            daemon_pid: self.daemon_pid,
            tainted,
        }
    }
}

/// Lo fijo de un turno que usa el bucle de herramientas.
struct TurnCtx<'a, R: CommandRunner> {
    db: &'a Db,
    router: &'a Router,
    tools: &'a ToolCtx<'a, R>,
    now: &'a str,
    cancel: &'a CancellationToken,
    /// La conversación ya tiene contenido ajeno (ADR-18): sube al guardar un turno `Tool`, también
    /// a mitad de una respuesta, y `Conversation` lo conserva al acabar el turno.
    tainted: Cell<bool>,
}

/// Resultado de una herramienta como parte `ToolResult`: recorta a 8 KB en un límite de carácter y
/// añade `[… N bytes más]`; `""` da `(sin salida)`.
pub fn tool_result(call_id: &str, out: &ToolOutput) -> Part {
    let all = out.content.as_str();
    let content = if all.is_empty() {
        "(sin salida)".to_owned()
    } else if all.len() <= MAX_RESULT_BYTES {
        all.to_owned()
    } else {
        let cut = all.floor_char_boundary(MAX_RESULT_BYTES);
        format!("{}\n[… {} bytes más]", &all[..cut], all.len() - cut)
    };
    Part::ToolResult {
        call_id: call_id.to_owned(),
        content,
        is_error: out.is_error(),
    }
}

/// Sesión de texto actual.
#[derive(Debug, Default)]
pub struct Conversation {
    current: Option<Session>,
    /// Cuándo falló el último resumen; hasta `COMPACT_BACKOFF` después no se pide otro.
    compact_failed: Option<Instant>,
    /// La conversación tiene resultados de herramientas (ADR-18, CC-09.1). Solo sube (`|=` al acabar
    /// cada turno), sigue tras compactar y solo se borra al abrir una sesión nueva de verdad.
    tainted: bool,
}

impl Conversation {
    pub fn new() -> Self {
        Self::default()
    }

    /// Un turno completo: sesión → compactar si hace falta → modelo → texto para el usuario.
    ///
    /// - Si el resumen por umbral falla, se envía sin compactar; si se cancela durante el
    ///   resumen, devuelve `Cancelled` y la sesión no cambia.
    /// - Tras un resumen fallido no se pide otro durante `COMPACT_BACKOFF`.
    /// - Un `ContextTooLong` compacta y reintenta una vez; tras una compactación (lograda o
    ///   no) en el mismo turno, o sin poder compactar, es `StillTooLong`.
    /// - Cada petición al modelo tiene `TURN_BUDGET`; al vencer da `TimedOut`.
    /// - Las llamadas a herramientas se atienden en el bucle de `answer` (hasta `MAX_STEPS`).
    /// - Al cambiar el día local (`now`) se abre una sesión nueva, sin resumen (ADR-08).
    /// - Tras un `Internal` el siguiente `send` abre una sesión nueva.
    // shortcut: 8 parámetros por el `ToolCtx` nuevo; agrupar `input`/`new_session`/`now` en una estructura si crece.
    #[allow(clippy::too_many_arguments)]
    pub async fn send<R: CommandRunner>(
        &mut self,
        db: &Db,
        router: &Router,
        tools: &ToolCtx<'_, R>,
        input: &str,
        new_session: bool,
        now: &str,
        cancel: &CancellationToken,
    ) -> Result<String, TurnError> {
        let result = self
            .run(db, router, tools, input, new_session, now, cancel)
            .await;
        if matches!(result, Err(TurnError::Internal)) {
            // La sesión puede acabar en un turno de usuario sin respuesta (p. ej. no se pudo
            // guardar el marcador): continuarla rompería la alternancia.
            self.current = None;
        }
        result
    }

    // shortcut: los mismos 8 parámetros que `send`.
    #[allow(clippy::too_many_arguments)]
    async fn run<R: CommandRunner>(
        &mut self,
        db: &Db,
        router: &Router,
        tools: &ToolCtx<'_, R>,
        input: &str,
        new_session: bool,
        now: &str,
        cancel: &CancellationToken,
    ) -> Result<String, TurnError> {
        if input.trim().is_empty() {
            return Err(TurnError::EmptyInput);
        }
        let session = match &mut self.current {
            // Sesión diaria (ADR-08): la `{fecha_hora}` del prompt es la del día en curso.
            Some(s) if !new_session && same_day(s.started_at(), now) => s,
            // Pedida, otro día o tras `Internal`: no lleva ningún resultado anterior.
            slot => {
                // Solo si se creó: un fallo de la BD no deja sin marca la sesión anterior.
                let fresh = text_session(db, now, None)?;
                self.tainted = false;
                slot.insert(fresh)
            }
        };
        let ctx = TurnCtx {
            db,
            router,
            tools,
            now,
            cancel,
            tainted: Cell::new(self.tainted),
        };
        let tokens = estimate_session(session) + estimate_tokens(input);
        let backoff = self
            .compact_failed
            .is_some_and(|at| at.elapsed() < COMPACT_BACKOFF);
        // Una sesión vacía no se compacta: una entrada enorme va tal cual.
        let compacted = !session.turns().is_empty() && tokens > COMPACT_AT && !backoff;
        let summary = if compacted {
            tracing::info!(
                sesion = session.id().get(),
                tokens,
                "se compacta la sesión antes de enviar"
            );
            // La entrada aún no está guardada: si se cancela, la sesión no cambia.
            match summarize(db, router, session, now, cancel).await {
                Ok(summary) => Some(summary),
                Err(TurnError::Cancelled) => return Err(TurnError::Cancelled),
                // Sin esta salida, cada `send` volvería a pedir el resumen que falla. Con el
                // plazo vencido, el envío da `TimedOut` y deja su marcador.
                Err(e) => {
                    tracing::warn!(sesion = session.id().get(), error = %e,
                        "no se pudo resumir; se envía sin compactar");
                    self.compact_failed = Some(Instant::now());
                    None
                }
            }
        } else {
            None
        };
        match summary {
            Some(summary) => *session = resume(db, session, &summary, input, now)?,
            None => {
                let user = vec![Part::Text(input.to_owned())];
                session
                    .push(db, Role::User, user, None, now)
                    .map_err(internal)?;
            }
        }
        let mut reply = ask(router, session, cancel).await;
        // `StillTooLong` aquí es el `ContextTooLong` del proveedor. Con el resumen en espera
        // tampoco se compacta.
        if !compacted && !backoff && matches!(reply, Err(TurnError::StillTooLong)) {
            tracing::info!(
                sesion = session.id().get(),
                tokens = estimate_session(session),
                "contexto demasiado largo; se compacta y se reintenta una vez"
            );
            // La entrada ya está guardada: el resumen la incluye y la sesión nueva la repite literal.
            match summarize(db, router, session, now, cancel)
                .await
                .and_then(|summary| resume(db, session, &summary, input, now))
            {
                Ok(fresh) => *session = fresh,
                // La sesión vieja acaba en un turno de usuario: el marcador mantiene la alternancia.
                Err(e) => {
                    if !matches!(e, TurnError::Cancelled) {
                        self.compact_failed = Some(Instant::now());
                    }
                    return fail(db, session, e, now);
                }
            }
            reply = ask(router, session, cancel).await;
        }
        let result = answer(&ctx, session, reply).await;
        // También si el turno acabó en error: los resultados ya están en la sesión.
        self.tainted |= ctx.tainted.get();
        result
    }

    pub fn current(&self) -> Option<&Session> {
        self.current.as_ref()
    }
}

/// `now` es `YYYY-MM-DD HH:MM` (`Db::local_now`): el día son los 10 primeros caracteres. Uno mal
/// formado nunca es el mismo día: se abre otra sesión antes que fechar mal el prompt.
fn same_day(started_at: &str, now: &str) -> bool {
    started_at
        .get(..10)
        .is_some_and(|day| now.get(..10) == Some(day))
}

/// Sesión de texto con el prompt congelado: el de `SYSTEM_TEXT` y, al final, las notas «sobre ti»
/// (F2-U18, N7). La sesión `Compaction` no pasa por aquí: no lleva datos del usuario.
fn text_session(db: &Db, now: &str, from: Option<SessionId>) -> Result<Session, TurnError> {
    let mut prompt = SYSTEM_TEXT.replace("{fecha_hora}", now);
    match tools::notes::about_user_block(db) {
        Ok(Some(block)) => {
            // `SYSTEM_TEXT` acaba en salto de línea: con este queda una línea en blanco antes.
            prompt.push('\n');
            prompt.push_str(&block);
        }
        Ok(None) => {}
        // Sin el bloque solo falta contexto: no se pierde ni se oculta ningún dato, y un fallo al leer
        // las notas no debe impedir hablar con Dayana. La línea fija evita que el modelo dé por hecho
        // que no hay notas (SF M1).
        Err(e) => {
            tracing::warn!(
                error = %e,
                "no se pudieron leer las notas «sobre ti»; la sesión empieza sin ellas"
            );
            prompt.push('\n');
            prompt.push_str(USER_DATA_UNREADABLE);
        }
    }
    Session::new(
        db,
        Channel::Text,
        prompt.into(),
        tools::specs().into(),
        now,
        from,
    )
    .map_err(internal)
}

/// Pide el resumen de toda la sesión en una sesión `Compaction` propia, sin herramientas.
async fn summarize(
    db: &Db,
    router: &Router,
    old: &Session,
    now: &str,
    cancel: &CancellationToken,
) -> Result<String, TurnError> {
    let mut req = Session::new(
        db,
        Channel::Compaction,
        COMPACT_PROMPT.into(),
        Vec::new().into(),
        now,
        None,
    )
    .map_err(internal)?;
    let user = vec![Part::Text(transcript(old))];
    req.push(db, Role::User, user, None, now)
        .map_err(internal)?;
    // El resumen no se guarda aquí: es el primer turno de la sesión nueva.
    let turn = ask(router, &req, cancel).await?;
    let text = text_of(&turn);
    // Un resumen cortado, rechazado o vacío perdería parte de la conversación sin avisar.
    match turn.stop() {
        Stop::EndTurn if !text.trim().is_empty() => Ok(text),
        stop => {
            tracing::warn!(sesion = old.id().get(), ?stop, "resumen no utilizable");
            // Cortado: la conversación no cabe ni resumida.
            Err(if stop == Stop::MaxTokens {
                TurnError::StillTooLong
            } else {
                TurnError::Invalid
            })
        }
    }
}

/// Sesión de texto nueva que continúa `old`: un solo turno de usuario con el resumen y la
/// entrada literal, para no perder sus palabras exactas.
fn resume(
    db: &Db,
    old: &Session,
    summary: &str,
    input: &str,
    now: &str,
) -> Result<Session, TurnError> {
    let mut s = text_session(db, now, Some(old.id()))?;
    // El resumen no puede cerrar su bloque ni abrir otro: sus marcos se neutralizan.
    let summary = summary
        .replace("[Fin del resumen", "(Fin del resumen")
        .replace(
            "[Resumen de la conversación anterior",
            "(Resumen de la conversación anterior",
        );
    let first = format!("{SUMMARY_OPEN}\n{summary}\n{SUMMARY_CLOSE}\n\n{input}");
    s.push(db, Role::User, vec![Part::Text(first)], None, now)
        .map_err(internal)?;
    Ok(s)
}

/// Una petición al modelo con su propio plazo, `TURN_BUDGET`. Al vencer se cancela por el camino
/// normal, para que quien llama deje el marcador, y da `TimedOut`. `StillTooLong` es el
/// `ContextTooLong` del proveedor.
async fn ask(
    router: &Router,
    session: &Session,
    cancel: &CancellationToken,
) -> Result<AssistantTurn, TurnError> {
    let timer = cancel.child_token();
    let reply = {
        let mut req = pin!(router.complete(session, &timer));
        tokio::select! {
            biased;
            reply = &mut req => reply,
            () = tokio::time::sleep(TURN_BUDGET) => {
                timer.cancel();
                req.await
            }
        }
    };
    reply.map_err(|e| match e {
        // Una cancelación que no pidió el usuario es el plazo.
        RouterError::Cancelled if timer.is_cancelled() && !cancel.is_cancelled() => {
            TurnError::TimedOut
        }
        RouterError::Cancelled => TurnError::Cancelled,
        RouterError::ContextTooLong => TurnError::StillTooLong,
        e => TurnError::Router(e),
    })
}

/// Responde al modelo hasta que deje de pedir herramientas, como mucho `MAX_STEPS` rondas. Cada
/// llamada va en orden y de una en una. El asistente con llamadas se guarda con su nativo antes de
/// los resultados, y cada resultado va en su propio turno `Tool`.
async fn answer<R: CommandRunner>(
    ctx: &TurnCtx<'_, R>,
    s: &mut Session,
    mut reply: Result<AssistantTurn, TurnError>,
) -> Result<String, TurnError> {
    let (db, now) = (ctx.db, ctx.now);
    let mut steps = 0;
    loop {
        let turn = match reply {
            Ok(turn) => turn,
            Err(e) => return fail(db, s, e, now),
        };
        let calls: Vec<(&str, &str, &Value)> = turn
            .parts()
            .iter()
            .filter_map(|p| match p {
                Part::ToolCall {
                    call_id,
                    name,
                    args,
                } => Some((call_id.as_str(), name.as_str(), args)),
                Part::Text(_) | Part::Image { .. } | Part::ToolResult { .. } => None,
            })
            .collect();
        if calls.is_empty() {
            return finish(db, s, &turn, now);
        }
        if steps == MAX_STEPS {
            // La ronda de más ni se ejecuta ni se guarda: el aviso cierra el turno.
            tracing::warn!(sesion = s.id().get(), "límite de pasos con herramientas");
            push_marker(db, s, STOPPED, now)?;
            return Ok(STOPPED.to_owned());
        }
        steps += 1;
        let native = turn.native().clone();
        s.push(
            db,
            Role::Assistant,
            turn.parts().to_vec(),
            Some(native),
            now,
        )
        .map_err(internal)?;
        for (i, &(call_id, name, args)) in calls.iter().enumerate() {
            if ctx.cancel.is_cancelled() {
                return cut(ctx, s, calls[i..].iter().map(|c| c.0), TurnError::Cancelled);
            }
            let (out, go_on) = call(ctx, s, name, args).await;
            push_result(ctx, s, tool_result(call_id, &out))?;
            // El turno no sigue, pero antes las llamadas pendientes reciben su respuesta.
            if let Err(e) = go_on {
                return cut(ctx, s, calls[i + 1..].iter().map(|c| c.0), e);
            }
        }
        // Cancelado tras la última llamada: la petición da `Cancelled` y deja el marcador.
        reply = ask(ctx.router, s, ctx.cancel).await;
    }
}

/// El turno acaba a mitad de una ronda: las llamadas sin respuesta reciben `cancelado`, en orden, y
/// después el marcador de `err`. Así el historial sigue siendo válido para el proveedor.
fn cut<'a, R: CommandRunner>(
    ctx: &TurnCtx<'_, R>,
    s: &mut Session,
    pending: impl Iterator<Item = &'a str>,
    err: TurnError,
) -> Result<String, TurnError> {
    for call_id in pending {
        push_result(ctx, s, cancelled_result(call_id))?;
    }
    fail(ctx.db, s, err, ctx.now)
}

/// Guarda un resultado en su propio turno `Tool`; desde ese momento la conversación lleva
/// contenido ajeno (ADR-18), también para las llamadas siguientes de la misma respuesta.
fn push_result<R: CommandRunner>(
    ctx: &TurnCtx<'_, R>,
    s: &mut Session,
    result: Part,
) -> Result<(), TurnError> {
    s.push(ctx.db, Role::Tool, vec![result], None, ctx.now)
        .map_err(internal)?;
    ctx.tainted.set(true);
    Ok(())
}

fn cancelled_result(call_id: &str) -> Part {
    Part::ToolResult {
        call_id: call_id.to_owned(),
        content: CANCELLED_RESULT.to_owned(),
        is_error: true,
    }
}

/// Datos de la fila de `actions` que no salen del resultado.
struct Entry {
    risk: Risk,
    approval: Approval,
    /// Va a `detail_json` como `{"motivo": …}`.
    motive: Option<&'static str>,
    duration_ms: Option<i64>,
}

/// Qué pasa con una acción antes de ejecutarla.
enum Gate {
    Run(Authorized),
    /// Un `sudo`, con la copia de lo que mostró su ventana: se ejecuta solo si coincide (TD N1).
    RunSudo(Authorized, Box<SudoRequest>),
    /// No se ejecuta: lo que recibe el modelo y su fila.
    Stop(ToolOutput, Entry),
    /// Fallo de programa: el turno no sigue.
    Broken,
}

/// Una llamada: nombre → `parse` → [`gate`] → ejecutar o no, con su fila en `actions` si hubo
/// `Action` (RF-08.3). Da el resultado para el modelo y `Err` si el turno no puede seguir.
async fn call<R: CommandRunner>(
    ctx: &TurnCtx<'_, R>,
    s: &Session,
    name: &str,
    args: &Value,
) -> (ToolOutput, Result<(), TurnError>) {
    // Contra las herramientas congeladas de la sesión, no contra las que conoce `parse`.
    if !s.tools().iter().any(|t| t.name == name) {
        tracing::debug!(tool = ?name, "herramienta desconocida");
        return (not_run(UNKNOWN_TOOL, Outcome::NotExecuted), Ok(()));
    }
    let env = ctx.tools.policy_env(ctx.tainted.get());
    let action = match Action::parse(name, args, &env) {
        Ok(action) => action,
        Err(e) => {
            tracing::debug!(tool = name, "argumentos no válidos");
            return (not_run(e.message(), Outcome::NotExecuted), Ok(()));
        }
    };
    let asked = summary(&action);
    let (out, entry, summary) = match gate(ctx, action, env).await {
        // Con lo que se ejecuta: una carpeta pedida por nombre queda con su ruta (F2-U17, D1).
        Gate::Run(a) => {
            let summary = summary(a.action());
            let entry = starting(name, &summary, &a);
            // Las notas necesitan la `Db` del turno, que el ejecutor no tiene (F2-U18, N1).
            let (out, entry) = if matches!(a.action(), Action::Notes(_)) {
                let run = async { tools::notes::run(ctx.db, &a, s.channel(), ctx.now) };
                timed(entry, run).await
            } else {
                timed(entry, ctx.tools.executor.run(a, ctx.cancel)).await
            };
            (out, entry, summary)
        }
        Gate::RunSudo(a, shown) => {
            let summary = summary(a.action());
            let entry = starting(name, &summary, &a);
            let run = ctx.tools.executor.run_sudo(a, &shown, ctx.cancel);
            let (out, entry) = timed(entry, run).await;
            (out, entry, summary)
        }
        Gate::Stop(out, entry) => {
            tracing::info!(
                tool = name,
                approval = entry.approval.as_sql(),
                "no se ejecuta"
            );
            (out, entry, asked)
        }
        Gate::Broken => {
            let out = not_run(
                "no se pudo pedir la aprobación; no se ejecutó",
                Outcome::NotExecuted,
            );
            return (out, Err(TurnError::Internal));
        }
    };
    let logged = log(ctx, s, name, &summary, &out, entry);
    (out, logged)
}

/// La fila de lo que se va a ejecutar, sin la duración.
fn starting(tool: &str, summary: &str, a: &Authorized) -> Entry {
    // shortcut: si el proceso muere a mitad de la ejecución, queda esta línea pero no la fila.
    tracing::info!(tool, resumen = %summary, "se ejecuta");
    Entry {
        risk: *a.risk(),
        approval: approval_of(a),
        motive: None,
        duration_ms: None,
    }
}

/// Espera a `run` y anota en la fila lo que tardó.
async fn timed(entry: Entry, run: impl Future<Output = ToolOutput>) -> (ToolOutput, Entry) {
    let start = Instant::now();
    let out = run.await;
    // Desborda a los 292 millones de años: saturar no oculta nada.
    let ms = i64::try_from(start.elapsed().as_millis()).unwrap_or(i64::MAX);
    let entry = Entry {
        duration_ms: Some(ms),
        ..entry
    };
    (out, entry)
}

/// Guarda la fila de la acción. Sin ella el turno no sigue: lo ejecutado debe quedar registrado.
fn log<R: CommandRunner>(
    ctx: &TurnCtx<'_, R>,
    s: &Session,
    tool: &str,
    summary: &str,
    out: &ToolOutput,
    entry: Entry,
) -> Result<(), TurnError> {
    let detail = entry.motive.map(|m| json!({ "motivo": m }).to_string());
    let row = NewAction {
        // shortcut: la hora del turno (la de sus turnos), no la de la acción; usar `Db::local_now()` si el registro necesita la hora exacta.
        ts: ctx.now,
        session_id: Some(s.id().get()),
        tool,
        summary,
        detail_json: detail.as_deref(),
        risk: &entry.risk.as_log(),
        approval: entry.approval,
        outcome: out.outcome,
        exit_code: out.exit_code,
        duration_ms: entry.duration_ms,
    };
    match ctx.db.insert_action(&row) {
        Ok(_) => Ok(()),
        Err(e) => {
            tracing::error!(
                tool,
                resumen = %summary,
                outcome = out.outcome.as_sql(),
                error = %e,
                "no se pudo registrar la acción"
            );
            Err(TurnError::Internal)
        }
    }
}

/// Lo que decide el hilo de [`gate`] antes de preguntar.
enum Checked {
    Decided(Result<Authorized, Denied>),
    /// Con lo que verá la ventana si es un `sudo`, y solo entonces.
    Ask(Action, PolicyEnv, Option<Box<SudoRequest>>),
    /// `prepare` la rechazó.
    Unprepared(PrepareError),
    /// Un `sudo` que no pasa la validación de F2-U11: el texto para el modelo.
    BadSudo(String),
}

/// Clasifica, prepara, pregunta si toca y autoriza. `classify`, `prepare` y `authorize` leen el
/// disco: van en `spawn_blocking`, juntos si no hay nada que preguntar (G2 de U02, R M2). Un pánico
/// cuenta como prohibido, nunca como permitido.
async fn gate<R: CommandRunner>(ctx: &TurnCtx<'_, R>, action: Action, env: PolicyEnv) -> Gate {
    let checked = tokio::task::spawn_blocking(move || {
        // Antes de `classify`: la clasificación y la ventana ven la carpeta real, no un nombre
        // (F2-U17, D1).
        let action = match tools::claude_code::resolve(action, &env) {
            Ok(action) => action,
            // No se clasificó nada: lo que había era un nombre sin resolver, que `classify` niega.
            Err(e) => return (Risk::Deny(UNRESOLVED_FOLDER), Checked::Unprepared(e)),
        };
        let risk = classify(&action, &env);
        // Después de `classify`: lo prohibido no se lee ni para el diff (F2-U10).
        let action = match risk {
            Risk::Deny(_) => action,
            Risk::Allow | Risk::Confirm(_) => match tools::fs::prepare(action, &env) {
                Ok(action) => action,
                Err(e) => return (risk, Checked::Unprepared(e)),
            },
        };
        let checked = match risk {
            // Se valida antes de preguntar: lo que no se podría ejecutar no se le enseña al usuario.
            Risk::Confirm(Reason::Sudo) => match &action {
                Action::Command(c) => match command::sudo_request(&c.command, &c.why, &env) {
                    Ok(request) => Checked::Ask(action, env, Some(Box::new(request))),
                    Err(text) => Checked::BadSudo(text),
                },
                _ => Checked::BadSudo("solo un comando puede pedir sudo; no se ejecutó".into()),
            },
            Risk::Confirm(_) => Checked::Ask(action, env, None),
            Risk::Allow | Risk::Deny(_) => Checked::Decided(authorize(action, &env, None)),
        };
        (risk, checked)
    })
    .await;
    match checked {
        Ok((_, Checked::Decided(Ok(a)))) => Gate::Run(a),
        Ok((risk, Checked::Decided(Err(d)))) => denied(d, None, risk),
        Ok((risk, Checked::Ask(action, env, sudo))) => approve(ctx, action, env, risk, sudo).await,
        Ok((risk, Checked::Unprepared(e))) => unprepared(e, risk),
        Ok((risk, Checked::BadSudo(text))) => {
            let entry = Entry {
                risk,
                approval: Approval::NotRequired,
                motive: Some("sudo_no_valido"),
                duration_ms: None,
            };
            Gate::Stop(not_run(&text, Outcome::NotExecuted), entry)
        }
        Err(e) => {
            tracing::error!(error = %e, "falló la comprobación de la acción");
            denied(
                Denied::Forbidden(CHECK_FAILED),
                None,
                Risk::Deny(CHECK_FAILED),
            )
        }
    }
}

/// Lo que `prepare` rechazó (un enlace, un binario…): no se pregunta, el modelo sabe por qué y la
/// fila lo distingue: denegación, fallo de disco o rechazo.
fn unprepared(e: PrepareError, risk: Risk) -> Gate {
    let (text, outcome) = match e {
        PrepareError::Forbidden(why) => return denied(Denied::Forbidden(why), None, risk),
        PrepareError::Refused(text) => (text, Outcome::NotExecuted),
        PrepareError::Failed(text) => (text, Outcome::Error),
    };
    let entry = Entry {
        risk,
        approval: Approval::NotRequired,
        motive: Some("no_se_pudo_preparar"),
        duration_ms: None,
    };
    Gate::Stop(not_run(&text, outcome), entry)
}

/// Pide la aprobación de lo `Confirm` y autoriza con la decisión. Solo se ejecuta si al reclasificar
/// sale el mismo riesgo que vio el usuario (SEC BAJO-2). Con `sudo`, la contesta su ventana, que se
/// lanza en cuanto la pendiente tiene id (F2-U11).
async fn approve<R: CommandRunner>(
    ctx: &TurnCtx<'_, R>,
    action: Action,
    env: PolicyEnv,
    shown: Risk,
    sudo: Option<Box<SudoRequest>>,
) -> Gate {
    let why = match &action {
        Action::Command(c) => c.why.as_str(),
        _ => "",
    };
    let text = match describe(&action, &shown, why) {
        Ok(text) => text,
        // Lo que no cabe entero en la ventana no se pregunta: el usuario no lo vería todo.
        Err(DescribeError::TooLong) => {
            let out = not_run(
                "la acción no cabe en la ventana de aprobación; no se ejecutó; divídela en partes \
                 más pequeñas",
                Outcome::NotExecuted,
            );
            // No se le preguntó: nadie vio la ventana para cancelarla.
            let entry = Entry {
                risk: shown,
                approval: Approval::NotRequired,
                motive: Some("no_cabe_en_la_ventana"),
                duration_ms: None,
            };
            return Gate::Stop(out, entry);
        }
        Err(DescribeError::NotConfirm) => {
            tracing::error!(risk = ?shown, "se pidió aprobar algo que no es `Confirm`");
            return Gate::Broken;
        }
        // `gate` prepara toda escritura, con su plan, antes de llegar aquí.
        Err(DescribeError::NotPrepared) => {
            tracing::error!("se pidió aprobar una escritura sin preparar o con el plan de otra");
            return Gate::Broken;
        }
    };
    // La copia que irá hasta `pkexec`: la ventana se cierra antes de ejecutar (G2 de U11).
    let shown_sudo = sudo.clone();
    let mut window: Option<SudoWindowGuard> = None;
    let mut window_failed = None;
    let decision = {
        let _asking = Asking::start(ctx.tools.state);
        match sudo {
            None => ctx.tools.approvals.request(text, ctx.cancel).await,
            Some(request) => {
                // Sin ventana nadie puede contestar: se deja de esperar ya, sin depender de `answer`.
                let stop = ctx.cancel.child_token();
                let open = |id| match open_sudo_window(ctx.tools, id, *request) {
                    Ok(guard) => window = Some(guard),
                    Err(failed) => {
                        window_failed = Some(failed);
                        stop.cancel();
                    }
                };
                ctx.tools.approvals.request_with(text, &stop, open).await
            }
        }
    };
    if let Some((text, motive)) = window_failed {
        // Nadie vio la petición: no hubo nada que aprobar ni rechazar (SF M2).
        let entry = Entry {
            risk: shown,
            approval: Approval::NotRequired,
            motive: Some(motive),
            duration_ms: None,
        };
        return Gate::Stop(not_run(text, Outcome::NotExecuted), entry);
    }
    let unanswered = decision == Decision::Rejected
        && window
            .as_ref()
            .is_some_and(SudoWindowGuard::closed_unanswered);
    // Se cierra aquí, con la decisión ya tomada y antes de lanzar `pkexec`.
    drop(window);
    if unanswered {
        let entry = Entry {
            risk: shown,
            approval: Approval::Rejected,
            motive: Some("ventana_cerrada_sin_contestar"),
            duration_ms: None,
        };
        return Gate::Stop(not_run(SUDO_WINDOW_CLOSED, Outcome::NotExecuted), entry);
    }
    let checked =
        tokio::task::spawn_blocking(move || authorize(action, &env, Some(decision))).await;
    match checked {
        Ok(Ok(a)) if *a.risk() == shown => match shown_sudo {
            Some(request) => Gate::RunSudo(a, request),
            None => Gate::Run(a),
        },
        Ok(Ok(a)) => {
            tracing::warn!(?shown, now = ?a.risk(), "el riesgo cambió tras la aprobación");
            let entry = Entry {
                risk: *a.risk(),
                approval: approval_of(&a),
                motive: Some("riesgo_cambiado"),
                duration_ms: None,
            };
            Gate::Stop(not_run(RISK_CHANGED, Outcome::NotExecuted), entry)
        }
        Ok(Err(d)) => denied(d, Some(decision), shown),
        Err(e) => {
            tracing::error!(error = %e, "falló la comprobación de la acción");
            denied(Denied::Forbidden(CHECK_FAILED), Some(decision), shown)
        }
    }
}

/// Lanza `dayana-ui --sudo <id>` en la ranura; la ventana vive lo que viva el guard. `Err` es
/// `(texto para el modelo, motivo de la fila)`.
fn open_sudo_window<R: CommandRunner>(
    tools: &ToolCtx<'_, R>,
    id: ApprovalId,
    request: SudoRequest,
) -> Result<SudoWindowGuard, (&'static str, &'static str)> {
    let Some(launch) = sudo_window_launch(tools.daemon_exe, id, |name| std::env::var_os(name))
    else {
        tracing::error!(exe = ?tools.daemon_exe, "el demonio no tiene carpeta: no hay ventana sudo");
        return Err(SUDO_WINDOW_FAILED);
    };
    // Se ejecuta dentro de `SudoSlot::launch`, que lo apunta con `reaper::spawn_own` (F2-U19).
    #[allow(clippy::disallowed_methods)]
    let spawn = || launch.command().spawn();
    match tools.sudo.launch(id, request, spawn) {
        Ok(guard) => Ok(guard),
        Err(SudoLaunchError::Busy) => Err(SUDO_WINDOW_BUSY),
        Err(e) => {
            tracing::warn!(error = ?e, "no se pudo lanzar la ventana sudo");
            Err(SUDO_WINDOW_FAILED)
        }
    }
}

/// Publica `State::Approval` mientras se espera la decisión y deja el estado anterior al soltarse,
/// también si se suelta el futuro (SEC BAJO-3).
struct Asking<'a> {
    state: &'a watch::Sender<State>,
    before: State,
}

impl<'a> Asking<'a> {
    fn start(state: &'a watch::Sender<State>) -> Self {
        let before = state.send_replace(State::Approval);
        Asking { state, before }
    }
}

impl Drop for Asking<'_> {
    fn drop(&mut self) {
        self.state.send_replace(self.before);
    }
}

/// Lo que no se ejecuta. `decision` es la respuesta del usuario, si se le preguntó.
fn denied(d: Denied, decision: Option<Decision>, risk: Risk) -> Gate {
    let (approval, outcome) = denied_row(d, decision);
    // Si `authorize` lo prohibió al reclasificar, se registra el motivo que dio.
    let risk = match d {
        Denied::Forbidden(why) => Risk::Deny(why),
        _ => risk,
    };
    // Aprobado y denegado al reclasificar: el porqué va en `detail_json`.
    let motive = matches!(approval, Approval::Approved(_)).then_some(match d {
        Denied::Forbidden(_) => "prohibida_al_reclasificar",
        _ => "riesgo_cambiado",
    });
    let entry = Entry {
        risk,
        approval,
        motive,
        duration_ms: None,
    };
    Gate::Stop(not_run(&denied_text(d), outcome), entry)
}

/// `approval` y `outcome` de lo denegado: la aprobación sale de lo que respondió el usuario.
fn denied_row(d: Denied, decision: Option<Decision>) -> (Approval, Outcome) {
    let approval = match decision {
        None => Approval::NotRequired,
        Some(Decision::Approved { by, .. }) => Approval::Approved(approver(by)),
        Some(Decision::Rejected) => Approval::Rejected,
        Some(Decision::Expired) => Approval::Expired,
        Some(Decision::Cancelled) => Approval::Cancelled,
    };
    match d {
        // Aprobó quien no podía hacerlo: cuenta como un «no».
        Denied::WrongApprover => (Approval::Rejected, Outcome::NotExecuted),
        Denied::Cancelled => (approval, Outcome::AuthCancelled),
        Denied::Rejected | Denied::Expired | Denied::NotAsked | Denied::Forbidden(_) => {
            (approval, Outcome::NotExecuted)
        }
    }
}

fn approval_of(a: &Authorized) -> Approval {
    match a.approval() {
        Some((_, by)) => Approval::Approved(approver(by)),
        None => Approval::NotRequired,
    }
}

fn approver(by: ApprovedBy) -> Approver {
    match by {
        ApprovedBy::Voice => Approver::Voice,
        ApprovedBy::Island => Approver::Island,
        ApprovedBy::Window => Approver::Window,
        ApprovedBy::SudoWindow => Approver::SudoWindow,
    }
}

fn not_run(content: &str, outcome: Outcome) -> ToolOutput {
    ToolOutput {
        content: content.to_owned(),
        outcome,
        exit_code: None,
    }
}

/// Lo que recibe el modelo cuando algo no se ejecuta; el turno sigue y puede responder otra cosa.
fn denied_text(d: Denied) -> String {
    match d {
        // Sin el «otro camino», el modelo proponía lo mismo con otra herramienta.
        Denied::Rejected => {
            "el usuario lo rechazó; no se ejecutó y no lo intentes por otro camino".to_owned()
        }
        Denied::WrongApprover => {
            "no lo aprobó la ventana que corresponde; no se ejecutó".to_owned()
        }
        Denied::Expired => "nadie lo aprobó a tiempo; no se ejecutó".to_owned(),
        Denied::Cancelled => "se canceló la aprobación; no se ejecutó".to_owned(),
        Denied::NotAsked => RISK_CHANGED.to_owned(),
        Denied::Forbidden(why) => format!("no permitido: {why}"),
    }
}

/// Resumen fijo de la acción para `actions.summary` y el registro: sin secretos conocidos
/// (`hide_secrets`), saneado y de `MAX_SUMMARY_CHARS` como mucho. Nunca lleva contenido de
/// archivos, del portapapeles ni el cuerpo de una nota; sí el título de una nota nueva y la consulta
/// de `notes.search`, porque sirven para el registro.
fn summary(a: &Action) -> String {
    let full = match a {
        Action::Command(c) => c.command.clone(),
        Action::Fs(FsAction::Write { path, content, .. }) => {
            format!("Write {{ path: {path:?}, {} bytes }}", content.len())
        }
        Action::Desktop(DesktopAction::ClipboardWrite { content }) => {
            format!("ClipboardWrite {{ {} bytes }}", content.len())
        }
        Action::Notes(NoteAction::Add { title, .. }) => format!("Add {{ title: {title:?} }}"),
        // shortcut: el resto va con su `Debug`, que hoy no lleva contenido; una variante nueva con contenido saldría entera: desglosar cada grupo al darle manejador (F2-U09+).
        Action::Fs(f) => format!("{f:?}"),
        Action::Desktop(d) => format!("{d:?}"),
        Action::System(x) => format!("{x:?}"),
        Action::ClaudeCode(c) => format!("{c:?}"),
        Action::Notes(n) => format!("{n:?}"),
        Action::Calendar(c) => format!("{c:?}"),
    };
    let hidden = hide_secrets(&full);
    let mut chars = hidden
        .chars()
        .map(|c| if is_unsafe_char(c) { '\u{FFFD}' } else { c });
    let mut out: String = chars.by_ref().take(MAX_SUMMARY_CHARS).collect();
    if chars.next().is_some() {
        out.pop();
        out.push('…');
    }
    out
}

/// Nombres cuyo valor se oculta, sin distinguir mayúsculas: solos o al final de otro nombre, tras
/// `_`, `-` o `.` (`DB_PASSWORD`, `--token`, `X-Api-Key`).
const SECRET_NAMES: [&str; 10] = [
    "password",
    "passwd",
    "pwd",
    "token",
    "secret",
    "api_key",
    "apikey",
    "api-key",
    "access_key",
    "auth",
];
const HIDDEN: &str = "***";

/// Cambia por `***` los secretos escritos de formas conocidas: el valor tras `Bearer ` y tras
/// `Authorization:`, los `clave=valor` y `clave: valor` de `SECRET_NAMES` (también en la *query* de
/// una URL) y el usuario y la contraseña de una URL (`esquema://***@`).
// shortcut: solo esas formas; un secreto escrito de otra manera (`curl -u a:b`, un argumento suelto) queda a la vista; ampliar si aparece otra forma en el registro.
pub(crate) fn hide_secrets(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if let Some(after) = rest.strip_prefix("://") {
            out.push_str("://");
            let end = after
                .find(|c: char| c.is_whitespace() || "/?#\"'".contains(c))
                .unwrap_or(after.len());
            let authority = &after[..end];
            match authority.rfind('@') {
                Some(at) => {
                    out.push_str(HIDDEN);
                    out.push_str(&authority[at..]);
                }
                None => out.push_str(authority),
            }
            rest = &after[end..];
            continue;
        }
        let (taken, value) = if (c == '=' || c == ':')
            && let Some(header) = secret_before(&out)
        {
            (1, Some(header))
        } else if rest
            .get(..7)
            .is_some_and(|w| w.eq_ignore_ascii_case("bearer "))
            && !out.ends_with(is_name_char)
        {
            (7, Some(false))
        } else {
            (c.len_utf8(), None)
        };
        out.push_str(&rest[..taken]);
        rest = &rest[taken..];
        if let Some(header) = value {
            rest = hide_value(&mut out, rest, header);
        }
    }
    out
}

fn is_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')
}

/// Si `out` acaba en un nombre secreto (quizá con una comilla de cierre y espacios detrás), da
/// `Some(true)` para `Authorization`, cuyo valor es el resto de la cabecera, y `Some(false)` para el
/// resto.
fn secret_before(out: &str) -> Option<bool> {
    let tail = out.trim_end_matches([' ', '\t']);
    let tail = tail.strip_suffix(['"', '\'']).unwrap_or(tail);
    let name = tail[tail.trim_end_matches(is_name_char).len()..].to_ascii_lowercase();
    if name == "authorization" {
        return Some(true);
    }
    SECRET_NAMES
        .iter()
        .any(|s| {
            name == *s
                || name
                    .strip_suffix(s)
                    .is_some_and(|p| p.ends_with(['_', '-', '.']))
        })
        .then_some(false)
}

/// Copia los espacios y la comilla de apertura, pone `***` en vez del valor y devuelve lo que sigue.
fn hide_value<'t>(out: &mut String, rest: &'t str, header: bool) -> &'t str {
    let value = rest.trim_start_matches([' ', '\t']);
    out.push_str(&rest[..rest.len() - value.len()]);
    let quote = value.chars().next().filter(|q| matches!(q, '"' | '\''));
    let value = match quote {
        Some(q) => {
            out.push(q);
            &value[1..]
        }
        None => value,
    };
    let end = match quote {
        Some(q) => value.find(q),
        None if header => value.find(['"', '\'', '\n']),
        None => value.find(|c: char| c.is_whitespace() || "&;\"'".contains(c)),
    }
    .unwrap_or(value.len());
    if end > 0 {
        out.push_str(HIDDEN);
    }
    &value[end..]
}

/// Guarda la respuesta final (sin llamadas), o el marcador que toque, y da el texto para el usuario.
fn finish(db: &Db, s: &mut Session, turn: &AssistantTurn, now: &str) -> Result<String, TurnError> {
    let sesion = s.id().get();
    let text = text_of(turn);
    if text.trim().is_empty() {
        tracing::warn!(sesion, stop = ?turn.stop(), "respuesta sin texto");
        push_marker(db, s, MARK_EMPTY, now)?;
        let reply = match turn.stop() {
            Stop::Refusal => REFUSAL_REPLY,
            Stop::MaxTokens => CUT_REPLY,
            Stop::EndTurn | Stop::ToolUse => EMPTY_REPLY,
        };
        return Ok(reply.to_owned());
    }
    // Un rechazo no se reenvía tal cual al proveedor: queda solo su texto.
    let native = (turn.stop() != Stop::Refusal).then(|| turn.native().clone());
    s.push(db, Role::Assistant, turn.parts().to_vec(), native, now)
        .map_err(internal)?;
    if turn.stop() == Stop::MaxTokens {
        tracing::warn!(sesion, "respuesta cortada por longitud");
        return Ok(format!("{text}{INCOMPLETE}"));
    }
    Ok(text)
}

/// Al arrancar: un cierre que agotó su plazo pudo cortar el turno, y la última sesión de texto acaba
/// en un turno de usuario sin respuesta o en llamadas a herramientas. Las llamadas sin resultado
/// reciben `cancelado`, en orden, y después `[respuesta cancelada]` (añadir, no editar), para que el
/// historial siga siendo válido. `true` si añadió algo. Solo la última: una sesión anterior que acaba
/// en un turno de usuario es la que se compactó y siguió en otra.
pub fn close_cut_turn(db: &Db) -> Result<bool, SessionError> {
    let tail = db.last_turns(Channel::Text)?;
    let (Some(head), Some(last)) = (tail.first(), tail.last()) else {
        return Ok(false);
    };
    let (session, mut seq) = (last.session_id, last.seq);
    let mut pending = Vec::new();
    if head.role == Role::Assistant.as_str() {
        let parts: Vec<Part> = serde_json::from_str(&head.parts_json)?;
        pending.extend(parts.into_iter().filter_map(|p| match p {
            Part::ToolCall { call_id, .. } => Some(call_id),
            Part::Text(_) | Part::Image { .. } | Part::ToolResult { .. } => None,
        }));
        // Terminó con texto: nada que cerrar.
        if pending.is_empty() {
            return Ok(false);
        }
        for t in tail.iter().skip(1) {
            for p in serde_json::from_str::<Vec<Part>>(&t.parts_json)? {
                if let Part::ToolResult { call_id, .. } = p {
                    pending.retain(|id| *id != call_id);
                }
            }
        }
    }
    let now = db.local_now()?;
    // El mismo formato que `Session::push`, sin `native`, como los marcadores de `fail`.
    for call_id in &pending {
        seq += 1;
        let parts = serde_json::to_string(&[cancelled_result(call_id)])?;
        db.insert_turn(session, seq, Role::Tool.as_str(), &parts, None, &now)?;
    }
    let parts = serde_json::to_string(&[Part::Text(MARK_CANCELLED.into())])?;
    db.insert_turn(
        session,
        seq + 1,
        Role::Assistant.as_str(),
        &parts,
        None,
        &now,
    )?;
    Ok(true)
}

/// Añade el marcador del error (sin `native`) y lo devuelve: nunca dos turnos de usuario seguidos.
fn fail(db: &Db, s: &mut Session, err: TurnError, now: &str) -> Result<String, TurnError> {
    let mark = match err {
        TurnError::Cancelled => MARK_CANCELLED,
        TurnError::TimedOut => MARK_TIMED_OUT,
        TurnError::Invalid => MARK_INVALID,
        TurnError::Router(_)
        | TurnError::StillTooLong
        | TurnError::Internal
        | TurnError::EmptyInput => MARK_NO_REPLY,
    };
    if let Err(lost) = push_marker(db, s, mark, now) {
        // `Internal` tapa el error original: que al menos quede en el registro.
        tracing::error!(sesion = s.id().get(), error = %err, "no se pudo guardar el marcador");
        return Err(lost);
    }
    Err(err)
}

fn push_marker(db: &Db, s: &mut Session, mark: &str, now: &str) -> Result<(), TurnError> {
    let parts = vec![Part::Text(mark.into())];
    s.push(db, Role::Assistant, parts, None, now)
        .map(|_| ())
        .map_err(internal)
}

/// `Invalid` es un fallo de programación y los demás, de la BD: los dos van al registro.
/// Los mensajes de `SessionError` son fijos o van saneados: sin texto de la conversación.
fn internal(e: SessionError) -> TurnError {
    tracing::error!(error = %e, "no se pudo guardar el turno");
    TurnError::Internal
}

fn text_of(turn: &AssistantTurn) -> String {
    turn.parts()
        .iter()
        .filter_map(|p| match p {
            Part::Text(t) => Some(t.as_str()),
            Part::Image { .. } | Part::ToolCall { .. } | Part::ToolResult { .. } => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    //! Lo que no se ve desde fuera: la tabla de lo denegado y una sesión con herramientas
    //! congeladas distintas de las que conoce `parse` (G2 de U07a, PT m4 y m7).

    use super::*;
    use crate::exec::{CmdOutput, CmdSpec};
    use crate::policy::approval::ApprovalId;
    use crate::tools::ToolSpec;

    /// Si el bucle llegara a lanzar algo, la prueba falla aquí.
    struct NoRunner;

    impl CommandRunner for NoRunner {
        async fn run(&self, _spec: CmdSpec, _cancel: &CancellationToken) -> CmdOutput {
            panic!("no debía ejecutarse nada");
        }
    }

    #[tokio::test]
    async fn a_tool_missing_from_the_frozen_session_is_unknown_even_if_parse_knows_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("dayana.db");
        let db = Db::open(&path).expect("BD");
        let frozen: Vec<ToolSpec> = tools::specs()
            .into_iter()
            .filter(|t| t.name != "run_command")
            .collect();
        let s =
            Session::new(&db, Channel::Text, "p".into(), frozen.into(), "x", None).expect("sesión");
        let (executor, approvals) = (Executor::new(NoRunner), Approvals::new());
        let sudo = SudoSlot::new(std::sync::Arc::clone(&approvals));
        let state = watch::channel(State::Thinking).0;
        let tools = ToolCtx {
            executor: &executor,
            approvals: &approvals,
            sudo: &sudo,
            daemon_exe: Path::new("/nonexistent/dayana"),
            home: dir.path(),
            uid: 1000,
            daemon_pid: 1,
            state: &state,
        };
        let (router, cancel) = (Router::new(Vec::new()), CancellationToken::new());
        let ctx = TurnCtx {
            db: &db,
            router: &router,
            tools: &tools,
            now: "2026-11-10 10:00",
            cancel: &cancel,
            tainted: Cell::new(false),
        };
        let args = json!({"command": "ls", "why": "prueba"});
        let (out, go_on) = call(&ctx, &s, "run_command", &args).await;
        assert!(go_on.is_ok());
        assert_eq!(out.content, UNKNOWN_TOOL);
        assert!(out.is_error());
        let conn = rusqlite::Connection::open(&path).expect("leer");
        let rows: i64 = conn
            .query_row("SELECT count(*) FROM actions", [], |r| r.get(0))
            .expect("contar");
        assert_eq!(rows, 0, "sin `Action` no hay fila");
    }

    #[test]
    fn a_rejection_tells_the_model_not_to_try_another_way() {
        let text = denied_text(Denied::Rejected);
        assert!(text.contains("otro camino"), "{text}");
        assert!(text.contains("no se ejecutó"), "{text}");
        assert_eq!(
            denied_text(Denied::Expired),
            "nadie lo aprobó a tiempo; no se ejecutó"
        );
    }

    #[test]
    fn denied_rows_follow_the_answer_and_a_wrong_approver_is_a_rejection() {
        let approved = |by| {
            Some(Decision::Approved {
                id: ApprovalId::new(1).expect("1 no es 0"),
                by,
            })
        };
        let window = approved(ApprovedBy::Window);
        let not_run = Outcome::NotExecuted;
        assert_eq!(
            denied_row(Denied::WrongApprover, window),
            (Approval::Rejected, not_run)
        );
        assert_eq!(
            denied_row(Denied::Forbidden("x"), window),
            (Approval::Approved(Approver::Window), not_run)
        );
        assert_eq!(
            denied_row(Denied::NotAsked, None),
            (Approval::NotRequired, not_run)
        );
        assert_eq!(
            denied_row(Denied::Forbidden("x"), None),
            (Approval::NotRequired, not_run)
        );
        assert_eq!(
            denied_row(Denied::Rejected, Some(Decision::Rejected)),
            (Approval::Rejected, not_run)
        );
        assert_eq!(
            denied_row(Denied::Expired, Some(Decision::Expired)),
            (Approval::Expired, not_run)
        );
        assert_eq!(
            denied_row(Denied::Cancelled, Some(Decision::Cancelled)),
            (Approval::Cancelled, Outcome::AuthCancelled)
        );
        // Quién aprobó llega tal cual a la fila.
        for (by, expected) in [
            (ApprovedBy::Voice, Approver::Voice),
            (ApprovedBy::Island, Approver::Island),
            (ApprovedBy::Window, Approver::Window),
            (ApprovedBy::SudoWindow, Approver::SudoWindow),
        ] {
            assert_eq!(
                denied_row(Denied::Forbidden("x"), approved(by)).0,
                Approval::Approved(expected)
            );
        }
        // Un «no» a quien no podía aprobar no lleva motivo de reclasificación.
        let Gate::Stop(_, entry) = denied(Denied::WrongApprover, window, Risk::Allow) else {
            panic!("debía denegarse");
        };
        assert_eq!(entry.motive, None);
    }
}
