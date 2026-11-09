#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje
//! F2-U03: ejecutor real con programas inocuos (hijos de la prueba) y `Executor::run` con `FakeRunner`.
//! Cada prueba que lanza procesos los registra en una `Reaper`, que al soltarse mata por PID exacto
//! lo que siga vivo, incluso si la prueba falla a medias.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use common::fake_runner::FakeRunner;
use dayana::exec::{CmdMode, CmdSpec, CommandRunner, Executor, RealRunner};
use dayana::policy::authorize;
use dayana::policy::risk::PolicyEnv;
use dayana::tools::{Action, FsAction};
use dayana_common::db::Outcome;
use rustix::process::{Pid, Signal, kill_process};
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;

/// Plazo corto: da tiempo a que el `sh` escriba sus PID incluso en una máquina lenta.
const SHORT: Duration = Duration::from_secs(1);

fn spec(argv: &[&str], timeout: Duration, mode: CmdMode) -> CmdSpec {
    CmdSpec {
        argv: argv.iter().map(|s| s.to_string()).collect(),
        timeout,
        mode,
    }
}

fn sh(script: &str, args: &[&Path], timeout: Duration, mode: CmdMode) -> CmdSpec {
    let mut argv = vec!["sh".to_string(), "-c".into(), script.into(), "x".into()];
    argv.extend(args.iter().map(|p| p.to_string_lossy().into_owned()));
    CmdSpec {
        argv,
        timeout,
        mode,
    }
}

fn alive(pid: u32) -> bool {
    // Un zombi ya no ejecuta nada: cuenta como muerto.
    match fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(s) => s.rsplit(") ").next().is_some_and(|r| !r.starts_with('Z')),
        Err(_) => false,
    }
}

