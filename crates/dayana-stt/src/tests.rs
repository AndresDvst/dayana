//! Pruebas del bucle y de las comprobaciones del modelo, con un motor falso y flujos en memoria.

use super::*;
use dayana_voice::stt_wire::{self, READY, Response, Status};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::PathBuf;
use std::rc::Rc;

// ---------- ayudantes ----------

/// Directorio temporal propio, borrado al terminar.
struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("dayana-stt-{tag}-{}", std::process::id()));
        fs::remove_dir_all(&dir).ok();
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
    fn file(&self, name: &str, mode: u32) -> PathBuf {
        let p = self.0.join(name);
        fs::write(&p, b"modelo falso").unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(mode)).unwrap();
        p
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).ok();
    }
}

type Script = VecDeque<Result<Vec<Segment>, String>>;

/// Motor falso: devuelve lo guardado, en orden, y anota cuántas muestras recibió.
struct FakeEngine {
    script: Script,
    seen: Rc<RefCell<Vec<usize>>>,
}
impl Engine for FakeEngine {
    fn transcribe(&mut self, samples: &[f32]) -> Result<Vec<Segment>, String> {
        self.seen.borrow_mut().push(samples.len());
        self.script
            .pop_front()
            .unwrap_or_else(|| Err("sin guion".into()))
    }
}

fn seg(text: &str, no_speech: f32) -> Segment {
    Segment {
        text: text.into(),
        no_speech,
    }
}

struct Outcome {
    code: u8,
    stdout: Vec<u8>,
    stderr: String,
    seen: Vec<usize>,
    /// Ruta que recibió la fábrica del motor, si llegó a llamarse.
    model_path: Option<PathBuf>,
    argv: Vec<String>,
}

fn args(model: &Path, threads: &str) -> Vec<String> {
    ["--model", model.to_str().unwrap(), "--threads", threads]
        .map(String::from)
        .to_vec()
}

fn run_with(argv: &[String], input: &[u8], script: Script) -> Outcome {
    let seen = Rc::new(RefCell::new(Vec::new()));
    let path = Rc::new(RefCell::new(None));
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let (seen2, path2) = (seen.clone(), path.clone());
    let code = run(
        argv,
        input,
        &mut out,
        &mut err,
        move |p: &Path, _threads| {
            *path2.borrow_mut() = Some(p.to_path_buf());
            Ok(FakeEngine {
                script,
                seen: seen2,
            })
        },
    );
    let seen = seen.borrow().clone();
    let model_path = path.borrow().clone();
    Outcome {
        code,
        stdout: out,
        stderr: String::from_utf8_lossy(&err).into_owned(),
        seen,
        model_path,
        argv: argv.to_vec(),
    }
}

/// Modelo válido (0600) en un directorio propio.
fn run_ok(tag: &str, input: &[u8], script: Script) -> Outcome {
    let dir = TempDir::new(tag);
    let model = dir.file("m.bin", 0o600);
    run_with(&args(&model, "2"), input, script)
}

fn requests(batches: &[&[f32]]) -> Vec<u8> {
    let mut v = Vec::new();
    for b in batches {
        stt_wire::write_request(&mut v, b).unwrap();
    }
    v
}

fn script(items: Vec<Result<Vec<Segment>, String>>) -> Script {
    items.into()
}

/// Separa `READY` del resto y lee todas las respuestas.
fn responses(stdout: &[u8]) -> Vec<Response> {
    assert_eq!(
        stdout.first(),
        Some(&READY),
        "el primer byte debe ser READY"
    );
    let mut rest = &stdout[1..];
    let mut v = Vec::new();
    while !rest.is_empty() {
        v.push(stt_wire::read_response(&mut rest).unwrap());
    }
    v
}

// ---------- argumentos ----------

fn assert_rejected_before_load(o: &Outcome) {
    assert_eq!(o.code, EXIT_SETUP);
    assert!(o.model_path.is_none(), "no debe cargarse el motor");
    assert!(o.stdout.is_empty(), "sin READY ni nada en stdout");
    assert!(!o.stderr.is_empty(), "debe explicar el fallo en stderr");
    // Ni la ruta completa ni su carpeta: solo el nombre del archivo.
    for a in o.argv.iter().filter(|a| a.contains('/')) {
        let parent = Path::new(a).parent().and_then(Path::to_str).unwrap_or("");
        assert!(
            !o.stderr.contains(a.as_str()),
            "ruta en stderr: {}",
            o.stderr
        );
        assert!(
            parent.len() <= 1 || !o.stderr.contains(parent),
            "carpeta en stderr: {}",
            o.stderr
        );
    }
}

