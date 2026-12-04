#![cfg(target_os = "linux")]
// En pruebas, un fallo de preparación debe abortar con mensaje.
#![allow(clippy::expect_used)]
// Limpieza en `Drop` y en el generador de huérfanos: un fallo al matar o recoger no cambia el resultado.
#![allow(clippy::let_underscore_must_use)]
// Las pruebas se serializan con un `Mutex` que se retiene durante los `await`: es a propósito, para
// que el `sweep` de una no recoja los huérfanos de otra.
#![allow(clippy::await_holding_lock)]
// Aquí sí se barre: todo `Command::spawn` va dentro de `spawn_own`.
#![allow(clippy::disallowed_methods)]
//! F2-U19 (R-21, CC-09.10): el demonio como *subreaper*. Este es el ÚNICO binario de pruebas que
//! llama a `become_subreaper()`: la bandera es del proceso y los `Sleeper`/`Reaper` de `exec.rs` y
//! `process.rs` no deben verse afectados. Todo hijo se lanza con `spawn_own` (también el `sh`
//! intermedio) y las pruebas van en serie, porque un `sweep` en paralelo podría llevarse lo ajeno.
//! Cada prueba mata por PID exacto (tras comprobar su `cmdline`) y espera a lo que lanza.
//!
//! Los números (`// N`) son los criterios del RED: el 4 tiene dos pruebas (std y tokio), el 9 («sin
//! zombis») se comprueba dentro del 3 y del 6, el 10 lo añadió el GREEN y el 11, la G2.

mod common;
use common::policy_env::env_at;

use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::fd::{AsRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use dayana::exec::{CmdEnv, CmdMode, CmdSpec, CommandRunner, RealRunner};
use dayana::policy::approval::{ApprovalId, Approvals};
use dayana::policy::caller::{CallerClass, DaemonContext, SudoSlot, classify_pid};
use dayana::reaper::{self, spawn_own};
use dayana::tools::command::sudo_request_in;
use rustix::process::{Pid, Signal, WaitOptions, kill_process, waitpid};
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;

const LIMIT: Duration = Duration::from_secs(5);

static SERIAL: Mutex<()> = Mutex::new(());

/// Una prueba a la vez, y con la bandera de *subreaper* ya puesta.
fn start() -> MutexGuard<'static, ()> {
    let guard = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
    reaper::become_subreaper().expect("become_subreaper");
    guard
}

fn me() -> u32 {
    std::process::id()
}

fn stat_state(pid: u32) -> Option<char> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    stat.rsplit(") ").next()?.chars().next()
}

fn ppid(pid: u32) -> Option<u32> {
    fs::read_to_string(format!("/proc/{pid}/status"))
        .ok()?
        .lines()
        .find_map(|l| l.strip_prefix("PPid:"))?
        .trim()
        .parse()
        .ok()
}

fn exists(pid: u32) -> bool {
    Path::new(&format!("/proc/{pid}")).exists()
}

fn cmdline(pid: u32) -> Option<Vec<String>> {
    let raw = fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    Some(
        raw.split(|b| *b == 0)
            .filter(|p| !p.is_empty())
            .map(|p| String::from_utf8_lossy(p).into_owned())
            .collect(),
    )
}

