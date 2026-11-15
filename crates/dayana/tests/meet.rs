#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

//! F5-U07: núcleo de Meet sin cablear (RF-07.13, RF-02.1c, CC-01, R-4, R-47). Sin `pw-record` ni
//! `pw-dump` reales y sin red; la única prueba real es `#[ignore]` y espera al PC (`DAYANA_TEST_EDGE=1`).
//!
//! FIXTURES: `fixtures/pw_dump_{none,one,two,other_app}.json` son sintéticos, escritos a mano con la
//! forma `PipeWire:Interface:Node` + `info.props`; esa forma, `EDGE_APP = "Microsoft Edge"`, que
//! `object.serial` es un número JSON y la sintaxis de `--target=<serial>` /
//! `-P '{ node.dont-reconnect = true }'` están confirmados en R-4 (2026-11-15). `pw_dump_r4.json`
//! reproduce lo visto en esa llamada real, recortado y sin datos personales: un `Stream/Output/Audio`
//! de Edge (serial 7883) y su micrófono «Microsoft Edge input» (`Stream/Input/Audio`).
//!
//! `CmdMode::CaptureUpTo` ya está probada con `RealRunner` en `tests/exec.rs`
//! (`capture_up_to_keeps_its_own_cap_per_channel`: tope propio de 64 KiB, bytes tirados contados);
//! no se repite aquí.
//!
//! CONTRATO que fijan estas pruebas:
//! - `dayana::meet`: `pub mod capture; pub mod queue;`, `enum Channel { Me, Others }` (`Copy`, `Debug`,
//!   `PartialEq`), `struct Segment { pub channel, pub offset: Duration, pub audio: Vec<f32> }` cuyo
//!   `Debug` no da las muestras, y `line(Duration, Channel, &str) -> String`,
//!   `dropped_line(Duration) -> String`, `closed_line(usize) -> String`.
//! - `meet::capture`: `EDGE_APP: &str`; `DumpError` (su `Display` y `Debug` no citan el JSON);
//!   `edge_serial(&[u8]) -> Result<Option<u64>, DumpError>`;
//!   `pw_dump_spec_in(&[PathBuf], &OsStr /*XDG_RUNTIME_DIR*/, &OsStr /*HOME*/) -> io::Result<CmdSpec>`
//!   y `pw_dump_spec() -> io::Result<CmdSpec>` (= la anterior con `SYSTEM_PATH` y el entorno del
//!   demonio); `pw_record_target_with(RecordCommand, u64) -> RecordCommand` (pura) y
//!   `pw_record_target(u64) -> io::Result<RecordCommand>` (= `pw_record_system()` + la anterior).
//!   Las variantes `_in` / `_with` existen porque la VPS no tiene `pw-dump` ni `pw-record`.
//! - `ChannelThread::spawn(Channel, Box<dyn Source>, Box<dyn SpeechDetector>, Duration,
//!   tokio::sync::mpsc::Sender<Segment>) -> io::Result<ChannelThread>`, `is_finished(&self) -> bool`
//!   y `stop(self) -> Box<dyn SpeechDetector>`. Usa `Segmenter::cutting()` empezando con anillo vacío.
//!   El desfase de un segmento es `base + (tramas vistas × 512 − muestras del segmento) / 16 000`.
//! - `meet::queue`: `CAP_BYTES: usize` (200 MiB), `Dropped { pub offset: Duration }`,
//!   `MeetQueue::new()`, `push(Segment) -> Result<(), Dropped>` (pasarse de `CAP_BYTES`, con
//!   muestras × 4, devuelve `Dropped` y no guarda nada), `pop() -> Option<Segment>` (por
//!   `(offset, orden de llegada)`), `pending() -> usize` (segmentos guardados) y `bytes() -> usize`.
//! - `dayana_voice::segment::Segmenter::cutting()`: ver las pruebas de `segment.rs`.

mod common;

use std::ffi::{OsStr, OsString};
use std::io::{self, Read};
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use common::fake_voice::{FakeVad, Sock, frame_bytes};
use common::proc::exists;
use dayana::exec::{CmdEnv, CmdMode, CommandRunner, RealRunner};
use dayana::meet::capture::{
    ChannelThread, EDGE_APP, edge_serial, pw_dump_spec, pw_dump_spec_in, pw_record_target,
    pw_record_target_with,
};
use dayana::meet::queue::{CAP_BYTES, MeetQueue};
use dayana::meet::{Channel, Segment, closed_line, dropped_line, line};
use dayana::voice::capture::{RecordCommand, Source, pw_record, pw_record_system, spawn_recorder};
use dayana_voice::vad::SpeechDetector;
use tempfile::TempDir;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}

