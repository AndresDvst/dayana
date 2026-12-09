//! Captura: la cola entre el hilo de WASAPI (productor) y quien lee (`Source` de W-09b).
//!
//! Formato pedido a WASAPI (con `AUTOCONVERTPCM`, sin remuestreo propio): f32 mono a 16 kHz, en
//! bytes little-endian, igual que `pw-record` en Linux.

use std::collections::VecDeque;
use std::io;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// Frecuencia que se pide a WASAPI.
pub const CAPTURE_RATE: u32 = 16_000;
/// Bytes de una muestra f32.
pub const SAMPLE_BYTES: usize = 4;

#[derive(Default)]
struct State {
    data: VecDeque<u8>,
    finished: bool,
    /// `io::Error` no es `Clone`: se guarda lo que hace falta para darlo siempre igual.
    error: Option<(io::ErrorKind, String)>,
    dropped: u64,
    /// Huecos que marcó WASAPI (`data_discontinuity`).
    discontinuities: u64,
}

impl State {
    fn readable(&self) -> bool {
        !self.data.is_empty() || self.finished || self.error.is_some()
    }
}

/// Cola acotada de muestras f32 (bytes LE) con espera sin girar. Contrato igual al de `Source`:
/// - vacía: `wait_readable` espera hasta `timeout` y da `Ok(false)`;
/// - con datos: `Ok(true)` al momento y el siguiente `read` avanza sin `WouldBlock`;
/// - `finish`: `Ok(true)` y `read` da 0 (EOF) cuando no queda nada;
/// - `fail`: el error sale por `read` y `wait_readable` (pegajoso) cuando ya no quedan datos.
///
/// `read` sin datos, sin EOF y sin error da `WouldBlock`: quien lee espera antes con `wait_readable`.
/// Llena, descarta lo más viejo en muestras enteras (el flujo no se desalinea) y lo cuenta.
/// El aviso por lo descartado lo da W-09b leyendo `dropped_samples` (este crate no usa `tracing`).
pub struct CaptureBuffer {
    state: Mutex<State>,
    ready: Condvar,
    capacity_bytes: usize,
}

impl CaptureBuffer {
    /// Cola con espacio para `capacity_samples` muestras.
    #[must_use]
    pub fn new(capacity_samples: usize) -> CaptureBuffer {
        CaptureBuffer {
            state: Mutex::new(State::default()),
            ready: Condvar::new(),
            // Mínimo de una muestra (con 0 se descartaría todo) y sin desbordar con capacidades enormes.
            capacity_bytes: capacity_samples.max(1).saturating_mul(SAMPLE_BYTES),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        // Un pánico ajeno no invalida la cola: los datos siguen siendo coherentes.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Añade muestras al final (como bytes LE) y despierta a quien espera. Si no caben, descarta las más viejas.
    pub fn push(&self, samples: &[f32]) {
        if samples.is_empty() {
            return;
        }
        let mut bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        let mut st = self.lock();
        if bytes.len() > self.capacity_bytes {
            let skip = bytes.len() - self.capacity_bytes;
            bytes.drain(..skip);
            st.dropped += (skip / SAMPLE_BYTES) as u64;
        }
        // Se tira de 4 en 4 bytes: tras una lectura parcial el frente puede quedar a medias, y así
        // el lector conserva su fase dentro del flujo.
        let excess = (st.data.len() + bytes.len()).saturating_sub(self.capacity_bytes);
        let drop_bytes = (excess.next_multiple_of(SAMPLE_BYTES)).min(st.data.len());
        st.data.drain(..drop_bytes);
        st.dropped += drop_bytes.div_ceil(SAMPLE_BYTES) as u64;
        st.data.extend(bytes);
        drop(st);
        self.ready.notify_all();
    }

    /// El productor terminó: tras vaciarse, `read` da 0.
    /// Gana el primer evento terminal: tras un `fail` no cambia nada.
    pub fn finish(&self) {
        let mut st = self.lock();
        if st.error.is_none() {
            st.finished = true;
        }
        drop(st);
        self.ready.notify_all();
    }

    /// El productor falló: tras vaciarse, `read` y `wait_readable` devuelven este error, siempre.
    /// Gana el primer evento terminal: tras un `finish` o un `fail` anterior no cambia nada.
    pub fn fail(&self, error: io::Error) {
        let mut st = self.lock();
        if st.error.is_none() && !st.finished {
            st.error = Some((error.kind(), error.to_string()));
        }
        drop(st);
        self.ready.notify_all();
    }

    /// Muestras descartadas por cola llena desde el principio.
    #[must_use]
    pub fn dropped_samples(&self) -> u64 {
        self.lock().dropped
    }

    /// Copia hasta `out.len()` bytes. `WouldBlock` si no hay nada, ni EOF ni error.
    pub fn read(&self, out: &mut [u8]) -> io::Result<usize> {
        let mut st = self.lock();
        if !st.data.is_empty() {
            let n = out.len().min(st.data.len());
            for (o, b) in out.iter_mut().zip(st.data.drain(..n)) {
                *o = b;
            }
            return Ok(n);
        }
        if let Some((kind, msg)) = &st.error {
            return Err(io::Error::new(*kind, msg.clone()));
        }
        if st.finished {
            return Ok(0);
        }
        Err(io::ErrorKind::WouldBlock.into())
    }

    /// Espera hasta `timeout` a que haya datos, EOF o error.
    pub fn wait_readable(&self, timeout: Duration) -> io::Result<bool> {
        let (st, _) = self
            .ready
            .wait_timeout_while(self.lock(), timeout, |s| !s.readable())
            .unwrap_or_else(PoisonError::into_inner);
        if !st.data.is_empty() {
            return Ok(true);
        }
        if let Some((kind, msg)) = &st.error {
            return Err(io::Error::new(*kind, msg.clone()));
        }
        Ok(st.finished)
    }
}

/// Qué se captura. El micrófono conserva su vigilancia de «dispositivo muerto»; un loopback no la tiene.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureTarget {
    Microphone,
    /// Solo el audio de este proceso y los suyos (por PID).
    App(u32),
    /// Todo lo que suena por la salida por defecto.
    WholeSystem,
}

/// Cuánto se espera sin eventos antes de dar el dispositivo por muerto: el micro, 2 s; un loopback,
/// nunca (en silencio no hay eventos).
#[must_use]
pub fn idle_limit(target: CaptureTarget) -> Option<Duration> {
    match target {
        CaptureTarget::Microphone => Some(super::NO_EVENT_LIMIT),
        CaptureTarget::App(_) | CaptureTarget::WholeSystem => None,
    }
}

/// Cada cuánto se sondea un loopback en silencio, para detectar que el dispositivo se fue.
#[cfg(any(windows, test))]
const PROBE_EVERY: Duration = Duration::from_secs(2);

/// Qué hacer cuando `wait_for_event` vuelve sin evento.
#[cfg(any(windows, test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Idle {
    /// Seguir esperando: no ha pasado nada que merezca atención.
    Keep,
    /// Loopback: sondear con `get_next_packet_size`, que es lo que detecta el dispositivo muerto.
    Probe,
    /// El micro lleva demasiado sin eventos: se da por muerto (RF-03.4).
    Dead,
    /// La espera volvió demasiado pronto: no es un tiempo agotado, es un fallo de `WaitForSingleObject`.
    WaitFailed,
}