fn strings(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

#[test]
fn unknown_or_repeated_arguments_are_rejected() {
    let dir = TempDir::new("args-rep");
    let model = dir.file("m.bin", 0o600);
    let m = model.to_str().unwrap();
    for argv in [
        vec!["--model", m, "--threads", "2", "--extra", "x"],
        vec!["--extra", "x", "--model", m, "--threads", "2"],
        vec!["--model", m, "--model", m, "--threads", "2"],
        vec!["--model", m, "--threads", "2", "--threads", "3"],
        vec!["--model", "--threads", "2"],
        vec!["--model", "--threads"],
        vec!["--model", m, "--threads", "--model"],
    ] {
        let o = run_with(&strings(&argv), b"", script(vec![]));
        assert_rejected_before_load(&o);
    }
}

#[test]
fn arguments_in_reverse_order_are_accepted() {
    let dir = TempDir::new("args-rev");
    let model = dir.file("m.bin", 0o600);
    let argv = strings(&["--threads", "2", "--model", model.to_str().unwrap()]);
    let o = run_with(&argv, b"", script(vec![]));
    assert_eq!(o.code, 0, "stderr: {}", o.stderr);
    assert!(o.model_path.is_some());
}

#[test]
fn missing_arguments_fail_with_message() {
    let dir = TempDir::new("args");
    let model = dir.file("m.bin", 0o600);
    let m = model.to_str().unwrap().to_string();
    let cases: Vec<Vec<String>> = vec![
        vec![],
        vec!["--model".into(), m.clone()],
        vec!["--threads".into(), "2".into()],
        vec!["--model".into()],
        vec!["--model".into(), m.clone(), "--threads".into()],
        vec![
            "--model".into(),
            m.clone(),
            "--threads".into(),
            "dos".into(),
        ],
        vec![
            "--model".into(),
            m,
            "--threads".into(),
            "2".into(),
            "--extra".into(),
        ],
    ];
    for argv in cases {
        assert_rejected_before_load(&run_with(&argv, b"", script(vec![])));
    }
}

#[test]
fn threads_out_of_range_fail() {
    let dir = TempDir::new("threads");
    let model = dir.file("m.bin", 0o600);
    for n in ["0", "5", "-1", "99999999999"] {
        assert_rejected_before_load(&run_with(&args(&model, n), b"", script(vec![])));
    }
}

#[test]
fn threads_1_to_4_are_accepted() {
    let dir = TempDir::new("threads-ok");
    let model = dir.file("m.bin", 0o600);
    for n in ["1", "2", "3", "4"] {
        let o = run_with(&args(&model, n), b"", script(vec![]));
        assert_eq!(o.code, 0, "--threads {n}");
    }
}

#[test]
fn the_engine_factory_receives_the_thread_count() {
    let dir = TempDir::new("threads-pass");
    let model = dir.file("m.bin", 0o600);
    let got = RefCell::new(0);
    let code = run(
        &args(&model, "3"),
        &b""[..],
        Vec::new(),
        Vec::new(),
        |_: &Path, t| {
            *got.borrow_mut() = t;
            Ok(FakeEngine {
                script: script(vec![]),
                seen: Rc::default(),
            })
        },
    );
    assert_eq!(code, 0);
    assert_eq!(*got.borrow(), 3);
}

#[test]
fn nonexistent_model_fails_without_leaking_the_full_path() {
    let dir = TempDir::new("nomodel");
    let missing = dir.0.join("no-existe.bin");
    let o = run_with(&args(&missing, "2"), b"", script(vec![]));
    assert_rejected_before_load(&o);
}

#[test]
fn engine_load_failure_exits_nonzero_without_ready() {
    let dir = TempDir::new("loadfail");
    let model = dir.file("m.bin", 0o600);
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = run(
        &args(&model, "2"),
        &b""[..],
        &mut out,
        &mut err,
        |_: &Path, _| -> Result<FakeEngine, String> { Err("modelo corrupto".into()) },
    );
    assert_eq!(code, EXIT_SETUP);
    assert!(out.is_empty());
    assert!(!err.is_empty());
}

// ---------- comprobaciones del modelo (condición 5 de SEC) ----------

#[test]
fn model_symlink_is_rejected() {
    let dir = TempDir::new("symlink");
    let real = dir.file("real.bin", 0o600);
    let link = dir.0.join("enlace.bin");
    symlink(&real, &link).unwrap();
    assert_rejected_before_load(&run_with(&args(&link, "2"), b"", script(vec![])));
}

#[test]
fn model_writable_by_group_or_others_is_rejected() {
    let dir = TempDir::new("perm");
    for (name, mode) in [("g.bin", 0o620), ("o.bin", 0o602), ("go.bin", 0o666)] {
        let model = dir.file(name, mode);
        assert_rejected_before_load(&run_with(&args(&model, "2"), b"", script(vec![])));
    }
}

#[test]
fn model_readable_by_group_and_others_is_accepted() {
    let dir = TempDir::new("perm-ok");
    let model = dir.file("m.bin", 0o644);
    let o = run_with(&args(&model, "2"), b"", script(vec![]));
    assert_eq!(o.code, 0);
}

#[test]
fn model_owned_by_another_user_is_rejected() {
    // /etc/passwd: regular, 0644 y pequeño; solo falla el dueño (root).
    if rustix::process::getuid().is_root() {
        eprintln!("se salta: como root, /etc/passwd es del usuario");
        return;
    }
    let passwd = Path::new("/etc/passwd");
    let o = run_with(&args(passwd, "2"), b"", script(vec![]));
    assert_rejected_before_load(&o);
    assert!(o.stderr.contains("es del uid"), "stderr: {}", o.stderr);
}

#[test]
fn model_fifo_is_rejected_without_hanging() {
    use rustix::fs::{CWD, FileType, Mode, mknodat};
    let dir = TempDir::new("fifo");
    let fifo = dir.0.join("m.bin");
    mknodat(CWD, &fifo, FileType::Fifo, Mode::from_raw_mode(0o600), 0).unwrap();
    let argv = args(&fifo, "2");
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let o = run_with(&argv, b"", script(vec![]));
        tx.send((o.code, o.model_path.is_none())).unwrap();
    });
    let (code, not_loaded) = rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("abrir un FIFO no debe colgarse");
    assert_eq!(code, EXIT_SETUP);
    assert!(not_loaded);
}

