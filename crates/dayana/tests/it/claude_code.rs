#![cfg(target_os = "linux")]
#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje
//! F2-U17: sesiones de Claude Code. Programas falsos en un `TempDir`, `FakeRunner` y una `home` también
//! en `TempDir`: nunca se lee el `~/.claude` real ni se lanza `gnome-terminal` de verdad.

use crate::common;
use common::policy_env::env_at;

use std::env::VarError;
use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use common::approve;
use common::fake_runner::FakeRunner;
use dayana::exec::{CmdEnv, CmdMode, CmdOutput, Executor, ToolOutput};
use dayana::policy::approval::{ApprovedBy, Decision};
use dayana::policy::blacklist::SYSTEM_PATH;
use dayana::policy::risk::{PolicyEnv, Reason, Risk};
use dayana::policy::{Authorized, Denied, authorize};
use dayana::tools::claude_code::{encode_folder, resolve, run_in};
use dayana::tools::fs::PrepareError;
use dayana::tools::{Action, ClaudeAction, FolderRef, FsAction};
use dayana_common::db::Outcome;
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;

const FOLDER_NAME: &str = "Proyecto Dayana";
const NO_SESSIONS: &str = "no hay sesiones de Claude Code en esa carpeta";
const OPENED: &str = "terminal abierta con Claude Code";
const SESSIONS_FAILED: &str = "no se pudieron leer las sesiones de Claude Code";
const NOT_DIR: &str =
    "la carpeta de sesiones de Claude Code es un enlace o no es una carpeta; no se leyó";
const CAPPED_LINE: &str =
    "(solo se miraron las primeras 1000 entradas de la carpeta de sesiones; puede faltar alguna)";
const FOLDER_CHANGED: &str = "la carpeta cambió o es protegida; no se ejecutó. Vuelve a pedirlo";

/// El entorno real del demonio, como `claude_code::run`.
fn daemon_env(name: &str) -> Result<String, VarError> {
    std::env::var(name)
}

/// Como root, los permisos no impiden leer: las pruebas de lo ilegible no se pueden hacer.
fn is_root() -> bool {
    rustix::process::geteuid().is_root()
}
const UNCONFIRMED: &str = "no se confirmó; pudo llegar a ejecutarse";

fn uuid(n: u32) -> String {
    format!("{n:08x}-0000-4000-8000-{n:012x}")
}

fn env(home: &Path, tainted: bool) -> PolicyEnv {
    PolicyEnv {
        tainted,
        ..env_at(home, 1)
    }
}

/// Aprobada por la ventana de verdad (`common::approve`, TD A1).
fn approved() -> Decision {
    approve::approved_by(ApprovedBy::Window)
}

/// Autoriza como el turno real: sin decisión si la acción es `Allow`, con aprobación si pide una.
fn auth(action: Action, env: &PolicyEnv) -> Authorized {
    match authorize(action.clone(), env, None) {
        Ok(a) => a,
        Err(_) => authorize(action, env, Some(approved())).expect("autorizada"),
    }
}

fn exe(path: &Path) {
    fs::create_dir_all(path.parent().expect("padre")).expect("crear carpeta");
    fs::write(path, "#!/bin/sh\nexit 0\n").expect("escribir programa");
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("permisos");
}

/// Una `home`, una carpeta de programas con los tres falsos y la carpeta del proyecto, ya creada.
struct World {
    home: TempDir,
    bin: TempDir,
    folder: PathBuf,
}

impl World {
    fn new() -> World {
        World::with(&["systemd-run", "gnome-terminal", "claude"])
    }

    fn with(programs: &[&str]) -> World {
        let home = TempDir::new().expect("tempdir");
        let bin = TempDir::new().expect("tempdir");
        for p in programs {
            exe(&bin.path().join(p));
        }
        let folder = home.path().join(FOLDER_NAME);
        fs::create_dir(&folder).expect("crear la carpeta del proyecto");
        World { home, bin, folder }
    }

    fn env(&self) -> PolicyEnv {
        env(self.home.path(), false)
    }

    fn folder(&self) -> FolderRef {
        FolderRef::Path(self.folder.clone())
    }

    fn bin(&self, name: &str) -> String {
        self.bin.path().join(name).to_string_lossy().into_owned()
    }

    /// Dónde guarda Claude Code las sesiones de `folder` (en la `home` de prueba).
    fn sessions(&self, folder: &Path) -> PathBuf {
        self.home
            .path()
            .join(".claude/projects")
            .join(encode_folder(folder))
    }

    /// Crea `<id>.jsonl` con ese contenido y le pone una antigüedad.
    fn session(&self, folder: &Path, id: &str, content: &[u8], age: Duration) -> PathBuf {
        let dir = self.sessions(folder);
        fs::create_dir_all(&dir).expect("crear la carpeta de sesiones");
        let path = dir.join(format!("{id}.jsonl"));
        fs::write(&path, content).expect("escribir sesión");
        age_of(&path, age);
        path
    }

    fn message(text: &str) -> Vec<u8> {
        format!(
            "{{\"type\":\"user\",\"message\":{{\"role\":\"user\",\"content\":\"{text}\"}},\"uuid\":\"u1\"}}\n"
        )
        .into_bytes()
    }

    async fn run(&self, action: ClaudeAction, fake: &FakeRunner) -> ToolOutput {
        self.run_with(action, fake, &CancellationToken::new()).await
    }

    async fn run_with(
        &self,
        action: ClaudeAction,
        fake: &FakeRunner,
        cancel: &CancellationToken,
    ) -> ToolOutput {
        let a = auth(Action::ClaudeCode(action), &self.env());
        self.run_auth(&a, fake, cancel, &daemon_env).await
    }

    /// Con una `Authorized` ya hecha y el `lookup` que se quiera.
    async fn run_auth(
        &self,
        a: &Authorized,
        fake: &FakeRunner,
        cancel: &CancellationToken,
        lookup: &(dyn Fn(&str) -> Result<String, VarError> + Sync),
    ) -> ToolOutput {
        run_in(fake, a, cancel, &[self.bin.path().to_path_buf()], lookup).await
    }
}

fn age_of(path: &Path, age: Duration) {
    let file = fs::OpenOptions::new()
        .write(true)
        .open(path)
        .expect("abrir para fijar la fecha");
    file.set_modified(SystemTime::now() - age)
        .expect("fijar la fecha");
}

fn fixture(name: &str) -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/claude")
        .join(name);
    fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn new(w: &World) -> ClaudeAction {
    ClaudeAction::New { folder: w.folder() }
}

fn cont(w: &World) -> ClaudeAction {
    ClaudeAction::Continue { folder: w.folder() }
}

fn resume(w: &World, id: &str) -> ClaudeAction {
    ClaudeAction::Resume {
        folder: w.folder(),
        session_id: id.to_owned(),
    }
}

