//! Sesiones de Claude Code (F2-U17; RF-07.8, REQ §5.7, ADR-19, R-13).
//!
//! - `new`, `continue` y `resume` abren `gnome-terminal` con `claude`, fuera del cgroup del demonio
//!   (`systemd-run --user --scope`), con el argv fijo y los tres programas por ruta absoluta.
//! - `list_sessions` lee `~/.claude/projects/<carpeta codificada>/*.jsonl`: las 10 más recientes, con
//!   su primer mensaje saneado y su antigüedad.
//! - La carpeta puede venir como nombre: [`resolve`] lo busca bajo `~` antes de clasificar (D1).
//!
//! Todo el disco va en `spawn_blocking`. Al modelo, textos fijos; el detalle, a `tracing`. Una
//! lectura incompleta nunca se da por completa: ni «no hay sesiones» ni una carpeta «única».

use crate::agent::turn::hide_secrets;
use crate::exec::{CmdMode, CmdSpec, CommandRunner, ToolOutput};
use crate::policy::Authorized;
use crate::policy::blacklist::SYSTEM_PATH;
use crate::policy::paths::{Access, Protection, protection};
use crate::policy::risk::{PolicyEnv, Reason, Risk};
use crate::tools::command::utf8;
use crate::tools::fs::PrepareError;
use crate::tools::system::{check, done, in_scope, prepare, spec};
use crate::tools::{Action, ClaudeAction, FolderRef};
use dayana_common::db::Outcome;
use dayana_common::is_unsafe_char;
use rustix::fs::{AtFlags, CWD, Dir, FileType, Mode, OFlags, StatxFlags, fstat, openat, statx};
use rustix::io::Errno;
use serde_json::Value;
use std::collections::VecDeque;
use std::env::VarError;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio_util::sync::CancellationToken;

/// Sesiones que lista `list_sessions`.
pub(crate) const MAX_SESSIONS: usize = 10;
/// Bytes que se leen de cada `.jsonl`.
pub(crate) const MAX_READ: usize = 64 * 1024;
/// Caracteres del primer mensaje que se enseñan.
pub(crate) const MAX_TITLE_CHARS: usize = 120;
/// Candidatos que se enseñan cuando un nombre es ambiguo.
pub(crate) const MAX_CANDIDATES: usize = 5;
/// Profundidad máxima de la búsqueda de un nombre bajo `~` (los hijos de `~` son 1).
pub(crate) const MAX_DEPTH: usize = 4;
/// Para una sesión sin ningún mensaje de usuario que mostrar.
pub(crate) const NO_TITLE: &str = "(sin título)";

/// Entradas que mira la búsqueda de un nombre como mucho: `~` puede tener millones (D1).
const MAX_WALK: usize = 10_000;
/// Lo que puede durar la búsqueda de un nombre: el turno espera por ella (ronda 1 de la G2).
const WALK_TIME: Duration = Duration::from_secs(2);
/// Entradas de la carpeta de sesiones que se miran como mucho (D7).
const MAX_ENTRIES: usize = 1_000;
/// `gnome-terminal` pide la ventana a su servidor y sale: si tarda más, algo va mal (D5).
const TIMEOUT: Duration = Duration::from_secs(10);
/// Una carpeta, sin seguir el enlace final.
const SUBDIR: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);
/// Un `.jsonl`, sin seguir enlaces. `NONBLOCK`: una FIFO puesta en su lugar no espera a nadie.
const SESSION_FILE: OFlags = OFlags::RDONLY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK)
    .union(OFlags::NOCTTY)
    .union(OFlags::CLOEXEC);
/// Lo que se pasa al terminal de entre lo que conoce el demonio (D5). Sin `TERM`, que lo pone el
/// terminal, ni `LD_*` ni claves.
const LAUNCHER_VARS: [&str; 7] = [
    "HOME",
    "PATH",
    "LANG",
    "XDG_RUNTIME_DIR",
    "WAYLAND_DISPLAY",
    "DISPLAY",
    "DBUS_SESSION_BUS_ADDRESS",
];

const BAD_NAME: &str = "nombre de carpeta no válido; no se ejecutó";
const SEARCH_FAILED: &str =
    "no se pudo buscar la carpeta en tu carpeta personal; di su ruta completa";
const UNRESOLVED: &str = "carpeta sin resolver; no se ejecutó";
const NOT_A_FOLDER: &str = "la carpeta no existe o no es una carpeta; no se ejecutó";
const FOLDER_FAILED: &str = "no se pudo comprobar la carpeta; no se ejecutó";
/// La carpeta autorizada resuelve ahora a algo protegido o prohibido (ronda 1, SEC B1).
const FOLDER_CHANGED: &str = "la carpeta cambió o es protegida; no se ejecutó. Vuelve a pedirlo";
const BAD_ID: &str = "identificador de sesión no válido; no se ejecutó";
const MISSING_SESSION: &str = "esa sesión no existe en esa carpeta; no se ejecutó";
const NO_PREVIOUS: &str = "no hay sesiones anteriores en esa carpeta; puedo abrir una nueva";
const NO_SESSIONS: &str = "no hay sesiones de Claude Code en esa carpeta";
const SESSIONS_FAILED: &str = "no se pudieron leer las sesiones de Claude Code";
const SESSIONS_NOT_DIR: &str =
    "la carpeta de sesiones de Claude Code es un enlace o no es una carpeta; no se leyó";
const CAPPED_NONE: &str = "no se vio ninguna sesión entre las primeras 1000 entradas de la carpeta \
     de sesiones; puede haber más";
const CAPPED_LINE: &str =
    "(solo se miraron las primeras 1000 entradas de la carpeta de sesiones; puede faltar alguna)";
const UNREADABLE_TITLE: &str = "(no se pudo leer)";
const NOT_LAUNCHED: &str = "cancelado; no se ejecutó";

/// Convierte el nombre de una carpeta en una ruta (D1). Solo mira `Claude` con `Name`; el resto de
/// acciones y las rutas pasan sin cambios. Lee el disco: se llama desde `spawn_blocking`.
pub fn resolve(action: Action, env: &PolicyEnv) -> Result<Action, PrepareError> {
    resolve_with(action, env, MAX_WALK, WALK_TIME)
}

/// [`resolve`] con el tope de entradas y el plazo como parámetros, para probarlos pequeños.
fn resolve_with(
    action: Action,
    env: &PolicyEnv,
    cap: usize,
    time: Duration,
) -> Result<Action, PrepareError> {
    let Action::ClaudeCode(claude) = action else {
        return Ok(action);
    };
    let resolved = |folder| match folder {
        FolderRef::Name(name) => find_folder(&name, env, cap, time).map(FolderRef::Path),
        path @ FolderRef::Path(_) => Ok(path),
    };
    Ok(Action::ClaudeCode(match claude {
        ClaudeAction::New { folder } => ClaudeAction::New {
            folder: resolved(folder)?,
        },
        ClaudeAction::Continue { folder } => ClaudeAction::Continue {
            folder: resolved(folder)?,
        },
        ClaudeAction::Resume { folder, session_id } => ClaudeAction::Resume {
            folder: resolved(folder)?,
            session_id,
        },
        ClaudeAction::ListSessions { folder } => ClaudeAction::ListSessions {
            folder: resolved(folder)?,
        },
    }))
}

/// ¿Vale como nombre de carpeta (D1)? Un solo componente, sin `/`, control ni bidi, que no es `.`
/// ni `..` ni está en blanco, de 255 bytes como mucho. Lo usan `parse` y [`resolve`].
pub(crate) fn is_folder_name(text: &str) -> bool {
    !(text.trim().is_empty()
        || text == "."
        || text == ".."
        || text.len() > 255
        || text.contains('/')
        || text.chars().any(dayana_common::is_control_or_bidi))
}