/// Qué hacer cuando `wait_for_event` vuelve sin evento.
/// `waited`: lo que tardó esta espera de 100 ms; `idle`: tiempo desde el último evento;
/// `since_probe`: tiempo desde la última sonda.
#[cfg(any(windows, test))]
#[must_use]
pub(crate) fn on_idle(
    limit: Option<Duration>,
    waited: Duration,
    idle: Duration,
    since_probe: Duration,
) -> Idle {
    // La espera es de 100 ms y el reloj tiene unos 16 ms de granularidad: volver antes de 50 ms no
    // es un tiempo agotado, es que `WaitForSingleObject` falló al momento. Vale también para el micro.
    if waited < Duration::from_millis(50) {
        return Idle::WaitFailed;
    }
    match limit {
        Some(l) if idle > l => Idle::Dead,
        None if since_probe >= PROBE_EVERY => Idle::Probe,
        _ => Idle::Keep,
    }
}

/// Huecos que marca WASAPI (`data_discontinuity`): se cuentan para que W-09b avise de ellos.
impl CaptureBuffer {
    /// Anota un hueco marcado por WASAPI.
    pub fn note_discontinuity(&self) {
        self.lock().discontinuities += 1;
    }

    /// Huecos anotados desde el principio.
    #[must_use]
    pub fn discontinuities(&self) -> u64 {
        self.lock().discontinuities
    }
}

/// Guarda del hilo de captura: si el hilo muere por un pánico sin haber llamado a `finish` ni a `fail`,
/// su `Drop` deja un error en la cola (si no, el lector vería silencio para siempre).
#[cfg(any(windows, test))]
pub(crate) struct CaptureGuard<'a> {
    buffer: &'a CaptureBuffer,
}

#[cfg(any(windows, test))]
impl<'a> CaptureGuard<'a> {
    pub(crate) fn new(buffer: &'a CaptureBuffer) -> Self {
        CaptureGuard { buffer }
    }
}

#[cfg(any(windows, test))]
impl Drop for CaptureGuard<'_> {
    fn drop(&mut self) {
        // `fail` no pisa un `finish` ni un `fail` previos, así que solo actúa si nadie avisó.
        if std::thread::panicking() {
            self.buffer
                .fail(io::Error::other("el hilo de captura murió por un pánico"));
        }
    }
}

/// Resultado de esperar a un hilo con plazo.
#[cfg(any(windows, test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum JoinOutcome {
    /// El hilo terminó bien dentro del plazo.
    Clean,
    /// El hilo terminó con un pánico.
    Panicked,
    /// El plazo venció: el hilo se suelta sin esperarlo más.
    TimedOut,
}

/// `join` con plazo: un hilo atascado dentro de WASAPI no cuelga a quien lo suelta (#118).
#[cfg(any(windows, test))]
pub(crate) fn join_until(t: std::thread::JoinHandle<()>, limit: Duration) -> JoinOutcome {
    // shortcut: sondeo cada 5 ms (std no tiene `join` con plazo), cambiar si hiciera falta algo más fino.
    let deadline = std::time::Instant::now() + limit;
    while !t.is_finished() {
        if std::time::Instant::now() >= deadline {
            return JoinOutcome::TimedOut;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    if t.join().is_ok() {
        JoinOutcome::Clean
    } else {
        JoinOutcome::Panicked
    }
}

/// Error cuando `open` no recibe el aviso de arranque del hilo: una desconexión no es un plazo vencido.
#[cfg(any(windows, test))]
fn start_error(e: std::sync::mpsc::RecvTimeoutError, name: &str) -> io::Error {
    match e {
        std::sync::mpsc::RecvTimeoutError::Timeout => io::Error::new(
            io::ErrorKind::TimedOut,
            format!("{name}: no respondió al abrirlo"),
        ),
        std::sync::mpsc::RecvTimeoutError::Disconnected => {
            io::Error::other(format!("{name}: el hilo de captura murió al abrirlo"))
        }
    }
}

/// Error de una espera de eventos fallida, con la causa.
#[cfg(any(windows, test))]
fn wait_failed_error(name: &str, cause: &dyn std::fmt::Display) -> io::Error {
    io::Error::other(format!(
        "{name}: falló la espera de eventos del audio: {cause}"
    ))
}

/// Cómo se llama lo que se captura, para los errores y el nombre del hilo (sin el PID).
#[cfg(windows)]
fn target_name(target: CaptureTarget) -> &'static str {
    match target {
        CaptureTarget::Microphone => "micrófono",
        CaptureTarget::App(_) => "audio de una app",
        CaptureTarget::WholeSystem => "audio del equipo",
    }
}

/// Comprueba, antes de tocar WASAPI, que el PID del loopback existe. Windows no lo valida al abrir
/// el loopback por proceso: sin esto, un PID muerto colgaría o daría un error confuso en vez de
/// fallar al momento. El PID 0 no es un proceso válido. `alive` es el resultado crudo de la
/// comprobación de vida: un `Err` se propaga (falla cerrado) y `Ok(false)` significa proceso muerto.
#[cfg(any(windows, test))]
fn ensure_app_process(pid: u32, alive: io::Result<bool>) -> io::Result<()> {
    if pid == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "audio de una app: el PID 0 no es un proceso",
        ));
    }
    match alive {
        Ok(true) => Ok(()),
        Ok(false) => Err(io::Error::new(
            io::ErrorKind::NotFound,
            "audio de una app: el proceso no existe",
        )),
        Err(e) => Err(e),
    }
}

/// Muestras de la cola de la fuente real: ~2 s a 16 kHz (128 KB), para respetar CC-01.
#[cfg(windows)]
const QUEUE_SAMPLES: usize = 2 * CAPTURE_RATE as usize;
/// Espera máxima a que el hilo diga «arrancado» o «error al abrir».
#[cfg(windows)]
const OPEN_TIMEOUT: Duration = Duration::from_secs(5);
/// Plazo para esperar al hilo de captura al soltar la fuente.
#[cfg(windows)]
const DROP_JOIN_LIMIT: Duration = Duration::from_secs(2);
/// Búfer pedido a WASAPI (100 ns por unidad): 100 ms.
#[cfg(windows)]
const BUFFER_HNS: i64 = 1_000_000;

