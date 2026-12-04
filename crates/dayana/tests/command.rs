#![cfg(target_os = "linux")]
#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje
//! F2-U06b: `run_command` por el ejecutor. Sin red. Con `FakeRunner` se mira qué argv, entorno y plazo
//! se piden; con `RealRunner` solo se lanzan programas inocuos de lectura, dentro de un `TempDir`.

mod common;
use common::policy_env::env_at;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use common::approve;
use common::fake_runner::FakeRunner;
use dayana::exec::{CmdEnv, CmdMode, CmdOutput, Executor, RealRunner, Stage};
use dayana::policy::approval::{ApprovedBy, Decision};
use dayana::policy::blacklist::{SYSTEM_PATH, find_program};
use dayana::policy::risk::{PolicyEnv, Reason, Risk};
use dayana::policy::{Authorized, authorize};
use dayana::tools::command::render;
use dayana::tools::{Action, CommandLine};
use dayana_common::db::Outcome;
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;

const DIRECT_TIMEOUT: Duration = Duration::from_secs(30);
const APPROVED_TIMEOUT: Duration = Duration::from_secs(15 * 60);

fn env(home: &Path) -> PolicyEnv {
    env_at(home, 1)
}

fn cmd(c: &str) -> Action {
    Action::Command(CommandLine {
        command: c.into(),
        why: "prueba".into(),
    })
}

/// Aprobada de verdad (`common::approve`, TD A1).
fn approved(by: ApprovedBy) -> Option<Decision> {
    approve::approved(by)
}

fn auth(home: &Path, c: &str, d: Option<Decision>) -> Authorized {
    authorize(cmd(c), &env(home), d).expect("la política debía autorizarlo")
}

fn fake_exec(outs: Vec<CmdOutput>) -> (Executor<FakeRunner>, FakeRunner) {
    let fake = FakeRunner::new(outs);
    (Executor::new(fake.clone()), fake)
}

fn real_exec() -> Executor<RealRunner> {
    Executor::new(RealRunner)
}

/// Primera ruta de `find_program` para `name`, como la usará el ejecutor.
fn path_of(home: &Path, name: &str) -> String {
    let dirs: Vec<PathBuf> = SYSTEM_PATH.iter().map(PathBuf::from).collect();
    let found = find_program(name, &env(home), &dirs).expect("buscar el programa");
    found
        .first()
        .unwrap_or_else(|| panic!("{name} no está en SYSTEM_PATH"))
        .to_string_lossy()
        .into_owned()
}

/// Lo único que debe llegar a un hijo de `run_command` (sin `PWD`, `SHLVL` ni `_`, que añade bash).
fn clean_env(home: &Path) -> Vec<(String, String)> {
    let mut v = vec![
        ("HOME".to_owned(), home.to_string_lossy().into_owned()),
        ("PATH".to_owned(), SYSTEM_PATH.join(":")),
        ("TERM".to_owned(), "dumb".to_owned()),
    ];
    if let Ok(lang) = std::env::var("LANG") {
        v.push(("LANG".to_owned(), lang));
    }
    v.sort();
    v
}

/// Valor de `SSH_AUTH_SOCK` que ponen las pruebas de este binario (todas el mismo, sin carreras).
const SOCK: &str = "/x";

// `unsafe_code` está prohibido en el workspace (ADR-22); `set_var` es `unsafe` desde la edición
// 2024 y estas pruebas necesitan poner el entorno del proceso.
#[allow(unsafe_code)]
fn set_sock() {
    // SAFETY: `set_var` es `unsafe` porque otro hilo podría leer el entorno a la vez con el `getenv`
    // de libc. En este binario las demás pruebas solo lo leen a través de `std` (`env::var`,
    // `Command::spawn`), que toma el mismo candado que `set_var`; y las que ponen esta variable
    // usan todas el mismo valor.
    unsafe { std::env::set_var("SSH_AUTH_SOCK", SOCK) };
}

fn sorted(env: &CmdEnv) -> Vec<(String, String)> {
    let CmdEnv::Clean(v) = env;
    let mut v = v.clone();
    v.sort();
    v
}

