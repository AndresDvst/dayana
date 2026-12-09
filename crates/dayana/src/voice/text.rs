//! Textos de la voz (F3-U06a): filtros de la transcripción, «¿estás ahí?», «para», la respuesta
//! de una aprobación y los textos fijos. Todo puro (RF-03.2, RF-03.5, RF-05.4, D-4, D-7, ADR-25).

/// Respuesta a «¿estás ahí?» (D-7).
pub const HERE: &str = "Aquí estoy";
/// La frase fija de la muestra de voz (MB-07b): nunca la manda el cliente ni nombra a Dayana, o su
/// eco abriría la escucha.
pub const PREVIEW: &str = "Hola. Así sonará mi voz cuando te responda.";
/// Cuando la respuesta a una aprobación no se entiende.
pub const SAY_YES_NO: &str = "Di sí o no";
/// Con un STT que no da `no_speech` (whisper-cli y remotos) nadie puede aprobar por voz (RF-05).
pub const IN_ISLAND: &str = "Apruébalo en la isla";
/// Con un `sudo` pendiente: la voz no lo contesta.
pub const WINDOW_OPENED: &str = "Te abrí una ventana para revisarlo";
/// Cuando el demonio rechaza una orden por estar ocupado.
pub const BUSY: &str = "Estoy ocupada, prueba en un momento";
/// Cuando las aprobaciones por voz están desactivadas (pantalla bloqueada o sin estado).
pub const NO_VOICE_APPROVALS: &str = "Ahora no puedo aceptar aprobaciones por voz";
/// Con Meet en marcha, ninguna aprobación se da por voz (D1 del cierre de F5): un participante con
/// altavoces podría decir «sí».
pub const MEET_APPROVALS: &str = "Durante la reunión, aprueba en la isla o en la ventana";
/// La orden de voz no se pudo transcribir porque Meet tiene el Whisper local (ADR-37, TD M3).
pub const MEET_WHISPER_BUSY: &str = "Estoy transcribiendo la reunión; repítelo en un momento";
/// La transcripción falló o venció su plazo (AR-06): la orden no se pierde en silencio.
pub const STT_FAILED: &str = "No te pude entender; repítelo, por favor";
/// El Whisper local no se cargó por falta de RAM (W-13a): no es «repítelo», repetir no lo arregla.
pub use dayana_common::ui_text::NO_MEMORY;
/// Ningún proveedor contestó (AR-14): la voz no lee el texto técnico del router.
pub const NO_PROVIDERS: &str = "Ningún proveedor de IA me contesta; inténtalo en un rato";

/// Lo que se añade cuando la respuesta hablada se corta (MB-17e).
pub const REST_IN_WINDOW: &str = "El resto está en la ventana";
/// Máximo de caracteres de la respuesta que se dice en voz alta (MB-17e).
pub const MAX_SPOKEN_REPLY: usize = 800;

/// Lo que Dayana dice de una respuesta de texto (MB-17e): frases enteras (`tts::sentences`) unidas
/// por un espacio hasta [`MAX_SPOKEN_REPLY`] caracteres y, si sobra algo, [`REST_IN_WINDOW`]. `None`
/// si no queda ninguna frase (vacío, solo espacios o solo marcadores de markdown).
// shortcut: los bloques de código se leen en voz alta (`sentences` solo quita los marcadores), mejorar si molesta.
#[must_use]
pub fn spoken_reply(reply: &str) -> Option<String> {
    // Ninguna frase pasa de `MAX_SENTENCE_CHARS` (200): `sentences` ya parte las largas.
    let all = super::tts::sentences(reply);
    let mut said = String::new();
    let mut chars = 0;
    for (i, sentence) in all.iter().enumerate() {
        // El espacio que la une a la anterior también cuenta.
        let len = sentence.chars().count() + usize::from(i > 0);
        if chars + len > MAX_SPOKEN_REPLY {
            if !said.is_empty() {
                said.push(' ');
            }
            said.push_str(REST_IN_WINDOW);
            return Some(said);
        }
        if i > 0 {
            said.push(' ');
        }
        said.push_str(sentence);
        chars += len;
    }
    (!said.is_empty()).then_some(said)
}

use dayana_common::is_unsafe_char;

