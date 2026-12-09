//! Herramientas del PC en Windows (W-10b, ADR-70). Todo lo que toca Win32 pasa por [`Os`]: el demonio
//! usa [`RealOs`] y las pruebas, un doble que nunca llama al sistema.

use std::ffi::OsString;
use std::fmt::Debug;
use std::io;
use std::num::NonZeroIsize;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use crate::exec::ToolOutput;
use crate::policy::windows::process::Protected;
use crate::tools::validate::clean_field;
use crate::tools::{CANCELLED, Halted, blocking, done};
use dayana_common::db::Outcome;
use dayana_win32::audio::{self, VolumeStep};
use dayana_win32::authenticode::ClaudeSig;
use dayana_win32::media::{self as smtc, MediaOrder, MediaSession};
use dayana_win32::power::{self, PowerStatus, SessionEnd};
use dayana_win32::process::{Process, ProcessEntry};
use dayana_win32::window_list::{self, WindowInfo};
use dayana_win32::{BtDevice, KnownFolder, RadioKind, WifiNetwork};
use tokio_util::sync::CancellationToken;

pub mod apps;
pub mod claude_code;
pub mod media;
pub mod net;
pub mod process;
pub(crate) mod screen;
mod sessions;
pub mod system;

/// El sistema operativo visto por las herramientas: una función por cada llamada de `dayana-win32`.
/// Es síncrono y bloqueante (cada llamada va en `tools::blocking`). `Debug` porque lo guarda `Executor`.
pub trait Os: Debug + Send + Sync + 'static {
    fn power_status(&self) -> io::Result<PowerStatus>;
    fn lock(&self) -> io::Result<()>;
    fn suspend(&self) -> io::Result<()>;
    fn end_session(&self, end: SessionEnd) -> io::Result<()>;
    fn speaker_volume(&self) -> io::Result<u8>;
    /// `percent` ya viene validado (0..=100): `system::run` rechaza lo que pase de 100.
    fn set_speaker_volume(&self, percent: u8) -> io::Result<()>;
    fn step_speaker_volume(&self, step: VolumeStep) -> io::Result<u8>;
    /// Devuelve el estado NUEVO: `true` = queda silenciado (como `dayana_win32::audio::toggle_speaker_mute`).
    fn toggle_speaker_mute(&self) -> io::Result<bool>;
    fn set_microphone_mute(&self, muted: bool) -> io::Result<()>;
    fn media_sessions(&self) -> io::Result<Vec<MediaSession>>;
    /// `Ok(false)` si el reproductor rechazó la orden.
    fn media_send(&self, app_id: &str, order: MediaOrder) -> io::Result<bool>;
    /// Redes Wi-Fi visibles; el SSID es texto ajeno.
    fn wifi_list(&self) -> io::Result<Vec<WifiNetwork>>;
    /// Pide conectar a la red guardada con ese nombre: `Ok` es que Windows aceptó, no que ya esté conectado.
    /// `NotFound` = no hay perfil guardado con ese nombre; `NotConnected` = no hay adaptador Wi-Fi (o está
    /// desactivado). En ambos casos no se conectó nada.
    fn wifi_connect(&self, ssid: &str) -> io::Result<()>;
    /// Si alguna radio de esa clase está encendida. `false` mezcla «apagada» y `Disabled` (apagada por el
    /// interruptor o el modo avión): no se distinguen. `NotFound` = no hay radio de esa clase;
    /// `InvalidData` = estado desconocido, y entonces no se dice ni «encendida» ni «apagada».
    fn radio_state(&self, kind: RadioKind) -> io::Result<bool>;
    /// Enciende (`on == true`) o apaga (`on == false`) las radios de esa clase. `NotFound` = no hay radio y
    /// no se cambió nada; cualquier otro `Err` puede haberse aplicado a una parte de ellas.
    fn radio_set(&self, kind: RadioKind, on: bool) -> io::Result<()>;
    /// Dispositivos Bluetooth emparejados; el nombre es texto ajeno. `NotFound` = sin radio utilizable
    /// (apagada o sin adaptador); quien llama lo distingue con [`Os::radio_state`].
    fn bt_devices(&self) -> io::Result<Vec<BtDevice>>;
    /// Hoy siempre `Unsupported` (o `InvalidInput` si el nombre no vale): Windows no conecta por nombre.
    /// Si algún día da `Ok`, significa que la orden salió, no que el dispositivo ya esté conectado.
    fn bt_connect(&self, name: &str) -> io::Result<()>;
    /// Igual que [`Os::bt_connect`], para desconectar.
    fn bt_disconnect(&self, name: &str) -> io::Result<()>;
    /// La instantánea de los procesos; el nombre es texto ajeno.
    fn processes(&self) -> io::Result<Vec<ProcessEntry>>;
    /// Abre el proceso una vez; con `to_kill`, también para terminarlo. `NotFound` si no existe y
    /// `PermissionDenied` si no se deja.
    fn process_open(&self, pid: u32, to_kill: bool) -> io::Result<Box<dyn ProcHandle>>;
    /// Las carpetas cuyos procesos no se cierran.
    fn protected(&self) -> io::Result<Protected>;
    /// El monitor principal en PNG, en memoria. `Err`: no se llegó a capturar. `Ok(Err(_))`: la
    /// pantalla se capturó, pero no se pudo hacer el PNG. `stop` se mira en cada espera.
    fn screenshot(&self, stop: &dyn Fn() -> bool) -> io::Result<io::Result<Vec<u8>>>;
    /// `claude.exe` del perfil en una consola nueva, con `cwd` de directorio de trabajo; no lo espera.
    /// `NotFound`: no está instalado. `InvalidData`: la firma de `claude.exe` ya no es `approved`, la que
    /// se vio al autorizar (#124): no se lanzó.
    fn claude_launch(&self, args: &[OsString], cwd: &Path, approved: ClaudeSig) -> io::Result<()>;
    /// La firma Authenticode de `claude.exe` ahora (#124). Lee el disco: va fuera de tokio.
    fn claude_signature(&self) -> ClaudeSig;
    /// Los `.lnk` de los menús Inicio del usuario y de todos (P2-T2, #123). El nombre de archivo es texto
    /// ajeno. `Err`: no se leyó nada.
    fn start_menu_apps(&self) -> io::Result<StartMenu>;
    /// Las ventanas de primer nivel visibles y con título (P2-T3, #123); el título es texto ajeno.
    fn visible_windows(&self) -> io::Result<Vec<WindowInfo>>;
    /// Le pide a la ventana `hwnd` que se cierre con `WM_CLOSE` (como la X) si sigue siendo del proceso
    /// `pid`; no espera ni termina nada. `Ok` es que el aviso salió, no que la app se cerrara.
    fn post_close(&self, pid: u32, hwnd: NonZeroIsize) -> io::Result<()>;
    /// La carpeta de sesiones de Claude Code de `folder` bajo `home` (`.claude\projects\<carpeta codificada>`),
    /// sin seguir enlaces ni uniones (#125, RF-07.8). `Err`: no se pudo leer.
    fn claude_sessions(&self, home: &Path, folder: &Path) -> io::Result<SessionsDir>;
}

