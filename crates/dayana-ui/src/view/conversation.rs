//! La Conversación del boceto (MB-17c, ADR-47 §1, §4 y §6): la tarjeta «Próxima reunión», la pista
//! honesta de la voz en la tarjeta de aprobación, y el lado de cada burbuja.

use std::path::Path;

use dayana_common::db::{ShownRole, ShownTool, ShownTurn};
use dayana_common::dbus_api::{MeetWire, NextMeeting, WireState};

use super::{CardKind, sendable};

// La línea del adjunto vive en `dayana-common` porque `history.rs` la escribe en `ShownTurn.text`;
// la ventana la usa igual para la burbuja provisional.
pub use dayana_common::{AttachKind, attach_line};

/// El texto de la tarjeta «Próxima reunión»; `None` (tarjeta oculta) si la propiedad no existe.
/// `hhmm` es la hora de inicio ya en hora local. El título ya viene saneado por `Meeting::new` y
/// va tal cual: la etiqueta no interpreta markup.
pub fn meeting_text(meeting: Option<&NextMeeting>, hhmm: &str) -> Option<String> {
    Some(match meeting? {
        NextMeeting::At(m) => format!("{hhmm} · {}", m.title()),
        NextMeeting::NoneToday => "Nada más hoy".to_owned(),
        NextMeeting::Off => "Calendar está apagado en Ajustes".to_owned(),
        NextMeeting::Disconnected => "Conecta Google Calendar en Ajustes".to_owned(),
        NextMeeting::Unknown => "No pude leer Calendar".to_owned(),
    })
}

/// La pista bajo los botones de la tarjeta de aprobación (ADR-47 §6).
pub const VOICE_HINT: &str = "Si Dayana te lo pregunta en voz alta, también vale «sí» / «no»";

/// La pista solo si la voz oye ahora (`heard`, de [`heard_state`]), Meet se sabe y no graba ni
/// termina, la tarjeta es `normal` y la voz puede contestarla (`voice_ok`; un correo no, CC-11.10).
/// Lo que no se sabe la oculta: un `sudo`, un tipo desconocido o
/// sin tarjeta, Meet sin leer o `Unknown`, y la voz silenciada, en pausa, sorda, apagada o sin leer.
pub fn voice_hint_visible(
    heard: Option<WireState>,
    meet: Option<MeetWire>,
    kind: Option<CardKind>,
    voice_ok: bool,
) -> bool {
    use WireState::*;
    voice_ok
        && kind == Some(CardKind::Normal)
        && meet.is_some_and(|m| m != MeetWire::Unknown && !m.is_active())
        && matches!(
            heard,
            Some(Idle | Listening | Thinking | Approval | Speaking)
        )
}

/// «Con voz» solo se ofrece si se sabe el estado y la voz no está apagada (MB-17e-u).
pub fn aloud_visible(state: Option<WireState>) -> bool {
    state.is_some_and(|s| s != WireState::VoiceOff)
}

/// Retomar una conversación solo tiene sentido en las que son conversación (PN2b): texto y voz.
/// Los resúmenes de Meet y las compactaciones no se retoman.
pub fn resume_offered(channel: &str) -> bool {
    matches!(channel, "text" | "voice")
}

/// Qué pinta la Conversación al releer (PN2b).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Painted {
    /// «Nueva conversación» pendiente: nada de la BD, solo el aviso.
    New,
    /// La sesión del último turno (lo normal).
    Latest,
    /// La cadena de la sesión que se va a retomar, no la última: es la que continuará el envío.
    Chain(i64),
}

/// Qué enseña la Conversación (PN2b). «Nueva conversación» manda sobre el retomar; con una sesión
/// pendiente de retomar se enseña **su** cadena; si no, la sesión más reciente.
pub fn painted_session(new_session: bool, pending_resume: Option<u64>) -> Painted {
    if new_session {
        return Painted::New;
    }
    // El id viene de `resume_request`, que solo deja ids de sesión (`i64` positivos).
    match pending_resume.and_then(|id| i64::try_from(id).ok()) {
        Some(id) => Painted::Chain(id),
        None => Painted::Latest,
    }
}

