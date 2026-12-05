//! Verificación del emisor D-Bus (arquitectura §4, ADR-02): `classify` es pura;
//! la lectura de `/proc` queda aparte y cualquier error equivale a `None` (denegado).

use std::ffi::OsString;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use super::approval::{ApprovalId, Approvals, ApprovedBy};
#[cfg(target_os = "linux")]
use crate::reaper::{Own, spawn_own};
pub use dayana_common::callers::{CallerClass, Method, allowed, approver, may_read_sudo_request};
#[cfg(windows)]
use no_reaper::{Own, spawn_own};

#[cfg(target_os = "linux")]
pub use crate::platform::linux::policy_caller::{classify_pid, is_gnome_shell};

/// En Windows no hay `reaper` (un proceso terminado no deja zombi): lanzar es solo `spawn`.
#[cfg(windows)]
mod no_reaper {
    use std::io;

    #[derive(Debug)]
    pub(crate) struct Own;

    pub(crate) fn spawn_own<C>(
        spawn: impl FnOnce() -> io::Result<C>,
        _pid: impl FnOnce(&C) -> Option<u32>,
    ) -> io::Result<(C, Own)> {
        spawn().map(|child| (child, Own))
    }
}

/// La ventana `sudo` ya lanzada, sea un proceso de Linux o el hijo de Windows.
pub trait WindowChild: Send + fmt::Debug {
    fn pid(&self) -> u32;
    /// `Some` con cómo terminó si ya terminó (queda recogida); `None` si sigue viva.
    fn try_wait(&mut self) -> io::Result<Option<String>>;
    fn kill(&mut self) -> io::Result<()>;
    fn wait(&mut self) -> io::Result<()>;
}

impl WindowChild for Child {
    fn pid(&self) -> u32 {
        self.id()
    }
    fn try_wait(&mut self) -> io::Result<Option<String>> {
        Ok(Child::try_wait(self)?.map(|status| status.to_string()))
    }
    fn kill(&mut self) -> io::Result<()> {
        Child::kill(self)
    }
    fn wait(&mut self) -> io::Result<()> {
        Child::wait(self).map(drop)
    }
}

/// Lanza la ventana `sudo` de `id` sin `Command` (W-08a: en Windows, `pipe_server::SudoNonceSpawner`).
pub trait SudoSpawner: Send + Sync + fmt::Debug {
    fn spawn(&self, id: ApprovalId) -> io::Result<Box<dyn WindowChild>>;
}

// shortcut: sin llamador en Windows hasta que el servidor de la tubería clasifique a sus clientes; quitar el `allow` entonces.
#[cfg_attr(windows, allow(dead_code))]
pub(crate) const GNOME_SHELL: &str = "/usr/bin/gnome-shell";

/// Lo único que hereda la ventana `sudo` del entorno del demonio (ADR-17): lo justo para abrir una
/// ventana en la sesión y hablar con el bus. Ni `PATH`, ni `LD_*`, ni claves.
const UI_ENV: [&str; 6] = [
    "HOME",
    "XDG_RUNTIME_DIR",
    "WAYLAND_DISPLAY",
    "DISPLAY",
    "DBUS_SESSION_BUS_ADDRESS",
    "LANG",
];

/// Cada cuánto se mira si la ventana `sudo` sigue viva.
const WATCH_TICK: Duration = Duration::from_millis(100);

/// Ejecutable del emisor según `readlink /proc/<pid>/exe`.
// shortcut: sin llamador en Windows hasta que el servidor de la tubería clasifique a sus clientes; quitar el `allow` entonces.
#[cfg_attr(windows, allow(dead_code))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CallerExe {
    Path(PathBuf),
    /// El enlace terminaba en " (deleted)": el binario fue reemplazado o borrado.
    Deleted,
}

/// Lo que se sabe del emisor, ya leído de `/proc`.
// shortcut: sin llamador en Windows hasta que el servidor de la tubería clasifique a sus clientes; quitar el `allow` entonces.
#[cfg_attr(windows, allow(dead_code))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CallerInfo {
    pub(crate) pid: u32,
    pub(crate) exe: CallerExe,
    /// Antecesores por `PPid`, del padre hacia arriba (hasta el PID 1).
    pub(crate) ancestors: Vec<u32>,
}

/// Contexto del demonio necesario para clasificar.
#[derive(Debug, Clone)]
pub struct DaemonContext {
    pub pid: u32,
    /// `current_exe()` del demonio; el `dayana-ui` válido es `parent()/dayana-ui`.
    pub exe: PathBuf,
    /// La ventana `sudo` lanzada, con su PID exacto y lo que va a mostrar (ADR-17).
    pub sudo: SudoSlot,
}

/// Vive junto a `sudo_request_in`, su único constructor (G2 de U11, TD N2).
pub use crate::tools::command::SudoRequest;

/// Por qué no se pudo lanzar la ventana `sudo`.
#[derive(Debug)]
pub enum SudoLaunchError {
    /// Ya hay otra ventana en la ranura.
    Busy,
    /// El candado está envenenado: falla cerrado.
    Poisoned,
    /// El `spawn` falló.
    Spawn(io::Error),
    /// Fuera de un ejecutor de tokio: nadie esperaría al hijo, así que no se lanza.
    NoRuntime,
}

