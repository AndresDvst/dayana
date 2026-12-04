//! El ejecutor real de Windows (W-07b, tanda 2): lanza con la barrera de `dayana-win32` y delega la
//! supervisión en `supervise_win`. `read_only` (Landlock) no aplica aquí: la barrera de Windows
//! (token restringido y *job*) ya protege la configuración de Dayana.
//!
//! RED: de momento es el stub de antes (falla cerrado sin lanzar nada); lo implementa el GREEN.

use super::supervise_win::WinChild;
use super::{CmdOutput, CmdSpec, CommandRunner};
use dayana_win32::BarrierChild;
use std::io::{self, Read};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

/// Lo que se anota mientras no se lance nada en Windows.
const NO_PROCESSES: &str = "lanzar procesos aún no está disponible en Windows; no se ejecutó";

/// Ejecutor real de Windows. Solo lo llama `Executor`; no es una frontera de seguridad: lo es
/// `Authorized`.
// Oculto (TD M3, ver `CmdSpec`): público solo para que el binario se lo dé a `Executor::new`.
#[doc(hidden)]
#[derive(Debug, Clone, Copy)]
pub struct RealRunner;

/// `BarrierChild` como `WinChild`: solo delega.
// RED: lo usa `run` cuando se implemente.
#[allow(dead_code)]
struct Barrier(BarrierChild);

impl WinChild for Barrier {
    fn take_stdout(&mut self) -> Option<Box<dyn Read + Send>> {
        self.0
            .take_stdout()
            .map(|f| Box::new(f) as Box<dyn Read + Send>)
    }

    fn take_stderr(&mut self) -> Option<Box<dyn Read + Send>> {
        self.0
            .take_stderr()
            .map(|f| Box::new(f) as Box<dyn Read + Send>)
    }

    fn wait(&self, timeout: Duration) -> io::Result<u32> {
        self.0.wait(timeout)
    }

    fn kill(&self) -> io::Result<()> {
        self.0.kill()
    }
}

impl CommandRunner for RealRunner {
    async fn run(&self, _spec: CmdSpec, cancel: &CancellationToken) -> CmdOutput {
        CmdOutput {
            stdout: Vec::new(),
            stderr: Vec::new(),
            discarded_bytes: 0,
            launch_error: Some(NO_PROCESSES.to_owned()),
            signal: None,
            exit_code: None,
            timed_out: false,
            cancelled: cancel.is_cancelled(),
            left_running: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::{CmdEnv, CmdMode};
    use std::path::PathBuf;

    fn spec(argv: Vec<String>) -> CmdSpec {
        CmdSpec {
            argv,
            arg0: None,
            pipe: Vec::new(),
            env: CmdEnv::Clean(Vec::new()),
            workdir: std::env::temp_dir(),
            timeout: Duration::from_secs(20),
            mode: CmdMode::Capture,
            read_only: Vec::new(),
        }
    }

    fn cmd_echo() -> CmdSpec {
        let cmd = dayana_win32::system_cmd_exe().map_or_else(
            |e| panic!("sin cmd.exe: {e}"),
            |p: PathBuf| p.to_string_lossy().into_owned(),
        );
        spec(vec![cmd, "/c".into(), "echo".into(), "hola".into()])
    }

    /// Real (Windows o Wine): `cmd /c echo hola` pasa por la barrera, y stdout y el código llegan.
    #[tokio::test]
    async fn cmd_echo_runs_through_the_barrier_and_is_captured() {
        let out = RealRunner.run(cmd_echo(), &CancellationToken::new()).await;
        assert_eq!(out.launch_error, None, "stderr: {:?}", out.stderr);
        assert_eq!(out.exit_code, Some(0));
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "hola");
        assert!(!out.timed_out && !out.cancelled && !out.left_running);
    }

    /// Fallo cerrado: un `exe` relativo no pasa la barrera y no se ejecuta nada.
    #[tokio::test]
    async fn a_relative_exe_fails_closed_without_running_anything() {
        let out = RealRunner
            .run(
                spec(vec![
                    "cmd.exe".into(),
                    "/c".into(),
                    "echo".into(),
                    "hola".into(),
                ]),
                &CancellationToken::new(),
            )
            .await;
        let why = out.launch_error.unwrap_or_default();
        assert!(why.contains("barrera"), "{why:?}");
        assert!(why.contains("no se ejecutó"), "{why:?}");
        assert_eq!(out.exit_code, None);
        assert!(out.stdout.is_empty());
    }

    /// Fallo cerrado: un `.bat` (aunque la ruta sea absoluta) lo rechaza la barrera.
    #[tokio::test]
    async fn a_bat_file_fails_closed_through_the_barrier() {
        let bat = std::env::temp_dir().join("dayana-t2.bat");
        let out = RealRunner
            .run(
                spec(vec![bat.to_string_lossy().into_owned()]),
                &CancellationToken::new(),
            )
            .await;
        let why = out.launch_error.unwrap_or_default();
        assert!(why.contains("barrera"), "{why:?}");
        assert_eq!(out.exit_code, None);
        assert!(out.stdout.is_empty() && !out.timed_out);
    }

    /// Un `argv` vacío no lanza nada y lo dice (como en Linux).
    #[tokio::test]
    async fn an_empty_argv_launches_nothing() {
        let out = RealRunner
            .run(spec(Vec::new()), &CancellationToken::new())
            .await;
        let why = out.launch_error.unwrap_or_default();
        assert!(why.contains("argv vacío"), "{why:?}");
    }

    /// Un turno ya cancelado no lanza nada: el comando podría tener efectos.
    #[tokio::test]
    async fn a_cancelled_turn_launches_nothing() {
        let cancel = CancellationToken::new();
        cancel.cancel();
        let out = RealRunner.run(cmd_echo(), &cancel).await;
        assert!(out.cancelled);
        // Como en Linux: no lanzó nada y tampoco lo finge con un `launch_error`.
        assert_eq!(out.launch_error, None);
        assert!(out.stdout.is_empty(), "{:?}", out.stdout);
        assert_eq!(out.exit_code, None);
    }

    /// El plazo mata el *job*: `ping` largo no sobrevive y el resultado dice `timed_out`.
    #[tokio::test]
    async fn the_timeout_kills_the_job() {
        let mut s = cmd_echo();
        s.argv = vec![
            s.argv.remove(0),
            "/c".into(),
            "ping".into(),
            "-n".into(),
            "30".into(),
            "127.0.0.1".into(),
        ];
        s.timeout = Duration::from_millis(500);
        let started = std::time::Instant::now();
        let out = RealRunner.run(s, &CancellationToken::new()).await;
        assert!(out.timed_out, "{out:?}");
        assert_eq!(out.exit_code, None);
        assert!(started.elapsed() < Duration::from_secs(15));
    }
}
