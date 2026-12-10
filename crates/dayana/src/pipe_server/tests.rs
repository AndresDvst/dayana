#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

//! W-05 (#32, RNF-04, RF-05, ADR-65, D1 y D2), fase RED: el servidor de la tubería con un `Transport`
//! doble y un `ClientInfo` falso. Corre en la G1 de Linux; lo que depende de Windows de verdad (DACL,
//! PID real) va en `dayana-win32` y en el PC (G3-E1).
//!
//! CONTRATO que fijan estas pruebas (para `gan-generator`), en `crate::pipe_server`
//! (`#[cfg(any(windows, test))]`; todo `pub`). Los mensajes son los de `dayana_common::pipe`:
//!
//! - `enum ClientInfo { Unverified { pid }, Verified { pid, creation_time } }` (`Debug`, `Clone`, `Copy`):
//!   lo que `pipe_client_exe`, `same_image` y `process_creation_time` dicen del cliente.
//! - `trait Transport` con `async fn read_line(&mut self) -> io::Result<Option<Vec<u8>>>` (una línea
//!   SIN el `\n`; `None` = el otro lado cerró; `Err` = línea de más de 1 MiB o fallo de E/S; tiene que
//!   ser cancelable: lo usa un `select!`) y `async fn write_line(&mut self, line: &[u8]) ->
//!   io::Result<()>` (recibe la línea de `encode_line`, CON su `\n`).
//! - `struct NonceTable`:
//!   - `NonceTable::new(rng: impl FnMut() -> io::Result<[u8; 32]> + Send + 'static) -> Self`;
//!   - `issue(&mut self, role: NonceRole, pid: u32, creation_time: u64) -> io::Result<[u8; 32]>` (si
//!     el generador falla, `Err` y no se emite nada);
//!   - `redeem(&mut self, nonce: &[u8; 32], pid: u32, creation_time: u64) -> Option<NonceRole>`: de un
//!     solo uso; si el PID o la hora no son los de `issue`, `None` y el *nonce* queda QUEMADO.
//! - `fn digest_matches(view: &ApprovalView, digest: &[u8; 32]) -> bool` (D1): en tiempo constante
//!   contra `shown_digest(&approval_card(&ApprovalWire::from(view))?)`.
//! - `const MAX_CONNECTIONS: usize = 8;` y `const IDLE_LIMIT: Duration = 300 s`.
//! - (`ConnLimit` y `ConnPermit` se quitaron en #32 G2-A2: el límite de conexiones lo pone el sistema
//!   con el conjunto fijo de `MAX_CONNECTIONS` instancias.)
//! - `struct Ctx<'a> { pub nonces: &'a Mutex<NonceTable>, pub approvals: &'a Approvals,
//!   pub requests: &'a mpsc::Sender<Request>, pub shutdown: &'a CancellationToken,
//!   pub slot: &'a TurnSlot, pub open_window: &'a dyn Fn() -> io::Result<()> }` (`Mutex` de `std`).
//! - `enum Closed { Done, Eof, Rejected, Idle, Protocol }` (`Debug`, `PartialEq`, `Eq`):
//!   `Done` = se atendió `OpenWindow`; `Eof` = el otro lado cerró o falló la E/S; `Rejected` = la
//!   política dijo que no (exe, *nonce*, PID u hora); `Idle` = pasó `IDLE_LIMIT` sin mensajes;
//!   `Protocol` = una línea que no se entiende (no es JSON, no es UTF-8, campo desconocido, `call`
//!   desconocido, o un mensaje que no toca: el primero no es un `Opening`, o después de un `Hello`
//!   llega otro `Hello`), o una línea demasiado larga.
//! - `async fn handle_connection<T: Transport>(conn: &mut T, client: ClientInfo, ctx: &Ctx<'_>) -> Closed`:
//!   1. si `ClientInfo::Unverified`: `Rejected`, sin leer nada más;
//!   2. el primer mensaje es un `Opening`. `OpenWindow` llama a `ctx.open_window` una vez y termina
//!      con `Done`, sin leer nada más. `Hello`: `NonceTable::redeem` con el PID y la hora del
//!      cliente; `None` -> `Rejected`; `Some(rol)` -> `classify_pipe_client(Some(rol))`;
//!   3. tras un `Hello` válido, el servidor envía SIEMPRE primero `ServerMsg::Prop(Prop::Approval(x))`:
//!      la pendiente (`ApprovalWire::from(&view)`) o `None`. Una `SudoWindow(n)` solo recibe la
//!      pendiente si su id es `n` (`may_read_sudo_request`); si no, `None`. Después, un `Prop` cada
//!      vez que cambia `approvals.watch()` (con el mismo filtro);
//!   4. cada `Call` se contesta con `Reply { id, ok, error }` (`error: None` si `ok`; `Some(..)` si no):
//!      - `allowed(Method::…, clase)` de la tabla común, si no `ok: false` (SendText, Approve,
//!        Reject, Cancel);
//!      - `Approve { approval, digest }`: `ApprovalId::new(approval)` (0 -> `ok: false`),
//!        `approver(clase, id)` (`None` -> `ok: false`), la pendiente tiene que ser esa id y
//!        `digest_matches` (si no, `ok: false`, un `tracing::warn!` con UNA línea, sin el texto, el
//!        título ni el *nonce*, y NO se llama a `Approvals::answer`: sigue pendiente); si todo
//!        cuadra, `Approvals::answer(id, by, true)` y `ok` = lo que devuelva;
//!      - `Reject { approval }`: igual, sin *digest*, con `answer(id, by, false)`;
//!      - `SendText { text }`: `daemon::enqueue(ctx.requests, ctx.shutdown, &text, false,
//!        TurnChannel::Text)`; `ok: true` en cuanto entra en la cola (`false` si `EnqueueError`);
//!        cuando el turno acaba bien, `ServerMsg::Message { role: "assistant", text }`;
//!      - `Cancel`: `ctx.slot.cancel()` y `ok: true`;
//!   5. un `Call` con un *digest* o un id mal formados nunca llega a `answer`;
//!   6. una línea que no se entiende cierra con `Protocol`; el cierre del otro lado, con `Eof`;
//!      W-10a: tras la `Approval`, a `Window` e `Island` (no a `SudoWindow`) el servidor les manda
//!      `Prop::State(<texto de WireState de ctx.state>)`, `Prop::Accent(<el acento de ctx.ui>)` y
//!      (W-10d, RF-06.12) `Prop::IslandPosition(<la posición de ctx.ui>)`, y
//!      después un `Prop::State` cada vez que `ctx.state` cambia de valor (no si se repite).
//!      `Ctx` gana `state: &watch::Receiver<State>` y `ui: &UiSource` (W-11b: acento y posición recargables).
//!      W-11b: `ReloadUi` (solo `Window`) relee `[ui]` y manda otra vez `Accent` e `IslandPosition` a la
//!      ventana y a la isla vivas; con `config.toml` ilegible contesta con error y conserva lo anterior.
//!      `Peer::recv` salta esos tres `Prop` (las pruebas viejas no los miran); `Peer::recv_raw` los entrega.
//!   7. pasados `IDLE_LIMIT` sin mensajes cierra con `Idle`, salvo `Window`, `Island` y (W-08a)
//!      `SudoWindow` (no cierran nunca por inactividad tras el `Hello`). La cuenta empieza al aceptar (también antes del primer mensaje) y se
//!      reinicia con cada línea recibida.

use std::io;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dayana_common::accent::{Accent, VIOLET};
use dayana_common::callers::{ApprovalId, CallerClass};
use dayana_common::dbus_api::ApprovalWire;
use dayana_common::island::IslandPosition;
use dayana_common::paths::Paths;
use dayana_common::pipe::{
    Call, CallKind, MeetProp, NonceRole, Opening, Prop, Role, ServerMsg, encode_line,
    parse_server_msg,
};
use dayana_common::ui_text::{approval_card, shown_digest, sudo_card};
use tokio::sync::{mpsc, watch};
use tokio::task::{JoinHandle, JoinSet};
use tokio_util::sync::CancellationToken;

use super::RejectLimiter;
use super::{
    Accept, BACKOFF_MAX, BACKOFF_MIN, CONNECT_FAIL_ERROR, ClientInfo, Closed, Ctx, IDLE_LIMIT,
    MAX_CONNECTIONS, MeetControl, NonceTable, Rejection, ReloadControl, ReloadRequest,
    SudoNonceSpawner, SudoUiChild, SudoUiLauncher, Transport, UiPrefs, UiSource, WRITE_LIMIT,
    accept_client, connect_failure_level, digest_matches, drain_instances, handle_connection,
    next_backoff, should_log_failure, supervise_instances,
};
use crate::agent::{SessionId, TurnChannel, TurnError};
use crate::daemon::{Request, State, TurnSlot, TurnState, VoiceLink, VoiceState, combined};
use crate::meet::{self, MeetBranch, MeetState, MeetView, Seen};
use crate::meet_win::WHOLE_SYSTEM_TEXT;
use crate::policy::approval::{
    ApprovalKind, ApprovalView, Approvals, ApprovedBy, Decision, describe,
};
use crate::policy::caller::{SudoSpawner, WindowChild};
use crate::policy::risk::{Reason, Risk};
use crate::tools::{Action, CommandLine};

const PID: u32 = 4242;
const BORN: u64 = 133_000_000_000_000_000;
/// El acento de las pruebas y su texto en el cable.
const ACCENT: Accent = Accent::Color(VIOLET);
const ACCENT_TEXT: &str = "#A78BFA";
/// La posición de las pruebas: no es la de por defecto, así que solo puede salir de `ctx` (RF-06.12).
const POSITION: IslandPosition = IslandPosition::Left;
/// Lo de `[ui]` con el que arranca el demonio de las pruebas.
const PREFS: UiPrefs = UiPrefs {
    accent: ACCENT,
    island_position: POSITION,
};

fn id(n: u64) -> ApprovalId {
    ApprovalId::new(n).expect("el id de prueba no es 0")
}

fn client() -> ClientInfo {
    ClientInfo::Verified {
        pid: PID,
        creation_time: BORN,
    }
}

/// El *nonce* que da el generador de prueba la `n`-ésima vez (1, 2, …): todos los bytes valen `n`.
fn nth_nonce(n: u8) -> [u8; 32] {
    [n; 32]
}

fn counter_rng() -> NonceTable {
    let mut n = 0u8;
    NonceTable::new(move || {
        n += 1;
        Ok([n; 32])
    })
}

// ---- NonceTable ----

#[test]
fn a_nonce_is_redeemed_once_and_keeps_its_role() {
    let mut table = counter_rng();
    let roles = [
        NonceRole::Window,
        NonceRole::Island,
        NonceRole::SudoWindow(id(5)),
    ];
    let nonces: Vec<[u8; 32]> = roles
        .iter()
        .map(|r| table.issue(*r, PID, BORN).expect("emitir"))
        .collect();
    assert_eq!(nonces[0], nth_nonce(1), "viene del generador inyectado");
    assert!(nonces[0] != nonces[1] && nonces[1] != nonces[2]);
    for (nonce, role) in nonces.iter().zip(roles) {
        assert_eq!(table.redeem(nonce, PID, BORN), Some(role));
        assert_eq!(table.redeem(nonce, PID, BORN), None, "de un solo uso");
    }
}

#[test]
fn an_unknown_nonce_is_none_and_burns_nothing() {
    let mut table = counter_rng();
    let good = table.issue(NonceRole::Window, PID, BORN).expect("emitir");
    assert_eq!(table.redeem(&[0xEE; 32], PID, BORN), None);
    assert_eq!(table.redeem(&good, PID, BORN), Some(NonceRole::Window));
}

#[test]
fn a_nonce_that_differs_only_in_the_first_byte_does_not_redeem_and_the_good_one_still_works() {
    let mut table = counter_rng();
    let good = table.issue(NonceRole::Window, PID, BORN).expect("emitir");
    let mut bad = good;
    bad[0] ^= 0x01;
    assert_eq!(table.redeem(&bad, PID, BORN), None);
    assert_eq!(table.redeem(&good, PID, BORN), Some(NonceRole::Window));
}

#[test]
fn a_nonce_that_differs_only_in_the_last_byte_does_not_redeem_and_the_good_one_still_works() {
    let mut table = counter_rng();
    let good = table.issue(NonceRole::Window, PID, BORN).expect("emitir");
    let mut bad = good;
    bad[31] ^= 0x01;
    assert_eq!(table.redeem(&bad, PID, BORN), None);
    assert_eq!(table.redeem(&good, PID, BORN), Some(NonceRole::Window));
}

#[test]
fn the_right_pid_with_another_creation_time_is_rejected_and_burns_the_nonce() {
    let mut table = counter_rng();
    let nonce = table.issue(NonceRole::Window, PID, BORN).expect("emitir");
    // Un PID reutilizado: el mismo número, otro proceso (otra hora de creación).
    assert_eq!(table.redeem(&nonce, PID, BORN + 1), None);
    // Fallo cerrado: ni siquiera el cliente de verdad lo puede usar después.
    assert_eq!(table.redeem(&nonce, PID, BORN), None);
}

#[test]
fn another_pid_is_rejected_and_burns_the_nonce() {
    let mut table = counter_rng();
    let nonce = table.issue(NonceRole::Window, PID, BORN).expect("emitir");
    assert_eq!(table.redeem(&nonce, PID + 1, BORN), None);
    assert_eq!(table.redeem(&nonce, PID, BORN), None);
}

#[test]
fn a_failing_generator_issues_nothing() {
    let mut table = NonceTable::new(|| Err(io::Error::other("sin entropía")));
    assert!(table.issue(NonceRole::Window, PID, BORN).is_err());
}

// ---- digest_matches (D1) ----

fn view(title: &str, detail: &str) -> ApprovalView {
    ApprovalView {
        id: id(3),
        kind: ApprovalKind::Normal,
        title: title.to_owned(),
        detail: detail.to_owned(),
        action: String::new(),
        expires_at: 99,
        voice_ok: true,
    }
}

fn digest_of(view: &ApprovalView) -> [u8; 32] {
    shown_digest(&approval_card(&ApprovalWire::from(view)).expect("tarjeta"))
}

/// El *digest* de lo que muestra la ventana `--sudo`.
fn sudo_digest_of(view: &ApprovalView) -> [u8; 32] {
    shown_digest(&sudo_card(&ApprovalWire::from(view)).expect("tarjeta de sudo"))
}

