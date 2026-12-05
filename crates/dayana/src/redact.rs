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
// shortcut: un secreto como argumento suelto (--token abc, mysql -pclave, docker login … clave) queda a la vista, y también la contraseña de un `-u` en un grupo que acaba en `=` (`-uana=x:clave`, se toma por una opción larga de un guion como `-url=`) o escrita con `$VAR`; se tapa de más el valor con `:` de otros `-u`/`-U` (`docker -u 1000:1000`, `ls -lu a:b`, `grep -U 'a:b'`); en Windows, `cmdkey`, `net use` sin `/password` y contraseñas sueltas fuera de las órdenes anteriores; ampliar si aparece en actions
pub(crate) fn hide_secrets(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let line = line_context(text, rest);
        if at_windows_cmd_boundary(&out)
            && let Some(tail) = hide_reg_add_command(&mut out, rest)
                .or_else(|| hide_net_user_password(&mut out, rest))
        {
            rest = tail;
            continue;
        }
        if at_token_boundary(&out)
            && let Some(tail) = hide_windows_slash_value(&mut out, rest, line)
                .or_else(|| hide_psexec_password(&mut out, rest, line))
        {
            rest = tail;
            continue;
        }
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

/// Inicio de una orden de `cmd` en el registro: tras `;|&()` o tras `/c` (no un espacio suelto en prosa).
fn at_windows_cmd_boundary(out: &str) -> bool {
    if out.is_empty() || out.ends_with(|c: char| WORD_SEPARATORS.contains(c)) {
        return true;
    }
    let tail = out.trim_end_matches([' ', '\t']);
    tail.ends_with("/c") || tail.ends_with("/C")
}

fn at_token_boundary(out: &str) -> bool {
    out.is_empty() || out.ends_with(|c: char| c.is_whitespace() || WORD_SEPARATORS.contains(c))
}

fn line_context<'a>(text: &'a str, rest: &'a str) -> &'a str {
    let pos = text.len() - rest.len();
    let start = text[..pos].rfind('\n').map(|i| i + 1).unwrap_or(0);
    let end = rest.find('\n').map(|i| pos + i).unwrap_or(text.len());
    &text[start..end]
}

fn line_has_windows_password_context(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    lower.contains("schtasks")
        || lower.contains("net use")
        || lower.contains("runas")
        || lower.contains("psexec")
}

fn match_prefix_ci<'a>(word: &'a str, prefix: &str) -> Option<&'a str> {
    word.get(..prefix.len())
        .filter(|h| h.eq_ignore_ascii_case(prefix))
        .map(|_| &word[prefix.len()..])
}

/// Sustituye la siguiente palabra de shell por `***` y devuelve lo que sigue.
fn hide_next_shell_word<'t>(out: &mut String, rest: &'t str) -> &'t str {
    let value = rest.trim_start_matches([' ', '\t']);
    out.push_str(&rest[..rest.len().saturating_sub(value.len())]);
    let end = word_end(value);
    if end > 0 {
        out.push_str(HIDDEN);
    }
    &value[end..]
}

fn after_net_executable(word: &str) -> Option<&str> {
    if let Some(tail) = match_prefix_ci(word, "net1") {
        if tail.is_empty() || tail.starts_with(char::is_whitespace) || tail.starts_with('.') {
            return Some(tail.trim_start());
        }
        return None;
    }
    if let Some(tail) = match_prefix_ci(word, "net.exe") {
        return Some(tail.trim_start());
    }
    let tail = match_prefix_ci(word, "net")?;
    if !tail.is_empty() && !tail.starts_with(char::is_whitespace) && !tail.starts_with('.') {
        return None;
    }
    Some(tail.trim_start())
}

/// Si `rest` es `net user <usuario> <clave>…`, devuelve lo que sigue a la clave.
fn hide_net_user_password<'t>(out: &mut String, rest: &'t str) -> Option<&'t str> {
    let gap = rest.len() - rest.trim_start().len();
    let word = rest.trim_start();
    let after_net = after_net_executable(word)?;
    let after_user = match_prefix_ci(after_net, "user")?;
    if !after_user.is_empty() && !after_user.starts_with(char::is_whitespace) {
        return None;
    }
    let after_user = after_user.trim_start();
    let user_len = word_end(after_user);
    if user_len == 0 {
        return None;
    }
    let after_name = after_user[user_len..].trim_start();
    if after_name.is_empty() {
        return None;
    }
    let pwd_len = word_end(after_name);
    if pwd_len == 0 {
        return None;
    }
    let pwd = &after_name[..pwd_len];
    if pwd == "*"
        || pwd.len() >= 2 && pwd.starts_with('/') && match_prefix_ci(pwd, "/add").is_some()
        || match_prefix_ci(pwd, "/delete").is_some()
        || match_prefix_ci(pwd, "/domain").is_some()
    {
        return None;
    }
    let pwd_off = gap + (word.len() - after_name.len());
    out.push_str(&rest[..pwd_off]);
    Some(hide_next_shell_word(out, &rest[pwd_off..]))
}

