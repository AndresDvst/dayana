//! W-05 (#32, RNF-04, RF-05, ADR-65): el servidor de la tubería de Windows. Lo que hay aquí es el
//! bucle de UNA conexión sobre un [`Transport`] abstracto, para probarlo en Linux con dobles; la
//! tubería real y el lanzador de la ventana viven en `platform/windows`. Todo lo que llega por la
//! tubería es hostil: nada se concede por el contenido de un mensaje sino por la tabla de nonces
//! (atados al PID y a la hora de creación del hijo) y por la tabla común `callers::allowed`.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::future::Future;
use std::io;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dayana_common::accent::Accent;
use dayana_common::callers::{ApprovalId, CallerClass, may_read_sudo_request};
use dayana_common::config::{Config, ConfigError};
use dayana_common::dbus_api::{ApprovalWire, MeetWire};
use dayana_common::island::IslandPosition;
use dayana_common::paths::Paths;
use dayana_common::pipe::{
    Access, CallKind, MeetProp, NonceRole, Opening, Prop, Role, ServerMsg, classify_pipe_client,
    encode_line, parse_call, parse_opening,
};
use dayana_common::secrets::SecretsError;
use dayana_common::ui_text::{approval_card, shown_digest, sudo_card};
use tokio::sync::{Notify, mpsc, oneshot, watch};
use tokio::task::JoinSet;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::agent::{SessionId, TurnChannel, TurnError};
use crate::daemon::{
    self, Reply, Request, StartError, State, TurnSlot, VoiceLink, lock_recovering, state_str,
};
use crate::meet::{self, MeetLink, MeetState, MeetView};
use crate::meet_win::WHOLE_SYSTEM_TEXT;
use crate::policy::approval::{ApprovalKind, ApprovalView, Approvals, ApprovedBy};
use crate::policy::caller::{Method, SudoSpawner, WindowChild, allowed, approver};

/// Instancias de la tubería, y con ellas las conexiones abiertas a la vez. Se crean todas al arrancar y
/// el sistema da `ERROR_PIPE_BUSY` al cliente que llega con todas ocupadas.
pub const MAX_CONNECTIONS: usize = 8;

/// Sin mensajes durante este tiempo, la conexión se cierra (salvo la ventana, la isla y la de `sudo` una
/// vez saludada).
pub const IDLE_LIMIT: Duration = Duration::from_secs(300);

/// #84: plazo de cada escritura al cliente. Una ventana o isla que deja de leer no retiene su instancia
/// más tiempo: al vencer, la conexión se cierra (`Closed::Eof`) con un `warn!` sin datos del cliente y la aprobación
/// que ese cliente tenía a la vista se anula (`Decision::Cancelled`), sin esperar a que caduque.
pub const WRITE_LIMIT: Duration = Duration::from_secs(10);

/// #84: pausa tras el primer fallo de `connect` y tope de la pausa creciente.
pub const BACKOFF_MIN: Duration = Duration::from_millis(100);
pub const BACKOFF_MAX: Duration = Duration::from_secs(5);

/// #84: la pausa siguiente a `prev`. `Duration::ZERO` (sin fallos previos o tras un éxito) da
/// `BACKOFF_MIN`; después se dobla y se queda en `BACKOFF_MAX`.
pub fn next_backoff(prev: Duration) -> Duration {
    // `min` antes de doblar: con `Duration::MAX` no desborda.
    if prev.is_zero() {
        BACKOFF_MIN
    } else {
        prev.min(BACKOFF_MAX).saturating_mul(2).min(BACKOFF_MAX)
    }
}

/// #84: si el fallo número `failures` seguido de `connect` (1 el primero) se registra con `warn!`:
/// el primero y después uno de cada diez, para no llenar el registro. Con 0 (sin fallos) da `true`, porque
/// 0 es múltiplo de diez: quien llama cuenta desde 1.
pub fn should_log_failure(failures: u32) -> bool {
    failures == 1 || failures.is_multiple_of(10)
}

/// #84: a partir de este número de fallos seguidos de `connect`, el registro espaciado pasa de
/// `warn!` a `error!` (la instancia sigue reintentando).
pub const CONNECT_FAIL_ERROR: u32 = 20;

/// Nivel con el que registrar el fallo número `failures` de `connect` seguido (1 el primero), o
/// `None` si en ese intento no se escribe en el registro.
pub fn connect_failure_level(failures: u32) -> Option<tracing::Level> {
    if !should_log_failure(failures) {
        return None;
    }
    if failures >= CONNECT_FAIL_ERROR {
        Some(tracing::Level::ERROR)
    } else {
        Some(tracing::Level::WARN)
    }
}

/// #84: lo que hace la instancia tras un intento de `connect`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Accept {
    /// Hay un cliente conectado: se atiende.
    Client,
    /// `connect` falló, se desconectó y se esperó la pausa: se vuelve a esperar un cliente.
    Retry,
    /// Se apaga el demonio o la instancia no se pudo desconectar (se pierde): la tarea termina.
    Stop,
}

/// #148: la instancia deja de escuchar por el apagado; queda dicho en el registro (las otras salidas de
/// `Stop` ya dejan su `error!`).
fn stop_listening() -> Accept {
    tracing::info!("tubería: la instancia deja de escuchar (apagado del demonio)");
    Accept::Stop
}

/// #84: un intento de `connect` de una instancia (`connect` y `disconnect` se inyectan para probarlo sin
/// tubería). Cuenta los fallos seguidos en `failures` y crece la pausa en `pause` (`next_backoff`); un
/// éxito los vuelve a cero y deja en el registro cuántos fallos hubo. Nada del cliente va al registro.
pub async fn accept_client(
    connect: impl Future<Output = io::Result<()>>,
    disconnect: impl FnOnce() -> io::Result<()>,
    shutdown: &CancellationToken,
    failures: &mut u32,
    pause: &mut Duration,
) -> Accept {
    let connected = tokio::select! {
        biased;
        () = shutdown.cancelled() => return stop_listening(),
        connected = connect => connected,
    };
    let Err(e) = connected else {
        if *failures > 0 {
            tracing::info!(
                failures = *failures,
                "tubería: connect se recuperó tras los fallos"
            );
        }
        *failures = 0;
        *pause = Duration::ZERO;
        return Accept::Client;
    };
    *failures = failures.saturating_add(1);
    *pause = next_backoff(*pause);
    match connect_failure_level(*failures) {
        None => {}
        Some(tracing::Level::ERROR) => {
            tracing::error!(error = %e, failures = *failures, "tubería: connect falla seguido; se reintenta");
        }
        Some(_) => {
            tracing::warn!(error = %e, failures = *failures, "tubería: falló connect; se reintenta");
        }
    }
    if let Err(e) = disconnect() {
        tracing::error!(error = %e, "tubería: no se pudo desconectar la instancia; se pierde");
        return Accept::Stop;
    }
    tokio::select! {
        biased;
        () = shutdown.cancelled() => stop_listening(),
        () = tokio::time::sleep(*pause) => Accept::Retry,
    }
}

