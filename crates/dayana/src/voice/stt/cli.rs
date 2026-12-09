//! Whisper local en Windows: un `whisper-cli.exe` por petición, con la barrera (W-09b; RF-02.1,
//! RF-05, CC-01.3, ADR-69, ADR-67).
//!
//! La lógica va sobre [`Launcher`] (ver `voice::helper`) para probarla con un doble en cualquier SO.
//! Antes de lanzar se verifican los binarios y el modelo (`verified`) y sus descriptores se retienen
//! mientras el hijo vive. Todo fallo es cerrado: no se ejecuta nada. El audio entra por stdin como
//! WAV y el texto sale por stdout: nunca por los argumentos ni por un archivo.

use std::ffi::OsString;
use std::future::Future;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use dayana_common::audio_ctx_for;
use dayana_common::ram::RamInfo;
use dayana_voice::stt_wire::MAX_SAMPLES;
use dayana_voice::wav::wav_bytes;
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

use super::{Heard, SttError, Transcriber, acquire_slot, check_ram, request_timeout, understood};
pub use crate::voice::helper::{HelperChild, Launcher, Request};
use crate::voice::helper::{KillGuard, drain, run_detached};
use crate::voice::verified::{PINNED, Pinned, Verified, VerifyError, check_bin_dir, verify};

/// El ejecutable de whisper.cpp.
pub const WHISPER_EXE: &str = "whisper-cli.exe";
/// Límite de memoria del *job* de `whisper-cli.exe`.
pub const MEMORY_LIMIT: usize = 1 << 30;
/// Tope de stdout: un hijo que escriba más está desbocado; se mata y es un error.
pub const STDOUT_CAP: usize = 64 * 1024;
/// Plazo propio de verificar y lanzar: no gasta el de la transcripción. Cubre la verificación de
/// ~13-25 s medida en el exe de depuración (en release, mucho menos). Con el remoto (8 s) y el
/// plazo máximo de la petición (45 s), el peor caso en Windows es 8 + 30 + 45 = 83 s, y cabe en
/// `TRANSCRIBE_WINDOW` (85 s). No es el de Piper (`tts/speaker_win.rs`, 60 s): ese no cuenta ahí.
const LAUNCH_TIMEOUT: Duration = Duration::from_secs(30);

/// Lo que se verifica antes de cada lanzamiento.
#[derive(Debug, Clone)]
pub struct WhisperFiles {
    /// Carpeta de [`WHISPER_EXE`] y sus DLL; también la carpeta de trabajo del hijo.
    pub bin_dir: PathBuf,
    pub binaries: Vec<Pinned>,
    pub model_dir: PathBuf,
    pub model: Pinned,
}

/// Los archivos del `whisper-cli.exe`: el ejecutable, sus DLL de whisper.cpp y el modelo.
const WHISPER_BINARIES: &[&str] = &[
    "ggml-base.dll",
    "ggml-cpu-alderlake.dll",
    "ggml-cpu-cannonlake.dll",
    "ggml-cpu-cascadelake.dll",
    "ggml-cpu-haswell.dll",
    "ggml-cpu-icelake.dll",
    "ggml-cpu-sandybridge.dll",
    "ggml-cpu-skylakex.dll",
    "ggml-cpu-sse42.dll",
    "ggml-cpu-x64.dll",
    "ggml.dll",
    "whisper-cli.exe",
    "whisper.dll",
];

impl WhisperFiles {
    /// El ejecutable, todas sus DLL y el modelo `model`, con sus filas de `verified::PINNED`.
    ///
    /// # Errors
    /// [`VerifyError::Unknown`] si falta alguno en la tabla.
    pub fn pinned(
        bin_dir: PathBuf,
        model_dir: PathBuf,
        model: &str,
    ) -> Result<WhisperFiles, VerifyError> {
        let row = |name: &str| {
            PINNED
                .iter()
                .find(|p| p.name == name)
                .copied()
                .ok_or_else(|| VerifyError::Unknown(name.to_owned()))
        };
        let mut binaries = Vec::with_capacity(WHISPER_BINARIES.len());
        for name in WHISPER_BINARIES {
            binaries.push(row(name)?);
        }
        let model = row(model)?;
        Ok(WhisperFiles {
            bin_dir,
            model_dir,
            binaries,
            model,
        })
    }
}

/// `Transcriber` que lanza un [`WHISPER_EXE`] por petición.
pub struct CliTranscriber<L: Launcher> {
    launcher: Arc<L>,
    files: WhisperFiles,
    threads: usize,
    /// La ranura única del Whisper local (ADR-37).
    slot: Arc<Semaphore>,
    ram: fn() -> io::Result<RamInfo>,
    /// Plazo de verificar y lanzar; las pruebas lo cambian para no depender del suelo de 30 s.
    launch_timeout: Duration,
}

impl<L: Launcher> CliTranscriber<L> {
    /// `threads` se acota a 1..=4.
    #[must_use]
    pub fn new(
        launcher: L,
        files: WhisperFiles,
        threads: usize,
        slot: Arc<Semaphore>,
        ram: fn() -> io::Result<RamInfo>,
    ) -> CliTranscriber<L> {
        CliTranscriber {
            launcher: Arc::new(launcher),
            files,
            threads,
            slot,
            ram,
            launch_timeout: LAUNCH_TIMEOUT,
        }
    }

    #[cfg(test)]
    fn with_launch_timeout(mut self, launch_timeout: Duration) -> Self {
        self.launch_timeout = launch_timeout;
        self
    }
}

