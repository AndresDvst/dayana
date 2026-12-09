//! W-06b, tanda C (#34): la tubería real del cliente, con `tokio::net::windows::named_pipe` (ADR-65).
//! La apertura (con SQOS de identificación y los derechos exactos de la DACL) está en `dayana-win32`
//! (`open_pipe_client`); aquí vive el hilo con un *runtime* `current_thread`, detrás del [`Transport`]
//! síncrono: la E/S es dúplex (una escritura nunca espera a un evento ni al revés) y nadie espera a la
//! tubería sin bloquearse en un canal: no hay sondeo (CC-01).

use std::io;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use dayana_common::pipe::MAX_LINE;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, ReadHalf, WriteHalf};
use tokio::net::windows::named_pipe::NamedPipeClient;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use crate::client::{Opener, PipeConnector, Transport};

/// Como mucho se espera esto a escribir una línea: un servidor que no lee no cuelga la salida.
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
/// Tras un fallo de escritura, como mucho se sigue leyendo esto para no perder lo que el servidor ya
/// mandó (p. ej. un `Reply` de error antes de cerrar); pasado el plazo, el lector se aborta.
const DRAIN_TIMEOUT: Duration = Duration::from_secs(2);

/// Lo que el hilo de E/S cuenta al abrir: `Err` si no se pudo abrir (con su código, para `ERROR_PIPE_BUSY`),
/// y si abrió, el PID del servidor o por qué no se leyó.
type Ready = io::Result<Result<u32, io::ErrorKind>>;
/// Una línea del servidor, el cierre (`None`) o un fallo; después de cualquiera de los dos últimos, nada más.
type Incoming = io::Result<Option<Vec<u8>>>;

/// Abre `\\.\pipe\dayana-<SID>` (o el nombre que se le dé).
pub struct NamedPipeOpener {
    name: String,
}

/// Lo que comparten el transporte y sus clones ([`Transport::try_clone`]). Al soltarse el último (o al
/// llamar a [`Transport::close`]) se cierra la cola de escritura; el hilo escribe lo que quedaba y termina, y se le espera para que
/// la última línea (p. ej. `open_window`) salga antes de que acabe el proceso.
struct Inner {
    lines: Mutex<mpsc::Receiver<Incoming>>,
    writes: Mutex<Option<UnboundedSender<Vec<u8>>>>,
    pid: Result<u32, io::ErrorKind>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Drop for Inner {
    fn drop(&mut self) {
        *self
            .writes
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner) = None;
        let thread = self
            .thread
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(thread) = thread {
            // Un pánico del hilo ya salió por stderr y aquí no hay nada más que hacer con él.
            match thread.join() {
                Ok(()) | Err(_) => {}
            }
        }
    }
}

/// El extremo abierto: lo respalda un hilo de tokio.
pub struct NamedPipeTransport {
    inner: Arc<Inner>,
}

impl PipeConnector<NamedPipeOpener> {
    /// Un conector sobre la tubería `name` (el nombre completo, `\\.\pipe\…`).
    pub fn named(name: &str) -> Self {
        Self::new(NamedPipeOpener {
            name: name.to_owned(),
        })
    }
}

impl Opener for NamedPipeOpener {
    type Transport = NamedPipeTransport;

    fn open(&self) -> io::Result<NamedPipeTransport> {
        let (ready_tx, ready_rx) = mpsc::channel::<Ready>();
        let (writes_tx, writes_rx) = unbounded_channel();
        let (lines_tx, lines_rx) = mpsc::channel();
        let name = self.name.clone();
        let thread = std::thread::Builder::new()
            .name("dayana-tuberia".to_owned())
            .spawn(move || run(&name, &ready_tx, writes_rx, lines_tx))?;
        // El hilo siempre contesta; si muere antes (pánico), el canal se cierra y no se espera más.
        match ready_rx.recv() {
            Ok(Ok(pid)) => Ok(NamedPipeTransport {
                inner: Arc::new(Inner {
                    lines: Mutex::new(lines_rx),
                    writes: Mutex::new(Some(writes_tx)),
                    pid,
                    thread: Mutex::new(Some(thread)),
                }),
            }),
            Ok(Err(e)) => {
                // Ya terminó: no queda nada que esperar (un pánico ya salió por stderr).
                match thread.join() {
                    Ok(()) | Err(_) => {}
                }
                Err(e)
            }
            Err(_) => Err(io::Error::other(
                "el hilo de la tubería terminó antes de abrirla",
            )),
        }
    }
}

impl Transport for NamedPipeTransport {
    fn server_pid(&self) -> io::Result<u32> {
        self.inner.pid.map_err(io::Error::from)
    }

    fn write_line(&mut self, line: &[u8]) -> io::Result<()> {
        let writes = self
            .inner
            .writes
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let writes = writes.as_ref().ok_or(io::ErrorKind::BrokenPipe)?;
        // La cola no tiene tope ni espera: el hilo de la interfaz nunca se bloquea en la tubería.
        writes
            .send(line.to_vec())
            .map_err(|_| io::ErrorKind::BrokenPipe.into())
    }

