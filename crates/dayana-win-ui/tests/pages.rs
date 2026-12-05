//! W-11a (#46, RF-06.1, RF-08, CC-07.5, ADR-63): los modelos de las páginas Historial y Notas, con
//! bases de SQLite de prueba. La referencia de conducta es la ventana de GTK
//! (`dayana-ui/src/window/{history,notes,turns}.rs`).

#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

use std::path::{Path, PathBuf};

use dayana_common::db::{
    ACTIONS_SHOWN, Approval, ApprovedBy, Channel, Db, HISTORY_SHOWN, NOTES_WINDOW_SHOWN, NewAction,
    NewNote, NoteFailure, NoteSource, Outcome, ShownRole, ShownTool, ShownTurn, StoredNote,
};
use dayana_common::ui_views::{
    ABOUT_USER_NOTICE, ACTION_NO_SUMMARY, ACTIONS_NONE, ACTIONS_NONE_CRITICAL, HISTORY_EMPTY,
    HISTORY_NO_TURNS, HISTORY_NOTHING_TO_READ, HISTORY_PICK, NO_PREVIEW, NOTE_ALREADY_GONE,
    NOTE_DELETE_BODY, NOTE_DELETE_TITLE, NOTE_DELETED, NOTE_DISCARD_BODY, NOTE_GONE,
    NOTE_NEEDS_TITLE, NOTE_SAVED, NOTE_TITLE_MAX, NOTE_UNTITLED, NOTES_EMPTY, NoteForm,
    action_subtitle, cleaned_notice, continues_from_text, editable_text, more_text,
    note_error_text, note_subtitle, note_too_long, reminder_input, reminder_line, skipped_text,
    tool_line,
};
use dayana_common::{AttachKind, attach_a11y};
use dayana_win_ui::Focus;
use dayana_win_ui::pages::{
    Actions, History, Notes, Reading, TurnBlock, TurnView, db_path, today, turn_view,
};
use tempfile::TempDir;

const TODAY: &str = "2026-11-17";
const AT: &str = "2026-11-17 16:03";

fn dir() -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("dayana.db");
    (dir, path)
}

/// La BD que crearía el demonio, con su manejador de escritura.
fn created() -> (TempDir, PathBuf, Db) {
    let (dir, path) = dir();
    let db = Db::open(&path).expect("crear BD");
    (dir, path, db)
}

fn missing_text(path: &Path) -> String {
    format!(
        "Todavía no existe la base de datos de Dayana ({})",
        path.display()
    )
}

fn session(db: &Db, started: &str, from: Option<i64>) -> i64 {
    db.insert_session(started, Channel::Text, "sys", "[]", from)
        .expect("sesión")
}

fn turn(db: &Db, session: i64, seq: i64, role: &str, parts: &str) {
    db.insert_turn(session, seq, role, parts, None, AT)
        .expect("turno");
}