/// La única carpeta llamada `name` bajo `~`, a [`MAX_DEPTH`] niveles como mucho, sin entrar en las
/// ocultas, los enlaces ni lo que no sea `Free` para `Search` (D1). Solo vale como única si la
/// búsqueda acabó entera: sin tope, sin plazo y sin carpetas ilegibles.
fn find_folder(
    name: &str,
    env: &PolicyEnv,
    cap: usize,
    time: Duration,
) -> Result<PathBuf, PrepareError> {
    if !is_folder_name(name) {
        return Err(PrepareError::Refused(BAD_NAME.to_owned()));
    }
    let home = &env.home;
    // `~` puede ser un enlace (`/home` → `/usr/home`); lo que cuelga de ella ya no se sigue.
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
    let root = openat(CWD, home, flags, Mode::empty()).map_err(|e| {
        tracing::warn!(home = ?home, error = %e, "claude_code: no se pudo abrir la carpeta personal");
        PrepareError::Failed(SEARCH_FAILED.to_owned())
    })?;
    let mut walk = Walk {
        wanted: name.to_lowercase(),
        env,
        cap,
        time,
        deadline: Instant::now() + time,
        visited: 0,
        stopped: None,
        unreadable: 0,
        hits: Vec::new(),
        // A lo ancho: con el tope, lo que está a menos niveles se mira antes.
        queue: VecDeque::from([(PathBuf::new(), 1)]),
    };
    while let Some((rel, depth)) = walk.queue.pop_front() {
        if !walk.dir(&root, rel, depth) {
            break;
        }
    }
    let shown = marked(name);
    let why = walk.incomplete();
    match (walk.hits.as_slice(), why.is_empty()) {
        ([one], true) => Ok(one.clone()),
        ([one], false) => Err(PrepareError::Refused(format!(
            "encontré «{shown}» en {}, pero la búsqueda quedó incompleta ({}) y puede haber otra \
             con el mismo nombre; di la ruta completa",
            marked(&one.to_string_lossy()),
            why.join("; ")
        ))),
        ([], _) => {
            let mut text = format!(
                "no encontré ninguna carpeta llamada «{shown}» en tu carpeta personal (hasta \
                 {MAX_DEPTH} niveles, sin las ocultas)"
            );
            for reason in &why {
                text.push_str("; ");
                text.push_str(reason);
            }
            text.push_str("; di su ruta completa");
            Err(PrepareError::Refused(text))
        }
        (many, _) => {
            let mut text = format!("hay varias carpetas llamadas «{shown}»");
            if !why.is_empty() {
                text.push_str(&format!(
                    " (y la búsqueda quedó incompleta: {})",
                    why.join("; ")
                ));
            }
            text.push_str("; pregunta cuál y usa su ruta:");
            for hit in many.iter().take(MAX_CANDIDATES) {
                text.push('\n');
                text.push_str(&marked(&hit.to_string_lossy()));
            }
            if many.len() > MAX_CANDIDATES {
                text.push_str(&format!("\n(y {} más)", many.len() - MAX_CANDIDATES));
            }
            Err(PrepareError::Refused(text))
        }
    }
}

/// Un nombre o una ruta para un texto de error: lo que no se ve o engaña (`is_unsafe_char`) pasa a
/// U+FFFD, para que se note que en la ruta hay algo raro.
fn marked(text: &str) -> String {
    text.chars()
        .map(|c| if is_unsafe_char(c) { '\u{FFFD}' } else { c })
        .collect()
}

/// Por qué un recorrido de [`find_folder`] se paró antes de acabar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stop {
    /// Se miraron todas las entradas del tope.
    Cap,
    /// Se cumplió el plazo.
    Time,
}

/// El recorrido de [`find_folder`].
struct Walk<'a> {
    /// El nombre buscado, en minúsculas.
    wanted: String,
    env: &'a PolicyEnv,
    cap: usize,
    /// El plazo, para decirlo en el error.
    time: Duration,
    deadline: Instant,
    visited: usize,
    stopped: Option<Stop>,
    /// Carpetas que no se pudieron abrir o leer enteras, y entradas cuyo tipo no se pudo mirar.
    unreadable: usize,
    /// Rutas absolutas de las carpetas con el nombre buscado.
    hits: Vec<PathBuf>,
    /// Carpetas por recorrer, relativas a `~`, con el nivel de sus entradas.
    queue: VecDeque<(PathBuf, usize)>,
}

impl Walk<'_> {
    /// Mira las entradas de `rel`, que son del nivel `depth`. `false` si hay que parar.
    // shortcut: el plazo se mira entre entradas: una sola llamada al sistema sobre un montaje colgado (NFS, FUSE) puede bloquear este hilo más de 2 s; sacar la búsqueda a un hilo con plazo propio si pasa en la G3 o en uso real.
    fn dir(&mut self, root: &OwnedFd, rel: PathBuf, depth: usize) -> bool {
        let home = &self.env.home;
        let mut dir = match open_under(root, &rel) {
            Ok(dir) => dir,
            // Ya no está o pasó a ser otra cosa: no queda nada que leer.
            Err(e @ (Errno::NOENT | Errno::NOTDIR | Errno::LOOP)) => {
                tracing::debug!(path = ?home.join(&rel), error = %e, "claude_code: ya no es una carpeta");
                return true;
            }
            Err(e) => {
                tracing::warn!(path = ?home.join(&rel), error = %e, "claude_code: no se pudo abrir una carpeta al buscar");
                self.unreadable += 1;
                return true;
            }
        };
        while let Some(entry) = dir.read() {
            let entry = match entry {
                Ok(entry) => entry,
                Err(e) => {
                    tracing::warn!(path = ?home.join(&rel), error = %e, "claude_code: no se pudo leer una carpeta al buscar");
                    self.unreadable += 1;
                    return true;
                }
            };
            let name = entry.file_name();
            if matches!(name.to_bytes(), b"." | b"..") {
                continue;
            }
            if self.visited == self.cap {
                self.stopped = Some(Stop::Cap);
                return false;
            }
            if Instant::now() >= self.deadline {
                self.stopped = Some(Stop::Time);
                return false;
            }
            self.visited += 1;
            // Las ocultas ni se recorren ni cuentan como acierto.
            if name.to_bytes().starts_with(b".") {
                continue;
            }
            let child_rel = rel.join(OsStr::from_bytes(name.to_bytes()));
            let look = || -> rustix::io::Result<FileType> {
                let st = statx(dir.fd()?, name, AtFlags::SYMLINK_NOFOLLOW, StatxFlags::TYPE)?;
                Ok(FileType::from_raw_mode(st.stx_mode.into()))
            };
            match is_dir(entry.file_type(), look) {
                Ok(true) => {}
                Ok(false) => continue,
                // Se borró mientras se leía la carpeta.
                Err(Errno::NOENT) => continue,
                Err(e) => {
                    tracing::warn!(path = ?home.join(&child_rel), error = %e, "claude_code: no se pudo mirar una entrada al buscar");
                    self.unreadable += 1;
                    continue;
                }
            }
            // Un nombre que no es UTF-8 no puede ser igual al pedido, que lo es.
            let hit =
                std::str::from_utf8(name.to_bytes()).is_ok_and(|n| n.to_lowercase() == self.wanted);
            let enter = depth < MAX_DEPTH;
            // Como en `fs.search`: lo que ni sale ni se recorre no hace falta clasificarlo, y
            // `protection` es lo caro del recorrido. `Search` cuenta también los antepasados de lo
            // protegido.
            let child = home.join(&child_rel);
            if !(hit || enter) || protection(&child, Access::Search, self.env) != Protection::Free {
                continue;
            }
            if hit {
                self.hits.push(child);
            }
            if enter {
                self.queue.push_back((child_rel, depth + 1));
            }
        }
        true
    }

    /// Por qué la búsqueda no fue completa; vacío si lo fue.
    fn incomplete(&self) -> Vec<String> {
        let mut why = Vec::new();
        match self.unreadable {
            0 => {}
            1 => why.push("1 carpeta no se pudo leer".to_owned()),
            n => why.push(format!("{n} carpetas no se pudieron leer")),
        }
        match self.stopped {
            Some(Stop::Cap) => why.push(format!(
                "se dejó de buscar tras mirar {} entradas",
                self.cap
            )),
            Some(Stop::Time) => why.push(format!(
                "se dejó de buscar al cumplirse el plazo de {} s",
                self.time.as_secs()
            )),
            None => {}
        }
        why
    }
}

