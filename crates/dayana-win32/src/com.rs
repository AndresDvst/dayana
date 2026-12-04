//! Piezas comunes de COM y WinRT para `audio`, `media` y las que vengan (W-10b, W-12b).

use std::io;
use std::marker::PhantomData;
use std::thread::sleep;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::core::RuntimeType;
use windows_future::{AsyncStatus, IAsyncOperation};

/// Plazo TOTAL de una llamada pública que espera operaciones asíncronas de WinRT. `IAsyncOperation::get()`
/// espera sin límite, y una app de música que se porte mal dejaría colgado al demonio; pasado el plazo se
/// cancela y se devuelve `TimedOut`.
pub(crate) const ASYNC_TIMEOUT: Duration = Duration::from_secs(2);
/// Cada cuánto se mira el estado de la operación mientras se espera.
const POLL_EVERY: Duration = Duration::from_millis(10);

/// Error de COM o WinRT como `io::Error`, con el nombre de la API por delante.
pub(crate) fn com_err(api: &str, err: windows::core::Error) -> io::Error {
    io::Error::other(format!("{api}: {err}"))
}

/// COM iniciado en el hilo que llama. `CoUninitialize` se llama en el mismo hilo, por eso no es `Send`.
/// Los objetos COM que se creen con él tienen que soltarse antes: se declaran después del guardián.
pub(crate) struct ComGuard {
    /// Falso si el hilo ya estaba en otro modo (`RPC_E_CHANGED_MODE`): no hay nada que deshacer.
    owned: bool,
    _not_send: PhantomData<*const ()>,
}

impl ComGuard {
    pub(crate) fn init() -> io::Result<Self> {
        // SAFETY: no hay puntero reservado (`None`) y `COINIT_MULTITHREADED` es un modo válido.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        // `S_OK` y `S_FALSE` (ya iniciado con el mismo modo) suman una cuenta que hay que deshacer.
        let owned = if hr == RPC_E_CHANGED_MODE {
            false
        } else {
            hr.ok().map_err(|e| com_err("CoInitializeEx", e))?;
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
            // SAFETY: empareja el `CoInitializeEx` de `init`, en el mismo hilo (el guardián no es `Send`).
            unsafe { CoUninitialize() };
        }
    }
}

/// Espera el resultado de `op` hasta `deadline`, que la función pública calcula una vez (`Instant::now() +
/// ASYNC_TIMEOUT`) y comparte entre todas sus esperas. Si se pasa, cancela y da `TimedOut`.
pub(crate) fn wait<T: RuntimeType>(
    api: &str,
    op: &IAsyncOperation<T>,
    deadline: Instant,
) -> io::Result<T> {
    loop {
        let status = op.Status().map_err(|e| com_err(api, e))?;
        // Completada, con error o cancelada: `GetResults` da el valor o el error que corresponda.
        if status != AsyncStatus::Started {
            return op.GetResults().map_err(|e| com_err(api, e));
        }
        if Instant::now() >= deadline {
            // El plazo ya venció: si `Cancel` falla, el error útil sigue siendo `TimedOut`.
            op.Cancel().ok();
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!(
                    "{api}: sin respuesta en {} s; la orden pudo aplicarse, no se reintenta",
                    ASYNC_TIMEOUT.as_secs()
                ),
            ));
        }
        sleep(POLL_EVERY);
    }
}
