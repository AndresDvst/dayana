//! Demonio de Windows (W-04c y W-05). `dayana --text` lee líneas de la consola y contesta por ella; lo
//! crítico se deniega siempre, porque no hay canal de aprobación. `dayana --pipe` atiende la tubería con
//! nombre (ADR-65), con aprobaciones de verdad, la bandeja (W-08b), la voz (W-09c) y Meet (W-12a).
//! `dayana --record-wake` (#119) solo graba las referencias de «Dayana» y sale.
//! Todo lo de D-95, DLL, token y DPAPI falla cerrado: si no se puede comprobar, no
//! arranca y sale con `START_FAILED`.

use std::convert::Infallible;
use std::ffi::OsString;
use std::future::pending;
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::process::ExitCode;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dayana::agent::{Conversation, ToolCtx};
use dayana::alerts::{AlertStore, announcing_store_if};
use dayana::daemon::{
    self, DaemonMode, Loaded, QUEUE_CAP, Request, SHUTDOWN_GRACE, StartError, State, TurnSlot,
    TurnState, VoiceLink, VoiceState, combined,
};
use dayana::exec::{Executor, RealRunner};
use dayana::island::{self, IslandCommand};
use dayana::logging::{self, RedactedStderr};
use dayana::meet::{self, MeetBranch};
use dayana::meet_win::WinMeet;
use dayana::pipe_server::os::{
    IslandSpawner, Shared, ShellOpSpawner, SudoUiSpawner, WindowLauncher,
    serve_pipe as serve_connections,
};
use dayana::pipe_server::{
    MAX_CONNECTIONS, MeetControl, NonceTable, ReloadControl, ReloadRequest, SudoNonceSpawner,
    UiPrefs, UiSource,
};
use dayana::platform::windows::elevator::RealElevator;
use dayana::platform::windows::path_resolver::RealResolver;
use dayana::platform::windows::tools::RealOs;
use dayana::policy::approval::Approvals;
use dayana::policy::caller::SudoSlot;
use dayana::policy::windows::paths::KnownFolders;
use dayana::policy::windows::wiring::{self, WinPolicy};
use dayana::voice::{self, record_wake};
use dayana_common::config::App;
use dayana_common::db::Db;
use dayana_common::paths::Paths;
use dayana_win32::{KnownFolder, check_not_writable_by_others, create_private_dir, known_folder};
use tokio::net::windows::named_pipe::NamedPipeServer;
use tokio::sync::{Notify, Semaphore, mpsc, watch};
use tokio_util::sync::CancellationToken;

#[path = "main_windows_meet.rs"]
mod meet_ui;
#[path = "main_windows_tray.rs"]
mod tray_ui;
#[path = "main_windows_voice.rs"]
mod voice_ui;

const MODES_ONLY: &str = "En Windows, por ahora, el demonio solo funciona en modo texto o con la tubería: `dayana --text` o `dayana --pipe` (y `dayana --record-wake [1-8]` graba las referencias de «Dayana»).";

/// Un fallo anterior al registro: solo stderr, sin identificadores internos. Si `log` es `Some` y no
/// tiene stderr (subsistema GUI sin consola), el aviso también queda en ese archivo (ADR-77).
fn fail(e: &dyn std::fmt::Display, log: Option<&Path>) -> ExitCode {
    let msg = format!("dayana: {e}\n");
    eprint!("{msg}");
    // Nota: si stderr no tiene manejador, `eprintln!` no llega a ningún sitio.
    if let Some(path) = log
        && !daemon::stderr_is_usable()
        && let Err(write) = logging::append_file(path, msg.as_bytes())
    {
        // Nada más que hacer: no hay canal donde avisar de esto.
        eprintln!("dayana: no se pudo escribir el aviso en el registro: {write}");
    }
    ExitCode::from(daemon::START_FAILED)
}

/// El registro de los fallos anteriores a `init_logging` (ADR-77): la carpeta privada de datos, si ya
/// existe y es segura. Sin ella no hay dónde escribir, y entonces el fallo no deja rastro.
// shortcut: si la carpeta no existe o no es segura, el fallo no deja rastro (nada que escribir todavía).
fn early_log() -> Option<PathBuf> {
    let local = known_folder(KnownFolder::LocalAppData).ok()?;
    let dir = local.join("Dayana");
    // Solo una carpeta ya creada: crear aquí sería un efecto antes de las comprobaciones (C8).
    if !dir.is_dir() {
        return None;
    }
    check_not_writable_by_others(&dir).ok()?;
    Some(dir.join("dayana.log"))
}

