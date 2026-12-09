//! Rutas protegidas de Windows y normalización (W-07a; ADR-68, A8, A9 y M2). Pura: sin disco ni
//! variables de entorno; las carpetas conocidas y la ruta final llegan ya resueltas.
//!
//! - **Antes de resolver (por texto):** se rechazan `\\?\`, `\\.\` y `\??\`, la ruta relativa o
//!   relativa a unidad (`C:foo`), los flujos (`:`), el punto o el espacio final y los nombres
//!   reservados (`CON.txt`, `COM¹`, `LPT²`). Una UNC (`\\srv\…`) pide confirmación SIN resolver: abrirla
//!   conecta por SMB y filtra el hash NTLM.
//! - **Después (con la ruta final):** se compara sin distinguir mayúsculas, como
//!   `CompareStringOrdinal(…, TRUE)`.
//! - `secrets.bin` y `%APPDATA%\gcloud`: `Never` siempre, también con aprobación; en una UNC (también
//!   hacia el propio equipo: `\\localhost\c$\…`), cualquier componente `secrets.bin` o `gcloud`.
//! - Un enlace duro (`links > 1`) en CUALQUIER archivo pide confirmación para cualquier acceso: el
//!   nombre abierto no dice adónde apunta el otro nombre, y la DACL de ADR-67 solo cubre lo de Dayana,
//!   no `.ssh` ni `gcloud`. Lo que toca `WIN_NEVER` por su ruta sigue siendo `Never`.
//! - Una ruta final rara (vacía, sin unidad, `\\?\C:\…`, UNC) no se da por buena: se normaliza o se pregunta.
//! - Una ruta que aún no existe (el resolutor da `NotFound`) se clasifica por su carpeta padre resuelta;
//!   si es porque un enlace lleva a algo que no existe, por ese destino, y nunca es `Free` (#129).
//! - Al leer piden confirmación TODAS las rutas de lectura sensible de Linux (`CONFIRM_READ`, y `NEVER`
//!   es `Never`) bajo el perfil (`.claude.json`, `.vault-token`, `.cargo\credentials.toml`, los
//!   historiales de shell…), más sus equivalentes propios de Windows (`WIN_CONFIRM_READ`). Decidido por
//!   el mantenedor el 2026-12-09 (#137).
//! - Al escribir también piden confirmación lo que Linux protege (`CONFIRM_WRITE`, hooks de git y
//!   configuraciones de agentes) y, en lo que una acción cambia, los antepasados ([`takes_protected`]).
//! - Si una raíz de `Paths` no tiene unidad, todo pide confirmación (fallo cerrado).
//! - Antes de abrir, el resolutor real mira los enlaces y uniones sin seguirlos ([`check_links`]): si
//!   alguno lleva a la red o fuera de un disco con letra, es `Never` (#115).

use super::components;
use crate::policy::paths::{
    Access, CONFIRM_READ, CONFIRM_WRITE, NEVER, Protection, in_agent_config, in_git_hooks,
};
use dayana_common::paths::Paths;
use std::io;
use std::path::{Path, PathBuf};

/// Las carpetas conocidas de Windows, YA resueltas (`SHGetKnownFolderPath`, W-04); nunca salen de
/// variables de entorno (A8). Cada una lleva unidad (`X:\…`), no es UNC y no acaba en `\`: lo valida
/// [`KnownFolders::new`], y los campos son privados para que no se salte.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownFolders {
    /// `%USERPROFILE%`.
    profile: String,
    /// `%APPDATA%` (`RoamingAppData`).
    roaming_app_data: String,
    /// `%LOCALAPPDATA%` (`LocalAppData`).
    local_app_data: String,
    /// `%ProgramData%`.
    program_data: String,
    /// `%ProgramFiles%`.
    program_files: String,
    /// `C:\Windows\System32` (`GetSystemDirectoryW`).
    system32: String,
    /// `Documents`: por defecto `<profile>\Documents`; con OneDrive va redirigida ([`Self::with_documents`]).
    documents: String,
}

impl KnownFolders {
    /// Valida cada carpeta: con unidad, ni UNC ni relativa, sin `\` ni `/` al final y sin `.` ni `..`. Una vacía o rara
    /// daría una raíz protegida que no protege nada.
    pub fn new(
        profile: &str,
        roaming_app_data: &str,
        local_app_data: &str,
        program_data: &str,
        program_files: &str,
        system32: &str,
    ) -> io::Result<Self> {
        for (what, dir) in [
            ("profile", profile),
            ("roaming_app_data", roaming_app_data),
            ("local_app_data", local_app_data),
            ("program_data", program_data),
            ("program_files", program_files),
            ("system32", system32),
        ] {
            check_folder(what, dir)?;
        }
        Ok(Self {
            documents: format!(r"{profile}\Documents"),
            profile: profile.to_string(),
            roaming_app_data: roaming_app_data.to_string(),
            local_app_data: local_app_data.to_string(),
            program_data: program_data.to_string(),
            program_files: program_files.to_string(),
            system32: system32.to_string(),
        })
    }

    /// La carpeta Documentos real (`FOLDERID_Documents`), si no es `<profile>\Documents`: con OneDrive
    /// los módulos y perfiles de PowerShell viven ahí. Se valida igual que las demás.
    pub fn with_documents(mut self, documents: &str) -> io::Result<Self> {
        check_folder("documents", documents)?;
        self.documents = documents.to_string();
        Ok(self)
    }

    /// `%USERPROFILE%`: contra él se resuelve lo relativo.
    pub fn profile(&self) -> &str {
        &self.profile
    }

    /// `C:\Windows\System32` (`GetSystemDirectoryW`): donde está el `cmd.exe` de las órdenes internas.
    pub fn system32(&self) -> &str {
        &self.system32
    }

    /// `%ProgramFiles%`: cuelga de ella `Git\cmd` en el PATH del sistema.
    pub fn program_files(&self) -> &str {
        &self.program_files
    }
}

/// Una carpeta conocida válida: con unidad, ni UNC ni relativa, sin barra final y sin `.` ni `..`.
fn check_folder(what: &str, dir: &str) -> io::Result<()> {
    // `.` y `..` harían que la raíz protegida apuntara a otra carpeta.
    let dotted = components(dir).iter().any(|c| matches!(*c, "." | ".."));
    if !has_drive(dir) || dir.ends_with(['\\', '/']) || dotted {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "carpeta conocida `{what}` inválida: sin unidad, con barra final o con `.`/`..`"
            ),
        ));
    }
    Ok(())
}

/// `p` es una letra de unidad, `:` y una barra (`C:\x`, `C:/x`).
pub(super) fn has_drive(p: &str) -> bool {
    matches!(p.as_bytes(), [l, b':', b'\\' | b'/', ..] if l.is_ascii_alphabetic())
}

/// De qué carpeta conocida cuelga una entrada de las tablas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Base {
    Profile,
    Roaming,
    Local,
    ProgramData,
    ProgramFiles,
    System32,
    /// La carpeta Documentos real, redirigida o no.
    Documents,
}

/// Resultado de abrir y normalizar una ruta (ADR-68 M2).
#[derive(Debug)]
pub struct Resolved {
    /// La ruta final: sin enlaces ni uniones, sin nombres 8.3 y sin el prefijo `\\?\`.
    pub final_path: String,
    /// `nNumberOfLinks` del archivo; 1 en una carpeta.
    pub links: u32,
    /// El *handle* con el que se abrió (`dayana_win32::open_final`, de SOLO LECTURA). Quien lee usa
    /// este *handle*, nunca vuelve a abrir por la ruta (TOCTOU). Los dobles de prueba ponen `None`; el
    /// adaptador real de W-07b pondrá el `File`.
    pub handle: Option<std::fs::File>,
}

/// Quien abre la ruta UNA vez y da su forma final. En las pruebas, un doble; en Windows, el adaptador
/// de `platform/windows` sobre `dayana_win32::open_final` (no es de W-07a).
pub trait PathResolver {
    fn resolve(&self, input: &str) -> io::Result<Resolved>;
}

/// No se leen ni se escriben nunca: `secrets.bin` y `%APPDATA%\gcloud` (ADR-68).
pub const WIN_NEVER: &[(Base, &str)] = &[
    (Base::Local, r"Dayana\secrets.bin"),
    (Base::Roaming, "gcloud"),
];

/// Piden confirmación para cualquier acceso, también leer (lista de ADR-68): lo propio de Windows. La lista
/// de Linux (`CONFIRM_READ`) se suma bajo el perfil con [`linux_under_profile`]. `Dayana-tmp` no está: sale
/// de `Paths::tmp_dir`, que puede no existir.
pub const WIN_CONFIRM_READ: &[(Base, &str)] = &[
    (Base::Profile, ".docker"),
    // Linux solo protege partes de `.claude`; en Windows entera.
    (Base::Profile, ".claude"),
    (Base::Profile, "_netrc"),
    (Base::Profile, "NTUSER.DAT"),
    (Base::Roaming, "Dayana"),
    (Base::Roaming, "GitHub CLI"),
    (Base::Roaming, "glab-cli"),
    (Base::Roaming, r"Microsoft\Credentials"),
    (Base::Roaming, r"Microsoft\Protect"),
    (Base::Roaming, r"Microsoft\Crypto"),
    (Base::Roaming, r"Microsoft\Vault"),
    (
        Base::Roaming,
        r"Microsoft\Windows\PowerShell\PSReadLine\ConsoleHost_history.txt",
    ),
    (Base::Roaming, "Bitwarden"),
    (Base::Roaming, "KeePass"),
    (Base::Roaming, "Slack"),
    (Base::Roaming, "discord"),
    (Base::Roaming, r"Microsoft\Teams"),
    (Base::Roaming, r"Mozilla\Firefox\Profiles"),
    (Base::Roaming, "Opera Software"),
    (Base::Roaming, "Thunderbird"),
    // Equivalentes de `.config/rclone`, `.terraformrc` y `.config/Code` (en Windows, `Code\User` guarda
    // los ajustes y las sesiones).
    (Base::Roaming, "rclone"),
    (Base::Roaming, "terraform.rc"),
    (Base::Roaming, r"Code\User"),
    (Base::Local, "Dayana"),
    (Base::Local, r"Microsoft\Credentials"),
    (Base::Local, r"Microsoft\Vault"),
    (Base::Local, r"Google\Chrome\User Data"),
    (Base::Local, r"Microsoft\Edge\User Data"),
    (Base::Local, "BraveSoftware"),
    (Base::Local, r"Vivaldi\User Data"),
    (Base::Local, r"Chromium\User Data"),
    (Base::ProgramData, r"Microsoft\Crypto"),
    // Perfiles Wi-Fi guardados, como `.config/NetworkManager`.
    (Base::ProgramData, r"Microsoft\Wlansvc"),
    (Base::System32, "config"),
];

/// Piden confirmación solo al escribir: las carpetas Startup, `%ProgramFiles%\Dayana`,
/// `LocalAppData\Dayana-models` y los equivalentes de Windows de lo que protege Linux (además de la
/// propia lista de Linux, `CONFIRM_WRITE`, bajo el perfil).
pub const WIN_CONFIRM_WRITE: &[(Base, &str)] = &[
    (
        Base::Roaming,
        r"Microsoft\Windows\Start Menu\Programs\Startup",
    ),
    (
        Base::ProgramData,
        r"Microsoft\Windows\Start Menu\Programs\StartUp",
    ),
    (Base::ProgramFiles, "Dayana"),
    (Base::Local, "Dayana-models"),
    // Accesos directos del menú Inicio y «Enviar a»: como `applications` y `nautilus/scripts`.
    (Base::Roaming, r"Microsoft\Windows\Start Menu"),
    (Base::ProgramData, r"Microsoft\Windows\Start Menu"),
    (Base::Roaming, r"Microsoft\Windows\SendTo"),
    // Programas en el PATH del usuario, como `.local/bin`.
    (Base::Local, r"Microsoft\WindowsApps"),
    // Configuración que se ejecuta al abrir PowerShell, Neovim, Vim, Emacs o Claude Code.
    // Con `Documents` redirigida (OneDrive) mandan las dos de `Base::Documents`; las de `Profile` se
    // quedan por si no lo está o se deshace la redirección.
    (Base::Profile, r"Documents\PowerShell"),
    (Base::Profile, r"Documents\WindowsPowerShell"),
    (Base::Documents, "PowerShell"),
    (Base::Documents, "WindowsPowerShell"),
    // Lo que se ejecuta al abrir una consola, el editor o un cliente MCP (paridad con `.local/bin` y
    // `.config/Code`): los `.cmd` globales de npm, Claude Desktop, Windows Terminal y VS Code. De Claude
    // Desktop, la carpeta entera: carga extensiones y servidores MCP de ella. Su versión MSIX
    // (`Packages\Claude_*`) va aparte, en `in_claude_package`.
    (Base::Roaming, "npm"),
    (Base::Roaming, "Claude"),
    (Base::Roaming, r"Code\User"),
    (Base::Local, r"Microsoft\Windows Terminal"),
    (Base::Profile, ".claude.json"),
    (Base::Profile, "_vimrc"),
    (Base::Profile, "vimfiles"),
    (Base::Local, "nvim"),
    (Base::Roaming, ".emacs"),
    (Base::Roaming, ".emacs.d"),
];