/// La sesión que lleva `Send` como `resume` (PN2b): la pendiente, salvo que se pida una
/// conversación nueva (que la anula). Sin pendiente, cero (conversación normal).
pub fn resume_for_send(pending: Option<u64>, new_session: bool) -> u64 {
    if new_session { 0 } else { pending.unwrap_or(0) }
}

/// Lo que deja un envío en la entrada (PN2b): el `resume` que irá en `Send` y la sesión pendiente
/// que queda. Un `resume` distinto de cero se consume aquí; el fallo lo devuelve `restore_failed`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Submission {
    pub resume: u64,
    pub pending_after: Option<u64>,
}

/// El `resume` que lleva un envío y cómo queda la sesión pendiente (PN2b). Con «Nueva
/// conversación» (`new_session`) no se retoma nada y la pendiente se descarta.
pub fn submission(pending: Option<u64>, new_session: bool) -> Submission {
    let resume = resume_for_send(pending, new_session);
    Submission {
        resume,
        pending_after: if new_session || resume != 0 {
            None
        } else {
            pending
        },
    }
}

/// Lo que devuelve un envío fallido a la entrada (PN2b).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Restored {
    /// El texto que se vuelve a poner en la entrada, si se había quedado vacía.
    pub text: Option<String>,
    /// Si hay que volver a marcar «Nueva conversación».
    pub new_session: bool,
    /// La sesión a retomar que se recupera, si el envío la llevaba.
    pub pending: Option<u64>,
}

/// Qué se restaura al fallar un envío (PN2b): ni el texto, ni «Nueva conversación», ni retomar se
/// pierden. `entry_empty` evita pisar lo que el usuario haya escrito mientras el envío iba, y
/// `chose_meanwhile` (pulsó «Retomar» o «Nueva conversación» entretanto), lo que eligió después.
pub fn restore_failed(
    last_sent: Option<(String, bool, u64)>,
    entry_empty: bool,
    chose_meanwhile: bool,
) -> Restored {
    let Some((text, new_session, resume)) = last_sent else {
        return Restored {
            text: None,
            new_session: false,
            pending: None,
        };
    };
    Restored {
        text: entry_empty.then_some(text),
        new_session: new_session && !chose_meanwhile,
        pending: (resume != 0 && !chose_meanwhile).then_some(resume),
    }
}

/// La burbuja «escribiendo» de la Conversación (PN.1, RF-06.1) se ve solo mientras Dayana piensa
/// (`thinking`): `approval` y `speaking` la tapan (tienen más prioridad en `combined` del demonio),
/// y también queda oculta en reposo, escuchando, con un estado desconocido o sin demonio. Un valor
/// vacío no la muestra.
pub fn typing_visible(state: Option<&str>) -> bool {
    state == Some("thinking")
}

/// El último estado que dice algo de la voz. `Thinking` y `Approval` tapan a la voz en `State`
/// (`combined` del demonio): con ellos se queda el anterior. Uno desconocido o ninguno no se sabe.
// shortcut: silenciar desde la isla o por voz durante una aprobación no se ve (`State` sigue en
// `approval`) y la pista queda hasta que acabe; Silenciar en la ventana sí la oculta. Se cierra
// cuando el demonio publique el estado de la voz aparte.
pub fn heard_state(previous: Option<WireState>, state: Option<&str>) -> Option<WireState> {
    match state.and_then(WireState::parse) {
        Some(WireState::Thinking | WireState::Approval) => previous,
        other => other,
    }
}

/// A qué lado va una burbuja.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BubbleSide {
    Start,
    End,
}

/// Las del usuario a la derecha (`End`) y las de Dayana a la izquierda, en Conversación y en
/// Historial.
pub fn bubble_side(role: ShownRole) -> BubbleSide {
    match role {
        ShownRole::User => BubbleSide::End,
        ShownRole::Assistant => BubbleSide::Start,
    }
}

