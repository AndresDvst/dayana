//! Demonio de Dayana (F1-U09a): comprobaciones de arranque, registro filtrado y cola de texto.

use std::process::ExitCode;

use dayana::agent::Conversation;
use dayana::daemon::{self, QUEUE_CAP, Request, StartError, State};
use dayana::logging::RedactingMakeWriter;
use dayana::providers::Router;
use dayana_common::config::Config;
use dayana_common::db::Db;
use dayana_common::paths::Paths;
use dayana_common::secrets::Secrets;
use rustix::process::{DumpableBehavior, getuid, set_dumpable_behavior};
use tokio::sync::{mpsc, watch};
use tracing::Level;
use tracing_subscriber::filter::Targets;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

/// Arranque fallido: el mismo código que `StartError::exit_code`.
const START_FAILED: u8 = 2;

fn main() -> ExitCode {
    let (paths, config, secrets, dumpable) = match prepare() {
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
        return ExitCode::from(START_FAILED);
    }
    // El gancho por defecto escribe en stderr sin filtro; así el pánico pasa por el registro.
    std::panic::set_hook(Box::new(|info| tracing::error!(panico = %info, "pánico")));
    if let Err(e) = dumpable {
        // Endurecimiento, no requisito para arrancar: se avisa y se sigue.
        tracing::warn!(error = %e, "PR_SET_DUMPABLE falló; un volcado de memoria podría incluir las claves");
    }
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            tracing::error!(error = %e, "no se pudo iniciar tokio");
            return ExitCode::from(START_FAILED);
        }
    };
    match runtime.block_on(serve(&paths, &config, &secrets)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            tracing::error!(error = %e, "no se pudo arrancar");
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
    // Antes de cargar las claves, para que ningún volcado las contenga. El fallo se avisa
    // cuando ya hay registro.
    let dumpable = set_dumpable_behavior(DumpableBehavior::NotDumpable);
    let config = Config::load(&paths.config_file)?;
    let secrets = Secrets::load(&paths.secrets_file)?;
    Ok((paths, config, secrets, dumpable))
}

async fn serve(paths: &Paths, config: &Config, secrets: &Secrets) -> Result<(), StartError> {
    let db = Db::open(&paths.db_file)?;
    let router = Router::from_config(config, secrets);
    // shortcut: sin D-Bus el demonio no recibe peticiones, lo conecta F1-U09b.
    let (_tx, rx) = mpsc::channel::<Request>(QUEUE_CAP);
    let (state, _) = watch::channel(State::Idle);
    tracing::info!(
        proveedores = config.providers().len(),
        "Dayana en marcha (sin D-Bus todavía: no se aceptan peticiones hasta F1-U09b)"
    );
    daemon::run_worker(rx, &db, &router, Conversation::new(), state).await;
    Ok(())
}
