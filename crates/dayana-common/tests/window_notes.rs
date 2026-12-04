#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

//! F4-U07: notas de la ventana. `Db::open_notes_writer`, `window_notes`, `update_note`
//! y `delete_note`. Solo API pública; BD temporal, sin tocar la real.
//!
//! Contrato fijado (sigue al código: `Page<StoredNote>` ya existe y trae lo que pinta el editor):
//! - `Db::open_notes_writer(&Path) -> Result<Db, DbError>`: como `open_existing` pero sin `query_only`.
//! - `Db::window_notes(&self) -> Result<Page<StoredNote>, DbError>`: tope `NOTES_WINDOW_SHOWN` = 500.
//! - `Db::update_note(&self, id: i64, title: &str, body: &str, remind_local: Option<&str>,
//!   about_user: bool, updated_at: &str) -> Result<bool, DbError>`.
//! - `Db::delete_note(&self, id: i64) -> Result<bool, DbError>`.
//!   Busy no tiene variante propia: llega como `DbError::Sqlite(SqliteFailure(DatabaseBusy, _))`.
//!
//! F6-SECb (CC-12.4): la escritora lleva un autorizador `notes_only` (solo escribe en `notes`).
//! Sus pruebas de denegación están en `src/db/tests.rs` (necesitan SQL libre, que `Db` no expone;
//! ahí está el contrato completo). Aquí queda lo que debe seguir funcionando con él puesto.

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use dayana_common::db::{Db, DbError, NewNote, NoteFailure, NoteSource, StoredNote};
use rusqlite::{Connection, ErrorCode};
use tempfile::TempDir;

const T0: &str = "2026-11-04 10:00";
const T1: &str = "2026-11-05 09:30";
const REMIND_A: &str = "2031-06-15 12:30";
const REMIND_B: &str = "2031-07-01 08:15";

fn dir() -> TempDir {
    tempfile::tempdir().expect("tempdir")
}

fn db_path(dir: &TempDir) -> PathBuf {
    dir.path().join("dayana.db")
}

/// Crea la BD como el demonio y la suelta; las pruebas abren después sus propias conexiones.
fn created(dir: &TempDir) {
    drop(Db::open(&db_path(dir)).expect("abrir BD"));
}

fn writer(dir: &TempDir) -> Db {
    Db::open_notes_writer(&db_path(dir)).expect("open_notes_writer")
}

fn raw(path: &Path) -> Connection {
    Connection::open(path).expect("conexión cruda")
}

fn add(db: &Db, title: &str, remind: Option<&str>, about_user: bool) -> i64 {
    db.insert_note(&NewNote {
        created_at: T0,
        title,
        body: "cuerpo",
        remind_local: remind,
        source: NoteSource::Window,
        about_user,
    })
    .expect("insertar nota")
}

/// (created_at, updated_at, title, body, remind_at crudo, reminded, source, about_user)
type RawNote = (
    String,
    String,
    String,
    String,
    Option<String>,
    i64,
    String,
    i64,
);

fn raw_note(path: &Path, id: i64) -> Option<RawNote> {
    raw(path)
        .query_row(
            "SELECT created_at, updated_at, title, body, remind_at, reminded, source, about_user \
             FROM notes WHERE id = ?1",
            [id],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                ))
            },
        )
        .map(Some)
        .or_else(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => Ok(None),
            e => Err(e),
        })
        .expect("leer nota cruda")
}

fn set_reminded(path: &Path, id: i64, v: i64) {
    raw(path)
        .execute("UPDATE notes SET reminded = ?1 WHERE id = ?2", [v, id])
        .expect("poner reminded");
}

fn is_busy(e: &DbError) -> bool {
    matches!(e, DbError::Sqlite(rusqlite::Error::SqliteFailure(f, _)) if f.code == ErrorCode::DatabaseBusy)
}

fn titles(rows: &[StoredNote]) -> Vec<&str> {
    rows.iter().map(|n| n.title.as_str()).collect()
}

