//! Escrituras del turno: la hora, las sesiones, los turnos y el registro de acciones.

use rusqlite::params;

use super::{
    Approval, Channel, Db, DbError, NativeTurn, NewAction, Outcome, ResumeRows, ResumeTurn,
    StoredTurn,
};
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

    /// Cabeza de la cadena de retomar (ADR-59 de PN.5): el mayor `id` alcanzable desde `id` por
    /// `compacted_from`, porque la continuación siempre tiene un `id` mayor. `None` si `id` no
    /// existe, si su canal no es `text`/`voice` o si no tiene turnos: esas sesiones no se retoman.
    /// `WITH RECURSIVE` corre en la conexión del demonio, no en la escritora de notas (su
    /// autorizador niega `Recursive`).
    pub fn resume_target(&self, id: i64) -> Result<Option<i64>, DbError> {
        Ok(self.conn.query_row(
            "WITH RECURSIVE chain(id, channel) AS ( \
               SELECT id, channel FROM sessions WHERE id = ?1 \
               UNION ALL \
               SELECT s.id, s.channel FROM sessions s JOIN chain c ON s.compacted_from = c.id \
             ) \
             SELECT MAX(id) FROM chain \
             WHERE channel IN ('text','voice') \
               AND EXISTS (SELECT 1 FROM turns WHERE session_id = chain.id)",
            [id],
            |r| r.get::<_, Option<i64>>(0),
        )?)
    }

    /// Suma de bytes de `system_prompt` + `tools_json` + todos los `parts_json` + todos los
    /// `native_json` de la sesión `id`, para comprobar el tope de 1 MiB (CC-01) **antes** de
    /// leer los turnos en memoria (ADR-59 de PN.5, R-122). `LENGTH(CAST(... AS BLOB))` cuenta
    /// bytes, no caracteres: el texto multibyte (`ñ`, emojis) cuenta como en UTF-8. Solo lee una
    /// fila; no carga turnos. Llamarla sobre la cabeza que ya validó [`resume_target`].
    pub fn resume_bytes(&self, id: i64) -> Result<i64, DbError> {
        Ok(self.conn.query_row(
            "SELECT LENGTH(CAST(s.system_prompt AS BLOB)) + LENGTH(CAST(s.tools_json AS BLOB)) \
              + COALESCE((SELECT SUM(LENGTH(CAST(parts_json AS BLOB))) FROM turns WHERE session_id = s.id), 0) \
              + COALESCE((SELECT SUM(LENGTH(CAST(native_json AS BLOB))) FROM turns WHERE session_id = s.id), 0) \
              FROM sessions s WHERE s.id = ?1",
            [id],
            |r| r.get(0),
        )?)
    }

    /// La sesión `id` y sus turnos por `seq` para retomarla (ADR-59 de PN.5). El tope de bytes
    /// se comprueba antes con [`resume_bytes`]; esta función ya no lo calcula. Se llama sobre
    /// la cabeza que ya validó [`resume_target`]; si `id` no existe, `query_row` da un error de
    /// SQLite (que la voz de arriba trata como `Internal`).
    pub fn session_for_resume(&self, id: i64) -> Result<ResumeRows, DbError> {
        let (session_id, started_at, channel, system_prompt, tools_json): (
            i64,
            String,
            String,
            String,
            String,
        ) = self.conn.query_row(
            "SELECT s.id, s.started_at, s.channel, s.system_prompt, s.tools_json \
              FROM sessions s WHERE s.id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )?;
        let mut st = self.conn.prepare(
            "SELECT seq, role, parts_json, native_provider, native_model, native_json \
             FROM turns WHERE session_id = ?1 ORDER BY seq",
        )?;
        let turns = st
            .query_map([id], |r| {
                Ok(ResumeTurn {
                    seq: r.get(0)?,
                    role: r.get(1)?,
                    parts_json: r.get(2)?,
                    native_provider: r.get(3)?,
                    native_model: r.get(4)?,
                    native_json: r.get(5)?,
                })
            })?
            .collect::<Result<_, _>>()?;
        Ok(ResumeRows {
            session_id,
            started_at,
            channel,
            system_prompt,
            tools_json,
            turns,
        })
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

    /// Abre una transacción (`BEGIN IMMEDIATE`). Los `insert_turn` siguientes van en ella hasta
    /// [`commit_tx`] o [`rollback_tx`]. Para agrupar los `cancelado` y el marcador del cierre de
    /// un turno cortado al cargar (ADR-59 de PN.5): si uno falla, ninguno se queda a medias.
    pub fn begin_tx(&self) -> Result<(), DbError> {
        self.conn.execute_batch("BEGIN IMMEDIATE")?;
        Ok(())
    }

    /// Cierra la transacción abierta con [`begin_tx`].
    pub fn commit_tx(&self) -> Result<(), DbError> {
        self.conn.execute_batch("COMMIT")?;
        Ok(())
    }

    /// Descarta la transacción abierta con [`begin_tx`].
    pub fn rollback_tx(&self) -> Result<(), DbError> {
        self.conn.execute_batch("ROLLBACK")?;
        Ok(())
    }
}
