//! Meet en Windows (W-12a; RF-07.13, RF-06.5, ADR-69): la app elegida por su PID, qué se captura para
//! «Otros» (la app o todo el sistema), el aviso de que se graba todo el sonido, el aviso de OneDrive y
//! la fábrica de cada reunión sobre la sesión común de [`crate::meet`]. El escritorio real llega
//! inyectado ([`Desktop`]), así que todo se prueba también en Linux.

use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use dayana_common::db::Db;
use dayana_common::fsutil::{FileAccess, write_atomic};
use dayana_voice::vad::SpeechDetector;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::alerts::{AlertStore, Level};
use crate::daemon::{TurnState, VoiceState};
use crate::meet::Wires;
use crate::meet::queue::MeetQueue;
use crate::meet::session::{MeetError, Presence, SessionDeps};
use crate::voice::capture::Source;
use crate::voice::stt::fallback::Fallback;

/// Qué se captura para el canal «Otros».
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OthersScope {
    /// Solo el audio de esta app (por PID).
    App(u32),
    /// Todo el sonido del equipo.
    WholeSystem,
}

/// La fuente abierta para «Otros» y lo que realmente abarca.
pub struct OpenedOthers<S> {
    pub source: S,
    pub scope: OthersScope,
}

/// Texto para la isla y la voz cuando se graba todo el sistema.
pub const WHOLE_SYSTEM_TEXT: &str = "No grabo solo la reunión: grabo todo el sonido del equipo";
/// Texto de la primera reunión guardada bajo OneDrive.
pub const ONEDRIVE_TEXT: &str =
    "Tus reuniones se guardan en una carpeta de OneDrive: se suben a la nube";
/// La app de la reunión se cerró en marcha: la sesión termina tras `NO_EDGE_AFTER`.
pub const APP_GONE_TEXT: &str =
    "La app de la reunión se ha cerrado: termino la transcripción en un minuto";

/// Con `Some(pid)` intenta `open_app`; `Some(0)` es un error (`InvalidInput`), nunca cae al sistema. Si
/// `open_app` falla, y `may_fall_back` aún lo permite, o no hay PID (`None`), `notify` con
/// [`WHOLE_SYSTEM_TEXT`] y solo DESPUÉS `open_system`: nunca se graba todo el sistema sin avisar
/// (RF-07.13). El error de `open_app` no se traga: se registra, sin el PID ni títulos.
pub fn open_others<S>(
    pid: Option<u32>,
    open_app: impl FnOnce(u32) -> io::Result<S>,
    may_fall_back: impl FnOnce() -> io::Result<()>,
    notify: impl FnOnce(&'static str),
    open_system: impl FnOnce() -> io::Result<S>,
) -> io::Result<OpenedOthers<S>> {
    // Fallo cerrado (RF-05): el 0 no es «sin app», es un PID inválido; nunca cae a todo el sistema.
    // El número no va al mensaje: lo manda otro proceso.
    if pid == Some(0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "el PID de la app de la reunión no es válido",
        ));
    }
    if let Some(pid) = pid {
        match open_app(pid) {
            Ok(source) => {
                return Ok(OpenedOthers {
                    source,
                    scope: OthersScope::App(pid),
                });
            }
            Err(e) => {
                tracing::warn!("Meet: no se pudo capturar solo la app: {e}");
                may_fall_back()?;
            }
        }
    }
    notify(WHOLE_SYSTEM_TEXT);
    Ok(OpenedOthers {
        source: open_system()?,
        scope: OthersScope::WholeSystem,
    })
}

/// Verdadero si algún componente de la ruta empieza por «OneDrive», sin distinguir mayúsculas
/// (`OneDrive`, `OneDrive - Empresa`…).
// shortcut: heurística por nombre de carpeta; no mira el registro de OneDrive, mejorarlo si da falsos negativos.
#[must_use]
pub fn under_onedrive(dir: &Path) -> bool {
    dir.components().any(|c| match c {
        Component::Normal(name) => onedrive_folder_name(&name.to_string_lossy()),
        _ => false,
    })
}

/// Un componente de ruta que es la carpeta de OneDrive (`OneDrive`, `OneDrive - Empresa`…), no
/// `MiOneDrive` ni `OneDriveBackup`.
fn onedrive_folder_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower == "onedrive" || lower.starts_with("onedrive ") || lower.starts_with("onedrive-")
}

