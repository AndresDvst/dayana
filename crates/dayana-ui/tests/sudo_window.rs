//! F2-U12: partes puras de la ventana de `sudo` (RF-05.5). Sin GTK ni D-Bus.
#![cfg(target_os = "linux")]

use std::num::NonZeroU64;
use std::time::Duration;

use dayana_ui::{
    ClientError, Command, RUN_DELAY, WindowAction, decision_for, expiry_text, is_own_sudo,
    one_line, packages_heading, packages_note, parse_args, run_enabled,
};

fn parse(args: &[&str]) -> Result<Command, ClientError> {
    parse_args(args.iter().map(|s| s.to_string()))
}

#[allow(clippy::expect_used)] // en pruebas, un id inválido es un error del test
fn sudo(id: u64) -> Command {
    Command::Sudo {
        id: NonZeroU64::new(id).expect("id de prueba distinto de cero"),
    }
}

#[test]
fn sudo_parses_valid_ids() {
    assert_eq!(parse(&["--sudo", "1"]), Ok(sudo(1)));
    assert_eq!(
        parse(&["--sudo", "18446744073709551615"]),
        Ok(sudo(u64::MAX))
    );
    assert_eq!(parse(&["--sudo", "007"]), Ok(sudo(7)));
}

#[test]
fn sudo_rejects_bad_usage() {
    let bad: &[&[&str]] = &[
        &["--sudo"],
        &["--sudo", "0"],
        &["--sudo", "abc"],
        &["--sudo", "+5"],
        &["--sudo", "-5"],
        &["--sudo", " 5"],
        &["--sudo", "5 "],
        &["--sudo", "٣"],
        &["--sudo", "18446744073709551616"],
        &["--sudo", "5", "x"],
        &["--sudo", "5", "--new"],
        &["--sudo", ""],
    ];
    for args in bad {
        assert_eq!(parse(args), Err(ClientError::Usage), "{args:?}");
    }
}

#[test]
fn send_still_works() {
    assert_eq!(
        parse(&["--send", "hola"]),
        Ok(Command::Send {
            text: "hola".into(),
            new_session: false
        })
    );
}

#[test]
fn run_delay_is_one_and_a_half_seconds() {
    assert_eq!(RUN_DELAY, Duration::from_millis(1500));
}

#[test]
fn run_is_disabled_before_the_delay() {
    assert!(!run_enabled(Duration::ZERO));
    assert!(!run_enabled(Duration::from_millis(1499)));
}

#[test]
fn run_is_enabled_from_the_delay() {
    assert!(run_enabled(Duration::from_millis(1500)));
    assert!(run_enabled(Duration::from_secs(10)));
    assert!(run_enabled(Duration::MAX));
}

#[test]
fn expiry_formats_minutes_and_seconds() {
    let now = 1_000;
    for (left, text) in [
        (300, "Caduca en 5:00"),
        (299, "Caduca en 4:59"),
        (61, "Caduca en 1:01"),
        (59, "Caduca en 0:59"),
        (0, "Caduca en 0:00"),
        (-10, "Caduca en 0:00"),
    ] {
        assert_eq!(expiry_text(now + left, now), text, "restante {left}");
    }
}

#[test]
fn expiry_does_not_overflow() {
    let far = expiry_text(i64::MAX, 0);
    assert!(far.starts_with("Caduca en "));
    assert_ne!(far, "Caduca en 0:00");
    assert_eq!(expiry_text(i64::MIN, i64::MAX), "Caduca en 0:00");
    // `0 - i64::MIN` no cabe: se satura al máximo, nunca da la vuelta a un número negativo.
    let saturated = expiry_text(0, i64::MIN);
    assert!(saturated.starts_with("Caduca en "), "{saturated}");
    assert_ne!(saturated, "Caduca en 0:00");
}

#[test]
fn expiry_in_reverse_order_is_zero() {
    // TD MEDIO-1: los argumentos cruzados (ahora, caducidad) dan un resto negativo → 0:00.
    let (now, expires_at) = (1_000, 1_300);
    assert_eq!(expiry_text(now, expires_at), "Caduca en 0:00");
}

#[test]
fn expiry_counts_minutes_past_sixty() {
    let now = 1_000;
    assert_eq!(expiry_text(now + 3600, now), "Caduca en 60:00");
}

#[test]
fn one_line_flattens_whitespace() {
    assert_eq!(one_line("a\nb\tc"), "a b c");
}

