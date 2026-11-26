//! La Conversación del boceto (MB-17c, ADR-47 §1, §4 y §6): la tarjeta «Próxima reunión», la pista
//! honesta de la voz en la tarjeta de aprobación, y el lado de cada burbuja.

use dayana_common::db::ShownRole;
use dayana_common::dbus_api::{MeetWire, NextMeeting, WireState};

use super::CardKind;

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

/// Qué sesión pinta la Conversación (PN2b).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Painted {
    /// No hay ninguna conversación que enseñar.
    Nothing,
    /// La sesión más reciente, con sus turnos vivos (lo normal).
    Latest,
    /// La cadena de la sesión que se va a retomar: se enseña lo que se retomará, no la última.
    Chain(u64),
}

/// Qué enseña la Conversación (PN2b): si hay una sesión pendiente de retomar, se enseña **su**
/// cadena (para que se vea lo que se continuará), no la última. Sin pendiente, la última.
pub fn painted_session(pending_resume: Option<u64>, latest: Option<i64>) -> Painted {
    match pending_resume {
        Some(id) => Painted::Chain(id),
        None => match latest {
            Some(_) => Painted::Latest,
            None => Painted::Nothing,
        },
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
/// pierden. `entry_empty` evita pisar lo que el usuario haya escrito mientras el envío iba.
pub fn restore_failed(last_sent: Option<(String, bool, u64)>, entry_empty: bool) -> Restored {
    let Some((text, new_session, resume)) = last_sent else {
        return Restored {
            text: None,
            new_session: false,
            pending: None,
        };
    };
    Restored {
        text: entry_empty.then_some(text),
        new_session,
        pending: (resume != 0).then_some(resume),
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

    #[test]
    fn painted_session_table() {
        // Con una sesión pendiente de retomar, se pinta SU cadena, aunque haya una última distinta.
        assert_eq!(painted_session(Some(7), Some(3)), Painted::Chain(7));
        assert_eq!(painted_session(Some(7), None), Painted::Chain(7));
        // Sin pendiente, la última; y si no hay ninguna, nada.
        assert_eq!(painted_session(None, Some(3)), Painted::Latest);
        assert_eq!(painted_session(None, None), Painted::Nothing);
    }
}
