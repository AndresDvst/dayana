//! Las herramientas que se ofrecen al modelo y la app de cada acción.

use super::Action;
use super::actions::{DesktopAction, SystemAction};
use dayana_common::config::{App, AppsOff};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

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
pub(super) fn app_of(a: &Action) -> Option<App> {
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
pub(super) fn spec_app(tool: &str, action: Option<&str>) -> Option<App> {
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

/// Descripción de `run_command`. En Windows no hay `~` ni `fs write` (se rechaza), pero sí `sudo` con su ventana;
/// la línea se parte por espacios y no admite comillas (`plan_for`), así que las rutas con espacios no pasan (#133).
pub(super) fn run_command_description(windows: bool) -> &'static str {
    if windows {
        "Lectura directa; lo demás pide aprobación; lo prohibido se deniega. Admin: `sudo programa args` (nombre suelto, sin intérpretes; ventana y UAC). Sin comillas: rutas con espacios no."
    } else {
        "Lectura directa; lo demás pide aprobación; lo prohibido se deniega. En ~ crea o borra con fs write o fs trash."
    }
}

/// Las 7 herramientas que se ofrecen al modelo (arquitectura §7).
// Una `action` por herramienta en vez de una herramienta por acción: ahorra tokens (R-9). Como las
// propiedades de todas las acciones van mezcladas, la descripción dice qué claves lee cada una
// (`acciones: claves · …`, `?` en las opcionales; AR-04): DeepSeek mezclaba `query` con `content`.
// shortcut: solo fs, notes y gmail llevan claves por acción (las de los fallos de la G3), extenderlo a las demás si la sonda u otra G3 muestra el mismo fallo
pub fn specs() -> Vec<ToolSpec> {
    let text = json!({ "type": "string" });
    let int = json!({ "type": "integer" });
    vec![
        spec(
            "run_command",
            run_command_description(cfg!(windows)),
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
            "Archivos. search: path, query · read, list, mkdir, trash: path · move, copy: path, dest · write: path, content",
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
            "Notas y recordatorios. add: title, body?, remind_at?, about_user? · list · search: query",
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
            "Gmail. send, draft: to, cc?, subject, body · list: query? · read: id · reply: id, body",
            json!({
                "type": "object",
                "properties": {
                    "action": action(&["send", "list", "read", "reply", "draft"]),
                    "to": { "type": "array", "items": { "type": "string" }, "description": "lista de correos" },
                    "cc": { "type": "array", "items": { "type": "string" } },
                    "subject": text,
                    "body": text,
                    "query": text,
                    "id": text,
                },
                "required": ["action"],
            }),
        ),
        spec(
            "drive",
            "Drive: listar, subir, bajar id a path (Docs en PDF), renombrar id a name, mover id a folder_id, papelera id, compartir.",
            json!({
                "type": "object",
                "properties": {
                    "action": action(&["list", "upload", "download", "rename", "move", "trash", "share"]),
                    "query": text,
                    "folder_id": text,
                    "path": text,
                    "id": text,
                    "name": text,
                    "email": text,
                    "role": action(&["reader", "commenter", "writer"]),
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
