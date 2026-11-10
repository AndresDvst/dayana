//! Búsquedas que recorren carpetas (§10.3; SEC H1 y H6 de la G2 de U06a): qué carpetas leen y cómo
//! se miran sus rutas. Las que leen el contenido miran antes qué hay en la carpeta (CC-09.9).

use super::{Opts, each_path, listed, on_args};
use crate::policy::paths::{self, Access, Protection};
use crate::policy::risk::{PolicyEnv, Reason, Risk, on_path};
use std::cell::Cell;
use std::fs;
use std::io;
use std::path::Path;

/// Cómo lee sus argumentos una búsqueda.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Search {
    /// Letras cortas con valor. Una opción larga sin `=` también lleva valor, salvo las de
    /// `NO_VALUE_LONG`: en la duda, una palabra es un valor y no una carpeta, y se mira `home`.
    values: &'static str,
    /// Letras que la hacen recursiva, además de `--recursive`; `None` si lo es siempre.
    recursive: Option<&'static str>,
    /// La primera palabra libre es el patrón, salvo que lo den estas letras (o `--regexp`/`--file`).
    pattern: Option<&'static str>,
    /// Opciones largas que ejecutan un programa (`rg --pre`, `ag --pager`).
    pub(super) runs: &'static str,
    /// Cómo se miran sus rutas: `tree -o` escribe.
    access: &'static [Access],
    /// Lee el contenido de lo que recorre: antes se mira qué hay en la carpeta (CC-09.9). Las que solo
    /// listan nombres (`ls -R`, `du`, `tree`) no.
    reads: bool,
}

const SEARCH: &[Access] = &[Access::Search];
// shortcut: las letras con valor salen de la ayuda de grep 3.11, ripgrep 14, ag, ack y coreutils 9; una letra nueva con valor contaría su valor como carpeta, revisar al actualizar esos programas
pub(super) const GREP: Search = Search {
    values: "ABCDdefm",
    recursive: Some("rR"),
    pattern: Some("ef"),
    runs: "",
    access: SEARCH,
    reads: true,
};
/// `rgrep` es `grep -r`: recorre siempre (SF M4 de U06a).
pub(super) const RGREP: Search = Search {
    recursive: None,
    ..GREP
};
pub(super) const RG: Search = Search {
    values: "ABCdEefgjMmrTt",
    recursive: None,
    pattern: Some("ef"),
    runs: "pre hostname-bin",
    access: SEARCH,
    reads: true,
};
/// Sin opción que dé el patrón: en `ag`, `-f` es `--follow`. `-t`/`-T` llevan valor en `ack` 3
/// (`--type=TYPE`, `--type=noTYPE`); en `ag` no, pero tomarlo así es lo estricto.
pub(super) const AG_ACK: Search = Search {
    values: "ABCGgmpTtW",
    recursive: None,
    pattern: Some(""),
    runs: "pager",
    access: SEARCH,
    reads: true,
};
pub(super) const LS: Search = Search {
    values: "ITw",
    recursive: Some("R"),
    pattern: None,
    runs: "",
    access: SEARCH,
    reads: false,
};
/// Sin `-r`, entre dos carpetas también lee los archivos del primer nivel: se recorre siempre, que es
/// lo estricto (3d de U06a).
pub(super) const DIFF: Search = Search {
    values: "CUWFxXSIDL",
    recursive: None,
    pattern: None,
    runs: "",
    access: SEARCH,
    reads: true,
};
pub(super) const DU: Search = Search {
    values: "BdtX",
    recursive: None,
    pattern: None,
    runs: "",
    access: SEARCH,
    reads: false,
};
pub(super) const TREE: Search = Search {
    values: "LPIoHT",
    recursive: None,
    pattern: None,
    runs: "",
    access: &[Access::Search, Access::Write],
    reads: false,
};
pub(super) const GIT_GREP: Search = Search {
    values: "ABCefm",
    recursive: None,
    pattern: Some("ef"),
    runs: "",
    access: SEARCH,
    reads: true,
};
/// `git diff --no-index`: lo que no es una opción es una carpeta.
pub(super) const WALK: Search = Search {
    values: "",
    recursive: None,
    pattern: None,
    runs: "",
    access: SEARCH,
    reads: true,
};
/// `gio tree`: como `WALK`, pero solo lista nombres.
pub(super) const GIO_TREE: Search = Search {
    reads: false,
    ..WALK
};
/// Opciones largas sin valor de las búsquedas, escritas enteras: una abreviatura se toma como si
/// llevara valor, que es lo estricto.
const NO_VALUE_LONG: &str = "recursive dereference-recursive ignore-case no-ignore-case smart-case \
    case-sensitive word-regexp line-regexp invert-match count files-with-matches \
    files-without-match only-matching quiet silent no-messages line-number no-line-number \
    with-filename no-filename null null-data byte-offset text hidden no-ignore follow \
    fixed-strings extended-regexp basic-regexp perl-regexp files json heading no-heading no-index \
    all almost-all human-readable summarize apparent-size dirsfirst brief new-file \
    untracked no-exclude-standard";

