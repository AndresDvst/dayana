//! W-06b, tanda C (#34, ADR-65, RNF-04): el cliente de la tubería, sin nada de Windows. Todo lo que
//! decide algo (el *nonce*, el reintento, el orden del saludo, qué se acepta del servidor) vive aquí
//! y se prueba en Linux con un [`Transport`] doble; `named_pipe` solo pone la tubería real debajo.

use std::collections::{HashMap, HashSet};
use std::io::{self, Read};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use dayana_common::dbus_api::ApprovalWire;
use dayana_common::pipe::{
    Call, CallKind, Opening, Prop, Role, ServerMsg, encode_line, parse_server_msg,
};
use dayana_common::shell_op::{MAX_SHELL_OP_BYTES, ShellOp};

use crate::{Connector, Event, Launch, Link, LinkError, MessageRole, Nonce};

/// Como mucho se espera esto a que el demonio escriba el *nonce* en el *handle* heredado (D8).
pub const NONCE_TIMEOUT: Duration = Duration::from_secs(5);
/// Como mucho se espera esto a la primera `Prop` tras el `Hello` (D8).
pub const FIRST_PROP_TIMEOUT: Duration = Duration::from_secs(5);
/// Como mucho se espera esto al `Reply` de una llamada de respuesta inmediata (`approve`, `reject`,
/// `send_text`, `reload_ui`): un demonio vivo pero colgado no deja la ventana «viva» sin aviso.
pub const REPLY_TIMEOUT: Duration = Duration::from_secs(10);
/// Como mucho se reintenta esto en total ante `ERROR_PIPE_BUSY` (D8).
pub const BUSY_BUDGET: Duration = Duration::from_secs(5);
/// Pausa entre reintentos ante `ERROR_PIPE_BUSY`.
pub const BUSY_STEP: Duration = Duration::from_millis(20);
/// `ERROR_PIPE_BUSY`: todas las instancias de la tubería están ocupadas.
pub const ERROR_PIPE_BUSY: i32 = 231;

/// Lee el *nonce* del *handle* heredado: exactamente 32 bytes y el final. Cualquier otra cosa (menos,
/// más, un error a medias o no terminar en `within`) es [`LinkError::NonceUnavailable`].
pub fn read_nonce<R: Read + Send + 'static>(
    reader: R,
    within: Duration,
) -> Result<Nonce, LinkError> {
    let (tx, rx) = mpsc::channel();
    // Un hilo aparte: leer de un *handle* no tiene plazo propio. Con 33 bytes de tope, uno de más ya
    // no es un *nonce* y no se acumula nada más.
    std::thread::Builder::new()
        .spawn(move || {
            let mut bytes = Vec::with_capacity(33);
            let got = reader.take(33).read_to_end(&mut bytes).map(|_| bytes);
            // Si venció el plazo, nadie escucha ya: el resultado se tira.
            match tx.send(got) {
                Ok(()) | Err(_) => {}
            }
        })
        .map_err(|_| LinkError::NonceUnavailable)?;
    let bytes = match rx.recv_timeout(within) {
        Ok(Ok(bytes)) => bytes,
        Err(RecvTimeoutError::Timeout) => return Err(LinkError::Timeout),
        Ok(Err(_)) | Err(RecvTimeoutError::Disconnected) => {
            return Err(LinkError::NonceUnavailable);
        }
    };
    <[u8; 32]>::try_from(bytes)
        .map(Nonce::new)
        .map_err(|_| LinkError::NonceUnavailable)
}

/// Como mucho se espera esto a que el demonio escriba la orden en el *handle* heredado (`--shell-op`).
pub const SHELL_OP_TIMEOUT: Duration = Duration::from_secs(5);

