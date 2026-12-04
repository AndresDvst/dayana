//! Radios con WinRT `Windows.Devices.Radios` (W-12b, RF-07): encender, apagar y leer el Wi-Fi o el
//! Bluetooth. La aprobación (CC-12.4) la decide `dayana`, no este crate.
// STUB de la fase RED: las firmas y los tipos son los definitivos; los cuerpos no hacen nada.

use std::io;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RadioKind {
    Wifi,
    Bluetooth,
}

/// Si `winrt` (un `RadioKind` de WinRT: Other 0, WiFi 1, MobileBroadband 2, Bluetooth 3, FM 4) es
/// de la clase pedida.
pub(crate) fn matches_kind(_kind: RadioKind, _winrt: i32) -> bool {
    false
}

/// Un `RadioState` de WinRT (Unknown 0, On 1, Off 2, Disabled 3) como encendida o no. `Disabled`
/// (apagada por el sistema o un interruptor físico) es apagada. `Unknown` y lo que no existe son
/// `InvalidData`: sin saberlo, no se dice ni «encendida» ni «apagada».
pub(crate) fn radio_on(_state: i32) -> io::Result<bool> {
    Err(io::Error::other("sin implementar"))
}

/// Si la radio está encendida (solo lectura). Sin radio de esa clase, `NotFound`.
pub fn radio_state(_kind: RadioKind) -> io::Result<bool> {
    Err(io::Error::other("sin implementar"))
}

/// Enciende o apaga la radio. `Err` si el sistema no da acceso (`RequestAccessAsync`) o no cambió.
pub fn radio_set(_kind: RadioKind, _on: bool) -> io::Result<()> {
    Err(io::Error::other("sin implementar"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_kind_table() {
        use RadioKind::{Bluetooth, Wifi};
        for (kind, winrt, want) in [
            (Wifi, 1, true),
            (Bluetooth, 3, true),
            (Wifi, 3, false),
            (Bluetooth, 1, false),
            (Wifi, 0, false),
            (Wifi, 2, false),
            (Wifi, 4, false),
            (Bluetooth, 0, false),
            (Bluetooth, -1, false),
            (Bluetooth, i32::MAX, false),
        ] {
            assert_eq!(matches_kind(kind, winrt), want, "{kind:?} con {winrt}");
        }
    }

    #[test]
    fn radio_on_table() {
        for (state, want) in [(1, true), (2, false), (3, false)] {
            assert_eq!(
                radio_on(state).expect("estado conocido"),
                want,
                "estado {state}"
            );
        }
        for state in [0, 4, -1, i32::MAX] {
            let e = radio_on(state).expect_err("estado desconocido");
            assert_eq!(e.kind(), io::ErrorKind::InvalidData, "estado {state}");
        }
    }

    // Nunca se prueba `radio_set`: cambiaría el estado real (apagar el Wi-Fi corta la conexión).
    #[test]
    #[ignore = "Wine no tiene `Windows.Devices.Radios` (radio_state da Err); se comprueba en el PC"]
    fn radio_state_reads_real_radios() {
        for kind in [RadioKind::Wifi, RadioKind::Bluetooth] {
            match radio_state(kind) {
                Ok(on) => eprintln!("{kind:?}: {on}"),
                // Un PC sin esa radio no es un fallo.
                Err(e) => assert_eq!(e.kind(), io::ErrorKind::NotFound, "{kind:?}: {e}"),
            }
        }
    }
}