/// Recorrer la carpeta de trabajo del ejecutor, que es `home`.
pub(super) fn home_search(env: &PolicyEnv) -> Risk {
    on_path(&env.home, Access::Search, env)
}

/// Una búsqueda que recorre carpetas lee lo que cuelga de ellas; sin carpeta escrita, la de trabajo.
/// Sin recursión, sus rutas se miran como lectura.
pub(super) fn search(args: &[String], s: &Search, env: &PolicyEnv) -> Risk {
    let o = Opts::parse(args, s.values, |n| !listed(NO_VALUE_LONG, n));
    let recursive = s.recursive.is_none_or(|letters| {
        letters.chars().any(|c| o.short(c))
            || o.long("recursive")
            || o.long("dereference-recursive")
            // `grep -d recurse`, abreviado o no: todo lo que no sea `read` ni `skip`.
            || o.values('d', "directories")
                .iter()
                .any(|&v| v.is_empty() || !("read".starts_with(v) || "skip".starts_with(v)))
    });
    if !recursive {
        return on_args(args, &[Access::Read], env);
    }
    let given = s.pattern.is_some_and(|letters| {
        letters.chars().any(|c| o.short(c))
            || (!letters.is_empty() && (o.long("regexp") || o.long("file")))
    });
    // Una sola cuenta para todas las carpetas: repetirlas no multiplica el recorrido.
    let budget = Cell::new(MAX_WALK);
    let risk = each_path(args, env, |p| root(p, s, env, &budget));
    if o.operands.len() <= usize::from(s.pattern.is_some() && !given) {
        risk.worst(root(&env.home, s, env, &budget))
    } else {
        risk
    }
}

/// Entradas que se miran como mucho antes de una búsqueda que lee el contenido (CC-09.9).
const MAX_WALK: usize = 10_000;

/// Riesgo de una carpeta de la búsqueda con sus accesos. Si es libre y la búsqueda lee el contenido,
/// también cuenta lo que cuelga de ella (`walk`).
fn root(path: &Path, s: &Search, env: &PolicyEnv, budget: &Cell<usize>) -> Risk {
    let risk = s
        .access
        .iter()
        .fold(Risk::Allow, |r, a| r.worst(on_path(path, *a, env)));
    if s.reads && risk == Risk::Allow {
        walk(path, env, budget)
    } else {
        risk
    }
}

/// Lo que cuelga de `root`, sin seguir enlaces y gastando como mucho `budget` entradas (CC-09.9).
/// `Confirm(ProtectedPath)` con un enlace, una entrada con nombre sensible (`paths::sensitive_name`),
/// una raíz que no es libre de recorrer, el presupuesto agotado o un error de E/S, porque falla cerrado.
/// Una raíz que no existe está vacía.
fn walk(root: &Path, env: &PolicyEnv, budget: &Cell<usize>) -> Risk {
    match clean(root, env, budget) {
        Ok(true) => Risk::Allow,
        Ok(false) => Risk::Confirm(Reason::ProtectedPath),
        Err(e) => {
            // `?root` escapa los saltos de línea y los caracteres de control del registro.
            tracing::warn!(path = ?root, error = %e, "no se pudo recorrer la carpeta");
            Risk::Confirm(Reason::ProtectedPath)
        }
    }
}