fn list(w: &World) -> ClaudeAction {
    ClaudeAction::ListSessions { folder: w.folder() }
}

fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}

/// El prefijo fijo, con las tres rutas absolutas, hasta el programa de Claude.
fn expected_argv(w: &World, claude: &str, tail: &[&str]) -> Vec<String> {
    let mut argv: Vec<String> = [
        w.bin("systemd-run"),
        "--user".into(),
        "--scope".into(),
        "--collect".into(),
        "--quiet".into(),
        "--".into(),
        w.bin("gnome-terminal"),
        format!("--working-directory={}", w.folder.display()),
        "--".into(),
        claude.to_owned(),
    ]
    .into();
    argv.extend(tail.iter().map(|s| (*s).to_owned()));
    argv
}

fn assert_nothing_launched(fake: &FakeRunner) {
    assert!(fake.calls().is_empty(), "se lanzó algo: {:?}", fake.argvs());
}

// ---- el argv exacto ----

#[tokio::test]
async fn new_launches_the_exact_argv_detached() {
    let w = World::new();
    let fake = FakeRunner::new(vec![FakeRunner::ok("")]);
    let out = w.run(new(&w), &fake).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(out.content, OPENED);
    let calls = fake.calls();
    assert_eq!(calls.len(), 1, "{:?}", fake.argvs());
    assert_eq!(calls[0].argv, expected_argv(&w, &w.bin("claude"), &[]));
    assert!(
        matches!(calls[0].mode, CmdMode::Detached),
        "{:?}",
        calls[0].mode
    );
    assert_eq!(calls[0].timeout, secs(10));
    assert_eq!(calls[0].arg0, None);
    assert!(calls[0].pipe.is_empty());
    assert_eq!(calls[0].workdir, w.home.path());
}

#[tokio::test]
async fn continue_adds_dash_dash_continue() {
    let w = World::new();
    w.session(&w.folder, &uuid(1), &World::message("hola"), secs(60));
    let fake = FakeRunner::new(vec![FakeRunner::ok("")]);
    let out = w.run(cont(&w), &fake).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(
        out.content,
        "terminal abierta con Claude Code, continuando la última sesión"
    );
    assert_eq!(
        fake.argvs(),
        [expected_argv(&w, &w.bin("claude"), &["--continue"])]
    );
}

#[tokio::test]
async fn resume_adds_dash_dash_resume_and_the_id() {
    let w = World::new();
    let id = uuid(7);
    w.session(&w.folder, &id, &World::message("hola"), secs(60));
    let fake = FakeRunner::new(vec![FakeRunner::ok("")]);
    let out = w.run(resume(&w, &id), &fake).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(
        out.content,
        "terminal abierta con Claude Code, retomando la sesión"
    );
    assert_eq!(
        fake.argvs(),
        [expected_argv(&w, &w.bin("claude"), &["--resume", &id])]
    );
}

#[tokio::test]
async fn resume_can_reopen_a_session_older_than_the_ten_listed() {
    // Desvío de D8 respecto al plan: basta con que el archivo exista en la carpeta.
    let w = World::new();
    for n in 1..=12 {
        w.session(
            &w.folder,
            &uuid(n),
            &World::message("x"),
            secs(u64::from(n) * 600),
        );
    }
    let oldest = uuid(12);
    let fake = FakeRunner::new(vec![FakeRunner::ok("")]);
    let out = w.run(resume(&w, &oldest), &fake).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(fake.calls().len(), 1);
}

#[tokio::test]
async fn the_child_gets_a_closed_list_of_variables() {
    let w = World::new();
    let fake = FakeRunner::new(vec![FakeRunner::ok("")]);
    w.run(new(&w), &fake).await;
    let CmdEnv::Clean(vars) = fake.calls()[0].env.clone();
    const ALLOWED: [&str; 7] = [
        "HOME",
        "PATH",
        "LANG",
        "XDG_RUNTIME_DIR",
        "WAYLAND_DISPLAY",
        "DISPLAY",
        "DBUS_SESSION_BUS_ADDRESS",
    ];
    for (k, _) in &vars {
        assert!(ALLOWED.contains(&k.as_str()), "variable de más: {k}");
    }
    let path = vars.iter().find(|(k, _)| k == "PATH").expect("falta PATH");
    let expected = std::env::var("PATH").unwrap_or_else(|_| SYSTEM_PATH.join(":"));
    assert_eq!(path.1, expected);
}

// ---- programas que faltan ----

#[tokio::test]
async fn claude_is_found_in_home_local_bin_first() {
    let w = World::with(&["systemd-run", "gnome-terminal"]);
    let local = w.home.path().join(".local/bin/claude");
    exe(&local);
    let fake = FakeRunner::new(vec![FakeRunner::ok("")]);
    let out = w.run(new(&w), &fake).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(
        fake.argvs(),
        [expected_argv(&w, &local.to_string_lossy(), &[])]
    );
}

#[tokio::test]
async fn home_local_bin_wins_over_the_fixed_path() {
    let w = World::new();
    let local = w.home.path().join(".local/bin/claude");
    exe(&local);
    let fake = FakeRunner::new(vec![FakeRunner::ok("")]);
    w.run(new(&w), &fake).await;
    assert_eq!(
        fake.argvs(),
        [expected_argv(&w, &local.to_string_lossy(), &[])]
    );
}

#[tokio::test]
async fn missing_claude_gives_the_fixed_error_without_launching() {
    let w = World::with(&["systemd-run", "gnome-terminal"]);
    w.session(&w.folder, &uuid(1), &World::message("x"), secs(60));
    for action in [new(&w), cont(&w), resume(&w, &uuid(1))] {
        let label = format!("{action:?}");
        let fake = FakeRunner::new(vec![FakeRunner::ok("")]);
        let out = w.run(action, &fake).await;
        assert_eq!(out.outcome, Outcome::Error, "{label}: {}", out.content);
        assert_eq!(
            out.content, "no está claude en el sistema (Claude Code)",
            "{label}"
        );
        assert_nothing_launched(&fake);
    }
}

#[tokio::test]
async fn missing_gnome_terminal_or_systemd_run_does_not_launch() {
    for (present, missing) in [
        (["systemd-run", "claude"], "gnome-terminal"),
        (["gnome-terminal", "claude"], "systemd-run"),
    ] {
        let w = World::with(&present);
        let fake = FakeRunner::new(vec![FakeRunner::ok("")]);
        let out = w.run(new(&w), &fake).await;
        assert_eq!(out.outcome, Outcome::Error, "{missing}: {}", out.content);
        assert!(
            out.content
                .contains(&format!("no está {missing} en el sistema")),
            "{missing}: {}",
            out.content
        );
        assert_nothing_launched(&fake);
    }
}

// ---- la carpeta ----

