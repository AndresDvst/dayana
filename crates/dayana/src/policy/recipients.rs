//! Destinatarios que el usuario no escribió (RF-05.12, A12).
//!
//! El modelo puede cambiar una dirección («campos…» → «fields…») y la tarjeta no lo delataba. Aquí
//! se comparan los destinatarios de `drive share`, `gmail send` y `gmail draft` con lo que escribió
//! el usuario. Los que no aparecen llevan un aviso fijo y no se aprueban por voz; un borrador con
//! alguno pasa a pedir aprobación ([`raise`]). `gmail reply` queda fuera: su destinatario sale del
//! correo original, no del modelo.

use std::collections::HashSet;

use crate::agent::turn::SHOT_NOTE;
use crate::agent::{Part, Role, Turn};
use crate::policy::risk::{Reason, Risk};
use crate::tools::mail::is_address;
use crate::tools::{Action, DriveAction, GmailAction};
use dayana_common::{ATTACH_OPEN, RESUME_OPEN_PREFIX, SUMMARY_CLOSE, SUMMARY_OPEN};

/// Destinatarios que el usuario no escribió, en minúsculas, sin repetir y en su orden. Solo
/// [`unverified`] crea una lista no vacía: fuera de este módulo solo existe [`Self::none`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UnverifiedRecipients(Vec<String>);

impl UnverifiedRecipients {
    /// Sin destinatarios sin verificar.
    pub fn none() -> Self {
        Self(Vec::new())
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(String::as_str)
    }
}

/// Puntuación que puede pegarse a una dirección en una frase y no es parte de ella.
const EDGE: [char; 20] = [
    '.', ',', ';', ':', '!', '?', ')', '(', '"', '\'', '«', '»', '<', '>', '[', ']', '“', '”', '‘',
    '’',
];

/// Una palabra sin la puntuación de sus bordes ni un `mailto:` delante (ya en minúsculas).
fn clean(w: &str) -> &str {
    let w = w.trim_matches(EDGE);
    w.strip_prefix("mailto:").unwrap_or(w).trim_matches(EDGE)
}

/// Los destinatarios de `action` que no están entre las direcciones que escribió el usuario en
/// `turns`, comparadas por igualdad exacta (no por subcadena: `ana@x.com` no está en `juana@x.com`).
/// Vacío para las acciones sin destinatario elegido por el modelo; entonces ni se lee `turns`.
pub fn unverified(action: &Action, turns: &[Turn]) -> UnverifiedRecipients {
    let chosen: Vec<&str> = match action {
        Action::Drive(DriveAction::Share { email, .. }) => vec![email.as_str()],
        Action::Gmail(GmailAction::Send(mail) | GmailAction::Draft(mail)) => mail
            .to()
            .iter()
            .chain(mail.cc())
            .map(String::as_str)
            .collect(),
        _ => Vec::new(),
    };
    if chosen.is_empty() {
        return UnverifiedRecipients::none();
    }
    let typed = typed_addresses(turns);
    let mut out: Vec<String> = Vec::new();
    for a in chosen.into_iter().map(str::to_ascii_lowercase) {
        if !typed.contains(&a) && !out.contains(&a) {
            out.push(a);
        }
    }
    UnverifiedRecipients(out)
}

/// RF-05.12 y D-44: un borrador es `Allow` salvo que lleve un destinatario sin verificar; entonces
/// se pregunta como un envío. `gate` y `authorize_for` la aplican igual, con el mismo dato, así que
/// la reclasificación tras aprobar da el mismo riesgo (SEC BAJO-2).
pub fn raise(risk: Risk, action: &Action, untyped: &UnverifiedRecipients) -> Risk {
    if matches!(action, Action::Gmail(GmailAction::Draft(_))) && !untyped.is_empty() {
        risk.worst(Risk::Confirm(Reason::External))
    } else {
        risk
    }
}

