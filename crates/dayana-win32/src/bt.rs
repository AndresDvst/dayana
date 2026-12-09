//! Bluetooth con la API Win32 `BluetoothFind*` (W-12b, RF-07): lista los dispositivos emparejados. La
//! aprobación (CC-12.4) la decide `dayana`, no este crate.
//!
//! Conectar y desconectar por nombre **falla cerrado** (`Unsupported`): esa API no puede conectar ni
//! desconectar un dispositivo ya emparejado (audio, etc.) y no se inventan rodeos.

use std::io;
use std::mem::size_of;

use windows_sys::Win32::Devices::Bluetooth::{
    BLUETOOTH_DEVICE_INFO, BLUETOOTH_DEVICE_SEARCH_PARAMS, BluetoothFindDeviceClose,
    BluetoothFindFirstDevice, BluetoothFindNextDevice, HBLUETOOTH_DEVICE_FIND,
};
use windows_sys::Win32::Foundation::{ERROR_INVALID_HANDLE, ERROR_NO_MORE_ITEMS};

use crate::{is_control_or_bidi, last_error, with_api};

/// Más largo no es el nombre de un dispositivo que alguien diga en voz alta (como en Linux).
pub(crate) const MAX_NAME_CHARS: usize = 64;

/// Un dispositivo emparejado. El nombre es texto ajeno: quien lo muestre tiene que sanearlo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BtDevice {
    /// Nombre del dispositivo, ya validado con `check_bt_name`; si no tiene, su dirección.
    pub name: String,
    /// Dirección de 48 bits como `AA:BB:CC:DD:EE:FF`.
    pub address: String,
    /// Si el dispositivo está conectado ahora.
    pub connected: bool,
}

/// Frontera: un nombre vacío, de más de [`MAX_NAME_CHARS`] caracteres o con caracteres de control o
/// bidi (NUL incluido) es `InvalidInput`. El nombre viene del aire: nadie puede colar una secuencia
/// ANSI ni invertir el texto.
pub(crate) fn check_bt_name(name: &str) -> io::Result<()> {
    if name.is_empty()
        || name.chars().count() > MAX_NAME_CHARS
        || name.chars().any(is_control_or_bidi)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "el nombre del dispositivo está vacío, pasa de 64 caracteres o tiene caracteres de control",
        ));
    }
    Ok(())
}

/// La dirección de 48 bits (`BLUETOOTH_ADDRESS`) como `AA:BB:CC:DD:EE:FF`, en mayúsculas.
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
/// Un nombre vacío es frecuente en Bluetooth real: el dispositivo se queda con su dirección como nombre.
fn to_device(info: &BLUETOOTH_DEVICE_INFO) -> Option<BtDevice> {
    let len = info.szName.iter().position(|&c| c == 0)?;
    let name = String::from_utf16(&info.szName[..len]).ok()?;
    // SAFETY: las dos variantes de la unión ocupan los mismos 8 bytes y cualquier valor vale como `u64`.
    let raw = unsafe { info.Address.Anonymous.ullLong };
    let address = format_bt_address(raw)?;
    let name = if name.is_empty() {
        address.clone()
    } else {
        check_bt_name(&name).ok()?;
        name
    };
    Some(BtDevice {
        name,
        address,
        connected: info.fConnected != 0,
    })
}

/// Qué hace `bt_devices` cuando `BluetoothFindFirstDevice` devuelve nulo: `Ok` vacío si no hay
/// dispositivos, `NotFound` si no hay radio utilizable y `Err` con la API en cualquier otro caso.
/// Lee `GetLastError` ella misma y sin envolver (`with_api` pierde el código): llamarla justo
/// después de la API.
fn first_device_failure() -> io::Result<Vec<BtDevice>> {
    let err = io::Error::last_os_error();
    match err.raw_os_error() {
        Some(code) if code == ERROR_NO_MORE_ITEMS.cast_signed() => Ok(Vec::new()),
        // Visto en el PC: con la radio apagada o sin adaptador da ERROR_INVALID_HANDLE (6).
        Some(code) if code == ERROR_INVALID_HANDLE.cast_signed() => Err(io::Error::new(
            io::ErrorKind::NotFound,
            "no hay radio Bluetooth disponible (código 6: apagada o sin adaptador)",
        )),
        _ => Err(with_api("BluetoothFindFirstDevice", err)),
    }
}