/// La clase de un archivo por su extensión (PN4c), solo para el chip: el demonio decide de verdad
/// mirando el contenido. Imagen o PDF; texto si no.
pub fn attach_kind(path: &Path) -> AttachKind {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase());
    match ext.as_deref() {
        Some("png" | "jpg" | "jpeg" | "webp" | "gif") => AttachKind::Image,
        Some("pdf") => AttachKind::Pdf,
        _ => AttachKind::File,
    }
}

/// El nombre del archivo, sin la ruta (la ruta entera si no tiene).
pub fn attach_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

/// El texto del chip «nombre ✕» sobre la entrada, con el nombre saneado. Un archivo de texto de
/// más de 8 KiB (lo que lee el demonio) lleva la nota del recorte; una imagen o un PDF no.
pub fn chip_text(name: &str, size: u64, kind: AttachKind) -> String {
    let name = dayana_common::sanitize_line(name, 80);
    // shortcut: el aviso de recorte mira el tamaño del archivo, no lo que leyó el demonio (PDF
    // sin aviso); usar un evento del demonio si confunde.
    if kind == AttachKind::File && size > 8 * 1024 {
        format!("{name} ✕ · se leerán los primeros 8 KB")
    } else {
        format!("{name} ✕")
    }
}

/// Si «Dictar» está activo (ADR-61 punto 11): no con la voz silenciada, apagada o sin estado
/// conocido, ni con una aprobación pendiente (el demonio contestaría «ocupada», PN4b). El resto lo
/// decide el demonio, que contesta «ocupada».
pub fn dictate_enabled(state: Option<&str>) -> bool {
    !matches!(
        state.and_then(WireState::parse),
        None | Some(WireState::Muted | WireState::VoiceOff | WireState::Approval)
    )
}

/// Si el guardia de un dictado debe cerrarlo (PN4c): sigue dictando y es el mismo dictado que lo
/// armó (`armed`); uno que ya volvió, o uno nuevo, no se toca.
pub fn dictation_overdue(dictating: bool, current: u64, armed: u64) -> bool {
    dictating && current == armed
}

/// El aviso de un envío fallido (PN4c): dice que el texto vuelve solo si vuelve, y si el adjunto
/// del envío no volvió al chip, que hay que elegirlo otra vez.
pub fn failed_send_text(why: &str, text_back: bool, attach_lost: bool) -> String {
    let mut text = format!("No se pudo enviar: {why}.");
    if text_back {
        text.push_str(" El texto vuelve a la entrada.");
    }
    if attach_lost {
        text.push_str(" El adjunto no se recuperó: vuelve a elegirlo.");
    }
    text
}

/// El adjunto que vuelve al chip si el envío falla: el del envío, si la entrada sigue vacía (es
/// decir, vuelve su texto: van juntos) y no se eligió otro entretanto.
pub fn restore_attach<T>(last: Option<T>, entry_empty: bool, chip_taken: bool) -> Option<T> {
    last.filter(|_| entry_empty && !chip_taken)
}

/// Lo que va en `Send` (ADR-61 punto 5): el texto limpio y la ruta del adjunto, nunca su
/// contenido (`""` sin adjunto). Con adjunto el texto puede ir vacío; sin él, no hay envío.
pub fn outgoing<'a>(raw: &'a str, attach: Option<&'a str>) -> Option<(&'a str, &'a str)> {
    match (sendable(raw), attach) {
        (text, Some(path)) => Some((text.unwrap_or(""), path)),
        (Some(text), None) => Some((text, "")),
        (None, None) => None,
    }
}

/// Un filtro del diálogo «Adjuntar»: su nombre, sus sufijos y sus tipos MIME.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AttachFilter {
    pub name: &'static str,
    pub suffixes: &'static [&'static str],
    pub mimes: &'static [&'static str],
}

