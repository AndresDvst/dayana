//! Demonio de Dayana (F1-U09): comprobaciones de arranque, registro filtrado, cola de texto
//! y servidor D-Bus.

use std::ffi::OsString;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::sync::Arc;
use std::time::Duration;

use dayana::agent::{Conversation, ToolCtx};
use dayana::alerts::{
    AlertStore, CalendarMonitor, DiskWatch, PipelineMonitor, alert_sources, announcing_store_if,
    battery_branch_if, calendar_branch, initial_next_meeting, log_sources, pipeline_branch,
    restore_unread, run_tick, save_unread_for_reexec, send_calendar_tick, send_pipeline_tick,
    unread_file,
};
use dayana::calendar::{API_BASE, Calendar, zone_from_link};
use dayana::calendar_login;
use dayana::daemon::{
    self, DaemonMode, Loaded, QUEUE_CAP, Request, SHUTDOWN_GRACE, StartError, TurnSlot, TurnState,
    VoiceLink,
};
use dayana::dbus::{
    CloseSlot, ReloadRequest, Service, ServiceInit, bus_error_to_start, publish_alerts,
    publish_approval, publish_changes, publish_meet, publish_mood, publish_next_meeting,
    publish_transcript,
};
use dayana::drive::{self, Drive};
use dayana::exec::{Executor, RealRunner};
use dayana::gmail::{self, Gmail};
use dayana::google::{GoogleApp, GoogleAuth, TOKEN_URL};
use dayana::meet;
use dayana::meet::capture::pw_dump_spec;
use dayana::meet::factory::Factory;
use dayana::policy::approval::Approvals;
use dayana::policy::blacklist::SYSTEM_PATH;
use dayana::policy::caller::{DaemonContext, SudoSlot};
use dayana::reaper;
use dayana::tools::desktop::DesktopPortal;
use dayana::voice::capture::{AudioConfig, pw_record_system};
use dayana::voice::stt::fallback::from_config;
use dayana::voice::stt::local::helper_path;
use dayana::voice::voice_loop::LockState;
use dayana::voice::{self, Controller, VoiceError, start};
use dayana::voices::{Options, Voices};
use dayana_common::config::App;
use dayana_common::db::Db;
use dayana_common::dbus_api::{BUS_NAME, OBJECT_PATH};
use dayana_common::paths::Paths;
use dayana_common::ram::{read_ram, tope_note};
use dayana_voice::vad::ORT_LIB;
use rustix::process::{Resource, Rlimit, getuid, setrlimit};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;
use zbus::fdo::DBusProxy;
use zbus::names::BusName;

/// Cuánto espera el re-exec a que se cierre la conexión con el bus (C12): la respuesta a
/// `ReloadConfig` ya salió; una llamada nueva que la mantenga viva no retrasa el reinicio.
const BUS_CLOSE_GRACE: Duration = Duration::from_secs(3);

pub(crate) fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let muted = match daemon::parse_daemon_args(&args) {
        Ok(DaemonMode::Run { muted }) => muted,
        Ok(DaemonMode::GoogleLogin { json, apps }) => {
            return run_google_login(json.as_deref(), &apps);
        }
        Ok(DaemonMode::RecordWake { takes }) => return run_record_wake(takes),
        // El modo texto y la tubería son de Windows: aquí se rechazan igual que un argumento desconocido.
        Ok(DaemonMode::Text | DaemonMode::Pipe { .. }) => {
            eprintln!("dayana: {}", daemon::UsageError);
            return ExitCode::from(daemon::START_FAILED);
        }
        Err(e) => {
            eprintln!("dayana: {e}");
            return ExitCode::from(daemon::START_FAILED);
        }
    };
    let (paths, loaded, no_core) = match prepare() {
        Ok(ready) => ready,
        // Aún no hay registro; el `Display` de `StartError` nunca lleva claves.
        Err(e) => {
            eprintln!("dayana: {e}");
            return ExitCode::from(e.exit_code());
        }
    };
    // Después de cargar los secretos: el filtro necesita conocer las claves (ninguna si fallaron).
    let keys = loaded.secrets().keys().map(|k| k.expose().to_owned());
    if let Err(e) = daemon::init_logging(keys, None) {
        eprintln!("dayana: no se pudo iniciar el registro: {e}");
        return ExitCode::from(daemon::START_FAILED);
    }
    // El gancho por defecto escribe en stderr sin filtro; así el pánico pasa por el registro.
    std::panic::set_hook(Box::new(|info| tracing::error!(panico = %info, "pánico")));
    if let Err(e) = no_core {
        // Endurecimiento, no requisito para arrancar: se avisa y se sigue.
        tracing::warn!(error = %e, "no se pudo poner RLIMIT_CORE a 0; un volcado de memoria podría incluir las claves");
    }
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
    let served = runtime.block_on(serve(&paths, &loaded, muted));
    // Soltar el runtime esperaría sin plazo a sus hilos bloqueantes (p. ej. un DNS del turno
    // cancelado); el cierre ya esperó lo que tenía que esperar.
    runtime.shutdown_background();
    match served {
        Ok(Exit::Quit) => ExitCode::SUCCESS,
        // Sin el runtime: `execve` solo conserva este hilo, y los demás ya no tienen nada a medias.
        Ok(Exit::Reload { muted }) => reexec(muted),
        Err(e) => {
            tracing::error!(error = %e, "Dayana termina con error");
            ExitCode::from(e.exit_code())
        }
    }
}

