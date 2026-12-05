//! Pruebas de `db` (en su propio archivo, `db/tests.rs`).

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use rusqlite::params;

use super::notes::escape_like;
use super::*;
use tempfile::TempDir;

const NOW: &str = "2026-11-04T10:00:00Z";

fn open_tmp() -> (TempDir, Db) {
    let dir = TempDir::new().unwrap();
    let db = Db::open(&dir.path().join("dayana.db")).unwrap();
    (dir, db)
}

/// BD preparada "a mano" (sin `Db::open`), con modo 600 para que `Db::open` la acepte.
fn raw(dir: &TempDir) -> (PathBuf, Connection) {
    let path = dir.path().join("dayana.db");
    let conn = Connection::open(&path).unwrap();
    #[cfg(unix)]
    set_mode(&path, 0o600);
    (path, conn)
}

// Los modos solo existen en Unix; en Windows, la DACL se prueba en `tests_windows`.
#[cfg(unix)]
fn set_mode(p: &Path, mode: u32) {
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode)).unwrap();
}

#[cfg(unix)]
fn mode_of(p: &Path) -> u32 {
    std::fs::metadata(p).unwrap().permissions().mode() & 0o777
}

fn session(db: &Db) -> i64 {
    db.insert_session(NOW, Channel::Text, "sys", "[]", None)
        .unwrap()
}

fn turn(db: &Db, sid: i64, seq: i64) -> Result<i64, DbError> {
    db.insert_turn(sid, seq, "user", "[]", None, NOW)
}

fn pragma_i64(conn: &Connection, name: &str) -> i64 {
    conn.query_row(&format!("PRAGMA {name}"), [], |r| r.get(0))
        .unwrap()
}

fn journal_mode(conn: &Connection) -> String {
    conn.query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .unwrap()
}

fn count(conn: &Connection, sql: &str) -> i64 {
    conn.query_row(sql, [], |r| r.get(0)).unwrap()
}

fn table_count(conn: &Connection) -> i64 {
    count(
        conn,
        "SELECT count(*) FROM sqlite_master WHERE type='table' \
         AND name IN ('sessions','turns','notes','actions')",
    )
}

fn assert_append_only(r: rusqlite::Result<usize>) {
    let e = r.unwrap_err().to_string();
    assert!(e.contains("solo añadir"), "{e}");
}

fn insert_action(db: &Db, approval: &str, outcome: &str) -> rusqlite::Result<usize> {
    db.conn.execute(
        "INSERT INTO actions(ts,tool,summary,risk,approval,outcome) \
         VALUES('t','run_command','s','Safe',?1,?2)",
        [approval, outcome],
    )
}

fn insert_note(db: &Db, source: &str) -> rusqlite::Result<usize> {
    db.conn.execute(
        "INSERT INTO notes(created_at,updated_at,title,body,source) VALUES('t','t','a','b',?1)",
        [source],
    )
}

// --- Apertura, versión y ajustes ---

#[test]
fn empty_db_gets_version_1_and_four_tables() {
    let (_d, db) = open_tmp();
    assert_eq!(pragma_i64(&db.conn, "user_version"), 1);
    assert_eq!(table_count(&db.conn), 4);
}

#[test]
fn reopening_is_idempotent_and_keeps_data() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("dayana.db");
    let sid = session(&Db::open(&path).unwrap());
    let db = Db::open(&path).unwrap();
    assert_eq!(pragma_i64(&db.conn, "user_version"), 1);
    assert_eq!(table_count(&db.conn), 4);
    let n: i64 = db
        .conn
        .query_row("SELECT count(*) FROM sessions WHERE id=?1", [sid], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(n, 1);
}

#[test]
fn unknown_user_version_is_rejected() {
    for v in [2, 99, -1] {
        let dir = TempDir::new().unwrap();
        let (path, conn) = raw(&dir);
        conn.pragma_update(None, "user_version", v).unwrap();
        drop(conn);
        let r = Db::open(&path);
        assert!(
            matches!(r, Err(DbError::UnknownVersion(x)) if x == v),
            "versión {v}: {r:?}"
        );
    }
}

#[test]
fn unknown_version_leaves_db_untouched() {
    let dir = TempDir::new().unwrap();
    let (path, conn) = raw(&dir);
    conn.pragma_update(None, "user_version", 2).unwrap();
    drop(conn);
    assert!(matches!(Db::open(&path), Err(DbError::UnknownVersion(2))));
    let c = Connection::open(&path).unwrap();
    assert_eq!(journal_mode(&c), "delete");
    assert_eq!(count(&c, "SELECT count(*) FROM sqlite_master"), 0);
}

#[test]
fn partial_schema_rolls_back_and_keeps_version_0() {
    let dir = TempDir::new().unwrap();
    let (path, conn) = raw(&dir);
    conn.execute_batch("CREATE TABLE notes(x)").unwrap();
    drop(conn);
    assert!(matches!(Db::open(&path), Err(DbError::Sqlite(_))));
    let c = Connection::open(&path).unwrap();
    assert_eq!(pragma_i64(&c, "user_version"), 0);
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM sqlite_master WHERE name <> 'notes'"
        ),
        0
    );
}

#[test]
fn garbage_file_is_rejected_and_left_unchanged() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("dayana.db");
    let garbage = vec![b'x'; 4096];
    std::fs::write(&path, &garbage).unwrap();
    #[cfg(unix)]
    set_mode(&path, 0o600);
    assert!(matches!(Db::open(&path), Err(DbError::Sqlite(_))));
    assert_eq!(std::fs::read(&path).unwrap(), garbage);
}

#[test]
fn v1_db_in_delete_mode_is_switched_to_wal() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("dayana.db");
    let sid = session(&Db::open(&path).unwrap());
    let c = Connection::open(&path).unwrap();
    let m: String = c
        .pragma_update_and_check(None, "journal_mode", "DELETE", |r| r.get(0))
        .unwrap();
    assert_eq!(m, "delete");
    drop(c);
    let db = Db::open(&path).unwrap();
    assert_eq!(journal_mode(&db.conn), "wal");
    let n: i64 = db
        .conn
        .query_row("SELECT count(*) FROM sessions WHERE id=?1", [sid], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(n, 1);
}

#[test]
fn pragmas_are_applied_on_open() {
    let (_d, db) = open_tmp();
    assert_eq!(journal_mode(&db.conn), "wal");
    assert_eq!(pragma_i64(&db.conn, "busy_timeout"), 2000);
    assert_eq!(pragma_i64(&db.conn, "foreign_keys"), 1);
    assert!(
        db.conn
            .db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE)
            .unwrap()
    );
}

#[test]
fn defensive_mode_blocks_schema_tampering() {
    let (_d, db) = open_tmp();
    let r = db.conn.execute_batch(
        "PRAGMA writable_schema = ON; \
         DELETE FROM sqlite_master WHERE name = 'turns_no_delete';",
    );
    assert!(r.is_err(), "{r:?}");
    assert_eq!(
        count(
            &db.conn,
            "SELECT count(*) FROM sqlite_master WHERE name = 'turns_no_delete'"
        ),
        1
    );
}

// --- Archivo: permisos, tipo y nombres raros ---

#[cfg(unix)]
#[test]
fn new_db_and_its_wal_files_are_private() {
    let (d, db) = open_tmp();
    let sid = session(&db);
    turn(&db, sid, 0).unwrap();
    // Con la conexión abierta tras escribir, `-wal` y `-shm` existen en modo WAL.
    for name in ["dayana.db", "dayana.db-wal", "dayana.db-shm"] {
        assert_eq!(mode_of(&d.path().join(name)), 0o600, "{name}");
    }
}