fn clean(root: &Path, env: &PolicyEnv, budget: &Cell<usize>) -> io::Result<bool> {
    // Libre para `Search` (`root()` ya lo miró; aquí se repite para no depender de quien llama): la
    // raíz resuelta no está bajo ninguna raíz de `NEVER` ni de `CONFIRM_READ`, ninguna de ellas está
    // bajo ella y no está en `/proc`. Como no se siguen enlaces, ninguna entrada cae bajo una raíz
    // protegida: de cada una solo queda por mirar el nombre, sin volver a resolver esas raíces.
    if paths::protection(root, Access::Search, env) != Protection::Free {
        return Ok(false);
    }
    // Un archivo no tiene nada debajo.
    let mut dirs = match fs::metadata(root) {
        Ok(m) if m.is_dir() => vec![root.to_path_buf()],
        Ok(_) => return Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(true),
        Err(e) => return Err(e),
    };
    while let Some(dir) = dirs.pop() {
        let entries = match fs::read_dir(&dir) {
            // Se borró mientras se recorría: ya no se puede leer.
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            r => r?,
        };
        for entry in entries {
            let Some(left) = budget.get().checked_sub(1) else {
                return Ok(false);
            };
            budget.set(left);
            let entry = entry?;
            // No sigue enlaces, como `symlink_metadata`.
            let kind = match entry.file_type() {
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                r => r?,
            };
            let path = entry.path();
            if kind.is_symlink() || paths::sensitive_name(&path) {
                return Ok(false);
            }
            if kind.is_dir() {
                dirs.push(path);
            }
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use tempfile::TempDir;

    const PROTECTED: Risk = Risk::Confirm(Reason::ProtectedPath);

    fn env(home: &Path) -> PolicyEnv {
        PolicyEnv {
            home: home.to_path_buf(),
            uid: 1000,
            daemon_pid: 4242,
            tainted: false,
        }
    }

    /// Una carpeta con `n` archivos dentro de `d`, fuera del `home` de prueba.
    fn files(n: usize) -> (TempDir, PathBuf) {
        let tmp = TempDir::new().expect("TempDir");
        let root = tmp.path().join("raiz");
        std::fs::create_dir_all(root.join("d")).expect("crear carpeta");
        for i in 0..n {
            std::fs::write(root.join(format!("d/{i}.txt")), b"x").expect("crear archivo");
        }
        (tmp, root)
    }

    #[test]
    fn pasar_del_limite_pide_confirmacion_y_llegar_justo_no() {
        let home = TempDir::new().expect("TempDir");
        let e = env(home.path());
        // `d` y sus 3 archivos son 4 entradas.
        let (_tmp, root) = files(3);
        assert_eq!(walk(&root, &e, &Cell::new(4)), Risk::Allow);
        assert_eq!(walk(&root, &e, &Cell::new(3)), PROTECTED);
        // La cuenta es compartida: la segunda carpeta gasta lo que dejó la primera.
        let budget = Cell::new(6);
        assert_eq!(walk(&root, &e, &budget), Risk::Allow);
        assert_eq!(walk(&root, &e, &budget), PROTECTED);
    }

    #[test]
    fn un_error_de_lectura_dentro_de_la_carpeta_pide_confirmacion() {
        let home = TempDir::new().expect("TempDir");
        let e = env(home.path());
        let (_tmp, root) = files(1);
        let locked = root.join("cerrada");
        std::fs::create_dir(&locked).expect("crear carpeta");
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000))
            .expect("permisos");
        // Como root se puede leer igual: entonces no hay error que probar.
        let readable = std::fs::read_dir(&locked).is_ok();
        let got = walk(&root, &e, &Cell::new(MAX_WALK));
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755))
            .expect("permisos");
        if !readable {
            assert_eq!(got, PROTECTED);
        }
        // Control: la misma carpeta, ya legible.
        assert_eq!(walk(&root, &e, &Cell::new(MAX_WALK)), Risk::Allow);
    }
}
