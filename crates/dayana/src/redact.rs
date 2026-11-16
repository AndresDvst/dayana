//! Ocultar secretos en el texto que se enseña o se guarda.

/// Nombres cuyo valor se oculta, sin distinguir mayúsculas: solos o al final de otro nombre, tras
/// `_`, `-` o `.` (`DB_PASSWORD`, `--token`, `X-Api-Key`).
const SECRET_NAMES: [&str; 10] = [
    "password",
    "passwd",
    "pwd",
    "token",
    "secret",
    "api_key",
    "apikey",
    "api-key",
    "access_key",
    "auth",
];
const HIDDEN: &str = "***";
/// Opciones cuyo valor es `usuario:contraseña` (curl); las cortas también van pegadas (`-uana:x`).
const USER_OPTIONS: [&str; 4] = ["--proxy-user", "--user", "-U", "-u"];

/// Cambia por `***` los secretos escritos de formas conocidas: el valor tras `Bearer ` y tras
/// `Authorization:`, los `clave=valor` y `clave: valor` de `SECRET_NAMES` (también en la *query* de
/// una URL), el usuario y la contraseña de una URL (`esquema://***@`) y la contraseña de
/// `USER_OPTIONS` (`-u ana:***`).
// shortcut: un secreto como argumento suelto (--token abc, mysql -pclave, docker login … clave) queda a la vista; ampliar si aparece en actions
pub(crate) fn hide_secrets(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if let Some(after) = rest.strip_prefix("://") {
            out.push_str("://");
            let end = after
                .find(|c: char| c.is_whitespace() || "/?#\"'".contains(c))
                .unwrap_or(after.len());
            let authority = &after[..end];
            match authority.rfind('@') {
                Some(at) => {
                    out.push_str(HIDDEN);
                    out.push_str(&authority[at..]);
                }
                None => out.push_str(authority),
            }
            rest = &after[end..];
            continue;
        }
        if (out.is_empty() || out.ends_with(char::is_whitespace))
            && let Some(after) = user_option(rest)
        {
            out.push_str(&rest[..rest.len() - after.len()]);
            rest = hide_password(&mut out, after);
            continue;
        }
        let (taken, value) = if (c == '=' || c == ':')
            && let Some(header) = secret_before(&out)
        {
            (1, Some(header))
        } else if rest
            .get(..7)
            .is_some_and(|w| w.eq_ignore_ascii_case("bearer "))
            && !out.ends_with(is_name_char)
        {
            (7, Some(false))
        } else {
            (c.len_utf8(), None)
        };
        out.push_str(&rest[..taken]);
        rest = &rest[taken..];
        if let Some(header) = value {
            rest = hide_value(&mut out, rest, header);
        }
    }
    out
}

/// Si `word` empieza por una de `USER_OPTIONS`, lo que sigue: las largas, tras `=` o antes de un
/// espacio; las cortas, siempre (también pegadas).
fn user_option(word: &str) -> Option<&str> {
    USER_OPTIONS.iter().find_map(|o| {
        let after = word.strip_prefix(o)?;
        if !o.starts_with("--") {
            return Some(after);
        }
        after
            .strip_prefix('=')
            .or_else(|| after.starts_with([' ', '\t']).then_some(after))
    })
}

/// Copia los espacios y la comilla de apertura; si el valor (hasta la comilla de cierre o un
/// espacio) lleva `:`, copia hasta el primero y pone `***` en vez del resto. Devuelve lo que sigue.
fn hide_password<'t>(out: &mut String, rest: &'t str) -> &'t str {
    let start = rest.len() - rest.trim_start_matches([' ', '\t']).len();
    let quote = rest[start..]
        .chars()
        .next()
        .filter(|q| matches!(q, '"' | '\''));
    let start = start + quote.map_or(0, char::len_utf8);
    out.push_str(&rest[..start]);
    let value = &rest[start..];
    let end = match quote {
        Some(q) => value.find(q),
        None => value.find(char::is_whitespace),
    }
    .unwrap_or(value.len());
    let Some(colon) = value[..end].find(':') else {
        return value;
    };
    out.push_str(&value[..=colon]);
    if colon + 1 < end {
        out.push_str(HIDDEN);
    }
    &value[end..]
}

fn is_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')
}

/// Si `out` acaba en un nombre secreto (quizá con una comilla de cierre y espacios detrás), da
/// `Some(true)` para `Authorization`, cuyo valor es el resto de la cabecera, y `Some(false)` para el
/// resto.
fn secret_before(out: &str) -> Option<bool> {
    let tail = out.trim_end_matches([' ', '\t']);
    let tail = tail.strip_suffix(['"', '\'']).unwrap_or(tail);
    let name = tail[tail.trim_end_matches(is_name_char).len()..].to_ascii_lowercase();
    if name == "authorization" {
        return Some(true);
    }
    SECRET_NAMES
        .iter()
        .any(|s| {
            name == *s
                || name
                    .strip_suffix(s)
                    .is_some_and(|p| p.ends_with(['_', '-', '.']))
        })
        .then_some(false)
}

/// Copia los espacios y la comilla de apertura, pone `***` en vez del valor y devuelve lo que sigue.
fn hide_value<'t>(out: &mut String, rest: &'t str, header: bool) -> &'t str {
    let value = rest.trim_start_matches([' ', '\t']);
    out.push_str(&rest[..rest.len() - value.len()]);
    let quote = value.chars().next().filter(|q| matches!(q, '"' | '\''));
    let value = match quote {
        Some(q) => {
            out.push(q);
            &value[1..]
        }
        None => value,
    };
    let end = match quote {
        Some(q) => value.find(q),
        None if header => value.find(['"', '\'', '\n']),
        None => value.find(|c: char| c.is_whitespace() || "&;\"'".contains(c)),
    }
    .unwrap_or(value.len());
    if end > 0 {
        out.push_str(HIDDEN);
    }
    &value[end..]
}

#[cfg(test)]
mod tests {
    use super::hide_secrets;

    // M7d-2a P4: la contraseña de las opciones de usuario de curl (`-u`, `--user`, `--proxy-user`, `-U`).
    #[test]
    fn hides_the_password_of_user_options() {
        let cases = [
            (
                "curl -u ana:s3 https://x.org",
                "curl -u ana:*** https://x.org",
            ),
            ("curl --user ana:s3 x", "curl --user ana:*** x"),
            ("curl --user=ana:s3 x", "curl --user=ana:*** x"),
            ("curl -uana:s3 x", "curl -uana:*** x"),
            ("curl -u 'ana:s3 x' y", "curl -u 'ana:***' y"),
            ("curl --proxy-user px:s3 x", "curl --proxy-user px:*** x"),
            ("curl -U px:s4 x", "curl -U px:*** x"),
            // Se acepta tapar de más.
            ("docker run -u 1000:1000 img", "docker run -u 1000:*** img"),
        ];
        for (input, expected) in cases {
            assert_eq!(hide_secrets(input), expected, "{input}");
        }
    }

    // Controles: lo que ya se hace bien o no es una contraseña.
    #[test]
    fn leaves_other_u_options_alone() {
        let cases = [
            (
                "curl --header 'Authorization: Basic YW5h'",
                "curl --header 'Authorization: ***'",
            ),
            ("sort -u lista.txt", "sort -u lista.txt"),
            ("date -u +%H", "date -u +%H"),
            (
                "mysql --password=s3 -u yo db",
                "mysql --password=*** -u yo db",
            ),
        ];
        for (input, expected) in cases {
            assert_eq!(hide_secrets(input), expected, "{input}");
        }
    }
}