fn stage(argv: &[&str], arg0: &str) -> Stage {
    Stage {
        argv: argv.iter().map(|s| s.to_string()).collect(),
        arg0: Some(arg0.to_owned()),
    }
}

// ---- Allow: directo, sin shell ----

#[tokio::test]
async fn allow_runs_the_resolved_program_directly_without_a_shell() {
    let home = TempDir::new().unwrap();
    let (ex, fake) = fake_exec(vec![FakeRunner::ok("listado\n")]);
    let out = ex
        .run(auth(home.path(), "ls -la", None), &CancellationToken::new())
        .await;
    assert_eq!(out.outcome, Outcome::Ok);
    assert!(out.content.contains("listado"), "{}", out.content);
    let calls = fake.calls();
    assert_eq!(calls.len(), 1);
    let spec = &calls[0];
    assert_eq!(spec.argv, vec![path_of(home.path(), "ls"), "-la".into()]);
    assert_eq!(spec.arg0.as_deref(), Some("ls"));
    assert!(spec.pipe.is_empty());
    assert_eq!(spec.timeout, DIRECT_TIMEOUT);
    assert_eq!(spec.mode, CmdMode::Capture);
    assert_eq!(sorted(&spec.env), clean_env(home.path()));
}

#[tokio::test]
async fn allow_stays_direct_even_if_the_user_also_approved_it() {
    let home = TempDir::new().unwrap();
    let (ex, fake) = fake_exec(vec![FakeRunner::ok("")]);
    let a = auth(home.path(), "ls", approved(ApprovedBy::Window));
    assert_eq!(a.risk(), Risk::Allow);
    ex.run(a, &CancellationToken::new()).await;
    let calls = fake.calls();
    assert_eq!(calls[0].argv, vec![path_of(home.path(), "ls")]);
    assert_eq!(calls[0].timeout, DIRECT_TIMEOUT);
}

#[tokio::test]
async fn allow_pipeline_is_one_spec_with_the_stages_chained() {
    let home = TempDir::new().unwrap();
    let (ex, fake) = fake_exec(vec![FakeRunner::ok("2\n")]);
    ex.run(
        auth(home.path(), "printf 'a\\nb\\n' | wc -l", None),
        &CancellationToken::new(),
    )
    .await;
    let calls = fake.calls();
    assert_eq!(
        calls.len(),
        1,
        "una sola llamada: un solo grupo de procesos"
    );
    assert_eq!(
        calls[0].argv,
        vec![path_of(home.path(), "printf"), "a\\nb\\n".into()]
    );
    assert_eq!(calls[0].arg0.as_deref(), Some("printf"));
    let wc = path_of(home.path(), "wc");
    assert_eq!(calls[0].pipe, vec![stage(&[&wc, "-l"], "wc")]);
}

#[tokio::test]
async fn allow_real_pipeline_gives_the_output_of_the_last_stage() {
    let home = TempDir::new().unwrap();
    let out = real_exec()
        .run(
            auth(home.path(), "printf 'a\\nb\\n' | wc -l", None),
            &CancellationToken::new(),
        )
        .await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(out.exit_code, Some(0));
    assert_eq!(out.content.trim(), "2");
}

#[tokio::test]
async fn allow_has_no_shell_so_star_and_tilde_are_not_expanded_by_one() {
    let home = TempDir::new().unwrap();
    fs::write(home.path().join("a"), "").unwrap();
    fs::write(home.path().join("b"), "").unwrap();
    let echo = path_of(home.path(), "echo");
    let (ex, fake) = fake_exec(vec![FakeRunner::ok(""); 3]);
    // `a*` y no `*`: un `*` suelto en `home` alcanza `~/.ssh` y pide confirmación (#74).
    for c in ["echo a*", "echo ~/x", "echo ~"] {
        ex.run(auth(home.path(), c, None), &CancellationToken::new())
            .await;
    }
    let argvs = fake.argvs();
    // El `*` llega literal; `~/x` y `~` se expanden a `home`, como al clasificar.
    assert_eq!(argvs[0], vec![echo.clone(), "a*".to_owned()]);
    let tilde = home.path().join("x").to_string_lossy().into_owned();
    assert_eq!(argvs[1], vec![echo.clone(), tilde]);
    let alone = home.path().to_string_lossy().into_owned();
    assert_eq!(argvs[2], vec![echo, alone]);
}

