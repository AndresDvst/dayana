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

use crate::common;

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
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
use dayana::voice::start::{self, DETECTOR, HELPER, MODELS, WAKE_DIR, check_pieces, detector};
use dayana::voice::stt::fallback::Fallback;
use dayana::voice::stt::{Heard, SttError, Transcriber};
use dayana::voice::voice_loop::LockState;
use dayana::voice::{Controller, VoiceError};
use dayana_common::config::{Config, VoiceConfig};
use dayana_common::paths::Paths;
use dayana_common::secrets::Secrets;
use dayana_voice::segment::{Ring, Segmenter};
use dayana_voice::wake::{Refractory, WakeDetector};
use tokio::sync::{Semaphore, mpsc, watch};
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
        Rig::start_in(LockState::Unlocked, local, approvals, wakes)
    }

    fn start_in(
        first: LockState,
        local: ScriptedTranscriber,
        approvals: Arc<Approvals>,
        wakes: &[usize],
    ) -> Rig {
        let mics: Arc<Mutex<Vec<MicTx>>> = Arc::default();
        let opened = mics.clone();
        let (detector, _probe) = FakeWakeDetector::at(wakes);
        let (pieces, vad_resets) = pieces(Box::new(detector));
        let (speaker, speak_events, calls) = FakeSpeaker::new();
        let (lock, lock_rx) = watch::channel(first);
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

/// 5b. W-09c T4 (RF-05): arrancando ya bloqueada (lo que da `lock_watch` si WTS no sabe el estado),
/// el micrófono se cierra enseguida, nada se escucha ni se dice, y sigue así aunque el vigilante muera.
#[tokio::test]
async fn si_arranca_bloqueada_suelta_el_microfono_y_no_escucha() {
    let local = ScriptedTranscriber::new(vec![]);
    let spy = local.spy();
    let mut rig = Rig::start_in(LockState::Locked, local, Approvals::new(), &[0]);
    until("pausa", || {
        *rig.link.state().borrow() == VoiceState::PausedLocked
    })
    .await;
    // La fuente que abrió el hilo al nacer (si le dio tiempo) se suelta enseguida.
    let closed = |rig: &Rig| (0..rig.opened()).all(|i| !rig.send(i, 0.0));
    until("fuente suelta", || closed(&rig)).await;
    // El vigilante muere: se pierde el emisor.
    rig.lock = watch::channel(LockState::Locked).0;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(closed(&rig), "volvió a abrir el micrófono");
    assert!(
        rig.opened() <= 1,
        "bloqueada no se reabre: {}",
        rig.opened()
    );
    assert_eq!(*rig.link.state().borrow(), VoiceState::PausedLocked);
    assert_eq!(rig.spoken(), 0);
    assert_eq!(spy.calls(), 0, "no se transcribe nada");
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

// ===== W-09c T2 (#108): las piezas de Windows para arrancar la voz =====

/// Una instalación y unas carpetas de modelos completas, con archivos de relleno.
struct Install {
    _dir: tempfile::TempDir,
    paths: Paths,
    voice: VoiceConfig,
    exe: PathBuf,
    ort: PathBuf,
}

impl Install {
    fn complete() -> Install {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().to_path_buf();
        let paths = Paths::resolve_windows(&root, &root.join("roaming"), &root.join("local"));
        let bin = root.join("bin");
        let install = Install {
            _dir: dir,
            paths,
            voice: VoiceConfig::default(),
            exe: bin.join("dayana.exe"),
            ort: bin.join("onnxruntime.dll"),
        };
        for (_, file) in install.files() {
            fs::create_dir_all(file.parent().expect("padre")).expect("carpeta");
            fs::write(&file, b"x").expect("pieza");
        }
        install
    }

    /// (nombre en el error, archivo) de cada pieza.
    fn files(&self) -> [(&'static str, PathBuf); 8] {
        let models = &self.paths.models_dir;
        let bin = self.exe.parent().expect("carpeta");
        let voice = self.voice.piper_voice();
        [
            (HELPER, bin.join("whisper").join("whisper-cli.exe")),
            (
                "el modelo de Whisper",
                models.join(self.voice.whisper_model()),
            ),
            ("ONNX Runtime", self.ort.clone()),
            ("el modelo Silero", models.join("silero_vad.onnx")),
            (DETECTOR, models.join("wake").join("relleno.bin")),
            ("piper", bin.join("piper").join("piper.exe")),
            ("la voz de piper", models.join(format!("{voice}.onnx"))),
            ("la voz de piper", models.join(format!("{voice}.onnx.json"))),
        ]
    }

    fn check(&self) -> Result<(), VoiceError> {
        check_pieces(&self.paths, &self.voice, &self.exe, &self.ort)
    }

    fn wake(&self) -> PathBuf {
        self.paths.models_dir.join("wake")
    }
}

#[test]
fn con_todas_las_piezas_la_voz_puede_arrancar() {
    let i = Install::complete();
    let checked = i.check();
    assert!(checked.is_ok(), "{checked:?}");
}

#[test]
fn cada_pieza_que_falta_para_la_voz_y_se_nombra() {
    for n in 0..8 {
        let i = Install::complete();
        let (name, file) = i.files()[n].clone();
        fs::remove_file(&file).expect("quitar la pieza");
        let err = i.check().expect_err(name);
        if name == "la voz de piper" {
            assert!(
                matches!(&err, VoiceError::PiperVoice(v) if v == i.voice.piper_voice()),
                "{err:?}"
            );
        } else {
            assert!(
                matches!(err, VoiceError::Missing(m) if m == name),
                "{err:?}"
            );
        }
    }
}

/// Una referencia que el detector acepta: un barrido de 0,6 s entre silencios.
fn reference_wav() -> Vec<u8> {
    let rate = 16_000_f64;
    let tone: Vec<f32> = (0..(0.6 * rate) as usize)
        .map(|n| {
            let t = n as f64 / rate;
            let phase = 2.0 * std::f64::consts::PI * (300.0 * t + (3000.0 - 300.0) * t * t / 1.2);
            0.5 * phase.sin() as f32
        })
        .collect();
    let silence = vec![0.0_f32; (0.2 * rate) as usize];
    let samples = [silence.as_slice(), tone.as_slice(), silence.as_slice()].concat();
    dayana_voice::wav::wav_bytes(&samples, 16_000).expect("cabe")
}

#[test]
fn el_detector_carga_la_referencia_del_usuario() {
    let i = Install::complete();
    fs::remove_file(i.wake().join("relleno.bin")).expect("quitar el relleno");
    fs::write(i.wake().join("dayana.wav"), reference_wav()).expect("referencia");
    let loaded = detector(&i.paths, &i.voice);
    assert!(loaded.is_ok(), "{:?}", loaded.err());
}

#[test]
fn sin_carpeta_wake_falta_el_detector_y_con_una_referencia_mala_falla() {
    let i = Install::complete();
    fs::write(i.wake().join("mala.wav"), b"no es un wav").expect("referencia");
    let err = detector(&i.paths, &i.voice).err().expect("mala");
    assert!(matches!(err, VoiceError::Detector(_)), "{err:?}");
    fs::remove_dir_all(i.wake()).expect("quitar la carpeta");
    let err = detector(&i.paths, &i.voice).err().expect("falta");
    assert!(matches!(err, VoiceError::Missing(DETECTOR)), "{err:?}");
}

fn voice_config(voice: &str) -> VoiceConfig {
    Config::parse(&format!(
        "[[providers]]\nkind = \"groq\"\nmodel = \"m\"\n\n[voice]\n{voice}\n"
    ))
    .expect("configuración válida")
    .voice()
    .clone()
}

fn stt_of(i: &Install, voice: &VoiceConfig) -> Result<Fallback, VoiceError> {
    start::stt(
        &i.paths,
        voice,
        &Secrets::default(),
        &i.exe,
        Arc::new(Semaphore::new(1)),
    )
}

#[test]
fn el_stt_sin_remoto_o_sin_clave_queda_en_el_whisper_local() {
    let i = Install::complete();
    for voice in ["", "stt = \"groq\""] {
        let stt = stt_of(&i, &voice_config(voice)).expect("monta el local");
        assert!(!stt.has_remote(), "{voice}");
    }
}

#[test]
fn un_modelo_de_whisper_sin_hash_fijado_no_arranca_la_voz() {
    let i = Install::complete();
    let err = stt_of(&i, &voice_config("whisper_model = \"otro.bin\""))
        .err()
        .expect("sin hash");
    assert!(matches!(err, VoiceError::Unpinned(_)), "{err:?}");
    assert_eq!(
        err.to_string(),
        "la voz no arrancó: el archivo «otro.bin» no está en la lista de confianza"
    );
}

#[test]
fn piper_se_monta_con_la_voz_fijada_y_no_con_otra() {
    let i = Install::complete();
    assert!(start::speaker(&i.paths, &i.voice, &i.exe).is_ok());
    let err = start::speaker(&i.paths, &voice_config("piper_voice = \"nadie\""), &i.exe)
        .err()
        .expect("sin hash");
    assert!(matches!(err, VoiceError::Unpinned(_)), "{err:?}");
    assert!(err.to_string().contains("«nadie.onnx»"), "{err}");
}

/// D-95 y #112 en el arranque: una carpeta que otros pueden escribir para la voz y dice cuál.
#[test]
#[ignore = "PC real: Wine 10 no guarda las DACL y no tiene `icacls`; solo sobre temporales propios"]
fn una_carpeta_que_otros_pueden_escribir_no_arranca_la_voz() {
    type DirOf = fn(&Install) -> PathBuf;
    let cases: [(DirOf, &str); 4] = [
        (|i| i.exe.with_file_name("whisper"), HELPER),
        (|i| i.exe.with_file_name("piper"), "piper"),
        (|i| i.paths.models_dir.clone(), MODELS),
        (Install::wake, WAKE_DIR),
    ];
    for (dir, name) in cases {
        let i = Install::complete();
        i.check().expect("control: antes de abrir el permiso pasa");
        grant_users(&dir(&i));
        let err = if name == WAKE_DIR {
            detector(&i.paths, &i.voice).err().expect(name)
        } else {
            i.check().expect_err(name)
        };
        assert!(
            matches!(err, VoiceError::Missing(m) if m == name),
            "{name}: {err:?}"
        );
    }
}

/// Da a Users control total de la carpeta y sus subcarpetas, no de sus archivos.
#[allow(clippy::disallowed_methods)] // sin `reaper`; solo toca el temporal de la propia prueba
fn grant_users(dir: &Path) {
    let status = std::process::Command::new("icacls")
        .arg(dir)
        .args(["/grant", "*S-1-5-32-545:(CI)F"])
        .status()
        .expect("icacls");
    assert!(status.success(), "icacls falló");
}

/// El micrófono real, varias veces en el mismo hilo y en hilos nuevos (lección de W-12b).
#[test]
#[ignore = "PC real: abre el micrófono"]
fn el_lanzador_abre_el_microfono_una_y_otra_vez() {
    fn open_and_wait() {
        let mut factory = start::launcher();
        let mut launcher = factory();
        for _ in 0..3 {
            let mut source = launcher().expect("abre el micrófono");
            assert!(
                source
                    .wait_readable(Duration::from_secs(2))
                    .expect("espera"),
                "sin audio en 2 s"
            );
        }
    }
    open_and_wait();
    for _ in 0..2 {
        std::thread::spawn(open_and_wait)
            .join()
            .expect("hilo nuevo");
    }
}

/// ONNX Runtime junto al ejecutable de la prueba (`target\...\deps\onnxruntime.dll`, 1.21.x) y
/// `DAYANA_MODELS_DIR` con `silero_vad.onnx`. El VAD perezoso carga, se suelta y vuelve a cargar.
#[test]
#[ignore = "PC real: pide onnxruntime.dll 1.21 junto a la prueba y DAYANA_MODELS_DIR con Silero"]
fn silero_real_carga_se_suelta_y_vuelve_a_cargar() {
    let models = PathBuf::from(std::env::var_os("DAYANA_MODELS_DIR").expect("DAYANA_MODELS_DIR"));
    let (wake, _marks) = FakeWakeDetector::at(&[]);
    let mut pieces = start::pieces(&models, Box::new(wake));
    for _ in 0..3 {
        let voice = pieces.vad.is_speech(&[0.0; FRAME_SAMPLES]).expect("Silero");
        assert!(!voice, "el silencio no es voz");
        pieces.vad.release();
    }
}
