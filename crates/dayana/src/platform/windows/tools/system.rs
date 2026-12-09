//! Acciones de sistema en Windows (RF-08.5, RF-08.7, RF-05.10): volumen, micrófono, batería, bloquear,
//! suspender, apagar, reiniciar y cerrar sesión, todo por [`Os`]; la red va a `net` y los procesos, a
//! `process`. Al modelo le llegan textos fijos.

use std::io;
use std::sync::{Arc, mpsc};
use std::time::Duration;

use super::{MAY_LAND, Os, call, net, process};
use crate::exec::{ToolOutput, unavailable};
use crate::policy::Authorized;
use crate::tools::validate::clean_field;
use crate::tools::{Action, SystemAction, done};
use dayana_common::db::Outcome;
use dayana_win32::audio::VolumeStep;
use dayana_win32::power::{PowerStatus, SessionEnd};
use tokio_util::sync::CancellationToken;

/// `SetSuspendState` no vuelve hasta que el equipo despierta: pasado esto sin error, se da por iniciada.
const SUSPEND_WAIT: Duration = Duration::from_secs(2);
const NO_BATTERY: &str = "este equipo no tiene batería";
const BATTERY_FAILED: &str = "no se pudo leer la batería";

pub(crate) async fn run(
    os: Option<&Arc<dyn Os>>,
    a: &Authorized,
    cancel: &CancellationToken,
) -> ToolOutput {
    let Action::System(action) = a.action() else {
        tracing::error!(
            action = a.action().kind(),
            "system: la acción autorizada no es de sistema"
        );
        return done(
            Outcome::NotExecuted,
            "no es una acción de sistema; no se ejecutó",
        );
    };
    // Sin sistema conectado nada se ejecuta (falla cerrado).
    let Some(os) = os else {
        return unavailable();
    };
    match action {
        SystemAction::VolumeUp => step(os, cancel, VolumeStep::Up).await,
        SystemAction::VolumeDown => step(os, cancel, VolumeStep::Down).await,
        SystemAction::VolumeSet { value } if *value > 100 => done(
            Outcome::NotExecuted,
            "el volumen va de 0 a 100; no se cambió",
        ),
        SystemAction::VolumeSet { value } => {
            let value = *value;
            order(
                os,
                cancel,
                "cambiar el volumen",
                &format!("volumen al {value} %"),
                move |os| os.set_speaker_volume(value),
            )
            .await
        }
        SystemAction::Mute => {
            match call(os, cancel, Some(MAY_LAND), "cambiar el silencio", |os| {
                os.toggle_speaker_mute()
            })
            .await
            {
                Ok(true) => done(Outcome::Ok, "sonido silenciado"),
                Ok(false) => done(Outcome::Ok, "sonido activado"),
                Err(out) => out,
            }
        }
        SystemAction::MicMute => {
            order(
                os,
                cancel,
                "silenciar el micrófono",
                "micrófono silenciado",
                |os| os.set_microphone_mute(true),
            )
            .await
        }
        SystemAction::MicUnmute => {
            order(
                os,
                cancel,
                "activar el micrófono",
                "micrófono activado",
                |os| os.set_microphone_mute(false),
            )
            .await
        }
        SystemAction::Lock => {
            order(
                os,
                cancel,
                "bloquear la pantalla",
                "pantalla bloqueada",
                Os::lock,
            )
            .await
        }
        SystemAction::Suspend => suspend(os, cancel).await,
        // No se afirma que ya ocurrió: el sistema solo acepta la orden.
        SystemAction::Poweroff => {
            end(
                os,
                cancel,
                SessionEnd::Poweroff,
                "apagar el equipo",
                "apagando el equipo",
            )
            .await
        }
        SystemAction::Reboot => {
            end(
                os,
                cancel,
                SessionEnd::Reboot,
                "reiniciar el equipo",
                "reiniciando el equipo",
            )
            .await
        }
        SystemAction::Logout => {
            end(
                os,
                cancel,
                SessionEnd::Logoff,
                "cerrar la sesión",
                "cerrando la sesión",
            )
            .await
        }
        SystemAction::Battery => battery(os, cancel).await,
        SystemAction::WifiList
        | SystemAction::WifiConnect { .. }
        | SystemAction::WifiOn
        | SystemAction::WifiOff
        | SystemAction::BtList
        | SystemAction::BtConnect { .. }
        | SystemAction::BtDisconnect { .. } => net::run(os, action, cancel).await,
        SystemAction::ProcessList => process::list(os, cancel).await,
        SystemAction::ProcessKill { pid } => {
            process::kill(os, *pid, a.env().daemon_pid, cancel).await
        }
    }
}

