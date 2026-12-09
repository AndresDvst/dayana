#![cfg(target_os = "linux")]
#![allow(clippy::expect_used)]
// en pruebas, un fallo de preparación debe abortar con mensaje
// Este binario de pruebas no barre (`reaper::sweep`): lanzar sin el registro no le quita un hijo a
// nadie.
#![allow(clippy::disallowed_methods)]
//! F2-U15a: volumen, energía y batería. Programas falsos en un `TempDir`, `FakeRunner` y un sysfs
//! simulado; nunca se lanza `wpctl`/`loginctl`/`systemctl` de verdad. Solo la prueba de despacho por
//! `Executor` lee el `/sys` y el `/proc` reales.

use crate::common;
use common::policy_env::env_at;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::Duration;

use common::approve;
use common::fake_runner::FakeRunner;
use dayana::exec::{CmdEnv, CmdMode, CmdOutput, Executor, ToolOutput};
use dayana::policy::approval::{ApprovedBy, Decision};
use dayana::policy::authorize;
use dayana::policy::risk::PolicyEnv;
use dayana::tools::system::{battery_in, run_in};
use dayana::tools::{Action, SystemAction};
use dayana_common::db::Outcome;
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;

const SINK: &str = "@DEFAULT_AUDIO_SINK@";
const SOURCE: &str = "@DEFAULT_AUDIO_SOURCE@";

fn env(home: &Path) -> PolicyEnv {
    env_at(home, 1)
}

/// Aprobada por la ventana de verdad (`common::approve`, TD A1).
fn approved() -> Decision {
    approve::approved_by(ApprovedBy::Window)
}

/// Carpeta con programas falsos ejecutables (0755) con esos nombres.
fn bin_with(names: &[&str]) -> TempDir {
    let d = TempDir::new().expect("tempdir");
    for n in names {
        let p = d.path().join(n);
        fs::write(&p, "#!/bin/sh\nexit 0\n").expect("escribir programa");
        fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).expect("permisos");
    }
    d
}

const ALL: [&str; 4] = ["wpctl", "loginctl", "systemctl", "gnome-session-quit"];

/// Autoriza como en el turno real (aprobación solo para apagar, reiniciar y cerrar sesión; el resto
/// con `None`) y ejecuta `run_in` con la cola de salidas dada.
async fn go(
    action: SystemAction,
    present: &[&str],
    cancel: &CancellationToken,
    fake: &FakeRunner,
) -> ToolOutput {
    let bin = bin_with(present);
    let home = TempDir::new().expect("tempdir");
    let decision = matches!(
        action,
        SystemAction::Poweroff | SystemAction::Reboot | SystemAction::Logout
    )
    .then(approved);
    let auth = authorize(Action::System(action), &env(home.path()), decision).expect("autorizada");
    run_in(fake, &auth, cancel, &[bin.path().to_path_buf()]).await
}

async fn exec(action: SystemAction, outputs: Vec<CmdOutput>) -> (ToolOutput, FakeRunner) {
    let fake = FakeRunner::new(outputs);
    let out = go(action, &ALL, &CancellationToken::new(), &fake).await;
    (out, fake)
}

fn failed(code: i32) -> CmdOutput {
    CmdOutput {
        exit_code: Some(code),
        stderr: b"SECRETO-DEL-STDERR".to_vec(),
        ..FakeRunner::ok("")
    }
}

/// Comprueba programa final, argumentos exactos y modo de la única llamada.
fn assert_single_call(fake: &FakeRunner, program: &str, args: &[&str]) {
    let calls = fake.calls();
    assert_eq!(calls.len(), 1, "{:?}", fake.argvs());
    let argv = &calls[0].argv;
    assert!(argv[0].ends_with(&format!("/{program}")), "{argv:?}");
    assert_eq!(argv[1..], *args, "{argv:?}");
    assert!(
        matches!(calls[0].mode, CmdMode::Capture),
        "{:?}",
        calls[0].mode
    );
    assert_eq!(calls[0].timeout, Duration::from_secs(10), "{argv:?}");
}

