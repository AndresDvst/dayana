#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

//! F4-U05a: lectura de la BD por la ventana (`Db::open_existing`, `latest_session`,
//! `conversation_turns`). Solo API pública; BD temporal, sin tocar la real.

use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use dayana_common::db::{Channel, Db, DbError, ShownRole, ShownTurn};
use rusqlite::Connection;
use tempfile::TempDir;

const T0: &str = "2026-11-04T10:00:00Z";

fn dir() -> TempDir {
    tempfile::tempdir().expect("tempdir")
}

fn db_path(dir: &TempDir) -> PathBuf {
    dir.path().join("dayana.db")
}

/// Crea la BD con `Db::open` (esquema completo, modo 600) y devuelve el manejador de escritura.
fn created(dir: &TempDir) -> Db {
    Db::open(&db_path(dir)).expect("abrir BD")
}

fn session(db: &Db, channel: Channel) -> i64 {
    db.insert_session(T0, channel, "Eres Dayana.", "[]", None)
        .expect("sesión")
}

fn turn(db: &Db, session_id: i64, seq: i64, role: &str, parts_json: &str) {
    db.insert_turn(session_id, seq, role, parts_json, None, T0)
        .expect("turno");
}

fn reader(dir: &TempDir) -> Db {
    Db::open_existing(&db_path(dir)).expect("open_existing")
}

fn set_mode(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).expect("chmod");
}

fn err_of(r: Result<Db, DbError>) -> DbError {
    match r {
        Err(e) => e,
        Ok(_) => panic!("se esperaba Err"),
    }
}

// ---------- open_existing ----------

#[test]
fn a_missing_file_is_not_found_and_is_not_created() {
    let dir = dir();
    let path = db_path(&dir);
    let DbError::Io { source, .. } = err_of(Db::open_existing(&path)) else {
        panic!("se esperaba Io");
    };
    assert_eq!(source.kind(), std::io::ErrorKind::NotFound);
    assert!(!path.exists(), "open_existing no debe crear nada");
    assert_eq!(std::fs::read_dir(dir.path()).expect("ls").count(), 0);
}

#[test]
fn a_relative_path_is_rejected() {
    let e = err_of(Db::open_existing(Path::new("dayana.db")));
    assert!(matches!(e, DbError::RelativePath { .. }), "{e:?}");
}

#[test]
fn mode_644_is_insecure() {
    let dir = dir();
    drop(created(&dir));
    set_mode(&db_path(&dir), 0o644);
    let e = err_of(Db::open_existing(&db_path(&dir)));
    assert!(matches!(e, DbError::InsecureFile { .. }), "{e:?}");
}

#[test]
fn a_symlink_is_insecure() {
    let dir = dir();
    drop(created(&dir));
    let link = dir.path().join("enlace.db");
    symlink(db_path(&dir), &link).expect("symlink");
    let e = err_of(Db::open_existing(&link));
    assert!(matches!(e, DbError::InsecureFile { .. }), "{e:?}");
}

#[test]
fn a_directory_is_insecure() {
    let dir = dir();
    let sub = dir.path().join("carpeta.db");
    std::fs::create_dir(&sub).expect("mkdir");
    let e = err_of(Db::open_existing(&sub));
    assert!(matches!(e, DbError::InsecureFile { .. }), "{e:?}");
}

#[test]
fn an_empty_hand_made_file_is_version_0_and_stays_untouched() {
    let dir = dir();
    let path = db_path(&dir);
    std::fs::write(&path, b"").expect("crear vacío");
    set_mode(&path, 0o600);
    let e = err_of(Db::open_existing(&path));
    assert!(matches!(e, DbError::UnknownVersion(0)), "{e:?}");
    assert_eq!(std::fs::metadata(&path).expect("meta").len(), 0);
    assert_eq!(
        std::fs::read_dir(dir.path()).expect("ls").count(),
        1,
        "sin -wal ni -shm"
    );
    let conn = Connection::open(&path).expect("abrir aparte");
    let tables: i64 = conn
        .query_row("SELECT COUNT(*) FROM sqlite_master", [], |r| r.get(0))
        .expect("contar");
    assert_eq!(tables, 0, "no debe crear el esquema");
}

#[test]
fn user_version_2_is_unknown() {
    let dir = dir();
    let path = db_path(&dir);
    let conn = Connection::open(&path).expect("crear");
    conn.pragma_update(None, "user_version", 2)
        .expect("versión");
    drop(conn);
    set_mode(&path, 0o600);
    let e = err_of(Db::open_existing(&path));
    assert!(matches!(e, DbError::UnknownVersion(2)), "{e:?}");
}

#[test]
fn it_opens_a_db_created_by_open() {
    let dir = dir();
    drop(created(&dir));
    assert!(Db::open_existing(&db_path(&dir)).is_ok());
}

