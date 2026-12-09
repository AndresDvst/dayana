//! Wi-Fi y Bluetooth en Windows (`wifi_*`, `bt_*`; RF-07, ADR-70), por [`Os`]. Los textos son los de Linux
//! (`platform/linux/tools/net.rs`): ese módulo no compila en Windows, así que se copian. SSID y nombres
//! son texto ajeno y pasan por `clean_field`; el detalle del sistema solo va a `tracing`.
//! CC-12.4 (contenido ajeno) lo decide la política común antes de llegar aquí.

use std::cmp::Reverse;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use super::{MAY_LAND, Os, call, failed, raw};
use crate::exec::ToolOutput;
use crate::tools::SystemAction;
use crate::tools::done;
use crate::tools::validate::clean_field;
use dayana_common::db::Outcome;
use dayana_common::is_unsafe_char;
use dayana_win32::{HARDWARE_OFF, RadioKind};
use tokio_util::sync::CancellationToken;

const MAX_NETWORKS: usize = 20;
/// Más largo no es el nombre de una red que alguien diga en voz alta (como en Linux).
const MAX_NAME: usize = 64;
/// Tras pedir la conexión, una lectura por segundo hasta este número: Windows conecta de forma asíncrona.
const CONFIRM_READS: u32 = 10;
const CONFIRM_EVERY: Duration = Duration::from_secs(1);
const NO_NETWORKS: &str = "no se ve ninguna red Wi-Fi";
const RADIO_UNKNOWN: &str = "no se ve ninguna red Wi-Fi (no se pudo comprobar si está encendido)";
const WIFI_DISABLED: &str = "el Wi-Fi está apagado";
// Windows no lista un adaptador desactivado: «no hay» y «apagado en el Administrador» se ven igual.
const NO_ADAPTER: &str = "no hay adaptador Bluetooth o está desactivado";
const BT_DISABLED: &str = "el Bluetooth está apagado";
const NO_DEVICES: &str = "no hay dispositivos Bluetooth emparejados";
const INVALID_NAME: &str = "nombre no válido; no se ejecutó";
const NOT_SAVED: &str = "no hay ninguna red guardada con ese nombre; no se conectó";
const NO_WIFI_ADAPTER: &str = "no hay adaptador Wi-Fi o está desactivado; no se conectó";
const NO_WIFI_RADIO: &str = "no hay radio Wi-Fi; no se cambió nada";
const BT_BY_NAME: &str =
    "Windows no permite conectar ni desconectar por nombre; hazlo desde Configuración";
/// Una lectura cancelada no deja nada hecho, al contrario que una orden.
const READ_CANCELLED: &str = "cancelado; no se cambió nada";
const WIFI_OFF: &str =
    "Wi-Fi apagado; si no hay otra conexión, Dayana no podrá hablar con el modelo hasta encenderlo";

pub(crate) async fn run(
    os: &Arc<dyn Os>,
    action: &SystemAction,
    cancel: &CancellationToken,
) -> ToolOutput {
    match action {
        SystemAction::WifiList => wifi_list(os, cancel).await,
        SystemAction::WifiConnect { name } => wifi_connect(os, cancel, name).await,
        SystemAction::WifiOn => {
            radio(os, cancel, true, "encender el Wi-Fi", "Wi-Fi encendido").await
        }
        // shortcut: sin otra conexión, la siguiente petición al modelo falla y Dayana no puede
        // volver a encenderlo por sí misma; se avisa en el texto. Mejorarlo cuando haya órdenes
        // locales sin modelo, es decir, un modo sin conexión.
        SystemAction::WifiOff => radio(os, cancel, false, "apagar el Wi-Fi", WIFI_OFF).await,
        SystemAction::BtList => bt_list(os, cancel).await,
        SystemAction::BtConnect { name } => {
            bt_order(os, cancel, name, |os, n| os.bt_connect(n)).await
        }
        SystemAction::BtDisconnect { name } => {
            bt_order(os, cancel, name, |os, n| os.bt_disconnect(n)).await
        }
        // shortcut: una variante de red nueva no da error de compilación aquí (solo la llama `system.rs`);
        // pasar a una función por acción si `run` tiene otro llamador.
        _ => {
            tracing::error!("net: esta acción no se lanza por aquí");
            done(
                Outcome::NotExecuted,
                "esta acción no va por aquí; no se ejecutó",
            )
        }
    }
}

/// Registra el error del sistema (saneado) y da «no se pudo `what`», sin el detalle.
fn failed_by(e: &io::Error, what: &str) -> ToolOutput {
    tracing::warn!(
        kind = ?e.kind(),
        "net: no se pudo {what}: {}",
        clean_field(&e.to_string())
    );
    failed(what)
}