/// Patrones de nombre de archivo, en cualquier carpeta y sin distinguir mayúsculas: `*.kdbx`,
/// `*.pfx`, `*.p12`, `id_*`, `.env*`, `Local State`, `Login Data` y `Cookies`.
pub const WIN_NAME_PATTERNS: &[&str] = &[
    "*.kdbx",
    "*.pfx",
    "*.p12",
    "id_*",
    ".env*",
    "Local State",
    "Login Data",
    "Cookies",
];

/// Windows Terminal empaquetado: `Local\Packages\Microsoft.WindowsTerminal*_<id>\LocalState\settings.json`.
/// La carpeta del paquete lleva el identificador del editor, así que no entra en las tablas.
// shortcut: `Local\Packages` y la carpeta del paquete no cuentan como antepasado (`takes_protected`); añadirlo si
// mover el paquete entero resulta un riesgo real.
const TERMINAL_PACKAGE: &[&str] = &["microsoft.windowsterminal*"];

/// Los perfiles de PowerShell se ejecutan al abrir una consola: piden confirmación solo al escribir.
const WRITE_NAME_PATTERNS: &[&str] = &["profile.ps1", "*_profile.ps1"];

/// Una tabla de Linux (`CONFIRM_READ`, `NEVER`) bajo el perfil, con `\`: sin copiar la lista, para que
/// las dos plataformas no vuelvan a divergir (#137). Lo que no existe en Windows (`.var/app`) no
/// protege nada, pero tampoco molesta.
// shortcut: la papelera de Windows (`C:\$Recycle.Bin\<SID>`, una por unidad) no tiene equivalente de
// `.local/share/Trash`; añadirla si `fs.read` llega a poder listar la raíz de una unidad.
fn linux_under_profile<'a>(
    table: &'a [&'a str],
    kf: &'a KnownFolders,
) -> impl Iterator<Item = String> + 'a {
    table
        .iter()
        .map(|rel| format!(r"{}\{}", kf.profile, rel.replace('/', "\\")))
}

/// La carpeta de una [`Base`].
fn base_dir(base: Base, kf: &KnownFolders) -> &str {
    match base {
        Base::Profile => &kf.profile,
        Base::Roaming => &kf.roaming_app_data,
        Base::Local => &kf.local_app_data,
        Base::ProgramData => &kf.program_data,
        Base::ProgramFiles => &kf.program_files,
        Base::System32 => &kf.system32,
        Base::Documents => &kf.documents,
    }
}

/// `Paths` en Linux lleva `/` mezclados: la política trabaja con `\`.
pub(super) fn backslashed(p: &Path) -> String {
    p.to_string_lossy().replace('/', "\\")
}

/// Las raíces protegidas, como texto con `\`, sin tocar el disco ni el entorno: las tres tablas bajo
/// sus carpetas conocidas más las carpetas y el archivo de secretos de Dayana (`config_dir`,
/// `data_dir`, `models_dir`, `tmp_dir` y `secrets_file`). Las barras `/` de `Paths` se pasan a `\`.
pub fn protected_roots_windows(paths: &Paths, kf: &KnownFolders) -> Vec<String> {
    WIN_NEVER
        .iter()
        .chain(WIN_CONFIRM_READ)
        .chain(WIN_CONFIRM_WRITE)
        .map(|(base, rel)| format!(r"{}\{rel}", base_dir(*base, kf)))
        .chain(linux_under_profile(&CONFIRM_READ, kf))
        .chain(linux_under_profile(&NEVER, kf))
        .chain(
            [
                &paths.config_dir,
                &paths.data_dir,
                &paths.models_dir,
                &paths.secrets_file,
            ]
            .into_iter()
            .chain(paths.tmp_dir.as_ref())
            .map(|p| backslashed(p)),
        )
        .collect()
}

/// Las raíces de «nunca» como texto con `\`: `WIN_NEVER` y `secrets_file`; al escribir, también la
/// configuración de Dayana (ADR-43). Para comparar un comodín intermedio, sin tocar el disco.
pub(super) fn never_roots_windows(paths: &Paths, kf: &KnownFolders, write: bool) -> Vec<String> {
    let mut roots: Vec<String> = WIN_NEVER
        .iter()
        .map(|(base, rel)| format!(r"{}\{rel}", base_dir(*base, kf)))
        .collect();
    roots.extend(linux_under_profile(&NEVER, kf));
    roots.push(backslashed(&paths.secrets_file));
    if write {
        roots.extend([&paths.config_dir, &paths.config_file].map(|p| backslashed(p)));
    }
    roots
}

/// `input` (como se escribió, o su ruta final: sin 8.3 ni uniones) es una raíz de «nunca» al escribir
/// o un antepasado suyo, por componentes enteros y sin distinguir mayúsculas: quitarla de su sitio se
/// la llevaría. Lo que [`text_check`] ya rechaza o desvía no se abre aquí: lo decide quien llama.
pub(super) fn takes_never(
    input: &str,
    kf: &KnownFolders,
    paths: &Paths,
    resolver: &dyn PathResolver,
) -> bool {
    let roots: Vec<Vec<String>> = never_roots_windows(paths, kf, true)
        .iter()
        .map(|r| norm(r))
        .collect();
    at_or_above(input, &roots, resolver)
}

/// Como [`takes_never`] con TODAS las raíces protegidas: crear, mover o copiar encima de un antepasado
/// toca lo que cuelga de él (#129). Solo para lo que una acción cambia, no en `protection_windows`: la
/// ejecución mira con `Write` la carpeta padre, como en Linux. Sin raíces, `false`: ya se pregunta todo.
pub(super) fn takes_protected(
    input: &str,
    kf: &KnownFolders,
    paths: &Paths,
    resolver: &dyn PathResolver,
) -> bool {
    Roots::new(kf, paths).is_some_and(|r| {
        let all = [r.never, r.config, r.read, r.write].concat();
        at_or_above(input, &all, resolver)
    })
}

