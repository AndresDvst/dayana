//! Ejecutor de comandos (RF-07.1, F2.4): `CommandRunner` lanza procesos con contención y
//! `Executor::run` consume una `Authorized` y devuelve el resultado para el modelo y el registro.
//!
//! `run` toma la `Authorized` por valor: usarla después no compila.
//!
//! ```compile_fail,E0382
//! use dayana::exec::{CommandRunner, Executor};
//! use dayana::policy::Authorized;
//! use tokio_util::sync::CancellationToken;
//! async fn twice<R: CommandRunner>(ex: &Executor<R>, a: Authorized, c: &CancellationToken) {
//!     let _first = ex.run(a, c).await;
//!     let _again = a.risk();
//! }
//! ```
//!
//! Control positivo, con las mismas rutas `use`: sin el segundo uso, esto sí compila.
//!
//! ```
//! use dayana::exec::{CommandRunner, Executor};
//! use dayana::policy::Authorized;
//! use tokio_util::sync::CancellationToken;
//! async fn once<R: CommandRunner>(ex: &Executor<R>, a: Authorized, c: &CancellationToken) {
//!     let _first = ex.run(a, c).await;
//! }
//! let _ = once::<dayana::exec::RealRunner>;
//! ```

use crate::agent::Part;
use crate::calendar::{Calendar, format_events};
use crate::drive::Drive;
use crate::gmail::{Gmail, UNKNOWN_SENT};
use crate::google::GoogleError;
use crate::policy::Authorized;
use crate::policy::risk::{KILL_WINDOW, POWER_REPEAT, Recent};
use crate::tools::command::SudoRequest;
use crate::tools::fs::PrepareError;
use crate::tools::sudo_windows::{self, Elevation, Elevator};
use crate::tools::{Action, CalendarAction, GmailAction, SystemAction, command};
use dayana_common::db::Outcome;
use dayana_common::localtime;
use std::collections::VecDeque;
use std::future::Future;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

#[cfg(target_os = "linux")]
mod real;
#[cfg(target_os = "linux")]
pub use real::RealRunner;

// Windows (W-07b, tanda 2): la supervisión no lleva `cfg` para probarla en Linux con un doble.
#[cfg(windows)]
mod real_windows;
#[cfg(any(windows, test))]
mod supervise_win;
#[cfg(windows)]
pub use real_windows::RealRunner;

use crate::alerts::AlertStore;
#[cfg(target_os = "linux")]
use crate::dbus::{CLOSE_NO_ISLAND, CloseSlot};
#[cfg(windows)]
use crate::platform::windows::tools::{Os, screen};
#[cfg(windows)]
use crate::tools::shell_windows::{self, ShellOpRunner};
#[cfg(windows)]
use crate::tools::{DesktopAction, FsAction, apps, claude_code, fs, media, system};
#[cfg(target_os = "linux")]
use crate::tools::{
    DesktopAction, FsAction, claude_code, desktop, fs, media, net, process, system,
};

/// Cómo se recoge un proceso.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CmdMode {
    /// Se captura la salida (hasta 8 KB por canal) y al terminar se mata el grupo.
    Capture,
    /// Como `Capture`; el volumen de salida no lo para, lo paran su plazo o la cancelación (lo
    /// aprobado: `sudo` y bash).
    Approved,
    /// Como `Capture`, con este tope de bytes por canal (`gh` / `glab`, 64 KiB; §0.2, punto 2), y
    /// como mucho 4 MiB.
    CaptureUpTo(usize),
    /// Salida descartada y sin `killpg` si termina bien (`systemd-run`, `wl-copy`; R-20).
    Detached,
    /// Como `Capture`, para el `run_command` de Windows que corre sin aprobación: la barrera lo lanza en
    /// integridad Baja (#85).
    Unapproved,
}

impl CmdMode {
    /// ¿Va el hijo en integridad Baja (#85)? Sin comodín: un modo nuevo obliga a decidirlo aquí.
    #[doc(hidden)]
    pub fn low_integrity(self) -> bool {
        match self {
            CmdMode::Unapproved => true,
            CmdMode::Capture | CmdMode::Approved | CmdMode::CaptureUpTo(_) | CmdMode::Detached => {
                false
            }
        }
    }
}

/// Entorno del hijo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CmdEnv {
    /// Se vacía y se ponen solo estas variables (`run_command`, F2.4).
    Clean(Vec<(String, String)>),
}

/// Una etapa de una tubería: su argv y el `arg0` con que se lanza (el nombre escrito por el usuario).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stage {
    pub argv: Vec<String>,
    pub arg0: Option<String>,
}

