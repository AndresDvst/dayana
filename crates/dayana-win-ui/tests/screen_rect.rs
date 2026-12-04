//! W-06b (tanda B2-ui, lógica pura), RF-05, M10, ADR-64 y O-1.
//!
//! Contrato:
//! - `Activation::from_click(Option<((i32, i32), (i32, i32))>) -> Activation`: `Some((down, up))` es
//!   `Click { down, up }` (clic real) y `None` es `Key` (tecla real).
//! - `ScreenRect::from_logical(origin, pos, size, scale) -> Option<ScreenRect>`: pasa la geometría del
//!   botón de Slint (píxeles lógicos del área cliente) a píxeles físicos de pantalla. Es conservadora:
//!   solo cuentan los píxeles que caen del todo dentro (`ceil` a izquierda/arriba, `floor` a
//!   derecha/abajo). `None` si algo no es finito, si `scale <= 0`, si queda vacío o si desborda `i32`.
//!   Nunca hace pánico.
//!
//! Los valores esperados están calculados a mano y elegidos exactos en `f32`.

use std::time::Instant;

use dayana_common::dbus_api::{ApprovalWire, KIND_NORMAL};
use dayana_common::ui_text::{RUN_DELAY, shown_digest};
use dayana_win_ui::{Activation, ApprovalView, ApproveInput, ScreenRect};

fn rect(left: i32, top: i32, right: i32, bottom: i32) -> Option<ScreenRect> {
    Some(ScreenRect {
        left,
        top,
        right,
        bottom,
    })
}

#[test]
fn from_click_some_is_a_click_and_none_is_a_key() {
    assert_eq!(
        Activation::from_click(Some(((140, 215), (141, 216)))),
        Activation::Click {
            down: (140, 215),
            up: (141, 216)
        }
    );
    assert_eq!(
        Activation::from_click(Some(((-30, -5), (-31, -6)))),
        Activation::Click {
            down: (-30, -5),
            up: (-31, -6)
        }
    );
    assert_eq!(Activation::from_click(None), Activation::Key);
}

#[test]
fn scale_1_keeps_the_logical_pixels() {
    assert_eq!(
        ScreenRect::from_logical((0, 0), (10.0, 20.0), (80.0, 30.0), 1.0),
        rect(10, 20, 90, 50)
    );
    // El origen solo desplaza.
    assert_eq!(
        ScreenRect::from_logical((100, 200), (10.0, 20.0), (80.0, 30.0), 1.0),
        rect(110, 220, 190, 250)
    );
}

#[test]
fn scale_1_25_rounds_inwards() {
    // pos·1,25 = (12,5; 25), fin·1,25 = (112,5; 62,5): ceil 13 y 25, floor 112 y 62.
    assert_eq!(
        ScreenRect::from_logical((100, 200), (10.0, 20.0), (80.0, 30.0), 1.25),
        rect(113, 225, 212, 262)
    );
}

#[test]
fn scale_1_5_is_exact_when_it_divides() {
    // pos·1,5 = (15; 30), fin·1,5 = (135; 75): sin redondeo.
    assert_eq!(
        ScreenRect::from_logical((0, 0), (10.0, 20.0), (80.0, 30.0), 1.5),
        rect(15, 30, 135, 75)
    );
}

#[test]
fn scale_2_with_fractional_position() {
    // pos·2 = (21; 40,5), fin·2 = (181; 100,5): ceil 21 y 41, floor 181 y 100; origen (50, 60).
    assert_eq!(
        ScreenRect::from_logical((50, 60), (10.5, 20.25), (80.0, 30.0), 2.0),
        rect(71, 101, 231, 160)
    );
}

#[test]
fn fractional_edges_shrink_the_rect_on_every_side() {
    // Con escala 1: [10,5; 20,5) → píxeles 11..20, y [20,5; 30,5) → 21..30.
    assert_eq!(
        ScreenRect::from_logical((0, 0), (10.5, 20.5), (10.0, 10.0), 1.0),
        rect(11, 21, 20, 30)
    );
}