/// El re-exec de `ReloadConfig` (ADR-31): el mismo PID, con `config.toml` y `secrets.toml` nuevos.
/// Solo vuelve si falla, y entonces sale con error para que systemd lo reinicie.
fn reexec(muted: bool) -> ExitCode {
    // Falla cerrado: un descriptor del demonio viejo (el socket del bus, la base de datos) no
    // debe pasar al nuevo (C13).
    if let Err(e) = reaper::mark_all_cloexec() {
        tracing::error!(error = %e, "no se pudo marcar CLOEXEC antes del reinicio: Dayana sale");
        return ExitCode::from(daemon::START_FAILED);
    }
    // shortcut: binario sustituido → el exec falla, sale con 2 y systemd lo reinicia (PID nuevo); quitar « (deleted)» si molesta en la G3
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(e) => {
            tracing::error!(error = %e, "no se pudo leer la ruta del demonio para reiniciarlo: Dayana sale");
            return ExitCode::from(daemon::START_FAILED);
        }
    };
    // `exec` solo vuelve con el error.
    let e = reexec_command(&exe, muted).exec();
    tracing::error!(error = %e, ruta = %exe.display(), "no se pudo reiniciar Dayana: sale para que systemd la reinicie");
    ExitCode::from(daemon::START_FAILED)
}

/// La orden del re-exec: el mismo binario, con `--muted` si la voz estaba silenciada.
fn reexec_command(exe: &Path, muted: bool) -> Command {
    let mut command = Command::new(exe);
    if muted {
        command.arg("--muted");
    }
    command
}

/// `dayana --record-wake [N]` (#119): las referencias de «Dayana», por la misma entrada que usará la
/// voz. Sin D-Bus ni registro.
fn run_record_wake(takes: usize) -> ExitCode {
    match record_wake(takes) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("dayana: {e}");
            ExitCode::from(daemon::START_FAILED)
        }
    }
}

fn record_wake(takes: usize) -> Result<(), String> {
    let paths = user_paths().map_err(|e| e.to_string())?;
    let base = pw_record_system().map_err(|e| format!("no se pudo preparar pw-record: {e}"))?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("no se pudo iniciar tokio: {e}"))?;
    // La misma entrada que la voz: el «Micrófono limpio» si existe (guía P-20).
    let command = runtime.block_on(start::pick_recorder(
        &RealRunner,
        &CancellationToken::new(),
        pw_dump_spec(),
        base,
    ));
    let mut launchers = start::launcher_from(command);
    voice::record_wake::record_wake(
        &paths.models_dir,
        takes,
        &mut launchers(),
        &mut std::io::stdout(),
    )
}

/// `dayana --google-login [<ruta>] [calendar] [gmail]` (MB-10a, ADR-49, MC-02): el consentimiento de Google en la
/// terminal. Sin D-Bus, voz ni registro: lo que hay que decir va a stdout y stderr.
fn run_google_login(json: Option<&Path>, apps: &[GoogleApp]) -> ExitCode {
    let paths = match user_paths() {
        Ok(paths) => paths,
        Err(e) => {
            eprintln!("dayana: {e}");
            return ExitCode::from(e.exit_code());
        }
    };
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("dayana: no se pudo iniciar tokio: {e}");
            return ExitCode::from(daemon::START_FAILED);
        }
    };
    let mut out = std::io::stdout();
    // El `Display` de `LoginError` no lleva secretos, códigos ni cuerpos de Google.
    match runtime.block_on(calendar_login::run(
        json,
        &paths.secrets_file,
        TOKEN_URL,
        apps,
        &mut out,
    )) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("dayana: {e}");
            ExitCode::from(daemon::START_FAILED)
        }
    }
}

/// Lo común al demonio y a `--google-login`: nunca como root, y las rutas desde `HOME` y XDG.
fn user_paths() -> Result<Paths, StartError> {
    daemon::refuse_root(getuid().as_raw())?;
    let home = daemon::check_home(std::env::var_os("HOME"))?;
    Ok(Paths::resolve(
        &home,
        std::env::var_os("XDG_CONFIG_HOME").as_deref(),
        std::env::var_os("XDG_DATA_HOME").as_deref(),
    ))
}

/// Google Calendar si están las tres `gcal_*` (F5-U05b); sin ellas, ni cliente ni sondeo (CC-01).
fn calendar_client(loaded: &Loaded, alerts: &AlertStore) -> Option<Arc<Calendar>> {
    let creds = loaded.secrets().google()?.clone();
    // CC-03, `.ok()` justificado: sin el enlace no se manda `timeZone` y Google usa la zona del
    // calendario (el `shortcut:` de `zone_from_link`, R-51).
    let zone = std::fs::read_link("/etc/localtime")
        .ok()
        .and_then(|link| zone_from_link(&link));
    match GoogleAuth::google(creds) {
        Ok(auth) => Some(Arc::new(Calendar::new(
            Arc::new(auth),
            API_BASE.to_owned(),
            zone,
        ))),
        Err(e) => {
            tracing::error!(error = %e, "no se pudo preparar el cliente de Google Calendar");
            alerts.push(
                dayana::alerts::Level::Warn,
                "No puedo leer Google Calendar: falló el cliente HTTP",
            );
            None
        }
    }
}

