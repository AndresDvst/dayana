//! Radios con WinRT `Windows.Devices.Radios` (W-12b, RF-07): encender, apagar y leer el Wi-Fi o el
//! Bluetooth. La aprobación (CC-12.4) la decide `dayana`, no este crate.

use std::io;
use std::marker::PhantomData;
use std::thread::sleep;
use std::time::{Duration, Instant};

use windows::Devices::Radios::{Radio, RadioAccessStatus, RadioState};
use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::core::RuntimeType;
use windows_future::{AsyncStatus, IAsyncOperation};

/// Plazo de cada operación asíncrona de WinRT: pasado, se cancela y se devuelve `TimedOut`.
const ASYNC_TIMEOUT: Duration = Duration::from_secs(2);
/// Cada cuánto se mira el estado de la operación mientras se espera.
const POLL_EVERY: Duration = Duration::from_millis(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RadioKind {
    Wifi,
    Bluetooth,
}

/// Si `winrt` (un `RadioKind` de WinRT: Other 0, WiFi 1, MobileBroadband 2, Bluetooth 3, FM 4) es
/// de la clase pedida.
pub(crate) fn matches_kind(kind: RadioKind, winrt: i32) -> bool {
    match kind {
        RadioKind::Wifi => winrt == 1,
        RadioKind::Bluetooth => winrt == 3,
    }
}

/// Un `RadioState` de WinRT (Unknown 0, On 1, Off 2, Disabled 3) como encendida o no. `Disabled`
/// (apagada por el sistema o un interruptor físico) es apagada. `Unknown` y lo que no existe son
/// `InvalidData`: sin saberlo, no se dice ni «encendida» ni «apagada».
pub(crate) fn radio_on(state: i32) -> io::Result<bool> {
    match state {
        1 => Ok(true),
        2 | 3 => Ok(false),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("estado de radio desconocido ({state})"),
        )),
    }
}

fn win_err(api: &str, err: windows::core::Error) -> io::Error {
    io::Error::other(format!("{api}: {err}"))
}

/// COM (MTA) iniciado en el hilo que llama; `CoUninitialize` en el mismo hilo, por eso no es `Send`.
struct ComGuard {
    /// Falso si el hilo ya estaba en otro modo (`RPC_E_CHANGED_MODE`): no hay nada que deshacer.
    owned: bool,
    _not_send: PhantomData<*const ()>,
}

impl ComGuard {
    fn init() -> io::Result<Self> {
        // SAFETY: no hay puntero reservado (`None`) y `COINIT_MULTITHREADED` es un modo válido.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let owned = if hr == RPC_E_CHANGED_MODE {
            false
        } else {
            hr.ok().map_err(|e| win_err("CoInitializeEx", e))?;
            true
        };
        Ok(Self {
            owned,
            _not_send: PhantomData,
        })
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.owned {
            // SAFETY: empareja el `CoInitializeEx` de `init`, en el mismo hilo (no es `Send`).
            unsafe { CoUninitialize() };
        }
    }
}

/// Espera el resultado de `op` hasta `ASYNC_TIMEOUT`. Si se pasa, cancela y da `TimedOut`.
fn wait<T: RuntimeType>(api: &str, op: &IAsyncOperation<T>) -> io::Result<T> {
    let deadline = Instant::now() + ASYNC_TIMEOUT;
    loop {
        let status = op.Status().map_err(|e| win_err(api, e))?;
        // Completada, con error o cancelada: `GetResults` da el valor o el error que corresponda.
        if status != AsyncStatus::Started {
            return op.GetResults().map_err(|e| win_err(api, e));
        }
        if Instant::now() >= deadline {
            // El plazo ya venció: si `Cancel` falla, el error útil sigue siendo `TimedOut`.
            op.Cancel().ok();
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("{api}: sin respuesta en {} s", ASYNC_TIMEOUT.as_secs()),
            ));
        }
        sleep(POLL_EVERY);
    }
}

