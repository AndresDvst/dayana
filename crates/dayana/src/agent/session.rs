//! Sesión de solo añadir: system prompt y herramientas congelados; los turnos solo se añaden.

use std::collections::HashSet;
use std::sync::Arc;

use dayana_common::config::ProviderKind;
use dayana_common::db::{Db, NativeTurn, ResumeRows};

use super::{
    Channel, IMAGE_MIMES, Native, Part, Role, SessionId, Turn, TurnError, valid_tool_name,
};
use crate::agent::turn::MARK_CANCELLED;
use crate::agent::turn::cancelled_result;
use crate::providers::errors::summary;
use crate::tools::ToolSpec;

/// Tope de bytes (prompt + herramientas + `parts_json` + `native_json`, sumado en SQL) para
/// retomar una sesión (ADR-59 de PN.5, CC-01): 1 MiB. Por encima, `Refused` sin tocar la BD.
pub const RESUME_MAX_BYTES: i64 = 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error("error de base de datos: {0}")]
    Db(#[from] dayana_common::db::DbError),
    #[error("error de JSON: {0}")]
    Json(#[from] serde_json::Error),
    /// `seq` es `u32`: no caben más turnos en la sesión.
    #[error("la sesión alcanzó el máximo de turnos")]
    TooManyTurns,
    /// El turno no encaja en el historial: partes fuera de su sitio o un resultado sin llamada.
    #[error("turno no válido: {0}")]
    Invalid(String),
}

/// Los campos son privados: no hay API para editar ni borrar turnos.
#[derive(Debug)]
pub struct Session {
    id: SessionId,
    channel: Channel,
    system_prompt: Arc<str>,
    tools: Arc<[ToolSpec]>,
    started_at: String,
    turns: Vec<Turn>,
    /// Siguiente `seq`: `MAX(seq)+1` de la BD al cargar (`Session::load`), o 0 al crear. Cerrado
    /// por `UNIQUE(session_id, seq)`: tras un fallo de `insert_turn` no se reutiliza (se reintenta
    /// con el mismo y la BD lo rechaza, o se suelta la sesión). Sustituye a `turns.len()` (ADR-59).
    next_seq: u32,
}

impl Session {
    /// `started_at`: la hora de creación tal como la da quien llama; el turno de texto usa la
    /// de `Db::local_now()` (`AAAA-MM-DD HH:MM`, hora local) y `same_day` depende de ese formato.
    /// `compacted_from`: la sesión que esta resume.
    pub fn new(
        db: &Db,
        channel: Channel,
        system_prompt: Arc<str>,
        tools: Arc<[ToolSpec]>,
        started_at: &str,
        compacted_from: Option<SessionId>,
    ) -> Result<Session, SessionError> {
        let tools_json = serde_json::to_string(&*tools)?;
        let id = db.insert_session(
            started_at,
            channel,
            &system_prompt,
            &tools_json,
            compacted_from.map(SessionId::get),
        )?;
        Ok(Session {
            id: SessionId(id),
            channel,
            system_prompt,
            tools,
            started_at: started_at.to_owned(),
            turns: Vec::new(),
            next_seq: 0,
        })
    }

    /// Carga una sesión de la BD para retomarla dentro de la vieja (ADR-59 de PN.5). Lee la fila de
    /// `sessions` y sus turnos por `seq` en una sola lectura (`Db::session_for_resume`), valida todo
    /// antes de aceptar nada y, si el turno cortado dejó llamadas sin resultado, las cierra con
    /// `cancelado` + `[respuesta cancelada]` (todo por `push`, nunca `insert_turn` suelto).
    ///
    /// Rechazos (todos `Refused`, sin escribir nada; el detalle va al registro):
    /// - más de 1 MiB (`RESUME_MAX_BYTES`, CC-01);
    /// - `tools_json` que no es una lista de `ToolSpec` válida, o con un nombre de herramienta no
    ///   válido (`valid_tool_name`);
    /// - un turno que no pasa las mismas comprobaciones que `push` (`check_user`, `check_assistant`,
    ///   `check_tool` y la del nativo con `role = assistant`);
    /// - cada llamada a herramienta debe tener su resultado antes del siguiente turno no `tool`
    ///   (salvo en la cola, que se cierra con `cancelado` + `[respuesta cancelada]`).
    ///
    /// Un `native_provider` desconocido se carga sin nativo, con `warn!` (nadie podría reenviarlo y
    /// la regla es «a otro proveedor, el neutro»). Ninguna llamada vieja se ejecuta: `answer()`
    /// solo atiende las de la respuesta nueva.
    pub fn load(db: &Db, head: SessionId) -> Result<Session, TurnError> {
        const REFUSED_INVALID: &str = "el historial de esa conversación no es válido";
        // Lee y valida SIN escribir (ADR-59 de PN.5). El trabajador suelta la voz antes de llamar
        // aquí (si hacía falta); entre esa suelta y este `load` nadie más escribe (hilo único).
        let ValidatedResume {
            rows,
            channel,
            tools,
            mut turns,
            mut pending,
        } = validate_for_resume(db, head)?;
        // Cierre del turno cortado al cargar (ADR-59 de PN.5, regla de `close_cut_channel`): si el
        // último turno no `tool` es un asistente con llamadas sin resultado, cada una recibe
        // `cancelado` y después va `[respuesta cancelada]`. Si acaba en `user`, solo el marcador.
        // Todo entra por `push` (que valida y escribe), no por `insert_turn` suelto.
        let now = db.local_now().map_err(|e| {
            tracing::error!(error = %e, "no se pudo leer la hora local al retomar");
            TurnError::Internal
        })?;
        close_cut_on_load(db, head, &mut turns, &mut pending, &now)?;
        let next_seq = turns
            .iter()
            .map(|t| t.seq)
            .max()
            .and_then(|m| m.checked_add(1))
            .ok_or_else(|| {
                tracing::warn!(sesion = head.get(), "seq desbordada al retomar");
                TurnError::Refused(REFUSED_INVALID)
            })?;
        Ok(Session {
            id: head,
            channel,
            system_prompt: Arc::from(rows.system_prompt.as_str()),
            tools,
            started_at: rows.started_at,
            turns,
            next_seq,
        })
    }

    /// Valida el turno, lo guarda y, solo si la BD lo aceptó, lo añade en memoria. Un turno mal
    /// formado no entra nunca: el historial no se edita y lo dejaría inservible para siempre.
    pub fn push(
        &mut self,
        db: &Db,
        role: Role,
        parts: Vec<Part>,
        native: Option<Native>,
        created_at: &str,
    ) -> Result<&Turn, SessionError> {
        // El nativo se reenvía tal cual al mismo proveedor: uno que no es un mensaje del
        // asistente daría 400 en todas las peticiones siguientes.
        if native
            .as_ref()
            .is_some_and(|n| n.raw["role"] != "assistant")
        {
            return Err(invalid("el formato nativo no es un mensaje del asistente"));
        }
        match role {
            Role::User => check_user(&parts)?,
            Role::Assistant => check_assistant(&parts)?,
            Role::Tool => self.check_tool(&parts)?,
        }
        self.store(db, role, parts, native, created_at)
    }

    /// Solo en pruebas: guarda un turno sin validar, para probar la red de seguridad de los
    /// adaptadores con historiales que `push` ya no deja crear.
    #[cfg(test)]
    pub(crate) fn push_unchecked(
        &mut self,
        db: &Db,
        role: Role,
        parts: Vec<Part>,
        native: Option<Native>,
        created_at: &str,
    ) -> Result<&Turn, SessionError> {
        self.store(db, role, parts, native, created_at)
    }

    fn store(
        &mut self,
        db: &Db,
        role: Role,
        parts: Vec<Part>,
        native: Option<Native>,
        created_at: &str,
    ) -> Result<&Turn, SessionError> {
        let seq = self.next_seq;
        // La imagen no llega a la BD; en memoria se conserva la original.
        let placeholder = Part::Text("[imagen]".into());
        let stored: Vec<&Part> = parts
            .iter()
            .map(|p| match p {
                Part::Image { .. } => &placeholder,
                other => other,
            })
            .collect();
        let parts_json = serde_json::to_string(&stored)?;
        let native_json = native
            .as_ref()
            .map(|n| serde_json::to_string(&n.raw))
            .transpose()?;
        let native_row = native
            .as_ref()
            .zip(native_json.as_deref())
            .map(|(n, json)| NativeTurn {
                provider: n.provider.name(),
                model: &n.model,
                json,
            });
        db.insert_turn(
            self.id.get(),
            i64::from(seq),
            role.as_str(),
            &parts_json,
            native_row,
            created_at,
        )?;
        // Solo tras aceptar la BD: el siguiente `seq` avanza y el turno entra en memoria.
        self.next_seq = self
            .next_seq
            .checked_add(1)
            .ok_or(SessionError::TooManyTurns)?;
        Ok(self.turns.push_mut(Turn {
            seq,
            role,
            parts,
            native,
        }))
    }

    /// Cada resultado responde a una llamada aún sin respuesta del último turno del asistente, que
    /// va justo antes de esta racha de turnos Tool (si no, el proveedor daría 400).
    fn check_tool(&self, parts: &[Part]) -> Result<(), SessionError> {
        check_tool_against(parts, &self.turns)
    }

    pub fn id(&self) -> SessionId {
        self.id
    }

    pub fn channel(&self) -> Channel {
        self.channel
    }

    pub fn system_prompt(&self) -> &str {
        &self.system_prompt
    }

    pub fn tools(&self) -> &[ToolSpec] {
        &self.tools
    }

    /// El `started_at` con que se creó.
    pub fn started_at(&self) -> &str {
        &self.started_at
    }

    pub fn turns(&self) -> &[Turn] {
        &self.turns
    }
}

fn check_user(parts: &[Part]) -> Result<(), SessionError> {
    if parts.is_empty() {
        return Err(invalid("turno del usuario vacío"));
    }
    for part in parts {
        match part {
            Part::Text(t) if t.trim().is_empty() => {
                return Err(invalid("texto vacío en un turno del usuario"));
            }
            Part::Image { mime, .. } if !IMAGE_MIMES.contains(&mime.as_str()) => {
                return Err(invalid("tipo de imagen no admitido"));
            }
            // Daría una URL `data:` vacía, que el proveedor rechaza siempre.
            Part::Image { data, .. } if data.is_empty() => {
                return Err(invalid("imagen vacía"));
            }
            Part::ToolCall { .. } | Part::ToolResult { .. } => {
                return Err(invalid(
                    "un turno del usuario no admite llamadas ni resultados",
                ));
            }
            Part::Text(_) | Part::Image { .. } => {}
        }
    }
    Ok(())
}

/// Sin partes vale: un rechazo o un corte por longitud pueden no traer nada.
fn check_assistant(parts: &[Part]) -> Result<(), SessionError> {
    let mut ids = HashSet::new();
    for part in parts {
        match part {
            Part::Text(_) => {}
            Part::ToolCall { call_id, name, .. } => {
                if call_id.is_empty() || !valid_tool_name(name) {
                    return Err(invalid(
                        "llamada a herramienta con id vacío o nombre no válido",
                    ));
                }
                if !ids.insert(call_id) {
                    return Err(invalid("dos llamadas con el mismo id en un turno"));
                }
            }
            Part::Image { .. } | Part::ToolResult { .. } => {
                return Err(invalid(
                    "un turno del asistente solo admite texto y llamadas",
                ));
            }
        }
    }
    Ok(())
}

/// El cuerpo de `Session::check_tool`, como función libre sobre un historial dado. Lo reutilizan
/// `push` (vía el método) y `Session::load` (vía `check_load_turn`): al cargar, `turns` son los
/// turnos ya aceptados, así la racha de `Tool` y el último asistente se calculan igual que en
/// memoria.
fn check_tool_against(parts: &[Part], turns: &[Turn]) -> Result<(), SessionError> {
    if parts.is_empty() {
        return Err(invalid("turno de herramienta vacío"));
    }
    let previous = turns.iter().rev().find(|t| t.role != Role::Tool);
    let Some(assistant) = previous.filter(|t| t.role == Role::Assistant) else {
        return Err(invalid(
            "resultado de herramienta sin un turno del asistente justo antes",
        ));
    };
    let calls: HashSet<&str> = assistant
        .parts
        .iter()
        .filter_map(|p| match p {
            Part::ToolCall { call_id, .. } => Some(call_id.as_str()),
            _ => None,
        })
        .collect();
    let answered: HashSet<&str> = turns
        .iter()
        .rev()
        .take_while(|t| t.role == Role::Tool)
        .flat_map(|t| &t.parts)
        .filter_map(|p| match p {
            Part::ToolResult { call_id, .. } => Some(call_id.as_str()),
            _ => None,
        })
        .collect();
    let mut seen = HashSet::new();
    for part in parts {
        let Part::ToolResult { call_id, .. } = part else {
            return Err(invalid("un turno de herramienta solo admite resultados"));
        };
        let id = call_id.as_str();
        let problem = if !calls.contains(id) {
            "para una llamada que no se pidió"
        } else if answered.contains(id) {
            "para una llamada ya respondida"
        } else if !seen.insert(id) {
            "repetido en el turno"
        } else {
            continue;
        };
        // El id viene del modelo: saneado y recortado antes de llegar a un log.
        let id = summary(Some(id), 0);
        return Err(SessionError::Invalid(format!(
            "resultado de herramienta {problem}: {id}"
        )));
    }
    Ok(())
}

fn invalid(message: &str) -> SessionError {
    SessionError::Invalid(message.into())
}

/// Las mismas comprobaciones que `push` (sin escribir), para validar un turno leído de la BD al
/// retomar (ADR-59 de PN.5). Para los `Tool` se usa `check_tool_against` sobre `turns` (los turnos
/// ya aceptados): la racha de `Tool` y el último asistente se calculan igual que en memoria, así
/// no hace falta llevar `pending` aparte. Las llamadas sin respuesta al final se cierran luego
/// con `cancelado` en `close_cut_on_load` (no son un rechazo).
fn check_load_turn(role: Role, parts: &[Part], turns: &[Turn]) -> Result<(), SessionError> {
    match role {
        Role::User => check_user(parts),
        Role::Assistant => check_assistant(parts),
        Role::Tool => check_tool_against(parts, turns),
    }
}

/// Resultado de leer y validar una sesión para retomarla, SIN escribir (ADR-59 de PN.5). Lo usa
/// `Session::load` (que además cierra el cortado y construye). `pending` son las llamadas del
/// último asistente aún sin resultado: las cierra `close_cut_on_load` con `cancelado`.
struct ValidatedResume {
    rows: ResumeRows,
    channel: Channel,
    tools: Arc<[ToolSpec]>,
    turns: Vec<Turn>,
    pending: Vec<String>,
}

/// Lee la sesión `head` y la valida SIN escribir nada. Cada rechazo es `Refused` (la BD queda tal
/// cual); un fallo de lectura es `Internal`. Las reglas (ADR-59 de PN.5):
/// - más de `RESUME_MAX_BYTES` (1 MiB, CC-01) → `Refused`;
/// - `tools_json` que no es una lista de `ToolSpec`, o con un nombre que no pasa
///   `valid_tool_name` → `Refused`;
/// - canal que no es `text` o `voice` → `Refused` (la cabeza ya se filtró en `resume_target`);
/// - cada turno pasa las mismas comprobaciones que `push` (`check_user`/`check_assistant`/
///   `check_tool_against`) y el nativo solo en un asistente con `role = "assistant"`; un
///   proveedor nativo desconocido se carga sin nativo con `warn!`.
fn validate_for_resume(db: &Db, head: SessionId) -> Result<ValidatedResume, TurnError> {
    const REFUSED_LONG: &str = "esa conversación es demasiado larga para retomarla";
    const REFUSED_INVALID: &str = "el historial de esa conversación no es válido";
    // Un id que no existe (o una sesión sin turnos, o de un canal no retomable) es un rechazo, no
    // un `Internal`: sin escribir nada, sin depender de que `resume_target` ya lo haya comprobado.
    match db.resume_target(head.get()) {
        Ok(Some(_)) => {}
        Ok(None) => {
            tracing::warn!(
                sesion = head.get(),
                "retomar rechazado: la sesión no existe, no tiene turnos o no es de texto ni voz"
            );
            return Err(TurnError::Refused(REFUSED_INVALID));
        }
        Err(e) => {
            tracing::error!(sesion = head.get(), error = %e, "no se pudo comprobar la sesión al retomar");
            return Err(TurnError::Internal);
        }
    }
    // Tope de bytes ANTES de leer los turnos (R-122): una consulta barata que solo suma, y si pasa
    // de 1 MiB se rechaza sin cargar nada en memoria.
    let bytes = db.resume_bytes(head.get()).map_err(|e| {
        tracing::error!(sesion = head.get(), error = %e, "no se pudo leer el tamaño al retomar");
        TurnError::Internal
    })?;
    if bytes > RESUME_MAX_BYTES {
        tracing::warn!(
            sesion = head.get(),
            bytes,
            tope = RESUME_MAX_BYTES,
            "retomar rechazado: la sesión supera el tope de bytes"
        );
        return Err(TurnError::Refused(REFUSED_LONG));
    }
    let rows = db.session_for_resume(head.get()).map_err(|e| {
        tracing::error!(sesion = head.get(), error = %e, "no se pudo leer la sesión para retomar");
        TurnError::Internal
    })?;
    // `tools_json` → `Vec<ToolSpec>`, y cada nombre pasa `valid_tool_name`. Se deserializa un
    // `Vec` (no `Arc<[ToolSpec]>`, que no es `Deserialize`) y luego se convierte.
    let tools_vec: Vec<ToolSpec> = serde_json::from_str(&rows.tools_json).map_err(|e| {
        tracing::warn!(sesion = head.get(), error = %e, "tools_json no válido al retomar");
        TurnError::Refused(REFUSED_INVALID)
    })?;
    for spec in &tools_vec {
        if !valid_tool_name(&spec.name) {
            tracing::warn!(sesion = head.get(), tool = %spec.name, "herramienta congelada con nombre no válido");
            return Err(TurnError::Refused(REFUSED_INVALID));
        }
    }
    let tools: Arc<[ToolSpec]> = Arc::from(tools_vec);
    let channel = match rows.channel.as_str() {
        "text" => Channel::Text,
        "voice" => Channel::Voice,
        other => {
            tracing::warn!(
                sesion = head.get(),
                canal = other,
                "canal no retomable al cargar"
            );
            return Err(TurnError::Refused(REFUSED_INVALID));
        }
    };
    let mut turns: Vec<Turn> = Vec::with_capacity(rows.turns.len());
    let mut pending: Vec<String> = Vec::new();
    for (i, t) in rows.turns.iter().enumerate() {
        let role = match t.role.as_str() {
            "user" => Role::User,
            "assistant" => Role::Assistant,
            "tool" => Role::Tool,
            other => {
                tracing::warn!(
                    sesion = head.get(),
                    turno = i,
                    rol = other,
                    "rol no válido al retomar"
                );
                return Err(TurnError::Refused(REFUSED_INVALID));
            }
        };
        let parts: Vec<Part> = serde_json::from_str(&t.parts_json).map_err(|e| {
            tracing::warn!(sesion = head.get(), turno = i, error = %e, "parts_json no válido al retomar");
            TurnError::Refused(REFUSED_INVALID)
        })?;
        // Nativo: solo el asistente puede llevarlo, y con `role = "assistant"`. Un proveedor
        // desconocido se descarta con `warn!` (se carga sin nativo).
        let native = match (&t.native_provider, &t.native_model, &t.native_json) {
            (Some(p), Some(m), Some(j)) if role == Role::Assistant => {
                let raw: serde_json::Value = serde_json::from_str(j).map_err(|e| {
                    tracing::warn!(sesion = head.get(), turno = i, error = %e, "native_json no válido");
                    TurnError::Refused(REFUSED_INVALID)
                })?;
                if raw["role"] != "assistant" {
                    tracing::warn!(sesion = head.get(), turno = i, "nativo sin role=assistant");
                    return Err(TurnError::Refused(REFUSED_INVALID));
                }
                let kind = ProviderKind::from_name(p);
                if kind.is_none() {
                    tracing::warn!(sesion = head.get(), turno = i, proveedor = %p, "proveedor nativo desconocido; se carga sin nativo");
                }
                kind.map(|provider| Native {
                    provider,
                    model: m.clone(),
                    raw,
                })
            }
            (None, None, None) => None,
            // Nativo a medias (el esquema lo impide, pero se comprueba por si la BD está corrupta)
            // o en un turno no asistente: no se carga.
            _ => {
                tracing::warn!(sesion = head.get(), turno = i, rol = ?role, "nativo imprevisto al retomar");
                return Err(TurnError::Refused(REFUSED_INVALID));
            }
        };
        // Cada llamada del asistente debe tener su resultado antes del siguiente turno no `tool`
        // (ADR-59 de PN.5, C8 §2.9). Si quedan pendientes al llegar un turno no `tool`, el
        // historial no es válido → `Refused`. El cierre del cortado al final (cola de
        // `cancelado`) no cuenta: esos pendientes los cierra `close_cut_on_load`.
        if role != Role::Tool && !pending.is_empty() {
            tracing::warn!(
                sesion = head.get(),
                turno = i,
                pendientes = pending.len(),
                "llamada sin resultado antes de un turno no `tool` al retomar"
            );
            return Err(TurnError::Refused(REFUSED_INVALID));
        }
        // Las mismas comprobaciones que `push` (sin escribir): valide el turno en memoria. Un
        // `SessionError` aquí es de validación (no toca la BD): historial no válido → `Refused`.
        // Se deja el motivo en el registro antes de descartarlo (el `map_err` tira el error).
        check_load_turn(role, &parts, &turns).map_err(|e| {
            tracing::warn!(
                sesion = head.get(),
                turno = i,
                role = t.role,
                error = %e,
                "turno no válido al retomar"
            );
            TurnError::Refused(REFUSED_INVALID)
        })?;
        // Cada llamada del asistente se anota como pendiente; cada resultado la quita. Las que
        // queden sin respuesta al final las cierra `close_cut_on_load` con `cancelado`.
        if role == Role::Assistant {
            for p in &parts {
                if let Part::ToolCall { call_id, .. } = p {
                    pending.push(call_id.clone());
                }
            }
        } else if role == Role::Tool {
            for p in &parts {
                if let Part::ToolResult { call_id, .. } = p {
                    pending.retain(|id| id != call_id);
                }
            }
        }
        turns.push(Turn {
            seq: u32::try_from(t.seq).map_err(|_| {
                tracing::warn!(
                    sesion = head.get(),
                    seq = t.seq,
                    "seq no cabe en u32 al retomar"
                );
                TurnError::Refused(REFUSED_INVALID)
            })?,
            role,
            parts,
            native,
        });
    }
    Ok(ValidatedResume {
        rows,
        channel,
        tools,
        turns,
        pending,
    })
}

/// Cierre del turno cortado al cargar (`close_cut_on_load`, ADR-59 de PN.5, regla de
/// `close_cut_channel`): si el último turno no `tool` es un asistente con llamadas sin resultado
/// (`pending`), cada una recibe `cancelado` y después va `[respuesta cancelada]`. Si acaba en
/// `user`, o en `tool` con todos sus resultados (un `tool` justo antes de un `user` nuevo hace
/// 400 en Gemini/Anthropic), solo va el marcador. Todo entra por `insert_turn` dentro de una
/// transacción: si una escritura falla, ninguna se queda a medias (ALTO 1). Un fallo de la BD es
/// `Internal` (no `Refused`): el historial no es inválido, falló la escritura. `channel` es el de
/// la sesión que se carga (text/voice): lo lleva la fila de `turns` que escribe `insert_turn`.
fn close_cut_on_load(
    db: &Db,
    head: SessionId,
    turns: &mut Vec<Turn>,
    pending: &mut Vec<String>,
    now: &str,
) -> Result<(), TurnError> {
    const REFUSED_INVALID: &str = "el historial de esa conversación no es válido";
    // El marcador `[respuesta cancelada]` va si el último turno es `user` (quedó sin respuesta) o
    // si es `tool` con todos sus resultados (el siguiente `user` haría 400 en Gemini/Anthropic),
    // o si se acaban de cerrar llamadas pendientes (el último pasa a ser `Tool`).
    let need_marker = matches!(
        turns.last().map(|t| t.role),
        Some(Role::User) | Some(Role::Tool)
    );
    if pending.is_empty() && !need_marker {
        return Ok(());
    }
    // `next_seq` desde los turnos leídos; sin turnos, 0 (no "seq desbordada": un inicio limpio).
    let mut next_seq = turns.iter().map(|t| t.seq).max().map_or(0u32, |m| {
        m.checked_add(1).unwrap_or_else(|| {
            tracing::warn!(
                sesion = head.get(),
                "seq desbordada al cerrar el cortado al cargar"
            );
            u32::MAX
        })
    });
    // Rechazo por `seq` desbordada ANTES de abrir la transacción: se van a escribir hasta
    // `pending.len() + 1` turnos, así que si el último `seq` no cabe en `u32` no se escribe nada.
    let writes = u32::try_from(pending.len()).unwrap_or(u32::MAX - next_seq) + 1;
    if writes > u32::MAX - next_seq {
        tracing::warn!(
            sesion = head.get(),
            "seq desbordada al cerrar el cortado al cargar"
        );
        return Err(TurnError::Refused(REFUSED_INVALID));
    }
    // Transacción: los `cancelado` y el marcador van todos o ninguno (ALTO 1).
    db.begin_tx().map_err(|e| {
        tracing::error!(sesion = head.get(), error = %e, "no se pudo abrir la transacción del cierre al cargar");
        TurnError::Internal
    })?;
    let write = (|| -> Result<(), SessionError> {
        // `cancelado` por cada llamada pendiente, en orden.
        for call_id in pending.drain(..) {
            let parts = vec![cancelled_result(&call_id)];
            let parts_json = serde_json::to_string(&parts)?;
            let seq = next_seq;
            db.insert_turn(
                head.get(),
                i64::from(seq),
                Role::Tool.as_str(),
                &parts_json,
                None,
                now,
            )?;
            let role = Role::Tool;
            next_seq = next_seq.saturating_add(1);
            turns.push(Turn {
                seq,
                role,
                parts,
                native: None,
            });
        }
        // `[respuesta cancelada]` si el último no `tool` era `user`/`tool` o si acabamos de cerrar
        // llamadas (el último turno ahora es `Tool`).
        let closed_calls = turns.last().map(|t| t.role) == Some(Role::Tool);
        if need_marker || closed_calls {
            let parts = vec![Part::Text(MARK_CANCELLED.into())];
            let parts_json = serde_json::to_string(&parts)?;
            let seq = next_seq;
            db.insert_turn(
                head.get(),
                i64::from(seq),
                Role::Assistant.as_str(),
                &parts_json,
                None,
                now,
            )?;
            let role = Role::Assistant;
            turns.push(Turn {
                seq,
                role,
                parts,
                native: None,
            });
        }
        Ok(())
    })();
    match write {
        Ok(()) => match db.commit_tx() {
            Ok(()) => Ok(()),
            Err(e) => {
                // Si el `rollback` también falla, la conexión queda con la transacción abierta: se
                // registra; el error real (no se pudo confirmar) es el que se devuelve.
                if let Err(rb) = db.rollback_tx() {
                    tracing::error!(sesion = head.get(), error = %rb, "no se pudo deshacer el cierre al cargar tras fallar el commit");
                }
                tracing::error!(sesion = head.get(), error = %e, "no se pudo confirmar el cierre al cargar");
                Err(TurnError::Internal)
            }
        },
        Err(e) => {
            if let Err(rb) = db.rollback_tx() {
                tracing::error!(sesion = head.get(), error = %rb, "no se pudo deshacer el cierre al cargar");
            }
            tracing::error!(sesion = head.get(), error = %e, "no se pudo cerrar el turno cortado al cargar");
            Err(TurnError::Internal)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dayana_common::config::ProviderKind;
    use rusqlite::Connection;
    use serde_json::json;
    use tempfile::TempDir;

    const T0: &str = "2026-11-04T10:00:00Z";

    struct Fixture {
        _dir: TempDir,
        db: Db,
        path: std::path::PathBuf,
    }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("dayana.db");
        let db = Db::open(&path).expect("abrir BD");
        Fixture {
            _dir: dir,
            db,
            path,
        }
    }

    fn spec(name: &str) -> ToolSpec {
        ToolSpec {
            name: name.into(),
            description: format!("herramienta {name}"),
            parameters: json!({"type": "object", "properties": {}}),
        }
    }

    fn call(id: &str) -> Part {
        Part::ToolCall {
            call_id: id.into(),
            name: "run".into(),
            args: json!({}),
        }
    }

    fn result(id: &str) -> Part {
        Part::ToolResult {
            call_id: id.into(),
            content: "ok".into(),
            is_error: false,
        }
    }

    fn text(t: &str) -> Part {
        Part::Text(t.into())
    }

    /// Usuario, asistente con una llamada y su resultado: un turno válido de cada rol.
    fn valid_turns() -> Vec<(Role, Vec<Part>)> {
        vec![
            (Role::User, vec![text("m0")]),
            (Role::Assistant, vec![text("m1"), call("c1")]),
            (Role::Tool, vec![result("c1")]),
        ]
    }

    fn new_session(f: &Fixture, channel: Channel, tools: Vec<ToolSpec>) -> Session {
        Session::new(
            &f.db,
            channel,
            "Eres Dayana.".into(),
            tools.into(),
            T0,
            None,
        )
        .expect("new")
    }

    /// Lee (seq, role, parts_json, native_provider, native_model, native_json) de la BD.
    type Row = (
        i64,
        String,
        String,
        Option<String>,
        Option<String>,
        Option<String>,
    );

    fn rows(f: &Fixture, session: SessionId) -> Vec<Row> {
        let conn = Connection::open(&f.path).expect("abrir lectura");
        let mut st = conn
            .prepare(
                "SELECT seq, role, parts_json, native_provider, native_model, native_json \
                 FROM turns WHERE session_id = ?1 ORDER BY seq",
            )
            .expect("prepare");
        st.query_map([session.0], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
            ))
        })
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("filas")
    }

    #[test]
    fn push_assigns_consecutive_seq_and_stores_each_turn() {
        let f = fixture();
        let mut s = new_session(&f, Channel::Text, vec![]);
        for (i, (role, parts)) in valid_turns().into_iter().enumerate() {
            let t = s.push(&f.db, role, parts, None, T0).expect("push");
            assert_eq!(t.seq, i as u32);
        }
        assert_eq!(s.turns().len(), 3);
        let r = rows(&f, s.id());
        assert_eq!(r.len(), 3);
        for (i, (role, parts)) in valid_turns().into_iter().enumerate() {
            assert_eq!(r[i].0, i as i64);
            assert_eq!(r[i].1, role.as_str());
            let stored: Vec<Part> = serde_json::from_str(&r[i].2).expect("parts");
            assert_eq!(stored, parts);
        }
    }

    #[test]
    fn new_stores_prompt_tools_and_channel() {
        let f = fixture();
        let tools = vec![spec("a"), spec("b")];
        let s = new_session(&f, Channel::MeetSummary, tools.clone());
        assert_eq!(s.channel(), Channel::MeetSummary);
        assert_eq!(s.system_prompt(), "Eres Dayana.");
        assert_eq!(s.tools(), tools.as_slice());
        let conn = Connection::open(&f.path).expect("abrir");
        let (prompt, tools_json, channel, started): (String, String, String, String) = conn
            .query_row(
                "SELECT system_prompt, tools_json, channel, started_at FROM sessions WHERE id = ?1",
                [s.id().0],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .expect("fila");
        assert_eq!(prompt, "Eres Dayana.");
        assert_eq!(channel, "meet_summary");
        assert_eq!(started, T0);
        let back: Vec<ToolSpec> = serde_json::from_str(&tools_json).expect("tools_json");
        assert_eq!(back, tools);
    }

    #[test]
    fn image_is_stored_as_placeholder_text() {
        let f = fixture();
        let mut s = new_session(&f, Channel::Text, vec![]);
        let img = Part::Image {
            mime: "image/png".into(),
            data: Arc::from(vec![1u8, 2, 3]),
        };
        s.push(&f.db, Role::User, vec![img], None, T0)
            .expect("push");
        let r = rows(&f, s.id());
        assert_eq!(r[0].2, r#"[{"type":"text","data":"[imagen]"}]"#);
    }

    #[test]
    fn text_toolcall_and_toolresult_roundtrip_exactly() {
        let f = fixture();
        let mut s = new_session(&f, Channel::Voice, vec![]);
        let asked = vec![
            Part::Text("hola ñandú 🦜 ' \"; DROP".into()),
            Part::ToolCall {
                call_id: "c1".into(),
                name: "run".into(),
                args: json!({"cmd": "ls", "n": 3, "x": null}),
            },
        ];
        let answered = vec![Part::ToolResult {
            call_id: "c1".into(),
            content: "ok\n\"x\"".into(),
            is_error: true,
        }];
        s.push(&f.db, Role::Assistant, asked.clone(), None, T0)
            .expect("push");
        s.push(&f.db, Role::Tool, answered.clone(), None, T0)
            .expect("push");
        let r = rows(&f, s.id());
        let back: Vec<Part> = serde_json::from_str(&r[0].2).expect("parts");
        assert_eq!(back, asked);
        let back: Vec<Part> = serde_json::from_str(&r[1].2).expect("parts");
        assert_eq!(back, answered);
    }

    #[test]
    fn native_some_fills_three_columns() {
        let f = fixture();
        let mut s = new_session(&f, Channel::Text, vec![]);
        let raw = json!({"role": "assistant", "thought_signature": "abc"});
        let native = Native {
            provider: ProviderKind::AiStudio,
            model: "gemini-3.6-flash".into(),
            raw: raw.clone(),
        };
        s.push(&f.db, Role::Assistant, vec![], Some(native.clone()), T0)
            .expect("push");
        assert_eq!(s.turns()[0].native, Some(native));
        let r = rows(&f, s.id());
        assert_eq!(r[0].3.as_deref(), Some("ai_studio"));
        assert_eq!(r[0].4.as_deref(), Some("gemini-3.6-flash"));
        let stored: serde_json::Value =
            serde_json::from_str(r[0].5.as_deref().expect("json")).expect("valid");
        assert_eq!(stored, raw);
    }

    #[test]
    fn native_none_leaves_three_columns_null() {
        let f = fixture();
        let mut s = new_session(&f, Channel::Text, vec![]);
        s.push(&f.db, Role::User, vec![Part::Text("x".into())], None, T0)
            .expect("push");
        let r = rows(&f, s.id());
        assert_eq!((&r[0].3, &r[0].4, &r[0].5), (&None, &None, &None));
    }

    #[test]
    fn push_failure_returns_error_and_keeps_memory_unchanged() {
        let f = fixture();
        let mut s = new_session(&f, Channel::Text, vec![]);
        s.push(&f.db, Role::User, vec![Part::Text("a".into())], None, T0)
            .expect("push");
        // Sesión inexistente: la clave foránea rechaza el turno.
        s.id = SessionId(9999);
        let res = s.push(&f.db, Role::User, vec![Part::Text("b".into())], None, T0);
        assert!(matches!(res, Err(SessionError::Db(_))));
        assert_eq!(s.turns().len(), 1);
    }

    #[test]
    fn role_as_str_is_accepted_by_db_check() {
        let f = fixture();
        let mut s = new_session(&f, Channel::Text, vec![]);
        for (role, parts) in valid_turns() {
            s.push(&f.db, role, parts, None, T0)
                .expect("la BD acepta el rol");
        }
        let names: Vec<String> = rows(&f, s.id()).into_iter().map(|r| r.1).collect();
        assert_eq!(names, ["user", "assistant", "tool"]);
    }

    fn img(byte: u8) -> Part {
        Part::Image {
            mime: "image/png".into(),
            data: Arc::from(vec![byte, 2, 3]),
        }
    }

    #[test]
    fn push_after_failure_reuses_same_seq() {
        let f = fixture();
        let mut s = new_session(&f, Channel::Text, vec![]);
        s.push(&f.db, Role::User, vec![text("a")], None, T0)
            .expect("push");
        let id = s.id;
        s.id = SessionId(9999);
        assert!(
            s.push(&f.db, Role::User, vec![text("b")], None, T0)
                .is_err()
        );
        s.id = id;
        let t = s
            .push(&f.db, Role::User, vec![text("c")], None, T0)
            .expect("push");
        assert_eq!(t.seq, 1);
        let seqs: Vec<i64> = rows(&f, s.id()).into_iter().map(|r| r.0).collect();
        assert_eq!(seqs, [0, 1]);
        assert_eq!(s.turns().len(), 2);
    }

    #[test]
    fn image_kept_intact_in_memory_after_placeholder_saved() {
        let f = fixture();
        let mut s = new_session(&f, Channel::Text, vec![]);
        let parts = vec![text("a"), img(1), text("b"), img(9)];
        let t = s
            .push(&f.db, Role::User, parts.clone(), None, T0)
            .expect("push");
        assert_eq!(t.parts, parts);
        assert_eq!(s.turns()[0].parts, parts);
        let r = rows(&f, s.id());
        let stored: Vec<Part> = serde_json::from_str(&r[0].2).expect("parts");
        let ph = Part::Text("[imagen]".into());
        assert_eq!(stored, vec![text("a"), ph.clone(), text("b"), ph]);
    }

    #[test]
    fn native_raw_nested_roundtrip_anthropic() {
        let f = fixture();
        let mut s = new_session(&f, Channel::Text, vec![]);
        let raw = json!({
            "role": "assistant",
            "content": [
                {"type": "thinking", "thinking": "pienso en el ñandú", "signature": "EqQBCkgIARABGAIiQL+/=="},
                {"type": "text", "text": "hola \"x\""}
            ],
            "n": 12,
            "z": null
        });
        let native = Native {
            provider: ProviderKind::Anthropic,
            model: "claude-opus-5-5".into(),
            raw: raw.clone(),
        };
        s.push(&f.db, Role::Assistant, vec![], Some(native), T0)
            .expect("push");
        let r = rows(&f, s.id());
        assert_eq!(r[0].3.as_deref(), Some("anthropic"));
        assert_eq!(r[0].4.as_deref(), Some("claude-opus-5-5"));
        let stored: serde_json::Value =
            serde_json::from_str(r[0].5.as_deref().expect("json")).expect("valid");
        assert_eq!(stored, raw);
        assert_eq!(
            stored["content"][0]["signature"].as_str(),
            Some("EqQBCkgIARABGAIiQL+/==")
        );
    }

    #[test]
    fn created_at_is_stored_per_turn() {
        let f = fixture();
        let mut s = new_session(&f, Channel::Text, vec![]);
        let t1 = "2026-11-04T10:00:01Z";
        s.push(&f.db, Role::User, vec![text("a")], None, T0)
            .expect("push");
        s.push(&f.db, Role::Assistant, vec![], None, t1)
            .expect("push");
        let conn = Connection::open(&f.path).expect("abrir");
        let mut st = conn
            .prepare("SELECT created_at FROM turns WHERE session_id = ?1 ORDER BY seq")
            .expect("prepare");
        let dates: Vec<String> = st
            .query_map([s.id().get()], |r| r.get(0))
            .expect("query")
            .collect::<Result<_, _>>()
            .expect("filas");
        assert_eq!(dates, [T0, t1]);
    }

    #[test]
    fn new_with_empty_tools_and_seq_restarts_per_session() {
        let f = fixture();
        let mut a = new_session(&f, Channel::Voice, vec![]);
        let mut b = new_session(&f, Channel::Voice, vec![]);
        assert_ne!(a.id(), b.id());
        let conn = Connection::open(&f.path).expect("abrir");
        let (tools_json, channel): (String, String) = conn
            .query_row(
                "SELECT tools_json, channel FROM sessions WHERE id = ?1",
                [a.id().get()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .expect("fila");
        assert_eq!(tools_json, "[]");
        assert_eq!(channel, "voice");
        let seq = |s: &mut Session| {
            s.push(&f.db, Role::User, vec![text("x")], None, T0)
                .map(|t| t.seq)
        };
        assert_eq!(seq(&mut a).expect("a"), 0);
        assert_eq!(seq(&mut b).expect("b"), 0);
        assert_eq!(seq(&mut a).expect("a"), 1);
    }

    #[test]
    fn new_stores_compacted_from() {
        let f = fixture();
        let old = new_session(&f, Channel::Text, vec![]);
        let s = Session::new(
            &f.db,
            Channel::Text,
            "x".into(),
            Arc::from([]),
            T0,
            Some(old.id()),
        )
        .expect("new");
        let conn = Connection::open(&f.path).expect("abrir");
        let from: Option<i64> = conn
            .query_row(
                "SELECT compacted_from FROM sessions WHERE id = ?1",
                [s.id().get()],
                |r| r.get(0),
            )
            .expect("fila");
        assert_eq!(from, Some(old.id().get()));
    }

    fn image_of(mime: &str) -> Part {
        Part::Image {
            mime: mime.into(),
            data: Arc::from(vec![1u8]),
        }
    }

    fn named_call(id: &str, name: &str) -> Part {
        Part::ToolCall {
            call_id: id.into(),
            name: name.into(),
            args: json!({}),
        }
    }

    /// Cada rechazo de `push`: (caso, turnos válidos previos, rol, partes).
    #[test]
    fn push_rechaza_turnos_mal_formados_sin_tocar_bd_ni_memoria() {
        use Role::{Assistant, Tool, User};
        let pregunta = || (User, vec![text("hola")]);
        let pide = |id: &str| (Assistant, vec![call(id)]);
        type Case = (&'static str, Vec<(Role, Vec<Part>)>, Role, Vec<Part>);
        let casos: Vec<Case> = vec![
            ("usuario vacío", vec![], User, vec![]),
            ("usuario en blanco", vec![], User, vec![text("  \n")]),
            (
                "usuario con mime no admitido",
                vec![],
                User,
                vec![text("a"), image_of("text/html")],
            ),
            (
                "llamada en usuario",
                vec![],
                User,
                vec![text("a"), call("c1")],
            ),
            (
                "resultado en usuario",
                vec![],
                User,
                vec![text("a"), result("c1")],
            ),
            (
                "imagen en asistente",
                vec![],
                Assistant,
                vec![text("a"), image_of("image/png")],
            ),
            (
                "resultado en asistente",
                vec![],
                Assistant,
                vec![text("a"), result("c1")],
            ),
            ("call_id vacío", vec![], Assistant, vec![call("")]),
            (
                "nombre con espacio",
                vec![],
                Assistant,
                vec![named_call("c1", "get time")],
            ),
            (
                "nombre con é",
                vec![],
                Assistant,
                vec![named_call("c1", "é")],
            ),
            (
                "nombre con ]",
                vec![],
                Assistant,
                vec![named_call("c1", "x]\n[Dayana")],
            ),
            (
                "nombre de 65",
                vec![],
                Assistant,
                vec![named_call("c1", &"a".repeat(65))],
            ),
            (
                "ids duplicados",
                vec![],
                Assistant,
                vec![call("c1"), call("c1")],
            ),
            ("tool vacío", vec![pregunta(), pide("c1")], Tool, vec![]),
            (
                "texto en tool",
                vec![pregunta(), pide("c1")],
                Tool,
                vec![text("x")],
            ),
            ("tool sin asistente", vec![], Tool, vec![result("c1")]),
            (
                "tool tras usuario",
                vec![pregunta()],
                Tool,
                vec![result("c1")],
            ),
            (
                "id que no se pidió",
                vec![pregunta(), pide("c1")],
                Tool,
                vec![result("c2")],
            ),
            (
                "ya respondido",
                vec![pregunta(), pide("c1"), (Tool, vec![result("c1")])],
                Tool,
                vec![result("c1")],
            ),
            (
                "duplicado en el turno",
                vec![pregunta(), pide("c1")],
                Tool,
                vec![result("c1"), result("c1")],
            ),
            (
                "llamada, usuario y resultado tardío",
                vec![pregunta(), pide("c1"), pregunta()],
                Tool,
                vec![result("c1")],
            ),
            (
                "responde a un asistente anterior",
                vec![
                    pregunta(),
                    pide("c1"),
                    (Tool, vec![result("c1")]),
                    pide("c2"),
                ],
                Tool,
                vec![result("c1")],
            ),
        ];
        for (caso, previos, role, parts) in casos {
            let f = fixture();
            let mut s = new_session(&f, Channel::Text, vec![]);
            for (r, p) in previos {
                s.push(&f.db, r, p, None, T0).expect("turno previo válido");
            }
            let antes = (rows(&f, s.id()), s.turns().to_vec());
            let res = s.push(&f.db, role, parts, None, T0);
            assert!(
                matches!(res, Err(SessionError::Invalid(_))),
                "{caso}: {res:?}"
            );
            assert_eq!((rows(&f, s.id()), s.turns().to_vec()), antes, "{caso}");
        }
    }

    #[test]
    fn push_acepta_resultados_repartidos_y_un_asistente_sin_partes() {
        let f = fixture();
        let mut s = new_session(&f, Channel::Text, vec![]);
        let turns = vec![
            (
                Role::User,
                vec![
                    text("a"),
                    image_of("image/webp"),
                    image_of("image/gif"),
                    image_of("image/jpeg"),
                ],
            ),
            (
                Role::Assistant,
                vec![call("c1"), named_call("c2", "get_time-2")],
            ),
            (Role::Tool, vec![result("c2")]),
            (Role::Tool, vec![result("c1")]),
            // El mismo id en otro turno del asistente es otra llamada.
            (Role::Assistant, vec![call("c1")]),
            (Role::Tool, vec![result("c1")]),
            (Role::Assistant, vec![]),
        ];
        for (role, parts) in turns {
            s.push(&f.db, role, parts, None, T0).expect("turno válido");
        }
        assert_eq!(s.turns().len(), 7);
    }

    #[test]
    fn push_rechaza_un_nativo_que_no_es_un_mensaje_del_asistente() {
        let raws = [
            serde_json::Value::Null,
            json!([{"role": "assistant"}]),
            json!({"content": "hola"}),
            json!({"role": "user", "content": "hola"}),
        ];
        for raw in raws {
            let f = fixture();
            let mut s = new_session(&f, Channel::Text, vec![]);
            let native = Native {
                provider: ProviderKind::Groq,
                model: "m".into(),
                raw: raw.clone(),
            };
            let res = s.push(&f.db, Role::Assistant, vec![text("a")], Some(native), T0);
            assert!(
                matches!(res, Err(SessionError::Invalid(_))),
                "{raw}: {res:?}"
            );
            assert!(rows(&f, s.id()).is_empty(), "{raw}");
            assert!(s.turns().is_empty(), "{raw}");
        }
    }

    #[test]
    fn push_rechaza_una_imagen_vacia() {
        let f = fixture();
        let mut s = new_session(&f, Channel::Text, vec![]);
        let vacia = Part::Image {
            mime: "image/png".into(),
            data: Arc::from(Vec::new()),
        };
        let res = s.push(&f.db, Role::User, vec![text("mira"), vacia], None, T0);
        assert!(matches!(res, Err(SessionError::Invalid(_))), "{res:?}");
        assert!(rows(&f, s.id()).is_empty());
        assert!(s.turns().is_empty());
    }

    /// Cada rechazo de un resultado dice cuál fue y con qué id, saneado.
    #[test]
    fn rechazos_de_resultados_nombran_el_motivo_y_el_id() {
        let casos = [
            (
                vec![],
                vec![result("c9\u{202E}\n")],
                "para una llamada que no se pidió: c9",
            ),
            (
                vec![result("c1")],
                vec![result("c1")],
                "para una llamada ya respondida: c1",
            ),
            (
                vec![],
                vec![result("c1"), result("c1")],
                "repetido en el turno: c1",
            ),
        ];
        for (previos, nuevo, esperado) in casos {
            let f = fixture();
            let mut s = new_session(&f, Channel::Text, vec![]);
            s.push(&f.db, Role::User, vec![text("a")], None, T0)
                .expect("push");
            s.push(&f.db, Role::Assistant, vec![call("c1")], None, T0)
                .expect("push");
            if !previos.is_empty() {
                s.push(&f.db, Role::Tool, previos, None, T0).expect("push");
            }
            match s.push(&f.db, Role::Tool, nuevo, None, T0) {
                Err(SessionError::Invalid(m)) => {
                    assert!(m.contains(esperado), "{m:?} no contiene {esperado:?}");
                    assert!(!m.contains(['\u{202E}', '\n']), "id sin sanear: {m:?}");
                }
                other => panic!("se esperaba Invalid, salió {other:?}"),
            }
        }
    }

    // ---- PN2a: retomar sesión (Session::load) ----

    /// Inserta una sesión cruda (sin pasar por `Session::new`), con `tools_json` arbitrario.
    fn insert_session_raw(f: &Fixture, channel: &str, tools_json: &str) -> i64 {
        let conn = Connection::open(&f.path).expect("abrir");
        conn.execute(
            "INSERT INTO sessions(started_at, channel, system_prompt, tools_json) \
             VALUES (?1, ?2, ?3, ?4)",
            rusqlite::params![T0, channel, "Eres Dayana.", tools_json],
        )
        .expect("insertar sesión");
        conn.last_insert_rowid()
    }

    /// Inserta un turno crudo (sin pasar por `Session::push`), con `parts_json` arbitrario.
    fn insert_turn_raw(f: &Fixture, session: i64, seq: i64, role: &str, parts_json: &str) {
        let conn = Connection::open(&f.path).expect("abrir");
        conn.execute(
            "INSERT INTO turns(session_id, seq, role, parts_json, created_at) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![session, seq, role, parts_json, T0],
        )
        .expect("insertar turno");
    }

    /// Una sesión de texto válida con un turno de cada rol (usuario, asistente con llamada,
    /// resultado). No está cortada, pero acaba en `tool`: con el MEDIO de la ronda 1, `load` le
    /// añade el marcador `[respuesta cancelada]` (un `user` tras `tool` haría 400 en
    /// Gemini/Anthropic). `load` devuelve 4 turnos.
    fn valid_text_session(f: &Fixture) -> Session {
        let mut s = new_session(f, Channel::Text, vec![spec("run")]);
        s.push(&f.db, Role::User, vec![text("hola")], None, T0)
            .expect("user");
        s.push(
            &f.db,
            Role::Assistant,
            vec![text("m1"), call("c1")],
            None,
            T0,
        )
        .expect("assistant");
        s.push(&f.db, Role::Tool, vec![result("c1")], None, T0)
            .expect("tool");
        s
    }

    /// Sesión de texto realmente terminada (usuario, asistente con texto, sin llamadas): `load`
    /// no le añade nada. Para tests de `next_seq` y de "no escribe".
    fn finished_text_session(f: &Fixture) -> Session {
        let mut s = new_session(f, Channel::Text, vec![spec("run")]);
        s.push(&f.db, Role::User, vec![text("hola")], None, T0)
            .expect("user");
        s.push(&f.db, Role::Assistant, vec![text("respuesta")], None, T0)
            .expect("assistant");
        s
    }

    #[test]
    fn load_roundtrips_a_valid_text_session() {
        let f = fixture();
        let s = finished_text_session(&f);
        let loaded = Session::load(&f.db, s.id()).expect("load");
        assert_eq!(loaded.id(), s.id());
        assert_eq!(loaded.channel(), Channel::Text);
        assert_eq!(loaded.system_prompt(), "Eres Dayana.");
        assert_eq!(loaded.tools(), s.tools());
        assert_eq!(loaded.turns().len(), 2);
        assert_eq!(loaded.turns()[0].role, Role::User);
        assert_eq!(loaded.turns()[1].role, Role::Assistant);
        // `next_seq` = MAX(seq)+1 = 2 (los turnos guardados son 0, 1).
        assert_eq!(loaded.next_seq, 2);
    }

    #[test]
    fn load_rejects_an_invalid_tool_name_in_tools_json_without_writing() {
        let f = fixture();
        // La BD solo valida que `tools_json` sea JSON válido (`json_valid`), no que los nombres
        // pasen `valid_tool_name`. Se inserta una sesión con un nombre inválido directamente.
        let bad_tools = serde_json::to_string(&[spec("nombre inválido!")]).expect("json");
        let session = insert_session_raw(&f, "text", &bad_tools);
        insert_turn_raw(
            &f,
            session,
            0,
            "user",
            &serde_json::to_string(&[text("hola")]).expect("p"),
        );
        let before = rows(&f, SessionId(session));
        let err = Session::load(&f.db, SessionId(session)).expect_err("debe rechazar");
        assert!(
            matches!(err, TurnError::Refused(_)),
            "se esperaba Refused, salió {err:?}"
        );
        assert_eq!(
            rows(&f, SessionId(session)),
            before,
            "la BD no cambia al rechazar"
        );
    }

    #[test]
    fn load_rejects_a_call_without_result_before_the_next_non_tool_turn() {
        let f = fixture();
        let mut s = new_session(&f, Channel::Text, vec![spec("run")]);
        s.push(&f.db, Role::User, vec![text("hola")], None, T0)
            .expect("user");
        s.push(&f.db, Role::Assistant, vec![call("c1")], None, T0)
            .expect("assistant");
        // `push` permite un `user` tras un asistente con llamada sin respuesta (es una invariant
        // de sesión, no de turno). Pero al retomar debe rechazarse: la llamada c1 no tuvo
        // resultado antes del siguiente turno no `tool`.
        s.push(&f.db, Role::User, vec![text("chau")], None, T0)
            .expect("user");
        let before = rows(&f, s.id());
        let err = Session::load(&f.db, s.id()).expect_err("debe rechazar");
        assert!(
            matches!(err, TurnError::Refused(_)),
            "se esperaba Refused, salió {err:?}"
        );
        assert_eq!(rows(&f, s.id()), before, "la BD no cambia al rechazar");
    }

    #[test]
    fn load_rejects_invalid_parts_json_without_writing() {
        let f = fixture();
        // `"{}"` es JSON válido (pasa el CHECK `json_valid`) pero no deserializa como `Vec<Part>`
        // (es un objeto, no un array). `validate_for_resume` lo rechaza.
        let session = insert_session_raw(&f, "text", "[]");
        insert_turn_raw(
            &f,
            session,
            0,
            "user",
            &serde_json::to_string(&[text("hola")]).expect("p"),
        );
        insert_turn_raw(&f, session, 1, "assistant", "{}");
        let before = rows(&f, SessionId(session));
        let err = Session::load(&f.db, SessionId(session)).expect_err("debe rechazar");
        assert!(matches!(err, TurnError::Refused(_)));
        assert_eq!(rows(&f, SessionId(session)), before);
    }

    // El rol y el canal de una sesión están protegidos por CHECKs de la BD (`role IN (...)`,
    // `channel IN (...)`): no se puede insertar un valor fuera de la lista, así que no se puede
    // probar el rechazo de `validate_for_resume` para esos casos con datos reales. El canal
    // `meet_summary` SÍ pasa el CHECK (es un canal válido) pero no es retomable:

    #[test]
    fn load_rejects_a_non_resumable_channel_without_writing() {
        let f = fixture();
        // `meet_summary` pasa el CHECK de la BD pero no es retomable (solo `text` y `voice`).
        let session = insert_session_raw(&f, "meet_summary", "[]");
        insert_turn_raw(
            &f,
            session,
            0,
            "user",
            &serde_json::to_string(&[text("hola")]).expect("p"),
        );
        let before = rows(&f, SessionId(session));
        let err = Session::load(&f.db, SessionId(session)).expect_err("debe rechazar");
        assert!(matches!(err, TurnError::Refused(_)));
        assert_eq!(rows(&f, SessionId(session)), before);
    }

    /// Sesión cortada: el asistente hizo dos llamadas (c1, c2), solo c1 tuvo resultado. Al cargar,
    /// `close_cut_on_load` debe añadir `cancelado` para c2 y luego `[respuesta cancelada]`, todo
    /// por `push` (con `seq` consecutivos).
    #[test]
    fn load_closes_a_cut_assistant_turn_with_cancelado_and_marker() {
        let f = fixture();
        let mut s = new_session(&f, Channel::Text, vec![spec("run")]);
        s.push(&f.db, Role::User, vec![text("hola")], None, T0)
            .expect("user");
        s.push(
            &f.db,
            Role::Assistant,
            vec![text("m1"), call("c1"), call("c2")],
            None,
            T0,
        )
        .expect("assistant");
        s.push(&f.db, Role::Tool, vec![result("c1")], None, T0)
            .expect("tool c1");
        // c2 queda sin respuesta → sesión cortada.

        let before = rows(&f, s.id());
        assert_eq!(before.len(), 3);
        let loaded = Session::load(&f.db, s.id()).expect("load");
        // 3 turnos originales + 1 `cancelado` (c2) + 1 `[respuesta cancelada]`.
        let after = rows(&f, s.id());
        assert_eq!(after.len(), 5, "se añaden el cierre del cortado");
        let roles: Vec<&str> = after.iter().map(|r| r.1.as_str()).collect();
        assert_eq!(
            roles,
            ["user", "assistant", "tool", "tool", "assistant"],
            "el cierre va: cancelado, luego marcador"
        );
        // El `cancelado` responde a c2 (la que faltaba).
        let cancel_parts: Vec<Part> = serde_json::from_str(&after[3].2).expect("json");
        assert_eq!(cancel_parts, vec![cancelled_result("c2")]);
        // El marcador `[respuesta cancelada]`.
        let marker_parts: Vec<Part> = serde_json::from_str(&after[4].2).expect("json");
        assert_eq!(marker_parts, vec![text("[respuesta cancelada]")]);
        // `next_seq` tras el cierre = 5 (turnos 0..4).
        assert_eq!(loaded.next_seq, 5);
    }

    /// ALTO ronda 2: si una escritura del cierre al cargar falla a medias, la transacción se
    /// deshace entera, incluidos los `cancelado` ya escritos (`close_cut_on_load`). Se fuerza el
    /// fallo del marcador con un disparador que aborta solo esa fila, después de que ya se haya
    /// escrito el `cancelado`. Sin el `rollback_tx`, la transacción queda abierta y la escritura
    /// siguiente no se confirma (la segunda conexión no la ve).
    #[test]
    fn load_rolls_back_the_closure_when_a_later_write_fails() {
        let f = fixture();
        let mut s = new_session(&f, Channel::Text, vec![spec("run")]);
        s.push(&f.db, Role::User, vec![text("hola")], None, T0)
            .expect("user");
        s.push(
            &f.db,
            Role::Assistant,
            vec![call("c1"), call("c2")],
            None,
            T0,
        )
        .expect("assistant");
        s.push(&f.db, Role::Tool, vec![result("c1")], None, T0)
            .expect("tool c1");
        // c2 queda sin respuesta: el cierre escribirá `cancelado` (c2) y luego el marcador.
        let before = rows(&f, s.id());
        assert_eq!(before.len(), 3);
        // El disparador solo aborta el marcador (asistente con `[respuesta cancelada]`), no el
        // `cancelado` (rol tool) que se escribe antes: así se comprueba que ese `cancelado` ya
        // escrito también se deshace.
        {
            let conn = Connection::open(&f.path).expect("abrir");
            conn.execute_batch(
                "CREATE TRIGGER fail_marker BEFORE INSERT ON turns \
                 WHEN NEW.role = 'assistant' AND NEW.parts_json LIKE '%respuesta cancelada%' \
                 BEGIN SELECT RAISE(ABORT, 'fallo forzado del marcador'); END;",
            )
            .expect("crear disparador");
        }
        let err = Session::load(&f.db, s.id()).expect_err("el cierre debe fallar");
        assert!(
            matches!(err, TurnError::Internal),
            "se esperaba Internal, salió {err:?}"
        );
        // La sesión sigue con sus 3 turnos originales: el cierre se deshace entero.
        assert_eq!(rows(&f, s.id()), before, "el cierre se deshace entero");
        // Una `push` normal después se confirma y la ve una segunda conexión. Solo pasa si la
        // transacción anterior quedó cerrada; sin el `rollback_tx`, la `insert` se quedaría
        // dentro de la transacción abierta y la segunda conexión no la vería.
        s.push(&f.db, Role::User, vec![text("después")], None, T0)
            .expect("push tras el fallo");
        let after = rows(&f, s.id());
        assert_eq!(
            after.len(),
            before.len() + 1,
            "la escritura siguiente se confirma"
        );
        assert_eq!(
            after.last().expect("fila").2,
            r#"[{"type":"text","data":"después"}]"#
        );
    }

    /// MEDIO ronda 2: una sesión que acaba en `user` (quedó sin respuesta) recibe solo el
    /// marcador `[respuesta cancelada]`, sin ningún `cancelado` (no hay llamadas pendientes).
    #[test]
    fn load_adds_only_the_cancelled_marker_when_a_session_ends_in_user() {
        let f = fixture();
        let mut s = new_session(&f, Channel::Text, vec![spec("run")]);
        s.push(&f.db, Role::User, vec![text("hola")], None, T0)
            .expect("user");
        s.push(&f.db, Role::Assistant, vec![text("m1")], None, T0)
            .expect("assistant");
        s.push(&f.db, Role::User, vec![text("otra pregunta")], None, T0)
            .expect("user");
        let before = rows(&f, s.id());
        assert_eq!(before.len(), 3);
        let loaded = Session::load(&f.db, s.id()).expect("load");
        let after = rows(&f, s.id());
        // 3 turnos originales + 1 solo marcador (sin `cancelado`).
        assert_eq!(after.len(), 4, "se añade solo el marcador");
        let roles: Vec<&str> = after.iter().map(|r| r.1.as_str()).collect();
        assert_eq!(roles, ["user", "assistant", "user", "assistant"]);
        let marker_parts: Vec<Part> = serde_json::from_str(&after[3].2).expect("json");
        assert_eq!(marker_parts, vec![text("[respuesta cancelada]")]);
        assert_eq!(loaded.next_seq, 4);
    }

    /// Una sesión que no está cortada (el último turno es un asistente sin llamadas) no añade
    /// turnos de cierre al cargar.
    #[test]
    fn load_leaves_a_finished_session_alone() {
        let f = fixture();
        let s = finished_text_session(&f);
        let before = rows(&f, s.id());
        let _loaded = Session::load(&f.db, s.id()).expect("load");
        let after = rows(&f, s.id());
        assert_eq!(after.len(), before.len(), "no se añade ningún turno");
    }

    /// MEDIO ronda 1: una sesión que acaba en `tool` con todos sus resultados recibe el marcador
    /// `[respuesta cancelada]` al cargar, porque un `user` tras `tool` haría 400 en
    /// Gemini/Anthropic. Sin el marcador, el retomar rompería la alternancia.
    #[test]
    fn load_adds_a_marker_when_a_session_ends_in_tool() {
        let f = fixture();
        let s = valid_text_session(&f); // acaba en tool con su resultado
        let before = rows(&f, s.id());
        assert_eq!(before.len(), 3);
        let loaded = Session::load(&f.db, s.id()).expect("load");
        let after = rows(&f, s.id());
        // 3 turnos originales + 1 marcador `[respuesta cancelada]`.
        assert_eq!(after.len(), 4, "se añade el marcador tras un tool");
        let roles: Vec<&str> = after.iter().map(|r| r.1.as_str()).collect();
        assert_eq!(
            roles,
            ["user", "assistant", "tool", "assistant"],
            "el marcador va como asistente"
        );
        let marker_parts: Vec<Part> = serde_json::from_str(&after[3].2).expect("json");
        assert_eq!(marker_parts, vec![text("[respuesta cancelada]")]);
        assert_eq!(loaded.next_seq, 4);
    }

    /// Tras cargar una sesión, `push` usa `next_seq = MAX(seq)+1`, así que no choca con
    /// `UNIQUE(session_id, seq)`.
    #[test]
    fn load_next_seq_uses_max_plus_one() {
        let f = fixture();
        let s = finished_text_session(&f);
        let mut loaded = Session::load(&f.db, s.id()).expect("load");
        // El siguiente `push` debe usar seq=2 (los turnos guardados son 0, 1).
        let t = loaded
            .push(&f.db, Role::User, vec![text("otro")], None, T0)
            .expect("push");
        assert_eq!(t.seq, 2);
        // Y el siguiente, 3.
        let t = loaded
            .push(&f.db, Role::Assistant, vec![text("r")], None, T0)
            .expect("push");
        assert_eq!(t.seq, 3);
    }

    /// ALTO ronda 1: `next_seq` es `MAX(seq)+1`, no el número de turnos. Con huecos (0, 5) el
    /// siguiente es 6; usar `len()` daría 2 y la BD lo aceptaría en silencio, dejando el orden mal.
    #[test]
    fn load_next_seq_uses_max_plus_one_with_seq_gaps() {
        let f = fixture();
        let session = insert_session_raw(&f, "text", "[]");
        insert_turn_raw(
            &f,
            session,
            0,
            "user",
            &serde_json::to_string(&[text("hola")]).expect("p"),
        );
        insert_turn_raw(
            &f,
            session,
            5,
            "assistant",
            &serde_json::to_string(&[text("respuesta")]).expect("p"),
        );
        let mut loaded = Session::load(&f.db, SessionId(session)).expect("load");
        assert_eq!(loaded.next_seq, 6, "MAX(seq)+1, no el número de turnos");
        let t = loaded
            .push(&f.db, Role::User, vec![text("r")], None, T0)
            .expect("push sin choque de UNIQUE");
        assert_eq!(t.seq, 6);
        let seqs: Vec<i64> = rows(&f, SessionId(session))
            .into_iter()
            .map(|r| r.0)
            .collect();
        assert_eq!(seqs, [0, 5, 6], "no se reutiliza ni se pisa un seq");
    }

    /// MEDIO ronda 1: el tope de 1 MiB se mide en bytes UTF-8. Con multibyte, el número de
    /// caracteres queda por debajo y el de bytes por encima: se rechaza sin escribir.
    #[test]
    fn load_rejects_a_multibyte_session_over_one_mib_without_writing() {
        let f = fixture();
        let session = insert_session_raw(&f, "text", "[]");
        // 600 000 «ñ» = 1 200 000 bytes (> 1 MiB), 600 000 caracteres.
        let long = "ñ".repeat(600_000);
        insert_turn_raw(
            &f,
            session,
            0,
            "user",
            &serde_json::to_string(&[text(&long)]).expect("p"),
        );
        let before = rows(&f, SessionId(session));
        let err = Session::load(&f.db, SessionId(session)).expect_err("debe rechazar");
        assert!(matches!(err, TurnError::Refused(_)), "{err:?}");
        assert_eq!(rows(&f, SessionId(session)), before, "la BD no cambia");
    }

    /// MEDIO ronda 1: un nativo con `role != assistant` en la BD se rechaza al retomar (se
    /// reenviaría tal cual al mismo proveedor y daría 400). Sin escribir.
    #[test]
    fn load_rejects_a_native_with_role_user_without_writing() {
        let f = fixture();
        let session = insert_session_raw(&f, "text", "[]");
        insert_turn_raw(
            &f,
            session,
            0,
            "user",
            &serde_json::to_string(&[text("hola")]).expect("p"),
        );
        // Nativo colado en un turno de usuario (el esquema lo impide por columnas, no por rol):
        // el rol no asistente ya lo rechaza, pero aquí se prueba el `raw.role` del nativo.
        let conn = Connection::open(&f.path).expect("abrir");
        conn.execute(
            "INSERT INTO turns(session_id, seq, role, parts_json, created_at, \
             native_provider, native_model, native_json) VALUES (?1, 1, 'assistant', ?2, ?3, \
             'ai_studio', 'm', ?4)",
            rusqlite::params![
                session,
                serde_json::to_string(&[text("respuesta")]).expect("p"),
                T0,
                serde_json::to_string(&json!({"role": "user", "content": "x"})).expect("n")
            ],
        )
        .expect("insertar nativo");
        let before = rows(&f, SessionId(session));
        let err = Session::load(&f.db, SessionId(session)).expect_err("debe rechazar");
        assert!(matches!(err, TurnError::Refused(_)), "{err:?}");
        assert_eq!(rows(&f, SessionId(session)), before, "la BD no cambia");
    }

    /// MEDIO ronda 1: un `user` sin partes (vacío) no es válido al retomar, igual que en `push`.
    #[test]
    fn load_rejects_an_empty_user_turn_without_writing() {
        let f = fixture();
        let session = insert_session_raw(&f, "text", "[]");
        insert_turn_raw(&f, session, 0, "user", "[]");
        let before = rows(&f, SessionId(session));
        let err = Session::load(&f.db, SessionId(session)).expect_err("debe rechazar");
        assert!(matches!(err, TurnError::Refused(_)), "{err:?}");
        assert_eq!(rows(&f, SessionId(session)), before, "la BD no cambia");
    }

    // ---- PN2a ALTO (ronda 1): los nativos del historial cargado (RF-01, ADR-59 de PN.5) ----

    /// Inserta un turno crudo con su nativo ya rellenado (las tres columnas).
    fn insert_turn_raw_native(
        f: &Fixture,
        session: i64,
        seq: i64,
        role: &str,
        parts_json: &str,
        (provider, model, native_json): (&str, &str, &str),
    ) {
        let conn = Connection::open(&f.path).expect("abrir");
        conn.execute(
            "INSERT INTO turns(session_id, seq, role, parts_json, created_at, \
             native_provider, native_model, native_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            rusqlite::params![
                session,
                seq,
                role,
                parts_json,
                T0,
                provider,
                model,
                native_json
            ],
        )
        .expect("insertar turno nativo");
    }

    /// Al mismo (proveedor, modelo) se reenvía el nativo tal cual, byte a byte: la firma de Gemini
    /// y el *thinking* de Claude solo valen para quien los emitió.
    #[test]
    fn resume_same_provider_and_model_resends_native_raw() {
        use crate::providers::openai_compat::build_request;
        let f = fixture();
        let mut s = new_session(&f, Channel::Text, vec![]);
        s.push(&f.db, Role::User, vec![text("hola")], None, T0)
            .expect("user");
        let raw = json!({
            "role": "assistant",
            "content": null,
            "tool_calls": [{
                "id": "c1",
                "type": "function",
                "function": {"name": "run", "arguments": "{\"x\":1}"}
            }],
            "signature": "ZmlybWEtZ2VtaW5p"
        });
        let native = Native {
            provider: ProviderKind::Groq,
            model: "m-x".into(),
            raw: raw.clone(),
        };
        s.push(&f.db, Role::Assistant, vec![call("c1")], Some(native), T0)
            .expect("assistant");
        s.push(&f.db, Role::Tool, vec![result("c1")], None, T0)
            .expect("tool");
        let loaded = Session::load(&f.db, s.id()).expect("load");
        assert_eq!(
            loaded.turns()[1].native.as_ref().expect("nativo").raw,
            raw,
            "el nativo se conserva byte a byte al cargar"
        );
        let body = build_request(&loaded, ProviderKind::Groq, "m-x", false).expect("petición");
        let msgs = body["messages"].as_array().expect("messages");
        let assistant = msgs
            .iter()
            .find(|m| m["role"] == "assistant")
            .expect("asistente");
        assert_eq!(
            assistant, &raw,
            "al mismo proveedor y modelo se reenvía el nativo tal cual"
        );
    }

    /// A otro proveedor (o modelo) se le manda la conversión desde el neutro, no el nativo ajeno.
    #[test]
    fn resume_other_provider_sends_neutral() {
        use crate::providers::openai_compat::build_request;
        let f = fixture();
        let mut s = new_session(&f, Channel::Text, vec![]);
        s.push(&f.db, Role::User, vec![text("hola")], None, T0)
            .expect("user");
        let raw = json!({"role": "assistant", "content": "respuesta nativa", "signature": "firma"});
        let native = Native {
            provider: ProviderKind::Groq,
            model: "m-x".into(),
            raw: raw.clone(),
        };
        s.push(
            &f.db,
            Role::Assistant,
            vec![text("respuesta neutra")],
            Some(native),
            T0,
        )
        .expect("assistant");
        let loaded = Session::load(&f.db, s.id()).expect("load");
        let body =
            build_request(&loaded, ProviderKind::AiStudio, "otro-modelo", false).expect("petición");
        let msgs = body["messages"].as_array().expect("messages");
        let assistant = msgs
            .iter()
            .find(|m| m["role"] == "assistant")
            .expect("asistente");
        assert_ne!(assistant, &raw, "no se reenvía el nativo de otro proveedor");
        assert_eq!(
            assistant["content"], "respuesta neutra",
            "va la conversión desde el neutro: {assistant}"
        );
    }

    /// Un `native_provider` desconocido se carga sin nativo (nadie podría reenviarlo), con `warn!`.
    #[test]
    fn resume_unknown_native_provider_loads_without_native() {
        let f = fixture();
        let session = insert_session_raw(&f, "text", "[]");
        insert_turn_raw(
            &f,
            session,
            0,
            "user",
            &serde_json::to_string(&[text("hola")]).expect("p"),
        );
        insert_turn_raw_native(
            &f,
            session,
            1,
            "assistant",
            &serde_json::to_string(&[text("respuesta")]).expect("p"),
            (
                "proveedor-que-no-existe",
                "m",
                &serde_json::to_string(&json!({"role": "assistant", "content": "x"})).expect("n"),
            ),
        );
        let loaded = Session::load(&f.db, SessionId(session)).expect("carga sin nativo");
        assert_eq!(loaded.turns().len(), 2);
        assert!(
            loaded.turns()[1].native.is_none(),
            "un proveedor desconocido se descarta sin rechazar la sesión"
        );
    }
}