#[tokio::test]
async fn simple_actions_use_the_exact_argv_and_text() {
    let cases: Vec<(SystemAction, &str, Vec<&str>, &str)> = vec![
        (
            SystemAction::VolumeUp,
            "wpctl",
            vec!["set-volume", "-l", "1.0", SINK, "5%+"],
            "volumen subido",
        ),
        (
            SystemAction::VolumeDown,
            "wpctl",
            vec!["set-volume", "-l", "1.0", SINK, "5%-"],
            "volumen bajado",
        ),
        (
            SystemAction::VolumeSet { value: 0 },
            "wpctl",
            vec!["set-volume", "-l", "1.0", SINK, "0%"],
            "volumen al 0 %",
        ),
        (
            SystemAction::VolumeSet { value: 37 },
            "wpctl",
            vec!["set-volume", "-l", "1.0", SINK, "37%"],
            "volumen al 37 %",
        ),
        (
            SystemAction::VolumeSet { value: 100 },
            "wpctl",
            vec!["set-volume", "-l", "1.0", SINK, "100%"],
            "volumen al 100 %",
        ),
        (
            SystemAction::MicMute,
            "wpctl",
            vec!["set-mute", SOURCE, "1"],
            "micrófono silenciado",
        ),
        (
            SystemAction::MicUnmute,
            "wpctl",
            vec!["set-mute", SOURCE, "0"],
            "micrófono activado",
        ),
        (
            SystemAction::Lock,
            "loginctl",
            vec!["lock-session"],
            "pantalla bloqueada",
        ),
        (
            SystemAction::Suspend,
            "systemctl",
            vec!["suspend"],
            "suspendiendo el equipo",
        ),
        (
            SystemAction::Poweroff,
            "systemctl",
            vec!["poweroff"],
            "apagando el equipo",
        ),
        (
            SystemAction::Reboot,
            "systemctl",
            vec!["reboot"],
            "reiniciando el equipo",
        ),
        (
            SystemAction::Logout,
            "gnome-session-quit",
            vec!["--logout", "--no-prompt"],
            "cerrando la sesión",
        ),
    ];
    for (action, program, args, text) in cases {
        let label = format!("{action:?}");
        let (out, fake) = exec(action, vec![FakeRunner::ok("")]).await;
        assert_eq!(out.outcome, Outcome::Ok, "{label}: {}", out.content);
        assert_eq!(out.content, text, "{label}");
        assert_single_call(&fake, program, &args);
    }
}

#[tokio::test]
async fn volume_set_above_100_is_an_error_and_runs_nothing() {
    let (out, fake) = exec(
        SystemAction::VolumeSet { value: 101 },
        vec![FakeRunner::ok("")],
    )
    .await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert!(
        out.content.contains("el volumen va de 0 a 100"),
        "{}",
        out.content
    );
    assert!(fake.calls().is_empty(), "{:?}", fake.argvs());
}

#[tokio::test]
async fn mute_toggles_then_reads_the_state() {
    let (out, fake) = exec(
        SystemAction::Mute,
        vec![FakeRunner::ok(""), FakeRunner::ok("Volume: 0.40 [MUTED]\n")],
    )
    .await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(out.content, "sonido silenciado");
    let calls = fake.calls();
    assert_eq!(calls.len(), 2, "{:?}", fake.argvs());
    assert!(calls[0].argv[0].ends_with("/wpctl"));
    assert_eq!(calls[0].argv[1..], ["set-mute", SINK, "toggle"]);
    assert!(calls[1].argv[0].ends_with("/wpctl"));
    assert_eq!(calls[1].argv[1..], ["get-volume", SINK]);
    assert!(calls.iter().all(|c| matches!(c.mode, CmdMode::Capture)));
}

#[tokio::test]
async fn mute_reports_sound_on_when_not_muted() {
    let (out, _) = exec(
        SystemAction::Mute,
        vec![FakeRunner::ok(""), FakeRunner::ok("Volume: 0.40\n")],
    )
    .await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(out.content, "sonido activado");
}