#[tokio::test]
async fn a_folder_that_is_missing_or_not_a_directory_gives_an_error_without_launching() {
    let w = World::new();
    let file = w.home.path().join("archivo");
    fs::write(&file, "x").expect("archivo");
    for folder in [w.home.path().join("no-existe"), file] {
        let makers: [fn(FolderRef) -> ClaudeAction; 3] = [
            |f| ClaudeAction::New { folder: f },
            |f| ClaudeAction::Continue { folder: f },
            |f| ClaudeAction::Resume {
                folder: f,
                session_id: "00000001-0000-4000-8000-000000000001".to_owned(),
            },
        ];
        for make in makers {
            let action = make(FolderRef::Path(folder.clone()));
            let label = format!("{action:?}");
            let fake = FakeRunner::new(vec![FakeRunner::ok("")]);
            let out = w.run(action, &fake).await;
            assert_eq!(out.outcome, Outcome::Error, "{label}: {}", out.content);
            assert_eq!(
                out.content, "la carpeta no existe o no es una carpeta; no se ejecutó",
                "{label}"
            );
            assert_nothing_launched(&fake);
        }
    }
}

// ---- resume: el id ----

#[tokio::test]
async fn resume_with_a_bad_or_foreign_id_fails_without_launching() {
    let w = World::new();
    let other = w.home.path().join("otra");
    fs::create_dir(&other).expect("otra carpeta");
    // Existe, pero en la carpeta de otro proyecto.
    let foreign = uuid(2);
    w.session(&other, &foreign, &World::message("x"), secs(60));
    // Un enlace y una carpeta con nombre de sesión no son archivos regulares.
    let dir = w.sessions(&w.folder);
    fs::create_dir_all(&dir).expect("carpeta de sesiones");
    let target = w.session(&other, &uuid(3), &World::message("x"), secs(60));
    symlink(&target, dir.join(format!("{}.jsonl", uuid(3)))).expect("enlace");
    fs::create_dir(dir.join(format!("{}.jsonl", uuid(4)))).expect("carpeta");

    let shape = "identificador de sesión no válido; no se ejecutó";
    let missing = "esa sesión no existe en esa carpeta; no se ejecutó";
    let (linked, dir_named, absent) = (uuid(3), uuid(4), uuid(5));
    let cases = [
        ("abc", shape),
        ("", shape),
        ("--help", shape),
        ("-0000000-0000-4000-8000-000000000001", shape),
        ("../../otra/00000002-0000-4000-8000-000000000002", shape),
        (foreign.as_str(), missing),
        (linked.as_str(), missing),
        (dir_named.as_str(), missing),
        (absent.as_str(), missing),
    ];
    for (id, text) in cases {
        let fake = FakeRunner::new(vec![FakeRunner::ok("")]);
        let out = w.run(resume(&w, id), &fake).await;
        assert_eq!(out.outcome, Outcome::NotExecuted, "{id:?}: {}", out.content);
        assert_eq!(out.content, text, "{id:?}");
        assert_nothing_launched(&fake);
    }
}

// ---- continue sin sesiones ----

#[tokio::test]
async fn continue_without_sessions_says_so_and_does_not_launch() {
    let w = World::new();
    let text = "no hay sesiones anteriores en esa carpeta; puedo abrir una nueva";
    // Sin carpeta de sesiones, con la carpeta vacía y con solo lo que no es una sesión.
    for prepare in [0, 1, 2] {
        let dir = w.sessions(&w.folder);
        if prepare >= 1 {
            fs::create_dir_all(&dir).expect("carpeta de sesiones");
        }
        if prepare == 2 {
            fs::write(dir.join("notas.txt"), "x").expect("archivo");
            fs::write(dir.join("no-es-uuid.jsonl"), "x").expect("archivo");
        }
        let fake = FakeRunner::new(vec![FakeRunner::ok("")]);
        let out = w.run(cont(&w), &fake).await;
        assert_eq!(
            out.outcome,
            Outcome::NotExecuted,
            "{prepare}: {}",
            out.content
        );
        assert_eq!(out.content, text, "{prepare}");
        assert_nothing_launched(&fake);
    }
}

// ---- list_sessions ----

#[tokio::test]
async fn list_sessions_shows_the_ten_most_recent_newest_first_with_their_id() {
    let w = World::new();
    // Ids que no siguen el orden de las fechas, para que ordenar por nombre no pase la prueba.
    let ids: Vec<String> = (0..12).map(|i| uuid((i * 5) % 12 + 1)).collect();
    for (i, id) in ids.iter().enumerate() {
        let age = secs(i as u64 * 600 + 30);
        w.session(&w.folder, id, &World::message(&format!("mensaje {i}")), age);
    }
    let fake = FakeRunner::new(vec![]);
    let out = w.run(list(&w), &fake).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    let ages = [
        "hace un momento",
        "hace 10 min",
        "hace 20 min",
        "hace 30 min",
        "hace 40 min",
        "hace 50 min",
        "hace 1 h",
        "hace 1 h",
        "hace 1 h",
        "hace 1 h",
    ];
    let mut expected: Vec<String> = (0..10)
        .map(|i| format!("{} · {} · mensaje {i}", ids[i], ages[i]))
        .collect();
    // G2 de F2, SF B1: las 2 que no caben se cuentan.
    expected.push("(y 2 más)".to_owned());
    assert_eq!(out.content.lines().collect::<Vec<_>>(), expected);
    assert_nothing_launched(&fake);
}

#[tokio::test]
async fn the_title_is_the_first_user_message_or_no_title() {
    let w = World::new();
    for (n, file) in [
        (1, "simple_text.jsonl"),
        (2, "content_blocks.jsonl"),
        (3, "meta_and_wrappers.jsonl"),
        (4, "malformed_line.jsonl"),
        (5, "no_user.jsonl"),
        (6, "truncated_tail.jsonl"),
    ] {
        w.session(
            &w.folder,
            &uuid(n),
            &fixture(file),
            secs(u64::from(n) * 600),
        );
    }
    let out = w.run(list(&w), &FakeRunner::new(vec![])).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    let titles: Vec<&str> = out
        .content
        .lines()
        .map(|l| l.rsplit(" · ").next().expect("título"))
        .collect();
    assert_eq!(
        titles,
        [
            "Arregla el fallo del login en la API",
            "Revisa el README y la licencia",
            "Esta es la pregunta real",
            "Tras las líneas rotas",
            "(sin título)",
            "(sin título)",
        ]
    );
}

#[tokio::test]
async fn the_title_hides_secrets_and_has_no_control_or_bidi_or_line_breaks() {
    let w = World::new();
    w.session(
        &w.folder,
        &uuid(1),
        &fixture("hidden_token_and_control.jsonl"),
        secs(60),
    );
    let out = w.run(list(&w), &FakeRunner::new(vec![])).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(out.content.lines().count(), 1, "{:?}", out.content);
    assert!(out.content.contains("token=***"), "{:?}", out.content);
    assert!(!out.content.contains("abc123"), "{:?}", out.content);
    assert!(
        !out.content.chars().any(dayana_common::is_control_or_bidi),
        "{:?}",
        out.content
    );
}

