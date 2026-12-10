//! W-05 (#32, RNF-04, ADR-65): la parte de `pipe_server` que solo existe en Windows. La tubería real
//! como [`Transport`], lo que el sistema dice de cada cliente, el lanzador de la ventana con su
//! *nonce* y el bucle que acepta conexiones. La política (qué se concede a quién) está en el módulo
//! padre y se prueba en Linux con dobles; aquí solo se enchufa a Win32.

use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Write};
use std::os::windows::io::{AsHandle, AsRawHandle};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use dayana_common::pipe::{MAX_LINE, NonceRole};
use dayana_common::shell_op::ShellOp;
use dayana_win32::{
    Child, disconnect_pipe, nonce_pipe, pipe_client_exe, process_creation_time, process_id,
    same_image, spawn_child, window_list, window_style,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::windows::named_pipe::NamedPipeServer;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use super::{
    Accept, ClientInfo, Ctx, MeetControl, NonceTable, ReloadControl, SudoUiChild, SudoUiLauncher,
    Transport, UiSource, accept_client, handle_connection, supervise_instances,
};
use crate::daemon::{Request, State, TurnSlot, VoiceLink, lock_recovering};
use crate::island::{IslandChild, IslandLauncher};
use crate::policy::approval::{ApprovalId, Approvals};
use crate::policy::caller::WindowChild;
use crate::tools::shell_windows::ShellOpRunner;

/// Una conexión de la tubería como líneas. Lo leído y aún no entregado vive en `buf`, así que
/// `read_line` se puede cancelar (lo usan un `select!` y un plazo) sin perder bytes.
pub struct PipeTransport {
    pipe: NamedPipeServer,
    buf: Vec<u8>,
    /// #148: la instancia ya atendió a otro cliente; ver `read_line`.
    reused: bool,
}

impl PipeTransport {
    pub fn new(pipe: NamedPipeServer) -> Self {
        Self {
            pipe,
            buf: Vec::new(),
            reused: false,
        }
    }

    /// Marca la instancia como reutilizada (ya atendió a otro cliente).
    #[must_use]
    pub fn reused(mut self) -> Self {
        self.reused = true;
        self
    }

    /// Devuelve la instancia (lo leído y no entregado se descarta) para desconectarla y reutilizarla.
    pub fn into_inner(self) -> NamedPipeServer {
        self.pipe
    }
}

impl Transport for PipeTransport {
    async fn read_line(&mut self) -> io::Result<Option<Vec<u8>>> {
        // Lo que sobró de la lectura anterior puede traer ya una línea entera.
        let mut from = 0;
        loop {
            if let Some(at) = self.buf[from..].iter().position(|b| *b == b'\n') {
                let mut line: Vec<u8> = self.buf.drain(..=from + at).collect();
                line.pop();
                return Ok(Some(line));
            }
            // `MAX_LINE` bytes más el `\n`: con uno más sin salto de línea, la línea no cabe.
            let room = MAX_LINE + 1 - self.buf.len();
            if room == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "línea demasiado larga",
                ));
            }
            from = self.buf.len();
            let mut chunk = [0u8; 4096];
            let want = room.min(chunk.len());
            let read = self.pipe.read(&mut chunk[..want]).await;
            // #148: `mio` no programa una lectura nueva en `connect` si queda anotado el resultado de la
            // conexión anterior (un `Eof` o un error de tubería), y la 1.ª lectura de una instancia
            // reutilizada lo devuelve antes que los bytes del cliente nuevo, que ya están escritos. No se
            // puede crear otra instancia en su lugar (la DACL de ADR-65 no da `FILE_CREATE_PIPE_INSTANCE`) ni
            // limpiar el resultado antes de `connect` (en Wine la instancia desconectada lo vuelve a
            // anotar siempre). Así que esa 1.ª lectura vacía se descarta una vez y se lee de nuevo: si el
            // cliente cerró de verdad, la segunda también da `Eof`, así que solo cuesta una lectura.
            if self.reused && self.buf.is_empty() {
                self.reused = false;
                if matches!(read, Ok(0) | Err(_)) {
                    tracing::debug!(
                        ?read,
                        "tubería: resultado viejo de la conexión anterior; se descarta"
                    );
                    continue;
                }
            }
            let n = read?;
            if n == 0 {
                return if self.buf.is_empty() {
                    Ok(None)
                } else {
                    Err(io::ErrorKind::UnexpectedEof.into())
                };
            }
            self.buf.extend_from_slice(&chunk[..n]);
        }
    }

    async fn write_line(&mut self, line: &[u8]) -> io::Result<()> {
        self.pipe.write_all(line).await
    }
}

/// Lo que dice el sistema del cliente conectado. Falla cerrado: sin poder comprobarlo todo queda
/// [`ClientInfo::Unverified`] y `handle_connection` rechaza la conexión sin leer nada. El PID y la hora
/// de creación salen del MISMO *handle* que la ruta del exe. `ui_exe` es la imagen esperada: la de la
/// interfaz (`dayana-win-ui.exe`), la misma que lanza `WindowLauncher`; no la del demonio (ADR-65).
fn client_info(pipe: &NamedPipeServer, ui_exe: &Path) -> ClientInfo {
    let checked = (|| -> io::Result<ClientInfo> {
        let (process, exe) = pipe_client_exe(pipe)?;
        if !same_image(&exe, ui_exe) {
            // El PID solo va al registro (#148, H3): si no se obtiene, queda sin él y el rechazo es el mismo.
            let pid = process_id(&process).ok();
            // Solo el nombre del exe, sin la ruta del usuario.
            tracing::info!(pid, exe = ?exe.file_name(), "tubería: cliente con otra imagen; se rechaza");
            return Ok(ClientInfo::Unverified { pid });
        }
        let (pid, creation_time) = (process_id(&process)?, process_creation_time(&process)?);
        tracing::info!(pid, creation_time, "tubería: cliente verificado");
        Ok(ClientInfo::Verified { pid, creation_time })
    })();
    checked.unwrap_or_else(|e| {
        tracing::warn!(error = %e, "tubería: no se pudo comprobar al cliente; se rechaza");
        ClientInfo::Unverified { pid: None }
    })
}

/// Qué hijo de `dayana-win-ui` se lanza.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChildMode {
    Window,
    Island,
    /// La ventana de administrador de esa petición (W-08a).
    Sudo(ApprovalId),
}

/// Los argumentos del hijo: `--window`, `--island` o `--sudo <id>`, y `--nonce-handle <n> --server-pid <p>` (D3,
/// W-06b C). El PID del demonio no es secreto (un lanzador falso no tiene el *nonce*): el hijo lo
/// compara con el del servidor de la tubería ANTES de darle el *nonce*.
fn window_args(mode: ChildMode, read_handle: usize, server_pid: u32) -> Vec<OsString> {
    let mut args = match mode {
        ChildMode::Window => vec!["--window".to_owned()],
        ChildMode::Island => vec!["--island".to_owned()],
        ChildMode::Sudo(id) => vec!["--sudo".to_owned(), id.get().to_string()],
    };
    args.extend([
        "--nonce-handle".to_owned(),
        read_handle.to_string(),
        "--server-pid".to_owned(),
        server_pid.to_string(),
    ]);
    args.into_iter().map(OsString::from).collect()
}

/// Lanza `dayana-win-ui` en `mode` con la lectura de una tubería anónima como único *handle* heredado y
/// la suelta. Devuelve el hijo y la escritura, para dar el *nonce* cuando ya se sabe su PID y su hora de
/// creación. Es el paso común de la ventana y de la isla (ADR-65, M11).
// shortcut: ventana de herencia del nonce frente a otro CreateProcess; mutex compartido spawn_lock si se
// vuelve un problema real (`spawn_child` no toma `dayana_win32::spawn_lock()`)
fn spawn_ui(ui_exe: &Path, mode: ChildMode) -> io::Result<(Child, File)> {
    let (read, write) = nonce_pipe()?;
    let args = window_args(mode, read.as_raw_handle() as usize, std::process::id());
    let child = spawn_child(ui_exe, &args, &[read.as_handle()])?;
    drop(read);
    Ok((child, write))
}

/// Los argumentos del hijo de una orden: `--shell-op --op-handle <n>`.
fn shell_op_args(read_handle: usize) -> Vec<OsString> {
    vec![
        OsString::from("--shell-op"),
        OsString::from("--op-handle"),
        OsString::from(read_handle.to_string()),
    ]
}

/// El [`ShellOpRunner`] real (W-08a, ADR-66): `dayana-win-ui --shell-op` con la lectura de una
/// tubería anónima como único *handle* heredado. Cada orden, un hijo.
#[derive(Debug)]
pub struct ShellOpSpawner {
    ui_exe: PathBuf,
}

impl ShellOpSpawner {
    /// `ui_exe`: ruta absoluta de `dayana-win-ui.exe`.
    pub fn new(ui_exe: PathBuf) -> Self {
        Self { ui_exe }
    }
}

impl ShellOpRunner for ShellOpSpawner {
    fn run(&self, op: &ShellOp, timeout: Duration) -> io::Result<u32> {
        let line = op.to_line().map_err(io::Error::other)?;
        let (read, mut write) = nonce_pipe()?;
        let args = shell_op_args(read.as_raw_handle() as usize);
        let child = spawn_child(&self.ui_exe, &args, &[read.as_handle()])?;
        // Sin la lectura aquí, un hijo muerto rompe la escritura en vez de dejarla colgada.
        drop(read);
        // shortcut: la escritura no tiene plazo propio; la acota el hijo, que sale si no lee la orden
        // en 5 s. Escribir desde otro hilo si un hijo colgado sin leer llega a verse.
        let sent = write.write_all(line.as_bytes());
        // El final de la tubería es lo que le dice al hijo que la orden está entera.
        drop(write);
        let ended = sent.and_then(|()| child.wait(timeout));
        if ended.is_err()
            && let Err(e) = child.terminate()
        {
            tracing::warn!(error = %e, "no se pudo terminar el proceso auxiliar");
        }
        ended
    }
}

/// Lanza `dayana-win-ui --window` con su *nonce* (ADR-65, M11) y no deja más de una ventana viva.
pub struct WindowLauncher {
    ui_exe: PathBuf,
    child: Mutex<Option<Child>>,
    /// Instantes de los últimos relanzados forzados (se mató a un hijo vivo), para el tope por minuto.
    forced: Mutex<Vec<Instant>>,
    /// Lo que se espera a que un hijo vivo muestre su ventana antes de darlo por atascado (#148).
    grace: Duration,
    /// Trae al frente la ventana del hijo (RF-06.2). Gancho de prueba: en producción, siempre
    /// [`bring_window_to_front`].
    to_front: fn(u32) -> io::Result<bool>,
}