/// Lo que hay en el lugar de la carpeta de sesiones.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionsDir {
    /// No existe: no hay sesiones.
    Missing,
    /// Es un enlace, una unión o no es una carpeta: no se lee su destino.
    Link,
    Listed(SessionList),
}

/// Las sesiones de una carpeta.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionList {
    /// Las más recientes primero, a lo sumo 10, con su cabecera leída.
    pub found: Vec<SessionFile>,
    /// Sesiones regulares vistas (no solo las de `found`).
    pub total: usize,
    /// Se cortó la lectura a las 1000 entradas: puede haber más.
    pub capped: bool,
    /// Sesiones que no se pudieron mirar.
    pub failed: usize,
}

/// Un `<uuid>.jsonl` regular.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionFile {
    pub id: String,
    /// Segundos Unix.
    pub mtime: i64,
    /// Los primeros 64 KiB; `None` si no se pudo leer.
    pub head: Option<Vec<u8>>,
}

/// Lo que se leyó de los menús Inicio.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StartMenu {
    /// Las carpetas `Programs` y `CommonPrograms`: un `.lnk` que no cuelgue de una de ellas no se abre.
    pub roots: Vec<PathBuf>,
    pub apps: Vec<StartApp>,
    /// `false` si el recorrido se cortó (un error al leer, el tope de entradas): puede faltar alguna.
    pub complete: bool,
}

/// Un acceso directo del menú Inicio.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartApp {
    /// La ruta completa del `.lnk`; el nombre de la app es su nombre sin extensión.
    pub lnk: PathBuf,
    /// El `.lnk` o alguna carpeta de su ruta es un enlace o una unión: no se abre.
    pub reparse: bool,
}

/// Un proceso abierto: se comprueba y se termina con el mismo (M6).
pub trait ProcHandle {
    /// El PID del proceso que se abrió.
    fn pid(&self) -> io::Result<u32>;
    /// La ruta de su imagen, ya normalizada (ADR-68).
    fn image(&self) -> io::Result<String>;
    /// Memoria residente en bytes.
    fn memory(&self) -> io::Result<u64>;
    /// Pide a sus ventanas que se cierren (`WM_CLOSE`) y da a cuántas avisó; no espera.
    fn request_close(&self) -> io::Result<usize>;
    /// Espera hasta `limit` a que el proceso salga; `true` si salió.
    fn wait_exit(&self, limit: Duration) -> io::Result<bool>;
    fn terminate(&self) -> io::Result<()>;
}

