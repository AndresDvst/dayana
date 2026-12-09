//! Lógica pura y textos de las vistas de historial, registro y notas, que comparten la ventana de
//! GTK y la de Windows (W-11a, W-11b). Movidos de `dayana-ui` sin cambiar la conducta.

use std::path::{Path, PathBuf};

use crate::db::{ActionRow, Db, DbError, ShownRole, ShownTool, ShownTurn};
use crate::ui_text::{one_line, strip_unsafe};
use crate::{AttachKind, cut_chars, parse_attach_line};

/// El texto que se puede enviar, sin los espacios de los bordes; `None` si queda vacío.
pub fn sendable(text: &str) -> Option<&str> {
    Some(text.trim()).filter(|t| !t.is_empty())
}

/// La nota bajo un turno con partes que no se pueden mostrar; `None` si no hay ninguna.
pub fn skipped_text(skipped: usize) -> Option<String> {
    match skipped {
        0 => None,
        1 => Some("(1 parte no se puede mostrar)".to_owned()),
        n => Some(format!("({n} partes no se pueden mostrar)")),
    }
}

/// Retomar una conversación solo tiene sentido en las que son conversación (PN2b): texto y voz.
/// Los resúmenes de Meet y las compactaciones no se retoman.
pub fn resume_offered(channel: &str) -> bool {
    matches!(channel, "text" | "voice")
}

// ---------- Abrir la BD desde una página ----------

/// Por qué una página no pudo leer la BD.
pub enum Unread {
    /// No existe donde se buscó: el demonio aún no la creó, o la ventana mira en otra ruta.
    Missing(PathBuf),
    Failed(String),
}

impl From<DbError> for Unread {
    fn from(e: DbError) -> Unread {
        Unread::Failed(e.to_string())
    }
}

impl Unread {
    /// El aviso para la página, ya limpio. `what` es lo que no se pudo leer.
    pub fn text(&self, what: &str) -> String {
        match self {
            Unread::Missing(path) => format!(
                "Todavía no existe la base de datos de Dayana ({})",
                one_line(&strip_unsafe(&path.display().to_string()))
            ),
            Unread::Failed(e) => {
                format!("No se pudo leer {what}: {}", one_line(&strip_unsafe(e)))
            }
        }
    }
}

/// Abre la BD para leer (solo lectura), sin crear nada.
pub fn open_db(path: Option<&Path>) -> Result<Db, Unread> {
    open_with(path, Db::open_existing)
}

/// Abre la BD con `open` (`Db::open_existing` o `Db::open_notes_writer`), sin crear nada.
pub fn open_with(
    path: Option<&Path>,
    open: fn(&Path) -> Result<Db, DbError>,
) -> Result<Db, Unread> {
    let Some(path) = path else {
        let missing = if cfg!(windows) {
            "la carpeta de datos locales"
        } else {
            "HOME"
        };
        return Err(Unread::Failed(format!(
            "no se sabe dónde está la base de datos (falta {missing})"
        )));
    };
    match open(path) {
        Ok(db) => Ok(db),
        Err(DbError::Io { source, .. }) if source.kind() == std::io::ErrorKind::NotFound => {
            Err(Unread::Missing(path.to_path_buf()))
        }
        Err(e) => Err(e.into()),
    }
}

// ---------- Historial: textos de usuario ----------

pub const HISTORY_NOTHING_TO_READ: &str = "No hay ninguna conversación que leer.";
pub const HISTORY_EMPTY: &str = "Todavía no hay conversaciones guardadas.";
pub const HISTORY_PICK: &str = "Elige una conversación para leerla.";
pub const HISTORY_NO_TURNS: &str = "Esta conversación no tiene turnos que mostrar.";
pub const RESUME_LABEL: &str = "Retomar esta conversación";
pub const RESUME_TOOLTIP: &str = "Lo que escribas continúa esta conversación";
/// Lo que dice Ajustes cuando Dayana aceptó reiniciarse para aplicar lo guardado (#117, T9). Es el
/// mismo texto que en Linux.
pub const RESTARTING_NOTE: &str = "Reiniciando Dayana…";
/// Lo que dice la ventana cuando, tras aceptar el reinicio, se cierra la tubería: el demonio nuevo tiene
/// otro *nonce* y otro PID (ADR-65), así que esta ventana no puede reconectar (#117, T9b).
pub const RESTARTED_NOTE: &str = "Dayana se reinició; abre la ventana otra vez desde la bandeja";

/// La fila de una sesión sin vista previa.
pub const NO_PREVIEW: &str = "(sin texto)";
/// La sesión que continúa otra que no está en la lista.
pub const CONTINUES_EARLIER: &str = "continúa de una anterior";

/// La sesión que continúa la que empezó en `started`, ya limpio.
pub fn continues_from_text(started: &str) -> String {
    format!("continúa de la del {started}")
}

/// La fila final de una lista con tope: hay más antiguas que no se muestran.
pub fn more_text(shown: i64) -> String {
    format!("Se muestran las {shown} más recientes; hay más antiguas.")
}

/// El canal de una sesión del Historial, en palabras. Uno desconocido se ve, limpio.
pub fn channel_label(channel: &str) -> String {
    match channel {
        "voice" => "Voz".to_owned(),
        "text" => "Texto".to_owned(),
        "meet_summary" => "Resumen de Meet".to_owned(),
        other => format!("Canal: {}", one_line(&strip_unsafe(other))),
    }
}

