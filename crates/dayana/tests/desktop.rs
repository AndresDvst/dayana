#![cfg(target_os = "linux")]
#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje
//! F2-U13: escritorio (fondo, webs, apps y portapapeles). Programas falsos en un `TempDir`,
//! `FakeRunner`, carpetas de `.desktop` y `home` también en `TempDir`, y un `lookup` inyectado: nunca
//! se lee `/usr/share` ni el entorno real, ni se lanza `xdg-open`, `gsettings` o `wl-copy` de verdad.

mod common;
// Solo lo usan estas pruebas: fuera de `common/mod.rs` para no romper los demás binarios.
#[path = "common/fake_portal.rs"]
mod fake_portal;
use common::policy_env::env_at;

use std::env::VarError;
use std::fs;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use common::approve;
use common::fake_runner::FakeRunner;
use dayana::agent::Part;
use dayana::alerts::{AlertStore, Level};
use dayana::exec::{CmdEnv, CmdMode, CmdOutput, Executor, ToolOutput};
use dayana::policy::approval::{ApprovedBy, Decision, describe};
use dayana::policy::risk::{PolicyEnv, Reason, Risk};
use dayana::policy::{Authorized, Denied, authorize};
use dayana::tools::desktop::{
    CaptureMeta, PortalError, Rejected, ScreenshotPortal, check_capture, portal_path, read_capture,
    remove_capture, run_in,
};
use dayana::tools::{Action, DesktopAction, FsAction};
use dayana_common::db::Outcome;
use fake_portal::FakePortal;
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;

const ALL_PROGRAMS: [&str; 6] = [
    "systemd-run",
    "xdg-open",
    "gio",
    "gsettings",
    "wl-copy",
    "wl-paste",
];
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01";
const UNCONFIRMED: &str = "no se confirmó; pudo llegar a ejecutarse";
const MAY_HAVE_LANDED: &str = "cancelado; la orden pudo llegar a ejecutarse";
const NOT_LAUNCHED: &str = "cancelado; no se ejecutó";
const BAD_URL: &str = "dirección no válida; no se ejecutó";
const BAD_QUERY: &str = "consulta no válida; no se ejecutó";
const BAD_TEXT: &str = "texto no válido; no se ejecutó";
const NOT_AN_IMAGE: &str =
    "el archivo no es una imagen (PNG, JPEG, WebP, GIF o BMP); no se ejecutó";
const NO_IMAGE: &str = "la imagen no existe o no es un archivo; no se ejecutó";
const IMAGE_CHANGED: &str = "la imagen cambió o es protegida; no se ejecutó. Vuelve a pedirlo";
const DARK_FAILED: &str = "se cambió el fondo del modo claro, pero no el del oscuro";
const NO_TEXT: &str = "el portapapeles no tiene texto";
const EMPTY_CLIPBOARD: &str = "el portapapeles está vacío o no tiene texto";
const NO_APP: &str = "no encontré esa aplicación; no se ejecutó";
const AMBIGUOUS: &str = "hay varias aplicaciones con ese nombre: ";
const NO_APPS: &str = "no hay aplicaciones instaladas";
const NO_APP_UNSURE: &str =
    "no encontré esa aplicación, pero algunas no se pudieron leer; no se ejecutó";
const APPS_FAILED: &str = "no se pudieron leer las aplicaciones instaladas";
const APPS_PARTIAL: &str = "(algunas aplicaciones no se pudieron leer; puede faltar alguna)";
const OPENED_PARTIAL: &str =
    "(algunas aplicaciones no se pudieron leer; puede que hubiera otra con ese nombre)";
const CLIPBOARD_FAILED: &str = "no se pudo leer el portapapeles";
const DARK_UNCONFIRMED: &str =
    "se cambió el fondo del modo claro; el del oscuro no se confirmó y pudo cambiarse";
const DARK_CANCELLED: &str = "cancelado; se cambió el fondo del modo claro, pero no el del oscuro";

/// El entorno del demonio de mentira: con lo peligroso incluido, que no debe pasar.
fn fake_env(name: &str) -> Result<String, VarError> {
    match name {
        "HOME" => Ok("/otro/home".to_owned()),
        "PATH" => Ok("/usr/bin:/bin".to_owned()),
        "LANG" => Ok("es_ES.UTF-8".to_owned()),
        "XDG_RUNTIME_DIR" => Ok("/run/user/1000".to_owned()),
        "WAYLAND_DISPLAY" => Ok("wayland-0".to_owned()),
        "DBUS_SESSION_BUS_ADDRESS" => Ok("unix:path=/run/user/1000/bus".to_owned()),
        "LD_PRELOAD" | "ANTHROPIC_API_KEY" | "TERM" => Ok("peligro".to_owned()),
        _ => Err(VarError::NotPresent),
    }
}

fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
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
    fs::write(path, "#!/bin/sh\nexit 0\n").expect("escribir programa");
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("permisos");
}

fn assert_nothing_launched(fake: &FakeRunner) {
    assert!(fake.calls().is_empty(), "se lanzó algo: {:?}", fake.argvs());
}

fn strings(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|s| (*s).to_owned()).collect()
}

fn url(u: &str) -> DesktopAction {
    DesktopAction::OpenUrl { url: u.to_owned() }
}

fn search(q: &str) -> DesktopAction {
    DesktopAction::WebSearch {
        query: q.to_owned(),
    }
}

fn app(name: &str) -> DesktopAction {
    DesktopAction::OpenApp {
        name: name.to_owned(),
    }
}

fn copy(content: &str) -> DesktopAction {
    DesktopAction::ClipboardWrite {
        content: content.to_owned(),
    }
}

fn wallpaper(path: PathBuf) -> DesktopAction {
    DesktopAction::Wallpaper { path }
}

fn entry(name: &str) -> String {
    format!("[Desktop Entry]\nType=Application\nName={name}\nExec=x\n")
}

/// Una `home`, una carpeta de programas con los seis falsos y dos carpetas de `.desktop`.
struct World {
    home: TempDir,
    bin: TempDir,
    apps: TempDir,
    apps2: TempDir,
}

impl World {
    fn new() -> World {
        World::with(&ALL_PROGRAMS)
    }

    fn with(programs: &[&str]) -> World {
        let bin = TempDir::new().expect("tempdir");
        for p in programs {
            exe(&bin.path().join(p));
        }
        World {
            home: TempDir::new().expect("tempdir"),
            bin,
            apps: TempDir::new().expect("tempdir"),
            apps2: TempDir::new().expect("tempdir"),
        }
    }

    fn env(&self) -> PolicyEnv {
        env(self.home.path(), false)
    }

    fn bin(&self, name: &str) -> String {
        self.bin.path().join(name).to_string_lossy().into_owned()
    }

    fn bins(&self) -> Vec<PathBuf> {
        vec![self.bin.path().to_path_buf()]
    }

    fn app_dirs(&self) -> Vec<PathBuf> {
        vec![
            self.apps.path().to_path_buf(),
            self.apps2.path().to_path_buf(),
        ]
    }

    /// `<dir>/<file>` con ese contenido.
    fn put(dir: &Path, file: &str, content: impl AsRef<[u8]>) -> PathBuf {
        let path = dir.join(file);
        fs::create_dir_all(path.parent().expect("padre")).expect("crear carpeta");
        fs::write(&path, content).expect("escribir archivo");
        path
    }

    /// `<apps>/<file>` con una entrada válida de nombre `name`.
    fn app_file(&self, file: &str, name: &str) -> PathBuf {
        World::put(self.apps.path(), file, entry(name))
    }

    /// Una imagen PNG en la `home`.
    fn png(&self, rel: &str) -> PathBuf {
        World::put(self.home.path(), rel, PNG)
    }

    /// `systemd-run --user --scope --collect --quiet -- <programa> <args…>`.
    fn detached(&self, program: &str, args: &[&str]) -> Vec<String> {
        let mut argv = vec![
            self.bin("systemd-run"),
            "--user".to_owned(),
            "--scope".to_owned(),
            "--collect".to_owned(),
            "--quiet".to_owned(),
            "--".to_owned(),
            self.bin(program),
        ];
        argv.extend(args.iter().map(|a| (*a).to_owned()));
        argv
    }

    async fn run(&self, action: DesktopAction, fake: &FakeRunner) -> ToolOutput {
        self.run_with(action, fake, &CancellationToken::new()).await
    }

    async fn run_with(
        &self,
        action: DesktopAction,
        fake: &FakeRunner,
        cancel: &CancellationToken,
    ) -> ToolOutput {
        let a = auth(Action::Desktop(action), &self.env());
        self.run_auth(&a, fake, cancel).await
    }

    async fn run_auth(
        &self,
        a: &Authorized,
        fake: &FakeRunner,
        cancel: &CancellationToken,
    ) -> ToolOutput {
        run_in(fake, a, cancel, &self.bins(), &self.app_dirs(), &fake_env).await
    }
}

fn oks(n: usize) -> Vec<CmdOutput> {
    (0..n).map(|_| FakeRunner::ok("")).collect()
}

fn timed_out() -> CmdOutput {
    CmdOutput {
        timed_out: true,
        exit_code: None,
        signal: Some(9),
        stderr: b"SECRETO-DEL-STDERR".to_vec(),
        ..FakeRunner::ok("")
    }
}

fn failed() -> CmdOutput {
    CmdOutput {
        exit_code: Some(1),
        stderr: b"SECRETO-DEL-STDERR".to_vec(),
        ..FakeRunner::ok("SECRETO-DEL-STDOUT")
    }
}

fn not_launched() -> CmdOutput {
    CmdOutput {
        launch_error: Some("SECRETO-DEL-LANZAMIENTO".to_owned()),
        exit_code: None,
        ..FakeRunner::ok("")
    }
}

fn cancelled() -> CmdOutput {
    CmdOutput {
        cancelled: true,
        exit_code: None,
        ..FakeRunner::ok("")
    }
}

fn assert_no_secret_leak(out: &ToolOutput) {
    assert!(!out.content.contains("SECRETO"), "{}", out.content);
}

// ---- open_url y web_search: el argv exacto ----

#[tokio::test]
async fn open_url_launches_xdg_open_in_its_own_scope_detached() {
    let w = World::new();
    let fake = FakeRunner::new(oks(1));
    let out = w.run(url("https://ejemplo.com/ruta?q=1"), &fake).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(
        out.content,
        "pedí al navegador abrir https://ejemplo.com/ruta?q=1; no sé si cargó ni qué muestra"
    );
    let calls = fake.calls();
    assert_eq!(calls.len(), 1, "{:?}", fake.argvs());
    assert_eq!(
        calls[0].argv,
        w.detached("xdg-open", &["https://ejemplo.com/ruta?q=1"])
    );
    assert!(
        matches!(calls[0].mode, CmdMode::Detached),
        "{:?}",
        calls[0].mode
    );
    assert_eq!(calls[0].timeout, secs(15));
    assert_eq!(calls[0].arg0, None);
    assert!(calls[0].pipe.is_empty());
    assert_eq!(calls[0].workdir, w.home.path());
    // ADR-43b: lo arranca `systemd --user`, fuera de cualquier dominio Landlock; sin barrera.
    assert!(calls[0].read_only.is_empty(), "{:?}", calls[0].read_only);
}

#[tokio::test]
async fn open_url_revalidates_and_opens_the_normalised_form() {
    let w = World::new();
    let fake = FakeRunner::new(oks(1));
    let out = w.run(url("HTTPS://Ejemplo.COM"), &fake).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(
        fake.argvs(),
        [w.detached("xdg-open", &["https://ejemplo.com/"])]
    );
    assert_eq!(
        out.content,
        "pedí al navegador abrir https://ejemplo.com/; no sé si cargó ni qué muestra"
    );
}

#[tokio::test]
async fn open_url_that_skipped_parse_is_refused_without_launching() {
    let w = World::new();
    let too_long = format!("https://example.com/{}", "a".repeat(2_048));
    for bad in [
        "file:///etc/passwd",
        "javascript:alert(1)",
        "data:text/plain,hola",
        "http://u:p@example.com/",
        "https://example.com/\n",
        "https://example.com/\u{202E}gpj",
        "--help",
        "",
        too_long.as_str(),
    ] {
        let fake = FakeRunner::new(oks(1));
        let out = w.run(url(bad), &fake).await;
        assert_eq!(
            out.outcome,
            Outcome::NotExecuted,
            "{bad:?}: {}",
            out.content
        );
        assert_eq!(out.content, BAD_URL, "{bad:?}");
        assert_nothing_launched(&fake);
    }
}

