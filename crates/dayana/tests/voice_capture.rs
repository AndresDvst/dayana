#![cfg(target_os = "linux")]
#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

//! F3-U02: hilo de audio con detector y modos, y `pw-record` (un hijo inocuo hace de él). Sin
//! micrófono, sin PipeWire y sin red (RF-03.1, RF-02.1c, ADR-24, R-30, R-34). La prueba real
//! (`pw-record` de verdad) es `#[ignore]` y espera a la sesión de PC (C8).

mod common;

use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use common::fake_voice::{
    FakeVad, FakeWakeDetector, Probe, Sock, failing_read, fast, frame_bytes, launcher_of, quiet,
};
use common::proc::exists;
use dayana::voice::capture::{
    AudioConfig, AudioEvent, AudioThread, EVENT_CHANNEL, Launcher, Mode, Pieces, RecordCommand,
    Source, VAD_FAIL_FRAMES, WatchdogTiming, pw_record_system, spawn, spawn_recorder,
};
use dayana_voice::segment::{Ring, Segmenter};
use dayana_voice::vad::{SpeechDetector, VadError};
use dayana_voice::wake::{FRAME_SAMPLES, REFRACTORY_SAMPLES, Refractory};
use tokio::sync::mpsc::{Receiver, channel as events_channel, error::TryRecvError};
use tracing_subscriber::fmt::MakeWriter;

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

/// Sondea hasta 5 s.
fn wait(mut cond: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end {
        if cond() {
            return true;
        }
        std::thread::sleep(ms(5));
    }
    cond()
}

// ---- registro global (el `warn!` sale del hilo de audio, no del de la prueba) ----

#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl io::Write for Log {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().expect("mutex").extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl MakeWriter<'_> for Log {
    type Writer = Log;
    fn make_writer(&self) -> Log {
        self.clone()
    }
}

impl Log {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().expect("mutex")).into_owned()
    }
}

fn log() -> &'static Log {
    static LOG: OnceLock<Log> = OnceLock::new();
    LOG.get_or_init(|| {
        let log = Log::default();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(log.clone())
            .with_ansi(false)
            .with_max_level(tracing::Level::DEBUG)
            .finish();
        tracing::subscriber::set_global_default(subscriber).expect("un solo registro global");
        log
    })
}

// ---- fuentes falsas ----

/// Fuente con las tramas `range` (muestras = índice de trama), `gap` entre una y otra, y luego EOF.
/// Escribe otro hilo: 75 tramas no caben en el búfer del socket de golpe en todos los sistemas.
fn paced(range: std::ops::Range<usize>, gap: Duration) -> Box<dyn Source> {
    let (a, mut b) = UnixStream::pair().expect("par de sockets");
    std::thread::spawn(move || {
        for i in range {
            if b.write_all(&frame_bytes(i)).is_err() {
                return;
            }
            std::thread::sleep(gap);
        }
    });
    Box::new(Sock(a))
}

fn frames(range: std::ops::Range<usize>) -> Box<dyn Source> {
    paced(range, Duration::ZERO)
}

/// Fuente abierta que entrega cada tanda de tramas que se le mande. Al soltar el emisor da EOF.
fn batched() -> (Box<dyn Source>, Sender<std::ops::Range<usize>>) {
    let (a, mut b) = UnixStream::pair().expect("par de sockets");
    let (feed, batches) = channel::<std::ops::Range<usize>>();
    std::thread::spawn(move || {
        while let Ok(range) = batches.recv() {
            for i in range {
                if b.write_all(&frame_bytes(i)).is_err() {
                    return;
                }
            }
        }
    });
    (Box::new(Sock(a)), feed)
}

struct Run {
    thread: AudioThread,
    probe: Arc<Probe>,
    events: Receiver<AudioEvent>,
    /// `reset` del VAD: delata que el hilo aplicó `Listen` (o relanzó la fuente).
    vad_resets: Arc<AtomicUsize>,
    /// `release` del VAD (AR-18).
    vad_releases: Arc<AtomicUsize>,
}

type VadBox = Box<dyn SpeechDetector>;

/// Envuelve el VAD de la prueba para contar sus `reset` y sus `release`.
struct Counted(VadBox, Arc<AtomicUsize>, Arc<AtomicUsize>);

impl SpeechDetector for Counted {
    fn is_speech(&mut self, frame: &[f32]) -> Result<bool, VadError> {
        self.0.is_speech(frame)
    }

    fn reset(&mut self) {
        self.1.fetch_add(1, Ordering::SeqCst);
        self.0.reset();
    }

    fn release(&mut self) {
        self.2.fetch_add(1, Ordering::SeqCst);
        self.0.release();
    }
}

/// Pasa a `Listen` y espera a que el hilo lo aplique (lo delata el `reset` del VAD en `switch`).
fn to_listen(run: &Run) {
    let before = run.vad_resets.load(Ordering::SeqCst);
    run.thread.set_mode(Mode::Listen).expect("hilo vivo");
    assert!(
        wait(|| run.vad_resets.load(Ordering::SeqCst) > before),
        "el hilo no pasó a Listen"
    );
}

/// VAD de las pruebas que no hablan de voz: nunca oye nada.
fn no_vad() -> VadBox {
    FakeVad::boxed(|_| Ok(false)).0
}

fn pieces(hits: &[usize], window: u64) -> (Pieces, Arc<Probe>) {
    pieces_vad(hits, window, no_vad())
}

fn pieces_vad(hits: &[usize], window: u64, vad: VadBox) -> (Pieces, Arc<Probe>) {
    let (det, probe) = FakeWakeDetector::at(hits);
    let p = Pieces {
        detector: Box::new(det),
        refractory: Refractory::new(window),
        ring: Ring::new(),
        vad,
        segmenter: Segmenter::new(),
    };
    (p, probe)
}

fn start(
    launcher: Launcher,
    hits: &[usize],
    window: u64,
    capacity: usize,
    cfg: AudioConfig,
) -> Run {
    let (p, probe) = pieces(hits, window);
    start_with(launcher, p, probe, capacity, cfg)
}

fn start_with(
    launcher: Launcher,
    mut p: Pieces,
    probe: Arc<Probe>,
    capacity: usize,
    cfg: AudioConfig,
) -> Run {
    log();
    let vad_resets = Arc::new(AtomicUsize::new(0));
    let vad_releases = Arc::new(AtomicUsize::new(0));
    p.vad = Box::new(Counted(p.vad, vad_resets.clone(), vad_releases.clone()));
    let (tx, events) = events_channel(capacity);
    let thread = spawn(launcher, p, tx, cfg).expect("lanzar el hilo");
    Run {
        thread,
        probe,
        events,
        vad_resets,
        vad_releases,
    }
}

fn drain(rx: &mut Receiver<AudioEvent>) -> Vec<AudioEvent> {
    let mut v = Vec::new();
    while let Ok(e) = rx.try_recv() {
        v.push(e);
    }
    v
}

/// Espera a tener `n` eventos (hasta 5 s) y los devuelve.
fn collect(rx: &mut Receiver<AudioEvent>, n: usize) -> Vec<AudioEvent> {
    let mut v = Vec::new();
    wait(|| {
        v.extend(drain(rx));
        v.len() >= n
    });
    v
}

fn wake_at(frames: u64) -> AudioEvent {
    AudioEvent::Wake {
        at: frames * FRAME_SAMPLES as u64,
    }
}

// ====================================================================================
// F3-U03: VAD y segmentador en el hilo (RF-02.1c, RF-02.2, ADR-24)
// ====================================================================================

/// VAD falso: la trama `i` (su primera muestra es `i`) es voz si `voiced(i)`. Cuenta las llamadas.
fn vad_by_index(voiced: impl Fn(usize) -> bool + Send + 'static) -> (VadBox, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let c = calls.clone();
    let (vad, _) = FakeVad::boxed(move |f| {
        c.fetch_add(1, Ordering::SeqCst);
        Ok(voiced(f[0] as usize))
    });
    (vad, calls)
}

/// Audio plano de las tramas `a..=b` tal como las manda la fuente falsa.
fn flat(a: usize, b: usize) -> Vec<f32> {
    (a..=b)
        .flat_map(|i| vec![i as f32; FRAME_SAMPLES])
        .collect()
}

/// Solo los eventos de voz, sin `Wake`, `Deaf` ni `Recovered`.
fn speech(events: Vec<AudioEvent>) -> Vec<AudioEvent> {
    events
        .into_iter()
        .filter(|e| {
            matches!(
                e,
                AudioEvent::SpeechStart
                    | AudioEvent::Phrase(_)
                    | AudioEvent::SpeechDiscarded
                    | AudioEvent::VadFailed
            )
        })
        .collect()
}

/// Hilo con un `batched()`, el modo ya cambiado a `mode` y el VAD dado.
fn started_in(mode: Mode, hits: &[usize], vad: VadBox) -> (Run, Sender<std::ops::Range<usize>>) {
    started_cap(mode, hits, vad, 64)
}

fn started_cap(
    mode: Mode,
    hits: &[usize],
    vad: VadBox,
    capacity: usize,
) -> (Run, Sender<std::ops::Range<usize>>) {
    let (src, feed) = batched();
    let (l, _) = launcher_of(vec![Ok(src)]);
    let (p, probe) = pieces_vad(hits, REFRACTORY_SAMPLES, vad);
    let run = start_with(l, p, probe, capacity, quiet());
    // El hilo arranca en `DetectorOnly`; a `Listen` se pasa antes de que lleguen las tramas.
    if mode == Mode::Listen {
        to_listen(&run);
    }
    (run, feed)
}

