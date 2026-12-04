//! W-06b (tanda B2), RF-05, M10: `track`, el instante «desde cuándo» que sigue a una condición.
//!
//! Contrato: `dayana_win_ui::track(since: &mut Option<Instant>, on: bool, now: Instant)`: con `on`
//! conserva el instante que ya hubiera (o fija `now`); sin `on` lo borra.

use std::time::{Duration, Instant};

use dayana_win_ui::track;

#[test]
fn it_sets_the_instant_when_the_condition_starts() {
    let now = Instant::now();
    let mut since = None;
    track(&mut since, true, now);
    assert_eq!(since, Some(now));
}

#[test]
fn it_keeps_the_instant_while_the_condition_holds() {
    let first = Instant::now();
    let mut since = None;
    track(&mut since, true, first);
    track(&mut since, true, first + Duration::from_secs(5));
    assert_eq!(since, Some(first), "no se mueve con un `now` posterior");
}

#[test]
fn it_clears_the_instant_when_the_condition_ends_and_restarts_from_the_new_now() {
    let first = Instant::now();
    let later = first + Duration::from_secs(5);
    let mut since = None;
    track(&mut since, true, first);
    track(&mut since, false, first + Duration::from_secs(1));
    assert_eq!(since, None);
    track(&mut since, true, later);
    assert_eq!(since, Some(later));
}

#[test]
fn off_without_a_previous_instant_stays_none() {
    let mut since = None;
    track(&mut since, false, Instant::now());
    assert_eq!(since, None);
}
