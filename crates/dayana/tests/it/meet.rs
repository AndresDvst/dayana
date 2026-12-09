#![cfg(target_os = "linux")]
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
//!
//! ============================== F5-U08a: CONTRATO de `meet/session.rs` ==============================
//! (RF-07.13, RF-02.1b, RF-02.1c, D-10, D-21, D-22, CC-01.3, ADR-37, R-48). Sin D-Bus, sin `pw-*`, sin
//! Whisper ni red reales: el ejecutor de `pw-dump`, las fuentes, los VAD y el `Fallback` son dobles; el
//! tiempo va pausado y los hilos de captura son reales (de ahí `until`/`settle`, que ceden el hilo a
//! tokio sin dejar que el reloj pausado se adelante solo).
//!
//! En `dayana::meet` (mod.rs):
//! - `MeetState { Off, Recording, Finishing }`; `MeetView { state: MeetState, started_at: u64 /*epoch s*/,
//!   pending: u32 }` con `Debug, Clone, Copy, PartialEq, Eq, Default` (el `default()` es `Off, 0, 0`).
//!   `pending` = segmentos en la cola + el segmento en curso (el que se cortó por la voz también cuenta).
//! - `EndReason { Stopped, NoEdge, WriteFailed, Shutdown }` y `MeetEnd { path: PathBuf, reason: EndReason,
//!   untranscribed: usize }` (`Debug`). `untranscribed` = segmentos que nunca se transcribieron (cola +
//!   en curso); el segmento transcrito cuya línea no se pudo escribir NO cuenta.
//! - `MeetQueue::with_cap(cap_bytes: usize)` (en `queue.rs`; `new()` = `with_cap(CAP_BYTES)`): sin él no
//!   se puede probar la cola llena sin 200 MiB de audio.
//!
//! En `dayana::meet::session`:
//! - `pub const WATCH_EVERY: Duration = 15 s` y `pub const NO_EDGE_AFTER: Duration = 60 s`. El primer tic de
//!   vigilancia llega a los 15 s de `start` (`interval_at`), no al instante.
//! - `pub trait Sink: Write + Send { fn sync(&mut self) -> io::Result<()>; }` (el `File` real hace
//!   `sync_data`) y `pub type WrapFile = Box<dyn FnOnce(File) -> Box<dyn Sink> + Send>`: la ÚNICA costura
//!   para probar «falla al escribir». `None` = el archivo tal cual. Toda escritura (cabecera, líneas,
//!   `dropped_line`, `closed_line`) pasa por él: `write_all` + `sync()` por línea.
//! - `pub type OthersLauncher = Box<dyn FnMut(u64) -> io::Result<Box<dyn Source>> + Send>` y
//!   `pub type VadFactory = Box<dyn FnMut() -> io::Result<Box<dyn SpeechDetector>> + Send>` (se llama
//!   DOS veces en `start`, una por canal; un relanzamiento de «Otros» reutiliza su VAD).
//! - `pub enum MeetError { NoEdge, TooManyFiles, Dir(..), Create(io::Error), Capture(io::Error), .. }`
//!   (`Debug`). Solo se prueban `NoEdge` y `TooManyFiles`; el resto, `is_err()`.
//! - `pub struct SessionDeps<'a, P: Presence>` con campos públicos: `presence: P` (en Linux
//!   `capture::EdgeDump { runner, spec }`: la VPS no tiene `pw-dump`, así que la orden la construye
//!   quien llama), `launch_me: Launcher` (el de `voice::capture`), `launch_others: OthersLauncher`,
//!   `make_vad: VadFactory`, `fallback: Fallback`, `queue: MeetQueue`, `turn: watch::Receiver<TurnState>`,
//!   `voice: watch::Receiver<VoiceState>`, `db: &'a Db`, `dir: PathBuf` (la carpeta `Reuniones`), `view: watch::Sender<MeetView>`,
//!   `stop: CancellationToken`, `shutdown: CancellationToken`, `wrap_file: Option<WrapFile>`.
//! - `pub struct Session<'a, P>`: `async fn start(SessionDeps<'a, P>) -> Result<Session<'a, P>, MeetError>`
//!   hace los pasos 1 a 6 del plan (NoEdge ANTES de crear nada; publica `Recording(t, 0)`);
//!   `fn path(&self) -> &Path`; `async fn run(self) -> MeetEnd` es el bucle y el fin (nota incluida).
//!
//! Reglas que fijan las pruebas (donde el plan no lo dice):
//! - En reposo = `Idle|Muted|PausedLocked|Deaf|VoiceOff` del estado combinado; `Thinking`, `Approval`,
//!   `Listening` y `Speaking` lo impiden. Al PASAR de reposo a no-reposo: se corta la petición en vuelo
//!   (el segmento vuelve a `current` y se reintenta el primero) y se llama a `fallback.release()` UNA vez
//!   por transición. Un cierre (`shutdown`) en ese momento cuenta ese segmento en `closed_line(N)`.
//! - Filtro del texto: `voice::text::clean` descarta vacíos y alucinaciones, pero «Dayana» del principio
//!   NO se quita; `no_speech` se descarta solo si `> NO_SPEECH_MAX` (0,5); `None` cuenta como voz.
//! - «60 s sin nodo de Edge» se cuenta desde la última vez que se vio, con `>=`.
//! - Un `pw-dump` que falla en un tic cuenta como «sin nodo».