/// Qué lanzar: el argv literal, sin shell.
// Oculta, como `CommandRunner` y `RealRunner` (G2 de F2, TD M3): no es API para lanzar procesos.
// Fuera de `exec` y `tools::*`, todo se lanza con `Executor::run` y una `Authorized`; solo el
// binario (que crea el `RealRunner`), las pruebas del ejecutor y de `reaper`, y los argv fijos que no
// llevan texto del modelo (los pipelines de `alerts` y `gh`/`glab auth status` de `AccountStatus`,
// MB-10b) las usan.
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CmdSpec {
    pub argv: Vec<String>,
    /// `argv[0]` es la ruta a ejecutar; `arg0` es lo que el programa ve como su nombre.
    pub arg0: Option<String>,
    /// Etapas siguientes de una tubería: van en el mismo grupo, con la salida de cada una en la
    /// entrada de la siguiente. Vacío si no hay tubería.
    pub pipe: Vec<Stage>,
    pub env: CmdEnv,
    /// Carpeta de trabajo del hijo: la `home` del `PolicyEnv` con que se clasificó (G2 de U06b).
    pub workdir: PathBuf,
    pub timeout: Duration,
    pub mode: CmdMode,
    /// Rutas que el hijo no puede escribir (Landlock, ADR-43b). Vacío: sin barrera, solo para lo
    /// que no es `run_command` (su `protected` nunca da vacío, y lo comprueban sus pruebas). Si no
    /// está vacío y la barrera no se aplica entera, no se lanza nada.
    pub read_only: Vec<PathBuf>,
}

/// Resultado de un proceso. Para saber qué pasó, el llamador mira los campos en este orden y se
/// queda con el primero que diga algo: `launch_error` > `left_running` > `cancelled` > `timed_out` >
/// `signal` > `exit_code`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CmdOutput {
    pub stdout: Vec<u8>,
    /// Lo que escribió el proceso y, al final, los avisos de Dayana (líneas `dayana: …`).
    pub stderr: Vec<u8>,
    /// Bytes leídos y tirados por pasar del tope del canal (8 KB o el de `CaptureUpTo`), sumando
    /// stdout y stderr.
    pub discarded_bytes: usize,
    /// Por qué no llegó a lanzarse (argv vacío, `spawn` fallido, sin PID…), en pocas palabras y sin
    /// rutas: llega tal cual al modelo. El detalle del sistema va al registro.
    pub launch_error: Option<String>,
    /// Señal que mató a la última etapa (al líder del grupo si no hay tubería).
    pub signal: Option<i32>,
    /// El de la última etapa. `None` si la mató una señal o no llegó a lanzarse.
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub cancelled: bool,
    /// No se pudo parar el comando (de root, o en estado D) y se dejó de esperarlo: sigue en segundo
    /// plano, sin código de salida. Lo recoge el *subreaper* cuando termine.
    pub left_running: bool,
}

/// Lanza comandos. Es un trait para poder sustituirlo por un doble de prueba que registra el argv.
/// Solo lo llama `Executor` (y los manejadores de `tools::*` a través de él); no es una frontera
/// de seguridad: lo es `Authorized`.
// Oculto (TD M3, ver `CmdSpec`): público solo para el doble de prueba de `tests/common`.
#[doc(hidden)]
pub trait CommandRunner: Send + Sync {
    fn run(
        &self,
        spec: CmdSpec,
        cancel: &CancellationToken,
    ) -> impl Future<Output = CmdOutput> + Send;
}

/// Lo que se le devuelve al modelo y se guarda en `actions`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolOutput {
    pub content: String,
    pub outcome: Outcome,
    pub exit_code: Option<i32>,
}

impl ToolOutput {
    /// Al modelo se le marca como error todo lo que no acabó bien.
    pub fn is_error(&self) -> bool {
        self.outcome != Outcome::Ok
    }
}