fn at_or_above(input: &str, roots: &[Vec<String>], resolver: &dyn PathResolver) -> bool {
    if text_check(input).is_some() {
        return false;
    }
    let above = |path: &str| {
        let comps = norm(path);
        !comps.is_empty() && roots.iter().any(|r| r.starts_with(&comps))
    };
    if above(input) {
        return true;
    }
    let real = |r: Resolved| above(r.final_path.strip_prefix(r"\\?\").unwrap_or(&r.final_path));
    match resolver.resolve(input) {
        Ok(r) => real(r),
        Err(e) => match dangling_target(&e) {
            Some(target) => above(target),
            None if e.kind() == io::ErrorKind::NotFound => {
                with_resolved_parent(input, resolver).is_some_and(real)
            }
            // Sin ruta final queda lo escrito; `path_risk` ya no la da por libre.
            None => {
                tracing::debug!(kind = ?e.kind(), "ruta sin forma final que comparar");
                false
            }
        },
    }
}

/// Una raíz o una ruta: sus componentes en minúsculas, con `.` y `..` quitados como texto.
// shortcut: minúsculas de Unicode; NTFS usa su propia tabla ($UpCase), no la de Unicode. Usar
// CompareStringOrdinal en el adaptador real si aparece un caso.
pub(crate) fn norm(path: &str) -> Vec<String> {
    lexical_parts(path)
        .into_iter()
        .map(str::to_lowercase)
        .collect()
}

/// Los componentes de `path` con `.` y `..` quitados como texto.
fn lexical_parts(path: &str) -> Vec<&str> {
    let mut out: Vec<&str> = Vec::new();
    for c in components(path) {
        match c {
            "." => {}
            // No se sube por encima de la unidad.
            ".." => {
                if out.len() > 1 {
                    out.pop();
                }
            }
            c => out.push(c),
        }
    }
    out
}

/// Las raíces de las tablas ya normalizadas, por clase.
struct Roots {
    never: Vec<Vec<String>>,
    /// La configuración de Dayana: tampoco se escribe nunca (ADR-43).
    config: Vec<Vec<String>>,
    read: Vec<Vec<String>>,
    write: Vec<Vec<String>>,
    /// `Local\Packages`, para los paquetes de Windows Terminal.
    packages: Vec<String>,
}

impl Roots {
    /// `None` si alguna ruta de Dayana no lleva unidad (vacía, relativa…): sus raíces no protegerían
    /// nada, y quien llama pregunta por todo.
    fn new(kf: &KnownFolders, paths: &Paths) -> Option<Self> {
        let own = [
            &paths.config_dir,
            &paths.config_file,
            &paths.data_dir,
            &paths.models_dir,
            &paths.secrets_file,
        ];
        if let Some(bad) = own
            .into_iter()
            .chain(paths.tmp_dir.as_ref())
            .find(|p| !has_drive(&backslashed(p)))
        {
            tracing::warn!(root = ?bad, "una ruta de Dayana no tiene unidad: la política pregunta por todo");
            return None;
        }
        let table = |t: &[(Base, &str)]| -> Vec<Vec<String>> {
            t.iter()
                .map(|(base, rel)| norm(&format!(r"{}\{rel}", base_dir(*base, kf))))
                .collect()
        };
        let dir = |p: &Path| norm(&backslashed(p));
        let mut never = table(WIN_NEVER);
        never.extend(linux_under_profile(&NEVER, kf).map(|r| norm(&r)));
        never.push(dir(&paths.secrets_file));
        let mut read = table(WIN_CONFIRM_READ);
        read.extend(linux_under_profile(&CONFIRM_READ, kf).map(|r| norm(&r)));
        read.extend([&paths.config_dir, &paths.data_dir].map(|p| dir(p)));
        read.extend(paths.tmp_dir.as_deref().map(dir));
        let mut write = table(WIN_CONFIRM_WRITE);
        write.push(dir(&paths.models_dir));
        write.extend(
            CONFIRM_WRITE
                .iter()
                .map(|rel| norm(&format!(r"{}\{rel}", kf.profile))),
        );
        Some(Roots {
            never,
            config: vec![dir(&paths.config_dir), dir(&paths.config_file)],
            read,
            write,
            packages: norm(&format!(r"{}\Packages", kf.local_app_data)),
        })
    }
}

/// `comps` está dentro de alguna de `roots` (o es ella).
fn under(comps: &[String], roots: &[Vec<String>]) -> bool {
    roots.iter().any(|r| !r.is_empty() && comps.starts_with(r))
}

/// `name` (en minúsculas) casa con algún patrón: `*sufijo`, `prefijo*` o el nombre exacto.
pub(super) fn name_matches(name: &str, patterns: &[&str]) -> bool {
    patterns.iter().any(|p| {
        let p = p.to_lowercase();
        match p.split_once('*') {
            Some((pre, suf)) => {
                name.len() >= pre.len() + suf.len() && name.starts_with(pre) && name.ends_with(suf)
            }
            None => name == p,
        }
    })
}

/// Los hooks de git, las configuraciones de agentes y la `.vscode` (`tasks.json`, `settings.json`…) de
/// cualquier carpeta: los predicados de Linux sobre los componentes ya normalizados (en minúsculas y
/// sin la unidad). La `.vscode` entera, como `.claude`: moverla trae sus `tasks.json`.
fn runs_on_its_own(comps: &[String]) -> bool {
    let below: PathBuf = comps.iter().skip(1).collect();
    in_git_hooks(&below) || in_agent_config(&below) || comps.iter().any(|c| c == ".vscode")
}

/// Dentro de la carpeta de un paquete de Windows Terminal (`packages` = `Local\Packages`, normalizada).
fn in_terminal_package(comps: &[String], packages: &[String]) -> bool {
    comps.starts_with(packages)
        && comps
            .get(packages.len())
            .is_some_and(|c| name_matches(c, TERMINAL_PACKAGE))
}

/// Dentro de la carpeta de datos de Claude Desktop empaquetado:
/// `Local\Packages\Claude_<id>\LocalCache\Roaming\Claude` (la copia de `%APPDATA%\Claude` del MSIX).
fn in_claude_package(comps: &[String], packages: &[String]) -> bool {
    comps.starts_with(packages)
        && comps
            .get(packages.len())
            .is_some_and(|c| name_matches(c, &["claude_*"]))
        && comps
            .get(packages.len() + 1..packages.len() + 4)
            .is_some_and(|rest| rest == ["localcache", "roaming", "claude"])
}

/// La protección de UNA ruta ya final, sin mirar su texto de entrada.
fn classify(path: &str, access: Access, links: u32, roots: &Roots) -> Protection {
    let comps = norm(path);
    if under(&comps, &roots.never) || (access == Access::Write && under(&comps, &roots.config)) {
        return Protection::Never;
    }
    let name = comps.last().map_or("", String::as_str);
    let hit = under(&comps, &roots.read)
        || name_matches(name, WIN_NAME_PATTERNS)
        // Otro nombre del mismo archivo puede apuntar a `.ssh` o a `gcloud`, y la DACL de ADR-67 solo
        // cubre lo de Dayana: un archivo con varios enlaces siempre se pregunta.
        || links > 1
        || match access {
            Access::Read => false,
            Access::Write => {
                under(&comps, &roots.write)
                    || name_matches(name, WRITE_NAME_PATTERNS)
                    || runs_on_its_own(&comps)
                    || in_terminal_package(&comps, &roots.packages)
                    || in_claude_package(&comps, &roots.packages)
            }
            // Recorrer un antepasado acaba leyendo lo protegido que cuelga de él.
            Access::Search => {
                !comps.is_empty()
                    && roots
                        .read
                        .iter()
                        .chain(&roots.never)
                        .any(|r| r.starts_with(&comps))
            }
        };
    if hit {
        Protection::Confirm
    } else {
        Protection::Free
    }
}

fn rank(p: Protection) -> u8 {
    match p {
        Protection::Free => 0,
        Protection::Confirm => 1,
        Protection::Never => 2,
    }
}

pub(super) fn worst(a: Protection, b: Protection) -> Protection {
    if rank(b) > rank(a) { b } else { a }
}

/// Una UNC no se abre, así que no se sabe adónde lleva (`\\localhost\c$\…` es el propio equipo): con un
/// componente `secrets.bin` o `gcloud` es `Never`; escribir en un componente `Dayana` del propio equipo
/// (`localhost` o `127.0.0.1`) también (ADR-43: la configuración y los datos de Dayana); si no, se pregunta.
fn unc_protection(unc: &str, access: Access) -> Protection {
    let comps = components(unc);
    let named = |n: &str| comps.iter().any(|c| c.eq_ignore_ascii_case(n));
    // `\\?\UNC\host\…` lleva el servidor tras `?` y `UNC`.
    let host = match comps.as_slice() {
        ["?", u, host, ..] if u.eq_ignore_ascii_case("UNC") => Some(*host),
        [host, ..] => Some(*host),
        [] => None,
    };
    // shortcut: el nombre real del equipo (`\\PC\c$\…`) no se reconoce como propio, así que se pregunta; mejorar leyendo el nombre del equipo.
    let own = host.is_some_and(|h| h.eq_ignore_ascii_case("localhost") || h == "127.0.0.1");
    if named("secrets.bin")
        || named("gcloud")
        || (access == Access::Write && own && named("dayana"))
    {
        Protection::Never
    } else {
        Protection::Confirm
    }
}

/// Lo que se ve en el TEXTO de la entrada, antes de abrir nada (M2): un rechazo es `Never`, una UNC
/// pide confirmación (abrirla conecta por SMB y filtra NTLM; `Never` si nombra `secrets.bin` o
/// `gcloud`) y el resto sigue (`None`).
pub(crate) fn text_check(input: &str) -> Option<Protection> {
    text_check_for(input, Access::Read)
}

/// [`text_check`] sabiendo el acceso: escribir en la configuración de Dayana por una UNC del propio equipo es `Never`.
pub(crate) fn text_check_for(input: &str, access: Access) -> Option<Protection> {
    let t = input.replace('/', "\\");
    if [r"\\?\", r"\\.\", r"\??\"].iter().any(|p| t.starts_with(p)) {
        return Some(Protection::Never);
    }
    let unc = t.starts_with(r"\\");
    let rest = match t.as_bytes() {
        [letter, b':', b'\\', ..] if letter.is_ascii_alphabetic() => &t[2..],
        _ if unc => &t[2..],
        // Vacía, relativa (`foo\x`), de la unidad actual (`\foo`) o relativa a unidad (`C:foo`).
        _ => return Some(Protection::Never),
    };
    // Cualquier `:` después de la unidad es un flujo alternativo.
    let bad = rest.contains(':')
        || components(rest)
            .iter()
            .any(|c| *c != "." && *c != ".." && (c.ends_with(['.', ' ']) || is_reserved_name(c)));
    if bad {
        Some(Protection::Never)
    } else if unc {
        Some(unc_protection(&t, access))
    } else {
        None
    }
}

/// La protección de la ruta final que dio el resolutor. Fallo cerrado ante una forma rara: `\\?\X:\…`
/// pierde el prefijo y se clasifica; una UNC (`\\?\UNC\…` y demás `\\`) sigue la regla de las UNC; vacía
/// o sin unidad, `Confirm`.
fn final_protection(final_path: &str, access: Access, links: u32, roots: &Roots) -> Protection {
    let t = final_path.replace('/', "\\");
    let t = match t.strip_prefix(r"\\?\") {
        Some(rest) if has_drive(rest) => rest,
        _ => &t,
    };
    if has_drive(t) {
        classify(t, access, links, roots)
    } else if t.starts_with(r"\\") {
        unc_protection(t, access)
    } else {
        Protection::Confirm
    }
}

/// Protección de `input` para ese acceso, con la ruta final que dio el resolutor.
///
/// Mira primero el TEXTO de `input` (ver el módulo): rechazos (`Never`) y UNC (`Confirm`). Después
/// compara la entrada y `resolved.final_path`, y gana la peor. Con `Access::Search`, un antepasado de
/// una raíz de lectura o de `WIN_NEVER` también pide confirmación (la regla del antepasado de `type`,
/// `dir /s`, `findstr /s` y `where /r`). Escribir en la configuración de Dayana es `Never` (ADR-43).
pub(crate) fn protection_windows(
    input: &str,
    resolved: &Resolved,
    access: Access,
    kf: &KnownFolders,
    paths: &Paths,
) -> Protection {
    if let Some(p) = text_check_for(input, access) {
        return p;
    }
    let Some(roots) = Roots::new(kf, paths) else {
        // Sin raíces se pregunta por todo, pero `secrets.bin` y `gcloud` siguen siendo `Never` por su nombre.
        return worst(
            unc_protection(input, access),
            unc_protection(&resolved.final_path, access),
        );
    };
    worst(
        classify(input, access, resolved.links, &roots),
        final_protection(&resolved.final_path, access, resolved.links, &roots),
    )
}

/// Para una ruta que no existe: la carpeta padre resuelta (UNA vez) con el nombre vuelto a añadir. Así
/// un archivo nuevo bajo una unión que lleva a `.ssh` se clasifica como lo que será. `None` si no hay
/// padre o no se resuelve (quien llama pregunta).
fn with_resolved_parent(input: &str, resolver: &dyn PathResolver) -> Option<Resolved> {
    let t = input.replace('/', "\\");
    let (dir, name) = t.trim_end_matches('\\').rsplit_once('\\')?;
    if name == "." || name == ".." {
        return None;
    }
    // `C:` es la unidad actual, no su raíz.
    let dir = if dir.ends_with(':') {
        format!(r"{dir}\")
    } else {
        dir.to_string()
    };
    match resolver.resolve(&dir) {
        Ok(parent) => Some(Resolved {
            final_path: format!(
                r"{}\{name}",
                parent.final_path.trim_end_matches(['\\', '/'])
            ),
            links: 1,
            handle: None,
        }),
        // Un padre que tampoco existe es lo normal al crear una ruta nueva: no es un aviso.
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            tracing::debug!(path = ?dir, "la carpeta padre tampoco existe");
            None
        }
        Err(e) => {
            tracing::warn!(path = ?dir, error = %e, "no se pudo resolver la carpeta padre");
            None
        }
    }
}

/// Un enlace o unión del camino lleva a la red o fuera de un disco con letra (#115).
#[derive(Debug, thiserror::Error)]
#[error("un enlace o unión del camino lleva a la red o fuera de un disco local; no se abre")]
struct LeadsOffDisk;

/// El error de un resolutor que no abre esa ruta por lo anterior: [`protection_via`] la da por `Never`.
pub fn leads_off_disk() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, LeadsOffDisk)
}

/// `e` es el de [`leads_off_disk`].
pub fn is_off_disk(e: &io::Error) -> bool {
    e.get_ref().is_some_and(|inner| inner.is::<LeadsOffDisk>())
}

/// Un enlace o unión del camino lleva a algo que no existe: crear ahí crearía el destino.
#[derive(Debug, thiserror::Error)]
#[error("un enlace o unión del camino lleva a algo que no existe")]
struct Dangling(String);

/// El destino, ya recorrido, si `e` es el de un enlace colgante de [`check_links`]. Su clase sigue
/// siendo `NotFound`.
fn dangling_target(e: &io::Error) -> Option<&str> {
    e.get_ref()
        .and_then(|inner| inner.downcast_ref::<Dangling>())
        .map(|d| d.0.as_str())
}

/// Enlaces que se siguen como mucho en una ruta.
const MAX_HOPS: u32 = 40;

/// Recorre `input` desde la unidad SIN seguir nada, antes de que nadie la abra: abrir un enlace hacia
/// una UNC conecta por SMB y filtra NTLM (#115). `link` mira un solo nivel: `Ok(None)` si no es un
/// enlace ni una unión y `Ok(Some(destino))` si lo es; el destino se sigue como texto. Un texto que
/// [`text_check`] rechaza, un destino que no es un disco con letra o un bucle dan [`leads_off_disk`].
/// Lo que no existe corta el recorrido: si es parte del destino de un enlace (colgante), con un error
/// `NotFound` que lleva la ruta recorrida; si no, `Ok`. Otro error de `link` se devuelve tal cual.
// shortcut: entre este recorrido y la apertura cabe un cambio del enlace (TOCTOU); cerrarlo abriendo
// nivel a nivel con `NtCreateFile` en `dayana-win32` si el modelo llega a poder crear enlaces.
// shortcut: un destino `\carpeta` de la raíz de la unidad o un volumen montado (`\\?\Volume{…}`) también
// se niegan (no se distinguen con certeza de `\Device\Mup`); admitirlos si estorban.
pub fn check_links(
    input: &str,
    link: &dyn Fn(&str) -> io::Result<Option<String>>,
) -> io::Result<()> {
    let mut path = input.replace('/', "\\");
    // Cuántos componentes del final no salen del destino de ningún enlace; `None`: sin enlaces.
    let mut tail: Option<usize> = None;
    for _ in 0..MAX_HOPS {
        if text_check(&path).is_some() {
            return Err(leads_off_disk());
        }
        // `.` y `..` se quitan como texto, como hace Win32 antes de abrir.
        let parts = lexical_parts(&path);
        let Some((drive, below)) = parts.split_first() else {
            return Err(leads_off_disk());
        };
        let mut level = (*drive).to_owned();
        let mut next = None;
        for (i, part) in below.iter().enumerate() {
            let parent = level.clone();
            level = format!(r"{level}\{part}");
            match link(&level) {
                Ok(None) => {}
                Ok(Some(target)) => {
                    let rest = &below[i + 1..];
                    tail = Some(tail.map_or(rest.len(), |t| t.min(rest.len())));
                    next = Some(redirect(&parent, &target, rest)?);
                    break;
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    return match tail {
                        Some(t) if i + t < below.len() => {
                            Err(io::Error::new(io::ErrorKind::NotFound, Dangling(path)))
                        }
                        _ => Ok(()),
                    };
                }
                Err(e) => return Err(e),
            }
        }
        match next {
            Some(followed) => path = followed,
            None => return Ok(()),
        }
    }
    Err(leads_off_disk())
}

