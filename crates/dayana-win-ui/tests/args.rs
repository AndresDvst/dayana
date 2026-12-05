//! W-06b (tanda A), M1 y D-92: el análisis de los argumentos de `dayana-win-ui`.
//!
//! Contrato: `dayana_win_ui::{parse_args, Mode, UsageError}`.
//! - `parse_args(args: impl IntoIterator<Item = OsString>) -> Result<Args, UsageError>`, sin el
//!   nombre del programa. W-06b C: `Args { mode, launch: Option<LaunchArgs> }` y
//!   `LaunchArgs { handle: NonZeroU64, server_pid: NonZeroU32 }`; `launch` solo existe con
//!   `--window --nonce-handle <n> --server-pid <p>` (lo que lanza el demonio, D3).
//! - `enum Mode { Window, Sudo { id: NonZeroU64 }, Island, ShellOp { op_handle: NonZeroU64 } }` con
//!   `Debug + Clone + PartialEq`.
//! - `UsageError` con `Debug`.
//! - W-08a: `--sudo <id> --nonce-handle <n> --server-pid <p>` es lo que lanza el demonio.
//! - W-10a: `--island --nonce-handle <n> --server-pid <p>` es `Mode::Island` con `launch`; `--island` a
//!   secas es un error de uso, porque a la isla solo la lanza el demonio.

#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

use std::ffi::OsString;
use std::num::{NonZeroU32, NonZeroU64};

use dayana_win_ui::{Args, LaunchArgs, Mode, UsageError, parse_args};

fn parse_full(args: &[&str]) -> Result<Args, UsageError> {
    parse_args(args.iter().map(OsString::from))
}

fn parse(args: &[&str]) -> Result<Mode, UsageError> {
    parse_full(args).map(|a| a.mode)
}

#[allow(clippy::expect_used)] // en pruebas, un id inválido es un error del test
fn sudo(id: u64) -> Mode {
    Mode::Sudo {
        id: NonZeroU64::new(id).expect("id de prueba distinto de cero"),
    }
}