#[tokio::test]
async fn the_title_is_at_most_120_characters() {
    let w = World::new();
    w.session(
        &w.folder,
        &uuid(1),
        &World::message(&"a".repeat(300)),
        secs(60),
    );
    let out = w.run(list(&w), &FakeRunner::new(vec![])).await;
    assert!(out.content.ends_with(&"a".repeat(120)), "{}", out.content);
    assert!(!out.content.contains(&"a".repeat(121)), "{}", out.content);
}

#[tokio::test]
async fn a_folder_without_its_encoded_directory_has_no_sessions_and_never_lists_projects() {
    let w = World::new();
    // Hay sesiones de otro proyecto: no deben aparecer.
    let other = w.home.path().join("otra");
    let other_id = uuid(9);
    w.session(&other, &other_id, &World::message("ajena"), secs(60));
    let out = w.run(list(&w), &FakeRunner::new(vec![])).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(out.content, NO_SESSIONS);
    assert!(!out.content.contains(&other_id));
}

#[tokio::test]
async fn without_a_claude_directory_at_all_there_are_no_sessions() {
    let w = World::new();
    let out = w.run(list(&w), &FakeRunner::new(vec![])).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(out.content, NO_SESSIONS);
}

#[tokio::test]
async fn an_existing_but_empty_sessions_directory_has_no_sessions() {
    let w = World::new();
    fs::create_dir_all(w.sessions(&w.folder)).expect("carpeta de sesiones");
    let out = w.run(list(&w), &FakeRunner::new(vec![])).await;
    assert_eq!(out.content, NO_SESSIONS);
}

#[tokio::test]
async fn links_and_non_regular_entries_are_ignored() {
    let w = World::new();
    let real = uuid(1);
    w.session(&w.folder, &real, &World::message("la buena"), secs(600));
    let dir = w.sessions(&w.folder);
    // Un enlace con nombre de sesión, apuntando a una sesión de verdad de otra carpeta.
    let other = w.home.path().join("otra");
    let target = w.session(&other, &uuid(2), &World::message("por enlace"), secs(60));
    symlink(&target, dir.join(format!("{}.jsonl", uuid(2)))).expect("enlace");
    // Un enlace roto, una carpeta y nombres que no son `<uuid>.jsonl`.
    symlink("/no/existe", dir.join(format!("{}.jsonl", uuid(3)))).expect("enlace roto");
    fs::create_dir(dir.join(format!("{}.jsonl", uuid(4)))).expect("carpeta");
    fs::write(dir.join("notas.txt"), World::message("no")).expect("archivo");
    fs::write(dir.join("no-es-uuid.jsonl"), World::message("no")).expect("archivo");
    fs::write(
        dir.join(format!("{}.jsonl.bak", uuid(5))),
        World::message("no"),
    )
    .expect("archivo");
    fs::write(dir.join(uuid(6)), World::message("no")).expect("archivo");
    let out = w.run(list(&w), &FakeRunner::new(vec![])).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(out.content.lines().count(), 1, "{}", out.content);
    assert!(out.content.starts_with(&real), "{}", out.content);
    assert!(out.content.ends_with("la buena"), "{}", out.content);
}

#[tokio::test]
async fn only_the_first_64_kib_of_each_file_are_read() {
    let w = World::new();
    let filler = |len: usize| {
        let (head, tail) = ("{\"type\":\"summary\",\"summary\":\"", "\"}\n");
        format!("{head}{}{tail}", "x".repeat(len - head.len() - tail.len()))
    };
    // Mensaje real tras un primer renglón de 70 KB, que ya pasa del tope.
    let mut far = filler(70_000).into_bytes();
    far.extend(World::message("lejos"));
    // Mensaje que empieza antes del tope y lo cruza: la línea queda cortada y se ignora.
    let mut straddling = filler(65_500).into_bytes();
    straddling.extend(World::message(&"y".repeat(200)));
    // Mensaje al principio, seguido de mucho relleno: se lee entero.
    let mut near = World::message("cerca");
    near.extend(filler(2_000_000).into_bytes());
    w.session(&w.folder, &uuid(1), &far, secs(100));
    w.session(&w.folder, &uuid(2), &straddling, secs(200));
    w.session(&w.folder, &uuid(3), &near, secs(300));
    let out = w.run(list(&w), &FakeRunner::new(vec![])).await;
    let titles: Vec<&str> = out
        .content
        .lines()
        .map(|l| l.rsplit(" · ").next().expect("título"))
        .collect();
    assert_eq!(titles, ["(sin título)", "(sin título)", "cerca"]);
}

#[tokio::test]
async fn list_sessions_does_not_need_any_program() {
    let w = World::with(&[]);
    w.session(&w.folder, &uuid(1), &World::message("hola"), secs(60));
    let fake = FakeRunner::new(vec![]);
    let out = w.run(list(&w), &fake).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_nothing_launched(&fake);
}

// ---- plazo, cancelación y fallos ----

#[tokio::test]
async fn a_timeout_may_have_landed() {
    let w = World::new();
    let timed_out = CmdOutput {
        timed_out: true,
        exit_code: None,
        signal: Some(9),
        stderr: b"SECRETO-DEL-STDERR".to_vec(),
        ..FakeRunner::ok("")
    };
    let fake = FakeRunner::new(vec![timed_out]);
    let out = w.run(new(&w), &fake).await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert_eq!(out.content, UNCONFIRMED);
    assert_eq!(fake.calls().len(), 1);
}

#[tokio::test]
async fn a_failed_launch_is_a_fixed_text_without_the_programs_output() {
    let w = World::new();
    let failed = CmdOutput {
        exit_code: Some(1),
        stderr: b"SECRETO-DEL-STDERR".to_vec(),
        ..FakeRunner::ok("SECRETO-DEL-STDOUT")
    };
    let not_launched = CmdOutput {
        launch_error: Some("SECRETO-DEL-LANZAMIENTO".to_owned()),
        exit_code: None,
        ..FakeRunner::ok("")
    };
    for output in [failed, not_launched] {
        let fake = FakeRunner::new(vec![output]);
        let out = w.run(new(&w), &fake).await;
        assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
        assert_eq!(out.content, "no se pudo abrir Claude Code");
    }
}

#[tokio::test]
async fn a_cancelled_token_launches_nothing() {
    let w = World::new();
    let fake = FakeRunner::new(vec![FakeRunner::ok("")]);
    let cancel = CancellationToken::new();
    cancel.cancel();
    let out = w.run_with(new(&w), &fake, &cancel).await;
    assert_eq!(out.outcome, Outcome::Cancelled, "{}", out.content);
    assert_nothing_launched(&fake);
}

