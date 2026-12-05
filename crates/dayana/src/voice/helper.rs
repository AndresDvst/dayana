//! Lo común de los hijos de voz de Windows (`whisper-cli.exe` y `piper.exe`; W-09b, ADR-69,
//! ADR-67): el lanzador con la barrera, la forma del hijo y su guardia. La lógica va sobre
//! [`Launcher`] para probarla con un doble en cualquier SO; el real usa
//! `dayana_win32::barrier_spawn_piped`.

use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

/// Qué se lanza. No lleva audio ni texto.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub exe: PathBuf,
    pub args: Vec<OsString>,
    pub cwd: PathBuf,
    /// Memoria máxima del *job*, en bytes.
    pub memory_limit: usize,
}

/// El hijo lanzado, con la forma de `dayana_win32::BarrierChild`. Al soltarlo muere su árbol.
/// Quien lo use lee stdout y stderr a la vez y, tras `wait`, llama a `kill` antes de esperar el
/// final de los lectores (un nieto puede retener las tuberías).
pub trait HelperChild: Send + Sync + 'static {
    /// Solo la primera vez. Al soltarlo, el hijo ve el final de su entrada.
    fn take_stdin(&mut self) -> Option<Box<dyn Write + Send>>;
    fn take_stdout(&mut self) -> Option<Box<dyn Read + Send>>;
    fn take_stderr(&mut self) -> Option<Box<dyn Read + Send>>;
    /// Bloquea como mucho `timeout` y da el código de salida; vencido, `TimedOut`.
    fn wait(&self, timeout: Duration) -> io::Result<u32>;
    /// Mata el árbol; desbloquea `wait` y las tuberías.
    fn kill(&self) -> io::Result<()>;
}

/// Lanza un hijo con la barrera. `launch` bloquea: se llama desde `spawn_blocking`.
pub trait Launcher: Send + Sync + 'static {
    type Child: HelperChild;

    /// Si la barrera no se puede aplicar entera, `Err` y no se ejecuta nada.
    fn launch(&self, request: &Request) -> io::Result<Self::Child>;
}

/// El lanzador real: `barrier_spawn_piped`.
#[cfg(windows)]
pub struct BarrierLauncher;

#[cfg(windows)]
impl Launcher for BarrierLauncher {
    type Child = dayana_win32::BarrierChild;

    fn launch(&self, request: &Request) -> io::Result<Self::Child> {
        // La política ya aprobó el lanzamiento; aquí solo se aplica la barrera entera.
        let spec = dayana_win32::BarrierSpec {
            exe: request.exe.clone(),
            args: request.args.clone(),
            // Sin variables extra: el entorno mínimo lo pone la barrera.
            env: Vec::new(),
            cwd: request.cwd.clone(),
        };
        dayana_win32::barrier_spawn_piped(&spec, request.memory_limit)
    }
}

#[cfg(windows)]
impl HelperChild for dayana_win32::BarrierChild {
    fn take_stdin(&mut self) -> Option<Box<dyn Write + Send>> {
        dayana_win32::BarrierChild::take_stdin(self).map(|f| Box::new(f) as Box<dyn Write + Send>)
    }

    fn take_stdout(&mut self) -> Option<Box<dyn Read + Send>> {
        dayana_win32::BarrierChild::take_stdout(self).map(|f| Box::new(f) as Box<dyn Read + Send>)
    }

    fn take_stderr(&mut self) -> Option<Box<dyn Read + Send>> {
        dayana_win32::BarrierChild::take_stderr(self).map(|f| Box::new(f) as Box<dyn Read + Send>)
    }

    fn wait(&self, timeout: Duration) -> io::Result<u32> {
        dayana_win32::BarrierChild::wait(self, timeout)
    }

    fn kill(&self) -> io::Result<()> {
        dayana_win32::BarrierChild::kill(self)
    }
}

/// Si el futuro o el hablante se sueltan a medias, el guardia mata el árbol antes de que se suelten
/// las tuberías.
pub(crate) struct KillGuard<C: HelperChild>(pub(crate) Arc<C>);

impl<C: HelperChild> Drop for KillGuard<C> {
    fn drop(&mut self) {
        if let Err(e) = self.0.kill() {
            tracing::warn!("voz: no se pudo matar el hijo de voz al soltarlo: {e}");
        }
    }
}

/// Vacía stderr hasta su fin para que el hijo nunca se bloquee escribiendo. Es solo diagnóstico.
pub(crate) fn drain(mut stderr: Box<dyn Read + Send>) {
    let mut chunk = [0u8; 8192];
    // Un error de lectura acaba igual que el EOF.
    while let Ok(n @ 1..) = stderr.read(&mut chunk) {
        if n == 0 {
            break;
        }
    }
}
