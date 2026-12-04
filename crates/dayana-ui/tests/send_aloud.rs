//! MB-17e-u (RF-06.1, RF-08.4): «Con voz» solo se ofrece si la voz puede oír/hablar.
//! CONTRATO en `dayana_ui`: aloud_visible(state: Option<WireState>) -> bool
#![cfg(target_os = "linux")]

use dayana_common::dbus_api::WireState::{self, *};
use dayana_ui::aloud_visible;

#[test]
fn aloud_is_hidden_when_voice_is_off_or_unknown() {
    assert!(!aloud_visible(None));
    assert!(!aloud_visible(Some(VoiceOff)));
}

#[test]
fn aloud_is_offered_in_every_state_except_voice_off() {
    // Recorre todas las variantes: si se añade una, la prueba la cubre sola.
    for s in WireState::ALL {
        assert_eq!(aloud_visible(Some(s)), s != VoiceOff, "{s:?}");
    }
}
