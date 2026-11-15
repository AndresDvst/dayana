#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

//! F5-U03 (RF-08.13, D-8, §0.2 punto 7): `Db::take_due_reminders`. BD temporal, sin tocar la real.
//!
//! CONTRATO que fijan estas pruebas (para `gan-generator`):
//! - `Db::take_due_reminders(&self, now_utc: &str) -> Result<Vec<(i64, String)>, DbError>`:
//!   `now_utc` en el formato de `remind_at` (`AAAA-MM-DDTHH:MM:SSZ`). En UNA transacción
//!   `IMMEDIATE`: toma las notas con `remind_at <= now_utc` y `reminded = 0`, las marca
//!   `reminded = 1` y devuelve `(id, título)` por orden de `remind_at` y luego de `id`.
//!   - No toca `updated_at` ni nada más que `reminded` (así no pisa lo que la ventana guarda).
//!   - Si no hay nada vencido, devuelve `vec![]`.
//!   - Si otra conexión tiene un `IMMEDIATE` abierto más del `busy_timeout` (2 s), devuelve
//!     `Err(DbError::Sqlite(..DatabaseBusy..))` y NO marca nada: el tic siguiente lo reintenta.
//!   - Si el `commit` falla, tampoco hay filas devueltas.
//! - `update_note` (F4-U07) ya vuelve a poner `reminded = 0` al cambiar el aviso: no se modifica.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use dayana_common::db::{Db, DbError, NewNote, NoteSource};
use rusqlite::{Connection, ErrorCode};
use tempfile::TempDir;

const CREATED: &str = "2026-11-04 10:00";
const UPDATED: &str = "2026-11-05 09:30";
const REMIND_A: &str = "2031-06-15 12:30";
const REMIND_B: &str = "2031-07-01 08:15";
// Margen de +-14 h de zona horaria: ambos quedan claramente a un lado de REMIND_A.
const AFTER_A: &str = "2031-06-16T12:00:00Z";
const BEFORE_A: &str = "2031-06-14T12:00:00Z";
const AFTER_B: &str = "2031-07-02T12:00:00Z";

fn dir() -> TempDir {
    tempfile::tempdir().expect("tempdir")
}

fn db_path(dir: &TempDir) -> PathBuf {
    dir.path().join("dayana.db")
}

fn raw(path: &Path) -> Connection {
    Connection::open(path).expect("conexión cruda")
}

fn add(db: &Db, title: &str, remind: Option<&str>) -> i64 {
    db.insert_note(&NewNote {
        created_at: CREATED,
        title,
        body: "",
        remind_local: remind,
        source: NoteSource::Voice,
        about_user: false,
    })
    .expect("insert_note")
}

fn reminded(path: &Path, id: i64) -> i64 {
    raw(path)
        .query_row("SELECT reminded FROM notes WHERE id = ?1", [id], |r| {
            r.get(0)
        })
        .expect("leer reminded")
}

#[test]
fn a_due_reminder_is_returned_once_and_marked() {
    let d = dir();
    let db = Db::open(&db_path(&d)).expect("abrir");
    let id = add(&db, "Llamar", Some(REMIND_A));

    let got = db.take_due_reminders(AFTER_A).expect("take");
    assert_eq!(got, vec![(id, "Llamar".to_string())]);
    assert_eq!(reminded(&db_path(&d), id), 1);

    let again = db.take_due_reminders(AFTER_A).expect("take 2");
    assert!(again.is_empty(), "ya avisado: no vuelve a salir");
}

#[test]
fn a_reminder_not_yet_due_is_left_alone() {
    let d = dir();
    let db = Db::open(&db_path(&d)).expect("abrir");
    let id = add(&db, "Futuro", Some(REMIND_A));

    assert!(db.take_due_reminders(BEFORE_A).expect("take").is_empty());
    assert_eq!(reminded(&db_path(&d), id), 0);
}

#[test]
fn notes_without_a_reminder_are_never_taken() {
    let d = dir();
    let db = Db::open(&db_path(&d)).expect("abrir");
    add(&db, "Sin aviso", None);
    assert!(db.take_due_reminders(AFTER_B).expect("take").is_empty());
}

#[test]
fn several_due_reminders_come_in_remind_order() {
    let d = dir();
    let db = Db::open(&db_path(&d)).expect("abrir");
    let late = add(&db, "Tarde", Some(REMIND_B));
    let early = add(&db, "Pronto", Some(REMIND_A));

    let got = db.take_due_reminders(AFTER_B).expect("take");
    assert_eq!(
        got,
        vec![(early, "Pronto".to_string()), (late, "Tarde".to_string())]
    );
}

#[test]
fn taking_does_not_touch_updated_at() {
    let d = dir();
    let db = Db::open(&db_path(&d)).expect("abrir");
    let id = add(&db, "Llamar", Some(REMIND_A));
    db.take_due_reminders(AFTER_A).expect("take");

    let updated: String = raw(&db_path(&d))
        .query_row("SELECT updated_at FROM notes WHERE id = ?1", [id], |r| {
            r.get(0)
        })
        .expect("updated_at");
    assert_eq!(updated, CREATED, "updated_at empieza igual que created_at");
}