#[tokio::test]
async fn web_search_opens_the_google_url_with_the_query_encoded() {
    let w = World::new();
    let fake = FakeRunner::new(oks(1));
    let out = w.run(search("ñ & ?"), &fake).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    let google = "https://www.google.com/search?q=%C3%B1+%26+%3F";
    assert_eq!(fake.argvs(), [w.detached("xdg-open", &[google])]);
    assert_eq!(
        out.content,
        format!("pedí al navegador abrir {google}; no sé si cargó ni qué muestra")
    );
    assert!(matches!(fake.calls()[0].mode, CmdMode::Detached));
    assert_eq!(fake.calls()[0].timeout, secs(15));
}

#[tokio::test]
async fn web_search_that_skipped_parse_is_refused_without_launching() {
    let w = World::new();
    let too_long = "q".repeat(501);
    for bad in [
        "a\nb",
        "a\u{1b}[0m",
        "a\0b",
        "a\u{202E}b",
        too_long.as_str(),
    ] {
        let fake = FakeRunner::new(oks(1));
        let out = w.run(search(bad), &fake).await;
        assert_eq!(
            out.outcome,
            Outcome::NotExecuted,
            "{bad:?}: {}",
            out.content
        );
        assert_eq!(out.content, BAD_QUERY, "{bad:?}");
        assert_nothing_launched(&fake);
    }
}

// ---- open_app y list_apps ----

#[tokio::test]
async fn open_app_launches_gio_with_the_absolute_desktop_path_detached() {
    let w = World::new();
    let file = w.app_file("firefox.desktop", "Firefox");
    let fake = FakeRunner::new(oks(1));
    let out = w.run(app("Firefox"), &fake).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(
        out.content,
        "pedí abrir Firefox; no compruebo que ya se vea"
    );
    let file = file.to_string_lossy().into_owned();
    assert_eq!(fake.argvs(), [w.detached("gio", &["launch", &file])]);
    let calls = fake.calls();
    assert!(matches!(calls[0].mode, CmdMode::Detached));
    assert_eq!(calls[0].timeout, secs(15));
    assert!(Path::new(&file).is_absolute());
}

#[tokio::test]
async fn open_app_matches_exactly_without_case_by_name_spanish_name_or_id() {
    let w = World::new();
    w.app_file("firefox.desktop", "Firefox");
    World::put(
        w.apps.path(),
        "org.gnome.Calculator.desktop",
        "[Desktop Entry]\nType=Application\nName=Calculator\nName[es]=Calculadora\n",
    );
    for (query, shown, file) in [
        ("FIREFOX", "Firefox", "firefox.desktop"),
        ("calculator", "Calculadora", "org.gnome.Calculator.desktop"),
        ("CALCULADORA", "Calculadora", "org.gnome.Calculator.desktop"),
        (
            "org.gnome.calculator",
            "Calculadora",
            "org.gnome.Calculator.desktop",
        ),
    ] {
        let fake = FakeRunner::new(oks(1));
        let out = w.run(app(query), &fake).await;
        assert_eq!(out.outcome, Outcome::Ok, "{query}: {}", out.content);
        assert_eq!(
            out.content,
            format!("pedí abrir {shown}; no compruebo que ya se vea"),
            "{query}"
        );
        let path = w.apps.path().join(file).to_string_lossy().into_owned();
        assert_eq!(
            fake.argvs(),
            [w.detached("gio", &["launch", &path])],
            "{query}"
        );
    }
}

#[tokio::test]
async fn open_app_falls_back_to_a_unique_substring_and_prefers_the_exact_match() {
    let w = World::new();
    w.app_file("a.desktop", "Firefox");
    w.app_file("b.desktop", "Firefox ESR");
    w.app_file("c.desktop", "Calculator");
    // Exacta y, a la vez, subcadena de otra: gana la exacta.
    let fake = FakeRunner::new(oks(1));
    let out = w.run(app("firefox"), &fake).await;
    assert_eq!(
        out.content, "pedí abrir Firefox; no compruebo que ya se vea",
        "{}",
        out.content
    );
    // Sin exacta, una sola subcadena.
    let fake = FakeRunner::new(oks(1));
    let out = w.run(app("calc"), &fake).await;
    assert_eq!(
        out.content, "pedí abrir Calculator; no compruebo que ya se vea",
        "{}",
        out.content
    );
    assert_eq!(fake.calls().len(), 1);
}

#[tokio::test]
async fn open_app_with_no_match_is_a_fixed_error_without_launching() {
    let w = World::new();
    w.app_file("firefox.desktop", "Firefox");
    let fake = FakeRunner::new(oks(1));
    let out = w.run(app("no-existe"), &fake).await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert_eq!(out.content, NO_APP);
    assert_nothing_launched(&fake);
}

#[tokio::test]
async fn open_app_never_launches_a_hidden_entry() {
    let w = World::new();
    World::put(
        w.apps.path(),
        "oculta.desktop",
        "[Desktop Entry]\nType=Application\nName=Oculta\nNoDisplay=true\n",
    );
    let fake = FakeRunner::new(oks(1));
    let out = w.run(app("Oculta"), &fake).await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert_eq!(out.content, NO_APP);
    assert_nothing_launched(&fake);
}

#[tokio::test]
async fn open_app_with_several_substring_matches_lists_five_candidates_at_most() {
    let w = World::new();
    w.app_file("1.desktop", "Firefox ESR");
    w.app_file("2.desktop", "Firefox Developer");
    let fake = FakeRunner::new(oks(1));
    let out = w.run(app("fire"), &fake).await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert!(out.content.starts_with(AMBIGUOUS), "{}", out.content);
    assert!(out.content.contains("Firefox ESR"), "{}", out.content);
    assert!(out.content.contains("Firefox Developer"), "{}", out.content);
    assert_nothing_launched(&fake);

    // Con ocho, solo los cinco primeros por nombre.
    for n in 1..=8 {
        w.app_file(&format!("e{n}.desktop"), &format!("Edit {n}"));
    }
    let fake = FakeRunner::new(oks(1));
    let out = w.run(app("edit"), &fake).await;
    assert!(out.content.starts_with(AMBIGUOUS), "{}", out.content);
    assert_eq!(out.content.matches("Edit ").count(), 5, "{}", out.content);
    for n in 1..=5 {
        assert!(
            out.content.contains(&format!("Edit {n}")),
            "{}",
            out.content
        );
    }
    assert_nothing_launched(&fake);
}

#[tokio::test]
async fn the_same_id_in_two_folders_is_one_app_and_the_first_folder_wins() {
    let w = World::new();
    let first = w.app_file("misma.desktop", "Version Local");
    World::put(w.apps2.path(), "misma.desktop", entry("Version Sistema"));
    World::put(w.apps2.path(), "otra.desktop", entry("Otra"));

    let fake = FakeRunner::new(oks(0));
    let out = w.run(DesktopAction::ListApps, &fake).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(out.content, "Otra\nVersion Local");
    assert_nothing_launched(&fake);

    let fake = FakeRunner::new(oks(1));
    let out = w.run(app("version"), &fake).await;
    assert_eq!(
        out.content, "pedí abrir Version Local; no compruebo que ya se vea",
        "{}",
        out.content
    );
    let first = first.to_string_lossy().into_owned();
    assert_eq!(fake.argvs(), [w.detached("gio", &["launch", &first])]);
}

#[tokio::test]
async fn list_apps_skips_hidden_other_types_headerless_and_oversized_files() {
    let w = World::new();
    let dir = w.apps.path();
    w.app_file("visible.desktop", "Visible");
    World::put(
        dir,
        "calc.desktop",
        "[Desktop Entry]\nType=Application\nName=Calculator\nName[es]=Calculadora\n",
    );
    World::put(
        dir,
        "nodisplay.desktop",
        "[Desktop Entry]\nType=Application\nName=NoDisplay\nNoDisplay=true\n",
    );
    World::put(
        dir,
        "hidden.desktop",
        "[Desktop Entry]\nType=Application\nName=Hidden\nHidden=true\n",
    );
    World::put(
        dir,
        "link.desktop",
        "[Desktop Entry]\nType=Link\nName=Enlace\nURL=https://x.com\n",
    );
    World::put(
        dir,
        "sin-cabecera.desktop",
        "Type=Application\nName=SinCabecera\n",
    );
    World::put(dir, "nota.txt", entry("NoEsDesktop"));
    World::put(&dir.join("subcarpeta"), "anidada.desktop", entry("Anidada"));
    // 64 KiB justos entran; un byte más, no.
    let padded = |name: &str, total: usize| {
        let mut text = entry(name);
        text.push_str(&"#".repeat(total - text.len()));
        text
    };
    World::put(dir, "justa.desktop", padded("Justa", 64 * 1024));
    World::put(dir, "gigante.desktop", padded("Gigante", 64 * 1024 + 1));

    let fake = FakeRunner::new(oks(0));
    let out = w.run(DesktopAction::ListApps, &fake).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    // El gigante no se pudo leer entero: cuenta como lectura incompleta (ronda 1, SF M3).
    assert_eq!(
        out.content,
        format!("Calculadora\nJusta\nVisible\n{APPS_PARTIAL}")
    );
    assert_nothing_launched(&fake);
}

#[tokio::test]
async fn list_apps_shows_at_most_100_in_name_order() {
    let w = World::new();
    for n in (0..150).rev() {
        w.app_file(&format!("a{n}.desktop"), &format!("App {n:03}"));
    }
    let fake = FakeRunner::new(oks(0));
    let out = w.run(DesktopAction::ListApps, &fake).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    let shown: Vec<&str> = out
        .content
        .lines()
        .filter(|l| l.starts_with("App "))
        .collect();
    let expected: Vec<String> = (0..100).map(|n| format!("App {n:03}")).collect();
    assert_eq!(shown, expected);
}

#[tokio::test]
async fn list_apps_names_are_sanitised_and_capped_at_100_characters() {
    let w = World::new();
    w.app_file("mala.desktop", "Mala\u{202E}app\u{1b}[0m");
    w.app_file("larga.desktop", &"N".repeat(300));
    let fake = FakeRunner::new(oks(0));
    let out = w.run(DesktopAction::ListApps, &fake).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert!(
        !out.content
            .lines()
            .any(|l| l.chars().any(dayana_common::is_unsafe_char)),
        "{:?}",
        out.content
    );
    assert!(out.content.contains('\u{FFFD}'), "{:?}", out.content);
    assert!(
        out.content.lines().any(|l| l == "N".repeat(100)),
        "{:?}",
        out.content
    );
}

#[tokio::test]
async fn list_apps_without_apps_says_so() {
    let w = World::new();
    let fake = FakeRunner::new(oks(0));
    let out = w.run(DesktopAction::ListApps, &fake).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(out.content, NO_APPS);
}

// ---- portapapeles ----

#[tokio::test]
async fn clipboard_write_puts_the_text_after_dash_dash_detached() {
    let w = World::new();
    for text in ["hola", "-n --help", "línea 1\nlínea 2", "--"] {
        let fake = FakeRunner::new(oks(1));
        let out = w.run(copy(text), &fake).await;
        assert_eq!(out.outcome, Outcome::Ok, "{text:?}: {}", out.content);
        assert_eq!(
            out.content,
            "pedí copiar el texto al portapapeles; no compruebo que esté"
        );
        assert_eq!(
            fake.argvs(),
            [w.detached("wl-copy", &["--", text])],
            "{text:?}"
        );
        let calls = fake.calls();
        assert!(matches!(calls[0].mode, CmdMode::Detached), "{text:?}");
        assert_eq!(calls[0].timeout, secs(15));
    }
}

