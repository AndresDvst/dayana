//! Servidor D-Bus del demonio (F1-U09b, RF-08.4, RNF-04, ADR-02). Las funciones puras las
//! cubre `tests/dbus.rs`; el cableado (señales y propiedades), las pruebas de este archivo, con
//! zbus sobre un par de sockets y sin bus.

use std::future::{pending, poll_fn};
use std::io;
use std::os::fd::AsFd;
use std::pin::{Pin, pin};
use std::sync::{Arc, Mutex, MutexGuard, Once};
use std::task::{Context, Poll, ready};
use std::time::{Duration, Instant};

use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;
use zbus::export::futures_core::Stream;
use zbus::fdo::{self, ConnectionCredentials, DBusProxy, NameOwnerChangedStream};
use zbus::message::Header;
use zbus::names::{BusName, UniqueName};
use zbus::object_server::{InterfaceRef, SignalEmitter};

use dayana_common::dbus_api::{ApprovalWire, ROLE_ASSISTANT, ROLE_USER};
pub use dayana_common::proc::pidfd_pid;

use crate::agent::TurnChannel;
use crate::agent::TurnError;
use crate::daemon::{
    self, EnqueueError, Request, StartError, State, TurnSlot, TurnState, VoiceLink, VoiceState,
};
use crate::policy::approval::{ApprovalId, ApprovalView, Approvals};
#[cfg(test)]
use crate::policy::caller::SudoSlot;
use crate::policy::caller::{
    CallerClass, DaemonContext, Method, allowed, approver, classify_pid, may_read_sudo_request,
};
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
    state: watch::Receiver<TurnState>,
    router: Arc<Router>,
    /// La misma máquina que usa el turno: `Approve`/`Reject` la responden y `Approval` la publica.
    approvals: Arc<Approvals>,
    /// El token del turno en curso, que publica el trabajador y cancela `Cancel()`.
    slot: Arc<TurnSlot>,
    /// Token de cierre del demonio: padre del de cada petición.
    shutdown: CancellationToken,
    /// Lo que comparte con el controlador de voz: estado, silencio, transcripción y aviso de `Cancel()`.
    voice: Arc<VoiceLink>,
    /// Ritmo de los avisos «emisor denegado»: un emisor insistente no llena el registro.
    deny_log: Mutex<DenyLimiter>,
    /// Solo en las pruebas unitarias: la clase del emisor, porque su conexión no tiene un bus
    /// que dé credenciales. No existe en el binario.
    #[cfg(test)]
    test_caller: Option<CallerClass>,
    /// Solo en las pruebas unitarias: cancelarlo simula que desaparece el emisor de `SendText`
    /// (el par de sockets no tiene bus, así que no hay `NameOwnerChanged`). Siempre es `Some`; el
    /// `Option` solo evita que el resto de `sender_gone` sea inalcanzable en las pruebas.
    #[cfg(test)]
    test_gone: Option<CancellationToken>,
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
        let (reply, request_cancel) = daemon::enqueue(
            &self.tx,
            &self.shutdown,
            &text,
            new_session,
            TurnChannel::Text,
        )
        .map_err(|e| {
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
                // Durante el cierre es lo previsto; sin cierre, el trabajador murió.
                EnqueueError::Closed if self.shutdown.is_cancelled() => {
                    tracing::info!("Dayana se está cerrando: petición rechazada")
                }
                EnqueueError::Closed => {
                    tracing::error!("la cola está cerrada: petición rechazada")
                }
            }
            enqueue_error_to_dbus(e)
        })?;
        let outcome = tokio::select! {
            // Si la respuesta ya está, no hay nada que cancelar.
            biased;
            outcome = reply => outcome,
            () = self.sender_gone(&hdr, conn) => {
                // Nadie espera ya la respuesta: el turno acaba con su marcador.
                request_cancel.cancel();
                tracing::info!("el emisor de SendText se desconectó: turno cancelado");
                return Err(fdo::Error::Failed("el emisor se desconectó".into()));
            }
        };
        let (session, answer) = match outcome {
            Ok(Ok(done)) => done,
            Ok(Err(e)) => return Err(turn_error_to_dbus(&e)),
            // Al cerrar, el trabajador descarta la cola sin responder: no es un fallo.
            Err(_) if self.shutdown.is_cancelled() => {
                return Err(enqueue_error_to_dbus(EnqueueError::Closed));
            }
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

    /// Cancela el turno en curso («Dayana, para»). `&self` por la misma razón que `Approve` (R-15).
    /// `true` si había un turno publicado al que cancelar. `false` no es un error ni quiere decir
    /// «ya está parado»: también sale con la respuesta ya lista o entre dos peticiones de la cola.
    /// Solo la Isla y la ventana pueden llamarlo; cancelar nunca aprueba nada (la aprobación
    /// pendiente pasa a `Cancelled`).
    async fn cancel(
        &self,
        #[zbus(header)] hdr: Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
    ) -> fdo::Result<bool> {
        self.check_caller(Method::Cancel, &hdr, conn).await?;
        // La voz se entera aunque no esté esperando: el `watch` guarda el aviso (U07b lo consume).
        self.voice.cancel();
        // Solo el turno en curso: ni el token de cierre ni la cola (F2.9).
        let cancelled = self.slot.cancel();
        if cancelled {
            tracing::info!("turno cancelado por Cancel()");
        } else {
            tracing::info!("Cancel sin turno en curso");
        }
        Ok(cancelled)
    }

    /// Silencia o reactiva la escucha (RF-08.2). Solo la Isla y la ventana; no se guarda entre
    /// reinicios.
    async fn set_muted(
        &self,
        muted: bool,
        #[zbus(header)] hdr: Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
    ) -> fdo::Result<()> {
        self.check_caller(Method::SetMuted, &hdr, conn).await?;
        self.voice.set_muted(muted);
        // Sin datos del emisor (RF-08.3): solo qué cambió.
        if muted {
            tracing::info!("voz silenciada por SetMuted");
        } else {
            tracing::info!("voz reactivada por SetMuted");
        }
        Ok(())
    }

    /// Para la ventana `sudo` (F2-U11): `(comando exacto, explicación, paquetes)` de su `id`. Solo
    /// la ventana de ese mismo `id`, y con la ranura suya; si no, `AccessDenied`, sin decir si el id
    /// existe.
    async fn get_sudo_request(
        &self,
        id: u64,
        #[zbus(header)] hdr: Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
    ) -> fdo::Result<(String, String, Vec<String>)> {
        let class = self
            .check_caller(Method::GetSudoRequest, &hdr, conn)
            .await?;
        let Some(id) = ApprovalId::new(id) else {
            return Err(fdo::Error::InvalidArgs(
                "el id 0 no es una aprobación".into(),
            ));
        };
        let request = may_read_sudo_request(class, id)
            .then(|| self.ctx.sudo.request(id))
            .flatten();
        let Some(request) = request else {
            tracing::warn!(
                id = id.get(),
                "una ventana sudo pidió una petición ajena o vacía"
            );
            return Err(fdo::Error::AccessDenied("emisor no autorizado".into()));
        };
        // Sin ambigüedad: la validación rechaza argumentos con espacios, comillas o controles.
        Ok((
            request.argv().join(" "),
            request.why().to_owned(),
            request.packages().to_vec(),
        ))
    }

    /// La pendiente, o `ApprovalWire::default()` si no hay.
    #[zbus(property)]
    fn approval(&self) -> ApprovalWire {
        self.approvals
            .watch()
            .borrow()
            .as_ref()
            .map_or_else(ApprovalWire::default, ApprovalWire::from)
    }

    #[zbus(property)]
    fn state(&self) -> String {
        let (turn, voice) = (*self.state.borrow(), self.voice.current_state());
        state_str(daemon::combined(turn, voice)).to_owned()
    }

    /// Lo último que la voz entendió, saneado y de 500 caracteres como mucho.
    #[zbus(property)]
    fn transcript(&self) -> String {
        self.voice.transcript().borrow().clone()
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
    // shortcut: 8 parámetros al añadir `voice`; agrupar en una estructura de arranque si crece.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        tx: mpsc::Sender<Request>,
        ctx: DaemonContext,
        state: watch::Receiver<TurnState>,
        router: Arc<Router>,
        approvals: Arc<Approvals>,
        slot: Arc<TurnSlot>,
        shutdown: CancellationToken,
        voice: Arc<VoiceLink>,
    ) -> Self {
        Self {
            tx,
            ctx,
            state,
            router,
            approvals,
            slot,
            shutdown,
            voice,
            deny_log: Mutex::new(DenyLimiter::default()),
            #[cfg(test)]
            test_caller: None,
            #[cfg(test)]
            test_gone: Some(CancellationToken::new()),
        }
    }

    /// El resumen de los avisos de denegación suprimidos que aún no se registró; `main` lo vuelca
    /// al cerrar, porque no esperaría a la ventana siguiente.
    pub fn take_deny_summary(&self) -> Option<String> {
        self.deny_lock()
            .take_summary()
            .map(|suppressed| format!("al cerrar: {suppressed}"))
    }

    fn deny_lock(&self) -> MutexGuard<'_, DenyLimiter> {
        daemon::lock_recovering(&self.deny_log, "de los avisos de denegación")
    }

    /// Termina cuando desaparece el emisor del mensaje `hdr` (`NameOwnerChanged` de su nombre
    /// único, vía `wait_sender_gone`). Sin emisor, no termina nunca.
    pub async fn sender_gone(&self, hdr: &Header<'_>, conn: &zbus::Connection) {
        // En las pruebas no hay bus: suscribirse mandaría `AddMatch` al otro extremo del par.
        #[cfg(test)]
        if let Some(gone) = &self.test_gone {
            gone.cancelled().await;
            return;
        }
        // shortcut: el adaptador real OwnerChanges/owner_changes solo se prueba a mano (G3 con dbus-run-session); añadir prueba de integración con dbus-daemon si se automatiza
        let Some(sender) = hdr.sender() else {
            return pending().await;
        };
        match owner_changes(conn, sender).await {
            Ok(Some(events)) => wait_sender_gone(events, sender.as_str()).await,
            Ok(None) => {}
            // Falla abierto solo para la cancelación: el turno sigue hasta acabar o hasta
            // `Cancel()`, y ningún permiso depende de esta vigilancia.
            Err(e) => {
                tracing::warn!(error = %e, "no se pudo vigilar al emisor de SendText: el turno no se cancelará si el cliente se va");
                pending().await
            }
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
            let warning =
                deny_warning(&mut self.deny_lock(), Instant::now(), pid, method, reason.0);
            match warning {
                Some(text) => tracing::warn!("{text}"),
                // Con `DAYANA_DEBUG` no se pierde el rastro de lo que el límite suprime.
                None => tracing::debug!(
                    pid,
                    metodo = ?method,
                    motivo = reason.0,
                    "emisor denegado (aviso suprimido por el límite)"
                ),
            }
            fdo::Error::AccessDenied("emisor no autorizado".into())
        })
    }
}