#[test]
fn en_detector_only_un_vad_que_siempre_dice_voz_no_se_llama_ni_da_eventos() {
    let (vad, calls) = vad_by_index(|_| true);
    let (mut run, feed) = started_in(Mode::DetectorOnly, &[], vad);
    feed.send(0..80).expect("tanda");
    assert!(wait(|| run.probe.fed() == 80));
    run.thread.stop().expect("sin pánico");
    assert_eq!(calls.load(Ordering::SeqCst), 0, "el VAD ni se llama");
    assert_eq!(drain(&mut run.events), vec![], "ni SpeechStart ni Phrase");
}

#[test]
fn en_listen_salen_speechstart_y_la_frase_con_el_audio_correcto() {
    // Voz en 12..=30 (19 tramas), silencio después: cierra en la 55 (25 de silencio).
    let (vad, calls) = vad_by_index(|i| (12..=30).contains(&i));
    let (mut run, feed) = started_in(Mode::Listen, &[], vad);
    feed.send(0..56).expect("tanda");
    let got = collect(&mut run.events, 2);
    // Diez tramas antes de la primera con voz (2..=11), la voz y el silencio que cierra.
    assert_eq!(
        got,
        vec![AudioEvent::SpeechStart, AudioEvent::Phrase(flat(2, 55))]
    );
    assert!(
        wait(|| run.probe.fed() == 56),
        "el detector ve todas las tramas"
    );
    run.thread.stop().expect("sin pánico");
    assert_eq!(
        calls.load(Ordering::SeqCst),
        56,
        "una llamada al VAD por trama"
    );
    assert_eq!(drain(&mut run.events), vec![], "ni un evento más");
}

#[test]
fn speechstart_sale_en_cuanto_hay_voz_sin_esperar_al_cierre() {
    let (vad, _) = vad_by_index(|i| i >= 5);
    let (mut run, feed) = started_in(Mode::Listen, &[], vad);
    feed.send(0..20).expect("tanda");
    assert_eq!(collect(&mut run.events, 1), vec![AudioEvent::SpeechStart]);
    run.thread.stop().expect("sin pánico");
    assert_eq!(
        speech(drain(&mut run.events)),
        vec![],
        "la frase sigue abierta"
    );
}

#[test]
fn una_frase_de_menos_de_0_4_s_no_sale_y_su_inicio_se_cierra_con_speech_discarded() {
    let (vad, _) = vad_by_index(|i| (3..15).contains(&i)); // 12 tramas
    let (mut run, feed) = started_in(Mode::Listen, &[], vad);
    feed.send(0..60).expect("tanda");
    assert!(wait(|| run.probe.fed() == 60));
    run.thread.stop().expect("sin pánico");
    assert_eq!(
        speech(drain(&mut run.events)),
        vec![AudioEvent::SpeechStart, AudioEvent::SpeechDiscarded]
    );
    // M8: frontera, la corta más larga (12 tramas) sigue siendo «corta». Única con 0,4 s.
    assert!(
        discard_line(&format!("demasiado corta ({:.1} s)", secs(12))),
        "{}",
        log().text()
    );
}

#[test]
fn una_frase_de_mas_de_902_tramas_da_un_solo_inicio_su_descarte_y_ninguna_frase() {
    let (vad, _) = vad_by_index(|i| i < 1_000);
    let (mut run, feed) = started_in(Mode::Listen, &[], vad);
    feed.send(0..1_030).expect("tanda");
    assert!(wait(|| run.probe.fed() == 1_030));
    run.thread.stop().expect("sin pánico");
    assert_eq!(
        speech(drain(&mut run.events)),
        vec![AudioEvent::SpeechStart, AudioEvent::SpeechDiscarded]
    );
    // M8: toda larga se descarta en la trama 903 (28,9 s), así que la duración no la distingue:
    // esta es la única prueba del binario que pasa del máximo.
    assert!(
        discard_line(&format!("demasiado larga ({:.1} s)", secs(903))),
        "{}",
        log().text()
    );
}

/// M8 (a): una frase descartada deja la línea `INFO` `voz: frase descartada: <motivo> (<n.n> s)`,
/// con lo que duró la voz (sin el silencio de cierre). El registro es global: cada prueba usa una
/// duración que ninguna otra del binario produce y exige la línea entera.
fn discard_line(tail: &str) -> bool {
    let line = format!("voz: frase descartada: {tail}");
    wait(|| {
        log()
            .text()
            .lines()
            .any(|l| l.contains(" INFO ") && l.ends_with(&line))
    })
}

/// Segundos de `n` tramas, como los calcula el hilo.
fn secs(n: usize) -> f64 {
    (n * FRAME_SAMPLES) as f64 / 16_000.0
}

#[test]
fn una_frase_demasiado_corta_deja_una_linea_info_con_motivo_y_duracion() {
    let (vad, _) = vad_by_index(|i| (3..10).contains(&i)); // 7 tramas: 0,2 s, solo esta prueba
    let (run, feed) = started_in(Mode::Listen, &[], vad);
    feed.send(0..60).expect("tanda");
    assert!(wait(|| run.probe.fed() == 60));
    run.thread.stop().expect("sin pánico");
    assert!(
        discard_line(&format!("demasiado corta ({:.1} s)", secs(7))),
        "{}",
        log().text()
    );
}

#[test]
fn una_frase_cerrada_sobre_una_trama_sin_veredicto_registra_que_el_vad_fallo() {
    // Voz 12..=40 (29 tramas, 0,9 s); la 65 cierra la frase (25 de silencio) pero el VAD falla en ella.
    let (vad, _) = FakeVad::boxed(|f| {
        let i = f[0] as usize;
        if i == 65 {
            return Err(VadError::Inference("fallo-H-cierre".into()));
        }
        Ok((12..=40).contains(&i))
    });
    let (mut run, feed) = started_in(Mode::Listen, &[], vad);
    feed.send(0..66).expect("tanda");
    assert!(wait(|| run.probe.fed() == 66));
    run.thread.stop().expect("sin pánico");
    assert_eq!(
        speech(drain(&mut run.events)),
        vec![AudioEvent::SpeechStart, AudioEvent::SpeechDiscarded]
    );
    assert!(
        discard_line(&format!("el VAD falló ({:.1} s)", secs(29))),
        "{}",
        log().text()
    );
}

#[test]
fn el_debug_de_un_evento_no_muestra_el_audio() {
    let shown = format!("{:?}", AudioEvent::Phrase(vec![0.123_456; 3]));
    assert_eq!(shown, "Phrase(3 muestras)");
    assert_eq!(
        format!("{:?}", AudioEvent::Wake { at: 7 }),
        "Wake { at: 7 }"
    );
}

#[test]
fn tras_un_wake_la_frase_parte_del_anillo_sin_inventar_audio() {
    // Detección en la trama 5 (el anillo guarda 0..=5: solo 6, no 10). Voz desde la 6.
    let (vad, _) = vad_by_index(|i| (6..=24).contains(&i));
    let (mut run, feed) = started_in(Mode::DetectorOnly, &[5], vad);
    feed.send(0..6).expect("tanda");
    assert_eq!(collect(&mut run.events, 1), vec![wake_at(6)]);
    // El demonio oye el Wake y pasa a escuchar la orden.
    to_listen(&run);
    feed.send(6..50).expect("tanda");
    let got = collect(&mut run.events, 2);
    // Desde la trama 0 (la más antigua del anillo), nada anterior y nada inventado.
    assert_eq!(
        got,
        vec![AudioEvent::SpeechStart, AudioEvent::Phrase(flat(0, 49))]
    );
    run.thread.stop().expect("sin pánico");
}

#[test]
fn tras_un_wake_con_el_anillo_lleno_no_sale_audio_anterior_a_10_tramas() {
    // Detección en la trama 30; el anillo guarda 21..=30. Voz desde la 31.
    let (vad, _) = vad_by_index(|i| (31..=50).contains(&i));
    let (mut run, feed) = started_in(Mode::DetectorOnly, &[30], vad);
    feed.send(0..31).expect("tanda");
    assert_eq!(collect(&mut run.events, 1), vec![wake_at(31)]);
    to_listen(&run);
    feed.send(31..76).expect("tanda");
    let got = collect(&mut run.events, 2);
    assert_eq!(
        got,
        vec![AudioEvent::SpeechStart, AudioEvent::Phrase(flat(21, 75))]
    );
    run.thread.stop().expect("sin pánico");
}

#[test]
fn volver_a_detector_only_tira_la_frase_en_curso() {
    let (vad, calls) = vad_by_index(|i| i < 20);
    let (mut run, feed) = started_in(Mode::Listen, &[], vad);
    feed.send(0..20).expect("tanda");
    assert_eq!(collect(&mut run.events, 1), vec![AudioEvent::SpeechStart]);
    run.thread.set_mode(Mode::DetectorOnly).expect("hilo vivo");
    // Cada vuelta del hilo lee como mucho una trama y mira el modo antes: de dos tramas mandadas
    // tras `set_mode`, la segunda ya se ve en `DetectorOnly`.
    feed.send(20..22).expect("tanda");
    assert!(wait(|| run.probe.fed() == 22));
    let seen = calls.load(Ordering::SeqCst);
    feed.send(22..80).expect("tanda");
    assert!(wait(|| run.probe.fed() == 80));
    run.thread.stop().expect("sin pánico");
    assert_eq!(
        calls.load(Ordering::SeqCst),
        seen,
        "en DetectorOnly no se llama al VAD"
    );
    assert_eq!(
        speech(drain(&mut run.events)),
        vec![],
        "la frase abierta no se cierra"
    );
}