fn said(db: &Db, session: i64, seq: i64, role: &str, text: &str) {
    turn(
        db,
        session,
        seq,
        role,
        &format!(r#"[{{"type":"text","data":"{text}"}}]"#),
    );
}

fn texts(reading: &Reading) -> Vec<String> {
    match reading {
        Reading::Turns { turns, .. } => turns
            .iter()
            .filter_map(|t| t.bubble.as_ref().map(|b| b.text.clone()))
            .collect(),
        Reading::Notice(n) => panic!("se esperaban turnos, hay un aviso: {n}"),
    }
}

fn notice(text: &str) -> Reading {
    Reading::Notice(text.to_owned())
}

// ---------- Un turno ----------

fn shown(role: ShownRole, text: &str) -> ShownTurn {
    ShownTurn {
        role,
        at_local: AT.to_owned(),
        text: text.to_owned(),
        calls: Vec::new(),
        skipped: 0,
    }
}

#[test]
fn a_turn_has_who_when_clean_text_and_attachments() {
    let view = turn_view(
        &shown(ShownRole::User, "Archivo adjunto: a.txt\nho\u{202E}la"),
        TODAY,
    );
    let bubble = view.bubble.expect("burbuja");
    assert!(bubble.from_user);
    assert_eq!(bubble.head, "Tú · 16:03");
    assert_eq!(bubble.attachments.len(), 1);
    assert_eq!(bubble.attachments[0].1, "a.txt");
    assert!(matches!(bubble.attachments[0].0, AttachKind::File));
    assert_eq!(bubble.text, "hola");
    assert_eq!(bubble.skipped, None);

    let mut other = shown(ShownRole::Assistant, "vale");
    other.skipped = 2;
    let bubble = turn_view(&other, "2026-11-18").bubble.expect("burbuja");
    assert!(!bubble.from_user);
    assert_eq!(bubble.head, "Dayana · 17/11 16:03");
    assert_eq!(bubble.skipped, skipped_text(2));

    other.at_local.clear();
    assert_eq!(
        turn_view(&other, TODAY).bubble.expect("burbuja").head,
        "Dayana"
    );
}

#[test]
fn a_turn_with_only_calls_shows_only_their_lines() {
    let tool = ShownTool {
        name: "fs".into(),
        action: Some("read".into()),
        path: Some("a.md".into()),
        ok: Some(false),
        ..ShownTool::default()
    };
    let mut only = shown(ShownRole::Assistant, "");
    only.calls = vec![tool.clone()];
    assert_eq!(
        turn_view(&only, TODAY),
        TurnView {
            bubble: None,
            tools: vec![tool_line(&tool)],
        }
    );
}

#[test]
fn a_turn_reads_as_one_block() {
    let mut turn = shown(ShownRole::User, "Archivo adjunto: a.txt\nhola");
    turn.skipped = 1;
    let note = skipped_text(1).expect("nota");
    let body = format!("hola\n{note}");
    assert_eq!(
        turn_view(&turn, TODAY).block(),
        TurnBlock {
            from_user: true,
            head: "Tú · 16:03".to_owned(),
            attachments: vec![("\u{E8A5}", "Archivo adjunto: a.txt".to_owned())],
            spoken: format!("Tú · 16:03: Adjunto de texto: a.txt\n{body}"),
            body,
        }
    );

    let tool = ShownTool {
        name: "fs".into(),
        action: Some("read".into()),
        ..ShownTool::default()
    };
    let mut only = shown(ShownRole::Assistant, "");
    only.calls = vec![tool.clone()];
    let line = tool_line(&tool).1;
    assert_eq!(
        turn_view(&only, TODAY).block(),
        TurnBlock {
            from_user: false,
            head: String::new(),
            attachments: Vec::new(),
            body: line.clone(),
            spoken: line,
        }
    );
}

#[test]
fn each_attachment_has_its_icon_and_its_accessible_name() {
    // Los glifos son de «Segoe Fluent Icons»; el nombre accesible, el de la ventana de GTK.
    let turn = shown(
        ShownRole::User,
        "Archivo adjunto: a.txt\nImagen adjunta: b.png\nPDF adjunto: c.pdf",
    );
    let block = turn_view(&turn, TODAY).block();
    assert_eq!(
        block.attachments,
        [
            ("\u{E8A5}", "Archivo adjunto: a.txt".to_owned()),
            ("\u{EB9F}", "Imagen adjunta: b.png".to_owned()),
            ("\u{EA90}", "PDF adjunto: c.pdf".to_owned()),
        ]
    );
    assert_eq!(block.body, "");
    assert_eq!(
        block.spoken,
        format!(
            "Tú · 16:03: {}\n{}\n{}",
            attach_a11y(AttachKind::File, "a.txt"),
            attach_a11y(AttachKind::Image, "b.png"),
            attach_a11y(AttachKind::Pdf, "c.pdf")
        )
    );
}

#[test]
fn the_database_is_the_daemons_and_today_comes_from_it() {
    let local = Path::new("local");
    assert_eq!(db_path(local), local.join("Dayana").join("dayana.db"));
    let (_dir, path, db) = created();
    let now = db.local_now().expect("hora");
    assert_eq!(today(Some(&path)), now[..10]);
    assert_eq!(today(None), "");
}

// ---------- Historial ----------

#[test]
fn history_without_a_database_says_so_and_creates_nothing() {
    let (dir, path) = dir();
    let mut page = History::new(Some(path.clone()));
    page.reload(TODAY);
    assert!(page.rows().is_empty());
    assert_eq!(page.list_notice(), Some(missing_text(&path).as_str()));
    assert_eq!(page.reading(), &notice(HISTORY_NOTHING_TO_READ));
    assert_eq!(std::fs::read_dir(dir.path()).expect("ls").count(), 0);

    let mut nowhere = History::new(None);
    nowhere.reload(TODAY);
    let said = nowhere.list_notice().expect("aviso");
    assert!(
        said.starts_with("No se pudo leer el historial: no se sabe dónde"),
        "{said}"
    );
}

#[test]
fn history_lists_the_sessions_and_reads_the_chosen_one() {
    let (_dir, path, db) = created();
    let mut page = History::new(Some(path));
    page.reload(TODAY);
    assert_eq!(page.list_notice(), Some(HISTORY_EMPTY));
    assert_eq!(page.reading(), &notice(HISTORY_PICK));

    let first = session(&db, "2026-11-16 09:00", None);
    said(&db, first, 1, "user", "hola\\nsegunda");
    said(&db, first, 2, "assistant", "buenas");
    let second = session(&db, "2026-11-17 10:00", Some(first));
    // Sin texto del usuario: sin vista previa y sin turnos que mostrar.
    turn(&db, second, 1, "tool", "[]");
    page.reload(TODAY);

    assert_eq!(page.list_notice(), None);
    assert_eq!(page.more(), None);
    let rows = page.rows();
    assert_eq!(
        rows.iter().map(|r| r.id).collect::<Vec<_>>(),
        [second, first]
    );
    assert_eq!(rows[0].title, "2026-11-17 10:00 · Texto");
    assert_eq!(rows[0].preview, NO_PREVIEW);
    assert_eq!(
        rows[0].continues,
        Some(continues_from_text("2026-11-16 09:00"))
    );
    assert_eq!(rows[1].preview, "hola");
    assert_eq!(rows[1].continues, None);

    page.select(first, TODAY);
    assert_eq!(page.selected(), Some(first));
    assert_eq!(texts(page.reading()), ["hola\nsegunda", "buenas"]);

    // Releer conserva la elegida y trae lo nuevo.
    said(&db, first, 3, "user", "otra");
    page.reload(TODAY);
    assert_eq!(page.selected(), Some(first));
    assert_eq!(texts(page.reading()), ["hola\nsegunda", "buenas", "otra"]);

    let empty = session(&db, "2026-11-17 11:00", None);
    turn(&db, empty, 1, "tool", "[]");
    page.reload(TODAY);
    page.select(empty, TODAY);
    assert_eq!(page.reading(), &notice(HISTORY_NO_TURNS));
}

#[test]
fn history_says_there_is_more_and_drops_a_choice_that_left_the_list() {
    let (_dir, path, db) = created();
    let oldest = session(&db, AT, None);
    for seq in 1..=HISTORY_SHOWN + 1 {
        said(&db, oldest, seq, "user", "x");
    }
    for _ in 1..HISTORY_SHOWN {
        let s = session(&db, AT, None);
        said(&db, s, 1, "user", "x");
    }
    let mut page = History::new(Some(path));
    page.reload(TODAY);
    assert_eq!(page.more(), None, "justo el tope");
    page.select(oldest, TODAY);
    let Reading::Turns { more, turns } = page.reading() else {
        panic!("se esperaban turnos");
    };
    assert_eq!(more, &Some(more_text(HISTORY_SHOWN)));
    assert_eq!(turns.len(), usize::try_from(HISTORY_SHOWN).expect("tope"));

    let newest = session(&db, AT, None);
    said(&db, newest, 1, "user", "x");
    page.reload(TODAY);
    assert_eq!(page.more(), Some(more_text(HISTORY_SHOWN).as_str()));
    assert_eq!(page.selected(), None);
    assert_eq!(page.reading(), &notice(HISTORY_PICK));
}

#[test]
fn history_that_stops_being_readable_leaves_nothing_chosen() {
    let (_dir, path, db) = created();
    let s = session(&db, AT, None);
    said(&db, s, 1, "user", "hola");
    drop(db);
    let mut page = History::new(Some(path.clone()));
    page.reload(TODAY);
    std::fs::remove_file(&path).expect("quitar la BD");
    page.select(s, TODAY);
    assert_eq!(page.reading(), &notice(&missing_text(&path)));
    page.reload(TODAY);
    assert!(page.rows().is_empty());
    assert_eq!(page.selected(), None);
    assert_eq!(page.reading(), &notice(HISTORY_NOTHING_TO_READ));
}

// ---------- Notas ----------

fn form(title: &str, body: &str, remind: &str) -> NoteForm {
    NoteForm {
        title: title.to_owned(),
        body: body.to_owned(),
        remind: remind.to_owned(),
        about_user: false,
    }
}

fn add(db: &Db, title: &str, body: &str) -> i64 {
    db.insert_note(&NewNote {
        created_at: AT,
        title,
        body,
        remind_local: None,
        source: NoteSource::Window,
        about_user: false,
    })
    .expect("nota")
}

fn stored(db: &Db) -> Vec<StoredNote> {
    db.window_notes().expect("notas").rows
}

/// La página ya leída.
fn notes_page(path: &Path) -> Notes {
    let mut page = Notes::new(Some(path.to_path_buf()));
    page.reload();
    page
}

#[test]
fn notes_without_a_database_say_so_and_keep_what_was_written() {
    let (dir, path) = dir();
    let mut page = notes_page(&path);
    assert_eq!(page.list_notice(), Some(missing_text(&path).as_str()));
    assert_eq!(page.next_reminder(), missing_text(&path));
    let written = form("t", "b", "");
    page.edit(written.clone());
    page.save();
    assert_eq!(page.status(), missing_text(&path));
    assert_eq!(page.form(), &written);
    assert!(page.has_unsaved());
    assert_eq!(std::fs::read_dir(dir.path()).expect("ls").count(), 0);
}

#[test]
fn a_note_is_created_then_changed_with_its_reminder() {
    let (_dir, path, db) = created();
    let mut page = notes_page(&path);
    assert_eq!(page.list_notice(), Some(NOTES_EMPTY));
    assert_eq!(page.next_reminder(), reminder_line(None));
    assert_eq!(page.editing(), None);
    assert_eq!(page.status(), "");
    assert!(!page.has_unsaved());

    // El título se guarda sin los espacios de los bordes.
    page.edit(form("  pan ", "comprar", "2099-06-01 09:30"));
    page.save();
    assert_eq!(page.status(), NOTE_SAVED);
    assert!(!page.has_unsaved());
    let notes = stored(&db);
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].title, "pan");
    assert_eq!(notes[0].remind_local.as_deref(), Some("2099-06-01 09:30"));
    assert_eq!(page.editing(), Some(notes[0].id));
    assert_eq!(page.list_notice(), None);
    assert_eq!(page.rows().len(), 1);
    assert_eq!(page.rows()[0].title, "pan");
    assert_eq!(page.rows()[0].subtitle, note_subtitle(&notes[0]));
    assert_eq!(
        page.next_reminder(),
        reminder_line(Some(("2099-06-01 09:30", "pan")))
    );

    // Cambiarla no crea otra, y vaciar el aviso lo quita.
    let mut changed = form("leche", "", "");
    changed.about_user = true;
    page.edit(changed);
    assert!(page.has_unsaved());
    assert_eq!(page.about_notice(), Some(ABOUT_USER_NOTICE));
    page.save();
    let notes = stored(&db);
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].title, "leche");
    assert_eq!(notes[0].remind_local, None);
    assert!(notes[0].about_user);
    assert_eq!(page.next_reminder(), reminder_line(None));

    page.new_note();
    assert_eq!(page.confirm(), None, "sin cambios no se pregunta");
    assert_eq!(page.editing(), None);
    assert_eq!(page.form(), &NoteForm::default());
    assert_eq!(page.about_notice(), None);
}