/// `[ram] tope_mb` entre 512 y la RAM física (ADR-73): si no, se avisa y se usa 1024. Hoy solo avisa
/// (no hay un límite duro del proceso). Un `config.toml` ilegible ya dejó su aviso en `load_degraded`.
fn check_ram_tope(config_file: &Path) {
    let Ok(config) = dayana_common::config::Config::load(config_file) else {
        return;
    };
    // shortcut: el tope solo se valida y se avisa, no limita nada (ADR-73: no es un límite duro);
    // revisar tras medir en el PC (M-RAM, R-153).
    match read_ram() {
        Ok(ram) => {
            if let Some(note) = tope_note(config.ram().tope_mb, ram.total_mb) {
                tracing::warn!("{note}");
            }
        }
        Err(e) => tracing::warn!("no se pudo leer la RAM para validar tope_mb: {e}"),
    }
}

/// Lo que se comprueba antes de que exista el registro, en este orden.
fn prepare() -> Result<(Paths, Loaded, rustix::io::Result<()>), StartError> {
    let paths = user_paths()?;
    daemon::ensure_private_dir(&paths.data_dir)?;
    // Antes del runtime y de cualquier hijo (R-21, RF-05): sin la bandera, un `dayana-ui` suelto
    // dejaría de descender del demonio y pasaría por `Window`. Falla cerrado, a diferencia de
    // `RLIMIT_CORE`.
    reaper::become_subreaper().map_err(StartError::Subreaper)?;
    // Antes de cargar las claves; el fallo se avisa cuando ya hay registro.
    // Sin volcados de memoria (pueden llevar claves); no se usa PR_SET_DUMPABLE porque impediría que dayana-ui verifique /proc/<pid>/exe del demonio (F1-U10).
    let no_core = setrlimit(
        Resource::Core,
        Rlimit {
            current: Some(0),
            maximum: Some(0),
        },
    );
    // Arranque degradado (ADR-36): una configuración rota no impide servir D-Bus y avisar.
    let loaded = daemon::load_degraded(&paths);
    Ok((paths, loaded, no_core))
}