/// #84: espera a que las tareas de instancia salgan del bucle tras cancelar `shutdown`; si no, las aborta.
pub async fn drain_instances(instances: &mut JoinSet<()>) {
    const DRAIN: Duration = Duration::from_secs(2);
    match tokio::time::timeout(DRAIN, async {
        while let Some(joined) = instances.join_next().await {
            if let Err(e) = joined {
                tracing::error!(error = %e, "tubería: instancia al apagar");
            }
        }
    })
    .await
    {
        Ok(()) => {}
        Err(_) => {
            tracing::warn!(
                "tubería: apagado: algunas instancias no terminaron a tiempo; se abortan"
            );
            instances.abort_all();
        }
    }
}

/// Vigila las instancias de la tubería: `Ok` al cancelarse `shutdown` (tras `drain_instances`) y `Err`
/// solo cuando ya no queda ninguna viva. `biased`: el apagado gana a una instancia que ya terminó.
pub async fn supervise_instances(
    mut instances: JoinSet<()>,
    shutdown: &CancellationToken,
) -> io::Result<()> {
    loop {
        tokio::select! {
            biased;
            () = shutdown.cancelled() => {
                drain_instances(&mut instances).await;
                return Ok(());
            }
            done = instances.join_next() => match done {
                Some(Err(e)) => {
                    tracing::error!(error = %e, "tubería: una instancia terminó con pánico y se pierde");
                }
                Some(Ok(())) => {}
                None => {
                    return Err(io::Error::other(
                        "ya no queda ninguna instancia de la tubería",
                    ));
                }
            },
        }
    }
}

/// El hijo `dayana-win-ui --sudo <id>` recién lanzado (W-08a, ADR-65).
pub trait SudoUiChild: WindowChild {
    fn creation_time(&self) -> u64;
    /// Escribe el *nonce* en su tubería y la cierra. Solo una vez.
    fn give_nonce(&mut self, nonce: &[u8; 32]) -> io::Result<()>;
}

/// Quién lanza la ventana `--sudo`; en Windows, `os::SudoUiSpawner`.
pub trait SudoUiLauncher: Send + Sync + fmt::Debug {
    type Child: SudoUiChild + 'static;
    fn launch(&self, id: ApprovalId) -> io::Result<Self::Child>;
}

/// Lanza la ventana `--sudo` y le da un *nonce* atado a ESE id, PID y hora de creación (ADR-65). Sin
/// *nonce* no sirve: se mata.
pub struct SudoNonceSpawner<L> {
    launcher: L,
    nonces: Arc<Mutex<NonceTable>>,
}

impl<L> SudoNonceSpawner<L> {
    pub fn new(launcher: L, nonces: Arc<Mutex<NonceTable>>) -> Self {
        Self { launcher, nonces }
    }
}

// A mano: la tabla de nonces no se enseña.
impl<L: fmt::Debug> fmt::Debug for SudoNonceSpawner<L> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SudoNonceSpawner")
            .field("launcher", &self.launcher)
            .finish_non_exhaustive()
    }
}

impl<L: SudoUiLauncher> SudoSpawner for SudoNonceSpawner<L> {
    fn spawn(&self, id: ApprovalId) -> io::Result<Box<dyn WindowChild>> {
        let mut child = self.launcher.launch(id)?;
        let nonce = lock_recovering(&self.nonces, "de los nonce de la tubería").issue(
            NonceRole::SudoWindow(id),
            child.pid(),
            child.creation_time(),
        );
        if let Err(e) = nonce.and_then(|nonce| child.give_nonce(&nonce)) {
            if let Err(killed) = child.kill().and_then(|()| child.wait()) {
                tracing::warn!(error = %killed, "no se pudo cerrar la ventana sudo sin nonce");
            }
            return Err(e);
        }
        Ok(Box::new(child))
    }
}

/// Lo que el servidor sabe del cliente por el sistema, no por lo que dice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientInfo {
    /// El ejecutable no es el de Dayana o no se pudo comprobar (no hay hora fiable). `pid` es solo para el
    /// registro (#148): se conoce si el sistema lo dio, y no es una credencial.
    Unverified { pid: Option<u32> },
    /// Ejecutable verificado; el PID y la hora salen del mismo *handle* que la ruta del exe.
    Verified { pid: u32, creation_time: u64 },
}

/// La tubería vista como líneas. `read_line` tiene que ser cancelable (lo usa un `select!`): si se
/// suelta a medias, no puede perder bytes.
pub trait Transport {
    /// Una línea SIN el `\n`; `None` si el otro lado cerró; `InvalidData` si pasa de 1 MiB.
    fn read_line(&mut self) -> impl Future<Output = io::Result<Option<Vec<u8>>>> + Send;
    /// Escribe la línea tal cual, con su `\n` (la de `encode_line`).
    fn write_line(&mut self, line: &[u8]) -> impl Future<Output = io::Result<()>> + Send;
}

