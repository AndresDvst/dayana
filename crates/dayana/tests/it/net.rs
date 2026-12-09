#![cfg(target_os = "linux")]
#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje
//! F2-U16: Wi-Fi (`nmcli`) y Bluetooth (`bluetoothctl`). Programas falsos en un `TempDir`, `FakeRunner`
//! con la cola de salidas y salidas SINTÉTICAS (ver `fixtures/system/ORIGEN.md`); nunca se lanza
//! `nmcli` ni `bluetoothctl` de verdad.

use crate::common;
use common::policy_env::env_at;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::Duration;

use common::fake_runner::FakeRunner;
use dayana::exec::{CmdEnv, CmdMode, CmdOutput, ToolOutput};
use dayana::policy::authorize;
use dayana::policy::risk::PolicyEnv;
use dayana::tools::net::run_in;
use dayana::tools::{Action, SystemAction};
use dayana_common::db::Outcome;
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;

const WIFI_LIST: &str = include_str!("../fixtures/system/nmcli_wifi_list.txt");
const WIFI_LIST_25: &str = include_str!("../fixtures/system/nmcli_wifi_list_25.txt");
const CONNECTIONS: &str = include_str!("../fixtures/system/nmcli_connections.txt");
const BT_DEVICES: &str = include_str!("../fixtures/system/bluetoothctl_devices.txt");
const BT_NO_CONTROLLER: &str = include_str!("../fixtures/system/bluetoothctl_no_controller.txt");
const BT_INFO: &str = include_str!("../fixtures/system/bluetoothctl_info.txt");

const BOTH: [&str; 2] = ["nmcli", "bluetoothctl"];
const SONY_MAC: &str = "AA:BB:CC:DD:EE:FF";
const TECLADO_MAC: &str = "22:33:44:55:66:77";
/// Los `uuid` de `nmcli_connections.txt`: el de la red Wi-Fi «Casa», no el del VPN del mismo nombre.
const CASA_UUID: &str = "0b5d7a1e-3f2c-4a8b-9c6d-1e2f3a4b5c6d";
const GUION_UUID: &str = "4f9b1e5c-7d6a-4ecf-b0a1-5c6d7e8f9012";
const OFICINA_UUID: &str = "5a0c2f6d-8e7b-4fd0-81b2-6d7e8f901234";
const WIFI_OFF_TEXT: &str =
    "Wi-Fi apagado; si no hay otra conexión, Dayana no podrá hablar con el modelo hasta encenderlo";
const UNCONFIRMED: &str = "no se confirmó; pudo llegar a ejecutarse";
const READ_CANCELLED: &str = "cancelado; no se cambió nada";
const ORDER_CANCELLED: &str = "cancelado; la orden pudo llegar a ejecutarse";
const NOT_UNDERSTOOD: &str = "no se pudo entender la salida de nmcli";
const BT_NOT_UNDERSTOOD: &str = "no se pudo entender la salida de bluetoothctl";
const TOO_LONG: &str = "la lista es demasiado larga; no se pudo comprobar";
const NOT_VERIFIED: &str = "no se pudo comprobar que el dispositivo esté emparejado; no se ejecutó";
const NO_DEVICES: &str = "no hay dispositivos Bluetooth emparejados";
const RADIO_UNKNOWN: &str = "no se ve ninguna red Wi-Fi (no se pudo comprobar si está encendido)";