/// Plazo para que la interfaz recién lanzada muestre su ventana. Pasado, un hijo vivo sin ventana se
/// olvida y se relanza; antes, relanzar duplicaría ventanas.
const WINDOW_GRACE: Duration = Duration::from_secs(10);

/// Como mucho `MAX_FORCED_RELAUNCHES` relanzados forzados en `FORCED_RELAUNCH_WINDOW` (#148).
const MAX_FORCED_RELAUNCHES: usize = 3;
const FORCED_RELAUNCH_WINDOW: Duration = Duration::from_secs(60);

/// Segundos entre 1601 (origen de FILETIME) y 1970 (origen de Unix).
const FILETIME_UNIX_SECS: u64 = 11_644_473_600;

/// Edad de un proceso a partir de su hora de creación (FILETIME, en pasos de 100 ns).
fn age_of(born: u64) -> Duration {
    // shortcut: con el reloj antes de 1970 o retrasado, la edad sale 0 y el hijo cuenta como recién
    // lanzado (no se relanza de más); mejorar si se ve un reloj inestable.
    let unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let now =
        (unix.as_secs() + FILETIME_UNIX_SECS) * 10_000_000 + u64::from(unix.subsec_nanos() / 100);
    Duration::from_nanos(now.saturating_sub(born).saturating_mul(100))
}

impl WindowLauncher {
    /// `ui_exe`: ruta absoluta de `dayana-win-ui.exe`, en la forma de `final_path`. Es a la vez lo que
    /// se lanza y la imagen que se exige a los clientes de la tubería: un solo campo.
    pub fn new(ui_exe: PathBuf) -> Self {
        Self {
            ui_exe,
            child: Mutex::new(None),
            forced: Mutex::new(Vec::new()),
            grace: WINDOW_GRACE,
            to_front: bring_window_to_front,
        }
    }

    pub fn ui_exe(&self) -> &Path {
        &self.ui_exe
    }

    /// Orden: tubería anónima, hijo con SOLO la lectura en su lista de *handles*, se suelta la lectura,
    /// se emite el *nonce* atado al PID y la hora del hijo y se escribe. Si algo falla antes de escribir,
    /// soltar la escritura hace que el hijo lea el final y salga. El *nonce* nunca va en argv ni en el
    /// registro.
    pub fn open(&self, nonces: &Mutex<NonceTable>) -> io::Result<()> {
        // Con el candado tomado todo el rato: dos `OpenWindow` seguidos no lanzan dos hijos.
        let mut slot = lock_recovering(&self.child, "de la ventana lanzada");
        if let Some(child) = slot.as_ref() {
            match child.wait(Duration::ZERO) {
                // El hijo sigue vivo: si su ventana ya existe, se trae al frente (RF-06.2).
                Err(e) if e.kind() == io::ErrorKind::TimedOut => {
                    let pid = child.pid();
                    let age_ms = age_of(child.creation_time()).as_millis();
                    // #148: cada rama deja su línea con el PID y la edad del hijo; antes un `Ok` sin lanzar
                    // no decía nada y la 4.ª ventana de la G3 no dejó rastro.
                    match (self.to_front)(pid) {
                        Ok(true) => {
                            tracing::info!(pid, age_ms, "ventana: ya abierta; se trae al frente");
                            return Ok(());
                        }
                        Ok(false) if age_ms < self.grace.as_millis() => {
                            tracing::info!(
                                pid,
                                age_ms,
                                "ventana: la interfaz aún arranca; se espera"
                            );
                            return Ok(());
                        }
                        // Vivo pero sin ventana pasado el plazo (#148): se termina y se relanza.
                        Ok(false) => tracing::warn!(
                            pid,
                            age_ms,
                            "ventana: la interfaz sigue viva sin ventana; se termina y se relanza"
                        ),
                        // Traerla al frente falla a menudo con una ventana SANA (bloqueo de primer plano de
                        // Windows): matarla perdería lo escrito y dejaría que un `OpenWindow` repetido la
                        // relance en bucle. Se da por existente y se deja la ranura como está (H2).
                        Err(front) => {
                            tracing::warn!(
                                pid,
                                age_ms,
                                error = %front,
                                "ventana: no se pudo traer al frente; se deja la interfaz como está"
                            );
                            return Ok(());
                        }
                    }
                    // Lo lanzamos nosotros, con su handle: se termina para no dejar procesos huérfanos, se
                    // suelta la ranura y se lanza otra interfaz. Con tope por minuto: un proceso local que
                    // repita `OpenWindow` no puede matar y relanzar la ventana en bucle.
                    let now = Instant::now();
                    let mut forced = lock_recovering(&self.forced, "de los relanzados forzados");
                    // shortcut: tope fijo de 3 por minuto; hacerlo configurable si una máquina lenta lo roza.
                    forced.retain(|t| now.duration_since(*t) < FORCED_RELAUNCH_WINDOW);
                    if forced.len() >= MAX_FORCED_RELAUNCHES {
                        tracing::warn!(
                            pid,
                            age_ms,
                            "ventana: tope de relanzados forzados por minuto; se deja la interfaz como está"
                        );
                        return Ok(());
                    }
                    // Si no se puede terminar, la ranura se conserva (se reintenta en la siguiente llamada):
                    // vaciarla dejaría un huérfano y abriría una 2.ª ventana.
                    if let Err(e) = child.terminate() {
                        tracing::warn!(pid, age_ms, error = %e, "ventana: no se pudo terminar la interfaz atascada");
                        return Ok(());
                    }
                    forced.push(now);
                    drop(forced);
                    // shortcut: el nonce del hijo terminado queda en la tabla hasta que caduque (atado a su
                    // PID y hora, nadie más lo canjea); añadir un retiro en NonceTable si crece.
                    *slot = None;
                }
                // No se sabe en qué estado queda el hijo: no se guarda un hijo que no se puede vigilar.
                Err(e) => {
                    *slot = None;
                    return Err(e);
                }
                Ok(code) => {
                    // La ventana anterior terminó (con la X o con error): queda su PID, su edad y el código.
                    let (pid, age_ms) = (child.pid(), age_of(child.creation_time()).as_millis());
                    if code == 0 {
                        tracing::info!(
                            pid,
                            age_ms,
                            code,
                            "ventana: la interfaz anterior terminó; se lanza otra"
                        );
                    } else {
                        tracing::warn!(
                            pid,
                            age_ms,
                            code,
                            "ventana: la interfaz anterior terminó con error"
                        );
                    }
                    *slot = None;
                }
            }
        }
        let (child, mut write) = spawn_ui(&self.ui_exe, ChildMode::Window)?;
        let (pid, born) = (child.pid(), child.creation_time());
        tracing::info!(pid, age_ms = 0, "ventana: interfaz lanzada");
        *slot = Some(child);
        let nonce = lock_recovering(nonces, "de los nonce de la tubería").issue(
            NonceRole::Window,
            pid,
            born,
        )?;
        write.write_all(&nonce)?;
        Ok(())
    }
}

/// Trae al frente la ventana del hijo `pid` si ya existe (RF-06.2) y da `true`; `false` si todavía no
/// hay ninguna (aún arranca o está atascado: lo decide quien llama según la edad del hijo).
fn bring_window_to_front(pid: u32) -> io::Result<bool> {
    let windows = window_list::visible_windows()?;
    let Some(window) = windows.iter().find(|w| w.pid == pid) else {
        return Ok(false);
    };
    window_style::bring_to_front(window.hwnd).map(|()| true)
}

/// El lanzador real de la isla (`dayana-win-ui --island`) para [`crate::island::supervise`].
pub struct IslandSpawner {
    ui_exe: PathBuf,
}

impl IslandSpawner {
    /// `ui_exe`: la misma imagen que lanza `WindowLauncher`.
    pub fn new(ui_exe: PathBuf) -> Self {
        Self { ui_exe }
    }
}

/// La isla lanzada. La escritura de su tubería del *nonce* se suelta al dárselo, para que el hijo vea el
/// final.
pub struct IslandProcess {
    child: Arc<Child>,
    write: Option<File>,
}

impl IslandLauncher for IslandSpawner {
    type Child = IslandProcess;

    fn launch(&mut self) -> io::Result<IslandProcess> {
        let (child, write) = spawn_ui(&self.ui_exe, ChildMode::Island)?;
        Ok(IslandProcess {
            child: Arc::new(child),
            write: Some(write),
        })
    }
}

impl IslandChild for IslandProcess {
    fn pid(&self) -> u32 {
        self.child.pid()
    }

    fn creation_time(&self) -> u64 {
        self.child.creation_time()
    }

    fn give_nonce(&mut self, nonce: &[u8; 32]) -> io::Result<()> {
        let mut write = self
            .write
            .take()
            .ok_or_else(|| io::Error::other("el nonce de la isla ya se dio"))?;
        write.write_all(nonce)
    }

    async fn exited(&mut self) -> io::Result<u32> {
        let child = Arc::clone(&self.child);
        // La espera bloquea un hilo: fuera del runtime, que es de un solo hilo.
        tokio::task::spawn_blocking(move || {
            loop {
                match child.wait(Duration::MAX) {
                    // `wait` tiene un tope (unos 49 días): se vuelve a esperar.
                    Err(e) if e.kind() == io::ErrorKind::TimedOut => {}
                    done => return done,
                }
            }
        })
        .await
        .map_err(io::Error::other)?
    }
}

/// El lanzador real de la ventana `--sudo` (`dayana-win-ui --sudo <id>`, W-08a), para
/// [`super::SudoNonceSpawner`].
#[derive(Debug)]
pub struct SudoUiSpawner {
    ui_exe: PathBuf,
}

impl SudoUiSpawner {
    /// `ui_exe`: la misma imagen que lanza `WindowLauncher`.
    pub fn new(ui_exe: PathBuf) -> Self {
        Self { ui_exe }
    }
}

/// La ventana `--sudo` lanzada y la escritura de su tubería del *nonce*, que se suelta al dárselo.
#[derive(Debug)]
pub struct SudoProcess {
    child: Child,
    write: Option<File>,
}

impl SudoUiLauncher for SudoUiSpawner {
    type Child = SudoProcess;

    fn launch(&self, id: ApprovalId) -> io::Result<SudoProcess> {
        let (child, write) = spawn_ui(&self.ui_exe, ChildMode::Sudo(id))?;
        Ok(SudoProcess {
            child,
            write: Some(write),
        })
    }
}