/// ¿Es una carpeta, y no un enlace? Con el tipo de `readdir`; si no lo dio, con `look`, que mira la
/// entrada sin seguir el enlace.
fn is_dir(
    kind: FileType,
    look: impl FnOnce() -> rustix::io::Result<FileType>,
) -> rustix::io::Result<bool> {
    match kind {
        FileType::Directory => Ok(true),
        FileType::Unknown => look().map(|kind| kind == FileType::Directory),
        _ => Ok(false),
    }
}

/// La carpeta `rel` de `root`, bajando nombre a nombre sin seguir enlaces: lo que se abre es lo que
/// se recorrió.
fn open_under(root: &OwnedFd, rel: &Path) -> rustix::io::Result<Dir> {
    let mut fd: Option<OwnedFd> = None;
    for part in rel {
        let parent = fd.as_ref().map_or(root.as_fd(), AsFd::as_fd);
        fd = Some(openat(parent, part, SUBDIR, Mode::empty())?);
    }
    match fd {
        Some(fd) => Dir::new(fd),
        None => Dir::read_from(root),
    }
}

/// Nombre con que Claude Code guarda las sesiones de una carpeta: todo lo que no es ASCII
/// alfanumérico pasa a `-` (D3).
// shortcut: hipótesis de R-13 sin confirmar más allá de `/` y el espacio: un `-` por unidad UTF-16 (la expresión regular de JavaScript sin la bandera `u`), y Claude Code podría acortar las rutas muy largas; la regla además pierde información (`a.b` y `a-b` dan lo mismo). Comprobarlo con carpetas reales en la G3 y corregir la regla si no coincide.
pub fn encode_folder(folder: &Path) -> String {
    let mut out = String::new();
    for c in folder.to_string_lossy().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else {
            out.extend(std::iter::repeat_n('-', c.len_utf16()));
        }
    }
    out
}