/// Qué es lo que se ha dicho tras «Dayana».
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Phrase {
    /// «¿Estás ahí?», con «Dayana» en cualquier sitio: se contesta [`HERE`] sin modelo (D-7).
    AreYouThere,
    /// «Para», «basta», «cancela»…: corta lo que se esté haciendo o diciendo.
    Stop,
    /// Cualquier otra cosa, ya limpia y nunca vacía: va al modelo.
    Order(String),
}

/// Respuesta a una aprobación por voz.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    /// Aprueba la acción pendiente.
    Yes,
    /// La deniega.
    No,
    /// La deniega y corta lo que se esté haciendo.
    Stop,
}

/// Un «gracias» suelto tras «Dayana» suele ser ruido en la voz; en Meet es una frase de verdad.
const THANKS: &[&str] = &["gracias", "muchas gracias"];

/// Alucinaciones de Whisper con silencio o ruido sacadas de vídeos, ya normalizadas: ruido también en
/// Meet.
const VIDEO_HALLUCINATIONS: &[&str] = &[
    "gracias por ver",
    "gracias por vernos",
    "gracias por ver el video",
    "subtitulos realizados por la comunidad de amara org",
    "subtitulos por la comunidad de amara org",
    "suscribete",
];

// M4: sin «vale», «dale», «claro» ni «ok»: se dicen sin pensar y no deben aprobar.
const YES: &[&str] = &[
    "si",
    "adelante",
    "hazlo",
    "apruebo",
    "apruebalo",
    "confirmo",
];
const NO: &[&str] = &["no", "rechazo", "rechazalo", "niego"];
const STOP: &[&str] = &["para", "detente", "cancela", "basta"];
const NEUTRAL: &[&str] = &["por", "favor", "dayana", "ya"];

