//! Escritorio (F2-U13; RF-07.3, RF-07.4, RF-07.9, RF-08.8, CC-09.1, CC-09.3, ADR-19, R-14, R-20):
//!
//! - `wallpaper`: `gsettings set org.gnome.desktop.background picture-uri|picture-uri-dark file://…`;
//! - `open_url` y `web_search`: `xdg-open <url>` fuera del cgroup del demonio (`systemd-run`);
//! - `youtube`: el primer vídeo de la búsqueda (o la búsqueda) con `xdg-open`, en `desktop/youtube.rs`;
//! - `open_app` y `list_apps`: del nombre al `.desktop` de los directorios XDG; `gio launch <ruta>`;
//! - `clipboard_read` y `clipboard_write`: `wl-paste` y `wl-copy` (wl-clipboard).
//!
//! Como en `system` y `claude_code`: los programas por ruta absoluta, el argv fijo, el entorno de lista
//! cerrada y textos fijos al modelo; el detalle va solo a `tracing`. El disco va en `spawn_blocking`.
//! Las reglas de los argumentos (`normalize_url`, `is_query`, `is_app_name`, `is_clipboard_text`)
//! viven aquí: las usan `parse` y el ejecutor, que vuelve a validar porque aquí empieza el argv.

use crate::exec::{CmdMode, CmdOutput, CmdSpec, CommandRunner, ToolOutput};
use crate::policy::Authorized;
use crate::policy::paths::{Access, Protection, protection};
use crate::policy::risk::{PolicyEnv, Reason, Risk};
use crate::redact::hide_secrets;
use crate::tools::command::utf8;
use crate::tools::fs::REOPEN;
use crate::tools::media::clean_field;
use crate::tools::system::{UNCONFIRMED, check, in_scope, launcher_env, prepare, spec, var_of};
use crate::tools::{Action, CANCELLED, DesktopAction, Halted, blocking, done};
use dayana_common::db::Outcome;
use dayana_common::{is_control_or_bidi, is_unsafe_char};
use rustix::fs::{FileType, Mode, fstat};
use rustix::io::Errno;
use std::collections::HashSet;
use std::env::VarError;
use std::fs::{DirEntry, File};
use std::io::{self, Read};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

mod screenshot;
mod youtube;
pub(crate) use screenshot::capture;
pub use screenshot::{
    Capture, CaptureError, CaptureId, CaptureMeta, DesktopPortal, PortalError, Rejected,
    ScreenshotPortal, check_capture, portal_path, read_capture, remove_capture,
};

/// Caracteres de una URL como mucho (E3).
const MAX_URL: usize = 2_048;
/// Caracteres de una consulta de `web_search` como mucho (E3b).
const MAX_QUERY: usize = 500;
/// Bytes de `content` de `clipboard_write` como mucho (E9).
const MAX_CLIPBOARD: usize = 64 * 1024;
/// Bytes que se leen de cada `.desktop` (E11).
const MAX_DESKTOP_FILE: u64 = 64 * 1024;
/// Aplicaciones que lista `list_apps` (E11).
const MAX_APPS: usize = 100;
/// Caracteres de un nombre de aplicación (E11).
pub(crate) const MAX_APP_NAME: usize = 100;
/// Candidatos que se enseñan cuando un nombre de aplicación es ambiguo (E11).
const MAX_CANDIDATES: usize = 5;
/// Entradas que se miran por carpeta de aplicaciones; lo que pase cuenta como no leído.
const MAX_ENTRIES: usize = 5_000;
/// Bytes de la cabecera de una imagen que se miran (E7).
const IMAGE_HEAD: u64 = 12;
/// `systemd-run --scope` registra el scope y ejecuta el programa, que sale en seguida (E6).
const LAUNCH_TIMEOUT: Duration = Duration::from_secs(15);
/// `gsettings` y `wl-paste` contestan en seguida (E8, E9).
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(5);
/// Búsqueda web (CC-09.3).
const GOOGLE_SEARCH: &str = "https://www.google.com/search";
const BACKGROUND: &str = "org.gnome.desktop.background";
/// Lo que escribe `wl-paste` en stderr cuando no hay nada que leer como texto, en minúsculas.
const WL_PASTE_EMPTY: [&str; 3] = ["nothing is copied", "no selection", "no suitable type"];

const NOT_LAUNCHED: &str = "cancelado; no se ejecutó";
const BAD_URL: &str = "dirección no válida; no se ejecutó";
const BAD_QUERY: &str = "consulta no válida; no se ejecutó";
const BAD_TEXT: &str = "texto no válido; no se ejecutó";
const BAD_NAME: &str = "nombre de aplicación no válido; no se ejecutó";
const NOT_AN_IMAGE: &str =
    "el archivo no es una imagen (PNG, JPEG, WebP, GIF o BMP); no se ejecutó";
const NO_IMAGE: &str = "la imagen no existe o no es un archivo; no se ejecutó";
/// La imagen autorizada resuelve ahora a algo protegido o prohibido (E1, como U17).
const IMAGE_CHANGED: &str = "la imagen cambió o es protegida; no se ejecutó. Vuelve a pedirlo";
const NO_PATH: &str = "la ruta no existe; no se ejecutó";
const NOT_OPENABLE: &str = "solo se abren carpetas y archivos normales; no se ejecutó";
const PATH_CHANGED: &str = "la ruta cambió desde que se autorizó; no se ejecutó. Vuelve a pedirlo";
const PATH_FAILED: &str = "no se pudo comprobar la ruta; no se ejecutó";
const IMAGE_FAILED: &str = "no se pudo comprobar la imagen; no se ejecutó";
const WALLPAPER_FAILED: &str = "no se pudo cambiar el fondo";
const DARK_FAILED: &str = "se cambió el fondo del modo claro, pero no el del oscuro";
const DARK_UNCONFIRMED: &str =
    "se cambió el fondo del modo claro; el del oscuro no se confirmó y pudo cambiarse";
const DARK_CANCELLED: &str = "cancelado; se cambió el fondo del modo claro, pero no el del oscuro";
const NO_TEXT: &str = "el portapapeles no tiene texto";
const EMPTY_OR_NO_TEXT: &str = "el portapapeles está vacío o no tiene texto";
const EMPTY_CLIPBOARD: &str = "el portapapeles está vacío";
const CLIPBOARD_FAILED: &str = "no se pudo leer el portapapeles";
const NO_APP: &str = "no encontré esa aplicación; no se ejecutó";
/// Sin coincidencias, pero no se pudo mirar todo: no se afirma que no exista.
const NO_APP_UNSURE: &str =
    "no encontré esa aplicación, pero algunas no se pudieron leer; no se ejecutó";
const AMBIGUOUS: &str = "hay varias aplicaciones con ese nombre: ";
const NO_APPS: &str = "no hay aplicaciones instaladas";
const APPS_FAILED: &str = "no se pudieron leer las aplicaciones instaladas";
const APPS_PARTIAL: &str = "(algunas aplicaciones no se pudieron leer; puede faltar alguna)";
const OPENED_PARTIAL: &str =
    "(algunas aplicaciones no se pudieron leer; puede que hubiera otra con ese nombre)";

/// Un programa que se lanza: la pista de su paquete para «no está … en el sistema (…)» y la
/// variable sin la que no funciona, para avisar en el registro.
struct Program {
    name: &'static str,
    package: Option<&'static str>,
    needs: Option<&'static str>,
}

const XDG_OPEN: Program = Program {
    name: "xdg-open",
    package: None,
    needs: None,
};
const GIO: Program = Program {
    name: "gio",
    package: None,
    needs: None,
};
const WL_COPY: Program = Program {
    name: "wl-copy",
    package: Some("wl-clipboard"),
    needs: Some("WAYLAND_DISPLAY"),
};
const WL_PASTE: Program = Program {
    name: "wl-paste",
    package: Some("wl-clipboard"),
    needs: Some("WAYLAND_DISPLAY"),
};
/// `gsettings` escribe en dconf por el bus de sesión.
const GSETTINGS: Program = Program {
    name: "gsettings",
    package: None,
    needs: Some("DBUS_SESSION_BUS_ADDRESS"),
};

/// Una entrada `.desktop` ya leída: `name` es `Name[es]` si existe y, si no, `Name`; `generic` es
/// siempre `Name`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    name: String,
    generic: String,
}

