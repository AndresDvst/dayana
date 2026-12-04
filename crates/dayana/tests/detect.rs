#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

//! W-13a (CC-05, D-88): `dayana --detect` con el binario real. Sin `HOME`, sin configuración y sin
//! el demonio: `install.sh` y `install.ps1` lo llaman recién compilado. La salida son líneas
//! `clave=valor` en orden fijo (`os`, `desktop`, `ram_total_mb`, `ram_avail_mb`, `ram_advice` y, en
//! Windows, `marker_sid` y `user_sid`).

use std::process::{Command, Output};

/// El binario con el entorno vacío, más lo que pida la prueba. Un `dayana` de corta vida, que se
/// espera aquí mismo: ningún `sweep` corre en estas pruebas.
#[allow(clippy::disallowed_methods)]
fn run(args: &[&str], envs: &[(&str, &str)]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_dayana"))
        .args(args)
        .env_clear()
        .envs(envs.iter().copied())
        .output()
        .expect("lanzar dayana")
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn stdout(out: &Output) -> String {
    String::from_utf8(out.stdout.clone()).expect("stdout en UTF-8")
}

/// Las líneas de `clave=valor`, comprobando que cada una tiene su clave y su valor.
fn pairs(text: &str) -> Vec<(String, String)> {
    text.lines()
        .map(|l| {
            let (k, v) = l
                .split_once('=')
                .unwrap_or_else(|| panic!("sin «=»: {l:?}"));
            (k.to_owned(), v.to_owned())
        })
        .collect()
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;

    #[test]
    fn detect_without_home_prints_five_lines_and_exits_zero() {
        let out = run(&["--detect"], &[("XDG_CURRENT_DESKTOP", "GNOME")]);
        assert!(out.status.success(), "{:?} {}", out.status, stderr(&out));
        let text = stdout(&out);
        assert!(
            text.starts_with("os=linux\ndesktop=GNOME\nram_total_mb="),
            "{text}"
        );
        assert!(text.ends_with('\n'), "{text}");
        let lines = pairs(&text);
        let keys: Vec<&str> = lines.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(
            keys,
            [
                "os",
                "desktop",
                "ram_total_mb",
                "ram_avail_mb",
                "ram_advice"
            ],
            "{text}"
        );
        let total: u64 = lines[2].1.parse().expect("total numérico");
        let avail: u64 = lines[3].1.parse().expect("disponible numérico");
        assert!(total > 0 && avail <= total, "{text}");
        assert!(
            ["ok", "warn4g", "confirm2g"].contains(&lines[4].1.as_str()),
            "{text}"
        );
    }

    #[test]
    fn the_desktop_is_the_one_in_the_environment() {
        let out = run(&["--detect"], &[("XDG_CURRENT_DESKTOP", "KDE")]);
        assert!(out.status.success());
        assert!(stdout(&out).contains("\ndesktop=KDE\n"));
        let out = run(&["--detect"], &[]);
        assert!(out.status.success());
        assert!(stdout(&out).contains("\ndesktop=unknown\n"));
    }

    #[test]
    fn a_desktop_with_a_newline_cannot_inject_keys() {
        let out = run(
            &["--detect"],
            &[("XDG_CURRENT_DESKTOP", "GNOME\nram_advice=ok")],
        );
        assert!(out.status.success());
        let text = stdout(&out);
        assert!(text.contains("\ndesktop=unknown\n"), "{text}");
        assert_eq!(text.lines().count(), 5, "{text}");
    }

    #[test]
    fn detect_writes_nothing_to_stderr_and_needs_no_config() {
        let out = run(&["--detect"], &[("XDG_CURRENT_DESKTOP", "GNOME")]);
        assert!(out.status.success());
        assert!(out.stderr.is_empty(), "{}", stderr(&out));
    }
}

#[cfg(windows)]
mod windows {
    use super::*;

    #[test]
    fn detect_prints_seven_lines_with_both_sids() {
        let out = run(&["--detect"], &[]);
        assert!(out.status.success(), "{:?} {}", out.status, stderr(&out));
        let text = stdout(&out);
        let lines = pairs(&text);
        let keys: Vec<&str> = lines.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(
            keys,
            [
                "os",
                "desktop",
                "ram_total_mb",
                "ram_avail_mb",
                "ram_advice",
                "marker_sid",
                "user_sid"
            ],
            "{text}"
        );
        assert_eq!(lines[0].1, "windows");
        assert_eq!(lines[1].1, "windows");
        assert!(lines[5].1.starts_with("S-1-5-21-"), "{text}");
        assert!(lines[6].1.starts_with("S-1-5-"), "{text}");
        assert_ne!(lines[5].1, lines[6].1, "{text}");
    }

    /// W-08c: los SID salen del token, no del entorno (el instalador no puede fiarse de `USERNAME`).
    #[test]
    fn the_sids_do_not_depend_on_the_user_environment() {
        let sids = |envs: &[(&str, &str)]| {
            let out = run(&["--detect"], envs);
            assert!(out.status.success(), "{:?} {}", out.status, stderr(&out));
            let text = stdout(&out);
            let lines = pairs(&text);
            assert!(lines.len() >= 7, "{text}");
            (lines[5].1.clone(), lines[6].1.clone())
        };
        let clean = sids(&[]);
        let changed = sids(&[
            ("USERNAME", "otra-persona"),
            ("USERDOMAIN", "OTRO-DOMINIO"),
            ("USERPROFILE", "C:\\Users\\otra-persona"),
            ("USERDOMAIN_ROAMINGPROFILE", "OTRO-DOMINIO"),
        ]);
        assert_eq!(clean, changed);
    }
}

/// `--detect` no admite nada más: lo rechaza `parse_daemon_args` como un error de uso.
#[test]
fn detect_with_an_extra_argument_is_a_usage_error() {
    let out = run(&["--detect", "extra"], &[]);
    assert!(!out.status.success(), "{:?}", out.status);
    assert!(
        !stdout(&out).contains("ram_total_mb"),
        "no debe detectar: {}",
        stdout(&out)
    );
}
