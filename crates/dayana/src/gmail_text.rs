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
        "iso-8859-1" | "latin1" => latin1(&bytes),
        // shortcut: solo UTF-8 e ISO-8859-1 (decisión 8); otro juego (windows-1252, ISO-8859-15…) se enseña codificado, ampliar si la G3 lo ve a menudo
        _ => return None,
    };
    Some((
        decoded,
        2 + charset.len() + 1 + enc.len() + 1 + text.len() + 2,
    ))
}

/// ISO-8859-1 byte a byte: cada byte es el carácter Unicode de ese número.
pub(super) fn latin1(bytes: &[u8]) -> String {
    bytes.iter().copied().map(char::from).collect()
}

/// El texto de una parte MIME: UTF-8 si lo es; si no, Latin-1 byte a byte si su `Content-Type` lo
/// dice; y si no, con U+FFFD en lo ilegible y `true` («tiene caracteres no legibles»).
// shortcut: windows-1252 se lee como Latin-1, así que €, comillas tipográficas y rayas (0x80–0x9F) se pierden en el saneado; añadir su tabla si la G3 lo ve
pub(super) fn decode_charset(bytes: Vec<u8>, content_type: &str) -> (String, bool) {
    let bytes = match String::from_utf8(bytes) {
        Ok(text) => return (text, false),
        Err(e) => e.into_bytes(),
    };
    let ct = content_type.to_ascii_lowercase();
    let charset = ct
        .split(';')
        .find_map(|p| p.trim().strip_prefix("charset="))
        .map(|c| c.trim_matches('"'));
    match charset {
        Some("iso-8859-1" | "latin1" | "windows-1252" | "cp1252") => (latin1(&bytes), false),
        _ => (String::from_utf8_lossy(&bytes).into_owned(), true),
    }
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
            let (digits, radix) = match num.strip_prefix(['x', 'X']) {
                Some(hex) => (hex, 16),
                None => (num, 10),
            };
            // `from_str_radix` acepta un `+` delante: `&#+65;` no es una entidad.
            if !digits.chars().next().is_some_and(|c| c.is_digit(radix)) {
                return None;
            }
            let code = u32::from_str_radix(digits, radix);
            // Un número que no lo es deja la entidad tal cual (`.ok()`: texto ajeno).
            char::from_u32(code.ok()?)
        }
    }
}

/// Bytes de HTML que se convierten: de sobra para los 4 000 caracteres que se enseñan, y acota el
/// trabajo con un correo hostil.
pub(super) const MAX_HTML_BYTES: usize = 256 * 1024;

/// HTML a texto: fuera `<style>`, `<script>`, los comentarios y las etiquetas; `<br>`, `<p>`, `<div>`,
/// `<tr>` y `<li>` abren línea; los blancos del código se juntan en uno, como en el navegador; y las
/// entidades se decodifican al final (así `&lt;b&gt;` no es una etiqueta). Un `<` que no abre una
/// etiqueta (`3 < 5`) se queda. Lineal: cada búsqueda empieza donde acabó la anterior.
// shortcut: sin tablas, listas numeradas ni CSS; un correo maquetado sale como texto corrido, mejorar si la G3 lo pide
// shortcut: el texto oculto con CSS (`display:none`, blanco sobre blanco) sí sale; se acepta porque se prefiere `text/plain` y todo va con la nota de terceros (M4 de la G2)
pub(super) fn html_to_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len().min(MAX_HTML_BYTES) / 2);
    let mut rest = cut_at_boundary(html, MAX_HTML_BYTES);
    while let Some(i) = rest.find('<') {
        push_collapsed(&mut out, &rest[..i]);
        rest = &rest[i..];
        let opens_tag = rest[1..]
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '/' || c == '!');
        // Un `<` que no abre etiqueta no busca su `>`: así `"< ".repeat(n)` no es cuadrático.
        if !opens_tag {
            push_collapsed(&mut out, "<");
            rest = &rest[1..];
            continue;
        }
        if let Some(comment) = rest.strip_prefix("<!--") {
            rest = comment.find("-->").map_or("", |e| &comment[e + 3..]);
            continue;
        }
        // Sin ningún `>` detrás no queda ninguna etiqueta: el resto es texto.
        let Some(end) = rest.find('>') else {
            break;
        };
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