/// El sistema de verdad, con `dayana-win32`.
#[derive(Debug, Clone, Copy)]
pub struct RealOs;

impl Os for RealOs {
    fn power_status(&self) -> io::Result<PowerStatus> {
        power::power_status()
    }
    fn lock(&self) -> io::Result<()> {
        power::lock_workstation()
    }
    fn suspend(&self) -> io::Result<()> {
        power::suspend()
    }
    fn end_session(&self, end: SessionEnd) -> io::Result<()> {
        power::end_session(end)
    }
    fn speaker_volume(&self) -> io::Result<u8> {
        audio::speaker_volume()
    }
    fn set_speaker_volume(&self, percent: u8) -> io::Result<()> {
        audio::set_speaker_volume(percent)
    }
    fn step_speaker_volume(&self, step: VolumeStep) -> io::Result<u8> {
        audio::step_speaker_volume(step)
    }
    fn toggle_speaker_mute(&self) -> io::Result<bool> {
        audio::toggle_speaker_mute()
    }
    fn set_microphone_mute(&self, muted: bool) -> io::Result<()> {
        audio::set_microphone_mute(muted)
    }
    fn media_sessions(&self) -> io::Result<Vec<MediaSession>> {
        smtc::media_sessions()
    }
    fn media_send(&self, app_id: &str, order: MediaOrder) -> io::Result<bool> {
        smtc::media_send(app_id, order)
    }
    fn wifi_list(&self) -> io::Result<Vec<WifiNetwork>> {
        dayana_win32::wifi_list()
    }
    fn wifi_connect(&self, ssid: &str) -> io::Result<()> {
        dayana_win32::wifi_connect(ssid)
    }
    fn radio_state(&self, kind: RadioKind) -> io::Result<bool> {
        dayana_win32::radio_state(kind)
    }
    fn radio_set(&self, kind: RadioKind, on: bool) -> io::Result<()> {
        dayana_win32::radio_set(kind, on)
    }
    fn bt_devices(&self) -> io::Result<Vec<BtDevice>> {
        dayana_win32::bt_devices()
    }
    fn bt_connect(&self, name: &str) -> io::Result<()> {
        dayana_win32::bt_connect(name)
    }
    fn bt_disconnect(&self, name: &str) -> io::Result<()> {
        dayana_win32::bt_disconnect(name)
    }
    fn processes(&self) -> io::Result<Vec<ProcessEntry>> {
        dayana_win32::process::processes()
    }
    fn process_open(&self, pid: u32, to_kill: bool) -> io::Result<Box<dyn ProcHandle>> {
        let process = if to_kill {
            Process::open_to_terminate(pid)?
        } else {
            Process::open(pid)?
        };
        Ok(Box::new(process))
    }
    fn protected(&self) -> io::Result<Protected> {
        let exe = std::env::current_exe()?;
        let dir = exe
            .parent()
            .ok_or_else(|| io::Error::other("el ejecutable no tiene carpeta"))?;
        Protected::new(
            &text(dayana_win32::system_dir()?)?,
            &text(dayana_win32::known_folder(KnownFolder::ProgramFiles)?)?,
            &text(dayana_win32::known_folder(KnownFolder::ProgramData)?)?,
            &text(dayana_win32::final_path(dir)?)?,
        )
    }
    fn screenshot(&self, stop: &dyn Fn() -> bool) -> io::Result<io::Result<Vec<u8>>> {
        dayana_win32::capture::screen_png(stop)
    }
    fn claude_launch(&self, args: &[OsString], cwd: &Path, approved: ClaudeSig) -> io::Result<()> {
        dayana_win32::console::spawn_claude(args, cwd, approved)
    }
    fn claude_signature(&self) -> ClaudeSig {
        dayana_win32::console::claude_signature()
    }
    fn start_menu_apps(&self) -> io::Result<StartMenu> {
        apps::read_start_menu()
    }
    fn visible_windows(&self) -> io::Result<Vec<WindowInfo>> {
        window_list::visible_windows()
    }
    fn post_close(&self, pid: u32, hwnd: NonZeroIsize) -> io::Result<()> {
        window_list::post_close(pid, hwnd)
    }
    fn claude_sessions(&self, home: &Path, folder: &Path) -> io::Result<SessionsDir> {
        sessions::read(home, folder)
    }
}