// ---------- query_only: lectura y escritura ----------

#[test]
fn the_read_connection_cannot_write_a_note() {
    let dir = dir();
    created(&dir);
    let reader = Db::open_existing(&db_path(&dir)).expect("open_existing");
    let r = reader.insert_note(&NewNote {
        created_at: T0,
        title: "no debe entrar",
        body: "",
        remind_local: None,
        source: NoteSource::Window,
        about_user: false,
    });
    assert!(r.is_err(), "open_existing sigue en query_only: {r:?}");
    let count: i64 = raw(&db_path(&dir))
        .query_row("SELECT COUNT(*) FROM notes", [], |r| r.get(0))
        .expect("contar");
    assert_eq!(count, 0);
}

#[test]
fn the_notes_writer_can_write_a_note() {
    let dir = dir();
    created(&dir);
    let w = writer(&dir);
    let id = add(&w, "nota de la ventana", None, false);
    let row = raw_note(&db_path(&dir), id).expect("existe");
    assert_eq!(row.2, "nota de la ventana");
    assert_eq!(row.6, "window");
}

#[test]
fn neither_connection_creates_the_database() {
    let dir = dir();
    let path = db_path(&dir);
    assert!(Db::open_existing(&path).is_err());
    assert!(Db::open_notes_writer(&path).is_err());
    assert!(!path.exists(), "ninguna debe crear el archivo");
    assert_eq!(std::fs::read_dir(dir.path()).expect("ls").count(), 0);
}

#[test]
fn the_notes_writer_applies_the_same_checks_as_open_existing() {
    let dir = dir();
    created(&dir);

    // Ruta relativa.
    assert!(matches!(
        Db::open_notes_writer(Path::new("dayana.db")),
        Err(DbError::RelativePath { .. })
    ));
    // Los modos y los enlaces simbólicos solo se comprueban en Unix.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let path = db_path(&dir);
        // Modo 644.
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).expect("chmod");
        assert!(matches!(
            Db::open_notes_writer(&path),
            Err(DbError::InsecureFile { .. })
        ));
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).expect("chmod");
        // Enlace simbólico.
        let link = dir.path().join("enlace.db");
        std::os::unix::fs::symlink(&path, &link).expect("symlink");
        assert!(matches!(
            Db::open_notes_writer(&link),
            Err(DbError::InsecureFile { .. })
        ));
    }
    // Versión desconocida: archivo vacío hecho a mano, sin tocar.
    let empty = dir.path().join("vacia.db");
    std::fs::write(&empty, b"").expect("crear vacío");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&empty, std::fs::Permissions::from_mode(0o600)).expect("chmod");
    }
    assert!(matches!(
        Db::open_notes_writer(&empty),
        Err(DbError::UnknownVersion(0))
    ));
    assert_eq!(std::fs::metadata(&empty).expect("meta").len(), 0);
}

// ---------- window_notes ----------

#[test]
fn window_notes_lists_newest_first_and_works_on_the_read_connection() {
    let dir = dir();
    created(&dir);
    let w = writer(&dir);
    add(&w, "vieja", None, false);
    add(&w, "media", Some(REMIND_A), true);
    add(&w, "nueva", None, false);

    let reader = Db::open_existing(&db_path(&dir)).expect("open_existing");
    let page = reader.window_notes().expect("window_notes");
    assert!(!page.more);
    assert_eq!(titles(&page.rows), ["nueva", "media", "vieja"]);
    assert_eq!(page.rows[1].remind_local.as_deref(), Some(REMIND_A));
    assert!(page.rows[1].about_user);
    assert_eq!(page.rows[0].remind_local, None);
}

#[test]
fn window_notes_on_an_empty_table_is_empty_without_more() {
    let dir = dir();
    created(&dir);
    let page = writer(&dir).window_notes().expect("window_notes");
    assert!(page.rows.is_empty());
    assert!(!page.more);
}