fn close(a: Duration, b: Duration) -> bool {
    a.abs_diff(b) < Duration::from_millis(1)
}

fn fixture(name: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    std::fs::read(path.join(name)).expect("fixture")
}

// ---- las líneas del .md ----

#[test]
fn lines_are_formatted_for_each_offset_and_channel() {
    let cases = [
        (0, Channel::Me, "[00:00:00] Tú: hola"),
        (59, Channel::Me, "[00:00:59] Tú: hola"),
        (
            3 * 3600 + 2 * 60 + 5,
            Channel::Others,
            "[03:02:05] Otros: hola",
        ),
        (100 * 3600, Channel::Others, "[100:00:00] Otros: hola"),
    ];
    for (s, channel, expected) in cases {
        assert_eq!(line(secs(s), channel, "hola"), expected, "{s} s");
    }
}

#[test]
fn dropped_and_closed_lines_have_their_fixed_text() {
    assert_eq!(
        dropped_line(secs(3 * 3600 + 2 * 60 + 5)),
        "[03:02:05] [audio no transcrito por retraso]"
    );
    assert_eq!(
        closed_line(3),
        "[Dayana se cerró: 3 partes sin transcribir]"
    );
}

// ---- Segment ----

#[test]
fn segment_debug_gives_the_length_and_no_samples() {
    let seg = Segment {
        channel: Channel::Others,
        offset: secs(1),
        audio: vec![0.123_456; 3],
    };
    let shown = format!("{seg:?}");
    assert!(!shown.contains("0.123456"), "{shown}");
    assert!(shown.contains('3'), "{shown}");
}

// ---- edge_serial (fixtures sintéticos, C1) ----

#[test]
fn edge_serial_without_edge_nodes_is_none() {
    assert_eq!(edge_serial(b"[]").expect("json"), None);
    // `none`: un dispositivo y un sumidero (ambos de Edge o sin app) y un Stream/Input/Audio de Edge.
    assert_eq!(
        edge_serial(&fixture("pw_dump_none.json")).expect("json"),
        None
    );
    // `other_app`: un Stream/Output/Audio, pero de Firefox.
    assert_eq!(
        edge_serial(&fixture("pw_dump_other_app.json")).expect("json"),
        None
    );
}

#[test]
fn edge_serial_gives_the_serial_of_the_single_edge_output() {
    assert_eq!(EDGE_APP, "Microsoft Edge");
    assert_eq!(
        edge_serial(&fixture("pw_dump_one.json")).expect("json"),
        Some(612)
    );
}

#[test]
fn edge_serial_with_the_shape_seen_in_r4_takes_the_output_and_not_the_mic() {
    assert_eq!(
        edge_serial(&fixture("pw_dump_r4.json")).expect("json"),
        Some(7883)
    );
}

#[test]
fn edge_serial_with_two_nodes_gives_the_highest_in_any_order() {
    assert_eq!(
        edge_serial(&fixture("pw_dump_two.json")).expect("json"),
        Some(1043)
    );
    // El mismo volcado con los nodos al revés: no vale «el primero» ni «el último».
    let mut nodes: Vec<serde_json::Value> =
        serde_json::from_slice(&fixture("pw_dump_two.json")).expect("json");
    nodes.reverse();
    let reversed = serde_json::to_vec(&nodes).expect("json");
    assert_eq!(edge_serial(&reversed).expect("json"), Some(1043));
}

#[test]
fn edge_serial_error_for_broken_json_does_not_quote_the_content() {
    let err = edge_serial(b"{ \"secreto-xyz\": [ 1, ").expect_err("json roto");
    for shown in [err.to_string(), format!("{err:?}")] {
        assert!(!shown.contains("secreto-xyz"), "{shown}");
    }
}

// ---- las órdenes de pw-dump y pw-record ----

/// Carpeta con `pw-record` y `pw-dump` ejecutables de mentira (nunca se lanzan).
fn fake_bin() -> (TempDir, Vec<PathBuf>) {
    let dir = tempfile::tempdir().expect("tempdir");
    for name in ["pw-record", "pw-dump"] {
        let path = dir.path().join(name);
        std::fs::write(&path, "#!/bin/sh\n").expect("write");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    }
    let dirs = vec![dir.path().to_path_buf()];
    (dir, dirs)
}