#[tokio::test]
async fn clipboard_write_that_skipped_parse_is_refused_without_launching() {
    let w = World::new();
    let too_long = "a".repeat(64 * 1024 + 1);
    for bad in ["", "a\0b", too_long.as_str()] {
        let fake = FakeRunner::new(oks(1));
        let out = w.run(copy(bad), &fake).await;
        assert_eq!(
            out.outcome,
            Outcome::NotExecuted,
            "{}: {}",
            bad.len(),
            out.content
        );
        assert_eq!(out.content, BAD_TEXT);
        assert_nothing_launched(&fake);
    }
    let fake = FakeRunner::new(oks(1));
    let exact = "a".repeat(64 * 1024);
    let out = w.run(copy(&exact), &fake).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
}

#[tokio::test]
async fn clipboard_read_runs_wl_paste_captured_and_returns_the_text() {
    let w = World::new();
    let fake = FakeRunner::new(vec![FakeRunner::ok("línea 1\nlínea 2\t👍")]);
    let out = w.run(DesktopAction::ClipboardRead, &fake).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(out.content, "línea 1\nlínea 2\t👍");
    assert_eq!(
        fake.argvs(),
        [strings(&[
            &w.bin("wl-paste"),
            "--no-newline",
            "--type",
            "text"
        ])]
    );
    let calls = fake.calls();
    assert!(
        matches!(calls[0].mode, CmdMode::Capture),
        "{:?}",
        calls[0].mode
    );
    assert_eq!(calls[0].timeout, secs(5));
    assert_eq!(calls[0].workdir, w.home.path());
}

#[tokio::test]
async fn clipboard_read_replaces_unsafe_characters_but_not_newline_or_tab() {
    let w = World::new();
    let fake = FakeRunner::new(vec![FakeRunner::ok("a\u{1b}[31mb\u{202E}c\nd\te")]);
    let out = w.run(DesktopAction::ClipboardRead, &fake).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(out.content, "a\u{FFFD}[31mb\u{FFFD}c\nd\te");
}

#[tokio::test]
async fn clipboard_read_marks_a_truncated_output() {
    let w = World::new();
    let truncated = CmdOutput {
        discarded_bytes: 5_000,
        ..FakeRunner::ok("inicio del texto")
    };
    let fake = FakeRunner::new(vec![truncated]);
    let out = w.run(DesktopAction::ClipboardRead, &fake).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(out.content, "inicio del texto (recortado)");
}

#[tokio::test]
async fn clipboard_read_that_is_not_utf8_has_no_text() {
    let w = World::new();
    let binary = CmdOutput {
        stdout: vec![0xff, 0xfe, b'a'],
        ..FakeRunner::ok("")
    };
    let fake = FakeRunner::new(vec![binary]);
    let out = w.run(DesktopAction::ClipboardRead, &fake).await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert_eq!(out.content, NO_TEXT);
}

#[tokio::test]
async fn clipboard_read_with_a_nonzero_exit_is_empty_or_without_text() {
    let w = World::new();
    let nothing = CmdOutput {
        exit_code: Some(1),
        stderr: b"Nothing is copied SECRETO-DEL-STDERR".to_vec(),
        ..FakeRunner::ok("")
    };
    let fake = FakeRunner::new(vec![nothing]);
    let out = w.run(DesktopAction::ClipboardRead, &fake).await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert_eq!(out.content, EMPTY_CLIPBOARD);
    assert_no_secret_leak(&out);
}

// ---- fondo de pantalla ----

fn uri_args(key: &str, uri: &str) -> Vec<String> {
    strings(&["set", "org.gnome.desktop.background", key, uri])
}

#[tokio::test]
async fn wallpaper_sets_both_keys_with_an_escaped_file_uri() {
    let w = World::new();
    let image = w.png("fondo raro #1 100%.png");
    let fake = FakeRunner::new(oks(2));
    let out = w.run(wallpaper(image), &fake).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(out.content, "fondo de pantalla cambiado");
    // La carpeta personal puede llevar espacios (`TMPDIR`): se escapa igual que lo hace el producto.
    let uri = reqwest::Url::from_file_path(w.home.path().join("fondo raro #1 100%.png"))
        .expect("ruta absoluta")
        .to_string();
    // Lo literal: el nombre del archivo sale escapado, para no comparar el producto consigo mismo.
    assert!(uri.ends_with("/fondo%20raro%20%231%20100%25.png"), "{uri}");
    let gsettings = w.bin("gsettings");
    let call = |key: &str| {
        std::iter::once(gsettings.clone())
            .chain(uri_args(key, &uri))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        fake.argvs(),
        [call("picture-uri"), call("picture-uri-dark")]
    );
    for c in fake.calls() {
        assert!(matches!(c.mode, CmdMode::Capture), "{:?}", c.mode);
        assert_eq!(c.timeout, secs(5));
        assert_eq!(c.workdir, w.home.path());
    }
}

#[tokio::test]
async fn wallpaper_accepts_png_jpeg_webp_gif_and_bmp() {
    let w = World::new();
    let heads: [(&str, &[u8]); 5] = [
        ("a.png", PNG),
        ("b.jpg", b"\xFF\xD8\xFF\xE0\0\x10JFIF\0\x01"),
        ("c.webp", b"RIFF\x24\0\0\0WEBPVP8 "),
        ("d.gif", b"GIF89a\x01\0\x01\0\0\0"),
        ("e.bmp", b"BM\x36\0\0\0\0\0\0\0\x36\0"),
    ];
    for (name, head) in heads {
        let image = World::put(w.home.path(), name, head);
        let fake = FakeRunner::new(oks(2));
        let out = w.run(wallpaper(image), &fake).await;
        assert_eq!(out.outcome, Outcome::Ok, "{name}: {}", out.content);
        assert_eq!(fake.calls().len(), 2, "{name}");
    }
}

#[tokio::test]
async fn wallpaper_refuses_what_is_not_an_image_or_not_a_file_without_launching() {
    let w = World::new();
    let text = World::put(w.home.path(), "nota.png", "esto no es una imagen");
    let svg = World::put(
        w.home.path(),
        "dibujo.svg",
        "<svg xmlns=\"http://www.w3.org/2000/svg\"/>",
    );
    let empty = World::put(w.home.path(), "vacia.png", "");
    let folder = w.home.path().join("carpeta.png");
    fs::create_dir(&folder).expect("carpeta");
    for (image, expected) in [
        (text, NOT_AN_IMAGE),
        (svg, NOT_AN_IMAGE),
        (empty, NOT_AN_IMAGE),
        (folder, NO_IMAGE),
        (w.home.path().join("no-existe.png"), NO_IMAGE),
    ] {
        let fake = FakeRunner::new(oks(2));
        let out = w.run(wallpaper(image.clone()), &fake).await;
        assert_eq!(out.outcome, Outcome::Error, "{image:?}: {}", out.content);
        assert_eq!(out.content, expected, "{image:?}");
        assert_nothing_launched(&fake);
    }
}

#[tokio::test]
async fn wallpaper_whose_dark_key_fails_says_only_the_light_one_changed() {
    let w = World::new();
    let image = w.png("fondo.png");
    let fake = FakeRunner::new(vec![FakeRunner::ok(""), failed()]);
    let out = w.run(wallpaper(image), &fake).await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert_eq!(out.content, DARK_FAILED);
    assert_eq!(fake.calls().len(), 2);
    assert_no_secret_leak(&out);
}

#[tokio::test]
async fn wallpaper_whose_first_key_fails_stops_there() {
    let w = World::new();
    let image = w.png("fondo.png");
    let fake = FakeRunner::new(vec![failed(), FakeRunner::ok("")]);
    let out = w.run(wallpaper(image), &fake).await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert_eq!(out.content, "no se pudo cambiar el fondo");
    assert_eq!(fake.calls().len(), 1);
    assert_no_secret_leak(&out);
}

// ---- el fondo se vuelve a clasificar justo antes de lanzar (E1, SEC B6) ----

/// Un enlace `home/fondo.png` que apunta a una imagen libre.
fn linked_wallpaper(w: &World) -> PathBuf {
    let ok = w.png("ok.png");
    let link = w.home.path().join("fondo.png");
    symlink(&ok, &link).expect("enlace");
    link
}

fn retarget(link: &Path, target: &Path) {
    fs::remove_file(link).expect("quitar el enlace");
    symlink(target, link).expect("enlace nuevo");
}

#[tokio::test]
async fn a_wallpaper_link_retargeted_to_ssh_is_not_applied_without_the_protected_path_approval() {
    let w = World::new();
    let link = linked_wallpaper(&w);
    let a = auth(Action::Desktop(wallpaper(link.clone())), &w.env());
    assert!(a.approval().is_none(), "libre al autorizar");
    let secret = w.png(".ssh/foto.png");
    retarget(&link, &secret);
    let fake = FakeRunner::new(oks(2));
    let out = w.run_auth(&a, &fake, &CancellationToken::new()).await;
    assert_eq!(out.outcome, Outcome::NotExecuted, "{}", out.content);
    assert_eq!(out.content, IMAGE_CHANGED);
    assert_nothing_launched(&fake);
}

#[tokio::test]
async fn a_wallpaper_link_retargeted_to_gcloud_is_not_applied_even_if_approved() {
    let w = World::new();
    let link = linked_wallpaper(&w);
    let tainted = env(w.home.path(), true);
    let a = authorize(
        Action::Desktop(wallpaper(link.clone())),
        &tainted,
        Some(approved()),
    )
    .expect("autorizada");
    retarget(&link, &w.png(".config/gcloud/foto.png"));
    let fake = FakeRunner::new(oks(2));
    let out = w.run_auth(&a, &fake, &CancellationToken::new()).await;
    assert_eq!(out.outcome, Outcome::NotExecuted, "{}", out.content);
    assert_eq!(out.content, IMAGE_CHANGED);
    assert_nothing_launched(&fake);
}

#[tokio::test]
async fn an_approval_that_was_not_for_a_protected_path_does_not_cover_one_that_became_so() {
    let w = World::new();
    let link = linked_wallpaper(&w);
    // Una `Allow` aprobada de todos modos (la voz o la ventana lo permiten): no cubre `~/.ssh`.
    let a = authorize(
        Action::Desktop(wallpaper(link.clone())),
        &w.env(),
        Some(approved()),
    )
    .expect("autorizada");
    assert!(
        !matches!(a.risk(), Risk::Confirm(Reason::ProtectedPath)),
        "{:?}",
        a.risk()
    );
    retarget(&link, &w.png(".ssh/foto.png"));
    let fake = FakeRunner::new(oks(2));
    let out = w.run_auth(&a, &fake, &CancellationToken::new()).await;
    assert_eq!(out.outcome, Outcome::NotExecuted, "{}", out.content);
    assert_eq!(out.content, IMAGE_CHANGED);
    assert_nothing_launched(&fake);
}

#[tokio::test]
async fn a_wallpaper_that_was_already_protected_when_approved_is_applied() {
    let w = World::new();
    let secret = w.png(".ssh/foto.png");
    let a = authorize(
        Action::Desktop(wallpaper(secret)),
        &w.env(),
        Some(approved()),
    )
    .expect("autorizada");
    assert_eq!(a.risk(), Risk::Confirm(Reason::ProtectedPath));
    let fake = FakeRunner::new(oks(2));
    let out = w.run_auth(&a, &fake, &CancellationToken::new()).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(fake.calls().len(), 2);
}

// ---- entorno ----

#[tokio::test]
async fn every_child_gets_a_closed_list_of_variables_with_the_policy_home() {
    let w = World::new();
    w.app_file("firefox.desktop", "Firefox");
    let image = w.png("fondo.png");
    let actions = [
        url("https://ejemplo.com/"),
        search("hola"),
        app("Firefox"),
        copy("hola"),
        DesktopAction::ClipboardRead,
        wallpaper(image),
    ];
    let home = w.home.path().to_string_lossy().into_owned();
    let expected = vec![
        ("HOME".to_owned(), home),
        ("PATH".to_owned(), "/usr/bin:/bin".to_owned()),
        ("LANG".to_owned(), "es_ES.UTF-8".to_owned()),
        ("XDG_RUNTIME_DIR".to_owned(), "/run/user/1000".to_owned()),
        ("WAYLAND_DISPLAY".to_owned(), "wayland-0".to_owned()),
        (
            "DBUS_SESSION_BUS_ADDRESS".to_owned(),
            "unix:path=/run/user/1000/bus".to_owned(),
        ),
    ];
    for action in actions {
        let fake = FakeRunner::new(oks(2));
        let out = w.run(action.clone(), &fake).await;
        assert_eq!(out.outcome, Outcome::Ok, "{action:?}: {}", out.content);
        assert!(!fake.calls().is_empty(), "{action:?}");
        for c in fake.calls() {
            let CmdEnv::Clean(vars) = c.env;
            assert_eq!(vars, expected, "{action:?}");
        }
    }
}

