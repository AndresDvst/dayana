//! Servidor D-Bus del demonio (F1-U09b, RF-08.4, RNF-04, ADR-02). Las funciones puras las
//! cubre `tests/dbus.rs`; el cableado (señales y propiedades), las pruebas de este archivo, con
//! zbus sobre un par de sockets y sin bus.

use std::io;
use std::os::fd::AsFd;
use std::sync::{Arc, Once};

use tokio::sync::{mpsc, watch};
use zbus::fdo::{self, ConnectionCredentials, DBusProxy};
use zbus::message::Header;
use zbus::names::UniqueName;
use zbus::object_server::{InterfaceRef, SignalEmitter};

use dayana_common::dbus_api::{ROLE_ASSISTANT, ROLE_USER};
pub use dayana_common::proc::pidfd_pid;

use crate::agent::TurnError;
use crate::daemon::{self, EnqueueError, Request, StartError, State};
use crate::policy::caller::{CallerClass, DaemonContext, Method, allowed, classify_pid};
use crate::providers::{Router, SlotStatus};

/// Motivo fijo de una denegación, para el registro. Nunca lleva datos del mensaje.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct SenderDenied(pub &'static str);

/// Un solo aviso por proceso: el bus no cambia de opinión entre llamadas.
static NO_PIDFD: Once = Once::new();

/// Objeto `io.github.andresdvst.Dayana1`.
pub struct Service {
    tx: mpsc::Sender<Request>,
    ctx: DaemonContext,
    state: watch::Receiver<State>,
    router: Arc<Router>,
    /// Solo en las pruebas unitarias: la clase del emisor, porque su conexión no tiene un bus
    /// que dé credenciales. No existe en el binario.
    #[cfg(test)]
    test_caller: Option<CallerClass>,
}

/// Un atributo no admite constantes: una prueba comprueba que es `dbus_api::INTERFACE`.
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
                // Solo el tamaño: el texto nunca va al registro.
                EnqueueError::TooLong => {
                    tracing::warn!(
                        bytes = text.len(),
                        "mensaje demasiado largo: petición rechazada"
                    );
                }
                EnqueueError::Busy => tracing::warn!("cola llena: petición rechazada"),
                EnqueueError::Closed => tracing::error!("la cola está cerrada: petición rechazada"),
            }
            enqueue_error_to_dbus(e)
        })?;
        // shortcut: si el cliente se desconecta, el turno no se cancela; se arregla con `Cancel` (F2-U04).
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
        for (role, body) in [
            (ROLE_USER, text.as_str()),
            (ROLE_ASSISTANT, answer.as_str()),
        ] {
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
            #[cfg(test)]
            test_caller: None,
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
        #[cfg(test)]
        if let Some(class) = self.test_caller {
            // Solo se salta la lectura de credenciales; el permiso sigue siendo el de `allowed`.
            return check_sender(method, Some(0), || None, |_| class)
                .map_err(|_| fdo::Error::AccessDenied("emisor no autorizado".into()));
        }
        let (pid, verdict) = match hdr.sender() {
            None => (None, Err(SenderDenied("mensaje sin emisor"))),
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
                        check_sender(method, pid, read_pidfd, |p| classify_pid(p, &self.ctx));
                    (pid, verdict)
                }
                Err(e) => {
                    tracing::warn!(error = %e, "no se pudieron leer las credenciales del emisor");
                    (None, Err(SenderDenied("sin credenciales del emisor")))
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

/// `PropertiesChanged` de `State` en cada cambio, y de `Providers` al volver a `Idle`
/// (tras cada turno, que es cuando cambian los enfriamientos).
pub async fn publish_changes(iface: InterfaceRef<Service>, mut state: watch::Receiver<State>) {
    while state.changed().await.is_ok() {
        let idle = *state.borrow_and_update() == State::Idle;
        // Guard de lectura asíncrono de zbus: los métodos `&self` también leen y nadie escribe.
        let service = iface.get().await;
        let emitter = iface.signal_emitter();
        if let Err(e) = service.state_changed(emitter).await {
            tracing::warn!(error = %e, "no se pudo publicar State");
        }
        if idle && let Err(e) = service.providers_changed(emitter).await {
            tracing::warn!(error = %e, "no se pudo publicar Providers");
        }
    }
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
                // El mismo texto que lista `NoneAvailable`.
                s.state.to_string(),
            )
        })
        .collect()
}