/// ¿Tiene forma de UUID (8-4-4-4-12 hexadecimal)? (D8).
pub(crate) fn is_session_id(text: &str) -> bool {
    const PARTS: [usize; 5] = [8, 4, 4, 4, 12];
    let groups: Vec<&str> = text.split('-').collect();
    groups.len() == PARTS.len()
        && groups
            .iter()
            .zip(PARTS)
            .all(|(g, n)| g.len() == n && g.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// El texto sin sanear del primer mensaje del usuario en el comienzo de un `.jsonl` (D7). `None` si
/// no hay ninguno. La última línea se ignora si quedó cortada; las mal formadas, también.
pub(crate) fn first_user_message(head: &[u8]) -> Option<String> {
    head.split(|b| *b == b'\n').find_map(|line| {
        // Lo que no es UTF-8 o JSON (una línea rota, o la última, cortada) se ignora por diseño (D7).
        let line = std::str::from_utf8(line).ok()?;
        let value = serde_json::from_str::<Value>(line).ok()?;
        user_text(&value)
    })
}

/// El texto de una línea que es un mensaje escrito por el usuario: ni `isMeta`, ni un resultado de
/// herramienta, ni un envoltorio de órdenes o avisos (empiezan por `<`).
fn user_text(line: &Value) -> Option<String> {
    if line["type"] != "user" || line["message"]["role"] != "user" || line["isMeta"] == true {
        return None;
    }
    let text = match &line["message"]["content"] {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => {
            // Un `tool_result` lo pone Claude Code, aunque vaya junto a un texto.
            if blocks.iter().any(|b| b["type"] == "tool_result") {
                return None;
            }
            let texts: Vec<&str> = blocks
                .iter()
                .filter(|b| b["type"] == "text")
                .filter_map(|b| b["text"].as_str())
                .collect();
            texts.join(" ")
        }
        _ => return None,
    };
    let start = text.trim_start();
    (!start.is_empty() && !start.starts_with('<')).then_some(text)
}

/// Saneado de un título (D6): los espacios y saltos de línea, como un espacio; sin lo que no se ve o
/// engaña (control, bidi, ancho cero, etiquetas: `is_unsafe_char`); secretos a `***` y
/// [`MAX_TITLE_CHARS`] caracteres como mucho.
pub(crate) fn clean_title(text: &str) -> String {
    // Antes de cortar: un secreto que cruza el corte se oculta entero.
    let hidden = hide_secrets(text);
    // Se quitan, no se marcan: una ristra de etiquetas no debe gastarse el título en `�`.
    let flat: String = hidden
        .chars()
        .filter_map(|c| {
            if c.is_whitespace() {
                Some(' ')
            } else if is_unsafe_char(c) {
                None
            } else {
                Some(c)
            }
        })
        .collect();
    flat.trim().chars().take(MAX_TITLE_CHARS).collect()
}

/// «hace un momento», «hace 5 min», «hace 3 h», «hace 2 días» (D7).
pub(crate) fn age(elapsed: Duration) -> String {
    let secs = elapsed.as_secs();
    match secs {
        0..60 => "hace un momento".to_owned(),
        60..3_600 => format!("hace {} min", secs / 60),
        3_600..86_400 => format!("hace {} h", secs / 3_600),
        _ => match secs / 86_400 {
            1 => "hace 1 día".to_owned(),
            days => format!("hace {days} días"),
        },
    }
}

/// Entorno de la terminal que se lanza (D5): lista cerrada, en este orden y solo las que `lookup`
/// conoce, salvo `PATH`, que cae a `SYSTEM_PATH` si falta. Nunca `TERM`, `LD_*` ni claves.
pub(crate) fn launcher_env(lookup: &dyn Fn(&str) -> Option<String>) -> Vec<(String, String)> {
    let vars: Vec<(String, String)> = LAUNCHER_VARS
        .iter()
        .filter_map(|&name| {
            let value = match lookup(name) {
                Some(value) => value,
                // La sesión de Claude Code necesita un `PATH` (`git`, `cargo`); Dayana no lo usa
                // para buscar nada: los tres programas van por ruta absoluta.
                None if name == "PATH" => {
                    tracing::warn!(
                        "claude_code: el demonio no tiene PATH; la terminal va con el del sistema"
                    );
                    SYSTEM_PATH.join(":")
                }
                None => {
                    tracing::debug!(var = name, "claude_code: la terminal va sin esta variable");
                    return None;
                }
            };
            Some((name.to_owned(), value))
        })
        .collect();
    if !vars
        .iter()
        .any(|(k, _)| k == "WAYLAND_DISPLAY" || k == "DISPLAY")
    {
        tracing::warn!(
            "claude_code: el demonio no tiene WAYLAND_DISPLAY ni DISPLAY; la terminal no podrá abrir su ventana"
        );
    }
    vars
}

/// Una variable de `lookup` (el entorno del demonio), si la tiene y es UTF-8.
fn var_of(lookup: &dyn Fn(&str) -> Result<String, VarError>, name: &str) -> Option<String> {
    match lookup(name) {
        Ok(value) => Some(value),
        Err(VarError::NotPresent) => None,
        Err(e) => {
            tracing::warn!("claude_code: {name} no pasa a la terminal: {e}");
            None
        }
    }
}

/// [`run_in`] con el entorno real del demonio (`std::env::var`).
pub(crate) async fn run<R: CommandRunner>(
    runner: &R,
    a: &Authorized,
    cancel: &CancellationToken,
    dirs: &[PathBuf],
) -> ToolOutput {
    run_in(runner, a, cancel, dirs, &|name| std::env::var(name)).await
}

/// Ejecuta la acción de Claude Code autorizada buscando `systemd-run` y `gnome-terminal` en `dirs`
/// y `claude` en `<home>/.local/bin` y después en `dirs`. La carpeta de las sesiones y el `HOME` de
/// la terminal salen de `a.env().home`; el resto de su entorno, de `lookup`.
pub async fn run_in<R: CommandRunner>(
    runner: &R,
    a: &Authorized,
    cancel: &CancellationToken,
    dirs: &[PathBuf],
    lookup: &(dyn Fn(&str) -> Result<String, VarError> + Sync),
) -> ToolOutput {
    let Action::ClaudeCode(action) = a.action() else {
        tracing::error!(action = ?a.action(), "claude_code: la acción autorizada no es de Claude Code");
        return done(
            Outcome::NotExecuted,
            "no es una acción de Claude Code; no se ejecutó",
        );
    };
    // Como en `system::run_in`: aunque `authorize` ya lo impide, un `Confirm` sin aprobación no
    // lanza nada.
    if matches!(a.risk(), Risk::Confirm(_)) && a.approval().is_none() {
        tracing::error!(risk = ?a.risk(), "claude_code: llegó al ejecutor sin aprobación");
        return done(Outcome::NotExecuted, "no está aprobado; no se ejecutó");
    }
    // `classify` niega un nombre sin resolver: aquí solo llega por un fallo de programa.
    let Some(folder) = folder_of(action).path() else {
        tracing::error!("claude_code: llegó al ejecutor una carpeta sin resolver");
        return done(Outcome::NotExecuted, UNRESOLVED);
    };
    if let ClaudeAction::ListSessions { .. } = action {
        return list(a.env(), folder, cancel).await;
    }
    match launch(runner, a, action, folder, cancel, dirs, lookup).await {
        Ok(out) | Err(out) => out,
    }
}

fn folder_of(action: &ClaudeAction) -> &FolderRef {
    match action {
        ClaudeAction::New { folder }
        | ClaudeAction::Continue { folder }
        | ClaudeAction::Resume { folder, .. }
        | ClaudeAction::ListSessions { folder } => folder,
    }
}

/// Lo que va tras `claude` y el texto de éxito de cada acción que lanza (D5). El código 0 de
/// `gnome-terminal` no confirma que `claude` arrancara: se dice que se abrió la terminal.
fn tail(action: &ClaudeAction) -> Result<(Vec<String>, &'static str), ToolOutput> {
    match action {
        ClaudeAction::New { .. } => Ok((Vec::new(), "terminal abierta con Claude Code")),
        ClaudeAction::Continue { .. } => Ok((
            vec!["--continue".to_owned()],
            "terminal abierta con Claude Code, continuando la última sesión",
        )),
        // `parse` ya lo exige, pero aquí empieza el argv: con `-` delante sería una opción.
        ClaudeAction::Resume { session_id, .. } if !is_session_id(session_id) => {
            Err(done(Outcome::NotExecuted, BAD_ID))
        }
        ClaudeAction::Resume { session_id, .. } => Ok((
            vec!["--resume".to_owned(), session_id.clone()],
            "terminal abierta con Claude Code, retomando la sesión",
        )),
        ClaudeAction::ListSessions { .. } => {
            tracing::error!("claude_code: list_sessions no se lanza");
            Err(done(
                Outcome::NotExecuted,
                "esta acción no va por aquí; no se ejecutó",
            ))
        }
    }
}

/// `new`, `continue` o `resume`: busca los programas, mira la carpeta y sus sesiones y lanza el argv
/// fijo de D5. `Err` lleva el fallo ya listo para el modelo.
async fn launch<R: CommandRunner>(
    runner: &R,
    a: &Authorized,
    action: &ClaudeAction,
    folder: &Path,
    cancel: &CancellationToken,
    dirs: &[PathBuf],
    lookup: &(dyn Fn(&str) -> Result<String, VarError> + Sync),
) -> Result<ToolOutput, ToolOutput> {
    let env = a.env();
    let (tail, opened) = tail(action)?;
    // De `prepare` solo sirve la ruta: su entorno lleva `TERM=dumb`, y aquí manda la lista de D5.
    let (systemd_run, _) = prepare("systemd-run", None, env, dirs)?;
    let (terminal, _) = prepare("gnome-terminal", None, env, dirs)?;
    let claude_dirs: Vec<PathBuf> = std::iter::once(env.home.join(".local/bin"))
        .chain(dirs.iter().cloned())
        .collect();
    let (claude, _) = prepare("claude", Some("Claude Code"), env, &claude_dirs)?;
    let refused = |why: &str| {
        tracing::warn!("claude_code: no se lanzó: {why}");
        done(Outcome::Error, format!("{why}; no se ejecutó"))
    };
    let working = utf8(folder.to_path_buf()).map_err(refused)?;
    let home = utf8(env.home.clone()).map_err(refused)?;
    // Solo vale la aprobación de una carpeta que ya era protegida: la de `External` se dio sobre una
    // carpeta libre, y no cubre una que se volvió protegida después (ronda 2, SEC).
    let approved = a.approval().is_some() && *a.risk() == Risk::Confirm(Reason::ProtectedPath);
    let (checked_env, dir, asked) = (env.clone(), folder.to_path_buf(), action.clone());
    let checks = move || ready(&checked_env, &dir, &asked, approved);
    match tokio::task::spawn_blocking(checks).await {
        Ok(checked) => checked?,
        Err(e) => {
            tracing::error!("claude_code: falló la tarea de comprobación: {e}");
            return Err(done(Outcome::Error, "no se pudo abrir Claude Code"));
        }
    }
    if cancel.is_cancelled() {
        return Err(done(Outcome::Cancelled, NOT_LAUNCHED));
    }
    let argv: Vec<String> = [
        terminal,
        format!("--working-directory={working}"),
        "--".to_owned(),
        claude,
    ]
    .into_iter()
    .chain(tail)
    .collect();
    let vars = launcher_env(&|name| {
        if name == "HOME" {
            Some(home.clone())
        } else {
            var_of(lookup, name)
        }
    });
    let spec = CmdSpec {
        mode: CmdMode::Detached,
        ..spec(systemd_run, &in_scope(argv), vars, env, TIMEOUT)
    };
    let out = runner.run(spec, cancel).await;
    check(&out, "systemd-run", "abrir Claude Code", true)?;
    Ok(ToolOutput {
        content: opened.to_owned(),
        outcome: Outcome::Ok,
        exit_code: out.exit_code,
    })
}

/// Lo que se mira en el disco justo antes de lanzar: que la carpeta autorizada siga siendo una
/// carpeta (D5) y no se haya vuelto protegida (ronda 1, SEC B1) y, para `continue` y `resume`, que
/// haya sesiones o esa sesión (D8).
// shortcut: entre esta comprobación y el `chdir` de la terminal queda una ventana en que la carpeta puede cambiar; cerrarla exigiría pasarle un descriptor, que `gnome-terminal` no admite. Revisarlo si se cambia de terminal.
fn ready(
    env: &PolicyEnv,
    folder: &Path,
    action: &ClaudeAction,
    approved: bool,
) -> Result<(), ToolOutput> {
    match std::fs::metadata(folder) {
        Ok(m) if m.is_dir() => {}
        Ok(_) => return Err(done(Outcome::Error, NOT_A_FOLDER)),
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            return Err(done(Outcome::Error, NOT_A_FOLDER));
        }
        Err(e) => {
            tracing::warn!(path = ?folder, error = %e, "claude_code: no se pudo comprobar la carpeta");
            return Err(done(Outcome::Error, FOLDER_FAILED));
        }
    }
    // Se clasificó al autorizar; un enlace cambiado desde entonces podría llevar a `~/.ssh`.
    match protection(folder, Access::Read, env) {
        Protection::Free => {}
        Protection::Confirm if approved => {}
        p @ (Protection::Confirm | Protection::Never) => {
            tracing::warn!(path = ?folder, protection = ?p, "claude_code: la carpeta cambió desde que se autorizó");
            return Err(done(Outcome::NotExecuted, FOLDER_CHANGED));
        }
    }
    let not_launched = |mut out: ToolOutput| {
        out.content.push_str("; no se ejecutó");
        out
    };
    let home = &env.home;
    match action {
        ClaudeAction::Continue { .. } => {
            let Some(mut dir) = open_sessions(home, folder).map_err(not_launched)? else {
                return Err(done(Outcome::NotExecuted, NO_PREVIOUS));
            };
            let scan = scan(&mut dir).map_err(not_launched)?;
            if !scan.found.is_empty() {
                return Ok(());
            }
            match unsure(&scan) {
                Some(why) => Err(not_launched(done(Outcome::Error, why))),
                None => Err(done(Outcome::NotExecuted, NO_PREVIOUS)),
            }
        }
        ClaudeAction::Resume { session_id, .. } => {
            if has_session(home, folder, session_id).map_err(not_launched)? {
                Ok(())
            } else {
                Err(done(Outcome::NotExecuted, MISSING_SESSION))
            }
        }
        ClaudeAction::New { .. } | ClaudeAction::ListSessions { .. } => Ok(()),
    }
}

/// `list_sessions`, con el disco en `spawn_blocking`.
async fn list(env: &PolicyEnv, folder: &Path, cancel: &CancellationToken) -> ToolOutput {
    let (home, folder) = (env.home.clone(), folder.to_path_buf());
    let job = tokio::task::spawn_blocking(move || list_in(&home, &folder));
    tokio::select! {
        joined = job => joined.unwrap_or_else(|e| {
            tracing::error!("claude_code: falló la tarea de lectura: {e}");
            done(Outcome::Error, SESSIONS_FAILED)
        }),
        // Solo lee: no hay nada hecho que esperar.
        () = cancel.cancelled() => done(Outcome::Cancelled, "[cancelado]"),
    }
}

/// Una línea `<id> · <antigüedad> · <título>` por cada una de las [`MAX_SESSIONS`] sesiones más
/// recientes de `folder` (D7), y un aviso si no se pudo mirar todo.
fn list_in(home: &Path, folder: &Path) -> ToolOutput {
    let (dir, scan) = match open_sessions(home, folder) {
        Ok(Some(mut dir)) => match scan(&mut dir) {
            Ok(scan) => (dir, scan),
            Err(out) => return out,
        },
        Ok(None) => return done(Outcome::Ok, NO_SESSIONS),
        Err(out) => return out,
    };
    if scan.found.is_empty() {
        return match unsure(&scan) {
            Some(why) => done(Outcome::Error, why),
            None => done(Outcome::Ok, NO_SESSIONS),
        };
    }
    let fd = match dir.fd() {
        Ok(fd) => fd,
        Err(e) => {
            tracing::warn!(error = %e, "claude_code: no se pudo usar la carpeta de sesiones");
            return done(Outcome::Error, SESSIONS_FAILED);
        }
    };
    let now = SystemTime::now();
    let mut lines: Vec<String> = scan
        .found
        .iter()
        .take(MAX_SESSIONS)
        .map(|s| {
            let title = match head(fd, &s.id) {
                Some(bytes) => first_user_message(&bytes)
                    .map(|text| clean_title(&text))
                    .filter(|t| !t.is_empty())
                    .unwrap_or_else(|| NO_TITLE.to_owned()),
                None => UNREADABLE_TITLE.to_owned(),
            };
            format!("{} · {} · {title}", s.id, age(elapsed(now, s.modified.0)))
        })
        .collect();
    match scan.failed {
        0 => {}
        1 => lines.push("(1 sesión no se pudo mirar; puede faltar)".to_owned()),
        n => lines.push(format!(
            "({n} sesiones no se pudieron mirar; puede faltar alguna)"
        )),
    }
    if scan.capped {
        lines.push(CAPPED_LINE.to_owned());
    }
    done(Outcome::Ok, lines.join("\n"))
}

/// Por qué no se puede decir «no hay sesiones» sin haber visto ninguna: lecturas fallidas o el tope.
fn unsure(scan: &Scan) -> Option<&'static str> {
    if scan.failed > 0 {
        Some(SESSIONS_FAILED)
    } else if scan.capped {
        Some(CAPPED_NONE)
    } else {
        None
    }
}

