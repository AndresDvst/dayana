//! Horas locales sin `chrono` (F5-U05a, ADR-33): SQLite en memoria, como `db/` con los
//! recordatorios. La zona es la del proceso (`TZ` o `/etc/localtime`).

// shortcut: la zona se lee una vez por proceso (glibc/SQLite); un cambio de zona con el demonio en marcha no se ve hasta que se reinicia el proceso (`ReloadConfig` hace `exec` y la relee); leerla en cada llamada si alguien necesita que cambie en caliente

use rusqlite::Connection;

/// Un rango de días en RFC 3339 UTC con `Z`, para `timeMin` y `timeMax`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DayRange {
    pub min: String,
    pub max: String,
}

/// Una consulta de una fila sobre SQLite en memoria. `None` si SQLite no abre (sin memoria) o la
/// entrada no es una fecha que entienda (la consulta da `NULL`). El error se descarta a propósito
/// (`.ok()`): quien llama trata `None` como «fecha no válida».
fn query<T>(
    sql: &str,
    params: &[&str],
    row: impl FnOnce(&rusqlite::Row<'_>) -> rusqlite::Result<Option<T>>,
) -> Option<T> {
    let db = Connection::open_in_memory().ok()?;
    db.query_row(sql, rusqlite::params_from_iter(params), row)
        .ok()
        .flatten()
}

/// `AAAA-MM-DD` con cifras ASCII. SQLite acepta mucho más (`now`, días julianos, horas), así que
/// la forma se mira aquí antes.
fn is_day(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 10
        && b.iter().enumerate().all(|(i, c)| {
            if i == 4 || i == 7 {
                *c == b'-'
            } else {
                c.is_ascii_digit()
            }
        })
}

/// La medianoche local de `from` y la de `to + 1 día` (`AAAA-MM-DD`). `None` si alguna no es una
/// fecha real o `from > to`.
pub fn day_bounds_utc(from: &str, to: &str) -> Option<DayRange> {
    if !is_day(from) || !is_day(to) || from > to {
        return None;
    }
    // `date(x) = x` descarta las fechas que SQLite normaliza (`2026-02-30` → `2026-03-02`).
    const SQL: &str = "SELECT CASE WHEN date(?1) = ?1 AND date(?2) = ?2 THEN \
                       strftime('%Y-%m-%dT%H:%M:%SZ', ?1, 'utc') END, \
                       strftime('%Y-%m-%dT%H:%M:%SZ', ?2, '+1 day', 'utc')";
    query(SQL, &[from, to], |r| {
        let min: Option<String> = r.get(0)?;
        let max: Option<String> = r.get(1)?;
        Ok(min.zip(max).map(|(min, max)| DayRange { min, max }))
    })
}

/// Segundos Unix y `HH:MM` local de una fecha RFC 3339 (con `Z` o con desfase, `-05:00`). `None`
/// si no empieza por `AAAA-MM-DDT` o SQLite no la entiende.
pub fn event_time(rfc3339: &str) -> Option<(i64, String)> {
    let shaped = rfc3339.get(..10).is_some_and(is_day) && rfc3339.get(10..11) == Some("T");
    if !shaped {
        return None;
    }
    // El día se compara sin la hora: con desfase, `date(?1)` sería el día en UTC.
    const SQL: &str = "SELECT CASE WHEN date(substr(?1, 1, 10)) = substr(?1, 1, 10) THEN \
                       unixepoch(?1) END, strftime('%H:%M', ?1, 'localtime')";
    query(SQL, &[rfc3339], |r| {
        let unix: Option<i64> = r.get(0)?;
        let hhmm: Option<String> = r.get(1)?;
        Ok(unix.zip(hhmm))
    })
}

/// La fecha local de hoy, `AAAA-MM-DD` (la herramienta `calendar` con `today`). `None` si SQLite no
/// abre.
pub fn today() -> Option<String> {
    query("SELECT date('now', 'localtime')", &[], |r| r.get(0))
}

/// Segundos Unix en RFC 3339 UTC con `Z` (`AAAA-MM-DDTHH:MM:SSZ`), para `timeMin` y `timeMax`.
pub fn utc_from_unix(unix: i64) -> Option<String> {
    query(
        "SELECT strftime('%Y-%m-%dT%H:%M:%SZ', CAST(?1 AS INTEGER), 'unixepoch')",
        &[&unix.to_string()],
        |r| r.get(0),
    )
}

/// La primera medianoche local estrictamente posterior a `now_unix`, en segundos Unix: la del día
/// siguiente al de `now_unix` (con el cambio de hora, el día dura 23 o 25 h). `None` si SQLite no
/// abre o no la calcula; se registra aquí, con el error, porque quien llama solo ve `None` (MB-17d).
pub fn next_local_midnight(now_unix: i64) -> Option<i64> {
    const SQL: &str = "SELECT unixepoch(CAST(?1 AS INTEGER), 'unixepoch', 'localtime', \
                       'start of day', '+1 day', 'utc')";
    let found = Connection::open_in_memory()
        .and_then(|db| db.query_row(SQL, [now_unix], |r| r.get::<_, Option<i64>>(0)));
    match found {
        Ok(Some(midnight)) => Some(midnight),
        Ok(None) => {
            tracing::warn!(now_unix, "SQLite no dio la medianoche local");
            None
        }
        Err(e) => {
            tracing::warn!(error = %e, "no se pudo calcular la medianoche local");
            None
        }
    }
}