/// Despacha una acción autorizada a su manejador. El entorno de cada acción viaja en su
/// `Authorized` (`a.env()`), no aquí.
#[derive(Debug)]
pub struct Executor<R: CommandRunner> {
    runner: R,
    /// Dónde se buscan `pkexec` y el programa de un `sudo`: `SYSTEM_PATH`.
    sudo_dirs: Vec<PathBuf>,
    /// Dónde se buscan `systemd-run`, `gnome-terminal` y, tras `~/.local/bin`, `claude`:
    /// `SYSTEM_PATH` (F2-U17).
    #[cfg(target_os = "linux")]
    claude_dirs: Vec<PathBuf>,
    /// Dónde se buscan `wpctl`, `loginctl`, `systemctl` y `gnome-session-quit`: `SYSTEM_PATH` (M3).
    #[cfg(target_os = "linux")]
    system_dirs: Vec<PathBuf>,
    /// Bus de sesión para la música (MPRIS); sin él, `media_*` falla cerrado.
    #[cfg(target_os = "linux")]
    session: Option<Arc<media::Session>>,
    /// Dónde se buscan `xdg-open`, `gio`, `gsettings`, `wl-copy` y `wl-paste` (F2-U13).
    #[cfg(target_os = "linux")]
    desktop_bins: Vec<PathBuf>,
    /// Carpetas de `.desktop`. `None` (producción): se calculan en cada acción desde `XDG_DATA_HOME`
    /// y `XDG_DATA_DIRS` del demonio y la `home` de la política. `Some`: las de `with_desktop_dirs`,
    /// para que las pruebas no lean `/usr/share`.
    #[cfg(target_os = "linux")]
    desktop_apps: Option<Vec<PathBuf>>,
    /// `close_app` (F4-U04): el hueco que contesta la isla y la conexión por la que se le pide. Sin
    /// él, «sin isla».
    #[cfg(target_os = "linux")]
    close_app: Option<(Arc<CloseSlot>, zbus::Connection)>,
    /// Google Calendar (F5-U05b), el mismo cliente que el aviso de −10 min. Sin él (sin `gcal_*`),
    /// «no está conectado».
    calendar: Option<Arc<Calendar>>,
    /// Gmail (MC-02), con la misma cuenta de Google. Sin él, «no está conectado».
    gmail: Option<Arc<Gmail>>,
    /// Drive (MC-03), con la misma cuenta de Google. Sin él, «no está conectado».
    drive: Option<Arc<Drive>>,
    /// Quien hace las capturas (F5-U06). Sin él (sin bus de sesión), `screenshot` falla cerrado.
    #[cfg(target_os = "linux")]
    screenshot: Option<Arc<dyn desktop::ScreenshotPortal>>,
    /// Donde va el aviso «Capturé la pantalla» (D-13).
    alerts: Option<Arc<AlertStore>>,
    /// Una sola captura en vuelo, contando su limpieza tardía (M9 de la G2).
    shot_in_flight: Arc<tokio::sync::Semaphore>,
    /// El sistema de Windows (música, volumen, batería, bloquear…). Sin él, esas herramientas dan
    /// `NotExecuted`: ninguna prueba toca el sistema real.
    #[cfg(windows)]
    os: Option<Arc<dyn Os>>,
    /// La pausa de la música al oír «Dayana» sobre `os` (MA-06).
    #[cfg(windows)]
    pauser: Option<Arc<media::Pauser>>,
    /// El hijo que manda a la papelera y abre (W-08a). Sin él, esas acciones dan `NotExecuted`.
    #[cfg(windows)]
    shell_op: Option<Arc<dyn ShellOpRunner>>,
    /// Quien eleva un `sudo` en Windows (W-08a, UAC). Sin él, `sudo` no se pide ni se ejecuta.
    elevator: Option<Arc<dyn Elevator>>,
    /// Cierres y `lock`/`suspend` que salieron con `Ok` (CC-12.4). Uno solo para voz y texto: el
    /// demonio tiene un único `Executor`. Solo en memoria: un reinicio lo vacía.
    // shortcut: dos turnos a la vez (voz y texto) leen `recent` antes de que se anote el otro y
    // pueden colar un cierre o un lock de más; aceptado para una política heurística. Mejorar si
    // se ve en uso real (p. ej. reservar el hueco en `classify`).
    recent: Mutex<RecentLog>,
}

/// Cuándo salieron con `Ok` los últimos cierres y el último `lock`/`suspend` (CC-12.4).
#[derive(Debug, Default)]
// shortcut: `tokio::time::Instant` (CLOCK_MONOTONIC) no avanza en la suspensión: tras un suspend
// el plazo de 10 min cuenta tiempo despierto (falla cerrado: solo molesta). Pasar a CLOCK_BOOTTIME
// si molesta en la G3.
struct RecentLog {
    /// Solo los de `KILL_WINDOW`, como mucho `u8::MAX`.
    kills: VecDeque<tokio::time::Instant>,
    power: Option<tokio::time::Instant>,
}

impl RecentLog {
    fn prune(&mut self, now: tokio::time::Instant) {
        while self
            .kills
            .front()
            .is_some_and(|t| now.duration_since(*t) >= KILL_WINDOW)
        {
            self.kills.pop_front();
        }
    }

    fn snapshot(&mut self, now: tokio::time::Instant) -> Recent {
        self.prune(now);
        Recent {
            // inalcanzable: `note_recent` topa en 255; si se alcanzara, `u8::MAX` falla cerrado
            kills_last_minute: u8::try_from(self.kills.len()).unwrap_or(u8::MAX),
            power_recently: self
                .power
                .is_some_and(|t| now.duration_since(t) < POWER_REPEAT),
        }
    }
}

impl<R: CommandRunner> Executor<R> {
    pub fn new(runner: R) -> Executor<R> {
        Executor {
            runner,
            sudo_dirs: command::system_dirs(),
            #[cfg(target_os = "linux")]
            claude_dirs: command::system_dirs(),
            #[cfg(target_os = "linux")]
            system_dirs: command::system_dirs(),
            #[cfg(target_os = "linux")]
            session: None,
            #[cfg(target_os = "linux")]
            desktop_bins: command::system_dirs(),
            #[cfg(target_os = "linux")]
            desktop_apps: None,
            #[cfg(target_os = "linux")]
            close_app: None,
            calendar: None,
            gmail: None,
            drive: None,
            #[cfg(windows)]
            os: None,
            #[cfg(windows)]
            pauser: None,
            #[cfg(windows)]
            shell_op: None,
            elevator: None,
            #[cfg(target_os = "linux")]
            screenshot: None,
            alerts: None,
            shot_in_flight: Arc::new(tokio::sync::Semaphore::new(1)),
            recent: Mutex::new(RecentLog::default()),
        }
    }

    /// El *runner* de comandos, para el adjunto de PDF (PN4p/PN4a): `pdf::extract` lo necesita
    /// fuera de `run`. Una línea, como preveía C7.
    pub(crate) fn runner(&self) -> &R {
        &self.runner
    }

    /// Lo reciente para `PolicyEnv::recent` (CC-12.4). Con el registro envenenado falla cerrado:
    /// todo cuenta como reciente y pide aprobación.
    pub fn recent(&self) -> Recent {
        match self.recent.lock() {
            Ok(mut log) => log.snapshot(tokio::time::Instant::now()),
            Err(_) => {
                tracing::warn!("ejecutor: registro de lo reciente envenenado; se pide aprobación");
                Recent {
                    kills_last_minute: u8::MAX,
                    power_recently: true,
                }
            }
        }
    }

