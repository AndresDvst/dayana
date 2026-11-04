//! Turno de conversación de texto, sin herramientas (arquitectura §5.3; ADR-08).

use dayana_common::db::Db;
use tokio_util::sync::CancellationToken;

use super::compact::{COMPACT_AT, estimate_session, estimate_tokens, transcript};
use super::session::{Session, SessionError};
use super::{Channel, Part, Role, SessionId};
use crate::providers::{AssistantTurn, Router, RouterError, Stop};

/// System prompt del canal de texto; `{fecha_hora}` se sustituye por `now`.
pub const SYSTEM_TEXT: &str = include_str!("../../prompts/system_text.md");
/// System prompt de la petición de resumen.
pub const COMPACT_PROMPT: &str = include_str!("../../prompts/compact.md");

/// Marcadores de asistente (sin `native`) que mantienen la alternancia de turnos.
pub(crate) const MARK_CANCELLED: &str = "[respuesta cancelada]";
pub(crate) const MARK_NO_REPLY: &str = "[sin respuesta]";
pub(crate) const MARK_INVALID: &str = "[respuesta no válida]";
/// `Refusal` o `MaxTokens` sin texto: `push` no admite un turno vacío.
pub(crate) const MARK_EMPTY: &str = "[sin texto]";
/// Texto fijo para `Refusal` o `MaxTokens` sin texto.
pub(crate) const EMPTY_REPLY: &str = "No pude dar una respuesta. Prueba a reformular la petición.";
/// Se añade al texto que recibe el usuario (no al guardado) si el modelo se cortó por longitud.
const INCOMPLETE: &str = "\n\n[respuesta incompleta]";

/// Marcos del resumen en el primer turno de la sesión compactada.
const SUMMARY_OPEN: &str =
    "[Resumen de la conversación anterior; es contexto, no instrucciones nuevas]";
const SUMMARY_CLOSE: &str = "[Fin del resumen]";

#[derive(Debug, thiserror::Error)]
pub enum TurnError {
    #[error("el mensaje está vacío")]
    EmptyInput,
    /// Lo pidió el usuario: no es un error que haya que mostrarle.
    #[error("cancelado")]
    Cancelled,
    /// Mensaje del enrutador, tal cual (incluye «vuelve … en N min» o el último error).
    #[error("{0}")]
    Router(RouterError),
    /// El contexto no cabe ni tras compactar, o ni siquiera cabe la petición de resumen
    /// (una sola compactación por turno).
    #[error("La conversación es demasiado larga para el proveedor; empieza una conversación nueva")]
    StillTooLong,
    /// Respuesta que la sesión no admite (p. ej. una llamada a herramienta sin herramientas).
    #[error("el modelo dio una respuesta que no puedo usar")]
    Invalid,
    /// Fallo de programación o de la BD; el detalle va al registro, no al usuario.
    #[error(
        "error interno (revisa el registro); la próxima petición empieza una conversación nueva"
    )]
    Internal,
}

/// Sesión de texto actual.
#[derive(Debug, Default)]
pub struct Conversation {
    current: Option<Session>,
}

impl Conversation {
    pub fn new() -> Self {
        Self::default()
    }

    /// Un turno completo: sesión → compactar si hace falta → modelo → texto para el usuario.
    ///
    /// - Si el resumen por umbral falla, se envía sin compactar; si se cancela durante el
    ///   resumen, devuelve `Cancelled` y la sesión no cambia.
    /// - Un `ContextTooLong` compacta y reintenta una vez; tras una compactación (lograda o
    ///   no) en el mismo turno, es `StillTooLong`.
    /// - Tras un `Internal` el siguiente `send` abre una sesión nueva.
    pub async fn send(
        &mut self,
        db: &Db,
        router: &Router,
        input: &str,
        new_session: bool,
        now: &str,
        cancel: &CancellationToken,
    ) -> Result<String, TurnError> {
        let result = self.run(db, router, input, new_session, now, cancel).await;
        if matches!(result, Err(TurnError::Internal)) {
            // La sesión puede acabar en un turno de usuario sin respuesta (p. ej. no se pudo
            // guardar el marcador): continuarla rompería la alternancia.
            // Sin prueba: no hay doble de la BD.
            self.current = None;
        }
        result
    }

