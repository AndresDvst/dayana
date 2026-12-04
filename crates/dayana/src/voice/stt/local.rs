//! Whisper local: lanza y gobierna el ayudante `dayana-stt` (ADR-21, R-5, R-31).

use std::future::Future;
use std::io;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::{ExitStatus, Stdio};
use std::sync::Arc;
use std::time::Duration;

use dayana_common::ram::{RamInfo, enough_for_whisper};
use dayana_voice::stt_wire::{
    self, EXIT_PROTOCOL, EXIT_SETUP, MAX_SAMPLES, READY, RESPONSE_HEADER, Status,
};
use rustix::process::{Pid, setpriority_process};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use super::{Heard, SttError, Transcriber, understood};
use crate::reaper::{self, Own};

/// Plazo hasta que el ayudante escribe «listo».
pub const READY_TIMEOUT: Duration = Duration::from_secs(10);
/// Suelo del plazo por petición.
pub const REQUEST_TIMEOUT_MIN: Duration = Duration::from_secs(15);
/// Tope del plazo por petición: con el remoto (8 s) y el arranque (10 s) cabe en `TRANSCRIBE_WINDOW`.
pub const REQUEST_TIMEOUT_MAX: Duration = Duration::from_secs(25);

/// Plazo por petición (AR-06): 10 s más el doble de lo que dura el audio a 16 kHz, entre
/// [`REQUEST_TIMEOUT_MIN`] y [`REQUEST_TIMEOUT_MAX`].
pub fn request_timeout(samples: usize) -> Duration {
    // 2 s por cada 16 000 muestras son 125 µs por muestra.
    let audio = Duration::from_micros(
        u64::try_from(samples)
            .unwrap_or(u64::MAX)
            .saturating_mul(125),
    );
    Duration::from_secs(10)
        .saturating_add(audio)
        .clamp(REQUEST_TIMEOUT_MIN, REQUEST_TIMEOUT_MAX)
}

/// Espera de `release` antes de SIGKILL.
pub const RELEASE_GRACE: Duration = Duration::from_secs(1);
/// R-31: que Whisper no le quite la CPU al hilo de audio.
const HELPER_NICE: i32 = 10;
/// Lo que se guarda del stderr del ayudante; el resto se lee y se descarta.
const STDERR_CAP: usize = 4096;
/// Tras un fallo, cuánto se espera a que el stderr llegue a su fin antes de registrarlo.
const STDERR_GRACE: Duration = Duration::from_secs(1);

/// `exe.parent()/dayana-stt`. `None` si `exe` no tiene un directorio padre absoluto: nunca se busca
/// en el `PATH`.
#[must_use]
pub fn helper_path(exe: &Path) -> Option<PathBuf> {
    let dir = exe.parent().filter(|dir| dir.is_absolute())?;
    Some(dir.join("dayana-stt"))
}

/// El ayudante vivo. `fail` y `release` recogen el hijo antes de soltar el `Own` (decisión 7). Si se
/// suelta a medias, los campos caen en orden de declaración: el `Child` manda SIGKILL y tokio lo
/// encola para recogerlo después, así que el `Own` sale del registro con el hijo aún sin recoger
/// (un `sweep` podría recogerlo antes que tokio; solo se pierde un código que ya nadie mira).
struct Live {
    child: Child,
    _own: Own,
    stdin: ChildStdin,
    stdout: ChildStdout,
    stderr: JoinHandle<Vec<u8>>,
    /// La ranura del Whisper local (ADR-37). El último campo: en un `Drop` a medias cae después del
    /// `Child` (que ya mandó SIGKILL); en `fail` y `release`, después de recogerlo.
    // shortcut: en el Drop la ranura se suelta tras SIGKILL, no tras recoger el hijo (ms de solape); recoger en una tarea que retenga el permiso si R-58 o la RAM lo muestran en el PC
    _slot: OwnedSemaphorePermit,
}

/// Por qué se mata el ayudante.
enum Fail {
    /// EOF o E/S rota: el ayudante murió (o cerró su stdout); el motivo sale de su código de salida
    /// y del error de E/S.
    Died(io::Error),
    /// Respondió algo que no cumple el protocolo.
    Bad(String),
    Timeout,
    Cancelled,
}

