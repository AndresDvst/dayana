//! #110 (W2-T3): el hijo real del botón «Grabar "Dayana"». Solo lanza `dayana.exe --record-wake` y lee
//! su texto: la interfaz nunca abre el micrófono ni toca audio. Al soltar el hijo en marcha se corta.

use std::io::{self, BufRead, BufReader, Read};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use crate::record_wake::{WakeExit, WakeRun, WakeTick};

/// El demonio, junto a `dayana-win-ui.exe`. Fijo: nada que venga del usuario decide qué se lanza.
#[cfg(windows)]
const DAYANA_EXE: &str = "dayana.exe";
/// Sin ventana de consola (el exe es CUI, ADR-77).
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// Lo que se guarda de cada línea de stdout (el resto de una línea larga llega como otra).
const MAX_LINE: u64 = 4096;
/// Lo que se guarda del stderr; lo demás se lee y se tira para que el hijo no se bloquee.
const MAX_STDERR: u64 = 8192;
/// Cuánto se espera al stderr una vez que el hijo terminó.
const STDERR_WAIT: Duration = Duration::from_secs(1);

/// Lanza `dayana.exe --record-wake` desde la carpeta del exe de la interfaz.
#[cfg(windows)]
pub struct DayanaLauncher;

#[cfg(windows)]
impl crate::record_wake::WakeLauncher for DayanaLauncher {
    fn start(&mut self) -> io::Result<Box<dyn WakeRun>> {
        use std::os::windows::process::CommandExt;
        let exe = sibling(&std::env::current_exe()?, DAYANA_EXE)?;
        let mut command = Command::new(exe);
        command
            .arg("--record-wake")
            .creation_flags(CREATE_NO_WINDOW);
        Ok(Box::new(spawn(command)?))
    }
}

#[cfg(windows)]
fn sibling(me: &std::path::Path, name: &str) -> io::Result<std::path::PathBuf> {
    me.parent()
        .map(|dir| dir.join(name))
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "el exe no tiene carpeta"))
}

/// Un hijo con su texto leído en hilos aparte, para que mirarlo no bloquee a la interfaz.
pub struct ChildRun {
    child: Child,
    lines: Receiver<String>,
    errors: Receiver<String>,
}

/// Lanza `command` con stdin cerrado y stdout y stderr por tubería.
pub fn spawn(mut command: Command) -> io::Result<ChildRun> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // El segador (`reaper`) es del demonio: este hijo es de la interfaz y solo lo recoge `ChildRun`.
    #[allow(clippy::disallowed_methods)]
    let mut child = command.spawn()?;
    let (out, err) = (child.stdout.take(), child.stderr.take());
    let (lines_tx, lines) = channel();
    let (errors_tx, errors) = channel();
    // Desde aquí, si algo falla, `Drop` corta al hijo.
    let run = ChildRun {
        child,
        lines,
        errors,
    };
    let (Some(out), Some(err)) = (out, err) else {
        return Err(io::Error::other("el hijo no dio sus tuberías"));
    };
    std::thread::Builder::new()
        .name("dayana-grabar-out".to_owned())
        .spawn(move || read_lines(out, &lines_tx))?;
    std::thread::Builder::new()
        .name("dayana-grabar-err".to_owned())
        .spawn(move || read_errors(err, &errors_tx))?;
    Ok(run)
}

fn read_lines(out: impl Read, lines: &Sender<String>) {
    let mut reader = BufReader::new(out);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match (&mut reader).take(MAX_LINE).read_until(b'\n', &mut buf) {
            Ok(0) | Err(_) => return,
            Ok(_) => {
                // Si nadie escucha ya, el hijo terminó o se soltó: no hay a quién avisar.
                if lines
                    .send(String::from_utf8_lossy(&buf).into_owned())
                    .is_err()
                {
                    return;
                }
            }
        }
    }
}

