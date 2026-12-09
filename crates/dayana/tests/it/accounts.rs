#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

//! MB-10b (RF-06.7, RF-08.10, ADR-44): el estado de las cuentas, lo puro. Sin D-Bus, sin red y sin
//! procesos reales (`FakeRunner`). El cableado por D-Bus está en `src/dbus_mpc_tests.rs`.
//!
//! CONTRATO que fijan estas pruebas (para `gan-generator`), en `dayana::accounts`:
//! - `type AccountRow = (String, String, i64, Vec<String>)`: `(id, estado, desde, concedidos)`.
//! - `google_row(&Secrets, revoked: bool, granted: Option<&[String]>, fresh: Option<&FreshLogin>) -> AccountRow`:
//!   id `google`. `partial` si `has_partial_google()` o si hay trío y se SABE (`granted` `Some`) que
//!   falta el permiso de Calendar; `expired` si hay trío, el compartido está revocado y no hubo un
//!   login nuevo; `connected` si hay trío; si no, `disconnected` (también con solo el cliente).
//!   `desde` = `gcal_since` o 0; `concedidos` = `granted` filtrado con `GoogleApp::scope`.
//!   El 4.º argumento es el login nuevo (`Option<&FreshLogin>`): sus permisos sustituyen a los del
//!   compartido (G2 de MB-10b, SF-A1).
//! - `forge_row(&R: CommandRunner, Forge, dirs: &[PathBuf], home: &Path, lookup, &CancellationToken)`: ids
//!   `github` / `gitlab`. Sin el programa en `dirs`: `missing_tool` y no lanza nada. Si no, lanza
//!   `<ruta>/gh auth status` (o `glab`) con entorno limpio y plazo corto: salida 0 = `connected`; otra
//!   con «not logged in» o «No token» en lo que escribe = `disconnected`; cualquier otra cosa
//!   (sin red) o un plazo agotado = `unknown`. `desde` 0 y `concedidos` vacío.
//! - `GoogleApp::from_key("calendar") == Some(Calendar)`; cualquier otro nombre, `None`.

use crate::common;

use std::fs;
#[cfg(target_os = "linux")]
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use common::fake_runner::FakeRunner;
#[cfg(target_os = "linux")]
use dayana::accounts::google_row as google_row_with;
#[cfg(target_os = "linux")]
use dayana::accounts::{AccountRow, FreshLogin};
use dayana::accounts::{Forge, forge_row};
use dayana::exec::{CmdEnv, CmdMode, CmdOutput};
use dayana::google::GoogleApp;
use dayana_common::config::App;
#[cfg(target_os = "linux")]
use dayana_common::config::AppsOff;
#[cfg(target_os = "linux")]
use dayana_common::secrets::Secrets;
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;

#[cfg(target_os = "linux")]
const ID: &str = "123-abc.apps.googleusercontent.com";
#[cfg(target_os = "linux")]
const SECRET: &str = "GOCSPX-fake_secret";
#[cfg(target_os = "linux")]
const REFRESH: &str = "1//0gFAKE_refresh-token";
const CAL: &str = "https://www.googleapis.com/auth/calendar.events.readonly";
#[cfg(target_os = "linux")]
const OTHER: &str = "https://www.googleapis.com/auth/otro.permiso";
#[cfg(target_os = "linux")]
const SINCE: i64 = 1_700_000_000;

#[cfg(target_os = "linux")]
fn secrets(text: &str) -> (TempDir, Secrets) {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("secrets.toml");
    fs::write(&path, text).expect("secrets");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("chmod");
    let loaded = Secrets::load(&path).expect("cargar");
    (dir, loaded)
}

#[cfg(target_os = "linux")]
fn client() -> String {
    format!("gcal_client_id = \"{ID}\"\ngcal_secret = \"{SECRET}\"\n")
}

#[cfg(target_os = "linux")]
fn full() -> String {
    format!(
        "{}gcal_refresh = \"{REFRESH}\"\ngcal_since = \"{SINCE}\"\n",
        client()
    )
}

