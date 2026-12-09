// En pruebas, un fallo de preparación debe abortar con mensaje.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::collections::VecDeque;
use std::ffi::OsString;
use std::future::Future;
use std::io::Write;
use std::path::Path;
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use dayana_voice::wav::wav_bytes;
use tempfile::TempDir;
use tokio::sync::mpsc::error::TryRecvError;

use super::super::{
    CUE_PLAY_TIMEOUT, LINE_TIMEOUT, MAX_SENTENCE_CHARS, PLAY_TIMEOUT, WRITE_TIMEOUT, cue_wav,
};
use super::*;
use crate::voice::helper::test_log::capture_log;
use crate::voice::helper::{HelperChild, Request};
use crate::voice::verified::{PINNED, close_to_others, open_to_others, verify};

const ABC_SHA256: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
const RATE: u32 = 22_050;
const VOICE: &str = "es_AR-daniela-high";
/// Tope real de cualquier espera: una GREEN mala falla en vez de colgar la prueba.
const STUCK: Duration = Duration::from_secs(5);

const fn fake(name: &'static str) -> Pinned {
    Pinned {
        name,
        size: 3,
        sha256: ABC_SHA256,
    }
}

const BINARIES: &[Pinned] = &[
    fake(PIPER_EXE),
    fake("espeak-ng.dll"),
    fake("onnxruntime.dll"),
    fake("libtashkeel_model.ort"),
];

static VOICES: &[Pinned] = &[
    fake("es_AR-daniela-high.onnx"),
    fake("es_AR-daniela-high.onnx.json"),
    fake("otra.onnx"),
    fake("otra.onnx.json"),
    fake("sin-json.onnx"),
];

/// Un WAV corto y distinto según `mark`.
fn wav(mark: u8) -> Vec<u8> {
    wav_bytes(&[f32::from(mark) / 100.0; 4], RATE).expect("wav")
}

fn audio_of(bytes: &[u8], sample_rate: u32) -> Wav {
    Wav {
        pcm: bytes[44..].to_vec(),
        sample_rate,
    }
}

// ---- parser ----

/// Entrega los datos a trozos de `step` bytes, como una tubería.
struct Trickle<'a> {
    data: &'a [u8],
    step: usize,
}

impl Read for Trickle<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.step.min(buf.len()).min(self.data.len());
        buf[..n].copy_from_slice(&self.data[..n]);
        self.data = &self.data[n..];
        Ok(n)
    }
}

fn parse(bytes: &[u8]) -> io::Result<Option<Wav>> {
    read_wav(&mut &bytes[..])
}

fn kind_of(result: io::Result<Option<Wav>>) -> io::ErrorKind {
    match result {
        Err(e) => e.kind(),
        Ok(w) => panic!("se esperaba un error: {w:?}"),
    }
}

#[test]
fn el_parser_lee_wav_seguidos_aunque_lleguen_a_trozos() {
    let (a, b) = (wav(1), wav(2));
    let both = [a.clone(), b.clone()].concat();
    for step in [1, 7, 43, 45, 4096] {
        let mut r = Trickle { data: &both, step };
        assert_eq!(read_wav(&mut r).expect("a"), Some(audio_of(&a, RATE)));
        assert_eq!(read_wav(&mut r).expect("b"), Some(audio_of(&b, RATE)));
        assert_eq!(read_wav(&mut r).expect("fin"), None, "trozos de {step}");
    }
}

#[test]
fn el_parser_rechaza_una_cabecera_que_no_es_la_de_piper() {
    // (qué, posición, bytes nuevos)
    let cases: [(&str, usize, &[u8]); 12] = [
        ("RIFF", 0, b"RIFX"),
        ("tamaño RIFF", 4, &9999u32.to_le_bytes()),
        ("WAVE", 8, b"AVI "),
        ("fmt", 12, b"junk"),
        ("tamaño de fmt", 16, &18u32.to_le_bytes()),
        ("no PCM", 20, &3u16.to_le_bytes()),
        ("estéreo", 22, &2u16.to_le_bytes()),
        ("frecuencia 0", 24, &0u32.to_le_bytes()),
        ("frecuencia enorme", 24, &1_000_000u32.to_le_bytes()),
        ("8 bits", 34, &8u16.to_le_bytes()),
        ("data", 36, b"LIST"),
        ("datos impares", 40, &7u32.to_le_bytes()),
    ];
    for (what, at, new) in cases {
        let mut bad = wav(1);
        bad[at..at + new.len()].copy_from_slice(new);
        if what == "datos impares" {
            bad[4..8].copy_from_slice(&43u32.to_le_bytes());
        }
        assert_eq!(kind_of(parse(&bad)), io::ErrorKind::InvalidData, "{what}");
    }
    let text = b"C:\\voz\\1700000000.wav\r\n".repeat(3);
    assert_eq!(kind_of(parse(&text)), io::ErrorKind::InvalidData, "texto");
}

/// Una cabecera con `data` bytes de datos declarados, sin los datos.
fn header(data: u32) -> Vec<u8> {
    let mut h = wav_bytes(&[], RATE).expect("cabecera");
    h[4..8].copy_from_slice(&data.wrapping_add(36).to_le_bytes());
    h[40..44].copy_from_slice(&data.to_le_bytes());
    h
}

/// Falla si le piden datos más allá de la cabecera.
struct HeaderOnly(Vec<u8>, usize);

impl Read for HeaderOnly {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        assert!(
            self.1 < self.0.len(),
            "pidió datos de un tamaño que debía rechazar"
        );
        let n = buf.len().min(self.0.len() - self.1);
        buf[..n].copy_from_slice(&self.0[self.1..self.1 + n]);
        self.1 += n;
        Ok(n)
    }
}

#[test]
fn el_parser_rechaza_un_tamano_enorme_sin_leer_los_datos() {
    assert_eq!(MAX_WAV_BYTES, 8 << 20);
    for data in [MAX_WAV_BYTES + 2, u32::MAX - 36 - 1, u32::MAX - 1] {
        let mut r = HeaderOnly(header(data), 0);
        assert_eq!(
            kind_of(read_wav(&mut r)),
            io::ErrorKind::InvalidData,
            "{data}"
        );
    }
    let mut at_the_limit = header(MAX_WAV_BYTES);
    at_the_limit.resize(44 + MAX_WAV_BYTES as usize, 0);
    let got = parse(&at_the_limit).expect("justo en el tope");
    assert_eq!(got.expect("audio").pcm.len(), MAX_WAV_BYTES as usize);
}

#[test]
fn el_parser_distingue_el_fin_limpio_del_fin_a_medias() {
    assert_eq!(parse(&[]).expect("fin limpio"), None);
    let whole = wav(1);
    for cut in [1, 4, 43, 44, whole.len() - 1] {
        assert_eq!(
            kind_of(parse(&whole[..cut])),
            io::ErrorKind::UnexpectedEof,
            "cortado en {cut}"
        );
    }
}

