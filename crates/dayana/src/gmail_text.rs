//! Texto de correos ajenos (MC-05, RF-07.16): cabeceras RFC 2047, entidades HTML, HTML a texto y el
//! saneado del cuerpo. Todo es texto de terceros: lo que sale de aquí aún pasa por `hide_secrets`.

use base64::Engine;
use base64::engine::general_purpose::STANDARD_NO_PAD;
use dayana_common::is_unsafe_char;

/// Decodifica las palabras `=?charset?B|Q?…?=` (RFC 2047) de una cabecera; el blanco entre dos
/// palabras seguidas se quita. Un juego de caracteres desconocido o una palabra mal formada pasan
/// tal cual.
pub(super) fn decode_words(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    let mut after_word = false;
    while let Some(i) = rest.find("=?") {
        let (before, at) = rest.split_at(i);
        match encoded_word(at) {
            Some((decoded, len)) => {
                if !(after_word && before.chars().all(char::is_whitespace)) {
                    out.push_str(before);
                }
                out.push_str(&decoded);
                rest = &at[len..];
                after_word = true;
            }
            None => {
                out.push_str(before);
                out.push_str("=?");
                rest = &at[2..];
                after_word = false;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Una palabra codificada al principio de `s`: el texto y los bytes que ocupa.
fn encoded_word(s: &str) -> Option<(String, usize)> {
    let inner = s.strip_prefix("=?")?;
    let (charset, rest) = inner.split_once('?')?;
    let (enc, rest) = rest.split_once('?')?;
    let text = &rest[..rest.find("?=")?];
    if [charset, enc, text]
        .iter()
        .any(|p| p.contains(char::is_whitespace))
    {
        return None;
    }
    let bytes = match enc {
        // Una palabra con base64 roto pasa tal cual (`.ok()`: no es un error, es texto ajeno).
        "B" | "b" => STANDARD_NO_PAD.decode(text.trim_end_matches('=')).ok()?,
        "Q" | "q" => q_decode(text)?,
        _ => return None,
    };
    let decoded = match charset.to_ascii_lowercase().as_str() {
        "utf-8" | "utf8" | "us-ascii" => String::from_utf8_lossy(&bytes).into_owned(),
        "iso-8859-1" | "latin1" => bytes.iter().copied().map(char::from).collect(),
        // shortcut: solo UTF-8 e ISO-8859-1 (decisión 8); otro juego (windows-1252, ISO-8859-15…) se enseña codificado, ampliar si la G3 lo ve a menudo
        _ => return None,
    };
    Some((
        decoded,
        2 + charset.len() + 1 + enc.len() + 1 + text.len() + 2,
    ))
}

/// `Q` de RFC 2047: `_` es un espacio y `=XX` un byte.
fn q_decode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len());
    let mut bytes = text.bytes();
    while let Some(b) = bytes.next() {
        out.push(match b {
            b'_' => b' ',
            b'=' => {
                let hi = char::from(bytes.next()?).to_digit(16)?;
                let lo = char::from(bytes.next()?).to_digit(16)?;
                // Dos dígitos hexadecimales dan como mucho 255: `.ok()` no descarta nada real.
                u8::try_from(hi * 16 + lo).ok()?
            }
            b => b,
        });
    }
    Some(out)
}

/// Las entidades HTML con nombre más comunes y las numéricas (`&#39;`, `&#x27;`). `&nbsp;` pasa a un
/// espacio normal: el saneado quita U+00A0 y pegaría las palabras.
// shortcut: solo amp, lt, gt, quot, apos y nbsp con nombre; el resto (`&eacute;`…) queda tal cual, ampliar si la G3 lo ve en correos reales
pub(super) fn decode_entities(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        // El `;` en los 10 bytes siguientes: así cada `&` mira poco y el total sigue siendo lineal.
        let end = rest.bytes().take(11).position(|b| b == b';');
        let decoded = end.and_then(|e| entity(&rest[1..e]));
        match (end, decoded) {
            (Some(e), Some(c)) => {
                out.push(c);
                rest = &rest[e + 1..];
            }
            _ => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn entity(name: &str) -> Option<char> {
    match name {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        "nbsp" => Some(' '),
        _ => {
            let num = name.strip_prefix('#')?;
            let code = match num.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16),
                None => num.parse(),
            };
            // Un número que no lo es deja la entidad tal cual (`.ok()`: texto ajeno).
            char::from_u32(code.ok()?)
        }
    }
}

/// HTML a texto: fuera `<style>`, `<script>` y las etiquetas; `<br>`, `<p>`, `<div>`, `<tr>` y `<li>`
/// abren línea; los blancos del código se juntan en uno, como en el navegador; y las entidades se
/// decodifican al final (así `&lt;b&gt;` no es una etiqueta). Un `<` que no abre una etiqueta (`3 < 5`)
/// se queda.
// shortcut: sin tablas, listas numeradas ni CSS; un correo maquetado sale como texto corrido, mejorar si la G3 lo pide
pub(super) fn html_to_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len() / 2);
    let mut rest = html;
    while let Some(i) = rest.find('<') {
        push_collapsed(&mut out, &rest[..i]);
        rest = &rest[i..];
        // Sin ningún `>` detrás, no queda ninguna etiqueta: el resto es texto (y no se busca otra vez
        // por cada `<`, que con 2 MiB de `<a` sería cuadrático).
        let Some(end) = rest.find('>') else {
            break;
        };
        let opens_tag = rest[1..]
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '/' || c == '!');
        if !opens_tag {
            push_collapsed(&mut out, "<");
            rest = &rest[1..];
            continue;
        }
        let tag = &rest[1..end];
        let name: String = tag
            .trim_start_matches('/')
            .chars()
            .take_while(char::is_ascii_alphanumeric)
            .map(|c| c.to_ascii_lowercase())
            .collect();
        rest = &rest[end + 1..];
        if !tag.starts_with('/') && (name == "style" || name == "script") {
            // Hasta su cierre; sin cierre, el resto es código y se descarta.
            let close = rest.match_indices("</").find(|(c, _)| {
                rest[c + 2..]
                    .get(..name.len())
                    .is_some_and(|n| n.eq_ignore_ascii_case(&name))
            });
            rest = close
                .and_then(|(c, _)| rest[c..].find('>').map(|e| &rest[c + e + 1..]))
                .unwrap_or("");
        } else if matches!(name.as_str(), "br" | "p" | "div" | "tr" | "li") {
            out.push('\n');
        }
    }
    push_collapsed(&mut out, rest);
    decode_entities(&out)
}