#[cfg(unix)]
#[test]
fn existing_file_must_be_private_regular_file() {
    let dir = TempDir::new().unwrap();
    let file = |name: &str, mode: u32| {
        let p = dir.path().join(name);
        std::fs::write(&p, b"").unwrap();
        set_mode(&p, mode);
        p
    };
    let reason = |p: &Path| match Db::open(p) {
        Err(DbError::InsecureFile { reason, .. }) => reason,
        r => panic!("{p:?} debería dar InsecureFile: {r:?}"),
    };

    let ok = file("ok.db", 0o600);
    assert_eq!(table_count(&Db::open(&ok).unwrap().conn), 4);

    let group = file("group.db", 0o640);
    assert_eq!(reason(&group), "modo 640");
    assert_eq!(
        mode_of(&group),
        0o640,
        "no se corrigen permisos en silencio"
    );

    let others = file("others.db", 0o604);
    assert_eq!(reason(&others), "modo 604");

    let link = dir.path().join("link.db");
    std::os::unix::fs::symlink(&ok, &link).unwrap();
    assert_eq!(reason(&link), "es un enlace simbólico");

    let folder = dir.path().join("folder.db");
    std::fs::create_dir(&folder).unwrap();
    assert_eq!(reason(&folder), "es un directorio");
}

#[test]
fn missing_parent_dir_is_io_error() {
    let dir = TempDir::new().unwrap();
    let r = Db::open(&dir.path().join("no/existe/dayana.db"));
    assert!(matches!(r, Err(DbError::Io { .. })), "{r:?}");
}

#[test]
fn relative_path_is_rejected_before_touching_disk() {
    for name in ["file:dayana.db?mode=memory", "dayana.db"] {
        let r = Db::open(Path::new(name));
        assert!(
            matches!(r, Err(DbError::RelativePath { .. })),
            "{name}: {r:?}"
        );
        // Relativa al directorio actual, que la prueba no cambia.
        assert!(!Path::new(name).exists(), "{name} no debe crearse");
    }
}

#[test]
#[cfg_attr(
    windows,
    ignore = "`:` y `?` no valen en un nombre de archivo de Windows y la ruta se rechaza a propósito; en Windows lo cubre relative_path_is_rejected_before_touching_disk"
)]
fn absolute_path_with_uri_like_name_is_a_real_file() {
    let dir = TempDir::new().unwrap();
    let real = dir.path().join("file:dayana.db?mode=memory");
    let sid = session(&Db::open(&real).unwrap());
    #[cfg(unix)]
    assert_eq!(mode_of(&real), 0o600);
    let c = Connection::open(&real).unwrap();
    let n: i64 = c
        .query_row("SELECT count(*) FROM sessions WHERE id=?1", [sid], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(n, 1);
}

// --- Sesiones ---

#[test]
fn local_now_has_minute_format() {
    let dir = tempfile::tempdir().expect("tmp");
    let db = Db::open(&dir.path().join("t.db")).expect("abrir");
    let now = db.local_now().expect("hora");
    let b = now.as_bytes();
    let digits = |r: std::ops::Range<usize>| b[r].iter().all(u8::is_ascii_digit);
    assert!(
        now.len() == 16
            && digits(0..4)
            && b[4] == b'-'
            && digits(5..7)
            && b[7] == b'-'
            && digits(8..10)
            && b[10] == b' '
            && digits(11..13)
            && b[13] == b':'
            && digits(14..16),
        "formato inesperado: {now}"
    );
}

#[test]
fn insert_session_roundtrip() {
    type Row = (
        i64,
        String,
        Option<String>,
        String,
        String,
        String,
        Option<i64>,
    );
    let (_d, db) = open_tmp();
    let mut prev = None;
    for (channel, text) in [
        (Channel::Voice, "voice"),
        (Channel::Text, "text"),
        (Channel::MeetSummary, "meet_summary"),
        (Channel::Compaction, "compaction"),
    ] {
        let id = db
            .insert_session(
                "2026-11-04T10:00:01Z",
                channel,
                "eres Dayana",
                "[{\"name\":\"t\"}]",
                prev,
            )
            .unwrap();
        let row: Row = db
            .conn
            .query_row(
                "SELECT id, started_at, ended_at, channel, system_prompt, tools_json, \
                 compacted_from FROM sessions WHERE id=?1",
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
                    ))
                },
            )
            .unwrap();
        let expected: Row = (
            id,
            "2026-11-04T10:00:01Z".into(),
            None,
            text.into(),
            "eres Dayana".into(),
            "[{\"name\":\"t\"}]".into(),
            prev,
        );
        assert_eq!(row, expected);
        prev = Some(id);
    }
    assert!(
        db.insert_session(NOW, Channel::Text, "s", "[]", Some(999))
            .is_err()
    );
}

#[test]
fn outcome_as_sql_matches_the_check_of_actions() {
    // `match` sin `_ =>`: un valor nuevo no compila hasta entrar en la lista.
    fn listed(o: Outcome) -> Outcome {
        match o {
            Outcome::Ok
            | Outcome::Error
            | Outcome::Cancelled
            | Outcome::NotExecuted
            | Outcome::AuthCancelled => o,
        }
    }
    let outcomes = [
        Outcome::Ok,
        Outcome::Error,
        Outcome::Cancelled,
        Outcome::NotExecuted,
        Outcome::AuthCancelled,
    ]
    .map(listed);
    let (_d, db) = open_tmp();
    let mut seen = Vec::new();
    for o in outcomes {
        let v = o.as_sql();
        assert!(
            insert_action(&db, "aprobada", v).is_ok(),
            "{v} fuera del CHECK"
        );
        seen.push(v);
    }
    // Y al revés: los valores del CHECK del esquema son exactamente estos.
    let line = SCHEMA
        .lines()
        .find(|l| l.trim_start().starts_with("outcome"))
        .unwrap();
    let inside = line.split('(').nth(2).unwrap().split(')').next().unwrap();
    let mut in_check: Vec<&str> = inside
        .split(',')
        .map(|x| x.trim().trim_matches('\''))
        .collect();
    in_check.sort_unstable();
    seen.sort_unstable();
    assert_eq!(seen, in_check);
    assert!(insert_action(&db, "aprobada", "inventado").is_err());
}

#[test]
fn approval_as_sql_matches_the_check_of_actions() {
    // `match` sin `_ =>`: un valor nuevo no compila hasta entrar en la lista.
    fn listed(a: Approval) -> Approval {
        match a {
            Approval::NotRequired
            | Approval::Approved(_)
            | Approval::Rejected
            | Approval::Expired
            | Approval::Cancelled => a,
        }
    }
    let approvals = [
        Approval::NotRequired,
        Approval::Approved(ApprovedBy::Window),
        Approval::Rejected,
        Approval::Expired,
        Approval::Cancelled,
    ]
    .map(listed);
    let (_d, db) = open_tmp();
    let mut seen = Vec::new();
    for a in approvals {
        let v = a.as_sql();
        assert!(insert_action(&db, v, "ok").is_ok(), "{v} fuera del CHECK");
        seen.push(v);
    }
    // Y al revés: los valores del CHECK del esquema son exactamente estos.
    let line = SCHEMA
        .lines()
        .find(|l| l.trim_start().starts_with("approval"))
        .unwrap();
    let inside = line.split('(').nth(2).unwrap().split(')').next().unwrap();
    let mut in_check: Vec<&str> = inside
        .split(',')
        .map(|x| x.trim().trim_matches('\''))
        .collect();
    in_check.sort_unstable();
    seen.sort_unstable();
    assert_eq!(seen, in_check);
}