    /// Anota un cierre (de proceso o de app) o un `lock`/`suspend` que salió con `Ok`; lo demás no cuenta.
    fn note_recent(&self, action: &Action, out: &ToolOutput) {
        if out.outcome != Outcome::Ok {
            return;
        }
        let kill = match action {
            Action::System(SystemAction::ProcessKill { .. })
            | Action::Desktop(DesktopAction::CloseApp { .. }) => true,
            Action::System(SystemAction::Lock | SystemAction::Suspend) => false,
            _ => return,
        };
        let Ok(mut log) = self.recent.lock() else {
            // `recent()` ya falla cerrado con el registro envenenado.
            tracing::warn!("ejecutor: registro de lo reciente envenenado; no se anota");
            return;
        };
        let now = tokio::time::Instant::now();
        if kill {
            log.prune(now);
            if log.kills.len() >= usize::from(u8::MAX) {
                log.kills.pop_front();
            }
            log.kills.push_back(now);
        } else {
            log.power = Some(now);
        }
    }

    /// Busca `pkexec` y el programa de un `sudo` en `dirs` y no en `SYSTEM_PATH`: para probar el
    /// turno entero con un `pkexec` falso, sin instalarlo.
    #[must_use]
    pub fn with_sudo_dirs(self, dirs: Vec<PathBuf>) -> Executor<R> {
        Executor {
            sudo_dirs: dirs,
            ..self
        }
    }

    /// Como [`Executor::with_sudo_dirs`], para Claude Code: busca sus programas en `dirs` y no en
    /// `SYSTEM_PATH`, para probar el turno entero con programas falsos (F2-U17).
    #[cfg(target_os = "linux")]
    #[must_use]
    pub fn with_claude_dirs(self, dirs: Vec<PathBuf>) -> Executor<R> {
        Executor {
            claude_dirs: dirs,
            ..self
        }
    }

    /// Como [`Executor::with_sudo_dirs`], para las acciones de sistema (volumen, bloquear, suspender,
    /// apagar, reiniciar, cerrar sesión): busca sus programas en `dirs` (M3).
    #[cfg(target_os = "linux")]
    #[must_use]
    pub fn with_system_dirs(self, dirs: Vec<PathBuf>) -> Executor<R> {
        Executor {
            system_dirs: dirs,
            ..self
        }
    }

    /// Como [`Executor::with_claude_dirs`], para el escritorio: busca sus programas en `bins` y los
    /// `.desktop` en `apps`, y no en `SYSTEM_PATH` ni en `/usr/share`, para probar el turno entero
    /// con programas y aplicaciones falsos (F2-U13).
    #[cfg(target_os = "linux")]
    #[must_use]
    pub fn with_desktop_dirs(self, bins: Vec<PathBuf>, apps: Vec<PathBuf>) -> Executor<R> {
        Executor {
            desktop_bins: bins,
            desktop_apps: Some(apps),
            ..self
        }
    }

    /// Conecta el bus de sesión que usarán las acciones de escritorio (música por MPRIS).
    #[cfg(target_os = "linux")]
    #[must_use]
    pub fn with_session_bus(self, bus: zbus::Connection) -> Executor<R> {
        Executor {
            session: Some(Arc::new(media::Session::new(bus))),
            ..self
        }
    }

    /// Conecta el sistema de Windows para las herramientas de música, volumen, batería y energía.
    #[cfg(windows)]
    #[must_use]
    pub fn with_os(self, os: Arc<dyn Os>) -> Executor<R> {
        Executor {
            pauser: Some(Arc::new(media::Pauser::new(Arc::clone(&os)))),
            os: Some(os),
            ..self
        }
    }

    /// Conecta el hijo de un solo uso de la papelera y de `open` (W-08a, ADR-66).
    #[cfg(windows)]
    #[must_use]
    pub fn with_shell_op(self, runner: Arc<dyn ShellOpRunner>) -> Executor<R> {
        Executor {
            shell_op: Some(runner),
            ..self
        }
    }

    /// Conecta quien eleva un `sudo` en Windows (W-08a, ADR-66). En Linux no se usa: es `pkexec`.
    #[must_use]
    pub fn with_elevator(self, elevator: Arc<dyn Elevator>) -> Executor<R> {
        Executor {
            elevator: Some(elevator),
            ..self
        }
    }

    pub(crate) fn elevator(&self) -> Option<Arc<dyn Elevator>> {
        self.elevator.clone()
    }

    /// El sistema de Windows, para que `gate` lea la firma de `claude.exe` antes de clasificar (#124).
    #[cfg(windows)]
    pub(crate) fn os(&self) -> Option<Arc<dyn Os>> {
        self.os.clone()
    }

    /// La música del bus de sesión, para que la voz la pause al oír «Dayana» (MA-06): la misma
    /// `Session` que usan las acciones `media_*`, para que una orden del usuario olvide la pausa.
    #[cfg(target_os = "linux")]
    pub fn media_pauser(&self) -> Option<Arc<dyn crate::voice::MediaPauser>> {
        self.session
            .clone()
            .map(|s| s as Arc<dyn crate::voice::MediaPauser>)
    }