#[test]
fn pw_record_target_puts_target_and_props_before_the_final_dash() {
    let (dir, dirs) = fake_bin();
    let base = pw_record(&dirs, OsStr::new("/run/user/1000")).expect("base");
    let cmd = pw_record_target_with(base.clone(), 7);
    let expected: Vec<OsString> = [
        "--raw",
        "--rate",
        "16000",
        "--channels",
        "1",
        "--format",
        "f32",
        "--target=7",
        "-P",
        "{ node.dont-reconnect = true }",
        "-",
    ]
    .map(OsString::from)
    .to_vec();
    assert_eq!(cmd.args, expected);
    assert_eq!(cmd.program, dir.path().join("pw-record"));
    // Solo `XDG_RUNTIME_DIR`: sin `HOME` graba igual (R-4).
    assert_eq!(
        cmd.env,
        vec![(
            OsString::from("XDG_RUNTIME_DIR"),
            OsString::from("/run/user/1000")
        )]
    );
}

#[test]
fn pw_record_target_uses_the_system_recorder_or_fails_like_it() {
    // En la VPS no hay pw-record: entonces el error es el mismo que da `pw_record_system`.
    match pw_record_system() {
        Ok(base) => assert_eq!(
            pw_record_target(7).expect("orden"),
            pw_record_target_with(base, 7)
        ),
        Err(e) => assert_eq!(
            pw_record_target(7).expect_err("sin pw-record").kind(),
            e.kind()
        ),
    }
}

#[test]
fn pw_dump_spec_is_clean_capped_and_short() {
    let (dir, dirs) = fake_bin();
    let spec =
        pw_dump_spec_in(&dirs, OsStr::new("/run/user/1000"), OsStr::new("/home/u")).expect("spec");
    assert_eq!(
        spec.argv,
        vec![dir.path().join("pw-dump").to_string_lossy().into_owned()]
    );
    assert!(spec.pipe.is_empty());
    assert_eq!(
        spec.env,
        CmdEnv::Clean(vec![
            ("XDG_RUNTIME_DIR".to_owned(), "/run/user/1000".to_owned()),
            ("HOME".to_owned(), "/home/u".to_owned()),
        ])
    );
    assert_eq!(spec.timeout, secs(5));
    assert_eq!(spec.mode, CmdMode::CaptureUpTo(4 * 1024 * 1024));
}

#[test]
fn pw_dump_is_looked_up_only_in_the_given_dirs() {
    let empty = tempfile::tempdir().expect("tempdir");
    let err = pw_dump_spec_in(
        &[empty.path().to_path_buf()],
        OsStr::new("/run/user/1000"),
        OsStr::new("/home/u"),
    )
    .expect_err("sin pw-dump");
    assert_eq!(err.kind(), io::ErrorKind::NotFound);
    // `pw_dump_spec()` busca en SYSTEM_PATH: o lo encuentra o falla con NotFound, nunca por el PATH.
    if let Err(e) = pw_dump_spec() {
        assert_eq!(e.kind(), io::ErrorKind::NotFound);
    }
}

// ---- ChannelThread ----

/// `Sock` que apunta cuándo el hilo la suelta.
struct DropSock {
    sock: Sock,
    dropped: Arc<AtomicBool>,
}

impl Read for DropSock {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.sock.read(buf)
    }
}

impl AsFd for DropSock {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.sock.as_fd()
    }
}

impl Source for DropSock {}

impl Drop for DropSock {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::SeqCst);
    }
}

/// Fuente con el extremo de escritura en el que la prueba manda tramas; `peer` se suelta para dar EOF.
fn source() -> (Box<dyn Source>, UnixStream, Arc<AtomicBool>) {
    let (a, peer) = UnixStream::pair().expect("par de sockets");
    let dropped = Arc::new(AtomicBool::new(false));
    let src = DropSock {
        sock: Sock(a),
        dropped: dropped.clone(),
    };
    (Box::new(src), peer, dropped)
}

/// Escribe las tramas `0..n` desde otro hilo (no caben en el búfer del socket) y cierra al acabar.
fn feed(peer: UnixStream, n: usize) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        use std::io::Write;
        let mut peer = peer;
        for i in 0..n {
            // Si el hilo del canal ya paró, el socket está roto: no es un fallo de la prueba.
            if peer.write_all(&frame_bytes(i)).is_err() {
                break;
            }
        }
    })
}