pub fn enqueue_error_to_dbus(e: EnqueueError) -> fdo::Error {
    let text = e.to_string();
    match e {
        EnqueueError::Empty | EnqueueError::TooLong => fdo::Error::InvalidArgs(text),
        EnqueueError::Busy => fdo::Error::LimitsExceeded(text),
        EnqueueError::Closed => fdo::Error::Failed(text),
    }
}

pub fn turn_error_to_dbus(e: &TurnError) -> fdo::Error {
    let text = e.to_string();
    match e {
        // Nombre propio: el cliente distingue el plazo vencido de un fallo.
        TurnError::TimedOut => fdo::Error::TimedOut(text),
        TurnError::EmptyInput
        | TurnError::Cancelled
        | TurnError::Router(_)
        | TurnError::StillTooLong
        | TurnError::Invalid
        | TurnError::Internal => fdo::Error::Failed(text),
    }
}

/// Primera línea de cada método: decide si el emisor puede llamarlo. Cualquier duda es
/// `SenderDenied`. `read_pidfd` da `None` si el bus no dio pidfd; se lee antes y después de
/// clasificar.
pub fn check_sender(
    method: Method,
    pid: Option<u32>,
    mut read_pidfd: impl FnMut() -> Option<io::Result<i32>>,
    classify: impl Fn(u32) -> CallerClass,
) -> Result<CallerClass, SenderDenied> {
    let pid = pid.ok_or(SenderDenied("el bus no dio el PID del emisor"))?;
    same_process(read_pidfd(), pid)?;
    let class = classify(pid);
    // Si el emisor murió y su PID se reutilizó mientras se leía `/proc`, ya no coincide.
    same_process(read_pidfd(), pid)?;
    if allowed(method, class) {
        Ok(class)
    } else {
        Err(SenderDenied("el emisor no tiene permiso para este método"))
    }
}

/// El pidfd fija el proceso que se conectó: su `Pid:` debe ser el del bus (-1 si ya no existe).
fn same_process(fd_pid: Option<io::Result<i32>>, pid: u32) -> Result<(), SenderDenied> {
    match fd_pid {
        None => Ok(()),
        Some(Ok(fd_pid)) if u32::try_from(fd_pid) == Ok(pid) => Ok(()),
        Some(Ok(_)) => Err(SenderDenied("el pidfd no corresponde al PID del emisor")),
        Some(Err(e)) => {
            tracing::debug!(error = %e, "no se pudo leer el pidfd del emisor");
            Err(SenderDenied("no se pudo leer el pidfd del emisor"))
        }
    }
}

/// `NameTaken` es "ya hay un Dayana en marcha"; el resto, un fallo genérico del bus.
pub fn bus_error_to_start(e: zbus::Error) -> StartError {
    match e {
        zbus::Error::NameTaken => StartError::AlreadyRunning,
        other => StartError::Bus(other),
    }
}

#[cfg(test)]
mod tests {
    //! Cableado del servicio: zbus de verdad sobre `UnixStream::pair()`, en el proceso y sin bus
    //! de sesión ni del sistema (CLAUDE.md §4). La clase del emisor la fija `test_caller`.

    use super::*;
    use std::collections::HashMap;
    use std::future::poll_fn;
    use std::os::fd::{BorrowedFd, OwnedFd};
    use std::path::PathBuf;
    use std::pin::Pin;
    use std::time::Duration;