async fn all_dead_within(pids: &[u32], limit: Duration) -> bool {
    let end = Instant::now() + limit;
    while Instant::now() < end {
        if pids.iter().all(|p| !alive(*p)) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    pids.iter().all(|p| !alive(*p))
}

/// Mata por PID exacto (nunca por nombre) lo que siga vivo al soltarse.
struct Reaper(Vec<PathBuf>);

impl Reaper {
    fn pids(&self) -> Vec<u32> {
        self.0
            .iter()
            .filter_map(|f| fs::read_to_string(f).ok()?.trim().parse().ok())
            .collect()
    }
}

impl Drop for Reaper {
    fn drop(&mut self) {
        for pid in self.pids() {
            if alive(pid)
                && let Some(p) = i32::try_from(pid).ok().and_then(Pid::from_raw)
            {
                // Sin remedio si falla: el proceso ya pudo haber muerto.
                let _killed = kill_process(p, Signal::KILL).is_ok();
            }
        }
    }
}

/// Espera a que existan todos los archivos de PID (el `sh` los escribe nada más arrancar).
async fn pids_ready(files: &[PathBuf]) {
    let end = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end {
        let ready = files
            .iter()
            .all(|f| fs::read_to_string(f).is_ok_and(|s| s.trim().parse::<u32>().is_ok()));
        if ready {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// `sh` con dos `sleep` en segundo plano; sus PID quedan en `a` y `b`.
const TWO_SLEEPS: &str = "sleep 100 & echo $! > \"$1\"; sleep 100 & echo $! > \"$2\"; wait";
/// Ignora SIGTERM (los `sleep` lo heredan): solo SIGKILL los mata.
const STUBBORN: &str = "trap '' TERM; sleep 100 & echo $! > \"$1\"; echo $$ > \"$2\"; wait";
/// El líder muere con SIGTERM; el nieto lo ignora y escribe su PID ya con el `trap` puesto.
const TERM_PROOF_CHILD: &str =
    "sh -c 'trap \"\" TERM; echo $$ > \"$1\"; exec sleep 100' x \"$1\" & wait";

// SET_VAR_SAFETY: `set_var` es `unsafe` porque otro hilo podría leer el entorno a la vez con el
// `getenv` de libc. En este binario las demás pruebas solo lo leen a través de `std`
// (`env::vars_os`, `Command::spawn`), que toma el mismo candado que `set_var`, y los nombres que se
// ponen son exclusivos de las dos pruebas que los usan.

fn runner(home: &TempDir) -> RealRunner {
    RealRunner::new(home.path().to_path_buf())
}

#[tokio::test]
async fn timeout_kills_the_whole_group() {
    let home = TempDir::new().unwrap();
    let (a, b) = (home.path().join("a"), home.path().join("b"));
    let reaper = Reaper(vec![a.clone(), b.clone()]);
    let t = Instant::now();
    let out = runner(&home)
        .run(
            sh(TWO_SLEEPS, &[&a, &b], SHORT, CmdMode::Capture),
            &CancellationToken::new(),
        )
        .await;
    assert!(t.elapsed() < Duration::from_secs(4), "{:?}", t.elapsed());
    assert!(out.timed_out);
    assert!(!out.cancelled);
    let pids = reaper.pids();
    assert_eq!(pids.len(), 2, "el sh debió escribir los dos PID");
    assert!(all_dead_within(&pids, Duration::from_secs(4)).await);
}

#[tokio::test]
async fn output_is_cut_to_8kb_per_channel_and_discards_are_counted() {
    let home = TempDir::new().unwrap();
    let script = "head -c 20000 /dev/zero | tr '\\0' a; head -c 9000 /dev/zero | tr '\\0' b >&2";
    let out = runner(&home)
        .run(
            sh(script, &[], Duration::from_secs(10), CmdMode::Capture),
            &CancellationToken::new(),
        )
        .await;
    assert_eq!(out.exit_code, Some(0));
    assert_eq!(out.stdout, vec![b'a'; 8192]);
    assert_eq!(out.stderr, vec![b'b'; 8192]);
    assert_eq!(out.discarded_bytes, (20000 - 8192) + (9000 - 8192));
}

#[tokio::test]
async fn exactly_8192_bytes_discard_nothing_and_8193_discard_one() {
    let home = TempDir::new().unwrap();
    let script = "head -c 8192 /dev/zero | tr '\\0' a; head -c 8193 /dev/zero | tr '\\0' b >&2";
    let out = runner(&home)
        .run(
            sh(script, &[], Duration::from_secs(10), CmdMode::Capture),
            &CancellationToken::new(),
        )
        .await;
    assert_eq!(out.exit_code, Some(0));
    assert_eq!(out.stdout, vec![b'a'; 8192]);
    assert_eq!(out.stderr, vec![b'b'; 8192]);
    assert_eq!(out.discarded_bytes, 1, "solo sobra el byte 8193 de stderr");
}

#[tokio::test]
async fn short_output_is_kept_whole_and_discards_nothing() {
    let home = TempDir::new().unwrap();
    let out = runner(&home)
        .run(
            spec(
                &["printf", "hola"],
                Duration::from_secs(10),
                CmdMode::Capture,
            ),
            &CancellationToken::new(),
        )
        .await;
    assert_eq!(out.stdout, b"hola");
    assert!(out.stderr.is_empty());
    assert_eq!(out.discarded_bytes, 0);
    assert_eq!(out.exit_code, Some(0));
    assert!(!out.timed_out && !out.cancelled);
}

#[tokio::test]
async fn nonzero_exit_code_is_reported() {
    let home = TempDir::new().unwrap();
    let out = runner(&home)
        .run(
            sh("exit 3", &[], Duration::from_secs(10), CmdMode::Capture),
            &CancellationToken::new(),
        )
        .await;
    assert_eq!(out.exit_code, Some(3));
}

#[tokio::test]
async fn missing_program_does_not_panic_and_has_no_exit_code() {
    let home = TempDir::new().unwrap();
    let out = runner(&home)
        .run(
            spec(
                &["dayana-no-existe-xyz"],
                Duration::from_secs(10),
                CmdMode::Capture,
            ),
            &CancellationToken::new(),
        )
        .await;
    let why = out
        .launch_error
        .expect("el motivo debe llegar en launch_error");
    assert!(why.contains("dayana-no-existe-xyz"), "{why}");
    assert_eq!((out.exit_code, out.signal), (None, None));
    assert!(!out.timed_out && !out.cancelled);
}

#[tokio::test]
async fn empty_argv_is_a_launch_error() {
    let home = TempDir::new().unwrap();
    let out = runner(&home)
        .run(
            spec(&[], Duration::from_secs(10), CmdMode::Capture),
            &CancellationToken::new(),
        )
        .await;
    assert!(out.launch_error.is_some());
    assert_eq!((out.exit_code, out.signal), (None, None));
    assert!(!out.timed_out && !out.cancelled);
}

#[tokio::test]
async fn an_already_cancelled_turn_launches_nothing() {
    let home = TempDir::new().unwrap();
    let marker = home.path().join("lanzado");
    let cancel = CancellationToken::new();
    cancel.cancel();
    let out = runner(&home)
        .run(
            spec(
                &["touch", marker.to_str().unwrap()],
                Duration::from_secs(10),
                CmdMode::Capture,
            ),
            &cancel,
        )
        .await;
    assert!(out.cancelled);
    // Lanzado, tendría código de salida o señal aunque lo matara la cancelación.
    assert_eq!((out.exit_code, out.signal), (None, None));
    assert!(out.launch_error.is_none());
    assert!(!marker.exists(), "el comando llegó a ejecutarse");
}

#[tokio::test]
async fn dayana_variables_are_not_inherited() {
    // SAFETY: ver `SET_VAR_SAFETY`.
    unsafe { std::env::set_var("DAYANA_X", "secreto") };
    let home = TempDir::new().unwrap();
    let out = runner(&home)
        .run(
            spec(
                &["printenv", "DAYANA_X"],
                Duration::from_secs(10),
                CmdMode::Capture,
            ),
            &CancellationToken::new(),
        )
        .await;
    assert!(
        out.stdout.is_empty(),
        "{:?}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert_eq!(
        out.exit_code,
        Some(1),
        "printenv sin la variable sale con 1"
    );
}

#[tokio::test]
async fn secret_like_variables_are_not_inherited() {
    // SAFETY: ver `SET_VAR_SAFETY`.
    unsafe {
        std::env::set_var("FOO_TOKEN", "secreto-1");
        std::env::set_var("MY_API_KEY", "secreto-2");
        // En minúsculas: la comparación ignora mayúsculas.
        std::env::set_var("exec_test_password", "secreto-3");
    }
    let home = TempDir::new().unwrap();
    let out = runner(&home)
        .run(
            spec(
                &[
                    "printenv",
                    "FOO_TOKEN",
                    "MY_API_KEY",
                    "exec_test_password",
                    "PATH",
                ],
                Duration::from_secs(10),
                CmdMode::Capture,
            ),
            &CancellationToken::new(),
        )
        .await;
    // `printenv` imprime solo las que existen, en orden, y sale con 1 si falta alguna.
    let path = std::env::var("PATH").expect("PATH definido");
    assert_eq!(String::from_utf8_lossy(&out.stdout), format!("{path}\n"));
    assert_eq!(out.exit_code, Some(1));
}

#[tokio::test]
async fn other_variables_are_still_inherited() {
    // Control de la anterior: el filtro quita solo `DAYANA_*`.
    let home = TempDir::new().unwrap();
    let out = runner(&home)
        .run(
            spec(
                &["printenv", "PATH"],
                Duration::from_secs(10),
                CmdMode::Capture,
            ),
            &CancellationToken::new(),
        )
        .await;
    assert_eq!(out.exit_code, Some(0));
    assert!(!out.stdout.is_empty());
}

#[tokio::test]
async fn stdin_is_closed_so_cat_ends_at_once() {
    let home = TempDir::new().unwrap();
    let t = Instant::now();
    let out = runner(&home)
        .run(
            spec(&["cat"], Duration::from_secs(10), CmdMode::Capture),
            &CancellationToken::new(),
        )
        .await;
    assert_eq!(out.exit_code, Some(0));
    assert!(!out.timed_out);
    assert!(t.elapsed() < Duration::from_secs(3));
}

#[tokio::test]
async fn working_directory_is_the_one_given_to_the_runner() {
    let home = TempDir::new().unwrap();
    let out = runner(&home)
        .run(
            spec(&["pwd"], Duration::from_secs(10), CmdMode::Capture),
            &CancellationToken::new(),
        )
        .await;
    let got = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let want = fs::canonicalize(home.path()).unwrap();
    assert_eq!(fs::canonicalize(&got).unwrap(), want, "pwd dijo {got}");
}

#[tokio::test]
async fn cancel_sends_term_then_kill_after_two_seconds() {
    let home = TempDir::new().unwrap();
    let (a, b) = (home.path().join("a"), home.path().join("b"));
    let reaper = Reaper(vec![a.clone(), b.clone()]);
    let cancel = CancellationToken::new();
    let r = runner(&home);
    let started = Instant::now();
    let run = r.run(
        sh(
            STUBBORN,
            &[&a, &b],
            Duration::from_secs(60),
            CmdMode::Capture,
        ),
        &cancel,
    );
    let trigger = async {
        pids_ready(&[a.clone(), b.clone()]).await;
        // Margen para que el `trap` ya esté instalado antes de cancelar.
        tokio::time::sleep(Duration::from_millis(300)).await;
        cancel.cancel();
        Instant::now()
    };
    let (out, cancelled_at) = tokio::join!(run, trigger);
    assert!(out.cancelled);
    assert!(!out.timed_out);
    assert_eq!(out.signal, Some(Signal::KILL.as_raw()));
    let delay = cancelled_at - started;
    assert!(
        started.elapsed() >= delay + Duration::from_millis(1800),
        "SIGTERM se ignora: debe esperar ~2 s antes de SIGKILL"
    );
    assert!(
        started.elapsed() < delay + Duration::from_secs(6),
        "y no mucho más"
    );
    assert!(all_dead_within(&reaper.pids(), Duration::from_secs(1)).await);
}

#[tokio::test]
async fn timeout_with_term_ignored_ends_with_kill_to_the_group() {
    let home = TempDir::new().unwrap();
    let (a, b) = (home.path().join("a"), home.path().join("b"));
    let reaper = Reaper(vec![a.clone(), b.clone()]);
    let t = Instant::now();
    let out = runner(&home)
        .run(
            sh(STUBBORN, &[&a, &b], SHORT, CmdMode::Capture),
            &CancellationToken::new(),
        )
        .await;
    assert!(out.timed_out);
    assert_eq!(out.signal, Some(Signal::KILL.as_raw()));
    assert!(
        t.elapsed() >= SHORT + Duration::from_millis(1800),
        "debe esperar ~2 s tras SIGTERM: {:?}",
        t.elapsed()
    );
    let pids = reaper.pids();
    assert_eq!(pids.len(), 2, "el sh debió escribir los dos PID");
    assert!(all_dead_within(&pids, Duration::from_secs(1)).await);
}

#[tokio::test]
async fn leader_dying_on_term_ends_early_and_the_group_still_gets_kill() {
    let home = TempDir::new().unwrap();
    let a = home.path().join("a");
    let reaper = Reaper(vec![a.clone()]);
    let cancel = CancellationToken::new();
    let r = runner(&home);
    let run = r.run(
        sh(
            TERM_PROOF_CHILD,
            &[&a],
            Duration::from_secs(60),
            CmdMode::Capture,
        ),
        &cancel,
    );
    let trigger = async {
        pids_ready(std::slice::from_ref(&a)).await;
        cancel.cancel();
        Instant::now()
    };
    let (out, cancelled_at) = tokio::join!(run, trigger);
    let took = cancelled_at.elapsed();
    assert!(out.cancelled);
    assert_eq!(
        out.signal,
        Some(Signal::TERM.as_raw()),
        "el líder murió con TERM"
    );
    assert!(
        took < Duration::from_millis(1800),
        "sin esperar los 2 s de margen: {took:?}"
    );
    let pids = reaper.pids();
    assert_eq!(pids.len(), 1);
    assert!(
        all_dead_within(&pids, Duration::from_secs(1)).await,
        "el nieto ignora TERM: solo el SIGKILL al grupo lo mata"
    );
}

#[tokio::test]
async fn dropping_the_future_kills_the_group() {
    let home = TempDir::new().unwrap();
    let (a, b) = (home.path().join("a"), home.path().join("b"));
    let reaper = Reaper(vec![a.clone(), b.clone()]);
    let cancel = CancellationToken::new();
    let r = runner(&home);
    {
        let run = r.run(
            sh(
                TWO_SLEEPS,
                &[&a, &b],
                Duration::from_secs(60),
                CmdMode::Capture,
            ),
            &cancel,
        );
        let files = [a.clone(), b.clone()];
        tokio::select! {
            _ = run => panic!("no debía terminar sola"),
            () = pids_ready(&files) => {}
        }
        // `run` se suelta aquí, sin haber terminado.
    }
    let pids = reaper.pids();
    assert_eq!(pids.len(), 2);
    assert!(all_dead_within(&pids, Duration::from_secs(4)).await);
}

#[tokio::test]
async fn detached_does_not_kill_the_group_after_a_clean_exit() {
    let home = TempDir::new().unwrap();
    let a = home.path().join("a");
    let reaper = Reaper(vec![a.clone()]);
    let out = runner(&home)
        .run(
            sh(
                "sleep 100 & echo $! > \"$1\"; exit 0",
                &[&a],
                Duration::from_secs(10),
                CmdMode::Detached,
            ),
            &CancellationToken::new(),
        )
        .await;
    assert_eq!(out.exit_code, Some(0));
    assert!(!out.timed_out);
    assert!(out.stdout.is_empty(), "Detached no captura salida");
    let pids = reaper.pids();
    assert_eq!(pids.len(), 1);
    // Una señal tarda en surtir efecto: se sondea un rato, no solo justo después.
    for _ in 0..6 {
        assert!(
            alive(pids[0]),
            "el sleep debe seguir vivo tras un final limpio"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn detached_nonzero_exit_kills_the_group() {
    let home = TempDir::new().unwrap();
    let a = home.path().join("a");
    let reaper = Reaper(vec![a.clone()]);
    let out = runner(&home)
        .run(
            sh(
                "sleep 100 & echo $! > \"$1\"; exit 3",
                &[&a],
                Duration::from_secs(10),
                CmdMode::Detached,
            ),
            &CancellationToken::new(),
        )
        .await;
    assert_eq!(out.exit_code, Some(3));
    let pids = reaper.pids();
    assert_eq!(pids.len(), 1);
    assert!(all_dead_within(&pids, Duration::from_secs(4)).await);
}

#[tokio::test]
async fn detached_timeout_kills_the_group() {
    let home = TempDir::new().unwrap();
    let (a, b) = (home.path().join("a"), home.path().join("b"));
    let reaper = Reaper(vec![a.clone(), b.clone()]);
    let out = runner(&home)
        .run(
            sh(TWO_SLEEPS, &[&a, &b], SHORT, CmdMode::Detached),
            &CancellationToken::new(),
        )
        .await;
    assert!(out.timed_out);
    let pids = reaper.pids();
    assert_eq!(pids.len(), 2, "el sh debió escribir los dos PID");
    assert!(all_dead_within(&pids, Duration::from_secs(4)).await);
}

#[tokio::test]
async fn capture_kills_a_background_child_of_the_group_without_waiting() {
    // El `sleep` hereda las tuberías: el EOF llega porque se mata el grupo al salir el líder.
    let home = TempDir::new().unwrap();
    let a = home.path().join("a");
    let reaper = Reaper(vec![a.clone()]);
    let t = Instant::now();
    let out = runner(&home)
        .run(
            sh(
                "sleep 100 & echo $! > \"$1\"; exit 0",
                &[&a],
                Duration::from_secs(10),
                CmdMode::Capture,
            ),
            &CancellationToken::new(),
        )
        .await;
    assert!(
        t.elapsed() < Duration::from_secs(3),
        "esperó a las tuberías"
    );
    assert_eq!(out.exit_code, Some(0));
    assert!(
        out.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let pids = reaper.pids();
    assert_eq!(pids.len(), 1);
    assert!(all_dead_within(&pids, Duration::from_secs(2)).await);
}

#[tokio::test]
async fn capture_does_not_hang_on_pipes_held_outside_the_group() {
    // ADR-16: un nieto con `setsid` sale del grupo con stdout y stderr. Sin subreaper no se le
    // puede matar, pero el turno no se cuelga y queda el aviso.
    let home = TempDir::new().unwrap();
    let a = home.path().join("a");
    let reaper = Reaper(vec![a.clone()]);
    // El nieto escribe su PID ya en su sesión, y el líder lo espera: así el `killpg` del final no
    // lo alcanza antes del `setsid`.
    let script = "setsid sh -c 'echo $$ > \"$1\"; exec sleep 1000' x \"$1\" & \
                  until [ -s \"$1\" ]; do sleep 0.05; done; exit 0";
    let t = Instant::now();
    let out = runner(&home)
        .run(
            sh(script, &[&a], Duration::from_secs(10), CmdMode::Capture),
            &CancellationToken::new(),
        )
        .await;
    assert!(t.elapsed() < Duration::from_secs(3), "{:?}", t.elapsed());
    assert_eq!(out.exit_code, Some(0));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("tuberías siguen abiertas"), "{stderr}");
    let pids = reaper.pids();
    assert_eq!(pids.len(), 1);
    assert!(
        alive(pids[0]),
        "fuera del grupo sigue vivo; lo mata la Reaper"
    );
}

#[tokio::test]
async fn detached_cancel_still_kills_the_group() {
    // R-20 solo perdona un final limpio: cancelar (o agotar el plazo, mismo camino) mata el grupo.
    let home = TempDir::new().unwrap();
    let (a, b) = (home.path().join("a"), home.path().join("b"));
    let reaper = Reaper(vec![a.clone(), b.clone()]);
    let cancel = CancellationToken::new();
    let r = runner(&home);
    let run = r.run(
        sh(
            TWO_SLEEPS,
            &[&a, &b],
            Duration::from_secs(60),
            CmdMode::Detached,
        ),
        &cancel,
    );
    let trigger = async {
        pids_ready(&[a.clone(), b.clone()]).await;
        cancel.cancel();
    };
    let (out, ()) = tokio::join!(run, trigger);
    assert!(out.cancelled);
    assert!(!out.timed_out);
    assert_eq!(out.exit_code, None, "el sh murió por una señal");
    assert_eq!(out.signal, Some(Signal::TERM.as_raw()));
    let pids = reaper.pids();
    assert_eq!(pids.len(), 2);
    assert!(all_dead_within(&pids, Duration::from_secs(4)).await);
}

fn env(home: &Path) -> PolicyEnv {
    PolicyEnv {
        home: home.to_path_buf(),
        uid: 1000,
        daemon_pid: 1,
        tainted: false,
    }
}

#[tokio::test]
async fn action_without_handler_is_an_error_and_runs_nothing() {
    let home = TempDir::new().unwrap();
    let auth = authorize(
        Action::Fs(FsAction::List {
            path: home.path().to_path_buf(),
        }),
        &env(home.path()),
        None,
    )
    .unwrap();
    let fake = FakeRunner::new(vec![FakeRunner::ok("no debe usarse")]);
    let ex = Executor::new(fake.clone());
    let out = ex.run(auth, &CancellationToken::new()).await;
    assert!(out.is_error());
    assert!(
        out.content.contains("todavía no disponible"),
        "{}",
        out.content
    );
    assert_eq!(out.outcome, Outcome::NotExecuted);
    assert_eq!(out.exit_code, None);
    assert!(fake.calls().is_empty(), "no debía lanzar ningún argv");
}