/// Una orden que cambia algo y dice `said` si sale bien.
async fn order(
    os: &Arc<dyn Os>,
    cancel: &CancellationToken,
    what: &str,
    said: &str,
    job: impl FnOnce(&dyn Os) -> io::Result<()> + Send + 'static,
) -> ToolOutput {
    match call(os, cancel, Some(MAY_LAND), what, job).await {
        Ok(()) => done(Outcome::Ok, said),
        Err(out) => out,
    }
}

async fn end(
    os: &Arc<dyn Os>,
    cancel: &CancellationToken,
    how: SessionEnd,
    what: &str,
    said: &str,
) -> ToolOutput {
    order(os, cancel, what, said, move |os| os.end_session(how)).await
}

/// Un paso de volumen, relativo: repetirlo tras un plazo vencido lo haría dos veces.
async fn step(os: &Arc<dyn Os>, cancel: &CancellationToken, step: VolumeStep) -> ToolOutput {
    let (what, said) = match step {
        VolumeStep::Up => ("subir el volumen", "volumen subido"),
        VolumeStep::Down => ("bajar el volumen", "volumen bajado"),
    };
    match call(os, cancel, Some(MAY_LAND), what, move |os| {
        os.step_speaker_volume(step)
    })
    .await
    {
        Ok(level) => done(Outcome::Ok, format!("{said} al {level} %")),
        Err(out) => out,
    }
}

/// Con el equipo dormido la llamada no vuelve: sin error tras [`SUSPEND_WAIT`], `Ok` y la suspensión sigue
/// en su hilo. El plazo es de reloj real (`recv_timeout`), no de tokio, porque con el reloj pausado de las
/// pruebas un `spawn_blocking` en vuelo impide que un temporizador de tokio venza.
async fn suspend(os: &Arc<dyn Os>, cancel: &CancellationToken) -> ToolOutput {
    let own = Arc::clone(os);
    order(
        os,
        cancel,
        "suspender el equipo",
        "suspendiendo el equipo",
        move |_| suspend_within_deadline(own),
    )
    .await
}

/// La orden va en un hilo propio y se espera su resultado hasta [`SUSPEND_WAIT`]: un error antes es
/// error, y pasado el plazo se da por iniciada (el hilo registra él mismo un error tardío).
fn suspend_within_deadline(os: Arc<dyn Os>) -> io::Result<()> {
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("dayana-suspend".into())
        .spawn(move || {
            // Sin lector (ya pasó el plazo), el resultado vuelve en el error del envío.
            if let Err(mpsc::SendError(Err(e))) = tx.send(os.suspend()) {
                tracing::warn!(
                    "system.suspend: la orden acabó con error tras el plazo: {}",
                    clean_field(&e.to_string())
                );
            }
        })?;
    match rx.recv_timeout(SUSPEND_WAIT) {
        Ok(result) => result,
        Err(mpsc::RecvTimeoutError::Timeout) => Ok(()),
        // El hilo murió sin dar resultado (pánico): nunca se cuenta como suspendido.
        Err(mpsc::RecvTimeoutError::Disconnected) => Err(io::Error::other(
            "el hilo de suspender terminó sin resultado",
        )),
    }
}

async fn battery(os: &Arc<dyn Os>, cancel: &CancellationToken) -> ToolOutput {
    let status = match call(os, cancel, None, "leer la batería", Os::power_status).await {
        Ok(status) => status,
        Err(out) => return out,
    };
    battery_text(status)
}

/// Lo que no se sabe no se inventa: ni «sin batería» ni un porcentaje por defecto.
fn battery_text(status: PowerStatus) -> ToolOutput {
    match (status.has_battery, status.percent) {
        (Some(false), _) => done(Outcome::Ok, NO_BATTERY),
        (Some(true), Some(percent)) => {
            let state = match (status.charging, status.ac) {
                (Some(true), _) => "cargando",
                (_, Some(false)) => "descargando",
                (Some(false), Some(true)) => "sin cargar",
                _ => "estado desconocido",
            };
            done(Outcome::Ok, format!("Batería: {percent} % ({state})"))
        }
        _ => {
            tracing::warn!(
                ?status,
                "system.battery: el sistema no dio un estado completo"
            );
            done(Outcome::Error, BATTERY_FAILED)
        }
    }
}