pub(crate) fn main() -> ExitCode {
    // La consola padre ya se enganchó en `main.rs` (ADR-77) antes de llegar aquí.
    // Lo primero (M3, R-141): ninguna DLL se carga de fuera de System32 y de la carpeta del exe.
    if let Err(e) = dayana_win32::harden_dll_search() {
        return fail(
            &format!("no se pudo endurecer la búsqueda de DLL: {e}"),
            early_log().as_deref(),
        );
    }
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let parsed = daemon::parse_daemon_args(&args);
    // Antes de tocar ninguna carpeta (C8).
    if let Err(e) = daemon::refuse_elevated(dayana_win32::is_elevated()) {
        return match parsed {
            Ok(DaemonMode::RecordWake { .. }) => {
                fail(&format!("{e} {}", record_wake::ELEVATED), None)
            }
            _ => fail(&e, None),
        };
    }
    let mode = match parsed {
        // Sin configuración, registro ni hijos: solo graba y sale (#119).
        Ok(DaemonMode::RecordWake { takes }) => return run_record_wake(takes),
        Ok(mode @ (DaemonMode::Text | DaemonMode::Pipe { .. })) => mode,
        _ => {
            eprintln!("{MODES_ONLY}");
            return ExitCode::from(daemon::START_FAILED);
        }
    };
    // W-07b T3: antes de crear hilos (el de tokio nace después) y antes de lanzar nada, el proceso y el
    // escritorio se protegen de los hijos de `run_command`. Falla cerrado: sin eso no hay barrera.
    if let Err(e) = daemon::protect_process(
        dayana_win32::protect_own_process,
        dayana_win32::protect_interactive_desktop,
    ) {
        return fail(&e, early_log().as_deref());
    }
    let (paths, exe, loaded) = match prepare() {
        Ok(ready) => ready,
        // Aún no hay registro; el `Display` de `StartError` nunca lleva claves.
        Err(e) => return fail(&e, early_log().as_deref()),
    };
    // Ya hay carpeta privada: sin consola, el registro de archivo guarda lo que pase de aquí (ADR-77).
    let log = paths.data_dir.join("dayana.log");
    // Después de cargar los secretos: el filtro necesita conocer las claves (ninguna si fallaron).
    let keys: Vec<String> = loaded
        .secrets()
        .keys()
        .map(|k| k.expose().to_owned())
        .collect();
    if let Err(e) = daemon::init_logging(keys.clone(), Some(log.clone())) {
        return fail(&format!("no se pudo iniciar el registro: {e}"), Some(&log));
    }
    // Con el registro ya puesto y antes de la primera sesión: las rutas reales para el prompt (#130).
    dayana::agent::turn::install_windows_note(&paths.home);
    // El gancho por defecto escribe en stderr sin filtro; así el pánico pasa por el registro.
    std::panic::set_hook(Box::new(|info| tracing::error!(panico = %info, "pánico")));
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            tracing::error!(error = %e, "no se pudo iniciar tokio");
            return ExitCode::from(daemon::START_FAILED);
        }
    };
    let served = runtime.block_on(serve(&paths, &loaded, &exe, keys, &mode));
    // El hilo que lee la consola puede seguir esperando una línea; soltar el runtime esperaría sin
    // plazo a que se escriba una.
    runtime.shutdown_background();
    match served {
        Ok(Exit::Quit) => ExitCode::SUCCESS,
        // Después de soltar el runtime: con él vivo, las tareas de conexión aún retienen la tubería y
        // el demonio nuevo recibiría el error 5.
        Ok(Exit::Reload { muted }) => relaunch(&exe, muted),
        Err(e) => {
            tracing::error!(error = %e, "Dayana termina con error");
            ExitCode::from(e.exit_code())
        }
    }
}

/// `dayana --record-wake [N]` (#119): las referencias de «Dayana», por el micrófono que usará la voz.
fn run_record_wake(takes: usize) -> ExitCode {
    let done = crate::setup_env()
        .map_err(|e| e.to_string())
        .and_then(|(paths, _)| {
            let mut launchers = voice::start::launcher();
            record_wake::record_wake(
                &paths.models_dir,
                takes,
                &mut launchers(),
                &mut std::io::stdout(),
            )
        });
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => fail(&e, None),
    }
}

/// Lo que se comprueba antes de que exista el registro, en este orden (C5): carpetas conocidas,
/// carpetas privadas, D-95 y la carga de los archivos.
fn prepare() -> Result<(Paths, PathBuf, Loaded), StartError> {
    let folder = |f| {
        known_folder(f).map_err(|source| StartError::Dir {
            path: PathBuf::from(format!("{f:?}")),
            source,
        })
    };
    let (profile, roaming, local) = (
        folder(KnownFolder::Profile)?,
        folder(KnownFolder::RoamingAppData)?,
        folder(KnownFolder::LocalAppData)?,
    );
    let paths = Paths::resolve_windows(&profile, &roaming, &local);
    install_policy(&folder, &paths, [&profile, &roaming, &local])?;
    for dir in [&paths.data_dir, &paths.config_dir] {
        create_private_dir(dir).map_err(|source| StartError::Dir {
            path: dir.clone(),
            source,
        })?;
    }
    let exe = std::env::current_exe().map_err(StartError::Exe)?;
    let exe_dir = exe
        .parent()
        .ok_or_else(|| StartError::Exe(std::io::Error::other("el ejecutable no tiene carpeta")))?;
    daemon::check_startup_acls(exe_dir, &paths, check_not_writable_by_others)?;
    // Arranque degradado (ADR-36): una configuración rota no impide servir.
    let loaded = daemon::load_degraded(&paths);
    Ok((paths, exe, loaded))
}

/// La política de `run_command` (W-07b T3): las mismas carpetas conocidas que `Paths`, más `ProgramData`,
/// `ProgramFiles` y `System32`. Un fallo impide arrancar: sin política, `run_command` niega todo.
fn install_policy(
    folder: &impl Fn(KnownFolder) -> Result<PathBuf, StartError>,
    paths: &Paths,
    [profile, roaming, local]: [&Path; 3],
) -> Result<(), StartError> {
    let text = |p: &Path| p.to_string_lossy().into_owned();
    let invalid = |source| StartError::Dir {
        path: PathBuf::from("carpetas conocidas"),
        source,
    };
    let system = dayana_win32::system_dir().map_err(invalid)?;
    let kf = KnownFolders::new(
        &text(profile),
        &text(roaming),
        &text(local),
        &text(&folder(KnownFolder::ProgramData)?),
        &text(&folder(KnownFolder::ProgramFiles)?),
        &text(&system),
    )
    .map_err(invalid)?
    // Con OneDrive, Documentos no cuelga del perfil: ahí viven los módulos y perfiles de PowerShell.
    .with_documents(&text(&folder(KnownFolder::Documents)?))
    .map_err(invalid)?;
    let policy = WinPolicy::new(kf, paths.clone(), Box::new(RealResolver));
    wiring::install(policy).map_err(|_| StartError::Stopped("la política ya estaba instalada"))
}

