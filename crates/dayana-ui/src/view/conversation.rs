//! La Conversación del boceto (MB-17c, ADR-47 §1, §4 y §6): la tarjeta «Próxima reunión», la pista
//! honesta de la voz en la tarjeta de aprobación, y el lado de cada burbuja.

use dayana_common::db::ShownRole;
use dayana_common::dbus_api::{MeetWire, NextMeeting, WireState};

use super::CardKind;

// El reconocimiento y la línea del adjunto viven en `dayana-common` (los usa también `history.rs`
// para marcar la parte); aquí se reexportan para que la ventana y las pruebas los alcancen.
pub use dayana_common::{AttachKind, attach_line, attach_part};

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

/// La clase de un archivo por su ruta (PN4c): imagen o PDF por la extensión; texto si no. No mira
/// el contenido; solo decide la etiqueta y si el chip lleva el aviso de recorte.
pub fn attach_kind(path: &str) -> AttachKind {
    let ext = path
        .rsplit('.')
        .next()
        .filter(|e| *e != path)
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "png" | "jpg" | "jpeg" | "webp" | "gif" => AttachKind::Image,
        "pdf" => AttachKind::Pdf,
        _ => AttachKind::File,
    }
}

/// El nombre de archivo sin la ruta, saneado y en una sola línea. Si la ruta no trae nombre
/// (acaba en `/`), se queda con la ruta entera.
pub fn attach_name(path: &str) -> String {
    let name = path.rsplit('/').next().filter(|n| !n.is_empty()).unwrap_or(path);
    dayana_common::sanitize_line(name, 80)
}

/// El texto del chip «nombre ✕» sobre la entrada. A un archivo de texto grande (> 8 KiB, el tope
/// que lee el demonio) se le añade la nota del recorte; una imagen o un PDF no se recortan así
/// (el PDF tiene su propio tope). El nombre va saneado.
pub fn chip_text(name: &str, size: u64, kind: AttachKind) -> String {
    let name = dayana_common::sanitize_line(name, 80);
    if kind == AttachKind::File && size > 8 * 1024 {
        // shortcut: el aviso mira el tamaño del archivo, no lo que leyó el demonio (un PDF no lo
        // lleva); usar un evento del demonio si confunde.
        format!("{name} ✕ · se leerán los primeros 8 KB")
    } else {
        format!("{name} ✕")
    }
}

/// Si el botón «Dictar» está disponible. Se apaga con la voz silenciada o apagada (y sin estado
/// conocido): dictar necesita la escucha.
pub fn dictate_enabled(state: Option<&str>) -> bool {
    match state.and_then(WireState::parse) {
        None => false,
        Some(WireState::Muted | WireState::VoiceOff) => false,
        Some(_) => true,
    }
}

/// Qué se restaura del chip del adjunto al fallar un envío: la ruta, si la entrada sigue vacía y
/// el usuario no eligió otra cosa entretanto. `None` si no había adjunto o no se restaura.
pub fn restore_attach(
    last: Option<String>,
    entry_empty: bool,
    chose_meanwhile: bool,
) -> Option<String> {
    last.filter(|_| entry_empty && !chose_meanwhile)
}

/// La ruta que viaja en `Send`, tal cual y nunca el contenido. Vacía si no hay adjunto o si lleva
/// un NUL, que no puede cruzar D-Bus (el demonio la rechazaría).
pub fn send_path(path: Option<&str>) -> &str {
    match path {
        Some(p) if !p.contains('\u{0}') => p,
        _ => "",
    }
}

/// Un filtro de archivos del `gtk::FileDialog` (nombre para el usuario, sufijos y tipos MIME).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileFilter {
    pub name: &'static str,
    pub suffixes: &'static [&'static str],
    pub mimes: &'static [&'static str],
}

/// Los tres filtros del botón «Adjuntar» (PN4c): texto, imágenes y PDF.
pub const FILE_FILTERS: &[FileFilter] = &[
    FileFilter {
        name: "Texto",
        suffixes: &["txt", "md", "rs", "toml", "json", "log", "csv", "sh"],
        mimes: &["text/plain"],
    },
    FileFilter {
        name: "Imágenes",
        suffixes: &["png", "jpg", "jpeg", "webp", "gif"],
        mimes: &["image/png", "image/jpeg", "image/webp", "image/gif"],
    },
    FileFilter {
        name: "Documentos PDF",
        suffixes: &["pdf"],
        mimes: &["application/pdf"],
    },
];

#[cfg(test)]
mod tests {
    use super::*;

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
}
