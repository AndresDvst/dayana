//! Wi-Fi con la WLAN API (W-12b, RF-07). Solo lee redes y se conecta a un **perfil ya guardado**, como
//! Linux: nunca pide ni recibe contraseñas. La aprobación (CC-12.4) la decide `dayana`, no este crate.

use std::io;
use std::ptr;

use windows_sys::Win32::Foundation::{ERROR_NOT_FOUND, ERROR_SUCCESS, HANDLE};
use windows_sys::Win32::NetworkManagement::WiFi::{
    WLAN_AVAILABLE_NETWORK, WLAN_AVAILABLE_NETWORK_CONNECTED, WLAN_AVAILABLE_NETWORK_LIST,
    WLAN_CONNECTION_PARAMETERS, WLAN_INTERFACE_INFO, WLAN_INTERFACE_INFO_LIST, WlanCloseHandle,
    WlanConnect, WlanEnumInterfaces, WlanFreeMemory, WlanGetAvailableNetworkList, WlanOpenHandle,
    dot11_BSS_type_any, wlan_connection_mode_profile,
};
use windows_sys::core::GUID;

use crate::{is_control_or_bidi, with_api};

/// Longitud máxima de un SSID en bytes (`DOT11_SSID_MAX_LENGTH`).
pub(crate) const MAX_SSID_BYTES: usize = 32;

/// Versión 2 de la WLAN API (Vista y posteriores).
const CLIENT_VERSION: u32 = 2;

/// Una red visible. El SSID es texto ajeno: quien lo muestre tiene que sanearlo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WifiNetwork {
    /// Nombre de la red, ya validado con `check_ssid`.
    pub ssid: String,
    /// Calidad de la señal, de 0 a 100.
    pub signal: u8,
    /// Si la red pide clave. Con varios registros del mismo SSID, basta uno abierto para que sea `false`.
    pub secured: bool,
    /// Si el equipo está conectado a esta red ahora.
    pub connected: bool,
}

/// Frontera: un SSID vacío, de más de 32 bytes o con caracteres de control o bidi (NUL incluido) es
/// `InvalidInput`. El SSID viene del aire: nadie puede colar una secuencia ANSI ni invertir el texto.
pub(crate) fn check_ssid(ssid: &str) -> io::Result<()> {
    if ssid.is_empty() || ssid.len() > MAX_SSID_BYTES || ssid.chars().any(is_control_or_bidi) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "el SSID está vacío, pasa de 32 bytes o tiene caracteres de control",
        ));
    }
    Ok(())
}

/// El SSID de un `DOT11_SSID` (`uSSIDLength` y `ucSSID`). `None` si no se puede dar con seguridad:
/// vacío (oculta), longitud mayor de 32, UTF-8 no válido o con caracteres de control o bidi. No se usa `from_utf8_lossy`: un
/// `U+FFFD` no casaría con el nombre del perfil guardado y mostraría un nombre que no existe.
pub(crate) fn ssid_from_dot11(len: u32, bytes: &[u8; MAX_SSID_BYTES]) -> Option<String> {
    let raw = bytes.get(..usize::try_from(len).ok()?)?;
    let ssid = std::str::from_utf8(raw).ok()?;
    check_ssid(ssid).ok()?;
    Some(ssid.to_owned())
}

/// `wlanSignalQuality` (0 a 100) como `u8`; lo que pase de 100 se recorta a 100.
pub(crate) fn signal_percent(quality: u32) -> u8 {
    // `min(100)` cabe en `u8` siempre.
    quality.min(100) as u8
}

/// `bSecurityEnabled` (un `BOOL`): cualquier valor distinto de 0 es una red protegida.
pub(crate) fn is_secured(security_enabled: i32) -> bool {
    security_enabled != 0
}

fn win_err(api: &str, code: u32) -> io::Error {
    with_api(api, io::Error::from_raw_os_error(code.cast_signed()))
}

/// La API dijo `ERROR_SUCCESS` pero no dio lista: fallo cerrado, sin leer un puntero nulo.
fn null_list(api: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("{api}: la API no devolvió la lista"),
    )
}

/// Sesión con el servicio WLAN. Se cierra con `Drop`.
struct Wlan(HANDLE);

