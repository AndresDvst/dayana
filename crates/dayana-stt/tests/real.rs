#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje
//! Pruebas del binario de F3-U01a (RF-02.1, R-5, R-24). Lanzan el binario compilado, no un hijo
//! del demonio (no pasan por `reaper`): de ahí el `allow(clippy::disallowed_methods)`.
//!
//! Las `#[ignore]` necesitan el modelo en `~/.local/share/dayana/models/ggml-small-q5_1.bin`:
//! - `cargo test -p dayana-stt --release --test real -- --ignored real_model_silence --nocapture`;
//! - `DAYANA_TEST_WAV=/ruta/frase.wav [DAYANA_TEST_EXPECT=subcadena] cargo test -p dayana-stt
//!   --release --test real -- --ignored --nocapture`. El WAV: PCM de 16 bits, mono, a 16 kHz.

use dayana_voice::stt_wire::{self, READY, Response, Status};
use std::io::{Read, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::Instant;

fn load_wav(path: &str) -> Vec<f32> {
    let b = std::fs::read(path).unwrap_or_else(|e| panic!("no se pudo leer {path}: {e}"));
    assert!(
        b.len() > 44 && &b[..4] == b"RIFF" && &b[8..12] == b"WAVE",
        "no es un WAV"
    );
    let u16_at = |i: usize| u16::from_le_bytes([b[i], b[i + 1]]);
    let u32_at = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
    let mut fmt_ok = false;
    let mut i = 12;
    while i + 8 <= b.len() {
        let size = u32_at(i + 4) as usize;
        match &b[i..i + 4] {
            b"fmt " => {
                let (format, channels, rate, bits) = (
                    u16_at(i + 8),
                    u16_at(i + 10),
                    u32_at(i + 12),
                    u16_at(i + 22),
                );
                assert!(
                    format == 1 && channels == 1 && rate == 16_000 && bits == 16,
                    "el WAV debe ser PCM de 16 bits, mono, a 16 kHz (es formato={format}, \
                     canales={channels}, {rate} Hz, {bits} bits)"
                );
                fmt_ok = true;
            }
            b"data" => {
                assert!(fmt_ok, "el WAV no tiene bloque fmt antes de data");
                let end = (i + 8 + size).min(b.len());
                return b[i + 8..end]
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|c| f32::from(i16::from_le_bytes(*c)) / 32768.0)
                    .collect();
            }
            _ => {}
        }
        i += 8 + size + (size & 1);
    }
    panic!("el WAV no tiene bloque data");
}

fn vm_hwm_kb(pid: u32) -> u64 {
    let s = std::fs::read_to_string(format!("/proc/{pid}/status")).expect("/proc/<pid>/status");
    let hwm = s
        .lines()
        .find_map(|l| l.strip_prefix("VmHWM:"))
        .and_then(|v| v.trim().trim_end_matches("kB").trim().parse().ok())
        .expect("VmHWM en /proc/<pid>/status");
    assert!(hwm > 0, "VmHWM debe ser mayor que 0");
    hwm
}

fn model_path() -> String {
    let home = std::env::var("HOME").expect("falta HOME");
    let model = format!("{home}/.local/share/dayana/models/ggml-small-q5_1.bin");
    assert!(
        std::path::Path::new(&model).is_file(),
        "falta el modelo en {model}"
    );
    model
}

struct Helper {
    child: Child,
    stdin: ChildStdin,
    stdout: ChildStdout,
}

