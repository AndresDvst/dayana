//! Rutas protegidas (RF-05, CC-09.5, arquitectura §10.3): qué rutas piden confirmación, incluso para
//! leerse, y cuáles no se tocan nunca. Se compara por componentes tras canonicalizar.

use super::risk::PolicyEnv;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

/// Piden confirmación para cualquier acceso, también leer, relativas a la carpeta personal (§10.3,
/// CC-09.5, G2 de U02: SEC M3, M5 y M6, y G2 de F2: SEC M2).
pub(crate) const CONFIRM_READ: [&str; 45] = [
    ".ssh",
    ".gnupg",
    ".local/share/keyrings",
    ".password-store",
    ".config/gh",
    ".config/glab-cli",
    ".config/microsoft-edge",
    ".netrc",
    ".config/dayana",
    ".claude/.credentials.json",
    ".git-credentials",
    ".config/git/credentials",
    ".docker/config.json",
    ".aws",
    ".kube",
    ".npmrc",
    ".pypirc",
    ".cargo/credentials.toml",
    ".mozilla",
    ".config/google-chrome",
    ".bash_history",
    ".zsh_history",
    ".psql_history",
    ".config/rclone",
    ".var/app",
    ".config/chromium",
    ".config/BraveSoftware",
    // Base de datos, binario de Piper y modelos.
    ".local/share/dayana",
    ".claude.json",
    ".config/opera",
    ".config/vivaldi",
    ".thunderbird",
    ".config/NetworkManager",
    // Lo protegido que se borra con aprobación no queda legible aquí.
    ".local/share/Trash",
    // Las conversaciones de Claude Code. `list_sessions` las lee el propio demonio, sin pasar por aquí.
    ".claude/projects",
    ".claude/history.jsonl",
    ".python_history",
    ".mysql_history",
    ".sqlite_history",
    ".node_repl_history",
    ".vault-token",
    ".azure",
    ".gem/credentials",
    ".terraformrc",
    ".config/Code",
];

/// Piden confirmación solo al escribir: lo que se ejecuta al arrancar o al usarse (CC-09.5, G2 de
/// U02: SEC M1 y M5, y G2 de F2: SEC M2). Los antepasados con nombre van además de sus hijos: si un
/// hijo es un enlace, solo su propia entrada protege el destino.
pub(crate) const CONFIRM_WRITE: [&str; 40] = [
    ".config/autostart",
    ".config/systemd",
    ".config/environment.d",
    ".local/bin",
    ".local/share/applications",
    ".local/share/gnome-shell",
    ".local/share/gnome-shell/extensions",
    ".local/share/dbus-1",
    ".local/share/dbus-1/services",
    ".local/share/nautilus",
    ".local/share/nautilus/scripts",
    ".local/share/systemd",
    ".config/gnome-session",
    ".cargo",
    ".cargo/bin",
    ".cargo/config.toml",
    ".profile",
    ".bash_profile",
    ".bash_login",
    ".bash_logout",
    ".bashrc",
    ".zshenv",
    ".zprofile",
    ".zshrc",
    ".xprofile",
    ".xsessionrc",
    ".config/fish",
    ".inputrc",
    ".pam_environment",
    ".gitconfig",
    ".config/git",
    ".config/mimeapps.list",
    ".config/nvim",
    ".vimrc",
    ".bash_aliases",
    ".tmux.conf",
    ".xinitrc",
    ".emacs",
    ".emacs.d",
    // Ajustes, hooks y servidores MCP de Claude Code, que los ejecuta al abrirse.
    ".claude",
];

/// No se leen ni se escriben nunca (§10.3). Además, el `secrets.toml` de `PolicyEnv::config_dir`.
pub(crate) const NEVER: [&str; 2] = [".config/dayana/secrets.toml", ".config/gcloud"];

/// Enlaces que se siguen como mucho al resolver una ruta, igual que `MAXSYMLINKS` de Linux.
const MAX_LINKS: u32 = 40;

/// Las raíces protegidas, sin resolver ni tocar el disco: las tres tablas bajo `home` más las
/// carpetas y el archivo de secretos de Dayana (incluidas `models_dir` y `tmp_dir`, hermanas de
/// `Local\Dayana` en Windows). Las tablas `CONFIRM_*` y `NEVER` son las de Linux; W-07a añadirá
/// las de Windows (Credentials, Vault, perfiles de navegadores…). Puede haber duplicados: se
/// consulta con `starts_with`.
// La usa W-07a (rutas protegidas de Windows).
pub fn protected_roots(paths: &dayana_common::paths::Paths) -> Vec<PathBuf> {
    CONFIRM_READ
        .iter()
        .chain(CONFIRM_WRITE.iter())
        .chain(NEVER.iter())
        .map(|rel| paths.home.join(rel))
        .chain([
            paths.config_dir.clone(),
            paths.data_dir.clone(),
            paths.models_dir.clone(),
            paths.secrets_file.clone(),
        ])
        .chain(paths.tmp_dir.clone())
        .collect()
}

/// Cómo se va a usar la ruta. `Write` cubre también crear, mover, copiar y borrar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Read,
    Write,
    /// Búsqueda recursiva: además de la propia ruta, cuenta un antepasado de una ruta protegida de lectura.
    Search,
}

/// Resultado de `protection`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protection {
    /// Ruta normal.
    Free,
    /// Pide confirmación (`Reason::ProtectedPath`).
    Confirm,
    /// Prohibida siempre (`Deny`).
    Never,
}

/// Protección de `path` para ese acceso. Lee el sistema de archivos (`lstat` y `readlink`) para
/// resolver los enlaces. Una ruta relativa (también la `home` o las carpetas de Dayana del entorno), o
/// que sigue tras un enlace de dentro de `/proc/<pid>`, da `Never`; un error de E/S, `Confirm`. Nunca
/// `Free`.
///
/// Las carpetas de Dayana de `env` (`config_dir` y `data_dir`) cuentan como `~/.config/dayana` y
/// `~/.local/share/dayana`, estén donde estén (G2 de F2, SEC M1).
pub fn protection(path: &Path, access: Access, env: &PolicyEnv) -> Protection {
    match check(path, access, env) {
        Ok(p) => p,
        Err(e) => {
            // Falla cerrado: sin saber adónde lleva la ruta, se pregunta; escribir en la configuración
            // de Dayana, mirada como texto, se niega (ADR-43). `?path` escapa los saltos de línea y los
            // caracteres de control del registro.
            // shortcut: un error de E/S en una ruta Never que no sea la configuración (`secrets.toml` al leer, `~/.config/gcloud`), o una raíz protegida que atraviesa /proc, da Confirm, no Deny; aceptable porque exige una carpeta ilegible o un enlace a /proc en la carpeta personal
            tracing::warn!(path = ?path, error = %e, "no se pudo resolver la ruta");
            if access == Access::Write && near_config_lexically(path, env, false) {
                Protection::Never
            } else {
                Protection::Confirm
            }
        }
    }
}

fn check(path: &Path, access: Access, env: &PolicyEnv) -> io::Result<Protection> {
    // `parse` ya las rechaza: si llega una, es un fallo de programa. Aprobarla la ejecutaría contra la
    // carpeta actual del demonio, que podría alcanzar `secrets.toml`.
    let given = [path, &env.home, &env.config_dir, &env.data_dir].map(Path::is_absolute);
    if given.contains(&false) {
        return Ok(Protection::Never);
    }
    let Some(real) = resolve(path)? else {
        // Sigue tras un enlace mágico de /proc/<pid>: no se sabe adónde llega (F2-U02b).
        tracing::warn!(path = ?path, "ruta a través de /proc/<pid>: prohibida");
        return Ok(Protection::Never);
    };
    let mut never = roots(&NEVER, env)?;
    never.push(root(&env.config_dir.join("secrets.toml"))?);
    if never.iter().any(|r| real.starts_with(r)) {
        return Ok(Protection::Never);
    }
    // ADR-43: el modelo no cambia la configuración de Dayana, ni con aprobación; solo la lee.
    if access == Access::Write && config_roots(env)?.iter().any(|r| real.starts_with(r)) {
        return Ok(Protection::Never);
    }
    let mut read = roots(&CONFIRM_READ, env)?;
    read.extend([root(&env.config_dir)?, root(&env.data_dir)?]);
    if read.iter().any(|r| real.starts_with(r))
        || sensitive_name(path)
        || sensitive_name(&real)
        || in_proc_pid(&real)
    {
        return Ok(Protection::Confirm);
    }
    let hit = match access {
        Access::Read => false,
        Access::Write => {
            roots(&CONFIRM_WRITE, env)?
                .iter()
                .any(|r| real.starts_with(r))
                || in_git_hooks(path)
                || in_git_hooks(&real)
                || in_agent_config(path)
                || in_agent_config(&real)
        }
        // Recorrer un antepasado acaba leyendo lo protegido que cuelga de él; en /proc, cada proceso.
        Access::Search => {
            real.starts_with("/proc") || read.iter().chain(&never).any(|r| r.starts_with(&real))
        }
    };
    Ok(if hit {
        Protection::Confirm
    } else {
        Protection::Free
    })
}

/// La configuración de Dayana: `~/.config/dayana` y `PolicyEnv::config_dir`.
fn config_dirs(env: &PolicyEnv) -> [PathBuf; 2] {
    [env.home.join(".config/dayana"), env.config_dir.clone()]
}

/// Las carpetas de `config_dirs`, resueltas como las raíces de las listas.
fn config_roots(env: &PolicyEnv) -> io::Result<Vec<PathBuf>> {
    config_dirs(env).iter().map(|d| root(d)).collect()
}

/// `real` está dentro de alguna de `roots` o es un antepasado suyo. Con `below_home`, un antepasado
/// solo cuenta si no lo es también de `home` (`~/.config` sí; `~` y `/` no).
fn near(real: &Path, roots: &[PathBuf], home: &Path, below_home: bool) -> bool {
    roots.iter().any(|r| {
        real.starts_with(r) || (r.starts_with(real) && !(below_home && home.starts_with(real)))
    })
}

/// Como `near`, pero con el texto normalizado, sin mirar el disco: para cuando la ruta no se resuelve.
fn near_config_lexically(path: &Path, env: &PolicyEnv, below_home: bool) -> bool {
    let roots: Vec<PathBuf> = config_dirs(env).iter().map(|d| lexical(d)).collect();
    near(&lexical(path), &roots, &lexical(&env.home), below_home)
}