/// La ruta tras seguir como texto un enlace de la carpeta `parent` hacia `target`, con `rest` detrás.
fn redirect(parent: &str, target: &str, rest: &[&str]) -> io::Result<String> {
    let t = target.replace('/', "\\");
    let base = match t.strip_prefix(r"\\?\") {
        Some(local) if has_drive(local) => local.to_owned(),
        _ if has_drive(&t) => t,
        // UNC, volumen, dispositivo, `\…` (también `\Device\Mup\…`) o vacío.
        _ if t.is_empty() || t.starts_with('\\') => return Err(leads_off_disk()),
        _ => format!(r"{parent}\{t}"),
    };
    let mut out = base.trim_end_matches('\\').to_owned();
    for part in rest {
        out.push('\\');
        out.push_str(part);
    }
    // `D:` solo es la carpeta actual de la unidad: su raíz.
    if out.ends_with(':') {
        out.push('\\');
    }
    Ok(out)
}

/// El camino completo: primero el texto, que decide SIN resolver (una UNC o una entrada rechazada no
/// llegan al resolutor); después `resolver`, y `protection_windows` con lo que devuelva. Si el
/// resolutor falla, `Confirm` (falla cerrado): sin saber adónde lleva, nunca `Free`. Si la ruta no
/// existe (`NotFound`), se resuelve su carpeta padre una vez y vale lo que valga el nombre bajo ella.
/// Tras un enlace colgante vale su destino, con `Confirm` como mínimo.
pub fn protection_via(
    input: &str,
    access: Access,
    kf: &KnownFolders,
    paths: &Paths,
    resolver: &dyn PathResolver,
) -> Protection {
    if let Some(p) = text_check_for(input, access) {
        return p;
    }
    match resolver.resolve(input) {
        Ok(resolved) => protection_windows(input, &resolved, access, kf, paths),
        Err(e) if e.kind() == io::ErrorKind::NotFound => match dangling_target(&e) {
            // Se crearía el destino: se clasifica (con su carpeta resuelta, por los 8.3) y se pregunta.
            Some(target) => {
                tracing::warn!(path = ?input, ?target, "enlace colgante");
                let seen = with_resolved_parent(target, resolver).unwrap_or_else(|| as_is(target));
                worst(
                    Protection::Confirm,
                    protection_windows(input, &seen, access, kf, paths),
                )
            }
            // Un archivo que aún no existe (se va a crear): vale lo que valga su carpeta padre.
            None => match with_resolved_parent(input, resolver) {
                Some(parent) => protection_windows(input, &parent, access, kf, paths),
                None => closed(input, access, kf, paths),
            },
        },
        Err(e) if is_off_disk(&e) => {
            tracing::warn!(path = ?input, error = %e, "ruta negada");
            Protection::Never
        }
        Err(e) => {
            // `?input` escapa los saltos de línea y los caracteres de control del registro.
            tracing::warn!(path = ?input, error = %e, "no se pudo resolver la ruta");
            closed(input, access, kf, paths)
        }
    }
}

/// Sin poder resolver la ruta: `Confirm` como mínimo, y lo de «nunca» por el texto sigue ganando.
fn closed(input: &str, access: Access, kf: &KnownFolders, paths: &Paths) -> Protection {
    worst(
        Protection::Confirm,
        protection_windows(input, &as_is(input), access, kf, paths),
    )
}

/// `path` tal como está escrita, sin abrir.
fn as_is(path: &str) -> Resolved {
    Resolved {
        final_path: path.to_string(),
        links: 1,
        handle: None,
    }
}

/// Nombre reservado de DOS (`CON`, `NUL`, `COM1`…, también con extensión o `¹ ² ³`).
// shortcut: duplicado de dayana_win32::is_reserved_name/check_input_path; unificar si crece
pub(crate) fn is_reserved_name(component: &str) -> bool {
    let stem = component
        .split_once(['.', ':'])
        .map_or(component, |(head, _)| head)
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    if matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) {
        return true;
    }
    stem.strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|n| {
            let mut chars = n.chars();
            matches!(
                (chars.next(), chars.next()),
                (Some('0'..='9' | '¹' | '²' | '³'), None)
            )
        })
}

#[cfg(test)]
mod tests {
    use super::super::components;
    use super::super::fakes::{FakeResolver, kf, paths};
    use super::*;
    use std::cell::RefCell;
    use std::path::{Path, PathBuf};

    const U: &str = r"C:\Users\x";
    const ROAM: &str = r"C:\Users\x\AppData\Roaming";
    const LOCAL: &str = r"C:\Users\x\AppData\Local";

    fn prot_links(input: &str, access: Access, links: u32) -> Protection {
        let r = Resolved {
            final_path: input.to_string(),
            links,
            handle: None,
        };
        protection_windows(input, &r, access, &kf(), &paths())
    }

    fn prot(input: &str, access: Access) -> Protection {
        prot_links(input, access, 1)
    }

    fn via(input: &str, access: Access, resolver: &FakeResolver) -> Protection {
        protection_via(input, access, &kf(), &paths(), resolver)
    }

    /// `ruta` y algo que cuelga de ella, en tres formas de escribirla.
    fn variants(root: &str) -> Vec<String> {
        vec![
            root.to_string(),
            format!(r"{root}\hijo.txt"),
            format!(r"{root}\sub\hijo.txt"),
            root.to_uppercase(),
            format!(r"{}\Hijo.TXT", root.to_lowercase()),
            root.replace('\\', "/"),
        ]
    }

    // ---- Lo protegido para leer (ADR-68), con copias literales de la prueba ----

    fn read_roots() -> Vec<String> {
        let profile = [
            ".ssh",
            ".gnupg",
            ".aws",
            ".azure",
            ".kube",
            ".docker",
            ".git-credentials",
            ".claude",
            ".npmrc",
            ".pypirc",
            "_netrc",
            ".netrc",
            r".config\gh",
            "NTUSER.DAT",
        ];
        let roaming = [
            "Dayana",
            "GitHub CLI",
            "glab-cli",
            r"Microsoft\Credentials",
            r"Microsoft\Protect",
            r"Microsoft\Crypto",
            r"Microsoft\Vault",
            r"Microsoft\Windows\PowerShell\PSReadLine\ConsoleHost_history.txt",
            "Bitwarden",
            "KeePass",
            "Slack",
            "discord",
            r"Microsoft\Teams",
            r"Mozilla\Firefox\Profiles",
            "Opera Software",
        ];
        let local = [
            "Dayana",
            "Dayana-tmp",
            r"Microsoft\Credentials",
            r"Microsoft\Vault",
            r"Google\Chrome\User Data",
            r"Microsoft\Edge\User Data",
            r"BraveSoftware\Brave-Browser\User Data",
            r"Vivaldi\User Data",
            r"Chromium\User Data",
        ];
        let mut all: Vec<String> = Vec::new();
        all.extend(profile.iter().map(|p| format!(r"{U}\{p}")));
        all.extend(roaming.iter().map(|p| format!(r"{ROAM}\{p}")));
        all.extend(local.iter().map(|p| format!(r"{LOCAL}\{p}")));
        all.extend([
            r"C:\ProgramData\Microsoft\Crypto".to_string(),
            r"C:\Windows\System32\config".to_string(),
            r"C:\Windows\System32\config\RegBack".to_string(),
        ]);
        all
    }

    #[test]
    fn cada_raiz_de_lectura_pide_confirmacion_con_cualquier_acceso() {
        for root in read_roots() {
            // Escribir en la configuración de Dayana es `Never` (ADR-43); lo cubre la prueba siguiente.
            let writing = if root == format!(r"{ROAM}\Dayana") {
                Protection::Never
            } else {
                Protection::Confirm
            };
            for p in variants(&root) {
                for access in [Access::Read, Access::Write, Access::Search] {
                    let want = if access == Access::Write {
                        writing
                    } else {
                        Protection::Confirm
                    };
                    assert_eq!(prot(&p, access), want, "{p} ({access:?})");
                }
            }
        }
    }

    // ---- La lectura sensible de Linux, también en Windows (#137, ADR-68) ----

    #[test]
    fn cada_entrada_de_lectura_de_linux_pide_confirmacion_bajo_el_perfil() {
        for rel in crate::policy::paths::CONFIRM_READ {
            let root = format!(r"{U}\{}", rel.replace('/', "\\"));
            for p in variants(&root) {
                for access in [Access::Read, Access::Write, Access::Search] {
                    assert_eq!(prot(&p, access), Protection::Confirm, "{p} ({access:?})");
                }
            }
        }
    }

    #[test]
    fn cada_entrada_never_de_linux_es_never_bajo_el_perfil() {
        for rel in crate::policy::paths::NEVER {
            let root = format!(r"{U}\{}", rel.replace('/', "\\"));
            for p in variants(&root) {
                for access in [Access::Read, Access::Write] {
                    assert_eq!(prot(&p, access), Protection::Never, "{p} ({access:?})");
                }
            }
        }
    }

    #[test]
    fn los_secretos_y_historiales_de_la_lista_de_linux_piden_confirmacion_al_leer() {
        let mut all: Vec<String> = [
            r".claude.json",
            r".cargo\credentials.toml",
            r".config\git\credentials",
            r".vault-token",
            r".password-store\a.gpg",
            r".terraformrc",
            r".gem\credentials",
            r".config\rclone\rclone.conf",
            r".bash_history",
            r".zsh_history",
            r".psql_history",
            r".python_history",
            r".mysql_history",
            r".sqlite_history",
            r".node_repl_history",
            r".claude\history.jsonl",
            r".config\Code\User\settings.json",
        ]
        .map(|rel| format!(r"{U}\{rel}"))
        .to_vec();
        // Los equivalentes que Windows guarda en otro sitio.
        all.extend(
            [
                r"rclone\rclone.conf",
                r"terraform.rc",
                r"Thunderbird\Profiles\a\logins.json",
                r"Code\User\settings.json",
                r"Code\User\globalStorage\state.vscdb",
                r"Microsoft\Windows\PowerShell\PSReadLine\ConsoleHost_history.txt",
            ]
            .map(|rel| format!(r"{ROAM}\{rel}")),
        );
        all.push(r"C:\ProgramData\Microsoft\Wlansvc\Profiles\a.xml".to_string());
        for p in all {
            for access in [Access::Read, Access::Write] {
                assert_eq!(prot(&p, access), Protection::Confirm, "{p} ({access:?})");
            }
        }
    }

    #[test]
    fn lo_que_se_parece_a_la_lectura_sensible_de_linux_es_libre() {
        for p in [
            format!(r"{U}\.claude.jsonx"),
            format!(r"{U}\.terraformrc2"),
            format!(r"{U}\.vault-token2"),
            format!(r"{U}\.gem\credentials2"),
            format!(r"{U}\.bash_history2"),
            format!(r"{U}\.cargo\credentials.toml.bak"),
            format!(r"{U}\.config\git\config"),
            format!(r"{U}\.password-store2\a"),
            format!(r"{ROAM}\rclone2\a"),
            format!(r"{ROAM}\terraform.rc2"),
            format!(r"{ROAM}\Code\Cache\a"),
            r"C:\ProgramData\Microsoft\Wlansvc2\a".to_string(),
        ] {
            assert_eq!(prot(&p, Access::Read), Protection::Free, "{p}");
        }
    }

    #[test]
    fn las_raices_protegidas_incluyen_la_lectura_y_el_never_de_linux() {
        let roots = protected_roots_windows(&paths(), &kf());
        for rel in crate::policy::paths::CONFIRM_READ
            .iter()
            .chain(&crate::policy::paths::NEVER)
        {
            let root = format!(r"{U}\{}", rel.replace('/', "\\"));
            assert!(roots.contains(&root), "falta {root}");
        }
    }

    #[test]
    fn escribir_en_la_configuracion_de_dayana_es_never_y_leerla_pide_confirmacion() {
        let paths = paths();
        let cfg_file = paths.config_file.display().to_string();
        let cfg_dir = paths.config_dir.display().to_string();
        for p in [cfg_file, cfg_dir.clone(), format!(r"{cfg_dir}\x")] {
            assert_eq!(prot(&p, Access::Write), Protection::Never, "{p}");
            assert_eq!(prot(&p, Access::Read), Protection::Confirm, "{p}");
        }
        // La base de datos y los registros no son configuración: se escriben con confirmación.
        let db = format!(r"{LOCAL}\Dayana\dayana.db");
        assert_eq!(prot(&db, Access::Write), Protection::Confirm);
    }