fn env(home: &Path) -> PolicyEnv {
    env_at(home, 1)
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

/// Autoriza como en el turno real (todas son `Allow`: sin decisión) y ejecuta `run_in`.
async fn go(
    action: SystemAction,
    present: &[&str],
    cancel: &CancellationToken,
    fake: &FakeRunner,
) -> ToolOutput {
    let bin = bin_with(present);
    let home = TempDir::new().expect("tempdir");
    let auth = authorize(Action::System(action), &env(home.path()), None).expect("autorizada");
    run_in(fake, &auth, cancel, &[bin.path().to_path_buf()]).await
}

async fn exec(action: SystemAction, outputs: Vec<CmdOutput>) -> (ToolOutput, FakeRunner) {
    let fake = FakeRunner::new(outputs);
    let out = go(action, &BOTH, &CancellationToken::new(), &fake).await;
    (out, fake)
}

fn failed(code: i32) -> CmdOutput {
    CmdOutput {
        exit_code: Some(code),
        stderr: b"SECRETO-DEL-STDERR".to_vec(),
        ..FakeRunner::ok("")
    }
}

fn timed_out() -> CmdOutput {
    CmdOutput {
        timed_out: true,
        exit_code: None,
        ..FakeRunner::ok("")
    }
}

/// Cancelado con el programa ya lanzado (lo que da el runner si se cancela durante la llamada).
fn cancelled() -> CmdOutput {
    CmdOutput {
        cancelled: true,
        exit_code: None,
        ..FakeRunner::ok("")
    }
}

/// Salida que pasó del tope de `exec`: se tiraron bytes y la última línea llega a medias.
fn cut(stdout: &str) -> CmdOutput {
    CmdOutput {
        discarded_bytes: 4096,
        ..FakeRunner::ok(stdout)
    }
}

fn ok(s: &str) -> CmdOutput {
    FakeRunner::ok(s)
}

/// `bluetoothctl info <mac>` de un dispositivo emparejado.
fn info(mac: &str) -> CmdOutput {
    ok(&BT_INFO.replace(SONY_MAC, mac))
}

fn wifi_connect(name: &str) -> SystemAction {
    SystemAction::WifiConnect { name: name.into() }
}

fn bt_connect(name: &str) -> SystemAction {
    SystemAction::BtConnect { name: name.into() }
}

fn bt_disconnect(name: &str) -> SystemAction {
    SystemAction::BtDisconnect { name: name.into() }
}

/// Falló sin filtrar el stderr del programa, y con ese texto.
fn assert_error(out: &ToolOutput, text: &str) {
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert!(
        out.content.contains(text),
        "{:?} no contiene {text:?}",
        out.content
    );
    assert!(!out.content.contains("SECRETO"), "{}", out.content);
}

/// La llamada `i`: programa final, argumentos exactos, plazo, modo `Capture` y entorno con `LC_ALL=C`.
fn assert_call(fake: &FakeRunner, i: usize, program: &str, args: &[&str], secs: u64) {
    let calls = fake.calls();
    let call = calls
        .get(i)
        .unwrap_or_else(|| panic!("falta la llamada {i}: {:?}", fake.argvs()));
    assert!(
        call.argv[0].ends_with(&format!("/{program}")),
        "{:?}",
        call.argv
    );
    assert_eq!(call.argv[1..], *args, "{:?}", call.argv);
    assert_eq!(call.timeout, Duration::from_secs(secs), "{:?}", call.argv);
    assert!(matches!(call.mode, CmdMode::Capture), "{:?}", call.mode);
    let CmdEnv::Clean(vars) = &call.env;
    assert!(
        vars.contains(&("LC_ALL".to_owned(), "C".to_owned())),
        "{vars:?}"
    );
    for (name, _) in vars {
        assert!(
            ["HOME", "PATH", "TERM", "LANG", "XDG_RUNTIME_DIR", "LC_ALL"].contains(&name.as_str()),
            "variable de más: {name}"
        );
    }
}

fn position(content: &str, needle: &str) -> usize {
    content
        .find(needle)
        .unwrap_or_else(|| panic!("falta {needle:?} en {content:?}"))
}

// ---- argv exactos, modo, plazo y entorno ----

#[tokio::test]
async fn every_command_uses_the_exact_argv_timeout_and_environment() {
    let (out, fake) = exec(SystemAction::WifiList, vec![ok(WIFI_LIST)]).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(fake.calls().len(), 1);
    assert_call(
        &fake,
        0,
        "nmcli",
        &[
            "-t",
            "-f",
            "IN-USE,SSID,SIGNAL,SECURITY",
            "device",
            "wifi",
            "list",
        ],
        15,
    );

    // Lista vacía: se pregunta por la radio.
    let (out, fake) = exec(SystemAction::WifiList, vec![ok(""), ok("enabled\n")]).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(fake.calls().len(), 2, "{:?}", fake.argvs());
    assert_call(&fake, 1, "nmcli", &["-t", "radio", "wifi"], 5);

    let (out, fake) = exec(wifi_connect("Casa"), vec![ok(CONNECTIONS), ok("")]).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(fake.calls().len(), 2, "{:?}", fake.argvs());
    assert_call(
        &fake,
        0,
        "nmcli",
        &["-t", "-f", "NAME,UUID,TYPE", "connection", "show"],
        5,
    );
    assert_call(
        &fake,
        1,
        "nmcli",
        &["-w", "25", "connection", "up", "uuid", CASA_UUID],
        30,
    );

    for (action, on) in [(SystemAction::WifiOn, "on"), (SystemAction::WifiOff, "off")] {
        let (out, fake) = exec(action, vec![ok("")]).await;
        assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
        assert_eq!(fake.calls().len(), 1);
        assert_call(&fake, 0, "nmcli", &["radio", "wifi", on], 10);
    }

    let (out, fake) = exec(SystemAction::BtList, vec![ok(BT_DEVICES)]).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(fake.calls().len(), 1);
    assert_call(&fake, 0, "bluetoothctl", &["devices", "Paired"], 5);

    for (action, arg, success) in [
        (
            bt_connect("Auriculares Sony"),
            "connect",
            "Connection successful",
        ),
        (
            bt_disconnect("Auriculares Sony"),
            "disconnect",
            "Successful disconnected",
        ),
    ] {
        let (out, fake) = exec(action, vec![ok(BT_DEVICES), info(SONY_MAC), ok(success)]).await;
        assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
        assert_eq!(fake.calls().len(), 3, "{:?}", fake.argvs());
        assert_call(&fake, 0, "bluetoothctl", &["devices", "Paired"], 5);
        assert_call(&fake, 1, "bluetoothctl", &["info", SONY_MAC], 5);
        assert_call(
            &fake,
            2,
            "bluetoothctl",
            &["--timeout", "20", arg, SONY_MAC],
            25,
        );
    }
}

#[tokio::test]
async fn secrets_are_never_requested_from_nmcli() {
    for (action, outputs) in [
        (wifi_connect("Casa"), vec![ok(CONNECTIONS), ok("")]),
        (SystemAction::WifiList, vec![ok(""), ok("enabled\n")]),
    ] {
        let (_, fake) = exec(action, outputs).await;
        for argv in fake.argvs() {
            assert!(
                !argv.iter().any(|a| a == "-s" || a == "--show-secrets"),
                "{argv:?}"
            );
        }
    }
}

// ---- wifi_list ----

#[tokio::test]
async fn wifi_list_unescapes_marks_dedups_sorts_and_drops_hidden() {
    let (out, _) = exec(SystemAction::WifiList, vec![ok(WIFI_LIST)]).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    let c = &out.content;
    // `\:` y `\\` desescapados; la red en uso lleva «(conectada)».
    assert!(c.contains("Casa · 78 % · protegida (conectada)"), "{c}");
    assert!(c.contains("Cafe: Wifi · 55 % · abierta"), "{c}");
    assert!(c.contains("Back\\slash · 60 % · protegida"), "{c}");
    assert!(c.contains("Libre · 20 % · abierta"), "{c}");
    assert!(!c.contains("\\:"), "{c}");
    // Un SSID una sola vez, con la señal más fuerte.
    assert!(c.contains("Vecina · 90 % · protegida"), "{c}");
    assert!(!c.contains("Vecina · 30"), "{c}");
    assert!(!c.contains("Casa · 40"), "{c}");
    assert_eq!(c.matches("(conectada)").count(), 1, "{c}");
    // La red oculta (SSID vacío) no sale.
    assert!(!c.contains(" · 50 %"), "{c}");
    // De mayor a menor señal.
    let order = ["Vecina", "Casa ·", "Back", "Cafe", "Libre"].map(|n| position(c, n));
    assert!(order.windows(2).all(|w| w[0] < w[1]), "{order:?} en {c}");
}

#[tokio::test]
async fn wifi_list_shows_at_most_20_networks_strongest_first() {
    let (out, _) = exec(SystemAction::WifiList, vec![ok(WIFI_LIST_25)]).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    let c = &out.content;
    assert_eq!(c.matches(" % ").count(), 20, "{c}");
    assert!(c.contains("Red25 · 65 % · protegida"), "{c}");
    assert!(c.contains("Red06"), "{c}");
    assert!(!c.contains("Red05"), "{c}");
    assert!(position(c, "Red25") < position(c, "Red06"), "{c}");
    // G2 de F2, SF M3: lo recortado se dice.
    assert!(c.ends_with("\n(+5 redes más)"), "{c}");
}

#[tokio::test]
async fn wifi_list_within_the_cap_says_nothing_about_more_networks() {
    let (out, _) = exec(SystemAction::WifiList, vec![ok(WIFI_LIST)]).await;
    assert!(!out.content.contains("redes más"), "{}", out.content);
    assert!(!out.content.contains("no se entend"), "{}", out.content);
}

#[tokio::test]
async fn wifi_list_replaces_control_characters_in_ssids() {
    let (out, _) = exec(SystemAction::WifiList, vec![ok(":Mal\u{1b}Red:20:WPA2\n")]).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert!(out.content.contains("Mal\u{FFFD}Red"), "{:?}", out.content);
    assert!(!out.content.contains('\u{1b}'), "{:?}", out.content);
}

#[tokio::test]
async fn wifi_list_survives_invalid_utf8() {
    let bytes = CmdOutput {
        stdout: b":Caf\xE9:50:WPA2\n".to_vec(),
        ..ok("")
    };
    let (out, _) = exec(SystemAction::WifiList, vec![bytes]).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert!(
        out.content.contains("Caf\u{FFFD} · 50 %"),
        "{:?}",
        out.content
    );
}

#[tokio::test]
async fn wifi_list_skips_malformed_lines_says_so_and_accepts_signal_100() {
    let lines = ":A:100:WPA2\n:B:101:WPA2\n:C:xx:WPA2\n:D:-1:WPA2\n:E:50:WPA2:extra\n:F:50\n\n";
    let (out, _) = exec(SystemAction::WifiList, vec![ok(lines)]).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    // G2 de F2, SF M3: las 5 que no se entendieron se cuentan; la vacía, no.
    assert_eq!(
        out.content,
        "A · 100 % · protegida\n(5 líneas no se entendieron; puede faltar alguno)"
    );
    let (out, _) = exec(
        SystemAction::WifiList,
        vec![ok(":A:100:WPA2\n:B:101:WPA2\n")],
    )
    .await;
    assert_eq!(
        out.content,
        "A · 100 % · protegida\n(1 línea no se entendió; puede faltar alguno)"
    );
}

#[tokio::test]
async fn wifi_list_in_use_needs_the_star() {
    let (out, _) = exec(SystemAction::WifiList, vec![ok(" :Casa:78:WPA2\n")]).await;
    assert_eq!(out.content, "Casa · 78 % · protegida");
    let (out, _) = exec(SystemAction::WifiList, vec![ok("* :Casa:78:\n")]).await;
    assert_eq!(out.content, "Casa · 78 % · abierta (conectada)");
}

#[tokio::test]
async fn wifi_list_nmcli_does_not_understand_is_an_error_not_an_empty_list() {
    let (out, fake) = exec(
        SystemAction::WifiList,
        vec![ok("algo raro\notra cosa\n"), ok("enabled\n")],
    )
    .await;
    assert_error(&out, NOT_UNDERSTOOD);
    assert_eq!(fake.calls().len(), 1, "{:?}", fake.argvs());
}

#[tokio::test]
async fn wifi_list_empty_says_whether_the_radio_is_off() {
    for (scan, radio, text) in [
        (ok(""), ok("disabled\n"), "el Wi-Fi está apagado"),
        (ok(""), ok("enabled\n"), "no se ve ninguna red Wi-Fi"),
        // Solo redes ocultas.
        (
            ok("::50:WPA2\n"),
            ok("enabled\n"),
            "no se ve ninguna red Wi-Fi",
        ),
        // Sin saber cómo está la radio, se dice.
        (ok(""), failed(1), RADIO_UNKNOWN),
        (ok(""), timed_out(), RADIO_UNKNOWN),
        (ok(""), failed(8), RADIO_UNKNOWN),
    ] {
        let (out, fake) = exec(SystemAction::WifiList, vec![scan, radio]).await;
        assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
        assert_eq!(out.content, text);
        assert_eq!(fake.calls().len(), 2, "{:?}", fake.argvs());
    }
    let (out, _) = exec(SystemAction::WifiList, vec![ok(""), cancelled()]).await;
    assert_eq!(out.outcome, Outcome::Cancelled, "{}", out.content);
    assert_eq!(out.content, READ_CANCELLED);
}

#[tokio::test]
async fn wifi_list_cut_says_it_is_incomplete() {
    let (out, _) = exec(SystemAction::WifiList, vec![cut(":A:60:WPA2\n:B:5")]).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(out.content, "A · 60 % · protegida\n(lista incompleta)");
    // Sin cortar no se dice.
    let (out, _) = exec(SystemAction::WifiList, vec![ok(":A:60:WPA2\n")]).await;
    assert_eq!(out.content, "A · 60 % · protegida");
}

// ---- wifi_connect ----

#[tokio::test]
async fn wifi_connect_to_a_saved_network_runs_up_with_its_wifi_uuid() {
    let (out, fake) = exec(wifi_connect("Casa"), vec![ok(CONNECTIONS), ok("")]).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(out.content, "conectado a Casa");
    let calls = fake.calls();
    assert_eq!(calls.len(), 2, "{:?}", fake.argvs());
    // El VPN «Casa» no cuenta ni como coincidencia ni como ambigüedad, y su uuid no se usa.
    assert_eq!(calls[1].argv.last().map(String::as_str), Some(CASA_UUID));
    assert!(!calls[1].argv.iter().any(|a| a == "Casa"), "{:?}", calls[1]);
}

#[tokio::test]
async fn wifi_connect_unescapes_saved_names_with_colons() {
    let (out, fake) = exec(
        wifi_connect("Oficina: Piso 2"),
        vec![ok(CONNECTIONS), ok("")],
    )
    .await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_call(
        &fake,
        1,
        "nmcli",
        &["-w", "25", "connection", "up", "uuid", OFICINA_UUID],
        30,
    );
}

#[tokio::test]
async fn wifi_connect_needs_an_exact_match_of_a_wireless_connection() {
    // Solo en mayúsculas/minúsculas, de otro tipo, o ni siquiera guardada: no hay segunda llamada.
    for name in ["casa", "CASA", "Cable", "lo", "Cas", "-x", "desconocida"] {
        let (out, fake) = exec(wifi_connect(name), vec![ok(CONNECTIONS), ok("")]).await;
        assert_error(&out, "no hay ninguna red guardada con ese nombre");
        assert_eq!(fake.calls().len(), 1, "{name}: {:?}", fake.argvs());
    }
}

#[tokio::test]
async fn wifi_connect_unknown_name_lists_only_saved_wireless_names() {
    let (out, _) = exec(wifi_connect("nada"), vec![ok(CONNECTIONS)]).await;
    assert_error(&out, "no hay ninguna red guardada con ese nombre");
    assert!(out.content.contains("Casa"), "{}", out.content);
    assert!(!out.content.contains("Cable"), "{}", out.content);
    assert!(!out.content.contains("lo,"), "{}", out.content);
}

#[tokio::test]
async fn wifi_connect_hints_at_most_10_saved_names() {
    let show: String = (1..=12)
        .map(|i| format!("Red{i:02}:0b5d7a1e-3f2c-4a8b-9c6d-1e2f3a4b5c{i:02}:802-11-wireless\n"))
        .collect();
    let (out, _) = exec(wifi_connect("nada"), vec![ok(&show)]).await;
    assert_error(&out, "no hay ninguna red guardada con ese nombre");
    for i in 1..=10 {
        assert!(
            out.content.contains(&format!("Red{i:02}")),
            "{}",
            out.content
        );
    }
    assert!(!out.content.contains("Red11"), "{}", out.content);
    assert!(!out.content.contains("Red12"), "{}", out.content);
    assert!(out.content.ends_with('…'), "{}", out.content);
}

#[tokio::test]
async fn wifi_connect_duplicated_saved_name_is_ambiguous() {
    let (out, fake) = exec(wifi_connect("Casa Doble"), vec![ok(CONNECTIONS), ok("")]).await;
    assert_error(
        &out,
        "hay varias redes guardadas con ese nombre; no se conectó",
    );
    assert_eq!(fake.calls().len(), 1, "{:?}", fake.argvs());
}

#[tokio::test]
async fn wifi_connect_name_starting_with_dash_never_reaches_nmcli() {
    let (out, fake) = exec(wifi_connect("-guion"), vec![ok(CONNECTIONS), ok("")]).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_call(
        &fake,
        1,
        "nmcli",
        &["-w", "25", "connection", "up", "uuid", GUION_UUID],
        30,
    );
    for argv in fake.argvs() {
        assert!(!argv.iter().any(|a| a.contains("guion")), "{argv:?}");
    }
}

#[tokio::test]
async fn wifi_connect_rejects_invalid_names_without_running_anything() {
    let too_long = "a".repeat(65);
    for name in [too_long.as_str(), "", "a\u{1b}b", "a\u{202E}b", "a\nb"] {
        let fake = FakeRunner::new(vec![ok(CONNECTIONS), ok("")]);
        let out = go(wifi_connect(name), &BOTH, &CancellationToken::new(), &fake).await;
        assert!(out.is_error(), "{name:?}");
        assert!(
            out.content.contains("nombre no válido; no se ejecutó"),
            "{}",
            out.content
        );
        assert!(fake.calls().is_empty(), "{name:?}: {:?}", fake.argvs());
    }
}

#[tokio::test]
async fn wifi_connect_accepts_a_name_of_exactly_64_characters() {
    let name = "ñ".repeat(64);
    let show = format!("{name}:{CASA_UUID}:802-11-wireless\n");
    let (out, fake) = exec(wifi_connect(&name), vec![ok(&show), ok("")]).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(fake.calls().len(), 2, "{:?}", fake.argvs());
}

#[tokio::test]
async fn wifi_connect_profile_without_a_valid_uuid_runs_nothing() {
    for uuid in [
        "no-es-un-uuid",
        "0b5d7a1e-3f2c-4a8b-9c6d-1e2f3a4b5c6",
        "0b5d7a1e-3f2c-4a8b-9c6d-1e2f3a4b5c6dd",
        "0b5d7a1g-3f2c-4a8b-9c6d-1e2f3a4b5c6d",
        "0b5d7a1e3f2c4a8b9c6d1e2f3a4b5c6d",
        "-w-3f2c-4a8b-9c6d-1e2f3a4b5c6d",
    ] {
        let show = format!("Casa:{uuid}:802-11-wireless\n");
        let (out, fake) = exec(wifi_connect("Casa"), vec![ok(&show), ok("")]).await;
        assert_error(&out, NOT_UNDERSTOOD);
        assert_eq!(fake.calls().len(), 1, "{uuid}: {:?}", fake.argvs());
    }
}

#[tokio::test]
async fn wifi_connect_output_nmcli_does_not_understand_is_an_error_not_a_missing_network() {
    let (out, fake) = exec(wifi_connect("Casa"), vec![ok("raro\nCasa\n"), ok("")]).await;
    assert_error(&out, NOT_UNDERSTOOD);
    assert!(!out.content.contains("ninguna red"), "{}", out.content);
    assert_eq!(fake.calls().len(), 1, "{:?}", fake.argvs());
}

// G2 de F2, SF M3: si alguna línea no se entendió, «no hay ninguna» avisa de que puede faltar.
#[tokio::test]
async fn wifi_connect_missing_network_with_unparsed_lines_says_one_may_be_missing() {
    let show = format!("Oficina:{OFICINA_UUID}:802-11-wireless\nraro\n");
    let (out, fake) = exec(wifi_connect("Casa"), vec![ok(&show), ok("")]).await;
    assert_error(&out, "no hay ninguna red guardada con ese nombre");
    assert!(
        out.content
            .ends_with("\n(1 línea no se entendió; puede faltar alguno)"),
        "{}",
        out.content
    );
    assert_eq!(fake.calls().len(), 1, "{:?}", fake.argvs());
}

#[tokio::test]
async fn wifi_connect_with_a_cut_list_runs_nothing() {
    let partial = format!("Casa:{CASA_UUID}:802-11-wireless\nOficina\\: Piso 2:5a0c2f6d");
    // Sin coincidencia en la parte entera: no es «no existe».
    let (out, fake) = exec(wifi_connect("Oficina: Piso 2"), vec![cut(&partial), ok("")]).await;
    assert_error(&out, TOO_LONG);
    assert_eq!(fake.calls().len(), 1, "{:?}", fake.argvs());
    // Con una sola, un duplicado podría estar en la parte perdida.
    let (out, fake) = exec(wifi_connect("Casa"), vec![cut(&partial), ok("")]).await;
    assert_error(&out, TOO_LONG);
    assert_eq!(fake.calls().len(), 1, "{:?}", fake.argvs());
    // Con dos ya es ambigua.
    let doubled = format!("Casa:{CASA_UUID}:802-11-wireless\nCasa:{GUION_UUID}:802-11-wireless\nX");
    let (out, fake) = exec(wifi_connect("Casa"), vec![cut(&doubled), ok("")]).await;
    assert_error(&out, "hay varias redes guardadas con ese nombre");
    assert_eq!(fake.calls().len(), 1, "{:?}", fake.argvs());
}

#[tokio::test]
async fn wifi_connect_without_saved_wifi_networks_says_so() {
    let show = "Cable:3e8a0d4b-6c5f-4dbe-af90-4b5c6d7e8f90:802-3-ethernet\n";
    let (out, fake) = exec(wifi_connect("Casa"), vec![ok(show), ok("")]).await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert_eq!(
        out.content,
        "no hay ninguna red guardada con ese nombre; no se conectó. No hay redes Wi-Fi guardadas."
    );
    assert_eq!(fake.calls().len(), 1, "{:?}", fake.argvs());
}

#[tokio::test]
async fn wifi_connect_failure_does_not_leak_stderr_or_ask_for_a_password() {
    let (out, fake) = exec(wifi_connect("Casa"), vec![ok(CONNECTIONS), failed(4)]).await;
    assert_error(&out, "no se pudo conectar");
    assert_eq!(out.exit_code, Some(4));
    assert_eq!(fake.calls().len(), 2);
}

#[tokio::test]
async fn wifi_connect_timeout_on_up_may_have_landed() {
    let (out, _) = exec(wifi_connect("Casa"), vec![ok(CONNECTIONS), timed_out()]).await;
    assert_error(&out, UNCONFIRMED);
    // La salida 3 es el `-w 25` vencido: también pudo llegar.
    let (out, _) = exec(wifi_connect("Casa"), vec![ok(CONNECTIONS), failed(3)]).await;
    assert_error(&out, UNCONFIRMED);
    assert_eq!(out.exit_code, Some(3));
    let (out, _) = exec(wifi_connect("Casa"), vec![ok(CONNECTIONS), failed(8)]).await;
    assert_error(&out, "NetworkManager no está en marcha");
}

#[tokio::test]
async fn wifi_connect_failures_while_reading_saved_networks_stop_there() {
    let (out, fake) = exec(wifi_connect("Casa"), vec![failed(8), ok("")]).await;
    assert_error(&out, "NetworkManager no está en marcha");
    assert_eq!(fake.calls().len(), 1);

    let (out, fake) = exec(wifi_connect("Casa"), vec![failed(1), ok("")]).await;
    assert_error(&out, "no se pudo");
    assert_eq!(fake.calls().len(), 1);

    // Leer no cambia nada: el plazo vencido es «no se pudo …», no «pudo llegar»; ni la salida 3.
    for first in [timed_out(), failed(3)] {
        let (out, fake) = exec(wifi_connect("Casa"), vec![first, ok("")]).await;
        assert_error(&out, "no se pudo");
        assert!(!out.content.contains("pudo llegar"), "{}", out.content);
        assert_eq!(fake.calls().len(), 1);
    }
}

// ---- wifi_on / wifi_off y fallos comunes de nmcli ----

#[tokio::test]
async fn wifi_on_and_off_have_their_fixed_texts() {
    let (out, _) = exec(SystemAction::WifiOn, vec![ok("")]).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(out.content, "Wi-Fi encendido");
    let (out, _) = exec(SystemAction::WifiOff, vec![ok("")]).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(out.content, WIFI_OFF_TEXT);
}

#[tokio::test]
async fn wifi_on_off_report_failures_without_leaking_stderr() {
    for action in [SystemAction::WifiOn, SystemAction::WifiOff] {
        let (out, _) = exec(action.clone(), vec![failed(8)]).await;
        assert_error(&out, "NetworkManager no está en marcha");
        let (out, _) = exec(action.clone(), vec![failed(1)]).await;
        assert_error(&out, "no se pudo");
        let (out, _) = exec(action, vec![timed_out()]).await;
        assert_error(&out, UNCONFIRMED);
    }
}

#[tokio::test]
async fn every_nmcli_action_reports_a_missing_nmcli() {
    for action in [
        SystemAction::WifiList,
        wifi_connect("Casa"),
        SystemAction::WifiOn,
        SystemAction::WifiOff,
    ] {
        let fake = FakeRunner::new(vec![ok(CONNECTIONS)]);
        // Solo está bluetoothctl.
        let out = go(
            action.clone(),
            &["bluetoothctl"],
            &CancellationToken::new(),
            &fake,
        )
        .await;
        assert_eq!(out.outcome, Outcome::Error, "{action:?}");
        assert_eq!(out.content, "no está nmcli en el sistema (NetworkManager)");
        assert!(fake.calls().is_empty(), "{action:?}: {:?}", fake.argvs());
    }
}

#[tokio::test]
async fn wifi_list_failures_use_fixed_texts() {
    let (out, _) = exec(SystemAction::WifiList, vec![failed(8)]).await;
    assert_error(&out, "NetworkManager no está en marcha");
    let (out, _) = exec(SystemAction::WifiList, vec![failed(1)]).await;
    assert_error(&out, "no se pudo");
    let (out, _) = exec(SystemAction::WifiList, vec![timed_out()]).await;
    assert_error(&out, "no se pudo");
    assert!(!out.content.contains("pudo llegar"), "{}", out.content);
}

// ---- Bluetooth: listar ----

#[tokio::test]
async fn bt_list_shows_paired_devices_and_ignores_noise_and_malformed_lines() {
    let (out, _) = exec(SystemAction::BtList, vec![ok(BT_DEVICES)]).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    // Sin el ruido (`Agent registered`, `[CHG] …`, `[NEW] Device …`, el *prompt*) ni las MAC mal
    // formadas (`ZZ:…`, la corta).
    // G2 de F2, SF M3: las 2 líneas `Device ` mal formadas se cuentan; el ruido, no.
    assert_eq!(
        out.content,
        "Auriculares Sony (AA:BB:CC:DD:EE:FF)\n\
         Altavoz Cocina (11:22:33:44:55:66)\n\
         Altavoz Cocina (11:22:33:44:55:77)\n\
         Teclado (22:33:44:55:66:77)\n\
         (2 líneas no se entendieron; puede faltar alguno)"
    );
}

#[tokio::test]
async fn bt_malformed_macs_are_not_devices() {
    let lines = "Device A:B:C:D:E:F Uno\n\
                 Device AA:BB:CC:DD:EE:FFF Dos\n\
                 Device AA:BB:CC:DD:EE:FF:00 Tres\n\
                 Device -h:BB:CC:DD:EE:FF Cuatro\n\
                 Device AA-BB-CC-DD-EE-FF Cinco\n\
                 Device AA:BB:CC:DD:EE:GG Seis\n\
                 Device AA:BB:CC:DD:EE:FF\n";
    // G2 de F2, SF M3: si no se entiende ninguna, «no hay» sería falso.
    let (out, _) = exec(SystemAction::BtList, vec![ok(lines)]).await;
    assert_error(&out, BT_NOT_UNDERSTOOD);
    assert!(!out.content.contains(NO_DEVICES), "{}", out.content);
    for name in ["Uno", "Dos", "Tres", "Cuatro", "Cinco", "Seis"] {
        let (out, fake) = exec(bt_connect(name), vec![ok(lines), info(SONY_MAC)]).await;
        assert_error(&out, BT_NOT_UNDERSTOOD);
        assert_eq!(fake.calls().len(), 1, "{name}: {:?}", fake.argvs());
    }
    // Con uno bueno, los malos no son dispositivos y el «no hay ninguno» avisa de que puede faltar.
    let with_one = format!("{lines}Device {TECLADO_MAC} Teclado\n");
    for name in ["Uno", "Seis"] {
        let (out, fake) = exec(bt_connect(name), vec![ok(&with_one), info(SONY_MAC)]).await;
        assert_error(&out, "no hay ningún dispositivo emparejado con ese nombre");
        assert!(
            out.content
                .ends_with("\n(7 líneas no se entendieron; puede faltar alguno)"),
            "{}",
            out.content
        );
        assert_eq!(fake.calls().len(), 1, "{name}: {:?}", fake.argvs());
    }
}

#[tokio::test]
async fn bt_list_without_devices_says_so() {
    for stdout in ["", "Agent registered\n[bluetooth]# \n"] {
        let (out, _) = exec(SystemAction::BtList, vec![ok(stdout)]).await;
        assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
        assert_eq!(out.content, NO_DEVICES);
    }
}

#[tokio::test]
async fn bt_list_sanitizes_aliases() {
    let devices = "Device 33:44:55:66:77:88 Mal\u{1b}Nombre\n";
    let (out, _) = exec(SystemAction::BtList, vec![ok(devices)]).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert!(
        out.content.contains("Mal\u{FFFD}Nombre"),
        "{:?}",
        out.content
    );
    assert!(!out.content.contains('\u{1b}'), "{:?}", out.content);
}

#[tokio::test]
async fn bluetooth_without_adapter_says_so_and_runs_nothing_else() {
    let in_stderr = CmdOutput {
        stderr: b"No default controller available\n".to_vec(),
        ..failed(1)
    };
    for action in [
        SystemAction::BtList,
        bt_connect("Teclado"),
        bt_disconnect("Teclado"),
    ] {
        for first in [ok(BT_NO_CONTROLLER), in_stderr.clone()] {
            let (out, fake) = exec(
                action.clone(),
                vec![first, info(TECLADO_MAC), ok("Connection successful")],
            )
            .await;
            assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
            assert_eq!(out.content, "no hay adaptador Bluetooth");
            assert_eq!(fake.calls().len(), 1, "{:?}", fake.argvs());
        }
    }
}

#[tokio::test]
async fn bluetooth_list_failures_are_not_taken_for_a_missing_adapter() {
    // Salida distinta de 0 sin «No default controller», o el plazo vencido.
    for first in [failed(1), timed_out()] {
        let (out, fake) = exec(SystemAction::BtList, vec![first]).await;
        assert_error(&out, "no se pudo ver los dispositivos Bluetooth");
        assert!(!out.content.contains("adaptador"), "{}", out.content);
        assert_eq!(fake.calls().len(), 1);
    }
    // En una línea `Device ` es el alias de un dispositivo, no un aviso de `bluetoothctl`.
    let alias = "Device 33:44:55:66:77:88 No default controller\n";
    let (out, _) = exec(SystemAction::BtList, vec![ok(alias)]).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(out.content, "No default controller (33:44:55:66:77:88)");
}

#[tokio::test]
async fn bt_list_timeout_is_a_plain_failure() {
    let (out, _) = exec(SystemAction::BtList, vec![timed_out()]).await;
    assert_error(&out, "no se pudo");
    assert!(!out.content.contains("pudo llegar"), "{}", out.content);
}

#[tokio::test]
async fn bluetooth_actions_report_a_missing_bluetoothctl() {
    for action in [
        SystemAction::BtList,
        bt_connect("Teclado"),
        bt_disconnect("Teclado"),
    ] {
        let fake = FakeRunner::new(vec![ok(BT_DEVICES)]);
        let out = go(action.clone(), &["nmcli"], &CancellationToken::new(), &fake).await;
        assert_eq!(out.outcome, Outcome::Error, "{action:?}");
        assert_eq!(out.content, "no está bluetoothctl en el sistema");
        assert!(fake.calls().is_empty(), "{action:?}: {:?}", fake.argvs());
    }
}

// ---- Bluetooth: conectar y desconectar ----

#[tokio::test]
async fn bt_connect_matches_alias_ignoring_case_and_sends_only_the_mac() {
    for name in ["Auriculares Sony", "auriculares sony", "AURICULARES SONY"] {
        let (out, fake) = exec(
            bt_connect(name),
            vec![
                ok(BT_DEVICES),
                info(SONY_MAC),
                ok("Attempting to connect\nConnection successful\n"),
            ],
        )
        .await;
        assert_eq!(out.outcome, Outcome::Ok, "{name}: {}", out.content);
        assert_eq!(out.content, "conectado a Auriculares Sony");
        let calls = fake.calls();
        assert_eq!(calls.len(), 3, "{:?}", fake.argvs());
        assert_eq!(calls[1].argv[1..], ["info", SONY_MAC]);
        assert_eq!(calls[2].argv[1..], ["--timeout", "20", "connect", SONY_MAC]);
        for call in &calls {
            assert!(
                !call
                    .argv
                    .iter()
                    .any(|a| a.contains("Sony") || a.contains(name)),
                "{:?}",
                call.argv
            );
        }
    }
}

#[tokio::test]
async fn bt_connect_success_needs_exit_0_and_its_own_success_line() {
    let run = |stdout: CmdOutput| {
        exec(
            bt_connect("Teclado"),
            vec![ok(BT_DEVICES), info(TECLADO_MAC), stdout],
        )
    };
    // Con su línea de éxito, sin distinguir mayúsculas y con espacios delante.
    for stdout in [
        "Connection successful",
        "Connection Successful",
        "Attempting to connect\n   Connection successful\n",
    ] {
        let (out, _) = run(ok(stdout)).await;
        assert_eq!(out.outcome, Outcome::Ok, "{stdout:?}: {}", out.content);
        assert_eq!(out.content, "conectado a Teclado");
    }
    // Salida 0 con un «Failed to»: no se hizo.
    let (out, fake) = run(ok("Failed to connect: org.bluez.Error.Failed\n")).await;
    assert_error(&out, "no se pudo conectar a Teclado");
    assert_eq!(fake.calls().len(), 3);
    // Salida 0 sin éxito ni fallo: pudo llegar. Ni un evento `[CHG]`, ni un alias, ni el éxito de la
    // otra orden cuentan como éxito.
    for stdout in [
        "",
        "Attempting to connect to 22:33:44:55:66:77\n",
        "[CHG] Device 22:33:44:55:66:77 Connection successful\n",
        "Device 22:33:44:55:66:77 Connection successful\n",
        "Successful disconnected\n",
        "[CHG] Device 22:33:44:55:66:77 Failed to connect\n",
    ] {
        let (out, _) = run(ok(stdout)).await;
        assert_error(&out, UNCONFIRMED);
    }
    // Con éxito pero salida distinta de 0.
    let both = CmdOutput {
        stdout: b"Connection successful".to_vec(),
        ..failed(1)
    };
    let (out, _) = run(both).await;
    assert_error(&out, "no se pudo conectar");
}

#[tokio::test]
async fn bt_connect_timeout_may_have_landed() {
    let (out, _) = exec(
        bt_connect("Teclado"),
        vec![ok(BT_DEVICES), info(TECLADO_MAC), timed_out()],
    )
    .await;
    assert_error(&out, UNCONFIRMED);
    let (out, _) = exec(
        bt_disconnect("Teclado"),
        vec![ok(BT_DEVICES), info(TECLADO_MAC), timed_out()],
    )
    .await;
    assert_error(&out, UNCONFIRMED);
}

#[tokio::test]
async fn bt_ambiguous_alias_lists_candidates_and_runs_nothing_else() {
    for action in [
        bt_connect("altavoz cocina"),
        bt_disconnect("Altavoz Cocina"),
    ] {
        let (out, fake) = exec(action, vec![ok(BT_DEVICES), ok("Connection successful")]).await;
        assert_error(&out, "Altavoz Cocina (11:22:33:44:55:66)");
        assert!(
            out.content.contains("Altavoz Cocina (11:22:33:44:55:77)"),
            "{}",
            out.content
        );
        assert_eq!(fake.calls().len(), 1, "{:?}", fake.argvs());
    }
}

#[tokio::test]
async fn bt_unknown_alias_runs_nothing_else() {
    // También los alias de las líneas mal formadas o de ruido, y un nombre que parece una opción.
    for name in [
        "Radio",
        "Roto",
        "Corto",
        "Ruido",
        "-x",
        "Sony",
        "Auriculares",
    ] {
        for action in [bt_connect(name), bt_disconnect(name)] {
            let (out, fake) = exec(action, vec![ok(BT_DEVICES), ok("Connection successful")]).await;
            assert_error(&out, "no hay ningún dispositivo emparejado con ese nombre");
            assert_eq!(fake.calls().len(), 1, "{name}: {:?}", fake.argvs());
        }
    }
}

#[tokio::test]
async fn bt_order_with_a_cut_list_runs_nothing() {
    // La línea cortada diría «Auriculares»: no debe coincidir.
    let partial = "Device 22:33:44:55:66:77 Teclado\nDevice AA:BB:CC:DD:EE:FF Auriculares";
    let (out, fake) = exec(
        bt_connect("Auriculares"),
        vec![cut(partial), info(SONY_MAC), ok("Connection successful")],
    )
    .await;
    assert_error(&out, TOO_LONG);
    assert_eq!(fake.calls().len(), 1, "{:?}", fake.argvs());
    // Con una sola coincidencia tampoco: un duplicado podría estar en la parte perdida.
    for action in [bt_connect("Teclado"), bt_disconnect("Teclado")] {
        let (out, fake) = exec(
            action,
            vec![cut(partial), info(TECLADO_MAC), ok("Connection successful")],
        )
        .await;
        assert_error(&out, TOO_LONG);
        assert_eq!(fake.calls().len(), 1, "{:?}", fake.argvs());
    }
    // `bt_list` enseña la parte entera y avisa.
    let (out, _) = exec(SystemAction::BtList, vec![cut(partial)]).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(
        out.content,
        "Teclado (22:33:44:55:66:77)\n(lista incompleta)"
    );
}

#[tokio::test]
async fn bt_order_without_paired_devices_says_so() {
    for (action, not_done) in [
        (bt_connect("Teclado"), "no se conectó"),
        (bt_disconnect("Teclado"), "no se desconectó"),
    ] {
        let (out, fake) = exec(action, vec![ok("Agent registered\n"), info(TECLADO_MAC)]).await;
        assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
        assert_eq!(
            out.content,
            format!(
                "no hay ningún dispositivo emparejado con ese nombre; {not_done}. \
                 No hay dispositivos emparejados."
            )
        );
        assert_eq!(fake.calls().len(), 1, "{:?}", fake.argvs());
    }
}

#[tokio::test]
async fn bt_connect_exit_3_or_8_is_not_read_as_networkmanager() {
    for code in [3, 8] {
        let (out, _) = exec(
            bt_connect("Teclado"),
            vec![ok(BT_DEVICES), info(TECLADO_MAC), failed(code)],
        )
        .await;
        assert_error(&out, "no se pudo conectar a Teclado");
        assert!(!out.content.contains("NetworkManager"), "{}", out.content);
        assert!(!out.content.contains("pudo llegar"), "{}", out.content);
        assert_eq!(out.exit_code, Some(code));
    }
}

#[tokio::test]
async fn bt_info_without_address_type_or_after_a_notice_is_accepted() {
    let bare = format!("Device {SONY_MAC}\n\tAlias: Auriculares Sony\n\tPaired: yes\n");
    let notice_first = format!("Agent registered\n{BT_INFO}");
    for reply in [bare, notice_first] {
        let (out, fake) = exec(
            bt_connect("Auriculares Sony"),
            vec![ok(BT_DEVICES), ok(&reply), ok("Connection successful")],
        )
        .await;
        assert_eq!(out.outcome, Outcome::Ok, "{reply:?}: {}", out.content);
        assert_eq!(fake.calls().len(), 3, "{:?}", fake.argvs());
    }
}

#[tokio::test]
async fn bt_order_needs_info_to_confirm_the_pairing() {
    let paired_twice = format!("{BT_INFO}\tPaired: no\n");
    let paired_yes_twice = format!("{BT_INFO}\tPaired: yes\n");
    let not_paired = BT_INFO.replace("Paired: yes", "Paired: no");
    let no_paired_line = BT_INFO.replace("\tPaired: yes\n", "");
    let other_device = BT_INFO.replace(SONY_MAC, "11:22:33:44:55:66");
    let yesterday = BT_INFO.replace("Paired: yes", "Paired: yesterday");
    let longer_mac = BT_INFO.replace(SONY_MAC, "AA:BB:CC:DD:EE:FF0");
    let infos = [
        ok(&paired_twice),
        ok(&paired_yes_twice),
        ok(&not_paired),
        ok(&no_paired_line),
        ok(&other_device),
        ok(&yesterday),
        ok(&longer_mac),
        ok(""),
        cut(&BT_INFO[..BT_INFO.len() - 1]),
        failed(1),
        timed_out(),
    ];
    for reply in infos {
        for action in [
            bt_connect("Auriculares Sony"),
            bt_disconnect("Auriculares Sony"),
        ] {
            let (out, fake) = exec(
                action,
                vec![ok(BT_DEVICES), reply.clone(), ok("Connection successful")],
            )
            .await;
            assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
            assert_eq!(out.content, NOT_VERIFIED, "{:?}", reply.stdout);
            assert_eq!(fake.calls().len(), 2, "{:?}", fake.argvs());
        }
    }
}

#[tokio::test]
async fn bt_disconnect_follows_the_same_rules() {
    let (out, fake) = exec(
        bt_disconnect("auriculares sony"),
        vec![
            ok(BT_DEVICES),
            info(SONY_MAC),
            ok("Attempting to disconnect\nSuccessful disconnected\n"),
        ],
    )
    .await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(out.content, "desconectado de Auriculares Sony");
    assert_eq!(fake.calls().len(), 3);

    let (out, _) = exec(
        bt_disconnect("Teclado"),
        vec![
            ok(BT_DEVICES),
            info(TECLADO_MAC),
            ok("Failed to disconnect: org.bluez.Error.Failed\n"),
        ],
    )
    .await;
    assert_error(&out, "no se pudo desconectar de Teclado");
    for stdout in ["", "Connection successful\n"] {
        let (out, _) = exec(
            bt_disconnect("Teclado"),
            vec![ok(BT_DEVICES), info(TECLADO_MAC), ok(stdout)],
        )
        .await;
        assert_error(&out, UNCONFIRMED);
    }
}

// ---- cancelación y acción ajena ----

#[tokio::test]
async fn cancelled_run_reports_cancelled_and_stops() {
    for (action, text) in [
        (SystemAction::WifiList, READ_CANCELLED),
        (wifi_connect("Casa"), READ_CANCELLED),
        (SystemAction::WifiOn, ORDER_CANCELLED),
        (SystemAction::WifiOff, ORDER_CANCELLED),
        (SystemAction::BtList, READ_CANCELLED),
        (bt_connect("Teclado"), READ_CANCELLED),
        (bt_disconnect("Teclado"), READ_CANCELLED),
    ] {
        // Con `delay`, el `FakeRunner` devuelve `cancelled: true` si el token ya está cancelado.
        let fake = FakeRunner::new(vec![ok(CONNECTIONS), ok(BT_DEVICES), ok("")])
            .with_delay(Duration::from_secs(30));
        let cancel = CancellationToken::new();
        cancel.cancel();
        let out = go(action.clone(), &BOTH, &cancel, &fake).await;
        assert_eq!(
            out.outcome,
            Outcome::Cancelled,
            "{action:?}: {}",
            out.content
        );
        assert_eq!(out.content, text, "{action:?}");
        assert_eq!(fake.calls().len(), 1, "{action:?}: {:?}", fake.argvs());
    }
}

#[tokio::test]
async fn cancelling_a_launched_order_says_it_may_have_landed() {
    for (action, outputs) in [
        (wifi_connect("Casa"), vec![ok(CONNECTIONS), cancelled()]),
        (
            bt_connect("Teclado"),
            vec![ok(BT_DEVICES), info(TECLADO_MAC), cancelled()],
        ),
        (
            bt_disconnect("Teclado"),
            vec![ok(BT_DEVICES), info(TECLADO_MAC), cancelled()],
        ),
    ] {
        let (out, _) = exec(action.clone(), outputs).await;
        assert_eq!(out.outcome, Outcome::Cancelled, "{action:?}");
        assert_eq!(out.content, ORDER_CANCELLED, "{action:?}");
    }
    // Cancelado en `info`: la orden no llegó a lanzarse.
    let (out, fake) = exec(
        bt_connect("Teclado"),
        vec![ok(BT_DEVICES), cancelled(), ok("Connection successful")],
    )
    .await;
    assert_eq!(out.outcome, Outcome::Cancelled, "{}", out.content);
    assert_eq!(out.content, READ_CANCELLED);
    assert_eq!(fake.calls().len(), 2, "{:?}", fake.argvs());
}
