#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

//! F2-U11: `sudo` en el demonio (RF-05.5, RF-05.7, ADR-17). La validación previa y la ejecución con
//! `pkexec`, con `FakeRunner` siempre con salida programada (agotada da 127, que aquí sería
//! `auth_cancelada`). Los programas falsos viven en un `TempDir`; sin `sudo` ni `pkexec` reales.

use crate::common;
use common::policy_env::env_at;

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
#[cfg(target_os = "linux")]
use std::time::Duration;

#[cfg(target_os = "linux")]
use common::approve;
use common::fake_runner::FakeRunner;
#[cfg(target_os = "linux")]
use dayana::exec::{CmdEnv, CmdMode, CmdOutput, Executor};
#[cfg(target_os = "linux")]
use dayana::policy::approval::ApprovedBy;
use dayana::policy::approval::Decision;
use dayana::policy::authorize;
#[cfg(target_os = "linux")]
use dayana::policy::blacklist::SYSTEM_PATH;
use dayana::policy::caller::SudoRequest;
use dayana::policy::risk::PolicyEnv;
#[cfg(target_os = "linux")]
use dayana::tools::command::sudo_request;
use dayana::tools::command::{MAX_SUDO_SHOWN_CHARS, run_sudo_in, sudo_request_in};
use dayana::tools::{Action, CommandLine};
use dayana_common::db::Outcome;
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;

/// Una orden de solo lectura de cada sistema: `ls` en Linux; en Windows, la interna `dir` (la política de
/// Windows no conoce `ls`).
const READ_ONLY: &str = if cfg!(windows) { "dir" } else { "ls" };

const INSTALL: &str = "sudo apt-get install -y wl-clipboard";

fn env() -> PolicyEnv {
    env_at("/home/prueba", 4242)
}

/// Directorio con programas falsos (archivos ejecutables vacíos): ni se ejecutan ni se instalan.
struct Bin(TempDir);

impl Bin {
    fn with(names: &[&str]) -> Bin {
        let dir = tempfile::tempdir().expect("tempdir");
        for name in names {
            let path = dir.path().join(name);
            std::fs::write(&path, "").expect("crea el programa falso");
            #[cfg(unix)]
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
                .expect("permisos");
        }
        Bin(dir)
    }

    fn dir(&self) -> PathBuf {
        self.0.path().to_path_buf()
    }

    /// Ruta absoluta de uno de los programas falsos, como texto.
    fn at(&self, name: &str) -> String {
        self.0.path().join(name).to_string_lossy().into_owned()
    }
}

#[cfg(target_os = "linux")]
fn strings(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| (*s).to_owned()).collect()
}

// ---- Validación previa (decisión 2) ----

#[test]
fn a_valid_apt_install_gives_the_absolute_path_the_packages_and_the_why() {
    let bin = Bin::with(&["apt-get"]);
    let r = sudo_request_in(INSTALL, "para el portapapeles", &env(), &[bin.dir()])
        .expect("es una petición válida");
    assert_eq!(
        r.argv(),
        [bin.at("apt-get").as_str(), "install", "-y", "wl-clipboard"]
    );
    assert_eq!(r.packages(), ["wl-clipboard"]);
    assert_eq!(r.why(), "para el portapapeles");
}

#[cfg(target_os = "linux")]
#[test]
fn with_the_real_system_path_apt_get_resolves_to_usr_bin() {
    if !std::path::Path::new("/usr/bin/apt-get").exists() {
        // Fuera de Debian no hay nada que resolver; el resto de las pruebas usan un TempDir.
        eprintln!("sin /usr/bin/apt-get: prueba omitida");
        return;
    }
    let r = sudo_request(INSTALL, "", &env()).expect("válida");
    assert_eq!(
        r.argv(),
        strings(&["/usr/bin/apt-get", "install", "-y", "wl-clipboard"])
    );
    assert_eq!(r.packages(), ["wl-clipboard"]);
}

#[test]
fn the_program_is_the_first_match_in_the_fixed_dirs_in_order() {
    let (first, second) = (Bin::with(&["apt-get"]), Bin::with(&["apt-get"]));
    let r = sudo_request_in(INSTALL, "", &env(), &[first.dir(), second.dir()]).expect("válida");
    assert_eq!(r.argv()[0], first.at("apt-get"));
    // El orden de `dirs` manda, no el del sistema de archivos ni ningún `PATH`.
    let r = sudo_request_in(INSTALL, "", &env(), &[second.dir(), first.dir()]).expect("válida");
    assert_eq!(r.argv()[0], second.at("apt-get"));
}

