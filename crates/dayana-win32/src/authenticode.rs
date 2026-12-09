//! La firma Authenticode de `claude.exe` (#124, RF-05, ADR-70): el veredicto que decide si abrir Claude
//! Code pide aprobación. `decide` es pura y se prueba sin Windows; `verify` es la llamada a WinTrust.
//!
//! Sin revocación por red (`WTD_REVOKE_NONE`): un certificado revocado pasa. Es una decisión del
//! mantenedor (#124). Tampoco se baja nada por red al armar la cadena (`WTD_CACHE_ONLY_URL_RETRIEVAL`): la
//! comprobación no depende de la red ni puede colgar el arranque de la terminal. Sin red, si la cadena no
//! se resuelve con lo que hay en la caché local, el resultado cae a `Invalid` y se pide aprobación (falla
//! cerrado). El PC debe confirmar que el `claude.exe` real sigue dando `Trusted`
//! (`real_claude_exe_is_trusted`); si no lo da, se revierte esa bandera y se documenta.

use std::ffi::c_void;
use std::fs::File;
use std::os::windows::io::AsRawHandle;
use std::ptr;

use windows_sys::Win32::Foundation::{
    HANDLE, HWND, INVALID_HANDLE_VALUE, TRUST_E_NOSIGNATURE, TRUST_E_PROVIDER_UNKNOWN,
    TRUST_E_SUBJECT_FORM_UNKNOWN,
};
use windows_sys::Win32::Security::Cryptography::{
    CERT_NAME_ATTR_TYPE, CertGetNameStringW, szOID_ORGANIZATION_NAME,
};
use windows_sys::Win32::Security::WinTrust::{
    CRYPT_PROVIDER_SGNR, WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_DATA_0,
    WINTRUST_FILE_INFO, WTD_CACHE_ONLY_URL_RETRIEVAL, WTD_CHOICE_FILE, WTD_REVOCATION_CHECK_NONE,
    WTD_REVOKE_NONE, WTD_STATEACTION_CLOSE, WTD_STATEACTION_VERIFY, WTD_UI_NONE,
    WTHelperGetProvSignerFromChain, WTHelperProvDataFromStateData, WinVerifyTrust,
};

use crate::{final_of, to_u32, to_wide};

/// El firmante que se espera en `claude.exe`.
pub const EXPECTED_SIGNER: &str = "Anthropic, PBC";

/// Qué pasa con la firma de `claude.exe`. Solo `Trusted` lo abre sin preguntar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClaudeSig {
    /// Firma válida y de [`EXPECTED_SIGNER`].
    Trusted,
    /// Sin firma.
    Unsigned,
    /// Con firma, pero no válida o dañada.
    Invalid,
    /// Firma válida de otro firmante.
    OtherSigner,
    /// No se pudo comprobar (fallo de la API): falla cerrado.
    Unknown,
}

/// Comprueba la firma del archivo ya abierto (el mismo `File` que Dayana retiene hasta lanzarlo).
/// Se compara el SUJETO (la organización del certificado), nunca una huella.
pub fn verify(file: &File) -> ClaudeSig {
    // WinTrust pide también la ruta aunque se le dé el handle; sale del propio handle (sin TOCTOU).
    let Ok(path) = final_of(file) else {
        return ClaudeSig::Unknown;
    };
    let Ok(wide) = to_wide(path.as_os_str()) else {
        return ClaudeSig::Unknown;
    };
    match win_verify(file.as_raw_handle(), &wide) {
        Some((trust, org)) => decide(trust, org.as_deref()),
        None => ClaudeSig::Unknown,
    }
}

/// El veredicto a partir del resultado de `WinVerifyTrust` (`trust`, 0 = válida) y de la organización
/// del certificado (`org`, `None` si no se pudo leer). Pura.
pub fn decide(trust: i32, org: Option<&str>) -> ClaudeSig {
    match trust {
        0 => match org {
            Some(EXPECTED_SIGNER) => ClaudeSig::Trusted,
            Some(_) => ClaudeSig::OtherSigner,
            None => ClaudeSig::Unknown,
        },
        // shortcut: NOSIGNATURE también sale con una firma presente pero ilegible (hay que mirar
        // GetLastError para separarlas); las dos piden aprobación, solo cambia el motivo mostrado.
        TRUST_E_NOSIGNATURE | TRUST_E_SUBJECT_FORM_UNKNOWN | TRUST_E_PROVIDER_UNKNOWN => {
            ClaudeSig::Unsigned
        }
        _ => ClaudeSig::Invalid,
    }
}

