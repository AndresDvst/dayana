//! MB-06: el validador de nombres de voz es público y es el mismo de `piper_voice`.
// CONTRATO nuevo, en `dayana_common::config`:
// - `pub fn is_voice_name(name: &str) -> bool`: la regla de `piper_voice` (1 a 64 caracteres de
//   `[A-Za-z0-9._-]`, ni «.» ni «..»).

use dayana_common::config::{MAX_FILE_NAME_LEN, VoiceConfig, is_voice_name};

#[test]
fn is_voice_name_accepts_real_voice_names() {
    let largo = "a".repeat(MAX_FILE_NAME_LEN);
    for ok in [
        "es_AR-daniela-high",
        "a",
        "Voz_2.1-x",
        ".oculta",
        largo.as_str(),
    ] {
        assert!(is_voice_name(ok), "{ok:?}");
    }
}

#[test]
fn is_voice_name_rejects_paths_and_odd_names() {
    let largo = "a".repeat(MAX_FILE_NAME_LEN + 1);
    for bad in [
        "",
        ".",
        "..",
        "../x",
        "a/b",
        "a\\b",
        "a b",
        "a\0b",
        "voz\n",
        "ñandú",
        "voz😀",
        largo.as_str(),
    ] {
        assert!(!is_voice_name(bad), "{bad:?}");
    }
}

#[test]
fn is_voice_name_agrees_with_with_piper_voice() {
    for name in ["es_ES-davefx-medium", "..", "a/b", "", "x.y"] {
        assert_eq!(
            is_voice_name(name),
            VoiceConfig::default().with_piper_voice(name).is_ok(),
            "{name:?}"
        );
    }
}