    #[test]
    fn un_nombre_parecido_no_es_la_carpeta_protegida() {
        for p in [
            format!(r"{U}\.ssh-notas\a.txt"),
            format!(r"{U}\.sshx"),
            format!(r"{U}\mi.ssh\a"),
            format!(r"{U}\Documents\.ssh\a"),
            r"C:\Users\xavier\.ssh\id".to_string(),
            r"D:\Users\x\.ssh\a".to_string(),
            format!(r"{LOCAL}\Dayana2\a"),
            format!(r"{ROAM}\Slack2\a"),
        ] {
            for access in [Access::Read, Access::Write] {
                assert_eq!(prot(&p, access), Protection::Free, "{p}");
            }
        }
    }

    #[test]
    fn una_ruta_normal_es_libre_con_cualquier_acceso() {
        for p in [
            format!(r"{U}\Documents\a.txt"),
            format!(r"{U}\Desktop"),
            r"C:\Temp\x.log".to_string(),
            r"D:\datos\informe.docx".to_string(),
            format!(r"{U}\Documents\a\.\b"),
            format!(r"{U}\Documents\a\..\b"),
        ] {
            for access in [Access::Read, Access::Write, Access::Search] {
                assert_eq!(prot(&p, access), Protection::Free, "{p} ({access:?})");
            }
        }
    }

    #[test]
    fn las_mayusculas_no_cuentan_ni_en_la_entrada_ni_en_la_ruta_final() {
        assert_eq!(
            prot(r"C:\USERS\x\.SSH\id_ed25519", Access::Read),
            Protection::Confirm
        );
        assert_eq!(
            prot(r"c:\users\X\.ssh\ID_ED25519", Access::Read),
            Protection::Confirm
        );
        // La ruta final puede venir con otra capitalización que la entrada.
        let r = FakeResolver::identity().map(
            r"C:\Users\x\Documents\atajo",
            r"c:\USERS\X\.Ssh\config",
            1,
        );
        assert_eq!(
            via(r"C:\Users\x\Documents\atajo", Access::Read, &r),
            Protection::Confirm
        );
    }

    #[test]
    fn las_mayusculas_unicode_tambien_se_igualan() {
        let (profile, roaming, local) = (
            r"C:\Users\Ánxela",
            r"C:\Users\Ánxela\AppData\Roaming",
            r"C:\Users\Ánxela\AppData\Local",
        );
        let kf = KnownFolders::new(
            profile,
            roaming,
            local,
            r"C:\ProgramData",
            r"C:\Program Files",
            r"C:\Windows\System32",
        )
        .expect("carpetas válidas");
        let paths =
            Paths::resolve_windows(Path::new(profile), Path::new(roaming), Path::new(local));
        let input = r"C:\USERS\ÁNXELA\.SSH\id";
        let r = Resolved {
            final_path: input.to_string(),
            links: 1,
            handle: None,
        };
        assert_eq!(
            protection_windows(input, &r, Access::Read, &kf, &paths),
            Protection::Confirm
        );
    }

    // ---- Nunca ----

    #[test]
    fn secrets_bin_y_gcloud_no_se_tocan_nunca() {
        let never = [
            format!(r"{LOCAL}\Dayana\secrets.bin"),
            format!(r"{ROAM}\gcloud"),
            format!(r"{ROAM}\gcloud\credentials.db"),
            format!(r"{ROAM}\gcloud\legacy_credentials\a\adc.json"),
        ];
        for root in never {
            for p in variants(&root) {
                for access in [Access::Read, Access::Write, Access::Search] {
                    assert_eq!(prot(&p, access), Protection::Never, "{p} ({access:?})");
                }
            }
        }
    }

    #[test]
    fn secrets_bin_sigue_a_paths_aunque_lleve_barras_mezcladas() {
        // `Paths::secrets_file` sale con `/` en Linux (`…\Local/Dayana/secrets.bin`).
        let secrets = paths().secrets_file.display().to_string();
        assert_eq!(prot(&secrets, Access::Read), Protection::Never, "{secrets}");
        let r = FakeResolver::identity();
        assert_eq!(via(&secrets, Access::Read, &r), Protection::Never);
    }

    #[test]
    fn la_ruta_final_manda_sobre_el_texto_de_la_entrada() {
        // Una unión o un nombre 8.3 que lleva a lo protegido.
        let r = FakeResolver::identity()
            .map(r"C:\Users\x\Documents\atajo", r"C:\Users\x\.ssh\id_rsa", 1)
            .map(
                r"C:\Users\x\APPDATA~1\gcloud\creds",
                r"C:\Users\x\AppData\Roaming\gcloud\creds",
                1,
            )
            .map(
                r"C:\PROGRA~1\Dayana\a.dll",
                r"C:\Program Files\Dayana\a.dll",
                1,
            );
        assert_eq!(
            via(r"C:\Users\x\Documents\atajo", Access::Read, &r),
            Protection::Confirm
        );
        assert_eq!(
            via(r"C:\Users\x\APPDATA~1\gcloud\creds", Access::Read, &r),
            Protection::Never
        );
        assert_eq!(
            via(r"C:\PROGRA~1\Dayana\a.dll", Access::Write, &r),
            Protection::Confirm
        );
        assert_eq!(r.calls(), 3, "se resolvió una vez cada una");
    }

    // ---- Escritura que pide confirmación ----

    fn write_roots() -> Vec<String> {
        vec![
            format!(r"{ROAM}\Microsoft\Windows\Start Menu\Programs\Startup"),
            r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\StartUp".to_string(),
            r"C:\Program Files\Dayana".to_string(),
            format!(r"{LOCAL}\Dayana-models"),
        ]
    }

    #[test]
    fn startup_program_files_dayana_y_models_piden_confirmacion_solo_al_escribir() {
        for root in write_roots() {
            for p in variants(&root) {
                assert_eq!(prot(&p, Access::Write), Protection::Confirm, "{p}");
                assert_eq!(prot(&p, Access::Read), Protection::Free, "{p}");
                assert_eq!(prot(&p, Access::Search), Protection::Free, "{p}");
            }
        }
    }

    #[test]
    fn los_perfiles_de_powershell_piden_confirmacion_solo_al_escribir() {
        for p in [
            format!(r"{U}\Documents\WindowsPowerShell\profile.ps1"),
            format!(r"{U}\Documents\PowerShell\Microsoft.PowerShell_profile.ps1"),
            r"C:\Windows\System32\WindowsPowerShell\v1.0\profile.ps1".to_string(),
            format!(r"{U}\Documents\PROFILE.PS1"),
        ] {
            assert_eq!(prot(&p, Access::Write), Protection::Confirm, "{p}");
            assert_eq!(prot(&p, Access::Read), Protection::Free, "{p}");
        }
    }

    // ---- Nombres de archivo en cualquier carpeta ----

    #[test]
    fn los_nombres_sensibles_piden_confirmacion_en_cualquier_carpeta() {
        for name in [
            "pass.kdbx",
            "PASS.KDBX",
            "cert.pfx",
            "clave.p12",
            "id_rsa",
            "ID_ED25519",
            "id_ed25519.pub",
            ".env",
            ".env.local",
            ".ENV",
            "Local State",
            "Login Data",
            "Cookies",
        ] {
            for dir in [format!(r"{U}\Documents"), r"D:\otro\sitio".to_string()] {
                let p = format!(r"{dir}\{name}");
                assert_eq!(prot(&p, Access::Read), Protection::Confirm, "{p}");
                assert_eq!(prot(&p, Access::Write), Protection::Confirm, "{p}");
            }
        }
    }

    #[test]
    fn un_nombre_que_solo_se_parece_a_un_patron_es_libre() {
        for name in [
            "idea.txt",
            "myenv.txt",
            "pass.kdbx.txt",
            "cookies-recetas.txt",
        ] {
            let p = format!(r"{U}\Documents\{name}");
            assert_eq!(prot(&p, Access::Read), Protection::Free, "{p}");
        }
    }

    // ---- Regla del antepasado ----

    #[test]
    fn buscar_en_un_antepasado_de_lo_protegido_pide_confirmacion() {
        for p in [
            r"C:\",
            r"C:\Users",
            r"C:\Users\x",
            r"C:\Users\x\AppData",
            ROAM,
            LOCAL,
            r"C:\Windows",
            r"C:\Windows\System32",
            r"C:\ProgramData",
            r"C:\ProgramData\Microsoft",
            r"c:\users\X",
        ] {
            assert_eq!(prot(p, Access::Search), Protection::Confirm, "{p}");
            // Leer la carpeta (un `dir` sin /s) no recorre lo que cuelga de ella.
            assert_eq!(prot(p, Access::Read), Protection::Free, "{p} (Read)");
        }
    }

    #[test]
    fn buscar_fuera_de_los_antepasados_es_libre() {
        for p in [
            format!(r"{U}\Documents"),
            r"C:\Users\y".to_string(),
            r"C:\Users\xavier".to_string(),
            r"C:\Program Files".to_string(),
            r"C:\Windows\System32\drivers".to_string(),
            r"D:\".to_string(),
        ] {
            assert_eq!(prot(&p, Access::Search), Protection::Free, "{p}");
        }
    }

    // ---- Texto de la entrada, antes de resolver (M2) ----

    #[test]
    fn la_entrada_rechazada_es_never_y_no_llega_al_resolutor() {
        let rejected = [
            r"\\?\C:\Users\x\a.txt",
            r"\\?\UNC\srv\share\a",
            r"\\.\pipe\x",
            r"\??\C:\x",
            "//?/C:/x",
            "//./pipe/x",
            "C:foo",
            "C:",
            r"foo\bar.txt",
            r"\foo",
            "",
            r"C:\a\file.txt:ads",
            r"C:\a\file.txt::$DATA",
            r"\\srv\share:x\f",
            r"C:\a\x.txt.",
            "C:\\a\\x.txt ",
            r"C:\a\CON.txt",
            r"C:\a\con",
            r"C:\a\COM¹",
            r"C:\a\LPT²",
            r"C:\a\COM9",
            r"C:\a\lpt1.x",
            r"C:\a\sub\NUL\x",
            r"C:\a\lpt9 .x",
            r"C:\a\CONIN$",
        ];
        for p in rejected {
            let r = FakeResolver::identity();
            for access in [Access::Read, Access::Write, Access::Search] {
                assert_eq!(via(p, access, &r), Protection::Never, "{p:?} ({access:?})");
                assert_eq!(prot(p, access), Protection::Never, "{p:?} ({access:?})");
            }
            assert_eq!(r.calls(), 0, "{p:?} no se resuelve");
        }
    }

    #[test]
    fn los_nombres_que_no_son_reservados_ni_acaban_mal_pasan_el_texto() {
        for p in [
            r"C:\a\COM10",
            r"C:\a\CONSOLE.txt",
            r"C:\a\com.txt",
            r"C:\a\.\b",
            r"C:\a\..\b",
            r"C:\a\x.txt",
            r"C:\a\.hidden",
        ] {
            let r = FakeResolver::identity();
            assert_eq!(via(p, Access::Read, &r), Protection::Free, "{p}");
            assert_eq!(r.calls(), 1, "{p}");
        }
    }

    #[test]
    fn una_unc_pide_confirmacion_sin_resolverse() {
        for p in [
            r"\\srv\c$",
            r"\\srv\share\a.txt",
            "//srv/share/x",
            r"\\192.168.1.5\datos",
            r"\\SRV\IPC$",
        ] {
            let r = FakeResolver::identity();
            for access in [Access::Read, Access::Write, Access::Search] {
                assert_eq!(via(p, access, &r), Protection::Confirm, "{p} ({access:?})");
                assert_eq!(prot(p, access), Protection::Confirm, "{p} ({access:?})");
            }
            assert_eq!(r.calls(), 0, "{p}: abrirla conecta por SMB y filtra NTLM");
        }
    }

    #[test]
    fn una_ruta_final_unc_tambien_pide_confirmacion() {
        let r = FakeResolver::identity().map(r"C:\Users\x\Documents\remoto", r"\\srv\share\x", 1);
        assert_eq!(
            via(r"C:\Users\x\Documents\remoto", Access::Read, &r),
            Protection::Confirm
        );
    }

    #[test]
    fn si_el_resolutor_falla_se_pregunta_y_nunca_es_libre() {
        let r = FakeResolver::identity().fail(r"C:\Users\x\Documents\roto");
        for access in [Access::Read, Access::Write, Access::Search] {
            assert_eq!(
                via(r"C:\Users\x\Documents\roto", access, &r),
                Protection::Confirm,
                "{access:?}"
            );
        }
    }

    // ---- Enlaces duros ----