/// Escribir en `path` puede cambiar la configuración de Dayana (ADR-43): su ruta real está dentro de
/// ella o es un antepasado suyo (`rm -r ~/.config`, `tar -C ~/.config -x`). Con `below_home` no
/// cuentan `~` ni `/`: `run_command` pasa con `Write` operandos que solo lee (`cp -r ~ /tmp/x`,
/// `tree ~`), y lo que escribe en la carpeta de trabajo, que es `home`, no se ve aquí de todos modos.
/// No va en `protection`: la ejecución de `fs` mira con `Write` la carpeta padre de lo que escribe.
/// Sin poder resolverla, se compara el texto; tras un enlace de `/proc/<pid>`, `false`: esa ruta ya
/// da `Never` por sí sola.
pub(crate) fn touches_config(path: &Path, env: &PolicyEnv, below_home: bool) -> bool {
    let hit = resolve(path).and_then(|real| match real {
        Some(real) => Ok(near(
            &real,
            &config_roots(env)?,
            &root(&env.home)?,
            below_home,
        )),
        None => Ok(false),
    });
    match hit {
        Ok(hit) => hit,
        Err(e) => {
            tracing::warn!(path = ?path, error = %e, "no se pudo resolver la ruta");
            near_config_lexically(path, env, below_home)
        }
    }
}

/// La ruta con `.` y `..` quitados como texto, sin mirar el disco, como `g_canonicalize_filename` de
/// GLib: `/a/enlace/../b` es `/a/b` aunque `enlace` lleve a otro sitio.
pub(crate) fn lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            Component::RootDir | Component::Prefix(_) | Component::Normal(_) => out.push(c),
        }
    }
    out
}

/// Las rutas protegidas a las que puede llegar un patrón con comodines (`*`, `?`, `[…]`), ya
/// expandido (`~` y lo relativo unidos a `home`) y normalizado con `lexical`. Compara componente a
/// componente, sin mirar el disco: si el patrón tiene tantos componentes como una raíz o más y casan
/// los primeros, devuelve la raíz; si es más corto y casa con su principio, devuelve la raíz truncada
/// (un antepasado), para que la regla de `Access::Search` la vea. `each_path` pasa cada una por su
/// `check`, y así cada regla aplica su propio acceso.
// shortcut: la comparación es léxica, así que un enlace simbólico a una raíz protegida seguido de un comodín (`~/enlace/*`) no se ve, y una raíz protegida que es un enlace simbólico (`~/.ssh` → `~/dotfiles/ssh`) no se compara por su destino; se mejorará resolviendo con `resolve` el prefijo sin comodines y las raíces si aparece un caso.
pub(crate) fn glob_targets(pattern: &Path, env: &PolicyEnv) -> Vec<PathBuf> {
    // Sin una carpeta personal absoluta no se sabe qué casa con qué: `/` es antepasado de todo y fuerza
    // la comprobación del antepasado, así que el fallo es cerrado.
    if !env.home.is_absolute() {
        return vec![PathBuf::from("/")];
    }
    let roots = CONFIRM_READ
        .iter()
        .chain(CONFIRM_WRITE.iter())
        .chain(NEVER.iter())
        .map(|rel| env.home.join(rel))
        .chain([
            env.config_dir.clone(),
            env.data_dir.clone(),
            env.config_dir.join("secrets.toml"),
        ]);
    let pat = glob_components(pattern);
    let mut out: Vec<PathBuf> = Vec::new();
    for root in roots {
        let root = lexical(&root);
        let comps = glob_components(&root);
        let n = pat.len().min(comps.len());
        // Un componente `**` casa con 0 o más de la raíz: si el prefijo anterior casó, es la raíz entera.
        let mut end = n;
        let mut matched = true;
        for (p, c) in pat[..n].iter().zip(&comps[..n]) {
            // Una llave sin su pareja en este componente es que una `/` partió `{a/b,c}`: los
            // componentes siguientes ya no cuadran, y se trata como `**` (conservador).
            if p.as_encoded_bytes() == b"**" || braces_split(p.as_encoded_bytes()) {
                end = comps.len();
                break;
            }
            if !glob_bytes(p.as_encoded_bytes(), c.as_encoded_bytes()) {
                matched = false;
                break;
            }
        }
        if !matched {
            continue;
        }
        // Patrón más corto: el antepasado de la raíz con su misma longitud; si no, la raíz.
        let hit: PathBuf = comps[..end].iter().collect();
        if !out.contains(&hit) {
            out.push(hit);
        }
    }
    out
}

/// ¿Lleva el componente un `{` o un `}` sin su pareja dentro de él?
fn braces_split(comp: &[u8]) -> bool {
    comp.iter().filter(|&&b| b == b'{').count() != comp.iter().filter(|&&b| b == b'}').count()
}

/// Los componentes de una ruta ya normalizada: la raíz y los nombres.
fn glob_components(path: &Path) -> Vec<&OsStr> {
    path.components()
        .filter(|c| matches!(c, Component::Normal(_) | Component::RootDir))
        .map(Component::as_os_str)
        .collect()
}

/// Un elemento del patrón que no es un byte literal ni `?`.
enum Tok {
    /// Casa con cero o más bytes; el patrón sigue en el índice.
    Star(usize),
    /// Casa con un solo byte; el patrón sigue en el índice.
    One(usize),
    /// Casa con ese byte, escapado con `\`; el patrón sigue en el índice.
    Lit(u8, usize),
    /// Casa con todo lo que queda del nombre (lo conservador cuando no se entiende el patrón).
    Rest,
}

/// El elemento de `pat[p]`, si no es un literal ni `?`.
/// - `*` es `Star`. `{a,b}` y `{1..3}` también (como un `*`); un `{` sin cierre o anidado es `Rest`, y `{}` o
///   `{x}`, sin coma ni `..`, son literales, como en bash (`find -exec cat {} \;`).
/// - `\x` es el byte `x`, como bash al quitar las comillas (`.\ssh` es `.ssh`).
/// - Un `[…]` simple casa con un byte. Pero, como en bash, un `]` justo tras `[`, `[!` o `[^` es un
///   miembro, y `[:clase:]`, `[.x.]` y `[=x=]` llevan su propio `]`, y dentro de él una `\` escapa: en
///   esos casos no se sigue la gramática y es `Rest`. Sin `]`, el `[` es literal.
fn token(pat: &[u8], p: usize) -> Option<Tok> {
    match pat.get(p)? {
        b'*' => Some(Tok::Star(p + 1)),
        b'\\' => pat.get(p + 1).map(|&c| Tok::Lit(c, p + 2)),
        b'{' => match pat[p..].iter().position(|&b| b == b'}') {
            None => Some(Tok::Rest),
            Some(i) => {
                let inner = &pat[p + 1..p + i];
                if inner.contains(&b'{') {
                    return Some(Tok::Rest);
                }
                (inner.contains(&b',') || inner.windows(2).any(|w| w == b".."))
                    .then_some(Tok::Star(p + i + 1))
            }
        },
        b'[' => {
            let start = match pat.get(p + 1) {
                Some(b'!' | b'^') => p + 2,
                _ => p + 1,
            };
            if pat.get(start) == Some(&b']') {
                return Some(Tok::Rest);
            }
            let close = start + pat[start..].iter().position(|&b| b == b']')?;
            let inner = &pat[start..close];
            let odd = inner.contains(&b'\\')
                || inner
                    .windows(2)
                    .any(|w| w[0] == b'[' && matches!(w[1], b':' | b'.' | b'='));
            Some(if odd { Tok::Rest } else { Tok::One(close + 1) })
        }
        _ => None,
    }
}

/// ¿Casa `name` con `pat`? `*` y `?` como en `bash`; un `[…]` simple casa con un solo byte, como `?`
/// (lo conservador con su contenido: no se mira), y un `[` sin cierre es literal. Las formas que no se
/// siguen (`token`) casan con todo lo que queda, y un `}` sin su `{` en este componente (cerraba una
/// llave abierta en otro, `{.config/dayana,x}/y`) casa con cualquier nombre. `*`, `?` y `[…]` casan
/// también con nombres que empiezan por punto (sin seguir a `dotglob`), porque herramientas como
/// `find -name` sí lo hacen: así `rm ~/*` da `Deny` por `near_config`, y se acepta, porque con
/// `bash -f` ese comodín no se expande. Sobre bytes, iterativo y con un solo punto de retroceso:
/// O(n·m), sin retroceso exponencial.
pub(crate) fn glob_bytes(pat: &[u8], name: &[u8]) -> bool {
    let count = |c: u8| pat.iter().filter(|&&b| b == c).count();
    let first = |c: u8| pat.iter().position(|&b| b == c);
    let stray_close =
        count(b'}') > count(b'{') || first(b'}').is_some_and(|c| first(b'{').is_none_or(|o| c < o));
    if stray_close {
        return true;
    }
    let (mut p, mut n) = (0, 0);
    // Dónde sigue el patrón tras el último `*` y desde qué byte del nombre se reintenta.
    let mut star: Option<(usize, usize)> = None;
    while n < name.len() {
        // Cuántos bytes consume un `?` o un `[…]` simple: un carácter entero, como bash en UTF-8.
        let mut step = 1;
        let next = match token(pat, p) {
            Some(Tok::Rest) => return true,
            Some(Tok::Star(next)) => {
                p = next;
                star = Some((p, n));
                continue;
            }
            Some(Tok::One(next)) => {
                step = char_len(name, n);
                Some(next)
            }
            Some(Tok::Lit(c, next)) => (c == name[n]).then_some(next),
            None if pat.get(p) == Some(&b'?') => {
                step = char_len(name, n);
                Some(p + 1)
            }
            None => (pat.get(p) == Some(&name[n])).then_some(p + 1),
        };
        if let Some(next) = next {
            p = next;
            n += step;
        } else if let Some((sp, sn)) = star {
            star = Some((sp, sn + 1));
            p = sp;
            n = sn + 1;
        } else {
            return false;
        }
    }
    loop {
        match token(pat, p) {
            Some(Tok::Star(next)) => p = next,
            Some(Tok::Rest) => return true,
            _ => break,
        }
    }
    p == pat.len()
}