    fn read_line(&mut self, timeout: Option<Duration>) -> io::Result<Option<Vec<u8>>> {
        let lines = self
            .inner
            .lines
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let got = match timeout {
            Some(limit) => lines.recv_timeout(limit),
            None => lines.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        match got {
            Ok(item) => item,
            Err(RecvTimeoutError::Timeout) => Err(io::ErrorKind::TimedOut.into()),
            // El hilo terminó: el servidor ya no está.
            Err(RecvTimeoutError::Disconnected) => Ok(None),
        }
    }

    fn try_clone(&self) -> Option<Self> {
        Some(Self {
            inner: Arc::clone(&self.inner),
        })
    }

    fn close(&self) {
        *self
            .inner
            .writes
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// Cede al proceso servidor el permiso de poner una ventana en primer plano
    /// (`AllowSetForegroundWindow`), leyendo su PID del propio transporte.
    fn allow_foreground(&self) -> io::Result<()> {
        dayana_win32::window_style::allow_set_foreground(self.server_pid()?)
    }
}

/// El hilo de E/S: abre, cuenta el resultado y atiende lecturas y escrituras hasta que se suelta el
/// último asa del transporte.
fn run(
    name: &str,
    ready: &mpsc::Sender<Ready>,
    writes: UnboundedReceiver<Vec<u8>>,
    lines: mpsc::Sender<Incoming>,
) {
    let tell = |result: Ready| {
        // Si nadie escucha, quien abrió ya se rindió y el resultado no importa.
        match ready.send(result) {
            Ok(()) | Err(_) => {}
        }
    };
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
    {
        Ok(runtime) => runtime,
        Err(e) => return tell(Err(e)),
    };
    runtime.block_on(async move {
        let client = match dayana_win32::open_pipe_client(name) {
            Ok(client) => client,
            Err(e) => return tell(Err(e)),
        };
        // Antes de nada y sin escribir: la comprobación del PID la hace quien conecta.
        tell(Ok(
            dayana_win32::pipe_server_pid(&client).map_err(|e| e.kind())
        ));
        let (read, write) = tokio::io::split(client);
        let mut reader = tokio::spawn(read_lines(read, lines));
        if write_lines(write, writes).await {
            // Falló una escritura: el servidor puede haber mandado ya el motivo y cerrar. Se le deja
            // llegar hasta el plazo y se aborta solo si no cierra.
            if tokio::time::timeout(DRAIN_TIMEOUT, &mut reader)
                .await
                .is_err()
            {
                reader.abort();
            }
        } else {
            // Se cerró la cola (se soltó el transporte o falló el enlace): la lectura ya no hace falta.
            reader.abort();
        }
    });
}

/// Lee líneas con el tope de `MAX_LINE`: nunca acumula más de `MAX_LINE + 1` bytes de una línea.
async fn read_lines(read: ReadHalf<NamedPipeClient>, lines: mpsc::Sender<Incoming>) {
    let mut read = BufReader::new(read);
    loop {
        let mut line = Vec::new();
        let got = (&mut read)
            .take(MAX_LINE as u64 + 1)
            .read_until(b'\n', &mut line)
            .await;
        let item = match got {
            // El servidor cerró, o a media línea: tampoco hay línea entera que dar.
            Ok(0) => Ok(None),
            Ok(_) if line.last() == Some(&b'\n') => {
                line.pop();
                Ok(Some(line))
            }
            // Sin salto de línea y con el tope agotado: no cabe (D7).
            Ok(n) if n > MAX_LINE => Err(io::ErrorKind::InvalidData.into()),
            Ok(_) => Ok(None),
            Err(e) => Err(e),
        };
        let last = !matches!(item, Ok(Some(_)));
        // Si nadie escucha ya, el transporte se soltó y esto no sigue.
        if lines.send(item).is_err() || last {
            return;
        }
    }
}

/// Escribe las líneas en el orden en que llegan, hasta que se cierra la cola o una falla. Da `true` si
/// terminó por un fallo de escritura.
async fn write_lines(
    mut write: WriteHalf<NamedPipeClient>,
    mut queue: UnboundedReceiver<Vec<u8>>,
) -> bool {
    while let Some(line) = queue.recv().await {
        let sent = tokio::time::timeout(WRITE_TIMEOUT, async {
            write.write_all(&line).await?;
            write.flush().await
        })
        .await;
        match sent {
            Ok(Ok(())) => {}
            // Solo el tipo de fallo: la línea puede llevar el *nonce* o texto del usuario.
            Ok(Err(e)) => {
                crate::diag!(
                    "dayana-win-ui: no se pudo escribir en la tubería ({:?})",
                    e.kind()
                );
                return true;
            }
            Err(_) => {
                crate::diag!("dayana-win-ui: la tubería no aceptó la escritura a tiempo");
                return true;
            }
        }
    }
    false
}