impl<L: Launcher> Transcriber for CliTranscriber<L> {
    fn transcribe<'a>(
        &'a mut self,
        audio: &'a [f32],
        cancel: &'a CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<Heard, SttError>> + Send + 'a>> {
        Box::pin(async move {
            if audio.len() > MAX_SAMPLES {
                return Err(SttError::TooLong);
            }
            if cancel.is_cancelled() {
                return Err(SttError::Cancelled);
            }
            // Antes de la ranura: sin memoria no se espera a nadie (ADR-37, W-13a).
            check_ram(self.ram)?;
            let permit = acquire_slot(&self.slot, cancel).await?;
            let wav = wav_bytes(audio, 16_000)
                .ok_or_else(|| SttError::Helper("no se pudo preparar el audio".into()))?;
            let request = Request {
                exe: self.files.bin_dir.join(WHISPER_EXE),
                args: whisper_args(
                    &self.files.model_dir.join(self.files.model.name),
                    self.threads,
                    audio.len(),
                ),
                cwd: self.files.bin_dir.clone(),
                memory_limit: MEMORY_LIMIT,
            };
            let files = self.files.clone();
            let launcher = Arc::clone(&self.launcher);
            // Verificar y lanzar en un hilo bloqueante: el permiso entra y vuelve con el hijo, así
            // nunca hay dos Whisper (la verificación y el `CreateProcess` bloquean).
            let launch_timeout = self.launch_timeout;
            let launching = run_detached(move || {
                let held = verify_files(&files)?;
                let child = launcher.launch(&request).map_err(helper_from_io)?;
                Ok::<_, SttError>((child, held, permit))
            });
            // shortcut: si se cancela o vence durante el lanzamiento, el hilo sigue y retiene la
            // ranura hasta acabar (su hijo, si llega a lanzarse, se suelta sin guardia); mejorarlo
            // con un lanzador cancelable.
            let launched = tokio::select! {
                biased;
                () = cancel.cancelled() => return Err(SttError::Cancelled),
                () = tokio::time::sleep(launch_timeout) => return Err(SttError::Timeout),
                r = launching => r,
            };
            // El plazo de la transcripción empieza al lanzar: verificar no lo gasta (#151).
            let deadline = request_timeout(audio.len());
            let (mut child, _held, permit) = launched
                .map_err(|e| SttError::Helper(format!("el lanzador no terminó: {e}")))??;
            let (stdin, stdout, stderr) =
                (child.take_stdin(), child.take_stdout(), child.take_stderr());
            let (Some(stdin), Some(stdout)) = (stdin, stdout) else {
                return Err(SttError::Helper(
                    "el hijo de Whisper se lanzó sin tuberías".into(),
                ));
            };
            let child = Arc::new(child);
            // El guardia mata el árbol si el futuro se suelta a medias (cancelación, plazo o caída).
            let _guard = KillGuard(Arc::clone(&child));
            // Tuberías a la vez: escribir stdin, vaciar stderr y leer stdout. Con una sola, el hijo
            // se bloquearía escribiendo en la otra.
            let stdin_thread = std::thread::spawn(move || write_wav(stdin, wav));
            let stderr_thread = std::thread::spawn(move || stderr.map(drain).unwrap_or_default());
            // El desborde avisa al momento para matar al hijo sin esperar a su plazo.
            let (overflow_tx, mut overflow_rx) = tokio::sync::oneshot::channel();
            let stdout_thread = std::thread::spawn(move || {
                let read = read_capped(stdout);
                if matches!(read, Ok((_, true))) {
                    // El receptor ya no existe si la petición acabó: no hay nadie a quien avisar.
                    if overflow_tx.send(()).is_err() {
                        tracing::debug!(
                            "voz: el desborde de Whisper llegó con la petición ya acabada"
                        );
                    }
                }
                read
            });

            let mut wait = {
                let child = Arc::clone(&child);
                tokio::task::spawn_blocking(move || child.wait(deadline))
            };
            let outcome = tokio::select! {
                biased;
                () = cancel.cancelled() => Outcome::Cancelled,
                () = tokio::time::sleep(deadline) => Outcome::Timeout,
                Ok(()) = &mut overflow_rx => Outcome::Overflow,
                r = &mut wait => Outcome::Exited(r),
            };
            // Tras `wait`: matar el árbol ANTES de unir a los lectores (un nieto puede retener las
            // tuberías). El error de `kill` se registra, no se traga.
            if let Err(e) = child.kill() {
                tracing::warn!("voz: no se pudo matar el hijo de Whisper: {e}");
                // Si el hijo ya había terminado solo, su resultado es válido: solo se registra.
                // shortcut: un nieto podría retener las tuberías y colgar los `join`; mejorarlo con
                // un plazo en los `join`.
                if !matches!(outcome, Outcome::Exited(Ok(Ok(_)))) {
                    // Sin `kill` no hay garantía de que `wait` ni los lectores vuelvan: se sueltan en
                    // vez de colgar la petición (el guardia lo reintenta al soltarse).
                    // shortcut: la ranura se libera con el hijo posiblemente vivo, mejorarlo con un
                    // reintento del `kill` en segundo plano que retenga el permiso.
                    return Err(match outcome {
                        Outcome::Cancelled => SttError::Cancelled,
                        Outcome::Timeout => SttError::Timeout,
                        _ => helper_from_io(e),
                    });
                }
            }
            let (exit, timed_out, cancelled, overflowed) = match outcome {
                Outcome::Exited(r) => (r, false, false, false),
                Outcome::Timeout => (wait.await, true, false, false),
                Outcome::Cancelled => (wait.await, false, true, false),
                Outcome::Overflow => (wait.await, false, false, true),
            };
            // El permiso se retiene hasta aquí, con el hijo ya muerto: nunca dos Whisper.
            let _ = &permit;
            let stdin_joined = join_thread(stdin_thread, "escribir el audio");
            let stderr_joined = join_thread(stderr_thread, "vaciar el stderr");
            let stdout_joined = join_thread(stdout_thread, "leer el stdout");
            if cancelled {
                return Err(SttError::Cancelled);
            }
            if timed_out {
                return Err(SttError::Timeout);
            }
            stdin_joined?;
            let stderr_tail = stderr_joined?;
            if overflowed {
                return Err(overflow_error());
            }
            let (out_buf, overflow) = stdout_joined?.map_err(|e| {
                SttError::Helper(format!("no se pudo leer el stdout de Whisper: {e}"))
            })?;
            let code = match exit {
                Ok(Ok(code)) => code,
                // El plazo de `wait` vence a la vez que el de la petición.
                Ok(Err(e)) if e.kind() == io::ErrorKind::TimedOut => return Err(SttError::Timeout),
                Ok(Err(e)) => return Err(helper_from_io(e)),
                Err(e) => {
                    return Err(SttError::Helper(format!(
                        "el hijo de Whisper no terminó: {e}"
                    )));
                }
            };
            if overflow {
                return Err(overflow_error());
            }
            if code != 0 {
                tracing::warn!(
                    "voz: stderr de Whisper: {:?}",
                    String::from_utf8_lossy(&stderr_tail)
                );
                return Err(SttError::Helper(format!(
                    "el hijo de Whisper terminó con código {code}"
                )));
            }
            // El texto sale por stdout, un segmento por línea (con `\r\n` en Windows): se unen con un
            // espacio. `understood` sanea el resto y descarta el texto vacío.
            let text = String::from_utf8_lossy(&out_buf)
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            understood(Ok(Heard {
                text,
                no_speech: None,
            }))
        })
    }
}

/// Cómo acabó la espera del hijo.
enum Outcome {
    /// El hijo terminó (o no se pudo recoger).
    Exited(Result<io::Result<u32>, tokio::task::JoinError>),
    Timeout,
    Cancelled,
    /// stdout pasó de [`STDOUT_CAP`].
    Overflow,
}

fn overflow_error() -> SttError {
    SttError::Helper("el hijo de Whisper escribió más de lo permitido en stdout".into())
}

/// Los argumentos fijos de `whisper-cli.exe`: modelo, español, hilos y sin adornos. El audio entra
/// por stdin (`-f -`) y el texto sale por stdout: ninguno va aquí. `-otxt` es obligatorio: con `-f -`
/// el nombre de salida es `-` y whisper-cli (b5907) deja de imprimir los segmentos; solo escribe en
/// stdout el formato pedido. `-bs 1 -bo 1`: búsqueda voraz, como en Linux (`dayana-stt`).
/// `-ac`: contexto del codificador según las `samples`, como en Linux. `threads` se acota a 1..=4.
fn whisper_args(model: &Path, threads: usize, samples: usize) -> Vec<OsString> {
    let threads = threads.clamp(1, 4).to_string();
    let audio_ctx = audio_ctx_for(samples).to_string();
    let mut args: Vec<OsString> = vec!["-m".into(), model.into()];
    args.extend(
        [
            "-l",
            "es",
            "-t",
            threads.as_str(),
            "-nt",
            "-np",
            "-nf",
            "-sns",
            "-bs",
            "1",
            "-bo",
            "1",
            "-ac",
            audio_ctx.as_str(),
            "-otxt",
            "-f",
            "-",
        ]
        .map(Into::into),
    );
    args
}

/// Comprueba la carpeta de los binarios y verifica el ejecutable, todas sus DLL y el modelo. Si algo falla, `Helper` con el nombre del
/// archivo (nunca la ruta) y no se lanza nada. Los descriptores se devuelven para retenerlos.
fn verify_files(files: &WhisperFiles) -> Result<Vec<Verified>, SttError> {
    check_bin_dir(&files.bin_dir).map_err(|e| SttError::Helper(e.to_string()))?;
    let mut held = Vec::with_capacity(files.binaries.len() + 1);
    for pinned in &files.binaries {
        held.push(verify(&files.bin_dir, pinned).map_err(|e| SttError::Helper(e.to_string()))?);
    }
    held.push(verify(&files.model_dir, &files.model).map_err(|e| SttError::Helper(e.to_string()))?);
    Ok(held)
}

/// Un fallo de E/S del hijo como [`SttError::Helper`]; el texto no lleva rutas.
fn helper_from_io(e: io::Error) -> SttError {
    SttError::Helper(format!("el hijo de Whisper: {e}"))
}

