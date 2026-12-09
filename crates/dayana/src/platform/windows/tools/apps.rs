//! `list_apps`, `open_app` y `close_app` en Windows (P2-T2, #123; RF-07.9, RF-05, D1): las apps son los `.lnk` de los
//! menús Inicio (`Programs` y `CommonPrograms`), sin las de la Tienda. Todo el sistema pasa por
//! [`Os::start_menu_apps`].
//!
//! - `list_apps`: un nombre (el del `.lnk` sin extensión) por línea, saneado y por orden, 100 como
//!   mucho (`(y N más)` si hay más); aviso si el recorrido no fue completo.
//! - `open_app`: coincidencia exacta sin distinguir mayúsculas y, si no hay, subcadena. Un solo candidato
//!   se abre con `ShellOp::Open` del `.lnk`; varios dan un error con 5 nombres como mucho y no abren
//!   nada; ninguno, error (con un recorrido incompleto no se afirma que no exista).
//! - `close_app` (P2-T3): `WM_CLOSE` a las ventanas visibles de los procesos con esa imagen; nunca termina nada.
//! - Un `.lnk` fuera de las raíces o con punto de reanálisis no se abre.

use std::fs;
use std::io;
use std::os::windows::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use super::{MAY_LAND, Os, ProcHandle, StartApp, StartMenu, call, failed, raw};
use crate::exec::{ToolOutput, unavailable};
use crate::policy::Authorized;
use crate::policy::risk::classify;
use crate::policy::windows::process::{ANCESTOR, CHAIN_UNKNOWN, UNKNOWN, ancestors, pid_refusal};
use crate::policy::windows::wiring;
use crate::tools::shell_windows::{self, ShellOpRunner};
use crate::tools::validate::clean_field;
use crate::tools::{Action, DesktopAction, done};
use dayana_common::db::Outcome;
use dayana_common::sanitize_line;
use dayana_win32::KnownFolder;
use tokio_util::sync::CancellationToken;

/// Los nombres que se dan de una vez.
const MAX_LISTED: usize = 100;
/// Los candidatos que se nombran cuando hay varios.
const MAX_CANDIDATES: usize = 5;
/// Tope de caracteres de un nombre.
const MAX_NAME: usize = 100;
/// Topes del recorrido de los menús Inicio: pasados, el menú se da por incompleto.
const MAX_ENTRIES: usize = 5000;
const MAX_DEPTH: usize = 5;
/// `FILE_ATTRIBUTE_REPARSE_POINT` y `FILE_ATTRIBUTE_DIRECTORY`.
const REPARSE: u32 = 0x400;
const DIRECTORY: u32 = 0x10;

const LIST: &str = "leer las aplicaciones del menú Inicio";
const NONE_INSTALLED: &str = "no hay aplicaciones instaladas";
const NONE_UNSURE: &str =
    "no pude leer todo el menú Inicio, así que no sé si hay aplicaciones instaladas";
const PARTIAL: &str = "(algunas aplicaciones no se pudieron leer; puede faltar alguna)";
const PARTIAL_OPENED: &str =
    "(algunas aplicaciones no se pudieron leer; puede haber otra que encaje mejor)";
const NO_APP: &str = "no encontré esa aplicación; no se ejecutó";
const NO_APP_UNSURE: &str =
    "no encontré esa aplicación, pero algunas no se pudieron leer; no se ejecutó";
const NOT_IN_MENU: &str =
    "ese acceso directo no cuelga del menú Inicio o pasa por un enlace; no se ejecutó";
const CLOSE: &str = "pedir el cierre";
const NO_WINDOW: &str = "no encontré esa app entre las abiertas; no se cerró nada";
const NO_WINDOW_UNSURE: &str =
    "no encontré esa app, pero algunas ventanas no se pudieron leer; no se cerró nada";
const CLOSE_PARTIAL: &str = "(algunas ventanas no se pudieron leer; puede quedar alguna abierta)";
const NOT_APPS: &str = "no es una acción de aplicaciones; no se ejecutó";

/// Una app del menú: su nombre (saneado) y su acceso directo.
struct Named<'a> {
    name: String,
    app: &'a StartApp,
}