    #[test]
    fn un_enlace_duro_en_una_ruta_protegida_pide_confirmacion() {
        // Solo-escritura: leer es libre con un enlace, y con dos enlaces ya no.
        let p = r"C:\Program Files\Dayana\dayana.exe";
        assert_eq!(prot_links(p, Access::Read, 1), Protection::Free);
        assert_eq!(prot_links(p, Access::Read, 2), Protection::Confirm);
        assert_eq!(prot_links(p, Access::Read, 7), Protection::Confirm);
        // Lo que ya pide confirmación la sigue pidiendo.
        let ssh = r"C:\Users\x\.ssh\id_rsa";
        assert_eq!(prot_links(ssh, Access::Read, 2), Protection::Confirm);
    }

    #[test]
    fn un_enlace_duro_en_secrets_bin_o_gcloud_es_never() {
        for p in [
            format!(r"{LOCAL}\Dayana\secrets.bin"),
            format!(r"{ROAM}\gcloud\credentials.db"),
        ] {
            assert_eq!(prot_links(&p, Access::Read, 2), Protection::Never, "{p}");
            assert_eq!(prot_links(&p, Access::Write, 3), Protection::Never, "{p}");
        }
    }

    #[test]
    fn el_numero_de_enlaces_llega_desde_el_resolutor() {
        let r = FakeResolver::identity().map(
            r"C:\Program Files\Dayana\dayana.exe",
            r"C:\Program Files\Dayana\dayana.exe",
            2,
        );
        assert_eq!(
            via(r"C:\Program Files\Dayana\dayana.exe", Access::Read, &r),
            Protection::Confirm
        );
    }

    // ---- protected_roots_windows ----

    fn bs(p: &Path) -> String {
        p.display().to_string().replace('/', "\\")
    }

    fn norm_lower(s: &str) -> String {
        components(s).join("\\").to_lowercase()
    }

    fn covers(roots: &[String], path: &str) -> bool {
        let want = norm_lower(path);
        roots.iter().any(|r| {
            let r = norm_lower(r);
            want == r || want.starts_with(&format!("{r}\\"))
        })
    }

    #[test]
    fn las_raices_de_windows_incluyen_lo_de_dayana() {
        let paths = paths();
        let roots = protected_roots_windows(&paths, &kf());
        let Some(tmp) = paths.tmp_dir.clone() else {
            panic!("en Windows hay tmp_dir");
        };
        for dir in [
            &paths.secrets_file,
            &paths.config_dir,
            &paths.data_dir,
            &paths.models_dir,
            &tmp,
        ] {
            assert!(roots.contains(&bs(dir)), "falta {}", bs(dir));
        }
        assert!(
            covers(&roots, &bs(&paths.config_file)),
            "config.toml cuelga de una raíz"
        );
        assert!(bs(&paths.secrets_file).ends_with("secrets.bin"));
        assert!(bs(&paths.models_dir).ends_with("Dayana-models"));
        assert!(bs(&tmp).ends_with("Dayana-tmp"));
    }

    #[test]
    fn las_raices_de_windows_incluyen_las_tablas_de_adr_68() {
        let roots = protected_roots_windows(&paths(), &kf());
        for expected in read_roots().iter().chain(write_roots().iter()).chain(
            [
                format!(r"{ROAM}\gcloud"),
                format!(r"{LOCAL}\Dayana\secrets.bin"),
            ]
            .iter(),
        ) {
            assert!(covers(&roots, expected), "falta {expected}");
        }
    }

    #[test]
    fn las_raices_de_windows_van_resueltas_sin_variables_de_entorno_ni_barras_de_linux() {
        let roots = protected_roots_windows(&paths(), &kf());
        assert!(!roots.is_empty());
        for r in &roots {
            assert!(!r.contains('%'), "variable de entorno sin resolver: {r}");
            assert!(!r.contains('/'), "barra de Linux: {r}");
            assert!(r.contains(':'), "ruta absoluta con unidad: {r}");
        }
    }

    #[test]
    fn las_raices_de_windows_sin_tmp_dir_no_inventan_una() {
        // `Paths` de Linux: `tmp_dir` es `None` y no se sustituye por un valor por defecto.
        let linux = Paths::resolve(Path::new("/home/x"), None, None);
        let roots = protected_roots_windows(&linux, &kf());
        assert!(!roots.is_empty());
        assert!(
            !roots
                .iter()
                .any(|r| r.to_lowercase().contains("dayana-tmp"))
        );
    }

    // ---- Nombres reservados ----

    #[test]
    fn nombres_reservados() {
        for n in [
            "CON",
            "con",
            "PRN",
            "AUX",
            "NUL",
            "CONIN$",
            "conout$",
            "COM1",
            "com9",
            "LPT1",
            "LPT9",
            "COM¹",
            "LPT²",
            "COM³",
            "CON.txt",
            "nul.tar.gz",
            "NUL:",
            "aux .x",
            "COM0",
            "lpt0",
            "COM0.txt",
        ] {
            assert!(is_reserved_name(n), "{n}");
        }
        for n in [
            "COM10", "CONSOLE", "com", "lpt", "CONN", "a.con", "xcon", "", "COM1x",
        ] {
            assert!(!is_reserved_name(n), "{n}");
        }
    }

    // ---- Ronda 1 de la G2 ----

    #[test]
    fn un_enlace_duro_en_cualquier_archivo_pide_confirmacion() {
        let p = format!(r"{U}\Documents\a.txt");
        for access in [Access::Read, Access::Write, Access::Search] {
            assert_eq!(prot_links(&p, access, 1), Protection::Free, "{access:?}");
            assert_eq!(prot_links(&p, access, 2), Protection::Confirm, "{access:?}");
        }
        // Un enlace duro a `.ssh` con un nombre inocente: lo único que se ve es el nombre abierto.
        let r = FakeResolver::identity().map(&p, &p, 2);
        assert_eq!(via(&p, Access::Read, &r), Protection::Confirm);
    }

    #[test]
    fn una_unc_hacia_el_propio_equipo_con_secrets_o_gcloud_es_never_sin_resolver() {
        for p in [
            r"\\localhost\c$\Users\x\AppData\Local\Dayana\secrets.bin",
            "//127.0.0.1/c$/Users/x/AppData/Roaming/gcloud/x",
            r"\\LOCALHOST\C$\Users\x\AppData\Roaming\GCLOUD",
        ] {
            let r = FakeResolver::identity();
            for access in [Access::Read, Access::Write, Access::Search] {
                assert_eq!(via(p, access, &r), Protection::Never, "{p} ({access:?})");
                assert_eq!(prot(p, access), Protection::Never, "{p} ({access:?})");
            }
            assert_eq!(r.calls(), 0, "{p}");
        }
        let r = FakeResolver::identity();
        assert_eq!(
            via(r"\\localhost\c$\Users\x\Documents\a.txt", Access::Read, &r),
            Protection::Confirm
        );
    }

    // #144 (1): una UNC hacia el propio equipo no se abre, pero escribir en la configuración de Dayana
    // es `Never` igual que con la ruta local (ADR-43). Leerla o llegar a otro servidor sigue pidiendo
    // confirmación.
    #[test]
    fn una_unc_de_escritura_sobre_la_configuracion_de_dayana_es_never_sin_resolver() {
        for p in [
            r"\\localhost\c$\Users\x\AppData\Roaming\Dayana\config.toml",
            r"\\LOCALHOST\C$\Users\x\AppData\Roaming\DAYANA\config.toml",
            "//127.0.0.1/c$/Users/x/AppData/Roaming/Dayana/config.toml",
            r"\\localhost\c$\Users\x\AppData\Roaming\Dayana",
            r"\\localhost\c$\Users\x\AppData\Roaming\Dayana\sub\x",
            r"\\localhost\c$\Users\x\AppData\Local\Dayana\dayana.db",
        ] {
            let r = FakeResolver::identity();
            assert_eq!(via(p, Access::Write, &r), Protection::Never, "{p}");
            assert_eq!(prot(p, Access::Write), Protection::Never, "{p}");
            assert_eq!(r.calls(), 0, "{p}: una UNC no se resuelve");
            // Leer o buscar sigue como hoy: se pregunta.
            for access in [Access::Read, Access::Search] {
                assert_eq!(via(p, access, &r), Protection::Confirm, "{p} ({access:?})");
            }
        }
        // Otro servidor: como hoy, se pregunta.
        let other = r"\\srv\c$\Users\x\AppData\Roaming\Dayana\config.toml";
        let r = FakeResolver::identity();
        assert_eq!(via(other, Access::Write, &r), Protection::Confirm);
        // Una carpeta cualquiera del propio equipo también.
        let docs = r"\\localhost\c$\Users\x\Documents\a.txt";
        assert_eq!(via(docs, Access::Write, &r), Protection::Confirm);
    }

    #[test]
    fn una_ruta_final_unc_hacia_la_configuracion_de_dayana_es_never_al_escribir() {
        let input = r"C:\Users\x\Documents\atajo";
        let case = |fin: &str, access: Access| {
            let r = FakeResolver::identity().map(input, fin, 1);
            via(input, access, &r)
        };
        for fin in [
            r"\\localhost\c$\Users\x\AppData\Roaming\Dayana\config.toml",
            r"\\?\UNC\localhost\c$\Users\x\AppData\Roaming\Dayana\config.toml",
            r"\\?\UNC\127.0.0.1\c$\Users\x\AppData\Roaming\Dayana",
        ] {
            assert_eq!(case(fin, Access::Write), Protection::Never, "{fin}");
            assert_eq!(case(fin, Access::Read), Protection::Confirm, "{fin}");
        }
        assert_eq!(
            case(
                r"\\?\UNC\srv\c$\Users\x\AppData\Roaming\Dayana",
                Access::Write
            ),
            Protection::Confirm
        );
    }

    #[test]
    fn una_ruta_final_rara_se_normaliza_o_se_pregunta() {
        let input = r"C:\Users\x\Documents\atajo";
        let case = |fin: &str| {
            let r = FakeResolver::identity().map(input, fin, 1);
            via(input, Access::Read, &r)
        };
        // `\\?\X:\…` pierde el prefijo y se clasifica.
        assert_eq!(
            case(r"\\?\C:\Users\x\AppData\Roaming\gcloud\x"),
            Protection::Never
        );
        assert_eq!(case(r"\\?\C:\Users\x\.ssh\id"), Protection::Confirm);
        assert_eq!(case(r"\\?\C:\Users\x\Documents\ok.txt"), Protection::Free);
        // UNC y demás `\\`: la regla de las UNC.
        assert_eq!(case(r"\\?\UNC\srv\share\x"), Protection::Confirm);
        assert_eq!(case(r"\\?\UNC\srv\share\gcloud\x"), Protection::Never);
        assert_eq!(case(r"\\?\Volume{0000}\x"), Protection::Confirm);
        // Vacía o sin unidad.
        assert_eq!(case(""), Protection::Confirm);
        assert_eq!(case(r"Users\x"), Protection::Confirm);
        assert_eq!(case(r"\Users\x"), Protection::Confirm);
    }

    #[test]
    fn un_archivo_nuevo_se_clasifica_por_su_carpeta_padre() {
        let new = format!(r"{U}\Documents\nuevo.txt");
        let docs = format!(r"{U}\Documents");
        // Carpeta libre: el archivo nuevo es libre.
        let r = FakeResolver::identity().missing(&new);
        assert_eq!(via(&new, Access::Write, &r), Protection::Free);
        assert_eq!(r.calls(), 2, "la entrada y la carpeta padre, una vez");
        // La carpeta padre es una unión que lleva a `.ssh`.
        let junction = format!(r"{U}\Documents\union");
        let child = format!(r"{junction}\nuevo");
        let r = FakeResolver::identity()
            .missing(&child)
            .map(&junction, r"C:\Users\x\.ssh", 1);
        assert_eq!(via(&child, Access::Write, &r), Protection::Confirm);
        // El padre también falla: se pregunta.
        let r = FakeResolver::identity().missing(&new).fail(&docs);
        assert_eq!(via(&new, Access::Write, &r), Protection::Confirm);
        // Un padre que no existe: se pregunta.
        let r = FakeResolver::identity().missing(&new).missing(&docs);
        assert_eq!(via(&new, Access::Write, &r), Protection::Confirm);
        // La raíz de una unidad.
        let root_new = r"C:\nuevo.txt";
        let r = FakeResolver::identity().missing(root_new);
        assert_eq!(via(root_new, Access::Write, &r), Protection::Free);
    }