/// RF-05.5, ADR-66: un `sudo` se firma con la tarjeta de su ventana (que lleva el detalle entero); la
/// tarjeta genérica, sin detalle, no vale, ni la de otra petición.
#[test]
fn a_sudo_is_signed_with_the_card_of_its_window_not_with_the_generic_one() {
    let mut sudo = view(
        "Ejecutar un comando",
        "Programa: reg.exe\nParámetros exactos: query HKLM",
    );
    sudo.kind = ApprovalKind::Sudo;
    assert!(digest_matches(&sudo, &sudo_digest_of(&sudo)));
    assert!(!digest_matches(&sudo, &digest_of(&sudo)), "la genérica");
    let mut other = sudo.clone();
    other.detail = "Programa: reg.exe\nParámetros exactos: delete HKLM".to_owned();
    assert!(!digest_matches(&sudo, &sudo_digest_of(&other)));
    // Y una normal no se firma con la tarjeta de sudo.
    let normal = view("Ejecutar un comando", "ls");
    let mut as_sudo = normal.clone();
    as_sudo.kind = ApprovalKind::Sudo;
    assert!(!digest_matches(&normal, &sudo_digest_of(&as_sudo)));
}

#[test]
fn the_digest_is_the_one_of_what_the_window_shows() {
    let view = view("Ejecutar un comando", "ls -la\nen /home");
    assert!(digest_matches(&view, &digest_of(&view)));
    let mut wrong = digest_of(&view);
    wrong[31] ^= 1;
    assert!(!digest_matches(&view, &wrong));
    assert!(!digest_matches(&view, &[0; 32]));
    // El de otra aprobación no vale.
    let other = self::view("Ejecutar un comando", "rm -rf /home");
    assert!(!digest_matches(&view, &digest_of(&other)));
}

/// Texto Unicode: lo que se firma es lo que se MUESTRA (sin ancho cero ni controles), en UTF-8.
#[test]
fn the_digest_covers_the_shown_unicode_text_not_the_raw_one() {
    let view = view(
        "Añadir « ñandú » 😀",
        "日本語 e\u{301}\u{200B} fin \u{202E}x",
    );
    let shown = approval_card(&ApprovalWire::from(&view)).expect("tarjeta");
    assert!(!shown.text.contains('\u{200B}') && !shown.text.contains('\u{202E}'));
    // Calculado a mano con el texto mostrado: título ‖ 0x00 ‖ detalle.
    let by_hand = dayana_common::sha256::sha256(
        &[shown.title.as_bytes(), &[0u8], shown.text.as_bytes()].concat(),
    );
    assert!(digest_matches(&view, &by_hand));
    // El del texto sin limpiar no coincide: el cliente no firmó eso.
    let raw = dayana_common::sha256::sha256(
        &[view.title.as_bytes(), &[0u8], view.detail.as_bytes()].concat(),
    );
    assert_ne!(raw, by_hand);
    assert!(!digest_matches(&view, &raw));
}

// ---- constantes ----

/// El conjunto de instancias es el límite de conexiones (lo aplica el sistema: ERROR_PIPE_BUSY al 9.º).
#[test]
fn the_pool_size_and_the_idle_limit_are_the_documented_ones() {
    assert_eq!(MAX_CONNECTIONS, 8);
    assert_eq!(IDLE_LIMIT, Duration::from_secs(300));
}

// ---- el bucle de una conexión ----

struct Duplex {
    inbound: mpsc::UnboundedReceiver<Vec<u8>>,
    outbound: mpsc::UnboundedSender<Vec<u8>>,
}

impl Transport for Duplex {
    async fn read_line(&mut self) -> io::Result<Option<Vec<u8>>> {
        Ok(self.inbound.recv().await)
    }

    async fn write_line(&mut self, line: &[u8]) -> io::Result<()> {
        assert_eq!(line.last(), Some(&b'\n'), "cada línea acaba en salto");
        self.outbound
            .send(line.to_vec())
            .map_err(|_| io::ErrorKind::BrokenPipe.into())
    }
}

/// El otro extremo de la tubería: el cliente.
struct Peer {
    tx: Option<mpsc::UnboundedSender<Vec<u8>>>,
    rx: mpsc::UnboundedReceiver<Vec<u8>>,
}

impl Peer {
    fn send<T: serde::Serialize>(&self, msg: &T) {
        let mut line = encode_line(msg).expect("codificar");
        line.pop();
        self.send_raw(&line);
    }

    fn send_raw(&self, line: &[u8]) {
        if let Some(tx) = &self.tx {
            // Si el servidor ya cerró, la línea se pierde: es lo que se quiere comprobar.
            tx.send(line.to_vec()).ok();
        }
    }

    fn close(&mut self) {
        self.tx = None;
    }

    /// El siguiente mensaje que no es `Prop::State`, `Prop::Accent` ni `Prop::IslandPosition` (W-10a y
    /// W-10d): no cambian lo que miran las pruebas de aprobaciones y de llamadas.
    async fn recv(&mut self) -> ServerMsg {
        loop {
            match self.recv_raw().await {
                ServerMsg::Prop(
                    Prop::State(_) | Prop::Accent(_) | Prop::IslandPosition(_) | Prop::Meet(_),
                ) => {}
                other => return other,
            }
        }
    }

    /// El siguiente mensaje, sea cual sea.
    async fn recv_raw(&mut self) -> ServerMsg {
        let bytes = tokio::time::timeout(Duration::from_secs(11), self.rx.recv())
            .await
            .expect("el servidor tenía que contestar")
            .expect("el servidor cerró sin contestar");
        assert_eq!(bytes.last(), Some(&b'\n'));
        parse_server_msg(&bytes[..bytes.len() - 1]).expect("el servidor habla el contrato")
    }
}

fn duplex() -> (Duplex, Peer) {
    let (to_server, inbound) = mpsc::unbounded_channel();
    let (outbound, from_server) = mpsc::unbounded_channel();
    (
        Duplex { inbound, outbound },
        Peer {
            tx: Some(to_server),
            rx: from_server,
        },
    )
}

struct Env {
    nonces: Mutex<NonceTable>,
    approvals: Arc<Approvals>,
    tx: mpsc::Sender<Request>,
    rx: Mutex<mpsc::Receiver<Request>>,
    shutdown: CancellationToken,
    slot: TurnSlot,
    voice: Arc<VoiceLink>,
    state: watch::Sender<State>,
    state_rx: watch::Receiver<State>,
    ui: UiSource,
    /// La carpeta del `config.toml` que relee `ReloadUi`.
    dir: tempfile::TempDir,
    opened: AtomicUsize,
    meet: MeetControl,
    /// El reinicio que pide `ReloadConfig` (#117, T9) y su receptor, para ver qué se pidió.
    reload: ReloadControl,
    reload_rx: Mutex<mpsc::Receiver<ReloadRequest>>,
    /// El lado de la rama de Meet: las pruebas de Meet lo toman y lo atienden.
    meet_branch: Mutex<Option<MeetBranch>>,
    whole_system: watch::Sender<bool>,
}

impl Env {
    fn new() -> Self {
        let (tx, rx) = mpsc::channel(4);
        let (state_tx, state_rx) = watch::channel(State::Idle);
        let dir = tempfile::tempdir().expect("carpeta temporal");
        let ui = UiSource::new(dir.path().join("config.toml"), PREFS);
        let (link, meet_branch) = meet::link();
        let whole_system = watch::Sender::new(false);
        let (reload_tx, reload_rx) = mpsc::channel(1);
        // Sin archivos: los de `reload.rs` los escribe quien los necesita.
        let paths = Paths::resolve(
            dir.path(),
            Some(dir.path().as_os_str()),
            Some(dir.path().as_os_str()),
        );
        Self {
            reload: ReloadControl {
                paths,
                tx: reload_tx,
                reloading: AtomicBool::new(false),
                replied: Arc::default(),
            },
            reload_rx: Mutex::new(reload_rx),
            meet: MeetControl {
                link,
                whole_system: whole_system.subscribe(),
                off: false,
            },
            meet_branch: Mutex::new(Some(meet_branch)),
            whole_system,
            nonces: Mutex::new(counter_rng()),
            approvals: Approvals::new(),
            tx,
            rx: Mutex::new(rx),
            shutdown: CancellationToken::new(),
            slot: TurnSlot::default(),
            voice: VoiceLink::new(),
            state: state_tx,
            state_rx,
            ui,
            dir,
            opened: AtomicUsize::new(0),
        }
    }

    /// Publica el estado como lo hace el demonio: el de `combined` del turno y de la voz.
    fn set_state(&self, turn: TurnState, voice: VoiceState) {
        self.state.send_replace(combined(turn, voice));
    }

    fn issue(&self, role: NonceRole) -> [u8; 32] {
        self.issue_for(role, PID, BORN)
    }

    fn issue_for(&self, role: NonceRole, pid: u32, born: u64) -> [u8; 32] {
        self.nonces
            .lock()
            .expect("candado")
            .issue(role, pid, born)
            .expect("emitir")
    }

    fn queued(&self) -> Option<Request> {
        self.rx.lock().expect("candado").try_recv().ok()
    }

    /// Publica una aprobación `normal` y devuelve la tarea que espera la decisión y su vista.
    async fn pend(&self) -> (JoinHandle<Decision>, ApprovalView) {
        let approvals = Arc::clone(&self.approvals);
        let task = tokio::spawn(async move {
            let action = Action::Command(CommandLine {
                command: "ls -la ~/Documentos".into(),
                why: String::new(),
            });
            let text = describe(&action, &Risk::Confirm(Reason::UnverifiedCommand), "listar")
                .expect("cabe en la ventana");
            approvals.request(text, &CancellationToken::new()).await
        });
        let mut watch = self.approvals.watch();
        let view = watch
            .wait_for(Option::is_some)
            .await
            .expect("el emisor sigue vivo")
            .clone()
            .expect("hay pendiente");
        (task, view)
    }

    /// Como `pend`, pero una aprobación de `sudo`: solo la contesta la ventana de administrador.
    async fn pend_sudo(&self) -> (JoinHandle<Decision>, ApprovalView) {
        let approvals = Arc::clone(&self.approvals);
        let task = tokio::spawn(async move {
            let action = Action::Command(CommandLine {
                command: "sudo apt update".into(),
                why: String::new(),
            });
            let text = describe(&action, &Risk::Confirm(Reason::Sudo), "actualizar")
                .expect("cabe en la ventana");
            approvals.request(text, &CancellationToken::new()).await
        });
        let mut watch = self.approvals.watch();
        let view = watch
            .wait_for(Option::is_some)
            .await
            .expect("el emisor sigue vivo")
            .clone()
            .expect("hay pendiente");
        (task, view)
    }

    /// La aprobación sigue sin contestar (ni aprobada ni rechazada).
    async fn assert_pending(&self, task: &JoinHandle<Decision>) {
        tokio::task::yield_now().await;
        assert!(
            self.approvals.watch().borrow().is_some(),
            "la aprobación ya no está pendiente"
        );
        assert!(!task.is_finished(), "la tarea de la aprobación terminó");
    }

    /// Atiende una conexión con `script` como cliente. Devuelve por qué cerró el servidor.
    async fn run_as<F>(&self, info: ClientInfo, script: F) -> Closed
    where
        F: AsyncFnOnce(&mut Peer),
    {
        let (mut conn, mut peer) = duplex();
        let open = || {
            self.opened.fetch_add(1, Ordering::SeqCst);
            Ok(())
        };
        let ctx = Ctx {
            nonces: &self.nonces,
            approvals: &self.approvals,
            requests: &self.tx,
            shutdown: &self.shutdown,
            slot: &self.slot,
            voice: &self.voice,
            state: &self.state_rx,
            ui: &self.ui,
            meet: &self.meet,
            reload: &self.reload,
            open_window: &open,
        };
        // Con el reloj pausado, una conexión que no cierra cuando debía se quedaría esperando para
        // siempre: el tope la convierte en un fallo con mensaje (el más largo de las pruebas son 2 h).
        let serve = async {
            tokio::time::timeout(
                Duration::from_secs(4 * 3600),
                handle_connection(&mut conn, info, &ctx),
            )
            .await
            .expect("la conexión debía haberse cerrado y sigue abierta")
        };
        let (closed, ()) = tokio::join!(serve, script(&mut peer));
        closed
    }

    async fn run<F>(&self, script: F) -> Closed
    where
        F: AsyncFnOnce(&mut Peer),
    {
        self.run_as(client(), script).await
    }
}

fn hello(nonce: [u8; 32]) -> Opening {
    Opening::Hello { nonce }
}

fn call(id: u64, call: CallKind) -> Call {
    Call { id, call }
}

fn approve(id: u64, approval: u64, digest: [u8; 32]) -> Call {
    call(id, CallKind::Approve { approval, digest })
}

fn approval_prop(view: &ApprovalView) -> ServerMsg {
    ServerMsg::Prop(Prop::Approval(Some(ApprovalWire::from(view))))
}

fn no_approval() -> ServerMsg {
    ServerMsg::Prop(Prop::Approval(None))
}

fn state_prop(text: &str) -> ServerMsg {
    ServerMsg::Prop(Prop::State(text.to_owned()))
}

fn accent_prop() -> ServerMsg {
    ServerMsg::Prop(Prop::Accent(ACCENT_TEXT.to_owned()))
}

/// Lo que recibe la isla, y solo ella, tras la posición: sin reunión (W-12a).
fn meet_off_prop() -> ServerMsg {
    ServerMsg::Prop(Prop::Meet(MeetProp {
        state: "off".to_owned(),
        started_at: 0,
        pending: 0,
        notice: None,
    }))
}

fn position_prop() -> ServerMsg {
    ServerMsg::Prop(Prop::IslandPosition("left".to_owned()))
}

fn ok_reply(id: u64) -> ServerMsg {
    ServerMsg::Reply {
        id,
        ok: true,
        error: None,
    }
}

fn assert_refused(msg: &ServerMsg, call_id: u64) {
    assert!(
        matches!(msg, ServerMsg::Reply { id, ok: false, error: Some(_) } if *id == call_id),
        "se esperaba el rechazo de la llamada {call_id}: {msg:?}"
    );
}

// -- sin Hello --

#[tokio::test(start_paused = true)]
async fn an_approve_without_hello_is_refused_and_the_approval_stays_pending() {
    let env = Env::new();
    let (task, view) = env.pend().await;
    let closed = env
        .run(async |peer| {
            // Ni siquiera con el digest correcto: sin Hello no hay rol.
            peer.send(&approve(1, view.id.get(), digest_of(&view)));
            env.assert_pending(&task).await;
        })
        .await;
    assert_eq!(closed, Closed::Protocol);
    env.assert_pending(&task).await;
}