/// Lee la orden del *handle* heredado: una sola línea JSON terminada en `\n`. Con el plazo `within`,
/// un error a medias, o una línea de más de [`MAX_SHELL_OP_BYTES`] es [`io::ErrorKind::TimedOut`] o
/// [`io::ErrorKind::InvalidData`]; el lector nunca recibe más del tope.
pub fn read_op<R: Read + Send + 'static>(reader: R, within: Duration) -> io::Result<ShellOp> {
    let (tx, rx) = mpsc::channel();
    // Un hilo aparte: leer de un *handle* no tiene plazo propio. Un byte de más del tope basta para
    // saber que la línea no cabe; el hilo no acumula nada más.
    std::thread::Builder::new()
        .spawn(move || {
            let limit = MAX_SHELL_OP_BYTES + 1;
            let mut bytes = Vec::with_capacity(limit);
            let got = reader
                .take(limit as u64)
                .read_to_end(&mut bytes)
                .map(|_| bytes);
            // Si venció el plazo, nadie escucha ya: el resultado se tira.
            match tx.send(got) {
                Ok(()) | Err(_) => {}
            }
        })
        .map_err(|_| io::Error::other("no se pudo lanzar el hilo que lee la orden"))?;
    let bytes = match rx.recv_timeout(within) {
        Ok(Ok(bytes)) => bytes,
        // Un fallo a medias del lector tampoco es una orden.
        Ok(Err(_)) => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "la orden no se pudo leer",
            ));
        }
        Err(_) => {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "no llegó la orden a tiempo",
            ));
        }
    };
    ShellOp::from_line(&bytes)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "orden no válida"))
}

/// Abre con reintentos mientras el error sea `ERROR_PIPE_BUSY`: hace `pause(step)` entre intentos y
/// da [`LinkError::Busy`] cuando las pausas sumarían más de `budget`. Cualquier otro error no se
/// reintenta: [`LinkError::Closed`].
pub fn retry_busy<T>(
    mut open: impl FnMut() -> io::Result<T>,
    mut pause: impl FnMut(Duration),
    budget: Duration,
    step: Duration,
) -> Result<T, LinkError> {
    let mut waited = Duration::ZERO;
    loop {
        match open() {
            Ok(opened) => return Ok(opened),
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) => {
                // Un paso a cero no avanzaría nunca el reloj: también es rendirse.
                if step.is_zero() || waited + step > budget {
                    return Err(LinkError::Busy);
                }
                pause(step);
                waited += step;
            }
            Err(_) => return Err(LinkError::Closed),
        }
    }
}

/// Cada cuánto se reintenta la conexión mientras Dayana se reinicia (#117, T9b).
pub const RECONNECT_STEP: Duration = Duration::from_millis(250);
/// Cuánto se espera a que vuelva antes de rendirse.
pub const RECONNECT_BUDGET: Duration = Duration::from_secs(10);

/// Cómo acaba la espera a que Dayana vuelva tras `ReloadConfig`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reconnect<T> {
    Connected(T),
    GaveUp,
}

impl<T> Reconnect<T> {
    /// Lo que dice la ventana si no se pudo volver a conectar; con la conexión hecha no hay nada que decir.
    // stub (RED): la GREEN lo implementa.
    #[must_use]
    pub fn note(&self) -> Option<&'static str> {
        None
    }
}

/// Reintenta `open` cada `step` (con `pause`) hasta que valga o las pausas sumarían más de `budget`.
/// A diferencia de [`retry_busy`], cualquier error se reintenta: el demonio nuevo aún no ha creado la
/// tubería.
// stub (RED): la GREEN lo implementa.
pub fn reconnect<T>(
    _open: impl FnMut() -> Result<T, LinkError>,
    _pause: impl FnMut(Duration),
    _budget: Duration,
    _step: Duration,
) -> Reconnect<T> {
    Reconnect::GaveUp
}

/// Un extremo de la tubería ya abierto. Es síncrono; el real lo respalda un hilo de tokio.
pub trait Transport {
    /// PID del proceso servidor (`GetNamedPipeServerProcessId`).
    fn server_pid(&self) -> io::Result<u32>;
    /// Escribe una línea entera (con su `\n`).
    fn write_line(&mut self, line: &[u8]) -> io::Result<()>;
    /// La siguiente línea sin su `\n`; `Ok(None)` si el servidor cerró. `timeout`: `None` espera sin
    /// límite; si pasa, `Err(TimedOut)`. Una línea de más de `MAX_LINE` es `Err(InvalidData)` y quien
    /// implementa no acumula más del tope.
    fn read_line(&mut self, timeout: Option<Duration>) -> io::Result<Option<Vec<u8>>>;
    /// Otro extremo sobre la misma tubería, para esperar líneas en otro hilo mientras este escribe
    /// ([`Link::reader`]). `None` si el transporte no admite dos hilos.
    fn try_clone(&self) -> Option<Self>
    where
        Self: Sized;
    /// Suelta la cola de escritura de todos los extremos: nada más sale y el demonio ve la
    /// desconexión. Se llama al fallar el enlace.
    fn close(&self);
    /// Cede al servidor el permiso de poner una ventana en primer plano. Por defecto no hace nada; el
    /// transporte real lo implementa con `AllowSetForegroundWindow`.
    fn allow_foreground(&self) -> io::Result<()> {
        Ok(())
    }
}

