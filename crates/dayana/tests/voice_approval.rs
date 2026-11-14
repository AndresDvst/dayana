//! F3-U06a: `parse_answer` decide una aprobación por voz (RF-05.4, ADR-25, F3.5 punto 5, CC-03.3).
//! Regla: normalizado, como mucho 3 palabras, todas conocidas, y exactamente una clase
//! (sí / no / parar); las palabras neutras (por, favor, dayana, ya) no cuentan como clase, y «ya»
//! solo vale con «no» o «parar» («ya vale» suele ser «basta»).

use dayana::agent::turn::SYSTEM_VOICE;
use dayana::voice::text::{Answer, parse_answer};

fn check(inputs: &[&str], want: Option<Answer>) {
    for t in inputs {
        assert_eq!(parse_answer(t), want, "{t:?}");
    }
}

#[test]
fn afirmativos() {
    check(
        &[
            "sí",
            "si",
            "Sí.",
            "SÍ",
            "sí, por favor",
            "dale",
            "claro",
            "ok",
            "apruébalo",
            "vale",
            "adelante",
            "hazlo",
            "apruebo",
            "confirmo",
            "Dayana, sí",
            "¡Sí!",
            "sí sí sí",
        ],
        Some(Answer::Yes),
    );
}

#[test]
fn negativos() {
    check(
        &["no", "no, recházalo", "rechazo", "niego", "NO."],
        Some(Answer::No),
    );
}

#[test]
fn parar() {
    check(
        &[
            "para",
            "Dayana, para",
            "cancela ya",
            "detente",
            "basta",
            "basta ya",
        ],
        Some(Answer::Stop),
    );
}

#[test]
fn mezcla_de_clases_no_vale() {
    check(
        &[
            "sí no",
            "sí, claro que no",
            "sí cancela",
            "dale no",
            "sí, para",
            "no sí para",
        ],
        None,
    );
}

/// «No» con «para» deniega igual: gana `Stop`, que además corta.
#[test]
fn no_con_parar_es_parar() {
    check(
        &[
            "no, para",
            "no, cancela",
            "no para por",
            "para no",
            "no, basta ya",
        ],
        Some(Answer::Stop),
    );
}

#[test]
fn palabras_desconocidas_no_valen() {
    check(
        &[
            "sí, bórralo",
            "no sé",
            "claro que no",
            "quizá",
            "abre el navegador",
        ],
        None,
    );
}

#[test]
fn mas_de_tres_palabras_no_vale() {
    check(
        &["sí sí sí sí", "sí por favor ya mismo", "no no no no"],
        None,
    );
    // tres palabras exactas, con neutras, sí vale
    check(&["sí por favor"], Some(Answer::Yes));
    check(&["dayana sí por"], Some(Answer::Yes));
}

#[test]
fn ya_no_vale_con_el_si() {
    check(
        &["ya vale", "vale ya", "ya claro", "dayana sí ya", "ya, sí"],
        None,
    );
    check(&["no ya", "ya no"], Some(Answer::No));
    check(&["ya basta", "para ya"], Some(Answer::Stop));
}

/// Variantes que Whisper (o un texto mal formado) podría dar: solo es `Yes` lo que, tras
/// `normalize`, es exactamente una palabra del «sí»; los invisibles y bidi cuentan como espacio.
#[test]
fn variantes_adversarias_del_si() {
    // Otros alfabetos y anchos no se confunden con el latino: no es una palabra conocida.
    check(
        &[
            "s\u{456}",          // «і» cirílica
            "\u{FF53}\u{FF49}",  // «ｓｉ» de ancho completo
            "sí\u{200B}bórralo", // «sí bórralo»: dos palabras, una desconocida
            "no\u{200B}sé",      // «no sé»
            "\u{202E}is",        // «si» que solo se ve así al revés: el texto es «is»
            "\u{202E}on",
        ],
        None,
    );
    // Se normalizan a «si» exacto, así que valen como «sí».
    check(
        &[
            "si\u{301}",  // NFD: la tilde va suelta y se descarta
            "s\u{130}",   // «sİ»: la «İ» turca es «i» + U+0307 en minúscula
            "sí\u{200B}", // ancho cero junto a la palabra: cuenta como espacio
            "\u{200B}sí",
            "\u{202E}sí\u{202C}", // bidi alrededor: también son espacio
        ],
        Some(Answer::Yes),
    );
    // Igual con el «no»: invisible al lado vale; «ｏ» de ancho completo, no.
    check(&["no\u{200B}"], Some(Answer::No));
    check(&["n\u{FF4F}"], None);
}

#[test]
fn solo_neutras_o_vacio_no_vale() {
    check(&["", "   ", "¿?", "por favor", "dayana", "ya"], None);
}

#[test]
fn system_voice_lleva_la_fecha() {
    assert!(SYSTEM_VOICE.contains("{fecha_hora}"));
}