/// Sin control ni bidi, que engañan en la ventana de aprobación o parten el argv.
fn is_plain(text: &str) -> bool {
    !text.chars().any(is_control_or_bidi)
}

/// Valida y normaliza una URL (E3): solo `http` y `https`, con host, sin usuario ni contraseña,
/// sin control ni bidi y de [`MAX_URL`] caracteres como mucho. Devuelve `Url::as_str()`, que es lo
/// que enseña la ventana y lo que se abre. `Err` lleva lo que se esperaba, para el modelo.
pub(crate) fn normalize_url(raw: &str) -> Result<String, &'static str> {
    const EXPECTED: &str =
        "una dirección http o https sin usuario ni contraseña, de 2048 caracteres o menos";
    if raw.chars().count() > MAX_URL || !is_plain(raw) {
        return Err(EXPECTED);
    }
    let url = reqwest::Url::parse(raw).map_err(|_| EXPECTED)?;
    let plain = matches!(url.scheme(), "http" | "https")
        && url.host_str().is_some_and(|h| !h.is_empty())
        && url.username().is_empty()
        && url.password().is_none();
    let text = url.as_str();
    if plain && text.chars().count() <= MAX_URL {
        Ok(text.to_owned())
    } else {
        Err(EXPECTED)
    }
}

/// La URL de búsqueda de Google (CC-09.3) con `query` codificada. `query` ya está validada.
///
/// No pasa por [`normalize_url`]: la construye Dayana, y una consulta de 500 caracteres que no son
/// ASCII pasa de 2 048 al codificarse.
#[allow(clippy::expect_used)] // `GOOGLE_SEARCH` es un literal válido (lo prueba `search_url_…`): no puede fallar.
fn search_url(query: &str) -> String {
    let mut url = reqwest::Url::parse(GOOGLE_SEARCH).expect("GOOGLE_SEARCH es una URL válida");
    url.query_pairs_mut().append_pair("q", query);
    url.into()
}

/// ¿Vale como consulta de `web_search` (E3b)? No vacía, sin control ni bidi y de [`MAX_QUERY`]
/// caracteres como mucho.
pub(crate) fn is_query(query: &str) -> bool {
    !query.trim().is_empty() && query.chars().count() <= MAX_QUERY && is_plain(query)
}

/// ¿Vale como nombre de `open_app` (E12)? No vacío y sin control ni bidi: solo se busca, nunca va a
/// un argv.
pub(crate) fn is_app_name(name: &str) -> bool {
    !name.trim().is_empty() && is_plain(name)
}

/// ¿Vale como texto de `clipboard_write` (E9)? No vacío, sin `\0` y de [`MAX_CLIPBOARD`] bytes como
/// mucho.
pub(crate) fn is_clipboard_text(content: &str) -> bool {
    !content.is_empty() && content.len() <= MAX_CLIPBOARD && !content.contains('\0')
}

/// Lee un `.desktop` (E11): solo `[Desktop Entry]`, `Type=Application`, sin `NoDisplay=true` ni
/// `Hidden=true` y con un `Name` no vacío. El nombre sale saneado y de [`MAX_APP_NAME`] caracteres
/// como mucho.
// shortcut: no se decodifican los escapes de la especificación (`\s`, `\n`…) ni se miran `Name[es_ES]`, `TryExec` u `OnlyShowIn`; un nombre con escapes se enseña con su barra. Mejorarlo si aparece en `list_apps`.
fn parse_entry(text: &str) -> Option<Entry> {
    let (mut in_entry, mut kind, mut name, mut name_es) = (false, None, None, None);
    let mut hidden = false;
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if !in_entry {
            continue;
        }
        let value = value.trim();
        match key.trim() {
            "Type" => kind = Some(value),
            "Name" => name = Some(value),
            "Name[es]" => name_es = Some(value),
            "NoDisplay" | "Hidden" => hidden |= value == "true",
            _ => {}
        }
    }
    let generic = name.filter(|n| !n.is_empty())?;
    if kind != Some("Application") || hidden {
        return None;
    }
    let shown = name_es.filter(|n| !n.is_empty()).unwrap_or(generic);
    Some(Entry {
        name: clean_name(shown),
        generic: clean_name(generic),
    })
}

/// Un nombre de `.desktop` para el modelo: lo inseguro pasa a U+FFFD y se corta a [`MAX_APP_NAME`]
/// caracteres.
fn clean_name(name: &str) -> String {
    name.chars()
        .map(|c| if is_unsafe_char(c) { '\u{FFFD}' } else { c })
        .take(MAX_APP_NAME)
        .collect()
}

/// ¿Empieza `head` (los primeros 12 bytes del archivo) con la cabecera de PNG, JPEG, WebP, GIF o
/// BMP? (E7) En BMP, «BM» solo es muy poco: también los 4 bytes reservados (6–9) a cero.
// shortcut: SVG, AVIF, HEIC, TIFF y JPEG XL no se aceptan aunque GNOME los muestre; añadir su cabecera si el usuario los usa.
fn is_image(head: &[u8]) -> bool {
    head.starts_with(b"\x89PNG\r\n\x1a\n")
        || head.starts_with(b"\xFF\xD8\xFF")
        || (head.starts_with(b"RIFF") && head.get(8..12) == Some(b"WEBP"))
        || head.starts_with(b"GIF87a")
        || head.starts_with(b"GIF89a")
        || (head.starts_with(b"BM") && head.get(6..10) == Some(&[0; 4]))
}

/// El texto del portapapeles para el modelo: `\r\n` pasa a `\n` y los caracteres inseguros, salvo
/// `\n` y `\t`, pasan a U+FFFD (E9).
fn clean_clipboard(text: &str) -> String {
    text.replace("\r\n", "\n")
        .chars()
        .map(|c| match c {
            '\n' | '\t' => c,
            c if is_unsafe_char(c) => '\u{FFFD}',
            c => c,
        })
        .collect()
}

/// Las carpetas de `.desktop` en orden de prioridad (E5): `XDG_DATA_HOME` (o `<home>/.local/share`)
/// y `XDG_DATA_DIRS` (o `/usr/local/share:/usr/share`), cada una con `/applications` detrás. Una
/// variable vacía cuenta como ausente, y una ruta relativa se ignora, como manda la especificación.
// shortcut: no se miran las subcarpetas de `applications/` ni lo que Flatpak y Snap dejan fuera de `XDG_DATA_DIRS`; añadirlas si falta alguna app en la G3.
fn app_dirs(
    home: &Path,
    lookup: &(dyn Fn(&str) -> Result<String, VarError> + Sync),
) -> Vec<PathBuf> {
    let var = |name: &str| match lookup(name) {
        Ok(value) if !value.is_empty() => Some(value),
        Ok(_) | Err(VarError::NotPresent) => None,
        // Como si faltara: la especificación XDG manda usar el valor por defecto.
        Err(e) => {
            tracing::warn!("desktop: {name} no se usa: {e}");
            None
        }
    };
    let absolute = |name: &str, dir: PathBuf| {
        if dir.is_absolute() {
            return Some(dir);
        }
        tracing::info!(dir = ?dir, "desktop: {name} tiene una ruta relativa; no se usa");
        None
    };
    let data_home = var("XDG_DATA_HOME")
        .and_then(|dir| absolute("XDG_DATA_HOME", PathBuf::from(dir)))
        .unwrap_or_else(|| home.join(".local/share"));
    let data_dirs =
        var("XDG_DATA_DIRS").unwrap_or_else(|| "/usr/local/share:/usr/share".to_owned());
    std::iter::once(data_home)
        .chain(
            data_dirs
                .split(':')
                .filter(|dir| !dir.is_empty())
                .filter_map(|dir| absolute("XDG_DATA_DIRS", PathBuf::from(dir))),
        )
        .map(|dir| dir.join("applications"))
        .collect()
}

/// [`run_in`] con el entorno real del demonio y, si `apps` es `None`, las carpetas de aplicaciones
/// reales ([`app_dirs`]).
pub(crate) async fn run<R: CommandRunner>(
    runner: &R,
    a: &Authorized,
    cancel: &CancellationToken,
    bins: &[PathBuf],
    apps: Option<&[PathBuf]>,
) -> ToolOutput {
    let lookup = |name: &str| std::env::var(name);
    match apps {
        Some(apps) => run_in(runner, a, cancel, bins, apps, &lookup).await,
        None => {
            let apps = app_dirs(&a.env().home, &lookup);
            run_in(runner, a, cancel, bins, &apps, &lookup).await
        }
    }
}

