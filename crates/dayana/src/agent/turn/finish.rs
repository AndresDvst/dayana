//! Cierre del turno: guardar la respuesta o el marcador, y cerrar turnos cortados.

use dayana_common::db::Db;

use crate::agent::session::{Session, SessionError};
use crate::agent::{Channel, Part, Role};
use crate::providers::{AssistantTurn, Stop};

use super::conversation::TurnChannel;
use super::steps::cancelled_result;
use super::{
    CUT_REPLY, EMPTY_REPLY, INCOMPLETE, MARK_CANCELLED, MARK_EMPTY, MARK_INVALID, MARK_NO_REPLY,
    MARK_TIMED_OUT, REFUSAL_REPLY, TurnError,
};

/// Guarda la respuesta final (sin llamadas), o el marcador que toque, y da el texto para el usuario.
pub(super) fn finish(
    db: &Db,
    s: &mut Session,
    turn: &AssistantTurn,
    now: &str,
) -> Result<String, TurnError> {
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

/// Al arrancar: un cierre que agotó su plazo pudo cortar el turno, y la última sesión de texto o de
/// voz acaba en un turno de usuario sin respuesta o en llamadas a herramientas. Las llamadas sin
/// resultado reciben `cancelado`, en orden, y después `[respuesta cancelada]` (añadir, no editar),
/// para que el historial siga siendo válido. `true` si añadió algo en alguna. Solo la última de cada
/// canal: una sesión anterior que acaba en un turno de usuario es la que se compactó y siguió en otra.
///
/// Los dos canales se intentan siempre: el fallo de uno se registra con su canal y no impide reparar
/// el otro. Solo es error si fallan los dos (se devuelve el del texto).
pub fn close_cut_turn(db: &Db) -> Result<bool, SessionError> {
    let text = close_cut_channel(db, Channel::Text);
    let voice = close_cut_channel(db, Channel::Voice);
    for (channel, result) in [(TurnChannel::Text, &text), (TurnChannel::Voice, &voice)] {
        if let Err(e) = result {
            tracing::error!(canal = ?channel, error = %e,
                "no se pudo cerrar el turno cortado de la última sesión del canal");
        }
    }
    match (text, voice) {
        (Err(e), Err(_)) => Err(e),
        // El fallo del otro canal ya está en el registro.
        (text, voice) => Ok(matches!(text, Ok(true)) || matches!(voice, Ok(true))),
    }
}

fn close_cut_channel(db: &Db, channel: Channel) -> Result<bool, SessionError> {
    let tail = db.last_turns(channel)?;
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
pub(super) fn fail(
    db: &Db,
    s: &mut Session,
    err: TurnError,
    now: &str,
) -> Result<String, TurnError> {
    let mark = match err {
        TurnError::Cancelled => MARK_CANCELLED,
        TurnError::TimedOut => MARK_TIMED_OUT,
        TurnError::Invalid => MARK_INVALID,
        // `Refused` ocurre antes de guardar nada (al retomar), así que no llega aquí; si llegara,
        // el marcador neutro mantiene la alternancia sin filtrar el motivo al usuario.
        TurnError::Refused(_) => MARK_NO_REPLY,
        // Los rechazos y fallos de adjunto también son previos a elegir la sesión: no llegan aquí.
        TurnError::AttachRefused(_) | TurnError::AttachFailed { .. } => MARK_NO_REPLY,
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

pub(super) fn push_marker(
    db: &Db,
    s: &mut Session,
    mark: &str,
    now: &str,
) -> Result<(), TurnError> {
    let parts = vec![Part::Text(mark.into())];
    s.push(db, Role::Assistant, parts, None, now)
        .map(|_| ())
        .map_err(internal)
}

/// `Invalid` es un fallo de programación y los demás, de la BD: los dos van al registro.
/// Los mensajes de `SessionError` son fijos o van saneados: sin texto de la conversación.
pub(super) fn internal(e: SessionError) -> TurnError {
    tracing::error!(error = %e, "no se pudo guardar el turno");
    TurnError::Internal
}

pub(super) fn text_of(turn: &AssistantTurn) -> String {
    turn.parts()
        .iter()
        .filter_map(|p| match p {
            Part::Text(t) => Some(t.as_str()),
            Part::Image { .. } | Part::ToolCall { .. } | Part::ToolResult { .. } => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}
