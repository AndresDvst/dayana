#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje
//! F2-U03: ejecutor real con programas inocuos (hijos de la prueba) y `Executor::run` con `FakeRunner`.
//! Cada prueba que lanza procesos los registra en una `Reaper`, que al soltarse mata por PID exacto
//! lo que siga vivo, incluso si la prueba falla a medias.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use common::fake_runner::FakeRunner;
use dayana::exec::{CmdEnv, CmdMode, CmdSpec, CommandRunner, Executor, RealRunner, Stage};
use dayana::policy::approval::{ApprovalId, ApprovedBy, Decision};
use dayana::policy::authorize;
use dayana::policy::risk::PolicyEnv;
use dayana::tools::{Action, CalendarAction, DesktopAction, FsAction, NoteAction};
use dayana_common::db::Outcome;
use rustix::process::{Pid, Signal, kill_process};
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;

/// Plazo corto: da tiempo a que el `sh` escriba sus PID incluso en una máquina lenta.
const SHORT: Duration = Duration::from_secs(1);

/// Las pruebas solo usan rutas absolutas; en `/` un programa no puede escribir nada por error.
fn root() -> PathBuf {
    PathBuf::from("/")
}

fn spec(argv: &[&str], timeout: Duration, mode: CmdMode) -> CmdSpec {
    CmdSpec {
        argv: argv.iter().map(|s| s.to_string()).collect(),
        arg0: None,
        pipe: Vec::new(),
        env: CmdEnv::Inherit,
        workdir: root(),
        timeout,
        mode,
    }
}

fn stage(argv: &[&str]) -> Stage {
    Stage {
        argv: argv.iter().map(|s| s.to_string()).collect(),
        arg0: None,
    }
}