#[tokio::test]
async fn allow_expands_tilde_in_the_second_stage_too() {
    let home = TempDir::new().unwrap();
    let (ex, fake) = fake_exec(vec![FakeRunner::ok("")]);
    ex.run(
        auth(home.path(), "echo a | echo ~ ~/x", None),
        &CancellationToken::new(),
    )
    .await;
    let calls = fake.calls();
    let echo = path_of(home.path(), "echo");
    let (alone, x) = (home.path(), home.path().join("x"));
    let want = stage(
        &[&echo, &alone.to_string_lossy(), &x.to_string_lossy()],
        "echo",
    );
    assert_eq!(calls[0].pipe, vec![want]);
}

#[tokio::test]
async fn real_run_uses_the_authorized_home_as_cwd_and_dev_null_as_stdin() {
    let home = TempDir::new().unwrap();
    let ex = real_exec();
    let pwd = ex
        .run(auth(home.path(), "pwd", None), &CancellationToken::new())
        .await;
    let real = fs::canonicalize(home.path()).unwrap();
    assert_eq!(pwd.content.trim(), real.to_string_lossy());
    // Se mira el descriptor 0 del hijo, no si acaba pronto (PT M6). `/proc/self` es una ruta
    // protegida: va aprobado, por `bash -c`, que pasa su stdin al hijo. El camino directo lo prueba
    // `tests/exec.rs` (`stdin_is_dev_null_also_for_the_first_stage_of_a_pipe`).
    let fd0 = ex
        .run(
            auth(
                home.path(),
                "readlink /proc/self/fd/0",
                approved(ApprovedBy::Window),
            ),
            &CancellationToken::new(),
        )
        .await;
    assert_eq!(fd0.outcome, Outcome::Ok, "{}", fd0.content);
    assert_eq!(fd0.content, "/dev/null\n");
}

#[tokio::test]
async fn the_spec_takes_the_workdir_from_the_authorization() {
    // TD A1 y SEC M1: la carpeta de trabajo es la `home` con que se clasificó.
    let home = TempDir::new().unwrap();
    let (ex, fake) = fake_exec(vec![FakeRunner::ok(""); 2]);
    ex.run(auth(home.path(), "ls", None), &CancellationToken::new())
        .await;
    ex.run(
        auth(home.path(), "cp a b", approved(ApprovedBy::Window)),
        &CancellationToken::new(),
    )
    .await;
    for spec in fake.calls() {
        assert_eq!(spec.workdir, home.path());
    }
}

#[tokio::test]
async fn a_tainted_authorization_is_checked_again_with_its_own_env() {
    // TD A1: con texto ajeno, una URL da `External`; la segunda clasificación usa ese mismo entorno.
    let home = TempDir::new().unwrap();
    let tainted = PolicyEnv {
        tainted: true,
        ..env(home.path())
    };
    let a = authorize(
        cmd("echo https://example.com"),
        &tainted,
        approved(ApprovedBy::Window),
    )
    .expect("aprobado");
    assert_eq!(a.risk(), Risk::Confirm(Reason::External));
    let (ex, fake) = fake_exec(vec![FakeRunner::ok("")]);
    let out = ex.run(a, &CancellationToken::new()).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(fake.calls().len(), 1);
}

// ---- Aprobado: bash -f +B -c <texto crudo> ----

#[tokio::test]
async fn approved_runs_bash_with_the_raw_text_and_15_minutes() {
    let home = TempDir::new().unwrap();
    let (ex, fake) = fake_exec(vec![FakeRunner::ok("")]);
    let a = auth(home.path(), "cp a b", approved(ApprovedBy::Window));
    assert_eq!(a.risk(), Risk::Confirm(Reason::WriteFile));
    ex.run(a, &CancellationToken::new()).await;
    let calls = fake.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(
        calls[0].argv,
        ["/usr/bin/bash", "-f", "+B", "-c", "cp a b"].map(String::from)
    );
    assert!(calls[0].pipe.is_empty());
    assert_eq!(calls[0].timeout, APPROVED_TIMEOUT);
    assert_eq!(calls[0].mode, CmdMode::Approved);
    assert_eq!(sorted(&calls[0].env), clean_env(home.path()));
}