/// Separa, en orden, las líneas de adjunto de una burbuja del usuario del resto del texto, que
/// vuelve unido con saltos de línea (W-P7, RF-06.11). Solo el usuario lleva iconos: en un turno de
/// Dayana la línea es texto del modelo y se queda como está.
pub fn bubble_attachments(role: ShownRole, text: &str) -> (Vec<(AttachKind, String)>, String) {
    if role != ShownRole::User {
        return (Vec::new(), text.to_owned());
    }
    let mut attachments = Vec::new();
    let mut rest = Vec::new();
    for line in text.split('\n') {
        match parse_attach_line(line) {
            Some(a) => attachments.push(a),
            None => rest.push(line),
        }
    }
    let rest = rest.join("\n");
    // Los saltos que quedan arriba son los de la línea quitada; sin adjuntos el texto no se toca.
    if attachments.is_empty() {
        return (attachments, rest);
    }
    (attachments, rest.trim_start_matches('\n').to_owned())
}

/// Si un turno pinta su burbuja (AR-09b): con texto o algo omitido, o si no tiene llamadas (un
/// turno vacío sigue saliendo). Un turno con solo llamadas enseña solo sus líneas.
#[must_use]
pub fn bubble_visible(turn: &ShownTurn) -> bool {
    !turn.text.is_empty() || turn.skipped > 0 || turn.calls.is_empty()
}

/// Un argumento del modelo para la línea: una línea, sin bidi ni controles, de 48 como mucho, o
/// `None` si queda en blanco.
fn tool_arg(v: Option<&str>) -> Option<String> {
    v.map(|v| crate::sanitize_line(v, 48))
        .filter(|v| !v.trim().is_empty())
}

/// Solo `esquema://host` de una URL (o el host, si no trae esquema): sin `user:pass@`, ruta,
/// query ni fragmento, que pueden llevar un token.
fn url_host(url: &str) -> String {
    let (scheme, rest) = url.split_once("://").map_or(("", url), |(s, r)| (s, r));
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = authority.rsplit('@').next().unwrap_or_default();
    match scheme {
        "" => host.to_owned(),
        s => format!("{s}://{host}"),
    }
}

/// El verbo en pasado con que empieza cada línea de [`tool_line`] y su infinitivo, para decir
/// «Pidió …» o «No llegó a …» sin una segunda tabla de textos.
const VERBS: &[(&str, &str)] = &[
    ("Activó", "activar"),
    ("Abrió", "abrir"),
    ("Apagó", "apagar"),
    ("Bajó", "bajar"),
    ("Bloqueó", "bloquear"),
    ("Buscó", "buscar"),
    ("Cambió", "cambiar"),
    ("Cerró", "cerrar"),
    ("Compartió", "compartir"),
    ("Conectó", "conectar"),
    ("Continuó", "continuar"),
    ("Copió", "copiar"),
    ("Creó", "crear"),
    ("Descargó", "descargar"),
    ("Desconectó", "desconectar"),
    ("Ejecutó", "ejecutar"),
    ("Encendió", "encender"),
    ("Envió", "enviar"),
    ("Escribió", "escribir"),
    ("Guardó", "guardar"),
    ("Hizo", "hacer"),
    ("Leyó", "leer"),
    ("Miró", "mirar"),
    ("Movió", "mover"),
    ("Pasó", "pasar"),
    ("Pausó", "pausar"),
    ("Puso", "poner"),
    ("Reanudó", "reanudar"),
    ("Reinició", "reiniciar"),
    ("Renombró", "renombrar"),
    ("Respondió", "responder"),
    ("Se conectó", "conectarse"),
    ("Silenció", "silenciar"),
    ("Subió", "subir"),
    ("Suspendió", "suspender"),
    ("Usó", "usar"),
    ("Volvió", "volver"),
];

/// La línea en pasado si acabó bien; si no, «No llegó a <infinitivo> …» (error o rechazo: no
/// afirma que se hiciera) o, sin resultado, «Pidió <infinitivo> …» (MA-01).
fn with_outcome(done: String, ok: Option<bool>) -> String {
    let lead = match ok {
        Some(true) => return done,
        Some(false) => "No llegó a",
        None => "Pidió",
    };
    VERBS
        .iter()
        .find_map(|(past, inf)| {
            done.strip_prefix(past)
                .filter(|rest| rest.is_empty() || rest.starts_with(' '))
                .map(|rest| format!("{lead} {inf}{rest}"))
        })
        // Sin verbo conocido no se afirma nada (lo vigila `every_line_has_its_infinitive`).
        .unwrap_or_else(|| format!("{lead} usar una herramienta"))
}

/// La línea discreta de una llamada (AR-09b, P1): el icono de su app y lo que hizo, en español.
/// Solo usa los argumentos que nombran el objeto (ruta, destinatario, red…), nunca el contenido;
/// cada uno va entre «» y, como la línea entera, pasa por `sanitize_line`. Lo desconocido sale
/// neutro. Si la llamada falló, se rechazó o no tiene resultado, no se dice en pasado.
pub fn tool_line(tool: &ShownTool) -> (&'static str, String) {
    let (icon, done) = done_line(tool);
    (icon, crate::sanitize_line(&with_outcome(done, tool.ok), 80))
}