#[cfg(target_os = "linux")]
/// La fila de Google como era con solo Calendar: Gmail y Drive apagadas (MC-02 y MC-03 las traen encendidas).
fn google_row(
    s: &Secrets,
    revoked: bool,
    granted: Option<&[String]>,
    fresh: Option<&FreshLogin>,
) -> AccountRow {
    google_row_with(
        s,
        revoked,
        granted,
        fresh,
        AppsOff::default().with(App::Gmail).with(App::Drive),
    )
}

#[cfg(target_os = "linux")]
fn strings(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| (*s).to_owned()).collect()
}

#[cfg(target_os = "linux")]
/// Un login nuevo con esos permisos (`None` = Google no los dijo).
fn fresh(granted: Option<&[&str]>) -> FreshLogin {
    FreshLogin {
        granted: granted.map(strings),
    }
}

fn row(r: &(String, String, i64, Vec<String>)) -> (&str, &str, i64) {
    (r.0.as_str(), r.1.as_str(), r.2)
}

// ---------------------------------------------------------------- GoogleApp::from_key

#[test]
fn from_key_knows_calendar_gmail_and_drive_and_nothing_else() {
    assert_eq!(GoogleApp::from_key("calendar"), Some(GoogleApp::Calendar));
    assert_eq!(GoogleApp::from_key("gmail"), Some(GoogleApp::Gmail));
    assert_eq!(GoogleApp::from_key("drive"), Some(GoogleApp::Drive));
    for other in [
        "",
        "Calendar",
        "Gmail",
        "Drive",
        "calendar ",
        "gmail\0",
        "drive\0",
        "drive ",
    ] {
        assert_eq!(GoogleApp::from_key(other), None, "{other:?}");
    }
}

#[test]
fn every_known_app_round_trips_through_its_key() {
    for app in GoogleApp::ALL {
        assert_eq!(GoogleApp::from_key(app.key()), Some(app), "{app:?}");
    }
}

// ---------------------------------------------------------------- google_row

#[cfg(target_os = "linux")]
#[test]
fn google_without_anything_is_disconnected_with_no_date() {
    let (_d, s) = secrets("");
    let r = google_row(&s, false, None, None);
    assert_eq!(row(&r), ("google", "disconnected", 0));
    assert!(r.3.is_empty());
}

#[cfg(target_os = "linux")]
#[test]
fn google_with_only_the_client_is_disconnected_not_partial() {
    let (_d, s) = secrets(&client());
    assert_eq!(row(&google_row(&s, false, None, None)).1, "disconnected");
}

#[cfg(target_os = "linux")]
#[test]
fn google_with_the_trio_is_connected_and_gives_since() {
    let (_d, s) = secrets(&full());
    assert_eq!(
        row(&google_row(&s, false, None, None)),
        ("google", "connected", SINCE)
    );
}

#[cfg(target_os = "linux")]
#[test]
fn google_trio_without_since_has_date_zero() {
    let text = format!("{}gcal_refresh = \"{REFRESH}\"\n", client());
    let (_d, s) = secrets(&text);
    assert_eq!(
        row(&google_row(&s, false, None, None)),
        ("google", "connected", 0)
    );
}

#[cfg(target_os = "linux")]
#[test]
fn google_with_an_incomplete_trio_is_partial() {
    // Hay refresh pero falta el secret: `has_partial_google`.
    let text = format!("gcal_client_id = \"{ID}\"\ngcal_refresh = \"{REFRESH}\"\n");
    let (_d, s) = secrets(&text);
    assert!(
        s.has_partial_google(),
        "la prueba parte de un trío incompleto"
    );
    let r = google_row(&s, false, None, None);
    assert_eq!(row(&r).1, "partial");
    assert!(r.3.is_empty());
}

