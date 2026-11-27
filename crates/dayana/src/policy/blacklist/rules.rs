use super::super::paths::{Access, lexical};
use super::super::risk::{PolicyEnv, Reason, Risk, on_path};
use super::UNV;
use super::args::{each_path, on_args, scheme};
use super::gui_paths;
use super::opts::{Opts, has_long, has_short, long_name, runs_with, split_value, verb};
use super::resolve::{find_program, kind_of, parts};
use super::search::{GIO_TREE, home_search, search};
use super::tables::{
    CODE_INSTALL_VERBS, DPKG_READ, FIND_RUNS, FORGE_READ, FORGE_SECRETS, GUI, INSTALL_READ,
    JOURNAL_DELETE, Kind, SERVICE_ALLOW, SERVICE_FLAGS, SERVICE_POWER, SERVICE_POWER_PREFIXES,
    SERVICE_READ, SERVICE_READ_PREFIXES, SUDO_DENIED, SUDO_LONG_VALUE, SUDO_ONLY, SUDO_SHORT_VALUE,
    SUDO_STATE, TAR_RUNS, base, listed, prefixed,
};
use super::{git, sed};
use std::path::PathBuf;

/// Riesgo propio del programa con sus opciones y riesgo de las rutas de sus argumentos.
pub(super) fn rule(
    kind: Option<Kind>,
    args: &[String],
    env: &PolicyEnv,
    dirs: &[PathBuf],
) -> [Risk; 2] {
    use Access::{Read, Search, Write};
    let with = |own: Risk, access: &[Access]| [own, on_args(args, access, env)];
    let deny = |why: &'static str| [Risk::Deny(why), Risk::Allow];
    match kind {
        // `Write` también mira lo que protege `Read` (`paths::check`): así quedan protegidos
        // `.bashrc`, `autostart` o `~/.local/bin` frente a lo que no se conoce (G2 de U06a). Aquí caen
        // también los que crean o escriben archivos de sus argumentos (`mkdir`, `touch`, `iconv -o`…).
        None => with(Risk::Allow, &[Write]),
        Some(Kind::Reader) => with(Risk::Allow, &[Read]),
        Some(Kind::Dayana) => deny("Dayana no se maneja con run_command"),
        Some(Kind::Escalate) => deny("usa sudo"),
        Some(Kind::Kill) => deny("usa system.process_kill"),
        Some(Kind::Fuser) if has_short(args, 'k') || has_long(args, "kill") => {
            deny("usa system.process_kill")
        }
        Some(Kind::Fuser) => with(Risk::Allow, &[Read]),
        // Las rutas del programa interior las mira su propio tramo.
        Some(Kind::Sudo) => [sudo(args, env, dirs), Risk::Allow],
        Some(Kind::Runner | Kind::Launcher | Kind::Network | Kind::Keyring) => with(UNV, &[Read]),
        Some(Kind::Gui) => [gui_paths(args, env), Risk::Deny(GUI)],
        Some(Kind::Delete) => with(Risk::Confirm(Reason::Delete), &[Write]),
        Some(Kind::Write) => with(write(args), &[Write]),
        Some(Kind::Tar) => with(tar(args), &[Write]),
        Some(Kind::Zstd) if has_long(args, "rm") => with(Risk::Confirm(Reason::Delete), &[Write]),
        Some(Kind::Zstd) => with(Risk::Allow, &[Write]),
        Some(Kind::Power) => with(Risk::Confirm(Reason::Power), &[Read]),
        Some(Kind::Install) => with(install(args), &[Read]),
        Some(Kind::CodeInstall) => with(code_install(args), &[Read]),
        Some(Kind::Dpkg) => with(dpkg(args), &[Read]),
        Some(Kind::Flatpak) => [gui_paths(args, env), flatpak(args)],
        Some(Kind::Snap) => with(snap(args), &[Read]),
        // El origen se mira como una búsqueda, igual que en `fs.copy` (SEC A1): se lleva lo que cuelga.
        Some(Kind::CopyMove) => with(copy_move(args), &[Search, Write]),
        Some(Kind::Ps) => with(ps(args), &[Read]),
        // `env` y `$ENV` dan el entorno; `$` ya no llega aquí.
        Some(Kind::Jq) if args.iter().any(|a| a.contains("env")) => with(UNV, &[Read]),
        Some(Kind::Jq) => with(Risk::Allow, &[Read]),
        Some(Kind::Search(s)) => [runs_with(args, s.runs, Risk::Allow), search(args, s, env)],
        // Busca en una base de datos de todo el disco: es como recorrer `home`.
        Some(Kind::Locate) => [
            Risk::Allow,
            on_args(args, &[Read], env).worst(home_search(env)),
        ],
        Some(Kind::Find) => find(args, env),
        Some(Kind::Sed) => {
            let (own, access) = sed::sed(args);
            with(own, &[access])
        }
        // `sort -o` y `split` escriben archivos.
        Some(Kind::Sort) => with(runs_with(args, "compress-program", Risk::Allow), &[Write]),
        Some(Kind::Split) => with(runs_with(args, "filter", Risk::Allow), &[Write]),
        Some(Kind::Man) => with(man(args), &[Read]),
        Some(Kind::Ip) => with(ip(args), &[Read]),
        Some(Kind::Git) => git::git(args, env),
        Some(Kind::Forge) => with(forge(args), &[Read]),
        Some(Kind::Services) => with(services(args), &[Read]),
        Some(Kind::Journal) => with(journal(args), &[Read]),
        Some(Kind::Gio) => gio(args, env),
        Some(Kind::Gsettings) => with(gsettings(args), &[Read]),
        Some(Kind::Dconf) => with(dconf(args), &[Read]),
    }
}