#[allow(clippy::disallowed_methods)]
fn spawn(model: &str, threads: u32) -> Helper {
    let mut child = Command::new(env!("CARGO_BIN_EXE_dayana-stt"))
        .args(["--model", model, "--threads", &threads.to_string()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("no se pudo lanzar dayana-stt");
    let stdin = child.stdin.take().expect("stdin");
    let stdout = child.stdout.take().expect("stdout");
    Helper {
        child,
        stdin,
        stdout,
    }
}

impl Helper {
    fn wait_ready(&mut self) {
        let mut ready = [0u8; 1];
        self.stdout.read_exact(&mut ready).expect("READY");
        assert_eq!(ready[0], READY);
    }

    fn ask(&mut self, samples: &[f32]) -> Response {
        stt_wire::write_request(&mut self.stdin, samples).expect("petición");
        self.stdin.flush().expect("flush");
        stt_wire::read_response(&mut self.stdout).expect("respuesta válida")
    }

    /// Cierra stdin (EOF limpio), comprueba que stdout no lleva nada más y que sale con 0, y
    /// devuelve su stderr.
    fn finish(self) -> String {
        let Helper {
            mut child,
            stdin,
            mut stdout,
        } = self;
        drop(stdin);
        let mut rest = Vec::new();
        stdout.read_to_end(&mut rest).expect("resto de stdout");
        assert!(
            rest.is_empty(),
            "stdout solo lleva mensajes del protocolo: sobran {} bytes",
            rest.len()
        );
        let mut err = String::new();
        child
            .stderr
            .take()
            .expect("stderr")
            .read_to_string(&mut err)
            .expect("stderr");
        assert!(child.wait().expect("wait").success(), "stderr: {err}");
        err
    }
}

fn assert_text_not_in(stderr: &str, text: &str) {
    if !text.trim().is_empty() {
        assert!(!stderr.contains(text.trim()), "texto transcrito en stderr");
    }
}

#[test]
#[ignore = "necesita el modelo descargado"]
fn real_model_silence() {
    let model = model_path();
    let mut h = spawn(&model, 4);
    let t = Instant::now();
    h.wait_ready();
    let load = t.elapsed();

    let t = Instant::now();
    let one_second = h.ask(&[0.0; 16_000]);
    let elapsed = t.elapsed();
    let empty = h.ask(&[]);
    let hwm = vm_hwm_kb(h.child.id());
    println!(
        "carga={load:?} 1 s de silencio: tiempo={elapsed:?} VmHWM={hwm} kB texto={:?} \
         no_speech={}",
        one_second.text, one_second.no_speech
    );
    assert_eq!(one_second.status, Status::Ok);
    assert_eq!(
        (empty.status, empty.text.as_str(), empty.no_speech),
        (Status::Ok, "", 1.0)
    );
    let stderr = h.finish();
    assert_text_not_in(&stderr, &one_second.text);
}

#[test]
#[ignore = "necesita DAYANA_TEST_WAV y el modelo descargado"]
fn real_model_transcribes_and_stdout_is_only_protocol() {
    let wav = std::env::var("DAYANA_TEST_WAV").expect(
        "falta DAYANA_TEST_WAV: ruta a un WAV PCM 16 bit mono 16 kHz con una frase en español",
    );
    let expect = std::env::var("DAYANA_TEST_EXPECT").ok();
    let model = model_path();
    let samples = load_wav(&wav);

    for threads in [2, 3, 4] {
        let mut h = spawn(&model, threads);
        h.wait_ready();
        let t = Instant::now();
        let resp = h.ask(&samples);
        let elapsed = t.elapsed();
        let hwm = vm_hwm_kb(h.child.id());
        println!(
            "hilos={threads} tiempo={elapsed:?} VmHWM={hwm} kB texto={:?}",
            resp.text
        );
        assert_eq!(resp.status, Status::Ok);
        assert!(!resp.text.trim().is_empty(), "el texto no debe salir vacío");
        if let Some(e) = &expect {
            assert!(
                resp.text.to_lowercase().contains(&e.to_lowercase()),
                "se esperaba «{e}» en {:?}",
                resp.text
            );
        }
        let stderr = h.finish();
        assert_text_not_in(&stderr, &resp.text);
    }
}

/// Sin `#[ignore]`: whisper.cpp rechaza un modelo basura en milisegundos.
#[test]
#[allow(clippy::disallowed_methods)]
fn garbage_model_exits_with_setup_code_without_ready() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("dayana-stt-garbage-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("carpeta temporal");
    let model = dir.join("basura.bin");
    std::fs::write(&model, b"esto no es un modelo ggml").expect("modelo basura");
    std::fs::set_permissions(&model, std::fs::Permissions::from_mode(0o600)).expect("0600");

    let out = Command::new(env!("CARGO_BIN_EXE_dayana-stt"))
        .args([
            "--model",
            model.to_str().expect("ruta UTF-8"),
            "--threads",
            "1",
        ])
        .stdin(Stdio::null())
        .output()
        .expect("no se pudo lanzar dayana-stt");
    std::fs::remove_dir_all(&dir).expect("borrar la carpeta temporal");

    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "EXIT_SETUP; stderr: {stderr}");
    assert!(out.stdout.is_empty(), "sin READY ni nada en stdout");
    assert!(!stderr.contains("panicked"), "sin pánico: {stderr}");
    assert!(!stderr.is_empty(), "debe explicar el fallo");
    assert!(
        !stderr.contains(dir.to_str().expect("ruta UTF-8")),
        "stderr sin la ruta completa: {stderr}"
    );
}
