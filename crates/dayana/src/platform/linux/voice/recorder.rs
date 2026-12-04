//! `Recorder`: el `pw-record` en marcha que lee la captura (F3-U02); solo de Linux. La orden
//! (`RecordCommand`) y el trait `Source` siguen en `voice/capture/record.rs`.

use std::io::{self, Read};
use std::os::fd::{AsFd, BorrowedFd};
use std::process::{Child, ChildStdout, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use crate::reaper::{self, Own};
use crate::voice::capture::{REAP_LIMIT, RecordCommand, Source, poll_fd};

/// `pw-record` (o lo que haga de él) en marcha. Al soltarse mata al hijo y lo recoge (`std::process::Child`
/// no tiene `kill_on_drop`); luego suelta el `Own`.
pub struct Recorder {
    child: Child,
    stdout: ChildStdout,
    _own: Own,
}

impl Recorder {
    /// Pid del hijo (para las pruebas y el registro).
    #[must_use]
    pub fn pid(&self) -> u32 {
        self.child.id()
    }
}

impl Read for Recorder {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.stdout.read(buf)
    }
}

impl AsFd for Recorder {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.stdout.as_fd()
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        let pid = self.child.id();
        // `kill` sobre un hijo que ya salió es inocuo. Si falla, no se espera: no hay garantía de
        // que vaya a salir, y bloquear aquí dejaría el hilo de audio colgado.
        let limit = match self.child.kill() {
            Ok(()) => REAP_LIMIT,
            Err(e) => {
                tracing::warn!(pid, "voz: no se pudo matar a pw-record: {e}");
                Duration::ZERO
            }
        };
        let end = Instant::now() + limit;
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => {
                    tracing::debug!(pid, "voz: pw-record parado");
                    return;
                }
                Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(5)),
                Ok(None) => {
                    // El `Own` se suelta igual: el barrido del reaper lo recogerá cuando salga.
                    tracing::warn!(pid, "voz: pw-record no salió tras matarlo; se deja");
                    return;
                }
                Err(e) => {
                    tracing::warn!(pid, "voz: no se pudo recoger a pw-record: {e}");
                    return;
                }
            }
        }
    }
}

/// Lanza `cmd` con `env_clear()` + `cmd.env`, `current_dir("/")`, stdin y stderr a nulo y stdout
/// por tubería, dentro de `reaper::spawn_own`. `InvalidInput` si `cmd.program` no es absoluto.
pub fn spawn_recorder(cmd: &RecordCommand) -> io::Result<Recorder> {
    if !cmd.program.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "el programa de captura debe ir con ruta absoluta",
        ));
    }
    let mut c = Command::new(&cmd.program);
    c.args(&cmd.args)
        .env_clear()
        .envs(cmd.env.iter().map(|(k, v)| (k, v)))
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    // Como hijo propio (F2-U19): `reaper::sweep` no se lo quita.
    #[allow(clippy::disallowed_methods)]
    let (mut child, own) = reaper::spawn_own(|| c.spawn(), |c: &Child| Some(c.id()))?;
    let Some(stdout) = child.stdout.take() else {
        // No pasa con `Stdio::piped()`; si pasara, no se deja el hijo suelto.
        if let Err(e) = child.kill().and_then(|()| child.wait().map(drop)) {
            tracing::warn!(
                pid = child.id(),
                "voz: no se pudo matar al hijo sin stdout: {e}"
            );
        }
        return Err(io::Error::other("el hijo se lanzó sin stdout"));
    };
    tracing::info!(pid = child.id(), "voz: pw-record lanzado");
    Ok(Recorder {
        child,
        stdout,
        _own: own,
    })
}

impl Source for Recorder {
    fn wait_readable(&mut self, timeout: Duration) -> io::Result<bool> {
        poll_fd(&self.stdout, timeout)
    }

    fn exit_status(&mut self) -> Option<ExitStatus> {
        // El EOF llega al cerrar el hijo su stdout, un instante antes de que salga: se le dan 50 ms.
        let end = Instant::now() + Duration::from_millis(50);
        loop {
            match self.child.try_wait() {
                Ok(Some(status)) => return Some(status),
                Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(2)),
                Ok(None) => return None,
                Err(e) => {
                    tracing::debug!(pid = self.pid(), "voz: try_wait de pw-record: {e}");
                    return None;
                }
            }
        }
    }
}