/// Los filtros de «Adjuntar» (ADR-61 punto 9): texto, imágenes y PDF. El primero, «Todo lo
/// admitido», es la unión de los demás y abre el diálogo (AR-24): el portal de GNOME no deja
/// cambiar de filtro, y sin él un PDF no se podía elegir.
pub const FILE_FILTERS: &[AttachFilter] = &[
    // Copia a mano de los de abajo; `first_filter_admits_everything_the_others_admit` vigila la deriva.
    AttachFilter {
        name: "Todo lo admitido",
        suffixes: &[
            "txt", "md", "log", "csv", "json", "toml", "rs", "sh", "png", "jpg", "jpeg", "webp",
            "gif", "pdf",
        ],
        mimes: &[
            "text/*",
            "image/png",
            "image/jpeg",
            "image/webp",
            "image/gif",
            "application/pdf",
        ],
    },
    AttachFilter {
        name: "Texto",
        suffixes: &["txt", "md", "log", "csv", "json", "toml", "rs", "sh"],
        mimes: &["text/*"],
    },
    AttachFilter {
        name: "Imágenes",
        suffixes: &["png", "jpg", "jpeg", "webp", "gif"],
        mimes: &["image/png", "image/jpeg", "image/webp", "image/gif"],
    },
    AttachFilter {
        name: "Documentos PDF",
        suffixes: &["pdf"],
        mimes: &["application/pdf"],
    },
];

/// Si un turno pinta su burbuja (AR-09b): con texto o algo omitido, o si no tiene llamadas (un
/// turno vacío sigue saliendo). Un turno con solo llamadas enseña solo sus líneas.
#[must_use]
pub fn bubble_visible(turn: &ShownTurn) -> bool {
    !turn.text.is_empty() || turn.skipped > 0 || turn.calls.is_empty()
}

/// Un argumento del modelo para la línea: una línea, sin bidi ni controles, de 48 como mucho, o
/// `None` si queda en blanco.
fn tool_arg(v: Option<&str>) -> Option<String> {
    v.map(|v| dayana_common::sanitize_line(v, 48))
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
    (
        icon,
        dayana_common::sanitize_line(&with_outcome(done, tool.ok), 80),
    )
}

/// La línea en pasado, como si hubiera salido bien.
fn done_line(tool: &ShownTool) -> (&'static str, String) {
    use dayana_common::config::App;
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
        Some(app) => format!("Usó {}", super::app_label(app)),
        None => "Usó una herramienta".to_owned(),
    });
    (app.map_or(GENERIC_ICON, app_icon), text)
}

/// El icono de lo que no es de ninguna app.
pub const GENERIC_ICON: &str = "applications-system-symbolic";

/// El icono de cada app. Sin `_ =>`: una app nueva no compila sin el suyo.
#[must_use]
pub fn app_icon(app: dayana_common::config::App) -> &'static str {
    use dayana_common::config::App;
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

/// Markdown básico de las respuestas de Dayana (AR-09c, RF-06.1): escapa todo y después solo
/// convierte `**x**` en negrita y `` `x` `` en código, emparejados dentro de una misma línea.
/// Un signo sin pareja se queda tal cual; dentro del código no se interpreta nada.
pub fn markdown_markup(raw: &str) -> String {
    let escaped = gtk::glib::markup_escape_text(raw);
    escaped
        .split('\n')
        .map(inline_markup)
        .collect::<Vec<_>>()
        .join("\n")
}

