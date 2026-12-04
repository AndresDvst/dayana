//! Wi-Fi con la WLAN API (W-12b, RF-07). Solo lee redes y se conecta a un **perfil ya guardado**, como
//! Linux: nunca pide ni recibe contraseñas. La aprobación (CC-12.4) la decide `dayana`, no este crate.
// STUB de la fase RED: las firmas y los tipos son los definitivos; los cuerpos no hacen nada.

use std::io;

/// Longitud máxima de un SSID en bytes (`DOT11_SSID_MAX_LENGTH`).
pub(crate) const MAX_SSID_BYTES: usize = 32;

/// Una red visible. El SSID es texto ajeno: quien lo muestre tiene que sanearlo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WifiNetwork {
    pub ssid: String,
    /// De 0 a 100.
    pub signal: u8,
    pub secured: bool,
    pub connected: bool,
}

/// Frontera: un SSID vacío, de más de 32 bytes o con NUL es `InvalidInput`.
pub(crate) fn check_ssid(_ssid: &str) -> io::Result<()> {
    Err(io::Error::other("sin implementar"))
}

/// El SSID de un `DOT11_SSID` (`uSSIDLength` y `ucSSID`). `None` si no se puede dar con seguridad:
/// vacío (oculta), longitud mayor de 32, UTF-8 no válido o con NUL. No se usa `from_utf8_lossy`: un
/// `U+FFFD` no casaría con el nombre del perfil guardado y mostraría un nombre que no existe.
pub(crate) fn ssid_from_dot11(_len: u32, _bytes: &[u8; MAX_SSID_BYTES]) -> Option<String> {
    None
}

/// `wlanSignalQuality` (0 a 100) como `u8`; lo que pase de 100 se recorta a 100.
pub(crate) fn signal_percent(_quality: u32) -> u8 {
    0
}

/// `bSecurityEnabled` (un `BOOL`): cualquier valor distinto de 0 es una red protegida.
pub(crate) fn is_secured(_security_enabled: i32) -> bool {
    false
}

/// Redes visibles (solo lectura): una vez cada SSID válido, sin las ocultas. `Err` si no hay
/// servicio WLAN (Wine, o servicio parado); sin adaptadores es `Ok` vacío.
pub fn wifi_list() -> io::Result<Vec<WifiNetwork>> {
    Err(io::Error::other("sin implementar"))
}

/// Conecta a la red cuyo perfil guardado se llama exactamente `ssid`. Sin perfil, `Err`:
/// nunca se crea uno ni se pide la contraseña. Un SSID no válido es `InvalidInput` sin abrir nada.
pub fn wifi_connect(_ssid: &str) -> io::Result<()> {
    Err(io::Error::other("sin implementar"))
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
        let cases: [(u32, [u8; 32], Option<&str>); 10] = [
            (4, dot11(b"Casa"), Some("Casa")),
            (5, cafe, Some("Café")),
            (32, full, Some("zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz")),
            (2, garbage_after, Some("Hi")),
            (0, dot11(b""), None),            // oculta
            (33, full, None),                 // más larga que el búfer
            (u32::MAX, full, None),           // no se indexa fuera
            (2, dot11(&[0xFF, 0xFE]), None),  // UTF-8 no válido: cierra
            (3, dot11(b"a\0b"), None),        // NUL interior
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

    // Solo con SSID no válidos: nunca se llama con uno válido, que podría conectar de verdad.
    #[test]
    fn wifi_connect_rejects_bad_ssid_before_opening_anything() {
        for bad in ["", "a\0b", &"x".repeat(33)] {
            let e = wifi_connect(bad).expect_err("debía fallar");
            // En Wine o sin servicio WLAN, abrir daría otro tipo de error: esto prueba que no se abrió.
            assert_eq!(e.kind(), io::ErrorKind::InvalidInput, "{bad:?}");
        }
    }

    #[test]
    #[ignore = "Wine no tiene servicio WLAN (`wifi_list` da Err); se comprueba en el PC"]
    fn wifi_list_reads_real_networks() {
        let nets = wifi_list().expect("wifi_list");
        for n in &nets {
            check_ssid(&n.ssid).expect("ssid válido");
            assert!(n.signal <= 100, "{n:?}");
        }
        eprintln!("{} redes", nets.len());
    }
}