// ---- modo texto de Windows ----

/// Lo que hace la CRT de `piper.exe` con su stdout: cada 0x0A sale como 0x0D 0x0A.
fn text_mode(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for &b in bytes {
        if b == b'\n' {
            out.push(b'\r');
        }
        out.push(b);
    }
    out
}

/// Un WAV cuyos datos llevan 0x0D, 0x0A y 0x0D 0x0A, y acaban en `last`.
fn wav_with_newlines(last: u8) -> Vec<u8> {
    let data = [1, 0x0D, 2, 0x0A, 0x0D, 0x0A, 0x0A, 0x0D, 0x0D, 3, 4, last];
    let mut wav = header(data.len() as u32);
    wav.extend(data);
    wav
}

/// `first` y `second` llegan en lecturas distintas.
fn decoder(first: &[u8], second: &[u8]) -> TextModeStdout {
    use std::io::Cursor;
    TextModeStdout::new(Box::new(
        Cursor::new(first.to_vec()).chain(Cursor::new(second.to_vec())),
    ))
}

#[test]
fn el_modo_texto_se_deshace_aunque_se_corte_en_cualquier_sitio() {
    for last in [0, 0x0D, 0x0A] {
        let wav = wav_with_newlines(last);
        let both = [wav.clone(), wav.clone()].concat();
        let sent = text_mode(&both);
        assert!(sent.len() > both.len(), "la prueba no ejercita nada");
        for cut in 0..=sent.len() {
            let mut r = decoder(&sent[..cut], &sent[cut..]);
            for _ in 0..2 {
                assert_eq!(
                    read_wav(&mut r).expect("wav"),
                    Some(audio_of(&wav, RATE)),
                    "último {last}, corte {cut}"
                );
            }
            assert_eq!(read_wav(&mut r).expect("fin"), None);
        }
    }
}

#[test]
fn un_salto_de_linea_sin_retorno_de_carro_es_salida_corrupta() {
    // Binario sin traducir: o esta no es la CRT que se esperaba, o la salida está rota.
    let raw = wav_with_newlines(0);
    for cut in [0, 44, 47, raw.len()] {
        let mut r = decoder(&raw[..cut], &raw[cut..]);
        assert_eq!(
            kind_of(read_wav(&mut r)),
            io::ErrorKind::InvalidData,
            "{cut}"
        );
    }
}

/// Una tubería abierta: entrega lo enviado y bloquea hasta que llegue más o se cierre.
struct OpenPipe(std::sync::mpsc::Receiver<Vec<u8>>, VecDeque<u8>);

impl Read for OpenPipe {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.1.is_empty() {
            match self.0.recv_timeout(STUCK) {
                Ok(more) => self.1.extend(more),
                Err(_) => return Ok(0),
            }
        }
        self.1.read(buf)
    }
}

#[test]
fn un_wav_que_acaba_en_0d_no_espera_a_la_frase_siguiente() {
    let (tx, rx) = std::sync::mpsc::channel();
    let wav = wav_with_newlines(0x0D);
    tx.send(text_mode(&wav)).expect("enviar");
    let mut r = TextModeStdout::new(Box::new(OpenPipe(rx, VecDeque::new())));
    let start = Instant::now();
    assert_eq!(read_wav(&mut r).expect("wav"), Some(audio_of(&wav, RATE)));
    assert!(start.elapsed() < STUCK, "esperó a la frase siguiente");
    // Y la siguiente se lee bien cuando llega.
    tx.send(text_mode(&wav)).expect("enviar");
    assert_eq!(read_wav(&mut r).expect("otro"), Some(audio_of(&wav, RATE)));
}

#[tokio::test]
async fn el_audio_con_saltos_de_linea_suena_igual_que_salio_de_piper() {
    let rig = Rig::new();
    let (mut voice, mut events) = rig.speaker();
    voice.speak(words(&["Uno."])).await.expect("speak");
    let wav = wav_with_newlines(0);
    rig.log.child(0).emit(&wav);
    assert_eq!(event(&mut events).await, SpeakEvent::SentenceStarted(0));
    assert_eq!(event(&mut events).await, SpeakEvent::Done);
    assert_eq!(rig.speakers.heard(), [audio_of(&wav, RATE)]);
}

// ---- doble del hijo ----

#[derive(Default)]
struct PipeState {
    stdin: Vec<u8>,
    stdout: VecDeque<u8>,
    writing: bool,
    reading: bool,
    /// El hijo terminó solo.
    dead: bool,
    killed: bool,
}

#[derive(Default)]
struct Proc {
    /// No lee su stdin: escribirle bloquea.
    deaf: bool,
    /// `kill` falla y no libera nada.
    kill_fails: bool,
    state: Mutex<PipeState>,
    changed: Condvar,
}

impl Proc {
    fn update<T>(&self, f: impl FnOnce(&mut PipeState) -> T) -> T {
        let out = f(&mut self.state.lock().unwrap());
        self.changed.notify_all();
        out
    }

    fn until(
        &self,
        limit: Duration,
        ready: impl Fn(&PipeState) -> bool,
    ) -> io::Result<MutexGuard<'_, PipeState>> {
        let state = self.state.lock().unwrap();
        let (state, wait) = self
            .changed
            .wait_timeout_while(state, limit, |s| !ready(s))
            .unwrap();
        if wait.timed_out() {
            Err(io::ErrorKind::TimedOut.into())
        } else {
            Ok(state)
        }
    }

    /// Lo que `piper.exe` escribe en Windows: en modo texto.
    fn emit(&self, bytes: &[u8]) {
        self.update(|s| s.stdout.extend(text_mode(bytes)));
    }

    fn die(&self) {
        self.update(|s| s.dead = true);
    }

    fn killed(&self) -> bool {
        self.state.lock().unwrap().killed
    }

    fn input(&self) -> String {
        String::from_utf8(self.state.lock().unwrap().stdin.clone()).expect("utf-8")
    }
}

struct FakeStdin(Arc<Proc>);

impl Write for FakeStdin {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.update(|s| s.writing = true);
        if self.0.deaf {
            drop(self.0.until(STUCK, |s| s.killed)?);
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        self.0.update(|s| {
            if s.dead || s.killed {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            s.stdin.extend_from_slice(buf);
            Ok(buf.len())
        })
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct FakeStdout(Arc<Proc>);

impl Read for FakeStdout {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.update(|s| s.reading = true);
        let mut s = self
            .0
            .until(STUCK, |s| s.killed || s.dead || !s.stdout.is_empty())?;
        if s.killed {
            return Ok(0);
        }
        let n = buf.len().min(s.stdout.len()).min(13);
        for (to, from) in buf.iter_mut().zip(s.stdout.drain(..n)) {
            *to = from;
        }
        Ok(n)
    }
}

struct FakeStderr(Arc<Proc>);

impl Read for FakeStderr {
    fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
        drop(self.0.until(STUCK, |s| s.killed || s.dead)?);
        Ok(0)
    }
}

struct FakeChild(Arc<Proc>);

impl HelperChild for FakeChild {
    fn take_stdin(&mut self) -> Option<Box<dyn Write + Send>> {
        Some(Box::new(FakeStdin(Arc::clone(&self.0))))
    }