/// La única ventana `sudo` viva (ADR-17), compartida por `DaemonContext` y `ToolCtx`. Guarda
/// `(id, pid, Child, SudoRequest)` tras un solo candado, `inner`. Orden de candados: primero este y
/// después el de `Approvals`, nunca al revés.
#[derive(Debug, Clone)]
pub struct SudoSlot {
    inner: Arc<Mutex<Option<ActiveWindow>>>,
    approvals: Arc<Approvals>,
    /// Quien lanza la ventana en Windows; sin él, [`Self::launch_spawned`] falla.
    spawner: Option<Arc<dyn SudoSpawner>>,
}

#[derive(Debug)]
struct ActiveWindow {
    id: ApprovalId,
    pid: u32,
    /// Sin recoger mientras está en la ranura: su PID no se puede reutilizar mientras está registrado.
    child: Box<dyn WindowChild>,
    request: SudoRequest,
    /// Hijo propio para `reaper::sweep` (F2-U19). Un campo se suelta después del cuerpo de `Drop`,
    /// así que sale del registro cuando `child` ya está recogido.
    _own: Own,
}

impl Drop for ActiveWindow {
    /// Al soltar la ranura con la ventana viva (al cerrarla, al cerrar el demonio o al final de una
    /// prueba), se mata y se recoge: nunca queda un zombi.
    fn drop(&mut self) {
        match self.child.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) => {}
            // Sin saber si vive, se mata y se recoge igual (R B4).
            Err(e) => {
                tracing::warn!(pid = self.pid, error = %e, "no se pudo mirar la ventana sudo");
            }
        }
        // `kill` y `wait` síncronos aunque se suelte en un hilo de tokio (TD N3): SIGKILL no se
        // puede capturar ni ignorar, así que `wait` vuelve enseguida, salvo con el proceso en una
        // espera no interrumpible del kernel. Recogerla aquí, y no en otra tarea, es lo que asegura
        // que no queda un zombi ni un PID registrado que el sistema pueda reutilizar.
        if let Err(e) = self.child.kill() {
            tracing::warn!(pid = self.pid, error = %e, "no se pudo cerrar la ventana sudo");
        }
        if let Err(e) = self.child.wait() {
            tracing::warn!(pid = self.pid, error = %e, "no se pudo recoger la ventana sudo");
        }
    }
}

/// La ventana `sudo` de `id`, abierta mientras viva (G2 de U11). Al soltarse la saca de la ranura y
/// el `Drop` de `ActiveWindow` la mata y la recoge: se cierra en cualquier salida de la aprobación
/// (aprobada, rechazada, caducada, cancelada, un pánico o el futuro soltado) y antes de lanzar
/// `pkexec`, para que no tape el diálogo de polkit.
#[derive(Debug)]
#[must_use = "al soltarla se cierra la ventana"]
pub struct SudoWindowGuard {
    slot: SudoSlot,
    id: ApprovalId,
    /// La vigilancia rechazó la petición porque la ventana terminó sin contestar.
    unanswered: Arc<AtomicBool>,
}

impl SudoWindowGuard {
    #[must_use]
    pub fn id(&self) -> ApprovalId {
        self.id
    }

    /// `true` si la petición la rechazó la vigilancia porque la ventana terminó sin contestar, y no
    /// la ventana. Toma el candado de la ranura porque la vigilancia marca y rechaza con él tomado:
    /// quien ya ha visto ese `Rejected` ve también la marca.
    #[must_use]
    pub fn closed_unanswered(&self) -> bool {
        let _slot = self.slot.lock_to_close();
        self.unanswered.load(Ordering::Acquire)
    }
}

impl Drop for SudoWindowGuard {
    fn drop(&mut self) {
        let mut slot = self.slot.lock_to_close();
        let window = slot.take_if(|w| w.id == self.id);
        drop(slot);
        // Fuera del candado: matarla y recogerla no frena a `classify`.
        drop(window);
    }
}

/// Lo que ve una vuelta de la vigilancia.
enum Watched {
    Alive,
    /// Recogida, o la ranura ya no es suya: se deja de vigilar.
    Gone,
}

impl SudoSlot {
    pub fn new(approvals: Arc<Approvals>) -> Self {
        Self {
            inner: Arc::default(),
            approvals,
            spawner: None,
        }
    }

    /// Con quien lanzará la ventana en [`Self::launch_spawned`].
    #[must_use]
    pub fn with_spawner(mut self, spawner: Arc<dyn SudoSpawner>) -> Self {
        self.spawner = Some(spawner);
        self
    }

    /// Como [`Self::launch`], pero con el `SudoSpawner` de la ranura. Sin él no se lanza nada.
    pub fn launch_spawned(
        &self,
        id: ApprovalId,
        request: SudoRequest,
    ) -> Result<SudoWindowGuard, SudoLaunchError> {
        let Some(spawner) = &self.spawner else {
            return Err(SudoLaunchError::Spawn(io::Error::new(
                io::ErrorKind::Unsupported,
                "no hay quien lance la ventana de administrador",
            )));
        };
        self.launch_child(id, request, || spawner.spawn(id))
    }

    /// Lanza la ventana de `id` con `spawn`, con el candado tomado durante el `spawn`, y registra su
    /// PID antes de soltarlo. La ventana vive lo que viva el guard que devuelve. Un hijo que termina
    /// antes de contestar da `Rejected` y vacía la ranura.
    pub fn launch<F>(
        &self,
        id: ApprovalId,
        request: SudoRequest,
        spawn: F,
    ) -> Result<SudoWindowGuard, SudoLaunchError>
    where
        F: FnOnce() -> io::Result<Child>,
    {
        self.launch_child(id, request, || {
            spawn().map(|child| Box::new(child) as Box<dyn WindowChild>)
        })
    }