/// Lo que comparten las acciones que lanzan algo.
struct Ctx<'a, R> {
    runner: &'a R,
    a: &'a Authorized,
    cancel: &'a CancellationToken,
    bins: &'a [PathBuf],
    lookup: &'a (dyn Fn(&str) -> Result<String, VarError> + Sync),
}

/// Ejecuta la acción de escritorio autorizada buscando `systemd-run`, `xdg-open`, `gio`,
/// `gsettings`, `wl-copy` y `wl-paste` en `bins` y los `.desktop` en `apps`. El `HOME` sale de
/// `a.env().home`; el resto del entorno de lo lanzado, de `lookup`.
pub async fn run_in<R: CommandRunner>(
    runner: &R,
    a: &Authorized,
    cancel: &CancellationToken,
    bins: &[PathBuf],
    apps: &[PathBuf],
    lookup: &(dyn Fn(&str) -> Result<String, VarError> + Sync),
) -> ToolOutput {
    let Action::Desktop(action) = a.action() else {
        tracing::error!(
            action = a.action().kind(),
            "desktop: la acción autorizada no es de escritorio"
        );
        return done(
            Outcome::NotExecuted,
            "no es una acción de escritorio; no se ejecutó",
        );
    };
    if cancel.is_cancelled() {
        return done(Outcome::Cancelled, NOT_LAUNCHED);
    }
    let ctx = Ctx {
        runner,
        a,
        cancel,
        bins,
        lookup,
    };
    // `parse` ya valida cada argumento con las mismas reglas; se repite porque aquí empieza el argv.
    let result = match action {
        DesktopAction::OpenUrl { url } => match normalize_url(url) {
            Ok(url) => open_web(&ctx, url).await,
            Err(_) => Err(done(Outcome::NotExecuted, BAD_URL)),
        },
        DesktopAction::WebSearch { query } if is_query(query) => {
            open_web(&ctx, search_url(query)).await
        }
        DesktopAction::WebSearch { .. } => Err(done(Outcome::NotExecuted, BAD_QUERY)),
        // `youtube::run` revalida la consulta antes de pedir nada.
        DesktopAction::Youtube { query } => youtube::run(&ctx, query).await,
        DesktopAction::OpenApp { name } if is_app_name(name) => {
            open_app(&ctx, name.trim(), apps).await
        }
        DesktopAction::OpenApp { .. } => Err(done(Outcome::NotExecuted, BAD_NAME)),
        DesktopAction::ListApps => Ok(list_apps(apps, cancel).await),
        DesktopAction::ClipboardRead => clipboard_read(&ctx).await,
        // `--`: un texto como `-n --help` no se lee como opción de `wl-copy`.
        // shortcut: el texto va en el argv de `wl-copy`, visible en `/proc/<pid>/cmdline` para los procesos del mismo usuario mientras sirve el portapapeles; pasarlo por stdin cuando `CmdSpec` lo admita.
        DesktopAction::ClipboardWrite { content } if is_clipboard_text(content) => {
            let args = vec!["--".to_owned(), content.clone()];
            let copied = "pedí copiar el texto al portapapeles; no compruebo que esté".to_owned();
            detached(&ctx, &WL_COPY, args, "copiar al portapapeles", copied).await
        }
        DesktopAction::ClipboardWrite { .. } => Err(done(Outcome::NotExecuted, BAD_TEXT)),
        DesktopAction::Wallpaper { path } => wallpaper(&ctx, path).await,
        DesktopAction::OpenPath { path } => open_path(&ctx, path).await,
        // El ejecutor las manda a `media::run`, a la isla (`close_app`, F4-U04) y a `run_screenshot`
        // (F5-U06): llegar aquí es un fallo de programa.
        DesktopAction::MediaPlay
        | DesktopAction::MediaPause
        | DesktopAction::MediaNext
        | DesktopAction::MediaPrev
        | DesktopAction::MediaStatus
        | DesktopAction::CloseApp { .. }
        | DesktopAction::Screenshot => {
            tracing::error!(action = ?action, "desktop: esta acción no va por aquí");
            Err(done(
                Outcome::NotExecuted,
                "esta acción no va por aquí; no se ejecutó",
            ))
        }
    };
    match result {
        Ok(out) | Err(out) => out,
    }
}

/// `xdg-open <url>` con el navegador predeterminado.
async fn open_web<R: CommandRunner>(
    ctx: &Ctx<'_, R>,
    url: String,
) -> Result<ToolOutput, ToolOutput> {
    let opened = format!("pedí al navegador abrir {url}; no sé si cargó ni qué muestra");
    detached(ctx, &XDG_OPEN, vec![url], "abrir la dirección web", opened).await
}

/// La ruta de `program` y el entorno de lista cerrada para él (E4, E10), con un aviso en el registro
/// si le falta la variable que necesita.
fn found<R>(
    ctx: &Ctx<'_, R>,
    program: &Program,
) -> Result<(String, Vec<(String, String)>), ToolOutput> {
    let env = ctx.a.env();
    // De `prepare` solo sirve la ruta: su entorno lleva `TERM=dumb`, y aquí manda `launcher_env`.
    let (path, _) = prepare(program.name, program.package, env, ctx.bins)?;
    let home = utf8(env.home.clone()).map_err(|why| {
        tracing::warn!("desktop: no se lanzó {}: {why}", program.name);
        done(Outcome::Error, format!("{why}; no se ejecutó"))
    })?;
    let vars = launcher_env(&|name| {
        if name == "HOME" {
            Some(home.clone())
        } else {
            var_of(ctx.lookup, name)
        }
    });
    if let Some(needed) = program.needs
        && !vars.iter().any(|(k, _)| k == needed)
    {
        tracing::warn!(
            "desktop: el demonio no tiene {needed}; {} no funcionará",
            program.name
        );
    }
    Ok((path, vars))
}

/// `systemd-run --user --scope --collect --quiet -- <program> <args…>` en `Detached` (E6, R-14,
/// R-20): lo lanzado sale del cgroup del demonio y no muere al reiniciarlo. Si vence el plazo, pudo
/// llegar.
async fn detached<R: CommandRunner>(
    ctx: &Ctx<'_, R>,
    program: &Program,
    args: Vec<String>,
    what: &str,
    opened: String,
) -> Result<ToolOutput, ToolOutput> {
    let env = ctx.a.env();
    let (systemd_run, _) = prepare("systemd-run", None, env, ctx.bins)?;
    let (program, vars) = found(ctx, program)?;
    if ctx.cancel.is_cancelled() {
        return Err(done(Outcome::Cancelled, NOT_LAUNCHED));
    }
    let argv = std::iter::once(program).chain(args).collect();
    let spec = CmdSpec {
        mode: CmdMode::Detached,
        ..spec(systemd_run, &in_scope(argv), vars, env, LAUNCH_TIMEOUT)
    };
    let out = ctx.runner.run(spec, ctx.cancel).await;
    check(&out, "systemd-run", what, true)?;
    Ok(ToolOutput {
        content: opened,
        outcome: Outcome::Ok,
        exit_code: out.exit_code,
    })
}

/// Una aplicación de los directorios XDG.
#[derive(Debug)]
struct App {
    /// El nombre del archivo sin `.desktop`: dos con el mismo son la misma aplicación (E11).
    id: String,
    /// Ruta absoluta del `.desktop`, para `gio launch`.
    path: String,
    entry: Entry,
}

/// Lo leído de las carpetas: las aplicaciones visibles por nombre y cuántas cosas no se pudieron
/// leer, para no dar una lectura incompleta por completa.
struct Apps {
    list: Vec<App>,
    failed: usize,
}

/// `open_app`: la única aplicación que encaja con `query` y `gio launch <ruta del .desktop>`.
async fn open_app<R: CommandRunner>(
    ctx: &Ctx<'_, R>,
    query: &str,
    dirs: &[PathBuf],
) -> Result<ToolOutput, ToolOutput> {
    let apps = load(dirs, ctx.cancel).await?;
    let app = pick(&apps, query)?;
    let args = vec!["launch".to_owned(), app.path.clone()];
    let mut opened = format!("pedí abrir {}; no compruebo que ya se vea", app.entry.name);
    // La única que encaja de las que se leyeron: la que no se pudo leer podía encajar mejor.
    if apps.failed > 0 {
        opened.push('\n');
        opened.push_str(OPENED_PARTIAL);
    }
    detached(ctx, &GIO, args, "abrir la aplicación", opened).await
}

