use super::super::paths::{Access, glob_targets, lexical};
use super::super::risk::on_path;
use super::{PolicyEnv, Risk, UNV};
use std::path::{Path, PathBuf};

// ---- Rutas de los argumentos ----

/// Riesgo de las rutas que aparecen en los argumentos, con cada acceso.
pub(super) fn on_args(args: &[String], access: &[Access], env: &PolicyEnv) -> Risk {
    each_path(args, env, |path| {
        access
            .iter()
            .fold(Risk::Allow, |r, a| r.worst(on_path(path, *a, env)))
    })
}

/// El peor riesgo de `check` sobre lo que puede ser una ruta en los argumentos (`path_words`), ya
/// expandida. Una URI `file:` de otra máquina da `UnverifiedCommand`, y también un `~` o `~/` tras
/// `=` o en un grupo corto (`--opt=~/x`, `-o~/x`): aquí se expande, pero la ejecución directa lo pasa
/// tal cual (bash solo lo expande en `nombre=~/x`) y el programa abriría `home/~/x`.
pub(super) fn each_path(args: &[String], env: &PolicyEnv, check: impl Fn(&Path) -> Risk) -> Risk {
    let mut risk = Risk::Allow;
    let mut options = true;
    for arg in args {
        for word in path_words(arg, &mut options) {
            if word != arg && (word == "~" || word.starts_with("~/")) {
                risk = risk.worst(UNV);
            }
            risk = risk.worst(match file_uri(word) {
                Some(Ok(path)) => check(&path),
                // `file://otra-máquina/…`: no se sabe qué archivo es.
                Some(Err(())) => UNV,
                None => {
                    let path = expand(word, env);
                    let mut r = check(&path);
                    // Un comodín puede llegar a una ruta protegida que la ruta tal cual no nombra
                    // (`~/.config/day*/secrets.toml`): cada una pasa por la misma regla (#74).
                    if word.contains(['*', '?', '[']) {
                        for target in glob_targets(&lexical(&path), env) {
                            r = r.worst(check(&target));
                        }
                    }
                    r
                }
            });
        }
    }
    risk
}

/// Lo que puede ser una ruta en un argumento: él mismo si no es una opción, el valor tras `=` y lo
/// que sigue a cada letra de un grupo corto, que puede llevar pegado su valor (`-uo/ruta`). Tras
/// `--`, todo es una ruta.
pub(super) fn path_words<'a>(arg: &'a str, options: &mut bool) -> Vec<&'a str> {
    let value = arg.split_once('=').map(|(_, v)| v);
    let words: Vec<&str> = if !*options {
        vec![arg]
    } else if arg == "--" {
        *options = false;
        Vec::new()
    } else if arg.starts_with("--") {
        value.into_iter().collect()
    } else if let Some(short) = arg.strip_prefix('-') {
        // Las letras de opción son ASCII: el valor empieza, como tarde, en el primer carácter que no lo es.
        short
            .char_indices()
            .take_while(|(_, c)| c.is_ascii_alphanumeric())
            .map(|(i, _)| &short[i + 1..])
            .collect()
    } else {
        std::iter::once(arg).chain(value).collect()
    };
    words.into_iter().filter(|w| !w.is_empty()).collect()
}

/// La ruta de una URI `file:`, ya decodificada (`%2E` es `.`); `Err` si no es local o no se entiende.
pub(super) fn file_uri(word: &str) -> Option<Result<PathBuf, ()>> {
    if !word
        .get(..5)
        .is_some_and(|s| s.eq_ignore_ascii_case("file:"))
    {
        return None;
    }
    Some(
        reqwest::Url::parse(word)
            .map_err(|_| ())
            .and_then(|u| u.to_file_path()),
    )
}

/// Esquema de una URI (`trash:`, `admin:`…) como lo reconoce GIO: una letra, luego letras, cifras o
/// `+ - .`, y `:`.
pub(super) fn scheme(word: &str) -> Option<&str> {
    let (s, _) = word.split_once(':')?;
    let mut chars = s.chars();
    let valid = chars.next()?.is_ascii_alphabetic()
        && chars.all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c));
    valid.then_some(s)
}

/// `~` y `~/…` se expanden; una ruta relativa se une a `home`, el directorio de trabajo del ejecutor.
/// U06b la usa para expandir `~` al ejecutar igual que al clasificar.
pub(crate) fn expand(word: &str, env: &PolicyEnv) -> PathBuf {
    if word == "~" {
        return env.home.clone();
    }
    match word.strip_prefix("~/") {
        // Como bash: `~//x` es `home/x`, no `/x`.
        Some(rest) => env.home.join(rest.trim_start_matches('/')),
        None => env.home.join(word),
    }
}
