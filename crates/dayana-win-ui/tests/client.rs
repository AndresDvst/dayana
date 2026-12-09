#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

//! W-06b (tanda C, #34), RF-05, RNF-04, ADR-65: el cliente de la tubería, sin Windows. Corre en Linux con
//! un [`Transport`] doble; las dos partes comparten los tipos de `dayana_common::pipe`, y eso fija el
//! formato del cable (D2).
//!
//! CONTRATO (todo `pub` en `dayana_win_ui`, módulo `client`, reexportado en la raíz):
//! - `read_nonce<R: Read + Send + 'static>(reader: R, within: Duration) -> Result<Nonce, LinkError>`:
//!   32 bytes y EOF; todo lo demás, `NonceUnavailable`.
//! - `retry_busy(open, pause, budget, step) -> Result<T, LinkError>`: reintenta SOLO ante
//!   `raw_os_error() == Some(231)`; pasado el plazo, `Busy`; otro error, `Closed` sin reintentar.
//! - `trait Transport { server_pid(&self) -> io::Result<u32>; write_line(&mut self, &[u8]) ->
//!   io::Result<()>; read_line(&mut self, Option<Duration>) -> io::Result<Option<Vec<u8>>> }`.
//! - `trait Opener { type Transport: Transport + 'static; fn open(&self) -> io::Result<Self::Transport> }`.
//! - `PipeConnector::new(opener).with_busy_budget(d)`, que es un `Connector`.
//! - `LinkError::{ServerMismatch, Closed, Busy, Protocol, NonceUnavailable, Timeout}` (sin datos).
//! - `Link::{approve, reject, send_text}` devuelven el `id` de la llamada; `Event::{Approval(Option<_>),
//!   Message { role, text }, Reply { id, ok, error }}`.

use std::collections::VecDeque;
use std::io::{self, Cursor, Read};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use dayana_common::dbus_api::{ApprovalWire, KIND_NORMAL};
use dayana_common::pipe::{
    Call, CallKind, MAX_LINE, MeetProp, Opening, Prop, Role, ServerMsg, encode_line, parse_call,
    parse_opening,
};
use dayana_common::ui_text::shown_digest;
use dayana_common::ui_views::{RESTARTED_NOTE, RESTARTING_NOTE};
use dayana_win_ui::{
    ApprovalView, BUSY_BUDGET, Connector, ERROR_PIPE_BUSY, Event, FIRST_PROP_TIMEOUT, Launch, Link,
    LinkError, MessageRole, NONCE_TIMEOUT, Nonce, Opener, PipeConnector, RECONNECT_BUDGET,
    RECONNECT_STEP, REPLY_TIMEOUT, Reconnect, SHELL_OP_TIMEOUT, Transport, perform, read_nonce,
    read_op, reconnect, retry_busy,
};

const SERVER_PID: u32 = 4242;
const NONCE: [u8; 32] = [
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25,
    26, 27, 28, 29, 30, 31,
];
const NONCE_HEX: &str = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

// ---- el *nonce* heredado (D8) ----

/// Lee de a un byte y alterna con `Interrupted`: lo que puede hacer un *handle* real.
struct Trickle {
    data: Vec<u8>,
    at: usize,
    interrupt_next: bool,
}

impl Read for Trickle {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.interrupt_next = !self.interrupt_next;
        if self.interrupt_next {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let (Some(slot), Some(byte)) = (buf.first_mut(), self.data.get(self.at)) else {
            return Ok(0);
        };
        *slot = *byte;
        self.at += 1;
        Ok(1)
    }
}

/// Da 10 bytes y falla a medias.
struct BreaksHalfway(bool);

impl Read for BreaksHalfway {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.0 {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        self.0 = true;
        let n = buf.len().min(10);
        buf[..n].fill(0xEE);
        Ok(n)
    }
}

/// No devuelve nunca: el demonio ni escribe ni cierra.
struct Never;

impl Read for Never {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        loop {
            std::thread::park();
        }
    }
}

#[test]
fn the_documented_deadlines_are_five_seconds_and_pipe_busy_is_231() {
    assert_eq!(NONCE_TIMEOUT, Duration::from_secs(5));
    assert_eq!(FIRST_PROP_TIMEOUT, Duration::from_secs(5));
    assert_eq!(BUSY_BUDGET, Duration::from_secs(5));
    assert_eq!(ERROR_PIPE_BUSY, 231);
}

#[test]
fn exactly_32_bytes_then_the_end_is_the_nonce() {
    let nonce = read_nonce(Cursor::new(NONCE.to_vec()), NONCE_TIMEOUT).expect("32 bytes y EOF");
    assert_eq!(nonce.as_bytes(), &NONCE);
    // También llegando de a un byte y con interrupciones.
    let slow = Trickle {
        data: NONCE.to_vec(),
        at: 0,
        interrupt_next: false,
    };
    let nonce = read_nonce(slow, NONCE_TIMEOUT).expect("de a un byte");
    assert_eq!(nonce.as_bytes(), &NONCE);
}

#[test]
fn anything_but_exactly_32_bytes_is_no_nonce_and_the_error_carries_nothing() {
    for len in [0usize, 1, 31, 33, 64, 4096] {
        let err = read_nonce(Cursor::new(vec![0xEE; len]), NONCE_TIMEOUT)
            .expect_err("no son 32 bytes exactos");
        assert_eq!(err, LinkError::NonceUnavailable, "{len} bytes");
        // Sin datos: ni el nonce ni lo leído pueden salir en un mensaje.
        assert_eq!(format!("{err:?}"), "NonceUnavailable");
    }
    let err = read_nonce(BreaksHalfway(false), NONCE_TIMEOUT).expect_err("error a medias");
    assert_eq!(err, LinkError::NonceUnavailable);
}

#[test]
fn a_reader_that_never_returns_fails_by_the_deadline() {
    let started = Instant::now();
    let err = read_nonce(Never, Duration::from_millis(50)).expect_err("sin respuesta");
    assert_eq!(err, LinkError::Timeout, "el plazo no es «sin nonce»");
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "el plazo no se aplicó: {:?}",
        started.elapsed()
    );
}

#[test]
fn a_nonce_never_shows_in_debug() {
    let nonce = read_nonce(Cursor::new(NONCE.to_vec()), NONCE_TIMEOUT).expect("32 bytes");
    let shown = format!("{nonce:?}");
    assert_eq!(shown, "Nonce(..)");
}

// ---- la orden de un solo uso (`--shell-op`, W-08a) ----

