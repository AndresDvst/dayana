//! Los datos de resumen de la ventana (MB-17b, ADR-47 §4, D-65): cuántas notas hay y el próximo
//! recordatorio. Solo leen: valen con el manejador de solo lectura de la ventana.

use rusqlite::{OptionalExtension, params};

use super::{Db, DbError};

/// El próximo recordatorio pendiente; `remind_local` en hora local `AAAA-MM-DD HH:MM`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NextReminder {
    pub id: i64,
    pub title: String,
    pub remind_local: String,
}

impl Db {
    /// Todas las notas (D-65), también las ya avisadas y las que no tienen hora.
    pub fn count_notes(&self) -> Result<i64, DbError> {
        Ok(self
            .conn
            .query_row("SELECT COUNT(*) FROM notes", [], |r| r.get(0))?)
    }

    /// El recordatorio más cercano con `remind_at > now_utc` y `reminded = 0` (empate: el id menor);
    /// `None` si no hay. `now_utc` en `AAAA-MM-DDTHH:MM:SSZ`, el formato de `remind_at`. Una fila
    /// con un `remind_at` que no es una fecha se salta: no tumba el resumen entero.
    pub fn next_reminder(&self, now_utc: &str) -> Result<Option<NextReminder>, DbError> {
        Ok(self
            .conn
            .query_row(
                "SELECT id, title, strftime('%Y-%m-%d %H:%M', remind_at, 'localtime') AS local \
                 FROM notes WHERE reminded = 0 AND remind_at > ?1 AND local IS NOT NULL \
                 ORDER BY remind_at, id LIMIT 1",
                params![now_utc],
                |r| {
                    Ok(NextReminder {
                        id: r.get(0)?,
                        title: r.get(1)?,
                        remind_local: r.get(2)?,
                    })
                },
            )
            .optional()?)
    }
}