/// `WinVerifyTrust` sobre `handle` y la organización del firmante (solo si la firma es válida).
/// `None` si no se pudo ni preparar la llamada.
fn win_verify(handle: HANDLE, path: &[u16]) -> Option<(i32, Option<String>)> {
    let mut file_info = WINTRUST_FILE_INFO {
        cbStruct: to_u32(size_of::<WINTRUST_FILE_INFO>()).ok()?,
        pcwszFilePath: path.as_ptr(),
        hFile: handle,
        pgKnownSubject: ptr::null_mut(),
    };
    let mut data = WINTRUST_DATA {
        cbStruct: to_u32(size_of::<WINTRUST_DATA>()).ok()?,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_NONE,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 {
            pFile: &raw mut file_info,
        },
        dwStateAction: WTD_STATEACTION_VERIFY,
        dwProvFlags: WTD_REVOCATION_CHECK_NONE | WTD_CACHE_ONLY_URL_RETRIEVAL,
        ..WINTRUST_DATA::default()
    };
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    // Sin interfaz de usuario: el documentado para «sin ventana propietaria».
    let no_window: HWND = INVALID_HANDLE_VALUE;
    // SAFETY: `data`, `file_info`, `path` (termina en NUL) y `action` viven hasta después del CLOSE;
    // `hFile` es un handle abierto que presta quien llama; sin interfaz ni red de revocación.
    let trust = unsafe { WinVerifyTrust(no_window, &raw mut action, (&raw mut data).cast()) };
    let org = if trust == 0 {
        signer_org(data.hWVTStateData)
    } else {
        None
    };
    // Siempre se cierra el estado de WinTrust, también tras un error (si no, se fuga).
    data.dwStateAction = WTD_STATEACTION_CLOSE;
    // SAFETY: las mismas estructuras de arriba; CLOSE libera el estado de `hWVTStateData`.
    unsafe { WinVerifyTrust(no_window, &raw mut action, (&raw mut data).cast()) };
    Some((trust, org))
}

