#![cfg(windows)]
#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

//! W-08a, parte 3 (#38; RF-05, RF-08.3, ADR-66 y D-93): `sudo` por el turno entero en Windows, con la
//! política real y un doble de quien eleva. Ninguna prueba lanza nada elevado.
//!
//! Las `#[ignore]` leen el sistema de verdad con `RealElevator` (sin `runas`) y se pasan en el PC:
//! `cargo test -p dayana --test win_sudo -- --include-ignored`.

mod common;

use common::fake_provider::Fake;
use common::fake_runner::FakeRunner;
use common::real_policy;
use dayana::agent::{Conversation, Native, Part, ToolCtx, turn::Input};
use dayana::daemon::TurnState;
use dayana::exec::Executor;
use dayana::platform::windows::elevator::RealElevator;
use dayana::policy::approval::Approvals;
use dayana::policy::caller::SudoSlot;
use dayana::policy::windows::elevate::{ElevatedExe, sudo_exe, winget_exe};
use dayana::providers::{AssistantTurn, Provider, Router, Stop};
use dayana::tools::sudo_windows::{Elevator, sudo_request};
use dayana_common::config::{AppsOff, ProviderConfig, ProviderKind};
use dayana_common::db::Db;
use dayana_common::sha256::sha256_hex;
use rusqlite::Connection;
use serde_json::json;
use std::fs::OpenOptions;
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

const KIND: ProviderKind = ProviderKind::AiStudio;

/// Un equipo de mentira con `reg.exe` en `System32`; cuenta los lanzamientos.
#[derive(Debug)]
struct FakeElevator {
    enable_lua: u32,
    runs: AtomicUsize,
}

impl Elevator for FakeElevator {
    fn uac(&self) -> (Option<u32>, Option<u32>) {
        (Some(self.enable_lua), Some(5))
    }
    fn system_path(&self) -> io::Result<Vec<String>> {
        Ok(vec![r"C:\Windows\System32".to_owned()])
    }
    fn exists(&self, _path: &str) -> bool {
        true
    }
    fn admin_only(&self, _exe: &str) -> io::Result<bool> {
        Ok(true)
    }
    fn appx_dir(&self) -> io::Result<Option<String>> {
        Ok(None)
    }
    fn program_files(&self) -> Option<String> {
        None
    }
    fn open_verified(&self, _exe: &ElevatedExe) -> io::Result<(Box<dyn Send>, String)> {
        Ok((Box::new(()), "0".repeat(64)))
    }
    fn runas(&self, _exe: &ElevatedExe, _params: &str, _timeout: Duration) -> io::Result<u32> {
        self.runs.fetch_add(1, Ordering::SeqCst);
        Ok(0)
    }
}

fn reply(parts: Vec<Part>, stop: Stop) -> AssistantTurn {
    let native = Native {
        provider: KIND,
        model: "m".to_owned(),
        raw: json!({"role": "assistant", "content": "x"}),
    };
    AssistantTurn::new(parts, native, stop).expect("turno válido")
}