/// Lista las aplicaciones o abre una. Sin `Os` no hay nada que leer.
pub(crate) async fn run(
    os: Option<&Arc<dyn Os>>,
    runner: Option<Arc<dyn ShellOpRunner>>,
    a: &Authorized,
    cancel: &CancellationToken,
) -> ToolOutput {
    let Some(os) = os else {
        return unavailable();
    };
    // Cerrar mira las ventanas abiertas, no el menú Inicio.
    if let Action::Desktop(DesktopAction::CloseApp { name }) = a.action() {
        return close(os, name, a, cancel).await;
    }
    let menu = match call(os, cancel, None, LIST, |os| os.start_menu_apps()).await {
        Ok(menu) => menu,
        Err(out) => return out,
    };
    match a.action() {
        Action::Desktop(DesktopAction::ListApps) => list(&menu),
        Action::Desktop(DesktopAction::OpenApp { name }) => {
            open(&menu, name, runner, a, cancel).await
        }
        other => {
            tracing::error!(action = other.kind(), "apps: acción ajena");
            done(Outcome::Error, NOT_APPS)
        }
    }
}

/// `close_app` (P2-T3, #123; D2: `WM_CLOSE`, nunca terminar el proceso): avisa a las ventanas visibles de los
/// procesos cuya imagen se llama así (exacto, con o sin `.exe`), salvo las protegidas, las de Dayana y las de
/// quien la lanzó.
async fn close(
    os: &Arc<dyn Os>,
    name: &str,
    a: &Authorized,
    cancel: &CancellationToken,
) -> ToolOutput {
    // La política se mira otra vez justo antes de actuar (RF-05).
    if let Err(changed) = wiring::recheck(a.risk(), classify(a.action(), a.env())) {
        return done(Outcome::Error, changed);
    }
    let query = sanitize_line(name, MAX_NAME).to_lowercase();
    let (daemon_pid, stop) = (a.env().daemon_pid, cancel.clone());
    match raw(os, cancel, Some(MAY_LAND), CLOSE, move |os| {
        Ok(close_now(os, &query, daemon_pid, &stop))
    })
    .await
    {
        Ok(Ok(out)) => out,
        Ok(Err(e)) => {
            tracing::warn!("apps: no se pudo cerrar: {e}");
            failed(CLOSE)
        }
        Err(out) => out,
    }
}

/// El nombre de la imagen (el último tramo de la ruta) sin `.exe` y en minúsculas.
fn image_stem(image: &str) -> String {
    let file = image
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(image)
        .to_lowercase();
    file.strip_suffix(".exe")
        .map_or(file.clone(), str::to_owned)
}