#[tokio::test]
async fn mute_with_unreadable_state_says_so_but_is_not_a_failure_of_the_toggle() {
    let (out, fake) = exec(SystemAction::Mute, vec![FakeRunner::ok(""), failed(1)]).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(
        out.content,
        "se cambió el silencio, pero no se pudo leer el estado"
    );
    assert_eq!(fake.calls().len(), 2);
    assert!(!out.content.contains("SECRETO"), "{}", out.content);
}

#[tokio::test]
async fn missing_program_is_an_error_and_runs_nothing() {
    let fake = FakeRunner::new(vec![FakeRunner::ok("")]);
    // `loginctl` está, pero falta `wpctl`.
    let out = go(
        SystemAction::VolumeUp,
        &["loginctl", "systemctl", "gnome-session-quit"],
        &CancellationToken::new(),
        &fake,
    )
    .await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert!(out.content.contains("no está wpctl"), "{}", out.content);
    assert!(fake.calls().is_empty(), "{:?}", fake.argvs());
}

#[tokio::test]
async fn nonzero_exit_is_an_error_without_leaking_stderr() {
    let (out, fake) = exec(SystemAction::Lock, vec![failed(1)]).await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert!(out.content.contains("no se pudo"), "{}", out.content);
    assert!(!out.content.contains("SECRETO"), "{}", out.content);
    assert_eq!(fake.calls().len(), 1);
}

#[tokio::test]
async fn timeout_or_signal_is_an_error_without_leaking_output() {
    let timed_out = CmdOutput {
        timed_out: true,
        exit_code: None,
        signal: Some(9),
        stderr: b"SECRETO-DEL-STDERR".to_vec(),
        ..FakeRunner::ok("")
    };
    let killed = CmdOutput {
        exit_code: None,
        signal: Some(15),
        stdout: b"SECRETO-DEL-STDOUT".to_vec(),
        ..FakeRunner::ok("")
    };
    for (action, output, text) in [
        // Absoluto: repetirlo no hace daño, así que el plazo vencido es un «no se pudo».
        (
            SystemAction::VolumeSet { value: 40 },
            timed_out,
            "no se pudo cambiar el volumen",
        ),
        (
            SystemAction::Poweroff,
            killed,
            "no se pudo apagar el equipo",
        ),
    ] {
        let label = format!("{action:?}");
        let (out, fake) = exec(action, vec![output]).await;
        assert_eq!(out.outcome, Outcome::Error, "{label}: {}", out.content);
        assert_eq!(out.content, text, "{label}");
        assert_eq!(fake.calls().len(), 1, "{label}");
    }
}

#[tokio::test]
async fn session_and_relative_orders_that_time_out_are_unconfirmed_not_failed() {
    // logind pudo recibir ya la orden: el modelo no debe darla por no hecha y repetirla. Tampoco un
    // cambio relativo, que repetido se haría dos veces (G2 de F2, SF B5).
    for action in [
        SystemAction::Lock,
        SystemAction::Suspend,
        SystemAction::Poweroff,
        SystemAction::Reboot,
        SystemAction::Logout,
        SystemAction::VolumeUp,
        SystemAction::VolumeDown,
        SystemAction::Mute,
    ] {
        let label = format!("{action:?}");
        let timed_out = CmdOutput {
            timed_out: true,
            exit_code: None,
            signal: Some(9),
            stderr: b"SECRETO-DEL-STDERR".to_vec(),
            ..FakeRunner::ok("")
        };
        let (out, _) = exec(action, vec![timed_out]).await;
        assert_eq!(out.outcome, Outcome::Error, "{label}: {}", out.content);
        assert_eq!(
            out.content, "no se confirmó; pudo llegar a ejecutarse",
            "{label}"
        );
    }
}

