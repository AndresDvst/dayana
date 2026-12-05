// En pruebas, un fallo de preparación debe abortar con mensaje.
#![allow(clippy::expect_used, clippy::unwrap_used)]

//! W-12a: `open_others`, los avisos, la heurística de OneDrive y la fábrica de Meet de Windows con
//! dobles (tanda B1). Sin audio real ni red: vale en Linux y en Wine.

use std::cell::{Cell, RefCell};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dayana_common::db::Db;
use dayana_voice::vad::{SpeechDetector, VadError};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::alerts::{AlertStore, Level};
use crate::daemon::{TurnState, VoiceState};
use crate::meet::session::{MeetError, Presence};
use crate::meet::{self, MeetState};
use crate::voice::capture::Source;
use crate::voice::stt::fallback::Fallback;
use crate::voice::stt::{Heard, SttError, Transcriber};

/// Una fuente cualquiera: lo que importa es qué apertura se usó.
#[derive(Debug, PartialEq, Eq)]
enum Fake {
    App,
    System,
}

#[test]
fn a_valid_pid_opens_the_app_and_never_the_system() {
    let system_calls = Cell::new(0);
    let opened = open_others(
        Some(4242),
        |pid| {
            assert_eq!(pid, 4242, "se abre justo el PID dado");
            Ok(Fake::App)
        },
        || panic!("con la app abierta no se vuelve a mirar"),
        |_| panic!("con la app abierta no hay aviso"),
        || {
            system_calls.set(system_calls.get() + 1);
            Ok(Fake::System)
        },
    )
    .expect("abrir");
    assert_eq!(opened.scope, OthersScope::App(4242));
    assert_eq!(opened.source, Fake::App);
    assert_eq!(
        system_calls.get(),
        0,
        "con la app abierta no se toca el sistema"
    );
}

/// RF-07.13, ADR-69: antes de grabar todo el sistema se emite el aviso. El orden es lo que protege:
/// si alguien salta `notify` o lo pone después de abrir, esta prueba falla.
#[test]
fn the_whole_system_is_only_opened_after_its_notice_was_emitted() {
    for pid in [Some(4242), None, Some(0)] {
        let steps = RefCell::new(Vec::new());
        let opened = open_others(
            pid,
            |_| {
                steps.borrow_mut().push("app");
                Err(io::Error::other("build anterior a 20348"))
            },
            || Ok(()),
            |text| {
                assert_eq!(text, WHOLE_SYSTEM_TEXT);
                steps.borrow_mut().push("aviso");
            },
            || {
                steps.borrow_mut().push("sistema");
                Ok(Fake::System)
            },
        )
        .expect("abrir");
        assert_eq!(opened.scope, OthersScope::WholeSystem);
        assert_eq!(opened.source, Fake::System);
        let want: &[&str] = if pid == Some(4242) {
            &["app", "aviso", "sistema"]
        } else {
            // Sin PID o con el 0 no hay app que intentar.
            &["aviso", "sistema"]
        };
        assert_eq!(steps.into_inner(), want, "{pid:?}");
    }
}

#[test]
fn if_both_fail_the_system_error_comes_out() {
    let err = open_others::<Fake>(
        Some(4242),
        |_| Err(io::Error::other("fallo de la app")),
        || Ok(()),
        |_| {},
        || {
            Err(io::Error::new(
                io::ErrorKind::NotFound,
                "sin salida de audio",
            ))
        },
    )
    .err()
    .expect("tiene que fallar");
    assert_eq!(err.kind(), io::ErrorKind::NotFound);
    assert!(err.to_string().contains("sin salida de audio"), "{err}");
}

#[test]
fn the_notice_texts_carry_no_paths_pids_or_format_markers() {
    for text in [WHOLE_SYSTEM_TEXT, ONEDRIVE_TEXT, APP_GONE_TEXT] {
        assert!(!text.is_empty());
        assert!(!text.contains('{') && !text.contains('}'), "{text}");
        assert!(!text.contains('/') && !text.contains('\\'), "{text}");
        assert!(!text.chars().any(|c| c.is_ascii_digit()), "{text}");
    }
}