async fn serve(paths: &Paths, loaded: &Loaded, muted: bool) -> Result<Exit, StartError> {
    let db = Db::open(&paths.db_file)?;
    let router = Arc::new(loaded.router());
    let voice_config = loaded.voice();
    for warning in loaded.warnings() {
        tracing::warn!("arranque degradado: {warning}");
    }
    check_ram_tope(&paths.config_file);
    // D2 del cierre de F5: los avisos sin leer del demonio de antes del re-exec. Sin
    // `XDG_RUNTIME_DIR` no hay dónde guardarlos ni leerlos (se avisa al guardar).
    let unread_path = unread_file(std::env::var_os("XDG_RUNTIME_DIR").as_deref());
    let restore = restore_unread(unread_path.as_deref());
    // MB-04: qué avisos se encienden según `[alerts]` y `[apps]`, una vez para todas las ramas.
    let apps_off = loaded.apps_off();
    let sources = alert_sources(&loaded.alerts(), apps_off);
    log_sources(&sources, apps_off);
    // Los fallos de carga ya tienen registro y van a la isla (F5-U01), pero no a la voz: son
    // técnicos y llevan rutas. La voz solo dice los avisos de después; los de antes del reinicio
    // ya se dijeron (o se vieron) en el demonio viejo.
    let (alerts, announce) = announcing_store_if(sources.speak, |a| {
        restore(a);
        loaded.push_warnings(a);
    });
    // La misma máquina la usan el turno, el servicio D-Bus y la ranura de la ventana `sudo`. Desde
    // la hora: tras un re-exec, una id vieja no contesta una aprobación nueva (R-42).
    let approvals = Approvals::from_clock();
    let ctx = DaemonContext {
        pid: std::process::id(),
        exe: std::env::current_exe().map_err(StartError::Exe)?,
        sudo: SudoSlot::new(Arc::clone(&approvals)),
    };
    // Copias para el turno: `ctx` pasa al servicio D-Bus.
    let (sudo, daemon_exe) = (ctx.sudo.clone(), ctx.exe.clone());
    // Antes del bus: una señal que llegue mientras se conecta también da un cierre ordenado.
    let mut sigterm = signal(SignalKind::terminate()).map_err(StartError::Signals)?;
    let mut sigint = signal(SignalKind::interrupt()).map_err(StartError::Signals)?;
    // Antes del primer hijo: los huérfanos adoptados se recogen por SIGCHLD (F2-U19).
    let reaping = reaper::watch().map_err(StartError::Signals)?;
    let (tx, rx) = mpsc::channel::<Request>(QUEUE_CAP);
    let (state, state_rx) = watch::channel(TurnState::Idle);
    // `Cancel()` alcanza el turno en curso por `slot`; SIGTERM cancela `shutdown`, padre de todos,
    // cuando lo atiende el `select!` (durante el `pick_recorder` del arranque nadie lo cancela aún).
    let slot = Arc::new(TurnSlot::default());
    let shutdown = CancellationToken::new();
    // `--muted`: el re-exec de `ReloadConfig` conserva el silencio.
    let voice_link = VoiceLink::with_muted(muted);
    if muted {
        tracing::info!("arranca con la voz silenciada (--muted)");
    }
    // De 1: `ReloadConfig` no se acumula; una segunda petición se rechaza al momento.
    let (reload, mut reload_rx) = mpsc::channel::<ReloadRequest>(1);
    // Antes de `Service::new`, que se queda con `tx`.
    let voice_queue = tx.clone();
    // `close_app`: el ejecutor pide a la isla y `CloseAppDone` del servicio contesta (F4-U04).
    let close = CloseSlot::new();
    // Meet (F5-U08b): `StartMeet` / `StopMeet` llegan por `meet_link` a la rama de `meet_cmds`.
    let (meet_link, meet_cmds) = meet::link();
    let meet_view = meet_link.view();
    // Antes del servicio (MB-10b): `AccountStatus` y `DisconnectGoogle` ven la misma cuenta que
    // Calendar.
    let calendar = calendar_client(loaded, &alerts);
    // A1 de la G2 de MB-17d: Calendar apagado en [apps] = ni herramienta, ni sondeo, ni avisos. El
    // cliente se crea igual, para la cuenta de Google (MB-10b).
    let calendar_off = apps_off.is_off(App::Calendar);
    let calendar_tool = calendar.clone().filter(|_| !calendar_off);
    // MB-17d (D-61): la próxima reunión. Apagada, o sin cliente (sin credenciales o si falló el
    // cliente HTTP, ya registrado en `calendar_client`), se queda así; si no, la escribe el monitor.
    // `next_tx` vive hasta el final de `serve`: sin él, su publicador acabaría.
    let next_start = initial_next_meeting(calendar_off, calendar_tool.is_some());
    let (next_tx, next_rx) = watch::channel(next_start);
    let service = Service::new(ServiceInit {
        tx,
        ctx,
        state: state_rx.clone(),
        router: Arc::clone(&router),
        approvals: Arc::clone(&approvals),
        slot: Arc::clone(&slot),
        shutdown: shutdown.clone(),
        voice: Arc::clone(&voice_link),
        close: Arc::clone(&close),
        paths: paths.clone(),
        reload,
        alerts: Arc::clone(&alerts),
    })
    .with_meet_app(meet_link, apps_off)
    .with_next_meeting(next_rx.clone())
    .with_google(calendar.as_ref().map(|c| Arc::clone(c.auth())))
    .with_voices(
        Arc::new(Voices::new(paths.models_dir.clone(), Options::production())),
        voice_config.piper_voice().to_owned(),
    )
    .with_island_position(loaded.island_position())
    .with_accent(loaded.accent());
    // Sin reemplazos (zbus los permite por defecto): ni otro proceso nos quita el nombre ni un
    // segundo Dayana se lo quita a este; el segundo recibe `NameTaken`.
    let conn = match zbus::connection::Builder::session()
        .name(BUS_NAME)
        .allow_name_replacements(false)
        .replace_existing_names(false)
        .serve_at(OBJECT_PATH, service)
        .build()
        .await
        .map_err(bus_error_to_start)
    {
        Err(StartError::AlreadyRunning) => {
            log_name_owner().await;
            return Err(StartError::AlreadyRunning);
        }
        built => built?,
    };
    let iface = conn
        .object_server()
        .interface::<_, Service>(OBJECT_PATH)
        .await
        .map_err(bus_error_to_start)?;
    tracing::info!(
        proveedores = router.status().len(),
        "Dayana en marcha en D-Bus"
    );
    // Con el nombre ya tomado: un segundo Dayana no borra el `.part` de la descarga viva del primero.
    daemon::prepare_models_dir(&paths.models_dir);
    let home = daemon::check_home(std::env::var_os("HOME"))?;
    // La misma conexión que sirve la interfaz: la música (MPRIS), `CloseAppRequested` y el portal de
    // capturas van por ella.
    let executor = build_executor(&conn, close, &alerts, calendar_tool.as_ref());
    let tools = ToolCtx {
        executor: &executor,
        approvals: &approvals,
        sudo: &sudo,
        daemon_exe: &daemon_exe,
        home: &home,
        config_dir: &paths.config_dir,
        data_dir: &paths.data_dir,
        uid: getuid().as_raw(),
        daemon_pid: std::process::id(),
        state: &state,
        apps_off,
    };
    // Hasta saber el bloqueo (U08), `Unknown`: las aprobaciones por voz, desactivadas.
    let (lock_tx, lock) = watch::channel(LockState::Unknown);
    // `true` mientras Meet != Off (lo escribe la rama de Meet): los avisos solo se ven (P-28).
    let (meet_busy, meet_on) = watch::channel(false);
    let local_whisper = Arc::new(tokio::sync::Semaphore::new(1)); // ADR-37
    let detector = start::check_pieces(paths, &voice_config, &daemon_exe, Path::new(ORT_LIB))
        .and_then(|()| start::detector(paths, &voice_config));
    // M10: `pw-dump` solo si la voz puede arrancar (como mucho, su plazo de 5 s). Sin `pw-record`, el
    // lanzador de siempre: el error sale en cada intento.
    let launcher = match (&detector, pw_record_system()) {
        // shortcut: un SIGTERM durante el arranque espera hasta los 5 s de pw-dump, mejorarlo si en el
        // PC el arranque se nota lento al apagar.
        (Ok(_), Ok(base)) => start::launcher_from(
            start::pick_recorder(&RealRunner, &shutdown, pw_dump_spec(), base).await,
        ),
        _ => start::launcher(),
    };
    // MB-16: la emoción de cada turno (y el guiño de la voz), hacia la señal `Mood`.
    let (mood_tx, mood_rx) = mpsc::channel(daemon::MOOD_CAP);
    let controller = detector.and_then(|detector| {
        let (speaker, speak_events) = start::speaker(paths, &voice_config)?;
        let helper = helper_path(&daemon_exe).ok_or(VoiceError::Missing(start::HELPER))?;
        let stt = from_config(
            &voice_config,
            loaded.secrets(),
            &paths.models_dir,
            helper,
            Arc::clone(&local_whisper),
        );
        let media = executor.media_pauser();
        if media.is_none() {
            tracing::info!("voz: sin bus de sesión; la música no se pausará al oír «Dayana»");
        }
        Ok(Controller {
            launcher,
            pieces: start::pieces(&paths.models_dir, detector),
            audio: AudioConfig::default(),
            stt,
            speaker,
            speak_events,
            link: Arc::clone(&voice_link),
            approvals: Arc::clone(&approvals),
            queue: voice_queue,
            slot: Arc::clone(&slot),
            shutdown: shutdown.clone(),
            lock,
            announce,
            meet: meet_on,
            // La misma `Session` MPRIS que el `Executor`; sin bus de sesión, `None` (MA-06).
            media,
            mood: mood_tx.clone(),
        })
    });
    // Solo con la voz en marcha: sin controlador nadie lee el bloqueo.
    let lock_source = controller
        .is_ok()
        .then(|| voice::lock::feed(conn.clone(), lock_tx));
    // Fuera del `select!`, como `worker`: el cierre la sigue moviendo hasta que la voz para (F4-U10).
    let voice_stopped = CancellationToken::new();
    let mut voice = Box::pin(voice::run_branch(
        controller,
        voice_stopped.clone(),
        Arc::clone(&voice_link),
        Arc::clone(&alerts),
    ));
    // Fijado fuera del `select!`: tras la señal se sigue esperando al mismo trabajador. En el
    // montón, para poder soltarlo (y con él sus préstamos de `executor`) antes del re-exec.
    let mut worker = Box::pin(daemon::run_worker(
        rx,
        &db,
        &router,
        Conversation::new(),
        &tools,
        &slot,
        &shutdown,
        mood_tx,
    ));
    let mut disk = if sources.disk {
        DiskWatch::new()
    } else {
        DiskWatch::off()
    };
    // Pipelines (F5-U04): `run_tick` es síncrono, así que le pasa los tics que tocan por un `watch`
    // a su propia rama, que sondea en serie.
    let (tick_tx, ticks) = watch::channel(0_u64);
    let system_dirs: Vec<PathBuf> = SYSTEM_PATH.iter().map(PathBuf::from).collect();
    // CC-03, `.ok()` justificado: una variable que falta o no es UTF-8 no se le pasa a `gh`.
    let pipelines = PipelineMonitor::new(
        RealRunner,
        &sources.repos,
        home.clone(),
        &system_dirs,
        &|name| std::env::var(name).ok(),
    );
    // Calendar (F5-U05b): como los pipelines, su rama recibe cada tic (la hora) por un `watch`.
    let (calendar_tx, calendar_ticks) = watch::channel(0_i64);
    let calendar_monitor =
        calendar_tool.map(|c| CalendarMonitor::new(c).with_next(next_tx.clone()));
    // Cada reunión, sus piezas, con la MISMA ranura del Whisper local que la voz (ADR-37).
    let meet_factory = Factory {
        runner: &RealRunner,
        db: &db,
        voice: &voice_config,
        secrets: loaded.secrets(),
        models_dir: &paths.models_dir,
        helper: helper_path(&daemon_exe),
        local_slot: Arc::clone(&local_whisper),
        turn: state_rx.clone(),
        voice_state: voice_link.state(),
        home: home.clone(),
        dump: pw_dump_spec,
    };
    // Fuera del `select!`, como `worker`: con SIGTERM la reunión se cierra (marca y nota) en el plazo.
    let mut meet_branch = Box::pin(meet::run_branch(
        meet_cmds,
        |wires| meet_factory.deps(wires),
        &alerts,
        meet_busy,
        shutdown.clone(),
    ));
    let ended = tokio::select! {
        () = &mut worker => Ended::Worker,
        () = publish_changes(iface.clone(), state_rx, voice_link.state()) => Ended::Publisher,
        () = publish_approval(iface.clone(), approvals.watch()) => Ended::Publisher,
        () = publish_transcript(iface.clone(), voice_link.transcript()) => Ended::Publisher,
        () = publish_alerts(iface.clone(), alerts.watch()) => Ended::Publisher,
        () = publish_meet(iface.clone(), meet_view) => Ended::Publisher,
        // Termina solo si se sueltan los dos emisores: el de `worker` y el del controlador de voz.
        () = publish_mood(iface.clone(), mood_rx) => Ended::Publisher,
        () = publish_next_meeting(iface.clone(), next_rx) => Ended::Publisher,
        // Solo termina con el cierre o sin `MeetLink`, que guarda `Service` mientras vive el bus.
        () = &mut meet_branch => Ended::Meet,
        // Si la voz no arranca o se cae, esta rama queda inerte y el modo texto sigue (F3.6).
        never = &mut voice => match never {},
        // Si la vigilancia del bloqueo cae, queda inerte y la voz pasa a `Unknown`.
        never = voice::lock::run_branch(lock_source) => match never {},
        // Recordatorios cada minuto y el disco en cada tic (F5-U03); comparte `&db` sin `spawn` (R-P6).
        never = run_tick(&db, &alerts, |n| {
            let samples = disk.measure();
            for (level, text) in disk.update(&samples) {
                alerts.push(level, &text);
            }
            send_pipeline_tick(&tick_tx, n);
            send_calendar_tick(&calendar_tx);
        }) => match never {},
        never = pipeline_branch(ticks, pipelines, Arc::clone(&alerts)) => match never {},
        // Sin `gcal_*` queda inerte.
        never = calendar_branch(calendar_ticks, calendar_monitor, Arc::clone(&alerts)) => match never {},
        // Su propia conexión al bus del sistema; sin UPower reintenta cada pocos minutos (F5-U03).
        never = battery_branch_if(sources.battery, zbus::Connection::system, Arc::clone(&alerts)) => match never {},
        // Si cae el bus, el demonio no puede recibir nada: mejor salir y que lo reinicien.
        () = conn.closed() => Ended::BusClosed,
        // Vital: sin él los adoptados quedan zombis sin límite, y solo termina si cae el
        // controlador de señales de tokio (el mismo de SIGTERM); mejor que systemd lo reinicie.
        () = reaping => Ended::Reaper,
        // `Service` guarda el emisor mientras vive el bus: sin él, esta rama se desactiva.
        Some(ReloadRequest) = reload_rx.recv() => Ended::Reload,
        // `None` es que se cerró la escucha, no una señal: sin ella ya no se podría pedir el cierre
        // (G2 de F2, SF M4).
        term = sigterm.recv() => match term {
            Some(()) => Ended::Signal("SIGTERM"),
            None => Ended::SignalsClosed,
        },
        int = sigint.recv() => match int {
            Some(()) => Ended::Signal("SIGINT"),
            None => Ended::SignalsClosed,
        },
    };
    log_ended(ended);
    // Con cualquier salida (R M2), a la vez y con `shutdown` cancelado: el turno acaba con su
    // marcador y la voz para el micrófono (recogiendo `pw-record`), el ayudante y piper. `execve`
    // no ejecuta `Drop`. Meet escribe su marca de cierre y la nota (U08a, §0.2 punto 15). La rama
    // que ya terminó no se vuelve a sondear.
    shutdown.cancel();
    let (worker_done, meet_done) = (matches!(ended, Ended::Worker), matches!(ended, Ended::Meet));
    let (drained, voice_closed, meet_closed) = tokio::join!(
        async { worker_done || daemon::drain_worker(&shutdown, &mut worker, SHUTDOWN_GRACE).await },
        voice::wait_stopped(voice.as_mut(), &voice_stopped, SHUTDOWN_GRACE),
        async {
            meet_done
                || tokio::time::timeout(SHUTDOWN_GRACE, meet_branch.as_mut())
                    .await
                    .is_ok()
        },
    );
    warn_late_closes(voice, (voice_closed, meet_closed, drained));
    // D2: después del cierre de Meet, que ya empujó su aviso final (`report`).
    finish_alerts(ended, &alerts, unread_path.as_deref());
    // Lo suprimido en la última ventana no esperaría a la siguiente: se vuelca ahora.
    if let Some(summary) = iface.get().await.take_deny_summary() {
        tracing::warn!("{summary}");
    }
    if let Ended::Reload = ended {
        // `graceful_shutdown` espera a que se suelte cada clon de la conexión.
        drop(worker);
        drop(executor);
        drop(iface);
        close_bus(conn).await;
    }
    // Al final, tras el vaciado: un `SetMuted` de entretanto no se pierde (M1 de la G2).
    outcome(ended, &voice_link)
}

