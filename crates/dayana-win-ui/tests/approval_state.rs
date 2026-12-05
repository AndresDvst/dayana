//! W-10a, tanda C1 (#43, RF-05.4, RF-05.5, RF-05.11): la parte pura de las aprobaciones de la isla
//! y de la ventana, sin Windows ni Slint. Contrato ( `dayana_win_ui` ):
//! - `ApprovalState`: la misma tarjeta repetida se ignora (no reinicia); un `Reply` con error de un
//!   `approve` la vuelve a mostrar; sin aprobación se oculta.
//! - `island_approval`: `Buttons` (normal, detalle no vacío y ≤ 16 KiB), `SeeInWindow` (normal con
//!   detalle vacío o > 16 KiB, o tipo desconocido), `SudoNotice` (sin botones) o nada. El texto y el
//!   digest salen del MISMO `approval_card` que la ventana.

use dayana_common::dbus_api::{ApprovalWire, KIND_NORMAL, KIND_SUDO};
use dayana_common::ui_text::{approval_card, shown_digest};
use dayana_win_ui::{ApprovalAction, ApprovalState, IslandApproval, island_approval};

fn wire(id: u64, kind: &str, detail: &str) -> ApprovalWire {
    ApprovalWire {
        id,
        kind: kind.to_owned(),
        title: "Borrar archivo".to_owned(),
        detail: detail.to_owned(),
        expires_at: 0,
        voice_ok: true,
    }
}

fn normal(id: u64, detail: &str) -> ApprovalWire {
    wire(id, KIND_NORMAL, detail)
}

// ---- la decisión de la isla ----

#[test]
fn a_normal_with_short_detail_shows_buttons() {
    let wire = normal(7, "Se va a borrar /tmp/x");
    let Some(IslandApproval::Buttons(card)) = island_approval(&wire) else {
        panic!("una normal con detalle corto debe dar botones");
    };
    assert_eq!(card.approve_id, Some(7), "con botones lleva su id");
}

/// El límite exacto: 16384 bytes caben con botones; 16385 no, y pasa a «ver en la ventana».
#[test]
fn the_detail_limit_is_exactly_sixteen_kibibytes() {
    let fits = normal(1, &"a".repeat(16384));
    assert!(matches!(
        island_approval(&fits),
        Some(IslandApproval::Buttons(_))
    ));
    let over = normal(2, &"a".repeat(16385));
    let Some(IslandApproval::SeeInWindow(card)) = island_approval(&over) else {
        panic!("16385 bytes debe pasar a ver en la ventana");
    };
    assert_eq!(card.approve_id, None, "sin botones va sin id");
}

#[test]
fn a_normal_with_empty_detail_sees_in_window() {
    let wire = normal(3, "");
    assert!(matches!(
        island_approval(&wire),
        Some(IslandApproval::SeeInWindow(_))
    ));
}

/// Un `sudo` nunca lleva botones, ni aunque su detalle sea corto.
#[test]
fn a_sudo_never_has_buttons() {
    let wire = wire(4, KIND_SUDO, "corto");
    let Some(IslandApproval::SudoNotice(card)) = island_approval(&wire) else {
        panic!("un sudo debe dar SudoNotice");
    };
    assert_eq!(card.approve_id, None, "sudo nunca lleva id");
}

/// Un tipo desconocido nunca lleva botones.
#[test]
fn an_unknown_kind_never_has_buttons() {
    let wire = wire(5, "loquesea", "corto");
    let Some(IslandApproval::SeeInWindow(card)) = island_approval(&wire) else {
        panic!("un tipo desconocido debe dar SeeInWindow");
    };
    assert_eq!(card.approve_id, None, "desconocido nunca lleva id");
}

/// «Cancelar» solo donde la ventana también deja rechazar, y «Ver en la ventana» solo donde allí hay
/// algo que contestar (W-10a C4): sudo y los tipos desconocidos, sin ningún botón.
#[test]
fn the_buttons_without_approve_depend_on_the_case() {
    let long = "a".repeat(16385);
    for (wire, reject, open) in [
        (normal(1, "corto"), Some(1), false),
        (normal(2, ""), Some(2), true),
        (normal(3, &long), Some(3), true),
        (wire(4, KIND_SUDO, "corto"), None, false),
        (wire(5, "loquesea", "corto"), None, false),
    ] {
        let (IslandApproval::Buttons(card)
        | IslandApproval::SeeInWindow(card)
        | IslandApproval::SudoNotice(card)) =
            island_approval(&wire).unwrap_or_else(|| panic!("hay tarjeta: {}", wire.id));
        assert_eq!(
            (card.reject_id, card.open_window),
            (reject, open),
            "{}",
            wire.id
        );
    }
}

/// Sin pendiente (id 0) no hay nada que enseñar.
#[test]
fn no_pending_approval_shows_nothing() {
    assert_eq!(island_approval(&normal(0, "algo")), None);
}

/// El texto y el digest de la isla son los MISMOS que los de la ventana.
#[test]
fn the_text_and_digest_match_the_window() {
    let wire = normal(7, "Se va a borrar /tmp/x");
    let window = approval_card(&wire).unwrap_or_else(|| panic!("la ventana tiene tarjeta"));
    let Some(IslandApproval::Buttons(card)) = island_approval(&wire) else {
        panic!("botones");
    };
    assert_eq!(card.title, window.title);
    assert_eq!(card.text, window.text);
    assert_eq!(card.digest, shown_digest(&window));
}

// ---- el estado de las aprobaciones ----

fn showable(_wire: &ApprovalWire) -> bool {
    true
}

