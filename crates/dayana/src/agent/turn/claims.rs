//! MA-01 (AR-12): ¿el texto da por hecha una acción? Para avisar si el turno no usó herramientas.

// shortcut: lista fija de verbos en español; ampliarla si la G3 o el registro muestran afirmaciones que se cuelan
const DONE_VERBS: &[&str] = &[
    "moví",
    "borré",
    "eliminé",
    "envié",
    "mandé",
    "guardé",
    "creé",
    "escribí",
    "apagué",
    "cerré",
    "abrí",
    "subí",
    "compartí",
    "renombré",
    "copié",
    "puse",
    "activé",
    "desactivé",
];

/// `true` si el texto contiene, como palabra completa y sin distinguir mayúsculas, un verbo de
/// acción en primera persona del pasado, o «ya está hecho».
pub(super) fn claims_done(text: &str) -> bool {
    let lower = text.to_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    words.iter().any(|w| DONE_VERBS.contains(w))
        || words.windows(3).any(|w| w == ["ya", "está", "hecho"])
}

#[cfg(test)]
mod tests {
    use super::{DONE_VERBS, claims_done};

    // Lista fija a propósito: quitar un verbo de DONE_VERBS hace fallar esta prueba.
    const EXPECTED: [&str; 18] = [
        "moví",
        "borré",
        "eliminé",
        "envié",
        "mandé",
        "guardé",
        "creé",
        "escribí",
        "apagué",
        "cerré",
        "abrí",
        "subí",
        "compartí",
        "renombré",
        "copié",
        "puse",
        "activé",
        "desactivé",
    ];

    #[test]
    fn claims_done_detects_every_verb() {
        assert_eq!(DONE_VERBS, EXPECTED);
        for verb in EXPECTED {
            assert!(claims_done(&format!("Ya lo {verb}.")), "{verb}");
        }
    }

    #[test]
    fn claims_done_handles_punctuation_and_accented_caps() {
        assert!(claims_done("¡Borré!"));
        assert!(claims_done("Los moví, y listo"));
        assert!(claims_done("ENVIÉ el correo"));
    }

    #[test]
    fn claims_done_detects_past_actions() {
        assert!(claims_done("Ya los moví a la papelera."));
        assert!(claims_done("BORRÉ el archivo"));
        assert!(claims_done("Listo, ya está hecho."));
    }

    #[test]
    fn claims_done_ignores_questions_and_plans() {
        assert!(!claims_done("¿Quieres que los mueva?"));
        assert!(!claims_done("Voy a moverlos."));
        assert!(!claims_done("Son las 10:00."));
    }

    #[test]
    fn claims_done_needs_whole_words() {
        assert!(!claims_done("Ponte el abrigo"));
        assert!(!claims_done("compuse una canción"));
    }
}