/// Escribe el WAV en stdin y cierra la tubería (el hijo ve el fin). Un fallo de E/S no se propaga
/// como texto: la lectura de stdout o el código de salida dirán qué pasó.
fn write_wav(mut stdin: Box<dyn Write + Send>, wav: Vec<u8>) {
    if let Err(e) = stdin.write_all(&wav) {
        tracing::debug!("voz: escribir el audio en stdin de Whisper: {e}");
    }
    if let Err(e) = stdin.flush() {
        tracing::debug!("voz: vaciar stdin de Whisper: {e}");
    }
}

/// Lee stdout con tope: por encima de [`STDOUT_CAP`] deja de leer y marca el desborde; el hijo
/// desbocado lo mata quien llama. Un error de lectura no es el fin de la salida y se propaga, salvo
/// `BrokenPipe`, que es el EOF de una tubería cuyo extremo de escritura se cerró.
fn read_capped(mut stdout: Box<dyn Read + Send>) -> io::Result<(Vec<u8>, bool)> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        match stdout.read(&mut chunk) {
            Ok(0) => break,
            // En Windows, el cierre normal de una tubería propia llega como `BrokenPipe` (109).
            Err(e) if e.kind() == io::ErrorKind::BrokenPipe => break,
            Err(e) => return Err(e),
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if buf.len() > STDOUT_CAP {
                    return Ok((buf, true));
                }
            }
        }
    }
    Ok((buf, false))
}

/// Une un hilo de E/S del hijo; un pánico es un fallo del ayudante, no «no se entendió».
fn join_thread<T>(handle: std::thread::JoinHandle<T>, what: &str) -> Result<T, SttError> {
    handle
        .join()
        .map_err(|_| SttError::Helper(format!("un hilo del hijo de Whisper falló al {what}")))
}

#[cfg(test)]
mod tests {
    // En pruebas, un fallo de preparación debe abortar con mensaje.
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use std::path::Path;
    use std::sync::{Condvar, Mutex};
    use std::time::Duration;

    use dayana_voice::stt_wire::MAX_SAMPLES;
    use dayana_voice::wav::wav_bytes;
    use tempfile::TempDir;

    use super::super::{READY_TIMEOUT, request_timeout};
    use super::*;
    #[cfg(windows)]
    use crate::voice::helper::tap::TapLauncher;
    use crate::voice::verified::{close_to_others, open_to_others};

    const ABC_SHA256: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    const AUDIO: [f32; 4] = [0.0, 0.5, -0.5, 0.25];
    /// Tope real de cualquier bloqueo del doble: una GREEN mala falla en vez de colgar la prueba.
    const STUCK: Duration = Duration::from_secs(5);

    /// Cómo se porta el hijo falso.
    #[derive(Clone)]
    enum Script {
        /// Lee stdin entero, escribe `stderr` bytes de diagnóstico, luego `stdout`, y sale.
        Reply {
            stdout: Vec<u8>,
            stderr: usize,
            code: u32,
        },
        /// stdout sin fin.
        Endless,
        /// No contesta nunca.
        Hang,
        /// Ni siquiera lee stdin: escribirle bloquea.
        Deaf,
        /// Sale con 0, pero un nieto retiene las tuberías hasta `kill`.
        Lingering(Vec<u8>),
        /// La barrera falla.
        NoBarrier,
        /// Responde bien, pero stdout se rompe (error de lectura, no EOF) tras los bytes dados.
        ReadFails(Vec<u8>),
        /// Responde bien, sale solo y `kill` falla (el hijo ya había terminado).
        ExitsKillFails(Vec<u8>),
        /// Responde, pero el hilo que lee stdout entra en pánico.
        ReaderPanics,
        /// No contesta, `kill` falla y las tuberías no se liberan hasta `STUCK`.
        Stuck,
        /// No contesta y `wait` da `TimedOut` al momento (el plazo de `wait` y el de la petición
        /// vencen a la vez).
        WaitTimesOut,
        /// El lanzamiento tarda `Duration` y después va como `Hang`.
        SlowLaunch(Duration),
        /// El lanzamiento no vuelve hasta `STUCK` y entonces falla.
        HangLaunch,
    }

    fn reply(text: &str) -> Script {
        Script::Reply {
            stdout: text.into(),
            stderr: 0,
            code: 0,
        }
    }

    #[derive(Default)]
    struct State {
        stdin: Vec<u8>,
        stdin_closed: bool,
        stderr_done: bool,
        /// El hijo ya se está usando (E/S o `wait`).
        busy: bool,
        killed: bool,
        served: usize,
        /// Archivos abiertos por este proceso durante `wait` (solo Linux).
        open_at_wait: Vec<PathBuf>,
    }

    struct Proc {
        script: Script,
        state: Mutex<State>,
        changed: Condvar,
    }

    impl Proc {
        fn update<T>(&self, f: impl FnOnce(&mut State) -> T) -> T {
            let out = f(&mut self.state.lock().unwrap());
            self.changed.notify_all();
            out
        }

        /// Bloquea hasta que `ready`, como mucho `limit`.
        fn until(&self, limit: Duration, ready: impl Fn(&State) -> bool) -> io::Result<()> {
            let state = self.state.lock().unwrap();
            let (_state, wait) = self
                .changed
                .wait_timeout_while(state, limit, |s| !ready(s))
                .unwrap();
            if wait.timed_out() {
                Err(io::ErrorKind::TimedOut.into())
            } else {
                Ok(())
            }
        }

        /// stdin cerrado y, si hay diagnóstico, stderr vaciado: como un hijo que se bloquea si
        /// nadie lee su stderr.
        fn answered(&self, s: &State) -> bool {
            match self.script {
                Script::Reply { stderr, .. } => s.stdin_closed && (stderr == 0 || s.stderr_done),
                Script::Lingering(_)
                | Script::ReadFails(_)
                | Script::ReaderPanics
                | Script::ExitsKillFails(_) => s.stdin_closed,
                _ => false,
            }
        }

        fn killed(&self) -> bool {
            self.state.lock().unwrap().killed
        }
    }

    struct FakeStdin(Arc<Proc>);

    impl Write for FakeStdin {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.update(|s| s.busy = true);
            if matches!(self.0.script, Script::Deaf | Script::Stuck) {
                self.0.until(STUCK, |s| s.killed)?;
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            self.0.update(|s| s.stdin.extend_from_slice(buf));
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Drop for FakeStdin {
        fn drop(&mut self) {
            self.0.update(|s| s.stdin_closed = true);
        }
    }

    struct FakeStdout {
        proc: Arc<Proc>,
        sent: usize,
    }

    impl Read for FakeStdout {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let proc = Arc::clone(&self.proc);
            proc.update(|s| s.busy = true);
            let n = match &proc.script {
                Script::Reply { stdout, .. }
                | Script::Lingering(stdout)
                | Script::ExitsKillFails(stdout) => {
                    proc.until(STUCK, |s| s.killed || proc.answered(s))?;
                    // Lo ya escrito en la tubería se sigue leyendo aunque se mate al hijo.
                    if !proc.answered(&proc.state.lock().unwrap()) {
                        return Ok(0);
                    }
                    let left = &stdout[self.sent..];
                    if left.is_empty() && matches!(proc.script, Script::Lingering(_)) {
                        proc.until(STUCK, |s| s.killed)?;
                    }
                    let n = left.len().min(buf.len());
                    buf[..n].copy_from_slice(&left[..n]);
                    n
                }
                Script::ReadFails(stdout) => {
                    proc.until(STUCK, |s| s.killed || proc.answered(s))?;
                    if !proc.answered(&proc.state.lock().unwrap()) {
                        return Ok(0);
                    }
                    let left = &stdout[self.sent..];
                    if left.is_empty() {
                        return Err(io::Error::other("tubería rota"));
                    }
                    let n = left.len().min(buf.len());
                    buf[..n].copy_from_slice(&left[..n]);
                    n
                }
                Script::ReaderPanics => {
                    proc.until(STUCK, |s| s.killed || proc.answered(s))?;
                    panic!("el lector de stdout se rompió");
                }
                Script::Endless => {
                    if proc.killed() {
                        return Ok(0);
                    }
                    // Freno para que una lectura sin tope no agote la memoria.
                    if self.sent > 64 * STDOUT_CAP {
                        return Err(io::Error::other("stdout leído sin tope"));
                    }
                    buf.fill(b'a');
                    buf.len()
                }
                _ => {
                    proc.until(STUCK, |s| s.killed)?;
                    0
                }
            };
            self.sent += n;
            proc.update(|s| s.served += n);
            Ok(n)
        }
    }

