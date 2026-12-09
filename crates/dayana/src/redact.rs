//! Ocultar secretos en el texto que se enseña o se guarda.

use std::ops::Range;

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
/// Lo que, fuera de comillas dobles y además del salto de línea, acaba una orden de Windows.
const ORDER_SEPARATORS: &str = "&|<>;()";

/// Cambia por `***` los secretos escritos de formas conocidas: el valor tras `Bearer ` y tras
/// `Authorization:`, los `clave=valor` y `clave: valor` de `SECRET_NAMES` (también en la *query* de
/// una URL), el usuario y la contraseña de una URL (`esquema://***@`) y la contraseña de las
/// opciones de usuario de curl (`-u ana:***`). Antes, las contraseñas de las órdenes de Windows
/// ([`hide_windows_passwords`]).
// shortcut: un secreto como argumento suelto (--token abc, mysql -pclave, docker login … clave) queda a la vista, y también la contraseña de un `-u` en un grupo que acaba en `=` (`-uana=x:clave`, se toma por una opción larga de un guion como `-url=`) o escrita con `$VAR`; se tapa de más el valor con `:` de otros `-u`/`-U` (`docker -u 1000:1000`, `ls -lu a:b`, `grep -U 'a:b'`); ampliar si aparece en actions
pub(crate) fn hide_secrets(text: &str) -> String {
    hide_known(&hide_windows_passwords(text, true))
}

/// [`hide_secrets`] para los parámetros de una elevación: van sin el programa y, como no pasan por
/// `cmd`, son un solo argv (`&` o `;` pueden ser parte de la contraseña).
pub(crate) fn hide_params(program: &str, params: &str) -> String {
    let head = format!("\"{program}\" ");
    let hidden = hide_known(&hide_windows_passwords(&format!("{head}{params}"), false));
    // Si hasta la ruta cambió, no se sabe dónde empiezan los parámetros: se tapan todos.
    match hidden.strip_prefix(&head) {
        Some(rest) => rest.to_owned(),
        None => HIDDEN.to_owned(),
    }
}

/// Pasada previa (#107): tapa en las órdenes de Windows las palabras que son contraseña, y solo
/// ellas. Lineal. Con `cmd`, el texto se parte en órdenes como en `cmd` (solo `"` entrecomilla y
/// `^` escapa; `^` antes de un salto de línea lo une con la línea siguiente); sin él es un solo argv.
/// Con `cmd` no se sabe si un `sudo` es la herramienta propia (un solo argv: `&` es parte de la clave)
/// o texto de `run_command` (que `cmd` parte en `&`): se hacen las dos lecturas y se tapa la unión de
/// los rangos, que es tapar de más y nunca de menos.
// shortcut: quedan a la vista `cmdkey`, la orden que va tras `psexec`, `for`, `if` o `@`, `-File`/`-EncodedCommand` de PowerShell, la orden de PowerShell tras `Invoke-Expression`, `iex`, `Start-Process` o una variable (solo se ven `-c 'orden'` y `-c "& { orden }"`), `cmd /c"…"` pegado, un programa con espacios tras una sola comilla de `cmd /c "`, lo que sigue a un `;()` sin comillas dentro de una clave, las opciones tras una redirección en medio de la orden y las líneas que siguen a una comilla sin cerrar; ampliar si aparece en actions; tras un `sudo` se tapa de más: la unión de leerlo como un solo argv y como órdenes de `cmd` (`a & sudo net user x p & b` tapa también lo que sigue a `p`)
fn hide_windows_passwords(text: &str, cmd: bool) -> String {
    let mut hidden = scan(text, cmd, true);
    if cmd {
        hidden.extend(scan(text, cmd, false));
    }
    // Unión: ordenados y sin solapes, para que cada secreto salga con un solo `***`.
    hidden.sort_by_key(|r| (r.start, r.end));
    let mut merged: Vec<Range<usize>> = Vec::with_capacity(hidden.len());
    for range in hidden {
        match merged.last_mut() {
            Some(last) if range.start < last.end => last.end = last.end.max(range.end),
            _ => merged.push(range),
        }
    }
    let mut out = String::with_capacity(text.len());
    let mut from = 0;
    for range in merged {
        out.push_str(&text[from..range.start]);
        out.push_str(HIDDEN);
        from = range.end;
    }
    out.push_str(&text[from..]);
    out
}