#[tokio::test]
async fn cancelling_while_it_runs_says_the_order_may_have_landed() {
    let w = World::new();
    let cancelled = CmdOutput {
        cancelled: true,
        exit_code: None,
        ..FakeRunner::ok("")
    };
    let fake = FakeRunner::new(vec![cancelled]);
    let out = w.run(new(&w), &fake).await;
    assert_eq!(out.outcome, Outcome::Cancelled, "{}", out.content);
    assert_eq!(out.content, "cancelado; la orden pudo llegar a ejecutarse");
}

// ---- aprobación ----

#[tokio::test]
async fn with_taint_nothing_launches_without_approval() {
    let w = World::new();
    w.session(&w.folder, &uuid(1), &World::message("x"), secs(60));
    let tainted = env(w.home.path(), true);
    for action in [new(&w), cont(&w), resume(&w, &uuid(1))] {
        let label = format!("{action:?}");
        let a = Action::ClaudeCode(action);
        // Sin pregunta o con un «no»: ni siquiera se obtiene una `Authorized` que ejecutar.
        assert!(
            matches!(authorize(a.clone(), &tainted, None), Err(Denied::NotAsked)),
            "{label}"
        );
        assert!(
            matches!(
                authorize(a.clone(), &tainted, Some(Decision::Rejected)),
                Err(Denied::Rejected)
            ),
            "{label}"
        );
        // Aprobada, se lanza una vez.
        let fake = FakeRunner::new(vec![FakeRunner::ok("")]);
        let ok = authorize(a, &tainted, Some(approved())).expect("autorizada");
        let out = w
            .run_auth(&ok, &fake, &CancellationToken::new(), &daemon_env)
            .await;
        assert_eq!(out.outcome, Outcome::Ok, "{label}: {}", out.content);
        assert_eq!(fake.calls().len(), 1, "{label}");
    }
}

#[tokio::test]
async fn the_executor_dispatches_claude_code_actions() {
    let w = World::new();
    w.session(&w.folder, &uuid(1), &World::message("hola"), secs(60));
    let fake = FakeRunner::new(vec![FakeRunner::ok("")]);
    // Con los programas falsos: no depende de lo instalado en esta máquina.
    let ex = Executor::new(fake.clone()).with_claude_dirs(vec![w.bin.path().to_path_buf()]);
    let cancel = CancellationToken::new();
    let out = ex
        .run(auth(Action::ClaudeCode(list(&w)), &w.env()), &cancel)
        .await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert!(out.content.starts_with(&uuid(1)), "{}", out.content);
    assert_nothing_launched(&fake);
    let out = ex
        .run(auth(Action::ClaudeCode(new(&w)), &w.env()), &cancel)
        .await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(out.content, OPENED);
    assert_eq!(fake.argvs(), [expected_argv(&w, &w.bin("claude"), &[])]);
}

// ---- resolve: un nombre de carpeta (D1) ----

fn named(name: &str) -> Action {
    Action::ClaudeCode(ClaudeAction::New {
        folder: FolderRef::Name(name.to_owned()),
    })
}

fn at(path: &Path) -> Action {
    Action::ClaudeCode(ClaudeAction::New {
        folder: FolderRef::Path(path.to_path_buf()),
    })
}

fn tree(paths: &[&str]) -> TempDir {
    let home = TempDir::new().expect("tempdir");
    for p in paths {
        fs::create_dir_all(home.path().join(p)).expect("crear carpetas");
    }
    home
}

fn refused(r: Result<Action, PrepareError>) -> String {
    match r {
        Err(PrepareError::Refused(text)) => text,
        other => panic!("debía ser un rechazo y fue {other:?}"),
    }
}

#[test]
fn a_unique_name_resolves_to_its_path_at_any_allowed_depth() {
    let home = tree(&["Proyecto", "Documentos/Proyecto Dayana", "a/b/c/profundo"]);
    let env = env(home.path(), false);
    for (name, rel) in [
        ("Proyecto", "Proyecto"),
        ("Proyecto Dayana", "Documentos/Proyecto Dayana"),
        ("profundo", "a/b/c/profundo"),
    ] {
        assert_eq!(
            resolve(named(name), &env),
            Ok(at(&home.path().join(rel))),
            "{name}"
        );
    }
}

#[test]
fn the_other_claude_actions_keep_their_shape_when_resolved() {
    let home = tree(&["Proyecto"]);
    let env = env(home.path(), false);
    let path = FolderRef::Path(home.path().join("Proyecto"));
    let name = || FolderRef::Name("Proyecto".to_owned());
    let id = uuid(1);
    for (given, expected) in [
        (
            ClaudeAction::Continue { folder: name() },
            ClaudeAction::Continue {
                folder: path.clone(),
            },
        ),
        (
            ClaudeAction::Resume {
                folder: name(),
                session_id: id.clone(),
            },
            ClaudeAction::Resume {
                folder: path.clone(),
                session_id: id.clone(),
            },
        ),
        (
            ClaudeAction::ListSessions { folder: name() },
            ClaudeAction::ListSessions {
                folder: path.clone(),
            },
        ),
    ] {
        assert_eq!(
            resolve(Action::ClaudeCode(given), &env),
            Ok(Action::ClaudeCode(expected))
        );
    }
}

#[test]
fn names_match_exactly_without_distinguishing_case() {
    let home = tree(&["Proyecto Dayana", "Proyecto Dayana 2"]);
    let env = env(home.path(), false);
    let want = Ok(at(&home.path().join("Proyecto Dayana")));
    assert_eq!(resolve(named("proyecto dayana"), &env), want);
    assert_eq!(resolve(named("PROYECTO DAYANA"), &env), want);
    // Una parte del nombre no basta.
    let text = refused(resolve(named("Proyecto"), &env));
    assert!(text.contains("Proyecto"), "{text}");
}

#[test]
fn no_match_is_an_error_that_names_what_was_asked() {
    let home = tree(&["otra"]);
    let text = refused(resolve(named("Inexistente"), &env(home.path(), false)));
    assert!(text.contains("ninguna"), "{text}");
    assert!(text.contains("Inexistente"), "{text}");
}

#[test]
fn several_matches_list_the_candidates_up_to_five() {
    let home = tree(&["uno/proj", "dos/proj"]);
    let text = refused(resolve(named("proj"), &env(home.path(), false)));
    assert!(text.contains("varias"), "{text}");
    for rel in ["uno/proj", "dos/proj"] {
        assert!(
            text.contains(&home.path().join(rel).to_string_lossy().into_owned()),
            "{text}"
        );
    }
    let many: Vec<String> = (1..=7).map(|n| format!("d{n}/proj")).collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    let home = tree(&many);
    let text = refused(resolve(named("proj"), &env(home.path(), false)));
    let shown = text.matches(home.path().to_string_lossy().as_ref()).count();
    assert_eq!(shown, 5, "{text}");
}

