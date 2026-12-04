#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

//! F4-U05a: lectura de la BD por la ventana (`Db::open_existing`, `latest_session`,
//! `conversation_turns`). Solo API pública; BD temporal, sin tocar la real.

#[cfg(unix)]
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use dayana_common::db::{
    ActionRow, Approval, ApprovedBy, Channel, Db, DbError, NewAction, NewNote, NoteSource, Outcome,
    SessionRow, ShownRole, ShownTool, ShownTurn,
};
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

// Los modos solo existen en Unix; en Windows la BD no se comprueba por modo.
#[cfg(unix)]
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

#[cfg(unix)]
#[test]
fn mode_644_is_insecure() {
    let dir = dir();
    drop(created(&dir));
    set_mode(&db_path(&dir), 0o644);
    let e = err_of(Db::open_existing(&db_path(&dir)));
    assert!(matches!(e, DbError::InsecureFile { .. }), "{e:?}");
}

#[cfg(unix)]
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
    #[cfg(unix)]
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
    #[cfg(unix)]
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
fn the_last_turn_decides_between_text_and_voice() {
    let dir = dir();
    let db = created(&dir);
    // Solo cuentan las sesiones con turnos: la del último turno guardado (PN2b).
    let voice = session(&db, Channel::Voice);
    user_text(&db, voice, "de voz");
    assert_eq!(reader(&dir).latest_session().expect("última"), Some(voice));
    let text = session(&db, Channel::Text);
    assert!(text > voice);
    user_text(&db, text, "de texto");
    assert_eq!(reader(&dir).latest_session().expect("última"), Some(text));
    // Una sesión nueva SIN turnos no gana aunque su id sea mayor.
    let empty = session(&db, Channel::Voice);
    assert!(empty > text);
    assert_eq!(reader(&dir).latest_session().expect("última"), Some(text));
    let voice2 = session(&db, Channel::Voice);
    user_text(&db, voice2, "otra vez de voz");
    assert_eq!(reader(&dir).latest_session().expect("última"), Some(voice2));
}

#[test]
fn newer_compaction_and_meet_summary_sessions_are_ignored() {
    let dir = dir();
    let db = created(&dir);
    let text = session(&db, Channel::Text);
    user_text(&db, text, "hola");
    let comp = session(&db, Channel::Compaction);
    user_text(&db, comp, "resumen");
    let meet = session(&db, Channel::MeetSummary);
    user_text(&db, meet, "acta");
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
    assert!(shown[0].tools().is_empty());
    assert_eq!(shown[1].tools(), ["list_dir", "get_time", "list_dir"]);
    assert_eq!(shown[1].text, "");
}

#[test]
fn tool_calls_bring_the_args_that_say_what_was_done_and_never_the_content() {
    let dir = dir();
    let db = created(&dir);
    let s = session(&db, Channel::Text);
    turn(
        &db,
        s,
        0,
        "assistant",
        concat!(
            r#"[{"type":"tool_call","data":{"call_id":"a","name":"gmail","args":{"#,
            r#""action":"send","to":["ana@x.es","b@x.es","c@x.es"],"subject":"S","body":"CUERPO"}}},"#,
            r#"{"type":"tool_call","data":{"call_id":"b","name":"system","args":{"action":"volume_set","value":40}}},"#,
            r#"{"type":"tool_call","data":{"call_id":"c","name":"fs","args":{"action":"write","path":{"x":1},"content":"TEXTO"}}},"#,
            r#"{"type":"tool_call","data":{"call_id":"d","name":"calendar","args":{"action":"range","from":"2026-11-01","to":"2026-11-02"}}},"#,
            r#"{"type":"tool_call","data":{"call_id":"e","name":"x","args":"no objeto"}},"#,
            r#""suelto"]"#
        ),
    );
    let shown = reader(&dir).conversation_turns(s).expect("turnos");
    let tools = &shown[0].calls;
    assert_eq!(shown[0].tools(), ["gmail", "system", "fs", "calendar", "x"]);
    assert_eq!(tools[0].action.as_deref(), Some("send"));
    assert_eq!(tools[0].to.as_deref(), Some("ana@x.es"));
    assert_eq!(tools[0].to_more, 2);
    assert_eq!(tools[1].value.as_deref(), Some("40"));
    assert_eq!(tools[2].path, None, "un objeto no sale como JSON crudo");
    assert_eq!(
        (
            tools[3].from.as_deref(),
            tools[3].to.as_deref(),
            tools[3].to_more
        ),
        (Some("2026-11-01"), Some("2026-11-02"), 0)
    );
    assert_eq!(
        tools[4],
        ShownTool {
            name: "x".into(),
            ..ShownTool::default()
        }
    );
    assert_eq!(shown[0].skipped, 1, "la parte que no es objeto se cuenta");
    assert!(!format!("{shown:?}").contains("CUERPO"));
    assert!(!format!("{shown:?}").contains("TEXTO"));
}