#[test]
fn one_line_strips_controls_and_bidi() {
    assert_eq!(one_line("\u{202E}x\u{1b}[31m"), "x[31m");
    assert_eq!(one_line("a\rb"), "ab");
}

#[test]
fn one_line_strips_line_separators_nel_and_bidi_isolates() {
    // U+2028, U+2029 y NEL cortarían la línea; U+2066 abre un aislante bidi.
    assert_eq!(one_line("a\u{2028}b\u{2029}c\u{0085}d\u{2066}e"), "abcde");
}

#[test]
fn one_line_keeps_normal_text() {
    let cmd = "/usr/bin/apt-get install -y wl-clipboard";
    assert_eq!(one_line(cmd), cmd);
}

#[test]
fn heading_for_install() {
    assert_eq!(
        packages_heading("/usr/bin/apt-get install -y wl-clipboard"),
        "Qué va a instalar"
    );
}

#[test]
fn heading_for_remove_and_purge() {
    assert_eq!(
        packages_heading("/usr/bin/apt -y purge foo"),
        "Qué va a quitar"
    );
    assert_eq!(
        packages_heading("/usr/bin/apt-get remove foo"),
        "Qué va a quitar"
    );
}

#[test]
fn heading_ignores_extra_spaces_and_tabs() {
    assert_eq!(
        packages_heading("/usr/bin/apt-get  \t install x"),
        "Qué va a instalar"
    );
}

#[test]
fn heading_uses_the_first_verb() {
    // Como el demonio: lo que sigue al primer verbo son paquetes, aunque uno se llame `remove`.
    assert_eq!(
        packages_heading("/usr/bin/apt-get install remove"),
        "Qué va a instalar"
    );
}

#[test]
fn heading_defaults_to_packages() {
    assert_eq!(packages_heading("/usr/bin/systemctl restart x"), "Paquetes");
    assert_eq!(packages_heading(""), "Paquetes");
}

#[test]
fn heading_ignores_program_named_like_the_verb() {
    assert_eq!(packages_heading("/usr/bin/install x"), "Paquetes");
}

#[test]
fn note_singular_and_plural() {
    assert_eq!(packages_note(1), "1 paquete · sacado del propio comando");
    assert_eq!(packages_note(2), "2 paquetes · sacados del propio comando");
}

#[test]
fn note_zero_does_not_panic() {
    assert_eq!(packages_note(0), "0 paquetes · sacados del propio comando");
}

#[test]
#[allow(clippy::expect_used)] // en pruebas, un id inválido es un error del test
fn own_sudo_only_matches_id_and_kind() {
    let own = NonZeroU64::new(5).expect("distinto de cero");
    assert!(is_own_sudo(5, "sudo", own));
    assert!(!is_own_sudo(0, "sudo", own));
    assert!(!is_own_sudo(6, "sudo", own));
    assert!(!is_own_sudo(5, "normal", own));
    assert!(!is_own_sudo(5, "SUDO", own));
}

// ---- decision_for (SEC M1 y PT MEDIO-1 de F2-U12) ----

const LONG: Duration = Duration::from_secs(10);

#[test]
fn cancel_and_close_always_reject() {
    for action in [WindowAction::Cancel, WindowAction::Close] {
        for active in [false, true] {
            for since in [None, Some(Duration::ZERO), Some(RUN_DELAY), Some(LONG)] {
                assert_eq!(
                    decision_for(action, active, since),
                    Some(false),
                    "{action:?} activa={active} desde={since:?}"
                );
            }
        }
    }
}

#[test]
fn run_does_nothing_while_the_window_is_not_active() {
    for since in [None, Some(RUN_DELAY), Some(LONG)] {
        assert_eq!(
            decision_for(WindowAction::Run, false, since),
            None,
            "desde={since:?}"
        );
    }
}

#[test]
fn run_does_nothing_without_an_activation_instant() {
    assert_eq!(decision_for(WindowAction::Run, true, None), None);
}

#[test]
fn run_does_nothing_before_the_delay_since_activation() {
    assert_eq!(
        decision_for(WindowAction::Run, true, Some(Duration::ZERO)),
        None
    );
    assert_eq!(
        decision_for(WindowAction::Run, true, Some(Duration::from_millis(1499))),
        None
    );
}

#[test]
fn run_approves_from_the_delay_with_the_window_active() {
    assert_eq!(
        decision_for(WindowAction::Run, true, Some(Duration::from_millis(1500))),
        Some(true)
    );
    assert_eq!(
        decision_for(WindowAction::Run, true, Some(LONG)),
        Some(true)
    );
}