#[cfg(target_os = "linux")]
#[test]
fn google_connected_but_missing_the_calendar_scope_is_partial() {
    let (_d, s) = secrets(&full());
    let granted = strings(&[OTHER]);
    let r = google_row(&s, false, Some(&granted), None);
    assert_eq!(
        row(&r).1,
        "partial",
        "falta el permiso de una app encendida"
    );
    assert!(r.3.is_empty(), "un scope ajeno no se publica: {:?}", r.3);
}

#[cfg(target_os = "linux")]
#[test]
fn google_with_unknown_granted_scopes_stays_connected() {
    let (_d, s) = secrets(&full());
    assert_eq!(row(&google_row(&s, false, None, None)).1, "connected");
}

#[cfg(target_os = "linux")]
#[test]
fn google_granted_is_filtered_with_the_known_scopes_only() {
    let (_d, s) = secrets(&full());
    let granted = strings(&[
        OTHER,
        CAL,
        "https://www.googleapis.com/auth/drive.metadata.readonly",
    ]);
    let r = google_row(&s, false, Some(&granted), None);
    assert_eq!(row(&r).1, "connected");
    assert_eq!(r.3, [CAL], "solo los scopes que Dayana conoce");
}

#[cfg(target_os = "linux")]
#[test]
fn google_revoked_without_a_new_login_is_expired() {
    let (_d, s) = secrets(&full());
    assert_eq!(row(&google_row(&s, true, None, None)).1, "expired");
}