/// La línea en pasado, como si hubiera salido bien.
fn done_line(tool: &ShownTool) -> (&'static str, String) {
    use crate::config::App;
    let arg = |v: &Option<String>| tool_arg(v.as_deref()).map(|v| format!("«{v}»"));
    // `base` y, si hay argumento, `with` con él en lugar de `{}`.
    let or = |v: &Option<String>, with: &str, base: &str| match arg(v) {
        Some(v) => with.replace("{}", &v),
        None => base.to_owned(),
    };
    let path = |with: &str, base: &str| or(&tool.path, with, base);
    let name = |with: &str, base: &str| or(&tool.target_name, with, base);
    let action = tool.action.as_deref().unwrap_or("");
    let (app, text) = match (tool.name.as_str(), action) {
        ("run_command", _) => (Some(App::Terminal), Some("Ejecutó un comando".to_owned())),
        ("gmail", a) => {
            let to = arg(&tool.to).map(|to| match tool.to_more {
                n if n > 0 => format!("{to} y {n} más"),
                _ => to,
            });
            let text = match (a, to) {
                ("send", Some(to)) => Some(format!("Envió un correo a {to}")),
                ("send", None) => Some("Envió un correo".to_owned()),
                ("draft", Some(to)) => Some(format!("Guardó un borrador para {to}")),
                ("draft", None) => Some("Guardó un borrador".to_owned()),
                ("reply", _) => Some("Respondió a un correo".to_owned()),
                ("read", _) => Some("Leyó un correo".to_owned()),
                ("list", _) => Some(or(&tool.query, "Buscó correos: {}", "Miró los correos")),
                _ => None,
            };
            (Some(App::Gmail), text)
        }
        ("calendar", a) => {
            let text = match (a, arg(&tool.from), arg(&tool.to)) {
                ("today", ..) => Some("Miró los eventos de hoy".to_owned()),
                ("range", Some(from), Some(to)) => {
                    Some(format!("Miró los eventos del {from} al {to}"))
                }
                ("range", ..) => Some("Miró los eventos del calendario".to_owned()),
                _ => None,
            };
            (Some(App::Calendar), text)
        }
        ("drive", a) => {
            let text = match a {
                "list" => Some(or(&tool.query, "Buscó en Drive: {}", "Miró Drive")),
                "upload" => Some(path("Subió {} a Drive", "Subió un archivo a Drive")),
                "download" => Some(path(
                    "Descargó un archivo de Drive a {}",
                    "Descargó un archivo de Drive",
                )),
                "rename" => Some(name(
                    "Renombró un archivo de Drive a {}",
                    "Renombró un archivo de Drive",
                )),
                "move" => Some("Movió un archivo de Drive".to_owned()),
                "trash" => Some("Movió un archivo de Drive a la papelera".to_owned()),
                "share" => Some(or(
                    &tool.email,
                    "Compartió un archivo de Drive con {}",
                    "Compartió un archivo de Drive",
                )),
                _ => None,
            };
            (Some(App::Drive), text)
        }
        ("fs", a) => {
            let text = match a {
                "search" => Some(or(&tool.query, "Buscó archivos: {}", "Buscó archivos")),
                "read" => Some(path("Leyó {}", "Leyó un archivo")),
                "list" => Some(path("Miró la carpeta {}", "Miró una carpeta")),
                "mkdir" => Some(path("Creó la carpeta {}", "Creó una carpeta")),
                "move" => Some(path("Movió {}", "Movió un archivo")),
                "copy" => Some(path("Copió {}", "Copió un archivo")),
                "write" => Some(path("Escribió {}", "Escribió un archivo")),
                "trash" => Some(path(
                    "Movió {} a la papelera",
                    "Movió un archivo a la papelera",
                )),
                _ => None,
            };
            (None, text)
        }
        ("notes", a) => {
            let text = match a {
                "add" => Some(or(&tool.title, "Guardó la nota {}", "Guardó una nota")),
                "list" => Some("Miró las notas".to_owned()),
                "search" => Some(or(
                    &tool.query,
                    "Buscó en las notas: {}",
                    "Buscó en las notas",
                )),
                _ => None,
            };
            (None, text)
        }
        ("claude_code", a) => {
            let folder = |with: &str, base: &str| or(&tool.folder, with, base);
            let text = match a {
                "new" => Some(folder("Abrió Claude Code en {}", "Abrió Claude Code")),
                "continue" => Some(folder("Continuó Claude Code en {}", "Continuó Claude Code")),
                "resume" => Some("Reanudó una sesión de Claude Code".to_owned()),
                "list_sessions" => Some("Miró las sesiones de Claude Code".to_owned()),
                _ => None,
            };
            (Some(App::ClaudeCode), text)
        }
        ("desktop", a) => {
            let (app, text) = match a {
                "youtube" => (
                    Some(App::Music),
                    or(&tool.query, "Buscó en YouTube: {}", "Abrió YouTube"),
                ),
                "media_play" => (Some(App::Music), "Puso la música".to_owned()),
                "media_pause" => (Some(App::Music), "Pausó la música".to_owned()),
                "media_next" => (Some(App::Music), "Pasó a la siguiente canción".to_owned()),
                "media_prev" => (Some(App::Music), "Volvió a la canción anterior".to_owned()),
                "media_status" => (Some(App::Music), "Miró qué está sonando".to_owned()),
                "open_app" => (Some(App::Apps), name("Abrió {}", "Abrió una app")),
                "close_app" => (Some(App::Apps), name("Cerró {}", "Cerró una app")),
                "list_apps" => (Some(App::Apps), "Miró las apps abiertas".to_owned()),
                "screenshot" => (Some(App::Screen), "Hizo una captura de pantalla".to_owned()),
                "wallpaper" => (None, "Cambió el fondo de pantalla".to_owned()),
                "open_path" => (None, path("Abrió {}", "Abrió una carpeta")),
                "open_url" => (
                    None,
                    or(
                        &tool.url.as_deref().map(url_host),
                        "Abrió {}",
                        "Abrió una web",
                    ),
                ),
                "web_search" => (
                    None,
                    or(&tool.query, "Buscó en la web: {}", "Buscó en la web"),
                ),
                "clipboard_read" => (None, "Leyó el portapapeles".to_owned()),
                "clipboard_write" => (None, "Copió texto al portapapeles".to_owned()),
                _ => (None, String::new()),
            };
            (app, (!text.is_empty()).then_some(text))
        }
        ("system", a) => {
            let wifi = Some(App::WifiBluetooth);
            let (app, text) = match a {
                "volume_up" => (None, "Subió el volumen".to_owned()),
                "volume_down" => (None, "Bajó el volumen".to_owned()),
                "volume_set" => (
                    None,
                    match tool_arg(tool.value.as_deref()) {
                        // Un número JSON real llega como «40.0».
                        Some(v) => format!(
                            "Puso el volumen al {} %",
                            v.strip_suffix(".0").unwrap_or(&v)
                        ),
                        None => "Cambió el volumen".to_owned(),
                    },
                ),
                "mute" => (None, "Silenció el sonido".to_owned()),
                "mic_mute" => (None, "Silenció el micrófono".to_owned()),
                "mic_unmute" => (None, "Activó el micrófono".to_owned()),
                "wifi_list" => (wifi, "Miró las redes Wi-Fi".to_owned()),
                "wifi_connect" => (
                    wifi,
                    name("Se conectó a la red {}", "Se conectó a una red Wi-Fi"),
                ),
                "wifi_on" => (wifi, "Encendió el Wi-Fi".to_owned()),
                "wifi_off" => (wifi, "Apagó el Wi-Fi".to_owned()),
                "bt_list" => (wifi, "Miró los dispositivos Bluetooth".to_owned()),
                "bt_connect" => (
                    wifi,
                    name(
                        "Conectó {} por Bluetooth",
                        "Conectó un dispositivo Bluetooth",
                    ),
                ),
                "bt_disconnect" => (
                    wifi,
                    name("Desconectó {}", "Desconectó un dispositivo Bluetooth"),
                ),
                "lock" => (None, "Bloqueó la sesión".to_owned()),
                "suspend" => (None, "Suspendió el equipo".to_owned()),
                "poweroff" => (None, "Apagó el equipo".to_owned()),
                "reboot" => (None, "Reinició el equipo".to_owned()),
                "logout" => (None, "Cerró la sesión".to_owned()),
                "process_list" => (None, "Miró los procesos".to_owned()),
                "process_kill" => (None, "Cerró un proceso".to_owned()),
                "battery" => (None, "Miró la batería".to_owned()),
                _ => (None, String::new()),
            };
            (app, (!text.is_empty()).then_some(text))
        }
        _ => (None, None),
    };
    let text = text.unwrap_or_else(|| match app {
        Some(app) => format!("Usó {}", app_label(app)),
        None => "Usó una herramienta".to_owned(),
    });
    (app.map_or(GENERIC_ICON, app_icon), text)
}