    fn launch_child(
        &self,
        id: ApprovalId,
        request: SudoRequest,
        spawn: impl FnOnce() -> io::Result<Box<dyn WindowChild>>,
    ) -> Result<SudoWindowGuard, SudoLaunchError> {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return Err(SudoLaunchError::NoRuntime);
        };
        let Ok(mut slot) = self.inner.lock() else {
            tracing::error!("candado de la ventana sudo envenenado: no se lanza");
            return Err(SudoLaunchError::Poisoned);
        };
        if slot.is_some() {
            return Err(SudoLaunchError::Busy);
        }
        // Con el candado tomado: `classify` no puede ver al hijo vivo sin su PID registrado. Orden
        // de candados: este y después el del registro de `reaper`, que nunca toma este. El
        // `Command::spawn` va en el `spawn` de quien llama (`agent/turn/gate.rs`, con su `#[allow]`).
        let (child, own) = spawn_own(spawn, |c| Some(c.pid())).map_err(SudoLaunchError::Spawn)?;
        *slot = Some(ActiveWindow {
            id,
            pid: child.pid(),
            child,
            request,
            _own: own,
        });
        drop(slot);
        let unanswered = Arc::new(AtomicBool::new(false));
        runtime.spawn(self.clone().watch(id, Arc::clone(&unanswered)));
        Ok(SudoWindowGuard {
            slot: self.clone(),
            id,
            unanswered,
        })
    }

    /// Espera a que termine la ventana de `id`: la recoge, vacía la ranura y, si aún no había
    /// contestado, la petición queda `Rejected`.
    async fn watch(self, id: ApprovalId, unanswered: Arc<AtomicBool>) {
        loop {
            let (slot, flag) = (self.clone(), Arc::clone(&unanswered));
            // shortcut: sondeo cada 100 ms, solo con una ventana abierta (en reposo no cuesta nada); pasar a pidfd o a `tokio::process` si molesta (G2 de U11, R M3).
            // La pausa va en `spawn_blocking` y no en un `sleep` de tokio: con el reloj de tokio en
            // pausa (pruebas), mientras dura no avanza el plazo de la aprobación, así que un hijo
            // muerto se ve antes de que caduque. El `sleep` de después deja correr ese reloj.
            let seen = tokio::task::spawn_blocking(move || {
                std::thread::sleep(WATCH_TICK);
                slot.reap(id, &flag)
            })
            .await;
            match seen {
                Ok(Watched::Alive) => {}
                Ok(Watched::Gone) => return,
                // Sin vigilancia nadie vería morir a la ventana: se cierra y se rechaza ya (SF M5).
                Err(e) => {
                    tracing::warn!(error = %e, "se dejó de vigilar la ventana sudo");
                    self.close_unanswered(self.lock_to_close(), id, &unanswered);
                    return;
                }
            }
            tokio::time::sleep(WATCH_TICK).await;
        }
    }

    /// Si la ventana de `id` terminó: la recoge, vacía la ranura y la rechaza.
    fn reap(&self, id: ApprovalId, unanswered: &AtomicBool) -> Watched {
        let mut slot = self.lock_to_close();
        let Some(window) = slot.as_mut().filter(|w| w.id == id) else {
            return Watched::Gone;
        };
        match window.child.try_wait() {
            Ok(None) => return Watched::Alive,
            Ok(Some(status)) => {
                tracing::info!(id = id.get(), %status, "la ventana sudo terminó");
            }
            // No se puede saber si vive: se suelta igual (al soltarse, se mata y se recoge).
            Err(e) => tracing::warn!(id = id.get(), error = %e, "no se pudo mirar la ventana sudo"),
        }
        self.close_unanswered(slot, id, unanswered);
        Watched::Gone
    }

    /// Saca de la ranura la ventana de `id` y rechaza su petición si nadie la había contestado, con
    /// el candado tomado: así su PID no queda registrado tras recogerla, y quien vea ese `Rejected`
    /// ve también la marca de `unanswered`. La ventana se mata y se recoge fuera del candado.
    fn close_unanswered(
        &self,
        mut slot: MutexGuard<'_, Option<ActiveWindow>>,
        id: ApprovalId,
        unanswered: &AtomicBool,
    ) {
        let window = slot.take_if(|w| w.id == id);
        if self.approvals.answer(id, ApprovedBy::SudoWindow, false) {
            unanswered.store(true, Ordering::Release);
            tracing::info!(
                id = id.get(),
                "la ventana sudo se cerró sin contestar: rechazada"
            );
        }
        drop(slot);
        drop(window);
    }

    /// El candado para cerrar o recoger, también envenenado: cerrar nunca aprueba nada. Lo que
    /// aprueba o identifica a la ventana (`launch`, `window_of`, `request`) falla cerrado.
    fn lock_to_close(&self) -> MutexGuard<'_, Option<ActiveWindow>> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// El PID registrado de la ventana de `id`.
    #[must_use]
    pub fn pid_of(&self, id: ApprovalId) -> Option<u32> {
        self.with_window(id, |w| w.pid)
    }

    /// Lo que debe mostrar la ventana de `id`; `None` si la ranura no es suya o está vacía.
    #[must_use]
    pub fn request(&self, id: ApprovalId) -> Option<SudoRequest> {
        self.with_window(id, |w| w.request.clone())
    }

    /// La ventana registrada con ese PID. `Err` si el candado está envenenado.
    pub fn window_of(&self, pid: u32) -> Result<Option<ApprovalId>, SudoLaunchError> {
        let slot = self.inner.lock().map_err(|_| SudoLaunchError::Poisoned)?;
        Ok(slot.as_ref().filter(|w| w.pid == pid).map(|w| w.id))
    }

    /// `f` sobre la ventana de `id`; `None` si no es suya, está vacía o el candado está envenenado.
    fn with_window<T>(&self, id: ApprovalId, f: impl FnOnce(&ActiveWindow) -> T) -> Option<T> {
        let Ok(slot) = self.inner.lock() else {
            tracing::error!("candado de la ventana sudo envenenado: no se lee");
            return None;
        };
        slot.as_ref().filter(|w| w.id == id).map(f)
    }
}