    struct FakeStderr {
        proc: Arc<Proc>,
        sent: usize,
    }

    impl Read for FakeStderr {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if let Script::Reply { stderr, .. } = self.proc.script {
                let n = (stderr - self.sent).min(buf.len());
                buf[..n].fill(b'e');
                self.sent += n;
                if n == 0 {
                    self.proc.update(|s| s.stderr_done = true);
                }
                return Ok(n);
            }
            self.proc.until(STUCK, |s| s.killed)?;
            Ok(0)
        }
    }

    struct FakeChild(Arc<Proc>);

    impl HelperChild for FakeChild {
        fn take_stdin(&mut self) -> Option<Box<dyn Write + Send>> {
            Some(Box::new(FakeStdin(Arc::clone(&self.0))))
        }

        fn take_stdout(&mut self) -> Option<Box<dyn Read + Send>> {
            Some(Box::new(FakeStdout {
                proc: Arc::clone(&self.0),
                sent: 0,
            }))
        }

        fn take_stderr(&mut self) -> Option<Box<dyn Read + Send>> {
            Some(Box::new(FakeStderr {
                proc: Arc::clone(&self.0),
                sent: 0,
            }))
        }

        fn wait(&self, timeout: Duration) -> io::Result<u32> {
            if matches!(self.0.script, Script::WaitTimesOut) {
                return Err(io::ErrorKind::TimedOut.into());
            }
            let open = open_files();
            self.0.update(|s| {
                s.busy = true;
                s.open_at_wait = open;
            });
            self.0
                .until(timeout.min(STUCK), |s| s.killed || self.0.answered(s))?;
            let state = self.0.state.lock().unwrap();
            Ok(match self.0.script {
                Script::Reply { code, .. } if self.0.answered(&state) => code,
                Script::Lingering(_)
                | Script::ReadFails(_)
                | Script::ReaderPanics
                | Script::ExitsKillFails(_)
                    if self.0.answered(&state) =>
                {
                    0
                }
                // Muerto por `kill`: `TerminateJobObject` da 1.
                _ => 1,
            })
        }