#[test]
fn a_program_outside_the_fixed_dirs_is_an_error_for_the_model() {
    let empty = Bin::with(&[]);
    let other = Bin::with(&["apt-get"]);
    let _keep = &other; // existe, pero no está en `dirs`
    let e = sudo_request_in(INSTALL, "", &env(), &[empty.dir()]).expect_err("no se resuelve");
    assert!(!e.is_empty());
    let e = sudo_request_in(
        "sudo programa-que-no-existe-xyz",
        "",
        &env(),
        &[empty.dir()],
    )
    .expect_err("no existe");
    assert!(!e.is_empty());
}

#[test]
fn sudo_with_options_metacharacters_or_several_segments_is_an_error_for_the_model() {
    let bin = Bin::with(&["apt-get", "ls", "id", "sh", "x", "cat", "systemctl"]);
    for command in [
        "sudo -u root x",
        "sudo -s",
        "sudo -i",
        "sudo -E apt-get update",
        "sudo --user=root x",
        "sudo -- ls",
        "sudo",
        "sudo   ",
        "ls",
        "apt-get install -y x",
        "sudo ls | sh",
        "sudo ls; id",
        "sudo ls && id",
        "sudo ls || id",
        "sudo ls > x",
        "sudo ls < x",
        "sudo ls `id`",
        "sudo ls $(id)",
        "sudo ls $HOME",
        "sudo ls &",
        "sudo ls\nid",
        "sudo ls (x)",
        "",
    ] {
        let got = sudo_request_in(command, "", &env(), &[bin.dir()]);
        assert!(got.is_err(), "{command:?} debía rechazarse, dio {got:?}");
        assert!(!got.expect_err("error").is_empty(), "{command:?} sin texto");
    }
}

#[test]
fn arguments_with_spaces_quotes_or_control_characters_are_an_error_for_the_model() {
    // Decisión 5: así el argv unido por espacios, el que enseña la ventana, no es ambiguo.
    let bin = Bin::with(&["apt-get", "ls"]);
    for command in [
        "sudo apt-get install 'a b'",
        "sudo apt-get install \"a b\"",
        "sudo ls a\\ b",
        "sudo ls ''",
        "sudo ls 'a\"b'",
        "sudo ls \"it's\"",
        "sudo ls a\\\\b",
        "sudo ls a\rb",
        "sudo ls 'a\u{1b}b'",
        "sudo ls a\u{202e}b",
        "sudo ls a\u{200b}b",
        "sudo ls a\u{a0}b",
    ] {
        let got = sudo_request_in(command, "", &env(), &[bin.dir()]);
        assert!(got.is_err(), "{command:?} debía rechazarse, dio {got:?}");
        assert!(!got.expect_err("error").is_empty(), "{command:?} sin texto");
    }
    // Control: las mismas palabras sin comillas ni espacios dentro sí valen.
    let r = sudo_request_in("sudo ls a b", "", &env(), &[bin.dir()]).expect("válida");
    assert_eq!(r.argv(), [bin.at("ls").as_str(), "a", "b"]);
}

#[test]
fn a_program_given_by_path_is_an_error_for_the_model() {
    // Decisión 6: solo nombres sueltos, resueltos en los directorios fijos.
    let bin = Bin::with(&["apt-get", "x"]);
    let absolute = format!("sudo {} install -y a", bin.at("apt-get"));
    for command in [
        "sudo ./x",
        "sudo ../x",
        "sudo ~/x",
        "sudo /usr/bin/apt-get install -y a",
        absolute.as_str(),
    ] {
        let got = sudo_request_in(command, "", &env(), &[bin.dir()]);
        assert!(got.is_err(), "{command:?} debía rechazarse, dio {got:?}");
        assert!(!got.expect_err("error").is_empty(), "{command:?} sin texto");
    }
}

