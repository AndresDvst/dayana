//! W-06b (tanda B2), RF-05, M10, ADR-64 y O-1: la decisión final de «Aprobar». Es la única vía para
//! aprobar: `ApprovalView::approve` no es pública.
//!
//! Contrato: `dayana_win_ui::{Activation, ScreenRect, ApproveInput, REAL_INPUT_MAX_AGE}` y
//! `ApprovalView::approve_with(&self, now: Instant, input: &ApproveInput) -> Option<(u64, [u8; 32])>`.
//! - `Activation::{Click { down, up }, Key}`: la marca real de `dayana-win32`.
//! - `ScreenRect { left, top, right, bottom }`: píxeles físicos de pantalla, `[left,right) × [top,bottom)`.
//! - `ApproveInput { activation, approve_rect, approve_focused, seen_all, active_since, window_unmoved }`.
//! - `REAL_INPUT_MAX_AGE`: 250 ms.
//! - `approve_with` da el id y el *digest* de lo mostrado solo si pasó `RUN_DELAY` desde que se pintó
//!   la tarjeta y, además: la ventana está activa desde hace `RUN_DELAY` (`approve_enabled`), no se
//!   movió (`window_unmoved`), se ve el final del texto y hay entrada real: un `Click` con `down` Y
//!   `up` dentro del rectángulo, o una `Key` con «Aprobar» enfocado. Un instante raro no aprueba ni
//!   hace pánico.

use std::time::{Duration, Instant};

use dayana_common::dbus_api::{ApprovalWire, KIND_NORMAL};
use dayana_common::sha256::sha256;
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
        activation: click(140, 215),
        approve_rect: RECT,
        approve_focused: false,
        seen_all: true,
        active_since: Some(shown),
        window_unmoved: true,
    }
}

/// Un clic que se pulsa y se suelta en el mismo punto.
fn click(x: i32, y: i32) -> Option<Activation> {
    drag((x, y), (x, y))
}

fn drag(down: (i32, i32), up: (i32, i32)) -> Option<Activation> {
    Some(Activation::Click { down, up })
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
}

#[test]
fn the_decision_carries_the_card_id_and_the_digest_of_the_exact_bytes_shown() {
    let shown = Instant::now();
    let view = view(shown);
    let now = shown + Duration::from_secs(3600);
    let input = ApproveInput {
        active_since: Some(shown),
        ..good(shown)
    };
    let got = view.approve_with(now, &input);
    assert_eq!(got.map(|(id, _)| id), view.card().approve_id);
    assert_eq!(
        got,
        Some((
            9,
            sha256(b"Borrar archivo\0Mover a la papelera: informe.txt")
        ))
    );
}

#[test]
fn a_click_needs_both_the_press_and_the_release_inside_the_button() {
    let shown = Instant::now();
    let view = view(shown);
    let now = shown + RUN_DELAY;
    let with = |activation| ApproveInput {
        activation,
        ..good(shown)
    };
    let (inside, outside) = ((140, 215), (10, 10));
    assert_eq!(
        view.approve_with(now, &with(drag(inside, inside))),
        want(&view)
    );
    // Un arrastre que empieza fuera y acaba dentro, o al revés, no aprueba.
    assert_eq!(view.approve_with(now, &with(drag(outside, inside))), None);
    assert_eq!(view.approve_with(now, &with(drag(inside, outside))), None);
    assert_eq!(view.approve_with(now, &with(drag(outside, outside))), None);
}

#[test]
fn nothing_is_approved_if_the_window_moved() {
    let shown = Instant::now();
    let view = view(shown);
    let now = shown + RUN_DELAY;
    let moved = ApproveInput {
        window_unmoved: false,
        ..good(shown)
    };
    assert_eq!(view.approve_with(now, &moved), None);
    // Tampoco con una tecla y «Aprobar» enfocado.
    let moved_key = ApproveInput {
        activation: Some(Activation::Key),
        approve_focused: true,
        ..moved
    };
    assert_eq!(view.approve_with(now, &moved_key), None);
    // Y con la ventana quieta, la misma entrada sí aprueba.
    assert_eq!(view.approve_with(now, &good(shown)), want(&view));
}

#[test]
fn a_clock_before_the_shown_time_neither_approves_nor_panics() {
    let base = Instant::now();
    let view = view(base + Duration::from_secs(10));
    let input = good(base + Duration::from_secs(10));
    assert_eq!(view.approve_with(base, &input), None);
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
    let Some(long_ago) = shown.checked_sub(Duration::from_secs(60)) else {
        // El reloj de este equipo arrancó hace menos de 60 s: no se puede construir el caso.
        return;
    };
    let input = ApproveInput {
        active_since: Some(long_ago),
        ..good(shown)
    };
    let early = shown + RUN_DELAY - Duration::from_millis(1);
    assert_eq!(view.approve_with(shown, &input), None);
    assert_eq!(
        view.approve_with(shown + Duration::from_millis(1), &input),
        None
    );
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

/// W-06b (tanda C), D9: si el servidor rechaza un `approve` (`Reply { ok: false }`), la aprobación sigue
/// pendiente y la tarjeta se vuelve a mostrar como nueva: el retardo de 1,5 s empieza otra vez, y el
/// *digest* sigue siendo el de lo que se ve.
#[test]
fn a_card_shown_again_restarts_the_delay_and_keeps_the_same_digest() {
    let shown = Instant::now();
    let first = view(shown);
    let again_at = shown + Duration::from_secs(10);
    let again = first.shown_again(again_at);
    // Con la ventana activa desde hace rato (para que solo cuente el retardo de la tarjeta).
    let input = ApproveInput {
        active_since: Some(shown),
        ..good(shown)
    };
    // La primera ya podía aprobar; la repintada, no, hasta que pasen 1,5 s desde `again_at`.
    assert_eq!(first.approve_with(again_at, &input), want(&first));
    assert_eq!(again.approve_with(again_at, &input), None);
    assert_eq!(
        again.approve_with(again_at + RUN_DELAY - Duration::from_millis(1), &input),
        None
    );
    assert_eq!(
        again.approve_with(again_at + RUN_DELAY, &input),
        want(&again)
    );
    assert_eq!(want(&again), want(&first), "es la misma tarjeta");
}