fn fill(path: &Path, n: i64) {
    raw(path)
        .execute(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < ?1) \
             INSERT INTO notes(created_at, updated_at, title, body, source) \
             SELECT '2026-11-04 10:00', '2026-11-04 10:00', 'nota ' || i, '', 'window' FROM n",
            [n],
        )
        .expect("llenar");
}

#[test]
fn window_notes_caps_at_500_and_says_there_are_more() {
    let dir = dir();
    created(&dir);
    fill(&db_path(&dir), 501);
    let page = writer(&dir).window_notes().expect("window_notes");
    assert_eq!(page.rows.len(), 500);
    assert!(page.more);
    assert_eq!(page.rows[0].title, "nota 501", "la más nueva primero");
    assert_eq!(page.rows[499].title, "nota 2", "se corta la más vieja");
}

#[test]
fn window_notes_with_exactly_500_has_no_more() {
    let dir = dir();
    created(&dir);
    fill(&db_path(&dir), 500);
    let page = writer(&dir).window_notes().expect("window_notes");
    assert_eq!(page.rows.len(), 500);
    assert!(!page.more);
}

// ---------- update_note ----------

#[test]
fn update_changes_the_fields_and_updated_at_but_not_created_at_or_source() {
    let dir = dir();
    created(&dir);
    let w = writer(&dir);
    let id = add(&w, "antes", None, false);
    let other = add(&w, "otra", None, false);

    let ok = w
        .update_note(id, "después", "cuerpo nuevo ñ 🙂", Some(REMIND_A), true, T1)
        .expect("update");
    assert!(ok);

    let (created_at, updated_at, title, body, remind_at, _, source, about_user) =
        raw_note(&db_path(&dir), id).expect("existe");
    assert_eq!(created_at, T0, "created_at no cambia");
    assert_eq!(updated_at, T1);
    assert_eq!(title, "después");
    assert_eq!(body, "cuerpo nuevo ñ 🙂");
    assert!(
        remind_at.expect("hay aviso").ends_with('Z'),
        "se guarda en UTC"
    );
    assert_eq!(source, "window", "source no cambia");
    assert_eq!(about_user, 1);

    let page = w.window_notes().expect("window_notes");
    let shown = page.rows.iter().find(|n| n.id == id).expect("está");
    assert_eq!(shown.remind_local.as_deref(), Some(REMIND_A));

    // No toca las demás.
    let untouched = raw_note(&db_path(&dir), other).expect("existe");
    assert_eq!(untouched.1, T0);
    assert_eq!(untouched.2, "otra");
}

#[test]
fn update_keeps_the_original_source_of_a_voice_note() {
    let dir = dir();
    created(&dir);
    let w = writer(&dir);
    let id = w
        .insert_note(&NewNote {
            created_at: T0,
            title: "dictada",
            body: "",
            remind_local: None,
            source: NoteSource::Voice,
            about_user: false,
        })
        .expect("insertar");
    assert!(
        w.update_note(id, "editada", "", None, false, T1)
            .expect("update")
    );
    assert_eq!(raw_note(&db_path(&dir), id).expect("existe").6, "voice");
}

#[test]
fn changing_the_reminder_resets_reminded_to_zero() {
    let dir = dir();
    created(&dir);
    let w = writer(&dir);
    let id = add(&w, "n", Some(REMIND_A), false);
    set_reminded(&db_path(&dir), id, 1);

    assert!(
        w.update_note(id, "n", "cuerpo", Some(REMIND_B), false, T1)
            .expect("update")
    );
    assert_eq!(raw_note(&db_path(&dir), id).expect("existe").5, 0);
}