async fn serve(
    paths: &Paths,
    loaded: &Loaded,
    exe: &Path,
    keys: Vec<String>,
    mode: &DaemonMode,
) -> Result<Exit, StartError> {
    let db = Db::open(&paths.db_file)?;
    let ui_exe = ui_exe_path(exe)?;
    // Antes del trabajador: si la tubería no se puede crear, no arranca nada más.
    let pipe = match mode {
        // shortcut: --text no limpia Dayana-tmp porque no tiene candado de instancia única; si algún día lo tiene, limpiar ahí también.
        DaemonMode::Pipe { .. } => Some(daemon::open_then_clear(
            || open_pipe(ui_exe.clone()),
            || clear_leftovers(paths.tmp_dir.as_deref()),
        )?),
        _ => None,
    };
    let router = loaded.router();
    // Stderr con las claves ocultas, también para lo que no es del registro.
    let (mut out, mut err) = (std::io::stdout(), RedactedStderr::new(keys));
    let console = |e: std::io::Error| {
        tracing::error!(error = %e, "falló la entrada o la salida de la consola");
        StartError::Stopped("falló la consola")
    };
    // Quien usa `--text` debe saber por qué no hay proveedores o apps (arranque degradado, ADR-36).
    // En `--pipe` no hay consola: el aviso se registra para que no se pierda.
    if matches!(mode, DaemonMode::Pipe { .. }) {
        daemon::log_startup_warnings(loaded.warnings());
    } else {
        for warning in loaded.warnings() {
            daemon::write_console(&mut err, &format!("Aviso al arrancar: {warning}"))
                .map_err(console)?;
        }
    }
    // El modo texto no tiene a quién preguntar: lo crítico se deniega. La tubería sí.
    let approvals = match mode {
        DaemonMode::Pipe { .. } => Approvals::from_clock(),
        _ => Approvals::rejecting(),
    };
    // La tabla de nonces es de la tubería; la ventana `--sudo` (en `--text` nunca se pide) la usa también.
    let nonces = Arc::new(Mutex::new(NonceTable::new(
        dayana_win32::random_bytes::<32>,
    )));
    let sudo = SudoSlot::new(Arc::clone(&approvals)).with_spawner(Arc::new(SudoNonceSpawner::new(
        SudoUiSpawner::new(ui_exe.clone()),
        Arc::clone(&nonces),
    )));
    let pipe_mode = matches!(mode, DaemonMode::Pipe { .. });
    // La voz es solo del demonio (`--pipe`): sin ella los avisos se ven y no se dicen.
    let (alerts, announce) = announcing_store_if(pipe_mode && loaded.alerts().speak, |_| {});
    // El mismo enlace para la voz, la isla, la ventana y la bandeja.
    let voice_link = voice_link_for(mode);
    let executor = Executor::new(RealRunner)
        .with_os(Arc::new(RealOs))
        .with_alerts(Arc::clone(&alerts))
        .with_elevator(Arc::new(RealElevator))
        .with_shell_op(Arc::new(ShellOpSpawner::new(ui_exe)));
    let state = watch::Sender::new(TurnState::Idle);
    let slot = Arc::new(TurnSlot::default());
    let shutdown = CancellationToken::new();
    tokio::spawn(tray_ui::run_toasts(
        Arc::clone(&alerts),
        Arc::clone(&voice_link),
        shutdown.clone(),
    ));
    let (tx, rx) = mpsc::channel::<Request>(QUEUE_CAP);
    // Solo en `--pipe`: en `--text`, otro emisor dejaría al trabajador esperando tras el EOF.
    let voice_queue = pipe_mode.then(|| tx.clone());
    let tools = ToolCtx {
        executor: &executor,
        approvals: &approvals,
        sudo: &sudo,
        daemon_exe: exe,
        home: &paths.home,
        config_dir: &paths.config_dir,
        data_dir: &paths.data_dir,
        // Solo lo usa código de Linux (la política de procesos por uid); aquí no significa nada.
        uid: 0,
        daemon_pid: std::process::id(),
        state: &state,
        apps_off: loaded.apps_off(),
    };
    // Sin nadie que lea las emociones: `send_mood` las descarta con un aviso de DEBUG.
    let (mood, _) = mpsc::channel(daemon::MOOD_CAP);
    // Meet (W-12a): `StartMeet` / `StopMeet` llegan por la tubería. La ranura del Whisper local es
    // una para la voz y para Meet (ADR-37); `meet_busy` calla los avisos hablados (P-28).
    let local_whisper = Arc::new(Semaphore::new(1));
    let (meet_busy, meet_on) = watch::channel(false);
    let (meet_link, meet_cmds) = meet::link();
    let whole_system = watch::Sender::new(false);
    let meet_control = MeetControl {
        link: meet_link,
        whole_system: whole_system.subscribe(),
        off: loaded.apps_off().is_off(App::Meet),
    };
    let meet_factory = meet_ui::factory(
        meet_ui::MeetSetup {
            paths,
            config: loaded.voice(),
            secrets: loaded.secrets(),
            exe,
            db: &db,
            alerts: Arc::clone(&alerts),
            local_slot: Arc::clone(&local_whisper),
            turn: state.subscribe(),
            voice: voice_link.state(),
        },
        whole_system,
    );
    let voice_setup = voice_queue.map(|queue| voice_ui::VoiceSetup {
        paths,
        config: loaded.voice(),
        secrets: loaded.secrets(),
        exe,
        link: Arc::clone(&voice_link),
        approvals: Arc::clone(&approvals),
        queue,
        slot: Arc::clone(&slot),
        shutdown: shutdown.clone(),
        announce,
        // El mismo `Pauser` que usan las órdenes `media_*`: una orden del usuario olvida la pausa.
        media: executor.media_pauser(),
        mood: mood.clone(),
        meet: meet_on,
        local_whisper,
    });
    // Fuera del `select!`, como `worker`: el cierre la sigue moviendo hasta que la voz para.
    let voice_stopped = CancellationToken::new();
    let mut voice_branch = pin!(run_voice(voice_setup, &alerts, voice_stopped.clone()));
    let meet_stopped = CancellationToken::new();
    // Solo `--pipe` tiene quien pida una reunión.
    let mut meet_branch = pin!(run_meet(
        pipe_mode.then_some((meet_cmds, meet_factory)),
        &alerts,
        meet_busy,
        shutdown.clone(),
        meet_stopped.clone(),
    ));
    let mut worker = pin!(daemon::run_worker(
        rx,
        &db,
        &router,
        Conversation::new(),
        &tools,
        &slot,
        &shutdown,
        mood,
    ));
    let (reload_tx, mut reload_rx) = mpsc::channel::<ReloadRequest>(1);
    let replied = Arc::new(Notify::new());
    let serving = async {
        if let Some(setup) = pipe {
            let parts = PipeParts {
                approvals: &approvals,
                slot: &slot,
                shutdown: &shutdown,
                voice: &voice_link,
                alerts: &alerts,
                meet: meet_control,
                nonces: &nonces,
                turn: state.subscribe(),
                reload: ReloadControl {
                    paths: paths.clone(),
                    tx: reload_tx,
                    reloading: AtomicBool::new(false),
                    replied: Arc::clone(&replied),
                },
                ui: UiSource::new(
                    paths.config_file.clone(),
                    UiPrefs {
                        accent: loaded.accent(),
                        island_position: loaded.island_position(),
                    },
                ),
            };
            // Al llegar la petición se suelta la tubería (se cancela el cierre ordenado de abajo) y `main`
            // lanza el demonio nuevo cuando ya no queda ninguna instancia.
            // La espera de la respuesta va DENTRO de la rama: mientras dura, `serve_pipe` sigue vivo y puede
            // escribirla (al cumplirse la rama, `select!` descarta las demás antes de ejecutar el cuerpo).
            return tokio::select! {
                served = serve_pipe(setup, tx, parts) => served.map(|()| Exit::Quit),
                () = async {
                    reload_requested(&mut reload_rx).await;
                    reply_flushed(&replied).await;
                } => {
                    shutdown.cancel();
                    Ok(reload_exit(&voice_link))
                }
            };
        }
        // `StdinLock` no es `Send`: el hilo de lectura necesita un lector que sí lo sea.
        let input = std::io::BufReader::new(std::io::stdin());
        let served = daemon::serve_text(input, &mut out, &mut err, &tx, &shutdown).await;
        // Sin emisores el trabajador termina: es lo que cierra al llegar al EOF.
        drop(tx);
        served.map(|()| Exit::Quit).map_err(console)
    };
    let (served, worker_done) = {
        let work = async { tokio::join!(worker.as_mut(), serving).1 };
        tokio::select! {
            served = work => (served, true),
            // Si la voz no arranca o se cae, esta rama queda inerte y el resto sigue (F3.6).
            never = voice_branch.as_mut() => match never {},
            never = meet_branch.as_mut() => match never {},
            signal = tokio::signal::ctrl_c() => {
                (signal.map(|()| Exit::Quit).map_err(StartError::Signals), false)
            },
        }
    };
    // Con cualquier salida, como en Linux: el turno acaba con su marcador y la voz suelta el
    // micrófono y sus hijos.
    shutdown.cancel();
    let (drained, voice_closed, meet_closed) = tokio::join!(
        async {
            worker_done || daemon::drain_worker(&shutdown, worker.as_mut(), SHUTDOWN_GRACE).await
        },
        voice::wait_stopped(voice_branch.as_mut(), &voice_stopped, SHUTDOWN_GRACE),
        // La reunión en curso se cierra con su `closed_line` y su nota.
        voice::wait_stopped(meet_branch.as_mut(), &meet_stopped, SHUTDOWN_GRACE),
    );
    if !meet_closed {
        tracing::warn!(
            plazo_s = SHUTDOWN_GRACE.as_secs(),
            "la reunión no se cerró a tiempo: puede quedar sin nota"
        );
    }
    if !voice_closed {
        // Al soltarla, el `Drop` del controlador para el hilo de audio.
        tracing::warn!(
            plazo_s = SHUTDOWN_GRACE.as_secs(),
            "la voz no se cerró a tiempo: se para al soltarla"
        );
    }
    if !drained {
        tracing::warn!(
            plazo_s = SHUTDOWN_GRACE.as_secs(),
            "el turno no se cerró a tiempo"
        );
    }
    served
}