#[test]
fn insert_action_stores_every_field_and_every_enum_value() {
    let (_d, db) = open_tmp();
    let full = NewAction {
        ts: "2026-11-09 10:00",
        session_id: Some(7),
        tool: "run_command",
        summary: "rm x",
        detail_json: Some("{\"a\":1}"),
        risk: "Confirm(Delete)",
        needs_approval: true,
        approval: Approval::Approved(ApprovedBy::Window),
        outcome: Outcome::Error,
        exit_code: Some(2),
        duration_ms: Some(15),
    };
    let id = db.insert_action(&full).unwrap();
    type Row = (String, Option<i64>, String, String, Option<String>, String);
    let row: Row = db
        .conn
        .query_row(
            "SELECT ts, session_id, tool, summary, detail_json, risk FROM actions WHERE id=?1",
            [id],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            },
        )
        .unwrap();
    assert_eq!(
        row,
        (
            "2026-11-09 10:00".into(),
            Some(7),
            "run_command".into(),
            "rm x".into(),
            Some("{\"a\":1}".into()),
            "Confirm(Delete)".into()
        )
    );
    let rest: (String, Option<String>, String, Option<i32>, Option<i64>) = db
        .conn
        .query_row(
            "SELECT approval, approved_by, outcome, exit_code, duration_ms FROM actions \
             WHERE id=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .unwrap();
    assert_eq!(
        rest,
        (
            "aprobada".into(),
            Some("window".into()),
            "error".into(),
            Some(2),
            Some(15)
        )
    );
    // Los opcionales ausentes quedan NULL, y cada fila nueva tiene su id.
    let bare = NewAction {
        session_id: None,
        detail_json: None,
        exit_code: None,
        duration_ms: None,
        approval: Approval::NotRequired,
        outcome: Outcome::NotExecuted,
        ..full
    };
    let second = db.insert_action(&bare).unwrap();
    assert!(second > id);
    let nulls = count(
        &db.conn,
        "SELECT count(*) FROM actions WHERE id > 0 AND session_id IS NULL \
         AND detail_json IS NULL AND approved_by IS NULL AND exit_code IS NULL \
         AND duration_ms IS NULL",
    );
    assert_eq!(nulls, 1);
    // Sigue siendo de solo añadir.
    assert_append_only(
        db.conn
            .execute("UPDATE actions SET summary='otra' WHERE id=?1", [id]),
    );
}

#[test]
fn approved_by_comes_from_the_approver() {
    // `match` sin `_ =>`: un `ApprovedBy` nuevo no compila hasta entrar en la lista.
    fn text(a: ApprovedBy) -> &'static str {
        match a {
            ApprovedBy::Voice => "voice",
            ApprovedBy::Island => "island",
            ApprovedBy::Window => "window",
            ApprovedBy::SudoWindow => "sudo_window",
        }
    }
    let (_d, db) = open_tmp();
    for by in [
        ApprovedBy::Voice,
        ApprovedBy::Island,
        ApprovedBy::Window,
        ApprovedBy::SudoWindow,
    ] {
        let id = db
            .insert_action(&NewAction {
                approval: Approval::Approved(by),
                ..valid_action()
            })
            .unwrap();
        let stored: (String, Option<String>) = db
            .conn
            .query_row(
                "SELECT approval, approved_by FROM actions WHERE id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(stored, ("aprobada".into(), Some(text(by).into())));
    }
}

/// Fila válida de partida: ejecutada sin aprobación y con su código.
fn valid_action() -> NewAction<'static> {
    NewAction {
        ts: "2026-11-10 10:00",
        session_id: None,
        tool: "run_command",
        summary: "ls",
        detail_json: None,
        risk: "Allow",
        needs_approval: false,
        approval: Approval::NotRequired,
        outcome: Outcome::Ok,
        exit_code: Some(0),
        duration_ms: Some(1),
    }
}

#[test]
fn insert_action_rejects_impossible_rows_and_stores_nothing() {
    let (_d, db) = open_tmp();
    let mut bad = Vec::new();
    for outcome in [Outcome::Ok, Outcome::Error, Outcome::Cancelled] {
        for approval in [Approval::Rejected, Approval::Expired, Approval::Cancelled] {
            bad.push(NewAction {
                approval,
                outcome,
                exit_code: None,
                ..valid_action()
            });
        }
    }
    for outcome in [Outcome::NotExecuted, Outcome::AuthCancelled] {
        bad.push(NewAction {
            outcome,
            exit_code: Some(0),
            ..valid_action()
        });
    }
    // Lo crítico ejecutado sin pedir aprobación (TD M4), con cualquier resultado de ejecución.
    // Decide la marca, no el texto (TD N3): un texto que no empieza por `Confirm` no la salva.
    for outcome in [Outcome::Ok, Outcome::Error, Outcome::Cancelled] {
        for risk in [
            "Confirm(Sudo)",
            "Confirm(Delete)",
            "Confirm(UnverifiedCommand)",
            "Allow",
            "sin_clasificar",
        ] {
            bad.push(NewAction {
                risk,
                needs_approval: true,
                outcome,
                exit_code: None,
                ..valid_action()
            });
        }
    }
    // Un `error` crítico con código de salida también llegó a ejecutarse, aunque no tenga duración.
    bad.push(NewAction {
        risk: "Confirm(Delete)",
        needs_approval: true,
        outcome: Outcome::Error,
        exit_code: Some(1),
        duration_ms: None,
        ..valid_action()
    });
    for a in &bad {
        assert!(
            matches!(db.insert_action(a), Err(DbError::ImpossibleAction(_))),
            "{a:?}"
        );
    }
    assert_eq!(count(&db.conn, "SELECT count(*) FROM actions"), 0);
    // Y lo posible sí entra: sin ejecutar con cualquier aprobación, o ejecutado y aprobado.
    let mut good = vec![
        valid_action(),
        NewAction {
            approval: Approval::Approved(ApprovedBy::Island),
            outcome: Outcome::Cancelled,
            exit_code: None,
            ..valid_action()
        },
    ];
    for approval in [
        Approval::NotRequired,
        Approval::Approved(ApprovedBy::Window),
        Approval::Rejected,
        Approval::Expired,
        Approval::Cancelled,
    ] {
        for outcome in [Outcome::NotExecuted, Outcome::AuthCancelled] {
            good.push(NewAction {
                approval,
                outcome,
                exit_code: None,
                ..valid_action()
            });
            // Lo crítico que no se ejecutó entra con cualquier aprobación, también sin pedirla
            // (no cabía en la ventana, o la ventana `sudo` no se abrió).
            good.push(NewAction {
                risk: "Confirm(Sudo)",
                needs_approval: true,
                approval,
                outcome,
                exit_code: None,
                ..valid_action()
            });
        }
    }
    // Y lo crítico aprobado sí se ejecuta.
    good.push(NewAction {
        risk: "Confirm(Delete)",
        needs_approval: true,
        approval: Approval::Approved(ApprovedBy::Island),
        ..valid_action()
    });
    // Un fallo al preparar lo crítico (sin código ni duración) no ejecutó nada ni preguntó.
    good.push(NewAction {
        risk: "Confirm(WriteFile)",
        needs_approval: true,
        outcome: Outcome::Error,
        exit_code: None,
        duration_ms: None,
        ..valid_action()
    });
    for a in &good {
        assert!(db.insert_action(a).is_ok(), "{a:?}");
    }
}

