//! W-06b (tanda B2-lógica), RF-05, M10, ADR-64 y O-1, fase RED: la decisión final de «Aprobar».
//!
//! Contrato: `dayana_win_ui::{Activation, ScreenRect, ApproveInput, REAL_INPUT_MAX_AGE}` y
//! `ApprovalView::approve_with(&self, now: Instant, input: &ApproveInput) -> Option<(u64, [u8; 32])>`.
//! - `Activation::{Click { x, y }, Key}`: la marca real de `dayana-win32`.
//! - `ScreenRect { left, top, right, bottom }`: píxeles físicos de pantalla, `[left,right) × [top,bottom)`.
//! - `ApproveInput { activation: Option<Activation>, approve_rect, approve_focused, seen_all,
//!   active_since: Option<Instant> }`.
//! - `REAL_INPUT_MAX_AGE`: 250 ms.
//! - `approve_with` da lo mismo que `approve(now)` solo si, además: la ventana está activa desde hace
//!   `RUN_DELAY` (`approve_enabled`), se ve el final del texto y hay entrada real: un `Click` dentro
//!   del rectángulo o una `Key` con «Aprobar» enfocado. Un instante raro no aprueba ni hace pánico.

use std::time::{Duration, Instant};

use dayana_common::dbus_api::{ApprovalWire, KIND_NORMAL};
use dayana_common::ui_text::{RUN_DELAY, shown_digest};
use dayana_win_ui::{Activation, ApprovalView, ApproveInput, REAL_INPUT_MAX_AGE, ScreenRect};

const RECT: ScreenRect = ScreenRect {
    left: 100,
    top: 200,
    right: 180,
    bottom: 230,
};

fn wire() -> ApprovalWire {
    ApprovalWire {
        id: 9,
        kind: KIND_NORMAL.to_owned(),
        title: "Borrar archivo".to_owned(),
        detail: "Mover a la papelera: informe.txt".to_owned(),
        ..ApprovalWire::default()
    }
}

#[allow(clippy::expect_used)] // en pruebas, una vista que no sale es un fallo del test
fn view(shown: Instant) -> ApprovalView {
    ApprovalView::new(&wire(), shown).expect("una aprobación normal debía dar vista")
}

/// Todo en regla: clic en el centro del botón, final visto y ventana activa desde `shown`.
fn good(shown: Instant) -> ApproveInput {
    ApproveInput {
        activation: Some(Activation::Click { x: 140, y: 215 }),
        approve_rect: RECT,
        approve_focused: false,
        seen_all: true,
        active_since: Some(shown),
    }
}

fn click(x: i32, y: i32) -> Option<Activation> {
    Some(Activation::Click { x, y })
}

fn want(view: &ApprovalView) -> Option<(u64, [u8; 32])> {
    Some((9, shown_digest(view.card())))
}

#[test]
fn real_input_max_age_is_250_ms_and_below_half_a_second() {
    assert_eq!(REAL_INPUT_MAX_AGE, Duration::from_millis(250));
    assert!(REAL_INPUT_MAX_AGE < Duration::from_millis(500));
}

#[test]
fn approves_with_a_click_inside_the_button() {
    let shown = Instant::now();
    let view = view(shown);
    let now = shown + RUN_DELAY;
    assert_eq!(view.approve_with(now, &good(shown)), want(&view));
    // Y da lo mismo que `approve`.
    assert_eq!(view.approve_with(now, &good(shown)), view.approve(now));
}

#[test]
fn approves_with_a_key_when_approve_has_the_focus() {
    let shown = Instant::now();
    let view = view(shown);
    let input = ApproveInput {
        activation: Some(Activation::Key),
        approve_focused: true,
        ..good(shown)
    };
    assert_eq!(view.approve_with(shown + RUN_DELAY, &input), want(&view));
}

#[test]
fn a_key_without_the_focus_on_approve_does_nothing() {
    let shown = Instant::now();
    let view = view(shown);
    let input = ApproveInput {
        activation: Some(Activation::Key),
        approve_focused: false,
        ..good(shown)
    };
    assert_eq!(view.approve_with(shown + RUN_DELAY, &input), None);
}