    use dayana_common::dbus_api::{INTERFACE, OBJECT_PATH};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::UnixStream;
    use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
    use zbus::connection::socket::{ReadHalf, Socket, Split, WriteHalf};
    use zbus::export::async_trait::async_trait;
    use zbus::export::futures_core::Stream;
    use zbus::message::Type;
    use zbus::object_server::Interface;
    use zbus::{Message, MessageStream, OwnedVariant};

    use crate::agent::SessionId;
    use crate::daemon::QUEUE_CAP;

    /// Un extremo del par como socket ya autenticado (zbus no trae `p2p` en este proyecto).
    #[derive(Debug)]
    struct Pipe(UnixStream);

    #[derive(Debug)]
    struct PipeRead(OwnedReadHalf);

    #[derive(Debug)]
    struct PipeWrite(OwnedWriteHalf);

    impl Socket for Pipe {
        type ReadHalf = PipeRead;
        type WriteHalf = PipeWrite;

        fn split(self) -> Split<PipeRead, PipeWrite> {
            let (read, write) = self.0.into_split();
            Split::new(PipeRead(read), PipeWrite(write))
        }
    }

    #[async_trait]
    impl ReadHalf for PipeRead {
        async fn recvmsg(&mut self, buf: &mut [u8]) -> io::Result<(usize, Vec<OwnedFd>)> {
            Ok((self.0.read(buf).await?, vec![]))
        }
    }

    #[async_trait]
    impl WriteHalf for PipeWrite {
        async fn sendmsg(&mut self, buf: &[u8], _fds: &[BorrowedFd<'_>]) -> io::Result<usize> {
            self.0.write(buf).await
        }

        async fn close(&mut self) -> io::Result<()> {
            self.0.shutdown().await
        }
    }

    const GUID: &str = "0123456789abcdef0123456789abcdef";
    const WAIT: Duration = Duration::from_secs(5);

    /// `Service` con un enrutador vacío (sin red) y la clase de emisor `caller`.
    fn service(caller: CallerClass) -> (Service, mpsc::Receiver<Request>, watch::Sender<State>) {
        let (tx, rx) = mpsc::channel(QUEUE_CAP);
        let (state_tx, state_rx) = watch::channel(State::Idle);
        let ctx = DaemonContext {
            pid: 1,
            exe: PathBuf::from("/nonexistent/dayana"),
            sudo_windows: HashMap::new(),
        };
        let mut service = Service::new(tx, ctx, state_rx, Arc::new(Router::new(Vec::new())));
        service.test_caller = Some(caller);
        (service, rx, state_tx)
    }

    /// (servidor con `service` en `OBJECT_PATH`, cliente).
    async fn connect(service: Service) -> (zbus::Connection, zbus::Connection) {
        let (a, b) = UnixStream::pair().expect("par de sockets");
        let server = zbus::connection::Builder::authenticated_socket(Pipe(a), GUID)
            .serve_at(OBJECT_PATH, service)
            .build();
        let client = zbus::connection::Builder::authenticated_socket(Pipe(b), GUID).build();
        tokio::try_join!(server, client).expect("conexiones")
    }

    async fn next(stream: &mut MessageStream) -> Message {
        let item = poll_fn(|cx| Pin::new(&mut *stream).poll_next(cx));
        tokio::time::timeout(WAIT, item)
            .await
            .expect("el mensaje no llegó")
            .expect("el flujo terminó")
            .expect("mensaje ilegible")
    }

    async fn call_send_text(client: &zbus::Connection, text: &str) -> zbus::Result<Message> {
        client
            .call_method(
                None::<&str>,
                OBJECT_PATH,
                Some(INTERFACE),
                "SendText",
                &(text, false),
            )
            .await
    }

    #[test]
    fn interface_attribute_is_the_shared_constant() {
        assert_eq!(Service::name().as_str(), INTERFACE);
    }

