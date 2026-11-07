//! Servidor D-Bus del demonio (F1-U09b, RF-08.4, RNF-04, ADR-02). Las funciones puras las
//! cubre `tests/dbus.rs`; el cableado con el bus se comprueba a mano (G3).

use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd};
use std::sync::{Arc, Once};

use tokio::sync::{mpsc, watch};
use zbus::fdo::{self, ConnectionCredentials, DBusProxy};
use zbus::message::Header;
use zbus::names::UniqueName;
use zbus::object_server::SignalEmitter;

use crate::agent::TurnError;
use crate::daemon::{self, EnqueueError, Request, StartError, State};
use crate::policy::caller::{CallerClass, DaemonContext, Method, allowed, classify_pid};
use crate::providers::{Router, SlotState, SlotStatus};

/// Motivo fijo de una denegación, para el registro. Nunca lleva datos del mensaje.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct DenyReason(pub &'static str);

/// Un solo aviso por proceso: el bus no cambia de opinión entre llamadas.
static NO_PIDFD: Once = Once::new();

/// Objeto `io.github.andresdvst.Dayana1`.
pub struct Service {
    tx: mpsc::Sender<Request>,
    ctx: DaemonContext,
    state: watch::Receiver<State>,
    router: Arc<Router>,
}

#[zbus::interface(name = "io.github.andresdvst.Dayana1")]
impl Service {
    /// Espera a que termine el turno; emite `Message` antes de responder.
    async fn send_text(
        &self,
        text: String,
        new_session: bool,
        #[zbus(header)] hdr: Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> fdo::Result<u64> {
        self.check_caller(Method::SendText, &hdr, conn).await?;
        let reply = daemon::enqueue(&self.tx, &text, new_session).map_err(|e| {
            match e {
                EnqueueError::Empty => {}
                EnqueueError::Busy => tracing::warn!("cola llena: petición rechazada"),
                EnqueueError::Closed => tracing::error!("la cola está cerrada: petición rechazada"),
            }
            enqueue_error_to_dbus(e)
        })?;
        // shortcut: si el cliente se desconecta, el turno no se cancela; llega con `Cancel` (F2-U04/F3-U06).
        let (session, answer) = match reply.await {
            Ok(Ok(done)) => done,
            Ok(Err(e)) => return Err(turn_error_to_dbus(&e)),
            Err(_) => {
                tracing::error!("el trabajador soltó la petición sin responder");
                return Err(fdo::Error::Failed("Dayana se detuvo".into()));
            }
        };
        // Los rowid de SQLite son positivos; uno negativo sería un fallo de programación.
        let Ok(id) = u64::try_from(session.get()) else {
            tracing::error!("id de sesión negativo: no se puede enviar por D-Bus");
            return Err(turn_error_to_dbus(&TurnError::Internal));
        };
        // D-Bus conserva el orden de un mismo emisor: las señales llegan antes que la respuesta.
        for (role, body) in [("user", text.as_str()), ("assistant", answer.as_str())] {
            if let Err(e) = Self::message(&emitter, id, role, body).await {
                // El turno ya está guardado: devolver un error haría que el cliente lo repitiera.
                tracing::warn!(sesion = id, rol = role, error = %e, "no se pudo emitir Message");
            }
        }
        Ok(id)
    }

    #[zbus(property)]
    fn state(&self) -> String {
        state_str(*self.state.borrow()).to_owned()
    }

    #[zbus(property)]
    fn providers(&self) -> Vec<(String, String, String)> {
        providers_view(&self.router.status())
    }

    #[zbus(signal)]
    async fn message(
        emitter: &SignalEmitter<'_>,
        session: u64,
        role: &str,
        text: &str,
    ) -> zbus::Result<()>;
}

impl Service {
    pub fn new(
        tx: mpsc::Sender<Request>,
        ctx: DaemonContext,
        state: watch::Receiver<State>,
        router: Arc<Router>,
    ) -> Self {
        Self {
            tx,
            ctx,
            state,
            router,
        }
    }

    /// Lo primero de cada método. Se clasifica en cada llamada, nunca por conexión; cada
    /// denegación queda en el registro con el PID y el motivo, sin datos del mensaje.
    async fn check_caller(
        &self,
        method: Method,
        hdr: &Header<'_>,
        conn: &zbus::Connection,
    ) -> fdo::Result<CallerClass> {
        let (pid, verdict) = match hdr.sender() {
            None => (None, Err(DenyReason("mensaje sin emisor"))),
            Some(sender) => match credentials(conn, sender).await {
                Ok(creds) => {
                    let pid = creds.process_id();
                    let fd = creds.process_fd();
                    if fd.is_none() {
                        // shortcut: sin pidfd se confía solo en el PID (carrera de reutilización); en F2 (RF-05) se exigirá.
                        NO_PIDFD.call_once(|| {
                            tracing::warn!(
                                "el bus no da ProcessFD: el emisor se verifica solo por PID"
                            );
                        });
                    }
                    let read_pidfd = || fd.map(|fd| pidfd_pid(fd.as_fd()));
                    let verdict =
                        authorize(method, pid, read_pidfd, |p| classify_pid(p, &self.ctx));
                    (pid, verdict)
                }
                Err(e) => {
                    tracing::warn!(error = %e, "no se pudieron leer las credenciales del emisor");
                    (None, Err(DenyReason("sin credenciales del emisor")))
                }
            },
        };
        verdict.map_err(|reason| {
            tracing::warn!(pid, metodo = ?method, motivo = reason.0, "emisor denegado");
            fdo::Error::AccessDenied("emisor no autorizado".into())
        })
    }
}

