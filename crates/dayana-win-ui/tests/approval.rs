//! W-06b (tanda A), M10 y RF-05: el modelo de una aprobación en pantalla.
//!
//! Contrato: `dayana_win_ui::{ApprovalView, Focus}`.
//! - `ApprovalView::new(wire: &ApprovalWire, shown_at: Instant) -> Option<ApprovalView>`: solo una
//!   tarjeta `Normal` con id da vista; `sudo` y un tipo desconocido dan `None`.
//! - `card(&self) -> &Card`, `initial_focus(&self) -> Focus` (`Focus::Cancel`).
//! - `approve` ya no es pública: se aprueba solo con `approve_with` (`tests/approve_with.rs`), que
//!   exige entrada real. Allí se prueban el retardo, el id y el *digest*.
//! - `reject(&self) -> u64`: el id que se rechaza, sin esperar.

use std::num::NonZeroU64;
use std::time::{Duration, Instant};

use dayana_common::dbus_api::{ApprovalWire, KIND_NORMAL, KIND_SUDO};
use dayana_common::ui_text::{CardKind, RUN_DELAY, shown_digest, sudo_card};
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
fn reject_never_waits_and_gives_the_id() {
    // Recién pintada la tarjeta, sin esperar nada, rechazar ya vale.
    let view = view(&normal(), Instant::now());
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

#[allow(clippy::expect_used)] // en pruebas, un id inválido es un error del test
fn own(id: u64) -> NonZeroU64 {
    NonZeroU64::new(id).expect("id")
}

/// W-08a, RF-05, ADR-66: la ventana `--sudo <id>` solo da vista a la petición de `sudo` de SU id, con
/// el detalle entero a la vista y el mismo *digest* que comprueba el demonio.
#[test]
fn the_sudo_window_only_shows_its_own_sudo_request() {
    let shown = Instant::now();
    let mine = wire(
        KIND_SUDO,
        4,
        "Ejecutar un comando",
        "Programa: reg.exe\nParámetros exactos: x",
    );
    let view = ApprovalView::sudo(&mine, own(4), shown).expect("la suya");
    assert_eq!(view.reject(), 4);
    assert_eq!(view.initial_focus(), Focus::Cancel);
    let card = view.card();
    assert_eq!(card.kind, CardKind::Sudo);
    assert_eq!(card.text, mine.detail);
    assert_eq!(
        sudo_card(&mine).map(|c| shown_digest(&c)),
        Some(shown_digest(card))
    );
    for other in [
        wire(KIND_SUDO, 5, "t", "x"),
        wire(KIND_NORMAL, 4, "t", "x"),
        wire(KIND_SUDO, 4, "t", ""),
    ] {
        assert!(
            ApprovalView::sudo(&other, own(4), shown).is_none(),
            "{other:?}"
        );
    }
}
