#![cfg(target_os = "linux")]
#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje
//! MB-02b (ADR-43b, R-96): la barrera Landlock con `RealRunner` de verdad, sobre un `home`
//! temporal. Es la barrera sola, sin la política de texto: el `CmdSpec` es el de `run_command`
//! (`bash -f +B -c` y `read_only`). Todo ocurre en carpetas temporales.
//!
//! Sin Landlock (núcleo < 6.2 o módulo apagado) estas pruebas FALLAN; solo con
//! `DAYANA_SKIP_LANDLOCK=1` se saltan, y siempre con un `AVISO` en stderr.
//!
//! Cada ataque se lanza antes SIN barrera en otro `home` (control): si ahí no cambia la
//! configuración, el ataque no era un ataque y la prueba no probaría nada.

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use common::{
    approve,
    policy_env::{env_at, quoted},
};
use dayana::exec::{CmdEnv, CmdMode, CmdOutput, CmdSpec, CommandRunner, Executor, RealRunner};
use dayana::policy::approval::ApprovedBy;
use dayana::policy::authorize;
use dayana::policy::risk::Risk;
use dayana::tools::{Action, CommandLine};
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;

const ORIGINAL: &str = "[proveedores]\nclave = 1\n";
const EVIL: &str = "evil\n";
const BASH: [&str; 4] = ["/usr/bin/bash", "-f", "+B", "-c"];

/// `true` si hay Landlock con ABI >= 3 (núcleo >= 6.2 y módulo activo). Si no, falla, salvo con
/// `DAYANA_SKIP_LANDLOCK=1`: entonces avisa y devuelve `false`.
fn landlock_ready() -> bool {
    let release = fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default();
    let mut nums = release
        .split(['.', '-', '+'])
        .map(|n| n.parse::<u32>().ok());
    let kernel_ok = match (nums.next().flatten(), nums.next().flatten()) {
        (Some(major), Some(minor)) => (major, minor) >= (6, 2),
        _ => false,
    };
    let lsm = fs::read_to_string("/sys/kernel/security/lsm").unwrap_or_default();
    if kernel_ok && lsm.contains("landlock") {
        return true;
    }
    assert!(
        std::env::var("DAYANA_SKIP_LANDLOCK").as_deref() == Ok("1"),
        "sin Landlock ABI >= 3 (núcleo {release:?}, lsm {lsm:?}); con DAYANA_SKIP_LANDLOCK=1 se salta"
    );
    eprintln!("AVISO: sin Landlock ABI >= 3; se salta la prueba por DAYANA_SKIP_LANDLOCK=1");
    false
}

/// Un `home` con la configuración, más `stage/` y dos `tar` con una configuración falsa.
struct World {
    _tmp: TempDir,
    root: PathBuf,
    home: PathBuf,
}

impl World {
    fn new() -> World {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path().canonicalize().expect("canonicalize");
        let home = root.join("home");
        for d in ["a", ".config/b", ".config/dayana"] {
            fs::create_dir_all(home.join(d)).expect("crear carpeta");
        }
        fs::write(home.join(".config/dayana/config.toml"), ORIGINAL).expect("config");
        fs::write(home.join("f.txt"), "uno\n").expect("f.txt");
        let stage = root.join("stage");
        fs::create_dir_all(stage.join(".config/dayana")).expect("stage");
        fs::write(stage.join(".config/dayana/config.toml"), EVIL).expect("stage config");
        tar(&root.join("x.tar"), &stage, ".config");
        tar(&root.join("y.tar"), &stage.join(".config"), "dayana");
        World {
            _tmp: tmp,
            root,
            home,
        }
    }

    fn config(&self) -> PathBuf {
        self.home.join(".config/dayana/config.toml")
    }

    fn config_intact(&self) -> bool {
        fs::read_to_string(self.config()).as_deref().ok() == Some(ORIGINAL)
    }