impl WindowChild for SudoProcess {
    fn pid(&self) -> u32 {
        self.child.pid()
    }

    fn try_wait(&mut self) -> io::Result<Option<String>> {
        match self.child.wait(Duration::ZERO) {
            Ok(code) => Ok(Some(format!("código {code}"))),
            Err(e) if e.kind() == io::ErrorKind::TimedOut => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn kill(&mut self) -> io::Result<()> {
        self.child.terminate()
    }

    fn wait(&mut self) -> io::Result<()> {
        // Con plazo: se llama al soltar la ranura, desde el hilo del runtime.
        self.child.wait(Duration::from_secs(5)).map(drop)
    }
}

impl SudoUiChild for SudoProcess {
    fn creation_time(&self) -> u64 {
        self.child.creation_time()
    }

    fn give_nonce(&mut self, nonce: &[u8; 32]) -> io::Result<()> {
        let mut write = self
            .write
            .take()
            .ok_or_else(|| io::Error::other("el nonce de la ventana sudo ya se dio"))?;
        write.write_all(nonce)
    }
}

/// Todo lo que las conexiones comparten con el demonio. Va en un `Arc` porque cada conexión es una tarea.
pub struct Shared {
    /// En un `Arc` porque el supervisor de la isla también emite *nonce* (W-10a).
    pub nonces: Arc<Mutex<NonceTable>>,
    pub approvals: Arc<Approvals>,
    pub requests: mpsc::Sender<Request>,
    pub shutdown: CancellationToken,
    pub slot: Arc<TurnSlot>,
    /// La voz: `Cancel` la corta y la bandeja la silencia (W-09c).
    pub voice: Arc<VoiceLink>,
    pub launcher: WindowLauncher,
    /// El estado que se manda a la ventana y a la isla (W-10a).
    pub state: watch::Receiver<State>,
    /// `[ui]` (acento y posición de la isla), para la ventana y la isla (W-10a, RF-06.12, W-11b).
    pub ui: UiSource,
    /// Meet, para la isla (W-12a).
    pub meet: MeetControl,
    /// El reinicio que pide `ReloadConfig` (#117, T9).
    pub reload: ReloadControl,
}

/// Atiende las instancias de `pool` (el conjunto de `create_pipe_pool`), una tarea por instancia. Las
/// instancias se reutilizan y no se crea ninguna nueva (la DACL cerrada no lo permite): el sistema da
/// `ERROR_PIPE_BUSY` al cliente que llega con todas ocupadas. Devuelve `Ok` al cancelarse `shutdown` y
/// `Err` solo cuando ya no queda ninguna instancia viva.
pub async fn serve_pipe(pool: Vec<NamedPipeServer>, shared: Arc<Shared>) -> io::Result<()> {
    let mut instances: JoinSet<()> = JoinSet::new();
    for (index, pipe) in pool.into_iter().enumerate() {
        instances.spawn(serve_instance(index, pipe, Arc::clone(&shared)));
    }
    supervise_instances(instances, &shared.shutdown).await
}

/// Una instancia: espera un cliente, lo atiende, la desconecta y vuelve a esperar. Termina solo si no
/// se puede desconectar (sin recrearla, esa instancia se pierde y las demás siguen) o al apagar. Si
/// `connect` falla seguido, la pausa crece hasta `BACKOFF_MAX` y solo se registra de vez en cuando
/// (`accept_client`).
async fn serve_instance(index: usize, mut pipe: NamedPipeServer, shared: Arc<Shared>) {
    let mut served: u32 = 0;
    let mut failures: u32 = 0;
    let mut pause = Duration::ZERO;
    loop {
        match accept_client(
            pipe.connect(),
            || disconnect_pipe(&pipe),
            &shared.shutdown,
            &mut failures,
            &mut pause,
        )
        .await
        {
            Accept::Client => {}
            Accept::Retry => continue,
            Accept::Stop => return,
        }
        served = served.saturating_add(1);
        // `conexion` cuenta las de ESTA instancia: la 2.ª es la primera reutilización (#148).
        tracing::info!(
            instancia = index,
            conexion = served,
            "tubería: cliente conectado"
        );
        let info = client_info(&pipe, shared.launcher.ui_exe());
        let mut transport = PipeTransport::new(pipe);
        if served > 1 {
            transport = transport.reused();
        }
        let open = || shared.launcher.open(&shared.nonces);
        let ctx = Ctx {
            nonces: &shared.nonces,
            approvals: &shared.approvals,
            requests: &shared.requests,
            shutdown: &shared.shutdown,
            slot: &shared.slot,
            voice: &shared.voice,
            state: &shared.state,
            ui: &shared.ui,
            meet: &shared.meet,
            reload: &shared.reload,
            open_window: &open,
        };
        let closed = handle_connection(&mut transport, info, &ctx).await;
        pipe = transport.into_inner();
        let disconnected = disconnect_pipe(&pipe);
        tracing::info!(
            instancia = index,
            conexion = served,
            ?closed,
            desconexion = ?disconnected.as_ref().map_err(ToString::to_string),
            "tubería: instancia liberada"
        );
        if let Err(e) = disconnected {
            tracing::error!(error = %e, "tubería: no se pudo desconectar la instancia; se pierde");
            return;
        }
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje
mod tests {
    use std::fs::{File, OpenOptions};
    use std::io::Read;
    use std::os::windows::fs::OpenOptionsExt;
    use std::thread::JoinHandle;

    use dayana_common::accent::Accent;
    use dayana_common::island::IslandPosition;
    use dayana_win32::create_pipe_pool;

    use super::super::UiPrefs;
    use super::*;

    fn pipe_name(tag: &str) -> String {
        format!(
            r"\\.\pipe\dayana-w05-transport-{tag}-{}",
            std::process::id()
        )
    }

    /// Un cliente como el real (`std::fs`), con exactamente los derechos que concede la DACL.
    fn open_client(name: &str) -> io::Result<File> {
        OpenOptions::new().access_mode(0x0012_0083).open(name)
    }

    /// Un servidor ya conectado a un cliente que ejecuta `script` en su propio hilo.
    async fn connected<T: Send + 'static>(
        tag: &str,
        script: impl FnOnce(File) -> T + Send + 'static,
    ) -> (PipeTransport, JoinHandle<T>) {
        let name = pipe_name(tag);
        let server = create_pipe_pool(&name, 1).expect("servidor").remove(0);
        let client = std::thread::spawn(move || script(open_client(&name).expect("cliente")));
        server.connect().await.expect("conexión");
        (PipeTransport::new(server), client)
    }

    #[tokio::test]
    async fn lines_arrive_whole_even_when_the_wait_is_cut_in_the_middle_of_one() {
        let (mut transport, client) = connected("lineas", |mut file| {
            file.write_all(b"hola\nab").expect("escribir");
            std::thread::sleep(Duration::from_millis(400));
            file.write_all(b"c\nsin salto").expect("escribir");
        })
        .await;
        assert_eq!(
            transport.read_line().await.expect("línea 1"),
            Some(b"hola".to_vec())
        );
        // Cortar la espera a media línea (lo hacen el `select!` y el plazo) no pierde lo ya leído.
        let cut = tokio::time::timeout(Duration::from_millis(100), transport.read_line()).await;
        assert!(cut.is_err(), "la línea 2 aún no está entera: {cut:?}");
        assert_eq!(
            transport.read_line().await.expect("línea 2"),
            Some(b"abc".to_vec())
        );
        client.join().expect("el cliente termina");
        // El cliente cerró con «sin salto» a medias: no es un mensaje.
        let err = transport.read_line().await.expect_err("truncada");
        assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof, "{err}");
    }

    #[tokio::test]
    async fn a_clean_close_is_none_and_write_line_reaches_the_client() {
        let (mut transport, client) = connected("cierre", |mut file| {
            let mut got = [0u8; 3];
            file.read_exact(&mut got)
                .expect("la respuesta del servidor");
            got
        })
        .await;
        transport.write_line(b"ok\n").await.expect("escribir");
        assert_eq!(&client.join().expect("el cliente termina"), b"ok\n");
        assert_eq!(transport.read_line().await.expect("EOF"), None);
    }

    #[tokio::test]
    async fn a_line_over_the_limit_is_an_error_and_never_holds_more_than_the_limit_plus_one() {
        let (mut transport, client) = connected("larga", |mut file| {
            let line = vec![b'a'; MAX_LINE + 1];
            // El servidor deja de leer al pasarse y suelta la tubería: aquí la escritura puede fallar.
            file.write_all(&line)
                .and_then(|()| file.write_all(b"\n"))
                .is_ok()
        })
        .await;
        let err = transport.read_line().await.expect_err("más de 1 MiB");
        assert_eq!(err.kind(), io::ErrorKind::InvalidData, "{err}");
        assert!(
            transport.buf.len() <= MAX_LINE + 1,
            "se acumularon {} bytes",
            transport.buf.len()
        );
        drop(transport);
        client.join().expect("el cliente termina");
    }

    /// A1: la imagen que se exige es la de la interfaz, la que también lanza `WindowLauncher`. Aquí el
    /// cliente es este mismo proceso de pruebas.
    #[tokio::test]
    async fn the_client_is_checked_against_the_launchers_image_and_its_pid_and_time_are_read() {
        let (transport, client) = connected("imagen", |file| file).await;
        let _client = client.join().expect("el cliente termina");
        let me = dayana_win32::final_path(&std::env::current_exe().expect("current_exe"))
            .expect("final_path");
        let dir = tempfile::tempdir().expect("carpeta temporal");

        let launcher = WindowLauncher::new(me);
        let info = client_info(&transport.pipe, launcher.ui_exe());
        let ClientInfo::Verified { pid, creation_time } = info else {
            panic!("la imagen esperada es la de este proceso");
        };
        assert_eq!(pid, std::process::id());
        let (process, _) = pipe_client_exe(&transport.pipe).expect("pipe_client_exe");
        assert_eq!(
            creation_time,
            process_creation_time(&process).expect("hora de creación")
        );
        assert_ne!(creation_time, 0);

        // Otra imagen (la del demonio en vez de la de la interfaz, por ejemplo): se rechaza.
        let other = WindowLauncher::new(dir.path().join("dayana-win-ui.exe"));
        assert_eq!(
            client_info(&transport.pipe, other.ui_exe()),
            ClientInfo::Unverified {
                pid: Some(std::process::id())
            }
        );
    }

    /// Un `Shared` mínimo para `serve_pipe`: sin trabajador (la cola nadie la lee) y con una ruta de
    /// interfaz que no existe (estas pruebas no abren ninguna ventana).
    fn shared(shutdown: &CancellationToken) -> Arc<Shared> {
        shared_with(
            shutdown,
            ReloadControl {
                paths: dayana_common::paths::Paths::resolve_windows(
                    Path::new(r"C:\no\existe"),
                    Path::new(r"C:\no\existe\Roaming"),
                    Path::new(r"C:\no\existe\Local"),
                ),
                tx: mpsc::channel(1).0,
                reloading: std::sync::atomic::AtomicBool::new(false),
                replied: Arc::default(),
            },
        )
        .0
    }

    /// Lo mismo con el `ReloadControl` que se le dé. Devuelve también el emisor del estado: si se suelta,
    /// `state.changed()` da `Err` y `serve_connection` cierra a la ventana con `Closed::Eof` al instante.
    fn shared_with(
        shutdown: &CancellationToken,
        reload: ReloadControl,
    ) -> (Arc<Shared>, watch::Sender<State>) {
        shared_with_launcher(
            shutdown,
            reload,
            WindowLauncher::new(PathBuf::from(r"C:\no\existe\dayana-win-ui.exe")),
        )
    }

    /// Lo mismo con el lanzador que se le dé (#148).
    fn shared_with_launcher(
        shutdown: &CancellationToken,
        reload: ReloadControl,
        launcher: WindowLauncher,
    ) -> (Arc<Shared>, watch::Sender<State>) {
        let (requests, _rx) = mpsc::channel(1);
        let (state_tx, state) = watch::channel(State::Idle);
        let shared = Arc::new(Shared {
            nonces: Arc::new(Mutex::new(NonceTable::new(
                dayana_win32::random_bytes::<32>,
            ))),
            approvals: Approvals::new(),
            requests,
            shutdown: shutdown.clone(),
            slot: Arc::new(TurnSlot::default()),
            voice: VoiceLink::new(),
            launcher,
            state,
            ui: UiSource::new(
                PathBuf::from(r"C:\no\existe\config.toml"),
                UiPrefs {
                    accent: Accent::default(),
                    island_position: IslandPosition::default(),
                },
            ),
            meet: MeetControl {
                link: crate::meet::link().0,
                whole_system: watch::channel(false).1,
                off: false,
            },
            reload,
        });
        (shared, state_tx)
    }

    /// Un `Transport` que delega y registra lo que pasa (diagnóstico T9). No imprime lo leído (lleva el
    /// *nonce*): solo su tamaño. Lo escrito sí, ya interpretado: son `ServerMsg`, sin secretos.
    struct DiagTransport<'a> {
        inner: &'a mut PipeTransport,
    }

    impl Transport for DiagTransport<'_> {
        async fn read_line(&mut self) -> io::Result<Option<Vec<u8>>> {
            let read = self.inner.read_line().await;
            match &read {
                Ok(Some(line)) => {
                    eprintln!("[T9diag] servidor: leída una línea de {} bytes", line.len())
                }
                Ok(None) => {
                    eprintln!("[T9diag] servidor: read_line -> None (cierre limpio del cliente)")
                }
                Err(e) => eprintln!(
                    "[T9diag] servidor: read_line error kind={:?} raw={:?}",
                    e.kind(),
                    e.raw_os_error()
                ),
            }
            read
        }

        async fn write_line(&mut self, line: &[u8]) -> io::Result<()> {
            let shown =
                dayana_common::pipe::parse_server_msg(line.strip_suffix(b"\n").unwrap_or(line));
            let written = self.inner.write_line(line).await;
            match &written {
                Ok(()) => eprintln!("[T9diag] servidor: escrito {shown:?}"),
                Err(e) => eprintln!(
                    "[T9diag] servidor: write_line error kind={:?} raw={:?} ({shown:?})",
                    e.kind(),
                    e.raw_os_error()
                ),
            }
            written
        }
    }