#[tokio::test]
async fn approved_real_bash_does_not_expand_globs_or_braces() {
    let home = TempDir::new().unwrap();
    fs::write(home.path().join("a"), "").unwrap();
    fs::write(home.path().join("b"), "").unwrap();
    // El `;` no se analiza: pide aprobación y va por `bash -c`.
    let a = auth(
        home.path(),
        "echo *; echo {a,b}",
        approved(ApprovedBy::Window),
    );
    assert!(matches!(a.risk(), Risk::Confirm(_)), "{:?}", a.risk());
    let out = real_exec().run(a, &CancellationToken::new()).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(out.content.trim(), "*\n{a,b}");
}

#[tokio::test]
async fn approved_sudo_without_what_its_window_showed_is_not_executed() {
    let home = TempDir::new().unwrap();
    let (ex, fake) = fake_exec(vec![FakeRunner::ok("no debe usarse")]);
    let a = auth(
        home.path(),
        "sudo apt-get install -y x",
        approved(ApprovedBy::SudoWindow),
    );
    assert_eq!(a.risk(), Risk::Confirm(Reason::Sudo));
    let out = ex.run(a, &CancellationToken::new()).await;
    assert_eq!(out.outcome, Outcome::NotExecuted);
    assert!(out.content.contains("sudo"), "{}", out.content);
    assert!(
        fake.calls().is_empty(),
        "sin la copia de lo que mostró la ventana no se lanza nada"
    );
}

// ---- Clasificar otra vez justo antes de ejecutar ----

#[tokio::test]
async fn risk_is_checked_again_and_a_change_means_nothing_runs() {
    let home = TempDir::new().unwrap();
    // Una búsqueda recursiva en una carpeta vacía es `Allow`.
    fs::create_dir(home.path().join("sub")).unwrap();
    let a = auth(home.path(), "grep -r x sub", None);
    assert_eq!(a.risk(), Risk::Allow);
    // Entre autorizar y ejecutar aparece un `.env` en esa carpeta.
    fs::write(home.path().join("sub/.env"), "SECRETO=1").unwrap();
    let (ex, fake) = fake_exec(vec![FakeRunner::ok("SECRETO=1")]);
    let out = ex.run(a, &CancellationToken::new()).await;
    assert_eq!(out.outcome, Outcome::Error);
    assert!(!out.content.contains("SECRETO"), "{}", out.content);
    assert!(fake.calls().is_empty(), "el riesgo cambió: no se ejecuta");
}

// ---- Entorno ----

#[tokio::test]
async fn approved_real_run_gets_only_the_clean_environment() {
    // `unsafe_code` está prohibido en el workspace (ADR-22): solo este bloque pone el entorno.
    // SAFETY: `set_var` es `unsafe` porque otro hilo podría leer el entorno a la vez con el `getenv`
    // de libc. En este binario las demás pruebas solo lo leen a través de `std`, que toma el mismo
    // candado que `set_var`; los nombres son de esta prueba, y `SSH_AUTH_SOCK` lleva el mismo valor
    // que pone `set_sock`.
    #[allow(unsafe_code)]
    unsafe {
        std::env::set_var("DBUS_SESSION_BUS_ADDRESS", "unix:path=/x");
        std::env::set_var("SSH_AUTH_SOCK", SOCK);
        std::env::set_var("WAYLAND_DISPLAY", "wayland-x");
        std::env::set_var("U06B_ANY_VARIABLE", "x");
    }
    let home = TempDir::new().unwrap();
    // `env` vuelca el entorno y por eso pide aprobación (va por `bash -c`).
    let out = real_exec()
        .run(
            auth(home.path(), "env", approved(ApprovedBy::Window)),
            &CancellationToken::new(),
        )
        .await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    let mut got: Vec<(String, String)> = out
        .content
        .lines()
        .filter_map(|l| l.split_once('='))
        // Las pone el propio bash.
        .filter(|(k, _)| !["PWD", "SHLVL", "_"].contains(k))
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
    got.sort();
    assert_eq!(got, clean_env(home.path()));
}