/// Los rangos de `text` que son contraseña. `sudo_argv`: tras `sudo`, el resto de la línea es un solo
/// argv (la herramienta `sudo` no pasa por `cmd`); si no, los separadores de `cmd` siguen cortando.
fn scan(text: &str, cmd: bool, sudo_argv: bool) -> Vec<Range<usize>> {
    let ends = |c: char, split: bool| c.is_whitespace() || (split && ORDER_SEPARATORS.contains(c));
    let mut hidden = Vec::new();
    let mut order = Order::default();
    // `wrapped`: dentro de las comillas que envuelven la orden de `cmd /c` o `runas`, que no son
    // parte de ninguna palabra.
    let (mut start, mut quoted, mut wrapped) = (None, false, false);
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        let split = cmd && order.argv == Argv::Split;
        if quoted {
            quoted = c != '"';
            continue;
        }
        // `^` + salto de línea: la orden sigue en la línea siguiente, sin acabar la palabra.
        if split
            && c == '^'
            && let Some(&(_, n)) = chars.peek()
            && matches!(n, '\n' | '\r')
        {
            chars.next();
            if n == '\r' {
                chars.next_if(|&(_, n)| n == '\n');
            }
            continue;
        }
        // `""C:\a b\x.exe" …"`: la segunda comilla ya es la del programa.
        let opens = c == '"' && start.is_none() && order.wraps() && !text[..i].ends_with('"');
        let closes = c == '"' && wrapped && chars.peek().is_none_or(|&(_, n)| ends(n, split));
        if opens {
            wrapped = true;
        } else if closes || ends(c, split) {
            if let Some(from) = start.take() {
                order.word(text, from..i, &mut hidden, sudo_argv);
            }
            wrapped &= !closes;
            if (split && ORDER_SEPARATORS.contains(c)) || (cmd && matches!(c, '\n' | '\r')) {
                std::mem::take(&mut order).close(&mut hidden);
                wrapped &= !matches!(c, '\n' | '\r');
            }
        } else {
            start.get_or_insert(i);
            quoted = c == '"';
            if split && c == '^' {
                chars.next_if(|&(_, n)| !n.is_whitespace());
            }
        }
    }
    if let Some(from) = start {
        order.word(text, from..text.len(), &mut hidden, sudo_argv);
    }
    order.close(&mut hidden);
    hidden
}

/// Cómo se parte lo que sigue a `sudo`: como órdenes de `cmd` o como un solo argv.
#[derive(Debug, Default, PartialEq, Eq)]
enum Argv {
    #[default]
    Split,
    One,
}

/// Lo que se sabe de la orden que se está leyendo: qué se espera de su siguiente palabra.
#[derive(Debug, Default)]
enum Expect {
    #[default]
    Program,
    Sudo,
    Runas,
    /// Las opciones de `cmd`, hasta `/c` o `/k`.
    Cmd,
    CmdProgram,
    Net,
    /// `net user`, con los argumentos que no son opciones ya vistos.
    NetUser(usize),
    /// `net use`, y si ya salió el recurso `\\…`.
    NetUse(bool),
    Schtasks,
    Psexec,
    Reg,
    RegAdd,
    /// `start` y `call`: la siguiente palabra que no es una opción es la orden. `title_pending`: aún
    /// puede venir el título entre comillas de `start` (`start "t" orden`).
    Launcher {
        title_pending: bool,
    },
    /// El valor de una opción de `start` que lo lleva (`/d dir`): no es el título ni la orden, salvo que
    /// sea un programa conocido (se tapa de más, nunca de menos).
    LauncherValue {
        title_pending: bool,
    },
    /// `powershell` y `pwsh`: la orden va tras `-c`/`-Command` o es la primera palabra que la sea.
    Powershell,
    Nothing,
}

#[derive(Default)]
struct Order {
    expect: Expect,
    /// La siguiente palabra es el valor de una opción de contraseña.
    password_next: bool,
    /// La opción de `reg add` (`/v` o `/d`) cuyo valor viene ahora.
    reg_option: Option<char>,
    reg_secret: bool,
    reg_data: Vec<Range<usize>>,
    /// Tras `sudo` (si `sudo_argv`): el resto de la línea es un solo argv, sin separadores de `cmd`.
    argv: Argv,
}

impl Order {
    /// Si una comilla que abra la siguiente palabra envuelve una orden entera.
    fn wraps(&self) -> bool {
        !self.password_next && matches!(self.expect, Expect::Runas | Expect::CmdProgram)
    }