// ---- Reglas por programa ----

/// `sudo [opciones] prog args…` → `Confirm(Sudo)`, o lo que dé el tramo interior si es peor. Falla
/// cerrado: se niega con una opción de `SUDO_DENIED` (shell, editor, contraseña por stdin o askpass,
/// segundo plano, otra carpeta u otra raíz), y si el tramo interior es otro `sudo` o no se puede
/// verificar (intérpretes, envoltorios, por ruta, fuera del `PATH`…, SEC M2), salvo un cambio de
/// estado que se ve entero (`seen_whole`).
pub(super) fn sudo(args: &[String], env: &PolicyEnv, dirs: &[PathBuf]) -> Risk {
    let start = match sudo_command(args) {
        Ok(start) => start,
        Err(why) => return Risk::Deny(why),
    };
    let Some(inner) = args.get(start..).filter(|a| !a.is_empty()) else {
        return Risk::Confirm(Reason::Sudo);
    };
    // Git como root lee la configuración y los hooks del repositorio del usuario (SEC M3 de U06a).
    if inner.first().map(|p| base(p)).and_then(kind_of) == Some(Kind::Git) {
        return Risk::Deny(SUDO_ONLY);
    }
    let seen = seen_whole(inner, env, dirs);
    let inner_risks = parts(inner, env, dirs);
    // Un programa con pantalla da su camino bueno, no el `SUDO_ONLY` de no encontrarse (ADR-39); el
    // primer `Deny` es el de la ruta, si lo hay (`gui_paths`).
    if inner_risks.contains(&Risk::Deny(GUI)) {
        return inner_risks.into_iter().fold(Risk::Allow, Risk::worst);
    }
    let mut risk = Risk::Confirm(Reason::Sudo);
    for r in inner_risks {
        match r {
            Risk::Confirm(Reason::UnverifiedCommand) if seen => {}
            Risk::Confirm(Reason::UnverifiedCommand | Reason::Sudo) => {
                return Risk::Deny(SUDO_ONLY);
            }
            r => risk = risk.worst(r),
        }
    }
    risk
}

/// El tramo interior de `sudo` es un cambio de estado de `SUDO_STATE` que se ve entero: su programa
/// está en el `PATH` fijo, no lleva una URI `file:` de otra máquina y no ejecuta ni lee lo que no se
/// ve en el argv.
pub(super) fn seen_whole(inner: &[String], env: &PolicyEnv, dirs: &[PathBuf]) -> bool {
    let Some((prog, args)) = inner.split_first() else {
        return false;
    };
    if !listed(SUDO_STATE, prog) {
        return false;
    }
    let hides = match prog.as_str() {
        // `edit` abre un editor como root; una unidad dada por ruta (`link`, `enable ~/x.service`)
        // hace servicio de root lo que diga un archivo que no se ve.
        "systemctl" => args
            .iter()
            .any(|a| a == "edit" || (!a.starts_with('-') && a.contains('/'))),
        // `-t fuse.<prog>` y `<prog>#origen` ejecutan `<prog>` (mount.fuse3); `-T`/`--fstab` toma las
        // líneas de otro archivo.
        "mount" => {
            args.iter().any(|a| a.contains("fuse"))
                || has_short(args, 'T')
                || has_long(args, "fstab")
        }
        _ => false,
    };
    // Un error al resolver el programa no es «se ve entero»: se registra y falla cerrado (SF B4').
    let found = match find_program(prog, env, dirs) {
        Ok(found) => !found.is_empty(),
        Err(e) => {
            tracing::warn!(program = ?prog, error = %e, "no se pudo resolver el programa de sudo");
            false
        }
    };
    !hides && found && each_path(args, env, |_| Risk::Allow) == Risk::Allow
}