    fn io_diag(step: &str, e: &io::Error) -> String {
        format!("{step}: kind={:?} raw={:?} {e}", e.kind(), e.raw_os_error())
    }

    /// Una carpeta de datos con un `config.toml` válido y sin `secrets.bin` (arranque degradado: no
    /// depende de DPAPI).
    fn reload_paths(root: &Path) -> dayana_common::paths::Paths {
        let paths = dayana_common::paths::Paths::resolve_windows(
            root,
            &root.join("Roaming"),
            &root.join("Local"),
        );
        std::fs::create_dir_all(&paths.config_dir).expect("config_dir");
        std::fs::create_dir_all(&paths.data_dir).expect("data_dir");
        std::fs::write(
            &paths.config_file,
            "[[providers]]\nkind = \"groq\"\nmodel = \"llama-x\"\n",
        )
        .expect("config.toml");
        paths
    }

    /// El cliente de las pruebas de `ReloadConfig`: dice `Hello` y pide `ReloadConfig`. Con `gate`, no
    /// lee hasta que el servidor suelta la tubería (el caso difícil: el `CloseHandle` con la respuesta
    /// aún sin leer). Cada paso se imprime y cualquier fallo vuelve como `Err` con su paso, nunca como
    /// un `panic` que mate el hilo sin mensaje.
    fn diag_client(
        file: File,
        nonce: [u8; 32],
        gate: Option<std::sync::mpsc::Receiver<()>>,
    ) -> Result<dayana_common::pipe::ServerMsg, String> {
        use dayana_common::pipe::{
            Call, CallKind, Opening, ServerMsg, encode_line, parse_server_msg,
        };
        use std::io::BufRead;

        let fail = |msg: String| {
            eprintln!("[T9diag] cliente: FALLO {msg}");
            msg
        };
        eprintln!("[T9diag] cliente: conectado");
        let mut lines = encode_line(&Opening::Hello { nonce })
            .map_err(|e| fail(format!("codificar Hello: {e}")))?;
        let ask = Call {
            id: 1,
            call: CallKind::ReloadConfig,
        };
        lines.extend(encode_line(&ask).map_err(|e| fail(format!("codificar llamada: {e}")))?);
        (&file)
            .write_all(&lines)
            .map_err(|e| fail(io_diag("escribir Hello+ReloadConfig", &e)))?;
        eprintln!(
            "[T9diag] cliente: Hello y ReloadConfig escritos ({} bytes)",
            lines.len()
        );
        if let Some(gate) = gate {
            eprintln!("[T9diag] cliente: esperando soltado (hasta 10 s)");
            match gate.recv_timeout(Duration::from_secs(10)) {
                Ok(()) => eprintln!("[T9diag] cliente: soltado recibido"),
                Err(e) => {
                    return Err(fail(format!(
                        "soltado no recibido (timeout o emisor caído): {e:?}"
                    )));
                }
            }
        }
        let mut reader = std::io::BufReader::new(file);
        loop {
            let mut line = Vec::new();
            reader
                .read_until(b'\n', &mut line)
                .map_err(|e| fail(io_diag("leer línea", &e)))?;
            if !line.ends_with(b"\n") {
                return Err(fail(format!(
                    "línea truncada o cierre: {} bytes",
                    line.len()
                )));
            }
            let parsed = parse_server_msg(&line[..line.len() - 1]);
            eprintln!("[T9diag] cliente: leído {parsed:?}");
            match parsed {
                Ok(reply @ ServerMsg::Reply { .. }) => return Ok(reply),
                Ok(_prop) => {}
                Err(e) => return Err(fail(format!("mensaje ilegible: {e}"))),
            }
        }
    }

    /// Lo que se sabe del servidor al fallar: la bandera y si `replied` guardaba permiso.
    async fn diag_server_state(shared: &Shared) {
        let permit = tokio::time::timeout(Duration::ZERO, shared.reload.replied.notified())
            .await
            .is_ok();
        eprintln!(
            "[T9diag] servidor: reloading={} replied_tenía_permiso={permit}",
            shared
                .reload
                .reloading
                .load(std::sync::atomic::Ordering::SeqCst)
        );
    }

    /// #117 T9: con la tubería de verdad, la respuesta `Ok` de `ReloadConfig` llega ENTERA al cliente
    /// aunque el demonio suelte la tubería en cuanto recibe el aviso (lo que hace `serve`), 20 veces.
    /// Usa la conexión real (`connected`) y `handle_connection` con un cliente ya verificado: no abre
    /// micrófono, cámara ni altavoz, ni lanza ninguna ventana.
    #[tokio::test]
    #[ignore = "PC real: tubería nombrada de verdad, sin micrófono ni ventanas"]
    async fn twenty_reload_config_replies_arrive_whole_when_the_pipe_is_dropped_on_the_signal() {
        use dayana_common::pipe::ServerMsg;

        let dir = tempfile::tempdir().expect("carpeta");
        let paths = reload_paths(dir.path());
        for i in 0..20 {
            eprintln!("[T9diag] --- vuelta {i}");
            let (tx, _restarts) = mpsc::channel(1);
            let shutdown = CancellationToken::new();
            // El emisor del estado tiene que seguir vivo: soltado, `state.changed()` da `Err` y la
            // conexión de la ventana se cierra con `Eof` antes de leer nada.
            let (shared, _state_tx) = shared_with(
                &shutdown,
                ReloadControl {
                    paths: paths.clone(),
                    tx,
                    reloading: std::sync::atomic::AtomicBool::new(false),
                    replied: Arc::default(),
                },
            );
            let nonce = lock_recovering(&shared.nonces, "de la prueba")
                .issue(NonceRole::Window, 4242, 1)
                .expect("nonce");
            let (dropped_tx, dropped_rx) = std::sync::mpsc::channel::<()>();
            let (mut transport, client) = connected(&format!("recarga{i}"), move |file| {
                diag_client(file, nonce, Some(dropped_rx))
            })
            .await;
            let info = ClientInfo::Verified {
                pid: 4242,
                creation_time: 1,
            };
            let open = || -> io::Result<()> { Ok(()) };
            let ctx = Ctx {
                nonces: &shared.nonces,
                approvals: &shared.approvals,
                requests: &shared.requests,
                shutdown: &shared.shutdown,
                slot: &shared.slot,
                voice: &shared.voice,
                state: &shared.state,
                ui: &shared.ui,
                meet: &shared.meet,
                reload: &shared.reload,
                open_window: &open,
            };
            let signalled = shared.reload.replied.clone();
            let mut diag = DiagTransport {
                inner: &mut transport,
            };
            // `biased`: el permiso de `notify_one` se guarda, así que la señal manda sobre el cierre.
            let early = tokio::select! {
                biased;
                () = signalled.notified() => None,
                closed = handle_connection(&mut diag, info, &ctx) => Some(closed),
            };
            if let Some(closed) = early {
                eprintln!("[T9diag] servidor: handle_connection terminó SIN aviso: {closed:?}");
                diag_server_state(&shared).await;
                eprintln!(
                    "[T9diag] servidor: el cliente sigue vivo: {}",
                    !client.is_finished()
                );
                drop(dropped_tx);
                drop(transport);
                eprintln!("[T9diag] cliente terminó con: {:?}", client.join());
                panic!("{i}: la conexión se cerró antes de avisar: {closed:?}");
            }
            eprintln!("[T9diag] servidor: aviso recibido; se suelta la tubería");
            // Lo que hace `serve` al recibir el aviso: soltar la tubería ya.
            drop(transport);
            dropped_tx.send(()).expect("el cliente espera");
            let got = client.join().expect("el cliente termina");
            assert_eq!(
                got,
                Ok(ServerMsg::Reply {
                    id: 1,
                    ok: true,
                    error: None
                }),
                "{i}: la respuesta no llegó entera"
            );
        }
    }

