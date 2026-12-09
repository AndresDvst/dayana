//! Análisis de los argumentos que manda el modelo: `Action::parse` y sus ayudantes.

use super::actions::{
    CalendarAction, ClaudeAction, CommandLine, DesktopAction, FolderRef, FsAction, NoteAction,
    SystemAction, ToolError,
};
use super::validate::{
    MAX_APP_NAME, is_app_name, is_clipboard_text, is_folder_name, is_query, is_session_id,
    normalize_url,
};
use super::{Action, UNKNOWN_TOOL, drive, fs, mail};
use crate::policy::risk::PolicyEnv;
use dayana_common::is_control_or_bidi;
use serde_json::Value;
use std::cell::RefCell;
use std::path::{Path, PathBuf};

impl Action {
    /// Analiza los argumentos que manda el modelo (`tool` y `args`), sin tocar el disco.
    ///
    /// Exige los parámetros obligatorios con tipos estrictos, no rellena ningún valor por defecto y
    /// expande `~` y `~/` contra `env.home`. Una ruta relativa es un error. En `notes.add`,
    /// `about_user` vale `false` y `body` vale vacío si faltan. Una clave con valor que la acción
    /// no lee es un error (ADR-38), salvo en `run_command`, al que los modelos le mandan `action`.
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
            _ => return Err(ToolError(UNKNOWN_TOOL.into())),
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

/// `null`, `""` y `false` cuentan como ausentes, porque hay modelos que rellenan todo el esquema.
fn has_value(v: &Value) -> bool {
    !matches!(v, Value::Null | Value::Bool(false)) && v.as_str() != Some("")
}

/// La clave la eligió el modelo: sin control ni bidi, y corta, porque vuelve a él y al registro.
fn shown_key(key: &str) -> String {
    let mut shown: String = key
        .chars()
        .take(SHOWN_KEY_MAX)
        .map(|c| if is_control_or_bidi(c) { '\u{FFFD}' } else { c })
        .collect();
    if key.chars().nth(SHOWN_KEY_MAX).is_some() {
        shown.push('…');
    }
    shown
}

/// Argumentos de una llamada; `ctx` («fs.read») va en cada texto de error.
pub(super) struct Args<'a> {
    map: &'a serde_json::Map<String, Value>,
    tool: &'a str,
    pub(super) ctx: String,
    home: &'a Path,
    /// Las claves que consultó el analizador, en orden: lo que no está aquí sobra (ADR-38).
    read: RefCell<Vec<String>>,
}