fn sh(script: &str, args: &[&Path], timeout: Duration, mode: CmdMode) -> CmdSpec {
    let mut argv = vec!["sh".to_string(), "-c".into(), script.into(), "x".into()];
    argv.extend(args.iter().map(|p| p.to_string_lossy().into_owned()));
    CmdSpec {
        argv,
        arg0: None,
        pipe: Vec::new(),
        env: CmdEnv::Inherit,
        workdir: root(),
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

/// El grupo de procesos de `pid` (campo `pgrp` de `/proc/<pid>/stat`), si existe.
fn group_of(pid: u32) -> Option<u32> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    stat.rsplit(") ")
        .next()?
        .split_whitespace()
        .nth(2)?
        .parse()
        .ok()
}

/// Vivo y todavía en el grupo `pgid`: un PID reutilizado por otro proceso no cuenta.
fn alive_in(pid: u32, pgid: u32) -> bool {
    alive(pid) && group_of(pid) == Some(pgid)
}

/// Espera hasta `limit` a que ninguno de `pids` siga vivo dentro del grupo `pgid`.
async fn gone_from_group_within(pids: &[u32], pgid: u32, limit: Duration) -> bool {
    let end = Instant::now() + limit;
    while Instant::now() < end {
        if pids.iter().all(|p| !alive_in(*p, pgid)) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    pids.iter().all(|p| !alive_in(*p, pgid))
}

/// El PID que un `sh` escribió en `file`.
fn pid_in(file: &Path) -> u32 {
    fs::read_to_string(file)
        .expect("el sh debió escribir su PID")
        .trim()
        .parse()
        .expect("un PID")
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

#[tokio::test]
async fn timeout_kills_the_whole_group() {
    let home = TempDir::new().unwrap();
    let (a, b) = (home.path().join("a"), home.path().join("b"));
    let reaper = Reaper(vec![a.clone(), b.clone()]);
    let t = Instant::now();
    let out = RealRunner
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
    let script = "head -c 20000 /dev/zero | tr '\\0' a; head -c 9000 /dev/zero | tr '\\0' b >&2";
    let out = RealRunner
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
    let script = "head -c 8192 /dev/zero | tr '\\0' a; head -c 8193 /dev/zero | tr '\\0' b >&2";
    let out = RealRunner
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
    let out = RealRunner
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
    let out = RealRunner
        .run(
            sh("exit 3", &[], Duration::from_secs(10), CmdMode::Capture),
            &CancellationToken::new(),
        )
        .await;
    assert_eq!(out.exit_code, Some(3));
}

#[tokio::test]
async fn missing_program_does_not_panic_and_has_no_exit_code() {
    let out = RealRunner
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
    assert!(why.contains("no encontrado"), "{why}");
    assert_eq!((out.exit_code, out.signal), (None, None));
    assert!(!out.timed_out && !out.cancelled);
}

#[tokio::test]
async fn launch_error_gives_a_short_cause_without_paths() {
    // SF M3: el texto va al modelo; la ruta y el `os error`, solo al registro.
    let home = TempDir::new().unwrap();
    let missing = home.path().join("no-existe");
    let plain = home.path().join("sin-permiso");
    fs::write(&plain, "#!/bin/sh\n").unwrap();
    for (program, want) in [(&missing, "no encontrado"), (&plain, "sin permiso")] {
        let out = RealRunner
            .run(
                spec(
                    &[program.to_str().unwrap()],
                    Duration::from_secs(10),
                    CmdMode::Capture,
                ),
                &CancellationToken::new(),
            )
            .await;
        let why = out.launch_error.expect("debía fallar al lanzar");
        let name = program.file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(why, format!("no se pudo lanzar `{name}`: {want}"));
    }
}

#[tokio::test]
async fn empty_argv_is_a_launch_error() {
    let out = RealRunner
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
    let out = RealRunner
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
    let out = RealRunner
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
    let out = RealRunner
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
    let out = RealRunner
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
async fn stdin_is_dev_null_also_for_the_first_stage_of_a_pipe() {
    // Se mira el descriptor 0 del hijo: no depende de cómo se lanzaron las pruebas (PT M6).
    let readlink = ["/usr/bin/readlink", "/proc/self/fd/0"];
    let alone = RealRunner
        .run(
            spec(&readlink, Duration::from_secs(10), CmdMode::Capture),
            &CancellationToken::new(),
        )
        .await;
    assert_eq!(String::from_utf8_lossy(&alone.stdout), "/dev/null\n");
    let mut piped = spec(&readlink, Duration::from_secs(10), CmdMode::Capture);
    piped.pipe = vec![stage(&["/usr/bin/cat"])];
    let out = RealRunner.run(piped, &CancellationToken::new()).await;
    assert_eq!(String::from_utf8_lossy(&out.stdout), "/dev/null\n");
}

#[tokio::test]
async fn working_directory_is_the_one_in_the_spec() {
    let home = TempDir::new().unwrap();
    let mut s = spec(&["pwd"], Duration::from_secs(10), CmdMode::Capture);
    s.workdir = home.path().to_path_buf();
    let out = RealRunner.run(s, &CancellationToken::new()).await;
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
    let r = RealRunner;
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
    let out = RealRunner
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
    let r = RealRunner;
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
    let r = RealRunner;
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
    let out = RealRunner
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
    // `b` es el líder, que ya salió: no va en la `Reaper`, solo dice qué grupo mirar.
    let (a, b) = (home.path().join("a"), home.path().join("b"));
    let reaper = Reaper(vec![a.clone()]);
    let out = RealRunner
        .run(
            sh(
                "sleep 100 & echo $! > \"$1\"; echo $$ > \"$2\"; exit 3",
                &[&a, &b],
                Duration::from_secs(10),
                CmdMode::Detached,
            ),
            &CancellationToken::new(),
        )
        .await;
    assert_eq!(out.exit_code, Some(3));
    let pids = reaper.pids();
    assert_eq!(pids.len(), 1);
    assert!(gone_from_group_within(&pids, pid_in(&b), Duration::from_secs(4)).await);
}

#[tokio::test]
async fn detached_timeout_kills_the_group() {
    let home = TempDir::new().unwrap();
    let (a, b) = (home.path().join("a"), home.path().join("b"));
    let reaper = Reaper(vec![a.clone(), b.clone()]);
    let out = RealRunner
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
    // `b` es el líder, que ya salió: no va en la `Reaper`, solo dice qué grupo mirar.
    let (a, b) = (home.path().join("a"), home.path().join("b"));
    let reaper = Reaper(vec![a.clone()]);
    let t = Instant::now();
    let out = RealRunner
        .run(
            sh(
                "sleep 100 & echo $! > \"$1\"; echo $$ > \"$2\"; exit 0",
                &[&a, &b],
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
    assert!(gone_from_group_within(&pids, pid_in(&b), Duration::from_secs(2)).await);
}

#[tokio::test]
async fn capture_does_not_hang_on_pipes_held_outside_the_group() {
    // ADR-16: un nieto con `setsid` sale del grupo con stdout y stderr, y `killpg` no lo alcanza;
    // el turno no se cuelga y queda el aviso. Este binario no es *subreaper* (solo lo es
    // `tests/reaper.rs`), así que aquí el nieto queda fuera del árbol; en el demonio lo adoptaría y
    // lo recogería al morir (F2-U19), pero seguiría vivo y fuera del grupo.
    let home = TempDir::new().unwrap();
    let a = home.path().join("a");
    let reaper = Reaper(vec![a.clone()]);
    // El nieto escribe su PID ya en su sesión, y el líder lo espera: así el `killpg` del final no
    // lo alcanza antes del `setsid`.
    let script = "setsid sh -c 'echo $$ > \"$1\"; exec sleep 1000' x \"$1\" & \
                  until [ -s \"$1\" ]; do sleep 0.05; done; exit 0";
    let t = Instant::now();
    let out = RealRunner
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
    let r = RealRunner;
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
        Action::Calendar(CalendarAction::Today),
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

// F2-U18 (N1): las notas las ejecuta el turno con su `Db`; si una llegara al ejecutor, no se
// ejecuta ni dice «todavía no disponible», que confundiría al modelo.
#[tokio::test]
async fn a_note_that_reaches_the_executor_is_not_run() {
    let home = TempDir::new().unwrap();
    let auth = authorize(Action::Notes(NoteAction::List), &env(home.path()), None).unwrap();
    let fake = FakeRunner::new(vec![FakeRunner::ok("no debe usarse")]);
    let out = Executor::new(fake.clone())
        .run(auth, &CancellationToken::new())
        .await;
    assert_eq!(out.outcome, Outcome::Error, "es un fallo de programa");
    assert_eq!(out.content, "las notas las ejecuta el turno; no se ejecutó");
    assert_eq!(out.exit_code, None);
    assert!(fake.calls().is_empty(), "no debía lanzar ningún argv");
}

// ---- F2-U14: música sin bus de sesión ----

#[tokio::test]
async fn media_action_without_session_bus_is_an_error() {
    let home = TempDir::new().unwrap();
    let env = env(home.path());
    // `media_play` es `Allow`: si la política cambiara, esto debe fallar, no buscar otra vía.
    let auth = authorize(Action::Desktop(DesktopAction::MediaPlay), &env, None)
        .expect("media_play se autoriza sin aprobación");
    let ex = Executor::new(FakeRunner::new(vec![]));
    let out = ex.run(auth, &CancellationToken::new()).await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert!(
        out.content.contains("no hay conexión con el bus de sesión"),
        "{}",
        out.content
    );
}

// ---- F2-U08: fs de solo lectura en el ejecutor ----

#[tokio::test]
async fn read_only_fs_actions_never_launch_a_process() {
    let home = TempDir::new().unwrap();
    fs::write(home.path().join("a.txt"), "hola").unwrap();
    for (action, expected) in [
        (
            FsAction::Read {
                path: home.path().join("a.txt"),
            },
            "hola",
        ),
        (
            FsAction::List {
                path: home.path().to_path_buf(),
            },
            "a.txt",
        ),
        (
            FsAction::Search {
                path: home.path().to_path_buf(),
                query: "a.t".into(),
            },
            "a.txt",
        ),
    ] {
        // Buscar desde el `home` pide confirmación; se aprueba siempre, que en `Allow` no estorba.
        let auth = authorize(Action::Fs(action), &env(home.path()), Some(approved())).unwrap();
        let fake = FakeRunner::new(vec![FakeRunner::ok("no debe usarse")]);
        let out = Executor::new(fake.clone())
            .run(auth, &CancellationToken::new())
            .await;
        assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
        assert!(out.content.contains(expected), "{}", out.content);
        assert!(fake.calls().is_empty(), "fs no lanza procesos");
    }
}

#[tokio::test]
async fn fs_write_is_executed_through_the_executor_only_when_approved() {
    // F2-U10: ya no queda ninguna escritura «no disponible».
    let home = TempDir::new().unwrap();
    let f = home.path().join("a");
    fs::write(&f, "viejo\n").unwrap();
    let env = env(home.path());
    let prepared = dayana::tools::fs::prepare(Action::Fs(FsAction::write(&f, "nuevo\n")), &env)
        .expect("debía prepararse");

    // Sin aprobación no se autoriza y el disco no cambia.
    assert!(authorize(prepared.clone(), &env, None).is_err());
    assert_eq!(fs::read_to_string(&f).unwrap(), "viejo\n");

    let auth = authorize(prepared, &env, Some(approved())).unwrap();
    let fake = FakeRunner::new(vec![]);
    let out = Executor::new(fake.clone())
        .run(auth, &CancellationToken::new())
        .await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(out.content, "archivo escrito: +1/\u{2212}1");
    assert_eq!(fs::read_to_string(&f).unwrap(), "nuevo\n");
    assert!(fake.calls().is_empty(), "fs no lanza procesos");
    assert_eq!(fs::read_dir(home.path()).unwrap().count(), 1);
}

// ---- F2-U09: trash por `gio`, siempre con el runner simulado ----

fn trash(path: &Path) -> Action {
    Action::Fs(FsAction::Trash {
        path: path.to_path_buf(),
    })
}

fn entries(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .expect("leer carpeta")
        .map(|e| {
            e.expect("entrada")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names
}

#[tokio::test]
async fn trash_without_approval_runs_nothing_and_changes_nothing() {
    let home = TempDir::new().unwrap();
    let f = home.path().join("a.txt");
    fs::write(&f, "x").unwrap();
    let before = entries(home.path());
    // Sin aprobación no hay `Authorized`: el ejecutor ni siquiera llega a verse la acción.
    assert!(authorize(trash(&f), &env(home.path()), None).is_err());
    assert_eq!(entries(home.path()), before);
    assert_eq!(fs::read_to_string(&f).unwrap(), "x");
}

#[tokio::test]
async fn trash_approved_calls_gio_with_the_exact_argv() {
    let home = TempDir::new().unwrap();
    let f = home.path().join("a.txt");
    fs::write(&f, "x").unwrap();
    let auth = authorize(trash(&f), &env(home.path()), Some(approved())).unwrap();
    let fake = FakeRunner::new(vec![FakeRunner::ok("")]);
    let out = Executor::new(fake.clone())
        .run(auth, &CancellationToken::new())
        .await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    let calls = fake.calls();
    assert_eq!(calls.len(), 1, "{:?}", fake.argvs());
    let argv = &calls[0].argv;
    assert!(argv[0].ends_with("/gio"), "{argv:?}");
    let real = fs::canonicalize(&f).unwrap();
    assert_eq!(
        argv[1..],
        ["trash", "--", real.to_str().unwrap()],
        "{argv:?}"
    );
    assert!(
        matches!(calls[0].mode, CmdMode::Capture),
        "{:?}",
        calls[0].mode
    );
}

#[tokio::test]
async fn trash_of_a_link_passes_the_link_not_its_target() {
    let home = TempDir::new().unwrap();
    let target = home.path().join("objetivo.txt");
    fs::write(&target, "x").unwrap();
    let link = home.path().join("enlace");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let auth = authorize(trash(&link), &env(home.path()), Some(approved())).unwrap();
    let fake = FakeRunner::new(vec![FakeRunner::ok("")]);
    let out = Executor::new(fake.clone())
        .run(auth, &CancellationToken::new())
        .await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    let expected = fs::canonicalize(home.path()).unwrap().join("enlace");
    let argvs = fake.argvs();
    assert_eq!(argvs.len(), 1, "{argvs:?}");
    assert_eq!(argvs[0][1..], ["trash", "--", expected.to_str().unwrap()]);
}

#[tokio::test]
async fn trash_reports_a_failing_gio_as_an_error() {
    let home = TempDir::new().unwrap();
    let f = home.path().join("a.txt");
    fs::write(&f, "x").unwrap();
    let auth = authorize(trash(&f), &env(home.path()), Some(approved())).unwrap();
    // Tras un enlace, el stderr de `gio` lleva la ruta real: no llega al modelo.
    let failed = dayana::exec::CmdOutput {
        exit_code: Some(1),
        stderr: b"gio: /home/x/.ssh/id_ed25519: error".to_vec(),
        ..FakeRunner::ok("")
    };
    let out = Executor::new(FakeRunner::new(vec![failed]))
        .run(auth, &CancellationToken::new())
        .await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert_eq!(
        out.content,
        "no se pudo mandar a la papelera (gio salió con el código 1)"
    );
    assert_eq!(out.exit_code, Some(1));
}

#[tokio::test]
async fn trash_through_a_folder_that_is_a_link_passes_the_real_path() {
    let home = TempDir::new().unwrap();
    fs::create_dir(home.path().join("docs")).unwrap();
    fs::write(home.path().join("docs/a.txt"), "x").unwrap();
    std::os::unix::fs::symlink(home.path().join("docs"), home.path().join("atajo")).unwrap();
    let asked = home.path().join("atajo/a.txt");
    let auth = authorize(trash(&asked), &env(home.path()), Some(approved())).unwrap();
    let fake = FakeRunner::new(vec![FakeRunner::ok("")]);
    let out = Executor::new(fake.clone())
        .run(auth, &CancellationToken::new())
        .await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    let real = fs::canonicalize(home.path()).unwrap().join("docs/a.txt");
    let argvs = fake.argvs();
    assert_eq!(argvs.len(), 1, "{argvs:?}");
    assert_eq!(argvs[0][1..], ["trash", "--", real.to_str().unwrap()]);
}

#[tokio::test]
async fn trash_that_succeeds_silently_says_it_went_to_the_trash() {
    let home = TempDir::new().unwrap();
    let f = home.path().join("a.txt");
    fs::write(&f, "x").unwrap();
    let auth = authorize(trash(&f), &env(home.path()), Some(approved())).unwrap();
    let out = Executor::new(FakeRunner::new(vec![FakeRunner::ok("")]))
        .run(auth, &CancellationToken::new())
        .await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(out.content, "movido a la papelera");
}

fn approved() -> Decision {
    Decision::Approved {
        id: ApprovalId::new(1).expect("1 no es 0"),
        by: ApprovedBy::Window,
    }
}

// ---- F2-U06b: arg0, tuberías y entorno limpio en el ejecutor real ----

#[tokio::test]
async fn arg0_is_what_the_program_sees_as_its_name() {
    let mut s = spec(
        &["/bin/sh", "-c", "echo $0"],
        Duration::from_secs(10),
        CmdMode::Capture,
    );
    s.arg0 = Some("zzz".into());
    let out = RealRunner.run(s, &CancellationToken::new()).await;
    assert_eq!(String::from_utf8_lossy(&out.stdout), "zzz\n");
}

#[tokio::test]
async fn clean_env_gives_the_child_only_the_listed_variables() {
    let mut s = spec(&["/usr/bin/env"], Duration::from_secs(10), CmdMode::Capture);
    s.env = CmdEnv::Clean(vec![("A".into(), "1".into())]);
    let out = RealRunner.run(s, &CancellationToken::new()).await;
    assert_eq!(String::from_utf8_lossy(&out.stdout), "A=1\n");
}

#[tokio::test]
async fn pipe_stages_are_chained_and_the_exit_code_is_the_last_ones() {
    let mut s = spec(
        &["/bin/sh", "-c", "echo e1 >&2; echo dato; exit 5"],
        Duration::from_secs(10),
        CmdMode::Capture,
    );
    s.pipe = vec![Stage {
        argv: ["/bin/sh", "-c", "cat; echo e2 >&2; exit 3"]
            .map(String::from)
            .to_vec(),
        arg0: None,
    }];
    let out = RealRunner.run(s, &CancellationToken::new()).await;
    assert_eq!(String::from_utf8_lossy(&out.stdout), "dato\n");
    assert_eq!(out.exit_code, Some(3));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("e1") && stderr.contains("e2"), "{stderr}");
}

#[tokio::test]
async fn an_endless_producer_in_a_pipe_does_not_hang_the_turn() {
    // `head` sale tras la primera línea y `yes` muere por SIGPIPE.
    let mut s = spec(&["/usr/bin/yes"], Duration::from_secs(10), CmdMode::Capture);
    s.pipe = vec![Stage {
        argv: ["/usr/bin/head", "-1"].map(String::from).to_vec(),
        arg0: None,
    }];
    let t = Instant::now();
    let out = RealRunner.run(s, &CancellationToken::new()).await;
    assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
    assert!(!out.timed_out);
    assert_eq!(String::from_utf8_lossy(&out.stdout), "y\n");
    assert_eq!(out.exit_code, Some(0));
    // SIGPIPE es el final normal de un productor: no se cuenta, como en bash.
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!stderr.contains("[etapa"), "{stderr}");
}

#[tokio::test]
async fn all_pipe_stages_share_one_group_that_the_timeout_kills() {
    let home = TempDir::new().unwrap();
    let (a, b) = (home.path().join("a"), home.path().join("b"));
    let reaper = Reaper(vec![a.clone(), b.clone()]);
    let script = "echo $$ > \"$1\"; exec sleep 1000";
    let mut s = sh(script, &[&a], SHORT, CmdMode::Capture);
    s.pipe = vec![Stage {
        argv: vec![
            "sh".into(),
            "-c".into(),
            script.into(),
            "x".into(),
            b.to_string_lossy().into_owned(),
        ],
        arg0: None,
    }];
    // Si las etapas no comparten grupo, el plazo no las mata y esto se colgaría (PT M7).
    let out = tokio::time::timeout(
        Duration::from_secs(10),
        RealRunner.run(s, &CancellationToken::new()),
    )
    .await
    .expect("el plazo debía matar las dos etapas");
    assert!(out.timed_out);
    let pids = reaper.pids();
    assert_eq!(pids.len(), 2, "las dos etapas debieron arrancar");
    assert!(all_dead_within(&pids, Duration::from_secs(4)).await);
}

#[tokio::test]
async fn pass_pat_pwd_apikey_and_bearer_names_are_not_inherited() {
    // SAFETY: ver `SET_VAR_SAFETY`.
    unsafe {
        std::env::set_var("U06B_DB_PASS", "s1");
        std::env::set_var("U06B_GH_PAT", "s2");
        std::env::set_var("U06B_DB_PWD", "s3");
        std::env::set_var("U06B_APIKEY_X", "s4");
        std::env::set_var("U06B_X_BEARER_Y", "s5");
        std::env::set_var("U06B_KEEP", "visible");
    }
    let out = RealRunner
        .run(
            spec(
                &[
                    "printenv",
                    "U06B_DB_PASS",
                    "U06B_GH_PAT",
                    "U06B_DB_PWD",
                    "U06B_APIKEY_X",
                    "U06B_X_BEARER_Y",
                    "U06B_KEEP",
                ],
                Duration::from_secs(10),
                CmdMode::Capture,
            ),
            &CancellationToken::new(),
        )
        .await;
    // Solo imprime las que existen; `printenv` sale con 1 si falta alguna.
    assert_eq!(String::from_utf8_lossy(&out.stdout), "visible\n");
    assert_eq!(out.exit_code, Some(1));
}

#[tokio::test]
async fn joined_stderr_keeps_the_last_stage_whole_within_8kb() {
    // PT A3 y SF M2: 6 KB + 6 KB de stderr; la última entera, la primera solo lo que cabe.
    let first = spec(
        &["/bin/sh", "-c", "head -c 6144 /dev/zero | tr '\\0' a >&2"],
        Duration::from_secs(10),
        CmdMode::Capture,
    );
    let mut s = first;
    s.pipe = vec![stage(&[
        "/bin/sh",
        "-c",
        "cat >/dev/null; head -c 6144 /dev/zero | tr '\\0' b >&2",
    ])];
    let out = RealRunner.run(s, &CancellationToken::new()).await;
    assert_eq!(out.exit_code, Some(0));
    assert!(out.stdout.is_empty());
    assert_eq!(out.stderr.len(), 8192);
    let mut want = vec![b'a'; 8192 - 6144];
    want.extend(vec![b'b'; 6144]);
    assert!(
        out.stderr == want,
        "la última etapa debía quedar entera al final"
    );
    assert_eq!(out.discarded_bytes, 2 * 6144 - 8192);
}

#[tokio::test]
async fn an_earlier_stage_that_fails_is_reported_without_changing_the_result() {
    // SF M1: como bash sin `pipefail`, el código es el de la última; el fallo de antes se cuenta.
    let mut s = spec(
        &["/bin/sh", "-c", "exit 1"],
        Duration::from_secs(10),
        CmdMode::Capture,
    );
    s.pipe = vec![stage(&["/usr/bin/cat"])];
    let out = RealRunner.run(s, &CancellationToken::new()).await;
    assert_eq!(out.exit_code, Some(0));
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        "[etapa 1 `sh`: código 1]\n"
    );
    // Una señal que no viene de Dayana también se cuenta.
    let mut s = spec(
        &["/bin/sh", "-c", "kill -USR1 $$"],
        Duration::from_secs(10),
        CmdMode::Capture,
    );
    s.pipe = vec![stage(&["/usr/bin/cat"])];
    let out = RealRunner.run(s, &CancellationToken::new()).await;
    assert_eq!(out.exit_code, Some(0));
    let usr1 = Signal::USR1.as_raw();
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        format!("[etapa 1 `sh`: señal {usr1}]\n")
    );
}

#[tokio::test]
async fn an_earlier_stage_still_running_is_killed_and_not_reported() {
    // Al salir la última, Dayana mata el grupo: ese SIGKILL no es un fallo de la etapa (y no se espera).
    let mut s = spec(
        &["/usr/bin/sleep", "100"],
        Duration::from_secs(10),
        CmdMode::Capture,
    );
    s.pipe = vec![stage(&["/usr/bin/true"])];
    let t = Instant::now();
    let out = RealRunner.run(s, &CancellationToken::new()).await;
    assert!(t.elapsed() < Duration::from_secs(3), "{:?}", t.elapsed());
    assert_eq!(out.exit_code, Some(0));
    assert!(
        out.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[tokio::test]
async fn detached_with_a_pipe_is_a_launch_error_and_runs_nothing() {
    // TD M2: `Detached` no recoge las etapas anteriores.
    let home = TempDir::new().unwrap();
    let marker = home.path().join("lanzado");
    let mut s = spec(
        &["/usr/bin/touch", marker.to_str().unwrap()],
        Duration::from_secs(10),
        CmdMode::Detached,
    );
    s.pipe = vec![stage(&["/usr/bin/cat"])];
    let out = RealRunner.run(s, &CancellationToken::new()).await;
    assert!(out.launch_error.is_some());
    assert_eq!((out.exit_code, out.signal), (None, None));
    assert!(!marker.exists(), "no debía lanzarse ninguna etapa");
}