// CC-09.10: el agente SSH, solo para un `git` aprobado que el clasificador reconoce (no `ssh`).

async fn env_for(c: &str, d: Option<Decision>) -> (Risk, Vec<(String, String)>) {
    set_sock();
    let home = TempDir::new().expect("TempDir");
    let (ex, fake) = fake_exec(vec![FakeRunner::ok("")]);
    let a = auth(home.path(), c, d);
    let risk = a.risk();
    ex.run(a, &CancellationToken::new()).await;
    let calls = fake.calls();
    assert_eq!(calls.len(), 1, "{c} debía ejecutarse");
    (risk, sorted(&calls[0].env))
}

fn has_sock(env: &[(String, String)]) -> bool {
    env.iter().any(|(k, v)| k == "SSH_AUTH_SOCK" && v == SOCK)
}

#[tokio::test]
async fn approved_git_push_gets_the_ssh_agent() {
    let (risk, env) = env_for("git push", approved(ApprovedBy::Window)).await;
    assert!(matches!(risk, Risk::Confirm(_)), "{risk:?}");
    assert!(has_sock(&env), "{env:?}");
    // Y nada más que eso sobre el entorno mínimo.
    let rest: Vec<_> = env
        .into_iter()
        .filter(|(k, _)| k != "SSH_AUTH_SOCK")
        .collect();
    assert_eq!(rest.len(), clean_env(Path::new("/")).len());
}

#[tokio::test]
async fn approved_commands_that_are_not_only_git_do_not_get_it() {
    for c in [
        "make",
        "git push; make",
        "git push | tee x",
        "ssh host",
        "git push | ssh host",
    ] {
        let (risk, env) = env_for(c, approved(ApprovedBy::Window)).await;
        assert!(matches!(risk, Risk::Confirm(_)), "{c}: {risk:?}");
        assert!(!has_sock(&env), "{c}: {env:?}");
    }
}

#[tokio::test]
async fn approved_git_that_can_run_other_programs_does_not_get_it() {
    // Con `-c`, `--exec-path`, un alias o `ext::`, git puede ejecutar cualquier cosa con el agente.
    for c in [
        "git -c core.sshCommand=x push",
        "git --exec-path=/x push",
        "git foo",
        "git clone ext::sh",
    ] {
        let (risk, env) = env_for(c, approved(ApprovedBy::Window)).await;
        assert_eq!(risk, Risk::Confirm(Reason::UnverifiedCommand), "{c}");
        assert!(!has_sock(&env), "{c}: {env:?}");
    }
}

#[tokio::test]
async fn approved_git_whose_unverified_part_is_hidden_by_a_worse_risk_does_not_get_it() {
    // El peor riesgo tapa el `UnverifiedCommand` de `-c`: se mira tramo a tramo.
    for (c, worst) in [
        ("git push | git -c core.sshCommand=x push", Reason::GitForge),
        (
            "git -c core.sshCommand=x push ~/.ssh/x",
            Reason::ProtectedPath,
        ),
    ] {
        let (risk, env) = env_for(c, approved(ApprovedBy::Window)).await;
        assert_eq!(risk, Risk::Confirm(worst), "{c}");
        assert!(!has_sock(&env), "{c}: {env:?}");
    }
}

#[tokio::test]
async fn an_allowed_git_command_does_not_get_it() {
    for d in [None, approved(ApprovedBy::Window)] {
        let (risk, env) = env_for("git status", d).await;
        assert_eq!(risk, Risk::Allow);
        assert!(!has_sock(&env), "{env:?}");
    }
}

// ---- Salida para el modelo ----

fn finished(stdout: &str, exit: i32) -> CmdOutput {
    CmdOutput {
        exit_code: Some(exit),
        ..FakeRunner::ok(stdout)
    }
}

#[test]
fn render_success_keeps_stdout_and_the_exit_code() {
    let out = render(&finished("hola\n", 0));
    assert_eq!(out.outcome, Outcome::Ok);
    assert_eq!(out.exit_code, Some(0));
    assert!(out.content.contains("hola"), "{}", out.content);
    assert!(!out.content.contains("omitidos"));
}