    /// La música de SMTC, para que la voz la pause al oír «Dayana» (MA-06): el mismo `Pauser` que
    /// olvida la pausa con una orden `media_*` del usuario.
    #[cfg(windows)]
    pub fn media_pauser(&self) -> Option<Arc<dyn crate::voice::MediaPauser>> {
        self.pauser
            .clone()
            .map(|p| p as Arc<dyn crate::voice::MediaPauser>)
    }

    /// Solo pruebas: la `Session` MPRIS, para mirar lo pausado al oír «Dayana» (MA-06).
    #[cfg(target_os = "linux")]
    #[cfg(test)]
    pub(crate) fn media_session(&self) -> Option<&media::Session> {
        self.session.as_deref()
    }

    /// `close_app` pide a la isla por `bus` y espera su `CloseAppDone` en `slot`, el mismo que
    /// tiene el servicio D-Bus (F4-U04, ADR-14).
    #[cfg(target_os = "linux")]
    #[must_use]
    pub fn with_close_app(self, slot: Arc<CloseSlot>, bus: zbus::Connection) -> Executor<R> {
        Executor {
            close_app: Some((slot, bus)),
            ..self
        }
    }

    /// Conecta Google Calendar para la herramienta `calendar` (F5-U05b).
    #[must_use]
    pub fn with_calendar(self, calendar: Arc<Calendar>) -> Executor<R> {
        Executor {
            calendar: Some(calendar),
            ..self
        }
    }

    /// Conecta Gmail para la herramienta `gmail` (MC-02).
    #[must_use]
    pub fn with_gmail(self, gmail: Arc<Gmail>) -> Executor<R> {
        Executor {
            gmail: Some(gmail),
            ..self
        }
    }

    /// El cliente de Gmail, si lo hay: la sesión mira su permiso para ofrecer la herramienta.
    pub fn gmail(&self) -> Option<&Arc<Gmail>> {
        self.gmail.as_ref()
    }

    /// Conecta Drive para la herramienta `drive` (MC-03).
    #[must_use]
    pub fn with_drive(self, drive: Arc<Drive>) -> Executor<R> {
        Executor {
            drive: Some(drive),
            ..self
        }
    }

    /// La preparación con red de una acción de `drive` (MC-04): la llama `gate` antes de preguntar.
    pub async fn prepare_drive(
        &self,
        action: Action,
        cancel: &CancellationToken,
    ) -> Result<Action, PrepareError> {
        match self.drive.as_deref() {
            Some(drive) => drive.prepare(action, cancel).await,
            None => Err(PrepareError::Failed(DRIVE_NOT_CONNECTED.to_owned())),
        }
    }

    /// La preparación con red de una acción de `gmail` (MC-06): la llama `gate` antes de preguntar.
    pub async fn prepare_gmail(
        &self,
        action: Action,
        cancel: &CancellationToken,
    ) -> Result<Action, PrepareError> {
        match self.gmail.as_deref() {
            Some(gmail) => gmail.prepare(action, cancel).await,
            None => Err(PrepareError::Failed(GMAIL_NOT_CONNECTED.to_owned())),
        }
    }

    /// El cliente de Drive, si lo hay: la sesión mira su permiso para ofrecer la herramienta.
    pub fn drive(&self) -> Option<&Arc<Drive>> {
        self.drive.as_ref()
    }

    /// Quien hace las capturas de `screenshot` (F5-U06).
    #[cfg(target_os = "linux")]
    #[must_use]
    pub fn with_screenshot_portal(self, portal: Arc<dyn desktop::ScreenshotPortal>) -> Executor<R> {
        Executor {
            screenshot: Some(portal),
            ..self
        }
    }

    /// Donde se avisa de lo que hace el ejecutor (la captura, D-13).
    #[must_use]
    pub fn with_alerts(self, alerts: Arc<AlertStore>) -> Executor<R> {
        Executor {
            alerts: Some(alerts),
            ..self
        }
    }