#[test]
fn depth_four_is_found_and_depth_five_is_not() {
    let home = tree(&["a/b/c/cuatro", "a/b/c/d/cinco"]);
    let env = env(home.path(), false);
    assert_eq!(
        resolve(named("cuatro"), &env),
        Ok(at(&home.path().join("a/b/c/cuatro")))
    );
    let text = refused(resolve(named("cinco"), &env));
    assert!(text.contains("cinco"), "{text}");
}

#[test]
fn hidden_directories_are_neither_entered_nor_matched() {
    let home = tree(&[
        ".oculta/proj",
        "visible/.proj",
        ".config/gcloud/proj",
        ".ssh/proj",
    ]);
    let env = env(home.path(), false);
    for name in ["proj", ".proj", ".oculta"] {
        let text = refused(resolve(named(name), &env));
        assert!(text.contains(name), "{name}: {text}");
    }
}

#[test]
fn protected_directories_that_are_not_hidden_are_neither_entered_nor_matched() {
    // `credentials` pide confirmación por su nombre (CC-09.9) aunque no sea oculta: lo que no es
    // `Free` ni sale ni se recorre (D1, D10).
    let home = tree(&["credentials/proj", "otra/credentials"]);
    let env = env(home.path(), false);
    for name in ["proj", "credentials"] {
        let text = refused(resolve(named(name), &env));
        assert!(text.contains("ninguna"), "{name}: {text}");
    }
}

#[test]
fn links_and_plain_files_are_not_followed_or_matched() {
    let home = tree(&["real/proj", "otro/dentro"]);
    let outside = tree(&["proj"]);
    // Un enlace a una carpeta de fuera con el nombre buscado dentro, y un enlace llamado como el nombre.
    symlink(outside.path(), home.path().join("enlace")).expect("enlace");
    symlink(home.path().join("otro/dentro"), home.path().join("cuelga")).expect("enlace");
    fs::write(home.path().join("archivo"), "x").expect("archivo");
    let env = env(home.path(), false);
    // `proj` solo se encuentra por su ruta real, no por el enlace de fuera.
    assert_eq!(
        resolve(named("proj"), &env),
        Ok(at(&home.path().join("real/proj")))
    );
    // `cuelga` es un enlace a una carpeta: no cuenta. `archivo` no es carpeta.
    for name in ["cuelga", "enlace", "archivo"] {
        refused(resolve(named(name), &env));
    }
}

#[test]
fn a_path_or_another_action_passes_through_unchanged() {
    let home = tree(&["Proyecto"]);
    let env = env(home.path(), false);
    // No toca el disco con una ruta: ni siquiera tiene que existir.
    let gone = at(Path::new("/no/existe/para-nada"));
    assert_eq!(resolve(gone.clone(), &env), Ok(gone));
    let other = Action::Fs(FsAction::Read {
        path: PathBuf::from("/srv/a"),
    });
    assert_eq!(resolve(other.clone(), &env), Ok(other));
}

#[test]
fn an_invalid_name_built_by_hand_is_refused_not_searched() {
    let home = tree(&["a/b", "proj"]);
    let env = env(home.path(), false);
    let long = "a".repeat(256);
    for bad in [
        "",
        "  ",
        ".",
        "..",
        "a/b",
        "../proj",
        "a\nb",
        "a\u{202E}b",
        long.as_str(),
    ] {
        assert!(resolve(named(bad), &env).is_err(), "{bad:?}");
    }
}

// ---- ronda 1 de la G2 ----

// SF M2 / R M3: un enlace o un archivo en lugar de la carpeta de sesiones no se sigue ni se lee.
#[tokio::test]
async fn a_sessions_directory_that_is_a_link_or_a_file_is_an_error_and_is_not_read() {
    let w = World::new();
    let other = w.home.path().join("otra");
    fs::create_dir(&other).expect("otra carpeta");
    // El destino tiene una sesión de verdad: seguir el enlace la listaría o la reanudaría.
    let foreign = uuid(1);
    let target = w.session(&other, &foreign, &World::message("ajena"), secs(60));
    let target_dir = target
        .parent()
        .expect("carpeta de sesiones ajena")
        .to_path_buf();
    let mine = w.sessions(&w.folder);
    for as_link in [true, false] {
        if as_link {
            symlink(&target_dir, &mine).expect("enlace");
        } else {
            fs::write(&mine, "x").expect("archivo");
        }
        let out = w.run(list(&w), &FakeRunner::new(vec![])).await;
        assert_eq!(out.outcome, Outcome::Error, "{as_link}: {}", out.content);
        assert_eq!(out.content, NOT_DIR, "{as_link}");
        for action in [cont(&w), resume(&w, &foreign)] {
            let label = format!("{as_link} {action:?}");
            let fake = FakeRunner::new(vec![FakeRunner::ok("")]);
            let out = w.run(action, &fake).await;
            assert_eq!(out.outcome, Outcome::Error, "{label}: {}", out.content);
            assert_eq!(out.content, format!("{NOT_DIR}; no se ejecutó"), "{label}");
            assert_nothing_launched(&fake);
        }
        fs::remove_file(&mine).expect("quitar el enlace o el archivo");
    }
}

// PT M3 y M-1: con 1 000 entradas se mira todo; con 1 001 se lista lo visto y se avisa.
#[tokio::test]
async fn the_sessions_cap_starts_at_entry_1001_and_then_says_so() {
    let w = World::new();
    for n in 1..=1000 {
        w.session(&w.folder, &uuid(n), b"", secs(60 + u64::from(n)));
    }
    let out = w.run(list(&w), &FakeRunner::new(vec![])).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    let lines: Vec<&str> = out.content.lines().collect();
    // Las 10 y el resto contado (G2 de F2, SF B1).
    assert_eq!(lines.len(), 11, "{}", out.content);
    assert_eq!(lines[10], "(y 990 más)");
    assert!(!out.content.contains(CAPPED_LINE), "{}", out.content);
    w.session(&w.folder, &uuid(1001), b"", secs(60));
    let out = w.run(list(&w), &FakeRunner::new(vec![])).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    let lines: Vec<&str> = out.content.lines().collect();
    assert_eq!(lines.len(), 12, "{}", out.content);
    // De las vistas; las que no se miraron las cubre el aviso del tope.
    assert_eq!(lines[10], "(y 990 más)");
    assert_eq!(lines[11], CAPPED_LINE);
}

// SF M1: el tope sin ninguna sesión vista no es «no hay sesiones», ni en `list` ni en `continue`.
#[tokio::test]
async fn the_cap_without_any_session_seen_is_not_no_sessions() {
    let w = World::new();
    let dir = w.sessions(&w.folder);
    fs::create_dir_all(&dir).expect("carpeta de sesiones");
    for n in 0..1100 {
        fs::write(dir.join(format!("nota{n}.txt")), "x").expect("archivo");
    }
    let out = w.run(list(&w), &FakeRunner::new(vec![])).await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert!(out.content.contains("1000 entradas"), "{}", out.content);
    assert_ne!(out.content, NO_SESSIONS);
    let fake = FakeRunner::new(vec![FakeRunner::ok("")]);
    let out = w.run(cont(&w), &fake).await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert!(out.content.contains("1000 entradas"), "{}", out.content);
    assert!(out.content.ends_with("; no se ejecutó"), "{}", out.content);
    assert_nothing_launched(&fake);
}

