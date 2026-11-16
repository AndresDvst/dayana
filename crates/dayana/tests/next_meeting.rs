//! MB-17d (RF-06.1, RF-08.10, ADR-47 §4, D-61, D-29): la próxima reunión de hoy. Solo lo puro y
//! API pública; el monitor con Calendar simulado está en `src/calendar_tests.rs` (`mod wired`) y el
//! cableado D-Bus en `src/dbus_mpc_tests.rs`.
//!
//! CONTRATO (RED), que sigue `gan-generator`. Todo en `dayana::alerts` (se reexporta desde
//! `alerts/calendar.rs`), sin crates nuevos:
//!
//! ```text
//! #[derive(Debug, Clone, PartialEq, Eq)]
//! pub enum NextMeeting {
//!     Off,                                   // la app `calendar` está apagada en Ajustes
//!     Disconnected,                          // sin credenciales o permiso revocado (invalid_grant)
//!     Unknown,                               // aún sin ningún sondeo bueno (caché vacía y fallos)
//!     None,                                  // sondeo bueno y hoy no queda ninguna
//!     At { start: i64, title: String },      // inicio en segundos Unix y título YA saneado
//! }
//!
//! /// Pura. Solo devuelve `None` o `At` (Off/Disconnected/Unknown los pone el monitor).
//! /// Cuenta el evento con inicio `When::At` en `(now, day_end)` (el inicio == now ya empezó; el
//! /// inicio == day_end es de mañana) y D-29: `Accepted`, `Tentative`, o `response == None && mine`.
//! /// Entre varios, el de inicio más temprano, aunque la caché venga desordenada.
//! /// El título pasa por `dayana_common::sanitize_line(title, 80)`.
//! pub fn next_meeting(cache: &[Event], now: i64, day_end: i64) -> NextMeeting;
//!
//! /// Hasta dónde mira cada sondeo: la medianoche local, con 40 min como mínimo.
//! /// `max(day_end - now, 40 * 60)`; si `day_end <= now` (reloj raro), 40 min.
//! pub fn calendar_ahead(now: i64, day_end: i64) -> i64;
//!
//! /// El cable `(ssx)` = (estado, título, inicio). Estados: "event", "none", "off",
//! /// "disconnected", "unknown". Salvo `At`, título "" e inicio 0.
//! pub fn next_meeting_wire(view: &NextMeeting) -> (String, String, i64);
//! ```
//!
//! La firma lleva `day_end` y no solo `now` (el encargo decía `next_meeting(cache, now)`): así la
//! función sigue pura y sin zona horaria; el monitor lo saca de
//! `dayana_common::localtime::next_local_midnight(now)` (nueva, ver `dayana-common/tests/localtime.rs`).
//!
//! Monitor (ver `src/calendar_tests.rs`): `CalendarMonitor::with_next(self, tx:
//! watch::Sender<NextMeeting>) -> Self`; publica con `send_if_modified` tras cada tic.
//! D-Bus: `Service::with_next_meeting(self, rx: watch::Receiver<NextMeeting>) -> Service`,
//! `dbus::publish_next_meeting(iface, rx)` y la propiedad `NextMeeting` `(ssx)`.

use dayana::alerts::{NextMeeting, calendar_ahead, next_meeting, next_meeting_wire};
use dayana::calendar::{Event, Reply, When};

const NOW: i64 = 1_794_754_800; // 2026-11-15T15:00:00Z
const END: i64 = NOW + 9 * 3600; // la medianoche local de algún huso
const MIN: i64 = 60;

fn ev(id: &str, title: &str, start: When, response: Option<Reply>, mine: bool) -> Event {
    Event {
        id: id.to_owned(),
        title: title.to_owned(),
        start,
        end: When::Unknown,
        mine,
        response,
    }
}

fn at(unix: i64) -> When {
    When::At {
        unix,
        hhmm: "00:00".to_owned(),
    }
}

fn accepted(id: &str, start: i64) -> Event {
    ev(id, id, at(start), Some(Reply::Accepted), false)
}

fn found(start: i64, title: &str) -> NextMeeting {
    NextMeeting::At {
        start,
        title: title.to_owned(),
    }
}

#[test]
fn an_empty_cache_is_none() {
    assert_eq!(next_meeting(&[], NOW, END), NextMeeting::None);
}

#[test]
fn an_all_day_or_dateless_event_does_not_count() {
    let cache = [
        ev(
            "a",
            "Todo el día",
            When::AllDay,
            Some(Reply::Accepted),
            true,
        ),
        ev("b", "Sin fecha", When::Unknown, Some(Reply::Accepted), true),
    ];
    assert_eq!(next_meeting(&cache, NOW, END), NextMeeting::None);
}

#[test]
fn an_all_day_event_does_not_hide_a_later_real_one() {
    let cache = [
        ev(
            "a",
            "Todo el día",
            When::AllDay,
            Some(Reply::Accepted),
            true,
        ),
        accepted("Real", NOW + 3600),
    ];
    assert_eq!(next_meeting(&cache, NOW, END), found(NOW + 3600, "Real"));
}

