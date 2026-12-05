//! Audio de Windows (W-09a 2b; RF-02, RF-03, RF-05, CC-01, ADR-69): captura WASAPI, reproductor PCM
//! con parada inmediata y vigilante del bloqueo de sesión.
//!
//! Lo puro (la cola de la captura, el troceo del reproductor, el estado del bloqueo) no lleva `cfg`
//! y se prueba también en Linux; lo que toca WASAPI y WTS es `cfg(windows)`. Todo el `unsafe` vive en
//! `dayana-win32` (ADR-72).
//!
//! DESVÍO ACEPTADO: `Source`, `Speaker` y `LockState` de `dayana` viven en `dayana::voice`, que solo
//! compila en Linux. Los `impl` (`impl Source for WasapiSource`, el `Speaker` con Piper y la
//! conversión al `LockState` de `dayana`) y la prueba «al bloquear, el doble deja de leer» van a W-09b.

pub mod capture;
pub mod lock;
pub mod player;

/// COM en MTA para el hilo que lo crea; `Drop` lo cierra. Los objetos de WASAPI se crean después
/// y se sueltan antes (se declaran más abajo en el mismo ámbito).
#[cfg(windows)]
pub(crate) struct ComGuard;

#[cfg(windows)]
impl ComGuard {
    pub(crate) fn init() -> std::io::Result<ComGuard> {
        /// `RPC_E_CHANGED_MODE`: el hilo ya es STA.
        const RPC_E_CHANGED_MODE: i32 = 0x8001_0106_u32.cast_signed();
        // Si el MTA muriese entre dos aperturas, la segunda llamada cae con 0xC0000005 (lección de W-12b).
        dayana_win32::keep_mta_alive()?;
        let hr = wasapi::initialize_mta();
        if hr.is_ok() {
            Ok(ComGuard)
        } else if hr.0 == RPC_E_CHANGED_MODE {
            Err(std::io::Error::other(
                "CoInitializeEx: el hilo ya usa COM en modo STA; el audio necesita un hilo MTA",
            ))
        } else {
            Err(std::io::Error::other(format!(
                "CoInitializeEx: 0x{:08X}",
                hr.0
            )))
        }
    }
}

#[cfg(windows)]
impl Drop for ComGuard {
    fn drop(&mut self) {
        wasapi::deinitialize();
    }
}

/// Error de WASAPI como `io::Error` con el nombre de la operación.
#[cfg(windows)]
pub(crate) fn wasapi_err(what: &str, e: wasapi::WasapiError) -> std::io::Error {
    std::io::Error::other(format!("{what}: {e}"))
}

/// Si pasa tanto tiempo sin ningún evento del micrófono, se da por muerto.
pub(crate) const NO_EVENT_LIMIT: std::time::Duration = std::time::Duration::from_secs(2);
