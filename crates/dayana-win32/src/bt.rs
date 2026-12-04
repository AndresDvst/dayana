//! Bluetooth con WinRT (W-12b, RF-07): lista los dispositivos emparejados. La aprobación (CC-12.4)
//! la decide `dayana`, no este crate.
//!
//! Conectar y desconectar por nombre **falla cerrado** (`Unsupported`): WinRT no tiene una API para
//! conectar o desconectar un dispositivo ya emparejado (audio, etc.) y no se inventan rodeos.
// STUB de la fase RED: las firmas y los tipos son los definitivos; los cuerpos no hacen nada.

use std::io;

/// Más largo no es el nombre de un dispositivo que alguien diga en voz alta (como en Linux).
pub(crate) const MAX_NAME_CHARS: usize = 64;

/// Un dispositivo emparejado. El nombre es texto ajeno: quien lo muestre tiene que sanearlo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BtDevice {
    pub name: String,
    /// `AA:BB:CC:DD:EE:FF`.
    pub address: String,
    pub connected: bool,
}

/// Frontera: un nombre vacío, con NUL o de más de [`MAX_NAME_CHARS`] caracteres es `InvalidInput`.
pub(crate) fn check_bt_name(_name: &str) -> io::Result<()> {
    Err(io::Error::other("sin implementar"))
}

/// La dirección de 48 bits de WinRT (`BluetoothAddress`) como `AA:BB:CC:DD:EE:FF`, en mayúsculas.
/// `None` si pasa de 48 bits.
pub(crate) fn format_bt_address(_address: u64) -> Option<String> {
    None
}

/// El único dispositivo con ese nombre, sin distinguir mayúsculas y exacto (no por trozos), como
/// en Linux. Ninguno es `NotFound`; varios, `InvalidInput` (ambiguo).
pub(crate) fn find_device<'a>(_devices: &'a [BtDevice], _name: &str) -> io::Result<&'a BtDevice> {
    Err(io::Error::other("sin implementar"))
}

/// Dispositivos emparejados (solo lectura). Sin adaptador es `Ok` vacío.
pub fn bt_devices() -> io::Result<Vec<BtDevice>> {
    Err(io::Error::other("sin implementar"))
}

/// Falla siempre cerrado: `InvalidInput` si el nombre no es válido y, si lo es, `Unsupported`, sin
/// buscar ni tocar nada.
pub fn bt_connect(_name: &str) -> io::Result<()> {
    Err(io::Error::other("sin implementar"))
}

/// Igual que [`bt_connect`].
pub fn bt_disconnect(_name: &str) -> io::Result<()> {
    Err(io::Error::other("sin implementar"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(name: &str, address: &str) -> BtDevice {
        BtDevice {
            name: name.to_owned(),
            address: address.to_owned(),
            connected: false,
        }
    }

    #[test]
    fn check_bt_name_table() {
        for ok in [
            "a",
            "Auriculares",
            "Sony WH-1000XM5",
            "Ratón ñ",
            &"x".repeat(64),
        ] {
            check_bt_name(ok).unwrap_or_else(|e| panic!("{ok:?} debía valer: {e}"));
        }
        for bad in ["", "a\0b", &"x".repeat(65), &"日".repeat(65)] {
            let e = check_bt_name(bad).expect_err("debía fallar");
            assert_eq!(e.kind(), io::ErrorKind::InvalidInput, "{bad:?}");
        }
        // Se cuentan caracteres, no bytes: 64 de 3 bytes valen.
        check_bt_name(&"日".repeat(64)).expect("64 caracteres");
    }

    #[test]
    fn format_bt_address_table() {
        for (raw, want) in [
            (0xAABB_CCDD_EEFF, Some("AA:BB:CC:DD:EE:FF")),
            (0x0001_0203_0405, Some("00:01:02:03:04:05")),
            (0, Some("00:00:00:00:00:00")),
            (0xFFFF_FFFF_FFFF, Some("FF:FF:FF:FF:FF:FF")),
            (0x1_0000_0000_0000, None),
            (u64::MAX, None),
        ] {
            assert_eq!(format_bt_address(raw).as_deref(), want, "{raw:#x}");
        }
    }

    #[test]
    fn find_device_table() {
        let list = [
            dev("Auriculares", "00:00:00:00:00:01"),
            dev("Ratón", "00:00:00:00:00:02"),
            dev("Teclado", "00:00:00:00:00:03"),
            dev("teclado", "00:00:00:00:00:04"),
        ];
        // Sin distinguir mayúsculas, también con acentos.
        assert_eq!(
            find_device(&list, "AURICULARES").expect("uno").address,
            "00:00:00:00:00:01"
        );
        assert_eq!(
            find_device(&list, "RATÓN").expect("uno").address,
            "00:00:00:00:00:02"
        );
        // Exacto, no por trozos.
        let e = find_device(&list, "Auricular").expect_err("no es exacto");
        assert_eq!(e.kind(), io::ErrorKind::NotFound);
        let e = find_device(&[], "x").expect_err("lista vacía");
        assert_eq!(e.kind(), io::ErrorKind::NotFound);
        // Dos con el mismo nombre: ambiguo, no se elige uno.
        let e = find_device(&list, "Teclado").expect_err("ambiguo");
        assert_eq!(e.kind(), io::ErrorKind::InvalidInput);
    }

    // Son seguras de llamar con cualquier nombre: fallan cerrado y no tocan nada.
    #[test]
    fn bt_connect_and_disconnect_fail_closed() {
        for f in [bt_connect, bt_disconnect] {
            for bad in ["", "a\0b", &"x".repeat(65)] {
                let e = f(bad).expect_err("nombre no válido");
                assert_eq!(e.kind(), io::ErrorKind::InvalidInput, "{bad:?}");
            }
            let e = f("Auriculares").expect_err("sin API en WinRT");
            assert_eq!(e.kind(), io::ErrorKind::Unsupported);
        }
    }

    // Las lecturas no entran en pánico en ningún equipo (con o sin servicio WLAN, radios o Bluetooth).
    #[test]
    fn read_only_calls_do_not_panic_on_any_host() {
        assert!(std::panic::catch_unwind(crate::wifi_list).is_ok());
        assert!(std::panic::catch_unwind(bt_devices).is_ok());
        assert!(std::panic::catch_unwind(|| crate::radio_state(crate::RadioKind::Wifi)).is_ok());
        assert!(
            std::panic::catch_unwind(|| crate::radio_state(crate::RadioKind::Bluetooth)).is_ok()
        );
    }

    #[test]
    #[ignore = "Wine no tiene Bluetooth ni `Devices.Enumeration` real (bt_devices da Err); se comprueba en el PC"]
    fn bt_devices_reads_real_devices() {
        let devices = bt_devices().expect("bt_devices");
        for d in &devices {
            let parts: Vec<&str> = d.address.split(':').collect();
            assert_eq!(parts.len(), 6, "{d:?}");
            assert!(
                parts
                    .iter()
                    .all(|p| p.len() == 2 && p.bytes().all(|b| b.is_ascii_hexdigit())),
                "{d:?}"
            );
        }
        eprintln!("{} emparejados", devices.len());
    }
}