#[test]
fn what_cannot_be_saved_stays_in_the_form() {
    let (_dir, path, db) = created();
    let mut page = notes_page(&path);
    let long = "x".repeat(NOTE_TITLE_MAX + 1);
    let cases = [
        (form("  ", "b", ""), NOTE_NEEDS_TITLE.to_owned()),
        (
            form(&long, "b", ""),
            note_too_long(&long, "b").expect("largo"),
        ),
        (
            form("t", "b", "mañana"),
            reminder_input("mañana").expect_err("forma").to_owned(),
        ),
        // Tiene la forma, pero ese día no existe: lo dice la BD.
        (
            form("t", "b", "2099-02-30 10:00"),
            note_error_text(&NoteFailure::InvalidReminder, "guardar"),
        ),
    ];
    for (written, why) in cases {
        page.edit(written.clone());
        page.save();
        assert_eq!(page.status(), why);
        assert_eq!(page.form(), &written);
        assert!(page.has_unsaved());
        assert_eq!(page.editing(), None);
    }
    assert!(stored(&db).is_empty());
}

#[test]
fn a_database_that_breaks_does_not_lose_what_was_written() {
    let (_dir, path, db) = created();
    let id = add(&db, "t", "b");
    drop(db);
    let mut page = notes_page(&path);
    page.select(id);
    let written = form("t", "lo nuevo", "");
    page.edit(written.clone());
    std::fs::remove_file(&path).expect("quitar la BD");
    std::fs::create_dir(&path).expect("una carpeta en su lugar");
    page.save();
    assert!(
        page.status().starts_with("No se pudo guardar la nota: "),
        "{}",
        page.status()
    );
    page.reload();
    assert!(page.rows().is_empty());
    let said = page.list_notice().expect("aviso");
    assert!(said.starts_with("No se pudo leer las notas: "), "{said}");
    assert_eq!(page.form(), &written);
    assert_eq!(page.editing(), Some(id), "no leer no es que se borrara");
    assert!(page.has_unsaved());
}

