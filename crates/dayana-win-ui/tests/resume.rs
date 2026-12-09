//! T8 (#117, RF-06.1): «Retomar» desde el Historial de la ventana de Windows, sin Slint.
//!
//! Contrato (paridad con `dayana-ui/src/window/history.rs` y `conversation.rs`):
//! - `History::resumable() -> Option<i64>`: la sesión elegida, solo si su canal es `text` o `voice`
//!   (`ui_views::resume_offered`); `None` sin elección o con una de otro canal (resumen de Meet).
//!   La ventana enseña el botón «Retomar» (`RESUME_LABEL`) solo cuando hay `Some`.
//! - `pages::send_or_resume(link, pending, text)`: lo que se escribe después de «Retomar» sale por
//!   `Link::resume_session(id, text)`; sin sesión pendiente, por `send_text`. Si el envío sale bien,
//!   la pendiente se consume (el siguiente texto ya no retoma); si falla, se conserva.

#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

use dayana_common::db::{Channel, Db};
use dayana_win_ui::pages::{History, send_or_resume};
use dayana_win_ui::{Event, Link, LinkError};

const TODAY: &str = "2026-11-17";

/// Una sesión de `channel` con un turno (sin turnos no sale en el Historial).
fn session_in(db: &Db, channel: Channel) -> i64 {
    let id = db
        .insert_session("2026-11-17 10:00", channel, "sys", "[]", None)
        .expect("sesión");
    db.insert_turn(
        id,
        1,
        "user",
        r#"[{"type":"text","data":"hola"}]"#,
        None,
        "2026-11-17 10:00",
    )
    .expect("turno");
    id
}

#[test]
fn only_a_text_or_voice_session_can_be_resumed() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("dayana.db");
    let db = Db::open(&path).expect("crear BD");
    let text = session_in(&db, Channel::Text);
    let voice = session_in(&db, Channel::Voice);
    let meet = session_in(&db, Channel::MeetSummary);

    let mut page = History::new(Some(path));
    page.reload(TODAY);
    assert_eq!(
        page.resumable(),
        None,
        "sin elegir nada, no hay qué retomar"
    );

    page.select(text, TODAY);
    assert_eq!(page.resumable(), Some(text));
    page.select(voice, TODAY);
    assert_eq!(page.resumable(), Some(voice));
    page.select(meet, TODAY);
    assert_eq!(page.selected(), Some(meet));
    assert_eq!(page.resumable(), None, "un resumen de Meet no se retoma");
}

/// Un enlace que apunta cada envío y falla si se le pide.
#[derive(Default)]
struct Recorder {
    sent: Vec<String>,
    fail: bool,
}

impl Recorder {
    fn record(&mut self, what: String) -> Result<u64, LinkError> {
        if self.fail {
            return Err(LinkError::Closed);
        }
        self.sent.push(what);
        Ok(1)
    }
}

impl Link for Recorder {
    fn approve(&mut self, _id: u64, _digest: [u8; 32]) -> Result<u64, LinkError> {
        Err(LinkError::Closed)
    }
    fn reject(&mut self, _id: u64) -> Result<u64, LinkError> {
        Err(LinkError::Closed)
    }
    fn send_text(&mut self, text: &str) -> Result<u64, LinkError> {
        self.record(format!("send {text}"))
    }
    fn resume_session(&mut self, id: i64, text: &str) -> Result<u64, LinkError> {
        self.record(format!("resume {id} {text}"))
    }
    fn reload_ui(&mut self) -> Result<u64, LinkError> {
        Err(LinkError::Closed)
    }
    fn start_meet(&mut self, _pid: u32) -> Result<u64, LinkError> {
        Err(LinkError::Closed)
    }
    fn stop_meet(&mut self) -> Result<u64, LinkError> {
        Err(LinkError::Closed)
    }
    fn next_event(&mut self) -> Result<Event, LinkError> {
        Err(LinkError::Closed)
    }
}

#[test]
fn what_is_written_after_resume_goes_through_the_session_once() {
    let mut link = Recorder::default();
    let mut pending = Some(9);
    send_or_resume(&mut link, &mut pending, "sigue").expect("envío");
    assert_eq!(link.sent, ["resume 9 sigue"]);
    assert_eq!(pending, None, "la sesión pendiente se consume");
    send_or_resume(&mut link, &mut pending, "otra").expect("envío");
    assert_eq!(link.sent, ["resume 9 sigue", "send otra"]);
}

#[test]
fn without_a_pending_session_it_is_a_plain_send() {
    let mut link = Recorder::default();
    let mut pending = None;
    send_or_resume(&mut link, &mut pending, "hola").expect("envío");
    assert_eq!(link.sent, ["send hola"]);
    assert_eq!(pending, None);
}

#[test]
fn a_failed_send_keeps_the_pending_session() {
    let mut link = Recorder {
        fail: true,
        ..Recorder::default()
    };
    let mut pending = Some(9);
    assert_eq!(
        send_or_resume(&mut link, &mut pending, "sigue"),
        Err(LinkError::Closed)
    );
    assert_eq!(pending, Some(9), "se puede volver a intentar");
    link.fail = false;
    send_or_resume(&mut link, &mut pending, "sigue").expect("envío");
    assert_eq!(link.sent, ["resume 9 sigue"]);
}
