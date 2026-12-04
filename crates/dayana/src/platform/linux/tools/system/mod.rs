//! Herramientas de sistema (F2-U15a; RF-08.5, RF-08.7, RF-05.10):
//!
//! - volumen y micrófono con `wpctl` (PipeWire);
//! - bloquear y suspender (`Allow`), y apagar, reiniciar y cerrar sesión (`Confirm(Power)`), con
//!   `loginctl`, `systemctl` y `gnome-session-quit`;
//! - batería por sysfs, sin lanzar nada.
//!
//! Como `fs::trash`: el programa se busca en el `PATH` fijo del sistema, el argv es fijo y el entorno,
//! mínimo. Al modelo le llegan textos fijos; el detalle, saneado, solo va a `tracing`.

use crate::exec::{CommandRunner, ToolOutput};
use crate::policy::Authorized;
use crate::policy::risk::PolicyEnv;
use crate::tools::validate::clean_field;
use crate::tools::{Action, SystemAction, done, net};
use dayana_common::db::Outcome;
use std::path::PathBuf;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

/// PipeWire y logind contestan en seguida: si pasa de esto, algo va mal.
const TIMEOUT: Duration = Duration::from_secs(10);
const PIPEWIRE: &str = "PipeWire";
const SINK: &str = "@DEFAULT_AUDIO_SINK@";
const SOURCE: &str = "@DEFAULT_AUDIO_SOURCE@";
/// Donde el núcleo publica las fuentes de energía.
const POWER_SUPPLY: &str = "/sys/class/power_supply";
/// Baterías que se listan como mucho: las primeras por nombre.
const MAX_BATTERIES: usize = 8;
/// Con el programa ya lanzado, la orden pudo llegar antes de cancelar.
const CANCELLED: &str = "cancelado; la orden pudo llegar a ejecutarse";
/// Una orden de energía o de sesión que vence el plazo: logind pudo recibirla ya, así que el modelo
/// no debe darla por no hecha y repetirla (SEC B3 de U15a).
pub(crate) const UNCONFIRMED: &str = "no se confirmó; pudo llegar a ejecutarse";
const MUTE_UNKNOWN: &str = "se cambió el silencio, pero no se pudo leer el estado";
const MUTE_CANCELLED: &str = "cancelado; el silencio ya se cambió";
const NO_BATTERY: &str = "este equipo no tiene batería";
const BATTERY_FAILED: &str = "no se pudo leer la batería";

/// Una orden de argv fijo: el programa, sus argumentos, lo que se dice si sale bien y lo que se
/// intentaba hacer, para «no se pudo …».
struct Order {
    program: &'static str,
    args: Vec<String>,
    done: String,
    what: &'static str,
    /// Bloquear, suspender, apagar, reiniciar o cerrar sesión, y un cambio relativo (subir, bajar o
    /// alternar el silencio), que repetido se haría dos veces: si vence el plazo, [`UNCONFIRMED`].
    may_land: bool,
}

fn order(program: &'static str, args: &[&str], done: &str, what: &'static str) -> Order {
    Order {
        program,
        args: owned(args),
        done: done.to_owned(),
        what,
        may_land: false,
    }
}

/// [`order`] de energía o de sesión.
fn session(program: &'static str, args: &[&str], done: &str, what: &'static str) -> Order {
    Order {
        may_land: true,
        ..order(program, args, done, what)
    }
}

fn owned(args: &[&str]) -> Vec<String> {
    args.iter().map(|s| (*s).to_owned()).collect()
}

/// `wpctl set-volume -l 1.0 @DEFAULT_AUDIO_SINK@ <change>`: `-l 1.0` no deja pasar del 100 %.
fn volume(change: &str, done: &str, what: &'static str) -> Order {
    order(
        "wpctl",
        &["set-volume", "-l", "1.0", SINK, change],
        done,
        what,
    )
}

