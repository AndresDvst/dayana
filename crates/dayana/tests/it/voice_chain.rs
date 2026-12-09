#![cfg(target_os = "linux")]
#![allow(clippy::expect_used)]
// en pruebas, un fallo de preparación debe abortar con mensaje

//! M5 (PT M1 de la G2 de cierre de F3): la cadena real detector DTW -> Silero VAD -> segmentador,
//! con audio sintético en tramas de 512 a 16 kHz. Cada pieza tiene sus pruebas, pero nunca corrían
//! juntas. Necesita ONNX Runtime y el modelo de Silero, así que va con `#[ignore]`:
//! `DAYANA_SILERO_MODEL=<ruta> cargo test -p dayana --test it -- voice_chain:: --include-ignored`
//! (por defecto, `~/.local/share/dayana/models/silero_vad.onnx`).
//!
//! Silero no toma por voz el audio sintético, así que la apertura y el cierre de una frase solo se
//! prueban con voz humana: `DAYANA_TEST_WAV=<wav 16 kHz mono 16 bits>` (la misma variable que
//! `dayana-voice/src/vad/mod.rs`). Sin ella esa prueba no corre.

use std::f64::consts::PI;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use dayana_voice::segment::{MIN_PHRASE_FRAMES, Ring, SILENCE_FRAMES, SegEvent, Segmenter};
use dayana_voice::vad::{SpeechDetector, Vad};
use dayana_voice::wake::{DtwDetector, FRAME_SAMPLES, SAMPLE_RATE, WakeDetector};

fn samples(secs: f64) -> usize {
    (secs * f64::from(SAMPLE_RATE)) as usize
}

/// Barrido de tonos de 300 a 3000 Hz: la «palabra» sintética (la misma que usa `wake.rs`).
fn word() -> Vec<f32> {
    (0..samples(1.0))
        .map(|i| {
            let t = i as f64 / f64::from(SAMPLE_RATE);
            let phase = 2.0 * PI * (300.0 * t + 2700.0 * t * t / 2.0);
            0.5 * phase.sin() as f32
        })
        .collect()
}

/// «Voz» sintética: tren de armónicos de 120 Hz con envolvente de vocal (formantes ~700 y ~1200 Hz)
/// y modulación silábica de 4 Hz. Silero puede o no tomarla por voz.
fn voice(secs: f64) -> Vec<f32> {
    (0..samples(secs))
        .map(|i| {
            let t = i as f64 / f64::from(SAMPLE_RATE);
            let mut s = 0.0;
            for k in 1..=30 {
                let f = 120.0 * f64::from(k);
                let env = (-((f - 700.0) / 250.0).powi(2)).exp()
                    + 0.6 * (-((f - 1200.0) / 300.0).powi(2)).exp();
                s += env * (2.0 * PI * f * t).sin() / f64::from(k).sqrt();
            }
            let syl = 0.6 + 0.4 * (2.0 * PI * 4.0 * t).sin();
            (0.25 * syl * s) as f32
        })
        .collect()
}

fn silence(secs: f64) -> Vec<f32> {
    vec![0.0; samples(secs)]
}

/// WAV PCM16 mono 16 kHz, en memoria (sin `hound`, que no es dependencia de este crate).
fn wav(data: &[f32]) -> Vec<u8> {
    let bytes = u32::try_from(data.len() * 2).expect("tamaño");
    let mut w = Vec::new();
    w.extend(b"RIFF");
    w.extend((36 + bytes).to_le_bytes());
    w.extend(b"WAVEfmt ");
    w.extend(16u32.to_le_bytes());
    w.extend(1u16.to_le_bytes()); // PCM
    w.extend(1u16.to_le_bytes()); // mono
    w.extend(SAMPLE_RATE.to_le_bytes());
    w.extend((SAMPLE_RATE * 2).to_le_bytes());
    w.extend(2u16.to_le_bytes());
    w.extend(16u16.to_le_bytes());
    w.extend(b"data");
    w.extend(bytes.to_le_bytes());
    for s in data {
        w.extend(((s * 32767.0) as i16).to_le_bytes());
    }
    w
}

/// Muestras de un WAV PCM16 mono 16 kHz (recorre los bloques hasta `data`).
fn read_wav(path: &str) -> Vec<f32> {
    let b = std::fs::read(path).expect("leer DAYANA_TEST_WAV");
    assert!(
        b.len() > 44 && &b[..4] == b"RIFF" && &b[8..12] == b"WAVE",
        "no es un WAV"
    );
    let mut i = 12;
    while i + 8 <= b.len() {
        let size = u32::from_le_bytes([b[i + 4], b[i + 5], b[i + 6], b[i + 7]]) as usize;
        if &b[i..i + 4] == b"data" {
            let end = (i + 8 + size).min(b.len());
            return b[i + 8..end]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| f32::from(i16::from_le_bytes([c[0], c[1]])) / 32768.0)
                .collect();
        }
        i += 8 + size + (size & 1);
    }
    panic!("el WAV no tiene bloque data");
}

fn model_path() -> PathBuf {
    std::env::var_os("DAYANA_SILERO_MODEL").map_or_else(
        || {
            let home = std::env::var_os("HOME").expect("HOME");
            PathBuf::from(home).join(".local/share/dayana/models/silero_vad.onnx")
        },
        PathBuf::from,
    )
}

/// Detector real cargado de una referencia sintética (0,4 s de silencio, la palabra, 0,4 s).
fn wake_detector(dir: &tempfile::TempDir) -> DtwDetector {
    let reference = [silence(0.4), word(), silence(0.4)].concat();
    let path = dir.path().join("dayana.wav");
    std::fs::File::create(&path)
        .and_then(|mut f| f.write_all(&wav(&reference)))
        .expect("escribir la referencia");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).expect("permisos");
    DtwDetector::load(dir.path(), 0.7).expect("cargar el detector")
}