/// Fuente WASAPI: abre el micrófono por defecto (o un loopback) en un hilo propio (COM en MTA) que alimenta la cola.
/// `Drop` pide parar y espera al hilo (`join`). `impl Source` va en W-09b.
#[cfg(windows)]
pub struct WasapiSource {
    buffer: std::sync::Arc<CaptureBuffer>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

#[cfg(windows)]
impl WasapiSource {
    /// Abre el micrófono por defecto. Error claro (nunca un pánico) si no hay dispositivo o audio.
    /// No devuelve `Ok` hasta que el flujo arrancó.
    pub fn open() -> io::Result<WasapiSource> {
        Self::open_target(CaptureTarget::Microphone)
    }

    /// Captura solo el audio del proceso `pid` (y sus hijos), a 16 kHz mono f32. Error claro si el PID
    /// no existe o Windows es anterior al build 20348.
    pub fn open_app_loopback(pid: u32) -> io::Result<WasapiSource> {
        // Windows no comprueba el PID al abrir el loopback: se verifica antes, aquí.
        ensure_app_process(pid, dayana_win32::window_list::process_alive(pid))?;
        Self::open_target(CaptureTarget::App(pid))
    }

    /// Captura todo lo que suena por la salida por defecto, a 16 kHz mono f32. No da eventos en silencio.
    pub fn open_system_loopback() -> io::Result<WasapiSource> {
        Self::open_target(CaptureTarget::WholeSystem)
    }

    fn open_target(target: CaptureTarget) -> io::Result<WasapiSource> {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{Arc, mpsc};

        let buffer = Arc::new(CaptureBuffer::new(QUEUE_SAMPLES));
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let thread = {
            let (buffer, stop) = (Arc::clone(&buffer), Arc::clone(&stop));
            std::thread::Builder::new()
                .name(format!("dayana-wasapi-{}", target_name(target)))
                .spawn(move || capture_thread(target, &buffer, &stop, &tx))?
        };
        match rx.recv_timeout(OPEN_TIMEOUT) {
            Ok(Ok(())) => Ok(WasapiSource {
                buffer,
                stop,
                thread: Some(thread),
            }),
            Ok(Err(e)) => {
                // El hilo ya salió tras avisar del error: el `join` no espera.
                if thread.join().is_err() {
                    return Err(io::Error::other(
                        "el hilo de captura entró en pánico al abrir",
                    ));
                }
                Err(e)
            }
            Err(e) => {
                // Atascado dentro de WASAPI: no se espera (colgaría); verá `stop` y saldrá solo.
                stop.store(true, Ordering::SeqCst);
                Err(start_error(e, target_name(target)))
            }
        }
    }

    /// Igual que `Source::wait_readable`.
    pub fn wait_readable(&mut self, timeout: Duration) -> io::Result<bool> {
        self.buffer.wait_readable(timeout)
    }

    /// Muestras descartadas por cola llena (lo lee W-09b para avisar).
    #[must_use]
    pub fn dropped_samples(&self) -> u64 {
        self.buffer.dropped_samples()
    }
}

#[cfg(windows)]
impl io::Read for WasapiSource {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        self.buffer.read(out)
    }
}

#[cfg(windows)]
impl Drop for WasapiSource {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            // Con plazo: un hilo atascado dentro de WASAPI no debe colgar el `Drop` (#118). Si vence,
            // se suelta; verá `stop` y saldrá solo.
            match join_until(t, DROP_JOIN_LIMIT) {
                JoinOutcome::Clean => {}
                // El hilo ya dejó el error en la cola; en `Drop` no hay a quién más avisar.
                JoinOutcome::Panicked => self
                    .buffer
                    .fail(io::Error::other("el hilo de captura entró en pánico")),
                JoinOutcome::TimedOut => self.buffer.fail(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "el hilo de captura no paró a tiempo",
                )),
            }
        }
    }
}

/// Cuerpo del hilo: COM, abrir, avisar a `open` y capturar hasta `stop` o error.
#[cfg(windows)]
fn capture_thread(
    target: CaptureTarget,
    buffer: &CaptureBuffer,
    stop: &std::sync::atomic::AtomicBool,
    started: &std::sync::mpsc::Sender<io::Result<()>>,
) {
    use super::ComGuard;

    // Un pánico en este hilo deja un error en la cola en vez de un silencio eterno.
    let _guard = CaptureGuard::new(buffer);
    let _com = match ComGuard::init() {
        Ok(c) => c,
        Err(e) => {
            // Si `open` ya no escucha (tope vencido), no hay a quién decírselo.
            started.send(Err(e)).ok();
            return;
        }
    };
    let result = run_capture(target, buffer, stop, started);
    match result {
        Ok(()) => buffer.finish(),
        Err(e) => buffer.fail(e),
    }
}