    /// Consume la autorización: una `Authorized` se usa una sola vez. Un `Confirm(Sudo)` no se
    /// ejecuta por aquí, sino por [`Executor::run_sudo`], ni `screenshot`, que va por
    /// [`Executor::run_screenshot`].
    pub async fn run(&self, a: Authorized, cancel: &CancellationToken) -> ToolOutput {
        // MA-06: si el usuario pide música, manda él; Dayana no reanuda lo que pausó al oírla.
        #[cfg(target_os = "linux")]
        let music = &self.session;
        #[cfg(windows)]
        let music = &self.pauser;
        if let Some(music) = music
            && matches!(
                a.action(),
                Action::Desktop(
                    DesktopAction::MediaPlay
                        | DesktopAction::MediaPause
                        | DesktopAction::MediaNext
                        | DesktopAction::MediaPrev
                        | DesktopAction::Youtube { .. }
                )
            )
        {
            // shortcut: el orden (antes del match) no lo fija ninguna prueba; si se moviera detrás, una orden lenta como Youtube dejaría un hueco en el que un ResumeMedia reanudaría lo que el usuario acaba de cambiar. Probarlo con un brazo que bloquee si se toca este orden.
            music.forget_paused();
        }
        // Sin `_ =>`: una variante nueva de `Action` no compila hasta tener su brazo.
        // shortcut: `Command`, `Fs`, `Notes` y `ClaudeCode` van con `(_)` y los reparte su módulo; una
        // variante nueva de esos subenums no pide brazo aquí, desglosarlos si alguna necesita otro manejador.
        let out = match a.action() {
            Action::Command(_) => command::run(&self.runner, &a, cancel).await,
            // Lanza `gio`: necesita el runner.
            #[cfg(target_os = "linux")]
            Action::Fs(FsAction::Trash { .. }) => fs::trash(&self.runner, &a, cancel).await,
            #[cfg(target_os = "linux")]
            Action::Fs(_) => fs::run(&a, cancel).await,
            #[cfg(target_os = "linux")]
            Action::Desktop(
                DesktopAction::MediaPlay
                | DesktopAction::MediaPause
                | DesktopAction::MediaNext
                | DesktopAction::MediaPrev
                | DesktopAction::MediaStatus,
            ) => media::run(self.session.as_deref(), &a, cancel).await,
            // Lanzan `gsettings`, `xdg-open`, `gio`, `wl-copy` o `wl-paste`, o leen los `.desktop`
            // (`youtube` además pide la página de resultados).
            #[cfg(target_os = "linux")]
            Action::Desktop(
                DesktopAction::Wallpaper { .. }
                | DesktopAction::OpenPath { .. }
                | DesktopAction::OpenUrl { .. }
                | DesktopAction::WebSearch { .. }
                | DesktopAction::Youtube { .. }
                | DesktopAction::OpenApp { .. }
                | DesktopAction::ListApps
                | DesktopAction::ClipboardRead
                | DesktopAction::ClipboardWrite { .. },
            ) => {
                desktop::run(
                    &self.runner,
                    &a,
                    cancel,
                    &self.desktop_bins,
                    self.desktop_apps.as_deref(),
                )
                .await
            }
            // Lanzan `wpctl`, `loginctl`, `systemctl` o `gnome-session-quit`: necesitan el runner.
            #[cfg(target_os = "linux")]
            Action::System(
                SystemAction::VolumeUp
                | SystemAction::VolumeDown
                | SystemAction::VolumeSet { .. }
                | SystemAction::Mute
                | SystemAction::MicMute
                | SystemAction::MicUnmute
                | SystemAction::Lock
                | SystemAction::Suspend
                | SystemAction::Poweroff
                | SystemAction::Reboot
                | SystemAction::Logout,
            ) => system::run_in(&self.runner, &a, cancel, &self.system_dirs).await,
            // Lanzan `nmcli` o `bluetoothctl`.
            #[cfg(target_os = "linux")]
            Action::System(
                SystemAction::WifiList
                | SystemAction::WifiConnect { .. }
                | SystemAction::WifiOn
                | SystemAction::WifiOff
                | SystemAction::BtList
                | SystemAction::BtConnect { .. }
                | SystemAction::BtDisconnect { .. },
            ) => net::run(&self.runner, &a, cancel).await,
            // Solo lee sysfs.
            #[cfg(target_os = "linux")]
            Action::System(SystemAction::Battery) => system::battery(cancel).await,
            // Leen `/proc`; `process_kill` señala por pidfd tras comprobar D-3.
            #[cfg(target_os = "linux")]
            Action::System(SystemAction::ProcessList) => process::list(a.env(), cancel).await,
            #[cfg(target_os = "linux")]
            Action::System(SystemAction::ProcessKill { .. }) => process::kill(&a, cancel).await,
            #[cfg(target_os = "linux")]
            Action::ClaudeCode(_) => {
                claude_code::run(&self.runner, &a, cancel, &self.claude_dirs).await
            }
            // Las ejecuta el turno con su `Db` (F2-U18, N1): llegar aquí es un fallo de programa.
            Action::Notes(_) => {
                tracing::error!("ejecutor: una acción de notas llegó al ejecutor");
                ToolOutput {
                    content: "las notas las ejecuta el turno; no se ejecutó".to_owned(),
                    outcome: Outcome::Error,
                    exit_code: None,
                }
            }
            // El demonio no cierra nada: se lo pide a la isla (F4-U04). Sin ella, error y nada más.
            #[cfg(target_os = "linux")]
            Action::Desktop(DesktopAction::CloseApp { name }) => match &self.close_app {
                Some((slot, bus)) => tokio::select! {
                    out = slot.ask(bus, name) => out,
                    // Soltar `ask` libera el hueco; la isla, si contesta tarde, ya no casa.
                    () = cancel.cancelled() => ToolOutput {
                        content: "cancelado; no se sabe si la app llegó a cerrarse".to_owned(),
                        outcome: Outcome::Cancelled,
                        exit_code: None,
                    },
                },
                None => ToolOutput {
                    content: CLOSE_NO_ISLAND.to_owned(),
                    outcome: Outcome::Error,
                    exit_code: None,
                },
            },
            Action::Calendar(action) => {
                calendar_tool(self.calendar.as_deref(), action, cancel).await
            }
            Action::Gmail(action) => gmail_tool(self.gmail.as_deref(), action, cancel).await,
            Action::Drive(_) => match self.drive.as_deref() {
                Some(drive) => drive.run(&a, cancel).await,
                None => ToolOutput {
                    content: DRIVE_NOT_CONNECTED.to_owned(),
                    outcome: Outcome::Error,
                    exit_code: None,
                },
            },
            // Da una imagen además del texto: el turno la pide por `run_screenshot` (F5-U06).
            Action::Desktop(DesktopAction::Screenshot) => {
                tracing::error!("ejecutor: una captura llegó a `run`");
                ToolOutput {
                    content: "la captura la ejecuta el turno; no se ejecutó".to_owned(),
                    outcome: Outcome::Error,
                    exit_code: None,
                }
            }
            #[cfg(windows)]
            Action::Desktop(
                DesktopAction::MediaPlay
                | DesktopAction::MediaPause
                | DesktopAction::MediaNext
                | DesktopAction::MediaPrev
                | DesktopAction::MediaStatus,
            ) => media::run(self.os.as_ref(), &a, cancel).await,
            #[cfg(windows)]
            Action::Desktop(
                DesktopAction::ListApps
                | DesktopAction::OpenApp { .. }
                | DesktopAction::CloseApp { .. },
            ) => apps::run(self.os.as_ref(), self.shell_op.clone(), &a, cancel).await,
            #[cfg(windows)]
            Action::System(_) => system::run(self.os.as_ref(), &a, cancel).await,
            #[cfg(windows)]
            Action::ClaudeCode(_) => claude_code::run(self.os.as_ref(), &a, cancel).await,
            #[cfg(windows)]
            Action::Fs(FsAction::Trash { .. })
            | Action::Desktop(
                DesktopAction::Wallpaper { .. }
                | DesktopAction::OpenPath { .. }
                | DesktopAction::OpenUrl { .. },
            ) => shell_windows::run(self.shell_op.clone(), &a, cancel).await,
            // Todo `fs` menos la papelera; el propio módulo para lo que no deba ejecutarse.
            #[cfg(windows)]
            Action::Fs(_) => fs::run(&a, cancel).await,
            // Todo esto lanza procesos o toca el escritorio, y en Windows todavía no se puede.
            #[cfg(windows)]
            Action::Desktop(_) => unavailable(),
        };
        self.note_recent(a.action(), &out);
        out
    }