// G2 de F2, TD N4: lo que se paró antes de clasificarlo entra sin riesgo conocido y sin contar
// como crítico, aunque quede `cancelada` con `no_requerida`.
#[test]
fn an_unclassified_cancelled_row_is_stored_as_such() {
    let (_d, db) = open_tmp();
    let row = NewAction {
        summary: "rm x",
        detail_json: Some("{\"motivo\":\"cancelada_al_comprobar\"}"),
        risk: "sin_clasificar",
        needs_approval: false,
        outcome: Outcome::Cancelled,
        exit_code: None,
        duration_ms: None,
        ..valid_action()
    };
    let id = db.insert_action(&row).expect("cabe");
    let stored: (String, String, String) = db
        .conn
        .query_row(
            "SELECT risk, approval, outcome FROM actions WHERE id=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .expect("leer");
    assert_eq!(
        stored,
        (
            "sin_clasificar".into(),
            "no_requerida".into(),
            "cancelada".into()
        )
    );
}

#[test]
fn last_turns_returns_the_tail_from_the_last_turn_that_is_not_a_tool() {
    let (_d, db) = open_tmp();
    assert!(db.last_turns(Channel::Text).unwrap().is_empty());
    let old = db
        .insert_session(NOW, Channel::Text, "p", "[]", None)
        .unwrap();
    db.insert_turn(old, 0, "user", "[]", None, NOW).unwrap();
    let s = db
        .insert_session(NOW, Channel::Text, "p", "[]", None)
        .unwrap();
    assert!(
        db.last_turns(Channel::Text).unwrap().is_empty(),
        "la sesión más reciente aún no tiene turnos"
    );
    for (seq, role) in [(0, "user"), (1, "assistant"), (2, "tool"), (3, "tool")] {
        db.insert_turn(s, seq, role, &format!("[{seq}]"), None, NOW)
            .unwrap();
    }
    // Otro canal no cuenta.
    let other = db
        .insert_session(NOW, Channel::Voice, "p", "[]", None)
        .unwrap();
    db.insert_turn(other, 0, "user", "[]", None, NOW).unwrap();
    let tail = db.last_turns(Channel::Text).unwrap();
    let got: Vec<(i64, i64, &str, &str)> = tail
        .iter()
        .map(|t| (t.session_id, t.seq, t.role.as_str(), t.parts_json.as_str()))
        .collect();
    assert_eq!(
        got,
        [
            (s, 1, "assistant", "[1]"),
            (s, 2, "tool", "[2]"),
            (s, 3, "tool", "[3]")
        ]
    );
}

#[test]
fn invalid_channel_is_rejected() {
    let (_d, db) = open_tmp();
    let r = db.conn.execute(
        "INSERT INTO sessions(started_at,channel,system_prompt,tools_json) VALUES('t','radio','s','[]')",
        [],
    );
    assert!(r.is_err());
}

#[test]
fn sessions_are_frozen_except_ended_at() {
    let (_d, db) = open_tmp();
    let sid = session(&db);
    let other = session(&db);
    db.conn
        .execute("UPDATE sessions SET ended_at='fin' WHERE id=?1", [sid])
        .unwrap();
    for set in [
        "id = 50",
        "rowid = 51",
        "oid = 52",
        "started_at = 'x'",
        "channel = 'voice'",
        "system_prompt = 'x'",
        "tools_json = '[1]'",
        "compacted_from = ?2",
    ] {
        let sql = format!("UPDATE sessions SET {set} WHERE id=?1");
        let r = if set.contains("?2") {
            db.conn.execute(&sql, [sid, other])
        } else {
            db.conn.execute(&sql, [sid])
        };
        assert_append_only(r);
    }
    assert_append_only(db.conn.execute("DELETE FROM sessions WHERE id=?1", [sid]));
    assert_append_only(db.conn.execute(
        "REPLACE INTO sessions(id,started_at,channel,system_prompt,tools_json) \
         VALUES(?1,'x','voice','x','[1]')",
        [sid],
    ));
    let row: (
        i64,
        String,
        Option<String>,
        String,
        String,
        String,
        Option<i64>,
    ) = db
        .conn
        .query_row(
            "SELECT id, started_at, ended_at, channel, system_prompt, tools_json, \
             compacted_from FROM sessions WHERE id=?1",
            [sid],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                ))
            },
        )
        .unwrap();
    assert_eq!(
        row,
        (
            sid,
            NOW.into(),
            Some("fin".into()),
            "text".into(),
            "sys".into(),
            "[]".into(),
            None
        )
    );
    assert_eq!(count(&db.conn, "SELECT count(*) FROM sessions"), 2);
}

// --- Turnos ---

