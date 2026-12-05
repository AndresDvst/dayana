#![cfg(windows)]
#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

//! W-09b paso 1 (RF-02.1, CC-03.3, ADR-69): la parte portable de `dayana::voice` también tiene que
//! compilar en Windows. Estas pruebas fijan el contrato mínimo que el paso GREEN debe exponer:
//!
//! - `dayana::voice::capture::Source`: fuente de bytes del hilo de captura, sin descriptor de archivo.
//!   Un doble que solo implementa `Read + Send + wait_readable` alimenta a `FrameReader`.
//! - `dayana::voice::capture::{FrameReader, Next}`: lectores de tramas f32 LE, portables.
//! - `dayana::voice::stt::fallback::Fallback`: remoto con respaldo local (RF-02.1a). Si el remoto
//!   falla, responde el local; si acierta, el local no se llama.
//! - `dayana::voice::capture::Source` se implementa para la fuente WASAPI
//!   (`dayana_voice::audio::capture::WasapiSource`) en el crate `dayana`, que ve a los dos.
//!
//! Ninguna prueba toca red ni dispositivos de audio reales: los transcriptores son dobles.

mod common;

use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::fake_voice::{
    FakeSpeaker, FakeTranscriber as ScriptedTranscriber, FakeVad, FakeWakeDetector, SpeakerCall,
    chan_source, quiet,
};
use dayana::daemon::{TurnSlot, VoiceLink, VoiceState};
use dayana::policy::approval::{Approvals, Decision, describe};
use dayana::policy::risk::{Reason, Risk};
use dayana::providers::ProviderError;
use dayana::tools::{Action, CommandLine};
use dayana::voice::capture::{
    self, AudioEvent, FRAME_BYTES, FrameReader, Launcher, Next, Pieces, Source,
};
use dayana::voice::stt::fallback::Fallback;
use dayana::voice::stt::{Heard, SttError, Transcriber};
use dayana::voice::voice_loop::LockState;
use dayana::voice::{Controller, VoiceError};
use dayana_voice::segment::{Ring, Segmenter};
use dayana_voice::wake::{Refractory, WakeDetector};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

/// Varias muestras por trama (`FRAME_BYTES` bytes a 4 por muestra f32 LE).
const FRAME_SAMPLES: usize = FRAME_BYTES / 4;

/// Doble de [`Source`] sin descriptor de archivo: sirve un flujo fijo de bytes ya en memoria.
///
/// Cumple el contrato del trait: `wait_readable` da `Ok(true)` cuando quedan bytes (el siguiente
/// `read` avanza sin bloquear) y `Ok(false)` cuando el flujo se agotó (ya no hay nada que leer).
struct FakeSource {
    data: Vec<u8>,
    pos: usize,
}

impl FakeSource {
    fn new(data: Vec<u8>) -> FakeSource {
        FakeSource { data, pos: 0 }
    }
}

impl io::Read for FakeSource {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let rest = &self.data[self.pos..];
        let n = out.len().min(rest.len());
        out[..n].copy_from_slice(&rest[..n]);
        self.pos += n;
        Ok(n)
    }
}

impl Source for FakeSource {
    fn wait_readable(&mut self, _timeout: Duration) -> io::Result<bool> {
        // Hay bytes o ya acabó: en ambos casos el siguiente `read` avanza; nunca gira.
        Ok(self.pos < self.data.len())
    }
}

/// Una trama completa de `FRAME_SAMPLES` muestras con el mismo valor.
fn frame_of(v: f32) -> Vec<f32> {
    vec![v; FRAME_SAMPLES]
}

fn bytes(samples: impl IntoIterator<Item = f32>) -> Vec<u8> {
    samples.into_iter().flat_map(f32::to_le_bytes).collect()
}

/// 1. Un [`Source`] sin descriptor de archivo alimenta a `FrameReader`, que lee una trama completa.
#[test]
fn frame_reader_lee_una_trama_de_una_fuente_sin_descriptor() {
    let src = FakeSource::new(bytes(frame_of(0.25)));
    let mut reader = FrameReader::new(src);
    match reader.next_frame().expect("lectura de la fuente") {
        Next::Frame(frame) => {
            assert_eq!(frame.len(), FRAME_SAMPLES);
            assert_eq!(frame, frame_of(0.25));
            assert_eq!(FRAME_BYTES, FRAME_SAMPLES * 4);
        }
        other => panic!("debía dar una trama completa, dio {other:?}"),
    }
}