#[cfg(windows)]
fn run_capture(
    target: CaptureTarget,
    buffer: &CaptureBuffer,
    stop: &std::sync::atomic::AtomicBool,
    started: &std::sync::mpsc::Sender<io::Result<()>>,
) -> io::Result<()> {
    use std::sync::atomic::Ordering;
    use std::time::Instant;

    use wasapi::{AudioClient, DeviceEnumerator, Direction, SampleType, StreamMode, WaveFormat};

    use super::wasapi_err as werr;

    let opened = (|| {
        let name = target_name(target);
        let mut client = match target {
            CaptureTarget::Microphone => DeviceEnumerator::new()
                .and_then(|e| e.get_default_device(&Direction::Capture))
                .and_then(|d| d.get_iaudioclient()),
            // Solo admite `initialize_client`: ni `get_mixformat` ni `get_device_period` sirven aquí.
            CaptureTarget::App(pid) => AudioClient::new_application_loopback_client(pid, true),
            // `initialize_client` pone solo el indicador LOOPBACK: dispositivo de salida pedido como captura.
            CaptureTarget::WholeSystem => DeviceEnumerator::new()
                .and_then(|e| e.get_default_device(&Direction::Render))
                .and_then(|d| d.get_iaudioclient()),
        }
        .map_err(|e| werr(name, e))?;
        let format = WaveFormat::new(32, 32, &SampleType::Float, CAPTURE_RATE as usize, 1, None);
        let mode = StreamMode::EventsShared {
            autoconvert: true,
            buffer_duration_hns: BUFFER_HNS,
        };
        client
            .initialize_client(&format, &Direction::Capture, &mode)
            .map_err(|e| werr("Initialize", e))?;
        let event = client
            .set_get_eventhandle()
            .map_err(|e| werr("SetEventHandle", e))?;
        let reader = client
            .get_audiocaptureclient()
            .map_err(|e| werr("IAudioCaptureClient", e))?;
        client.start_stream().map_err(|e| werr("Start", e))?;
        Ok::<_, io::Error>((client, event, reader, format.get_blockalign() as usize))
    })();
    let (client, event, reader, frame_bytes) = match opened {
        Ok(o) => o,
        Err(e) => {
            started.send(Err(e)).ok(); // sin oyente = tope vencido; nada más que hacer
            return Ok(());
        }
    };
    if started.send(Ok(())).is_err() {
        // `open` se rindió: se para sin capturar.
        return client.stop_stream().map_err(|e| werr("Stop", e));
    }

    let mut idle = Instant::now();
    let mut since_probe = Instant::now();
    let mut raw: Vec<u8> = Vec::new();
    let mut samples: Vec<f32> = Vec::new();
    let limit = idle_limit(target);
    let result = (|| {
        while !stop.load(Ordering::SeqCst) {
            // `Err` = no hubo evento en 100 ms (u otro retorno): lo decide `on_idle`.
            let waited = Instant::now();
            let waited_for = event.wait_for_event(100);
            if waited_for.is_ok() {
                idle = Instant::now();
            } else {
                match on_idle(
                    limit,
                    waited.elapsed(),
                    idle.elapsed(),
                    since_probe.elapsed(),
                ) {
                    Idle::WaitFailed => {
                        let cause = waited_for
                            .err()
                            .map_or_else(String::new, |e| format!("{e:?}"));
                        return Err(wait_failed_error(target_name(target), &cause));
                    }
                    Idle::Dead => {
                        return Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            format!(
                                "{}: el dispositivo de audio no responde",
                                target_name(target)
                            ),
                        ));
                    }
                    // La sonda es el `GetNextPacketSize` del bucle de abajo: se espera que falle
                    // si el dispositivo desaparece (sin comprobar en un PC real, #101), y `get_current_padding` no funciona en el loopback por
                    // proceso. La muerte del proceso de `App(pid)` no da error: la vigila la tanda B.
                    Idle::Probe => since_probe = Instant::now(),
                    Idle::Keep => continue,
                }
            }
            loop {
                let frames = reader
                    .get_next_packet_size()
                    .map_err(|e| werr("GetNextPacketSize", e))?
                    .ok_or_else(|| io::Error::other("GetNextPacketSize: sin tamaño de paquete"))?;
                if frames == 0 {
                    break;
                }
                raw.resize(frames as usize * frame_bytes, 0);
                let (read, info) = reader
                    .read_from_device(&mut raw)
                    .map_err(|e| werr("GetBuffer", e))?;
                if info.flags.data_discontinuity {
                    buffer.note_discontinuity();
                }
                samples.clear();
                if info.flags.silent {
                    // Con SILENT el contenido no vale: son ceros.
                    samples.resize(read as usize, 0.0);
                } else {
                    samples.extend(
                        raw[..read as usize * frame_bytes]
                            .as_chunks::<SAMPLE_BYTES>()
                            .0
                            .iter()
                            .map(|c| f32::from_le_bytes(*c)),
                    );
                }
                buffer.push(&samples);
            }
        }
        Ok(())
    })();
    // Parar el flujo; un fallo al pararlo solo cuenta si la captura iba bien.
    let stopped = client.stop_stream().map_err(|e| werr("Stop", e));
    result.and(stopped)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::thread;
    use std::time::Instant;

    use super::*;

    fn le(samples: &[f32]) -> Vec<u8> {
        samples.iter().flat_map(|s| s.to_le_bytes()).collect()
    }

    fn drain(b: &CaptureBuffer) -> Vec<u8> {
        let mut out = vec![0u8; 1024];
        let n = b.read(&mut out).unwrap();
        out.truncate(n);
        out
    }

    // --- Anti giro ---

    #[test]
    fn vacia_espera_el_plazo_y_da_false() {
        let b = CaptureBuffer::new(16);
        let t = Instant::now();
        assert!(!b.wait_readable(Duration::from_millis(50)).unwrap());
        let e = t.elapsed();
        assert!(
            e >= Duration::from_millis(50),
            "no vuelve antes del plazo: {e:?}"
        );
        assert!(e < Duration::from_secs(2), "{e:?}");
    }

    #[test]
    fn con_datos_da_true_al_momento_y_el_read_avanza() {
        let b = CaptureBuffer::new(16);
        b.push(&[1.0, 2.0]);
        let t = Instant::now();
        assert!(b.wait_readable(Duration::from_secs(5)).unwrap());
        assert!(
            t.elapsed() < Duration::from_millis(500),
            "{:?}",
            t.elapsed()
        );
        // Esperar no consume.
        assert!(b.wait_readable(Duration::from_secs(5)).unwrap());
        assert_eq!(drain(&b), le(&[1.0, 2.0]));
    }

    #[test]
    fn sin_datos_el_read_no_bloquea_da_would_block() {
        let b = CaptureBuffer::new(16);
        assert_eq!(
            b.read(&mut [0u8; 8]).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        b.push(&[1.0]);
        drain(&b);
        assert_eq!(
            b.read(&mut [0u8; 8]).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
    }

    #[test]
    fn lectura_parcial_conserva_el_resto() {
        let b = CaptureBuffer::new(16);
        b.push(&[1.0, 2.0]);
        let mut small = [0u8; 6];
        assert_eq!(b.read(&mut small).unwrap(), 6);
        assert_eq!(small.as_slice(), &le(&[1.0, 2.0])[..6]);
        assert_eq!(drain(&b), le(&[1.0, 2.0])[6..]);
    }

    #[test]
    fn el_productor_despierta_al_que_espera_sin_agotar_el_plazo() {
        let b = Arc::new(CaptureBuffer::new(16));
        let p = Arc::clone(&b);
        let t = Instant::now();
        let h = thread::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            p.push(&[0.5]);
        });
        assert!(b.wait_readable(Duration::from_secs(10)).unwrap());
        let e = t.elapsed();
        assert!(e >= Duration::from_millis(80), "{e:?}");
        assert!(
            e < Duration::from_secs(5),
            "se despierta con el aviso: {e:?}"
        );
        h.join().unwrap();
    }

    // --- EOF y error ---

    #[test]
    fn eof_da_true_y_read_da_cero() {
        let b = CaptureBuffer::new(16);
        b.finish();
        assert!(b.wait_readable(Duration::from_secs(5)).unwrap());
        assert_eq!(b.read(&mut [0u8; 8]).unwrap(), 0);
        // Pegajoso: sigue siendo EOF.
        assert!(b.wait_readable(Duration::from_millis(10)).unwrap());
        assert_eq!(b.read(&mut [0u8; 8]).unwrap(), 0);
    }

    #[test]
    fn eof_entrega_antes_lo_que_quedaba() {
        let b = CaptureBuffer::new(16);
        b.push(&[3.0]);
        b.finish();
        assert_eq!(drain(&b), le(&[3.0]));
        assert_eq!(b.read(&mut [0u8; 8]).unwrap(), 0);
    }

    #[test]
    fn el_error_del_productor_sale_y_nunca_es_exito() {
        let b = CaptureBuffer::new(16);
        b.fail(io::Error::new(
            io::ErrorKind::BrokenPipe,
            "micrófono desconectado",
        ));
        let e = b.wait_readable(Duration::from_secs(5)).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::BrokenPipe);
        assert!(e.to_string().contains("micrófono desconectado"), "{e}");
        // Pegajoso: ni un segundo `read` ni otra espera lo convierten en éxito.
        assert_eq!(
            b.read(&mut [0u8; 8]).unwrap_err().kind(),
            io::ErrorKind::BrokenPipe
        );
        assert_eq!(
            b.read(&mut [0u8; 8]).unwrap_err().kind(),
            io::ErrorKind::BrokenPipe
        );
        assert!(b.wait_readable(Duration::from_millis(10)).is_err());
    }

    #[test]
    fn el_error_llega_despues_de_los_datos_ya_capturados() {
        let b = CaptureBuffer::new(16);
        b.push(&[1.0]);
        b.fail(io::Error::other("fallo"));
        assert!(b.wait_readable(Duration::from_secs(5)).unwrap());
        assert_eq!(drain(&b), le(&[1.0]));
        assert!(b.read(&mut [0u8; 8]).is_err());
        assert!(b.wait_readable(Duration::from_millis(10)).is_err());
    }

    // --- Cola llena ---

    #[test]
    fn llena_descarta_lo_mas_viejo_y_lo_cuenta() {
        let b = CaptureBuffer::new(4);
        b.push(&[1.0, 2.0, 3.0]);
        b.push(&[4.0, 5.0, 6.0]);
        assert_eq!(b.dropped_samples(), 2);
        assert_eq!(drain(&b), le(&[3.0, 4.0, 5.0, 6.0]));
    }

    #[test]
    fn un_bloque_mayor_que_la_cola_deja_solo_el_final() {
        let b = CaptureBuffer::new(4);
        b.push(&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0]);
        assert_eq!(b.dropped_samples(), 2);
        assert_eq!(drain(&b), le(&[3.0, 4.0, 5.0, 6.0]));
    }

    #[test]
    fn descartar_no_desalinea_el_flujo_tras_una_lectura_parcial() {
        let b = CaptureBuffer::new(3);
        b.push(&[1.0, 2.0, 3.0]);
        // El lector se lleva 2 bytes de la primera muestra; luego la cola se llena.
        assert_eq!(b.read(&mut [0u8; 2]).unwrap(), 2);
        b.push(&[4.0, 5.0]);
        // Se tiran muestras enteras del frente: lo que queda sigue en fase con el flujo original.
        assert_eq!(drain(&b), le(&[3.0, 4.0, 5.0])[2..]);
    }

    // --- Qué vigilar según lo que se captura (W-12a) ---

    #[test]
    fn only_the_microphone_has_an_idle_limit() {
        assert_eq!(
            idle_limit(CaptureTarget::Microphone),
            Some(Duration::from_secs(2))
        );
        assert_eq!(idle_limit(CaptureTarget::App(1234)), None);
        assert_eq!(idle_limit(CaptureTarget::WholeSystem), None);
    }

    // --- El PID del loopback debe existir antes de abrir WASAPI (W-12a) ---

    #[test]
    fn app_process_rejects_pid_zero() {
        let e = ensure_app_process(0, Ok(true)).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn app_process_rejects_missing_process() {
        let e = ensure_app_process(1234, Ok(false)).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::NotFound);
        assert!(!e.to_string().contains("1234"));
    }

    #[test]
    fn app_process_propagates_check_error() {
        let e = ensure_app_process(1234, Err(io::Error::from(io::ErrorKind::PermissionDenied)))
            .unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn app_process_accepts_live_process() {
        assert!(ensure_app_process(std::process::id(), Ok(true)).is_ok());
    }

    // --- Qué hacer sin evento (W-12a): micro muerto, loopback vivo y espera fallida ---

    // --- micro ---

    #[test]
    fn microphone_keeps_while_idle_is_below_the_limit() {
        let limit = idle_limit(CaptureTarget::Microphone);
        assert_eq!(
            on_idle(
                limit,
                Duration::from_millis(100),
                Duration::from_secs(1),
                Duration::from_secs(60),
            ),
            Idle::Keep
        );
    }

    #[test]
    fn microphone_dies_once_idle_passes_the_limit() {
        let limit = idle_limit(CaptureTarget::Microphone);
        assert_eq!(
            on_idle(
                limit,
                Duration::from_millis(100),
                Duration::from_millis(2100),
                Duration::from_secs(60),
            ),
            Idle::Dead
        );
    }

    #[test]
    fn microphone_never_probes_even_with_a_huge_since_probe() {
        let limit = idle_limit(CaptureTarget::Microphone);
        for since_probe in [
            Duration::from_secs(0),
            Duration::from_secs(2),
            Duration::from_secs(3600),
        ] {
            let idle = on_idle(
                limit,
                Duration::from_millis(100),
                Duration::from_secs(0),
                since_probe,
            );
            assert_ne!(idle, Idle::Probe, "el micro no sondea: {since_probe:?}");
        }
    }

    // --- loopback ---

    #[test]
    fn loopback_never_dies_even_after_an_hour_without_events() {
        let limit = idle_limit(CaptureTarget::WholeSystem);
        assert_eq!(
            on_idle(
                limit,
                Duration::from_millis(100),
                Duration::from_secs(3600),
                Duration::from_secs(1),
            ),
            Idle::Keep
        );
    }

    #[test]
    fn loopback_probes_once_the_probe_clock_reaches_the_interval() {
        let limit = idle_limit(CaptureTarget::App(1234));
        assert_eq!(
            on_idle(
                limit,
                Duration::from_millis(100),
                Duration::from_secs(3600),
                Duration::from_secs(2),
            ),
            Idle::Probe
        );
    }

    // --- espera fallida (los dos objetivos) ---

    #[test]
    fn a_wait_that_returns_at_once_is_a_failure_for_both_targets() {
        for target in [
            CaptureTarget::Microphone,
            CaptureTarget::App(1234),
            CaptureTarget::WholeSystem,
        ] {
            assert_eq!(
                on_idle(
                    idle_limit(target),
                    Duration::from_millis(1),
                    Duration::from_secs(3600),
                    Duration::from_secs(3600),
                ),
                Idle::WaitFailed,
                "{target:?}"
            );
        }
    }

    #[test]
    fn a_full_wait_interval_is_never_a_failure() {
        for target in [
            CaptureTarget::Microphone,
            CaptureTarget::App(1234),
            CaptureTarget::WholeSystem,
        ] {
            assert_ne!(
                on_idle(
                    idle_limit(target),
                    Duration::from_millis(100),
                    Duration::from_secs(0),
                    Duration::from_secs(0),
                ),
                Idle::WaitFailed,
                "{target:?}"
            );
        }
    }

    // --- RED de D2-T3 (#86, #118, #101) ---

    // Guarda del hilo de captura: un pánico sin `finish`/`fail` no puede dejar un micro mudo sin error.

    #[test]
    fn un_panico_del_hilo_de_captura_deja_un_error_y_no_un_silencio() {
        let b = Arc::new(CaptureBuffer::new(16));
        let p = Arc::clone(&b);
        let h = thread::spawn(move || {
            let _g = CaptureGuard::new(&p);
            panic!("pánico de prueba en el hilo de captura");
        });
        assert!(h.join().is_err());
        // Falla hoy: sin guarda, la espera da `Ok(false)` para siempre.
        let e = b.wait_readable(Duration::from_millis(50)).unwrap_err();
        assert!(e.to_string().contains("pánico"), "{e}");
        assert!(b.read(&mut [0u8; 8]).is_err());
    }

    #[test]
    fn la_guarda_no_pisa_un_finish_ni_un_fail_ya_dados() {
        let b = CaptureBuffer::new(16);
        {
            let _g = CaptureGuard::new(&b);
            b.finish();
        }
        assert!(b.wait_readable(Duration::from_millis(10)).unwrap());
        assert_eq!(b.read(&mut [0u8; 8]).unwrap(), 0);

        let b = CaptureBuffer::new(16);
        {
            let _g = CaptureGuard::new(&b);
            b.fail(io::Error::new(io::ErrorKind::BrokenPipe, "original"));
        }
        let e = b.wait_readable(Duration::from_millis(10)).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::BrokenPipe);
        assert!(e.to_string().contains("original"), "{e}");
    }

    // `wait_readable` espera sin girar: se cuentan los cambios de contexto voluntarios del hilo
    // (un bucle con `sleep(1ms)` daría cientos en 300 ms; la espera de la `Condvar`, un puñado).

    #[cfg(target_os = "linux")]
    fn voluntary_switches() -> u64 {
        let status = std::fs::read_to_string("/proc/thread-self/status").unwrap();
        status
            .lines()
            .find_map(|l| l.strip_prefix("voluntary_ctxt_switches:"))
            .unwrap()
            .trim()
            .parse()
            .unwrap()
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn wait_readable_vacia_no_gira() {
        let b = CaptureBuffer::new(16);
        let antes = voluntary_switches();
        assert!(!b.wait_readable(Duration::from_millis(300)).unwrap());
        let despertares = voluntary_switches() - antes;
        assert!(
            despertares <= 5,
            "giró: {despertares} despertares en 300 ms"
        );
    }

    // `join` con plazo en `Drop` (#118): un hilo atascado dentro de WASAPI no cuelga a quien lo suelta.

    #[test]
    fn join_until_no_espera_a_un_hilo_atascado_mas_alla_del_plazo() {
        let (release, gate) = std::sync::mpsc::channel::<()>();
        let t = thread::spawn(move || {
            gate.recv().ok();
        });
        let start = Instant::now();
        let out = join_until(t, Duration::from_millis(100));
        let e = start.elapsed();
        // Se suelta al hilo para que la prueba no deje nada vivo.
        release.send(()).unwrap();
        assert_eq!(out, JoinOutcome::TimedOut);
        assert!(e >= Duration::from_millis(100), "no espera el plazo: {e:?}");
        assert!(e < Duration::from_secs(2), "{e:?}");
    }

    #[test]
    fn join_until_distingue_hilo_limpio_de_hilo_con_panico() {
        let limpio = thread::spawn(|| {});
        assert_eq!(
            join_until(limpio, Duration::from_secs(5)),
            JoinOutcome::Clean
        );
        let roto = thread::spawn(|| panic!("pánico de prueba"));
        assert_eq!(
            join_until(roto, Duration::from_secs(5)),
            JoinOutcome::Panicked
        );
    }

    #[test]
    fn join_until_espera_a_un_hilo_lento_dentro_del_plazo() {
        let t = thread::spawn(|| thread::sleep(Duration::from_millis(100)));
        assert_eq!(join_until(t, Duration::from_secs(5)), JoinOutcome::Clean);
    }

    // Huecos de WASAPI (`data_discontinuity`).

    #[test]
    fn los_huecos_de_wasapi_se_cuentan_aparte_de_lo_descartado() {
        let b = CaptureBuffer::new(4);
        assert_eq!(b.discontinuities(), 0);
        b.note_discontinuity();
        b.note_discontinuity();
        b.push(&[1.0]);
        assert_eq!(b.discontinuities(), 2);
        assert_eq!(b.dropped_samples(), 0);
    }

    // Capacidad 0 y desbordamiento de `capacity * 4`.

    #[test]
    fn capacidad_cero_no_descarta_todo() {
        let b = CaptureBuffer::new(0);
        b.push(&[1.0]);
        // Mínimo de una muestra: lo último que llegó se conserva.
        assert_eq!(b.dropped_samples(), 0);
        assert_eq!(drain(&b), le(&[1.0]));
    }

    #[test]
    fn una_capacidad_enorme_no_desborda() {
        // Falla hoy: `usize::MAX * 4` entra en pánico (desbordamiento) en depuración.
        let b = CaptureBuffer::new(usize::MAX);
        b.push(&[1.0, 2.0]);
        assert_eq!(b.dropped_samples(), 0);
        assert_eq!(drain(&b), le(&[1.0, 2.0]));
    }

    // Precedencia entre error y EOF: manda lo que ocurrió primero y no se reescribe.

    #[test]
    fn un_fail_posterior_a_finish_no_convierte_el_eof_en_error() {
        let b = CaptureBuffer::new(16);
        b.finish();
        b.fail(io::Error::other("tarde"));
        assert!(b.wait_readable(Duration::from_millis(10)).unwrap());
        assert_eq!(b.read(&mut [0u8; 8]).unwrap(), 0);
    }

    #[test]
    fn un_finish_posterior_a_fail_deja_el_error() {
        let b = CaptureBuffer::new(16);
        b.fail(io::Error::new(io::ErrorKind::BrokenPipe, "primero"));
        b.finish();
        assert_eq!(
            b.read(&mut [0u8; 8]).unwrap_err().kind(),
            io::ErrorKind::BrokenPipe
        );
        assert!(b.wait_readable(Duration::from_millis(10)).is_err());
    }

    #[test]
    fn un_segundo_fail_no_pisa_al_primero() {
        let b = CaptureBuffer::new(16);
        b.fail(io::Error::new(io::ErrorKind::BrokenPipe, "primero"));
        b.fail(io::Error::new(io::ErrorKind::TimedOut, "segundo"));
        let e = b.read(&mut [0u8; 8]).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::BrokenPipe);
        assert!(e.to_string().contains("primero"), "{e}");
    }

    // `recv_timeout`: una desconexión del hilo no es un plazo vencido.

    #[test]
    fn el_hilo_que_muere_antes_de_avisar_no_se_informa_como_plazo_vencido() {
        let e = start_error(std::sync::mpsc::RecvTimeoutError::Disconnected, "micrófono");
        assert_ne!(e.kind(), io::ErrorKind::TimedOut, "{e}");
        assert!(e.to_string().contains("micrófono"), "{e}");
        let e = start_error(std::sync::mpsc::RecvTimeoutError::Timeout, "micrófono");
        assert_eq!(e.kind(), io::ErrorKind::TimedOut);
    }

    // #101: causa del error de espera, umbral de 50 ms y borde `idle == límite`.

    #[test]
    fn el_error_de_espera_fallida_lleva_la_causa() {
        let e = wait_failed_error("micrófono", &"WAIT_FAILED (6)");
        assert!(e.to_string().contains("micrófono"), "{e}");
        assert!(e.to_string().contains("WAIT_FAILED (6)"), "{e}");
    }

    #[test]
    fn el_umbral_de_espera_fallida_es_de_50_ms() {
        let con = |waited_ms| {
            on_idle(
                None,
                Duration::from_millis(waited_ms),
                Duration::ZERO,
                Duration::ZERO,
            )
        };
        assert_eq!(con(49), Idle::WaitFailed);
        assert_eq!(con(50), Idle::Keep);
    }

    #[test]
    fn el_micro_muere_solo_cuando_idle_supera_el_limite() {
        let limit = idle_limit(CaptureTarget::Microphone).unwrap();
        let con = |idle| {
            on_idle(
                Some(limit),
                Duration::from_millis(100),
                idle,
                Duration::ZERO,
            )
        };
        assert_eq!(con(limit), Idle::Keep, "idle == límite aún no es muerto");
        assert_eq!(con(limit + Duration::from_millis(1)), Idle::Dead);
    }

    #[test]
    fn la_sonda_del_loopback_toca_justo_en_el_intervalo() {
        let con = |since| on_idle(None, Duration::from_millis(100), Duration::ZERO, since);
        assert_eq!(con(PROBE_EVERY - Duration::from_millis(1)), Idle::Keep);
        assert_eq!(con(PROBE_EVERY), Idle::Probe);
    }

    // --- Wine (sin audio real) ---

    #[cfg(windows)]
    #[test]
    fn la_fuente_cumple_read_y_send() {
        fn needs<T: io::Read + Send>() {}
        needs::<WasapiSource>();
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "PC real: abre el micrófono; solo con Andrés delante"]
    fn abrir_sin_audio_da_un_error_claro_y_no_un_panico() {
        match WasapiSource::open() {
            Ok(mut s) => {
                // Con un dispositivo (o el de Wine), cerrarla es limpio.
                s.wait_readable(Duration::from_millis(50)).ok();
                drop(s);
            }
            Err(e) => assert!(!e.to_string().is_empty()),
        }
    }

    // --- PC real (sin elevar; abre el micrófono 1 s, no reproduce nada) ---

    #[cfg(windows)]
    #[test]
    #[ignore = "PC real: abre el micrófono por defecto 1 s"]
    fn la_captura_real_da_muestras_f32_mono_a_16k_y_drop_la_cierra() {
        use std::io::Read;
        let mut s = WasapiSource::open().unwrap();
        let start = Instant::now();
        let mut bytes = Vec::new();
        let mut buf = [0u8; 4096];
        while start.elapsed() < Duration::from_secs(1) {
            if s.wait_readable(Duration::from_millis(100)).unwrap() {
                let n = s.read(&mut buf).unwrap();
                assert_ne!(n, 0, "EOF inesperado");
                bytes.extend_from_slice(&buf[..n]);
            }
        }
        assert_eq!(bytes.len() % SAMPLE_BYTES, 0, "muestras enteras");
        // 1 s a 16 kHz mono f32 son unos 64 000 bytes; margen amplio por el arranque del motor.
        let expected = CAPTURE_RATE as usize * SAMPLE_BYTES;
        assert!(
            (expected / 2..=expected * 2).contains(&bytes.len()),
            "{} bytes en 1 s",
            bytes.len()
        );
        assert!(
            bytes
                .as_chunks::<SAMPLE_BYTES>()
                .0
                .iter()
                .all(|c| f32::from_le_bytes(*c).abs() <= 1.0),
            "f32 normalizado"
        );
        let t = Instant::now();
        drop(s);
        assert!(
            t.elapsed() < Duration::from_secs(2),
            "Drop cierra y espera al hilo"
        );
    }

    // --- PC real: loopbacks (W-12a; sin elevar) ---

    /// Abre, espera 3 s sin que suene nada y cierra: ninguna espera da `Err`. 5 veces seguidas en el
    /// mismo hilo y 3 en hilos nuevos (la lección de W-12b: la segunda apertura es la que se cae).
    #[cfg(windows)]
    fn survives_silence(open: fn() -> io::Result<WasapiSource>) {
        use std::io::Read;
        fn once(open: fn() -> io::Result<WasapiSource>) {
            let mut s = open().unwrap();
            let start = Instant::now();
            let mut buf = [0u8; 4096];
            while start.elapsed() < Duration::from_secs(3) {
                if s.wait_readable(Duration::from_millis(200)).unwrap() {
                    let n = s.read(&mut buf).unwrap();
                    assert!(n <= buf.len());
                }
            }
            drop(s);
        }
        for _ in 0..5 {
            once(open);
        }
        for _ in 0..3 {
            thread::spawn(move || once(open)).join().unwrap();
        }
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "PC real: abre el loopback de todo el sistema 8 veces, 3 s cada una"]
    fn system_loopback_survives_silence() {
        survives_silence(WasapiSource::open_system_loopback);
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "PC real: abre el loopback del propio proceso 8 veces, 3 s cada una"]
    fn app_loopback_of_own_process_survives_silence() {
        survives_silence(|| WasapiSource::open_app_loopback(std::process::id()));
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "PC real: reproduce 2 s de un tono de 440 Hz por la salida por defecto"]
    fn app_loopback_captures_own_tone_at_16k() {
        use std::io::Read;
        use std::sync::Arc;

        use super::super::player::WasapiPlayer;

        let rate = 22_050u32;
        let seconds = 2usize;
        let pcm: Vec<u8> = (0..rate as usize * seconds)
            .flat_map(|n| {
                let t = n as f32 / rate as f32;
                let v = (t * 440.0 * std::f32::consts::TAU).sin() * 0.3;
                ((v * f32::from(i16::MAX)) as i16).to_le_bytes()
            })
            .collect();
        let mut s = WasapiSource::open_app_loopback(std::process::id()).unwrap();
        let player = Arc::new(WasapiPlayer::new(pcm, rate));
        let p = Arc::clone(&player);
        let playing = thread::spawn(move || p.play());
        let mut bytes = Vec::new();
        let mut buf = [0u8; 4096];
        // Se lee mientras suena y un poco más, para vaciar lo que quede en la cola.
        let mut tail = None;
        while tail.is_none_or(|t: Instant| t.elapsed() < Duration::from_millis(300)) {
            if playing.is_finished() && tail.is_none() {
                tail = Some(Instant::now());
            }
            if s.wait_readable(Duration::from_millis(100)).unwrap() {
                let n = s.read(&mut buf).unwrap();
                bytes.extend_from_slice(&buf[..n]);
            }
        }
        playing.join().unwrap().unwrap();
        assert_eq!(bytes.len() % SAMPLE_BYTES, 0, "muestras enteras");
        let samples: Vec<f32> = bytes
            .as_chunks::<SAMPLE_BYTES>()
            .0
            .iter()
            .map(|c| f32::from_le_bytes(*c))
            .collect();
        assert!(samples.iter().any(|v| v.abs() > 0.0), "hay señal capturada");
        // Se mide solo el tramo con señal: el arranque y el vaciado añaden
        // muestras sin tono y hacían la cuenta total intermitente.
        const TONE_THRESHOLD: f32 = 0.01;
        let first = samples.iter().position(|v| v.abs() > TONE_THRESHOLD);
        let last = samples.iter().rposition(|v| v.abs() > TONE_THRESHOLD);
        let (Some(first), Some(last)) = (first, last) else {
            panic!("no se encontró ningún tramo con señal");
        };
        let tone_len = last - first + 1;
        // 16 kHz mono: 2 s de tono son unas 32 000 muestras (±20 %).
        let expected = CAPTURE_RATE as usize * seconds;
        assert!(
            (expected * 8 / 10..=expected * 12 / 10).contains(&tone_len),
            "{} muestras de tono para {} esperadas",
            tone_len,
            expected
        );
    }

    /// El loopback por app captura SOLO esa app (D2-T9, #101): con un hijo vivo y callado de por medio
    /// y el proceso propio sonando por la salida por defecto, del hijo no debe llegar señal.
    /// Sin micrófono: solo el altavoz, 2 s.
    #[cfg(windows)]
    #[test]
    #[ignore = "PC real: abre el altavoz (tono de 2 s) y el loopback de una sola app"]
    #[allow(clippy::disallowed_methods)] // preparación de la prueba: el hijo se mata al final
    fn app_loopback_of_a_silent_child_ignores_our_own_tone() {
        use std::io::Read;
        use std::process::{Command, Stdio};
        use std::sync::Arc;

        use super::super::player::WasapiPlayer;

        // `ping` aguanta 8 s sin sonar y sin pedir una consola; `timeout` falla con la entrada
        // redirigida, que es como corren las pruebas.
        // Mata y espera al hijo también si la prueba entra en pánico.
        struct KillOnDrop(std::process::Child);
        impl Drop for KillOnDrop {
            fn drop(&mut self) {
                // Limpieza de la prueba: el hijo puede haber terminado ya.
                self.0.kill().ok();
                self.0.wait().ok();
            }
        }
        let mut child = KillOnDrop(
            Command::new("cmd")
                .args(["/c", "ping", "-n", "8", "127.0.0.1"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let rate = 22_050u32;
        let pcm: Vec<u8> = (0..rate as usize * 2)
            .flat_map(|n| {
                let t = n as f32 / rate as f32;
                let v = (t * 440.0 * std::f32::consts::TAU).sin() * 0.3;
                ((v * f32::from(i16::MAX)) as i16).to_le_bytes()
            })
            .collect();
        let opened = WasapiSource::open_app_loopback(child.0.id());
        let opened_ok = opened.is_ok();
        let mut peak = 0f32;
        let mut bytes_read = 0usize;
        if let Ok(mut s) = opened {
            let player = Arc::new(WasapiPlayer::new(pcm, rate));
            let p = Arc::clone(&player);
            let playing = thread::spawn(move || p.play());
            let mut buf = [0u8; 4096];
            let mut tail = None;
            while tail.is_none_or(|t: Instant| t.elapsed() < Duration::from_millis(300)) {
                if playing.is_finished() && tail.is_none() {
                    tail = Some(Instant::now());
                }
                if s.wait_readable(Duration::from_millis(100)).unwrap() {
                    let n = s.read(&mut buf).unwrap();
                    bytes_read += n;
                    for c in buf[..n].as_chunks::<SAMPLE_BYTES>().0 {
                        peak = peak.max(f32::from_le_bytes(*c).abs());
                    }
                }
            }
            playing.join().unwrap().unwrap();
        }
        let still_running = child.0.try_wait().unwrap().is_none();
        assert!(opened_ok, "el loopback del hijo no se abrió");
        assert!(
            still_running,
            "el hijo debía seguir vivo durante la captura"
        );
        // Sin paquetes leídos, `peak < 0.001` pasaría en vacío.
        assert!(
            bytes_read > 0,
            "el loopback del hijo no entregó ningún paquete"
        );
        assert!(peak < 0.001, "llegó señal del proceso propio: pico {peak}");
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "PC real: pide el loopback de un PID que no existe, 3 veces"]
    fn app_loopback_of_missing_pid_fails_fast() {
        for _ in 0..3 {
            let t = Instant::now();
            assert!(WasapiSource::open_app_loopback(0xFFFF_FFF0).is_err());
            assert!(
                t.elapsed() < Duration::from_secs(5),
                "tarda {:?}",
                t.elapsed()
            );
        }
    }
}