fn read_errors(err: impl Read, errors: &Sender<String>) {
    let mut reader = err;
    let mut kept = Vec::new();
    // Un fallo de lectura deja lo leído hasta ahí; el hijo ya terminó o está terminando.
    let read = (&mut reader).take(MAX_STDERR).read_to_end(&mut kept);
    if read.is_ok() {
        // El resto se lee y se tira, para que el hijo nunca se quede esperando a escribir.
        if let Err(e) = io::copy(&mut reader, &mut io::sink()) {
            crate::diag!("dayana-win-ui: no se pudo vaciar el error de la grabación ({e})");
        }
    }
    // Si nadie escucha, la ventana ya se cerró.
    if errors
        .send(String::from_utf8_lossy(&kept).into_owned())
        .is_err()
    {
        crate::diag!("dayana-win-ui: el error de la grabación llegó tarde");
    }
}

impl WakeRun for ChildRun {
    fn poll(&mut self) -> WakeTick {
        match self.child.try_wait() {
            Ok(None) => WakeTick::Running {
                line: self.lines.try_iter().last(),
            },
            Ok(Some(status)) => WakeTick::Done(WakeExit {
                success: status.success(),
                // Sin stderr a tiempo, queda un fallo sin motivo, que la pantalla dice igual.
                error: self.errors.recv_timeout(STDERR_WAIT).unwrap_or_default(),
            }),
            Err(e) => WakeTick::Done(WakeExit {
                success: false,
                error: format!("no se pudo vigilar la grabación: {e}"),
            }),
        }
    }
}

impl Drop for ChildRun {
    fn drop(&mut self) {
        // Un hijo que sigue vivo se corta: no se deja el micrófono abierto sin ventana.
        if matches!(self.child.try_wait(), Ok(None)) {
            if let Err(e) = self.child.kill() {
                crate::diag!("dayana-win-ui: no se pudo cortar la grabación ({e})");
            }
            if let Err(e) = self.child.wait() {
                crate::diag!("dayana-win-ui: no se pudo esperar a la grabación ({e})");
            }
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::path::Path;
    use std::time::Instant;

    use super::*;

    fn sh(script: &str) -> Command {
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        command
    }

    fn finish(run: &mut ChildRun) -> (WakeExit, Vec<String>) {
        let (start, mut seen) = (Instant::now(), Vec::new());
        while start.elapsed() < Duration::from_secs(10) {
            match run.poll() {
                WakeTick::Running { line } => seen.extend(line),
                WakeTick::Done(exit) => return (exit, seen),
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("el hijo no terminó");
    }

    #[test]
    fn a_failing_child_gives_its_stderr_and_a_successful_one_gives_success() -> io::Result<()> {
        let mut bad = spawn(sh("echo Toma 1; echo 'dayana: algo falló' >&2; exit 3"))?;
        let (exit, _) = finish(&mut bad);
        assert!(!exit.success);
        assert!(exit.error.contains("algo falló"), "{exit:?}");
        let mut good = spawn(sh("echo hecho"))?;
        assert!(finish(&mut good).0.success);
        Ok(())
    }

    #[test]
    fn a_huge_stderr_is_capped_and_does_not_block_the_child() -> io::Result<()> {
        let mut run = spawn(sh("head -c 300000 /dev/zero | tr '\\0' x >&2; exit 1"))?;
        let (exit, _) = finish(&mut run);
        assert!(!exit.success);
        assert_eq!(exit.error.len(), usize::try_from(MAX_STDERR).unwrap_or(0));
        Ok(())
    }

    #[test]
    fn dropping_a_running_child_kills_it() -> io::Result<()> {
        let run = spawn(sh("exec sleep 30"))?;
        let proc = format!("/proc/{}", run.child.id());
        assert!(Path::new(&proc).exists());
        drop(run);
        assert!(!Path::new(&proc).exists(), "el hijo sigue vivo");
        Ok(())
    }

    #[test]
    fn a_missing_exe_is_an_error_not_a_panic() {
        assert!(spawn(Command::new("/no/existe/dayana")).is_err());
    }
}