/// Lo que se vio al pasar un flujo por la cadena.
#[derive(Default)]
struct Run {
    wake_frame: Option<usize>,
    voiced: usize,
    events: Vec<SegEvent>,
}

/// La cadena como la monta el hilo de audio: en reposo solo el detector (el VAD y el segmentador no
/// ven nada); al detectar, el segmentador parte del anillo y cada trama pasa por Silero.
fn run(det: &mut DtwDetector, vad: &mut Vad, seg: &mut Segmenter, signal: &[f32]) -> Run {
    let mut out = Run::default();
    let mut ring = Ring::new();
    for (i, chunk) in signal.chunks(FRAME_SAMPLES).enumerate() {
        let mut frame = chunk.to_vec();
        frame.resize(FRAME_SAMPLES, 0.0); // contrato: siempre 512 muestras
        if out.wake_frame.is_none() {
            if det.feed(&frame) {
                out.wake_frame = Some(i);
                seg.begin(&ring);
                vad.reset();
            }
            ring.push(&frame);
            continue;
        }
        let is_voice = vad.is_speech(&frame).expect("Silero acepta tramas de 512");
        out.voiced += usize::from(is_voice);
        out.events.extend(seg.push(&frame, is_voice));
    }
    out
}

fn load_vad() -> Vad {
    let model = model_path();
    Vad::load(&model).unwrap_or_else(|e| {
        panic!(
            "cargar Silero (ONNX Runtime y modelo {}): {e:?}",
            model.display()
        )
    })
}

#[test]
#[ignore = "necesita ONNX Runtime y el modelo de Silero"]
fn the_real_chain_runs_clean_and_emits_no_false_phrase() {
    let dir = tempfile::tempdir().expect("carpeta");
    let mut vad = load_vad();

    // 1. Sin la palabra: voz sintética y chirrido al revés, nada más. Ni activación ni eventos
    // (RF-02.1c): el segmentador sigue inerte aunque haya «voz».
    let reversed: Vec<f32> = word().into_iter().rev().collect();
    let no_word = [
        silence(0.5),
        voice(2.0),
        silence(0.5),
        reversed,
        voice(1.0),
        silence(1.0),
    ]
    .concat();
    let mut det = wake_detector(&dir);
    let mut seg = Segmenter::new();
    let r = run(&mut det, &mut vad, &mut seg, &no_word);
    assert_eq!(r.wake_frame, None, "sin «Dayana» no hay activación");
    assert!(
        r.events.is_empty(),
        "sin la palabra no sale ninguna frase: {:?}",
        r.events
    );

    // 2. Con la palabra: el detector dispara y la cadena corre sin errores. Si Silero no ve voz en
    // ninguna trama (lo normal con audio sintético), no puede haber ningún evento.
    let with_word = [silence(1.0), word(), silence(0.3), voice(2.0), silence(1.5)].concat();
    let mut det = wake_detector(&dir);
    let mut seg = Segmenter::new();
    let r = run(&mut det, &mut vad, &mut seg, &with_word);
    assert!(
        r.wake_frame.is_some(),
        "la palabra sintética debe activar el detector"
    );
    if r.voiced == 0 {
        assert!(
            r.events.is_empty(),
            "sin voz no hay eventos: {:?}",
            r.events
        );
    }
    println!(
        "AVISO: apertura y cierre de frase no probados aquí (tramas con voz: {}); usa DAYANA_TEST_WAV \
         con la otra prueba",
        r.voiced
    );
}

#[test]
#[ignore = "necesita ONNX Runtime, el modelo de Silero y DAYANA_TEST_WAV"]
fn the_real_chain_with_real_voice_opens_and_closes_a_phrase() {
    let wav_path = std::env::var("DAYANA_TEST_WAV")
        .expect("falta DAYANA_TEST_WAV: WAV PCM16 mono 16 kHz con alguien hablando");
    let human = read_wav(&wav_path);
    let dir = tempfile::tempdir().expect("carpeta");
    let mut vad = load_vad();

    // La palabra sintética (la referencia), un poco de silencio, la voz humana y silencio de cierre.
    let signal = [silence(1.0), word(), silence(0.3), human, silence(1.5)].concat();
    let mut det = wake_detector(&dir);
    let mut seg = Segmenter::new();
    let r = run(&mut det, &mut vad, &mut seg, &signal);
    println!("tramas con voz: {}; eventos: {:?}", r.voiced, r.events);

    let wake = r
        .wake_frame
        .expect("la palabra sintética debe activar el detector");
    assert!(
        r.voiced > 0,
        "Silero debía ver voz en el WAV: {:?}",
        r.events
    );
    assert_eq!(
        r.events.first(),
        Some(&SegEvent::SpeechStart),
        "{:?}",
        r.events
    );
    let Some(SegEvent::Phrase(audio)) = r.events.last() else {
        panic!("la frase debía cerrarse: {:?}", r.events);
    };
    assert_eq!(audio.len() % FRAME_SAMPLES, 0);
    assert!(audio.len() >= MIN_PHRASE_FRAMES.max(SILENCE_FRAMES) * FRAME_SAMPLES);
    // RF-02.1c: la frase no contiene audio anterior a «detección − 10 tramas» (el anillo).
    let after_wake = signal.len().div_ceil(FRAME_SAMPLES) - wake;
    assert!(
        audio.len() <= (after_wake + 10) * FRAME_SAMPLES,
        "la frase incluye audio anterior a la detección"
    );
}
