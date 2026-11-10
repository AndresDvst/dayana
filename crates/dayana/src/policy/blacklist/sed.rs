//! Analizador de `sed` para la lista negra (CC-09.5): solo pasan las órdenes que no ejecutan nada ni
//! leen o escriben otros archivos.

use super::{long_name, split_value};
use crate::policy::paths::Access;
use crate::policy::risk::{Reason, Risk};

const UNV: Risk = Risk::Confirm(Reason::UnverifiedCommand);

/// Riesgo propio de `sed` y cómo se miran sus rutas. `-i` escribe. Cada guion debe ser una sola orden
/// segura (`safe`); si no, o con `-f`, `UnverifiedCommand`, que va antes que `-i` para que `sudo` lo vea.
pub(super) fn sed(args: &[String]) -> (Risk, Access) {
    match parse(args) {
        Some((scripts, in_place)) if scripts.iter().all(|s| safe(s)) => {
            if in_place {
                (Risk::Confirm(Reason::WriteFile), Access::Write)
            } else {
                (Risk::Allow, Access::Read)
            }
        }
        // No se sabe qué archivos toca: sus rutas se miran como escritura.
        Some(_) | None => (UNV, Access::Write),
    }
}

/// Los guiones y si edita en el sitio. `None` con `-f`/`--file` (el guion está en otro archivo), con
/// `-e` sin guion o sin ningún guion.
fn parse(args: &[String]) -> Option<(Vec<&str>, bool)> {
    let mut scripts = Vec::new();
    let mut words = Vec::new();
    let mut in_place = false;
    let mut explicit = false;
    let mut it = args.iter().map(String::as_str);
    while let Some(a) = it.next() {
        if a == "--" {
            words.extend(it.by_ref());
        } else if let Some(long) = a.strip_prefix("--") {
            let (name, value) = split_value(long);
            if long_name(name, "file") {
                return None;
            } else if long_name(name, "in-place") {
                in_place = true;
            } else if long_name(name, "expression") {
                explicit = true;
                scripts.push(value.or_else(|| it.next())?);
            } else if long_name(name, "line-length") && value.is_none() {
                it.next();
            }
        } else if let Some(short) = a.strip_prefix('-').filter(|s| !s.is_empty()) {
            for (i, c) in short.char_indices() {
                let rest = &short[i + c.len_utf8()..];
                match c {
                    'f' => return None,
                    // Lo que sigue a `-i` es el sufijo de la copia (`-i.bak`, y `-ie` es sufijo `e`).
                    'i' => in_place = true,
                    'e' => {
                        explicit = true;
                        scripts.push(Some(rest).filter(|r| !r.is_empty()).or_else(|| it.next())?);
                    }
                    'l' => {
                        if rest.is_empty() {
                            it.next();
                        }
                    }
                    _ => continue,
                }
                break;
            }
        } else {
            words.push(a);
        }
    }
    if !explicit {
        scripts.push(*words.first()?);
    }
    Some((scripts, in_place))
}

/// Una orden de `sed` con dirección opcional (números, `/re/`, `,`, `~`, `+`, `!`) que solo imprime,
/// borra o sustituye. Lo demás (`e`, `w`, `r`, bloques `{}`…) no se analiza y da `false`.
fn safe(script: &str) -> bool {
    let mut s = script;
    loop {
        let t = s.trim_start_matches(|c: char| {
            c.is_ascii_digit() || matches!(c, ',' | '~' | '+' | '!' | ' ')
        });
        if let Some(re) = t.strip_prefix('/') {
            match delimited(re, '/') {
                Some(after) => s = after.trim_start_matches(['I', 'M']),
                None => return false,
            }
        } else if t.len() == s.len() {
            break;
        } else {
            s = t;
        }
    }
    let mut chars = s.chars();
    match chars.next() {
        Some('s') => match chars.next() {
            Some(d) if d != '\\' => delimited(chars.as_str(), d)
                .and_then(|r| delimited(r, d))
                .is_some_and(|flags| {
                    flags
                        .chars()
                        .all(|c| c.is_ascii_digit() || "gpiImM ".contains(c))
                }),
            Some(_) | None => false,
        },
        Some('y') => match chars.next() {
            Some(d) if d != '\\' => delimited(chars.as_str(), d)
                .and_then(|r| delimited(r, d))
                .is_some_and(|rest| rest.trim().is_empty()),
            Some(_) | None => false,
        },
        Some(c) if "pdqQ=lnNPDgGhHxzF".contains(c) => {
            chars.as_str().trim().bytes().all(|b| b.is_ascii_digit())
        }
        Some(_) | None => false,
    }
}

/// Lo que queda tras el siguiente `d` sin escapar, como lo busca GNU sed; `None` si no lo hay.
fn delimited(s: &str, d: char) -> Option<&str> {
    let mut it = s.char_indices();
    while let Some((i, c)) = it.next() {
        if c == '\\' {
            it.next();
        } else if c == d {
            return Some(&s[i + c.len_utf8()..]);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn risk(cmd: &str) -> (Risk, Access) {
        let argv = shlex::split(cmd).unwrap_or_else(|| panic!("shlex: {cmd}"));
        sed(&argv)
    }

    #[test]
    fn sed_solo_deja_pasar_ordenes_que_no_tocan_otros_archivos() {
        for ok in [
            "-n 1,5p x",
            "s/a/b/g x",
            "-E s,a,b,2 x",
            "/x/d x",
            "/a/,/b/p x",
            "-e p -e 3q x",
            "y/ab/cd/ x",
            "--expression=s/a/b/ x",
            "-l 5 p x",
            "-- x",
        ] {
            assert_eq!(risk(ok), (Risk::Allow, Access::Read), "{ok}");
        }
        for unv in [
            "'w o' x",
            "'r /etc/passwd' x",
            "s/a/b/w x",
            "-f guion x",
            "--file=guion p",
            "-ne p -e e x",
            "--expr=e x",
            "1{p} x",
            "'' x",
            "s/a/b x",
            "'y/a/b/ w x' f",
            "-e",
            "-- -n x",
            "",
            // Un guion inseguro pide aprobación aunque además edite en el sitio.
            "-i 'e id' x",
        ] {
            assert_eq!(risk(unv), (UNV, Access::Write), "{unv}");
        }
        assert_eq!(
            risk("-ie p x"),
            (Risk::Confirm(Reason::WriteFile), Access::Write)
        );
    }
}
