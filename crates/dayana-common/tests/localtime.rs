#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje
#![allow(clippy::disallowed_methods)] // el hijo es el propio binario de pruebas, sin `reaper` (no hay demonio)

//! F5-U05a (ADR-33, RF-08.10, R-51): horas locales sin `chrono`, con SQLite en memoria.
//!
//! Contrato fijado (RED):
//! - `localtime::day_bounds_utc(from: &str, to: &str) -> Option<DayRange { min, max }>`: `from` y
//!   `to` son `AAAA-MM-DD` reales con `from <= to` (si no, `None`); da la medianoche local de `from`
//!   y la de `to + 1 día`, ambas en RFC 3339 con `Z` y segundos (`2026-11-15T05:00:00Z`).
//! - `localtime::event_time(rfc3339: &str) -> Option<(i64, String)>`: segundos Unix y `HH:MM`
//!   local. Acepta `Z` y desfases (`-05:00`); `None` si no empieza por `AAAA-MM-DDT` o no se
//!   entiende (G2 de U05a, M5).
//!
//! - MB-17d: `localtime::next_local_midnight(now_unix: i64) -> Option<i64>`: la primera medianoche
//!   local ESTRICTAMENTE posterior a `now_unix`, en segundos Unix (la de `now` + 1 día; con el
//!   cambio de hora, el día dura 23 o 25 h). Es lo que usa `CALENDAR_AHEAD` (hasta el fin de hoy).
//!
//! Por qué hay procesos hijos: glibc lee `TZ` una sola vez por proceso (`localtime_r` no llama a
//! `tzset`), así que cambiar `TZ` con `set_var` dentro del mismo proceso no cambia nada (se
//! comprobó). Cada zona corre en un hijo con `TZ` en su entorno: no hace falta `set_var` ni
//! `unsafe`, y las pruebas no chocan entre sí.

use std::process::Command;

use dayana_common::localtime::{
    day_bounds_utc, event_time, next_local_midnight, today, utc_from_unix,
};

const CHILD_ENV: &str = "LOCALTIME_TEST_ZONE";
const T_BOGOTA: i64 = 1_794_754_800; // 2026-11-15T15:00:00Z

fn bounds(from: &str, to: &str) -> (String, String) {
    let r = day_bounds_utc(from, to).expect("rango válido");
    (r.min, r.max)
}

fn at(rfc3339: &str) -> (i64, String) {
    event_time(rfc3339).expect("fecha válida")
}

fn s(a: &str, b: &str) -> (String, String) {
    (a.to_owned(), b.to_owned())
}

/// En Windows, `TZ` va en formato CRT (`COT5` es UTC−5): los nombres IANA son de glibc. Sin horario
/// de verano, porque el CRT le aplica las reglas de EE. UU. (W-11a).
#[cfg(windows)]
const ZONES: &[&str] = &["COT5", "UTC0"];
#[cfg(not(windows))]
const ZONES: &[&str] = &["America/Bogota", "Europe/Madrid", "UTC"];