/// La rama de la voz; sin `setup` (modo `--text`) no hay voz y se da por parada.
async fn run_voice(
    setup: Option<voice_ui::VoiceSetup<'_>>,
    alerts: &Arc<AlertStore>,
    stopped: CancellationToken,
) -> Infallible {
    match setup {
        Some(setup) => voice_ui::run_branch(setup, Arc::clone(alerts), stopped).await,
        None => {
            stopped.cancel();
            pending().await
        }
    }
}

/// La rama de Meet; sin `meet` (modo `--text`) no hay reuniones. Al terminar cancela `stopped`.
async fn run_meet(
    meet: Option<(MeetBranch, WinMeet<'_>)>,
    alerts: &AlertStore,
    busy: watch::Sender<bool>,
    shutdown: CancellationToken,
    stopped: CancellationToken,
) -> Infallible {
    if let Some((cmds, factory)) = meet {
        meet::run_branch(cmds, |wires| factory.deps(wires), alerts, busy, shutdown).await;
    }
    stopped.cancel();
    pending().await
}

/// Restos de una ejecución anterior (ADR-67, R-151). Es higiene, no protección: si falla, se arranca igual.
/// Sin rutas en el registro: pueden llevar datos personales.
fn clear_leftovers(tmp: Option<&Path>) {
    let Some(tmp) = tmp else { return };
    match daemon::clear_tmp(tmp) {
        Ok(n) => tracing::debug!(entradas = n, "Dayana-tmp limpia"),
        Err(e) => tracing::warn!(kind = ?e.kind(), "no se pudo limpiar la carpeta temporal"),
    }
}

/// Cómo acaba un cierre pedido (#117, T9b): salir, o reiniciar el demonio con `--pipe [--muted]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Exit {
    Quit,
    Reload { muted: bool },
}

