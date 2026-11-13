#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

//! F3-U02: hilo de audio con detector y modos, y `pw-record` (un hijo inocuo hace de él). Sin
//! micrófono, sin PipeWire y sin red (RF-03.1, RF-02.1c, ADR-24, R-30, R-34). La prueba real
//! (`pw-record` de verdad) es `#[ignore]` y espera a la sesión de PC (C8).

mod common;

use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use common::fake_voice::{FakeWakeDetector, Probe};
use common::proc::exists;
use dayana::voice::capture::{
    AudioConfig, AudioEvent, AudioThread, EVENT_CHANNEL, FRAME_BYTES, Launcher, Mode, Pieces,
    RecordCommand, Source, WatchdogTiming, pw_record_system, spawn, spawn_recorder,
};
use dayana_voice::segment::Ring;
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

fn frame_bytes(index: usize) -> Vec<u8> {
    let mut b = Vec::with_capacity(FRAME_BYTES);
    for _ in 0..FRAME_SAMPLES {
        b.extend_from_slice(&(index as f32).to_le_bytes());
    }
    b
}

/// Un extremo de socket como `Source` (sin proceso detrás).
struct Sock(UnixStream);

impl Read for Sock {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}

impl AsFd for Sock {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

impl Source for Sock {}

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

/// Fuente cuyo `poll` dice «hay datos» (el otro extremo está cerrado) pero `read` falla con `kind`.
/// Apunta en `dropped` cuando el hilo la suelta.
struct FailingRead {
    sock: UnixStream,
    kind: io::ErrorKind,
    msg: &'static str,
    dropped: Arc<AtomicBool>,
}

impl Read for FailingRead {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        Err(io::Error::new(self.kind, self.msg))
    }
}

impl AsFd for FailingRead {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.sock.as_fd()
    }
}

impl Source for FailingRead {}

impl Drop for FailingRead {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::SeqCst);
    }
}

fn failing_read(kind: io::ErrorKind, msg: &'static str) -> (Box<dyn Source>, Arc<AtomicBool>) {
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
fn launcher_of(sources: Vec<io::Result<Box<dyn Source>>>) -> (Launcher, Arc<AtomicUsize>) {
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
fn quiet() -> AudioConfig {
    AudioConfig {
        poll: ms(5),
        watchdog: WatchdogTiming {
            silence: Duration::from_secs(60),
            second: Duration::from_secs(60),
            then: Duration::from_secs(60),
            recovery: Duration::from_secs(60),
        },
    }
}

/// Plazos cortos para el vigilante.
fn fast() -> AudioConfig {
    AudioConfig {
        poll: ms(5),
        watchdog: WatchdogTiming {
            silence: ms(150),
            second: ms(150),
            then: ms(300),
            recovery: ms(100),
        },
    }
}

struct Run {
    thread: AudioThread,
    probe: Arc<Probe>,
    events: Receiver<AudioEvent>,
}

fn pieces(hits: &[usize], window: u64) -> (Pieces, Arc<Probe>) {
    let (det, probe) = FakeWakeDetector::at(hits);
    let p = Pieces {
        detector: Box::new(det),
        refractory: Refractory::new(window),
        ring: Ring::new(),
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
    log();
    let (p, probe) = pieces(hits, window);
    let (tx, events) = events_channel(capacity);
    let thread = spawn(launcher, p, tx, cfg).expect("lanzar el hilo");
    Run {
        thread,
        probe,
        events,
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

#[test]
fn el_detector_ve_todas_las_tramas_en_orden_tambien_en_listen() {
    let (src, feed) = batched();
    let (l, _) = launcher_of(vec![Ok(src)]);
    let run = start(l, &[], REFRACTORY_SAMPLES, 64, quiet());
    run.thread.set_mode(Mode::Listen).expect("hilo vivo");
    std::thread::sleep(ms(80)); // que el hilo vea el modo antes de que lleguen las tramas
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
    run.thread.set_mode(Mode::Listen).expect("hilo vivo");
    std::thread::sleep(ms(80));
    feed.send(0..6).expect("tanda");
    assert_eq!(collect(&mut run.events, 1), vec![wake_at(4)]);
    run.thread.stop().expect("sin pánico");
}

#[test]
fn volver_a_detector_only_no_para_de_alimentar_al_detector() {
    let (src, feed) = batched();
    let (l, _) = launcher_of(vec![Ok(src)]);
    let run = start(l, &[], REFRACTORY_SAMPLES, 64, quiet());
    run.thread.set_mode(Mode::Listen).expect("hilo vivo");
    run.thread.set_mode(Mode::DetectorOnly).expect("hilo vivo");
    std::thread::sleep(ms(50));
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