#[test]
fn local_times_in_three_zones() {
    let exe = std::env::current_exe().expect("exe");
    for zone in ZONES {
        let out = Command::new(&exe)
            .env("TZ", zone)
            .env(CHILD_ENV, zone)
            .args(["--exact", "child_checks", "--test-threads=1"])
            .output()
            .expect("hijo");
        assert!(
            out.status.success(),
            "{zone}: {}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        // Que el hijo de verdad corrió la comprobación (y no la salida temprana).
        assert!(
            String::from_utf8_lossy(&out.stdout).contains("1 passed"),
            "{zone}: el hijo no ejecutó nada"
        );
    }
}

/// Solo hace algo dentro del hijo de `local_times_in_three_zones`.
#[test]
fn child_checks() {
    let Ok(zone) = std::env::var(CHILD_ENV) else {
        return;
    };
    match zone.as_str() {
        "America/Bogota" | "COT5" => {
            assert_eq!(
                bounds("2026-11-15", "2026-11-15"),
                s("2026-11-15T05:00:00Z", "2026-11-16T05:00:00Z")
            );
            // Rango de varios días y cambios de mes y de año.
            assert_eq!(bounds("2026-11-15", "2026-11-17").1, "2026-11-18T05:00:00Z");
            assert_eq!(bounds("2026-11-30", "2026-11-30").1, "2026-12-01T05:00:00Z");
            assert_eq!(bounds("2026-12-31", "2026-12-31").1, "2027-01-01T05:00:00Z");
            // Con desfase y con `Z` sale el mismo instante y la misma hora local.
            assert_eq!(
                at("2026-11-15T10:00:00-05:00"),
                (T_BOGOTA, "10:00".to_owned())
            );
            assert_eq!(at("2026-11-15T15:00:00Z"), (T_BOGOTA, "10:00".to_owned()));
            // 10:00 local → la medianoche siguiente (05:00Z del 16).
            assert_eq!(
                next_local_midnight(T_BOGOTA),
                Some(at("2026-11-16T05:00:00Z").0)
            );
            assert_eq!(next_local_midnight(T_BOGOTA), Some(1_794_805_200));
        }
        "Europe/Madrid" => {
            assert_eq!(
                bounds("2026-11-15", "2026-11-15"),
                s("2026-11-14T23:00:00Z", "2026-11-15T23:00:00Z")
            );
            // Día del cambio de hora de otoño (25 horas): +02:00 a medianoche y +01:00 al acabar.
            assert_eq!(
                bounds("2026-10-25", "2026-10-25"),
                s("2026-10-24T22:00:00Z", "2026-10-25T23:00:00Z")
            );
            // Día del cambio de primavera (23 horas).
            assert_eq!(
                bounds("2026-03-29", "2026-03-29"),
                s("2026-03-28T23:00:00Z", "2026-03-29T22:00:00Z")
            );
            assert_eq!(
                at("2026-11-15T10:00:00-05:00"),
                (T_BOGOTA, "16:00".to_owned())
            );
            // La misma hora de pared (02:30) ocurre dos veces el día del cambio.
            let first = at("2026-10-25T00:30:00Z");
            let second = at("2026-10-25T01:30:00Z");
            assert_eq!(first.1, "02:30");
            assert_eq!(second.1, "02:30");
            assert_eq!(second.0 - first.0, 3600);
            assert_eq!(next_local_midnight(T_BOGOTA), Some(1_794_783_600));
            // Día de 25 h: de las 02:30 (primera) a la medianoche de después hay 20,5 h.
            assert_eq!(
                next_local_midnight(first.0),
                Some(at("2026-10-25T23:00:00Z").0)
            );
            // Justo en la medianoche: la siguiente, no la misma.
            let midnight = at("2026-11-15T23:00:00Z").0;
            assert_eq!(next_local_midnight(midnight), Some(midnight + 86_400));
        }
        "UTC" | "UTC0" => {
            assert_eq!(
                bounds("2026-11-15", "2026-11-15"),
                s("2026-11-15T00:00:00Z", "2026-11-16T00:00:00Z")
            );
            assert_eq!(
                at("2026-11-15T10:00:00-05:00"),
                (T_BOGOTA, "15:00".to_owned())
            );
            assert_eq!(at("2026-11-15T15:00:00Z"), (T_BOGOTA, "15:00".to_owned()));
            assert_eq!(next_local_midnight(T_BOGOTA), Some(1_794_787_200));
        }
        other => panic!("zona no prevista: {other}"),
    }
}

/// No depende de la zona: corre en el proceso de pruebas.
#[test]
fn invalid_days_and_times_are_none() {
    for (from, to) in [
        ("now", "now"),
        ("2461000.5", "2461000.5"),
        ("2026-02-30", "2026-02-30"),
        ("2026-13-01", "2026-13-01"),
        ("2026-11-16", "2026-11-15"),
        ("2026-11-15 ", "2026-11-15"),
        ("2026-11-15T00:00", "2026-11-15"),
        ("2026-1-15", "2026-11-15"),
        ("", ""),
        ("2026-11-15", "2026-11-31"),
    ] {
        assert_eq!(day_bounds_utc(from, to), None, "{from:?}..{to:?}");
    }
    assert!(day_bounds_utc("2026-02-28", "2026-03-01").is_some());
    for bad in [
        "now",
        "2461000.5",
        "",
        "basura",
        "2026-11-15",
        "2026-11-15 10:00:00Z",
        "2026-02-30T10:00:00Z",
        "2026-11-15T25:00:00Z",
    ] {
        assert_eq!(event_time(bad), None, "{bad:?}");
    }
}

/// F5-U05b: `utc_from_unix` (los extremos del sondeo de Calendar) y la forma de `today`. No
/// dependen de la zona.
#[test]
fn unix_seconds_to_utc_and_today_shape() {
    assert_eq!(
        utc_from_unix(T_BOGOTA).as_deref(),
        Some("2026-11-15T15:00:00Z")
    );
    assert_eq!(
        utc_from_unix(T_BOGOTA + 2_400).as_deref(),
        Some("2026-11-15T15:40:00Z")
    );
    assert_eq!(utc_from_unix(0).as_deref(), Some("1970-01-01T00:00:00Z"));
    let day = today().expect("hoy");
    assert!(day_bounds_utc(&day, &day).is_some(), "{day:?}");
}
