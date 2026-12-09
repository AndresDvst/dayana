//! `Source`: fuente de bytes del hilo de captura, portable (W-09b). La implementa `Recorder` en
//! Linux y la fuente WASAPI en Windows; las pruebas usan dobles sin descriptor de archivo.

use std::io::{self, Read};
use std::process::ExitStatus;
use std::time::Duration;

/// Fuente de bytes del hilo de captura: `Recorder` en producción, dobles en las pruebas.
pub trait Source: Read + Send {
    /// Cómo salió el proceso detrás de la fuente, si lo hay y ya salió (solo para el registro).
    fn exit_status(&mut self) -> Option<ExitStatus> {
        None
    }

    /// Muestras que la cola de la fuente descartó por ir llena desde que se abrió (solo diagnóstico,
    /// #151). Las fuentes sin cola no descartan nada: 0.
    fn dropped_samples(&self) -> u64 {
        0
    }

    /// Espera hasta `timeout` a que haya datos o EOF: `Ok(true)` si los hay, `Ok(false)` si venció
    /// el plazo. Obligatorio y sin valor por defecto: uno que no espere haría girar el bucle.
    ///
    /// Contrato para quien implemente una fuente (p. ej. la de WASAPI):
    /// - `Ok(true)` quiere decir que el siguiente `read` avanza sin bloquear: da bytes, o 0 si es EOF.
    /// - Sin datos hay que esperar y devolver `Ok(false)`: nunca `Ok(true)` seguido de `WouldBlock`
    ///   en cada `read`, porque el bucle giraría sin descanso.
    /// - `Interrupted` (EINTR) se devuelve tal cual; el bucle vuelve a llamar. Cualquier otro error
    ///   mata la fuente.
    fn wait_readable(&mut self, timeout: Duration) -> io::Result<bool>;
}
