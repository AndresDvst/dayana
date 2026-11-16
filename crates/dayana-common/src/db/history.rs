//! Lecturas para la ventana: la conversación, el historial y el registro de acciones.

use rusqlite::{OptionalExtension, params};

use super::{
    ACTIONS_SHOWN, ActionRow, Db, DbError, HISTORY_SHOWN, Page, SessionRow, ShownRole, ShownTurn,
};

/// `kind` de la parte `p` (una fila de `json_each(parts_json)`): `text`, `tool` o `skip` (de tipo
/// desconocido o mal formada), o NULL si el turno no tiene partes (`p.type` NULL, por el `LEFT
/// JOIN`). Las guardas de `p.type` van antes de `->>`, que falla sobre lo que no es objeto.
macro_rules! part_kind {
    () => {
        "CASE
             WHEN p.type IS NULL THEN NULL
             WHEN p.type IS NOT 'object' THEN 'skip'
             ELSE CASE p.value ->> '$.type'
                 WHEN 'text' THEN
                     CASE json_type(p.value, '$.data') WHEN 'text' THEN 'text' ELSE 'skip' END
                 WHEN 'tool_call' THEN
                     CASE json_type(p.value, '$.data.name') WHEN 'text' THEN 'tool' ELSE 'skip' END
                 ELSE 'skip'
             END
         END"
    };
}

/// El texto de la parte `p` si es `text` y el nombre si es `tool`; solo se lee cuando
/// [`part_kind!`] no es `skip`. Las dos necesitan el alias `p` de `json_each(…) p` en la consulta.
macro_rules! part_value {
    () => {
        "CASE WHEN p.type = 'object' THEN
             CASE p.value ->> '$.type'
                 WHEN 'text' THEN p.value ->> '$.data'
                 WHEN 'tool_call' THEN p.value ->> '$.data.name'
             END
         END"
    };
}