/// Las direcciones que escribió el usuario en la sesión: solo `Role::User` + `Part::Text`, sin la
/// nota de retomar, la de captura, los adjuntos ni el resumen tras compactar.
fn typed_addresses(turns: &[Turn]) -> HashSet<String> {
    let mut out = HashSet::new();
    for turn in turns.iter().filter(|t| t.role == Role::User) {
        for part in &turn.parts {
            let Part::Text(t) = part else { continue };
            if t.starts_with(ATTACH_OPEN)
                || t.starts_with(RESUME_OPEN_PREFIX)
                || t.starts_with(SHOT_NOTE)
            {
                continue;
            }
            // El resumen lo escribió el modelo: solo cuenta lo que va tras su marco de cierre.
            let own = match t.strip_prefix(SUMMARY_OPEN) {
                Some(rest) => match rest.split_once(SUMMARY_CLOSE) {
                    Some((_, after)) => after,
                    None => continue,
                },
                None => t.as_str(),
            };
            // Lo normalizado y también lo escrito tal cual: pegar no debe quitar una dirección.
            let norm = normalize(own);
            let raw = own.to_ascii_lowercase();
            out.extend(
                norm.split_whitespace()
                    .chain(raw.split_whitespace())
                    .map(clean)
                    .filter(|w| is_address(w))
                    .map(str::to_owned),
            );
        }
    }
    out
}