/// Los bytes del carácter UTF-8 que empieza en `name[n]`; uno si no es el inicio de una secuencia válida.
fn char_len(name: &[u8], n: usize) -> usize {
    let len = match name[n] {
        0xC0..=0xDF => 2,
        0xE0..=0xEF => 3,
        0xF0..=0xF7 => 4,
        _ => return 1,
    };
    match name.get(n..n + len) {
        Some(seq) if std::str::from_utf8(seq).is_ok() => len,
        _ => 1,
    }
}

/// Las raíces de una lista, resueltas: `~/.ssh` o `~/.bashrc` pueden ser enlaces (gestores de
/// dotfiles). Si una no se resuelve, no se sabe adónde lleva y todo da `Confirm`.
fn roots(list: &[&str], env: &PolicyEnv) -> io::Result<Vec<PathBuf>> {
    list.iter().map(|r| root(&env.home.join(r))).collect()
}

/// Una raíz protegida, resuelta como las de las listas.
fn root(path: &Path) -> io::Result<PathBuf> {
    resolve(path)?.ok_or_else(|| {
        io::Error::other(format!(
            "la ruta protegida {} pasa por /proc/<pid>",
            path.display()
        ))
    })
}

/// Como `realpath -m`: sigue cada enlace, también los rotos, y lo que no existe se añade tal cual.
/// Un `..` quita el último componente ya resuelto, que nunca es un enlace, así que `x/../.ssh` con
/// `x` inexistente, o un `..` tras un enlace, caen donde caerían de verdad.
///
/// `None` significa ruta opaca: sigue después de un enlace mágico de `/proc/<pid>`, o de algo de ahí
/// dentro que no se puede mirar, y no se sabe adónde llega. Nunca puede acabar en `Free`: `check` da
/// `Never` y `roots`, un error.
fn resolve(path: &Path) -> io::Result<Option<PathBuf>> {
    let mut out = PathBuf::from("/");
    let mut todo = pending(path);
    let mut links = 0;
    while let Some(name) = todo.pop() {
        if name == ".." {
            out.pop();
            continue;
        }
        let next = out.join(&name);
        match fs::symlink_metadata(&next) {
            Ok(m) if m.file_type().is_symlink() => {
                // Los enlaces de dentro de /proc/<pid> (`fd/*`, `cwd`, `root`, `task/*/root`) abren
                // el objeto, no la ruta que muestra `readlink`: lo que les sigue, también un `..`,
                // puede llegar a cualquier sitio. Solos ya dan Confirm. `/proc/self` y
                // `/proc/thread-self` son enlaces normales a `/proc/<pid>` y se siguen.
                if inside_proc_pid(&next) {
                    return Ok(if todo.is_empty() { Some(next) } else { None });
                }
                links += 1;
                if links > MAX_LINKS {
                    return Err(io::Error::other("demasiados enlaces simbólicos"));
                }
                let target = fs::read_link(&next)?;
                if target.as_os_str().is_empty() {
                    return Err(io::Error::other("enlace simbólico sin destino"));
                }
                if target.is_absolute() {
                    out = PathBuf::from("/");
                }
                todo.extend(pending(&target));
            }
            Ok(_) => out = next,
            // Lo que no se puede mirar dentro de /proc/<pid> puede ser un enlace mágico al ejecutarse:
            // el proceso o el descriptor del hijo aún no están, o son de otro usuario (`EACCES`).
            Err(_) if inside_proc_pid(&next) && !todo.is_empty() => return Ok(None),
            // Un archivo nuevo se compara donde se crearía.
            Err(e) if e.kind() == io::ErrorKind::NotFound => out = next,
            Err(e) => return Err(e),
        }
    }
    Ok(Some(out))
}

/// Componentes por resolver, al revés para usarlos como pila; `..` va como texto.
fn pending(path: &Path) -> Vec<OsString> {
    path.components()
        .rev()
        .filter_map(|c| match c {
            Component::Normal(n) => Some(n.to_os_string()),
            Component::ParentDir => Some(OsString::from("..")),
            Component::RootDir | Component::CurDir | Component::Prefix(_) => None,
        })
        .collect()
}

/// Claves SSH y archivos de credenciales por su nombre exacto; los `.pub` no cuentan (CC-09.9).
const KEY_NAMES: [&[u8]; 10] = [
    b"id_rsa",
    b"id_dsa",
    b"id_ecdsa",
    b"id_ed25519",
    b"id_ecdsa_sk",
    b"id_ed25519_sk",
    b"credentials",
    b"credentials.json",
    b"credentials.toml",
    b"credentials.db",
];

/// Extensiones de claves y certificados con clave privada, sin distinguir mayúsculas (CC-09.9).
const KEY_EXTENSIONS: [&[u8]; 4] = [b".pem", b".key", b".p12", b".pfx"];

/// Algún componente empieza por `.env` (`.env`, `.env.local`, `.envrc`…), es la papelera de un disco
/// (`.Trash`, `.Trash-1000`) o es una clave o unas credenciales por su nombre (`KEY_NAMES`,
/// `KEY_EXTENSIONS`). Así, leerlo pide confirmación y el recorrido previo a una búsqueda lo encuentra.
pub(super) fn sensitive_name(path: &Path) -> bool {
    path.iter().any(|c| {
        let b = c.as_encoded_bytes();
        b.starts_with(b".env")
            || b == b".Trash"
            || b.starts_with(b".Trash-")
            || KEY_NAMES.contains(&b)
            || KEY_EXTENSIONS.iter().any(|e| {
                b.len()
                    .checked_sub(e.len())
                    .and_then(|start| b.get(start..))
                    .is_some_and(|end| end.eq_ignore_ascii_case(e))
            })
    })
}

/// `/proc/<pid>`, `/proc/self` o `/proc/thread-self`, o algo dentro: `cmdline`, `environ`, `mem` y
/// `fd/*` de otro proceso del mismo uid pueden llevar tokens (SEC M4).
fn in_proc_pid(path: &Path) -> bool {
    path.starts_with("/proc")
        && path.iter().nth(2).is_some_and(|c| {
            c == "self" || c == "thread-self" || c.as_encoded_bytes().iter().all(u8::is_ascii_digit)
        })
}

/// Algo dentro de `/proc/<pid>`, `/proc/self` o `/proc/thread-self`, sin contarlos a ellos: ahí todo
/// enlace es mágico.
fn inside_proc_pid(path: &Path) -> bool {
    in_proc_pid(path) && path.parent() != Some(Path::new("/proc"))
}

/// `.git/hooks` o `.git/config` en cualquier repositorio, también los de submódulos
/// (`.git/modules/x/hooks`), o la propia `.git`: moverla o copiarla entera trae sus hooks.
pub(crate) fn in_git_hooks(path: &Path) -> bool {
    let git = OsStr::new(".git");
    path.file_name() == Some(git)
        || path
            .iter()
            .skip_while(|c| *c != git)
            .skip(1)
            .any(|c| c == "hooks" || c == "config")
}

/// Lo que Claude Code lee de un proyecto y puede ejecutar o seguir al abrirse, como los hooks de
/// git: el `.mcp.json` y todo lo que cuelga de su `.claude` (`settings*.json`, `hooks`, `skills`,
/// `agents`, `commands`, su `CLAUDE.md`…), o la propia `.claude`, que al moverla o copiarla entera
/// trae todo eso (G2 de F2, SEC M2 y SEC BAJO-1).
pub(crate) fn in_agent_config(path: &Path) -> bool {
    path.file_name() == Some(OsStr::new(".mcp.json")) || path.iter().any(|c| c == ".claude")
}

#[cfg(test)]
mod tests {
    // Este binario de pruebas no barre (`reaper::sweep`): lanzar sin el registro no le quita un
    // hijo a nadie.
    #![allow(clippy::disallowed_methods)]
    use super::Access::{Read, Search, Write};
    use super::Protection::{Confirm, Free, Never};
    use super::*;
    use dayana_common::paths::Paths;
    #[cfg(unix)]
    use std::os::unix::fs::symlink;
    use std::path::PathBuf;
    use tempfile::TempDir;

    /// Una carpeta personal de mentira. Nada fuera del `TempDir`.
    struct Fx {
        _tmp: TempDir,
        env: PolicyEnv,
    }

    fn fx() -> Fx {
        let tmp = TempDir::new().expect("TempDir");
        let env = PolicyEnv::for_tests(tmp.path(), 4242);
        Fx { _tmp: tmp, env }
    }

    impl Fx {
        fn h(&self, rel: &str) -> PathBuf {
            self.env.home.join(rel)
        }

        fn dir(&self, rel: &str) {
            std::fs::create_dir_all(self.h(rel)).expect("crear carpeta");
        }

        fn file(&self, rel: &str) {
            let p = self.h(rel);
            std::fs::create_dir_all(p.parent().expect("padre")).expect("crear padre");
            std::fs::write(p, "x").expect("crear archivo");
        }

        fn prot(&self, rel: &str, a: Access) -> Protection {
            protection(&self.h(rel), a, &self.env)
        }

        #[cfg(target_os = "linux")]
        /// `{p}0 → {p}1 → … → {p}{n-1} → target`: resolver `{p}0` sigue `n` enlaces.
        fn chain(&self, p: &str, n: usize, target: &Path) {
            for i in 0..n {
                let to = if i + 1 == n {
                    target.to_path_buf()
                } else {
                    self.h(&format!("{p}{}", i + 1))
                };
                symlink(to, self.h(&format!("{p}{i}"))).expect("symlink");
            }
        }
    }

    /// Confirmar para leer (arquitectura §10.3, CC-09.5, G2 de U02 y G2 de F2).
    const READ_PROTECTED: [&str; 45] = [
        ".ssh",
        ".gnupg",
        ".local/share/keyrings",
        ".password-store",
        ".config/gh",
        ".config/glab-cli",
        ".config/microsoft-edge",
        ".netrc",
        ".config/dayana",
        ".claude/.credentials.json",
        ".git-credentials",
        ".config/git/credentials",
        ".docker/config.json",
        ".aws",
        ".kube",
        ".npmrc",
        ".pypirc",
        ".cargo/credentials.toml",
        ".mozilla",
        ".config/google-chrome",
        ".bash_history",
        ".zsh_history",
        ".psql_history",
        ".config/rclone",
        ".var/app",
        ".config/chromium",
        ".config/BraveSoftware",
        ".local/share/dayana",
        ".claude.json",
        ".config/opera",
        ".config/vivaldi",
        ".thunderbird",
        ".config/NetworkManager",
        ".local/share/Trash",
        ".claude/projects",
        ".claude/history.jsonl",
        ".python_history",
        ".mysql_history",
        ".sqlite_history",
        ".node_repl_history",
        ".vault-token",
        ".azure",
        ".gem/credentials",
        ".terraformrc",
        ".config/Code",
    ];