/// Comparación sin salida temprana, para el *nonce* y el *digest*.
fn ct_eq(a: &[u8; 32], b: &[u8; 32]) -> bool {
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Los *nonce* emitidos y aún sin canjear. Cada uno se ata al rol, al PID y a la hora de creación del
/// hijo al que se dio.
pub struct NonceTable {
    rng: Box<dyn FnMut() -> io::Result<[u8; 32]> + Send>,
    // shortcut: un nonce sin canjear se queda en la tabla hasta que se canjea; está atado al PID y la hora
    // de un hijo, así que nadie más puede usarlo; crece como mucho uno por ventana lanzada, revisar si se
    // lanzan hijos en bucle
    live: Vec<Entry>,
    /// Rechazos seguidos por motivo, para no llenar el registro (W1-T9, #110).
    rejects: RejectLimiter,
    /// Conexiones atendidas ahora, por clase: solo para el registro (#148).
    active: BTreeMap<&'static str, u32>,
}

/// W1-T9 (#110): cuántas líneas de rechazo se escriben en el registro. Cuenta los rechazos SEGUIDOS por
/// motivo fijo (nunca por datos del cliente, RF-08.3) y deja pasar los que dice `should_log_failure`: un
/// cliente roto o hostil que reintente en bucle no llena el registro. Se reinicia al aceptar a un cliente.
#[derive(Debug, Default)]
pub struct RejectLimiter {
    /// Por motivo: rechazos seguidos y cuántos llevaba el último que se escribió.
    seen: HashMap<&'static str, (u32, u32)>,
    /// Último rechazo de un cliente sin verificar que se escribió, y los que se saltaron desde entonces.
    unverified: Option<(tokio::time::Instant, u32)>,
}

/// Separación mínima entre dos líneas de rechazo de clientes sin verificar (#148, H3).
const UNVERIFIED_GAP: Duration = Duration::from_secs(1);

impl RejectLimiter {
    /// Anota un rechazo más por `reason`. `Some(omitidos)` si toca escribirlo, con cuántos se saltaron desde
    /// la última línea de ese motivo; `None` si se omite.
    pub fn hit(&mut self, reason: &'static str) -> Option<u32> {
        let (count, last) = self.seen.entry(reason).or_default();
        *count = count.saturating_add(1);
        if !should_log_failure(*count) {
            return None;
        }
        let omitted = *count - 1 - *last;
        *last = *count;
        Some(omitted)
    }

    /// Como [`Self::hit`], pero para un cliente sin verificar (`Rejection::Exe`): se escribe por TIEMPO (uno
    /// por segundo), no por cuenta. Un `--window` que sale antes de verificarse no puede quedar oculto
    /// entre los saltados de un bucle de rechazos (#148, H3).
    // shortcut: un solo plazo para todos los clientes sin verificar; separar por origen si hace falta.
    pub fn hit_unverified(&mut self, now: tokio::time::Instant) -> Option<u32> {
        match self.unverified.as_mut() {
            Some((last, skipped)) if now.duration_since(*last) < UNVERIFIED_GAP => {
                *skipped = skipped.saturating_add(1);
                None
            }
            slot => {
                let omitted = slot.map_or(0, |(_, skipped)| *skipped);
                self.unverified = Some((now, 0));
                Some(omitted)
            }
        }
    }

    /// Un cliente se aceptó: los rechazos vuelven a contar desde cero.
    pub fn reset(&mut self) {
        self.seen.clear();
        self.unverified = None;
    }
}

/// Texto fijo del motivo de un cierre por protocolo (no es una `Rejection`).
const PROTOCOL_REASON: &str = "línea que no se entiende, no toca o demasiado larga";

/// Un *nonce* emitido, con el rol, el PID y la hora de creación del hijo al que se dio.
struct Entry {
    nonce: [u8; 32],
    role: NonceRole,
    pid: u32,
    creation_time: u64,
}

impl NonceTable {
    /// `rng` da 32 bytes aleatorios del sistema (en Windows, `dayana_win32::random_bytes`).
    pub fn new(rng: impl FnMut() -> io::Result<[u8; 32]> + Send + 'static) -> Self {
        Self {
            rng: Box::new(rng),
            live: Vec::new(),
            rejects: RejectLimiter::default(),
            active: BTreeMap::new(),
        }
    }

    /// Una conexión de la clase `label` empieza a atenderse.
    fn conn_enter(&mut self, label: &'static str) {
        let n = self.active.entry(label).or_default();
        *n = n.saturating_add(1);
    }

    /// Una conexión de la clase `label` termina. Devuelve las que quedan, por clase.
    fn conn_leave(&mut self, label: &'static str) -> BTreeMap<&'static str, u32> {
        if let Some(n) = self.active.get_mut(label) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                self.active.remove(label);
            }
        }
        self.active.clone()
    }

    /// Ver [`RejectLimiter::hit`].
    pub fn limit_rejection(&mut self, reason: &'static str) -> Option<u32> {
        self.rejects.hit(reason)
    }

    /// Ver [`RejectLimiter::hit_unverified`].
    pub fn limit_unverified(&mut self) -> Option<u32> {
        self.rejects.hit_unverified(tokio::time::Instant::now())
    }

    /// Emite un *nonce* para el hijo `pid` nacido en `creation_time`. Si el generador falla, no emite nada.
    pub fn issue(&mut self, role: NonceRole, pid: u32, creation_time: u64) -> io::Result<[u8; 32]> {
        let nonce = (self.rng)()?;
        self.live.push(Entry {
            nonce,
            role,
            pid,
            creation_time,
        });
        Ok(nonce)
    }

    /// De un solo uso. Si el PID o la hora no son los de `issue`, `Err` con la causa y el *nonce* se
    /// quema igual: quien lo presentó no era el hijo (falla cerrado).
    pub fn redeem_checked(
        &mut self,
        nonce: &[u8; 32],
        pid: u32,
        creation_time: u64,
    ) -> Result<NonceRole, Rejection> {
        let index = self
            .live
            .iter()
            .position(|entry| ct_eq(&entry.nonce, nonce))
            .ok_or(Rejection::Nonce)?;
        let entry = self.live.swap_remove(index);
        if entry.pid != pid {
            Err(Rejection::Pid)
        } else if entry.creation_time != creation_time {
            Err(Rejection::CreationTime)
        } else {
            self.rejects.reset();
            Ok(entry.role)
        }
    }

    /// Como `redeem_checked`, sin la causa (las pruebas de la isla solo miran si hubo rol).
    #[cfg(test)]
    pub fn redeem(&mut self, nonce: &[u8; 32], pid: u32, creation_time: u64) -> Option<NonceRole> {
        self.redeem_checked(nonce, pid, creation_time).ok()
    }
}

