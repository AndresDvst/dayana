//! La Conversación del boceto (MB-17c, ADR-47 §1, §4 y §6): la tarjeta «Próxima reunión», la pista
//! honesta de la voz en la tarjeta de aprobación, y el lado de cada burbuja.

use std::path::Path;

use dayana_common::db::ShownRole;
use dayana_common::dbus_api::{NextMeeting, WireState};

use super::sendable;

// Movidos a `dayana-common` (W-06a): los comparte la ventana de Windows.
pub use dayana_common::ui_text::{VOICE_HINT, heard_state, voice_hint_visible};

// La línea del adjunto vive en `dayana-common` porque `history.rs` la escribe en `ShownTurn.text`;
// la ventana la usa igual para la burbuja provisional.
pub use dayana_common::{AttachKind, attach_a11y, attach_kind, attach_line, parse_attach_line};

// Movidos a `dayana-common` (W-11a): los comparte la ventana de Windows.
pub use dayana_common::ui_views::{
    GENERIC_ICON, app_icon, bubble_attachments, bubble_visible, resume_offered, tool_line,
    turn_time,
};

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

/// «Con voz» solo se ofrece si se sabe el estado y la voz no está apagada (MB-17e-u).
pub fn aloud_visible(state: Option<WireState>) -> bool {
    state.is_some_and(|s| s != WireState::VoiceOff)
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

/// El icono simbólico de Adwaita de cada clase de adjunto (W-P7, RF-06.11).
pub fn attach_icon(kind: AttachKind) -> &'static str {
    match kind {
        AttachKind::File => "text-x-generic-symbolic",
        AttachKind::Image => "image-x-generic-symbolic",
        AttachKind::Pdf => "x-office-document-symbolic",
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