/// Cómo se abre la tubería: una vez por intento.
pub trait Opener {
    type Transport: Transport + Send + 'static;
    fn open(&self) -> io::Result<Self::Transport>;
}

/// El [`Connector`] de verdad: reintenta ante `ERROR_PIPE_BUSY`, comprueba al servidor y saluda.
pub struct PipeConnector<O> {
    opener: O,
    busy_budget: Duration,
    reply_timeout: Duration,
}

impl<O: Opener> PipeConnector<O> {
    pub fn new(opener: O) -> Self {
        Self {
            opener,
            busy_budget: BUSY_BUDGET,
            reply_timeout: REPLY_TIMEOUT,
        }
    }

    /// Cambia el plazo del `Reply` de las llamadas (las pruebas lo acortan).
    #[must_use]
    pub fn with_reply_timeout(self, timeout: Duration) -> Self {
        Self {
            reply_timeout: timeout,
            ..self
        }
    }

    /// Cambia el plazo de reintentos ante `ERROR_PIPE_BUSY` (las pruebas lo acortan).
    #[must_use]
    pub fn with_busy_budget(self, budget: Duration) -> Self {
        Self {
            busy_budget: budget,
            ..self
        }
    }

    fn open(&self) -> Result<O::Transport, LinkError> {
        retry_busy(
            || self.opener.open(),
            std::thread::sleep,
            self.busy_budget,
            BUSY_STEP,
        )
    }
}

/// Una línea del servidor, o por qué no hay: el cierre es `Closed`, el plazo `Timeout` y una línea que
/// no cabe, `Protocol`. Otro fallo de E/S también es `Closed`, pero su tipo queda en el registro.
fn line_or_error(read: io::Result<Option<Vec<u8>>>) -> Result<Vec<u8>, LinkError> {
    match read {
        Ok(Some(line)) => Ok(line),
        Ok(None) => Err(LinkError::Closed),
        Err(e) => Err(match e.kind() {
            io::ErrorKind::TimedOut => LinkError::Timeout,
            io::ErrorKind::InvalidData => LinkError::Protocol,
            kind => {
                // Solo el tipo: la causa no lleva el *nonce* ni lo recibido.
                crate::diag!("dayana-win-ui: fallo al leer de la tubería ({kind:?})");
                LinkError::Closed
            }
        }),
    }
}

impl<O: Opener> Connector for PipeConnector<O> {
    /// Orden: abrir, PID del servidor (si no es `launch.server_pid` ni se escribe un byte), `Hello`,
    /// primera `Prop` (D8). Un `Reply` de un `id` que no se pidió, un rol desconocido o una línea que
    /// no se entiende cierran el enlace (D7).
    fn connect(&self, launch: &Launch) -> Result<Box<dyn Link>, LinkError> {
        let mut transport = self.open()?;
        // Antes de dar el *nonce*: sin PID legible, o con otro, no se le habla (ADR-65). Un 0 nunca vale.
        match transport.server_pid() {
            Ok(pid) if pid != 0 && pid == launch.server_pid => {}
            Ok(_) => return Err(LinkError::ServerMismatch),
            Err(_) => return Err(LinkError::Closed),
        }
        let hello = encode_line(&Opening::Hello {
            nonce: *launch.nonce.as_bytes(),
        })
        .map_err(|_| LinkError::Protocol)?;
        transport
            .write_line(&hello)
            .map_err(|_| LinkError::Closed)?;
        // Con un *nonce* válido llega enseguida la primera `Prop`; si no, el servidor cierra.
        let line = line_or_error(transport.read_line(Some(FIRST_PROP_TIMEOUT)))?;
        let initial = match parse_server_msg(&line) {
            Ok(ServerMsg::Prop(Prop::Approval(approval))) => approval,
            _ => return Err(LinkError::Protocol),
        };
        Ok(Box::new(PipeLink {
            transport,
            state: Arc::default(),
            initial,
            reply_timeout: self.reply_timeout,
        }))
    }