fn hide_windows_slash_value<'t>(out: &mut String, rest: &'t str, line: &str) -> Option<&'t str> {
    if !line_has_windows_password_context(line) {
        return None;
    }
    let gap = rest.len() - rest.trim_start().len();
    let word = rest.trim_start();
    let (pfx, colon) = if let Some(tail) = match_prefix_ci(word, "/password:") {
        ("/password:", tail)
    } else if let Some(tail) = match_prefix_ci(word, "/pass:") {
        ("/pass:", tail)
    } else if let Some(tail) = match_prefix_ci(word, "/rp:") {
        ("/rp:", tail)
    } else if match_prefix_ci(word, "/rp").is_some() {
        let tail = &word["/rp".len()..];
        if !tail.is_empty() && !tail.starts_with(char::is_whitespace) {
            return None;
        }
        out.push_str(&rest[..gap + word.len() - tail.len()]);
        return Some(hide_next_shell_word(out, tail));
    } else if let Some(tail) = match_prefix_ci(word, "/p:") {
        ("/p:", tail)
    } else if match_prefix_ci(word, "/p").is_some() {
        let tail = &word["/p".len()..];
        if !tail.is_empty() && !tail.starts_with(char::is_whitespace) {
            return None;
        }
        out.push_str(&rest[..gap + word.len() - tail.len()]);
        return Some(hide_next_shell_word(out, tail));
    } else {
        return None;
    };
    if !colon.is_empty() && !colon.starts_with(char::is_whitespace) {
        let end = word_end(colon);
        out.push_str(&rest[..gap + pfx.len()]);
        if end > 0 {
            out.push_str(HIDDEN);
        }
        return Some(&rest[gap + pfx.len() + end..]);
    }
    out.push_str(&rest[..gap + pfx.len()]);
    Some(hide_next_shell_word(out, colon))
}

fn hide_psexec_password<'t>(out: &mut String, rest: &'t str, line: &str) -> Option<&'t str> {
    if !line.to_ascii_lowercase().contains("psexec") {
        return None;
    }
    let gap = rest.len() - rest.trim_start().len();
    let word = rest.trim_start();
    let tail = match_prefix_ci(word, "-p")?;
    if !tail.is_empty() && !tail.starts_with(char::is_whitespace) {
        return None;
    }
    out.push_str(&rest[..gap + word.len() - tail.len()]);
    Some(hide_next_shell_word(out, tail))
}

fn reg_value_name_is_secret(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    ["password", "passwd", "pwd", "secret"]
        .iter()
        .any(|needle| lower.contains(needle))
}

fn reg_add_has_secret_value_name(cmd: &str) -> bool {
    let lower = cmd.to_ascii_lowercase();
    let mut at = 0;
    while let Some(rel) = lower[at..].find("/v") {
        let i = at + rel + 2;
        let after = cmd[i..].trim_start_matches([' ', '\t']);
        let end = word_end(after);
        if reg_value_name_is_secret(&after[..end]) {
            return true;
        }
        at = i;
    }
    false
}

fn hide_reg_add_d_values(cmd: &str) -> String {
    let mut out = String::with_capacity(cmd.len());
    let mut rest = cmd;
    while !rest.is_empty() {
        let pad = rest.len() - rest.trim_start().len();
        let word = rest.trim_start();
        if match_prefix_ci(word, "/d").is_some() {
            let taken = pad + "/d".len();
            out.push_str(&rest[..taken]);
            rest = hide_next_shell_word(&mut out, &rest[taken..]);
            continue;
        }
        let end = word_end(word);
        out.push_str(&rest[..pad + end]);
        rest = &rest[pad + end..];
    }
    out
}

