#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

//! W-13a (CC-05, D-88): la salida de `dayana --detect`, en `dayana_common::detect`.
//!
//! CONTRATO que fijan estas pruebas:
//! - `desktop_value(os, xdg)`: «windows» en Windows; si no, `XDG_CURRENT_DESKTOP` solo si no está
//!   vacío y todo son `[A-Za-z0-9:_.-]`; si no, «unknown». Es una frontera de confianza: la salida
//!   es `clave=valor` por líneas y un `\n` o un `=` colaría claves.
//! - `render(os, desktop, ram, sids)`: líneas `clave=valor` en orden fijo: `os`, `desktop`,
//!   `ram_total_mb`, `ram_avail_mb` y `ram_advice`; con SID, después `marker_sid` y `user_sid`.
//! - `run()`: lo real. En Windows lleva además los dos SID (el del token, no el de `USERNAME`).

use std::ffi::OsStr;

use dayana_common::detect::{desktop_value, render};
use dayana_common::ram::RamInfo;

const RAM: RamInfo = RamInfo {
    total_mb: 7_900,
    avail_mb: 3_100,
};

#[test]
fn render_writes_the_five_keys_in_a_fixed_order() {
    assert_eq!(
        render("linux", "GNOME", RAM, None),
        "os=linux\ndesktop=GNOME\nram_total_mb=7900\nram_avail_mb=3100\nram_advice=ok\n"
    );
}

#[test]
fn render_advice_follows_the_total_not_the_available() {
    for (total_mb, want) in [(1_999, "confirm2g"), (3_000, "warn4g"), (4_096, "ok")] {
        let ram = RamInfo {
            total_mb,
            avail_mb: 100,
        };
        let text = render("linux", "unknown", ram, None);
        assert!(
            text.ends_with(&format!("ram_advice={want}\n")),
            "{total_mb}: {text}"
        );
    }
}

#[test]
fn render_with_sids_adds_marker_and_user_at_the_end() {
    assert_eq!(
        render(
            "windows",
            "windows",
            RAM,
            Some(("S-1-5-21-1-2-3-1000", "S-1-5-21-1-2-3-1001"))
        ),
        "os=windows\ndesktop=windows\nram_total_mb=7900\nram_avail_mb=3100\nram_advice=ok\n\
         marker_sid=S-1-5-21-1-2-3-1000\nuser_sid=S-1-5-21-1-2-3-1001\n"
    );
}

#[test]
fn desktop_comes_from_xdg_only_if_it_is_plain() {
    let some = |s: &'static str| Some(OsStr::new(s));
    for (xdg, want) in [
        (some("GNOME"), "GNOME"),
        (some("ubuntu:GNOME"), "ubuntu:GNOME"),
        (some("X-Cinnamon"), "X-Cinnamon"),
        (some("a_b.c"), "a_b.c"),
        (None, "unknown"),
        (some(""), "unknown"),
        (some("GNOME\nos=x"), "unknown"),
        (some("GNOME\r"), "unknown"),
        (some("a=b"), "unknown"),
        (some("con espacio"), "unknown"),
        (some("Gnomé"), "unknown"),
    ] {
        assert_eq!(desktop_value("linux", xdg), want, "{xdg:?}");
    }
}

#[test]
fn a_value_that_is_not_utf8_is_unknown() {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let raw = OsStr::from_bytes(b"GNOME\xff");
        assert_eq!(desktop_value("linux", Some(raw)), "unknown");
    }
}

#[test]
fn on_windows_the_desktop_is_windows_whatever_the_variable_says() {
    assert_eq!(desktop_value("windows", None), "windows");
    assert_eq!(
        desktop_value("windows", Some(OsStr::new("GNOME"))),
        "windows"
    );
}

#[cfg(windows)]
#[test]
fn run_has_the_marker_and_the_token_sid() {
    let text = dayana_common::detect::run().expect("detect");
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 7, "{text}");
    assert_eq!(lines[0], "os=windows");
    assert_eq!(lines[1], "desktop=windows");
    assert_eq!(
        lines[5],
        format!("marker_sid={}", dayana_win32::MARKER_SID),
        "{text}"
    );
    assert_eq!(
        lines[6],
        format!(
            "user_sid={}",
            dayana_win32::current_user_sid().expect("sid del token")
        ),
        "{text}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn run_on_linux_has_five_lines_and_no_sids() {
    let text = dayana_common::detect::run().expect("detect");
    assert_eq!(text.lines().count(), 5, "{text}");
    assert!(text.starts_with("os=linux\ndesktop="), "{text}");
    assert!(!text.contains("sid="), "{text}");
}