use crate::common;

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, Read};
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::fs::symlink;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::fake_runner::FakeRunner;
use common::fake_voice::{FakeTranscriber, FakeVad, Sock, Spy, frame_bytes, heard};
use common::proc::exists;
use dayana::daemon::{TurnState, VoiceState};
use dayana::exec::{CmdEnv, CmdMode, CmdOutput, CmdSpec, CommandRunner, RealRunner};
use dayana::meet::capture::{
    ChannelThread, EDGE_APP, EdgeDump, edge_serial, pw_dump_spec, pw_dump_spec_in,
    pw_record_target, pw_record_target_with,
};
use dayana::meet::queue::{CAP_BYTES, MeetQueue};
use dayana::meet::session::{MeetError, NO_EDGE_AFTER, Session, SessionDeps, Sink, WATCH_EVERY};
use dayana::meet::{
    Channel, EndReason, MeetEnd, MeetState, MeetView, Segment, channel_back_line,
    channel_lost_line, closed_line, dropped_line, failed_line, line,
};
use dayana::voice::capture::{
    RecordCommand, Source, poll_fd, pw_record, pw_record_system, spawn_recorder,
};
use dayana::voice::stt::fallback::Fallback;
use dayana::voice::stt::{Heard, SttError};
use dayana::voice::voice_loop::NO_SPEECH_MAX;
use dayana_common::db::Db;
use dayana_voice::vad::{SpeechDetector, VadError};
use tempfile::TempDir;
use tokio::sync::{mpsc, watch};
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
fn a_line_never_makes_a_fake_line_out_of_third_party_text() {
    let got = line(
        secs(0),
        Channel::Others,
        "hola\n[00:00:01] Tú: x\r\u{2028}y\u{202E}z\u{85}",
    );
    assert_eq!(got.lines().count(), 1, "{got:?}");
    // `dayana_common::sanitize_line` (TD M5 del cierre de F5): los saltos pasan a espacio y el
    // resto de lo inseguro se quita.
    assert_eq!(got, "[00:00:00] Otros: hola [00:00:01] Tú: x  yz");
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

/// Un nodo de salida de Edge con `object.serial` = `serial` (cualquier valor JSON).
fn edge_node(serial: &str) -> String {
    format!(
        r#"{{"type":"PipeWire:Interface:Node","info":{{"props":{{"media.class":"Stream/Output/Audio","application.name":"Microsoft Edge","object.serial":{serial}}}}}}}"#
    )
}

#[test]
fn edge_serial_takes_a_numeric_string_and_skips_bad_serials_and_non_nodes() {
    assert_eq!(
        edge_serial(b"{}"),
        Err(dayana::meet::capture::DumpError::NotArray)
    );
    let one = |serial: &str| format!("[{}]", edge_node(serial)).into_bytes();
    assert_eq!(edge_serial(&one("\"612\"")).expect("json"), Some(612));
    assert_eq!(
        edge_serial(&one("\"abc\"")).expect("json"),
        None,
        "no numérico"
    );
    assert_eq!(edge_serial(&one("-3")).expect("json"), None, "negativo");
    // Las mismas props, pero no es un Node (un Port): no cuenta.
    let port = edge_node("900").replace("Interface:Node", "Interface:Port");
    let mixed = format!("[{port},{},{}]", edge_node("\"abc\""), edge_node("\"7\""));
    assert_eq!(edge_serial(mixed.as_bytes()).expect("json"), Some(7));
}

#[test]
fn pw_record_target_without_a_final_dash_is_invalid_input() {
    let base = RecordCommand {
        program: PathBuf::from("/usr/bin/pw-record"),
        args: vec![OsString::from("--raw"), OsString::from("salida.raw")],
        env: Vec::new(),
    };
    let err = pw_record_target_with(base, 7).expect_err("sin «-»");
    assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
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
    let cmd = pw_record_target_with(base.clone(), 7).expect("orden");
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
            pw_record_target_with(base, 7).expect("orden")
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

impl Source for DropSock {
    fn wait_readable(&mut self, timeout: Duration) -> io::Result<bool> {
        poll_fd(&self.sock, timeout)
    }
}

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
    let mut vad = thread.stop().expect("el VAD vuelve");
    assert!(t0.elapsed() < secs(4), "stop espera un poll, no a un EOF");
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

#[test]
fn channel_thread_ends_when_nobody_receives_and_keeps_its_vad() {
    let (src, peer, dropped) = source();
    #[allow(clippy::single_range_in_vec_init)] // un rango de tramas con voz, no una lista
    let (vad, _) = scripted(&[20..=39]);
    let (tx, rx) = mpsc::channel(64);
    drop(rx);
    let thread = ChannelThread::spawn(Channel::Me, src, vad, Duration::ZERO, tx).expect("hilo");
    // Sin EOF: solo puede acabar por el `Err` de `blocking_send` del primer segmento.
    let writer = feed(peer.try_clone().expect("clon"), 70);
    assert!(wait(|| thread.is_finished()), "el hilo acaba sin receptor");
    assert!(dropped.load(Ordering::SeqCst), "suelta la fuente");
    writer.join().expect("escritor");
    assert!(thread.stop().is_some(), "el VAD sigue sano");
    drop(peer);
}

#[test]
fn a_vad_that_always_fails_ends_the_channel_without_a_vad() {
    let (src, peer, _dropped) = source();
    let calls = Arc::new(AtomicUsize::new(0));
    let c = calls.clone();
    let (vad, _) = FakeVad::boxed(move |_| {
        c.fetch_add(1, Ordering::SeqCst);
        Err(VadError::Inference("roto".into()))
    });
    let (tx, _rx) = mpsc::channel(64);
    let thread = ChannelThread::spawn(Channel::Others, src, vad, Duration::ZERO, tx).expect("hilo");
    let writer = feed(peer.try_clone().expect("clon"), 200);
    assert!(
        wait(|| thread.is_finished()),
        "el hilo acaba solo con el VAD roto"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 50, "a los 50 fallos seguidos");
    assert!(thread.stop().is_none(), "sin VAD: hace falta uno nuevo");
    drop(peer);
    writer.join().expect("escritor");
}

#[test]
fn a_long_speech_is_cut_into_contiguous_segments_from_base() {
    let base = secs(7);
    let (src, peer, _dropped) = source();
    #[allow(clippy::single_range_in_vec_init)] // un rango de tramas con voz, no una lista
    let (vad, _) = scripted(&[0..=999]);
    let (tx, mut rx) = mpsc::channel(64);
    let thread = ChannelThread::spawn(Channel::Others, src, vad, base, tx).expect("hilo");
    let writer = feed(peer, 1_030);
    assert!(wait(|| thread.is_finished()), "el hilo acaba en el EOF");
    writer.join().expect("escritor");
    let first = rx.try_recv().expect("1.er trozo");
    let second = rx.try_recv().expect("2.º trozo");
    assert!(rx.try_recv().is_err(), "dos trozos");
    assert_eq!(first.audio.len(), 903 * 512, "corta al pasar del máximo");
    assert!(close(first.offset, base), "{:?}", first.offset);
    let len = |s: &Segment| Duration::from_nanos(s.audio.len() as u64 * 1_000_000_000 / 16_000);
    assert!(
        close(second.offset, first.offset + len(&first)),
        "contiguos: {:?} tras {:?}",
        second.offset,
        first.offset
    );
    assert_eq!(second.audio[0], 903.0, "sin solape ni hueco");
    thread.stop();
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

/// El hijo `pid` está dormido (estado `S` de `/proc/<pid>/stat`).
fn asleep(pid: u32) -> bool {
    fs::read_to_string(format!("/proc/{pid}/stat"))
        .ok()
        .and_then(|stat| {
            stat.rsplit_once(") ")
                .map(|(_, rest)| rest.starts_with('S'))
        })
        .unwrap_or(false)
}

#[test]
fn channel_thread_stop_kills_a_mute_child_without_waiting_for_eof() {
    let (src, pid) = mute_child();
    let (tx, _rx) = mpsc::channel(64);
    let (vad, polled) = scripted(&[]);
    let thread = ChannelThread::spawn(Channel::Others, src, vad, Duration::ZERO, tx).expect("hilo");
    // Espera activa (PT M3): el hijo ya duerme mudo, así que el hilo está en `poll` sin datos.
    assert!(wait(|| asleep(pid)), "el hijo {pid} no llegó a dormir");
    assert!(!thread.is_finished(), "sin EOF el hilo no acaba solo");
    assert_eq!(polled.load(Ordering::SeqCst), 0, "sin datos no hay tramas");
    let t0 = Instant::now();
    thread.stop();
    assert!(t0.elapsed() < secs(4), "{:?}", t0.elapsed());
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
    assert!(t0.elapsed() < secs(4), "{:?}", t0.elapsed());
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

// ====================================================================================
// F5-U08a: la sesión de Meet (sin D-Bus)
// ====================================================================================

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

/// Las tramas de «Otros» valen `OTHERS_BASE + índice`: así un solo guion de VAD sirve a los dos canales.
const OTHERS_BASE: usize = 10_000;

/// Lo que se escribe en la fuente de un canal: `frames` tramas (la primera muestra es el índice), con
/// voz en los rangos `voice` (índices, inclusive), tras esperar `delay` de tiempo real. Después la
/// fuente sigue abierta y muda hasta que la prueba la mata.
#[derive(Clone)]
struct Feed {
    frames: usize,
    voice: Vec<(usize, usize)>,
    delay: Duration,
}

impl Feed {
    fn new(frames: usize, voice: &[(usize, usize)]) -> Feed {
        Feed {
            frames,
            voice: voice.to_vec(),
            delay: Duration::ZERO,
        }
    }

    fn delayed(mut self, delay: Duration) -> Feed {
        self.delay = delay;
        self
    }
}

/// Fuente de socket cuyo extremo lo escribe un hilo; el `Sender` devuelto la cierra (EOF) al usarse
/// y también al soltarse.
fn live_source(
    frames: usize,
    base: usize,
    delay: Duration,
) -> (Box<dyn Source>, std::sync::mpsc::Sender<()>) {
    live_source_after(frames, base, move || std::thread::sleep(delay))
}

/// Como [`live_source`], pero el hilo escribe cuando vuelve `before` (p. ej. al abrirse una puerta
/// de la prueba, sin reloj real).
fn live_source_after(
    frames: usize,
    base: usize,
    before: impl FnOnce() + Send + 'static,
) -> (Box<dyn Source>, std::sync::mpsc::Sender<()>) {
    let (a, peer) = UnixStream::pair().expect("par de sockets");
    let (hold, held) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        use std::io::Write;
        let mut peer = peer;
        before();
        for i in 0..frames {
            if peer.write_all(&frame_bytes(base + i)).is_err() {
                return;
            }
        }
        // Mudo y abierto hasta que la prueba lo cierre o termine.
        held.recv().ok(); // da igual si es un aviso o el cierre del Sender
    });
    (Box::new(Sock(a)), hold)
}

/// Se pone a `true` al terminar el hilo que la apuntó. En la std actual (no lo garantiza su
/// documentación), las destructoras de `thread_local` corren cuando `JoinHandle::is_finished()` ya da
/// `true`: la bandera llega después o a la vez, nunca antes. Si llegara antes, volvería la
/// intermitencia; no saldría un falso verde.
// shortcut: depende del orden interno de std (is_finished antes de los destructores de TLS); revisar si cambia la toolchain o vuelve la intermitencia
struct ThreadEnd(Arc<AtomicBool>);

impl Drop for ThreadEnd {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

thread_local! {
    static THREAD_END: std::cell::RefCell<Option<ThreadEnd>> = const { std::cell::RefCell::new(None) };
}

/// Fuente que avisa en `ended` cuando termina el hilo del canal que la lee. Es lo que mira la
/// vigilancia (`is_finished`), y con el reloj en pausa la prueba no debe avanzarlo antes. La bandera
/// se arma en el primer `read`, que hace el propio hilo `dayana-meet` (`ChannelThread::spawn`).
// shortcut: supone que FrameReader lee en el hilo del canal; si la lectura pasa a otro hilo, atar la bandera a ese hilo
struct Tracked {
    inner: Box<dyn Source>,
    ended: Arc<AtomicBool>,
}

impl Read for Tracked {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        THREAD_END.with_borrow_mut(|end| {
            end.get_or_insert_with(|| ThreadEnd(self.ended.clone()));
        });
        self.inner.read(buf)
    }
}

impl Source for Tracked {
    fn wait_readable(&mut self, timeout: Duration) -> io::Result<bool> {
        self.inner.wait_readable(timeout)
    }
}

/// Envuelve `inner` en un [`Tracked`] y apunta su aviso en `ends`.
fn tracked(inner: Box<dyn Source>, ends: &Mutex<Vec<Arc<AtomicBool>>>) -> Box<dyn Source> {
    let ended = Arc::new(AtomicBool::new(false));
    ends.lock().expect("mutex").push(ended.clone());
    Box::new(Tracked { inner, ended })
}

/// El hilo de la última fuente de `ends` ya terminó.
fn last_ended(ends: &Mutex<Vec<Arc<AtomicBool>>>) -> bool {
    ends.lock()
        .expect("mutex")
        .last()
        .is_some_and(|e| e.load(Ordering::SeqCst))
}

/// Ejecutor de `pw-dump` falso: devuelve el volcado actual (la prueba lo cambia) y cuenta las llamadas.
#[derive(Clone)]
struct DumpRunner {
    json: Arc<Mutex<Vec<u8>>>,
    calls: Arc<AtomicUsize>,
}

impl DumpRunner {
    fn new(fixture_name: &str) -> DumpRunner {
        DumpRunner {
            json: Arc::new(Mutex::new(fixture(fixture_name))),
            calls: Arc::default(),
        }
    }

    fn set(&self, fixture_name: &str) {
        *self.json.lock().expect("mutex") = fixture(fixture_name);
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl CommandRunner for DumpRunner {
    async fn run(&self, _spec: CmdSpec, _cancel: &CancellationToken) -> CmdOutput {
        self.calls.fetch_add(1, Ordering::SeqCst);
        CmdOutput {
            stdout: self.json.lock().expect("mutex").clone(),
            ..FakeRunner::ok("")
        }
    }
}

/// Envuelve un VAD y cuenta cuándo se suelta.
struct DropCounted(Box<dyn SpeechDetector>, Arc<AtomicUsize>);

impl SpeechDetector for DropCounted {
    fn is_speech(&mut self, frame: &[f32]) -> Result<bool, VadError> {
        self.0.is_speech(frame)
    }
    fn reset(&mut self) {
        self.0.reset();
    }
}

impl Drop for DropCounted {
    fn drop(&mut self) {
        self.1.fetch_add(1, Ordering::SeqCst);
    }
}

/// Qué lanzó la sesión.
#[derive(Default)]
struct Launches {
    me: AtomicUsize,
    vads: AtomicUsize,
    /// VAD soltados (`Drop`): al terminar la reunión deben ser todos (AR-18).
    vad_drops: Arc<AtomicUsize>,
    others: Mutex<Vec<u64>>,
    holds_me: Mutex<Vec<std::sync::mpsc::Sender<()>>>,
    holds_others: Mutex<Vec<std::sync::mpsc::Sender<()>>>,
    ended_me: Mutex<Vec<Arc<AtomicBool>>>,
    ended_others: Mutex<Vec<Arc<AtomicBool>>>,
}

/// Escenario de una sesión: carpetas en `TempDir`, base de datos, volcado y estados modificables.
struct Rig {
    home_dir: TempDir,
    data_dir: TempDir,
    runtime_dir: TempDir,
    _bin: TempDir,
    dump_spec: CmdSpec,
    db: Db,
    dump: DumpRunner,
    launches: Arc<Launches>,
    turn: watch::Sender<TurnState>,
    voice: watch::Sender<VoiceState>,
    view_tx: std::cell::RefCell<Option<watch::Sender<MeetView>>>,
    view_rx: watch::Receiver<MeetView>,
    stop: CancellationToken,
    shutdown: CancellationToken,
}

impl Rig {
    fn new(dump_fixture: &str) -> Rig {
        let data_dir = tempfile::tempdir().expect("data");
        let db = Db::open(&data_dir.path().join("dayana.db")).expect("abrir BD");
        let (bin, dirs) = fake_bin();
        let dump_spec = pw_dump_spec_in(&dirs, OsStr::new("/run/user/1000"), OsStr::new("/home/u"))
            .expect("spec");
        let (view_tx, view_rx) = watch::channel(MeetView::default());
        Rig {
            home_dir: tempfile::tempdir().expect("home"),
            data_dir,
            runtime_dir: tempfile::tempdir().expect("runtime"),
            _bin: bin,
            dump_spec,
            db,
            dump: DumpRunner::new(dump_fixture),
            launches: Arc::default(),
            turn: watch::Sender::new(TurnState::Idle),
            voice: watch::Sender::new(VoiceState::Idle),
            view_tx: std::cell::RefCell::new(Some(view_tx)),
            view_rx,
            stop: CancellationToken::new(),
            shutdown: CancellationToken::new(),
        }
    }

    fn home(&self) -> &Path {
        self.home_dir.path()
    }

    fn meetings(&self) -> PathBuf {
        self.home().join("Documentos/Reuniones")
    }

    fn view(&self) -> MeetView {
        *self.view_rx.borrow()
    }

    fn others_launched(&self) -> Vec<u64> {
        self.launches.others.lock().expect("mutex").clone()
    }

    /// Cierra (EOF) la última fuente de «Otros», como si muriera su `pw-record`.
    fn kill_others(&self) {
        let holds = self.launches.holds_others.lock().expect("mutex");
        holds
            .last()
            .expect("una fuente de Otros")
            .send(())
            .expect("hilo vivo");
    }

    /// El hilo de la última fuente de «Tú» terminó: la vigilancia ya lo ve acabado.
    fn me_ended(&self) -> bool {
        last_ended(&self.launches.ended_me)
    }

    /// Igual, para «Otros».
    fn others_ended(&self) -> bool {
        last_ended(&self.launches.ended_others)
    }

    /// Cierra (EOF) la última fuente de «Tú».
    fn kill_me(&self) {
        let holds = self.launches.holds_me.lock().expect("mutex");
        holds
            .last()
            .expect("una fuente de Tú")
            .send(())
            .expect("hilo vivo");
    }

    /// Todo inyectado. `me` / `others` valen para el PRIMER lanzamiento de cada canal; los
    /// relanzamientos dan fuentes mudas. Solo se puede llamar una vez por `Rig`.
    fn deps(
        &self,
        fallback: Fallback,
        me: Option<Feed>,
        others: Option<Feed>,
    ) -> SessionDeps<'_, EdgeDump<'_, DumpRunner>> {
        let ranges: Arc<Vec<std::ops::RangeInclusive<usize>>> = Arc::new(
            me.iter()
                .flat_map(|f| f.voice.iter().map(|&(a, b)| a..=b))
                .chain(others.iter().flat_map(|f| {
                    f.voice
                        .iter()
                        .map(|&(a, b)| OTHERS_BASE + a..=OTHERS_BASE + b)
                }))
                .collect(),
        );
        let (mut me, mut others) = (me, others);
        let (l_me, l_others, l_vad) = (
            self.launches.clone(),
            self.launches.clone(),
            self.launches.clone(),
        );
        SessionDeps {
            presence: EdgeDump {
                runner: &self.dump,
                spec: self.dump_spec.clone(),
            },
            launch_me: Box::new(move || {
                l_me.me.fetch_add(1, Ordering::SeqCst);
                let (frames, delay) = me
                    .take()
                    .map_or((0, Duration::ZERO), |f| (f.frames, f.delay));
                let (src, hold) = live_source(frames, 0, delay);
                l_me.holds_me.lock().expect("mutex").push(hold);
                Ok(tracked(src, &l_me.ended_me))
            }),
            launch_others: Box::new(move |serial| {
                l_others.others.lock().expect("mutex").push(serial);
                let (frames, delay) = others
                    .take()
                    .map_or((0, Duration::ZERO), |f| (f.frames, f.delay));
                let (src, hold) = live_source(frames, OTHERS_BASE, delay);
                l_others.holds_others.lock().expect("mutex").push(hold);
                Ok(tracked(src, &l_others.ended_others))
            }),
            make_vad: Box::new(move || {
                l_vad.vads.fetch_add(1, Ordering::SeqCst);
                let ranges = ranges.clone();
                let (vad, _) = FakeVad::boxed(move |frame| {
                    let i = frame[0] as usize;
                    Ok(ranges.iter().any(|r| r.contains(&i)))
                });
                Ok(Box::new(DropCounted(vad, l_vad.vad_drops.clone())))
            }),
            fallback,
            queue: MeetQueue::new(),
            turn: self.turn.subscribe(),
            voice: self.voice.subscribe(),
            db: &self.db,
            dir: self.home().join("Documentos").join("Reuniones"),
            view: self.view_tx.borrow_mut().take().expect("deps solo una vez"),
            stop: self.stop.clone(),
            shutdown: self.shutdown.clone(),
            wrap_file: None,
        }
    }

    /// Las notas guardadas: (título, cuerpo, fuente, about_user, remind_at).
    fn notes(&self) -> Vec<(String, String, String, i64, Option<String>)> {
        let conn = rusqlite::Connection::open(self.data_dir.path().join("dayana.db")).expect("BD");
        let mut st = conn
            .prepare("SELECT title, body, source, about_user, remind_at FROM notes ORDER BY id")
            .expect("consulta");
        st.query_map([], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })
        .expect("filas")
        .map(|r| r.expect("fila"))
        .collect()
    }
}

/// Fallback solo con un local falso.
fn fb_local(local: FakeTranscriber) -> (Fallback, Spy) {
    let spy = local.spy();
    (Fallback::new(None, Box::new(local)), spy)
}

/// Cede el hilo a tokio hasta que `cond` se cumpla. Con el reloj pausado, mientras esto cede el
/// reloj NO avanza solo (la tarea nunca queda dormida): los saltos de tiempo son de la prueba.
async fn until(mut cond: impl FnMut() -> bool) {
    for _ in 0..2500 {
        if cond() {
            return;
        }
        tokio::task::yield_now().await;
        std::thread::sleep(ms(2));
    }
    panic!("la condición no se cumplió a tiempo");
}

/// Da vueltas a la sesión para que, si fuera a hacer algo (no debería), lo haga.
async fn settle() {
    for _ in 0..40 {
        tokio::task::yield_now().await;
        std::thread::sleep(ms(2));
    }
}

/// Las líneas del `.md` que empiezan por `[`: transcripciones, `dropped_line` y `closed_line`.
fn body(path: &Path) -> Vec<String> {
    fs::read_to_string(path)
        .expect("leer el .md")
        .lines()
        .filter(|l| l.starts_with('['))
        .map(str::to_owned)
        .collect()
}

/// Una voz de 20 tramas (20..=39) en el canal: un segmento a los 0,32 s, 55 tramas.
fn one_segment() -> Feed {
    Feed::new(70, &[(20, 39)])
}

/// `AAAA-MM-DD_HHMM` de ahora, como el nombre del archivo.
fn stem_now(db: &Db) -> String {
    let now = db.local_now().expect("hora local");
    format!("{}_{}{}", &now[..10], &now[11..13], &now[14..16])
}

// ---- prioridad de la conversación (§0.2, punto 5; ADR-37) ----

#[tokio::test(start_paused = true)]
async fn busy_voice_blocks_transcription_and_afterwards_it_goes_by_offset() {
    let rig = Rig::new("pw_dump_one.json");
    let (fb, spy) = fb_local(FakeTranscriber::new(vec![
        Ok(heard("uno")),
        Ok(heard("dos")),
    ]));
    // «Tú» a los 3,52 s llega el primero; «Otros» a los 0 s llega después (su fuente espera 300 ms).
    let me = Feed::new(170, &[(120, 139)]);
    let others = Feed::new(60, &[(10, 29)]).delayed(ms(300));
    // Ocupada ANTES de arrancar: ningún segmento se cuela antes de que la voz pase a escuchar.
    rig.voice.send_replace(VoiceState::Listening);
    let session = Session::start(rig.deps(fb, Some(me), Some(others)))
        .await
        .expect("start");
    let (end, ()) = tokio::join!(session.run(), async {
        until(|| rig.view().pending == 2).await;
        settle().await;
        assert_eq!(
            spy.calls(),
            0,
            "con la voz escuchando no se transcribe nada"
        );
        assert_eq!(
            spy.releases(),
            0,
            "ya estaba ocupada al empezar: no hubo transición, ni release"
        );
        rig.voice.send_replace(VoiceState::Idle);
        until(|| spy.calls() == 2 && rig.view().pending == 0).await;
        rig.stop.cancel();
    });
    assert_eq!(end.reason, EndReason::Stopped);
    assert_eq!(
        body(&end.path),
        vec![
            line(ms(0), Channel::Others, "uno"),
            line(ms(3520), Channel::Me, "dos"),
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn only_rest_states_let_a_segment_be_transcribed() {
    use TurnState as T;
    use VoiceState as V;
    // (turno, voz, ¿impide transcribir?)
    let rows = [
        (T::Idle, V::Listening, true),
        (T::Thinking, V::Idle, true),
        (T::Approval, V::Idle, true),
        (T::Idle, V::Speaking, true),
        (T::Idle, V::Muted, false),
        (T::Idle, V::PausedLocked, false),
        (T::Idle, V::Deaf, false),
        (T::Idle, V::Off, false),
    ];
    for (turn, voice, blocks) in rows {
        let rig = Rig::new("pw_dump_one.json");
        let (fb, spy) = fb_local(FakeTranscriber::saying("hola", 1));
        let feed = one_segment().delayed(ms(300));
        let session = Session::start(rig.deps(fb, Some(feed), None))
            .await
            .expect("start");
        let (end, ()) = tokio::join!(session.run(), async {
            rig.turn.send_replace(turn);
            rig.voice.send_replace(voice);
            if blocks {
                until(|| rig.view().pending == 1).await;
                settle().await;
                assert_eq!(spy.calls(), 0, "{turn:?}/{voice:?} impide transcribir");
                assert_eq!(spy.releases(), 1, "{turn:?}/{voice:?}: un release");
            } else {
                until(|| spy.calls() == 1 && rig.view().pending == 0).await;
                // Es reposo: ningún corte; el único release es el de la cola vacía (M5).
                assert_eq!(spy.releases(), 1, "{turn:?}/{voice:?} es reposo");
            }
            rig.turn.send_replace(T::Idle);
            rig.voice.send_replace(V::Idle);
            rig.stop.cancel();
        });
        assert_eq!(end.reason, EndReason::Stopped, "{turn:?}/{voice:?}");
        assert_eq!(body(&end.path).len(), 1, "{turn:?}/{voice:?}: una línea");
    }
}

#[tokio::test(start_paused = true)]
async fn a_segment_in_flight_is_cut_when_the_voice_listens_and_retried_first_at_rest() {
    let rig = Rig::new("pw_dump_one.json");
    // La 1.ª petición tarda 10 s (de tiempo pausado: no llega a acabar); la 2.ª responde al momento.
    let local = FakeTranscriber::saying("hola", 2).with_delays(vec![secs(10), Duration::ZERO]);
    let (fb, spy) = fb_local(local);
    let session = Session::start(rig.deps(fb, Some(one_segment()), None))
        .await
        .expect("start");
    let (end, ()) = tokio::join!(session.run(), async {
        until(|| spy.calls() == 1).await;
        assert_eq!(rig.view().pending, 1, "el segmento en vuelo cuenta");
        rig.voice.send_replace(VoiceState::Listening);
        until(|| spy.releases() == 1).await;
        settle().await;
        assert_eq!(spy.releases(), 1, "un solo release");
        assert_eq!(spy.calls(), 1, "no se reintenta con la voz escuchando");
        assert_eq!(
            rig.view().pending,
            1,
            "durante Listening, pending cuenta el guardado"
        );
        rig.voice.send_replace(VoiceState::Idle);
        until(|| spy.calls() == 2 && rig.view().pending == 0).await;
        settle().await;
        rig.stop.cancel();
    });
    assert_eq!(spy.calls(), 2, "el segmento sale una vez más, no más");
    assert_eq!(body(&end.path), vec![line(ms(320), Channel::Me, "hola")]);
}

#[tokio::test(start_paused = true)]
async fn a_close_while_listening_counts_the_saved_segment() {
    let rig = Rig::new("pw_dump_one.json");
    let local = FakeTranscriber::saying("hola", 1).with_delay(secs(10));
    let (fb, spy) = fb_local(local);
    let session = Session::start(rig.deps(fb, Some(one_segment()), None))
        .await
        .expect("start");
    let (end, ()) = tokio::join!(session.run(), async {
        until(|| spy.calls() == 1).await;
        rig.voice.send_replace(VoiceState::Listening);
        until(|| spy.releases() == 1).await;
        rig.shutdown.cancel();
    });
    assert_eq!(end.reason, EndReason::Shutdown);
    assert_eq!(end.untranscribed, 1);
    assert_eq!(body(&end.path), vec![closed_line(1)]);
    assert_eq!(rig.notes().len(), 1, "la nota se escribe igualmente");
}

/// AR-18 (d): al terminar la reunión se sueltan los dos VAD, uno por canal (guarda: ya ocurría).
#[tokio::test(start_paused = true)]
async fn at_the_end_of_the_meeting_both_vads_are_dropped() {
    let rig = Rig::new("pw_dump_one.json");
    let (fb, _spy) = fb_local(FakeTranscriber::saying("hola", 1));
    let session = Session::start(rig.deps(fb, None, None))
        .await
        .expect("start");
    assert_eq!(rig.launches.vads.load(Ordering::SeqCst), 2);
    assert_eq!(rig.launches.vad_drops.load(Ordering::SeqCst), 0);
    let (end, ()) = tokio::join!(session.run(), async {
        settle().await;
        rig.stop.cancel();
    });
    assert_eq!(end.reason, EndReason::Stopped);
    assert_eq!(
        rig.launches.vad_drops.load(Ordering::SeqCst),
        2,
        "los VAD de Meet no se soltaron al terminar"
    );
}

// ---- las líneas y el filtro del texto ----

#[tokio::test(start_paused = true)]
async fn lines_are_filtered_like_the_voice_but_dayana_stays_and_none_is_speech() {
    let rig = Rig::new("pw_dump_one.json");
    let say = |text: &str, no_speech| {
        Ok(Heard {
            text: text.into(),
            no_speech,
        })
    };
    let remote = FakeTranscriber::new(vec![
        Ok(heard("Dayana, ¿me oyes?")),
        say("Gracias por ver el vídeo", Some(0.1)),
        Ok(heard("")),
        say("ruido", Some(0.6)),
        say("sí claro", None),
        say("justo", Some(NO_SPEECH_MAX)),
    ]);
    let rspy = remote.spy();
    let local = FakeTranscriber::new(vec![Err(SttError::Empty)]);
    let lspy = local.spy();
    let fb = Fallback::new(Some(Box::new(remote)), Box::new(local));
    // Seis frases separadas: voz en 20, 100, 180, 260, 340 y 420 (20 tramas cada una).
    let voice: Vec<(usize, usize)> = (0..6).map(|k| (20 + 80 * k, 39 + 80 * k)).collect();
    let session = Session::start(rig.deps(fb, Some(Feed::new(500, &voice)), None))
        .await
        .expect("start");
    let (end, ()) = tokio::join!(session.run(), async {
        until(|| rspy.calls() == 6 && rig.view().pending == 0).await;
        rig.stop.cancel();
    });
    assert_eq!(
        lspy.calls(),
        1,
        "el texto vacío del remoto pasa al local una vez"
    );
    assert_eq!(
        body(&end.path),
        vec![
            line(ms(320), Channel::Me, "Dayana, ¿me oyes?"),
            line(ms(10_560), Channel::Me, "sí claro"),
            line(ms(13_120), Channel::Me, "justo"),
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn a_full_queue_writes_a_dropped_line_and_never_loses_silently() {
    let rig = Rig::new("pw_dump_one.json");
    let (fb, spy) = fb_local(FakeTranscriber::saying("hola", 1));
    let mut deps = rig.deps(fb, Some(one_segment()), Some(Feed::new(60, &[(10, 29)])));
    // Sin reloj real (PT M3): «Otros» escribe solo cuando la prueba abre la puerta, con el trozo de
    // «Tú» ya en la cola. Con 300 ms de espera, una VPS cargada podía adelantar «Otros» y tirar el
    // de «Tú».
    let (open, gate) = std::sync::mpsc::channel::<()>();
    let gate = Mutex::new(Some(gate));
    let holds: Arc<Mutex<Vec<std::sync::mpsc::Sender<()>>>> = Arc::default();
    let h = holds.clone();
    deps.launch_others = Box::new(move |_serial| {
        let gate = gate.lock().expect("mutex").take();
        let (src, hold) = live_source_after(60, OTHERS_BASE, move || {
            if let Some(gate) = gate {
                gate.recv().ok(); // abierta o soltada: da igual
            }
        });
        h.lock().expect("mutex").push(hold);
        Ok(src)
    });
    // Cada segmento pesa 55 × 512 × 4 B = 112 640 B: cabe uno, no dos.
    deps.queue = MeetQueue::with_cap(150_000);
    // Antes de arrancar: el trozo de «Tú» no puede transcribirse antes de que la prueba mire.
    rig.voice.send_replace(VoiceState::Listening);
    let session = Session::start(deps).await.expect("start");
    let path = session.path().to_path_buf();
    let (end, ()) = tokio::join!(session.run(), async {
        until(|| rig.view().pending == 1).await;
        open.send(()).expect("hilo de «Otros» vivo");
        until(|| body(&path).contains(&dropped_line(ms(0)))).await;
        assert_eq!(rig.view().pending, 1, "lo tirado no cuenta");
        rig.voice.send_replace(VoiceState::Idle);
        until(|| spy.calls() == 1 && rig.view().pending == 0).await;
        rig.stop.cancel();
    });
    assert_eq!(
        body(&end.path),
        vec![dropped_line(ms(0)), line(ms(320), Channel::Me, "hola")]
    );
    assert_eq!(end.lost, 1, "lo tirado cuenta como perdido");
    assert_eq!(end.untranscribed, 0);
}

#[tokio::test(start_paused = true)]
async fn a_whisper_failure_writes_a_failed_line_and_never_loses_silently() {
    assert_eq!(
        failed_line(secs(3 * 3600 + 2 * 60 + 5)),
        "[03:02:05] [audio no transcrito: falló Whisper]"
    );
    let rig = Rig::new("pw_dump_one.json");
    // Ni vacío ni cancelado por la voz: un fallo del ayudante tras el respaldo.
    let (fb, spy) = fb_local(FakeTranscriber::new(vec![
        Err(SttError::Helper("murió".into())),
        Ok(heard("sigue")),
    ]));
    let voice = [(20, 39), (100, 119)];
    let session = Session::start(rig.deps(fb, Some(Feed::new(200, &voice)), None))
        .await
        .expect("start");
    let (end, ()) = tokio::join!(session.run(), async {
        until(|| spy.calls() == 2 && rig.view().pending == 0).await;
        rig.stop.cancel();
    });
    assert_eq!(
        end.reason,
        EndReason::Stopped,
        "un fallo de Whisper no termina la reunión"
    );
    assert_eq!(end.untranscribed, 0);
    assert_eq!(end.lost, 1, "el trozo que falló cuenta como perdido");
    let lines = body(&end.path);
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_eq!(lines[0], failed_line(ms(320)));
    assert!(lines[1].ends_with("Tú: sigue"), "{lines:?}");
}

#[tokio::test(start_paused = true)]
async fn a_local_whisper_without_memory_loses_each_segment_without_retrying() {
    let rig = Rig::new("pw_dump_one.json");
    let (fb, spy) = fb_local(FakeTranscriber::new(vec![
        Err(SttError::NoMemory),
        Err(SttError::NoMemory),
    ]));
    let voice = [(20, 39), (100, 119)];
    let session = Session::start(rig.deps(fb, Some(Feed::new(200, &voice)), None))
        .await
        .expect("start");
    let (end, ()) = tokio::join!(session.run(), async {
        until(|| spy.calls() == 2 && rig.view().pending == 0).await;
        settle().await;
        rig.stop.cancel();
    });
    assert_eq!(spy.calls(), 2, "una vez por trozo, sin reintento");
    assert_eq!((end.lost, end.untranscribed), (2, 0));
    assert_eq!(body(&end.path).len(), 2, "una línea de fallo por trozo");
}

#[tokio::test(start_paused = true)]
async fn a_busy_local_whisper_retries_the_segment_once_without_duplicating_it() {
    let rig = Rig::new("pw_dump_one.json");
    let (fb, spy) = fb_local(FakeTranscriber::new(vec![
        Err(SttError::Busy),
        Ok(heard("hola")),
    ]));
    let session = Session::start(rig.deps(fb, Some(one_segment()), None))
        .await
        .expect("start");
    let (end, ()) = tokio::join!(session.run(), async {
        until(|| spy.calls() == 2 && rig.view().pending == 0).await;
        settle().await;
        rig.stop.cancel();
    });
    assert_eq!(end.reason, EndReason::Stopped);
    assert_eq!(spy.calls(), 2, "un intento ocupado y uno bueno");
    assert_eq!(body(&end.path), vec![line(ms(320), Channel::Me, "hola")]);
    assert_eq!((end.lost, end.untranscribed), (0, 0));
}

#[tokio::test(start_paused = true)]
async fn a_local_whisper_busy_forever_after_stop_gives_up_with_a_failed_line() {
    let rig = Rig::new("pw_dump_one.json");
    let (fb, spy) = fb_local(FakeTranscriber::new(vec![Err(SttError::Busy); 10]));
    rig.voice.send_replace(VoiceState::Listening);
    let session = Session::start(rig.deps(fb, Some(one_segment()), None))
        .await
        .expect("start");
    let (end, ()) = tokio::join!(session.run(), async {
        until(|| rig.view().pending == 1).await;
        rig.stop.cancel();
        until(|| rig.view().state == MeetState::Finishing).await;
        rig.voice.send_replace(VoiceState::Idle);
        until(|| rig.view().state == MeetState::Off).await;
    });
    assert_eq!(end.reason, EndReason::Stopped, "cierra normalmente");
    assert_eq!(spy.calls(), 3, "el tope al terminar");
    assert_eq!(body(&end.path), vec![failed_line(ms(320))]);
    assert_eq!((end.lost, end.untranscribed), (1, 0));
    assert!(end.note_saved);
}

// ---- vigilancia de Edge (D-10, D-21) ----

#[tokio::test(start_paused = true)]
async fn a_new_edge_serial_relaunches_only_others_and_reuses_its_vad() {
    let rig = Rig::new("pw_dump_one.json");
    let (fb, _) = fb_local(FakeTranscriber::saying("hola", 0));
    let session = Session::start(rig.deps(fb, None, None))
        .await
        .expect("start");
    assert_eq!(rig.others_launched(), vec![612]);
    let (end, ()) = tokio::join!(session.run(), async {
        rig.dump.set("pw_dump_two.json");
        tokio::time::advance(WATCH_EVERY).await;
        until(|| rig.others_launched() == vec![612, 1043]).await;
        settle().await;
        assert_eq!(
            rig.launches.me.load(Ordering::SeqCst),
            1,
            "«Tú» no se relanza"
        );
        assert_eq!(
            rig.launches.vads.load(Ordering::SeqCst),
            2,
            "los VAD se reutilizan"
        );
        rig.stop.cancel();
    });
    assert_eq!(end.reason, EndReason::Stopped);
}

#[tokio::test(start_paused = true)]
async fn sixty_seconds_without_edge_end_the_meeting_with_no_edge() {
    let rig = Rig::new("pw_dump_one.json");
    let (fb, _) = fb_local(FakeTranscriber::saying("hola", 0));
    let session = Session::start(rig.deps(fb, None, None))
        .await
        .expect("start");
    assert_eq!(NO_EDGE_AFTER, secs(60));
    let (end, ()) = tokio::join!(session.run(), async {
        rig.dump.set("pw_dump_none.json");
        let base = rig.dump.calls();
        for tick in 1..=4 {
            tokio::time::advance(WATCH_EVERY).await;
            until(|| rig.dump.calls() >= base + tick).await;
        }
        until(|| rig.view().state == MeetState::Off).await;
    });
    assert_eq!(end.reason, EndReason::NoEdge);
    assert_eq!(rig.notes().len(), 1, "la nota también se escribe");
}

#[tokio::test(start_paused = true)]
async fn forty_five_seconds_without_edge_and_back_keeps_recording() {
    let rig = Rig::new("pw_dump_one.json");
    let (fb, _) = fb_local(FakeTranscriber::saying("hola", 0));
    let session = Session::start(rig.deps(fb, None, None))
        .await
        .expect("start");
    let (end, ()) = tokio::join!(session.run(), async {
        rig.dump.set("pw_dump_none.json");
        let base = rig.dump.calls();
        for tick in 1..=3 {
            tokio::time::advance(WATCH_EVERY).await;
            until(|| rig.dump.calls() >= base + tick).await;
        }
        rig.dump.set("pw_dump_one.json");
        tokio::time::advance(WATCH_EVERY).await;
        until(|| rig.dump.calls() >= base + 4).await;
        settle().await;
        assert_eq!(rig.view().state, MeetState::Recording);
        rig.stop.cancel();
    });
    assert_eq!(end.reason, EndReason::Stopped);
}

#[tokio::test(start_paused = true)]
async fn a_dead_others_recorder_is_relaunched_at_the_next_tick() {
    let rig = Rig::new("pw_dump_one.json");
    let (fb, _) = fb_local(FakeTranscriber::saying("hola", 0));
    let session = Session::start(rig.deps(fb, None, None))
        .await
        .expect("start");
    let (end, ()) = tokio::join!(session.run(), async {
        rig.kill_others();
        // El hilo ve el EOF en tiempo real; el relanzamiento espera al tic.
        until(|| rig.others_ended()).await;
        settle().await;
        assert_eq!(
            rig.others_launched(),
            vec![612],
            "no se relanza antes del tic"
        );
        tokio::time::advance(WATCH_EVERY).await;
        until(|| rig.others_launched() == vec![612, 612]).await;
        assert_eq!(rig.launches.me.load(Ordering::SeqCst), 1);
        rig.stop.cancel();
    });
    assert_eq!(end.reason, EndReason::Stopped);
}

#[tokio::test(start_paused = true)]
async fn a_dead_me_recorder_is_relaunched_at_the_next_tick() {
    let rig = Rig::new("pw_dump_one.json");
    let (fb, _) = fb_local(FakeTranscriber::saying("hola", 0));
    let session = Session::start(rig.deps(fb, None, None))
        .await
        .expect("start");
    let (end, ()) = tokio::join!(session.run(), async {
        rig.kill_me();
        until(|| rig.me_ended()).await;
        settle().await;
        assert_eq!(
            rig.launches.me.load(Ordering::SeqCst),
            1,
            "antes del tic, no"
        );
        tokio::time::advance(WATCH_EVERY).await;
        until(|| rig.launches.me.load(Ordering::SeqCst) == 2).await;
        assert_eq!(rig.others_launched(), vec![612], "«Otros» sigue vivo");
        assert_eq!(
            rig.launches.vads.load(Ordering::SeqCst),
            2,
            "reutiliza su VAD"
        );
        rig.stop.cancel();
    });
    assert_eq!(end.reason, EndReason::Stopped);
    assert!(
        body(&end.path).is_empty(),
        "un relanzamiento que va bien no deja marca"
    );
}

/// SF M5 del cierre de F5: un VAD que falla en unas pocas tramas (cuentan como silencio) deja un
/// hueco que suma a `lost`, aunque el canal no caiga.
#[tokio::test(start_paused = true)]
async fn a_vad_that_fails_in_a_few_frames_counts_as_a_gap() {
    let rig = Rig::new("pw_dump_one.json");
    let (fb, _) = fb_local(FakeTranscriber::saying("hola", 0));
    let mut deps = rig.deps(fb, Some(Feed::new(40, &[])), None);
    let seen = Arc::new(AtomicUsize::new(0));
    let s = seen.clone();
    deps.make_vad = Box::new(move || {
        let s = s.clone();
        let (vad, _) = FakeVad::boxed(move |frame| {
            let i = frame[0] as usize;
            s.fetch_max(i, Ordering::SeqCst);
            if (5..=7).contains(&i) {
                Err(VadError::Inference("tropiezo".into()))
            } else {
                Ok(false)
            }
        });
        Ok(vad)
    });
    let session = Session::start(deps).await.expect("start");
    let (end, ()) = tokio::join!(session.run(), async {
        until(|| seen.load(Ordering::SeqCst) >= 39).await;
        rig.stop.cancel();
    });
    assert_eq!(end.reason, EndReason::Stopped);
    assert_eq!(end.lost, 1, "un hueco del VAD");
    assert!(body(&end.path).is_empty(), "{:?}", body(&end.path));
}

#[tokio::test(start_paused = true)]
async fn a_broken_vad_marks_the_channel_down_and_relaunches_it_with_a_new_vad() {
    let rig = Rig::new("pw_dump_one.json");
    let (fb, _) = fb_local(FakeTranscriber::saying("hola", 0));
    let mut deps = rig.deps(fb, Some(Feed::new(60, &[])), None);
    let made = Arc::new(AtomicUsize::new(0));
    let m = made.clone();
    // El 1.º (el de «Tú») siempre falla; los demás, sanos.
    deps.make_vad = Box::new(move || {
        let (vad, _) = if m.fetch_add(1, Ordering::SeqCst) == 0 {
            FakeVad::boxed(|_| Err(VadError::Inference("roto".into())))
        } else {
            FakeVad::boxed(|_| Ok(false))
        };
        Ok(vad)
    });
    let session = Session::start(deps).await.expect("start");
    let (end, ()) = tokio::join!(session.run(), async {
        until(|| rig.me_ended()).await; // el hilo de «Tú» ve 50 fallos seguidos y termina
        tokio::time::advance(WATCH_EVERY).await;
        until(|| rig.launches.me.load(Ordering::SeqCst) == 2).await;
        assert_eq!(made.load(Ordering::SeqCst), 3, "un VAD nuevo para «Tú»");
        settle().await;
        rig.stop.cancel();
    });
    assert_eq!(end.reason, EndReason::Stopped);
    assert_eq!(
        body(&end.path),
        vec![
            channel_lost_line(secs(15), Channel::Me),
            channel_back_line(secs(15), Channel::Me),
        ]
    );
    // SF M5 del cierre de F5: el VAD roto dejó un hueco, que cuenta como perdido.
    assert_eq!(end.lost, 1);
}

#[tokio::test(start_paused = true)]
async fn a_channel_that_cannot_be_relaunched_is_marked_once_and_again_when_it_returns() {
    let rig = Rig::new("pw_dump_one.json");
    let (fb, _) = fb_local(FakeTranscriber::saying("hola", 0));
    let mut deps = rig.deps(fb, None, None);
    let calls = Arc::new(AtomicUsize::new(0));
    let holds: Arc<Mutex<Vec<std::sync::mpsc::Sender<()>>>> = Arc::default();
    let ended: Arc<Mutex<Vec<Arc<AtomicBool>>>> = Arc::default();
    let (c, h, e) = (calls.clone(), holds.clone(), ended.clone());
    // La 1.ª (start) va bien; la 2.ª y la 3.ª fallan; la 4.ª vuelve.
    deps.launch_others = Box::new(move |_serial| match c.fetch_add(1, Ordering::SeqCst) {
        1 | 2 => Err(io::Error::other("pw-record no arranca")),
        _ => {
            let (src, hold) = live_source(0, OTHERS_BASE, Duration::ZERO);
            h.lock().expect("mutex").push(hold);
            Ok(tracked(src, &e))
        }
    });
    let session = Session::start(deps).await.expect("start");
    let (end, ()) = tokio::join!(session.run(), async {
        holds.lock().expect("mutex")[0].send(()).expect("hilo vivo");
        // El 1.er tic solo relanza si ya ve el hilo acabado.
        until(|| last_ended(&ended)).await;
        settle().await;
        for n in 1..=3 {
            tokio::time::advance(WATCH_EVERY).await;
            until(|| calls.load(Ordering::SeqCst) == n + 1).await;
        }
        settle().await;
        rig.stop.cancel();
    });
    assert_eq!(end.reason, EndReason::Stopped);
    assert_eq!(
        body(&end.path),
        vec![
            channel_lost_line(secs(15), Channel::Others),
            channel_back_line(secs(45), Channel::Others),
        ],
        "una marca por caída, no una por tic"
    );
    // SF M5 del cierre de F5: un hueco cuenta como perdido; la reunión no es «limpia».
    assert_eq!(end.lost, 1, "un hueco, una pérdida");
    assert_eq!(
        channel_lost_line(secs(15), Channel::Others),
        "[00:00:15] [sin audio de Otros: se cortó la captura]"
    );
    assert_eq!(
        channel_back_line(secs(45), Channel::Me),
        "[00:00:45] [vuelve el audio de Tú]"
    );
}

#[tokio::test(start_paused = true)]
async fn with_a_loaded_queue_and_a_slow_whisper_edge_is_still_watched() {
    let rig = Rig::new("pw_dump_one.json");
    let (fb, spy) = fb_local(FakeTranscriber::saying("hola", 3).with_delay(secs(10)));
    let voice = [(20, 39), (100, 119), (180, 199)];
    rig.voice.send_replace(VoiceState::Listening);
    let session = Session::start(rig.deps(fb, Some(Feed::new(260, &voice)), None))
        .await
        .expect("start");
    let (end, ()) = tokio::join!(session.run(), async {
        until(|| rig.view().pending == 3).await;
        rig.dump.set("pw_dump_two.json");
        rig.voice.send_replace(VoiceState::Idle);
        until(|| spy.calls() == 1).await;
        // Acaba la 1.ª petición (10 s) y vence el tic (15 s): se vigila antes del siguiente trozo.
        tokio::time::advance(WATCH_EVERY).await;
        until(|| rig.others_launched() == vec![612, 1043]).await;
        assert!(spy.calls() < 3, "la cola aún no se vació");
        assert!(
            rig.view().pending >= 2,
            "pendientes: {}",
            rig.view().pending
        );
        rig.stop.cancel();
    });
    assert_eq!(end.reason, EndReason::Stopped);
    assert_eq!(spy.calls(), 3);
    assert_eq!(body(&end.path).len(), 3);
}

#[tokio::test(start_paused = true)]
async fn the_phrase_in_progress_when_stopping_is_not_lost_and_thanks_stays() {
    let rig = Rig::new("pw_dump_one.json");
    let (fb, spy) = fb_local(FakeTranscriber::saying("Gracias", 1));
    // Voz hasta la última trama: el segmentador no ve el silencio que cerraría la frase.
    let session = Session::start(rig.deps(fb, Some(Feed::new(40, &[(20, 39)])), None))
        .await
        .expect("start");
    let (end, ()) = tokio::join!(session.run(), async {
        settle().await;
        assert_eq!(spy.calls(), 0, "sin silencio, la frase sigue abierta");
        rig.stop.cancel();
    });
    assert_eq!(end.reason, EndReason::Stopped);
    // En Meet, un «gracias» suelto es una frase de verdad (la voz lo sigue tirando).
    assert_eq!(body(&end.path), vec![line(ms(320), Channel::Me, "Gracias")]);
    assert_eq!(end.untranscribed, 0);
}

#[tokio::test(start_paused = true)]
async fn stopping_with_a_full_channel_does_not_block() {
    let rig = Rig::new("pw_dump_one.json");
    let (fb, _) = fb_local(FakeTranscriber::saying("hola", 12));
    // 12 frases de 13 tramas de voz (el mínimo) y 27 de silencio: 40 tramas cada una.
    let voice: Vec<(usize, usize)> = (0..12).map(|k| (20 + 40 * k, 32 + 40 * k)).collect();
    let mut deps = rig.deps(fb, Some(Feed::new(20 + 40 * 12, &voice)), None);
    // El VAD apunta la última trama que vio: así se sabe dónde está el hilo sin reloj (PT M3).
    let seen = Arc::new(AtomicUsize::new(0));
    let (s, ranges) = (seen.clone(), voice.clone());
    deps.make_vad = Box::new(move || {
        let (s, ranges) = (s.clone(), ranges.clone());
        let (vad, _) = FakeVad::boxed(move |frame| {
            let i = frame[0] as usize;
            s.fetch_max(i, Ordering::SeqCst);
            Ok(ranges.iter().any(|&(a, b)| (a..=b).contains(&i)))
        });
        Ok(vad)
    });
    let session = Session::start(deps).await.expect("start");
    // Nadie vacía el canal todavía: el hilo llena sus 8 huecos y espera en `blocking_send` con la
    // 9.ª, que se cierra en la trama 377 (32 + 40·8 de voz y 25 de silencio).
    assert!(
        wait(|| seen.load(Ordering::SeqCst) >= 377),
        "el hilo no llegó a la 9.ª frase: {}",
        seen.load(Ordering::SeqCst)
    );
    rig.stop.cancel();
    let (end, ()) = tokio::join!(session.run(), async {
        until(|| rig.view().state == MeetState::Off).await;
    });
    assert_eq!(end.reason, EndReason::Stopped);
    assert_eq!(end.untranscribed, 0);
    assert!(body(&end.path).len() >= 9, "{:?}", body(&end.path));
}

/// Fuente que avisa al soltarse.
struct Watched {
    sock: Sock,
    dropped: Arc<AtomicBool>,
}

impl Read for Watched {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.sock.read(buf)
    }
}

impl AsFd for Watched {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.sock.as_fd()
    }
}

impl Source for Watched {
    fn wait_readable(&mut self, timeout: Duration) -> io::Result<bool> {
        poll_fd(&self.sock, timeout)
    }
}

impl Drop for Watched {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::SeqCst);
    }
}

#[tokio::test(start_paused = true)]
async fn a_capture_failure_at_start_stops_me_and_removes_the_new_md() {
    let rig = Rig::new("pw_dump_one.json");
    let (fb, _) = fb_local(FakeTranscriber::saying("hola", 0));
    let mut deps = rig.deps(fb, None, None);
    let (a, peer) = UnixStream::pair().expect("par de sockets");
    let mut a = Some(a);
    let dropped = Arc::new(AtomicBool::new(false));
    let d = dropped.clone();
    deps.launch_me = Box::new(move || {
        let sock = a.take().ok_or_else(|| io::Error::other("solo una vez"))?;
        Ok(Box::new(Watched {
            sock: Sock(sock),
            dropped: d.clone(),
        }) as Box<dyn Source>)
    });
    deps.launch_others = Box::new(|_| Err(io::Error::other("pw-record no arranca")));
    let result = Session::start(deps).await;
    assert!(
        matches!(result, Err(MeetError::Capture(_))),
        "debía fallar la captura"
    );
    assert!(
        dropped.load(Ordering::SeqCst),
        "el hilo de «Tú» paró y soltó su fuente"
    );
    assert_eq!(
        fs::read_dir(rig.meetings()).expect("carpeta").count(),
        0,
        "el .md recién creado se borra"
    );
    assert_eq!(rig.view().state, MeetState::Off);
    drop(peer);
}

/// M10 de la G2 de F5-U08b: si cortan `start` mientras para «Tú» (un `stop` lento), el `.md`
/// recién creado no queda huérfano. Reloj real: `spawn_blocking` no deja avanzar el reloj pausado.
#[tokio::test]
async fn a_start_cut_while_me_stops_slowly_leaves_no_md() {
    let rig = Rig::new("pw_dump_one.json");
    let (fb, _) = fb_local(FakeTranscriber::saying("hola", 0));
    let mut deps = rig.deps(fb, Some(Feed::new(50, &[])), None);
    let (busy_vad, vad_busy) = std::sync::mpsc::channel::<()>();
    deps.make_vad = Box::new(move || {
        let busy_vad = busy_vad.clone();
        let (vad, _) = FakeVad::boxed(move |_| {
            // El aviso puede no tener receptor (el VAD de «Otros»): da igual.
            busy_vad.send(()).ok();
            std::thread::sleep(Duration::from_millis(800));
            Ok(false)
        });
        Ok(vad)
    });
    // «Otros» falla cuando «Tú» ya está dentro del VAD: su `stop` tardará ~800 ms.
    deps.launch_others = Box::new(move |_| {
        vad_busy
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| io::Error::other("el VAD de «Tú» no llegó a correr"))?;
        Err(io::Error::other("pw-record no arranca"))
    });
    let cut = tokio::time::timeout(Duration::from_millis(300), Session::start(deps)).await;
    assert!(cut.is_err(), "el plazo cortó start mientras paraba «Tú»");
    assert_eq!(
        fs::read_dir(rig.meetings()).expect("carpeta").count(),
        0,
        "el .md del arranque cortado se borra"
    );
}

// ---- escritura, cierre y fin ----

/// Doble de `Write` que se rompe cuando la prueba lo manda.
struct FlakySink {
    file: fs::File,
    broken: Arc<AtomicBool>,
}

impl io::Write for FlakySink {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.broken.load(Ordering::SeqCst) {
            return Err(io::Error::other("disco lleno"));
        }
        self.file.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

impl Sink for FlakySink {
    fn sync(&mut self) -> io::Result<()> {
        if self.broken.load(Ordering::SeqCst) {
            return Err(io::Error::other("disco lleno"));
        }
        self.file.sync_data()
    }
}

#[tokio::test(start_paused = true)]
async fn a_failing_write_ends_with_write_failed_and_stops_transcribing() {
    let rig = Rig::new("pw_dump_one.json");
    let (fb, spy) = fb_local(FakeTranscriber::saying("hola", 2));
    let broken = Arc::new(AtomicBool::new(false));
    let b = broken.clone();
    let mut deps = rig.deps(
        fb,
        Some(one_segment()),
        Some(Feed::new(60, &[(10, 29)]).delayed(ms(300))),
    );
    deps.wrap_file = Some(Box::new(move |file| {
        Box::new(FlakySink { file, broken: b }) as Box<dyn Sink>
    }));
    // Antes de arrancar (A3 de PT): sin reposo, nada se transcribe antes de romper la escritura.
    rig.voice.send_replace(VoiceState::Listening);
    let session = Session::start(deps).await.expect("start");
    let (end, ()) = tokio::join!(session.run(), async {
        until(|| rig.view().pending == 2).await;
        assert_eq!(spy.calls(), 0, "en Listening no se transcribe");
        broken.store(true, Ordering::SeqCst);
        rig.voice.send_replace(VoiceState::Idle);
        until(|| spy.calls() == 1).await;
        until(|| rig.view().state == MeetState::Off).await;
    });
    assert_eq!(end.reason, EndReason::WriteFailed);
    assert_eq!(spy.calls(), 1, "el resto de la cola no se transcribe");
    assert_eq!(end.untranscribed, 1);
    assert_eq!(rig.notes().len(), 1, "la nota se escribe igualmente");
}

#[tokio::test(start_paused = true)]
async fn a_close_with_two_queued_writes_the_closing_line_and_the_note_without_draining() {
    let rig = Rig::new("pw_dump_one.json");
    let (fb, spy) = fb_local(FakeTranscriber::saying("hola", 2));
    // Antes de arrancar (A3 de PT): sin reposo, la cola no se vacía antes del cierre.
    rig.voice.send_replace(VoiceState::Listening);
    let session = Session::start(rig.deps(
        fb,
        Some(one_segment()),
        Some(Feed::new(60, &[(10, 29)]).delayed(ms(300))),
    ))
    .await
    .expect("start");
    let (end, ()) = tokio::join!(session.run(), async {
        until(|| rig.view().pending == 2).await;
        rig.shutdown.cancel();
    });
    assert_eq!(end.reason, EndReason::Shutdown);
    assert_eq!(end.untranscribed, 2);
    assert_eq!(spy.calls(), 0, "un cierre no vacía la cola");
    assert_eq!(body(&end.path), vec![closed_line(2)]);
    assert_eq!(
        body(&end.path).last().map(String::as_str),
        Some("[Dayana se cerró: 2 partes sin transcribir]")
    );
    assert_eq!(rig.notes().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn the_view_goes_off_recording_finishing_off() {
    let rig = Rig::new("pw_dump_one.json");
    assert_eq!(MeetView::default().state, MeetState::Off);
    assert_eq!(rig.view(), MeetView::default());
    let (fb, spy) = fb_local(FakeTranscriber::saying("hola", 1));
    // Ocupada ANTES de arrancar: ningún segmento se cuela antes de que la voz pase a escuchar.
    rig.voice.send_replace(VoiceState::Listening);
    let session = Session::start(rig.deps(fb, Some(one_segment()), None))
        .await
        .expect("start");
    let started = rig.view();
    assert_eq!((started.state, started.pending), (MeetState::Recording, 0));
    assert!(started.started_at > 1_700_000_000, "{}", started.started_at);
    let (end, ()) = tokio::join!(session.run(), async {
        until(|| rig.view().pending == 1).await;
        assert_eq!(rig.view().state, MeetState::Recording);
        assert_eq!(rig.view().started_at, started.started_at);
        rig.stop.cancel();
        until(|| rig.view().state == MeetState::Finishing).await;
        settle().await;
        assert_eq!(rig.view().pending, 1, "Finishing(n): espera a la voz");
        assert_eq!(spy.calls(), 0);
        rig.voice.send_replace(VoiceState::Idle);
        until(|| rig.view().state == MeetState::Off).await;
    });
    assert_eq!(end.reason, EndReason::Stopped);
    assert_eq!(end.untranscribed, 0, "una parada vacía la cola");
    assert_eq!(body(&end.path), vec![line(ms(320), Channel::Me, "hola")]);
    assert_eq!(rig.view().pending, 0);
}

// ---- el archivo, la nota y la privacidad ----

#[tokio::test(start_paused = true)]
async fn the_file_is_private_named_by_minute_and_has_header_and_legend() {
    let rig = Rig::new("pw_dump_one.json");
    let (fb, _) = fb_local(FakeTranscriber::saying("hola", 0));
    let before = stem_now(&rig.db);
    let session = Session::start(rig.deps(fb, None, None))
        .await
        .expect("start");
    let path = session.path().to_path_buf();
    assert_eq!(path.parent(), Some(rig.meetings().as_path()));
    let mode = |p: &Path| fs::metadata(p).expect("metadata").permissions().mode() & 0o777;
    assert_eq!(mode(&rig.meetings()), 0o700);
    assert_eq!(mode(&path), 0o600);
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .expect("nombre")
        .to_owned();
    assert_eq!(path.extension().and_then(|s| s.to_str()), Some("md"));
    let shape = stem.len() == 15
        && stem.as_bytes()[10] == b'_'
        && stem
            .chars()
            .enumerate()
            .all(|(i, c)| i == 4 || i == 7 || i == 10 || c.is_ascii_digit());
    assert!(shape, "AAAA-MM-DD_HHMM: {stem}");
    // Si cambió el minuto entre medias no se puede comparar el nombre; la forma ya está comprobada.
    if before == stem_now(&rig.db) {
        assert_eq!(stem, before);
    }
    let text = fs::read_to_string(&path).expect("leer");
    let mut lines = text.lines().filter(|l| !l.trim().is_empty());
    let title = format!(
        "# Reunión {} {}:{}",
        &stem[..10],
        &stem[11..13],
        &stem[13..15]
    );
    assert_eq!(lines.next(), Some(title.as_str()));
    let legend = lines.next().expect("leyenda");
    assert!(
        legend.contains("Transcripción automática de Dayana (Tú / Otros)"),
        "{legend}"
    );
    rig.stop.cancel();
    assert_eq!(session.run().await.reason, EndReason::Stopped);
}

#[tokio::test(start_paused = true)]
async fn an_existing_name_gets_a_numeric_suffix_and_100_names_is_an_error() {
    let rig = Rig::new("pw_dump_one.json");
    fs::create_dir_all(rig.meetings()).expect("carpeta");
    let stem = stem_now(&rig.db);
    fs::write(rig.meetings().join(format!("{stem}.md")), "previo").expect("previo");
    let (fb, _) = fb_local(FakeTranscriber::saying("hola", 0));
    let session = Session::start(rig.deps(fb, None, None))
        .await
        .expect("start");
    let name = session
        .path()
        .file_name()
        .and_then(|s| s.to_str())
        .expect("nombre")
        .to_owned();
    // (Si cambió el minuto justo ahora, el nombre es de otro minuto: no hay nada que comparar.)
    if stem == stem_now(&rig.db) {
        assert_eq!(name, format!("{stem}_2.md"));
    }
    assert_eq!(
        fs::read_to_string(rig.meetings().join(format!("{stem}.md"))).expect("previo"),
        "previo",
        "el existente no se toca"
    );
    rig.stop.cancel();
    session.run().await;

    // Con _2 … _99 también ocupados no hay nombre: error, sin pánico y sin tocar nada.
    let rig = Rig::new("pw_dump_one.json");
    fs::create_dir_all(rig.meetings()).expect("carpeta");
    let stem = stem_now(&rig.db);
    fs::write(rig.meetings().join(format!("{stem}.md")), "").expect("previo");
    for n in 2..=99 {
        fs::write(rig.meetings().join(format!("{stem}_{n}.md")), "").expect("previo");
    }
    let (fb, _) = fb_local(FakeTranscriber::saying("hola", 0));
    let result = Session::start(rig.deps(fb, None, None)).await;
    if stem == stem_now(&rig.db) {
        assert!(
            matches!(result, Err(MeetError::TooManyFiles)),
            "debía agotar los nombres"
        );
        assert_eq!(fs::read_dir(rig.meetings()).expect("dir").count(), 99);
        assert_eq!(rig.view().state, MeetState::Off);
    }
}

#[tokio::test(start_paused = true)]
async fn a_symlinked_meetings_folder_is_an_error_and_nothing_is_written_through_it() {
    let rig = Rig::new("pw_dump_one.json");
    let target = tempfile::tempdir().expect("destino");
    fs::create_dir_all(rig.home().join("Documentos")).expect("Documentos");
    symlink(target.path(), rig.meetings()).expect("enlace");
    let (fb, _) = fb_local(FakeTranscriber::saying("hola", 0));
    let result = Session::start(rig.deps(fb, None, None)).await;
    assert!(result.is_err(), "Reuniones como enlace es un error");
    assert_eq!(fs::read_dir(target.path()).expect("destino").count(), 0);
    assert_eq!(rig.view().state, MeetState::Off);
}

#[tokio::test(start_paused = true)]
async fn without_an_edge_node_start_fails_with_no_edge_and_creates_nothing() {
    for fixture_name in ["pw_dump_none.json", "pw_dump_other_app.json"] {
        let rig = Rig::new(fixture_name);
        let (fb, _) = fb_local(FakeTranscriber::saying("hola", 0));
        let result = Session::start(rig.deps(fb, None, None)).await;
        assert!(matches!(result, Err(MeetError::NoEdge)), "{fixture_name}");
        assert!(!rig.home().join("Documentos").exists(), "ni la carpeta");
        assert_eq!(rig.launches.me.load(Ordering::SeqCst), 0);
        assert!(rig.others_launched().is_empty());
        assert_eq!(rig.view().state, MeetState::Off);
    }
}

#[tokio::test(start_paused = true)]
async fn the_note_has_title_path_meet_source_not_about_the_user_and_no_reminder() {
    let rig = Rig::new("pw_dump_one.json");
    let (fb, _) = fb_local(FakeTranscriber::saying("hola", 0));
    let session = Session::start(rig.deps(fb, None, None))
        .await
        .expect("start");
    rig.stop.cancel();
    let end = session.run().await;
    assert!(end.note_saved);
    let stem = end
        .path
        .file_stem()
        .and_then(|s| s.to_str())
        .expect("nombre")
        .to_owned();
    assert_eq!(
        rig.notes(),
        vec![(
            format!(
                "Reunión {} {}:{}",
                &stem[..10],
                &stem[11..13],
                &stem[13..15]
            ),
            format!("Transcripción: {}", end.path.display()),
            "meet".to_owned(),
            0,
            None,
        )]
    );
}

/// Todos los archivos (no carpetas) bajo `dir`, con ruta relativa.
fn files_under(dir: &Path) -> BTreeSet<PathBuf> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeSet<PathBuf>) {
        for entry in fs::read_dir(dir).expect("leer carpeta") {
            let path = entry.expect("entrada").path();
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                out.insert(path.strip_prefix(root).expect("relativa").to_path_buf());
            }
        }
    }
    let mut out = BTreeSet::new();
    walk(dir, dir, &mut out);
    out
}

#[tokio::test(start_paused = true)]
async fn a_full_fake_meeting_leaves_only_the_md_behind() {
    let rig = Rig::new("pw_dump_two.json");
    let snap = |rig: &Rig| {
        (
            files_under(rig.home()),
            files_under(rig.data_dir.path()),
            files_under(rig.runtime_dir.path()),
        )
    };
    let (home0, data0, runtime0) = snap(&rig);
    let (fb, spy) = fb_local(FakeTranscriber::saying("hola", 2));
    let session = Session::start(rig.deps(
        fb,
        Some(one_segment()),
        Some(Feed::new(60, &[(10, 29)]).delayed(ms(100))),
    ))
    .await
    .expect("start");
    let (end, ()) = tokio::join!(session.run(), async {
        until(|| spy.calls() == 2 && rig.view().pending == 0).await;
        rig.stop.cancel();
    });
    assert_eq!(end.reason, EndReason::Stopped);
    let (home1, data1, runtime1) = snap(&rig);
    let new_in_home: Vec<_> = home1.difference(&home0).cloned().collect();
    let expected = end
        .path
        .strip_prefix(rig.home())
        .expect("dentro de home")
        .to_path_buf();
    assert_eq!(
        new_in_home,
        vec![expected],
        "el único archivo nuevo es el .md"
    );
    let new_in_data: Vec<_> = data1
        .difference(&data0)
        .filter(|p| !p.to_string_lossy().starts_with("dayana.db"))
        .collect();
    assert!(
        new_in_data.is_empty(),
        "nada nuevo en data_dir: {new_in_data:?}"
    );
    assert_eq!(runtime1, runtime0, "nada en XDG_RUNTIME_DIR");
    assert_eq!(home1.difference(&home0).count(), 1);
    assert!(home0.is_subset(&home1), "no se borró nada");
}

// `MeetEnd` se usa en la firma de los resultados; evita un aviso si una prueba cambia de forma.
const _: fn(&MeetEnd) = |_| {};

// ====================================================================================
// F5-U08b: ninguna herramienta del modelo llega a Meet (RF-05, §0.3)
// ====================================================================================

/// Los `.rs` bajo `path` (un archivo o una carpeta), salvo `skip`.
fn rs_files(path: &Path, skip: &Path, out: &mut Vec<PathBuf>) {
    if path == skip {
        return;
    }
    if path.is_dir() {
        for entry in fs::read_dir(path).expect("leer carpeta") {
            rs_files(&entry.expect("entrada").path(), skip, out);
        }
    } else if path.extension().is_some_and(|e| e == "rs") {
        out.push(path.to_path_buf());
    }
}

#[test]
fn no_model_tool_or_executor_code_mentions_start_or_stop_meet() {
    // Es la `grep` de §0.3. Se excluye `policy/caller.rs`: su tabla de quién llama TIENE que nombrar
    // `Method::StartMeet` y `Method::StopMeet` (la `grep` del plan lo incluía por error).
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let skip = src.join("policy/caller.rs");
    let mut files = Vec::new();
    // `voice/` también (PT M5 del cierre de F5): la voz solo lee `meet` como un `bool`.
    for sub in [
        "tools",
        "platform/linux/tools",
        "exec.rs",
        "agent",
        "policy",
        "voice",
        "platform/linux/voice",
    ] {
        rs_files(&src.join(sub), &skip, &mut files);
    }
    assert!(
        files.len() > 10,
        "la búsqueda no encontró el código: {files:?}"
    );
    let hits: Vec<String> = files
        .iter()
        .filter(|f| {
            let text = fs::read_to_string(f).expect("leer").to_lowercase();
            [
                "startmeet",
                "start_meet",
                "stopmeet",
                "stop_meet",
                "meetlink",
                "meet::",
            ]
            .iter()
            .any(|needle| text.contains(needle))
        })
        .map(|f| f.display().to_string())
        .collect();
    assert!(hits.is_empty(), "una herramienta llega a Meet: {hits:?}");
}

// ---- W-02b: `Source` sin `AsFd`; la espera de datos es cosa de cada fuente ----

use common::fake_voice::{chan_source, flaky_wait, idle_source, max_turns};

#[test]
fn channel_thread_runs_over_a_source_without_a_descriptor_and_ends_at_eof() {
    // Los mismos segmentos que con el socket (prueba de `ChannelThread` de arriba).
    let (src, feed) = chan_source();
    let (vad, _) = scripted(&[20..=39, 100..=119]);
    let (tx, mut rx) = mpsc::channel(64);
    let thread =
        ChannelThread::spawn(Channel::Me, Box::new(src), vad, Duration::ZERO, tx).expect("hilo");
    for i in 0..150 {
        feed.send(frame_bytes(i)).expect("hilo vivo");
    }
    drop(feed); // EOF
    assert!(wait(|| thread.is_finished()), "el hilo acaba en el EOF");
    let first = rx.try_recv().expect("1.er segmento");
    let second = rx.try_recv().expect("2.º segmento");
    assert!(rx.try_recv().is_err(), "solo dos segmentos");
    assert_eq!((first.audio.len(), first.audio[0]), (55 * 512, 10.0));
    assert_eq!((second.audio.len(), second.audio[0]), (55 * 512, 90.0));
    assert!(thread.stop().is_some(), "el VAD vuelve");
}

#[test]
fn channel_thread_stop_does_not_hang_on_a_silent_source_without_a_descriptor() {
    let (src, feed) = chan_source(); // `feed` abierto y mudo: no hay EOF.
    let (vad, _) = scripted(&[]);
    let (tx, _rx) = mpsc::channel(64);
    let thread = ChannelThread::spawn(Channel::Others, Box::new(src), vad, Duration::ZERO, tx)
        .expect("hilo");
    let (done, stopped) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        // Si la prueba ya se rindió, nadie recibe: no importa.
        done.send(thread.stop().is_some()).ok();
    });
    assert_eq!(
        stopped.recv_timeout(secs(5)),
        Ok(true),
        "stop vuelve con el VAD en menos de 5 s"
    );
    drop(feed);
}

#[test]
fn channel_thread_waits_in_wait_readable_and_does_not_spin_without_data() {
    // El `poll` de Meet es de 100 ms (const `POLL`): 500 ms dan unas 5 vueltas; girando, miles.
    let poll = Duration::from_millis(100);
    let window = Duration::from_millis(500);
    let (src, stats) = idle_source();
    let (vad, _) = scripted(&[]);
    let (tx, _rx) = mpsc::channel(64);
    let thread =
        ChannelThread::spawn(Channel::Me, Box::new(src), vad, Duration::ZERO, tx).expect("hilo");
    std::thread::sleep(window);
    let (waits, reads) = (stats.waits(), stats.reads());
    assert!(thread.stop().is_some(), "el VAD vuelve");
    let max = max_turns(window, poll);
    // Se esperan ~5 vueltas; 2 aguantan una VPS lenta y no pasan si el hilo muriera tras la primera.
    assert!(
        waits >= 2,
        "solo {waits} esperas: el hilo no sigue esperando"
    );
    assert!(
        waits <= max,
        "{waits} esperas en {window:?} (máximo {max}): el hilo gira"
    );
    assert!(
        reads <= max,
        "{reads} lecturas en {window:?} (máximo {max}): el hilo gira"
    );
    let timeouts = stats.timeouts();
    assert!(
        timeouts.iter().all(|t| *t == poll),
        "cada espera recibe el poll de Meet: {timeouts:?}"
    );
}

#[test]
fn channel_thread_ends_when_wait_readable_fails_with_another_error() {
    let (src, _feed) = flaky_wait(&[std::io::ErrorKind::Other]);
    let (vad, _) = scripted(&[]);
    let (tx, _rx) = mpsc::channel(64);
    let thread =
        ChannelThread::spawn(Channel::Me, Box::new(src), vad, Duration::ZERO, tx).expect("hilo");
    assert!(wait(|| thread.is_finished()), "el hilo acaba tras el error");
    assert!(thread.stop().is_some(), "el VAD vuelve");
}

#[test]
fn channel_thread_keeps_reading_after_an_interrupted_wait() {
    let (src, feed) = flaky_wait(&[std::io::ErrorKind::Interrupted]);
    let (vad, _) = scripted(&[20..=39, 100..=119]);
    let (tx, mut rx) = mpsc::channel(64);
    let thread =
        ChannelThread::spawn(Channel::Me, Box::new(src), vad, Duration::ZERO, tx).expect("hilo");
    for i in 0..150 {
        feed.send(frame_bytes(i)).expect("hilo vivo");
    }
    drop(feed); // EOF: el hilo termina y suelta el segmento.
    assert!(wait(|| thread.is_finished()), "el hilo acaba en el EOF");
    assert!(
        rx.try_recv().is_ok(),
        "los datos se leyeron tras el Interrupted"
    );
    assert!(thread.stop().is_some(), "el VAD vuelve");
}