impl Wlan {
    fn open() -> io::Result<Self> {
        let mut negotiated = 0u32;
        let mut handle: HANDLE = ptr::null_mut();
        // SAFETY: los dos punteros de salida son locales y válidos durante la llamada; `reserved` es nulo.
        let rc =
            unsafe { WlanOpenHandle(CLIENT_VERSION, ptr::null(), &mut negotiated, &mut handle) };
        if rc != ERROR_SUCCESS {
            return Err(win_err("WlanOpenHandle", rc));
        }
        Ok(Self(handle))
    }

    /// GUID de cada adaptador Wi-Fi. Sin adaptadores, lista vacía.
    fn interfaces(&self) -> io::Result<Vec<GUID>> {
        let mut list: *mut WLAN_INTERFACE_INFO_LIST = ptr::null_mut();
        // SAFETY: `self.0` es un handle abierto y `list` es un puntero de salida local.
        let rc = unsafe { WlanEnumInterfaces(self.0, ptr::null(), &mut list) };
        if rc != ERROR_SUCCESS {
            return Err(win_err("WlanEnumInterfaces", rc));
        }
        if list.is_null() {
            return Err(null_list("WlanEnumInterfaces"));
        }
        let list = WlanMem(list);
        // SAFETY: tras `ERROR_SUCCESS`, `list.0` apunta a una lista válida hasta el `Drop` de `list`.
        let n = unsafe { (*list.0).dwNumberOfItems } as usize;
        // SAFETY: `list.0` es válido hasta el `Drop` de `list`; solo se calcula la dirección del campo.
        let first = unsafe { &raw const (*list.0).InterfaceInfo }.cast::<WLAN_INTERFACE_INFO>();
        // SAFETY: la API reserva `dwNumberOfItems` elementos seguidos desde `InterfaceInfo`.
        let items = unsafe { std::slice::from_raw_parts(first, n) };
        Ok(items.iter().map(|i| i.InterfaceGuid).collect())
    }
}

impl Drop for Wlan {
    fn drop(&mut self) {
        // SAFETY: `self.0` lo abrió `WlanOpenHandle` y no se cierra en otro sitio.
        let rc = unsafe { WlanCloseHandle(self.0, ptr::null()) };
        if rc != ERROR_SUCCESS {
            // En un Drop no se puede devolver el error; que no se pierda en silencio.
            eprintln!("{}", win_err("WlanCloseHandle", rc));
        }
    }
}

/// Memoria que reservó la WLAN API: se libera con `WlanFreeMemory`.
struct WlanMem<T>(*mut T);

impl<T> Drop for WlanMem<T> {
    fn drop(&mut self) {
        // SAFETY: el puntero lo reservó la WLAN API (o es nulo, que `WlanFreeMemory` admite) y se libera una vez.
        unsafe { WlanFreeMemory(self.0.cast_const().cast()) };
    }
}

/// Junta un registro en la lista: el mismo SSID sale varias veces (un registro por perfil o tipo de
/// red) y sale una sola. Se conserva el orden de aparición; la señal es la máxima y `connected` es
/// «alguno conectado». `secured` es `&=`: si alguna red con ese nombre está abierta, se informa como
/// abierta. Es el peor caso a propósito, por el riesgo de un gemelo malvado (una red abierta con el
/// nombre de la de casa).
pub(crate) fn merge_network(out: &mut Vec<WifiNetwork>, n: WifiNetwork) {
    if let Some(prev) = out.iter_mut().find(|p| p.ssid == n.ssid) {
        prev.signal = prev.signal.max(n.signal);
        prev.connected |= n.connected;
        prev.secured &= n.secured;
    } else {
        out.push(n);
    }
}

