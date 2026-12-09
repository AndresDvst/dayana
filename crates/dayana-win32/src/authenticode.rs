//! La firma Authenticode de `claude.exe` (#124, RF-05, ADR-70): el veredicto que decide si abrir Claude
//! Code pide aprobación. `decide` es pura y se prueba sin Windows; `verify` es la llamada a WinTrust.
//!
//! ESQUELETO de la fase RED: `verify` y `decide` devuelven `Unknown` hasta la GREEN.

use std::fs::File;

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
pub fn verify(_file: &File) -> ClaudeSig {
    ClaudeSig::Unknown
}

/// El veredicto a partir del resultado de `WinVerifyTrust` (`trust`, 0 = válida) y de la organización
/// del certificado (`org`, `None` si no se pudo leer). Pura.
pub fn decide(_trust: i32, _org: Option<&str>) -> ClaudeSig {
    ClaudeSig::Unknown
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
        repeat(|| assert_eq!(sig_of(&exe), ClaudeSig::Trusted));
    }

    #[test]
    #[ignore = "PC real: copia notepad.exe como claude.exe en un perfil temporal; no abre micrófono, altavoz ni UAC. Si el de System32 va firmado por catálogo daría Unsigned: usar otro exe con firma embebida de otro firmante"]
    fn renamed_notepad_is_other_signer() {
        let notepad = crate::system_dir().expect("System32").join("notepad.exe");
        let (_dir, exe) = staged(&notepad);
        repeat(|| assert_eq!(sig_of(&exe), ClaudeSig::OtherSigner));
    }

    #[test]
    #[ignore = "PC real: copia el exe de la propia prueba (sin firmar) como claude.exe en un perfil temporal; no abre micrófono, altavoz ni UAC"]
    fn unsigned_copy_is_unsigned() {
        let own = std::env::current_exe().expect("exe de la prueba");
        let (_dir, exe) = staged(&own);
        repeat(|| assert_eq!(sig_of(&exe), ClaudeSig::Unsigned));
    }
}