#[tokio::test]
async fn launch_error_is_a_fixed_text_without_its_detail() {
    let not_launched = CmdOutput {
        launch_error: Some("MARCADOR-DEL-LANZAMIENTO".to_owned()),
        exit_code: None,
        ..FakeRunner::ok("")
    };
    let (out, _) = exec(SystemAction::Lock, vec![not_launched]).await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert_eq!(out.content, "no se pudo bloquear la pantalla");
}

#[tokio::test]
async fn mute_cancelled_after_the_toggle_says_it_already_changed() {
    let cancelled = CmdOutput {
        cancelled: true,
        exit_code: None,
        ..FakeRunner::ok("")
    };
    let (out, fake) = exec(SystemAction::Mute, vec![FakeRunner::ok(""), cancelled]).await;
    assert_eq!(out.outcome, Outcome::Cancelled, "{}", out.content);
    assert_eq!(out.content, "cancelado; el silencio ya se cambió");
    assert_eq!(fake.calls().len(), 2, "{:?}", fake.argvs());
}

#[tokio::test]
async fn mute_with_unexpected_output_does_not_guess_the_state() {
    // Sale con 0 pero no escribe «Volume: …»: no se da por activado.
    let (out, _) = exec(
        SystemAction::Mute,
        vec![FakeRunner::ok(""), FakeRunner::ok("")],
    )
    .await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(
        out.content,
        "se cambió el silencio, pero no se pudo leer el estado"
    );
}

#[tokio::test]
async fn mute_that_fails_to_toggle_does_not_read_the_state() {
    let (out, fake) = exec(SystemAction::Mute, vec![failed(1)]).await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert_eq!(out.content, "no se pudo cambiar el silencio");
    assert_eq!(fake.calls().len(), 1, "{:?}", fake.argvs());
}

#[tokio::test]
async fn children_get_only_the_minimal_environment() {
    let (_, fake) = exec(SystemAction::VolumeUp, vec![FakeRunner::ok("")]).await;
    let calls = fake.calls();
    let CmdEnv::Clean(vars) = &calls[0].env;
    let names: Vec<&str> = vars.iter().map(|(k, _)| k.as_str()).collect();
    assert!(
        names.contains(&"HOME") && names.contains(&"PATH"),
        "{names:?}"
    );
    // Nada de secretos ni del bus de sesión por su dirección; `XDG_RUNTIME_DIR`, si la hay, para
    // que `wpctl` encuentre PipeWire.
    for name in &names {
        assert!(
            ["HOME", "PATH", "TERM", "LANG", "XDG_RUNTIME_DIR"].contains(name),
            "{names:?}"
        );
    }
    // Llega con su valor si el proceso la tiene, y no aparece si no (o si no es UTF-8). Se lee
    // sin `set_var`: el orquestador la ejecuta con la variable definida y sin ella.
    let got = vars
        .iter()
        .find(|(k, _)| k == "XDG_RUNTIME_DIR")
        .map(|(_, v)| v.clone());
    assert_eq!(got, std::env::var("XDG_RUNTIME_DIR").ok(), "{names:?}");
}

#[tokio::test]
async fn cancelled_run_reports_cancelled() {
    // Con `delay`, el `FakeRunner` devuelve `cancelled: true` si el token ya está cancelado.
    let fake = FakeRunner::new(vec![FakeRunner::ok("")]).with_delay(Duration::from_secs(30));
    let cancel = CancellationToken::new();
    cancel.cancel();
    let out = go(SystemAction::VolumeUp, &ALL, &cancel, &fake).await;
    assert_eq!(out.outcome, Outcome::Cancelled, "{}", out.content);
}