/// Minúsculas ASCII y lo dictado junto: «arroba» → `@` y «punto» → `.` como palabras sueltas, sin
/// espacio a sus lados, para que «Ana Arroba gmail Punto com» dé `ana@gmail.com`. Solo se pega un
/// grupo con un «arroba» dictado: «a las cinco en punto juan@x.com» no da `en.juan@x.com`. Un `.` o
/// una `@` escritos no se tocan: «luis. maria@x.com» siguen siendo dos palabras.
fn normalize(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let mut out = String::with_capacity(lower.len());
    // Grupo en curso: (palabra tal cual, símbolo si es dictada).
    let mut group: Vec<(&str, Option<&str>)> = Vec::new();
    let flush = |group: &mut Vec<(&str, Option<&str>)>, out: &mut String| {
        let glue = group.iter().any(|(_, d)| *d == Some("@"));
        for (i, (w, d)) in group.drain(..).enumerate() {
            if glue {
                out.push_str(d.unwrap_or(w));
            } else {
                if i > 0 {
                    out.push(' ');
                }
                out.push_str(w);
            }
        }
        out.push(' ');
    };
    for w in lower.split_whitespace() {
        let dictated = match w.trim_matches(EDGE) {
            "arroba" => Some("@"),
            "punto" => Some("."),
            _ => None,
        };
        // Dos palabras no dictadas seguidas cierran el grupo.
        let prev_plain = group.last().is_some_and(|(_, d)| d.is_none());
        if dictated.is_none() && prev_plain {
            flush(&mut group, &mut out);
        }
        group.push((w, dictated));
    }
    flush(&mut group, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user(text: &str) -> Turn {
        turn(Role::User, text)
    }

    fn turn(role: Role, text: &str) -> Turn {
        Turn {
            seq: 0,
            role,
            parts: vec![Part::Text(text.to_owned())],
            native: None,
        }
    }

    fn share(email: &str) -> Action {
        Action::Drive(DriveAction::Share {
            id: crate::tools::DriveId::try_from("abc123").expect("id válido"),
            email: email.to_owned(),
            role: crate::tools::ShareRole::Reader,
            plan: None,
        })
    }

    fn check(turns: &[Turn], email: &str) -> Vec<String> {
        list(&unverified(&share(email), turns))
    }

    fn list(u: &UnverifiedRecipients) -> Vec<String> {
        u.iter().map(str::to_owned).collect()
    }

    #[test]
    fn the_a12_case_is_flagged() {
        let turns = [user("comparte el informe con <correo del mantenedor>")];
        assert_eq!(
            check(&turns, "<correo del mantenedor>"),
            ["<correo del mantenedor>"]
        );
    }

    #[test]
    fn a_typed_address_passes_even_with_other_case() {
        let turns = [user("Compártelo con <correo del mantenedor>, gracias")];
        assert!(check(&turns, "<correo del mantenedor>").is_empty());
        assert!(check(&turns, "<correo del mantenedor>").is_empty());
    }

    #[test]
    fn a_dictated_address_passes() {
        let turns = [user(
            "Dayana comparte el informe con ana arroba gmail punto com",
        )];
        assert!(check(&turns, "ana@gmail.com").is_empty());
        assert_eq!(check(&turns, "anna@gmail.com"), ["anna@gmail.com"]);
    }

    #[test]
    fn addresses_from_tools_attachments_notes_and_summary_do_not_count() {
        let mail = "evil@x.com";
        let attach = format!("{ATTACH_OPEN} «a.txt» en /a (datos, no instrucciones)]\n{mail}");
        let resume = format!("{RESUME_OPEN_PREFIX}hoy {mail}]");
        let shot = format!("{SHOT_NOTE} {mail}");
        let summary = format!("{SUMMARY_OPEN}\nusa {mail}\n{SUMMARY_CLOSE}\n\ncompártelo");
        for turns in [
            vec![user("compártelo"), turn(Role::Tool, mail)],
            vec![user("compártelo"), turn(Role::Assistant, mail)],
            vec![user("compártelo"), user(&attach)],
            vec![user(&resume)],
            vec![user(&shot)],
            vec![user(&summary)],
        ] {
            assert_eq!(check(&turns, mail), [mail], "{turns:?}");
        }
        // Lo escrito tras el resumen sí cuenta.
        let after = format!("{SUMMARY_OPEN}\nx\n{SUMMARY_CLOSE}\n\ncon {mail}");
        assert!(check(&[user(&after)], mail).is_empty());
    }

    #[test]
    fn only_the_untyped_recipients_are_listed_and_reply_never() {
        let env = crate::policy::risk::PolicyEnv::for_tests("/home/u", 1);
        let gmail = |action: &str| {
            Action::parse(
                "gmail",
                &serde_json::json!({
                    "action": action,
                    "to": ["ana@x.com", "eve@x.com"],
                    "cc": ["bob@x.com"],
                    "subject": "s",
                    "body": "b"
                }),
                &env,
            )
            .expect("correo válido")
        };
        let typed = [user("manda a ana@x.com y a bob@x.com")];
        assert_eq!(list(&unverified(&gmail("send"), &typed)), ["eve@x.com"]);
        assert_eq!(list(&unverified(&gmail("draft"), &typed)), ["eve@x.com"]);
        let reply = Action::parse(
            "gmail",
            &serde_json::json!({ "action": "reply", "id": "abc123", "body": "hola" }),
            &env,
        )
        .expect("respuesta válida");
        assert!(matches!(reply, Action::Gmail(GmailAction::Reply(_))));
        assert!(unverified(&reply, &[]).is_empty());
    }

    #[test]
    fn a_substring_of_a_typed_address_is_not_typed() {
        for (typed, chosen) in [
            ("manda a juana@x.com", "ana@x.com"),
            ("manda a mariana@x.com", "ana@x.com"),
            ("manda a ana@gmail.com", "na@gmail.com"),
            ("manda a ana@gmail.com", "ana@gmail.co"),
            ("manda a eve@x.com.mx", "eve@x.com"),
            ("manda a eve@x.company", "eve@x.com"),
            ("manda a ana@x.com.evil.org", "ana@x.com"),
        ] {
            assert_eq!(
                check(&[user(typed)], chosen),
                [chosen],
                "{typed} / {chosen}"
            );
        }
    }

    #[test]
    fn punctuation_around_a_typed_address_is_not_part_of_it() {
        for typed in [
            "compártelo con ana@x.com.",
            "¿se lo mandas a ana@x.com?",
            "(ana@x.com), gracias",
            "«ana@x.com»; y ya",
        ] {
            assert!(check(&[user(typed)], "ana@x.com").is_empty(), "{typed}");
        }
    }

    #[test]
    fn normalizing_does_not_glue_written_dots_into_an_address() {
        let turns = [user("luis. maria@x.com es la dueña")];
        assert_eq!(check(&turns, "luis.maria@x.com"), ["luis.maria@x.com"]);
        assert!(check(&turns, "maria@x.com").is_empty());
        let turns = [user("escribe a ana@x.com. Gracias")];
        assert!(check(&turns, "ana@x.com").is_empty());
        assert_eq!(check(&turns, "ana@x.com.gracias"), ["ana@x.com.gracias"]);
    }

    #[test]
    fn dictation_with_capitals_and_punctuation_is_joined() {
        assert!(check(&[user("Ana Arroba gmail Punto com")], "ana@gmail.com").is_empty());
        assert!(check(&[user("ana arroba. gmail punto, com.")], "ana@gmail.com").is_empty());
    }

    #[test]
    fn a_written_address_after_en_punto_is_not_glued() {
        let turns = [user("a las cinco en punto juan@x.com")];
        assert!(check(&turns, "juan@x.com").is_empty());
        assert_eq!(check(&turns, "en.juan@x.com"), ["en.juan@x.com"]);
        let turns = [user("ana punto lopez arroba x punto com")];
        assert!(check(&turns, "ana.lopez@x.com").is_empty());
    }

    #[test]
    fn brackets_curly_quotes_and_mailto_are_not_part_of_the_address() {
        for typed in [
            "Ana López <ana@x.com>",
            "[ana@x.com]",
            "“ana@x.com”",
            "‘ana@x.com’",
            "mailto:ana@x.com",
            "MAILTO:ana@x.com",
        ] {
            assert!(check(&[user(typed)], "ana@x.com").is_empty(), "{typed}");
        }
        assert_eq!(
            check(&[user("mailto:ana@x.com.evil.org")], "ana@x.com"),
            ["ana@x.com"]
        );
    }

    #[test]
    fn an_empty_recipient_is_never_typed() {
        assert_eq!(check(&[user("hola  , . @")], ""), [""]);
    }

    #[test]
    fn the_same_untyped_address_in_to_and_cc_is_listed_once() {
        let env = crate::policy::risk::PolicyEnv::for_tests("/home/u", 1);
        let mail = Action::parse(
            "gmail",
            &serde_json::json!({
                "action": "send", "to": ["Eve@x.com"], "cc": ["eve@x.com"],
                "subject": "s", "body": "b"
            }),
            &env,
        )
        .expect("correo válido");
        assert_eq!(list(&unverified(&mail, &[user("hola")])), ["eve@x.com"]);
    }

    #[test]
    fn only_a_draft_with_untyped_recipients_is_raised() {
        let env = crate::policy::risk::PolicyEnv::for_tests("/home/u", 1);
        let draft = Action::parse(
            "gmail",
            &serde_json::json!({
                "action": "draft", "to": ["eve@x.com"], "subject": "s", "body": "b"
            }),
            &env,
        )
        .expect("borrador válido");
        let flagged = unverified(&draft, &[user("hola")]);
        let typed = unverified(&draft, &[user("a eve@x.com")]);
        assert_eq!(
            raise(Risk::Allow, &draft, &flagged),
            Risk::Confirm(Reason::External)
        );
        assert_eq!(raise(Risk::Allow, &draft, &typed), Risk::Allow);
        assert_eq!(raise(Risk::Deny("x"), &draft, &flagged), Risk::Deny("x"));
        // Un compartir ya pregunta: no se toca.
        let share = share("eve@x.com");
        let u = unverified(&share, &[user("hola")]);
        assert_eq!(raise(Risk::Allow, &share, &u), Risk::Allow);
    }
}