#[test]
fn removing_or_adding_a_reminder_also_counts_as_a_change() {
    let dir = dir();
    created(&dir);
    let w = writer(&dir);
    let with = add(&w, "con", Some(REMIND_A), false);
    let without = add(&w, "sin", None, false);
    set_reminded(&db_path(&dir), with, 1);
    set_reminded(&db_path(&dir), without, 1);

    assert!(
        w.update_note(with, "con", "", None, false, T1)
            .expect("quitar")
    );
    assert!(
        w.update_note(without, "sin", "", Some(REMIND_A), false, T1)
            .expect("poner")
    );
    assert_eq!(raw_note(&db_path(&dir), with).expect("existe").5, 0);
    assert_eq!(raw_note(&db_path(&dir), with).expect("existe").4, None);
    assert_eq!(raw_note(&db_path(&dir), without).expect("existe").5, 0);
}

#[test]
fn not_changing_the_reminder_leaves_reminded_as_it_was() {
    let dir = dir();
    created(&dir);
    let w = writer(&dir);
    let with = add(&w, "con", Some(REMIND_A), false);
    let without = add(&w, "sin", None, false);
    set_reminded(&db_path(&dir), with, 1);
    set_reminded(&db_path(&dir), without, 1);
    let before = raw_note(&db_path(&dir), with).expect("existe").4;

    // Mismo aviso (en hora local) y otro título; y sin aviso antes y ahora.
    assert!(
        w.update_note(with, "con editada", "x", Some(REMIND_A), true, T1)
            .expect("update")
    );
    assert!(
        w.update_note(without, "sin editada", "y", None, false, T1)
            .expect("update")
    );

    let a = raw_note(&db_path(&dir), with).expect("existe");
    assert_eq!(a.5, 1, "mismo aviso: sigue avisada");
    assert_eq!(a.4, before, "remind_at idéntico");
    assert_eq!(raw_note(&db_path(&dir), without).expect("existe").5, 1);
}

#[test]
fn updating_a_missing_note_is_false_without_error() {
    let dir = dir();
    created(&dir);
    let w = writer(&dir);
    let id = add(&w, "existe", None, false);
    assert!(
        !w.update_note(id + 100, "x", "y", None, false, T1)
            .expect("sin error")
    );
    assert!(
        !w.update_note(-1, "x", "y", None, false, T1)
            .expect("sin error")
    );
    assert_eq!(raw_note(&db_path(&dir), id).expect("existe").2, "existe");
}

#[test]
fn an_invalid_reminder_is_an_error_and_leaves_the_note_untouched() {
    let dir = dir();
    created(&dir);
    let w = writer(&dir);
    let id = add(&w, "intacta", Some(REMIND_A), true);
    set_reminded(&db_path(&dir), id, 1);
    let before = raw_note(&db_path(&dir), id);

    for bad in [
        "2031-02-30 10:00",
        "mañana por la tarde",
        "",
        "2031-06-15",
        "2031-06-15T12:30",
    ] {
        let r = w.update_note(id, "cambiada", "cambiado", Some(bad), false, T1);
        assert!(
            matches!(r, Err(DbError::InvalidReminder)),
            "{bad:?} -> {r:?}"
        );
        assert!(!r.as_ref().is_err_and(DbError::is_busy), "no es Busy");
        let e = r.expect_err("inválido");
        assert_eq!(NoteFailure::from(&e), NoteFailure::InvalidReminder);
        assert_eq!(raw_note(&db_path(&dir), id), before, "intacta tras {bad:?}");
    }
}

#[test]
fn the_read_connection_cannot_update_or_delete() {
    let dir = dir();
    created(&dir);
    let id = add(&writer(&dir), "n", None, false);
    let reader = Db::open_existing(&db_path(&dir)).expect("open_existing");
    assert!(reader.update_note(id, "x", "", None, false, T1).is_err());
    assert!(reader.delete_note(id).is_err());
    assert_eq!(raw_note(&db_path(&dir), id).expect("existe").2, "n");
}

// ---------- delete_note ----------

