//! Doble de prueba de `Transcriber`: respuestas programadas, contador de llamadas y espera opcional.
#![allow(dead_code)] // cada archivo de pruebas usa solo una parte

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use dayana::voice::stt::{Heard, SttError, Transcriber};
use tokio_util::sync::CancellationToken;

pub struct FakeTranscriber {
    /// Si la cola se agota, responde `Helper("cola vacía")`: delata llamadas de más.
    queue: VecDeque<Result<Heard, SttError>>,
    pub calls: Arc<AtomicUsize>,
    delay: Option<Duration>,
    /// Esperas distintas por llamada, en orden; cuando se agotan vale `delay`.
    delays: VecDeque<Duration>,
    spy: Spy,
}

/// Lo que el transcriptor falso vio; se queda en la prueba cuando el transcriptor se mueve al
/// `Fallback` (F3-U07b).
#[derive(Clone, Default)]
pub struct Spy {
    pub calls: Arc<AtomicUsize>,
    pub starts: Arc<AtomicUsize>,
    pub releases: Arc<AtomicUsize>,
    /// El audio de cada llamada a `transcribe`, en orden.
    pub audios: Arc<Mutex<Vec<Vec<f32>>>>,
}

impl Spy {
    pub fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    pub fn starts(&self) -> usize {
        self.starts.load(Ordering::SeqCst)
    }

    pub fn releases(&self) -> usize {
        self.releases.load(Ordering::SeqCst)
    }

    pub fn audios(&self) -> Vec<Vec<f32>> {
        self.audios.lock().expect("mutex").clone()
    }
}

impl FakeTranscriber {
    pub fn new(replies: Vec<Result<Heard, SttError>>) -> FakeTranscriber {
        let spy = Spy::default();
        FakeTranscriber {
            queue: replies.into(),
            calls: spy.calls.clone(),
            delay: None,
            delays: VecDeque::new(),
            spy,
        }
    }

    /// Los contadores y el audio recibido, para seguir mirándolos tras mover el transcriptor.
    pub fn spy(&self) -> Spy {
        self.spy.clone()
    }

    /// Siempre responde lo mismo, las veces que haga falta.
    pub fn saying(text: &str, times: usize) -> FakeTranscriber {
        FakeTranscriber::new((0..times).map(|_| Ok(heard(text))).collect())
    }

    pub fn with_delay(mut self, d: Duration) -> FakeTranscriber {
        self.delay = Some(d);
        self
    }

    /// Una espera por llamada (la 1.ª, la 2.ª...); después, la de `with_delay` si la hay.
    pub fn with_delays(mut self, ds: Vec<Duration>) -> FakeTranscriber {
        self.delays = ds.into();
        self
    }

    pub fn counter(&self) -> Arc<AtomicUsize> {
        self.calls.clone()
    }
}

pub fn heard(text: &str) -> Heard {
    Heard {
        text: text.to_string(),
        no_speech: Some(0.1),
    }
}

impl Transcriber for FakeTranscriber {
    // Modela a whisper-rs: sus `Heard` llevan `no_speech`.
    fn gives_no_speech(&self) -> bool {
        true
    }

    fn transcribe<'a>(
        &'a mut self,
        audio: &'a [f32],
        cancel: &'a CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<Heard, SttError>> + Send + 'a>> {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.spy.audios.lock().expect("mutex").push(audio.to_vec());
            if let Some(d) = self.delays.pop_front().or(self.delay) {
                tokio::select! {
                    () = tokio::time::sleep(d) => {}
                    () = cancel.cancelled() => return Err(SttError::Cancelled),
                }
            }
            self.queue
                .pop_front()
                .unwrap_or_else(|| Err(SttError::Helper("cola vacía".into())))
        })
    }

    fn start(&mut self) -> Pin<Box<dyn Future<Output = Result<(), SttError>> + Send + '_>> {
        Box::pin(async move {
            self.spy.starts.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
    }

    fn release(&mut self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(async move {
            self.spy.releases.fetch_add(1, Ordering::SeqCst);
        })
    }
}

// ====================================================================================
// F3-U02: doble de prueba de `WakeDetector`
// ====================================================================================

use std::sync::Mutex;

use dayana_voice::wake::WakeDetector;

