#![cfg(windows)]
#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

//! W-08a, parte 3 (#38; RF-05, RF-08.3, ADR-65, ADR-66 y D-93): `sudo` por el turno entero en Windows,
//! con la política real, el servidor de la tubería y dobles de quien eleva y de la ventana `--sudo`.
//! Ninguna prueba lanza nada elevado.
//!
//! Las `#[ignore]` leen el sistema de verdad con `RealElevator` (sin `runas`) y se pasan en el PC:
//! `cargo test -p dayana --test it -- win_sudo:: --include-ignored`.

use crate::common;

use common::fake_provider::Fake;
use common::fake_runner::FakeRunner;
use common::real_policy;
use dayana::agent::{Conversation, Native, Part, ToolCtx, turn::Input};
use dayana::daemon::{State, TurnSlot, TurnState, VoiceLink};
use dayana::exec::Executor;
use dayana::meet;
use dayana::pipe_server::{
    ClientInfo, Closed, Ctx, MeetControl, NonceTable, ReloadControl, SudoNonceSpawner, SudoUiChild,
    SudoUiLauncher, Transport, UiPrefs, UiSource, handle_connection,
};
use dayana::platform::windows::elevator::RealElevator;
use dayana::policy::approval::{ApprovalId, Approvals, ApprovedBy};
use dayana::policy::caller::{SudoSlot, WindowChild};
use dayana::policy::windows::elevate::{ElevatedExe, sudo_exe, winget_exe};
use dayana::providers::{AssistantTurn, Provider, Router, Stop};
use dayana::tools::sudo_windows::{Elevator, sudo_request};
use dayana_common::accent::Accent;
use dayana_common::config::{AppsOff, ProviderConfig, ProviderKind};
use dayana_common::db::Db;
use dayana_common::dbus_api::ApprovalWire;
use dayana_common::island::IslandPosition;
use dayana_common::paths::Paths;
use dayana_common::pipe::{
    Call, CallKind, NonceRole, Opening, Prop, ServerMsg, encode_line, parse_server_msg,
};
use dayana_common::sha256::sha256_hex;
use dayana_common::ui_text::{approval_card, shown_digest, sudo_card};
use rusqlite::Connection;
use serde_json::json;
use std::fs::OpenOptions;
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;

const KIND: ProviderKind = ProviderKind::AiStudio;

/// El SHA-256 que dice el doble.
const SHA: &str = "0f343b0931126a20f133d67c2b018a3b0f343b0931126a20f133d67c2b018a3b";