/// Cómo se lanza `dayana-ui --sudo <id>`: programa, argumentos y las únicas variables que hereda.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiLaunch {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(&'static str, OsString)>,
}

impl UiLaunch {
    /// El `Command` con `env_clear()` y solo `self.env`.
    #[must_use]
    pub fn command(&self) -> Command {
        let mut command = Command::new(&self.program);
        command
            .args(&self.args)
            .env_clear()
            .envs(self.env.iter().map(|(name, value)| (name, value)))
            .stdin(Stdio::null());
        command
    }
}

/// `exe.parent()/dayana-ui --sudo <id>` con `HOME`, `XDG_RUNTIME_DIR`, `WAYLAND_DISPLAY`, `DISPLAY`,
/// `DBUS_SESSION_BUS_ADDRESS` y `LANG` leídas con `lookup` (las que falten se omiten). `None` si
/// `exe` no tiene un directorio padre absoluto: un `dayana-ui` relativo se buscaría en el `PATH`.
#[must_use]
pub fn sudo_window_launch(
    exe: &Path,
    id: ApprovalId,
    lookup: impl Fn(&str) -> Option<OsString>,
) -> Option<UiLaunch> {
    let dir = exe.parent().filter(|dir| dir.is_absolute())?;
    Some(UiLaunch {
        program: dir.join("dayana-ui"),
        args: vec!["--sudo".to_owned(), id.get().to_string()],
        env: UI_ENV
            .iter()
            .filter_map(|name| lookup(name).map(|value| (*name, value)))
            .collect(),
    })
}

/// El único `dayana-ui` válido: el hermano del binario del demonio.
// shortcut: sin llamador en Windows hasta que el servidor de la tubería clasifique a sus clientes; quitar el `allow` entonces.
#[cfg_attr(windows, allow(dead_code))]
pub(crate) fn ui_path(ctx: &DaemonContext) -> Option<PathBuf> {
    ctx.exe.parent().map(|dir| dir.join("dayana-ui"))
}