#[test]
fn declined_and_unanswered_invitations_do_not_count() {
    let cache = [
        ev(
            "a",
            "Rechazada",
            at(NOW + 10 * MIN),
            Some(Reply::Declined),
            false,
        ),
        ev(
            "b",
            "Invitación",
            at(NOW + 20 * MIN),
            Some(Reply::NeedsAction),
            false,
        ),
        ev("c", "Ajena sin respuesta", at(NOW + 30 * MIN), None, false),
    ];
    assert_eq!(next_meeting(&cache, NOW, END), NextMeeting::None);
}

#[test]
fn accepted_tentative_and_own_events_count() {
    for e in [
        ev("a", "Aceptada", at(NOW + MIN), Some(Reply::Accepted), false),
        ev(
            "b",
            "Tentativa",
            at(NOW + MIN),
            Some(Reply::Tentative),
            false,
        ),
        ev("c", "Propia", at(NOW + MIN), None, true),
    ] {
        let title = e.title.clone();
        assert_eq!(next_meeting(&[e], NOW, END), found(NOW + MIN, &title));
    }
}

#[test]
fn a_declined_earlier_event_is_skipped_for_the_next_wanted_one() {
    let cache = [
        ev(
            "a",
            "Rechazada",
            at(NOW + MIN),
            Some(Reply::Declined),
            false,
        ),
        accepted("Buena", NOW + 2 * MIN),
    ];
    assert_eq!(
        next_meeting(&cache, NOW, END),
        found(NOW + 2 * MIN, "Buena")
    );
}

#[test]
fn an_event_that_already_started_gives_the_next_one() {
    let cache = [
        accepted("Empezada", NOW - 5 * MIN),
        accepted("Siguiente", NOW + 50 * MIN),
    ];
    assert_eq!(
        next_meeting(&cache, NOW, END),
        found(NOW + 50 * MIN, "Siguiente")
    );
    // Sin siguiente, no queda ninguna.
    assert_eq!(next_meeting(&cache[..1], NOW, END), NextMeeting::None);
}

#[test]
fn an_event_starting_exactly_now_has_already_started() {
    assert_eq!(
        next_meeting(&[accepted("Ahora", NOW)], NOW, END),
        NextMeeting::None
    );
    assert_eq!(
        next_meeting(&[accepted("En 1 s", NOW + 1)], NOW, END),
        found(NOW + 1, "En 1 s")
    );
}

#[test]
fn tomorrow_is_none_and_the_last_second_of_today_counts() {
    assert_eq!(
        next_meeting(&[accepted("Mañana", END)], NOW, END),
        NextMeeting::None
    );
    assert_eq!(
        next_meeting(&[accepted("Mañana", END + 3600)], NOW, END),
        NextMeeting::None
    );
    assert_eq!(
        next_meeting(&[accepted("Hoy", END - 1)], NOW, END),
        found(END - 1, "Hoy")
    );
}

#[test]
fn the_earliest_wins_whatever_the_cache_order() {
    let cache = [
        accepted("C", NOW + 3 * 3600),
        accepted("A", NOW + 600),
        accepted("B", NOW + 3600),
    ];
    assert_eq!(next_meeting(&cache, NOW, END), found(NOW + 600, "A"));
}

#[test]
fn the_title_is_one_clean_line_of_at_most_80_chars_and_markup_stays_as_text() {
    let dirty = ev(
        "a",
        "Línea 1\nLínea 2\u{202e}\u{200b}<b>x</b>",
        at(NOW + MIN),
        Some(Reply::Accepted),
        false,
    );
    let NextMeeting::At { title, .. } = next_meeting(&[dirty], NOW, END) else {
        panic!("debía haber reunión");
    };
    assert_eq!(title, "Línea 1 Línea 2<b>x</b>");

    let long = ev(
        "b",
        &"ñ".repeat(200),
        at(NOW + MIN),
        Some(Reply::Accepted),
        false,
    );
    let NextMeeting::At { title, .. } = next_meeting(&[long], NOW, END) else {
        panic!("debía haber reunión");
    };
    assert!(title.chars().count() <= 80, "{}", title.chars().count());
}

#[test]
fn calendar_ahead_reaches_local_midnight_with_a_40_minute_floor() {
    assert_eq!(calendar_ahead(NOW, NOW + 9 * 3600), 9 * 3600);
    assert_eq!(calendar_ahead(NOW, NOW + 41 * MIN), 41 * MIN);
    // Cerca de la medianoche, o con el día ya pasado, el mínimo de 40 min.
    assert_eq!(calendar_ahead(NOW, NOW + 40 * MIN), 40 * MIN);
    assert_eq!(calendar_ahead(NOW, NOW + 5 * MIN), 40 * MIN);
    assert_eq!(calendar_ahead(NOW, NOW), 40 * MIN);
    assert_eq!(calendar_ahead(NOW, NOW - 1), 40 * MIN);
}

#[test]
fn the_wire_form_is_state_title_start() {
    let w = |v| next_meeting_wire(&v);
    assert_eq!(
        w(found(NOW, "Standup")),
        ("event".to_owned(), "Standup".to_owned(), NOW)
    );
    for (v, state) in [
        (NextMeeting::None, "none"),
        (NextMeeting::Off, "off"),
        (NextMeeting::Disconnected, "disconnected"),
        (NextMeeting::Unknown, "unknown"),
    ] {
        assert_eq!(w(v), (state.to_owned(), String::new(), 0));
    }
}