/// Un `NameOwnerChanged` ya reducido a lo que importa.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnerChange {
    /// El nombre cuyo dueño cambió.
    pub name: String,
    /// `None` si el nombre se quedó sin dueño.
    pub new_owner: Option<String>,
}

/// Termina cuando `events` anuncia que `sender` se quedó sin dueño; ignora otros nombres y los
/// cambios con nuevo dueño. Si el flujo se agota, no termina (el bus cayó: lo trata `main`).
pub async fn wait_sender_gone<S>(events: S, sender: &str)
where
    S: Stream<Item = OwnerChange>,
{
    let mut events = pin!(events);
    while let Some(change) = poll_fn(|cx| events.as_mut().poll_next(cx)).await {
        if change.name == sender && change.new_owner.as_deref().is_none_or(str::is_empty) {
            return;
        }
    }
    pending().await
}

/// Se suscribe al `NameOwnerChanged` de `sender`; `None` si ya se había ido.
async fn owner_changes(
    conn: &zbus::Connection,
    sender: &UniqueName<'_>,
) -> zbus::Result<Option<OwnerChanges>> {
    let bus = DBusProxy::new(conn).await?;
    let events = bus
        .receive_name_owner_changed_with_args(&[(0, sender.as_str())])
        .await?;
    // Después de suscribirse: si se fue antes, su `NameOwnerChanged` ya no llegará.
    if !bus.name_has_owner(sender.into()).await? {
        return Ok(None);
    }
    Ok(Some(OwnerChanges(events)))
}

/// `NameOwnerChanged` del bus reducido a `OwnerChange`.
struct OwnerChanges(NameOwnerChangedStream);

impl Stream for OwnerChanges {
    type Item = OwnerChange;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<OwnerChange>> {
        loop {
            let Some(signal) = ready!(Pin::new(&mut self.0).poll_next(cx)) else {
                return Poll::Ready(None);
            };
            match signal.args() {
                Ok(args) => {
                    return Poll::Ready(Some(OwnerChange {
                        name: args.name().to_string(),
                        new_owner: args.new_owner().as_ref().map(ToString::to_string),
                    }));
                }
                // Uno ilegible no dice si el emisor se fue: se espera al siguiente.
                Err(e) => tracing::warn!(error = %e, "NameOwnerChanged ilegible; se ignora"),
            }
        }
    }
}

/// Límite de avisos de denegación por ventana de un minuto (SEC B1 de F2-U05a).
pub const DENY_WARN_PER_WINDOW: u32 = 5;
/// Duración de la ventana del limitador.
pub const DENY_WARN_WINDOW: std::time::Duration = std::time::Duration::from_secs(60);
/// PID y métodos distintos que nombra, como mucho, el resumen de lo suprimido.
pub const DENY_SUMMARY_LIST: usize = 8;

/// Qué hacer con el aviso de una denegación.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DenyWarn {
    /// Registrar el aviso normal.
    Log,
    /// No registrar nada; se cuenta como suprimido.
    Skip,
    /// Empieza una ventana nueva y en la anterior se suprimieron avisos: registrar un solo
    /// resumen. La denegación actual cuenta como el primer aviso de la ventana nueva y no se
    /// registra aparte.
    Summary(Suppressed),
}

/// Lo suprimido en una ventana: cuántas denegaciones y, de ellas, los PID (`None` si el bus no
/// lo dio) y métodos distintos, como mucho `DENY_SUMMARY_LIST` de cada uno. Acotado: un emisor
/// que cambia de PID no hace crecer la memoria; las denegaciones de PID que ya no caben se
/// cuentan en `unlisted`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Suppressed {
    pub count: u32,
    pub pids: Vec<Option<u32>>,
    pub unlisted: u32,
    /// Hay 4 métodos: nunca se llena.
    pub methods: Vec<Method>,
}