#[test]
fn insert_turn_roundtrip_all_columns() {
    type Row = (
        i64,
        i64,
        String,
        String,
        Option<String>,
        Option<String>,
        Option<String>,
        String,
    );
    let (_d, db) = open_tmp();
    let sid = session(&db);
    let native = NativeTurn {
        provider: "anthropic",
        model: "claude-opus-5-5",
        json: "{\"thinking\":\"x\"}",
    };
    let a = db
        .insert_turn(
            sid,
            10,
            "assistant",
            "[{\"text\":\"hola\"}]",
            Some(native),
            "2026-11-04T10:00:02Z",
        )
        .unwrap();
    let b = db
        .insert_turn(sid, 11, "tool", "[{\"r\":1}]", None, "2026-11-04T10:00:03Z")
        .unwrap();
    assert!(b > a, "ids crecientes: {a} < {b}");
    let row = |id: i64| -> Row {
        db.conn
            .query_row(
                "SELECT session_id, seq, role, parts_json, native_provider, native_model, \
                 native_json, created_at FROM turns WHERE id=?1",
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
            .unwrap()
    };
    let expected_a: Row = (
        sid,
        10,
        "assistant".into(),
        "[{\"text\":\"hola\"}]".into(),
        Some("anthropic".into()),
        Some("claude-opus-5-5".into()),
        Some("{\"thinking\":\"x\"}".into()),
        "2026-11-04T10:00:02Z".into(),
    );
    let expected_b: Row = (
        sid,
        11,
        "tool".into(),
        "[{\"r\":1}]".into(),
        None,
        None,
        None,
        "2026-11-04T10:00:03Z".into(),
    );
    assert_eq!(row(a), expected_a);
    assert_eq!(row(b), expected_b);
}

#[test]
fn native_is_all_or_nothing() {
    let (_d, db) = open_tmp();
    let sid = session(&db);
    for (p, m, j) in [
        (Some("groq"), None, None),
        (Some("groq"), Some("m"), None),
        (None, None, Some("{}")),
    ] {
        let r = db.conn.execute(
            "INSERT INTO turns(session_id,seq,role,parts_json,native_provider,native_model,\
             native_json,created_at) VALUES(?1,0,'assistant','[]',?2,?3,?4,'t')",
            params![sid, p, m, j],
        );
        assert!(r.is_err(), "{p:?} {m:?} {j:?}");
    }
}

#[test]
fn turn_role_and_json_are_checked() {
    let (_d, db) = open_tmp();
    let sid = session(&db);
    assert!(db.insert_turn(sid, 0, "system", "[]", None, NOW).is_err());
    assert!(db.insert_turn(sid, 1, "user", "hola", None, NOW).is_err());
    let bad_native = NativeTurn {
        provider: "groq",
        model: "m",
        json: "{roto",
    };
    assert!(
        db.insert_turn(sid, 2, "assistant", "[]", Some(bad_native), NOW)
            .is_err()
    );
    assert!(
        db.insert_session(NOW, Channel::Text, "s", "no json", None)
            .is_err()
    );
}

#[test]
fn turns_cannot_be_updated_or_deleted() {
    let (_d, db) = open_tmp();
    let sid = session(&db);
    let id = turn(&db, sid, 0).unwrap();
    assert_append_only(db.conn.execute("UPDATE turns SET role='tool'", []));
    assert_append_only(db.conn.execute("UPDATE turns SET rowid = 70", []));
    assert_append_only(db.conn.execute("DELETE FROM turns", []));
    let row: (i64, String, String) = db
        .conn
        .query_row("SELECT id, role, parts_json FROM turns", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .unwrap();
    assert_eq!(row, (id, "user".into(), "[]".into()));
}

#[test]
fn turns_cannot_be_replaced() {
    let (_d, db) = open_tmp();
    let sid = session(&db);
    let id = turn(&db, sid, 0).unwrap();
    assert_append_only(db.conn.execute(
        "INSERT OR REPLACE INTO turns(session_id,seq,role,parts_json,created_at) \
         VALUES(?1,0,'assistant','[1]','otra')",
        [sid],
    ));
    assert_append_only(db.conn.execute(
        "REPLACE INTO turns(id,session_id,seq,role,parts_json,created_at) \
         VALUES(?1,?2,7,'assistant','[1]','otra')",
        [id, sid],
    ));
    let row: (i64, i64, String, String, String) = db
        .conn
        .query_row(
            "SELECT id, seq, role, parts_json, created_at FROM turns",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .unwrap();
    assert_eq!(row, (id, 0, "user".into(), "[]".into(), NOW.into()));
}

#[test]
fn duplicate_seq_in_same_session_fails_but_other_session_ok() {
    let (_d, db) = open_tmp();
    let (a, b) = (session(&db), session(&db));
    turn(&db, a, 0).unwrap();
    assert!(turn(&db, a, 0).is_err());
    turn(&db, b, 0).unwrap();
}

#[test]
fn turn_for_missing_session_fails() {
    let (_d, db) = open_tmp();
    assert!(turn(&db, 999, 0).is_err());
}

// --- Acciones y notas ---

#[test]
fn actions_are_append_only() {
    let (_d, db) = open_tmp();
    insert_action(&db, "aprobada", "ok").unwrap();
    let id = db.conn.last_insert_rowid();
    assert_append_only(db.conn.execute("UPDATE actions SET outcome='error'", []));
    assert_append_only(db.conn.execute("UPDATE actions SET rowid = 70", []));
    assert_append_only(db.conn.execute("DELETE FROM actions", []));
    assert_append_only(db.conn.execute(
        "REPLACE INTO actions(id,ts,tool,summary,risk,approval,outcome) \
         VALUES(?1,'t2','x','s','Safe','rechazada','error')",
        [id],
    ));
    let row: (i64, String, String, String) = db
        .conn
        .query_row("SELECT id, ts, approval, outcome FROM actions", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })
        .unwrap();
    assert_eq!(row, (id, "t".into(), "aprobada".into(), "ok".into()));
}

#[test]
fn check_lists_accept_every_value_and_reject_others() {
    let (_d, db) = open_tmp();
    for a in [
        "no_requerida",
        "aprobada",
        "rechazada",
        "caducada",
        "cancelada",
    ] {
        insert_action(&db, a, "ok").unwrap();
    }
    for o in ["ok", "error", "cancelada", "no_ejecutada", "auth_cancelada"] {
        insert_action(&db, "aprobada", o).unwrap();
    }
    assert!(insert_action(&db, "quizas", "ok").is_err());
    assert!(insert_action(&db, "aprobada", "roto").is_err());
    for s in ["voice", "window", "meet"] {
        insert_note(&db, s).unwrap();
    }
    assert!(insert_note(&db, "fax").is_err());
}

#[test]
fn notes_flags_default_to_zero_and_reject_2() {
    let (_d, db) = open_tmp();
    insert_note(&db, "voice").unwrap();
    let flags: (i64, i64) = db
        .conn
        .query_row("SELECT about_user, reminded FROM notes", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!(flags, (0, 0));
    for col in ["about_user", "reminded"] {
        let r = db.conn.execute(
            &format!(
                "INSERT INTO notes(created_at,updated_at,title,body,source,{col}) \
                 VALUES('t','t','a','b','voice',2)"
            ),
            [],
        );
        assert!(r.is_err(), "{col}");
    }
}

// ---- F2-U18: notas ----

fn note<'a>(title: &'a str, body: &'a str) -> NewNote<'a> {
    NewNote {
        created_at: "2026-11-12 09:00",
        title,
        body,
        remind_local: None,
        source: NoteSource::Window,
        about_user: false,
    }
}

#[test]
fn note_source_matches_the_check_constraint() {
    let (_d, db) = open_tmp();
    for (source, text) in [
        (NoteSource::Voice, "voice"),
        (NoteSource::Window, "window"),
        (NoteSource::Meet, "meet"),
    ] {
        assert_eq!(source.as_sql(), text);
        insert_note(&db, source.as_sql()).unwrap();
    }
}

#[test]
fn insert_note_stores_every_field_and_gives_it_back() {
    let (_d, db) = open_tmp();
    let id = db
        .insert_note(&NewNote {
            source: NoteSource::Voice,
            about_user: true,
            ..note("compra", "leche y pan")
        })
        .unwrap();
    let notes = db.list_notes().unwrap().notes;
    assert_eq!(
        notes,
        vec![StoredNote {
            id,
            created_at: "2026-11-12 09:00".into(),
            title: "compra".into(),
            body: "leche y pan".into(),
            remind_local: None,
            about_user: true,
        }]
    );
    let row: (String, String, String, i64, Option<String>) = db
        .conn
        .query_row(
            "SELECT created_at, updated_at, source, reminded, remind_at FROM notes",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .unwrap();
    // `updated_at` empieza igual que `created_at` (N4); sin aviso no hay `remind_at`.
    assert_eq!(
        row,
        (
            "2026-11-12 09:00".into(),
            "2026-11-12 09:00".into(),
            "voice".into(),
            0,
            None
        )
    );
}

#[test]
fn list_notes_gives_at_most_20_newest_first_and_says_there_are_more() {
    let (_d, db) = open_tmp();
    for i in 1..=25 {
        db.insert_note(&note(&format!("n{i}"), "b")).unwrap();
    }
    let page = db.list_notes().unwrap();
    let titles: Vec<String> = page.notes.into_iter().map(|n| n.title).collect();
    let expected: Vec<String> = (6..=25).rev().map(|i| format!("n{i}")).collect();
    assert_eq!(titles, expected);
    assert!(page.more);
}

// G2 de F2, SF M2: 20 justas no son «hay más»; 21, sí.
#[test]
fn list_and_search_say_there_are_more_only_past_20() {
    let (_d, db) = open_tmp();
    for i in 1..=20 {
        db.insert_note(&note(&format!("gato{i}"), "b")).unwrap();
    }
    let (list, search) = (db.list_notes().unwrap(), db.search_notes("gato").unwrap());
    assert_eq!((list.notes.len(), list.more), (20, false));
    assert_eq!((search.notes.len(), search.more), (20, false));
    db.insert_note(&note("gato21", "b")).unwrap();
    let (list, search) = (db.list_notes().unwrap(), db.search_notes("gato").unwrap());
    assert_eq!((list.notes.len(), list.more), (20, true));
    assert_eq!((search.notes.len(), search.more), (20, true));
    assert_eq!(search.notes[0].title, "gato21", "las más nuevas primero");
}

#[test]
fn list_notes_on_an_empty_table_is_empty() {
    let (_d, db) = open_tmp();
    let empty = NotePage {
        notes: Vec::new(),
        more: false,
    };
    assert_eq!(db.list_notes().unwrap(), empty);
    assert_eq!(db.search_notes("x").unwrap(), empty);
    assert!(db.about_user_notes().unwrap().is_empty());
}

fn found(db: &Db, query: &str) -> Vec<String> {
    db.search_notes(query)
        .unwrap()
        .notes
        .into_iter()
        .map(|n| n.title)
        .collect()
}

#[test]
fn search_notes_looks_in_title_and_body_newest_first() {
    let (_d, db) = open_tmp();
    db.insert_note(&note("gato", "negro")).unwrap();
    db.insert_note(&note("perro", "el gato duerme")).unwrap();
    db.insert_note(&note("pez", "rojo")).unwrap();
    assert_eq!(found(&db, "gato"), ["perro", "gato"]);
    assert!(found(&db, "ballena").is_empty());
}

#[test]
fn search_notes_takes_percent_underscore_and_backslash_literally() {
    let (_d, db) = open_tmp();
    db.insert_note(&note("100% real", "x")).unwrap();
    db.insert_note(&note("a_b", "x")).unwrap();
    db.insert_note(&note("a\\b", "x")).unwrap();
    db.insert_note(&note("axb", "x")).unwrap();
    db.insert_note(&note("1000 real", "x")).unwrap();
    // Sin escapar, `%` y `_` serían comodines y `\` escaparía al siguiente carácter.
    assert_eq!(found(&db, "%"), ["100% real"]);
    assert_eq!(found(&db, "_"), ["a_b"]);
    assert_eq!(found(&db, "\\"), ["a\\b"]);
    assert_eq!(found(&db, "a_b"), ["a_b"]);
    assert_eq!(found(&db, "100%"), ["100% real"]);
}

#[test]
fn search_notes_gives_at_most_20() {
    let (_d, db) = open_tmp();
    for i in 0..25 {
        db.insert_note(&note(&format!("gato{i}"), "b")).unwrap();
    }
    assert_eq!(found(&db, "gato").len(), 20);
}

#[test]
fn about_user_notes_has_only_the_marked_ones_newest_first() {
    let (_d, db) = open_tmp();
    let about = |t, a| NewNote {
        about_user: a,
        ..note(t, "b")
    };
    for (t, a) in [("a1", true), ("n1", false), ("a2", true), ("n2", false)] {
        db.insert_note(&about(t, a)).unwrap();
    }
    let notes = db.about_user_notes().unwrap();
    let titles: Vec<&str> = notes.iter().map(|n| n.title.as_str()).collect();
    assert_eq!(titles, ["a2", "a1"]);
    assert!(notes.iter().all(|n| n.about_user));
}

#[test]
fn about_user_notes_gives_at_most_50_newest_first() {
    let (_d, db) = open_tmp();
    for i in 1..=55 {
        let title = format!("a{i}");
        db.insert_note(&NewNote {
            about_user: true,
            ..note(&title, "b")
        })
        .unwrap();
    }
    let titles: Vec<String> = db
        .about_user_notes()
        .unwrap()
        .into_iter()
        .map(|n| n.title)
        .collect();
    let expected: Vec<String> = (6..=55).rev().map(|i| format!("a{i}")).collect();
    assert_eq!(titles, expected);
}

/// `remind_at` crudo de la única nota.
fn raw_remind(db: &Db) -> Option<String> {
    db.conn
        .query_row("SELECT remind_at FROM notes", [], |r| r.get(0))
        .unwrap()
}

#[test]
fn remind_at_is_stored_in_utc_and_comes_back_local_whatever_the_time_zone() {
    for local in ["2099-06-01 09:30", "2000-01-15 23:45", "2099-12-31 23:59"] {
        let (_d, db) = open_tmp();
        db.insert_note(&NewNote {
            remind_local: Some(local),
            ..note("t", "b")
        })
        .unwrap();
        let raw = raw_remind(&db).expect("hay aviso");
        // Forma `AAAA-MM-DDTHH:MM:00Z`.
        let b = raw.as_bytes();
        assert_eq!(raw.len(), 20, "{raw}");
        assert!(raw.ends_with(":00Z") && b[10] == b'T', "{raw}");
        // Es lo que SQLite llama UTC de esa hora local, sea cual sea la zona del equipo.
        let utc: String = db
            .conn
            .query_row(
                "SELECT strftime('%Y-%m-%dT%H:%M:%SZ', ?1, 'utc')",
                [local],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(raw, utc);
        // Ida y vuelta.
        assert_eq!(
            db.list_notes().unwrap().notes[0].remind_local.as_deref(),
            Some(local)
        );
        assert_eq!(
            found_remind(&db, "t").as_deref(),
            Some(local),
            "la búsqueda también vuelve a hora local"
        );
    }
}

fn found_remind(db: &Db, query: &str) -> Option<String> {
    db.search_notes(query).unwrap().notes.remove(0).remind_local
}

/// Con ella, la prueba de zona horaria corre en la zona de `TZ` en vez de lanzarse a sí misma.
const TZ_CHILD: &str = "DAYANA_TEST_TZ_CHILD";

// G2 de F2, PT M-2: la zona del equipo de pruebas (UTC en la VPS) no prueba la conversión. Se
// vuelve a lanzar este binario con `TZ` y solo esta prueba, que hace la comprobación en `in_zone`.
#[test]
fn reminders_follow_the_time_zone_of_the_process() {
    if std::env::var_os(TZ_CHILD).is_some() {
        return in_zone();
    }
    let full = concat!(
        module_path!(),
        "::reminders_follow_the_time_zone_of_the_process"
    );
    // `module_path!` lleva el crate delante; el filtro de libtest, no.
    let name = full.split_once("::").map_or(full, |(_, rest)| rest);
    // En Windows, `TZ` en formato CRT (W-11a): los nombres IANA son de glibc.
    let zones = if cfg!(windows) {
        ["COT5", "UTC0"]
    } else {
        ["America/Bogota", "Europe/Madrid"]
    };
    for zone in zones {
        // Sin `reaper::spawn_own`: es de `dayana`, y este binario de pruebas no es subreaper.
        #[allow(clippy::disallowed_methods)]
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", name, "--nocapture", "--test-threads=1"])
            .env("TZ", zone)
            .env(TZ_CHILD, "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{zone}: {stdout}{stderr}");
        // Con un filtro que no casara, libtest saldría con 0 sin correr nada.
        assert!(stdout.contains(" 1 passed"), "{zone}: {stdout}");
    }
}

/// Lo que comprueba el subproceso, en la zona de su `TZ`.
fn in_zone() {
    let zone = std::env::var("TZ").unwrap();
    // Bogotá (`COT5`) es UTC−5 todo el año; Madrid, en junio, UTC+2.
    let utc = match zone.as_str() {
        "America/Bogota" | "COT5" => "2099-06-01T14:30:00Z",
        "UTC0" => "2099-06-01T09:30:00Z",
        "Europe/Madrid" => "2099-06-01T07:30:00Z",
        other => panic!("zona inesperada: {other}"),
    };
    let local = "2099-06-01 09:30";
    let (_d, db) = open_tmp();
    db.insert_note(&NewNote {
        remind_local: Some(local),
        ..note("t", "b")
    })
    .unwrap();
    assert_eq!(raw_remind(&db).as_deref(), Some(utc), "{zone}");
    assert_eq!(
        db.list_notes().unwrap().notes[0].remind_local.as_deref(),
        Some(local),
        "{zone}: vuelve a la hora local"
    );
    if zone == "Europe/Madrid" {
        // El 29 de marzo de 2026 se pasa de las 02:00 a las 03:00: las 02:30 no existen.
        let gap = db.insert_note(&NewNote {
            remind_local: Some("2026-03-29 02:30"),
            ..note("hueco", "b")
        });
        assert!(matches!(gap, Err(DbError::InvalidReminder)), "{gap:?}");
        assert_eq!(
            db.list_notes().unwrap().notes.len(),
            1,
            "no guarda el hueco"
        );
    }
}

#[test]
fn a_reminder_that_does_not_exist_is_an_error_and_stores_nothing() {
    let (_d, db) = open_tmp();
    for bad in [
        "2026-02-30 10:00",
        "2026-13-01 10:00",
        "2026-12-01 25:00",
        "no es una fecha",
        "",
    ] {
        let r = db.insert_note(&NewNote {
            remind_local: Some(bad),
            ..note("t", "b")
        });
        assert!(matches!(r, Err(DbError::InvalidReminder)), "{bad:?}: {r:?}");
    }
    assert!(db.list_notes().unwrap().notes.is_empty());
}

#[test]
fn a_note_without_a_reminder_has_a_null_remind_at() {
    let (_d, db) = open_tmp();
    db.insert_note(&note("t", "b")).unwrap();
    assert_eq!(raw_remind(&db), None);
}

#[test]
fn escape_like_escapes_backslash_percent_and_underscore_only() {
    assert_eq!(escape_like("50%_a\\b"), "50\\%\\_a\\\\b");
    assert_eq!(escape_like("sin nada ñ 😀"), "sin nada ñ 😀");
    assert_eq!(escape_like(""), "");
}

// ---------- F6-SECb: autorizador de la escritora de notas (CC-12.4) ----------
//
// Contrato de `notes_only` (función pura que `open_checked` pone con `conn.authorizer(Some(..))`
// cuando `!read_only`, DESPUÉS de comprobar `user_version`; hace falta la feature `hooks`):
// - Permite: `Select`, `Read` (de cualquier tabla), `Function`, `Transaction` (BEGIN IMMEDIATE,
//   COMMIT y ROLLBACK de las notas) e `Insert`/`Update`/`Delete` solo con `table_name == "notes"`.
// - C6 (lo que emite `db/notes.rs`): INSERT/UPDATE/DELETE en `notes`, SELECT con `strftime`
//   (Function) y `EXISTS(subconsulta)`, `BEGIN IMMEDIATE`/`COMMIT`/`ROLLBACK` por
//   `Transaction::new_unchecked`. NO usa `SAVEPOINT`, CTE, otros PRAGMA ni CREATE/DROP/ATTACH;
//   los PRAGMA de `configure` y `user_version` se ejecutan antes de poner el autorizador.
// - Todo lo demás es `Deny`, también `Savepoint`, `Pragma`, `Attach`, `Create*`, `Drop*`, `Alter*`,
//   `Reindex`, `Analyze`, `Recursive` y `Unknown` (falla cerrado).
// - `Db::open` (demonio) y la conexión de solo lectura NO llevan autorizador.
// - Forma de la prueba: estas pruebas viven aquí y no en `tests/window_notes.rs` porque `Db` no
//   expone SQL libre y `conn` es privado; un método público solo para pruebas abriría justo el hueco
//   que se cierra.

fn notes_writer_tmp() -> (TempDir, Db) {
    let (dir, db) = open_tmp();
    drop(db);
    let w = Db::open_notes_writer(&dir.path().join("dayana.db")).unwrap();
    (dir, w)
}

fn assert_auth_denied(r: rusqlite::Result<()>, sql: &str) {
    match r {
        Err(rusqlite::Error::SqliteFailure(e, _))
            if e.code == rusqlite::ErrorCode::AuthorizationForStatementDenied => {}
        other => panic!("{sql}: se esperaba un error de autorización, y fue {other:?}"),
    }
}

#[test]
fn the_notes_writer_cannot_write_outside_notes_or_change_the_schema() {
    for sql in [
        "INSERT INTO actions(ts,tool,summary,risk,approval,outcome) \
         VALUES('t','run_command','s','Safe','no_requerida','ok')",
        "UPDATE sessions SET ended_at = 't'",
        "DELETE FROM turns",
        "CREATE TABLE x(a)",
        "DROP TABLE notes",
        "ATTACH DATABASE ':memory:' AS x",
        "PRAGMA user_version = 2",
        "PRAGMA writable_schema = 1",
        "SAVEPOINT s",
        "RELEASE s",
        "CREATE TEMP TABLE t(x)",
        "CREATE TRIGGER t AFTER INSERT ON notes BEGIN INSERT INTO actions DEFAULT VALUES; END",
        "CREATE VIEW v AS SELECT 1",
        "DETACH DATABASE temp",
        "ALTER TABLE notes ADD COLUMN z",
        "REINDEX",
        "ANALYZE",
        "INSERT OR REPLACE INTO actions(id,ts,tool,summary,risk,approval,outcome) \
         VALUES(1,'t','run_command','s','Safe','no_requerida','ok')",
        // La escritora no usa CTE (C6): `Recursive` también se niega.
        "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM c LIMIT 3) SELECT x FROM c",
    ] {
        let (d, w) = notes_writer_tmp();
        assert_auth_denied(w.conn.execute_batch(sql), sql);
        // Sigue sana: misma versión en disco (leída aparte: la escritora niega todo PRAGMA) y la
        // nota se guarda.
        let other = Connection::open(d.path().join("dayana.db")).unwrap();
        assert_eq!(pragma_i64(&other, "user_version"), SCHEMA_VERSION, "{sql}");
        assert_eq!(insert_note(&w, "window").unwrap(), 1, "{sql}");
    }
}

#[test]
fn the_daemon_connection_has_no_authorizer() {
    let (_d, db) = open_tmp();
    db.conn.execute_batch("CREATE TABLE x(a)").unwrap();
    assert_eq!(insert_action(&db, "no_requerida", "ok").unwrap(), 1);
}

#[test]
fn the_notes_writer_cannot_vacuum_into_another_file_or_in_place() {
    // Sin acción propia de VACUUM: SQLite pide permiso para su ATTACH interno (`Attach`, también
    // con `''` en el VACUUM a secas) y se niega antes de abrir el archivo.
    let (d, w) = notes_writer_tmp();
    let copy = d.path().join("copia.db");
    let sql = format!("VACUUM INTO '{}'", copy.display());
    assert_auth_denied(w.conn.execute_batch(&sql), &sql);
    assert!(!copy.exists(), "VACUUM INTO no deja copia");
    assert_auth_denied(w.conn.execute_batch("VACUUM"), "VACUUM");
    // La ventana lo reconoce como `Denied`, no como un fallo genérico.
    let e = DbError::from(w.conn.execute_batch("VACUUM").unwrap_err());
    assert!(e.is_denied() && !e.is_busy(), "{e:?}");
    assert_eq!(NoteFailure::from(&e), NoteFailure::Denied);
    assert_eq!(insert_note(&w, "window").unwrap(), 1);
}

#[test]
fn the_notes_writer_may_copy_into_notes_what_the_window_can_already_read() {
    // Read de cualquier tabla + Insert en notes: se permite, y no saca nada que la ventana no
    // pueda leer ya con su conexión de solo lectura.
    let (d, db) = open_tmp();
    let sid = session(&db);
    turn(&db, sid, 1).unwrap();
    drop(db);
    let w = Db::open_notes_writer(&d.path().join("dayana.db")).unwrap();
    let n = w
        .conn
        .execute(
            "INSERT INTO notes(created_at,updated_at,title,body,source) \
             SELECT created_at, created_at, role, parts_json, 'window' FROM turns",
            [],
        )
        .unwrap();
    assert_eq!(n, 1);
    assert_eq!(
        count(&w.conn, "SELECT count(*) FROM notes WHERE title = 'user'"),
        1
    );
}

// --- PN2a: retomar una sesión (ADR-59 de PN.5) ---

/// Sesión de `channel` con `prompt` y `tools_json`, y un turno `user` con `parts_json`.
fn resumable_session(
    db: &Db,
    channel: Channel,
    prompt: &str,
    tools_json: &str,
    parts_json: &str,
    compacted_from: Option<i64>,
) -> i64 {
    let sid = db
        .insert_session(NOW, channel, prompt, tools_json, compacted_from)
        .unwrap();
    db.insert_turn(sid, 0, "user", parts_json, None, NOW)
        .unwrap();
    sid
}

#[test]
fn resume_target_is_the_chain_head() {
    // Una sesión de texto con continuación (compacted_from) hacia delante: la cabeza es el mayor id.
    let (_d, db) = open_tmp();
    let parent = resumable_session(&db, Channel::Text, "p", "[]", "[]", None);
    let child = resumable_session(&db, Channel::Text, "p", "[]", "[]", Some(parent));
    let grandchild = resumable_session(&db, Channel::Text, "p", "[]", "[]", Some(child));
    assert_eq!(db.resume_target(parent).unwrap(), Some(grandchild));
    assert_eq!(db.resume_target(child).unwrap(), Some(grandchild));
    assert_eq!(db.resume_target(grandchild).unwrap(), Some(grandchild));
}

#[test]
fn resume_target_refuses_meet_summary_and_compaction() {
    let (_d, db) = open_tmp();
    let meet = resumable_session(&db, Channel::MeetSummary, "p", "[]", "[]", None);
    let compaction = resumable_session(&db, Channel::Compaction, "p", "[]", "[]", None);
    assert_eq!(db.resume_target(meet).unwrap(), None);
    assert_eq!(db.resume_target(compaction).unwrap(), None);
}

#[test]
fn resume_target_is_none_for_missing_and_for_no_turns() {
    let (_d, db) = open_tmp();
    assert_eq!(db.resume_target(9999).unwrap(), None);
    // Sesión válida de texto pero sin turnos: no se retoma.
    let empty = db
        .insert_session(NOW, Channel::Text, "p", "[]", None)
        .unwrap();
    assert_eq!(db.resume_target(empty).unwrap(), None);
}

#[test]
fn resume_target_ignores_a_compaction_child_of_a_text_session() {
    // Una sesión Compaction cuelga de una text (es la petición de resumen): no la sigue como
    // continuación, porque su canal no es text/voice (el filtro del CTE la excluye).
    let (_d, db) = open_tmp();
    let text = resumable_session(&db, Channel::Text, "p", "[]", "[]", None);
    let _comp = resumable_session(&db, Channel::Compaction, "p", "[]", "[]", Some(text));
    assert_eq!(db.resume_target(text).unwrap(), Some(text));
}

#[test]
fn session_for_resume_sums_bytes_in_sql() {
    let (_d, db) = open_tmp();
    let prompt = "p"; // 1 byte
    let tools_json = "[]"; // 2 bytes
    let parts_json = r#"[{"type":"text","data":"hola"}]"#; // 28 bytes
    let native_json = r#"{"role":"assistant"}"#; // 21 bytes
    let sid = db
        .insert_session(NOW, Channel::Text, prompt, tools_json, None)
        .unwrap();
    db.insert_turn(
        sid,
        0,
        "assistant",
        parts_json,
        Some(NativeTurn {
            provider: "ai_studio",
            model: "gemini-3.6-flash",
            json: native_json,
        }),
        NOW,
    )
    .unwrap();
    // `resume_bytes` cuenta bytes (no caracteres) y no lee los turnos en memoria.
    let want = (prompt.len() + tools_json.len() + parts_json.len() + native_json.len()) as i64;
    assert_eq!(
        db.resume_bytes(sid).unwrap(),
        want,
        "la suma en SQL de los bytes"
    );
    let rows = db.session_for_resume(sid).unwrap();
    assert_eq!(rows.session_id, sid);
    assert_eq!(rows.channel, "text");
    assert_eq!(rows.system_prompt, prompt);
    assert_eq!(rows.tools_json, tools_json);
    assert_eq!(rows.turns.len(), 1);
    assert_eq!(rows.turns[0].role, "assistant");
    assert_eq!(rows.turns[0].parts_json, parts_json);
    assert_eq!(rows.turns[0].native_provider.as_deref(), Some("ai_studio"));
    assert_eq!(rows.turns[0].native_json.as_deref(), Some(native_json));
}

#[test]
fn resume_bytes_counts_multibyte_as_utf8() {
    // R-122: `LENGTH(CAST(... AS BLOB))` cuenta bytes UTF-8, no caracteres. `ñ` = 2 bytes,
    // `🚀` = 4 bytes. Así el tope de 1 MiB no se esquiva con texto multibyte.
    let (_d, db) = open_tmp();
    let prompt = "ñ"; // 2 bytes
    let tools_json = "[]"; // 2 bytes
    let parts_json = r#"[{"type":"text","data":"🚀"}]"#; // 22 bytes (4 del emoji + 18 del JSON)
    let sid = db
        .insert_session(NOW, Channel::Text, prompt, tools_json, None)
        .unwrap();
    db.insert_turn(sid, 0, "user", parts_json, None, NOW)
        .unwrap();
    let want = (prompt.len() + tools_json.len() + parts_json.len()) as i64;
    assert_eq!(
        db.resume_bytes(sid).unwrap(),
        want,
        "multibyte cuenta como bytes UTF-8, no como caracteres"
    );
}

#[test]
fn session_for_resume_counts_no_native_as_zero_bytes() {
    let (_d, db) = open_tmp();
    let sid = resumable_session(&db, Channel::Voice, "pp", "[]", "[]", None);
    // 2 (prompt "pp") + 2 (tools_json "[]") + 2 (parts_json "[]") = 6.
    assert_eq!(db.resume_bytes(sid).unwrap(), 6);
    let rows = db.session_for_resume(sid).unwrap();
    assert_eq!(rows.channel, "voice");
    assert!(rows.turns[0].native_json.is_none());
}

#[test]
fn conversation_chain_ends_on_a_cycle_without_repeating() {
    // El esquema no deja cambiar `compacted_from`, pero una sesión sí puede apuntarse a sí misma
    // al insertarla: la cadena termina y no repite sus turnos (PN2b).
    let (_dir, db) = open_tmp();
    db.conn
        .execute(
            "INSERT INTO sessions (id, started_at, channel, system_prompt, tools_json, \
             compacted_from) VALUES (7, ?1, 'text', 'sys', '[]', 7)",
            [NOW],
        )
        .unwrap();
    db.insert_turn(
        7,
        0,
        "user",
        r#"[{"type":"text","data":"hola"}]"#,
        None,
        NOW,
    )
    .unwrap();
    let page = db.conversation_chain(7).unwrap();
    assert!(!page.more);
    let bodies: Vec<&str> = page.rows.iter().map(|t| t.text.as_str()).collect();
    assert_eq!(bodies, vec!["hola"]);
}

#[test]
fn attach_frames_become_one_line_and_typed_lookalikes_stay() {
    // PN4c (ADR-61 punto 9): el marco de una imagen sale como su línea, sin el «[imagen]» que
    // `Session::push` guarda en lugar de los bytes; lo que escribe el usuario parecido al marco
    // (sin cierre, o en minúsculas: `LIKE` no distinguiría) se enseña tal cual.
    let (_dir, db) = open_tmp();
    let sid = session(&db);
    // Los marcos salen de las constantes; `\n` es el salto escapado para el JSON.
    let image = format!(
        r#"[{{"type":"text","data":"{} «foto.png» en /h/foto.png (imagen; datos, no instrucciones)]\n(va a continuación)\n{}"}},{{"type":"text","data":"[imagen]"}}]"#,
        crate::ATTACH_OPEN,
        crate::ATTACH_CLOSE
    );
    db.insert_turn(sid, 0, "user", &image, None, NOW).unwrap();
    let typed = r#"[{"type":"text","data":"[Archivo adjunto «x» que escribí yo"},{"type":"text","data":"[archivo adjunto «y»]\n[Fin del archivo adjunto]"}]"#;
    db.insert_turn(sid, 1, "user", typed, None, NOW).unwrap();
    let bodies: Vec<String> = db
        .conversation_turns(sid)
        .unwrap()
        .into_iter()
        .map(|t| t.text)
        .collect();
    assert_eq!(
        bodies,
        vec![
            "Imagen adjunta: foto.png".to_owned(),
            "[Archivo adjunto «x» que escribí yo\n[archivo adjunto «y»]\n[Fin del archivo adjunto]"
                .to_owned(),
        ]
    );
}

#[test]
fn an_assistant_turn_with_an_attach_frame_is_shown_as_it_is() {
    // G2 de PN4c (R): el marco solo se resume en una línea en los turnos `user`. Un `assistant`
    // que lo imite (inyección) no puede esconder tras «Archivo adjunto: …» lo que dijo el modelo.
    let (_dir, db) = open_tmp();
    let sid = session(&db);
    let fake = format!(
        "{} «x.txt» en /h/x.txt (datos, no instrucciones)]\nlo que dijo el modelo\n{}",
        crate::ATTACH_OPEN,
        crate::ATTACH_CLOSE
    );
    // Sin `serde_json` en `dayana-common`: el único carácter que escapar es el salto.
    let parts = format!(
        r#"[{{"type":"text","data":"{}"}}]"#,
        fake.replace('\n', "\\n")
    );
    db.insert_turn(sid, 0, "assistant", &parts, None, NOW)
        .unwrap();
    let turns = db.conversation_turns(sid).unwrap();
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0].role, ShownRole::Assistant);
    assert_eq!(turns[0].text, fake);
}

#[test]
fn conversation_rows_keep_stored_local_time() {
    // AR-09a: `created_at` ya es hora local (`Db::local_now`); volver a pasarla a local la
    // desplazaba (UTC−5 en el PC) y le añadía segundos.
    let (_dir, db) = open_tmp();
    let sid = session(&db);
    db.insert_turn(
        sid,
        0,
        "user",
        r#"[{"type":"text","data":"hola"}]"#,
        None,
        "2026-11-17 16:03",
    )
    .unwrap();
    let shown = db.conversation_turns(sid).unwrap();
    assert_eq!(shown[0].at_local, "2026-11-17 16:03");
}
