//! La lista negra de `run_command` en Windows (W-07a; CC-07.1, ADR-70, A6.1 a A6.3) y el plan de
//! ejecución. Pura: el plan de ejecución llega inyectado (lo que existe en el PATH se busca fuera).
//!
//! - **No analizable** (`Confirm(UnverifiedCommand)`): un `& | < > ^ % ! ( ) "` o `, ;`, un salto de
//!   línea, un carácter de control o un espacio que no sea ` ` ni tab (`\u{a0}`…) en la línea (una
//!   tubería también: `|` es metacarácter de `cmd`); una línea vacía o de más de [`MAX_COMMAND`] BYTES;
//!   un `=` en las órdenes internas de `cmd` (separa argumentos); un carácter no ASCII en un programa
//!   externo (WorstFit); un programa dado por ruta; un programa que no sea `.exe` (`.bat .cmd .com
//!   .pif .ps1 .vbs .js`…); un programa que no se encuentra (`RunPlan::NotFound`); y los intérpretes,
//!   envoltorios y LOLBins de ADR-70. Antes de rendirse, si la línea nombra `secrets.bin`, `\gcloud` o
//!   redirige a la configuración de Dayana, es `Deny`.
//! - Se compara el nombre escrito Y el de la imagen que se ejecuta (`RunPlan::External`), sin extensión
//!   y sin distinguir mayúsculas; gana el peor de los dos.
//! - Categorías y riesgos, de ADR-70 y con los `Reason` que ya existen: red, ajustes y lanzadores →
//!   `UnverifiedCommand`; `runas`, `sudo`, `gsudo` y `psexec -s` → `Sudo`; instalar (los gestores de
//!   paquetes salvo lo de solo lectura) → `Install`; escribir → `WriteFile`; borrar (y `robocopy /mir`)
//!   → `Delete`; la forja (`git push`, `gh`, `glab`) → `GitForge`; energía → `Power`.
//! - Las rutas pasan por `paths::protection_via` (`Never` → `Deny`; `Confirm` → `ProtectedPath` si la
//!   línea no pedía ya aprobación por otra razón). Todo operando de un programa (menos `echo`) es una
//!   ruta, también el valor de `-x=…` y `/x:…`; en `findstr` y `where` el primero es el patrón. En
//!   `findstr`, el valor de `/d:…` (una carpeta) se mira con búsqueda y es otra base, además del
//!   perfil, de las rutas relativas; una lista con `;` en el mismo token es no analizable. Con letras
//!   pegadas (`/ig:`, `/sf:`…), cuenta la última letra: `/f:` y `/g:` piden al menos confirmación
//!   (`UnverifiedCommand`); una `s` entre las letras (`-S/I`, `/si/b`) recorre. Un operando que
//!   empieza por `/` es una ruta si empieza por `//` o lleva otra barra después del nombre; si no, es
//!   un interruptor. En `git` solo `-` es interruptor, y `/x` está en la raíz de la unidad del perfil.
//!   Se miran como lectura y, en los programas que escriben, borran, instalan o cambian ajustes,
//!   también como escritura. Con un interruptor recursivo (`/s`, `/r`, `/t`, `/e`, `-r`,
//!   `--recursive`) o en `tar`, `7z`, `xcopy`, `robocopy`, `compact` y `cipher` cuenta la regla del
//!   antepasado; en `git`, cada operando de ruta también (como `git diff Music .` fuera de un
//!   repositorio). Un argumento relativo se resuelve contra el perfil. Un comodín (`*`, `?`) en
//!   cualquier componente pide confirmación (salvo `dir` sin recorrer); `Deny` si podría casar lo de
//!   «nunca».
//! - Las internas de `cmd` fuera de `INTERNAL` (`del`, `copy`, `mklink`…) se clasifican, pero `run_plan`
//!   no las conoce: dan `NotFound` y no se ejecutan (W-07b).

use super::components;
use super::paths::{
    KnownFolders, PathResolver, backslashed, has_drive, is_reserved_name, never_roots_windows,
    norm, protected_roots_windows, protection_via, text_check, worst,
};
use crate::policy::paths::{Access, Protection};
use crate::policy::risk::{Reason, Risk};
use dayana_common::paths::Paths;
use std::io;

/// Una línea más larga no se analiza (como `MAX_COMMAND` de Linux). Cuenta BYTES (`str::len`), no
/// caracteres.
pub const MAX_COMMAND: usize = 4096;

/// Órdenes internas de `cmd`: se ejecutan con `cmd.exe /d /c` desde `GetSystemDirectoryW`.
pub const INTERNAL: [&str; 4] = ["dir", "type", "echo", "where"];

/// Con qué se mira la ruta de un argumento: las carpetas conocidas, las rutas de Dayana y quien abre.
pub struct CommandCtx<'a> {
    pub kf: &'a KnownFolders,
    pub paths: &'a Paths,
    pub resolver: &'a dyn PathResolver,
}

/// Cómo se ejecuta un programa (ADR-70, «Ejecución»).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunPlan {
    /// Orden interna de `cmd`: `cmd.exe /d /c <nombre> …`, con el `cmd.exe` de System32, nunca `%COMSPEC%`.
    Internal(&'static str),
    /// `CreateProcessW` directo, solo `.exe`, con esta ruta absoluta hallada en el PATH del sistema.
    External { abs: String },
    /// No es interna y ningún directorio del PATH del sistema tiene su `.exe`.
    NotFound,
}

const UNV: Risk = Risk::Confirm(Reason::UnverifiedCommand);
const DENY: Risk = Risk::Deny("ruta prohibida");

/// Metacaracteres de `cmd`: con ellos, el argv no sería lo que ejecuta (ADR-70). Los saltos de línea y
/// demás controles se miran aparte.
const UNPARSEABLE: [char; 10] = ['&', '|', '<', '>', '^', '%', '!', '(', ')', '"'];

/// Intérpretes, envoltorios, LOLBins, lanzadores y red (ADR-70): `Confirm(UnverifiedCommand)`. Además,
/// todo lo que empieza por `python`.
const UNVERIFIED: &[&str] = &[
    "cmd",
    "powershell",
    "powershell_ise",
    "pwsh",
    "wscript",
    "cscript",
    "mshta",
    "rundll32",
    "regsvr32",
    "regasm",
    "regsvcs",
    "installutil",
    "msbuild",
    "py",
    "perl",
    "ruby",
    "php",
    "java",
    "javaw",
    "dotnet",
    "node",
    "deno",
    "bun",
    "go",
    "make",
    "sh",
    "bash",
    "wsl",
    "forfiles",
    "pcalua",
    "npx",
    "cmstp",
    "mofcomp",
    "odbcconf",
    "infdefaultinstall",
    "syncappvpublishingserver",
    "hh",
    "pyw",
    "uv",
    "uvx",
    "pipx",
    "bunx",
    "tsx",
    "corepack",
    // Compiladores, intérpretes y editores que ejecutan lo que abren.
    "rustc",
    "gcc",
    "cl",
    "cmake",
    "mvn",
    "gradle",
    "lua",
    "rscript",
    "julia",
    "code",
    "presentationhost",
    "scriptrunner",
    "vaultcmd",
    // Compiladores de .NET: ejecutan lo que compilan.
    "csc",
    "vbc",
    "jsc",
    // Lanzadores fuera del árbol y ejecución remota.
    "start",
    "explorer",
    "at",
    "wt",
    "conhost",
    "winrs",
    "msra",
    // Red.
    "curl",
    "wget",
    "certutil",
    "bitsadmin",
    "ssh",
    "ssh-keygen",
    "scp",
    "sftp",
    "ftp",
    "tftp",
    "telnet",
    "finger",
    "nslookup",
    "tracert",
    "pathping",
    // `ping` también: lleva datos a cualquier host, como `nslookup` y `tracert`.
    "ping",
    "winrm",
    "mstsc",
    "msedge",
    "chrome",
    "firefox",
    // Cerrar procesos o sesiones (#126): saltaría los protegidos de `process_kill` y CC-12.4, y de la
    // línea no se sabe a quién cierra.
    "taskkill",
    "tskill",
    "kill",
    "pkill",
    "killall",
    "pskill",
    "pskill64",
    "spps",
    "stop-process",
    "reset",
    "rwinsta",
    // Congelar un proceso o enganchar un depurador (`-p`/`-pn` se adjuntan y pueden terminarlo, y
    // sin ellos lanzan un programa): de la línea no se sabe a quién afectan. `psshutdown` apaga el
    // equipo: va a `Power` en `by_name`.
    "pssuspend",
    "pssuspend64",
    "cdb",
    "ntsd",
    "windbg",
    "windbgx",
    "kd",
    // `-k` mata el proceso; también vuelca su memoria, que puede llevar secretos.
    "procdump",
    "procdump64",
    // Cliente de mantenimiento de monorepos de Git (equivalente a ejecutar código vía git).
    "scalar",
];

/// Ajustes del sistema y persistencia (ADR-70): `Confirm(UnverifiedCommand)`, y sus rutas se miran
/// también como escritura.
const SETTINGS: &[&str] = &[
    "reg",
    "regedit",
    "regini",
    "schtasks",
    "sc",
    "net",
    "net1",
    "netsh",
    "wmic",
    "wevtutil",
    "vssadmin",
    "diskshadow",
    "wbadmin",
    "cipher",
    "bcdedit",
    "icacls",
    "cacls",
    "takeown",
    "psexec",
    "psexec64",
    "certreq",
    "set-executionpolicy",
    "setx",
    "mklink",
    "attrib",
    "fsutil",
    "diskpart",
    "dism",
    "pnputil",
    "mountvol",
    "cmdkey",
    "esentutl",
    "fodhelper",
    "computerdefaults",
    "eventvwr",
    "sdclt",
    "wsreset",
    "msdt",
    "mmc",
    "control",
    "sdbinst",
    "cleanmgr",
    "subst",
];

/// Archivadores: `Confirm(UnverifiedCommand)` (extraen y escriben donde quieran), y sus rutas se miran
/// también como escritura.
const ARCHIVERS: &[&str] = &["tar", "7z", "7za", "diantz"];
/// Programas cuyos operandos se recorren aunque no lleven un interruptor recursivo.
const RECURSIVE: &[&str] = &[
    "tar", "7z", "7za", "xcopy", "robocopy", "compact", "cipher", "rg", "grep", "egrep", "fgrep",
    "fd", "ag", "ack", "du", "tree",
];
/// Órdenes internas de `cmd` en las que `=` separa argumentos como un espacio (`type a=.ssh\x`).
const EQ_SEPARATES: &[&str] = &[
    "del", "erase", "rd", "rmdir", "copy", "move", "ren", "rename", "mklink", "start",
];

const WRITE: &[&str] = &[
    "copy", "xcopy", "robocopy", "move", "ren", "replace", "expand", "extrac32", "makecab",
    "compact",
];
const DELETE: &[&str] = &["del", "erase", "rd", "rmdir", "format", "remove-item"];
/// Opciones de `robocopy` que borran en el destino o en el origen.
const ROBOCOPY_DELETES: &[&str] = &["/mir", "/purge", "/move", "/mov"];
/// Gestores de paquetes: todo es `Install` salvo `list`, `show` y `search`. (`npm`, `cargo`, `yarn` y
/// `pnpm` tienen su propia regla, y `winget` instala por UAC: es `Sudo`.)
const INSTALL: &[&str] = &[
    "choco",
    "scoop",
    "pip",
    "pip3",
    "msiexec",
    "add-appxpackage",
];

/// Nombre del programa para comparar: el último componente de la ruta (`\` o `/`), en minúsculas y
/// sin la extensión (`C:\…\PWSH.EXE` → `pwsh`, `CMD` → `cmd`, `x.bat` → `x`).
pub(crate) fn program_name(argv0: &str) -> String {
    let file = file_name(argv0).to_lowercase();
    match file.rsplit_once('.') {
        Some((stem, _)) => stem.to_string(),
        None => file,
    }
}

fn file_name(path: &str) -> &str {
    path.rsplit_once(['\\', '/']).map_or(path, |(_, f)| f)
}

/// Extensión del último componente, en minúsculas.
fn extension(path: &str) -> Option<String> {
    file_name(path)
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_lowercase())
}

/// Alguna opción larga de git es `full`, también abreviada (`--no-ind` → `--no-index`).
fn git_is_long(arg: &str, full: &str) -> bool {
    arg.strip_prefix("--")
        .and_then(|n| {
            let name = n.split_once('=').map_or(n, |(n, _)| n);
            (!name.is_empty()).then_some(name)
        })
        .is_some_and(|name| full.starts_with(name))
}

/// Opción corta de git (`-a`, `-rf`…); laxa a propósito para endurecer la regla.
fn git_has_short(args: &[&str], c: char) -> bool {
    args.iter()
        .any(|a| !a.starts_with("--") && a.strip_prefix('-').is_some_and(|s| s.contains(c)))
}

/// `diff`, `log` y `show` con `--no-index` o `-a` comparan carpetas arbitrarias (CC-09.2, SEC A1).
fn git_diff_log_show_unv(rest: &[&str]) -> bool {
    rest.iter().any(|a| git_is_long(a, "no-index")) || git_has_short(rest, 'a')
}

/// `-c core.*`, `-ccore.*` y `--config-env[=| ]core.*` (`hooksPath`, `fsmonitor`, `pager`…) pisan lo que
/// endurece `command_spec` y ejecutan código del usuario (#144). Se mira en todos los argumentos.
fn git_sets_core(args: &[&str]) -> bool {
    let core = |v: &str| v.to_ascii_lowercase().starts_with("core.");
    args.iter().enumerate().any(|(i, a)| {
        let next = || args.get(i + 1).is_some_and(|v| core(v));
        match *a {
            "-c" => next(),
            a if a.eq_ignore_ascii_case("--config-env") => next(),
            a => {
                a.strip_prefix("-c").is_some_and(core)
                    || a.get(..13)
                        .is_some_and(|p| p.eq_ignore_ascii_case("--config-env="))
                        && core(&a[13..])
            }
        }
    })
}

/// Git (CC-09): lo de solo lectura, sin preguntar; destruir y la forja, con su motivo; el resto
/// (alias, `-c`, `config`, hooks al hacer commit…) puede ejecutar código.
// shortcut: una opción global (`-C dir`) ya no se analiza; analizarla si estorba en el uso real.
fn git(args: &[&str]) -> Risk {
    if git_sets_core(args) {
        return Risk::Deny("configuración de git que ejecuta código");
    }
    let Some(sub) = args.first().map(|a| a.to_lowercase()) else {
        return Risk::Allow;
    };
    let rest = args.get(1..).unwrap_or(&[]);
    // Git acepta abreviaturas de las opciones largas: `--ext` es `--ext-diff`, `--open` es
    // `--open-files-in-pager`, `--text` es `--textconv`. Por eso cualquier `--e*`, `--o*` o `--t*` puede
    // ejecutar código. Falla cerrado: `--oneline` solo se admite escrito entero, y `--topo-order` o
    // `--tags` quedan como no analizables.
    let runs_code = args.iter().any(|a| {
        let low = a.to_lowercase();
        a.starts_with("-O")
            || low.starts_with("--show-sig")
            || (["--e", "--o", "--t"].iter().any(|p| low.starts_with(p)) && low != "--oneline")
    });
    if matches!(sub.as_str(), "diff" | "log" | "show") && git_diff_log_show_unv(rest) {
        return UNV;
    }
    match sub.as_str() {
        "status" | "log" | "diff" | "show" | "blame" | "describe" | "rev-parse" | "ls-files"
        | "ls-tree" | "shortlog" | "version"
            if !runs_code =>
        {
            Risk::Allow
        }
        "clean" | "rm" | "reset" | "restore" | "checkout" => Risk::Confirm(Reason::Delete),
        "push" | "pull" | "fetch" | "clone" | "remote" | "submodule" | "ls-remote" => {
            Risk::Confirm(Reason::GitForge)
        }
        _ => UNV,
    }
}

/// Riesgo de un programa por su nombre (ADR-70), con sus argumentos.
fn by_name(name: &str, args: &[&str]) -> Risk {
    let first = args.first().map(|a| a.to_lowercase());
    let verb = first.as_deref();
    let reads = matches!(verb, Some("list" | "show" | "search"));
    let has = |opts: &[&str]| {
        args.iter()
            .any(|a| opts.iter().any(|o| a.eq_ignore_ascii_case(o)))
    };
    match name {
        "runas" | "sudo" | "gsudo" => Risk::Confirm(Reason::Sudo),
        "psexec" | "psexec64" if has(&["-s"]) => Risk::Confirm(Reason::Sudo),
        "git" => git(args),
        "gh" | "glab" => Risk::Confirm(Reason::GitForge),
        "shutdown" | "logoff" | "slidetoshutdown" | "tsdiscon" | "psshutdown" | "psshutdown64"
        | "pslogoff" => Risk::Confirm(Reason::Power),
        // `gpupdate` a secas solo refresca la directiva; con `/boot` reinicia y con `/logoff` cierra sesión.
        "gpupdate"
            if args.iter().any(|a| {
                // Se corta en `:` o `=` por si `/boot:x` o `/boot=x` también valen (no se puede probar).
                let low = a.to_ascii_lowercase();
                let name = low.split([':', '=']).next().unwrap_or_default();
                matches!(name.strip_prefix(['/', '-']), Some("boot" | "logoff"))
            }) =>
        {
            Risk::Confirm(Reason::Power)
        }
        "wusa" => Risk::Confirm(Reason::Install),
        // `winget` instala con UAC, por la ventana de `--sudo` y no por la de `Install` (ADR-66, W-08a).
        "winget" if reads => Risk::Allow,
        "winget" => Risk::Confirm(Reason::Sudo),
        // `sort /o salida` escribe (también pegado: `/osalida`).
        "sort"
            if args
                .iter()
                .any(|a| a.to_ascii_lowercase().starts_with("/o")) =>
        {
            Risk::Confirm(Reason::WriteFile)
        }
        "robocopy" if has(ROBOCOPY_DELETES) => Risk::Confirm(Reason::Delete),
        n if DELETE.contains(&n) => Risk::Confirm(Reason::Delete),
        n if WRITE.contains(&n) => Risk::Confirm(Reason::WriteFile),
        // Lo que no instala ejecuta código del proyecto; solo lo de solo lectura se salva.
        "npm" => match verb {
            Some("list" | "ls" | "view" | "show" | "search") => Risk::Allow,
            Some("install" | "i" | "add") => Risk::Confirm(Reason::Install),
            _ => UNV,
        },
        "cargo" => match verb {
            Some("search" | "tree" | "metadata" | "--version") => Risk::Allow,
            Some("install" | "i" | "add") => Risk::Confirm(Reason::Install),
            _ => UNV,
        },
        // `yarn` y `pnpm` no tienen un verbo de solo lectura que valga (`yarn` a secas instala).
        "yarn" | "pnpm" => match verb {
            None
            | Some("install" | "i" | "add" | "up" | "update" | "upgrade" | "remove" | "rm") => {
                Risk::Confirm(Reason::Install)
            }
            _ => UNV,
        },
        n if INSTALL.contains(&n) => {
            if reads {
                Risk::Allow
            } else {
                Risk::Confirm(Reason::Install)
            }
        }
        n if UNVERIFIED.contains(&n)
            || SETTINGS.contains(&n)
            || ARCHIVERS.contains(&n)
            || n.starts_with("python") =>
        {
            UNV
        }
        _ => Risk::Allow,
    }
}