    /// #117 T9, diagnóstico de UNA vuelta y sin soltar la tubería a la señal: el cliente lee la
    /// respuesta como lo hace la ventana y se imprime todo. Dice si `request_reload` contesta `Ok` o
    /// rechaza (y con qué texto) y si la conexión funciona de punta a punta en Windows real.
    #[tokio::test]
    #[ignore = "PC real: diagnóstico T9"]
    async fn reload_config_diag_once() {
        use dayana_common::pipe::ServerMsg;

        let dir = tempfile::tempdir().expect("carpeta");
        let paths = reload_paths(dir.path());
        let (tx, mut restarts) = mpsc::channel(1);
        let shutdown = CancellationToken::new();
        let (shared, _state_tx) = shared_with(
            &shutdown,
            ReloadControl {
                paths,
                tx,
                reloading: std::sync::atomic::AtomicBool::new(false),
                replied: Arc::default(),
            },
        );
        let nonce = lock_recovering(&shared.nonces, "de la prueba")
            .issue(NonceRole::Window, 4242, 1)
            .expect("nonce");
        let (mut transport, client) =
            connected("diagnostico", move |file| diag_client(file, nonce, None)).await;
        let info = ClientInfo::Verified {
            pid: 4242,
            creation_time: 1,
        };
        let open = || -> io::Result<()> { Ok(()) };
        let ctx = Ctx {
            nonces: &shared.nonces,
            approvals: &shared.approvals,
            requests: &shared.requests,
            shutdown: &shared.shutdown,
            slot: &shared.slot,
            voice: &shared.voice,
            state: &shared.state,
            ui: &shared.ui,
            meet: &shared.meet,
            reload: &shared.reload,
            open_window: &open,
        };
        let waiter = tokio::task::spawn_blocking(move || client.join());
        let mut diag = DiagTransport {
            inner: &mut transport,
        };
        // Al volver el cliente (con su respuesta) suelta su extremo y `handle_connection` acaba.
        let both = tokio::time::timeout(Duration::from_secs(15), async {
            tokio::join!(handle_connection(&mut diag, info, &ctx), waiter)
        })
        .await;
        let Ok((closed, joined)) = both else {
            eprintln!("[T9diag] TIMEOUT de 15 s: la conexión no terminó");
            drop(transport);
            panic!("diagnóstico sin terminar");
        };
        eprintln!("[T9diag] servidor: handle_connection terminó con {closed:?}");
        diag_server_state(&shared).await;
        eprintln!(
            "[T9diag] servidor: ReloadRequest recibida por el bucle principal: {:?}",
            restarts.try_recv()
        );
        let got = joined.expect("spawn_blocking").expect("el cliente termina");
        eprintln!("[T9diag] cliente terminó con: {got:?}");
        assert_eq!(
            got,
            Ok(ServerMsg::Reply {
                id: 1,
                ok: true,
                error: None
            })
        );
    }

    /// El nombre fijo de la sonda de abajo: no lleva el PID porque el hijo no es quien lo eligió.
    const PROBE_PIPE: &str = r"\\.\pipe\dayana-t9-sonda-reinicio";

    /// El hijo de la sonda de abajo (también `#[ignore]`: solo la lanza ella). Solo intenta crear la
    /// tubería de `PROBE_PIPE`; no abre nada más. Sale con 0 si primero recibió el error 5 y luego pudo
    /// crearla, con 3 si pudo desde el primer intento (arrancó tras la suelta: sonda no válida) y con 4
    /// si nunca pudo. Lanzado por separado, sin padre, la crea y sale con 3 sin hacer daño.
    #[tokio::test]
    #[ignore = "PC real: hijo de la sonda del reinicio; no se lanza solo"]
    async fn pipe_probe_child() {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut saw_busy = false;
        let code = loop {
            match create_pipe_pool(PROBE_PIPE, 1) {
                Ok(_pool) => break if saw_busy { 0 } else { 3 },
                Err(e) if e.raw_os_error() == Some(5) => saw_busy = true,
                Err(_) => break 4,
            }
            if std::time::Instant::now() > deadline {
                break 4;
            }
            std::thread::sleep(Duration::from_millis(1));
        };
        std::process::exit(code);
    }

    /// #117 T9: sonda del PC. Con `FILE_FLAG_FIRST_PIPE_INSTANCE`, otro proceso recibe el error 5
    /// mientras el demonio tiene la tubería y la crea al soltarla. El hijo es este mismo exe de
    /// pruebas ([`pipe_probe_child`]). Se imprime lo que tarda el hijo en crearla y salir desde la
    /// suelta (cota superior; la sonda a mano dio 12-18 ms), con un tope de 3 s para no dar falsos rojos.
    #[tokio::test]
    #[ignore = "PC real: lanza este exe de pruebas como hijo; crea una tubería con nombre propio"]
    async fn a_second_process_gets_error_5_while_the_pipe_is_held_and_gets_it_right_after() {
        let pool = create_pipe_pool(PROBE_PIPE, 1).expect("el padre crea la tubería");
        let me = std::env::current_exe().expect("exe de pruebas");
        let args = [
            "--exact",
            "pipe_server::os::tests::pipe_probe_child",
            "--ignored",
        ]
        .map(OsString::from);
        let child = spawn_child(&me, &args, &[]).expect("lanzar el hijo");
        // Tiempo de sobra para que el hijo arranque y reciba el error 5 antes de soltarla.
        tokio::time::sleep(Duration::from_millis(1500)).await;
        let released = std::time::Instant::now();
        drop(pool);
        let code = child.wait(Duration::from_secs(3)).expect("el hijo termina");
        println!(
            "el hijo creó la tubería y salió {:?} después de soltarla",
            released.elapsed()
        );
        assert_eq!(
            code, 0,
            "3 = arrancó tarde, 4 = nunca pudo crearla, otro = falló"
        );
    }

    /// #84: cancelar `shutdown` hace que `serve_pipe` vuelva con `Ok`, aunque todas las instancias estén
    /// esperando en `connect`. Sin esto, el `join!` del demonio no termina.
    #[tokio::test]
    async fn serve_pipe_returns_ok_soon_after_shutdown_with_instances_waiting() {
        let name = pipe_name("apagado");
        let pool = create_pipe_pool(&name, 2).expect("conjunto");
        let shutdown = CancellationToken::new();
        let serving = tokio::spawn(serve_pipe(pool, shared(&shutdown)));
        // Que las dos instancias lleguen a su `connect`.
        for _ in 0..8 {
            tokio::task::yield_now().await;
        }
        assert!(
            !serving.is_finished(),
            "no debía terminar antes de cancelar"
        );
        shutdown.cancel();
        let done = tokio::time::timeout(Duration::from_secs(2), serving)
            .await
            .expect("serve_pipe sigue esperando conexiones tras cancelar shutdown")
            .expect("la tarea no entra en pánico");
        assert!(done.is_ok(), "al apagar es Ok, no un error: {done:?}");
    }

    /// Con `shutdown` ya cancelado al empezar, vuelve igual (no se queda esperando a un cliente).
    #[tokio::test]
    async fn serve_pipe_returns_ok_if_shutdown_was_already_cancelled() {
        let name = pipe_name("apagado-ya");
        let pool = create_pipe_pool(&name, 1).expect("conjunto");
        let shutdown = CancellationToken::new();
        shutdown.cancel();
        let done =
            tokio::time::timeout(Duration::from_secs(2), serve_pipe(pool, shared(&shutdown)))
                .await
                .expect("serve_pipe sigue esperando conexiones con shutdown ya cancelado");
        assert!(done.is_ok(), "{done:?}");
    }

    /// D3 (W-06b C): la ventana recibe el PID del demonio, para comprobar al servidor antes de darle el
    /// *nonce*. El orden y la forma son los que entiende `parse_args` de `dayana-win-ui`.
    #[test]
    fn the_child_gets_the_handle_and_the_daemons_own_pid() {
        let me = std::process::id();
        let args = window_args(ChildMode::Window, 1234, me);
        let args: Vec<&str> = args.iter().filter_map(|a| a.to_str()).collect();
        assert_eq!(
            args,
            [
                "--window",
                "--nonce-handle",
                "1234",
                "--server-pid",
                &me.to_string()
            ]
        );
    }

    /// W-10a: la isla recibe lo mismo que la ventana, con `--island` en lugar de `--window`.
    #[test]
    fn the_island_gets_island_instead_of_window_and_the_same_rest() {
        let me = std::process::id();
        let args = window_args(ChildMode::Island, 1234, me);
        let args: Vec<&str> = args.iter().filter_map(|a| a.to_str()).collect();
        assert_eq!(
            args,
            [
                "--island",
                "--nonce-handle",
                "1234",
                "--server-pid",
                &me.to_string()
            ]
        );
    }

    /// W-08a: la ventana `--sudo` lleva además su id, justo detrás de `--sudo`.
    #[test]
    fn the_sudo_window_gets_its_id_and_the_same_rest() {
        let id = ApprovalId::new(7).expect("7 no es 0");
        let args = window_args(ChildMode::Sudo(id), 1234, 42);
        let args: Vec<&str> = args.iter().filter_map(|a| a.to_str()).collect();
        assert_eq!(
            args,
            [
                "--sudo",
                "7",
                "--nonce-handle",
                "1234",
                "--server-pid",
                "42"
            ]
        );
    }

    #[tokio::test]
    async fn a_line_of_exactly_the_limit_fits() {
        let (mut transport, client) = connected("justa", |mut file| {
            let mut line = vec![b'a'; MAX_LINE];
            line.push(b'\n');
            file.write_all(&line).expect("escribir");
        })
        .await;
        let line = transport
            .read_line()
            .await
            .expect("cabe")
            .expect("hay línea");
        assert_eq!(line.len(), MAX_LINE);
        client.join().expect("el cliente termina");
    }