/// Una sesión encontrada: su id y su `mtime` (segundos y nanosegundos Unix).
struct Found {
    id: String,
    modified: (i64, u32),
}

/// Lo que se vio en una carpeta de sesiones.
struct Scan {
    /// De la más reciente a la más antigua.
    found: Vec<Found>,
    /// Quedaron entradas sin mirar por el tope.
    capped: bool,
    /// Sesiones que no se pudieron mirar.
    failed: usize,
}

/// La carpeta de sesiones de `folder`, o `None` si no existe: entonces no hay sesiones, y nunca se
/// lista todo `projects/` (D3). Un enlace o un archivo en su lugar es un error: no se lee su destino.
fn open_sessions(home: &Path, folder: &Path) -> Result<Option<Dir>, ToolOutput> {
    let path = home.join(".claude/projects").join(encode_folder(folder));
    let opened = openat(CWD, &path, SUBDIR, Mode::empty()).and_then(Dir::new);
    match opened {
        Ok(dir) => Ok(Some(dir)),
        Err(Errno::NOENT) => Ok(None),
        Err(e @ (Errno::NOTDIR | Errno::LOOP)) => {
            tracing::warn!(path = ?path, error = %e, "claude_code: la carpeta de sesiones no es una carpeta");
            Err(done(Outcome::Error, SESSIONS_NOT_DIR))
        }
        Err(e) => {
            tracing::warn!(path = ?path, error = %e, "claude_code: no se pudo abrir la carpeta de sesiones");
            Err(done(Outcome::Error, SESSIONS_FAILED))
        }
    }
}

/// Los `<uuid>.jsonl` regulares de `dir`, mirando [`MAX_ENTRIES`] entradas como mucho.
fn scan(dir: &mut Dir) -> Result<Scan, ToolOutput> {
    let failed = |e: Errno| {
        tracing::warn!(error = %e, "claude_code: no se pudo leer la carpeta de sesiones");
        done(Outcome::Error, SESSIONS_FAILED)
    };
    let mut scan = Scan {
        found: Vec::new(),
        capped: false,
        failed: 0,
    };
    let mut seen = 0;
    while let Some(entry) = dir.read() {
        let entry = entry.map_err(failed)?;
        let name = entry.file_name();
        if matches!(name.to_bytes(), b"." | b"..") {
            continue;
        }
        if seen == MAX_ENTRIES {
            scan.capped = true;
            break;
        }
        seen += 1;
        let Some(id) = session_of(name.to_bytes()) else {
            continue;
        };
        let flags = StatxFlags::TYPE | StatxFlags::MTIME;
        let st = match dir
            .fd()
            .and_then(|fd| statx(fd, name, AtFlags::SYMLINK_NOFOLLOW, flags))
        {
            Ok(st) => st,
            // Se borró mientras se leía la carpeta.
            Err(Errno::NOENT) => continue,
            Err(e) => {
                tracing::warn!(session = %id, error = %e, "claude_code: no se pudo mirar una sesión");
                scan.failed += 1;
                continue;
            }
        };
        if FileType::from_raw_mode(st.stx_mode.into()) == FileType::RegularFile {
            let modified = (st.stx_mtime.tv_sec, st.stx_mtime.tv_nsec);
            scan.found.push(Found { id, modified });
        }
    }
    // Con el mismo `mtime`, por id: el orden no depende del de `readdir`.
    scan.found
        .sort_by(|a, b| b.modified.cmp(&a.modified).then_with(|| a.id.cmp(&b.id)));
    Ok(scan)
}