#[test]
fn si_el_vad_falla_siempre_no_sale_audio_y_se_avisa_una_sola_vez() {
    let (vad, _) = FakeVad::boxed(|_| Err(VadError::Inference("fallo-E-siempre".into())));
    let (mut run, feed) = started_in(Mode::Listen, &[], vad);
    feed.send(0..80).expect("tanda");
    assert!(wait(|| run.probe.fed() == 80));
    run.thread.stop().expect("sin pánico");
    assert_eq!(
        drain(&mut run.events),
        vec![AudioEvent::VadFailed],
        "falla cerrado: ni SpeechStart ni Phrase; un VadFailed por racha"
    );
    let text = log().text();
    // El registro es global y otras pruebas de fallo del VAD escriben a la vez: se cuentan solo las
    // líneas de este hilo, marcadas con su motivo.
    let own = |what: &str| {
        text.lines()
            .filter(|l| l.contains(what) && l.contains("fallo-E-siempre"))
            .count()
    };
    // El aviso de la racha sale al pararse el hilo, con las 80 tramas perdidas.
    assert_eq!(own("el VAD falló en 80 tramas en 1 racha(s)"), 1, "{text}");
    assert_eq!(own("WARN"), 1, "{text}");
    assert_eq!(own("ERROR"), 1, "{text}");
    assert_eq!(own("31 tramas seguidas fallando"), 1, "{text}");
}

#[test]
fn una_racha_avisa_al_cerrarse_y_las_de_los_30_s_siguientes_se_suman_al_terminar() {
    // Fallan la 20, la 40 y la 45: tres rachas. Avisa la 1.ª; las otras dos caen en el plazo de
    // 30 s y salen juntas al parar el hilo.
    let (vad, _) = FakeVad::boxed(|f| match f[0] as usize {
        20 | 40 | 45 => Err(VadError::Inference("fallo-racha-e2".into())),
        _ => Ok(false),
    });
    let (run, feed) = started_in(Mode::Listen, &[], vad);
    feed.send(0..60).expect("tanda");
    assert!(wait(|| run.probe.fed() == 60));
    run.thread.stop().expect("sin pánico");
    let text = log().text();
    let warns: Vec<&str> = text
        .lines()
        .filter(|l| l.contains("WARN") && l.contains("fallo-racha-e2"))
        .collect();
    assert_eq!(warns.len(), 2, "{warns:#?}");
    assert!(warns[0].contains("en 1 tramas en 1 racha(s)"), "{warns:#?}");
    assert!(warns[1].contains("en 2 tramas en 2 racha(s)"), "{warns:#?}");
    assert!(
        !text
            .lines()
            .any(|l| l.contains("ERROR") && l.contains("fallo-racha-e2"))
    );
}

#[test]
fn con_31_fallos_seguidos_sale_vad_failed_una_vez_y_la_frase_en_curso_no_sale() {
    // Voz 0..=19 y desde la 20 el VAD falla siempre: la frase no sale (ni truncada) y VadFailed
    // sale una sola vez, en la 31.ª trama fallida.
    let (vad, _) = FakeVad::boxed(|f| {
        let i = f[0] as usize;
        if i < 20 {
            Ok(true)
        } else {
            Err(VadError::Inference("fallo-racha-31".into()))
        }
    });
    let (mut run, feed) = started_in(Mode::Listen, &[], vad);
    feed.send(0..20 + VAD_FAIL_FRAMES as usize - 1)
        .expect("tanda");
    assert!(wait(|| run.probe.fed() == 50));
    std::thread::sleep(ms(30));
    assert_eq!(
        speech(drain(&mut run.events)),
        vec![AudioEvent::SpeechStart, AudioEvent::SpeechDiscarded],
        "con 30 fallos aún no hay VadFailed"
    );
    feed.send(50..120).expect("tanda");
    assert!(wait(|| run.probe.fed() == 120));
    assert!(!run.thread.is_finished(), "el hilo sigue vivo");
    run.thread.stop().expect("sin pánico");
    assert_eq!(speech(drain(&mut run.events)), vec![AudioEvent::VadFailed]);
    let text = log().text();
    let errors = text
        .lines()
        .filter(|l| l.contains("ERROR") && l.contains("fallo-racha-31"))
        .count();
    assert_eq!(errors, 1, "{text}");
}