#[test]
fn a_negative_origin_works_for_a_monitor_left_of_the_primary() {
    // Mismos números que en escala 1,25: (13, 25, 112, 62) más el origen (-1920, -100).
    assert_eq!(
        ScreenRect::from_logical((-1920, -100), (10.0, 20.0), (80.0, 30.0), 1.25),
        rect(-1907, -75, -1808, -38)
    );
}

#[test]
fn a_start_that_does_not_end_in_a_half_rounds_up_and_the_end_down() {
    // pos·1 = (10,25; 20,25), fin = (10,25 + 80; 20,25 + 30): ceil 11 y 21, floor 90 y 50.
    assert_eq!(
        ScreenRect::from_logical((0, 0), (10.25, 20.25), (80.0, 30.0), 1.0),
        rect(11, 21, 90, 50)
    );
}

#[test]
fn a_very_negative_start_with_the_end_in_range_gives_none() {
    // El final queda en rango (en f32, -3.0e9 + (3.0e9 + 100) ≈ 0), pero el inicio (-3.0e9) no: sin la
    // comprobación de rango del inicio saldría un rectángulo enorme.
    assert_eq!(
        ScreenRect::from_logical((0, 0), (-3.0e9, 0.0), (3.0e9 + 100.0, 10.0), 1.0),
        None
    );
}

#[test]
fn the_exact_i32_edge_in_the_start_gives_none() {
    // 2147483648.0 (2^31) es exactamente f32 y no cabe en i32.
    assert_eq!(
        ScreenRect::from_logical((0, 0), (2_147_483_648.0, 0.0), (10.0, 10.0), 1.0),
        None
    );
}

#[test]
fn values_that_are_not_finite_give_none() {
    let ok = ((10.0, 20.0), (80.0, 30.0));
    let (pos, size) = ok;
    let o = (0, 0);
    assert_eq!(
        ScreenRect::from_logical(o, (f32::NAN, 20.0), size, 1.0),
        None
    );
    assert_eq!(
        ScreenRect::from_logical(o, (10.0, f32::NAN), size, 1.0),
        None
    );
    assert_eq!(
        ScreenRect::from_logical(o, (f32::INFINITY, 20.0), size, 1.0),
        None
    );
    assert_eq!(
        ScreenRect::from_logical(o, (f32::NEG_INFINITY, 20.0), size, 1.0),
        None
    );
    assert_eq!(
        ScreenRect::from_logical(o, pos, (f32::NAN, 30.0), 1.0),
        None
    );
    assert_eq!(
        ScreenRect::from_logical(o, pos, (80.0, f32::INFINITY), 1.0),
        None
    );
    assert_eq!(ScreenRect::from_logical(o, pos, size, f32::NAN), None);
    assert_eq!(ScreenRect::from_logical(o, pos, size, f32::INFINITY), None);
}

#[test]
fn a_scale_of_zero_or_less_gives_none() {
    let (o, pos, size) = ((0, 0), (10.0, 20.0), (80.0, 30.0));
    assert_eq!(ScreenRect::from_logical(o, pos, size, 0.0), None);
    assert_eq!(ScreenRect::from_logical(o, pos, size, -0.0), None);
    assert_eq!(ScreenRect::from_logical(o, pos, size, -1.0), None);
    assert_eq!(ScreenRect::from_logical(o, pos, size, -1.25), None);
}

#[test]
fn an_empty_or_inverted_rect_gives_none() {
    let (o, pos) = ((0, 0), (10.0, 20.0));
    assert_eq!(ScreenRect::from_logical(o, pos, (0.0, 30.0), 1.0), None);
    assert_eq!(ScreenRect::from_logical(o, pos, (80.0, 0.0), 1.0), None);
    assert_eq!(ScreenRect::from_logical(o, pos, (-5.0, 30.0), 1.0), None);
    assert_eq!(ScreenRect::from_logical(o, pos, (80.0, -5.0), 1.0), None);
    // Ningún píxel cae del todo dentro: [10,2; 10,7) no contiene ningún píxel entero completo.
    assert_eq!(
        ScreenRect::from_logical(o, (10.25, 20.0), (0.5, 30.0), 1.0),
        None
    );
    // Un solo píxel exacto sí cuenta: [10; 11) × [20; 21).
    assert_eq!(
        ScreenRect::from_logical(o, pos, (1.0, 1.0), 1.0),
        rect(10, 20, 11, 21)
    );
}