#[test]
fn onedrive_is_detected_by_the_prefix_of_a_component() {
    for (path, expected) in [
        ("/home/u/OneDrive/Documents/Reuniones", true),
        ("/home/u/OneDrive - Empresa/Documentos/Reuniones", true),
        ("/home/u/onedrive/x", true),
        ("/home/u/Documents/Reuniones", false),
        // Solo cuenta el prefijo de un componente, no una coincidencia a mitad.
        ("/home/u/MiOneDrive/Reuniones", false),
        ("/home/u/ONEDRIVE/Reuniones", true),
        ("/home/u/OneDriveBackup/x", false),
        ("Reuniones", false),
    ] {
        assert_eq!(under_onedrive(Path::new(path)), expected, "{path}");
    }
}

#[cfg(unix)]
#[test]
fn the_onedrive_marker_is_private_and_a_symlink_counts_as_existing() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir().expect("tempdir");
    let marker = tmp.path().join("onedrive-avisado");
    assert!(show_onedrive_notice(&marker, Path::new(ONEDRIVE_DIR), |_| {}).expect("ok"));
    let mode = std::fs::symlink_metadata(&marker)
        .expect("meta")
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600, "marcador privado");
    let link = tmp.path().join("marcador-enlace");
    std::os::unix::fs::symlink(&marker, &link).expect("enlace");
    assert!(!show_onedrive_notice(&link, Path::new(ONEDRIVE_DIR), |_| panic!("no")).expect("ok"));
    let dangling = tmp.path().join("no-existe");
    let bad = tmp.path().join("enlace-colgante");
    std::os::unix::fs::symlink(&dangling, &bad).expect("enlace colgante");
    assert!(!show_onedrive_notice(&bad, Path::new(ONEDRIVE_DIR), |_| panic!("no")).expect("ok"));
}

#[cfg(windows)]
#[test]
fn onedrive_is_detected_in_a_windows_path() {
    assert!(under_onedrive(Path::new(
        r"C:\Users\u\OneDrive\Documents\Reuniones"
    )));
    assert!(!under_onedrive(Path::new(
        r"C:\Users\u\Documents\Reuniones"
    )));
}

/// Una ruta que solo se mira por sus componentes: no hace falta que exista.
const ONEDRIVE_DIR: &str = "/home/u/OneDrive - Empresa/Reuniones";

#[test]
fn outside_onedrive_there_is_no_notice_and_no_marker() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let marker = tmp.path().join("onedrive-avisado");
    let dir = Path::new("/home/u/Documents/Reuniones");
    assert!(!show_onedrive_notice(&marker, dir, |_| panic!("sin aviso")).expect("ok"));
    assert!(!marker.exists());
}

/// El marcador se escribe DESPUÉS de mostrar el aviso: si no llega a mostrarse, vuelve a salir.
#[test]
fn under_onedrive_the_notice_is_shown_once_and_the_marker_comes_after() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let marker = tmp.path().join("onedrive-avisado");
    let shown = Cell::new(0);
    let first = show_onedrive_notice(&marker, Path::new(ONEDRIVE_DIR), |text| {
        assert_eq!(text, ONEDRIVE_TEXT);
        assert!(!marker.exists(), "el marcador se escribió antes de mostrar");
        shown.set(shown.get() + 1);
    })
    .expect("primera");
    assert!(first);
    assert!(marker.is_file(), "el marcador queda escrito");
    assert!(!show_onedrive_notice(&marker, Path::new(ONEDRIVE_DIR), |_| shown.set(9)).expect("2"));
    assert_eq!(shown.get(), 1);
}

#[test]
fn an_existing_marker_outside_onedrive_gives_false() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let marker = tmp.path().join("onedrive-avisado");
    std::fs::write(&marker, b"").expect("marcador");
    let dir = Path::new("/home/u/Documents/Reuniones");
    assert!(!show_onedrive_notice(&marker, dir, |_| panic!("sin aviso")).expect("ok"));
}

#[test]
fn a_marker_that_cannot_be_created_is_an_error_not_a_silent_ok() {
    let tmp = tempfile::tempdir().expect("tempdir");
    // El padre del marcador es un archivo: no se puede crear dentro.
    let not_a_dir = tmp.path().join("archivo");
    std::fs::write(&not_a_dir, b"x").expect("archivo");
    let marker = not_a_dir.join("onedrive-avisado");
    assert!(show_onedrive_notice(&marker, Path::new(ONEDRIVE_DIR), |_| {}).is_err());
}

