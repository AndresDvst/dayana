//! Sesión de solo añadir: system prompt y herramientas congelados; los turnos solo se añaden.

use std::sync::Arc;

use dayana_common::db::{Db, NativeTurn};

use super::{Channel, Native, Part, Role, SessionId, Turn};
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
}

/// Los campos son privados: no hay API para editar ni borrar turnos.
#[derive(Debug)]
pub struct Session {
    id: SessionId,
    channel: Channel,
    system_prompt: Arc<str>,
    tools: Arc<[ToolSpec]>,
    turns: Vec<Turn>,
}

impl Session {
    /// `started_at`: ISO-8601 UTC con sufijo `Z`. `compacted_from`: la sesión que esta resume.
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
            turns: Vec::new(),
        })
    }

    /// Guarda el turno y, solo si la BD lo aceptó, lo añade en memoria.
    pub fn push(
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

    pub fn turns(&self) -> &[Turn] {
        &self.turns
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
        let roles = [Role::User, Role::Assistant, Role::Tool];
        for (i, role) in roles.into_iter().enumerate() {
            let t = s
                .push(&f.db, role, vec![Part::Text(format!("m{i}"))], None, T0)
                .expect("push");
            assert_eq!(t.seq, i as u32);
        }
        assert_eq!(s.turns().len(), 3);
        let r = rows(&f, s.id());
        assert_eq!(r.len(), 3);
        for (i, role) in roles.into_iter().enumerate() {
            assert_eq!(r[i].0, i as i64);
            assert_eq!(r[i].1, role.as_str());
            let parts: Vec<Part> = serde_json::from_str(&r[i].2).expect("parts");
            assert_eq!(parts, vec![Part::Text(format!("m{i}"))]);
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
        let parts = vec![
            Part::Text("hola ñandú 🦜 ' \"; DROP".into()),
            Part::ToolCall {
                call_id: "c1".into(),
                name: "run".into(),
                args: json!({"cmd": "ls", "n": 3, "x": null}),
            },
            Part::ToolResult {
                call_id: "c1".into(),
                content: "ok".into(),
                is_error: true,
            },
        ];
        s.push(&f.db, Role::Assistant, parts.clone(), None, T0)
            .expect("push");
        let r = rows(&f, s.id());
        let back: Vec<Part> = serde_json::from_str(&r[0].2).expect("parts");
        assert_eq!(back, parts);
    }

    #[test]
    fn native_some_fills_three_columns() {
        let f = fixture();
        let mut s = new_session(&f, Channel::Text, vec![]);
        let raw = json!({"thought_signature": "abc"});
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
        for role in [Role::User, Role::Assistant, Role::Tool] {
            s.push(&f.db, role, vec![], None, T0)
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
        s.push(&f.db, Role::User, vec![], None, T0).expect("push");
        let id = s.id;
        s.id = SessionId(9999);
        assert!(s.push(&f.db, Role::User, vec![], None, T0).is_err());
        s.id = id;
        let t = s.push(&f.db, Role::User, vec![], None, T0).expect("push");
        assert_eq!(t.seq, 1);
        let seqs: Vec<i64> = rows(&f, s.id()).into_iter().map(|r| r.0).collect();
        assert_eq!(seqs, [0, 1]);
        assert_eq!(s.turns().len(), 2);
    }

    #[test]
    fn image_kept_intact_in_memory_after_placeholder_saved() {
        let f = fixture();
        let mut s = new_session(&f, Channel::Text, vec![]);
        let call = Part::ToolCall {
            call_id: "c1".into(),
            name: "run".into(),
            args: json!({}),
        };
        let parts = vec![Part::Text("a".into()), img(1), call.clone(), img(9)];
        let t = s
            .push(&f.db, Role::User, parts.clone(), None, T0)
            .expect("push");
        assert_eq!(t.parts, parts);
        assert_eq!(s.turns()[0].parts, parts);
        let r = rows(&f, s.id());
        let stored: Vec<Part> = serde_json::from_str(&r[0].2).expect("parts");
        let ph = Part::Text("[imagen]".into());
        assert_eq!(stored, vec![Part::Text("a".into()), ph.clone(), call, ph]);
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
        s.push(&f.db, Role::User, vec![], None, T0).expect("push");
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
        assert_eq!(
            a.push(&f.db, Role::User, vec![], None, T0).expect("a").seq,
            0
        );
        assert_eq!(
            b.push(&f.db, Role::User, vec![], None, T0).expect("b").seq,
            0
        );
        assert_eq!(
            a.push(&f.db, Role::User, vec![], None, T0).expect("a").seq,
            1
        );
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
}