/// E11: primero la coincidencia exacta sin distinguir mayúsculas con `Name[es]`, `Name` o el ID; si
/// no hay, la subcadena. Varias son un error con [`MAX_CANDIDATES`] nombres como mucho.
fn pick<'a>(apps: &'a Apps, query: &str) -> Result<&'a App, ToolOutput> {
    let query = query.to_lowercase();
    let matching = |hit: &dyn Fn(&str) -> bool| -> Vec<&App> {
        apps.list
            .iter()
            .filter(|app| {
                [&app.entry.name, &app.entry.generic, &app.id]
                    .iter()
                    .any(|field| hit(&field.to_lowercase()))
            })
            .collect()
    };
    let mut found = matching(&|field| field == query);
    if found.is_empty() {
        found = matching(&|field| field.contains(&query));
    }
    match found.as_slice() {
        [app] => Ok(*app),
        [] if apps.failed > 0 => Err(done(Outcome::Error, NO_APP_UNSURE)),
        [] => Err(done(Outcome::Error, NO_APP)),
        many => {
            let names: Vec<&str> = many
                .iter()
                .take(MAX_CANDIDATES)
                .map(|app| app.entry.name.as_str())
                .collect();
            let more = match many.len() - names.len() {
                0 => String::new(),
                n => format!(" y {n} más"),
            };
            Err(done(
                Outcome::Error,
                format!("{AMBIGUOUS}{}{more}; no se ejecutó", names.join(", ")),
            ))
        }
    }
}

/// `list_apps`: un nombre por línea, por orden, [`MAX_APPS`] como mucho.
async fn list_apps(dirs: &[PathBuf], cancel: &CancellationToken) -> ToolOutput {
    let apps = match load(dirs, cancel).await {
        Ok(apps) => apps,
        Err(out) => return out,
    };
    if apps.list.is_empty() {
        return match apps.failed {
            0 => done(Outcome::Ok, NO_APPS),
            _ => done(Outcome::Error, APPS_FAILED),
        };
    }
    let mut lines: Vec<String> = apps
        .list
        .iter()
        .take(MAX_APPS)
        .map(|app| app.entry.name.clone())
        .collect();
    if apps.list.len() > MAX_APPS {
        lines.push(format!("(y {} más)", apps.list.len() - MAX_APPS));
    }
    if apps.failed > 0 {
        lines.push(APPS_PARTIAL.to_owned());
    }
    done(Outcome::Ok, lines.join("\n"))
}

/// [`scan_apps`] en `spawn_blocking`: son cientos de archivos.
async fn load(dirs: &[PathBuf], cancel: &CancellationToken) -> Result<Apps, ToolOutput> {
    let dirs = dirs.to_vec();
    // Solo lee: no hay nada hecho que esperar.
    match blocking(
        move || scan_apps(&dirs, MAX_ENTRIES),
        cancel,
        Duration::ZERO,
    )
    .await
    {
        Ok(apps) => Ok(apps),
        Err(Halted::Cancelled) => Err(done(Outcome::Cancelled, NOT_LAUNCHED)),
        Err(Halted::Failed(e)) => {
            tracing::error!("desktop: falló la tarea de lectura de aplicaciones: {e}");
            Err(done(Outcome::Error, APPS_FAILED))
        }
    }
}

/// Los `.desktop` de `dirs`, sin subcarpetas y con `cap` entradas por carpeta como mucho, con el ID
/// de la primera carpeta que lo tiene (E11). Por orden de nombre sin distinguir mayúsculas. Si no se
/// pudo leer ninguna carpeta, también cuenta como lectura incompleta.
fn scan_apps(dirs: &[PathBuf], cap: usize) -> Apps {
    let mut apps = Apps {
        list: Vec::new(),
        failed: 0,
    };
    let mut seen = HashSet::new();
    let mut read_any = false;
    for dir in dirs {
        let entries = match std::fs::read_dir(dir) {
            Ok(entries) => entries,
            // Lo normal: no todas las carpetas XDG tienen `applications`.
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) if missing(&e) => {
                tracing::info!(dir = ?dir, error = %e, "desktop: la carpeta de aplicaciones no es una carpeta");
                continue;
            }
            Err(e) => {
                tracing::warn!(dir = ?dir, error = %e, "desktop: no se pudo leer la carpeta de aplicaciones");
                apps.failed += 1;
                continue;
            }
        };
        read_any = true;
        for (i, entry) in entries.enumerate() {
            if i == cap {
                tracing::warn!(dir = ?dir, "desktop: la carpeta tiene más de {cap} entradas; no se miran las demás");
                apps.failed += 1;
                break;
            }
            match read_app(entry, &seen) {
                Seen::App(app) => {
                    seen.insert(app.id.clone());
                    apps.list.push(app);
                }
                Seen::Claimed(id) => {
                    seen.insert(id);
                }
                Seen::Skipped => {}
                Seen::Failed => apps.failed += 1,
            }
        }
    }
    if !read_any {
        tracing::warn!(dirs = ?dirs, "desktop: no se pudo leer ninguna carpeta de aplicaciones");
        apps.failed += 1;
    }
    apps.list.sort_by_cached_key(|app| {
        (
            app.entry.name.to_lowercase(),
            app.entry.name.clone(),
            app.id.clone(),
        )
    });
    apps
}

/// Lo que da una entrada de una carpeta de aplicaciones.
enum Seen {
    /// Una aplicación visible.
    App(App),
    /// Un `.desktop` legible que no se lista (oculto o que no es una aplicación): reclama su ID, así
    /// un `Hidden=true` en `~/.local/share/applications` tapa el del sistema, como en GNOME.
    Claimed(String),
    /// No es un `.desktop`, ya hay uno con ese ID, o es una carpeta, una FIFO o un enlace roto.
    Skipped,
    /// No se pudo leer: cuenta como lectura incompleta y no reclama el ID.
    Failed,
}

/// Lee una entrada de una carpeta de aplicaciones (E11). Sigue los enlaces: Flatpak exporta así.
fn read_app(entry: io::Result<DirEntry>, seen: &HashSet<String>) -> Seen {
    let entry = match entry {
        Ok(entry) => entry,
        Err(e) => {
            tracing::warn!(error = %e, "desktop: no se pudo leer una entrada de aplicaciones");
            return Seen::Failed;
        }
    };
    let name = entry.file_name();
    if !name.as_encoded_bytes().ends_with(b".desktop") {
        return Seen::Skipped;
    }
    let path = entry.path();
    // El nombre y la ruta van al argv de `gio`, que solo admite texto.
    let id = name.to_str().and_then(|n| n.strip_suffix(".desktop"));
    let (Some(id), Ok(shown)) = (id, utf8(path.clone())) else {
        tracing::warn!(path = ?path, "desktop: un .desktop con un nombre o una ruta que no es UTF-8");
        return Seen::Failed;
    };
    if seen.contains(id) {
        return Seen::Skipped;
    }
    let bytes = match head(&path, MAX_DESKTOP_FILE + 1) {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return Seen::Skipped,
        Err(e) if missing(&e) => return Seen::Skipped,
        Err(e) => {
            tracing::warn!(path = ?path, error = %e, "desktop: no se pudo leer el .desktop");
            return Seen::Failed;
        }
    };
    if bytes.len() as u64 > MAX_DESKTOP_FILE {
        tracing::warn!(path = ?path, "desktop: .desktop de más de 64 KiB; no se lee");
        return Seen::Failed;
    }
    // La especificación exige UTF-8.
    let Ok(text) = std::str::from_utf8(&bytes) else {
        tracing::warn!(path = ?path, "desktop: .desktop que no es UTF-8; no se lee");
        return Seen::Failed;
    };
    match parse_entry(text) {
        Some(entry) => Seen::App(App {
            id: id.to_owned(),
            path: shown,
            entry,
        }),
        None => Seen::Claimed(id.to_owned()),
    }
}

