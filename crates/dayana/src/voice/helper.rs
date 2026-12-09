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

/// Ejecuta `f` en un hilo propio y espera su resultado. A diferencia de `spawn_blocking`, un futuro
/// que se suelta a medias no deja al ejecutor esperando al hilo (y el reloj pausado de las pruebas
/// sigue avanzando). Lo que `f` devuelva tras soltarse el futuro se destruye en su hilo.
pub(crate) async fn run_detached<T: Send + 'static>(
    f: impl FnOnce() -> T + Send + 'static,
) -> Result<T, String> {
    spawn_detached(f)?
        .await
        .map_err(|_| "el hilo cayó".to_owned())
}

/// Como [`run_detached`], pero devuelve el receptor para poder sondearlo tras un plazo.
pub(crate) fn spawn_detached<T: Send + 'static>(
    f: impl FnOnce() -> T + Send + 'static,
) -> Result<tokio::sync::oneshot::Receiver<T>, String> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .spawn(move || drop(tx.send(f())))
        .map_err(|e| e.to_string())?;
    Ok(rx)
}

/// Tras vencer un plazo, da un instante de reloj real a un hilo que acaba de terminar: con el
/// reloj pausado de las pruebas el plazo vence antes de que el hilo llegue a escribir su resultado.
pub(crate) fn settle<T>(rx: &mut tokio::sync::oneshot::Receiver<T>) -> Option<T> {
    // En producción, una sola mirada: sin dormir en un contexto async.
    #[cfg(not(test))]
    return rx.try_recv().ok();
    #[cfg(test)]
    {
        for _ in 0..25 {
            match rx.try_recv() {
                Ok(value) => return Some(value),
                Err(tokio::sync::oneshot::error::TryRecvError::Empty) => {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(tokio::sync::oneshot::error::TryRecvError::Closed) => return None,
            }
        }
        None
    }
}

/// Lo que se conserva del final del stderr de un hijo para el registro.
pub(crate) const STDERR_TAIL: usize = 2048;

/// Vacía stderr hasta su fin para que el hijo nunca se bloquee escribiendo y devuelve el final
/// (como mucho [`STDERR_TAIL`] bytes) para explicar un fallo. Registrarlo es cosa del llamador.
pub(crate) fn drain(mut stderr: Box<dyn Read + Send>) -> Vec<u8> {
    let mut chunk = [0u8; 8192];
    let mut tail = Vec::new();
    // Un error de lectura acaba igual que el EOF.
    while let Ok(n @ 1..) = stderr.read(&mut chunk) {
        tail.extend_from_slice(&chunk[..n]);
        tail.drain(..tail.len().saturating_sub(STDERR_TAIL));
    }
    tail
}

/// Captura del registro para las pruebas de `voice`: el despachador es del hilo de la prueba, así
/// que solo ve lo que se registra desde ese hilo (el futuro bajo prueba, no sus hilos de E/S).
#[cfg(test)]
pub(crate) mod test_log {
    // En pruebas, un candado envenenado debe abortar con mensaje.
    #![allow(clippy::expect_used)]

    use std::io;
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default)]
    pub(crate) struct Log(Arc<Mutex<Vec<u8>>>);

    impl Log {
        pub(crate) fn text(&self) -> String {
            String::from_utf8_lossy(&self.0.lock().expect("candado")).into_owned()
        }
    }

    impl io::Write for Log {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.lock().expect("candado").extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl tracing_subscriber::fmt::MakeWriter<'_> for Log {
        type Writer = Log;

        fn make_writer(&self) -> Log {
            self.clone()
        }
    }

    /// Un despachador fijo para todo el binario: sin él, el interés de un `warn!` se guarda en
    /// caché con el del primer hilo que lo toca (lección del 2026-11-16).
    fn pin_dispatchers() {
        static OTHER: std::sync::OnceLock<tracing::Dispatch> = std::sync::OnceLock::new();
        OTHER.get_or_init(|| tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default()));
    }

    pub(crate) fn capture_log() -> (Log, tracing::subscriber::DefaultGuard) {
        pin_dispatchers();
        let log = Log::default();
        let sub = tracing_subscriber::fmt()
            .with_writer(log.clone())
            .with_max_level(tracing::Level::DEBUG)
            .with_ansi(false)
            .finish();
        (log, tracing::subscriber::set_default(sub))
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use super::*;

    /// Un stderr de 1 MiB y, al final, una marca.
    struct Noisy {
        left: usize,
        end: &'static [u8],
    }

    impl Read for Noisy {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.left > 0 {
                let n = self.left.min(buf.len());
                buf[..n].fill(b'a');
                self.left -= n;
                return Ok(n);
            }
            let n = self.end.len().min(buf.len());
            buf[..n].copy_from_slice(&self.end[..n]);
            self.end = &self.end[n..];
            Ok(n)
        }
    }

    /// #112: el stderr se vacía entero y se devuelve su cola, recortada, para el registro.
    #[test]
    fn drain_devuelve_la_cola_recortada_del_stderr() {
        let tail = drain(Box::new(Noisy {
            left: 1 << 20,
            end: b"FIN-DEL-STDERR",
        }));
        assert!(tail.ends_with(b"FIN-DEL-STDERR"), "{} bytes", tail.len());
        assert!(
            tail.len() <= STDERR_TAIL,
            "sin recortar: {} bytes",
            tail.len()
        );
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