#[test]
fn loading_a_note_removes_controls_and_says_it() {
    let (_dir, path, db) = created();
    let raw = "a\r\nb\u{1}c";
    let id = add(&db, "", raw);
    let mut page = notes_page(&path);
    assert_eq!(page.rows()[0].title, NOTE_UNTITLED);
    page.select(id);
    let (body, cleaned) = editable_text(raw);
    assert_eq!(page.form(), &form("", &body, ""));
    assert_eq!(page.status(), cleaned_notice(cleaned).expect("aviso"));
    assert!(!page.has_unsaved(), "cargar no es un cambio");
}

#[test]
fn unsaved_changes_are_only_discarded_when_asked() {
    let (_dir, path, db) = created();
    let one = add(&db, "uno", "1");
    let two = add(&db, "dos", "2");
    let mut page = notes_page(&path);
    page.select(one);
    let written = form("uno", "sin guardar", "");
    page.edit(written.clone());

    page.select(one);
    assert_eq!(page.confirm(), None, "la misma nota no se vuelve a cargar");
    assert_eq!(page.form(), &written);

    page.select(two);
    let ask = page.confirm().expect("pregunta");
    assert_eq!(ask.title, "¿Descartar los cambios?");
    assert_eq!(ask.body, NOTE_DISCARD_BODY);
    assert_eq!((ask.cancel, ask.accept), ("Cancelar", "Descartar"));
    assert_eq!(ask.focus, Focus::Cancel);
    // Con la pregunta abierta, nada más hace efecto.
    page.new_note();
    page.save();
    page.request_delete();
    assert_eq!(page.confirm(), Some(ask));
    assert_eq!(stored(&db)[1].body, "1");

    page.answer(false);
    assert_eq!(page.confirm(), None);
    assert_eq!(page.editing(), Some(one));
    assert_eq!(page.form(), &written);

    page.select(two);
    page.answer(true);
    assert_eq!(page.editing(), Some(two));
    assert_eq!(page.form(), &form("dos", "2", ""));

    page.edit(form("dos", "otra vez", ""));
    page.new_note();
    page.answer(false);
    assert_eq!(page.form(), &form("dos", "otra vez", ""));
    page.new_note();
    page.answer(true);
    assert_eq!(page.editing(), None);
    assert_eq!(page.form(), &NoteForm::default());
}