/// Clasifica al emisor. Pura: sin E/S. `shell_pid` es el dueño verificado de `org.gnome.Shell`
/// (`dbus::shell_owner`); sin él nadie es `Island` ni `Window`.
// shortcut: sin llamador en Windows hasta que el servidor de la tubería clasifique a sus clientes; quitar el `allow` entonces.
#[cfg_attr(windows, allow(dead_code))]
pub(crate) fn classify(
    caller: &CallerInfo,
    ctx: &DaemonContext,
    shell_pid: Option<u32>,
) -> Option<CallerClass> {
    // Lo primero: un binario borrado se deniega aunque su PID esté registrado.
    let CallerExe::Path(exe) = &caller.exe else {
        return None;
    };
    if exe == Path::new(GNOME_SHELL) {
        return (shell_pid == Some(caller.pid)).then_some(CallerClass::Island);
    }
    if ui_path(ctx).as_ref() != Some(exe) {
        return None;
    }
    let from_daemon = caller.ancestors.contains(&ctx.pid);
    // Envenenado: no se sabe si es la ventana `sudo`, así que ningún `dayana-ui` pasa.
    let Ok(registered) = ctx.sudo.window_of(caller.pid) else {
        return None;
    };
    if let Some(id) = registered {
        // Un PID registrado solo puede ser su ventana sudo: hija del demonio.
        return if from_daemon {
            Some(CallerClass::SudoWindow(id))
        } else {
            None
        };
    }
    if from_daemon {
        None
    } else if shell_pid.is_some_and(|shell| caller.ancestors.first() == Some(&shell)) {
        Some(CallerClass::Window)
    } else {
        Some(CallerClass::Terminal)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    // Este binario de pruebas no barre (`reaper::sweep`): lanzar sin el registro no le quita un
    // hijo a nadie.
    #![allow(clippy::disallowed_methods)]
    use super::*;
    #[cfg(target_os = "linux")]
    use crate::policy::approval::Decision;
    #[cfg(target_os = "linux")]
    use std::time::Duration;
    #[cfg(target_os = "linux")]
    use tokio_util::sync::CancellationToken;

    pub(crate) const DAEMON_PID: u32 = 1000;

    pub(crate) fn id(n: u64) -> ApprovalId {
        ApprovalId::new(n).expect("el id de prueba no es 0")
    }

    fn ctx() -> DaemonContext {
        DaemonContext {
            pid: DAEMON_PID,
            exe: PathBuf::from("/opt/dayana/bin/dayana"),
            sudo: SudoSlot::new(Approvals::new()),
        }
    }

    fn request() -> SudoRequest {
        SudoRequest::for_tests(&["/usr/bin/apt-get", "update"], "actualizar", &[])
    }

    #[cfg(target_os = "linux")]
    /// Un hijo real e inocuo que vive un par de segundos.
    fn sleeper() -> io::Result<Child> {
        Command::new("sleep").arg("2").spawn()
    }

    #[cfg(target_os = "linux")]
    /// Un hijo real e inocuo que termina enseguida.
    fn quick() -> io::Result<Child> {
        Command::new("true").spawn()
    }

    #[cfg(target_os = "linux")]
    /// Lanza la ventana de `id` con un hijo que vive y devuelve su PID real y su guard.
    pub(crate) fn launched(slot: &SudoSlot, id: ApprovalId) -> (u32, SudoWindowGuard) {
        let guard = match slot.launch(id, request(), sleeper) {
            Ok(guard) => guard,
            Err(e) => panic!("no se pudo lanzar: {e:?}"),
        };
        let pid = slot
            .pid_of(id)
            .expect("la ranura debe registrar el PID del hijo");
        (pid, guard)
    }

    #[cfg(target_os = "linux")]
    /// ¿Sigue existiendo el proceso, aunque sea como zombi?
    fn exists(pid: u32) -> bool {
        Path::new(&format!("/proc/{pid}")).exists()
    }

    #[cfg(target_os = "linux")]
    /// Espera (con plazo) a que se cumpla `cond`.
    async fn eventually(cond: impl Fn() -> bool) -> bool {
        for _ in 0..60 {
            if cond() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        cond()
    }

    /// Deja envenenado el candado de la ranura.
    fn poison(slot: &SudoSlot) {
        let inner = Arc::clone(&slot.inner);
        let joined = std::thread::spawn(move || {
            let _held = inner.lock();
            panic!("envenena el candado a propósito");
        })
        .join();
        assert!(joined.is_err());
        assert!(slot.inner.is_poisoned());
    }

    fn caller(exe: &str, pid: u32, ancestors: &[u32]) -> CallerInfo {
        CallerInfo {
            pid,
            exe: CallerExe::Path(PathBuf::from(exe)),
            ancestors: ancestors.to_vec(),
        }
    }

    const UI: &str = "/opt/dayana/bin/dayana-ui";
    const GNOME: &str = "/usr/bin/gnome-shell";
    /// El PID verificado del dueño de `org.gnome.Shell` en las pruebas.
    const SHELL_PID: u32 = 550;
    pub(crate) const SHELL: Option<u32> = Some(SHELL_PID);

    #[test]
    fn gnome_shell_es_isla() {
        let c = caller(GNOME, SHELL_PID, &[1]);
        assert_eq!(classify(&c, &ctx(), SHELL), Some(CallerClass::Island));
    }

    #[test]
    fn ui_hermano_que_no_desciende_del_demonio_es_ventana() {
        let c = caller(UI, 600, &[550, 1]);
        assert_eq!(classify(&c, &ctx(), SHELL), Some(CallerClass::Window));
    }

    #[test]
    fn gnome_shell_que_no_es_el_dueno_no_es_isla() {
        // Mismo exe, otro PID: no es el dueño verificado de `org.gnome.Shell`.
        let c = caller(GNOME, SHELL_PID + 1, &[1]);
        assert_eq!(classify(&c, &ctx(), SHELL), None);
    }

    #[test]
    fn sin_dueno_verificado_nadie_es_isla_ni_ventana() {
        let ctx = ctx();
        assert_eq!(classify(&caller(GNOME, SHELL_PID, &[1]), &ctx, None), None);
        // El `dayana-ui` hijo de quien sería el dueño baja a Terminal: el menor privilegio.
        let ui = caller(UI, 600, &[SHELL_PID, 1]);
        assert_eq!(classify(&ui, &ctx, None), Some(CallerClass::Terminal));
    }

    #[test]
    fn ui_hijo_de_otro_proceso_es_terminal() {
        let c = caller(UI, 600, &[SHELL_PID + 1, 1]);
        assert_eq!(classify(&c, &ctx(), SHELL), Some(CallerClass::Terminal));
    }

    #[test]
    fn solo_cuenta_el_padre_directo_no_un_abuelo() {
        // El dueño es el abuelo: lo lanzó un intermediario, así que no es Window.
        let c = caller(UI, 600, &[700, SHELL_PID, 1]);
        assert_eq!(classify(&c, &ctx(), SHELL), Some(CallerClass::Terminal));
    }

    #[test]
    fn el_hijo_de_un_falso_dueno_nunca_es_ventana() {
        // Un proceso cualquiera con el nombre `org.gnome.Shell`: `shell_owner` no lo verifica,
        // así que `classify` recibe `None` y su hijo es Terminal, jamás Window.
        let c = caller(UI, 600, &[4242, 1]);
        assert_eq!(classify(&c, &ctx(), None), Some(CallerClass::Terminal));
    }

    #[tokio::test]
    async fn ui_descendiente_del_demonio_con_el_dueno_de_padre_no_es_ventana() {
        // Desciende del demonio y no está registrado: None aunque `ancestors[0]` sea el dueño.
        let c = caller(UI, 601, &[SHELL_PID, DAEMON_PID, 1]);
        assert_eq!(classify(&c, &ctx(), SHELL), None);
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn la_ventana_sudo_registrada_no_es_window_ni_terminal() {
        let ctx = ctx();
        let (pid, _window) = launched(&ctx.sudo, id(7));
        // Registrada y con el dueño de padre pero fuera del árbol del demonio: None.
        for parent in [SHELL_PID, SHELL_PID + 1] {
            let c = caller(UI, pid, &[parent, 1]);
            assert_eq!(classify(&c, &ctx, SHELL), None, "padre {parent}");
        }
        // La rama registrada va antes: con el demonio de ancestro sigue siendo SudoWindow.
        let ok = caller(UI, pid, &[DAEMON_PID, 1]);
        assert_eq!(
            classify(&ok, &ctx, None),
            Some(CallerClass::SudoWindow(id(7)))
        );
    }

    #[test]
    fn ui_descendiente_del_demonio_sin_id_registrado_se_deniega() {
        let c = caller(UI, 601, &[DAEMON_PID, 1]);
        assert_eq!(classify(&c, &ctx(), SHELL), None);
    }

    #[cfg(target_os = "linux")]
    /// Un `dayana-ui` hijo del demonio sin id registrado no se reconoce: `SetMuted` le da
    /// `AccessDenied`. Control: el mismo binario como hermano sí puede.
    #[test]
    fn ui_hijo_del_demonio_no_puede_silenciar() {
        let ctx = ctx();
        let check = |c: CallerInfo| {
            crate::dbus::check_sender(
                Method::SetMuted,
                Some(c.pid),
                || Some(Ok(i32::try_from(c.pid).expect("pid"))),
                |_| classify(&c, &ctx, SHELL),
            )
        };
        assert!(check(caller(UI, 601, &[DAEMON_PID, 1])).is_err());
        assert_eq!(check(caller(UI, 600, &[550, 1])), Ok(CallerClass::Window));
    }

    #[test]
    fn ui_en_otro_directorio_se_deniega() {
        let c = caller("/tmp/dayana-ui", 602, &[1]);
        assert_eq!(classify(&c, &ctx(), SHELL), None);
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn sudo_window_solo_con_el_pid_exacto_registrado() {
        let ctx = ctx();
        let (pid, _window) = launched(&ctx.sudo, id(7));
        let ok = caller(UI, pid, &[DAEMON_PID, 1]);
        assert_eq!(
            classify(&ok, &ctx, SHELL),
            Some(CallerClass::SudoWindow(id(7)))
        );
        let otro = caller(UI, pid + 1, &[DAEMON_PID, 1]);
        assert_eq!(classify(&otro, &ctx, SHELL), None);
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn ejecutable_borrado_se_deniega_incluso_con_pid_registrado() {
        // Con el demonio entre los antecesores: sin la rama de Deleted daría SudoWindow(7).
        let ctx = ctx();
        let (pid, _window) = launched(&ctx.sudo, id(7));
        let mut c = caller(UI, pid, &[DAEMON_PID, 1]);
        c.exe = CallerExe::Deleted;
        assert_eq!(classify(&c, &ctx, SHELL), None);
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn pid_registrado_que_no_desciende_del_demonio_se_deniega() {
        let ctx = ctx();
        let (pid, _window) = launched(&ctx.sudo, id(7));
        let c = caller(UI, pid, &[550, 1]);
        assert_eq!(classify(&c, &ctx, SHELL), None);
    }

    // ---- F2-U11: SudoSlot (ADR-17) ----

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn la_ranura_registra_el_pid_el_id_y_lo_que_muestra() {
        let slot = SudoSlot::new(Approvals::new());
        let (pid, _window) = launched(&slot, id(7));
        assert_eq!(slot.window_of(pid).expect("sin envenenar"), Some(id(7)));
        assert_eq!(slot.window_of(pid + 1).expect("sin envenenar"), None);
        assert_eq!(slot.request(id(7)), Some(request()));
        // Otro id no ve lo de esta ventana.
        assert_eq!(slot.request(id(8)), None);
        assert_eq!(slot.pid_of(id(8)), None);
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn el_candado_esta_tomado_durante_el_spawn() {
        let slot = SudoSlot::new(Approvals::new());
        let probe = Arc::clone(&slot.inner);
        let held = std::cell::Cell::new(false);
        let r = slot.launch(id(7), request(), || {
            held.set(matches!(
                probe.try_lock(),
                Err(std::sync::TryLockError::WouldBlock)
            ));
            sleeper()
        });
        assert!(r.is_ok(), "{r:?}");
        assert!(held.get(), "el candado debía estar tomado durante el spawn");
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn un_spawn_fallido_deja_la_ranura_vacia() {
        let slot = SudoSlot::new(Approvals::new());
        let r = slot.launch(id(7), request(), || {
            Err(io::Error::new(io::ErrorKind::NotFound, "no existe"))
        });
        assert!(matches!(r, Err(SudoLaunchError::Spawn(_))), "{r:?}");
        assert_eq!(slot.request(id(7)), None);
        assert_eq!(slot.pid_of(id(7)), None);
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn con_la_ranura_ocupada_no_se_lanza_otra_ventana() {
        let slot = SudoSlot::new(Approvals::new());
        let _first = launched(&slot, id(7));
        let called = std::cell::Cell::new(false);
        let r = slot.launch(id(8), request(), || {
            called.set(true);
            sleeper()
        });
        assert!(matches!(r, Err(SudoLaunchError::Busy)), "{r:?}");
        assert!(!called.get(), "no debía llamar a spawn");
        assert_eq!(slot.request(id(7)), Some(request()), "la primera sigue");
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn un_candado_envenenado_deniega_y_no_lanza_nada() {
        let slot = SudoSlot::new(Approvals::new());
        poison(&slot);
        let called = std::cell::Cell::new(false);
        let r = slot.launch(id(7), request(), || {
            called.set(true);
            sleeper()
        });
        assert!(matches!(r, Err(SudoLaunchError::Poisoned)), "{r:?}");
        assert!(!called.get(), "no debía llamar a spawn");
        assert!(slot.window_of(1).is_err(), "window_of debe fallar cerrado");
        assert_eq!(slot.request(id(7)), None);
        assert_eq!(slot.pid_of(id(7)), None);
    }

    #[tokio::test]
    async fn con_el_candado_envenenado_classify_deniega_hasta_a_una_ventana_normal() {
        // Sin sudo no hay forma de saber si el PID es la ventana `sudo`: nadie pasa por `dayana-ui`.
        let ctx = ctx();
        poison(&ctx.sudo);
        let c = caller(UI, 600, &[550, 1]);
        assert_eq!(classify(&c, &ctx, SHELL), None);
        // La Isla no depende de la ranura.
        let gnome = caller(GNOME, SHELL_PID, &[1]);
        assert_eq!(classify(&gnome, &ctx, SHELL), Some(CallerClass::Island));
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn si_el_hijo_muere_antes_de_contestar_es_rejected_y_la_ranura_queda_vacia() {
        let approvals = Approvals::new();
        let slot = SudoSlot::new(Arc::clone(&approvals));
        let (text, cancel) = (sudo_text(), CancellationToken::new());
        let mut window = None;
        let decision = tokio::time::timeout(
            Duration::from_secs(5),
            approvals.request_with(text, &cancel, |approval| {
                window = slot.launch(approval, request(), quick).ok();
            }),
        )
        .await;
        let window = window.expect("el aviso debía lanzar la ventana");
        assert_eq!(decision.ok(), Some(Decision::Rejected));
        assert!(
            window.closed_unanswered(),
            "la rechazó la vigilancia, no la ventana"
        );
        assert!(
            eventually(|| slot.request(id(1)).is_none() && slot.pid_of(id(1)).is_none()).await,
            "la ranura debía vaciarse"
        );
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn la_ranura_se_vacia_cuando_el_hijo_termina_aunque_ya_se_aprobara() {
        let approvals = Approvals::new();
        let slot = SudoSlot::new(Arc::clone(&approvals));
        let (text, cancel) = (sudo_text(), CancellationToken::new());
        let mut window = None;
        let decision = tokio::time::timeout(
            Duration::from_secs(5),
            approvals.request_with(text, &cancel, |approval| {
                let spawn = || Command::new("sleep").arg("0.3").spawn();
                window = slot.launch(approval, request(), spawn).ok();
                assert!(approvals.answer(approval, ApprovedBy::SudoWindow, true));
            }),
        )
        .await;
        let window = window.expect("el aviso debía lanzar la ventana");
        assert!(
            matches!(
                &decision,
                Ok(Decision::Approved(granted)) if granted.by() == ApprovedBy::SudoWindow
            ),
            "{decision:?}"
        );
        assert!(
            eventually(|| slot.request(id(1)).is_none()).await,
            "la ranura debía vaciarse al terminar el hijo"
        );
        assert!(
            !window.closed_unanswered(),
            "ya estaba contestada: la vigilancia no la rechazó"
        );
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn soltar_el_guard_mata_y_recoge_la_ventana_y_vacia_la_ranura() {
        // PT B9: ni proceso vivo ni zombi, y su PID deja de estar registrado.
        let slot = SudoSlot::new(Approvals::new());
        let (pid, window) = launched(&slot, id(7));
        assert!(exists(pid));
        drop(window);
        assert!(!exists(pid), "la ventana debía estar muerta y recogida");
        assert_eq!(slot.window_of(pid).expect("sin envenenar"), None);
        assert_eq!(slot.request(id(7)), None);
        // La ranura vuelve a admitir otra ventana.
        let _next = launched(&slot, id(8));
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn soltar_un_guard_viejo_no_cierra_la_ventana_de_otro_id() {
        let slot = SudoSlot::new(Approvals::new());
        let old = slot.launch(id(7), request(), quick).expect("se lanza");
        assert!(
            eventually(|| slot.request(id(7)).is_none()).await,
            "la vigilancia debía vaciar la ranura"
        );
        let (pid, _new) = launched(&slot, id(8));
        drop(old);
        assert!(exists(pid), "la ventana del id 8 sigue viva");
        assert_eq!(slot.request(id(8)), Some(request()));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn soltar_una_ventana_viva_la_mata_y_la_recoge() {
        let (child, own) = spawn_own(sleeper, |c: &Child| Some(c.id())).expect("sleep se lanza");
        let pid = child.id();
        drop(ActiveWindow {
            id: id(7),
            pid,
            child: Box::new(child),
            request: request(),
            _own: own,
        });
        assert!(!exists(pid), "ni viva ni zombi");
        assert!(!crate::reaper::is_own(pid), "y su pid sale del registro");
    }

    #[cfg(target_os = "linux")]
    /// El texto de una aprobación `Sudo`, sacado de `describe`.
    fn sudo_text() -> super::super::approval::ApprovalText {
        use crate::policy::approval::describe;
        use crate::policy::risk::{Reason, Risk};
        use crate::tools::{Action, CommandLine};
        let action = Action::Command(CommandLine {
            command: "sudo apt-get update".into(),
            why: String::new(),
        });
        describe(&action, &Risk::Confirm(Reason::Sudo), "").expect("cabe")
    }

    // ---- F2-U11: tabla de GetSudoRequest y lanzamiento de la ventana ----

    /// Entorno de prueba: las seis permitidas y otras que no deben pasar nunca.
    fn lookup(name: &str) -> Option<OsString> {
        match name {
            "HOME"
            | "XDG_RUNTIME_DIR"
            | "WAYLAND_DISPLAY"
            | "DISPLAY"
            | "DBUS_SESSION_BUS_ADDRESS"
            | "LANG" => Some(OsString::from(format!("valor-{name}"))),
            "PATH" | "SUDO_ASKPASS" | "ANTHROPIC_API_KEY" | "LD_PRELOAD" => {
                Some(OsString::from("no-debe-pasar"))
            }
            _ => None,
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn la_ventana_se_lanza_con_su_hermano_dayana_ui_y_el_id() {
        let l = sudo_window_launch(Path::new("/opt/dayana/bin/dayana"), id(5), lookup)
            .expect("hay padre");
        assert_eq!(l.program, PathBuf::from("/opt/dayana/bin/dayana-ui"));
        assert_eq!(l.args, ["--sudo", "5"]);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn la_ventana_solo_hereda_las_seis_variables_permitidas() {
        let l = sudo_window_launch(Path::new("/opt/dayana/bin/dayana"), id(5), lookup)
            .expect("hay padre");
        let mut names: Vec<&str> = l.env.iter().map(|(n, _)| *n).collect();
        names.sort_unstable();
        assert_eq!(
            names,
            [
                "DBUS_SESSION_BUS_ADDRESS",
                "DISPLAY",
                "HOME",
                "LANG",
                "WAYLAND_DISPLAY",
                "XDG_RUNTIME_DIR"
            ]
        );
        for (name, value) in &l.env {
            assert_eq!(value, &OsString::from(format!("valor-{name}")));
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn las_variables_que_faltan_se_omiten_sin_inventar_valores() {
        let only_home = |n: &str| (n == "HOME").then(|| OsString::from("/home/x"));
        let l = sudo_window_launch(Path::new("/opt/dayana/bin/dayana"), id(5), only_home)
            .expect("hay padre");
        assert_eq!(l.env, [("HOME", OsString::from("/home/x"))]);
    }

    #[test]
    fn un_demonio_sin_directorio_padre_no_lanza_ninguna_ventana() {
        assert_eq!(sudo_window_launch(Path::new("/"), id(5), lookup), None);
        assert_eq!(sudo_window_launch(Path::new(""), id(5), lookup), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn el_command_de_la_ventana_no_hereda_el_entorno_del_demonio() {
        // `/usr/bin/env` imprime lo que recibe: con `env_clear()` solo sale lo del `UiLaunch`.
        let l = UiLaunch {
            program: PathBuf::from("/usr/bin/env"),
            args: Vec::new(),
            env: vec![("HOME", OsString::from("/home/prueba"))],
        };
        let out = l.command().output().expect("env se ejecuta");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim(),
            "HOME=/home/prueba"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn el_command_de_la_ventana_lleva_el_programa_y_los_argumentos() {
        let l = sudo_window_launch(Path::new("/opt/dayana/bin/dayana"), id(5), lookup)
            .expect("hay padre");
        let c = l.command();
        assert_eq!(c.get_program(), "/opt/dayana/bin/dayana-ui");
        let args: Vec<_> = c.get_args().collect();
        assert_eq!(args, ["--sudo", "5"]);
    }

    #[test]
    fn herramientas_de_bus_se_deniegan() {
        for exe in ["/usr/bin/gdbus", "/usr/bin/busctl", "/usr/bin/python3"] {
            let c = caller(exe, 700, &[DAEMON_PID, 1]);
            assert_eq!(classify(&c, &ctx(), SHELL), None, "{exe}");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn error_leyendo_proc_se_deniega() {
        // Un PID inexistente hace fallar la lectura de /proc.
        assert_eq!(classify_pid(u32::MAX, &ctx(), SHELL), None);
    }

    /// RF-05: sin quien lance la ventana (el modo `--text` de Windows, por ejemplo) no se lanza nada y la
    /// ranura queda vacía.
    #[tokio::test]
    async fn without_a_spawner_nothing_is_launched() {
        let slot = SudoSlot::new(Approvals::new());
        let result = slot.launch_spawned(id(1), request());
        assert!(
            matches!(&result, Err(SudoLaunchError::Spawn(e)) if e.kind() == io::ErrorKind::Unsupported),
            "{:?}",
            result.as_ref().err()
        );
        assert_eq!(slot.pid_of(id(1)), None);
        assert!(slot.request(id(1)).is_none());
    }
}