        fn kill(&self) -> io::Result<()> {
            if matches!(self.0.script, Script::Stuck | Script::ExitsKillFails(_)) {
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

        /// Cede hasta que el primer hijo se esté usando. Ceder (y no dormir) impide que el reloj
        /// parado de tokio se adelante solo.
        async fn running(&self) {
            let start = std::time::Instant::now();
            loop {
                let busy = self
                    .children
                    .lock()
                    .unwrap()
                    .first()
                    .is_some_and(|p| p.state.lock().unwrap().busy);
                if busy {
                    return;
                }
                assert!(start.elapsed() < STUCK, "el hijo no llegó a usarse");
                tokio::task::yield_now().await;
            }
        }
    }

    struct FakeLauncher {
        script: Script,
        log: Arc<Log>,
    }

    impl Launcher for FakeLauncher {
        type Child = FakeChild;

        fn launch(&self, request: &Request) -> io::Result<FakeChild> {
            self.log.requests.lock().unwrap().push(request.clone());
            if matches!(self.script, Script::NoBarrier) {
                return Err(io::Error::other("CreateRestrictedToken falló"));
            }
            let script = match &self.script {
                Script::SlowLaunch(delay) => {
                    std::thread::sleep(*delay);
                    Script::Hang
                }
                Script::HangLaunch => {
                    std::thread::sleep(STUCK);
                    return Err(io::Error::other("el lanzamiento se colgó"));
                }
                other => other.clone(),
            };
            let proc = Arc::new(Proc {
                script,
                state: Mutex::default(),
                changed: Condvar::new(),
            });
            self.log.children.lock().unwrap().push(Arc::clone(&proc));
            Ok(FakeChild(proc))
        }
    }

    fn open_files() -> Vec<PathBuf> {
        if !cfg!(target_os = "linux") {
            return Vec::new();
        }
        std::fs::read_dir("/proc/self/fd")
            .expect("/proc/self/fd")
            // Un descriptor puede cerrarse entre el listado y la lectura.
            .filter_map(|e| std::fs::read_link(e.ok()?.path()).ok())
            .collect()
    }

    fn pinned(name: &'static str) -> Pinned {
        Pinned {
            name,
            size: 3,
            sha256: ABC_SHA256,
        }
    }

    fn plenty() -> io::Result<RamInfo> {
        Ok(RamInfo {
            total_mb: 16_000,
            avail_mb: 8_000,
        })
    }

    fn scarce() -> io::Result<RamInfo> {
        Ok(RamInfo {
            total_mb: 16_000,
            avail_mb: 100,
        })
    }

    struct Rig {
        _dir: TempDir,
        files: WhisperFiles,
        slot: Arc<Semaphore>,
        log: Arc<Log>,
    }

    impl Rig {
        fn new() -> Rig {
            let dir = tempfile::tempdir().expect("tmp");
            // Canónica solo en Linux (para comparar con `/proc/self/fd`): en Windows daría un
            // prefijo `\\?\` que la barrera rechaza.
            let root = if cfg!(target_os = "linux") {
                dir.path().canonicalize().expect("ruta")
            } else {
                dir.path().to_path_buf()
            };
            let files = WhisperFiles {
                bin_dir: root.join("bin"),
                binaries: vec![pinned(WHISPER_EXE), pinned("whisper.dll")],
                model_dir: root.join("models"),
                model: pinned("ggml-prueba.bin"),
            };
            for (base, p) in all(&files) {
                std::fs::create_dir_all(base).expect("carpeta");
                close_to_others(base);
                std::fs::write(base.join(p.name), "abc").expect("escribir");
                verify(base, &p).expect("la fixture pasa la barrera");
            }
            Rig {
                _dir: dir,
                files,
                slot: Arc::new(Semaphore::new(1)),
                log: Arc::default(),
            }
        }

        fn stt(
            &self,
            script: Script,
            threads: usize,
            ram: fn() -> io::Result<RamInfo>,
        ) -> CliTranscriber<FakeLauncher> {
            let launcher = FakeLauncher {
                script,
                log: Arc::clone(&self.log),
            };
            CliTranscriber::new(
                launcher,
                self.files.clone(),
                threads,
                Arc::clone(&self.slot),
                ram,
            )
        }

        async fn run(&self, script: Script) -> Result<Heard, SttError> {
            self.stt(script, 2, plenty)
                .transcribe(&AUDIO, &CancellationToken::new())
                .await
        }

        /// La ranura puede soltarse un instante después, cuando acaban los hilos del hijo.
        async fn slot_is_free(&self) {
            let start = std::time::Instant::now();
            while self.slot.available_permits() != 1 {
                assert!(start.elapsed() < STUCK, "la ranura no se soltó");
                tokio::task::yield_now().await;
            }
        }
    }

    fn all(files: &WhisperFiles) -> Vec<(&Path, Pinned)> {
        files
            .binaries
            .iter()
            .map(|p| (files.bin_dir.as_path(), *p))
            .chain([(files.model_dir.as_path(), files.model)])
            .collect()
    }

    fn helper_message(result: Result<Heard, SttError>) -> String {
        match result {
            Err(SttError::Helper(m)) => m,
            other => panic!("se esperaba SttError::Helper: {other:?}"),
        }
    }

    #[tokio::test]
    async fn el_wav_va_por_stdin_y_el_texto_sale_por_stdout() {
        let rig = Rig::new();
        let heard = rig.run(reply(" Qué hora es\n")).await;
        assert_eq!(
            heard,
            Ok(Heard {
                text: "Qué hora es".into(),
                no_speech: None,
            })
        );
        let child = rig.log.child(0);
        {
            // El guardia se acota para no cruzar el await de más abajo.
            let state = child.state.lock().unwrap();
            assert_eq!(state.stdin, wav_bytes(&AUDIO, 16_000).expect("wav"));
            assert!(state.stdin_closed);
            assert!(state.killed, "no queda nada vivo tras la petición");
        }
        rig.slot_is_free().await;
    }

    #[tokio::test]
    async fn las_lineas_de_otxt_en_modo_texto_se_unen_con_un_espacio() {
        let heard = Rig::new().run(reply("Hola.\r\n\r\n ¿Qué tal?\r\n")).await;
        assert_eq!(heard.expect("texto").text, "Hola. ¿Qué tal?");
    }

    #[tokio::test]
    async fn los_argumentos_son_fijos_y_no_llevan_audio_ni_texto() {
        let rig = Rig::new();
        rig.run(reply("hola")).await.expect("texto");
        let model = rig.files.model_dir.join("ggml-prueba.bin");
        let mut args: Vec<OsString> = vec!["-m".into(), model.into()];
        args.extend(
            [
                "-l", "es", "-t", "2", "-nt", "-np", "-nf", "-sns", "-bs", "1", "-bo", "1", "-ac",
                "384", "-otxt", "-f", "-",
            ]
            .map(Into::into),
        );
        assert_eq!(
            *rig.log.requests.lock().unwrap(),
            vec![Request {
                exe: rig.files.bin_dir.join("whisper-cli.exe"),
                args,
                cwd: rig.files.bin_dir.clone(),
                memory_limit: 1 << 30,
            }]
        );
    }

    #[test]
    fn el_contexto_del_codificador_sigue_a_la_duracion_como_en_linux() {
        for (secs, ctx) in [(0, "384"), (3, "384"), (10, "650"), (30, "1500")] {
            let args = whisper_args(Path::new("m"), 4, secs * 16_000);
            let at = args.iter().position(|a| a == "-ac").expect("-ac");
            assert_eq!(args[at + 1], *ctx, "{secs} s");
        }
    }

    #[tokio::test]
    async fn los_hilos_se_acotan_de_1_a_4() {
        for (asked, used) in [(0, "1"), (1, "1"), (4, "4"), (64, "4")] {
            let rig = Rig::new();
            rig.stt(reply("hola"), asked, plenty)
                .transcribe(&AUDIO, &CancellationToken::new())
                .await
                .expect("texto");
            let requests = rig.log.requests.lock().unwrap();
            let at = requests[0].args.iter().position(|a| a == "-t").expect("-t");
            assert_eq!(requests[0].args[at + 1], *used, "pedidos {asked}");
        }
    }

    #[tokio::test]
    async fn cada_peticion_lanza_un_hijo_nuevo() {
        let rig = Rig::new();
        let mut stt = rig.stt(reply("hola"), 2, plenty);
        let cancel = CancellationToken::new();
        stt.transcribe(&AUDIO, &cancel).await.expect("primera");
        stt.transcribe(&AUDIO, &cancel).await.expect("segunda");
        assert_eq!(rig.log.attempts(), 2);
        assert!(rig.log.child(0).killed() && rig.log.child(1).killed());
    }

    #[tokio::test]
    async fn un_texto_vacio_o_que_no_es_utf8_no_es_una_orden() {
        for stdout in [&b" \n"[..], &b"hola \xff\n"[..]] {
            let rig = Rig::new();
            let script = Script::Reply {
                stdout: stdout.to_vec(),
                stderr: 0,
                code: 0,
            };
            assert_eq!(rig.run(script).await, Err(SttError::Empty), "{stdout:?}");
            assert_eq!(rig.log.attempts(), 1);
        }
    }

    #[tokio::test]
    async fn si_la_barrera_falla_es_error_y_no_se_lanza_nada() {
        let rig = Rig::new();
        let message = helper_message(rig.run(Script::NoBarrier).await);
        assert!(message.contains("CreateRestrictedToken"), "{message}");
        assert_eq!(rig.log.attempts(), 1, "sin reintento por otro camino");
        assert!(rig.log.children.lock().unwrap().is_empty());
        rig.slot_is_free().await;
    }

    /// #112: con todos los archivos buenos, una carpeta que otros pueden escribir no lanza nada.
    #[cfg_attr(
        windows,
        ignore = "PC real: Wine 10 no guarda las DACL y no tiene `icacls`"
    )]
    #[tokio::test]
    async fn una_carpeta_de_binarios_abierta_no_lanza_nada() {
        let rig = Rig::new();
        check_bin_dir(&rig.files.bin_dir).expect("control");
        open_to_others(&rig.files.bin_dir);
        let message = helper_message(rig.run(reply("hola")).await);
        assert!(message.contains("carpeta «bin»"), "{message}");
        assert_eq!(rig.log.attempts(), 0);
        rig.slot_is_free().await;
    }