#[test]
fn model_fd_passed_to_the_engine_has_cloexec() {
    let dir = TempDir::new("cloexec");
    let model = dir.file("m.bin", 0o600);
    let flags = RefCell::new(None);
    let code = run(
        &args(&model, "2"),
        &b""[..],
        Vec::new(),
        Vec::new(),
        |p: &Path, _| {
            let n = p.strip_prefix("/proc/self/fd/").unwrap().to_str().unwrap();
            let info = fs::read_to_string(format!("/proc/self/fdinfo/{n}")).unwrap();
            let raw = info
                .lines()
                .find_map(|l| l.strip_prefix("flags:"))
                .unwrap()
                .trim();
            *flags.borrow_mut() = Some(u32::from_str_radix(raw, 8).unwrap());
            Ok(FakeEngine {
                script: script(vec![]),
                seen: Rc::default(),
            })
        },
    );
    assert_eq!(code, 0);
    let flags = flags.borrow().unwrap();
    assert_ne!(flags & 0o2_000_000, 0, "falta O_CLOEXEC: flags={flags:o}");
}

#[test]
fn model_directory_is_rejected() {
    let dir = TempDir::new("isdir");
    let sub = dir.0.join("sub");
    fs::create_dir(&sub).unwrap();
    fs::set_permissions(&sub, fs::Permissions::from_mode(0o700)).unwrap();
    assert_rejected_before_load(&run_with(&args(&sub, "2"), b"", script(vec![])));
}

#[test]
fn model_larger_than_1_gib_is_rejected_and_exactly_1_gib_accepted() {
    let dir = TempDir::new("size");
    let big = dir.file("grande.bin", 0o600);
    fs::OpenOptions::new()
        .write(true)
        .open(&big)
        .unwrap()
        .set_len((1 << 30) + 1)
        .unwrap();
    assert_rejected_before_load(&run_with(&args(&big, "2"), b"", script(vec![])));

    let edge = dir.file("justo.bin", 0o600);
    fs::OpenOptions::new()
        .write(true)
        .open(&edge)
        .unwrap()
        .set_len(1 << 30)
        .unwrap();
    assert_eq!(run_with(&args(&edge, "2"), b"", script(vec![])).code, 0);
}