/// Sondea hasta `LIMIT` (con `std::thread::sleep`, para las pruebas síncronas).
fn wait_until(mut cond: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + LIMIT;
    while Instant::now() < end {
        if cond() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    cond()
}

/// Igual, pero cediendo el hilo a tokio (la vigilancia de la ventana `sudo` corre en el ejecutor).
async fn wait_until_async(mut cond: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + LIMIT;
    while Instant::now() < end {
        if cond() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    cond()
}

fn read_pid(file: &Path) -> Option<u32> {
    fs::read_to_string(file).ok()?.trim().parse().ok()
}

/// Un nieto huérfano (doble fork con `setsid`) que dura mientras no se le mate. Al soltarse, si sigue
/// vivo y es el proceso que lanzó la prueba (se comprueba su `cmdline`), lo mata y, si es hijo
/// nuestro, lo recoge por PID exacto.
struct Orphan {
    pid: u32,
    cmd: Vec<String>,
}

impl Orphan {
    /// `sh` intermedio (con `spawn_own`) → `setsid sh -c '…; exec <prog> 1000' &` → sale.
    fn spawn(dir: &Path, prog: &str) -> Self {
        let file = dir.join(format!("pid-{}", prog.replace('/', "_")));
        let script = r#"setsid sh -c 'echo $$ > "$1"; exec "$2" 1000' x "$1" "$2" &"#;
        let (mut mid, _own) = spawn_own(
            || {
                Command::new("sh")
                    .args(["-c", script, "x"])
                    .arg(&file)
                    .arg(prog)
                    .spawn()
            },
            |c| Some(c.id()),
        )
        .expect("lanzar el sh intermedio");
        mid.wait().expect("recoger el sh intermedio");
        let cmd = vec![prog.to_owned(), "1000".to_owned()];
        // El pid lo escribe el propio nieto y su `cmdline` pasa a ser el del `exec`.
        assert!(
            wait_until(|| read_pid(&file).is_some_and(|p| cmdline(p).as_ref() == Some(&cmd))),
            "el nieto no llegó a ejecutar {prog}"
        );
        Self {
            pid: read_pid(&file).expect("pid del nieto"),
            cmd,
        }
    }

    /// SIGKILL por PID exacto, solo si sigue siendo el que lanzamos.
    fn kill(&self) {
        if cmdline(self.pid).as_ref() == Some(&self.cmd)
            && let Some(pid) = Pid::from_raw(self.pid as i32)
        {
            // Ya puede haber muerto entre la comprobación y la señal.
            let _ = kill_process(pid, Signal::KILL);
        }
    }
}

impl Drop for Orphan {
    fn drop(&mut self) {
        self.kill();
        let Some(pid) = Pid::from_raw(self.pid as i32) else {
            return;
        };
        // Si es hijo nuestro, se recoge por su PID (nunca con -1) y sin bloquear: con el plazo de
        // `wait_until`, una prueba que falla no se queda colgada si el proceso no llega a morir.
        wait_until(|| {
            ppid(self.pid) != Some(me())
                || !matches!(waitpid(Some(pid), WaitOptions::NOHANG), Ok(None))
        });
    }
}

fn sh_spec(script: &str, args: &[&Path], mode: CmdMode) -> CmdSpec {
    let mut argv = vec!["sh".to_owned(), "-c".into(), script.into(), "x".into()];
    argv.extend(args.iter().map(|p| p.to_string_lossy().into_owned()));
    CmdSpec {
        argv,
        arg0: None,
        pipe: Vec::new(),
        env: CmdEnv::Clean(vec![("PATH".to_owned(), "/usr/bin:/bin".to_owned())]),
        workdir: PathBuf::from("/"),
        timeout: Duration::from_secs(10),
        mode,
        read_only: Vec::new(),
    }
}

// 1
#[test]
fn become_subreaper_sets_the_flag() {
    let _s = start();
    reaper::become_subreaper().expect("become_subreaper");
    // El núcleo devuelve 1 (la bandera), no el pid: basta con que sea `Some`.
    let set = rustix::process::child_subreaper().expect("leer la bandera");
    assert!(set.is_some(), "la bandera de subreaper debe estar activa");
}

// 2
#[test]
fn a_double_forked_setsid_grandchild_is_adopted_by_us() {
    let _s = start();
    let dir = TempDir::new().expect("tmp");
    let orphan = Orphan::spawn(dir.path(), "sleep");
    assert!(
        wait_until(|| ppid(orphan.pid) == Some(me())),
        "PPid del nieto = {:?}, debía ser {} (el proceso de pruebas)",
        ppid(orphan.pid),
        me()
    );
}

// 3 y 9 (parte 1)
#[test]
fn a_killed_adopted_orphan_is_reaped_by_sweep() {
    let _s = start();
    let dir = TempDir::new().expect("tmp");
    let orphan = Orphan::spawn(dir.path(), "sleep");
    assert!(
        wait_until(|| ppid(orphan.pid) == Some(me())),
        "el nieto debe ser hijo nuestro antes de matarlo (PPid = {:?})",
        ppid(orphan.pid)
    );
    orphan.kill();
    let mut swept = 0;
    let gone = wait_until(|| {
        swept += reaper::sweep().expect("leer /proc");
        !exists(orphan.pid)
    });
    assert!(
        gone,
        "/proc/{} sigue existiendo (estado {:?})",
        orphan.pid,
        stat_state(orphan.pid)
    );
    assert!(swept >= 1, "sweep debía devolver >= 1 y devolvió {swept}");
    // 9: ningún zombi de esta prueba.
    assert_ne!(stat_state(orphan.pid), Some('Z'));
}

// 4 (std)
#[test]
fn sweep_does_not_steal_an_own_std_child() {
    let _s = start();
    let (mut child, own) = spawn_own(
        || Command::new("sh").args(["-c", "exit 7"]).spawn(),
        |c| Some(c.id()),
    )
    .expect("lanzar");
    let pid = child.id();
    assert!(reaper::is_own(pid), "spawn_own debe registrar el pid");
    assert!(wait_until(|| stat_state(pid) == Some('Z')), "no llegó a Z");
    reaper::sweep().expect("leer /proc");
    assert_eq!(stat_state(pid), Some('Z'), "sweep se llevó un hijo propio");
    assert_eq!(child.wait().expect("wait").code(), Some(7));
    drop(own);
    assert!(
        !reaper::is_own(pid),
        "al soltar Own el pid sale del registro"
    );
}

// 4 (tokio)
#[tokio::test]
async fn sweep_does_not_steal_an_own_tokio_child() {
    let _s = start();
    let (mut child, own) = spawn_own(
        || {
            tokio::process::Command::new("sh")
                .args(["-c", "exit 7"])
                .kill_on_drop(true)
                .spawn()
        },
        |c| c.id(),
    )
    .expect("lanzar");
    let pid = child.id().expect("pid");
    assert!(reaper::is_own(pid), "spawn_own debe registrar el pid");
    assert!(
        wait_until_async(|| stat_state(pid) == Some('Z')).await,
        "no llegó a Z"
    );
    reaper::sweep().expect("leer /proc");
    assert_eq!(stat_state(pid), Some('Z'), "sweep se llevó un hijo propio");
    let status = child.wait().await.expect("wait de tokio");
    assert_eq!(status.code(), Some(7));
    drop(own);
}

// 5
#[tokio::test]
async fn the_real_runner_registers_its_child_and_keeps_exit_codes() {
    let _s = start();
    let dir = TempDir::new().expect("tmp");
    // Fase 1: mientras vive el hijo del ejecutor, su pid está en el registro (falla si `exec.rs` no
    // usa `spawn_own`).
    let file = dir.path().join("pid");
    let spec = sh_spec(
        r#"echo $$ > "$1"; sleep 1; exit 3"#,
        &[&file],
        CmdMode::Capture,
    );
    let cancel = CancellationToken::new();
    let task = tokio::spawn({
        let cancel = cancel.clone();
        async move { RealRunner.run(spec, &cancel).await }
    });
    assert!(
        wait_until_async(|| read_pid(&file).is_some()).await,
        "el sh no escribió su pid"
    );
    let pid = read_pid(&file).expect("pid");
    let registered = reaper::is_own(pid);
    let first = task.await.expect("tarea");
    assert!(
        registered,
        "el hijo del ejecutor (pid {pid}) no estaba en el registro"
    );
    assert_eq!(first.exit_code, Some(3));

    // Fase 2: con un recolector agresivo y huérfanos nuevos, el código de salida se conserva.
    let stop = Arc::new(AtomicBool::new(false));
    let churn = std::thread::spawn({
        let stop = Arc::clone(&stop);
        move || {
            let mut launched = 0_usize;
            while !stop.load(Ordering::Acquire) {
                let spawned = spawn_own(
                    || {
                        Command::new("sh")
                            .args(["-c", "sh -c 'exit 0' & exit 0"])
                            .spawn()
                    },
                    |c| Some(c.id()),
                );
                if let Ok((mut mid, _own)) = spawned {
                    launched += 1;
                    // Un fallo de wait aquí no es lo que se prueba; el generador sigue.
                    let _ = mid.wait();
                }
                reaper::sweep().expect("leer /proc");
            }
            launched
        }
    });
    let mut codes = Vec::new();
    for _ in 0..30 {
        let out = RealRunner
            .run(
                sh_spec("exit 3", &[], CmdMode::Capture),
                &CancellationToken::new(),
            )
            .await;
        codes.push((out.exit_code, out.launch_error));
    }
    stop.store(true, Ordering::Release);
    let launched = churn.join().expect("hilo generador");
    // Sin huérfanos nuevos, la fase 2 no prueba nada.
    assert!(
        launched > 0,
        "el generador no llegó a lanzar ningún huérfano"
    );
    for (code, err) in codes {
        assert_eq!(code, Some(3), "error: {err:?}");
    }
}

// 6 y 9 (parte 2)
#[tokio::test]
async fn detached_grandchild_stays_alive_adopted_and_is_reaped_after_kill() {
    let _s = start();
    let dir = TempDir::new().expect("tmp");
    let file = dir.path().join("pid");
    let out = RealRunner
        .run(
            sh_spec(
                r#"sleep 1000 & echo $! > "$1""#,
                &[&file],
                CmdMode::Detached,
            ),
            &CancellationToken::new(),
        )
        .await;
    assert_eq!(out.exit_code, Some(0), "{:?}", out.launch_error);
    let pid = read_pid(&file).expect("pid del nieto");
    let orphan = Orphan {
        pid,
        cmd: vec!["sleep".into(), "1000".into()],
    };
    // También a que haya hecho el `exec` de `sleep`, como en `Orphan::spawn`: el `$!` del `sh` es el
    // hijo antes del `exec`, y `kill` no toca a un proceso cuyo `cmdline` aún no es el lanzado.
    assert!(
        wait_until_async(|| ppid(pid) == Some(me()) && cmdline(pid).as_ref() == Some(&orphan.cmd))
            .await,
        "el nieto debía seguir vivo, ser hijo nuestro y ejecutar sleep (PPid = {:?}, cmdline = {:?})",
        ppid(pid),
        cmdline(pid)
    );
    assert_ne!(stat_state(pid), Some('Z'));
    orphan.kill();
    let mut swept = 0;
    let gone = wait_until_async(|| {
        swept += reaper::sweep().expect("leer /proc");
        !exists(pid)
    })
    .await;
    assert!(
        gone,
        "/proc/{pid} sigue existiendo (estado {:?})",
        stat_state(pid)
    );
    assert!(swept >= 1);
    // 9: ningún zombi de esta prueba.
    assert_ne!(stat_state(pid), Some('Z'));
}

// 7
// Lo que importa es NO hacer `await` entre `launch` y `sweep` (por eso `wait_until` es síncrona): la
// vigilancia de la ranura es una tarea de este ejecutor y no arranca hasta el primer `await`, así que
// nadie más puede recoger la ventana antes del `sweep`. `current_thread` ya es el valor por defecto de
// `#[tokio::test]`; el atributo solo lo deja explícito.
#[tokio::test(flavor = "current_thread")]
async fn sweep_does_not_collect_the_sudo_window_while_the_slot_has_it() {
    let _s = start();
    let bin = TempDir::new().expect("bin");
    fs::write(bin.path().join("apt-get"), "").expect("apt-get falso");
    let env = env_at("/home/prueba", me());
    let shown = sudo_request_in("sudo apt-get update", "", &env, &[bin.path().to_path_buf()])
        .expect("válida");
    let slot = SudoSlot::new(Approvals::new());
    let id = ApprovalId::new(1).expect("1");
    let guard = slot
        .launch(id, shown, || {
            Command::new("sh").args(["-c", "exit 0"]).spawn()
        })
        .expect("lanzar la ventana");
    let pid = slot.pid_of(id).expect("pid de la ventana");
    assert!(
        reaper::is_own(pid),
        "launch debe registrar el pid (spawn_own)"
    );
    // Espera síncrona, sin ceder el hilo: con la máquina cargada pueden pasar más de los 100 ms de la
    // vigilancia, y si ya corriese, recogería la ventana ella (legítimamente) antes del `sweep`.
    assert!(wait_until(|| stat_state(pid) == Some('Z')), "no llegó a Z");
    reaper::sweep().expect("leer /proc");
    assert_eq!(
        stat_state(pid),
        Some('Z'),
        "sweep recogió la ventana sudo y le quitó su código a la ranura"
    );
    drop(guard);
    assert!(
        wait_until_async(|| !exists(pid)).await,
        "al soltar la guarda la ventana debe desaparecer"
    );
}

// 8
#[test]
fn a_loose_dayana_ui_descended_from_the_daemon_does_not_approve() {
    let _s = start();
    let dir = TempDir::new().expect("tmp");
    let base = fs::canonicalize(dir.path()).expect("canónica");
    // `classify` exige que el ejecutable se llame `dayana-ui` y esté junto al del demonio: una copia
    // de `sleep` con ese nombre hace de `dayana-ui` suelto.
    fs::copy("/usr/bin/sleep", base.join("dayana-ui")).expect("copiar sleep");
    let prog = base.join("dayana-ui");
    let orphan = Orphan::spawn(&base, prog.to_str().expect("utf8"));
    assert!(
        wait_until(|| ppid(orphan.pid) == Some(me())),
        "el nieto debe descender de nosotros (PPid = {:?})",
        ppid(orphan.pid)
    );
    let ctx = |pid| DaemonContext {
        pid,
        exe: base.join("dayana"),
        sudo: SudoSlot::new(Approvals::new()),
    };
    // Control: si el demonio fuese otro y su padre el dueño de la Isla, sería `Window`.
    assert_eq!(
        classify_pid(orphan.pid, &ctx(u32::MAX), Some(me())),
        Some(CallerClass::Window),
        "la prueba no es válida: el control debía dar Window"
    );
    assert_eq!(
        classify_pid(orphan.pid, &ctx(me()), Some(me())),
        None,
        "un dayana-ui descendiente del demonio no puede aprobar"
    );
}

// 10 (GREEN): el camino del demonio. Con el vigilante en marcha, un huérfano adoptado que muere se
// recoge por su SIGCHLD, sin llamar a `sweep()` a mano.
#[tokio::test]
async fn the_sigchld_watcher_reaps_a_killed_adopted_orphan_without_a_manual_sweep() {
    let _s = start();
    let dir = TempDir::new().expect("tmp");
    let watcher = tokio::spawn(reaper::watch().expect("instalar el vigilante de SIGCHLD"));
    let orphan = Orphan::spawn(dir.path(), "sleep");
    assert!(
        wait_until_async(|| ppid(orphan.pid) == Some(me())).await,
        "el nieto debe ser hijo nuestro antes de matarlo (PPid = {:?})",
        ppid(orphan.pid)
    );
    // Se deja correr el barrido inicial antes de matarlo, para que lo que lo recoja sea su SIGCHLD;
    // y sigue vivo: el vigilante no recoge a quien no ha muerto.
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(exists(orphan.pid) && stat_state(orphan.pid) != Some('Z'));
    orphan.kill();
    let gone = wait_until_async(|| !exists(orphan.pid)).await;
    watcher.abort();
    assert!(
        gone,
        "/proc/{} sigue existiendo (estado {:?}): el vigilante no lo recogió",
        orphan.pid,
        stat_state(orphan.pid)
    );
}

// 11 (G2, ronda 1): un pánico con el candado del registro tomado lo envenena, pero no inutiliza al
// demonio: se recupera y todo sigue funcionando.
#[test]
fn a_panic_while_spawning_poisons_the_registry_but_does_not_disable_it() {
    let _s = start();
    let panicked = std::panic::catch_unwind(|| {
        spawn_own::<std::process::Child>(
            || panic!("pánico a propósito dentro de spawn_own"),
            |c| Some(c.id()),
        )
    });
    assert!(panicked.is_err(), "el pánico debía salir de spawn_own");
    let (mut child, own) = spawn_own(|| Command::new("true").spawn(), |c| Some(c.id()))
        .expect("spawn_own debe lanzar tras el envenenamiento");
    let pid = own.pid();
    assert!(
        reaper::is_own(pid),
        "el hijo lanzado tras el pánico debe quedar apuntado"
    );
    assert!(reaper::sweep().is_ok(), "sweep debe seguir barriendo");
    child.wait().expect("recoger el hijo");
    drop(own);
    assert!(
        !reaper::is_own(pid),
        "al soltar Own el pid sale del registro"
    );
}

// F3-U00 (ADR-22, R-35): ningún hijo hereda descriptores del demonio.

/// Un archivo propio, colocado en un número alto (>= 50) y SIN `FD_CLOEXEC`: justo lo que un
/// `spawn_own` sin barrido dejaría pasar al hijo. Lleva `contenido` para leerlo desde el padre.
fn inheritable_fd(dir: &Path, contenido: &str) -> (fs::File, i32) {
    let mut file = fs::File::create_new(dir.join("heredable")).expect("crear archivo");
    file.write_all(contenido.as_bytes()).expect("escribir");
    // `fcntl_dupfd_cloexec` coloca el duplicado en el primer número libre >= 50.
    let high: OwnedFd = rustix::io::fcntl_dupfd_cloexec(&file, 50).expect("dup >= 50");
    rustix::io::fcntl_setfd(&high, rustix::io::FdFlags::empty()).expect("quitar CLOEXEC");
    let n = high.as_raw_fd();
    assert!(n >= 50, "el descriptor debía ser alto, es {n}");
    (fs::File::from(high), n)
}

/// Los números de descriptor que ve un hijo lanzado con `spawn_own` (`ls` lista su propia tabla).
fn child_fds() -> Vec<i32> {
    let (child, _own) = spawn_own(
        || {
            Command::new("sh")
                .args(["-c", "ls /proc/self/fd"])
                .stdout(Stdio::piped())
                .spawn()
        },
        |c| Some(c.id()),
    )
    .expect("lanzar sh");
    let out = child.wait_with_output().expect("salida del hijo");
    String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .filter_map(|t| t.parse().ok())
        .collect()
}

// 12: el descriptor sin CLOEXEC no llega al hijo.
#[test]
fn spawn_own_does_not_leak_a_non_cloexec_fd_to_the_child() {
    let _s = start();
    let dir = TempDir::new().expect("tmp");
    let (_keep, n) = inheritable_fd(dir.path(), "secreto");
    let fds = child_fds();
    assert!(
        !fds.contains(&n),
        "el hijo heredó el descriptor {n}; vio {fds:?}"
    );
    // Control: la lista es fiable (stdio sí está).
    assert!(
        fds.contains(&0) && fds.contains(&1) && fds.contains(&2),
        "{fds:?}"
    );
}

// 13: el barrido marca, no cierra.
#[test]
fn the_sweep_marks_but_does_not_close_the_parent_fd() {
    let _s = start();
    let dir = TempDir::new().expect("tmp");
    let (mut keep, n) = inheritable_fd(dir.path(), "secreto");
    child_fds();
    assert!(
        Path::new(&format!("/proc/self/fd/{n}")).exists(),
        "el descriptor {n} se cerró en el padre"
    );
    // Y quedó marcado: mata también «marcar con `empty()`».
    assert!(
        rustix::io::fcntl_getfd(&keep)
            .expect("leer los indicadores")
            .contains(rustix::io::FdFlags::CLOEXEC),
        "el descriptor {n} sigue sin CLOEXEC en el padre"
    );
    keep.seek(SeekFrom::Start(0)).expect("rebobinar");
    let mut got = String::new();
    keep.read_to_string(&mut got).expect("leer en el padre");
    assert_eq!(got, "secreto");
}

// 14: el stdio del hijo sigue siendo el suyo.
#[test]
fn the_child_stdio_still_works_after_the_sweep() {
    let _s = start();
    let (child, _own) = spawn_own(
        || {
            Command::new("echo")
                .arg("hola")
                .stdout(Stdio::piped())
                .spawn()
        },
        |c| Some(c.id()),
    )
    .expect("lanzar echo");
    let out = child.wait_with_output().expect("salida");
    assert_eq!(out.stdout, b"hola\n");

    let (mut cat, _own) = spawn_own(
        || {
            Command::new("cat")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
        },
        |c| Some(c.id()),
    )
    .expect("lanzar cat");
    cat.stdin
        .take()
        .expect("stdin")
        .write_all(b"ida y vuelta")
        .expect("escribir");
    let out = cat.wait_with_output().expect("salida de cat");
    assert_eq!(out.stdout, b"ida y vuelta");
}

// 15: el camino de producción (RealRunner) tampoco filtra el descriptor.
#[tokio::test]
async fn the_real_runner_does_not_leak_a_non_cloexec_fd() {
    let _s = start();
    let dir = TempDir::new().expect("tmp");
    let (_keep, n) = inheritable_fd(dir.path(), "secreto");
    let out = RealRunner
        .run(
            sh_spec("ls /proc/self/fd", &[], CmdMode::Capture),
            &CancellationToken::new(),
        )
        .await;
    assert_eq!(out.exit_code, Some(0), "{:?}", out.launch_error);
    let text = String::from_utf8_lossy(&out.stdout);
    let fds: Vec<i32> = text
        .split_whitespace()
        .filter_map(|t| t.parse().ok())
        .collect();
    assert!(fds.contains(&1), "la lista no es fiable: {text:?}");
    assert!(
        !fds.contains(&n),
        "el comando heredó el descriptor {n}: {text:?}"
    );
}