#[test]
fn con_fallos_alternos_sale_como_mucho_un_aviso_y_el_siguiente_lleva_el_total() {
    // Falla una trama sí y otra no: 20 rachas de una trama en ~0 s.
    let (vad, _) = FakeVad::boxed(|f| {
        if (f[0] as usize).is_multiple_of(2) {
            Err(VadError::Inference("fallo-alterno-h4".into()))
        } else {
            Ok(false)
        }
    });
    let (run, feed) = started_in(Mode::Listen, &[], vad);
    feed.send(0..40).expect("tanda");
    assert!(wait(|| run.probe.fed() == 40));
    let warns = || {
        log()
            .text()
            .lines()
            .filter(|l| l.contains("WARN") && l.contains("fallo-alterno-h4"))
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    // La 1.ª racha se cerró en la trama 1; las 19 siguientes caen en su plazo de 30 s.
    let running = warns();
    assert_eq!(running.len(), 1, "{running:#?}");
    assert!(
        running[0].contains("en 1 tramas en 1 racha(s)"),
        "{running:#?}"
    );
    run.thread.stop().expect("sin pánico");
    let all = warns();
    assert_eq!(all.len(), 2, "{all:#?}");
    assert!(all[1].contains("en 19 tramas en 19 racha(s)"), "{all:#?}");
}

#[test]
fn tras_vad_failed_la_racha_que_se_cierra_espera_su_plazo_y_sale_al_terminar() {
    // 40 fallos (VadFailed en el 31.º) y luego bien: la racha se cierra en la 40 sin `warn!`, porque
    // el `error!` acaba de avisar; sale al parar el hilo.
    let (vad, _) = FakeVad::boxed(|f| {
        if (f[0] as usize) < 40 {
            Err(VadError::Inference("fallo-plazo-p4".into()))
        } else {
            Ok(false)
        }
    });
    let (mut run, feed) = started_in(Mode::Listen, &[], vad);
    feed.send(0..50).expect("tanda");
    // Con la 50.ª en el detector, la 40.ª ya pasó por el VAD.
    assert!(wait(|| run.probe.fed() == 50));
    let warns = || {
        log()
            .text()
            .lines()
            .filter(|l| l.contains("WARN") && l.contains("fallo-plazo-p4"))
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    assert_eq!(warns(), Vec::<String>::new());
    run.thread.stop().expect("sin pánico");
    let all = warns();
    assert_eq!(all.len(), 1, "{all:#?}");
    assert!(all[0].contains("en 40 tramas en 1 racha(s)"), "{all:#?}");
    assert_eq!(speech(drain(&mut run.events)), vec![AudioEvent::VadFailed]);
}

#[test]
fn cambiar_de_modo_cierra_la_racha_de_fallos_del_vad() {
    // 20 fallos, `DetectorOnly`, `Listen` y otros 20: dos rachas de < 31, ningún VadFailed.
    let calls = Arc::new(AtomicUsize::new(0));
    let c = calls.clone();
    let (vad, _) = FakeVad::boxed(move |_| {
        c.fetch_add(1, Ordering::SeqCst);
        Err(VadError::Inference("fallo-modo-m2".into()))
    });
    let (mut run, feed) = started_in(Mode::Listen, &[], vad);
    feed.send(0..20).expect("tanda");
    assert!(wait(|| calls.load(Ordering::SeqCst) == 20));
    run.thread.set_mode(Mode::DetectorOnly).expect("hilo vivo");
    // De estas, solo la 1.ª puede pasar aún por el VAD (racha de 21 como mucho).
    feed.send(20..24).expect("tanda");
    assert!(wait(|| run.probe.fed() == 24));
    to_listen(&run);
    let before = calls.load(Ordering::SeqCst);
    feed.send(24..44).expect("tanda");
    assert!(wait(|| calls.load(Ordering::SeqCst) == before + 20));
    assert!(wait(|| run.probe.fed() == 44));
    run.thread.stop().expect("sin pánico");
    assert_eq!(speech(drain(&mut run.events)), vec![]);
}

#[test]
fn una_frase_que_no_cabe_en_el_canal_deja_su_propio_error_y_el_hilo_sigue() {
    // Capacidad 1: el SpeechStart la llena y la frase no entra.
    let (vad, _) = vad_by_index(|i| (12..=30).contains(&i) || i >= 70);
    let (mut run, feed) = started_cap(Mode::Listen, &[], vad, 1);
    feed.send(0..56).expect("tanda");
    assert!(wait(|| run.probe.fed() == 56));
    assert!(wait(|| log().text().contains("se perdió una frase")));
    assert!(!run.thread.is_finished(), "el hilo sigue vivo");
    assert_eq!(drain(&mut run.events), vec![AudioEvent::SpeechStart]);
    // Vaciado el canal, sigue oyendo: la voz siguiente da su SpeechStart.
    feed.send(56..80).expect("tanda");
    assert_eq!(collect(&mut run.events, 1), vec![AudioEvent::SpeechStart]);
    let text = log().text();
    assert!(
        text.lines()
            .any(|l| l.contains("ERROR") && l.contains("se perdió una frase")),
        "{text}"
    );
    run.thread.stop().expect("sin pánico");
}

#[test]
fn el_vad_se_reinicia_al_pasar_a_listen_y_al_relanzar_la_fuente() {
    let (vad, resets) = FakeVad::boxed(|_| Ok(false));
    // La 2.ª fuente no se agota durante la prueba: cada cambio de modo se ve en tramas nuevas.
    let (l, calls) = launcher_of(vec![Ok(frames(0..5)), Ok(paced(5..5_000, ms(5)))]);
    let (p, probe) = pieces_vad(&[], REFRACTORY_SAMPLES, vad);
    let run = start_with(l, p, probe, 64, fast());
    run.thread.set_mode(Mode::Listen).expect("hilo vivo");
    assert!(wait(|| run.probe.fed() > 10), "no llegó la 2.ª fuente");
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(
        resets.load(Ordering::SeqCst),
        2,
        "uno al pasar a Listen y otro al relanzar"
    );
    run.thread.set_mode(Mode::DetectorOnly).expect("hilo vivo");
    // Una trama por vuelta y el modo se mira antes: con 3 tramas más, el hilo ya vio `DetectorOnly`
    // y no puede fundirlo con el `Listen` siguiente.
    let before = run.probe.fed();
    assert!(wait(|| run.probe.fed() > before + 3));
    run.thread.set_mode(Mode::Listen).expect("hilo vivo");
    assert!(
        wait(|| resets.load(Ordering::SeqCst) == 3),
        "otro al volver a Listen"
    );
    run.thread.stop().expect("sin pánico");
}

#[test]
fn las_piezas_devueltas_no_guardan_la_frase_en_curso() {
    let (vad, _) = vad_by_index(|_| true);
    let (mut run, feed) = started_in(Mode::Listen, &[], vad);
    feed.send(0..20).expect("tanda");
    assert_eq!(collect(&mut run.events, 1), vec![AudioEvent::SpeechStart]);
    let mut pieces = run.thread.stop().expect("sin pánico");
    assert!(
        format!("{:?}", pieces.segmenter).contains("Inert"),
        "{:?}",
        pieces.segmenter
    );
    // Con la frase dentro, 25 tramas de silencio la cerrarían.
    let silence = vec![0.0f32; FRAME_SAMPLES];
    for _ in 0..30 {
        assert_eq!(pieces.segmenter.push(&silence, false), None);
    }
}

#[test]
fn una_trama_con_fallo_del_vad_cuenta_como_silencio() {
    // Voz 12..=30; la 20 falla: no cierra la frase (1 trama de silencio) y sale entera.
    let calls = Arc::new(AtomicUsize::new(0));
    let c = calls.clone();
    let (vad, _) = FakeVad::boxed(move |f| {
        c.fetch_add(1, Ordering::SeqCst);
        let i = f[0] as usize;
        if i == 20 {
            return Err(VadError::Inference("fallo-F-suelto".into()));
        }
        Ok((12..=30).contains(&i))
    });
    let (mut run, feed) = started_in(Mode::Listen, &[], vad);
    feed.send(0..56).expect("tanda");
    let got = collect(&mut run.events, 2);
    assert_eq!(
        got,
        vec![AudioEvent::SpeechStart, AudioEvent::Phrase(flat(2, 55))]
    );
    run.thread.stop().expect("sin pánico");
    assert_eq!(log().text().matches("fallo-F-suelto").count(), 1);
}

#[test]
fn un_vad_que_falla_en_la_primera_trama_de_voz_no_da_inicio_en_esa_trama() {
    // La trama 12 es la primera con voz pero el VAD falla: cuenta como silencio y la voz empieza en la 13.
    let (vad, _) = FakeVad::boxed(|f| {
        let i = f[0] as usize;
        if i == 12 {
            return Err(VadError::Inference("fallo-G-inicio".into()));
        }
        Ok((12..=30).contains(&i))
    });
    let (mut run, feed) = started_in(Mode::Listen, &[], vad);
    feed.send(0..57).expect("tanda");
    let got = collect(&mut run.events, 2);
    // 10 tramas antes de la 13 (3..=12) y hasta la que cierra (la 55).
    assert_eq!(
        got,
        vec![AudioEvent::SpeechStart, AudioEvent::Phrase(flat(3, 55))]
    );
    run.thread.stop().expect("sin pánico");
}

#[test]
fn un_relanzamiento_en_listen_no_cruza_la_frase_en_curso() {
    // Primera fuente: voz y luego EOF. Segunda: otra frase entera. Ninguna muestra de la primera
    // (0..=20) puede aparecer en la frase de la segunda (100..=144).
    let (vad, _) = vad_by_index(|i| i < 21 || (100..=119).contains(&i));
    let (first, feed) = batched();
    let (l, _) = launcher_of(vec![Ok(first), Ok(frames(100..145))]);
    let (p, probe) = pieces_vad(&[], REFRACTORY_SAMPLES, vad);
    let mut run = start_with(l, p, probe, 64, fast());
    to_listen(&run);
    feed.send(0..21).expect("tanda");
    assert_eq!(collect(&mut run.events, 1), vec![AudioEvent::SpeechStart]);
    drop(feed); // EOF: el hilo relanza la captura con la segunda fuente
    let mut all = Vec::new();
    assert!(wait(|| {
        all.extend(speech(drain(&mut run.events)));
        all.iter().any(|e| matches!(e, AudioEvent::Phrase(_)))
    }));
    run.thread.stop().expect("sin pánico");
    let phrases: Vec<_> = all
        .iter()
        .filter_map(|e| match e {
            AudioEvent::Phrase(a) => Some(a.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(phrases, vec![flat(100, 144)]);
}

// ====================================================================================
// Hilo con detector falso
// ====================================================================================

#[test]
fn una_rafaga_da_un_solo_wake_con_la_marca_de_muestras_correcta() {
    // Ráfaga en las tramas 2, 3 y 4 (una palabra); otra aparte en la 70 (> 2 s después).
    let (l, _) = launcher_of(vec![Ok(frames(0..75))]);
    let mut run = start(l, &[2, 3, 4, 70], REFRACTORY_SAMPLES, 64, quiet());
    assert!(
        wait(|| run.probe.fed() == 75),
        "el detector debía ver 75 tramas"
    );
    let pieces = run.thread.stop().expect("el hilo no debe entrar en pánico");
    // Fin de la trama 2: 3 tramas alimentadas.
    assert_eq!(drain(&mut run.events), vec![wake_at(3), wake_at(71)]);
    // El anillo se alimenta con cada trama: las 10 últimas (65..75), en orden.
    let ring: Vec<f32> = pieces.ring.iter().map(|f| f[0]).collect();
    let want: Vec<f32> = (65..75).map(|i| i as f32).collect();
    assert_eq!(ring, want);
}

/// Detector que dispara en las llamadas `hits` con una puntuación fija (MA-07).
struct ScoredWake {
    hits: Vec<usize>,
    calls: usize,
    probe: Arc<Probe>,
}

impl dayana_voice::wake::WakeDetector for ScoredWake {
    fn feed(&mut self, frame: &[f32]) -> bool {
        self.probe.seen.lock().expect("mutex").push(frame[0]);
        self.calls += 1;
        self.hits.contains(&(self.calls - 1))
    }

    fn reset(&mut self) {}

    fn last_score(&self) -> Option<f32> {
        Some(0.8123)
    }
}

/// MA-07: solo la activación ACEPTADA deja una línea INFO con la puntuación; la que el refractario
/// rechaza (trama 10, dentro de 2 s) no deja otra.
#[test]
fn la_activacion_aceptada_registra_su_puntuacion_y_la_rechazada_no() {
    let (l, _) = launcher_of(vec![Ok(frames(0..20))]);
    let (mut p, probe) = pieces(&[], REFRACTORY_SAMPLES);
    p.detector = Box::new(ScoredWake {
        hits: vec![2, 10],
        calls: 0,
        probe: probe.clone(),
    });
    let mut run = start_with(l, p, probe, 64, quiet());
    assert!(
        wait(|| run.probe.fed() == 20),
        "el detector debía ver 20 tramas"
    );
    assert_eq!(drain(&mut run.events), vec![wake_at(3)]);
    run.thread.stop().expect("sin pánico");
    let lines: Vec<String> = log()
        .text()
        .lines()
        .filter(|l| l.contains("aceptada (puntuación 0."))
        .map(str::to_owned)
        .collect();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains("INFO"), "{lines:?}");
    // El registro es compartido con otras pruebas: el filtro acota a las líneas con puntuación y el
    // final exige el formato exacto (2 decimales: 0.8123 -> 0.81; `{:.3}` o `{}` darían otra cosa).
    assert!(
        lines[0].ends_with("voz: «Dayana» aceptada (puntuación 0.81)"),
        "{lines:?}"
    );
}

#[test]
fn el_detector_ve_todas_las_tramas_en_orden_tambien_en_listen() {
    let (src, feed) = batched();
    let (l, _) = launcher_of(vec![Ok(src)]);
    let run = start(l, &[], REFRACTORY_SAMPLES, 64, quiet());
    to_listen(&run);
    feed.send(0..20).expect("tanda");
    assert!(wait(|| run.probe.fed() == 20));
    let seen = run.probe.seen.lock().expect("mutex").clone();
    let want: Vec<f32> = (0..20).map(|i| i as f32).collect();
    assert_eq!(seen, want);
    run.thread.stop().expect("sin pánico");
}

#[test]
fn en_listen_tambien_sale_wake() {
    // «Dayana, para» mientras escucha una orden.
    let (src, feed) = batched();
    let (l, _) = launcher_of(vec![Ok(src)]);
    let mut run = start(l, &[3], REFRACTORY_SAMPLES, 64, quiet());
    to_listen(&run);
    feed.send(0..6).expect("tanda");
    assert_eq!(collect(&mut run.events, 1), vec![wake_at(4)]);
    run.thread.stop().expect("sin pánico");
}

#[test]
fn volver_a_detector_only_no_para_de_alimentar_al_detector() {
    let (src, feed) = batched();
    let (l, _) = launcher_of(vec![Ok(src)]);
    let run = start(l, &[], REFRACTORY_SAMPLES, 64, quiet());
    to_listen(&run);
    // Solo la 1.ª trama puede verse aún en `Listen` (una por vuelta, el modo se mira antes).
    run.thread.set_mode(Mode::DetectorOnly).expect("hilo vivo");
    feed.send(0..10).expect("tanda");
    assert!(wait(|| run.probe.fed() == 10));
    run.thread.stop().expect("sin pánico");
}

#[test]
fn stop_devuelve_las_piezas_y_el_hilo_termina_y_suelta_el_canal() {
    let (l, _) = launcher_of(vec![Ok(frames(0..12))]);
    let mut run = start(l, &[], REFRACTORY_SAMPLES, 64, quiet());
    assert!(wait(|| run.probe.fed() == 12));
    assert!(!run.thread.is_finished());
    let pieces = run.thread.stop().expect("el hilo devuelve las piezas");
    assert_eq!(pieces.ring.len(), 10);
    // El hilo terminó: su `Sender` cayó y el canal queda cerrado.
    assert_eq!(
        run.events.try_recv().unwrap_err(),
        TryRecvError::Disconnected
    );
}

#[test]
fn stop_con_la_fuente_muda_termina_pronto() {
    // Sin tramas, `poll` no despierta por datos: el hilo debe mirar el canal de modos cada `poll`.
    let (src, _feed) = batched();
    let (l, _) = launcher_of(vec![Ok(src)]);
    let run = start(l, &[], REFRACTORY_SAMPLES, 64, quiet());
    std::thread::sleep(ms(30));
    let t0 = Instant::now();
    run.thread.stop().expect("sin pánico");
    assert!(
        t0.elapsed() < Duration::from_secs(2),
        "tardó {:?}",
        t0.elapsed()
    );
}

#[test]
fn las_piezas_devueltas_se_pueden_volver_a_lanzar() {
    let (l, _) = launcher_of(vec![Ok(frames(0..5))]);
    let run = start(l, &[], REFRACTORY_SAMPLES, 64, quiet());
    assert!(wait(|| run.probe.fed() == 5));
    let pieces = run.thread.stop().expect("sin pánico");
    let (l2, _) = launcher_of(vec![Ok(frames(5..8))]);
    let (tx, _rx) = events_channel(64);
    let t2 = spawn(l2, pieces, tx, quiet()).expect("relanzar con las mismas piezas");
    assert!(
        wait(|| run.probe.fed() == 8),
        "el mismo detector sigue contando"
    );
    t2.stop().expect("sin pánico");
}

#[test]
fn con_el_canal_lleno_se_descarta_se_avisa_una_vez_y_se_reavisa_tras_vaciarse() {
    // Ventana de 1 trama: cada trama detectada es una activación (20 > 8 del canal). Es la única
    // prueba que llena el canal: el texto del aviso se cuenta en el registro global.
    let hits: Vec<usize> = (0..40).collect();
    let (src, feed) = batched();
    let (l, _) = launcher_of(vec![Ok(src)]);
    let mut run = start(l, &hits, FRAME_SAMPLES as u64, EVENT_CHANNEL, quiet());
    let warnings = || log().text().matches("canal de eventos lleno").count();
    feed.send(0..20).expect("tanda");
    assert!(
        wait(|| run.probe.fed() == 20),
        "el hilo no debe bloquearse con el canal lleno"
    );
    let want: Vec<AudioEvent> = (1..=EVENT_CHANNEL as u64).map(wake_at).collect();
    assert_eq!(drain(&mut run.events), want, "caben los 8 primeros");
    assert_eq!(warnings(), 1, "un solo aviso: {}", log().text());
    // Vaciado el canal, la siguiente activación entra y la que vuelva a sobrar avisa otra vez.
    feed.send(20..40).expect("tanda");
    assert!(wait(|| run.probe.fed() == 40));
    run.thread.stop().expect("sin pánico");
    let want: Vec<AudioEvent> = (21..=20 + EVENT_CHANNEL as u64).map(wake_at).collect();
    assert_eq!(drain(&mut run.events), want);
    assert_eq!(warnings(), 2, "un aviso por llenado: {}", log().text());
}

#[test]
fn si_el_demonio_suelta_el_receptor_el_hilo_termina_con_error_y_mata_al_hijo() {
    let (l, pids) = child_launcher(harmless("/bin/sleep", &["100"]));
    let run = start(l, &[], REFRACTORY_SAMPLES, 64, quiet());
    assert!(wait(|| !pids.lock().expect("mutex").is_empty()));
    let pid = pids.lock().expect("mutex")[0];
    drop(run.events);
    assert!(wait(|| run.thread.is_finished()), "el hilo sigue vivo");
    assert!(!exists(pid), "el hijo {pid} sobrevive al hilo");
    assert!(
        log()
            .text()
            .lines()
            .any(|l| l.contains("ERROR") && l.contains("soltó el canal de eventos")),
        "{}",
        log().text()
    );
    run.thread.stop().expect("sin pánico");
}

#[test]
fn soltar_el_audio_thread_sin_stop_para_el_hilo_y_mata_al_hijo() {
    let (l, pids) = child_launcher(harmless("/bin/sleep", &["100"]));
    let run = start(l, &[], REFRACTORY_SAMPLES, 64, quiet());
    assert!(wait(|| !pids.lock().expect("mutex").is_empty()));
    let pid = pids.lock().expect("mutex")[0];
    let Run { thread, events, .. } = run;
    drop(thread);
    assert!(wait(|| !exists(pid)), "el hijo {pid} sigue en /proc");
    drop(events);
}

// ---- relanzamientos ----

#[test]
fn al_relanzar_se_resetea_el_detector_se_vacia_el_anillo_y_el_contador_sigue() {
    // 1.ª fuente: 5 tramas y EOF; el vigilante relanza y la 2.ª da otras 5. El detector acierta en
    // su 8.ª trama (índice 7), que es la 3.ª de la 2.ª fuente.
    let (l, calls) = launcher_of(vec![Ok(frames(0..5)), Ok(frames(5..10))]);
    let mut run = start(l, &[7], REFRACTORY_SAMPLES, 64, fast());
    assert!(wait(|| run.probe.fed() == 10));
    assert_eq!(
        run.probe.resets(),
        1,
        "un reset por el relanzamiento (no por el 1.º arranque)"
    );
    assert!(calls.load(Ordering::SeqCst) >= 2);
    let pieces = run.thread.stop().expect("sin pánico");
    let events: Vec<_> = drain(&mut run.events)
        .into_iter()
        .filter(|e| matches!(e, AudioEvent::Wake { .. }))
        .collect();
    assert_eq!(events, vec![wake_at(8)]);
    // Solo las tramas de la 2.ª fuente: las de antes de la caída no se mezclan.
    let ring: Vec<f32> = pieces.ring.iter().map(|f| f[0]).collect();
    assert_eq!(ring, vec![5.0, 6.0, 7.0, 8.0, 9.0]);
}

#[test]
fn si_la_fuente_falla_al_lanzarse_se_reintenta_sin_reset_en_el_primer_exito() {
    let (l, calls) = launcher_of(vec![
        Err(io::Error::other("pw-record no arranca")),
        Err(io::Error::other("sigue sin arrancar")),
        Ok(frames(0..6)),
    ]);
    let run = start(l, &[], REFRACTORY_SAMPLES, 64, fast());
    assert!(wait(|| run.probe.fed() == 6));
    assert!(calls.load(Ordering::SeqCst) >= 3);
    assert_eq!(
        run.probe.resets(),
        0,
        "el primer éxito es un flujo nuevo de todos modos"
    );
    run.thread.stop().expect("sin pánico");
}

#[test]
fn una_fuente_lenta_pero_viva_no_se_relanza() {
    // Una trama cada 50 ms durante ~600 ms, con 150 ms de silencio como límite.
    let (src, feed) = batched();
    let (l, calls) = launcher_of(vec![Ok(src)]);
    let run = start(l, &[], REFRACTORY_SAMPLES, 64, fast());
    for i in 0..12 {
        feed.send(i..i + 1).expect("tanda");
        std::thread::sleep(ms(50));
    }
    assert!(wait(|| run.probe.fed() == 12));
    assert_eq!(calls.load(Ordering::SeqCst), 1, "no debía relanzar");
    run.thread.stop().expect("sin pánico");
}

#[test]
fn un_error_de_lectura_mata_la_fuente_sin_esperar_al_vigilante() {
    for kind in [io::ErrorKind::ConnectionReset, io::ErrorKind::BrokenPipe] {
        let (src, dropped) = failing_read(kind, "lectura rota");
        let (l, calls) = launcher_of(vec![Ok(src)]);
        let run = start(l, &[], REFRACTORY_SAMPLES, 64, quiet());
        assert!(
            wait(|| dropped.load(Ordering::SeqCst)),
            "{kind:?}: la fuente debía soltarse"
        );
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "{kind:?}: aún sin relanzar"
        );
        run.thread.stop().expect("sin pánico");
    }
}

#[test]
fn tras_un_error_de_lectura_se_relanza_y_el_error_dice_el_motivo() {
    let (src, _) = failing_read(io::ErrorKind::ConnectionReset, "reinicio-unico-r8");
    let (l, _) = launcher_of(vec![Ok(src), Ok(frames(0..3))]);
    let run = start(l, &[], REFRACTORY_SAMPLES, 64, fast());
    assert!(wait(|| run.probe.fed() == 3), "no se relanzó");
    run.thread.stop().expect("sin pánico");
    let text = log().text();
    assert!(
        text.lines().any(|l| l.contains("ERROR")
            && l.contains("relanzamiento 1;")
            && l.contains("error al leer de pw-record: reinicio-unico-r8")),
        "{text}"
    );
}

#[test]
fn el_error_del_vigilante_sale_en_el_1_y_el_3_no_en_el_2_y_va_con_deaf() {
    let calls = Arc::new(AtomicUsize::new(0));
    let c = calls.clone();
    let l: Launcher = Box::new(move || {
        c.fetch_add(1, Ordering::SeqCst);
        Err(io::Error::other("lanzador-roto-a1"))
    });
    let mut run = start(l, &[], REFRACTORY_SAMPLES, 64, fast());
    // Arranque + 3 relanzamientos (el `error!` del 3.º se escribe antes de lanzar).
    assert!(wait(|| calls.load(Ordering::SeqCst) >= 4));
    run.thread.stop().expect("sin pánico");
    let text = log().text();
    let errors: Vec<&str> = text
        .lines()
        .filter(|l| l.contains("ERROR") && l.contains("lanzador-roto-a1"))
        .collect();
    assert_eq!(errors.len(), 2, "{errors:#?}");
    assert!(errors[0].contains("relanzamiento 1;"), "{errors:#?}");
    assert!(errors[1].contains("relanzamiento 3;"), "{errors:#?}");
    assert!(
        errors[0].contains("último motivo: no se pudo lanzar pw-record: lanzador-roto-a1"),
        "{errors:#?}"
    );
    assert_eq!(
        drain(&mut run.events),
        vec![
            AudioEvent::Deaf { restarts: 1 },
            AudioEvent::Deaf { restarts: 3 }
        ]
    );
}

/// M2 de la G2 de U11: un `Recovered` que no cabe en el canal no se pierde; entra en cuanto hay
/// sitio. Si se perdiera, la isla diría «Micrófono sin audio» con el micrófono funcionando.
#[test]
fn un_recovered_con_el_canal_lleno_llega_cuando_hay_sitio() {
    // Canal de 1: el `Deaf` lo llena y el `Recovered` (a los ~100 ms de tramas) no cabe.
    let (l, _) = launcher_of(vec![Ok(frames(0..0)), Ok(paced(0..80, ms(10)))]);
    let mut run = start(l, &[], REFRACTORY_SAMPLES, 1, fast());
    assert!(wait(|| run.probe.fed() >= 30), "no llegan tramas");
    assert_eq!(
        drain(&mut run.events),
        vec![AudioEvent::Deaf { restarts: 1 }]
    );
    // Antes de que la fuente acabe (80 tramas) y vuelva a avisar `Deaf`.
    let got = collect(&mut run.events, 1);
    run.thread.stop().expect("sin pánico");
    assert_eq!(got.first(), Some(&AudioEvent::Recovered), "{got:?}");
}

#[test]
fn tras_una_caida_avisa_deaf_y_al_volver_el_audio_recovered() {
    // 1.ª fuente: EOF sin tramas; la 2.ª manda tramas seguidas (cada 10 ms, > 100 ms de racha).
    let (l, _) = launcher_of(vec![Ok(frames(0..0)), Ok(paced(0..40, ms(10)))]);
    let mut run = start(l, &[], REFRACTORY_SAMPLES, 64, fast());
    let got = collect(&mut run.events, 2);
    run.thread.stop().expect("sin pánico");
    assert_eq!(
        got.get(..2),
        Some(&[AudioEvent::Deaf { restarts: 1 }, AudioEvent::Recovered][..]),
        "{got:?}"
    );
}

/// #147: sin permiso (0x80070005 / `PermissionDenied`) el hilo no dice «sin audio» sino «micrófono
/// apagado o sin permiso» (`MicDenied`), con el mismo ritmo de avisos que `Deaf`, y lo deja en el registro.
#[test]
fn un_lanzador_con_acceso_denegado_avisa_mic_denied_y_no_deaf() {
    let calls = Arc::new(AtomicUsize::new(0));
    let c = calls.clone();
    let l: Launcher = Box::new(move || {
        c.fetch_add(1, Ordering::SeqCst);
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "denegado-a147",
        ))
    });
    let mut run = start(l, &[], REFRACTORY_SAMPLES, 64, fast());
    let got = collect(&mut run.events, 1);
    run.thread.stop().expect("sin pánico");
    assert_eq!(
        got.first(),
        Some(&AudioEvent::MicDenied { restarts: 1 }),
        "{got:?}"
    );
    assert!(!got.contains(&AudioEvent::Deaf { restarts: 1 }), "{got:?}");
    let text = log().text();
    assert!(
        text.lines().any(|l| l.contains("ERROR")
            && l.contains("denegado-a147")
            && l.contains("apagado o sin permiso")),
        "el registro debe decir que el micrófono está apagado o sin permiso:\n{text}"
    );
}

/// #147: la denegación también puede llegar al leer una fuente ya abierta; al volver el permiso, `Recovered`.
#[test]
fn un_acceso_denegado_al_leer_avisa_mic_denied_y_al_volver_el_audio_recovered() {
    let (broken, _) = failing_read(io::ErrorKind::PermissionDenied, "denegado-al-leer");
    let (l, _) = launcher_of(vec![Ok(broken), Ok(paced(0..40, ms(10)))]);
    let mut run = start(l, &[], REFRACTORY_SAMPLES, 64, fast());
    let got = collect(&mut run.events, 2);
    run.thread.stop().expect("sin pánico");
    assert_eq!(
        got.get(..2),
        Some(&[AudioEvent::MicDenied { restarts: 1 }, AudioEvent::Recovered][..]),
        "{got:?}"
    );
}

/// #147: un fallo que no es de permiso sigue siendo `Deaf` (no se confunde con el micrófono apagado).
#[test]
fn un_fallo_que_no_es_de_permiso_sigue_avisando_deaf() {
    let (l, _) = launcher_of(vec![Err(io::Error::other("otro-fallo-a147"))]);
    let mut run = start(l, &[], REFRACTORY_SAMPLES, 64, fast());
    let got = collect(&mut run.events, 1);
    run.thread.stop().expect("sin pánico");
    assert_eq!(
        got.first(),
        Some(&AudioEvent::Deaf { restarts: 1 }),
        "{got:?}"
    );
}

/// AR-18: el bucle real del hilo suelta el VAD una sola vez tras `vad_release` seguido en
/// `DetectorOnly`, y nunca en `Listen`. El lanzador espera a que la prueba mande `Listen`: así el
/// hilo no pasa ni una vuelta en `DetectorOnly` antes de la fase en `Listen`.
#[test]
fn el_hilo_suelta_el_vad_una_vez_en_detector_only_y_nunca_en_listen() {
    let (open, gate) = channel::<()>();
    let launcher: Launcher = Box::new(move || {
        // Solo la 1.ª llamada espera; luego el emisor ya no existe y `recv` vuelve enseguida.
        gate.recv().unwrap_or(());
        Err(io::Error::other("sin fuente"))
    });
    let cfg = AudioConfig {
        vad_release: ms(100),
        ..quiet()
    };
    let run = start(launcher, &[], REFRACTORY_SAMPLES, EVENT_CHANNEL, cfg);
    let releases = run.vad_releases.clone();
    let count = || releases.load(Ordering::SeqCst);

    run.thread.set_mode(Mode::Listen).expect("hilo vivo");
    drop(open);
    std::thread::sleep(ms(400));
    assert_eq!(count(), 0, "soltó el VAD en Listen");

    run.thread.set_mode(Mode::DetectorOnly).expect("hilo vivo");
    assert!(wait(|| count() >= 1), "no soltó el VAD en DetectorOnly");
    std::thread::sleep(ms(400));
    assert_eq!(count(), 1, "soltó el VAD más de una vez seguida");
    run.thread.stop().expect("sin pánico");
}

#[test]
fn spawn_rechaza_una_config_invalida() {
    let bad = [
        AudioConfig {
            poll: Duration::ZERO,
            ..quiet()
        },
        AudioConfig {
            poll: Duration::from_secs(6),
            ..quiet()
        },
        AudioConfig {
            watchdog: WatchdogTiming {
                silence: Duration::ZERO,
                ..quiet().watchdog
            },
            ..quiet()
        },
    ];
    for cfg in bad {
        let (l, calls) = launcher_of(vec![]);
        let (p, _) = pieces(&[], REFRACTORY_SAMPLES);
        let (tx, _rx) = events_channel(8);
        let err = spawn(l, p, tx, cfg).err().expect("debía rechazarse");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{cfg:?}");
        assert_eq!(calls.load(Ordering::SeqCst), 0, "sin hilo no se lanza nada");
    }
}

// ====================================================================================
// Un hijo inocuo hace de `pw-record`
// ====================================================================================

fn harmless(program: &str, args: &[&str]) -> RecordCommand {
    RecordCommand {
        program: PathBuf::from(program),
        args: args.iter().map(OsString::from).collect(),
        env: Vec::new(),
    }
}

/// Lanzador que arranca `cmd` como `Recorder` y apunta cada pid. Comprueba que el hijo anterior ya
/// no existe (ni zombi) al lanzar el siguiente: si no, entra en pánico y el hilo con él.
fn child_launcher(cmd: RecordCommand) -> (Launcher, Arc<Mutex<Vec<u32>>>) {
    let pids = Arc::new(Mutex::new(Vec::new()));
    let p = pids.clone();
    let l: Launcher = Box::new(move || {
        if let Some(&prev) = p.lock().expect("mutex").last() {
            assert!(!exists(prev), "dos micrófonos: el hijo {prev} sigue vivo");
        }
        let r = spawn_recorder(&cmd)?;
        p.lock().expect("mutex").push(r.pid());
        Ok(Box::new(r) as Box<dyn Source>)
    });
    (l, pids)
}

#[test]
fn head_de_20480_bytes_da_10_tramas_y_el_hijo_se_recoge_sin_zombi() {
    let (l, pids) = child_launcher(harmless("/bin/sh", &["-c", "head -c 20480 /dev/zero"]));
    let run = start(l, &[], REFRACTORY_SAMPLES, 64, quiet());
    assert!(
        wait(|| run.probe.fed() == 10),
        "vistas: {}",
        run.probe.fed()
    );
    let pid = *pids
        .lock()
        .expect("mutex")
        .first()
        .expect("se lanzó un hijo");
    // Tras el EOF el hilo suelta la fuente: el hijo ya está recogido (ni vivo ni zombi).
    assert!(wait(|| !exists(pid)), "el hijo {pid} sigue en /proc");
    run.thread.stop().expect("sin pánico");
    assert_eq!(run.probe.fed(), 10);
}

#[test]
fn un_hijo_que_sale_deja_su_exit_status_en_el_motivo() {
    let (l, pids) = child_launcher(harmless("/bin/sh", &["-c", "exit 7"]));
    let run = start(l, &[], REFRACTORY_SAMPLES, 64, fast());
    assert!(wait(|| pids.lock().expect("mutex").len() >= 2));
    run.thread.stop().expect("sin pánico");
    let text = log().text();
    assert!(
        text.lines()
            .any(|l| l.contains("ERROR") && l.contains("cerró su salida (exit status: 7)")),
        "{text}"
    );
}

#[test]
fn un_hijo_mudo_dispara_el_vigilante_que_lo_mata_lo_recoge_y_lanza_otro() {
    let (l, pids) = child_launcher(harmless("/bin/sleep", &["100"]));
    let run = start(l, &[], REFRACTORY_SAMPLES, 64, fast());
    assert!(
        wait(|| pids.lock().expect("mutex").len() >= 2),
        "el vigilante no relanzó"
    );
    let first = pids.lock().expect("mutex")[0];
    assert!(
        wait(|| !exists(first)),
        "el 1.er hijo {first} sigue en /proc (vivo o zombi)"
    );
    run.thread.stop().expect("sin pánico");
    for pid in pids.lock().expect("mutex").iter() {
        assert!(wait(|| !exists(*pid)), "el hijo {pid} sobrevive a Stop");
    }
}

#[test]
fn stop_mata_y_recoge_al_hijo_en_marcha() {
    let (l, pids) = child_launcher(harmless("/bin/sleep", &["100"]));
    let run = start(l, &[], REFRACTORY_SAMPLES, 64, quiet());
    assert!(wait(|| !pids.lock().expect("mutex").is_empty()));
    let pid = pids.lock().expect("mutex")[0];
    assert!(exists(pid));
    run.thread.stop().expect("sin pánico");
    assert!(!exists(pid), "el hijo {pid} sobrevive a stop");
}

#[test]
fn soltar_el_recorder_mata_y_recoge_al_hijo() {
    let r = spawn_recorder(&harmless("/bin/sleep", &["100"])).expect("lanzar");
    let pid = r.pid();
    assert!(exists(pid));
    drop(r);
    assert!(
        !exists(pid),
        "al soltar la guarda el hijo ya debe estar recogido"
    );
}

#[test]
fn spawn_recorder_lanza_en_la_raiz_con_entorno_vacio_mas_el_dado_y_stderr_a_nulo() {
    let cmd = RecordCommand {
        program: PathBuf::from("/bin/sh"),
        // `readlink` de stderr y de la carpeta de trabajo del propio `sh`, y su entorno.
        args: [
            "-c",
            "readlink /proc/$$/fd/2 /proc/$$/cwd; tr '\\0' ' ' < /proc/$$/environ",
        ]
        .map(OsString::from)
        .to_vec(),
        env: vec![(OsString::from("HOME"), OsString::from("/h"))],
    };
    let mut r = spawn_recorder(&cmd).expect("lanzar");
    let mut out = String::new();
    r.read_to_string(&mut out).expect("leer");
    let mut lines = out.lines();
    assert_eq!(lines.next(), Some("/dev/null"), "stderr a nulo: {out:?}");
    assert_eq!(lines.next(), Some("/"), "carpeta de trabajo /: {out:?}");
    let env = lines.next().unwrap_or_default();
    assert!(env.contains("HOME=/h"), "falta HOME: {out:?}");
    // Nada del entorno del demonio: ni PATH ni ninguna variable heredada de la prueba.
    for leaked in ["PATH=", "USER=", "CARGO", "RUST", "LANG="] {
        assert!(!env.contains(leaked), "se filtró {leaked}: {out:?}");
    }
}

/// Marca de la reejecución de la prueba de stdin (la pone la propia prueba en el hijo).
const STDIN_PIPE: &str = "DAYANA_TEST_STDIN_PIPE";

#[test]
fn spawn_recorder_pone_stdin_a_nulo_aunque_el_del_demonio_no_lo_sea() {
    if std::env::var_os(STDIN_PIPE).is_none() {
        // Se reejecuta esta prueba con una tubería como stdin: así, si el hijo heredara el stdin,
        // no saldría `/dev/null` aunque `cargo test` se lance con `</dev/null`.
        let name = "spawn_recorder_pone_stdin_a_nulo_aunque_el_del_demonio_no_lo_sea";
        // Se espera aquí mismo y ningún `sweep` corre en estas pruebas.
        #[allow(clippy::disallowed_methods)]
        let out = std::process::Command::new(std::env::current_exe().expect("binario de prueba"))
            .args(["--exact", name, "--test-threads=1", "--nocapture"])
            .env(STDIN_PIPE, "1")
            .stdin(Stdio::piped())
            .output()
            .expect("reejecutar la prueba");
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success(),
            "{text}\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            text.contains("1 passed"),
            "no se ejecutó la prueba interna: {text}"
        );
        return;
    }
    let own = std::fs::read_link("/proc/self/fd/0").expect("stdin de la prueba");
    assert!(
        own.to_string_lossy().starts_with("pipe:"),
        "la reejecución debía tener una tubería como stdin: {own:?}"
    );
    let mut r =
        spawn_recorder(&harmless("/bin/sh", &["-c", "readlink /proc/$$/fd/0"])).expect("lanzar");
    let mut out = String::new();
    r.read_to_string(&mut out).expect("leer");
    assert_eq!(out.trim_end(), "/dev/null", "stdin a nulo");
}