/// `clipboard_read`: `wl-paste --no-newline --type text` (E9).
async fn clipboard_read<R: CommandRunner>(ctx: &Ctx<'_, R>) -> Result<ToolOutput, ToolOutput> {
    let env = ctx.a.env();
    let (wl_paste, vars) = found(ctx, &WL_PASTE)?;
    let args = ["--no-newline", "--type", "text"].map(str::to_owned);
    let spec = spec(wl_paste, &args, vars, env, CAPTURE_TIMEOUT);
    let mut out = ctx.runner.run(spec, ctx.cancel).await;
    let finished =
        out.launch_error.is_none() && !out.cancelled && !out.timed_out && out.signal.is_none();
    if !finished || out.exit_code != Some(0) {
        // Lo que llegara a salir es del portapapeles, que puede llevar una contraseña: no va al
        // registro con el resto del fallo.
        out.stdout.clear();
    }
    if finished && out.exit_code != Some(0) {
        return Err(not_copied(&out));
    }
    // Solo lee: no hay nada hecho que esperar.
    if out.launch_error.is_none() && out.cancelled {
        return Err(done(Outcome::Cancelled, CANCELLED));
    }
    check(&out, "wl-paste", "leer el portapapeles", false)?;
    // `discarded_bytes` suma stdout y stderr: un stderr enorme también marca «(recortado)». Es un
    // aviso de más, nunca de menos.
    let truncated = out.discarded_bytes > 0;
    let valid = match std::str::from_utf8(&out.stdout) {
        Ok(_) => out.stdout.len(),
        // El tope de 8 KB cortó un carácter: se deja fuera entero.
        Err(e) if truncated && e.error_len().is_none() => e.valid_up_to(),
        Err(_) => return Err(done(Outcome::Error, NO_TEXT)),
    };
    // Ya validado: `from_utf8_lossy` no cambia nada.
    let text = String::from_utf8_lossy(&out.stdout[..valid]);
    if text.is_empty() {
        return Ok(done(Outcome::Ok, EMPTY_CLIPBOARD));
    }
    // El saneado va antes: un carácter invisible no puede partir un secreto para que no se vea.
    let mut shown = hide_secrets(&clean_clipboard(&text));
    if truncated {
        shown.push_str(" (recortado)");
    }
    Ok(ToolOutput {
        content: shown,
        outcome: Outcome::Ok,
        exit_code: out.exit_code,
    })
}

/// `wl-paste` acabó con un código distinto de 0: «vacío» solo si dice que no hay nada que leer
/// como texto; si no, es un fallo (sin Wayland, sin permiso…).
// shortcut: depende del texto en inglés de los mensajes de `wl-paste`; si cambia, un portapapeles vacío dirá «no se pudo leer». Se comprueba en la G3.
fn not_copied(out: &CmdOutput) -> ToolOutput {
    let stderr = clean_field(&String::from_utf8_lossy(&out.stderr));
    let lower = stderr.to_lowercase();
    if WL_PASTE_EMPTY.iter().any(|known| lower.contains(known)) {
        tracing::info!(exit_code = ?out.exit_code, stderr = %stderr, "desktop: wl-paste no dio texto");
        return done(Outcome::Error, EMPTY_OR_NO_TEXT);
    }
    tracing::warn!(exit_code = ?out.exit_code, stderr = %stderr, "desktop: wl-paste falló");
    ToolOutput {
        content: CLIPBOARD_FAILED.to_owned(),
        outcome: Outcome::Error,
        exit_code: out.exit_code,
    }
}

/// `wallpaper`: comprueba la imagen justo antes y la pone en el modo claro y en el oscuro (E1, E7,
/// E8). Un plazo vencido puede haber escrito ya: no se da por no hecho.
// shortcut: el código 0 de `gsettings` no prueba que dconf guardara el valor; se comprueba en la G3.
async fn wallpaper<R: CommandRunner>(
    ctx: &Ctx<'_, R>,
    path: &Path,
) -> Result<ToolOutput, ToolOutput> {
    let env = ctx.a.env();
    let (gsettings, vars) = found(ctx, &GSETTINGS)?;
    // Solo vale la aprobación de una ruta que ya era protegida: la de otra razón se dio sobre una
    // ruta libre, y no cubre una que se volvió protegida después (como U17). Un `Confirm` siempre
    // lleva su aprobación (`Clearance`).
    let approved = ctx.a.risk() == Risk::Confirm(Reason::ProtectedPath);
    let (checked_env, image) = (env.clone(), path.to_path_buf());
    let checks = move || image_uri(&checked_env, &image, approved);
    // Solo lee el disco: al cancelar no hay nada hecho que esperar (G2 de F2, R M1).
    let uri = match blocking(checks, ctx.cancel, Duration::ZERO).await {
        Ok(checked) => checked?,
        Err(Halted::Cancelled) => return Err(done(Outcome::Cancelled, NOT_LAUNCHED)),
        Err(Halted::Failed(e)) => {
            tracing::error!("desktop: falló la tarea de comprobación de la imagen: {e}");
            return Err(done(Outcome::Error, WALLPAPER_FAILED));
        }
    };
    let set = |key: &str| {
        let args = ["set", BACKGROUND, key, uri.as_str()].map(str::to_owned);
        spec(gsettings.clone(), &args, vars.clone(), env, CAPTURE_TIMEOUT)
    };
    let light = ctx.runner.run(set("picture-uri"), ctx.cancel).await;
    check(&light, "gsettings", "cambiar el fondo", true)?;
    let dark = ctx.runner.run(set("picture-uri-dark"), ctx.cancel).await;
    if let Err(failed) = check(&dark, "gsettings", "cambiar el fondo del modo oscuro", true) {
        // El claro ya cambió: que no parezca que no pasó nada.
        let (outcome, content) = match failed.outcome {
            Outcome::Cancelled => (Outcome::Cancelled, DARK_CANCELLED),
            _ if failed.content == UNCONFIRMED => (Outcome::Error, DARK_UNCONFIRMED),
            _ => (Outcome::Error, DARK_FAILED),
        };
        return Err(ToolOutput {
            content: content.to_owned(),
            outcome,
            exit_code: dark.exit_code,
        });
    }
    Ok(ToolOutput {
        content: "fondo de pantalla cambiado".to_owned(),
        outcome: Outcome::Ok,
        exit_code: dark.exit_code,
    })
}

/// Qué pasa al abrir una ruta con su aplicación (CC-11.6). Mayor es más grave.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Opens {
    Nothing,
    Runs,
    Installs,
}

const RUNS_EXT: [&str; 8] = [
    "desktop", "jar", "exe", "msi", "com", "bat", "cmd", "appimage",
];
const INSTALLS_EXT: [&str; 6] = ["deb", "rpm", "snap", "flatpak", "flatpakref", "flatpakrepo"];

/// Lo peor entre el nombre pedido, el de su ruta real y el bit `x` del archivo al que lleva. Lo usan
/// `classify` y el ejecutor, que lo repite justo antes de abrir.
// shortcut: lista fija de extensiones y bit `x`; un tipo que `gio` ejecute sin estar en ella se abre libre. Ampliarla si aparece uno (o mirar el tipo MIME).
pub(crate) fn opens_as(path: &Path) -> Opens {
    let by_name = |p: &Path| {
        // Una extensión que no es UTF-8 no puede ser ninguna de las listas.
        let Some(ext) = p.extension().and_then(|e| e.to_str()) else {
            return Opens::Nothing;
        };
        if INSTALLS_EXT.iter().any(|x| ext.eq_ignore_ascii_case(x)) {
            Opens::Installs
        } else if RUNS_EXT.iter().any(|x| ext.eq_ignore_ascii_case(x)) {
            Opens::Runs
        } else {
            Opens::Nothing
        }
    };
    // Si no se puede resolver, no existe o no se lee: `gio` tampoco lo abrirá, y el ejecutor lo repite.
    let real = std::fs::canonicalize(path).map_or(Opens::Nothing, |r| by_name(&r));
    let runs = match std::fs::metadata(path) {
        Ok(m) if m.is_file() && m.permissions().mode() & 0o111 != 0 => Opens::Runs,
        Ok(_) => Opens::Nothing,
        Err(e) if missing(&e) => Opens::Nothing,
        // Falla cerrado: sin poder mirarlo, se trata como ejecutable.
        Err(_) => Opens::Runs,
    };
    by_name(path).max(real).max(runs)
}

