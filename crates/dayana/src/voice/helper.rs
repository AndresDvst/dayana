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

/// Solo para las pruebas del PC: el lanzador real, guardando lo necesario para explicar un fallo.
#[cfg(all(test, windows))]
pub(crate) mod tap {
    // En pruebas, un fallo de preparación debe abortar con mensaje.
    #![allow(clippy::unwrap_used)]

    use std::sync::Mutex;
    use std::time::Instant;

    use dayana_win32::BarrierChild;

    use super::*;

    type Bytes = Arc<Mutex<Vec<u8>>>;

    /// Cuándo se lanzó, con qué argumentos y el hijo.
    type Launched = (Instant, Vec<OsString>, Arc<BarrierChild>);

    #[derive(Default)]
    pub(crate) struct Log {
        launch: Mutex<Option<Launched>>,
        stdout: Bytes,
        stderr: Bytes,
    }

    impl Log {
        pub(crate) fn launched_at(&self) -> Option<Instant> {
            self.launch.lock().unwrap().as_ref().map(|l| l.0)
        }

        /// Argumentos, código de salida y los últimos `tail` bytes de stdout (escapados) y stderr.
        pub(crate) fn report(&self, tail: usize) -> String {
            let launch = self.launch.lock().unwrap();
            let Some((_, args, child)) = launch.as_ref() else {
                return "no se llegó a lanzar".into();
            };
            // 1 = lo mató Dayana (o salió con 1).
            let code = child.wait(Duration::from_secs(5));
            // El stderr lo vacía otro hilo: un momento para que llegue su final.
            std::thread::sleep(Duration::from_millis(500));
            let (out, err) = (self.stdout.lock().unwrap(), self.stderr.lock().unwrap());
            format!(
                "argumentos: {args:?}\ncódigo de salida: {code:?}\nstdout ({} bytes): \"{}\"\n\
                 stderr ({} bytes):\n{}",
                out.len(),
                out[out.len().saturating_sub(tail)..].escape_ascii(),
                err.len(),
                String::from_utf8_lossy(&err[err.len().saturating_sub(tail)..]),
            )
        }
    }

    /// Copia en `copy` todo lo que se lee.
    struct Tee {
        inner: Box<dyn Read + Send>,
        copy: Bytes,
    }

    impl Read for Tee {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = self.inner.read(buf)?;
            self.copy.lock().unwrap().extend_from_slice(&buf[..n]);
            Ok(n)
        }
    }

    /// Los `Mutex` solo hacen `Sync` a las tuberías.
    type Slot<T> = Mutex<Option<Box<T>>>;

    fn take<T: ?Sized>(slot: &mut Slot<T>) -> Option<Box<T>> {
        slot.get_mut().unwrap().take()
    }

    pub(crate) struct TapChild {
        child: Arc<BarrierChild>,
        stdin: Slot<dyn Write + Send>,
        stdout: Slot<dyn Read + Send>,
        stderr: Slot<dyn Read + Send>,
    }

    impl HelperChild for TapChild {
        fn take_stdin(&mut self) -> Option<Box<dyn Write + Send>> {
            take(&mut self.stdin)
        }

        fn take_stdout(&mut self) -> Option<Box<dyn Read + Send>> {
            take(&mut self.stdout)
        }

        fn take_stderr(&mut self) -> Option<Box<dyn Read + Send>> {
            take(&mut self.stderr)
        }

        fn wait(&self, timeout: Duration) -> io::Result<u32> {
            self.child.wait(timeout)
        }

        fn kill(&self) -> io::Result<()> {
            self.child.kill()
        }
    }

    pub(crate) struct TapLauncher {
        pub(crate) log: Arc<Log>,
        /// Argumento que se quita antes de lanzar (diagnóstico).
        dropped: Option<&'static str>,
    }

    impl TapLauncher {
        pub(crate) fn new(dropped: Option<&'static str>) -> TapLauncher {
            TapLauncher {
                log: Arc::default(),
                dropped,
            }
        }
    }

    impl Launcher for TapLauncher {
        type Child = TapChild;

        fn launch(&self, request: &Request) -> io::Result<TapChild> {
            let mut request = request.clone();
            request.args.retain(|a| self.dropped.is_none_or(|d| a != d));
            let at = Instant::now();
            let mut child = BarrierLauncher.launch(&request)?;
            let tee = |inner, copy: &Bytes| {
                Box::new(Tee {
                    inner,
                    copy: Arc::clone(copy),
                }) as Box<dyn Read + Send>
            };
            let stdin = HelperChild::take_stdin(&mut child);
            let stdout = HelperChild::take_stdout(&mut child).map(|r| tee(r, &self.log.stdout));
            let stderr = HelperChild::take_stderr(&mut child).map(|r| tee(r, &self.log.stderr));
            let child = Arc::new(child);
            *self.log.launch.lock().unwrap() = Some((at, request.args, Arc::clone(&child)));
            Ok(TapChild {
                child,
                stdin: Mutex::new(stdin),
                stdout: Mutex::new(stdout),
                stderr: Mutex::new(stderr),
            })
        }
    }
}