    fn word(
        &mut self,
        text: &str,
        at: Range<usize>,
        hidden: &mut Vec<Range<usize>>,
        sudo_argv: bool,
    ) {
        let raw = &text[at.clone()];
        // `^` (y su salto de línea) no cambia el programa ni el subcomando para `cmd`: `n^et` es `net`.
        let word = raw.replace(['"', '^', '\r', '\n'], "").to_ascii_lowercase();
        // El valor conserva el `^`: es parte de la clave (`*^`, `^/x`, `/p:^`) y quitarlo la destapa.
        let value = raw.replace(['"', '\r', '\n'], "").to_ascii_lowercase();
        let option = word.starts_with('/');
        let value_option = value.starts_with('/');
        if std::mem::take(&mut self.password_next) && !value_option {
            if value != "*" {
                hidden.push(at);
            }
            return;
        }
        match self.expect {
            // `{` suelta (`& { net user a x }`): la orden viene después.
            Expect::Program | Expect::CmdProgram if is_block_open(&word) => {}
            Expect::Program | Expect::CmdProgram => self.expect = program(&word),
            Expect::Sudo if option || word.starts_with('-') => {}
            Expect::Sudo => {
                self.expect = program(&word);
                self.argv = if sudo_argv { Argv::One } else { Argv::Split };
            }
            Expect::Runas if option => self.switch(&word, &value, raw, at, hidden),
            Expect::Runas => self.expect = program(&word),
            Expect::Launcher { title_pending } if option => {
                if matches!(word.as_str(), "/d" | "/node" | "/affinity") {
                    self.expect = Expect::LauncherValue { title_pending };
                }
            }
            // `call` no tiene `/d`, pero `call /d net user …` no debe dejar la clave a la vista: si lo
            // que sigue es un programa conocido, se toma por la orden y no por el valor.
            Expect::LauncherValue { title_pending } => {
                self.expect = match program(&word) {
                    Expect::Nothing => Expect::Launcher { title_pending },
                    known => known,
                };
            }
            // El título de `start "t" orden`: una palabra entre comillas que no es un programa conocido.
            Expect::Launcher {
                title_pending: true,
            } if raw.starts_with('"') && matches!(program(&word), Expect::Nothing) => {
                self.expect = Expect::Launcher {
                    title_pending: false,
                };
            }
            Expect::Launcher { .. } => self.expect = program(&word),
            Expect::Powershell if is_command_switch(&word) => self.expect = Expect::CmdProgram,
            Expect::Powershell if word.starts_with('-') => {}
            // Un valor de otra opción (`-ExecutionPolicy Bypass`) no es la orden: se sigue buscando.
            Expect::Powershell => {
                let next = program(&word);
                if !matches!(next, Expect::Nothing) {
                    self.expect = next;
                }
            }
            Expect::Cmd if word == "/c" || word == "/k" => self.expect = Expect::CmdProgram,
            Expect::Cmd if option => {}
            Expect::Net if word == "user" || word == "users" => self.expect = Expect::NetUser(0),
            Expect::Net if word == "use" => self.expect = Expect::NetUse(false),
            Expect::NetUser(seen) if !value_option => {
                // El primero es el usuario; el segundo, la clave.
                if seen == 1 && value != "*" {
                    hidden.push(at);
                }
                self.expect = Expect::NetUser(seen + 1);
            }
            // `/p` aquí es `/persistent`.
            Expect::NetUse(_) if word.starts_with("/password") => {
                self.switch(&word, &value, raw, at, hidden);
            }
            Expect::NetUse(true) if !value_option && value != "*" => hidden.push(at),
            Expect::NetUse(false) if word.starts_with(r"\\") => self.expect = Expect::NetUse(true),
            Expect::NetUser(_) | Expect::NetUse(_) => {}
            Expect::Schtasks => self.switch(&word, &value, raw, at, hidden),
            Expect::Psexec => self.password_next = word == "-p",
            Expect::Reg if word == "add" => self.expect = Expect::RegAdd,
            Expect::RegAdd => match self.reg_option.take() {
                Some('v') => {
                    self.reg_secret |= ["password", "passwd", "pwd", "secret", "token", "apikey"]
                        .iter()
                        .any(|name| word.contains(name));
                }
                Some(_) => self.reg_data.push(at),
                None if word == "/v" => self.reg_option = Some('v'),
                None if word == "/d" => self.reg_option = Some('d'),
                None => {}
            },
            Expect::Cmd | Expect::Net | Expect::Reg | Expect::Nothing => {
                self.expect = Expect::Nothing;
            }
        }
    }

    /// `/pass`, `/password`, `/rp` y `/p`, con el valor tras `:` o en la palabra siguiente.
    fn switch(
        &mut self,
        word: &str,
        literal: &str,
        raw: &str,
        at: Range<usize>,
        hidden: &mut Vec<Range<usize>>,
    ) {
        let name = word.split_once(':').map_or(word, |(name, _)| name);
        let value = literal.split_once(':').map(|(_, value)| value);
        if !matches!(name, "/pass" | "/password" | "/rp" | "/p") {
            return;
        }
        match value {
            None => self.password_next = true,
            Some("" | "*") => {}
            Some(_) => {
                if let Some(colon) = raw.find(':') {
                    hidden.push(at.start + colon + 1..at.end);
                }
            }
        }
    }