#[test]
fn the_op_is_read_from_one_line_and_round_trips() {
    use dayana_common::shell_op::ShellOp;

    let op = ShellOp::Trash {
        path: r"C:\Users\u\a.txt".to_owned(),
    };
    let line = op.to_line().expect("codificar");
    assert_eq!(
        read_op(Cursor::new(line.into_bytes()), SHELL_OP_TIMEOUT).expect("leer"),
        op
    );

    let op = ShellOp::Open {
        target: "https://example.com".to_owned(),
    };
    let line = op.to_line().expect("codificar");
    assert_eq!(
        read_op(Cursor::new(line.into_bytes()), SHELL_OP_TIMEOUT).expect("leer"),
        op
    );
}

#[test]
fn a_reader_that_never_delivers_an_op_times_out() {
    let started = Instant::now();
    let err = read_op(Never, Duration::from_millis(50)).expect_err("sin respuesta");
    assert_eq!(err.kind(), io::ErrorKind::TimedOut);
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "el plazo no se aplicó: {:?}",
        started.elapsed()
    );
}

#[test]
fn a_bad_op_line_is_invalid_data() {
    // Sin salto, vacío, dos líneas o basura: `InvalidData`, y el error no repite lo recibido.
    for bad in [
        &b"{\"op\":\"trash\",\"path\":\"x\"}"[..],
        b"\n",
        b"x\n",
        b"{}\n",
    ] {
        let err =
            read_op(Cursor::new(bad.to_vec()), SHELL_OP_TIMEOUT).expect_err("no es una orden");
        assert_eq!(err.kind(), io::ErrorKind::InvalidData, "{bad:?}");
    }
}

// ---- reintento ante ERROR_PIPE_BUSY ----

fn busy() -> io::Error {
    io::Error::from_raw_os_error(ERROR_PIPE_BUSY)
}

#[test]
fn pipe_busy_forever_is_busy_after_the_whole_budget_and_never_more() {
    let (budget, step) = (Duration::from_millis(100), Duration::from_millis(20));
    let (mut opens, mut paused) = (0usize, Duration::ZERO);
    let got: Result<(), LinkError> = retry_busy(
        || {
            opens += 1;
            Err(busy())
        },
        |d| paused += d,
        budget,
        step,
    );
    assert_eq!(got, Err(LinkError::Busy));
    assert!(paused <= budget, "esperó {paused:?}, más que {budget:?}");
    assert!(
        paused + step > budget,
        "se rindió con tiempo de sobra: {paused:?}"
    );
    assert!(opens >= 2, "debía reintentar: {opens}");
}

#[test]
fn a_zero_budget_tries_once_and_does_not_wait() {
    let (mut opens, mut pauses) = (0usize, 0usize);
    let got: Result<(), LinkError> = retry_busy(
        || {
            opens += 1;
            Err(busy())
        },
        |_| pauses += 1,
        Duration::ZERO,
        Duration::from_millis(20),
    );
    assert_eq!((got, opens, pauses), (Err(LinkError::Busy), 1, 0));
}

#[test]
fn busy_a_few_times_and_then_open_is_open() {
    let mut opens = 0u32;
    let mut pauses = Vec::new();
    let step = Duration::from_millis(20);
    let got = retry_busy(
        || {
            opens += 1;
            if opens <= 3 { Err(busy()) } else { Ok(opens) }
        },
        |d| pauses.push(d),
        Duration::from_secs(5),
        step,
    );
    assert_eq!(got, Ok(4));
    assert_eq!(pauses, [step; 3]);
}

#[test]
fn any_other_error_is_not_retried() {
    for kind in [
        io::ErrorKind::PermissionDenied,
        io::ErrorKind::NotFound,
        io::ErrorKind::Other,
    ] {
        let (mut opens, mut pauses) = (0usize, 0usize);
        let got: Result<(), LinkError> = retry_busy(
            || {
                opens += 1;
                Err(io::Error::from(kind))
            },
            |_| pauses += 1,
            Duration::from_secs(5),
            Duration::from_millis(20),
        );
        assert_eq!(
            (got, opens, pauses),
            (Err(LinkError::Closed), 1, 0),
            "{kind:?}"
        );
    }
    // Un código de Windows que no es 231 tampoco.
    let mut opens = 0usize;
    let got: Result<(), LinkError> = retry_busy(
        || {
            opens += 1;
            Err(io::Error::from_raw_os_error(2))
        },
        |_| {},
        Duration::from_secs(5),
        Duration::from_millis(20),
    );
    assert_eq!((got, opens), (Err(LinkError::Closed), 1));
}

// ---- el conector, con un transporte doble ----

#[derive(Debug, Clone, PartialEq, Eq)]
enum Op {
    ServerPid,
    AllowForeground,
    Write(Vec<u8>),
    Read(Option<Duration>),
}

type Ops = Arc<Mutex<Vec<Op>>>;
/// Lo que el servidor «dice» en una lectura: una línea, el cierre o un fallo.
type Scripted = io::Result<Option<Vec<u8>>>;
type Incoming = Arc<Mutex<VecDeque<Scripted>>>;

struct Fake {
    ops: Ops,
    pid: Option<u32>,
    incoming: Incoming,
    allow_fails: bool,
    closes: Arc<AtomicUsize>,
}

impl Transport for Fake {
    fn server_pid(&self) -> io::Result<u32> {
        lock(&self.ops).push(Op::ServerPid);
        self.pid.ok_or_else(|| io::Error::other("sin PID"))
    }

    fn allow_foreground(&self) -> io::Result<()> {
        lock(&self.ops).push(Op::AllowForeground);
        if self.allow_fails {
            return Err(io::Error::other("primer plano denegado"));
        }
        Ok(())
    }

    fn write_line(&mut self, line: &[u8]) -> io::Result<()> {
        lock(&self.ops).push(Op::Write(line.to_vec()));
        Ok(())
    }

    fn try_clone(&self) -> Option<Self> {
        None
    }

    fn close(&self) {
        self.closes.fetch_add(1, Ordering::SeqCst);
    }

    fn read_line(&mut self, timeout: Option<Duration>) -> io::Result<Option<Vec<u8>>> {
        lock(&self.ops).push(Op::Read(timeout));
        // Sin nada más que decir, el servidor cierra.
        lock(&self.incoming).pop_front().unwrap_or(Ok(None))
    }
}

struct FakeOpener {
    results: Mutex<VecDeque<io::Result<Fake>>>,
    opens: Arc<AtomicUsize>,
}

impl Opener for FakeOpener {
    type Transport = Fake;