/// Por qué se rechaza una conexión (RF-08.3): un texto FIJO por causa, para el registro. Nunca lleva datos
/// del cliente (ni PID, ni exe, ni *nonce*).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rejection {
    /// El ejecutable no es el de Dayana o no se pudo comprobar.
    Exe,
    /// El *nonce* no existe o ya se usó.
    Nonce,
    /// El *nonce* es de otro proceso (PID distinto).
    Pid,
    /// El *nonce* es de otro proceso (misma PID, otra hora de creación: PID reutilizado).
    CreationTime,
    /// La clase del cliente no es la que toca a este mensaje.
    Class,
}

impl Rejection {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Exe => "ejecutable no verificado",
            Self::Nonce => "nonce desconocido o ya usado",
            Self::Pid => "nonce de otro proceso: PID distinto",
            Self::CreationTime => "nonce de otro proceso: hora de creación distinta",
            Self::Class => "sin clase para este cliente",
        }
    }
}

/// Cierra con `Rejected` dejando, como mucho, UN `warn!` con el motivo fijo (W1-T9: el limitador
/// salta los repetidos y dice cuántos).
fn reject(nonces: &Mutex<NonceTable>, why: Rejection, trace: &mut Trace) -> Closed {
    trace.why = why.as_str();
    let mut table = lock_recovering(nonces, "de los nonce de la tubería");
    let logged = if why == Rejection::Exe {
        table.limit_unverified()
    } else {
        table.limit_rejection(why.as_str())
    };
    drop(table);
    if let Some(omitidos) = logged {
        tracing::warn!(motivo = why.as_str(), omitidos, "tubería: rechazo");
    }
    Closed::Rejected
}

/// D1: ¿el *digest* es el de lo que la ventana MUESTRA de esta aprobación? Un `sudo` solo lo contesta
/// su ventana, así que se compara con su tarjeta (`sudo_card`). Sin tarjeta, `false`.
#[must_use]
pub fn digest_matches(view: &ApprovalView, digest: &[u8; 32]) -> bool {
    let wire = ApprovalWire::from(view);
    let card = match view.kind {
        ApprovalKind::Sudo => sudo_card(&wire),
        ApprovalKind::Normal => approval_card(&wire),
    };
    let Some(card) = card else {
        return false;
    };
    ct_eq(&shown_digest(&card), digest)
}

/// Lo de `[ui]` que se manda a la ventana y a la isla.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UiPrefs {
    pub accent: Accent,
    pub island_position: IslandPosition,
}

/// Lo de `[ui]` en uso y el archivo del que `ReloadUi` lo relee (W-11b, ADR-76).
pub struct UiSource {
    config_file: PathBuf,
    prefs: watch::Sender<UiPrefs>,
}

impl UiSource {
    pub fn new(config_file: PathBuf, initial: UiPrefs) -> Self {
        Self {
            config_file,
            prefs: watch::Sender::new(initial),
        }
    }

    pub fn subscribe(&self) -> watch::Receiver<UiPrefs> {
        self.prefs.subscribe()
    }

    /// Relee `config.toml` y publica SOLO su `[ui]`: nada más de la configuración cambia. Si no se
    /// puede leer, se conserva lo anterior. Avisa a las conexiones aunque el valor sea el mismo.
    pub fn reload(&self) -> Result<(), ConfigError> {
        // Entero y con su validación: un archivo que no valdría al arrancar tampoco vale aquí.
        let config = Config::load(&self.config_file)?;
        self.prefs.send_replace(UiPrefs {
            accent: config.accent(),
            island_position: config.island_position(),
        });
        Ok(())
    }
}

/// Los textos con los que `ReloadConfig` rechaza (#117, T9), fijos: nunca llevan lo que dice un archivo.
pub const RELOAD_ALREADY: &str = "ya hay un reinicio en marcha";
pub const RELOAD_INVALID: &str = "config.toml o los secretos no son válidos";
pub const RELOAD_BUSY: &str = "Dayana está ocupada";

/// Lo que `ReloadConfig` pide al bucle principal: reiniciar el demonio (#117, T9).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReloadRequest;

/// Lo que necesita `CallKind::ReloadConfig`: de dónde validar la configuración, por dónde pedir el
/// reinicio y la bandera que impide pedirlo dos veces (paridad con `ReloadConfig` de D-Bus).
pub struct ReloadControl {
    pub paths: Paths,
    pub tx: mpsc::Sender<ReloadRequest>,
    pub reloading: AtomicBool,
    /// Avisa de que la respuesta `Ok` de `ReloadConfig` ya salió por la tubería: hasta entonces el
    /// demonio no la suelta, o la ventana vería «la tubería se cerró» en vez del aviso de reinicio.
    pub replied: Arc<Notify>,
}