#[test]
fn delete_removes_only_that_note() {
    let dir = dir();
    created(&dir);
    let w = writer(&dir);
    let a = add(&w, "a", None, false);
    let b = add(&w, "b", None, false);
    assert!(w.delete_note(a).expect("delete"));
    assert!(raw_note(&db_path(&dir), a).is_none());
    assert!(raw_note(&db_path(&dir), b).is_some());
    assert_eq!(titles(&w.window_notes().expect("lista").rows), ["b"]);
}

#[test]
fn deleting_a_missing_or_already_deleted_note_is_false_without_error() {
    let dir = dir();
    created(&dir);
    let w = writer(&dir);
    let a = add(&w, "a", None, false);
    assert!(w.delete_note(a).expect("delete"));
    assert!(!w.delete_note(a).expect("segunda vez"));
    assert!(!w.delete_note(9999).expect("inexistente"));
}

// ---------- dos conexiones: IMMEDIATE ----------

/// Hilo A: toma un `BEGIN IMMEDIATE`, avisa, lo mantiene `hold` y lo suelta con `ROLLBACK`.
fn hold_immediate(path: PathBuf, hold: Duration) -> std::thread::JoinHandle<()> {
    let (tx, rx) = mpsc::channel();
    let h = std::thread::spawn(move || {
        let conn = Connection::open(&path).expect("conexión A");
        conn.execute_batch("BEGIN IMMEDIATE")
            .expect("IMMEDIATE de A");
        tx.send(()).expect("avisar");
        std::thread::sleep(hold);
        conn.execute_batch("ROLLBACK").expect("soltar");
    });
    rx.recv_timeout(Duration::from_secs(5))
        .expect("A tomó el bloqueo");
    h
}

#[test]
fn update_waits_for_a_writer_that_lets_go_within_half_a_second() {
    let dir = dir();
    created(&dir);
    let w = writer(&dir);
    let id = add(&w, "antes", None, false);

    let a = hold_immediate(db_path(&dir), Duration::from_millis(500));
    let ok = w
        .update_note(id, "después", "", None, false, T1)
        .expect("debe esperar y terminar bien");
    assert!(ok);
    // Sin cota inferior de tiempo: con la VPS cargada, A puede soltar antes de que B empiece.
    a.join().expect("hilo A");
    assert_eq!(raw_note(&db_path(&dir), id).expect("existe").2, "después");
}

#[test]
fn update_gives_busy_if_the_other_writer_holds_more_than_two_seconds() {
    let dir = dir();
    created(&dir);
    let w = writer(&dir);
    let id = add(&w, "antes", Some(REMIND_A), false);
    set_reminded(&db_path(&dir), id, 1);
    // Las demás escrituras de preparación ya terminaron: A toma el bloqueo ahora.
    let before = raw_note(&db_path(&dir), id);

    let a = hold_immediate(db_path(&dir), Duration::from_millis(5000));
    let t = Instant::now();
    let r = w.update_note(id, "después", "x", Some(REMIND_B), true, T1);
    let waited = t.elapsed();
    let e = r.expect_err("debe dar Busy");
    assert!(is_busy(&e), "{e:?}");
    assert!(e.is_busy(), "la ventana lo reconoce con `DbError::is_busy`");
    assert_eq!(NoteFailure::from(&e), NoteFailure::Busy);
    assert!(
        waited >= Duration::from_millis(1500),
        "respetó el busy_timeout: {waited:?}"
    );
    assert!(
        waited < Duration::from_millis(4500),
        "no esperó a A: {waited:?}"
    );
    a.join().expect("hilo A");

    assert_eq!(
        raw_note(&db_path(&dir), id),
        before,
        "la nota queda intacta"
    );
}