// ---- programas que faltan ----

#[tokio::test]
async fn a_missing_program_is_a_fixed_error_without_launching_anything() {
    // (acción, programa que falta, texto exacto o, si no hay paquete, su comienzo)
    let cases: [(DesktopAction, &str, Option<&str>); 8] = [
        (url("https://ejemplo.com/"), "xdg-open", None),
        (url("https://ejemplo.com/"), "systemd-run", None),
        (search("hola"), "xdg-open", None),
        (app("Firefox"), "gio", None),
        (app("Firefox"), "systemd-run", None),
        (
            copy("hola"),
            "wl-copy",
            Some("no está wl-copy en el sistema (wl-clipboard)"),
        ),
        (
            DesktopAction::ClipboardRead,
            "wl-paste",
            Some("no está wl-paste en el sistema (wl-clipboard)"),
        ),
        (wallpaper(PathBuf::new()), "gsettings", None),
    ];
    for (action, missing, exact) in cases {
        let programs: Vec<&str> = ALL_PROGRAMS
            .iter()
            .copied()
            .filter(|p| *p != missing)
            .collect();
        let w = World::with(&programs);
        w.app_file("firefox.desktop", "Firefox");
        let image = w.png("fondo.png");
        let action = match action {
            DesktopAction::Wallpaper { .. } => wallpaper(image),
            other => other,
        };
        let fake = FakeRunner::new(oks(2));
        let out = w.run(action.clone(), &fake).await;
        assert_eq!(
            out.outcome,
            Outcome::Error,
            "{action:?} sin {missing}: {}",
            out.content
        );
        match exact {
            Some(text) => assert_eq!(out.content, text, "{action:?}"),
            None => assert!(
                out.content
                    .starts_with(&format!("no está {missing} en el sistema")),
                "{action:?} sin {missing}: {}",
                out.content
            ),
        }
        assert_nothing_launched(&fake);
    }
}

// ---- open_path (MA-03, RF-07.15, CC-11.6) ----

fn open_path(path: &Path) -> DesktopAction {
    DesktopAction::OpenPath {
        path: path.to_path_buf(),
    }
}

fn real(path: &Path) -> String {
    fs::canonicalize(path)
        .expect("ruta real")
        .to_string_lossy()
        .into_owned()
}

fn opened(real: &str) -> String {
    format!("pedí abrir {real} con su aplicación; no sé qué muestra")
}

fn mark_executable(path: &Path) {
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("permisos");
}

/// Sin `Approved` no hay `Authorized`, y por tanto ningún argv.
fn assert_needs_approval(w: &World, action: &DesktopAction, expected: Risk, tainted: bool) {
    let e = env(w.home.path(), tainted);
    let a = Action::Desktop(action.clone());
    assert!(
        matches!(authorize(a, &e, None), Err(Denied::NotAsked)),
        "{action:?}"
    );
    assert_eq!(
        dayana::policy::risk::classify(&Action::Desktop(action.clone()), &e),
        expected
    );
}

#[tokio::test]
async fn open_path_of_a_free_folder_or_document_runs_gio_open_in_a_detached_scope() {
    let w = World::new();
    let folder = w.home.path().join("Descargas");
    fs::create_dir_all(&folder).expect("carpeta");
    let pdf = World::put(w.home.path(), "Descargas/informe.pdf", "%PDF");
    for (path, tainted) in [(folder, false), (pdf.clone(), false), (pdf, true)] {
        let action = open_path(&path);
        let a = authorize(Action::Desktop(action), &env(w.home.path(), tainted), None)
            .expect("libre: se autoriza sin decisión");
        assert_eq!(a.risk(), Risk::Allow, "{path:?} tainted={tainted}");
        let fake = FakeRunner::new(oks(1));
        let out = w.run_auth(&a, &fake, &CancellationToken::new()).await;
        assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
        let real = real(&path);
        assert_eq!(out.content, opened(&real));
        assert_eq!(fake.argvs(), [w.detached("gio", &["open", &real])]);
        let calls = fake.calls();
        assert!(
            matches!(calls[0].mode, CmdMode::Detached),
            "{:?}",
            calls[0].mode
        );
        assert_eq!(calls[0].timeout, secs(15));
    }
}

#[tokio::test]
async fn open_path_through_a_free_link_opens_the_real_path() {
    let w = World::new();
    let pdf = World::put(w.home.path(), "docs/informe.pdf", "%PDF");
    let link = w.home.path().join("acceso.pdf");
    symlink(&pdf, &link).expect("enlace");
    let fake = FakeRunner::new(oks(1));
    let out = w.run(open_path(&link), &fake).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(fake.argvs(), [w.detached("gio", &["open", &real(&pdf)])]);
}

#[tokio::test]
async fn open_path_of_a_protected_path_needs_approval_and_then_opens_it() {
    let w = World::new();
    // Sin extensión de datos (`.env`, `.toml`) cuenta además como ejecutable, que es más grave
    // (SEC A1 de MA-03): una sola aprobación cubre las dos cosas.
    for (rel, reason) in [
        (".ssh/x.txt", Reason::ProtectedPath),
        (".gnupg/a.pdf", Reason::ProtectedPath),
        ("proyecto/.env", Reason::Execute),
        (".config/dayana/config.toml", Reason::Execute),
    ] {
        let path = World::put(w.home.path(), rel, "dato");
        let action = open_path(&path);
        assert_needs_approval(&w, &action, Risk::Confirm(reason), false);
        let fake = FakeRunner::new(oks(1));
        let a = authorize(Action::Desktop(action), &w.env(), Some(approved())).expect("autorizada");
        let out = w.run_auth(&a, &fake, &CancellationToken::new()).await;
        assert_eq!(out.outcome, Outcome::Ok, "{rel}: {}", out.content);
        assert_eq!(
            fake.argvs(),
            [w.detached("gio", &["open", &real(&path)])],
            "{rel}"
        );
    }
}

#[tokio::test]
async fn open_path_of_secrets_or_gcloud_is_denied_even_if_approved() {
    let w = World::new();
    for rel in [".config/dayana/secrets.toml", ".config/gcloud/a"] {
        let path = World::put(w.home.path(), rel, "dato");
        let r = authorize(
            Action::Desktop(open_path(&path)),
            &w.env(),
            Some(approved()),
        );
        assert!(matches!(r, Err(Denied::Forbidden(_))), "{rel}: {r:?}");
    }
}

#[tokio::test]
async fn open_path_of_something_that_runs_or_installs_needs_approval_and_opens_the_real_path() {
    let w = World::new();
    let script = World::put(w.home.path(), "bin/script.sh", "#!/bin/sh\n");
    mark_executable(&script);
    let target = World::put(w.home.path(), "app/real.AppImage", "ELF");
    let link = w.home.path().join("foto.png");
    symlink(&target, &link).expect("enlace");
    let cases: [(PathBuf, Reason); 8] = [
        (script, Reason::Execute),
        (
            World::put(w.home.path(), "app/lanzador.desktop", "x"),
            Reason::Execute,
        ),
        (World::put(w.home.path(), "app/p.JAR", "x"), Reason::Execute),
        (
            World::put(w.home.path(), "app/Editor.AppImage", "x"),
            Reason::Execute,
        ),
        (
            World::put(w.home.path(), "app/e.appimage", "x"),
            Reason::Execute,
        ),
        (link, Reason::Execute),
        (World::put(w.home.path(), "pkg/a.deb", "x"), Reason::Install),
        (
            World::put(w.home.path(), "pkg/b.flatpakref", "x"),
            Reason::Install,
        ),
    ];
    for (path, reason) in cases {
        let action = open_path(&path);
        for tainted in [false, true] {
            assert_needs_approval(&w, &action, Risk::Confirm(reason), tainted);
        }
        let fake = FakeRunner::new(oks(1));
        let a = authorize(Action::Desktop(action), &w.env(), Some(approved())).expect("autorizada");
        assert_eq!(a.risk(), Risk::Confirm(reason), "{path:?}");
        let out = w.run_auth(&a, &fake, &CancellationToken::new()).await;
        assert_eq!(out.outcome, Outcome::Ok, "{path:?}: {}", out.content);
        assert_eq!(
            fake.argvs(),
            [w.detached("gio", &["open", &real(&path)])],
            "{path:?}"
        );
    }
}

#[tokio::test]
async fn a_protected_executable_opens_with_a_single_approval() {
    let w = World::new();
    let bin = World::put(w.home.path(), ".ssh/herramienta", "#!/bin/sh\n");
    mark_executable(&bin);
    let a = authorize(Action::Desktop(open_path(&bin)), &w.env(), Some(approved()))
        .expect("autorizada");
    assert_eq!(a.risk(), Risk::Confirm(Reason::Execute));
    let fake = FakeRunner::new(oks(1));
    let out = w.run_auth(&a, &fake, &CancellationToken::new()).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(fake.argvs(), [w.detached("gio", &["open", &real(&bin)])]);
}

#[tokio::test]
async fn open_path_that_became_executable_or_protected_after_authorizing_is_not_opened() {
    let w = World::new();
    let doc = World::put(w.home.path(), "docs/a.pdf", "%PDF");
    let link = w.home.path().join("acceso.pdf");
    symlink(&doc, &link).expect("enlace");
    let sneaky: [(PathBuf, &str); 3] = [
        (
            World::put(w.home.path(), "app/x.AppImage", "ELF"),
            "ejecutable",
        ),
        (World::put(w.home.path(), "pkg/x.deb", "x"), "paquete"),
        (World::put(w.home.path(), ".ssh/x", "k"), "protegida"),
    ];
    for (new_target, what) in sneaky {
        retarget(&link, &doc);
        // Una `Allow` aprobada de todos modos no cubre lo que se vuelve crítico después (R-61).
        for decision in [None, Some(approved())] {
            retarget(&link, &doc);
            let a = authorize(Action::Desktop(open_path(&link)), &w.env(), decision)
                .expect("autorizada");
            assert_eq!(a.risk(), Risk::Allow);
            retarget(&link, &new_target);
            let fake = FakeRunner::new(oks(1));
            let out = w.run_auth(&a, &fake, &CancellationToken::new()).await;
            assert_eq!(out.outcome, Outcome::NotExecuted, "{what}: {}", out.content);
            assert_nothing_launched(&fake);
        }
    }
}

/// Autoriza `open_path(link)` con la ventana, cambia el destino del enlace y comprueba que no se abre.
async fn assert_retarget_after_approval_is_refused(
    w: &World,
    link: &Path,
    expected: Reason,
    new_target: &Path,
) {
    let a = authorize(Action::Desktop(open_path(link)), &w.env(), Some(approved()))
        .expect("autorizada");
    assert_eq!(a.risk(), Risk::Confirm(expected), "{link:?}");
    retarget(link, new_target);
    let fake = FakeRunner::new(oks(1));
    let out = w.run_auth(&a, &fake, &CancellationToken::new()).await;
    assert_eq!(
        out.outcome,
        Outcome::NotExecuted,
        "{new_target:?}: {}",
        out.content
    );
    assert_nothing_launched(&fake);
}

#[tokio::test]
async fn an_approved_execute_does_not_cover_a_package_a_protected_or_a_forbidden_target() {
    let w = World::new();
    let app = World::put(w.home.path(), "app/x.AppImage", "ELF");
    let link = w.home.path().join("lanzador");
    symlink(&app, &link).expect("enlace");
    for target in [
        World::put(w.home.path(), "pkg/y.deb", "x"),
        World::put(w.home.path(), ".ssh/x.AppImage", "ELF"),
        World::put(w.home.path(), ".config/gcloud/x.AppImage", "ELF"),
    ] {
        retarget(&link, &app);
        assert_retarget_after_approval_is_refused(&w, &link, Reason::Execute, &target).await;
    }
}