impl ProcHandle for Process {
    fn pid(&self) -> io::Result<u32> {
        Process::pid(self)
    }
    fn image(&self) -> io::Result<String> {
        image_text(self.image_path()?, dayana_win32::final_path)
    }
    fn memory(&self) -> io::Result<u64> {
        self.working_set()
    }
    fn request_close(&self) -> io::Result<usize> {
        Process::request_close(self)
    }
    fn wait_exit(&self, limit: Duration) -> io::Result<bool> {
        Process::wait_exit(self, limit)
    }
    fn terminate(&self) -> io::Result<()> {
        Process::terminate(self)
    }
}

/// La imagen de un proceso como texto. Una UNC no se abre (conecta por SMB y filtra NTLM): va tal
/// cual, sin llamar a `final_path`, y la política la rechaza. Aparte de `image` para poder probarlo.
fn image_text(
    raw: PathBuf,
    final_path: impl FnOnce(&Path) -> io::Result<PathBuf>,
) -> io::Result<String> {
    if raw.as_os_str().as_encoded_bytes().starts_with(br"\\") {
        text(raw)
    } else {
        text(final_path(&raw)?)
    }
}

/// Una ruta que no es UTF-8 no se compara: error, nunca una conversión con pérdidas.
fn text(path: PathBuf) -> io::Result<String> {
    path.into_os_string()
        .into_string()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "la ruta no es UTF-8"))
}

/// Una orden que pudo salir antes de cancelar: el modelo no debe darla por no hecha y repetirla.
pub(super) const MAY_LAND: &str = "cancelado; la orden pudo llegar a ejecutarse";

/// «no se pudo <what>»: texto fijo para el modelo; el detalle del sistema solo va a `tracing`.
pub(super) fn failed(what: &str) -> ToolOutput {
    done(Outcome::Error, format!("no se pudo {what}"))
}

/// Una llamada de [`Os`] en `spawn_blocking`. `cancelled` es `None` para una lectura y `Some(texto)` para
/// una orden, que al cancelar pudo salir ya. Al cancelar se deja de esperar enseguida. El `Err` externo es
/// la respuesta ya hecha (cancelada o tarea rota); el interno, el error del sistema, para quien necesite
/// distinguirlo.
// shortcut: sin plazo de gracia para las órdenes (Linux espera unos segundos a ver si salió), porque con el
// reloj de tokio pausado un `spawn_blocking` en vuelo lo frena; darla si en el PC una orden cancelada suele salir.
pub(super) async fn raw<T: Send + 'static>(
    os: &Arc<dyn Os>,
    cancel: &CancellationToken,
    cancelled: Option<&'static str>,
    what: &str,
    job: impl FnOnce(&dyn Os) -> io::Result<T> + Send + 'static,
) -> Result<io::Result<T>, ToolOutput> {
    if cancel.is_cancelled() {
        return Err(done(Outcome::Cancelled, CANCELLED));
    }
    let os = Arc::clone(os);
    match blocking(move || job(&*os), cancel, Duration::ZERO).await {
        Ok(result) => Ok(result),
        Err(Halted::Cancelled) => Err(done(Outcome::Cancelled, cancelled.unwrap_or(CANCELLED))),
        Err(Halted::Failed(e)) => {
            tracing::error!("windows tools: falló la tarea de «{what}»: {e}");
            Err(failed(what))
        }
    }
}

/// [`raw`] con todo error del sistema convertido en «no se pudo …».
pub(super) async fn call<T: Send + 'static>(
    os: &Arc<dyn Os>,
    cancel: &CancellationToken,
    cancelled: Option<&'static str>,
    what: &str,
    job: impl FnOnce(&dyn Os) -> io::Result<T> + Send + 'static,
) -> Result<T, ToolOutput> {
    match raw(os, cancel, cancelled, what, job).await? {
        Ok(value) => Ok(value),
        Err(e) => {
            tracing::warn!(
                "windows tools: no se pudo {what}: {}",
                clean_field(&e.to_string())
            );
            Err(failed(what))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_unc_image_goes_as_text_without_asking_for_its_final_path() {
        let unc = PathBuf::from(r"\\srv\share\x.exe");
        let got = image_text(unc, |_| panic!("una UNC no se abre")).expect("texto");
        assert_eq!(got, r"\\srv\share\x.exe");
    }

    #[test]
    fn a_local_image_is_resolved_with_its_final_path() {
        let got = image_text(PathBuf::from(r"C:\PROGRA~1\x.exe"), |raw| {
            assert_eq!(raw, Path::new(r"C:\PROGRA~1\x.exe"));
            Ok(PathBuf::from(r"C:\Program Files\x.exe"))
        })
        .expect("texto");
        assert_eq!(got, r"C:\Program Files\x.exe");
        let err = image_text(PathBuf::from(r"C:\x.exe"), |_| {
            Err(io::Error::from(io::ErrorKind::NotFound))
        })
        .expect_err("el error de final_path sube");
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    }
}