/// Redes visibles (solo lectura): una vez cada SSID válido. Se omiten, sin error, las redes con SSID
/// oculto (vacío), con UTF-8 no válido, de más de 32 bytes o con caracteres de control o bidi. `Err`
/// si no hay servicio WLAN (servicio parado); sin adaptadores es `Ok` vacío. No lanza un escaneo: lee
/// lo que Windows ya sabe.
///
/// Bloqueante: llamar desde `spawn_blocking`.
pub fn wifi_list() -> io::Result<Vec<WifiNetwork>> {
    let wlan = Wlan::open()?;
    let mut out: Vec<WifiNetwork> = Vec::new();
    for guid in wlan.interfaces()? {
        let mut list: *mut WLAN_AVAILABLE_NETWORK_LIST = ptr::null_mut();
        // SAFETY: handle abierto, `guid` vive durante la llamada y `list` es un puntero de salida local.
        let rc = unsafe { WlanGetAvailableNetworkList(wlan.0, &guid, 0, ptr::null(), &mut list) };
        if rc != ERROR_SUCCESS {
            return Err(win_err("WlanGetAvailableNetworkList", rc));
        }
        if list.is_null() {
            return Err(null_list("WlanGetAvailableNetworkList"));
        }
        let list = WlanMem(list);
        // SAFETY: tras `ERROR_SUCCESS`, `list.0` apunta a una lista válida hasta el `Drop` de `list`.
        let n = unsafe { (*list.0).dwNumberOfItems } as usize;
        // SAFETY: `list.0` es válido hasta el `Drop` de `list`; solo se calcula la dirección del campo.
        let first = unsafe { &raw const (*list.0).Network }.cast::<WLAN_AVAILABLE_NETWORK>();
        // SAFETY: la API reserva `dwNumberOfItems` elementos seguidos desde `Network`.
        let items = unsafe { std::slice::from_raw_parts(first, n) };
        for net in items {
            let Some(ssid) = ssid_from_dot11(net.dot11Ssid.uSSIDLength, &net.dot11Ssid.ucSSID)
            else {
                continue;
            };
            merge_network(
                &mut out,
                WifiNetwork {
                    ssid,
                    signal: signal_percent(net.wlanSignalQuality),
                    secured: is_secured(net.bSecurityEnabled),
                    connected: net.dwFlags & WLAN_AVAILABLE_NETWORK_CONNECTED != 0,
                },
            );
        }
    }
    Ok(out)
}

/// Valida el SSID y arma el nombre del perfil (UTF-16 terminado en 0). Va ANTES de abrir nada: un
/// SSID no válido es `InvalidInput` sin tocar la WLAN API.
pub(crate) fn prepare_connect(ssid: &str) -> io::Result<Vec<u16>> {
    check_ssid(ssid)?;
    Ok(ssid.encode_utf16().chain(std::iter::once(0)).collect())
}

/// Sin adaptadores Wi-Fi (o desactivados: Windows no los lista): distinto de [`connect_failure`] con solo
/// `ERROR_NOT_FOUND` (perfil inexistente), para que quien llama no diga «red no guardada».
pub(crate) fn err_no_wifi_adapter() -> io::Error {
    io::Error::new(
        io::ErrorKind::NotConnected,
        "no hay adaptador Wi-Fi (o está desactivado)",
    )
}

/// El error que se devuelve cuando ningún adaptador aceptó la conexión, dados los códigos de cada
/// uno. Sin códigos no se probó ningún adaptador: no hay (`NotConnected`). Gana el primero que NO sea
/// «no encontrado» (un fallo real no se esconde tras el de otro adaptador sin el perfil); `NotFound`
/// solo si todos lo son.
pub(crate) fn connect_failure(codes: &[u32]) -> io::Error {
    if codes.is_empty() {
        return err_no_wifi_adapter();
    }
    match codes.iter().find(|&&c| c != ERROR_NOT_FOUND) {
        Some(&code) => win_err("WlanConnect", code),
        None => io::Error::new(
            io::ErrorKind::NotFound,
            "no hay un perfil guardado con ese nombre",
        ),
    }
}