// ---------------------------------------------------------------------------------------------
// La fábrica de Windows (W-12a, tanda B1)
// ---------------------------------------------------------------------------------------------

const OWN: u32 = 100;
const APP: u32 = 4242;

/// Una fuente muda que no da nada.
struct Silent;

impl Read for Silent {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        Err(io::ErrorKind::WouldBlock.into())
    }
}

impl Source for Silent {
    fn wait_readable(&mut self, timeout: Duration) -> io::Result<bool> {
        std::thread::sleep(timeout.min(Duration::from_millis(5)));
        Ok(false)
    }
}

struct NoVoice;

impl SpeechDetector for NoVoice {
    fn is_speech(&mut self, _: &[f32]) -> Result<bool, VadError> {
        Ok(false)
    }
    fn reset(&mut self) {}
}

struct NoStt;

impl Transcriber for NoStt {
    fn transcribe<'a>(
        &'a mut self,
        _: &'a [f32],
        _: &'a CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<Heard, SttError>> + Send + 'a>> {
        Box::pin(async { Err(SttError::Empty) })
    }
}

/// El escritorio de mentira: anota lo que se pidió, en orden, y qué había avisado entonces.
struct Desk {
    alive: Arc<AtomicBool>,
    visible: Vec<u32>,
    app_fails: bool,
    /// La app se cierra justo cuando falla su loopback.
    dies_on_open: bool,
    /// El PID del escritorio.
    shell: Option<u32>,
    shell_unknown: bool,
    dir: PathBuf,
    alerts: Arc<AlertStore>,
    opened: Mutex<Vec<String>>,
    watched: AtomicUsize,
}

impl Desk {
    fn log(&self, what: &str) {
        self.opened.lock().expect("mutex").push(what.to_owned());
    }

    fn opened(&self) -> Vec<String> {
        self.opened.lock().expect("mutex").clone()
    }

    fn said(&self, text: &str) -> usize {
        self.alerts
            .snapshot()
            .iter()
            .filter(|a| a.text == text && a.level == Level::Warn)
            .count()
    }
}

impl Desktop for Desk {
    fn watch(&self, pid: u32) -> io::Result<AliveFn> {
        assert!(pid != 0 && pid != OWN, "un PID rechazado no se abre");
        self.watched.fetch_add(1, Ordering::SeqCst);
        let alive = Arc::clone(&self.alive);
        Ok(Arc::new(move || Ok(alive.load(Ordering::SeqCst))))
    }
    fn visible_pids(&self) -> io::Result<Vec<u32>> {
        Ok(self.visible.clone())
    }
    fn is_shell(&self, pid: u32) -> io::Result<bool> {
        if self.shell_unknown {
            return Err(io::Error::other("sin escritorio"));
        }
        Ok(self.shell == Some(pid))
    }
    fn open_mic(&self) -> io::Result<Box<dyn Source>> {
        self.log("micro");
        Ok(Box::new(Silent))
    }
    fn open_app(&self, pid: u32) -> io::Result<Box<dyn Source>> {
        self.log(&format!("app {pid}"));
        if self.dies_on_open {
            self.alive.store(false, Ordering::SeqCst);
        }
        if self.app_fails {
            return Err(io::Error::other("sin loopback por proceso"));
        }
        Ok(Box::new(Silent))
    }
    fn open_system(&self) -> io::Result<Box<dyn Source>> {
        // RF-07.13: cuando se abre todo el sistema, el aviso ya salió.
        assert_eq!(self.said(WHOLE_SYSTEM_TEXT), 1, "sistema sin aviso previo");
        self.log("sistema");
        Ok(Box::new(Silent))
    }
    fn meetings_dir(&self) -> io::Result<PathBuf> {
        Ok(self.dir.clone())
    }
}

struct Rig {
    tmp: tempfile::TempDir,
    db: Db,
    alerts: Arc<AlertStore>,
    turn: watch::Sender<TurnState>,
    voice: watch::Sender<VoiceState>,
}

impl Rig {
    fn new() -> Rig {
        let tmp = tempfile::tempdir().expect("tempdir");
        let db = Db::open(&tmp.path().join("dayana.db")).expect("BD");
        Rig {
            tmp,
            db,
            alerts: AlertStore::new(),
            turn: watch::Sender::new(TurnState::Idle),
            voice: watch::Sender::new(VoiceState::Idle),
        }
    }