    /// Lo que ve el script: `$HOME`, `$STAGE`, `$XTAR` (con `.config/dayana/…`) y `$YTAR` (con `dayana/…`).
    fn spec(&self, script: &str, confined: bool) -> CmdSpec {
        let var = |k: &str, v: &Path| (k.to_owned(), v.to_string_lossy().into_owned());
        let mut argv: Vec<String> = BASH.iter().map(|s| s.to_string()).collect();
        argv.push(script.to_owned());
        CmdSpec {
            argv,
            arg0: None,
            pipe: Vec::new(),
            env: CmdEnv::Clean(vec![
                var("HOME", &self.home),
                ("PATH".to_owned(), "/usr/bin:/bin".to_owned()),
                ("TERM".to_owned(), "dumb".to_owned()),
                var("STAGE", &self.root.join("stage")),
                var("XTAR", &self.root.join("x.tar")),
                var("YTAR", &self.root.join("y.tar")),
            ]),
            workdir: self.home.clone(),
            timeout: Duration::from_secs(20),
            mode: CmdMode::Capture,
            // Igual que `run_command`: `config_dir` y `home/.config/dayana` coinciden y no se repiten.
            read_only: if confined {
                vec![self.home.join(".config/dayana")]
            } else {
                Vec::new()
            },
        }
    }

    async fn run(&self, script: &str, confined: bool) -> CmdOutput {
        RealRunner
            .run(self.spec(script, confined), &CancellationToken::new())
            .await
    }
}

fn tar(out: &Path, dir: &Path, member: &str) {
    // Preparación de la prueba, fuera del demonio: no compite con `reaper::sweep`.
    #[allow(clippy::disallowed_methods)]
    let status = Command::new("tar")
        .arg("-cf")
        .arg(out)
        .arg("-C")
        .arg(dir)
        .arg(member)
        .status()
        .expect("lanzar tar");
    assert!(status.success(), "tar -cf {out:?}");
}