impl Suppressed {
    fn record(&mut self, pid: Option<u32>, method: Method) {
        self.count = self.count.saturating_add(1);
        if !self.pids.contains(&pid) {
            if self.pids.len() < DENY_SUMMARY_LIST {
                self.pids.push(pid);
            } else {
                self.unlisted = self.unlisted.saturating_add(1);
            }
        }
        if !self.methods.contains(&method) && self.methods.len() < DENY_SUMMARY_LIST {
            self.methods.push(method);
        }
    }
}

impl std::fmt::Display for Suppressed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let pids: Vec<String> = self.pids.iter().map(|&p| pid_text(p)).collect();
        let methods: Vec<String> = self.methods.iter().map(|m| format!("{m:?}")).collect();
        write!(
            f,
            "se suprimieron {} avisos de emisor denegado (PID: {}",
            self.count,
            pids.join(", ")
        )?;
        if self.unlisted > 0 {
            write!(f, " y {} más", self.unlisted)?;
        }
        write!(f, "; métodos: {})", methods.join(", "))
    }
}

fn pid_text(pid: Option<u32>) -> String {
    pid.map_or_else(|| "desconocido".to_owned(), |p| p.to_string())
}

/// Limitador de `warn!`: hasta `DENY_WARN_PER_WINDOW` avisos por ventana de `DENY_WARN_WINDOW`,
/// contada desde el primer aviso; los demás se suprimen y se resumen al abrirse la ventana
/// siguiente (o al cerrar el demonio, con `take_summary`). Pura: recibe el instante, no lo lee.
// shortcut: límite global y no por emisor; pasar a por-emisor si aparece abuso
#[derive(Debug, Default)]
pub struct DenyLimiter {
    window_start: Option<Instant>,
    logged: u32,
    suppressed: Suppressed,
}

impl DenyLimiter {
    /// Decide qué hacer con la denegación de `pid` en `method` ocurrida en `now`.
    pub fn check(&mut self, now: Instant, pid: Option<u32>, method: Method) -> DenyWarn {
        let expired = self
            .window_start
            .is_none_or(|start| now.saturating_duration_since(start) >= DENY_WARN_WINDOW);
        if expired {
            self.window_start = Some(now);
            self.logged = 1;
            return match self.take_summary() {
                None => DenyWarn::Log,
                Some(suppressed) => DenyWarn::Summary(suppressed),
            };
        }
        if self.logged < DENY_WARN_PER_WINDOW {
            self.logged += 1;
            DenyWarn::Log
        } else {
            self.suppressed.record(pid, method);
            DenyWarn::Skip
        }
    }

    /// Lo suprimido aún sin resumir, si hay algo; lo vacía.
    pub fn take_summary(&mut self) -> Option<Suppressed> {
        (self.suppressed.count > 0).then(|| std::mem::take(&mut self.suppressed))
    }
}

/// El texto del `warn!` de una denegación, según el limitador; `None` si se suprime. Es lo que
/// usa `check_caller`: sin datos del mensaje, solo el PID, el método y el motivo fijo.
pub fn deny_warning(
    limiter: &mut DenyLimiter,
    now: Instant,
    pid: Option<u32>,
    method: Method,
    reason: &str,
) -> Option<String> {
    let line = format!(
        "emisor denegado: PID {}, método {method:?}, motivo: {reason}",
        pid_text(pid)
    );
    match limiter.check(now, pid, method) {
        DenyWarn::Log => Some(line),
        DenyWarn::Skip => None,
        DenyWarn::Summary(suppressed) => {
            Some(format!("{line}; en la ventana anterior {suppressed}"))
        }
    }
}

/// Lo que se espera a `GetConnectionCredentials`: un bus que no contesta no deja colgado el método
/// que se está comprobando (G2 de F2, R B5).
const CREDENTIALS_TIMEOUT: Duration = Duration::from_secs(2);

/// Las credenciales del emisor. Si el bus no contesta a tiempo es un error, y el emisor se deniega:
/// falla cerrado.
async fn credentials(
    conn: &zbus::Connection,
    sender: &UniqueName<'_>,
) -> fdo::Result<ConnectionCredentials> {
    let ask = async {
        DBusProxy::new(conn)
            .await?
            .get_connection_credentials(sender.into())
            .await
    };
    match tokio::time::timeout(CREDENTIALS_TIMEOUT, ask).await {
        Ok(answer) => answer,
        Err(_) => Err(fdo::Error::TimedOut(format!(
            "GetConnectionCredentials no contestó en {} s",
            CREDENTIALS_TIMEOUT.as_secs()
        ))),
    }
}