fn inline_markup(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(ch) = rest.chars().next() {
        if ch == '`' {
            if let Some(end) = rest[1..].find('`').filter(|&e| e > 0) {
                out.push_str("<tt>");
                out.push_str(&rest[1..=end]);
                out.push_str("</tt>");
                rest = &rest[end + 2..];
                continue;
            }
        } else if rest.starts_with("**") {
            if let Some(end) = rest[2..].find("**").filter(|&e| e > 0) {
                out.push_str("<b>");
                out.push_str(&inline_markup(&rest[2..2 + end]));
                out.push_str("</b>");
                rest = &rest[end + 4..];
                continue;
            }
            out.push_str("**");
            rest = &rest[2..];
            continue;
        }
        out.push(ch);
        rest = &rest[ch.len_utf8()..];
    }
    out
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

    #[test]
    fn voice_hint_visible_table() {
        use CardKind::{Normal, Sudo, Unknown as Odd};
        use MeetWire::*;
        use WireState::*;
        let n = Some(Normal);
        // Visible: voz que oye, Meet conocido y quieto, tarjeta normal.
        for heard in [Idle, Listening, Thinking, Approval, Speaking] {
            for meet in [Off, Disabled] {
                assert!(
                    voice_hint_visible(Some(heard), Some(meet), n, true),
                    "{heard:?} {meet:?}"
                );
            }
        }
        let hidden = [
            (Some(Idle), Some(Recording), n, true),
            (Some(Idle), Some(Finishing), n, true),
            (Some(Idle), Some(MeetWire::Unknown), n, true),
            (Some(Idle), None, n, true),
            (Some(Idle), Some(Off), Some(Sudo), true),
            (Some(Idle), Some(Off), Some(Odd), true),
            (Some(Idle), Some(Off), None, true),
            (Some(Muted), Some(Off), n, true),
            (Some(PausedLocked), Some(Off), n, true),
            (Some(Deaf), Some(Off), n, true),
            (Some(VoiceOff), Some(Off), n, true),
            (None, Some(Off), n, true),
            (Some(Idle), Some(Off), n, false),
            (Some(Approval), Some(Disabled), n, false),
        ];
        for (heard, meet, kind, voice_ok) in hidden {
            assert!(
                !voice_hint_visible(heard, meet, kind, voice_ok),
                "{heard:?} {meet:?} {kind:?} {voice_ok}"
            );
        }
    }

    #[test]
    fn heard_state_keeps_the_voice_under_thinking_and_approval() {
        use WireState::*;
        assert_eq!(heard_state(Some(Muted), Some("approval")), Some(Muted));
        assert_eq!(heard_state(Some(Idle), Some("thinking")), Some(Idle));
        assert_eq!(heard_state(None, Some("approval")), None);
        assert_eq!(heard_state(Some(Idle), Some("muted")), Some(Muted));
        assert_eq!(heard_state(Some(Idle), Some("algo-nuevo")), None);
        assert_eq!(heard_state(Some(Idle), None), None);
    }

    #[test]
    fn markup_escapes_before_formatting() {
        assert_eq!(markdown_markup("<b>hola</b>"), "&lt;b&gt;hola&lt;/b&gt;");
    }

    #[test]
    fn markup_bold_and_code() {
        assert_eq!(
            markdown_markup("**Rust** usa `cargo build`"),
            "<b>Rust</b> usa <tt>cargo build</tt>"
        );
        assert_eq!(markdown_markup("**a `b` c**"), "<b>a <tt>b</tt> c</b>");
    }

    #[test]
    fn markup_unpaired_markers_stay() {
        assert_eq!(markdown_markup("2 ** 3 y `x"), "2 ** 3 y `x");
        assert_eq!(markdown_markup("****"), "****");
        assert_eq!(markdown_markup("``"), "``");
    }

    #[test]
    fn markup_no_cross_line_pairs() {
        assert_eq!(markdown_markup("**a\nb**"), "**a\nb**");
        assert_eq!(markdown_markup("`a\nb`"), "`a\nb`");
    }

    #[test]
    fn markup_ampersand_and_quotes() {
        assert_eq!(
            markdown_markup("**A & B** \"c\" 'd'"),
            "<b>A &amp; B</b> &quot;c&quot; &apos;d&apos;"
        );
    }

    #[test]
    fn markup_bold_inside_code_is_literal() {
        assert_eq!(markdown_markup("`a ** b ** c`"), "<tt>a ** b ** c</tt>");
        assert_eq!(markdown_markup("**a `b** c`"), "<b>a `b</b> c`");
    }

    #[test]
    fn markup_survives_pango_parse() {
        for raw in [
            "**Rust** usa `cargo build`",
            "<i>x</i> & **`**`**",
            "**a `b** c`",
            "`a ** b` **c",
            "ñ **á**\n`é` ****",
        ] {
            let markup = markdown_markup(raw);
            let parsed = gtk::pango::parse_markup(&markup, '\0');
            assert!(parsed.is_ok(), "{raw:?} -> {markup:?}");
            if let Ok((_, text, _)) = parsed {
                assert!(!text.contains("<tt>") && !text.contains("<b>"));
            }
        }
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