#[tokio::test]
async fn an_approved_protected_folder_that_becomes_an_executable_is_not_opened() {
    let w = World::new();
    let dir = w.home.path().join(".ssh/carpeta");
    fs::create_dir_all(&dir).expect("carpeta");
    let a = authorize(Action::Desktop(open_path(&dir)), &w.env(), Some(approved()))
        .expect("autorizada");
    assert_eq!(a.risk(), Risk::Confirm(Reason::ProtectedPath));
    fs::remove_dir(&dir).expect("quitar la carpeta");
    fs::write(&dir, "#!/bin/sh\n").expect("ejecutable");
    mark_executable(&dir);
    let fake = FakeRunner::new(oks(1));
    let out = w.run_auth(&a, &fake, &CancellationToken::new()).await;
    assert_eq!(out.outcome, Outcome::NotExecuted, "{}", out.content);
    assert_nothing_launched(&fake);
}

#[tokio::test]
async fn a_free_folder_that_becomes_an_executable_after_authorizing_is_not_opened() {
    let w = World::new();
    let dir = w.home.path().join("proyecto/build");
    fs::create_dir_all(&dir).expect("carpeta");
    let a = authorize(Action::Desktop(open_path(&dir)), &w.env(), None).expect("libre");
    assert_eq!(a.risk(), Risk::Allow);
    fs::remove_dir(&dir).expect("quitar la carpeta");
    fs::write(&dir, "ELF").expect("ejecutable");
    mark_executable(&dir);
    let fake = FakeRunner::new(oks(1));
    let out = w.run_auth(&a, &fake, &CancellationToken::new()).await;
    assert_eq!(out.outcome, Outcome::NotExecuted, "{}", out.content);
    assert_nothing_launched(&fake);
}

#[tokio::test]
async fn an_approved_link_to_a_protected_path_says_to_open_it_by_its_real_path() {
    let w = World::new();
    let secret = World::put(w.home.path(), ".ssh/notas.txt", "k");
    let link = w.home.path().join("acceso.txt");
    symlink(&secret, &link).expect("enlace");
    let a = authorize(
        Action::Desktop(open_path(&link)),
        &w.env(),
        Some(approved()),
    )
    .expect("autorizada");
    assert_eq!(a.risk(), Risk::Confirm(Reason::ProtectedPath));
    let fake = FakeRunner::new(oks(1));
    let out = w.run_auth(&a, &fake, &CancellationToken::new()).await;
    assert_eq!(out.outcome, Outcome::NotExecuted, "{}", out.content);
    assert!(
        out.content
            .contains("es un enlace a una ruta protegida; ábrela por su ruta real"),
        "{}",
        out.content
    );
    assert_nothing_launched(&fake);
}

#[tokio::test]
async fn open_path_of_a_fifo_or_a_device_is_not_executed() {
    let w = World::new();
    let fifo = w.home.path().join("tuberia");
    rustix::fs::mknodat(
        rustix::fs::CWD,
        &fifo,
        rustix::fs::FileType::Fifo,
        rustix::fs::Mode::from_raw_mode(0o600),
        0,
    )
    .expect("mkfifo");
    for path in [fifo, PathBuf::from("/dev/null")] {
        let fake = FakeRunner::new(oks(1));
        let out = w.run(open_path(&path), &fake).await;
        assert_eq!(
            out.outcome,
            Outcome::NotExecuted,
            "{path:?}: {}",
            out.content
        );
        assert_nothing_launched(&fake);
    }
}

#[tokio::test]
async fn open_path_of_a_missing_path_is_an_error_and_launches_nothing() {
    let w = World::new();
    let fake = FakeRunner::new(oks(1));
    let out = w
        .run(open_path(&w.home.path().join("no-existe")), &fake)
        .await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert_nothing_launched(&fake);
}

#[tokio::test]
async fn open_path_without_gio_says_so_and_launches_nothing() {
    let programs: Vec<&str> = ALL_PROGRAMS
        .iter()
        .copied()
        .filter(|p| *p != "gio")
        .collect();
    let w = World::with(&programs);
    let doc = World::put(w.home.path(), "a.pdf", "%PDF");
    let fake = FakeRunner::new(oks(1));
    let out = w.run(open_path(&doc), &fake).await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert!(
        out.content.starts_with("no está gio en el sistema"),
        "{}",
        out.content
    );
    assert_nothing_launched(&fake);
}

// ---- plazo, cancelación y fallos ----

#[tokio::test]
async fn a_timeout_of_a_detached_launch_may_have_landed() {
    let w = World::new();
    w.app_file("firefox.desktop", "Firefox");
    for action in [
        url("https://ejemplo.com/"),
        search("hola"),
        app("Firefox"),
        copy("hola"),
    ] {
        let fake = FakeRunner::new(vec![timed_out()]);
        let out = w.run(action.clone(), &fake).await;
        assert_eq!(out.outcome, Outcome::Error, "{action:?}: {}", out.content);
        assert_eq!(out.content, UNCONFIRMED, "{action:?}");
        assert_eq!(fake.calls().len(), 1, "{action:?}");
        assert_no_secret_leak(&out);
    }
}

#[tokio::test]
async fn a_failed_detached_launch_is_a_fixed_text_without_the_programs_output() {
    let w = World::new();
    w.app_file("firefox.desktop", "Firefox");
    for (action, text) in [
        (
            url("https://ejemplo.com/"),
            "no se pudo abrir la dirección web",
        ),
        (search("hola"), "no se pudo abrir la dirección web"),
        (app("Firefox"), "no se pudo abrir la aplicación"),
        (copy("hola"), "no se pudo copiar al portapapeles"),
    ] {
        for output in [failed(), not_launched()] {
            let fake = FakeRunner::new(vec![output]);
            let out = w.run(action.clone(), &fake).await;
            assert_eq!(out.outcome, Outcome::Error, "{action:?}: {}", out.content);
            assert_eq!(out.content, text, "{action:?}");
            assert_no_secret_leak(&out);
        }
    }
}

#[tokio::test]
async fn a_timeout_of_wl_paste_is_a_plain_failure() {
    let w = World::new();
    let fake = FakeRunner::new(vec![timed_out()]);
    let out = w.run(DesktopAction::ClipboardRead, &fake).await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert_eq!(out.content, CLIPBOARD_FAILED);
    assert_no_secret_leak(&out);
}

/// Ronda 1 (SF M1): `gsettings` pudo escribir aunque venciera el plazo; no se da por no hecho.
#[tokio::test]
async fn a_timeout_of_gsettings_may_have_landed() {
    let w = World::new();
    let image = w.png("fondo.png");
    let fake = FakeRunner::new(vec![timed_out()]);
    let out = w.run(wallpaper(image.clone()), &fake).await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert_eq!(out.content, UNCONFIRMED);
    assert_eq!(fake.calls().len(), 1);
    assert_no_secret_leak(&out);

    let fake = FakeRunner::new(vec![FakeRunner::ok(""), timed_out()]);
    let out = w.run(wallpaper(image), &fake).await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert_eq!(out.content, DARK_UNCONFIRMED);
    assert_no_secret_leak(&out);
}

#[tokio::test]
async fn cancelling_the_dark_key_says_the_light_one_already_changed() {
    let w = World::new();
    let image = w.png("fondo.png");
    let fake = FakeRunner::new(vec![FakeRunner::ok(""), cancelled()]);
    let out = w.run(wallpaper(image), &fake).await;
    assert_eq!(out.outcome, Outcome::Cancelled, "{}", out.content);
    assert_eq!(out.content, DARK_CANCELLED);
    assert_eq!(fake.calls().len(), 2);
}

#[tokio::test]
async fn a_cancelled_token_launches_nothing() {
    let w = World::new();
    w.app_file("firefox.desktop", "Firefox");
    let image = w.png("fondo.png");
    let cancel = CancellationToken::new();
    cancel.cancel();
    for action in [
        url("https://ejemplo.com/"),
        search("hola"),
        app("Firefox"),
        copy("hola"),
        DesktopAction::ClipboardRead,
        wallpaper(image),
    ] {
        let fake = FakeRunner::new(oks(2));
        let out = w.run_with(action.clone(), &fake, &cancel).await;
        assert_eq!(
            out.outcome,
            Outcome::Cancelled,
            "{action:?}: {}",
            out.content
        );
        assert_eq!(out.content, NOT_LAUNCHED, "{action:?}");
        assert_nothing_launched(&fake);
    }
}

#[tokio::test]
async fn cancelling_while_a_detached_launch_runs_says_the_order_may_have_landed() {
    let w = World::new();
    let fake = FakeRunner::new(vec![cancelled()]);
    let out = w.run(url("https://ejemplo.com/"), &fake).await;
    assert_eq!(out.outcome, Outcome::Cancelled, "{}", out.content);
    assert_eq!(out.content, MAY_HAVE_LANDED);
}

// ---- otras acciones ----

#[tokio::test]
async fn an_action_that_is_not_for_the_desktop_is_not_executed() {
    let w = World::new();
    let fake = FakeRunner::new(oks(1));
    let other = Action::Fs(FsAction::Read {
        path: w.home.path().join("a.txt"),
    });
    let a = auth(other, &w.env());
    let out = w.run_auth(&a, &fake, &CancellationToken::new()).await;
    assert_eq!(out.outcome, Outcome::NotExecuted, "{}", out.content);
    assert_eq!(out.content, "no es una acción de escritorio; no se ejecutó");
    assert_nothing_launched(&fake);
}

// ---- el despacho desde el `Executor` ----

fn executor(w: &World, fake: &FakeRunner) -> Executor<FakeRunner> {
    Executor::new(fake.clone()).with_desktop_dirs(w.bins(), w.app_dirs())
}

#[tokio::test]
async fn the_executor_dispatches_every_desktop_action_to_its_handler() {
    let w = World::new();
    let file = w.app_file("firefox.desktop", "Firefox");
    let image = w.png("fondo.png");
    let file = file.to_string_lossy().into_owned();

    let fake = FakeRunner::new(oks(1));
    let out = executor(&w, &fake)
        .run(
            auth(Action::Desktop(url("https://ejemplo.com/")), &w.env()),
            &CancellationToken::new(),
        )
        .await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(
        fake.argvs(),
        [w.detached("xdg-open", &["https://ejemplo.com/"])]
    );

    let fake = FakeRunner::new(oks(1));
    let out = executor(&w, &fake)
        .run(
            auth(Action::Desktop(app("firefox")), &w.env()),
            &CancellationToken::new(),
        )
        .await;
    assert_eq!(
        out.content, "pedí abrir Firefox; no compruebo que ya se vea",
        "{}",
        out.content
    );
    assert_eq!(fake.argvs(), [w.detached("gio", &["launch", &file])]);

    let fake = FakeRunner::new(oks(0));
    let out = executor(&w, &fake)
        .run(
            auth(Action::Desktop(DesktopAction::ListApps), &w.env()),
            &CancellationToken::new(),
        )
        .await;
    assert_eq!(out.content, "Firefox", "{}", out.content);
    assert_nothing_launched(&fake);

    let fake = FakeRunner::new(vec![FakeRunner::ok("copiado")]);
    let out = executor(&w, &fake)
        .run(
            auth(Action::Desktop(DesktopAction::ClipboardRead), &w.env()),
            &CancellationToken::new(),
        )
        .await;
    assert_eq!(out.content, "copiado", "{}", out.content);

    let fake = FakeRunner::new(oks(1));
    let out = executor(&w, &fake)
        .run(
            auth(Action::Desktop(copy("hola")), &w.env()),
            &CancellationToken::new(),
        )
        .await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(fake.argvs(), [w.detached("wl-copy", &["--", "hola"])]);

    let fake = FakeRunner::new(oks(2));
    let out = executor(&w, &fake)
        .run(
            auth(Action::Desktop(wallpaper(image)), &w.env()),
            &CancellationToken::new(),
        )
        .await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(fake.calls().len(), 2);
}