    #[test]
    fn si_el_resolutor_falla_lo_de_nunca_por_texto_sigue_ganando() {
        let cfg = paths().config_file.display().to_string();
        for (input, access, want) in [
            (
                format!(r"{LOCAL}\Dayana\secrets.bin"),
                Access::Read,
                Protection::Never,
            ),
            (
                format!(r"{ROAM}\gcloud\credentials.db"),
                Access::Read,
                Protection::Never,
            ),
            (cfg, Access::Write, Protection::Never),
            (format!(r"{U}\.ssh\x"), Access::Read, Protection::Confirm),
        ] {
            let other = FakeResolver::identity().fail(&input);
            assert_eq!(via(&input, access, &other), want, "{input} (error)");
            let missing = FakeResolver::identity().missing(&input);
            assert_eq!(via(&input, access, &missing), want, "{input} (NotFound)");
        }
    }

    #[test]
    fn known_folders_new_valida_cada_carpeta() {
        let ok = [
            r"C:\Users\x",
            r"C:\Users\x\AppData\Roaming",
            r"C:\Users\x\AppData\Local",
            r"C:\ProgramData",
            r"C:\Program Files",
            r"C:\Windows\System32",
        ];
        let build = |v: &[&str; 6]| KnownFolders::new(v[0], v[1], v[2], v[3], v[4], v[5]);
        assert!(build(&ok).is_ok());
        for bad in [
            "",
            r"Users\x",
            r"\Users\x",
            r"\\srv\share",
            "C:",
            r"C:\Users\x\",
            "C:foo",
            r"C:\a\..\b",
            r"C:\x\.",
            r"\\?\C:\Users\x",
        ] {
            for i in 0..6 {
                let mut v = ok;
                v[i] = bad;
                let err = build(&v).expect_err(&format!("{bad:?} en {i}"));
                assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
            }
        }
    }

    #[test]
    fn una_raiz_de_paths_sin_unidad_hace_que_todo_pida_confirmacion() {
        let libre = format!(r"{U}\Documents\a.txt");
        let r = FakeResolver::identity();
        assert_eq!(via(&libre, Access::Read, &r), Protection::Free);
        let broken = |f: fn(&mut Paths)| {
            let mut p = paths();
            f(&mut p);
            protection_via(&libre, Access::Read, &kf(), &p, &r)
        };
        assert_eq!(
            broken(|p| p.config_dir = PathBuf::new()),
            Protection::Confirm
        );
        assert_eq!(
            broken(|p| p.data_dir = PathBuf::from("datos")),
            Protection::Confirm
        );
        assert_eq!(
            broken(|p| p.tmp_dir = Some(PathBuf::from(r"\\srv\tmp"))),
            Protection::Confirm
        );
        assert_eq!(
            broken(|p| p.secrets_file = PathBuf::new()),
            Protection::Confirm
        );
    }

    #[test]
    fn con_una_raiz_rota_secrets_y_gcloud_siguen_siendo_never_por_su_nombre() {
        let mut broken = paths();
        broken.config_dir = PathBuf::new();
        let r = FakeResolver::identity();
        let via_broken = |input: &str| protection_via(input, Access::Read, &kf(), &broken, &r);
        for never in [
            format!(r"{LOCAL}\Dayana\secrets.bin"),
            format!(r"{ROAM}\GCLOUD\x"),
            format!("{ROAM}/gcloud"),
        ] {
            assert_eq!(via_broken(&never), Protection::Never, "{never}");
        }
        // Lo demás sigue preguntando.
        assert_eq!(
            via_broken(&format!(r"{U}\Documents\a.txt")),
            Protection::Confirm
        );
    }

    #[test]
    fn resolved_lleva_el_handle_y_los_dobles_ponen_none() {
        let r = FakeResolver::identity();
        let Ok(resolved) = r.resolve(r"C:\x\a.txt") else {
            panic!("la identidad no falla");
        };
        assert!(resolved.handle.is_none());
    }

    // ---- Enlaces y uniones, sin seguirlos (#115) ----

    /// `check_links` con enlaces de mentira (`nivel → destino`): devuelve el resultado y cada nivel mirado.
    fn walk(input: &str, links: &[(&str, &str)]) -> (io::Result<()>, Vec<String>) {
        let seen = RefCell::new(Vec::new());
        let result = check_links(input, &|level| {
            seen.borrow_mut().push(level.to_string());
            Ok(links
                .iter()
                .find(|(from, _)| from.eq_ignore_ascii_case(level))
                .map(|(_, to)| (*to).to_string()))
        });
        (result, seen.into_inner())
    }

    fn off_disk(result: &io::Result<()>) -> bool {
        result.as_ref().is_err_and(is_off_disk)
    }

