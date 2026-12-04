//! W-06b (tanda A), M10 y RF-05: el modelo de una aprobación en pantalla.
//!
//! Contrato: `dayana_win_ui::{ApprovalView, Focus}`.
//! - `ApprovalView::new(wire: &ApprovalWire, shown_at: Instant) -> Option<ApprovalView>`: solo una
//!   tarjeta `Normal` con id da vista; `sudo` y un tipo desconocido dan `None`.
//! - `card(&self) -> &Card`, `initial_focus(&self) -> Focus` (`Focus::Cancel`).
//! - `approve(&self, now: Instant) -> Option<(u64, [u8; 32])>`: `None` antes de `RUN_DELAY` desde
//!   `shown_at`; si no, el id de la tarjeta y `shown_digest(card)`.
//! - `reject(&self) -> u64`: el id que se rechaza, sin esperar.

use std::time::{Duration, Instant};

use dayana_common::dbus_api::{ApprovalWire, KIND_NORMAL, KIND_SUDO};
use dayana_common::sha256::sha256;
use dayana_common::ui_text::{RUN_DELAY, shown_digest};
use dayana_win_ui::{ApprovalView, Focus};

fn wire(kind: &str, id: u64, title: &str, detail: &str) -> ApprovalWire {
    ApprovalWire {
        id,
        kind: kind.to_owned(),
        title: title.to_owned(),
        detail: detail.to_owned(),
        ..ApprovalWire::default()
    }
}

fn normal() -> ApprovalWire {
    wire(
        KIND_NORMAL,
        9,
        "Borrar archivo",
        "Mover a la papelera: informe.txt",
    )
}

#[allow(clippy::expect_used)] // en pruebas, una vista que no sale es un fallo del test
fn view(wire: &ApprovalWire, shown: Instant) -> ApprovalView {
    ApprovalView::new(wire, shown).expect("una aprobación normal debía dar vista")
}

#[test]
fn run_delay_is_a_second_and_a_half() {
    assert_eq!(RUN_DELAY, Duration::from_millis(1500));
}

#[test]
fn focus_starts_on_cancel() {
    let view = view(&normal(), Instant::now());
    assert_eq!(view.initial_focus(), Focus::Cancel);
}

#[test]
fn approve_is_ignored_until_the_delay_has_passed() {
    let shown = Instant::now();
    let view = view(&normal(), shown);
    assert_eq!(view.approve(shown), None);
    assert_eq!(view.approve(shown + Duration::from_millis(1)), None);
    assert_eq!(
        view.approve(shown + RUN_DELAY - Duration::from_millis(1)),
        None
    );
}

#[test]
fn approve_from_the_delay_on_returns_the_id_and_the_digest_of_what_was_shown() {
    let shown = Instant::now();
    let view = view(&normal(), shown);
    let want = (9, shown_digest(view.card()));
    assert_eq!(view.approve(shown + RUN_DELAY), Some(want));
    assert_eq!(view.approve(shown + Duration::from_secs(3600)), Some(want));
    // El id es el de la tarjeta y el digest, el SHA-256 de los bytes exactos que se ven.
    assert_eq!(view.card().approve_id, Some(want.0));
    assert_eq!(
        want.1,
        sha256(b"Borrar archivo\0Mover a la papelera: informe.txt")
    );
}

#[test]
fn approve_with_a_clock_before_the_shown_time_is_ignored_and_does_not_panic() {
    let base = Instant::now();
    let view = view(&normal(), base + Duration::from_secs(10));
    assert_eq!(view.approve(base), None);
}

#[test]
fn reject_never_waits_and_gives_the_id() {
    let shown = Instant::now();
    let view = view(&normal(), shown);
    assert_eq!(view.reject(), 9);
    // Antes de aprobar, y después, rechazar sigue valiendo.
    assert!(view.approve(shown + RUN_DELAY).is_some());
    assert_eq!(view.reject(), 9);
}

#[test]
fn only_a_normal_card_gets_a_view() {
    let shown = Instant::now();
    let wires = [
        // `sudo` se remite a su ventana de administrador.
        wire(KIND_SUDO, 4, "sudo rm -rf /", "x"),
        // Un tipo que esta ventana no conoce no se puede responder.
        wire("otra-cosa", 5, "algo", "y"),
        // Sin pendiente (id 0) no hay tarjeta.
        wire(KIND_NORMAL, 0, "nada", "z"),
    ];
    for wire in &wires {
        assert!(ApprovalView::new(wire, shown).is_none(), "{wire:?}");
    }
}