    /// Un `Confirm(Sudo)` aprobado por su ventana, con `shown`, la copia de lo que mostró que tomó
    /// el turno al abrirla (F2-U11): solo se ejecuta si coincide con ella. En Windows va por UAC y,
    /// además, da lo que se apunta de la elevación (RF-08.3).
    pub async fn run_sudo(
        &self,
        a: Authorized,
        shown: &SudoRequest,
        cancel: &CancellationToken,
    ) -> (ToolOutput, Option<Elevation>) {
        if cfg!(windows) {
            return sudo_windows::run(self.elevator(), &a, cancel, shown).await;
        }
        let out = command::run_sudo_in(&self.runner, &a, cancel, shown, &self.sudo_dirs).await;
        (out, None)
    }

    /// `screenshot` (F5-U06): el PNG para el turno siguiente, o lo que recibe el modelo si no se
    /// pudo. En Linux el temporal del portal ya está borrado; en Windows no toca el disco.
    pub async fn run_screenshot(
        &self,
        a: Authorized,
        cancel: &CancellationToken,
    ) -> Result<Part, ToolOutput> {
        if !matches!(a.action(), Action::Desktop(DesktopAction::Screenshot)) {
            tracing::error!(action = ?a.action(), "ejecutor: no es una captura y llegó a `run_screenshot`");
            return Err(ToolOutput {
                content: "esta acción no va por aquí; no se ejecutó".to_owned(),
                outcome: Outcome::Error,
                exit_code: None,
            });
        }
        let alerts = self.alerts.as_ref();
        #[cfg(target_os = "linux")]
        let png = {
            let portal = self.screenshot.as_ref();
            desktop::capture(portal, alerts, &self.shot_in_flight, cancel).await?
        };
        #[cfg(windows)]
        let png = screen::capture(self.os.as_ref(), alerts, &self.shot_in_flight, cancel).await?;
        Ok(Part::Image {
            mime: "image/png".to_owned(),
            data: Arc::from(png),
        })
    }
}

/// Lo que recibe el modelo de una herramienta del PC que en Windows todavía no existe.
#[cfg(windows)]
pub(crate) fn unavailable() -> ToolOutput {
    ToolOutput {
        content: "esta herramienta aún no está disponible en Windows; no se ejecutó".to_owned(),
        outcome: Outcome::NotExecuted,
        exit_code: None,
    }
}

/// El resultado de una captura lograda: la imagen va en el turno siguiente, no en `tool_result`.
pub const SCREENSHOT_ATTACHED: &str = "captura adjunta en el mensaje siguiente";

/// Sin credenciales `gcal_*`.
pub const CALENDAR_NOT_CONNECTED: &str = "Google Calendar no está conectado: ejecuta `dayana --google-login` en una terminal o conéctalo en Ajustes > Apps";
/// Sin credenciales de Google para enviar correos.
pub const GMAIL_NOT_CONNECTED: &str = "Gmail no está conectado: ejecuta `dayana --google-login` en una terminal o conéctalo en Ajustes > Apps";
/// Sin credenciales de Google para Drive.
pub const DRIVE_NOT_CONNECTED: &str = "Drive no está conectado: ejecuta `dayana --google-login` en una terminal o conéctalo en Ajustes > Apps";
/// Google ya no acepta el permiso (`invalid_grant`): el mismo texto que el aviso de la isla.
pub use crate::calendar::CALENDAR_RECONNECT;

