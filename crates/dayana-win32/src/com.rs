//! Piezas comunes de COM y WinRT para `audio`, `media` y las que vengan (W-10b, W-12b).

use std::io;
use std::marker::PhantomData;
use std::sync::OnceLock;
use std::thread::sleep;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED, CoIncrementMTAUsage, CoInitializeEx,
    CoUninitialize,
};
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

/// El HRESULT de un fallo de COM con la API que lo dio, sin el texto del error (que puede llevar rutas).
/// Viaja dentro de un `io::Error`; se recupera con [`com_code_of`].
#[derive(Debug)]
struct ComCode {
    api: &'static str,
    code: i32,
}

impl std::fmt::Display for ComCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {:#010x}", self.api, self.code.cast_unsigned())
    }
}

impl std::error::Error for ComCode {}

/// Como [`com_err`], pero el error solo lleva la etiqueta fija `api` y el HRESULT, no el texto. Lo usa
/// el fondo: el hijo solo puede decir qué llamada falló y con qué número.
pub(crate) fn com_code_err(api: &'static str, err: &windows::core::Error) -> io::Error {
    com_code_error(api, err.code().0)
}

/// [`com_code_err`] con el HRESULT ya extraído (también para las pruebas de quien lo registra).
pub fn com_code_error(api: &'static str, code: i32) -> io::Error {
    io::Error::other(ComCode { api, code })
}

/// La API y el HRESULT de un error hecho con `com_code_err`; `None` si es otro.
pub fn com_code_of(err: &io::Error) -> Option<(&'static str, i32)> {
    err.get_ref()?
        .downcast_ref::<ComCode>()
        .map(|c| (c.api, c.code))
}

/// COM iniciado en el hilo que llama. `CoUninitialize` se llama en el mismo hilo, por eso no es `Send`.
/// Los objetos COM que se creen con él tienen que soltarse antes: se declaran después del guardián.
pub(crate) struct ComGuard {
    /// Falso si el hilo ya estaba en otro modo (`RPC_E_CHANGED_MODE`): no hay nada que deshacer.
    owned: bool,
    _not_send: PhantomData<*const ()>,
}

/// Resultado de mantener vivo el MTA: se calcula una sola vez por proceso.
// shortcut: guarda el `Err` para siempre y pierde el HRESULT (solo queda su texto); falla cerrado,
// mejorar si hace falta el código.
static MTA_KEPT_ALIVE: OnceLock<Result<(), String>> = OnceLock::new();

/// Mantiene el MTA vivo todo el proceso. `windows-core` guarda en un `static` las fábricas ágiles de WinRT
/// (p. ej. la de `Radio`); si el último hilo del MTA llama a `CoUninitialize`, COM descarga las DLL y ese
/// puntero queda colgando (0xC0000005 en la segunda llamada). La cookie no se suelta nunca, a propósito.
pub fn keep_mta_alive() -> io::Result<()> {
    let done = MTA_KEPT_ALIVE.get_or_init(|| {
        // SAFETY: no recibe punteros; la cookie devuelta se descarta a propósito (ver arriba).
        unsafe { CoIncrementMTAUsage() }
            .map(|_cookie| ())
            .map_err(|e| com_err("CoIncrementMTAUsage", e).to_string())
    });
    done.clone().map_err(io::Error::other)
}

impl ComGuard {
    pub(crate) fn init() -> io::Result<Self> {
        keep_mta_alive()?;
        // SAFETY: no hay puntero reservado (`None`) y `COINIT_MULTITHREADED` es un modo válido.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        Self::from_hr(hr, "CoInitializeEx")
    }

    /// COM en un apartamento de un solo hilo (STA) en el hilo que llama. Lo quiere `IFileOperation`
    /// (`recycle`): en STA la operación del shell es síncrona y `GetAnyOperationsAborted` es fiable.
    /// No llama a `keep_mta_alive`: eso metería este hilo en el MTA y el STA daría `RPC_E_CHANGED_MODE`.
    /// Si el hilo ya está en el MTA (`RPC_E_CHANGED_MODE`) no hay STA: `Err`.
    pub(crate) fn init_sta() -> io::Result<Self> {
        // SAFETY: no hay puntero reservado (`None`) y `COINIT_APARTMENTTHREADED` es un modo válido.
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        hr.ok().map_err(|e| com_err("CoInitializeEx(STA)", e))?;
        Ok(Self {
            owned: true,
            _not_send: PhantomData,
        })
    }

    fn from_hr(hr: windows::core::HRESULT, api: &str) -> io::Result<Self> {
        // `S_OK` y `S_FALSE` (ya iniciado con el mismo modo) suman una cuenta que hay que deshacer.
        let owned = if hr == RPC_E_CHANGED_MODE {
            false
        } else {
            hr.ok().map_err(|e| com_err(api, e))?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn com_code_err_keeps_the_hresult() {
        let access_denied = windows::core::HRESULT(0x8007_0005_u32.cast_signed());
        let err = com_code_err("SetWallpaper", &windows::core::Error::from(access_denied));
        assert_eq!(com_code_of(&err), Some(("SetWallpaper", access_denied.0)));
        assert_eq!(err.to_string(), "SetWallpaper: 0x80070005");
        assert_eq!(com_code_of(&io::Error::other("otro")), None);
    }

    #[test]
    fn init_sta_fails_on_a_thread_that_is_already_in_the_mta() {
        std::thread::spawn(|| {
            let _mta = ComGuard::init().expect("MTA");
            assert!(ComGuard::init_sta().is_err(), "no hay STA sobre el MTA");
        })
        .join()
        .expect("el hilo no entra en pánico");
    }
}