fn hide_reg_add_command<'t>(out: &mut String, rest: &'t str) -> Option<&'t str> {
    let word = rest.trim_start();
    let after_reg = match_prefix_ci(word, "reg")?;
    if !after_reg.is_empty() && !after_reg.starts_with(char::is_whitespace) {
        return None;
    }
    let after_add = match_prefix_ci(after_reg.trim_start(), "add")?;
    if !after_add.is_empty() && !after_add.starts_with(char::is_whitespace) {
        return None;
    }
    let cmd_end = rest.find(['\n', ';']).unwrap_or(rest.len());
    let segment = &rest[..cmd_end];
    let inner = segment.trim_start();
    let inner_gap = segment.len() - inner.len();
    if !reg_add_has_secret_value_name(inner) {
        return None;
    }
    let redacted = hide_reg_add_d_values(inner);
    out.push_str(&segment[..inner_gap]);
    out.push_str(&redacted);
    Some(&rest[cmd_end..])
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

    // #107: contraseñas en órdenes habituales de Windows (RF-08.3).
    #[test]
    fn hides_the_password_in_net_user_commands() {
        let cases = [
            ("net user alice MyP@ss", "net user alice ***"),
            ("NET USER alice MyP@ss", "NET USER alice ***"),
            ("net1 user bob secret", "net1 user bob ***"),
            ("net.exe user carol clave", "net.exe user carol ***"),
            ("cmd /c net user dave pass", "cmd /c net user dave ***"),
            ("a & net user eve pw", "a & net user eve ***"),
            (r#"net user fred "p w""#, r#"net user fred ***"#),
            ("net user", "net user"),
            ("net user alice", "net user alice"),
            ("net user alice /add", "net user alice /add"),
            ("net user alice /delete", "net user alice /delete"),
            ("net user alice /domain", "net user alice /domain"),
            ("net user alice *", "net user alice *"),
        ];
        for (input, expected) in cases {
            assert_eq!(hide_secrets(input), expected, "{input}");
        }
    }

    #[test]
    fn hides_password_switches_on_windows_task_lines() {
        let cases = [
            (
                r"schtasks /create /tn x /tr y /ru u /rp MyPass",
                r"schtasks /create /tn x /tr y /ru u /rp ***",
            ),
            (
                r"schtasks /create /rp:MyPass /tn x",
                r"schtasks /create /rp:*** /tn x",
            ),
            (
                r"SCHTASKS /CREATE /PASSWORD:sec /tn x",
                r"SCHTASKS /CREATE /PASSWORD:*** /tn x",
            ),
            (
                r"schtasks /create /pass:sec /tn x",
                r"schtasks /create /pass:*** /tn x",
            ),
            (
                r"net use \\srv\share /user:dom\user /password:sec",
                r"net use \\srv\share /user:dom\user /password:***",
            ),
            (
                r"net use z: \\srv\share /p:clave",
                r"net use z: \\srv\share /p:***",
            ),
            (
                r"runas /user:dom\user /password:sec /savecred",
                r"runas /user:dom\user /password:*** /savecred",
            ),
            (r"runas /user:x /p sec cmd", r"runas /user:x /p *** cmd"),
            (
                r"psexec \\srv -u dom\user -p MySecret cmd.exe",
                r"psexec \\srv -u dom\user -p *** cmd.exe",
            ),
        ];
        for (input, expected) in cases {
            assert_eq!(hide_secrets(input), expected, "{input}");
        }
    }

    #[test]
    fn hides_reg_add_password_values() {
        let cases = [
            (
                r"reg add HKCU\Software\Foo /v MyPassword /d secret123",
                r"reg add HKCU\Software\Foo /v MyPassword /d ***",
            ),
            (
                r"reg add HKCU\Foo /d secret123 /v pwd",
                r"reg add HKCU\Foo /d *** /v pwd",
            ),
            (
                r"reg add HKCU\Foo /v Name /d value",
                r"reg add HKCU\Foo /v Name /d value",
            ),
        ];
        for (input, expected) in cases {
            assert_eq!(hide_secrets(input), expected, "{input}");
        }
    }

    #[test]
    fn leaves_unrelated_windows_text_alone() {
        let cases = [
            "findstr /p pattern file.txt",
            "msbuild /p:Configuration=Release",
            "The net user account was locked.",
            "Hi,\nplease review the password policy.\nThanks",
            "network user agent",
        ];
        let wrong: Vec<_> = cases
            .iter()
            .map(|input| (input, hide_secrets(input)))
            .filter(|(input, got)| got != *input)
            .collect();
        assert!(wrong.is_empty(), "(entrada, sale): {wrong:#?}");
    }
}