    #[tokio::test]
    async fn un_binario_o_modelo_que_no_verifica_no_se_lanza() {
        for i in 0..3 {
            for damage in [Some("abd"), None] {
                let rig = Rig::new();
                let (base, p) = all(&rig.files)[i];
                match damage {
                    Some(content) => std::fs::write(base.join(p.name), content).expect("dañar"),
                    None => std::fs::remove_file(base.join(p.name)).expect("borrar"),
                }
                let message = helper_message(rig.run(reply("hola")).await);
                assert!(message.contains(p.name), "{message}");
                assert!(
                    !message.contains(base.to_str().expect("utf-8")),
                    "sin rutas: {message}"
                );
                assert_eq!(rig.log.attempts(), 0, "{} {damage:?}", p.name);
                rig.slot_is_free().await;
            }
        }
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn los_archivos_verificados_siguen_abiertos_mientras_vive_el_hijo() {
        let rig = Rig::new();
        rig.run(reply("hola")).await.expect("texto");
        let child = rig.log.child(0);
        let state = child.state.lock().unwrap();
        for (base, p) in all(&rig.files) {
            assert!(
                state.open_at_wait.contains(&base.join(p.name)),
                "{} se soltó antes de acabar el hijo",
                p.name
            );
        }
    }

    #[test]
    fn la_lista_fijada_lleva_el_ejecutable_todas_sus_dll_y_el_modelo() {
        let files = WhisperFiles::pinned("/b".into(), "/m".into(), "ggml-small-q5_1.bin")
            .expect("en la tabla");
        let mut names: Vec<_> = files.binaries.iter().map(|p| p.name).collect();
        names.sort_unstable();
        assert_eq!(
            names,
            [
                "ggml-base.dll",
                "ggml-cpu-alderlake.dll",
                "ggml-cpu-cannonlake.dll",
                "ggml-cpu-cascadelake.dll",
                "ggml-cpu-haswell.dll",
                "ggml-cpu-icelake.dll",
                "ggml-cpu-sandybridge.dll",
                "ggml-cpu-skylakex.dll",
                "ggml-cpu-sse42.dll",
                "ggml-cpu-x64.dll",
                "ggml.dll",
                "whisper-cli.exe",
                "whisper.dll",
            ]
        );
        assert_eq!(files.model.name, "ggml-small-q5_1.bin");
        assert_eq!(files.bin_dir, Path::new("/b"));
        assert_eq!(files.model_dir, Path::new("/m"));
        assert!(matches!(
            WhisperFiles::pinned("/b".into(), "/m".into(), "ggml-otro.bin"),
            Err(VerifyError::Unknown(n)) if n == "ggml-otro.bin"
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn el_plazo_mata_al_hijo() {
        for script in [Script::Hang, Script::Deaf] {
            let rig = Rig::new();
            let mut stt = rig.stt(script, 2, plenty);
            let cancel = CancellationToken::new();
            // 5 s de audio: el suelo de 30 s.
            let audio = vec![0.0; 5 * 16_000];
            let deadline = request_timeout(audio.len());
            let mut work = stt.transcribe(&audio, &cancel);
            tokio::select! {
                biased;
                r = &mut work => panic!("acabó sin usar el hijo: {r:?}"),
                () = rig.log.running() => {}
            }
            assert_eq!(rig.slot.available_permits(), 0, "la ranura sigue tomada");
            tokio::select! {
                biased;
                r = &mut work => panic!("acabó antes del plazo: {r:?}"),
                () = tokio::time::advance(deadline - Duration::from_secs(1)) => {}
            }
            assert!(!rig.log.child(0).killed(), "muerto antes del plazo");
            tokio::time::advance(Duration::from_secs(2)).await;
            assert_eq!(work.await, Err(SttError::Timeout));
            assert!(rig.log.child(0).killed());
            rig.slot_is_free().await;
        }
    }

    #[tokio::test]
    async fn cancelar_mata_al_hijo() {
        for script in [Script::Hang, Script::Deaf] {
            let rig = Rig::new();
            let mut stt = rig.stt(script, 2, plenty);
            let cancel = CancellationToken::new();
            let mut work = stt.transcribe(&AUDIO, &cancel);
            tokio::select! {
                biased;
                r = &mut work => panic!("acabó sin usar el hijo: {r:?}"),
                () = rig.log.running() => {}
            }
            cancel.cancel();
            assert_eq!(work.await, Err(SttError::Cancelled));
            assert!(rig.log.child(0).killed());
            rig.slot_is_free().await;
        }
    }

    #[tokio::test]
    async fn soltar_el_futuro_mata_al_hijo() {
        let rig = Rig::new();
        let mut stt = rig.stt(Script::Hang, 2, plenty);
        let cancel = CancellationToken::new();
        let mut work = stt.transcribe(&AUDIO, &cancel);
        tokio::select! {
            biased;
            r = &mut work => panic!("acabó sin usar el hijo: {r:?}"),
            () = rig.log.running() => {}
        }
        drop(work);
        assert!(rig.log.child(0).killed());
        rig.slot_is_free().await;
    }

    #[tokio::test]
    async fn stdout_tiene_un_tope_de_64_kib() {
        let rig = Rig::new();
        rig.run(reply(&"a".repeat(64 * 1024)))
            .await
            .expect("justo en el tope");
        helper_message(rig.run(reply(&"a".repeat(64 * 1024 + 1))).await);

        let rig = Rig::new();
        helper_message(rig.run(Script::Endless).await);
        let child = rig.log.child(0);
        assert!(child.killed());
        let served = child.state.lock().unwrap().served;
        assert!(served <= 2 * 64 * 1024, "leyó {served} bytes");
        rig.slot_is_free().await;
    }

    #[tokio::test]
    async fn stderr_se_vacia_a_la_vez_que_stdout() {
        let rig = Rig::new();
        let script = Script::Reply {
            stdout: b"hola".to_vec(),
            stderr: 1 << 20,
            code: 0,
        };
        assert_eq!(rig.run(script).await.expect("texto").text, "hola");
    }

    #[tokio::test]
    async fn un_nieto_con_la_tuberia_abierta_no_cuelga() {
        let rig = Rig::new();
        let heard = rig.run(Script::Lingering(b"hola".to_vec())).await;
        assert_eq!(heard.expect("texto").text, "hola");
        assert!(rig.log.child(0).killed());
    }

    #[tokio::test]
    async fn un_codigo_de_salida_distinto_de_0_es_error_sin_el_texto() {
        let rig = Rig::new();
        let script = Script::Reply {
            stdout: b"frase privada".to_vec(),
            stderr: 0,
            code: 3,
        };
        let message = helper_message(rig.run(script).await);
        assert!(message.contains('3'), "{message}");
        assert!(!message.contains("privada"), "{message}");
        rig.slot_is_free().await;
    }

    #[tokio::test(start_paused = true)]
    async fn con_poca_ram_no_se_lanza_ni_se_espera_la_ranura() {
        let rig = Rig::new();
        let _other = rig.slot.try_acquire().expect("libre");
        let before = tokio::time::Instant::now();
        let heard = rig
            .stt(reply("hola"), 2, scarce)
            .transcribe(&AUDIO, &CancellationToken::new())
            .await;
        assert_eq!(heard, Err(SttError::NoMemory));
        assert_eq!(before.elapsed(), Duration::ZERO);
        assert_eq!(rig.log.attempts(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn con_la_ranura_ocupada_es_busy_sin_lanzar() {
        let rig = Rig::new();
        let _other = rig.slot.try_acquire().expect("libre");
        let before = tokio::time::Instant::now();
        assert_eq!(rig.run(reply("hola")).await, Err(SttError::Busy));
        assert!(before.elapsed() >= READY_TIMEOUT);
        assert_eq!(rig.log.attempts(), 0);
    }

    #[tokio::test]
    async fn cancelado_antes_de_empezar_no_lanza() {
        let rig = Rig::new();
        let cancel = CancellationToken::new();
        cancel.cancel();
        let heard = rig
            .stt(reply("hola"), 2, plenty)
            .transcribe(&AUDIO, &cancel)
            .await;
        assert_eq!(heard, Err(SttError::Cancelled));
        assert_eq!(rig.log.attempts(), 0);
    }

    // ---- #112: lo que faltaba ----

    /// Cuánto puede tardar en volver algo que no debe esperar a nada del hijo (lejos de `STUCK`).
    const PROMPT: Duration = Duration::from_millis(2_000);

    /// #112: un error de lectura de stdout no es el fin de la salida: no se da por bueno un texto
    /// escrito a medias.
    /// Falla hoy porque `read_capped` trata el `Err` como EOF y devuelve «hola».
    #[tokio::test]
    async fn un_error_de_lectura_de_stdout_no_es_fin_de_salida() {
        let rig = Rig::new();
        let message = helper_message(rig.run(Script::ReadFails(b"hola".to_vec())).await);
        assert!(message.contains("stdout"), "{message}");
        rig.slot_is_free().await;
    }

    /// Un lector que da `data` y luego un error de tipo `kind`.
    struct ThenErr(Vec<u8>, io::ErrorKind);

    impl Read for ThenErr {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.0.is_empty() {
                return Err(self.1.into());
            }
            let n = self.0.len().min(buf.len());
            buf[..n].copy_from_slice(&self.0[..n]);
            self.0.drain(..n);
            Ok(n)
        }
    }

    /// #112: `BrokenPipe` tras los datos es el EOF (cierre normal en Windows); otro error se propaga.
    #[test]
    fn broken_pipe_es_eof_y_otro_error_se_propaga() {
        let ok = read_capped(Box::new(ThenErr(
            b"hola".to_vec(),
            io::ErrorKind::BrokenPipe,
        )));
        assert_eq!(ok.expect("BrokenPipe es EOF"), (b"hola".to_vec(), false));
        let err = read_capped(Box::new(ThenErr(b"hola".to_vec(), io::ErrorKind::Other)));
        assert!(err.is_err());
    }

    /// #112: si el hijo terminó solo y `kill` falla, el texto es válido (el fallo solo se registra).
    #[tokio::test]
    async fn kill_fallido_con_el_hijo_ya_terminado_da_el_resultado() {
        let rig = Rig::new();
        let heard = rig.run(Script::ExitsKillFails(b"hola".to_vec())).await;
        assert_eq!(heard.expect("resultado válido").text, "hola");
    }

    /// #112: el pánico del hilo lector es un fallo del ayudante, no «no se entendió».
    /// Falla hoy porque `join_thread` devuelve el valor por defecto y sale `Empty`.
    #[tokio::test]
    async fn un_panico_del_lector_no_es_no_se_entendio() {
        let rig = Rig::new();
        let heard = rig.run(Script::ReaderPanics).await;
        assert!(matches!(heard, Err(SttError::Helper(_))), "{heard:?}");
    }

    /// #112: tras un `kill` fallido, cancelar no cuelga el futuro esperando a los hilos de E/S
    /// (que siguen bloqueados): se devuelve en un plazo corto.
    /// Falla hoy porque `wait.await` y los `join` no tienen plazo y tardan hasta `STUCK` (5 s).
    #[tokio::test]
    async fn tras_un_kill_fallido_cancelar_no_cuelga() {
        let rig = Rig::new();
        let mut stt = rig.stt(Script::Stuck, 2, plenty);
        let cancel = CancellationToken::new();
        let mut work = stt.transcribe(&AUDIO, &cancel);
        tokio::select! {
            biased;
            r = &mut work => panic!("acabó sin usar el hijo: {r:?}"),
            () = rig.log.running() => {}
        }
        cancel.cancel();
        let start = std::time::Instant::now();
        assert_eq!(work.await, Err(SttError::Cancelled));
        assert!(start.elapsed() < PROMPT, "tardó {:?}", start.elapsed());
    }

    /// #112: una verificación o un lanzamiento lentos atienden `cancel`.
    /// Falla hoy porque el `spawn_blocking` se espera sin `select` con `cancel` (1,5 s aquí).
    #[tokio::test]
    async fn cancelar_durante_el_lanzamiento_no_espera_a_que_acabe() {
        let rig = Rig::new();
        let mut stt = rig.stt(Script::SlowLaunch(Duration::from_millis(1_500)), 2, plenty);
        let cancel = CancellationToken::new();
        let mut work = stt.transcribe(&AUDIO, &cancel);
        let start = std::time::Instant::now();
        tokio::select! {
            biased;
            r = &mut work => panic!("acabó antes de lanzar: {r:?}"),
            () = async { while rig.log.attempts() == 0 { tokio::task::yield_now().await } } => {}
        }
        cancel.cancel();
        assert_eq!(work.await, Err(SttError::Cancelled));
        assert!(
            start.elapsed() < Duration::from_millis(1_000),
            "{:?}",
            start.elapsed()
        );
    }

    /// #112: un lanzamiento que no vuelve vence con el plazo de lanzamiento (`Timeout`).
    /// Falla hoy porque no hay plazo: tarda `STUCK` reales y acaba en `Helper`.
    #[tokio::test(start_paused = true)]
    async fn un_lanzamiento_colgado_vence_con_el_plazo() {
        let rig = Rig::new();
        let start = std::time::Instant::now();
        assert_eq!(rig.run(Script::HangLaunch).await, Err(SttError::Timeout));
        assert!(start.elapsed() < PROMPT, "tardó {:?}", start.elapsed());
    }

    /// El futuro sigue pendiente tras ceder muchas veces (sin dejar que el reloj parado avance solo).
    async fn assert_still_pending<F>(work: &mut F, why: &str)
    where
        F: Future<Output = Result<Heard, SttError>> + Unpin,
    {
        tokio::select! {
            biased;
            r = work => panic!("{why}: {r:?}"),
            () = async { for _ in 0..200 { tokio::task::yield_now().await } } => {}
        }
    }

    /// #151: el peor caso de Windows (remoto + lanzar + petición máxima) cabe en la ventana de la
    /// transcripción del bucle de voz.
    #[test]
    fn el_peor_caso_de_windows_cabe_en_la_ventana_de_transcripcion() {
        use crate::voice::stt::fallback::REMOTE_TIMEOUT;
        use crate::voice::voice_loop::TRANSCRIBE_WINDOW;
        let peor = REMOTE_TIMEOUT + LAUNCH_TIMEOUT + request_timeout(MAX_SAMPLES);
        assert_eq!(peor, Duration::from_secs(83));
        assert!(
            peor <= TRANSCRIBE_WINDOW,
            "{peor:?} > {TRANSCRIBE_WINDOW:?}"
        );
    }

    /// #151: verificar y lanzar (13 binarios y el modelo, ~13 s en depuración) no gasta el plazo de
    /// la transcripción: este empieza al lanzar. Un lanzamiento más largo que `request_timeout`
    /// pero dentro del plazo de lanzamiento sigue vivo, y el hijo tiene entonces su plazo completo.
    /// El plazo de lanzamiento se amplía en la prueba: el real (30 s) es igual al suelo de
    /// `request_timeout`, y no cabría un lanzamiento «más largo que la petición y menos que él».
    /// Falla hoy porque `request_timeout` corre desde antes de verificar y da `Timeout` al lanzar.
    #[tokio::test(start_paused = true)]
    async fn el_plazo_de_la_transcripcion_empieza_al_lanzar() {
        let rig = Rig::new();
        let deadline = request_timeout(AUDIO.len());
        let mut stt = rig
            .stt(Script::SlowLaunch(Duration::from_millis(300)), 2, plenty)
            .with_launch_timeout(deadline + Duration::from_secs(20));
        let cancel = CancellationToken::new();
        let mut work = stt.transcribe(&AUDIO, &cancel);
        tokio::select! {
            biased;
            r = &mut work => panic!("acabó antes de lanzar: {r:?}"),
            () = async { while rig.log.attempts() == 0 { tokio::task::yield_now().await } } => {}
        }
        // El reloj pasa del plazo de la petición mientras el lanzamiento sigue en marcha.
        tokio::time::advance(deadline + Duration::from_secs(1)).await;
        assert_still_pending(
            &mut work,
            "el lanzamiento gastó el plazo de la transcripción",
        )
        .await;
        tokio::select! {
            biased;
            r = &mut work => panic!("acabó sin usar el hijo: {r:?}"),
            () = rig.log.running() => {}
        }
        // Ya lanzado, el hijo tiene su plazo entero desde ese momento.
        tokio::time::advance(deadline - Duration::from_secs(1)).await;
        assert_still_pending(&mut work, "el hijo no tuvo su plazo completo").await;
        assert!(!rig.log.child(0).killed(), "muerto antes de su plazo");
        tokio::time::advance(Duration::from_secs(2)).await;
        assert_eq!(work.await, Err(SttError::Timeout));
        assert!(rig.log.child(0).killed());
        rig.slot_is_free().await;
    }

    /// #151: un lanzamiento que no vuelve vence al cumplirse el plazo de lanzamiento, no
    /// `request_timeout` (ampliado en la prueba, como en la anterior).
    /// Falla hoy porque vence con `request_timeout`, antes del plazo de lanzamiento.
    #[tokio::test(start_paused = true)]
    async fn un_lanzamiento_colgado_vence_con_el_plazo_de_lanzamiento() {
        let rig = Rig::new();
        let deadline = request_timeout(AUDIO.len());
        let launch_timeout = deadline + Duration::from_secs(20);
        let mut stt = rig
            .stt(Script::HangLaunch, 2, plenty)
            .with_launch_timeout(launch_timeout);
        let cancel = CancellationToken::new();
        let mut work = stt.transcribe(&AUDIO, &cancel);
        tokio::select! {
            biased;
            r = &mut work => panic!("acabó antes de lanzar: {r:?}"),
            () = async { while rig.log.attempts() == 0 { tokio::task::yield_now().await } } => {}
        }
        tokio::time::advance(deadline + Duration::from_secs(1)).await;
        assert_still_pending(&mut work, "venció con el plazo de la transcripción").await;
        tokio::time::advance(launch_timeout).await;
        let start = std::time::Instant::now();
        assert_eq!(work.await, Err(SttError::Timeout));
        assert!(start.elapsed() < PROMPT, "tardó {:?}", start.elapsed());
    }

    /// #112: el desborde de stdout mata al hijo en el acto y se informa como desborde, no como
    /// `Timeout` ni como el error de un `wait` que acaba por su cuenta.
    /// Falla hoy porque nadie reacciona al desborde: el hijo vive hasta que `wait` se rinde
    /// (`STUCK`) y el mensaje es el de ese `wait`.
    #[tokio::test]
    async fn el_desborde_de_stdout_mata_al_hijo_y_no_es_timeout() {
        let rig = Rig::new();
        let start = std::time::Instant::now();
        let message = helper_message(rig.run(Script::Endless).await);
        assert!(message.contains("más de lo permitido"), "{message}");
        assert!(start.elapsed() < PROMPT, "tardó {:?}", start.elapsed());
        assert!(rig.log.child(0).killed());
        rig.slot_is_free().await;
    }

    /// #112: si `wait` agota su plazo a la vez que la petición, sale `Timeout`, no `Helper`.
    /// Falla hoy porque el `Err(TimedOut)` de `wait` gana a `sleep` y se informa como `Helper`.
    #[tokio::test]
    async fn el_timedout_de_wait_es_timeout_de_la_peticion() {
        let rig = Rig::new();
        assert_eq!(rig.run(Script::WaitTimesOut).await, Err(SttError::Timeout));
    }

    /// #112: el final del stderr de whisper va al registro (recortado) cuando falla.
    /// Falla hoy porque `drain` lo descarta y no se registra nada.
    #[tokio::test]
    async fn el_stderr_de_whisper_va_al_registro_recortado() {
        let (log, _guard) = crate::voice::helper::test_log::capture_log();
        let rig = Rig::new();
        let script = Script::Reply {
            stdout: Vec::new(),
            stderr: 5_000,
            code: 3,
        };
        helper_message(rig.run(script).await);
        let text = log.text();
        assert!(text.contains("WARN") && text.contains("stderr"), "{text}");
        assert!(text.contains(&"e".repeat(100)), "sin el stderr: {text}");
        assert!(
            !text.contains(&"e".repeat(crate::voice::helper::STDERR_TAIL + 1)),
            "sin recortar"
        );
    }

    // ---- PC real ----

    /// Las muestras de un WAV PCM de 16 bits, mono y a 16 kHz. Recorre los bloques: SAPI y ffmpeg
    /// no escriben la cabecera canónica de 44 bytes que pide `speaker_win::read_wav`.
    #[cfg(windows)]
    fn samples_16k(bytes: &[u8]) -> Vec<f32> {
        assert!(
            bytes.len() > 44 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WAVE",
            "no es un WAV"
        );
        let (mut at, mut format_ok) = (12, false);
        while at + 8 <= bytes.len() {
            let size = u32::from_le_bytes(bytes[at + 4..at + 8].try_into().unwrap()) as usize;
            let body = &bytes[at + 8..bytes.len().min((at + 8).saturating_add(size))];
            match &bytes[at..at + 4] {
                b"fmt " => {
                    // PCM, mono, 16 000 Hz y 16 bits.
                    format_ok = body.len() >= 16
                        && body[..8] == [1, 0, 1, 0, 0x80, 0x3e, 0, 0]
                        && body[14..16] == [16, 0];
                }
                b"data" => {
                    assert!(
                        format_ok,
                        "el WAV tiene que ser PCM de 16 bits, mono y 16 kHz"
                    );
                    return body
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|c| f32::from(i16::from_le_bytes(*c)) / 32768.0)
                        .collect();
                }
                _ => {}
            }
            at = (at + 8).saturating_add(size).saturating_add(size & 1);
        }
        panic!("el WAV no tiene bloque data");
    }

    /// El mismo exe y los mismos argumentos SIN la barrera, con el WAV por stdin: solo diagnóstico.
    #[cfg(windows)]
    // Una prueba, no producción: whisper-cli se lanza aquí y se espera aquí mismo, sin el `reaper`.
    #[allow(clippy::disallowed_methods)]
    fn run_without_barrier(files: &WhisperFiles, audio: &[f32]) {
        let _held = verify_files(files).expect("verificar");
        let args = whisper_args(&files.model_dir.join(files.model.name), 4, audio.len());
        println!("\n--- sin barrera\nargumentos: {args:?}");
        let mut child = {
            let _lock = dayana_win32::spawn_lock();
            std::process::Command::new(files.bin_dir.join(WHISPER_EXE))
                .args(&args)
                .current_dir(&files.bin_dir)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .expect("lanzar sin barrera")
        };
        let stdin = Box::new(child.stdin.take().expect("stdin"));
        let wav = wav_bytes(audio, 16_000).expect("wav");
        let writer = std::thread::spawn(move || write_wav(stdin, wav));
        let out = child.wait_with_output().expect("esperar");
        writer.join().expect("escribir el audio");
        println!("código de salida: {}", out.status);
        println!("stdout: \"{}\"", out.stdout.escape_ascii());
        println!("stderr:\n{}", String::from_utf8_lossy(&out.stderr));
    }

    /// Barrera, verificación de los archivos reales y el WAV por stdin, dos veces seguidas; después,
    /// dos pasadas de diagnóstico (sin `-np` y sin la barrera). De cada una se imprime todo. Con
    /// `DAYANA_WHISPER_WAV` exige texto; con el tono generado vale «no se entendió».
    #[cfg(windows)]
    #[tokio::test]
    #[ignore = "PC real: pide DAYANA_WHISPER_DIR y DAYANA_MODELS_DIR con Whisper y el modelo fijados"]
    async fn whisper_real_con_la_barrera_transcribe_un_wav() {
        let var = |name: &str| std::env::var_os(name).unwrap_or_else(|| panic!("falta {name}"));
        let files = WhisperFiles::pinned(
            var("DAYANA_WHISPER_DIR").into(),
            var("DAYANA_MODELS_DIR").into(),
            "ggml-small-q5_1.bin",
        )
        .expect("tabla");
        let given = std::env::var_os("DAYANA_WHISPER_WAV");
        let audio = match &given {
            Some(path) => samples_16k(&std::fs::read(path).expect("leer DAYANA_WHISPER_WAV")),
            None => dayana_voice::wav::tone(440.0, 440.0, 2_000),
        };
        println!("audio: {} muestras a 16 kHz", audio.len());
        let mut failures = Vec::new();
        for (label, dropped) in [
            ("petición 1", None),
            ("petición 2", None),
            ("diagnóstico sin -np", Some("-np")),
        ] {
            let tap = TapLauncher::new(dropped);
            let log = Arc::clone(&tap.log);
            let mut stt = CliTranscriber::new(
                tap,
                files.clone(),
                4,
                Arc::new(Semaphore::new(1)),
                dayana_common::ram::read_ram,
            );
            let start = std::time::Instant::now();
            let heard = stt.transcribe(&audio, &CancellationToken::new()).await;
            let end = std::time::Instant::now();
            println!("\n--- {label}");
            if let Some(at) = log.launched_at() {
                println!(
                    "verificación {:?}, transcripción {:?}",
                    at - start,
                    end - at
                );
            }
            println!("{}", log.report(usize::MAX));
            println!("resultado: {heard:?}");
            match heard {
                Ok(_) => {}
                Err(SttError::Empty) if given.is_none() => println!("no se entendió (generado)"),
                // La pasada sin `-np` es solo para mirar.
                Err(e) if dropped.is_none() => failures.push(format!("{label}: {e}")),
                Err(_) => {}
            }
        }
        run_without_barrier(&files, &audio);
        assert!(failures.is_empty(), "{failures:?}");
    }

    #[tokio::test]
    async fn un_audio_demasiado_largo_no_lanza() {
        let rig = Rig::new();
        let audio = vec![0.0; MAX_SAMPLES + 1];
        let heard = rig
            .stt(reply("hola"), 2, plenty)
            .transcribe(&audio, &CancellationToken::new())
            .await;
        assert_eq!(heard, Err(SttError::TooLong));
        assert_eq!(rig.log.attempts(), 0);
    }
}