#[test]
fn spawn_recorder_con_un_programa_inexistente_da_error() {
    let err = spawn_recorder(&harmless("/no/existe/pw-record", &[]))
        .err()
        .expect("debía fallar");
    assert_eq!(err.kind(), io::ErrorKind::NotFound);
}

#[test]
fn spawn_recorder_rechaza_un_programa_sin_ruta_absoluta() {
    for program in ["sleep", "bin/sleep", "./sleep"] {
        let err = spawn_recorder(&harmless(program, &["100"]))
            .err()
            .expect("debía rechazarse");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{program}");
    }
}

// ====================================================================================
// M11: silenciar y reactivar no deja la voz sorda (el contador de muestras vuelve a 0)
// ====================================================================================

/// Detiene el hilo de `run` y recupera las piezas, como hace `CloseMic`.
fn stop_pieces(run: Run) -> Pieces {
    run.thread.stop().expect("sin pánico")
}

#[test]
fn tras_stop_y_spawn_con_las_mismas_piezas_el_refractario_acepta_una_deteccion_anterior() {
    // Primer hilo: detecta en la llamada 50 (marca ~51 tramas) con un refractario enorme.
    let (l, _) = launcher_of(vec![Ok(frames(0..60))]);
    let mut run = start(l, &[50], 16_000 * 600, 64, quiet());
    assert_eq!(collect(&mut run.events, 1).len(), 1, "primer Wake");
    let mut pieces = stop_pieces(run);

    // Segundo hilo (Activar escucha): contador de muestras nuevo, detección en la 3.ª trama, con
    // `at < last_accepted`: el segundo `Wake` debe llegar (por el `reset` de `open()` o, si faltara,
    // porque `Refractory::accept` toma la marca menor como la primera).
    let (det, probe) = FakeWakeDetector::at(&[2]);
    pieces.detector = Box::new(det);
    let (l, _) = launcher_of(vec![Ok(frames(0..10))]);
    let mut run = start_with(l, pieces, probe, 64, quiet());
    assert_eq!(
        collect(&mut run.events, 1),
        vec![wake_at(3)],
        "el segundo Wake no llegó"
    );
    run.thread.stop().expect("el hilo no debe entrar en pánico");
}