    fn open(&self) -> io::Result<Fake> {
        self.opens.fetch_add(1, Ordering::SeqCst);
        lock(&self.results)
            .pop_front()
            .unwrap_or_else(|| Err(io::Error::other("el doble no tiene más intentos")))
    }
}

/// El escenario: lo que el cliente hizo (`ops`), lo que el «servidor» dirá (`incoming`) y cuántas veces
/// se abrió.
struct Rig {
    ops: Ops,
    incoming: Incoming,
    opens: Arc<AtomicUsize>,
    closes: Arc<AtomicUsize>,
    connector: PipeConnector<FakeOpener>,
}

/// `attempts`: lo que devuelve cada apertura; `Ok(())` es «el transporte de este escenario».
fn rig_with(pid: Option<u32>, attempts: Vec<Result<(), io::Error>>) -> Rig {
    rig_with_allow(pid, attempts, false)
}

/// Igual que [`rig_with`] pero el transporte puede negar el permiso de primer plano.
fn rig_with_allow(
    pid: Option<u32>,
    attempts: Vec<Result<(), io::Error>>,
    allow_fails: bool,
) -> Rig {
    let ops: Ops = Arc::default();
    let incoming: Incoming = Arc::default();
    let opens = Arc::new(AtomicUsize::new(0));
    let closes = Arc::new(AtomicUsize::new(0));
    let results = attempts
        .into_iter()
        .map(|a| {
            a.map(|()| Fake {
                ops: Arc::clone(&ops),
                pid,
                incoming: Arc::clone(&incoming),
                allow_fails,
                closes: Arc::clone(&closes),
            })
        })
        .collect();
    let opener = FakeOpener {
        results: Mutex::new(results),
        opens: Arc::clone(&opens),
    };
    Rig {
        ops,
        incoming,
        opens,
        closes,
        connector: PipeConnector::new(opener).with_busy_budget(Duration::from_millis(80)),
    }
}

fn rig(pid: u32) -> Rig {
    rig_with(Some(pid), vec![Ok(())])
}

/// Como [`rig`], con otro plazo para el `Reply` de las llamadas.
fn rig_reply_timeout(pid: u32, timeout: Duration) -> Rig {
    let rig = rig(pid);
    Rig {
        connector: rig.connector.with_reply_timeout(timeout),
        ..rig
    }
}

impl Rig {
    fn say(&self, msg: &ServerMsg) {
        let mut line = encode_line(msg).expect("codificar");
        line.pop();
        lock(&self.incoming).push_back(Ok(Some(line)));
    }

    fn say_raw(&self, line: Vec<u8>) {
        lock(&self.incoming).push_back(Ok(Some(line)));
    }

    fn fail_with(&self, e: io::Error) {
        lock(&self.incoming).push_back(Err(e));
    }

    fn ops(&self) -> Vec<Op> {
        lock(&self.ops).clone()
    }

    fn writes(&self) -> Vec<Vec<u8>> {
        self.ops()
            .into_iter()
            .filter_map(|op| match op {
                Op::Write(line) => Some(line),
                _ => None,
            })
            .collect()
    }

    /// Saluda y deja el enlace listo, con la primera `Prop` ya dicha. Falla si la conexión falla.
    fn connected(&self) -> Box<dyn Link> {
        self.say(&ServerMsg::Prop(Prop::Approval(None)));
        match self.connector.connect(&launch(SERVER_PID)) {
            Ok(link) => link,
            Err(e) => panic!("la conexión debía salir: {e:?}"),
        }
    }
}

fn launch(server_pid: u32) -> Launch {
    Launch {
        nonce: Nonce::new(NONCE),
        server_pid,
    }
}

/// La línea de una escritura del cliente, sin el `\n` (que tiene que ser uno y el último).
fn body(line: &[u8]) -> &[u8] {
    let (last, rest) = line.split_last().expect("línea vacía");
    assert_eq!(*last, b'\n', "la línea termina en \\n");
    assert!(!rest.contains(&b'\n'), "un solo \\n por línea");
    rest
}

fn call_of(line: &[u8]) -> Call {
    parse_call(body(line)).expect("una Call válida")
}

#[test]
fn a_server_with_another_pid_gets_no_byte_and_the_pid_check_is_the_first_thing() {
    for wrong in [SERVER_PID + 1, 0] {
        let rig = rig(wrong);
        rig.say(&ServerMsg::Prop(Prop::Approval(None)));
        let got = rig.connector.connect(&launch(SERVER_PID));
        assert!(
            matches!(got, Err(LinkError::ServerMismatch)),
            "PID {wrong}: {:?}",
            got.err()
        );
        // Ni el `Hello` ni nada: solo se miró el PID.
        assert_eq!(rig.ops(), [Op::ServerPid], "PID {wrong}");
    }
}

#[test]
fn a_pid_that_cannot_be_read_fails_closed_before_writing() {
    let rig = rig_with(None, vec![Ok(())]);
    let got = rig.connector.connect(&launch(SERVER_PID));
    assert!(matches!(got, Err(LinkError::Closed)), "{:?}", got.err());
    assert_eq!(rig.ops(), [Op::ServerPid]);
}

#[test]
fn hello_carries_the_nonce_in_hex_once_after_the_pid_and_waits_five_seconds_for_the_prop() {
    let rig = rig(SERVER_PID);
    let mut link = rig.connected();
    let ops = rig.ops();
    let [Op::ServerPid, Op::Write(hello), Op::Read(first)] = &ops[..] else {
        panic!("el saludo debía ser PID, Hello y lectura de la Prop: {ops:?}");
    };
    assert_eq!(*first, Some(FIRST_PROP_TIMEOUT));
    assert_eq!(
        parse_opening(body(hello)).expect("el primer mensaje es una apertura"),
        Opening::Hello { nonce: NONCE }
    );
    assert!(String::from_utf8_lossy(hello).contains(NONCE_HEX));

    // Después, ni una llamada vuelve a llevarlo.
    link.send_text("hola").expect("send_text");
    link.reject(3).expect("reject");
    let with_nonce = rig
        .writes()
        .iter()
        .filter(|w| String::from_utf8_lossy(w).contains(NONCE_HEX))
        .count();
    assert_eq!(with_nonce, 1, "el nonce sale una sola vez");
}