/// F5-U06: la captura da una imagen además del texto, así que solo va por `run_screenshot`; por
/// `run` es un fallo de programa y el portal no se llama.
#[tokio::test]
async fn screenshot_runs_only_through_run_screenshot() {
    let w = World::new();
    let fake = FakeRunner::new(oks(1));
    let shots = TempDir::new().expect("tempdir");
    let portal = FakePortal::saving(shots.path(), PNG);
    let exec = executor(&w, &fake).with_screenshot_portal(portal.clone());
    let shot = || auth(Action::Desktop(DesktopAction::Screenshot), &w.env());
    let out = exec.run(shot(), &CancellationToken::new()).await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert_eq!(portal.calls(), 0, "por `run` no se captura");
    let part = exec.run_screenshot(shot(), &CancellationToken::new()).await;
    assert!(part.is_ok(), "{part:?}");
    assert_eq!(portal.calls(), 1);
    assert_nothing_launched(&fake);
}

/// F4-U04: `close_app` ya no es «todavía no disponible». Sin la isla es un error, y nada se lanza
/// (el cierre es de la isla; el demonio no hace `kill` ni `pkill` ni lanza nada).
#[tokio::test]
async fn close_app_without_the_island_is_an_error_and_launches_nothing() {
    let w = World::new();
    let fake = FakeRunner::new(oks(1));
    let out = executor(&w, &fake)
        .run(
            auth(
                Action::Desktop(DesktopAction::CloseApp {
                    name: "firefox".to_owned(),
                }),
                &w.env(),
            ),
            &CancellationToken::new(),
        )
        .await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert_eq!(out.content, "No puedo cerrar apps sin la isla de Dayana");
    assert_nothing_launched(&fake);
}

// ---- ronda 1 de la G2 ----

/// Root lee los archivos en modo 0o000: la prueba no tendría sentido.
fn running_as_root() -> bool {
    rustix::process::geteuid().is_root()
}

/// Un `.desktop` que no se puede leer (modo 0o000).
fn unreadable(dir: &Path, file: &str) {
    let path = World::put(dir, file, entry("Ilegible"));
    fs::set_permissions(path, fs::Permissions::from_mode(0o000)).expect("permisos");
}

/// Devuelve los permisos a una carpeta al terminar, aunque la prueba falle: si no, el `TempDir` no
/// se podría borrar.
struct Restore(PathBuf);

impl Drop for Restore {
    fn drop(&mut self) {
        if let Err(e) = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o700)) {
            eprintln!("no se pudieron devolver los permisos de {:?}: {e}", self.0);
        }
    }
}

#[tokio::test]
async fn an_unreadable_desktop_file_is_reported_and_never_turns_into_a_false_answer() {
    if running_as_root() {
        eprintln!("se salta: root lee los archivos en modo 0o000");
        return;
    }
    let w = World::new();
    unreadable(w.apps.path(), "ilegible.desktop");
    w.app_file("firefox.desktop", "Firefox");

    // La lista lleva el aviso.
    let fake = FakeRunner::new(oks(0));
    let out = w.run(DesktopAction::ListApps, &fake).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(out.content, format!("Firefox\n{APPS_PARTIAL}"));

    // Sin coincidencias, no se afirma que no exista.
    let fake = FakeRunner::new(oks(1));
    let out = w.run(app("inexistente"), &fake).await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert_eq!(out.content, NO_APP_UNSURE);
    assert_nothing_launched(&fake);

    // Un único acierto se abre, con el aviso.
    let fake = FakeRunner::new(oks(1));
    let out = w.run(app("firefox"), &fake).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(
        out.content,
        format!("pedí abrir Firefox; no compruebo que ya se vea\n{OPENED_PARTIAL}")
    );
    assert_eq!(fake.calls().len(), 1);
}

#[tokio::test]
async fn without_any_readable_app_it_is_an_error_and_not_an_empty_list() {
    if running_as_root() {
        eprintln!("se salta: root lee los archivos en modo 0o000");
        return;
    }
    // Un archivo ilegible.
    let w = World::new();
    unreadable(w.apps.path(), "ilegible.desktop");
    let fake = FakeRunner::new(oks(0));
    let out = w.run(DesktopAction::ListApps, &fake).await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert_eq!(out.content, APPS_FAILED);

    // Una carpeta ilegible y la otra sin nada.
    let w = World::new();
    let _restore = Restore(w.apps.path().to_path_buf());
    fs::set_permissions(w.apps.path(), fs::Permissions::from_mode(0o000)).expect("permisos");
    let fake = FakeRunner::new(oks(0));
    let out = w.run(DesktopAction::ListApps, &fake).await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert_eq!(out.content, APPS_FAILED);
}

#[tokio::test]
async fn when_no_app_folder_exists_nothing_is_claimed_to_be_missing() {
    let w = World::new();
    let gone = vec![
        w.home.path().join("no-existe"),
        w.home.path().join("tampoco"),
    ];
    let a = auth(Action::Desktop(DesktopAction::ListApps), &w.env());
    let fake = FakeRunner::new(oks(1));
    let cancel = CancellationToken::new();
    let out = run_in(&fake, &a, &cancel, &w.bins(), &gone, &fake_env).await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert_eq!(out.content, APPS_FAILED);

    let a = auth(Action::Desktop(app("firefox")), &w.env());
    let out = run_in(&fake, &a, &cancel, &w.bins(), &gone, &fake_env).await;
    assert_eq!(out.content, NO_APP_UNSURE);
    assert_nothing_launched(&fake);
}

/// SF A1: solo los mensajes conocidos de `wl-paste` dicen «vacío»; otro fallo no lo esconde.
#[tokio::test]
async fn clipboard_read_with_an_unknown_failure_is_not_an_empty_clipboard() {
    let w = World::new();
    let broken = CmdOutput {
        exit_code: Some(1),
        stderr: b"Failed to connect to a Wayland server SECRETO-DEL-STDERR".to_vec(),
        ..FakeRunner::ok("")
    };
    let fake = FakeRunner::new(vec![broken]);
    let out = w.run(DesktopAction::ClipboardRead, &fake).await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert_eq!(out.content, CLIPBOARD_FAILED);
    assert_no_secret_leak(&out);

    for known in ["No selection", "no suitable type of content copied"] {
        let empty = CmdOutput {
            exit_code: Some(1),
            stderr: known.as_bytes().to_vec(),
            ..FakeRunner::ok("")
        };
        let fake = FakeRunner::new(vec![empty]);
        let out = w.run(DesktopAction::ClipboardRead, &fake).await;
        assert_eq!(out.content, EMPTY_CLIPBOARD, "{known}");
    }
}

/// SEC M1: lo leído pasa por `hide_secrets`.
#[tokio::test]
async fn clipboard_read_hides_known_secrets() {
    let w = World::new();
    let fake = FakeRunner::new(vec![FakeRunner::ok(
        "usuario: ana\npassword=hunter2\nAuthorization: Bearer abc.def",
    )]);
    let out = w.run(DesktopAction::ClipboardRead, &fake).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert!(out.content.starts_with("usuario: ana\n"), "{}", out.content);
    assert!(!out.content.contains("hunter2"), "{}", out.content);
    assert!(!out.content.contains("abc.def"), "{}", out.content);
    assert!(out.content.contains("password=***"), "{}", out.content);
}

/// De extremo a extremo (PT M2): `parse` guarda la forma normalizada, que es lo que enseña la
/// ventana y lo que se abre.
#[tokio::test]
async fn the_window_shows_and_opens_the_normalised_url() {
    let w = World::new();
    let args = serde_json::json!({ "action": "open_url", "url": "HTTP://Ejemplo.COM" });
    let action = Action::parse("desktop", &args, &w.env()).expect("válida");
    let text = describe(&action, &Risk::Confirm(Reason::External), "").expect("ventana");
    assert_eq!(text.detail(), "Dirección: http://ejemplo.com/");
    let fake = FakeRunner::new(oks(1));
    let a = authorize(action, &env(w.home.path(), true), Some(approved())).expect("autorizada");
    let out = w.run_auth(&a, &fake, &CancellationToken::new()).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(
        fake.argvs(),
        [w.detached("xdg-open", &["http://ejemplo.com/"])]
    );
}

/// SEC B2: la ventana de `clipboard_write` dice cuántas líneas y bytes se copian.
#[test]
fn the_clipboard_write_window_tells_lines_and_bytes() {
    let window = |content: &str| {
        let action = Action::Desktop(copy(content));
        describe(&action, &Risk::Confirm(Reason::External), "")
            .expect("ventana")
            .detail()
            .to_owned()
    };
    assert_eq!(window("hola"), "Texto (1 línea, 4 bytes): hola");
    assert_eq!(window("a\nbb\nc"), "Texto (3 líneas, 6 bytes): a\\nbb\\nc");
    assert!(window("ñ").starts_with("Texto (1 línea, 2 bytes)"));
}

/// PT M4: la URL de una consulta de 500 `ñ` pasa de 2 048 caracteres y se abre igual, a propósito:
/// la construye Dayana y la ventana enseña la consulta, no la URL.
#[tokio::test]
async fn a_long_non_ascii_search_opens_although_its_url_passes_2048_characters() {
    let w = World::new();
    let fake = FakeRunner::new(oks(1));
    let out = w.run(search(&"ñ".repeat(500)), &fake).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    let argv = fake.argvs().remove(0);
    let opened = argv.last().expect("la url");
    assert!(opened.starts_with("https://www.google.com/search?q=%C3%B1"));
    assert!(opened.chars().count() > 2_048, "{}", opened.len());
}

/// PT B7: `l/../fondo.png` con `l` dentro de `~/.ssh`: el disco cae en `~/.ssh/fondo.png`, y el
/// texto, en `~/fondo.png`. Se clasifica con la del disco. Y desde la G2 de F2 (SEC B5), como en
/// `fs`, la aprobación de lo que mostró la ventana (`~/l/../fondo.png`) no vale para la ruta real
/// protegida: no se pone ninguna de las dos. Que la URI es la ruta real lo prueba
/// `image_uri_is_the_real_path_without_links_or_dot_dot`.
#[tokio::test]
async fn dot_dot_after_a_link_into_ssh_is_protected_and_its_approval_does_not_cover_the_real_image()
{
    let w = World::new();
    w.png(".ssh/fondo.png");
    fs::create_dir_all(w.home.path().join(".ssh/sub")).expect("carpeta");
    w.png("fondo.png"); // el señuelo que leería quien resuelva `..` sobre el texto
    symlink(w.home.path().join(".ssh/sub"), w.home.path().join("l")).expect("enlace");
    let asked = w.home.path().join("l/../fondo.png");
    let action = Action::Desktop(wallpaper(asked));
    assert!(
        authorize(action.clone(), &w.env(), None).is_err(),
        "pide aprobación"
    );
    let a = authorize(action, &w.env(), Some(approved())).expect("autorizada");
    assert_eq!(a.risk(), Risk::Confirm(Reason::ProtectedPath));
    let fake = FakeRunner::new(oks(2));
    let out = w.run_auth(&a, &fake, &CancellationToken::new()).await;
    assert_eq!(out.outcome, Outcome::NotExecuted, "{}", out.content);
    assert_eq!(out.content, IMAGE_CHANGED);
    assert_nothing_launched(&fake);
}

/// R M1: `/proc/self/fd/N` da `Confirm` sin resolverse, así que una aprobación de ruta protegida
/// pasaría la primera comprobación aunque lleve a algo prohibido. La de la ruta real lo para.
/// `/proc/self/root/…`, con resto tras el enlace, ya se niega al autorizar (F2-U02b).
#[tokio::test]
async fn a_path_through_proc_self_root_into_a_forbidden_folder_is_never_applied() {
    let w = World::new();
    let forbidden = w.png(".config/gcloud/foto.png");
    let through_proc = Path::new("/proc/self/root").join(
        forbidden
            .strip_prefix("/")
            .expect("la ruta del TempDir es absoluta"),
    );
    let r = authorize(
        Action::Desktop(wallpaper(through_proc)),
        &w.env(),
        Some(approved()),
    );
    assert!(matches!(r, Err(Denied::Forbidden(_))), "{r:?}");
    // El descriptor sigue abierto hasta el final: `/proc/self/fd/N` es de este proceso.
    let open = fs::File::open(&forbidden).expect("abrir la imagen");
    let through_fd = PathBuf::from(format!("/proc/self/fd/{}", open.as_raw_fd()));
    let a = authorize(
        Action::Desktop(wallpaper(through_fd)),
        &w.env(),
        Some(approved()),
    )
    .expect("autorizada como protegida");
    assert_eq!(a.risk(), Risk::Confirm(Reason::ProtectedPath));
    let fake = FakeRunner::new(oks(2));
    let out = w.run_auth(&a, &fake, &CancellationToken::new()).await;
    assert_eq!(out.outcome, Outcome::NotExecuted, "{}", out.content);
    assert_eq!(out.content, IMAGE_CHANGED);
    assert_nothing_launched(&fake);
}