/// Lo que el detector falso vio; se comparte con la prueba porque el detector viaja al hilo.
#[derive(Default)]
pub struct Probe {
    /// Primera muestra de cada trama recibida, en orden (las pruebas ponen el índice de la trama).
    pub seen: Mutex<Vec<f32>>,
    pub resets: AtomicUsize,
}

impl Probe {
    pub fn fed(&self) -> usize {
        self.seen.lock().expect("mutex").len()
    }

    pub fn resets(&self) -> usize {
        self.resets.load(Ordering::SeqCst)
    }
}

/// Detecta (`true`) en las llamadas a `feed` cuyo número (desde 0, sin contar `reset`) está en `hits`.
pub struct FakeWakeDetector {
    hits: Vec<usize>,
    calls: usize,
    probe: Arc<Probe>,
}

impl FakeWakeDetector {
    pub fn at(hits: &[usize]) -> (FakeWakeDetector, Arc<Probe>) {
        let probe = Arc::new(Probe::default());
        let det = FakeWakeDetector {
            hits: hits.to_vec(),
            calls: 0,
            probe: probe.clone(),
        };
        (det, probe)
    }
}

impl WakeDetector for FakeWakeDetector {
    fn feed(&mut self, frame: &[f32]) -> bool {
        assert_eq!(frame.len(), dayana_voice::wake::FRAME_SAMPLES);
        self.probe.seen.lock().expect("mutex").push(frame[0]);
        let hit = self.hits.contains(&self.calls);
        self.calls += 1;
        hit
    }

    fn reset(&mut self) {
        self.probe.resets.fetch_add(1, Ordering::SeqCst);
    }
}

// ====================================================================================
// F3-U03: doble de prueba de `SpeechDetector`
// ====================================================================================

use dayana_voice::vad::{SpeechDetector, VadError};

type Decide = Box<dyn FnMut(&[f32]) -> Result<bool, VadError> + Send>;

/// VAD falso: decide cada trama con la función dada y cuenta los `reset`.
pub struct FakeVad {
    decide: Decide,
    resets: Arc<AtomicUsize>,
}

impl FakeVad {
    pub fn boxed(
        decide: impl FnMut(&[f32]) -> Result<bool, VadError> + Send + 'static,
    ) -> (Box<dyn SpeechDetector>, Arc<AtomicUsize>) {
        let resets = Arc::new(AtomicUsize::new(0));
        let vad = FakeVad {
            decide: Box::new(decide),
            resets: resets.clone(),
        };
        (Box::new(vad), resets)
    }
}

impl SpeechDetector for FakeVad {
    fn is_speech(&mut self, frame: &[f32]) -> Result<bool, VadError> {
        (self.decide)(frame)
    }

    fn reset(&mut self) {
        self.resets.fetch_add(1, Ordering::SeqCst);
    }
}

// ====================================================================================
// F3-U05: doble de prueba de `Speaker`
// ====================================================================================

use dayana::daemon::VoiceSample;
use dayana::voice::tts::{Cue, SpeakEvent, Speaker, TtsError};
use tokio::sync::mpsc;

/// Lo que se le pidió al hablante falso, en orden.
#[derive(Debug, Clone, PartialEq)]
pub enum SpeakerCall {
    Speak(Vec<String>),
    /// `speak_sample` (MB-07b): las frases y la muestra.
    Sample(Vec<String>, VoiceSample),
    Stop,
    Release,
    /// `cue` (MB-18): el sonido de empezar o de dejar de escuchar.
    Cue(Cue),
}

/// Cómo habla el hablante falso (F3-U07b).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpeakMode {
    /// `speak` emite un `SentenceStarted(i)` por frase y un `Done`, al momento.
    Auto,
    /// `speak` solo anota la llamada: la prueba emite los eventos por el `Sender` que devuelve
    /// `with_mode`. Además, `stop` deja un `Done` rezagado en el canal, como un `PiperSpeaker`
    /// que ya lo había encolado: el controlador tiene que vaciarlo tras `stop().await`.
    Manual,
    /// `speak` anota la llamada y falla (Piper no arranca): no emite ningún evento.
    Failing,
    /// MB-18: habla como `Auto`, pero `cue` falla (el `pw-play` del sonido no arranca).
    CueFailing,
    /// MB-18: habla como `Auto`, pero `cue` nunca vuelve (un `pw-play` colgado): el ejecutor debe
    /// ponerle su propio plazo.
    CueHanging,
}

type SpeakerCalls = Arc<Mutex<Vec<SpeakerCall>>>;