    #[tokio::test]
    async fn send_text_emits_user_then_assistant_message_before_the_reply() {
        let (service, mut rx, _state) = service(CallerClass::Window);
        let (_server, client) = connect(service).await;
        // Antes de llamar, como `dayana-ui`: así se ve también el orden respecto a la respuesta.
        let mut stream = MessageStream::from(&client);
        let worker = async {
            let req = rx.recv().await.expect("petición");
            assert_eq!(req.text, "hola");
            let done = Ok((SessionId(7), "respuesta".to_owned()));
            req.reply.send(done).expect("responder");
        };
        let (reply, ()) = tokio::join!(call_send_text(&client, "hola"), worker);
        let id: u64 = reply.expect("SendText").body().deserialize().expect("u64");
        assert_eq!(id, 7);
        let mut signals = Vec::new();
        loop {
            let msg = next(&mut stream).await;
            match msg.message_type() {
                Type::Signal => {
                    let member = msg.header().member().map(|m| m.to_string());
                    assert_eq!(member.as_deref(), Some("Message"));
                    let body: (u64, String, String) = msg.body().deserialize().expect("cuerpo");
                    signals.push(body);
                }
                Type::MethodReturn => break,
                other => panic!("mensaje inesperado: {other:?}"),
            }
        }
        // Los roles son las constantes que busca `dayana-ui` (H7).
        assert_eq!(
            signals,
            [
                (7, ROLE_USER.to_owned(), "hola".to_owned()),
                (7, ROLE_ASSISTANT.to_owned(), "respuesta".to_owned()),
            ]
        );
    }

    #[tokio::test]
    async fn send_text_from_a_caller_without_permission_never_reaches_the_queue() {
        let (service, mut rx, _state) = service(CallerClass::Island);
        let (_server, client) = connect(service).await;
        // Con plazo: si no se comprobara el emisor, la llamada esperaría a un trabajador que no hay.
        let e = tokio::time::timeout(WAIT, call_send_text(&client, "hola"))
            .await
            .expect("debía denegarse sin esperar al turno")
            .expect_err("denegado");
        assert!(
            matches!(&e, zbus::Error::FDO(f) if matches!(**f, fdo::Error::AccessDenied(_))),
            "{e:?}"
        );
        assert!(rx.try_recv().is_err(), "la petición no debía encolarse");
    }

    /// Nombres de las propiedades del siguiente `PropertiesChanged` de la interfaz.
    async fn changed(stream: &mut MessageStream) -> Vec<String> {
        loop {
            let msg = next(stream).await;
            let member = msg.header().member().map(|m| m.to_string());
            if msg.message_type() != Type::Signal || member.as_deref() != Some("PropertiesChanged")
            {
                continue;
            }
            let (iface, props, _invalidated): (String, HashMap<String, OwnedVariant>, Vec<String>) =
                msg.body().deserialize().expect("cuerpo");
            assert_eq!(iface, INTERFACE);
            let mut names: Vec<String> = props.into_keys().collect();
            names.sort();
            return names;
        }
    }

    #[tokio::test]
    async fn publisher_sends_state_on_every_change_and_providers_only_back_in_idle() {
        let (service, _rx, state) = service(CallerClass::Window);
        let watched = state.subscribe();
        let (server, client) = connect(service).await;
        let iface = server
            .object_server()
            .interface::<_, Service>(OBJECT_PATH)
            .await
            .expect("interfaz");
        let mut stream = MessageStream::from(&client);
        let seen = async {
            state.send_replace(State::Thinking);
            let thinking = changed(&mut stream).await;
            state.send_replace(State::Idle);
            let idle = [changed(&mut stream).await, changed(&mut stream).await];
            (thinking, idle)
        };
        let (thinking, idle) = tokio::select! {
            () = publish_changes(iface, watched) => panic!("el publicador terminó"),
            seen = seen => seen,
        };
        assert_eq!(thinking, ["State"]);
        assert_eq!(idle, [vec!["State"], vec!["Providers"]]);
    }
}