    /// Sin rol: abre, cede al servidor el permiso de primer plano y escribe solo `"open_window"`
    /// (D-92, D5). El permiso es un extra: si falla, se avisa y se sigue, porque abrir la ventana
    /// importa más.
    fn open_window(&self) -> Result<(), LinkError> {
        let mut transport = self.open()?;
        if let Err(e) = transport.allow_foreground() {
            crate::diag!(
                "dayana-win-ui: no se pudo ceder el primer plano ({:?})",
                e.kind()
            );
        }
        let line = encode_line(&Opening::OpenWindow).map_err(|_| LinkError::Protocol)?;
        transport.write_line(&line).map_err(|_| LinkError::Closed)
    }
}

/// Lo que comparten el enlace y su [`Link::reader`]: los `id` de las llamadas y si ya se cerró.
#[derive(Default)]
struct State {
    next_id: u64,
    /// Las llamadas sin contestar y hasta cuándo se espera (`None`: sin plazo, como Meet, que tarda lo
    /// que tarda). Un `Reply` de otro `id` no es del protocolo.
    pending: HashMap<u64, Option<Instant>>,
    /// Las que vencieron: su `Reply` tardío se ignora, no cierra el enlace.
    expired: HashSet<u64>,
    closed: bool,
}

/// Qué toca hacer en [`PipeLink::next_event`] antes de leer.
enum Wait {
    /// Venció el plazo de esta llamada.
    Expired(u64),
    /// Nada venció: se lee como mucho esto.
    Until(Duration),
}

/// Quita de un texto del servidor lo que no debe pintarse (control y bidi, p. ej. U+202E), salvo `\n`.
fn clean(text: String) -> String {
    text.chars()
        .filter(|&c| c == '\n' || !dayana_common::is_control_or_bidi(c))
        .collect()
}

struct PipeLink<T> {
    transport: T,
    state: Arc<Mutex<State>>,
    initial: Option<ApprovalWire>,
    reply_timeout: Duration,
}

impl<T: Transport + Send + 'static> PipeLink<T> {
    fn state(&self) -> MutexGuard<'_, State> {
        // Un pánico ajeno no deja el estado a medias: solo se inserta, se quita o se marca.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Cierra el enlace (tras un fallo, nada más sale) y devuelve el error. Suelta también la cola de
    /// escritura, para que el demonio vea la desconexión.
    fn fail(&self, error: LinkError) -> LinkError {
        self.state().closed = true;
        self.transport.close();
        error
    }

    /// Mira los plazos: o venció uno (y se da por contestado) o dice cuánto se puede esperar. Con
    /// nada pendiente se espera `reply_timeout`: así una llamada hecha mientras el lector duerme se
    /// vigila como mucho tras ese tiempo.
    fn check_deadlines(&self) -> Wait {
        let now = Instant::now();
        let mut state = self.state();
        let mut wait = self.reply_timeout;
        let mut late = None;
        for (&id, deadline) in &state.pending {
            let Some(deadline) = deadline else { continue };
            match deadline.checked_duration_since(now) {
                Some(left) if !left.is_zero() => wait = wait.min(left),
                _ => {
                    late = Some(id);
                    break;
                }
            }
        }
        match late {
            Some(id) => {
                state.pending.remove(&id);
                state.expired.insert(id);
                Wait::Expired(id)
            }
            None => Wait::Until(wait),
        }
    }

    /// `timed`: la llamada se contesta enseguida, así que su `Reply` tiene plazo.
    fn call(&mut self, timed: bool, call: impl FnOnce() -> CallKind) -> Result<u64, LinkError> {
        let id = {
            let mut state = self.state();
            if state.closed {
                return Err(LinkError::Closed);
            }
            state.next_id += 1;
            let id = state.next_id;
            let deadline = timed.then(|| Instant::now() + self.reply_timeout);
            state.pending.insert(id, deadline);
            id
        };
        let sent = encode_line(&Call { id, call: call() })
            .map_err(|_| LinkError::Protocol)
            .and_then(|line| {
                self.transport
                    .write_line(&line)
                    .map_err(|_| LinkError::Closed)
            });
        sent.map(|()| id).map_err(|e| self.fail(e))
    }

    /// De un mensaje del servidor al evento (`None` si la ventana lo ignora); lo que no es del protocolo
    /// es [`LinkError::Protocol`].
    fn event_of(&self, msg: ServerMsg) -> Result<Option<Event>, LinkError> {
        match msg {
            ServerMsg::Prop(Prop::Approval(approval)) => Ok(Some(Event::Approval(approval))),
            // El estado, el acento y la posición llegan como eventos tal cual, sin validar.
            ServerMsg::Prop(Prop::State(state)) => Ok(Some(Event::State(state))),
            ServerMsg::Prop(Prop::Accent(accent)) => Ok(Some(Event::Accent(accent))),
            ServerMsg::Prop(Prop::IslandPosition(position)) => {
                Ok(Some(Event::IslandPosition(position)))
            }
            ServerMsg::Prop(Prop::Meet(meet)) => Ok(Some(Event::Meet(meet))),
            // Un rol desconocido ya no llega aquí: `parse_server_msg` lo rechaza (`Protocol`).
            ServerMsg::Message { role, text } => {
                let role = match role {
                    Role::Assistant => MessageRole::Assistant,
                    Role::Error => MessageRole::Error,
                };
                Ok(Some(Event::Message {
                    role,
                    text: clean(text),
                }))
            }
            ServerMsg::Reply { id, ok, error } => {
                let mut state = self.state();
                if state.pending.remove(&id).is_some() {
                    Ok(Some(Event::Reply {
                        id,
                        ok,
                        error: error.map(clean),
                    }))
                } else if state.expired.remove(&id) {
                    // Tardía: la ventana ya mostró el aviso de plazo.
                    Ok(None)
                } else {
                    Err(LinkError::Protocol)
                }
            }
        }
    }
}