#[test]
fn render_says_how_many_bytes_were_dropped() {
    let mut o = finished("x", 0);
    o.discarded_bytes = 5000;
    assert!(render(&o).content.contains("[… 5000 bytes omitidos]"));
}

#[test]
fn render_nonzero_exit_is_an_error_that_shows_code_and_stderr() {
    let mut o = finished("", 3);
    o.stderr = b"boom\n".to_vec();
    let out = render(&o);
    assert_eq!(out.outcome, Outcome::Error);
    assert_eq!(out.exit_code, Some(3));
    assert!(out.content.contains("boom"), "{}", out.content);
    assert!(out.content.contains('3'), "{}", out.content);
}

#[test]
fn render_launch_error_is_an_error_with_the_short_cause() {
    // El ejecutor ya la da breve y sin rutas (SF M3): llega tal cual al modelo.
    let mut o = finished("", 0);
    o.exit_code = None;
    o.launch_error = Some("no se pudo lanzar `x`: sin permiso".to_owned());
    let out = render(&o);
    assert_eq!(out.outcome, Outcome::Error);
    assert_eq!(out.exit_code, None);
    assert_eq!(out.content, "no se pudo lanzar `x`: sin permiso");
}

#[test]
fn render_gives_the_exact_text_in_order() {
    // PT M4: stdout, `[stderr]`, los bytes omitidos y cómo acabó, cada cosa en su línea.
    let mut o = finished("salida", 2);
    o.stderr = b"aviso".to_vec();
    o.discarded_bytes = 1;
    let out = render(&o);
    assert_eq!(
        out.content,
        "salida\n[stderr]\naviso\n[… 1 bytes omitidos]\n[código de salida 2]\n"
    );
    assert_eq!(out.outcome, Outcome::Error);
}

#[test]
fn render_signal_is_an_error_naming_the_signal() {
    let mut o = finished("", 0);
    o.exit_code = None;
    o.signal = Some(9);
    let out = render(&o);
    assert_eq!(out.outcome, Outcome::Error);
    assert_eq!(out.exit_code, None);
    assert_eq!(out.content, "[terminó por la señal 9]\n");
}

#[test]
fn render_without_exit_code_or_signal_is_an_error() {
    let mut o = finished("", 0);
    o.exit_code = None;
    let out = render(&o);
    assert_eq!(out.outcome, Outcome::Error);
    assert_eq!(out.content, "[terminó sin código de salida]\n");
}

#[test]
fn render_follows_the_precedence_of_cmd_output() {
    // launch_error > cancelled > timed_out: lo primero que diga algo.
    let mut o = finished("", 0);
    o.exit_code = None;
    o.timed_out = true;
    assert_eq!(render(&o).outcome, Outcome::Error);
    assert!(render(&o).content.contains("tiempo"));
    o.cancelled = true;
    assert_eq!(render(&o).outcome, Outcome::Cancelled);
    o.launch_error = Some("x".into());
    assert_eq!(render(&o).outcome, Outcome::Error);
}

#[tokio::test]
async fn executor_turns_a_launch_error_into_an_error_outcome() {
    let home = TempDir::new().unwrap();
    let mut failed = finished("", 0);
    failed.exit_code = None;
    failed.launch_error = Some("no se pudo lanzar `ls`: no encontrado".into());
    let (ex, _fake) = fake_exec(vec![failed]);
    let out = ex
        .run(auth(home.path(), "ls", None), &CancellationToken::new())
        .await;
    assert_eq!(out.outcome, Outcome::Error);
    assert_eq!(out.content, "no se pudo lanzar `ls`: no encontrado");
}

#[test]
fn render_left_running_is_an_error_that_says_it_goes_on_and_not_that_it_stopped() {
    // M2: con `left_running` manda sobre `cancelled` y `timed_out`.
    for (cancelled, timed_out) in [(true, false), (false, true), (false, false)] {
        let o = CmdOutput {
            exit_code: None,
            cancelled,
            timed_out,
            left_running: true,
            ..finished("", 0)
        };
        let out = render(&o);
        assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
        assert_eq!(
            out.content,
            "[no se pudo parar el comando: sigue en segundo plano]\n"
        );
        assert!(dayana::tools::command::left_running(&out));
    }
}