// ---------- F5-U06: mirar la pantalla (RF-08.12, D-13, D-26, P-29, R-11, R-49) ----------
//
// Contrato nuevo (lo que estas pruebas exigen; hoy no existe):
// - `tools::desktop`:
//   - `portal_path(&str) -> Result<PathBuf, _>`: solo `file://` (`reqwest::Url::to_file_path`).
//   - `CaptureMeta { is_file, uid, mtime, len }` (campos `pub`; `CaptureMeta::of(&fs::Metadata)`).
//   - `check_capture(&CaptureMeta, head: &[u8], uid, since: SystemTime) -> Result<(), _>`.
//   - `FileId = (u64, u64)` (dev, ino).
//   - `read_capture(&Path, uid, since) -> Result<(Vec<u8>, FileId), _>`: O_NOFOLLOW, fstat del
//     mismo fd, `check_capture` y lectura entera.
//   - `remove_capture(&Path, FileId) -> io::Result<bool>`: borra solo si `(dev, ino)` no cambió.
//   - `trait ScreenshotPortal: Debug + Send + Sync { fn screenshot(&self) -> Pin<Box<dyn Future<
//     Output = Result<String /*URI*/, PortalError>> + Send + '_>> }` y `PortalError::Denied`.
// - `Executor::{with_screenshot_portal(Arc<dyn ScreenshotPortal>), with_alerts(Arc<AlertStore>),
//   run_screenshot(Authorized, &CancellationToken) -> (ToolOutput, Option<Part>)}`.
// - `Router::vision_available() -> bool` (tests/turn.rs).

const MIB8: u64 = 8 * 1024 * 1024;

fn own_uid(dir: &Path) -> u32 {
    use std::os::unix::fs::MetadataExt;
    fs::metadata(dir).expect("metadatos").uid()
}

/// Metadatos válidos: archivo normal, del uid 1000, reciente y pequeño.
fn good_meta(since: SystemTime) -> CaptureMeta {
    CaptureMeta {
        is_file: true,
        uid: 1000,
        mtime: since + secs(1),
        len: 1024,
    }
}

#[test]
fn screenshot_is_allow_without_approval_even_when_tainted() {
    let w = World::new();
    for tainted in [false, true] {
        let a = authorize(
            Action::Desktop(DesktopAction::Screenshot),
            &env(w.home.path(), tainted),
            None,
        )
        .expect("screenshot no pide aprobación");
        assert_eq!(a.risk(), Risk::Allow, "tainted = {tainted}");
    }
}

#[test]
fn portal_path_decodes_file_uris_and_rejects_the_rest() {
    assert_eq!(
        portal_path("file:///tmp/a%20b/c%C3%B3.png").expect("file://"),
        PathBuf::from("/tmp/a b/có.png")
    );
    assert!(portal_path("http://ejemplo.com/a.png").is_err());
    assert!(portal_path("file://otro-host/tmp/a.png").is_err());
    assert!(portal_path("/tmp/a.png").is_err());
    assert!(portal_path("").is_err());
}

#[test]
fn check_capture_accepts_a_good_capture_and_rejects_each_defect() {
    let since = SystemTime::now();
    let good = good_meta(since);
    check_capture(&good, PNG, 1000, since).expect("la captura válida pasa");
    // Justo en el límite: pasa; un byte más, no.
    let edge = CaptureMeta { len: MIB8, ..good };
    check_capture(&edge, PNG, 1000, since).expect("8 MiB exactos");

    let cases: Vec<(&str, CaptureMeta, &[u8], u32)> = vec![
        ("no es PNG", good, b"\xff\xd8\xff\xe0JFIF\0\0\0\0", 1000),
        ("cabeza vacía", good, b"", 1000),
        ("firma truncada", good, &PNG[..4], 1000),
        (
            "más de 8 MiB",
            CaptureMeta {
                len: MIB8 + 1,
                ..good
            },
            PNG,
            1000,
        ),
        ("de otro uid", CaptureMeta { uid: 0, ..good }, PNG, 1000),
        (
            "anterior a la petición",
            CaptureMeta {
                mtime: since - secs(5),
                ..good
            },
            PNG,
            1000,
        ),
        (
            "no es un archivo normal",
            CaptureMeta {
                is_file: false,
                ..good
            },
            PNG,
            1000,
        ),
    ];
    for (why, meta, head, uid) in cases {
        assert!(check_capture(&meta, head, uid, since).is_err(), "{why}");
    }
}

#[test]
fn check_capture_tells_a_foreign_file_from_an_unusable_capture() {
    let since = SystemTime::now();
    let good = good_meta(since);
    let big = CaptureMeta {
        len: MIB8 + 1,
        ..good
    };
    // Un PNG nuestro que no se puede adjuntar: se borra.
    assert!(matches!(
        check_capture(&big, PNG, 1000, since),
        Err(Rejected::Unusable(_))
    ));
    // Lo que no es un PNG reciente nuestro no se toca, aunque además pese más de 8 MiB.
    for (meta, head, uid) in [
        (big, &b"no soy un PNG"[..], 1000),
        (good, PNG, 0),
        (
            CaptureMeta {
                is_file: false,
                ..big
            },
            PNG,
            1000,
        ),
    ] {
        assert!(matches!(
            check_capture(&meta, head, uid, since),
            Err(Rejected::NotOurs(_))
        ));
    }
}

#[test]
fn read_capture_returns_the_bytes_and_remove_capture_deletes_it() {
    let dir = TempDir::new().expect("tempdir");
    let uid = own_uid(dir.path());
    let file = dir.path().join("c.png");
    fs::write(&file, PNG).expect("escribir");
    let since = SystemTime::now() - secs(60);
    let capture = read_capture(&file, uid, since).expect("leer");
    assert_eq!(capture.bytes, PNG);
    assert!(
        remove_capture(&file, capture.id).expect("borrar"),
        "debía borrarlo"
    );
    assert!(!file.exists(), "el temporal se borra tras leerlo");
}

#[test]
fn remove_capture_keeps_a_file_that_replaced_the_original() {
    let dir = TempDir::new().expect("tempdir");
    let uid = own_uid(dir.path());
    let file = dir.path().join("c.png");
    fs::write(&file, PNG).expect("escribir");
    let id = read_capture(&file, uid, SystemTime::now() - secs(60))
        .expect("leer")
        .id;
    // Otro archivo ocupa la ruta (rename: su inodo es distinto del que se leyó).
    let other = dir.path().join("otro.png");
    fs::write(&other, b"ajeno").expect("escribir");
    fs::rename(&other, &file).expect("reemplazar");
    assert!(
        !remove_capture(&file, id).expect("sin error"),
        "no era el mismo"
    );
    assert_eq!(fs::read(&file).expect("sigue ahí"), b"ajeno");
}

#[test]
fn read_capture_rejects_symlinks_foreign_owners_and_stale_or_non_png_files() {
    let dir = TempDir::new().expect("tempdir");
    let uid = own_uid(dir.path());
    let since = SystemTime::now() - secs(60);
    let real = dir.path().join("real.png");
    fs::write(&real, PNG).expect("escribir");
    read_capture(&real, uid, since).expect("control: la captura válida se lee");

    let link = dir.path().join("enlace.png");
    symlink(&real, &link).expect("enlace");
    assert!(read_capture(&link, uid, since).is_err(), "enlace simbólico");
    assert!(real.exists(), "el destino del enlace no se toca");

    assert!(read_capture(&real, uid + 1, since).is_err(), "otro uid");
    let future = SystemTime::now() + secs(3600);
    assert!(read_capture(&real, uid, future).is_err(), "mtime anterior");
    let text = dir.path().join("texto.png");
    fs::write(&text, b"no soy un PNG").expect("escribir");
    assert!(read_capture(&text, uid, since).is_err(), "firma no PNG");
    assert!(read_capture(&dir.path().join("nada.png"), uid, since).is_err());
}

/// M1 de la G2: solo se borra un PNG reciente nuestro. Lo viejo, lo ajeno, lo que no es PNG y una
/// FIFO no se marcan para borrar; un PNG nuestro de más de 8 MiB, sí.
#[test]
fn read_capture_only_marks_our_recent_png_for_removal() {
    let dir = TempDir::new().expect("tempdir");
    let uid = own_uid(dir.path());
    let since = SystemTime::now() - secs(60);
    let file = dir.path().join("vieja.png");
    fs::write(&file, PNG).expect("escribir");
    let stale = read_capture(&file, uid, SystemTime::now() + secs(3600)).expect_err("vieja");
    assert_eq!(stale.removable(), None, "no es la captura pedida");
    let foreign = read_capture(&file, uid + 1, since).expect_err("ajena");
    assert_eq!(foreign.removable(), None, "no es del usuario");
    let text = dir.path().join("texto.png");
    fs::write(&text, b"no soy un PNG").expect("escribir");
    let not_png = read_capture(&text, uid, since).expect_err("no PNG");
    assert_eq!(not_png.removable(), None, "sin firma PNG no se borra");

    let fifo = dir.path().join("fifo.png");
    rustix::fs::mknodat(
        rustix::fs::CWD,
        &fifo,
        rustix::fs::FileType::Fifo,
        rustix::fs::Mode::from_raw_mode(0o600),
        0,
    )
    .expect("mkfifo");
    let not_file = read_capture(&fifo, uid, since).expect_err("FIFO");
    assert_eq!(not_file.removable(), None, "una FIFO no se borra");

    let big = dir.path().join("grande.png");
    let mut bytes = PNG.to_vec();
    bytes.resize(usize::try_from(MIB8).expect("cabe") + 1, 0);
    fs::write(&big, &bytes).expect("escribir");
    let too_big = read_capture(&big, uid, since).expect_err("más de 8 MiB");
    let id = too_big.removable().expect("es nuestra: se borra");
    assert!(remove_capture(&big, id).expect("borrar"));
    assert!(!big.exists());
}

fn screenshot_executor(portal: Arc<FakePortal>, alerts: Arc<AlertStore>) -> Executor<FakeRunner> {
    Executor::new(FakeRunner::new(oks(1)))
        .with_screenshot_portal(portal)
        .with_alerts(alerts)
}

fn alert_texts(alerts: &AlertStore) -> Vec<(Level, String)> {
    alerts
        .snapshot()
        .into_iter()
        .map(|a| (a.level, a.text))
        .collect()
}

fn shot_auth(w: &World) -> Authorized {
    authorize(Action::Desktop(DesktopAction::Screenshot), &w.env(), None).expect("sin aprobación")
}

#[tokio::test]
async fn run_screenshot_attaches_the_png_deletes_the_temp_and_raises_the_alert() {
    let w = World::new();
    let shots = TempDir::new().expect("tempdir");
    let portal = FakePortal::saving(shots.path(), PNG);
    let alerts = AlertStore::new();
    let part = screenshot_executor(portal.clone(), alerts.clone())
        .run_screenshot(shot_auth(&w), &CancellationToken::new())
        .await
        .expect("captura");
    assert_eq!(
        part,
        Part::Image {
            mime: "image/png".to_owned(),
            data: Arc::from(PNG),
        }
    );
    assert_eq!(portal.calls(), 1);
    assert!(
        !portal.file().exists(),
        "el PNG ya no está donde lo dejó GNOME"
    );
    assert_eq!(
        alert_texts(&alerts),
        [(Level::Info, "Capturé la pantalla".to_owned())]
    );
}