    fn take_stdout(&mut self) -> Option<Box<dyn Read + Send>> {
        Some(Box::new(FakeStdout(Arc::clone(&self.0))))
    }

    fn take_stderr(&mut self) -> Option<Box<dyn Read + Send>> {
        Some(Box::new(FakeStderr(Arc::clone(&self.0))))
    }

    fn wait(&self, timeout: Duration) -> io::Result<u32> {
        drop(self.0.until(timeout.min(STUCK), |s| s.killed || s.dead)?);
        Ok(1)
    }

    fn kill(&self) -> io::Result<()> {
        if self.0.kill_fails {
            return Err(io::Error::other("TerminateJobObject falló"));
        }
        self.0.update(|s| s.killed = true);
        Ok(())
    }
}

impl Drop for FakeChild {
    fn drop(&mut self) {
        // `KILL_ON_JOB_CLOSE`.
        self.0.update(|s| s.killed = true);
    }
}

#[derive(Default)]
struct Log {
    /// Cada intento de lanzamiento, falle o no.
    requests: Mutex<Vec<Request>>,
    children: Mutex<Vec<Arc<Proc>>>,
}

impl Log {
    fn attempts(&self) -> usize {
        self.requests.lock().unwrap().len()
    }

    fn child(&self, i: usize) -> Arc<Proc> {
        Arc::clone(&self.children.lock().unwrap()[i])
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Barrier {
    Works,
    Fails,
    DeafChild,
    /// Sordo y con un `kill` que falla.
    StuckChild,
    /// El lanzamiento no vuelve hasta `STUCK` y entonces falla.
    HangLaunch,
}

struct FakeLauncher {
    barrier: Barrier,
    log: Arc<Log>,
}

impl Launcher for FakeLauncher {
    type Child = FakeChild;

    fn launch(&self, request: &Request) -> io::Result<FakeChild> {
        self.log.requests.lock().unwrap().push(request.clone());
        if self.barrier == Barrier::Fails {
            return Err(io::Error::other("CreateRestrictedToken falló"));
        }
        if self.barrier == Barrier::HangLaunch {
            std::thread::sleep(STUCK);
            return Err(io::Error::other("el lanzamiento se colgó"));
        }
        let proc = Arc::new(Proc {
            deaf: matches!(self.barrier, Barrier::DeafChild | Barrier::StuckChild),
            kill_fails: self.barrier == Barrier::StuckChild,
            ..Proc::default()
        });
        self.log.children.lock().unwrap().push(Arc::clone(&proc));
        Ok(FakeChild(proc))
    }
}

// ---- doble de la salida de audio ----

#[derive(Clone, Copy, PartialEq, Eq)]
enum Sound {
    /// Suena entero al momento.
    Instant,
    /// Suena hasta `finish` o `stop`.
    Held,
    /// La salida de audio falla.
    Broken,
    /// Suena hasta `finish` e ignora `stop` (hasta `STUCK`).
    IgnoresStop,
}

#[derive(Default)]
struct AudioState {
    playing: bool,
    finished: bool,
    stopped: bool,
    /// `play` ya volvió.
    ended: bool,
}

struct Audio {
    wav: Wav,
    sound: Sound,
    state: Mutex<AudioState>,
    changed: Condvar,
}

impl Audio {
    fn update(&self, f: impl FnOnce(&mut AudioState)) {
        f(&mut self.state.lock().unwrap());
        self.changed.notify_all();
    }

    fn finish(&self) {
        self.update(|s| s.finished = true);
    }

    fn playing(&self) -> bool {
        self.state.lock().unwrap().playing
    }

    fn stopped(&self) -> bool {
        self.state.lock().unwrap().stopped
    }

    fn ended(&self) -> bool {
        self.state.lock().unwrap().ended
    }
}

#[derive(Default)]
struct Speakers {
    /// Cómo sonará cada audio, en orden; agotado, `Instant`.
    plan: Mutex<VecDeque<Sound>>,
    audios: Mutex<Vec<Arc<Audio>>>,
}

impl Speakers {
    fn plan(&self, sounds: &[Sound]) {
        self.plan.lock().unwrap().extend(sounds);
    }

    fn count(&self) -> usize {
        self.audios.lock().unwrap().len()
    }

    fn audio(&self, i: usize) -> Arc<Audio> {
        Arc::clone(&self.audios.lock().unwrap()[i])
    }

    fn heard(&self) -> Vec<Wav> {
        self.audios
            .lock()
            .unwrap()
            .iter()
            .map(|a| a.wav.clone())
            .collect()
    }
}

struct FakeOutput(Arc<Speakers>);

struct FakePlayback(Arc<Audio>);

impl AudioOutput for FakeOutput {
    type Playback = FakePlayback;

    fn prepare(&self, wav: Wav) -> FakePlayback {
        let sound = self.0.plan.lock().unwrap().pop_front();
        let audio = Arc::new(Audio {
            wav,
            sound: sound.unwrap_or(Sound::Instant),
            state: Mutex::default(),
            changed: Condvar::new(),
        });
        self.0.audios.lock().unwrap().push(Arc::clone(&audio));
        FakePlayback(audio)
    }
}

impl Playback for FakePlayback {
    fn play(&self) -> io::Result<PlayOutcome> {
        let audio = &self.0;
        audio.update(|s| s.playing = true);
        let result = match audio.sound {
            Sound::Broken => Err(io::Error::other("sin salida de audio")),
            sound => {
                let state = audio.state.lock().unwrap();
                let (state, wait) = audio
                    .changed
                    .wait_timeout_while(state, STUCK, |s| match sound {
                        Sound::Held => !s.finished && !s.stopped,
                        Sound::IgnoresStop => !s.finished,
                        _ => false,
                    })
                    .unwrap();
                if wait.timed_out() {
                    Err(io::Error::other("nadie acabó ni paró el audio"))
                } else if state.stopped {
                    Ok(PlayOutcome::Stopped)
                } else {
                    Ok(PlayOutcome::Finished)
                }
            }
        };
        audio.update(|s| s.ended = true);
        result
    }

    fn stop(&self) {
        self.0.update(|s| s.stopped = true);
    }
}

// ---- montaje ----

type Voice = WinSpeaker<FakeLauncher, FakeOutput>;
type Events = mpsc::Receiver<SpeakEvent>;

struct Rig {
    _dir: TempDir,
    files: PiperFiles,
    log: Arc<Log>,
    speakers: Arc<Speakers>,
}

impl Rig {
    fn new() -> Rig {
        let dir = tempfile::tempdir().expect("tmp");
        // Canónica solo en Linux (para comparar con `/proc/self/fd`): en Windows daría un prefijo
        // `\\?\` que la barrera rechaza.
        let root = if cfg!(target_os = "linux") {
            dir.path().canonicalize().expect("ruta")
        } else {
            dir.path().to_path_buf()
        };
        let files = PiperFiles {
            bin_dir: root.join("piper"),
            binaries: BINARIES.to_vec(),
            model_dir: root.join("models"),
            voices: VOICES,
        };
        for (base, list) in [(&files.bin_dir, BINARIES), (&files.model_dir, VOICES)] {
            std::fs::create_dir_all(base).expect("carpeta");
            close_to_others(base);
            for p in list {
                std::fs::write(base.join(p.name), "abc").expect("escribir");
                verify(base, p).expect("la fixture pasa la barrera");
            }
        }
        Rig {
            _dir: dir,
            files,
            log: Arc::default(),
            speakers: Arc::default(),
        }
    }

    fn build(&self, barrier: Barrier, voice: VoiceConfig) -> (Voice, Events) {
        let launcher = FakeLauncher {
            barrier,
            log: Arc::clone(&self.log),
        };
        let output = FakeOutput(Arc::clone(&self.speakers));
        WinSpeaker::new(launcher, output, self.files.clone(), voice)
    }

    fn speaker(&self) -> (Voice, Events) {
        self.build(Barrier::Works, VoiceConfig::default())
    }

    /// Los archivos que se verifican antes de lanzar la voz por defecto.
    fn used(&self) -> Vec<(&Path, Pinned)> {
        self.files
            .binaries
            .iter()
            .map(|p| (self.files.bin_dir.as_path(), *p))
            .chain(
                VOICES[..2]
                    .iter()
                    .map(|p| (self.files.model_dir.as_path(), *p)),
            )
            .collect()
    }
}

fn words(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_owned()).collect()
}

fn sample(voice: &str) -> VoiceSample {
    VoiceSample {
        voice: voice.to_owned(),
        length_scale: 1.25,
        noise_scale: 0.3,
        noise_w: 0.7,
    }
}

/// Cede hasta que `ready`. Ceder (y no dormir) impide que el reloj parado de tokio se adelante solo.
async fn until(what: &str, mut ready: impl FnMut() -> bool) {
    let start = Instant::now();
    while !ready() {
        assert!(start.elapsed() < STUCK, "no llegó: {what}");
        tokio::task::yield_now().await;
    }
}

/// Deja trabajar a las tareas un rato real sin mover el reloj parado.
async fn settle() {
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(50) {
        tokio::task::yield_now().await;
    }
}

async fn event(events: &mut Events) -> SpeakEvent {
    let mut got = None;
    until("un evento", || match events.try_recv() {
        Ok(e) => {
            got = Some(e);
            true
        }
        Err(TryRecvError::Empty) => false,
        Err(TryRecvError::Disconnected) => panic!("el canal de eventos se cerró"),
    })
    .await;
    got.expect("evento")
}

async fn quiet(events: &mut Events) {
    settle().await;
    assert_eq!(events.try_recv(), Err(TryRecvError::Empty));
}

/// Avanza `work` mientras pasa `other`; `work` no puede acabar antes.
async fn drive<T: std::fmt::Debug>(
    work: &mut (impl Future<Output = T> + Unpin),
    other: impl Future<Output = ()>,
) {
    tokio::select! {
        biased;
        r = work => panic!("acabó antes de tiempo: {r:?}"),
        () = other => {}
    }
}

fn helper_message(result: Result<(), TtsError>) -> String {
    match result {
        Err(TtsError::Helper(m)) => m,
        other => panic!("se esperaba TtsError::Helper: {other:?}"),
    }
}

fn args(model_dir: &Path, voice: &str, extra: &[&str]) -> Vec<OsString> {
    let mut args: Vec<OsString> = vec![
        "--model".into(),
        model_dir.join(format!("{voice}.onnx")).into(),
        "--output_file".into(),
        "-".into(),
    ];
    args.extend(extra.iter().map(|a| OsString::from(*a)));
    args
}

const SPEECH_ARGS: &[&str] = &[
    "--length_scale",
    "1.25",
    "--noise_scale",
    "0.3",
    "--noise_w",
    "0.7",
];

// ---- hablar ----

#[tokio::test]
async fn el_texto_va_por_stdin_y_el_audio_sale_por_stdout() {
    let rig = Rig::new();
    let (mut voice, mut events) = rig.speaker();
    voice
        .speak(words(&["Frase privada.", "Otra."]))
        .await
        .expect("speak");
    assert_eq!(
        *rig.log.requests.lock().unwrap(),
        vec![Request {
            exe: rig.files.bin_dir.join("piper.exe"),
            args: args(&rig.files.model_dir, VOICE, &[]),
            cwd: rig.files.bin_dir.clone(),
            memory_limit: MEMORY_LIMIT,
        }],
        "argumentos fijos: sin texto y sin archivos de salida"
    );
    let child = rig.log.child(0);
    assert_eq!(child.input(), "Frase privada.\nOtra.\n");
    let (a, b) = (wav(1), wav(2));
    child.emit(&a);
    child.emit(&b);
    assert_eq!(event(&mut events).await, SpeakEvent::SentenceStarted(0));
    assert_eq!(event(&mut events).await, SpeakEvent::SentenceStarted(1));
    assert_eq!(event(&mut events).await, SpeakEvent::Done);
    assert_eq!(
        rig.speakers.heard(),
        [audio_of(&a, RATE), audio_of(&b, RATE)]
    );
}

#[tokio::test]
async fn los_parametros_de_la_voz_van_en_los_argumentos() {
    let rig = Rig::new();
    let config = VoiceConfig::default()
        .with_speech(Some(1.25), Some(0.3), Some(0.7))
        .expect("en rango");
    let (mut voice, _events) = rig.build(Barrier::Works, config);
    voice.speak(words(&["Hola."])).await.expect("speak");
    assert_eq!(
        rig.log.requests.lock().unwrap()[0].args,
        args(&rig.files.model_dir, VOICE, SPEECH_ARGS)
    );
}

#[tokio::test]
async fn cada_frase_es_una_sola_linea_saneada_y_recortada() {
    let rig = Rig::new();
    let (mut voice, mut events) = rig.speaker();
    let long = "a".repeat(MAX_SENTENCE_CHARS + 50);
    voice
        .speak(words(&["  \n", "hola\r\nmundo\u{1a}\u{202e}", &long]))
        .await
        .expect("speak");
    let child = rig.log.child(0);
    assert_eq!(
        child.input(),
        format!("hola  mundo\n{}\n", "a".repeat(MAX_SENTENCE_CHARS))
    );
    child.emit(&wav(1));
    child.emit(&wav(2));
    assert_eq!(event(&mut events).await, SpeakEvent::SentenceStarted(1));
    assert_eq!(event(&mut events).await, SpeakEvent::SentenceStarted(2));
    assert_eq!(event(&mut events).await, SpeakEvent::Done);
}

#[tokio::test]
async fn done_solo_llega_cuando_la_ultima_frase_ha_sonado_entera() {
    let rig = Rig::new();
    rig.speakers.plan(&[Sound::Held; 3]);
    let (mut voice, mut events) = rig.speaker();
    voice
        .speak(words(&["Uno.", "Dos.", "Tres."]))
        .await
        .expect("speak vuelve sin esperar a que suene");
    let child = rig.log.child(0);
    for mark in 1..=3 {
        child.emit(&wav(mark));
    }
    for i in 0..3 {
        assert_eq!(event(&mut events).await, SpeakEvent::SentenceStarted(i));
        // Ni la siguiente ni `Done` mientras el reproductor no vacíe su búfer (RF-05.4).
        quiet(&mut events).await;
        assert_eq!(rig.speakers.count(), i + 1);
        rig.speakers.audio(i).finish();
    }
    assert_eq!(event(&mut events).await, SpeakEvent::Done);
}

#[tokio::test]
async fn piper_sigue_vivo_y_las_tandas_se_encadenan() {
    let rig = Rig::new();
    rig.speakers.plan(&[Sound::Held]);
    let (mut voice, mut events) = rig.speaker();
    voice.speak(words(&["Uno."])).await.expect("primera");
    voice.speak(words(&["Dos."])).await.expect("segunda");
    assert_eq!(rig.log.attempts(), 1);
    let child = rig.log.child(0);
    assert_eq!(child.input(), "Uno.\nDos.\n");
    child.emit(&wav(1));
    child.emit(&wav(2));
    assert_eq!(event(&mut events).await, SpeakEvent::SentenceStarted(0));
    quiet(&mut events).await;
    rig.speakers.audio(0).finish();
    assert_eq!(event(&mut events).await, SpeakEvent::Done);
    assert_eq!(event(&mut events).await, SpeakEvent::SentenceStarted(0));
    assert_eq!(event(&mut events).await, SpeakEvent::Done);

    voice.speak(words(&["Tres."])).await.expect("tercera");
    child.emit(&wav(3));
    assert_eq!(event(&mut events).await, SpeakEvent::SentenceStarted(0));
    assert_eq!(event(&mut events).await, SpeakEvent::Done);
    assert_eq!(rig.log.attempts(), 1);
    assert!(!child.killed());
}

#[tokio::test]
async fn si_piper_muere_entre_tandas_se_lanza_otro() {
    let rig = Rig::new();
    let (mut voice, mut events) = rig.speaker();
    voice.speak(words(&["Uno."])).await.expect("primera");
    rig.log.child(0).emit(&wav(1));
    assert_eq!(event(&mut events).await, SpeakEvent::SentenceStarted(0));
    assert_eq!(event(&mut events).await, SpeakEvent::Done);
    rig.log.child(0).die();
    voice.speak(words(&["Dos."])).await.expect("segunda");
    assert_eq!(rig.log.attempts(), 2);
    assert_eq!(rig.log.child(1).input(), "Dos.\n");
}

// ---- fallos ----

#[tokio::test]
async fn si_piper_muere_a_mitad_es_failed_y_el_siguiente_lanza_otro() {
    // Fin limpio y fin con un WAV a medias.
    for tail in [Vec::new(), wav(2)[..20].to_vec()] {
        let rig = Rig::new();
        let (mut voice, mut events) = rig.speaker();
        voice.speak(words(&["Uno.", "Dos."])).await.expect("speak");
        let child = rig.log.child(0);
        child.emit(&wav(1));
        child.emit(&tail);
        child.die();
        assert_eq!(event(&mut events).await, SpeakEvent::SentenceStarted(0));
        assert_eq!(event(&mut events).await, SpeakEvent::Failed);
        quiet(&mut events).await;
        voice.speak(words(&["Tres."])).await.expect("de nuevo");
        assert_eq!(rig.log.attempts(), 2);
    }
}

#[tokio::test]
async fn una_salida_que_no_es_un_wav_es_failed_y_mata_a_piper() {
    let rig = Rig::new();
    let (mut voice, mut events) = rig.speaker();
    voice.speak(words(&["Uno."])).await.expect("speak");
    let child = rig.log.child(0);
    child.emit(&[b'x'; 100]);
    assert_eq!(event(&mut events).await, SpeakEvent::Failed);
    until("piper muerto", || child.killed()).await;
    assert_eq!(rig.speakers.count(), 0, "nada de eso suena");
}

#[tokio::test]
async fn un_wav_sin_audio_no_cuenta_como_oido() {
    let rig = Rig::new();
    let (mut voice, mut events) = rig.speaker();
    voice.speak(words(&["Uno."])).await.expect("speak");
    rig.log.child(0).emit(&header(0));
    assert_eq!(event(&mut events).await, SpeakEvent::Failed);
}

#[tokio::test(start_paused = true)]
async fn si_piper_no_responde_en_30_s_es_failed_y_muere() {
    assert_eq!(LINE_TIMEOUT, Duration::from_secs(30));
    let rig = Rig::new();
    let (mut voice, mut events) = rig.speaker();
    voice.speak(words(&["Uno."])).await.expect("speak");
    let child = rig.log.child(0);
    until("se lee a piper", || child.state.lock().unwrap().reading).await;
    settle().await;
    tokio::time::advance(Duration::from_secs(29)).await;
    quiet(&mut events).await;
    assert!(!child.killed(), "muerto antes del plazo");
    tokio::time::advance(Duration::from_secs(2)).await;
    assert_eq!(event(&mut events).await, SpeakEvent::Failed);
    until("piper muerto", || child.killed()).await;
}

#[tokio::test(start_paused = true)]
async fn si_piper_no_lee_el_texto_speak_falla_y_lo_mata() {
    let rig = Rig::new();
    let (mut voice, mut events) = rig.build(Barrier::DeafChild, VoiceConfig::default());
    let mut work = voice.speak(words(&["Uno."]));
    drive(
        &mut work,
        until("se escribe a piper", || {
            let children = rig.log.children.lock().unwrap();
            children
                .first()
                .is_some_and(|c| c.state.lock().unwrap().writing)
        }),
    )
    .await;
    drive(&mut work, settle()).await;
    tokio::time::advance(WRITE_TIMEOUT + Duration::from_secs(1)).await;
    helper_message(work.await);
    assert!(rig.log.child(0).killed());
    quiet(&mut events).await;
}

#[tokio::test]
async fn una_frase_que_la_salida_no_reproduce_acaba_en_failed() {
    let rig = Rig::new();
    rig.speakers.plan(&[Sound::Broken]);
    let (mut voice, mut events) = rig.speaker();
    voice.speak(words(&["Uno.", "Dos."])).await.expect("speak");
    let child = rig.log.child(0);
    child.emit(&wav(1));
    child.emit(&wav(2));
    assert_eq!(event(&mut events).await, SpeakEvent::SentenceStarted(0));
    assert_eq!(event(&mut events).await, SpeakEvent::SentenceStarted(1));
    assert_eq!(event(&mut events).await, SpeakEvent::Failed);
    assert!(!child.killed(), "piper no tiene la culpa");
}

#[tokio::test(start_paused = true)]
async fn una_reproduccion_colgada_se_corta_a_su_plazo_y_es_failed() {
    let rig = Rig::new();
    rig.speakers.plan(&[Sound::Held]);
    let (mut voice, mut events) = rig.speaker();
    voice.speak(words(&["Uno."])).await.expect("speak");
    rig.log.child(0).emit(&wav(1));
    assert_eq!(event(&mut events).await, SpeakEvent::SentenceStarted(0));
    until("suena", || {
        rig.speakers.count() == 1 && rig.speakers.audio(0).playing()
    })
    .await;
    settle().await;
    tokio::time::advance(PLAY_TIMEOUT + Duration::from_secs(1)).await;
    assert_eq!(event(&mut events).await, SpeakEvent::Failed);
    assert!(rig.speakers.audio(0).stopped());
}

// ---- #112: lo que faltaba ----

/// Cuánto puede tardar en volver algo que no debe esperar a nada del hijo (lejos de `STUCK`).
const PROMPT: Duration = Duration::from_millis(2_000);

/// #112: una salida de audio que ignora `stop` no retiene la voz: `stop` vuelve en un plazo corto.
/// Falla hoy porque `play` espera a la tarea bloqueante sin plazo tras `playback.stop()` (`STUCK`).
#[tokio::test]
async fn una_salida_que_ignora_stop_no_retiene_la_voz() {
    let rig = Rig::new();
    rig.speakers.plan(&[Sound::IgnoresStop]);
    let (mut voice, mut events) = rig.speaker();
    voice.speak(words(&["Uno."])).await.expect("speak");
    rig.log.child(0).emit(&wav(1));
    assert_eq!(event(&mut events).await, SpeakEvent::SentenceStarted(0));
    until("suena", || {
        rig.speakers.count() == 1 && rig.speakers.audio(0).playing()
    })
    .await;
    let stopped = tokio::time::timeout(PROMPT, voice.stop()).await;
    assert!(stopped.is_ok(), "stop esperó a una salida que lo ignora");
    assert!(rig.speakers.audio(0).stopped());
}

/// #112: si Piper muere entre tandas, la causa del relanzamiento queda en el registro.
/// Falla hoy porque `speak_inner` relanza sin registrar nada.
#[tokio::test]
async fn el_relanzamiento_de_piper_registra_su_causa() {
    let (log, _guard) = capture_log();
    let rig = Rig::new();
    let (mut voice, mut events) = rig.speaker();
    voice.speak(words(&["Uno."])).await.expect("primera");
    rig.log.child(0).emit(&wav(1));
    assert_eq!(event(&mut events).await, SpeakEvent::SentenceStarted(0));
    assert_eq!(event(&mut events).await, SpeakEvent::Done);
    rig.log.child(0).die();
    voice.speak(words(&["Dos."])).await.expect("segunda");
    assert_eq!(rig.log.attempts(), 2);
    let text = log.text();
    assert!(
        text.contains("WARN") && text.contains("relanz") && text.contains("piper"),
        "{text}"
    );
}

/// #112: un lanzamiento (o verificación) que no vuelve vence con un plazo, no cuelga `speak`.
/// Falla hoy porque el `spawn_blocking` de `launch` se espera sin plazo (`STUCK` reales).
#[tokio::test(start_paused = true)]
async fn un_lanzamiento_colgado_vence_con_un_plazo() {
    let rig = Rig::new();
    let (mut voice, _events) = rig.build(Barrier::HangLaunch, VoiceConfig::default());
    let start = Instant::now();
    helper_message(voice.speak(words(&["Uno."])).await);
    assert!(start.elapsed() < PROMPT, "tardó {:?}", start.elapsed());
}

/// #112: con un `kill` que falla, un Piper sordo no cuelga `speak` ni `stop`.
/// (El registro del fallo es de otro hilo y `capture_log` es del hilo: no se comprueba aquí.)
#[tokio::test(start_paused = true)]
async fn un_kill_fallido_no_cuelga_speak_ni_stop() {
    let rig = Rig::new();
    let (mut voice, _events) = rig.build(Barrier::StuckChild, VoiceConfig::default());
    let mut work = voice.speak(words(&["Uno."]));
    drive(
        &mut work,
        until("se escribe a piper", || {
            let children = rig.log.children.lock().unwrap();
            children
                .first()
                .is_some_and(|c| c.state.lock().unwrap().writing)
        }),
    )
    .await;
    drive(&mut work, settle()).await;
    tokio::time::advance(WRITE_TIMEOUT + Duration::from_secs(1)).await;
    let start = Instant::now();
    helper_message(work.await);
    assert!(start.elapsed() < PROMPT, "tardó {:?}", start.elapsed());
    assert!(
        tokio::time::timeout(PROMPT, voice.stop()).await.is_ok(),
        "stop se colgó"
    );
}

/// #112: un `\r` y su `\n` separados por más de `PAIR_WAIT` (un hijo parado un instante) no dan un
/// WAV corrompido en silencio: o se lee el WAV original o es un error.
/// Falla hoy porque tras 500 ms el `\r` se toma por dato y el WAV sale con un 0x0D en lugar del
/// 0x0A final (`Ok` con el audio cambiado).
#[test]
fn un_cr_y_su_lf_separados_mas_de_500_ms_no_corrompen_el_audio() {
    let (tx, rx) = std::sync::mpsc::channel();
    // Los datos acaban en 0x0A: en modo texto salen como `\r\n`, y el corte cae entre los dos.
    let wav = wav_with_newlines(0x0A);
    let sent = text_mode(&wav);
    tx.send(sent[..sent.len() - 1].to_vec()).expect("enviar");
    let late = std::thread::spawn(move || {
        std::thread::sleep(PAIR_WAIT + Duration::from_millis(300));
        // El receptor puede haberse soltado ya si la lectura falló cerrada.
        if tx.send(b"\n".to_vec()).is_err() {
            return;
        }
        // Mantiene la tubería abierta un instante para que el decodificador no vea un EOF.
        std::thread::sleep(Duration::from_millis(100));
    });
    let mut r = TextModeStdout::new(Box::new(OpenPipe(rx, VecDeque::new())));
    let got = read_wav(&mut r);
    late.join().expect("hilo");
    assert!(
        got.is_err() || got.as_ref().is_ok_and(|w| *w == Some(audio_of(&wav, RATE))),
        "audio corrompido en silencio: {got:?}"
    );
}

// ---- parar y soltar ----

/// Deja una tanda de dos frases con la primera sonando.
async fn speaking(rig: &Rig) -> (Voice, Events) {
    rig.speakers.plan(&[Sound::Held]);
    let (mut voice, mut events) = rig.speaker();
    voice.speak(words(&["Uno.", "Dos."])).await.expect("speak");
    rig.log.child(0).emit(&wav(1));
    rig.log.child(0).emit(&wav(2));
    assert_eq!(event(&mut events).await, SpeakEvent::SentenceStarted(0));
    until("suena", || {
        rig.speakers.count() == 1 && rig.speakers.audio(0).playing()
    })
    .await;
    (voice, events)
}

#[tokio::test]
async fn stop_corta_la_reproduccion_mata_a_piper_y_no_emite_mas() {
    let rig = Rig::new();
    let (mut voice, mut events) = speaking(&rig).await;
    voice.stop().await;
    assert!(rig.log.child(0).killed());
    let audio = rig.speakers.audio(0);
    assert!(
        audio.stopped() && audio.ended(),
        "al volver, nada sigue sonando"
    );
    quiet(&mut events).await;
    assert_eq!(rig.speakers.count(), 1, "la segunda frase no suena");

    voice.speak(words(&["Tres."])).await.expect("tras stop");
    assert_eq!(rig.log.attempts(), 2);
    rig.log.child(1).emit(&wav(3));
    assert_eq!(event(&mut events).await, SpeakEvent::SentenceStarted(0));
    assert_eq!(event(&mut events).await, SpeakEvent::Done);
}

#[tokio::test]
async fn release_mata_a_piper_y_el_siguiente_vuelve_a_verificar() {
    let rig = Rig::new();
    let (mut voice, mut events) = speaking(&rig).await;
    voice.release().await;
    assert!(rig.log.child(0).killed());
    assert!(rig.speakers.audio(0).ended());
    quiet(&mut events).await;
    std::fs::write(rig.files.bin_dir.join(PIPER_EXE), "abd").expect("dañar");
    let message = helper_message(voice.speak(words(&["Tres."])).await);
    assert!(message.contains(PIPER_EXE), "{message}");
    assert_eq!(rig.log.attempts(), 1);
}

#[tokio::test]
async fn soltar_el_hablante_mata_a_piper_y_corta_el_audio() {
    let rig = Rig::new();
    let (voice, _events) = speaking(&rig).await;
    drop(voice);
    until("piper muerto y audio cortado", || {
        rig.log.child(0).killed() && rig.speakers.audio(0).ended()
    })
    .await;
    assert!(rig.speakers.audio(0).stopped());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn los_archivos_verificados_siguen_abiertos_mientras_vive_piper() {
    fn open_files() -> Vec<std::path::PathBuf> {
        std::fs::read_dir("/proc/self/fd")
            .expect("/proc/self/fd")
            // Un descriptor puede cerrarse entre el listado y la lectura.
            .filter_map(|e| std::fs::read_link(e.ok()?.path()).ok())
            .collect()
    }
    let rig = Rig::new();
    let (mut voice, mut events) = rig.speaker();
    voice.speak(words(&["Uno."])).await.expect("speak");
    rig.log.child(0).emit(&wav(1));
    assert_eq!(event(&mut events).await, SpeakEvent::SentenceStarted(0));
    assert_eq!(event(&mut events).await, SpeakEvent::Done);
    let open = open_files();
    for (base, p) in rig.used() {
        assert!(open.contains(&base.join(p.name)), "{} se soltó", p.name);
    }
    voice.release().await;
    let open = open_files();
    for (base, p) in rig.used() {
        assert!(
            !open.contains(&base.join(p.name)),
            "{} sigue abierto",
            p.name
        );
    }
}

// ---- barrera y verificación ----

#[tokio::test]
async fn si_la_barrera_falla_es_error_y_no_se_lanza_nada() {
    let rig = Rig::new();
    let (mut voice, mut events) = rig.build(Barrier::Fails, VoiceConfig::default());
    let message = helper_message(voice.speak(words(&["Uno."])).await);
    assert!(message.contains("CreateRestrictedToken"), "{message}");
    assert_eq!(rig.log.attempts(), 1, "sin reintento por otro camino");
    assert!(rig.log.children.lock().unwrap().is_empty());
    quiet(&mut events).await;
}

#[tokio::test]
async fn un_binario_o_una_voz_que_no_verifican_no_se_lanzan() {
    for i in 0..6 {
        for damage in [Some("abd"), None] {
            let rig = Rig::new();
            let (base, p) = rig.used()[i];
            match damage {
                Some(content) => std::fs::write(base.join(p.name), content).expect("dañar"),
                None => std::fs::remove_file(base.join(p.name)).expect("borrar"),
            }
            let (mut voice, mut events) = rig.speaker();
            let message = helper_message(voice.speak(words(&["Uno."])).await);
            assert!(message.contains(p.name), "{message}");
            assert!(
                !message.contains(base.to_str().expect("utf-8")),
                "sin rutas: {message}"
            );
            assert_eq!(rig.log.attempts(), 0, "{} {damage:?}", p.name);
            quiet(&mut events).await;
        }
    }
}

/// #112: con todos los archivos buenos, una carpeta que otros pueden escribir no lanza nada.
#[cfg_attr(
    windows,
    ignore = "PC real: Wine 10 no guarda las DACL y no tiene `icacls`"
)]
#[tokio::test]
async fn una_carpeta_de_binarios_abierta_no_lanza_a_piper() {
    let rig = Rig::new();
    check_bin_dir(&rig.files.bin_dir).expect("control");
    open_to_others(&rig.files.bin_dir);
    let (mut voice, mut events) = rig.speaker();
    let message = helper_message(voice.speak(words(&["Uno."])).await);
    assert!(message.contains("carpeta «piper»"), "{message}");
    assert_eq!(rig.log.attempts(), 0);
    quiet(&mut events).await;
}

#[tokio::test]
async fn una_voz_sin_hash_fijado_no_se_carga() {
    // Los archivos existen en la carpeta, pero no hay fila para ellos.
    for (name, missing) in [("nadie", "nadie.onnx"), ("sin-json", "sin-json.onnx.json")] {
        let rig = Rig::new();
        std::fs::write(rig.files.model_dir.join(missing), "abc").expect("escribir");
        let config = VoiceConfig::default()
            .with_piper_voice(name)
            .expect("nombre válido");
        let (mut voice, _events) = rig.build(Barrier::Works, config);
        let message = helper_message(voice.speak(words(&["Uno."])).await);
        assert!(message.contains(missing), "{message}");
        assert_eq!(rig.log.attempts(), 0);
    }
}

#[test]
fn la_lista_fijada_lleva_el_ejecutable_sus_dll_el_modelo_arabe_y_las_voces() {
    let files = PiperFiles::pinned("/b".into(), "/m".into()).expect("en la tabla");
    let mut names: Vec<_> = files.binaries.iter().map(|p| p.name).collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "espeak-ng.dll",
            "libtashkeel_model.ort",
            "onnxruntime.dll",
            "onnxruntime_providers_shared.dll",
            "piper.exe",
            "piper_phonemize.dll",
        ]
    );
    assert_eq!(files.bin_dir, Path::new("/b"));
    assert_eq!(files.model_dir, Path::new("/m"));
    assert_eq!(files.voices, PINNED);
    let rows = files.voice(VOICE).expect("fijada");
    assert_eq!(
        rows.map(|p| p.name),
        ["es_AR-daniela-high.onnx", "es_AR-daniela-high.onnx.json"]
    );
    assert!(matches!(
        files.voice("otra"),
        Err(VerifyError::Unknown(n)) if n == "otra.onnx"
    ));
}