/// Lo que `Executor` lanza con la conexión de sesión: la música (MPRIS), `CloseAppRequested`, el
/// portal de capturas, los avisos y, si hay, Google Calendar. Se llama UNA vez: voz y texto
/// comparten este `Executor` porque en él vive el registro de lo reciente (F6-SECa, CC-12.4).
fn build_executor(
    conn: &zbus::Connection,
    close: Arc<CloseSlot>,
    alerts: &Arc<AlertStore>,
    calendar: Option<&Arc<Calendar>>,
) -> Executor<RealRunner> {
    let executor = Executor::new(RealRunner)
        .with_session_bus(conn.clone())
        .with_close_app(close, conn.clone())
        .with_screenshot_portal(Arc::new(DesktopPortal(conn.clone())))
        .with_alerts(Arc::clone(alerts));
    match calendar {
        // Gmail y Drive con la misma cuenta: comparten la caché del token y la revocación con Calendar.
        Some(calendar) => executor
            .with_calendar(Arc::clone(calendar))
            .with_gmail(Arc::new(Gmail::new(
                Arc::clone(calendar.auth()),
                gmail::API_BASE.to_owned(),
            )))
            .with_drive(Arc::new(Drive::new(
                Arc::clone(calendar.auth()),
                drive::API_BASE.to_owned(),
                drive::UPLOAD_BASE.to_owned(),
            ))),
        None => executor,
    }
}