#[tokio::test(start_paused = true)]
async fn without_a_nonce_only_open_window_goes_through_and_it_ends_the_connection() {
    let env = Env::new();
    let (task, view) = env.pend().await;
    let closed = env
        .run(async |peer| {
            peer.send(&Opening::OpenWindow);
            // Lo que venga detrás no se lee: ni un Approve con el digest bueno.
            peer.send(&approve(1, view.id.get(), digest_of(&view)));
        })
        .await;
    assert_eq!(closed, Closed::Done);
    assert_eq!(env.opened.load(Ordering::SeqCst), 1);
    env.assert_pending(&task).await;
}

#[tokio::test(start_paused = true)]
async fn an_unknown_exe_is_rejected_and_opens_nothing() {
    let env = Env::new();
    let (task, _view) = env.pend().await;
    let unknown = ClientInfo::Unverified { pid: None };
    let nonce = env.issue(NonceRole::Window);
    let closed = env
        .run_as(unknown, async |peer| peer.send(&hello(nonce)))
        .await;
    assert_eq!(closed, Closed::Rejected);
    let closed = env
        .run_as(unknown, async |peer| peer.send(&Opening::OpenWindow))
        .await;
    assert_eq!(closed, Closed::Rejected);
    assert_eq!(env.opened.load(Ordering::SeqCst), 0);
    env.assert_pending(&task).await;
}

// -- el nonce --

#[tokio::test(start_paused = true)]
async fn the_nonce_works_once_a_second_connection_with_it_is_rejected() {
    let env = Env::new();
    let nonce = env.issue(NonceRole::Window);
    let first = env
        .run(async |peer| {
            peer.send(&hello(nonce));
            assert_eq!(peer.recv().await, no_approval());
            peer.close();
        })
        .await;
    assert_eq!(first, Closed::Eof);
    let second = env.run(async |peer| peer.send(&hello(nonce))).await;
    assert_eq!(second, Closed::Rejected);
}

#[tokio::test(start_paused = true)]
async fn a_reused_pid_with_another_creation_time_is_rejected_and_the_nonce_is_burned() {
    let env = Env::new();
    let (task, _view) = env.pend().await;
    let nonce = env.issue(NonceRole::Window);
    let impostor = ClientInfo::Verified {
        pid: PID,
        creation_time: BORN + 1,
    };
    let closed = env.run_as(impostor, async |p| p.send(&hello(nonce))).await;
    assert_eq!(closed, Closed::Rejected);
    // Quemado: el cliente de verdad tampoco entra ya.
    let closed = env.run(async |p| p.send(&hello(nonce))).await;
    assert_eq!(closed, Closed::Rejected);
    env.assert_pending(&task).await;
}

/// D2: la conexión queda atada al hijo al que se dio el nonce.
#[tokio::test(start_paused = true)]
async fn a_nonce_presented_by_another_process_is_rejected() {
    let env = Env::new();
    let nonce = env.issue(NonceRole::Window);
    let other = ClientInfo::Verified {
        pid: PID + 1,
        creation_time: BORN,
    };
    let closed = env.run_as(other, async |p| p.send(&hello(nonce))).await;
    assert_eq!(closed, Closed::Rejected);
    let closed = env.run(async |p| p.send(&hello(nonce))).await;
    assert_eq!(closed, Closed::Rejected, "quemado");
}

#[tokio::test(start_paused = true)]
async fn a_hello_with_a_nonce_off_by_one_byte_is_rejected_without_burning_the_real_one() {
    let env = Env::new();
    let good = env.issue(NonceRole::Window);
    for mutator in [
        |n: &mut [u8; 32]| {
            n[0] ^= 0x01;
        },
        |n: &mut [u8; 32]| {
            n[31] ^= 0x01;
        },
    ] {
        let mut bad = good;
        mutator(&mut bad);
        let closed = env.run(async |p| p.send(&hello(bad))).await;
        assert_eq!(closed, Closed::Rejected);
    }
    let closed = env
        .run(async |peer| {
            peer.send(&hello(good));
            assert_eq!(peer.recv().await, no_approval());
            peer.close();
        })
        .await;
    assert_eq!(closed, Closed::Eof);
}

#[tokio::test(start_paused = true)]
async fn a_valid_hello_is_answered_with_the_current_approval_first() {
    let env = Env::new();
    let nonce = env.issue(NonceRole::Window);
    let closed = env
        .run(async |peer| {
            peer.send(&hello(nonce));
            assert_eq!(peer.recv().await, no_approval());
            // Una aprobación nueva llega sola.
            let (_task, view) = env.pend().await;
            assert_eq!(peer.recv().await, approval_prop(&view));
            peer.close();
        })
        .await;
    assert_eq!(closed, Closed::Eof);
}