#[test]
fn valid_model_is_loaded_through_proc_self_fd() {
    // El motor recibe `/proc/self/fd/<n>` (sin TOCTOU) y esa ruta sigue abierta durante la carga.
    let dir = TempDir::new("procfd");
    let model = dir.file("m.bin", 0o600);
    let len_seen = RefCell::new(None);
    let path_seen = RefCell::new(None);
    let code = run(
        &args(&model, "2"),
        &b""[..],
        Vec::new(),
        Vec::new(),
        |p: &Path, _| {
            *len_seen.borrow_mut() = fs::metadata(p).map(|m| m.len()).ok();
            *path_seen.borrow_mut() = Some(p.to_path_buf());
            Ok(FakeEngine {
                script: script(vec![]),
                seen: Rc::default(),
            })
        },
    );
    assert_eq!(code, 0);
    let p = path_seen.borrow().clone().unwrap();
    assert!(p.starts_with("/proc/self/fd/"), "ruta recibida: {p:?}");
    assert_eq!(*len_seen.borrow(), Some("modelo falso".len() as u64));
}

// ---------- bucle ----------

#[test]
fn ready_byte_precedes_the_first_response() {
    let o = run_ok(
        "ready",
        &requests(&[&[0.1, 0.2]]),
        script(vec![Ok(vec![seg("hola", 0.1)])]),
    );
    assert_eq!(o.code, 0);
    assert_eq!(o.stdout[0], READY);
    assert_eq!(responses(&o.stdout).len(), 1);
}

#[test]
fn ready_is_written_even_with_no_requests() {
    let o = run_ok("ready-only", b"", script(vec![]));
    assert_eq!(o.code, 0);
    assert_eq!(o.stdout, vec![READY]);
}

#[test]
fn two_consecutive_requests_get_two_responses() {
    let o = run_ok(
        "two",
        &requests(&[&[0.0; 3], &[0.0; 5]]),
        script(vec![Ok(vec![seg("uno", 0.1)]), Ok(vec![seg("dos", 0.2)])]),
    );
    assert_eq!(o.code, 0);
    assert_eq!(o.seen, vec![3, 5]);
    let r = responses(&o.stdout);
    assert_eq!(r.len(), 2);
    assert_eq!((r[0].status, r[0].text.as_str()), (Status::Ok, "uno"));
    assert_eq!((r[1].status, r[1].text.as_str()), (Status::Ok, "dos"));
}

#[test]
fn request_with_zero_samples_reaches_the_engine() {
    let o = run_ok("zero", &requests(&[&[]]), script(vec![Ok(vec![])]));
    assert_eq!(o.code, 0);
    assert_eq!(o.seen, vec![0]);
}

#[test]
fn no_speech_is_the_maximum_and_text_is_the_concatenation_of_segments() {
    let o = run_ok(
        "max",
        &requests(&[&[0.0]]),
        script(vec![Ok(vec![
            seg("hola ", 0.2),
            seg("mundo", 0.9),
            seg("!", 0.4),
        ])]),
    );
    let r = &responses(&o.stdout)[0];
    assert_eq!(r.status, Status::Ok);
    assert_eq!(r.text, "hola mundo!");
    assert_eq!(r.no_speech, 0.9);
}

#[test]
fn no_segments_means_empty_text_and_no_speech_1() {
    let o = run_ok("noseg", &requests(&[&[0.0]]), script(vec![Ok(vec![])]));
    let r = &responses(&o.stdout)[0];
    assert_eq!(r.status, Status::Ok);
    assert_eq!(r.text, "");
    assert_eq!(r.no_speech, 1.0);
}

#[test]
fn engine_failure_gives_status_1_and_the_loop_continues() {
    let o = run_ok(
        "fail",
        &requests(&[&[0.0], &[0.0]]),
        script(vec![
            Err("falló whisper".into()),
            Ok(vec![seg("sigo", 0.1)]),
        ]),
    );
    assert_eq!(o.code, 0, "un fallo del motor no termina el ayudante");
    let r = responses(&o.stdout);
    assert_eq!(r.len(), 2);
    assert_eq!(r[0].status, Status::Error);
    assert_eq!(r[0].text, "");
    assert_eq!((r[1].status, r[1].text.as_str()), (Status::Ok, "sigo"));
}