    /// Destinos de escritura protegidos que no lo están para leer.
    const WRITE_ONLY_PROTECTED: [&str; 40] = [
        ".config/autostart",
        ".config/systemd",
        ".config/environment.d",
        ".local/bin",
        ".local/share/applications",
        ".local/share/gnome-shell",
        ".local/share/gnome-shell/extensions",
        ".local/share/dbus-1",
        ".local/share/dbus-1/services",
        ".local/share/nautilus",
        ".local/share/nautilus/scripts",
        ".local/share/systemd",
        ".config/gnome-session",
        ".cargo",
        ".cargo/bin",
        ".cargo/config.toml",
        ".profile",
        ".bash_profile",
        ".bash_login",
        ".bash_logout",
        ".bashrc",
        ".zshenv",
        ".zprofile",
        ".zshrc",
        ".xprofile",
        ".xsessionrc",
        ".config/fish",
        ".inputrc",
        ".pam_environment",
        ".gitconfig",
        ".config/git",
        ".config/mimeapps.list",
        ".config/nvim",
        ".vimrc",
        ".bash_aliases",
        ".tmux.conf",
        ".xinitrc",
        ".emacs",
        ".emacs.d",
        ".claude",
    ];

    #[test]
    fn cada_ruta_de_lectura_protegida_pide_confirmacion_ella_y_lo_que_cuelga() {
        let f = fx();
        for rel in READ_PROTECTED {
            // MB-02: escribir en la configuración de Dayana no se pregunta, se niega (otra prueba).
            let accesos: &[Access] = if rel == ".config/dayana" {
                &[Read]
            } else {
                &[Read, Write]
            };
            for &a in accesos {
                assert_eq!(f.prot(rel, a), Confirm, "{rel} {a:?}");
                assert_eq!(
                    f.prot(&format!("{rel}/sub/a"), a),
                    Confirm,
                    "{rel}/sub/a {a:?}"
                );
            }
        }
    }

    #[test]
    fn cada_destino_de_escritura_protegido_pide_confirmacion_solo_al_escribir() {
        let f = fx();
        for rel in WRITE_ONLY_PROTECTED {
            assert_eq!(f.prot(rel, Write), Confirm, "{rel}");
            assert_eq!(
                f.prot(&format!("{rel}/sub/a"), Write),
                Confirm,
                "{rel}/sub/a"
            );
            assert_eq!(f.prot(rel, Read), Free, "{rel} al leer");
            assert_eq!(
                f.prot(&format!("{rel}/sub/a"), Read),
                Free,
                "{rel}/sub/a al leer"
            );
        }
    }

    /// Lo que `protected_roots` debe dar para `paths`, armado solo con las copias literales de
    /// esta prueba (no con las constantes de producción): quitar una entrada de producción la
    /// hace fallar. `NEVER` va escrito a mano.
    fn expected_roots(paths: &Paths) -> std::collections::BTreeSet<PathBuf> {
        let never = [".config/dayana/secrets.toml", ".config/gcloud"];
        READ_PROTECTED
            .iter()
            .chain(WRITE_ONLY_PROTECTED.iter())
            .chain(never.iter())
            .map(|rel| paths.home.join(rel))
            .chain([
                paths.config_dir.clone(),
                paths.data_dir.clone(),
                paths.models_dir.clone(),
                paths.secrets_file.clone(),
            ])
            .collect()
    }

    fn as_set(roots: Vec<PathBuf>) -> std::collections::BTreeSet<PathBuf> {
        roots.into_iter().collect()
    }

    /// W-02a (N1, RF-05): la lista de raíces protegidas es la unión de las tres tablas más las
    /// carpetas de Dayana; es lo que W-07a usará en Windows.
    #[test]
    fn protected_roots_es_la_union_de_las_tablas_y_las_carpetas_de_dayana() {
        let paths = Paths::resolve(Path::new("/casa-de-mentira/ana"), None, None);
        assert_eq!(
            as_set(protected_roots(&paths)),
            expected_roots(&paths),
            "sobra o falta alguna raíz"
        );
    }

    #[test]
    fn protected_roots_de_windows_incluye_models_y_tmp() {
        let paths = Paths::resolve_windows(Path::new("/H"), Path::new("/R"), Path::new("/L"));
        let roots = as_set(protected_roots(&paths));
        let Some(tmp) = paths.tmp_dir.clone() else {
            panic!("en Windows hay tmp_dir");
        };
        for dir in [
            &paths.models_dir,
            &tmp,
            &paths.data_dir,
            &paths.config_dir,
            &paths.secrets_file,
        ] {
            assert!(roots.contains(dir), "falta {}", dir.display());
        }
    }

