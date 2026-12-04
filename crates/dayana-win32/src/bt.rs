//! Bluetooth con WinRT (W-12b, RF-07): lista los dispositivos emparejados. La aprobación (CC-12.4)
//! la decide `dayana`, no este crate.
//!
//! Conectar y desconectar por nombre **falla cerrado** (`Unsupported`): WinRT no tiene una API para
//! conectar o desconectar un dispositivo ya emparejado (audio, etc.) y no se inventan rodeos.

use std::io;
use std::mem::size_of;

use windows_sys::Win32::Devices::Bluetooth::{
    BLUETOOTH_DEVICE_INFO, BLUETOOTH_DEVICE_SEARCH_PARAMS, BluetoothFindDeviceClose,
    BluetoothFindFirstDevice, BluetoothFindNextDevice, HBLUETOOTH_DEVICE_FIND,
};
use windows_sys::Win32::Foundation::ERROR_NO_MORE_ITEMS;

use crate::last_error;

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
pub(crate) fn check_bt_name(name: &str) -> io::Result<()> {
    if name.is_empty() || name.contains('\0') || name.chars().count() > MAX_NAME_CHARS {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "el nombre del dispositivo está vacío, tiene un NUL o pasa de 64 caracteres",
        ));
    }
    Ok(())
}

/// La dirección de 48 bits de WinRT (`BluetoothAddress`) como `AA:BB:CC:DD:EE:FF`, en mayúsculas.
/// `None` si pasa de 48 bits.
pub(crate) fn format_bt_address(address: u64) -> Option<String> {
    if address >> 48 != 0 {
        return None;
    }
    let b = address.to_be_bytes();
    Some(format!(
        "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
        b[2], b[3], b[4], b[5], b[6], b[7]
    ))
}

/// Cierra la búsqueda con `Drop`.
struct Find(HBLUETOOTH_DEVICE_FIND);

impl Drop for Find {
    fn drop(&mut self) {
        // SAFETY: `self.0` lo devolvió `BluetoothFindFirstDevice` y no se cierra en otro sitio.
        if unsafe { BluetoothFindDeviceClose(self.0) } == 0 {
            // En un Drop no se puede devolver el error; que no se pierda en silencio.
            eprintln!("{}", last_error("BluetoothFindDeviceClose"));
        }
    }
}

/// Un dispositivo de la búsqueda como `BtDevice`; `None` si su nombre o dirección no se pueden dar bien.
fn to_device(info: &BLUETOOTH_DEVICE_INFO) -> Option<BtDevice> {
    let len = info.szName.iter().position(|&c| c == 0)?;
    let name = String::from_utf16(&info.szName[..len]).ok()?;
    check_bt_name(&name).ok()?;
    // SAFETY: las dos variantes de la unión ocupan los mismos 8 bytes y cualquier valor vale como `u64`.
    let raw = unsafe { info.Address.Anonymous.ullLong };
    Some(BtDevice {
        name,
        address: format_bt_address(raw)?,
        connected: info.fConnected != 0,
    })
}

/// Dispositivos emparejados (solo lectura). Sin adaptador es `Ok` vacío.
pub fn bt_devices() -> io::Result<Vec<BtDevice>> {
    let params = BLUETOOTH_DEVICE_SEARCH_PARAMS {
        dwSize: u32::try_from(size_of::<BLUETOOTH_DEVICE_SEARCH_PARAMS>())
            .map_err(|_| io::Error::other("BLUETOOTH_DEVICE_SEARCH_PARAMS demasiado grande"))?,
        fReturnAuthenticated: 1,
        fReturnRemembered: 1,
        fReturnConnected: 1,
        // Sin descubrir dispositivos nuevos: ni desconocidos ni consulta por radio.
        fReturnUnknown: 0,
        fIssueInquiry: 0,
        ..Default::default()
    };
    let mut info = BLUETOOTH_DEVICE_INFO {
        dwSize: u32::try_from(size_of::<BLUETOOTH_DEVICE_INFO>())
            .map_err(|_| io::Error::other("BLUETOOTH_DEVICE_INFO demasiado grande"))?,
        ..Default::default()
    };
    // SAFETY: `params` e `info` son locales, bien formados (`dwSize`) y viven durante la llamada.
    let handle = unsafe { BluetoothFindFirstDevice(&params, &mut info) };
    if handle.is_null() {
        // Sin adaptador o sin dispositivos la API acaba con `ERROR_NO_MORE_ITEMS`.
        let err = last_error("BluetoothFindFirstDevice");
        return if err.raw_os_error() == i32::try_from(ERROR_NO_MORE_ITEMS).ok() {
            Ok(Vec::new())
        } else {
            Err(err)
        };
    }
    let find = Find(handle);
    let mut devices = Vec::new();
    loop {
        // Los que no se pueden leer bien se omiten, como las redes Wi-Fi.
        devices.extend(to_device(&info));
        // SAFETY: `find.0` es una búsqueda abierta e `info` sigue bien formado.
        if unsafe { BluetoothFindNextDevice(find.0, &mut info) } == 0 {
            break;
        }
    }
    Ok(devices)
}

/// Falla siempre cerrado: `InvalidInput` si el nombre no es válido y, si lo es, `Unsupported`, sin
/// buscar ni tocar nada.
pub fn bt_connect(name: &str) -> io::Result<()> {
    unsupported(name)
}

/// Igual que [`bt_connect`].
pub fn bt_disconnect(name: &str) -> io::Result<()> {
    unsupported(name)
}

fn unsupported(name: &str) -> io::Result<()> {
    check_bt_name(name)?;
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Windows no permite conectar ni desconectar un dispositivo Bluetooth ya emparejado desde fuera de Configuración",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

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