/// Hablante falso: anota las llamadas y, según su [`SpeakMode`], emite los eventos.
pub struct FakeSpeaker {
    calls: SpeakerCalls,
    events: mpsc::Sender<SpeakEvent>,
    mode: SpeakMode,
}

impl FakeSpeaker {
    pub fn new() -> (FakeSpeaker, mpsc::Receiver<SpeakEvent>, SpeakerCalls) {
        let (speaker, rx, calls, _) = FakeSpeaker::with_mode(SpeakMode::Auto);
        (speaker, rx, calls)
    }

    /// Además de lo de `new`, el `Sender` del mismo canal de eventos (para el modo `Manual`).
    pub fn with_mode(
        mode: SpeakMode,
    ) -> (
        FakeSpeaker,
        mpsc::Receiver<SpeakEvent>,
        SpeakerCalls,
        mpsc::Sender<SpeakEvent>,
    ) {
        let (events, rx) = mpsc::channel(64);
        let calls = Arc::new(Mutex::new(Vec::new()));
        let speaker = FakeSpeaker {
            calls: calls.clone(),
            events: events.clone(),
            mode,
        };
        (speaker, rx, calls, events)
    }

    fn note(&self, call: SpeakerCall) {
        self.calls.lock().expect("mutex").push(call);
    }
}

impl Speaker for FakeSpeaker {
    fn speak(
        &mut self,
        sentences: Vec<String>,
    ) -> Pin<Box<dyn Future<Output = Result<(), TtsError>> + Send + '_>> {
        Box::pin(async move {
            match self.mode {
                SpeakMode::Failing => {
                    self.note(SpeakerCall::Speak(sentences));
                    return Err(TtsError::Helper("piper de prueba que falla".into()));
                }
                SpeakMode::Manual => {
                    self.note(SpeakerCall::Speak(sentences));
                    return Ok(());
                }
                SpeakMode::Auto | SpeakMode::CueFailing | SpeakMode::CueHanging => {}
            }
            for i in 0..sentences.len() {
                self.events
                    .send(SpeakEvent::SentenceStarted(i))
                    .await
                    .expect("canal de eventos");
            }
            self.note(SpeakerCall::Speak(sentences));
            self.events
                .send(SpeakEvent::Done)
                .await
                .expect("canal de eventos");
            Ok(())
        })
    }

    fn speak_sample(
        &mut self,
        sentences: Vec<String>,
        sample: VoiceSample,
    ) -> Pin<Box<dyn Future<Output = Result<(), TtsError>> + Send + '_>> {
        Box::pin(async move {
            self.note(SpeakerCall::Sample(sentences, sample));
            if self.mode == SpeakMode::Failing {
                return Err(TtsError::Helper("piper de prueba que falla".into()));
            }
            Ok(())
        })
    }

    fn stop(&mut self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(async move {
            self.note(SpeakerCall::Stop);
            if self.mode == SpeakMode::Manual {
                // El `Done` que ya estaba en el canal cuando se cortó la habla.
                self.events
                    .send(SpeakEvent::Done)
                    .await
                    .expect("canal de eventos");
            }
        })
    }

    fn release(&mut self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(async move { self.note(SpeakerCall::Release) })
    }

    fn cue(&mut self, cue: Cue) -> Pin<Box<dyn Future<Output = Result<(), TtsError>> + Send + '_>> {
        Box::pin(async move {
            self.note(SpeakerCall::Cue(cue));
            match self.mode {
                SpeakMode::CueFailing => {
                    Err(TtsError::Helper("pw-play de prueba que falla".into()))
                }
                SpeakMode::CueHanging => std::future::pending().await,
                _ => Ok(()),
            }
        })
    }
}

// ====================================================================================
// F3-U02 / F3-U07b: fuentes de audio falsas, plazos del hilo y micrófono de las pruebas
// ====================================================================================

use std::io::{self, Read};
#[cfg(target_os = "linux")]
use std::os::fd::{AsFd, BorrowedFd};
#[cfg(target_os = "linux")]
use std::os::unix::net::UnixStream;
#[cfg(target_os = "linux")]
use std::sync::atomic::AtomicBool;

#[cfg(target_os = "linux")]
use dayana::voice::capture::poll_fd;
use dayana::voice::capture::{AudioConfig, FRAME_BYTES, Launcher, Source, WatchdogTiming};
use dayana_voice::wake::FRAME_SAMPLES;

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

