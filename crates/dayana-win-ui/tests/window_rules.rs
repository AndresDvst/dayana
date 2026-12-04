//! W-06b (tanda B2), RF-05, M10, ADR-64: reglas de la ventana que vivían en `ui.rs`, ahora puras.
//!
//! Contrato: `still(rect, last)`, `window_unmoved(marked, now, last_tick)` y
//! `focus_trusted(gained, take_navigation)`.

use std::cell::Cell;

use dayana_win_ui::{focus_trusted, still, window_unmoved};

type Rect = (i32, i32, i32, i32);
const A: Rect = (10, 20, 110, 70);
const B: Rect = (300, 400, 420, 470);

#[test]
fn still_is_true_only_for_the_same_known_rect() {
    assert!(still(Some(A), Some(A)));
    assert!(!still(Some(A), Some(B)));
}

#[test]
fn still_is_false_when_either_rect_is_unknown() {
    assert!(!still(None, None), "dos desconocidos no son «quieta»");
    assert!(!still(Some(A), None));
    assert!(!still(None, Some(A)));
}

#[test]
fn unmoved_needs_the_mark_and_the_last_tick_to_match_now() {
    assert!(window_unmoved(Some(A), A, Some(A)));
}

#[test]
fn unmoved_is_false_when_the_mark_differs() {
    assert!(!window_unmoved(Some(B), A, Some(A)));
}

#[test]
fn unmoved_is_false_when_the_last_tick_differs() {
    assert!(!window_unmoved(Some(A), A, Some(B)));
}

#[test]
fn unmoved_is_false_without_a_mark() {
    assert!(!window_unmoved(None, A, Some(A)));
}

#[test]
fn unmoved_is_false_without_a_last_tick() {
    assert!(!window_unmoved(Some(A), A, None));
}

#[test]
fn focus_is_trusted_only_when_gained_with_a_real_tab() {
    assert!(focus_trusted(true, || true));
    assert!(!focus_trusted(true, || false));
}

#[test]
fn losing_focus_is_never_trusted_but_still_consumes_the_tab_mark() {
    let called = Cell::new(false);
    let trusted = focus_trusted(false, || {
        called.set(true);
        true
    });
    assert!(!trusted);
    assert!(
        called.get(),
        "la marca de Tab se consume también al perder el foco"
    );
}
