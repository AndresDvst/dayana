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
/// Opciones largas cuyo valor es `usuario:contraseña` (curl), tras `=` o un blanco. Las cortas
/// (`-u`, `-U`) van en [`user_option`], también dentro de un grupo (`-sSu`).
const USER_OPTIONS: [&str; 2] = ["--proxy-user", "--user"];
/// Lo que, además de un blanco, empieza una palabra de shell (`a;curl -u`, `$(curl -u`).
const WORD_SEPARATORS: &str = ";&|()<>`";

/// Cambia por `***` los secretos escritos de formas conocidas: el valor tras `Bearer ` y tras
/// `Authorization:`, los `clave=valor` y `clave: valor` de `SECRET_NAMES` (también en la *query* de
/// una URL), el usuario y la contraseña de una URL (`esquema://***@`) y la contraseña de las
/// opciones de usuario de curl (`-u ana:***`).
// shortcut: un secreto como argumento suelto (--token abc, mysql -pclave, docker login … clave) queda a la vista, y también la contraseña de un `-u` en un grupo que acaba en `=` (`-uana=x:clave`, se toma por una opción larga de un guion como `-url=`) o escrita con `$VAR`; se tapa de más el valor con `:` de otros `-u`/`-U` (`docker -u 1000:1000`, `ls -lu a:b`, `grep -U 'a:b'`); ampliar si aparece en actions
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
        if (out.is_empty()
            || out.ends_with(|c: char| c.is_whitespace() || WORD_SEPARATORS.contains(c)))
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

/// Si `word` empieza por una opción de usuario, lo que sigue a la opción: las de `USER_OPTIONS`,
/// tras `=` o antes de un blanco; las cortas, en un grupo `-` + letras ASCII, a partir de su primera
/// `u`/`U`, porque curl toma como valor el resto de la palabra (`-sSuana:x`) o, si no queda nada, la
/// siguiente (`-sSu ana:x`).
fn user_option(word: &str) -> Option<&str> {
    if let Some(after) = USER_OPTIONS.iter().find_map(|o| word.strip_prefix(o)) {
        return after.strip_prefix('=').or_else(|| {
            (after.is_empty() || after.starts_with(char::is_whitespace)).then_some(after)
        });
    }
    let letters = word.strip_prefix('-')?;
    let run = letters.len()
        - letters
            .trim_start_matches(|c: char| c.is_ascii_alphabetic())
            .len();
    let u = letters[..run].find(['u', 'U'])?;
    // `-url=`, `-user=`: una opción larga de un guion (Go), no un grupo de cortas.
    if run > 1 && letters[run..].starts_with('=') {
        return None;
    }
    Some(&letters[u + 1..])
}

/// Copia los blancos y lee el valor como una palabra de shell; si lleva `:`, copia hasta el primero
/// y pone `***` en vez del resto de la palabra. Un valor que empieza por `+` es un formato
/// (`date -u +%H:%M`) y se deja. Devuelve lo que sigue.
fn hide_password<'t>(out: &mut String, rest: &'t str) -> &'t str {
    let value = rest.trim_start();
    out.push_str(&rest[..rest.len() - value.len()]);
    if value.starts_with('+') {
        return value;
    }
    let end = word_end(value);
    let Some(colon) = value[..end].find(':') else {
        return value;
    };
    out.push_str(&value[..=colon]);
    if colon + 1 < end {
        out.push_str(HIDDEN);
    }
    &value[end..]
}