/// `ReloadConfig` (#117, T9), en el orden de `reload_config` de D-Bus: ya pedido → archivos → ocupado →
/// bandera → petición. Solo textos fijos: nada de lo que dicen los archivos llega al cliente.
fn request_reload(ctx: &Ctx<'_>) -> Result<(), &'static str> {
    let reload = ctx.reload;
    if reload.reloading.load(Ordering::SeqCst) {
        return Err(RELOAD_ALREADY);
    }
    if !reload_files_valid(&reload.paths) {
        return Err(RELOAD_INVALID);
    }
    if !daemon::may_reload(*ctx.state.borrow()) || ctx.meet.link.is_on() {
        return Err(RELOAD_BUSY);
    }
    // `swap` y no solo el `load` de arriba: dos llamadas a la vez no pasan las dos.
    if reload.reloading.swap(true, Ordering::SeqCst) {
        return Err(RELOAD_ALREADY);
    }
    // `try_send`: nunca bloquea. Con la bandera, `Full` no debería darse.
    reload.tx.try_send(ReloadRequest).map_err(|e| match e {
        mpsc::error::TrySendError::Full(_) => RELOAD_ALREADY,
        mpsc::error::TrySendError::Closed(_) => {
            // Nadie reiniciará: la bandera no se queda puesta ni el motivo sin registrar.
            reload.reloading.store(false, Ordering::SeqCst);
            tracing::warn!("ReloadConfig: el demonio ya se está cerrando; no se reinicia");
            "Dayana se está cerrando"
        }
    })?;
    tracing::info!("ReloadConfig: Dayana se reinicia");
    Ok(())
}

/// Lo que el demonio nuevo cargaría sin quejarse: `config.toml` válido y secretos válidos. Sin
/// `secrets.bin` también vale: un usuario que nunca guardó una clave no lo tiene, y el arranque
/// degradado (ADR-36) lo acepta. Un archivo que existe y no se lee sí falla.
fn reload_files_valid(paths: &Paths) -> bool {
    match daemon::load_files(paths) {
        // `drop` al momento: las claves no se quedan en la memoria de este demonio.
        Ok(loaded) => {
            drop(loaded);
            true
        }
        // `load_files` lee `config.toml` primero: un `NotFound` de los secretos implica que el config valió.
        Err(StartError::Secrets(SecretsError::Io { source, .. }))
            if source.kind() == io::ErrorKind::NotFound =>
        {
            true
        }
        // El `Display` del error nunca lleva valores (solo ruta y línea).
        Err(e) => {
            tracing::warn!(error = %e, "ReloadConfig: la configuración guardada no vale");
            false
        }
    }
}

/// Meet para la tubería (W-12a). Solo la isla pide y ve reuniones (RF-06.5, RF-07.13).
pub struct MeetControl {
    pub link: MeetLink,
    /// La reunión en curso graba todo el sonido del equipo.
    pub whole_system: watch::Receiver<bool>,
    /// La app `meet` está apagada en Ajustes → Apps.
    pub off: bool,
}

impl MeetControl {
    fn prop(&self, view: MeetView, whole_system: bool) -> MeetProp {
        let state = if self.off {
            MeetWire::Disabled
        } else {
            view.state.wire()
        };
        MeetProp {
            state: state.as_str().to_owned(),
            started_at: view.started_at,
            pending: view.pending,
            notice: (view.state != MeetState::Off && whole_system)
                .then(|| WHOLE_SYSTEM_TEXT.to_owned()),
        }
    }
}

/// Lo que comparte el demonio con cada conexión.
pub struct Ctx<'a> {
    pub nonces: &'a Mutex<NonceTable>,
    pub approvals: &'a Approvals,
    pub requests: &'a mpsc::Sender<Request>,
    pub shutdown: &'a CancellationToken,
    pub slot: &'a TurnSlot,
    /// Para que `Cancel` llegue también a la voz (W-09c).
    pub voice: &'a VoiceLink,
    /// El estado que publica el demonio (`daemon::combined`): se manda a la ventana y a la isla (W-10a).
    pub state: &'a watch::Receiver<State>,
    /// `[ui]` (acento y posición de la isla): se manda a la ventana y a la isla (W-10a, RF-06.12), y
    /// `ReloadUi` lo relee (W-11b).
    pub ui: &'a UiSource,
    pub meet: &'a MeetControl,
    /// El reinicio que pide `ReloadConfig` (#117, T9).
    pub reload: &'a ReloadControl,
    /// Lanza la ventana (`OpenWindow`).
    pub open_window: &'a (dyn Fn() -> io::Result<()> + Sync),
}

/// Por qué se cerró la conexión.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Closed {
    /// Se atendió `OpenWindow`.
    Done,
    /// El otro lado cerró o falló la E/S.
    Eof,
    /// La política dijo que no: exe, *nonce*, PID u hora.
    Rejected,
    /// Pasó `IDLE_LIMIT` sin mensajes.
    Idle,
    /// Una línea que no se entiende o que no toca, o demasiado larga.
    Protocol,
}

/// Lo que `serve_connection` sabe de su conexión al cerrarla, para la línea del registro (#148): quién era,
/// por qué se cerró y el tipo del error de E/S si lo hubo. NUNCA lleva lo recibido ni el *nonce*.
#[derive(Default)]
struct Trace {
    class: Option<&'static str>,
    why: &'static str,
    io_kind: Option<io::ErrorKind>,
}

impl Trace {
    /// Anota el motivo y devuelve el cierre.
    fn end(&mut self, why: &'static str, closed: Closed) -> Closed {
        self.why = why;
        closed
    }
}

/// El nombre de la clase para el registro.
const fn class_label(class: CallerClass) -> &'static str {
    match class {
        CallerClass::Window => "ventana",
        CallerClass::Island => "isla",
        CallerClass::Terminal => "terminal",
        CallerClass::SudoWindow(_) => "sudo",
    }
}

async fn send<T: Transport, M: serde::Serialize>(conn: &mut T, msg: &M) -> io::Result<()> {
    let line = encode_line(msg).map_err(io::Error::other)?;
    // Sin datos del cliente en el registro (ni nonce ni texto).
    match tokio::time::timeout(WRITE_LIMIT, conn.write_line(&line)).await {
        Ok(written) => written,
        Err(_elapsed) => {
            tracing::warn!(
                "tubería: el cliente no lee; se cierra la conexión por el plazo de escritura"
            );
            Err(io::ErrorKind::TimedOut.into())
        }
    }
}

enum Next {
    Line(Vec<u8>),
    Eof,
    Idle,
    Bad,
}

async fn next_line<T: Transport>(conn: &mut T, deadline: Option<Instant>) -> Next {
    let read = match deadline {
        Some(at) => match tokio::time::timeout_at(at, conn.read_line()).await {
            Ok(read) => read,
            Err(_elapsed) => return Next::Idle,
        },
        None => conn.read_line().await,
    };
    match read {
        Ok(Some(line)) => Next::Line(line),
        Ok(None) => Next::Eof,
        Err(e) if e.kind() == io::ErrorKind::InvalidData => Next::Bad,
        Err(e) => {
            tracing::info!(kind = ?e.kind(), "tubería: fallo de lectura");
            Next::Eof
        }
    }
}

/// El acento y la posición de la isla, en ese orden.
async fn send_ui<T: Transport>(conn: &mut T, prefs: UiPrefs) -> io::Result<()> {
    let accent = prefs.accent.as_config_str();
    send(conn, &ServerMsg::Prop(Prop::Accent(accent))).await?;
    let position = prefs.island_position.as_str().to_owned();
    send(conn, &ServerMsg::Prop(Prop::IslandPosition(position))).await
}