/// A1 del cierre de F5: dos capturas seguidas dejan dos anuncios (el aviso repetido vuelve a
/// ponerse y a decirse), en un solo hueco de la isla.
#[tokio::test]
async fn two_screenshots_in_a_row_announce_twice() {
    let w = World::new();
    let shots = TempDir::new().expect("tempdir");
    let portal = FakePortal::saving(shots.path(), PNG);
    let (tx, mut said) = tokio::sync::mpsc::channel(8);
    let alerts = AlertStore::with_announcer(tx);
    let executor = Executor::new(FakeRunner::new(oks(2)))
        .with_screenshot_portal(portal.clone())
        .with_alerts(alerts.clone());
    for _ in 0..2 {
        executor
            .run_screenshot(shot_auth(&w), &CancellationToken::new())
            .await
            .expect("captura");
    }
    assert_eq!(portal.calls(), 2);
    let mut got = Vec::new();
    while let Ok(t) = said.try_recv() {
        got.push(t);
    }
    assert_eq!(got, ["Capturé la pantalla", "Capturé la pantalla"]);
    assert_eq!(
        alert_texts(&alerts),
        [(Level::Info, "Capturé la pantalla".to_owned())]
    );
}

#[tokio::test]
async fn run_screenshot_without_a_granted_capture_or_a_portal_is_an_error_without_image() {
    let w = World::new();
    let shots = TempDir::new().expect("tempdir");
    let alerts = AlertStore::new();
    // El usuario no concede la captura.
    let out = screenshot_executor(FakePortal::denying(shots.path()), alerts.clone())
        .run_screenshot(shot_auth(&w), &CancellationToken::new())
        .await
        .expect_err("denegada");
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    // Sin portal (sin bus de sesión): falla cerrado.
    let out = Executor::new(FakeRunner::new(oks(1)))
        .with_alerts(alerts.clone())
        .run_screenshot(shot_auth(&w), &CancellationToken::new())
        .await
        .expect_err("sin portal");
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert!(alerts.snapshot().is_empty(), "sin captura no hay aviso");
}

#[tokio::test]
async fn run_screenshot_rejects_a_portal_file_that_is_not_a_png() {
    let w = World::new();
    let shots = TempDir::new().expect("tempdir");
    let portal = FakePortal::saving(shots.path(), b"no soy un PNG");
    let alerts = AlertStore::new();
    let out = screenshot_executor(portal.clone(), alerts.clone())
        .run_screenshot(shot_auth(&w), &CancellationToken::new())
        .await
        .expect_err("no es PNG");
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    // Sin firma PNG no es la captura pedida: no se borra (M1 de la G2).
    assert!(portal.file().exists(), "lo que no es PNG no se borra");
    // D-13: la pantalla se capturó igual, aunque no se adjunte (M3 de la G2).
    assert_eq!(
        alert_texts(&alerts),
        [(Level::Info, "Capturé la pantalla".to_owned())]
    );
}

/// Un portal que no contesta nunca (un diálogo abierto, un portal colgado); cuenta las llamadas.
#[derive(Debug, Default)]
struct SilentPortal {
    calls: std::sync::atomic::AtomicUsize,
}

impl SilentPortal {
    fn calls(&self) -> usize {
        self.calls.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl ScreenshotPortal for SilentPortal {
    fn screenshot(
        &self,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<String, PortalError>> + Send + '_>>
    {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Box::pin(std::future::pending())
    }
}

/// M9 de la G2: una sola captura en vuelo en el ejecutor, contando la limpieza tardía; al acabar
/// esta (155 s tras soltarla el turno), ya se puede pedir otra.
#[tokio::test(start_paused = true)]
async fn only_one_capture_is_in_flight_until_its_late_cleanup_ends() {
    let w = World::new();
    let portal = Arc::new(SilentPortal::default());
    let exec = Executor::new(FakeRunner::new(oks(1))).with_screenshot_portal(portal.clone());
    let never = CancellationToken::new();
    let go = || exec.run_screenshot(shot_auth(&w), &never);
    let first = go().await.expect_err("fuera de plazo");
    assert_eq!(first.outcome, Outcome::Error, "{}", first.content);
    let busy = go().await.expect_err("ocupado");
    assert_eq!(busy.outcome, Outcome::NotExecuted);
    assert!(
        busy.content
            .contains("todavía estoy esperando la captura anterior"),
        "{}",
        busy.content
    );
    assert_eq!(portal.calls(), 1, "la segunda no llega al portal");
    tokio::time::sleep(secs(154)).await;
    let still = go().await.expect_err("aún ocupado");
    assert_eq!(still.outcome, Outcome::NotExecuted, "{}", still.content);
    tokio::time::sleep(secs(2)).await;
    let again = go().await.expect_err("fuera de plazo otra vez");
    assert_eq!(again.outcome, Outcome::Error, "{}", again.content);
    assert_eq!(portal.calls(), 2, "tras la limpieza se puede pedir otra");
}

/// Un portal que contesta tarde (el primer permiso del portal, R-11): deja el PNG al cabo de `after`.
#[derive(Debug)]
struct LatePortal {
    file: PathBuf,
    after: Duration,
}

impl ScreenshotPortal for LatePortal {
    fn screenshot(
        &self,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<String, PortalError>> + Send + '_>>
    {
        Box::pin(async move {
            tokio::time::sleep(self.after).await;
            fs::write(&self.file, PNG).expect("escribir la captura");
            Ok(reqwest::Url::from_file_path(&self.file)
                .expect("ruta absoluta")
                .to_string())
        })
    }
}

#[tokio::test]
async fn run_screenshot_stops_waiting_for_the_portal_when_cancelled() {
    let w = World::new();
    let alerts = AlertStore::new();
    let exec = Executor::new(FakeRunner::new(oks(1)))
        .with_screenshot_portal(Arc::new(SilentPortal::default()))
        .with_alerts(alerts.clone());
    let cancel = CancellationToken::new();
    let (got, ()) = tokio::join!(exec.run_screenshot(shot_auth(&w), &cancel), async {
        tokio::time::sleep(Duration::from_millis(20)).await;
        cancel.cancel();
    });
    let out = got.expect_err("cancelada");
    assert_eq!(out.outcome, Outcome::Cancelled, "{}", out.content);
    assert!(alerts.snapshot().is_empty());
}

#[tokio::test(start_paused = true)]
async fn run_screenshot_gives_up_on_the_portal_after_30_seconds() {
    let w = World::new();
    let exec = Executor::new(FakeRunner::new(oks(1)))
        .with_screenshot_portal(Arc::new(SilentPortal::default()));
    let start = tokio::time::Instant::now();
    let out = exec
        .run_screenshot(shot_auth(&w), &CancellationToken::new())
        .await
        .expect_err("fuera de plazo");
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert_eq!(start.elapsed(), secs(30));
}

/// Espera, en tiempo real, a que el hilo de la limpieza tardía acabe con `file`.
async fn wait_gone(file: &Path) -> bool {
    for _ in 0..200 {
        tokio::time::sleep(secs(1)).await;
        if !file.exists() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    false
}

/// M2 de la G2: el turno deja de esperar a los 30 s, pero el PNG que llega después se borra igual,
/// sin adjuntarlo ni avisar de él.
#[tokio::test(start_paused = true)]
async fn a_capture_that_arrives_after_the_deadline_is_deleted_in_the_background() {
    let w = World::new();
    let shots = TempDir::new().expect("tempdir");
    let file = shots.path().join("tarde.png");
    let portal = LatePortal {
        file: file.clone(),
        after: secs(40),
    };
    let alerts = AlertStore::new();
    let out = Executor::new(FakeRunner::new(oks(1)))
        .with_screenshot_portal(Arc::new(portal))
        .with_alerts(alerts.clone())
        .run_screenshot(shot_auth(&w), &CancellationToken::new())
        .await
        .expect_err("fuera de plazo");
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert!(wait_gone(&file).await, "la captura tardía se borra");
    assert!(alerts.snapshot().is_empty(), "sin aviso de la tardía");
}

/// Lo mismo al cancelar el turno.
#[tokio::test(start_paused = true)]
async fn a_capture_that_arrives_after_a_cancel_is_deleted_in_the_background() {
    let w = World::new();
    let shots = TempDir::new().expect("tempdir");
    let file = shots.path().join("tarde.png");
    let exec =
        Executor::new(FakeRunner::new(oks(1))).with_screenshot_portal(Arc::new(LatePortal {
            file: file.clone(),
            after: secs(10),
        }));
    let cancel = CancellationToken::new();
    let (got, ()) = tokio::join!(exec.run_screenshot(shot_auth(&w), &cancel), async {
        tokio::time::sleep(secs(1)).await;
        cancel.cancel();
    });
    assert_eq!(got.expect_err("cancelada").outcome, Outcome::Cancelled);
    assert!(wait_gone(&file).await, "la captura tardía se borra");
}

// ---- MA-01 (error 17, CC-03): con una clave que sobra, el turno no llega a ejecutar nada ----

/// Si `Action::parse` falla no hay acción que autorizar ni que ejecutar; el turno completo se
/// prueba en `tests/turn.rs`.
#[test]
fn keys_the_action_does_not_read_are_rejected_by_parse() {
    let w = World::new();
    let casos = [
        serde_json::json!({ "action": "media_play", "query": "salsa" }),
        serde_json::json!({ "action": "open_url", "url": "https://ejemplo.com", "name": "x" }),
        serde_json::json!({ "action": "open_app", "name": "Firefox", "url": "https://ejemplo.com" }),
    ];
    for args in casos {
        let r = Action::parse("desktop", &args, &w.env());
        let msg = r.expect_err("debía rechazarse").message().to_owned();
        assert!(msg.contains("no se ejecutó"), "{args}: {msg}");
    }
}

// ---- MA-04: desktop.youtube (RF-07.14). Sin red: aquí solo lo que se decide antes de pedir nada;
// el 200, el 302, el plazo y el tope se prueban con servidor local dentro del crate. ----

fn youtube(q: &str) -> DesktopAction {
    DesktopAction::Youtube {
        query: q.to_owned(),
    }
}

#[test]
fn the_youtube_window_shows_the_query() {
    let action = Action::Desktop(youtube("Destripando la Historia Odiseo"));
    let text = describe(&action, &Risk::Confirm(Reason::External), "").expect("ventana");
    assert_eq!(text.title(), "Buscar en YouTube");
    assert_eq!(text.detail(), "Buscar: Destripando la Historia Odiseo");
}

#[test]
fn youtube_parse_accepts_a_query_and_rejects_a_missing_or_extra_key() {
    let w = World::new();
    let ok = serde_json::json!({ "action": "youtube", "query": "odiseo" });
    assert_eq!(
        Action::parse("desktop", &ok, &w.env()),
        Ok(Action::Desktop(youtube("odiseo")))
    );
    for malo in [
        serde_json::json!({ "action": "youtube" }),
        serde_json::json!({ "action": "youtube", "query": "" }),
        serde_json::json!({ "action": "youtube", "query": "a\u{202E}b" }),
        serde_json::json!({ "action": "youtube", "query": "x".repeat(501) }),
        serde_json::json!({ "action": "youtube", "query": "x", "url": "https://ejemplo.com" }),
    ] {
        assert!(Action::parse("desktop", &malo, &w.env()).is_err(), "{malo}");
    }
    let long = serde_json::json!({ "action": "youtube", "query": "x".repeat(500) });
    assert!(Action::parse("desktop", &long, &w.env()).is_ok());
}

/// `run_in` revalida la consulta: una inválida no pide nada a la red ni lanza nada.
#[tokio::test]
async fn an_invalid_youtube_query_launches_nothing() {
    let w = World::new();
    for q in ["", "   ", "a\nb", "a\u{202E}b", &"x".repeat(501)] {
        let fake = FakeRunner::new(oks(1));
        let out = w.run(youtube(q), &fake).await;
        assert_eq!(out.outcome, Outcome::NotExecuted, "{q:?}: {}", out.content);
        assert_eq!(out.content, BAD_QUERY);
        assert_nothing_launched(&fake);
    }
}

#[tokio::test]
async fn youtube_cancelled_before_starting_launches_nothing() {
    let w = World::new();
    let fake = FakeRunner::new(oks(1));
    let cancel = CancellationToken::new();
    cancel.cancel();
    let out = w.run_with(youtube("odiseo"), &fake, &cancel).await;
    assert_eq!(out.outcome, Outcome::Cancelled, "{}", out.content);
    assert_eq!(out.content, NOT_LAUNCHED);
    assert_nothing_launched(&fake);
}
