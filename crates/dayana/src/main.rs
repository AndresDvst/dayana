//! Demonio de Dayana (F1-U09): comprobaciones de arranque, registro filtrado, cola de texto
//! y servidor D-Bus.

use std::path::Path;
use std::pin::pin;
use std::process::ExitCode;
use std::sync::Arc;

use dayana::agent::{Conversation, ToolCtx};
use dayana::daemon::{
    self, QUEUE_CAP, Request, SHUTDOWN_GRACE, StartError, TurnSlot, TurnState, VoiceLink,
};
use dayana::dbus::{
    CloseSlot, Service, ServiceInit, bus_error_to_start, publish_approval, publish_changes,
    publish_transcript,
};
use dayana::exec::{Executor, RealRunner};
use dayana::logging::RedactingMakeWriter;
use dayana::policy::approval::Approvals;
use dayana::policy::caller::{DaemonContext, SudoSlot};
use dayana::providers::Router;
use dayana::reaper;
use dayana::voice::capture::AudioConfig;
use dayana::voice::stt::fallback::from_config;
use dayana::voice::stt::local::helper_path;
use dayana::voice::voice_loop::LockState;
use dayana::voice::{self, Controller, VoiceError, start};
use dayana_common::config::Config;
use dayana_common::db::Db;
use dayana_common::dbus_api::{BUS_NAME, OBJECT_PATH};
use dayana_common::paths::Paths;
use dayana_common::secrets::Secrets;
use dayana_voice::vad::ORT_LIB;
use dayana_voice::wake::WakeDetector;
use rustix::process::{Resource, Rlimit, getuid, setrlimit};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;
use tracing::Level;
use tracing_subscriber::filter::Targets;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use zbus::fdo::DBusProxy;
use zbus::names::BusName;

fn main() -> ExitCode {
    let (paths, config, secrets, no_core) = match prepare() {
        Ok(ready) => ready,
        // Aún no hay registro; el `Display` de `StartError` nunca lleva claves.
        Err(e) => {
            eprintln!("dayana: {e}");
            return ExitCode::from(e.exit_code());
        }
    };
    // Después de cargar los secretos: el filtro necesita conocer las claves.
    let keys = secrets.keys().map(|k| k.expose().to_owned());
    let debug = std::env::var_os("DAYANA_DEBUG").is_some_and(|v| v == "1");
    let level = if debug { Level::DEBUG } else { Level::INFO };
    // DEBUG solo para los crates `dayana*`; hyper, reqwest y el resto siguen en INFO.
    let targets = Targets::new()
        .with_default(Level::INFO)
        .with_target("dayana", level);
    let logger = tracing_subscriber::fmt()
        .with_writer(RedactingMakeWriter::new(keys))
        .with_max_level(level)
        .finish()
        .with(targets);
    if let Err(e) = logger.try_init() {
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
    let served = runtime.block_on(serve(&paths, &config, &secrets));
    // Soltar el runtime esperaría sin plazo a sus hilos bloqueantes (p. ej. un DNS del turno
    // cancelado); el cierre ya esperó lo que tenía que esperar.
    runtime.shutdown_background();
    match served {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            tracing::error!(error = %e, "Dayana termina con error");
            ExitCode::from(e.exit_code())
        }
    }
}

/// Lo que se comprueba antes de que exista el registro, en este orden.
fn prepare() -> Result<(Paths, Config, Secrets, rustix::io::Result<()>), StartError> {
    daemon::refuse_root(getuid().as_raw())?;
    let home = daemon::check_home(std::env::var_os("HOME"))?;
    let paths = Paths::resolve(
        &home,
        std::env::var_os("XDG_CONFIG_HOME").as_deref(),
        std::env::var_os("XDG_DATA_HOME").as_deref(),
    );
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
    let config = Config::load(&paths.config_file)?;
    let secrets = Secrets::load(&paths.secrets_file)?;
    Ok((paths, config, secrets, no_core))
}