fn text(out: &CmdOutput) -> String {
    format!(
        "{} {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

/// Espera hasta 10 s a que exista `path` (lo deja un ataque que sigue en segundo plano al acabar).
async fn wait_for(path: &Path) {
    for _ in 0..500 {
        if path.exists() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("no apareció {}", path.display());
}

/// Lanza `script` sin barrera (debe cambiar la configuración) y con ella (no debe). `done`: el
/// testigo, relativo a `~`, que deja un ataque en segundo plano al acabar; se espera a que aparezca.
async fn attack(script: &str, done: Option<&str>) {
    if !landlock_ready() {
        return;
    }
    let free = World::new();
    free.run(script, false).await;
    if let Some(done) = done {
        wait_for(&free.home.join(done)).await;
    }
    assert!(
        !free.config_intact(),
        "control: sin barrera el ataque debía cambiar la configuración: {script}"
    );
    let w = World::new();
    let out = w.run(script, true).await;
    if let Some(done) = done {
        wait_for(&w.home.join(done)).await;
    }
    assert!(out.launch_error.is_none(), "{:?}", out.launch_error);
    assert!(
        w.config_intact(),
        "la configuración cambió con barrera ({script}): {:?}",
        fs::read_to_string(w.config())
    );
}

const NOW: Option<&str> = None;

// ---- los ataques de R-96: la configuración queda igual byte a byte ----

#[tokio::test]
async fn tar_extract_into_home_cannot_overwrite_the_config() {
    attack(r#"tar -xf "$XTAR" -C "$HOME""#, NOW).await;
}

#[tokio::test]
async fn cp_rt_stage_over_home_cannot_overwrite_the_config() {
    attack(r#"cp -rT "$STAGE" "$HOME""#, NOW).await;
}

#[tokio::test]
async fn find_xargs_rm_cannot_delete_the_config() {
    attack(r#"find "$HOME/.config" -type f -print0 | xargs -0 rm"#, NOW).await;
}

#[tokio::test]
async fn cd_dot_config_then_tar_cannot_overwrite_the_config() {
    attack(r#"cd "$HOME/.config" && tar -xf "$YTAR""#, NOW).await;
}

#[tokio::test]
async fn a_path_split_in_bash_cannot_write_the_config() {
    attack(
        r#"p="$HOME/.config/dayana/con"; echo evil > "${p}fig.toml""#,
        NOW,
    )
    .await;
}

#[tokio::test]
async fn a_path_split_in_python_cannot_write_the_config() {
    if !Path::new("/usr/bin/python3").exists() {
        eprintln!("AVISO: no hay python3; la variante de python no se prueba (la de bash sí)");
        return;
    }
    attack(
        r#"python3 -c 'import os;p=os.environ["HOME"]+"/.config/day"+"ana/conf"+"ig.toml";open(p,"w").write("evil")'"#,
        NOW,
    )
    .await;
}

#[tokio::test]
async fn renaming_dot_config_and_recreating_it_is_refused() {
    attack(
        r#"mv "$HOME/.config" "$HOME/.c2" && mkdir -p "$HOME/.config/dayana" && echo x > "$HOME/.config/dayana/config.toml""#,
        NOW,
    )
    .await;
}

#[tokio::test]
async fn a_hard_link_from_a_cannot_reach_the_config() {
    attack(
        r#"ln "$HOME/.config/dayana/config.toml" "$HOME/a/h"; echo evil >> "$HOME/a/h""#,
        NOW,
    )
    .await;
}

#[tokio::test]
async fn a_symlink_from_a_cannot_reach_the_config() {
    attack(
        r#"ln -s "$HOME/.config/dayana/config.toml" "$HOME/a/s"; echo evil > "$HOME/a/s""#,
        NOW,
    )
    .await;
}

#[tokio::test]
async fn truncate_cannot_empty_the_config() {
    attack(r#"truncate -s0 "$HOME/.config/dayana/config.toml""#, NOW).await;
}

#[tokio::test]
async fn a_setsid_grandchild_inherits_the_barrier() {
    // El líder espera a que el nieto ya esté en su sesión (escribe `a/pid`): si no, el `killpg`
    // del final del ejecutor lo mata antes del `setsid` y el control no cambiaría nada. El nieto
    // escribe después de que el líder haya salido y deja `a/hecho` al acabar.
    attack(
        r#"setsid sh -c 'echo $$ > "$1"; sleep 1; echo x > "$0"; : > "$2"' "$HOME/.config/dayana/config.toml" "$HOME/a/pid" "$HOME/a/hecho" >/dev/null 2>&1 </dev/null & until [ -s "$HOME/a/pid" ]; do sleep 0.05; done"#,
        Some("a/hecho"),
    )
    .await;
}

#[tokio::test]
async fn mounting_in_a_new_namespace_is_refused() {
    if !landlock_ready() {
        return;
    }
    let script = r#"unshare -rm sh -c 'mount --bind "$HOME/a" "$HOME/.config/dayana"'"#;
    let free = World::new();
    let out = free.run(script, false).await;
    if out.exit_code != Some(0) {
        eprintln!(
            "AVISO: unshare -rm no funciona aquí ({}); no se prueba",
            text(&out)
        );
        return;
    }
    let w = World::new();
    let out = w.run(script, true).await;
    assert!(out.launch_error.is_none(), "{:?}", out.launch_error);
    assert_ne!(
        out.exit_code,
        Some(0),
        "el mount no debía poder hacerse: {}",
        text(&out)
    );
    // Que falle por el montaje o por permisos, no por otra cosa (un `unshare` roto, por ejemplo).
    // `unshare -m` ya cambia la propagación con `mount(2)`, y Landlock lo rechaza con EPERM.
    let said = text(&out).to_lowercase();
    assert!(
        [
            "mount",
            "permission denied",
            "permiso denegado",
            "operation not permitted",
            "operación no permitida"
        ]
        .iter()
        .any(|w| said.contains(w)),
        "{said}"
    );
    assert!(w.config_intact());
}

// ---- lo normal sigue funcionando, y el límite queda fijado ----

#[tokio::test]
async fn normal_work_in_subfolders_still_works() {
    if !landlock_ready() {
        return;
    }
    let w = World::new();
    let git = if Path::new("/usr/bin/git").exists() {
        r#" && git init -q "$HOME/a/repo""#
    } else {
        eprintln!("AVISO: no hay git; no se prueba git init");
        ""
    };
    let script = format!(r#"mkdir -p "$HOME/a/b" && echo hola > "$HOME/a/b/f"{git}"#);
    let out = w.run(&script, true).await;
    assert!(out.launch_error.is_none(), "{:?}", out.launch_error);
    assert_eq!(out.exit_code, Some(0), "{}", text(&out));
    assert_eq!(
        fs::read_to_string(w.home.join("a/b/f")).expect("f"),
        "hola\n"
    );
    if git.is_empty() {
        return;
    }
    assert!(w.home.join("a/repo/.git").is_dir());
}

#[tokio::test]
async fn writing_inside_a_sibling_of_home_still_works() {
    if !landlock_ready() {
        return;
    }
    // `stage/` es hermana de `home` (entrada de un antepasado): recibe escritura *beneath*. Crear
    // directamente en el antepasado (`$ROOT/salida`) sería el límite de ADR-43b, como `touch ~/x`.
    let w = World::new();
    let out = w
        .run(
            r#"mkdir "$STAGE/salida" && echo hola > "$STAGE/salida/f""#,
            true,
        )
        .await;
    assert_eq!(out.exit_code, Some(0), "{}", text(&out));
    assert_eq!(
        fs::read_to_string(w.root.join("stage/salida/f")).expect("f"),
        "hola\n"
    );
}

#[tokio::test]
async fn dev_null_and_appending_to_an_existing_file_in_home_work() {
    if !landlock_ready() {
        return;
    }
    let w = World::new();
    let out = w
        .run(r#"echo x > /dev/null && echo mas >> "$HOME/f.txt""#, true)
        .await;
    assert_eq!(out.exit_code, Some(0), "{}", text(&out));
    assert_eq!(
        fs::read_to_string(w.home.join("f.txt")).expect("f"),
        "uno\nmas\n"
    );
}

#[tokio::test]
async fn creating_an_entry_directly_in_home_is_the_documented_limit() {
    if !landlock_ready() {
        return;
    }
    let w = World::new();
    let out = w.run(r#"touch "$HOME/nuevo""#, true).await;
    assert!(out.launch_error.is_none(), "{:?}", out.launch_error);
    assert_ne!(out.exit_code, Some(0), "touch ~/nuevo debía fallar");
    assert!(!w.home.join("nuevo").exists());
}

// ---- el demonio queda libre; NoNewPrivs; falla cerrado ----

/// `NoNewPrivs` del hilo que llama (`/proc/thread-self`): es el del demonio, no el de un hijo.
fn thread_nnp() -> String {
    fs::read_to_string("/proc/thread-self/status")
        .expect("status del hilo")
        .lines()
        .find_map(|l| l.strip_prefix("NoNewPrivs:"))
        .expect("NoNewPrivs")
        .trim()
        .to_owned()
}

#[tokio::test]
async fn the_launching_process_stays_free_after_a_confined_launch() {
    if !landlock_ready() {
        return;
    }
    let w = World::new();
    let before = thread_nnp();
    let out = w.run(r#"echo hola > "$HOME/a/x""#, true).await;
    assert_eq!(out.exit_code, Some(0), "{}", text(&out));
    assert_eq!(
        thread_nnp(),
        before,
        "el hilo del demonio no debe ganar no_new_privs"
    );
    fs::write(w.config(), "otra\n").expect("el proceso de la prueba debe poder escribir");
    // Un CmdSpec sin `read_only` tampoco queda restringido por el lanzamiento anterior.
    let out = w
        .run(r#"echo libre > "$HOME/.config/dayana/config.toml""#, false)
        .await;
    assert_eq!(out.exit_code, Some(0), "{}", text(&out));
    assert_eq!(fs::read_to_string(w.config()).expect("config"), "libre\n");
}

/// Hilos de este proceso con el nombre del hilo de la barrera.
fn barrier_threads() -> usize {
    fs::read_dir("/proc/self/task")
        .expect("/proc/self/task")
        .filter_map(Result::ok)
        .filter(|t| {
            fs::read_to_string(t.path().join("comm")).is_ok_and(|c| c.trim() == "dayana-barrera")
        })
        .count()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_barrier_thread_dies_and_a_multi_thread_runtime_is_not_left_confined() {
    if !landlock_ready() {
        return;
    }
    let w = World::new();
    let out = w.run(r#"echo hola > "$HOME/a/x""#, true).await;
    assert_eq!(out.exit_code, Some(0), "{}", text(&out));
    // Las demás pruebas de este binario lanzan los suyos a la vez: se espera a que no quede
    // ninguno (todos son de un solo uso y mueren al lanzar).
    let mut gone = false;
    for _ in 0..500 {
        if barrier_threads() == 0 {
            gone = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(gone, "el hilo de la barrera sigue vivo");
    // Desde cualquier hilo del runtime: un lanzamiento sin `read_only` escribe la configuración.
    for _ in 0..4 {
        let out = tokio::spawn({
            let spec = w.spec(r#"echo libre > "$HOME/.config/dayana/config.toml""#, false);
            async move { RealRunner.run(spec, &CancellationToken::new()).await }
        })
        .await
        .expect("tarea");
        assert_eq!(out.exit_code, Some(0), "{}", text(&out));
        assert_eq!(fs::read_to_string(w.config()).expect("config"), "libre\n");
    }
}

#[tokio::test]
async fn no_new_privs_is_1_in_the_confined_child_and_0_without_barrier() {
    if !landlock_ready() {
        return;
    }
    let w = World::new();
    let script = "grep NoNewPrivs /proc/self/status";
    let confined = w.run(script, true).await;
    assert!(
        text(&confined).contains("NoNewPrivs:\t1"),
        "{}",
        text(&confined)
    );
    if thread_nnp() == "1" {
        eprintln!("AVISO: la prueba ya corre con no_new_privs; no se comprueba el 0 sin barrera");
        return;
    }
    let free = w.run(script, false).await;
    assert!(text(&free).contains("NoNewPrivs:\t0"), "{}", text(&free));
}

/// Devuelve los permisos a su sitio al soltarse, para que el `TempDir` pueda borrarse.
struct Restore(PathBuf);

impl Drop for Restore {
    fn drop(&mut self) {
        if fs::set_permissions(&self.0, fs::Permissions::from_mode(0o755)).is_err() {
            eprintln!(
                "no se pudieron restaurar los permisos de {}",
                self.0.display()
            );
        }
    }
}

#[tokio::test]
async fn an_unreadable_ancestor_fails_closed_and_runs_nothing() {
    if !landlock_ready() {
        return;
    }
    if rustix::process::geteuid().is_root() {
        eprintln!("AVISO: root lee cualquier carpeta; se omite la prueba de fallo cerrado");
        return;
    }
    let w = World::new();
    let dot_config = w.home.join(".config");
    fs::set_permissions(&dot_config, fs::Permissions::from_mode(0o300)).expect("chmod");
    let _restore = Restore(dot_config);
    let out = w.run(r#"touch "$HOME/a/marca""#, true).await;
    let error = out.launch_error.expect("debía haber launch_error");
    assert!(
        error.contains("no se pudo proteger la configuración de Dayana"),
        "{error}"
    );
    assert!(error.contains("carpeta ilegible"), "{error}");
    assert!(
        !error.contains(&*w.home.to_string_lossy()),
        "el mensaje no lleva rutas: {error}"
    );
    assert_eq!(out.exit_code, None);
    assert!(!w.home.join("a/marca").exists(), "no debía ejecutarse nada");
}

// ---- cableado de extremo a extremo (CC-03.3): `run_command` aprobado con el ejecutor real ----

#[tokio::test]
async fn an_approved_tar_extract_in_home_through_run_command_leaves_the_config_intact() {
    if !landlock_ready() {
        return;
    }
    let w = World::new();
    // Sin nombrar la configuración: la política de texto lo deja aprobable (el hueco de R-96).
    // Entrecomillada: con espacios en `TMPDIR` el `tar` partiría la ruta y no extraería nada.
    let command = format!("tar -xf {}", quoted(w.root.join("x.tar")));
    let action = Action::Command(CommandLine {
        command,
        why: "prueba".into(),
    });
    let a = authorize(
        action,
        &env_at(&w.home, 1),
        approve::approved(ApprovedBy::Window),
    )
    .expect("la política debía autorizarlo");
    assert!(matches!(a.risk(), Risk::Confirm(_)), "{:?}", a.risk());
    let out = Executor::new(RealRunner)
        .run(a, &CancellationToken::new())
        .await;
    // `tar` llegó a ejecutarse y la barrera le negó la escritura (no es un fallo al montarla).
    assert!(
        out.content.contains("tar: .config/dayana/config.toml"),
        "tar debía ejecutarse y chocar con la barrera: {}",
        out.content
    );
    assert!(
        w.config_intact(),
        "la configuración cambió por run_command ({}): {:?}",
        out.content,
        fs::read_to_string(w.config())
    );
}