/// Deja en el registro por qué se cierra el demonio.
fn log_ended(ended: Ended) {
    match ended {
        Ended::Signal(name) => tracing::info!(senal = name, "señal recibida; Dayana se cierra"),
        Ended::Reload => tracing::info!("ReloadConfig: Dayana se cierra para reiniciarse"),
        other => tracing::warn!(rama = ?other, "una rama terminó; Dayana se cierra con orden"),
    }
}

/// Avisa de lo que no cupo en el plazo del cierre: `(voz, Meet, turno)` con `true` si cerró a
/// tiempo. Suelta la voz entre los avisos de Meet y voz y el del turno, como antes de sacarla de
/// `serve`.
fn warn_late_closes<V>(voice: V, (voice_closed, meet_closed, drained): (bool, bool, bool)) {
    if !meet_closed {
        tracing::warn!(
            plazo_s = SHUTDOWN_GRACE.as_secs(),
            "Meet no se cerró a tiempo: la reunión puede quedar sin su marca de cierre ni su nota"
        );
    }
    if !voice_closed {
        // Al soltarla, el `Drop` del controlador para el hilo de audio (bloquea ~2 s como mucho).
        // shortcut: plazo vencido durante close_mic → pw-record puede sobrevivir al exec; esperarlo si se ve en la G3 (pgrep pw-record)
        tracing::warn!(
            plazo_s = SHUTDOWN_GRACE.as_secs(),
            "la voz no se cerró a tiempo: se para el hilo de audio al soltarla"
        );
    }
    drop(voice);
    // Si no cabe en el plazo, se sale igual.
    if !drained {
        // El próximo arranque le añade el marcador (`close_cut_turn`).
        tracing::error!(
            plazo_s = SHUTDOWN_GRACE.as_secs(),
            "el turno en curso no terminó a tiempo: se sale sin esperarlo y puede quedar sin respuesta"
        );
    }
}