/// El id de un nombre `<uuid>.jsonl`.
fn session_of(name: &[u8]) -> Option<String> {
    // Un nombre que no es UTF-8 no es `<uuid>.jsonl`.
    let name = std::str::from_utf8(name).ok()?;
    name.strip_suffix(".jsonl")
        .filter(|id| is_session_id(id))
        .map(str::to_owned)
}

/// ¿Es `<id>.jsonl` un archivo regular de la carpeta de sesiones de `folder`? Sin seguir enlaces (D8).
fn has_session(home: &Path, folder: &Path, id: &str) -> Result<bool, ToolOutput> {
    let Some(dir) = open_sessions(home, folder)? else {
        return Ok(false);
    };
    let st = dir.fd().and_then(|fd| {
        statx(
            fd,
            format!("{id}.jsonl"),
            AtFlags::SYMLINK_NOFOLLOW,
            StatxFlags::TYPE,
        )
    });
    match st {
        Ok(st) => Ok(FileType::from_raw_mode(st.stx_mode.into()) == FileType::RegularFile),
        Err(Errno::NOENT) => Ok(false),
        Err(e) => {
            tracing::warn!(session = %id, error = %e, "claude_code: no se pudo mirar la sesión");
            Err(done(Outcome::Error, SESSIONS_FAILED))
        }
    }
}

/// Los primeros [`MAX_READ`] bytes de `<id>.jsonl` de `dir`, o `None` si no se pudo abrir o leer, o
/// ya no es un archivo regular (un enlace, una FIFO o una carpeta puestos en su lugar).
fn head(dir: BorrowedFd<'_>, id: &str) -> Option<Vec<u8>> {
    let opened = openat(dir, format!("{id}.jsonl"), SESSION_FILE, Mode::empty())
        .and_then(|fd| fstat(&fd).map(|st| (fd, st)));
    let fd = match opened {
        Ok((fd, st)) if FileType::from_raw_mode(st.st_mode) == FileType::RegularFile => fd,
        Ok(_) => {
            tracing::warn!(session = %id, "claude_code: la sesión ya no es un archivo regular");
            return None;
        }
        Err(e) => {
            tracing::warn!(session = %id, error = %e, "claude_code: no se pudo abrir la sesión");
            return None;
        }
    };
    let mut buf = Vec::with_capacity(MAX_READ);
    match File::from(fd).take(MAX_READ as u64).read_to_end(&mut buf) {
        Ok(_) => Some(buf),
        Err(e) => {
            tracing::warn!(session = %id, error = %e, "claude_code: no se pudo leer la sesión");
            None
        }
    }
}