#[test]
fn the_connection_needs_the_first_prop_or_it_fails_without_a_window() {
    let cases: Vec<(&str, Option<Scripted>, LinkError)> = vec![
        ("EOF", Some(Ok(None)), LinkError::Closed),
        (
            "plazo",
            Some(Err(io::ErrorKind::TimedOut.into())),
            LinkError::Timeout,
        ),
        (
            "fallo de la tubería",
            Some(Err(io::ErrorKind::BrokenPipe.into())),
            LinkError::Closed,
        ),
        (
            "línea demasiado larga",
            Some(Err(io::ErrorKind::InvalidData.into())),
            LinkError::Protocol,
        ),
        ("sin respuesta", None, LinkError::Closed),
    ];
    for (name, reply, want) in cases {
        let rig = rig(SERVER_PID);
        if let Some(reply) = reply {
            lock(&rig.incoming).push_back(reply);
        }
        let got = rig.connector.connect(&launch(SERVER_PID));
        assert!(
            matches!(&got, Err(e) if *e == want),
            "{name}: {:?}",
            got.err()
        );
    }
}

#[test]
fn the_first_message_has_to_be_a_prop() {
    let first: Vec<ServerMsg> = vec![
        ServerMsg::Reply {
            id: 1,
            ok: true,
            error: None,
        },
        ServerMsg::Message {
            role: Role::Assistant,
            text: "hola".to_owned(),
        },
    ];
    for msg in first {
        let rig = rig(SERVER_PID);
        rig.say(&msg);
        let got = rig.connector.connect(&launch(SERVER_PID));
        assert!(
            matches!(got, Err(LinkError::Protocol)),
            "{msg:?}: {:?}",
            got.err()
        );
    }
}

/// W-10a: el demonio manda también el estado y el acento (son para la isla). Llegan como eventos, tal como
/// vienen y sin validar, y NO son un error de protocolo (D7): el enlace sigue vivo, lo que llega después se
/// entrega y se puede seguir escribiendo. Así la ventana, que los ignora, no se cierra.
#[test]
fn state_and_accent_props_are_events_and_the_link_stays_alive() {
    let rig = rig(SERVER_PID);
    let mut link = rig.connected();
    rig.say(&ServerMsg::Prop(Prop::State("thinking".to_owned())));
    rig.say(&ServerMsg::Prop(Prop::Accent("#A78BFA".to_owned())));
    // Un estado que no es de esta versión tampoco rompe nada: llega tal cual.
    rig.say(&ServerMsg::Prop(Prop::State("levitating".to_owned())));
    rig.say(&ServerMsg::Prop(Prop::Approval(Some(wire()))));
    assert_eq!(
        link.next_event().expect("el State"),
        Event::State("thinking".to_owned())
    );
    assert_eq!(
        link.next_event().expect("el Accent"),
        Event::Accent("#A78BFA".to_owned())
    );
    assert_eq!(
        link.next_event().expect("el State desconocido"),
        Event::State("levitating".to_owned())
    );
    assert_eq!(
        link.next_event().expect("la Approval que llega después"),
        Event::Approval(Some(wire())),
        "State y Accent no son un error y no se comen lo que llega después"
    );
    // Sigue vivo: se puede escribir y contestan.
    let id = link.send_text("hola").expect("el enlace no se cerró");
    rig.say(&ServerMsg::Reply {
        id,
        ok: true,
        error: None,
    });
    assert_eq!(
        link.next_event().expect("Reply"),
        Event::Reply {
            id,
            ok: true,
            error: None
        }
    );
}

/// W-10d (RF-06.12): la posición de la isla llega como evento, tal como viene y sin validar, y el enlace
/// sigue vivo.
#[test]
fn the_island_position_prop_is_an_event_as_it_arrives() {
    let rig = rig(SERVER_PID);
    let mut link = rig.connected();
    for text in ["left", "levitating"] {
        rig.say(&ServerMsg::Prop(Prop::IslandPosition(text.to_owned())));
        assert_eq!(
            link.next_event().expect("la IslandPosition"),
            Event::IslandPosition(text.to_owned())
        );
    }
    link.send_text("hola").expect("el enlace no se cerró");
}

/// W-12a (RF-06.5): «Reunión» y «Parar» de la isla, por la tubería.
#[test]
fn meet_calls_have_the_wire_format() {
    let rig = rig(SERVER_PID);
    let mut link = rig.connected();
    let start = link.start_meet(4242).expect("start_meet");
    let stop = link.stop_meet().expect("stop_meet");
    assert_ne!(start, stop);
    let writes = rig.writes();
    let calls: Vec<Call> = writes[writes.len() - 2..]
        .iter()
        .map(|line| call_of(line))
        .collect();
    assert_eq!(
        calls,
        [
            Call {
                id: start,
                call: CallKind::StartMeet { pid: 4242 }
            },
            Call {
                id: stop,
                call: CallKind::StopMeet
            },
        ]
    );
}

/// W-12a (RF-06.5): `Prop::Meet` llega como evento, tal cual, y el enlace sigue vivo.
#[test]
fn the_meet_prop_is_an_event_as_it_arrives() {
    let rig = rig(SERVER_PID);
    let mut link = rig.connected();
    let meet = MeetProp {
        state: "recording".to_owned(),
        started_at: 9,
        pending: 1,
        notice: Some("aviso".to_owned()),
    };
    rig.say(&ServerMsg::Prop(Prop::Meet(meet.clone())));
    assert_eq!(link.next_event().expect("Meet"), Event::Meet(meet));
    link.send_text("hola").expect("el enlace no se cerró");
}

fn wire() -> ApprovalWire {
    ApprovalWire {
        id: 9,
        kind: KIND_NORMAL.to_owned(),
        title: "Borrar «niño» 🗑".to_owned(),
        detail: "Mover a la papelera: ñandú/日本語.txt".to_owned(),
        ..ApprovalWire::default()
    }
}

#[test]
fn what_the_server_says_becomes_events_and_the_wait_has_no_end() {
    let rig = rig(SERVER_PID);
    let mut link = rig.connected();
    let id = link.send_text("hola").expect("send_text");
    rig.say(&ServerMsg::Prop(Prop::Approval(Some(wire()))));
    rig.say(&ServerMsg::Prop(Prop::Approval(None)));
    rig.say(&ServerMsg::Reply {
        id,
        ok: false,
        error: Some("no permitido".to_owned()),
    });
    rig.say(&ServerMsg::Message {
        role: Role::Assistant,
        text: "Hola, soy Dayana".to_owned(),
    });
    rig.say(&ServerMsg::Message {
        role: Role::Error,
        text: "el proveedor falló".to_owned(),
    });
    let want = [
        Event::Approval(Some(wire())),
        Event::Approval(None),
        Event::Reply {
            id,
            ok: false,
            error: Some("no permitido".to_owned()),
        },
        Event::Message {
            role: MessageRole::Assistant,
            text: "Hola, soy Dayana".to_owned(),
        },
        Event::Message {
            role: MessageRole::Error,
            text: "el proveedor falló".to_owned(),
        },
    ];
    for want in want {
        assert_eq!(link.next_event().expect("evento"), want);
    }
    // Las lecturas posteriores al saludo no esperan sin límite: con nada pendiente despiertan cada
    // `REPLY_TIMEOUT` para vigilar los plazos, pero el servidor puede callar todo lo que quiera.
    assert_eq!(rig.ops().last(), Some(&Op::Read(Some(REPLY_TIMEOUT))));
}