/// Lo que ve esta clase de la aprobación pendiente: la ventana `sudo` solo la suya (RF-05).
fn visible(class: CallerClass, view: Option<ApprovalView>) -> Option<ApprovalWire> {
    let view = view?;
    match class {
        CallerClass::SudoWindow(_) if !may_read_sudo_request(class, view.id) => None,
        CallerClass::SudoWindow(_) => Some(ApprovalWire::from(&view)),
        CallerClass::Window | CallerClass::Island | CallerClass::Terminal => {
            Some(ApprovalWire::from(&view))
        }
    }
}

/// Cierra la conexión tras fallar una escritura. Si fue por el plazo (`TimedOut`) y el cliente había
/// visto una tarjeta, se anula esa aprobación: no queda abierta 120 s para nadie más (#84, RF-05).
fn cut(e: &io::Error, shown: &Option<ApprovalWire>, ctx: &Ctx<'_>, trace: &mut Trace) -> Closed {
    trace.io_kind = Some(e.kind());
    trace.why = if e.kind() == io::ErrorKind::TimedOut {
        "plazo de escritura vencido"
    } else {
        "falló la escritura al cliente"
    };
    if e.kind() == io::ErrorKind::TimedOut
        && let Some(wire) = shown
        && let Some(id) = ApprovalId::new(wire.id)
    {
        let voided = ctx.approvals.void(id);
        tracing::debug!(
            voided,
            "tubería: aprobación anulada al cortar al cliente lento"
        );
    }
    Closed::Eof
}

/// Atiende una conexión hasta que se cierra.
pub async fn handle_connection<T: Transport>(
    conn: &mut T,
    client: ClientInfo,
    ctx: &Ctx<'_>,
) -> Closed {
    let mut trace = Trace::default();
    let closed = serve_connection(conn, client, ctx, &mut trace).await;
    let pid = match client {
        ClientInfo::Verified { pid, .. } => Some(pid),
        ClientInfo::Unverified { pid } => pid,
    };
    // Una línea por conexión, siempre (la de `reject` y la de protocolo van limitadas y esta no): es el
    // rastro para ver por qué se cierra a un cliente (#148).
    let active = {
        let mut table = lock_recovering(ctx.nonces, "de los nonce de la tubería");
        trace.class.map(|label| table.conn_leave(label))
    };
    tracing::info!(
        ?closed,
        motivo = trace.why,
        clase = trace.class,
        pid,
        io = ?trace.io_kind,
        activas = ?active,
        "tubería: conexión cerrada"
    );
    if closed == Closed::Protocol {
        let logged = lock_recovering(ctx.nonces, "de los nonce de la tubería")
            .limit_rejection(PROTOCOL_REASON);
        if let Some(omitidos) = logged {
            tracing::warn!(motivo = PROTOCOL_REASON, omitidos, "tubería: protocolo");
        }
    }
    closed
}