/// La primera vez que `dir` está bajo OneDrive, `show` con [`ONEDRIVE_TEXT`] y DESPUÉS el `marker`
/// privado: sin aviso mostrado no hay marcador. `Ok(true)` si se mostró y quedó anotado; `Err` si no
/// se pudo mirar o escribir el marcador (el aviso volverá a salir; quien llama lo registra).
// shortcut: «mostrado» es entregado a `show` (el `AlertStore`), no el toast visto; confirmar el toast
// si en la G3 alguien se queda sin verlo.
pub fn show_onedrive_notice(
    marker: &Path,
    dir: &Path,
    show: impl FnOnce(&'static str),
) -> io::Result<bool> {
    if !under_onedrive(dir) {
        return Ok(false);
    }
    // `symlink_metadata`: un enlace colgante también cuenta como marcador.
    match marker.symlink_metadata() {
        Ok(_) => return Ok(false),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        // Sin saber si ya se avisó, se avisa: mejor dos veces que ninguna.
        Err(e) => {
            show(ONEDRIVE_TEXT);
            return Err(e);
        }
    }
    show(ONEDRIVE_TEXT);
    write_atomic(marker, b"", FileAccess::Private, |_| Ok(()))?;
    Ok(true)
}

/// ¿Sigue vivo el proceso vigilado?
pub type AliveFn = Arc<dyn Fn() -> io::Result<bool> + Send + Sync>;
/// Un VAD nuevo para cada canal.
pub type MakeVad = Arc<dyn Fn() -> io::Result<Box<dyn SpeechDetector>> + Send + Sync>;

/// Lo que Meet pide a Windows; en las pruebas, un doble.
pub trait Desktop: Send + Sync {
    /// Vigila `pid` con su proceso abierto: mientras viva el [`AliveFn`], ese PID no se reutiliza.
    fn watch(&self, pid: u32) -> io::Result<AliveFn>;
    /// ¿Es `pid` el proceso del escritorio o un `explorer.exe`? Sin poder saberlo, error.
    fn is_shell(&self, pid: u32) -> io::Result<bool>;
    /// Los PID con una ventana visible, leídos ahora.
    fn visible_pids(&self) -> io::Result<Vec<u32>>;
    /// El id del dispositivo de salida por defecto, leído ahora (D2-T9, #101): con todo el sistema,
    /// si cambia, «Otros» sigue en la salida vieja y hay que reabrirlo.
    fn default_output_id(&self) -> io::Result<String>;
    fn open_mic(&self) -> io::Result<Box<dyn Source>>;
    /// El loopback del proceso y sus hijos.
    fn open_app(&self, pid: u32) -> io::Result<Box<dyn Source>>;
    /// El loopback de todo el sistema.
    fn open_system(&self) -> io::Result<Box<dyn Source>>;
    /// `Documentos\Reuniones`.
    fn meetings_dir(&self) -> io::Result<PathBuf>;
}

/// La app de la reunión como [`Presence`]: está mientras su proceso viva.
pub struct AppPresence {
    pid: u32,
    alive: AliveFn,
    alerts: Arc<AlertStore>,
    /// Se la vio viva y aún no se avisó de que se cerró.
    seen: bool,
    desktop: Arc<dyn Desktop>,
    /// `true` mientras «Otros» graba todo el sistema (el loopback por app no depende de la salida).
    whole_system: watch::Receiver<bool>,
    /// La última salida por defecto leída con todo el sistema.
    output: Option<String>,
    /// Sube cuando la salida cambia: es el identificador que ve la sesión y la hace relanzar «Otros».
    generation: u32,
}

impl AppPresence {
    /// Con todo el sistema, anota si la salida por defecto cambió. Si no se puede leer, no relanza
    /// en falso: se conserva la última conocida y se registra.
    fn track_output(&mut self) {
        if !*self.whole_system.borrow() {
            self.output = None;
            return;
        }
        match self.desktop.default_output_id() {
            Ok(id) => {
                if self.output.as_ref().is_some_and(|last| *last != id) {
                    self.generation = self.generation.wrapping_add(1);
                }
                self.output = Some(id);
            }
            Err(e) => tracing::warn!("meet: no se pudo leer la salida de audio por defecto: {e}"),
        }
    }
}

/// El serial que ve la sesión (trait `Presence`): generación en los 32 bits altos y PID en los bajos.
impl Presence for AppPresence {
    async fn find(&mut self, _cancel: &CancellationToken) -> Result<Option<u64>, String> {
        let alive = (self.alive)()
            .map_err(|e| format!("no se pudo comprobar la app de la reunión: {e}"))?;
        if alive {
            self.seen = true;
            self.track_output();
            return Ok(Some(
                (u64::from(self.generation) << 32) | u64::from(self.pid),
            ));
        }
        if std::mem::take(&mut self.seen) {
            self.alerts.push(Level::Warn, APP_GONE_TEXT);
        }
        Ok(None)
    }
}

/// Lo que comparten todas las reuniones del demonio de Windows.
pub struct WinMeet<'a> {
    pub desktop: Arc<dyn Desktop>,
    /// El PID del demonio: nunca se graba a sí mismo como «la reunión».
    pub own_pid: u32,
    pub alerts: Arc<AlertStore>,
    /// `true` desde que la reunión en curso graba todo el sistema: la isla lo enseña.
    pub whole_system: watch::Sender<bool>,
    /// La marca de que el aviso de OneDrive ya se mostró.
    pub onedrive_marker: PathBuf,
    pub db: &'a Db,
    pub make_vad: MakeVad,
    /// El `Fallback` de una reunión, con la ranura local de la voz (ADR-37); `Missing` sin piezas.
    pub fallback: Box<dyn Fn() -> Result<Fallback, MeetError> + 'a>,
    pub turn: watch::Receiver<TurnState>,
    pub voice: watch::Receiver<VoiceState>,
}

