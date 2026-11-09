//! Servidor D-Bus del demonio (F1-U09b, RF-08.4, RNF-04, ADR-02). Las funciones puras las
//! cubre `tests/dbus.rs`; el cableado (señales y propiedades), las pruebas de este archivo, con
//! zbus sobre un par de sockets y sin bus.

use std::io;
use std::os::fd::AsFd;
use std::sync::{Arc, Once};

use tokio::sync::{mpsc, watch};
use zbus::fdo::{self, ConnectionCredentials, DBusProxy};
use zbus::message::Header;
use zbus::names::{BusName, UniqueName};
use zbus::object_server::{InterfaceRef, SignalEmitter};

use dayana_common::dbus_api::{ApprovalWire, KIND_NORMAL, KIND_SUDO, ROLE_ASSISTANT, ROLE_USER};
pub use dayana_common::proc::pidfd_pid;

use crate::agent::TurnError;
use crate::daemon::{self, EnqueueError, Request, StartError, State};
use crate::policy::approval::{ApprovalId, ApprovalKind, ApprovalView, Approvals};
use crate::policy::caller::{CallerClass, DaemonContext, Method, allowed, approver, classify_pid};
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
    /// La misma máquina que usa el turno: `Approve`/`Reject` la responden y `Approval` la publica.
    approvals: Arc<Approvals>,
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
        // Solo al emisor de `SendText`: otra conexión no ve la conversación (F2.6).
        let emitter = match reply_destination(&hdr) {
            Some(destination) => emitter.set_destination(destination),
            None => emitter,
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

    /// Responde que sí. `&self`, no `&mut self`: un `&mut` esperaría al candado de escritura de
    /// zbus mientras `SendText` sigue pendiente, y nadie podría aprobar (R-15).
    /// `true` si esta respuesta resolvió la pendiente; `AccessDenied` si el emisor no puede
    /// contestarla.
    async fn approve(
        &self,
        id: u64,
        #[zbus(header)] hdr: Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
    ) -> fdo::Result<bool> {
        self.respond(Method::Approve, id, true, &hdr, conn).await
    }

    /// Responde que no; mismas reglas que `Approve`.
    async fn reject(
        &self,
        id: u64,
        #[zbus(header)] hdr: Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
    ) -> fdo::Result<bool> {
        self.respond(Method::Reject, id, false, &hdr, conn).await
    }

    /// La pendiente, o `ApprovalWire::default()` si no hay.
    #[zbus(property)]
    fn approval(&self) -> ApprovalWire {
        approval_view(self.approvals.watch().borrow().as_ref())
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
        approvals: Arc<Approvals>,
    ) -> Self {
        Self {
            tx,
            ctx,
            state,
            router,
            approvals,
            #[cfg(test)]
            test_caller: None,
        }
    }

    /// Cuerpo de `Approve` y `Reject`: `check_caller`, el id (0 no existe: `InvalidArgs`),
    /// `approver(clase, id)` (sin `by` → `AccessDenied`) y `Approvals::answer`. El `by` sale de
    /// la clase del emisor, nunca de un argumento (SEC M5 de F2-U04).
    async fn respond(
        &self,
        method: Method,
        id: u64,
        approve: bool,
        hdr: &Header<'_>,
        conn: &zbus::Connection,
    ) -> fdo::Result<bool> {
        let class = self.check_caller(method, hdr, conn).await?;
        let Some(id) = ApprovalId::new(id) else {
            return Err(fdo::Error::InvalidArgs(
                "el id 0 no es una aprobación".into(),
            ));
        };
        let Some(by) = approver(class, id) else {
            tracing::warn!(
                id = id.get(),
                metodo = ?method,
                "una ventana sudo contestó una aprobación ajena"
            );
            return Err(fdo::Error::AccessDenied("emisor no autorizado".into()));
        };
        // `answer` toma un `Mutex` de std un instante y nunca espera: no bloquea a `SendText`.
        Ok(self.approvals.answer(id, by, approve))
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
            return check_sender(method, Some(0), || Some(Ok(0)), |_| Some(class))
                .map_err(|_| fdo::Error::AccessDenied("emisor no autorizado".into()));
        }
        let (pid, verdict) = match hdr.sender() {
            None => (None, Err(SenderDenied("mensaje sin emisor"))),
            Some(sender) => match credentials(conn, sender).await {
                Ok(creds) => {
                    let pid = creds.process_id();
                    let fd = creds.process_fd();
                    if fd.is_none() {
                        // Sin pidfd `check_sender` deniega; el aviso sale una sola vez.
                        NO_PIDFD.call_once(|| {
                            tracing::warn!(
                                "el bus no da ProcessFD: se deniega a todos los emisores"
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

/// `PropertiesChanged` de `Approval` al pedirse y al resolverse una aprobación.
pub async fn publish_approval(
    iface: InterfaceRef<Service>,
    mut view: watch::Receiver<Option<ApprovalView>>,
) {
    // `changed` marca la vista como vista; la propiedad lee el valor actual al emitir.
    while view.changed().await.is_ok() {
        // Para el registro: 0 es «ninguna», la resolución de la anterior.
        let id = view.borrow().as_ref().map_or(0, |v| v.id.get());
        let service = iface.get().await;
        let emitter = iface.signal_emitter();
        // Sin este aviso la Isla y `--send` no ven la pendiente y caduca sin respuesta: un reintento.
        if let Err(first) = service.approval_changed(emitter).await {
            tracing::warn!(id, error = %first, "no se pudo publicar Approval: se reintenta");
            if let Err(e) = service.approval_changed(emitter).await {
                tracing::error!(id, error = %e, "no se pudo publicar Approval");
            }
        }
    }
}

/// La vista en el cable: `None` es `ApprovalWire::default()`; el detalle va entero (nadie lo
/// recorta, G2 de F2-U04); `expires_at` satura en `i64::MAX`.
pub fn approval_view(view: Option<&ApprovalView>) -> ApprovalWire {
    let Some(v) = view else {
        return ApprovalWire::default();
    };
    let kind = match v.kind {
        ApprovalKind::Normal => KIND_NORMAL,
        ApprovalKind::Sudo => KIND_SUDO,
    };
    ApprovalWire {
        id: v.id.get(),
        kind: kind.to_owned(),
        title: v.title.clone(),
        detail: v.detail.clone(),
        expires_at: i64::try_from(v.expires_at).unwrap_or(i64::MAX),
    }
}

/// Destino de `Message`: el nombre único del emisor de `SendText`.
fn reply_destination(hdr: &Header<'_>) -> Option<BusName<'static>> {
    // Sin emisor (solo en las pruebas sobre un par de sockets) la señal queda sin destino.
    hdr.sender()
        .map(|sender| BusName::Unique(sender.to_owned()))
}

/// `idle` / `thinking` / `approval`.
pub fn state_str(state: State) -> &'static str {
    match state {
        State::Idle => "idle",
        State::Thinking => "thinking",
        State::Approval => "approval",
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
    classify: impl Fn(u32) -> Option<CallerClass>,
) -> Result<CallerClass, SenderDenied> {
    let pid = pid.ok_or(SenderDenied("el bus no dio el PID del emisor"))?;
    same_process(read_pidfd(), pid)?;
    let class = classify(pid).ok_or(SenderDenied("emisor no reconocido"))?;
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
        // El pidfd es obligatorio (F2.6): sin él no se puede fijar el proceso.
        None => Err(SenderDenied("el bus no dio el pidfd del emisor")),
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

    use tokio_util::sync::CancellationToken;

    use crate::agent::SessionId;
    use crate::daemon::QUEUE_CAP;
    use crate::policy::approval::{ApprovalText, ApprovedBy, Decision, describe};
    use crate::policy::risk::{Reason, Risk};
    use crate::tools::{Action, CommandLine};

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
        let (service, rx, state, _approvals) = service_with_approvals(caller);
        (service, rx, state)
    }

    /// Como `service`, y además la máquina de aprobaciones que comparte con el servicio.
    fn service_with_approvals(
        caller: CallerClass,
    ) -> (
        Service,
        mpsc::Receiver<Request>,
        watch::Sender<State>,
        Arc<Approvals>,
    ) {
        let (tx, rx) = mpsc::channel(QUEUE_CAP);
        let (state_tx, state_rx) = watch::channel(State::Idle);
        let ctx = DaemonContext {
            pid: 1,
            exe: PathBuf::from("/nonexistent/dayana"),
            sudo_windows: HashMap::new(),
        };
        let approvals = Approvals::new();
        let router = Arc::new(Router::new(Vec::new()));
        let mut service = Service::new(tx, ctx, state_rx, router, Arc::clone(&approvals));
        service.test_caller = Some(caller);
        (service, rx, state_tx, approvals)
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
        let mut names: Vec<String> = changed_props(stream).await.into_keys().collect();
        names.sort();
        names
    }

    /// Propiedades (con su valor) del siguiente `PropertiesChanged` de la interfaz.
    async fn changed_props(stream: &mut MessageStream) -> HashMap<String, OwnedVariant> {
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
            return props;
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

    // ---- aprobaciones por D-Bus (F2-U05a, RF-05.4, R-15) ----

    /// La propiedad `Approval` de una variante recibida, con la misma conversión que el proxy.
    fn wire(value: &OwnedVariant) -> ApprovalWire {
        zbus::as_variant::deserialize_for_property(value).expect("(tsssx)")
    }

    /// Texto de una aprobación `Normal` (`UnverifiedCommand`) o `Sudo`, sacado de `describe`.
    fn approval_text(command: &str, why: &str, sudo: bool) -> ApprovalText {
        let action = Action::Command(CommandLine {
            command: command.to_owned(),
            why: String::new(),
        });
        let reason = if sudo {
            Reason::Sudo
        } else {
            Reason::UnverifiedCommand
        };
        describe(&action, &Risk::Confirm(reason), why).expect("el texto cabe")
    }

    /// Espera (con plazo) a que haya una aprobación pendiente y la devuelve.
    async fn pending_view(approvals: &Approvals) -> ApprovalView {
        let mut view = approvals.watch();
        let seen = tokio::time::timeout(WAIT, view.wait_for(Option::is_some))
            .await
            .expect("no apareció ninguna aprobación")
            .expect("la vista se cerró");
        seen.clone().expect("hay vista")
    }

    async fn call_answer(
        client: &zbus::Connection,
        member: &str,
        id: u64,
    ) -> zbus::Result<Message> {
        // Con plazo: si el método entra en pánico, zbus no contesta y la prueba se colgaría.
        let args = (id,);
        let call = client.call_method(None::<&str>, OBJECT_PATH, Some(INTERFACE), member, &args);
        tokio::time::timeout(WAIT, call)
            .await
            .expect("el método no respondió a tiempo")
    }

    fn answered(reply: zbus::Result<Message>) -> bool {
        reply
            .expect("el método respondió")
            .body()
            .deserialize()
            .expect("bool")
    }

    fn is_access_denied(e: &zbus::Error) -> bool {
        matches!(e, zbus::Error::FDO(f) if matches!(**f, fdo::Error::AccessDenied(_)))
    }

    /// Pide una aprobación, deja que `answer` la conteste por D-Bus y devuelve la decisión.
    async fn request_and_answer(
        caller: CallerClass,
        text: ApprovalText,
        member: &str,
    ) -> (Decision, bool) {
        let (service, _rx, _state, approvals) = service_with_approvals(caller);
        let (_server, client) = connect(service).await;
        let cancel = CancellationToken::new();
        let request = approvals.request(text, &cancel);
        let reply = async {
            let view = pending_view(&approvals).await;
            answered(call_answer(&client, member, view.id.get()).await)
        };
        tokio::time::timeout(WAIT, async { tokio::join!(request, reply) })
            .await
            .expect("la aprobación no se resolvió")
    }

    #[tokio::test]
    async fn approve_is_served_while_send_text_is_still_pending() {
        // R-15: con `&mut self`, `Approve` esperaría al candado de escritura de `SendText`.
        let (service, mut rx, _state, approvals) = service_with_approvals(CallerClass::Window);
        let (_server, client) = connect(service).await;
        let worker = async {
            let req = rx.recv().await.expect("petición");
            let cancel = CancellationToken::new();
            let text = approval_text("ls", "", false);
            let decision = approvals.request(text, &cancel).await;
            req.reply
                .send(Ok((SessionId(1), "hecho".to_owned())))
                .expect("responder");
            decision
        };
        let approver = async {
            let view = pending_view(&approvals).await;
            answered(call_answer(&client, "Approve", view.id.get()).await)
        };
        let (sent, decision, resolved) = tokio::time::timeout(WAIT, async {
            tokio::join!(call_send_text(&client, "borra"), worker, approver)
        })
        .await
        .expect("Approve no se atendió mientras SendText seguía pendiente (R-15)");
        assert!(resolved, "Approve debía resolver la pendiente");
        let id: u64 = sent.expect("SendText").body().deserialize().expect("u64");
        assert_eq!(id, 1);
        assert!(matches!(
            decision,
            Decision::Approved {
                by: ApprovedBy::Window,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn approve_from_the_island_reaches_approvals_with_by_island() {
        let text = approval_text("ls", "", false);
        let (decision, resolved) = request_and_answer(CallerClass::Island, text, "Approve").await;
        assert!(resolved);
        assert!(matches!(
            decision,
            Decision::Approved {
                by: ApprovedBy::Island,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn approve_from_a_window_reaches_approvals_with_by_window() {
        let text = approval_text("ls", "", false);
        let (decision, resolved) = request_and_answer(CallerClass::Window, text, "Approve").await;
        assert!(resolved);
        assert!(matches!(
            decision,
            Decision::Approved {
                by: ApprovedBy::Window,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn reject_from_a_window_gives_rejected() {
        let text = approval_text("ls", "", false);
        let (decision, resolved) = request_and_answer(CallerClass::Window, text, "Reject").await;
        assert!(resolved);
        assert_eq!(decision, Decision::Rejected);
    }

    #[tokio::test]
    async fn the_sudo_window_with_its_own_id_approves_a_sudo_approval() {
        // Control positivo de la prueba siguiente. La primera aprobación tiene el id 1.
        let id = ApprovalId::new(1).expect("1 no es 0");
        let text = approval_text("sudo apt-get update", "", true);
        let (decision, resolved) =
            request_and_answer(CallerClass::SudoWindow(id), text, "Approve").await;
        assert!(resolved);
        assert!(matches!(
            decision,
            Decision::Approved {
                by: ApprovedBy::SudoWindow,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn the_sudo_window_of_another_id_is_denied_and_the_pending_stays() {
        let other = ApprovalId::new(2).expect("2 no es 0");
        let (service, _rx, _state, approvals) =
            service_with_approvals(CallerClass::SudoWindow(other));
        let (_server, client) = connect(service).await;
        let cancel = CancellationToken::new();
        let text = approval_text("sudo apt-get update", "", true);
        let request = approvals.request(text, &cancel);
        let attempt = async {
            let before = pending_view(&approvals).await;
            assert_eq!(before.id.get(), 1);
            for member in ["Approve", "Reject"] {
                let e = call_answer(&client, member, before.id.get())
                    .await
                    .expect_err("una ventana de otro id no contesta");
                assert!(is_access_denied(&e), "{member}: {e:?}");
            }
            assert_eq!(approvals.watch().borrow().as_ref(), Some(&before));
            cancel.cancel();
        };
        let (decision, ()) = tokio::time::timeout(WAIT, async { tokio::join!(request, attempt) })
            .await
            .expect("la prueba no terminó");
        assert_eq!(decision, Decision::Cancelled, "nadie la había resuelto");
    }

    #[tokio::test]
    async fn an_unrecognized_sender_cannot_approve_or_reject_and_the_pending_stays() {
        // CC-03.3: sin `test_caller`, `check_caller` hace la comprobación real; en el par de
        // sockets no hay emisor ni credenciales, como con un proceso que no se reconoce.
        let (mut service, _rx, _state, approvals) = service_with_approvals(CallerClass::Window);
        service.test_caller = None;
        let (_server, client) = connect(service).await;
        let cancel = CancellationToken::new();
        let request = approvals.request(approval_text("ls", "", false), &cancel);
        let attempt = async {
            let before = pending_view(&approvals).await;
            for member in ["Approve", "Reject"] {
                let e = call_answer(&client, member, before.id.get())
                    .await
                    .expect_err("un emisor no reconocido no contesta");
                assert!(is_access_denied(&e), "{member}: {e:?}");
                assert_eq!(
                    approvals.watch().borrow().as_ref(),
                    Some(&before),
                    "{member}"
                );
            }
            cancel.cancel();
        };
        let (decision, ()) = tokio::time::timeout(WAIT, async { tokio::join!(request, attempt) })
            .await
            .expect("la prueba no terminó");
        assert_eq!(decision, Decision::Cancelled, "nadie la había aprobado");
    }

    #[tokio::test]
    async fn approve_from_the_island_on_a_sudo_approval_changes_nothing() {
        // SEC M5: el `by` lo pone el demonio según el emisor; la Isla no puede aprobar un `sudo`.
        let (service, _rx, _state, approvals) = service_with_approvals(CallerClass::Island);
        let (_server, client) = connect(service).await;
        let cancel = CancellationToken::new();
        let text = approval_text("sudo apt-get update", "", true);
        let request = approvals.request(text, &cancel);
        let attempt = async {
            let before = pending_view(&approvals).await;
            for member in ["Approve", "Reject"] {
                let resolved = answered(call_answer(&client, member, before.id.get()).await);
                assert!(!resolved, "{member} de la Isla no debía resolver un sudo");
                assert_eq!(
                    approvals.watch().borrow().as_ref(),
                    Some(&before),
                    "{member}"
                );
            }
            cancel.cancel();
        };
        let (decision, ()) = tokio::time::timeout(WAIT, async { tokio::join!(request, attempt) })
            .await
            .expect("la prueba no terminó");
        assert_eq!(
            decision,
            Decision::Cancelled,
            "la pendiente siguió viva hasta cancelarla"
        );
    }

    #[tokio::test]
    async fn answering_a_stale_or_zero_id_is_not_a_resolution() {
        let (service, _rx, _state, approvals) = service_with_approvals(CallerClass::Window);
        let (_server, client) = connect(service).await;
        // Sin ninguna pendiente: `false`, no un error (la ventana dirá «caducó»).
        assert!(!answered(call_answer(&client, "Approve", 41).await));
        // El 0 es «ninguna»: nunca es un id real.
        let e = call_answer(&client, "Approve", 0).await.expect_err("id 0");
        assert!(
            matches!(&e, zbus::Error::FDO(f) if matches!(**f, fdo::Error::InvalidArgs(_))),
            "{e:?}"
        );
        assert!(approvals.watch().borrow().is_none());
    }

    #[tokio::test]
    async fn approval_property_changes_are_emitted_on_request_and_on_resolve() {
        let (service, _rx, _state, approvals) = service_with_approvals(CallerClass::Window);
        let watched = approvals.watch();
        let (server, client) = connect(service).await;
        let iface = server
            .object_server()
            .interface::<_, Service>(OBJECT_PATH)
            .await
            .expect("interfaz");
        let mut stream = MessageStream::from(&client);
        let cancel = CancellationToken::new();
        let request = approvals.request(approval_text("ls", "", false), &cancel);
        let seen = async {
            let mut asked = changed_props(&mut stream).await;
            let shown = wire(&asked.remove("Approval").expect("la propiedad Approval"));
            assert!(asked.is_empty(), "solo Approval cambió: {asked:?}");
            assert_eq!(shown.id, 1);
            assert_eq!(shown.kind, KIND_NORMAL);
            assert_eq!(shown.title, "Ejecutar un comando");
            assert!(shown.detail.contains("ls"), "{shown:?}");
            assert!(shown.expires_at > 0, "expires_at es tiempo Unix: {shown:?}");
            assert!(answered(call_answer(&client, "Approve", shown.id).await));
            let mut resolved = changed_props(&mut stream).await;
            let none = wire(&resolved.remove("Approval").expect("la propiedad Approval"));
            assert_eq!(none, ApprovalWire::default());
        };
        tokio::select! {
            () = publish_approval(iface, watched) => panic!("el publicador terminó"),
            (_, ()) = async { tokio::join!(request, seen) } => {},
            () = tokio::time::sleep(WAIT) => panic!("no llegaron los dos PropertiesChanged"),
        }
    }

    #[tokio::test]
    async fn a_detail_of_about_9_5_kb_crosses_the_approval_property_whole() {
        // G2 de F2-U04: ni D-Bus ni la propiedad recortan la parte del demonio (A1).
        let (service, _rx, _state, approvals) = service_with_approvals(CallerClass::Window);
        let (_server, client) = connect(service).await;
        let cancel = CancellationToken::new();
        // 8 KiB de acción (el tope) más 300 caracteres de `why` de 2 bytes cada uno.
        let command = "a".repeat(8 * 1024 - "Comando: ".len());
        let text = approval_text(&command, &"ñ".repeat(300), false);
        assert!(text.detail().len() > 8 * 1024, "{}", text.detail().len());
        let expected = text.detail().to_owned();
        let request = approvals.request(text, &cancel);
        let read = async {
            pending_view(&approvals).await;
            let reply = client
                .call_method(
                    None::<&str>,
                    OBJECT_PATH,
                    Some("org.freedesktop.DBus.Properties"),
                    "Get",
                    &(INTERFACE, "Approval"),
                )
                .await
                .expect("Get Approval");
            let value: OwnedVariant = reply.body().deserialize().expect("variante");
            let shown = wire(&value);
            assert_eq!(shown.detail, expected, "el detalle debía llegar entero");
            assert_eq!(shown.detail.len(), expected.len());
            cancel.cancel();
        };
        tokio::time::timeout(WAIT, async { tokio::join!(request, read) })
            .await
            .expect("la prueba no terminó");
    }

    #[tokio::test]
    async fn message_goes_only_to_the_sender_of_send_text() {
        let (service, mut rx, _state) = service(CallerClass::Window);
        let (_server, client) = connect(service).await;
        let mut stream = MessageStream::from(&client);
        // Llamada con emisor: la conexión de prueba no tiene bus que le dé nombre único.
        let call = Message::method_call(OBJECT_PATH, "SendText")
            .interface(INTERFACE)
            .sender(":1.77")
            .build(&("hola", false))
            .expect("mensaje");
        let worker = async {
            let req = rx.recv().await.expect("petición");
            req.reply
                .send(Ok((SessionId(3), "hecha".to_owned())))
                .expect("responder");
        };
        let (sent, ()) = tokio::join!(client.send(&call), worker);
        sent.expect("enviar");
        for _ in 0..2 {
            let msg = next(&mut stream).await;
            assert_eq!(msg.message_type(), Type::Signal);
            let destination = msg.header().destination().map(|d| d.to_string());
            assert_eq!(destination.as_deref(), Some(":1.77"), "Message sin destino");
        }
    }
}
