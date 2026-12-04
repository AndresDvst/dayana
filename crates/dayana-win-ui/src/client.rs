//! W-06b, tanda C (#34, ADR-65, RNF-04): el cliente de la tubería, sin nada de Windows. Todo lo que
//! decide algo (el *nonce*, el reintento, el orden del saludo, qué se acepta del servidor) vive aquí
//! y se prueba en Linux con un [`Transport`] doble; `named_pipe` solo pone la tubería real debajo.

use std::io::{self, Read};
use std::time::Duration;

use crate::{Connector, Launch, Link, LinkError, Nonce};

/// Como mucho se espera esto a que el demonio escriba el *nonce* en el *handle* heredado (D8).
pub const NONCE_TIMEOUT: Duration = Duration::from_secs(5);
/// Como mucho se espera esto a la primera `Prop` tras el `Hello` (D8).
pub const FIRST_PROP_TIMEOUT: Duration = Duration::from_secs(5);
/// Como mucho se reintenta esto en total ante `ERROR_PIPE_BUSY` (D8).
pub const BUSY_BUDGET: Duration = Duration::from_secs(5);
/// Pausa entre reintentos ante `ERROR_PIPE_BUSY`.
pub const BUSY_STEP: Duration = Duration::from_millis(20);
/// `ERROR_PIPE_BUSY`: todas las instancias de la tubería están ocupadas.
pub const ERROR_PIPE_BUSY: i32 = 231;

/// Lee el *nonce* del *handle* heredado: exactamente 32 bytes y el final. Cualquier otra cosa (menos,
/// más, un error a medias o no terminar en `within`) es [`LinkError::NonceUnavailable`].
pub fn read_nonce<R: Read + Send + 'static>(
    _reader: R,
    within: Duration,
) -> Result<Nonce, LinkError> {
    todo!("W-06b C: leer 32 bytes y EOF con plazo ({within:?})")
}

/// Abre con reintentos mientras el error sea `ERROR_PIPE_BUSY`: hace `pause(step)` entre intentos y
/// da [`LinkError::Busy`] cuando las pausas sumarían más de `budget`. Cualquier otro error no se
/// reintenta: [`LinkError::Closed`].
pub fn retry_busy<T>(
    _open: impl FnMut() -> io::Result<T>,
    _pause: impl FnMut(Duration),
    budget: Duration,
    step: Duration,
) -> Result<T, LinkError> {
    todo!("W-06b C: reintentar ERROR_PIPE_BUSY ({budget:?}, {step:?})")
}

/// Un extremo de la tubería ya abierto. Es síncrono; el real lo respalda un hilo de tokio.
pub trait Transport {
    /// PID del proceso servidor (`GetNamedPipeServerProcessId`).
    fn server_pid(&self) -> io::Result<u32>;
    /// Escribe una línea entera (con su `\n`).
    fn write_line(&mut self, line: &[u8]) -> io::Result<()>;
    /// La siguiente línea sin su `\n`; `Ok(None)` si el servidor cerró. `timeout`: `None` espera sin
    /// límite; si pasa, `Err(TimedOut)`. Una línea de más de `MAX_LINE` es `Err(InvalidData)` y quien
    /// implementa no acumula más del tope.
    fn read_line(&mut self, timeout: Option<Duration>) -> io::Result<Option<Vec<u8>>>;
}

/// Cómo se abre la tubería: una vez por intento.
pub trait Opener {
    type Transport: Transport + 'static;
    fn open(&self) -> io::Result<Self::Transport>;
}

/// El [`Connector`] de verdad: reintenta ante `ERROR_PIPE_BUSY`, comprueba al servidor y saluda.
pub struct PipeConnector<O> {
    // RED: lo usa la implementación.
    #[allow(dead_code)]
    opener: O,
    busy_budget: Duration,
}

impl<O: Opener> PipeConnector<O> {
    pub fn new(opener: O) -> Self {
        Self {
            opener,
            busy_budget: BUSY_BUDGET,
        }
    }

    /// Cambia el plazo de reintentos ante `ERROR_PIPE_BUSY` (las pruebas lo acortan).
    #[must_use]
    pub fn with_busy_budget(self, budget: Duration) -> Self {
        Self {
            busy_budget: budget,
            ..self
        }
    }
}

impl<O: Opener> Connector for PipeConnector<O> {
    /// Orden: abrir, PID del servidor (si no es `launch.server_pid` ni se escribe un byte), `Hello`,
    /// primera `Prop` (D8). Un `Reply` de un `id` que no se pidió, un rol desconocido o una línea que
    /// no se entiende cierran el enlace (D7).
    fn connect(&self, launch: &Launch) -> Result<Box<dyn Link>, LinkError> {
        todo!(
            "W-06b C: conectar con comprobación del servidor ({launch:?}, {})",
            self.busy_budget.as_millis()
        )
    }

    /// Sin rol: abre, escribe solo `"open_window"` y no lee nada (D-92, D5).
    fn open_window(&self) -> Result<(), LinkError> {
        todo!("W-06b C: OpenWindow ({})", self.busy_budget.as_millis())
    }
}