impl Db {
    /// La conversación más reciente de texto o de voz (D-16); `None` si no hay ninguna. Las de
    /// compactación y los resúmenes de Meet no son conversaciones.
    pub fn latest_session(&self) -> Result<Option<i64>, DbError> {
        // `ORDER BY id DESC LIMIT 1` y no `MAX(id)`: baja por la clave primaria y para en la primera.
        Ok(self
            .conn
            .query_row(
                "SELECT id FROM sessions WHERE channel IN ('text', 'voice') ORDER BY id DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// Los turnos `user` y `assistant` de la sesión, por `seq`, como los muestra la ventana; los
    /// `tool` no salen. Vacío si la sesión no existe o no tiene turnos. Una parte que no se puede
    /// mostrar no tumba la lectura: se salta y se cuenta en `skipped`.
    pub fn conversation_turns(&self, session_id: i64) -> Result<Vec<ShownTurn>, DbError> {
        // Una fila por parte, en el orden del arreglo, o una con `kind` NULL si el turno no tiene
        // partes (`p.type` NULL).
        let mut st = self.conn.prepare(concat!(
            "SELECT
                 t.id,
                 t.role = 'user',
                 datetime(t.created_at, 'localtime'),
                 ",
            part_kind!(),
            ",
                 ",
            part_value!(),
            "
             FROM turns t
             LEFT JOIN json_each(t.parts_json) p
             WHERE t.session_id = ?1 AND t.role IN ('user', 'assistant')
             ORDER BY t.seq, p.key"
        ))?;
        let mut rows = st.query([session_id])?;
        let mut shown: Vec<ShownTurn> = Vec::new();
        let mut last_id = None;
        while let Some(r) = rows.next()? {
            let id: i64 = r.get(0)?;
            if last_id != Some(id) {
                last_id = Some(id);
                // El `WHERE` solo deja `user` y `assistant`.
                let role = if r.get(1)? {
                    ShownRole::User
                } else {
                    ShownRole::Assistant
                };
                shown.push(ShownTurn {
                    role,
                    at_local: r.get(2)?,
                    text: String::new(),
                    tools: Vec::new(),
                    skipped: 0,
                });
            }
            let Some(turn) = shown.last_mut() else {
                continue;
            };
            match r.get::<_, Option<String>>(3)?.as_deref() {
                None => {}
                Some("text") => {
                    if !turn.text.is_empty() {
                        turn.text.push('\n');
                    }
                    turn.text.push_str(&r.get::<_, String>(4)?);
                }
                Some("tool") => turn.tools.push(r.get(4)?),
                Some(_) => turn.skipped += 1,
            }
        }
        Ok(shown)
    }

    /// Las [`HISTORY_SHOWN`] sesiones más recientes con algún turno, sin las de compactación, de
    /// la más nueva a la más vieja. Ver [`Db::history_page`], que además dice si hay más.
    pub fn history_sessions(&self) -> Result<Vec<SessionRow>, DbError> {
        self.history_rows(HISTORY_SHOWN)
    }

    /// Como [`Db::history_sessions`], y si quedaron sesiones más antiguas fuera del tope.
    pub fn history_page(&self) -> Result<Page<SessionRow>, DbError> {
        Ok(Page::cut(
            self.history_rows(HISTORY_SHOWN + 1)?,
            HISTORY_SHOWN,
        ))
    }

    /// La vista previa es la primera línea no vacía del texto del primer turno `user` (sus
    /// partes `text` unidas con `\n`, en orden; las partes raras se saltan).
    fn history_rows(&self, limit: i64) -> Result<Vec<SessionRow>, DbError> {
        let mut st = self.conn.prepare(concat!(
            "SELECT
                 s.id,
                 COALESCE(datetime(s.started_at, 'localtime'), s.started_at),
                 s.channel,
                 s.compacted_from,
                 COALESCE((
                     SELECT group_concat(",
            part_value!(),
            ", char(10) ORDER BY p.key)
                     FROM turns t, json_each(t.parts_json) p
                     WHERE t.session_id = s.id AND t.role = 'user'
                       AND t.seq = (SELECT MIN(seq) FROM turns
                                    WHERE session_id = s.id AND role = 'user')
                       AND ",
            part_kind!(),
            " = 'text'
                 ), '')
             FROM sessions s
             WHERE s.channel != 'compaction'
               AND EXISTS (SELECT 1 FROM turns WHERE session_id = s.id)
             ORDER BY s.id DESC
             LIMIT ?1"
        ))?;
        let rows = st.query_map([limit], |r| {
            let text: String = r.get(4)?;
            Ok(SessionRow {
                id: r.get(0)?,
                started_local: r.get(1)?,
                channel: r.get(2)?,
                compacted_from: r.get(3)?,
                // Sin ninguna línea con texto, la vista previa queda vacía.
                preview: text
                    .lines()
                    .find(|line| !line.trim().is_empty())
                    .unwrap_or("")
                    .to_owned(),
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Las [`ACTIONS_SHOWN`] acciones más recientes, de la más nueva a la más vieja. Con
    /// `only_critical`, solo las que pedían aprobación (`approval != 'no_requerida'`), filtradas
    /// antes del tope: las no críticas no tapan a las críticas. Ver [`Db::actions_page`].
    pub fn recent_actions(&self, only_critical: bool) -> Result<Vec<ActionRow>, DbError> {
        self.action_rows(only_critical, ACTIONS_SHOWN)
    }

    /// Como [`Db::recent_actions`], y si quedaron acciones más antiguas fuera del tope.
    pub fn actions_page(&self, only_critical: bool) -> Result<Page<ActionRow>, DbError> {
        Ok(Page::cut(
            self.action_rows(only_critical, ACTIONS_SHOWN + 1)?,
            ACTIONS_SHOWN,
        ))
    }

    fn action_rows(&self, only_critical: bool, limit: i64) -> Result<Vec<ActionRow>, DbError> {
        let mut st = self.conn.prepare(
            "SELECT COALESCE(datetime(ts, 'localtime'), ts), tool, summary, risk, approval,
                    approved_by, outcome, exit_code
             FROM actions
             WHERE NOT ?1 OR approval != 'no_requerida'
             ORDER BY id DESC
             LIMIT ?2",
        )?;
        let rows = st.query_map(params![only_critical, limit], |r| {
            Ok(ActionRow {
                ts_local: r.get(0)?,
                tool: r.get(1)?,
                summary: r.get(2)?,
                risk: r.get(3)?,
                approval: r.get(4)?,
                approved_by: r.get(5)?,
                outcome: r.get(6)?,
                exit_code: r.get(7)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}