/// La herramienta `gmail`: envía o responde lo aprobado, sin reintentar (MC-02, MC-06), lista y lee
/// (MC-05) o crea un borrador (MC-06). Los textos de [`GoogleError`] y [`SendError`] no llevan
/// secretos ni nombran Calendar.
async fn gmail_tool(
    gmail: Option<&Gmail>,
    action: &GmailAction,
    cancel: &CancellationToken,
) -> ToolOutput {
    let done = |outcome, content: String| ToolOutput {
        content,
        outcome,
        exit_code: None,
    };
    let Some(gmail) = gmail else {
        return done(Outcome::Error, GMAIL_NOT_CONNECTED.to_owned());
    };
    let (verb, who) = match action {
        GmailAction::Send(mail) => ("Enviado", mail.recipients().collect::<Vec<_>>().join(", ")),
        // Solo se envía lo que enseñó la aprobación: sin plan no hay nada que enviar.
        GmailAction::Reply(reply) => match reply.plan() {
            Some(plan) => ("Respondido", plan.to().to_owned()),
            None => {
                return done(
                    Outcome::Error,
                    "la respuesta no se preparó; no se envió el correo".to_owned(),
                );
            }
        },
        GmailAction::List { query } => {
            return gmail_reading(cancel, gmail.list(query.as_deref())).await;
        }
        GmailAction::Read { id } => return gmail_reading(cancel, gmail.read(id)).await,
        GmailAction::Draft(mail) => {
            // Un borrador a medias no envía nada: el «para» solo puede dejarlo creado.
            if cancel.is_cancelled() {
                return done(
                    Outcome::Cancelled,
                    "cancelado; no se creó el borrador".to_owned(),
                );
            }
            return tokio::select! {
                biased;
                () = cancel.cancelled() => done(
                    Outcome::Cancelled,
                    format!("{} (se canceló a mitad)", crate::gmail::UNKNOWN_DRAFTED),
                ),
                out = gmail.draft(mail) => out,
            };
        }
    };
    // Cancelado antes de empezar: seguro que no salió.
    if cancel.is_cancelled() {
        return done(
            Outcome::Cancelled,
            "cancelado; no se envió el correo".to_owned(),
        );
    }
    let sent = tokio::select! {
        biased;
        () = cancel.cancelled() => return done(
            Outcome::Cancelled,
            format!("{UNKNOWN_SENT}: se canceló a mitad; compruébalo en Gmail antes de reenviarlo"),
        ),
        sent = gmail.send(action) => sent,
    };
    match sent {
        Ok(id) => done(Outcome::Ok, format!("{verb} a {who} (id {id})")),
        Err(e) => done(Outcome::Error, e.to_string()),
    }
}

/// `list` y `read` de Gmail solo leen: un «para» corta sin dejar nada a medias y sin hablar de envíos
/// (no es «no se sabe si se envió»). Cancelado antes de empezar, no sale ninguna petición.
async fn gmail_reading(
    cancel: &CancellationToken,
    work: impl Future<Output = ToolOutput>,
) -> ToolOutput {
    tokio::select! {
        biased;
        () = cancel.cancelled() => crate::tools::done(Outcome::Cancelled, crate::tools::CANCELLED),
        out = work => out,
    }
}

/// La herramienta `calendar`: los eventos de los días pedidos, de medianoche local a medianoche
/// local, con [`format_events`]. Los errores de [`GoogleError`] no llevan secretos ni la URL.
async fn calendar_tool(
    calendar: Option<&Calendar>,
    action: &CalendarAction,
    cancel: &CancellationToken,
) -> ToolOutput {
    let done = |outcome, content: String| ToolOutput {
        content,
        outcome,
        exit_code: None,
    };
    let Some(calendar) = calendar else {
        return done(Outcome::Error, CALENDAR_NOT_CONNECTED.to_owned());
    };
    let days = match action {
        CalendarAction::Today => localtime::today().map(|d| (d.clone(), d)),
        CalendarAction::Range { from, to } => Some((from.clone(), to.clone())),
    };
    // `Range` ya llega validado (`tools::calendar_action`); `None` aquí es que SQLite no abrió.
    let Some(range) = days.and_then(|(from, to)| localtime::day_bounds_utc(&from, &to)) else {
        return done(
            Outcome::Error,
            "no se pudieron calcular las fechas del calendario".to_owned(),
        );
    };
    let listed = tokio::select! {
        listed = calendar.events(&range.min, &range.max) => listed,
        () = cancel.cancelled() => return done(Outcome::Cancelled, "cancelado".to_owned()),
    };
    match listed {
        Ok(events) => done(Outcome::Ok, format_events(&events)),
        Err(GoogleError::Revoked) => done(Outcome::Error, CALENDAR_RECONNECT.to_owned()),
        Err(e) => done(Outcome::Error, format!("No pude leer Google Calendar: {e}")),
    }
}
