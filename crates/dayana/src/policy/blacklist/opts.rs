use super::tables::listed;
use super::{Risk, UNV};

// ---- Opciones ----

/// Opciones de una orden leídas como getopt con permutación (GNU).
pub(super) struct Opts<'a> {
    /// Letras cortas usadas como opción, con su valor (pegado o en la palabra siguiente).
    pub(super) short: Vec<(char, Option<&'a str>)>,
    /// Opciones largas, sin `--`, con su valor.
    pub(super) long: Vec<(&'a str, Option<&'a str>)>,
    /// Lo que no es una opción ni el valor de una.
    pub(super) operands: Vec<&'a str>,
}

impl<'a> Opts<'a> {
    /// `values`: letras cortas con valor; `long_value`: si la larga sin `=` toma la palabra siguiente.
    pub(super) fn parse(
        args: &'a [String],
        values: &str,
        long_value: impl Fn(&str) -> bool,
    ) -> Self {
        let mut o = Opts {
            short: Vec::new(),
            long: Vec::new(),
            operands: Vec::new(),
        };
        let mut it = args.iter().map(String::as_str);
        while let Some(a) = it.next() {
            if a == "--" {
                o.operands.extend(it.by_ref());
            } else if let Some(long) = a.strip_prefix("--") {
                let (name, value) = split_value(long);
                let value = if value.is_none() && long_value(name) {
                    it.next()
                } else {
                    value
                };
                o.long.push((name, value));
            } else if let Some(group) = a.strip_prefix('-').filter(|g| !g.is_empty()) {
                for (i, c) in group.char_indices() {
                    if !values.contains(c) {
                        o.short.push((c, None));
                        continue;
                    }
                    let rest = &group[i + c.len_utf8()..];
                    o.short.push((
                        c,
                        if rest.is_empty() {
                            it.next()
                        } else {
                            Some(rest)
                        },
                    ));
                    break;
                }
            } else {
                o.operands.push(a);
            }
        }
        o
    }

    pub(super) fn short(&self, c: char) -> bool {
        self.short.iter().any(|(s, _)| *s == c)
    }

    /// `--full`, abreviada o no.
    pub(super) fn long(&self, full: &str) -> bool {
        self.long.iter().any(|(n, _)| long_name(n, full))
    }

    /// Valores de `-c` y de `--full`.
    pub(super) fn values(&self, c: char, full: &str) -> Vec<&'a str> {
        let short = self.short.iter().filter(|(s, _)| *s == c).map(|(_, v)| *v);
        let long = self.long.iter().filter(|(n, _)| long_name(n, full));
        short.chain(long.map(|(_, v)| *v)).flatten().collect()
    }
}

/// `nombre` y `valor` de una opción larga `nombre=valor`, sin los `--`.
pub(super) fn split_value(long: &str) -> (&str, Option<&str>) {
    long.split_once('=')
        .map_or((long, None), |(n, v)| (n, Some(v)))
}

/// `name` (sin los `--` ni el `=valor`) es `full` o una abreviatura suya: getopt acepta prefijos únicos.
pub(super) fn long_name(name: &str, full: &str) -> bool {
    !name.is_empty() && full.starts_with(name)
}

/// `arg` es la opción larga `--full`, abreviada o no, con o sin `=valor`.
pub(super) fn is_long(arg: &str, full: &str) -> bool {
    arg.strip_prefix("--")
        .is_some_and(|n| long_name(split_value(n).0, full))
}

pub(super) fn has_long(args: &[String], full: &str) -> bool {
    args.iter().any(|a| is_long(a, full))
}

/// Alguna opción corta, sola o agrupada (`-rf`), contiene `c`. Es laxa (también ve la letra en un
/// valor pegado): solo se usa donde verla hace la regla más estricta.
pub(super) fn has_short(args: &[String], c: char) -> bool {
    args.iter()
        .any(|a| !a.starts_with("--") && a.strip_prefix('-').is_some_and(|s| s.contains(c)))
}

/// `UnverifiedCommand` si aparece alguna de las opciones largas de `options`; si no, `otherwise`.
pub(super) fn runs_with(args: &[String], options: &str, otherwise: Risk) -> Risk {
    if options.split_whitespace().any(|o| has_long(args, o)) {
        UNV
    } else {
        otherwise
    }
}

/// Primera palabra que no es una opción, saltando solo las de `flags` y las que llevan el valor
/// pegado (`--x=y`). Ante otra opción, `None`: podría tomar como valor la palabra siguiente.
pub(super) fn verb<'a>(args: &'a [String], flags: &str) -> Option<&'a str> {
    for a in args {
        if !a.starts_with('-') {
            return Some(a);
        }
        if !(listed(flags, a) || (a.starts_with("--") && a.contains('='))) {
            return None;
        }
    }
    None
}