impl Args<'_> {
    /// Apunta `key` como leída y la busca en el mapa.
    pub(super) fn lookup(&self, key: &str) -> Option<&Value> {
        let mut read = self.read.borrow_mut();
        if !read.iter().any(|k| k == key) {
            read.push(key.to_owned());
        }
        self.map.get(key)
    }

    /// Una clave que la acción no leyó y trae valor es un error: el modelo cree que la usó (error 17).
    /// `null`, `""` y `false` cuentan como ausentes, porque hay modelos que rellenan todo el esquema.
    pub(super) fn reject_unread(&self) -> Result<(), ToolError> {
        let read = self.read.borrow();
        let extra = self
            .map
            .iter()
            .find(|(k, v)| !read.contains(k) && has_value(v));
        let Some((key, _)) = extra else {
            return Ok(());
        };
        let shown = shown_key(key);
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
    pub(super) fn get(&self, key: &str) -> Result<&Value, ToolError> {
        match self.lookup(key) {
            None | Some(Value::Null) => Err(self.missing(key)),
            Some(v) => Ok(v),
        }
    }

    /// Falta `key`: el error nombra las claves que sí llegaron (solo nombres, nunca valores) y, en las
    /// acciones donde el modelo se confunde de clave (AR-04), dónde va cada cosa.
    fn missing(&self, key: &str) -> ToolError {
        let arrived: Vec<String> = self
            .map
            .iter()
            .filter(|(_, v)| has_value(v))
            .map(|(k, _)| shown_key(k))
            .collect();
        let mut msg = format!("falta `{key}` para {}", self.ctx);
        if !arrived.is_empty() {
            msg.push_str(&format!("; llegaron: {}", arrived.join(", ")));
        }
        let hint = match self.ctx.as_str() {
            "fs.write" => Some("El texto va en `content`, no en otra clave"),
            "notes.add" => Some("La nota va en `title` (título); el texto, si lo hay, en `body`"),
            "gmail.send" | "gmail.draft" => {
                Some("El asunto va en `subject` y el texto del correo en `body`")
            }
            _ => None,
        };
        if let Some(hint) = hint {
            msg.push_str(". ");
            msg.push_str(hint);
        }
        ToolError(msg)
    }

    pub(super) fn wrong(&self, key: &str, what: &str) -> ToolError {
        ToolError(format!("`{key}` debe ser {what} para {}", self.ctx))
    }

    pub(super) fn unknown(&self) -> ToolError {
        ToolError(format!("`action` desconocida para {}", self.tool))
    }

    pub(super) fn text(&self, key: &str) -> Result<String, ToolError> {
        self.get(key)?
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| self.wrong(key, "un texto"))
    }

    /// Un texto que nombra algo (un comando, una app, una url): vacío o solo con espacios es un error.
    pub(super) fn ident(&self, key: &str) -> Result<String, ToolError> {
        let t = self.text(key)?;
        if t.trim().is_empty() {
            Err(self.wrong(key, "un texto no vacío"))
        } else {
            Ok(t)
        }
    }

    /// Entero sin signo que quepa en `T`; `"5"`, `1.5` o `-1` no se convierten.
    pub(super) fn int<T: TryFrom<u64>>(&self, key: &str) -> Result<T, ToolError> {
        let wrong = || self.wrong(key, "un entero no negativo y en rango");
        let n = self.get(key)?.as_u64().ok_or_else(wrong)?;
        T::try_from(n).map_err(|_| wrong())
    }

    /// Ruta absoluta; `~` y `~/…` se expanden contra el `home` del entorno. No toca el disco ni
    /// normaliza `..`: eso lo resuelve `policy::paths` al clasificar.
    pub(super) fn path(&self, key: &str) -> Result<PathBuf, ToolError> {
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
    pub(super) fn folder(&self, key: &str) -> Result<FolderRef, ToolError> {
        let text = self.text(key)?;
        // En Windows, `C:\x` o `\\srv\x` son rutas: un nombre no lleva `\` ni `:`.
        if text.starts_with(['/', '~']) || cfg!(windows) && text.contains(['\\', ':']) {
            return self.path(key).map(FolderRef::Path);
        }
        if is_folder_name(&text) {
            Ok(FolderRef::Name(text))
        } else {
            Err(self.wrong(key, "una ruta absoluta o el nombre de una carpeta"))
        }
    }

    pub(super) fn opt_text(&self, key: &str) -> Result<Option<String>, ToolError> {
        match self.lookup(key) {
            None | Some(Value::Null) => Ok(None),
            Some(_) => self.text(key).map(Some),
        }
    }

    /// El texto de una nota con su tope en caracteres y sin `\0` (se guarda tal cual; se sanea al mostrar).
    pub(super) fn capped(&self, key: &str, text: String, max: usize) -> Result<String, ToolError> {
        if text.contains('\0') || text.chars().count() > max {
            return Err(self.wrong(
                key,
                &format!("un texto sin \\0 de {max} caracteres o menos"),
            ));
        }
        Ok(text)
    }

    /// Un booleano opcional que falta vale `false`: no oculta ningún fallo (decisión de U01).
    pub(super) fn flag(&self, key: &str) -> Result<bool, ToolError> {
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
            url: normalize_url(&a.ident("url")?).map_err(|expected| a.wrong("url", expected))?,
        },
        "web_search" | "youtube" => {
            let query = a.ident("query")?;
            if !is_query(&query) {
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
            if !is_app_name(&name) {
                return Err(a.wrong("name", "un texto sin caracteres de control ni bidi"));
            }
            DesktopAction::OpenApp { name }
        }
        // Va a la isla en `CloseAppRequested` (F4-U04): la misma regla que `open_app`. Un `\0` ni
        // siquiera cabría en una cadena de D-Bus.
        "close_app" => {
            let name = a.ident("name")?;
            if !is_app_name(&name) {
                return Err(a.wrong("name", "un texto sin caracteres de control ni bidi"));
            }
            if name.chars().count() > MAX_APP_NAME {
                return Err(a.wrong("name", "un nombre de app de 100 caracteres como mucho"));
            }
            DesktopAction::CloseApp { name }
        }
        "list_apps" => DesktopAction::ListApps,
        "clipboard_read" => DesktopAction::ClipboardRead,
        "clipboard_write" => {
            let content = a.text("content")?;
            if !is_clipboard_text(&content) {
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
            if !is_session_id(&session_id) {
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
                // Sin `body` la nota es solo su título (AR-04): vacío es el valor, no un fallo oculto.
                body: a.capped(
                    "body",
                    a.opt_text("body")?.unwrap_or_default(),
                    NOTE_BODY_MAX,
                )?,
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
pub(super) const NOTE_TITLE_MAX: usize = 120;
pub(super) const NOTE_BODY_MAX: usize = 4000;
pub(super) const NOTE_QUERY_MAX: usize = 200;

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
