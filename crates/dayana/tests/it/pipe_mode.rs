#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

//! W-05 (#32, D5), fase RED: el modo `--pipe` del demonio de Windows. Los argumentos corren en la
//! G1 de Linux; lo que mira el código de `main_windows.rs` es una prueba de texto, porque ese
//! archivo solo se compila en Windows.
//!
//! API que estas pruebas esperan:
//!   `DaemonMode::Pipe` (nuevo; `parse_daemon_args(["--pipe"])` la devuelve y solo así);
//!   `Approvals::from_clock()` también en Windows (ms de `SystemTime`; hoy es solo de Linux).

use std::ffi::OsString;

use dayana::daemon::{DaemonMode, parse_daemon_args};

fn args(list: &[&str]) -> Vec<OsString> {
    list.iter().map(OsString::from).collect()
}

#[test]
fn pipe_alone_is_the_pipe_mode() {
    assert_eq!(
        parse_daemon_args(&args(&["--pipe"])).ok(),
        Some(DaemonMode::Pipe { muted: false })
    );
}

#[test]
fn pipe_combined_with_anything_else_is_a_usage_error() {
    for bad in [
        &["--pipe", "--pipe"][..],
        &["--muted", "--pipe"],
        &["--pipe", "--muted", "--muted"],
        &["--pipe", "--muted", "x"],
        &["--pipe", "--text"],
        &["--text", "--pipe"],
        &["--pipe", "x"],
        &["x", "--pipe"],
        &["--pipe", "--google-login"],
        &["--google-login", "--pipe"],
        &["--pipe", "--calendar-login", "/tmp/c.json"],
        &["--pipe="],
        &["--pipe=1"],
        &["--PIPE"],
        &["-pipe"],
        &["pipe"],
    ] {
        assert!(parse_daemon_args(&args(bad)).is_err(), "{bad:?}");
    }
}

/// #117, T9b: el reinicio tras `ReloadConfig` lanza `--pipe --muted` para no reabrir el micrófono.
#[test]
fn pipe_followed_by_muted_is_the_silenced_pipe_mode() {
    assert_eq!(
        parse_daemon_args(&args(&["--pipe", "--muted"])).ok(),
        Some(DaemonMode::Pipe { muted: true })
    );
}

#[test]
fn the_other_modes_do_not_change() {
    assert_eq!(
        parse_daemon_args(&args(&["--text"])).ok(),
        Some(DaemonMode::Text)
    );
    assert_eq!(
        parse_daemon_args(&args(&[])).ok(),
        Some(DaemonMode::Run { muted: false })
    );
    assert_eq!(
        parse_daemon_args(&args(&["--muted"])).ok(),
        Some(DaemonMode::Run { muted: true })
    );
}

/// RF-05: con el modo `--pipe` hay canal de aprobación de verdad. `Approvals::new` cuenta desde 1
/// (ids repetidos) y `rejecting` deniega todo: solo `--text` puede usar este último.
#[test]
fn main_windows_gives_the_pipe_mode_real_approvals() {
    // Solo el código de producción y con `concat!`: si no, esta misma prueba haría cierta la búsqueda.
    let source = include_str!("../../src/main_windows.rs");
    let production = source
        .split(concat!("#[cfg", "(test)]"))
        .next()
        .unwrap_or(source);
    assert!(
        !production.contains(concat!("Approvals::", "new")),
        "main_windows.rs no puede usar Approvals::new (ids desde 1)"
    );
    assert_eq!(
        production
            .matches(concat!("Approvals::", "rejecting()"))
            .count(),
        1,
        "`rejecting()` solo para el modo --text: el modo --pipe no puede denegarlo todo"
    );
    assert!(
        production.contains(concat!("Approvals::", "from_clock()")),
        "el modo --pipe usa Approvals::from_clock()"
    );
    assert!(
        production.contains(concat!("DaemonMode::", "Pipe")),
        "main_windows.rs atiende el modo --pipe"
    );
}

/// Producción de un archivo: hasta el primer `#[cfg(test)]`, para que la propia prueba no cuente.
fn production_of(source: &str) -> &str {
    source
        .split(concat!("#[cfg", "(test)]"))
        .next()
        .unwrap_or(source)
}

/// W-06b C: el nombre de la tubería sale de UNA función común, la que también usa la ventana; y el hijo
/// se lanza con el PID del demonio (D3). Prueba de texto: esos archivos solo compilan en Windows.
#[test]
fn the_daemon_names_the_pipe_with_the_shared_function_and_hands_its_pid_to_the_child() {
    let main = production_of(include_str!("../../src/main_windows.rs"));
    assert!(
        main.contains(concat!("pipe::", "pipe_name(")),
        "main_windows.rs usa dayana_common::pipe::pipe_name"
    );
    assert!(
        !main.contains(concat!(r"\\.\pipe\", "dayana-{")),
        "main_windows.rs no arma el nombre a mano"
    );
    let os = production_of(include_str!("../../src/pipe_server/os.rs"));
    assert_eq!(
        os.matches(concat!("window_args", "(")).count(),
        2,
        "`window_args` se define y se usa en `spawn_ui`, el paso común de la ventana y de la isla"
    );
    assert_eq!(
        os.matches(concat!("\"--server-", "pid\"")).count(),
        1,
        "el PID del demonio va al hijo, en un solo sitio"
    );
}

/// Las ids de Windows parten de los milisegundos de `SystemTime`: tras reiniciar el demonio, una
/// ventana vieja no puede contestar con su id una aprobación nueva.
#[cfg(windows)]
#[tokio::test]
async fn from_clock_ids_start_after_the_unix_milliseconds() {
    use dayana::policy::approval::{Approvals, describe};
    use dayana::policy::risk::{Reason, Risk};
    use dayana::tools::{Action, CommandLine};
    use tokio_util::sync::CancellationToken;

    let approvals = Approvals::from_clock();
    let mut watch = approvals.watch();
    let task = {
        let approvals = std::sync::Arc::clone(&approvals);
        tokio::spawn(async move {
            let action = Action::Command(CommandLine {
                command: "true".into(),
                why: String::new(),
            });
            let text = describe(&action, &Risk::Confirm(Reason::UnverifiedCommand), "")
                .expect("cabe en la ventana");
            approvals.request(text, &CancellationToken::new()).await
        })
    };
    let view = watch
        .wait_for(Option::is_some)
        .await
        .expect("emisor vivo")
        .clone()
        .expect("pendiente");
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("reloj")
        .as_millis();
    let first = u128::from(view.id.get());
    assert!(first > 1_700_000_000_000, "id {first}");
    assert!(first <= now_ms + 1, "id {first} > ahora {now_ms}");
    assert!(first < 1 << 53, "las ids viajan a JS como Number");
    task.abort();
}