/// La organización del certificado del firmante principal. Solo vale mientras el estado de WinTrust
/// siga abierto (antes del CLOSE).
fn signer_org(state: HANDLE) -> Option<String> {
    // SAFETY: `state` es el `hWVTStateData` que acaba de rellenar un VERIFY con éxito.
    let prov = unsafe { WTHelperProvDataFromStateData(state) };
    if prov.is_null() {
        return None;
    }
    // SAFETY: `prov` lo devolvió WinTrust y vive hasta el CLOSE; signer 0, sin contrafirma.
    let sgnr = unsafe { WTHelperGetProvSignerFromChain(prov, 0, 0, 0) };
    if sgnr.is_null() {
        return None;
    }
    // SAFETY: `sgnr` no es nulo y apunta a una estructura de WinTrust viva hasta el CLOSE.
    let sgnr: &CRYPT_PROVIDER_SGNR = unsafe { &*sgnr };
    if sgnr.csCertChain == 0 || sgnr.pasCertChain.is_null() {
        return None;
    }
    // SAFETY: la cadena tiene al menos un elemento (`csCertChain > 0`); el primero es el del firmante.
    let leaf = unsafe { &*sgnr.pasCertChain };
    if leaf.pCert.is_null() {
        return None;
    }
    let oid: *const c_void = szOID_ORGANIZATION_NAME.cast();
    // SAFETY: `pCert` es un certificado vivo; con búfer nulo la API solo devuelve los caracteres
    // necesarios (con el NUL); `oid` es la cadena ASCII estática del atributo.
    let needed =
        unsafe { CertGetNameStringW(leaf.pCert, CERT_NAME_ATTR_TYPE, 0, oid, ptr::null_mut(), 0) };
    if needed == 0 {
        return None;
    }
    let mut buf = vec![0u16; needed as usize];
    // SAFETY: `buf` tiene exactamente `needed` elementos escribibles; el resto como arriba.
    let got = unsafe {
        CertGetNameStringW(
            leaf.pCert,
            CERT_NAME_ATTR_TYPE,
            0,
            oid,
            buf.as_mut_ptr(),
            needed,
        )
    };
    // Sin el NUL final; uno interior se conserva y hace fallar la comparación exacta.
    let text = buf.get(..usize::try_from(got).ok()?.checked_sub(1)?)?;
    String::from_utf16(text).ok()
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::*;

    // Códigos de `WinVerifyTrust` (HRESULT como i32).
    const VALID: i32 = 0;
    const TRUST_E_NOSIGNATURE: i32 = 0x800B_0100_u32 as i32;
    const TRUST_E_BAD_DIGEST: i32 = 0x8009_6010_u32 as i32;
    const TRUST_E_SUBJECT_NOT_TRUSTED: i32 = 0x800B_0004_u32 as i32;
    const CERT_E_EXPIRED: i32 = 0x800B_0101_u32 as i32;
    const CERT_E_UNTRUSTEDROOT: i32 = 0x800B_0109_u32 as i32;

    #[test]
    fn decide_valid_anthropic_is_trusted() {
        assert_eq!(decide(VALID, Some("Anthropic, PBC")), ClaudeSig::Trusted);
    }

    #[test]
    fn decide_nosignature_is_unsigned() {
        // Sin firma no hay organización que leer.
        assert_eq!(decide(TRUST_E_NOSIGNATURE, None), ClaudeSig::Unsigned);
        assert_eq!(
            decide(TRUST_E_NOSIGNATURE, Some("Anthropic, PBC")),
            ClaudeSig::Unsigned
        );
    }

    #[test]
    fn decide_bad_trust_is_invalid() {
        // Una firma rota nunca vale, aunque el nombre del certificado sea el esperado.
        for trust in [
            TRUST_E_BAD_DIGEST,
            TRUST_E_SUBJECT_NOT_TRUSTED,
            CERT_E_EXPIRED,
            CERT_E_UNTRUSTEDROOT,
        ] {
            for org in [None, Some("Anthropic, PBC"), Some("Otra, SA")] {
                assert_eq!(decide(trust, org), ClaudeSig::Invalid, "{trust:#x} {org:?}");
            }
        }
    }

    #[test]
    fn decide_other_org_is_other_signer() {
        // Comparación exacta: ni mayúsculas, ni espacios sobrantes, ni un nombre que lo contenga.
        for org in [
            "Microsoft Corporation",
            "",
            "anthropic, pbc",
            "Anthropic, PBC ",
            " Anthropic, PBC",
            "Anthropic PBC",
            "Not Anthropic, PBC",
            "Anthropic, PBC\0",
        ] {
            assert_eq!(decide(VALID, Some(org)), ClaudeSig::OtherSigner, "{org:?}");
        }
    }

    #[test]
    fn decide_api_failure_is_unknown() {
        // Firma válida pero sin poder leer el firmante: no se confía.
        assert_eq!(decide(VALID, None), ClaudeSig::Unknown);
    }

    /// Repite `check` 3 veces en este hilo y 3 en hilos nuevos (WinTrust usa COM y estado por hilo).
    fn repeat(check: impl Fn() + Send + Sync) {
        for _ in 0..3 {
            check();
        }
        std::thread::scope(|s| {
            for _ in 0..3 {
                s.spawn(&check);
            }
        });
    }

    fn sig_of(path: &Path) -> ClaudeSig {
        verify(&File::open(path).expect("abrir el exe de la prueba"))
    }

    /// `<carpeta>\.local\bin\claude.exe` con el contenido de `source`.
    fn staged(source: &Path) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("tempdir");
        let bin = dir.path().join(".local").join("bin");
        std::fs::create_dir_all(&bin).expect("bin");
        let exe = bin.join("claude.exe");
        std::fs::copy(source, &exe).expect("copiar");
        (dir, exe)
    }

    #[test]
    #[ignore = "PC real: lee la firma del claude.exe instalado en el perfil; no abre micrófono, altavoz ni UAC"]
    fn real_claude_exe_is_trusted() {
        let profile = crate::known_folder(crate::KnownFolder::Profile).expect("perfil");
        let exe = profile.join(r".local\bin\claude.exe");
        assert!(exe.exists(), "claude.exe no está instalado en {exe:?}");
        // Sonda de la red: con `WTD_CACHE_ONLY_URL_RETRIEVAL` ninguna llamada debe esperarla (se ven con
        // `--nocapture`).
        let timed = |what: &str, call: &dyn Fn() -> ClaudeSig| {
            let start = std::time::Instant::now();
            let sig = call();
            let took = start.elapsed();
            eprintln!("{what}: {sig:?} en {took:?}");
            assert_eq!(sig, ClaudeSig::Trusted, "{what}");
            assert!(
                took < std::time::Duration::from_secs(5),
                "{what} tardó {took:?}"
            );
        };
        repeat(|| {
            timed("verify", &|| sig_of(&exe));
            timed("claude_signature", &crate::console::claude_signature);
        });
    }

    #[test]
    #[ignore = "PC real: copia notepad.exe como claude.exe en un perfil temporal; no abre micrófono, altavoz ni UAC"]
    fn renamed_notepad_is_not_trusted() {
        // El notepad.exe de System32 puede ir firmado por CATÁLOGO y no por firma embebida: entonces
        // WinTrust da `Unsigned` y no `OtherSigner`. Los dos piden aprobación; lo que importa es que
        // jamás sea `Trusted`.
        let notepad = crate::system_dir().expect("System32").join("notepad.exe");
        let (_dir, exe) = staged(&notepad);
        repeat(|| {
            let sig = sig_of(&exe);
            assert!(
                matches!(sig, ClaudeSig::Unsigned | ClaudeSig::OtherSigner),
                "{sig:?}"
            );
        });
    }

    #[test]
    #[ignore = "PC real: copia el exe de la propia prueba (sin firmar) como claude.exe en un perfil temporal; no abre micrófono, altavoz ni UAC"]
    fn unsigned_copy_is_unsigned() {
        let own = std::env::current_exe().expect("exe de la prueba");
        let (_dir, exe) = staged(&own);
        repeat(|| assert_eq!(sig_of(&exe), ClaudeSig::Unsigned));
    }
}