/// El icono de lo que no es de ninguna app.
pub const GENERIC_ICON: &str = "applications-system-symbolic";

/// El icono de cada app. Sin `_ =>`: una app nueva no compila sin el suyo.
#[must_use]
pub fn app_icon(app: crate::config::App) -> &'static str {
    use crate::config::App;
    match app {
        App::Music => "audio-x-generic-symbolic",
        App::Apps => "view-app-grid-symbolic",
        App::WifiBluetooth => "network-wireless-symbolic",
        App::ClaudeCode => "applications-engineering-symbolic",
        App::Screen => "camera-photo-symbolic",
        App::Meet => "camera-video-symbolic",
        App::Terminal => "utilities-terminal-symbolic",
        App::Calendar => "x-office-calendar-symbolic",
        App::Gmail => "mail-unread-symbolic",
        App::Drive => "folder-remote-symbolic",
        App::Github | App::Gitlab => "emblem-shared-symbolic",
    }
}

/// El nombre de cada app en Ajustes. Sin `_ =>`: una app nueva no compila sin su nombre.
#[must_use]
pub fn app_label(app: crate::config::App) -> &'static str {
    use crate::config::App;
    match app {
        App::Music => "Música y YouTube",
        App::Apps => "Abrir y cerrar apps",
        App::WifiBluetooth => "Wi-Fi y Bluetooth",
        App::ClaudeCode => "Claude Code",
        App::Screen => "Mirar la pantalla",
        App::Meet => "Meet",
        App::Terminal => "Terminal",
        App::Calendar => "Calendar",
        App::Gmail => "Gmail",
        App::Drive => "Drive",
        App::Github => "GitHub",
        App::Gitlab => "GitLab",
    }
}

/// Hora corta de un turno (AR-09a): `HH:MM` si es de `today` (`AAAA-MM-DD`) y `DD/MM HH:MM` si
/// no; sin segundos. Lo que no tenga la forma `AAAA-MM-DD HH:MM[...]` sale tal cual.
pub fn turn_time(at_local: &str, today: &str) -> String {
    let b = at_local.as_bytes();
    let shaped = b.len() >= 16
        && b[..16].is_ascii()
        && b[4] == b'-'
        && b[7] == b'-'
        && b[10] == b' '
        && b[13] == b':';
    if !shaped {
        return at_local.to_owned();
    }
    let (day, hhmm) = (&at_local[..10], &at_local[11..16]);
    if day == today {
        hhmm.to_owned()
    } else {
        format!("{}/{} {hhmm}", &at_local[8..10], &at_local[5..7])
    }
}

/// Caracteres del título del recordatorio en la tarjeta.
pub const REMINDER_TITLE_MAX: usize = 80;