#[test]
fn a_reminder_changed_from_the_window_fires_again() {
    let d = dir();
    let daemon = Db::open(&db_path(&d)).expect("abrir");
    let id = add(&daemon, "Llamar", Some(REMIND_A));
    assert_eq!(daemon.take_due_reminders(AFTER_A).expect("take").len(), 1);

    // La ventana mueve el aviso: `update_note` vuelve a poner reminded = 0.
    let window = Db::open_notes_writer(&db_path(&d)).expect("ventana");
    assert!(
        window
            .update_note(id, "Llamar", "", Some(REMIND_B), false, UPDATED)
            .expect("update")
    );
    assert_eq!(reminded(&db_path(&d), id), 0);

    assert!(
        daemon.take_due_reminders(AFTER_A).expect("take").is_empty(),
        "el nuevo aviso aún no vence"
    );
    let got = daemon.take_due_reminders(AFTER_B).expect("take");
    assert_eq!(got, vec![(id, "Llamar".to_string())]);
}

#[test]
fn a_lock_held_longer_than_the_busy_timeout_skips_the_tick_without_marking() {
    let d = dir();
    let db = Db::open(&db_path(&d)).expect("abrir");
    let id = add(&db, "Llamar", Some(REMIND_A));

    // Otra conexión (la ventana) con un IMMEDIATE abierto.
    let other = raw(&db_path(&d));
    other
        .execute_batch("BEGIN IMMEDIATE")
        .expect("BEGIN IMMEDIATE");

    let start = Instant::now();
    let err = db
        .take_due_reminders(AFTER_A)
        .expect_err("debe dar Busy, no avisar");
    assert!(
        start.elapsed() >= Duration::from_millis(1500),
        "esperó el busy_timeout"
    );
    assert!(
        matches!(
            &err,
            DbError::Sqlite(rusqlite::Error::SqliteFailure(e, _)) if e.code == ErrorCode::DatabaseBusy
        ),
        "se esperaba DatabaseBusy, llegó {err:?}"
    );

    other.execute_batch("ROLLBACK").expect("ROLLBACK");
    assert_eq!(reminded(&db_path(&d), id), 0, "no se marcó nada");

    // El tic siguiente avisa.
    let got = db.take_due_reminders(AFTER_A).expect("take");
    assert_eq!(got, vec![(id, "Llamar".to_string())]);
}

#[test]
fn a_reminder_due_exactly_now_is_taken() {
    let d = dir();
    let db = Db::open(&db_path(&d)).expect("abrir");
    let id = add(&db, "Justo", Some(REMIND_A));
    let at: String = raw(&db_path(&d))
        .query_row("SELECT remind_at FROM notes WHERE id = ?1", [id], |r| {
            r.get(0)
        })
        .expect("remind_at");
    assert_eq!(
        db.take_due_reminders(&at).expect("take"),
        vec![(id, "Justo".to_string())]
    );
}

#[test]
fn reminders_due_at_the_same_time_come_in_id_order() {
    let d = dir();
    let db = Db::open(&db_path(&d)).expect("abrir");
    let first = add(&db, "Primero", Some(REMIND_A));
    let second = add(&db, "Segundo", Some(REMIND_A));
    assert_eq!(
        db.take_due_reminders(AFTER_A).expect("take"),
        vec![
            (first, "Primero".to_string()),
            (second, "Segundo".to_string())
        ]
    );
}

/// Con ella, la prueba de `utc_now` corre en la zona de `TZ` en vez de lanzarse a sí misma.
const TZ_CHILD: &str = "DAYANA_TEST_TZ_CHILD";

// La VPS está en UTC, donde «localtime» y UTC coinciden: como en `db_tests.rs`, se vuelve a lanzar
// este binario con `TZ=America/Bogota` (UTC-5) y solo esta prueba, sin `set_var`.
#[test]
fn utc_now_has_the_remind_at_format_and_the_current_time() {
    if std::env::var_os(TZ_CHILD).is_some() {
        return check_utc_now();
    }
    check_utc_now();
    let full = concat!(
        module_path!(),
        "::utc_now_has_the_remind_at_format_and_the_current_time"
    );
    // `module_path!` lleva el crate delante; el filtro de libtest, no.
    let name = full.split_once("::").map_or(full, |(_, rest)| rest);
    // Sin `reaper::spawn_own`: es de `dayana`, y este binario de pruebas no es subreaper.
    #[allow(clippy::disallowed_methods)]
    let out = std::process::Command::new(std::env::current_exe().expect("current_exe"))
        .args(["--exact", name, "--nocapture", "--test-threads=1"])
        .env("TZ", "America/Bogota")
        .env(TZ_CHILD, "1")
        .output()
        .expect("relanzar con TZ");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "America/Bogota: {stdout}{stderr}");
    // Con un filtro que no casara, libtest saldría con 0 sin correr nada.
    assert!(stdout.contains(" 1 passed"), "America/Bogota: {stdout}");
}

/// Formato de `remind_at` y, en cualquier zona del proceso, la hora UTC de ahora (±5 s).
fn check_utc_now() {
    let d = dir();
    let db = Db::open(&db_path(&d)).expect("abrir");
    let now = db.utc_now().expect("utc_now");
    let b = now.as_bytes();
    assert_eq!(b.len(), 20, "{now}");
    for (i, c) in [
        (4, b'-'),
        (7, b'-'),
        (10, b'T'),
        (13, b':'),
        (16, b':'),
        (19, b'Z'),
    ] {
        assert_eq!(b[i], c, "{now}");
    }
    let secs: i64 = raw(&db_path(&d))
        .query_row("SELECT CAST(strftime('%s', ?1) AS INTEGER)", [&now], |r| {
            r.get(0)
        })
        .expect("a segundos");
    let system = i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("reloj")
            .as_secs(),
    )
    .expect("i64");
    assert!((system - secs).abs() <= 5, "{now} frente a {system}");
}