#[test]
fn only_a_bare_sudo_reaches_the_validation() {
    // PT M2: ni `sudo` con ruta, ni a través de `env`, ni `doas`.
    let bin = Bin::with(&["x", "sudo", "env", "doas"]);
    for command in ["/usr/bin/sudo x", "env sudo x", "doas x", "./sudo x"] {
        let got = sudo_request_in(command, "", &env(), &[bin.dir()]);
        assert!(got.is_err(), "{command:?} debía rechazarse, dio {got:?}");
    }
    // Control: el mismo programa, con un `sudo` suelto, sí vale.
    assert!(sudo_request_in("sudo x", "", &env(), &[bin.dir()]).is_ok());
}

#[test]
fn apt_options_that_change_its_config_are_an_error_for_the_model() {
    // SF M7 y SEC B3: `-o DPkg::Pre-Invoke=…` o un `-c` propio ejecutan comandos como root.
    let bin = Bin::with(&["apt", "apt-get", "ls"]);
    for command in [
        "sudo apt-get -o DPkg::Pre-Invoke::=id install x",
        "sudo apt-get install -oDPkg::Pre-Invoke::=id x",
        "sudo apt-get -qo DPkg::Pre-Invoke::=id install x",
        "sudo apt-get --option DPkg::Pre-Invoke::=id install x",
        "sudo apt-get --option=DPkg::Pre-Invoke::=id install x",
        "sudo apt-get --OPTION=DPkg::Pre-Invoke::=id install x",
        "sudo apt -c /tmp/x.conf install x",
        "sudo apt -yc/tmp/x.conf install x",
        "sudo apt --config-file /tmp/x.conf install x",
        "sudo apt --config-file=/tmp/x.conf install x",
        "sudo apt --Config-File=/tmp/x.conf install x",
    ] {
        let got = sudo_request_in(command, "", &env(), &[bin.dir()]);
        let Err(text) = got else {
            panic!("{command:?} debía rechazarse, dio {got:?}");
        };
        assert!(text.contains("-o"), "{command:?}: {text}");
    }
    // Control: otras opciones de apt valen, y `-o` en otro programa no es cosa de apt.
    for command in [
        "sudo apt-get install -y --no-install-recommends x",
        "sudo apt-get -qq update",
        "sudo apt install --reinstall x",
        "sudo ls -o /tmp",
    ] {
        let got = sudo_request_in(command, "", &env(), &[bin.dir()]);
        assert!(got.is_ok(), "{command:?} debía valer, dio {got:?}");
    }
}

#[test]
fn packages_come_from_apt_and_apt_get_install_remove_and_purge_without_options() {
    let bin = Bin::with(&["apt", "apt-get", "systemctl", "ls", "cp"]);
    let packages = |command: &str| {
        sudo_request_in(command, "", &env(), &[bin.dir()])
            .unwrap_or_else(|e| panic!("{command:?} debía ser válida: {e}"))
            .packages()
            .to_vec()
    };
    assert_eq!(packages("sudo apt install -y a b"), ["a", "b"]);
    assert_eq!(
        packages("sudo apt-get install -y wl-clipboard"),
        ["wl-clipboard"]
    );
    assert_eq!(packages("sudo apt-get -y install a"), ["a"]);
    assert_eq!(packages("sudo apt-get remove foo bar"), ["foo", "bar"]);
    assert_eq!(packages("sudo apt purge -y x"), ["x"]);
    assert_eq!(
        packages("sudo apt-get install --no-install-recommends a b"),
        ["a", "b"]
    );
    // Sin paquetes: otros verbos de apt y otros programas.
    assert!(packages("sudo apt-get update").is_empty());
    assert!(packages("sudo apt-get autoremove").is_empty());
    assert!(packages("sudo systemctl restart x").is_empty());
    assert!(packages("sudo ls /tmp").is_empty());
    // PT B7: un verbo de apt en otro programa no da paquetes.
    assert!(packages("sudo cp install x").is_empty());
}

#[test]
fn the_why_is_sanitized_and_trimmed_like_describe() {
    let bin = Bin::with(&["apt-get"]);
    // Ni saltos de línea ni caracteres bidi: el texto del modelo no esconde nada.
    let r = sudo_request_in(INSTALL, "hola\u{202e}\nmundo\u{200b}", &env(), &[bin.dir()])
        .expect("válida");
    assert_eq!(r.why(), "holamundo");
    // Más de 300 caracteres: se corta y acaba en «…».
    let long = "a".repeat(400);
    let r = sudo_request_in(INSTALL, &long, &env(), &[bin.dir()]).expect("válida");
    assert_eq!(r.why().chars().count(), 301);
    assert!(r.why().ends_with('…'), "{}", r.why());
}