/// Añade `text` con cada racha de blancos como un espacio, y ninguno tras un salto.
fn push_collapsed(out: &mut String, text: &str) {
    for c in text.chars() {
        if c.is_ascii_whitespace() {
            if !out.is_empty() && !out.ends_with([' ', '\n']) {
                out.push(' ');
            }
        } else {
            out.push(c);
        }
    }
}

/// El cuerpo, saneado y conservando los saltos: `\r` fuera, `\t` a espacio, U+2028 y U+2029 a `\n` y lo
/// demás de [`is_unsafe_char`] (control, bidi, ancho cero) fuera.
pub(super) fn sanitize_body(text: &str) -> impl Iterator<Item = char> + '_ {
    text.chars().filter_map(|c| match c {
        '\n' | '\u{2028}' | '\u{2029}' => Some('\n'),
        '\t' => Some(' '),
        c if is_unsafe_char(c) => None,
        c => Some(c),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn q_y_b_mal_formados_y_juegos_raros_pasan_tal_cual() {
        for raw in [
            "=?UTF-8?Q?a=ZZ?=",
            "=?UTF-8?B?***?=",
            "=?KOI8-R?Q?a?=",
            "=?UTF-8?X?a?=",
            "=?",
            "a=?b",
        ] {
            assert_eq!(decode_words(raw), raw);
        }
        assert_eq!(decode_words("=?utf-8?q?a_b?=c"), "a bc");
    }

    #[test]
    fn entidades_numericas_y_rotas() {
        assert_eq!(
            decode_entities("&#x27;a&#39; &amp &foo; &"),
            "'a' &amp &foo; &"
        );
    }

    #[test]
    fn html_sin_cierre_de_etiqueta_ni_de_script() {
        assert_eq!(html_to_text("a <b sin cierre"), "a <b sin cierre");
        assert_eq!(html_to_text("a<script>x"), "a");
        assert_eq!(
            html_to_text("<P>uno</P>\n\n  <DIV>dos</DIV>"),
            "\nuno\n\ndos\n"
        );
    }
}
