//! Herramientas que el agente ofrece al modelo.

use crate::exec::ToolOutput;
use crate::policy::risk::PolicyEnv;
use dayana_common::config::{App, AppsOff};
use dayana_common::db::Outcome;
use dayana_common::is_control_or_bidi;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

pub mod claude_code;
pub mod command;
pub mod desktop;
pub mod drive;
pub mod fs;
pub mod mail;
pub mod media;
pub mod net;
pub mod notes;
pub mod process;
pub mod system;

/// Por qué [`blocking`] no trae lo que devolvió el trabajo.
#[derive(Debug)]
pub(crate) enum Halted {
    /// Se canceló antes de que acabara (o de que empezara) y no acabó dentro de la espera.
    Cancelled,
    /// La tarea se rompió (un pánico): quien llama lo registra con su contexto.
    Failed(tokio::task::JoinError),
}

/// Lo que se responde cuando «para» llega a media herramienta.
pub(crate) const CANCELLED: &str = "[cancelado]";

/// Respuesta de una herramienta que no devuelve código de salida.
pub(crate) fn done(outcome: Outcome, content: impl Into<String>) -> ToolOutput {
    ToolOutput {
        content: content.into(),
        outcome,
        exit_code: None,
    }
}

/// Corre `job` en `spawn_blocking`, fuera del hilo de tokio. Un montaje de red o FUSE puede colgar
/// la llamada al sistema, y «para» tiene que responder: al cancelar se deja de esperar, salvo
/// `grace`, lo que se le sigue esperando a un trabajo que pudo cambiar ya algo para saber qué hizo.
/// Con el token ya cancelado no se lanza.
pub(crate) async fn blocking<T: Send + 'static>(
    job: impl FnOnce() -> T + Send + 'static,
    cancel: &CancellationToken,
    grace: Duration,
) -> Result<T, Halted> {
    if cancel.is_cancelled() {
        return Err(Halted::Cancelled);
    }
    let mut job = tokio::task::spawn_blocking(job);
    // shortcut: al cancelar, el hilo bloqueado sigue hasta que el disco responda y, pasada la espera, su resultado se descarta (lo que haga después queda hecho); un hilo propio con tope si llegan a acumularse
    let joined = tokio::select! {
        // Primero la cancelación: un «para» que llega a la vez que el resultado gana.
        biased;
        () = cancel.cancelled() => {
            if grace.is_zero() {
                return Err(Halted::Cancelled);
            }
            match tokio::time::timeout(grace, job).await {
                Ok(joined) => joined,
                Err(_) => return Err(Halted::Cancelled),
            }
        }
        joined = &mut job => joined,
    };
    joined.map_err(Halted::Failed)
}

/// Acción ya analizada: una variante por cada valor de `action` de `specs()`, con parámetros
/// tipados y rutas absolutas. El riesgo se calcula sobre esto, nunca sobre el nombre de la herramienta.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Command(CommandLine),
    Fs(FsAction),
    Desktop(DesktopAction),
    System(SystemAction),
    ClaudeCode(ClaudeAction),
    Notes(NoteAction),
    Calendar(CalendarAction),
    Gmail(GmailAction),
    Drive(DriveAction),
}

impl Action {
    /// El nombre de la variante, sin su contenido: es lo que va al registro en las ramas que no
    /// deberían ocurrir. Un `write` lleva el texto; el portapapeles, lo copiado; un comando, quizá un
    /// secreto (G2 de F2: TD B1, SEC B1).
    pub fn kind(&self) -> &'static str {
        match self {
            Action::Command(_) => "Command",
            Action::Fs(_) => "Fs",
            Action::Desktop(_) => "Desktop",
            Action::System(_) => "System",
            Action::ClaudeCode(_) => "ClaudeCode",
            Action::Notes(_) => "Notes",
            Action::Calendar(_) => "Calendar",
            Action::Gmail(_) => "Gmail",
            Action::Drive(_) => "Drive",
        }
    }

    /// La app de Ajustes → Apps a la que pertenece la acción; `None` = núcleo, sin interruptor (ADR-43).
    pub fn app(&self) -> Option<App> {
        app_of(self)
    }

    /// Analiza los argumentos que manda el modelo (`tool` y `args`), sin tocar el disco.
    ///
    /// Exige los parámetros obligatorios con tipos estrictos, no rellena ningún valor por defecto y
    /// expande `~` y `~/` contra `env.home`. Una ruta relativa es un error. `about_user` es opcional
    /// y vale `false` si falta. Una clave con valor que la acción no lee es un error (ADR-38), salvo
    /// en `run_command`, al que los modelos le mandan `action`.
    pub fn parse(tool: &str, args: &Value, env: &PolicyEnv) -> Result<Action, ToolError> {
        let Some(map) = args.as_object() else {
            return Err(ToolError("los argumentos deben ser un objeto JSON".into()));
        };
        let base = Args {
            map,
            tool,
            ctx: tool.to_string(),
            home: &env.home,
            read: RefCell::default(),
        };
        if tool == "run_command" {
            return Ok(Action::Command(CommandLine {
                command: base.ident("command")?,
                why: base.ident("why")?,
            }));
        }
        let parse_action: fn(&Args, &str) -> Result<Action, ToolError> = match tool {
            "fs" => |a, s| fs_action(a, s).map(Action::Fs),
            "desktop" => |a, s| desktop_action(a, s).map(Action::Desktop),
            "system" => |a, s| system_action(a, s).map(Action::System),
            "claude_code" => |a, s| claude_action(a, s).map(Action::ClaudeCode),
            "notes" => |a, s| note_action(a, s).map(Action::Notes),
            "calendar" => |a, s| calendar_action(a, s).map(Action::Calendar),
            "gmail" => |a, s| mail::gmail_action(a, s).map(Action::Gmail),
            "drive" => |a, s| drive::drive_action(a, s).map(Action::Drive),
            _ => return Err(ToolError("herramienta desconocida".into())),
        };
        let action = base.text("action")?;
        let a = Args {
            ctx: format!("{tool}.{action}"),
            ..base
        };
        let parsed = parse_action(&a, &action)?;
        a.reject_unread()?;
        Ok(parsed)
    }
}

/// Caracteres de una clave sobrante que se repiten en el error.
const SHOWN_KEY_MAX: usize = 40;

/// Argumentos de una llamada; `ctx` («fs.read») va en cada texto de error.
struct Args<'a> {
    map: &'a serde_json::Map<String, Value>,
    tool: &'a str,
    ctx: String,
    home: &'a Path,
    /// Las claves que consultó el analizador, en orden: lo que no está aquí sobra (ADR-38).
    read: RefCell<Vec<String>>,
}

impl Args<'_> {
    /// Apunta `key` como leída y la busca en el mapa.
    fn lookup(&self, key: &str) -> Option<&Value> {
        let mut read = self.read.borrow_mut();
        if !read.iter().any(|k| k == key) {
            read.push(key.to_owned());
        }
        self.map.get(key)
    }

    /// Una clave que la acción no leyó y trae valor es un error: el modelo cree que la usó (error 17).
    /// `null`, `""` y `false` cuentan como ausentes, porque hay modelos que rellenan todo el esquema.
    fn reject_unread(&self) -> Result<(), ToolError> {
        let read = self.read.borrow();
        let extra = self.map.iter().find(|(k, v)| {
            !read.contains(k)
                && !matches!(v, Value::Null | Value::Bool(false))
                && v.as_str() != Some("")
        });
        let Some((key, _)) = extra else {
            return Ok(());
        };
        // La clave la eligió el modelo: sin control ni bidi, y corta, porque vuelve a él y al registro.
        let mut shown: String = key
            .chars()
            .take(SHOWN_KEY_MAX)
            .map(|c| if is_control_or_bidi(c) { '\u{FFFD}' } else { c })
            .collect();
        if key.chars().nth(SHOWN_KEY_MAX).is_some() {
            shown.push('…');
        }
        let mut msg = format!(
            "`{shown}` no vale para {}; no se ejecutó. Valen: {}",
            self.ctx,
            read.join(", ")
        );
        // Las órdenes de música; `media_status` no lo es.
        if self
            .ctx
            .strip_prefix("desktop.media_")
            .is_some_and(|a| a != "status")
        {
            msg.push_str(
                ". media_* solo controla lo que ya está en el reproductor; \
                 para poner algo concreto usa desktop youtube con query",
            );
        }
        Err(ToolError(msg))
    }

    /// `null` cuenta como ausente: el modelo lo manda para «sin valor».
    fn get(&self, key: &str) -> Result<&Value, ToolError> {
        match self.lookup(key) {
            None | Some(Value::Null) => Err(ToolError(format!("falta `{key}` para {}", self.ctx))),
            Some(v) => Ok(v),
        }
    }

    fn wrong(&self, key: &str, what: &str) -> ToolError {
        ToolError(format!("`{key}` debe ser {what} para {}", self.ctx))
    }

    fn unknown(&self) -> ToolError {
        ToolError(format!("`action` desconocida para {}", self.tool))
    }

    fn text(&self, key: &str) -> Result<String, ToolError> {
        self.get(key)?
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| self.wrong(key, "un texto"))
    }

    /// Un texto que nombra algo (un comando, una app, una url): vacío o solo con espacios es un error.
    fn ident(&self, key: &str) -> Result<String, ToolError> {
        let t = self.text(key)?;
        if t.trim().is_empty() {
            Err(self.wrong(key, "un texto no vacío"))
        } else {
            Ok(t)
        }
    }

    /// Entero sin signo que quepa en `T`; `"5"`, `1.5` o `-1` no se convierten.
    fn int<T: TryFrom<u64>>(&self, key: &str) -> Result<T, ToolError> {
        let wrong = || self.wrong(key, "un entero no negativo y en rango");
        let n = self.get(key)?.as_u64().ok_or_else(wrong)?;
        T::try_from(n).map_err(|_| wrong())
    }

    /// Ruta absoluta; `~` y `~/…` se expanden contra el `home` del entorno. No toca el disco ni
    /// normaliza `..`: eso lo resuelve `policy::paths` al clasificar.
    fn path(&self, key: &str) -> Result<PathBuf, ToolError> {
        let text = self.text(key)?;
        // `\0` corta la ruta en la llamada al sistema, y el control o el bidi engañan en la ventana
        // de aprobación.
        if text.chars().any(is_control_or_bidi) {
            return Err(self.wrong(key, "una ruta sin caracteres de control ni bidi"));
        }
        let path = match text.strip_prefix('~') {
            Some("") => self.home.to_path_buf(),
            Some(rest) if rest.starts_with('/') => self.home.join(rest.trim_start_matches('/')),
            // `~otro` sería la carpeta de otro usuario: queda relativa y se rechaza abajo.
            _ => PathBuf::from(text),
        };
        if path.is_absolute() {
            Ok(path)
        } else {
            Err(self.wrong(key, "una ruta absoluta o que empiece por ~/"))
        }
    }

    /// Una ruta (`/…`, `~`, `~/…`) o un nombre de carpeta (F2-U17, D1). No toca el disco.
    fn folder(&self, key: &str) -> Result<FolderRef, ToolError> {
        let text = self.text(key)?;
        if text.starts_with(['/', '~']) {
            return self.path(key).map(FolderRef::Path);
        }
        if claude_code::is_folder_name(&text) {
            Ok(FolderRef::Name(text))
        } else {
            Err(self.wrong(key, "una ruta absoluta o el nombre de una carpeta"))
        }
    }

    fn opt_text(&self, key: &str) -> Result<Option<String>, ToolError> {
        match self.lookup(key) {
            None | Some(Value::Null) => Ok(None),
            Some(_) => self.text(key).map(Some),
        }
    }

    /// El texto de una nota con su tope en caracteres y sin `\0` (se guarda tal cual; se sanea al mostrar).
    fn capped(&self, key: &str, text: String, max: usize) -> Result<String, ToolError> {
        if text.contains('\0') || text.chars().count() > max {
            return Err(self.wrong(
                key,
                &format!("un texto sin \\0 de {max} caracteres o menos"),
            ));
        }
        Ok(text)
    }

    /// Un booleano opcional que falta vale `false`: no oculta ningún fallo (decisión de U01).
    fn flag(&self, key: &str) -> Result<bool, ToolError> {
        match self.lookup(key) {
            None | Some(Value::Null) => Ok(false),
            Some(v) => v.as_bool().ok_or_else(|| self.wrong(key, "un booleano")),
        }
    }
}

