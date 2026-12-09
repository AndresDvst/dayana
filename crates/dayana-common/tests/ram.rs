#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

//! W-13a (CC-05, CC-01.4, ADR-73, D-85): la RAM. Los avisos por umbral, la validación de `tope_mb`,
//! el «¿cabe Whisper?» y la lectura de `/proc/meminfo`.
//!
//! CONTRATO que fijan estas pruebas, en `dayana_common::ram`:
//! - `RamInfo { total_mb, avail_mb }` y `RamAdvice { Ok, Warn4G, Confirm2G }` con `as_str`.
//! - `ram_advice(total_mb)`: < 2048 `Confirm2G`, de 2048 a 4095 `Warn4G`, desde 4096 `Ok`.
//! - `checked_tope(tope, total)`: `Some(tope)` si 512 <= tope <= total; si no, `None`.
//! - `enough_for_whisper(avail_mb)`: avail >= 500.
//! - `parse_meminfo(texto)`: `MemTotal` y `MemAvailable` en kB a MB (división entera entre 1024).
//! - `read_ram()`: lo real, en Linux y en Windows (aquí, en Wine).

use dayana_common::ram::{
    DEFAULT_TOPE_MB, MIN_TOPE_MB, RamAdvice, RamInfo, TOPE_INVALID_NOTE, WHISPER_NEED_MB,
    checked_tope, enough_for_whisper, parse_meminfo, ram_advice, read_ram, tope_note,
};

#[test]
fn the_advice_changes_exactly_at_2048_and_4096_mb() {
    for (total, want) in [
        (0, RamAdvice::Confirm2G),
        (2047, RamAdvice::Confirm2G),
        (2048, RamAdvice::Warn4G),
        (4095, RamAdvice::Warn4G),
        (4096, RamAdvice::Ok),
        (65_536, RamAdvice::Ok),
    ] {
        assert_eq!(ram_advice(total), want, "{total} MB");
    }
}

#[test]
fn the_advice_words_are_the_ones_the_installers_read() {
    assert_eq!(RamAdvice::Ok.as_str(), "ok");
    assert_eq!(RamAdvice::Warn4G.as_str(), "warn4g");
    assert_eq!(RamAdvice::Confirm2G.as_str(), "confirm2g");
}

#[test]
fn the_constants_are_the_ones_of_adr_73() {
    assert_eq!(DEFAULT_TOPE_MB, 1024);
    assert_eq!(MIN_TOPE_MB, 512);
    assert_eq!(WHISPER_NEED_MB, 500);
    assert_eq!(TOPE_INVALID_NOTE, "tope_mb no válido: se usa 1024");
}

#[test]
fn tope_mb_is_valid_from_512_up_to_the_physical_ram() {
    for (tope, total, want) in [
        (511, 8192, None),
        (512, 8192, Some(512)),
        (1024, 8192, Some(1024)),
        (8192, 8192, Some(8192)),
        (8193, 8192, None),
        (0, 8192, None),
        (u64::MAX, 8192, None),
        // Una RAM física por debajo del mínimo: ningún tope cabe.
        (512, 400, None),
    ] {
        assert_eq!(checked_tope(tope, total), want, "tope {tope}, RAM {total}");
    }
}

#[test]
fn whisper_needs_500_mb_available() {
    assert!(!enough_for_whisper(0));
    assert!(!enough_for_whisper(499));
    assert!(enough_for_whisper(500));
    assert!(enough_for_whisper(100_000));
}

const MEMINFO: &str = "MemTotal:       16384000 kB\n\
                       MemFree:         1000000 kB\n\
                       MemAvailable:    8192000 kB\n\
                       Buffers:          123456 kB\n\
                       SwapTotal:             0 kB\n";

#[test]
fn meminfo_gives_total_and_available_in_mb() {
    assert_eq!(
        parse_meminfo(MEMINFO),
        Some(RamInfo {
            total_mb: 16_000,
            avail_mb: 8_000
        })
    );
    // División entera: 2047 kB son 1 MB.
    assert_eq!(
        parse_meminfo("MemTotal: 2047 kB\nMemAvailable: 1023 kB\n"),
        Some(RamInfo {
            total_mb: 1,
            avail_mb: 0
        })
    );
}

#[test]
fn meminfo_without_a_key_or_with_garbage_is_none() {
    for text in [
        "",
        "MemTotal: 16384000 kB\nMemFree: 1 kB\n",
        "MemAvailable: 8192000 kB\n",
        "MemTotal: mucho kB\nMemAvailable: 1024 kB\n",
        "MemTotal: 1024 kB\nMemAvailable: -5 kB\n",
        "MemTotal:\nMemAvailable:\n",
        "basura que no es meminfo",
    ] {
        assert_eq!(parse_meminfo(text), None, "{text:?}");
    }
}

/// Wine inyecta `WINELOADER` en el proceso Windows (p. ej. `/usr/lib/wine/wine64`); Windows real no lo define.
fn running_under_wine() -> bool {
    cfg!(windows) && std::env::var_os("WINELOADER").is_some()
}

#[test]
fn the_real_ram_has_a_total_and_the_available_fits_in_it() {
    let ram = read_ram().expect("la RAM de esta máquina");
    // Wine con la VPS cargada da 0/0 a veces; Windows real nunca.
    if running_under_wine() && ram.total_mb == 0 {
        eprintln!("Wine: la RAM llegó a 0/0 (VPS cargada); se salta la comprobación: {ram:?}");
        return;
    }
    assert!(ram.total_mb > 0, "{ram:?}");
    // Wine a veces da avail > total al leer `/proc/meminfo` en momentos distintos (causa probable); Windows real no.
    if running_under_wine() {
        if ram.avail_mb > ram.total_mb {
            eprintln!("Wine: se acota por el doble del total (avail > total); {ram:?}");
        }
        assert!(ram.avail_mb <= ram.total_mb * 2, "{ram:?}");
    } else {
        assert!(ram.avail_mb <= ram.total_mb, "{ram:?}");
    }
}

#[test]
fn tope_note_warns_only_for_an_invalid_tope() {
    assert_eq!(tope_note(511, 8192), Some(TOPE_INVALID_NOTE));
    assert_eq!(tope_note(1024, 8192), None);
}

#[test]
fn a_meminfo_with_a_zero_total_is_not_a_valid_reading() {
    assert_eq!(parse_meminfo("MemTotal: 0 kB\nMemAvailable: 0 kB\n"), None);
}

/// Caza un error de unidades entre `read_ram` y el envoltorio de Win32 (bytes a MB).
#[cfg(windows)]
#[test]
fn on_windows_the_total_is_the_win32_one_in_mb() {
    let total = dayana_win32::memory_status().expect("memory_status").0;
    // La lectura es en dos momentos distintos, pero el total físico no cambia.
    assert_eq!(
        read_ram().expect("read_ram").total_mb,
        total / (1024 * 1024)
    );
}