#[tokio::test]
async fn executor_sends_system_actions_to_their_handler() {
    // Sin depender de los programas de esta máquina: 101 se rechaza antes de buscar `wpctl`.
    // `battery` solo lee el `/sys` real y los procesos, el `/proc` real. Wi-Fi y Bluetooth, al final.
    let home = TempDir::new().expect("tempdir");
    let fake = FakeRunner::new(vec![FakeRunner::ok("no debe usarse")]);
    let ex = Executor::new(fake.clone());
    let cancel = CancellationToken::new();
    let run = |action: SystemAction| {
        let auth = authorize(Action::System(action), &env(home.path()), None).expect("autorizada");
        ex.run(auth, &cancel)
    };
    let out = run(SystemAction::VolumeSet { value: 101 }).await;
    assert!(
        out.content.contains("el volumen va de 0 a 100"),
        "{}",
        out.content
    );
    // `process_list` solo lee; en una máquina sin procesos de este uid dice «no hay procesos tuyos».
    let out = run(SystemAction::ProcessList).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    // `ProcessKill` es `Allow` (D-3: se cierra sin preguntar, salvo la lista protegida). Un PID ya
    // recogido no existe; uno fijo podría ser un proceso real de este uid y recibiría SIGTERM.
    let mut gone = std::process::Command::new("true")
        .spawn()
        .expect("lanzar true");
    let pid = gone.id();
    gone.wait().expect("recoger true");
    let out = run(SystemAction::ProcessKill { pid }).await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert_eq!(out.content, "no existe ningún proceso con ese número");
    // La VPS no tiene batería y el portátil sí: en los dos casos, `Ok` y sin lanzar nada.
    let out = run(SystemAction::Battery).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert!(
        out.content == "este equipo no tiene batería" || out.content.starts_with("Batería "),
        "{}",
        out.content
    );
    assert!(fake.calls().is_empty(), "{:?}", fake.argvs());
    // Llegan a `tools::net`, que busca su programa en las carpetas del sistema: si no está (la
    // VPS), lo dice sin lanzar nada; si está (el portátil), lo lanza el `FakeRunner`, nunca el real.
    let nmcli = ("nmcli", "no está nmcli en el sistema (NetworkManager)");
    let bluetoothctl = ("bluetoothctl", "no está bluetoothctl en el sistema");
    for (action, (program, missing)) in [
        (SystemAction::WifiList, nmcli),
        (
            SystemAction::WifiConnect {
                name: "Casa".into(),
            },
            nmcli,
        ),
        (SystemAction::WifiOn, nmcli),
        (SystemAction::WifiOff, nmcli),
        (SystemAction::BtList, bluetoothctl),
        (
            SystemAction::BtConnect {
                name: "Teclado".into(),
            },
            bluetoothctl,
        ),
        (
            SystemAction::BtDisconnect {
                name: "Teclado".into(),
            },
            bluetoothctl,
        ),
    ] {
        let label = format!("{action:?}");
        let before = fake.calls().len();
        let out = run(action).await;
        let calls = fake.argvs();
        let launched = &calls[before..];
        if out.content == missing {
            assert_eq!(out.outcome, Outcome::Error, "{label}");
            assert!(launched.is_empty(), "{label}: {launched:?}");
        } else {
            assert_ne!(
                out.outcome,
                Outcome::NotExecuted,
                "{label}: {}",
                out.content
            );
            assert!(!launched.is_empty(), "{label}: {}", out.content);
            for argv in launched {
                assert!(
                    argv[0].ends_with(&format!("/{program}")),
                    "{label}: {argv:?}"
                );
            }
        }
    }
}

// ---- batería (sysfs simulado) ----

/// Crea `root/<name>/{type,capacity,status}`; `None` omite el archivo.
fn supply(root: &Path, name: &str, kind: &str, capacity: Option<&str>, status: Option<&str>) {
    let d = root.join(name);
    fs::create_dir(&d).expect("crear fuente");
    fs::write(d.join("type"), format!("{kind}\n")).expect("type");
    if let Some(c) = capacity {
        fs::write(d.join("capacity"), format!("{c}\n")).expect("capacity");
    }
    if let Some(s) = status {
        fs::write(d.join("status"), format!("{s}\n")).expect("status");
    }
}

#[test]
fn battery_reads_capacity_and_status_and_ignores_mains() {
    let root = TempDir::new().expect("tempdir");
    supply(root.path(), "BAT0", "Battery", Some("76"), Some("Charging"));
    supply(root.path(), "AC", "Mains", None, None);
    let out = battery_in(root.path());
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(out.content, "Batería BAT0: 76 % (cargando)");
}