impl<T: Transport + Send + 'static> Link for PipeLink<T> {
    fn approve(&mut self, id: u64, digest: [u8; 32]) -> Result<u64, LinkError> {
        self.call(true, || CallKind::Approve {
            approval: id,
            digest,
        })
    }

    fn reject(&mut self, id: u64) -> Result<u64, LinkError> {
        self.call(true, || CallKind::Reject { approval: id })
    }

    fn send_text(&mut self, text: &str) -> Result<u64, LinkError> {
        self.call(true, || CallKind::SendText {
            text: text.to_owned(),
            resume: None,
        })
    }

    fn resume_session(&mut self, id: i64, text: &str) -> Result<u64, LinkError> {
        self.call(true, || CallKind::SendText {
            text: text.to_owned(),
            resume: Some(id),
        })
    }

    fn reload_ui(&mut self) -> Result<u64, LinkError> {
        self.call(true, || CallKind::ReloadUi)
    }

    fn reload_config(&mut self) -> Result<u64, LinkError> {
        self.call(true, || CallKind::ReloadConfig)
    }

    fn start_meet(&mut self, pid: u32) -> Result<u64, LinkError> {
        self.call(false, || CallKind::StartMeet { pid })
    }

    fn stop_meet(&mut self) -> Result<u64, LinkError> {
        self.call(false, || CallKind::StopMeet)
    }

    fn next_event(&mut self) -> Result<Event, LinkError> {
        if self.state().closed {
            return Err(LinkError::Closed);
        }
        loop {
            let wait = match self.check_deadlines() {
                Wait::Expired(id) => {
                    return Ok(Event::Reply {
                        id,
                        ok: false,
                        error: Some(LinkError::Timeout.to_string()),
                    });
                }
                Wait::Until(wait) => wait,
            };
            // El servidor puede callar un rato: se vuelve a mirar los plazos cada `wait`. No se mantiene
            // ningún candado mientras se espera.
            // shortcut: con una llamada hecha durante la espera, el plazo se vigila tras `reply_timeout`
            // como mucho (hasta el doble); mejorar si hace falta despertar al lector en cada llamada.
            let line = match line_or_error(self.transport.read_line(Some(wait))) {
                Err(LinkError::Timeout) => continue,
                line => line.map_err(|e| self.fail(e))?,
            };
            let event = parse_server_msg(&line)
                .map_err(|_| LinkError::Protocol)
                .and_then(|msg| self.event_of(msg))
                .map_err(|e| self.fail(e))?;
            if let Some(event) = event {
                return Ok(event);
            }
        }
    }

    fn take_initial_approval(&mut self) -> Option<ApprovalWire> {
        self.initial.take()
    }

    fn reader(&self) -> Option<Box<dyn Link + Send>> {
        let transport = self.transport.try_clone()?;
        Some(Box::new(PipeLink {
            transport,
            state: Arc::clone(&self.state),
            initial: None,
            reply_timeout: self.reply_timeout,
        }))
    }
}