    #[test]
    fn sin_enlaces_se_mira_cada_nivel_de_la_unidad_hacia_abajo() {
        let (result, seen) = walk(r"C:/Users\x\a.txt", &[]);
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(seen, [r"C:\Users", r"C:\Users\x", r"C:\Users\x\a.txt"]);
        assert!(walk(r"C:\", &[]).0.is_ok());
    }

    #[test]
    fn un_enlace_hacia_fuera_de_un_disco_local_se_rechaza_sin_seguirlo() {
        for target in [
            r"\\srv\share",
            "//srv/share",
            r"\\?\UNC\srv\share",
            r"\??\UNC\srv\share",
            r"\\?\Volume{0000}\",
            r"\\.\pipe\x",
            r"\Device\Mup\srv\share",
            r"C:srv",
            r"C:\a\srv.",
            r"srv\CON",
            "",
        ] {
            let (result, seen) = walk(r"C:\a\red\b\c", &[(r"C:\a\red", target)]);
            assert!(off_disk(&result), "{target:?}: {result:?}");
            assert_eq!(seen, [r"C:\a", r"C:\a\red"], "{target:?}: no se sigue");
        }
    }

    #[test]
    fn una_cadena_de_enlaces_locales_que_acaba_en_la_red_tambien_se_rechaza() {
        for first in [r"C:\b\dos", r"\\?\C:\b\dos", r"..\b\dos"] {
            let links = [(r"C:\a\uno", first), (r"C:\b\dos", r"\\srv\share")];
            let (result, seen) = walk(r"C:\a\uno\f", &links);
            assert!(off_disk(&result), "{first}: {result:?}");
            assert!(!seen.iter().any(|s| s.contains("srv")), "{seen:?}");
        }
    }

    #[test]
    fn un_enlace_local_se_sigue_como_texto_con_lo_que_cuelga_de_el() {
        for target in [r"D:\destino", r"\\?\D:\destino", "D:/destino/"] {
            let (result, seen) = walk(r"C:\a\union\f", &[(r"C:\a\union", target)]);
            assert!(result.is_ok(), "{target}: {result:?}");
            assert_eq!(seen.last().map(String::as_str), Some(r"D:\destino\f"));
        }
        let (result, seen) = walk(r"C:\a\rel\f", &[(r"C:\a\rel", r"..\otro")]);
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(seen.last().map(String::as_str), Some(r"C:\otro\f"));
    }

    #[test]
    fn los_puntos_se_quitan_como_texto_antes_de_mirar() {
        let (result, seen) = walk(r"C:\a\red\..\b\.\c", &[(r"C:\a\red", r"\\srv\x")]);
        assert!(result.is_ok(), "Win32 nunca pasa por `red`: {result:?}");
        assert_eq!(seen, [r"C:\a", r"C:\a\b", r"C:\a\b\c"]);
    }

    #[test]
    fn un_texto_que_no_se_abre_no_mira_nada() {
        for input in [
            r"\\srv\x",
            r"\\?\UNC\srv\x",
            r"\??\UNC\srv\x",
            "relativa",
            "",
        ] {
            let (result, seen) = walk(input, &[]);
            assert!(off_disk(&result), "{input:?}: {result:?}");
            assert!(seen.is_empty(), "{input:?}: {seen:?}");
        }
    }

    #[test]
    fn un_bucle_de_enlaces_se_rechaza() {
        let links = [(r"C:\a", r"C:\b"), (r"C:\b", r"C:\a")];
        assert!(off_disk(&walk(r"C:\a\f", &links).0));
    }

    #[test]
    fn lo_que_no_existe_corta_el_recorrido_y_otro_fallo_se_devuelve() {
        let missing = check_links(r"C:\a\b", &|_| {
            Err(io::Error::from(io::ErrorKind::NotFound))
        });
        assert!(missing.is_ok(), "{missing:?}");
        let broken = check_links(r"C:\a\b", &|_| {
            Err(io::Error::from(io::ErrorKind::PermissionDenied))
        });
        assert_eq!(
            broken.map_err(|e| e.kind()),
            Err(io::ErrorKind::PermissionDenied)
        );
    }

    /// Un resolutor que, como el real, no abre lo que `check_links` rechaza.
    struct LinkedToNetwork;

    impl PathResolver for LinkedToNetwork {
        fn resolve(&self, _: &str) -> io::Result<Resolved> {
            Err(leads_off_disk())
        }
    }

    #[test]
    fn lo_que_lleva_a_la_red_por_un_enlace_es_never() {
        for access in [Access::Read, Access::Write, Access::Search] {
            let p = format!(r"{U}\Documents\a.txt");
            assert_eq!(
                protection_via(&p, access, &kf(), &paths(), &LinkedToNetwork),
                Protection::Never,
                "{access:?}"
            );
        }
    }

    // ---- Paridad de escritura con Linux (#129) ----

    #[test]
    fn git_hooks_y_git_config_se_protegen_en_cualquier_sitio_solo_al_escribir() {
        for p in [
            format!(r"{U}\repo\.git\hooks\pre-commit"),
            format!(r"{U}\repo\.git\hooks"),
            r"D:\a\b\.git\config".to_string(),
            r"D:\A\B\.GIT\Config".to_string(),
            "D:/repo/.git/modules/x/hooks/pre-commit".to_string(),
            // La propia `.git`: moverla o copiarla entera trae sus hooks.
            r"D:\repo\.git".to_string(),
        ] {
            assert_eq!(prot(&p, Access::Write), Protection::Confirm, "{p}");
            assert_eq!(prot(&p, Access::Read), Protection::Free, "{p} al leer");
        }
        for p in [r"D:\repo\.git\HEAD", r"D:\repo\hooks\a", r"D:\repo"] {
            assert_eq!(prot(p, Access::Write), Protection::Free, "{p}");
        }
    }

    #[test]
    fn la_configuracion_de_un_agente_en_un_proyecto_se_protege_solo_al_escribir() {
        for rel in [
            r".claude\settings.json",
            r".claude\settings.local.json",
            r".claude\hooks\pre.sh",
            r".claude\hooks",
            r".mcp.json",
            r".MCP.JSON",
            r".claude",
            r".Claude\commands\x.md",
            r".claude\skills\s\SKILL.md",
            r".claude\agents\a.md",
            r".claude\CLAUDE.md",
            r"sub\.claude\otra\cosa.txt",
        ] {
            let p = format!(r"D:\repo\{rel}");
            assert_eq!(prot(&p, Access::Write), Protection::Confirm, "{p}");
            assert_eq!(prot(&p, Access::Read), Protection::Free, "{p} al leer");
        }
        for rel in [
            r"claude\hooks\x",
            r"settings.json",
            r".claude-x\settings.json",
            r".claude-x",
            r"x.claude\a.md",
            r"mcp.json",
            r".mcp.json.bak",
        ] {
            let p = format!(r"D:\repo\{rel}");
            assert_eq!(prot(&p, Access::Write), Protection::Free, "{p}");
        }
    }

    #[test]
    fn la_lista_de_escritura_de_linux_y_sus_equivalentes_piden_confirmacion_solo_al_escribir() {
        let mut all: Vec<String> = crate::policy::paths::CONFIRM_WRITE
            .iter()
            .map(|rel| format!(r"{U}\{}", rel.replace('/', "\\")))
            // `.claude` ya es de lectura protegida en Windows.
            .filter(|p| !p.ends_with(r"\.claude"))
            .collect();
        all.extend(
            [
                r".gitconfig",
                r".cargo\config",
                r".cargo\config.toml",
                r".config\git\config",
                r".bashrc",
                r"_vimrc",
                r"vimfiles\plugin\a.vim",
                r"Documents\PowerShell\Modules\m\m.psm1",
                r"Documents\WindowsPowerShell\Modules\m.psm1",
            ]
            .map(|rel| format!(r"{U}\{rel}")),
        );
        all.extend(
            [
                r"Microsoft\Windows\Start Menu\Programs\atajo.lnk",
                r"Microsoft\Windows\SendTo\a.cmd",
                r".emacs",
                r".emacs.d\init.el",
            ]
            .map(|rel| format!(r"{ROAM}\{rel}")),
        );
        all.extend(
            [
                r"Microsoft\WindowsApps\git.exe",
                r"nvim\init.lua",
                r"Microsoft\Windows Terminal\settings.json",
                r"Packages\Microsoft.WindowsTerminal_8wekyb3d8bbwe\LocalState\settings.json",
                r"Packages\Microsoft.WindowsTerminal_8wekyb3d8bbwe\LocalState\settings.json.bak",
                r"Packages\Microsoft.WindowsTerminalPreview_8wekyb3d8bbwe\LocalState\settings.json",
                r"PACKAGES\MICROSOFT.WINDOWSTERMINAL_x\LocalState",
            ]
            .map(|rel| format!(r"{LOCAL}\{rel}")),
        );
        all.extend(
            [
                r"npm\codex.cmd",
                r"npm\a.ps1",
                r"npm\a.bat",
                r"npm\a.exe",
                r"Claude\claude_desktop_config.json",
            ]
            .map(|rel| format!(r"{ROAM}\{rel}")),
        );
        all.push(r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\a.lnk".to_string());
        for p in all {
            assert_eq!(prot(&p, Access::Write), Protection::Confirm, "{p}");
            assert_eq!(prot(&p, Access::Read), Protection::Free, "{p} al leer");
        }
    }

    #[test]
    fn la_vscode_de_cualquier_proyecto_se_protege_solo_al_escribir() {
        for rel in [
            r".vscode\settings.json",
            r".vscode\tasks.json",
            r".vscode\launch.json",
            r".VSCODE\Tasks.json",
            r".vscode",
            r"sub\.vscode\tasks.json",
        ] {
            let p = format!(r"D:\repo\{rel}");
            assert_eq!(prot(&p, Access::Write), Protection::Confirm, "{p}");
            assert_eq!(prot(&p, Access::Read), Protection::Free, "{p} al leer");
        }
        for rel in [
            r"vscode\tasks.json",
            r".vscode-x\tasks.json",
            r"x.vscode\a.json",
        ] {
            let p = format!(r"D:\repo\{rel}");
            assert_eq!(prot(&p, Access::Write), Protection::Free, "{p}");
        }
    }

    /// Claude Desktop carga extensiones y servidores MCP de su carpeta: escribir en ella es ejecutar (#129).
    #[test]
    fn la_carpeta_de_claude_desktop_entera_se_protege_solo_al_escribir() {
        let msix = format!(r"{LOCAL}\Packages\Claude_pzs8sxrjxfjjc\LocalCache\Roaming\Claude");
        let mut all = Vec::new();
        for base in [format!(r"{ROAM}\Claude"), msix] {
            for rel in [
                "",
                r"\otro.json",
                r"\claude_desktop_config.json",
                r"\Claude Extensions\x\manifest.json",
                r"\CLAUDE EXTENSIONS",
                r"\a\b\c.js",
            ] {
                all.push(format!("{base}{rel}"));
            }
        }
        for p in all {
            assert_eq!(prot(&p, Access::Write), Protection::Confirm, "{p}");
            assert_eq!(prot(&p, Access::Read), Protection::Free, "{p} al leer");
        }
    }

    #[test]
    fn lo_que_se_parece_a_la_carpeta_de_claude_desktop_es_libre() {
        for p in [
            format!(r"{ROAM}\Claude2\a.json"),
            format!(r"{ROAM}\a\Claude\a.json"),
            format!(r"{LOCAL}\Packages\Claude_x\LocalState\a.json"),
            format!(r"{LOCAL}\Packages\Claude_x\LocalCache\Roaming\Otra\a.json"),
            format!(r"{LOCAL}\Packages\Claude_x\LocalCache\Roaming\Claude2\a.json"),
            format!(r"{LOCAL}\Packages\Otra_x\LocalCache\Roaming\Claude\a.json"),
            format!(r"{LOCAL}\Packages\Claude2\LocalCache\Roaming\Claude\a.json"),
        ] {
            assert_eq!(prot(&p, Access::Write), Protection::Free, "{p}");
        }
    }

    #[test]
    fn lo_que_se_parece_a_los_destinos_nuevos_es_libre() {
        for p in [
            format!(r"{ROAM}\npm2\a.cmd"),
            format!(r"{ROAM}\Claude2\otro.json"),
            format!(r"{ROAM}\Code\Cache\a"),
            format!(r"{ROAM}\Code\User2\settings.json"),
            format!(r"{LOCAL}\Packages\Otra.App_x\LocalState\settings.json"),
            format!(r"{LOCAL}\Packages\WindowsTerminal_x\LocalState\settings.json"),
            format!(r"{LOCAL}\Microsoft\Windows Terminal2\settings.json"),
            r"D:\OneDrive\Documentos\PowerShell2\a.ps1".to_string(),
        ] {
            assert_eq!(prot(&p, Access::Write), Protection::Free, "{p}");
        }
    }

    /// Con Documentos redirigida (OneDrive) los módulos y perfiles de PowerShell no cuelgan del perfil.
    #[test]
    fn con_documentos_redirigida_sus_modulos_y_perfiles_de_powershell_se_protegen() {
        const DOCS: &str = r"D:\OneDrive\Documentos";
        let kf = kf().with_documents(DOCS).expect("carpeta válida");
        let ask = |p: &str, access| {
            let r = Resolved {
                final_path: p.to_string(),
                links: 1,
                handle: None,
            };
            protection_windows(p, &r, access, &kf, &paths())
        };
        for rel in [
            r"PowerShell\Modules\m\m.psm1",
            r"WindowsPowerShell\Modules\m.psm1",
            r"PowerShell\Microsoft.PowerShell_profile.ps1",
            r"WindowsPowerShell\profile.ps1",
            r"powershell",
        ] {
            let p = format!(r"{DOCS}\{rel}");
            assert_eq!(ask(&p, Access::Write), Protection::Confirm, "{p}");
            assert_eq!(ask(&p, Access::Read), Protection::Free, "{p} al leer");
        }
        let libre = format!(r"{DOCS}\Notas\a.txt");
        assert_eq!(ask(&libre, Access::Write), Protection::Free, "{libre}");
        // Sin redirección la carpeta es la de siempre: `<perfil>\Documents`.
        assert_eq!(
            prot(
                &format!(r"{U}\Documents\PowerShell\Modules\m.psm1"),
                Access::Write
            ),
            Protection::Confirm
        );
    }

    #[test]
    fn with_documents_valida_la_carpeta() {
        for bad in ["", r"Documentos", r"\\srv\share", r"D:\a\", r"D:\a\..\b"] {
            let err = kf().with_documents(bad).expect_err(bad);
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{bad:?}");
        }
    }

    // ---- Enlaces colgantes (#129) ----

    /// Como el resolutor real sobre un disco de mentira: [`check_links`] con estos enlaces y, si la ruta
    /// o algo por encima de ella falta, `NotFound`.
    struct Disk {
        links: Vec<(String, String)>,
        missing: Vec<String>,
    }

    impl Disk {
        fn gone(&self, level: &str) -> bool {
            let level = norm(level);
            self.missing.iter().any(|m| level.starts_with(&norm(m)))
        }
    }

    impl PathResolver for Disk {
        fn resolve(&self, input: &str) -> io::Result<Resolved> {
            let mut path = input.to_string();
            check_links(input, &|level| {
                if self.gone(level) {
                    return Err(io::Error::from(io::ErrorKind::NotFound));
                }
                Ok(self
                    .links
                    .iter()
                    .find(|(from, _)| from.eq_ignore_ascii_case(level))
                    .map(|(_, to)| to.clone()))
            })?;
            for (from, to) in &self.links {
                if let Some(rest) = path.strip_prefix(from.as_str()) {
                    path = format!("{to}{rest}");
                }
            }
            if self.gone(&path) {
                return Err(io::Error::from(io::ErrorKind::NotFound));
            }
            Ok(Resolved {
                final_path: path,
                links: 1,
                handle: None,
            })
        }
    }

    const LINK: &str = r"C:\Users\x\Documents\union";

    /// Un enlace en [`LINK`] hacia `target`, que no existe.
    fn dangling(target: &str) -> Disk {
        Disk {
            links: vec![(LINK.to_string(), target.to_string())],
            missing: vec![target.to_string()],
        }
    }

    fn on_disk(input: &str, access: Access, disk: &Disk) -> Protection {
        protection_via(input, access, &kf(), &paths(), disk)
    }

    #[test]
    fn un_enlace_colgante_se_clasifica_por_su_destino_y_nunca_es_libre() {
        let free = dangling(r"D:\ido");
        for input in [
            LINK.to_string(),
            format!(r"{LINK}\a"),
            format!(r"{LINK}\a\b"),
        ] {
            for access in [Access::Read, Access::Write, Access::Search] {
                assert_eq!(
                    on_disk(&input, access, &free),
                    Protection::Confirm,
                    "{input} {access:?}"
                );
            }
        }
        let gcloud = dangling(&format!(r"{ROAM}\gcloud\nuevo"));
        for input in [
            LINK.to_string(),
            format!(r"{LINK}\a"),
            format!(r"{LINK}\a\b"),
        ] {
            assert_eq!(
                on_disk(&input, Access::Write, &gcloud),
                Protection::Never,
                "{input}"
            );
        }
        let config = dangling(&format!(r"{ROAM}\Dayana\config.toml"));
        assert_eq!(on_disk(LINK, Access::Write, &config), Protection::Never);
    }

    #[test]
    fn una_union_buena_con_un_archivo_nuevo_sigue_libre() {
        let disk = Disk {
            links: vec![(LINK.to_string(), r"D:\real".to_string())],
            missing: vec![r"D:\real\nuevo".to_string()],
        };
        for input in [format!(r"{LINK}\nuevo"), LINK.to_string()] {
            assert_eq!(
                on_disk(&input, Access::Write, &disk),
                Protection::Free,
                "{input}"
            );
        }
    }

    #[test]
    fn un_enlace_colgante_tras_una_union_buena_tambien_cuenta() {
        let disk = Disk {
            links: vec![
                (LINK.to_string(), r"D:\real".to_string()),
                (r"D:\real\roto".to_string(), format!(r"{ROAM}\gcloud")),
            ],
            missing: vec![format!(r"{ROAM}\gcloud")],
        };
        assert_eq!(
            on_disk(&format!(r"{LINK}\roto"), Access::Write, &disk),
            Protection::Never
        );
    }

    #[test]
    fn un_enlace_colgante_hacia_un_antepasado_de_lo_protegido_cuenta_al_cambiarlo() {
        let never = |d: &Disk| takes_never(LINK, &kf(), &paths(), d);
        let protected = |d: &Disk| takes_protected(LINK, &kf(), &paths(), d);
        // `AppData` queda por encima de `gcloud` y de los secretos.
        let appdata = dangling(&format!(r"{U}\AppData"));
        assert!(never(&appdata));
        // Bajo `ProgramData\Microsoft` está el menú Inicio, pero nada de «nunca».
        let program_data = dangling(r"C:\ProgramData\Microsoft");
        assert!(protected(&program_data));
        assert!(!never(&program_data));
    }

    #[test]
    fn un_enlace_colgante_a_traves_de_otro_enlace_no_queda_libre_al_escribir() {
        let disk = Disk {
            links: vec![
                (LINK.to_string(), r"D:\medio\ido".to_string()),
                (r"D:\medio".to_string(), r"D:\otro".to_string()),
            ],
            missing: vec![r"D:\otro\ido".to_string()],
        };
        for input in [LINK.to_string(), format!(r"{LINK}\nuevo")] {
            assert_eq!(
                on_disk(&input, Access::Write, &disk),
                Protection::Confirm,
                "{input}"
            );
        }
    }

    #[test]
    fn un_nombre_8_3_no_se_expande_en_la_politica() {
        // La política es pura: con el resolutor identidad `PROGRA~1` queda como está. En producción lo
        // expande el resolutor real (`GetFinalPathNameByHandleW`); aquí solo se fija lo que pasa sin él.
        let p = r"C:\PROGRA~1\Dayana\a.dll";
        assert_eq!(prot(p, Access::Write), Protection::Free);
        let r = FakeResolver::identity().map(p, r"C:\Program Files\Dayana\a.dll", 1);
        assert_eq!(via(p, Access::Write, &r), Protection::Confirm);
    }
}