#[test]
fn text_over_the_wire_limit_becomes_status_1_and_is_not_leaked_to_stderr() {
    let long = "x".repeat(stt_wire::MAX_TEXT_BYTES + 1);
    let o = run_ok(
        "toolong",
        &requests(&[&[0.0], &[0.0]]),
        script(vec![Ok(vec![seg(&long, 0.1)]), Ok(vec![seg("ok", 0.1)])]),
    );
    assert_eq!(o.code, 0);
    let r = responses(&o.stdout);
    assert_eq!(r[0].status, Status::Error);
    assert_eq!(r[1].text, "ok");
    assert!(
        !o.stderr.contains("xxxx"),
        "stderr no lleva texto transcrito"
    );
}

#[test]
fn transcribed_text_is_never_written_to_stderr() {
    let o = run_ok(
        "nostderr",
        &requests(&[&[0.0], &[0.0]]),
        script(vec![
            Ok(vec![seg("secreto transcrito", 0.1)]),
            Err("falló".into()),
        ]),
    );
    assert!(!o.stderr.contains("secreto"), "stderr: {}", o.stderr);
}

#[test]
fn clean_eof_exits_with_zero() {
    let o = run_ok("eof", &requests(&[&[0.0]]), script(vec![Ok(vec![])]));
    assert_eq!(o.code, 0);
}

#[test]
fn out_of_limits_request_exits_nonzero_without_calling_the_engine() {
    let bad = ((stt_wire::MAX_SAMPLES + 1) as u32).to_le_bytes();
    let o = run_ok("oversize", &bad, script(vec![]));
    assert_eq!(o.code, EXIT_PROTOCOL);
    assert!(o.seen.is_empty());
    assert_eq!(
        o.stdout,
        vec![READY],
        "solo READY: no responde a una petición inválida"
    );
    assert!(!o.stderr.is_empty());
}

#[test]
fn max_samples_request_is_accepted() {
    let big = vec![0.0f32; stt_wire::MAX_SAMPLES];
    let o = run_ok("maxok", &requests(&[&big]), script(vec![Ok(vec![])]));
    assert_eq!(o.code, 0);
    assert_eq!(o.seen, vec![stt_wire::MAX_SAMPLES]);
}

#[test]
fn truncated_request_exits_nonzero() {
    let mut cut_samples = 3u32.to_le_bytes().to_vec();
    cut_samples.extend_from_slice(&[0, 0, 0]);
    for input in [vec![1u8, 0], cut_samples] {
        let o = run_ok("cut", &input, script(vec![]));
        assert_eq!(o.code, EXIT_PROTOCOL);
        assert!(o.seen.is_empty());
    }
}

#[test]
fn good_request_followed_by_a_cut_one_answers_the_first_then_fails() {
    let mut input = requests(&[&[0.0]]);
    input.extend_from_slice(&[9, 0]);
    let o = run_ok("good-cut", &input, script(vec![Ok(vec![seg("a", 0.1)])]));
    assert_eq!(o.code, EXIT_PROTOCOL);
    assert_eq!(responses(&o.stdout).len(), 1);
}

#[test]
fn stdout_write_failure_exits_nonzero() {
    struct Broken;
    impl Write for Broken {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("tubería rota"))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let dir = TempDir::new("broken");
    let model = dir.file("m.bin", 0o600);
    let code = run(
        &args(&model, "2"),
        &b""[..],
        Broken,
        Vec::new(),
        |_: &Path, _| {
            Ok(FakeEngine {
                script: script(vec![]),
                seen: Rc::default(),
            })
        },
    );
    assert_eq!(code, EXIT_PROTOCOL);
}

