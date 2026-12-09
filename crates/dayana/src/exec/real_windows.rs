//! El ejecutor real de Windows (W-07b, tanda 2): lanza con la barrera de `dayana-win32` y delega la
//! supervisión en `supervise_win`. `read_only` (Landlock) no aplica aquí: la barrera de Windows
//! (token restringido y *job*) ya protege la configuración de Dayana.

use super::supervise_win::{CAP, MAX_DISCARD, WinChild, barrier_failed, supervise_with};
use super::{CmdEnv, CmdMode, CmdOutput, CmdSpec, CommandRunner};
use dayana_win32::{BarrierChild, BarrierSpec, barrier_spawn, barrier_spawn_low};
use std::ffi::OsString;
use std::io::{self, Read};
use std::path::PathBuf;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

/// Tope de `CaptureUpTo`, el mismo que en Linux (el cuerpo máximo de una respuesta de proveedor).
const CAP_UP_TO_MAX: usize = crate::providers::http::MAX_OK_BODY;
/// Lo que se anota si piden algo que la barrera de Windows todavía no sabe hacer; no se ejecuta nada.
const UNSUPPORTED: &str = "las tuberías y los comandos sin capturar la salida aún no están \
     disponibles en Windows; no se ejecutó nada";

/// Ejecutor real de Windows. Solo lo llama `Executor`; no es una frontera de seguridad: lo es
/// `Authorized`.
// Oculto (TD M3, ver `CmdSpec`): público solo para que el binario se lo dé a `Executor::new`.
#[doc(hidden)]
#[derive(Debug, Clone, Copy)]
pub struct RealRunner;

/// `BarrierChild` como `WinChild`: solo delega.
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
    async fn run(&self, spec: CmdSpec, cancel: &CancellationToken) -> CmdOutput {
        let mut out = CmdOutput {
            stdout: Vec::new(),
            stderr: Vec::new(),
            discarded_bytes: 0,
            launch_error: None,
            signal: None,
            exit_code: None,
            timed_out: false,
            cancelled: false,
            left_running: false,
        };
        // Un turno ya cancelado no lanza nada: el comando podría tener efectos.
        if cancel.is_cancelled() {
            out.cancelled = true;
            return out;
        }
        if !spec.pipe.is_empty() || spec.mode == CmdMode::Detached {
            out.launch_error = Some(UNSUPPORTED.to_owned());
            return out;
        }
        let Some((exe, args)) = spec.argv.split_first() else {
            out.launch_error = Some("argv vacío, no se lanzó nada".to_owned());
            return out;
        };
        let (cap, limit) = match spec.mode {
            CmdMode::CaptureUpTo(cap) => (cap.min(CAP_UP_TO_MAX), MAX_DISCARD),
            // Lo aprobado puede estar modificando algo: no se corta por volumen.
            CmdMode::Approved => (CAP, usize::MAX),
            CmdMode::Capture | CmdMode::Unapproved | CmdMode::Detached => (CAP, MAX_DISCARD),
        };
        let CmdEnv::Clean(vars) = &spec.env;
        let barrier = BarrierSpec {
            exe: PathBuf::from(exe),
            args: args.iter().map(OsString::from).collect(),
            env: vars
                .iter()
                .map(|(k, v)| (OsString::from(k), OsString::from(v)))
                .collect(),
            cwd: spec.workdir.clone(),
        };
        // Sin aprobación, en integridad Baja (#85); si no se puede bajar, falla y no se ejecuta nada.
        let spawn = if spec.mode.low_integrity() {
            barrier_spawn_low
        } else {
            barrier_spawn
        };
        let child = match tokio::task::spawn_blocking(move || spawn(&barrier)).await {
            Ok(Ok(child)) => child,
            Ok(Err(e)) => {
                out.launch_error = Some(barrier_failed(&e));
                return out;
            }
            Err(e) => {
                out.launch_error = Some(barrier_failed(&io::Error::other(e)));
                return out;
            }
        };
        supervise_with(Barrier(child), spec.timeout, (cap, limit), cancel).await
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

    /// Windows todavía no soporta tuberías: falla cerrado sin lanzar nada.
    #[tokio::test]
    async fn a_pipeline_is_refused_without_running_anything() {
        let mut s = cmd_echo();
        s.pipe = vec![crate::exec::Stage {
            argv: s.argv.clone(),
            arg0: None,
        }];
        let out = RealRunner.run(s, &CancellationToken::new()).await;
        let why = out.launch_error.unwrap_or_default();
        assert!(
            why.contains("tuberías") && why.contains("no se ejecutó"),
            "{why:?}"
        );
        assert!(out.stdout.is_empty() && out.exit_code.is_none());
    }

    /// Ni `Detached`: no hay forma de soltar un hijo fuera de la barrera todavía.
    #[tokio::test]
    async fn a_detached_command_is_refused_without_running_anything() {
        let mut s = cmd_echo();
        s.mode = CmdMode::Detached;
        let out = RealRunner.run(s, &CancellationToken::new()).await;
        let why = out.launch_error.unwrap_or_default();
        assert!(why.contains("no se ejecutó"), "{why:?}");
        assert!(out.stdout.is_empty() && out.exit_code.is_none());
    }

    /// El plazo mata el árbol entero, nieto incluido. `cmd` (el hijo) lanza `ping` (el nieto, ~7 s)
    /// con la salida a un archivo. Un nieto vivo acaba de escribir (o de volcar lo que tuviera en
    /// búfer, como en Wine) tras el plazo y el archivo cambia de tamaño; uno muerto lo deja como está.
    /// Matar solo al hijo no basta, y `PIPE_GRACE` suelta los lectores aunque el nieto viva.
    #[tokio::test]
    async fn the_timeout_kills_the_whole_tree() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("sin carpeta temporal: {e}"));
        let mut s = cmd_echo();
        let cmd = s.argv.remove(0);
        s.argv = vec![
            cmd,
            "/c".into(),
            "ping".into(),
            "-n".into(),
            "8".into(),
            "127.0.0.1".into(),
            ">".into(),
            "grandchild.txt".into(),
        ];
        s.workdir = dir.path().to_path_buf();
        // Holgado para que el nieto abra el archivo aunque la máquina vaya cargada. El `ping` vive
        // más que el plazo, pero acaba durante la espera posterior si `kill` no hace nada (Wine
        // suele volcar el búfer al salir, no línea a línea).
        s.timeout = Duration::from_secs(2);
        let started = std::time::Instant::now();
        let out = RealRunner.run(s, &CancellationToken::new()).await;
        assert!(out.timed_out, "{out:?}");
        assert_eq!(out.exit_code, None);
        assert!(!out.left_running, "{out:?}");
        assert!(started.elapsed() < Duration::from_secs(15));

        let size = || std::fs::metadata(dir.path().join("grandchild.txt")).map(|m| m.len());
        let give_up = std::time::Instant::now() + Duration::from_secs(2);
        let after_kill = loop {
            match size() {
                Ok(n) => break n,
                Err(e) if std::time::Instant::now() >= give_up => {
                    panic!("el nieto nunca llegó a abrir la salida: {e}")
                }
                Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
            }
        };
        // Más de lo que le queda al `ping` para acabar (~5 s) si nadie lo mató.
        tokio::time::sleep(Duration::from_secs(8)).await;
        assert_eq!(
            size().ok(),
            Some(after_kill),
            "el nieto sigue escribiendo tras el plazo"
        );
    }
}