async fn wifi_list(os: &Arc<dyn Os>, cancel: &CancellationToken) -> ToolOutput {
    let mut networks = match call(
        os,
        cancel,
        Some(READ_CANCELLED),
        "ver las redes Wi-Fi",
        |os| os.wifi_list(),
    )
    .await
    {
        Ok(networks) => networks,
        Err(out) => return out,
    };
    if networks.is_empty() {
        let state = raw(
            os,
            cancel,
            Some(READ_CANCELLED),
            "ver si el Wi-Fi está encendido",
            |os| os.radio_state(RadioKind::Wifi),
        )
        .await;
        return done(
            Outcome::Ok,
            match state {
                Ok(Ok(false)) => WIFI_DISABLED,
                Ok(Ok(true)) => NO_NETWORKS,
                Ok(Err(e)) => {
                    // Solo al registro: la lista vacía se da igual, con su motivo desconocido.
                    failed_by(&e, "ver si el Wi-Fi está encendido");
                    RADIO_UNKNOWN
                }
                Err(out) => return out,
            },
        );
    }
    networks.sort_by_key(|n| Reverse(n.signal));
    let left_out = networks.len().saturating_sub(MAX_NETWORKS);
    networks.truncate(MAX_NETWORKS);
    let mut content = networks
        .iter()
        .map(|n| {
            format!(
                "{} · {} % · {}{}",
                clean_field(&n.ssid),
                n.signal,
                if n.secured { "protegida" } else { "abierta" },
                if n.connected { " (conectada)" } else { "" }
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    if left_out > 0 {
        content.push_str(&format!("\n(+{left_out} redes más)"));
    }
    done(Outcome::Ok, content)
}

/// El nombre que se pide: no vacío, de hasta [`MAX_NAME`] caracteres y sin nada de `is_unsafe_char`.
fn valid_name(name: &str) -> Result<(), ToolOutput> {
    if name.is_empty() || name.chars().count() > MAX_NAME || name.chars().any(is_unsafe_char) {
        tracing::info!(
            chars = name.chars().count(),
            "net: wifi_connect con un nombre no válido"
        );
        return Err(done(Outcome::Error, INVALID_NAME));
    }
    Ok(())
}

/// Solo a una red ya guardada; Windows contesta si la acepta y la conexión llega después, así que se
/// confirma con `wifi_list`. Nunca se dice «conectado» sin verlo.
async fn wifi_connect(os: &Arc<dyn Os>, cancel: &CancellationToken, name: &str) -> ToolOutput {
    if let Err(out) = valid_name(name) {
        return out;
    }
    let ssid = name.to_owned();
    match raw(
        os,
        cancel,
        Some(MAY_LAND),
        "conectar a la red Wi-Fi",
        move |os| os.wifi_connect(&ssid),
    )
    .await
    {
        Ok(Ok(())) => {}
        Ok(Err(e)) if e.kind() == io::ErrorKind::NotConnected => {
            tracing::info!("net: wifi_connect sin adaptador Wi-Fi");
            return done(Outcome::Error, NO_WIFI_ADAPTER);
        }
        Ok(Err(e)) if e.kind() == io::ErrorKind::NotFound => {
            tracing::info!("net: wifi_connect sin red guardada con ese nombre");
            return done(Outcome::Error, NOT_SAVED);
        }
        Ok(Err(e)) => return failed_by(&e, "conectar a la red Wi-Fi"),
        Err(out) => return out,
    }
    let label = clean_field(name);
    // Un fallo pasajero de la lectura no corta la confirmación; el segundo seguido, sí.
    let mut read_failed = false;
    for _ in 0..CONFIRM_READS {
        // La orden ya salió: cancelar aquí es `MAY_LAND`, igual que durante ella.
        tokio::select! {
            biased;
            () = cancel.cancelled() => return done(Outcome::Cancelled, MAY_LAND),
            () = tokio::time::sleep(CONFIRM_EVERY) => {}
        }
        let read = raw(
            os,
            cancel,
            Some(MAY_LAND),
            "comprobar la conexión Wi-Fi",
            |os| os.wifi_list(),
        )
        .await;
        match read {
            Ok(Ok(networks)) => {
                read_failed = false;
                if networks.iter().any(|n| n.connected && n.ssid == name) {
                    return done(Outcome::Ok, format!("conectado a {label}"));
                }
            }
            Ok(Err(e)) if !read_failed => {
                read_failed = true;
                failed_by(&e, "comprobar la conexión Wi-Fi");
            }
            // Cancelada: ya es `MAY_LAND`. Un fallo de la tarea, o un segundo error seguido, deja la conexión sin comprobar.
            Err(out) if out.outcome == Outcome::Cancelled => return out,
            other => {
                if let Ok(Err(e)) = &other {
                    failed_by(e, "comprobar la conexión Wi-Fi");
                }
                return done(
                    Outcome::Ok,
                    format!(
                        "Windows aceptó la petición, pero no se pudo comprobar si está conectado a {label}"
                    ),
                );
            }
        }
    }
    done(
        Outcome::Ok,
        format!("Windows aceptó la petición, pero todavía no está conectado a {label}"),
    )
}

/// Enciende o apaga las radios Wi-Fi. Un `Err` puede haberse aplicado a una parte de ellas.
async fn radio(
    os: &Arc<dyn Os>,
    cancel: &CancellationToken,
    on: bool,
    what: &str,
    said: &str,
) -> ToolOutput {
    match raw(os, cancel, Some(MAY_LAND), what, move |os| {
        os.radio_set(RadioKind::Wifi, on)
    })
    .await
    {
        Ok(Ok(())) => done(Outcome::Ok, said),
        Ok(Err(e)) => {
            failed_by(&e, what);
            if e.kind() == io::ErrorKind::NotFound {
                done(
                    Outcome::Error,
                    format!("no se pudo {what}: {NO_WIFI_RADIO}"),
                )
            } else if e.to_string().contains(HARDWARE_OFF) {
                // `dayana-win32` aún no distingue hardware apagado por `kind`.
                done(
                    Outcome::Error,
                    format!("no se pudo {what}: la radio está {HARDWARE_OFF}"),
                )
            } else {
                done(
                    Outcome::Error,
                    format!("no se pudo {what}; puede que se aplicara a una parte"),
                )
            }
        }
        Err(out) => out,
    }
}

async fn bt_list(os: &Arc<dyn Os>, cancel: &CancellationToken) -> ToolOutput {
    const WHAT: &str = "ver los dispositivos Bluetooth";
    match raw(os, cancel, Some(READ_CANCELLED), WHAT, |os| os.bt_devices()).await {
        Ok(Ok(devices)) if devices.is_empty() => done(Outcome::Ok, NO_DEVICES),
        Ok(Ok(devices)) => done(
            Outcome::Ok,
            devices
                .iter()
                .map(|d| {
                    format!(
                        "{} · {}{}",
                        clean_field(&d.name),
                        clean_field(&d.address),
                        if d.connected { " (conectado)" } else { "" }
                    )
                })
                .collect::<Vec<_>>()
                .join("\n"),
        ),
        Ok(Err(e)) if e.kind() == io::ErrorKind::NotFound => {
            tracing::info!("net: bt_devices sin radio: {}", clean_field(&e.to_string()));
            let state = raw(
                os,
                cancel,
                Some(READ_CANCELLED),
                "ver si el Bluetooth está encendido",
                |os| os.radio_state(RadioKind::Bluetooth),
            )
            .await;
            match state {
                Ok(Ok(false)) => done(Outcome::Error, BT_DISABLED),
                Ok(Err(se)) if se.kind() == io::ErrorKind::NotFound => {
                    done(Outcome::Error, NO_ADAPTER)
                }
                // Radio encendida (o ilegible) y sin dispositivos legibles: «no hay adaptador» sería falso.
                Ok(Ok(true)) => failed_by(&e, WHAT),
                Ok(Err(se)) => {
                    failed_by(&se, "ver si el Bluetooth está encendido");
                    failed_by(&e, WHAT)
                }
                Err(out) => out,
            }
        }
        Ok(Err(e)) => failed_by(&e, WHAT),
        Err(out) => out,
    }
}

/// Conectar o desconectar por nombre: hoy Windows no lo permite (`Unsupported`); el nombre lo valida `Os`.
async fn bt_order(
    os: &Arc<dyn Os>,
    cancel: &CancellationToken,
    name: &str,
    job: impl FnOnce(&dyn Os, &str) -> io::Result<()> + Send + 'static,
) -> ToolOutput {
    const WHAT: &str = "cambiar la conexión Bluetooth";
    let name = name.to_owned();
    match raw(os, cancel, Some(MAY_LAND), WHAT, move |os| job(os, &name)).await {
        Ok(Ok(())) => done(
            Outcome::Ok,
            "orden enviada; comprueba el estado con bt_list",
        ),
        Ok(Err(e)) if e.kind() == io::ErrorKind::Unsupported => done(Outcome::Error, BT_BY_NAME),
        Ok(Err(e)) if e.kind() == io::ErrorKind::InvalidInput => done(Outcome::Error, INVALID_NAME),
        Ok(Err(e)) => failed_by(&e, WHAT),
        Err(out) => out,
    }
}