#[test]
fn al_reabrir_con_las_mismas_piezas_el_detector_y_el_anillo_empiezan_limpios() {
    let (l, _) = launcher_of(vec![Ok(frames(0..20))]);
    let run = start(l, &[], 1, 64, quiet());
    assert!(wait(|| run.probe.fed() == 20));
    let mut pieces = stop_pieces(run);
    let (det, probe) = FakeWakeDetector::at(&[]);
    pieces.detector = Box::new(det);
    // Estado de antes del silencio que no debe cruzar la reapertura.
    pieces.ring.push(&[1.0; FRAME_SAMPLES]);
    assert!(!pieces.ring.is_empty());

    // Fuente abierta sin tramas: el hilo la abre pero no procesa nada.
    let (src, _feed) = batched();
    let (l, calls) = launcher_of(vec![Ok(src)]);
    let run = start_with(l, pieces, probe.clone(), 64, quiet());
    assert!(wait(|| calls.load(Ordering::SeqCst) == 1), "no abrió");
    assert!(
        wait(|| probe.resets() >= 1),
        "el detector no se reseteó al reabrir"
    );
    let pieces = stop_pieces(run);
    assert!(pieces.ring.is_empty(), "el anillo arrastra audio previo");
}

#[test]
fn el_refractario_sobrevive_a_un_relanzamiento_dentro_del_mismo_hilo() {
    // Ventana enorme. 1.ª fuente: detección en la 3.ª trama y EOF; el vigilante relanza y la 2.ª
    // detección (la 3.ª trama de la 2.ª fuente, marca 8) cae dentro de la ventana con el contador
    // que sigue: no hay otro `Wake`. Resetear el refractario en cada relanzamiento daría dos.
    let (l, calls) = launcher_of(vec![Ok(frames(0..5)), Ok(frames(5..10))]);
    let mut run = start(l, &[2, 7], 16_000 * 600, 64, fast());
    assert!(wait(|| run.probe.fed() == 10));
    assert!(calls.load(Ordering::SeqCst) >= 2, "no se relanzó");
    run.thread.stop().expect("sin pánico");
    let wakes: Vec<_> = drain(&mut run.events)
        .into_iter()
        .filter(|e| matches!(e, AudioEvent::Wake { .. }))
        .collect();
    assert_eq!(wakes, vec![wake_at(3)]);
}