#[allow(clippy::expect_used)] // en pruebas, un handle inválido es un error del test
fn shell_op(handle: u64) -> Mode {
    Mode::ShellOp {
        op_handle: NonZeroU64::new(handle).expect("handle de prueba distinto de cero"),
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
    assert_parses(
        &["--island", "--nonce-handle", "1234", "--server-pid", "4242"],
        Mode::Island,
    );
    assert_parses(&["--shell-op", "--op-handle", "7"], shell_op(7));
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

// ---- W-06b (tanda C), D3: `--window --nonce-handle <n> --server-pid <p>` ----

#[allow(clippy::expect_used)] // en pruebas, un valor inválido es un error del test
fn launch(handle: u64, pid: u32) -> Option<LaunchArgs> {
    Some(LaunchArgs {
        handle: NonZeroU64::new(handle).expect("handle de prueba distinto de cero"),
        server_pid: NonZeroU32::new(pid).expect("pid de prueba distinto de cero"),
    })
}

#[test]
fn window_launched_by_the_daemon_carries_the_handle_and_the_server_pid() {
    let args = parse_full(&["--window", "--nonce-handle", "1234", "--server-pid", "4242"])
        .expect("lo que lanza el demonio");
    assert_eq!(args.mode, Mode::Window);
    assert_eq!(args.launch, launch(1234, 4242));

    // Los límites: el mayor handle y el mayor PID.
    let args = parse_full(&[
        "--window",
        "--nonce-handle",
        "18446744073709551615",
        "--server-pid",
        "4294967295",
    ])
    .expect("los máximos");
    assert_eq!(args.launch, launch(u64::MAX, u32::MAX));
}

#[test]
fn a_bare_window_is_still_the_start_menu_launch_without_a_launch() {
    // Desde Inicio no hay demonio que lance: ni handle ni PID.
    let args = parse_full(&["--window"]).expect("Inicio");
    assert_eq!(args.mode, Mode::Window);
    assert_eq!(args.launch, None);
    // Los demás modos tampoco llevan `launch`.
    let args = parse_full(&["--shell-op", "--op-handle", "9"]).expect("--shell-op");
    assert_eq!((args.mode, args.launch), (shell_op(9), None));
    let args = parse_full(&["--sudo", "5"]).expect("--sudo 5");
    assert_eq!((args.mode, args.launch), (sudo(5), None));
}

/// W-08a: la ventana `--sudo` que lanza el demonio lleva su id, el *handle* del *nonce* y el PID.
#[test]
fn the_sudo_window_launched_by_the_daemon_carries_its_id_handle_and_server_pid() {
    let args = parse_full(&[
        "--sudo",
        "7",
        "--nonce-handle",
        "1234",
        "--server-pid",
        "4242",
    ])
    .expect("lo que lanza el demonio");
    assert_eq!((args.mode, args.launch), (sudo(7), launch(1234, 4242)));
    for bad in [
        [
            "--sudo",
            "0",
            "--nonce-handle",
            "1234",
            "--server-pid",
            "4242",
        ],
        ["--sudo", "7", "--nonce-handle", "0", "--server-pid", "4242"],
        ["--sudo", "7", "--nonce-handle", "1234", "--server-pid", "0"],
        [
            "--sudo",
            "7",
            "--server-pid",
            "4242",
            "--nonce-handle",
            "1234",
        ],
    ] {
        assert_usage_error(&bad);
    }
    assert_usage_error(&["--sudo", "7", "--nonce-handle", "1234"]);
}

#[test]
fn a_bad_handle_or_pid_is_an_error() {
    let bad_values: &[&str] = &[
        "", "0", "+5", "-5", " 5", "5 ", "abc", "0x10", // Dígitos que no son ASCII.
        "٣", "５",
    ];
    for v in bad_values {
        assert_usage_error(&["--window", "--nonce-handle", v, "--server-pid", "4242"]);
        assert_usage_error(&["--window", "--nonce-handle", "1234", "--server-pid", v]);
    }
    // Desbordados: el handle no cabe en u64 y el PID no cabe en u32.
    assert_usage_error(&[
        "--window",
        "--nonce-handle",
        "18446744073709551616",
        "--server-pid",
        "4242",
    ]);
    assert_usage_error(&[
        "--window",
        "--nonce-handle",
        "1234",
        "--server-pid",
        "4294967296",
    ]);
}

#[test]
fn a_launch_needs_both_values_and_each_only_once() {
    let bad: &[&[&str]] = &[
        &["--window", "--nonce-handle", "1234"],
        &["--window", "--server-pid", "4242"],
        &["--window", "--nonce-handle"],
        &["--window", "--nonce-handle", "1234", "--server-pid"],
        &["--nonce-handle", "1234", "--server-pid", "4242"],
        &[
            "--window",
            "--nonce-handle",
            "1",
            "--nonce-handle",
            "2",
            "--server-pid",
            "4242",
        ],
        &[
            "--window",
            "--nonce-handle",
            "1234",
            "--server-pid",
            "4",
            "--server-pid",
            "5",
        ],
        &[
            "--window",
            "--nonce-handle",
            "1234",
            "--server-pid",
            "4242",
            "extra",
        ],
        &["--window", "--nonce-handle=1234", "--server-pid=4242"],
    ];
    for args in bad {
        assert_usage_error(args);
    }
}

#[test]
fn a_launch_cannot_be_mixed_with_another_mode() {
    let bad: &[&[&str]] = &[
        &[
            "--window",
            "--nonce-handle",
            "1234",
            "--server-pid",
            "4242",
            "--island",
        ],
        &[
            "--window",
            "--nonce-handle",
            "1234",
            "--server-pid",
            "4242",
            "--shell-op",
        ],
        &[
            "--window",
            "--nonce-handle",
            "1234",
            "--server-pid",
            "4242",
            "--sudo",
            "5",
        ],
        &[
            "--island",
            "--nonce-handle",
            "1234",
            "--server-pid",
            "4242",
            "--window",
        ],
        &[
            "--island",
            "--nonce-handle",
            "1234",
            "--server-pid",
            "4242",
            "--sudo",
            "5",
        ],
        &[
            "--shell-op",
            "--nonce-handle",
            "1234",
            "--server-pid",
            "4242",
        ],
        &["--sudo", "--nonce-handle", "1234", "--server-pid", "4242"],
        &[
            "--sudo",
            "5",
            "--nonce-handle",
            "1234",
            "--server-pid",
            "4242",
            "--window",
        ],
    ];
    for args in bad {
        assert_usage_error(args);
    }
}

// ---- W-08a: `--shell-op --op-handle <n>` ----

#[test]
fn shell_op_needs_the_op_handle() {
    assert_parses(&["--shell-op", "--op-handle", "1234"], shell_op(1234));
    // El mayor handle.
    assert_parses(
        &["--shell-op", "--op-handle", "18446744073709551615"],
        shell_op(u64::MAX),
    );
    // `--shell-op` a secas, sin handle, es un error de uso.
    assert_usage_error(&["--shell-op"]);
    let bad: &[&[&str]] = &[
        &["--shell-op", "--op-handle"],
        &["--shell-op", "--op-handle", "0"],
        &["--shell-op", "--op-handle", "-1"],
        &["--shell-op", "--op-handle", "+1"],
        &["--shell-op", "--op-handle", "abc"],
        &["--shell-op", "--op-handle", ""],
        &["--shell-op", "--op-handle", "18446744073709551616"],
        &["--shell-op", "--op-handle=1234"],
        &["--shell-op", "--op-handle", "1", "extra"],
    ];
    for args in bad {
        assert_usage_error(args);
    }
}

// ---- W-10a: `--island --nonce-handle <n> --server-pid <p>` ----

#[test]
fn island_launched_by_the_daemon_carries_the_handle_and_the_server_pid() {
    let args = parse_full(&["--island", "--nonce-handle", "1234", "--server-pid", "4242"])
        .expect("lo que lanza el demonio");
    assert_eq!(args.mode, Mode::Island);
    assert_eq!(args.launch, launch(1234, 4242));

    // Los límites: el mayor handle y el mayor PID.
    let args = parse_full(&[
        "--island",
        "--nonce-handle",
        "18446744073709551615",
        "--server-pid",
        "4294967295",
    ])
    .expect("los máximos");
    assert_eq!(args.launch, launch(u64::MAX, u32::MAX));
}

#[test]
fn a_bare_island_is_a_usage_error_because_only_the_daemon_launches_it() {
    assert_usage_error(&["--island"]);
}

#[test]
fn a_bad_island_launch_is_an_error() {
    let bad: &[&[&str]] = &[
        // Cero, negativos, con signo, vacíos, de más o fuera de rango.
        &["--island", "--nonce-handle", "0", "--server-pid", "4242"],
        &["--island", "--nonce-handle", "1234", "--server-pid", "0"],
        &["--island", "--nonce-handle", "-1", "--server-pid", "4242"],
        &["--island", "--nonce-handle", "+1", "--server-pid", "4242"],
        &["--island", "--nonce-handle", "", "--server-pid", "4242"],
        &[
            "--island",
            "--nonce-handle",
            "1234",
            "--server-pid",
            "4294967296",
        ],
        // Incompleto, en otro orden, repetido o pegado con `=`.
        &["--island", "--nonce-handle", "1234"],
        &["--island", "--server-pid", "4242"],
        &["--island", "--server-pid", "4242", "--nonce-handle", "1234"],
        &[
            "--island",
            "--nonce-handle",
            "1",
            "--nonce-handle",
            "2",
            "--server-pid",
            "4242",
        ],
        &["--island", "--nonce-handle=1234", "--server-pid=4242"],
    ];
    for args in bad {
        assert_usage_error(args);
    }
}