/// Ejecuta la acción de sistema autorizada con el `runner`, buscando los programas (`wpctl`,
/// `loginctl`, `systemctl`, `gnome-session-quit`) en `dirs`. Wi-Fi y Bluetooth van a
/// [`net::run_in`], con las mismas carpetas.
pub async fn run_in<R: CommandRunner>(
    runner: &R,
    a: &Authorized,
    cancel: &CancellationToken,
    dirs: &[PathBuf],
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
    let order = match action {
        // Relativos: repetirlos tras un plazo vencido lo cambiaría dos veces (G2 de F2, SF B5).
        SystemAction::VolumeUp => Order {
            may_land: true,
            ..volume("5%+", "volumen subido", "subir el volumen")
        },
        SystemAction::VolumeDown => Order {
            may_land: true,
            ..volume("5%-", "volumen bajado", "bajar el volumen")
        },
        // `parse` ya rechaza los negativos; más de 100 cabe en `u8`.
        SystemAction::VolumeSet { value } if *value > 100 => {
            return done(Outcome::Error, "el volumen va de 0 a 100; no se cambió");
        }
        SystemAction::VolumeSet { value } => volume(
            &format!("{value}%"),
            &format!("volumen al {value} %"),
            "cambiar el volumen",
        ),
        SystemAction::Mute => return mute(runner, a.env(), cancel, dirs).await,
        SystemAction::MicMute => order(
            "wpctl",
            &["set-mute", SOURCE, "1"],
            "micrófono silenciado",
            "silenciar el micrófono",
        ),
        SystemAction::MicUnmute => order(
            "wpctl",
            &["set-mute", SOURCE, "0"],
            "micrófono activado",
            "activar el micrófono",
        ),
        SystemAction::Lock => session(
            "loginctl",
            &["lock-session"],
            "pantalla bloqueada",
            "bloquear la pantalla",
        ),
        SystemAction::Suspend => session(
            "systemctl",
            &["suspend"],
            "suspendiendo el equipo",
            "suspender el equipo",
        ),
        // El turno registra la fila «pedida» de estas tres antes de lanzarlas (RF-08.3, M3).
        SystemAction::Poweroff => session(
            "systemctl",
            &["poweroff"],
            "apagando el equipo",
            "apagar el equipo",
        ),
        SystemAction::Reboot => session(
            "systemctl",
            &["reboot"],
            "reiniciando el equipo",
            "reiniciar el equipo",
        ),
        SystemAction::Logout => session(
            "gnome-session-quit",
            &["--logout", "--no-prompt"],
            "cerrando la sesión",
            "cerrar la sesión",
        ),
        SystemAction::WifiList
        | SystemAction::WifiConnect { .. }
        | SystemAction::WifiOn
        | SystemAction::WifiOff
        | SystemAction::BtList
        | SystemAction::BtConnect { .. }
        | SystemAction::BtDisconnect { .. } => return net::run_in(runner, a, cancel, dirs).await,
        // `battery` y los procesos (`tools::process`) no lanzan nada.
        SystemAction::Battery | SystemAction::ProcessList | SystemAction::ProcessKill { .. } => {
            tracing::error!(action = ?action, "system: esta acción no se lanza por aquí");
            return done(
                Outcome::NotExecuted,
                "esta acción no va por aquí; no se ejecutó",
            );
        }
    };
    let package = (order.program == "wpctl").then_some(PIPEWIRE);
    let (program, vars) = match prepare(order.program, package, a.env(), dirs) {
        Ok(found) => found,
        Err(out) => return out,
    };
    let out = runner
        .run(spec(program, &order.args, vars, a.env(), TIMEOUT), cancel)
        .await;
    match check(&out, order.program, order.what, order.may_land) {
        Ok(()) => ToolOutput {
            content: order.done,
            outcome: Outcome::Ok,
            exit_code: out.exit_code,
        },
        Err(failed) => failed,
    }
}

/// `wpctl set-mute … toggle` y, después, `wpctl get-volume …` para decir cómo quedó.
async fn mute<R: CommandRunner>(
    runner: &R,
    env: &PolicyEnv,
    cancel: &CancellationToken,
    dirs: &[PathBuf],
) -> ToolOutput {
    let (wpctl, vars) = match prepare("wpctl", Some(PIPEWIRE), env, dirs) {
        Ok(found) => found,
        Err(out) => return out,
    };
    let toggle = spec(
        wpctl.clone(),
        &owned(&["set-mute", SINK, "toggle"]),
        vars.clone(),
        env,
        TIMEOUT,
    );
    let toggled = runner.run(toggle, cancel).await;
    // Alterna: repetirlo tras un plazo vencido lo dejaría como estaba (G2 de F2, SF B5).
    if let Err(failed) = check(&toggled, "wpctl", "cambiar el silencio", true) {
        return failed;
    }
    let read = spec(wpctl, &owned(&["get-volume", SINK]), vars, env, TIMEOUT);
    let state = runner.run(read, cancel).await;
    // El silencio ya cambió: no leer el estado no es un fallo de la orden. `check` ya dejó el
    // detalle en el registro.
    let content = match check(&state, "wpctl", "leer el volumen", false) {
        // Se canceló el turno, pero el cambio ya está hecho: que no parezca que no pasó nada.
        Err(failed) if failed.outcome == Outcome::Cancelled => {
            return ToolOutput {
                content: MUTE_CANCELLED.to_owned(),
                outcome: Outcome::Cancelled,
                exit_code: toggled.exit_code,
            };
        }
        Err(_) => MUTE_UNKNOWN,
        // `wpctl get-volume` escribe «Volume: 0.40» y, si está silenciado, « [MUTED]» detrás.
        Ok(()) => {
            let text = String::from_utf8_lossy(&state.stdout);
            if !text.starts_with("Volume:") {
                tracing::warn!(
                    stdout = %clean_field(&text),
                    "system: wpctl get-volume no dio el volumen"
                );
                MUTE_UNKNOWN
            } else if text.contains("[MUTED]") {
                "sonido silenciado"
            } else {
                "sonido activado"
            }
        }
    };
    ToolOutput {
        content: content.to_owned(),
        outcome: Outcome::Ok,
        exit_code: toggled.exit_code,
    }
}

mod battery;
mod launch;

pub(crate) use battery::battery;
pub use battery::battery_in;
pub(crate) use launch::{check, in_scope, launcher_env, prepare, spec, var_of};