/// La tarjeta del próximo recordatorio: `local` es su hora local y el título se limpia (una
/// línea, sin caracteres invisibles) y se recorta a [`REMINDER_TITLE_MAX`].
pub fn reminder_line(next: Option<(&str, &str)>) -> String {
    match next {
        Some((local, title)) => format!(
            "Próximo recordatorio: {local} · {}",
            cut_chars(one_line(&strip_unsafe(title)).chars(), REMINDER_TITLE_MAX)
        ),
        None => "Sin recordatorios pendientes".to_owned(),
    }
}

// ---------- Notas: textos de usuario ----------

/// La nota que se editaba ya no existe: lo escrito se queda y, si se guarda, será otra.
pub const NOTE_GONE: &str =
    "Esa nota ya no existe. Si guardas, se creará una nueva con lo escrito.";

/// El aviso de CC-07.5, con las mismas palabras que la aprobación del demonio.
pub const ABOUT_USER_NOTICE: &str = "Se leerá en todas tus sesiones futuras";

pub const ABOUT_USER_LABEL: &str = "Sobre ti";
pub const NOTES_EMPTY: &str = "Todavía no hay notas.";
pub const NOTE_NEW_LABEL: &str = "Nueva nota";
pub const NOTE_UNTITLED: &str = "(sin título)";
pub const NOTE_NEEDS_TITLE: &str = "La nota necesita un título.";
pub const NOTE_SAVED: &str = "Guardada.";
pub const NOTE_DELETED: &str = "Borrada.";
pub const NOTE_ALREADY_GONE: &str = "Esa nota ya no existía.";
pub const NOTE_DISCARD_BODY: &str = "Lo que escribiste en esta nota y no guardaste se perderá.";
pub const NOTE_DELETE_TITLE: &str = "¿Borrar la nota?";
pub const NOTE_DELETE_BODY: &str = "No se puede deshacer.";
pub const NOTE_TITLE_PLACEHOLDER: &str = "Título";
pub const NOTE_TITLE_A11Y: &str = "Título de la nota";
pub const NOTE_BODY_A11Y: &str = "Texto de la nota";
pub const NOTE_REMIND_PLACEHOLDER: &str = "Aviso: AAAA-MM-DD HH:MM (vacío, sin aviso)";
pub const NOTE_REMIND_A11Y: &str = "Aviso, como AAAA-MM-DD HH:MM; vacío, sin aviso";

// ---------- Notas (F4-U07): textos y validación puros ----------

/// El aviso escrito en el editor: vacío → sin aviso; si no, `AAAA-MM-DD HH:MM`. Solo mira la
/// forma: si esa hora existe lo decide la BD (`InvalidReminder`).
pub fn reminder_input(text: &str) -> Result<Option<&str>, &'static str> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    let shape = text.len() == 16
        && text.bytes().enumerate().all(|(i, b)| match i {
            4 | 7 => b == b'-',
            10 => b == b' ',
            13 => b == b':',
            _ => b.is_ascii_digit(),
        });
    if shape {
        Ok(Some(text))
    } else {
        Err("El aviso va como AAAA-MM-DD HH:MM, por ejemplo 2026-11-20 09:30")
    }
}

/// La segunda línea de una nota en la lista: cuándo se creó, su aviso y si es «sobre ti».
pub fn note_subtitle(note: &crate::db::StoredNote) -> String {
    let clean = |s: &str| one_line(&strip_unsafe(s));
    let mut out = format!("creada {}", clean(&note.created_at));
    if let Some(remind) = &note.remind_local {
        out.push_str(&format!(" · aviso {}", clean(remind)));
    }
    if note.about_user {
        out.push_str(" · sobre ti");
    }
    out
}

/// Lo que dice el editor cuando falla `what` («guardar», «borrar»). Con la BD ocupada por el
/// demonio (más de 2 s), que se reintente: lo escrito sigue en el formulario.
pub fn note_error_text(e: &crate::db::NoteFailure, what: &str) -> String {
    use crate::db::NoteFailure;
    match e {
        NoteFailure::Busy => "Dayana está guardando; inténtalo de nuevo".to_owned(),
        NoteFailure::InvalidReminder => {
            "El aviso no vale: esa hora local no existe o no es válida".to_owned()
        }
        NoteFailure::Denied => "Dayana bloqueó una escritura fuera de las notas".to_owned(),
        NoteFailure::Other(why) => format!(
            "No se pudo {what} la nota: {}",
            one_line(&strip_unsafe(why))
        ),
    }
}

/// Lo que [`editable_text`] quitó: los `\r` de cada `\r\n` y los demás controles C0.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Cleaned {
    pub line_ends: usize,
    pub controls: usize,
}

impl std::ops::Add for Cleaned {
    type Output = Cleaned;
    fn add(self, other: Cleaned) -> Cleaned {
        Cleaned {
            line_ends: self.line_ends + other.line_ends,
            controls: self.controls + other.controls,
        }
    }
}

/// Lo que va al editor de una nota: el texto tal cual (un `Entry` o un `TextView` no interpretan
/// markup), salvo los controles C0 que no son `\n` ni `\t`. Devuelve también qué se quitó, para
/// avisarlo: al guardar ya no estará.
pub fn editable_text(text: &str) -> (String, Cleaned) {
    let mut out = String::with_capacity(text.len());
    let mut cleaned = Cleaned::default();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' if chars.peek() == Some(&'\n') => cleaned.line_ends += 1,
            '\n' | '\t' => out.push(c),
            c if c < ' ' => cleaned.controls += 1,
            c => out.push(c),
        }
    }
    (out, cleaned)
}