#[test]
fn values_that_overflow_i32_give_none_and_never_panic() {
    let (pos, size) = ((10.0, 20.0), (80.0, 30.0));
    // La posición ya no cabe en i32.
    assert_eq!(
        ScreenRect::from_logical((0, 0), (3.0e9, 20.0), size, 1.0),
        None
    );
    assert_eq!(
        ScreenRect::from_logical((0, 0), (10.0, -3.0e9), (1.0e10, 30.0), 1.0),
        None
    );
    // El tamaño hace que el borde derecho no quepa.
    assert_eq!(
        ScreenRect::from_logical((0, 0), pos, (3.0e9, 30.0), 1.0),
        None
    );
    // La escala lo desborda.
    assert_eq!(ScreenRect::from_logical((0, 0), pos, size, 1.0e9), None);
    // Sale infinito dentro del cálculo en f32.
    assert_eq!(
        ScreenRect::from_logical((0, 0), (3.0e38, 0.0), (3.0e38, 30.0), 10.0),
        None
    );
    // El origen más la posición desborda al sumar.
    assert_eq!(
        ScreenRect::from_logical((i32::MAX, 0), pos, size, 1.0),
        None
    );
    assert_eq!(
        ScreenRect::from_logical((0, i32::MAX - 10), pos, size, 1.0),
        None
    );
    assert_eq!(
        ScreenRect::from_logical((i32::MIN, 0), (-10.0, 20.0), (5.0, 30.0), 1.0),
        None
    );
}

// --- Integración con `approve_with`: el borde exterior redondeado no aprueba. ---

#[allow(clippy::expect_used)] // en pruebas, una vista que no sale es un fallo del test
fn view(shown: Instant) -> ApprovalView {
    let wire = ApprovalWire {
        id: 9,
        kind: KIND_NORMAL.to_owned(),
        title: "Borrar archivo".to_owned(),
        detail: "Mover a la papelera: informe.txt".to_owned(),
        ..ApprovalWire::default()
    };
    ApprovalView::new(&wire, shown).expect("una aprobación normal debía dar vista")
}

#[test]
fn a_click_on_the_half_outside_edge_pixel_does_not_approve_but_the_center_does() {
    let shown = Instant::now();
    let view = view(shown);
    let now = shown + RUN_DELAY;
    // Con 1,25 el botón real mide [112,5; 212,5) × [225; 262,5) en pantalla: el rectángulo
    // conservador es [113, 212) × [225, 262); los píxeles 112 y 212 quedan medio fuera.
    let approve_rect = ScreenRect::from_logical((100, 200), (10.0, 20.0), (80.0, 30.0), 1.25);
    assert_eq!(approve_rect, rect(113, 225, 212, 262));
    let Some(approve_rect) = approve_rect else {
        return;
    };
    let at = |x, y| ApproveInput {
        activation: Some(Activation::from_click(Some(((x, y), (x, y))))),
        approve_rect,
        approve_focused: false,
        seen_all: true,
        active_since: Some(shown),
        window_unmoved: true,
    };
    let want = Some((9, shown_digest(view.card())));
    // Centro: aprueba.
    assert_eq!(view.approve_with(now, &at(163, 243)), want);
    // Primer y último píxel completamente dentro: aprueban.
    assert_eq!(view.approve_with(now, &at(113, 225)), want);
    assert_eq!(view.approve_with(now, &at(211, 261)), want);
    // Píxeles medio fuera en cada borde: no aprueban.
    assert_eq!(view.approve_with(now, &at(112, 243)), None);
    assert_eq!(view.approve_with(now, &at(212, 243)), None);
    assert_eq!(view.approve_with(now, &at(163, 224)), None);
    assert_eq!(view.approve_with(now, &at(163, 262)), None);
}