/// El enlace de voz del demonio: arranca con el silencio que le pasaron. Un reinicio tras
/// `ReloadConfig` lo conserva: reiniciar no puede reabrir el micrófono.
fn voice_link_for(mode: &DaemonMode) -> Arc<VoiceLink> {
    VoiceLink::with_muted(matches!(mode, DaemonMode::Pipe { muted: true }))
}

/// Cuánto se espera a que la respuesta `Ok` de `ReloadConfig` salga por la tubería antes de soltarla. Solo
/// es un tope: lo normal es que el aviso (`ReloadControl::replied`) llegue en milisegundos.
const REPLY_FLUSH: Duration = Duration::from_millis(300);

/// Espera a que la respuesta de `ReloadConfig` esté enviada, con tope de [`REPLY_FLUSH`]: soltar la
/// tubería antes haría que la ventana viera «la tubería se cerró» en vez de «Dayana se reinicia».
async fn reply_flushed(replied: &Notify) {
    if tokio::time::timeout(REPLY_FLUSH, replied.notified())
        .await
        .is_err()
    {
        tracing::warn!("ReloadConfig: la respuesta no salió a tiempo; se reinicia igual");
    }
}

/// El desenlace de un `ReloadConfig`: lleva el silencio de `voice` en este momento, para no reabrir el
/// micrófono (como `outcome` en Linux).
fn reload_exit(voice: &VoiceLink) -> Exit {
    Exit::Reload {
        muted: *voice.muted().borrow(),
    }
}

/// Los argumentos del demonio nuevo: `--pipe`, más `--muted` si estaba silenciada.
fn restart_args(muted: bool) -> Vec<OsString> {
    let mut args = vec![OsString::from("--pipe")];
    if muted {
        args.push(OsString::from("--muted"));
    }
    args
}

/// El código de salida del padre tras intentar lanzar el demonio nuevo: 0 si salió, `START_FAILED` si no.
fn restart_code<E>(spawned: Result<(), E>) -> u8 {
    match spawned {
        Ok(()) => 0,
        Err(_) => daemon::START_FAILED,
    }
}

/// Intentos y pausa para lanzar el demonio nuevo: crear el proceso puede fallar por algo pasajero
/// (antivirus, falta de recursos) y un solo fallo dejaría a Dayana sin demonio.
const RELAUNCH_ATTEMPTS: u32 = 3;
const RELAUNCH_PAUSE: Duration = Duration::from_millis(200);

/// Lanza el demonio nuevo (`exe` es el que resolvió `prepare`). En Windows no hay `exec`: el padre sale y
/// el hijo, sin heredar *handles*, crea la tubería en cuanto esta queda libre.
// shortcut: si los 3 intentos fallan no hay demonio hasta el próximo inicio de sesión (clave Run); mejorar con un aviso a la ventana.
fn relaunch(exe: &Path, muted: bool) -> ExitCode {
    let args = restart_args(muted);
    let spawned = daemon::retry(RELAUNCH_ATTEMPTS, RELAUNCH_PAUSE, || {
        dayana_win32::spawn_child(exe, &args, &[])
            .map(|_child| ())
            .inspect_err(|e| tracing::error!(error = %e, "no se pudo lanzar el demonio nuevo"))
    });
    if spawned.is_err() {
        tracing::error!("Dayana sale sin reiniciarse: el demonio nuevo no arrancó");
    }
    ExitCode::from(restart_code(spawned))
}