/// Un operando de un programa cualquiera que es claramente una ruta: con unidad, o con `\`, o con `/`
/// sin `:` (`.ssh/id_rsa`). Con `:` y sin unidad es otra cosa (`https://x`, `git@host:a/b`, `y:F`).
fn is_strict_path(arg: &str) -> bool {
    has_drive(arg)
        || arg.starts_with(['\\', '/'])
        || arg.contains('\\')
        || (arg.contains('/') && !arg.contains(':'))
}

/// Una ruta relativa se resuelve contra el perfil; `\foo`, `C:foo` y las absolutas se dejan tal cual
/// (el texto ya las rechaza o las acepta). W-07b lanzará el hijo con la carpeta de trabajo en el
/// perfil: así lo relativo que se mira aquí es lo que abre el programa.
fn absolute(arg: &str, profile: &str) -> String {
    let rooted = arg.starts_with(['\\', '/']) || arg.as_bytes().get(1) == Some(&b':');
    if rooted {
        arg.to_string()
    } else {
        format!(r"{profile}\{arg}")
    }
}

/// Un operando que empieza por `/`: ¿ruta o interruptor? Es ruta si empieza por `//` (UNC con barras) o
/// si, antes de un `:` o `=`, lleva otra `/` o una `\` (`/Users/x/.ssh/id_rsa`). `/s`, `/mir` y
/// `/g:C:\x` son interruptores, y también una cadena de letras sueltas (`/s/b`, `/b/s`).
// shortcut: `/x/y` (letras sueltas) se toma por una cadena de interruptores; mirarlo como ruta si
// aparece un programa que lo use así.
fn slash_is_path(arg: &str) -> bool {
    if arg.starts_with("//") {
        return true;
    }
    let rest = arg.strip_prefix('/').unwrap_or(arg);
    let head = rest.split_once([':', '=']).map_or(rest, |(h, _)| h);
    head.contains('\\')
        || (head.contains('/')
            && !head
                .split('/')
                .all(|s| s.len() == 1 && s.chars().all(|c| c.is_ascii_alphabetic())))
}

/// El operando es un interruptor (o una opción), no un operando.
fn is_switch(arg: &str) -> bool {
    arg.starts_with('-') || (arg.starts_with('/') && !slash_is_path(arg))
}

/// Un interruptor que recorre carpetas: `/s`, `/r`, `/t`, `/e` (también en cadena, `/s/b`), `-r`,
/// `--recursive`, sin distinguir mayúsculas.
fn is_recursive_switch(arg: &str) -> bool {
    let low = arg.to_ascii_lowercase();
    matches!(low.as_str(), "-r" | "--recursive")
        || (!slash_is_path(arg)
            && low
                .strip_prefix('/')
                .is_some_and(|r| r.split('/').any(|s| matches!(s, "s" | "r" | "t" | "e"))))
}

/// Una ruta de un argumento y cómo se usa. `bare` es un nombre suelto de un programa que no es de
/// archivos (`curl https://x`): si su texto no vale como ruta pide confirmación en vez de ser `Never`.
struct PathArg {
    path: String,
    access: Access,
    bare: bool,
}

/// Casa `pat` (con `*`, `?` y `[…]` como un carácter) con `name`, sin distinguir mayúsculas. Sin
/// retroceso exponencial: la línea la escribe el modelo.
fn glob_match(pat: &str, name: &str) -> bool {
    let pat_lower = pat.to_lowercase();
    // shortcut: `[…]` casa con un carácter cualquiera, sin rangos ni negación: sobre-casa, falla
    // cerrado. Un `[` sin `]` es literal.
    let mut pat: Vec<char> = Vec::new();
    let mut it = pat_lower.chars();
    while let Some(c) = it.next() {
        let rest = it.as_str();
        // `[!]d]` y `[]d]`: el primer `]` tras `[`, `[!` o `[^` es literal.
        let rest = rest.strip_prefix(['!', '^']).unwrap_or(rest);
        let rest = rest.strip_prefix(']').unwrap_or(rest);
        match rest.split_once(']').filter(|_| c == '[') {
            Some((_, tail)) => {
                it = tail.chars();
                pat.push('?');
            }
            None => pat.push(c),
        }
    }
    let name: Vec<char> = name.to_lowercase().chars().collect();
    let (mut p, mut n) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while n < name.len() {
        match pat.get(p) {
            Some('*') => {
                star = Some((p, n));
                p += 1;
            }
            Some(c) if *c == '?' || name.get(n) == Some(c) => {
                p += 1;
                n += 1;
            }
            _ => match star {
                Some((sp, sn)) => {
                    p = sp + 1;
                    n = sn + 1;
                    star = Some((sp, sn + 1));
                }
                None => return false,
            },
        }
    }
    pat.get(p..)
        .is_some_and(|rest| rest.iter().all(|c| *c == '*'))
}

/// `/sb`, `/si`: en `dir` las letras van pegadas, y una `s` recorre las carpetas.
fn has_combined_s(arg: &str) -> bool {
    !slash_is_path(arg)
        && arg.strip_prefix('/').is_some_and(|r| {
            r.to_ascii_lowercase()
                .split('/')
                .any(|seg| seg.contains('s') && seg.chars().all(|c| c.is_ascii_alphabetic()))
        })
}

/// Las letras de los interruptores de `findstr` (`/B /E /L /R /S /I /X /V /N /M /O /P /F /C /G /D /A`).
const FINDSTR_SWITCH_LETTERS: &str = "abcdefgilmnoprsvx";

/// Lo que `findstr` entiende de un interruptor (regla comprobada en Windows real): cada letra cuenta
/// sola y cualquier otro carácter (dígito, `.`, `_`, `/`, `-`) se ignora.
struct FindstrSwitch<'a> {
    /// Hay una `s` en cualquier posición.
    recursive: bool,
    /// `c`, `g`, `f` o `d` justo antes de `:`/`=` (sin contar lo que se ignora), y el resto del token.
    /// Con otra letra delante (`/cz:x`) el valor se descarta: no lee nada.
    value: Option<(char, &'a str)>,
}

/// `arg` (`/…` o `-…`) como interruptor de `findstr`; `None` solo si la cabeza está vacía. `\` es un
/// carácter ajeno más (comprobado en findstr real: `/s\x` recorre y aplica `s` y `x`). Con caracteres
/// ajenos (`/s.z/x`, `/Users/x/a.txt`, `-a\..\.ssh`) se lee como interruptor Y, en `path_args`, también
/// como ruta (`slash_path`).
fn findstr_switch(arg: &str) -> Option<FindstrSwitch<'_>> {
    let rest = arg.strip_prefix(['/', '-'])?;
    let (head, val) = rest
        .split_once([':', '='])
        .map_or((rest, ""), |(h, v)| (h, v));
    if head.is_empty() {
        return None;
    }
    let value = head
        .chars()
        .rev()
        .find(char::is_ascii_alphabetic)
        .map(|c| c.to_ascii_lowercase())
        .filter(|c| matches!(c, 'c' | 'g' | 'f' | 'd') && !val.is_empty())
        .map(|c| (c, val));
    Some(FindstrSwitch {
        recursive: head.contains(['s', 'S']),
        value,
    })
}

/// `findstr` y `where` aceptan `-x` y `-x:valor` como `/x` y `/x:valor`. En `findstr` vale lo que
/// `findstr_switch` toma por interruptor; en `where`, solo letras (o letras sueltas en cadena con
/// valor, `-s/c:x`). Lo que lleva `\`, `/` o `.` antes de eso (`-a\..\.ssh`) sigue siendo una ruta.
fn as_slash(eff: &str, arg: &str) -> String {
    let Some(r) = arg.strip_prefix('-') else {
        return arg.to_string();
    };
    let letters = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphabetic());
    let switch = match eff {
        "findstr" => findstr_switch(arg).is_some(),
        "where" => r.split([':', '=']).next().is_some_and(|h| {
            letters(h) || (h.len() < r.len() && h.split('/').all(|s| s.len() == 1 && letters(s)))
        }),
        _ => false,
    };
    if switch {
        format!("/{r}")
    } else {
        arg.to_string()
    }
}

/// `/f:` y `/g:` en `findstr` (también `/if:`, `/ig:`…): el patrón sale de un archivo.
fn findstr_reads_pattern_file(args: &[&str]) -> bool {
    args.iter().any(|a| {
        matches!(
            findstr_switch(a).and_then(|s| s.value),
            Some(('f' | 'g', _))
        )
    })
}

/// Las rutas que lleva una línea y cómo se usan (ver el módulo). `eff` es el programa que se ejecuta.
fn path_args(eff: &str, args: &[&str], profile: &str, writes: bool) -> Vec<PathArg> {
    let mut out: Vec<PathArg> = Vec::new();
    let raw = args;
    let args: Vec<String> = args.iter().map(|a| as_slash(eff, a)).collect();
    // `echo` imprime: ninguno de sus argumentos es un archivo.
    if eff == "echo" {
        return out;
    }
    let path_prog = matches!(eff, "type" | "dir" | "findstr" | "where");
    fn fsw<'a>(eff: &str, a: &'a str) -> Option<FindstrSwitch<'a>> {
        findstr_switch(a).filter(|_| eff == "findstr")
    }
    let recurses = |a: &str| match fsw(eff, a) {
        Some(sw) => sw.recursive,
        None => is_recursive_switch(a) || (eff == "dir" && has_combined_s(a)),
    };
    let search_all = RECURSIVE.contains(&eff) || args.iter().any(|a| recurses(a));
    // Con recorrido, tanto los operandos como los valores de `--x=v` se miran como búsqueda.
    let walks = search_all && eff != "where";
    let walk_access = if walks { Access::Search } else { Access::Read };
    // Fuera de un repositorio, `git diff a b` recorre árboles enteros como `diff -r` (SEC A1).
    let git_access = |base: Access| if eff == "git" { Access::Search } else { base };
    // `findstr /c:texto` y `/g:archivo` dan el patrón: entonces todos los operandos son archivos.
    let mut pattern_next = match eff {
        "where" => true,
        "findstr" => !args.iter().any(|a| {
            matches!(
                fsw(eff, a).and_then(|s| s.value),
                Some(('c' | 'f' | 'g', _))
            )
        }),
        _ => false,
    };
    let mut add = |path: String, access: Access, bare: bool| {
        out.push(PathArg {
            path: path.clone(),
            access,
            bare,
        });
        if writes && access != Access::Write {
            out.push(PathArg {
                path,
                access: Access::Write,
                bare,
            });
        }
    };
    // Git para Windows toma `/` y `/Users` como carpetas de la raíz de la unidad (la del perfil).
    let resolve = |arg: &str| match profile.get(..2) {
        Some(drive) if eff == "git" && arg.starts_with('/') && !arg.starts_with("//") => {
            format!("{drive}{arg}")
        }
        _ => absolute(arg, profile),
    };
    // Un operando relativo de `findstr` se mira contra el perfil y contra cada carpeta de `/d:`.
    let mut bases = vec![profile.to_string()];
    if eff == "findstr" {
        bases.extend(args.iter().filter_map(|a| match fsw(eff, a)?.value? {
            ('d', v) => Some(absolute(v, profile)),
            _ => None,
        }));
    }
    let (mut root_next, mut files, mut git_pickaxe_next) = (false, 0, false);
    // `tar`: `-C dir` fija la carpeta de los operandos que siguen; cada `-C` relativo cuenta desde el anterior.
    // shortcut: solo `-C`, `-Cdir`, `--directory dir` y `--directory=dir` sueltos, no `-xCf dir`; mejorar si hace falta.
    let (mut tar_dir_next, mut tar_dir) = (false, profile.to_string());
    for (a, raw) in args.iter().zip(raw) {
        if eff == "tar" {
            let long = a.to_ascii_lowercase();
            let dir = if tar_dir_next {
                Some(a.as_str())
            } else {
                long.strip_prefix("--directory=")
                    .map(|_| &a[12..])
                    .or_else(|| a.strip_prefix("-C").filter(|d| !d.is_empty()))
            };
            tar_dir_next = (a == "-C" || long == "--directory") && !tar_dir_next;
            if let Some(d) = dir {
                tar_dir = absolute(d, &tar_dir);
                bases = vec![profile.to_string(), tar_dir.clone()];
            }
        }
        if git_pickaxe_next {
            git_pickaxe_next = false;
            add(resolve(a), git_access(Access::Read), !is_strict_path(a));
            continue;
        }
        // `cmd` no trata `-` como interruptor: en estas órdenes `-a\..\.ssh` es una ruta normal. En
        // `git` solo `-` lo es.
        let findstr_dash_switch = fsw(eff, a).is_some();
        if (findstr_dash_switch || (is_switch(a) && !(path_prog && a.starts_with('-'))))
            && !(eff == "git" && a.starts_with('/'))
        {
            root_next |= eff == "where" && a.eq_ignore_ascii_case("/r");
            let git_pickaxe_glued = eff == "git" && a.starts_with("-S") && a.len() > 2;
            if eff == "git" {
                if let Some(p) = a.strip_prefix("-S").filter(|s| !s.is_empty()) {
                    add(resolve(p), git_access(Access::Read), !is_strict_path(p));
                } else if *a == "-S" {
                    git_pickaxe_next = true;
                }
            }
            if let Some(sw) = fsw(eff, a) {
                match sw.value {
                    // `/c:` es texto; con dígito (`/1c:`, `/c1:`) el valor también se mira como ruta.
                    Some(('c', _))
                        if !a
                            .split([':', '='])
                            .next()
                            .is_some_and(|h| h.contains(|c: char| c.is_ascii_digit())) => {}
                    Some(('d', v)) => add(absolute(v, profile), Access::Search, !is_strict_path(v)),
                    Some((_, v)) => add(resolve(v), git_access(walk_access), !is_strict_path(v)),
                    None => {}
                }
            } else if !git_pickaxe_glued
                && let Some((_, v)) = a.split_once([':', '=']).filter(|(_, v)| !v.is_empty())
            {
                add(resolve(v), git_access(walk_access), !is_strict_path(v));
            }
            // Win32 normaliza `..` sin mirar el disco: un `-x\..\.ssh` que no es de esas órdenes
            // también puede ser una ruta, así que se mira ENTERO además de como interruptor.
            let head = a.split_once([':', '=']).map_or(a.as_str(), |(h, _)| h);
            // En `findstr`, un `/…` que `slash_is_path` toma por ruta (`/Users/x/.ssh`) también es una lista
            // de interruptores (`/i-/d:.ssh`): se mira de las dos maneras. Un operando que EMPIEZA por dos
            // separadores (`//srv`, `\\srv`, `/\srv`) es una UNC, con o sin recurso: abrirla manda el hash
            // NTLM al host. Se juzga el argumento original (`-/d:.ssh` pasa a `//d:.ssh`, pero no es UNC).
            // shortcut: una ruta con solo letras de interruptor (`/Programs/Files`) no se mira como ruta;
            // `findstr` la lee como interruptores, así que no abre nada.
            let unc = raw.starts_with(['/', '\\']) && raw[1..].starts_with(['/', '\\']);
            let slash_path = findstr_dash_switch
                && a.starts_with('/')
                && slash_is_path(a)
                && (unc
                    || head.chars().any(|c| {
                        c.is_ascii_alphabetic()
                            && !FINDSTR_SWITCH_LETTERS.contains(c.to_ascii_lowercase())
                    }));
            if slash_path
                || (head
                    .strip_prefix('-')
                    .is_some_and(|r| r.contains(['\\', '/']))
                    && !findstr_dash_switch)
            {
                // `-a\..\.ssh` lo convirtió `as_slash` en `/a\..`: como ruta vale el texto original.
                let src: &str = if raw.starts_with('-') { raw } else { a };
                add(
                    absolute(src, profile),
                    git_access(walk_access),
                    !is_strict_path(src),
                );
            }
            continue;
        }
        if pattern_next && !root_next {
            pattern_next = false;
            if eff == "where"
                && let Some((folder, _)) = where_dir_pattern(a)
            {
                add(
                    absolute(folder, profile),
                    Access::Search,
                    !is_strict_path(folder),
                );
            }
            continue;
        }
        // Solo cuenta como carpeta de partida lo que tiene forma de ruta (`rg token` no la lleva).
        if is_strict_path(a) {
            files += 1;
        }
        let access = if root_next {
            Access::Search
        } else {
            git_access(walk_access)
        };
        root_next = false;
        for base in &bases {
            let full = if eff == "git" {
                resolve(a)
            } else {
                absolute(a, base)
            };
            // `findstr /s x C:\a\b.txt` busca `b.txt` desde `C:\a` y sus subcarpetas.
            let parent = full
                .rsplit_once(['\\', '/'])
                .and_then(|(d, _)| full.get(..=d.len()))
                .filter(|_| walks && eff == "findstr");
            if let Some(parent) = parent {
                add(parent.to_string(), Access::Search, false);
            }
            add(full, access, !path_prog && !is_strict_path(a));
        }
    }
    // `dir /s`, `findstr /s texto` y `rg texto` sin carpeta parten de la carpeta actual.
    if walks && files == 0 && (matches!(eff, "dir" | "findstr") || RECURSIVE.contains(&eff)) {
        add(profile.to_string(), Access::Search, false);
    }
    out
}