// ---- MB-02b (ADR-43b): la configuración de Dayana va en solo lectura (Landlock) ----

/// Autoriza con un entorno ya armado (la `config_dir` puede estar fuera de `~/.config`).
fn auth_env(env: &PolicyEnv, c: &str, d: Option<Decision>) -> Authorized {
    authorize(cmd(c), env, d).expect("la política debía autorizarlo")
}

#[tokio::test]
async fn both_run_command_arms_carry_the_config_as_read_only_without_duplicates() {
    let home = TempDir::new().unwrap();
    let (ex, fake) = fake_exec(vec![FakeRunner::ok(""); 2]);
    // `ls` es Allow (directo) y `cp a b` pide aprobación (`bash -c`).
    ex.run(auth(home.path(), "ls", None), &CancellationToken::new())
        .await;
    ex.run(
        auth(home.path(), "cp a b", approved(ApprovedBy::Window)),
        &CancellationToken::new(),
    )
    .await;
    let calls = fake.calls();
    assert_eq!(calls.len(), 2);
    for spec in calls {
        // Vacío sería «sin barrera» (ADR-43b): ningún brazo de `run_command` puede llevarlo así.
        assert!(!spec.read_only.is_empty());
        // `config_dir` y `home/.config/dayana` coinciden: una sola ruta.
        assert_eq!(spec.read_only, vec![home.path().join(".config/dayana")]);
    }
}

/// Lo que devuelve el doble para un comando que falla con `stderr`.
fn failed_with(stderr: &str) -> CmdOutput {
    CmdOutput {
        stderr: stderr.as_bytes().to_vec(),
        exit_code: Some(1),
        ..FakeRunner::ok("")
    }
}

#[tokio::test]
async fn a_permission_denied_under_the_barrier_explains_the_limit_to_the_model() {
    let home = TempDir::new().unwrap();
    let note = dayana::tools::command::BARRIER_NOTE;
    for stderr in [
        "touch: cannot touch '/home/x/nuevo': Permission denied\n",
        "touch: no se puede efectuar `touch' sobre '/home/x/nuevo': Permiso denegado\n",
    ] {
        let (ex, _) = fake_exec(vec![failed_with(stderr)]);
        let out = ex
            .run(
                auth(home.path(), "touch nuevo", approved(ApprovedBy::Window)),
                &CancellationToken::new(),
            )
            .await;
        assert_eq!(out.outcome, Outcome::Error);
        assert!(out.content.contains(note), "{}", out.content);
    }
    // Otro error, o el mismo texto con éxito: sin nota.
    for other in [
        failed_with("cp: no existe el archivo\n"),
        CmdOutput {
            stderr: b"Permission denied (publickey)\n".to_vec(),
            ..FakeRunner::ok("")
        },
    ] {
        let (ex, _) = fake_exec(vec![other]);
        let out = ex
            .run(
                auth(home.path(), "cp a b", approved(ApprovedBy::Window)),
                &CancellationToken::new(),
            )
            .await;
        assert!(!out.content.contains(note), "{}", out.content);
    }
}

#[tokio::test]
async fn with_xdg_config_home_both_paths_are_read_only_config_dir_first() {
    let home = TempDir::new().unwrap();
    let xdg = home.path().join("xdg/dayana");
    let env = PolicyEnv {
        config_dir: xdg.clone(),
        ..env(home.path())
    };
    let (ex, fake) = fake_exec(vec![FakeRunner::ok(""); 2]);
    ex.run(auth_env(&env, "ls", None), &CancellationToken::new())
        .await;
    ex.run(
        auth_env(&env, "cp a b", approved(ApprovedBy::Window)),
        &CancellationToken::new(),
    )
    .await;
    let want = vec![xdg, home.path().join(".config/dayana")];
    let calls = fake.calls();
    assert_eq!(calls.len(), 2);
    for spec in calls {
        assert_eq!(spec.read_only, want);
    }
}