#[test]
fn rereading_never_overwrites_the_form() {
    let (_dir, path, db) = created();
    let id = add(&db, "t", "b");
    let mut page = notes_page(&path);
    page.select(id);
    let written = form("t", "mío", "");
    page.edit(written.clone());
    db.update_note(id, "otro", "del demonio", None, false, AT)
        .expect("cambio ajeno");
    page.reload();
    assert_eq!(page.form(), &written);
    assert_eq!(page.editing(), Some(id));
    assert_eq!(page.rows()[0].title, "otro");
    assert_eq!(page.confirm(), None);
}

#[test]
fn a_note_deleted_by_someone_else_keeps_what_was_written() {
    // La borran y se relee; o la borran y se guarda sin releer.
    for reread in [true, false] {
        let (_dir, path, db) = created();
        let id = add(&db, "t", "b");
        let mut page = notes_page(&path);
        page.select(id);
        if !reread {
            page.edit(form("t", "mío", ""));
        }
        let written = page.form().clone();
        db.delete_note(id).expect("borrado ajeno");
        if reread {
            page.reload();
        } else {
            page.save();
        }
        assert_eq!(page.status(), NOTE_GONE);
        assert_eq!(page.editing(), None);
        assert_eq!(page.form(), &written);
        assert!(page.has_unsaved(), "cambiar de nota preguntará");
        assert!(page.rows().is_empty());
        assert!(stored(&db).is_empty(), "no se recrea sin pedirlo");
        page.save();
        assert_eq!(page.status(), NOTE_SAVED);
        assert_eq!(stored(&db)[0].body, written.body);
    }
}