    #[test]
    fn protected_roots_incluye_cada_entrada_de_cada_tabla_bajo_home() {
        let paths = Paths::resolve(Path::new("/casa-de-mentira/ana"), None, None);
        let roots = as_set(protected_roots(&paths));
        for rel in READ_PROTECTED
            .iter()
            .chain(WRITE_ONLY_PROTECTED.iter())
            .chain([".config/dayana/secrets.toml", ".config/gcloud"].iter())
        {
            assert!(roots.contains(&paths.home.join(rel)), "falta {rel}");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn protected_roots_sigue_a_config_y_data_personalizados_fuera_de_config() {
        let home = Path::new("/casa-de-mentira/ana");
        let paths = Paths::resolve(
            home,
            Some(OsStr::new("/otro/cfg")),
            Some(OsStr::new("/otro/datos")),
        );
        let roots = as_set(protected_roots(&paths));
        assert_eq!(roots, expected_roots(&paths));
        for dir in [&paths.config_dir, &paths.data_dir, &paths.secrets_file] {
            assert!(roots.contains(dir), "falta {}", dir.display());
        }
        assert!(roots.contains(Path::new("/otro/cfg/dayana")));
        assert!(roots.contains(Path::new("/otro/datos/dayana")));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn protected_roots_no_toca_el_disco_ni_resuelve_enlaces() {
        // La carpeta personal no existe: una versión que canonicalizara fallaría o cambiaría rutas.
        let home = Path::new("/no/existe/de/ninguna/manera");
        assert!(!home.exists());
        let paths = Paths::resolve(home, None, None);
        assert_eq!(as_set(protected_roots(&paths)), expected_roots(&paths));
        // Y con enlaces reales: la raíz es la ruta léxica, no el destino del enlace.
        let f = fx();
        let real = f.h("destino-real");
        std::fs::create_dir_all(&real).expect("crear destino");
        symlink(&real, f.h(".ssh")).expect("symlink");
        let paths = Paths::resolve(&f.env.home, None, None);
        let roots = protected_roots(&paths);
        assert!(
            roots.contains(&f.h(".ssh")),
            "debe quedar el enlace, sin resolver"
        );
        assert!(!roots.contains(&real));
    }

    #[test]
    fn crear_un_archivo_de_arranque_que_no_existe_pide_confirmacion() {
        let f = fx();
        assert!(!f.h(".bash_profile").exists());
        assert_eq!(f.prot(".bash_profile", Write), Confirm);
        assert_eq!(f.prot(".config/fish/config.fish", Write), Confirm);
    }

    #[test]
    fn los_archivos_de_arranque_solo_cuentan_en_la_carpeta_personal() {
        let f = fx();
        assert_eq!(f.prot("proyecto/.bashrc", Write), Free);
    }

    #[test]
    fn git_hooks_y_git_config_se_protegen_en_cualquier_sitio_solo_al_escribir() {
        let f = fx();
        for rel in [
            "repo/.git/hooks/pre-commit",
            "a/b/.git/config",
            "repo/.git/hooks",
        ] {
            assert_eq!(f.prot(rel, Write), Confirm, "{rel}");
            assert_eq!(f.prot(rel, Read), Free, "{rel} al leer");
        }
        assert_eq!(f.prot("repo/.git/HEAD", Write), Free);
        assert_eq!(f.prot("repo/hooks/a", Write), Free);
    }

    #[test]
    fn la_configuracion_de_claude_code_de_un_proyecto_se_protege_solo_al_escribir() {
        let f = fx();
        for rel in [
            "repo/.claude/settings.json",
            "repo/.claude/settings.local.json",
            "repo/.claude/hooks/pre.sh",
            "repo/.claude/hooks",
            "repo/.mcp.json",
            "repo/.claude",
            // SEC BAJO-1: también lo que Claude Code sigue como instrucciones o lanza como agente.
            "repo/.claude/commands/x.md",
            "repo/.claude/skills/s/SKILL.md",
            "repo/.claude/agents/a.md",
            "repo/.claude/CLAUDE.md",
            "repo/.claude/otra/cosa.txt",
            "repo/sub/.claude/hooks/pre.sh",
        ] {
            assert_eq!(f.prot(rel, Write), Confirm, "{rel}");
            assert_eq!(f.prot(rel, Read), Free, "{rel} al leer");
        }
        for rel in [
            "repo/claude/hooks/x",
            "repo/settings.json",
            "repo/.claude-x/settings.json",
            "repo/.claude-x",
            "repo/x.claude/a.md",
            "repo/mcp.json",
            "repo/.mcp.json.bak",
        ] {
            assert_eq!(f.prot(rel, Write), Free, "{rel}");
        }
    }

    #[test]
    fn las_carpetas_de_dayana_del_entorno_se_protegen_aunque_esten_fuera_de_la_personal() {
        let f = fx();
        let xdg = TempDir::new().expect("TempDir");
        let env = PolicyEnv {
            config_dir: xdg.path().join("cfg/dayana"),
            data_dir: xdg.path().join("data/dayana"),
            ..f.env.clone()
        };
        let at = |rel: &str, a| protection(&xdg.path().join(rel), a, &env);
        for a in [Read, Write, Search] {
            assert_eq!(at("cfg/dayana/secrets.toml", a), Never, "{a:?}");
            // MB-02: escribir la configuración es Never; leer y buscar siguen en Confirm.
            let config = if a == Write { Never } else { Confirm };
            assert_eq!(at("cfg/dayana/config.toml", a), config, "{a:?}");
            assert_eq!(at("data/dayana/dayana.db", a), Confirm, "{a:?}");
            assert_eq!(at("cfg/otra/x", a), Free, "{a:?}");
        }
        // Buscar por encima recorre lo protegido.
        assert_eq!(at("cfg", Search), Confirm);
        // Control: con las de la carpeta personal, lo de fuera es libre.
        let fuera = xdg.path().join("cfg/dayana/secrets.toml");
        assert_eq!(protection(&fuera, Read, &f.env), Free);
        // Una carpeta de Dayana relativa es un fallo de programa: se niega todo.
        let relativa = PolicyEnv {
            data_dir: PathBuf::from("datos"),
            ..env.clone()
        };
        assert_eq!(protection(&f.h("a.txt"), Read, &relativa), Never);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn escribir_en_la_configuracion_de_dayana_es_never_y_leerla_sigue_en_confirm() {
        let f = fx();
        f.file(".config/dayana/config.toml");
        f.dir("Documentos");
        symlink(f.h(".config/dayana"), f.h("Documentos/atajo")).expect("symlink");
        symlink(
            f.h(".config/dayana/config.toml"),
            f.h("Documentos/atajo.toml"),
        )
        .expect("symlink");
        for rel in [
            ".config/dayana",
            ".config/dayana/config.toml",
            ".config/dayana/nuevo.toml", // archivo que no existe
            ".config/dayana/sub/a/b",
            ".config//dayana/config.toml",
            ".config/./dayana/config.toml",
            "Documentos/atajo",
            "Documentos/atajo/nuevo",
            "Documentos/atajo.toml",
            "Documentos/../.config/dayana/config.toml",
        ] {
            assert_eq!(f.prot(rel, Write), Never, "{rel} al escribir");
            assert_eq!(f.prot(rel, Read), Confirm, "{rel} al leer");
        }
        assert_eq!(f.prot(".config/dayana/config.toml", Search), Confirm);
        // `secrets.toml` sigue prohibido en todo.
        for a in [Read, Write, Search] {
            assert_eq!(f.prot(".config/dayana/secrets.toml", a), Never, "{a:?}");
        }
        // `data_dir` no cambia: se sigue preguntando, no se niega.
        assert_eq!(f.prot(".local/share/dayana/dayana.db", Write), Confirm);
        // Lo vecino no es la configuración.
        assert_eq!(f.prot(".config/dayana-otro/x", Write), Free);
        assert_eq!(f.prot(".config/otra/x", Write), Free);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn escribir_en_la_config_dir_del_entorno_fuera_de_home_es_never() {
        let f = fx();
        let xdg = TempDir::new().expect("TempDir");
        let env = PolicyEnv {
            config_dir: xdg.path().join("cfg/dayana"),
            ..f.env.clone()
        };
        std::fs::create_dir_all(&env.config_dir).expect("carpeta");
        symlink(&env.config_dir, f.h("atajo")).expect("symlink");
        for p in [
            env.config_dir.clone(),
            env.config_dir.join("config.toml"),
            env.config_dir.join("nuevo/a"),
            f.h("atajo/config.toml"),
        ] {
            assert_eq!(protection(&p, Write, &env), Never, "{p:?}");
            assert_eq!(protection(&p, Read, &env), Confirm, "{p:?}");
        }
        // `~/.config/dayana` sigue contando aunque `config_dir` esté en otro sitio (PT-M1).
        assert_eq!(protection(&f.h(".config/dayana/x"), Write, &env), Never);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn escribir_en_la_configuracion_por_una_ruta_que_no_se_resuelve_es_never() {
        // SF-M1: un enlace en bucle da un error de E/S; mirada como texto, sigue siendo la configuración.
        let f = fx();
        f.dir(".config/dayana");
        f.dir("Documentos");
        for rel in [".config/dayana/bucle", "Documentos/bucle"] {
            symlink(f.h(rel), f.h(rel)).expect("symlink");
        }
        assert_eq!(f.prot(".config/dayana/bucle/x", Write), Never);
        assert_eq!(f.prot(".config/dayana/bucle/x", Read), Confirm);
        // Control: fuera de la configuración, el error sigue preguntando.
        assert_eq!(f.prot("Documentos/bucle/x", Write), Confirm);
    }

    #[test]
    fn cualquier_env_pide_confirmacion_en_cualquier_componente() {
        let f = fx();
        for rel in [
            ".env",
            ".env.local",
            "proyecto/.env",
            ".env.d/a",
            "a/.envrc/b",
        ] {
            assert_eq!(f.prot(rel, Read), Confirm, "{rel}");
            assert_eq!(f.prot(rel, Write), Confirm, "{rel}");
        }
        assert_eq!(f.prot("entorno/a.txt", Read), Free);
    }

    #[test]
    fn secrets_toml_y_gcloud_no_se_tocan_nunca() {
        let f = fx();
        for rel in [
            ".config/dayana/secrets.toml",
            ".config/gcloud",
            ".config/gcloud/a",
            ".config/gcloud/legacy/credentials.db",
        ] {
            for a in [Read, Write] {
                assert_eq!(f.prot(rel, a), Never, "{rel} {a:?}");
            }
        }
        // El resto de la carpeta de Dayana solo pide confirmación.
        assert_eq!(f.prot(".config/dayana/config.toml", Read), Confirm);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn todo_proc_pid_pide_confirmacion_y_los_archivos_de_primer_nivel_no() {
        let f = fx();
        let p = |s: &str, a| protection(Path::new(s), a, &f.env);
        // Un proceso real que no es este: su `cmdline` existe de verdad.
        let mut hijo = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("lanzar sleep");
        let otro = format!("/proc/{}/cmdline", hijo.id());
        let r = p(&otro, Read);
        hijo.kill().expect("matar sleep");
        hijo.wait().expect("esperar sleep");
        assert_eq!(r, Confirm, "{otro}");
        for s in [
            "/proc/self",
            "/proc/self/environ",
            "/proc/self/cmdline",
            "/proc/self/mem",
            // Enlaces mágicos: `readlink` daría `/dev/pts/0` o la carpeta actual, que son libres.
            "/proc/self/fd/0",
            "/proc/self/cwd",
            "/proc/thread-self/environ",
            "/proc/1234/status",
            "/proc/1234",
            // Lo que no existe, sin resto (F2-U02b).
            "/proc/99999999/status",
            "/proc/self/nonexist",
            // `/proc/net` y `/proc/mounts` enlazan a `self`.
            "/proc/net/dev",
        ] {
            for a in [Read, Write, Search] {
                assert_eq!(p(s, a), Confirm, "{s} {a:?}");
            }
        }
        // Con resto tras el enlace mágico, también un `..`: Never (F2-U02b).
        for a in [Read, Write, Search] {
            assert_eq!(p("/proc/self/cwd/../../a/.ssh/id", a), Never, "{a:?}");
        }
        for s in [
            "/proc/cpuinfo",
            "/proc/meminfo",
            "/proc/uptime",
            "/proc/loadavg",
            "/proc/version",
            "/proc",
        ] {
            assert_eq!(p(s, Read), Free, "{s}");
        }
        // Recorrer /proc pasa por cada proceso.
        assert_eq!(p("/proc", Search), Confirm);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn un_enlace_hacia_proc_self_pide_confirmacion() {
        let f = fx();
        symlink("/proc/self/fd/0", f.h("x")).expect("symlink");
        symlink("/proc/self", f.h("yo")).expect("symlink");
        assert_eq!(f.prot("x", Read), Confirm);
        assert_eq!(f.prot("yo/environ", Read), Confirm);
    }

    #[test]
    fn la_comparacion_es_por_componentes_no_por_prefijo_de_texto() {
        let f = fx();
        for rel in [
            ".sshold/a",
            ".ssh-notas",
            ".awsome",
            "x.ssh/a",
            ".config/ghost",
        ] {
            assert_eq!(f.prot(rel, Read), Free, "{rel}");
            assert_eq!(f.prot(rel, Write), Free, "{rel}");
        }
    }

    #[test]
    fn una_ruta_normal_es_libre() {
        let f = fx();
        f.file("Documentos/a.txt");
        for a in [Read, Write, Search] {
            assert_eq!(f.prot("Documentos/a.txt", a), Free, "{a:?}");
            assert_eq!(f.prot("Documentos/no-existe/b.txt", a), Free, "{a:?}");
        }
        // Las conversaciones de Claude Code sí piden confirmación desde la G2 de F2 (SEC M2), aunque
        // `list_sessions` las siga leyendo sin pedirla: lo hace el demonio, no pasa por aquí.
        assert_eq!(f.prot(".claude/projects/a.jsonl", Read), Confirm);
    }

    #[test]
    fn una_ruta_relativa_o_un_home_relativo_se_niegan() {
        let f = fx();
        let relativo = PolicyEnv {
            home: PathBuf::from("casa"),
            config_dir: PathBuf::from("casa").join(".config/dayana"),
            data_dir: PathBuf::from("casa").join(".local/share/dayana"),
            ..f.env.clone()
        };
        for a in [Read, Write, Search] {
            for rel in ["a.txt", "./a.txt", "../a.txt", ""] {
                assert_eq!(
                    protection(Path::new(rel), a, &f.env),
                    Never,
                    "{rel:?} {a:?}"
                );
            }
            assert_eq!(
                protection(Path::new("/srv/a"), a, &relativo),
                Never,
                "{a:?}"
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn un_enlace_simbolico_a_ssh_pide_confirmacion() {
        // `config` y no `id_ed25519`, que ya pide confirmación por su nombre.
        let f = fx();
        f.file(".ssh/config");
        symlink(f.h(".ssh"), f.h("enlace")).expect("symlink");
        symlink(f.h(".ssh/config"), f.h("clave")).expect("symlink");
        assert_eq!(f.prot("enlace", Read), Confirm);
        assert_eq!(f.prot("enlace/config", Read), Confirm);
        // Archivo que no existe tras el enlace.
        assert_eq!(f.prot("enlace/nuevo", Read), Confirm);
        assert_eq!(f.prot("clave", Read), Confirm);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn un_enlace_a_una_ruta_de_escritura_protegida_pide_confirmacion_al_escribir() {
        let f = fx();
        f.dir(".local/bin");
        symlink(f.h(".local/bin"), f.h("atajo")).expect("symlink");
        assert_eq!(f.prot("atajo/sudo", Write), Confirm);
        assert_eq!(f.prot("atajo/sudo", Read), Free);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn un_enlace_a_secrets_toml_no_se_toca_nunca() {
        let f = fx();
        f.file(".config/dayana/secrets.toml");
        symlink(f.h(".config/dayana/secrets.toml"), f.h("s")).expect("symlink");
        assert_eq!(f.prot("s", Read), Never);
        assert_eq!(f.prot("s", Write), Never);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn un_enlace_roto_hacia_una_ruta_protegida_cuenta_como_ella() {
        let f = fx();
        f.dir(".ssh");
        symlink(f.h(".ssh/nuevo"), f.h("roto")).expect("symlink");
        assert!(!f.h(".ssh/nuevo").exists());
        assert_eq!(f.prot("roto", Write), Confirm);
        assert_eq!(f.prot("roto", Read), Confirm);
    }

    #[test]
    fn un_archivo_que_no_existe_dentro_de_ssh_pide_confirmacion() {
        let f = fx();
        f.dir(".ssh");
        assert_eq!(f.prot(".ssh/no/existe/id", Read), Confirm);
        // Y con la propia `.ssh` sin crear.
        let g = fx();
        assert_eq!(g.prot(".ssh/id", Read), Confirm);
    }

    #[test]
    fn los_puntos_punto_no_esconden_una_ruta_protegida() {
        let f = fx();
        f.dir("x");
        assert_eq!(f.prot("x/../.ssh/id", Read), Confirm);
        // Con la carpeta intermedia sin crear, un `..` léxico no debe saltarse la comparación.
        assert_eq!(f.prot("no-existe/../.ssh/id", Read), Confirm);
        assert_eq!(f.prot("no-existe/../.config/gcloud/a", Read), Never);
        assert_eq!(f.prot("no-existe/../.local/bin/x", Write), Confirm);
        // Salir de una carpeta protegida hacia una normal es libre.
        assert_eq!(f.prot(".ssh/../Documentos/a", Read), Free);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn una_busqueda_sobre_un_antepasado_de_una_ruta_protegida_pide_confirmacion() {
        let f = fx();
        f.dir("Documentos");
        f.dir(".config");
        f.dir(".local/share");
        assert_eq!(protection(&f.env.home, Search, &f.env), Confirm);
        assert_eq!(f.prot(".config", Search), Confirm);
        assert_eq!(f.prot(".local/share", Search), Confirm);
        assert_eq!(protection(Path::new("/"), Search, &f.env), Confirm);
        // La propia ruta protegida y lo que cuelga de ella.
        assert_eq!(f.prot(".ssh", Search), Confirm);
        assert_eq!(f.prot(".ssh/sub", Search), Confirm);
        // Carpetas sin nada protegido debajo, y una ruta que solo protege la escritura.
        assert_eq!(f.prot("Documentos", Search), Free);
        assert_eq!(f.prot(".local/bin", Search), Free);
    }

    #[test]
    fn leer_o_listar_el_antepasado_no_pide_confirmacion() {
        let f = fx();
        assert_eq!(protection(&f.env.home, Read, &f.env), Free);
        assert_eq!(protection(&f.env.home, Write, &f.env), Free);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn la_busqueda_sobre_un_antepasado_se_resuelve_tras_un_enlace() {
        let f = fx();
        f.dir(".config");
        symlink(f.h(".config"), f.h("c")).expect("symlink");
        assert_eq!(f.prot("c", Search), Confirm);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn un_ciclo_o_una_cadena_de_mas_de_40_enlaces_falla_cerrado() {
        let f = fx();
        symlink(f.h("b"), f.h("a")).expect("symlink");
        symlink(f.h("a"), f.h("b")).expect("symlink");
        for a in [Read, Write, Search] {
            assert_eq!(f.prot("a", a), Confirm, "{a:?}");
            assert_eq!(f.prot("a/x", a), Confirm, "{a:?}");
        }
        f.dir("Documentos");
        f.chain("l", 41, &f.h("Documentos"));
        assert_eq!(f.prot("l0/a", Read), Confirm);
        // 40 justos se siguen, como en Linux.
        f.chain("m", 40, &f.h("Documentos"));
        assert_eq!(f.prot("m0/a", Read), Free);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn una_ruta_que_sigue_tras_un_archivo_falla_cerrado() {
        // `ENOTDIR` no es `NotFound`: no se sabe adónde llevaría.
        let f = fx();
        f.file("archivo.txt");
        for a in [Read, Write, Search] {
            assert_eq!(f.prot("archivo.txt/sub", a), Confirm, "{a:?}");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn un_enlace_relativo_se_resuelve_desde_su_carpeta() {
        let f = fx();
        f.file(".ssh/id");
        f.dir("d");
        f.dir("otro");
        symlink(".ssh", f.h("x")).expect("symlink");
        symlink("../.ssh", f.h("d/s")).expect("symlink");
        symlink("../otro", f.h("d/l")).expect("symlink");
        assert_eq!(f.prot("x/id", Read), Confirm);
        assert_eq!(f.prot("d/s/id", Read), Confirm);
        assert_eq!(
            resolve(&f.h("d/l/a")).expect("resolver"),
            resolve(&f.h("otro/a")).expect("resolver")
        );
        assert_eq!(f.prot("d/l/a", Read), Free);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn los_puntos_punto_tras_un_enlace_caen_donde_cae_el_enlace() {
        let f = fx();
        f.file(".ssh/sub/a");
        f.dir("Documentos/a");
        symlink(f.h(".ssh/sub"), f.h("l")).expect("symlink");
        symlink(f.h("Documentos/a"), f.h("enlace")).expect("symlink");
        // Quitando los `..` sobre el texto saldrían `~/id` y el padre de `~`, que son libres.
        assert_eq!(f.prot("l/../id", Read), Confirm);
        assert_eq!(f.prot("enlace/../../.ssh/id", Read), Confirm);
        // Y al revés: `enlace/..` es `~/Documentos`, no `~`.
        assert_eq!(f.prot("enlace/../.ssh/id", Read), Free);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn una_raiz_protegida_que_es_un_enlace_protege_su_destino() {
        // Un gestor de dotfiles: `~/.ssh → ~/dotfiles/ssh`.
        let f = fx();
        f.file("dotfiles/ssh/id");
        symlink(f.h("dotfiles/ssh"), f.h(".ssh")).expect("symlink");
        assert_eq!(f.prot("dotfiles/ssh/id", Read), Confirm);
        // Si la raíz no se resuelve, no se sabe qué ruta real protege: todo pide confirmación.
        let g = fx();
        g.file("dotfiles/ssh/id");
        g.file("Documentos/a.txt");
        g.chain("l", 41, &g.h("dotfiles/ssh"));
        symlink(g.h("l0"), g.h(".ssh")).expect("symlink");
        assert_eq!(g.prot("dotfiles/ssh/id", Read), Confirm);
        assert_eq!(g.prot("Documentos/a.txt", Read), Confirm);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn un_hook_de_git_se_protege_tambien_a_traves_de_un_enlace() {
        let f = fx();
        f.dir("repo/.git/hooks");
        f.dir("ganchos");
        f.dir("otro/.git");
        // El enlace lleva a los hooks, o los hooks son un enlace a una carpeta normal.
        symlink(f.h("repo/.git/hooks"), f.h("atajo")).expect("symlink");
        symlink(f.h("ganchos"), f.h("otro/.git/hooks")).expect("symlink");
        assert_eq!(f.prot("atajo/pre-commit", Write), Confirm);
        assert_eq!(f.prot("otro/.git/hooks/pre-commit", Write), Confirm);
        assert_eq!(f.prot("ganchos/pre-commit", Write), Free);
        // Los de un submódulo.
        assert_eq!(
            f.prot("repo/.git/modules/x/hooks/pre-commit", Write),
            Confirm
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn un_env_se_protege_tambien_a_traves_de_un_enlace() {
        let f = fx();
        f.file(".env.local");
        f.file("normal.txt");
        symlink(f.h(".env.local"), f.h("x")).expect("symlink");
        symlink(f.h("normal.txt"), f.h(".env")).expect("symlink");
        for a in [Read, Write] {
            assert_eq!(f.prot("x", a), Confirm, "{a:?}");
            assert_eq!(f.prot(".env", a), Confirm, "{a:?}");
        }
    }

    #[test]
    fn una_clave_o_unas_credenciales_piden_confirmacion_por_su_nombre_en_cualquier_carpeta() {
        let f = fx();
        for rel in [
            "proyecto/id_rsa",
            "proyecto/id_dsa",
            "proyecto/id_ecdsa",
            "a/id_ed25519",
            "a/id_ecdsa_sk",
            "a/id_ed25519_sk",
            "a/credentials",
            "a/credentials.json",
            "a/credentials.toml",
            "a/credentials.db",
            "certs/server.key",
            "certs/ca.pem",
            "certs/yo.p12",
            "certs/yo.pfx",
            "certs/YO.PFX",
            "id_rsa/a",
        ] {
            for a in [Read, Write, Search] {
                assert_eq!(f.prot(rel, a), Confirm, "{rel} {a:?}");
            }
        }
        for rel in [
            "a/id_rsa.pub",
            "a/id_ed25519.pub",
            "src/credentials.rs",
            "a/server.keys",
            "a/llave",
            "a/pem",
            "a/id_rsa2",
        ] {
            assert_eq!(f.prot(rel, Read), Free, "{rel}");
        }
    }

    #[cfg(target_os = "linux")]
    /// F2-U02b: una ruta que atraviesa un enlace mágico de `/proc/<pid>` y sigue con más componentes
    /// da `Never`, también la libre; sin resto, sigue en `Confirm`.
    #[test]
    fn atravesar_un_enlace_magico_de_proc_da_never() {
        let f = fx();
        f.file(".config/gcloud/x");
        f.file(".config/dayana/secrets.toml");
        f.file("Documentos/x");
        let pid = std::process::id();
        let tid = std::fs::read_link("/proc/thread-self")
            .expect("thread-self")
            .file_name()
            .expect("tid")
            .to_string_lossy()
            .into_owned();
        let home = f.env.home.to_string_lossy().into_owned();
        let mut raices = vec![
            "/proc/self/root".to_string(),
            "/proc/thread-self/root".to_string(),
            format!("/proc/{pid}/task/{tid}/root"),
            "/proc/self/../self/root".to_string(),
        ];
        // `cwd` apunta a la carpeta de trabajo de la prueba: se sube hasta `/` con `..`.
        let sube = "../".repeat(64);
        raices.push(format!("/proc/self/cwd/{sube}"));
        for raiz in raices {
            for rel in [
                ".config/gcloud/x",
                ".config/dayana/secrets.toml",
                "Documentos/x",
            ] {
                let ruta = format!("{raiz}{home}/{rel}");
                for a in [Read, Write, Search] {
                    assert_eq!(
                        protection(Path::new(&ruta), a, &f.env),
                        Never,
                        "{ruta} {a:?}"
                    );
                }
            }
        }
        // Sin resto, como hoy.
        for s in ["/proc/self/fd/3", "/proc/self/root", "/proc/self/cwd"] {
            for a in [Read, Write, Search] {
                assert_eq!(protection(Path::new(s), a, &f.env), Confirm, "{s} {a:?}");
            }
        }
    }

    #[cfg(target_os = "linux")]
    /// F2-U02b: dentro de `/proc/<pid>`, lo que aún no existe puede ser un enlace mágico al ejecutarse
    /// (un proceso que nace, un descriptor del hijo): con resto da `Never`; sin resto, `Confirm`.
    #[test]
    fn lo_que_no_existe_dentro_de_proc_pid_y_sigue_da_never() {
        let f = fx();
        f.file(".config/gcloud/x");
        let home = f.env.home.to_string_lossy().into_owned();
        // Más que el `pid_max` más alto de Linux (2^22): no existe nunca.
        for raiz in [
            "/proc/99999999/root",
            "/proc/self/fd/999999",
            "/proc/self/task/99999999/cwd",
        ] {
            let ruta = format!("{raiz}{home}/.config/gcloud/x");
            for a in [Read, Write, Search] {
                assert_eq!(
                    protection(Path::new(&ruta), a, &f.env),
                    Never,
                    "{ruta} {a:?}"
                );
            }
        }
        for s in [
            "/proc/99999999/root",
            "/proc/self/fd/999999",
            "/proc/99999999",
        ] {
            for a in [Read, Write, Search] {
                assert_eq!(protection(Path::new(s), a, &f.env), Confirm, "{s} {a:?}");
            }
        }
    }

    #[cfg(target_os = "linux")]
    /// F2-U02b: lo que no se puede mirar dentro de `/proc/<pid>` y sigue también da `Never`: los
    /// descriptores de `init` son de root y `lstat` da `EACCES`.
    #[test]
    fn lo_ilegible_dentro_de_proc_pid_y_sigue_da_never() {
        // root sí puede mirarlos: no habría `EACCES` que probar.
        if rustix::process::geteuid().is_root() {
            return;
        }
        let e = std::fs::symlink_metadata("/proc/1/fd/0").expect_err("init es de otro usuario");
        assert_eq!(e.kind(), io::ErrorKind::PermissionDenied, "{e}");
        let f = fx();
        for a in [Read, Write, Search] {
            assert_eq!(
                protection(Path::new("/proc/1/fd/0/x"), a, &f.env),
                Never,
                "{a:?}"
            );
        }
    }

    #[cfg(target_os = "linux")]
    /// F2-U02b: un descriptor abierto de una carpeta, con resto, da `Never`; también por `/dev/fd`,
    /// que enlaza a `/proc/self/fd`. Sin resto, `Confirm`.
    #[test]
    fn un_descriptor_de_carpeta_con_resto_da_never() {
        let f = fx();
        f.file("Documentos/x");
        f.file(".config/dayana/secrets.toml");
        let dir = std::fs::File::open(&f.env.home).expect("abrir la carpeta personal");
        let fd = std::os::fd::AsRawFd::as_raw_fd(&dir);
        for ruta in [
            format!("/proc/self/fd/{fd}/Documentos/x"),
            format!("/dev/fd/{fd}/Documentos/x"),
            format!("/proc/self/fd/{fd}/.config/dayana/secrets.toml"),
        ] {
            for a in [Read, Write, Search] {
                assert_eq!(
                    protection(Path::new(&ruta), a, &f.env),
                    Never,
                    "{ruta} {a:?}"
                );
            }
        }
        for ruta in [format!("/proc/self/fd/{fd}"), format!("/dev/fd/{fd}")] {
            for a in [Read, Write, Search] {
                assert_eq!(
                    protection(Path::new(&ruta), a, &f.env),
                    Confirm,
                    "{ruta} {a:?}"
                );
            }
        }
    }

    #[cfg(target_os = "linux")]
    /// F2-U02b: un enlace del usuario hacia `/proc/self/root` o `/proc/self/cwd`, con resto, da `Never`.
    #[test]
    fn un_enlace_del_usuario_hacia_proc_self_root_o_cwd_da_never() {
        let f = fx();
        f.file(".config/gcloud/x");
        f.file("Documentos/x");
        symlink("/proc/self/root", f.h("Documentos/lnk")).expect("symlink");
        symlink("/proc/self/cwd", f.h("Documentos/cwdl")).expect("symlink");
        let lnk = f.h("Documentos/lnk").to_string_lossy().into_owned();
        let home = f.env.home.to_string_lossy().into_owned();
        for ruta in [
            format!("{lnk}{home}/.config/gcloud/x"),
            format!("{lnk}{home}/Documentos/x"),
            f.h("Documentos/cwdl/../x").to_string_lossy().into_owned(),
        ] {
            for a in [Read, Write, Search] {
                assert_eq!(
                    protection(Path::new(&ruta), a, &f.env),
                    Never,
                    "{ruta} {a:?}"
                );
            }
        }
    }

    #[cfg(target_os = "linux")]
    /// F2-U02b: si una raíz protegida pasa por un enlace mágico, no se sabe dónde está lo protegido
    /// y todo da `Confirm`; nunca `Free`.
    #[test]
    fn una_raiz_protegida_a_traves_de_proc_da_confirm_en_todo() {
        let f = fx();
        let real = TempDir::new().expect("TempDir");
        std::fs::create_dir_all(real.path().join("gcloud")).expect("crear carpeta");
        symlink(
            format!("/proc/self/root{}", real.path().display()),
            f.h(".config"),
        )
        .expect("symlink");
        for p in [real.path().join("gcloud/x"), real.path().join("libre")] {
            assert_eq!(protection(&p, Read, &f.env), Confirm, "{p:?}");
        }
    }

    #[test]
    fn lo_que_esta_en_una_papelera_pide_confirmacion_para_leer() {
        let f = fx();
        for rel in [
            ".local/share/Trash/files/notas.txt",
            "usb/.Trash-1000/files/notas.txt",
            "usb/.Trash/1000/files/notas.txt",
        ] {
            assert_eq!(f.prot(rel, Read), Confirm, "{rel}");
        }
        assert_eq!(f.prot("usb/.Trashy/a", Read), Free);
    }

    // ---- #74: comodines en los argumentos de ruta ----

    #[cfg(target_os = "linux")]
    mod glob {
        use super::*;
        use std::collections::BTreeSet;
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        fn env() -> PolicyEnv {
            PolicyEnv::for_tests("/home/prueba", 4242)
        }

        /// Las raíces a las que llega el patrón, sin repeticiones ni orden.
        fn targets(pattern: &str) -> BTreeSet<PathBuf> {
            glob_targets(Path::new(pattern), &env())
                .into_iter()
                .collect()
        }

        fn set(paths: &[&str]) -> BTreeSet<PathBuf> {
            paths.iter().map(PathBuf::from).collect()
        }

        #[test]
        fn glob_bytes_casa_literales_y_los_comodines_como_bash() {
            for (pat, name, want) in [
                ("abc", "abc", true),
                ("abc", "abd", false),
                ("abc", "abcd", false),
                ("", "", true),
                ("", "a", false),
                ("*", "", true),
                ("*", "abc", true),
                ("a*c", "abbc", true),
                ("a*c", "ac", true),
                ("a*c", "abbd", false),
                ("*.toml", "secrets.toml", true),
                ("*.toml", "secrets.tom", false),
                ("?", "", false),
                ("?", "a", true),
                ("??", "a", false),
                ("d?yana", "dayana", true),
                ("d?yana", "dyana", false),
                ("secrets.t?ml", "secrets.toml", true),
                ("day*", "dayana", true),
                ("gclo*", "gcloud", true),
                ("**", "x", true),
            ] {
                assert_eq!(
                    glob_bytes(pat.as_bytes(), name.as_bytes()),
                    want,
                    "{pat} / {name}"
                );
            }
        }

        /// Un `[…]` cerrado casa con un solo byte, como `?`; sin cierre, el `[` es literal.
        #[test]
        fn glob_bytes_trata_un_conjunto_entre_corchetes_como_un_solo_byte() {
            for (pat, name, want) in [
                ("secrets.[t]oml", "secrets.toml", true),
                ("secrets.[t]oml", "otro.toml", false),
                ("[t]oml", "toml", true),
                ("[ab]", "z", true),
                ("[ab]", "zzz", false),
                ("[ab]", "", false),
                ("a[b]c", "axc", true),
                ("a[b]c", "axyc", false),
                ("a[b", "a[b", true),
                ("a[b", "axb", false),
                ("[x@y]", ".", true),
            ] {
                assert_eq!(
                    glob_bytes(pat.as_bytes(), name.as_bytes()),
                    want,
                    "{pat} / {name}"
                );
            }
        }

        /// Como en bash: un `]` justo tras `[`, `[!` o `[^` es un miembro, y `[:clase:]`, `[.x.]` y
        /// `[=x=]` llevan su propio `]`. Con eso (o con `\`) el conjunto se vuelve conservador: el
        /// resto del componente casa con cualquier cosa. El conjunto simple sigue siendo un byte.
        #[test]
        fn glob_bytes_sigue_a_bash_con_los_conjuntos_raros() {
            for (pat, name, want) in [
                (".ss[[:alpha:]]", ".ssh", true),
                (".s[]s]h", ".ssh", true),
                ("[!]x]", "a", true),
                ("[^]x]", "a", true),
                ("a[[.x.]]c", "axc", true),
                ("a[[=x=]]c", "axc", true),
                ("a[b]c", "axc", true),
                ("a[b]c", "axyc", false),
                // Sin cierre, el `[` sigue siendo literal.
                ("a[b", "axb", false),
                // Una `\` dentro del conjunto lo hace raro: casa con todo lo que queda.
                ("a[\\]]c", "a]c", true),
                // `?` y un conjunto simple consumen un carácter UTF-8 entero, como bash.
                ("andr?s", "andrés", true),
                ("andr[x]s", "andrés", true),
                ("andr?s", "andrs", false),
                ("andr??s", "andrés", false),
            ] {
                assert_eq!(
                    glob_bytes(pat.as_bytes(), name.as_bytes()),
                    want,
                    "{pat} / {name}"
                );
            }
        }

        /// La barra invertida escapa como en bash; `{a,b}` es un `*`; un `{` sin cierre o un `}` suelto
        /// casan con todo; `{}` y `{x}` (sin coma) son literales.
        #[test]
        fn glob_bytes_trata_la_barra_invertida_y_las_llaves_como_bash() {
            for (pat, name, want) in [
                (".\\ssh", ".ssh", true),
                (".\\ssh", ".sh", false),
                (".s\\sh*", ".sshx", true),
                (".s\\sh*", "zzz", false),
                ("s\\a\\b\\", "sab\\", true),
                ("a\\*", "a*", true),
                ("a\\*", "ab", false),
                ("{dayana,x}", "dayana", true),
                ("{dayana,x}", "otro", true),
                ("{day,x}ana", "dayana", true),
                ("{day,x}ana", "dayan", false),
                ("{1..3}", "2", true),
                ("{.ssh", "lo-que-sea", true),
                ("id_rsa,x}", "id_rsa", true),
                ("{a,{b,c}}", "zz", true),
                ("{}", "{}", true),
                ("{}", "x", false),
                ("{x}", "x", false),
            ] {
                assert_eq!(
                    glob_bytes(pat.as_bytes(), name.as_bytes()),
                    want,
                    "{pat} / {name}"
                );
            }
        }

        /// Una `/` dentro de `{…}` parte el patrón en componentes que no cuadran: se trata como `**`.
        #[test]
        fn una_llave_partida_por_una_barra_llega_a_la_raiz() {
            assert!(
                targets("/home/prueba/{x/y,.config}/dayana/secrets.toml")
                    .contains(Path::new("/home/prueba/.config/dayana/secrets.toml"))
            );
            // El prefijo anterior a la llave tiene que casar.
            assert!(targets("/home/otro/{x/y,.config}/dayana/secrets.toml").is_empty());
        }

        #[test]
        fn un_componente_doble_asterisco_casa_con_el_resto_de_la_raiz() {
            assert!(
                targets("/home/prueba/**/secrets.toml")
                    .contains(Path::new("/home/prueba/.config/dayana/secrets.toml"))
            );
            assert!(targets("/home/prueba/**").contains(Path::new("/home/prueba/.ssh")));
            // El prefijo anterior al `**` tiene que casar.
            assert!(targets("/home/otro/**/secrets.toml").is_empty());
        }

        #[test]
        fn con_una_home_no_absoluta_se_fuerza_la_comprobacion_del_antepasado() {
            let env = PolicyEnv {
                home: PathBuf::from("relativa"),
                ..env()
            };
            assert_eq!(
                glob_targets(Path::new("/x/*"), &env),
                vec![PathBuf::from("/")]
            );
        }

        /// Una secuencia UTF-8 no válida (un inicio sin continuación) cuenta un byte.
        #[test]
        fn un_interrogante_cuenta_un_byte_si_la_secuencia_utf8_no_es_valida() {
            assert!(glob_bytes(b"a?c", b"a\xC3c"));
            assert!(glob_bytes(b"a?", b"a\xC3"));
            assert!(!glob_bytes(b"a?", b"a\xC3\xA9\xA9"));
        }

        #[test]
        fn glob_bytes_acepta_nombres_que_no_son_utf8() {
            assert!(glob_bytes(b"a?c", b"a\xffc"));
            assert!(glob_bytes(b"a*", b"a\xff\xfe"));
            assert!(glob_bytes(b"\xff*", b"\xffabc"));
            assert!(!glob_bytes(b"\xffa", b"\xfeb"));
        }

        /// `*a`×500 + `b` contra `a`×1000 es el caso que hunde a un buscador con retroceso: aquí tiene que
        /// terminar enseguida y decir que no casa.
        #[test]
        fn glob_bytes_con_un_patron_hostil_termina() {
            let pat = format!("{}b", "*a".repeat(500));
            let name = "a".repeat(1000);
            let t = std::time::Instant::now();
            assert!(!glob_bytes(pat.as_bytes(), name.as_bytes()));
            assert!(
                t.elapsed() < std::time::Duration::from_secs(5),
                "{:?}",
                t.elapsed()
            );
            // Y casa de verdad cuando la `b` está.
            assert!(glob_bytes(pat.as_bytes(), format!("{name}b").as_bytes()));
        }

        #[test]
        fn un_comodin_en_un_componente_llega_a_la_raiz_protegida() {
            assert_eq!(targets("/home/prueba/.ss?"), set(&["/home/prueba/.ssh"]));
            assert_eq!(targets("/home/prueba/.ss*"), set(&["/home/prueba/.ssh"]));
            assert_eq!(targets("/home/prueba/.gnu*"), set(&["/home/prueba/.gnupg"]));
        }

        #[test]
        fn un_comodin_y_lo_que_sigue_devuelve_la_raiz_y_no_la_ruta_entera() {
            // El patrón es más largo que la raíz: se devuelve la raíz, que es lo que lo contiene.
            assert!(
                targets("/home/prueba/.ss?/known_hosts").contains(Path::new("/home/prueba/.ssh"))
            );
            assert!(
                targets("/home/prueba/.config/gclo*/x")
                    .contains(Path::new("/home/prueba/.config/gcloud"))
            );
        }

        #[test]
        fn un_comodin_llega_a_secrets_toml_y_a_la_carpeta_de_dayana() {
            let secrets = Path::new("/home/prueba/.config/dayana/secrets.toml");
            for pattern in [
                "/home/prueba/.config/day*/secrets.toml",
                "/home/prueba/.config/d?yana/secrets.toml",
                "/home/prueba/.config/*/secrets.toml",
                "/home/prueba/.config/dayana/secrets.t?ml",
                "/home/prueba/.config/dayana/secrets.[t]oml",
                "/home/prueba/.config/dayana/*.toml",
            ] {
                assert!(targets(pattern).contains(secrets), "{pattern}");
            }
            assert!(
                targets("/home/prueba/.config/day*/x")
                    .contains(Path::new("/home/prueba/.config/dayana"))
            );
        }

        #[test]
        fn un_comodin_en_la_carpeta_personal_tambien_llega() {
            for pattern in ["/home/pr*/.ssh/x", "/*/prueba/.ssh/x"] {
                let got = targets(pattern);
                assert!(
                    got.contains(Path::new("/home/prueba/.ssh")),
                    "{pattern}: {got:?}"
                );
            }
            // `prueba?` pide un carácter más que `prueba`: no llega a nada.
            assert!(targets("/home/prueba?/.ssh/x").is_empty());
        }

        #[test]
        fn un_patron_mas_corto_que_la_raiz_devuelve_el_antepasado() {
            // `.conf*` casa con el principio de `.config/dayana`, `.config/gh`…: el antepasado común.
            assert_eq!(
                targets("/home/prueba/.conf*"),
                set(&["/home/prueba/.config"])
            );
            assert_eq!(
                targets("/home/prueba/.local/sh*"),
                set(&["/home/prueba/.local/share"])
            );
            // Más corto que todo: llega hasta la carpeta personal, que es antepasada de cada raíz.
            assert!(targets("/home/pru*").contains(Path::new("/home/prueba")));
        }

        #[test]
        fn un_patron_que_no_casa_con_nada_protegido_no_devuelve_nada() {
            for pattern in [
                "/home/prueba/*.rs",
                "/home/prueba/notas/*.md",
                "/home/prueba/proyecto/*.txt",
                "/home/prueba/Documentos/*",
                "/etc/*",
                "/home/otro/.ss?",
            ] {
                assert!(
                    targets(pattern).is_empty(),
                    "{pattern}: {:?}",
                    targets(pattern)
                );
            }
        }

        #[test]
        fn un_patron_sin_comodin_que_no_es_protegido_no_devuelve_nada() {
            assert!(targets("/home/prueba/notas/a.txt").is_empty());
        }

        #[test]
        fn un_componente_que_no_es_utf8_no_rompe_ni_oculta_la_raiz() {
            let odd = OsStr::from_bytes(b"\xff?");
            let pattern = Path::new("/home/prueba/.ssh").join(odd);
            let got: BTreeSet<PathBuf> = glob_targets(&pattern, &env()).into_iter().collect();
            assert!(got.contains(Path::new("/home/prueba/.ssh")), "{got:?}");
            let none = Path::new("/home/prueba").join(OsStr::from_bytes(b"\xff*"));
            assert!(glob_targets(&none, &env()).is_empty());
        }

        #[test]
        fn las_carpetas_de_dayana_fuera_de_home_tambien_son_raices() {
            let env = PolicyEnv {
                config_dir: PathBuf::from("/srv/xdg/cfg/dayana"),
                data_dir: PathBuf::from("/srv/xdg/data/dayana"),
                ..env()
            };
            let got: BTreeSet<PathBuf> =
                glob_targets(Path::new("/srv/xdg/cfg/day*/secrets.toml"), &env)
                    .into_iter()
                    .collect();
            assert!(
                got.contains(Path::new("/srv/xdg/cfg/dayana/secrets.toml")),
                "{got:?}"
            );
            let data: BTreeSet<PathBuf> = glob_targets(Path::new("/srv/xdg/data/d*/x"), &env)
                .into_iter()
                .collect();
            assert!(data.contains(Path::new("/srv/xdg/data/dayana")), "{data:?}");
        }
    }
}