/// Dónde empieza el programa en los argumentos de `sudo`. `Err` con el motivo si aparece una opción de
/// `SUDO_DENIED`, larga (también abreviada) o corta (también en un grupo, antes de la primera letra
/// con valor).
pub(super) fn sudo_command(args: &[String]) -> Result<usize, &'static str> {
    let mut i = 0;
    while let Some(a) = args.get(i).filter(|a| a.starts_with('-')) {
        i += 1;
        if a == "--" {
            break;
        }
        if let Some(long) = a.strip_prefix("--") {
            let (name, value) = split_value(long);
            if let Some((_, _, why)) = SUDO_DENIED.iter().find(|(_, f, _)| long_name(name, f)) {
                return Err(why);
            }
            if value.is_none()
                && SUDO_LONG_VALUE
                    .split_whitespace()
                    .any(|f| long_name(name, f))
            {
                i += 1;
            }
            continue;
        }
        for (j, c) in a.char_indices().skip(1) {
            if let Some((_, _, why)) = SUDO_DENIED.iter().find(|(s, _, _)| *s == c) {
                return Err(why);
            }
            if SUDO_SHORT_VALUE.contains(c) {
                if a[j + c.len_utf8()..].is_empty() {
                    i += 1;
                }
                break;
            }
        }
    }
    Ok(i)
}

/// Lo de `WRITE`: `WriteFile`, salvo que ejecute un programa (`tar --to-command`, `-I`, `-F`,
/// `zip -TT`…).
pub(super) fn write(args: &[String]) -> Risk {
    let tt = args
        .iter()
        .any(|a| !a.starts_with("--") && a.strip_prefix('-').is_some_and(|s| s.contains("TT")));
    if tt || has_short(args, 'I') || has_short(args, 'F') {
        UNV
    } else {
        runs_with(args, TAR_RUNS, Risk::Confirm(Reason::WriteFile))
    }
}

/// Como `write`, y en la forma antigua de `tar`, sin guion, la primera palabra son letras de opción
/// (`tar xIf prog a.tar`, R M2).
pub(super) fn tar(args: &[String]) -> Risk {
    match args.first() {
        Some(a) if !a.starts_with('-') && a.contains(['I', 'F']) => UNV,
        Some(_) | None => write(args),
    }
}

/// `apt`/`apt-get`/`dpkg` con una opción que ejecuta programas: `-o`/`--option` (p. ej.
/// `APT::Update::Pre-Invoke`), `-c`/`--config-file`, `--pre-invoke` y `--post-invoke` (SEC M2 de U06a).
pub(super) fn apt_runs(args: &[String]) -> bool {
    has_short(args, 'o')
        || has_short(args, 'c')
        || ["option", "config-file", "pre-invoke", "post-invoke"]
            .iter()
            .any(|f| has_long(args, f))
}

pub(super) fn install(args: &[String]) -> Risk {
    if apt_runs(args) {
        return UNV;
    }
    match verb(args, "") {
        Some(v) if listed(INSTALL_READ, v) => Risk::Allow,
        Some(_) | None => Risk::Confirm(Reason::Install),
    }
}

pub(super) fn code_install(args: &[String]) -> Risk {
    match verb(args, "") {
        Some(v) if listed(CODE_INSTALL_VERBS, v) => Risk::Confirm(Reason::Install),
        Some(_) | None => UNV,
    }
}

pub(super) fn dpkg(args: &[String]) -> Risk {
    if apt_runs(args) {
        return UNV;
    }
    match args.first() {
        Some(a) if listed(DPKG_READ, a) => Risk::Allow,
        Some(_) | None => Risk::Confirm(Reason::Install),
    }
}