fn fs_action(a: &Args, action: &str) -> Result<FsAction, ToolError> {
    Ok(match action {
        "search" => FsAction::Search {
            path: a.path("path")?,
            query: a.ident("query")?,
        },
        "read" => FsAction::Read {
            path: a.path("path")?,
        },
        "list" => FsAction::List {
            path: a.path("path")?,
        },
        "mkdir" => FsAction::Mkdir {
            path: a.path("path")?,
        },
        "move" => FsAction::Move {
            path: a.path("path")?,
            dest: a.path("dest")?,
        },
        "copy" => FsAction::Copy {
            path: a.path("path")?,
            dest: a.path("dest")?,
        },
        "write" => {
            let path = a.path("path")?;
            let content = a.text("content")?;
            // El diff va entero a la ventana: más no se prepara (F2-U10).
            if content.len() > fs::WRITE_CAP {
                return Err(a.wrong("content", "un texto de 256 KiB como mucho"));
            }
            FsAction::Write {
                path,
                content,
                plan: None,
            }
        }
        "trash" => FsAction::Trash {
            path: a.path("path")?,
        },
        _ => return Err(a.unknown()),
    })
}

fn desktop_action(a: &Args, action: &str) -> Result<DesktopAction, ToolError> {
    Ok(match action {
        "wallpaper" => DesktopAction::Wallpaper {
            path: a.path("path")?,
        },
        "open_path" => DesktopAction::OpenPath {
            path: a.path("path")?,
        },
        // La forma normalizada es lo que ve la ventana y lo que se abre (E3).
        "open_url" => DesktopAction::OpenUrl {
            url: desktop::normalize_url(&a.ident("url")?)
                .map_err(|expected| a.wrong("url", expected))?,
        },
        "web_search" | "youtube" => {
            let query = a.ident("query")?;
            if !desktop::is_query(&query) {
                return Err(a.wrong(
                    "query",
                    "un texto sin caracteres de control ni bidi, de 500 caracteres o menos",
                ));
            }
            if action == "youtube" {
                DesktopAction::Youtube { query }
            } else {
                DesktopAction::WebSearch { query }
            }
        }
        "media_play" => DesktopAction::MediaPlay,
        "media_pause" => DesktopAction::MediaPause,
        "media_next" => DesktopAction::MediaNext,
        "media_prev" => DesktopAction::MediaPrev,
        "media_status" => DesktopAction::MediaStatus,
        // Solo se busca entre los `.desktop`; nunca llega a un argv (E12).
        "open_app" => {
            let name = a.ident("name")?;
            if !desktop::is_app_name(&name) {
                return Err(a.wrong("name", "un texto sin caracteres de control ni bidi"));
            }
            DesktopAction::OpenApp { name }
        }
        // Va a la isla en `CloseAppRequested` (F4-U04): la misma regla que `open_app`. Un `\0` ni
        // siquiera cabría en una cadena de D-Bus.
        "close_app" => {
            let name = a.ident("name")?;
            if !desktop::is_app_name(&name) {
                return Err(a.wrong("name", "un texto sin caracteres de control ni bidi"));
            }
            if name.chars().count() > desktop::MAX_APP_NAME {
                return Err(a.wrong("name", "un nombre de app de 100 caracteres como mucho"));
            }
            DesktopAction::CloseApp { name }
        }
        "list_apps" => DesktopAction::ListApps,
        "clipboard_read" => DesktopAction::ClipboardRead,
        "clipboard_write" => {
            let content = a.text("content")?;
            if !desktop::is_clipboard_text(&content) {
                return Err(a.wrong(
                    "content",
                    "un texto no vacío, sin \\0 y de 64 KiB como mucho",
                ));
            }
            DesktopAction::ClipboardWrite { content }
        }
        "screenshot" => DesktopAction::Screenshot,
        _ => return Err(a.unknown()),
    })
}

fn system_action(a: &Args, action: &str) -> Result<SystemAction, ToolError> {
    Ok(match action {
        "volume_up" => SystemAction::VolumeUp,
        "volume_down" => SystemAction::VolumeDown,
        "volume_set" => SystemAction::VolumeSet {
            value: a.int("value")?,
        },
        "mute" => SystemAction::Mute,
        "mic_mute" => SystemAction::MicMute,
        "mic_unmute" => SystemAction::MicUnmute,
        "wifi_list" => SystemAction::WifiList,
        "wifi_connect" => SystemAction::WifiConnect {
            name: a.ident("name")?,
        },
        "wifi_on" => SystemAction::WifiOn,
        "wifi_off" => SystemAction::WifiOff,
        "bt_list" => SystemAction::BtList,
        "bt_connect" => SystemAction::BtConnect {
            name: a.ident("name")?,
        },
        "bt_disconnect" => SystemAction::BtDisconnect {
            name: a.ident("name")?,
        },
        "lock" => SystemAction::Lock,
        "suspend" => SystemAction::Suspend,
        "poweroff" => SystemAction::Poweroff,
        "reboot" => SystemAction::Reboot,
        "logout" => SystemAction::Logout,
        "process_list" => SystemAction::ProcessList,
        "process_kill" => SystemAction::ProcessKill { pid: a.int("pid")? },
        "battery" => SystemAction::Battery,
        _ => return Err(a.unknown()),
    })
}

fn claude_action(a: &Args, action: &str) -> Result<ClaudeAction, ToolError> {
    Ok(match action {
        "new" => ClaudeAction::New {
            folder: a.folder("folder")?,
        },
        "continue" => ClaudeAction::Continue {
            folder: a.folder("folder")?,
        },
        "resume" => {
            let folder = a.folder("folder")?;
            let session_id = a.ident("session_id")?;
            if !claude_code::is_session_id(&session_id) {
                return Err(a.wrong("session_id", "un identificador de sesión (UUID)"));
            }
            ClaudeAction::Resume { folder, session_id }
        }
        "list_sessions" => ClaudeAction::ListSessions {
            folder: a.folder("folder")?,
        },
        _ => return Err(a.unknown()),
    })
}

fn note_action(a: &Args, action: &str) -> Result<NoteAction, ToolError> {
    Ok(match action {
        "add" => {
            let remind_at = a.opt_text("remind_at")?;
            if remind_at.as_deref().is_some_and(|r| !is_local_minute(r)) {
                return Err(a.wrong(
                    "remind_at",
                    "una fecha y hora local AAAA-MM-DD HH:MM válida",
                ));
            }
            NoteAction::Add {
                title: a.capped("title", a.ident("title")?, NOTE_TITLE_MAX)?,
                body: a.capped("body", a.text("body")?, NOTE_BODY_MAX)?,
                remind_at,
                about_user: a.flag("about_user")?,
            }
        }
        "list" => NoteAction::List,
        "search" => NoteAction::Search {
            query: a.capped("query", a.ident("query")?, NOTE_QUERY_MAX)?,
        },
        _ => return Err(a.unknown()),
    })
}

/// Topes de los textos de las notas, en caracteres (F2-U18, N5).
const NOTE_TITLE_MAX: usize = 120;
const NOTE_BODY_MAX: usize = 4000;
const NOTE_QUERY_MAX: usize = 200;

/// `AAAA-MM-DD HH:MM` exacto y de calendario válido (meses, días y bisiestos), sin zona (N3).
fn is_local_minute(text: &str) -> bool {
    let b = text.as_bytes();
    b.len() == 16
        && b[10] == b' '
        && b[13] == b':'
        && text.get(..10).and_then(day_number).is_some()
        && digits(text, 11, 13).is_some_and(|hour| hour < 24)
        && digits(text, 14, 16).is_some_and(|min| min < 60)
}

/// El número de `text[from..to]` si son solo cifras ASCII.
fn digits(text: &str, from: usize, to: usize) -> Option<i64> {
    let d = text.get(from..to)?;
    d.bytes()
        .all(|c| c.is_ascii_digit())
        .then(|| d.parse().ok())
        .flatten()
}

/// Días desde 1970-01-01 de un `AAAA-MM-DD` exacto y de calendario válido (meses, días y
/// bisiestos); `None` si no lo es.
fn day_number(text: &str) -> Option<i64> {
    let b = text.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let (year, month, day) = (
        digits(text, 0, 4)?,
        digits(text, 5, 7)?,
        digits(text, 8, 10)?,
    );
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return None,
    };
    if !(1..=days).contains(&day) {
        return None;
    }
    // `days_from_civil` de H. Hinnant: años que empiezan en marzo, así el 29 de febrero va al final.
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

/// Días de `range` como mucho, contando los dos extremos.
const CALENDAR_RANGE_DAYS: i64 = 31;

fn calendar_action(a: &Args, action: &str) -> Result<CalendarAction, ToolError> {
    Ok(match action {
        "today" => CalendarAction::Today,
        "range" => {
            let (from, to) = (a.text("from")?, a.text("to")?);
            let day = |key: &str, text: &str| {
                day_number(text).ok_or_else(|| a.wrong(key, "una fecha AAAA-MM-DD válida"))
            };
            let span = day("to", &to)? - day("from", &from)?;
            if span < 0 {
                return Err(a.wrong("to", "igual o posterior a `from`"));
            }
            if span >= CALENDAR_RANGE_DAYS {
                return Err(a.wrong(
                    "to",
                    "como mucho 30 días después de `from` (31 días en total)",
                ));
            }
            CalendarAction::Range { from, to }
        }
        _ => return Err(a.unknown()),
    })
}

/// Error de análisis con un texto fijo, pensado para el modelo: «falta `path` para fs.read».
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct ToolError(String);

impl ToolError {
    /// El texto que se le devuelve al modelo.
    pub fn message(&self) -> &str {
        &self.0
    }
}

/// `run_command`; el análisis con `shlex` llega en F2-U06.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandLine {
    pub command: String,
    pub why: String,
}

/// Lo que la preparación de una escritura calculó: sello del original y diff. Campos privados:
/// solo lo construye `fs::prepare`.
#[derive(Clone, PartialEq, Eq)]
pub struct WritePlan {
    /// `None`: el archivo no existía al preparar.
    seal: Option<fs::Seal>,
    /// Huella de la ruta y el contenido para los que se preparó: el diff solo vale para esa escritura.
    fingerprint: u64,
    diff: String,
    added: usize,
    removed: usize,
}

impl WritePlan {
    /// Diff unificado con 3 líneas de contexto.
    pub fn diff(&self) -> &str {
        &self.diff
    }

    /// Líneas añadidas (`+N`).
    pub fn added(&self) -> usize {
        self.added
    }

    /// Líneas quitadas (`−M`).
    pub fn removed(&self) -> usize {
        self.removed
    }

    /// Se preparó para escribir `content` en `path`.
    pub fn is_for(&self, path: &Path, content: &str) -> bool {
        self.fingerprint == fingerprint(path, content)
    }

    /// El original no tenía permiso de escritura: aprobarlo lo sustituye igual.
    pub fn read_only(&self) -> bool {
        self.seal.is_some_and(|s| s.read_only())
    }

    /// El original tiene otros enlaces duros, que se quedarán con el contenido viejo.
    pub fn hard_linked(&self) -> bool {
        self.seal.is_some_and(|s| s.hard_linked())
    }
}

/// A mano: el diff lleva el texto del original, que puede ser sensible, y un `{:?}` no debe volcarlo.
impl std::fmt::Debug for WritePlan {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WritePlan")
            .field("added", &self.added)
            .field("removed", &self.removed)
            .field("sealed", &self.seal.is_some())
            .finish_non_exhaustive()
    }
}

/// Huella de un `write`. Nunca sale del proceso: `DefaultHasher` basta.
fn fingerprint(path: &Path, content: &str) -> u64 {
    let mut h = DefaultHasher::new();
    (path, content).hash(&mut h);
    h.finish()
}