#[test]
fn a_reply_to_a_call_that_was_never_made_is_a_protocol_error_and_closes_the_link() {
    let rig = rig(SERVER_PID);
    let mut link = rig.connected();
    // Ninguna llamada hecha: cualquier `id` es de más.
    rig.say(&ServerMsg::Reply {
        id: 1,
        ok: true,
        error: None,
    });
    assert_eq!(
        link.next_event().expect_err("sin llamada"),
        LinkError::Protocol
    );
    let before = rig.writes().len();
    // Cerrado: nada más sale y todo da `Closed`.
    assert_eq!(link.next_event().expect_err("cerrado"), LinkError::Closed);
    assert_eq!(link.send_text("x").expect_err("cerrado"), LinkError::Closed);
    assert_eq!(link.reject(1).expect_err("cerrado"), LinkError::Closed);
    assert_eq!(
        link.approve(1, [0; 32]).expect_err("cerrado"),
        LinkError::Closed
    );
    assert_eq!(
        rig.writes().len(),
        before,
        "tras el error no se escribe nada"
    );
}

#[test]
fn a_reply_with_an_unknown_or_repeated_id_is_a_protocol_error() {
    let ok = |id| ServerMsg::Reply {
        id,
        ok: true,
        error: None,
    };
    // Un id que no se pidió.
    let rig = rig(SERVER_PID);
    let mut link = rig.connected();
    let id = link.send_text("a").expect("send_text");
    rig.say(&ok(id + 1000));
    assert_eq!(
        link.next_event().expect_err("id ajeno"),
        LinkError::Protocol
    );

    // El mismo `id` contestado dos veces: el segundo ya no está pendiente.
    let rig = rig_with(Some(SERVER_PID), vec![Ok(())]);
    let mut link = rig.connected();
    let id = link.send_text("a").expect("send_text");
    rig.say(&ok(id));
    rig.say(&ok(id));
    assert_eq!(
        link.next_event().expect("la primera contestación"),
        Event::Reply {
            id,
            ok: true,
            error: None
        }
    );
    assert_eq!(
        link.next_event().expect_err("repetida"),
        LinkError::Protocol
    );
}