/// El aviso del editor tras [`editable_text`]; `None` si no se quitó nada.
pub fn cleaned_notice(cleaned: Cleaned) -> Option<String> {
    match cleaned {
        Cleaned {
            line_ends: 0,
            controls: 0,
        } => None,
        Cleaned { controls: 0, .. } => Some(
            "Se normalizaron los saltos de línea de esta nota; al guardar quedarán así.".to_owned(),
        ),
        Cleaned {
            line_ends,
            controls,
        } => Some(format!(
            "Se quitaron {} caracteres de control de esta nota; al guardar ya no estarán.",
            line_ends + controls
        )),
    }
}

/// Lo que hay en el formulario de una nota (o lo que se cargó en él).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NoteForm {
    pub title: String,
    pub body: String,
    pub remind: String,
    pub about_user: bool,
}

/// `true` si `now` tiene cambios sin guardar respecto a lo cargado. Los espacios alrededor del
/// aviso no cuentan: al guardar se quitan.
pub fn form_changed(loaded: &NoteForm, now: &NoteForm) -> bool {
    loaded.title != now.title
        || loaded.body != now.body
        || loaded.about_user != now.about_user
        || loaded.remind.trim() != now.remind.trim()
}

/// Caracteres (puntos de código) que admite el editor en el título y en el cuerpo.
pub const NOTE_TITLE_MAX: usize = 200;
pub const NOTE_BODY_MAX: usize = 8000;

/// `Some(aviso)` si el título o el cuerpo pasan de su tope; entonces no se guarda.
pub fn note_too_long(title: &str, body: &str) -> Option<String> {
    let (t, b) = (title.chars().count(), body.chars().count());
    if t > NOTE_TITLE_MAX {
        Some(format!(
            "El título pasa de {NOTE_TITLE_MAX} caracteres (tiene {t})."
        ))
    } else if b > NOTE_BODY_MAX {
        Some(format!(
            "El cuerpo pasa de {NOTE_BODY_MAX} caracteres (tiene {b})."
        ))
    } else {
        None
    }
}

// ---------- Registro (RF-08.3): las comparten las dos ventanas (W-11b) ----------

pub const ACTIONS_ONLY_CRITICAL_LABEL: &str = "Solo con aprobación";
pub const ACTIONS_NONE: &str = "Dayana todavía no ha hecho nada en el equipo.";
pub const ACTIONS_NONE_CRITICAL: &str = "No hay acciones que pidieran aprobación.";
pub const ACTION_NO_SUMMARY: &str = "(sin resumen)";

/// El aviso del Registro sin filas, según el filtro.
pub fn actions_empty_text(only_critical: bool) -> &'static str {
    if only_critical {
        ACTIONS_NONE_CRITICAL
    } else {
        ACTIONS_NONE
    }
}

/// La primera línea de una fila del Registro: el resumen, limpio.
pub fn action_title(row: &ActionRow) -> String {
    let summary = one_line(&strip_unsafe(&row.summary));
    if summary.is_empty() {
        ACTION_NO_SUMMARY.to_owned()
    } else {
        summary
    }
}