#[test]
fn a_click_outside_does_nothing_even_if_approve_has_the_focus() {
    let shown = Instant::now();
    let view = view(shown);
    let input = ApproveInput {
        activation: click(10, 10),
        approve_focused: true,
        ..good(shown)
    };
    assert_eq!(view.approve_with(shown + RUN_DELAY, &input), None);
}

#[test]
fn click_edges_left_and_top_are_inside_right_and_bottom_are_outside() {
    let shown = Instant::now();
    let view = view(shown);
    let now = shown + RUN_DELAY;
    let at = |x, y| ApproveInput {
        activation: click(x, y),
        ..good(shown)
    };
    // Dentro: las esquinas superior izquierda e inferior derecha de píxeles.
    assert_eq!(view.approve_with(now, &at(100, 200)), want(&view));
    assert_eq!(view.approve_with(now, &at(179, 229)), want(&view));
    assert_eq!(view.approve_with(now, &at(100, 229)), want(&view));
    assert_eq!(view.approve_with(now, &at(179, 200)), want(&view));
    // Fuera: un píxel más allá de cada borde.
    assert_eq!(view.approve_with(now, &at(99, 215)), None);
    assert_eq!(view.approve_with(now, &at(140, 199)), None);
    assert_eq!(view.approve_with(now, &at(180, 215)), None);
    assert_eq!(view.approve_with(now, &at(140, 230)), None);
}

#[test]
fn a_rect_with_negative_coordinates_still_works() {
    // Un monitor a la izquierda del principal tiene coordenadas negativas.
    let shown = Instant::now();
    let view = view(shown);
    let input = ApproveInput {
        activation: click(-50, -10),
        approve_rect: ScreenRect {
            left: -100,
            top: -20,
            right: -20,
            bottom: 10,
        },
        ..good(shown)
    };
    assert_eq!(view.approve_with(shown + RUN_DELAY, &input), want(&view));
}

#[test]
fn no_real_input_means_no_approval() {
    let shown = Instant::now();
    let view = view(shown);
    let input = ApproveInput {
        activation: None,
        approve_focused: true,
        ..good(shown)
    };
    assert_eq!(view.approve_with(shown + RUN_DELAY, &input), None);
}

#[test]
fn nothing_is_approved_before_the_card_delay() {
    let shown = Instant::now();
    let view = view(shown);
    // La ventana lleva activa desde mucho antes, pero la tarjeta se pintó hace menos de 1,5 s.
    let input = ApproveInput {
        active_since: Some(shown - Duration::from_secs(60)),
        ..good(shown)
    };
    let early = shown + RUN_DELAY - Duration::from_millis(1);
    assert_eq!(view.approve_with(early, &input), None);
    assert_eq!(view.approve_with(shown + RUN_DELAY, &input), want(&view));
}

#[test]
fn nothing_is_approved_if_the_window_is_not_active() {
    let shown = Instant::now();
    let view = view(shown);
    let input = ApproveInput {
        active_since: None,
        ..good(shown)
    };
    assert_eq!(view.approve_with(shown + RUN_DELAY, &input), None);
}

#[test]
fn nothing_is_approved_if_the_window_was_activated_less_than_the_delay_ago() {
    let shown = Instant::now();
    let view = view(shown);
    let activated = shown + Duration::from_secs(10);
    let input = ApproveInput {
        active_since: Some(activated),
        ..good(shown)
    };
    assert_eq!(
        view.approve_with(activated + RUN_DELAY - Duration::from_millis(1), &input),
        None
    );
    assert_eq!(view.approve_with(activated, &input), None);
    assert_eq!(
        view.approve_with(activated + RUN_DELAY, &input),
        want(&view)
    );
}

#[test]
fn an_activation_later_than_now_neither_approves_nor_panics() {
    let shown = Instant::now();
    let view = view(shown);
    let now = shown + RUN_DELAY;
    let input = ApproveInput {
        active_since: Some(now + Duration::from_secs(5)),
        ..good(shown)
    };
    assert_eq!(view.approve_with(now, &input), None);
}

#[test]
fn nothing_is_approved_if_the_end_of_the_text_was_not_seen() {
    let shown = Instant::now();
    let view = view(shown);
    let input = ApproveInput {
        seen_all: false,
        ..good(shown)
    };
    assert_eq!(view.approve_with(shown + RUN_DELAY, &input), None);
}
