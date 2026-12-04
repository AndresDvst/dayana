//! W-06b (RF-05, O-1), fase RED: las reglas de «Aprobar» que comparten las dos ventanas.
//!
//! Contrato: `dayana_common::ui_text::{run_enabled, approve_enabled, seen_all, SEEN_EPSILON}`
//! (se mueven desde `dayana-ui`, que los reexporta con la misma firma).
//! - `run_enabled(elapsed) -> bool`: `elapsed >= RUN_DELAY`.
//! - `approve_enabled(active, since_shown, since_activated) -> bool`: activa y `RUN_DELAY` desde
//!   que se vio y desde la última activación.
//! - `seen_all(value, page, upper) -> bool`: `page > 0` y `value + page >= upper - SEEN_EPSILON`.

use std::time::Duration;

use dayana_common::ui_text::{RUN_DELAY, SEEN_EPSILON, approve_enabled, run_enabled, seen_all};

const MS: Duration = Duration::from_millis(1);

#[test]
fn run_enabled_flips_exactly_at_the_delay() {
    assert!(!run_enabled(Duration::ZERO));
    assert!(!run_enabled(RUN_DELAY - MS));
    assert!(run_enabled(RUN_DELAY));
    assert!(run_enabled(RUN_DELAY + MS));
}

#[test]
fn approve_enabled_needs_active_and_both_delays() {
    assert!(approve_enabled(true, RUN_DELAY, RUN_DELAY));
    assert!(!approve_enabled(false, RUN_DELAY, RUN_DELAY));
    assert!(!approve_enabled(true, RUN_DELAY - MS, RUN_DELAY));
    assert!(!approve_enabled(true, RUN_DELAY, RUN_DELAY - MS));
}

#[test]
fn seen_all_is_false_until_measured() {
    // Sin medir (página 0) no se da por visto, aunque no haya nada que desplazar.
    assert!(!seen_all(0.0, 0.0, 0.0));
    assert!(!seen_all(0.0, 0.0, 500.0));
}

#[test]
fn seen_all_when_it_fits_or_was_scrolled_to_the_end() {
    assert!(seen_all(0.0, 200.0, 200.0), "cabe sin desplazarse");
    assert!(seen_all(300.0, 200.0, 500.0), "bajado hasta abajo");
}

#[test]
fn seen_all_tolerates_the_epsilon_but_not_more() {
    assert_eq!(SEEN_EPSILON, 1.0);
    assert!(seen_all(299.0, 200.0, 500.0), "falta justo el margen");
    assert!(!seen_all(298.5, 200.0, 500.0), "falta más que el margen");
    assert!(
        !seen_all(0.0, 200.0, 500.0),
        "recién abierto, con texto por ver"
    );
}
