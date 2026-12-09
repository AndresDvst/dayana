#![cfg(target_os = "linux")]
#![allow(clippy::expect_used)]
// en pruebas, un fallo de preparación debe abortar con mensaje
// Este binario de pruebas no barre (`reaper::sweep`): lanzar sin el registro no le quita un hijo a
// nadie.
#![allow(clippy::disallowed_methods)]
//! F6-SECa (RF-05, CC-12.4, CC-03.3): plazos de `lock`/`suspend`, ráfaga de cierres de procesos y
//! Wi-Fi/Bluetooth con contenido ajeno. Sin red; el único efecto real es la señal a un `sleep` hijo.
//!
//! CONTRATO (ficha F6-SECa, `docs/planes/fase-6.md`):
//! - `policy::risk::Recent { kills_last_minute: u8, power_recently: bool }` (`Default`, `Clone`,
//!   `PartialEq`, `Eq`, `Debug`) y `PolicyEnv::recent: Recent`.
//! - `classify`: `WifiConnect`, `WifiOff` y `BtDisconnect` van con `external` (limpia → `Allow`,
//!   contaminada → `Confirm(External)`); `ProcessKill` no prohibido con `kills_last_minute >= 3` →
//!   `Confirm(External)` (el pid 1 y el del demonio siguen en `Deny` con cualquier valor); `Lock` o
//!   `Suspend` con `power_recently` → `Confirm(Power)`.
//! - Constantes `KILL_BURST = 3`, `KILL_WINDOW = 60 s`, `POWER_REPEAT = 10 min` (un plazo para los dos).
//! - `Executor::recent() -> Recent`: registro propio del `Executor` (compartido por voz y texto) que
//!   anota, tras `run`, solo los `ProcessKill`, `Lock` y `Suspend` que salieron con `Ok`, con el
//!   reloj de `tokio::time` (pausable). El turno lo copia a `PolicyEnv::recent`.

use crate::common;
use common::approve;
use common::fake_runner::FakeRunner;
use common::policy_env::env_at;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::{Child, Command};
use std::sync::Arc;
use std::time::Duration;

use dayana::exec::Executor;
use dayana::policy::approval::ApprovedBy;
use dayana::policy::risk::{PolicyEnv, Reason, Recent, Risk, classify};
use dayana::policy::{Denied, authorize};
use dayana::tools::{Action, SystemAction};
use dayana_common::db::Outcome;
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;

const DAEMON_PID: u32 = 4242;

fn recent(kills: u8, power: bool) -> Recent {
    Recent {
        kills_last_minute: kills,
        power_recently: power,
    }
}

fn env(tainted: bool, recent: Recent) -> PolicyEnv {
    PolicyEnv {
        tainted,
        recent,
        ..env_at("/home/prueba", DAEMON_PID)
    }
}

fn sys(a: SystemAction) -> Action {
    Action::System(a)
}

fn name() -> String {
    "casa".to_owned()
}

fn kill(pid: u32) -> Action {
    sys(SystemAction::ProcessKill { pid })
}

// ---- por tabla ----

#[test]
fn recent_default_is_empty() {
    assert_eq!(Recent::default(), recent(0, false));
}

#[test]
fn wifi_and_bluetooth_with_foreign_content_need_approval() {
    let confirm = Risk::Confirm(Reason::External);
    let table = [
        (sys(SystemAction::WifiOff), true),
        (sys(SystemAction::WifiConnect { name: name() }), true),
        (sys(SystemAction::BtDisconnect { name: name() }), true),
        (sys(SystemAction::WifiOn), false),
        (sys(SystemAction::BtConnect { name: name() }), false),
        (sys(SystemAction::WifiList), false),
    ];
    for (a, asks) in table {
        assert_eq!(
            classify(&a, &env(false, Recent::default())),
            Risk::Allow,
            "{a:?} limpia"
        );
        let want = if asks { confirm } else { Risk::Allow };
        assert_eq!(
            classify(&a, &env(true, Recent::default())),
            want,
            "{a:?} contaminada"
        );
    }
}

#[test]
fn kill_burst_threshold_is_three() {
    for (n, want) in [
        (0, Risk::Allow),
        (2, Risk::Allow),
        (3, Risk::Confirm(Reason::External)),
        (4, Risk::Confirm(Reason::External)),
        (u8::MAX, Risk::Confirm(Reason::External)),
    ] {
        assert_eq!(
            classify(&kill(500), &env(false, recent(n, false))),
            want,
            "{n} cierres"
        );
    }
}

#[test]
fn protected_kill_stays_denied_with_any_burst() {
    for pid in [0, 1, DAEMON_PID, u32::MAX] {
        for n in [0, 2, 3, u8::MAX] {
            let r = classify(&kill(pid), &env(false, recent(n, true)));
            assert!(matches!(r, Risk::Deny(_)), "pid {pid} con {n}: {r:?}");
        }
    }
}