/// Tiempo desde `mtime` (segundos Unix). Un `mtime` futuro da cero, «hace un momento»; uno anterior a
/// 1970, o un reloj anterior a 1970, se cuentan desde 1970.
fn elapsed(now: SystemTime, mtime: i64) -> Duration {
    let now = now.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    Duration::from_secs(u64::try_from(mtime).map_or(now, |m| now.saturating_sub(m)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIMPLE: &[u8] = include_bytes!("../../tests/fixtures/claude/simple_text.jsonl");
    const BLOCKS: &[u8] = include_bytes!("../../tests/fixtures/claude/content_blocks.jsonl");
    const WRAPPERS: &[u8] = include_bytes!("../../tests/fixtures/claude/meta_and_wrappers.jsonl");
    const TOOL_RESULT: &[u8] =
        include_bytes!("../../tests/fixtures/claude/tool_result_first.jsonl");
    const MALFORMED: &[u8] = include_bytes!("../../tests/fixtures/claude/malformed_line.jsonl");
    const NO_NEWLINE: &[u8] =
        include_bytes!("../../tests/fixtures/claude/no_trailing_newline.jsonl");
    const TRUNCATED: &[u8] = include_bytes!("../../tests/fixtures/claude/truncated_tail.jsonl");
    const NO_USER: &[u8] = include_bytes!("../../tests/fixtures/claude/no_user.jsonl");
    const SECRETS: &[u8] =
        include_bytes!("../../tests/fixtures/claude/hidden_token_and_control.jsonl");

    // ---- codificación de la carpeta (D3) ----

    #[test]
    fn la_carpeta_del_proyecto_se_codifica_como_la_que_hay_en_el_equipo() {
        // Observada con `ls ~/.claude/projects` (R-13): `/` y el espacio pasan a `-`.
        assert_eq!(
            encode_folder(Path::new("/home/<usuario>/Documentos/Proyecto Dayana")),
            "-home-andresdvst-Documentos-Proyecto-Dayana"
        );
    }

    #[test]
    fn todo_lo_que_no_es_ascii_alfanumerico_pasa_a_guion() {
        // Hipótesis de D3 para lo que `ls` no confirmó; la G3 la comprueba con carpetas reales.
        for (folder, expected) in [
            ("/home/a/.config/x", "-home-a--config-x"),
            ("/home/a/my_proj", "-home-a-my-proj"),
            ("/home/a/a-b", "-home-a-a-b"),
            ("/home/a/v1.2", "-home-a-v1-2"),
            ("/home/a/Descripción", "-home-a-Descripci-n"),
            ("/home/a/~x", "-home-a--x"),
            ("/home/a/ab12", "-home-a-ab12"),
            // Un `-` por unidad UTF-16: fuera del plano básico, un carácter son dos.
            ("/home/a/🦜", "-home-a---"),
            ("/home/a/x🦜y", "-home-a-x--y"),
            ("/", "-"),
        ] {
            assert_eq!(encode_folder(Path::new(folder)), expected, "{folder}");
        }
    }

    #[test]
    fn la_codificacion_pierde_informacion_y_lo_dice_el_propio_test() {
        // shortcut conocido de D3: `a.b` y `a-b` dan lo mismo.
        assert_eq!(
            encode_folder(Path::new("/h/a.b")),
            encode_folder(Path::new("/h/a-b"))
        );
    }

    // ---- forma de UUID (D8) ----

    #[test]
    fn solo_un_uuid_hexadecimal_es_un_id_de_sesion() {
        for ok in [
            "0b9e5a52-7c1d-4f4e-9a3b-1c2d3e4f5a6b",
            "00000000-0000-0000-0000-000000000000",
            "0B9E5A52-7C1D-4F4E-9A3B-1C2D3E4F5A6B",
        ] {
            assert!(is_session_id(ok), "{ok}");
        }
        for bad in [
            "",
            "abc",
            "-b9e5a52-7c1d-4f4e-9a3b-1c2d3e4f5a6b",
            "--help",
            "0b9e5a527c1d4f4e9a3b1c2d3e4f5a6b",
            "0b9e5a52-7c1d-4f4e-9a3b-1c2d3e4f5a6",
            "0b9e5a52-7c1d-4f4e-9a3b-1c2d3e4f5a6bb",
            "0b9e5a52-7c1d-4f4e-9a3b-1c2d3e4f5a6g",
            "0b9e5a52-7c1d-4f4e-9a3b-1c2d3e4f5a6b\n",
            " 0b9e5a52-7c1d-4f4e-9a3b-1c2d3e4f5a6b",
            "../9e5a52-7c1d-4f4e-9a3b-1c2d3e4f5a6b",
            "0b9e5a52-7c1d-4f4e-9a3b-1c2d3e4f5a6٠",
        ] {
            assert!(!is_session_id(bad), "{bad:?}");
        }
    }

    // ---- primer mensaje (D7, D9) ----

    #[test]
    fn el_primer_mensaje_es_el_primero_del_usuario() {
        assert_eq!(
            first_user_message(SIMPLE).as_deref(),
            Some("Arregla el fallo del login en la API")
        );
    }

    #[test]
    fn un_content_en_bloques_de_texto_tambien_vale() {
        let first = first_user_message(BLOCKS).expect("hay mensaje");
        // Cómo se unen los bloques no importa: queda en una línea tras sanear.
        assert_eq!(clean_title(&first), "Revisa el README y la licencia");
    }

    #[test]
    fn se_saltan_los_meta_y_los_envoltorios_que_empiezan_por_menor_que() {
        assert_eq!(
            first_user_message(WRAPPERS).as_deref(),
            Some("Esta es la pregunta real")
        );
    }

    #[test]
    fn se_saltan_los_mensajes_con_tool_result() {
        assert_eq!(
            first_user_message(TOOL_RESULT).as_deref(),
            Some("Después del resultado")
        );
    }

    #[test]
    fn las_lineas_mal_formadas_se_ignoran() {
        assert_eq!(
            first_user_message(MALFORMED).as_deref(),
            Some("Tras las líneas rotas")
        );
    }

    #[test]
    fn la_ultima_linea_completa_cuenta_aunque_no_acabe_en_salto() {
        assert_eq!(
            first_user_message(NO_NEWLINE).as_deref(),
            Some("Sin salto final")
        );
    }

    #[test]
    fn la_ultima_linea_cortada_se_ignora() {
        assert_eq!(first_user_message(TRUNCATED), None);
    }

    #[test]
    fn sin_mensaje_de_usuario_valido_no_hay_primer_mensaje() {
        assert_eq!(first_user_message(NO_USER), None);
        assert_eq!(first_user_message(b""), None);
        assert_eq!(first_user_message(b"\n\n"), None);
        // Bytes que no son UTF-8: no hay pánico ni mensaje.
        assert_eq!(first_user_message(&[0xff, 0xfe, b'\n', 0x80]), None);
    }

    #[test]
    fn el_primer_mensaje_conserva_el_texto_sin_sanear() {
        // El saneado es de `clean_title`: aquí el secreto y el control siguen en el texto.
        let raw = first_user_message(SECRETS).expect("hay mensaje");
        assert!(raw.contains("token=abc123"), "{raw:?}");
    }

    // ---- saneado del título (D6) ----

    #[test]
    fn el_titulo_no_lleva_secretos_control_bidi_ni_saltos_de_linea() {
        let raw = first_user_message(SECRETS).expect("hay mensaje");
        let title = clean_title(&raw);
        assert!(title.contains("token=***"), "{title:?}");
        assert!(!title.contains("abc123"), "{title:?}");
        assert!(!title.contains('\n'), "{title:?}");
        assert!(!title.contains('\u{1b}'), "{title:?}");
        assert!(
            !title.contains('\u{202E}') && !title.contains('\u{202C}'),
            "{title:?}"
        );
        assert!(!title.chars().any(char::is_control), "{title:?}");
        // Los saltos de línea pasan a espacios: las dos líneas siguen separadas.
        assert!(title.contains("entrar segunda"), "{title:?}");
    }

    #[test]
    fn el_titulo_tiene_120_caracteres_como_mucho() {
        assert_eq!(clean_title(&"a".repeat(120)), "a".repeat(120));
        assert_eq!(clean_title(&"a".repeat(121)).chars().count(), 120);
        // Cuenta caracteres, no bytes, y no parte un carácter.
        assert_eq!(clean_title(&"ñ".repeat(200)).chars().count(), 120);
        assert_eq!(clean_title("hola"), "hola");
    }

    #[test]
    fn un_secreto_no_sobrevive_al_recorte() {
        // El valor empieza antes del corte y acaba después: se oculta antes de cortar.
        let text = format!("{} token=SECRETO-LARGO-{}", "a".repeat(100), "z".repeat(50));
        let title = clean_title(&text);
        assert!(!title.contains("SECRETO"), "{title:?}");
    }

    // Ronda 1 (SEC M3): lo que no se ve tampoco llega en el título.
    #[test]
    fn el_titulo_no_lleva_etiquetas_ni_caracteres_de_ancho_cero() {
        let title = clean_title("ho\u{E0041}\u{E0042}la\u{200B} mun\u{2060}do\u{FEFF}");
        assert_eq!(title, "hola mundo");
        assert!(
            !title.chars().any(dayana_common::is_unsafe_char),
            "{title:?}"
        );
    }

    // ---- antigüedad (D7) ----

    #[test]
    fn la_antiguedad_se_dice_en_minutos_horas_y_dias() {
        let s = Duration::from_secs;
        for (elapsed, expected) in [
            (s(0), "hace un momento"),
            (s(59), "hace un momento"),
            (s(60), "hace 1 min"),
            (s(5 * 60), "hace 5 min"),
            (s(59 * 60 + 59), "hace 59 min"),
            (s(3600), "hace 1 h"),
            (s(3 * 3600 + 1800), "hace 3 h"),
            (s(23 * 3600 + 3599), "hace 23 h"),
            (s(86_400), "hace 1 día"),
            (s(2 * 86_400), "hace 2 días"),
            (s(2 * 86_400 + 86_399), "hace 2 días"),
            (s(30 * 86_400), "hace 30 días"),
        ] {
            assert_eq!(age(elapsed), expected, "{elapsed:?}");
        }
    }

    // ---- tope de la búsqueda de un nombre (D1) ----

    #[test]
    fn el_tope_de_entradas_para_la_busqueda_y_el_error_lo_dice() {
        let home = tempfile::TempDir::new().expect("tempdir");
        for rel in ["uno", "dos", "tres/objetivo"] {
            std::fs::create_dir_all(home.path().join(rel)).expect("crear carpetas");
        }
        let env = PolicyEnv {
            home: home.path().to_path_buf(),
            uid: 1000,
            daemon_pid: 1,
            tainted: false,
        };
        let named = |name: &str| {
            Action::ClaudeCode(ClaudeAction::New {
                folder: FolderRef::Name(name.to_owned()),
            })
        };
        let refused = |r: Result<Action, PrepareError>| match r {
            Err(PrepareError::Refused(text)) => text,
            other => panic!("debía ser un rechazo y fue {other:?}"),
        };
        // Las 3 entradas de `~` agotan el tope antes de bajar a `tres`.
        let text = refused(resolve_with(named("objetivo"), &env, 3, WALK_TIME));
        assert!(text.contains("ninguna"), "{text}");
        assert!(text.contains("objetivo"), "{text}");
        assert!(text.contains("tras mirar 3 entradas"), "{text}");
        // Con una entrada más ya se encuentra.
        assert_eq!(
            resolve_with(named("objetivo"), &env, 4, WALK_TIME),
            Ok(Action::ClaudeCode(ClaudeAction::New {
                folder: FolderRef::Path(home.path().join("tres/objetivo")),
            }))
        );
        // Sin agotar el tope, el error no lo menciona.
        let text = refused(resolve_with(named("otra"), &env, 10, WALK_TIME));
        assert!(text.contains("ninguna"), "{text}");
        assert!(!text.contains("entradas"), "{text}");
    }

    fn walk_env(home: &Path) -> PolicyEnv {
        PolicyEnv {
            home: home.to_path_buf(),
            uid: 1000,
            daemon_pid: 1,
            tainted: false,
        }
    }

    fn walk_tree(paths: &[&str]) -> tempfile::TempDir {
        let home = tempfile::TempDir::new().expect("tempdir");
        for rel in paths {
            std::fs::create_dir_all(home.path().join(rel)).expect("crear carpetas");
        }
        home
    }

    fn new_named(name: &str) -> Action {
        Action::ClaudeCode(ClaudeAction::New {
            folder: FolderRef::Name(name.to_owned()),
        })
    }

    fn refused_text(r: Result<Action, PrepareError>) -> String {
        match r {
            Err(PrepareError::Refused(text)) => text,
            other => panic!("debía ser un rechazo y fue {other:?}"),
        }
    }

    // Ronda 1, ALTO (SF A1, SEC M1, R M1): un acierto con la búsqueda cortada no vale como único.
    #[test]
    fn un_unico_acierto_con_el_tope_agotado_se_rechaza_con_el_candidato() {
        // `~` tiene 2 entradas y `a`, 2 más: con tope 3, `proj` se ve y `a/y` ya no.
        let home = walk_tree(&["proj", "a/x", "a/y"]);
        let env = walk_env(home.path());
        let text = refused_text(resolve_with(new_named("proj"), &env, 3, WALK_TIME));
        let candidate = home.path().join("proj").to_string_lossy().into_owned();
        assert!(text.contains(&candidate), "{text}");
        assert!(text.contains("incompleta"), "{text}");
        assert!(text.contains("tras mirar 3 entradas"), "{text}");
        assert!(text.contains("di la ruta completa"), "{text}");
        // Con la búsqueda entera, el mismo acierto sí es la carpeta.
        assert_eq!(
            resolve_with(new_named("proj"), &env, 10, WALK_TIME),
            Ok(Action::ClaudeCode(ClaudeAction::New {
                folder: FolderRef::Path(home.path().join("proj")),
            }))
        );
    }

    // PT M1: a lo ancho, el tope no esconde una carpeta poco profunda. 30 carpetas con una hija
    // `deep` de 30 carpetas cada una, y `h7/Proyecto` en el nivel 2: los niveles 1 y 2 son 61
    // entradas. En profundidad, la primera `deep` ya agotaría el tope: solo llegaría a `h7` si
    // `readdir` la diera la primera de las 30.
    #[test]
    fn la_busqueda_va_por_niveles_y_el_tope_no_esconde_una_carpeta_poco_profunda() {
        let mut paths: Vec<String> = (0..30)
            .flat_map(|h| (0..30).map(move |d| format!("h{h}/deep/d{d}")))
            .collect();
        paths.push("h7/Proyecto".to_owned());
        let refs: Vec<&str> = paths.iter().map(String::as_str).collect();
        let home = walk_tree(&refs);
        let env = walk_env(home.path());
        let text = refused_text(resolve_with(new_named("Proyecto"), &env, 61, WALK_TIME));
        let candidate = home
            .path()
            .join("h7/Proyecto")
            .to_string_lossy()
            .into_owned();
        assert!(text.contains(&candidate), "{text}");
        assert!(text.contains("tras mirar 61 entradas"), "{text}");
    }

    // Ronda 1 (SEC M2, SF M5, R B5): el plazo para la búsqueda como el tope, con su propio texto.
    #[test]
    fn el_plazo_vencido_para_la_busqueda_y_el_error_lo_dice() {
        let home = walk_tree(&["proj"]);
        let env = walk_env(home.path());
        let text = refused_text(resolve_with(
            new_named("proj"),
            &env,
            MAX_WALK,
            Duration::ZERO,
        ));
        assert!(text.contains("ninguna"), "{text}");
        assert!(text.contains("plazo de 0 s"), "{text}");
        assert!(!text.contains("entradas"), "{text}");
    }

    // Ronda 1 (SF M4): un tipo que no se pudo mirar no pasa por «no es una carpeta».
    #[test]
    fn is_dir_mira_la_entrada_solo_sin_el_tipo_y_deja_pasar_su_error() {
        let never = || -> rustix::io::Result<FileType> { panic!("no debía mirarse") };
        assert_eq!(is_dir(FileType::Directory, never), Ok(true));
        for kind in [FileType::Symlink, FileType::RegularFile, FileType::Fifo] {
            assert_eq!(is_dir(kind, never), Ok(false), "{kind:?}");
        }
        assert_eq!(
            is_dir(FileType::Unknown, || Ok(FileType::Directory)),
            Ok(true)
        );
        assert_eq!(
            is_dir(FileType::Unknown, || Ok(FileType::Symlink)),
            Ok(false)
        );
        assert_eq!(
            is_dir(FileType::Unknown, || Err(Errno::ACCESS)),
            Err(Errno::ACCESS)
        );
    }

    // PT: `head` solo lee archivos regulares, sin seguir enlaces ni esperar a una FIFO.
    #[test]
    fn head_solo_lee_un_archivo_regular() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let file = |n: u32| {
            dir.path()
                .join(format!("0000000{n}-0000-4000-8000-00000000000{n}.jsonl"))
        };
        let id = |n: u32| format!("0000000{n}-0000-4000-8000-00000000000{n}");
        std::fs::write(file(1), "hola").expect("archivo");
        rustix::fs::mknodat(CWD, file(2), FileType::Fifo, Mode::from_raw_mode(0o600), 0)
            .expect("fifo");
        std::os::unix::fs::symlink(file(1), file(3)).expect("enlace");
        std::fs::create_dir(file(4)).expect("carpeta");
        let fd = openat(CWD, dir.path(), SUBDIR, Mode::empty()).expect("abrir la carpeta");
        assert_eq!(head(fd.as_fd(), &id(1)), Some(b"hola".to_vec()));
        for n in [2, 3, 4, 5] {
            assert_eq!(head(fd.as_fd(), &id(n)), None, "{n}");
        }
    }

    // ---- entorno de la terminal (D5) ----

    #[test]
    fn el_entorno_es_una_lista_cerrada_y_en_orden() {
        let asked = std::cell::RefCell::new(Vec::<String>::new());
        let lookup = |name: &str| {
            asked.borrow_mut().push(name.to_owned());
            // Todo existe, también lo peligroso: no debe pasar.
            Some(format!("valor-de-{name}"))
        };
        let vars = launcher_env(&lookup);
        let names: Vec<&str> = vars.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(
            names,
            [
                "HOME",
                "PATH",
                "LANG",
                "XDG_RUNTIME_DIR",
                "WAYLAND_DISPLAY",
                "DISPLAY",
                "DBUS_SESSION_BUS_ADDRESS"
            ]
        );
        assert!(vars.iter().all(|(k, v)| *v == format!("valor-de-{k}")));
        // Ni siquiera pregunta por lo que no pasa.
        let asked = asked.into_inner();
        assert!(
            asked.iter().all(|n| names.contains(&n.as_str())),
            "{asked:?}"
        );
    }

    /// Lo que `f` deja en el registro, con un suscriptor solo para este hilo.
    fn logged(f: impl FnOnce()) -> String {
        #[derive(Clone, Default)]
        struct Buf(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
        impl io::Write for Buf {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                self.0.lock().expect("registro").extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let buf = Buf::default();
        let writer = buf.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .finish();
        tracing::subscriber::with_default(subscriber, f);
        let bytes = buf.0.lock().expect("registro").clone();
        String::from_utf8_lossy(&bytes).into_owned()
    }

    // Ronda 2 (SF B3): sin pantalla, la terminal no abre: queda en el registro.
    #[test]
    fn sin_wayland_display_ni_display_se_avisa_en_el_registro() {
        let warning = "ni DISPLAY";
        let none = logged(|| {
            launcher_env(&|name| (name == "HOME").then(|| "/h".to_owned()));
        });
        assert!(none.contains(warning), "{none}");
        for screen in ["WAYLAND_DISPLAY", "DISPLAY"] {
            let one = logged(|| {
                launcher_env(&|name| (name == screen).then(|| ":0".to_owned()));
            });
            assert!(!one.contains(warning), "{screen}: {one}");
        }
    }

    #[test]
    fn sin_path_va_el_del_sistema_y_lo_demas_que_falte_se_omite() {
        let vars = launcher_env(&|name| (name == "HOME").then(|| "/home/prueba".to_owned()));
        let path = crate::policy::blacklist::SYSTEM_PATH.join(":");
        assert_eq!(
            vars,
            [
                ("HOME".to_owned(), "/home/prueba".to_owned()),
                ("PATH".to_owned(), path)
            ]
        );
    }
}
