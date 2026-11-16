//! Escrituras del turno: la hora, las sesiones, los turnos y el registro de acciones.

use rusqlite::params;

use super::{Approval, Channel, Db, DbError, NativeTurn, NewAction, Outcome, StoredTurn};
impl Db {
    /// Hora local `AAAA-MM-DD HH:MM` (la zona horaria sale de SQLite, sin otra dependencia).
    pub fn local_now(&self) -> Result<String, DbError> {
        Ok(self.conn.query_row(
            "SELECT strftime('%Y-%m-%d %H:%M','now','localtime')",
            [],
            |r| r.get(0),
        )?)
    }

    /// Hora UTC `AAAA-MM-DDTHH:MM:SSZ`, el formato de `notes.remind_at` (de SQLite, como `local_now`).
    pub fn utc_now(&self) -> Result<String, DbError> {
        Ok(self
            .conn
            .query_row("SELECT strftime('%Y-%m-%dT%H:%M:%SZ','now')", [], |r| {
                r.get(0)
            })?)
    }

    /// Inserta una sesión y devuelve su id.
    pub fn insert_session(
        &self,
        started_at: &str,
        channel: Channel,
        system_prompt: &str,
        tools_json: &str,
        compacted_from: Option<i64>,
    ) -> Result<i64, DbError> {
        self.conn.execute(
            "INSERT INTO sessions(started_at, channel, system_prompt, tools_json, compacted_from) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                started_at,
                channel.as_sql(),
                system_prompt,
                tools_json,
                compacted_from
            ],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// Turnos de la sesión más reciente de `channel`, desde su último turno que no es `tool` hasta el
    /// final, por `seq`; vacío si no hay sesión o no tiene turnos.
    pub fn last_turns(&self, channel: Channel) -> Result<Vec<StoredTurn>, DbError> {
        let mut st = self.conn.prepare(
            "WITH s AS (SELECT MAX(id) AS id FROM sessions WHERE channel = ?1) \
             SELECT session_id, seq, role, parts_json FROM turns \
             WHERE session_id = (SELECT id FROM s) AND seq >= (SELECT MAX(seq) FROM turns \
             WHERE session_id = (SELECT id FROM s) AND role != 'tool') \
             ORDER BY seq",
        )?;
        let rows = st.query_map([channel.as_sql()], |r| {
            Ok(StoredTurn {
                session_id: r.get(0)?,
                seq: r.get(1)?,
                role: r.get(2)?,
                parts_json: r.get(3)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Añade una fila a `actions` (solo añadir) y devuelve su id. Rechaza, sin tocar el esquema, lo
    /// que no puede ocurrir: algo ejecutado (`ok`, `error`, `cancelada`) sin `no_requerida` ni
    /// `aprobada`, algo crítico (`needs_approval`) que llegó a ejecutarse con `no_requerida` (G2 de
    /// F2, TD M4 y N3) o un `exit_code` sin ejecución.
    pub fn insert_action(&self, a: &NewAction<'_>) -> Result<i64, DbError> {
        let ran = match a.outcome {
            Outcome::Ok | Outcome::Error | Outcome::Cancelled => true,
            Outcome::NotExecuted | Outcome::AuthCancelled => false,
        };
        // Un `error` sin código ni duración es un fallo al preparar (un disco ilegible), antes de
        // preguntar ni ejecutar nada: con `no_requerida` es una fila posible aunque sea crítica.
        let launched = match a.outcome {
            Outcome::Ok | Outcome::Cancelled => true,
            Outcome::Error => a.exit_code.is_some() || a.duration_ms.is_some(),
            Outcome::NotExecuted | Outcome::AuthCancelled => false,
        };
        let approved_by = match a.approval {
            Approval::Approved(by) => Some(by.as_sql()),
            Approval::NotRequired if launched && a.needs_approval => {
                return Err(DbError::ImpossibleAction(
                    "crítica ejecutada sin pedir aprobación",
                ));
            }
            Approval::NotRequired => None,
            Approval::Rejected | Approval::Expired | Approval::Cancelled if ran => {
                return Err(DbError::ImpossibleAction("ejecutada sin aprobación"));
            }
            Approval::Rejected | Approval::Expired | Approval::Cancelled => None,
        };
        if a.exit_code.is_some() && !ran {
            return Err(DbError::ImpossibleAction("código de salida sin ejecución"));
        }
        self.conn.execute(
            "INSERT INTO actions(ts, session_id, tool, summary, detail_json, risk, approval, \
             approved_by, outcome, exit_code, duration_ms) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                a.ts,
                a.session_id,
                a.tool,
                a.summary,
                a.detail_json,
                a.risk,
                a.approval.as_sql(),
                approved_by,
                a.outcome.as_sql(),
                a.exit_code,
                a.duration_ms
            ],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// Añade un turno (el historial es de solo añadir) y devuelve su id.
    pub fn insert_turn(
        &self,
        session_id: i64,
        seq: i64,
        role: &str,
        parts_json: &str,
        native: Option<NativeTurn<'_>>,
        created_at: &str,
    ) -> Result<i64, DbError> {
        self.conn.execute(
            "INSERT INTO turns(session_id, seq, role, parts_json, native_provider, native_model, \
             native_json, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                session_id,
                seq,
                role,
                parts_json,
                native.map(|n| n.provider),
                native.map(|n| n.model),
                native.map(|n| n.json),
                created_at
            ],
        )?;
        Ok(self.conn.last_insert_rowid())
    }
}
