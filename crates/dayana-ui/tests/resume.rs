//! PN2b (RF-06.1, ADR-59 de PN.5, R-127): retomar una conversación desde la ventana.
//! Pruebas PURAS: la lógica de la cadena y de los marcos vive en `dayana-common` y en
//! `view/conversation.rs`, sin GTK.

#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje
#![allow(clippy::let_underscore_must_use)] // la limpieza de la carpeta temporal no importa

use std::fs;
use std::path::PathBuf;

use dayana_common::db::{Channel, Db, HISTORY_SHOWN, ShownTurn};
use dayana_common::{RESUME_OPEN, SUMMARY_CLOSE, SUMMARY_OPEN};
use dayana_ui::{restore_failed, resume_offered, submission};

const NOW: &str = "2026-11-04T10:00:00Z";
const AT: &str = "2026-11-04 10:00:00";

/// Carpeta temporal propia (dayana-ui no depende de `tempfile`); se borra al soltarla.
struct Dir(PathBuf);

impl Dir {
    fn new(tag: &str) -> Dir {
        let p = std::env::temp_dir().join(format!("dayana-pn2b-{}-{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).expect("crear carpeta temporal");
        Dir(p)
    }
    fn db(&self) -> Db {
        Db::open(&self.0.join("dayana.db")).expect("abrir la BD")
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Una parte `text` como la guarda el demonio.
fn text(s: &str) -> String {
    format!("[{{\"type\":\"text\",\"data\":{}}}]", json_str(s))
}

/// Escapa `s` como cadena JSON (sin depender de `serde_json` en `dayana-ui`).
fn json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Inserta una sesión con su primer turno `user` de texto.
fn session(db: &Db, channel: Channel, prompt: &str, from: Option<i64>) -> i64 {
    let sid = db
        .insert_session(NOW, channel, "sys", "[]", from)
        .expect("insertar sesión");
    db.insert_turn(sid, 0, "user", &text(prompt), None, NOW)
        .expect("insertar turno");
    sid
}

/// Añade un turno de texto a la sesión, con el `seq` siguiente.
fn say(db: &Db, sid: i64, seq: i64, role: &str, body: &str) {
    db.insert_turn(sid, seq, role, &text(body), None, NOW)
        .expect("insertar turno");
}

// --- `Db::latest_session`: la sesión del ÚLTIMO turno ---

#[test]
fn latest_session_is_the_session_of_the_last_turn() {
    let dir = Dir::new("latest");
    let db = dir.db();
    // Una vieja de texto, retomada por una continuación que a su vez tiene turnos después.
    let old = session(&db, Channel::Text, "vieja", None);
    let cont = session(&db, Channel::Text, "continúa", Some(old));
    say(&db, cont, 1, "assistant", "respuesta");
    // Una sesión MÁS NUEVA por id, pero sin ningún turno posterior: no es la del último turno.
    db.insert_session(NOW, Channel::Voice, "sys", "[]", None)
        .expect("insertar sesión");
    assert_eq!(db.latest_session().unwrap(), Some(cont));
}

#[test]
fn latest_session_ignores_meet_summary_and_compaction() {
    let dir = Dir::new("latest-ignora");
    let db = dir.db();
    let text = session(&db, Channel::Text, "hola", None);
    // Meet y compactación por delante en id: no cuentan como conversación.
    session(&db, Channel::MeetSummary, "resumen", None);
    let comp = session(&db, Channel::Compaction, "compacta", Some(text));
    say(&db, comp, 1, "assistant", "resumen generado");
    assert_eq!(db.latest_session().unwrap(), Some(text));
}

#[test]
fn latest_session_follows_the_newest_turn_not_the_newest_session() {
    let dir = Dir::new("latest-turno");
    let db = dir.db();
    // La sesión nueva (id mayor) tiene el turno MÁS ANTIGUO: la que manda es la del turno reciente.
    let nueva = session(&db, Channel::Text, "nueva", None);
    let vieja = session(&db, Channel::Text, "vieja", None);
    say(&db, vieja, 1, "assistant", "turno reciente");
    assert_eq!(
        db.latest_session().unwrap(),
        Some(vieja),
        "manda la del último turno, no la de id mayor"
    );
    assert_ne!(vieja, nueva);
}

// --- `Db::conversation_chain`: la cadena por `compacted_from` ---

#[test]
fn chain_shows_ancestors_up_to_history_shown_and_says_more() {
    let dir = Dir::new("cadena");
    let db = dir.db();
    // Tres sesiones encadenadas: la cabeza continúa a la del medio, que continúa a la vieja.
    let a = session(&db, Channel::Text, "uno", None);
    say(&db, a, 1, "assistant", "respuesta uno");
    let b = session(&db, Channel::Text, "dos", Some(a));
    say(&db, b, 1, "assistant", "respuesta dos");
    let c = session(&db, Channel::Text, "tres", Some(b));
    say(&db, c, 1, "assistant", "respuesta tres");
    let page = db.conversation_chain(c).unwrap();
    assert!(!page.more);
    let bodies: Vec<&str> = page.rows.iter().map(|t| t.text.as_str()).collect();
    // El orden es el de la conversación: de la más vieja a la más nueva.
    assert_eq!(
        bodies,
        vec![
            "uno",
            "respuesta uno",
            "dos",
            "respuesta dos",
            "tres",
            "respuesta tres"
        ]
    );
}

#[test]
fn chain_cuts_at_history_shown_and_says_more() {
    let dir = Dir::new("cadena-tope");
    let db = dir.db();
    let head = session(&db, Channel::Text, "primera", None);
    // Rellenar hasta pasar `HISTORY_SHOWN`: la primera sesión tiene 1 turno, esta tendrá el resto.
    let extra = HISTORY_SHOWN as usize;
    for (seq, i) in (1..).zip(0..extra) {
        say(&db, head, seq, "assistant", &format!("línea {i}"));
    }
    let chain_sid = session(&db, Channel::Text, "cabeza", Some(head));
    let page = db.conversation_chain(chain_sid).unwrap();
    assert_eq!(page.rows.len() as i64, HISTORY_SHOWN);
    assert!(page.more, "hay más turnos antiguos fuera del tope");
}

#[test]
fn middle_session_summary_frame_is_also_stripped() {
    let dir = Dir::new("marca-media");
    let db = dir.db();
    // Cadena A -> B -> C. B arrancó con el marco del resumen: al leer la cadena desde C, el
    // primer `user` de B (que va en MEDIA cadena) también debe perder el marco.
    let a = session(&db, Channel::Text, "vieja", None);
    let b = db
        .insert_session(NOW, Channel::Text, "sys", "[]", Some(a))
        .expect("insertar sesión");
    let frame = format!("{SUMMARY_OPEN}\nResumen viejo\n{SUMMARY_CLOSE}\n\nlo de B");
    db.insert_turn(b, 0, "user", &text(&frame), None, NOW)
        .expect("insertar turno");
    let c = session(&db, Channel::Text, "cabeza", Some(b));
    let page = db.conversation_chain(c).unwrap();
    assert!(
        page.rows.iter().any(|t| t.text == "lo de B"),
        "el texto de la continuación intermedia sale sin marco: {page:?}"
    );
    assert!(
        !page
            .rows
            .iter()
            .any(|t| t.text.contains(SUMMARY_OPEN) || t.text.contains("Resumen viejo")),
        "el marco del resumen de media cadena no se enseña: {page:?}"
    );
}

#[test]
fn live_conversation_hides_the_summary_frame_of_a_continuation() {
    let dir = Dir::new("conversacion-viva");
    let db = dir.db();
    // La Conversación viva (pestaña Conversación) enseña SOLO la sesión activa, no la cadena.
    // Si esa sesión es una continuación (`compacted_from`), su primer `user` no debe enseñar el
    // marco del resumen: `conversation_turns` lo recorta por sí solo (MEDIO de la G2).
    let old = session(&db, Channel::Text, "vieja", None);
    let cont = db
        .insert_session(NOW, Channel::Text, "sys", "[]", Some(old))
        .expect("insertar sesión");
    let first = format!("{SUMMARY_OPEN}\nResumen del rollo\n{SUMMARY_CLOSE}\n\nlo nuevo");
    db.insert_turn(cont, 0, "user", &text(&first), None, NOW)
        .expect("insertar turno");
    let turns = db.conversation_turns(cont).unwrap();
    let bodies: Vec<&str> = turns.iter().map(|t| t.text.as_str()).collect();
    assert_eq!(
        bodies,
        vec!["lo nuevo"],
        "la Conversación viva de una continuación no enseña el marco: {turns:?}"
    );
}

// --- Marcos: el resumen y `RESUME_OPEN` no se enseñan ---

#[test]
fn continuation_first_turn_shows_only_text_after_summary_close() {
    let dir = Dir::new("marca-resumen");
    let db = dir.db();
    let old = session(&db, Channel::Text, "vieja", None);
    let cont = db
        .insert_session(NOW, Channel::Text, "sys", "[]", Some(old))
        .expect("insertar sesión");
    let first = format!("{SUMMARY_OPEN}\nResumen del rollo\n{SUMMARY_CLOSE}\n\nlo nuevo");
    db.insert_turn(cont, 0, "user", &text(&first), None, NOW)
        .expect("insertar turno");
    let page = db.conversation_chain(cont).unwrap();
    let head: Vec<&ShownTurn> = page.rows.iter().filter(|t| t.text == "lo nuevo").collect();
    assert_eq!(
        head.len(),
        1,
        "el primer turno enseña solo lo escrito: {page:?}"
    );
    assert!(
        !page
            .rows
            .iter()
            .any(|t| t.text.contains(SUMMARY_OPEN) || t.text.contains("Resumen del rollo")),
        "el marco del resumen no se enseña"
    );
}

#[test]
fn resume_open_part_is_not_shown() {
    let dir = Dir::new("marca-retoma");
    let db = dir.db();
    let old = session(&db, Channel::Text, "vieja", None);
    let cont = db
        .insert_session(NOW, Channel::Text, "sys", "[]", Some(old))
        .expect("insertar sesión");
    // Un envío tras retomar: la nota `RESUME_OPEN` va delante del texto del usuario.
    let note = RESUME_OPEN.replace("{now}", AT).replace("{started_at}", AT);
    let parts = format!(
        "[{{\"type\":\"text\",\"data\":{}}},{{\"type\":\"text\",\"data\":{}}}]",
        json_str(&note),
        json_str("lo que escribo")
    );
    db.insert_turn(cont, 0, "user", &parts, None, NOW)
        .expect("insertar turno");
    let page = db.conversation_chain(cont).unwrap();
    assert!(
        page.rows.iter().any(|t| t.text == "lo que escribo"),
        "el texto del usuario sí sale"
    );
    assert!(
        !page
            .rows
            .iter()
            .any(|t| t.text.contains("Conversación retomada")),
        "la nota RESUME_OPEN no se enseña: {page:?}"
    );
}

#[test]
fn history_preview_skips_the_summary_frame() {
    let dir = Dir::new("vista-previa");
    let db = dir.db();
    let old = session(&db, Channel::Text, "vieja", None);
    let cont = db
        .insert_session(NOW, Channel::Text, "sys", "[]", Some(old))
        .expect("insertar sesión");
    let first = format!("{SUMMARY_OPEN}\nResumen del rollo\n{SUMMARY_CLOSE}\n\nlo nuevo");
    db.insert_turn(cont, 0, "user", &text(&first), None, NOW)
        .expect("insertar turno");
    let rows = db.history_sessions().unwrap();
    let row = rows
        .iter()
        .find(|r| r.id == cont)
        .expect("la continuación sale");
    assert_eq!(row.preview, "lo nuevo");
}

// --- Textos puros de PN2b ---

#[test]
fn resume_button_only_for_text_and_voice() {
    assert!(resume_offered("text"));
    assert!(resume_offered("voice"));
    assert!(!resume_offered("meet_summary"));
    assert!(!resume_offered("compaction"));
    assert!(!resume_offered(""));
}

#[test]
fn new_conversation_clears_pending_resume() {
    // Con «Nueva conversación» no se retoma nada y la pendiente se descarta.
    let plan = submission(Some(7), true);
    assert_eq!(plan.resume, 0);
    assert_eq!(plan.pending_after, None);
    // Sin pendiente, un envío normal: cero y nada pendiente.
    assert_eq!(submission(None, false).resume, 0);
    assert_eq!(submission(None, false).pending_after, None);
}

#[test]
fn send_carries_resume_once_then_zero() {
    // El primer envío tras retomar lleva la sesión y deja de estar pendiente; el siguiente, cero.
    let first = submission(Some(11), false);
    assert_eq!(first.resume, 11);
    assert_eq!(
        first.pending_after, None,
        "el `resume` se consume al enviarlo"
    );
    let second = submission(first.pending_after, false);
    assert_eq!(second.resume, 0);
}

#[test]
fn failed_send_restores_text_and_pending_resume() {
    // `Conversation::sent` al fallar usa `restore_failed`: vuelve el texto (si la entrada está
    // vacía), vuelve «Nueva conversación» y vuelve a quedar pendiente la sesión a retomar.
    let last = Some(("hola".to_owned(), false, 42u64));
    let restored = restore_failed(last.clone(), true);
    assert_eq!(restored.text.as_deref(), Some("hola"));
    assert!(!restored.new_session);
    assert_eq!(restored.pending, Some(42), "el reintento vuelve a retomar");
    // No se pisa lo que el usuario escribió mientras el envío iba.
    assert_eq!(restore_failed(last.clone(), false).text, None);
    // «Nueva conversación» vuelve a marcarse.
    assert!(restore_failed(Some(("x".to_owned(), true, 0)), true).new_session);
    // Un envío normal (sin `resume`) no deja nada pendiente.
    assert_eq!(
        restore_failed(Some(("x".to_owned(), false, 0)), true).pending,
        None
    );
    // Sin envío anterior no hay nada que restaurar (envío cancelado por el hilo caído).
    let none = restore_failed(None, true);
    assert_eq!(none.text, None);
    assert!(!none.new_session);
    assert_eq!(none.pending, None);
}