/// El ayudante vivo se lanza en la primera petición (o en `start`) y se mata o se suelta con
/// `release`. Un fallo, un plazo vencido o una cancelación lo matan; la siguiente petición lo
/// lanza de nuevo.
pub struct LocalTranscriber {
    helper: PathBuf,
    model: PathBuf,
    threads: usize,
    /// Un permiso por ayudante vivo, compartido por todos los `LocalTranscriber` del demonio: nunca
    /// dos Whisper locales a la vez (CC-01.3, ADR-37).
    slot: Arc<Semaphore>,
    /// Lector de la RAM (`read_ram` en producción; las pruebas inyectan uno falso).
    ram: fn() -> io::Result<RamInfo>,
    /// Durante una petición está fuera (`take`): si el futuro se suelta a medias, el ayudante, con
    /// el protocolo a medio camino, muere con él (`kill_on_drop`) y no se reutiliza.
    live: Option<Live>,
}

impl LocalTranscriber {
    /// `helper` es la ruta ya resuelta (las pruebas pasan un `sh` falso); `threads` va de 1 a 4;
    /// `slot` es la ranura compartida (1 permiso en producción, ADR-37); `ram` dice cuánta memoria
    /// queda antes de cargar Whisper (W-13a).
    #[must_use]
    pub fn new(
        helper: PathBuf,
        model: PathBuf,
        threads: usize,
        slot: Arc<Semaphore>,
        ram: fn() -> io::Result<RamInfo>,
    ) -> LocalTranscriber {
        LocalTranscriber {
            helper,
            model,
            threads,
            slot,
            ram,
            live: None,
        }
    }

    /// Mira la RAM, pide la ranura, lanza el ayudante y espera su «listo». La ranura se pide antes
    /// del `spawn`: mientras otro tenga su ayudante, este no lanza nada (ADR-37).
    async fn launch(&self, cancel: &CancellationToken) -> Result<Live, SttError> {
        // Antes de la ranura: sin memoria no se espera a nadie. Si no se puede leer, se sigue:
        // no saber la RAM no impide transcribir.
        match (self.ram)() {
            Ok(ram) if !enough_for_whisper(ram.avail_mb) => {
                tracing::warn!(
                    avail_mb = ram.avail_mb,
                    "voz: sin memoria para el Whisper local"
                );
                return Err(SttError::NoMemory);
            }
            Ok(_) => {}
            Err(e) => tracing::warn!("voz: no se pudo leer la RAM, se lanza Whisper igual: {e}"),
        }
        let slot = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(SttError::Cancelled),
            () = tokio::time::sleep(READY_TIMEOUT) => {
                tracing::warn!("voz: el Whisper local sigue ocupado por otra transcripción");
                return Err(SttError::Busy);
            }
            permit = Arc::clone(&self.slot).acquire_owned() => permit.map_err(|_| {
                // Nadie cierra el semáforo; si pasara, mejor un error que un segundo Whisper.
                SttError::Helper("la ranura del Whisper local está cerrada".into())
            })?,
        };
        let mut cmd = Command::new(&self.helper);
        cmd.current_dir("/")
            .arg("--model")
            .arg(&self.model)
            .arg("--threads")
            .arg(self.threads.to_string())
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        // Como hijo propio (F2-U19): `reaper::sweep` no se lo quita.
        #[allow(clippy::disallowed_methods)]
        let (mut child, own) = reaper::spawn_own(|| cmd.spawn(), Child::id).map_err(|e| {
            tracing::warn!(helper = %self.helper.display(), "voz: no se pudo lanzar el ayudante: {e}");
            SttError::Helper(format!("no se pudo lanzar el ayudante: {e}"))
        })?;
        // shortcut: entre `spawn` y `setpriority` el ayudante corre unos microsegundos con nice 0 (sin `pre_exec`, que exige `unsafe`); aceptable porque aún está cargando el modelo, revisar si R-31 se ve en el PC.
        lower_priority(own.pid());
        let (Some(stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            // No pasa con `Stdio::piped()`; si pasara, `kill_on_drop` lo mata al salir.
            return Err(SttError::Helper("el ayudante se lanzó sin tuberías".into()));
        };
        let mut live = Live {
            child,
            _own: own,
            stdin,
            stdout,
            stderr: tokio::spawn(capture_stderr(stderr)),
            _slot: slot,
        };
        let ready = tokio::select! {
            biased;
            () = cancel.cancelled() => Err(Fail::Cancelled),
            () = tokio::time::sleep(READY_TIMEOUT) => Err(Fail::Timeout),
            byte = live.stdout.read_u8() => match byte {
                Ok(READY) => Ok(()),
                Ok(_) => Err(Fail::Bad("protocolo: «listo» inválido".into())),
                Err(e) => Err(Fail::Died(e)),
            },
        };
        match ready {
            Ok(()) => Ok(live),
            Err(f) => Err(live.fail(f).await),
        }
    }
}