/// Una trama con todas las muestras iguales a `value`.
pub fn frame_of(value: f32) -> Vec<u8> {
    let mut b = Vec::with_capacity(FRAME_BYTES);
    for _ in 0..FRAME_SAMPLES {
        b.extend_from_slice(&value.to_le_bytes());
    }
    b
}

/// Una trama cuyas muestras valen su índice (así se sabe qué trama es).
pub fn frame_bytes(index: usize) -> Vec<u8> {
    frame_of(index as f32)
}

#[cfg(target_os = "linux")]
/// Un extremo de socket como `Source` (sin proceso detrás).
pub struct Sock(pub UnixStream);

#[cfg(target_os = "linux")]
impl Read for Sock {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}

#[cfg(target_os = "linux")]
impl AsFd for Sock {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

#[cfg(target_os = "linux")]
impl Source for Sock {
    fn wait_readable(&mut self, timeout: Duration) -> io::Result<bool> {
        poll_fd(&self.0, timeout)
    }
}

#[cfg(target_os = "linux")]
/// Fuente cuyo `poll` dice «hay datos» (el otro extremo está cerrado) pero `read` falla con `kind`.
/// Apunta en `dropped` cuando el hilo la suelta.
pub struct FailingRead {
    sock: UnixStream,
    kind: io::ErrorKind,
    msg: &'static str,
    dropped: Arc<AtomicBool>,
}

#[cfg(target_os = "linux")]
impl Read for FailingRead {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        Err(io::Error::new(self.kind, self.msg))
    }
}

#[cfg(target_os = "linux")]
impl AsFd for FailingRead {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.sock.as_fd()
    }
}

#[cfg(target_os = "linux")]
impl Source for FailingRead {
    fn wait_readable(&mut self, timeout: Duration) -> io::Result<bool> {
        poll_fd(&self.sock, timeout)
    }
}

#[cfg(target_os = "linux")]
impl Drop for FailingRead {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::SeqCst);
    }
}

#[cfg(target_os = "linux")]
pub fn failing_read(kind: io::ErrorKind, msg: &'static str) -> (Box<dyn Source>, Arc<AtomicBool>) {
    let (sock, peer) = UnixStream::pair().expect("par de sockets");
    drop(peer);
    let dropped = Arc::new(AtomicBool::new(false));
    let src = FailingRead {
        sock,
        kind,
        msg,
        dropped: dropped.clone(),
    };
    (Box::new(src), dropped)
}

/// Lanzador que entrega `sources` en orden y luego falla; cuenta las llamadas.
pub fn launcher_of(sources: Vec<io::Result<Box<dyn Source>>>) -> (Launcher, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut queue: std::collections::VecDeque<_> = sources.into();
    let c = calls.clone();
    let l: Launcher = Box::new(move || {
        c.fetch_add(1, Ordering::SeqCst);
        queue
            .pop_front()
            .unwrap_or_else(|| Err(io::Error::other("sin más fuentes")))
    });
    (l, calls)
}

/// Plazos largos: el vigilante no interviene.
pub fn quiet() -> AudioConfig {
    AudioConfig {
        poll: ms(5),
        watchdog: WatchdogTiming {
            silence: Duration::from_secs(60),
            second: Duration::from_secs(60),
            then: Duration::from_secs(60),
            recovery: Duration::from_secs(60),
        },
        ..AudioConfig::default()
    }
}

/// Plazos cortos para el vigilante.
pub fn fast() -> AudioConfig {
    AudioConfig {
        poll: ms(5),
        watchdog: WatchdogTiming {
            silence: ms(150),
            second: ms(150),
            then: ms(300),
            recovery: ms(100),
        },
        ..AudioConfig::default()
    }
}

// ====================================================================================
// W-02b: fuentes sin descriptor de archivo (`Source` sin `AsFd`; la espera es de cada fuente)
// ====================================================================================

/// Fuente sin descriptor: las tramas llegan por un canal. `wait_readable` espera con `recv_timeout`
/// y `read` entrega lo que haya o `WouldBlock`; al soltar el emisor da EOF. Ni `AsFd` ni sockets.
pub struct ChanSource {
    rx: std::sync::mpsc::Receiver<Vec<u8>>,
    pending: Vec<u8>,
}