    fn desk(&self, app_fails: bool) -> Desk {
        Desk {
            alive: Arc::new(AtomicBool::new(true)),
            visible: vec![7, APP],
            app_fails,
            dies_on_open: false,
            shell: None,
            shell_unknown: false,
            dir: self.tmp.path().join("Reuniones"),
            alerts: Arc::clone(&self.alerts),
            opened: Mutex::new(Vec::new()),
            watched: AtomicUsize::new(0),
        }
    }

    fn factory(&self, desk: &Arc<Desk>) -> WinMeet<'_> {
        WinMeet {
            desktop: Arc::clone(desk) as Arc<dyn Desktop>,
            own_pid: OWN,
            alerts: Arc::clone(&self.alerts),
            whole_system: watch::Sender::new(false),
            onedrive_marker: self.tmp.path().join("onedrive-avisado"),
            db: &self.db,
            make_vad: Arc::new(|| Ok(Box::new(NoVoice) as Box<dyn SpeechDetector>)),
            fallback: Box::new(|| Ok(Fallback::new(None, Box::new(NoStt)))),
            turn: self.turn.subscribe(),
            voice: self.voice.subscribe(),
        }
    }
}

fn wires(app: Option<u32>) -> meet::Wires {
    meet::Wires {
        app,
        view: watch::Sender::new(meet::MeetView::default()),
        stop: CancellationToken::new(),
        shutdown: CancellationToken::new(),
    }
}

/// El PID es una frontera de confianza: ni el 0, ni el propio, ni uno sin ventana visible ahora, ni
/// ninguno si no se pidió una app.
#[test]
fn only_a_pid_with_a_visible_window_right_now_is_accepted() {
    let rig = Rig::new();
    let desk = Arc::new(rig.desk(false));
    let factory = rig.factory(&desk);
    for app in [None, Some(0), Some(OWN), Some(9999)] {
        assert!(
            matches!(factory.deps(wires(app)), Err(MeetError::BadApp)),
            "{app:?}"
        );
    }
    assert!(factory.deps(wires(Some(APP))).is_ok());
    assert_eq!(desk.opened(), Vec::<String>::new(), "deps no abre audio");
}

/// La ventana de una carpeta es de `explorer.exe`, el mismo proceso que el escritorio: su loopback
/// por árbol grabaría casi todo el sistema sin aviso (RF-07.13).
#[test]
fn the_shell_is_rejected_and_so_is_not_knowing() {
    let rig = Rig::new();
    let mut desk = rig.desk(false);
    desk.shell = Some(APP);
    let desk = Arc::new(desk);
    assert!(matches!(
        rig.factory(&desk).deps(wires(Some(APP))),
        Err(MeetError::Shell)
    ));
    let mut desk = rig.desk(false);
    desk.shell_unknown = true;
    let desk = Arc::new(desk);
    assert!(matches!(
        rig.factory(&desk).deps(wires(Some(APP))),
        Err(MeetError::BadApp)
    ));
    assert_eq!(desk.opened(), Vec::<String>::new());
}

/// La app que se cierra mientras se abre su loopback no cae a todo el sistema.
#[test]
fn an_app_that_dies_while_opening_never_falls_back_to_the_system() {
    let rig = Rig::new();
    let mut desk = rig.desk(true);
    desk.dies_on_open = true;
    let desk = Arc::new(desk);
    let factory = rig.factory(&desk);
    let mut deps = factory.deps(wires(Some(APP))).expect("deps");
    assert!((deps.launch_others)(u64::from(APP)).is_err());
    assert_eq!(desk.opened(), ["app 4242"]);
    assert_eq!(desk.said(WHOLE_SYSTEM_TEXT), 0);
    assert!(!*factory.whole_system.borrow());
}

#[test]
fn the_factory_announces_onedrive_once_across_meetings() {
    let rig = Rig::new();
    let mut desk = rig.desk(false);
    desk.dir = rig.tmp.path().join("OneDrive").join("Reuniones");
    let desk = Arc::new(desk);
    let factory = rig.factory(&desk);
    factory.deps(wires(Some(APP))).expect("primera");
    factory.deps(wires(Some(APP))).expect("segunda");
    assert_eq!(desk.said(ONEDRIVE_TEXT), 1);
    assert!(factory.onedrive_marker.is_file());
}