// ---- muestra ----

#[tokio::test]
async fn la_muestra_relanza_con_otra_voz_y_luego_vuelve_la_de_siempre() {
    let rig = Rig::new();
    let (mut voice, mut events) = speaking(&rig).await;
    voice
        .speak_sample(words(&["Muestra."]), sample("otra"))
        .await
        .expect("muestra");
    assert!(rig.log.child(0).killed());
    assert!(rig.speakers.audio(0).ended());
    assert_eq!(
        rig.log.requests.lock().unwrap()[1].args,
        args(&rig.files.model_dir, "otra", SPEECH_ARGS)
    );
    assert_eq!(rig.log.child(1).input(), "Muestra.\n");
    rig.log.child(1).emit(&wav(3));
    assert_eq!(event(&mut events).await, SpeakEvent::SentenceStarted(0));
    assert_eq!(event(&mut events).await, SpeakEvent::Done);

    voice.speak(words(&["Normal."])).await.expect("normal");
    assert!(rig.log.child(1).killed());
    assert_eq!(
        rig.log.requests.lock().unwrap()[2].args,
        args(&rig.files.model_dir, VOICE, &[])
    );
}

#[tokio::test]
async fn una_muestra_con_una_voz_no_valida_o_sin_hash_no_se_lanza() {
    // `../models/otra` apunta a archivos buenos: aun así, un nombre nunca es una ruta.
    for name in ["../models/otra", "", "nadie", "sin-json"] {
        let rig = Rig::new();
        let (mut voice, _events) = rig.speaker();
        helper_message(voice.speak_sample(words(&["Muestra."]), sample(name)).await);
        assert_eq!(rig.log.attempts(), 0, "{name:?}");
        // Control: el rechazo es de ese nombre, no de la muestra en sí.
        voice
            .speak_sample(words(&["Muestra."]), sample("otra"))
            .await
            .expect("una voz fijada sí");
        assert_eq!(rig.log.attempts(), 1);
    }
}