/// Los primeros `max` bytes de `text`, sin partir un carácter.
fn cut_at_boundary(text: &str, max: usize) -> &str {
    &text[..text.floor_char_boundary(max)]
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

/// Lo que sustituye a un secreto del correo.
pub(super) const HIDDEN: &str = "[oculto]";

/// Prefijos de claves conocidas; tras el prefijo hacen falta [`MIN_AFTER_PREFIX`] caracteres más.
const KEY_PREFIXES: [&str; 11] = [
    "sk-",
    "sk_live_",
    "ghp_",
    "gho_",
    "github_pat_",
    "glpat-",
    "xoxb-",
    "xoxp-",
    "AKIA",
    "AIza",
    "ya29.",
];
const MIN_AFTER_PREFIX: usize = 8;
/// Un token opaco suelto: letras y dígitos mezclados, de 24 caracteres o más.
const MIN_OPAQUE_WORD: usize = 24;
/// Un segmento de ruta o un valor de una URL opaco, de 16 o más.
const MIN_OPAQUE_URL: usize = 16;
/// Parámetros de URL cuyo valor se tapa siempre.
const SECRET_PARAMS: [&str; 10] = [
    "code",
    "token",
    "key",
    "sig",
    "signature",
    "auth",
    "otp",
    "reset",
    "t",
    "k",
];

/// Tapa con [`HIDDEN`] los secretos que suelen llegar por correo (A2 de la G2 de MC-05), además de lo
/// que tapa `hide_secrets`: claves con prefijo conocido, bloques `PRIVATE KEY`, tokens opacos largos y,
/// en las URLs, los valores de los parámetros de [`SECRET_PARAMS`] y los segmentos o valores opacos
/// (enlaces de restablecer contraseña, de un solo uso o firmados). Lineal, sin expresiones regulares.
// shortcut: los códigos de verificación de 6 a 8 dígitos no se tapan, porque el usuario tiene que poder pedir «léeme el código»; si se quiere taparlos, que sea solo con una orden explícita del usuario
pub(super) fn mask_mail_secrets(text: &str) -> String {
    let text = mask_private_keys(text);
    let mut out = String::with_capacity(text.len());
    let mut rest = text.as_str();
    while let Some(c) = rest.chars().next() {
        let url_len = ["http://", "https://"]
            .iter()
            .any(|p| {
                rest.get(..p.len())
                    .is_some_and(|h| h.eq_ignore_ascii_case(p))
            })
            .then(|| rest.find(ends_url).unwrap_or(rest.len()));
        let len = match url_len {
            Some(len) => {
                out.push_str(&mask_url(&rest[..len]));
                len
            }
            None if is_word_byte(c) => {
                let len = word_len(rest);
                let word = &rest[..len];
                out.push_str(if is_secret_word(word) { HIDDEN } else { word });
                len
            }
            None => {
                out.push(c);
                c.len_utf8()
            }
        };
        rest = &rest[len..];
    }
    out
}

fn is_word_byte(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

fn ends_url(c: char) -> bool {
    c.is_whitespace() || "<>\"'()[]{}|".contains(c)
}

/// La palabra del principio de `rest`; `ya29.` (los *tokens* de Google) sigue tras sus puntos.
fn word_len(rest: &str) -> usize {
    let len = rest.find(|c| !is_word_byte(c)).unwrap_or(rest.len());
    if &rest[..len] == "ya29" && rest[len..].starts_with('.') {
        let end = rest
            .find(|c| !is_word_byte(c) && c != '.')
            .unwrap_or(rest.len());
        // El punto final de la frase no es del token.
        return rest[..end].trim_end_matches('.').len();
    }
    len
}

fn is_secret_word(word: &str) -> bool {
    KEY_PREFIXES.iter().any(|p| {
        word.strip_prefix(p)
            .is_some_and(|r| r.len() >= MIN_AFTER_PREFIX)
    }) || is_opaque(word, MIN_OPAQUE_WORD)
}

/// `min` caracteres o más, con alguna letra y algún dígito: parece generado, no escrito.
fn is_opaque(s: &str, min: usize) -> bool {
    s.chars().count() >= min
        && s.bytes().any(|b| b.is_ascii_digit())
        && s.bytes().any(|b| b.is_ascii_alphabetic())
}

/// La URL con los segmentos de ruta opacos y los valores de parámetro secretos u opacos tapados; el
/// esquema y el host quedan (el usuario y la contraseña del host ya los tapa `hide_secrets`).
fn mask_url(url: &str) -> String {
    let after_scheme = url.find("://").map_or(0, |i| i + 3);
    let host_end = url[after_scheme..]
        .find(['/', '?', '#'])
        .map_or(url.len(), |i| after_scheme + i);
    let mut out = url[..host_end].to_owned();
    let rest = &url[host_end..];
    let (before_frag, frag) = match rest.split_once('#') {
        Some((a, f)) => (a, Some(f)),
        None => (rest, None),
    };
    let (path, query) = match before_frag.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (before_frag, None),
    };
    let segments: Vec<&str> = path
        .split('/')
        .map(|seg| {
            if is_opaque(seg, MIN_OPAQUE_URL) {
                HIDDEN
            } else {
                seg
            }
        })
        .collect();
    out.push_str(&segments.join("/"));
    if let Some(q) = query {
        out.push('?');
        out.push_str(&mask_params(q));
    }
    if let Some(f) = frag {
        out.push('#');
        out.push_str(&mask_params(f));
    }
    out
}

/// `k=v&…` con el valor tapado si la clave es de [`SECRET_PARAMS`] o el valor es opaco; un trozo sin
/// `=` se tapa si es opaco.
fn mask_params(params: &str) -> String {
    params
        .split('&')
        .map(|pair| match pair.split_once('=') {
            Some((k, v))
                if !v.is_empty()
                    && (SECRET_PARAMS.iter().any(|s| s.eq_ignore_ascii_case(k))
                        || is_opaque(v, MIN_OPAQUE_URL)) =>
            {
                format!("{k}={HIDDEN}")
            }
            Some(_) => pair.to_owned(),
            None if is_opaque(pair, MIN_OPAQUE_URL) => HIDDEN.to_owned(),
            None => pair.to_owned(),
        })
        .collect::<Vec<_>>()
        .join("&")
}

/// Los bloques `-----BEGIN … PRIVATE KEY-----` hasta su `-----END …-----` (o hasta el final, si no hay).
fn mask_private_keys(text: &str) -> String {
    const BEGIN: &str = "-----BEGIN ";
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find(BEGIN) {
        let at = &rest[i..];
        // La línea de cabecera, en 80 bytes como mucho: así cada `BEGIN` mira poco.
        let window = &at.as_bytes()[BEGIN.len()..at.len().min(BEGIN.len() + 80)];
        let head_end = window
            .windows(5)
            .position(|w| w == b"-----")
            .map(|e| BEGIN.len() + e + 5);
        let Some(head_end) = head_end.filter(|&e| at[..e].contains("PRIVATE KEY")) else {
            out.push_str(&rest[..i + BEGIN.len()]);
            rest = &rest[i + BEGIN.len()..];
            continue;
        };
        out.push_str(&rest[..i]);
        out.push_str(HIDDEN);
        let body = &at[head_end..];
        rest = body.find("-----END ").map_or("", |e| {
            let tail = &body[e + 9..];
            tail.find("-----").map_or("", |f| &tail[f + 5..])
        });
    }
    out.push_str(rest);
    out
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
        // B4: `from_str_radix` aceptaría el `+`; y `&amp;#39;` se decodifica una sola vez.
        assert_eq!(
            decode_entities("&#+65; &#x+41; &amp;#39;"),
            "&#+65; &#x+41; &#39;"
        );
    }

    /// A1: `<` que no abren etiqueta, o etiquetas sin `>`, no hacen el paso cuadrático.
    #[test]
    fn html_hostil_se_convierte_en_menos_de_un_segundo() {
        let cases = [
            format!("{}>", "< ".repeat(500_000)),
            format!("{}>", "<3 ".repeat(400_000)),
            "<a".repeat(500_000),
            "<!--".repeat(300_000),
            format!("{}x", "<script>".repeat(150_000)),
        ];
        for html in cases {
            let start = std::time::Instant::now();
            let text = html_to_text(&html);
            let took = start.elapsed();
            assert!(
                took.as_secs_f64() < 1.0,
                "{took:?} con {} bytes",
                html.len()
            );
            assert!(text.len() <= MAX_HTML_BYTES, "{}", text.len());
        }
    }

    #[test]
    fn los_comentarios_html_no_salen() {
        assert_eq!(
            html_to_text("a<!-- OCULTO <b>x</b> -->b<!-- sin cierre"),
            "ab"
        );
    }

    #[test]
    fn el_html_se_recorta_a_256_kib_sin_partir_un_caracter() {
        let html = "ñ".repeat(MAX_HTML_BYTES);
        let text = html_to_text(&html);
        assert!(text.len() <= MAX_HTML_BYTES && text.chars().all(|c| c == 'ñ'));
    }

    // ------------------------------------------------------------ A2: secretos del correo

    #[test]
    fn las_claves_con_prefijo_conocido_se_tapan() {
        for key in [
            "sk-proj4bc9Zz81xY",
            "sk_live_51HxQabcdEFG",
            "ghp_16C7e42F292c6912E7710c838347Ae178B4a",
            "gho_abcdefgh1234",
            "github_pat_11ABCDEFG0abcdef",
            "glpat-xxxxyyyyzzzz",
            "xoxb-1234-5678-abcd",
            "xoxp-1234-5678-abcd",
            "AKIAIOSFODNN7EXAMPLE",
            "AIzaSyD-1234567890abcdefg",
            "ya29.a0AfH6SMBx.y_z-1234",
        ] {
            let text = format!("mi clave: {key}. Gracias");
            assert_eq!(
                mask_mail_secrets(&text),
                format!("mi clave: {HIDDEN}. Gracias"),
                "{key}"
            );
        }
        // El prefijo solo, o con poco detrás, es una palabra.
        for word in ["sk-", "sk-test", "AKIA", "ya29"] {
            assert_eq!(mask_mail_secrets(word), word);
        }
    }

    #[test]
    fn un_bloque_de_clave_privada_se_tapa_entero() {
        let text = "antes\n-----BEGIN RSA PRIVATE KEY-----\nMIIEow\nabc\n-----END RSA PRIVATE KEY-----\ndespués";
        assert_eq!(mask_mail_secrets(text), format!("antes\n{HIDDEN}\ndespués"));
        // Sin END, hasta el final; un certificado (público) no se toca.
        assert_eq!(
            mask_mail_secrets("x -----BEGIN PRIVATE KEY-----\nMIIE"),
            format!("x {HIDDEN}")
        );
        let cert = "-----BEGIN CERTIFICATE-----\nabc\n-----END CERTIFICATE-----";
        assert_eq!(mask_mail_secrets(cert), cert);
    }

    #[test]
    fn los_tokens_opacos_largos_se_tapan_y_las_palabras_largas_no() {
        let token = "a8F3kq9Zx2Lm7Pw4Rt6Yv1Nb";
        assert_eq!(token.len(), 24);
        assert_eq!(
            mask_mail_secrets(&format!("token {token} fin")),
            format!("token {HIDDEN} fin")
        );
        for keep in [
            "a8F3kq9Zx2Lm7Pw4Rt6Yv1N",          // 23
            "electroencefalografistas-y-otros", // sin dígitos
            "123456789012345678901234567",      // sin letras
        ] {
            assert_eq!(mask_mail_secrets(keep), keep);
        }
    }

    #[test]
    fn en_las_urls_se_tapan_los_parametros_secretos_y_lo_opaco() {
        for (url, want) in [
            (
                "https://x.com/reset?token=abc&lang=es",
                "https://x.com/reset?token=[oculto]&lang=es",
            ),
            (
                "https://x.com/v?CODE=12&t=9&k=z&sig=q&otp=1&auth=a&key=b&signature=c&reset=d",
                "https://x.com/v?CODE=[oculto]&t=[oculto]&k=[oculto]&sig=[oculto]&otp=[oculto]&auth=[oculto]&key=[oculto]&signature=[oculto]&reset=[oculto]",
            ),
            (
                "https://x.com/u/9f8e7d6c5b4a3f2e1d/confirm",
                "https://x.com/u/[oculto]/confirm",
            ),
            (
                "https://x.com/a?id=9f8e7d6c5b4a3f2e1d&p=1",
                "https://x.com/a?id=[oculto]&p=1",
            ),
            (
                "http://x.com/cb#access_token=zz&state=9f8e7d6c5b4a3f2e1d",
                "http://x.com/cb#access_token=zz&state=[oculto]",
            ),
        ] {
            assert_eq!(
                mask_mail_secrets(&format!("pulsa {url} ya")),
                format!("pulsa {want} ya")
            );
        }
    }

    #[test]
    fn un_texto_normal_una_url_normal_y_un_codigo_de_6_digitos_no_se_tocan() {
        for keep in [
            "Hola Ana, ¿quedamos el 16/11/2026 a las 09:30? Un saludo.",
            "Tu código de verificación es 482913",
            "Código: 12345678",
            "Lee https://www.ejemplo.com/blog/2026/11/novedades-de-noviembre?utm_source=correo",
            "factura-2026-11 de 1.234,56 €",
        ] {
            assert_eq!(mask_mail_secrets(keep), keep);
        }
    }

    #[test]
    fn tapar_secretos_es_lineal() {
        let cases = [
            "-----BEGIN ".repeat(100_000),
            "https://".repeat(100_000),
            "a1".repeat(500_000),
            "ya29.".repeat(200_000),
        ];
        for text in cases {
            let start = std::time::Instant::now();
            mask_mail_secrets(&text);
            let took = start.elapsed();
            assert!(took.as_secs_f64() < 1.0, "{took:?}");
        }
    }

    // ------------------------------------------------------------ M3: juego de caracteres

    #[test]
    fn el_texto_que_no_es_utf8_se_lee_como_latin1_si_lo_dice_o_se_marca() {
        let bytes = b"Reuni\xf3n".to_vec();
        for ct in [
            "text/plain; charset=iso-8859-1",
            "text/plain; charset=\"ISO-8859-1\"",
            "text/plain;charset=windows-1252",
        ] {
            assert_eq!(
                decode_charset(bytes.clone(), ct),
                ("Reunión".to_owned(), false),
                "{ct}"
            );
        }
        let (text, garbled) = decode_charset(bytes, "text/plain; charset=koi8-r");
        assert!(garbled && text.starts_with("Reuni"), "{text}");
        assert_eq!(
            decode_charset("ñ".as_bytes().to_vec(), ""),
            ("ñ".to_owned(), false)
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
