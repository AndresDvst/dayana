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
}

impl FakeTranscriber {
    pub fn new(replies: Vec<Result<Heard, SttError>>) -> FakeTranscriber {
        FakeTranscriber {
            queue: replies.into(),
            calls: Arc::new(AtomicUsize::new(0)),
            delay: None,
            delays: VecDeque::new(),
        }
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
    fn transcribe<'a>(
        &'a mut self,
        _audio: &'a [f32],
        cancel: &'a CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<Heard, SttError>> + Send + 'a>> {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::SeqCst);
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

use dayana::voice::tts::{SpeakEvent, Speaker, TtsError};
use tokio::sync::mpsc;

/// Lo que se le pidió al hablante falso, en orden.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpeakerCall {
    Speak(Vec<String>),
    Beep,
    Stop,
    Release,
}

/// Hablante falso: anota las llamadas y, en `speak`, emite un `SentenceStarted(i)` por frase y un `Done`.
pub struct FakeSpeaker {
    calls: Arc<Mutex<Vec<SpeakerCall>>>,
    events: mpsc::Sender<SpeakEvent>,
}

impl FakeSpeaker {
    pub fn new() -> (
        FakeSpeaker,
        mpsc::Receiver<SpeakEvent>,
        Arc<Mutex<Vec<SpeakerCall>>>,
    ) {
        let (events, rx) = mpsc::channel(64);
        let calls = Arc::new(Mutex::new(Vec::new()));
        let speaker = FakeSpeaker {
            calls: calls.clone(),
            events,
        };
        (speaker, rx, calls)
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

    fn beep(&mut self) -> Pin<Box<dyn Future<Output = Result<(), TtsError>> + Send + '_>> {
        Box::pin(async move {
            self.note(SpeakerCall::Beep);
            Ok(())
        })
    }

    fn stop(&mut self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(async move { self.note(SpeakerCall::Stop) })
    }

    fn release(&mut self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(async move { self.note(SpeakerCall::Release) })
    }
}