impl FsAction {
    /// Escritura sin preparar (`plan: None`).
    pub fn write(path: impl Into<PathBuf>, content: impl Into<String>) -> FsAction {
        FsAction::Write {
            path: path.into(),
            content: content.into(),
            plan: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FsAction {
    Search {
        path: PathBuf,
        query: String,
    },
    Read {
        path: PathBuf,
    },
    List {
        path: PathBuf,
    },
    Mkdir {
        path: PathBuf,
    },
    Move {
        path: PathBuf,
        dest: PathBuf,
    },
    Copy {
        path: PathBuf,
        dest: PathBuf,
    },
    /// `plan` lo rellena solo la preparación (`fs::prepare`); `parse` pone siempre `None`.
    Write {
        path: PathBuf,
        content: String,
        plan: Option<WritePlan>,
    },
    Trash {
        path: PathBuf,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesktopAction {
    Wallpaper {
        path: PathBuf,
    },
    /// Abre una carpeta o un archivo con su aplicación (`gio open`, RF-07.15).
    OpenPath {
        path: PathBuf,
    },
    OpenUrl {
        url: String,
    },
    WebSearch {
        query: String,
    },
    /// Abre el primer vídeo de YouTube para `query`, o su búsqueda si no lo saca (RF-07.14).
    Youtube {
        query: String,
    },
    MediaPlay,
    MediaPause,
    MediaNext,
    MediaPrev,
    MediaStatus,
    OpenApp {
        name: String,
    },
    CloseApp {
        name: String,
    },
    ListApps,
    ClipboardRead,
    ClipboardWrite {
        content: String,
    },
    Screenshot,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SystemAction {
    VolumeUp,
    VolumeDown,
    /// Porcentaje; `parse` solo exige que quepa en `u8`, el rango 0..=100 lo valida F2-U15.
    VolumeSet {
        value: u8,
    },
    Mute,
    MicMute,
    MicUnmute,
    WifiList,
    WifiConnect {
        name: String,
    },
    WifiOn,
    WifiOff,
    BtList,
    BtConnect {
        name: String,
    },
    BtDisconnect {
        name: String,
    },
    Lock,
    Suspend,
    Poweroff,
    Reboot,
    Logout,
    ProcessList,
    ProcessKill {
        pid: u32,
    },
    Battery,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClaudeAction {
    New {
        folder: FolderRef,
    },
    Continue {
        folder: FolderRef,
    },
    /// `session_id` ya tiene forma de UUID (`parse` lo exige).
    Resume {
        folder: FolderRef,
        session_id: String,
    },
    ListSessions {
        folder: FolderRef,
    },
}

/// Carpeta de una acción de Claude Code: una ruta absoluta o un nombre que aún no se buscó (F2-U17,
/// D1). `claude_code::resolve` cambia los nombres por rutas antes de clasificar; un nombre sin
/// resolver que llega a `classify` es `Deny`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FolderRef {
    Path(PathBuf),
    /// Un solo componente, sin `/`, control ni bidi, que no es `.` ni `..`.
    Name(String),
}

impl FolderRef {
    /// La ruta, si ya está resuelta.
    pub fn path(&self) -> Option<&Path> {
        match self {
            FolderRef::Path(p) => Some(p),
            FolderRef::Name(_) => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoteAction {
    /// `about_user`: la nota habla del usuario. No cambia el riesgo, porque lo declara el modelo: con
    /// contaminación, toda nota pide aprobación (CC-09.1).
    Add {
        title: String,
        body: String,
        remind_at: Option<String>,
        about_user: bool,
    },
    List,
    Search {
        query: String,
    },
}

pub use drive::{DriveAction, UploadPlan};
pub use mail::{GmailAction, Mail};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CalendarAction {
    Today,
    Range { from: String, to: String },
}

/// Descripción de una herramienta tal como se congela en la sesión.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    /// Esquema JSON de los parámetros.
    pub parameters: serde_json::Value,
}

/// La app de cada acción (ADR-43). Sin `_ =>`: una acción nueva no compila sin decidir su app.
/// `None` es el núcleo (archivos, notas, abrir rutas o enlaces, volumen, energía, procesos…, plan §0.2.3).
fn app_of(a: &Action) -> Option<App> {
    match a {
        Action::Command(_) => Some(App::Terminal),
        Action::ClaudeCode(_) => Some(App::ClaudeCode),
        Action::Calendar(_) => Some(App::Calendar),
        Action::Gmail(_) => Some(App::Gmail),
        Action::Drive(_) => Some(App::Drive),
        Action::Fs(_) | Action::Notes(_) => None,
        Action::Desktop(d) => match d {
            DesktopAction::Youtube { .. }
            | DesktopAction::MediaPlay
            | DesktopAction::MediaPause
            | DesktopAction::MediaNext
            | DesktopAction::MediaPrev
            | DesktopAction::MediaStatus => Some(App::Music),
            DesktopAction::OpenApp { .. }
            | DesktopAction::CloseApp { .. }
            | DesktopAction::ListApps => Some(App::Apps),
            DesktopAction::Screenshot => Some(App::Screen),
            DesktopAction::Wallpaper { .. }
            | DesktopAction::OpenPath { .. }
            | DesktopAction::OpenUrl { .. }
            | DesktopAction::WebSearch { .. }
            | DesktopAction::ClipboardRead
            | DesktopAction::ClipboardWrite { .. } => None,
        },
        Action::System(s) => match s {
            SystemAction::WifiList
            | SystemAction::WifiConnect { .. }
            | SystemAction::WifiOn
            | SystemAction::WifiOff
            | SystemAction::BtList
            | SystemAction::BtConnect { .. }
            | SystemAction::BtDisconnect { .. } => Some(App::WifiBluetooth),
            SystemAction::VolumeUp
            | SystemAction::VolumeDown
            | SystemAction::VolumeSet { .. }
            | SystemAction::Mute
            | SystemAction::MicMute
            | SystemAction::MicUnmute
            | SystemAction::Lock
            | SystemAction::Suspend
            | SystemAction::Poweroff
            | SystemAction::Reboot
            | SystemAction::Logout
            | SystemAction::ProcessList
            | SystemAction::ProcessKill { .. }
            | SystemAction::Battery => None,
        },
    }
}

/// La app de un par `(herramienta, acción)` de `specs()`, con los mismos nombres que `Action::parse`;
/// la prueba `app_de_spec_coincide_con_app_of` la ata a `app_of` fila a fila.
fn spec_app(tool: &str, action: Option<&str>) -> Option<App> {
    match (tool, action) {
        ("run_command", _) => Some(App::Terminal),
        ("claude_code", _) => Some(App::ClaudeCode),
        ("calendar", _) => Some(App::Calendar),
        ("gmail", _) => Some(App::Gmail),
        ("drive", _) => Some(App::Drive),
        (
            "desktop",
            Some(
                "youtube" | "media_play" | "media_pause" | "media_next" | "media_prev"
                | "media_status",
            ),
        ) => Some(App::Music),
        ("desktop", Some("open_app" | "close_app" | "list_apps")) => Some(App::Apps),
        ("desktop", Some("screenshot")) => Some(App::Screen),
        (
            "system",
            Some(
                "wifi_list" | "wifi_connect" | "wifi_on" | "wifi_off" | "bt_list" | "bt_connect"
                | "bt_disconnect",
            ),
        ) => Some(App::WifiBluetooth),
        _ => None,
    }
}

/// Las herramientas sin las acciones de las apps apagadas (ADR-43); una herramienta sin acciones sale.
// shortcut: las descripciones no cambian con las apps apagadas (ADR-43), así que aún nombran lo
// quitado; la política lo niega igual. Reescribirlas si el modelo insiste en pedirlo.
pub fn specs_for(off: AppsOff) -> Vec<ToolSpec> {
    let is_off =
        |tool: &str, action: Option<&str>| spec_app(tool, action).is_some_and(|a| off.is_off(a));
    specs()
        .into_iter()
        .filter_map(|mut s| {
            match s
                .parameters
                .pointer_mut("/properties/action/enum")
                .and_then(Value::as_array_mut)
            {
                None => (!is_off(&s.name, None)).then_some(s),
                Some(values) => {
                    values.retain(|v| !is_off(&s.name, v.as_str()));
                    (!values.is_empty()).then_some(s)
                }
            }
        })
        .collect()
}

/// Las 7 herramientas que se ofrecen al modelo (arquitectura §7).
// Una `action` por herramienta en vez de una herramienta por acción: ahorra tokens (R-9).
pub fn specs() -> Vec<ToolSpec> {
    let text = json!({ "type": "string" });
    let int = json!({ "type": "integer" });
    vec![
        spec(
            "run_command",
            "Lectura directa; lo demás pide aprobación; lo prohibido se deniega; sudo pide clave. No crea ni borra en ~ ni ~/.config.",
            json!({
                "type": "object",
                "properties": {
                    "command": text,
                    "why": { "type": "string", "description": "Para qué; se muestra al aprobar" },
                },
                "required": ["command", "why"],
            }),
        ),
        spec(
            "fs",
            "Archivos en path: buscar (query), leer, listar, mkdir, mover o copiar a dest, escribir content, papelera.",
            json!({
                "type": "object",
                "properties": {
                    "action": action(&["search", "read", "list", "mkdir", "move", "copy", "write", "trash"]),
                    "path": text,
                    "dest": text,
                    "query": text,
                    "content": text,
                },
                "required": ["action"],
            }),
        ),
        spec(
            "desktop",
            "Escritorio: fondo o abrir (path), url, web o YouTube (query), música, apps (name), portapapeles (content), captura.",
            json!({
                "type": "object",
                "properties": {
                    "action": action(&[
                        "wallpaper", "open_path", "open_url", "web_search", "youtube", "media_play", "media_pause",
                        "media_next", "media_prev", "media_status", "open_app", "close_app",
                        "list_apps", "clipboard_read", "clipboard_write", "screenshot",
                    ]),
                    "path": text,
                    "url": text,
                    "query": text,
                    "name": text,
                    "content": text,
                },
                "required": ["action"],
            }),
        ),
        spec(
            "system",
            "Sistema: volumen, micrófono, Wi-Fi, Bluetooth, bloqueo, energía, sesión, procesos, batería.",
            json!({
                "type": "object",
                "properties": {
                    "action": action(&[
                        "volume_up", "volume_down", "volume_set", "mute", "mic_mute", "mic_unmute",
                        "wifi_list", "wifi_connect", "wifi_on", "wifi_off", "bt_list", "bt_connect",
                        "bt_disconnect", "lock", "suspend", "poweroff", "reboot", "logout",
                        "process_list", "process_kill", "battery",
                    ]),
                    "value": { "type": "integer", "description": "% de volumen" },
                    "name": { "type": "string", "description": "Red Wi-Fi o Bluetooth" },
                    "pid": int,
                },
                "required": ["action"],
            }),
        ),
        spec(
            "claude_code",
            "Claude Code en una terminal: nueva sesión, continuar, reanudar, listar.",
            json!({
                "type": "object",
                "properties": {
                    "action": action(&["new", "continue", "resume", "list_sessions"]),
                    "folder": { "type": "string", "description": "Ruta o nombre de carpeta" },
                    "session_id": { "type": "string", "description": "Para resume; sale de list_sessions" },
                },
                "required": ["action", "folder"],
            }),
        ),
        spec(
            "notes",
            "Notas y recordatorios: añadir, listar o buscar (query).",
            json!({
                "type": "object",
                "properties": {
                    "action": action(&["add", "list", "search"]),
                    "title": text,
                    "body": text,
                    "remind_at": { "type": "string", "description": "Aviso, hora local AAAA-MM-DD HH:MM" },
                    "about_user": { "type": "boolean", "description": "Dato duradero sobre el usuario" },
                    "query": text,
                },
                "required": ["action"],
            }),
        ),
        spec(
            "calendar",
            "Eventos de Google Calendar: hoy o range (from, to).",
            json!({
                "type": "object",
                "properties": {
                    "action": action(&["today", "range"]),
                    "from": { "type": "string", "description": "AAAA-MM-DD" },
                    "to": { "type": "string", "description": "AAAA-MM-DD, incluido" },
                },
                "required": ["action"],
            }),
        ),
        spec(
            "gmail",
            "Enviar un correo con Gmail.",
            json!({
                "type": "object",
                "properties": {
                    "action": action(&["send"]),
                    "to": { "type": "array", "items": { "type": "string" } },
                    "cc": { "type": "array", "items": { "type": "string" } },
                    "subject": text,
                    "body": text,
                },
                "required": ["action"],
            }),
        ),
        spec(
            "drive",
            "Google Drive: listar (query, folder_id), subir path, bajar el archivo id a path.",
            json!({
                "type": "object",
                "properties": {
                    "action": action(&["list", "upload", "download"]),
                    "query": text,
                    "folder_id": text,
                    "path": text,
                    "id": text,
                },
                "required": ["action"],
            }),
        ),
    ]
}

fn spec(name: &str, description: &str, parameters: Value) -> ToolSpec {
    ToolSpec {
        name: name.into(),
        description: description.into(),
        parameters,
    }
}

fn action(values: &[&str]) -> Value {
    json!({ "type": "string", "enum": values })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::compact::estimate_tokens;
    use crate::agent::turn::{SYSTEM_TEXT, SYSTEM_VOICE};
    use crate::agent::valid_tool_name;
    use std::collections::BTreeSet;

    fn find_spec(name: &str) -> ToolSpec {
        specs()
            .into_iter()
            .find(|s| s.name == name)
            .unwrap_or_else(|| panic!("falta la herramienta {name}"))
    }

    fn props(s: &ToolSpec) -> &serde_json::Map<String, Value> {
        s.parameters["properties"]
            .as_object()
            .expect("properties debe ser un objeto")
    }

    /// Recorre el esquema entero (raíz, cada propiedad y cada `items`) y comprueba el
    /// subconjunto seguro. Nada se salta en silencio: un nodo que no encaja hace fallar.
    fn check_subset(v: &Value, path: &str) {
        const CLAVES: [&str; 6] = [
            "type",
            "properties",
            "required",
            "enum",
            "description",
            "items",
        ];
        const TIPOS: [&str; 6] = ["object", "string", "integer", "number", "boolean", "array"];
        let obj = v
            .as_object()
            .unwrap_or_else(|| panic!("{path}: el esquema no es un objeto"));
        for k in obj.keys() {
            assert!(
                CLAVES.contains(&k.as_str()),
                "clave no permitida {k} en {path}"
            );
        }
        let t = obj
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_else(|| panic!("{path}: falta type o no es texto"));
        assert!(TIPOS.contains(&t), "tipo no permitido {t} en {path}");
        if let Some(req) = obj.get("required") {
            let ok = req
                .as_array()
                .is_some_and(|l| l.iter().all(Value::is_string));
            assert!(ok, "{path}: required no es una lista de cadenas");
        }
        if let Some(e) = obj.get("enum") {
            let ok = e.as_array().is_some_and(|l| {
                !l.is_empty() && l.iter().all(|x| x.as_str().is_some_and(|s| !s.is_empty()))
            });
            assert!(ok, "{path}: enum no es una lista de cadenas no vacías");
        }
        // Aquí las claves son nombres de parámetros: se validan sus valores.
        if let Some(p) = obj.get("properties") {
            let p = p
                .as_object()
                .unwrap_or_else(|| panic!("{path}: properties no es un objeto"));
            for (name, sub) in p {
                check_subset(sub, &format!("{path}.{name}"));
            }
        }
        match obj.get("items") {
            Some(items) => check_subset(items, &format!("{path}.items")),
            None => assert!(t != "array", "{path}: array sin items"),
        }
    }

    #[test]
    fn hay_siete_herramientas_con_los_nombres_esperados() {
        let nombres: Vec<String> = specs().into_iter().map(|s| s.name).collect();
        assert_eq!(nombres.len(), 9);
        let set: BTreeSet<&str> = nombres.iter().map(String::as_str).collect();
        let esperado: BTreeSet<&str> = [
            "run_command",
            "fs",
            "desktop",
            "system",
            "claude_code",
            "notes",
            "calendar",
            "gmail",
            "drive",
        ]
        .into();
        assert_eq!(set, esperado);
        assert!(nombres.iter().all(|n| valid_tool_name(n)));
    }

    #[test]
    fn cada_parametro_es_un_objeto_json_schema() {
        for s in specs() {
            assert_eq!(s.parameters["type"], "object", "{}", s.name);
            let p = props(&s);
            let req = s.parameters["required"]
                .as_array()
                .unwrap_or_else(|| panic!("{}: falta required o no es lista", s.name));
            assert!(!req.is_empty(), "{}: required vacío", s.name);
            for r in req {
                let r = r.as_str().expect("required contiene nombres");
                assert!(
                    p.contains_key(r),
                    "{}: required {r} no está en properties",
                    s.name
                );
            }
        }
    }

    #[test]
    fn el_esquema_usa_solo_el_subconjunto_seguro() {
        for s in specs() {
            check_subset(&s.parameters, &s.name);
        }
    }

    #[test]
    fn run_command_tiene_command_y_why_obligatorios_y_sin_action() {
        let s = find_spec("run_command");
        let p = props(&s);
        assert!(!p.contains_key("action"));
        for campo in ["command", "why"] {
            assert_eq!(p[campo]["type"], "string", "{campo}");
        }
        let req: BTreeSet<&str> = s.parameters["required"]
            .as_array()
            .expect("required es lista")
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert_eq!(req, BTreeSet::from(["command", "why"]));
    }

    fn corta_y_en_una_linea(texto: &str, donde: &str) {
        let n = texto.chars().count();
        assert!((1..=120).contains(&n), "{donde}: {n} caracteres");
        assert!(!texto.contains('\n'), "{donde}: tiene salto de línea");
    }

    fn descripciones_de_propiedades(v: &Value, donde: &str) {
        let Some(p) = v["properties"].as_object() else {
            return;
        };
        for (name, sub) in p {
            if let Some(d) = sub.get("description") {
                corta_y_en_una_linea(d.as_str().unwrap_or(""), &format!("{donde}.{name}"));
            }
            descripciones_de_propiedades(sub, &format!("{donde}.{name}"));
        }
    }

    #[test]
    fn las_descripciones_son_breves_y_de_una_linea() {
        for s in specs() {
            corta_y_en_una_linea(&s.description, &s.name);
            descripciones_de_propiedades(&s.parameters, &s.name);
        }
    }

    // F2-U07b: la descripción cuenta el contrato de seguridad al modelo.
    #[test]
    fn run_command_describe_la_aprobacion_y_lo_que_se_deniega() {
        let d = find_spec("run_command").description.to_lowercase();
        assert!(d.contains("aprobación"), "{d}");
        assert!(d.contains("deniega"), "{d}");
        assert!(d.chars().count() <= 120, "{d}");
    }

    // M13: el modelo no debe inventarse quién es ni dar por buenas acciones o enlaces sin comprobar.
    // Palabras clave por instrucción, para que valga una reformulación razonable.
    #[test]
    fn los_prompts_no_dejan_al_modelo_afirmar_su_identidad_ni_inventar() {
        for (name, p) in [("texto", SYSTEM_TEXT), ("voz", SYSTEM_VOICE)] {
            let p = p.to_lowercase();
            assert!(
                p.contains("modelo")
                    && (p.contains("afirm") || p.contains("digas"))
                    && p.contains("usando"),
                "{name}: falta no afirmar el modelo y remitir a la isla («Usando»)"
            );
            assert!(
                p.contains("resultado de la herramienta"),
                "{name}: falta dar por hecho solo lo que diga la herramienta"
            );
            assert!(
                p.contains("invent")
                    && p.contains("enlace")
                    && ["url", "ids", "identificador"]
                        .iter()
                        .any(|w| p.contains(w)),
                "{name}: falta no inventar enlaces ni identificadores"
            );
            assert_eq!(p.matches("{fecha_hora}").count(), 1, "{name}: fecha y hora");
        }
        assert!(
            SYSTEM_TEXT.contains("Eres Dayana"),
            "el texto conserva el nombre"
        );
    }

    // M13: el tope pasa de 1500 a 1600. Venía del TPM gratuito de Groq (~8K), que ya no está entre
    // los proveedores activos (NVIDIA → Vertex → AI Studio, REQUERIMIENTOS v0.17). MC-02: sube a
    // 2000 por decisión del usuario (2026-11-16, CC-11, «Pregunta 8, segunda vuelta»): con `gmail`
    // ya no cabía en 1600 ni con los recortes de descripciones.
    #[test]
    fn el_presupuesto_de_tokens_cabe_en_2000() {
        let json = serde_json::to_string(&specs()).expect("serializa");
        let total = estimate_tokens(SYSTEM_TEXT) + estimate_tokens(&json);
        // Medido el 2026-11-15 (M13): 939 estimados, 1540 con margen y notas (1552 en la voz). Antes,
        // el 2026-11-09: ~842 (40 del prompt + 802 de herramientas). chars/4 se queda corto
        // con JSON (comillas, llaves y nombres cortos dan más tokens), así que se exige un 30 % de margen.
        // shortcut: estimador chars/4 con factor 1,3; contrastarlo con usage.prompt_tokens en F2-U06
        let con_margen = total * 13 / 10;
        // F2-U18 (N8): el bloque de notas «sobre ti» también va en cada petición de texto: su tope y
        // sus dos marcos se suman al total ya con margen.
        let marcos =
            estimate_tokens(notes::USER_DATA_OPEN) + estimate_tokens(notes::USER_DATA_CLOSE);
        let con_notas = con_margen + notes::ABOUT_USER_MAX_TOKENS + marcos;
        assert!(
            con_notas < 2000,
            "presupuesto R-9: {total} tokens estimados, {con_margen} con el factor 1,3, \
             {con_notas} con el bloque de notas ({} + {marcos} de marcos), de 2000",
            notes::ABOUT_USER_MAX_TOKENS
        );
    }

    #[test]
    fn el_presupuesto_de_tokens_de_la_voz_cabe_en_2000() {
        let json = serde_json::to_string(&specs()).expect("serializa");
        let total = estimate_tokens(SYSTEM_VOICE) + estimate_tokens(&json);
        let marcos =
            estimate_tokens(notes::USER_DATA_OPEN) + estimate_tokens(notes::USER_DATA_CLOSE);
        let con_margen = total * 13 / 10;
        let con_notas = con_margen + notes::ABOUT_USER_MAX_TOKENS + marcos;
        assert!(
            con_notas < 2000,
            "presupuesto R-9 de la voz: {total} tokens estimados, {con_margen} con el factor 1,3, \
             {con_notas} con el bloque de notas ({} + {marcos} de marcos), de 2000",
            notes::ABOUT_USER_MAX_TOKENS
        );
    }

    #[test]
    fn notes_ofrece_about_user_como_booleano_opcional() {
        let notes = find_spec("notes");
        let prop = &notes.parameters["properties"]["about_user"];
        assert_eq!(prop["type"], "boolean", "{prop}");
        assert!(prop["description"].as_str().is_some_and(|d| !d.is_empty()));
        let required = notes.parameters["required"].as_array().expect("required");
        assert!(!required.iter().any(|r| r == "about_user"), "{required:?}");
    }

    #[test]
    fn specs_es_determinista() {
        let (a, b) = (specs(), specs());
        assert_eq!(a, b);
        assert_eq!(
            serde_json::to_string(&a).expect("serializa"),
            serde_json::to_string(&b).expect("serializa")
        );
    }

    // ---- Action::parse (F2-U02) ----

    const HOME: &str = "/home/prueba";
    const UUID: &str = "0b9e5a52-7c1d-4f4e-9a3b-1c2d3e4f5a6b";

    fn penv() -> PolicyEnv {
        PolicyEnv::for_tests(PathBuf::from(HOME), 4242)
    }

    fn pb(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    /// Una acción con sus argumentos mínimos (sin `action`) y lo que debe salir.
    struct Case {
        tool: &'static str,
        action: Option<&'static str>,
        args: Value,
        expected: Action,
    }

    fn case(
        tool: &'static str,
        action: Option<&'static str>,
        args: Value,
        expected: Action,
    ) -> Case {
        Case {
            tool,
            action,
            args,
            expected,
        }
    }

    impl Case {
        /// Los argumentos tal como los manda el modelo: los mínimos más `action`.
        fn wire(&self) -> Value {
            let mut v = self.args.clone();
            if let Some(a) = self.action {
                v["action"] = json!(a);
            }
            v
        }

        fn label(&self) -> String {
            format!("{}.{}", self.tool, self.action.unwrap_or("-"))
        }

        /// Nombres de los parámetros obligatorios de esta acción (todas las claves de `args`).
        fn required(&self) -> Vec<String> {
            self.args
                .as_object()
                .map(|o| o.keys().cloned().collect())
                .unwrap_or_default()
        }
    }

    /// Argumentos mínimos de cada acción. Su cobertura se compara con `specs()` en una prueba, así que una
    /// acción nueva en `specs()` sin fila aquí hace fallar. Los textos son válidos para el dominio.
    fn cases() -> Vec<Case> {
        let none = || json!({});
        let fs = |a, args, e| case("fs", Some(a), args, Action::Fs(e));
        let dk = |a, args, e| case("desktop", Some(a), args, Action::Desktop(e));
        let sy = |a, args, e| case("system", Some(a), args, Action::System(e));
        let cc = |a, args, e| case("claude_code", Some(a), args, Action::ClaudeCode(e));
        let nt = |a, args, e| case("notes", Some(a), args, Action::Notes(e));
        let cal = |a, args, e| case("calendar", Some(a), args, Action::Calendar(e));
        let gm = |a, args, e| case("gmail", Some(a), args, Action::Gmail(e));
        let dr = |a, args, e| case("drive", Some(a), args, Action::Drive(e));
        let name = || json!({ "name": "x" });
        vec![
            case(
                "run_command",
                None,
                json!({ "command": "ls -l", "why": "ver" }),
                Action::Command(CommandLine {
                    command: "ls -l".into(),
                    why: "ver".into(),
                }),
            ),
            fs(
                "search",
                json!({ "path": "/srv/d", "query": "q" }),
                FsAction::Search {
                    path: pb("/srv/d"),
                    query: "q".into(),
                },
            ),
            fs(
                "read",
                json!({ "path": "/srv/a" }),
                FsAction::Read { path: pb("/srv/a") },
            ),
            fs(
                "list",
                json!({ "path": "/srv/a" }),
                FsAction::List { path: pb("/srv/a") },
            ),
            fs(
                "mkdir",
                json!({ "path": "/srv/a" }),
                FsAction::Mkdir { path: pb("/srv/a") },
            ),
            fs(
                "move",
                json!({ "path": "/srv/a", "dest": "/srv/b" }),
                FsAction::Move {
                    path: pb("/srv/a"),
                    dest: pb("/srv/b"),
                },
            ),
            fs(
                "copy",
                json!({ "path": "/srv/a", "dest": "/srv/b" }),
                FsAction::Copy {
                    path: pb("/srv/a"),
                    dest: pb("/srv/b"),
                },
            ),
            fs(
                "write",
                json!({ "path": "/srv/a", "content": "hola" }),
                FsAction::write(pb("/srv/a"), "hola"),
            ),
            fs(
                "trash",
                json!({ "path": "/srv/a" }),
                FsAction::Trash { path: pb("/srv/a") },
            ),
            dk(
                "wallpaper",
                json!({ "path": "/srv/f.png" }),
                DesktopAction::Wallpaper {
                    path: pb("/srv/f.png"),
                },
            ),
            dk(
                "open_path",
                json!({ "path": "/srv/d" }),
                DesktopAction::OpenPath { path: pb("/srv/d") },
            ),
            dk(
                "open_url",
                json!({ "url": "https://example.com" }),
                // La forma normalizada (E3 de F2-U13).
                DesktopAction::OpenUrl {
                    url: "https://example.com/".into(),
                },
            ),
            dk(
                "web_search",
                json!({ "query": "q" }),
                DesktopAction::WebSearch { query: "q".into() },
            ),
            dk(
                "youtube",
                json!({ "query": "q" }),
                DesktopAction::Youtube { query: "q".into() },
            ),
            dk("media_play", none(), DesktopAction::MediaPlay),
            dk("media_pause", none(), DesktopAction::MediaPause),
            dk("media_next", none(), DesktopAction::MediaNext),
            dk("media_prev", none(), DesktopAction::MediaPrev),
            dk("media_status", none(), DesktopAction::MediaStatus),
            dk(
                "open_app",
                name(),
                DesktopAction::OpenApp { name: "x".into() },
            ),
            dk(
                "close_app",
                name(),
                DesktopAction::CloseApp { name: "x".into() },
            ),
            dk("list_apps", none(), DesktopAction::ListApps),
            dk("clipboard_read", none(), DesktopAction::ClipboardRead),
            dk(
                "clipboard_write",
                json!({ "content": "c" }),
                DesktopAction::ClipboardWrite {
                    content: "c".into(),
                },
            ),
            dk("screenshot", none(), DesktopAction::Screenshot),
            sy("volume_up", none(), SystemAction::VolumeUp),
            sy("volume_down", none(), SystemAction::VolumeDown),
            sy(
                "volume_set",
                json!({ "value": 50 }),
                SystemAction::VolumeSet { value: 50 },
            ),
            sy("mute", none(), SystemAction::Mute),
            sy("mic_mute", none(), SystemAction::MicMute),
            sy("mic_unmute", none(), SystemAction::MicUnmute),
            sy("wifi_list", none(), SystemAction::WifiList),
            sy(
                "wifi_connect",
                name(),
                SystemAction::WifiConnect { name: "x".into() },
            ),
            sy("wifi_on", none(), SystemAction::WifiOn),
            sy("wifi_off", none(), SystemAction::WifiOff),
            sy("bt_list", none(), SystemAction::BtList),
            sy(
                "bt_connect",
                name(),
                SystemAction::BtConnect { name: "x".into() },
            ),
            sy(
                "bt_disconnect",
                name(),
                SystemAction::BtDisconnect { name: "x".into() },
            ),
            sy("lock", none(), SystemAction::Lock),
            sy("suspend", none(), SystemAction::Suspend),
            sy("poweroff", none(), SystemAction::Poweroff),
            sy("reboot", none(), SystemAction::Reboot),
            sy("logout", none(), SystemAction::Logout),
            sy("process_list", none(), SystemAction::ProcessList),
            sy(
                "process_kill",
                json!({ "pid": 1234 }),
                SystemAction::ProcessKill { pid: 1234 },
            ),
            sy("battery", none(), SystemAction::Battery),
            cc(
                "new",
                json!({ "folder": "/srv/p" }),
                ClaudeAction::New {
                    folder: FolderRef::Path(pb("/srv/p")),
                },
            ),
            cc(
                "continue",
                json!({ "folder": "/srv/p" }),
                ClaudeAction::Continue {
                    folder: FolderRef::Path(pb("/srv/p")),
                },
            ),
            cc(
                "resume",
                json!({ "folder": "/srv/p", "session_id": UUID }),
                ClaudeAction::Resume {
                    folder: FolderRef::Path(pb("/srv/p")),
                    session_id: UUID.into(),
                },
            ),
            cc(
                "list_sessions",
                json!({ "folder": "/srv/p" }),
                ClaudeAction::ListSessions {
                    folder: FolderRef::Path(pb("/srv/p")),
                },
            ),
            nt(
                "add",
                json!({ "title": "t", "body": "b" }),
                NoteAction::Add {
                    title: "t".into(),
                    body: "b".into(),
                    remind_at: None,
                    about_user: false,
                },
            ),
            nt("list", none(), NoteAction::List),
            nt(
                "search",
                json!({ "query": "q" }),
                NoteAction::Search { query: "q".into() },
            ),
            cal("today", none(), CalendarAction::Today),
            cal(
                "range",
                json!({ "from": "2026-01-01", "to": "2026-01-02" }),
                CalendarAction::Range {
                    from: "2026-01-01".into(),
                    to: "2026-01-02".into(),
                },
            ),
            gm(
                "send",
                json!({ "to": ["a@b.com"], "subject": "s", "body": "b" }),
                GmailAction::Send(Mail::for_test(&["a@b.com"], &[], "s", "b")),
            ),
            dr(
                "list",
                json!({ "query": "x", "folder_id": "root" }),
                DriveAction::List {
                    query: Some("x".into()),
                    folder_id: Some("root".into()),
                },
            ),
            dr(
                "upload",
                json!({ "path": "/srv/a.pdf" }),
                DriveAction::Upload {
                    path: pb("/srv/a.pdf"),
                    plan: None,
                },
            ),
            dr(
                "download",
                json!({ "id": "1aB_c-D", "path": "/srv/b.pdf" }),
                DriveAction::Download {
                    id: "1aB_c-D".into(),
                    path: pb("/srv/b.pdf"),
                },
            ),
        ]
    }

    fn parse(tool: &str, args: &Value) -> Result<Action, ToolError> {
        Action::parse(tool, args, &penv())
    }

    fn err_of(tool: &str, args: &Value) -> String {
        match parse(tool, args) {
            Ok(a) => panic!("{tool} {args}: debía fallar y dio {a:?}"),
            Err(e) => e.message().to_string(),
        }
    }

    /// Herramienta y acción de cada fila de `specs()`, leídas del esquema (`None` si no hay `action`).
    fn pares_de_specs() -> Vec<(String, Option<String>)> {
        pares_de(&specs())
    }

    fn pares_de(lista: &[ToolSpec]) -> Vec<(String, Option<String>)> {
        let mut v = Vec::new();
        for s in lista {
            match props(s).get("action") {
                None => v.push((s.name.clone(), None)),
                Some(a) => {
                    let valores = a["enum"].as_array().expect("action tiene enum");
                    let set: BTreeSet<&str> = valores.iter().filter_map(Value::as_str).collect();
                    assert_eq!(set.len(), valores.len(), "{}: enum con duplicados", s.name);
                    let req = s.parameters["required"].as_array().expect("required");
                    assert!(
                        req.iter().any(|r| r == "action"),
                        "{}: action obligatoria",
                        s.name
                    );
                    v.extend(
                        set.into_iter()
                            .map(|x| (s.name.clone(), Some(x.to_string()))),
                    );
                }
            }
        }
        v
    }

    #[test]
    fn las_filas_de_prueba_cubren_exactamente_las_acciones_de_specs() {
        let de_specs: BTreeSet<(String, Option<String>)> = pares_de_specs().into_iter().collect();
        let de_filas: BTreeSet<(String, Option<String>)> = cases()
            .iter()
            .map(|c| (c.tool.to_string(), c.action.map(str::to_string)))
            .collect();
        assert_eq!(cases().len(), de_filas.len(), "fila repetida");
        assert_eq!(de_specs, de_filas);
        // run_command + 8 + 16 + 21 + 4 + 3 + 2 + 1 + 3
        assert_eq!(de_specs.len(), 59);
    }

    /// La app que ADR-43 da a cada par `(herramienta, acción)`, escrita aparte de `app_of` para que la
    /// prueba no repita al código: `None` es el núcleo, sin interruptor.
    fn app_esperada(tool: &str, action: Option<&str>) -> Option<App> {
        match (tool, action) {
            ("run_command", _) => Some(App::Terminal),
            ("claude_code", _) => Some(App::ClaudeCode),
            ("calendar", _) => Some(App::Calendar),
            ("gmail", _) => Some(App::Gmail),
            ("drive", _) => Some(App::Drive),
            ("desktop", Some(a)) if a.starts_with("media_") || a == "youtube" => Some(App::Music),
            ("desktop", Some("open_app" | "close_app" | "list_apps")) => Some(App::Apps),
            ("desktop", Some("screenshot")) => Some(App::Screen),
            ("system", Some(a)) if a.starts_with("wifi_") || a.starts_with("bt_") => {
                Some(App::WifiBluetooth)
            }
            _ => None,
        }
    }

    /// MB-03 (ADR-43): cada par de `specs()` tiene app o es del núcleo, y `app_of` coincide con la tabla.
    #[test]
    fn cada_par_de_specs_tiene_su_app_o_es_del_nucleo() {
        let filas = cases();
        for (tool, action) in pares_de_specs() {
            let fila = filas
                .iter()
                .find(|c| c.tool == tool && c.action == action.as_deref())
                .unwrap_or_else(|| panic!("sin fila para {tool} {action:?}"));
            assert_eq!(
                app_of(&fila.expected),
                app_esperada(&tool, action.as_deref()),
                "{tool} {action:?}"
            );
        }
        let youtube = Action::Desktop(DesktopAction::Youtube { query: "x".into() });
        assert_eq!(app_of(&youtube), Some(App::Music));
        assert_eq!(youtube.app(), Some(App::Music));
    }

    /// `specs_for` filtra por nombres (`spec_app`) y la política por `Action` (`app_of`): no pueden
    /// discrepar en ninguna fila de `cases()`.
    #[test]
    fn app_de_spec_coincide_con_app_of() {
        for c in cases() {
            assert_eq!(
                spec_app(c.tool, c.action),
                app_of(&c.expected),
                "{} {:?}",
                c.tool,
                c.action
            );
        }
    }

    #[test]
    fn specs_sin_apps_apagadas_es_specs_for_de_ninguna() {
        assert_eq!(specs_for(AppsOff::default()), specs());
    }

    /// Apagar una app quita exactamente sus acciones del `enum`, y la herramienta que se queda sin
    /// acciones sale entera. Meet, GitHub y GitLab no tienen acciones: no cambian nada.
    #[test]
    fn specs_for_quita_las_acciones_de_la_app_apagada_y_las_herramientas_vacias() {
        let todos = pares_de_specs();
        for app in App::ALL {
            let filtrado = specs_for(AppsOff::default().with(app));
            let esperado: Vec<_> = todos
                .iter()
                .filter(|(t, a)| app_esperada(t, a.as_deref()) != Some(app))
                .cloned()
                .collect();
            assert_eq!(pares_de(&filtrado), esperado, "{}", app.name());
            // Sin acciones no queda herramienta (también `run_command`, que no lleva `action`).
            let nombres: Vec<_> = filtrado.iter().map(|t| t.name.as_str()).collect();
            let quitada = match app {
                App::Terminal => Some("run_command"),
                App::ClaudeCode => Some("claude_code"),
                App::Calendar => Some("calendar"),
                App::Gmail => Some("gmail"),
                App::Drive => Some("drive"),
                _ => None,
            };
            if let Some(tool) = quitada {
                assert!(!nombres.contains(&tool), "{}: {nombres:?}", app.name());
            }
            if quitada.is_none() {
                assert_eq!(nombres.len(), specs().len(), "{}", app.name());
            }
        }
    }

    #[test]
    fn con_todo_apagado_solo_queda_el_nucleo() {
        let nucleo: Vec<_> = pares_de_specs()
            .into_iter()
            .filter(|(t, a)| app_esperada(t, a.as_deref()).is_none())
            .collect();
        assert!(!nucleo.is_empty());
        let lista = specs_for(AppsOff::ALL);
        assert_eq!(pares_de(&lista), nucleo);
        let nombres: Vec<_> = lista.iter().map(|t| t.name.as_str()).collect();
        for fuera in ["run_command", "claude_code", "calendar", "gmail", "drive"] {
            assert!(!nombres.contains(&fuera), "{nombres:?}");
        }
        for dentro in ["fs", "notes", "desktop", "system"] {
            assert!(nombres.contains(&dentro), "{nombres:?}");
        }
        // Y YouTube sale con Música, sin tocar el resto de `desktop`.
        let sin_musica = pares_de(&specs_for(AppsOff::default().with(App::Music)));
        assert!(!sin_musica.contains(&("desktop".to_string(), Some("youtube".to_string()))));
        assert!(sin_musica.contains(&("desktop".to_string(), Some("open_url".to_string()))));
    }

    #[test]
    fn cada_accion_de_specs_se_analiza_con_sus_argumentos_minimos() {
        for c in cases() {
            assert_eq!(
                parse(c.tool, &c.wire()),
                Ok(c.expected.clone()),
                "{}",
                c.label()
            );
        }
    }

    /// Claves que lee la acción de la fila: sus obligatorias, `action` y las opcionales de `notes.add`.
    fn leidas(c: &Case) -> Vec<String> {
        let mut v = c.required();
        if c.tool == "notes" && c.action == Some("add") {
            v.extend(["remind_at".to_string(), "about_user".to_string()]);
        }
        if c.tool == "gmail" && c.action == Some("send") {
            v.push("cc".to_string());
        }
        v
    }

    /// Propiedades del esquema de la herramienta que la acción de la fila no lee.
    fn sobrantes_del_esquema(c: &Case) -> Vec<String> {
        let leidas = leidas(c);
        props(&find_spec(c.tool))
            .keys()
            .filter(|k| *k != "action" && !leidas.contains(k))
            .cloned()
            .collect()
    }

    /// MA-01 (error 17): una clave con valor que la acción no lee es un error y no se ejecuta nada.
    #[test]
    fn las_claves_de_mas_dan_error_salvo_en_run_command() {
        for c in cases() {
            let mut v = c.wire();
            v["zzz"] = json!({ "a": [1, 2] });
            if c.tool == "run_command" {
                assert_eq!(parse(c.tool, &v), Ok(c.expected.clone()), "{}", c.label());
                continue;
            }
            let msg = err_of(c.tool, &v);
            let esperado = format!("`zzz` no vale para {}; no se ejecutó. Valen:", c.label());
            assert!(msg.contains(&esperado), "{}: {msg}", c.label());
            for k in leidas(&c).into_iter().chain(["action".to_string()]) {
                assert!(msg.contains(&k), "{} no lista `{k}`: {msg}", c.label());
            }
        }
    }

    #[test]
    fn una_propiedad_del_esquema_que_la_accion_no_lee_da_error() {
        let mut probadas = 0;
        for c in cases().into_iter().filter(|c| c.tool != "run_command") {
            for k in sobrantes_del_esquema(&c) {
                // `true` cuenta como presente: solo `false` es «sin valor».
                for valor in [json!("x"), json!(true)] {
                    let mut v = c.wire();
                    v[&k] = valor;
                    let msg = err_of(c.tool, &v);
                    let esperado = format!("`{k}` no vale para {}; no se ejecutó", c.label());
                    assert!(msg.contains(&esperado), "{}: {msg}", c.label());
                }
                probadas += 1;
            }
        }
        assert!(probadas >= 50, "solo {probadas} propiedades probadas");
    }

    /// La clave sobrante la elige el modelo: vuelve sin control ni bidi y recortada.
    #[test]
    fn la_clave_sobrante_se_muestra_sin_control_ni_bidi() {
        let msg = err_of(
            "desktop",
            &json!({ "action": "media_status", "a\u{202e}\n": "x" }),
        );
        assert!(
            msg.starts_with("`a\u{FFFD}\u{FFFD}` no vale para desktop.media_status"),
            "{msg:?}"
        );
        assert!(!msg.chars().any(is_control_or_bidi), "{msg:?}");
    }

    #[test]
    fn una_clave_sobrante_larga_se_corta_a_40_caracteres() {
        let key = "k".repeat(200);
        let msg = err_of("desktop", &json!({ "action": "media_status", key: "x" }));
        let shown = format!("`{}…` no vale para desktop.media_status", "k".repeat(40));
        assert!(msg.starts_with(&shown), "{msg}");
        assert!(!msg.contains(&"k".repeat(41)), "{msg}");
    }

    #[test]
    fn una_clave_de_mas_vacia_cuenta_como_ausente() {
        for c in cases().into_iter().filter(|c| c.tool != "run_command") {
            for k in sobrantes_del_esquema(&c)
                .into_iter()
                .chain(["zzz".to_string()])
            {
                for vacio in [Value::Null, json!(""), json!(false)] {
                    let mut v = c.wire();
                    v[&k] = vacio.clone();
                    assert_eq!(
                        parse(c.tool, &v),
                        Ok(c.expected.clone()),
                        "{} con {k}={vacio}",
                        c.label()
                    );
                }
            }
        }
    }

    #[test]
    fn en_las_claves_que_la_accion_lee_lo_vacio_sigue_valiendo() {
        let w = parse(
            "fs",
            &json!({ "action": "write", "path": "/srv/a", "content": "" }),
        );
        assert_eq!(w, Ok(Action::Fs(FsAction::write(pb("/srv/a"), ""))));
        let n = parse(
            "notes",
            &json!({ "action": "add", "title": "t", "body": "" }),
        );
        assert!(
            matches!(n, Ok(Action::Notes(NoteAction::Add { .. }))),
            "{n:?}"
        );
        let l = parse("notes", &json!({ "action": "list", "about_user": false }));
        assert_eq!(l, Ok(Action::Notes(NoteAction::List)));
        for q in [Value::Null, json!("")] {
            let m = parse("desktop", &json!({ "action": "media_play", "query": q }));
            assert_eq!(m, Ok(Action::Desktop(DesktopAction::MediaPlay)), "{q}");
        }
    }

    #[test]
    fn media_con_query_explica_que_solo_controla_el_reproductor() {
        for a in ["media_play", "media_pause", "media_next", "media_prev"] {
            let msg = err_of("desktop", &json!({ "action": a, "query": "salsa" }));
            assert!(
                msg.contains(&format!("`query` no vale para desktop.{a}; no se ejecutó")),
                "{a}: {msg}"
            );
            assert!(
                msg.contains("media_* solo controla lo que ya está en el reproductor"),
                "{a}: {msg}"
            );
            // MA-04: la pista dice qué usar para poner algo concreto.
            assert!(
                msg.contains("para poner algo concreto usa desktop youtube con query"),
                "{a}: {msg}"
            );
        }
        let msg = err_of(
            "desktop",
            &json!({ "action": "media_play", "query": "salsa" }),
        );
        assert!(
            msg.starts_with(
                "`query` no vale para desktop.media_play; no se ejecutó. Valen: action. \
                 media_* solo controla lo que ya está en el reproductor"
            ),
            "{msg}"
        );
        // media_status no lo dice: no es una orden.
        let msg = err_of(
            "desktop",
            &json!({ "action": "media_status", "query": "x" }),
        );
        assert!(!msg.contains("solo controla"), "{msg}");
        assert!(!msg.contains("desktop youtube"), "{msg}");
    }

    /// MA-04: `youtube` valida su consulta como `web_search` y no lee otras claves.
    #[test]
    fn youtube_acepta_500_caracteres_y_rechaza_501_vacio_control_bidi_y_claves_de_mas() {
        let yt = |q: Value| parse("desktop", &json!({ "action": "youtube", "query": q }));
        let ok = |q: &str| Ok(Action::Desktop(DesktopAction::Youtube { query: q.into() }));
        assert_eq!(yt(json!("a".repeat(500))), ok(&"a".repeat(500)));
        assert!(yt(json!("a".repeat(501))).is_err());
        for malo in ["", "   ", "a\nb", "a\u{202E}b"] {
            let msg = err_of("desktop", &json!({ "action": "youtube", "query": malo }));
            assert!(msg.contains("`query`"), "{malo:?}: {msg}");
        }
        assert!(yt(Value::Null).is_err());
        let msg = err_of(
            "desktop",
            &json!({ "action": "youtube", "query": "x", "path": "/srv/a" }),
        );
        assert!(
            msg.contains("`path` no vale para desktop.youtube; no se ejecutó"),
            "{msg}"
        );
    }

    #[test]
    fn un_parametro_obligatorio_que_falta_da_error_con_su_nombre() {
        let mut probadas = 0;
        for c in cases() {
            for k in c.required() {
                let mut v = c.wire();
                v.as_object_mut().expect("objeto").remove(&k);
                let msg = err_of(c.tool, &v);
                assert!(msg.contains("falta"), "{} sin {k}: {msg}", c.label());
                assert!(
                    msg.contains(&format!("`{k}`")),
                    "{} sin {k}: {msg}",
                    c.label()
                );
                probadas += 1;
            }
        }
        assert!(probadas >= 25, "solo {probadas} parámetros probados");
    }

    #[test]
    fn un_parametro_en_null_cuenta_como_ausente() {
        for c in cases() {
            for k in c.required() {
                let mut v = c.wire();
                v[&k] = Value::Null;
                let msg = err_of(c.tool, &v);
                assert!(msg.contains(&format!("`{k}`")), "{} {k}: {msg}", c.label());
            }
        }
    }

    #[test]
    fn un_tipo_equivocado_da_error_con_el_nombre_del_parametro() {
        for c in cases() {
            for k in c.required() {
                let malos = if c.args[&k].is_string() {
                    vec![json!(5), json!(true), json!(["x"]), json!({ "a": 1 })]
                } else {
                    vec![json!("5"), json!(true), json!(1.5), json!([5])]
                };
                for malo in malos {
                    let mut v = c.wire();
                    v[&k] = malo.clone();
                    let msg = err_of(c.tool, &v);
                    assert!(
                        msg.contains(&format!("`{k}`")),
                        "{} {k}={malo}: {msg}",
                        c.label()
                    );
                }
            }
        }
    }

    #[test]
    fn un_pid_que_no_es_un_entero_sin_signo_que_quepa_da_error() {
        for malo in [json!("5"), json!(-1), json!(4_294_967_296_u64), json!(1.5)] {
            let msg = err_of("system", &json!({ "action": "process_kill", "pid": malo }));
            assert!(msg.contains("`pid`"), "{malo}: {msg}");
        }
    }

    #[test]
    fn cero_y_cien_son_volumenes_validos_de_forma() {
        // El cero es un valor del modelo, no un valor por defecto.
        for v in [0_u8, 100] {
            assert_eq!(
                parse("system", &json!({ "action": "volume_set", "value": v })),
                Ok(Action::System(SystemAction::VolumeSet { value: v }))
            );
        }
    }

    #[test]
    fn un_volumen_negativo_o_que_no_cabe_en_u8_da_error() {
        for malo in [json!(-1), json!(256), json!(70_000), json!("50")] {
            let msg = err_of("system", &json!({ "action": "volume_set", "value": malo }));
            assert!(msg.contains("`value`"), "{malo}: {msg}");
        }
    }

    #[test]
    fn una_accion_inventada_una_herramienta_inventada_o_sin_action_dan_error() {
        for tool in [
            "fs",
            "desktop",
            "system",
            "claude_code",
            "notes",
            "calendar",
            "gmail",
            "drive",
        ] {
            let msg = err_of(tool, &json!({ "action": "inventada" }));
            assert!(
                msg.contains("inventada") || msg.contains("action"),
                "{tool}: {msg}"
            );
            assert!(
                msg.contains("`action`") || msg.contains("inventada"),
                "{tool}: {msg}"
            );
            err_of(tool, &json!({}));
            let msg = err_of(tool, &json!({ "action": 5 }));
            assert!(msg.contains("`action`"), "{tool}: {msg}");
            err_of(tool, &json!({ "action": null }));
            // Mayúsculas y espacios no se corrigen.
            err_of(tool, &json!({ "action": " Read " }));
        }
        err_of("rm_rf", &json!({ "action": "read", "path": "/srv/a" }));
        err_of("", &json!({}));
        err_of("FS", &json!({ "action": "read", "path": "/srv/a" }));
    }

    #[test]
    fn una_accion_de_otra_herramienta_da_error() {
        err_of("fs", &json!({ "action": "media_play" }));
        err_of("system", &json!({ "action": "read", "path": "/srv/a" }));
        err_of("notes", &json!({ "action": "today" }));
    }

    #[test]
    fn run_command_ignora_una_action_de_mas() {
        let r = parse(
            "run_command",
            &json!({ "action": "x", "command": "ls", "why": "ver" }),
        );
        assert!(matches!(r, Ok(Action::Command(_))), "{r:?}");
    }

    #[test]
    fn unos_argumentos_que_no_son_un_objeto_dan_error() {
        for malo in [Value::Null, json!([]), json!("fs"), json!(5), json!(true)] {
            for tool in ["run_command", "fs", "system", "calendar", "gmail", "drive"] {
                err_of(tool, &malo);
            }
        }
    }

    #[test]
    fn nunca_se_rellena_un_valor_por_defecto() {
        // Lo que faltaría es "" , 0 o la carpeta actual: tiene que ser un error, no una acción.
        let faltas = [
            ("run_command", json!({ "command": "ls" })),
            ("run_command", json!({ "why": "ver" })),
            ("fs", json!({ "action": "read" })),
            ("fs", json!({ "action": "write", "path": "/srv/a" })),
            ("fs", json!({ "action": "copy", "path": "/srv/a" })),
            ("system", json!({ "action": "process_kill" })),
            ("system", json!({ "action": "volume_set" })),
            ("claude_code", json!({ "action": "new" })),
            ("claude_code", json!({ "action": "list_sessions" })),
            (
                "claude_code",
                json!({ "action": "resume", "folder": "/srv/p" }),
            ),
            ("notes", json!({ "action": "add", "title": "t" })),
            ("notes", json!({ "action": "add", "body": "b" })),
            (
                "calendar",
                json!({ "action": "range", "from": "2026-01-01" }),
            ),
            // MC-02: ningún campo de `gmail.send` se rellena solo.
            (
                "gmail",
                json!({ "action": "send", "subject": "s", "body": "b" }),
            ),
            (
                "gmail",
                json!({ "action": "send", "to": ["a@b.com"], "body": "b" }),
            ),
            (
                "gmail",
                json!({ "action": "send", "to": ["a@b.com"], "subject": "s" }),
            ),
            // MC-03: `upload` sin ruta y `download` sin id o sin destino no se rellenan solos.
            ("drive", json!({ "action": "upload" })),
            ("drive", json!({ "action": "download", "id": "abc" })),
            (
                "drive",
                json!({ "action": "download", "path": "/srv/b.pdf" }),
            ),
        ];
        for (tool, args) in faltas {
            err_of(tool, &args);
        }
    }

    #[test]
    fn la_tilde_se_expande_contra_el_home_del_entorno() {
        let leer = |p: &str| parse("fs", &json!({ "action": "read", "path": p }));
        assert_eq!(leer("~"), Ok(Action::Fs(FsAction::Read { path: pb(HOME) })));
        assert_eq!(
            leer("~/"),
            Ok(Action::Fs(FsAction::Read { path: pb(HOME) }))
        );
        assert_eq!(
            leer("~/x"),
            Ok(Action::Fs(FsAction::Read {
                path: pb("/home/prueba/x")
            }))
        );
        assert_eq!(
            leer("~/a/b.txt"),
            Ok(Action::Fs(FsAction::Read {
                path: pb("/home/prueba/a/b.txt")
            }))
        );
        // Contra el home del entorno, no contra el HOME real.
        let otro = PolicyEnv {
            home: pb("/srv/otro"),
            config_dir: pb("/srv/otro").join(".config/dayana"),
            data_dir: pb("/srv/otro").join(".local/share/dayana"),
            ..penv()
        };
        assert_eq!(
            Action::parse("fs", &json!({ "action": "read", "path": "~/x" }), &otro),
            Ok(Action::Fs(FsAction::Read {
                path: pb("/srv/otro/x")
            }))
        );
    }

    #[test]
    fn la_tilde_se_expande_en_path_dest_wallpaper_y_folder() {
        assert_eq!(
            parse(
                "fs",
                &json!({ "action": "move", "path": "~/a", "dest": "~/b" })
            ),
            Ok(Action::Fs(FsAction::Move {
                path: pb("/home/prueba/a"),
                dest: pb("/home/prueba/b")
            }))
        );
        assert_eq!(
            parse(
                "desktop",
                &json!({ "action": "wallpaper", "path": "~/f.png" })
            ),
            Ok(Action::Desktop(DesktopAction::Wallpaper {
                path: pb("/home/prueba/f.png")
            }))
        );
        assert_eq!(
            parse(
                "desktop",
                &json!({ "action": "open_path", "path": "~/Descargas" })
            ),
            Ok(Action::Desktop(DesktopAction::OpenPath {
                path: pb("/home/prueba/Descargas")
            }))
        );
        assert_eq!(
            parse(
                "claude_code",
                &json!({ "action": "new", "folder": "~/Dayana" })
            ),
            Ok(Action::ClaudeCode(ClaudeAction::New {
                folder: FolderRef::Path(pb("/home/prueba/Dayana"))
            }))
        );
    }

    #[test]
    fn una_ruta_relativa_da_error_en_cada_parametro_de_ruta() {
        for malo in [
            "a.txt", "./a.txt", "../a.txt", "", "~otro/x", "~x", " /srv/a",
        ] {
            let m = err_of("fs", &json!({ "action": "read", "path": malo }));
            assert!(m.contains("`path`"), "{malo:?}: {m}");
            let m = err_of(
                "fs",
                &json!({ "action": "copy", "path": "/srv/a", "dest": malo }),
            );
            assert!(m.contains("`dest`"), "{malo:?}: {m}");
            err_of("desktop", &json!({ "action": "wallpaper", "path": malo }));
            // MA-03: `open_path` también exige una ruta absoluta.
            let m = err_of("desktop", &json!({ "action": "open_path", "path": malo }));
            assert!(m.contains("`path`"), "{malo:?}: {m}");
        }
    }

    #[test]
    fn about_user_vale_false_si_falta_y_se_respeta_si_esta() {
        let add = |extra: Value| {
            let mut v = json!({ "action": "add", "title": "t", "body": "b" });
            v.as_object_mut()
                .expect("objeto")
                .extend(extra.as_object().expect("objeto").clone());
            parse("notes", &v)
        };
        let nota = |remind_at: Option<&str>, about_user: bool| {
            Ok(Action::Notes(NoteAction::Add {
                title: "t".into(),
                body: "b".into(),
                remind_at: remind_at.map(str::to_string),
                about_user,
            }))
        };
        assert_eq!(add(json!({})), nota(None, false));
        assert_eq!(add(json!({ "about_user": false })), nota(None, false));
        assert_eq!(add(json!({ "about_user": true })), nota(None, true));
        // Presente pero con otro tipo no se ignora.
        for malo in [json!("yes"), json!(1), json!([true])] {
            let r = add(json!({ "about_user": malo }));
            assert!(r.is_err(), "{malo}: {r:?}");
        }
    }

    #[test]
    fn remind_at_es_opcional_pero_si_viene_debe_ser_texto() {
        let add = |remind: Value| {
            parse(
                "notes",
                &json!({ "action": "add", "title": "t", "body": "b", "remind_at": remind }),
            )
        };
        assert_eq!(
            add(json!("2026-12-01 09:30")),
            Ok(Action::Notes(NoteAction::Add {
                title: "t".into(),
                body: "b".into(),
                remind_at: Some("2026-12-01 09:30".into()),
                about_user: false,
            }))
        );
        for malo in [json!(5), json!(true), json!(["x"])] {
            let r = add(malo.clone());
            assert!(r.is_err(), "{malo}: {r:?}");
        }
    }

    #[test]
    fn el_texto_de_los_parametros_se_conserva_tal_cual() {
        // Unicode, emojis y caracteres de SQL o de shell: parse no los toca ni los rechaza.
        let raro = "ñandú 🦜 ' \"; DROP TABLE x; -- $(id) \n tab\t";
        assert_eq!(
            parse(
                "fs",
                &json!({ "action": "search", "path": "/srv/d", "query": raro })
            ),
            Ok(Action::Fs(FsAction::Search {
                path: pb("/srv/d"),
                query: raro.into()
            }))
        );
        assert_eq!(
            parse("run_command", &json!({ "command": raro, "why": raro })),
            Ok(Action::Command(CommandLine {
                command: raro.into(),
                why: raro.into()
            }))
        );
    }

    #[test]
    fn parse_no_toca_el_disco_ni_normaliza_las_rutas_absolutas() {
        // La ruta no existe y se devuelve igual; las rutas protegidas las mira `classify`.
        assert_eq!(
            parse(
                "fs",
                &json!({ "action": "read", "path": "/no/existe/../x" })
            ),
            Ok(Action::Fs(FsAction::Read {
                path: pb("/no/existe/../x")
            }))
        );
    }

    #[test]
    fn un_nombre_vacio_o_solo_con_espacios_da_error_y_un_contenido_vacio_no() {
        const IDENT: [&str; 7] = [
            "command",
            "why",
            "name",
            "session_id",
            "url",
            "query",
            "title",
        ];
        let mut probadas = 0;
        for c in cases() {
            for k in c.required() {
                let mut v = c.wire();
                if IDENT.contains(&k.as_str()) {
                    for vacio in ["", "  ", " \t\n "] {
                        v[&k] = json!(vacio);
                        let msg = err_of(c.tool, &v);
                        assert!(
                            msg.contains(&format!("`{k}`")),
                            "{} {k}={vacio:?}: {msg}",
                            c.label()
                        );
                    }
                    probadas += 1;
                } else if c.label() == "desktop.clipboard_write" {
                    // E9 de F2-U13: no hay nada que copiar.
                    v[&k] = json!("");
                    let msg = err_of(c.tool, &v);
                    assert!(msg.contains("`content`"), "{msg}");
                } else if k == "content" || k == "body" {
                    v[&k] = json!("");
                    assert!(parse(c.tool, &v).is_ok(), "{} {k} vacío", c.label());
                }
            }
        }
        // command, why, 5 name, session_id, url y 4 query, title.
        assert_eq!(probadas, 14);
    }

    #[test]
    fn una_ruta_con_nul_control_o_bidi_da_error() {
        for malo in [
            "/srv/a\0b",
            "/srv/a\nb",
            "~/a\u{1b}[31m",
            "/srv/\u{202E}gpj.sh",
            "/srv/a\u{2066}b",
        ] {
            for (tool, args, key) in [
                ("fs", json!({ "action": "read", "path": malo }), "path"),
                (
                    "fs",
                    json!({ "action": "copy", "path": "/srv/a", "dest": malo }),
                    "dest",
                ),
                (
                    "desktop",
                    json!({ "action": "wallpaper", "path": malo }),
                    "path",
                ),
                (
                    "desktop",
                    json!({ "action": "open_path", "path": malo }),
                    "path",
                ),
                (
                    "claude_code",
                    json!({ "action": "new", "folder": malo }),
                    "folder",
                ),
            ] {
                let msg = err_of(tool, &args);
                assert!(msg.contains(&format!("`{key}`")), "{malo:?}: {msg}");
            }
        }
    }

    #[test]
    fn un_contenido_de_write_de_mas_del_tope_da_error_y_el_tope_justo_no() {
        let write =
            |n: usize| json!({ "action": "write", "path": "/srv/a", "content": "a".repeat(n) });
        assert!(parse("fs", &write(fs::WRITE_CAP)).is_ok());
        let msg = err_of("fs", &write(fs::WRITE_CAP + 1));
        assert!(
            msg.contains("`content`") && msg.contains("256 KiB"),
            "{msg}"
        );
    }

    // ---- F2-U17: carpeta por ruta o por nombre, y session_id ----

    fn folder_of(action: &str, folder: &str) -> Result<FolderRef, String> {
        match parse(
            "claude_code",
            &json!({ "action": action, "folder": folder }),
        ) {
            Ok(Action::ClaudeCode(
                ClaudeAction::New { folder }
                | ClaudeAction::Continue { folder }
                | ClaudeAction::ListSessions { folder },
            )) => Ok(folder),
            other => Err(format!("{other:?}")),
        }
    }

    #[test]
    fn una_carpeta_que_empieza_por_barra_o_tilde_es_una_ruta() {
        for action in ["new", "continue", "list_sessions"] {
            assert_eq!(
                folder_of(action, "/srv/p"),
                Ok(FolderRef::Path(pb("/srv/p"))),
                "{action}"
            );
            assert_eq!(
                folder_of(action, "~/Dayana"),
                Ok(FolderRef::Path(pb("/home/prueba/Dayana"))),
                "{action}"
            );
            assert_eq!(
                folder_of(action, "~"),
                Ok(FolderRef::Path(pb(HOME))),
                "{action}"
            );
        }
    }

    #[test]
    fn una_carpeta_sin_barra_ni_tilde_es_un_nombre() {
        for name in [
            "Proyecto Dayana",
            "a.txt",
            "Diseño",
            ".oculta",
            "a..b",
            "🦜",
        ] {
            for action in ["new", "continue", "list_sessions"] {
                assert_eq!(
                    folder_of(action, name),
                    Ok(FolderRef::Name(name.into())),
                    "{action} {name:?}"
                );
            }
        }
        // 255 bytes caben; 256 no.
        assert!(folder_of("new", &"a".repeat(255)).is_ok());
    }

    #[test]
    fn un_nombre_de_carpeta_invalido_da_error_con_folder() {
        let largo = "a".repeat(256);
        for malo in [
            "",
            "  ",
            "\t",
            ".",
            "..",
            "a/b",
            "./a",
            "../a",
            " /srv/a",
            "a\nb",
            "a\0b",
            "a\u{1b}[31m",
            "a\u{202E}b",
            "a\u{2066}b",
            "~otro/x",
            "~x",
            &largo,
        ] {
            for action in ["new", "continue", "list_sessions"] {
                let msg = err_of("claude_code", &json!({ "action": action, "folder": malo }));
                assert!(msg.contains("`folder`"), "{action} {malo:?}: {msg}");
            }
        }
    }

    #[test]
    fn resume_exige_un_session_id_con_forma_de_uuid() {
        let resume = |id: &str| {
            parse(
                "claude_code",
                &json!({ "action": "resume", "folder": "/srv/p", "session_id": id }),
            )
        };
        assert!(resume(UUID).is_ok());
        for malo in [
            "abc",
            "--help",
            "-b9e5a52-7c1d-4f4e-9a3b-1c2d3e4f5a6b",
            "0b9e5a52-7c1d-4f4e-9a3b-1c2d3e4f5a6",
            "0b9e5a52-7c1d-4f4e-9a3b-1c2d3e4f5a6bb",
            "0b9e5a52-7c1d-4f4e-9a3b-1c2d3e4f5a6g",
            "0b9e5a52-7c1d-4f4e-9a3b-1c2d3e4f5a6b\n",
            " 0b9e5a52-7c1d-4f4e-9a3b-1c2d3e4f5a6b",
            "../0b9e5a52-7c1d-4f4e-9a3b-1c2d3e4f5a6b",
        ] {
            let msg = resume(malo).expect_err(malo).message().to_string();
            assert!(msg.contains("`session_id`"), "{malo:?}: {msg}");
        }
    }

    #[test]
    fn list_sessions_sin_folder_da_error() {
        let msg = err_of("claude_code", &json!({ "action": "list_sessions" }));
        assert!(msg.contains("`folder`"), "{msg}");
        err_of(
            "claude_code",
            &json!({ "action": "list_sessions", "folder": null }),
        );
    }

    // ---- F2-U18: notas (N3, N5) ----

    fn add_note(extra: Value) -> Result<Action, ToolError> {
        let mut v = json!({ "action": "add", "title": "t", "body": "b" });
        v.as_object_mut()
            .expect("objeto")
            .extend(extra.as_object().expect("objeto").clone());
        parse("notes", &v)
    }

    #[test]
    fn remind_at_exige_el_formato_exacto() {
        for malo in [
            "2026-12-01",
            "2026-12-01T09:30",
            "2026-12-01 09:30:00",
            "2026-12-01 09:30Z",
            "2026-12-1 9:30",
            "2026-12-01  09:30",
            " 2026-12-01 09:30",
            "2026-12-01 09:30 ",
            "26-12-01 09:30",
            "2026/12/01 09:30",
            "2026-12-01 9h30",
            "mañana a las 9",
            "2026-1２-01 09:30",
            "",
        ] {
            let msg = err_of(
                "notes",
                &json!({ "action": "add", "title": "t", "body": "b", "remind_at": malo }),
            );
            assert!(msg.contains("`remind_at`"), "{malo:?}: {msg}");
        }
    }

    #[test]
    fn remind_at_exige_una_fecha_de_calendario_y_una_hora_validas() {
        for malo in [
            "2026-02-30 10:00",
            "2026-02-29 10:00", // 2026 no es bisiesto
            "2026-13-01 10:00",
            "2026-00-10 10:00",
            "2026-04-31 10:00",
            "2026-12-00 10:00",
            "2026-12-32 10:00",
            "2100-02-29 10:00", // 2100 no es bisiesto
            "2026-12-01 24:00",
            "2026-12-01 10:60",
            "2026-12-01 25:00",
        ] {
            let msg = err_of(
                "notes",
                &json!({ "action": "add", "title": "t", "body": "b", "remind_at": malo }),
            );
            assert!(msg.contains("`remind_at`"), "{malo:?}: {msg}");
        }
    }

    #[test]
    fn remind_at_acepta_las_fechas_validas_incluidos_los_bisiestos() {
        for bueno in [
            "2028-02-29 10:00", // bisiesto
            "2000-02-29 10:00", // múltiplo de 400
            "2026-12-31 23:59",
            "2026-01-01 00:00",
            "2026-04-30 12:00",
            "2099-06-01 09:30",
        ] {
            let r = add_note(json!({ "remind_at": bueno }));
            assert_eq!(
                r,
                Ok(Action::Notes(NoteAction::Add {
                    title: "t".into(),
                    body: "b".into(),
                    remind_at: Some(bueno.into()),
                    about_user: false,
                })),
                "{bueno}"
            );
        }
    }

    #[test]
    fn los_topes_de_title_body_y_query_cuentan_caracteres() {
        // (parámetro, tope): justo el tope pasa y uno más da error; los caracteres de varios bytes
        // cuentan una vez.
        for (key, max) in [("title", 120), ("body", 4000), ("query", 200)] {
            let build = |text: String| match key {
                "query" => parse("notes", &json!({ "action": "search", "query": text })),
                _ => add_note(json!({ key: text })),
            };
            for ch in ["a", "ñ", "😀"] {
                assert!(build(ch.repeat(max)).is_ok(), "{key} con {max} × {ch}");
                let msg = match build(ch.repeat(max + 1)) {
                    Err(e) => e.message().to_owned(),
                    Ok(a) => panic!("{key} con {} × {ch} debía dar error: {a:?}", max + 1),
                };
                assert!(msg.contains(&format!("`{key}`")), "{msg}");
            }
        }
    }

    #[test]
    fn el_nul_se_rechaza_en_title_body_y_query() {
        for malo in ["a\0b", "\0"] {
            for extra in [json!({ "title": malo }), json!({ "body": malo })] {
                let r = add_note(extra.clone());
                assert!(r.is_err(), "{extra}: {r:?}");
            }
            let r = parse("notes", &json!({ "action": "search", "query": malo }));
            assert!(r.is_err(), "query {malo:?}: {r:?}");
        }
    }

    #[test]
    fn el_texto_de_las_notas_se_guarda_tal_cual_con_saltos_y_control() {
        // El saneado se hace al mostrar, no al analizar (N5).
        let raro = "línea 1\nlínea 2\t😀 \u{202e}fin";
        assert_eq!(
            add_note(json!({ "title": raro, "body": raro })),
            Ok(Action::Notes(NoteAction::Add {
                title: raro.into(),
                body: raro.into(),
                remind_at: None,
                about_user: false,
            }))
        );
    }

    #[test]
    fn el_cuerpo_puede_ser_vacio_pero_el_titulo_y_la_busqueda_no() {
        assert!(add_note(json!({ "body": "" })).is_ok());
        assert!(add_note(json!({ "title": "  " })).is_err());
        assert!(parse("notes", &json!({ "action": "search", "query": "  " })).is_err());
    }
    // ---- F2-U13: escritorio ----

    fn desktop(args: Value) -> Result<Action, ToolError> {
        parse("desktop", &args)
    }

    fn open_url_of(url: &str) -> Result<Action, ToolError> {
        desktop(json!({ "action": "open_url", "url": url }))
    }

    #[test]
    fn open_url_guarda_la_forma_normalizada() {
        assert_eq!(
            open_url_of("HTTPS://Ejemplo.COM"),
            Ok(Action::Desktop(DesktopAction::OpenUrl {
                url: "https://ejemplo.com/".into()
            }))
        );
    }

    #[test]
    fn open_url_rechaza_lo_que_no_es_http_con_host_y_sin_credenciales() {
        for malo in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "data:text/html,hola",
            "http://u:p@x.com/",
            "http://u@x.com/",
            "https://",
            "https://x.com/\u{1b}[31m",
            "https://x.com/\n",
            "https://x.com/\u{202E}gpj",
            "https://x.com/\u{2067}",
        ] {
            let msg = err_of("desktop", &json!({ "action": "open_url", "url": malo }));
            assert!(msg.contains("`url`"), "{malo:?}: {msg}");
        }
    }

    #[test]
    fn open_url_acepta_2048_caracteres_y_rechaza_2049() {
        let prefix = "https://example.com/";
        let url = |n: usize| format!("{prefix}{}", "a".repeat(n - prefix.len()));
        assert!(open_url_of(&url(2_048)).is_ok());
        let msg = err_of(
            "desktop",
            &json!({ "action": "open_url", "url": url(2_049) }),
        );
        assert!(msg.contains("`url`"), "{msg}");
    }

    #[test]
    fn web_search_acepta_500_caracteres_y_rechaza_501_control_y_bidi() {
        let search = |q: &str| desktop(json!({ "action": "web_search", "query": q }));
        assert_eq!(
            search("ñ & ?"),
            Ok(Action::Desktop(DesktopAction::WebSearch {
                query: "ñ & ?".into()
            }))
        );
        assert!(search(&"q".repeat(500)).is_ok());
        for malo in [
            "q".repeat(501),
            "a\nb".to_owned(),
            "a\u{1b}[0m".to_owned(),
            "a\0b".to_owned(),
            "a\u{202E}b".to_owned(),
        ] {
            let msg = err_of("desktop", &json!({ "action": "web_search", "query": malo }));
            assert!(msg.contains("`query`"), "{malo:?}: {msg}");
        }
    }

    #[test]
    fn clipboard_write_rechaza_vacio_nul_y_mas_de_64_kib_y_acepta_el_tope() {
        let write = |c: &str| desktop(json!({ "action": "clipboard_write", "content": c }));
        assert_eq!(
            write("línea 1\nlínea 2\t👍"),
            Ok(Action::Desktop(DesktopAction::ClipboardWrite {
                content: "línea 1\nlínea 2\t👍".into()
            }))
        );
        assert!(write(&"a".repeat(64 * 1024)).is_ok());
        for malo in ["".to_owned(), "a\0b".to_owned(), "a".repeat(64 * 1024 + 1)] {
            let msg = err_of(
                "desktop",
                &json!({ "action": "clipboard_write", "content": malo }),
            );
            assert!(msg.contains("`content`"), "{}: {msg}", malo.len());
        }
    }

    #[test]
    fn open_app_rechaza_control_y_bidi_en_name() {
        for action in ["open_app", "close_app"] {
            for malo in ["fire\nfox", "fire\u{1b}fox", "fire\0fox", "fire\u{202E}fox"] {
                let msg = err_of("desktop", &json!({ "action": action, "name": malo }));
                assert!(msg.contains("`name`"), "{action} {malo:?}: {msg}");
            }
        }
        // `close_app` va a la isla por D-Bus: también con tope de largo (M5 de la G2 de F4-U04).
        let largo = "a".repeat(desktop::MAX_APP_NAME + 1);
        let msg = err_of("desktop", &json!({ "action": "close_app", "name": largo }));
        assert!(msg.contains("`name`"), "{msg}");
        let justo = "a".repeat(desktop::MAX_APP_NAME);
        assert_eq!(
            desktop(json!({ "action": "close_app", "name": justo.clone() })),
            Ok(Action::Desktop(DesktopAction::CloseApp { name: justo }))
        );
        // Un nombre que empieza por `-` no llega a un argv: solo se busca (E12).
        assert_eq!(
            desktop(json!({ "action": "open_app", "name": "-n" })),
            Ok(Action::Desktop(DesktopAction::OpenApp {
                name: "-n".into()
            }))
        );
    }

    // ---- G2 de F2 (R M1): «para» no espera a un hilo colgado ----

    #[tokio::test]
    async fn blocking_deja_de_esperar_al_cancelar_y_respeta_la_espera_pedida() {
        // Un hilo que no acaba hasta que se le suelte: como un `stat` sobre un FUSE colgado.
        for grace in [Duration::ZERO, Duration::from_millis(100)] {
            let (tx, rx) = std::sync::mpsc::channel::<()>();
            let cancel = CancellationToken::new();
            let job = blocking(move || rx.recv(), &cancel, grace);
            let started = std::time::Instant::now();
            let (out, ()) = tokio::join!(job, async {
                tokio::time::sleep(Duration::from_millis(20)).await;
                cancel.cancel();
            });
            let waited = started.elapsed();
            // Se suelta después: el runtime no acaba con el hilo ocupado.
            tx.send(()).expect("soltar el hilo");
            assert!(matches!(out, Err(Halted::Cancelled)), "{grace:?}: {out:?}");
            assert!(waited >= grace, "{grace:?}: esperó {waited:?}");
            assert!(
                waited < Duration::from_secs(5),
                "{grace:?}: esperó {waited:?}"
            );
        }
    }

    #[tokio::test]
    async fn blocking_da_el_resultado_si_acaba_y_no_lanza_nada_ya_cancelado() {
        let cancel = CancellationToken::new();
        assert!(matches!(
            blocking(|| 7, &cancel, Duration::ZERO).await,
            Ok(7)
        ));
        // Sin carrera (G2 de F2, PT N-1): si el trabajo se lanzara, enviaría por `tx` en su hilo y
        // `recv_timeout` lo vería (o vencería). Sin lanzarse, `blocking` lo suelta al volver, y con él
        // `tx`: el canal ya está desconectado y no hay que esperar a ningún hilo.
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        cancel.cancel();
        let out = blocking(move || tx.send(()), &cancel, Duration::ZERO).await;
        assert!(matches!(out, Err(Halted::Cancelled)), "{out:?}");
        assert_eq!(
            rx.recv_timeout(Duration::from_millis(200)),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected),
            "no debía lanzarse"
        );
        let broken = blocking(
            || -> u8 { panic!("pánico de prueba") },
            &CancellationToken::new(),
            Duration::ZERO,
        )
        .await;
        assert!(matches!(broken, Err(Halted::Failed(_))), "{broken:?}");
    }
}