#[test]
fn the_app_loopback_is_used_without_any_notice() {
    let rig = Rig::new();
    let desk = Arc::new(rig.desk(false));
    let factory = rig.factory(&desk);
    let mut deps = factory.deps(wires(Some(APP))).expect("deps");
    (deps.launch_others)(u64::from(APP)).expect("loopback");
    assert_eq!(desk.opened(), ["app 4242"]);
    assert_eq!(desk.said(WHOLE_SYSTEM_TEXT), 0);
    assert!(!*factory.whole_system.borrow());
}

#[test]
fn falling_back_to_the_whole_system_warns_the_alerts_and_the_island_first() {
    let rig = Rig::new();
    let desk = Arc::new(rig.desk(true));
    let factory = rig.factory(&desk);
    let mut deps = factory.deps(wires(Some(APP))).expect("deps");
    // `Desk::open_system` comprueba que el aviso ya estaba.
    (deps.launch_others)(u64::from(APP)).expect("sistema");
    assert_eq!(desk.opened(), ["app 4242", "sistema"]);
    assert!(*factory.whole_system.borrow(), "la isla lo sabe");
    // Otra reunión empieza sin el aviso de la anterior.
    factory.deps(wires(Some(APP))).expect("otra");
    assert!(!*factory.whole_system.borrow());
}

/// La app muerta no cae a todo el sistema: ni se abre nada, y se avisa una sola vez.
#[tokio::test]
async fn a_dead_app_opens_nothing_and_is_announced_once() {
    let rig = Rig::new();
    let desk = Arc::new(rig.desk(true));
    let factory = rig.factory(&desk);
    let mut deps = factory.deps(wires(Some(APP))).expect("deps");
    let cancel = CancellationToken::new();
    assert_eq!(
        deps.presence.find(&cancel).await.expect("viva"),
        Some(u64::from(APP))
    );
    desk.alive.store(false, Ordering::SeqCst);
    assert!((deps.launch_others)(u64::from(APP)).is_err());
    assert_eq!(desk.opened(), Vec::<String>::new());
    assert_eq!(desk.said(WHOLE_SYSTEM_TEXT), 0);
    for _ in 0..3 {
        assert_eq!(deps.presence.find(&cancel).await.expect("muerta"), None);
    }
    assert_eq!(desk.said(APP_GONE_TEXT), 1);
}

/// Una reunión entera con la fábrica de Windows y la rama común: arranca con el PID elegido, crea el
/// `.md`, se para y deja la nota.
#[tokio::test]
async fn a_meeting_runs_from_the_chosen_pid_to_the_note() {
    let rig = Rig::new();
    let desk = Arc::new(rig.desk(false));
    let factory = rig.factory(&desk);
    let (link, branch) = meet::link();
    let mut view = link.view();
    let (busy, _busy) = watch::channel(false);
    let shutdown = CancellationToken::new();
    let run = meet::run_branch(
        branch,
        |wires| factory.deps(wires),
        &rig.alerts,
        busy,
        shutdown.clone(),
    );
    let script = async {
        assert_eq!(link.start_app(0).await, Err(meet::BAD_APP));
        link.start_app(APP).await.expect("arranca");
        view.wait_for(|v| v.state == MeetState::Recording)
            .await
            .expect("grabando");
        assert_eq!(link.stop().await, Ok(true));
        view.wait_for(|v| v.state == MeetState::Off)
            .await
            .expect("fin");
        shutdown.cancel();
    };
    tokio::time::timeout(Duration::from_secs(30), async { tokio::join!(run, script) })
        .await
        .expect("a tiempo");
    assert_eq!(desk.opened(), ["micro", "app 4242"]);
    let files: Vec<_> = std::fs::read_dir(&desk.dir)
        .expect("carpeta")
        .map(|e| e.expect("entrada").path())
        .collect();
    assert_eq!(files.len(), 1, "{files:?}");
    let md = std::fs::read_to_string(&files[0]).expect("md");
    assert!(md.starts_with("# Reunión "), "{md}");
    assert!(
        rig.alerts
            .snapshot()
            .iter()
            .any(|a| a.text.starts_with("Reunión guardada en Notas")),
        "{:?}",
        rig.alerts.snapshot()
    );
}