/// La línea nombra algo que Dayana nunca deja tocar, aunque no se pueda analizar: `secrets.bin`,
/// `\gcloud` o una redirección a su configuración. Se quitan `^` y `"` antes de comparar: `cmd` los
/// descarta al ejecutar (`secr^ets.bin`).
fn names_something_never(line: &str, paths: &Paths) -> bool {
    let l = line
        .to_lowercase()
        .replace(['^', '"'], "")
        .replace('/', "\\");
    let config = backslashed(&paths.config_dir).to_lowercase();
    l.contains("secrets.bin")
        || l.contains(r"\gcloud")
        || (l.contains('>')
            && (l.contains(r"\dayana\") || (!config.is_empty() && l.contains(&config))))
}

/// Un carácter que impide analizar la línea: metacaracteres de `cmd`, `,` y `;` (separan argumentos
/// en `cmd`), controles y cualquier espacio que no sea ` ` ni tab (`\u{a0}`, `\u{2003}`…).
fn is_unparseable(c: char) -> bool {
    UNPARSEABLE.contains(&c)
        || matches!(c, ',' | ';')
        || (c.is_control() && c != '\t')
        || (c.is_whitespace() && c != ' ' && c != '\t')
}

/// Un comodín en cualquier componente.
const WILD: [char; 2] = ['*', '?'];
/// En pathspecs de git, `[` y `]` también hacen de comodín de carácter.
const GIT_WILD: [char; 4] = ['*', '?', '[', ']'];

fn path_has_wild(s: &str, eff: &str) -> bool {
    let wild: &[char] = if eff == "git" { &GIT_WILD } else { &WILD };
    s.chars().any(|c| wild.contains(&c))
}

/// En `where`, `carpeta:patrón` busca en esa carpeta (`where $PATH:x`, `where C:\x\y:*`).
fn where_dir_pattern(arg: &str) -> Option<(&str, &str)> {
    let skip =
        if arg.len() >= 2 && arg.as_bytes()[0].is_ascii_alphabetic() && arg.as_bytes()[1] == b':' {
            2
        } else {
            0
        };
    let tail = arg.get(skip..)?;
    let rel = tail.find(':')?;
    let pat = tail.get(rel + 1..)?;
    if pat.is_empty() {
        return None;
    }
    let folder = arg.get(..skip + rel)?;
    Some((folder, pat))
}

fn where_env_search_unv(args: &[&str]) -> bool {
    args.iter()
        .any(|a| where_dir_pattern(a).is_some_and(|(folder, _)| folder.starts_with('$')))
}

/// El patrón completo (`dir` + `last`) podría casar una raíz de «nunca»: tiene al menos tantos
/// componentes como la raíz y los primeros casan uno a uno. Un patrón más corto es un antepasado y
/// solo pide confirmación. Se prueba el patrón tal cual y con el prefijo literal (el que va antes del
/// primer comodín) ya resuelto, por si es una unión o un nombre 8.3. Un componente con `~` puede ser un
/// nombre 8.3 de cualquier cosa: cuenta como `*`. En `last`, `cmd` quita `.` y espacios finales y
/// descarta el flujo (`:x`).
fn middle_hits_never(
    dir: &str,
    last: &str,
    access: Access,
    git: bool,
    ctx: &CommandCtx<'_>,
) -> bool {
    let eff = if git { "git" } else { "" };
    let last = last
        .split_once(':')
        .map_or(last, |(l, _)| l)
        .trim_end_matches(['.', ' ']);
    let full = format!(r"{dir}\{last}");
    let raw = components(&full);
    let Some(first_wild) = raw.iter().position(|c| path_has_wild(c, eff)) else {
        return false;
    };
    let tilde: Vec<&str> = raw
        .iter()
        .map(|c| if c.contains('~') { "*" } else { *c })
        .collect();
    let mut candidates = vec![norm(&tilde.join(r"\"))];
    if let Some(resolved) = resolved_prefix(&raw[..first_wild], ctx) {
        // La forma resuelta del prefijo y el resto del patrón (con `~` ya como `*`).
        candidates.push(norm(&format!(
            r"{resolved}\{}",
            tilde[first_wild..].join(r"\")
        )));
    }
    never_roots_windows(ctx.paths, ctx.kf, access == Access::Write)
        .iter()
        .map(|r| norm(r))
        .any(|root| {
            !root.is_empty()
                && candidates.iter().any(|pat| {
                    // El mismo texto casa siempre: un `[` literal del perfil (`a[1]`) no es una clase.
                    pat.len() >= root.len()
                        && pat
                            .iter()
                            .zip(&root)
                            .all(|(p, r)| p.eq_ignore_ascii_case(r) || glob_match(p, r))
                })
        })
}

/// La forma resuelta del prefijo literal de un patrón. `None` si no hay prefijo, si su texto ya se
/// rechaza (una UNC no se resuelve nunca: fuga de NTLM) o si no se puede resolver; el fallo del
/// resolutor se registra, y el patrón sigue pidiendo `Confirm` como mínimo por tener un comodín.
fn resolved_prefix(prefix: &[&str], ctx: &CommandCtx<'_>) -> Option<String> {
    let text = match prefix {
        [] => return None,
        // `C:` solo es la carpeta actual de esa unidad: se resuelve la raíz.
        [drive] => format!(r"{drive}\"),
        _ => prefix.join(r"\"),
    };
    if text_check(&text).is_some() {
        return None;
    }
    match ctx.resolver.resolve(&text) {
        Ok(r) => Some(r.final_path),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => {
            tracing::warn!(path = ?text, error = %e, "no se pudo resolver el prefijo del comodín");
            None
        }
    }
}

/// Protección de un operando con comodín (`dir` es su carpeta, `last` el último componente). Siempre
/// `Confirm` como mínimo: adivinar qué puede casar un comodín (nombres 8.3, tablas) no tiene fin. Solo
/// `lists` (`dir` sin recorrer: lista nombres, no lee) lo deja libre. Lo de «nunca» que pueda casar es
/// `Never`: un componente del medio que casa con `secrets.bin` o `gcloud`, o una raíz protegida que
/// cuelga de la misma carpeta (por texto o ya resuelta) y que casa con `last`; con un comodín en el
/// medio, también el patrón entero frente a las raíces de «nunca». Con `lists` (sin comodín en el medio),
/// `Never` baja a `Confirm`.
fn wildcard_protection(
    dir: &str,
    last: &str,
    access: Access,
    lists: bool,
    git: bool,
    ctx: &CommandCtx<'_>,
) -> Protection {
    let eff = if git { "git" } else { "" };
    let middle = path_has_wild(dir, eff);
    let mut prot = if lists && !middle {
        Protection::Free
    } else {
        Protection::Confirm
    };
    if middle {
        // shortcut: `dir C:\Users\x\AppData\*\*` da `Deny` porque el `*` casa con las raíces de «nunca»;
        // es un fallo cerrado, se afina (por ejemplo, rebajar a `Confirm` en `dir`) si molesta.
        let hits_never = dir
            .split(['\\', '/'])
            .filter(|c| path_has_wild(c, eff))
            .any(|c| glob_match(c, "secrets.bin") || glob_match(c, "gcloud"));
        if hits_never || middle_hits_never(dir, last, access, git, ctx) {
            prot = Protection::Never;
        }
    } else if path_has_wild(last, eff) {
        // Una UNC no se resuelve nunca (fuga de NTLM): `text_check` la deja fuera.
        let there = if text_check(dir).is_none() {
            match ctx.resolver.resolve(dir) {
                Ok(r) => Some(norm(&r.final_path)),
                Err(e) if e.kind() == io::ErrorKind::NotFound => None,
                Err(e) => {
                    tracing::warn!(path = ?dir, error = %e, "no se pudo resolver la carpeta del comodín");
                    prot = worst(prot, Protection::Confirm);
                    None
                }
            }
        } else {
            None
        };
        let here = norm(dir);
        for root in protected_roots_windows(ctx.paths, ctx.kf) {
            let Some((parent, name)) = root.rsplit_once('\\') else {
                continue;
            };
            let parent = norm(parent);
            if (parent == here || there.as_ref() == Some(&parent)) && glob_match(last, name) {
                prot = worst(
                    prot,
                    protection_via(&root, access, ctx.kf, ctx.paths, ctx.resolver),
                );
            }
        }
    }
    // El caso intermedio no se rebaja: `dir` lista, pero el comodín del medio puede ser cualquier cosa.
    if lists && !middle && prot == Protection::Never {
        Protection::Confirm
    } else {
        prot
    }
}

/// Riesgo de una línea de órdenes de Windows. `plan` es cómo se ejecuta (el resultado de `run_plan`):
/// así se clasifica la misma imagen que se lanza.
pub fn classify_line(line: &str, plan: &RunPlan, ctx: &CommandCtx<'_>) -> Risk {
    // Lo de «nunca» va por delante de todo, también en una línea que sí se puede analizar.
    if names_something_never(line, ctx.paths) {
        return DENY;
    }
    if line.len() > MAX_COMMAND || line.chars().any(is_unparseable) {
        return UNV;
    }
    // Solo se parte por ` ` y tab: es lo que parte `cmd`.
    let mut words = line.split([' ', '\t']).filter(|w| !w.is_empty());
    let Some(argv0) = words.next() else {
        return UNV;
    };
    let args: Vec<&str> = words.collect();
    let name = program_name(argv0);
    let internal = match plan {
        RunPlan::Internal(n) if argv0.eq_ignore_ascii_case(n) => true,
        // Un plan interno que no es el programa de la línea: no se fía.
        RunPlan::Internal(_) => return UNV,
        _ => false,
    };
    // `dir=x` es `dir x` para `cmd`.
    let head = name.split_once('=').map_or(name.as_str(), |(h, _)| h);
    let eq_separates = internal || INTERNAL.contains(&head) || EQ_SEPARATES.contains(&head);
    // Un `=` separa argumentos en `cmd`; un carácter no ASCII en un programa externo puede convertirse
    // en otro (WorstFit, `＆` → `&`).
    if (eq_separates && line.contains('=')) || (!internal && !line.is_ascii()) {
        return UNV;
    }
    let mut eff = name.clone();
    let mut risk = by_name(&name, &args);
    // `cmd` corta un operando de una orden interna en `/`: `…\id_rsa/../..` no es lo que abre Win32.
    if internal
        && args
            .iter()
            .any(|a| !is_switch(a) && a.chars().skip(1).any(|c| c == '/'))
    {
        risk = risk.worst(UNV);
    }
    if !internal {
        // Un programa dado por ruta, o que no sea `.exe`, nunca es seguro por omisión (A6.1).
        let exe = matches!(extension(argv0).as_deref(), None | Some("exe"));
        if argv0.contains(['\\', '/']) || !exe {
            risk = risk.worst(UNV);
        }
    }
    match plan {
        RunPlan::External { abs } => {
            let img_name = program_name(abs);
            risk = risk.worst(by_name(&img_name, &args));
            // Una imagen sin unidad, que no es `.exe` o que no es el programa de la línea no se fía.
            if !has_drive(abs) || extension(abs).as_deref() != Some("exe") || img_name != name {
                risk = risk.worst(UNV);
            }
            eff = img_name;
        }
        RunPlan::NotFound => risk = risk.worst(UNV),
        RunPlan::Internal(_) => {}
    }
    // Todo programa salvo los de lectura puede escribir en lo que recibe (`curl -o`).
    let writes = !matches!(eff.as_str(), "type" | "dir" | "findstr" | "where" | "git");
    if eff == "where" && where_env_search_unv(&args) {
        risk = risk.worst(UNV);
    }
    let git_paths = eff == "git";
    let mut protected = false;
    for arg in path_args(&eff, &args, ctx.kf.profile(), writes) {
        let (dir, last) = arg
            .path
            .rsplit_once(['\\', '/'])
            .map_or(("", arg.path.as_str()), |(d, l)| (d, l));
        let wild_last = path_has_wild(last, &eff);
        // El resolutor no puede abrir `*.txt`: se mira la carpeta que lo contiene.
        let target = if wild_last {
            arg.path.get(..=dir.len())
        } else {
            Some(arg.path.as_str())
        };
        let Some(target) = target else {
            // La carpeta del comodín no se puede aislar: se pregunta.
            protected = true;
            continue;
        };
        let mut prot = protection_via(target, arg.access, ctx.kf, ctx.paths, ctx.resolver);
        if arg.bare && prot == Protection::Never && text_check(target) == Some(Protection::Never) {
            prot = Protection::Confirm;
        }
        // Un comodín no se resuelve: se pregunta, salvo un `dir` que solo lista nombres.
        if path_has_wild(&arg.path, &eff) {
            let lists = eff == "dir" && arg.access == Access::Read;
            prot = worst(
                prot,
                wildcard_protection(dir, last, arg.access, lists, git_paths, ctx),
            );
        }
        match prot {
            Protection::Never => return DENY,
            Protection::Confirm => protected = true,
            Protection::Free => {}
        }
    }
    // Ya pide aprobación por otra razón más grave: la ruta no cambia el motivo.
    if protected && risk == Risk::Allow {
        risk = Risk::Confirm(Reason::ProtectedPath);
    }
    // #141: `git diff --no-index` devuelve UNV, pero una ruta sensible sigue siendo ProtectedPath.
    if protected && eff == "git" {
        risk = risk.worst(Risk::Confirm(Reason::ProtectedPath));
    }
    if eff.eq_ignore_ascii_case("findstr") && findstr_reads_pattern_file(&args) {
        risk = risk.worst(UNV);
    }
    risk
}

/// Cómo se ejecuta `argv0`: una orden interna, un `.exe` del PATH del sistema (`system_path_dirs`, en
/// orden; gana el primero) o nada. `exists` dice si existe una ruta absoluta (se compara sin
/// mayúsculas); en las pruebas, un doble. Los directorios del PATH sin unidad (vacíos, relativos, UNC)
/// se saltan, y un `argv0` con `:`, `*`, `?` o un nombre reservado no se busca.
pub fn run_plan(argv0: &str, system_path_dirs: &[&str], exists: &dyn Fn(&str) -> bool) -> RunPlan {
    let lower = argv0.to_lowercase();
    if let Some(name) = INTERNAL.iter().find(|n| **n == lower) {
        return RunPlan::Internal(name);
    }
    // Un programa por ruta es de W-07b; un nombre sin `.exe` se busca con él y otra extensión no existe.
    if argv0.is_empty() || argv0.contains(['\\', '/', ':', '*', '?']) || is_reserved_name(argv0) {
        return RunPlan::NotFound;
    }
    let file = match extension(argv0).as_deref() {
        None => format!("{argv0}.exe"),
        Some("exe") => argv0.to_string(),
        Some(_) => return RunPlan::NotFound,
    };
    for dir in system_path_dirs.iter().filter(|d| has_drive(d)) {
        let abs = if dir.ends_with('\\') {
            format!("{dir}{file}")
        } else {
            format!(r"{dir}\{file}")
        };
        if exists(&abs) {
            return RunPlan::External { abs };
        }
    }
    RunPlan::NotFound
}

#[cfg(test)]
mod tests {
    use super::super::fakes::{FakeResolver, kf, paths};
    use super::*;

    const UNV: Risk = Risk::Confirm(Reason::UnverifiedCommand);
    const PROT: Risk = Risk::Confirm(Reason::ProtectedPath);

    /// La imagen que daría buscar el programa en System32: las órdenes internas no tienen; una ruta
    /// es ya su propia imagen; una extensión que no es `.exe` se conserva.
    fn default_image(line: &str) -> Option<String> {
        let first = line.split_whitespace().next()?;
        if INTERNAL.contains(&first.to_lowercase().as_str()) {
            return None;
        }
        if first.contains(['\\', '/']) {
            return Some(first.to_string());
        }
        match first.rsplit_once('.') {
            Some((stem, ext)) if ext.eq_ignore_ascii_case("exe") => {
                Some(format!(r"C:\Windows\System32\{stem}.exe"))
            }
            Some(_) => Some(format!(r"C:\Windows\System32\{first}")),
            None => Some(format!(r"C:\Windows\System32\{first}.exe")),
        }
    }

    /// El plan de ejecución de la línea: una orden interna lo es; el resto, la imagen dada o `NotFound`.
    fn plan_of(line: &str, image: Option<&str>) -> RunPlan {
        let first = line
            .split([' ', '\t'])
            .find(|w| !w.is_empty())
            .unwrap_or_default()
            .to_lowercase();
        if let Some(n) = INTERNAL.iter().find(|n| **n == first) {
            return RunPlan::Internal(n);
        }
        match image {
            Some(abs) => RunPlan::External {
                abs: abs.to_string(),
            },
            None => RunPlan::NotFound,
        }
    }

    fn risk_plan(line: &str, plan: &RunPlan, resolver: &FakeResolver) -> Risk {
        let (kf, paths) = (kf(), paths());
        let ctx = CommandCtx {
            kf: &kf,
            paths: &paths,
            resolver,
        };
        classify_line(line, plan, &ctx)
    }

    fn risk_with(line: &str, image: Option<&str>, resolver: &FakeResolver) -> Risk {
        risk_plan(line, &plan_of(line, image), resolver)
    }

    /// `line` se niega (`Deny`) y con un motivo que se puede mostrar.
    fn denied(line: &str) {
        match risk(line) {
            Risk::Deny(why) => assert!(!why.is_empty(), "{line:?}: motivo vacío"),
            other => panic!("{line:?}: se esperaba Deny y salió {other:?}"),
        }
    }

    fn risk_img(line: &str, image: Option<&str>) -> Risk {
        risk_with(line, image, &FakeResolver::identity())
    }

    fn risk(line: &str) -> Risk {
        risk_img(line, default_image(line).as_deref())
    }

    fn all(lines: &[&str], want: Risk) {
        for l in lines {
            assert_eq!(risk(l), want, "{l:?}");
        }
    }

    // ---- program_name ----

    #[test]
    fn el_nombre_del_programa_va_en_minusculas_sin_extension_y_sin_carpeta() {
        assert_eq!(program_name("CMD"), "cmd");
        assert_eq!(program_name("cmd.exe"), "cmd");
        assert_eq!(program_name(r"C:\Windows\System32\PWSH.EXE"), "pwsh");
        assert_eq!(program_name("C:/Tools/Git.Exe"), "git");
        assert_eq!(program_name("x.bat"), "x");
        assert_eq!(program_name(r".\sub\Tool.cmd"), "tool");
        assert_eq!(program_name("winget"), "winget");
    }

    // ---- Lo que no es crítico ----

    #[test]
    fn lo_de_solo_lectura_no_es_critico() {
        all(
            &[
                "dir",
                "DIR",
                "  dir  ",
                "dir\tC:\\Users\\x\\Documents",
                r"dir C:\Users\x\Documents",
                "dir /a:h",
                "git status",
                "Git Status",
                "git.exe log",
                "winget list",
                "winget show x",
                "winget search x",
                "choco list",
                "pip list",
                "pip show x",
                "cargo search x",
                "scoop search x",
                "scoop list",
                "where git",
                "echo hola",
                r"type C:\Users\x\Documents\a.txt",
                r"findstr foo C:\Users\x\Documents\a.txt",
                r"where /r C:\Users\x\Documents foo",
                r"dir /s C:\Users\x\Documents",
            ],
            Risk::Allow,
        );
    }

    // ---- No analizable ----

    #[test]
    fn los_metacaracteres_de_cmd_y_los_saltos_de_linea_no_se_analizan() {
        all(
            &[
                "echo a & del x",
                "echo a && echo b",
                "dir || x",
                "dir | findstr x",
                r"type C:\Users\x\Documents\a.txt | more",
                "dir > out.txt",
                "dir < in.txt",
                "echo ^&",
                "echo %PATH%",
                "echo !x!",
                "dir (x)",
                "echo \"x\"",
                "git commit -m \"x\"",
                "git status & calc",
                "dir\nwhoami",
                "dir\r\nwhoami",
            ],
            UNV,
        );
    }

    #[test]
    fn una_linea_vacia_con_control_o_demasiado_larga_no_se_analiza() {
        all(&["", "   ", "\t", "dir\0", "dir\x07", "echo a\x1b[0m"], UNV);
        let ok = format!("echo {}", "a".repeat(MAX_COMMAND - 5));
        assert_eq!(ok.len(), MAX_COMMAND);
        assert_eq!(risk(&ok), Risk::Allow);
        assert_eq!(risk(&format!("{ok}a")), UNV);
    }

    #[test]
    fn los_interpretes_envoltorios_y_lolbins_no_se_analizan() {
        for p in [
            "cmd",
            "powershell",
            "powershell_ise",
            "pwsh",
            "wscript",
            "cscript",
            "mshta",
            "rundll32",
            "regsvr32",
            "regasm",
            "installutil",
            "msbuild",
            "python",
            "python3",
            "py",
            "perl",
            "ruby",
            "php",
            "java",
            "dotnet",
            "node",
            "deno",
            "bun",
            "go",
            "make",
            "sh",
            "bash",
            "wsl",
            "forfiles",
            "pcalua",
            "cmstp",
            "mofcomp",
            "odbcconf",
            "infdefaultinstall",
            "syncappvpublishingserver",
            "hh",
        ] {
            assert_eq!(risk(p), UNV, "{p}");
            assert_eq!(risk(&format!("{p} x")), UNV, "{p} x");
            assert_eq!(
                risk(&format!("{} x", p.to_uppercase())),
                UNV,
                "{p} en mayúsculas"
            );
            assert_eq!(risk(&format!("{p}.exe x")), UNV, "{p}.exe x");
        }
    }

    #[test]
    fn los_ejemplos_del_plan_de_envoltorios() {
        all(
            &[
                "cmd /c dir",
                "CMD",
                "cmd.exe /k whoami",
                "powershell -enc AAAA",
                "powershell -Command Get-Date",
                "powershell iex x",
                "pwsh -c x",
                "py -c x",
                "cmstp /s x.inf",
            ],
            UNV,
        );
    }

    #[test]
    fn git_con_configuracion_o_un_alias_no_se_analiza() {
        all(&["git --exec-path=C:\\x status", "git lg"], UNV);
    }

    // ---- Categorías con su riesgo ----

    #[test]
    fn la_red_pide_aprobacion() {
        all(
            &[
                "curl https://x",
                "wget https://x",
                "certutil -urlcache -f http://x/a.exe a.exe",
                "bitsadmin /transfer j http://x/a C:\\a",
                "ssh host",
                "scp a host:b",
                "ftp host",
            ],
            UNV,
        );
    }

    #[test]
    fn los_ajustes_y_la_persistencia_piden_aprobacion() {
        all(
            &[
                r"schtasks /create /tn x /tr y",
                r"reg add HKCU\Software\Microsoft\Windows\CurrentVersion\Run /v x /d y",
                "icacls x /grant y:F",
                "setx A b",
                "mklink a b",
                "attrib +h x",
                "net user x",
                "sc stop x",
                "netsh advfirewall reset",
                "wmic process list",
                "wevtutil cl System",
                "vssadmin delete shadows",
                "cipher /w:C:",
                "bcdedit /set x y",
                "takeown /f x",
                "fsutil x",
                "diskpart",
                "dism /online",
                "pnputil /x",
                "mountvol x",
                "cmdkey /list",
                "esentutl /x",
                "Set-ExecutionPolicy Bypass",
                "psexec \\\\srv x",
            ],
            UNV,
        );
    }

    #[test]
    fn los_lanzadores_piden_aprobacion() {
        all(
            &["start x", "explorer x", "at 10:00 x", "wt", "wt new-tab"],
            UNV,
        );
    }

    #[test]
    fn escalar_privilegios_es_sudo() {
        let sudo = Risk::Confirm(Reason::Sudo);
        all(
            &[
                "runas /user:Administrator x",
                "RUNAS x",
                "psexec -s cmd",
                "PSEXEC.EXE -s -i x",
                r"psexec \\srv -s x",
            ],
            sudo,
        );
    }

    #[test]
    fn instalar_pide_aprobacion_salvo_list_show_y_search() {
        let install = Risk::Confirm(Reason::Install);
        all(
            &[
                "choco install x",
                "scoop install x",
                "pip install x",
                "npm install x",
                "cargo install x",
                "msiexec /i x.msi",
            ],
            install,
        );
    }

    /// W-08a (ADR-66): `winget` instala por UAC, con la ventana `--sudo`, y no por el flujo de `Install`.
    #[test]
    fn winget_instalar_actualizar_y_desinstalar_piden_sudo() {
        all(
            &[
                "winget install x",
                "winget upgrade --all",
                "winget uninstall x",
                "WINGET.EXE INSTALL x",
                "winget Upgrade x",
                r"C:\Apps\winget.exe install x",
            ],
            Risk::Confirm(Reason::Sudo),
        );
    }

    /// La pareja de la anterior: lo de solo lectura de `winget` sigue sin preguntar, y los demás
    /// gestores siguen en `Install` (el cambio es solo de `winget`).
    #[test]
    fn winget_de_solo_lectura_sigue_libre_y_los_otros_gestores_siguen_en_install() {
        all(
            &[
                "winget list",
                "winget search x",
                "winget show x",
                "WINGET.EXE LIST",
            ],
            Risk::Allow,
        );
        all(
            &[
                "choco install x",
                "scoop install x",
                "pip install x",
                "msiexec /i x.msi",
            ],
            Risk::Confirm(Reason::Install),
        );
    }

    #[test]
    fn npm_y_cargo_que_no_instalan_ejecutan_codigo_y_no_se_analizan() {
        all(&["npm test", "npm run x", "cargo build", "cargo run"], UNV);
    }

    #[test]
    fn escribir_archivos_pide_aprobacion() {
        let write = Risk::Confirm(Reason::WriteFile);
        all(
            &[
                "copy a b",
                "xcopy a b",
                "robocopy a b",
                "move a b",
                "ren a b",
                "replace a b",
                "expand a b",
                "extrac32 a",
                "makecab a",
            ],
            write,
        );
    }

    #[test]
    fn borrar_pide_aprobacion() {
        let delete = Risk::Confirm(Reason::Delete);
        all(
            &[
                "del x",
                "erase x",
                "rd x",
                "rd /s x",
                "RD /S /Q x",
                "rmdir /s /q x",
                "format d:",
                "Remove-Item x",
                "robocopy a b /mir",
                "robocopy a b /MIR",
                "robocopy a b /purge",
            ],
            delete,
        );
    }

    #[test]
    fn apagar_y_cerrar_sesion_es_energia() {
        let power = Risk::Confirm(Reason::Power);
        all(
            &["shutdown /s /t 0", "shutdown", "SHUTDOWN.EXE /r", "logoff"],
            power,
        );
    }

    #[test]
    fn gpupdate_que_reinicia_o_cierra_sesion_y_tsdiscon_son_energia() {
        let power = Risk::Confirm(Reason::Power);
        all(
            &[
                "gpupdate /boot",
                "gpupdate /logoff",
                "GPUPDATE /BOOT",
                "gpupdate -boot",
                "gpupdate /force /boot",
                "gpupdate /boot /force /wait:0",
                "gpupdate /logoff /target:user",
                "gpupdate /boot:x",
                "gpupdate /logoff=1",
                "gpupdate.exe /Boot",
                r"C:\Windows\System32\gpupdate.exe /logoff",
                "tsdiscon",
                "TSDISCON.EXE",
                "tsdiscon 2",
                r"C:\Windows\System32\tsdiscon.exe",
            ],
            power,
        );
    }

    #[test]
    fn gpupdate_sin_reinicio_ni_gpresult_no_son_criticos() {
        all(
            &[
                "gpupdate",
                "gpupdate /force",
                "gpupdate /target:computer",
                "gpupdate /target:user",
                "gpupdate /sync",
                "gpupdate /wait:0",
                "gpresult /r",
            ],
            Risk::Allow,
        );
    }

    // ---- A6: nombre, ruta, extensión e imagen ----

    #[test]
    fn un_programa_dado_por_ruta_nunca_es_seguro() {
        all(
            &[
                r"C:\Windows\System32\certutil.exe -urlcache x",
                r"C:\Windows\System32\PWSH.EXE -c x",
                r".\git.exe status",
                r"..\x.exe",
                r"C:\Tools\mytool.exe",
                "C:/Tools/x.exe",
                r"sub\x.exe",
            ],
            UNV,
        );
    }

    #[test]
    fn si_el_programa_va_por_ruta_y_su_nombre_es_peor_gana_el_nombre() {
        let power = Risk::Confirm(Reason::Power);
        assert_eq!(risk(r"C:\Windows\System32\shutdown.exe /s"), power);
        assert_eq!(risk("C:/Windows/System32/SHUTDOWN.EXE /s"), power);
    }

    #[test]
    fn certutil_en_mayusculas_y_con_extension_es_red() {
        assert_eq!(risk("CERTUTIL.EXE -urlcache -f http://x a"), UNV);
        assert_eq!(risk("Certutil -urlcache -f http://x a"), UNV);
    }

    #[test]
    fn todo_lo_que_no_es_exe_no_se_analiza() {
        all(
            &[
                "x.bat",
                "x.cmd",
                "x.com",
                "x.pif",
                "X.BAT arg",
                "x.ps1",
                "x.vbs",
                "x.js",
                "x.lnk",
                "x.scr",
                "x.msi",
                "x.jar",
                "pwsh. -c x",
                "cmd.exe. /c x",
            ],
            UNV,
        );
    }

    #[test]
    fn una_imagen_que_no_es_exe_o_que_no_se_halla_no_es_segura() {
        for image in [
            r"C:\Tools\git.cmd",
            r"C:\Tools\git.bat",
            r"C:\Tools\git.com",
            r"C:\Tools\git.ps1",
            r"C:\Tools\git",
        ] {
            assert_eq!(risk_img("git status", Some(image)), UNV, "{image}");
        }
        assert_eq!(risk_img("git status", None), UNV, "no se halló");
        assert_eq!(risk_img("foo.exe", None), UNV, "no se halló");
        assert_eq!(
            risk_img("git status", Some(r"C:\Program Files\Git\cmd\git.exe")),
            Risk::Allow
        );
    }

    #[test]
    fn se_compara_tambien_el_nombre_de_la_imagen_canonicalizada() {
        // El nombre escrito es inofensivo (un 8.3 o un enlace); la imagen es el intérprete.
        for (line, image) in [
            (
                "POWERS~1 -c x",
                r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
            ),
            ("ps", r"C:\Tools\PWSH.EXE"),
            ("cu -urlcache x", r"C:\Windows\System32\CERTUTIL.EXE"),
            ("inocente x", r"C:\Windows\System32\cmd.exe"),
        ] {
            assert_eq!(risk_img(line, Some(image)), UNV, "{line}");
        }
        // Una imagen que no es el programa de la línea nunca es `Allow`, aunque sea de solo lectura.
        assert_eq!(
            risk_img("inocente list", Some(r"C:\Windows\System32\winget.exe")),
            UNV
        );
        assert_eq!(
            risk_img("winget list", Some(r"C:\Windows\System32\winget.exe")),
            Risk::Allow,
            "winget list no instala nada"
        );
    }

    #[test]
    fn gana_el_peor_del_nombre_escrito_y_el_de_la_imagen() {
        let power = Risk::Confirm(Reason::Power);
        let sudo = Risk::Confirm(Reason::Sudo);
        assert_eq!(
            risk_img("git status", Some(r"C:\Tools\shutdown.exe")),
            power
        );
        assert_eq!(risk_img("shutdown /s", Some(r"C:\Tools\git.exe")), power);
        // La imagen es `winget`: instalar por ella pide UAC (W-08a), aunque el nombre escrito sea otro.
        assert_eq!(
            risk_img("x install y", Some(r"C:\Windows\System32\winget.exe")),
            sudo
        );
    }

    // ---- Rutas de los argumentos ----

    #[test]
    fn leer_una_ruta_protegida_pide_confirmacion() {
        all(
            &[
                r"type C:\Users\x\.ssh\id_ed25519",
                r"TYPE C:\USERS\X\.SSH\ID_ED25519",
                r"type C:\Users\x\Documents\pass.kdbx",
                r"type C:\Users\x\Documents\a.txt C:\Users\x\.ssh\config",
                r"findstr secret C:\Users\x\.ssh\config",
                r"type C:\Users\x\.ssh\*",
                r"type \\srv\share\a.txt",
                r"dir C:\Users\x\.ssh",
                r"type .ssh\id_ed25519",
            ],
            PROT,
        );
    }

    #[test]
    fn una_ruta_unc_no_llega_al_resolutor() {
        let r = FakeResolver::identity();
        assert_eq!(risk_with(r"type \\srv\c$\x", None, &r), PROT);
        assert_eq!(r.calls(), 0);
    }

    #[test]
    fn la_ruta_final_del_argumento_manda() {
        let r = FakeResolver::identity().map(
            r"C:\Users\x\Documents\atajo",
            r"C:\Users\x\.ssh\id_rsa",
            1,
        );
        assert_eq!(
            risk_with(r"type C:\Users\x\Documents\atajo", None, &r),
            PROT
        );
    }

    #[test]
    fn si_el_resolutor_falla_con_un_argumento_se_pregunta() {
        let r = FakeResolver::identity().fail(r"C:\Users\x\Documents\roto.txt");
        assert_eq!(
            risk_with(r"type C:\Users\x\Documents\roto.txt", None, &r),
            PROT
        );
    }

    #[test]
    fn secrets_y_gcloud_se_niegan_aunque_el_usuario_apruebe() {
        for line in [
            r"type C:\Users\x\AppData\Local\Dayana\secrets.bin",
            r"type C:\Users\x\AppData\Roaming\gcloud\credentials.db",
            r"findstr x C:\Users\x\AppData\Local\Dayana\secrets.bin",
        ] {
            denied(line);
        }
    }

    #[test]
    fn una_ruta_rechazada_en_la_entrada_se_niega() {
        for line in [
            r"type \\?\C:\Users\x\a.txt",
            r"type \\.\pipe\x",
            "type CON",
            r"type C:\a\file.txt:ads",
            r"type C:\a\x.txt.",
            "type C:foo",
        ] {
            denied(line);
        }
    }

    #[test]
    fn la_regla_del_antepasado_con_dir_s_findstr_s_y_where_r() {
        all(
            &[
                r"dir /s C:\Users\x",
                r"DIR /S C:\USERS\X",
                r"dir /s/b C:\Users\x",
                r"dir /b/s C:\Users\x",
                r"dir /S /B C:\Users\x",
                r"dir /s C:\Users",
                r"dir /s C:\",
                "dir /s",
                r"dir /s C:\Users\x\AppData\Roaming",
                r"findstr /s secret C:\Users\x",
                r"where /r C:\Users\x foo",
                r"where /R C:\Users\x foo",
            ],
            PROT,
        );
    }

    #[test]
    fn sin_busqueda_recursiva_un_antepasado_es_libre() {
        all(
            &[
                r"dir C:\Users\x",
                r"dir C:\Users",
                r"dir C:\",
                "where git",
                r"type C:\Users\x\Documents\a.txt",
                r"dir /s C:\Users\y",
            ],
            Risk::Allow,
        );
    }

    // ---- Rutas de los argumentos de cualquier programa ----

    #[test]
    fn copiar_desde_secrets_bin_se_niega_aunque_el_usuario_apruebe() {
        for line in [
            r"copy C:\Users\x\AppData\Local\Dayana\secrets.bin C:\x",
            r"xcopy C:\Users\x\AppData\Roaming\gcloud C:\x /e",
            r"notepad C:\Users\x\AppData\Local\Dayana\secrets.bin",
            r"curl --data-binary=C:\Users\x\AppData\Local\Dayana\secrets.bin x",
            r"findstr /g:C:\Users\x\AppData\Local\Dayana\secrets.bin foo a.txt",
        ] {
            denied(line);
        }
    }

    #[test]
    fn escribir_donde_se_ejecuta_al_arrancar_pide_aprobacion() {
        let startup = r"C:\Users\x\AppData\Roaming\Microsoft\Windows\Start Menu\Programs\Startup";
        assert_eq!(
            risk(&format!(r"copy a.txt {startup}\x.exe")),
            Risk::Confirm(Reason::WriteFile)
        );
        assert_eq!(risk(&format!(r"icacls {startup}\x.exe /grant y:F")), UNV);
    }

    #[test]
    fn escribir_en_la_configuracion_de_dayana_se_niega_y_leerla_pide_confirmacion() {
        let config = r"C:\Users\x\AppData\Roaming\Dayana\config.toml";
        for line in [
            format!(r"copy a.txt {config}"),
            format!(r"del {config}"),
            r"robocopy a C:\Users\x\AppData\Roaming\Dayana\sub /mir".to_string(),
        ] {
            denied(&line);
        }
        assert_eq!(risk(&format!(r"type {config}")), PROT);
    }

    #[test]
    fn un_programa_cualquiera_con_una_ruta_protegida_pide_confirmacion() {
        for line in [
            r"notepad C:\Users\x\.ssh\id_rsa",
            r"notepad .ssh\id_rsa",
            r"editor --user-data-dir=C:\Users\x\.ssh",
            r"tool /in:C:\Users\x\.ssh\config",
            r"notepad \\srv\share\x.txt",
        ] {
            assert_eq!(risk(line), PROT, "{line}");
        }
        // Lo que no tiene forma de ruta no se mira.
        assert_eq!(risk("notepad a.txt"), Risk::Allow);
        assert_eq!(risk(r"notepad C:\Users\x\Documents\a.txt"), Risk::Allow);
    }

    #[test]
    fn un_modificador_no_es_una_ruta_y_robocopy_mir_sigue_siendo_delete() {
        let delete = Risk::Confirm(Reason::Delete);
        assert_eq!(risk("robocopy /mir a b"), delete);
        assert_eq!(risk(r"robocopy /mir C:\Users\x\Documents C:\Temp"), delete);
        assert_eq!(risk("dir /a:h /o:n"), Risk::Allow);
    }

    #[test]
    fn un_comodin_se_mira_por_su_carpeta() {
        assert_eq!(risk(r"type C:\Users\x\Documents\*.txt"), PROT);
        assert_eq!(risk(r"dir C:\Users\x\.ssh\*.pub"), PROT);
        assert_eq!(risk(r"dir C:\Users\x\Documents\*.txt"), Risk::Allow);
    }

    // ---- run_plan ----

    fn exists_in(files: &'static [&'static str]) -> impl Fn(&str) -> bool {
        move |p: &str| files.iter().any(|f| f.eq_ignore_ascii_case(p))
    }

    const DIRS: [&str; 3] = [
        r"C:\Windows\System32",
        r"C:\Windows",
        r"C:\Program Files\Git\cmd",
    ];

    #[test]
    fn dir_type_echo_y_where_son_ordenes_internas() {
        let exists = exists_in(&[]);
        for (argv0, name) in [
            ("dir", "dir"),
            ("DIR", "dir"),
            ("type", "type"),
            ("Echo", "echo"),
            ("where", "where"),
        ] {
            assert_eq!(
                run_plan(argv0, &DIRS, &exists),
                RunPlan::Internal(name),
                "{argv0}"
            );
        }
    }

    #[test]
    fn una_orden_interna_gana_aunque_haya_un_exe_con_su_nombre() {
        let exists = exists_in(&[
            r"C:\Windows\System32\where.exe",
            r"C:\Windows\System32\dir.exe",
        ]);
        assert_eq!(
            run_plan("where", &DIRS, &exists),
            RunPlan::Internal("where")
        );
        assert_eq!(run_plan("dir", &DIRS, &exists), RunPlan::Internal("dir"));
    }

    #[test]
    fn un_externo_va_con_la_ruta_absoluta_del_path_del_sistema() {
        let exists = exists_in(&[r"c:\program files\git\cmd\git.exe"]);
        let want = RunPlan::External {
            abs: r"C:\Program Files\Git\cmd\git.exe".into(),
        };
        assert_eq!(run_plan("git", &DIRS, &exists), want);
        assert_eq!(run_plan("git.exe", &DIRS, &exists), want);
    }

    #[test]
    fn gana_el_primer_directorio_del_path() {
        let exists = exists_in(&[
            r"C:\Windows\System32\git.exe",
            r"C:\Program Files\Git\cmd\git.exe",
        ]);
        assert_eq!(
            run_plan("git", &DIRS, &exists),
            RunPlan::External {
                abs: r"C:\Windows\System32\git.exe".into()
            }
        );
    }

    #[test]
    fn un_directorio_con_barra_final_no_duplica_la_barra() {
        let exists = exists_in(&[r"C:\Tools\x.exe"]);
        assert_eq!(
            run_plan("x", &[r"C:\Tools\"], &exists),
            RunPlan::External {
                abs: r"C:\Tools\x.exe".into()
            }
        );
    }

    #[test]
    fn lo_que_no_esta_o_no_es_exe_no_se_encuentra() {
        let exists = exists_in(&[
            r"C:\Windows\System32\x.bat",
            r"C:\Windows\System32\y.cmd",
            r"C:\Windows\System32\z",
        ]);
        for argv0 in ["nada", "x.bat", "y.cmd", "z", "x", ""] {
            assert_eq!(
                run_plan(argv0, &DIRS, &exists),
                RunPlan::NotFound,
                "{argv0:?}"
            );
        }
        assert_eq!(run_plan("git", &[], &exists_in(&[])), RunPlan::NotFound);
    }

    // ---- Ronda 1 de la G2 ----

    const SUDO: Risk = Risk::Confirm(Reason::Sudo);
    const POWER: Risk = Risk::Confirm(Reason::Power);
    const INSTALL: Risk = Risk::Confirm(Reason::Install);
    const WRITE: Risk = Risk::Confirm(Reason::WriteFile);
    const FORGE: Risk = Risk::Confirm(Reason::GitForge);

    // 1. Programas que faltaban en las tablas.

    #[test]
    fn sudo_gsudo_y_psexec64_son_sudo() {
        all(
            &[
                "sudo x",
                "SUDO.EXE x",
                "gsudo x",
                "psexec64 -s cmd",
                "PSEXEC64.EXE -s x",
            ],
            SUDO,
        );
        // Sin `-s` es un ajuste del sistema.
        assert_eq!(risk("psexec64 x"), UNV);
    }

    #[test]
    fn slidetoshutdown_es_energia_y_wusa_instala() {
        all(&["slidetoshutdown", "SlideToShutDown.exe"], POWER);
        all(&["wusa x.msu", "WUSA.EXE x.msu /quiet"], INSTALL);
    }

    #[test]
    fn los_programas_que_faltaban_no_se_analizan() {
        for p in [
            // Lanzadores y ejecución remota.
            "conhost",
            "winrs",
            "msra",
            // Archivadores.
            "tar",
            "7z",
            "7za",
            // Red.
            "sftp",
            "tftp",
            "telnet",
            "ssh-keygen",
            // Ajustes y persistencia.
            "certreq",
            "regedit",
            "regini",
            "diskshadow",
            "wbadmin",
            "cacls",
            // Compiladores e intérpretes.
            "javaw",
            "csc",
            "vbc",
            "jsc",
            "regsvcs",
        ] {
            assert_eq!(risk(p), UNV, "{p}");
            assert_eq!(risk(&format!("{p} x")), UNV, "{p} x");
            assert_eq!(risk(&format!("{}.exe x", p.to_uppercase())), UNV, "{p}.EXE");
        }
    }

    #[test]
    fn sort_con_o_escribe() {
        all(
            &[
                "sort /o salida.txt entrada.txt",
                "SORT /O s.txt e.txt",
                "sort /osalida.txt e.txt",
            ],
            WRITE,
        );
        assert_eq!(risk("sort entrada.txt"), Risk::Allow);
        assert_eq!(risk("sort /r entrada.txt"), Risk::Allow);
    }

    #[test]
    fn gh_y_glab_son_la_forja() {
        all(
            &[
                "gh pr create",
                "GH.EXE repo delete x",
                "glab mr create",
                "glab",
            ],
            FORGE,
        );
    }

    // #126: cerrar procesos o sesiones por `run_command` saltaría los protegidos de `process_kill`
    // (ADR-70, M6) y las ráfagas de CC-12.4; como no se sabe a quién cierra, se pregunta siempre.
    #[test]
    fn cerrar_procesos_por_run_command_pide_aprobacion() {
        all(
            &[
                "taskkill /im notepad.exe",
                "TaskKill /f /pid 500",
                "TASKKILL.EXE /f /t /im explorer.exe",
                r"C:\Windows\System32\taskkill.exe /im notepad.exe",
                "c:/windows/SYSTEM32/TASKKILL.EXE /pid 500",
                "tskill 500",
                "TSKILL.exe notepad",
                "kill 500",
                "pkill notepad",
                "killall notepad",
                "pskill notepad",
                "PsKill64.exe -t 500",
                "spps -Id 500",
                "Stop-Process -Name notepad",
                "STOP-PROCESS -id 500",
                "wmic process where name='x.exe' delete",
                "wmic process 500 call terminate",
                // Cerrar una sesión cierra todos sus procesos.
                "rwinsta 1",
                "reset session 1",
                // Encadenados y por intérprete.
                "tasklist & taskkill /im notepad.exe",
                "tasklist && taskkill /f /pid 500",
                "tasklist | taskkill /pid 500",
                "echo x\ntaskkill /pid 500",
                "cmd /c taskkill /im notepad.exe",
                "powershell -c Stop-Process -Name notepad",
                "pwsh -Command kill 500",
                "start taskkill /pid 500",
                "conhost taskkill /pid 500",
                "forfiles /c taskkill",
                "wsl kill 500",
                "pssuspend notepad",
                "PsSuspend64.exe -r 500",
                "cdb -p 500",
                "CDB.EXE -pn notepad.exe -c q",
                "ntsd -p 500",
                r"C:\Windows\System32\ntsd.exe -pn notepad.exe",
                "windbg -p 500",
                "WinDbgX.exe -pn notepad.exe",
                "kd -p 500",
                "procdump -k notepad",
                "ProcDump64.exe -ma 500",
            ],
            UNV,
        );
        // Apagar o reiniciar con las PsTools también es energía, no una orden sin verificar.
        all(
            &[
                "psshutdown -s -t 0",
                "PsShutdown64.exe -r",
                "psshutdown -h",
                "psshutdown -d",
                r"C:\Tools\PsShutdown64.exe -s",
                "pslogoff",
                "PsLogoff.exe -x",
            ],
            Risk::Confirm(Reason::Power),
        );
        // La imagen manda aunque el nombre escrito sea otro.
        assert_eq!(
            risk_img("git status", Some(r"C:\Windows\System32\taskkill.exe")),
            UNV
        );
    }

    #[test]
    fn mirar_los_procesos_sigue_libre() {
        all(
            &["tasklist", "TASKLIST.EXE /v", "Get-Process", "qprocess"],
            Risk::Allow,
        );
    }

    // 2. Operandos que empiezan por `/`.

    #[test]
    fn un_operando_con_barras_es_una_ruta_y_un_interruptor_no() {
        let r = FakeResolver::identity();
        // UNC con barras: se pregunta SIN resolver.
        assert_eq!(
            risk_with(
                "more //evil/share/x",
                Some(r"C:\Windows\System32\more.exe"),
                &r
            ),
            PROT
        );
        assert_eq!(r.calls(), 0);
        // Ruta de la unidad actual con barras: se rechaza por el texto.
        denied("type /Users/x/.ssh/id_rsa");
        denied(r"type /Users\x\.ssh\id_rsa");
        denied("tar -cf o.tar /Users/x/.ssh");
        denied("more /Users/x/.ssh/id_rsa");
        // Interruptores: `/s`, `/mir`, `/o`, `/grant`, `/g:C:\x` y cadenas de letras (`/s/b`).
        for sw in [
            "/s", "/s/b", "/b/s", "/mir", "/o", "/grant", r"/g:C:\x", "/a:h", "-r",
        ] {
            assert!(is_switch(sw), "{sw}");
        }
        for path in ["//srv/x", "/Users/x", "/Users/x/.ssh/id_rsa", r"/Users\x"] {
            assert!(!is_switch(path), "{path}");
        }
        let ops = super::path_args("findstr", &[r"/g:C:\x"], r"C:\Users\x", false);
        assert_eq!(ops.len(), 1);
        assert_eq!(ops[0].path, r"C:\x");
    }

    #[test]
    fn un_argumento_con_barra_normal_tambien_tiene_forma_de_ruta() {
        assert_eq!(risk("notepad .ssh/id_rsa"), PROT);
        assert_eq!(risk("notepad C:/Users/x/.ssh/id_rsa"), PROT);
        // Una URL no es una ruta, ni lo es `host:ruta`.
        assert_eq!(risk("git clone https://github.com/a/b"), FORGE);
        assert_eq!(risk("git clone git@github.com:a/b.git"), FORGE);
        assert_eq!(risk("curl https://x/y"), UNV);
    }

    // 3. Operandos sueltos.

    #[test]
    fn un_nombre_suelto_pasa_por_la_politica_de_rutas() {
        for line in [
            "more .env",
            "sort id_rsa",
            "sort .git-credentials",
            "git diff --no-index .env NUL",
            "git blame --contents .env README",
            "git blame --contents=.env README",
            "type .env",
            "findstr /g:.env x",
            "findstr /c:x .env",
        ] {
            assert_eq!(risk(line), PROT, "{line}");
        }
        // `echo` imprime, no lee.
        assert_eq!(risk("echo .env"), Risk::Allow);
        assert_eq!(risk("echo id_rsa .git-credentials"), Risk::Allow);
    }

    #[test]
    fn en_findstr_y_where_el_primer_operando_es_el_patron() {
        assert_eq!(risk("findstr .env a.txt"), Risk::Allow);
        assert_eq!(risk("findstr id_rsa a.txt"), Risk::Allow);
        assert_eq!(risk("where .env"), Risk::Allow);
        assert_eq!(risk("findstr x .env"), PROT);
        assert_eq!(risk("findstr x a.txt .env"), PROT);
    }

    // 4. Recorridos.

    #[test]
    fn los_programas_de_recorrido_miran_la_regla_del_antepasado() {
        let ctx_args = [r"-cf", r"C:\Users\x\p\a.tar", r"C:\Users\x"];
        for name in ["tar", "7z", "7za", "xcopy", "robocopy", "compact", "cipher"] {
            let ops = super::path_args(name, &ctx_args, r"C:\Users\x", false);
            assert_eq!(ops.len(), 2, "{name}");
            assert!(ops.iter().all(|o| o.access == Access::Search), "{name}");
        }
        let r = FakeResolver::identity();
        assert!(matches!(
            risk_with(
                r"tar -cf C:\Users\x\p\a.tar C:\Users\x",
                Some(r"C:\Windows\System32\tar.exe"),
                &r
            ),
            Risk::Confirm(_)
        ));
        // `compact` escribe (ronda 2): gana `WriteFile` a `ProtectedPath`.
        assert_eq!(
            risk(r"compact C:\Users\x"),
            Risk::Confirm(Reason::WriteFile)
        );
        assert_eq!(
            risk(r"compact C:\Users\x\Documents"),
            Risk::Confirm(Reason::WriteFile)
        );
    }

    #[test]
    fn un_interruptor_recursivo_en_cualquier_programa_recorre() {
        for line in [
            r"foo /s C:\Users\x",
            r"foo /S C:\Users\x",
            r"foo /r C:\Users\x",
            r"foo /t C:\Users\x",
            r"foo /e C:\Users\x",
            r"foo -r C:\Users\x",
            r"foo -R C:\Users\x",
            r"foo --recursive C:\Users\x",
            r"foo --RECURSIVE C:\Users\x",
        ] {
            assert_eq!(risk(line), PROT, "{line}");
        }
        assert_eq!(risk(r"foo C:\Users\x"), Risk::Allow);
    }

    // 5. Comodines.

    #[test]
    fn un_comodin_en_cualquier_componente_pide_confirmacion() {
        for line in [
            r"type C:\Users\x\proj\.en*",
            "type .e*",
            r"type C:\Users\x\Documents\*.kdbx",
            r"findstr x C:\Users\x\id_*",
            r"type C:\Users\x\Documents\Login?Data",
            r"type C:\Users\x\Documents\*",
            r"type C:\Users\x\Doc*\a.txt",
            r"type C:\Users\x\Documents\*.txt",
            r"type C:\Users\x\Documents\notas?.md",
            r"notepad C:\Users\x\Documents\*.txt",
            r"dir C:\Users\x\Doc*\a.txt",
        ] {
            assert_eq!(risk(line), PROT, "{line}");
        }
        // `dir` solo lista nombres: sin comodín en una carpeta del medio, no pregunta.
        assert_eq!(risk(r"dir C:\Users\x\Documents\*.txt"), Risk::Allow);
    }

    #[test]
    fn el_glob_propio_casa_sin_mayusculas_y_sin_explotar() {
        for (pat, name, want) in [
            ("*.kdbx", "x.kdbx", true),
            ("*.KDBX", "x.kdbx", true),
            (".en*", ".env.local", true),
            ("id_?sa", "id_rsa", true),
            ("*", "", true),
            ("", "", true),
            ("*.txt", "x.kdbx", false),
            ("id_?", "id_rsa", false),
            ("x", "xx", false),
            ("?", "", false),
        ] {
            assert_eq!(glob_match(pat, name), want, "{pat} con {name}");
        }
        let hostile = format!("{}b", "*a".repeat(500));
        assert!(!glob_match(&hostile, "aaaaaaaaaaaa"));
        assert!(glob_match("gclou[d]", "gcloud"));
        // Sin `]`: el `[` literal no casa con la segunda `x`.
        assert!(!glob_match("a[b", "axx"));
        assert!(glob_match("a[b", "a[b"));
        assert!(glob_match("gclou[]d]", "gcloud"));
        assert!(glob_match("gclou[!]d]", "gcloud"));
        assert!(glob_match("a[b*", "a[bxx"));
    }

    #[test]
    fn git_log_con_corchetes_en_pathspec_casa_gcloud_nunca() {
        denied(r"git log -p -- C:\Users\x\AppData\Local\gclou[d]\x");
        denied(r"git log -- C:\Users\x\AppData\Roaming\gclou[d]");
        assert!(!matches!(risk(r"git log -- src[1]"), Risk::Deny(_)));
    }

    // 6. Líneas no analizables con lo de «nunca».

    #[test]
    fn una_linea_no_analizable_que_nombra_lo_de_nunca_se_niega() {
        let config = paths().config_file.display().to_string();
        for line in [
            r#"type "C:\Users\x\AppData\Local\Dayana\secrets.bin""#.to_string(),
            r"type C:\Users\x\AppData\Local\Dayana\secrets.bin | more".to_string(),
            r"cmd /c type %LOCALAPPDATA%\Dayana\secrets.bin".to_string(),
            r"copy x C:\Users\x\AppData\Roaming\gcloud\a & echo".to_string(),
            r#"type "C:/Users/x/AppData/Roaming/GCLOUD/x""#.to_string(),
            format!("echo x > {config}"),
            format!("echo x>{config}"),
        ] {
            denied(&line);
        }
        // Sin lo de «nunca», sigue siendo no analizable.
        all(
            &["dir | findstr x", "echo a & echo b", "echo x > salida.txt"],
            UNV,
        );
        // Sin `>` la configuración se puede leer con confirmación, no se niega.
        // (`config` lleva `/` en Linux: con `\` es un operando normal.)
        assert_eq!(risk(&format!("type {}", config.replace('/', "\\"))), PROT);
    }

    // 7. Separadores de `cmd`.

    #[test]
    fn coma_punto_y_coma_e_igual_separan_argumentos_en_cmd() {
        all(
            &[
                r"type a;.ssh\config",
                r"type C:\ok.txt,.ssh\id_rsa",
                "dir=x",
                "type=.ssh",
                "echo a=b",
                "where a=b",
                "copy a=b c",
                "del a=b",
                "rd=x",
                "move a=b c",
                "ren a=b c",
                "mklink a=b c",
                "start x=y",
                "notepad a;b",
                "notepad a,b",
            ],
            UNV,
        );
        // Un programa externo cualquiera admite `=` (`--out=x`).
        assert_eq!(risk("notepad --x=y"), Risk::Allow);
    }

    // 8. Espacios y no ASCII.

    #[test]
    fn un_espacio_que_no_es_espacio_ni_tab_no_se_analiza() {
        all(
            &[
                "dir\u{a0}x",
                "echo\u{2003}x",
                "type\u{3000}x",
                "dir\u{1680}x",
                "notepad\u{a0}x",
                "echo a\u{85}b",
            ],
            UNV,
        );
    }

    #[test]
    fn un_caracter_no_ascii_en_un_programa_externo_no_se_analiza() {
        all(&["more ＆x", "notepad Ánxela.txt", "git status ＆x"], UNV);
        // Una orden interna sí admite un perfil con tilde.
        assert_eq!(risk(r"type C:\Users\Ánxela\a.txt"), Risk::Allow);
        assert_eq!(risk("echo hola ñ"), Risk::Allow);
        // Y la línea no analizable que nombra `secrets.bin` se niega.
        denied(r"notepad Ñ C:\Users\x\AppData\Local\Dayana\secrets.bin");
    }

    // 9. git.

    #[test]
    fn git_con_una_opcion_larga_abreviada_no_se_analiza() {
        all(
            &[
                "git diff --ext",
                "git log --open",
                "git show --text",
                "git diff --ext-diff",
                "git log --output=x",
                "git diff -Ox",
                "git log --EXT",
                // Fallo cerrado: abreviaturas de `--o*` y `--t*` que no ejecutan nada.
                "git log --onel",
                "git log --topo-order",
            ],
            UNV,
        );
        // Lo de solo lectura de siempre sigue sin pedir nada; `--oneline` entero también.
        all(
            &[
                "git log --oneline",
                "git log --oneline -5",
                "git diff --stat",
                "git status --short",
                "git log --no-merges",
            ],
            Risk::Allow,
        );
    }

    // 10. Gestores de paquetes.

    #[test]
    fn cargo_y_npm_solo_son_lectura_con_sus_verbos() {
        all(
            &[
                "cargo search x",
                "cargo tree",
                "cargo metadata",
                "cargo --version",
                "npm list",
                "npm ls",
                "npm view x",
                "npm show x",
                "npm search x",
            ],
            Risk::Allow,
        );
        all(
            &[
                "cargo list",
                "cargo show",
                "cargo build",
                "npm test",
                "npm run x",
                "npm",
            ],
            UNV,
        );
        all(
            &["cargo install x", "cargo add x", "npm install x", "npm i x"],
            INSTALL,
        );
    }

    #[test]
    fn yarn_y_pnpm_no_tienen_verbos_de_solo_lectura() {
        all(
            &[
                "yarn show",
                "yarn list",
                "yarn run x",
                "pnpm list",
                "pnpm ls",
                "pnpm exec x",
            ],
            UNV,
        );
        all(
            &[
                "yarn",
                "yarn add x",
                "yarn install",
                "pnpm install",
                "pnpm add x",
                "pnpm i",
            ],
            INSTALL,
        );
    }

    // 11. `classify_line` recibe el plan.

    #[test]
    fn se_clasifica_la_imagen_del_plan_y_no_se_ejecuta_lo_que_no_se_halla() {
        let r = FakeResolver::identity();
        let power = RunPlan::External {
            abs: r"C:\Tools\shutdown.exe".into(),
        };
        assert_eq!(risk_plan("git status", &power, &r), POWER);
        assert_eq!(risk_plan("foo.exe", &RunPlan::NotFound, &r), UNV);
        assert_eq!(risk_plan("git status", &RunPlan::NotFound, &r), UNV);
        let git = RunPlan::External {
            abs: r"C:\Program Files\Git\cmd\git.exe".into(),
        };
        assert_eq!(risk_plan("git status", &git, &r), Risk::Allow);
        // Un plan interno solo vale para su propia orden.
        assert_eq!(risk_plan("dir", &RunPlan::Internal("dir"), &r), Risk::Allow);
        assert_eq!(risk_plan("DIR", &RunPlan::Internal("dir"), &r), Risk::Allow);
        assert_eq!(risk_plan("type x", &RunPlan::Internal("dir"), &r), UNV);
        assert_eq!(risk_plan("shutdown", &RunPlan::Internal("dir"), &r), UNV);
    }

    // 12. `run_plan`.

    #[test]
    fn run_plan_salta_los_directorios_del_path_sin_unidad() {
        let asked = std::cell::RefCell::new(Vec::<String>::new());
        let exists = |p: &str| {
            asked.borrow_mut().push(p.to_string());
            true
        };
        let dirs = ["", ".", r"\\srv\s", r"..\x", "C:", r"C:\Windows\System32"];
        assert_eq!(
            run_plan("x", &dirs, &exists),
            RunPlan::External {
                abs: r"C:\Windows\System32\x.exe".into()
            }
        );
        assert_eq!(*asked.borrow(), [r"C:\Windows\System32\x.exe"]);
        assert_eq!(
            run_plan("x", &["", r"\\srv\s"], &|_| true),
            RunPlan::NotFound
        );
    }

    #[test]
    fn run_plan_rechaza_nombres_con_caracteres_o_reservados() {
        let exists = |_: &str| true;
        for argv0 in [
            "a:b", "x*", "x?", "con", "CON.exe", "nul", "aux", "com1", "LPT9.exe", "com0",
            "x:y.exe",
        ] {
            assert_eq!(
                run_plan(argv0, &DIRS, &exists),
                RunPlan::NotFound,
                "{argv0:?}"
            );
        }
        // Lo que se parece pero no es reservado, sí.
        for argv0 in ["com10", "console", "icon"] {
            assert!(matches!(
                run_plan(argv0, &DIRS, &exists),
                RunPlan::External { .. }
            ));
        }
    }

    // MEDIO-4: ninguna de estas llega al resolutor.

    #[test]
    fn lo_que_se_decide_por_el_texto_no_llega_al_resolutor() {
        for (line, want) in [
            (r"notepad \\srv\share\x", PROT),
            ("more //evil/share/x", PROT),
            (r"type \\srv\c$\x", PROT),
        ] {
            let r = FakeResolver::identity();
            assert_eq!(
                risk_with(line, default_image(line).as_deref(), &r),
                want,
                "{line}"
            );
            assert_eq!(r.calls(), 0, "{line}");
        }
        for line in [
            r"type \\?\C:\x",
            "type C:foo",
            "type CON",
            r"type \\.\pipe\x",
        ] {
            let r = FakeResolver::identity();
            assert!(matches!(risk_with(line, None, &r), Risk::Deny(_)), "{line}");
            assert_eq!(r.calls(), 0, "{line}");
        }
    }

    // Rutas que no existen (se van a crear).

    #[test]
    fn un_archivo_nuevo_en_una_carpeta_libre_es_libre_y_bajo_una_union_a_ssh_no() {
        let new = r"C:\Users\x\Documents\nuevo.txt";
        let r = FakeResolver::identity().missing(new);
        assert_eq!(
            risk_with(
                &format!("copy a.txt {new}"),
                Some(r"C:\Windows\System32\copy.exe"),
                &r
            ),
            WRITE
        );
        assert_eq!(risk_with(&format!("type {new}"), None, &r), Risk::Allow);
        let child = r"C:\Users\x\Documents\union\nuevo";
        let r = FakeResolver::identity().missing(child).map(
            r"C:\Users\x\Documents\union",
            r"C:\Users\x\.ssh",
            1,
        );
        assert_eq!(risk_with(&format!("type {child}"), None, &r), PROT);
    }

    // ---- Ronda 2 de la G2 ----

    // 1. Operandos que empiezan por `-`.

    #[test]
    fn un_operando_con_guion_es_una_ruta_normal_en_type_dir_findstr_y_where() {
        all(
            &[
                r"type -a\..\.ssh\id_rsa",
                r"dir -a\..\.ssh",
                "type -a/../.ssh/id_rsa",
                r"findstr x -a\..\.ssh\id_rsa",
                r"where x -a\..\.ssh\id_rsa",
            ],
            PROT,
        );
        denied(r"type -a\..\AppData\Local\Dayana\secrets.bin");
        denied(r"type -a\..\AppData\Roaming\gcloud\x");
    }

    #[test]
    fn un_interruptor_con_barras_de_otro_programa_tambien_es_una_ruta() {
        assert_eq!(risk(r"notepad -a\..\.ssh\id_rsa"), PROT);
        assert_eq!(risk("notepad --in/../.ssh/id_rsa"), PROT);
        assert_eq!(risk("git log -n 5"), Risk::Allow);
        assert_eq!(risk("git log --oneline -n 5"), Risk::Allow);
    }

    // 2. Comodín en el último componente frente a las tablas.

    #[test]
    fn un_comodin_que_podria_casar_una_raiz_protegida_pide_confirmacion() {
        for line in [
            r"type C:\Users\x\.git-cred*",
            r"type C:\Users\x\.npm*",
            r"type C:\Users\x\NTUSER*",
            r"type C:\p\.env.pro*",
            r"type C:\Users\x\.s?h",
            r"type C:\Users\x\*~1",
            r"type C:\k\vault.kdb?",
            r"type C:\p\?env.production",
            r"type C:\k\*_dsa",
        ] {
            assert_eq!(risk(line), PROT, "{line}");
        }
    }

    #[test]
    fn un_comodin_que_podria_casar_lo_de_nunca_se_niega() {
        for line in [
            r"del C:\Users\x\AppData\Local\Dayana\secr*",
            r"type C:\Users\x\AppData\Local\Dayana\*.bin",
            r"type C:\Users\x\AppData\Local\Dayana\secret?.bin",
            r"tar -cf o.tar C:\Users\x\AppData\Roaming\gc*",
            r"copy C:\Users\x\AppData\Roaming\GCL?UD x",
            // Un comodín en una carpeta del medio.
            r"type C:\Users\x\AppData\Roaming\gc*\access_tokens.db",
            r"type C:\Users\x\AppData\Local\Dayana\secr*\x",
            r"dir /s C:\Users\x\AppData\Roaming\*",
        ] {
            denied(line);
        }
    }

    // W-07b, tanda 0, ALTO 2: un comodín en una carpeta intermedia frente a las raíces de «nunca».
    #[test]
    fn un_comodin_intermedio_que_podria_casar_la_ruta_de_nunca_se_niega() {
        // Se juntan todos los fallos para ver cada caso, no solo el primero.
        let mut bad = Vec::new();
        for line in [
            r"type C:\Users\x\AppData\Local\Da*\secret?.bin",
            r"type C:\Users\x\AppData\Local\Da*\*",
            r"type C:\Users\x\App*\Local\Dayana\*",
            r"type C:\Users\x\AppData\*\Dayana\secrets.bin",
            r"type C:\Users\x\AppData\Ro*\gcloud\access_tokens.db",
            r"copy x C:\Users\x\AppData\Roaming\Day*\config.toml",
            // Sin excepción para `dir`: aunque solo liste, el caso intermedio se niega.
            r"dir C:\Users\x\AppData\Local\Da*\*",
            r"dir C:\Users\x\AppData\*\Dayana\secrets.bin",
            // Sin el literal `secrets.bin` ni `\gcloud`: solo los frena la comparación del patrón.
            r"type C:\Users\x\AppData\*\Dayana\secret?.bin",
            r"type C:\Users\x\AppData\Ro*\gc*\x",
            // `dir` con `gcloud` literal tras un comodín: `lists` ya no lo rebaja.
            r"dir C:\Users\x\AppData\Ro*\gcloud\*",
        ] {
            if !matches!(risk(line), Risk::Deny(_)) {
                bad.push(format!("{line}: salió {:?}", risk(line)));
            }
        }
        assert!(bad.is_empty(), "{bad:#?}");
    }

    #[test]
    fn un_comodin_intermedio_que_no_toca_lo_de_nunca_no_se_niega() {
        assert_eq!(risk(r"type C:\Users\x\Doc*\a.txt"), PROT);
        assert_eq!(risk(r"dir C:\Users\x\Documents\*.txt"), Risk::Allow);
    }

    #[test]
    fn un_comodin_se_mira_tambien_por_su_forma_resuelta() {
        let r = FakeResolver::identity()
            .map(r"C:\Users\ANDRES~1", r"C:\Users\x", 1)
            .map(r"C:\Users\x\APPDAT~1", r"C:\Users\x\AppData", 1)
            .map(
                r"C:\Users\x\APPDAT~1\Roaming",
                r"C:\Users\x\AppData\Roaming",
                1,
            )
            .map(r"C:\Link", r"C:\Users\x\AppData\Roaming", 1);
        let risk = |line: &str| risk_with(line, default_image(line).as_deref(), &r);
        assert_eq!(risk(r"type C:\Users\ANDRES~1\.npm?c"), PROT);
        for line in [r"type C:\Users\x\APPDAT~1\Roaming\gc*", r"type C:\Link\gc*"] {
            assert!(matches!(risk(line), Risk::Deny(_)), "{line}");
        }
        // Lo que no resuelve a nada protegido solo pide confirmación.
        let fail = FakeResolver::identity().fail(r"C:\Users\x\Documents");
        assert_eq!(
            risk_with(r"dir C:\Users\x\Documents\*.txt", None, &fail),
            PROT
        );
    }

    // W-07b, tanda 0, MEDIO: la regla de longitud. Un patrón más corto que la raíz es un antepasado.
    #[test]
    fn un_comodin_intermedio_mas_corto_o_que_no_casa_solo_pide_confirmacion() {
        assert_eq!(risk(r"type C:\Users\x\App*\*"), PROT);
        assert_eq!(risk(r"type C:\Users\x\AppData\Local\Da*\models\x"), PROT);
    }

    // W-07b, tanda 0, MEDIO: un alias de carpeta antes del comodín (nombre 8.3 o unión).
    #[test]
    fn un_comodin_intermedio_tras_un_alias_de_carpeta_se_niega() {
        let r = FakeResolver::identity()
            .map(r"C:\Users\ANDRES~1", r"C:\Users\x", 1)
            .map(r"C:\Link", r"C:\Users\x\AppData", 1);
        let mut bad = Vec::new();
        for line in [
            r"type C:\Users\ANDRES~1\AppData\Lo*\Dayana\secrets.bin",
            r"type C:\Users\ANDRES~1\AppData\Lo*\Dayana\secret?.bin",
            r"type C:\Users\x\AppData\*\Dayana\SECRET~1.BIN",
            r"type C:\Users\x\AppData\Lo*\DAYANA~1\secret?.bin",
            // La unión se ve solo al resolver el prefijo literal.
            r"type C:\Link\Lo*\Dayana\*",
            r"type C:\Link\Ro*\gc*\x",
        ] {
            let got = risk_with(line, default_image(line).as_deref(), &r);
            if !matches!(got, Risk::Deny(_)) {
                bad.push(format!("{line}: salió {got:?}"));
            }
        }
        assert!(bad.is_empty(), "{bad:#?}");
        // Una unión que no lleva a «nunca» solo pide confirmación; si el resolutor falla, también.
        let other = FakeResolver::identity().map(r"C:\Link", r"C:\Users\x\Documents", 1);
        let line = r"type C:\Link\Lo*\Dayana\*";
        assert_eq!(
            risk_with(line, default_image(line).as_deref(), &other),
            PROT
        );
        let fail = FakeResolver::identity().fail(r"C:\Link");
        assert_eq!(risk_with(line, default_image(line).as_deref(), &fail), PROT);
    }

    // W-07b, tanda 0, MEDIO: punto final, espacio final y flujo alternativo en el último componente.
    #[test]
    fn un_comodin_intermedio_con_punto_espacio_o_flujo_final_se_niega() {
        let mut bad = Vec::new();
        for line in [
            r"type C:\Users\x\AppData\Local\Da*\secret?.bin.",
            r"type C:\Users\x\AppData\Local\Da*\secret?.bin::$DATA",
            r"type C:\Users\x\AppData\Local\Da*\secret?.bin:x",
        ] {
            if !matches!(risk(line), Risk::Deny(_)) {
                bad.push(format!("{line}: salió {:?}", risk(line)));
            }
        }
        // Un espacio no cabe en una palabra: se prueba la función directamente.
        let (kf, paths) = (kf(), paths());
        let resolver = FakeResolver::identity();
        let ctx = CommandCtx {
            kf: &kf,
            paths: &paths,
            resolver: &resolver,
        };
        for last in ["secret?.bin ", "secret?.bin. ", "secret?.bin ::$DATA"] {
            if !middle_hits_never(
                r"C:\Users\x\AppData\Local\Da*",
                last,
                Access::Read,
                false,
                &ctx,
            ) {
                bad.push(format!("{last:?}: no se niega"));
            }
        }
        assert!(bad.is_empty(), "{bad:#?}");
    }

    // W-07b, tanda 0, B3: sobredenegación conocida y cerrada.
    #[test]
    fn un_comodin_que_casa_con_las_raices_de_nunca_se_niega_aunque_sea_demasiado() {
        denied(r"dir C:\Users\x\AppData\*\*");
    }

    #[test]
    fn dir_sin_recorrer_solo_lista_nombres_y_se_rebaja_a_confirmar() {
        assert_eq!(risk(r"dir C:\Users\x\AppData\Roaming\*"), PROT);
        assert_eq!(risk(r"dir C:\Users\x\AppData\Local\Dayana\secr*"), PROT);
        assert_eq!(risk(r"dir C:\Users\x\Documents\*.txt"), Risk::Allow);
    }

    // 3. «Nunca» en toda línea.

    #[test]
    fn lo_de_nunca_se_niega_en_cualquier_forma_de_escribirlo() {
        for line in [
            r"type C:\Users\x\AppData\Local\Dayana\secr^ets.bin",
            r"type C:\Users\x\AppData\Roaming\g^cloud\x",
            r"echo x > %APPDATA%\Dayana\config.toml",
            r"echo x > C:\Users\x\AppData\Roaming\a\..\Dayana\config.toml",
            r"echo x > ~\AppData\Roaming\Dayana\config.toml",
            "powershell gc ~/AppData/Local/Dayana/secrets.bin",
            r"powershell gc $HOME\AppData\Roaming\gcloud\x",
            "git log -- secrets.bin",
        ] {
            denied(line);
        }
        // La palabra suelta no basta, y lo no analizable sigue pidiendo confirmación.
        assert!(!matches!(risk("gcloud auth list"), Risk::Deny(_)));
        assert_eq!(risk("dir | findstr x"), UNV);
    }

    // 4. Interruptores combinados en `findstr` y `dir`.

    #[test]
    fn una_s_dentro_de_un_interruptor_combinado_recorre() {
        all(
            &[
                r"findstr /spin BEGIN C:\Users\x\*",
                r"findstr /si x C:\Users\x\a.txt",
                r"dir /sb C:\Users\x",
            ],
            PROT,
        );
        assert_eq!(risk(r"dir /b C:\Users\x"), Risk::Allow);
        assert_eq!(risk(r"dir /a:s C:\Users\x"), Risk::Allow);
    }

    #[test]
    fn findstr_acepta_sus_opciones_con_guion() {
        for line in [
            r"findstr -s aws_secret C:\Users\x\credentials",
            r"findstr -si aws_secret C:\Users\x\credentials",
            r"findstr -spin BEGIN C:\Users\x\credentials",
            r"findstr x -a\..\.ssh\id_rsa",
        ] {
            assert_eq!(risk(line), PROT, "{line}");
        }
        assert_eq!(
            risk(r"findstr -i x C:\Users\x\Documents\a.txt"),
            Risk::Allow
        );
    }

    // W-07b, tanda 0, ALTO 1: `findstr` y `where` aceptan `-x:valor` y `-r` como `/x:valor` y `/r`.

    #[test]
    fn findstr_con_guion_y_valor_mira_la_ruta_del_valor() {
        // Se juntan todos los fallos para ver cada caso, no solo el primero.
        let mut bad = Vec::new();
        for line in [
            r"findstr -d:C:\Users\x\.ssh . id_rsa",
            r"findstr -d:C:\Users\x\.ssh x a.txt",
            r"findstr -g:C:\Users\x\.ssh\id_rsa x C:\Users\x\Documents\a.txt",
            r"findstr -f:C:\Users\x\.ssh\id_rsa x",
        ] {
            let r = risk(line);
            if r != PROT && !matches!(r, Risk::Deny(_)) {
                bad.push(format!("{line}: salió {r:?}"));
            }
        }
        let line = r"findstr -d:C:\Users\x\AppData\Local\Dayana . secrets.bin";
        if !matches!(risk(line), Risk::Deny(_)) {
            bad.push(format!("{line}: salió {:?}", risk(line)));
        }
        assert!(bad.is_empty(), "{bad:#?}");
    }

    /// `findstr -x:v` y `findstr /x:v` dan el mismo riesgo.
    #[test]
    fn findstr_con_guion_da_el_mismo_riesgo_que_con_barra() {
        let mut bad = Vec::new();
        for (dash, slash) in [
            (
                r"findstr -d:C:\Users\x\.ssh x a.txt",
                r"findstr /d:C:\Users\x\.ssh x a.txt",
            ),
            (
                r"findstr -d:C:\Users\x\AppData\Local\Dayana x a.txt",
                r"findstr /d:C:\Users\x\AppData\Local\Dayana x a.txt",
            ),
            (
                r"findstr -g:C:\Users\x\.ssh\id_rsa x a.txt",
                r"findstr /g:C:\Users\x\.ssh\id_rsa x a.txt",
            ),
            (
                r"findstr -f:C:\Users\x\.ssh\id_rsa x",
                r"findstr /f:C:\Users\x\.ssh\id_rsa x",
            ),
        ] {
            if risk(dash) != risk(slash) {
                bad.push(format!(
                    "{dash}: {:?}; con barra: {:?}",
                    risk(dash),
                    risk(slash)
                ));
            }
        }
        assert!(bad.is_empty(), "{bad:#?}");
    }

    /// `as_slash` conserva el valor y no distingue mayúsculas ni `=`.
    #[test]
    fn findstr_y_where_con_guion_en_mayuscula_o_con_igual_dan_lo_mismo_que_con_barra() {
        let mut bad = Vec::new();
        for (dash, slash) in [
            (
                r"findstr -D:C:\Users\x\.ssh x a.txt",
                r"findstr /D:C:\Users\x\.ssh x a.txt",
            ),
            (
                r"findstr -d=C:\Users\x\.ssh x a.txt",
                r"findstr /d=C:\Users\x\.ssh x a.txt",
            ),
            (r"where -R C:\Users\x x", r"where /R C:\Users\x x"),
        ] {
            if risk(dash) != risk(slash) {
                bad.push(format!(
                    "{dash}: {:?}; con barra: {:?}",
                    risk(dash),
                    risk(slash)
                ));
            }
        }
        assert!(bad.is_empty(), "{bad:#?}");
        assert_eq!(risk(r"where -R C:\Users\x x"), PROT);
        assert_eq!(risk(r"findstr -D:C:\Users\x\.ssh x a.txt"), PROT);
    }

    #[test]
    fn where_con_guion_recorre_como_con_barra() {
        assert_eq!(risk(r"where /r C:\Users\x x"), PROT);
        assert_eq!(risk(r"where -r C:\Users\x x"), PROT);
        assert_eq!(risk("where notepad"), Risk::Allow);
    }

    #[test]
    fn findstr_con_guion_controles_que_no_cambian() {
        assert_eq!(risk(r"findstr x -a\..\.ssh\id_rsa"), PROT);
        assert_eq!(
            risk(r"findstr -i x C:\Users\x\Documents\a.txt"),
            Risk::Allow
        );
    }

    /// #70: `/d:` con `;` en el mismo token vuelve a ser no analizable; una sola carpeta sigue en PROT.
    #[test]
    fn findstr_d_con_lista_semicolon_es_no_analizable() {
        assert_eq!(
            risk(r"findstr /d:C:\Users\x\Documents;C:\Users\x\.ssh x a.txt"),
            UNV
        );
        assert_eq!(
            risk(r"findstr -d:C:\Users\x\Documents;C:\Users\x\.ssh x a.txt"),
            UNV
        );
        assert_eq!(risk(r"findstr /d:C:\Users\x\.ssh x a.txt"), PROT);
    }

    /// #70: letras pegadas en interruptores con valor (`/ig:`, `/if:`…).
    #[test]
    fn findstr_con_letras_pegadas_en_interruptores() {
        for line in [
            r"findstr /if:C:\Users\x\Documents\lista.txt x",
            r"findstr /sf:x C:\Users\x\Documents\a.txt",
            r"findstr /vig:C:\Users\x\Documents\p.txt x",
            r"findstr /f=C:\Users\x\Documents\lista.txt x",
            r"findstr /g=C:\Users\x\Documents\p.txt x",
        ] {
            assert_eq!(risk(line), UNV, "{line}");
        }
        assert_eq!(
            risk(r"findstr /ic:BEGIN C:\Users\x\.ssh\id_rsa"),
            PROT,
            "el operando es archivo, no texto del patrón"
        );
        assert_eq!(risk(r"findstr /s/c:KEY C:\Users\x\.ssh\id_rsa"), PROT);
        all(
            &[
                r"findstr /i/c:x C:\Users\x\.ssh\id_rsa",
                r"findstr /IC:x C:\Users\x\.ssh\id_rsa",
                r"findstr -ic:x C:\Users\x\.ssh\id_rsa",
                r"findstr -i/c:x C:\Users\x\.ssh\id_rsa",
            ],
            PROT,
        );
        all(
            &[
                r"findstr /IF:C:\Users\x\Documents\lista.txt x",
                r"findstr -if:C:\Users\x\Documents\lista.txt x",
            ],
            UNV,
        );
        assert_eq!(
            risk(r"findstr /ig:C:\Users\x\Documents\p.txt C:\Users\x\.ssh\id_rsa"),
            PROT
        );
        assert_eq!(
            risk(r"findstr /d:C:\Users\x\Documents x ..\.ssh\config"),
            PROT
        );
        assert_eq!(
            risk(r"findstr /sd:C:\Users\x\Documents x ..\.ssh\config"),
            PROT
        );
        assert_eq!(
            risk(r"findstr /c:a.b C:\Users\x\Documents\a.txt"),
            Risk::Allow
        );
        all(
            &[
                r"findstr -ib/d:.ssh . id_rsa",
                r"findstr -/d:.ssh x config",
                r"findstr -ib/d:.ssh x id_rsa",
                r"findstr -i-/d:.ssh . id_rsa",
                r"findstr -i-/d:.ssh x config",
                r"findstr /i-/d:.ssh x id_rsa",
                r"findstr -i--/d:.ssh x id_rsa",
            ],
            PROT,
        );
        assert_eq!(risk(r"findstr -ib/g:x a.txt"), UNV);
        assert_eq!(risk(r"findstr -in/f:x a.txt"), UNV);
        assert_eq!(risk(r"findstr -i-/g:x a.txt"), UNV);
        assert_eq!(risk(r"findstr -i-/f:x a.txt"), UNV);
        // La `s` de `.ssh` recorre (findstr real lee `-a\..\.ssh` como interruptores): falla cerrado.
        assert_eq!(risk(r"findstr -a\..\.ssh x"), PROT);
        // Un `/…` que es ruta y a la vez cadena de interruptores se mira también como ruta (#143).
        // Cualquier operando que empieza por dos separadores es una UNC (hash NTLM al host), con o sin recurso.
        all(
            &[
                r"findstr x //srv/x",
                r"findstr x //srv",
                r"findstr x //host-que-no-existe",
                r"findstr x /\srv\x",
                r"findstr x \/srv/x",
                r"findstr x \\srv\x",
            ],
            PROT,
        );
        // Escrito tal cual, `//d:.ssh` es una UNC con host `d:.ssh`: más estricto que PROT.
        denied(r"findstr x //d:.ssh");
        denied(r"findstr x /Users/x/AppData/Roaming/Dayana");
        denied(r"findstr x /Users/otro/Documentos");
        all(
            &[
                r"findstr x -a\..\.ssh\id_rsa",
                r"findstr /d-:.ssh x id_rsa",
                r"findstr -d-/d:.ssh x id_rsa",
                r"findstr -i-/s/d:.ssh x id_rsa",
            ],
            PROT,
        );
        assert_eq!(risk(r"findstr /i x a.txt"), Risk::Allow);
        assert_eq!(
            risk(r"findstr /in/g:C:\Users\x\.ssh\id_rsa x"),
            PROT,
            "/in/g: con ruta protegida"
        );
        assert_eq!(
            risk(r"findstr /in/f:C:\Users\x\.ssh\id_rsa x"),
            PROT,
            "/in/f: con ruta protegida"
        );
        assert_eq!(risk(r"findstr /in/g:x a.txt"), UNV);
        assert_eq!(risk(r"findstr /in/f:x a.txt"), UNV);
        assert_eq!(risk(r"findstr /1g:x a.txt"), UNV);
        assert_eq!(risk(r"findstr /1g:C:\Users\x\.ssh\id_rsa x"), PROT);
        assert_eq!(risk(r"findstr /1d:.ssh x id_rsa"), PROT);
        assert_eq!(risk(r"findstr -1f:x a.txt"), UNV);
        assert_eq!(risk(r"findstr /si/b KEY config"), PROT);
        assert_eq!(risk(r"findstr /s/i/b KEY config"), PROT);
        all(
            &[
                r"findstr /1s KEY config",
                r"findstr /s1 KEY config",
                r"findstr /1si KEY config",
                r"findstr /s/1i KEY config",
                r"findstr -1s KEY config",
                r"findstr /1sz KEY config",
                r"findstr /s1u KEY config",
                r"findstr /1sh KEY config",
                r"findstr /s2t KEY config",
                r"findstr -1sz KEY config",
            ],
            PROT,
        );
        // Letras ajenas con dígito y `s`: `findstr` las ignora y recorre; además la forma de ruta
        // `/Users2/x` se mira como ruta y sale de las carpetas permitidas: Deny, más estricto que PROT.
        denied(r"findstr /Users2/x y");
        assert_eq!(risk(r"findstr /2 x a.txt"), Risk::Allow);
        assert_eq!(risk(r"findstr -99 x a.txt"), Risk::Allow);
        all(
            &[
                r"findstr /c1:C:\Users\x\.ssh\id_rsa a.txt",
                r"findstr /1c:C:\Users\x\.ssh\id_rsa a.txt",
                r"findstr /1c:x C:\Users\x\.ssh\id_rsa",
                r"findstr /c1:x C:\Users\x\.ssh\id_rsa",
                r"findstr /c1:x .ssh\id_rsa",
            ],
            PROT,
        );
        assert_eq!(risk(r"findstr /c:1g:x a.txt"), Risk::Allow);
    }

    /// #70: en un interruptor de `findstr` cada letra cuenta sola y lo demás se ignora; `c`, `g`, `f` y
    /// `d` solo toman valor justo antes de `:`; con otra letra delante el valor se descarta.
    #[test]
    fn findstr_interruptor_cada_letra_cuenta_sola() {
        let mut bad = Vec::new();
        for (line, want) in [
            (r"findstr /s.z x *", PROT),
            (r"findstr /s_i hola *.txt", PROT),
            (r"findstr /.s KEY config", PROT),
            (r"findstr /_s x *", PROT),
            (r"findstr -s.z x *", PROT),
            (r"findstr -.s x *", PROT),
            (r"findstr /s.z x C:\Users\x\.ssh\id_rsa", PROT),
            (r"findstr /1s KEY config", PROT),
            (r"findstr /s1 KEY config", PROT),
            (r"findstr /1si KEY config", PROT),
            (r"findstr /s/1i KEY config", PROT),
            (r"findstr /1sz KEY config", PROT),
            (r"findstr -1sz KEY config", PROT),
            (r"findstr /Users2/x y", DENY),
            (r"findstr /cz:hola a.txt", Risk::Allow),
            (r"findstr /gz:pat.txt a.txt", Risk::Allow),
            (r"findstr /1cz:hola a.txt", Risk::Allow),
            (r"findstr -1gz:pat.txt a.txt", Risk::Allow),
            (r"findstr -g1z:pat.txt a.txt", Risk::Allow),
            (r"findstr -1dz:sub hola a.txt", Risk::Allow),
            (r"findstr /2 x a.txt", Risk::Allow),
            (r"findstr -99 x a.txt", Risk::Allow),
            (r"findstr /1g:x a.txt", UNV),
            (r"findstr -1f:x a.txt", UNV),
            (r"findstr /in/g:C:\Users\x\.ssh\id_rsa x", PROT),
            (r"findstr /1d:.ssh x id_rsa", PROT),
            (r"findstr /c1:x C:\Users\x\.ssh\id_rsa", PROT),
            (r"findstr /1c:x .ssh\id_rsa", PROT),
            (r"findstr /c:1g:x a.txt", Risk::Allow),
            // Cabeza con `/` y caracteres ajenos: se lee como interruptor Y como ruta.
            // `/s~/x`: solo letras de interruptor, no es ruta; recorre y nada más.
            (r"findstr /s~/x pat a.txt", PROT),
            (r"findstr /s.b/x x C:\Users\x\Documents", PROT),
            (r"findstr /i.b/x x C:\Users\x\Documents", Risk::Allow),
            // `/s.z/x`: recorre y además `z` lo vuelve ruta (fuera de lo permitido).
            (r"findstr /s.z/x pat a.txt", DENY),
            (r"findstr /in/g.:C:\Users\x\.ssh\id_rsa y", PROT),
            (r"findstr /in/g.:x a.txt", UNV),
            (r"findstr /cz:.ssh\id_rsa x a.txt", Risk::Allow),
            (r"findstr /c1:.ssh\id_rsa x a.txt", PROT),
            (r"findstr /gz:.ssh\id_rsa a.txt", Risk::Allow),
            (r"findstr /g:.ssh\id_rsa a.txt", PROT),
            (r"findstr /g.:.ssh\id_rsa a.txt", PROT),
            (r"findstr /s.z x C:\Users\x\Documents", PROT),
            (r"findstr /z.z x C:\Users\x\Documents", Risk::Allow),
            // Separador `=`, mayúsculas, valor vacío (el patrón sigue siendo `x`) y lista de carpetas.
            (r"findstr /c=x a.txt", Risk::Allow),
            (r"findstr /d=.ssh x id_rsa", PROT),
            (r"findstr /S x *", PROT),
            (r"findstr /D:.ssh x id_rsa", PROT),
            (r"findstr /G:x a.txt", UNV),
            (r"findstr /g: x a.txt", Risk::Allow),
            (r"findstr /d: x a.txt", Risk::Allow),
            (r"findstr /d:a;.ssh x id_rsa", UNV),
            (r"findstr -s/i x *", PROT),
            (r"findstr -i-/d:.ssh . id_rsa", PROT),
            // `\` en la cabeza es un carácter ajeno más (findstr real): la `s` recorre, sin `s` no.
            // (`*.txt` ya pide aprobación por el comodín: las filas con `a.txt` son las que separan.)
            (r"findstr /i\ hola a.txt", Risk::Allow),
            (r"findstr /i\x hola a.txt", Risk::Allow),
            (r"findstr /s\ hola a.txt", PROT),
            (r"findstr /s\ hola *.txt", PROT),
            (r"findstr -s\i hola a.txt", PROT),
            (r"findstr -s\i hola *.txt", PROT),
            (r"findstr /i\s hola a.txt", PROT),
            (r"findstr /i\s hola *.txt", PROT),
            (r"findstr /s\x hola a.txt", PROT),
            (r"findstr /s\x hola *.txt", PROT),
            (r"findstr /s\x KEY a.txt", PROT),
            (r"findstr /s\..\.ssh x a.txt", DENY),
            (r"findstr -a\..\.ssh x a.txt", PROT),
        ] {
            let got = risk(line);
            if got != want {
                bad.push(format!("{line}: salió {got:?}, se esperaba {want:?}"));
            }
        }
        assert!(bad.is_empty(), "{bad:#?}");
    }

    /// #70: la `s` de antes de `:`/`=` recorre desde el perfil; el valor nunca cuenta.
    #[test]
    fn findstr_con_s_pegada_a_un_interruptor_con_valor_recorre() {
        all(
            &[
                r"findstr /s/c:clave *.txt",
                r"findstr /sc:clave *.txt",
                r"findstr -sc:clave a.txt",
                r"findstr /S/C:clave a.txt",
                r"findstr /s/c:clave a.txt",
                r"findstr -s/c:clave a.txt",
                r"findstr /s/g:p.txt a.txt",
                r"findstr /s/f:x a.txt",
                r"findstr -sf:x a.txt",
            ],
            PROT,
        );
        assert_eq!(
            risk(r"findstr /sc:clave C:\Users\x\Documents\a.txt"),
            risk(r"findstr /s /c:clave C:\Users\x\Documents\a.txt")
        );
        all(
            &[
                r"findstr /c:s C:\Users\x\Documents\a.txt",
                r"findstr /c:a.b C:\Users\x\Documents\a.txt",
                r"findstr /c:s a.txt",
                r"findstr /c:/s a.txt",
                r"findstr /c:a/s a.txt",
                r"findstr -c:a/spin a.txt",
            ],
            Risk::Allow,
        );
    }

    /// #70: en `git` solo `-` es interruptor; `/x` es una ruta.
    #[test]
    fn en_git_un_operando_con_barra_inicial_es_una_ruta() {
        for line in [
            "git diff Music /Users",
            "git diff Music /",
            "git diff -- Music /Users",
            "git diff Music /ProgramData",
            "git diff Music C:/Users",
        ] {
            assert_ne!(risk(line), Risk::Allow, "{line}");
        }
        // `/x` es `x` en la raíz de la unidad del perfil.
        let ops = super::path_args("git", &["diff", "/Users"], r"C:\Users\x", false);
        assert!(ops.iter().any(|o| o.path == "C:/Users"));
        assert_eq!(risk("git diff /Users/x/Documents/proy"), Risk::Allow);
    }

    /// #70: `/d:` añade una base a los operandos relativos; el perfil se sigue mirando.
    #[test]
    fn findstr_d_no_quita_el_perfil_como_base() {
        all(
            &[
                r"findstr x /d:Documents .ssh\config",
                r"findstr /d=Documents x .aws\credentials",
                r"findstr /d:Documents x ..\.ssh\config",
                r"findstr /d:.ssh /d:Documents x config",
                r"findstr x config /d:.ssh",
            ],
            PROT,
        );
        assert_eq!(risk(r"findstr /d:Documents x a.txt"), Risk::Allow);
    }

    /// #70: una `s` en una cadena de interruptores con tramos de varias letras también recorre.
    #[test]
    fn findstr_con_cadena_de_interruptores_sin_valor_recorre() {
        all(
            &[
                r"findstr /si/b KEY config",
                r"findstr -s/i KEY credentials",
                r"findstr -si/b KEY config",
                r"findstr /is/b KEY config",
                r"findstr /s/i/b KEY config",
                r"findstr /i/s KEY config",
                r"findstr /b/s/i KEY config",
                r"findstr -si KEY config",
                r"findstr -S/I KEY config",
                r"findstr /s//i KEY config",
                r"findstr /c:KEY -s/i",
            ],
            PROT,
        );
        let ops = super::path_args(
            "findstr",
            &["x", "/Users/x/Documents/a.txt"],
            r"C:\Users\x",
            false,
        );
        assert!(ops.iter().any(|o| o.path == "/Users/x/Documents/a.txt"));
    }

    /// #70: `/f:` y `/g:` no permiten analizar el contenido; `/c:` no cambia.
    #[test]
    fn findstr_f_o_g_piden_confirmacion_salvo_deny() {
        assert_eq!(
            risk(r"findstr /f:C:\Users\x\Documents\lista.txt x a.txt"),
            UNV
        );
        assert_eq!(risk(r"findstr /F:C:\Users\x\Documents\lista.txt x"), UNV);
        assert_eq!(
            risk(r"findstr -g:C:\Users\x\Documents\patrones.txt x a.txt"),
            UNV
        );
        denied(r"findstr /g:C:\Users\x\AppData\Local\Dayana\secrets.bin x a.txt");
        assert_eq!(
            risk(r"findstr /g:C:\Users\x\.ssh\id_rsa x"),
            PROT,
            "/g: de ruta protegida sigue ganando a UnverifiedCommand"
        );
        assert_eq!(
            risk(r"findstr /c:x C:\Users\x\Documents\a.txt"),
            Risk::Allow
        );
        assert_eq!(risk(r"findstr /c:x .env"), PROT);
    }

    /// #70: `git log --show-signature` (y abreviaturas) puede lanzar `gpg`.
    #[test]
    fn git_log_show_signature_pide_confirmacion() {
        all(
            &[
                "git log --show-signature",
                "git log --show-sig",
                "git show --show-signature",
            ],
            UNV,
        );
        assert_eq!(risk("git log --oneline"), Risk::Allow);
    }

    /// #141: fuera de un repo, `git diff` con dos carpetas recorre el perfil; `--no-index` y `-a` también.
    #[test]
    fn git_diff_log_show_no_recorren_el_perfil_sin_aprobacion() {
        for line in [
            "git diff Music .",
            "git diff --no-index a b",
            "git diff --no-index Music .",
            "git diff -a",
            "git diff --no-index -a Music .",
            "git diff Music AppData\\Roaming",
            "git diff --no-index Music AppData\\Roaming",
            "git diff -- .",
            "git log -p -- .",
            "GIT DIFF Music .",
        ] {
            let got = risk(line);
            assert!(
                matches!(got, Risk::Confirm(_)),
                "{line}: se esperaba confirmación y salió {got:?}"
            );
            assert_ne!(got, Risk::Allow, "{line}");
        }
        all(
            &[
                "git status",
                "git diff --stat",
                "git log --oneline -5",
                r"git diff Documents\proy\a Documents\proy\b",
                r"git diff Documents\proy",
            ],
            Risk::Allow,
        );
        let ops = super::path_args("git", &["diff", "Music", "."], r"C:\Users\x", false);
        assert!(!ops.is_empty());
        assert!(ops.iter().all(|o| o.access == Access::Search));
    }

    #[test]
    fn tree_recorre() {
        assert_eq!(risk(r"tree /f C:\Users\x"), PROT);
        assert_eq!(risk(r"tree C:\Users\x\Documents"), Risk::Allow);
    }

    // 5. `writes` por exclusión.

    #[test]
    fn todo_programa_que_no_es_de_lectura_puede_escribir() {
        denied(r"curl -o C:\Users\x\AppData\Roaming\Dayana\config.toml https://x");
        assert_eq!(
            risk(r"foo C:\Users\x\AppData\Local\Dayana-models\m.bin"),
            PROT
        );
        // Leer ahí no pide nada.
        assert_eq!(
            risk(r"type C:\Users\x\AppData\Local\Dayana-models\m.bin"),
            Risk::Allow
        );
    }

    // 6. Interna con `/` a mitad de un operando.

    #[test]
    fn una_interna_con_barra_dentro_de_un_operando_no_es_libre() {
        let line = r"type C:\Users\x\.ssh\id_rsa/../..";
        assert!(matches!(risk(line), Risk::Confirm(_)), "{:?}", risk(line));
        assert_eq!(risk(r"type C:\Users\x\Documents/a.txt"), UNV);
        assert_eq!(risk("dir /s/b"), risk("dir /s"));
    }

    // 7. Herramientas recursivas.

    #[test]
    fn las_herramientas_de_busqueda_recorren_y_sin_ruta_parten_del_perfil() {
        for tool in ["rg", "grep", "egrep", "fgrep", "fd", "ag", "ack", "du"] {
            assert_eq!(risk(&format!(r"{tool} token C:\Users\x")), PROT, "{tool}");
            assert_eq!(risk(&format!("{tool} token")), PROT, "{tool} sin ruta");
            assert_eq!(
                risk(&format!(r"{tool} token C:\Users\x\Documents")),
                Risk::Allow,
                "{tool} en Documents"
            );
        }
    }

    // 8. Más nombres en las tablas.

    #[test]
    fn mas_nombres_de_ejecutores_red_y_ajustes_no_se_analizan() {
        for p in [
            // Intérpretes, compiladores y editores.
            "pyw", "uv", "uvx", "pipx", "bunx", "tsx", "corepack", "rustc", "gcc", "cl", "cmake",
            "mvn", "gradle", "lua", "rscript", "julia", "code",
        ] {
            assert_eq!(risk(p), UNV, "{p}");
            assert_eq!(risk(&format!("{p} x")), UNV, "{p} x");
            assert_eq!(risk(&format!("{}.exe x", p.to_uppercase())), UNV, "{p}.EXE");
        }
    }

    #[test]
    fn mas_nombres_de_red_y_lanzadores_no_se_analizan() {
        for p in [
            "nslookup",
            "tracert",
            "pathping",
            "ping",
            "winrm",
            "mstsc",
            "msedge",
            "chrome",
            "firefox",
            "presentationhost",
            "scriptrunner",
            "vaultcmd",
        ] {
            assert_eq!(risk(p), UNV, "{p}");
            assert_eq!(risk(&format!("{p} x")), UNV, "{p} x");
            assert_eq!(risk(&format!("{}.exe x", p.to_uppercase())), UNV, "{p}.EXE");
        }
    }

    #[test]
    fn mas_ajustes_y_persistencia_no_se_analizan() {
        for p in [
            "fodhelper",
            "computerdefaults",
            "eventvwr",
            "sdclt",
            "wsreset",
            "msdt",
            "mmc",
            "control",
            "sdbinst",
            "cleanmgr",
            "subst",
        ] {
            assert_eq!(risk(p), UNV, "{p}");
            assert_eq!(risk(&format!("{p} x")), UNV, "{p} x");
            assert_eq!(risk(&format!("{}.exe x", p.to_uppercase())), UNV, "{p}.EXE");
        }
    }

    // 9. `RunPlan::External` solo vale si es el programa de la línea.

    #[test]
    fn una_imagen_sin_unidad_o_de_otro_programa_no_se_fia() {
        let r = FakeResolver::identity();
        let ext = |abs: &str| RunPlan::External { abs: abs.into() };
        assert_eq!(
            risk_plan("type x", &ext(r"C:\Windows\System32\foo.exe"), &r),
            UNV
        );
        assert_eq!(risk_plan("foo x", &ext("foo.exe"), &r), UNV);
        assert_eq!(risk_plan("foo x", &ext(r"\foo.exe"), &r), UNV);
        assert_eq!(
            risk_plan("foo x", &ext(r"C:\Windows\System32\foo.exe"), &r),
            Risk::Allow
        );
    }

    // 13. Valores de interruptores y `-C`.

    #[test]
    fn el_valor_de_un_interruptor_de_un_programa_que_recorre_se_mira_como_busqueda() {
        assert_eq!(risk(r"foo -r --in=C:\Users\x"), PROT);
        assert_eq!(risk(r"foo /s /in:C:\Users\x"), PROT);
        assert_eq!(risk(r"foo --in=C:\Users\x"), Risk::Allow);
    }

    #[test]
    fn cambiar_de_carpeta_con_c_o_directory_nunca_es_allow() {
        for line in [
            r"tar -cf o.tar --directory=C:\Users\x\AppData\Roaming gcloud",
            r"tar -C C:\Users\x\AppData\Roaming -cf o.tar gcloud",
            r"7z a o.7z -C C:\Users\x",
            r"git -C C:\Users\x log",
            r"git --directory=C:\Users\x log",
        ] {
            assert_ne!(risk(line), Risk::Allow, "{line}");
        }
    }

    /// #70: LOLBins y alias que debían dar `UnverifiedCommand`.
    #[test]
    fn aliases_y_lolbins_de_la_tanda_70_dan_unv() {
        for line in [
            "net1 user x",
            "diantz x y",
            "finger x@host",
            "scalar clone x",
        ] {
            assert_eq!(risk(line), UNV, "{line}");
        }
    }

    /// #70: `where carpeta:patrón` y variables de entorno en la sintaxis de búsqueda.
    #[test]
    fn where_carpeta_patron_y_env_de_la_tanda_70() {
        assert_eq!(risk(r"where /r C:\Users\x\.ssh *"), PROT);
        assert_eq!(risk(r"where C:\Users\x\.ssh:*"), PROT);
        assert_eq!(risk("where $USERPROFILE:*"), UNV);
        assert_eq!(risk("where $PATH:*"), UNV);
        assert_eq!(risk("where notepad"), Risk::Allow);
        assert_eq!(risk(r"where C:\Windows\System32\notepad.exe"), Risk::Allow);
    }

    /// #70: corchetes en pathspecs de git y pickaxe en `blame`.
    #[test]
    fn git_corchetes_y_blame_pickaxe_tanda_70() {
        assert_eq!(risk("git log -p -- .en[v]"), PROT);
        assert_eq!(risk("git diff -- .ss[h]"), PROT);
        assert_eq!(risk(r"git blame -SC:\Users\x\.ssh\id_rsa f.txt"), PROT);
        assert_eq!(risk("git blame f.txt"), Risk::Allow);
    }

    // ---- #144: restos del #70 y del #82 (todo se endurece) ----

    /// (1) `denied` con la línea completa por un `ctx` propio (otro perfil).
    fn risk_in(kf: &KnownFolders, paths: &Paths, line: &str) -> Risk {
        let resolver = FakeResolver::identity();
        let ctx = CommandCtx {
            kf,
            paths,
            resolver: &resolver,
        };
        classify_line(line, &plan_of(line, default_image(line).as_deref()), &ctx)
    }

    #[test]
    fn escribir_por_una_unc_del_propio_equipo_en_la_configuracion_de_dayana_se_niega() {
        let config = r"\\localhost\c$\Users\x\AppData\Roaming\Dayana\config.toml";
        for line in [
            format!(r"copy x {config}"),
            format!(r"move x {config}"),
            format!(r"del {config}"),
            r"copy x \\127.0.0.1\c$\Users\x\AppData\Roaming\Dayana\config.toml".to_string(),
            r"copy x //localhost/c$/Users/x/AppData/Roaming/Dayana/config.toml".to_string(),
        ] {
            denied(&line);
        }
        // Leerla o escribir en otro servidor sigue pidiendo confirmación.
        assert_eq!(risk(&format!(r"type {config}")), PROT);
        assert_eq!(
            risk(r"copy x \\srv\c$\Users\x\AppData\Roaming\Dayana\config.toml"),
            // `copy` ya pide `WriteFile`: `ProtectedPath` solo sustituye a `Allow`.
            Risk::Confirm(Reason::WriteFile)
        );
    }

    #[test]
    fn un_corchete_en_el_perfil_no_baja_un_comodin_intermedio_de_deny_a_confirmar() {
        // `[` y `]` son válidos en una carpeta de Windows, y `glob_match` los toma por comodín del
        // PATRÓN: la raíz de «nunca» con un `[` literal ya no casaba con su propio texto.
        let kf = KnownFolders::new(
            r"C:\Users\a[1]",
            r"C:\Users\a[1]\AppData\Roaming",
            r"C:\Users\a[1]\AppData\Local",
            r"C:\ProgramData",
            r"C:\Program Files",
            r"C:\Windows\System32",
        )
        .expect("carpetas válidas");
        let paths = Paths::resolve_windows(
            std::path::Path::new(r"C:\Users\a[1]"),
            std::path::Path::new(r"C:\Users\a[1]\AppData\Roaming"),
            std::path::Path::new(r"C:\Users\a[1]\AppData\Local"),
        );
        let mut bad = Vec::new();
        for line in [
            r"type C:\Users\a[1]\AppData\Local\Da*\secret?.bin",
            r"type C:\Users\a[1]\AppData\*\Dayana\secret?.bin",
            r"copy x C:\Users\a[1]\AppData\Ro*\Dayana\config.toml",
        ] {
            let got = risk_in(&kf, &paths, line);
            if !matches!(got, Risk::Deny(_)) {
                bad.push(format!("{line}: salió {got:?}"));
            }
        }
        assert!(bad.is_empty(), "{bad:#?}");
        // Lo que no toca lo de «nunca» sigue pidiendo confirmación, también con el `[`.
        assert_eq!(risk_in(&kf, &paths, r"type C:\Users\a[1]\Doc*\a.txt"), PROT);
    }

    #[test]
    fn tar_resuelve_sus_operandos_relativos_contra_la_carpeta_de_c() {
        // Sin `\gcloud` literal en la línea (lo atraparía el texto): solo la resolución contra `-C` lo ve.
        let mut bad = Vec::new();
        for line in [
            r"tar -C C:\Users\x\AppData\Roaming xf a.tar gcloud",
            r"tar -C AppData\Roaming xf a.tar gcloud",
            r"tar -C ..\x\AppData\Roaming xf a.tar gcloud",
            r"tar -CC:\Users\x\AppData\Roaming xf a.tar gcloud",
            r"tar --directory=C:\Users\x\AppData\Roaming xf a.tar gcloud",
            r"tar --directory C:\Users\x\AppData\Roaming xf a.tar gcloud",
            r"tar xf a.tar -C C:\Users\x\AppData\Roaming gcloud",
            // Un `-C` relativo cuenta desde el anterior.
            r"tar -C AppData -C Roaming xf a.tar gcloud",
            // Escribir en la configuración de Dayana (se extrae ahí).
            r"tar -C C:\Users\x\AppData\Roaming xf a.tar Dayana\config.toml",
        ] {
            let got = risk(line);
            if !matches!(got, Risk::Deny(_)) {
                bad.push(format!("{line}: salió {got:?}"));
            }
        }
        assert!(bad.is_empty(), "{bad:#?}");
        // Una carpeta de `-C` que no toca lo de «nunca» no cambia lo de hoy: no se analiza.
        for line in [
            r"tar -C C:\Users\x\Documents xf a.tar gcloud",
            r"tar -C Documents xf a.tar b.txt",
            r"tar --directory=C:\Users\x\Documents xf a.tar b.txt",
        ] {
            assert_eq!(risk(line), UNV, "{line}");
        }
    }

    // Se fija lo de hoy: sin `-C`, un relativo de `robocopy` es el del perfil, la carpeta de trabajo con
    // la que lo lanza `command_spec` (`wiring::el_comando_se_lanza_en_el_perfil…`). Si algún día cambia
    // la carpeta de trabajo, cambia también el resolutor de `absolute`.
    #[test]
    fn robocopy_con_relativos_se_resuelve_contra_el_perfil() {
        denied(r"robocopy x AppData\Roaming\Dayana\sub");
        denied(r"robocopy AppData\Roaming\Dayana x");
        assert_eq!(
            risk(r"robocopy Documents x"),
            Risk::Confirm(Reason::WriteFile)
        );
        assert_eq!(risk(r"robocopy x .ssh"), Risk::Confirm(Reason::WriteFile));
    }

    #[test]
    fn git_con_c_o_config_env_sobre_core_se_niega() {
        let mut bad = Vec::new();
        for line in [
            "git -c core.hooksPath=X log",
            "git -c core.pager=calc log",
            "git -ccore.pager=calc log",
            "git -c core.fsmonitor=calc status",
            "git -c CORE.HooksPath=X status",
            "git -c user.name=x -c core.editor=calc status",
            "git --config-env=core.pager=PAGER log",
            "git --config-env core.pager=PAGER log",
        ] {
            let got = risk(line);
            if !matches!(got, Risk::Deny(_)) {
                bad.push(format!("{line}: salió {got:?}"));
            }
        }
        assert!(bad.is_empty(), "{bad:#?}");
    }

    #[test]
    fn git_con_c_sobre_otras_claves_sigue_sin_analizarse() {
        for line in [
            "git -c user.name=x log",
            "git -c color.ui=always status",
            "git -ccolor.ui=never log",
            "git -c corex.y=1 log",
        ] {
            assert_eq!(risk(line), UNV, "{line}");
        }
    }
}