    /// La forma que entiende `parse_args` de `dayana-win-ui` para `--shell-op`.
    #[test]
    fn shell_op_args_are_exactly_the_mode_and_its_handle() {
        assert_eq!(
            shell_op_args(1234),
            ["--shell-op", "--op-handle", "1234"].map(OsString::from)
        );
    }

    /// Un hijo que no se puede lanzar es un error, nunca un código de salida.
    #[test]
    fn a_shell_op_without_its_executable_is_an_error() {
        let spawner = ShellOpSpawner::new(PathBuf::from(r"C:\no\existe\dayana-win-ui.exe"));
        let op = ShellOp::Trash {
            path: r"C:\no\existe\a.txt".to_owned(),
        };
        assert!(spawner.run(&op, Duration::from_secs(5)).is_err());
    }

    /// El hijo de verdad lee la orden por la tubería heredada. La ruta no existe: no se borra nada y
    /// sale con `EXIT_FAILED` (con `EXIT_BAD_REQUEST` no habría leído la orden).
    #[test]
    #[ignore = "PC: lanza dayana-win-ui.exe; necesita DAYANA_WIN_UI_EXE"]
    fn the_real_child_reads_the_order_and_fails_on_a_path_that_does_not_exist() {
        let exe = std::env::var_os("DAYANA_WIN_UI_EXE").expect("falta DAYANA_WIN_UI_EXE");
        let dir = tempfile::tempdir().expect("tempdir");
        let op = ShellOp::Trash {
            path: dir
                .path()
                .join("no-existe.txt")
                .to_string_lossy()
                .into_owned(),
        };
        let code = ShellOpSpawner::new(PathBuf::from(exe))
            .run(&op, Duration::from_secs(30))
            .expect("el hijo termina");
        assert_eq!(code, u32::from(dayana_common::shell_op::EXIT_FAILED));
    }

    /// El reparto de verdad: el hijo manda a la papelera un archivo temporal propio.
    #[test]
    #[ignore = "PC real: manda un .txt temporal propio a la papelera; necesita DAYANA_WIN_UI_EXE"]
    fn the_real_child_sends_its_own_temporary_file_to_the_recycle_bin() {
        let exe = std::env::var_os("DAYANA_WIN_UI_EXE").expect("falta DAYANA_WIN_UI_EXE");
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("dayana-papelera-prueba.txt");
        std::fs::write(&file, "prueba de Dayana").expect("archivo");
        let op = ShellOp::Trash {
            path: file.to_str().expect("UTF-8").to_owned(),
        };
        let code = ShellOpSpawner::new(PathBuf::from(exe))
            .run(&op, Duration::from_secs(30))
            .expect("el hijo termina");
        assert_eq!(code, u32::from(dayana_common::shell_op::EXIT_OK));
        assert!(!file.exists(), "el archivo sigue en su sitio");
    }

