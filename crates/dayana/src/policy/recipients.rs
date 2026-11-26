//! Destinatarios que el usuario no escribió (RF-05.12, A12).
//!
//! El modelo puede cambiar una dirección («campos…» → «fields…») y la tarjeta no lo delataba. Aquí
//! se comparan los destinatarios de `drive share`, `gmail send` y `gmail draft` con lo que escribió
//! el usuario. Los que no aparecen llevan un aviso fijo y no se aprueban por voz. `gmail reply` queda
//! fuera: su destinatario sale del correo original, no del modelo.

use crate::agent::turn::SHOT_NOTE;
use crate::agent::{Part, Role, Turn};
use crate::tools::{Action, DriveAction, GmailAction};
use dayana_common::{ATTACH_OPEN, RESUME_OPEN_PREFIX, SUMMARY_CLOSE, SUMMARY_OPEN};

/// Lo que escribió el usuario en la sesión, ya normalizado con [`normalize`]: solo `Role::User` +
/// `Part::Text`, sin la nota de retomar, la de captura, los adjuntos ni el resumen tras compactar.
pub fn typed_text(turns: &[Turn]) -> String {
    let mut out = String::new();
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
            out.push_str(&normalize(own));
            out.push('\n');
        }
    }
    out
}

/// Minúsculas ASCII; «arroba» → `@` y «punto» → `.` como palabras sueltas (lo dictado), y sin
/// espacios alrededor de `@` y `.`, para que «ana arroba gmail punto com» dé `ana@gmail.com`.
fn normalize(text: &str) -> String {
    let words: Vec<&str> = text
        .split_whitespace()
        .map(|w| match w.trim_end_matches([',', ';', ':']) {
            "arroba" => "@",
            "punto" => ".",
            _ => w,
        })
        .collect();
    let lower = words.join(" ").to_ascii_lowercase();
    // Tras `join` solo quedan espacios sueltos: basta con quitar el de cada lado.
    lower
        .replace(" @", "@")
        .replace("@ ", "@")
        .replace(" .", ".")
        .replace(". ", ".")
}

/// Los destinatarios de `action` que no aparecen en `typed` (salida de [`typed_text`]), en
/// minúsculas y en su orden. Vacío para las acciones sin destinatario elegido por el modelo.
pub fn unverified(action: &Action, typed: &str) -> Vec<String> {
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
    chosen
        .into_iter()
        .map(str::to_ascii_lowercase)
        .filter(|a| !typed.contains(a.as_str()))
        .collect()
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
        unverified(&share(email), &typed_text(turns))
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
        let typed = typed_text(&[user("manda a ana@x.com y a bob@x.com")]);
        assert_eq!(unverified(&gmail("send"), &typed), ["eve@x.com"]);
        assert_eq!(unverified(&gmail("draft"), &typed), ["eve@x.com"]);
        let reply = Action::parse(
            "gmail",
            &serde_json::json!({ "action": "reply", "id": "abc123", "body": "hola" }),
            &env,
        )
        .expect("respuesta válida");
        assert!(matches!(reply, Action::Gmail(GmailAction::Reply(_))));
        assert!(unverified(&reply, "").is_empty());
    }
}