// SF M1: si no se pudo mirar ninguna sesión, es un error, y `continue` no lanza nada.
#[tokio::test]
async fn sessions_that_cannot_be_looked_at_are_an_error_not_no_sessions() {
    if is_root() {
        return;
    }
    let w = World::new();
    w.session(&w.folder, &uuid(1), &World::message("hola"), secs(60));
    let dir = w.sessions(&w.folder);
    // Se lee la lista de nombres, pero sin `x` no se puede mirar ninguno.
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o444)).expect("permisos");
    let listed = w.run(list(&w), &FakeRunner::new(vec![])).await;
    let fake = FakeRunner::new(vec![FakeRunner::ok("")]);
    let continued = w.run(cont(&w), &fake).await;
    let resumed = w.run(resume(&w, &uuid(1)), &fake).await;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).expect("permisos");
    assert_eq!(listed.outcome, Outcome::Error, "{}", listed.content);
    assert_eq!(listed.content, SESSIONS_FAILED);
    assert_eq!(continued.outcome, Outcome::Error, "{}", continued.content);
    assert_eq!(
        continued.content,
        format!("{SESSIONS_FAILED}; no se ejecutó")
    );
    // No es «esa sesión no existe»: no se pudo mirar (PT M-2).
    assert_eq!(resumed.outcome, Outcome::Error, "{}", resumed.content);
    assert_eq!(resumed.content, format!("{SESSIONS_FAILED}; no se ejecutó"));
    assert_nothing_launched(&fake);
}

// PT B: una sesión ilegible lo dice y las demás se siguen listando.
#[tokio::test]
async fn an_unreadable_session_says_so_and_the_others_are_still_listed() {
    if is_root() {
        return;
    }
    let w = World::new();
    w.session(&w.folder, &uuid(1), &World::message("se lee"), secs(60));
    let locked = w.session(&w.folder, &uuid(2), &World::message("no"), secs(600));
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).expect("permisos");
    let out = w.run(list(&w), &FakeRunner::new(vec![])).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(
        out.content.lines().collect::<Vec<_>>(),
        [
            format!("{} · hace 1 min · se lee", uuid(1)),
            format!("{} · hace 10 min · (no se pudo leer)", uuid(2)),
        ]
    );
}

// PT B: un nombre que no es UTF-8 no coincide, pero se baja por él; en las sesiones, se ignora.
#[test]
fn folders_whose_names_are_not_utf8_are_walked_but_never_matched() {
    let home = tree(&["real/proj"]);
    let odd = home.path().join(OsStr::from_bytes(b"ra\xffro"));
    fs::create_dir_all(odd.join("dentro")).expect("carpeta con nombre no UTF-8");
    let env = env(home.path(), false);
    assert_eq!(
        resolve(named("proj"), &env),
        Ok(at(&home.path().join("real/proj")))
    );
    assert_eq!(resolve(named("dentro"), &env), Ok(at(&odd.join("dentro"))));
}

#[tokio::test]
async fn session_files_whose_names_are_not_utf8_are_ignored() {
    let w = World::new();
    w.session(&w.folder, &uuid(1), &World::message("la buena"), secs(60));
    let dir = w.sessions(&w.folder);
    fs::write(
        dir.join(OsStr::from_bytes(b"\xff\xfe.jsonl")),
        World::message("no"),
    )
    .expect("archivo con nombre no UTF-8");
    let out = w.run(list(&w), &FakeRunner::new(vec![])).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(out.content.lines().count(), 1, "{}", out.content);
    assert!(out.content.ends_with("la buena"), "{}", out.content);
}

// SF A1 con carpetas ilegibles: un único acierto así no vale como el único.
#[test]
fn a_single_match_with_an_unreadable_folder_is_not_taken_as_the_only_one() {
    if is_root() {
        return;
    }
    let home = tree(&["proj", "cerrada"]);
    let closed = home.path().join("cerrada");
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).expect("permisos");
    let r = resolve(named("proj"), &env(home.path(), false));
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o755)).expect("permisos");
    let text = refused(r);
    let candidate = home.path().join("proj").to_string_lossy().into_owned();
    assert!(text.contains(&candidate), "{text}");
    assert!(text.contains("1 carpeta no se pudo leer"), "{text}");
    assert!(text.contains("di la ruta completa"), "{text}");
}

// PT M4 y M5: `HOME` sale de la política, no del entorno, y lo que no está en la lista no pasa
// aunque el demonio lo tenga.
#[tokio::test]
async fn the_terminal_env_has_home_from_the_policy_and_nothing_outside_the_list() {
    let w = World::new();
    let a = auth(Action::ClaudeCode(new(&w)), &w.env());
    let everything = |name: &str| -> Result<String, VarError> {
        match name {
            "LANG" => Err(VarError::NotUnicode("\u{FFFD}".into())),
            _ => Ok(format!("valor-de-{name}")),
        }
    };
    let fake = FakeRunner::new(vec![FakeRunner::ok("")]);
    let out = w
        .run_auth(&a, &fake, &CancellationToken::new(), &everything)
        .await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    let CmdEnv::Clean(vars) = fake.calls()[0].env.clone();
    let home = w.home.path().to_string_lossy().into_owned();
    let want: Vec<(String, String)> = [
        ("HOME", home.as_str()),
        ("PATH", "valor-de-PATH"),
        ("XDG_RUNTIME_DIR", "valor-de-XDG_RUNTIME_DIR"),
        ("WAYLAND_DISPLAY", "valor-de-WAYLAND_DISPLAY"),
        ("DISPLAY", "valor-de-DISPLAY"),
        (
            "DBUS_SESSION_BUS_ADDRESS",
            "valor-de-DBUS_SESSION_BUS_ADDRESS",
        ),
    ]
    .iter()
    .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
    .collect();
    assert_eq!(vars, want);
    for bad in ["LD_PRELOAD", "ANTHROPIC_API_KEY", "TERM"] {
        assert!(vars.iter().all(|(k, _)| k != bad), "{bad}");
    }
    // Sin nada en el demonio: `HOME` de la política y el `PATH` del sistema.
    let fake = FakeRunner::new(vec![FakeRunner::ok("")]);
    let a = auth(Action::ClaudeCode(new(&w)), &w.env());
    let nothing = |_: &str| -> Result<String, VarError> { Err(VarError::NotPresent) };
    w.run_auth(&a, &fake, &CancellationToken::new(), &nothing)
        .await;
    let CmdEnv::Clean(vars) = fake.calls()[0].env.clone();
    assert_eq!(
        vars,
        [
            ("HOME".to_owned(), home),
            ("PATH".to_owned(), SYSTEM_PATH.join(":"))
        ]
    );
}