/// Qué hace `bt_devices` cuando `BluetoothFindNextDevice` falla: `Ok` si es el fin de la lista y `Err`
/// con la API si no. Igual que la anterior, justo después de la API.
fn next_device_failure() -> io::Result<()> {
    let err = io::Error::last_os_error();
    if err.raw_os_error() == Some(ERROR_NO_MORE_ITEMS.cast_signed()) {
        return Ok(());
    }
    Err(with_api("BluetoothFindNextDevice", err))
}

/// Dispositivos emparejados (solo lectura). Sin dispositivos es `Ok` vacío; sin radio utilizable
/// (apagada o sin adaptador, `ERROR_INVALID_HANDLE` en Windows real) es `NotFound`. Se omiten, sin error, los
/// dispositivos con un nombre de más de 64 caracteres, con caracteres de control o bidi, sin
/// terminador o con UTF-16 no válido, y los de una dirección de más de 48 bits. Si la búsqueda se
/// corta con un error, es `Err`: nunca se da una lista parcial como completa.
///
/// Bloqueante: llamar desde `spawn_blocking`.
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
        return first_device_failure();
    }
    let find = Find(handle);
    let mut devices = Vec::new();
    loop {
        // Los que no se pueden leer bien se omiten, como las redes Wi-Fi.
        devices.extend(to_device(&info));
        // SAFETY: `find.0` es una búsqueda abierta e `info` sigue bien formado.
        if unsafe { BluetoothFindNextDevice(find.0, &mut info) } == 0 {
            // Hay que leer el error ya: el cierre de la búsqueda (`Drop`) lo pisaría.
            next_device_failure()?;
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
    use windows_sys::Win32::Foundation::SetLastError;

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
        for bad in [
            "",
            "\0",
            "a\0b",
            "a\nb",
            "\u{202E}x",
            "\x1b[2J",
            "a\u{85}b",
            "a\u{2028}b",
            &"x".repeat(65),
            &"x".repeat(248),
            &"日".repeat(65),
        ] {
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

    /// Un `BLUETOOTH_DEVICE_INFO` como lo devolvería la búsqueda, con `name` copiado desde el inicio.
    fn info(name: &[u16], address: u64, connected: i32) -> BLUETOOTH_DEVICE_INFO {
        let mut i = BLUETOOTH_DEVICE_INFO::default();
        i.szName[..name.len()].copy_from_slice(name);
        i.Address.Anonymous.ullLong = address;
        i.fConnected = connected;
        i
    }

    fn utf16(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    #[test]
    fn to_device_reads_valid_device() {
        let d = to_device(&info(&utf16("Sony WH"), 0xAABB_CCDD_EEFF, 1)).expect("válido");
        assert_eq!(
            d,
            BtDevice {
                name: "Sony WH".to_owned(),
                address: "AA:BB:CC:DD:EE:FF".to_owned(),
                connected: true,
            }
        );
        // Cualquier valor distinto de 0 es conectado; 0, no.
        assert!(
            to_device(&info(&utf16("a"), 1, -1))
                .expect("válido")
                .connected
        );
        assert!(
            !to_device(&info(&utf16("a"), 1, 0))
                .expect("válido")
                .connected
        );
    }

    #[test]
    fn to_device_uses_address_for_empty_name() {
        let d = to_device(&info(&[], 0x0001_0203_0405, 0)).expect("válido");
        assert_eq!(d.name, "00:01:02:03:04:05");
        assert_eq!(d.name, d.address);
    }

    #[test]
    fn to_device_skips_unreadable_devices() {
        let long65 = utf16(&"x".repeat(65));
        let full248 = vec![u16::from(b'a'); 248]; // sin NUL: no hay terminador
        for (what, i) in [
            ("65 caracteres", info(&long65, 1, 0)),
            ("248 sin NUL", info(&full248, 1, 0)),
            ("sustituto suelto", info(&[0xD800], 1, 0)),
            ("dirección de 49 bits", info(&utf16("a"), 1 << 48, 0)),
            ("control", info(&utf16("a\nb"), 1, 0)),
            ("bidi", info(&utf16("\u{202E}x"), 1, 0)),
        ] {
            assert_eq!(to_device(&i), None, "{what}");
        }
    }

    // `dwSize` tiene que ser el de C, o `BluetoothFindFirstDevice` falla en Windows real:
    // dwSize 4 + relleno 4 + Address 8 + cuatro de 4 bytes (ulClassofDevice, fConnected, fRemembered,
    // fAuthenticated) + dos SYSTEMTIME de 16 + szName 248 × 2.
    #[cfg(target_pointer_width = "64")]
    #[test]
    fn bluetooth_device_info_has_the_c_size() {
        assert_eq!(size_of::<BLUETOOTH_DEVICE_INFO>(), 560);
    }

    // Son seguras de llamar con cualquier nombre: fallan cerrado y no tocan nada.
    #[test]
    fn bt_connect_and_disconnect_fail_closed() {
        for f in [bt_connect, bt_disconnect] {
            for bad in ["", "a\0b", &"x".repeat(65)] {
                let e = f(bad).expect_err("nombre no válido");
                assert_eq!(e.kind(), io::ErrorKind::InvalidInput, "{bad:?}");
            }
            let e = f("Auriculares").expect_err("sin API para conectar");
            assert_eq!(e.kind(), io::ErrorKind::Unsupported);
        }
    }

    /// `Ok`, o un `Err` cuyo mensaje nombra la API que falló (o `NotFound`, que no viene de una API).
    fn ok_or_names_api<T>(r: io::Result<T>, apis: &[&str]) {
        if let Err(e) = r {
            let msg = e.to_string();
            assert!(
                e.kind() == io::ErrorKind::NotFound || apis.iter().any(|a| msg.contains(a)),
                "el error no nombra la API: {msg}"
            );
        }
    }

    // Las lecturas son seguras en cualquier equipo (con o sin servicio WLAN, radios o Bluetooth).
    #[test]
    fn read_only_calls_are_ok_or_name_the_failed_api() {
        ok_or_names_api(crate::wifi_list(), &["Wlan"]);
        ok_or_names_api(bt_devices(), &["Bluetooth"]);
        let radio_apis = ["GetRadiosAsync", "Kind", "State", "CoInitializeEx"];
        ok_or_names_api(crate::radio_state(crate::RadioKind::Wifi), &radio_apis);
        ok_or_names_api(crate::radio_state(crate::RadioKind::Bluetooth), &radio_apis);
    }

    /// Deja `code` como último error de este hilo y llama a `f` sin nada entre medias: `GetLastError` es por hilo.
    fn with_last_error<T>(code: u32, f: impl FnOnce() -> T) -> T {
        // SAFETY: solo escribe el último error del hilo actual.
        unsafe { SetLastError(code) };
        f()
    }

    #[test]
    fn first_device_failure_decides_empty_not_found_or_error() {
        let v = with_last_error(259, first_device_failure).expect("vacío");
        assert_eq!(v, Vec::new());
        let e = with_last_error(6, first_device_failure).expect_err("sin radio");
        assert_eq!(e.kind(), io::ErrorKind::NotFound);
        assert!(e.to_string().contains("radio Bluetooth"), "{e}");
        let e = with_last_error(5, first_device_failure).expect_err("otro");
        assert_eq!(e.kind(), io::ErrorKind::PermissionDenied);
        assert!(e.to_string().contains("BluetoothFindFirstDevice"), "{e}");
    }

    #[test]
    fn next_device_failure_decides_end_or_error() {
        with_last_error(259, next_device_failure).expect("fin de la lista");
        let e = with_last_error(5, next_device_failure).expect_err("otro");
        assert_eq!(e.kind(), io::ErrorKind::PermissionDenied);
        assert!(e.to_string().contains("BluetoothFindNextDevice"), "{e}");
    }

    #[test]
    #[ignore = "Wine no tiene Bluetooth: `bt_devices` da Err(Unsupported, \"BluetoothFindFirstDevice: …\"); se comprueba en el PC"]
    fn bt_devices_reads_real_devices() {
        let devices = match bt_devices() {
            Ok(devices) => devices,
            // Radio apagada o sin adaptador: no es un fallo.
            Err(e) if e.kind() == io::ErrorKind::NotFound => return eprintln!("{e}"),
            Err(e) => panic!("bt_devices: {e}"),
        };
        for d in &devices {
            let parts: Vec<&str> = d.address.split(':').collect();
            assert_eq!(parts.len(), 6, "{d:?}");
            assert!(
                parts
                    .iter()
                    .all(|p| p.len() == 2 && p.bytes().all(|b| b.is_ascii_hexdigit())),
                "{d:?}"
            );
            check_bt_name(&d.name).expect("nombre válido");
        }
        eprintln!("{} emparejados", devices.len());
    }
}