/// Espera la petición de reinicio de `ReloadConfig`. Con el emisor cerrado no resuelve nunca (como la
/// rama de Linux, que se desactiva), para que un canal roto no reinicie el demonio.
async fn reload_requested(requests: &mut mpsc::Receiver<ReloadRequest>) {
    if requests.recv().await.is_none() {
        pending::<()>().await;
    }
}

/// Lo que necesita el modo `--pipe`, ya comprobado: la primera instancia de la tubería y las rutas.
struct PipeSetup {
    pool: Vec<NamedPipeServer>,
    ui_exe: PathBuf,
}

/// Imagen esperada del cliente de la tubería Y exe que se lanza (ventana, isla y `--shell-op`): la
/// interfaz, no el demonio (ADR-65). La carpeta se resuelve como la ve el sistema (ADR-68); el exe no
/// tiene que existir para que el demonio arranque.
fn ui_exe_path(exe: &Path) -> Result<PathBuf, StartError> {
    let dir = exe
        .parent()
        .ok_or_else(|| StartError::Exe(std::io::Error::other("el ejecutable no tiene carpeta")))?;
    Ok(dayana_win32::final_path(dir)
        .map_err(StartError::Exe)?
        .join("dayana-win-ui.exe"))
}

/// Crea las `MAX_CONNECTIONS` instancias de `\\.\pipe\dayana-<SID>` y cierra su DACL. Si otro proceso ya
/// tiene el nombre o algún paso falla, el demonio no arranca.
fn open_pipe(ui_exe: PathBuf) -> Result<PipeSetup, StartError> {
    let sid = dayana_win32::current_user_sid().map_err(StartError::Pipe)?;
    let name = dayana_common::pipe::pipe_name(&sid);
    let pool = dayana_win32::create_pipe_pool(&name, MAX_CONNECTIONS).map_err(StartError::Pipe)?;
    Ok(PipeSetup { pool, ui_exe })
}

/// Lo que el modo `--pipe` toma del demonio, además de las peticiones.
struct PipeParts<'a> {
    approvals: &'a Arc<Approvals>,
    slot: &'a Arc<TurnSlot>,
    shutdown: &'a CancellationToken,
    voice: &'a Arc<VoiceLink>,
    alerts: &'a Arc<AlertStore>,
    meet: MeetControl,
    /// Los *nonce* de los hijos: los comparten la tubería, la isla y la ventana `--sudo`.
    nonces: &'a Arc<Mutex<NonceTable>>,
    turn: watch::Receiver<TurnState>,
    /// `[ui]`; sin él, el acento de la plataforma (en Windows, `system`, ADR-74) y la isla arriba
    /// (RF-06.12). `ReloadUi` lo relee de `config.toml` (W-11b).
    ui: UiSource,
    /// El reinicio que pide `ReloadConfig` (#117, T9).
    reload: ReloadControl,
}

/// Cuántas órdenes de «Abrir isla» caben sin atender.
const ISLAND_COMMANDS: usize = 4;

/// Publica `combined(turno, voz)` cada vez que cambia uno de los dos, como `publish_changes` en Linux.
async fn publish_state(
    mut turn: watch::Receiver<TurnState>,
    mut voice: watch::Receiver<VoiceState>,
    out: watch::Sender<State>,
    shutdown: CancellationToken,
) {
    loop {
        let now = combined(*turn.borrow_and_update(), *voice.borrow_and_update());
        out.send_replace(now);
        tokio::select! {
            () = shutdown.cancelled() => return,
            changed = turn.changed() => if changed.is_err() { return },
            changed = voice.changed() => if changed.is_err() { return },
        }
    }
}