/// Una trama transcrita por un doble; `text` es lo que devuelve `transcribe`.
struct FakeTranscriber {
    name: &'static str,
    result: Result<Heard, SttError>,
    calls: usize,
}

impl FakeTranscriber {
    fn ok(name: &'static str, text: &str) -> FakeTranscriber {
        FakeTranscriber {
            name,
            result: Ok(Heard {
                text: text.into(),
                no_speech: None,
            }),
            calls: 0,
        }
    }

    fn failing(name: &'static str, e: SttError) -> FakeTranscriber {
        FakeTranscriber {
            name,
            result: Err(e),
            calls: 0,
        }
    }
}

impl Transcriber for FakeTranscriber {
    fn transcribe<'a>(
        &'a mut self,
        _audio: &'a [f32],
        _cancel: &'a CancellationToken,
    ) -> Pin<Box<dyn std::future::Future<Output = Result<Heard, SttError>> + Send + 'a>> {
        self.calls += 1;
        let out = self.result.clone();
        Box::pin(async move { out })
    }

    fn name(&self) -> &'static str {
        self.name
    }
}

/// 2a. Si el remoto falla, responde el local.
#[tokio::test]
async fn si_el_remoto_falla_responde_el_local() {
    let remote = FakeTranscriber::failing(
        "remoto",
        SttError::Provider(ProviderError::Transient("sin conexión".into())),
    );
    let local = FakeTranscriber::ok("local", "hola desde el local");
    let mut fb = Fallback::new(Some(Box::new(remote)), Box::new(local));

    let heard = fb
        .transcribe(&[0.0; 16], &CancellationToken::new())
        .await
        .expect("responde el local");
    assert_eq!(heard.text, "hola desde el local");
}

/// 2b. Si el remoto acierta, el local no se llama.
#[tokio::test]
async fn si_el_remoto_acierta_el_local_no_se_llama() {
    let remote = FakeTranscriber::ok("remoto", "hola desde el remoto");
    let local = FakeTranscriber::ok("local", "no debería usarse");
    let mut fb = Fallback::new(Some(Box::new(remote)), Box::new(local));

    let heard = fb
        .transcribe(&[0.0; 16], &CancellationToken::new())
        .await
        .expect("responde el remoto");
    assert_eq!(heard.text, "hola desde el remoto");
}

/// 3. La fuente WASAPI implementa `Source` (comprobación en compilación).
///
/// El `impl` vive en `dayana`, que ve tanto a `dayana-voice` como a su propio `Source`; aquí solo
/// se exige el bound.
#[test]
fn wasapi_source_implementa_source() {
    fn needs<T: Source>() {}
    needs::<dayana_voice::audio::capture::WasapiSource>();
}

// ===== W-09c T1 (#108): el hilo de audio y el controlador, en Windows =====

/// Valor de las muestras de una trama con voz para el VAD falso.
const VOICE: f32 = 1.0;

/// Piezas del hilo con dobles: el VAD dice «voz» en las tramas de [`VOICE`]. El contador es el de
/// `reset` del VAD, que delata el paso a `Listen`.
fn pieces(detector: Box<dyn WakeDetector>) -> (Pieces, Arc<AtomicUsize>) {
    let (vad, resets) = FakeVad::boxed(|f| Ok(f[0] == VOICE));
    let pieces = Pieces {
        detector,
        refractory: Refractory::new(1),
        ring: Ring::new(),
        vad,
        segmenter: Segmenter::new(),
    };
    (pieces, resets)
}