#[test]
fn delete_gives_busy_if_the_other_writer_holds_more_than_two_seconds() {
    let dir = dir();
    created(&dir);
    let w = writer(&dir);
    let id = add(&w, "sigue", None, false);

    let a = hold_immediate(db_path(&dir), Duration::from_millis(5000));
    let e = w.delete_note(id).expect_err("debe dar Busy");
    assert!(is_busy(&e), "{e:?}");
    assert!(e.is_busy(), "la ventana lo reconoce con `DbError::is_busy`");
    assert_eq!(NoteFailure::from(&e), NoteFailure::Busy);
    a.join().expect("hilo A");
    assert!(raw_note(&db_path(&dir), id).is_some(), "la nota sigue ahí");
}

// ---------- Los triggers «solo añadir» de sesiones, turnos y acciones ----------

#[test]
fn triggers_forbid_rewriting_sessions_turns_and_actions() {
    let dir = dir();
    created(&dir);
    let path = db_path(&dir);
    {
        let db = Db::open(&path).expect("demonio");
        let s = db
            .insert_session(
                "2026-11-04T10:00:00Z",
                dayana_common::db::Channel::Text,
                "p",
                "[]",
                None,
            )
            .expect("sesión");
        db.insert_turn(
            s,
            0,
            "user",
            r#"[{"type":"text","data":"hola"}]"#,
            None,
            "t",
        )
        .expect("turno");
        db.insert_action(&dayana_common::db::NewAction {
            ts: "t",
            session_id: Some(s),
            tool: "run_command",
            summary: "ls",
            detail_json: None,
            risk: "Safe",
            needs_approval: false,
            approval: dayana_common::db::Approval::NotRequired,
            outcome: dayana_common::db::Outcome::Ok,
            exit_code: Some(0),
            duration_ms: Some(1),
        })
        .expect("acción");
    }
    // Prueba los triggers «solo añadir» con una conexión cruda, no la de la ventana. Esa conexión no
    // la limita un autorizador: se acepta así, porque el proceso es del mismo usuario y podría abrir
    // el archivo él mismo; `Db` no expone SQL libre y los triggers rechazan cualquier cambio.
    let conn = raw(&path);
    let snapshot = |conn: &Connection| -> (String, String, String) {
        let q = |sql: &str| {
            conn.query_row(sql, [], |r| r.get::<_, String>(0))
                .expect("leer")
        };
        (
            q("SELECT group_concat(id || started_at || channel) FROM sessions"),
            q("SELECT group_concat(id || seq || role || parts_json) FROM turns"),
            q("SELECT group_concat(id || tool || summary || outcome) FROM actions"),
        )
    };
    let before = snapshot(&conn);
    for sql in [
        "UPDATE sessions SET channel = 'voice'",
        "DELETE FROM sessions",
        "UPDATE turns SET parts_json = '[]'",
        "DELETE FROM turns",
        "UPDATE actions SET outcome = 'error'",
        "DELETE FROM actions",
    ] {
        let e = conn.execute(sql, []).expect_err(sql);
        assert!(e.to_string().contains("solo añadir"), "{sql}: {e}");
    }
    assert_eq!(snapshot(&conn), before, "las filas quedan igual");
}

#[test]
fn the_notes_writer_still_inserts_edits_deletes_and_reads_pages() {
    let dir = dir();
    created(&dir);
    let w = writer(&dir);
    let a = add(&w, "a", Some(REMIND_A), false);
    let b = add(&w, "b", None, true);
    assert!(
        w.update_note(a, "a2", "c2", Some(REMIND_B), false, T1)
            .expect("editar")
    );
    assert!(w.delete_note(b).expect("borrar"));
    assert_eq!(titles(&w.window_notes().expect("página").rows), ["a2"]);
    assert_eq!(w.list_notes().expect("lista").notes.len(), 1);
    // `LIKE … ESCAPE` llega al autorizador como `Function`: buscar sigue funcionando.
    assert_eq!(titles(&w.search_notes("c2").expect("buscar").notes), ["a2"]);
    assert!(w.search_notes("100%").expect("buscar").notes.is_empty());
    assert!(w.take_due_reminders("2099-01-01T00:00:00Z").is_ok());
}