#[test]
fn lock_and_suspend_repeat_needs_approval() {
    for a in [sys(SystemAction::Lock), sys(SystemAction::Suspend)] {
        assert_eq!(
            classify(&a, &env(false, recent(0, false))),
            Risk::Allow,
            "{a:?}"
        );
        assert_eq!(
            classify(&a, &env(false, recent(0, true))),
            Risk::Confirm(Reason::Power),
            "{a:?}"
        );
        // los cierres recientes no afectan a la energía, ni al revés
        assert_eq!(
            classify(&a, &env(false, recent(9, false))),
            Risk::Allow,
            "{a:?}"
        );
    }
    assert_eq!(
        classify(&kill(500), &env(false, recent(0, true))),
        Risk::Allow
    );
}

// ---- CC-03.3 con `authorize` ----

#[test]
fn tainted_wifi_off_is_not_asked_and_runs_once_approved() {
    let e = env(true, Recent::default());
    assert!(matches!(
        authorize(sys(SystemAction::WifiOff), &e, None),
        Err(Denied::NotAsked)
    ));
    let ok = authorize(
        sys(SystemAction::WifiOff),
        &e,
        approve::approved(ApprovedBy::Window),
    )
    .expect("aprobada");
    assert_eq!(ok.risk(), Risk::Confirm(Reason::External));
    assert!(ok.approval().is_some(), "debe guardar su aprobación");
}

#[test]
fn fourth_kill_without_approval_is_not_asked() {
    let e = env(false, recent(3, false));
    assert!(matches!(
        authorize(kill(500), &e, None),
        Err(Denied::NotAsked)
    ));
    let ok = authorize(kill(500), &e, approve::approved(ApprovedBy::Window)).expect("aprobada");
    assert!(ok.approval().is_some());
}

// ---- el registro del Executor ----

/// Un `sleep` hijo que se mata y se recoge al soltarlo.
struct Sleeper(Child);