/// `open_path`: comprueba la ruta justo antes y la abre con `gio open <ruta real>` (RF-07.15).
async fn open_path<R: CommandRunner>(
    ctx: &Ctx<'_, R>,
    path: &Path,
) -> Result<ToolOutput, ToolOutput> {
    // Cualquier `Confirm` lleva su aprobación, también la de `Execute` sobre una ruta protegida: la
    // de `wallpaper` (solo `ProtectedPath`) negaría lo ya aprobado.
    let approved = ctx.a.approval().is_some();
    let risk = ctx.a.risk();
    let (checked_env, asked) = (ctx.a.env().clone(), path.to_path_buf());
    let checks = move || openable(&checked_env, &asked, approved, risk);
    let real = match blocking(checks, ctx.cancel, Duration::ZERO).await {
        Ok(checked) => checked?,
        Err(Halted::Cancelled) => return Err(done(Outcome::Cancelled, NOT_LAUNCHED)),
        Err(Halted::Failed(e)) => {
            tracing::error!("desktop: falló la tarea de comprobación de la ruta: {e}");
            return Err(done(Outcome::Error, PATH_FAILED));
        }
    };
    let shown: String = real
        .chars()
        .map(|c| if is_unsafe_char(c) { '\u{FFFD}' } else { c })
        .collect();
    let opened = format!("pedí abrir {shown} con su aplicación; no sé qué muestra");
    let args = vec!["open".to_owned(), real];
    detached(ctx, &GIO, args, "abrir la ruta", opened).await
}

/// Lo que se mira en el disco justo antes de `gio open`: que la ruta no se haya vuelto protegida,
/// prohibida, ejecutable ni paquete sin la aprobación de eso, y que sea una carpeta o un archivo
/// regular. Devuelve la ruta real, absoluta: `gio` no la lee como opción.
// shortcut: entre esta comprobación y la apertura de `gio` la ruta puede cambiar (R-61); `gio open` no admite un descriptor. Cerrarlo si se abre por portal con fd.
fn openable(
    env: &PolicyEnv,
    path: &Path,
    approved: bool,
    risk: Risk,
) -> Result<String, ToolOutput> {
    still_allowed(path, env, approved, PATH_CHANGED)?;
    let failed = |e: io::Error| {
        if missing(&e) {
            return done(Outcome::Error, NO_PATH);
        }
        tracing::warn!(path = ?path, error = %e, "desktop: no se pudo comprobar la ruta");
        done(Outcome::Error, PATH_FAILED)
    };
    let real = std::fs::canonicalize(path).map_err(failed)?;
    still_allowed(&real, env, approved && real == path, PATH_CHANGED)?;
    let kind = std::fs::metadata(&real).map_err(failed)?.file_type();
    if !kind.is_dir() && !kind.is_file() {
        return Err(done(Outcome::NotExecuted, NOT_OPENABLE));
    }
    let needed = match opens_as(path).max(opens_as(&real)) {
        Opens::Nothing => None,
        Opens::Runs => Some(Reason::Execute),
        Opens::Installs => Some(Reason::Install),
    };
    if let Some(reason) = needed
        && risk != Risk::Confirm(reason)
    {
        tracing::warn!(path = ?real, ?reason, "desktop: la ruta cambió desde que se autorizó");
        return Err(done(Outcome::NotExecuted, PATH_CHANGED));
    }
    utf8(real).map_err(|why| done(Outcome::NotExecuted, format!("{why}; no se ejecutó")))
}

/// Lo que se mira en el disco justo antes de `gsettings` (E1, E7): que la imagen no se haya vuelto
/// protegida o prohibida desde que se autorizó, ni por la ruta pedida ni por la real, y que sea un
/// archivo regular con cabecera de imagen. Devuelve la URI `file://` de su ruta real: sin enlaces ni
/// `..`, lo que se comprobó es lo mismo que abrirá GNOME, que resuelve `..` sobre el texto.
// shortcut: entre esta comprobación y la lectura de GNOME queda una ventana en que la imagen puede cambiar; `gsettings` solo admite una URI, no un descriptor. Aceptable: lo peor es un fondo con otra imagen.
fn image_uri(env: &PolicyEnv, path: &Path, approved: bool) -> Result<String, ToolOutput> {
    still_allowed(path, env, approved, IMAGE_CHANGED)?;
    let failed = |e: io::Error| {
        if missing(&e) {
            return done(Outcome::Error, NO_IMAGE);
        }
        tracing::warn!(path = ?path, error = %e, "desktop: no se pudo comprobar la imagen");
        done(Outcome::Error, IMAGE_FAILED)
    };
    let real = std::fs::canonicalize(path).map_err(failed)?;
    // La ruta pedida puede no llegar a lo prohibido: `/proc/self/fd/N` da `Confirm` sin resolverse.
    // Y, como en `fs`, la aprobación vale para la ruta que vio el usuario, no para otra protegida a la
    // que lleve un enlace (G2 de F2, SEC B5).
    still_allowed(&real, env, approved && real == path, IMAGE_CHANGED)?;
    match head(&real, IMAGE_HEAD).map_err(failed)? {
        Some(bytes) if is_image(&bytes) => {}
        Some(_) => return Err(done(Outcome::Error, NOT_AN_IMAGE)),
        // Una carpeta, una FIFO o un dispositivo.
        None => return Err(done(Outcome::Error, NO_IMAGE)),
    }
    reqwest::Url::from_file_path(&real)
        .map(String::from)
        .map_err(|()| {
            tracing::error!(path = ?real, "desktop: la ruta de la imagen no es una URI file://");
            done(Outcome::Error, IMAGE_FAILED)
        })
}

/// `Free`, o `Confirm` con la aprobación de una ruta protegida; `Never` nunca (E1). Si no, `changed`.
fn still_allowed(
    path: &Path,
    env: &PolicyEnv,
    approved: bool,
    changed: &'static str,
) -> Result<(), ToolOutput> {
    match protection(path, Access::Read, env) {
        Protection::Free => Ok(()),
        Protection::Confirm if approved => Ok(()),
        p @ (Protection::Confirm | Protection::Never) => {
            tracing::warn!(path = ?path, protection = ?p, "desktop: la ruta cambió desde que se autorizó");
            Err(done(Outcome::NotExecuted, changed))
        }
    }
}

/// Los primeros `cap` bytes de `path`, o `None` si no es un archivo regular (una carpeta, una FIFO
/// o un dispositivo, que no se leen). Sigue los enlaces: la ruta ya se clasificó resolviéndolos.
fn head(path: &Path, cap: u64) -> io::Result<Option<Vec<u8>>> {
    let fd = rustix::fs::open(path, REOPEN, Mode::empty())?;
    if FileType::from_raw_mode(fstat(&fd)?.st_mode) != FileType::RegularFile {
        return Ok(None);
    }
    let mut buf = Vec::new();
    File::from(fd).take(cap).read_to_end(&mut buf)?;
    Ok(Some(buf))
}