#[test]
fn battery_with_two_batteries_gives_two_lines() {
    let root = TempDir::new().expect("tempdir");
    supply(
        root.path(),
        "BAT1",
        "Battery",
        Some("10"),
        Some("Discharging"),
    );
    supply(root.path(), "BAT0", "Battery", Some("76"), Some("Charging"));
    let out = battery_in(root.path());
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    // Ordenadas por nombre, para que la salida sea estable.
    assert_eq!(
        out.content,
        "Batería BAT0: 76 % (cargando)\nBatería BAT1: 10 % (descargando)"
    );
}

#[test]
fn battery_translates_every_status() {
    for (raw, text) in [
        ("Charging", "cargando"),
        ("Discharging", "descargando"),
        ("Full", "llena"),
        ("Not charging", "sin cargar"),
        ("Unknown", "estado desconocido"),
        ("algo raro", "estado desconocido"),
    ] {
        let root = TempDir::new().expect("tempdir");
        supply(root.path(), "BAT0", "Battery", Some("50"), Some(raw));
        let out = battery_in(root.path());
        assert_eq!(out.content, format!("Batería BAT0: 50 % ({text})"), "{raw}");
    }
}

#[test]
fn battery_without_batteries_says_so() {
    let root = TempDir::new().expect("tempdir");
    supply(root.path(), "AC", "Mains", None, None);
    let out = battery_in(root.path());
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(out.content, "este equipo no tiene batería");
}

#[test]
fn battery_with_unreadable_values_does_not_invent_a_percentage() {
    for cap in [None, Some("abc"), Some("101"), Some("")] {
        let root = TempDir::new().expect("tempdir");
        supply(root.path(), "BAT0", "Battery", cap, Some("Charging"));
        let out = battery_in(root.path());
        assert_eq!(out.content, "Batería BAT0: no se pudo leer", "{cap:?}");
    }
}

#[test]
fn battery_with_unreadable_status_does_not_guess_it() {
    let root = TempDir::new().expect("tempdir");
    supply(root.path(), "BAT0", "Battery", Some("76"), None);
    let out = battery_in(root.path());
    assert_eq!(out.content, "Batería BAT0: no se pudo leer");
}

#[test]
fn battery_root_that_does_not_exist_means_no_battery() {
    let root = TempDir::new().expect("tempdir");
    let out = battery_in(&root.path().join("power_supply"));
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(out.content, "este equipo no tiene batería");
}

// El orden y el recorte a 8 se prueban sobre `pick`, en `tools/system/battery.rs`, con una entrada desordenada:
// en tmpfs, `read_dir` ya da los nombres en orden y una prueba aquí no notaría que falta ordenar.

#[test]
fn battery_accepts_0_and_100() {
    for cap in ["0", "100"] {
        let root = TempDir::new().expect("tempdir");
        supply(root.path(), "BAT0", "Battery", Some(cap), Some("Full"));
        let out = battery_in(root.path());
        assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
        assert_eq!(out.content, format!("Batería BAT0: {cap} % (llena)"));
    }
}

#[test]
fn battery_root_that_is_a_file_is_an_error() {
    let root = TempDir::new().expect("tempdir");
    let file = root.path().join("power_supply");
    fs::write(&file, "no es una carpeta").expect("escribir");
    let out = battery_in(&file);
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert_eq!(out.content, "no se pudo leer la batería");
}

/// Una fuente sin `type`: no se sabe qué es.
fn unknown_supply(root: &Path, name: &str) {
    fs::create_dir(root.join(name)).expect("crear fuente");
}

#[test]
fn battery_with_only_unreadable_supplies_is_an_error_not_no_battery() {
    let root = TempDir::new().expect("tempdir");
    supply(root.path(), "AC", "Mains", None, None);
    unknown_supply(root.path(), "BAT0");
    let out = battery_in(root.path());
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert_eq!(out.content, "no se pudo leer la batería");
}