/// D2: con re-exec, los avisos sin leer van al demonio nuevo; sin él se pierden y se deja dicho.
fn finish_alerts(ended: Ended, alerts: &AlertStore, unread_path: Option<&Path>) {
    if let Ended::Reload = ended {
        save_unread_for_reexec(alerts, unread_path);
    } else {
        // Sin re-exec no hay demonio nuevo que los lea (SF BAJO).
        let lost = alerts.snapshot().len();
        if lost > 0 {
            tracing::info!(
                avisos = lost,
                "Dayana se cierra con avisos sin leer, que se pierden"
            );
        }
    }
}

/// Antes del re-exec (C12): suelta el nombre, para que el demonio nuevo lo encuentre libre, y
/// espera a que salgan las respuestas pendientes, entre ellas la de `ReloadConfig`.
async fn close_bus(conn: zbus::Connection) {
    match conn.release_name(BUS_NAME).await {
        Ok(true) => {}
        Ok(false) => tracing::warn!("el nombre del bus no era de este demonio al soltarlo"),
        // El demonio nuevo puede chocar con `NameTaken`, salir con 2 y que systemd lo reinicie.
        Err(e) => {
            tracing::warn!(error = %e, "no se pudo soltar el nombre del bus antes del reinicio")
        }
    }
    if tokio::time::timeout(BUS_CLOSE_GRACE, conn.graceful_shutdown())
        .await
        .is_err()
    {
        tracing::warn!(
            plazo_s = BUS_CLOSE_GRACE.as_secs(),
            "la conexión con el bus no se cerró a tiempo: se reinicia igualmente"
        );
    }
}

/// Rama del bucle principal que terminó.
#[derive(Debug, Clone, Copy)]
enum Ended {
    Signal(&'static str),
    Worker,
    Publisher,
    BusClosed,
    Reaper,
    SignalsClosed,
    /// `ReloadConfig` (F4-U10): reiniciar; `outcome` lee el silencio.
    Reload,
    /// La rama de Meet dejó de atender órdenes (F5-U08b).
    Meet,
}

/// Cómo acaba un cierre pedido: salir con 0 o hacer el re-exec.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Exit {
    Quit,
    Reload { muted: bool },
}

/// Una señal o una recarga son un cierre pedido. Lo demás es una caída: sale con error para que
/// systemd (`Restart=on-failure`) lo reinicie. La recarga lleva el silencio de `voice` en este
/// momento, sea cual sea el estado de la voz.
fn outcome(ended: Ended, voice: &VoiceLink) -> Result<Exit, StartError> {
    match ended {
        Ended::Signal(_) => Ok(Exit::Quit),
        Ended::Reload => Ok(Exit::Reload {
            muted: *voice.muted().borrow(),
        }),
        // `Service` guarda un emisor de la cola mientras vive el bus: no debería pasar.
        Ended::Worker => Err(StartError::Stopped("la cola de peticiones se cerró")),
        Ended::Publisher => Err(StartError::Stopped("el estado dejó de publicarse")),
        Ended::BusClosed => Err(StartError::Stopped(
            "se perdió la conexión con el bus de sesión",
        )),
        Ended::Reaper => Err(StartError::Stopped(
            "dejaron de recogerse los procesos huérfanos",
        )),
        Ended::Meet => Err(StartError::Stopped("Meet dejó de atender órdenes")),
        Ended::SignalsClosed => Err(StartError::Stopped(
            "se cerró la escucha de SIGTERM o SIGINT",
        )),
    }
}

/// Para que el usuario vea quién tiene el nombre: otro Dayana o un impostor. Si no se puede
/// averiguar, solo se omite el dato.
async fn log_name_owner() {
    match name_owner_pid().await {
        Ok(pid) => tracing::warn!(pid, "el nombre {BUS_NAME} ya lo tiene otro proceso"),
        Err(e) => tracing::debug!(error = %e, "no se pudo saber quién tiene el nombre del bus"),
    }
}

