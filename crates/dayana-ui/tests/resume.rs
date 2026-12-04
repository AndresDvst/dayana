//! PN2b (RF-06.1, ADR-59 de PN.5, R-127): retomar una conversación desde la ventana.
//! Pruebas PURAS: la lógica de la cadena y de los marcos vive en `dayana-common` y en
//! `view/conversation.rs` (parte hoy en `dayana_common::ui_text`), sin GTK.

#![cfg(target_os = "linux")]
#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje
#![allow(clippy::let_underscore_must_use)] // la limpieza de la carpeta temporal no importa

use std::fs;
use std::path::PathBuf;

use dayana_common::db::{Channel, Db, HISTORY_SHOWN, ShownTurn};
use dayana_common::{RESUME_OPEN, SUMMARY_CLOSE, SUMMARY_OPEN};
use dayana_ui::{Painted, painted_session, restore_failed, resume_offered, submission};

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
    // `vieja` tiene el id MENOR pero el turno MÁS RECIENTE; `nueva`, el id mayor y un turno
    // anterior. Con `MAX(s.id)` saldría `nueva`: así la prueba distingue las dos reglas.
    let vieja = session(&db, Channel::Text, "vieja", None);
    let nueva = session(&db, Channel::Text, "nueva", None);
    say(&db, vieja, 1, "assistant", "turno reciente");
    assert!(nueva > vieja);
    assert_eq!(
        db.latest_session().unwrap(),
        Some(vieja),
        "manda la del último turno, no la de id mayor"
    );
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
fn chain_cut_keeps_the_newest_turns() {
    let dir = Dir::new("cadena-lado");
    let db = dir.db();
    // «primera» + 200 líneas en la vieja, y la cabeza (una continuación con su resumen): 202
    // turnos. Se quedan los 200 más recientes: fuera «primera» y «línea 0», y sin el resumen.
    let old = session(&db, Channel::Text, "primera", None);
    for (seq, i) in (1..).zip(0..HISTORY_SHOWN) {
        say(&db, old, seq, "assistant", &format!("línea {i}"));
    }
    let head = db
        .insert_session(NOW, Channel::Text, "sys", "[]", Some(old))
        .expect("insertar sesión");
    let first = format!("{SUMMARY_OPEN}\nResumen del rollo\n{SUMMARY_CLOSE}\n\ncabeza");
    db.insert_turn(head, 0, "user", &text(&first), None, NOW)
        .expect("insertar turno");
    let page = db.conversation_chain(head).unwrap();
    assert!(page.more);
    assert_eq!(page.rows.len() as i64, HISTORY_SHOWN);
    assert_eq!(
        page.rows[0].text, "línea 1",
        "el primero es el más reciente que cabe"
    );
    assert_eq!(page.rows.last().map(|t| t.text.as_str()), Some("cabeza"));
    assert!(
        !page
            .rows
            .iter()
            .any(|t| t.text == "primera" || t.text == "línea 0" || t.text.contains("Resumen")),
        "lo más antiguo y el resumen quedan fuera"
    );
}

#[test]
fn a_very_long_chain_ends() {
    let dir = Dir::new("cadena-larga");
    let db = dir.db();
    // 300 sesiones encadenadas, de un turno cada una: la lectura termina y respeta el tope.
    let mut head = session(&db, Channel::Text, "s0", None);
    for i in 1..300 {
        head = session(&db, Channel::Text, &format!("s{i}"), Some(head));
    }
    let page = db.conversation_chain(head).unwrap();
    assert!(page.rows.len() as i64 <= HISTORY_SHOWN);
    assert_eq!(page.rows.last().map(|t| t.text.as_str()), Some("s299"));
}

#[test]
fn a_later_message_with_the_summary_close_is_shown_whole() {
    let dir = Dir::new("fin-resumen-despues");
    let db = dir.db();
    let old = session(&db, Channel::Text, "vieja", None);
    let cont = db
        .insert_session(NOW, Channel::Text, "sys", "[]", Some(old))
        .expect("insertar sesión");
    let first = format!("{SUMMARY_OPEN}\nResumen\n{SUMMARY_CLOSE}\n\nlo nuevo");
    db.insert_turn(cont, 0, "user", &text(&first), None, NOW)
        .expect("insertar turno");
    say(&db, cont, 1, "assistant", "vale");
    let later = format!("antes {SUMMARY_CLOSE} después");
    say(&db, cont, 2, "user", &later);
    let bodies: Vec<String> = db
        .conversation_chain(cont)
        .unwrap()
        .rows
        .into_iter()
        .map(|t| t.text)
        .collect();
    assert_eq!(bodies, vec!["vieja", "lo nuevo", "vale", later.as_str()]);
    // Y un primer `user` de continuación que no empieza por el marco tampoco se recorta.
    let plain = format!("sin marco {SUMMARY_CLOSE} sigue");
    let cont2 = session(&db, Channel::Text, &plain, Some(old));
    assert_eq!(db.conversation_turns(cont2).unwrap()[0].text, plain);
}