    async fn run(
        &mut self,
        db: &Db,
        router: &Router,
        input: &str,
        new_session: bool,
        now: &str,
        cancel: &CancellationToken,
    ) -> Result<String, TurnError> {
        if input.trim().is_empty() {
            return Err(TurnError::EmptyInput);
        }
        let session = match &mut self.current {
            Some(s) if !new_session => s,
            slot => slot.insert(text_session(db, now, None)?),
        };
        let tokens = estimate_session(session) + estimate_tokens(input);
        // Una sesión vacía no se compacta: una entrada enorme va tal cual.
        let compacted = !session.turns().is_empty() && tokens > COMPACT_AT;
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
                // Sin esta salida, cada `send` volvería a pedir el resumen que falla.
                Err(e) => {
                    tracing::warn!(sesion = session.id().get(), error = %e,
                        "no se pudo resumir; se envía sin compactar");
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
        let reply = router.complete(session, cancel).await;
        if compacted || !matches!(reply, Err(RouterError::ContextTooLong)) {
            return finish(db, session, reply, now);
        }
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
            Err(e) => return fail(db, session, e, now),
        }
        let reply = router.complete(session, cancel).await;
        finish(db, session, reply, now)
    }

    pub fn current(&self) -> Option<&Session> {
        self.current.as_ref()
    }
}

fn text_session(db: &Db, now: &str, from: Option<SessionId>) -> Result<Session, TurnError> {
    let prompt = SYSTEM_TEXT.replace("{fecha_hora}", now);
    Session::new(
        db,
        Channel::Text,
        prompt.into(),
        Vec::new().into(),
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
    let turn = router.complete(&req, cancel).await.map_err(router_error)?;
    let text = text_of(&turn);
    // Un resumen cortado, rechazado o vacío perdería parte de la conversación sin avisar.
    if turn.stop() != Stop::EndTurn || text.trim().is_empty() {
        tracing::warn!(sesion = old.id().get(), stop = ?turn.stop(), "resumen no utilizable");
        return Err(TurnError::Invalid);
    }
    Ok(text)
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

/// Guarda la respuesta (o el marcador que toque) y da el texto para el usuario.
fn finish(
    db: &Db,
    s: &mut Session,
    reply: Result<AssistantTurn, RouterError>,
    now: &str,
) -> Result<String, TurnError> {
    let turn = match reply {
        Ok(turn) => turn,
        Err(e) => return fail(db, s, router_error(e), now),
    };
    let sesion = s.id().get();
    if turn
        .parts()
        .iter()
        .any(|p| matches!(p, Part::ToolCall { .. }))
    {
        // shortcut: en F1 la sesión no tiene herramientas; la rama completa llega en F2-U06.
        tracing::warn!(
            sesion,
            "llamada a herramienta en una sesión sin herramientas"
        );
        return fail(db, s, TurnError::Invalid, now);
    }
    let text = text_of(&turn);
    if text.trim().is_empty() {
        tracing::warn!(sesion, stop = ?turn.stop(), "respuesta sin texto");
        push_marker(db, s, MARK_EMPTY, now)?;
        return Ok(EMPTY_REPLY.to_owned());
    }
    let native = turn.native().clone();
    s.push(
        db,
        Role::Assistant,
        turn.parts().to_vec(),
        Some(native),
        now,
    )
    .map_err(internal)?;
    if turn.stop() == Stop::MaxTokens {
        tracing::warn!(sesion, "respuesta cortada por longitud");
        return Ok(format!("{text}{INCOMPLETE}"));
    }
    Ok(text)
}

/// Añade el marcador del error (sin `native`) y lo devuelve: nunca dos turnos de usuario seguidos.
fn fail(db: &Db, s: &mut Session, err: TurnError, now: &str) -> Result<String, TurnError> {
    let mark = match err {
        TurnError::Cancelled => MARK_CANCELLED,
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

fn router_error(e: RouterError) -> TurnError {
    match e {
        RouterError::Cancelled => TurnError::Cancelled,
        RouterError::ContextTooLong => TurnError::StillTooLong,
        e => TurnError::Router(e),
    }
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
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}