async fn name_owner_pid() -> zbus::Result<u32> {
    let conn = zbus::Connection::session().await?;
    let bus = DBusProxy::new(&conn).await?;
    let owner = bus.get_name_owner(BusName::try_from(BUS_NAME)?).await?;
    Ok(bus.get_connection_unix_process_id(owner.into()).await?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dayana::daemon::VoiceState;

    #[test]
    fn only_a_signal_exits_with_0_and_any_other_branch_fails() {
        let voice = VoiceLink::new();
        assert!(outcome(Ended::Signal("SIGTERM"), &voice).is_ok());
        assert!(outcome(Ended::Signal("SIGINT"), &voice).is_ok());
        for ended in [
            Ended::Worker,
            Ended::Publisher,
            Ended::BusClosed,
            Ended::Reaper,
            Ended::Meet,
            // G2 de F2, SF M4: el flujo de señales cerrado no es una señal.
            Ended::SignalsClosed,
        ] {
            let code = outcome(ended, &voice).err().map(|e| e.exit_code());
            assert_eq!(code, Some(2), "{ended:?}");
        }
    }

    // F4-U10 (ADR-31). CONTRATO: `Ended::Reload` (`Copy`, `Debug`) y
    // `Exit { Quit, Reload { muted: bool } }` (`Debug`, `PartialEq`, `Eq`). `outcome(ended, &voice)`
    // da `Result<Exit, StartError>`: una señal es `Quit` y una recarga es `Reload` con el silencio de
    // `voice` al final del cierre (M1 de la G2). `main()` hace el `exec` DESPUÉS de
    // `runtime.shutdown_background()`. El `exec` real no se prueba aquí (va al PC).
    #[test]
    fn a_reload_keeps_the_silence_and_a_signal_just_quits() {
        assert_eq!(
            outcome(Ended::Reload, &VoiceLink::new()).ok(),
            Some(Exit::Reload { muted: false })
        );
        assert_eq!(
            outcome(Ended::Reload, &VoiceLink::with_muted(true)).ok(),
            Some(Exit::Reload { muted: true })
        );
        let muted = VoiceLink::with_muted(true);
        assert_eq!(
            outcome(Ended::Signal("SIGTERM"), &muted).ok(),
            Some(Exit::Quit)
        );
        assert_eq!(
            outcome(Ended::Signal("SIGINT"), &muted).ok(),
            Some(Exit::Quit)
        );
    }

    /// M1 de la G2: el silencio se lee al final, no al aceptar la petición, y no depende del estado
    /// de la voz (`Idle` sin voz, o `PausedLocked` con la pantalla bloqueada).
    #[test]
    fn a_set_muted_during_the_drain_reaches_the_new_daemon_in_any_rest_state() {
        for state in [VoiceState::Idle, VoiceState::PausedLocked] {
            let voice = VoiceLink::new();
            voice.set_state_for_test(state);
            // Un `SetMuted(true)` después de aceptar `ReloadConfig`.
            voice.set_muted_for_test(true);
            assert_eq!(
                outcome(Ended::Reload, &voice).ok(),
                Some(Exit::Reload { muted: true }),
                "{state:?}"
            );
        }
    }

    /// A2 de la G2: el demonio usa `Approvals::from_clock`; `new` (desde 1) repetiría ids tras un
    /// re-exec. Solo mira el código de producción, lo que va antes de este módulo de pruebas.
    #[test]
    fn production_code_never_counts_approval_ids_from_1() {
        let source = include_str!("main_linux.rs");
        let marker = concat!("#[cfg", "(test)]");
        let production = source.split(marker).next().unwrap_or(source);
        assert!(
            source.contains(marker),
            "no se encontró el módulo de pruebas"
        );
        assert!(!production.contains(concat!("Approvals::", "new")));
        assert!(production.contains("Approvals::from_clock()"));
    }

    /// W-P8: sin esta línea la isla iría siempre arriba, aunque `[ui] island_position` diga otra cosa.
    #[test]
    fn the_daemon_publishes_the_configured_island_position() {
        // shortcut: prueba de texto (construir Service necesita el bus); si se extrae la construcción de Service a una función, probarla de verdad.
        // Solo el código de producción y con `concat!`: si no, esta misma línea haría cierta la prueba.
        let source = include_str!("main_linux.rs");
        let production = source
            .split(concat!("#[cfg", "(test)]"))
            .next()
            .unwrap_or(source);
        assert!(
            production.contains(concat!(
                ".with_island_position(",
                "loaded.island_position())"
            )),
            "main_linux.rs debe pasar la posición cargada a Service: sin ello la isla iría siempre arriba"
        );
    }

    /// W-P5: sin esta línea la isla usaría siempre el acento por defecto, aunque `[ui] accent` diga otro.
    #[test]
    fn the_daemon_publishes_the_configured_accent() {
        // shortcut: prueba de texto (construir Service necesita el bus); si se extrae la construcción de Service a una función, probarla de verdad.
        // Solo el código de producción y con `concat!`: si no, esta misma línea haría cierta la prueba.
        let source = include_str!("main_linux.rs");
        let production = source
            .split(concat!("#[cfg", "(test)]"))
            .next()
            .unwrap_or(source);
        assert!(
            production.contains(concat!(".with_accent(", "loaded.accent())")),
            "main_linux.rs debe pasar el acento cargado a Service: sin ello la isla ignoraría [ui] accent"
        );
    }

    #[test]
    fn the_reexec_command_is_the_same_binary_with_muted_only_when_silenced() {
        let exe = Path::new("/usr/bin/dayana");
        let silenced = reexec_command(exe, true);
        assert_eq!(silenced.get_program(), exe.as_os_str());
        assert_eq!(silenced.get_args().collect::<Vec<_>>(), ["--muted"]);
        let normal = reexec_command(exe, false);
        assert_eq!(normal.get_program(), exe.as_os_str());
        assert_eq!(normal.get_args().count(), 0);
        // El demonio nuevo entiende lo que le pasa el viejo.
        let args: Vec<OsString> = silenced.get_args().map(OsString::from).collect();
        assert_eq!(
            daemon::parse_daemon_args(&args).ok(),
            Some(daemon::DaemonMode::Run { muted: true })
        );
    }
}