// SEC B1: la carpeta se vuelve a clasificar justo antes de lanzar.
#[tokio::test]
async fn a_folder_that_becomes_a_link_to_a_protected_one_is_not_launched_without_approval() {
    let w = World::new();
    let ssh = w.home.path().join(".ssh");
    fs::create_dir(&ssh).expect(".ssh");
    // Libre y sin aprobación al autorizar…
    let a = auth(Action::ClaudeCode(new(&w)), &w.env());
    assert!(a.approval().is_none());
    // …y cambiada después por un enlace a `~/.ssh`.
    fs::remove_dir(&w.folder).expect("quitar la carpeta");
    symlink(&ssh, &w.folder).expect("enlace");
    let fake = FakeRunner::new(vec![FakeRunner::ok("")]);
    let out = w
        .run_auth(&a, &fake, &CancellationToken::new(), &daemon_env)
        .await;
    assert_eq!(out.outcome, Outcome::NotExecuted, "{}", out.content);
    assert_eq!(out.content, FOLDER_CHANGED);
    assert_nothing_launched(&fake);
}

#[tokio::test]
async fn a_folder_that_becomes_a_link_to_a_forbidden_one_is_not_launched_even_if_approved() {
    let w = World::new();
    let gcloud = w.home.path().join(".config/gcloud");
    fs::create_dir_all(&gcloud).expect("gcloud");
    let tainted = env(w.home.path(), true);
    let a = authorize(Action::ClaudeCode(new(&w)), &tainted, Some(approved())).expect("autorizada");
    fs::remove_dir(&w.folder).expect("quitar la carpeta");
    symlink(&gcloud, &w.folder).expect("enlace");
    let fake = FakeRunner::new(vec![FakeRunner::ok("")]);
    let out = w
        .run_auth(&a, &fake, &CancellationToken::new(), &daemon_env)
        .await;
    assert_eq!(out.outcome, Outcome::NotExecuted, "{}", out.content);
    assert_eq!(out.content, FOLDER_CHANGED);
    assert_nothing_launched(&fake);
}

// Ronda 2 (SEC MEDIO): aprobar `External` sobre una carpeta libre no es aprobar `~/.ssh`.
#[tokio::test]
async fn an_external_approval_does_not_cover_a_folder_that_became_protected() {
    let w = World::new();
    let ssh = w.home.path().join(".ssh");
    fs::create_dir(&ssh).expect(".ssh");
    let tainted = env(w.home.path(), true);
    let a = authorize(Action::ClaudeCode(new(&w)), &tainted, Some(approved())).expect("autorizada");
    assert_eq!(a.risk(), Risk::Confirm(Reason::External));
    fs::remove_dir(&w.folder).expect("quitar la carpeta");
    symlink(&ssh, &w.folder).expect("enlace");
    let fake = FakeRunner::new(vec![FakeRunner::ok("")]);
    let out = w
        .run_auth(&a, &fake, &CancellationToken::new(), &daemon_env)
        .await;
    assert_eq!(out.outcome, Outcome::NotExecuted, "{}", out.content);
    assert_eq!(out.content, FOLDER_CHANGED);
    assert_nothing_launched(&fake);
}

// Control: una carpeta que ya era protegida al autorizar, y se aprobó así, sí se lanza.
#[tokio::test]
async fn a_folder_that_was_already_protected_when_approved_is_launched() {
    let w = World::new();
    let ssh = w.home.path().join(".ssh");
    fs::create_dir(&ssh).expect(".ssh");
    // Por su ruta real, sin enlaces: es la que verá el usuario en la ventana (SEC B5).
    let ssh = fs::canonicalize(&ssh).expect("ruta real");
    for tainted in [false, true] {
        let policy = env(w.home.path(), tainted);
        let asked = ClaudeAction::New {
            folder: FolderRef::Path(ssh.clone()),
        };
        let a =
            authorize(Action::ClaudeCode(asked), &policy, Some(approved())).expect("autorizada");
        // `worst` de `External` y `ProtectedPath` es `ProtectedPath`.
        assert_eq!(a.risk(), Risk::Confirm(Reason::ProtectedPath), "{tainted}");
        let fake = FakeRunner::new(vec![FakeRunner::ok("")]);
        let out = w
            .run_auth(&a, &fake, &CancellationToken::new(), &daemon_env)
            .await;
        assert_eq!(out.outcome, Outcome::Ok, "{tainted}: {}", out.content);
        assert_eq!(fake.calls().len(), 1, "{tainted}");
    }
}

// G2 de F2 (SEC B5): la ventana enseñó el enlace, no `~/.ssh`. Como en `fs`, esa aprobación no cubre
// la carpeta protegida a la que lleva.
#[tokio::test]
async fn an_approval_through_a_link_to_a_protected_folder_is_not_launched() {
    let w = World::new();
    let ssh = w.home.path().join(".ssh");
    fs::create_dir(&ssh).expect(".ssh");
    fs::remove_dir(&w.folder).expect("quitar la carpeta");
    symlink(&ssh, &w.folder).expect("enlace");
    for tainted in [false, true] {
        let policy = env(w.home.path(), tainted);
        let a =
            authorize(Action::ClaudeCode(new(&w)), &policy, Some(approved())).expect("autorizada");
        assert_eq!(a.risk(), Risk::Confirm(Reason::ProtectedPath), "{tainted}");
        let fake = FakeRunner::new(vec![FakeRunner::ok("")]);
        let out = w
            .run_auth(&a, &fake, &CancellationToken::new(), &daemon_env)
            .await;
        assert_eq!(
            out.outcome,
            Outcome::NotExecuted,
            "{tainted}: {}",
            out.content
        );
        assert_eq!(out.content, FOLDER_CHANGED, "{tainted}");
        assert_nothing_launched(&fake);
    }
}

// Ronda 2 (SEC BAJO): en los candidatos y en el nombre, lo que no se ve pasa a U+FFFD.
#[test]
fn candidates_and_the_name_mark_invisible_characters() {
    let home = tree(&["a\u{200B}b/proj", "c/proj"]);
    let env = env(home.path(), false);
    let text = refused(resolve(named("proj"), &env));
    assert!(text.contains("varias"), "{text}");
    let marked = home
        .path()
        .join("a\u{FFFD}b/proj")
        .to_string_lossy()
        .into_owned();
    assert!(text.contains(&marked), "{text}");
    assert!(!text.contains('\u{200B}'), "{text:?}");
    let text = refused(resolve(named("pro\u{E0041}j"), &env));
    assert!(text.contains("«pro\u{FFFD}j»"), "{text}");
    assert!(!text.contains('\u{E0041}'), "{text:?}");
}