/// ¿No está (`ENOENT`, `ENOTDIR` o un bucle de enlaces)?
fn missing(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    ) || e.raw_os_error() == Some(Errno::LOOP.raw_os_error())
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- URL (E3) ----

    #[test]
    fn normalize_lowercases_scheme_and_host_and_adds_the_slash() {
        assert_eq!(
            normalize_url("HTTPS://Ejemplo.COM").as_deref(),
            Ok("https://ejemplo.com/")
        );
        assert_eq!(
            normalize_url("http://example.com/a b?x=1#f").as_deref(),
            Ok("http://example.com/a%20b?x=1#f")
        );
    }

    #[test]
    fn normalize_is_idempotent() {
        let once = normalize_url("HTTPS://Ejemplo.COM/ñ").expect("válida");
        assert_eq!(normalize_url(&once), Ok(once));
    }

    #[test]
    fn normalize_rejects_other_schemes_credentials_and_missing_hosts() {
        for bad in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "data:text/plain,hola",
            "ftp://example.com/",
            "mailto:a@b.c",
            "http://u:p@example.com/",
            "http://u@example.com/",
            "http://:p@example.com/",
            "https://",
            "http://",
            "https://:80/",
            "no es una url",
            "/ruta/relativa",
            "",
        ] {
            assert!(normalize_url(bad).is_err(), "{bad:?} debía fallar");
        }
    }

    #[test]
    fn normalize_rejects_control_and_bidi() {
        for bad in [
            "https://example.com/\u{1b}[31m",
            "https://example.com/\n",
            "https://example.com/\0",
            "https://example.com/\u{202E}gpj",
            "https://example.com/\u{2066}",
        ] {
            assert!(normalize_url(bad).is_err(), "{bad:?} debía fallar");
        }
    }

    #[test]
    fn normalize_accepts_2048_characters_and_rejects_2049() {
        let prefix = "https://example.com/";
        let url = |n: usize| format!("{prefix}{}", "a".repeat(n - prefix.len()));
        assert!(normalize_url(&url(MAX_URL)).is_ok());
        assert!(normalize_url(&url(MAX_URL + 1)).is_err());
    }

    // ---- búsqueda (E3b, CC-09.3) ----

    #[test]
    fn search_url_encodes_enye_ampersand_and_question_mark() {
        assert_eq!(
            search_url("ñ & ?"),
            "https://www.google.com/search?q=%C3%B1+%26+%3F"
        );
    }

    #[test]
    fn search_url_keeps_the_query_in_a_single_parameter() {
        let url = search_url("a&q=b#c=d");
        assert_eq!(url, "https://www.google.com/search?q=a%26q%3Db%23c%3Dd");
    }

    // ---- lector de `.desktop` (E11) ----

    const BASIC: &str = "[Desktop Entry]\nType=Application\nName=Calculator\nName[es]=Calculadora\nExec=gnome-calculator\n";

    #[test]
    fn entry_prefers_the_spanish_name_and_keeps_the_generic_one() {
        assert_eq!(
            parse_entry(BASIC),
            Some(Entry {
                name: "Calculadora".into(),
                generic: "Calculator".into()
            })
        );
    }

    #[test]
    fn entry_without_a_spanish_name_uses_the_generic_one() {
        let text = "[Desktop Entry]\nType=Application\nName=Firefox\nName[fr]=Renard\n";
        assert_eq!(
            parse_entry(text),
            Some(Entry {
                name: "Firefox".into(),
                generic: "Firefox".into()
            })
        );
    }

    #[test]
    fn entry_hidden_from_menus_or_not_an_application_is_none() {
        for extra in ["NoDisplay=true", "Hidden=true"] {
            let text = format!("[Desktop Entry]\nType=Application\nName=X\n{extra}\n");
            assert_eq!(parse_entry(&text), None, "{extra}");
        }
        for ty in ["Link", "Directory", "application", ""] {
            let text = format!("[Desktop Entry]\nType={ty}\nName=X\n");
            assert_eq!(parse_entry(&text), None, "Type={ty}");
        }
        assert_eq!(parse_entry("[Desktop Entry]\nName=X\n"), None, "sin Type");
    }

    #[test]
    fn entry_with_false_flags_is_listed() {
        let text = "[Desktop Entry]\nType=Application\nName=X\nNoDisplay=false\nHidden=false\n";
        assert!(parse_entry(text).is_some());
    }

    #[test]
    fn entry_ignores_other_groups_keys_before_the_group_and_comments() {
        let text = "Name=Antes\n# comentario\n\n[Desktop Entry]\nType=Application\nName=Bueno\n\
                    [Desktop Action nueva]\nName=Accion\nNoDisplay=true\n";
        assert_eq!(
            parse_entry(text),
            Some(Entry {
                name: "Bueno".into(),
                generic: "Bueno".into()
            })
        );
        assert_eq!(parse_entry("Type=Application\nName=X\n"), None);
        assert_eq!(
            parse_entry("[Otro]\nType=Application\nName=X\n"),
            None,
            "sin [Desktop Entry]"
        );
    }

    #[test]
    fn entry_without_a_name_or_with_an_empty_one_is_none() {
        assert_eq!(parse_entry("[Desktop Entry]\nType=Application\n"), None);
        assert_eq!(
            parse_entry("[Desktop Entry]\nType=Application\nName=\n"),
            None
        );
    }

    #[test]
    fn entry_name_is_sanitised_and_capped() {
        let text = "[Desktop Entry]\nType=Application\nName=Mala\u{202E}app\u{1b}[0m\n";
        let entry = parse_entry(text).expect("válida");
        assert!(
            !entry.name.chars().any(dayana_common::is_unsafe_char),
            "{:?}",
            entry.name
        );
        assert!(entry.name.contains('\u{FFFD}'), "{:?}", entry.name);
        let long = format!(
            "[Desktop Entry]\nType=Application\nName={}\n",
            "N".repeat(300)
        );
        assert_eq!(
            parse_entry(&long).expect("válida").name.chars().count(),
            MAX_APP_NAME
        );
    }

    // ---- cabecera de imagen (E7) ----

    #[test]
    fn is_image_accepts_png_jpeg_webp_gif_and_bmp() {
        let heads: [&[u8]; 6] = [
            b"\x89PNG\r\n\x1a\n\0\0\0\r",
            b"\xFF\xD8\xFF\xE0\0\x10JFIF\0\x01",
            b"RIFF\x24\0\0\0WEBPVP8 ",
            b"GIF87a\x01\0\x01\0\0\0",
            b"GIF89a\x01\0\x01\0\0\0",
            b"BM\x36\0\0\0\0\0\0\0\x36\0",
        ];
        for head in heads {
            assert!(is_image(head), "{head:?}");
        }
    }

    #[test]
    fn is_image_rejects_garbage_other_formats_and_short_heads() {
        let heads: [&[u8]; 10] = [
            b"",
            b"hola mundo!",
            b"<svg xmlns=\"x\">",
            b"RIFF\x24\0\0\0WAVEfmt ",
            b"RIFF\x24\0\0\0",
            b"GIF90a\x01\0\x01\0\0\0",
            b"\x89PNG\r\n",
            b"\xFF\xD8",
            b"\0\0\0\x20ftypavif",
            b"%PDF-1.7\n%\xE2\xE3\xCF\xD3",
        ];
        for head in heads {
            assert!(!is_image(head), "{head:?}");
        }
    }

    // ---- portapapeles (E9) ----

    #[test]
    fn clean_clipboard_keeps_newline_tab_and_emojis_and_replaces_the_rest() {
        assert_eq!(
            clean_clipboard("a\nb\tc 👍\u{1b}[31m\u{202E}\r\0"),
            "a\nb\tc 👍\u{FFFD}[31m\u{FFFD}\u{FFFD}\u{FFFD}"
        );
        assert_eq!(clean_clipboard("sin nada raro"), "sin nada raro");
    }

    // ---- carpetas de aplicaciones (E5) ----

    fn dirs(vars: &'static [(&'static str, &'static str)]) -> Vec<PathBuf> {
        app_dirs(Path::new("/home/prueba"), &|name| {
            vars.iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| (*v).to_owned())
                .ok_or(VarError::NotPresent)
        })
    }

    #[test]
    fn app_dirs_default_to_the_xdg_defaults() {
        assert_eq!(
            dirs(&[]),
            [
                "/home/prueba/.local/share/applications",
                "/usr/local/share/applications",
                "/usr/share/applications"
            ]
            .map(PathBuf::from)
        );
    }

    #[test]
    fn app_dirs_follow_the_xdg_variables_in_order() {
        assert_eq!(
            dirs(&[("XDG_DATA_HOME", "/x/data"), ("XDG_DATA_DIRS", "/a:/b")]),
            ["/x/data/applications", "/a/applications", "/b/applications"].map(PathBuf::from)
        );
    }

    #[test]
    fn app_dirs_treat_empty_variables_as_unset() {
        assert_eq!(
            dirs(&[("XDG_DATA_HOME", ""), ("XDG_DATA_DIRS", "")]),
            dirs(&[])
        );
    }

    // ---- GREEN: lo que las mutaciones dejaron sin cubrir ----

    #[test]
    fn clean_clipboard_turns_crlf_into_lf_and_a_lone_cr_into_the_replacement() {
        assert_eq!(clean_clipboard("a\r\nb\rc\r\n"), "a\nb\u{FFFD}c\n");
    }

    #[test]
    fn entry_hidden_by_any_of_its_flags_is_none_whatever_comes_after() {
        let text = "[Desktop Entry]\nType=Application\nName=X\nNoDisplay=true\nHidden=false\n";
        assert_eq!(parse_entry(text), None);
    }

    fn home_env(home: &Path) -> PolicyEnv {
        PolicyEnv::for_tests(home, 1)
    }

    #[test]
    fn image_uri_is_the_real_path_without_links_or_dot_dot() {
        // `enlace/../foto.png`: el disco resuelve `..` tras el enlace (`real/foto.png`); GNOME lo
        // haría sobre el texto (`foto.png`). La URI debe llevar la que se comprobó.
        let home = tempfile::TempDir::new().expect("tempdir");
        let real = home.path().join("real");
        std::fs::create_dir_all(real.join("sub")).expect("carpetas");
        std::fs::write(real.join("foto.png"), b"\x89PNG\r\n\x1a\n\0\0\0\r").expect("imagen");
        std::os::unix::fs::symlink(real.join("sub"), home.path().join("enlace")).expect("enlace");
        let asked = home.path().join("enlace/../foto.png");
        let uri = image_uri(&home_env(home.path()), &asked, false).expect("imagen válida");
        let expected = reqwest::Url::from_file_path(real.join("foto.png")).expect("uri");
        assert_eq!(uri, expected.as_str());
    }

    /// `scan_apps` en otro hilo, con plazo: una FIFO que bloqueara no cuelga la prueba.
    fn scan_within(dirs: Vec<PathBuf>, cap: usize) -> Apps {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || tx.send(scan_apps(&dirs, cap)));
        // Holgado para un equipo cargado: solo tiene que distinguir de un bloqueo (G2 de F2, PT B-1).
        rx.recv_timeout(std::time::Duration::from_secs(10))
            .expect("scan_apps no debe bloquearse")
    }

    fn app_entry(name: &str) -> String {
        format!("[Desktop Entry]\nType=Application\nName={name}\n")
    }

    fn names(apps: &Apps) -> Vec<&str> {
        apps.list.iter().map(|x| x.entry.name.as_str()).collect()
    }

    #[test]
    fn scan_skips_fifos_folders_and_broken_links_follows_good_links_and_honours_overrides() {
        use rustix::fs::{CWD, mknodat};
        let first = tempfile::TempDir::new().expect("tempdir");
        let second = tempfile::TempDir::new().expect("tempdir");
        let outside = tempfile::TempDir::new().expect("tempdir");
        let (a, b) = (first.path(), second.path());
        std::fs::write(outside.path().join("real.desktop"), app_entry("Enlazada")).expect("real");
        std::os::unix::fs::symlink(outside.path().join("real.desktop"), a.join("bueno.desktop"))
            .expect("enlace");
        std::os::unix::fs::symlink(outside.path().join("no-existe"), a.join("roto.desktop"))
            .expect("enlace roto");
        std::fs::create_dir(a.join("carpeta.desktop")).expect("carpeta");
        let fifo = a.join("fifo.desktop");
        mknodat(CWD, &fifo, FileType::Fifo, Mode::from_raw_mode(0o600), 0).expect("fifo");
        // El `Hidden=true` de la primera carpeta tapa la misma aplicación de la segunda.
        let hidden = "[Desktop Entry]\nType=Application\nName=Tapada\nHidden=true\n";
        std::fs::write(a.join("tapada.desktop"), hidden).expect("tapada");
        std::fs::write(b.join("tapada.desktop"), app_entry("Tapada Sistema")).expect("tapada");
        // Lo que no se lista en la primera no reclama el ID: la FIFO y la carpeta dejan pasar estas.
        std::fs::write(b.join("fifo.desktop"), app_entry("Fifo Sistema")).expect("fifo2");
        std::fs::write(b.join("carpeta.desktop"), app_entry("Carpeta Sistema")).expect("carpeta2");
        let apps = scan_within(vec![a.to_path_buf(), b.to_path_buf()], MAX_ENTRIES);
        assert_eq!(
            names(&apps),
            ["Carpeta Sistema", "Enlazada", "Fifo Sistema"]
        );
        assert_eq!(apps.failed, 0);
        let link = a.join("bueno.desktop").to_string_lossy().into_owned();
        assert!(apps.list.iter().any(|x| x.path == link), "{:?}", apps.list);
    }

    // ---- ronda 1 de la G2 ----

    #[test]
    fn unreadable_desktop_files_count_as_failed_and_do_not_claim_their_id() {
        use std::os::unix::ffi::OsStrExt;
        let first = tempfile::TempDir::new().expect("tempdir");
        let second = tempfile::TempDir::new().expect("tempdir");
        let (a, b) = (first.path(), second.path());
        let mut big = app_entry("Gigante");
        big.push_str(&"#".repeat(MAX_DESKTOP_FILE as usize));
        std::fs::write(a.join("gigante.desktop"), big).expect("gigante");
        std::fs::write(
            a.join("binario.desktop"),
            b"[Desktop Entry]\nName=\xff\xfe\n",
        )
        .expect("bin");
        let raw = std::ffi::OsStr::from_bytes(b"raro\xff.desktop");
        std::fs::write(a.join(raw), app_entry("Raro")).expect("raro");
        for id in ["gigante", "binario"] {
            let name = format!("{id} sistema");
            std::fs::write(b.join(format!("{id}.desktop")), app_entry(&name)).expect("sistema");
        }
        let apps = scan_within(vec![a.to_path_buf(), b.to_path_buf()], MAX_ENTRIES);
        assert_eq!(
            apps.failed, 3,
            "gigante, binario y el nombre que no es UTF-8"
        );
        assert_eq!(names(&apps), ["binario sistema", "gigante sistema"]);
    }

    #[test]
    fn scan_stops_at_the_entry_cap_and_counts_it_as_failed() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        for n in 0..4 {
            std::fs::write(dir.path().join(format!("{n}.desktop")), app_entry("X")).expect("app");
        }
        let apps = scan_within(vec![dir.path().to_path_buf()], 3);
        assert_eq!((apps.list.len(), apps.failed), (3, 1));
        let apps = scan_within(vec![dir.path().to_path_buf()], 4);
        assert_eq!((apps.list.len(), apps.failed), (4, 0));
    }

    #[test]
    fn scan_without_a_single_readable_folder_is_incomplete() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let file = dir.path().join("archivo");
        std::fs::write(&file, "no es una carpeta").expect("archivo");
        let apps = scan_within(vec![dir.path().join("no-existe"), file], MAX_ENTRIES);
        assert!(apps.list.is_empty());
        assert_eq!(apps.failed, 1);
        // Una carpeta vacía sí se leyó: «no hay aplicaciones» es verdad.
        let apps = scan_within(vec![dir.path().to_path_buf()], MAX_ENTRIES);
        assert_eq!(apps.failed, 0);
    }

    #[test]
    fn app_dirs_ignore_relative_paths() {
        assert_eq!(
            dirs(&[("XDG_DATA_HOME", "rel"), ("XDG_DATA_DIRS", "rel:/abs")]),
            [
                "/home/prueba/.local/share/applications",
                "/abs/applications"
            ]
            .map(PathBuf::from)
        );
    }

    #[test]
    fn a_bmp_needs_its_reserved_bytes_at_zero() {
        assert!(!is_image(b"BM\x36\0\0\0\x01\0\0\0\x36\0"));
        assert!(!is_image(b"BM hola mundo"));
        assert!(!is_image(b"BM\x36\0\0\0\0\0\0"));
    }

    #[test]
    fn the_rules_shared_with_parse() {
        assert!(is_query(&"ñ".repeat(MAX_QUERY)));
        assert!(!is_query(&"ñ".repeat(MAX_QUERY + 1)));
        for bad in ["", "  ", "a\nb", "a\u{202E}b"] {
            assert!(!is_query(bad), "{bad:?}");
            assert!(!is_app_name(bad), "{bad:?}");
        }
        assert!(is_app_name("-n"));
        assert!(is_clipboard_text(&"a".repeat(MAX_CLIPBOARD)));
        for bad in [
            String::new(),
            "a\0b".to_owned(),
            "a".repeat(MAX_CLIPBOARD + 1),
        ] {
            assert!(!is_clipboard_text(&bad), "{}", bad.len());
        }
    }

    #[test]
    fn wl_paste_messages_tell_an_empty_clipboard_from_a_failure() {
        let out = |stderr: &str| CmdOutput {
            stdout: Vec::new(),
            stderr: stderr.as_bytes().to_vec(),
            discarded_bytes: 0,
            launch_error: None,
            signal: None,
            exit_code: Some(1),
            timed_out: false,
            cancelled: false,
            left_running: false,
        };
        for empty in [
            "Nothing is copied",
            "No selection",
            "No suitable type of content copied",
            "NOTHING IS COPIED\n",
        ] {
            assert_eq!(
                not_copied(&out(empty)).content,
                EMPTY_OR_NO_TEXT,
                "{empty:?}"
            );
        }
        for other in ["Failed to connect to a Wayland server", "", "error"] {
            let failed = not_copied(&out(other));
            assert_eq!(failed.content, CLIPBOARD_FAILED, "{other:?}");
            assert_eq!(failed.outcome, Outcome::Error);
        }
    }
}