#[test]
fn user_text_that_starts_like_the_resume_note_is_shown() {
    let dir = Dir::new("parece-nota");
    let db = dir.db();
    // Un mensaje de una sola parte que empieza como la nota: es del usuario y se ve.
    let mine = "[Conversación retomada el lunes, ¿te acuerdas?";
    let s = session(&db, Channel::Text, mine, None);
    // Y en un turno `assistant` de dos partes, tampoco se oculta.
    let parts = format!(
        "[{{\"type\":\"text\",\"data\":{}}},{{\"type\":\"text\",\"data\":\"más\"}}]",
        json_str(mine)
    );
    db.insert_turn(s, 1, "assistant", &parts, None, NOW)
        .expect("insertar turno");
    let bodies: Vec<String> = db
        .conversation_turns(s)
        .unwrap()
        .into_iter()
        .map(|t| t.text)
        .collect();
    assert_eq!(bodies, vec![mine.to_owned(), format!("{mine}\nmás")]);
}

#[test]
fn resume_note_is_hidden_in_a_plain_resumed_session() {
    let dir = Dir::new("nota-sin-compactar");
    let db = dir.db();
    // El caso normal de retomar: la misma sesión (sin `compacted_from`) recibe la nota delante.
    let s = session(&db, Channel::Text, "vieja", None);
    say(&db, s, 1, "assistant", "respuesta");
    let note = RESUME_OPEN.replace("{now}", AT).replace("{started_at}", AT);
    let parts = format!(
        "[{{\"type\":\"text\",\"data\":{}}},{{\"type\":\"text\",\"data\":{}}}]",
        json_str(&note),
        json_str("sigo")
    );
    db.insert_turn(s, 2, "user", &parts, None, NOW)
        .expect("insertar turno");
    for rows in [
        db.conversation_turns(s).unwrap(),
        db.conversation_chain(s).unwrap().rows,
    ] {
        let bodies: Vec<&str> = rows.iter().map(|t| t.text.as_str()).collect();
        assert_eq!(bodies, vec!["vieja", "respuesta", "sigo"]);
    }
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

// --- Qué pinta la Conversación (ALTO de la ronda 1) ---

/// Lo que pintaría la Conversación con esa decisión, como `read` de `window/conversation.rs`.
fn painted_texts(db: &Db, painted: Painted) -> Vec<String> {
    let rows = match painted {
        Painted::Chain(id) => db.conversation_chain(id).expect("cadena").rows,
        Painted::Latest => match db.latest_session().expect("última") {
            Some(s) => db.conversation_turns(s).expect("turnos"),
            None => Vec::new(),
        },
        Painted::New => Vec::new(),
    };
    rows.into_iter().map(|t| t.text).collect()
}

#[test]
fn pending_resume_paints_the_resumed_chain_not_the_latest() {
    let dir = Dir::new("pinta-retomada");
    let db = dir.db();
    // X es vieja; Y es la última. Se pulsa «Retomar» en X: lo que se escriba continúa X, así que
    // la Conversación tiene que enseñar X, no Y.
    let x = session(&db, Channel::Text, "vieja X", None);
    say(&db, x, 1, "assistant", "respuesta X");
    let y = session(&db, Channel::Text, "última Y", None);
    assert_eq!(db.latest_session().expect("última"), Some(y));
    let painted = painted_session(false, Some(x as u64));
    assert_eq!(painted, Painted::Chain(x));
    assert_eq!(painted_texts(&db, painted), vec!["vieja X", "respuesta X"]);
    // Sin retomar pendiente, la última.
    assert_eq!(painted_session(false, None), Painted::Latest);
    assert_eq!(painted_texts(&db, Painted::Latest), vec!["última Y"]);
}

#[test]
fn new_conversation_wins_over_pending_resume() {
    // «Nueva conversación» anula el retomar: no se pinta la cadena (ni la nota) y el envío no
    // lleva `resume`, aunque la pendiente siguiera puesta.
    assert_eq!(painted_session(true, Some(7)), Painted::New);
    assert_eq!(painted_session(true, None), Painted::New);
    assert_eq!(submission(Some(7), true).resume, 0);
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
    let restored = restore_failed(last.clone(), true, false);
    assert_eq!(restored.text.as_deref(), Some("hola"));
    assert!(!restored.new_session);
    assert_eq!(restored.pending, Some(42), "el reintento vuelve a retomar");
    // No se pisa lo que el usuario escribió mientras el envío iba.
    assert_eq!(restore_failed(last.clone(), false, false).text, None);
    // «Nueva conversación» vuelve a marcarse.
    assert!(restore_failed(Some(("x".to_owned(), true, 0)), true, false).new_session);
    // Un envío normal (sin `resume`) no deja nada pendiente.
    assert_eq!(
        restore_failed(Some(("x".to_owned(), false, 0)), true, false).pending,
        None
    );
    // Si mientras iba se pulsó «Retomar» en otra sesión (o «Nueva conversación»), no se pisa.
    let chose = restore_failed(Some(("x".to_owned(), true, 42)), true, true);
    assert_eq!(chose.pending, None, "manda el «Retomar» pulsado después");
    assert!(!chose.new_session);
    assert_eq!(chose.text.as_deref(), Some("x"), "el texto sí vuelve");
    // Sin envío anterior no hay nada que restaurar (envío cancelado por el hilo caído).
    let none = restore_failed(None, true, false);
    assert_eq!(none.text, None);
    assert!(!none.new_session);
    assert_eq!(none.pending, None);
}