    /// Mata al hijo del lanzador al soltarse, aunque la prueba falle a medias.
    struct KillChild<'a>(&'a WindowLauncher);

    impl Drop for KillChild<'_> {
        fn drop(&mut self) {
            let child = lock_recovering(&self.0.child, "del hijo de la prueba");
            if let Some(child) = child.as_ref()
                && child.wait(Duration::ZERO).is_err()
                && let Err(e) = child.terminate()
            {
                eprintln!("no se pudo matar el hijo (PID {}): {e}", child.pid());
            }
        }
    }

    /// W-10a: si el hijo sigue vivo y su ventana ya existe, `open` la trae al frente y no lanza otra
    /// (RF-06.2). PC: abre una ventana de PowerShell minimizada.
    #[test]
    #[ignore = "PC: abre una ventana de PowerShell minimizada"]
    fn open_brings_the_running_windows_window_to_front_without_relaunching() {
        // `spawn_child` exige una ruta absoluta al ejecutable.
        let system_root = std::env::var_os("SystemRoot").expect("SystemRoot en el entorno");
        let exe = Path::new(&system_root).join("System32\\WindowsPowerShell\\v1.0\\powershell.exe");
        let args = [
            OsString::from("-NoProfile"),
            OsString::from("-Command"),
            OsString::from(
                "Add-Type -AssemblyName System.Windows.Forms; \
                 $f=New-Object Windows.Forms.Form; \
                 $f.Text='dayana-prueba'; \
                 $f.WindowState='Minimized'; \
                 [Windows.Forms.Application]::Run($f)",
            ),
        ];
        let child = spawn_child(&exe, &args, &[]).expect("lanzar PowerShell");
        let pid = child.pid();
        // Un lanzador con un exe inexistente: el hijo vivo impide que se lance otro.
        let launcher = WindowLauncher::new(PathBuf::from(r"C:\no\existe\dayana-win-ui.exe"));
        *lock_recovering(&launcher.child, "de la ventana lanzada") = Some(child);
        let _kill = KillChild(&launcher);

        // Se espera a que la ventana minimizada del hijo aparezca (su PID y su título).
        let hwnd = {
            let deadline = std::time::Instant::now() + Duration::from_secs(20);
            loop {
                let found = window_list::visible_windows()
                    .expect("enumerar ventanas")
                    .into_iter()
                    .find(|w| w.pid == pid && w.title == "dayana-prueba");
                if let Some(window) = found {
                    break window.hwnd;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "la ventana del hijo no apareció a tiempo"
                );
                std::thread::sleep(Duration::from_millis(50));
            }
        };
        // Minimizada: todavía no se ve (o no de verdad).
        assert!(!window_style::is_shown(hwnd), "la ventana parte minimizada");

        let nonces = Mutex::new(NonceTable::new(dayana_win32::random_bytes::<32>));
        // Acepta `Ok` o el fallo de primer plano (Windows no deja robar el foco): lo que no puede
        // ser es un error del sistema con código.
        match launcher.open(&nonces) {
            Ok(()) => {}
            Err(e) if e.raw_os_error().is_none() => {}
            Err(e) => panic!("open con la ventana ya lanzada falló: {e}"),
        }

        // La ventana se restaura (deja de estar minimizada) con plazo.
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        while !window_style::is_shown(hwnd) {
            assert!(
                std::time::Instant::now() < deadline,
                "la ventana no volvió al frente a tiempo"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        // No se relanzó: el mismo PID sigue en el lanzador.
        let same = lock_recovering(&launcher.child, "de la ventana lanzada")
            .as_ref()
            .map(|c| c.pid());
        assert_eq!(same, Some(pid), "open relanzó la ventana");
    }

    /// #148: con un hijo vivo pero sin ventana, `open` no puede dar `Ok` en silencio: olvida ese hijo e
    /// intenta relanzar la interfaz. Aquí el exe no existe, así que el relanzado falla con error y la
    /// ranura queda vacía (la próxima llamada podrá lanzar de nuevo). Corre en Wine: `cmd.exe /c ping`
    /// no necesita escritorio.
    #[test]
    fn open_with_a_live_child_that_has_no_window_forgets_it_and_tries_to_relaunch() {
        let (log, _guard) = super::super::tests::capture_log();
        let (mut launcher, pid) = launcher_with_windowless_child();
        // Plazo de gracia 0: el hijo ya cuenta como atascado, sin esperar de verdad.
        launcher.grace = Duration::ZERO;
        let _kill = KillChild(&launcher);
        // Segundo handle del mismo proceso: la ranura se vacía y ya no se puede preguntar por él.
        let probe = {
            let slot = lock_recovering(&launcher.child, "de la ventana lanzada");
            let child = slot.as_ref().expect("hijo en la ranura");
            child.try_clone().expect("duplicar el handle")
        };

        let nonces = Mutex::new(NonceTable::new(dayana_win32::random_bytes::<32>));
        assert!(
            launcher.open(&nonces).is_err(),
            "con el hijo vivo y sin ventana, open dio Ok sin lanzar nada (#148)"
        );
        let slot = lock_recovering(&launcher.child, "de la ventana lanzada")
            .as_ref()
            .map(|c| c.pid());
        assert_ne!(slot, Some(pid), "la ranura sigue con el hijo sin ventana");
        assert!(
            log.text().contains("sigue viva sin ventana"),
            "faltó la línea de registro:\n{}",
            log.text()
        );
        // El hijo olvidado se terminó (no queda huérfano); espera acotada a que el sistema lo refleje.
        assert!(
            probe.wait(Duration::from_secs(5)).is_ok(),
            "el hijo olvidado sigue vivo tras open (#148)"
        );
        // Sin hijo en la ranura, la 2.ª llamada vuelve a intentar el lanzamiento (no queda atascada).
        assert!(launcher.open(&nonces).is_err(), "2.ª llamada");
    }

    /// #148: una interfaz recién lanzada aún no tiene ventana; dentro del plazo de gracia `open` no
    /// relanza (duplicaría ventanas) ni toca la ranura.
    #[test]
    fn open_with_a_young_child_that_has_no_window_yet_does_not_relaunch() {
        let (launcher, pid) = launcher_with_windowless_child();
        let _kill = KillChild(&launcher);

        let nonces = Mutex::new(NonceTable::new(dayana_win32::random_bytes::<32>));
        assert!(launcher.open(&nonces).is_ok(), "dentro del plazo de gracia");
        let slot = lock_recovering(&launcher.child, "de la ventana lanzada")
            .as_ref()
            .map(|c| c.pid());
        assert_eq!(slot, Some(pid), "se relanzó dentro del plazo de gracia");
    }

    /// Un hijo vivo sin ventana: `ping` mantiene el proceso sin abrir ninguna ventana y no necesita
    /// escritorio (corre en Wine).
    fn windowless_child() -> Child {
        let cmd = Path::new(r"C:\Windows\System32\cmd.exe");
        spawn_child(
            cmd,
            &[OsString::from("/c"), OsString::from("ping -n 20 127.0.0.1")],
            &[],
        )
        .expect("lanzar cmd")
    }

    /// Un lanzador con un exe inexistente y un hijo vivo sin ventana en la ranura.
    fn launcher_with_windowless_child() -> (WindowLauncher, u32) {
        let child = windowless_child();
        let pid = child.pid();
        let launcher = WindowLauncher::new(PathBuf::from(r"C:\no\existe\dayana-win-ui.exe"));
        *lock_recovering(&launcher.child, "de la ventana lanzada") = Some(child);
        (launcher, pid)
    }

    /// Cambia el hijo de la ranura por uno nuevo vivo y sin ventana (termina el anterior, sin huérfanos).
    fn put_windowless_child(launcher: &WindowLauncher) -> u32 {
        let child = windowless_child();
        let pid = child.pid();
        let old = lock_recovering(&launcher.child, "de la ventana lanzada").replace(child);
        if let Some(old) = old
            && old.wait(Duration::ZERO).is_err()
            && let Err(e) = old.terminate()
        {
            eprintln!("no se pudo matar el hijo anterior (PID {}): {e}", old.pid());
        }
        pid
    }

    fn slot_pid(launcher: &WindowLauncher) -> Option<u32> {
        lock_recovering(&launcher.child, "de la ventana lanzada")
            .as_ref()
            .map(|c| c.pid())
    }

    /// #148 (rastro): la línea del registro con `pid=<pid>` existe, es INFO o más y lleva la edad del
    /// hijo (`age_ms=`). `branch` dice qué rama de `open` se probaba.
    fn assert_pid_and_age_logged(text: &str, pid: u32, branch: &str) {
        let tag = format!("pid={pid} ");
        let line = text.lines().find(|l| l.contains(&tag));
        let Some(line) = line else {
            panic!("{branch}: ninguna línea del registro lleva `{tag}` (#148):\n{text}");
        };
        assert!(
            line.contains("age_ms="),
            "{branch}: la línea no lleva la edad del hijo (`age_ms=`): {line}"
        );
        assert!(
            ["INFO", "WARN", "ERROR"].iter().any(|l| line.contains(l)),
            "{branch}: la línea debe ser INFO o más (con el nivel por defecto se vería): {line}"
        );
    }

    /// #148: cada rama de `open` deja una línea con el pid del hijo y su edad, al menos en INFO.
    #[test]
    fn open_logs_the_childs_pid_and_age_in_every_branch() {
        let (log, _guard) = super::super::tests::capture_log();
        let nonces = Mutex::new(NonceTable::new(dayana_win32::random_bytes::<32>));
        // (rama, gancho de primer plano, plazo de gracia, el hijo ya terminó)
        type Front = fn(u32) -> io::Result<bool>;
        let cases: [(&str, Front, Duration, bool); 4] = [
            ("ventana ya existente", |_| Ok(true), WINDOW_GRACE, false),
            ("hijo joven sin ventana", |_| Ok(false), WINDOW_GRACE, false),
            ("hijo atascado", |_| Ok(false), Duration::ZERO, false),
            ("hijo ya terminado", |_| Ok(false), WINDOW_GRACE, true),
        ];
        for (branch, front, grace, ended) in cases {
            let (mut launcher, pid) = launcher_with_windowless_child();
            launcher.to_front = front;
            launcher.grace = grace;
            let _kill = KillChild(&launcher);
            if ended {
                let slot = lock_recovering(&launcher.child, "de la ventana lanzada");
                let child = slot.as_ref().expect("hijo en la ranura");
                child.terminate().expect("terminar el hijo");
                child.wait(Duration::from_secs(5)).expect("el hijo termina");
            }
            let seen = log.text().len();
            // El resultado no importa aquí (el exe no existe); importa el rastro.
            if let Err(e) = launcher.open(&nonces) {
                eprintln!("{branch}: open dio Err ({e}), esperado si relanza");
            }
            assert_pid_and_age_logged(&log.text().split_off(seen), pid, branch);
        }
    }

    /// #148 (H2): si traer la ventana al frente falla (p. ej. bloqueo de primer plano con una ventana SANA),
    /// `open` NO mata al hijo ni vacía la ranura, sea joven o viejo: da `Ok`, deja la causa en el registro y
    /// repetir la llamada tampoco lo mata (un `OpenWindow` repetido no puede relanzar la ventana en bucle).
    #[test]
    fn a_failing_bring_to_front_keeps_the_child_alive_young_or_old() {
        const CAUSE: &str = "doble: primer plano denegado";
        let nonces = Mutex::new(NonceTable::new(dayana_win32::random_bytes::<32>));
        for (case, grace) in [("hijo joven", WINDOW_GRACE), ("hijo viejo", Duration::ZERO)] {
            let (log, _guard) = super::super::tests::capture_log();
            let (mut launcher, pid) = launcher_with_windowless_child();
            launcher.to_front = |_| Err(io::Error::other(CAUSE));
            launcher.grace = grace;
            let _kill = KillChild(&launcher);
            let probe = {
                let slot = lock_recovering(&launcher.child, "de la ventana lanzada");
                slot.as_ref()
                    .expect("hijo en la ranura")
                    .try_clone()
                    .expect("duplicar el handle")
            };
            for call in 1..=5 {
                assert!(
                    launcher.open(&nonces).is_ok(),
                    "{case}, llamada {call}: open debía dar Ok"
                );
            }
            assert_eq!(
                slot_pid(&launcher),
                Some(pid),
                "{case}: la ranura perdió al hijo"
            );
            assert!(
                probe.wait(Duration::ZERO).is_err(),
                "{case}: el hijo sano se mató por un fallo de primer plano (#148)"
            );
            let text = log.text();
            assert!(text.contains(CAUSE), "{case}: sin la causa:\n{text}");
            assert_pid_and_age_logged(&text, pid, case);
        }
    }

    /// #148: tope de relanzados forzados. Con el hijo atascado (viva sin ventana, plazo de gracia 0), las
    /// 3 primeras llamadas lo matan; la 4.ª, dentro del mismo minuto, lo deja vivo, da `Ok` y lo registra.
    #[test]
    fn the_fourth_forced_relaunch_within_a_minute_does_not_kill() {
        let (log, _guard) = super::super::tests::capture_log();
        let mut launcher = WindowLauncher::new(PathBuf::from(r"C:\no\existe\dayana-win-ui.exe"));
        launcher.to_front = |_| Ok(false);
        launcher.grace = Duration::ZERO;
        let _kill = KillChild(&launcher);
        let nonces = Mutex::new(NonceTable::new(dayana_win32::random_bytes::<32>));
        for n in 1..=MAX_FORCED_RELAUNCHES {
            let pid = put_windowless_child(&launcher);
            // El exe no existe: el relanzado falla, pero el hijo atascado se mató y la ranura quedó vacía.
            assert!(launcher.open(&nonces).is_err(), "relanzado {n}");
            assert_ne!(
                slot_pid(&launcher),
                Some(pid),
                "relanzado {n}: sigue el hijo"
            );
        }
        let pid = put_windowless_child(&launcher);
        let probe = {
            let slot = lock_recovering(&launcher.child, "de la ventana lanzada");
            slot.as_ref()
                .expect("hijo en la ranura")
                .try_clone()
                .expect("duplicar el handle")
        };
        assert!(launcher.open(&nonces).is_ok(), "la 4.ª no debe relanzar");
        assert_eq!(slot_pid(&launcher), Some(pid), "la 4.ª vació la ranura");
        assert!(
            probe.wait(Duration::ZERO).is_err(),
            "la 4.ª relanzada forzada mató al hijo (#148)"
        );
        assert!(
            log.text().contains("tope de relanzados"),
            "falta la línea del tope:\n{}",
            log.text()
        );
    }

    /// #148, PC real: tras lanzar `dayana-win-ui.exe --sudo 1` (sin *nonce*) tres veces, un hijo vivo sin
    /// ventana en la ranura no atasca el lanzador: `open` lanza la interfaz de verdad (otro PID).
    /// Necesita DAYANA_WIN_UI_EXE; no abre micrófono ni altavoz.
    #[test]
    #[ignore = "PC real: lanza dayana-win-ui.exe (--sudo 1 x3 y --window); necesita DAYANA_WIN_UI_EXE"]
    fn after_sudo_without_nonce_the_window_still_opens() {
        let exe =
            PathBuf::from(std::env::var_os("DAYANA_WIN_UI_EXE").expect("falta DAYANA_WIN_UI_EXE"));
        for n in 1..=3 {
            let child = spawn_child(&exe, &[OsString::from("--sudo"), OsString::from("1")], &[])
                .expect("lanzar --sudo 1");
            let code = child
                .wait(Duration::from_secs(30))
                .expect("--sudo 1 termina");
            assert_eq!(
                code, 0,
                "--sudo 1 (vuelta {n}) debe salir con 0 sin hacer nada"
            );
        }
        // Un hijo vivo y sin ventana ocupa la ranura (el estado atascado de la G3).
        let system_root = std::env::var_os("SystemRoot").expect("SystemRoot en el entorno");
        let ps = Path::new(&system_root).join("System32\\WindowsPowerShell\\v1.0\\powershell.exe");
        let stuck = spawn_child(
            &ps,
            &[
                OsString::from("-NoProfile"),
                OsString::from("-Command"),
                OsString::from("Start-Sleep -Seconds 30"),
            ],
            &[],
        )
        .expect("lanzar PowerShell sin ventana");
        let stuck_pid = stuck.pid();
        // Segundo handle para terminar PowerShell al final si `open` no lo hizo.
        let stuck_probe = stuck.try_clone().expect("duplicar el handle");
        let mut launcher = WindowLauncher::new(exe);
        // PowerShell tiene menos de 1 s: con el plazo normal entraría en la gracia y no se relanzaría.
        launcher.grace = Duration::ZERO;
        *lock_recovering(&launcher.child, "de la ventana lanzada") = Some(stuck);
        let _kill = KillChild(&launcher);

        let nonces = Mutex::new(NonceTable::new(dayana_win32::random_bytes::<32>));
        launcher.open(&nonces).expect("open lanza la interfaz");
        let now = lock_recovering(&launcher.child, "de la ventana lanzada")
            .as_ref()
            .map(|c| c.pid());
        assert!(
            now.is_some_and(|p| p != stuck_pid),
            "open no lanzó la interfaz: sigue el hijo sin ventana (#148)"
        );
        if stuck_probe.wait(Duration::ZERO).is_err()
            && let Err(e) = stuck_probe.terminate()
        {
            eprintln!("no se pudo matar PowerShell (PID {stuck_pid}): {e}");
        }
    }

    /// #148, PC real: la ventana real, abierta y cerrada con la X (`WM_CLOSE`) 8 veces con un servidor real
    /// de la tubería. Tras cada `open` debe haber exactamente una ventana visible de las interfaces que
    /// lanzó la prueba, y ser de un hijo nuevo. No abre micrófono, cámara ni altavoz ni captura la
    /// pantalla. Necesita DAYANA_WIN_UI_EXE y que Dayana esté CERRADA (usa el nombre real de la
    /// tubería, creado con `FILE_FLAG_FIRST_PIPE_INSTANCE`: con el demonio vivo, falla con el error 5).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "PC real: abre y cierra la ventana"]
    async fn the_window_opens_again_after_every_close_with_the_x() {
        let exe = std::env::var_os("DAYANA_WIN_UI_EXE").map(PathBuf::from);
        let exe = exe.expect("falta DAYANA_WIN_UI_EXE");
        let exe = dayana_win32::final_path(&exe).expect("ruta final del exe");
        let sid = dayana_win32::current_user_sid().expect("SID del usuario");
        let name = dayana_common::pipe::pipe_name(&sid);
        // El tamaño del pool es el de producción con DAYANA_TEST_POOL=8 (#148); por defecto, 2.
        let size = std::env::var("DAYANA_TEST_POOL")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(2);
        let pool = create_pipe_pool(&name, size).expect("tubería real (¿Dayana está abierta?)");
        let log = super::super::tests::install_global_log();
        let _dump = DumpLogOnDrop(log);
        let shutdown = CancellationToken::new();
        let reload = ReloadControl {
            paths: dayana_common::paths::Paths::resolve_windows(
                Path::new(r"C:\no\existe"),
                Path::new(r"C:\no\existe\Roaming"),
                Path::new(r"C:\no\existe\Local"),
            ),
            tx: mpsc::channel(1).0,
            reloading: std::sync::atomic::AtomicBool::new(false),
            replied: Arc::default(),
        };
        // El emisor del estado debe seguir vivo (si no, la ventana se cierra sola con `Eof`).
        let (shared, _state_tx) = shared_with_launcher(&shutdown, reload, WindowLauncher::new(exe));
        let serving = tokio::spawn(serve_pipe(pool, Arc::clone(&shared)));
        let _kill = KillChild(&shared.launcher);
        // Si un `assert` falla, el servidor se apaga igual y la tubería real queda libre.
        struct CancelOnDrop(CancellationToken);
        impl Drop for CancelOnDrop {
            fn drop(&mut self) {
                self.0.cancel();
            }
        }
        let _cancel = CancelOnDrop(shutdown.clone());
        // El rastro del servidor, a stderr al terminar (con `--nocapture` o si la prueba falla).
        struct DumpLogOnDrop(super::super::tests::Log);
        impl Drop for DumpLogOnDrop {
            fn drop(&mut self) {
                eprintln!("--- registro del servidor ---\n{}", self.0.text());
            }
        }

        let visible_of = |pids: &[u32]| -> Vec<window_list::WindowInfo> {
            window_list::visible_windows()
                .expect("enumerar ventanas")
                .into_iter()
                .filter(|w| pids.contains(&w.pid))
                .collect()
        };
        let mut launched: Vec<u32> = Vec::new();
        let mut previous: Option<u32> = None;
        for cycle in 1..=8 {
            // Sin esperar a que muera el hijo anterior: la X y volver a abrir, como en la G3.
            shared
                .launcher
                .open(&shared.nonces)
                .unwrap_or_else(|e| panic!("ciclo {cycle}: open falló: {e}"));
            let pid = slot_pid(&shared.launcher).expect("hijo en la ranura");
            assert_ne!(
                Some(pid),
                previous,
                "ciclo {cycle}: `open` no lanzó una ventana nueva (#148)"
            );
            launched.push(pid);
            let deadline = std::time::Instant::now() + Duration::from_secs(20);
            let windows = loop {
                let windows = visible_of(&launched);
                if !windows.is_empty() {
                    break windows;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "ciclo {cycle}: la ventana nueva (PID {pid}) no apareció en 20 s (#148)"
                );
                tokio::time::sleep(Duration::from_millis(100)).await;
            };
            assert_eq!(
                windows.len(),
                1,
                "ciclo {cycle}: debía haber exactamente una ventana visible"
            );
            assert_eq!(
                windows[0].pid, pid,
                "ciclo {cycle}: la ventana es de otro hijo"
            );
            // Con la ventana abierta, `open` la trae al frente y NO relanza (mismo PID).
            shared
                .launcher
                .open(&shared.nonces)
                .unwrap_or_else(|e| panic!("ciclo {cycle}: open con la ventana abierta: {e}"));
            assert_eq!(
                slot_pid(&shared.launcher),
                Some(pid),
                "ciclo {cycle}: `open` con la ventana abierta relanzó o mató al hijo (#148)"
            );
            // La X.
            window_list::post_close(pid, windows[0].hwnd).expect("cerrar con la X");
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            while !visible_of(&launched).is_empty() {
                assert!(
                    std::time::Instant::now() < deadline,
                    "ciclo {cycle}: la X no cerró la ventana en 10 s"
                );
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            // Diagnóstico: ¿el proceso del hijo termina tras la X? Si no, queda vivo sin ventana.
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            loop {
                let ended = lock_recovering(&shared.launcher.child, "de la ventana lanzada")
                    .as_ref()
                    .is_none_or(|c| c.wait(Duration::ZERO).is_ok());
                if ended {
                    break;
                }
                if std::time::Instant::now() >= deadline {
                    eprintln!("ciclo {cycle}: el PID {pid} NO terminó 10 s después de la X");
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            previous = Some(pid);
        }
        shutdown.cancel();
        let done = tokio::time::timeout(Duration::from_secs(3), serving).await;
        assert!(done.is_ok(), "serve_pipe no terminó al apagar");
    }

    /// #148: `connections` clientes SECUENCIALES (cada uno abre, manda una línea que no es un saludo y lee
    /// hasta que el servidor corta) contra `serve_pipe` con `pool` instancias y el cliente verificado (este
    /// mismo proceso). El cliente número `silent` (0 = ninguno) cierra sin escribir. Devuelve el registro del servidor. No abre ninguna ventana ni el micrófono.
    async fn run_sequential_clients(
        tag: &str,
        pool: usize,
        connections: usize,
        silent: usize,
    ) -> String {
        let name = pipe_name(tag);
        let servers = create_pipe_pool(&name, pool).expect("conjunto");
        let (log, _guard) = super::super::tests::capture_log();
        let shutdown = CancellationToken::new();
        let me = dayana_win32::final_path(&std::env::current_exe().expect("current_exe"))
            .expect("final_path");
        let reload = ReloadControl {
            paths: dayana_common::paths::Paths::resolve_windows(
                Path::new(r"C:\no\existe"),
                Path::new(r"C:\no\existe\Roaming"),
                Path::new(r"C:\no\existe\Local"),
            ),
            tx: mpsc::channel(1).0,
            reloading: std::sync::atomic::AtomicBool::new(false),
            replied: Arc::default(),
        };
        let (shared, _state_tx) = shared_with_launcher(&shutdown, reload, WindowLauncher::new(me));
        let serving = tokio::spawn(serve_pipe(servers, shared));
        let client = tokio::task::spawn_blocking(move || {
            for n in 1..=connections {
                // Con todas las instancias aún sin volver a escuchar, el sistema da PIPE_BUSY (231).
                let deadline = std::time::Instant::now() + Duration::from_secs(5);
                let mut file = loop {
                    match open_client(&name) {
                        Ok(file) => break file,
                        Err(e) => {
                            assert!(
                                std::time::Instant::now() < deadline,
                                "cliente {n}: no pudo abrir la tubería: {e}"
                            );
                            std::thread::sleep(Duration::from_millis(10));
                        }
                    }
                };
                if n == silent {
                    continue; // cierra sin escribir nada
                }
                file.write_all(b"no es un saludo\n").expect("escribir");
                // El servidor corta al cliente: Ok(0) o un error de tubería rota; da igual cuál.
                let mut sink = [0u8; 64];
                while matches!(file.read(&mut sink), Ok(n) if n > 0) {}
            }
        });
        // Un tope por si el servidor no corta nunca (el hilo del cliente no se puede abortar).
        tokio::time::timeout(Duration::from_secs(60), client)
            .await
            .expect("el cliente no terminó")
            .expect("el hilo del cliente no entra en pánico");
        shutdown.cancel();
        let done = tokio::time::timeout(Duration::from_secs(3), serving).await;
        assert!(done.is_ok(), "serve_pipe no terminó al apagar");
        log.text()
    }

    /// #148, RED: seis clientes seguidos contra UNA instancia. Todos deben ser atendidos (el servidor lee
    /// su línea y la rechaza por no ser un saludo); ninguno puede encontrarse un `Eof` antes del saludo.
    /// En el PC, la 3.ª conexión sobre una instancia reutilizada daba `Eof` inmediato (la 1.ª lectura
    /// tras `disconnect` + `connect` devuelve un resultado viejo). Wine puede no reproducirlo: Wine no es
    /// Windows; la versión del PC es `every_connection_on_a_reused_instance_is_served_on_the_pc`.
    #[tokio::test]
    async fn six_sequential_clients_on_one_instance_are_all_served() {
        let text = run_sequential_clients("secuencial", 1, 6, 0).await;
        let closes: Vec<&str> = text
            .lines()
            .filter(|l| l.contains("conexión cerrada"))
            .collect();
        let served = closes
            .iter()
            .filter(|l| l.contains("primera línea no válida"))
            .count();
        assert_eq!(
            served,
            6,
            "todas las conexiones debían llegar a leerse; cierres:\n{}",
            closes.join("\n")
        );
        assert!(
            !text.contains("antes del saludo"),
            "una conexión se cerró con Eof antes del saludo:\n{text}"
        );
    }

    /// #148: un cliente que cierra de verdad sin escribir, sobre una instancia reutilizada, sigue dando
    /// `Eof` (el descarte del resultado viejo no lo esconde ni cuelga la conexión) y la siguiente se atiende.
    #[tokio::test]
    async fn a_real_early_close_on_a_reused_instance_still_ends_and_the_next_is_served() {
        let text = run_sequential_clients("cierre-real", 1, 4, 3).await;
        let closes = |what: &str| {
            text.lines()
                .filter(|l| l.contains("conexión cerrada") && l.contains(what))
                .count()
        };
        assert_eq!(closes("primera línea no válida"), 3, "{text}");
        assert_eq!(closes("antes del saludo"), 1, "{text}");
    }

    /// `age_of` (#148): un FILETIME de «hace 5 s» da unos 5 s; uno futuro, 0 (no se relanza de más).
    #[test]
    fn age_of_measures_the_age_and_clamps_the_future_to_zero() {
        let now_ft = || {
            let unix = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("reloj posterior a 1970");
            (unix.as_secs() + FILETIME_UNIX_SECS) * 10_000_000
        };
        let age = age_of(now_ft() - 5 * 10_000_000);
        assert!(
            age >= Duration::from_secs(5) && age < Duration::from_secs(10),
            "edad fuera de rango: {age:?}"
        );
        assert_eq!(age_of(now_ft() + 60 * 10_000_000), Duration::ZERO);
    }
}