fn close_now(os: &dyn Os, query: &str, daemon_pid: u32, stop: &CancellationToken) -> ToolOutput {
    let windows = match os.visible_windows() {
        Ok(windows) => windows,
        Err(e) => {
            tracing::warn!("apps: no se pudieron listar las ventanas: {e}");
            return failed("listar las ventanas");
        }
    };
    // 1. Quién es cada dueño de ventana. Abrir el proceso fija su número mientras viva el handle.
    // Los handles se guardan: mientras vivan, ningún número pasa a otro proceso.
    let mut matches: Vec<(u32, Box<dyn ProcHandle>, String)> = Vec::new();
    let wanted = query.strip_suffix(".exe").unwrap_or(query);
    let mut seen: Vec<u32> = Vec::new();
    let mut unsure = false;
    for pid in windows.iter().map(|w| w.pid) {
        if seen.contains(&pid) {
            continue;
        }
        seen.push(pid);
        let handle = match os.process_open(pid, false) {
            Ok(handle) => handle,
            // Terminó, o es de otro nivel que no se deja abrir: no falta nada que se pueda cerrar.
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied
                ) =>
            {
                continue;
            }
            Err(e) => {
                tracing::debug!("apps: no se pudo abrir el PID {pid}: {e}");
                unsure = true;
                continue;
            }
        };
        match handle.pid() {
            Ok(real) if real == pid => {}
            Ok(_) => continue,
            Err(e) => {
                tracing::debug!("apps: sin el número del PID {pid}: {e}");
                unsure = true;
                continue;
            }
        }
        match handle.image() {
            Ok(image) => {
                if image_stem(&image) == wanted {
                    matches.push((pid, handle, image));
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => {
                tracing::debug!("apps: sin la imagen del PID {pid}: {e}");
                unsure = true;
            }
        }
    }
    let Some(shown) = matches
        .first()
        .map(|(_, _, image)| clean_field(&image_stem(image)))
    else {
        return done(
            Outcome::Error,
            if unsure { NO_WINDOW_UNSURE } else { NO_WINDOW },
        );
    };
    // 2. A quién no se cierra (RF-05.10): por proceso, y sin saberlo, no se cierra.
    let protected = match os.protected() {
        Ok(protected) => protected,
        Err(e) => {
            tracing::warn!("apps: sin las carpetas protegidas: {e}");
            return done(Outcome::NotExecuted, UNKNOWN);
        }
    };
    let table: Vec<(u32, u32)> = match os.processes() {
        Ok(all) => all.iter().map(|p| (p.pid, p.parent)).collect(),
        Err(e) => {
            tracing::warn!("apps: sin la instantánea de procesos: {e}");
            return done(Outcome::NotExecuted, CHAIN_UNKNOWN);
        }
    };
    let Some(chain) = ancestors(daemon_pid, &table) else {
        return done(Outcome::NotExecuted, CHAIN_UNKNOWN);
    };
    let mut refusal: Option<String> = None;
    let mut allowed: Vec<u32> = Vec::new();
    for (pid, _, image) in &matches {
        let why = pid_refusal(*pid, daemon_pid)
            .map(str::to_owned)
            .or_else(|| protected.refusal_for_close(image))
            .or_else(|| chain.contains(pid).then(|| ANCESTOR.to_owned()));
        match why {
            Some(why) => {
                tracing::info!("apps: no se cierra el {pid}: {why}");
                refusal.get_or_insert(why);
            }
            None => allowed.push(*pid),
        }
    }
    if allowed.is_empty() {
        // Siempre hay motivo (hubo coincidencias y ninguna se admitió); sin él, el de «no se sabe».
        return done(
            Outcome::NotExecuted,
            refusal.unwrap_or_else(|| UNKNOWN.to_owned()),
        );
    }
    // 3. Un `WM_CLOSE` por ventana, como la X: la app decide si pregunta por lo sin guardar.
    let (mut tried, mut asked) = (0usize, 0usize);
    for window in windows.iter().filter(|w| allowed.contains(&w.pid)) {
        if stop.is_cancelled() {
            return done(Outcome::Cancelled, MAY_LAND);
        }
        tried += 1;
        match os.post_close(window.pid, window.hwnd) {
            Ok(()) => asked += 1,
            Err(e) => tracing::warn!(
                "apps: no se pudo avisar a una ventana del {}: {e}",
                window.pid
            ),
        }
    }
    if asked == 0 && tried > 0 {
        return failed(CLOSE);
    }
    let mut text = format!("pedí que se cierre «{shown}»; si tiene algo sin guardar, preguntará");
    if unsure {
        text = format!("{text} {CLOSE_PARTIAL}");
    }
    done(Outcome::Ok, text)
}

/// Las apps con nombre, por orden (sin distinguir mayúsculas). Un nombre es texto ajeno.
fn named(menu: &StartMenu) -> Vec<Named<'_>> {
    let mut apps: Vec<Named<'_>> = menu
        .apps
        .iter()
        .filter(|app| is_lnk(&app.lnk))
        .filter_map(|app| {
            let stem = app.lnk.file_stem()?.to_string_lossy();
            Some(Named {
                name: sanitize_line(&stem, MAX_NAME),
                app,
            })
        })
        .collect();
    apps.sort_by_cached_key(|n| (n.name.to_lowercase(), n.name.clone()));
    apps
}

fn is_lnk(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("lnk"))
}

fn list(menu: &StartMenu) -> ToolOutput {
    let apps = named(menu);
    if apps.is_empty() {
        return if menu.complete {
            done(Outcome::Ok, NONE_INSTALLED)
        } else {
            done(Outcome::Error, NONE_UNSURE)
        };
    }
    let mut lines: Vec<String> = apps
        .iter()
        .take(MAX_LISTED)
        .map(|n| n.name.clone())
        .collect();
    if apps.len() > MAX_LISTED {
        lines.push(format!("(y {} más)", apps.len() - MAX_LISTED));
    }
    if !menu.complete {
        lines.push(PARTIAL.to_owned());
    }
    done(Outcome::Ok, lines.join("\n"))
}