impl<'a> WinMeet<'a> {
    /// Lo de UNA reunión. El PID llega de la tubería: se rechazan el 0 y el propio, se abre su proceso
    /// (así no se reutiliza), no puede ser el escritorio ni el Explorador y después tiene que tener una
    /// ventana visible en una lista recién leída.
    /// El audio se abre en `Session::start`.
    pub fn deps(&self, wires: Wires) -> Result<SessionDeps<'a, AppPresence>, MeetError> {
        self.whole_system.send_replace(false);
        let pid = wires
            .app
            .filter(|pid| *pid != 0 && *pid != self.own_pid)
            .ok_or(MeetError::BadApp)?;
        let alive = self.desktop.watch(pid).map_err(|e| {
            tracing::warn!("meet: no se pudo abrir el proceso de la app pedida: {e}");
            MeetError::BadApp
        })?;
        match self.desktop.is_shell(pid) {
            Ok(false) => {}
            Ok(true) => return Err(MeetError::Shell),
            // Fallo cerrado: sin saberlo no se graba.
            Err(e) => {
                tracing::warn!("meet: no se pudo saber si la app pedida es el escritorio: {e}");
                return Err(MeetError::BadApp);
            }
        }
        let visible = self
            .desktop
            .visible_pids()
            .map_err(|e| MeetError::Dump(format!("no se pudieron listar las ventanas: {e}")))?;
        if !visible.contains(&pid) {
            return Err(MeetError::BadApp);
        }
        let fallback = (self.fallback)()?;
        let dir = self.desktop.meetings_dir().map_err(MeetError::Create)?;
        let shown = show_onedrive_notice(&self.onedrive_marker, &dir, |text| {
            self.alerts.push(Level::Warn, text);
        });
        if let Err(e) = shown {
            tracing::warn!("meet: no se pudo anotar el aviso de OneDrive; volverá a salir: {e}");
        }
        let presence = AppPresence {
            pid,
            alive: Arc::clone(&alive),
            alerts: Arc::clone(&self.alerts),
            seen: false,
            desktop: Arc::clone(&self.desktop),
            whole_system: self.whole_system.subscribe(),
            output: None,
            generation: 0,
        };
        let mic = Arc::clone(&self.desktop);
        let desktop = Arc::clone(&self.desktop);
        let alerts = Arc::clone(&self.alerts);
        let whole_system = self.whole_system.clone();
        let make_vad = Arc::clone(&self.make_vad);
        Ok(SessionDeps {
            presence,
            launch_me: Box::new(move || mic.open_mic()),
            // El identificador es el de `presence`; `launch_others` solo usa el `pid` de arriba.
            launch_others: Box::new(move |_| {
                // Antes de abrir y antes de caer a «todo el sistema»: una app cerrada no cae.
                let still_there = || match alive()? {
                    true => Ok(()),
                    false => Err(io::Error::new(
                        io::ErrorKind::NotFound,
                        "la app de la reunión se ha cerrado",
                    )),
                };
                still_there()?;
                let opened = open_others(
                    Some(pid),
                    |pid| desktop.open_app(pid),
                    still_there,
                    |text| {
                        alerts.push(Level::Warn, text);
                        whole_system.send_replace(true);
                    },
                    || desktop.open_system(),
                )?;
                if let OthersScope::App(_) = opened.scope {
                    whole_system.send_replace(false);
                }
                Ok(opened.source)
            }),
            make_vad: Box::new(move || make_vad()),
            fallback,
            queue: MeetQueue::new(),
            turn: self.turn.clone(),
            voice: self.voice.clone(),
            db: self.db,
            dir,
            view: wires.view,
            stop: wires.stop,
            shutdown: wires.shutdown,
            wrap_file: None,
        })
    }
}

#[cfg(test)]
#[path = "meet_win_tests.rs"]
mod tests;