async fn credentials(
    conn: &zbus::Connection,
    sender: &UniqueName<'_>,
) -> fdo::Result<ConnectionCredentials> {
    DBusProxy::new(conn)
        .await?
        .get_connection_credentials(sender.into())
        .await
}

/// `idle` / `thinking`.
pub fn state_str(state: State) -> &'static str {
    match state {
        State::Idle => "idle",
        State::Thinking => "thinking",
    }
}

/// `(proveedor, modelo, estado legible)` por posición.
pub fn providers_view(slots: &[SlotStatus]) -> Vec<(String, String, String)> {
    slots
        .iter()
        .map(|s| {
            (
                s.kind.name().to_owned(),
                s.model.clone(),
                slot_text(&s.state),
            )
        })
        .collect()
}

fn slot_text(state: &SlotState) -> String {
    match state {
        SlotState::Ready => "ok".into(),
        // shortcut: solo los minutos que faltan, redondeados hacia arriba; la hora "HH:MM" la forma la interfaz (F4).
        SlotState::CoolingDown { remaining } => {
            format!("enfriando ({} min)", remaining.as_millis().div_ceil(60_000))
        }
        // Su `Display` ya es el texto legible.
        SlotState::Disabled(reason) => reason.to_string(),
        SlotState::MissingKey => "sin clave".into(),
        SlotState::NotImplemented => "no implementado".into(),
        SlotState::Failed => "fallo interno".into(),
    }
}

pub fn enqueue_error_to_dbus(e: EnqueueError) -> fdo::Error {
    let text = e.to_string();
    match e {
        EnqueueError::Empty => fdo::Error::InvalidArgs(text),
        EnqueueError::Busy => fdo::Error::LimitsExceeded(text),
        EnqueueError::Closed => fdo::Error::Failed(text),
    }
}

pub fn turn_error_to_dbus(e: &TurnError) -> fdo::Error {
    fdo::Error::Failed(e.to_string())
}

/// Primera línea de cada método: decide si el emisor puede llamarlo. Cualquier duda es
/// `DenyReason`. `read_pidfd` da `None` si el bus no dio pidfd; se lee antes y después de
/// clasificar.
pub fn authorize(
    method: Method,
    pid: Option<u32>,
    mut read_pidfd: impl FnMut() -> Option<io::Result<i32>>,
    classify: impl Fn(u32) -> CallerClass,
) -> Result<CallerClass, DenyReason> {
    let pid = pid.ok_or(DenyReason("el bus no dio el PID del emisor"))?;
    same_process(read_pidfd(), pid)?;
    let class = classify(pid);
    // Si el emisor murió y su PID se reutilizó mientras se leía `/proc`, ya no coincide.
    same_process(read_pidfd(), pid)?;
    if allowed(method, class) {
        Ok(class)
    } else {
        Err(DenyReason("el emisor no tiene permiso para este método"))
    }
}

/// El pidfd fija el proceso que se conectó: su `Pid:` debe ser el del bus (-1 si ya no existe).
fn same_process(fd_pid: Option<io::Result<i32>>, pid: u32) -> Result<(), DenyReason> {
    match fd_pid {
        None => Ok(()),
        Some(Ok(fd_pid)) if u32::try_from(fd_pid) == Ok(pid) => Ok(()),
        Some(Ok(_)) => Err(DenyReason("el pidfd no corresponde al PID del emisor")),
        Some(Err(e)) => {
            tracing::debug!(error = %e, "no se pudo leer el pidfd del emisor");
            Err(DenyReason("no se pudo leer el pidfd del emisor"))
        }
    }
}

/// Lee la línea `Pid:` de `/proc/self/fdinfo/<fd>`.
pub fn pidfd_pid(fd: BorrowedFd<'_>) -> io::Result<i32> {
    let info = std::fs::read_to_string(format!("/proc/self/fdinfo/{}", fd.as_raw_fd()))?;
    // `NSpid:` no empieza por `Pid:`, así que no se confunde.
    match info
        .lines()
        .find_map(|line| line.strip_prefix("Pid:"))
        .map(|value| value.trim().parse::<i32>())
    {
        Some(Ok(pid)) => Ok(pid),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "el descriptor no es un pidfd con una línea Pid válida",
        )),
    }
}

/// `NameTaken` es "ya hay un Dayana en marcha"; el resto, un fallo genérico del bus.
pub fn bus_error_to_start(e: zbus::Error) -> StartError {
    match e {
        zbus::Error::NameTaken => StartError::AlreadyRunning,
        other => StartError::Bus(other),
    }
}