#[test]
fn a_note_beyond_the_cap_is_not_taken_as_deleted() {
    let (_dir, path, db) = created();
    let oldest = add(&db, "vieja", "b");
    for _ in 1..NOTES_WINDOW_SHOWN {
        add(&db, "n", "b");
    }
    let mut page = notes_page(&path);
    assert_eq!(page.more(), None);
    page.select(oldest);
    add(&db, "nueva", "b");
    page.reload();
    assert_eq!(page.more(), Some(more_text(NOTES_WINDOW_SHOWN).as_str()));
    assert_eq!(page.editing(), Some(oldest));
    assert_eq!(page.status(), "");
}

#[test]
fn deleting_asks_first_and_cancel_is_the_default() {
    let (_dir, path, db) = created();
    let id = add(&db, "t", "b");
    let mut page = notes_page(&path);
    page.request_delete();
    assert_eq!(page.confirm(), None, "una nota nueva no se borra");

    page.select(id);
    page.request_delete();
    let ask = page.confirm().expect("pregunta");
    assert_eq!((ask.title, ask.body), (NOTE_DELETE_TITLE, NOTE_DELETE_BODY));
    assert_eq!((ask.cancel, ask.accept), ("Cancelar", "Borrar"));
    assert_eq!(ask.focus, Focus::Cancel);
    assert_eq!(stored(&db).len(), 1, "preguntar no borra");
    page.answer(false);
    assert_eq!(stored(&db).len(), 1);
    assert_eq!(page.editing(), Some(id));
    // Una respuesta sin pregunta no hace nada.
    page.answer(true);
    assert_eq!(stored(&db).len(), 1);

    page.request_delete();
    page.answer(true);
    assert!(stored(&db).is_empty());
    assert_eq!(page.status(), NOTE_DELETED);
    assert_eq!(page.editing(), None);
    assert_eq!(page.form(), &NoteForm::default());
    assert!(page.rows().is_empty());

    let again = add(&db, "t", "b");
    page.reload();
    page.select(again);
    page.request_delete();
    db.delete_note(again).expect("borrado ajeno");
    page.answer(true);
    assert_eq!(page.status(), NOTE_ALREADY_GONE);
    assert_eq!(page.editing(), None);
}

#[test]
fn closing_with_unsaved_changes_asks_first() {
    let (_dir, path, db) = created();
    let id = add(&db, "t", "b");
    let mut page = notes_page(&path);
    assert!(page.request_close(), "sin cambios se cierra");
    page.select(id);
    assert!(page.request_close());
    assert_eq!(page.confirm(), None);

    let written = form("t", "sin guardar", "");
    page.edit(written.clone());
    assert!(!page.request_close());
    let ask = page.confirm().expect("pregunta");
    assert_eq!(ask.body, NOTE_DISCARD_BODY);
    assert_eq!((ask.cancel, ask.accept), ("Cancelar", "Descartar"));
    assert_eq!(ask.focus, Focus::Cancel);
    assert!(!page.answer(false));
    assert_eq!(page.form(), &written);

    // Con otra pregunta abierta no se cierra ni se cambia de pregunta.
    page.request_delete();
    let delete = page.confirm();
    assert!(!page.request_close());
    assert_eq!(page.confirm(), delete);
    assert!(!page.answer(false));
    assert_eq!(stored(&db).len(), 1);

    assert!(!page.request_close());
    assert!(page.answer(true), "descartar cierra");
    assert!(page.request_close());
    assert_eq!(stored(&db)[0].body, "b", "descartar no guarda");
}