/// Minúsculas, sin tildes ni marcas combinantes (la `ñ` se queda), sin signos y con espacios simples.
pub fn normalize(text: &str) -> String {
    let plain: String = text
        .chars()
        .flat_map(char::to_lowercase)
        .filter_map(|c| match c {
            // NFD («si» + tilde suelta) y la «İ» turca, que en minúscula lleva U+0307 detrás.
            '\u{300}'..='\u{36F}' => None,
            'á' | 'à' | 'â' | 'ä' => Some('a'),
            'é' | 'è' | 'ê' | 'ë' => Some('e'),
            'í' | 'ì' | 'î' | 'ï' => Some('i'),
            'ó' | 'ò' | 'ô' | 'ö' => Some('o'),
            'ú' | 'ù' | 'û' | 'ü' => Some('u'),
            c if c.is_alphanumeric() => Some(c),
            _ => Some(' '),
        })
        .collect();
    plain.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `None` si está vacío o es una alucinación típica de Whisper; quita «Dayana» del principio
/// (también tras «¿», «¡»…) y los signos que la siguen, salvo «¿» y «¡», que abren la frase.
pub fn clean(text: &str) -> Option<String> {
    let t = text.trim();
    let head = t.trim_start_matches(|c: char| !c.is_alphanumeric());
    let t = match head.split_at_checked(6) {
        Some((name, rest))
            if name.eq_ignore_ascii_case("dayana") && !rest.starts_with(char::is_alphanumeric) =>
        {
            rest.trim_start_matches(|c: char| !c.is_alphanumeric() && c != '¿' && c != '¡')
        }
        _ => t,
    };
    let n = normalize(t);
    if n == "dayana" || THANKS.contains(&n.as_str()) || noise(&n) {
        return None;
    }
    Some(t.to_string())
}

/// Vacío o una alucinación de vídeo de Whisper: el filtro de Meet. A diferencia de [`clean`], no
/// quita «Dayana» (en Meet lo dice otra persona) ni descarta un «gracias» suelto.
pub fn is_noise(text: &str) -> bool {
    noise(&normalize(text))
}

fn noise(normalized: &str) -> bool {
    normalized.is_empty() || VIDEO_HALLUCINATIONS.contains(&normalized)
}

/// Clasifica el texto (sin limpiar) en «¿estás ahí?», «para» u orden; `None` si `clean` lo descarta.
pub fn kind(text: &str) -> Option<Phrase> {
    let t = clean(text)?;
    let n = normalize(&t);
    let words: Vec<&str> = n.split(' ').collect();
    let named_out: Vec<&str> = words.iter().copied().filter(|w| *w != "dayana").collect();
    // Más amplio que `parse_answer`: aquí «no, para» o «para, Dayana, por favor» cortan igual.
    // shortcut: «no cancela»/«no basta» dan Stop (se ignora «no»), revisar si la G3 con voz real ve un «no» que cancela sin querer
    let stop_words: Vec<&str> = words
        .iter()
        .copied()
        .filter(|w| !NEUTRAL.contains(w) && *w != "no")
        .collect();
    Some(if named_out == ["estas", "ahi"] {
        Phrase::AreYouThere
    } else if words.len() <= 6
        && !stop_words.is_empty()
        && stop_words.iter().all(|w| STOP.contains(w))
    {
        Phrase::Stop
    } else {
        Phrase::Order(t)
    })
}

/// Respuesta a una aprobación: F3.5 punto 5. `None` si no vale. «No» junto a «para» (y neutras)
/// da `Stop`, porque los dos deniegan; «sí» mezclado con cualquier otra clase es `None`.
pub fn parse_answer(text: &str) -> Option<Answer> {
    let n = normalize(text);
    let words: Vec<&str> = n.split(' ').filter(|w| !w.is_empty()).collect();
    if words.len() > 3 {
        return None;
    }
    let mut found = None;
    for w in &words {
        let class = if YES.contains(w) {
            Answer::Yes
        } else if NO.contains(w) {
            Answer::No
        } else if STOP.contains(w) {
            Answer::Stop
        } else if NEUTRAL.contains(w) {
            continue;
        } else {
            return None;
        };
        found = match (found, class) {
            (None, c) => Some(c),
            (Some(f), c) if f == c => Some(c),
            (Some(Answer::No | Answer::Stop), Answer::No | Answer::Stop) => Some(Answer::Stop),
            _ => return None,
        };
    }
    // Con «ya» («ya está», «ya basta») el sí es dudoso: no aprueba, mejor volver a preguntar.
    if found == Some(Answer::Yes) && words.contains(&"ya") {
        return None;
    }
    found
}

/// Lo que la voz lee de una aprobación: el título, las líneas no vacías del detalle del demonio y
/// «¿Sí o no?». `None` si algo no cabe entero (más de 3 líneas, una de más de 120 caracteres, más
/// de 240 en total, título de más de 120) o lleva caracteres de control, bidi o invisibles: nunca se
/// recorta lo que se aprueba; el llamador manda a la ventana (ADR-25). También `None` si
/// [`super::tts::sentences`] no lo diría tal cual (AR-03): quita `*`, `#` y `` ` ``, tira las frases
/// sin letras ni cifras y dice «dayana» como «la asistente», y se oiría algo distinto de lo que se
/// aprueba.
pub fn approval_prompt(title: &str, detail: &str) -> Option<String> {
    const LINE_MAX: usize = 120;
    const TOTAL_MAX: usize = 240;
    let len = |s: &str| s.chars().count();
    let safe = |s: &str| !s.chars().any(is_unsafe_char);
    // El título se comprueba antes de recortarlo: un salto de línea al final tampoco vale.
    if !safe(title) {
        return None;
    }
    let title = title.trim();
    // Sin título no hay qué aprobar: nunca «. ¿Sí o no?» a secas.
    if title.is_empty() {
        return None;
    }
    let lines: Vec<&str> = detail
        .split(['\n', '\r', '\u{2028}', '\u{2029}', '\u{85}'])
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let total = len(title) + lines.iter().map(|l| len(l)).sum::<usize>();
    if len(title) > LINE_MAX
        || lines.len() > 3
        || total > TOTAL_MAX
        || lines.iter().any(|l| len(l) > LINE_MAX || !safe(l))
    {
        return None;
    }
    let mut out = title.to_string();
    for line in lines {
        out.push_str(". ");
        out.push_str(line);
    }
    out.push_str(". ¿Sí o no?");
    // La regla es la de `sentences` misma, sin una copia de sus caracteres que se pueda desfasar.
    // shortcut: cualquier ruta o comando con «dayana» (la carpeta del proyecto, ~/.config/dayana) va a la ventana y no se pregunta por voz; afinar si molesta
    (super::tts::sentences(&out).join(" ") == out).then_some(out)
}

#[cfg(test)]
mod tests {
    #[test]
    fn is_noise_solo_tira_vacios_y_alucinaciones_de_video() {
        for t in ["", "  \n", "Gracias por ver el vídeo", "¡Suscríbete!"] {
            assert!(super::is_noise(t), "{t:?}");
        }
        for t in ["gracias", "Muchas gracias.", "Dayana", "Dayana, ¿me oyes?"] {
            assert!(!super::is_noise(t), "{t:?}");
        }
        // La voz no cambia: un «gracias» suelto sigue siendo ruido.
        assert_eq!(super::clean("Gracias"), None);
        assert_eq!(super::clean("Dayana, muchas gracias"), None);
    }

    use super::*;

    #[test]
    fn normalize_minusculas_tildes_signos_y_espacios() {
        assert_eq!(normalize("  ¿Qué   HORA, es?  "), "que hora es");
        assert_eq!(normalize("CANCIÓN Ñandú"), "cancion ñandu");
        assert_eq!(normalize("ÁÉÍÓÚ üy"), "aeiou uy");
        assert_eq!(normalize("àèìòù ÀÈÌÒÙ"), "aeiou aeiou");
        assert_eq!(normalize("âêîôû ÂÊÎÔÛ"), "aeiou aeiou");
        assert_eq!(normalize("¡¿?!..."), "");
        assert_eq!(normalize(""), "");
    }

    #[test]
    fn normalize_quita_las_marcas_combinantes_sin_partir_la_palabra() {
        assert_eq!(normalize("si\u{301}"), "si");
        assert_eq!(normalize("can\u{303}o"), "cano");
        assert_eq!(normalize("a\u{36F}b"), "ab");
    }

    #[test]
    fn clean_descarta_vacio_y_alucinaciones() {
        for t in [
            "",
            "   ",
            "gracias",
            "¡Gracias!",
            "GRACIAS.",
            "Gracias por ver",
            "Gracias por ver el video",
            "Gracias por ver el vídeo.",
            "Muchas gracias.",
            "Gracias por vernos",
            "Subtítulos realizados por la comunidad de Amara.org",
            "subtitulos realizados por la comunidad de amara.org",
            "Subtítulos por la comunidad de Amara.org",
            "Suscríbete",
            "¡Suscríbete!",
        ] {
            assert_eq!(clean(t), None, "{t:?}");
        }
    }

    #[test]
    fn clean_quita_dayana_del_principio() {
        assert_eq!(clean("Dayana, abre…").as_deref(), Some("abre…"));
        assert_eq!(clean("  Dayana, abre").as_deref(), Some("abre"));
        assert_eq!(
            clean("dayana abre el navegador").as_deref(),
            Some("abre el navegador")
        );
        assert_eq!(clean("Dayana. Abre").as_deref(), Some("Abre"));
        assert_eq!(clean("Dayana: abre").as_deref(), Some("abre"));
        assert_eq!(clean("Dayana - abre; ya").as_deref(), Some("abre; ya"));
        // Los signos de delante de «Dayana» se van con ella; «¿» y «¡» de detrás abren la frase.
        assert_eq!(
            clean("¿Dayana, abres el correo?").as_deref(),
            Some("abres el correo?")
        );
        assert_eq!(
            clean("Dayana, ¿qué hora es?").as_deref(),
            Some("¿qué hora es?")
        );
        // Sin «Dayana» delante no se toca nada.
        assert_eq!(clean("¿Qué hora es?").as_deref(), Some("¿Qué hora es?"));
    }

    #[test]
    fn clean_solo_dayana_es_vacio() {
        for t in [
            "Dayana",
            "Dayana, ",
            "¿Dayana?",
            "Dayana. Dayana.",
            "Dayana, gracias",
        ] {
            assert_eq!(clean(t), None, "{t:?}");
        }
        // «Dayanara» no es «Dayana»
        assert_eq!(clean("Dayanara").as_deref(), Some("Dayanara"));
    }

    #[test]
    fn clean_deja_pasar_una_orden_con_gracias_en_medio() {
        let t = "abre el correo, gracias, y luego el calendario";
        assert_eq!(clean(t).as_deref(), Some(t));
    }

    #[test]
    fn kind_descarta_lo_que_descarta_clean() {
        for t in ["", "   ", "gracias", "Dayana, gracias", "Dayana"] {
            assert_eq!(kind(t), None, "{t:?}");
        }
    }

    #[test]
    fn kind_estas_ahi_con_dayana_en_cualquier_sitio() {
        for t in [
            "¿Estás ahí?",
            "Dayana, ¿estás ahí?",
            "¿Dayana, estás ahí?",
            "¿Estás ahí, Dayana?",
            "Dayana. ¿Estás ahí?",
        ] {
            assert_eq!(kind(t), Some(Phrase::AreYouThere), "{t:?}");
        }
        assert!(matches!(kind("¿estás ahí fuera?"), Some(Phrase::Order(_))));
    }

    #[test]
    fn kind_parar() {
        for t in [
            "para",
            "Para.",
            "basta ya",
            "detente",
            "cancela",
            "Dayana, para",
            "para por favor ya",
            "para, Dayana, por favor",
            "no, para",
            "para, para, para",
        ] {
            assert_eq!(kind(t), Some(Phrase::Stop), "{t:?}");
        }
        // Más de 6 palabras ya no es solo «para».
        assert!(matches!(
            kind("para para para para para para para"),
            Some(Phrase::Order(_))
        ));
        // Solo neutras y «no» no es parar.
        assert!(matches!(kind("no por favor"), Some(Phrase::Order(_))));
    }

    #[test]
    fn kind_orden_conserva_el_texto() {
        assert_eq!(
            kind("para mañana apunta pan"),
            Some(Phrase::Order("para mañana apunta pan".into()))
        );
        assert_eq!(
            kind("Dayana, abre el navegador"),
            Some(Phrase::Order("abre el navegador".into()))
        );
    }

    #[test]
    fn approval_prompt_lee_todas_las_lineas() {
        let p = approval_prompt("Mover", "Desde: /tmp/a.txt\nHasta: /tmp/b.txt");
        assert_eq!(
            p.as_deref(),
            Some("Mover. Desde: /tmp/a.txt. Hasta: /tmp/b.txt. ¿Sí o no?")
        );
        let p = approval_prompt("Escribir archivo", "uno\r\ndos\u{2028}tres");
        assert_eq!(
            p.as_deref(),
            Some("Escribir archivo. uno. dos. tres. ¿Sí o no?")
        );
        for sep in ['\r', '\u{2029}', '\u{85}'] {
            let p = approval_prompt("T", &format!("uno{sep}dos"));
            assert_eq!(p.as_deref(), Some("T. uno. dos. ¿Sí o no?"), "{sep:?}");
        }
    }

    #[test]
    fn approval_prompt_ignora_las_lineas_vacias() {
        assert_eq!(
            approval_prompt("Borrar", "\nruta").as_deref(),
            Some("Borrar. ruta. ¿Sí o no?")
        );
        assert_eq!(
            approval_prompt("Borrar", "a\n\n  \nb\nc\n\n").as_deref(),
            Some("Borrar. a. b. c. ¿Sí o no?")
        );
        assert_eq!(
            approval_prompt("Borrar", "").as_deref(),
            Some("Borrar. ¿Sí o no?")
        );
        assert_eq!(
            approval_prompt("Borrar", " \n ").as_deref(),
            Some("Borrar. ¿Sí o no?")
        );
    }

    #[test]
    fn approval_prompt_sin_titulo_no_vale() {
        for (title, detail) in [("", ""), ("  ", ""), ("", "x")] {
            assert_eq!(approval_prompt(title, detail), None, "{title:?} {detail:?}");
        }
    }

    #[test]
    fn approval_prompt_no_recorta_nunca() {
        // Una línea de más: a la ventana.
        assert_eq!(approval_prompt("T", "a\nb\nc\nd"), None);
        // 120 caracteres caben; 121 no.
        assert!(approval_prompt("T", &"á".repeat(120)).is_some());
        assert_eq!(approval_prompt("T", &"á".repeat(121)), None);
        // Título: 120 caben; 121 no.
        assert!(approval_prompt(&"t".repeat(120), "x").is_some());
        assert_eq!(approval_prompt(&"t".repeat(121), "x"), None);
        // Total de 240 caracteres (título + líneas): 240 cabe; 241 no.
        let two = format!("{}\n{}", "a".repeat(120), "b".repeat(119));
        assert!(approval_prompt("T", &two).is_some());
        assert_eq!(approval_prompt("TT", &two), None);
    }

    #[test]
    fn approval_prompt_no_lee_lo_que_nombra_a_dayana() {
        // AR-03: la voz lo diría «la asistente»; lo oído no sería lo que se aprueba.
        assert_eq!(approval_prompt("Ejecutar", "echo Dayana"), None);
        assert_eq!(approval_prompt("Borrar a DAYÁNA", "x"), None);
        // Control: otra palabra que solo la contiene sí se lee.
        assert!(approval_prompt("Ejecutar", "echo dayanas").is_some());
    }

    /// AR-03 (SEC BAJO 2): lo que `tts::sentences` quitaría o cambiaría no se pregunta por voz: se
    /// oiría algo distinto de lo que se aprueba.
    #[test]
    fn approval_prompt_no_lee_lo_que_la_voz_no_diria_igual() {
        for (title, detail) in [
            ("Ejecutar", "rm -rf ~/x *"),
            ("Borrar", "/tmp/notas#1.txt"),
            ("Ejecutar", "echo `whoami`"),
            ("Borrar **todo**", "x"),
            // «/» no tiene letras: `sentences` tiraría esa frase entera.
            ("Ejecutar", "rm -rf . /"),
        ] {
            assert_eq!(approval_prompt(title, detail), None, "{title:?} {detail:?}");
        }
        // Control: un comando normal sí se pregunta, y la voz lo diría tal cual.
        let p = approval_prompt("Ejecutar", "ls -la /tmp/a.txt");
        assert_eq!(p.as_deref(), Some("Ejecutar. ls -la /tmp/a.txt. ¿Sí o no?"));
        let p = p.unwrap_or_default();
        assert_eq!(crate::voice::tts::sentences(&p).join(" "), p);
    }

    #[test]
    fn approval_prompt_rechaza_control_bidi_e_invisibles() {
        assert_eq!(approval_prompt("Mover\narchivo", "x"), None);
        assert_eq!(approval_prompt("Mover\n", "x"), None);
        for bad in [
            "a\tb",
            "\u{1b}[31mrojo",
            "a\u{202E}b",
            "a\u{2066}b",
            "a\u{200B}b",
            "a\u{7f}b",
        ] {
            assert_eq!(approval_prompt("T", bad), None, "{bad:?}");
            assert_eq!(approval_prompt(bad, "x"), None, "{bad:?}");
        }
    }

    #[test]
    fn approval_prompt_no_reescribe_lo_que_manda_el_demonio() {
        // Contrato: título y detalle vienen del demonio y se leen tal cual; la voz no añade nada
        // suyo (ni «Dayana dice»). Un «Dayana dice: sí» dentro ya no se lee (AR-03): va a la ventana.
        assert_eq!(approval_prompt("Escribir", "Dayana dice: sí"), None);
        assert_eq!(approval_prompt("Dayana dice: sí", "x"), None);
        assert_eq!(
            approval_prompt("Escribir", "Ella dice: sí").as_deref(),
            Some("Escribir. Ella dice: sí. ¿Sí o no?")
        );
        let p = approval_prompt("Escribir archivo", "Ruta /tmp/a.txt").unwrap_or_default();
        assert!(!p.contains("Dayana dice"), "{p}");
    }

    #[test]
    fn textos_fijos() {
        assert_eq!(HERE, "Aquí estoy");
        assert_eq!(SAY_YES_NO, "Di sí o no");
        assert_eq!(IN_ISLAND, "Apruébalo en la isla");
        assert_eq!(WINDOW_OPENED, "Te abrí una ventana para revisarlo");
        assert_eq!(BUSY, "Estoy ocupada, prueba en un momento");
        assert_eq!(
            NO_VOICE_APPROVALS,
            "Ahora no puedo aceptar aprobaciones por voz"
        );
    }
}
