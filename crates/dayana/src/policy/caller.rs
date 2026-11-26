//! Verificación del emisor D-Bus (arquitectura §4, ADR-02): `classify` es pura;
//! la lectura de `/proc` queda aparte y cualquier error equivale a `None` (denegado).

use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use super::approval::{ApprovalId, Approvals, ApprovedBy};
use crate::procfs;
use crate::reaper::{Own, spawn_own};

const GNOME_SHELL: &str = "/usr/bin/gnome-shell";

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
#[derive(Debug, Clone, PartialEq, Eq)]
enum CallerExe {
    Path(PathBuf),
    /// El enlace terminaba en " (deleted)": el binario fue reemplazado o borrado.
    Deleted,
}

/// Lo que se sabe del emisor, ya leído de `/proc`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CallerInfo {
    pid: u32,
    exe: CallerExe,
    /// Antecesores por `PPid`, del padre hacia arriba (hasta el PID 1).
    ancestors: Vec<u32>,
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
}

#[derive(Debug)]
struct ActiveWindow {
    id: ApprovalId,
    pid: u32,
    /// Sin recoger mientras está en la ranura: su PID no se puede reutilizar mientras está registrado.
    child: Child,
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
        }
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
        let (child, own) =
            spawn_own(spawn, |c: &Child| Some(c.id())).map_err(SudoLaunchError::Spawn)?;
        *slot = Some(ActiveWindow {
            id,
            pid: child.id(),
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

/// ¿Puede esta clase leer lo que muestra la ventana `id`? Solo `SudoWindow(id)` con su mismo id.
#[must_use]
pub fn may_read_sudo_request(class: CallerClass, id: ApprovalId) -> bool {
    match class {
        CallerClass::SudoWindow(own) => own == id,
        CallerClass::Island | CallerClass::Window | CallerClass::Terminal => false,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// Quién llama, en positivo (ADR-28, F4.7). Sin `Denied`: un emisor no reconocido es `None` y no
/// hay clase que olvidar.
pub enum CallerClass {
    /// gnome-shell, y además el dueño verificado de `org.gnome.Shell`.
    Island,
    /// El `dayana-ui` hermano lanzado por la isla: su padre directo es ese dueño.
    Window,
    /// Cualquier otro `dayana-ui` hermano fuera del árbol del demonio (una terminal, `systemd-run`):
    /// envía texto y cancela, pero no decide nada.
    Terminal,
    SudoWindow(ApprovalId),
}

/// Métodos D-Bus protegidos.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    SendText,
    Approve,
    Reject,
    /// La Isla, la ventana y `Terminal` (F2.1, F4.7); la ventana `sudo` no cancela turnos.
    Cancel,
    /// Solo la ventana `sudo` (F2-U11), y de su propio id.
    GetSudoRequest,
    /// Solo la Isla y la ventana (F3-U07a); la ventana `sudo` no silencia la voz. Tiene su propio
    /// `Method` y no reutiliza el de `Cancel`: así su permiso se decide aparte en `allowed`.
    SetMuted,
    /// Solo la Isla (F4-U04, ADR-14): la respuesta a `CloseAppRequested`.
    CloseAppDone,
    /// Solo la ventana (F4-U10, ADR-31): reinicia el demonio con la configuración guardada.
    ReloadConfig,
    /// La Isla y la ventana (F5-U01, ADR-32): quita un aviso de `Alerts`.
    DismissAlert,
    /// Solo la Isla (F5-U08b, RF-06.5): empieza a transcribir la reunión.
    StartMeet,
    /// Solo la Isla (F5-U08b, RF-06.5): para la transcripción.
    StopMeet,
    /// Solo la ventana (MB-10b, RF-06.7): empieza el consentimiento de Google y da la URL.
    StartGoogleLogin,
    /// Solo la ventana (MB-10b, RF-06.7): espera la redirección y guarda la cuenta.
    FinishGoogleLogin,
    /// Solo la ventana (MB-10b, RF-06.7): revoca y borra el permiso de Google.
    DisconnectGoogle,
    /// Solo la ventana (MB-10b, RF-08.10): el estado de las cuentas (Google, GitHub, GitLab).
    AccountStatus,
    /// Solo la ventana (PN4b, CC-13.7): dictar con el micrófono; el texto vuelve a quien llama.
    Dictate,
    /// Solo la ventana (MB-07b, RF-06.7): escuchar una voz de Piper antes de elegirla.
    PreviewVoice,
    /// Solo la ventana (MB-17e, RF-06.1, ADR-59 de PN.5): `Send(s, b, t, s, b)` con `aloud=true`
    /// hace que Dayana diga la respuesta en voz alta. Sustituye a `SendTextAloud` y además retoma
    /// una sesión vieja con `resume`. `Terminal` sigue usando `SendText`.
    Send,
    /// Solo la ventana (MB-08b, RF-06.7): el catálogo de voces de Piper.
    VoiceCatalog,
    /// Solo la ventana (MB-08b, RF-06.7): descargar una voz de Piper.
    DownloadVoice,
    /// Solo la ventana (MB-08b, RF-05): borrar una voz de Piper (definitivo; la confirma la ventana).
    DeleteVoice,
}

/// El único `dayana-ui` válido: el hermano del binario del demonio.
fn ui_path(ctx: &DaemonContext) -> Option<PathBuf> {
    ctx.exe.parent().map(|dir| dir.join("dayana-ui"))
}

/// Clasifica al emisor. Pura: sin E/S. `shell_pid` es el dueño verificado de `org.gnome.Shell`
/// (`dbus::shell_owner`); sin él nadie es `Island` ni `Window`.
fn classify(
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

/// Tabla de permisos método x clase (arquitectura F2.1, F4.7): `SendText`, `Window` y `Terminal`;
/// `Approve` y `Reject`, todas menos `Terminal` (después `approver` comprueba el id); `Cancel`,
/// `Island`, `Window` y `Terminal`; `GetSudoRequest`, solo `SudoWindow` (F2-U11); `SetMuted`,
/// `Island` y `Window`; `CloseAppDone`, solo `Island` (F4-U04); `ReloadConfig`, solo `Window`;
/// `DismissAlert`, `Island` y `Window` (F5-U01); `StartMeet` y `StopMeet`, solo `Island` (F5-U08b);
/// `StartGoogleLogin`, `FinishGoogleLogin`, `DisconnectGoogle` y `AccountStatus`, solo `Window` (MB-10b);
/// `PreviewVoice`, solo `Window` (MB-07b); `VoiceCatalog`, `DownloadVoice` y `DeleteVoice`, solo `Window` (MB-08b).
#[must_use]
pub fn allowed(method: Method, class: CallerClass) -> bool {
    // Sin `_ =>`: cada `Method` o `CallerClass` nuevo debe decidir su permiso.
    match (method, class) {
        (Method::SendText, CallerClass::Window | CallerClass::Terminal) => true,
        (Method::SendText, CallerClass::Island | CallerClass::SudoWindow(_)) => false,
        (
            Method::Approve | Method::Reject,
            CallerClass::Island | CallerClass::Window | CallerClass::SudoWindow(_),
        ) => true,
        // R-22: un `dayana-ui` cualquiera (o un pty que lo maneje) nunca decide una aprobación.
        (Method::Approve | Method::Reject, CallerClass::Terminal) => false,
        (Method::Cancel, CallerClass::Island | CallerClass::Window | CallerClass::Terminal) => true,
        (Method::Cancel, CallerClass::SudoWindow(_)) => false,
        // Después `may_read_sudo_request` comprueba que el id es el suyo.
        (Method::GetSudoRequest, CallerClass::SudoWindow(_)) => true,
        (
            Method::GetSudoRequest,
            CallerClass::Island | CallerClass::Window | CallerClass::Terminal,
        ) => false,
        (Method::SetMuted, CallerClass::Island | CallerClass::Window) => true,
        (Method::SetMuted, CallerClass::SudoWindow(_) | CallerClass::Terminal) => false,
        // Solo la isla cierra apps (`request_quit`); a nadie más se le cree un «ya la cerré».
        (Method::CloseAppDone, CallerClass::Island) => true,
        (
            Method::CloseAppDone,
            CallerClass::Window | CallerClass::Terminal | CallerClass::SudoWindow(_),
        ) => false,
        // Solo Ajustes guarda la configuración: nadie más reinicia el demonio (SEC de U08b).
        (Method::ReloadConfig, CallerClass::Window) => true,
        (
            Method::ReloadConfig,
            CallerClass::Island | CallerClass::Terminal | CallerClass::SudoWindow(_),
        ) => false,
        // Los avisos son de las dos interfaces; Terminal y la ventana `sudo` no los tocan.
        (Method::DismissAlert, CallerClass::Island | CallerClass::Window) => true,
        (Method::DismissAlert, CallerClass::Terminal | CallerClass::SudoWindow(_)) => false,
        // Meet solo desde el botón de la isla (CC-07.3): ni la ventana, ni un `dayana-ui` suelto,
        // ni el modelo (que no tiene herramienta para ello) empiezan a grabar una reunión.
        (Method::StartMeet | Method::StopMeet, CallerClass::Island) => true,
        (
            Method::StartMeet | Method::StopMeet,
            CallerClass::Window | CallerClass::Terminal | CallerClass::SudoWindow(_),
        ) => false,
        // MB-10b (RF-06.7, RF-08.10): la cuenta de Google es de Ajustes; ni la isla ni un
        // `dayana-ui` suelto conectan, desconectan ni leen el estado de las cuentas.
        (Method::StartGoogleLogin, CallerClass::Window) => true,
        (
            Method::StartGoogleLogin,
            CallerClass::Island | CallerClass::Terminal | CallerClass::SudoWindow(_),
        ) => false,
        (Method::FinishGoogleLogin, CallerClass::Window) => true,
        (
            Method::FinishGoogleLogin,
            CallerClass::Island | CallerClass::Terminal | CallerClass::SudoWindow(_),
        ) => false,
        (Method::DisconnectGoogle, CallerClass::Window) => true,
        (
            Method::DisconnectGoogle,
            CallerClass::Island | CallerClass::Terminal | CallerClass::SudoWindow(_),
        ) => false,
        (Method::AccountStatus, CallerClass::Window) => true,
        (
            Method::AccountStatus,
            CallerClass::Island | CallerClass::Terminal | CallerClass::SudoWindow(_),
        ) => false,
        // PN4b (RF-05.4, CC-13.7): dictar abre el micrófono; solo la ventana, que lo pidió con su botón.
        (Method::Dictate, CallerClass::Window) => true,
        (
            Method::Dictate,
            CallerClass::Island | CallerClass::Terminal | CallerClass::SudoWindow(_),
        ) => false,
        // MB-07b (RF-06.7): cada muestra lanza un Piper (CC-01) y el texto es fijo; solo Ajustes la
        // pide. Ni la isla, ni un `dayana-ui` suelto, ni el modelo (sin herramienta para ello).
        (Method::PreviewVoice, CallerClass::Window) => true,
        (
            Method::PreviewVoice,
            CallerClass::Island | CallerClass::Terminal | CallerClass::SudoWindow(_),
        ) => false,
        // MB-17e (RF-06.1, RF-05, ADR-59 de PN.5): `Send` (con `aloud`) es solo de la ventana;
        // `Terminal` puede usar `SendText`, pero no `Send` (no hace hablar al PC ni retoma sesiones).
        (Method::Send, CallerClass::Window) => true,
        (
            Method::Send,
            CallerClass::Island | CallerClass::Terminal | CallerClass::SudoWindow(_),
        ) => false,
        // MB-08b (RF-06.7, RF-05): la red y el borrado de voces son de Ajustes; ni la isla, ni un
        // `dayana-ui` suelto, ni el modelo (sin herramienta para ello).
        (
            Method::VoiceCatalog | Method::DownloadVoice | Method::DeleteVoice,
            CallerClass::Window,
        ) => true,
        (
            Method::VoiceCatalog | Method::DownloadVoice | Method::DeleteVoice,
            CallerClass::Island | CallerClass::Terminal | CallerClass::SudoWindow(_),
        ) => false,
    }
}

/// Quién contesta la aprobación `id` según la clase del emisor. El `by` sale siempre de aquí,
/// nunca de un argumento del mensaje (SEC M5 de F2-U04). `SudoWindow(w)` solo contesta la suya.
/// Nunca da `Voice`: la voz no llega por D-Bus.
#[must_use]
pub fn approver(class: CallerClass, id: ApprovalId) -> Option<ApprovedBy> {
    match class {
        CallerClass::Island => Some(ApprovedBy::Island),
        CallerClass::Window => Some(ApprovedBy::Window),
        CallerClass::Terminal => None,
        CallerClass::SudoWindow(own) => (own == id).then_some(ApprovedBy::SudoWindow),
    }
}

fn invalid(msg: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg)
}

/// Lee ejecutable y antecesores de `pid` bajo `root` (en producción, `/proc`).
fn read_caller_in(root: &Path, pid: u32) -> io::Result<CallerInfo> {
    let exe_link = root.join(pid.to_string()).join("exe");
    let link = fs::read_link(&exe_link)?;
    // El único final válido es el PID 1: un PPid 0 antes, un ciclo o una cadena larga son error.
    let ancestors = procfs::ancestors(root, pid).strict()?;
    // Un exec durante el recorrido invalida lo leído. El pidfd no ve un exec: lo cubren esta
    // relectura y `same_file` tras clasificar. Sin prueba automática (exigiría un exec real a mitad
    // del recorrido); se acepta así (F2.6): un exec hacia `dayana-ui` exige código del mismo
    // usuario, y los hijos del modelo se deniegan por ascendencia.
    if fs::read_link(&exe_link)? != link {
        return Err(invalid(format!(
            "el ejecutable del PID {pid} cambió al leerlo"
        )));
    }
    let exe = if link.as_os_str().as_bytes().ends_with(b" (deleted)") {
        CallerExe::Deleted
    } else {
        CallerExe::Path(link)
    };
    Ok(CallerInfo {
        pid,
        exe,
        ancestors,
    })
}

/// Mismo archivo por (dev, ino); un fallo de lectura cuenta como distinto.
fn same_file(a: &Path, b: &Path) -> bool {
    match (fs::metadata(a), fs::metadata(b)) {
        (Ok(a), Ok(b)) => (a.dev(), a.ino()) == (b.dev(), b.ino()),
        _ => false,
    }
}

// Límites aceptados (F2.6, ADR-16): la reutilización del PID la cubre el pidfd obligatorio de
// dbus.rs (leído antes y después de clasificar) y un exec a mitad de la lectura, la relectura de
// `exe` y `same_file`. Window se define por no descender del demonio, que es *subreaper* (F2-U19,
// R-21): un `dayana-ui` que se desliga (doble fork o `setsid`) sigue descendiendo de él y da `None`.
// R-22 (cerrado en F4-U09, ADR-28): lo que se lanza a través de un proceso fuera de su árbol
// (`systemd-run --user`, `gnome-terminal`, un `tmux` o `screen` ya abiertos, `at`/`cron`,
// `gio launch` o la activación por D-Bus, `flatpak-spawn --host`, `bwrap`, `ssh` a la propia
// máquina) ya no llega a Window: Window exige además que el padre directo sea el dueño verificado
// de `org.gnome.Shell`, y el resto de `dayana-ui` es `Terminal`, que no aprueba ni rechaza. El
// gesto humano de la TTY ya no cuenta: `--send` no aprueba. Límite aceptado: código del usuario
// que ya corre dentro de gnome-shell (otra extensión) puede lanzar un `dayana-ui` como la isla; por
// eso `gnome-shell` y `mutter` están en la lista negra (R-36) y el modelo no puede lanzarlos, y
// activar una extensión (`gnome-extensions enable`, `gsettings set`, `dconf write`) pide aprobación.
// También dan Window, a propósito, Alt+F2 y el lanzador de GNOME: los lanza gnome-shell por un gesto
// humano en el escritorio.
/// Lee `/proc` y clasifica; un error de lectura da `None`, nunca permiso.
#[must_use]
pub fn classify_pid(pid: u32, ctx: &DaemonContext, shell_pid: Option<u32>) -> Option<CallerClass> {
    classify_pid_in(Path::new(procfs::PROC_ROOT), pid, ctx, shell_pid)
}

/// ¿Es `/proc/<pid>/exe` el gnome-shell del sistema, comparado por inodo? Sirve para verificar al
/// dueño de `org.gnome.Shell` (`dbus::shell_owner`); un error de lectura da `false`.
#[must_use]
pub fn is_gnome_shell(pid: u32) -> bool {
    is_gnome_shell_in(Path::new(procfs::PROC_ROOT), pid, Path::new(GNOME_SHELL))
}

/// `root/<pid>/exe` es el mismo archivo que `shell`, por (dev, ino) y no por el texto de la ruta.
fn is_gnome_shell_in(root: &Path, pid: u32, shell: &Path) -> bool {
    same_file(&root.join(pid.to_string()).join("exe"), shell)
}

fn classify_pid_in(
    root: &Path,
    pid: u32,
    ctx: &DaemonContext,
    shell_pid: Option<u32>,
) -> Option<CallerClass> {
    let caller = match read_caller_in(root, pid) {
        Ok(caller) => caller,
        Err(e) => {
            tracing::debug!(pid, error = %e, "no se pudo leer /proc del emisor");
            return None;
        }
    };
    let class = classify(&caller, ctx, shell_pid)?;
    // readlink solo da el texto de la ruta (un bind mount en otro mount namespace lo falsea):
    // el archivo que ejecuta el proceso debe ser el esperado, comparado por (dev, ino).
    let expected = match class {
        CallerClass::Island => Some(PathBuf::from(GNOME_SHELL)),
        CallerClass::Window | CallerClass::Terminal | CallerClass::SudoWindow(_) => ui_path(ctx),
    };
    match expected {
        Some(path) if same_file(&root.join(pid.to_string()).join("exe"), &path) => Some(class),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    // Este binario de pruebas no barre (`reaper::sweep`): lanzar sin el registro no le quita un
    // hijo a nadie.
    #![allow(clippy::disallowed_methods)]
    use super::*;
    use crate::policy::approval::Decision;
    use std::os::unix::fs::symlink;
    use std::time::Duration;
    use tokio_util::sync::CancellationToken;

    const DAEMON_PID: u32 = 1000;

    fn id(n: u64) -> ApprovalId {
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

    /// Un hijo real e inocuo que vive un par de segundos.
    fn sleeper() -> io::Result<Child> {
        Command::new("sleep").arg("2").spawn()
    }

    /// Un hijo real e inocuo que termina enseguida.
    fn quick() -> io::Result<Child> {
        Command::new("true").spawn()
    }

    /// Lanza la ventana de `id` con un hijo que vive y devuelve su PID real y su guard.
    fn launched(slot: &SudoSlot, id: ApprovalId) -> (u32, SudoWindowGuard) {
        let guard = match slot.launch(id, request(), sleeper) {
            Ok(guard) => guard,
            Err(e) => panic!("no se pudo lanzar: {e:?}"),
        };
        let pid = slot
            .pid_of(id)
            .expect("la ranura debe registrar el PID del hijo");
        (pid, guard)
    }

    /// ¿Sigue existiendo el proceso, aunque sea como zombi?
    fn exists(pid: u32) -> bool {
        Path::new(&format!("/proc/{pid}")).exists()
    }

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
    const SHELL: Option<u32> = Some(SHELL_PID);

    /// Directorio temporal único por prueba; se borra al soltarse, aunque la prueba falle.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("dayana-f1u08-{name}-{}", std::process::id()));
            fs::create_dir_all(&dir).expect("crea el temporal");
            Self(dir)
        }

        /// Simula `/proc/<pid>`: `status` con la línea de PPid dada y `exe` como enlace.
        fn proc_entry(&self, pid: u32, ppid_line: &str, exe: &Path) {
            let dir = self.0.join(pid.to_string());
            fs::create_dir_all(&dir).expect("crea <pid>");
            fs::write(dir.join("status"), format!("Name:\tfalso\n{ppid_line}\n"))
                .expect("escribe status");
            symlink(exe, dir.join("exe")).expect("crea exe");
        }

        /// Una entrada por cada (pid, ppid), todas con el mismo `exe`.
        fn chain(&self, exe: &Path, links: &[(u32, u32)]) {
            for &(pid, ppid) in links {
                self.proc_entry(pid, &format!("PPid:\t{ppid}"), exe);
            }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            if let Err(e) = fs::remove_dir_all(&self.0) {
                eprintln!("no se pudo borrar {}: {e}", self.0.display());
            }
        }
    }

    fn invalid_data(r: io::Result<CallerInfo>) -> bool {
        matches!(r, Err(e) if e.kind() == io::ErrorKind::InvalidData)
    }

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

    #[tokio::test]
    async fn ejecutable_borrado_se_deniega_incluso_con_pid_registrado() {
        // Con el demonio entre los antecesores: sin la rama de Deleted daría SudoWindow(7).
        let ctx = ctx();
        let (pid, _window) = launched(&ctx.sudo, id(7));
        let mut c = caller(UI, pid, &[DAEMON_PID, 1]);
        c.exe = CallerExe::Deleted;
        assert_eq!(classify(&c, &ctx, SHELL), None);
    }

    #[tokio::test]
    async fn pid_registrado_que_no_desciende_del_demonio_se_deniega() {
        let ctx = ctx();
        let (pid, _window) = launched(&ctx.sudo, id(7));
        let c = caller(UI, pid, &[550, 1]);
        assert_eq!(classify(&c, &ctx, SHELL), None);
    }

    // ---- F2-U11: SudoSlot (ADR-17) ----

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

    #[test]
    fn soltar_una_ventana_viva_la_mata_y_la_recoge() {
        let (child, own) = spawn_own(sleeper, |c: &Child| Some(c.id())).expect("sleep se lanza");
        let pid = child.id();
        drop(ActiveWindow {
            id: id(7),
            pid,
            child,
            request: request(),
            _own: own,
        });
        assert!(!exists(pid), "ni viva ni zombi");
        assert!(!crate::reaper::is_own(pid), "y su pid sale del registro");
    }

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

    #[test]
    fn get_sudo_request_solo_lo_llama_la_ventana_sudo() {
        assert!(allowed(
            Method::GetSudoRequest,
            CallerClass::SudoWindow(id(7))
        ));
        assert!(!allowed(Method::GetSudoRequest, CallerClass::Island));
        assert!(!allowed(Method::GetSudoRequest, CallerClass::Window));
        assert!(!allowed(Method::GetSudoRequest, CallerClass::Terminal));
    }

    #[test]
    fn la_ventana_sudo_solo_lee_lo_de_su_propio_id() {
        let w = CallerClass::SudoWindow(id(7));
        assert!(may_read_sudo_request(w, id(7)));
        for other in [1, 8, u64::MAX] {
            assert!(!may_read_sudo_request(w, id(other)), "ajeno {other}");
        }
        for class in [
            CallerClass::Island,
            CallerClass::Window,
            CallerClass::Terminal,
        ] {
            for n in [1, 7, 8] {
                assert!(!may_read_sudo_request(class, id(n)), "{class:?} {n}");
            }
        }
    }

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

    #[test]
    fn la_ventana_se_lanza_con_su_hermano_dayana_ui_y_el_id() {
        let l = sudo_window_launch(Path::new("/opt/dayana/bin/dayana"), id(5), lookup)
            .expect("hay padre");
        assert_eq!(l.program, PathBuf::from("/opt/dayana/bin/dayana-ui"));
        assert_eq!(l.args, ["--sudo", "5"]);
    }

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

    #[test]
    fn error_leyendo_proc_se_deniega() {
        // Un PID inexistente hace fallar la lectura de /proc.
        assert_eq!(classify_pid(u32::MAX, &ctx(), SHELL), None);
    }

    #[test]
    fn tabla_cancel_solo_isla_y_ventana() {
        // Cancelar no aprueba nada, pero la ventana `sudo` no tiene por qué parar turnos ajenos.
        assert!(allowed(Method::Cancel, CallerClass::Island));
        assert!(allowed(Method::Cancel, CallerClass::Window));
        assert!(allowed(Method::Cancel, CallerClass::Terminal));
        assert!(!allowed(Method::Cancel, CallerClass::SudoWindow(id(7))));
    }

    #[test]
    fn tabla_send_text() {
        assert!(allowed(Method::SendText, CallerClass::Window));
        assert!(allowed(Method::SendText, CallerClass::Terminal));
        assert!(!allowed(Method::SendText, CallerClass::Island));
        assert!(!allowed(Method::SendText, CallerClass::SudoWindow(id(7))));
    }

    /// Las cuatro clases, con una `SudoWindow` cualquiera.
    fn all_classes() -> [CallerClass; 4] {
        [
            CallerClass::Island,
            CallerClass::Window,
            CallerClass::Terminal,
            CallerClass::SudoWindow(id(7)),
        ]
    }

    /// El permiso esperado, escrito aparte y sin `_ =>`: un `Method` o una `CallerClass` nuevos
    /// no compilan aquí hasta decidir su permiso, y `allowed` debe coincidir con la tabla.
    fn expected(method: Method, class: CallerClass) -> bool {
        match (method, class) {
            (Method::SendText | Method::Cancel, CallerClass::Window | CallerClass::Terminal) => {
                true
            }
            (Method::SendText, CallerClass::Island | CallerClass::SudoWindow(_)) => false,
            (
                Method::Approve | Method::Reject,
                CallerClass::Island | CallerClass::Window | CallerClass::SudoWindow(_),
            ) => true,
            (Method::Approve | Method::Reject, CallerClass::Terminal) => false,
            (Method::Cancel, CallerClass::Island) => true,
            (Method::Cancel, CallerClass::SudoWindow(_)) => false,
            (Method::GetSudoRequest, CallerClass::SudoWindow(_)) => true,
            (
                Method::GetSudoRequest,
                CallerClass::Island | CallerClass::Window | CallerClass::Terminal,
            ) => false,
            (Method::SetMuted, CallerClass::Island | CallerClass::Window) => true,
            (Method::SetMuted, CallerClass::SudoWindow(_) | CallerClass::Terminal) => false,
            (Method::CloseAppDone, CallerClass::Island) => true,
            (
                Method::CloseAppDone,
                CallerClass::Window | CallerClass::Terminal | CallerClass::SudoWindow(_),
            ) => false,
            (Method::ReloadConfig, CallerClass::Window) => true,
            (
                Method::ReloadConfig,
                CallerClass::Island | CallerClass::Terminal | CallerClass::SudoWindow(_),
            ) => false,
            // F5-U01 (ADR-32): descartar un aviso es de las dos interfaces; Terminal y la ventana
            // `sudo` no.
            (Method::DismissAlert, CallerClass::Island | CallerClass::Window) => true,
            (Method::DismissAlert, CallerClass::Terminal | CallerClass::SudoWindow(_)) => false,
            // F5-U08b (RF-06.5, CC-07.3): empezar y parar Meet es solo de la isla.
            (Method::StartMeet | Method::StopMeet, CallerClass::Island) => true,
            (
                Method::StartMeet | Method::StopMeet,
                CallerClass::Window | CallerClass::Terminal | CallerClass::SudoWindow(_),
            ) => false,
            // MB-10b (RF-06.7, RF-08.10): las cuentas son solo de la ventana.
            (Method::StartGoogleLogin, CallerClass::Window) => true,
            (
                Method::StartGoogleLogin,
                CallerClass::Island | CallerClass::Terminal | CallerClass::SudoWindow(_),
            ) => false,
            (Method::FinishGoogleLogin, CallerClass::Window) => true,
            (
                Method::FinishGoogleLogin,
                CallerClass::Island | CallerClass::Terminal | CallerClass::SudoWindow(_),
            ) => false,
            (Method::DisconnectGoogle, CallerClass::Window) => true,
            (
                Method::DisconnectGoogle,
                CallerClass::Island | CallerClass::Terminal | CallerClass::SudoWindow(_),
            ) => false,
            (Method::AccountStatus, CallerClass::Window) => true,
            (
                Method::AccountStatus,
                CallerClass::Island | CallerClass::Terminal | CallerClass::SudoWindow(_),
            ) => false,
            // PN4b: dictar es solo de la ventana (RF-05.4, CC-13.7).
            (Method::Dictate, CallerClass::Window) => true,
            (
                Method::Dictate,
                CallerClass::Island | CallerClass::Terminal | CallerClass::SudoWindow(_),
            ) => false,
            // MB-07b: lanza un Piper por llamada; solo Ajustes, que es quien lo muestra.
            (Method::PreviewVoice, CallerClass::Window) => true,
            (
                Method::PreviewVoice,
                CallerClass::Island | CallerClass::Terminal | CallerClass::SudoWindow(_),
            ) => false,
            // MB-17e (RF-06.1, RF-05, ADR-59 de PN.5): `Send` es solo de la ventana; `Terminal`
            // puede usar `SendText`, pero no `Send` (voz alta y retomar sesiones).
            (Method::Send, CallerClass::Window) => true,
            (
                Method::Send,
                CallerClass::Island | CallerClass::Terminal | CallerClass::SudoWindow(_),
            ) => false,
            // MB-08b (RF-06.7, RF-05): la red y el borrado de voces son de Ajustes; ni la isla, ni un
            // `dayana-ui` suelto, ni el modelo (sin herramienta para ello).
            (
                Method::VoiceCatalog | Method::DownloadVoice | Method::DeleteVoice,
                CallerClass::Window,
            ) => true,
            (
                Method::VoiceCatalog | Method::DownloadVoice | Method::DeleteVoice,
                CallerClass::Island | CallerClass::Terminal | CallerClass::SudoWindow(_),
            ) => false,
        }
    }

    #[test]
    fn tabla_allowed_es_exhaustiva_y_coincide_con_la_arquitectura() {
        for method in [
            Method::SendText,
            Method::Approve,
            Method::Reject,
            Method::Cancel,
            Method::GetSudoRequest,
            Method::SetMuted,
            Method::CloseAppDone,
            Method::ReloadConfig,
            Method::DismissAlert,
            Method::StartMeet,
            Method::StopMeet,
            Method::StartGoogleLogin,
            Method::FinishGoogleLogin,
            Method::DisconnectGoogle,
            Method::AccountStatus,
            Method::Dictate,
            Method::PreviewVoice,
            Method::Send,
            Method::VoiceCatalog,
            Method::DownloadVoice,
            Method::DeleteVoice,
        ] {
            for class in all_classes() {
                assert_eq!(
                    allowed(method, class),
                    expected(method, class),
                    "{method:?} {class:?}"
                );
            }
        }
    }

    #[test]
    fn approver_da_el_by_de_cada_clase_con_cualquier_id() {
        for n in [1, 7, 8, u64::MAX] {
            assert_eq!(
                approver(CallerClass::Island, id(n)),
                Some(ApprovedBy::Island),
                "{n}"
            );
            assert_eq!(
                approver(CallerClass::Window, id(n)),
                Some(ApprovedBy::Window),
                "{n}"
            );
        }
    }

    #[test]
    fn terminal_solo_puede_enviar_texto_y_cancelar() {
        let t = CallerClass::Terminal;
        assert!(allowed(Method::SendText, t));
        assert!(allowed(Method::Cancel, t));
        for denied in [
            Method::Approve,
            Method::Reject,
            Method::SetMuted,
            Method::GetSudoRequest,
            Method::CloseAppDone,
            Method::ReloadConfig,
            Method::DismissAlert,
            Method::StartMeet,
            Method::StopMeet,
            Method::StartGoogleLogin,
            Method::FinishGoogleLogin,
            Method::DisconnectGoogle,
            Method::AccountStatus,
            Method::Dictate,
            Method::PreviewVoice,
            Method::Send,
            Method::VoiceCatalog,
            Method::DownloadVoice,
            Method::DeleteVoice,
        ] {
            assert!(!allowed(denied, t), "{denied:?}");
        }
    }

    #[test]
    fn terminal_no_contesta_aprobaciones_con_ningun_id() {
        for n in [1, 7, 8, u64::MAX] {
            assert_eq!(approver(CallerClass::Terminal, id(n)), None, "{n}");
        }
    }

    #[test]
    fn approver_de_la_ventana_sudo_solo_contesta_su_propio_id() {
        let w = CallerClass::SudoWindow(id(7));
        assert_eq!(approver(w, id(7)), Some(ApprovedBy::SudoWindow));
        for other in [1, 8, u64::MAX] {
            assert_eq!(approver(w, id(other)), None, "ajeno {other}");
        }
    }

    #[test]
    fn approver_nunca_da_voice() {
        // La voz no pasa por D-Bus: ninguna clase puede hacerse pasar por ella.
        for class in all_classes() {
            assert_ne!(approver(class, id(7)), Some(ApprovedBy::Voice), "{class:?}");
        }
    }

    #[test]
    fn lector_proc_sobre_el_propio_proceso() {
        let info =
            read_caller_in(Path::new("/proc"), std::process::id()).expect("lee /proc propio");
        assert_eq!(info.pid, std::process::id());
        assert_eq!(
            info.exe,
            CallerExe::Path(std::env::current_exe().expect("current_exe"))
        );
        assert_eq!(
            info.ancestors.first(),
            Some(&std::os::unix::process::parent_id())
        );
        assert_eq!(info.ancestors.last(), Some(&1));
    }

    #[test]
    fn proc_simulado_cadena_hasta_el_pid_1() {
        let root = TempDir::new("cadena");
        root.chain(
            Path::new("/x/dayana-ui"),
            &[(300, 200), (200, 100), (100, 1)],
        );
        let info = read_caller_in(&root.0, 300).expect("cadena válida");
        assert_eq!(info.ancestors, [200, 100, 1]);
        assert_eq!(info.exe, CallerExe::Path(PathBuf::from("/x/dayana-ui")));
    }

    #[test]
    fn proc_simulado_ciclo_es_error() {
        let root = TempDir::new("ciclo");
        root.chain(Path::new("/x"), &[(300, 200), (200, 300)]);
        assert!(invalid_data(read_caller_in(&root.0, 300)));
    }

    #[test]
    fn proc_simulado_ciclo_que_no_pasa_por_el_pid_inicial() {
        let root = TempDir::new("ciclo2");
        root.chain(Path::new("/x"), &[(300, 200), (200, 100), (100, 200)]);
        assert!(invalid_data(read_caller_in(&root.0, 300)));
    }

    #[test]
    fn proc_simulado_tope_de_64_antecesores() {
        // k → k-1 hasta el 1: el PID 65 tiene 64 antecesores y el 66, 65.
        let root = TempDir::new("tope");
        let links: Vec<(u32, u32)> = (2..=66).map(|k| (k, k - 1)).collect();
        root.chain(Path::new("/x"), &links);
        assert_eq!(
            read_caller_in(&root.0, 65)
                .expect("64 vale")
                .ancestors
                .len(),
            64
        );
        assert!(invalid_data(read_caller_in(&root.0, 66)));
    }

    #[test]
    fn proc_simulado_ppid_ausente_o_no_numerico_es_error() {
        let root = TempDir::new("ppid");
        root.proc_entry(300, "Uid:\t1000", Path::new("/x"));
        root.proc_entry(301, "PPid:\tabc", Path::new("/x"));
        root.proc_entry(302, "PPid:\t-1", Path::new("/x"));
        for pid in [300, 301, 302] {
            assert!(invalid_data(read_caller_in(&root.0, pid)), "{pid}");
        }
    }

    #[test]
    fn proc_simulado_ppid_0_antes_del_1_es_error() {
        let root = TempDir::new("ppid0");
        root.chain(Path::new("/x"), &[(300, 200), (200, 0)]);
        assert!(invalid_data(read_caller_in(&root.0, 300)));
    }

    #[test]
    fn proc_simulado_ejecutable_borrado() {
        let root = TempDir::new("borrado");
        root.chain(Path::new("/x/dayana-ui (deleted)"), &[(300, 1)]);
        let info = read_caller_in(&root.0, 300).expect("cadena válida");
        assert_eq!(info.exe, CallerExe::Deleted);
    }

    /// Demonio en `<temporal>/bin/dayana`; devuelve también la ruta del `dayana-ui`
    /// hermano, sin crearlo.
    fn temp_ctx(root: &TempDir) -> (DaemonContext, PathBuf) {
        let bin = root.0.join("bin");
        fs::create_dir_all(&bin).expect("crea bin");
        let ctx = DaemonContext {
            pid: DAEMON_PID,
            exe: bin.join("dayana"),
            sudo: SudoSlot::new(Approvals::new()),
        };
        (ctx, bin.join("dayana-ui"))
    }

    #[test]
    fn exe_con_la_ruta_correcta_pero_sin_archivo_real_se_deniega() {
        let root = TempDir::new("colgante");
        let (ctx, ui) = temp_ctx(&root);
        root.chain(&ui, &[(300, 200), (200, 1)]);
        // classify solo ve el texto de la ruta y diría Window; same_file lo deniega.
        let info = read_caller_in(&root.0, 300).expect("cadena válida");
        assert_eq!(classify(&info, &ctx, Some(200)), Some(CallerClass::Window));
        assert_eq!(classify_pid_in(&root.0, 300, &ctx, Some(200)), None);
    }

    #[tokio::test]
    async fn sudo_window_por_classify_pid_in() {
        let root = TempDir::new("sudo");
        let (ctx, ui) = temp_ctx(&root);
        fs::write(&ui, "").expect("crea dayana-ui");
        // El PID real del hijo registrado; el `/proc` es simulado.
        let (pid, _window) = launched(&ctx.sudo, id(9));
        root.chain(&ui, &[(pid, DAEMON_PID), (DAEMON_PID, 1)]);
        assert_eq!(
            classify_pid_in(&root.0, pid, &ctx, SHELL),
            Some(CallerClass::SudoWindow(id(9)))
        );
        fs::remove_file(&ui).expect("borra dayana-ui");
        assert_eq!(classify_pid_in(&root.0, pid, &ctx, SHELL), None);
    }

    #[test]
    fn classify_pid_in_con_cadena_rota_se_deniega() {
        let root = TempDir::new("rota");
        let (ctx, ui) = temp_ctx(&root);
        fs::write(&ui, "").expect("crea dayana-ui");
        // Control: con la cadena completa es Window (también pasa la comparación dev/ino).
        root.chain(&ui, &[(300, 200), (200, 1)]);
        assert_eq!(
            classify_pid_in(&root.0, 300, &ctx, Some(200)),
            Some(CallerClass::Window)
        );
        // Misma UI, pero un PPid 0 a mitad de la cadena.
        root.chain(&ui, &[(400, 350), (350, 0)]);
        assert_eq!(classify_pid_in(&root.0, 400, &ctx, Some(350)), None);
    }

    #[test]
    fn classify_pid_in_distingue_window_de_terminal_por_el_padre() {
        let root = TempDir::new("terminal");
        let (ctx, ui) = temp_ctx(&root);
        fs::write(&ui, "").expect("crea dayana-ui");
        root.chain(&ui, &[(300, 200), (200, 1)]);
        assert_eq!(
            classify_pid_in(&root.0, 300, &ctx, Some(200)),
            Some(CallerClass::Window)
        );
        assert_eq!(
            classify_pid_in(&root.0, 300, &ctx, Some(201)),
            Some(CallerClass::Terminal)
        );
        assert_eq!(
            classify_pid_in(&root.0, 300, &ctx, None),
            Some(CallerClass::Terminal)
        );
        // Terminal también compara el inodo: sin el archivo real se deniega.
        fs::remove_file(&ui).expect("borra dayana-ui");
        assert_eq!(classify_pid_in(&root.0, 300, &ctx, Some(201)), None);
    }

    #[test]
    fn un_exe_que_no_es_gnome_shell_no_verifica_al_dueno() {
        let root = TempDir::new("falso-shell");
        let (_ctx, ui) = temp_ctx(&root);
        fs::write(&ui, "").expect("crea un archivo cualquiera");
        root.chain(&ui, &[(300, 1)]);
        // El texto de la ruta no basta: se compara el inodo con /usr/bin/gnome-shell.
        let gnome = Path::new(GNOME_SHELL);
        assert!(!is_gnome_shell_in(&root.0, 300, gnome));
        assert!(
            !is_gnome_shell_in(&root.0, 999, gnome),
            "sin /proc/<pid> es falso"
        );
    }

    #[test]
    fn is_gnome_shell_in_compara_el_inodo_y_no_el_contenido() {
        let root = TempDir::new("inodo-shell");
        let bin = root.0.join("bin");
        fs::create_dir_all(&bin).expect("crea bin");
        let shell = bin.join("gnome-shell");
        fs::write(&shell, "gnome-shell").expect("crea el shell de prueba");
        // Un enlace duro es el mismo inodo: es el shell aunque la ruta sea otra.
        let hard = bin.join("enlace-duro");
        fs::hard_link(&shell, &hard).expect("enlace duro");
        root.chain(&hard, &[(300, 1)]);
        assert!(is_gnome_shell_in(&root.0, 300, &shell));
        // Una copia con el mismo contenido es otro inodo: no lo es.
        let copy = bin.join("copia");
        fs::copy(&shell, &copy).expect("copia");
        root.chain(&copy, &[(301, 1)]);
        assert!(!is_gnome_shell_in(&root.0, 301, &shell));
    }

    #[test]
    fn same_file_compara_dev_e_ino() {
        let dir = TempDir::new("same");
        let a = dir.0.join("a");
        let b = dir.0.join("b");
        fs::write(&a, "x").expect("crea a");
        fs::write(&b, "x").expect("crea b");
        symlink(&a, dir.0.join("enlace")).expect("crea enlace");
        assert!(same_file(&a, &a));
        assert!(same_file(&dir.0.join("enlace"), &a));
        assert!(!same_file(&a, &b));
        assert!(!same_file(&a, &dir.0.join("no-existe")));
    }
}