fn wait(mut cond: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + secs(5);
    while Instant::now() < end {
        if cond() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    cond()
}

/// VAD guionizado: hay voz en las tramas (su primera muestra es el índice) de `voice`.
fn scripted(
    voice: &'static [std::ops::RangeInclusive<usize>],
) -> (Box<dyn SpeechDetector>, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let c = calls.clone();
    let (vad, _) = FakeVad::boxed(move |frame| {
        c.fetch_add(1, Ordering::SeqCst);
        let i = frame[0] as usize;
        Ok(voice.iter().any(|r| r.contains(&i)))
    });
    (vad, calls)
}

#[test]
fn channel_thread_sends_segments_with_channel_and_offset_and_ends_at_eof() {
    // Voz 20..=39 y 100..=119, cada una seguida de 25 tramas de silencio. El anillo guarda 10 tramas
    // previas: la 1.ª frase son las tramas 10..=64 (se cierra viendo 65) y la 2.ª, 90..=144 (145).
    for (channel, base) in [(Channel::Me, Duration::ZERO), (Channel::Others, secs(100))] {
        let (src, peer, dropped) = source();
        let (vad, _) = scripted(&[20..=39, 100..=119]);
        let (tx, mut rx) = mpsc::channel(64);
        let thread = ChannelThread::spawn(channel, src, vad, base, tx).expect("hilo");
        let writer = feed(peer, 150);

        assert!(wait(|| thread.is_finished()), "el hilo acaba en el EOF");
        assert!(dropped.load(Ordering::SeqCst), "suelta la fuente (CC-01)");
        writer.join().expect("escritor");

        let first = rx.try_recv().expect("1.er segmento");
        let second = rx.try_recv().expect("2.º segmento");
        assert!(rx.try_recv().is_err(), "solo dos segmentos");
        assert_eq!((first.channel, second.channel), (channel, channel));
        assert_eq!(first.audio.len(), 55 * 512);
        assert_eq!(first.audio[0], 10.0);
        // (65 tramas vistas − 55 del segmento) × 512 / 16 000 = 0,32 s.
        assert!(
            close(first.offset, base + Duration::from_millis(320)),
            "{:?}",
            first.offset
        );
        assert_eq!(second.audio.len(), 55 * 512);
        assert_eq!(second.audio[0], 90.0);
        // (145 − 55) × 512 / 16 000 = 2,88 s.
        assert!(
            close(second.offset, base + Duration::from_millis(2880)),
            "{:?}",
            second.offset
        );
        thread.stop();
    }
}

#[test]
fn channel_thread_stop_returns_the_same_vad_and_frees_the_source() {
    let (src, peer, dropped) = source(); // `peer` abierto y mudo: no hay EOF.
    let (vad, calls) = scripted(&[]);
    let (tx, _rx) = mpsc::channel(64);
    let thread = ChannelThread::spawn(Channel::Me, src, vad, Duration::ZERO, tx).expect("hilo");
    let t0 = Instant::now();
    let mut vad = thread.stop();
    assert!(t0.elapsed() < secs(2), "stop espera un poll, no a un EOF");
    assert!(
        dropped.load(Ordering::SeqCst),
        "la fuente se suelta antes de volver (CC-01)"
    );
    // Es el mismo VAD: su cierre cuenta las llamadas.
    let before = calls.load(Ordering::SeqCst);
    vad.is_speech(&vec![0.0; 512]).expect("vad");
    assert_eq!(calls.load(Ordering::SeqCst), before + 1);
    drop(peer);
}

/// Un hijo que nunca escribe ni cierra su salida: como `pw-record` con `dont-reconnect` cuando
/// desaparece su nodo (R-4), vivo, sin datos y sin EOF.
fn mute_child() -> (Box<dyn Source>, u32) {
    let cmd = RecordCommand {
        program: PathBuf::from("/bin/sleep"),
        args: vec![OsString::from("100")],
        env: Vec::new(),
    };
    let rec = spawn_recorder(&cmd).expect("lanzar");
    let pid = rec.pid();
    (Box::new(rec), pid)
}

#[test]
fn channel_thread_stop_kills_a_mute_child_without_waiting_for_eof() {
    let (src, pid) = mute_child();
    let (vad, _) = scripted(&[]);
    let (tx, _rx) = mpsc::channel(64);
    let thread = ChannelThread::spawn(Channel::Others, src, vad, Duration::ZERO, tx).expect("hilo");
    std::thread::sleep(Duration::from_millis(250)); // un par de `poll` sin datos
    assert!(!thread.is_finished(), "sin EOF el hilo no acaba solo");
    let t0 = Instant::now();
    thread.stop();
    assert!(t0.elapsed() < secs(1), "{:?}", t0.elapsed());
    assert!(!exists(pid), "el hijo {pid} sobrevive a stop");
}

#[test]
fn dropping_the_channel_thread_kills_a_mute_child() {
    let (src, pid) = mute_child();
    let (vad, _) = scripted(&[]);
    let (tx, _rx) = mpsc::channel(64);
    let thread = ChannelThread::spawn(Channel::Others, src, vad, Duration::ZERO, tx).expect("hilo");
    let t0 = Instant::now();
    drop(thread);
    assert!(wait(|| !exists(pid)), "el hijo {pid} sobrevive al Drop");
    assert!(t0.elapsed() < secs(1), "{:?}", t0.elapsed());
}

// ---- MeetQueue ----

fn seg(offset: u64, channel: Channel, samples: usize) -> Segment {
    Segment {
        channel,
        offset: secs(offset),
        audio: vec![0.0; samples],
    }
}

#[test]
fn queue_pops_by_offset_and_ties_by_arrival() {
    let mut q = MeetQueue::new();
    q.push(seg(5, Channel::Me, 5)).expect("push");
    q.push(seg(1, Channel::Me, 1)).expect("push");
    q.push(seg(3, Channel::Me, 3)).expect("push");
    q.push(seg(3, Channel::Others, 4)).expect("push");
    assert_eq!(q.pending(), 4);
    let order: Vec<(u64, Channel, usize)> = std::iter::from_fn(|| q.pop())
        .map(|s| (s.offset.as_secs(), s.channel, s.audio.len()))
        .collect();
    assert_eq!(
        order,
        vec![
            (1, Channel::Me, 1),
            (3, Channel::Me, 3),
            (3, Channel::Others, 4),
            (5, Channel::Me, 5),
        ]
    );
    assert_eq!((q.pending(), q.bytes()), (0, 0));
    assert!(q.pop().is_none());
}

#[test]
fn queue_over_200_mib_drops_with_its_offset_and_does_not_count_it() {
    assert_eq!(CAP_BYTES, 200 * 1024 * 1024);
    let quarter = CAP_BYTES / 4 / 4; // muestras de 50 MiB; `vec![0.0; n]` es perezoso
    let mut q = MeetQueue::new();
    for i in 0..4 {
        q.push(seg(i, Channel::Others, quarter))
            .expect("cabe justo");
    }
    assert_eq!((q.pending(), q.bytes()), (4, CAP_BYTES));
    let dropped = q.push(seg(9, Channel::Me, 1)).expect_err("pasa del tope");
    assert_eq!(dropped.offset, secs(9));
    assert_eq!(
        (q.pending(), q.bytes()),
        (4, CAP_BYTES),
        "lo tirado no cuenta"
    );
    // Al sacar uno hay sitio otra vez.
    assert_eq!(q.pop().expect("pop").offset, secs(0));
    assert_eq!(q.bytes(), CAP_BYTES - quarter * 4);
    q.push(seg(10, Channel::Me, 1)).expect("ya cabe");
}

// ---- prueba real, solo en el PC durante una llamada de Meet en Edge (C1, R-4) ----

#[tokio::test]
#[ignore = "PC: DAYANA_TEST_EDGE=1 con una llamada real en Edge"]
async fn real_edge_target_gives_frames() {
    if std::env::var("DAYANA_TEST_EDGE").as_deref() != Ok("1") {
        return;
    }
    let out = RealRunner
        .run(pw_dump_spec().expect("pw-dump"), &CancellationToken::new())
        .await;
    let serial = edge_serial(&out.stdout)
        .expect("volcado")
        .expect("Edge debe estar emitiendo audio");
    let src = spawn_recorder(&pw_record_target(serial).expect("pw-record")).expect("lanzar");
    let (vad, frames) = scripted(&[]);
    let (tx, _rx) = mpsc::channel(64);
    let thread = ChannelThread::spawn(Channel::Others, Box::new(src), vad, Duration::ZERO, tx)
        .expect("hilo");
    tokio::time::sleep(secs(3)).await;
    thread.stop();
    assert!(
        frames.load(Ordering::SeqCst) > 0,
        "pw-record --target no dio tramas"
    );
}

// `RecordCommand` y `pw_record` se usan arriba; esto evita un aviso si una prueba cambia de forma.
const _: fn(&RecordCommand) = |_| {};