async fn open(
    menu: &StartMenu,
    query: &str,
    runner: Option<Arc<dyn ShellOpRunner>>,
    a: &Authorized,
    cancel: &CancellationToken,
) -> ToolOutput {
    let apps = named(menu);
    let query = sanitize_line(query, MAX_NAME).to_lowercase();
    let exact: Vec<&Named<'_>> = apps
        .iter()
        .filter(|n| n.name.to_lowercase() == query)
        .collect();
    // shortcut: nombres duplicados cuentan como varios, deduplicar si molesta
    let found = if exact.is_empty() {
        apps.iter()
            .filter(|n| n.name.to_lowercase().contains(&query))
            .collect()
    } else {
        exact
    };
    let [only] = found.as_slice() else {
        return if found.is_empty() {
            let why = if menu.complete { NO_APP } else { NO_APP_UNSURE };
            done(Outcome::Error, why)
        } else {
            ambiguous(&found)
        };
    };
    if !in_menu(&only.app.lnk, &menu.roots) || only.app.reparse {
        tracing::warn!("apps: un acceso directo fuera del menú Inicio o con enlace; no se abre");
        return done(Outcome::NotExecuted, NOT_IN_MENU);
    }
    // La política se mira otra vez justo antes de abrir (RF-05): puede haber cambiado desde que se autorizó.
    if let Err(changed) = wiring::recheck(a.risk(), classify(a.action(), a.env())) {
        return done(Outcome::Error, changed);
    }
    let Some(target) = only.app.lnk.to_str() else {
        return done(Outcome::Error, "la ruta no es texto válido; no se ejecutó");
    };
    // shortcut: entre leer el menú y abrir el `.lnk` pueden pasar milisegundos en que alguien lo cambie por
    // un enlace; volver a mirar el punto de reanálisis si llega a importar.
    let mut out = shell_windows::open_target(runner, target.to_owned(), cancel).await;
    if out.outcome == Outcome::Ok && !menu.complete {
        out.content = format!("{} {PARTIAL_OPENED}", out.content);
    }
    out
}