/// Un equipo de mentira con `reg.exe` en `System32`; apunta los lanzamientos.
#[derive(Debug)]
struct FakeElevator {
    enable_lua: u32,
    runs: Mutex<Vec<(String, String)>>,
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
        Ok((Box::new(()), SHA.to_owned()))
    }
    fn runas(&self, exe: &ElevatedExe, params: &str, _timeout: Duration) -> io::Result<u32> {
        let run = (exe.path().to_owned(), params.to_owned());
        self.runs.lock().expect("candado").push(run);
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

const PID: u32 = 4242;
const BORN: u64 = 133_000_000_000_000_000;

/// La ventana `--sudo` de mentira: apunta el *nonce* que le dan; «muere» cuando se marca `dead`.
#[derive(Debug, Clone)]
struct FakeUi {
    born: mpsc::UnboundedSender<(ApprovalId, [u8; 32])>,
    dead: Arc<AtomicBool>,
    fails: bool,
}

#[derive(Debug)]
struct FakeChild(ApprovalId, FakeUi);

impl WindowChild for FakeChild {
    fn pid(&self) -> u32 {
        PID
    }
    fn try_wait(&mut self) -> io::Result<Option<String>> {
        Ok(self
            .1
            .dead
            .load(Ordering::SeqCst)
            .then(|| "salió".to_owned()))
    }
    fn kill(&mut self) -> io::Result<()> {
        self.1.dead.store(true, Ordering::SeqCst);
        Ok(())
    }
    fn wait(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl SudoUiChild for FakeChild {
    fn creation_time(&self) -> u64 {
        BORN
    }
    fn give_nonce(&mut self, nonce: &[u8; 32]) -> io::Result<()> {
        self.1
            .born
            .send((self.0, *nonce))
            .map_err(|_| io::ErrorKind::BrokenPipe.into())
    }
}

impl SudoUiLauncher for FakeUi {
    type Child = FakeChild;
    fn launch(&self, id: ApprovalId) -> io::Result<FakeChild> {
        if self.fails {
            return Err(io::ErrorKind::NotFound.into());
        }
        Ok(FakeChild(id, self.clone()))
    }
}

/// La tubería de mentira.
struct Duplex(
    mpsc::UnboundedReceiver<Vec<u8>>,
    mpsc::UnboundedSender<Vec<u8>>,
);

impl Transport for Duplex {
    async fn read_line(&mut self) -> io::Result<Option<Vec<u8>>> {
        Ok(self.0.recv().await)
    }
    async fn write_line(&mut self, line: &[u8]) -> io::Result<()> {
        self.1
            .send(line.to_vec())
            .map_err(|_| io::ErrorKind::BrokenPipe.into())
    }
}

/// El cliente de la tubería.
struct Peer(
    mpsc::UnboundedSender<Vec<u8>>,
    mpsc::UnboundedReceiver<Vec<u8>>,
);

impl Peer {
    fn send<T: serde::Serialize>(&self, msg: &T) {
        let mut line = encode_line(msg).expect("codificar");
        line.pop();
        // Si el servidor ya cerró, la línea se pierde: es lo que se comprueba.
        self.0.send(line).ok();
    }

    async fn recv(&mut self) -> ServerMsg {
        let line = tokio::time::timeout(Duration::from_secs(10), self.1.recv())
            .await
            .expect("el demonio tenía que contestar")
            .expect("el demonio cerró");
        parse_server_msg(&line[..line.len() - 1]).expect("contrato")
    }

    /// Saluda y da la aprobación que ve.
    async fn hello(&mut self, nonce: [u8; 32]) -> Option<ApprovalWire> {
        self.send(&Opening::Hello { nonce });
        loop {
            if let ServerMsg::Prop(Prop::Approval(wire)) = self.recv().await {
                return wire;
            }
        }
    }

    /// Saluda con `nonce` y comprueba que no le contestan nada (el demonio lo va a rechazar).
    async fn rejected_hello(&mut self, nonce: [u8; 32]) {
        self.send(&Opening::Hello { nonce });
        let got = tokio::time::timeout(Duration::from_millis(200), self.1.recv()).await;
        assert!(got.is_err(), "no se le dice nada: {got:?}");
    }

    /// Hace la llamada y dice si el demonio la aceptó.
    async fn call(&mut self, id: u64, call: CallKind) -> bool {
        self.send(&Call { id, call });
        loop {
            if let ServerMsg::Reply { id: got, ok, .. } = self.recv().await {
                assert_eq!(got, id);
                return ok;
            }
        }
    }
}

fn sudo_digest(wire: &ApprovalWire) -> [u8; 32] {
    shown_digest(&sudo_card(wire).expect("tarjeta de sudo"))
}

fn approve(approval: u64, digest: [u8; 32]) -> CallKind {
    CallKind::Approve { approval, digest }
}

/// Una fila de `actions`.
#[derive(Debug)]
struct Row {
    approval: String,
    by: Option<String>,
    outcome: String,
    detail: Option<String>,
}

#[derive(Debug)]
struct Turned {
    rows: Vec<Row>,
    runs: Vec<(String, String)>,
    other: usize,
}

impl Turned {
    fn last(&self) -> &Row {
        self.rows.last().expect("hay fila")
    }

    /// No se elevó ni se ejecutó nada, y la última fila es `(aprobación, resultado, motivo)`.
    fn assert_stopped(&self, approval: &str, motive: &str) {
        let row = self.last();
        assert_eq!(
            (row.approval.as_str(), row.outcome.as_str()),
            (approval, "no_ejecutada"),
            "{:?}",
            self.rows
        );
        assert_eq!(row.detail, Some(json!({ "motivo": motive }).to_string()));
        assert_eq!((self.runs.len(), self.other), (0, 0));
    }
}

struct Rig {
    elevator: Arc<FakeElevator>,
    approvals: Arc<Approvals>,
    sudo: SudoSlot,
    nonces: Arc<Mutex<NonceTable>>,
    ui: FakeUi,
    born: tokio::sync::Mutex<mpsc::UnboundedReceiver<(ApprovalId, [u8; 32])>>,
}

impl Rig {
    fn new(enable_lua: u32, with_window: bool, fails: bool) -> Self {
        let approvals = Approvals::new();
        let mut n = 0u8;
        let nonces = Arc::new(Mutex::new(NonceTable::new(move || {
            n += 1;
            Ok([n; 32])
        })));
        let (tx, rx) = mpsc::unbounded_channel();
        let ui = FakeUi {
            born: tx,
            dead: Arc::default(),
            fails,
        };
        let mut sudo = SudoSlot::new(Arc::clone(&approvals));
        if with_window {
            sudo = sudo.with_spawner(Arc::new(SudoNonceSpawner::new(
                ui.clone(),
                Arc::clone(&nonces),
            )));
        }
        Self {
            elevator: Arc::new(FakeElevator {
                enable_lua,
                runs: Mutex::default(),
            }),
            approvals,
            sudo,
            nonces,
            ui,
            born: tokio::sync::Mutex::new(rx),
        }
    }

    /// La ventana lanzada: su id y su *nonce*.
    async fn born(&self) -> (ApprovalId, [u8; 32]) {
        tokio::time::timeout(Duration::from_secs(10), async {
            self.born.lock().await.recv().await
        })
        .await
        .expect("el demonio tenía que lanzar la ventana sudo")
        .expect("canal vivo")
    }

    fn issue(&self, role: NonceRole) -> [u8; 32] {
        self.nonces
            .lock()
            .expect("candado")
            .issue(role, PID, BORN)
            .expect("emitir")
    }

    /// Un cliente `(pid)` conectado a la tubería del demonio mientras dura `script`.
    async fn connect<F>(&self, pid: u32, script: F) -> Closed
    where
        F: AsyncFnOnce(&mut Peer),
    {
        let (to_server, inbound) = mpsc::unbounded_channel();
        let (outbound, from_server) = mpsc::unbounded_channel();
        let mut conn = Duplex(inbound, outbound);
        let mut peer = Peer(to_server, from_server);
        let (requests, _queue) = mpsc::channel(1);
        let shutdown = CancellationToken::new();
        let slot = TurnSlot::default();
        let (_state_tx, state) = watch::channel(State::Idle);
        let open_window = || Ok(());
        let voice = VoiceLink::new();
        // Nadie lo relee: `ReloadUi` no es de la ventana `sudo`.
        let ui = UiSource::new(
            "config.toml".into(),
            UiPrefs {
                accent: Accent::System,
                island_position: IslandPosition::default(),
            },
        );
        // Sin rama de Meet: aquí solo se prueba `sudo`.
        let meet = MeetControl {
            link: meet::link().0,
            whole_system: watch::channel(false).1,
            off: false,
        };
        // Nadie lo pide: `ReloadConfig` no es de la ventana `sudo`.
        let reload = ReloadControl {
            paths: Paths::resolve_windows(
                std::path::Path::new("C:\\"),
                std::path::Path::new("C:\\"),
                std::path::Path::new("C:\\"),
            ),
            tx: tokio::sync::mpsc::channel(1).0,
            reloading: AtomicBool::new(false),
            replied: Arc::default(),
        };
        let ctx = Ctx {
            nonces: &self.nonces,
            approvals: &self.approvals,
            requests: &requests,
            shutdown: &shutdown,
            slot: &slot,
            voice: &voice,
            state: &state,
            ui: &ui,
            meet: &meet,
            reload: &reload,
            open_window: &open_window,
        };
        let info = ClientInfo::Verified {
            pid,
            creation_time: BORN,
        };
        let client = async move {
            script(&mut peer).await;
            // Al soltarse, el demonio ve el cierre.
            drop(peer);
        };
        tokio::join!(handle_connection(&mut conn, info, &ctx), client).0
    }

    /// Un turno en que el modelo pide `sudo reg query HKLM`.
    async fn turn(&self) -> Turned {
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
        let runner = FakeRunner::default();
        let executor = Executor::new(runner.clone()).with_elevator(self.elevator.clone());
        let state = watch::channel(TurnState::Thinking).0;
        let tools = ToolCtx {
            executor: &executor,
            approvals: &self.approvals,
            sudo: &self.sudo,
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
        let reader = Connection::open(&path).expect("leer");
        let mut query = reader
            .prepare("SELECT approval, approved_by, outcome, detail_json FROM actions ORDER BY id")
            .expect("consulta");
        let rows = query
            .query_map([], |r| {
                Ok(Row {
                    approval: r.get(0)?,
                    by: r.get(1)?,
                    outcome: r.get(2)?,
                    detail: r.get(3)?,
                })
            })
            .expect("filas")
            .collect::<Result<_, _>>()
            .expect("filas legibles");
        Turned {
            rows,
            runs: self.elevator.runs.lock().expect("candado").clone(),
            other: runner.calls().len(),
        }
    }
}

#[tokio::test]
async fn con_uac_desactivado_sudo_se_rechaza_y_queda_en_el_registro() {
    let turned = Rig::new(0, true, false).turn().await;
    turned.assert_stopped("no_requerida", "sudo_no_valido");
}

/// Sin quien lance la ventana nadie puede aprobar y no se lanza nada.
#[tokio::test]
async fn sin_la_ventana_sudo_no_se_puede_aprobar() {
    let turned = Rig::new(1, false, false).turn().await;
    turned.assert_stopped("no_requerida", "ventana_no_abierta");
}

#[tokio::test]
async fn si_no_se_puede_lanzar_la_ventana_no_hay_aprobacion() {
    let turned = Rig::new(1, true, true).turn().await;
    turned.assert_stopped("no_requerida", "ventana_no_abierta");
}

/// RF-05, RF-05.5, RF-08.3: la ventana ve la ruta y los parámetros exactos, aprueba, se eleva una vez
/// justo eso y la fila lleva el SHA-256.
#[tokio::test]
async fn con_su_ventana_se_aprueba_se_eleva_una_vez_y_la_fila_lleva_el_sha() {
    let rig = Rig::new(1, true, false);
    let window = async {
        let (id, nonce) = rig.born().await;
        rig.connect(PID, async |peer| {
            let wire = peer.hello(nonce).await.expect("ve su petición");
            assert_eq!(wire.id, id.get());
            for shown in [
                r"Programa: C:\Windows\System32\reg.exe",
                "Parámetros exactos: query HKLM",
                "prueba",
            ] {
                assert!(wire.detail.contains(shown), "{}", wire.detail);
            }
            assert!(peer.call(1, approve(id.get(), sudo_digest(&wire))).await);
        })
        .await;
    };
    let (turned, ()) = tokio::join!(rig.turn(), window);
    let exe = r"C:\Windows\System32\reg.exe".to_owned();
    assert_eq!(turned.runs, [(exe.clone(), "query HKLM".to_owned())]);
    assert_eq!(turned.other, 0);
    let row = turned.last();
    assert_eq!(
        (
            row.approval.as_str(),
            row.by.as_deref(),
            row.outcome.as_str()
        ),
        ("aprobada", Some("sudo_window"), "ok"),
        "{:?}",
        turned.rows
    );
    let detail: serde_json::Value =
        serde_json::from_str(row.detail.as_deref().expect("detalle")).expect("JSON");
    assert_eq!(detail["exe"], exe);
    assert_eq!(detail["params"], "query HKLM");
    assert_eq!(detail["sha256"], SHA);
    // La ventana se cerró y la ranura quedó libre.
    assert!(rig.ui.dead.load(Ordering::SeqCst));
}

/// RF-05: ni la isla, ni la ventana principal, ni la voz, ni la ventana de otra petición; y la suya
/// no aprueba con el *digest* de otra cosa.
#[tokio::test]
async fn solo_su_ventana_y_con_su_digest_puede_aprobar() {
    let rig = Rig::new(1, true, false);
    let window = async {
        let (id, nonce) = rig.born().await;
        for role in [NonceRole::Island, NonceRole::Window] {
            let other = rig.issue(role);
            rig.connect(PID, async |peer| {
                let wire = peer.hello(other).await.expect("la ven");
                let generic = shown_digest(&approval_card(&wire).expect("tarjeta"));
                assert!(!peer.call(1, approve(id.get(), generic)).await, "{role:?}");
                assert!(!peer.call(2, approve(id.get(), sudo_digest(&wire))).await);
            })
            .await;
        }
        for by in [ApprovedBy::Voice, ApprovedBy::Island, ApprovedBy::Window] {
            assert!(!rig.approvals.answer(id, by, true), "{by:?}");
        }
        let foreign = ApprovalId::new(id.get() + 1).expect("id");
        let stranger = rig.issue(NonceRole::SudoWindow(foreign));
        let digest = sudo_digest(&ApprovalWire::from(
            &rig.approvals.watch().borrow().clone().expect("pendiente"),
        ));
        rig.connect(PID, async |peer| {
            assert_eq!(peer.hello(stranger).await, None, "no es la suya");
            assert!(!peer.call(1, approve(id.get(), digest)).await);
        })
        .await;
        rig.connect(PID, async |peer| {
            let wire = peer.hello(nonce).await.expect("ve su petición");
            let mut other = wire.clone();
            other.detail = other.detail.replace("query HKLM", "delete HKLM");
            assert!(!peer.call(1, approve(id.get(), sudo_digest(&other))).await);
            let generic = shown_digest(&approval_card(&wire).expect("tarjeta"));
            assert!(!peer.call(2, approve(id.get(), generic)).await);
            assert!(rig.approvals.watch().borrow().is_some(), "sigue pendiente");
            assert!(peer.call(3, CallKind::Reject { approval: id.get() }).await);
        })
        .await;
    };
    let (turned, ()) = tokio::join!(rig.turn(), window);
    assert_eq!(turned.last().approval, "rechazada", "{:?}", turned.rows);
    assert_eq!((turned.runs.len(), turned.other), (0, 0));
}

/// ADR-65: otro PID no entra y quema el *nonce*; si la ventana muere sin contestar, se rechaza.
#[tokio::test]
async fn otro_pid_quema_el_nonce_y_no_se_ejecuta_nada() {
    let rig = Rig::new(1, true, false);
    let window = async {
        let (_, nonce) = rig.born().await;
        for pid in [PID + 1, PID] {
            let closed = rig
                .connect(pid, async |peer| peer.rejected_hello(nonce).await)
                .await;
            assert_eq!(closed, Closed::Rejected, "pid {pid}");
        }
        rig.ui.dead.store(true, Ordering::SeqCst);
    };
    let (turned, ()) = tokio::join!(rig.turn(), window);
    turned.assert_stopped("rechazada", "ventana_cerrada_sin_contestar");
}

#[tokio::test]
async fn un_nonce_ya_usado_no_vuelve_a_valer() {
    let rig = Rig::new(1, true, false);
    let window = async {
        let (_, nonce) = rig.born().await;
        rig.connect(PID, async |peer| {
            assert!(peer.hello(nonce).await.is_some());
        })
        .await;
        let closed = rig
            .connect(PID, async |peer| peer.rejected_hello(nonce).await)
            .await;
        assert_eq!(closed, Closed::Rejected);
        rig.ui.dead.store(true, Ordering::SeqCst);
    };
    let (turned, ()) = tokio::join!(rig.turn(), window);
    turned.assert_stopped("rechazada", "ventana_cerrada_sin_contestar");
}

#[tokio::test]
async fn si_la_ventana_muere_sin_conectar_se_rechaza() {
    let rig = Rig::new(1, true, false);
    let window = async {
        rig.born().await;
        rig.ui.dead.store(true, Ordering::SeqCst);
    };
    let (turned, ()) = tokio::join!(rig.turn(), window);
    turned.assert_stopped("rechazada", "ventana_cerrada_sin_contestar");
}

#[tokio::test]
async fn si_vence_el_plazo_se_rechaza_y_la_ventana_se_cierra() {
    let rig = Rig::new(1, true, false);
    let window = async {
        rig.born().await;
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(301)).await;
        tokio::time::resume();
    };
    let (turned, ()) = tokio::join!(rig.turn(), window);
    let row = turned.last();
    assert_eq!(
        (row.approval.as_str(), row.outcome.as_str()),
        ("caducada", "no_ejecutada"),
        "{:?}",
        turned.rows
    );
    assert_eq!((turned.runs.len(), turned.other), (0, 0));
    assert!(rig.ui.dead.load(Ordering::SeqCst));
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

#[test]
#[ignore = "PC real: la carpeta de winget es hija directa de WindowsApps"]
fn winget_exe_acepta_la_carpeta_real_bajo_windowsapps() {
    let el = RealElevator;
    let always = |_: &str| true;
    let dir = el
        .appx_dir()
        .expect("carpeta del paquete DesktopAppInstaller");
    winget_exe(dir.as_deref(), el.program_files().as_deref(), &always).expect("winget");
}