/// Dónde acaba la palabra de shell que empieza `text`: en el primer blanco o `WORD_SEPARATORS`
/// fuera de comillas, saltando lo escapado con `\` (fuera de comillas y dentro de `"…"`). Con una
/// comilla sin cerrar, al final: así se tapa de más y no de menos.
fn word_end(text: &str) -> usize {
    let mut quote = None;
    let mut chars = text.char_indices();
    while let Some((i, c)) = chars.next() {
        match (quote, c) {
            (None, c) if c.is_whitespace() || WORD_SEPARATORS.contains(c) => return i,
            (None | Some('"'), '\\') => {
                chars.next();
            }
            (None, '"' | '\'') => quote = Some(c),
            (Some(q), c) if c == q => quote = None,
            _ => {}
        }
    }
    text.len()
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
            ("curl -u 'ana:s3 x' y", "curl -u 'ana:*** y"),
            ("curl --proxy-user px:s3 x", "curl --proxy-user px:*** x"),
            ("curl -U px:s4 x", "curl -U px:*** x"),
            // Se acepta tapar de más.
            ("docker run -u 1000:1000 img", "docker run -u 1000:*** img"),
        ];
        for (input, expected) in cases {
            assert_eq!(hide_secrets(input), expected, "{input}");
        }
    }

    // G2 de M7d-2a (SEC, PT, SF MEDIO): grupos de opciones cortas, separadores de shell, el valor como
    // palabra de shell (comillas y `\"`), cualquier blanco y Unicode pegado.
    #[test]
    fn hides_the_password_in_the_shell_forms_of_user_options() {
        let cases = [
            ("curl -su ana:s3 x", "curl -su ana:*** x"),
            ("curl -sSu ana:s3 x", "curl -sSu ana:*** x"),
            ("curl -fsSLuana:s3 x", "curl -fsSLuana:*** x"),
            ("curl -Lu px:s3", "curl -Lu px:***"),
            ("a;curl -u x:y", "a;curl -u x:***"),
            ("a&&curl -u x:y", "a&&curl -u x:***"),
            ("a;-uana:s3", "a;-uana:***"),
            ("a|-u x:y", "a|-u x:***"),
            ("$(-u x:y)", "$(-u x:***)"),
            ("`-u x:y`", "`-u x:***`"),
            ("curl -u ana:s3;ls", "curl -u ana:***;ls"),
            (r#"curl -u ana:"p w" x"#, "curl -u ana:*** x"),
            (r#"curl -u "ana:p\"w" x"#, r#"curl -u "ana:*** x"#),
            (r#"curl --user "ana:s3" x"#, r#"curl --user "ana:*** x"#),
            (r#"curl -u"ana:s3" x"#, r#"curl -u"ana:*** x"#),
            ("curl -u 'ana:s3 sin cerrar", "curl -u 'ana:***"),
            ("curl -u\tana:s3 x", "curl -u\tana:*** x"),
            ("curl --user\nana:x", "curl --user\nana:***"),
            ("curl --user\tana:x", "curl --user\tana:***"),
            ("curl --user", "curl --user"),
            ("curl -u", "curl -u"),
            ("curl -u ana: x", "curl -u ana: x"),
            ("curl --proxy-user=px:s3 x", "curl --proxy-user=px:*** x"),
            ("curl -uñandú:clave x", "curl -uñandú:*** x"),
            ("curl -u ñ:clave", "curl -u ñ:***"),
            ("curl -u=ana:s3", "curl -u=ana:***"),
        ];
        let wrong: Vec<_> = cases
            .iter()
            .map(|(input, expected)| (input, hide_secrets(input), expected))
            .filter(|(_, got, expected)| got != *expected)
            .collect();
        assert!(wrong.is_empty(), "(entrada, sale, se esperaba): {wrong:#?}");
    }

    // Controles de la G2 de M7d-2a: opciones que empiezan por `u` sin ser `usuario:contraseña`.
    #[test]
    fn leaves_alone_options_that_only_look_like_user_options() {
        let cases = [
            "curl --user-agent x:y h",
            // `--username` no es de curl; quien la usa pide la contraseña aparte (`--password`).
            "app --username a:b",
            "date -u +%H:%M",
            "ls -lu x",
            "sort -u",
            "sort -u a.txt",
            "tool -update a:b",
            "tool -url=http://h:8080/x",
            "ps -aux",
        ];
        let wrong: Vec<_> = cases
            .iter()
            .map(|input| (input, hide_secrets(input)))
            .filter(|(input, got)| got != *input)
            .collect();
        assert!(wrong.is_empty(), "(entrada, sale): {wrong:#?}");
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