#[test]
fn it_reads_while_another_connection_holds_an_immediate_transaction() {
    let dir = dir();
    let db = created(&dir);
    let s = session(&db, Channel::Text);
    turn(&db, s, 0, "user", r#"[{"type":"text","data":"hola"}]"#);
    let writer = Connection::open(db_path(&dir)).expect("segunda conexión");
    writer.execute_batch("BEGIN IMMEDIATE").expect("IMMEDIATE");
    let r = reader(&dir);
    assert_eq!(r.latest_session().expect("última"), Some(s));
    assert_eq!(r.conversation_turns(s).expect("turnos").len(), 1);
    writer.execute_batch("ROLLBACK").expect("rollback");
}

#[test]
fn the_reader_connection_cannot_write() {
    let dir = dir();
    drop(created(&dir));
    let r = reader(&dir);
    let e = r
        .insert_session(T0, Channel::Text, "Eres Dayana.", "[]", None)
        .expect_err("query_only: la ventana no escribe");
    assert!(matches!(e, DbError::Sqlite(_)), "{e:?}");
    assert_eq!(
        r.latest_session().expect("última"),
        None,
        "no se guardó nada"
    );
}

// ---------- latest_session ----------

#[test]
fn without_sessions_there_is_no_latest() {
    let dir = dir();
    drop(created(&dir));
    assert_eq!(reader(&dir).latest_session().expect("última"), None);
}

#[test]
fn the_highest_id_wins_between_text_and_voice() {
    let dir = dir();
    let db = created(&dir);
    let voice = session(&db, Channel::Voice);
    assert_eq!(reader(&dir).latest_session().expect("última"), Some(voice));
    let text = session(&db, Channel::Text);
    assert!(text > voice);
    assert_eq!(reader(&dir).latest_session().expect("última"), Some(text));
    let voice2 = session(&db, Channel::Voice);
    assert_eq!(reader(&dir).latest_session().expect("última"), Some(voice2));
}

#[test]
fn newer_compaction_and_meet_summary_sessions_are_ignored() {
    let dir = dir();
    let db = created(&dir);
    let text = session(&db, Channel::Text);
    session(&db, Channel::Compaction);
    session(&db, Channel::MeetSummary);
    assert_eq!(reader(&dir).latest_session().expect("última"), Some(text));
}

#[test]
fn only_compaction_or_meet_sessions_give_none() {
    let dir = dir();
    let db = created(&dir);
    session(&db, Channel::Compaction);
    session(&db, Channel::MeetSummary);
    assert_eq!(reader(&dir).latest_session().expect("última"), None);
}

// ---------- conversation_turns ----------

#[test]
fn a_session_without_turns_gives_an_empty_list() {
    let dir = dir();
    let db = created(&dir);
    let s = session(&db, Channel::Text);
    assert_eq!(reader(&dir).conversation_turns(s).expect("turnos"), vec![]);
    assert_eq!(
        reader(&dir).conversation_turns(999).expect("turnos"),
        vec![]
    );
}

#[test]
fn tool_turns_are_not_shown_and_the_order_is_by_seq() {
    let dir = dir();
    let db = created(&dir);
    let s = session(&db, Channel::Text);
    // Insertados desordenados: el orden sale de `seq`, no del id.
    turn(
        &db,
        s,
        2,
        "tool",
        r#"[{"type":"tool_result","data":{"call_id":"c1","content":"SECRETO","is_error":false}}]"#,
    );
    turn(
        &db,
        s,
        3,
        "assistant",
        r#"[{"type":"text","data":"listo"}]"#,
    );
    turn(&db, s, 0, "user", r#"[{"type":"text","data":"hora"}]"#);
    turn(
        &db,
        s,
        1,
        "assistant",
        r#"[{"type":"tool_call","data":{"call_id":"c1","name":"get_time","args":{}}}]"#,
    );
    let shown = reader(&dir).conversation_turns(s).expect("turnos");
    let roles: Vec<&str> = shown.iter().map(|t| t.role.as_str()).collect();
    assert_eq!(roles, ["user", "assistant", "assistant"]);
    assert!(shown.iter().all(|t| !t.text.contains("SECRETO")));
}

#[test]
fn two_text_parts_are_joined_with_a_newline() {
    let dir = dir();
    let db = created(&dir);
    let s = session(&db, Channel::Text);
    turn(
        &db,
        s,
        0,
        "assistant",
        r#"[{"type":"text","data":"uno"},{"type":"tool_call","data":{"call_id":"c","name":"x","args":{}}},{"type":"text","data":"dos"}]"#,
    );
    let shown = reader(&dir).conversation_turns(s).expect("turnos");
    assert_eq!(shown[0].text, "uno\ndos");
}

#[test]
fn tool_names_come_in_order_and_text_turns_have_none() {
    let dir = dir();
    let db = created(&dir);
    let s = session(&db, Channel::Text);
    turn(&db, s, 0, "user", r#"[{"type":"text","data":"hola"}]"#);
    turn(
        &db,
        s,
        1,
        "assistant",
        r#"[{"type":"tool_call","data":{"call_id":"a","name":"list_dir","args":{}}},{"type":"tool_call","data":{"call_id":"b","name":"get_time","args":{}}},{"type":"tool_call","data":{"call_id":"c","name":"list_dir","args":{}}}]"#,
    );
    let shown = reader(&dir).conversation_turns(s).expect("turnos");
    assert!(shown[0].tools.is_empty());
    assert_eq!(shown[1].tools, ["list_dir", "get_time", "list_dir"]);
    assert_eq!(shown[1].text, "");
}

#[test]
fn only_the_requested_session_is_returned() {
    let dir = dir();
    let db = created(&dir);
    let a = session(&db, Channel::Text);
    let b = session(&db, Channel::Voice);
    turn(&db, a, 0, "user", r#"[{"type":"text","data":"de a"}]"#);
    turn(&db, b, 0, "user", r#"[{"type":"text","data":"de b"}]"#);
    let shown = reader(&dir).conversation_turns(b).expect("turnos");
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0].text, "de b");
}

#[test]
fn the_time_is_local_and_the_text_keeps_unicode_and_sql_chars() {
    let dir = dir();
    let db = created(&dir);
    let s = session(&db, Channel::Text);
    let text = "ñandú 👩\u{200D}💻 '; DROP TABLE turns; --";
    let parts = serde_like_text(text);
    turn(&db, s, 0, "user", &parts);
    let shown = reader(&dir).conversation_turns(s).expect("turnos");
    let expected: String = Connection::open_in_memory()
        .expect("memoria")
        .query_row("SELECT datetime(?1, 'localtime')", [T0], |r| r.get(0))
        .expect("hora local");
    assert_eq!(shown[0].at_local, expected);
    assert_eq!(shown[0].text, text);
    assert_eq!(
        shown[0],
        ShownTurn {
            role: ShownRole::User,
            at_local: expected,
            text: text.into(),
            tools: vec![],
            skipped: 0,
        }
    );
}

#[test]
fn parts_that_cannot_be_shown_are_skipped_and_counted() {
    let dir = dir();
    let db = created(&dir);
    let s = session(&db, Channel::Text);
    turn(
        &db,
        s,
        0,
        "assistant",
        concat!(
            r#"[{"type":"text","data":"uno"},"#,
            r#"{"type":"tool_call","data":{"call_id":"c","args":{}}},"#,
            r#"{"type":"text","data":{"no":"texto"}},"#,
            r#"{"type":"thinking","data":"…"},"#,
            r#"{"type":"tool_call","data":{"call_id":"d","name":"get_time","args":{}}},"#,
            r#"{"type":"text"},"#,
            r#"{"type":"tool_call","data":{"name":7}},"#,
            r#""suelto",42,null,[1],"#,
            r#"{"type":"text","data":"dos"}]"#
        ),
    );
    turn(&db, s, 1, "user", "[]");
    // Lo de un turno `tool` no se muestra ni se cuenta.
    turn(
        &db,
        s,
        2,
        "tool",
        r#"[{"type":"tool_result","data":{"call_id":"d","content":"x","is_error":false}},{"type":"image"}]"#,
    );
    let shown = reader(&dir)
        .conversation_turns(s)
        .expect("no tumba la lectura");
    assert_eq!(shown.len(), 2);
    assert_eq!(shown[0].role, ShownRole::Assistant);
    assert_eq!(shown[0].text, "uno\ndos");
    assert_eq!(shown[0].tools, ["get_time"]);
    assert_eq!(shown[0].skipped, 9);
    assert_eq!(
        (shown[1].role, shown[1].text.as_str(), shown[1].skipped),
        (ShownRole::User, "", 0),
        "`[]` es un turno vacío, no un fallo"
    );
    assert!(shown[1].tools.is_empty());
}

#[test]
fn a_parts_json_that_is_not_an_array_is_one_skipped_part() {
    let dir = dir();
    let db = created(&dir);
    let s = session(&db, Channel::Text);
    turn(&db, s, 0, "user", "5");
    let shown = reader(&dir).conversation_turns(s).expect("turnos");
    assert_eq!((shown[0].text.as_str(), shown[0].skipped), ("", 1));
}

/// `[{"type":"text","data":<text>}]` con el texto escapado como JSON (solo `"` y `\`: basta aquí).
fn serde_like_text(text: &str) -> String {
    let escaped = text.replace('\\', "\\\\").replace('"', "\\\"");
    format!(r#"[{{"type":"text","data":"{escaped}"}}]"#)
}
