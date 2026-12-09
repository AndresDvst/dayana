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
use dayana_common::dbus_api::ApprovalWire;
use dayana_win_ui::pages::{History, Resume, send_or_resume};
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
    /// El id de la última llamada dada: cada envío recibe uno nuevo, como en el cable.
    last_call: u64,
}

impl Recorder {
    fn record(&mut self, what: String) -> Result<u64, LinkError> {
        if self.fail {
            return Err(LinkError::Closed);
        }
        self.sent.push(what);
        self.last_call += 1;
        Ok(self.last_call)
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
    fn reload_config(&mut self) -> Result<u64, LinkError> {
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
    fn take_initial_approval(&mut self) -> Option<ApprovalWire> {
        None
    }
    fn reader(&self) -> Option<Box<dyn Link + Send>> {
        None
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

/// El `Ok` de `resume_session` solo dice que se escribió: la sesión no se libera hasta saber que el
/// demonio la retomó, y un rechazo la devuelve a pendiente.
#[test]
fn a_resume_is_released_by_its_answer_and_restored_by_any_refusal() {
    let mut link = Recorder::default();
    let mut resume = Resume::default();
    resume.choose(9);
    let call = resume.send(&mut link, "sigue").expect("envío");
    assert_eq!(link.sent, ["resume 9 sigue"]);
    assert_eq!(resume.pending(), None, "ya salió: no se retoma dos veces");

    // La contestación de otra llamada no toca nada: ni libera ni restaura.
    resume.on_reply(call + 1, false);
    // Sin `ok` del demonio todavía, un mensaje suelto no es el resultado de este turno.
    resume.on_turn_result(true);
    assert_eq!(resume.pending(), None);
    // Aceptada y respondida: se libera, y nada posterior la devuelve.
    resume.on_reply(call, true);
    resume.on_turn_result(false);
    resume.on_turn_result(true);
    resume.on_reply(call, false);
    assert_eq!(resume.pending(), None);
    resume.send(&mut link, "otra").expect("envío");
    assert_eq!(link.sent, ["resume 9 sigue", "send otra"]);

    // Rechazada en la contestación (ocupado, id no válido…): vuelve a pendiente y se retoma otra vez.
    resume.choose(9);
    let busy = resume.send(&mut link, "sigue").expect("envío");
    resume.on_reply(busy, false);
    assert_eq!(resume.pending(), Some(9));
    resume.send(&mut link, "sigue").expect("envío");
    assert_eq!(link.sent.last().map(String::as_str), Some("resume 9 sigue"));
}

/// `Refused` (la sesión ya no existe o no se puede retomar) llega DESPUÉS del `ok`, como mensaje de
/// error del turno: también devuelve la sesión a pendiente.
#[test]
fn a_refusal_that_arrives_as_the_turn_error_restores_the_session() {
    let mut link = Recorder::default();
    let mut resume = Resume::default();
    resume.choose(9);
    let call = resume.send(&mut link, "sigue").expect("envío");
    resume.on_reply(call, true);
    assert_eq!(resume.pending(), None, "mientras el turno corre");
    resume.on_turn_result(true);
    assert_eq!(resume.pending(), Some(9));
    // Y una vez restaurada no queda nada en vuelo: otro error suelto no la repone tras usarla.
    resume.send(&mut link, "sigue").expect("envío");
    assert_eq!(resume.pending(), None);
}

/// Un rechazo tardío no pisa la sesión que se eligió después.
#[test]
fn a_late_refusal_does_not_override_a_newer_choice() {
    let mut link = Recorder::default();
    let mut resume = Resume::default();
    resume.choose(9);
    let call = resume.send(&mut link, "sigue").expect("envío");
    resume.choose(4);
    resume.on_reply(call, false);
    assert_eq!(resume.pending(), Some(4));
}

/// Un fallo síncrono conserva la sesión y no deja nada en vuelo.
#[test]
fn a_failed_write_keeps_the_session_and_leaves_nothing_in_flight() {
    let mut link = Recorder {
        fail: true,
        ..Recorder::default()
    };
    let mut resume = Resume::default();
    resume.choose(9);
    assert_eq!(resume.send(&mut link, "sigue"), Err(LinkError::Closed));
    assert_eq!(resume.pending(), Some(9));
    resume.on_reply(1, false);
    resume.on_turn_result(true);
    assert_eq!(resume.pending(), Some(9));
}

/// Un texto normal no deja nada en vuelo: su rechazo no inventa una sesión.
#[test]
fn a_plain_send_never_restores_a_session() {
    let mut link = Recorder::default();
    let mut resume = Resume::default();
    let call = resume.send(&mut link, "hola").expect("envío");
    resume.on_reply(call, false);
    resume.on_reply(call, true);
    resume.on_turn_result(true);
    assert_eq!(resume.pending(), None);
}