#[cfg(target_os = "linux")]
#[test]
fn google_revoked_but_with_a_fresh_login_is_connected() {
    let (_d, s) = secrets(&full());
    assert_eq!(
        row(&google_row(&s, true, None, Some(&fresh(None)))).1,
        "connected"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn google_revoked_but_cleared_from_disk_is_disconnected_not_expired() {
    // Tras `DisconnectGoogle` el compartido queda revocado y el disco, sin refresh.
    let (_d, s) = secrets(&client());
    assert_eq!(row(&google_row(&s, true, None, None)).1, "disconnected");
}

#[cfg(target_os = "linux")]
#[test]
fn google_row_never_contains_a_secret() {
    let (_d, s) = secrets(&full());
    let r = google_row(&s, false, Some(&strings(&[CAL])), None);
    let text = format!("{r:?}");
    for secret in [ID, SECRET, REFRESH] {
        assert!(!text.contains(secret), "`{secret}` en {text}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_fresh_login_with_calendar_hides_the_old_shared_scopes() {
    // G2 de MB-10b (SF-A1): el compartido es del token viejo, sin Calendar; el login nuevo sí lo dio.
    let (_d, s) = secrets(&full());
    let old = strings(&[OTHER]);
    let r = google_row(&s, false, Some(&old), Some(&fresh(Some(&[CAL, OTHER]))));
    assert_eq!(row(&r).1, "connected", "no `partial` por el token viejo");
    assert_eq!(r.3, [CAL]);
    // Y con el compartido revocado (antes de recargar), tampoco `expired`.
    let r = google_row(&s, true, Some(&old), Some(&fresh(Some(&[CAL]))));
    assert_eq!(row(&r).1, "connected");
}

#[cfg(target_os = "linux")]
#[test]
fn a_fresh_login_without_calendar_is_partial() {
    let (_d, s) = secrets(&full());
    let old = strings(&[CAL]);
    let r = google_row(&s, false, Some(&old), Some(&fresh(Some(&[OTHER]))));
    assert_eq!(row(&r).1, "partial", "manda lo concedido en el login nuevo");
    assert!(r.3.is_empty(), "{:?}", r.3);
}

#[cfg(target_os = "linux")]
#[test]
fn a_fresh_login_with_unknown_scopes_is_connected_even_if_the_shared_lacked_calendar() {
    let (_d, s) = secrets(&full());
    let old = strings(&[OTHER]);
    let r = google_row(&s, false, Some(&old), Some(&fresh(None)));
    assert_eq!(row(&r).1, "connected");
    assert!(r.3.is_empty());
}

// ---------------------------------------------------------------- forge_row

/// Una carpeta con `gh` y `glab` (archivos vacíos: `forge_row` solo los busca) y otra vacía.
struct Bin {
    with: TempDir,
    without: TempDir,
}

fn bins() -> Bin {
    let with = tempfile::tempdir().expect("tempdir");
    for tool in ["gh", "glab"] {
        fs::write(with.path().join(tool), "").expect("programa falso");
    }
    Bin {
        with,
        without: tempfile::tempdir().expect("tempdir"),
    }
}

fn out(code: i32, stdout: &str, stderr: &str) -> CmdOutput {
    CmdOutput {
        stdout: stdout.as_bytes().to_vec(),
        stderr: stderr.as_bytes().to_vec(),
        exit_code: Some(code),
        ..FakeRunner::ok("")
    }
}

async fn forge(
    forge: Forge,
    dirs: &[PathBuf],
    outputs: Vec<CmdOutput>,
) -> (FakeRunner, (String, String, i64, Vec<String>)) {
    let runner = FakeRunner::new(outputs);
    let home = tempfile::tempdir().expect("home");
    let r = forge_row(
        &runner,
        forge,
        dirs,
        home.path(),
        &|_| None,
        &CancellationToken::new(),
    )
    .await;
    (runner, r)
}

#[tokio::test]
async fn exit_zero_is_connected_and_runs_exactly_auth_status() {
    let b = bins();
    for (which, id, program) in [
        (Forge::Github, "github", "gh"),
        (Forge::Gitlab, "gitlab", "glab"),
    ] {
        let dirs = [b.with.path().to_path_buf()];
        let (runner, r) = forge(which, &dirs, vec![FakeRunner::ok("Logged in")]).await;
        assert_eq!(row(&r), (id, "connected", 0), "{program}");
        assert!(r.3.is_empty(), "las forjas no tienen permisos");
        let calls = runner.calls();
        assert_eq!(calls.len(), 1, "{program}: un solo proceso");
        let spec = &calls[0];
        assert_eq!(
            spec.argv,
            [
                b.with.path().join(program).to_string_lossy().into_owned(),
                "auth".into(),
                "status".into()
            ],
            "ruta absoluta del programa hallado, sin shell"
        );
        assert!(matches!(spec.env, CmdEnv::Clean(_)), "entorno limpio");
        assert!(
            matches!(spec.mode, CmdMode::CaptureUpTo(_)),
            "salida acotada"
        );
        assert!(
            spec.timeout > std::time::Duration::ZERO
                && spec.timeout <= std::time::Duration::from_secs(10)
        );
    }
}

#[tokio::test]
async fn exit_one_with_the_not_logged_in_text_is_disconnected() {
    let b = bins();
    let dirs = [b.with.path().to_path_buf()];
    let gh = "You are not logged into any GitHub hosts. To log in, run: gh auth login";
    let (_, r) = forge(Forge::Github, &dirs, vec![out(1, "", gh)]).await;
    assert_eq!(row(&r), ("github", "disconnected", 0));
    // shortcut esperado en el GREEN: el texto de `glab` es una suposición hasta la G3 con `glab` real.
    let (_, r) = forge(
        Forge::Gitlab,
        &dirs,
        vec![out(1, "", "No token found for gitlab.com")],
    )
    .await;
    assert_eq!(row(&r), ("gitlab", "disconnected", 0));
}

#[tokio::test]
async fn exit_one_with_any_other_text_is_unknown_because_no_network_also_exits_one() {
    let b = bins();
    let dirs = [b.with.path().to_path_buf()];
    for stderr in [
        "error connecting to api.github.com\ncheck your internet connection",
        "",
        "something unexpected",
    ] {
        let (_, r) = forge(Forge::Github, &dirs, vec![out(1, "", stderr)]).await;
        assert_eq!(row(&r), ("github", "unknown", 0), "{stderr:?}");
    }
    let (_, r) = forge(Forge::Gitlab, &dirs, vec![out(2, "", "boom")]).await;
    assert_eq!(row(&r), ("gitlab", "unknown", 0));
}

#[tokio::test]
async fn a_timeout_is_unknown() {
    let b = bins();
    let dirs = [b.with.path().to_path_buf()];
    let timed_out = CmdOutput {
        timed_out: true,
        exit_code: None,
        ..FakeRunner::ok("")
    };
    let (_, r) = forge(Forge::Github, &dirs, vec![timed_out]).await;
    assert_eq!(row(&r), ("github", "unknown", 0));
}

#[tokio::test]
async fn a_missing_binary_is_missing_tool_and_nothing_is_launched() {
    let b = bins();
    let dirs = [b.without.path().to_path_buf()];
    for (which, id) in [(Forge::Github, "github"), (Forge::Gitlab, "gitlab")] {
        // Una salida programada que NO debe consumirse.
        let (runner, r) = forge(which, &dirs, vec![FakeRunner::ok("Logged in")]).await;
        assert_eq!(row(&r), (id, "missing_tool", 0));
        assert!(r.3.is_empty());
        assert!(
            runner.calls().is_empty(),
            "no se lanza lo que no existe: {:?}",
            runner.argvs()
        );
    }
    // Sin carpetas donde buscar, tampoco.
    let (runner, r) = forge(Forge::Github, &[], vec![]).await;
    assert_eq!(row(&r).1, "missing_tool");
    assert!(runner.calls().is_empty());
}

#[tokio::test]
async fn only_the_requested_forge_is_looked_up() {
    // Solo hay `gh`: GitLab falta aunque GitHub esté.
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(dir.path().join("gh"), "").expect("gh");
    let dirs = [dir.path().to_path_buf()];
    let (_, gl) = forge(Forge::Gitlab, &dirs, vec![]).await;
    assert_eq!(row(&gl).1, "missing_tool");
    let (_, gh) = forge(Forge::Github, &dirs, vec![FakeRunner::ok("")]).await;
    assert_eq!(row(&gh).1, "connected");
}

#[tokio::test]
async fn auth_status_gets_the_closed_env_from_home_and_never_a_token() {
    // `lookup` hace de entorno del proceso: aunque tenga `GH_TOKEN`, no pasa (F5.2 de los pipelines).
    let b = bins();
    let dirs = [b.with.path().to_path_buf()];
    let home = tempfile::tempdir().expect("home");
    let lookup = |name: &str| {
        Some(match name {
            "GH_TOKEN" | "GITLAB_TOKEN" => "ghp_FAKE_token_que_no_debe_pasar".to_owned(),
            other => format!("valor-de-{other}"),
        })
    };
    let runner = FakeRunner::new(vec![FakeRunner::ok("Logged in")]);
    let r = forge_row(
        &runner,
        Forge::Github,
        &dirs,
        home.path(),
        &lookup,
        &CancellationToken::new(),
    )
    .await;
    assert_eq!(row(&r).1, "connected");
    let calls = runner.calls();
    let spec = &calls[0];
    assert_eq!(spec.workdir, home.path(), "desde la home");
    // `CmdEnv` solo tiene `Clean`: el entorno nunca se hereda.
    let CmdEnv::Clean(env) = &spec.env;
    let get = |k: &str| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
    assert_eq!(get("HOME"), home.path().to_str());
    assert!(
        get("PATH").is_some_and(|p| p.starts_with('/') && !p.contains("valor-de")),
        "PATH del sistema, nunca el heredado: {:?}",
        get("PATH")
    );
    for banned in ["GH_TOKEN", "GITLAB_TOKEN", "TERM", "LD_PRELOAD"] {
        assert_eq!(get(banned), None, "{banned} no debe pasar");
    }
    assert!(
        !format!("{env:?}").contains("ghp_FAKE"),
        "ningún token en el entorno"
    );
}

// ---------------------------------------------------------------- MC-02: Gmail

const GMAIL: &str = "https://www.googleapis.com/auth/gmail.send";
const GMAIL_READ: &str = "https://www.googleapis.com/auth/gmail.readonly";
const GMAIL_COMPOSE: &str = "https://www.googleapis.com/auth/gmail.compose";

#[test]
fn gmail_pide_enviar_y_leer_y_se_llama_gmail() {
    assert_eq!(GoogleApp::Gmail.key(), "gmail");
    assert_eq!(
        GoogleApp::Gmail.scopes(),
        [GMAIL, GMAIL_READ, GMAIL_COMPOSE]
    );
    assert_eq!(GoogleApp::Gmail.name(), "Gmail");
    assert_eq!(
        GoogleApp::ALL,
        [GoogleApp::Calendar, GoogleApp::Gmail, GoogleApp::Drive]
    );
    assert_eq!(GoogleApp::Gmail.app(), App::Gmail);
    assert_eq!(GoogleApp::Calendar.app(), App::Calendar);
}

/// MC-05 y MC-06 (RF-07.16): Gmail pide tres permisos (enviar, leer y redactar); las demás apps, uno.
#[test]
fn gmail_pide_enviar_y_leer_y_las_demas_apps_uno_solo() {
    assert_eq!(
        GoogleApp::Gmail.scopes(),
        [GMAIL, GMAIL_READ, GMAIL_COMPOSE]
    );
    assert_eq!(GoogleApp::Calendar.scopes(), [CAL]);
    assert_eq!(GoogleApp::Drive.scopes(), [DRIVE]);
}

#[cfg(target_os = "linux")]
fn row_with_apps(granted: &[&str], off: AppsOff) -> AccountRow {
    let (_d, s) = secrets(&full());
    google_row_with(&s, false, Some(&strings(granted)), None, off)
}

#[cfg(target_os = "linux")]
#[test]
fn partial_solo_cuenta_las_apps_de_google_encendidas() {
    // Drive apagada en todos: lo suyo se prueba aparte (`drive_*`).
    let todo_on = AppsOff::default().with(App::Drive);
    let sin_gmail = todo_on.with(App::Gmail);
    let sin_calendar = todo_on.with(App::Calendar);
    let todo_off = sin_gmail.with(App::Calendar);

    // Falta el permiso de Gmail y Gmail está encendida: reconectar.
    assert_eq!(row(&row_with_apps(&[CAL], todo_on)).1, "partial");
    // La misma cuenta con Gmail apagada está completa.
    assert_eq!(row(&row_with_apps(&[CAL], sin_gmail)).1, "connected");
    // Solo con el permiso de Gmail, falta Calendar si está encendida.
    assert_eq!(
        row(&row_with_apps(&[GMAIL, GMAIL_READ, GMAIL_COMPOSE], todo_on)).1,
        "partial"
    );
    assert_eq!(
        row(&row_with_apps(
            &[GMAIL, GMAIL_READ, GMAIL_COMPOSE],
            sin_calendar
        ))
        .1,
        "connected"
    );
    // Con todos los de Calendar y Gmail, conectada y se publican los permisos conocidos.
    let both = row_with_apps(&[CAL, GMAIL, GMAIL_READ, GMAIL_COMPOSE, OTHER], todo_on);
    assert_eq!(row(&both).1, "connected");
    assert_eq!(both.3, [CAL, GMAIL, GMAIL_READ, GMAIL_COMPOSE]);
    // Apagar todo no deja nada que falte.
    assert_eq!(row(&row_with_apps(&[OTHER], todo_off)).1, "connected");
}

#[cfg(target_os = "linux")]
/// MC-05: con solo `gmail.send` (la cuenta de antes de MC-05) o solo `gmail.readonly` falta un permiso
/// de Gmail: reconectar.
#[test]
fn con_gmail_encendida_y_un_solo_permiso_de_los_dos_la_fila_pide_reconectar() {
    let todo_on = AppsOff::default().with(App::Drive);
    for only in [GMAIL, GMAIL_READ, GMAIL_COMPOSE] {
        assert_eq!(
            row(&row_with_apps(&[CAL, only], todo_on)).1,
            "partial",
            "{only}"
        );
        // Con Gmail apagada, lo que falte de Gmail no cuenta.
        assert_eq!(
            row(&row_with_apps(&[CAL, only], todo_on.with(App::Gmail))).1,
            "connected",
            "{only}"
        );
    }
}

#[cfg(target_os = "linux")]
/// MC-06: quien se conectó con los dos permisos de MC-05 (enviar y leer) y no tiene `gmail.compose`
/// ve «a medias» y reconecta; con Gmail apagada no cuenta.
#[test]
fn con_enviar_y_leer_pero_sin_redactar_la_fila_pide_reconectar() {
    let todo_on = AppsOff::default().with(App::Drive);
    assert_eq!(
        row(&row_with_apps(&[CAL, GMAIL, GMAIL_READ], todo_on)).1,
        "partial"
    );
    assert_eq!(
        row(&row_with_apps(
            &[CAL, GMAIL, GMAIL_READ],
            todo_on.with(App::Gmail)
        ))
        .1,
        "connected"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn con_permisos_desconocidos_sigue_conectada_aunque_gmail_este_encendida() {
    let (_d, s) = secrets(&full());
    let r = google_row_with(&s, false, None, None, AppsOff::default());
    assert_eq!(row(&r).1, "connected");
}

// ---------------------------------------------------------------- MC-03: Drive

const DRIVE: &str = "https://www.googleapis.com/auth/drive";

#[test]
fn drive_pide_el_permiso_completo_y_se_llama_drive() {
    assert_eq!(GoogleApp::Drive.key(), "drive");
    assert_eq!(GoogleApp::Drive.scopes(), [DRIVE]);
    assert_eq!(GoogleApp::Drive.name(), "Drive");
    assert_eq!(GoogleApp::Drive.app(), App::Drive);
    // Cada app de Google se llama igual que su interruptor de Ajustes: la ventana pide por ese nombre.
    for app in GoogleApp::ALL {
        assert_eq!(app.key(), app.app().name());
    }
}

#[cfg(target_os = "linux")]
/// MC-07: quien conectó con `drive.file` (antes de `drive`) vuelve a ver «permisos incompletos»: el
/// permiso viejo no vale como el nuevo.
#[test]
fn quien_concedio_drive_file_queda_con_permisos_incompletos_y_debe_reconectar() {
    let old = "https://www.googleapis.com/auth/drive.file";
    assert_eq!(
        row(&row_with_apps(
            &[CAL, GMAIL, GMAIL_READ, GMAIL_COMPOSE, old],
            AppsOff::default()
        ))
        .1,
        "partial"
    );
    assert_eq!(
        row(&row_with_apps(
            &[CAL, GMAIL, GMAIL_READ, GMAIL_COMPOSE, DRIVE],
            AppsOff::default()
        ))
        .1,
        "connected"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn con_drive_encendida_falta_su_permiso_y_la_fila_pide_reconectar() {
    let todo_on = AppsOff::default();
    // MC-05 y MC-06: Gmail con sus tres permisos, para que lo único que falte sea Drive.
    let cal_gmail = [CAL, GMAIL, GMAIL_READ, GMAIL_COMPOSE];
    assert_eq!(row(&row_with_apps(&cal_gmail, todo_on)).1, "partial");
    assert_eq!(
        row(&row_with_apps(&cal_gmail, todo_on.with(App::Drive))).1,
        "connected"
    );
    let all = row_with_apps(
        &[CAL, GMAIL, GMAIL_READ, GMAIL_COMPOSE, DRIVE, OTHER],
        todo_on,
    );
    assert_eq!(row(&all).1, "connected");
    assert_eq!(all.3, [CAL, GMAIL, GMAIL_READ, GMAIL_COMPOSE, DRIVE]);
}