#[tokio::test(start_paused = true)]
async fn a_hello_with_an_approval_already_pending_gets_it_first() {
    let env = Env::new();
    let (_task, view) = env.pend().await;
    let nonce = env.issue(NonceRole::Island);
    env.run(async |peer| {
        peer.send(&hello(nonce));
        assert_eq!(peer.recv().await, approval_prop(&view));
        peer.close();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn lines_that_do_not_fit_the_protocol_close_the_connection_without_panic() {
    let env = Env::new();
    let bad_calls: Vec<Vec<u8>> = vec![
        b"{".to_vec(),
        b"no es json".to_vec(),
        vec![0xff, 0xfe],
        br#"{"id":1,"call":{"format_disk":{}}}"#.to_vec(),
        br#"{"id":1,"call":"cancel","extra":1}"#.to_vec(),
        // Un segundo Hello no es un Call.
        serde_json::to_vec(&hello(nth_nonce(9))).expect("json"),
        br#"{"id":1,"call":{"approve":{"approval":3,"digest":"zz"}}}"#.to_vec(),
    ];
    for line in bad_calls {
        let nonce = env.issue(NonceRole::Window);
        let closed = env
            .run(async |peer| {
                peer.send(&hello(nonce));
                assert_eq!(peer.recv().await, no_approval());
                peer.send_raw(&line);
            })
            .await;
        assert_eq!(
            closed,
            Closed::Protocol,
            "{:?}",
            String::from_utf8_lossy(&line)
        );
    }
}

/// Una línea de más de 1 MiB llega al servidor como un error del transporte.
#[tokio::test(start_paused = true)]
async fn an_oversize_line_from_the_transport_closes_with_protocol() {
    struct TooLong;
    impl Transport for TooLong {
        async fn read_line(&mut self) -> io::Result<Option<Vec<u8>>> {
            Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "línea demasiado larga",
            ))
        }
        async fn write_line(&mut self, _line: &[u8]) -> io::Result<()> {
            Ok(())
        }
    }
    let env = Env::new();
    let open = || Ok(());
    let ctx = Ctx {
        nonces: &env.nonces,
        approvals: &env.approvals,
        requests: &env.tx,
        shutdown: &env.shutdown,
        slot: &env.slot,
        voice: &env.voice,
        state: &env.state_rx,
        ui: &env.ui,
        meet: &env.meet,
        reload: &env.reload,
        open_window: &open,
    };
    let closed = handle_connection(&mut TooLong, client(), &ctx).await;
    assert_eq!(closed, Closed::Protocol);
}

// -- aprobar y rechazar --

#[tokio::test(start_paused = true)]
async fn the_right_digest_approves_once_and_a_second_approve_does_nothing() {
    for (role, by) in [
        (NonceRole::Window, ApprovedBy::Window),
        (NonceRole::Island, ApprovedBy::Island),
    ] {
        let env = Env::new();
        let (task, view) = env.pend().await;
        let nonce = env.issue(role);
        let closed = env
            .run(async |peer| {
                peer.send(&hello(nonce));
                assert_eq!(peer.recv().await, approval_prop(&view));
                peer.send(&approve(8, view.id.get(), digest_of(&view)));
                let got = [peer.recv().await, peer.recv().await];
                assert!(got.contains(&ok_reply(8)), "{got:?}");
                assert!(got.contains(&no_approval()), "{got:?}");
                // Una segunda aprobación del mismo id no hace nada.
                peer.send(&approve(9, view.id.get(), digest_of(&view)));
                assert_refused(&peer.recv().await, 9);
                peer.close();
            })
            .await;
        assert_eq!(closed, Closed::Eof);
        match task.await.expect("la tarea de la aprobación") {
            Decision::Approved(granted) => {
                assert_eq!(granted.by(), by);
                assert_eq!(granted.id(), view.id);
            }
            other => panic!("se esperaba Approved, salió {other:?}"),
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_wrong_digest_is_refused_logged_without_the_text_and_stays_pending() {
    let env = Env::new();
    let (task, view) = env.pend().await;
    let nonce = env.issue(NonceRole::Window);
    let (log, _guard) = capture_log();
    let closed = env
        .run(async |peer| {
            peer.send(&hello(nonce));
            assert_eq!(peer.recv().await, approval_prop(&view));
            let mut wrong = digest_of(&view);
            wrong[0] ^= 0xFF;
            peer.send(&approve(5, view.id.get(), wrong));
            assert_refused(&peer.recv().await, 5);
            env.assert_pending(&task).await;
            // La misma conexión sigue valiendo: el bueno sí aprueba.
            peer.send(&approve(6, view.id.get(), digest_of(&view)));
            let got = [peer.recv().await, peer.recv().await];
            assert!(got.contains(&ok_reply(6)), "{got:?}");
            peer.close();
        })
        .await;
    assert_eq!(closed, Closed::Eof);
    assert!(matches!(task.await, Ok(Decision::Approved(_))));
    let text = log.text();
    let warns = text.lines().filter(|l| l.contains("WARN")).count();
    assert_eq!(warns, 1, "una línea de aviso por el rechazo:\n{text}");
    // Ni el texto de la aprobación ni el nonce, en ninguna forma.
    for secret in [
        view.title.as_str(),
        view.detail.as_str(),
        "ls -la",
        "Documentos",
        &"01".repeat(32),
        "1, 1, 1",
    ] {
        assert!(
            !text.contains(secret),
            "el registro lleva {secret:?}:\n{text}"
        );
    }
}

/// RF-05: una aprobación de `sudo` solo la contesta su ventana. Con el digest bueno, la ventana normal
/// pasa el filtro de la tabla, pero `Approvals::answer` dice que no: el cliente recibe un rechazo.
#[tokio::test(start_paused = true)]
async fn an_approve_that_answer_refuses_gets_a_refusal_and_the_approval_stays_pending() {
    let env = Env::new();
    let (task, view) = env.pend_sudo().await;
    let nonce = env.issue(NonceRole::Window);
    env.run(async |peer| {
        peer.send(&hello(nonce));
        assert_eq!(peer.recv().await, approval_prop(&view));
        peer.send(&approve(5, view.id.get(), sudo_digest_of(&view)));
        assert_refused(&peer.recv().await, 5);
        env.assert_pending(&task).await;
        peer.close();
    })
    .await;
}

/// Igual que el digest equivocado de la ventana, pero desde la ISLA: no aprueba y sigue pendiente.
#[tokio::test(start_paused = true)]
async fn an_island_with_a_wrong_digest_does_not_approve() {
    let env = Env::new();
    let (task, view) = env.pend().await;
    let nonce = env.issue(NonceRole::Island);
    env.run(async |peer| {
        peer.send(&hello(nonce));
        assert_eq!(peer.recv().await, approval_prop(&view));
        let mut wrong = digest_of(&view);
        wrong[0] ^= 0xFF;
        peer.send(&approve(5, view.id.get(), wrong));
        assert_refused(&peer.recv().await, 5);
        env.assert_pending(&task).await;
        peer.close();
    })
    .await;
}

/// RF-05: un `sudo` solo lo contesta su ventana de administrador. La isla no lo aprueba ni lo rechaza:
/// `Approvals::answer` dice que no y la aprobación sigue pendiente.
#[tokio::test(start_paused = true)]
async fn an_island_cannot_approve_or_reject_a_sudo() {
    let env = Env::new();
    let (task, view) = env.pend_sudo().await;
    let nonce = env.issue(NonceRole::Island);
    env.run(async |peer| {
        peer.send(&hello(nonce));
        assert_eq!(peer.recv().await, approval_prop(&view));
        peer.send(&approve(5, view.id.get(), sudo_digest_of(&view)));
        assert_refused(&peer.recv().await, 5);
        env.assert_pending(&task).await;
        peer.send(&call(
            6,
            CallKind::Reject {
                approval: view.id.get(),
            },
        ));
        assert_refused(&peer.recv().await, 6);
        env.assert_pending(&task).await;
        peer.close();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn another_id_or_id_zero_is_refused_even_with_the_pending_ones_digest() {
    let env = Env::new();
    let (task, view) = env.pend().await;
    let nonce = env.issue(NonceRole::Window);
    env.run(async |peer| {
        peer.send(&hello(nonce));
        assert_eq!(peer.recv().await, approval_prop(&view));
        for (call_id, approval) in [(1, view.id.get() + 1), (2, 0), (3, u64::MAX)] {
            peer.send(&approve(call_id, approval, digest_of(&view)));
            assert_refused(&peer.recv().await, call_id);
        }
        env.assert_pending(&task).await;
        peer.close();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn reject_needs_no_digest_and_rejects() {
    let env = Env::new();
    let (task, view) = env.pend().await;
    let nonce = env.issue(NonceRole::Window);
    env.run(async |peer| {
        peer.send(&hello(nonce));
        assert_eq!(peer.recv().await, approval_prop(&view));
        peer.send(&call(
            4,
            CallKind::Reject {
                approval: view.id.get(),
            },
        ));
        let got = [peer.recv().await, peer.recv().await];
        assert!(got.contains(&ok_reply(4)), "{got:?}");
        peer.close();
    })
    .await;
    assert_eq!(task.await.expect("la tarea"), Decision::Rejected);
}

// -- permisos con la tabla común --

#[tokio::test(start_paused = true)]
async fn an_island_cannot_send_text_but_can_cancel() {
    let env = Env::new();
    let nonce = env.issue(NonceRole::Island);
    let token = CancellationToken::new();
    env.slot.publish_for_test(token.clone());
    // W-09c (#108): como `Cancel()` por D-Bus, también corta lo que la voz diga o escuche.
    let voice = env.voice.cancelled();
    env.run(async |peer| {
        peer.send(&hello(nonce));
        assert_eq!(peer.recv().await, no_approval());
        peer.send(&call(
            1,
            CallKind::SendText {
                text: "hola".into(),
                resume: None,
            },
        ));
        assert_refused(&peer.recv().await, 1);
        assert!(env.queued().is_none(), "nada llegó a la cola");
        peer.send(&call(2, CallKind::Cancel));
        assert_eq!(peer.recv().await, ok_reply(2));
        assert!(token.is_cancelled());
        assert!(
            voice.has_changed().expect("la voz sigue"),
            "Cancel no llegó a la voz"
        );
        peer.close();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_sudo_window_cannot_approve_another_id_nor_send_text_nor_cancel() {
    let env = Env::new();
    let (task, view) = env.pend().await;
    assert_eq!(view.id.get(), 1, "Approvals::new cuenta desde 1");
    let nonce = env.issue(NonceRole::SudoWindow(id(2)));
    let token = CancellationToken::new();
    env.slot.publish_for_test(token.clone());
    let voice = env.voice.cancelled();
    env.run(async |peer| {
        peer.send(&hello(nonce));
        // La pendiente es la 1, no la suya: no la ve.
        assert_eq!(peer.recv().await, no_approval());
        // Con el digest bueno de la 1: la tabla (`approver`) dice que no.
        peer.send(&approve(1, 1, digest_of(&view)));
        assert_refused(&peer.recv().await, 1);
        peer.send(&call(2, CallKind::Reject { approval: 1 }));
        assert_refused(&peer.recv().await, 2);
        peer.send(&call(
            3,
            CallKind::SendText {
                text: "hola".into(),
                resume: None,
            },
        ));
        assert_refused(&peer.recv().await, 3);
        peer.send(&call(4, CallKind::Cancel));
        assert_refused(&peer.recv().await, 4);
        assert!(!token.is_cancelled());
        assert!(!voice.has_changed().expect("la voz sigue"));
        assert!(env.queued().is_none());
        env.assert_pending(&task).await;
        peer.close();
    })
    .await;
    // Y la tabla común sigue siendo la de siempre.
    assert!(crate::policy::caller::allowed(
        crate::policy::caller::Method::Approve,
        CallerClass::SudoWindow(id(2))
    ));
}

// -- SendText con `resume` (T8, #117) --

mod resume;

// -- ReloadConfig (T9, #117) --

mod reload;

// -- SendText y Cancel --

#[tokio::test(start_paused = true)]
async fn send_text_reaches_the_queue_and_the_answer_comes_back_as_a_message() {
    let env = Env::new();
    let nonce = env.issue(NonceRole::Window);
    env.run(async |peer| {
        peer.send(&hello(nonce));
        assert_eq!(peer.recv().await, no_approval());
        peer.send(&call(
            7,
            CallKind::SendText {
                text: "hola 😀".into(),
                resume: None,
            },
        ));
        assert_eq!(peer.recv().await, ok_reply(7));
        let request = env.queued().expect("la petición está en la cola");
        assert_eq!(request.text, "hola 😀");
        assert_eq!(request.channel, TurnChannel::Text);
        assert!(!request.new_session);
        assert!(request.resume.is_none() && request.attachment.is_none());
        assert!(
            request
                .reply
                .send(Ok((SessionId(1), "respuesta".to_owned())))
                .is_ok()
        );
        assert_eq!(
            peer.recv().await,
            ServerMsg::Message {
                role: Role::Assistant,
                text: "respuesta".to_owned()
            }
        );
        peer.close();
    })
    .await;
}

/// Un turno que falla (no por `Cancel`) llega como mensaje de rol `error`, con el texto de `TurnError`
/// y nada de lo que escribió el cliente.
#[tokio::test(start_paused = true)]
async fn a_failed_turn_arrives_as_an_error_message_without_the_clients_text() {
    let env = Env::new();
    let nonce = env.issue(NonceRole::Window);
    env.run(async |peer| {
        peer.send(&hello(nonce));
        assert_eq!(peer.recv().await, no_approval());
        peer.send(&call(
            7,
            CallKind::SendText {
                text: "TEXTO-SECRETO-DEL-CLIENTE".into(),
                resume: None,
            },
        ));
        assert_eq!(peer.recv().await, ok_reply(7));
        let request = env.queued().expect("la petición está en la cola");
        assert!(request.reply.send(Err(TurnError::TimedOut)).is_ok());
        let msg = peer.recv().await;
        assert_eq!(
            msg,
            ServerMsg::Message {
                role: Role::Error,
                text: TurnError::TimedOut.to_string()
            }
        );
        let ServerMsg::Message { text, .. } = msg else {
            panic!("se esperaba un mensaje");
        };
        assert!(!text.contains("SECRETO"), "{text}");
        peer.close();
    })
    .await;
}

/// `Cancelled` lo pidió el usuario: no se le muestra nada.
#[tokio::test(start_paused = true)]
async fn a_cancelled_turn_sends_nothing() {
    let env = Env::new();
    let nonce = env.issue(NonceRole::Window);
    env.run(async |peer| {
        peer.send(&hello(nonce));
        assert_eq!(peer.recv().await, no_approval());
        peer.send(&call(
            7,
            CallKind::SendText {
                text: "hola".into(),
                resume: None,
            },
        ));
        assert_eq!(peer.recv().await, ok_reply(7));
        let request = env.queued().expect("la petición está en la cola");
        assert!(request.reply.send(Err(TurnError::Cancelled)).is_ok());
        // Con el reloj pausado, esto deja correr al servidor: si fuera a mandar algo, ya lo habría hecho.
        tokio::time::sleep(Duration::from_secs(1)).await;
        peer.send(&call(8, CallKind::Cancel));
        assert_eq!(peer.recv().await, ok_reply(8), "lo primero es la respuesta");
        peer.close();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_text_that_cannot_be_queued_is_reported_and_queues_nothing() {
    let env = Env::new();
    let nonce = env.issue(NonceRole::Window);
    env.run(async |peer| {
        peer.send(&hello(nonce));
        assert_eq!(peer.recv().await, no_approval());
        for (call_id, text) in [
            (1, String::new()),
            (2, "   ".to_owned()),
            (3, "a".repeat(40 * 1024)),
        ] {
            peer.send(&call(call_id, CallKind::SendText { text, resume: None }));
            assert_refused(&peer.recv().await, call_id);
        }
        assert!(env.queued().is_none());
        peer.close();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn cancel_cancels_the_running_turn() {
    let env = Env::new();
    let nonce = env.issue(NonceRole::Window);
    let token = CancellationToken::new();
    env.slot.publish_for_test(token.clone());
    env.run(async |peer| {
        peer.send(&hello(nonce));
        assert_eq!(peer.recv().await, no_approval());
        peer.send(&call(3, CallKind::Cancel));
        assert_eq!(peer.recv().await, ok_reply(3));
        assert!(token.is_cancelled());
        peer.close();
    })
    .await;
}

// -- el estado y el acento (W-10a, ADR-64) --

/// Lo que cambia con un mismo estado repetido no es un cambio: tras publicar, se deja pasar el tiempo (el
/// reloj está pausado, así que el servidor atiende todo lo pendiente) antes de seguir.
async fn settle() {
    tokio::time::sleep(Duration::from_secs(1)).await;
}

/// La ventana y la isla reciben, tras la `Approval`, el estado, el acento y la posición de la isla
/// (RF-06.12); después, un `State` por cada cambio y ninguno si el estado se repite.
#[tokio::test(start_paused = true)]
async fn window_and_island_get_state_and_accent_first_and_then_only_the_changes() {
    for role in [NonceRole::Window, NonceRole::Island] {
        let env = Env::new();
        let nonce = env.issue(role);
        let closed = env
            .run(async |peer| {
                peer.send(&hello(nonce));
                assert_eq!(peer.recv_raw().await, no_approval(), "{role:?}");
                assert_eq!(peer.recv_raw().await, state_prop("idle"), "{role:?}");
                assert_eq!(peer.recv_raw().await, accent_prop(), "{role:?}");
                assert_eq!(peer.recv_raw().await, position_prop(), "{role:?}");
                if role == NonceRole::Island {
                    assert_eq!(peer.recv_raw().await, meet_off_prop());
                }
                env.set_state(TurnState::Thinking, VoiceState::Idle);
                assert_eq!(peer.recv_raw().await, state_prop("thinking"), "{role:?}");
                // El mismo estado otra vez no se manda; el siguiente distinto, sí, y es el que sigue.
                env.set_state(TurnState::Thinking, VoiceState::Idle);
                settle().await;
                env.set_state(TurnState::Idle, VoiceState::Idle);
                assert_eq!(peer.recv_raw().await, state_prop("idle"), "{role:?}");
                peer.close();
            })
            .await;
        assert_eq!(closed, Closed::Eof, "{role:?}");
    }
}

/// Si ya hay un estado distinto de `idle` al conectar, es el primero que se manda.
#[tokio::test(start_paused = true)]
async fn the_state_at_connect_time_is_the_one_sent_first() {
    let env = Env::new();
    env.set_state(TurnState::Thinking, VoiceState::Idle);
    let nonce = env.issue(NonceRole::Island);
    env.run(async |peer| {
        peer.send(&hello(nonce));
        assert_eq!(peer.recv_raw().await, no_approval());
        assert_eq!(peer.recv_raw().await, state_prop("thinking"));
        assert_eq!(peer.recv_raw().await, accent_prop());
        assert_eq!(peer.recv_raw().await, position_prop());
        peer.close();
    })
    .await;
}

/// El texto es el de `combined(turno, voz)` pasado a `WireState`: la tabla entera, en el orden de prioridad.
#[tokio::test(start_paused = true)]
async fn the_state_sent_is_the_combined_one_as_wire_text() {
    let env = Env::new();
    let nonce = env.issue(NonceRole::Island);
    // Cada fila cambia el estado respecto de la anterior (si no, no se manda nada).
    let table = [
        (TurnState::Approval, VoiceState::Idle, "approval"),
        (TurnState::Thinking, VoiceState::Idle, "thinking"),
        (TurnState::Idle, VoiceState::Speaking, "speaking"),
        (TurnState::Idle, VoiceState::Listening, "listening"),
        (TurnState::Idle, VoiceState::Muted, "muted"),
        (TurnState::Idle, VoiceState::PausedLocked, "paused_locked"),
        (TurnState::Idle, VoiceState::Deaf, "deaf"),
        (TurnState::Idle, VoiceState::Off, "voice_off"),
        // Una aprobación pendiente gana a todo lo demás.
        (TurnState::Approval, VoiceState::Speaking, "approval"),
        (TurnState::Idle, VoiceState::Idle, "idle"),
    ];
    env.run(async |peer| {
        peer.send(&hello(nonce));
        assert_eq!(peer.recv_raw().await, no_approval());
        assert_eq!(peer.recv_raw().await, state_prop("idle"));
        assert_eq!(peer.recv_raw().await, accent_prop());
        assert_eq!(peer.recv_raw().await, position_prop());
        assert_eq!(peer.recv_raw().await, meet_off_prop());
        for (turn, voice, want) in table {
            env.set_state(turn, voice);
            assert_eq!(
                peer.recv_raw().await,
                state_prop(want),
                "{turn:?} + {voice:?}"
            );
        }
        peer.close();
    })
    .await;
}

/// RF-05: la tubería manda a cada clase lo que le toca. La ventana de `sudo` no recibe ni el estado, ni el
/// acento, ni la posición de la isla: lo siguiente que le llega, tras la `Approval`, es la respuesta a su llamada.
#[tokio::test(start_paused = true)]
async fn a_sudo_window_gets_neither_the_state_nor_the_accent() {
    let env = Env::new();
    env.set_state(TurnState::Thinking, VoiceState::Idle);
    let nonce = env.issue(NonceRole::SudoWindow(id(2)));
    env.run(async |peer| {
        peer.send(&hello(nonce));
        assert_eq!(peer.recv_raw().await, no_approval());
        env.set_state(TurnState::Idle, VoiceState::Speaking);
        settle().await;
        // `cancel` no es suyo: solo contesta con el rechazo, sin `State`, `Accent` ni `IslandPosition` por delante.
        peer.send(&call(1, CallKind::Cancel));
        assert_refused(&peer.recv_raw().await, 1);
        peer.close();
    })
    .await;
}

// -- W-11b: `ReloadUi` --

const NEW_UI: &str = "[[providers]]\nkind = 'groq'\nmodel = 'm'\n\n[ui]\nisland_position = 'bottom'\naccent = '#112233'\n";

fn new_accent_prop() -> ServerMsg {
    ServerMsg::Prop(Prop::Accent("#112233".to_owned()))
}

fn new_position_prop() -> ServerMsg {
    ServerMsg::Prop(Prop::IslandPosition("bottom".to_owned()))
}

impl Env {
    fn write_config(&self, text: &str) {
        std::fs::write(self.dir.path().join("config.toml"), text).expect("config");
    }

    fn prefs(&self) -> UiPrefs {
        *self.ui.subscribe().borrow()
    }
}

/// El saludo de una ventana o una isla: aprobación, estado, acento y posición.
async fn greeted(peer: &mut Peer, nonce: [u8; 32]) {
    peer.send(&hello(nonce));
    assert_eq!(peer.recv_raw().await, no_approval());
    assert_eq!(peer.recv_raw().await, state_prop("idle"));
    assert_eq!(peer.recv_raw().await, accent_prop());
    assert_eq!(peer.recv_raw().await, position_prop());
}

/// La ventana pide releer y tanto ella como la isla viva reciben el acento y la posición nuevos; quien
/// conecta después, también.
#[tokio::test(start_paused = true)]
async fn reload_ui_from_the_window_reaches_the_live_window_and_island() {
    let env = Env::new();
    let window = env.issue(NonceRole::Window);
    let island = env.issue(NonceRole::Island);
    let ready = tokio::sync::Notify::new();
    let islands = env.run(async |peer| {
        greeted(peer, island).await;
        assert_eq!(peer.recv_raw().await, meet_off_prop());
        ready.notify_one();
        assert_eq!(peer.recv_raw().await, new_accent_prop());
        assert_eq!(peer.recv_raw().await, new_position_prop());
        peer.close();
    });
    let windows = env.run(async |peer| {
        greeted(peer, window).await;
        ready.notified().await;
        env.write_config(NEW_UI);
        peer.send(&call(1, CallKind::ReloadUi));
        assert_eq!(peer.recv_raw().await, ok_reply(1));
        assert_eq!(peer.recv_raw().await, new_accent_prop());
        assert_eq!(peer.recv_raw().await, new_position_prop());
        peer.close();
    });
    tokio::join!(islands, windows);
    let later = env.issue(NonceRole::Island);
    env.run(async |peer| {
        peer.send(&hello(later));
        assert_eq!(peer.recv_raw().await, no_approval());
        assert_eq!(peer.recv_raw().await, state_prop("idle"));
        assert_eq!(peer.recv_raw().await, new_accent_prop());
        assert_eq!(peer.recv_raw().await, new_position_prop());
        peer.close();
    })
    .await;
}

/// Solo la ventana: la isla y la ventana de `sudo` reciben un rechazo y nada cambia.
#[tokio::test(start_paused = true)]
async fn reload_ui_is_refused_to_the_island_and_the_sudo_window() {
    for role in [NonceRole::Island, NonceRole::SudoWindow(id(2))] {
        let env = Env::new();
        env.write_config(NEW_UI);
        let nonce = env.issue(role);
        env.run(async |peer| {
            peer.send(&hello(nonce));
            assert_eq!(peer.recv().await, no_approval());
            peer.send(&call(1, CallKind::ReloadUi));
            assert_refused(&peer.recv().await, 1);
            peer.close();
        })
        .await;
        assert_eq!(env.prefs(), PREFS, "{role:?}");
    }
}

/// `config.toml` ausente o roto: error sin repetir su contenido, se conserva lo anterior y no se
/// manda nada.
#[tokio::test(start_paused = true)]
async fn reload_ui_with_an_unreadable_config_keeps_the_previous_values() {
    for broken in [None, Some("[ui]\naccent = 'SECRETA'\n[[[")] {
        let env = Env::new();
        if let Some(text) = broken {
            env.write_config(text);
        }
        let nonce = env.issue(NonceRole::Window);
        env.run(async |peer| {
            greeted(peer, nonce).await;
            peer.send(&call(1, CallKind::ReloadUi));
            let reply = peer.recv_raw().await;
            assert_refused(&reply, 1);
            assert!(!format!("{reply:?}").contains("SECRETA"), "{reply:?}");
            // Lo siguiente es la respuesta a otra llamada: no se coló ningún `Prop`.
            settle().await;
            peer.send(&call(2, CallKind::Cancel));
            assert_eq!(peer.recv_raw().await, ok_reply(2));
            peer.close();
        })
        .await;
        assert_eq!(env.prefs(), PREFS, "{broken:?}");
    }
}

/// La ventana de `sudo` no recibe el acento ni la posición tampoco tras una recarga (RF-05).
#[tokio::test(start_paused = true)]
async fn a_sudo_window_gets_nothing_from_a_reload() {
    let env = Env::new();
    env.write_config(NEW_UI);
    let nonce = env.issue(NonceRole::SudoWindow(id(2)));
    env.run(async |peer| {
        peer.send(&hello(nonce));
        assert_eq!(peer.recv_raw().await, no_approval());
        env.ui.reload().expect("recarga");
        settle().await;
        peer.send(&call(1, CallKind::Cancel));
        assert_refused(&peer.recv_raw().await, 1);
        peer.close();
    })
    .await;
}

// -- inactividad --

#[tokio::test(start_paused = true)]
async fn a_window_connection_is_never_closed_for_inactivity() {
    let env = Env::new();
    let nonce = env.issue(NonceRole::Window);
    let still_open = tokio::time::timeout(
        Duration::from_secs(3600),
        env.run(async |peer| {
            peer.send(&hello(nonce));
            assert_eq!(peer.recv().await, no_approval());
            // Se queda quieta mucho más que 5 minutos.
            tokio::time::sleep(Duration::from_secs(7200)).await;
        }),
    )
    .await;
    assert!(
        still_open.is_err(),
        "la ventana no debía cerrarse: {still_open:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn an_island_connection_is_never_closed_for_inactivity() {
    let env = Env::new();
    let nonce = env.issue(NonceRole::Island);
    let still_open = tokio::time::timeout(
        Duration::from_secs(3600),
        env.run(async |peer| {
            peer.send(&hello(nonce));
            assert_eq!(peer.recv().await, no_approval());
            tokio::time::sleep(Duration::from_secs(7200)).await;
        }),
    )
    .await;
    assert!(
        still_open.is_err(),
        "la isla no debía cerrarse: {still_open:?}"
    );
}

/// W-08a: su aprobación dura lo mismo que `IDLE_LIMIT`; cerrarla por inactividad la rechazaría antes de
/// tiempo. La cierra el demonio al soltar la ranura.
#[tokio::test(start_paused = true)]
async fn a_sudo_window_connection_is_never_closed_for_inactivity() {
    let env = Env::new();
    let nonce = env.issue(NonceRole::SudoWindow(id(2)));
    let closed = env
        .run(async |peer| {
            peer.send(&hello(nonce));
            assert_eq!(peer.recv().await, no_approval());
            tokio::time::sleep(Duration::from_secs(7200)).await;
            // Sigue atendiendo: si la hubiera cerrado, nadie contestaría.
            peer.send(&call(1, CallKind::Reject { approval: 2 }));
            assert_refused(&peer.recv().await, 1);
            peer.close();
        })
        .await;
    assert_eq!(closed, Closed::Eof);
}

// -- la ventana `--sudo` (W-08a, tanda C) --

/// RF-05: la ventana `--sudo` de su id ve la pendiente y la aprueba con el *digest* de su tarjeta.
#[tokio::test(start_paused = true)]
async fn the_sudo_window_of_its_id_approves_with_the_digest_of_its_card() {
    let env = Env::new();
    let (task, view) = env.pend_sudo().await;
    let nonce = env.issue(NonceRole::SudoWindow(view.id));
    env.run(async |peer| {
        peer.send(&hello(nonce));
        assert_eq!(peer.recv().await, approval_prop(&view));
        peer.send(&approve(1, view.id.get(), digest_of(&view)));
        assert_refused(&peer.recv().await, 1);
        env.assert_pending(&task).await;
        peer.send(&approve(2, view.id.get(), sudo_digest_of(&view)));
        let got = [peer.recv().await, peer.recv().await];
        assert!(got.contains(&ok_reply(2)), "{got:?}");
        peer.close();
    })
    .await;
    match task.await.expect("la tarea") {
        Decision::Approved(granted) => assert_eq!(granted.by(), ApprovedBy::SudoWindow),
        other => panic!("debía aprobarse: {other:?}"),
    }
}

#[derive(Debug, Default)]
struct UiLog {
    launched: Vec<ApprovalId>,
    given: Vec<[u8; 32]>,
    killed: usize,
}

#[derive(Debug, Clone, Default)]
struct FakeSudoUi {
    log: Arc<Mutex<UiLog>>,
    fail_launch: bool,
    fail_nonce: bool,
}

#[derive(Debug)]
struct FakeSudoChild(FakeSudoUi);

impl WindowChild for FakeSudoChild {
    fn pid(&self) -> u32 {
        PID
    }
    fn try_wait(&mut self) -> io::Result<Option<String>> {
        Ok(None)
    }
    fn kill(&mut self) -> io::Result<()> {
        self.0.log.lock().expect("candado").killed += 1;
        Ok(())
    }
    fn wait(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl SudoUiChild for FakeSudoChild {
    fn creation_time(&self) -> u64 {
        BORN
    }
    fn give_nonce(&mut self, nonce: &[u8; 32]) -> io::Result<()> {
        if self.0.fail_nonce {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        self.0.log.lock().expect("candado").given.push(*nonce);
        Ok(())
    }
}

impl SudoUiLauncher for FakeSudoUi {
    type Child = FakeSudoChild;
    fn launch(&self, id: ApprovalId) -> io::Result<FakeSudoChild> {
        if self.fail_launch {
            return Err(io::ErrorKind::NotFound.into());
        }
        self.log.lock().expect("candado").launched.push(id);
        Ok(FakeSudoChild(self.clone()))
    }
}

/// ADR-65: el *nonce* de la ventana `--sudo` queda atado a ESE id, al PID y a la hora del hijo lanzado.
#[test]
fn the_sudo_child_gets_a_nonce_bound_to_its_id_pid_and_birth() {
    let ui = FakeSudoUi::default();
    let nonces = Arc::new(Mutex::new(counter_rng()));
    let spawner = SudoNonceSpawner::new(ui.clone(), Arc::clone(&nonces));
    let child = spawner.spawn(id(9)).expect("lanzar");
    assert_eq!(child.pid(), PID);
    let given = ui.log.lock().expect("candado").given.clone();
    assert_eq!(given, [nth_nonce(1)]);
    assert_eq!(ui.log.lock().expect("candado").launched, [id(9)]);
    assert_eq!(
        nonces.lock().expect("candado").redeem(&given[0], PID, BORN),
        Some(NonceRole::SudoWindow(id(9)))
    );
    // Otro hijo, otro nonce; y no vale con otro PID.
    spawner.spawn(id(9)).expect("lanzar");
    let second = ui.log.lock().expect("candado").given[1];
    assert_eq!(
        nonces
            .lock()
            .expect("candado")
            .redeem(&second, PID + 1, BORN),
        None
    );
}

#[test]
fn a_sudo_child_without_its_nonce_is_an_error_and_is_killed() {
    // No se puede lanzar.
    let ui = FakeSudoUi {
        fail_launch: true,
        ..FakeSudoUi::default()
    };
    let spawner = SudoNonceSpawner::new(ui.clone(), Arc::new(Mutex::new(counter_rng())));
    assert!(spawner.spawn(id(9)).is_err());
    // No se le puede escribir.
    let ui = FakeSudoUi {
        fail_nonce: true,
        ..FakeSudoUi::default()
    };
    let spawner = SudoNonceSpawner::new(ui.clone(), Arc::new(Mutex::new(counter_rng())));
    assert!(spawner.spawn(id(9)).is_err());
    assert_eq!(ui.log.lock().expect("candado").killed, 1);
    // No hay entropía.
    let ui = FakeSudoUi::default();
    let dry = NonceTable::new(|| Err(io::Error::other("sin entropía")));
    let spawner = SudoNonceSpawner::new(ui.clone(), Arc::new(Mutex::new(dry)));
    assert!(spawner.spawn(id(9)).is_err());
    let log = ui.log.lock().expect("candado");
    assert_eq!((log.killed, log.given.len()), (1, 0));
}

/// Antes del primer mensaje también cuenta: ocho conexiones mudas no pueden agotar las plazas.
#[tokio::test(start_paused = true)]
async fn a_connection_that_never_speaks_is_closed_at_the_limit() {
    let env = Env::new();
    let started = tokio::time::Instant::now();
    // El cliente sigue abierto (`run` lo conserva) pero mudo.
    let closed = env.run(async |_peer| ()).await;
    assert_eq!(closed, Closed::Idle);
    let elapsed = started.elapsed();
    assert!(
        elapsed >= IDLE_LIMIT && elapsed < IDLE_LIMIT + Duration::from_secs(10),
        "cerró a los {elapsed:?}"
    );
}

// -- registro de pruebas --

#[derive(Clone, Default)]
pub(in crate::pipe_server) struct Log(Arc<Mutex<Vec<u8>>>);

impl Log {
    pub(in crate::pipe_server) fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().expect("candado")).into_owned()
    }
}

impl io::Write for Log {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().expect("candado").extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl tracing_subscriber::fmt::MakeWriter<'_> for Log {
    type Writer = Log;
    fn make_writer(&self) -> Log {
        self.clone()
    }
}

/// Un despachador fijo para todo el binario (misma razón que en `tests/alerts.rs`): sin él, con un
/// solo despachador vivo, el interés de un `warn!` se guarda en caché con el del primer hilo que lo toca.
fn pin_dispatchers() {
    static OTHER: std::sync::OnceLock<tracing::Dispatch> = std::sync::OnceLock::new();
    OTHER.get_or_init(|| tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default()));
}

pub(in crate::pipe_server) fn capture_log() -> (Log, tracing::subscriber::DefaultGuard) {
    pin_dispatchers();
    let log = Log::default();
    let sub = tracing_subscriber::fmt()
        .with_writer(log.clone())
        .with_max_level(tracing::Level::DEBUG)
        .with_ansi(false)
        .finish();
    (log, tracing::subscriber::set_default(sub))
}

/// Para las pruebas del PC con tareas en otros hilos: el mismo registro, pero como suscriptor GLOBAL (el
/// de `capture_log` solo vale para el hilo que lo instala). Solo la usa una prueba `#[ignore]`.
#[cfg(windows)]
pub(in crate::pipe_server) fn install_global_log() -> Log {
    let log = Log::default();
    let sub = tracing_subscriber::fmt()
        .with_writer(log.clone())
        .with_max_level(tracing::Level::DEBUG)
        .with_ansi(false)
        .finish();
    tracing::subscriber::set_global_default(sub).expect("ya había un suscriptor global");
    log
}

/// #148: toda conexión deja UNA línea `info!` al cerrarse, con el cierre, el motivo, la clase, el PID y las
/// conexiones que siguen activas, y nada de lo recibido (ni el *nonce*).
fn close_line(log: &Log) -> String {
    let lines: Vec<String> = log
        .text()
        .lines()
        .filter(|l| l.contains("conexión cerrada"))
        .map(str::to_owned)
        .collect();
    assert_eq!(lines.len(), 1, "una línea por conexión:\n{}", log.text());
    assert!(lines[0].contains("INFO"), "{}", lines[0]);
    lines[0].clone()
}

#[tokio::test(start_paused = true)]
async fn every_close_leaves_one_info_line_with_reason_class_and_pid() {
    // Sin verificar: motivo del rechazo y PID si se conocía.
    let (log, _guard) = capture_log();
    let env = Env::new();
    let nonce = env.issue(NonceRole::Window);
    let info = ClientInfo::Unverified { pid: Some(4242) };
    env.run_as(info, async |p| p.send(&hello(nonce))).await;
    let line = close_line(&log);
    for want in ["Rejected", Rejection::Exe.as_str(), "pid=4242"] {
        assert!(line.contains(want), "falta {want}: {line}");
    }
    assert!(
        !line.contains("clase="),
        "sin clasificar no hay clase: {line}"
    );
    assert!(!log.text().contains(&format!("{:02x}", nonce[0]).repeat(32)));

    // Una ventana que cierra: su clase, su PID y que ya no queda ninguna activa.
    let (log, _guard) = capture_log();
    let env = Env::new();
    let nonce = env.issue(NonceRole::Window);
    env.run(async |p| {
        p.send(&hello(nonce));
        p.close();
    })
    .await;
    let line = close_line(&log);
    for want in [
        "Eof",
        "el cliente cerró o falló la lectura",
        "clase=\"ventana\"",
        &format!("pid={PID}"),
        "activas=Some({})",
    ] {
        assert!(line.contains(want), "falta {want}: {line}");
    }

    // Una línea que no se entiende, y OpenWindow.
    let (log, _guard) = capture_log();
    let env = Env::new();
    env.run(async |p| p.send_raw(b"MARCA-RARA-no-es-json"))
        .await;
    let line = close_line(&log);
    assert!(line.contains("primera línea no válida"), "{line}");
    assert!(!line.contains("MARCA-RARA"), "{line}");
    let (log, _guard) = capture_log();
    env.run(async |p| p.send(&Opening::OpenWindow)).await;
    assert!(close_line(&log).contains("OpenWindow atendido"));

    // Un nonce que no existe: la clase del rechazo.
    let (log, _guard) = capture_log();
    env.run(async |p| p.send(&hello([0xEE; 32]))).await;
    assert!(close_line(&log).contains(Rejection::Nonce.as_str()));

    // Mudo hasta el plazo.
    let (log, _guard) = capture_log();
    env.run(async |_peer| ()).await;
    assert!(close_line(&log).contains("plazo sin saludo vencido"));
}

/// #148: el plazo de escritura queda dicho en la línea de cierre, con el tipo del error de E/S.
#[tokio::test(start_paused = true)]
async fn a_write_timeout_is_named_in_the_close_line() {
    let (log, _guard) = capture_log();
    let env = Env::new();
    let (mut conn, _) = slow_reader(&env, None);
    serve_window(&env, &mut conn, WRITE_LIMIT + Duration::from_secs(5))
        .await
        .expect("cierra");
    let line = close_line(&log);
    assert!(line.contains("plazo de escritura vencido"), "{line}");
    assert!(line.contains("io=Some(TimedOut)"), "{line}");
}

/// #148: la cuenta de conexiones activas sube al clasificar, baja al cerrar y no baja de cero.
#[test]
fn active_connections_are_counted_per_class() {
    let mut table = counter_rng();
    table.conn_enter("ventana");
    table.conn_enter("ventana");
    table.conn_enter("isla");
    assert_eq!(
        table.conn_leave("ventana"),
        [("isla", 1), ("ventana", 1)].into()
    );
    assert_eq!(table.conn_leave("isla"), [("ventana", 1)].into());
    assert_eq!(table.conn_leave("ventana"), [].into());
    assert_eq!(table.conn_leave("ventana"), [].into(), "sin pasar de cero");
}

/// #148: una instancia que deja de escuchar por el apagado lo dice en el registro.
#[tokio::test(start_paused = true)]
async fn an_instance_that_stops_listening_says_so() {
    let (log, _guard) = capture_log();
    let shutdown = CancellationToken::new();
    shutdown.cancel();
    let (mut failures, mut pause) = (0, Duration::ZERO);
    let got = accept_client(
        std::future::pending(),
        || Ok(()),
        &shutdown,
        &mut failures,
        &mut pause,
    )
    .await;
    assert_eq!(got, Accept::Stop);
    assert!(log.text().contains("deja de escuchar"), "{}", log.text());
}

// -- #84: plazo de escritura --

/// Un cliente que manda su `Hello` y después no lee: cada escritura del servidor tarda `write_delay`
/// (`None`: no termina nunca). `writes_done` cuenta las que sí terminaron. Las primeras `ok_writes`
/// escrituras terminan al instante (un cliente que lee un rato y luego se cuelga).
struct SlowReader {
    hello: Option<Vec<u8>>,
    write_delay: Option<Duration>,
    ok_writes: usize,
    writes_done: Arc<AtomicUsize>,
}

impl Transport for SlowReader {
    async fn read_line(&mut self) -> io::Result<Option<Vec<u8>>> {
        match self.hello.take() {
            Some(line) => Ok(Some(line)),
            None => std::future::pending().await,
        }
    }

    async fn write_line(&mut self, _line: &[u8]) -> io::Result<()> {
        if self.ok_writes > 0 {
            self.ok_writes -= 1;
            self.writes_done.fetch_add(1, Ordering::SeqCst);
            return Ok(());
        }
        match self.write_delay {
            Some(delay) => tokio::time::sleep(delay).await,
            None => std::future::pending().await,
        }
        self.writes_done.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

/// Atiende una conexión de la ventana (no cierra por inactividad) con `conn`, con `limit` de tope.
async fn serve_window(
    env: &Env,
    conn: &mut SlowReader,
    limit: Duration,
) -> Result<Closed, tokio::time::error::Elapsed> {
    let open = || Ok(());
    let ctx = Ctx {
        nonces: &env.nonces,
        approvals: &env.approvals,
        requests: &env.tx,
        shutdown: &env.shutdown,
        slot: &env.slot,
        voice: &env.voice,
        state: &env.state_rx,
        ui: &env.ui,
        meet: &env.meet,
        reload: &env.reload,
        open_window: &open,
    };
    tokio::time::timeout(limit, handle_connection(conn, client(), &ctx)).await
}

fn slow_reader(env: &Env, write_delay: Option<Duration>) -> (SlowReader, Arc<AtomicUsize>) {
    let mut hello = encode_line(&hello(env.issue(NonceRole::Window))).expect("codificar");
    hello.pop();
    let writes_done = Arc::new(AtomicUsize::new(0));
    let conn = SlowReader {
        hello: Some(hello),
        write_delay,
        ok_writes: 0,
        writes_done: Arc::clone(&writes_done),
    };
    (conn, writes_done)
}

#[test]
fn the_write_limit_is_ten_seconds() {
    assert_eq!(WRITE_LIMIT, Duration::from_secs(10));
}

/// Un cliente que deja de leer no retiene su instancia para siempre: pasado `WRITE_LIMIT` se cierra.
#[tokio::test(start_paused = true)]
async fn a_write_that_never_finishes_closes_the_connection_at_the_write_limit() {
    let env = Env::new();
    let (mut conn, writes_done) = slow_reader(&env, None);
    let started = tokio::time::Instant::now();
    let closed = serve_window(&env, &mut conn, WRITE_LIMIT + Duration::from_secs(5)).await;
    assert_eq!(
        closed.ok(),
        Some(Closed::Eof),
        "la conexión seguía colgada de una escritura"
    );
    let elapsed = started.elapsed();
    assert!(
        elapsed >= WRITE_LIMIT && elapsed < WRITE_LIMIT + Duration::from_secs(1),
        "cerró a los {elapsed:?}"
    );
    assert_eq!(writes_done.load(Ordering::SeqCst), 0);
}

/// Lo mismo con una escritura que sí acabaría, pero tarda más que el plazo.
#[tokio::test(start_paused = true)]
async fn a_write_slower_than_the_limit_closes_the_connection() {
    let env = Env::new();
    let (mut conn, writes_done) = slow_reader(&env, Some(WRITE_LIMIT + Duration::from_secs(2)));
    let closed = serve_window(&env, &mut conn, WRITE_LIMIT + Duration::from_secs(60)).await;
    assert_eq!(closed.ok(), Some(Closed::Eof));
    assert_eq!(writes_done.load(Ordering::SeqCst), 0, "se canceló a medias");
}

/// Un cliente lento pero dentro del plazo no se corta: la conexión sigue abierta (la ventana no cierra
/// por inactividad) y su escritura terminó.
#[tokio::test(start_paused = true)]
async fn a_slow_write_within_the_limit_does_not_close_the_connection() {
    let env = Env::new();
    let (mut conn, writes_done) = slow_reader(&env, Some(WRITE_LIMIT - Duration::from_secs(1)));
    let closed = serve_window(&env, &mut conn, Duration::from_secs(120)).await;
    assert!(
        closed.is_err(),
        "se cerró una conexión que iba al día: {closed:?}"
    );
    // La ventana recibe la Approval y, tras ella, el estado, el acento y la posición (ADR-64, RF-06.12).
    assert_eq!(writes_done.load(Ordering::SeqCst), 4);
}

/// El cierre por plazo deja UN `warn!` y nada del contenido (RF-08.3): sin el nonce ni el texto.
#[tokio::test(start_paused = true)]
async fn the_write_timeout_is_logged_as_a_warning_without_client_data() {
    let (log, _guard) = capture_log();
    let env = Env::new();
    let (mut conn, _) = slow_reader(&env, None);
    let nonce_hex: String = nth_nonce(1).iter().map(|b| format!("{b:02x}")).collect();
    let closed = serve_window(&env, &mut conn, WRITE_LIMIT + Duration::from_secs(5)).await;
    assert_eq!(closed.ok(), Some(Closed::Eof));
    let text = log.text();
    assert_eq!(text.matches("WARN").count(), 1, "el registro: {text}");
    assert!(
        !text.contains(&nonce_hex),
        "el registro lleva el nonce: {text}"
    );
}

// -- #84: pausa creciente de `connect` --

#[test]
fn the_backoff_starts_at_100_ms_doubles_and_stays_at_5_s() {
    assert_eq!(BACKOFF_MIN, Duration::from_millis(100));
    assert_eq!(BACKOFF_MAX, Duration::from_secs(5));
    // Sin fallos previos (o tras un éxito, que vuelve a ZERO) la primera pausa es la mínima.
    let mut pause = next_backoff(Duration::ZERO);
    let mut seen = vec![pause];
    for _ in 0..8 {
        pause = next_backoff(pause);
        seen.push(pause);
    }
    let ms: Vec<u128> = seen.iter().map(Duration::as_millis).collect();
    assert_eq!(ms, [100, 200, 400, 800, 1600, 3200, 5000, 5000, 5000]);
}

#[test]
fn the_backoff_never_exceeds_the_cap_even_from_a_huge_value() {
    assert_eq!(next_backoff(BACKOFF_MAX), BACKOFF_MAX);
    assert_eq!(next_backoff(Duration::from_secs(3600)), BACKOFF_MAX);
    assert_eq!(next_backoff(Duration::MAX), BACKOFF_MAX);
}

#[test]
fn only_the_first_failure_and_one_in_ten_are_logged() {
    assert!(should_log_failure(1), "el primer fallo siempre se registra");
    let logged: Vec<u32> = (1..=40).filter(|n| should_log_failure(*n)).collect();
    assert_eq!(logged, [1, 10, 20, 30, 40]);
}

#[test]
fn connect_failure_level_for_each_attempt_up_to_forty() {
    use tracing::Level;

    assert_eq!(CONNECT_FAIL_ERROR, 20);
    let (w, e) = (Some(Level::WARN), Some(Level::ERROR));
    let expected = [
        (1, w),
        (2, None),
        (9, None),
        (10, w),
        (11, None),
        (19, None),
        (20, e),
        (21, None),
        (29, None),
        (30, e),
        (39, None),
        (40, e),
    ];
    for (failures, level) in expected {
        assert_eq!(connect_failure_level(failures), level, "fallo {failures}");
    }
}

/// W1-T9 (#110): un motivo repetido escribe el 1.º y uno de cada diez, con cuántos se saltaron; los demás
/// motivos cuentan aparte, y aceptar a un cliente lo reinicia.
#[test]
fn repeated_rejections_are_throttled_per_reason_and_reset_on_accept() {
    let mut limiter = RejectLimiter::default();
    let a = Rejection::Nonce.as_str();
    let b = Rejection::Pid.as_str();
    let logged: Vec<(u32, Option<u32>)> = (1..=21)
        .filter_map(|n| limiter.hit(a).map(|omitted| (n, Some(omitted))))
        .collect();
    assert_eq!(logged, [(1, Some(0)), (10, Some(8)), (20, Some(9))]);
    assert_eq!(limiter.hit(b), Some(0), "otro motivo empieza su cuenta");
    limiter.reset();
    assert_eq!(limiter.hit(a), Some(0), "tras aceptar vuelve a escribir");
    assert_eq!(limiter.hit(a), None);
}

/// W1-T9 (#110) de punta a punta: doce conexiones rechazadas seguidas dejan dos `warn!` (la 1.ª y la
/// 10.ª, con `omitidos = 8`), y un cliente aceptado reinicia la cuenta. Sin nada del cliente.
#[tokio::test(start_paused = true)]
async fn a_rejection_loop_does_not_flood_the_log_and_an_accepted_client_resets_it() {
    let (log, _guard) = capture_log();
    let env = Env::new();
    for _ in 0..12 {
        let closed = env
            .run_as(client(), async |p| p.send(&hello([0xEE; 32])))
            .await;
        assert_eq!(closed, Closed::Rejected);
    }
    let text = log.text();
    let warns: Vec<&str> = text.lines().filter(|l| l.contains("WARN")).collect();
    assert_eq!(warns.len(), 2, "solo la 1.ª y la 10.ª:\n{text}");
    assert!(warns[0].contains("omitidos=0"), "{}", warns[0]);
    assert!(warns[1].contains("omitidos=8"), "{}", warns[1]);

    let nonce = env.issue(NonceRole::Window);
    env.run_as(client(), async |p| {
        p.send(&hello(nonce));
        p.close();
    })
    .await;
    log.0.lock().expect("candado").clear();
    let closed = env
        .run_as(client(), async |p| p.send(&hello([0xEE; 32])))
        .await;
    assert_eq!(closed, Closed::Rejected);
    assert!(
        log.text().contains("omitidos=0"),
        "tras aceptar escribe otra vez:\n{}",
        log.text()
    );
}

/// Las líneas `WARN` del registro capturado.
fn warns(log: &Log) -> Vec<String> {
    log.text()
        .lines()
        .filter(|l| l.contains("WARN"))
        .map(str::to_owned)
        .collect()
}

/// Una conexión cuya primera línea no se entiende (`Closed::Protocol`), con un marcador reconocible.
async fn protocol_close(env: &Env, junk: &[u8]) {
    let closed = env.run(async |p| p.send_raw(junk)).await;
    assert_eq!(closed, Closed::Protocol);
}

/// Una conexión con un *nonce* que no existe (`Rejection::Nonce`).
async fn nonce_rejection(env: &Env) {
    let closed = env
        .run_as(client(), async |p| p.send(&hello([0xEE; 32])))
        .await;
    assert_eq!(closed, Closed::Rejected);
}

/// W1-T9 (#110): los cierres por protocolo también se limitan (1.º y uno de cada diez) y el registro
/// no lleva ni un byte de lo que mandó el cliente.
#[tokio::test(start_paused = true)]
async fn a_protocol_loop_is_throttled_and_never_logs_what_the_client_sent() {
    let (log, _guard) = capture_log();
    let env = Env::new();
    let junk = b"MARCA-RARA-QZXJW-no-es-json-0xEE";
    for _ in 0..12 {
        protocol_close(&env, junk).await;
    }
    let lines = warns(&log);
    assert_eq!(lines.len(), 2, "solo la 1.ª y la 10.ª:\n{}", log.text());
    assert!(lines[0].contains("omitidos=0"), "{}", lines[0]);
    assert!(lines[1].contains("omitidos=8"), "{}", lines[1]);
    assert!(
        lines.iter().all(|l| l.contains(super::PROTOCOL_REASON)),
        "{lines:?}"
    );
    assert!(
        !log.text().contains("MARCA-RARA"),
        "el registro lleva lo que mandó el cliente:\n{}",
        log.text()
    );
}

/// W1-T9 (#110): cada motivo lleva su propia cuenta; el primero de cada uno escribe con `omitidos = 0`
/// aunque otro motivo ya acumule rechazos.
#[tokio::test(start_paused = true)]
async fn each_reason_logs_its_own_first_occurrence_with_zero_omitted() {
    let (log, _guard) = capture_log();
    let env = Env::new();
    for _ in 0..3 {
        nonce_rejection(&env).await;
    }
    protocol_close(&env, b"basura").await;
    protocol_close(&env, b"basura").await;
    let wrong_pid = env.issue_for(NonceRole::Window, PID + 1, BORN);
    let closed = env.run(async |p| p.send(&hello(wrong_pid))).await;
    assert_eq!(closed, Closed::Rejected);
    nonce_rejection(&env).await;

    let lines = warns(&log);
    assert_eq!(lines.len(), 3, "uno por motivo:\n{}", log.text());
    for (line, reason) in lines.iter().zip([
        Rejection::Nonce.as_str(),
        super::PROTOCOL_REASON,
        Rejection::Pid.as_str(),
    ]) {
        assert!(line.contains(reason), "{line}");
        assert!(line.contains("omitidos=0"), "{line}");
    }
}

/// W1-T9 (#110): atender `OpenWindow` (un cliente que no pasó por el *nonce*) no reinicia la cuenta de
/// rechazos: solo lo hace un cliente aceptado.
#[tokio::test(start_paused = true)]
async fn an_open_window_does_not_reset_the_rejection_count() {
    let (log, _guard) = capture_log();
    let env = Env::new();
    for _ in 0..2 {
        nonce_rejection(&env).await;
    }
    let closed = env.run(async |p| p.send(&Opening::OpenWindow)).await;
    assert_eq!(closed, Closed::Done);
    log.0.lock().expect("candado").clear();
    nonce_rejection(&env).await;
    assert!(
        warns(&log).is_empty(),
        "el 3.º rechazo no es múltiplo de diez y no debía escribir:\n{}",
        log.text()
    );
}

/// W1-T9 (#110): un *nonce* válido presentado por otro proceso (PID u hora de creación distintos) se
/// rechaza y no reinicia la cuenta de los demás rechazos.
#[tokio::test(start_paused = true)]
async fn a_failed_redeem_does_not_reset_the_rejection_count() {
    let (log, _guard) = capture_log();
    let env = Env::new();
    for _ in 0..2 {
        nonce_rejection(&env).await;
    }
    for (pid, born) in [(PID + 1, BORN), (PID, BORN + 1)] {
        let nonce = env.issue_for(NonceRole::Window, pid, born);
        let closed = env.run(async |p| p.send(&hello(nonce))).await;
        assert_eq!(closed, Closed::Rejected);
    }
    log.0.lock().expect("candado").clear();
    nonce_rejection(&env).await;
    assert!(
        warns(&log).is_empty(),
        "el 3.º rechazo por nonce no debía escribir:\n{}",
        log.text()
    );
}

#[test]
fn zero_failures_count_as_loggable_because_zero_is_a_multiple_of_ten() {
    assert!(should_log_failure(0));
}

// -- Meet por la tubería (W-12a, RF-06.5, RF-07.13) --

fn start_meet(id: u64, pid: u32) -> Call {
    call(id, CallKind::StartMeet { pid })
}

/// Meet solo desde la isla: ni la ventana ni la de `sudo`, y la rama no recibe ninguna orden.
#[tokio::test(start_paused = true)]
async fn only_the_island_may_start_or_stop_a_meeting() {
    for role in [NonceRole::Window, NonceRole::SudoWindow(id(5))] {
        let env = Env::new();
        let mut branch = env
            .meet_branch
            .lock()
            .expect("candado")
            .take()
            .expect("rama");
        let nonce = env.issue(role);
        env.run(async |peer| {
            peer.send(&hello(nonce));
            assert_eq!(peer.recv().await, no_approval());
            peer.send(&start_meet(1, 7));
            assert_refused(&peer.recv().await, 1);
            peer.send(&call(2, CallKind::StopMeet));
            assert_refused(&peer.recv().await, 2);
            peer.close();
        })
        .await;
        assert_eq!(branch.try_next_for_test(), None, "{role:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn the_island_starts_and_stops_with_the_chosen_pid_and_gets_the_branch_answer() {
    let env = Env::new();
    let mut branch = env
        .meet_branch
        .lock()
        .expect("candado")
        .take()
        .expect("rama");
    let nonce = env.issue(NonceRole::Island);
    let served = tokio::spawn(async move {
        let first = branch.answer_next_for_test(Err(meet::BAD_APP)).await;
        let second = branch.answer_next_for_test(Ok(())).await;
        let third = branch.answer_next_for_test(Ok(())).await;
        [first, second, third]
    });
    env.run(async |peer| {
        peer.send(&hello(nonce));
        assert_eq!(peer.recv().await, no_approval());
        peer.send(&start_meet(1, 7));
        assert_eq!(
            peer.recv().await,
            ServerMsg::Reply {
                id: 1,
                ok: false,
                error: Some(meet::BAD_APP.to_owned()),
            }
        );
        peer.send(&start_meet(2, 4242));
        assert_eq!(peer.recv().await, ok_reply(2));
        peer.send(&call(3, CallKind::StopMeet));
        assert_eq!(peer.recv().await, ok_reply(3));
        peer.close();
    })
    .await;
    assert_eq!(
        served.await.expect("rama"),
        [Seen::Start(Some(7)), Seen::Start(Some(4242)), Seen::Stop]
    );
}

/// La parada no se pierde si la isla se va justo después de pedirla.
#[tokio::test(start_paused = true)]
async fn a_stop_still_reaches_the_branch_if_the_island_disconnects_at_once() {
    let env = Env::new();
    let mut branch = env
        .meet_branch
        .lock()
        .expect("candado")
        .take()
        .expect("rama");
    let nonce = env.issue(NonceRole::Island);
    env.run(async |peer| {
        peer.send(&hello(nonce));
        assert_eq!(peer.recv().await, no_approval());
        peer.send(&call(1, CallKind::StopMeet));
        tokio::time::sleep(Duration::from_millis(10)).await;
        peer.close();
    })
    .await;
    assert_eq!(branch.try_next_for_test(), Some((Seen::Stop, true)));
}

#[tokio::test(start_paused = true)]
async fn with_the_meet_app_off_nothing_starts() {
    let mut env = Env::new();
    env.meet.off = true;
    let mut branch = env
        .meet_branch
        .lock()
        .expect("candado")
        .take()
        .expect("rama");
    let nonce = env.issue(NonceRole::Island);
    env.run(async |peer| {
        peer.send(&hello(nonce));
        assert_eq!(peer.recv().await, no_approval());
        assert_eq!(recv_meet(peer).await.state, "disabled");
        peer.send(&start_meet(1, 7));
        assert_eq!(
            peer.recv().await,
            ServerMsg::Reply {
                id: 1,
                ok: false,
                error: Some(meet::DISABLED.to_owned()),
            }
        );
        peer.close();
    })
    .await;
    assert_eq!(branch.try_next_for_test(), None);
}

/// El siguiente `Prop::Meet`, saltando lo demás.
async fn recv_meet(peer: &mut Peer) -> MeetProp {
    loop {
        if let ServerMsg::Prop(Prop::Meet(meet)) = peer.recv_raw().await {
            return meet;
        }
    }
}

#[tokio::test(start_paused = true)]
async fn the_island_gets_the_meeting_and_the_whole_system_notice_while_it_runs() {
    let env = Env::new();
    let branch = env
        .meet_branch
        .lock()
        .expect("candado")
        .take()
        .expect("rama");
    let nonce = env.issue(NonceRole::Island);
    env.run(async |peer| {
        peer.send(&hello(nonce));
        let off = MeetProp {
            state: "off".to_owned(),
            started_at: 0,
            pending: 0,
            notice: None,
        };
        assert_eq!(recv_meet(peer).await, off);
        // El aviso se emite antes de que la vista diga `recording`.
        env.whole_system.send_replace(true);
        branch.view_for_test().send_replace(MeetView {
            state: MeetState::Recording,
            started_at: 9,
            pending: 2,
        });
        assert_eq!(
            recv_meet(peer).await,
            MeetProp {
                state: "recording".to_owned(),
                started_at: 9,
                pending: 2,
                notice: Some(WHOLE_SYSTEM_TEXT.to_owned()),
            }
        );
        // Al terminar, sin aviso colgando.
        branch.view_for_test().send_replace(MeetView::default());
        assert_eq!(recv_meet(peer).await, off);
        peer.close();
    })
    .await;
}

/// `Prop::Meet` es solo de la isla.
#[tokio::test(start_paused = true)]
async fn the_window_and_the_sudo_window_never_get_the_meeting() {
    for role in [NonceRole::Window, NonceRole::SudoWindow(id(5))] {
        let env = Env::new();
        let branch = env
            .meet_branch
            .lock()
            .expect("candado")
            .take()
            .expect("rama");
        let nonce = env.issue(role);
        env.run(async |peer| {
            peer.send(&hello(nonce));
            assert_eq!(peer.recv_raw().await, no_approval());
            branch.view_for_test().send_replace(MeetView {
                state: MeetState::Recording,
                started_at: 9,
                pending: 0,
            });
            tokio::time::sleep(Duration::from_millis(50)).await;
            peer.send(&call(1, CallKind::StopMeet));
            loop {
                match peer.recv_raw().await {
                    ServerMsg::Prop(Prop::Meet(_)) => panic!("{role:?} recibió Meet"),
                    ServerMsg::Reply { id: 1, .. } => break,
                    _ => {}
                }
            }
            peer.close();
        })
        .await;
    }
}

// -- #84 (D1-T5): un intento de `connect`, el apagado y los motivos del rechazo --

async fn attempt(
    connect: io::Result<()>,
    disconnect_ok: bool,
    shutdown: &CancellationToken,
    failures: &mut u32,
    pause: &mut Duration,
) -> Accept {
    accept_client(
        async move { connect },
        move || {
            if disconnect_ok {
                Ok(())
            } else {
                Err(io::Error::other("no desconecta"))
            }
        },
        shutdown,
        failures,
        pause,
    )
    .await
}

fn failed_connect() -> io::Result<()> {
    Err(io::Error::other("fallo de prueba"))
}

#[tokio::test(start_paused = true)]
async fn failed_connects_back_off_and_a_success_resets_failures_and_pause() {
    let (log, _guard) = capture_log();
    let shutdown = CancellationToken::new();
    let (mut failures, mut pause) = (0u32, Duration::ZERO);
    let started = tokio::time::Instant::now();
    for (n, ms) in [(1, 100), (2, 200), (3, 400)] {
        let next = attempt(failed_connect(), true, &shutdown, &mut failures, &mut pause).await;
        assert_eq!(next, Accept::Retry);
        assert_eq!((failures, pause), (n, Duration::from_millis(ms)));
    }
    assert_eq!(started.elapsed(), Duration::from_millis(700));
    assert!(!log.text().contains("se recuperó"), "{}", log.text());
    let next = attempt(Ok(()), true, &shutdown, &mut failures, &mut pause).await;
    assert_eq!(next, Accept::Client);
    assert_eq!((failures, pause), (0, Duration::ZERO));
    // Al recuperarse queda constancia de cuántos fallos hubo.
    let text = log.text();
    assert!(text.contains("se recuperó"), "{text}");
    assert!(text.contains("failures=3"), "{text}");
    // Sin fallos previos, un éxito no escribe nada.
    log.0.lock().expect("candado").clear();
    attempt(Ok(()), true, &shutdown, &mut failures, &mut pause).await;
    assert!(!log.text().contains("se recuperó"), "{}", log.text());
}

#[tokio::test(start_paused = true)]
async fn a_failed_connect_is_logged_as_warn_error_or_not_at_all_by_its_number() {
    // (fallos antes del intento, nivel esperado del intento siguiente)
    let cases = [
        (0, Some("WARN")),
        (1, None),
        (8, None),
        (9, Some("WARN")),
        (18, None),
        (19, Some("ERROR")),
        (20, None),
        (29, Some("ERROR")),
    ];
    for (before, level) in cases {
        let (log, _guard) = capture_log();
        let shutdown = CancellationToken::new();
        let (mut failures, mut pause) = (before, Duration::ZERO);
        let next = attempt(failed_connect(), true, &shutdown, &mut failures, &mut pause).await;
        assert_eq!(next, Accept::Retry, "tras {before}");
        assert_eq!(failures, before + 1);
        let text = log.text();
        for name in ["WARN", "ERROR"] {
            assert_eq!(
                text.contains(name),
                level == Some(name),
                "fallo {}: {text}",
                before + 1
            );
        }
    }
}

#[tokio::test(start_paused = true)]
async fn an_instance_that_cannot_be_disconnected_is_lost_and_logged() {
    let (log, _guard) = capture_log();
    let shutdown = CancellationToken::new();
    let (mut failures, mut pause) = (0u32, Duration::ZERO);
    let next = attempt(
        failed_connect(),
        false,
        &shutdown,
        &mut failures,
        &mut pause,
    )
    .await;
    assert_eq!(next, Accept::Stop);
    let text = log.text();
    assert!(
        text.contains("ERROR") && text.contains("se pierde"),
        "{text}"
    );
}

#[tokio::test(start_paused = true)]
async fn the_shutdown_stops_a_waiting_connect_and_a_pause() {
    let (mut failures, mut pause) = (0u32, Duration::ZERO);
    // Durante `connect`.
    let shutdown = CancellationToken::new();
    shutdown.cancel();
    let next = accept_client(
        std::future::pending::<io::Result<()>>(),
        || Ok(()),
        &shutdown,
        &mut failures,
        &mut pause,
    )
    .await;
    assert_eq!(next, Accept::Stop);
    assert_eq!(failures, 0);
    // Durante la pausa creciente: no espera a que acabe.
    let shutdown = CancellationToken::new();
    let started = tokio::time::Instant::now();
    let (next, ()) = tokio::join!(
        attempt(failed_connect(), true, &shutdown, &mut failures, &mut pause),
        async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            shutdown.cancel();
        }
    );
    assert_eq!(next, Accept::Stop);
    assert_eq!(started.elapsed(), Duration::from_millis(50));
}

#[tokio::test(start_paused = true)]
async fn drain_waits_for_the_instances_that_end_and_aborts_the_ones_that_do_not() {
    let (log, _guard) = capture_log();
    let mut set = JoinSet::new();
    set.spawn(tokio::time::sleep(Duration::from_secs(1)));
    let started = tokio::time::Instant::now();
    drain_instances(&mut set).await;
    assert!(set.is_empty());
    assert_eq!(started.elapsed(), Duration::from_secs(1));
    assert!(!log.text().contains("WARN"), "{}", log.text());

    set.spawn(std::future::pending::<()>());
    let started = tokio::time::Instant::now();
    drain_instances(&mut set).await;
    assert_eq!(started.elapsed(), Duration::from_secs(2));
    let aborted = set
        .join_next()
        .await
        .expect("la tarea abortada sigue en el conjunto");
    assert!(aborted.expect_err("abortada").is_cancelled());
    assert!(
        log.text().contains("no terminaron a tiempo"),
        "{}",
        log.text()
    );
}

#[tokio::test(start_paused = true)]
async fn drain_logs_an_instance_that_panicked() {
    let (log, _guard) = capture_log();
    let mut set = JoinSet::new();
    set.spawn(async { panic!("fallo de prueba de una instancia") });
    drain_instances(&mut set).await;
    assert!(set.is_empty());
    let text = log.text();
    assert!(
        text.contains("ERROR") && text.contains("instancia al apagar"),
        "{text}"
    );
}

/// El `select!` tiene `biased`: el apagado gana a una instancia que ya acabó (o a un conjunto vacío),
/// así que no se da por perdidas todas las instancias cuando es un cierre normal. Sin `biased`,
/// la elección es aleatoria: 32 vueltas lo delatan.
#[tokio::test]
async fn the_shutdown_wins_over_an_instance_that_already_ended() {
    for _ in 0..32 {
        let shutdown = CancellationToken::new();
        shutdown.cancel();
        let mut set = JoinSet::new();
        set.spawn(async {});
        tokio::task::yield_now().await;
        assert!(supervise_instances(set, &shutdown).await.is_ok());
        assert!(supervise_instances(JoinSet::new(), &shutdown).await.is_ok());
    }
}

#[tokio::test]
async fn without_a_shutdown_it_fails_when_no_instance_is_left() {
    let (log, _guard) = capture_log();
    let mut set = JoinSet::new();
    set.spawn(async { panic!("fallo de prueba de una instancia") });
    let ended = supervise_instances(set, &CancellationToken::new()).await;
    assert!(ended.is_err());
    assert!(log.text().contains("terminó con pánico"), "{}", log.text());
}

/// #84, D1-T11 (decisión del mantenedor): cortar al cliente que no lee ANULA la aprobación pendiente
/// en ese momento, sin esperar a los 120 s: lo que pedía no se ejecuta y queda `cancelada`.
#[tokio::test(start_paused = true)]
async fn cutting_a_slow_client_voids_the_pending_approval_at_once() {
    let env = Env::new();
    let (task, view) = env.pend().await;
    let (mut conn, _) = slow_reader(&env, None);
    let started = tokio::time::Instant::now();
    let closed = serve_window(&env, &mut conn, WRITE_LIMIT + Duration::from_secs(5)).await;
    assert_eq!(closed.ok(), Some(Closed::Eof));
    // Resuelta ya, sin avanzar el reloj hasta la caducidad.
    tokio::task::yield_now().await;
    assert!(task.is_finished(), "la aprobación seguía pendiente");
    assert_eq!(task.await.expect("la tarea"), Decision::Cancelled);
    assert!(started.elapsed() < Duration::from_secs(120));
    assert!(env.approvals.watch().borrow().is_none());
    assert!(
        !env.approvals.answer(view.id, ApprovedBy::Window, true),
        "anulada: ya no es aprobable"
    );
}

/// Tras anularla, una ventana recién abierta no recibe la tarjeta y no puede contestarla con la id
/// vieja, ni aprobando ni rechazando.
#[tokio::test(start_paused = true)]
async fn after_voiding_a_cut_clients_approval_a_new_window_does_not_get_it() {
    for approving in [true, false] {
        let env = Env::new();
        let (task, view) = env.pend().await;
        let (mut conn, _) = slow_reader(&env, None);
        let closed = serve_window(&env, &mut conn, WRITE_LIMIT + Duration::from_secs(5)).await;
        assert_eq!(closed.ok(), Some(Closed::Eof));
        assert_eq!(task.await.expect("la tarea"), Decision::Cancelled);

        let nonce = env.issue(NonceRole::Window);
        let closed = env
            .run(async |peer| {
                peer.send(&hello(nonce));
                assert_eq!(peer.recv().await, no_approval());
                if approving {
                    peer.send(&approve(1, view.id.get(), digest_of(&view)));
                } else {
                    peer.send(&call(
                        1,
                        CallKind::Reject {
                            approval: view.id.get(),
                        },
                    ));
                }
                let reply = loop {
                    let msg = peer.recv().await;
                    if matches!(msg, ServerMsg::Reply { .. }) {
                        break msg;
                    }
                };
                assert_eq!(
                    reply,
                    ServerMsg::Reply {
                        id: 1,
                        ok: false,
                        error: Some("no está pendiente".to_owned()),
                    },
                    "aprobando={approving}"
                );
                peer.close();
            })
            .await;
        assert_eq!(closed, Closed::Eof);
    }
}

/// El corte por CUALQUIER envío (aquí el del estado, no el de la tarjeta) anula la aprobación que
/// esa conexión había visto.
#[tokio::test(start_paused = true)]
async fn cutting_a_client_on_a_non_approval_send_also_voids_what_it_had_seen() {
    let env = Env::new();
    let (task, _view) = env.pend().await;
    let (mut conn, writes_done) = slow_reader(&env, None);
    // Lee la tarjeta, el estado, el acento y la posición (4 envíos) y se cuelga en el siguiente.
    conn.ok_writes = 4;
    let driver = async {
        while writes_done.load(Ordering::SeqCst) < 4 {
            tokio::task::yield_now().await;
        }
        env.set_state(TurnState::Thinking, VoiceState::Idle);
    };
    let (closed, ()) = tokio::join!(
        serve_window(&env, &mut conn, WRITE_LIMIT + Duration::from_secs(5)),
        driver
    );
    assert_eq!(closed.ok(), Some(Closed::Eof));
    tokio::task::yield_now().await;
    assert!(task.is_finished(), "la aprobación seguía pendiente");
    assert_eq!(task.await.expect("la tarea"), Decision::Cancelled);
}

/// Un cliente que nunca vio una tarjeta no anula nada al cortarlo: la que aparece después sigue
/// pendiente para otra ventana.
#[tokio::test(start_paused = true)]
async fn cutting_a_client_that_never_saw_a_card_voids_nothing() {
    let env = Env::new();
    let (mut conn, _) = slow_reader(&env, None);
    let closed = serve_window(&env, &mut conn, WRITE_LIMIT + Duration::from_secs(5)).await;
    assert_eq!(closed.ok(), Some(Closed::Eof));
    // La aprobación llega después del corte.
    let (task, _view) = env.pend().await;
    env.assert_pending(&task).await;
}

/// Se anula para TODOS (decisión del mantenedor): aunque otra ventana también la viera, el corte del
/// cliente lento la quita; la otra ve `None` y la acción no se ejecuta.
#[tokio::test(start_paused = true)]
async fn the_void_after_a_cut_is_for_everyone_not_only_for_the_slow_client() {
    let env = Env::new();
    let (task, _view) = env.pend().await;
    let (mut slow, _) = slow_reader(&env, None);
    let nonce = env.issue(NonceRole::Window);
    let other = env.run(async |peer| {
        peer.send(&hello(nonce));
        // La ve, y después, cuando se corta al lento, la ve retirada.
        let first = peer.recv().await;
        assert!(
            matches!(first, ServerMsg::Prop(Prop::Approval(Some(_)))),
            "{first:?}"
        );
        loop {
            if peer.recv().await == no_approval() {
                break;
            }
        }
        peer.close();
    });
    let cut = serve_window(&env, &mut slow, WRITE_LIMIT + Duration::from_secs(5));
    let (closed, cut) = tokio::join!(other, cut);
    assert_eq!(closed, Closed::Eof);
    assert_eq!(cut.ok(), Some(Closed::Eof));
    assert_eq!(task.await.expect("la tarea"), Decision::Cancelled);
}

#[test]
fn redeeming_says_why_it_failed_and_burns_the_nonce() {
    let mut table = counter_rng();
    let nonce = table.issue(NonceRole::Window, PID, BORN).expect("emitir");
    assert_eq!(
        table.redeem_checked(&[0xEE; 32], PID, BORN),
        Err(Rejection::Nonce)
    );
    assert_eq!(
        table.redeem_checked(&nonce, PID + 1, BORN),
        Err(Rejection::Pid)
    );
    assert_eq!(
        table.redeem_checked(&nonce, PID, BORN),
        Err(Rejection::Nonce),
        "quemado"
    );
    let nonce = table.issue(NonceRole::Island, PID, BORN).expect("emitir");
    assert_eq!(
        table.redeem_checked(&nonce, PID, BORN + 1),
        Err(Rejection::CreationTime)
    );
    let nonce = table.issue(NonceRole::Island, PID, BORN).expect("emitir");
    assert_eq!(
        table.redeem_checked(&nonce, PID, BORN),
        Ok(NonceRole::Island)
    );
}

/// RF-08.3, #84: cada causa de rechazo deja UN `warn!` con su motivo fijo, distinto del de las demás, y
/// sin nada del cliente (ni PID, ni hora de creación, ni nonce).
#[tokio::test(start_paused = true)]
async fn each_rejection_logs_its_own_fixed_reason_without_client_data() {
    const OTHER_PID: u32 = 8_765_432;
    const OTHER_BORN: u64 = 133_987_654_321_098_765;
    let all = [
        Rejection::Exe,
        Rejection::Nonce,
        Rejection::Pid,
        Rejection::CreationTime,
    ];
    let reasons: Vec<&str> = all.iter().map(|r| r.as_str()).collect();
    for (i, cause) in all.iter().enumerate() {
        let (log, _guard) = capture_log();
        let env = Env::new();
        let nonce = env.issue(NonceRole::Window);
        let (info, sent) = match cause {
            Rejection::Exe => (ClientInfo::Unverified { pid: None }, nonce),
            Rejection::Nonce => (client(), [0xEE; 32]),
            Rejection::Pid => (
                ClientInfo::Verified {
                    pid: OTHER_PID,
                    creation_time: BORN,
                },
                nonce,
            ),
            Rejection::CreationTime => (
                ClientInfo::Verified {
                    pid: PID,
                    creation_time: OTHER_BORN,
                },
                nonce,
            ),
            Rejection::Class => continue,
        };
        let closed = env.run_as(info, async |p| p.send(&hello(sent))).await;
        assert_eq!(closed, Closed::Rejected, "{cause:?}");
        // El `warn!` del rechazo no lleva el PID; la línea `info!` del cierre sí (#148), por eso aquí
        // se mira solo el `WARN`.
        let text = warns(&log).join("\n");
        for (j, reason) in reasons.iter().enumerate() {
            assert_eq!(
                text.matches(reason).count(),
                usize::from(i == j),
                "{cause:?} / {reason}: {text}"
            );
        }
        let hex = |bytes: &[u8; 32]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
        for secret in [
            hex(&nonce),
            hex(&sent),
            OTHER_PID.to_string(),
            OTHER_BORN.to_string(),
            BORN.to_string(),
        ] {
            assert!(
                !text.contains(&secret) && !log.text().contains(&hex(&nonce)),
                "{cause:?} registra {secret}: {text}"
            );
        }
    }
}

/// Una conexión de un cliente sin verificar (`Rejection::Exe`: salió antes de comprobarlo o no es la
/// interfaz), con una línea cualquiera.
async fn unverified_rejection(env: &Env) {
    let closed = env
        .run_as(ClientInfo::Unverified { pid: None }, async |p| {
            p.send(&hello([0xEE; 32]));
        })
        .await;
    assert_eq!(closed, Closed::Rejected);
}

/// #148 (H3): un cliente sin verificar no se esconde en la cuenta de «1.º y uno de cada diez»: separados
/// por más de un segundo, cada rechazo deja su `warn!` con el motivo; en el mismo instante, solo el
/// primero (con los saltados en el siguiente), para no inundar el registro.
#[tokio::test(start_paused = true)]
async fn each_unverified_client_leaves_a_warn_line_but_a_flood_is_throttled_by_time() {
    let (log, _guard) = capture_log();
    let env = Env::new();
    let reason = Rejection::Exe.as_str();
    for _ in 0..4 {
        unverified_rejection(&env).await;
        tokio::time::sleep(Duration::from_millis(1_100)).await;
    }
    let lines = warns(&log);
    assert_eq!(
        lines.len(),
        4,
        "cada rechazo separado debía dejar su línea:\n{}",
        log.text()
    );
    assert!(lines.iter().all(|l| l.contains(reason)), "{lines:?}");

    log.0.lock().expect("candado").clear();
    for _ in 0..30 {
        unverified_rejection(&env).await;
    }
    assert_eq!(warns(&log).len(), 1, "una ráfaga escribe una sola línea");
    tokio::time::sleep(Duration::from_millis(1_100)).await;
    unverified_rejection(&env).await;
    let lines = warns(&log);
    assert_eq!(lines.len(), 2, "{}", log.text());
    assert!(
        lines[1].contains("omitidos=29"),
        "dice cuántos saltó: {}",
        lines[1]
    );
}
