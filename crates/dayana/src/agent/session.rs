//! Sesión de solo añadir: system prompt y herramientas congelados; los turnos solo se añaden.

use std::collections::HashSet;
use std::sync::Arc;

use dayana_common::db::{Db, NativeTurn};

use super::{Channel, IMAGE_MIMES, Native, Part, Role, SessionId, Turn, valid_tool_name};
use crate::providers::errors::summary;
use crate::tools::ToolSpec;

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
        // shortcut: seq sale de la memoria; no hay rehidratación desde la BD (tras reiniciar se crea siempre una sesión nueva); si se reanuda una sesión, partir de MAX(seq)+1
        let seq = u32::try_from(self.turns.len()).map_err(|_| SessionError::TooManyTurns)?;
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
        if parts.is_empty() {
            return Err(invalid("turno de herramienta vacío"));
        }
        let previous = self.turns.iter().rev().find(|t| t.role != Role::Tool);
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
        let answered: HashSet<&str> = self
            .turns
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

fn invalid(message: &str) -> SessionError {
    SessionError::Invalid(message.into())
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
}
