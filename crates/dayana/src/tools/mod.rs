//! Herramientas que el agente ofrece al modelo.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::PathBuf;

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
}

/// `run_command`; el análisis con `shlex` llega en F2-U06.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandLine {
    pub command: String,
    pub why: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FsAction {
    Search { path: PathBuf, query: String },
    Read { path: PathBuf },
    List { path: PathBuf },
    Mkdir { path: PathBuf },
    Move { path: PathBuf, dest: PathBuf },
    Copy { path: PathBuf, dest: PathBuf },
    Write { path: PathBuf, content: String },
    Trash { path: PathBuf },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesktopAction {
    Wallpaper { path: PathBuf },
    OpenUrl { url: String },
    WebSearch { query: String },
    MediaPlay,
    MediaPause,
    MediaNext,
    MediaPrev,
    MediaStatus,
    OpenApp { name: String },
    CloseApp { name: String },
    ListApps,
    ClipboardRead,
    ClipboardWrite { content: String },
    Screenshot,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SystemAction {
    VolumeUp,
    VolumeDown,
    /// Porcentaje 0..=100 (lo valida `parse`).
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
    New { folder: PathBuf },
    Continue { folder: PathBuf },
    Resume { folder: PathBuf, session_id: String },
    ListSessions,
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

/// Las 7 herramientas que se ofrecen al modelo (arquitectura §7).
// Una `action` por herramienta en vez de una herramienta por acción: ahorra tokens (R-9).
pub fn specs() -> Vec<ToolSpec> {
    let text = json!({ "type": "string" });
    let int = json!({ "type": "integer" });
    vec![
        spec(
            "run_command",
            "Ejecuta un comando en el PC; si no es de solo lectura, pide aprobación. Sin contraseñas: sudo la pide el sistema.",
            json!({
                "type": "object",
                "properties": {
                    "command": text,
                    "why": { "type": "string", "description": "Para qué sirve; se muestra al usuario si hay que aprobarlo" },
                },
                "required": ["command", "why"],
            }),
        ),
        spec(
            "fs",
            "Archivos en path: buscar (query), leer, listar, crear carpeta, mover o copiar a dest, escribir content, a la papelera.",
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
            "Escritorio: fondo (path), abrir url, buscar en la web (query), música, apps por name, portapapeles (content), captura.",
            json!({
                "type": "object",
                "properties": {
                    "action": action(&[
                        "wallpaper", "open_url", "web_search", "media_play", "media_pause",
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
            "Sistema: volumen, micrófono, Wi-Fi, Bluetooth, bloquear, suspender, apagar, reiniciar, cerrar sesión, procesos, batería.",
            json!({
                "type": "object",
                "properties": {
                    "action": action(&[
                        "volume_up", "volume_down", "volume_set", "mute", "mic_mute", "mic_unmute",
                        "wifi_list", "wifi_connect", "wifi_on", "wifi_off", "bt_list", "bt_connect",
                        "bt_disconnect", "lock", "suspend", "poweroff", "reboot", "logout",
                        "process_list", "process_kill", "battery",
                    ]),
                    "value": { "type": "integer", "description": "Volumen en % (volume_set)" },
                    "name": { "type": "string", "description": "Red Wi-Fi o dispositivo Bluetooth" },
                    "pid": int,
                },
                "required": ["action"],
            }),
        ),
        spec(
            "claude_code",
            "Abre Claude Code en una terminal: sesión nueva, continuar la última, reanudar una, o listar las recientes.",
            json!({
                "type": "object",
                "properties": {
                    "action": action(&["new", "continue", "resume", "list_sessions"]),
                    "folder": { "type": "string", "description": "Carpeta del proyecto: ruta o nombre" },
                    "session_id": { "type": "string", "description": "Para resume; sale de list_sessions" },
                },
                "required": ["action"],
            }),
        ),
        spec(
            "notes",
            "Notas y recordatorios del usuario: añadir, listar o buscar (query).",
            json!({
                "type": "object",
                "properties": {
                    "action": action(&["add", "list", "search"]),
                    "title": text,
                    "body": text,
                    "remind_at": { "type": "string", "description": "Aviso opcional, hora local AAAA-MM-DD HH:MM" },
                    "query": text,
                },
                "required": ["action"],
            }),
        ),
        spec(
            "calendar",
            "Eventos de Google Calendar de hoy o de un intervalo (range, de from a to).",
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
    use crate::agent::turn::SYSTEM_TEXT;
    use crate::agent::valid_tool_name;
    use std::collections::BTreeSet;

    /// Herramienta y sus acciones (tabla de arquitectura §7). `run_command` no tiene `action`.
    const ACCIONES: [(&str, &[&str]); 6] = [
        (
            "fs",
            &[
                "search", "read", "list", "mkdir", "move", "copy", "write", "trash",
            ],
        ),
        (
            "desktop",
            &[
                "wallpaper",
                "open_url",
                "web_search",
                "media_play",
                "media_pause",
                "media_next",
                "media_prev",
                "media_status",
                "open_app",
                "close_app",
                "list_apps",
                "clipboard_read",
                "clipboard_write",
                "screenshot",
            ],
        ),
        (
            "system",
            &[
                "volume_up",
                "volume_down",
                "volume_set",
                "mute",
                "mic_mute",
                "mic_unmute",
                "wifi_list",
                "wifi_connect",
                "wifi_on",
                "wifi_off",
                "bt_list",
                "bt_connect",
                "bt_disconnect",
                "lock",
                "suspend",
                "poweroff",
                "reboot",
                "logout",
                "process_list",
                "process_kill",
                "battery",
            ],
        ),
        (
            "claude_code",
            &["new", "continue", "resume", "list_sessions"],
        ),
        ("notes", &["add", "list", "search"]),
        ("calendar", &["today", "range"]),
    ];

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
        assert_eq!(nombres.len(), 7);
        let set: BTreeSet<&str> = nombres.iter().map(String::as_str).collect();
        let esperado: BTreeSet<&str> = [
            "run_command",
            "fs",
            "desktop",
            "system",
            "claude_code",
            "notes",
            "calendar",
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

    #[test]
    fn las_acciones_coinciden_con_la_tabla_de_arquitectura() {
        for (nombre, acciones) in ACCIONES {
            let s = find_spec(nombre);
            let action = &props(&s)["action"];
            assert_eq!(action["type"], "string", "{nombre}");
            let req = s.parameters["required"]
                .as_array()
                .expect("required es lista");
            assert!(
                req.iter().any(|r| r == "action"),
                "{nombre}: action obligatoria"
            );
            let enum_: BTreeSet<&str> = action["enum"]
                .as_array()
                .unwrap_or_else(|| panic!("{nombre}: falta enum"))
                .iter()
                .filter_map(Value::as_str)
                .collect();
            assert_eq!(enum_, acciones.iter().copied().collect(), "{nombre}");
            assert_eq!(
                action["enum"].as_array().map(Vec::len),
                Some(acciones.len()),
                "{nombre}: enum con duplicados"
            );
        }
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

    #[test]
    fn el_presupuesto_de_tokens_cabe_en_1500() {
        let json = serde_json::to_string(&specs()).expect("serializa");
        let total = estimate_tokens(SYSTEM_TEXT) + estimate_tokens(&json);
        // Medido el 2026-11-09: ~842 (40 del prompt + 802 de herramientas). chars/4 se queda corto
        // con JSON (comillas, llaves y nombres cortos dan más tokens), así que se exige un 30 % de margen.
        // shortcut: estimador chars/4 con factor 1,3; contrastarlo con usage.prompt_tokens en F2-U06
        let con_margen = total * 13 / 10;
        assert!(
            con_margen < 1500,
            "presupuesto R-9: {total} tokens estimados, {con_margen} con el factor 1,3, de 1500"
        );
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
}