/// El modo `--pipe`: acepta conexiones hasta que falla algo que lo impide. Entonces cierra el
/// trabajador y devuelve el error.
async fn serve_pipe(
    setup: PipeSetup,
    requests: mpsc::Sender<Request>,
    parts: PipeParts<'_>,
) -> Result<(), StartError> {
    let PipeParts {
        approvals,
        slot,
        shutdown,
        voice,
        alerts,
        meet,
        nonces,
        turn,
        ui,
        reload,
    } = parts;
    let voice_state = voice.state();
    let (state_tx, state) = watch::channel(combined(*turn.borrow(), *voice_state.borrow()));
    tokio::spawn(publish_state(turn, voice_state, state_tx, shutdown.clone()));
    // La isla solo se lanza en este modo: `--text` no tiene ventana ni isla.
    let (island_tx, island_rx) = mpsc::channel::<IslandCommand>(ISLAND_COMMANDS);
    tokio::spawn(island::supervise(
        IslandSpawner::new(setup.ui_exe.clone()),
        Arc::clone(nonces),
        Arc::clone(alerts),
        island_rx,
        shutdown.clone(),
    ));
    let shared = Arc::new(Shared {
        nonces: Arc::clone(nonces),
        approvals: Arc::clone(approvals),
        requests,
        shutdown: shutdown.clone(),
        slot: Arc::clone(slot),
        voice: Arc::clone(voice),
        launcher: WindowLauncher::new(setup.ui_exe),
        state,
        ui,
        meet,
        reload,
    });
    // Se para al soltarla, también si el demonio sale por Ctrl+C.
    let _tray = tray_ui::start(Arc::clone(&shared), island_tx);
    let accepted = serve_connections(setup.pool, shared).await;
    // Sin aceptar no hay demonio: que el trabajador termine y `serve` salga con el error.
    shutdown.cancel();
    match accepted {
        Ok(()) => Ok(()),
        Err(e) => {
            tracing::error!(error = %e, "la tubería dejó de aceptar conexiones");
            Err(StartError::Stopped("la tubería dejó de aceptar conexiones"))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    /// W-09c (#108): el estado de la tubería (`Prop::State`) sale del turno y de la voz, como en Linux.
    #[tokio::test]
    async fn the_published_state_combines_the_turn_and_the_voice() {
        let turn = watch::Sender::new(TurnState::Idle);
        let link = VoiceLink::new();
        let (out, mut seen) = watch::channel(State::Idle);
        let shutdown = CancellationToken::new();
        let publishing = tokio::spawn(publish_state(
            turn.subscribe(),
            link.state(),
            out,
            shutdown.clone(),
        ));
        let mut until = async |want: State| {
            tokio::time::timeout(Duration::from_secs(5), seen.wait_for(|s| *s == want))
                .await
                .expect("a tiempo")
                .expect("publicando");
        };
        link.set_state_for_test(VoiceState::Listening);
        until(State::Listening).await;
        turn.send_replace(TurnState::Approval);
        until(State::Approval).await;
        turn.send_replace(TurnState::Idle);
        link.set_state_for_test(VoiceState::Off);
        until(State::VoiceOff).await;
        shutdown.cancel();
        publishing.await.expect("termina");
    }

    /// #119 (C8): un proceso elevado no llega a grabar. Prueba de texto, como la del orden del arranque.
    #[test]
    fn recording_references_comes_after_refusing_an_elevated_process() {
        let source = include_str!("main_windows.rs");
        let production = source
            .split(concat!("#[cfg", "(test)]"))
            .next()
            .unwrap_or(source);
        let refused = production.find(concat!("refuse_", "elevated("));
        let recorded = production.find(concat!("return run_", "record_wake("));
        assert!(
            matches!((refused, recorded), (Some(a), Some(b)) if a < b),
            "{refused:?} {recorded:?}"
        );
    }

    /// W-10d (RF-06.12): sin esta línea la isla iría siempre arriba, aunque `[ui] island_position` diga
    /// otra cosa.
    #[test]
    fn the_pipe_gets_the_configured_island_position() {
        // shortcut: prueba de texto (montar el modo `--pipe` crea la tubería real); si `PipeParts` sale de una función, probarla de verdad.
        // Solo el código de producción y con `concat!`: si no, esta misma línea haría cierta la prueba.
        let source = include_str!("main_windows.rs");
        let production = source
            .split(concat!("#[cfg", "(test)]"))
            .next()
            .unwrap_or(source);
        assert!(
            production.contains(concat!("island_position: ", "loaded.island_position(),")),
            "main_windows.rs debe pasar la posición cargada a la tubería"
        );
    }

    /// El texto de producción de este archivo, sin el módulo de pruebas.
    fn production() -> &'static str {
        let source = include_str!("main_windows.rs");
        source
            .split(concat!("#[cfg", "(test)]"))
            .next()
            .unwrap_or(source)
    }

    /// #117 T9b: el desenlace del reinicio lleva el silencio real de la voz; si no, reiniciar
    /// reabriría el micrófono.
    #[test]
    fn the_reload_exit_carries_the_real_mute_state() {
        assert_eq!(
            reload_exit(&VoiceLink::with_muted(true)),
            Exit::Reload { muted: true }
        );
        assert_eq!(
            reload_exit(&VoiceLink::new()),
            Exit::Reload { muted: false }
        );
        let link = VoiceLink::new();
        link.set_muted(true);
        assert_eq!(reload_exit(&link), Exit::Reload { muted: true });
    }

    /// #117 T9b: el demonio nuevo recibe `--pipe` y, solo si estaba silenciada, `--muted`; y lo entiende
    /// sin abrir una consola.
    #[test]
    fn the_restart_arguments_are_pipe_and_muted_only_when_silenced() {
        assert_eq!(restart_args(false), [OsString::from("--pipe")]);
        assert_eq!(
            restart_args(true),
            [OsString::from("--pipe"), OsString::from("--muted")]
        );
        for muted in [false, true] {
            let args = restart_args(muted);
            assert_eq!(
                daemon::parse_daemon_args(&args).ok(),
                Some(DaemonMode::Pipe { muted })
            );
            assert!(!daemon::wants_console(&args), "{args:?}");
        }
    }

    /// #117 T9b: si el demonio nuevo no se lanza, el padre sale con fallo (el registro dice por qué).
    #[test]
    fn the_parent_exits_with_failure_only_when_the_new_daemon_did_not_start() {
        assert_eq!(restart_code(Ok::<(), String>(())), 0);
        assert_eq!(
            restart_code(Err::<(), _>(std::io::Error::other("no se pudo"))),
            daemon::START_FAILED
        );
    }

    /// #117 T9b: solo la petición de `ReloadConfig` resuelve; sin ella, o con el emisor cerrado, no.
    #[tokio::test]
    async fn the_reload_wait_resolves_only_when_the_request_arrives() {
        let (tx, mut rx) = mpsc::channel::<ReloadRequest>(1);
        let early = tokio::time::timeout(Duration::from_millis(100), reload_requested(&mut rx));
        assert!(early.await.is_err(), "no hay petición: no debe resolver");
        tx.send(ReloadRequest)
            .await
            .expect("el canal sigue abierto");
        let late = tokio::time::timeout(Duration::from_secs(5), reload_requested(&mut rx));
        assert!(late.await.is_ok(), "con la petición debe resolver");
        let (closed_tx, mut closed_rx) = mpsc::channel::<ReloadRequest>(1);
        drop(closed_tx);
        let closed =
            tokio::time::timeout(Duration::from_millis(100), reload_requested(&mut closed_rx));
        assert!(closed.await.is_err(), "un canal cerrado no reinicia");
    }

    /// #117 T9b: el bucle principal escucha la petición y la tubería ya no es un canal muerto.
    // shortcut: prueba de texto; montar `serve` crea la tubería real. Si `serve` se parte, probarla de verdad.
    #[test]
    fn the_main_loop_listens_for_the_reload_request() {
        let production = production();
        assert!(
            production.matches(concat!("reload_", "requested(")).count() >= 2,
            "`serve` debe esperar `reload_requested` además de definirla"
        );
        assert!(
            !production.contains(concat!("shortcut: T9", "b")),
            "el receptor de `ReloadControl` ya no se descarta"
        );
        assert!(
            !production.contains(concat!("mpsc::channel(1)", ".0")),
            "el emisor de `ReloadControl` debe tener receptor"
        );
    }

    /// #117 T9b: el demonio nuevo se lanza DESPUÉS de soltar la tubería: con `FILE_FLAG_FIRST_PIPE_INSTANCE`,
    /// mientras el padre la tiene el hijo recibe el error 5. Se compara la LLAMADA a `relaunch(` en
    /// `main` (no su definición, que va después) con `shutdown_background()`.
    #[test]
    fn the_new_daemon_is_launched_after_the_pipe_is_released() {
        let production = production();
        let main_at = production
            .find(concat!("fn ", "main("))
            .expect("main está en producción");
        let in_main = &production[main_at..];
        let released = in_main.find(concat!("runtime.shutdown_", "background()"));
        let launched = in_main.find(concat!("relaunch", "(&exe"));
        assert!(
            matches!((released, launched), (Some(a), Some(b)) if a < b),
            "soltar la tubería ({released:?}) antes de lanzar ({launched:?})"
        );
        assert!(
            production.contains(concat!("restart_", "args("))
                && production.contains(concat!("restart_", "code(")),
            "el lanzamiento usa los argumentos y el código de salida del reinicio"
        );
        assert!(
            production.contains(concat!("daemon::", "retry(RELAUNCH_ATTEMPTS")),
            "el lanzamiento se reintenta"
        );
    }

    /// #117 T9b: el demonio arranca con el silencio que le pasan; con un enlace sin silencio el reinicio
    /// reabriría el micrófono.
    #[test]
    fn the_pipe_daemon_starts_with_the_muted_state_it_was_given() {
        for (mode, muted) in [
            (DaemonMode::Pipe { muted: true }, true),
            (DaemonMode::Pipe { muted: false }, false),
            (DaemonMode::Text, false),
        ] {
            assert_eq!(*voice_link_for(&mode).muted().borrow(), muted, "{mode:?}");
        }
        // Y `serve` lo usa, y el desenlace de `ReloadConfig` lleva el silencio de ESE enlace.
        let production = production();
        assert!(
            production.contains(concat!("let voice_link = voice_link_", "for(mode);")),
            "`serve` debe crear el enlace con voice_link_for"
        );
        assert!(
            production.contains(concat!("Ok(reload_exit(", "&voice_link))")),
            "`serve` debe sacar el silencio de su enlace al reiniciar"
        );
        assert!(
            !production.contains(concat!("VoiceLink::", "new()")),
            "VoiceLink::new() reabriría el micrófono al reiniciar"
        );
    }

    /// #117 T9: el reinicio espera a que la respuesta `Ok` haya salido: con el aviso, al momento; sin
    /// él, solo hasta `REPLY_FLUSH` (un tope, para que un cliente colgado no impida reiniciar).
    #[tokio::test(start_paused = true)]
    async fn the_restart_waits_for_the_reply_but_never_longer_than_the_cap() {
        let announced = Notify::new();
        announced.notify_one();
        let start = tokio::time::Instant::now();
        reply_flushed(&announced).await;
        assert!(
            start.elapsed() < Duration::from_millis(1),
            "ya avisado: sin espera"
        );

        let silent = Notify::new();
        let start = tokio::time::Instant::now();
        reply_flushed(&silent).await;
        assert_eq!(start.elapsed(), REPLY_FLUSH, "sin aviso: el tope");
        assert!(REPLY_FLUSH <= Duration::from_secs(1), "un tope corto");
    }

    /// #117 T9: `serve` espera la respuesta DENTRO de la rama del `select!`: el cuerpo de una rama corre
    /// cuando las demás (la tubería) ya se descartaron, y entonces la respuesta ya no podría salir.
    // shortcut: prueba de texto; montar `serve` crea la tubería real. La de verdad corre en el PC (`ReloadConfig` ×20).
    #[test]
    fn serve_waits_for_the_reply_inside_the_reload_branch() {
        let production = production();
        let flush_at = production.find(concat!("reply_flushed(", "&replied).await;"));
        let cancel_at = production.find(concat!("Ok(reload_exit(", "&voice_link))"));
        let branch_at = production.find(concat!("() = ", "async {"));
        assert!(
            matches!((branch_at, flush_at, cancel_at), (Some(a), Some(b), Some(c)) if a < b && b < c),
            "la espera ({flush_at:?}) debe ir dentro de la rama ({branch_at:?}), antes del cuerpo ({cancel_at:?})"
        );
    }
}