#[test]
fn the_shown_argv_is_at_most_512_characters() {
    // SEC A1 de F2-U12: la ventana enseña el comando entero; lo que no cabe se rechaza antes.
    let bin = Bin::with(&["ls"]);
    // Se mide lo que verá la ventana: la ruta absoluta resuelta, un espacio y el argumento.
    let fill = |total: usize| {
        let arg = "a".repeat(total - bin.at("ls").chars().count() - 1);
        format!("sudo ls {arg}")
    };
    let r = sudo_request_in(&fill(MAX_SUDO_SHOWN_CHARS), "", &env(), &[bin.dir()])
        .expect("512 caracteres valen");
    assert_eq!(r.argv().join(" ").chars().count(), 512);
    let e = sudo_request_in(&fill(MAX_SUDO_SHOWN_CHARS + 1), "", &env(), &[bin.dir()])
        .expect_err("513 caracteres no valen");
    assert_eq!(
        e,
        "el comando de administrador es demasiado largo para mostrarlo entero (máx. 512 \
         caracteres); divídelo"
    );
    // Cuenta caracteres, no bytes: 512 «ñ» ocupan 1 024 bytes y siguen valiendo.
    let arg = "ñ".repeat(MAX_SUDO_SHOWN_CHARS - bin.at("ls").chars().count() - 1);
    assert!(sudo_request_in(&format!("sudo ls {arg}"), "", &env(), &[bin.dir()]).is_ok());
}

// ---- Ejecución con pkexec (decisión 6) ----

struct Fixture {
    bin: Bin,
    /// La copia de lo que mostró la ventana, la que lleva el turno hasta `run_sudo_in`.
    shown: SudoRequest,
}

impl Fixture {
    /// `apt-get` y `pkexec` falsos y la copia de lo que mostró la ventana para `command`.
    fn new(command: &str) -> Fixture {
        let bin = Bin::with(&["apt-get", "pkexec"]);
        let shown = sudo_request_in(command, "prueba", &env(), &[bin.dir()]).expect("válida");
        Fixture { bin, shown }
    }

    fn dirs(&self) -> Vec<PathBuf> {
        vec![self.bin.dir()]
    }
}

fn command(c: &str) -> Action {
    Action::Command(CommandLine {
        command: c.into(),
        why: "prueba".into(),
    })
}

#[cfg(target_os = "linux")]
/// Aprobada por la ventana `sudo` de verdad (`common::approve`, TD A1).
fn approved_by_the_window() -> Option<Decision> {
    approve::approved(ApprovedBy::SudoWindow)
}