    /// Los `/d` de `reg add` se tapan al final: el `/v` que los delata puede ir detrás.
    fn close(self, hidden: &mut Vec<Range<usize>>) {
        if self.reg_secret {
            hidden.extend(self.reg_data);
        }
    }
}

/// Qué esperar tras el programa `word` (en minúsculas y sin comillas), con o sin ruta y `.exe`.
fn program(word: &str) -> Expect {
    // `'net` y `{net` (PowerShell): las comillas simples y la llave no son parte del programa.
    let word = word.trim_matches('\'').trim_start_matches('{');
    let name = word.rsplit(['\\', '/']).next().unwrap_or(word);
    match name.strip_suffix(".exe").unwrap_or(name) {
        "sudo" | "gsudo" => Expect::Sudo,
        "runas" => Expect::Runas,
        "cmd" => Expect::Cmd,
        "net" | "net1" => Expect::Net,
        "schtasks" => Expect::Schtasks,
        "psexec" | "psexec64" => Expect::Psexec,
        "reg" => Expect::Reg,
        "start" => Expect::Launcher {
            title_pending: true,
        },
        "call" => Expect::Launcher {
            title_pending: false,
        },
        "powershell" | "pwsh" => Expect::Powershell,
        _ => Expect::Nothing,
    }
}

/// Una palabra que solo abre un bloque o una cadena de PowerShell (`{`, `'`).
fn is_block_open(word: &str) -> bool {
    !word.is_empty() && word.chars().all(|c| matches!(c, '{' | '\''))
}

/// `-c` o `-Command` de PowerShell (con `/` también, y abreviado: PowerShell acepta el prefijo).
fn is_command_switch(word: &str) -> bool {
    word.strip_prefix(['-', '/'])
        .is_some_and(|name| !name.is_empty() && "command".starts_with(name))
}

