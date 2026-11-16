//! MB-17e-u (RF-06.1, RF-08.4): «Con voz» solo se ofrece si la voz puede oír/hablar.
//! CONTRATO en `dayana_ui`: aloud_visible(state: Option<WireState>) -> bool

use dayana_common::dbus_api::WireState::*;
use dayana_ui::aloud_visible;

#[test]
fn aloud_is_hidden_when_voice_is_off_or_unknown() {
    assert!(!aloud_visible(None));
    assert!(!aloud_visible(Some(VoiceOff)));
}

#[test]
fn aloud_is_offered_while_the_voice_works() {
    for s in [Idle, Listening, Thinking, Approval, Speaking, Muted] {
        assert!(aloud_visible(Some(s)), "{s:?}");
    }
}