impl Sleeper {
    fn spawn() -> Self {
        let s = Self(
            Command::new("sleep")
                .arg("1000")
                .spawn()
                .expect("lanzar sleep"),
        );
        // `spawn` vuelve antes del `execve`: hasta que cambia el nombre, `/proc` da el de la prueba.
        let status = format!("/proc/{}/status", s.0.id());
        for _ in 0..5000 {
            if fs::read_to_string(&status).is_ok_and(|st| st.starts_with("Name:\tsleep\n")) {
                return s;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        panic!("sleep no terminó su execve en 5 s");
    }
}

impl Drop for Sleeper {
    fn drop(&mut self) {
        if self.0.kill().is_err() {
            // ya estaba muerto
        }
        if self.0.wait().is_err() {
            // ya recogido
        }
    }
}

/// Entorno real (uid y demonio propios) con lo reciente que lleva el ejecutor.
fn real_env(ex: &Executor<FakeRunner>) -> PolicyEnv {
    PolicyEnv {
        uid: rustix::process::getuid().as_raw(),
        recent: ex.recent(),
        ..env_at(std::env::temp_dir(), std::process::id())
    }
}

/// Carpeta con `loginctl` y `systemctl` falsos: el ejecutor no busca los de verdad.
fn power_bins() -> TempDir {
    let d = TempDir::new().expect("tempdir");
    for n in ["loginctl", "systemctl"] {
        let p = d.path().join(n);
        fs::write(&p, "#!/bin/sh\nexit 0\n").expect("escribir programa");
        fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).expect("permisos");
    }
    d
}

fn executor(outputs: Vec<dayana::exec::CmdOutput>, bins: &TempDir) -> Arc<Executor<FakeRunner>> {
    Arc::new(
        Executor::new(FakeRunner::new(outputs)).with_system_dirs(vec![bins.path().to_path_buf()]),
    )
}

/// Cierra un `sleep` por el ejecutor, sin aprobación (tiene que ser `Allow`), y espera `Ok`.
async fn kill_ok(ex: &Executor<FakeRunner>) {
    let s = Sleeper::spawn();
    let auth = authorize(kill(s.0.id()), &real_env(ex), None).expect("debía ser Allow");
    let out = ex.run(auth, &CancellationToken::new()).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
}

async fn power_ok(ex: &Executor<FakeRunner>, a: SystemAction) {
    let auth = authorize(sys(a), &real_env(ex), None).expect("debía ser Allow");
    let out = ex.run(auth, &CancellationToken::new()).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
}

fn kill_asks(ex: &Executor<FakeRunner>) -> bool {
    matches!(
        authorize(kill(500), &real_env(ex), None),
        Err(Denied::NotAsked)
    )
}

#[tokio::test(start_paused = true)]
async fn new_executor_has_an_empty_log() {
    let bins = power_bins();
    assert_eq!(executor(vec![], &bins).recent(), Recent::default());
}

#[tokio::test(start_paused = true)]
async fn three_closed_processes_make_the_fourth_ask_until_the_window_ends() {
    let bins = power_bins();
    let ex = executor(vec![], &bins);
    for n in 1..=3u8 {
        assert!(!kill_asks(&ex), "el cierre {n} no debía pedir aprobación");
        kill_ok(&ex).await;
    }
    assert_eq!(ex.recent().kills_last_minute, 3);
    assert!(kill_asks(&ex), "el 4.º debía pedir aprobación");
    tokio::time::advance(Duration::from_secs(61)).await;
    assert_eq!(ex.recent().kills_last_minute, 0);
    assert!(!kill_asks(&ex), "pasados 61 s vuelve a Allow");
}

#[tokio::test(start_paused = true)]
async fn a_kill_that_failed_does_not_count() {
    let bins = power_bins();
    let ex = executor(vec![], &bins);
    // pid de un hijo ya recogido: no existe, el cierre da error
    let mut gone = Command::new("true").spawn().expect("lanzar true");
    let pid = gone.id();
    assert!(gone.wait().expect("esperar true").success());
    for _ in 0..3 {
        let auth = authorize(kill(pid), &real_env(&ex), None).expect("debía ser Allow");
        let out = ex.run(auth, &CancellationToken::new()).await;
        assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    }
    assert_eq!(ex.recent().kills_last_minute, 0);
    assert!(!kill_asks(&ex));
}

#[tokio::test(start_paused = true)]
async fn a_failed_lock_does_not_count() {
    let bins = power_bins();
    let failed = dayana::exec::CmdOutput {
        exit_code: Some(1),
        ..FakeRunner::ok("")
    };
    let ex = executor(vec![failed], &bins);
    let auth = authorize(sys(SystemAction::Lock), &real_env(&ex), None).expect("Allow");
    let out = ex.run(auth, &CancellationToken::new()).await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert!(!ex.recent().power_recently);
}

#[tokio::test(start_paused = true)]
async fn lock_then_suspend_asks_until_ten_minutes_pass() {
    let bins = power_bins();
    let ex = executor(vec![FakeRunner::ok(""), FakeRunner::ok("")], &bins);
    assert!(!ex.recent().power_recently);
    power_ok(&ex, SystemAction::Lock).await;
    assert!(ex.recent().power_recently);
    let again = authorize(sys(SystemAction::Suspend), &real_env(&ex), None);
    assert!(matches!(again, Err(Denied::NotAsked)), "suspend tras lock");
    tokio::time::advance(Duration::from_secs(599)).await;
    assert!(
        ex.recent().power_recently,
        "a los 9 min 59 s sigue el plazo"
    );
    tokio::time::advance(Duration::from_secs(2)).await;
    assert!(!ex.recent().power_recently);
    power_ok(&ex, SystemAction::Suspend).await;
}

#[tokio::test(start_paused = true)]
async fn kills_by_voice_and_by_text_add_up() {
    let bins = power_bins();
    let by_voice = executor(vec![], &bins);
    let by_text = Arc::clone(&by_voice); // un solo `Executor` en el demonio (main.rs)
    kill_ok(&by_voice).await;
    // el 4.º ya pide aprobación: 1 por voz y 2 por texto llegan a `KILL_BURST`
    for _ in 0..2 {
        kill_ok(&by_text).await;
    }
    assert_eq!(by_voice.recent().kills_last_minute, 3);
    assert!(kill_asks(&by_voice));
    assert!(kill_asks(&by_text));
}

#[tokio::test(start_paused = true)]
async fn the_kill_window_slides_one_kill_at_a_time() {
    let bins = power_bins();
    let ex = executor(vec![], &bins);
    kill_ok(&ex).await; // t = 0
    tokio::time::advance(Duration::from_secs(30)).await;
    kill_ok(&ex).await; // t = 30 s
    tokio::time::advance(Duration::from_secs(29)).await;
    kill_ok(&ex).await; // t = 59 s
    assert_eq!(ex.recent().kills_last_minute, 3);
    assert!(kill_asks(&ex));
    // el límite: a los 60 s exactos el de t = 0 ya caducó (`prune` quita con `>= KILL_WINDOW`)
    tokio::time::advance(Duration::from_secs(1)).await;
    assert_eq!(ex.recent().kills_last_minute, 2);
    tokio::time::advance(Duration::from_secs(1)).await; // t = 61 s
    assert_eq!(ex.recent().kills_last_minute, 2);
    assert!(
        !kill_asks(&ex),
        "con 2 en la ventana, el siguiente es Allow"
    );
    kill_ok(&ex).await;
    assert!(kill_asks(&ex), "el de t = 61 s vuelve a llenar la ventana");
}

#[tokio::test(start_paused = true)]
async fn lock_after_lock_or_suspend_asks() {
    let bins = power_bins();
    for first in [SystemAction::Lock, SystemAction::Suspend] {
        let ex = executor(vec![FakeRunner::ok("")], &bins);
        power_ok(&ex, first.clone()).await;
        // «bloquea la pantalla» otra vez (G3): la segunda pide aprobación
        let again = authorize(sys(SystemAction::Lock), &real_env(&ex), None);
        assert!(
            matches!(again, Err(Denied::NotAsked)),
            "lock tras {first:?}"
        );
    }
}