/// `snap run` (tras opciones) lanza un programa como `flatpak run`; lo demás, como `install`.
pub(super) fn snap(args: &[String]) -> Risk {
    if args
        .iter()
        .find(|a| !a.starts_with('-'))
        .is_some_and(|a| a == "run")
    {
        return Risk::Deny(GUI);
    }
    install(args)
}

pub(super) fn flatpak(args: &[String]) -> Risk {
    // `run` tras opciones (`--user`, `-v`), que `verb` no salta; los demás verbos siguen con `verb`, que
    // no confunde con el verbo el valor de una opción (`--installation list`).
    if args
        .iter()
        .find(|a| !a.starts_with('-'))
        .is_some_and(|a| a == "run")
    {
        return Risk::Deny(GUI);
    }
    match verb(args, "") {
        Some(v) if listed(INSTALL_READ, v) => Risk::Allow,
        Some(_) | None => Risk::Confirm(Reason::Install),
    }
}

/// `cp`/`mv` con `-n` o `--no-clobber` no sobrescriben, salvo que otra opción lo fuerce (en `mv`
/// gana la última de `-f -i -n`; aquí basta con que aparezca). `-n` se busca como getopt, porque `-S`
/// y `-t` llevan valor (`cp -Sn`, `cp -tn`); lo que fuerza, en cualquier sitio.
pub(super) fn copy_move(args: &[String]) -> Risk {
    let long_value = |n: &str| {
        ["suffix", "target-directory", "sparse", "no-preserve"]
            .iter()
            .any(|f| long_name(n, f))
    };
    let o = Opts::parse(args, "St", long_value);
    let no_clobber = o.short('n') || o.long("no-clobber");
    let forced = has_short(args, 'f')
        || has_short(args, 'u')
        || ["force", "update", "remove-destination", "exchange"]
            .iter()
            .any(|f| has_long(args, f));
    if no_clobber && !forced {
        Risk::Allow
    } else {
        Risk::Confirm(Reason::WriteFile)
    }
}

/// `ps` con `e` (formato BSD, sin guion) muestra el entorno de cada proceso, con las claves exportadas
/// (SEC H3). Los valores de `-o`, `-u`, `-C`… no cuentan.
pub(super) fn ps(args: &[String]) -> Risk {
    let o = Opts::parse(args, "CGgoOpqstuU", |_| false);
    if o.operands.iter().any(|w| w.contains('e')) {
        UNV
    } else {
        Risk::Allow
    }
}

/// `find` ejecuta o escribe con `FIND_RUNS`/`-fprint*` (va antes que `-delete` para que `sudo` lo vea).
/// Recorre sus puntos de partida, que van antes de la expresión; sin ninguno, la carpeta de trabajo.
pub(super) fn find(args: &[String], env: &PolicyEnv) -> [Risk; 2] {
    let own = if args
        .iter()
        .any(|a| listed(FIND_RUNS, a) || a.starts_with("-fprint"))
    {
        UNV
    } else if args.iter().any(|a| a == "-delete") {
        Risk::Confirm(Reason::Delete)
    } else {
        Risk::Allow
    };
    let mut i = 0;
    while let Some(a) = args
        .get(i)
        .filter(|a| matches!(a.as_str(), "-H" | "-L" | "-P" | "-D") || a.starts_with("-O"))
    {
        i += if a == "-D" { 2 } else { 1 };
    }
    let starts = args
        .iter()
        .skip(i)
        .take_while(|a| !a.starts_with('-') && !matches!(a.as_str(), "!" | "(" | ")" | ","))
        .count();
    let paths = on_args(args, &[Access::Search], env);
    [
        own,
        if starts == 0 {
            paths.worst(home_search(env))
        } else {
            paths
        },
    ]
}

/// `man -P`/`--pager` y `-H`/`--html` ejecutan el programa que se les da (CC-09.5).
pub(super) fn man(args: &[String]) -> Risk {
    if has_short(args, 'P')
        || has_short(args, 'H')
        || has_long(args, "pager")
        || has_long(args, "html")
    {
        UNV
    } else {
        Risk::Allow
    }
}

/// `ip netns exec` e `ip vrf exec` ejecutan un programa, e `ip -batch` lee órdenes de un archivo.
/// iproute2 acepta cualquier prefijo (`ip -b f`, `ip netns e x sh`) y `--` delante de una opción.
pub(super) fn ip(args: &[String]) -> Risk {
    let runs = args.iter().any(|a| match a.strip_prefix('-') {
        Some(o) => long_name(o.strip_prefix('-').unwrap_or(o), "batch"),
        None => long_name(a, "exec"),
    });
    if runs { UNV } else { Risk::Allow }
}