/// Un turno en que el modelo pide `sudo reg query HKLM`; da la fila (`aprobación, resultado, detalle`),
/// lo que se lanzó y las veces que se ejecutó algo sin elevar.
async fn sudo_turn(enable_lua: u32) -> ((String, String, Option<String>), usize, usize) {
    let real = real_policy::install();
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("dayana.db");
    let db = Db::open(&path).expect("BD");
    let call = Part::ToolCall {
        call_id: "c1".to_owned(),
        name: "run_command".to_owned(),
        args: json!({"command": "sudo reg query HKLM", "why": "prueba"}),
    };
    let fake = Fake::new(
        KIND,
        false,
        vec![
            Ok(reply(vec![call], Stop::ToolUse)),
            Ok(reply(vec![Part::Text("vale".to_owned())], Stop::EndTurn)),
        ],
    );
    let config = ProviderConfig {
        kind: KIND,
        model: "m".to_owned(),
        images: false,
        project: None,
        location: None,
    };
    let router = Router::new(vec![(config, Ok(Box::new(fake) as Box<dyn Provider>))]);
    let elevator = Arc::new(FakeElevator {
        enable_lua,
        runs: AtomicUsize::new(0),
    });
    let runner = FakeRunner::default();
    let executor = Executor::new(runner.clone()).with_elevator(elevator.clone());
    let approvals = Approvals::new();
    let sudo = SudoSlot::new(Arc::clone(&approvals));
    let state = watch::channel(TurnState::Thinking).0;
    let tools = ToolCtx {
        executor: &executor,
        approvals: &approvals,
        sudo: &sudo,
        daemon_exe: &dir.path().join("dayana.exe"),
        home: &real.profile,
        config_dir: &real.paths.config_dir,
        data_dir: &real.paths.data_dir,
        uid: 0,
        daemon_pid: std::process::id(),
        state: &state,
        apps_off: AppsOff::default(),
    };
    let input = Input {
        text: "hazlo",
        new_session: false,
        resume: None,
        attachment: None,
    };
    Conversation::new()
        .send(
            &db,
            &router,
            &tools,
            input,
            "2026-12-05 10:00",
            &CancellationToken::new(),
        )
        .await
        .expect("el turno acaba");
    let row = Connection::open(&path)
        .expect("leer")
        .query_row(
            "SELECT approval, outcome, detail_json FROM actions",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .expect("una fila");
    (
        row,
        elevator.runs.load(Ordering::SeqCst),
        runner.calls().len(),
    )
}

#[tokio::test]
async fn con_uac_desactivado_sudo_se_rechaza_y_queda_en_el_registro() {
    let ((approval, outcome, detail), runs, other) = sudo_turn(0).await;
    assert_eq!(
        (approval.as_str(), outcome.as_str()),
        ("no_requerida", "no_ejecutada")
    );
    assert_eq!(
        detail,
        Some(json!({"motivo": "sudo_no_valido"}).to_string())
    );
    assert_eq!((runs, other), (0, 0));
}

/// Hasta la tanda C no hay ventana `--sudo`: nadie puede aprobar y no se lanza nada.
#[tokio::test]
async fn sin_la_ventana_sudo_no_se_puede_aprobar() {
    let ((approval, outcome, detail), runs, other) = sudo_turn(1).await;
    assert_eq!(
        (approval.as_str(), outcome.as_str()),
        ("no_requerida", "no_ejecutada")
    );
    assert_eq!(
        detail,
        Some(json!({"motivo": "ventana_no_abierta"}).to_string())
    );
    assert_eq!((runs, other), (0, 0));
}

#[test]
#[ignore = "PC real: UAC activo, `reg.exe` de System32 y el winget del paquete de Windows, sin lanzar nada"]
fn el_sistema_real_valida_reg_y_winget_y_mide_el_exe() {
    let el = RealElevator;
    for _ in 0..3 {
        for line in ["sudo reg query HKLM", "winget install Git.Git"] {
            let request =
                sudo_request(line, "prueba", Some(&el)).unwrap_or_else(|e| panic!("{line}: {e}"));
            assert!(request.argv()[0].ends_with(".exe"), "{:?}", request.argv());
        }
        let always = |_: &str| true;
        let dirs = el.system_path().expect("PATH del sistema");
        let reg = sudo_exe("reg", &dirs, &|p| el.exists(p), &always).expect("reg");
        let dir = el.appx_dir().expect("se busca winget");
        let winget =
            winget_exe(dir.as_deref(), el.program_files().as_deref(), &always).expect("winget");
        // Sin compartir nada: choca con la guardia mientras viva (32 = `ERROR_SHARING_VIOLATION`).
        let alone = |path: &str| OpenOptions::new().read(true).share_mode(0).open(path);
        let (held, _) = el.open_verified(&reg).expect("se abre y comprueba");
        let err = alone(reg.path()).expect_err("la guardia lo tiene abierto");
        assert_eq!(err.raw_os_error(), Some(32), "{err}");
        drop(held);
        alone(reg.path()).expect("suelta la guardia, se abre");
        for exe in [reg, winget] {
            let (_held, sha) = el.open_verified(&exe).expect("se abre y comprueba");
            let bytes = std::fs::read(exe.path()).expect("se lee con la guardia puesta");
            assert_eq!(sha, sha256_hex(&bytes), "{}", exe.path());
        }
    }
}