// ---- sonido de escucha ----

#[tokio::test]
async fn el_sonido_de_escucha_no_usa_piper_ni_emite_eventos() {
    let rig = Rig::new();
    // Ni siquiera hacen falta los archivos de Piper.
    std::fs::remove_dir_all(&rig.files.bin_dir).expect("borrar");
    rig.speakers.plan(&[Sound::Held]);
    let (mut voice, mut events) = rig.speaker();
    let mut work = voice.cue(Cue::Start);
    drive(
        &mut work,
        until("suena", || {
            rig.speakers.count() == 1 && rig.speakers.audio(0).playing()
        }),
    )
    .await;
    // `cue` espera a que acabe.
    drive(&mut work, settle()).await;
    rig.speakers.audio(0).finish();
    work.await.expect("empezar");
    voice.cue(Cue::End).await.expect("terminar");
    let expected = |cue| audio_of(&cue_wav(cue).expect("wav"), 16_000);
    assert_eq!(expected(Cue::Start).pcm.len(), 2 * 140 * 16);
    assert_eq!(
        rig.speakers.heard(),
        [expected(Cue::Start), expected(Cue::End)]
    );
    assert_eq!(rig.log.attempts(), 0);
    quiet(&mut events).await;
}

#[tokio::test]
async fn un_sonido_que_no_suena_es_error() {
    let rig = Rig::new();
    rig.speakers.plan(&[Sound::Broken]);
    let (mut voice, mut events) = rig.speaker();
    let message = helper_message(voice.cue(Cue::Start).await);
    assert!(message.contains("sin salida de audio"), "{message}");
    quiet(&mut events).await;
}