// ====================================================================================
// Real (no se ejecuta en la VPS: sin PipeWire, C8)
// ====================================================================================

/// Sesión de PC 1: `cargo test -p dayana --test voice_capture -- --ignored real_`.
#[test]
#[ignore = "necesita pw-record y un micrófono (C8): se ejecuta en el PC del usuario"]
fn real_5_s_de_pw_record_dan_156_tramas_mas_menos_2() {
    let cmd = pw_record_system().expect("pw-record en SYSTEM_PATH");
    let (l, _) = child_launcher(cmd);
    let run = start(l, &[], REFRACTORY_SAMPLES, 64, AudioConfig::default());
    std::thread::sleep(Duration::from_secs(5));
    let n = run.probe.fed();
    run.thread.stop().expect("sin pánico");
    assert!((154..=158).contains(&n), "{n} tramas en 5 s");
}

// ====================================================================================
// W-02b: `Source` sin `AsFd`; la espera de datos es cosa de cada fuente (ADR-62, CC-01)
// ====================================================================================

use common::fake_voice::{chan_source, flaky_wait, idle_source, max_turns};

/// Para el hilo con un límite de tiempo: si `stop` se colgara, la prueba falla en vez de quedarse.
fn stop_within_limit(thread: AudioThread) -> Pieces {
    let (done, finished) = channel();
    std::thread::spawn(move || {
        // Si la prueba ya se rindió, nadie recibe: no importa.
        done.send(thread.stop()).ok();
    });
    finished
        .recv_timeout(Duration::from_secs(5))
        .expect("stop no debe colgarse")
        .expect("el hilo no debe entrar en pánico")
}