fn hide_known(text: &str) -> String {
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
    use super::{hide_params, hide_secrets};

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

    fn check(cases: &[(&str, &str)]) {
        let wrong: Vec<_> = cases
            .iter()
            .map(|(input, expected)| (input, hide_secrets(input), expected))
            .filter(|(_, got, expected)| got != *expected)
            .collect();
        assert!(wrong.is_empty(), "(entrada, sale, se esperaba): {wrong:#?}");
    }

    // G2 del #107: cada orden se mira aparte y solo se tapa la palabra que es contraseña.
    #[test]
    fn splits_windows_orders_and_hides_only_the_password() {
        check(&[
            (
                r"reg add HKCU\F /v pwd /d x & echo ok",
                r"reg add HKCU\F /v pwd /d *** & echo ok",
            ),
            (
                r"reg add HKCU\F /v pwd /d x >nul",
                r"reg add HKCU\F /v pwd /d *** >nul",
            ),
            (
                r"reg add HKCU\F /v pwd /d x 2>&1",
                r"reg add HKCU\F /v pwd /d *** 2>&1",
            ),
            ("(reg add K /v pwd /d x)", "(reg add K /v pwd /d ***)"),
            (r#"reg add K /v pwd /d "ab;cd""#, "reg add K /v pwd /d ***"),
            (
                "reg add K /v pwd /d s & curl -u a:b h",
                "reg add K /v pwd /d *** & curl -u a:*** h",
            ),
            (
                r"reg add K\Run /v Upd /d evil.exe & findstr /v password f",
                r"reg add K\Run /v Upd /d evil.exe & findstr /v password f",
            ),
            (
                r#"reg add K /v "Api Token" /d x /f"#,
                r#"reg add K /v "Api Token" /d *** /f"#,
            ),
            ("reg add K /v apikey /d x", "reg add K /v apikey /d ***"),
            ("reg.exe add K /v pwd /d x", "reg.exe add K /v pwd /d ***"),
            ("net user a it's & del x", "net user a *** & del x"),
            (
                r#"net user a "x\" & del /s C:\datos"#,
                r"net user a *** & del /s C:\datos",
            ),
            ("net user ana Pa^&ss & ver", "net user ana *** & ver"),
            (
                "net user ana\nshutdown /s /t 0",
                "net user ana\nshutdown /s /t 0",
            ),
            ("echo a\nnet user ana Clave", "echo a\nnet user ana ***"),
            (
                "echo a\r\nnet user ana Clave\r\nver",
                "echo a\r\nnet user ana ***\r\nver",
            ),
        ]);
    }

    #[test]
    fn finds_the_windows_program_behind_prefixes_paths_and_quotes() {
        check(&[
            ("sudo net user ana Clave", "sudo net user ana ***"),
            ("sudo reg add K /v pwd /d x", "sudo reg add K /v pwd /d ***"),
            ("runas net user ana Clave", "runas net user ana ***"),
            (
                r#"runas /user:x "net user ana Clave""#,
                r#"runas /user:x "net user ana ***""#,
            ),
            (
                r"C:\Windows\System32\net.exe user ana Clave",
                r"C:\Windows\System32\net.exe user ana ***",
            ),
            (
                r#""C:\Windows\System32\net.exe" user ana Clave"#,
                r#""C:\Windows\System32\net.exe" user ana ***"#,
            ),
            (
                r#"cmd /c "net user ana Clave""#,
                r#"cmd /c "net user ana ***""#,
            ),
            (
                r#"cmd.exe /d /k "net user ana Clave" & del x"#,
                r#"cmd.exe /d /k "net user ana ***" & del x"#,
            ),
            (
                r#"cmd /c "reg add K /v pwd /d "a b" /f""#,
                r#"cmd /c "reg add K /v pwd /d *** /f""#,
            ),
            (
                r#"cmd /c ""C:\Program Files\x\net.exe" user ana Clave""#,
                r#"cmd /c ""C:\Program Files\x\net.exe" user ana ***""#,
            ),
            ("net1.exe user ana Clave", "net1.exe user ana ***"),
            ("net users ana Clave", "net users ana ***"),
            ("net user /domain ana Clave", "net user /domain ana ***"),
            ("net user /add ana Clave", "net user /add ana ***"),
            (
                "net user ana Clave /active:yes",
                "net user ana *** /active:yes",
            ),
            ("net user ana /active:yes", "net user ana /active:yes"),
            ("net user josé Contraseña1", "net user josé ***"),
            (r"net use \\s\r Clave /user:x", r"net use \\s\r *** /user:x"),
            (r"net use z: \\s\r * /user:x", r"net use z: \\s\r * /user:x"),
            (r"net use z: \\s\r /p:yes", r"net use z: \\s\r /p:yes"),
            (
                "schtasks /create /p s3 /tn x",
                "schtasks /create /p *** /tn x",
            ),
            (
                "schtasks /create /p:s3 /tn x",
                "schtasks /create /p:*** /tn x",
            ),
            ("schtasks /create /rp /tn x", "schtasks /create /rp /tn x"),
            ("runas /user:x /rp s3 cmd", "runas /user:x /rp *** cmd"),
            ("runas /user:x /pass:s3 cmd", "runas /user:x /pass:*** cmd"),
            ("The net user alice account", "The net user alice account"),
        ]);
    }

    // #107: un `sudo` no pasa por `cmd`: toda la línea es un solo argv y `&`, `|` o `^` son de la clave.
    #[test]
    fn a_sudo_line_is_one_argv_so_the_separators_belong_to_the_password() {
        check(&[
            ("sudo net user ana P&ss", "sudo net user ana ***"),
            ("sudo net user ana P|ss;(x)", "sudo net user ana ***"),
            ("gsudo net user ana Pa^&ss", "gsudo net user ana ***"),
            (
                "sudo reg add K /v pwd /d a&b",
                "sudo reg add K /v pwd /d ***",
            ),
        ]);
    }

    // #107 (ronda 1): `hide_secrets` también ve el texto de `run_command`, que `cmd` parte en `&`, `|`, `;`:
    // se tapa la unión de las dos lecturas y ninguna segunda orden deja su clave a la vista.
    #[test]
    fn a_sudo_line_in_run_command_text_still_splits_on_cmd_separators() {
        check(&[
            (
                "sudo net user ana X & net user bob Y",
                "sudo net user ana *** & net user bob ***",
            ),
            (
                "sudo net user ana X | net user bob Y",
                "sudo net user ana *** | net user bob ***",
            ),
            (
                "sudo net user ana X ; net user bob Y",
                "sudo net user ana *** ; net user bob ***",
            ),
            (
                "sudo net user ana X && net user bob Y",
                "sudo net user ana *** && net user bob ***",
            ),
            (
                "sudo cmd /c net user a x & net user b y",
                "sudo cmd /c net user a *** & net user b ***",
            ),
            (
                "sudo net user ana P & net user bob Q",
                "sudo net user ana *** & net user bob ***",
            ),
            // La clave con `&` pegado sigue tapada entera.
            ("sudo net user ana P&ss", "sudo net user ana ***"),
        ]);
    }

    // #107 (ronda 1): PowerShell con la orden entre comillas simples o en un bloque `& { … }`.
    #[test]
    fn finds_the_order_in_powershell_single_quotes_and_blocks() {
        check(&[
            (
                "powershell -c 'net user ana Clave'",
                "powershell -c 'net user ana ***",
            ),
            (
                r#"powershell -c "& { net user ana Clave }""#,
                r#"powershell -c "& { net user ana *** }""#,
            ),
            (
                "pwsh -Command 'reg add K /v pwd /d x'",
                "pwsh -Command 'reg add K /v pwd /d ***",
            ),
            // Lo que no lleva una clave se deja.
            ("powershell -c 'Get-Date'", "powershell -c 'Get-Date'"),
            (
                r#"powershell -c "& { Get-Date }""#,
                r#"powershell -c "& { Get-Date }""#,
            ),
        ]);
    }

    // #107: `^` justo antes del salto de línea continúa la orden en la línea siguiente.
    #[test]
    fn a_caret_before_a_newline_continues_the_order() {
        check(&[
            ("net user ana ^\nClave", "net user ana ^\n***"),
            ("net user ana ^\r\nClave", "net user ana ^\r\n***"),
            ("net user ana Pa^\nss", "net user ana ***"),
            ("net user ana Pa^\r\nss & ver", "net user ana *** & ver"),
            ("net user ana\nClave", "net user ana\nClave"),
            // Un `\r` suelto tras `^` también se une (se tapa de más, inocuo).
            ("net user ana Pa^\rss", "net user ana ***"),
            ("net user ana ^\rClave", "net user ana ^\r***"),
            // Tras `sudo` (un solo argv) el `^` + salto no une (el `^` es la clave), pero la otra lectura
            // sí (la clave es `Clave`): se tapan las dos.
            ("sudo net user ana ^\nClave", "sudo net user ana ***\n***"),
            ("sudo net user ana Pa^\r\nss", "sudo net user ana ***"),
        ]);
    }

    // #107 (decisión de Andrés, 2026-12-09): `^` dentro del programa o del subcomando no lo cambia para `cmd`
    // (`n^et` es `net`); se quita antes de comparar y la clave se tapa.
    #[test]
    fn a_caret_inside_the_program_or_subcommand_does_not_hide_the_order() {
        check(&[
            ("n^et user ana Clave", "n^et user ana ***"),
            ("net ^user ana Clave", "net ^user ana ***"),
            ("net us^er ana Clave", "net us^er ana ***"),
            ("^n^e^t user ana Clave", "^n^e^t user ana ***"),
            ("net1^ user ana Clave", "net1^ user ana ***"),
            ("ne^\nt user ana Clave", "ne^\nt user ana ***"),
            ("n^et use \\\\srv Clave", "n^et use \\\\srv ***"),
            ("net ^use \\\\srv Clave", "net ^use \\\\srv ***"),
            (
                "sc^htasks /cr^eate /ru x /r^p Clave",
                "sc^htasks /cr^eate /ru x /r^p ***",
            ),
            (
                "r^eg ad^d HKCU\\x /v Password /d Clave",
                "r^eg ad^d HKCU\\x /v Password /d ***",
            ),
            (
                "st^art /d dir n^et user ana Clave",
                "st^art /d dir n^et user ana ***",
            ),
            (
                "^st^art /d dir n^et user ana Clave",
                "^st^art /d dir n^et user ana ***",
            ),
            ("cm^d /c n^et user ana Clave", "cm^d /c n^et user ana ***"),
            ("sudo n^et user ana Clave", "sudo n^et user ana ***"),
            // Un `^` en la clave sigue tapado, con o sin `^` en el programa.
            ("n^et user ana Pa^ss", "n^et user ana ***"),
            ("net user ana Pa^ss", "net user ana ***"),
            ("net ^user ana Pa^&ss & ver", "net ^user ana *** & ver"),
        ]);
    }

    // #107: `start`, `call` y los intérpretes (`powershell`, `pwsh`) lanzan otra orden con su clave.
    #[test]
    fn finds_the_order_behind_start_call_and_powershell() {
        check(&[
            ("start net user ana Clave", "start net user ana ***"),
            (
                r#"start "t" /b net user ana Clave"#,
                r#"start "t" /b net user ana ***"#,
            ),
            (
                r#"start "" /wait net user ana Clave"#,
                r#"start "" /wait net user ana ***"#,
            ),
            ("call net user ana Clave", "call net user ana ***"),
            (
                "cmd /c start /wait net user ana Clave",
                "cmd /c start /wait net user ana ***",
            ),
            (
                r#"powershell -c "net user ana Clave""#,
                r#"powershell -c "net user ana ***""#,
            ),
            (
                "powershell -NoProfile -Command net user ana Clave",
                "powershell -NoProfile -Command net user ana ***",
            ),
            ("pwsh -c net user ana Clave", "pwsh -c net user ana ***"),
            (
                "powershell.exe net user ana Clave",
                "powershell.exe net user ana ***",
            ),
            (
                r#"powershell -c "reg add K /v pwd /d x""#,
                r#"powershell -c "reg add K /v pwd /d ***""#,
            ),
            // Lo que no lleva una clave se deja.
            ("start notepad a.txt", "start notepad a.txt"),
            ("call :label net user", "call :label net user"),
            ("powershell -c Get-Date", "powershell -c Get-Date"),
        ]);
    }

    // #107 (BAJO de la G2): variantes de la opción de orden de PowerShell y valores de otras opciones.
    #[test]
    fn finds_the_order_behind_powershell_option_variants() {
        check(&[
            (
                "powershell -ExecutionPolicy Bypass -c net user ana Clave",
                "powershell -ExecutionPolicy Bypass -c net user ana ***",
            ),
            (
                "powershell -NoProfile -ExecutionPolicy Bypass -Command net user ana Clave",
                "powershell -NoProfile -ExecutionPolicy Bypass -Command net user ana ***",
            ),
            (
                r#"powershell -co "net user ana Clave""#,
                r#"powershell -co "net user ana ***""#,
            ),
            ("pwsh -com net user ana Clave", "pwsh -com net user ana ***"),
            (
                "powershell /c net user ana Clave",
                "powershell /c net user ana ***",
            ),
            (
                "powershell /Command net user ana Clave",
                "powershell /Command net user ana ***",
            ),
            (
                "powershell -COMMAND net user ana Clave",
                "powershell -COMMAND net user ana ***",
            ),
            (
                "POWERSHELL.EXE -C net user ana Clave",
                "POWERSHELL.EXE -C net user ana ***",
            ),
            // Sin clave no se toca nada.
            (
                "powershell -ExecutionPolicy Bypass -c Get-Date",
                "powershell -ExecutionPolicy Bypass -c Get-Date",
            ),
        ]);
    }

    // #107 (BAJO de la G2): `start` con opciones que llevan valor (`/d dir`).
    #[test]
    fn finds_the_order_behind_start_options_with_a_value() {
        check(&[
            (
                r"start /d C:\x net user ana Clave",
                r"start /d C:\x net user ana ***",
            ),
            (
                r#"start /D "C:\a b" net user ana Clave"#,
                r#"start /D "C:\a b" net user ana ***"#,
            ),
            (
                r#"start "t" /d C:\x /wait net user ana Clave"#,
                r#"start "t" /d C:\x /wait net user ana ***"#,
            ),
            (
                r#"start /d C:\x "t" net user ana Clave"#,
                r#"start /d C:\x "t" net user ana ***"#,
            ),
            (
                r"start /node 1 /affinity 3 net user ana Clave",
                r"start /node 1 /affinity 3 net user ana ***",
            ),
            (
                r"start /d C:\x notepad a.txt",
                r"start /d C:\x notepad a.txt",
            ),
            // El valor al final de la línea: no hay orden y no se tapa nada.
            ("start /d", "start /d"),
            (r"start /d C:\x", r"start /d C:\x"),
            (r#"start "t" /node"#, r#"start "t" /node"#),
            // `call` no tiene `/d`: si lo que sigue es un programa conocido, es la orden. Para `start`
            // también (se tapa de más).
            ("call /d net user ana Clave", "call /d net user ana ***"),
            (
                r"call /d C:\x net user ana Clave",
                r"call /d C:\x net user ana ***",
            ),
            (
                "call /node 1 reg add K /v pwd /d x",
                "call /node 1 reg add K /v pwd /d ***",
            ),
            ("start /d net user ana Clave", "start /d net user ana ***"),
        ]);
    }

    // #107 (BAJO de la G2): `^` + salto de línea dentro de comillas; se tapa de más, nunca de menos.
    #[test]
    fn a_caret_and_newline_inside_quotes_stay_hidden() {
        check(&[
            ("net user ana \"Pa^\nss\"", "net user ana ***"),
            ("net user ana \"Pa^\r\nss\" & ver", "net user ana *** & ver"),
            ("net user \"a^\nb\" Clave", "net user \"a^\nb\" ***"),
            ("net user ana \"Pa^\nss\"\nver", "net user ana ***\nver"),
        ]);
    }

    // #107: la tubería (`|`) acaba la orden como `&`.
    #[test]
    fn a_pipe_ends_the_windows_order() {
        check(&[
            (
                "net user ana Clave | findstr ana",
                "net user ana *** | findstr ana",
            ),
            ("echo x | net user ana Clave", "echo x | net user ana ***"),
            (r#"net user ana "a|b" | more"#, "net user ana *** | more"),
            (
                r"reg add K /v pwd /d x | more",
                r"reg add K /v pwd /d *** | more",
            ),
        ]);
    }

    // Una elevación no pasa por `cmd` y sus parámetros van sin el programa.
    #[test]
    fn hides_elevation_params_as_one_argv() {
        let net = r"C:\Windows\System32\net.exe";
        assert_eq!(hide_params(net, "user ana Pa&ss;(w)"), "user ana ***");
        let winget = r"C:\Program Files\WindowsApps\x\winget.exe";
        assert_eq!(hide_params(winget, "install a.b"), "install a.b");
    }

    // #107: en un argv literal (`sudo …`, parámetros de una elevación) `^` es parte de la clave: quitarlo
    // no puede convertir `*^`, `^/secreto` o `/p:^` en «nada que tapar».
    #[test]
    fn a_caret_in_a_literal_argv_value_stays_part_of_the_password() {
        check(&[
            ("sudo net user ana *^", "sudo net user ana ***"),
            ("sudo net user ana ^*", "sudo net user ana ***"),
            ("sudo net user ana ^/secreto", "sudo net user ana ***"),
            (
                "sudo schtasks /create /p:^ /tn x",
                "sudo schtasks /create /p:*** /tn x",
            ),
            (
                "sudo runas /user:x /rp:^^ cmd",
                "sudo runas /user:x /rp:*** cmd",
            ),
            ("sudo net use \\\\srv *^", "sudo net use \\\\srv ***"),
            ("sudo psexec -p ^/x cmd", "sudo psexec -p *** cmd"),
        ]);
        let net = r"C:\Windows\System32\net.exe";
        assert_eq!(hide_params(net, "user ana *^"), "user ana ***");
        assert_eq!(hide_params(net, "user ana ^/secreto"), "user ana ***");
        let schtasks = r"C:\Windows\System32\schtasks.exe";
        assert_eq!(
            hide_params(schtasks, "/create /p:^ /tn x"),
            "/create /p:*** /tn x"
        );
        assert_eq!(
            hide_params(schtasks, "/create /rp:^^ /tn x"),
            "/create /rp:*** /tn x"
        );
        // El `^` del programa o del subcomando sigue sin cambiarlo.
        assert_eq!(hide_params(net, "u^ser ana Clave"), "u^ser ana ***");
    }

    // #107: el `^` solo se quita del nombre del programa y del subcomando; en un valor (`*^^`, `^^/x`,
    // `/p:^^`) forma parte de la clave también en modo cmd, y quitarlo la destapa.
    #[test]
    fn a_caret_in_a_cmd_value_stays_part_of_the_password() {
        check(&[
            ("net user ana *^^", "net user ana ***"),
            ("net user ana ^^/x", "net user ana ***"),
            ("net user ana ^/secreto", "net user ana ***"),
            (
                "schtasks /create /p:^^ /tn x",
                "schtasks /create /p:*** /tn x",
            ),
            (
                "schtasks /create /p:\"^\" /tn x",
                "schtasks /create /p:*** /tn x",
            ),
            ("psexec -p ^/x cmd", "psexec -p *** cmd"),
            (
                "powershell -c \"net user ana *^\"",
                // La comilla de cierre cae dentro de la palabra: se tapa de más, nunca de menos.
                "powershell -c \"net user ana ***",
            ),
            // El `^` dentro del nombre de la opción sigue reconociéndola.
            (
                "schtasks /create /r^p:x /tn y",
                "schtasks /create /r^p:*** /tn y",
            ),
            (
                "sudo schtasks /create /r^p:x /tn y",
                "sudo schtasks /create /r^p:*** /tn y",
            ),
        ]);
    }

    #[test]
    fn a_500_kb_line_is_redacted_quickly() {
        let line = r#"schtasks /p x reg add /v pwd /d y cmd /c "net user "#.repeat(10_000);
        assert!(line.len() >= 500_000);
        let start = std::time::Instant::now();
        hide_secrets(&line);
        hide_secrets(&"net use /p x ".repeat(40_000));
        assert!(start.elapsed().as_secs() < 5, "{:?}", start.elapsed());
    }
}