#[test]
fn battery_with_an_unreadable_supply_still_shows_the_others() {
    let root = TempDir::new().expect("tempdir");
    unknown_supply(root.path(), "BAT0");
    supply(root.path(), "BAT1", "Battery", Some("76"), Some("Charging"));
    let out = battery_in(root.path());
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    // G2 de F2, SF B3: la que no se pudo leer se cuenta, para que no parezca la lista entera.
    assert_eq!(
        out.content,
        "Batería BAT1: 76 % (cargando)\n(1 fuente no se pudo leer)"
    );
    unknown_supply(root.path(), "BAT2");
    let out = battery_in(root.path());
    assert_eq!(
        out.content,
        "Batería BAT1: 76 % (cargando)\n(2 fuentes no se pudieron leer)"
    );
}

#[test]
fn battery_marks_the_ones_that_failed_when_others_were_read() {
    let root = TempDir::new().expect("tempdir");
    supply(root.path(), "BAT0", "Battery", Some("abc"), Some("Full"));
    supply(root.path(), "BAT1", "Battery", Some("76"), Some("Charging"));
    let out = battery_in(root.path());
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(
        out.content,
        "Batería BAT0: no se pudo leer\nBatería BAT1: 76 % (cargando)"
    );
}

#[test]
fn battery_where_every_battery_failed_is_an_error() {
    let root = TempDir::new().expect("tempdir");
    supply(root.path(), "BAT0", "Battery", None, Some("Full"));
    supply(root.path(), "BAT1", "Battery", Some("50"), None);
    let out = battery_in(root.path());
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert_eq!(
        out.content,
        "Batería BAT0: no se pudo leer\nBatería BAT1: no se pudo leer"
    );
}

#[test]
fn battery_ignores_peripherals_with_device_scope() {
    let root = TempDir::new().expect("tempdir");
    supply(root.path(), "BAT0", "Battery", Some("76"), Some("Charging"));
    supply(
        root.path(),
        "hidpp_battery_0",
        "Battery",
        Some("40"),
        Some("Discharging"),
    );
    fs::write(root.path().join("hidpp_battery_0/scope"), "Device\n").expect("scope");
    // Con `scope` del sistema o desconocido, cuenta como del equipo.
    supply(root.path(), "BAT1", "Battery", Some("50"), Some("Full"));
    fs::write(root.path().join("BAT1/scope"), "System\n").expect("scope");
    supply(root.path(), "BAT2", "Battery", Some("60"), Some("Full"));
    fs::write(root.path().join("BAT2/scope"), "Unknown\n").expect("scope");
    let out = battery_in(root.path());
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(
        out.content,
        "Batería BAT0: 76 % (cargando)\nBatería BAT1: 50 % (llena)\nBatería BAT2: 60 % (llena)"
    );
}

#[test]
fn battery_of_a_peripheral_alone_means_no_battery() {
    let root = TempDir::new().expect("tempdir");
    supply(
        root.path(),
        "hid_mouse",
        "Battery",
        Some("40"),
        Some("Discharging"),
    );
    fs::write(root.path().join("hid_mouse/scope"), "Device\n").expect("scope");
    let out = battery_in(root.path());
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(out.content, "este equipo no tiene batería");
}

#[test]
fn battery_lists_at_most_eight() {
    let root = TempDir::new().expect("tempdir");
    for i in 0..10 {
        supply(
            root.path(),
            &format!("BAT{i}"),
            "Battery",
            Some("50"),
            Some("Full"),
        );
    }
    let out = battery_in(root.path());
    assert_eq!(out.content.lines().count(), 8, "{}", out.content);
}

#[test]
fn battery_sanitizes_control_characters_in_the_name() {
    let root = TempDir::new().expect("tempdir");
    supply(
        root.path(),
        "BAT\u{7}0",
        "Battery",
        Some("50"),
        Some("Full"),
    );
    let out = battery_in(root.path());
    assert_eq!(out.content, "Batería BAT\u{FFFD}0: 50 % (llena)");
}
