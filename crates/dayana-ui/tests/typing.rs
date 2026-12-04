//! PN1 (RF-06.1, PN.1): la burbuja «escribiendo» de la Conversación se ve solo mientras Dayana
//! piensa, esto es, con `State = thinking`. CONTRATO en `dayana_ui`:
//! `typing_visible(state: Option<&str>) -> bool`.
#![cfg(target_os = "linux")]

use dayana_ui::typing_visible;

#[test]
fn typing_bubble_shows_only_while_thinking() {
    // Solo `thinking` la muestra.
    assert!(typing_visible(Some("thinking")));
    // El resto de estados reales la ocultan: la aprobación y el habla tapan a `thinking`
    // (`combined` del demonio), y el reposo o la escucha no es «pensando».
    for state in [
        "approval",
        "speaking",
        "idle",
        "listening",
        "muted",
        "paused-locked",
        "deaf",
        "voice-off",
    ] {
        assert!(!typing_visible(Some(state)), "{state}");
    }
    // Un valor desconocido, uno vacío y nada tampoco la muestran.
    assert!(!typing_visible(Some("x")));
    assert!(!typing_visible(Some("")));
    assert!(!typing_visible(None));
}