#[test]
fn what_is_not_the_protocol_closes_the_link_with_a_generic_error() {
    let secret = "SECRETO-1234";
    let mut oversize = vec![b'a'; MAX_LINE + 1];
    oversize.extend_from_slice(secret.as_bytes());
    let lines: Vec<(&str, Vec<u8>)> = vec![
        (
            "rol desconocido",
            format!(r#"{{"message":{{"role":"{secret}","text":"t"}}}}"#).into_bytes(),
        ),
        (
            "rol user",
            br#"{"message":{"role":"user","text":"t"}}"#.to_vec(),
        ),
        (
            "campo de más",
            format!(r#"{{"message":{{"role":"assistant","text":"t","{secret}":1}}}}"#).into_bytes(),
        ),
        ("no es JSON", format!("no es json {secret}").into_bytes()),
        ("más de MAX_LINE", oversize),
    ];
    for (name, line) in lines {
        let rig = rig(SERVER_PID);
        let mut link = rig.connected();
        rig.say_raw(line);
        let err = link.next_event().expect_err(name);
        assert_eq!(err, LinkError::Protocol, "{name}");
        // Ni el error ni su texto repiten lo recibido (puede llevar secretos).
        let shown = format!("{err} {err:?}");
        assert!(!shown.contains(secret), "{name}: {shown}");
        assert_eq!(
            link.send_text("x").expect_err(name),
            LinkError::Closed,
            "{name}"
        );
    }
    // Lo mismo si el transporte avisa de que la línea no cabe.
    let rig = rig(SERVER_PID);
    let mut link = rig.connected();
    rig.fail_with(io::ErrorKind::InvalidData.into());
    assert_eq!(
        link.next_event().expect_err("InvalidData"),
        LinkError::Protocol
    );
}

#[test]
fn a_failed_link_drops_the_write_queue_so_the_daemon_sees_the_disconnect() {
    let rig = rig(SERVER_PID);
    let mut link = rig.connected();
    assert_eq!(rig.closes.load(Ordering::SeqCst), 0, "abierto no se cierra");
    rig.say_raw(b"no es JSON".to_vec());
    assert_eq!(link.next_event().expect_err("D7"), LinkError::Protocol);
    assert_eq!(
        rig.closes.load(Ordering::SeqCst),
        1,
        "un error cierra la cola"
    );
    // Un fallo de escritura de una llamada también.
    let rig = rig_with(Some(SERVER_PID), vec![Ok(())]);
    let mut link = rig.connected();
    rig.fail_with(io::ErrorKind::BrokenPipe.into());
    assert_eq!(link.next_event().expect_err("roto"), LinkError::Closed);
    assert_eq!(rig.closes.load(Ordering::SeqCst), 1);
}

#[test]
fn a_call_without_reply_in_time_becomes_a_visible_error_and_a_late_reply_is_ignored() {
    let rig = rig_reply_timeout(SERVER_PID, Duration::ZERO);
    let mut link = rig.connected();
    let first = link.approve(9, [1; 32]).expect("approve");
    let second = link.send_text("hola").expect("send_text");
    let timed_out = |id| Event::Reply {
        id,
        ok: false,
        error: Some(LinkError::Timeout.to_string()),
    };
    // Los dos plazos vencidos, uno por llamada y sin leer nada de la tubería.
    let mut got = vec![
        link.next_event().expect("plazo 1"),
        link.next_event().expect("plazo 2"),
    ];
    got.sort_by_key(|e| match e {
        Event::Reply { id, .. } => *id,
        _ => u64::MAX,
    });
    assert_eq!(got, [timed_out(first), timed_out(second)]);
    let reads = rig
        .ops()
        .iter()
        .filter(|op| matches!(op, Op::Read(_)))
        .count();
    assert_eq!(
        reads, 1,
        "solo la de la primera `Prop`: el plazo se vio sin leer"
    );
    // El demonio contesta tarde: no cierra el enlace, se descarta y sigue lo demás.
    for id in [first, second] {
        rig.say(&ServerMsg::Reply {
            id,
            ok: true,
            error: None,
        });
    }
    rig.say(&ServerMsg::Message {
        role: Role::Assistant,
        text: "sigo aquí".to_owned(),
    });
    assert_eq!(
        link.next_event().expect("el enlace sigue abierto"),
        Event::Message {
            role: MessageRole::Assistant,
            text: "sigo aquí".to_owned()
        }
    );
    assert_eq!(rig.closes.load(Ordering::SeqCst), 0);
    // Una tardía repetida sí es un error: ya no está en la lista.
    rig.say(&ServerMsg::Reply {
        id: first,
        ok: true,
        error: None,
    });
    assert_eq!(
        link.next_event().expect_err("repetida"),
        LinkError::Protocol
    );
}

#[test]
fn the_read_never_waits_past_the_nearest_reply_deadline() {
    let rig = rig_reply_timeout(SERVER_PID, Duration::from_secs(3600));
    let mut link = rig.connected();
    link.send_text("hola").expect("send_text");
    let before = rig.ops().len();
    // Sin nada que decir, el doble cierra: basta mirar con qué plazo se leyó.
    assert_eq!(link.next_event().expect_err("EOF"), LinkError::Closed);
    let ops = rig.ops();
    let Some(Op::Read(Some(wait))) = ops[before..].iter().find(|op| matches!(op, Op::Read(_)))
    else {
        panic!("la lectura debía llevar plazo: {:?}", &ops[before..]);
    };
    assert!(
        *wait > Duration::ZERO && *wait < Duration::from_secs(3600),
        "{wait:?}"
    );
}

#[test]
fn an_idle_wait_that_times_out_keeps_the_link_open_and_reads_again() {
    let rig = rig(SERVER_PID);
    let mut link = rig.connected();
    // Un despertar sin nada que leer (el plazo del doble) y después un mensaje.
    rig.fail_with(io::ErrorKind::TimedOut.into());
    rig.say(&ServerMsg::Message {
        role: Role::Assistant,
        text: "después de esperar".to_owned(),
    });
    assert_eq!(
        link.next_event()
            .expect("el plazo ocioso no cierra el enlace"),
        Event::Message {
            role: MessageRole::Assistant,
            text: "después de esperar".to_owned()
        }
    );
    assert_eq!(rig.closes.load(Ordering::SeqCst), 0);
    let reads = rig
        .ops()
        .iter()
        .filter(|op| matches!(op, Op::Read(Some(_))))
        .count();
    // La de la primera `Prop`, la que venció y la del mensaje.
    assert_eq!(reads, 3, "debía volver a leer tras el plazo");
}

#[test]
fn meet_calls_have_no_reply_deadline() {
    let rig = rig_reply_timeout(SERVER_PID, Duration::ZERO);
    let mut link = rig.connected();
    let start = link.start_meet(77).expect("start_meet");
    rig.say(&ServerMsg::Reply {
        id: start,
        ok: true,
        error: None,
    });
    assert_eq!(
        link.next_event()
            .expect("la contestación real, no un plazo"),
        Event::Reply {
            id: start,
            ok: true,
            error: None
        }
    );
}

#[test]
fn text_and_errors_from_the_server_lose_control_and_bidi_but_keep_newlines() {
    let rig = rig(SERVER_PID);
    let mut link = rig.connected();
    let id = link.send_text("hola").expect("send_text");
    rig.say(&ServerMsg::Reply {
        id,
        ok: false,
        error: Some("fallo\u{202E}txet\u{1b}[31m\nsegunda".to_owned()),
    });
    rig.say(&ServerMsg::Message {
        role: Role::Assistant,
        text: "a\u{202E}b\u{2066}c\u{7}d\ne ñ 🙂".to_owned(),
    });
    assert_eq!(
        link.next_event().expect("Reply"),
        Event::Reply {
            id,
            ok: false,
            error: Some("fallotxet[31m\nsegunda".to_owned())
        }
    );
    assert_eq!(
        link.next_event().expect("Message"),
        Event::Message {
            role: MessageRole::Assistant,
            text: "abcd\ne ñ 🙂".to_owned()
        }
    );
}

#[test]
fn the_initial_approval_is_given_once_and_next_event_does_not_repeat_it() {
    let rig = rig(SERVER_PID);
    rig.say(&ServerMsg::Prop(Prop::Approval(Some(wire()))));
    let mut link = match rig.connector.connect(&launch(SERVER_PID)) {
        Ok(link) => link,
        Err(e) => panic!("la conexión debía salir: {e:?}"),
    };
    assert_eq!(link.take_initial_approval(), Some(wire()));
    assert_eq!(link.take_initial_approval(), None, "una sola vez");
    // Sin más mensajes el doble cierra: ningún `Approval` repetido por el camino.
    assert_eq!(link.next_event().expect_err("EOF"), LinkError::Closed);
}

#[test]
fn a_closed_pipe_is_closed() {
    let rig = rig(SERVER_PID);
    let mut link = rig.connected();
    // Sin nada más en la cola, el doble cierra.
    assert_eq!(link.next_event().expect_err("EOF"), LinkError::Closed);
    let rig = rig_with(Some(SERVER_PID), vec![Ok(())]);
    let mut link = rig.connected();
    rig.fail_with(io::ErrorKind::BrokenPipe.into());
    assert_eq!(link.next_event().expect_err("roto"), LinkError::Closed);
}

#[test]
fn the_calls_have_the_wire_format_and_growing_ids() {
    let rig = rig(SERVER_PID);
    let mut link = rig.connected();
    let text = "línea «uno» \"dos\"\ny 😀";
    let a = link.send_text(text).expect("send_text");
    let b = link.approve(9, [0xAB; 32]).expect("approve");
    let c = link.reject(9).expect("reject");
    assert!(a < b && b < c, "ids crecientes: {a} {b} {c}");

    let writes = rig.writes();
    let [_hello, send, approve, reject] = &writes[..] else {
        panic!(
            "se esperaban Hello y tres llamadas: {} escrituras",
            writes.len()
        );
    };
    assert_eq!(
        call_of(send),
        Call {
            id: a,
            call: CallKind::SendText {
                text: text.to_owned(),
                resume: None
            }
        }
    );
    assert_eq!(
        call_of(approve),
        Call {
            id: b,
            call: CallKind::Approve {
                approval: 9,
                digest: [0xAB; 32]
            }
        }
    );
    // El digest va en hexadecimal (64 caracteres, minúsculas).
    assert!(String::from_utf8_lossy(approve).contains(&"ab".repeat(32)));
    assert_eq!(
        call_of(reject),
        Call {
            id: c,
            call: CallKind::Reject { approval: 9 }
        }
    );
    // Rechazar no manda *digest*.
    assert!(!String::from_utf8_lossy(reject).contains("digest"));
}

/// T8 (#117): `resume_session` manda `SendText` con el id de la sesión, con un `id` de llamada nuevo, y
/// `send_text` sigue sin mandar `resume`.
#[test]
fn resume_session_sends_the_text_with_the_session_to_resume() {
    let rig = rig(SERVER_PID);
    let mut link = rig.connected();
    let plain = link.send_text("hola").expect("send_text");
    let resumed = link
        .resume_session(7, "sigue «así»")
        .expect("resume_session");
    assert!(plain < resumed, "ids crecientes: {plain} {resumed}");

    let writes = rig.writes();
    let [_hello, plain_line, resumed_line] = &writes[..] else {
        panic!(
            "se esperaban Hello y dos llamadas: {} escrituras",
            writes.len()
        );
    };
    assert_eq!(
        call_of(plain_line),
        Call {
            id: plain,
            call: CallKind::SendText {
                text: "hola".to_owned(),
                resume: None
            }
        }
    );
    assert!(!String::from_utf8_lossy(plain_line).contains("resume"));
    assert_eq!(
        call_of(resumed_line),
        Call {
            id: resumed,
            call: CallKind::SendText {
                text: "sigue «así»".to_owned(),
                resume: Some(7)
            }
        }
    );
}

/// W-11b: `reload_ui` no lleva argumentos y su respuesta vuelve con su `id`.
#[test]
fn reload_ui_has_the_wire_format_and_a_new_id() {
    let rig = rig(SERVER_PID);
    let mut link = rig.connected();
    let a = link.reject(1).expect("reject");
    let b = link.reload_ui().expect("reload_ui");
    assert!(a < b, "ids crecientes: {a} {b}");
    let writes = rig.writes();
    let sent = writes.last().expect("la llamada");
    assert_eq!(
        call_of(sent),
        Call {
            id: b,
            call: CallKind::ReloadUi
        }
    );
}

/// #117 (T9): `reload_config` tampoco lleva argumentos, sale con un `id` nuevo y su contestación (un
/// rechazo del demonio incluido) vuelve con ese mismo `id`.
#[test]
fn reload_config_has_the_wire_format_and_a_new_id() {
    let rig = rig(SERVER_PID);
    let mut link = rig.connected();
    let a = link.reject(1).expect("reject");
    let b = link.reload_config().expect("reload_config");
    assert!(a < b, "ids crecientes: {a} {b}");
    let writes = rig.writes();
    let sent = writes.last().expect("la llamada");
    assert_eq!(
        call_of(sent),
        Call {
            id: b,
            call: CallKind::ReloadConfig
        }
    );
}

#[test]
fn approve_sends_the_digest_of_the_card_that_was_shown_unicode_included() {
    let view = ApprovalView::new(&wire(), Instant::now()).expect("una tarjeta normal");
    let digest = shown_digest(view.card());
    let rig = rig(SERVER_PID);
    let mut link = rig.connected();
    // El id de la aprobación es el que la vista da al rechazar.
    let id = link.approve(view.reject(), digest).expect("approve");
    let writes = rig.writes();
    let sent = writes.last().expect("la llamada");
    assert_eq!(
        call_of(sent),
        Call {
            id,
            call: CallKind::Approve {
                approval: 9,
                digest
            }
        }
    );
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    assert!(String::from_utf8_lossy(sent).contains(&hex));
}

#[test]
fn open_window_writes_only_open_window_and_reads_nothing() {
    let rig = rig_with(Some(SERVER_PID), vec![Ok(())]);
    // Aunque el servidor dijera algo, no se lee (D-92, D5).
    rig.say(&ServerMsg::Prop(Prop::Approval(None)));
    rig.connector.open_window().expect("open_window");
    let want = encode_line(&Opening::OpenWindow).expect("codificar");
    assert_eq!(want, b"\"open_window\"\n");
    // Primero cede el primer plano al servidor, luego escribe la línea.
    assert_eq!(rig.ops(), [Op::AllowForeground, Op::Write(want)]);
}

#[test]
fn open_window_asks_for_the_foreground_before_writing() {
    let rig = rig_with(Some(SERVER_PID), vec![Ok(())]);
    rig.connector.open_window().expect("open_window");
    let ops = rig.ops();
    let [first, ..] = &ops[..] else {
        panic!("open_window no hizo nada: {ops:?}");
    };
    assert_eq!(
        *first,
        Op::AllowForeground,
        "el permiso va antes de escribir"
    );
}

#[test]
fn open_window_still_writes_if_the_foreground_permission_fails() {
    let rig = rig_with_allow(Some(SERVER_PID), vec![Ok(())], true);
    rig.connector
        .open_window()
        .expect("open_window escribe igual");
    // Aun negado el permiso, la línea sale.
    assert_eq!(
        rig.ops(),
        [
            Op::AllowForeground,
            Op::Write(encode_line(&Opening::OpenWindow).expect("codificar"))
        ]
    );
}

#[test]
fn the_connector_retries_pipe_busy_and_then_connects() {
    let rig = rig_with(Some(SERVER_PID), vec![Err(busy()), Err(busy()), Ok(())]);
    let link = rig.connected();
    drop(link);
    assert_eq!(rig.opens.load(Ordering::SeqCst), 3);
}

#[test]
fn with_every_instance_busy_the_connector_gives_busy_after_the_budget() {
    let attempts = (0..1000).map(|_| Err(busy())).collect();
    let rig = rig_with(Some(SERVER_PID), attempts);
    let started = Instant::now();
    let got = rig.connector.connect(&launch(SERVER_PID));
    assert!(matches!(got, Err(LinkError::Busy)), "{:?}", got.err());
    // No esperó de más sobre el plazo de 80 ms (con holgura para una máquina cargada).
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "{:?}",
        started.elapsed()
    );
    assert!(rig.opens.load(Ordering::SeqCst) >= 2);
    assert!(
        rig.ops().is_empty(),
        "sin tubería abierta no se escribe nada"
    );
    // `open_window` también espera y se rinde igual.
    let attempts = (0..1000).map(|_| Err(busy())).collect();
    let rig = rig_with(Some(SERVER_PID), attempts);
    assert!(matches!(rig.connector.open_window(), Err(LinkError::Busy)));
}

#[test]
fn another_open_error_is_not_retried_by_the_connector() {
    let rig = rig_with(
        Some(SERVER_PID),
        vec![Err(io::ErrorKind::PermissionDenied.into()), Ok(())],
    );
    let got = rig.connector.connect(&launch(SERVER_PID));
    assert!(matches!(got, Err(LinkError::Closed)), "{:?}", got.err());
    assert_eq!(rig.opens.load(Ordering::SeqCst), 1);
    let rig = rig_with(
        Some(SERVER_PID),
        vec![Err(io::ErrorKind::NotFound.into()), Ok(())],
    );
    assert!(matches!(
        rig.connector.open_window(),
        Err(LinkError::Closed)
    ));
    assert_eq!(rig.opens.load(Ordering::SeqCst), 1);
}

/// Cada orden llama SOLO a su API y con el mismo texto: cruzarlas abriría lo que se aprobó borrar.
#[test]
fn each_shell_op_calls_only_its_own_operation_and_maps_to_its_exit_code() {
    use dayana_common::shell_op::{EXIT_FAILED, EXIT_OK, ShellOp};
    use std::cell::RefCell;

    let dir = tempfile::tempdir().expect("tempdir");
    let file = dir.path().join("a b.png");
    std::fs::write(&file, b"\x89PNG\r\n\x1a\n\0\0\0\r").expect("imagen");
    let text = file.to_str().expect("UTF-8");
    let trash = || ShellOp::Trash {
        path: text.to_owned(),
    };
    let open = || ShellOp::Open {
        target: text.to_owned(),
    };
    let wallpaper = || ShellOp::Wallpaper {
        path: text.to_owned(),
    };
    for (op, want) in [
        (trash(), "recycle"),
        (open(), "open"),
        (wallpaper(), "wallpaper"),
    ] {
        for (fails, code) in [(false, EXIT_OK), (true, EXIT_FAILED)] {
            let calls = RefCell::new(Vec::new());
            let answer = |api: &str, got: &str| {
                calls.borrow_mut().push(format!("{api} {got}"));
                if fails {
                    Err(io::Error::from(io::ErrorKind::PermissionDenied))
                } else {
                    Ok(())
                }
            };
            let got = perform(
                op.clone(),
                |p| answer("recycle", p.to_str().expect("UTF-8")),
                |t| answer("open", t),
                |p| answer("wallpaper", p.to_str().expect("UTF-8")),
            );
            assert_eq!(got, code, "{want}");
            assert_eq!(calls.into_inner(), [format!("{want} {text}")]);
        }
    }
}

/// El hijo no se fía de la orden: lo que no es una imagen (o es una UNC) no llega a la API.
#[test]
fn the_child_never_sets_a_wallpaper_that_is_not_a_local_image() {
    use dayana_common::shell_op::{EXIT_FAILED, ShellOp};

    let dir = tempfile::tempdir().expect("tempdir");
    let text = dir.path().join("a.png");
    std::fs::write(&text, "no soy una imagen").expect("archivo");
    for path in [
        text.to_str().expect("UTF-8"),
        dir.path().to_str().expect("UTF-8"),
        r"\\srv\x\a.png",
    ] {
        let got = perform(
            ShellOp::Wallpaper {
                path: path.to_owned(),
            },
            |_| panic!("papelera"),
            |_| panic!("abrir"),
            |_| panic!("fondo con {path}"),
        );
        assert_eq!(got, EXIT_FAILED, "{path}");
    }
}

/// `main.rs` solo compila su reparto en Windows: aquí se fija que pasa las dos API reales en su sitio.
#[test]
fn the_binary_hands_the_real_apis_to_perform_in_order() {
    let main = include_str!("../src/main.rs");
    let production: String = main
        .split("#[cfg(test)]")
        .next()
        .expect("siempre hay un primer trozo")
        .split_whitespace()
        .collect();
    let wired = concat!(
        "perform(op,dayana_win32::elevate::",
        "recycle,dayana_win32::elevate::shell_open,dayana_win32::wallpaper::set_wallpaper"
    );
    assert!(production.contains(wired), "falta: {wired}");
}

// ---- #117 T9b: volver a conectar tras el reinicio ----

/// Cada ~250 ms, hasta ~10 s (RF-06.7): el demonio nuevo tarda unos milisegundos en crear la tubería.
#[test]
fn reconnecting_polls_every_quarter_second_for_ten_seconds() {
    assert_eq!(RECONNECT_STEP, Duration::from_millis(250));
    assert_eq!(RECONNECT_BUDGET, Duration::from_secs(10));
}

#[test]
fn reconnecting_succeeds_on_the_third_attempt() {
    let mut attempts = 0;
    let mut pauses = Vec::new();
    let got = reconnect(
        || {
            attempts += 1;
            if attempts < 3 {
                Err(LinkError::Closed)
            } else {
                Ok(attempts)
            }
        },
        |d| pauses.push(d),
        RECONNECT_BUDGET,
        RECONNECT_STEP,
    );
    assert_eq!(got, Reconnect::Connected(3));
    assert_eq!(pauses, [RECONNECT_STEP, RECONNECT_STEP]);
    assert_eq!(got.note(), None, "conectado: no hay nada que decir");
}

#[test]
fn reconnecting_gives_up_when_the_budget_runs_out_and_says_so() {
    let mut attempts = 0;
    let mut waited = Duration::ZERO;
    let got = reconnect::<()>(
        || {
            attempts += 1;
            Err(LinkError::Closed)
        },
        |d| waited += d,
        RECONNECT_BUDGET,
        RECONNECT_STEP,
    );
    assert_eq!(got, Reconnect::GaveUp);
    assert_eq!(
        waited, RECONNECT_BUDGET,
        "espera todo el plazo y ni un poco más"
    );
    assert_eq!(attempts, 41, "un intento al empezar y uno tras cada pausa");
    assert_eq!(got.note(), Some(RESTARTED_NOTE));
}

/// Los textos que ve el usuario, exactos.
#[test]
fn the_restart_notes_are_the_agreed_texts() {
    assert_eq!(
        RESTARTED_NOTE,
        "Dayana se reinició; abre la ventana otra vez"
    );
    assert_eq!(RESTARTING_NOTE, "Reiniciando Dayana…");
}