#[cfg(target_os = "linux")]
fn exit(code: i32) -> CmdOutput {
    CmdOutput {
        exit_code: Some(code),
        ..FakeRunner::ok("")
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_runner_sees_exactly_pkexec_then_the_absolute_path_the_window_showed() {
    let fx = Fixture::new(INSTALL);
    let runner = FakeRunner::new(vec![FakeRunner::ok("instalado")]);
    let auth = authorize(command(INSTALL), &env(), approved_by_the_window()).expect("aprobada");
    let out = run_sudo_in(
        &runner,
        &auth,
        &CancellationToken::new(),
        &fx.shown,
        &fx.dirs(),
    )
    .await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert!(out.content.contains("instalado"), "{}", out.content);
    let calls = runner.calls();
    assert_eq!(calls.len(), 1, "un solo proceso");
    let spec = &calls[0];
    assert_eq!(
        spec.argv,
        [
            fx.bin.at("pkexec").as_str(),
            fx.bin.at("apt-get").as_str(),
            "install",
            "-y",
            "wl-clipboard"
        ]
    );
    // Sin shell, sin tubería y sin `arg0` distinto; plazo de lo aprobado y salida capturada.
    assert!(spec.pipe.is_empty());
    assert_eq!(spec.arg0, None);
    assert_eq!(spec.timeout, Duration::from_secs(15 * 60));
    assert_eq!(spec.mode, CmdMode::Approved);
    // ADR-43b: con `no_new_privs` `pkexec` no funcionaría; el `sudo` va sin barrera Landlock.
    assert!(spec.read_only.is_empty(), "{:?}", spec.read_only);
    assert!(
        !spec.argv.iter().any(|a| a.contains("bash")),
        "{:?}",
        spec.argv
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_child_gets_the_minimal_env_and_never_askpass_or_the_session_bus() {
    let fx = Fixture::new(INSTALL);
    let runner = FakeRunner::new(vec![FakeRunner::ok("")]);
    let auth = authorize(command(INSTALL), &env(), approved_by_the_window()).expect("aprobada");
    run_sudo_in(
        &runner,
        &auth,
        &CancellationToken::new(),
        &fx.shown,
        &fx.dirs(),
    )
    .await;
    let calls = runner.calls();
    let CmdEnv::Clean(vars) = &calls[0].env;
    let names: Vec<&str> = vars.iter().map(|(n, _)| n.as_str()).collect();
    for forbidden in [
        "SUDO_ASKPASS",
        "DBUS_SESSION_BUS_ADDRESS",
        "XDG_RUNTIME_DIR",
        "ANTHROPIC_API_KEY",
    ] {
        assert!(!names.contains(&forbidden), "{forbidden} en {names:?}");
    }
    let path = vars
        .iter()
        .find(|(n, _)| n == "PATH")
        .map(|(_, v)| v.as_str());
    assert_eq!(path, Some(SYSTEM_PATH.join(":").as_str()));
    assert_eq!(calls[0].workdir, PathBuf::from("/home/prueba"));
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn exit_126_and_127_are_auth_cancelled_and_other_codes_are_not() {
    for (code, outcome) in [
        (126, Outcome::AuthCancelled),
        (127, Outcome::AuthCancelled),
        (1, Outcome::Error),
        (100, Outcome::Error),
        (0, Outcome::Ok),
    ] {
        let fx = Fixture::new(INSTALL);
        let runner = FakeRunner::new(vec![exit(code)]);
        let auth = authorize(command(INSTALL), &env(), approved_by_the_window()).expect("aprobada");
        let out = run_sudo_in(
            &runner,
            &auth,
            &CancellationToken::new(),
            &fx.shown,
            &fx.dirs(),
        )
        .await;
        assert_eq!(out.outcome, outcome, "código {code}: {}", out.content);
        assert_eq!(runner.calls().len(), 1);
    }
}

#[cfg(target_os = "linux")]
// M2: el aviso solo si el ejecutor dejó de esperarlo (`left_running`), no por cancelar sin más.
#[tokio::test]
async fn the_admin_warning_appears_only_when_the_command_was_left_running() {
    let fx = Fixture::new(INSTALL);
    let dirs = fx.dirs();
    let gone_on = CmdOutput {
        cancelled: true,
        left_running: true,
        exit_code: None,
        ..FakeRunner::ok("")
    };
    let stopped = CmdOutput {
        cancelled: true,
        exit_code: None,
        signal: Some(15),
        ..FakeRunner::ok("")
    };
    for (cmd, outcome, warned) in [
        (gone_on, Outcome::Error, true),
        (stopped, Outcome::Cancelled, false),
    ] {
        let runner = FakeRunner::new(vec![cmd]);
        let auth = authorize(command(INSTALL), &env(), approved_by_the_window()).expect("aprobada");
        let out = run_sudo_in(&runner, &auth, &CancellationToken::new(), &fx.shown, &dirs).await;
        assert_eq!(out.outcome, outcome, "{}", out.content);
        assert_eq!(
            out.content.contains("seguirá hasta terminar"),
            warned,
            "{}",
            out.content
        );
        assert_eq!(dayana::tools::command::left_running(&out), warned);
    }
}

#[cfg(target_os = "linux")]
// Cancelar un `pkexec` que sale con 126/127 por la señal sigue siendo `Cancelled`, no `auth_cancelada`.
#[tokio::test]
async fn a_cancelled_pkexec_exiting_126_is_not_an_auth_cancel() {
    let fx = Fixture::new(INSTALL);
    let runner = FakeRunner::new(vec![CmdOutput {
        cancelled: true,
        exit_code: Some(126),
        ..FakeRunner::ok("")
    }]);
    let auth = authorize(command(INSTALL), &env(), approved_by_the_window()).expect("aprobada");
    let out = run_sudo_in(
        &runner,
        &auth,
        &CancellationToken::new(),
        &fx.shown,
        &fx.dirs(),
    )
    .await;
    assert_eq!(out.outcome, Outcome::Cancelled, "{}", out.content);
}

/// Ejecuta con lo que haya y comprueba que no se lanzó nada.
async fn nothing_runs(
    command_text: &str,
    shown: &SudoRequest,
    dirs: &[PathBuf],
    auth_id: Option<Decision>,
) -> String {
    let runner = FakeRunner::new(vec![FakeRunner::ok("NO DEBIA EJECUTARSE")]);
    let auth = authorize(command(command_text), &env(), auth_id).expect("autorizada");
    let out = run_sudo_in(&runner, &auth, &CancellationToken::new(), shown, dirs).await;
    assert_eq!(out.outcome, Outcome::NotExecuted, "{}", out.content);
    assert!(runner.calls().is_empty(), "se lanzó {:?}", runner.argvs());
    assert!(!out.content.contains("NO DEBIA"), "{}", out.content);
    out.content
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn without_pkexec_in_the_fixed_dirs_nothing_runs() {
    // Falla cerrado: sin `pkexec` no hay manera de pedir la contraseña.
    let fx = Fixture::new(INSTALL);
    let only_apt = Bin::with(&["apt-get"]);
    let content = nothing_runs(
        INSTALL,
        &fx.shown,
        &[only_apt.dir()],
        approved_by_the_window(),
    )
    .await;
    assert!(!content.is_empty());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn an_approved_sudo_never_runs_through_executor_run_even_with_pkexec_at_hand() {
    // TD N1: sin la copia solo queda `run`, que no ejecuta un `sudo`, ni con `pkexec` y el
    // programa en los directorios de búsqueda.
    let fx = Fixture::new(INSTALL);
    let runner = FakeRunner::new(vec![FakeRunner::ok("NO DEBIA EJECUTARSE")]);
    let auth = authorize(command(INSTALL), &env(), approved_by_the_window()).expect("aprobada");
    let out = Executor::new(runner.clone())
        .with_sudo_dirs(fx.dirs())
        .run(auth, &CancellationToken::new())
        .await;
    assert_eq!(out.outcome, Outcome::NotExecuted, "{}", out.content);
    assert!(out.content.contains("sudo"), "{}", out.content);
    assert!(runner.calls().is_empty(), "se lanzó {:?}", runner.argvs());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn executor_run_sudo_runs_what_the_window_showed_with_pkexec_from_its_dirs() {
    // El camino del turno: `run_sudo` con la copia busca en sus directorios, no en `SYSTEM_PATH`.
    let fx = Fixture::new(INSTALL);
    let runner = FakeRunner::new(vec![FakeRunner::ok("instalado")]);
    let auth = authorize(command(INSTALL), &env(), approved_by_the_window()).expect("aprobada");
    let out = Executor::new(runner.clone())
        .with_sudo_dirs(fx.dirs())
        .run_sudo(auth, &fx.shown, &CancellationToken::new())
        .await
        .0;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(
        runner.argvs(),
        [[
            fx.bin.at("pkexec"),
            fx.bin.at("apt-get"),
            "install".to_owned(),
            "-y".to_owned(),
            "wl-clipboard".to_owned(),
        ]]
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn if_the_argv_differs_from_what_the_window_showed_nothing_runs() {
    // La ventana mostró `install -y wl-clipboard`; lo aprobado ahora es otra cosa.
    let fx = Fixture::new(INSTALL);
    for other in [
        "sudo apt-get install -y otro-paquete",
        "sudo apt-get remove -y wl-clipboard",
        "sudo apt-get install -y wl-clipboard extra",
    ] {
        nothing_runs(other, &fx.shown, &fx.dirs(), approved_by_the_window()).await;
    }
}

#[tokio::test]
async fn a_command_that_is_not_a_sudo_one_never_reaches_pkexec() {
    let fx = Fixture::new(INSTALL);
    nothing_runs(READ_ONLY, &fx.shown, &fx.dirs(), None).await;
}