/// Acepta el primer `write` (READY) y falla en los siguientes.
struct FailsAfterFirst(bool);
impl Write for FailsAfterFirst {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.0 {
            return Err(std::io::Error::other("tubería rota"));
        }
        self.0 = true;
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn response_write_failure_exits_with_protocol_error() {
    let dir = TempDir::new("broken-resp");
    let model = dir.file("m.bin", 0o600);
    let mut err = Vec::new();
    let code = run(
        &args(&model, "2"),
        &requests(&[&[0.0]])[..],
        FailsAfterFirst(false),
        &mut err,
        |_: &Path, _| {
            Ok(FakeEngine {
                script: script(vec![Ok(vec![seg("secreto", 0.1)])]),
                seen: Rc::default(),
            })
        },
    );
    assert_eq!(code, EXIT_PROTOCOL);
    let err = String::from_utf8_lossy(&err);
    assert!(err.contains("tubería rota"), "stderr: {err}");
    assert!(!err.contains("secreto"));
}

#[test]
fn stdin_read_error_exits_with_protocol_error() {
    struct BrokenIn;
    impl Read for BrokenIn {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("stdin roto"))
        }
    }
    let dir = TempDir::new("broken-in");
    let model = dir.file("m.bin", 0o600);
    let mut out = Vec::new();
    let code = run(
        &args(&model, "2"),
        BrokenIn,
        &mut out,
        Vec::new(),
        |_: &Path, _| {
            Ok(FakeEngine {
                script: script(vec![]),
                seen: Rc::default(),
            })
        },
    );
    assert_eq!(code, EXIT_PROTOCOL);
    assert_eq!(out, vec![READY]);
}

// ---------- `respond` ----------

fn assert_error_response(r: &Response) {
    assert_eq!(r.status, Status::Error);
    assert_eq!(r.no_speech, 1.0);
    assert_eq!(r.text, "");
}

#[test]
fn respond_text_limit_is_exactly_max_text_bytes() {
    let mut err = Vec::new();
    let max = "a".repeat(MAX_TEXT_BYTES);
    let r = respond(Ok(vec![seg(&max, 0.1)]), &mut err);
    assert_eq!((r.status, r.text.len()), (Status::Ok, MAX_TEXT_BYTES));

    let half = "a".repeat(MAX_TEXT_BYTES / 2 + 1);
    let r = respond(Ok(vec![seg(&half, 0.1), seg(&half, 0.1)]), &mut err);
    assert_error_response(&r);
    assert!(!String::from_utf8_lossy(&err).contains("aaaa"));
}

#[test]
fn respond_rejects_no_speech_out_of_range_even_if_another_segment_is_valid() {
    for bad in [f32::NAN, f32::INFINITY, -0.1, 1.5] {
        let mut err = Vec::new();
        // El NaN va detrás: `f32::max(0.9, NaN)` daría 0.9 y lo escondería.
        let r = respond(Ok(vec![seg("secreto", 0.9), seg("x", bad)]), &mut err);
        assert_error_response(&r);
        let err = String::from_utf8_lossy(&err);
        assert!(err.contains("no_speech"), "stderr: {err}");
        assert!(!err.contains("secreto"));
    }
}

#[test]
fn respond_accepts_no_speech_0_and_1() {
    let r = respond(Ok(vec![seg("a", 0.0), seg("b", 1.0)]), &mut Vec::new());
    assert_eq!((r.status, r.no_speech), (Status::Ok, 1.0));
}

// ---------- AR-06: `audio_ctx` proporcional a la duración ----------

/// Muestras de 16 kHz que dura `secs` segundos.
fn samples_of(secs: f32) -> usize {
    (secs * 16_000.0) as usize
}

#[test]
fn audio_ctx_da_el_minimo_para_una_orden_corta() {
    assert_eq!(crate::engine::audio_ctx_for(samples_of(3.7)), 384);
    assert_eq!(crate::engine::audio_ctx_for(0), 384);
}

#[test]
fn audio_ctx_crece_con_la_duracion_y_topa_en_1500() {
    // ceil(160 000 / 320) + 150
    assert_eq!(crate::engine::audio_ctx_for(samples_of(10.0)), 650);
    assert_eq!(crate::engine::audio_ctx_for(samples_of(30.0)), 1500);
    assert_eq!(crate::engine::audio_ctx_for(samples_of(120.0)), 1500);
    assert_eq!(crate::engine::audio_ctx_for(usize::MAX / 2), 1500);
}

#[test]
fn audio_ctx_nunca_pasa_del_tope_de_whisper_ni_baja_del_minimo() {
    assert_eq!(crate::engine::audio_ctx_for(stt_wire::MAX_SAMPLES), 1500);
    let mut prev = 0;
    for n in (0..=stt_wire::MAX_SAMPLES).step_by(997) {
        let c = crate::engine::audio_ctx_for(n);
        assert!((384..=1500).contains(&c), "{n}: {c}");
        assert!(c >= prev, "no es monótona en {n}: {c} < {prev}");
        prev = c;
    }
}