/// `gh`/`glab`: la lectura (`gh pr list`, `glab ci view`, `gh status`) es libre; `FORGE_SECRETS`
/// toca el token, los secretos o las claves; `api` y el resto publican en la forja.
pub(super) fn forge(args: &[String]) -> Risk {
    let word = |i: usize| args.get(i).map(String::as_str);
    match (word(0), word(1)) {
        (Some(g), _) if listed(FORGE_SECRETS, g) => Risk::Confirm(Reason::ProtectedPath),
        (Some("status"), _) => Risk::Allow,
        (Some(group), Some(v))
            if !group.starts_with('-') && group != "api" && listed(FORGE_READ, v) =>
        {
            Risk::Allow
        }
        _ => Risk::Confirm(Reason::GitForge),
    }
}

pub(super) fn services(args: &[String]) -> Risk {
    match verb(args, SERVICE_FLAGS) {
        Some(v) if listed(SERVICE_POWER, v) || prefixed(SERVICE_POWER_PREFIXES, v) => {
            Risk::Confirm(Reason::Power)
        }
        Some(v)
            if listed(SERVICE_ALLOW, v)
                || listed(SERVICE_READ, v)
                || prefixed(SERVICE_READ_PREFIXES, v) =>
        {
            Risk::Allow
        }
        Some(_) | None => UNV,
    }
}

pub(super) fn journal(args: &[String]) -> Risk {
    if JOURNAL_DELETE.split_whitespace().any(|f| has_long(args, f)) {
        Risk::Confirm(Reason::Delete)
    } else {
        Risk::Allow
    }
}

/// `gio <orden>`: sus rutas se miran como escritura, como en `cp` y `mv`. Lo que no es lectura,
/// borrado o escritura (`launch`, `open`, `mount`, `mime`…) pide aprobación.
pub(super) fn gio(args: &[String], env: &PolicyEnv) -> [Risk; 2] {
    // GLib quita los `..` como texto y `paths` sigue los enlaces, como el kernel: con `L` enlazado a
    // otra carpeta, `L/../.ssh` es `~/.ssh` para GIO. Se miran las dos y vale la peor (SEC M-B).
    // Abren una ventana, como `Kind::Gui`.
    if matches!(args.first().map(String::as_str), Some("open" | "launch")) {
        return [gui_paths(args, env), Risk::Deny(GUI)];
    }
    let paths = on_args(args, &[Access::Write], env).worst(each_path(args, env, |p| {
        on_path(&lexical(p), Access::Write, env)
    }));
    // Otros esquemas (`trash:`, `admin:`, `archive:`, `sftp:`…) llegan a archivos que `paths` no ve.
    if args
        .iter()
        .any(|a| scheme(a).is_some_and(|s| !matches!(s, "http" | "https" | "file")))
    {
        return [UNV, paths];
    }
    let Some((verb, rest)) = args.split_first() else {
        return [UNV, paths];
    };
    let own = match verb.as_str() {
        "tree" => {
            let textual = each_path(rest, env, |p| on_path(&lexical(p), Access::Search, env));
            return [
                Risk::Allow,
                paths.worst(search(rest, &GIO_TREE, env)).worst(textual),
            ];
        }
        "cat" | "info" | "list" | "monitor" | "mkdir" | "version" | "help" => Risk::Allow,
        "trash" | "remove" => Risk::Confirm(Reason::Delete),
        // Como `cp` y `mv` sin `-n`: sobrescriben.
        "copy" | "move" | "rename" | "save" | "set" => Risk::Confirm(Reason::WriteFile),
        _ => UNV,
    };
    [own, paths]
}

pub(super) fn gsettings(args: &[String]) -> Risk {
    match verb(args, "") {
        // F2.3: `reset*` (`reset`, `reset-recursively`).
        Some(v) if v == "set" || v.starts_with("reset") => UNV,
        Some(_) => Risk::Allow,
        None => UNV,
    }
}

/// Solo pasa la lectura; `write`, `reset`, `load`, `compile`… cambian o escriben (F2.3).
pub(super) fn dconf(args: &[String]) -> Risk {
    match verb(args, "") {
        Some("read" | "list" | "dump" | "watch" | "help") => Risk::Allow,
        Some(_) | None => UNV,
    }
}