/// Conecta a la red cuyo perfil guardado se llama exactamente `ssid` (el nombre del perfil tiene que
/// ser el SSID). Sin perfil, `Err(NotFound)`: nunca se crea uno ni se pide la contraseña. Un SSID no
/// válido es `InvalidInput` sin abrir nada.
///
/// `Ok` significa que Windows aceptó la petición: la conexión es asíncrona, así que quien llama
/// vuelve a leer [`wifi_list`] para confirmarla.
///
/// Bloqueante: llamar desde `spawn_blocking`.
pub fn wifi_connect(ssid: &str) -> io::Result<()> {
    let profile = prepare_connect(ssid)?;
    let params = WLAN_CONNECTION_PARAMETERS {
        wlanConnectionMode: wlan_connection_mode_profile,
        strProfile: profile.as_ptr(),
        pDot11Ssid: ptr::null_mut(),
        pDesiredBssidList: ptr::null_mut(),
        dot11BssType: dot11_BSS_type_any,
        dwFlags: 0,
    };
    let wlan = Wlan::open()?;
    let guids = wlan.interfaces()?;
    let mut codes = Vec::new();
    // Se prueba cada adaptador: el perfil solo existe en los que lo guardaron.
    for guid in &guids {
        // SAFETY: handle abierto; `guid`, `params` y `profile` (terminado en 0) viven durante la llamada.
        let rc = unsafe { WlanConnect(wlan.0, guid, &params, ptr::null()) };
        if rc == ERROR_SUCCESS {
            return Ok(());
        }
        codes.push(rc);
    }
    Err(connect_failure(&codes))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dot11(s: &[u8]) -> [u8; MAX_SSID_BYTES] {
        let mut b = [0u8; MAX_SSID_BYTES];
        b[..s.len()].copy_from_slice(s);
        b
    }

    #[test]
    fn check_ssid_accepts_valid_names() {
        let emoji8 = "😀".repeat(8); // 32 bytes exactos
        for ok in ["a", "Casa", "Café ñ", "日本語", &"x".repeat(32), &emoji8] {
            check_ssid(ok).unwrap_or_else(|e| panic!("{ok:?} debía valer: {e}"));
        }
    }

    #[test]
    fn check_ssid_rejects_bad_names() {
        let bad = [
            String::new(),
            "x".repeat(33),
            "😀".repeat(9),
            "日".repeat(11), // 33 bytes en 11 caracteres: se cuenta en bytes
            "a\0b".to_owned(),
            "\0".to_owned(),
            "a\nb".to_owned(),
            "\u{202E}x".to_owned(),
            "\x1b[2J".to_owned(),
            "a\u{85}b".to_owned(),
            "a\u{2028}b".to_owned(),
        ];
        for b in &bad {
            let e = check_ssid(b).expect_err(&format!("{b:?} debía fallar"));
            assert_eq!(e.kind(), io::ErrorKind::InvalidInput, "{b:?}");
        }
    }

    #[test]
    fn ssid_from_dot11_table() {
        let full = [b'z'; MAX_SSID_BYTES];
        let mut garbage_after = dot11(b"Hi");
        garbage_after[2..5].copy_from_slice(b"xyz"); // más allá de la longitud: se ignora
        let cafe = dot11("Café".as_bytes());
        let cases: [(u32, [u8; 32], Option<&str>); 11] = [
            (4, dot11(b"Casa"), Some("Casa")),
            (5, cafe, Some("Café")),
            (32, full, Some("zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz")),
            (2, garbage_after, Some("Hi")),
            (0, dot11(b""), None),            // oculta
            (33, full, None),                 // más larga que el búfer
            (u32::MAX, full, None),           // no se indexa fuera
            (2, dot11(&[0xFF, 0xFE]), None),  // UTF-8 no válido: cierra
            (3, dot11(b"a\0b"), None),        // NUL interior
            (3, dot11(b"a\nb"), None),        // control
            (1, dot11("é".as_bytes()), None), // cortada a mitad de un carácter
        ];
        for (len, bytes, want) in cases {
            assert_eq!(ssid_from_dot11(len, &bytes).as_deref(), want, "len={len}");
        }
    }

    #[test]
    fn signal_percent_table() {
        for (q, want) in [
            (0, 0),
            (1, 1),
            (55, 55),
            (100, 100),
            (101, 100),
            (u32::MAX, 100),
        ] {
            assert_eq!(signal_percent(q), want, "calidad {q}");
        }
    }

    #[test]
    fn is_secured_table() {
        for (v, want) in [(0, false), (1, true), (-1, true), (i32::MAX, true)] {
            assert_eq!(is_secured(v), want, "bSecurityEnabled {v}");
        }
    }

    fn net(ssid: &str, signal: u8, secured: bool, connected: bool) -> WifiNetwork {
        WifiNetwork {
            ssid: ssid.to_owned(),
            signal,
            secured,
            connected,
        }
    }

    #[test]
    fn merge_network_joins_same_ssid_keeping_order() {
        let mut out = Vec::new();
        merge_network(&mut out, net("A", 30, true, false));
        merge_network(&mut out, net("B", 50, true, false));
        merge_network(&mut out, net("A", 70, true, true));
        merge_network(&mut out, net("A", 10, true, false));
        assert_eq!(out, [net("A", 70, true, true), net("B", 50, true, false)]);
    }

    #[test]
    fn merge_network_open_wins_in_both_orders() {
        for (first, second) in [(false, true), (true, false)] {
            let mut out = Vec::new();
            merge_network(&mut out, net("Casa", 20, first, false));
            merge_network(&mut out, net("Casa", 40, second, false));
            assert_eq!(out, [net("Casa", 40, false, false)], "{first} y {second}");
        }
        let mut out = Vec::new();
        merge_network(&mut out, net("Casa", 20, true, false));
        merge_network(&mut out, net("Casa", 40, true, false));
        assert!(out.first().is_some_and(|n| n.secured), "{out:?}");
    }

    #[test]
    fn prepare_connect_builds_nul_terminated_profile() {
        assert_eq!(prepare_connect("Ab").expect("válido"), [65, 98, 0]);
        let cafe = prepare_connect("Café").expect("válido");
        assert_eq!(cafe.last(), Some(&0));
        assert_eq!(cafe.len(), 5);
    }

    #[test]
    fn prepare_connect_rejects_bad_ssid() {
        for bad in ["", "a\0b", "a\nb", "\u{202E}x", &"x".repeat(33)] {
            let e = prepare_connect(bad).expect_err("debía fallar");
            assert_eq!(e.kind(), io::ErrorKind::InvalidInput, "{bad:?}");
        }
    }

    #[test]
    fn no_wifi_adapter_is_not_not_found() {
        // Sin adaptadores no se prueba ninguno: `codes` vacío, como en producción.
        let e = connect_failure(&[]);
        assert_eq!(e.kind(), io::ErrorKind::NotConnected, "{e}");
        assert!(e.to_string().contains("adaptador"), "{e}");
    }

    #[test]
    fn connect_failure_prefers_first_real_error() {
        let e = connect_failure(&[ERROR_NOT_FOUND, 5, 87]);
        assert_eq!(e.kind(), io::ErrorKind::PermissionDenied, "{e}");
        assert!(e.to_string().starts_with("WlanConnect:"), "{e}");
        for all in [&[ERROR_NOT_FOUND][..], &[ERROR_NOT_FOUND, ERROR_NOT_FOUND]] {
            let e = connect_failure(all);
            assert_eq!(e.kind(), io::ErrorKind::NotFound, "{e}");
            assert!(e.to_string().contains("perfil"), "{e}");
        }
    }

    // Solo con SSID no válidos: nunca se llama con uno válido, que podría conectar de verdad.
    #[test]
    fn wifi_connect_rejects_bad_ssid_before_opening_anything() {
        for bad in ["", "a\0b", "a\nb", "\x1b[2J", &"x".repeat(33)] {
            let e = wifi_connect(bad).expect_err("debía fallar");
            // En Wine o sin servicio WLAN, abrir daría otro tipo de error: esto prueba que no se abrió.
            assert_eq!(e.kind(), io::ErrorKind::InvalidInput, "{bad:?}");
        }
    }

    // Solo lee: no lanza ningún escaneo ni cambia nada. En Wine da `Ok` con 0 redes.
    #[test]
    fn wifi_list_has_unique_valid_ssids() {
        match wifi_list() {
            Ok(nets) => {
                for (i, n) in nets.iter().enumerate() {
                    check_ssid(&n.ssid).expect("ssid válido");
                    assert!(n.signal <= 100, "{n:?}");
                    assert!(
                        nets.iter().skip(i + 1).all(|m| m.ssid != n.ssid),
                        "{n:?} repetida"
                    );
                }
                eprintln!("{} redes", nets.len());
            }
            // Un equipo sin servicio WLAN no es un fallo, pero el error nombra la API.
            Err(e) => assert!(e.to_string().contains("Wlan"), "{e}"),
        }
    }
}
