//! Notas y recordatorios.

use rusqlite::{Transaction, TransactionBehavior, params};

use super::types::NOTES_ASKED;
use super::{Db, DbError, NOTES_SHOWN, NOTES_WINDOW_SHOWN, NewNote, NotePage, Page, StoredNote};

impl Db {
    /// Guarda una nota y devuelve su id. `remind_local` pasa de hora local a UTC con SQLite; si esa
    /// hora local no existe o no es válida (no vuelve a ser la misma), da `InvalidReminder` y no se
    /// guarda nada.
    pub fn insert_note(&self, n: &NewNote<'_>) -> Result<i64, DbError> {
        let remind_at = match n.remind_local {
            Some(local) => Some(self.local_to_utc(local)?),
            None => None,
        };
        // `updated_at` empieza igual que `created_at` (N4).
        self.conn.execute(
            "INSERT INTO notes(created_at, updated_at, title, body, remind_at, source, about_user) \
             VALUES (?1, ?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                n.created_at,
                n.title,
                n.body,
                remind_at,
                n.source.as_sql(),
                n.about_user
            ],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// `AAAA-MM-DDTHH:MM:SSZ` de una hora local `AAAA-MM-DD HH:MM`. La ida y vuelta rechaza lo que
    /// SQLite normaliza en silencio (el 30 de febrero pasa a marzo) y las horas que no existen por el
    /// cambio de hora (N3).
    // shortcut: la hora repetida del otoño (p. ej. 02:30 dos veces) vuelve igual con los dos instantes, así que pasa y SQLite elige uno sin avisar; preguntar cuál si un recordatorio cae en la hora repetida del otoño y el usuario lo nota.
    fn local_to_utc(&self, local: &str) -> Result<String, DbError> {
        let (utc, back): (Option<String>, Option<String>) = self.conn.query_row(
            "SELECT u, strftime('%Y-%m-%d %H:%M', u, 'localtime') \
             FROM (SELECT strftime('%Y-%m-%dT%H:%M:%SZ', ?1, 'utc') AS u)",
            params![local],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        match (utc, back) {
            (Some(utc), Some(back)) if back == local => Ok(utc),
            _ => Err(DbError::InvalidReminder),
        }
    }

    /// Las [`NOTES_SHOWN`] últimas notas, de la más nueva a la más vieja, y si hay más.
    pub fn list_notes(&self) -> Result<NotePage, DbError> {
        let notes = self.query_notes(
            "SELECT id, created_at, title, body, \
             strftime('%Y-%m-%d %H:%M', remind_at, 'localtime'), about_user \
             FROM notes ORDER BY id DESC LIMIT ?1",
            params![NOTES_ASKED],
        )?;
        Ok(page(notes))
    }

    /// Notas cuyo título o cuerpo contiene `query` (`%`, `_` y `\` valen tal cual): las
    /// [`NOTES_SHOWN`] más nuevas, y si hay más.
    // shortcut: `LIKE` solo ignora mayúsculas en ASCII («Ñ» no encuentra «ñ», «É» no encuentra «é»); usar una columna normalizada o FTS5 si el usuario busca con tildes en mayúscula.
    pub fn search_notes(&self, query: &str) -> Result<NotePage, DbError> {
        let pattern = format!("%{}%", escape_like(query));
        let notes = self.query_notes(
            r"SELECT id, created_at, title, body,
              strftime('%Y-%m-%d %H:%M', remind_at, 'localtime'), about_user
              FROM notes WHERE title LIKE ?1 ESCAPE '\' OR body LIKE ?1 ESCAPE '\'
              ORDER BY id DESC LIMIT ?2",
            params![pattern, NOTES_ASKED],
        )?;
        Ok(page(notes))
    }

    /// Solo las notas marcadas `about_user`, de la más nueva a la más vieja.
    // shortcut: como mucho 50, de sobra para el bloque de 300 tokens del prompt (N7); subirlo si ese tope crece.
    pub fn about_user_notes(&self) -> Result<Vec<StoredNote>, DbError> {
        self.query_notes(
            "SELECT id, created_at, title, body, \
             strftime('%Y-%m-%d %H:%M', remind_at, 'localtime'), about_user \
             FROM notes WHERE about_user = 1 ORDER BY id DESC LIMIT 50",
            params![],
        )
    }

    /// Las [`NOTES_WINDOW_SHOWN`] notas más recientes para la página de Notas, y si hay más.
    pub fn window_notes(&self) -> Result<Page<StoredNote>, DbError> {
        let notes = self.query_notes(
            "SELECT id, created_at, title, body, \
             strftime('%Y-%m-%d %H:%M', remind_at, 'localtime'), about_user \
             FROM notes ORDER BY id DESC LIMIT ?1",
            params![NOTES_WINDOW_SHOWN + 1],
        )?;
        Ok(Page::cut(notes, NOTES_WINDOW_SHOWN))
    }

    /// Cambia la nota `id` desde la ventana, en `IMMEDIATE`; `false` si ya no existe. Un aviso
    /// distinto (también quitarlo o ponerlo) vuelve a `reminded = 0`; el mismo no lo toca.
    /// `created_at` y `source` no cambian. Un aviso inválido da `InvalidReminder` antes de
    /// escribir nada.
    pub fn update_note(
        &self,
        id: i64,
        title: &str,
        body: &str,
        remind_local: Option<&str>,
        about_user: bool,
        updated_at: &str,
    ) -> Result<bool, DbError> {
        let remind_at = match remind_local {
            Some(local) => Some(self.local_to_utc(local)?),
            None => None,
        };
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        // En un `UPDATE`, todas las expresiones leen la fila de antes: `remind_at IS ?4` compara
        // con el aviso viejo.
        let changed = tx.execute(
            "UPDATE notes SET title = ?2, body = ?3, about_user = ?5, updated_at = ?6, \
             reminded = CASE WHEN remind_at IS ?4 THEN reminded ELSE 0 END, remind_at = ?4 \
             WHERE id = ?1",
            params![id, title, body, remind_at, about_user, updated_at],
        )?;
        tx.commit()?;
        Ok(changed == 1)
    }

    /// Los recordatorios vencidos (`remind_at <= now_utc`, aún sin avisar), por orden de
    /// `remind_at` y de `id`, ya marcados `reminded = 1` en la misma transacción `IMMEDIATE`: si
    /// falla (p. ej. `Busy`), no se marca nada y el tic siguiente lo reintenta. Solo toca
    /// `reminded`, así que no pisa lo que guarde la ventana (`updated_at` sigue igual).
    // shortcut: sin índice, cada tic recorre `notes` entera; crear `ON notes(remind_at) WHERE reminded = 0` si las notas pasan de unos miles.
    pub fn take_due_reminders(&self, now_utc: &str) -> Result<Vec<(i64, String)>, DbError> {
        // Sin cerrojo de escritura (WAL): casi todos los tics no hay nada y no se toma el IMMEDIATE.
        let any: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM notes WHERE reminded = 0 AND remind_at <= ?1)",
            [now_utc],
            |r| r.get(0),
        )?;
        if !any {
            return Ok(Vec::new());
        }
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        let due = {
            let mut stmt = tx.prepare(
                "SELECT id, title FROM notes WHERE reminded = 0 AND remind_at <= ?1 \
                 ORDER BY remind_at, id",
            )?;
            let rows = stmt.query_map([now_utc], |r| Ok((r.get(0)?, r.get(1)?)))?;
            rows.collect::<Result<Vec<(i64, String)>, _>>()?
        };
        // El mismo `WHERE` dentro del `IMMEDIATE`: nadie más escribe entre las dos sentencias.
        tx.execute(
            "UPDATE notes SET reminded = 1 WHERE reminded = 0 AND remind_at <= ?1",
            [now_utc],
        )?;
        tx.commit()?;
        Ok(due)
    }