/// Espera como mucho 5 s a que `ok` sea cierto.
async fn until(what: &str, mut ok: impl FnMut() -> bool) {
    for _ in 0..1000 {
        if ok() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("no ocurrió en 5 s: {what}");
}

/// 4. `capture::spawn` corre con una fuente sin descriptor y saca el «Dayana» del detector.
#[tokio::test]
async fn el_hilo_de_audio_corre_con_una_fuente_sin_descriptor() {
    let (source, mic) = chan_source();
    let mut source = Some(source);
    let launcher: Launcher = Box::new(move || match source.take() {
        Some(s) => Ok(Box::new(s) as Box<dyn Source>),
        None => Err(io::Error::other("sin más fuentes")),
    });
    let (detector, _probe) = FakeWakeDetector::at(&[1]);
    let (tx, mut events) = mpsc::channel(8);
    let thread = capture::spawn(launcher, pieces(Box::new(detector)).0, tx, quiet()).expect("hilo");
    for _ in 0..2 {
        mic.send(bytes(frame_of(0.0))).expect("fuente viva");
    }
    let event = tokio::time::timeout(Duration::from_secs(5), events.recv())
        .await
        .expect("evento a tiempo");
    assert_eq!(
        event,
        Some(AudioEvent::Wake {
            at: 2 * FRAME_SAMPLES as u64
        })
    );
    assert!(thread.stop().is_ok(), "el hilo devuelve las piezas");
    assert!(mic.send(Vec::new()).is_err(), "la fuente quedó suelta");
}

type MicTx = std::sync::mpsc::Sender<Vec<u8>>;

/// El controlador de verdad con dobles; la prueba mueve el bloqueo y escribe en el micrófono.
struct Rig {
    lock: watch::Sender<LockState>,
    link: Arc<VoiceLink>,
    approvals: Arc<Approvals>,
    /// El emisor de cada fuente abierta, en orden: enviar falla si el hilo ya la soltó.
    mics: Arc<Mutex<Vec<MicTx>>>,
    speaker: Arc<Mutex<Vec<SpeakerCall>>>,
    vad_resets: Arc<AtomicUsize>,
    shutdown: CancellationToken,
    controller: JoinHandle<Result<(), VoiceError>>,
}

impl Rig {
    /// `wakes`: las tramas (desde 0) en las que el detector oye «Dayana».
    fn start(local: ScriptedTranscriber, approvals: Arc<Approvals>, wakes: &[usize]) -> Rig {
        let mics: Arc<Mutex<Vec<MicTx>>> = Arc::default();
        let opened = mics.clone();
        let (detector, _probe) = FakeWakeDetector::at(wakes);
        let (pieces, vad_resets) = pieces(Box::new(detector));
        let (speaker, speak_events, calls) = FakeSpeaker::new();
        let (lock, lock_rx) = watch::channel(LockState::Unlocked);
        let link = VoiceLink::new();
        let shutdown = CancellationToken::new();
        let controller = Controller {
            launcher: Box::new(move || {
                let opened = opened.clone();
                Box::new(move || {
                    let (source, tx) = chan_source();
                    opened.lock().expect("mutex").push(tx);
                    Ok(Box::new(source) as Box<dyn Source>)
                })
            }),
            pieces,
            audio: quiet(),
            stt: Fallback::new(None, Box::new(local)),
            speaker: Box::new(speaker),
            speak_events,
            link: link.clone(),
            approvals: approvals.clone(),
            queue: mpsc::channel(1).0,
            slot: Arc::new(TurnSlot::default()),
            shutdown: shutdown.clone(),
            lock: lock_rx,
            announce: mpsc::channel(1).1,
            meet: watch::channel(false).1,
            media: None,
            mood: mpsc::channel(1).0,
        };
        Rig {
            lock,
            link,
            approvals,
            mics,
            speaker: calls,
            vad_resets,
            shutdown,
            controller: tokio::spawn(controller.run()),
        }
    }

    fn opened(&self) -> usize {
        self.mics.lock().expect("mutex").len()
    }

    /// Una trama a la fuente número `i`; `false` si el hilo ya la soltó.
    fn send(&self, i: usize, value: f32) -> bool {
        self.mics.lock().expect("mutex")[i]
            .send(bytes(frame_of(value)))
            .is_ok()
    }

    fn spoken(&self) -> usize {
        let calls = self.speaker.lock().expect("mutex");
        calls
            .iter()
            .filter(|c| matches!(c, SpeakerCall::Speak(_)))
            .count()
    }

    async fn stop(self) {
        self.shutdown.cancel();
        tokio::time::timeout(Duration::from_secs(5), self.controller)
            .await
            .expect("el controlador para")
            .expect("sin pánico")
            .expect("sin error");
    }
}

/// 5. Con la sesión bloqueada el micrófono se suelta; al desbloquear se abre otra fuente (D-6).
#[tokio::test]
async fn al_bloquear_suelta_la_fuente_y_al_desbloquear_la_reabre() {
    let rig = Rig::start(ScriptedTranscriber::new(vec![]), Approvals::new(), &[]);
    until("micrófono abierto", || rig.opened() == 1).await;

    rig.lock.send(LockState::Locked).expect("controlador vivo");
    until("fuente suelta", || !rig.send(0, 0.0)).await;
    until("pausa", || {
        *rig.link.state().borrow() == VoiceState::PausedLocked
    })
    .await;
    assert_eq!(rig.opened(), 1, "bloqueada no se abre nada");

    rig.lock
        .send(LockState::Unlocked)
        .expect("controlador vivo");
    until("micrófono reabierto", || rig.opened() == 2).await;
    until("reposo", || *rig.link.state().borrow() == VoiceState::Idle).await;
    rig.stop().await;
}

/// Una aprobación pendiente, la pregunta dicha, y se contesta «sí» con `no_speech`.
async fn answer_yes(no_speech: Option<f32>) -> (Rig, JoinHandle<Decision>) {
    let approvals = Approvals::new();
    let action = Action::Command(CommandLine {
        command: "true".into(),
        why: String::new(),
    });
    let text = describe(&action, &Risk::Confirm(Reason::UnverifiedCommand), "").expect("cabe");
    let decision = tokio::spawn({
        let approvals = approvals.clone();
        async move { approvals.request(text, &CancellationToken::new()).await }
    });
    until("aprobación pendiente", || {
        approvals.watch().borrow().is_some()
    })
    .await;
    let local = ScriptedTranscriber::new(vec![Ok(Heard {
        text: "sí".into(),
        no_speech,
    })]);
    let spy = local.spy();
    // Con la aprobación pendiente en reposo, «Dayana» (la primera trama) trae la pregunta.
    let rig = Rig::start(local, approvals, &[0]);
    until("micrófono abierto", || rig.opened() == 1).await;
    assert!(rig.send(0, 0.0), "fuente viva");
    until("pregunta dicha y a escuchar", || {
        rig.spoken() == 1 && rig.vad_resets.load(Ordering::SeqCst) > 0
    })
    .await;
    // La guarda de eco ignora lo que se oye justo al acabar la pregunta.
    tokio::time::sleep(Duration::from_millis(450)).await;
    for (value, frames) in [(0.0, 12), (VOICE, 20), (0.0, 26)] {
        for _ in 0..frames {
            assert!(rig.send(0, value), "fuente viva");
        }
    }
    until("transcrito", || spy.calls() == 1).await;
    (rig, decision)
}

/// 6. RF-05.4: un «sí» sin dato de `no_speech` (whisper-cli) cuenta como no oído y NO aprueba.
#[tokio::test]
async fn un_si_sin_no_speech_no_aprueba() {
    let (rig, decision) = answer_yes(None).await;
    until("vuelve a preguntar", || rig.spoken() == 2).await;
    assert!(rig.approvals.watch().borrow().is_some(), "sigue pendiente");
    assert!(!decision.is_finished());
    rig.stop().await;
}

/// 7. Control de la 6: con el dato, ese mismo «sí» aprueba.
#[tokio::test]
async fn un_si_con_no_speech_bajo_aprueba() {
    let (rig, decision) = answer_yes(Some(0.1)).await;
    let decided = tokio::time::timeout(Duration::from_secs(5), decision)
        .await
        .expect("decisión a tiempo")
        .expect("sin pánico");
    assert!(matches!(decided, Decision::Approved(_)), "{decided:?}");
    rig.stop().await;
}