#[test]
fn every_tool_arg_lands_in_its_own_field() {
    let dir = dir();
    let db = created(&dir);
    let s = session(&db, Channel::Text);
    turn(
        &db,
        s,
        0,
        "assistant",
        concat!(
            r#"[{"type":"tool_call","data":{"call_id":"a","name":"n","args":{"#,
            r#""action":"A","path":"P","dest":"D","name":"N","query":"Q","folder":"F","url":"U","#,
            r#""email":"E","title":"T","from":"FR","to":["TO","t2","t3","t4"],"value":7}}}]"#
        ),
    );
    let shown = reader(&dir).conversation_turns(s).expect("turnos");
    let some = |v: &str| Some(v.to_owned());
    assert_eq!(
        shown[0].calls,
        [ShownTool {
            name: "n".into(),
            action: some("A"),
            path: some("P"),
            dest: some("D"),
            target_name: some("N"),
            query: some("Q"),
            folder: some("F"),
            url: some("U"),
            email: some("E"),
            title: some("T"),
            from: some("FR"),
            to: some("TO"),
            to_more: 3,
            value: some("7"),
            ok: None,
        }]
    );
}

#[test]
fn each_call_carries_how_its_result_ended() {
    let dir = dir();
    let db = created(&dir);
    let s = session(&db, Channel::Text);
    turn(
        &db,
        s,
        0,
        "assistant",
        concat!(
            r#"[{"type":"tool_call","data":{"call_id":"ok","name":"fs","args":{}}},"#,
            r#"{"type":"tool_call","data":{"call_id":"no","name":"gmail","args":{}}},"#,
            r#"{"type":"tool_call","data":{"call_id":"cut","name":"system","args":{}}}]"#
        ),
    );
    turn(
        &db,
        s,
        1,
        "tool",
        concat!(
            r#"[{"type":"tool_result","data":{"call_id":"ok","content":"hecho","is_error":false}},"#,
            r#"{"type":"tool_result","data":{"call_id":"no","content":"el usuario rechazó esta acción","is_error":true}}]"#
        ),
    );
    let shown = reader(&dir).conversation_turns(s).expect("turnos");
    let ok: Vec<Option<bool>> = shown[0].calls.iter().map(|c| c.ok).collect();
    assert_eq!(ok, [Some(true), Some(false), None]);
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
fn the_time_is_read_as_stored_and_the_text_keeps_unicode_and_sql_chars() {
    let dir = dir();
    let db = created(&dir);
    let s = session(&db, Channel::Text);
    let text = "ñandú 👩\u{200D}💻 '; DROP TABLE turns; --";
    let parts = serde_like_text(text);
    turn(&db, s, 0, "user", &parts);
    let shown = reader(&dir).conversation_turns(s).expect("turnos");
    assert_eq!(shown[0].at_local, T0);
    assert_eq!(shown[0].text, text);
    assert_eq!(
        shown[0],
        ShownTurn {
            role: ShownRole::User,
            at_local: T0.into(),
            text: text.into(),
            calls: vec![],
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
    assert_eq!(shown[0].tools(), ["get_time"]);
    assert_eq!(shown[0].skipped, 9);
    assert_eq!(
        (shown[1].role, shown[1].text.as_str(), shown[1].skipped),
        (ShownRole::User, "", 0),
        "`[]` es un turno vacío, no un fallo"
    );
    assert!(shown[1].tools().is_empty());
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

// ---------- F4-U06: history_sessions ----------

fn user_text(db: &Db, s: i64, text: &str) {
    turn(db, s, 0, "user", &serde_like_text(text));
}

#[test]
fn history_is_empty_without_sessions() {
    let dir = dir();
    drop(created(&dir));
    assert_eq!(reader(&dir).history_sessions().expect("historia"), vec![]);
}

#[test]
fn history_caps_at_200_newest_first() {
    let dir = dir();
    let db = created(&dir);
    let ids: Vec<i64> = (0..201)
        .map(|i| {
            let s = session(&db, Channel::Text);
            user_text(&db, s, &format!("n{i}"));
            s
        })
        .collect();
    let rows = reader(&dir).history_sessions().expect("historia");
    assert_eq!(rows.len(), 200);
    let got: Vec<i64> = rows.iter().map(|r| r.id).collect();
    let want: Vec<i64> = ids.iter().rev().take(200).copied().collect();
    assert_eq!(got, want, "de la más nueva a la más vieja");
    assert!(!got.contains(&ids[0]), "la más vieja queda fuera");
    assert_eq!(rows[0].preview, "n200");
}

#[test]
fn history_hides_compaction_and_sessions_without_turns() {
    let dir = dir();
    let db = created(&dir);
    let shown = session(&db, Channel::Voice);
    user_text(&db, shown, "hola");
    let empty = session(&db, Channel::Text);
    let comp = session(&db, Channel::Compaction);
    user_text(&db, comp, "resumen");
    let meet = session(&db, Channel::MeetSummary);
    user_text(&db, meet, "acta");
    let ids: Vec<i64> = reader(&dir)
        .history_sessions()
        .expect("historia")
        .iter()
        .map(|r| r.id)
        .collect();
    assert_eq!(ids, [meet, shown], "sin compaction ni la vacía {empty}");
}

#[test]
fn history_keeps_compacted_from_and_the_channel() {
    let dir = dir();
    let db = created(&dir);
    let old = session(&db, Channel::Text);
    user_text(&db, old, "antes");
    let new = db
        .insert_session(T0, Channel::Voice, "Eres Dayana.", "[]", Some(old))
        .expect("sesión");
    user_text(&db, new, "después");
    let rows = reader(&dir).history_sessions().expect("historia");
    assert_eq!(
        rows,
        vec![
            SessionRow {
                id: new,
                started_local: T0.to_owned(),
                channel: "voice".into(),
                compacted_from: Some(old),
                preview: "después".into(),
            },
            SessionRow {
                id: old,
                started_local: T0.to_owned(),
                channel: "text".into(),
                compacted_from: None,
                preview: "antes".into(),
            },
        ]
    );
}

#[test]
fn preview_is_the_first_line_of_the_first_user_turn_by_seq() {
    let dir = dir();
    let db = created(&dir);
    let s = session(&db, Channel::Text);
    // Desordenados: el primer turno `user` sale de `seq`, no del id; el `assistant` va antes.
    turn(&db, s, 2, "user", r#"[{"type":"text","data":"segundo"}]"#);
    turn(
        &db,
        s,
        0,
        "assistant",
        r#"[{"type":"text","data":"bienvenido"}]"#,
    );
    turn(
        &db,
        s,
        1,
        "user",
        r#"[{"type":"text","data":"primera\nlinea dos"},{"type":"text","data":"otra parte"}]"#,
    );
    let rows = reader(&dir).history_sessions().expect("historia");
    assert_eq!(rows[0].preview, "primera");
}

#[test]
fn preview_skips_odd_parts_and_is_empty_without_user_text() {
    let dir = dir();
    let db = created(&dir);
    let odd = session(&db, Channel::Text);
    turn(
        &db,
        odd,
        0,
        "user",
        r#"[42,null,{"type":"thinking","data":"x"},{"type":"text","data":{"no":"texto"}},{"type":"text","data":"vale"}]"#,
    );
    let only_assistant = session(&db, Channel::Text);
    turn(
        &db,
        only_assistant,
        0,
        "assistant",
        r#"[{"type":"text","data":"hola"}]"#,
    );
    let no_text = session(&db, Channel::Text);
    turn(&db, no_text, 0, "user", "5");
    let rows = reader(&dir)
        .history_sessions()
        .expect("una parte rara no tumba la consulta");
    let preview = |id: i64| rows.iter().find(|r| r.id == id).map(|r| r.preview.as_str());
    assert_eq!(preview(odd), Some("vale"));
    assert_eq!(preview(only_assistant), Some(""), "sin turno user");
    assert_eq!(preview(no_text), Some(""), "sin texto mostrable");
}

#[test]
fn preview_keeps_unicode_and_sql_chars() {
    let dir = dir();
    let db = created(&dir);
    let s = session(&db, Channel::Text);
    let text = "ñandú 👩\u{200D}💻 '; DROP TABLE turns; --";
    user_text(&db, s, text);
    assert_eq!(
        reader(&dir).history_sessions().expect("historia")[0].preview,
        text
    );
}

/// Hora local con el formato real de producción (`Db::local_now`: `AAAA-MM-DD HH:MM`).
const LOCAL: &str = "2026-11-17 16:03";

#[test]
fn history_time_is_read_as_stored_local() {
    // AR-09a: pasarla otra vez por `localtime` la desplazaba (UTC−5) y le añadía segundos.
    let dir = dir();
    let db = created(&dir);
    let s = db
        .insert_session(LOCAL, Channel::Text, "Eres Dayana.", "[]", None)
        .expect("sesión");
    user_text(&db, s, "hola");
    let rows = reader(&dir).history_sessions().expect("historia");
    assert_eq!(rows[0].started_local, LOCAL);
}

// ---------- F4-U06: recent_actions ----------

fn action(db: &Db, summary: &str, approval: Approval, outcome: Outcome, exit: Option<i32>) -> i64 {
    action_at(db, T0, summary, approval, outcome, exit)
}

fn action_at(
    db: &Db,
    ts: &str,
    summary: &str,
    approval: Approval,
    outcome: Outcome,
    exit: Option<i32>,
) -> i64 {
    db.insert_action(&NewAction {
        ts,
        session_id: None,
        tool: "run_command",
        summary,
        detail_json: None,
        risk: "critico",
        needs_approval: !matches!(approval, Approval::NotRequired),
        approval,
        outcome,
        exit_code: exit,
        duration_ms: exit.map(|_| 5),
    })
    .expect("acción")
}

/// Una acción por cada valor posible de `actions.approval`, en este orden.
fn all_five(db: &Db) {
    action(db, "a0", Approval::NotRequired, Outcome::Ok, Some(0));
    action(
        db,
        "a1",
        Approval::Approved(ApprovedBy::SudoWindow),
        Outcome::Ok,
        Some(0),
    );
    action(db, "a2", Approval::Rejected, Outcome::NotExecuted, None);
    action(db, "a3", Approval::Expired, Outcome::NotExecuted, None);
    action(db, "a4", Approval::Cancelled, Outcome::NotExecuted, None);
}

#[test]
fn actions_are_empty_without_rows() {
    let dir = dir();
    drop(created(&dir));
    assert_eq!(
        reader(&dir).recent_actions(false).expect("registro"),
        vec![]
    );
    assert_eq!(reader(&dir).recent_actions(true).expect("registro"), vec![]);
}

#[test]
fn actions_cap_at_500_newest_first() {
    let dir = dir();
    let db = created(&dir);
    for i in 0..501 {
        action(
            &db,
            &format!("n{i}"),
            Approval::NotRequired,
            Outcome::Ok,
            Some(0),
        );
    }
    let rows = reader(&dir).recent_actions(false).expect("registro");
    assert_eq!(rows.len(), 500);
    assert_eq!(rows[0].summary, "n500");
    assert_eq!(rows[499].summary, "n1", "la más vieja (n0) queda fuera");
}

#[test]
fn the_critical_filter_cap_applies_after_filtering() {
    let dir = dir();
    let db = created(&dir);
    action(
        &db,
        "vieja crítica",
        Approval::Rejected,
        Outcome::NotExecuted,
        None,
    );
    for i in 0..600 {
        action(
            &db,
            &format!("n{i}"),
            Approval::NotRequired,
            Outcome::Ok,
            Some(0),
        );
    }
    let rows = reader(&dir).recent_actions(true).expect("registro");
    assert_eq!(
        rows.len(),
        1,
        "las 500 más recientes no críticas no tapan a la crítica"
    );
    assert_eq!(rows[0].summary, "vieja crítica");
}

#[test]
fn without_the_filter_all_five_approvals_come_newest_first() {
    let dir = dir();
    let db = created(&dir);
    all_five(&db);
    let rows = reader(&dir).recent_actions(false).expect("registro");
    let got: Vec<(&str, &str)> = rows
        .iter()
        .map(|r| (r.summary.as_str(), r.approval.as_str()))
        .collect();
    assert_eq!(
        got,
        [
            ("a4", "cancelada"),
            ("a3", "caducada"),
            ("a2", "rechazada"),
            ("a1", "aprobada"),
            ("a0", "no_requerida"),
        ]
    );
}

#[test]
fn only_critical_drops_just_no_requerida() {
    let dir = dir();
    let db = created(&dir);
    all_five(&db);
    let rows = reader(&dir).recent_actions(true).expect("registro");
    let got: Vec<&str> = rows.iter().map(|r| r.approval.as_str()).collect();
    assert_eq!(got, ["cancelada", "caducada", "rechazada", "aprobada"]);
}

#[test]
fn action_time_is_read_as_stored_local() {
    let dir = dir();
    let db = created(&dir);
    action_at(
        &db,
        LOCAL,
        "ls",
        Approval::NotRequired,
        Outcome::Ok,
        Some(0),
    );
    let rows = reader(&dir).recent_actions(false).expect("registro");
    assert_eq!(rows[0].ts_local, LOCAL);
}

#[test]
fn an_action_row_carries_every_column_and_the_local_time() {
    let dir = dir();
    let db = created(&dir);
    action(
        &db,
        "apt update",
        Approval::Approved(ApprovedBy::SudoWindow),
        Outcome::Error,
        Some(100),
    );
    action(&db, "ls", Approval::NotRequired, Outcome::Ok, Some(0));
    action(&db, "rm", Approval::Rejected, Outcome::NotExecuted, None);
    let rows = reader(&dir).recent_actions(false).expect("registro");
    assert_eq!(
        rows[2],
        ActionRow {
            ts_local: T0.to_owned(),
            tool: "run_command".into(),
            summary: "apt update".into(),
            risk: "critico".into(),
            approval: "aprobada".into(),
            approved_by: Some("sudo_window".into()),
            outcome: "error".into(),
            exit_code: Some(100),
        }
    );
    assert_eq!(
        (rows[1].approved_by.clone(), rows[1].exit_code),
        (None, Some(0))
    );
    assert_eq!(
        (
            rows[0].approved_by.clone(),
            rows[0].exit_code,
            rows[0].outcome.as_str()
        ),
        (None, None, "no_ejecutada")
    );
}

#[test]
fn action_text_keeps_unicode_and_sql_chars() {
    let dir = dir();
    let db = created(&dir);
    let summary = "borra 'ñandú' 👩\u{200D}💻; DROP TABLE actions; --";
    action(&db, summary, Approval::Rejected, Outcome::NotExecuted, None);
    assert_eq!(
        reader(&dir).recent_actions(true).expect("registro")[0].summary,
        summary
    );
}

// ---------- F4-U06, ronda 1: el aviso del tope, la vista previa y la G3 de la VPS ----------

#[test]
fn history_page_says_when_older_sessions_are_left_out() {
    let dir = dir();
    let db = created(&dir);
    for i in 0..200 {
        let s = session(&db, Channel::Text);
        user_text(&db, s, &format!("n{i}"));
    }
    let page = reader(&dir).history_page().expect("historia");
    assert_eq!((page.rows.len(), page.more), (200, false), "justo el tope");
    let s = session(&db, Channel::Text);
    user_text(&db, s, "n200");
    let page = reader(&dir).history_page().expect("historia");
    assert_eq!((page.rows.len(), page.more), (200, true), "una de más");
    assert_eq!(page.rows[0].preview, "n200");
    assert_eq!(
        page.rows,
        reader(&dir).history_sessions().expect("historia")
    );
}

#[test]
fn actions_page_says_when_older_actions_are_left_out_after_filtering() {
    let dir = dir();
    let db = created(&dir);
    for i in 0..500 {
        action(
            &db,
            &format!("n{i}"),
            Approval::NotRequired,
            Outcome::Ok,
            Some(0),
        );
    }
    let r = reader(&dir);
    let page = r.actions_page(false).expect("registro");
    assert_eq!((page.rows.len(), page.more), (500, false), "justo el tope");
    let critical = r.actions_page(true).expect("registro");
    assert_eq!((critical.rows.len(), critical.more), (0, false));
    action(
        &db,
        "crítica",
        Approval::Rejected,
        Outcome::NotExecuted,
        None,
    );
    let page = r.actions_page(false).expect("registro");
    assert_eq!((page.rows.len(), page.more), (500, true), "una de más");
    assert_eq!(page.rows[0].summary, "crítica");
    assert_eq!(page.rows, r.recent_actions(false).expect("registro"));
    let critical = r.actions_page(true).expect("registro");
    assert_eq!(
        (critical.rows.len(), critical.more),
        (1, false),
        "el filtro va antes del tope"
    );
}

#[test]
fn preview_is_the_first_non_empty_line_even_across_parts() {
    let dir = dir();
    let db = created(&dir);
    let leading = session(&db, Channel::Text);
    turn(
        &db,
        leading,
        0,
        "user",
        r#"[{"type":"text","data":"\nhola"}]"#,
    );
    let blank_part = session(&db, Channel::Text);
    turn(
        &db,
        blank_part,
        0,
        "user",
        r#"[{"type":"text","data":"  \n"},{"type":"text","data":"segunda parte\nmás"}]"#,
    );
    let rows = reader(&dir).history_sessions().expect("historia");
    let preview = |id: i64| rows.iter().find(|r| r.id == id).map(|r| r.preview.as_str());
    assert_eq!(preview(leading), Some("hola"));
    assert_eq!(preview(blank_part), Some("segunda parte"));
}

/// G3 de la VPS (F4-U05a y F4-U06): las consultas de la ventana sobre una COPIA de la BD real.
/// `DAYANA_TEST_DB=/ruta/copia.db cargo test -p dayana-common --test window_db -- --ignored`
/// (la copia, en 600). Sin la variable, avisa y termina.
#[test]
#[ignore = "necesita DAYANA_TEST_DB con una copia de la BD real"]
fn real_db_copy_answers_every_window_query() {
    let Some(path) = std::env::var_os("DAYANA_TEST_DB") else {
        eprintln!("DAYANA_TEST_DB no está definida: no hay copia que leer");
        return;
    };
    let db = Db::open_existing(Path::new(&path)).expect("abrir la copia");
    let latest = db.latest_session().expect("latest_session");
    if let Some(id) = latest {
        let turns = db.conversation_turns(id).expect("conversation_turns");
        eprintln!("última sesión {id}: {} turnos", turns.len());
    }
    let history = db.history_page().expect("history_page");
    assert!(history.rows.len() <= 200);
    assert!(
        history.rows.windows(2).all(|w| w[0].id > w[1].id),
        "de la más nueva a la más vieja"
    );
    assert!(history.rows.iter().all(|r| r.channel != "compaction"));
    if let Some(latest) = latest {
        assert!(
            history.rows.iter().any(|r| r.id == latest)
                || db.conversation_turns(latest).expect("turnos").is_empty(),
            "la última sesión con turnos está en el historial"
        );
    }
    let all = db.actions_page(false).expect("actions_page(false)");
    let critical = db.actions_page(true).expect("actions_page(true)");
    assert!(all.rows.len() <= 500 && critical.rows.len() <= 500);
    assert!(critical.rows.iter().all(|a| a.approval != "no_requerida"));
    assert!(critical.rows.len() <= all.rows.len() || all.more);
    eprintln!(
        "historial: {} (más: {}); registro: {} (más: {}), con aprobación: {}",
        history.rows.len(),
        history.more,
        all.rows.len(),
        all.more,
        critical.rows.len()
    );
}

// ======================================================================================
// MB-17b (RF-06.1, D-65): datos de resumen de la ventana.
//
// CONTRATO (db_summary.rs, un `mod` de la BD; la API pública es esta):
//   impl Db {
//       /// Todas las notas (D-65), también las ya avisadas.
//       pub fn count_notes(&self) -> Result<i64, DbError>;
//       /// El primer recordatorio con `remind_at > now_utc` y `reminded = 0`; el más cercano
//       /// (empate: el id menor). `remind_local` en hora local `AAAA-MM-DD HH:MM`. `None` si no hay.
//       pub fn next_reminder(&self, now_utc: &str) -> Result<Option<NextReminder>, DbError>;
//   }
//   #[derive(Debug, Clone, PartialEq, Eq)]
//   pub struct NextReminder { pub id: i64, pub title: String, pub remind_local: String }
//   (se exporta en `dayana_common::db`, junto a `StoredNote`).
// ======================================================================================

mod mb17b_summary {
    use super::*;
    use dayana_common::db::NextReminder;

    fn note(db: &Db, title: &str, remind_local: Option<&str>) -> i64 {
        db.insert_note(&NewNote {
            created_at: T0,
            title,
            body: "",
            remind_local,
            source: NoteSource::Window,
            about_user: false,
        })
        .expect("nota")
    }

    /// Fija `remind_at` en UTC sin pasar por la zona horaria del equipo.
    fn set_utc(dir: &TempDir, id: i64, remind_at: &str) {
        let conn = Connection::open(db_path(dir)).expect("abrir");
        conn.execute(
            "UPDATE notes SET remind_at = ?1 WHERE id = ?2",
            rusqlite::params![remind_at, id],
        )
        .expect("update");
    }

    fn mark_reminded(dir: &TempDir, id: i64) {
        let conn = Connection::open(db_path(dir)).expect("abrir");
        conn.execute("UPDATE notes SET reminded = 1 WHERE id = ?1", [id])
            .expect("update");
    }

    #[test]
    fn count_notes_counts_every_note_with_or_without_reminder() {
        let dir = dir();
        let db = created(&dir);
        assert_eq!(db.count_notes().expect("contar"), 0);
        let a = note(&db, "a", None);
        note(&db, "b", Some("2099-01-01 09:00"));
        note(&db, "c", Some("2000-01-01 09:00"));
        mark_reminded(&dir, a);
        assert_eq!(db.count_notes().expect("contar"), 3);
        // La ventana lo lee con el manejador de solo lectura.
        assert_eq!(reader(&dir).count_notes().expect("contar"), 3);
        assert!(db.delete_note(a).expect("borrar"));
        assert_eq!(db.count_notes().expect("contar"), 2);
    }

    #[test]
    fn next_reminder_is_none_without_notes_or_reminders() {
        let dir = dir();
        let db = created(&dir);
        assert_eq!(db.next_reminder(T0).expect("consulta"), None);
        note(&db, "sin hora", None);
        assert_eq!(db.next_reminder(T0).expect("consulta"), None);
    }

    #[test]
    fn next_reminder_is_the_nearest_future_one_in_local_time() {
        let dir = dir();
        let db = created(&dir);
        note(&db, "lejos", Some("2099-03-01 09:00"));
        let near = note(&db, "cerca", Some("2099-01-02 09:30"));
        note(&db, "en medio", Some("2099-02-01 09:00"));
        // Hora local ida y vuelta: se devuelve tal cual se guardó, sea cual sea la zona.
        assert_eq!(
            db.next_reminder(T0).expect("consulta"),
            Some(NextReminder {
                id: near,
                title: "cerca".to_owned(),
                remind_local: "2099-01-02 09:30".to_owned(),
            })
        );
        assert_eq!(
            reader(&dir)
                .next_reminder(T0)
                .expect("consulta")
                .map(|r| r.id),
            Some(near)
        );
    }

    #[test]
    fn next_reminder_skips_past_reminded_and_the_exact_now() {
        let dir = dir();
        let db = created(&dir);
        let past = note(&db, "pasado", Some("2000-01-01 09:00"));
        let done = note(&db, "avisado", Some("2099-01-01 09:00"));
        let now = note(&db, "justo ahora", Some("2099-01-01 10:00"));
        let next = note(&db, "siguiente", Some("2099-06-01 09:00"));
        mark_reminded(&dir, done);
        set_utc(&dir, now, T0); // remind_at == ahora: no es «> ahora»
        let got = db.next_reminder(T0).expect("consulta").expect("alguno");
        assert_eq!(got.id, next, "pasado {past}, avisado {done}, ahora {now}");
        // Un segundo después del límite, ya cuenta el de «justo ahora» solo si es posterior.
        set_utc(&dir, now, "2026-11-04T10:00:01Z");
        let got = db.next_reminder(T0).expect("consulta").expect("alguno");
        assert_eq!(got.id, now);
        // Si todos pasan o están avisados, ninguno.
        assert_eq!(
            db.next_reminder("2100-01-01T00:00:00Z").expect("consulta"),
            None
        );
    }

    #[test]
    fn next_reminder_ties_go_to_the_lowest_id_and_keep_the_text_as_stored() {
        let dir = dir();
        let db = created(&dir);
        let first = note(
            &db,
            "uno 'o' \"dos\" ñ 🙂; DROP TABLE notes",
            Some("2099-01-01 09:00"),
        );
        note(&db, "otro", Some("2099-01-01 09:00"));
        let got = db.next_reminder(T0).expect("consulta").expect("alguno");
        assert_eq!(got.id, first);
        // El saneado de lo que se muestra es de la vista, no de la BD.
        assert_eq!(got.title, "uno 'o' \"dos\" ñ 🙂; DROP TABLE notes");
        assert_eq!(
            db.count_notes().expect("contar"),
            2,
            "la tabla sigue entera"
        );
    }

    #[test]
    fn next_reminder_skips_a_row_whose_time_is_not_a_date() {
        let dir = dir();
        let db = created(&dir);
        let bad = note(&db, "rota", Some("2099-01-01 09:00"));
        let good = note(&db, "buena", Some("2099-06-01 09:00"));
        // Va antes que la buena al ordenar y no es una fecha: ni la tapa ni da error.
        set_utc(&dir, bad, "2099-01-01Tbasura");
        let got = db
            .next_reminder(T0)
            .expect("una fila rota no tumba la consulta");
        assert_eq!(got.map(|r| r.id), Some(good));
        set_utc(&dir, good, "zzz");
        assert_eq!(db.next_reminder(T0).expect("consulta"), None);
    }
}