#[test]
fn a_new_approval_is_shown_and_the_same_one_is_ignored() {
    let mut state = ApprovalState::new();
    let wire = normal(1, "detalle");
    assert_eq!(
        state.on_approval(Some(wire.clone()), showable),
        ApprovalAction::Show(wire.clone())
    );
    assert_eq!(
        state.on_approval(Some(wire.clone()), showable),
        ApprovalAction::Ignore
    );
    assert_eq!(state.current().map(|w| w.id), Some(1));
}

/// Una tarjeta distinta sustituye a la anterior.
#[test]
fn a_different_approval_replaces_the_previous() {
    let mut state = ApprovalState::new();
    let a = normal(1, "a");
    let b = normal(2, "b");
    assert_eq!(
        state.on_approval(Some(a), showable),
        ApprovalAction::Show(normal(1, "a"))
    );
    assert_eq!(
        state.on_approval(Some(b), showable),
        ApprovalAction::Show(normal(2, "b"))
    );
    assert_eq!(state.current().map(|w| w.id), Some(2));
}

/// `None` oculta lo que hubiera.
#[test]
fn none_hides_the_current_one() {
    let mut state = ApprovalState::new();
    let _ = state.on_approval(Some(normal(1, "a")), showable);
    assert_eq!(state.on_approval(None, showable), ApprovalAction::Hide);
    assert_eq!(state.current().map(|w| w.id), None);
}

/// Una tarjeta que la ventana no puede pintar se oculta y se olvida (falla cerrado).
#[test]
fn an_unshowable_approval_hides() {
    let mut state = ApprovalState::new();
    assert_eq!(
        state.on_approval(Some(normal(1, "a")), |_| false),
        ApprovalAction::Hide
    );
    assert_eq!(state.current().map(|w| w.id), None);
}

/// Un `approve` rechazado por el servidor vuelve a mostrar su tarjeta con el error.
#[test]
fn a_rejected_approve_shows_the_approval_again() {
    let mut state = ApprovalState::new();
    let _ = state.on_approval(Some(normal(1, "a")), showable);
    state.note_approve_sent(10, 1);
    assert_eq!(
        state.on_reply(10, false, Some("nope".to_owned())),
        ApprovalAction::ShowAgain(normal(1, "a"), "nope".to_owned())
    );
    assert_eq!(state.current().map(|w| w.id), Some(1));
}

/// El error llega tarde: la aprobación ya se resolvió y no reaparece.
#[test]
fn a_late_error_does_not_resurrect_a_resolved_approval() {
    let mut state = ApprovalState::new();
    let _ = state.on_approval(Some(normal(1, "a")), showable);
    state.note_approve_sent(10, 1);
    assert_eq!(state.on_approval(None, showable), ApprovalAction::Hide);
    assert_eq!(
        state.on_reply(10, false, Some("nope".to_owned())),
        ApprovalAction::Error("nope".to_owned())
    );
    assert_eq!(state.current(), None);
}

/// El error llega tarde: una tarjeta más nueva no queda tapada por la anterior.
#[test]
fn a_late_error_does_not_cover_a_newer_approval() {
    let mut state = ApprovalState::new();
    let _ = state.on_approval(Some(normal(1, "a")), showable);
    state.note_approve_sent(10, 1);
    let _ = state.on_approval(Some(normal(2, "b")), showable);
    assert_eq!(
        state.on_reply(10, false, Some("nope".to_owned())),
        ApprovalAction::Error("nope".to_owned())
    );
    assert_eq!(state.current(), Some(&normal(2, "b")));
}

/// El mismo id con otro detalle es otra tarjeta: se muestra, y el error de la vieja no la pisa.
#[test]
fn the_same_id_with_another_detail_is_a_new_card() {
    let mut state = ApprovalState::new();
    let _ = state.on_approval(Some(normal(1, "a")), showable);
    state.note_approve_sent(10, 1);
    assert_eq!(
        state.on_approval(Some(normal(1, "otro")), showable),
        ApprovalAction::Show(normal(1, "otro"))
    );
    assert_eq!(
        state.on_reply(10, false, Some("nope".to_owned())),
        ApprovalAction::Error("nope".to_owned())
    );
    assert_eq!(state.current(), Some(&normal(1, "otro")));
}

/// Un `Reply` `ok` no vuelve a mostrar nada.
#[test]
fn an_accepted_approve_does_not_resurface() {
    let mut state = ApprovalState::new();
    let _ = state.on_approval(Some(normal(1, "a")), showable);
    state.note_approve_sent(10, 1);
    assert_eq!(state.on_reply(10, true, None), ApprovalAction::Ignore);
}

/// Un `Reply` con error sin `approve` reconocido da el error suelto (p. ej. un `send_text` rechazado).
#[test]
fn an_unrelated_error_reply_gives_a_loose_error() {
    let mut state = ApprovalState::new();
    let _ = state.on_approval(Some(normal(1, "a")), showable);
    assert_eq!(
        state.on_reply(99, false, Some("x".to_owned())),
        ApprovalAction::Error("x".to_owned())
    );
}

/// Sin texto de error, el mensaje por defecto.
#[test]
fn an_unrelated_error_reply_without_text_uses_the_default() {
    let mut state = ApprovalState::new();
    assert_eq!(
        state.on_reply(99, false, None),
        ApprovalAction::Error("Dayana no aceptó la petición.".to_owned())
    );
}

/// `clear` olvida la aprobación actual (la ventana se cierra o el enlace falla).
#[test]
fn clear_forgets_the_current_approval() {
    let mut state = ApprovalState::new();
    let _ = state.on_approval(Some(normal(1, "a")), showable);
    state.clear();
    assert_eq!(state.current().map(|w| w.id), None);
}