/// `PropertiesChanged` de `State` (el combinado) cuando cambia el turno o la voz, y de `Providers`
/// cuando el turno vuelve a `Idle` (tras cada turno, que es cuando cambian los enfriamientos).
/// Termina cuando se suelta el emisor del turno; si se suelta el de la voz, sigue con el turno solo.
pub async fn publish_changes(
    iface: InterfaceRef<Service>,
    mut state: watch::Receiver<TurnState>,
    mut voice: watch::Receiver<VoiceState>,
) {
    let mut voice_open = true;
    loop {
        let idle = tokio::select! {
            turn = state.changed() => {
                if turn.is_err() {
                    break;
                }
                *state.borrow_and_update() == TurnState::Idle
            }
            seen = voice.changed(), if voice_open => {
                if seen.is_err() {
                    // Lo tiene el `VoiceLink` del servicio: en el demonio no debería pasar nunca.
                    tracing::error!("se cerró el estado de la voz: State solo sigue al turno");
                    voice_open = false;
                    continue;
                }
                false
            }
        };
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

/// `PropertiesChanged` de `Transcript` cada vez que la voz la escribe (la isla de F4 la muestra).
pub async fn publish_transcript(iface: InterfaceRef<Service>, mut text: watch::Receiver<String>) {
    while text.changed().await.is_ok() {
        let service = iface.get().await;
        if let Err(e) = service.transcript_changed(iface.signal_emitter()).await {
            tracing::warn!(error = %e, "no se pudo publicar Transcript");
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

/// La vista en el cable; el detalle va entero (nadie lo recorta, G2 de F2-U04) y `expires_at` satura
/// en `i64::MAX`. Sin aprobación pendiente, el cable lleva `ApprovalWire::default()`.
impl From<&ApprovalView> for ApprovalWire {
    fn from(v: &ApprovalView) -> Self {
        ApprovalWire {
            id: v.id.get(),
            kind: v.kind.as_wire().to_owned(),
            title: v.title.clone(),
            detail: v.detail.clone(),
            // Solo falla pasado `i64::MAX` segundos Unix (y `request` ya satura al sumar el plazo):
            // saturar dice «aún no caduca», que es verdad, y el plazo real lo aplica `Approvals`, no
            // la isla.
            expires_at: i64::try_from(v.expires_at).unwrap_or(i64::MAX),
        }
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
        State::Listening => "listening",
        State::Speaking => "speaking",
        State::Muted => "muted",
        State::PausedLocked => "paused_locked",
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
    // Este binario de pruebas no barre (`reaper::sweep`): lanzar sin el registro no le quita un
    // hijo a nadie.
    #![allow(clippy::disallowed_methods)]

    use super::*;
    use dayana_common::dbus_api::KIND_NORMAL;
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
    fn service(
        caller: CallerClass,
    ) -> (Service, mpsc::Receiver<Request>, watch::Sender<TurnState>) {
        let (service, rx, state, _approvals) = service_with_approvals(caller);
        (service, rx, state)
    }

    /// Como `service`, y además la máquina de aprobaciones que comparte con el servicio.
    fn service_with_approvals(
        caller: CallerClass,
    ) -> (
        Service,
        mpsc::Receiver<Request>,
        watch::Sender<TurnState>,
        Arc<Approvals>,
    ) {
        let (service, rx, state, approvals, _voice) = build(Some(caller));
        (service, rx, state, approvals)
    }

    /// Como `service`, y además lo que el servicio comparte con la voz.
    fn service_with_voice(
        caller: Option<CallerClass>,
    ) -> (
        Service,
        mpsc::Receiver<Request>,
        watch::Sender<TurnState>,
        Arc<VoiceLink>,
    ) {
        let (service, rx, state, _approvals, voice) = build(caller);
        (service, rx, state, voice)
    }

    /// `caller` en `None` es un emisor que no se reconoce (sin credenciales en el par de sockets).
    fn build(
        caller: Option<CallerClass>,
    ) -> (
        Service,
        mpsc::Receiver<Request>,
        watch::Sender<TurnState>,
        Arc<Approvals>,
        Arc<VoiceLink>,
    ) {
        let (tx, rx) = mpsc::channel(QUEUE_CAP);
        let (state_tx, state_rx) = watch::channel(TurnState::Idle);
        let approvals = Approvals::new();
        let ctx = DaemonContext {
            pid: 1,
            exe: PathBuf::from("/nonexistent/dayana"),
            sudo: SudoSlot::new(Arc::clone(&approvals)),
        };
        let router = Arc::new(Router::new(Vec::new()));
        let slot = Arc::new(TurnSlot::default());
        let voice = VoiceLink::new();
        let mut service = Service::new(
            tx,
            ctx,
            state_rx,
            router,
            Arc::clone(&approvals),
            slot,
            CancellationToken::new(),
            Arc::clone(&voice),
        );
        service.test_caller = caller;
        (service, rx, state_tx, approvals, voice)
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
        let voice_rx = watch::channel(VoiceState::Idle).1;
        let (server, client) = connect(service).await;
        let iface = server
            .object_server()
            .interface::<_, Service>(OBJECT_PATH)
            .await
            .expect("interfaz");
        let mut stream = MessageStream::from(&client);
        let seen = async {
            state.send_replace(TurnState::Thinking);
            let thinking = changed(&mut stream).await;
            state.send_replace(TurnState::Idle);
            let idle = [changed(&mut stream).await, changed(&mut stream).await];
            (thinking, idle)
        };
        let (thinking, idle) = tokio::select! {
            () = publish_changes(iface, watched, voice_rx) => panic!("el publicador terminó"),
            seen = seen => seen,
        };
        assert_eq!(thinking, ["State"]);
        assert_eq!(idle, [vec!["State"], vec!["Providers"]]);
    }

    // ---- dos canales (F3-U07a, RF-03.4, RF-08.2) ----

    async fn call_set_muted(client: &zbus::Connection, muted: bool) -> zbus::Result<Message> {
        let args = (muted,);
        let call = client.call_method(
            None::<&str>,
            OBJECT_PATH,
            Some(INTERFACE),
            "SetMuted",
            &args,
        );
        tokio::time::timeout(WAIT, call)
            .await
            .expect("SetMuted no respondió a tiempo")
    }

    #[tokio::test]
    async fn set_muted_from_the_island_or_the_window_changes_the_watch() {
        for caller in [CallerClass::Island, CallerClass::Window] {
            let (service, _rx, _state, voice) = service_with_voice(Some(caller));
            let (_server, client) = connect(service).await;
            assert!(!*voice.muted().borrow(), "empieza sin silenciar");
            call_set_muted(&client, true)
                .await
                .unwrap_or_else(|e| panic!("{caller:?}: {e:?}"));
            assert!(
                *voice.muted().borrow(),
                "{caller:?}: debía quedar silenciada"
            );
            call_set_muted(&client, false)
                .await
                .expect("SetMuted false");
            assert!(!*voice.muted().borrow(), "{caller:?}: debía reactivarse");
        }
    }

    #[tokio::test]
    async fn set_muted_from_the_sudo_window_or_an_unknown_sender_is_denied_and_changes_nothing() {
        for caller in [
            Some(CallerClass::SudoWindow(ApprovalId::new(7).expect("id"))),
            None,
        ] {
            let (service, _rx, _state, voice) = service_with_voice(caller);
            let (_server, client) = connect(service).await;
            let e = call_set_muted(&client, true).await.expect_err("denegado");
            assert!(is_access_denied(&e), "{caller:?}: {e:?}");
            assert!(!*voice.muted().borrow(), "{caller:?}: no debía cambiar");
        }
    }

    #[tokio::test]
    async fn transcript_property_shows_what_the_voice_wrote() {
        let (service, _rx, _state, voice) = service_with_voice(Some(CallerClass::Window));
        let (_server, client) = connect(service).await;
        let get = |client: zbus::Connection| async move {
            let reply = client
                .call_method(
                    None::<&str>,
                    OBJECT_PATH,
                    Some("org.freedesktop.DBus.Properties"),
                    "Get",
                    &(INTERFACE, "Transcript"),
                )
                .await
                .expect("Get");
            let value: OwnedVariant = reply.body().deserialize().expect("variante");
            String::try_from(value).expect("s")
        };
        assert_eq!(get(client.clone()).await, "");
        voice.set_transcript("abre el correo");
        assert_eq!(get(client).await, "abre el correo");
    }

    /// Plan, «Decisiones tras el RED de U07a»: la isla de F4 necesita el aviso para mostrarla.
    #[tokio::test]
    async fn transcript_changes_are_published_with_their_sanitized_value() {
        let (service, _rx, _state, voice) = service_with_voice(Some(CallerClass::Window));
        let (server, client) = connect(service).await;
        let iface = server
            .object_server()
            .interface::<_, Service>(OBJECT_PATH)
            .await
            .expect("interfaz");
        let mut stream = MessageStream::from(&client);
        let seen = async {
            voice.set_transcript("abre\u{202e} el correo");
            let props = changed_props(&mut stream).await;
            let names: Vec<_> = props.keys().cloned().collect();
            let value = props
                .get("Transcript")
                .expect("Transcript")
                .try_clone()
                .expect("fd");
            (names, String::try_from(value).expect("s"))
        };
        let (names, value) = tokio::select! {
            () = publish_transcript(iface, voice.transcript()) => panic!("el publicador terminó"),
            seen = seen => seen,
        };
        assert_eq!(names, ["Transcript"]);
        assert_eq!(value, "abre el correo");
    }

    #[tokio::test]
    async fn cancel_wakes_the_voice_even_when_nobody_was_waiting() {
        let (service, _rx, _state, voice) = service_with_voice(Some(CallerClass::Island));
        let (_server, client) = connect(service).await;
        // Sin turno en curso: `Cancel()` da `false`, pero la voz se entera igualmente.
        let seen = voice.cancelled();
        let reply = client
            .call_method(None::<&str>, OBJECT_PATH, Some(INTERFACE), "Cancel", &())
            .await;
        assert!(!answered(reply), "no había turno publicado");
        assert!(
            seen.has_changed().expect("emisor vivo"),
            "Cancel() debía despertar a la voz aunque nadie esperase"
        );
    }

    #[tokio::test]
    async fn cancel_denied_to_the_sudo_window_does_not_wake_the_voice() {
        let (service, _rx, _state, voice) = service_with_voice(Some(CallerClass::SudoWindow(
            ApprovalId::new(7).expect("id"),
        )));
        let (_server, client) = connect(service).await;
        let seen = voice.cancelled();
        let e = client
            .call_method(None::<&str>, OBJECT_PATH, Some(INTERFACE), "Cancel", &())
            .await
            .expect_err("denegado");
        assert!(is_access_denied(&e), "{e:?}");
        assert!(!seen.has_changed().expect("emisor vivo"));
    }

    /// TD M3: un receptor pedido después de un `Cancel()` no lo ve; el siguiente, sí.
    #[tokio::test]
    async fn a_cancelled_receiver_taken_after_a_cancel_does_not_see_it() {
        let (service, _rx, _state, voice) = service_with_voice(Some(CallerClass::Island));
        let (_server, client) = connect(service).await;
        let cancel =
            || client.call_method(None::<&str>, OBJECT_PATH, Some(INTERFACE), "Cancel", &());
        let old = voice.cancelled();
        assert!(!answered(cancel().await), "no había turno publicado");
        let fresh = voice.cancelled();
        assert!(old.has_changed().expect("vivo"), "el de antes sí lo ve");
        assert!(
            !fresh.has_changed().expect("vivo"),
            "una orden nueva no hereda un «para» viejo"
        );
        assert!(!answered(cancel().await));
        assert!(
            fresh.has_changed().expect("vivo"),
            "el siguiente Cancel() sí lo ve"
        );
    }

    /// P8: soltado el emisor de la voz, el publicador sigue con el del turno.
    #[tokio::test]
    async fn the_publisher_goes_on_with_the_turn_when_the_voice_sender_is_dropped() {
        let (service, _rx, turn) = service(CallerClass::Window);
        let voice = watch::Sender::new(VoiceState::Idle);
        let (turn_rx, voice_rx) = (turn.subscribe(), voice.subscribe());
        let (server, client) = connect(service).await;
        let iface = server
            .object_server()
            .interface::<_, Service>(OBJECT_PATH)
            .await
            .expect("interfaz");
        let mut stream = MessageStream::from(&client);
        let seen = async {
            voice.send_replace(VoiceState::Listening);
            let first = changed(&mut stream).await;
            drop(voice);
            // Deja al publicador ver el cierre antes del siguiente cambio del turno.
            tokio::task::yield_now().await;
            turn.send_replace(TurnState::Thinking);
            let thinking = changed(&mut stream).await;
            turn.send_replace(TurnState::Idle);
            let idle = (changed(&mut stream).await, changed(&mut stream).await);
            (first, thinking, idle)
        };
        let (first, thinking, idle) = tokio::select! {
            () = publish_changes(iface, turn_rx, voice_rx) => panic!("el publicador terminó"),
            seen = seen => seen,
        };
        assert_eq!(first, ["State"]);
        assert_eq!(thinking, ["State"]);
        assert_eq!(
            idle,
            (vec!["State".to_owned()], vec!["Providers".to_owned()])
        );
    }

    #[tokio::test]
    async fn send_text_enqueues_a_text_request() {
        let (service, mut rx, _state) = service(CallerClass::Window);
        let (_server, client) = connect(service).await;
        let worker = async {
            let req = rx.recv().await.expect("petición");
            let channel = req.channel;
            let done = Ok((SessionId(1), "ok".to_owned()));
            req.reply.send(done).expect("responder");
            channel
        };
        let (_reply, channel) = tokio::join!(call_send_text(&client, "hola"), worker);
        assert_eq!(channel, TurnChannel::Text);
    }

    /// Un turno que acaba no pisa el estado de la voz, y `PropertiesChanged` sale con cualquiera de
    /// las dos fuentes (los valores van en la propia señal).
    #[tokio::test]
    async fn state_is_the_combination_of_the_turn_and_the_voice() {
        let (service, _rx, turn, voice) = service_with_voice(Some(CallerClass::Window));
        let (turn_rx, voice_rx) = (turn.subscribe(), voice.state());
        let (server, client) = connect(service).await;
        let iface = server
            .object_server()
            .interface::<_, Service>(OBJECT_PATH)
            .await
            .expect("interfaz");
        let mut stream = MessageStream::from(&client);
        let state_of = |props: HashMap<String, OwnedVariant>| {
            let value = props.get("State").expect("State").try_clone().expect("fd");
            String::try_from(value).expect("s")
        };
        let seen = async {
            // La voz sola: cambia la propiedad.
            voice.set_state(VoiceState::Muted);
            let muted = state_of(changed_props(&mut stream).await);
            // El turno empieza y acaba: no pisa `Muted`.
            turn.send_replace(TurnState::Thinking);
            let thinking = state_of(changed_props(&mut stream).await);
            turn.send_replace(TurnState::Idle);
            let back = state_of(changed_props(&mut stream).await);
            let providers = changed(&mut stream).await;
            // Habla: pasa por delante de todo menos de la aprobación.
            voice.set_state(VoiceState::Speaking);
            let speaking = state_of(changed_props(&mut stream).await);
            (muted, thinking, back, providers, speaking)
        };
        let (muted, thinking, back, providers, speaking) = tokio::select! {
            () = publish_changes(iface, turn_rx, voice_rx) => panic!("el publicador terminó"),
            seen = seen => seen,
        };
        assert_eq!(muted, "muted");
        assert_eq!(thinking, "thinking");
        assert_eq!(back, "muted", "acabar el turno no debía pisar Muted");
        assert_eq!(
            providers,
            ["Providers"],
            "Providers sale al volver el turno a Idle"
        );
        assert_eq!(speaking, "speaking");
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
            &decision,
            Decision::Approved(granted) if granted.by() == ApprovedBy::Window
        ));
    }

    #[tokio::test]
    async fn approve_from_the_island_reaches_approvals_with_by_island() {
        let text = approval_text("ls", "", false);
        let (decision, resolved) = request_and_answer(CallerClass::Island, text, "Approve").await;
        assert!(resolved);
        assert!(matches!(
            &decision,
            Decision::Approved(granted) if granted.by() == ApprovedBy::Island
        ));
    }

    #[tokio::test]
    async fn approve_from_a_window_reaches_approvals_with_by_window() {
        let text = approval_text("ls", "", false);
        let (decision, resolved) = request_and_answer(CallerClass::Window, text, "Approve").await;
        assert!(resolved);
        assert!(matches!(
            &decision,
            Decision::Approved(granted) if granted.by() == ApprovedBy::Window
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
            &decision,
            Decision::Approved(granted) if granted.by() == ApprovedBy::SudoWindow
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

    // ---- F2-U11: GetSudoRequest ----

    fn sudo_request() -> crate::policy::caller::SudoRequest {
        crate::policy::caller::SudoRequest::for_tests(
            &["/usr/bin/apt-get", "install", "-y", "wl-clipboard"],
            "para el portapapeles",
            &["wl-clipboard"],
        )
    }

    /// Un `Service` cuya ranura `sudo` ya tiene la ventana de `id` lanzada con un hijo inocuo, que
    /// vive lo que viva el guard.
    fn service_with_window(
        caller: CallerClass,
        id: u64,
    ) -> (Service, crate::policy::caller::SudoWindowGuard) {
        let (service, _rx, _state, _approvals) = service_with_approvals(caller);
        let id = ApprovalId::new(id).expect("id de prueba");
        let spawn = || std::process::Command::new("sleep").arg("2").spawn();
        let window = match service.ctx.sudo.launch(id, sudo_request(), spawn) {
            Ok(window) => window,
            Err(e) => panic!("no se pudo lanzar la ventana: {e:?}"),
        };
        (service, window)
    }

    #[tokio::test]
    async fn get_sudo_request_gives_the_window_its_exact_command_why_and_packages() {
        let id = ApprovalId::new(1).expect("1 no es 0");
        let (service, _window) = service_with_window(CallerClass::SudoWindow(id), 1);
        let (_server, client) = connect(service).await;
        let reply = call_answer(&client, "GetSudoRequest", 1)
            .await
            .expect("la ventana de ese id puede leerla");
        let (shown, why, packages): (String, String, Vec<String>) =
            reply.body().deserialize().expect("(ssas)");
        assert_eq!(shown, "/usr/bin/apt-get install -y wl-clipboard");
        assert_eq!(why, "para el portapapeles");
        assert_eq!(packages, ["wl-clipboard"]);
    }

    #[tokio::test]
    async fn get_sudo_request_is_denied_to_the_island_a_window_and_unknown_senders() {
        for caller in [CallerClass::Island, CallerClass::Window] {
            let (service, ..) = service_with_approvals(caller);
            let (_server, client) = connect(service).await;
            let e = call_answer(&client, "GetSudoRequest", 1)
                .await
                .expect_err("solo la ventana sudo puede leerla");
            assert!(is_access_denied(&e), "{caller:?}: {e:?}");
        }
        // CC-03.3: sin `test_caller` la comprobación es la real y aquí no hay credenciales.
        let id = ApprovalId::new(1).expect("1 no es 0");
        let (mut service, ..) = service_with_approvals(CallerClass::SudoWindow(id));
        service.test_caller = None;
        let (_server, client) = connect(service).await;
        let e = call_answer(&client, "GetSudoRequest", 1)
            .await
            .expect_err("un emisor sin reconocer no la lee");
        assert!(is_access_denied(&e), "{e:?}");
    }

    #[tokio::test]
    async fn get_sudo_request_is_denied_when_the_window_asks_for_another_id() {
        // La ventana del id 2 pide lo del 1, y la del 1 pide lo del 2 (que ni existe): siempre
        // `AccessDenied`, nunca el contenido ajeno ni un error que delate qué ids existen.
        for (own, asked) in [(2, 1), (1, 2)] {
            let own = ApprovalId::new(own).expect("id de prueba");
            let (service, _window) = service_with_window(CallerClass::SudoWindow(own), 1);
            let (_server, client) = connect(service).await;
            let e = call_answer(&client, "GetSudoRequest", asked)
                .await
                .expect_err("una ventana ajena no la lee");
            assert!(
                is_access_denied(&e),
                "propia {own:?}, pedida {asked}: {e:?}"
            );
        }
    }

    #[tokio::test]
    async fn get_sudo_request_with_id_0_is_not_a_request() {
        let id = ApprovalId::new(1).expect("1 no es 0");
        let (service, _window) = service_with_window(CallerClass::SudoWindow(id), 1);
        let (_server, client) = connect(service).await;
        let e = call_answer(&client, "GetSudoRequest", 0)
            .await
            .expect_err("el id 0 no existe");
        assert!(
            matches!(&e, zbus::Error::FDO(f) if matches!(**f, fdo::Error::InvalidArgs(_) | fdo::Error::AccessDenied(_))),
            "{e:?}"
        );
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

    // ---- cancelación (F2-U05b, RF-08.1, ADR-20) ----

    /// Un `Cancel()` con plazo: si el método entra en pánico, zbus no contesta.
    async fn call_cancel(client: &zbus::Connection) -> zbus::Result<Message> {
        let call = client.call_method(None::<&str>, OBJECT_PATH, Some(INTERFACE), "Cancel", &());
        tokio::time::timeout(WAIT, call)
            .await
            .expect("Cancel no respondió a tiempo")
    }

    /// Como el trabajador: publica un token como el del turno en curso y lo devuelve.
    fn publish_turn(slot: &TurnSlot) -> CancellationToken {
        let token = CancellationToken::new();
        slot.publish_for_test(token.clone());
        token
    }

    #[tokio::test]
    async fn cancel_from_the_island_or_a_window_cancels_the_running_turn() {
        for class in [CallerClass::Island, CallerClass::Window] {
            let (service, _rx, _state) = service(class);
            let slot = Arc::clone(&service.slot);
            let shutdown = service.shutdown.clone();
            let (_server, client) = connect(service).await;
            let turn = publish_turn(&slot);
            assert!(
                answered(call_cancel(&client).await),
                "{class:?}: había un turno"
            );
            assert!(turn.is_cancelled(), "{class:?}");
            // Solo el turno en curso: el cierre del demonio sigue vivo.
            assert!(!shutdown.is_cancelled(), "{class:?}");
        }
    }

    #[tokio::test]
    async fn cancel_without_a_running_turn_is_false_and_breaks_nothing() {
        let (service, _rx, _state) = service(CallerClass::Window);
        let slot = Arc::clone(&service.slot);
        let (_server, client) = connect(service).await;
        assert!(!answered(call_cancel(&client).await));
        assert!(!slot.is_published());
        // Y se puede repetir: sigue sin ser un error.
        assert!(!answered(call_cancel(&client).await));
    }

    #[tokio::test]
    async fn cancel_from_the_sudo_window_is_denied_and_the_turn_goes_on() {
        let id = ApprovalId::new(1).expect("1 no es 0");
        let (service, _rx, _state) = service(CallerClass::SudoWindow(id));
        let slot = Arc::clone(&service.slot);
        let (_server, client) = connect(service).await;
        let turn = publish_turn(&slot);
        let e = call_cancel(&client).await.expect_err("denegado");
        assert!(is_access_denied(&e), "{e:?}");
        assert!(!turn.is_cancelled(), "una denegación no cancela nada");
    }

    #[tokio::test]
    async fn cancel_from_an_unrecognized_sender_is_denied_and_the_turn_goes_on() {
        // CC-03.3: sin `test_caller` la comprobación es la real y aquí no hay credenciales.
        let (mut service, _rx, _state) = service(CallerClass::Window);
        service.test_caller = None;
        let slot = Arc::clone(&service.slot);
        let (_server, client) = connect(service).await;
        let turn = publish_turn(&slot);
        let e = call_cancel(&client).await.expect_err("denegado");
        assert!(is_access_denied(&e), "{e:?}");
        assert!(!turn.is_cancelled());
    }

    #[tokio::test]
    async fn cancel_is_served_while_send_text_is_pending_and_ends_that_turn() {
        // R-15, igual que `Approve`: con `&mut self` esperaría al candado de `SendText`.
        let (service, mut rx, _state) = service(CallerClass::Window);
        let slot = Arc::clone(&service.slot);
        let (_server, client) = connect(service).await;
        let worker = async {
            let req = rx.recv().await.expect("petición");
            slot.publish_for_test(req.cancel.clone());
            req.cancel.cancelled().await;
            req.reply
                .send(Err(TurnError::Cancelled))
                .expect("responder");
        };
        let canceller = async {
            // Espera a que el turno esté publicado, como la Isla al ver `State = thinking`.
            while !slot.is_published() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            answered(call_cancel(&client).await)
        };
        let (sent, (), cancelled) = tokio::time::timeout(WAIT, async {
            tokio::join!(call_send_text(&client, "hola"), worker, canceller)
        })
        .await
        .expect("Cancel no se atendió mientras SendText seguía pendiente (R-15)");
        assert!(cancelled);
        let e = sent.expect_err("un turno cancelado no devuelve id de sesión");
        assert!(
            matches!(&e, zbus::Error::FDO(f) if matches!(**f, fdo::Error::Failed(_))),
            "{e:?}"
        );
    }

    #[tokio::test]
    async fn when_the_sender_of_send_text_disappears_its_turn_is_cancelled() {
        let (mut service, mut rx, _state) = service(CallerClass::Window);
        // Cancelar `gone` hace de `NameOwnerChanged` del emisor (no hay bus en el par de sockets).
        let gone = CancellationToken::new();
        service.test_gone = Some(gone.clone());
        let (_server, client) = connect(service).await;
        let worker = async {
            let req = rx.recv().await.expect("petición");
            assert!(
                !req.cancel.is_cancelled(),
                "mientras el emisor siga, el turno sigue"
            );
            gone.cancel();
            tokio::time::timeout(WAIT, req.cancel.cancelled())
                .await
                .expect("al desaparecer el emisor el turno debía cancelarse");
        };
        let (sent, ()) = tokio::time::timeout(WAIT, async {
            tokio::join!(call_send_text(&client, "hola"), worker)
        })
        .await
        .expect("SendText debía terminar al cancelarse el turno");
        assert!(
            sent.is_err(),
            "no hay respuesta que dar a un emisor que ya no está"
        );
    }

    #[tokio::test]
    async fn a_request_waiting_in_the_queue_when_shutdown_arrives_gets_closed() {
        let (service, rx, _state) = service(CallerClass::Window);
        let shutdown = service.shutdown.clone();
        let (_server, client) = connect(service).await;
        // Lo que hace el trabajador al cerrar: suelta la cola con lo que quedaba, sin responder.
        let worker = async {
            while rx.is_empty() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            shutdown.cancel();
            drop(rx);
        };
        let (sent, ()) = tokio::time::timeout(WAIT, async {
            tokio::join!(call_send_text(&client, "hola"), worker)
        })
        .await
        .expect("SendText debía terminar al cerrarse la cola");
        let e = sent.expect_err("sin respuesta del trabajador");
        // El texto de `Closed`, no el `Failed` genérico de un trabajador que muere.
        let closed = EnqueueError::Closed.to_string();
        assert!(
            matches!(&e, zbus::Error::FDO(f) if matches!(&**f, fdo::Error::Failed(m) if *m == closed)),
            "{e:?}"
        );
    }

    #[tokio::test]
    async fn cancel_resolves_a_pending_approval_as_cancelled_and_never_authorizes_it() {
        // CC-03.3: cancelar nunca aprueba. La aprobación pendiente usa el token del turno.
        for (sudo, caller) in [(false, CallerClass::Island), (true, CallerClass::Window)] {
            let (service, _rx, _state, approvals) = service_with_approvals(caller);
            let slot = Arc::clone(&service.slot);
            let (_server, client) = connect(service).await;
            let turn = publish_turn(&slot);
            let text = approval_text(if sudo { "sudo apt-get update" } else { "ls" }, "", sudo);
            let request = approvals.request(text, &turn);
            let cancel = async {
                let before = pending_view(&approvals).await;
                assert!(answered(call_cancel(&client).await));
                before
            };
            let (decision, before) =
                tokio::time::timeout(WAIT, async { tokio::join!(request, cancel) })
                    .await
                    .expect("la aprobación debía resolverse al cancelar");
            assert_eq!(decision, Decision::Cancelled, "sudo={sudo}");
            assert!(approvals.watch().borrow().is_none(), "ya no hay pendiente");
            // Responder tarde a la cancelada no la revive ni autoriza nada.
            assert!(!answered(
                call_answer(&client, "Approve", before.id.get()).await
            ));
        }
    }

    // ---- el cierre y el emisor que desaparece ----

    /// `Stream` sobre un canal: el `NameOwnerChanged` de las pruebas.
    struct Events(mpsc::UnboundedReceiver<OwnerChange>);

    impl Stream for Events {
        type Item = OwnerChange;

        fn poll_next(
            mut self: Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Option<OwnerChange>> {
            self.0.poll_recv(cx)
        }
    }

    fn change(name: &str, new_owner: Option<&str>) -> OwnerChange {
        OwnerChange {
            name: name.to_owned(),
            new_owner: new_owner.map(str::to_owned),
        }
    }

    /// `true` si `wait_sender_gone` termina con estos eventos antes de 60 s de tiempo pausado.
    async fn gone_after(events: Vec<OwnerChange>, close: bool) -> bool {
        let (tx, rx) = mpsc::unbounded_channel();
        for event in events {
            tx.send(event).expect("canal abierto");
        }
        // Cerrar el canal es agotar el flujo; si no, el flujo sigue abierto y sin eventos.
        let _keep_open = (!close).then(|| tx.clone());
        drop(tx);
        tokio::time::timeout(
            Duration::from_secs(60),
            wait_sender_gone(Events(rx), ":1.77"),
        )
        .await
        .is_ok()
    }

    #[tokio::test(start_paused = true)]
    async fn wait_sender_gone_ends_when_the_sender_loses_its_owner() {
        assert!(gone_after(vec![change(":1.77", None)], false).await);
    }

    #[tokio::test(start_paused = true)]
    async fn wait_sender_gone_ignores_other_names_and_changes_with_a_new_owner() {
        let noise = vec![
            change(":1.78", None),
            change("io.github.andresdvst.Dayana", None),
            change(":1.77", Some(":1.99")),
        ];
        assert!(
            !gone_after(noise, false).await,
            "ninguno era la desaparición del emisor"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn wait_sender_gone_ends_on_the_matching_event_after_unrelated_ones() {
        let events = vec![change(":1.78", None), change(":1.77", None)];
        assert!(gone_after(events, false).await);
    }

    #[tokio::test(start_paused = true)]
    async fn wait_sender_gone_does_not_cancel_when_the_stream_just_ends() {
        // El flujo agotado es un bus caído, que ya trata `main`; no equivale a «el emisor se fue».
        assert!(!gone_after(vec![], true).await);
    }

    // ---- límite de avisos de denegación (SEC B1 de F2-U05a) ----

    fn at(base: Instant, secs: u64) -> Instant {
        base + Duration::from_secs(secs)
    }

    /// Una denegación del mismo emisor y método: lo que miden las pruebas del ritmo.
    fn deny(limiter: &mut DenyLimiter, now: Instant) -> DenyWarn {
        limiter.check(now, Some(1), Method::Cancel)
    }

    /// Cuántas suprimidas resume `warn`, o `None` si no es un resumen.
    fn summarized(warn: &DenyWarn) -> Option<u32> {
        match warn {
            DenyWarn::Summary(s) => Some(s.count),
            DenyWarn::Log | DenyWarn::Skip => None,
        }
    }

    #[test]
    fn deny_limiter_logs_the_first_n_and_skips_the_rest_of_the_window() {
        assert_eq!(DENY_WARN_PER_WINDOW, 5);
        assert_eq!(DENY_WARN_WINDOW, Duration::from_secs(60));
        let base = Instant::now();
        let mut limiter = DenyLimiter::default();
        for i in 0..DENY_WARN_PER_WINDOW {
            assert_eq!(
                deny(&mut limiter, at(base, u64::from(i))),
                DenyWarn::Log,
                "{i}"
            );
        }
        for i in 0..100 {
            assert_eq!(
                deny(&mut limiter, at(base, 10 + i % 40)),
                DenyWarn::Skip,
                "{i}"
            );
        }
    }

    #[test]
    fn deny_limiter_summarizes_the_suppressed_ones_when_the_next_window_opens() {
        let base = Instant::now();
        let mut limiter = DenyLimiter::default();
        for _ in 0..DENY_WARN_PER_WINDOW + 7 {
            deny(&mut limiter, base);
        }
        assert_eq!(summarized(&deny(&mut limiter, at(base, 60))), Some(7));
        // La denegación del resumen es la primera de la ventana nueva: caben N - 1 más.
        for i in 1..DENY_WARN_PER_WINDOW {
            assert_eq!(deny(&mut limiter, at(base, 61)), DenyWarn::Log, "{i}");
        }
        assert_eq!(deny(&mut limiter, at(base, 62)), DenyWarn::Skip);
        // Y el resumen no se repite: lo suprimido ya se contó.
        assert_eq!(summarized(&deny(&mut limiter, at(base, 121))), Some(1));
    }

    #[test]
    fn deny_limiter_does_not_summarize_a_window_with_nothing_suppressed() {
        let base = Instant::now();
        let mut limiter = DenyLimiter::default();
        for _ in 0..DENY_WARN_PER_WINDOW {
            assert_eq!(deny(&mut limiter, base), DenyWarn::Log);
        }
        assert_eq!(deny(&mut limiter, at(base, 600)), DenyWarn::Log);
        assert_eq!(limiter.take_summary(), None);
    }

    #[test]
    fn deny_limiter_window_ends_at_60_seconds_and_not_before() {
        let base = Instant::now();
        let mut limiter = DenyLimiter::default();
        for _ in 0..DENY_WARN_PER_WINDOW {
            deny(&mut limiter, base);
        }
        assert_eq!(deny(&mut limiter, at(base, 59)), DenyWarn::Skip);
        assert_eq!(summarized(&deny(&mut limiter, at(base, 60))), Some(1));
    }

    #[test]
    fn the_summary_lists_up_to_8_distinct_pids_and_the_methods() {
        assert_eq!(DENY_SUMMARY_LIST, 8);
        let base = Instant::now();
        let mut limiter = DenyLimiter::default();
        for _ in 0..DENY_WARN_PER_WINDOW {
            deny(&mut limiter, base);
        }
        // 12 PID distintos, cada uno dos veces, y uno sin PID; dos métodos.
        for round in 0..2 {
            for pid in 100..112 {
                let method = if pid % 2 == 0 {
                    Method::Approve
                } else {
                    Method::SendText
                };
                assert_eq!(
                    limiter.check(base, Some(pid), method),
                    DenyWarn::Skip,
                    "{round}"
                );
            }
        }
        limiter.check(base, None, Method::Approve);
        let DenyWarn::Summary(s) = limiter.check(at(base, 60), Some(1), Method::Cancel) else {
            panic!("se esperaba el resumen");
        };
        assert_eq!(s.count, 25);
        let listed: Vec<Option<u32>> = (100..108).map(Some).collect();
        assert_eq!(s.pids, listed, "solo los 8 primeros distintos");
        // 4 PID que no cupieron × 2 rondas, y el que llegó sin PID.
        assert_eq!(s.unlisted, 9);
        assert_eq!(s.methods, [Method::Approve, Method::SendText]);
        let text = s.to_string();
        assert!(text.contains("se suprimieron 25"), "{text}");
        assert!(
            text.contains("PID: 100, 101, 102, 103, 104, 105, 106, 107 y 9 más"),
            "{text}"
        );
        assert!(text.contains("métodos: Approve, SendText"), "{text}");
        assert!(!text.contains("108"), "{text}");
    }

    #[test]
    fn deny_warning_gives_the_line_then_nothing_then_the_line_with_the_summary() {
        let base = Instant::now();
        let mut limiter = DenyLimiter::default();
        let first = deny_warning(
            &mut limiter,
            base,
            Some(42),
            Method::Approve,
            "emisor no reconocido",
        );
        let first = first.expect("el primero se registra");
        assert!(first.contains("PID 42"), "{first}");
        assert!(first.contains("Approve"), "{first}");
        assert!(first.contains("emisor no reconocido"), "{first}");
        for _ in 1..DENY_WARN_PER_WINDOW {
            assert!(deny_warning(&mut limiter, base, Some(42), Method::Approve, "x").is_some());
        }
        assert_eq!(
            deny_warning(&mut limiter, base, None, Method::Cancel, "x"),
            None
        );
        let next = deny_warning(
            &mut limiter,
            at(base, 60),
            Some(7),
            Method::Reject,
            "motivo",
        );
        let next = next.expect("al abrirse la ventana se registra con el resumen");
        assert!(next.contains("PID 7"), "{next}");
        assert!(next.contains("se suprimieron 1"), "{next}");
        assert!(next.contains("PID: desconocido"), "{next}");
        assert!(next.contains("métodos: Cancel"), "{next}");
    }

    #[tokio::test]
    async fn denied_calls_go_through_the_limiter_and_the_close_flushes_its_summary() {
        // Sin `test_caller`, la comprobación es la real y aquí deniega («mensaje sin emisor»).
        let (mut service, _rx, _state) = service(CallerClass::Window);
        service.test_caller = None;
        let (server, client) = connect(service).await;
        let iface = server
            .object_server()
            .interface::<_, Service>(OBJECT_PATH)
            .await
            .expect("interfaz");
        for _ in 0..DENY_WARN_PER_WINDOW {
            let e = call_cancel(&client).await.expect_err("denegado");
            assert!(is_access_denied(&e), "{e:?}");
        }
        assert_eq!(
            iface.get().await.take_deny_summary(),
            None,
            "aún no hay suprimidos"
        );
        for _ in 0..3 {
            call_cancel(&client).await.expect_err("denegado");
        }
        let summary = iface.get().await.take_deny_summary();
        let summary = summary.expect("las 3 de más debían quedar en el limitador");
        assert!(summary.contains("se suprimieron 3"), "{summary}");
        assert!(summary.contains("métodos: Cancel"), "{summary}");
        // Volcado una vez: no se repite.
        assert_eq!(iface.get().await.take_deny_summary(), None);
    }
}