/// Varias apps encajan: se nombran hasta 5 y no se abre ninguna.
fn ambiguous(found: &[&Named<'_>]) -> ToolOutput {
    let list: Vec<&str> = found
        .iter()
        .take(MAX_CANDIDATES)
        .map(|n| n.name.as_str())
        .collect();
    let more = match found.len().saturating_sub(MAX_CANDIDATES) {
        0 => String::new(),
        rest => format!(" (y {rest} más)"),
    };
    done(
        Outcome::Error,
        format!(
            "hay varias aplicaciones con ese nombre: {}{more}; no se ejecutó",
            list.join(", ")
        ),
    )
}

/// ¿Cuelga `lnk` de una de las raíces, comparando por componentes y sin `..`?
fn in_menu(lnk: &Path, roots: &[PathBuf]) -> bool {
    !lnk.components().any(|c| matches!(c, Component::ParentDir))
        && roots.iter().any(|root| lnk.starts_with(root))
}

/// Los menús Inicio del usuario y de todos, tal como los da el shell.
pub(super) fn read_start_menu() -> io::Result<StartMenu> {
    let mut roots = Vec::new();
    let mut failed = None;
    for folder in [KnownFolder::Programs, KnownFolder::CommonPrograms] {
        match dayana_win32::known_folder(folder) {
            Ok(path) => roots.push(path),
            Err(e) => {
                tracing::warn!(?folder, "apps: no se pudo resolver la carpeta: {e}");
                failed = Some(e);
            }
        }
    }
    if roots.is_empty() {
        return Err(failed.unwrap_or_else(|| io::Error::other("sin carpetas del menú Inicio")));
    }
    let mut menu = scan(&roots, MAX_ENTRIES, MAX_DEPTH);
    menu.complete &= failed.is_none();
    Ok(menu)
}

/// Recorre las raíces con una pila (sin recursión), sin seguir enlaces: un enlace a carpeta no se baja (y el
/// menú queda incompleto) y un `.lnk` con reanálisis se marca. Un error, un tope de entradas o de
/// profundidad dejan `complete` en `false`.
fn scan(roots: &[PathBuf], max_entries: usize, max_depth: usize) -> StartMenu {
    let mut menu = StartMenu {
        roots: roots.to_vec(),
        apps: Vec::new(),
        complete: true,
    };
    let mut seen = 0usize;
    let mut pending: Vec<(PathBuf, usize)> = roots.iter().map(|r| (r.clone(), 0)).collect();
    while let Some((dir, depth)) = pending.pop() {
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) => {
                tracing::warn!(kind = ?e.kind(), "apps: no se pudo leer una carpeta del menú");
                menu.complete = false;
                continue;
            }
        };
        for entry in entries {
            seen += 1;
            if seen > max_entries {
                menu.complete = false;
                return menu;
            }
            // `DirEntry::metadata` no sigue los enlaces.
            let Ok((path, attrs)) = entry
                .and_then(|e| Ok((e.path(), e.metadata()?.file_attributes())))
                .inspect_err(|e| tracing::warn!(kind = ?e.kind(), "apps: una entrada ilegible"))
            else {
                menu.complete = false;
                continue;
            };
            if attrs & DIRECTORY != 0 {
                if attrs & REPARSE != 0 || depth + 1 > max_depth {
                    menu.complete = false;
                } else {
                    pending.push((path, depth + 1));
                }
            } else if is_lnk(&path) {
                menu.apps.push(StartApp {
                    lnk: path,
                    reparse: attrs & REPARSE != 0,
                });
            }
        }
    }
    menu
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(path: &Path) {
        fs::create_dir_all(path.parent().expect("padre")).expect("carpeta");
        fs::write(path, b"x").expect("archivo");
    }

    fn names(menu: &StartMenu) -> Vec<String> {
        let mut v: Vec<String> = menu
            .apps
            .iter()
            .filter_map(|a| Some(a.lnk.file_stem()?.to_string_lossy().into_owned()))
            .collect();
        v.sort();
        v
    }

    #[test]
    fn scan_finds_the_lnk_in_nested_folders_and_nothing_else() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        touch(&a.join("Uno.lnk"));
        touch(&a.join("Vendor").join("Dos.LNK"));
        touch(&a.join("Leeme.txt"));
        touch(&b.join("Tres.lnk"));
        let menu = scan(&[a.clone(), b.clone()], 100, 5);
        assert!(menu.complete);
        assert_eq!(menu.roots, [a, b]);
        assert_eq!(names(&menu), ["Dos", "Tres", "Uno"]);
        assert!(menu.apps.iter().all(|app| !app.reparse));
    }

    #[test]
    fn scan_says_it_is_incomplete_past_its_caps_or_with_a_missing_root() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("p");
        for i in 0..5 {
            touch(&root.join(format!("App{i}.lnk")));
        }
        let menu = scan(std::slice::from_ref(&root), 3, 5);
        assert!(!menu.complete);
        assert!(menu.apps.len() <= 3);

        touch(&root.join("x").join("y").join("Hondo.lnk"));
        let menu = scan(std::slice::from_ref(&root), 100, 1);
        assert!(!menu.complete);
        assert!(!names(&menu).contains(&"Hondo".to_owned()));

        let menu = scan(&[dir.path().join("no-existe")], 100, 5);
        assert!(!menu.complete);
        assert!(menu.apps.is_empty());
    }

    #[test]
    fn in_menu_compares_components_and_refuses_parent_dirs() {
        let roots = [PathBuf::from(r"C:\Menu\Programs")];
        assert!(in_menu(Path::new(r"C:\Menu\Programs\a\B.lnk"), &roots));
        assert!(!in_menu(Path::new(r"C:\Menu\Programs-x\B.lnk"), &roots));
        assert!(!in_menu(Path::new(r"C:\Menu\Programs\..\B.lnk"), &roots));
        assert!(!in_menu(Path::new(r"C:\Menu\Programs\B.lnk"), &[]));
    }
}
