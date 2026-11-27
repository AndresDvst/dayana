//! Lecturas para la ventana: la conversación, el historial y el registro de acciones.

use rusqlite::{OptionalExtension, params};

use super::{
    ACTIONS_SHOWN, ActionRow, Db, DbError, HISTORY_SHOWN, Page, SessionRow, ShownRole, ShownTool,
    ShownTurn,
};
use crate::{RESUME_OPEN_PREFIX, SUMMARY_CLOSE, SUMMARY_OPEN};

/// `kind` de la parte `p` (una fila de `json_each(parts_json)`): `text`, `tool`, `attach` (una
/// parte `text` con el marco de un adjunto, ADR-61 punto 9) o `skip` (de tipo desconocido o mal
/// formada), o NULL si el turno no tiene partes (`p.type` NULL, por el `LEFT JOIN`). Las guardas
/// de `p.type` van antes de `->>`, que falla sobre lo que no es objeto. El marco se reconoce con
/// `GLOB`, que distingue mayúsculas (`LIKE` no), por [`ATTACH_OPEN`] y [`ATTACH_CLOSE`]: si
/// cambian, falla `attach_frames_become_one_line_and_typed_lookalikes_stay`.
///
/// [`ATTACH_OPEN`]: crate::ATTACH_OPEN
/// [`ATTACH_CLOSE`]: crate::ATTACH_CLOSE
macro_rules! part_kind {
    () => {
        "CASE
             WHEN p.type IS NULL THEN NULL
             WHEN p.type IS NOT 'object' THEN 'skip'
             ELSE CASE p.value ->> '$.type'
                 WHEN 'text' THEN
                     CASE json_type(p.value, '$.data') WHEN 'text' THEN
                         CASE WHEN p.value ->> '$.data'
                                       GLOB '[[]Archivo adjunto*[[]Fin del archivo adjunto]'
                              THEN 'attach' ELSE 'text' END
                     ELSE 'skip' END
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

/// Un argumento escalar `$key` de la llamada `p` (AR-09b), o NULL si no es texto ni número: un
/// objeto o una lista no se enseñan como JSON crudo. La guarda de `p.type` va antes de
/// `json_type`, que falla sobre lo que no es JSON.
macro_rules! tool_arg {
    ($path:literal) => {
        concat!(
            "CASE WHEN p.type = 'object' AND p.value ->> '$.type' = 'tool_call'
                       AND json_type(p.value, '$.data.args",
            $path,
            "') IN ('text', 'integer', 'real')
                  THEN CAST(p.value ->> '$.data.args",
            $path,
            "' AS TEXT) END"
        )
    };
}

/// Columna 19: si la llamada `p` acabó bien (`0`/`1` de `NOT is_error`), según el primer
/// `tool_result` con su `call_id` en un turno `tool` posterior de la sesión, o NULL si no hay.
/// shortcut: un `call_id` repetido más adelante en la sesión no se distingue (se toma el primer
/// resultado tras la llamada); bastaría si los proveedores lo reusan, mirar el `seq` siguiente.
macro_rules! tool_outcome {
    () => {
        "CASE WHEN p.type = 'object' AND p.value ->> '$.type' = 'tool_call' THEN
             (SELECT NOT (r.value ->> '$.data.is_error')
                FROM turns t2, json_each(t2.parts_json) r
               WHERE t2.session_id = t.session_id AND t2.role = 'tool' AND t2.seq > t.seq
                 AND r.type = 'object' AND r.value ->> '$.type' = 'tool_result'
                 AND r.value ->> '$.data.call_id' = p.value ->> '$.data.call_id'
                 AND json_type(r.value, '$.data.is_error') IN ('true', 'false')
               ORDER BY t2.seq LIMIT 1)
         END"
    };
}

/// Las columnas 6 a 18: los argumentos que dicen qué hizo una llamada, en el orden de los campos
/// de [`ShownTool`](super::ShownTool). Nunca `body`, `content` ni `command`.
macro_rules! tool_args {
    () => {
        concat!(
            tool_arg!(".action"),
            ",\n",
            tool_arg!(".path"),
            ",\n",
            tool_arg!(".dest"),
            ",\n",
            tool_arg!(".name"),
            ",\n",
            tool_arg!(".query"),
            ",\n",
            tool_arg!(".folder"),
            ",\n",
            tool_arg!(".url"),
            ",\n",
            tool_arg!(".email"),
            ",\n",
            tool_arg!(".title"),
            ",\n",
            tool_arg!(".from"),
            ",\n",
            "COALESCE(",
            tool_arg!(".to"),
            ", ",
            tool_arg!(".to[0]"),
            "),\n",
            "CASE WHEN p.type = 'object' AND p.value ->> '$.type' = 'tool_call'
                       AND json_type(p.value, '$.data.args.to') = 'array'
                  THEN max(json_array_length(p.value, '$.data.args.to') - 1, 0) ELSE 0 END,\n",
            tool_arg!(".value"),
            ",\n",
            tool_outcome!()
        )
    };
}

impl Db {
    /// La conversación más reciente de texto o de voz (D-16); `None` si no hay ninguna. Las de
    /// compactación y los resúmenes de Meet no son conversaciones. Es la sesión del **último
    /// turno** guardado (PN2b): una sesión nueva sin turnos posteriores no gana a la que de verdad
    /// se está usando ahora, aunque su `id` sea mayor.
    pub fn latest_session(&self) -> Result<Option<i64>, DbError> {
        // `ORDER BY t.id DESC LIMIT 1` y no `MAX(s.id)`: la que tiene el turno más reciente.
        Ok(self
            .conn
            .query_row(
                "SELECT t.session_id FROM turns t JOIN sessions s ON s.id = t.session_id \
                 WHERE s.channel IN ('text', 'voice') ORDER BY t.id DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// Los turnos `user` y `assistant` de la sesión, por `seq`, como los muestra la ventana; los
    /// `tool` no salen. Vacío si la sesión no existe o no tiene turnos. Una parte que no se puede
    /// mostrar no tumba la lectura: se salta y se cuenta en `skipped`. Si la sesión es una
    /// continuación (`compacted_from`), su primer `user` lleva el marco del resumen y se recorta
    /// (PN2b): la Conversación viva también lo enseña limpio.
    pub fn conversation_turns(&self, session_id: i64) -> Result<Vec<ShownTurn>, DbError> {
        self.conversation_rows(session_id, self.follows_another(session_id)?)
    }

    /// Si la sesión continúa a otra (`compacted_from` no nulo): lleva el marco del resumen en su
    /// primer `user`. `false` también si la sesión no existe.
    fn follows_another(&self, session_id: i64) -> Result<bool, DbError> {
        Ok(self
            .conn
            .query_row(
                "SELECT compacted_from IS NOT NULL FROM sessions WHERE id = ?1",
                [session_id],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(false))
    }

    /// La conversación de `head` y la de sus antecesoras por `compacted_from`, de la más vieja a
    /// la más nueva (PN2b, ADR-59 de PN.5). Corta en [`HISTORY_SHOWN`] turnos y dice si quedaron
    /// más antiguos fuera. Los marcos internos no se enseñan: la nota `RESUME_OPEN` se omite y en
    /// el primer `user` de una continuación solo sale lo escrito tras `SUMMARY_CLOSE`.
    pub fn conversation_chain(&self, head: i64) -> Result<Page<ShownTurn>, DbError> {
        // La cadena hacia atrás, de la más nueva a la más vieja; `depth` acota un ciclo o una
        // cadena muy larga (el esquema no deja cambiar `compacted_from`, pero sí apuntarse a sí).
        // shortcut: más allá de 129 sesiones no se lee ni se avisa «hay más» si caben en el tope;
        // contar la profundidad real si alguna vez hay cadenas así (cada eslabón es un resumen).
        let mut st = self.conn.prepare(
            "WITH RECURSIVE chain(id, compacted_from, depth) AS ( \
               SELECT id, compacted_from, 0 FROM sessions WHERE id = ?1 \
               UNION ALL \
               SELECT s.id, s.compacted_from, c.depth + 1 FROM sessions s \
                 JOIN chain c ON s.id = c.compacted_from \
                 WHERE c.depth < 128 \
             ) \
             SELECT id, compacted_from FROM chain ORDER BY depth",
        )?;
        let sessions: Vec<(i64, Option<i64>)> = st
            .query_map([head], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        let shown = usize::try_from(HISTORY_SHOWN).unwrap_or(usize::MAX);
        // De la más nueva a la más vieja, hasta tener uno de más: lo anterior ya no se enseña.
        let mut seen: Vec<i64> = Vec::new();
        let mut newest_first: Vec<Vec<ShownTurn>> = Vec::new();
        let mut count = 0;
        let mut more = false;
        for (sid, compacted_from) in sessions {
            // Un ciclo vuelve a una sesión ya leída: no se repiten sus turnos.
            if seen.contains(&sid) {
                break;
            }
            seen.push(sid);
            // Toda sesión que continúa a otra lleva el marco del resumen en su primer `user`.
            let rows = self.conversation_rows(sid, compacted_from.is_some())?;
            count += rows.len();
            newest_first.push(rows);
            if count > shown {
                more = true;
                break;
            }
        }
        let mut all: Vec<ShownTurn> = newest_first.into_iter().rev().flatten().collect();
        // Se enseñan los turnos MÁS RECIENTES: se tiran los más antiguos que sobran.
        if all.len() > shown {
            all.drain(..all.len() - shown);
        }
        Ok(Page { rows: all, more })
    }

    /// Los turnos mostrables de una sesión. Con `strip_summary`, al primer `user` se le quita el
    /// marco del resumen (lo que va hasta `SUMMARY_CLOSE`).
    fn conversation_rows(
        &self,
        session_id: i64,
        strip_summary: bool,
    ) -> Result<Vec<ShownTurn>, DbError> {
        // Una fila por parte, en el orden del arreglo, o una con `kind` NULL si el turno no tiene
        // partes (`p.type` NULL).
        let mut st = self.conn.prepare(concat!(
            "SELECT
                 t.id,
                 t.role = 'user',
                 t.created_at,
                 ",
            part_kind!(),
            ",
                 ",
            part_value!(),
            ",
                 COALESCE(p.key IS 0 AND json_array_length(t.parts_json) >= 2, 0),
                 ",
            tool_args!(),
            "
             FROM turns t
             LEFT JOIN json_each(t.parts_json) p
             WHERE t.session_id = ?1 AND t.role IN ('user', 'assistant')
             ORDER BY t.seq, p.key"
        ))?;
        let mut rows = st.query([session_id])?;
        let mut shown: Vec<ShownTurn> = Vec::new();
        let mut last_id = None;
        // El marco del resumen solo va en el primer `user` de la sesión.
        let mut users = 0;
        // La parte anterior fue un adjunto de imagen: su «[imagen]» (lo que guarda `Session::push`
        // en lugar de los bytes) no se enseña, la línea del adjunto ya lo dice.
        let mut image_before = false;
        while let Some(r) = rows.next()? {
            let id: i64 = r.get(0)?;
            let after_image = std::mem::take(&mut image_before) && last_id == Some(id);
            if last_id != Some(id) {
                last_id = Some(id);
                // El `WHERE` solo deja `user` y `assistant`.
                let role = if r.get(1)? {
                    users += 1;
                    ShownRole::User
                } else {
                    ShownRole::Assistant
                };
                shown.push(ShownTurn {
                    role,
                    at_local: r.get(2)?,
                    text: String::new(),
                    calls: Vec::new(),
                    skipped: 0,
                });
            }
            let Some(turn) = shown.last_mut() else {
                continue;
            };
            match r.get::<_, Option<String>>(3)?.as_deref() {
                None => {}
                Some(kind @ ("text" | "attach")) => {
                    let mut part: String = r.get(4)?;
                    let user = turn.role == ShownRole::User;
                    // Un adjunto (ADR-61 punto 9): una línea «Archivo/Imagen/PDF adjunto: nombre»,
                    // nunca el contenido ni la ruta. Sin nombre no es del demonio (lo escribió el
                    // usuario): se enseña tal cual. Solo en `user`: un `assistant` con el marco es
                    // del modelo, y una línea falsa escondería lo que dijo.
                    if user
                        && kind == "attach"
                        && let Some((kind, name)) = crate::attach_part(&part)
                    {
                        image_before = kind == crate::AttachKind::Image;
                        part = crate::attach_line(kind, &name);
                    } else if after_image && part == "[imagen]" {
                        continue;
                    }
                    // La nota de retomar no se enseña (PN2b): el demonio la guarda como la parte 0
                    // de un `user` con al menos otra parte; un mensaje que empiece igual sí sale.
                    let first_of_several: bool = r.get(5)?;
                    if user && first_of_several && part.starts_with(RESUME_OPEN_PREFIX) {
                        continue;
                    }
                    // Solo el primer `user` de una continuación, y solo si empieza por el marco:
                    // un «[Fin del resumen]» escrito después se enseña entero.
                    if strip_summary
                        && user
                        && users == 1
                        && turn.text.is_empty()
                        && part.starts_with(SUMMARY_OPEN)
                    {
                        let after = part
                            .split_once(SUMMARY_CLOSE)
                            .map_or(part.as_str(), |(_, a)| a);
                        part = after.trim_start_matches(['\n', '\r']).to_owned();
                    }
                    if part.is_empty() {
                        continue;
                    }
                    if !turn.text.is_empty() {
                        turn.text.push('\n');
                    }
                    turn.text.push_str(&part);
                }
                Some("tool") => {
                    turn.calls.push(ShownTool {
                        name: r.get(4)?,
                        action: r.get(6)?,
                        path: r.get(7)?,
                        dest: r.get(8)?,
                        target_name: r.get(9)?,
                        query: r.get(10)?,
                        folder: r.get(11)?,
                        url: r.get(12)?,
                        email: r.get(13)?,
                        title: r.get(14)?,
                        from: r.get(15)?,
                        to: r.get(16)?,
                        to_more: r.get(17)?,
                        value: r.get(18)?,
                        ok: r.get(19)?,
                    });
                }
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
    /// partes `text` unidas con `\n`, en orden; las partes raras se saltan). En una continuación
    /// (`compacted_from`), se salta el marco del resumen (PN2b).
    fn history_rows(&self, limit: i64) -> Result<Vec<SessionRow>, DbError> {
        let mut st = self.conn.prepare(concat!(
            "SELECT
                 s.id,
                 s.started_at,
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
            let from: Option<i64> = r.get(3)?;
            // El primer turno de una continuación lleva delante el resumen: la vista previa
            // enseña lo escrito por el usuario, tras el marco (PN2b).
            let body = if from.is_some() {
                text.split_once(SUMMARY_CLOSE)
                    .map_or(text.as_str(), |(_, after)| after)
            } else {
                text.as_str()
            };
            Ok(SessionRow {
                id: r.get(0)?,
                started_local: r.get(1)?,
                channel: r.get(2)?,
                compacted_from: from,
                // Sin ninguna línea con texto, la vista previa queda vacía.
                preview: body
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
            "SELECT ts, tool, summary, risk, approval,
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