async fn serve_connection<T: Transport>(
    conn: &mut T,
    client: ClientInfo,
    ctx: &Ctx<'_>,
    trace: &mut Trace,
) -> Closed {
    let ClientInfo::Verified {
        pid: client_pid,
        creation_time: client_born,
    } = client
    else {
        return reject(ctx.nonces, Rejection::Exe, trace);
    };
    // La cuenta empieza al aceptar: ocho conexiones mudas no pueden agotar las plazas.
    let mut deadline = Some(Instant::now() + IDLE_LIMIT);
    let first = match next_line(conn, deadline).await {
        Next::Line(line) => line,
        Next::Eof => {
            return trace.end(
                "el cliente cerró o falló la lectura antes del saludo",
                Closed::Eof,
            );
        }
        Next::Idle => return trace.end("plazo sin saludo vencido", Closed::Idle),
        Next::Bad => return trace.end("primera línea demasiado larga", Closed::Protocol),
    };
    let nonce = match parse_opening(&first) {
        Err(_) => return trace.end("primera línea no válida", Closed::Protocol),
        Ok(Opening::OpenWindow) => {
            if classify_pipe_client(None) != Access::OpenWindowOnly {
                return reject(ctx.nonces, Rejection::Class, trace);
            }
            if let Err(e) = (ctx.open_window)() {
                tracing::warn!(error = %e, "no se pudo abrir la ventana");
            }
            return trace.end("OpenWindow atendido", Closed::Done);
        }
        Ok(Opening::Hello { nonce }) => nonce,
    };
    // El candado se suelta antes del `match`: `reject` lo vuelve a tomar.
    let redeemed = lock_recovering(ctx.nonces, "de los nonce de la tubería").redeem_checked(
        &nonce,
        client_pid,
        client_born,
    );
    let role = match redeemed {
        Ok(role) => role,
        Err(why) => return reject(ctx.nonces, why, trace),
    };
    let Access::Class(class) = classify_pipe_client(Some(role)) else {
        return reject(ctx.nonces, Rejection::Class, trace);
    };
    trace.class = Some(class_label(class));
    lock_recovering(ctx.nonces, "de los nonce de la tubería").conn_enter(class_label(class));
    // Por la tubería nadie es `Terminal`: si `classify_pipe_client` lo diera, la tabla común lo trataría
    // como el usuario en su terminal.
    debug_assert!(class != CallerClass::Terminal);
    // La ventana `sudo` tampoco: su aprobación dura lo que `IDLE_LIMIT`, y el demonio la cierra al
    // soltar su ranura.
    let keeps_open = matches!(
        class,
        CallerClass::Window | CallerClass::Island | CallerClass::SudoWindow(_)
    );
    let idle_from_now = || (!keeps_open).then(|| Instant::now() + IDLE_LIMIT);
    deadline = idle_from_now();

    let mut watch = ctx.approvals.watch();
    let mut shown = visible(class, watch.borrow_and_update().clone());
    if let Err(e) = send(conn, &ServerMsg::Prop(Prop::Approval(shown.clone()))).await {
        return cut(&e, &shown, ctx, trace);
    }
    // El estado, el acento y la posición solo son de la ventana y la isla: la ventana de `sudo` no los
    // recibe (RF-05).
    let wants_state = matches!(class, CallerClass::Window | CallerClass::Island);
    let mut state = ctx.state.clone();
    let mut ui = ctx.ui.subscribe();
    let mut last_state = None;
    if wants_state {
        let now = *state.borrow_and_update();
        let prefs = *ui.borrow_and_update();
        if let Err(e) = send(
            conn,
            &ServerMsg::Prop(Prop::State(state_str(now).to_owned())),
        )
        .await
        {
            return cut(&e, &shown, ctx, trace);
        }
        if let Err(e) = send_ui(conn, prefs).await {
            return cut(&e, &shown, ctx, trace);
        }
        last_state = Some(now);
    }
    // Meet solo es de la isla. Sin rama (cierre), la vista deja de cambiar y se deja de mirar.
    let island = class == CallerClass::Island;
    let mut view = ctx.meet.link.view();
    let mut whole_system = ctx.meet.whole_system.clone();
    let (mut view_open, mut whole_open) = (island, island);
    let mut last_meet = None;
    if island {
        let now = ctx
            .meet
            .prop(*view.borrow_and_update(), *whole_system.borrow_and_update());
        if let Err(e) = send(conn, &ServerMsg::Prop(Prop::Meet(now.clone()))).await {
            return cut(&e, &shown, ctx, trace);
        }
        last_meet = Some(now);
    }
    let mut turns: JoinSet<Result<Reply, oneshot::error::RecvError>> = JoinSet::new();
    // Las llamadas de Meet en curso, con su `id`. Soltarlas al cerrar anula un arranque que nadie
    // espera; una parada sigue sola.
    let mut meetings: JoinSet<(u64, Result<(), &'static str>)> = JoinSet::new();
    loop {
        enum Event {
            Line(Next),
            Approval,
            State,
            Ui,
            Turn(Reply),
            Meet,
            MeetDone(u64, Result<(), &'static str>),
        }
        let event = tokio::select! {
            next = next_line(conn, deadline) => Event::Line(next),
            changed = watch.changed() => {
                if changed.is_err() {
                    return trace.end("se cerró la fuente de aprobaciones", Closed::Eof);
                }
                Event::Approval
            }
            changed = state.changed(), if wants_state => {
                if changed.is_err() {
                    return trace.end("se cerró la fuente del estado", Closed::Eof);
                }
                Event::State
            }
            changed = ui.changed(), if wants_state => {
                if changed.is_err() {
                    return trace.end("se cerró la fuente de [ui]", Closed::Eof);
                }
                Event::Ui
            }
            Some(done) = turns.join_next(), if !turns.is_empty() => match done {
                Ok(Ok(reply)) => Event::Turn(reply),
                // El trabajador soltó el turno (cierre) o la tarea se abortó: no hay respuesta.
                Ok(Err(_)) | Err(_) => continue,
            },
            changed = view.changed(), if view_open => {
                view_open = changed.is_ok();
                Event::Meet
            }
            changed = whole_system.changed(), if whole_open => {
                whole_open = changed.is_ok();
                Event::Meet
            }
            Some(done) = meetings.join_next(), if !meetings.is_empty() => match done {
                Ok((id, result)) => Event::MeetDone(id, result),
                Err(e) => {
                    tracing::error!(error = %e, "tubería: la llamada de Meet cayó");
                    return trace.end("la llamada de Meet cayó", Closed::Eof);
                }
            },
        };
        match event {
            Event::Approval => {
                let now = visible(class, watch.borrow_and_update().clone());
                if now != shown {
                    shown = now;
                    if let Err(e) =
                        send(conn, &ServerMsg::Prop(Prop::Approval(shown.clone()))).await
                    {
                        return cut(&e, &shown, ctx, trace);
                    }
                }
            }
            Event::State => {
                let now = *state.borrow_and_update();
                // Un valor repetido no es un cambio.
                if last_state != Some(now) {
                    last_state = Some(now);
                    if let Err(e) = send(
                        conn,
                        &ServerMsg::Prop(Prop::State(state_str(now).to_owned())),
                    )
                    .await
                    {
                        return cut(&e, &shown, ctx, trace);
                    }
                }
            }
            Event::Ui => {
                let prefs = *ui.borrow_and_update();
                if let Err(e) = send_ui(conn, prefs).await {
                    return cut(&e, &shown, ctx, trace);
                }
            }
            Event::Turn(reply) => {
                let msg = match reply {
                    Ok((_, text)) => ServerMsg::Message {
                        role: Role::Assistant,
                        text,
                    },
                    // Lo pidió el usuario: no se le muestra como error.
                    Err(TurnError::Cancelled) => continue,
                    Err(e) => ServerMsg::Message {
                        role: Role::Error,
                        text: e.to_string(),
                    },
                };
                if let Err(e) = send(conn, &msg).await {
                    return cut(&e, &shown, ctx, trace);
                }
            }
            Event::Meet => {
                let now = ctx
                    .meet
                    .prop(*view.borrow_and_update(), *whole_system.borrow_and_update());
                if last_meet.as_ref() != Some(&now) {
                    last_meet = Some(now.clone());
                    if let Err(e) = send(conn, &ServerMsg::Prop(Prop::Meet(now))).await {
                        return cut(&e, &shown, ctx, trace);
                    }
                }
            }
            Event::MeetDone(id, result) => {
                if let Err(e) = send(conn, &reply_to(id, result)).await {
                    return cut(&e, &shown, ctx, trace);
                }
            }
            Event::Line(Next::Eof) => {
                return trace.end("el cliente cerró o falló la lectura", Closed::Eof);
            }
            Event::Line(Next::Idle) => {
                return trace.end("plazo sin mensajes vencido", Closed::Idle);
            }
            Event::Line(Next::Bad) => return trace.end("línea demasiado larga", Closed::Protocol),
            Event::Line(Next::Line(line)) => {
                deadline = idle_from_now();
                let Ok(call) = parse_call(&line) else {
                    return trace.end("línea que no se entiende", Closed::Protocol);
                };
                let result = match run_call(&call.call, class, ctx) {
                    Ok(Later::Done) => Ok(()),
                    Ok(Later::Turn(rx)) => {
                        turns.spawn(rx);
                        Ok(())
                    }
                    // La respuesta sale cuando la rama de Meet conteste.
                    Ok(Later::Meet(answer)) => {
                        let id = call.id;
                        meetings.spawn(async move { (id, answer.await) });
                        continue;
                    }
                    Err(why) => Err(why),
                };
                // Un `ReloadConfig` aceptado: el demonio espera este aviso para soltar la tubería.
                let restarting = result.is_ok() && matches!(call.call, CallKind::ReloadConfig);
                if let Err(e) = send(conn, &reply_to(call.id, result)).await {
                    return cut(&e, &shown, ctx, trace);
                }
                if restarting {
                    ctx.reload.replied.notify_one();
                }
            }
        }
    }
}

fn reply_to(id: u64, result: Result<(), &'static str>) -> ServerMsg {
    ServerMsg::Reply {
        id,
        ok: result.is_ok(),
        error: result.err().map(str::to_owned),
    }
}

/// Lo que queda de una llamada aceptada.
enum Later {
    /// Nada: se contesta ya.
    Done,
    /// Un texto en cola: se contesta ya y la respuesta del turno llegará por aquí.
    Turn(oneshot::Receiver<Reply>),
    /// Meet: se contesta con lo que diga la rama.
    Meet(Pin<Box<dyn Future<Output = Result<(), &'static str>> + Send>>),
}

/// Ejecuta una llamada. El `Err` es el texto para el cliente: nunca repite lo recibido.
fn run_call(call: &CallKind, class: CallerClass, ctx: &Ctx<'_>) -> Result<Later, &'static str> {
    // Sin `_ =>`: una llamada nueva tiene que decidir qué método de la tabla común le toca.
    let method = match call {
        CallKind::SendText { .. } => Method::SendText,
        CallKind::Approve { .. } => Method::Approve,
        CallKind::Reject { .. } => Method::Reject,
        CallKind::Cancel => Method::Cancel,
        // El mismo permiso que `ReloadConfig` en D-Bus: solo la ventana, que es quien guarda Ajustes.
        CallKind::ReloadUi | CallKind::ReloadConfig => Method::ReloadConfig,
        CallKind::StartMeet { .. } => Method::StartMeet,
        CallKind::StopMeet => Method::StopMeet,
    };
    if !allowed(method, class) {
        return Err("no permitido");
    }
    match call {
        CallKind::SendText { text, resume } => {
            // Como `Send` por D-Bus: un id de sesión es siempre positivo (T8, #117).
            if resume.is_some_and(|id| id <= 0) {
                return Err("la sesión no es válida");
            }
            let resume = resume.map(SessionId);
            daemon::enqueue_with(
                ctx.requests,
                ctx.shutdown,
                text,
                false,
                TurnChannel::Text,
                resume,
            )
            .map(|(rx, _turn)| Later::Turn(rx))
            .map_err(|e| match e {
                daemon::EnqueueError::Empty => "el mensaje está vacío",
                daemon::EnqueueError::TooLong => "el mensaje es demasiado largo",
                daemon::EnqueueError::Busy => "Dayana está ocupada",
                daemon::EnqueueError::Closed => "Dayana se está cerrando",
            })
        }
        CallKind::Cancel => {
            // Como por D-Bus: también corta lo que la voz diga o escuche.
            ctx.voice.cancel();
            ctx.slot.cancel();
            Ok(Later::Done)
        }
        CallKind::StartMeet { pid } => {
            if ctx.meet.off {
                return Err(meet::DISABLED);
            }
            // El PID lo comprueba la fábrica de la reunión contra las ventanas visibles.
            let (link, pid) = (ctx.meet.link.clone(), *pid);
            Ok(Later::Meet(Box::pin(
                async move { link.start_app(pid).await },
            )))
        }
        CallKind::StopMeet => {
            let link = ctx.meet.link.clone();
            // En su tarea: la parada se pide aunque la isla se vaya antes de la respuesta.
            let stopping = tokio::spawn(async move { link.stop().await.map(drop) });
            Ok(Later::Meet(Box::pin(async move {
                stopping.await.unwrap_or_else(|e| {
                    tracing::error!(error = %e, "tubería: la parada de la reunión cayó");
                    Err(meet::UNAVAILABLE)
                })
            })))
        }
        CallKind::Approve { approval, digest } => {
            let (id, by, view) = pending_for(*approval, class, ctx)?;
            if !digest_matches(&view, digest) {
                // Sin el texto, el título ni el nonce: solo que pasó y de qué aprobación.
                tracing::warn!(
                    id = id.get(),
                    "aprobación rechazada: el digest no es el de lo que se muestra"
                );
                return Err("lo mostrado no coincide");
            }
            answer(ctx, id, by, true)
        }
        CallKind::ReloadUi => ctx.ui.reload().map(|()| Later::Done).map_err(|e| {
            // `ConfigError` no lleva valores del archivo (solo la ruta y la línea).
            tracing::warn!(error = %e, "no se pudo releer [ui]; se mantiene lo anterior");
            "no se pudo leer config.toml"
        }),
        CallKind::ReloadConfig => request_reload(ctx).map(|()| Later::Done),
        CallKind::Reject { approval } => {
            let (id, by, _view) = pending_for(*approval, class, ctx)?;
            answer(ctx, id, by, false)
        }
    }
}

fn answer(
    ctx: &Ctx<'_>,
    id: ApprovalId,
    by: ApprovedBy,
    approve: bool,
) -> Result<Later, &'static str> {
    if ctx.approvals.answer(id, by, approve) {
        Ok(Later::Done)
    } else {
        Err("no se pudo contestar")
    }
}

/// La aprobación `approval` si esta clase puede contestarla y es la pendiente.
fn pending_for(
    approval: u64,
    class: CallerClass,
    ctx: &Ctx<'_>,
) -> Result<(ApprovalId, ApprovedBy, ApprovalView), &'static str> {
    let id = ApprovalId::new(approval).ok_or("id no válido")?;
    let by = approver(class, id).ok_or("no permitido")?;
    let view = ctx
        .approvals
        .watch()
        .borrow()
        .clone()
        .filter(|view| view.id == id)
        .ok_or("no está pendiente")?;
    Ok((id, by, view))
}

#[cfg(windows)]
pub mod os;

#[cfg(test)]
mod tests;