    /// Borra la nota `id` desde la ventana, en `IMMEDIATE`; `false` si ya no existía.
    pub fn delete_note(&self, id: i64) -> Result<bool, DbError> {
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        let deleted = tx.execute("DELETE FROM notes WHERE id = ?1", [id])?;
        tx.commit()?;
        Ok(deleted == 1)
    }

    /// Ejecuta una consulta cuyas columnas son las de `StoredNote`, en su orden.
    fn query_notes(
        &self,
        sql: &str,
        args: impl rusqlite::Params,
    ) -> Result<Vec<StoredNote>, DbError> {
        let mut st = self.conn.prepare(sql)?;
        let rows = st.query_map(args, |r| {
            Ok(StoredNote {
                id: r.get(0)?,
                created_at: r.get(1)?,
                title: r.get(2)?,
                body: r.get(3)?,
                remind_local: r.get(4)?,
                about_user: r.get(5)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}

/// Las [`NOTES_SHOWN`] primeras de una consulta que pidió una de más.
fn page(mut notes: Vec<StoredNote>) -> NotePage {
    let more = notes.len() > NOTES_SHOWN;
    notes.truncate(NOTES_SHOWN);
    NotePage { notes, more }
}

/// Escapa `\`, `%` y `_` para un `LIKE ? ESCAPE '\'`.
pub(super) fn escape_like(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(c, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}