impl Live {
    /// Envía la petición ya codificada y lee una respuesta completa.
    async fn exchange(&mut self, request: &[u8]) -> Result<stt_wire::Response, Fail> {
        self.stdin.write_all(request).await.map_err(Fail::Died)?;
        self.stdin.flush().await.map_err(Fail::Died)?;
        let mut bytes = vec![0u8; RESPONSE_HEADER];
        self.stdout
            .read_exact(&mut bytes)
            .await
            .map_err(Fail::Died)?;
        let mut header = [0u8; RESPONSE_HEADER];
        header.copy_from_slice(&bytes);
        // Antes de reservar: la longitud la dice el ayudante.
        let len = stt_wire::response_text_len(&header)
            .map_err(|e| Fail::Bad(format!("protocolo: {e}")))?;
        bytes.resize(RESPONSE_HEADER + len, 0);
        self.stdout
            .read_exact(&mut bytes[RESPONSE_HEADER..])
            .await
            .map_err(Fail::Died)?;
        stt_wire::read_response(&mut &bytes[..]).map_err(|e| Fail::Bad(format!("protocolo: {e}")))
    }

    /// Mata y recoge el ayudante, y traduce el fallo. Fuera de una cancelación, registra su stderr.
    async fn fail(self, fail: Fail) -> SttError {
        let Live {
            mut child,
            _own,
            stdin,
            stdout,
            stderr,
            _slot,
        } = self;
        // Primero las tuberías: un nieto que las herede ve el EOF.
        drop((stdin, stdout));
        // Si ya salió, la señal va a un zombi y no cambia su código de salida.
        if let Err(e) = child.start_kill() {
            tracing::debug!("voz: SIGKILL al ayudante: {e}");
        }
        // shortcut: sin plazo tras SIGKILL; un ayudante en estado D retiene la petición. Ponerle plazo si se ve.
        let status = match child.wait().await {
            Ok(status) => Some(status),
            Err(e) => {
                tracing::warn!("voz: no se pudo recoger el ayudante de transcripción: {e}");
                None
            }
        };
        drop(_own);
        drop(_slot);
        let err = match fail {
            Fail::Died(e) => SttError::Helper(format!("{}; E/S: {e}", died(status))),
            Fail::Bad(reason) => SttError::Helper(reason),
            Fail::Timeout => SttError::Timeout,
            Fail::Cancelled => {
                stderr.abort();
                return SttError::Cancelled;
            }
        };
        // Aparte y sin esperar: el plazo del stderr no retrasa la respuesta ni corre el reloj.
        tokio::spawn(report(err.to_string(), stderr));
        err
    }
}

impl Transcriber for LocalTranscriber {
    fn transcribe<'a>(
        &'a mut self,
        audio: &'a [f32],
        cancel: &'a CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<Heard, SttError>> + Send + 'a>> {
        Box::pin(async move {
            if audio.len() > MAX_SAMPLES {
                return Err(SttError::TooLong);
            }
            if cancel.is_cancelled() {
                return Err(SttError::Cancelled);
            }
            let mut request = Vec::new();
            stt_wire::write_request(&mut request, audio)
                .map_err(|e| SttError::Helper(format!("petición: {e}")))?;
            let mut live = match self.live.take() {
                Some(live) => live,
                None => self.launch(cancel).await?,
            };
            let response = tokio::select! {
                biased;
                () = cancel.cancelled() => Err(Fail::Cancelled),
                () = tokio::time::sleep(request_timeout(audio.len())) => Err(Fail::Timeout),
                r = live.exchange(&request) => r,
            };
            // El estado va primero: con `Error`, ni `no_speech` ni el texto significan nada. Se trata
            // como los demás fallos: no se sabe en qué estado quedó el ayudante.
            let response = match response {
                Ok(r) if r.status == Status::Error => {
                    Err(Fail::Bad("el ayudante no pudo transcribir el audio".into()))
                }
                r => r,
            };
            let response = match response {
                Ok(r) => r,
                Err(f) => return Err(live.fail(f).await),
            };
            // Respondió entero: el protocolo sigue en orden y el ayudante se queda para la siguiente.
            self.live = Some(live);
            understood(Ok(Heard {
                text: response.text,
                no_speech: Some(response.no_speech),
            }))
        })
    }