/// La segunda línea de una fila del Registro: hora, herramienta, riesgo, quién aprobó, resultado y
/// código. Lo que viene de la BD pasa por `strip_unsafe`; los valores que no conoce, también. Una
/// fila incoherente (aprobada sin aprobador, o un aprobador sin aprobación) lo dice.
pub fn action_subtitle(row: &ActionRow) -> String {
    let clean = |s: &str| one_line(&strip_unsafe(s));
    let mut approval = match (row.approval.as_str(), row.approved_by.as_deref()) {
        ("no_requerida", _) => "sin aprobación".to_owned(),
        ("aprobada", Some(by)) => format!(
            "aprobada por {}",
            match by {
                "voice" => "voz".to_owned(),
                "island" => "la isla".to_owned(),
                "window" => "la ventana".to_owned(),
                "sudo_window" => "la ventana de administrador".to_owned(),
                other => clean(other),
            }
        ),
        ("aprobada", None) => "aprobada (sin aprobador registrado)".to_owned(),
        ("rechazada", _) => "rechazada".to_owned(),
        ("caducada", _) => "caducada".to_owned(),
        ("cancelada", _) => "cancelada".to_owned(),
        (other, _) => clean(other),
    };
    if let (false, Some(by)) = (row.approval == "aprobada", row.approved_by.as_deref()) {
        approval.push_str(&format!(" · aprobador inesperado: {}", clean(by)));
    }
    let outcome = match row.outcome.as_str() {
        "ok" => "bien".to_owned(),
        "error" => "error".to_owned(),
        "cancelada" => "cancelada".to_owned(),
        "no_ejecutada" => "no se ejecutó".to_owned(),
        "auth_cancelada" => "contraseña cancelada".to_owned(),
        other => clean(other),
    };
    let code = row
        .exit_code
        .map_or_else(String::new, |c| format!(" (código {c})"));
    format!(
        "{} · {} · riesgo {} · {approval} · {outcome}{code}",
        clean(&row.ts_local),
        clean(&row.tool),
        clean(&row.risk)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(name: &str, action: &str) -> ShownTool {
        ShownTool {
            name: name.into(),
            action: Some(action.into()),
            ok: Some(true),
            ..ShownTool::default()
        }
    }

    #[test]
    fn tool_line_for_each_main_tool() {
        let mail = ShownTool {
            to: Some("ana@x.es".into()),
            to_more: 2,
            ..call("gmail", "send")
        };
        assert_eq!(
            tool_line(&mail),
            (
                "mail-unread-symbolic",
                "Envió un correo a «ana@x.es» y 2 más".into()
            )
        );
        let draft = ShownTool {
            to: Some("ana@x.es".into()),
            ..call("gmail", "draft")
        };
        assert_eq!(tool_line(&draft).1, "Guardó un borrador para «ana@x.es»");
        assert_eq!(
            tool_line(&call("gmail", "reply")).1,
            "Respondió a un correo"
        );
        assert_eq!(tool_line(&call("gmail", "read")).1, "Leyó un correo");
        let trash = ShownTool {
            path: Some("~/a.txt".into()),
            ..call("fs", "trash")
        };
        assert_eq!(
            tool_line(&trash),
            (GENERIC_ICON, "Movió «~/a.txt» a la papelera".into())
        );
        let read = ShownTool {
            path: Some("~/b.md".into()),
            ..call("fs", "read")
        };
        assert_eq!(tool_line(&read).1, "Leyó «~/b.md»");
        let write = ShownTool {
            path: Some("~/c.md".into()),
            ..call("fs", "write")
        };
        assert_eq!(tool_line(&write).1, "Escribió «~/c.md»");
        assert_eq!(
            tool_line(&call("calendar", "today")),
            (
                "x-office-calendar-symbolic",
                "Miró los eventos de hoy".into()
            )
        );
        let range = ShownTool {
            from: Some("2026-11-01".into()),
            to: Some("2026-11-02".into()),
            ..call("calendar", "range")
        };
        assert_eq!(
            tool_line(&range).1,
            "Miró los eventos del «2026-11-01» al «2026-11-02»"
        );
        let up = ShownTool {
            path: Some("~/x.pdf".into()),
            ..call("drive", "upload")
        };
        assert_eq!(
            tool_line(&up),
            ("folder-remote-symbolic", "Subió «~/x.pdf» a Drive".into())
        );
        let note = ShownTool {
            title: Some("Pan".into()),
            ..call("notes", "add")
        };
        assert_eq!(
            tool_line(&note),
            (GENERIC_ICON, "Guardó la nota «Pan»".into())
        );
        let run = ShownTool {
            name: "run_command".into(),
            ok: Some(true),
            ..ShownTool::default()
        };
        assert_eq!(
            tool_line(&run),
            ("utilities-terminal-symbolic", "Ejecutó un comando".into())
        );
        assert_eq!(
            tool_line(&call("desktop", "media_pause")),
            ("audio-x-generic-symbolic", "Pausó la música".into())
        );
        let wifi = ShownTool {
            target_name: Some("Casa".into()),
            ..call("system", "wifi_connect")
        };
        assert_eq!(
            tool_line(&wifi),
            (
                "network-wireless-symbolic",
                "Se conectó a la red «Casa»".into()
            )
        );
        let vol = ShownTool {
            value: Some("40".into()),
            ..call("system", "volume_set")
        };
        assert_eq!(
            tool_line(&vol),
            (GENERIC_ICON, "Puso el volumen al 40 %".into())
        );
        let cc = ShownTool {
            folder: Some("dayana".into()),
            ..call("claude_code", "new")
        };
        assert_eq!(tool_line(&cc).1, "Abrió Claude Code en «dayana»");
    }

    #[test]
    fn a_missing_target_leaves_the_action_alone() {
        assert_eq!(tool_line(&call("gmail", "send")).1, "Envió un correo");
        assert_eq!(
            tool_line(&call("fs", "trash")).1,
            "Movió un archivo a la papelera"
        );
    }

    #[test]
    fn unknown_tools_and_actions_are_neutral() {
        let odd = ShownTool {
            name: "rm_everything".into(),
            ok: Some(true),
            ..ShownTool::default()
        };
        assert_eq!(
            tool_line(&odd),
            (GENERIC_ICON, "Usó una herramienta".into())
        );
        assert_eq!(
            tool_line(&call("gmail", "explode")),
            ("mail-unread-symbolic", "Usó Gmail".into())
        );
        assert_eq!(tool_line(&call("fs", "explode")).1, "Usó una herramienta");
    }

    #[test]
    fn tool_line_sanitizes_what_comes_from_the_model() {
        let evil = ShownTool {
            path: Some("a\u{202E}b\nc\u{0007}d".into()),
            ..call("fs", "read")
        };
        assert_eq!(tool_line(&evil).1, "Leyó «ab cd»");
        let long = ShownTool {
            path: Some("x".repeat(500)),
            ..call("fs", "read")
        };
        let line = tool_line(&long).1;
        // El argumento se corta a 48 (47 «x» y «…»), entre «»: «Leyó «» + 48 + «»».
        assert_eq!(line, format!("Leyó «{}…»", "x".repeat(47)));
        let blank = ShownTool {
            path: Some("\n\r\n".into()),
            ..call("fs", "read")
        };
        assert_eq!(tool_line(&blank).1, "Leyó un archivo");
    }

    #[test]
    fn open_url_shows_only_scheme_and_host() {
        let url = ShownTool {
            url: Some("https://u:p@x.com/a?token=SECRETO".into()),
            ..call("desktop", "open_url")
        };
        let line = tool_line(&url).1;
        assert_eq!(line, "Abrió «https://x.com»");
        assert!(!line.contains("SECRETO") && !line.contains("u:p"), "{line}");
        assert_eq!(url_host("x.com/a#f"), "x.com");
    }

    #[test]
    fn a_float_volume_shows_as_an_integer() {
        let vol = ShownTool {
            value: Some("40.0".into()),
            ..call("system", "volume_set")
        };
        assert_eq!(tool_line(&vol).1, "Puso el volumen al 40 %");
    }

    #[test]
    fn a_failed_or_denied_call_is_not_told_as_done_and_one_without_result_is_neutral() {
        let mail = |ok| ShownTool {
            to: Some("ana@x.es".into()),
            ok,
            ..call("gmail", "send")
        };
        assert_eq!(
            tool_line(&mail(Some(true))).1,
            "Envió un correo a «ana@x.es»"
        );
        assert_eq!(
            tool_line(&mail(Some(false))).1,
            "No llegó a enviar un correo a «ana@x.es»"
        );
        assert_eq!(
            tool_line(&mail(None)).1,
            "Pidió enviar un correo a «ana@x.es»"
        );
        let off = ShownTool {
            ok: Some(false),
            ..call("system", "poweroff")
        };
        assert_eq!(tool_line(&off).1, "No llegó a apagar el equipo");
        let wifi = ShownTool {
            ok: None,
            ..call("system", "wifi_connect")
        };
        assert_eq!(tool_line(&wifi).1, "Pidió conectarse a una red Wi-Fi");
    }

    #[test]
    fn every_line_has_its_infinitive() {
        let actions: &[(&str, &[&str])] = &[
            ("gmail", &["send", "draft", "reply", "read", "list", "x"]),
            ("calendar", &["today", "range", "x"]),
            (
                "drive",
                &[
                    "list", "upload", "download", "rename", "move", "trash", "share",
                ],
            ),
            (
                "fs",
                &[
                    "search", "read", "list", "mkdir", "move", "copy", "write", "trash",
                ],
            ),
            ("notes", &["add", "list", "search"]),
            (
                "claude_code",
                &["new", "continue", "resume", "list_sessions"],
            ),
            (
                "desktop",
                &[
                    "youtube",
                    "media_play",
                    "media_pause",
                    "media_next",
                    "media_prev",
                    "media_status",
                    "open_app",
                    "close_app",
                    "list_apps",
                    "screenshot",
                    "wallpaper",
                    "open_path",
                    "open_url",
                    "web_search",
                    "clipboard_read",
                    "clipboard_write",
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
            ("run_command", &[""]),
        ];
        for (name, list) in actions {
            for a in *list {
                let asked = ShownTool {
                    ok: None,
                    ..call(name, a)
                };
                let line = tool_line(&asked).1;
                assert!(
                    line.starts_with("Pidió ") && !line.contains("usar una herramienta"),
                    "{name}.{a}: {line}"
                );
            }
        }
    }

    #[test]
    fn bubble_visible_cases() {
        let t = |text: &str, skipped, calls: usize| ShownTurn {
            role: ShownRole::Assistant,
            at_local: String::new(),
            text: text.into(),
            calls: vec![call("fs", "read"); calls],
            skipped,
        };
        assert!(bubble_visible(&t("hola", 0, 1)), "texto y llamada");
        assert!(bubble_visible(&t("", 1, 1)), "algo omitido");
        assert!(bubble_visible(&t("", 0, 0)), "turno vacío");
        assert!(!bubble_visible(&t("", 0, 1)), "solo llamadas");
    }

    #[test]
    fn tool_line_never_shows_the_content() {
        // `ShownTool` no tiene `body` ni `content`; lo que llega como título o nombre sí se
        // recorta: una nota con un título larguísimo no se convierte en su cuerpo.
        let note = ShownTool {
            title: Some("t".repeat(300)),
            ..call("notes", "add")
        };
        assert!(tool_line(&note).1.chars().count() <= 80);
        let clip = ShownTool {
            target_name: Some("SECRETO".into()),
            ..call("desktop", "clipboard_write")
        };
        assert_eq!(tool_line(&clip).1, "Copió texto al portapapeles");
    }
}

#[cfg(test)]
mod turn_time_tests {
    use super::turn_time;

    #[test]
    fn turn_time_today_shows_only_hhmm() {
        assert_eq!(turn_time("2026-11-17 16:03", "2026-11-17"), "16:03");
    }

    #[test]
    fn turn_time_other_day_shows_date() {
        assert_eq!(turn_time("2026-11-16 16:03", "2026-11-17"), "16/11 16:03");
    }

    #[test]
    fn turn_time_drops_seconds() {
        assert_eq!(turn_time("2026-11-17 16:03:59", "2026-11-17"), "16:03");
        assert_eq!(
            turn_time("2026-11-16 16:03:59", "2026-11-17"),
            "16/11 16:03"
        );
    }

    #[test]
    fn turn_time_malformed_is_passed_through() {
        assert_eq!(turn_time("ayer", "2026-11-17"), "ayer");
        assert_eq!(
            turn_time("2026-11-17T16:03", "2026-11-17"),
            "2026-11-17T16:03"
        );
        assert_eq!(turn_time("", "2026-11-17"), "");
        // casi válida pero corta: sale tal cual
        assert_eq!(
            turn_time("2026-11-17 16:0", "2026-11-17"),
            "2026-11-17 16:0"
        );
    }

    #[test]
    fn turn_time_non_ascii_in_the_first_16_bytes_does_not_panic() {
        // la ñ ocupa los bytes 15-16: sin `is_ascii`, cortar en 16 partiría el carácter
        assert_eq!(
            turn_time("2026-11-17 16:0ñ", "2026-11-17"),
            "2026-11-17 16:0ñ"
        );
        assert_eq!(
            turn_time("2026-11-1ñ 16:03", "2026-11-17"),
            "2026-11-1ñ 16:03"
        );
    }
}
