//! W-06b (tanda A), M1 y D-92: el análisis de los argumentos de `dayana-win-ui`.
//!
//! Contrato: `dayana_win_ui::{parse_args, supported, Mode, UsageError}`.
//! - `parse_args(args: impl IntoIterator<Item = OsString>) -> Result<Mode, UsageError>`, sin el
//!   nombre del programa.
//! - `enum Mode { Window, Sudo { id: NonZeroU64 }, Island, ShellOp }` con `Debug + Clone + PartialEq`.
//! - `UsageError` con `Debug`.
//! - `supported(&Mode) -> Result<(), UsageError>`: en W-06b solo `Window` (falla cerrado).

use std::ffi::OsString;
use std::num::NonZeroU64;

use dayana_win_ui::{Mode, UsageError, parse_args, supported};

fn parse(args: &[&str]) -> Result<Mode, UsageError> {
    parse_args(args.iter().map(OsString::from))
}

#[allow(clippy::expect_used)] // en pruebas, un id inválido es un error del test
fn sudo(id: u64) -> Mode {
    Mode::Sudo {
        id: NonZeroU64::new(id).expect("id de prueba distinto de cero"),
    }
}

/// Como `assert_eq!` sobre el `Result`, sin exigir `PartialEq` a `UsageError`.
fn assert_parses(args: &[&str], want: Mode) {
    match parse(args) {
        Ok(got) => assert_eq!(got, want, "{args:?}"),
        Err(e) => panic!("{args:?} debía dar {want:?}, dio el error {e:?}"),
    }
}

fn assert_usage_error(args: &[&str]) {
    if let Ok(mode) = parse(args) {
        panic!("{args:?} debía ser un error de uso, dio {mode:?}");
    }
}

#[test]
fn each_mode_parses() {
    assert_parses(&["--window"], Mode::Window);
    assert_parses(&["--island"], Mode::Island);
    assert_parses(&["--shell-op"], Mode::ShellOp);
}

#[test]
fn sudo_parses_valid_ids() {
    assert_parses(&["--sudo", "1"], sudo(1));
    assert_parses(&["--sudo", "42"], sudo(42));
    assert_parses(&["--sudo", "18446744073709551615"], sudo(u64::MAX));
    assert_parses(&["--sudo", "007"], sudo(7));
}

#[test]
fn sudo_rejects_bad_ids() {
    let bad: &[&[&str]] = &[
        &["--sudo"],
        &["--sudo", "0"],
        &["--sudo", "-1"],
        &["--sudo", "+1"],
        &["--sudo", "abc"],
        &["--sudo", " 5"],
        &["--sudo", "5 "],
        &["--sudo", "٣"],
        &["--sudo", ""],
        // No cabe en un u64.
        &["--sudo", "18446744073709551616"],
        &["--sudo", "99999999999999999999"],
    ];
    for args in bad {
        assert_usage_error(args);
    }
}

#[test]
fn no_arguments_is_an_error() {
    // El acceso directo de Inicio siempre pasa `--window` (M1): sin nada no se adivina un modo.
    assert_usage_error(&[]);
}

#[test]
fn unknown_repeated_and_extra_arguments_are_errors() {
    let bad: &[&[&str]] = &[
        &["--foo"],
        &["window"],
        &["--Window"],
        &["--window=1"],
        &["--sudo=5"],
        &[""],
        &["--window", "--window"],
        &["--island", "--island"],
        &["--window", "--island"],
        &["--window", "extra"],
        &["--island", "x"],
        &["--shell-op", "x"],
        &["--sudo", "5", "x"],
        &["--sudo", "5", "6"],
        &["--sudo", "5", "--window"],
        &["--sudo", "5", "--sudo", "5"],
        &["--window", "--sudo", "5"],
        &["extra", "--window"],
    ];
    for args in bad {
        assert_usage_error(args);
    }
}

#[test]
fn a_non_utf8_argument_is_an_error() {
    #[cfg(unix)]
    let bad = {
        use std::os::unix::ffi::OsStringExt;
        OsString::from_vec(vec![b'-', b'-', 0xFF, 0xFE])
    };
    #[cfg(windows)]
    let bad = {
        use std::os::windows::ffi::OsStringExt;
        // Un sustituto suelto no es UTF-16 válido.
        OsString::from_wide(&[0x2D, 0x2D, 0xD800])
    };
    assert!(parse_args([bad]).is_err());

    // También como id de `--sudo`.
    #[cfg(unix)]
    let bad_id = {
        use std::os::unix::ffi::OsStringExt;
        OsString::from_vec(vec![b'4', 0xFF])
    };
    #[cfg(windows)]
    let bad_id = {
        use std::os::windows::ffi::OsStringExt;
        OsString::from_wide(&[0x34, 0xD800])
    };
    assert!(parse_args([OsString::from("--sudo"), bad_id]).is_err());
}

#[test]
fn only_window_is_supported_in_w06b() {
    assert!(supported(&Mode::Window).is_ok());
    // Falla cerrado: estos modos nunca arrancan la ventana normal.
    assert!(supported(&sudo(1)).is_err());
    assert!(supported(&Mode::Island).is_err());
    assert!(supported(&Mode::ShellOp).is_err());
}