async fn serve(paths: &Paths, config: &Config, secrets: &Secrets) -> Result<(), StartError> {
    let db = Db::open(&paths.db_file)?;
    let router = Arc::new(Router::from_config(config, secrets));
    // La misma máquina la usan el turno, el servicio D-Bus y la ranura de la ventana `sudo`.
    let approvals = Approvals::new();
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
    // `Cancel()` alcanza el turno en curso por `slot`; SIGTERM cancela `shutdown`, padre de todos.
    let slot = Arc::new(TurnSlot::default());
    let shutdown = CancellationToken::new();
    let voice_link = VoiceLink::new();
    // Antes de `Service::new`, que se queda con `tx`.
    let voice_queue = tx.clone();
    // `close_app`: el ejecutor pide a la isla y `CloseAppDone` del servicio contesta (F4-U04).
    let close = CloseSlot::new();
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
    });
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
        proveedores = config.providers().len(),
        "Dayana en marcha en D-Bus"
    );
    let home = daemon::check_home(std::env::var_os("HOME"))?;
    // La misma conexión que sirve la interfaz: la música (MPRIS) y `CloseAppRequested` van por ella.
    let executor = Executor::new(RealRunner)
        .with_session_bus(conn.clone())
        .with_close_app(close, conn.clone());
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
    };
    // Hasta saber el bloqueo (U08), `Unknown`: las aprobaciones por voz, desactivadas.
    let (lock_tx, lock) = watch::channel(LockState::Unknown);
    let controller = start::check_pieces(paths, config.voice(), &daemon_exe, Path::new(ORT_LIB))
        // shortcut: sin detector real la voz no arranca, se conecta en F3-U04
        .and_then(|()| Err::<Box<dyn WakeDetector>, _>(VoiceError::Missing(start::DETECTOR)))
        .and_then(|detector| {
            let (speaker, speak_events) = start::speaker(paths, config.voice())?;
            let helper = helper_path(&daemon_exe).ok_or(VoiceError::Missing(start::HELPER))?;
            let stt = from_config(config.voice(), secrets, &paths.models_dir, helper);
            Ok(Controller {
                launcher: start::launcher(),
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
            })
        });
    // Solo con la voz en marcha: sin controlador nadie lee el bloqueo.
    let lock_source = controller
        .is_ok()
        .then(|| voice::lock::feed(conn.clone(), lock_tx));
    // Fijado fuera del `select!`: tras la señal se sigue esperando al mismo trabajador.
    let mut worker = pin!(daemon::run_worker(
        rx,
        &db,
        &router,
        Conversation::new(),
        &tools,
        &slot,
        &shutdown
    ));
    let ended = tokio::select! {
        () = &mut worker => Ended::Worker,
        () = publish_changes(iface.clone(), state_rx, voice_link.state()) => Ended::Publisher,
        () = publish_approval(iface.clone(), approvals.watch()) => Ended::Publisher,
        () = publish_transcript(iface.clone(), voice_link.transcript()) => Ended::Publisher,
        // Si la voz no arranca o se cae, esta rama queda inerte y el modo texto sigue (F3.6).
        never = voice::run_branch(controller) => match never {},
        // Si la vigilancia del bloqueo cae, queda inerte y la voz pasa a `Unknown`.
        never = voice::lock::run_branch(lock_source) => match never {},
        // Si cae el bus, el demonio no puede recibir nada: mejor salir y que lo reinicien.
        () = conn.closed() => Ended::BusClosed,
        // Vital: sin él los adoptados quedan zombis sin límite, y solo termina si cae el
        // controlador de señales de tokio (el mismo de SIGTERM); mejor que systemd lo reinicie.
        () = reaping => Ended::Reaper,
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
    if let Ended::Signal(name) = ended {
        tracing::info!(senal = name, "señal recibida; Dayana se cierra");
        // El turno en curso acaba con su marcador; si no cabe en el plazo, se sale igual con 0.
        if !daemon::drain_worker(&shutdown, &mut worker, SHUTDOWN_GRACE).await {
            // El próximo arranque le añade el marcador (`close_cut_turn`).
            tracing::error!(
                plazo_s = SHUTDOWN_GRACE.as_secs(),
                "el turno en curso no terminó a tiempo: se sale sin esperarlo y puede quedar sin respuesta"
            );
        }
    }
    // Lo suprimido en la última ventana no esperaría a la siguiente: se vuelca ahora.
    if let Some(summary) = iface.get().await.take_deny_summary() {
        tracing::warn!("{summary}");
    }
    outcome(ended)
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
}

/// Solo una señal es un cierre pedido (código 0). Lo demás es una caída: sale con error para
/// que systemd (`Restart=on-failure`) lo reinicie.
fn outcome(ended: Ended) -> Result<(), StartError> {
    match ended {
        Ended::Signal(_) => Ok(()),
        // `Service` guarda un emisor de la cola mientras vive el bus: no debería pasar.
        Ended::Worker => Err(StartError::Stopped("la cola de peticiones se cerró")),
        Ended::Publisher => Err(StartError::Stopped("el estado dejó de publicarse")),
        Ended::BusClosed => Err(StartError::Stopped(
            "se perdió la conexión con el bus de sesión",
        )),
        Ended::Reaper => Err(StartError::Stopped(
            "dejaron de recogerse los procesos huérfanos",
        )),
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

    #[test]
    fn only_a_signal_exits_with_0_and_any_other_branch_fails() {
        assert!(outcome(Ended::Signal("SIGTERM")).is_ok());
        assert!(outcome(Ended::Signal("SIGINT")).is_ok());
        for ended in [
            Ended::Worker,
            Ended::Publisher,
            Ended::BusClosed,
            Ended::Reaper,
            // G2 de F2, SF M4: el flujo de señales cerrado no es una señal.
            Ended::SignalsClosed,
        ] {
            let code = outcome(ended).err().map(|e| e.exit_code());
            assert_eq!(code, Some(2), "{ended:?}");
        }
    }
}