/// Las radios de esa clase. Sin ninguna, `NotFound`.
fn radios_of(kind: RadioKind) -> io::Result<Vec<Radio>> {
    let all = wait(
        "GetRadiosAsync",
        &Radio::GetRadiosAsync().map_err(|e| win_err("GetRadiosAsync", e))?,
    )?;
    let mut found = Vec::new();
    for radio in all {
        if matches_kind(kind, radio.Kind().map_err(|e| win_err("Kind", e))?.0) {
            found.push(radio);
        }
    }
    if found.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("no hay radio {kind:?}"),
        ));
    }
    Ok(found)
}

fn denied(api: &str, status: RadioAccessStatus) -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!(
            "{api}: el sistema no da acceso a la radio (estado {})",
            status.0
        ),
    )
}

/// Si la radio está encendida (solo lectura). Sin radio de esa clase, `NotFound`.
pub fn radio_state(kind: RadioKind) -> io::Result<bool> {
    let _com = ComGuard::init()?;
    // Con varias radios de la misma clase, basta una encendida.
    let mut any_on = false;
    for radio in radios_of(kind)? {
        any_on |= radio_on(radio.State().map_err(|e| win_err("State", e))?.0)?;
    }
    Ok(any_on)
}

/// Enciende o apaga la radio. `Err` si el sistema no da acceso (`RequestAccessAsync`) o no cambió.
pub fn radio_set(kind: RadioKind, on: bool) -> io::Result<()> {
    let _com = ComGuard::init()?;
    let access = wait(
        "RequestAccessAsync",
        &Radio::RequestAccessAsync().map_err(|e| win_err("RequestAccessAsync", e))?,
    )?;
    if access != RadioAccessStatus::Allowed {
        return Err(denied("RequestAccessAsync", access));
    }
    let target = if on { RadioState::On } else { RadioState::Off };
    for radio in radios_of(kind)? {
        let done = wait(
            "SetStateAsync",
            &radio
                .SetStateAsync(target)
                .map_err(|e| win_err("SetStateAsync", e))?,
        )?;
        if done != RadioAccessStatus::Allowed {
            return Err(denied("SetStateAsync", done));
        }
        let now = radio_on(radio.State().map_err(|e| win_err("State", e))?.0)?;
        if now != on {
            return Err(io::Error::other("la radio no cambió de estado"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_kind_table() {
        use RadioKind::{Bluetooth, Wifi};
        for (kind, winrt, want) in [
            (Wifi, 1, true),
            (Bluetooth, 3, true),
            (Wifi, 3, false),
            (Bluetooth, 1, false),
            (Wifi, 0, false),
            (Wifi, 2, false),
            (Wifi, 4, false),
            (Bluetooth, 0, false),
            (Bluetooth, -1, false),
            (Bluetooth, i32::MAX, false),
        ] {
            assert_eq!(matches_kind(kind, winrt), want, "{kind:?} con {winrt}");
        }
    }

    #[test]
    fn radio_on_table() {
        for (state, want) in [(1, true), (2, false), (3, false)] {
            assert_eq!(
                radio_on(state).expect("estado conocido"),
                want,
                "estado {state}"
            );
        }
        for state in [0, 4, -1, i32::MAX] {
            let e = radio_on(state).expect_err("estado desconocido");
            assert_eq!(e.kind(), io::ErrorKind::InvalidData, "estado {state}");
        }
    }

    // Nunca se prueba `radio_set`: cambiaría el estado real (apagar el Wi-Fi corta la conexión).
    #[test]
    #[ignore = "Wine no tiene `Windows.Devices.Radios` (radio_state da Err); se comprueba en el PC"]
    fn radio_state_reads_real_radios() {
        for kind in [RadioKind::Wifi, RadioKind::Bluetooth] {
            match radio_state(kind) {
                Ok(on) => eprintln!("{kind:?}: {on}"),
                // Un PC sin esa radio no es un fallo.
                Err(e) => assert_eq!(e.kind(), io::ErrorKind::NotFound, "{kind:?}: {e}"),
            }
        }
    }
}