#[tokio::test(start_paused = true)]
async fn un_sonido_colgado_se_corta_a_su_plazo() {
    let rig = Rig::new();
    rig.speakers.plan(&[Sound::Held]);
    let (mut voice, _events) = rig.speaker();
    let mut work = voice.cue(Cue::End);
    drive(
        &mut work,
        until("suena", || {
            rig.speakers.count() == 1 && rig.speakers.audio(0).playing()
        }),
    )
    .await;
    drive(&mut work, settle()).await;
    tokio::time::advance(CUE_PLAY_TIMEOUT + Duration::from_millis(100)).await;
    helper_message(work.await);
    assert!(rig.speakers.audio(0).stopped());
}

// ---- PC real ----

/// Sin sonido: la salida es el doble. Comprueba la barrera, la verificación de los archivos reales y
/// que de `--output_file -`, deshecho el modo texto, salen WAV seguidos. Si falla, el mensaje lleva el
/// código de salida y la cola de stdout y stderr de `piper.exe`.
#[cfg(windows)]
#[tokio::test]
#[ignore = "PC real: pide DAYANA_PIPER_DIR y DAYANA_MODELS_DIR con Piper y la voz fijados"]
async fn piper_real_con_la_barrera_da_un_wav_por_frase() {
    let var = |name: &str| std::env::var_os(name).unwrap_or_else(|| panic!("falta {name}"));
    let files = PiperFiles::pinned(
        var("DAYANA_PIPER_DIR").into(),
        var("DAYANA_MODELS_DIR").into(),
    )
    .expect("tabla");
    let speakers = Arc::<Speakers>::default();
    let tap = crate::voice::helper::tap::TapLauncher::new(None);
    let log = Arc::clone(&tap.log);
    let (mut voice, mut events) = WinSpeaker::new(
        tap,
        FakeOutput(Arc::clone(&speakers)),
        files,
        VoiceConfig::default(),
    );
    if let Err(e) = voice.speak(words(&["Hola.", "¿Qué tal estás?"])).await {
        panic!("speak: {e}\n{}", log.report(2048));
    }
    for want in [
        SpeakEvent::SentenceStarted(0),
        SpeakEvent::SentenceStarted(1),
        SpeakEvent::Done,
    ] {
        let got = tokio::time::timeout(Duration::from_secs(60), events.recv()).await;
        if !matches!(&got, Ok(Some(event)) if *event == want) {
            panic!("se esperaba {want:?} y llegó {got:?}\n{}", log.report(2048));
        }
    }
    for audio in speakers.heard() {
        assert_eq!(audio.sample_rate, RATE);
        assert!(
            audio.pcm.len() > RATE as usize / 5,
            "audio demasiado corto: {} bytes\n{}",
            audio.pcm.len(),
            log.report(2048)
        );
    }
    voice.release().await;
}