#[test]
fn una_fuente_sin_descriptor_pasa_por_el_bucle_del_detector_y_stop_no_se_cuelga() {
    // La misma activación que da `Sock` con estas tramas (prueba de «tras un wake…»): trama 5.
    let (src, feed) = chan_source();
    let (l, calls) = launcher_of(vec![Ok(Box::new(src))]);
    let mut run = start(l, &[5], REFRACTORY_SAMPLES, 64, quiet());
    for i in 0..6 {
        feed.send(frame_bytes(i)).expect("hilo vivo");
    }
    assert_eq!(collect(&mut run.events, 1), vec![wake_at(6)]);
    assert!(wait(|| run.probe.fed() == 6), "el detector ve las 6 tramas");
    // El emisor sigue abierto: la fuente está viva y muda, y `stop` tiene que sacar al hilo de la espera.
    let t0 = Instant::now();
    stop_within_limit(run.thread);
    assert!(t0.elapsed() < Duration::from_secs(2), "{:?}", t0.elapsed());
    assert_eq!(calls.load(Ordering::SeqCst), 1, "una sola fuente");
    assert_eq!(drain(&mut run.events), vec![], "ni un evento más");
}

#[test]
fn una_fuente_sin_descriptor_que_da_eof_hace_que_el_hilo_relance_la_fuente() {
    let (src, feed) = chan_source();
    let (l, calls) = launcher_of(vec![Ok(Box::new(src))]);
    let run = start(l, &[], REFRACTORY_SAMPLES, 64, fast());
    drop(feed); // EOF: `wait_readable` dice «hay» y `read` da 0.
    assert!(
        wait(|| calls.load(Ordering::SeqCst) >= 2),
        "tras el EOF el hilo pide otra fuente"
    );
    stop_within_limit(run.thread);
}

#[test]
fn sin_datos_el_bucle_espera_en_wait_readable_y_no_gira() {
    // Con `poll` de 50 ms, 500 ms dan unas 10 vueltas; girando sin esperar serían miles.
    let poll = ms(50);
    let window = ms(500);
    let (src, stats) = idle_source();
    let (l, calls) = launcher_of(vec![Ok(Box::new(src))]);
    let cfg = AudioConfig { poll, ..quiet() };
    let run = start(l, &[], REFRACTORY_SAMPLES, 64, cfg);
    std::thread::sleep(window);
    let (waits, reads) = (stats.waits(), stats.reads());
    stop_within_limit(run.thread);
    let max = max_turns(window, poll);
    // Se esperan ~10 vueltas; 3 aguantan una VPS lenta y no pasan si el bucle muriera tras la primera.
    assert!(
        waits >= 3,
        "solo {waits} esperas: el bucle no sigue esperando"
    );
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "la fuente no murió ni se relanzó"
    );
    assert!(
        waits <= max,
        "{waits} esperas en {window:?} (máximo {max}): el bucle gira"
    );
    assert!(
        reads <= max,
        "{reads} lecturas en {window:?} (máximo {max}): el bucle gira"
    );
    let timeouts = stats.timeouts();
    assert!(
        timeouts.iter().all(|t| *t == poll),
        "cada espera recibe el poll configurado: {timeouts:?}"
    );
}

#[test]
fn si_wait_readable_falla_con_otro_error_la_fuente_muere_y_se_relanza() {
    let (src, _feed) = flaky_wait(&[io::ErrorKind::Other]);
    let (l, calls) = launcher_of(vec![Ok(Box::new(src))]);
    let run = start(l, &[], REFRACTORY_SAMPLES, 64, fast());
    assert!(
        wait(|| calls.load(Ordering::SeqCst) >= 2),
        "tras el error el hilo pide otra fuente"
    );
    stop_within_limit(run.thread);
}

#[test]
fn si_wait_readable_da_interrupted_el_bucle_sigue_sin_matar_la_fuente() {
    // Misma activación que la prueba de `chan_source`: trama 5.
    let (src, feed) = flaky_wait(&[io::ErrorKind::Interrupted]);
    let (l, calls) = launcher_of(vec![Ok(Box::new(src))]);
    let mut run = start(l, &[5], REFRACTORY_SAMPLES, 64, quiet());
    for i in 0..6 {
        feed.send(frame_bytes(i)).expect("hilo vivo");
    }
    assert_eq!(collect(&mut run.events, 1), vec![wake_at(6)]);
    stop_within_limit(run.thread);
    assert_eq!(calls.load(Ordering::SeqCst), 1, "una sola fuente: no murió");
}