/// Una `ChanSource` y el emisor con el que la prueba le manda bytes.
pub fn chan_source() -> (ChanSource, std::sync::mpsc::Sender<Vec<u8>>) {
    let (tx, rx) = std::sync::mpsc::channel();
    (
        ChanSource {
            rx,
            pending: Vec::new(),
        },
        tx,
    )
}

impl Read for ChanSource {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pending.is_empty() {
            match self.rx.try_recv() {
                Ok(bytes) => self.pending = bytes,
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    return Err(io::ErrorKind::WouldBlock.into());
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => return Ok(0),
            }
        }
        let n = buf.len().min(self.pending.len());
        buf[..n].copy_from_slice(&self.pending[..n]);
        self.pending.drain(..n);
        Ok(n)
    }
}

impl Source for ChanSource {
    fn wait_readable(&mut self, timeout: Duration) -> io::Result<bool> {
        if !self.pending.is_empty() {
            return Ok(true);
        }
        match self.rx.recv_timeout(timeout) {
            Ok(bytes) => {
                self.pending = bytes;
                Ok(true)
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Ok(false),
            // El emisor cerrado es el EOF: `read` dará 0.
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Ok(true),
        }
    }
}

/// Lo que vio una [`IdleSource`]: se queda en la prueba cuando la fuente se mueve al hilo.
#[derive(Clone, Default)]
pub struct IdleStats {
    pub waits: Arc<AtomicUsize>,
    pub reads: Arc<AtomicUsize>,
    /// El plazo que recibió cada `wait_readable`, en orden.
    pub timeouts: Arc<Mutex<Vec<Duration>>>,
}

impl IdleStats {
    pub fn waits(&self) -> usize {
        self.waits.load(Ordering::SeqCst)
    }

    pub fn reads(&self) -> usize {
        self.reads.load(Ordering::SeqCst)
    }

    pub fn timeouts(&self) -> Vec<Duration> {
        self.timeouts.lock().expect("mutex").clone()
    }
}

/// `ChanSource` cuyas primeras esperas fallan con los `kind` dados (uno por llamada); después se
/// porta como ella. Para los brazos de error de `wait_readable`: `Interrupted` y «otro error».
pub struct FlakyWait {
    inner: ChanSource,
    errors: VecDeque<io::ErrorKind>,
}

pub fn flaky_wait(errors: &[io::ErrorKind]) -> (FlakyWait, std::sync::mpsc::Sender<Vec<u8>>) {
    let (inner, tx) = chan_source();
    (
        FlakyWait {
            inner,
            errors: errors.iter().copied().collect(),
        },
        tx,
    )
}

impl Read for FlakyWait {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.inner.read(buf)
    }
}

impl Source for FlakyWait {
    fn wait_readable(&mut self, timeout: Duration) -> io::Result<bool> {
        match self.errors.pop_front() {
            Some(kind) => Err(kind.into()),
            None => self.inner.wait_readable(timeout),
        }
    }
}

/// Fuente muda y abierta que cuenta sus llamadas. Su `wait_readable` respeta el plazo (duerme
/// `timeout` y dice «sin datos»), como lo haría un `poll`: si el bucle gira sin esperar, se nota.
/// Duerme por su cuenta: por eso la prueba anti giro vigila el bucle y no `poll_fd` (esa tiene las
/// suyas en `record.rs`).
pub struct IdleSource(IdleStats);

pub fn idle_source() -> (IdleSource, IdleStats) {
    let stats = IdleStats::default();
    (IdleSource(stats.clone()), stats)
}

impl Read for IdleSource {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        self.0.reads.fetch_add(1, Ordering::SeqCst);
        Err(io::ErrorKind::WouldBlock.into())
    }
}

impl Source for IdleSource {
    fn wait_readable(&mut self, timeout: Duration) -> io::Result<bool> {
        self.0.waits.fetch_add(1, Ordering::SeqCst);
        self.0.timeouts.lock().expect("mutex").push(timeout);
        std::thread::sleep(timeout);
        Ok(false)
    }
}

/// Máximo de vueltas que puede dar un bucle sano en `window` esperando `poll` en cada una: lo
/// esperado (`window / poll`) con margen ×3 y 3 más para el arranque. Un bucle que gira sin
/// esperar da miles.
pub fn max_turns(window: Duration, poll: Duration) -> usize {
    (window.as_millis() / poll.as_millis()) as usize * 3 + 3
}