    /// Precarga: lanza el ayudante y espera su «listo» (como mucho `READY_TIMEOUT`).
    fn start(&mut self) -> Pin<Box<dyn Future<Output = Result<(), SttError>> + Send + '_>> {
        Box::pin(async move {
            if self.live.is_none() {
                self.live = Some(self.launch(&CancellationToken::new()).await?);
            }
            Ok(())
        })
    }

    /// Cierra stdin y espera `RELEASE_GRACE`; si no sale, SIGKILL. Al volver, el ayudante está
    /// recogido: ni vivo ni zombi. Sin ayudante no hace nada.
    fn release(&mut self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(async move {
            let Some(Live {
                mut child,
                _own,
                stdin,
                stdout,
                stderr,
                _slot,
            }) = self.live.take()
            else {
                return;
            };
            // Con el EOF en stdin, `dayana-stt` sale solo.
            drop(stdin);
            match tokio::time::timeout(RELEASE_GRACE, child.wait()).await {
                Ok(Ok(_)) => {}
                Ok(Err(e)) => {
                    tracing::warn!("voz: no se pudo recoger el ayudante de transcripción: {e}")
                }
                // shortcut: sin plazo tras SIGKILL; un ayudante en estado D retiene `release`. Ponerle plazo si se ve.
                Err(_) => {
                    if let Err(e) = child.kill().await {
                        tracing::warn!("voz: no se pudo matar el ayudante de transcripción: {e}");
                    }
                }
            }
            // Nada que registrar: la tarea del stderr no hace falta.
            stderr.abort();
            drop(stdout);
            // `_own` y la ranura se sueltan aquí, con el hijo ya recogido.
        })
    }
}

/// `nice` 10 para el ayudante; un fallo solo se avisa: transcribe igual, aunque compita con el audio.
fn lower_priority(pid: u32) {
    let result = match i32::try_from(pid).map(Pid::from_raw) {
        Ok(Some(pid)) => setpriority_process(Some(pid), HELPER_NICE).map_err(|e| e.to_string()),
        _ => Err(format!("pid {pid} fuera de rango")),
    };
    if let Err(e) = result {
        tracing::warn!("voz: no se pudo bajar la prioridad del ayudante (R-31): {e}");
    }
}

/// Motivo de una muerte del ayudante según su código de salida.
fn died(status: Option<ExitStatus>) -> String {
    let Some(status) = status else {
        return "no se pudo recoger el ayudante".into();
    };
    if let Some(n) = status.signal() {
        return format!("terminó por la señal {n}");
    }
    match status.code() {
        Some(c) if c == i32::from(EXIT_SETUP) => {
            format!("arranque: argumentos o modelo no válidos, o el modelo no cargó (código {c})")
        }
        Some(c) if c == i32::from(EXIT_PROTOCOL) => {
            format!("protocolo: rechazó la petición o perdió su salida (código {c})")
        }
        Some(c) => format!("terminó con código {c}"),
        None => format!("terminó de forma desconocida ({status})"),
    }
}

/// Lee el stderr hasta su fin: guarda `STDERR_CAP` bytes y descarta el resto, para que el ayudante
/// nunca se bloquee escribiendo.
pub(crate) async fn capture_stderr(mut stderr: ChildStderr) -> Vec<u8> {
    let mut kept = Vec::new();
    let mut buf = [0u8; 1024];
    // Un error de lectura acaba igual que el EOF: es solo diagnóstico.
    while let Ok(n @ 1..) = stderr.read(&mut buf).await {
        let room = STDERR_CAP.saturating_sub(kept.len());
        kept.extend_from_slice(&buf[..n.min(room)]);
    }
    kept
}

/// Registra el fallo con el stderr del ayudante, saneado. Ni `dayana-stt` ni piper (C13) escriben en
/// stderr el texto; aquí tampoco se añade.
pub(crate) async fn report(reason: String, stderr: JoinHandle<Vec<u8>>) {
    let clean = stderr_text(stderr, STDERR_CAP).await;
    tracing::warn!(stderr = %clean, "voz: {reason}");
}

/// Hasta `cap` bytes del stderr capturado, saneados con `is_unsafe_char`. Espera como mucho
/// `STDERR_GRACE` a que llegue su fin.
pub(crate) async fn stderr_text(mut stderr: JoinHandle<Vec<u8>>, cap: usize) -> String {
    let mut bytes = match tokio::time::timeout(STDERR_GRACE, &mut stderr).await {
        Ok(Ok(bytes)) => bytes,
        // Sin stderr (aún abierto en un nieto, o la tarea cayó): se registra solo el motivo.
        Ok(Err(_)) | Err(_) => {
            stderr.abort();
            Vec::new()
        }
    };
    bytes.truncate(cap);
    let clean: String = String::from_utf8_lossy(&bytes)
        .chars()
        .map(|c| {
            if dayana_common::is_unsafe_char(c) {
                ' '
            } else {
                c
            }
        })
        .collect();
    clean.trim().to_owned()
}