// ---------- Registro (W-11b, RF-08.3) ----------

fn act(db: &Db, summary: &str, approval: Approval) {
    db.insert_action(&NewAction {
        ts: AT,
        session_id: None,
        tool: "run_command",
        summary,
        detail_json: None,
        risk: "critico",
        needs_approval: approval != Approval::NotRequired,
        approval,
        outcome: if matches!(approval, Approval::Rejected) {
            Outcome::NotExecuted
        } else {
            Outcome::Ok
        },
        exit_code: None,
        duration_ms: None,
    })
    .expect("acción");
}

fn titles(page: &Actions) -> Vec<&str> {
    page.rows().iter().map(|r| r.title.as_str()).collect()
}

#[test]
fn the_log_without_a_database_says_so_and_creates_nothing() {
    let (dir, path) = dir();
    let mut page = Actions::new(Some(path.clone()));
    page.reload();
    assert!(page.rows().is_empty());
    assert_eq!(page.notice(), Some(missing_text(&path).as_str()));
    assert_eq!(page.more(), None);
    assert_eq!(std::fs::read_dir(dir.path()).expect("ls").count(), 0);

    let mut nowhere = Actions::new(None);
    nowhere.reload();
    let said = nowhere.notice().expect("aviso");
    assert!(
        said.starts_with("No se pudo leer el registro: no se sabe dónde"),
        "{said}"
    );
}

#[test]
fn the_log_lists_the_newest_first_with_clean_text() {
    let (_dir, path, db) = created();
    let mut page = Actions::new(Some(path));
    page.reload();
    assert_eq!(page.notice(), Some(ACTIONS_NONE));

    act(&db, "ls\n-l\u{202E}", Approval::NotRequired);
    act(&db, "", Approval::Approved(ApprovedBy::Window));
    page.reload();
    assert_eq!(page.notice(), None);
    assert_eq!(titles(&page), [ACTION_NO_SUMMARY, "ls -l"]);
    let stored = db.actions_page(false).expect("acciones").rows;
    let details: Vec<&str> = page.rows().iter().map(|r| r.detail.as_str()).collect();
    assert_eq!(
        details,
        [action_subtitle(&stored[0]), action_subtitle(&stored[1])]
    );
    assert!(
        details[0].contains("aprobada por la ventana"),
        "{details:?}"
    );
    assert_eq!(page.more(), None);
}

#[test]
fn the_filter_keeps_only_what_asked_for_approval() {
    let (_dir, path, db) = created();
    act(&db, "leer", Approval::NotRequired);
    let mut page = Actions::new(Some(path));
    page.set_only_critical(true);
    assert!(page.only_critical());
    assert!(page.rows().is_empty());
    assert_eq!(page.notice(), Some(ACTIONS_NONE_CRITICAL));

    act(&db, "borrar", Approval::Rejected);
    page.reload();
    assert_eq!(titles(&page), ["borrar"], "releer conserva el filtro");
    page.set_only_critical(false);
    assert!(!page.only_critical());
    assert_eq!(titles(&page), ["borrar", "leer"]);
}

#[test]
fn the_log_says_there_are_older_actions_and_forgets_them_on_failure() {
    let (_dir, path, db) = created();
    for _ in 0..=ACTIONS_SHOWN {
        act(&db, "a", Approval::NotRequired);
    }
    let mut page = Actions::new(Some(path.clone()));
    page.reload();
    assert_eq!(
        page.rows().len(),
        usize::try_from(ACTIONS_SHOWN).expect("tope")
    );
    assert_eq!(page.more(), Some(more_text(ACTIONS_SHOWN).as_str()));

    drop(db);
    std::fs::write(&path, "esto no es una base de datos".repeat(200)).expect("romper");
    page.reload();
    assert!(page.rows().is_empty(), "no quedan filas viejas");
    assert_eq!(page.more(), None);
    let said = page.notice().expect("aviso");
    assert!(said.starts_with("No se pudo leer el registro: "), "{said}");
}
