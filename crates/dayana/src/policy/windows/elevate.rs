//! Decisiones PURAS de `sudo` con UAC, `open` y la papelera en Windows (W-08a, parte 1; RF-05,
//! RF-08.3, ADR-66, A4, A5, A6, M7 y D-93).
//!
//! Sin `cfg`: no toca el disco ni el registro. Lo que depende del sistema (que un archivo exista, la
//! DACL de una carpeta, los valores del registro) entra como parámetro, para probarlo con dobles en
//! Linux. La parte 3 conecta esto con `ShellExecuteExW`, `IFileOperation` y el registro real.
//!
//! - [`sudo_exe`]: el `.exe` que se elevará, buscado en el PATH del SISTEMA.
//! - [`quote_args`]: la cadena de `lpParameters`, con el algoritmo de `CommandLineToArgvW`.
//! - [`uac_allows`]: si UAC está activo (D-93).
//! - [`winget_exe`]: el `winget.exe` real de `WindowsApps`, no el alias del usuario.
//! - [`open_url_risk`]: el riesgo de abrir una URL con `ShellExecuteExW("open")` (A6).
//! - [`open_path_risk`]: el riesgo de abrir una ruta con `ShellExecuteExW("open")` (A6).
//! - [`trash_check`]: cuándo no se manda algo a la papelera.
//! - [`elevation_detail`]: la línea del registro de acciones (RF-08.3).

use crate::policy::risk::{Reason, Risk};

// Motivos de rechazo. Son constantes para que las pruebas distingan POR QUÉ se rechaza.

/// El nombre de `sudo` no es un nombre suelto (lleva `\`, `/`, `:`, controles, o acaba en punto o espacio).
pub const SUDO_NAME_INVALID: &str = "el programa de sudo tiene que ser un nombre suelto, sin ruta";
/// `sudo` solo eleva un `.exe`.
pub const SUDO_NOT_EXE: &str = "sudo solo puede elevar un .exe";
/// No hay ese `.exe` en el PATH del sistema.
pub const SUDO_NOT_FOUND: &str = "no hay ese programa en el PATH del sistema";
/// El exe está en una carpeta que escribe un usuario sin privilegios.
pub const SUDO_NOT_ADMIN_DIR: &str =
    "el programa está en una carpeta que no solo escriben los administradores";
/// Un argumento lleva `"`, `%`, NUL o un salto de línea.
pub const ARG_FORBIDDEN: &str =
    "un argumento lleva un carácter no permitido (\", %, NUL o salto de línea)";
/// `EnableLUA = 0`: UAC está desactivado (D-93).
pub const UAC_DISABLED: &str = "UAC está desactivado en este equipo; sudo no se ejecuta";
/// `ConsentPromptBehaviorAdmin = 0`: la elevación no pide consentimiento (D-93).
pub const UAC_CONSENT_OFF: &str = "UAC no pide consentimiento en este equipo; sudo no se ejecuta";
/// No se pudo leer la configuración de UAC (falla cerrado).
pub const UAC_UNREADABLE: &str = "no se pudo leer la configuración de UAC; sudo no se ejecuta";
/// La carpeta de `winget` no es la del paquete `Microsoft.DesktopAppInstaller` de `WindowsApps`.
pub const WINGET_BAD_DIR: &str = "winget no está en la carpeta del paquete de Windows";
/// La carpeta del paquete de `winget` la puede escribir un usuario sin privilegios.
pub const WINGET_NOT_ADMIN_DIR: &str =
    "la carpeta de winget no solo la escriben los administradores";
/// URL con más de 256 caracteres.
pub const OPEN_TOO_LONG: &str = "la URL tiene más de 256 caracteres";
/// Un esquema que no es `http(s)` (`file:`, `ms-*:`, `search-ms:`…).
pub const OPEN_SCHEME: &str = "solo se abren URL http o https";
/// Una ruta de red (UNC): abrirla filtra credenciales NTLM.
pub const OPEN_UNC: &str = "no se abren rutas de red";
/// Una URL mal formada (controles, espacios, sin servidor).
pub const OPEN_BAD_URL: &str = "la URL no es válida";
/// El destino o un antepasado es un punto de reanálisis.
pub const TRASH_REPARSE: &str = "la ruta pasa por un enlace o punto de reanálisis; no se borra";
/// El volumen no tiene papelera: borrar sería definitivo.
pub const TRASH_NO_BIN: &str = "el volumen no tiene papelera; no se borra";
/// Ruta vacía o con caracteres de control al abrirla con `ShellExecuteExW("open")`.
pub const OPEN_BAD_PATH: &str = "la ruta no es válida";
/// Ruta vacía o relativa.
pub const TRASH_BAD_PATH: &str = "la ruta tiene que ser absoluta";

/// Por qué se rechaza una elevación o un borrado a la papelera (#107). Cada variante tiene su texto
/// (las constantes de arriba); a `&'static str` se convierte con `From` para el mensaje al modelo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ElevateError {
    SudoNameInvalid,
    SudoNotExe,
    SudoNotFound,
    SudoNotAdminDir,
    ArgForbidden,
    UacDisabled,
    UacConsentOff,
    UacUnreadable,
    WingetBadDir,
    WingetNotAdminDir,
    TrashReparse,
    TrashNoBin,
    TrashBadPath,
}

impl ElevateError {
    pub const fn text(self) -> &'static str {
        match self {
            Self::SudoNameInvalid => SUDO_NAME_INVALID,
            Self::SudoNotExe => SUDO_NOT_EXE,
            Self::SudoNotFound => SUDO_NOT_FOUND,
            Self::SudoNotAdminDir => SUDO_NOT_ADMIN_DIR,
            Self::ArgForbidden => ARG_FORBIDDEN,
            Self::UacDisabled => UAC_DISABLED,
            Self::UacConsentOff => UAC_CONSENT_OFF,
            Self::UacUnreadable => UAC_UNREADABLE,
            Self::WingetBadDir => WINGET_BAD_DIR,
            Self::WingetNotAdminDir => WINGET_NOT_ADMIN_DIR,
            Self::TrashReparse => TRASH_REPARSE,
            Self::TrashNoBin => TRASH_NO_BIN,
            Self::TrashBadPath => TRASH_BAD_PATH,
        }
    }
}

impl std::fmt::Display for ElevateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.text())
    }
}

impl From<ElevateError> for &'static str {
    fn from(e: ElevateError) -> Self {
        e.text()
    }
}

/// Ruta absoluta con letra de unidad (`C:\…`; con `slash` también `C:/…`).
fn is_drive_abs(p: &str, slash: bool) -> bool {
    let b = p.as_bytes();
    b.len() >= 3
        && b[0].is_ascii_alphabetic()
        && b[1] == b':'
        && (b[2] == b'\\' || (slash && b[2] == b'/'))
}

/// Un `.exe` elevable ya validado: la ruta sale de esta función y no del texto del modelo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElevatedExe {
    path: String,
}

impl ElevatedExe {
    /// La ruta absoluta del `.exe`.
    pub fn path(&self) -> &str {
        &self.path
    }
}

/// `.exe` de `sudo` (A4). `name` es un nombre suelto (sin `\`, `/` ni `:`); sin extensión se busca
/// `<name>.exe`, y cualquier extensión que no sea `.exe` se rechaza. Se busca en `path_dirs` (el PATH
/// del SISTEMA, ya expandido), saltando las carpetas vacías o relativas. El primero que existe tiene que
/// estar en una carpeta `admin_only`; si no, se rechaza sin seguir buscando (sería otra imagen distinta
/// de la que resolvería el sistema).
pub fn sudo_exe(
    name: &str,
    path_dirs: &[String],
    exists: &dyn Fn(&str) -> bool,
    admin_only: &dyn Fn(&str) -> bool,
) -> Result<ElevatedExe, ElevateError> {
    // Windows quita los puntos y espacios finales: `reg.bat.` ejecutaría `reg.bat`.
    if name.is_empty()
        || name.contains(['\\', '/', ':'])
        || name.chars().any(char::is_control)
        || name.ends_with(['.', ' '])
    {
        return Err(ElevateError::SudoNameInvalid);
    }
    let file = match name.rsplit_once('.') {
        None => format!("{name}.exe"),
        Some((_, ext)) if ext.eq_ignore_ascii_case("exe") => name.to_string(),
        Some(_) => return Err(ElevateError::SudoNotExe),
    };
    for dir in path_dirs {
        if !is_drive_abs(dir, false) || dir.split('\\').any(|c| c == "..") {
            continue;
        }
        let base = dir.trim_end_matches('\\');
        let full = format!("{base}\\{file}");
        if exists(&full) {
            // La raíz de una unidad (`C:`) vuelve a ser `C:\` para quien la compruebe.
            let folder = if base.len() == 2 {
                format!("{base}\\")
            } else {
                base.to_string()
            };
            return if admin_only(&folder) {
                Ok(ElevatedExe { path: full })
            } else {
                Err(ElevateError::SudoNotAdminDir)
            };
        }
    }
    Err(ElevateError::SudoNotFound)
}

/// La cadena de `lpParameters`: argumentos citados con el algoritmo de `CommandLineToArgvW` (comillas si
/// hay espacio, tabulador o el argumento está vacío; las barras antes de las comillas de cierre se
/// duplican). Rechaza `"`, `%`, NUL, `\n` y `\r`.
pub fn quote_args(args: &[String]) -> Result<String, ElevateError> {
    if args
        .iter()
        .any(|a| a.contains(['"', '%', '\0', '\n', '\r']))
    {
        return Err(ElevateError::ArgForbidden);
    }
    let quoted: Vec<String> = args
        .iter()
        .map(|a| {
            if a.is_empty() || a.contains([' ', '\t']) {
                // Sin comillas dentro, solo las barras finales preceden a la comilla de cierre.
                let slashes = a.len() - a.trim_end_matches('\\').len();
                format!("\"{a}{}\"", "\\".repeat(slashes))
            } else {
                a.clone()
            }
        })
        .collect();
    Ok(quoted.join(" "))
}

/// UAC tiene que estar activo (M7, D-93): solo `EnableLUA = 1` vale; `ConsentPromptBehaviorAdmin = 0`
/// rechaza, y un valor ausente o ilegible (`None`) también (falla cerrado).
pub fn uac_allows(
    enable_lua: Option<u32>,
    consent_prompt_admin: Option<u32>,
) -> Result<(), ElevateError> {
    match (enable_lua, consent_prompt_admin) {
        (None, _) | (_, None) => Err(ElevateError::UacUnreadable),
        (Some(1), Some(0)) => Err(ElevateError::UacConsentOff),
        (Some(1), _) => Ok(()),
        (Some(_), _) => Err(ElevateError::UacDisabled),
    }
}

/// `winget.exe` real (ADR-66): solo acepta `<…>\WindowsApps\Microsoft.DesktopAppInstaller_<…>__8wekyb3d8bbwe`
/// **colocado exactamente bajo el `program_files` del sistema**, y devuelve `<appx_dir>\winget.exe`. Rechaza
/// `None`, el alias del usuario, las rutas relativas, UNC o con `..`, y una carpeta que no sea de
/// administradores. La DACL se comprueba fuera (parte 3).
// shortcut: la sonda de `WindowsApps` solo acepta el paquete `Microsoft.DesktopAppInstaller` bajo el `Program Files` del sistema, con ese editor (`8wekyb3d8bbwe`); si Windows lo mueve (otro volumen, otro editor) `winget` se rechaza (falla cerrado); ampliar si se ve en un PC real
pub fn winget_exe(
    appx_dir: Option<&str>,
    program_files: Option<&str>,
    admin_only: &dyn Fn(&str) -> bool,
) -> Result<ElevatedExe, ElevateError> {
    let dir = appx_dir.ok_or(ElevateError::WingetBadDir)?;
    let parts: Vec<&str> = dir.split('\\').collect();
    let (apps, package) = match parts.as_slice() {
        [.., apps, package] => (*apps, *package),
        _ => return Err(ElevateError::WingetBadDir),
    };
    // La carpeta del paquete tiene que estar justo bajo `<program_files>\WindowsApps`: el prefijo con la
    // barra impide que `C:\Users\x\WindowsApps` cuele aunque `program_files` sea `C:\Users\x`.
    let expected = program_files
        .filter(|pf| !pf.is_empty())
        .map(|pf| format!("{}\\WindowsApps\\", pf.trim_end_matches('\\')));
    let ok = is_drive_abs(dir, false)
        && !dir.contains('/')
        && !parts.contains(&"..")
        && apps.eq_ignore_ascii_case("WindowsApps")
        && package.starts_with("Microsoft.DesktopAppInstaller_")
        && package.ends_with("__8wekyb3d8bbwe")
        && expected.is_some_and(|prefix| {
            dir.get(..prefix.len())
                .is_some_and(|head| head.eq_ignore_ascii_case(&prefix))
                && dir.len() > prefix.len()
                // Hijo directo: nada más entre `WindowsApps\` y el nombre del paquete.
                && !dir.as_bytes()[prefix.len()..].contains(&b'\\')
        });
    if !ok {
        return Err(ElevateError::WingetBadDir);
    }
    // La carpeta del paquete (donde vive `winget.exe`) tiene que ser de administradores.
    if !admin_only(dir) {
        return Err(ElevateError::WingetNotAdminDir);
    }
    Ok(ElevatedExe {
        path: format!("{dir}\\winget.exe"),
    })
}

/// Extensiones de datos que `ShellExecuteExW("open")` muestra en vez de ejecutar (lista blanca de
/// ADR-70, decisión del mantenedor del 2026-12-05, #38).
const DATA_EXT: &[&str] = &[
    "txt", "md", "pdf", "png", "jpg", "jpeg", "gif", "webp", "bmp", "mp3", "flac", "wav", "ogg",
    "mp4", "mkv", "webm", "csv", "json", "log",
];

/// Una ruta de red (UNC) en cualquiera de sus formas (`\\`, `//`, `\/`): abrirla filtra credenciales.
fn is_unc(p: &str) -> bool {
    let b = p.as_bytes();
    b.len() >= 2 && (b[0] == b'\\' || b[0] == b'/') && (b[1] == b'\\' || b[1] == b'/')
}

/// Un esquema al principio (`http:`, `ms-settings:`): 2+ caracteres válidos antes del primer `:`.
/// Una sola letra antes del `:` es una unidad (`C:`), no un esquema.
fn has_scheme(p: &str) -> bool {
    match p.find(':') {
        Some(i) if i >= 2 => p[..i]
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '-' || c == '.'),
        _ => false,
    }
}

/// Un flujo NTFS: un `:` después de la letra de unidad (`C:\a\x.exe:s`).
fn has_stream(p: &str) -> bool {
    let b = p.as_bytes();
    b.len() > 2 && b[0].is_ascii_alphabetic() && b[1] == b':' && p[2..].contains(':')
}

/// Si la extensión del nombre del archivo está en [`DATA_EXT`], sin distinguir mayúsculas.
fn has_data_ext(p: &str) -> bool {
    let name = p.rsplit(['\\', '/']).next().unwrap_or(p);
    match name.rsplit_once('.') {
        Some((_, ext)) => DATA_EXT.iter().any(|e| ext.eq_ignore_ascii_case(e)),
        None => false,
    }
}

/// Tras `http(s)://`, la autoridad va hasta `/`, `?` o `#`. El nombre de servidor (sin puerto) tiene
/// que ser no vacío y no se admite ningún `@`: el usuario engaña sobre el host real y `normalize_url`
/// lo rechaza, así que pedir aprobación no serviría.
fn http_url_has_server(rest: &str) -> bool {
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    if authority.contains('@') {
        false
    } else if authority.starts_with('[') {
        authority.find(']').is_some_and(|i| i > 1)
    } else {
        !authority.split(':').next().unwrap_or(authority).is_empty()
    }
}

/// Riesgo de abrir `target` como URL con `ShellExecuteExW("open")` (A6). Solo se abre sin preguntar
/// una URL `http(s)` válida de 256 caracteres o menos; cualquier otro esquema, una ruta de red o una
/// orden suelta que el shell pudiera interpretar se rechaza.
pub fn open_url_risk(target: &str) -> Risk {
    if target.chars().count() > 256 {
        return Risk::Deny(OPEN_TOO_LONG);
    }
    if is_unc(target) {
        return Risk::Deny(OPEN_UNC);
    }
    // Solo `http(s)` pasa; el resto (otro esquema, `calc`, una ruta, un CLSID) se niega.
    let lower = target.to_ascii_lowercase();
    let prefix_len = if lower.starts_with("https://") {
        8
    } else if lower.starts_with("http://") {
        7
    } else {
        return Risk::Deny(OPEN_SCHEME);
    };
    // Los caracteres que `cmd` o `ShellExecuteExW` ven como especiales, los de control, el espacio,
    // una URL sin servidor y una con usuario se niegan.
    let rest = &target[prefix_len..];
    if target.contains(['"', '<', '>', '^', '|', '`', '\\'])
        || target
            .chars()
            .any(|c| c == ' ' || dayana_common::is_unsafe_char(c))
        || rest.is_empty()
        || rest.starts_with('/')
        || !http_url_has_server(rest)
    {
        return Risk::Deny(OPEN_BAD_URL);
    }
    Risk::Allow
}

/// Riesgo de abrir `path` con `ShellExecuteExW("open")` (A6). `is_dir` lo resuelve quien llama;
/// se evalúa SOLO después de los `Deny`, para no tocar el disco (un `stat` de una UNC `\\srv\x`
/// conectaría por SMB y filtraría NTLM) cuando la ruta ya está negada. Un dato de la lista blanca
/// [`DATA_EXT`] se abre sin preguntar; lo demás (ejecutables, lanzadores, sin extensión, flujos NTFS
/// y carpetas con un CLSID del shell) pide confirmación.
pub fn open_path_risk(path: &str, is_dir: &dyn Fn() -> bool) -> Risk {
    if path.is_empty() || path.chars().any(char::is_control) {
        return Risk::Deny(OPEN_BAD_PATH);
    }
    if is_unc(path) {
        return Risk::Deny(OPEN_UNC);
    }
    if has_scheme(path) {
        return Risk::Deny(OPEN_SCHEME);
    }
    if is_dir() {
        // Una carpeta con `.{` es un CLSID del shell (ejecuta algo al abrirla) y una con `:` tras la
        // unidad lleva un flujo NTFS; ninguna de las dos se abre sin preguntar.
        if path.contains(".{") || has_stream(path) {
            return Risk::Confirm(Reason::Execute);
        }
        // Windows recorta punto o espacio final: la carpeta abierta sería otra.
        let trimmed = path.trim_end_matches(['\\', '/']);
        if trimmed.ends_with(['.', ' ']) {
            return Risk::Confirm(Reason::Execute);
        }
        return Risk::Allow;
    }
    // Un flujo NTFS o un archivo sin extensión de la lista blanca: confirmación.
    if has_stream(path) || !has_data_ext(path) {
        return Risk::Confirm(Reason::Execute);
    }
    Risk::Allow
}

/// Si se puede mandar `path` a la papelera: no con un punto de reanálisis en el destino o en un
/// antepasado, ni en un volumen sin papelera.
pub fn trash_check(
    path: &str,
    reparse_in_path_or_ancestor: bool,
    volume_has_bin: bool,
) -> Result<(), ElevateError> {
    if !is_drive_abs(path, true) {
        Err(ElevateError::TrashBadPath)
    } else if reparse_in_path_or_ancestor {
        Err(ElevateError::TrashReparse)
    } else if !volume_has_bin {
        Err(ElevateError::TrashNoBin)
    } else {
        Ok(())
    }
}

/// El detalle de una elevación para el registro de acciones (RF-08.3): un JSON de una línea con las
/// claves `exe`, `sha256`, `params`, `result`, `approval` y, si lo hay, `motivo`, sin caracteres de
/// control.
pub fn elevation_detail(
    exe: &str,
    sha256_hex: &str,
    params: &str,
    result: &str,
    approval: &str,
    motive: Option<&str>,
) -> String {
    let mut detail = serde_json::json!({
        "exe": exe,
        "sha256": sha256_hex,
        "params": params,
        "result": result,
        "approval": approval,
    });
    if let Some(motive) = motive {
        detail["motivo"] = motive.into();
    }
    let json = detail.to_string();
    // serde_json deja pasar DEL, C1, bidi e invisibles en UTF-8; los sustituimos por `\uXXXX` (par
    // sustituto UTF-16 fuera del BMP) para que el registro sea legible y seguro al parsearlo.
    json.chars()
        .fold(String::with_capacity(json.len()), |mut out, c| {
            if c.is_control() || dayana_common::is_unsafe_char(c) {
                let u = u32::from(c);
                if u > 0xFFFF {
                    let w = u - 0x1_0000;
                    out.push_str(&format!("\\u{:04x}", 0xD800 + (w >> 10)));
                    out.push_str(&format!("\\u{:04x}", 0xDC00 + (w & 0x3FF)));
                } else {
                    out.push_str(&format!("\\u{:04x}", u));
                }
            } else {
                out.push(c);
            }
            out
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SYS32: &str = r"C:\Windows\System32";

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| (*x).to_string()).collect()
    }

    /// Sin barra final y en minúsculas: así los dobles aguantan `C:\Windows\` y `C:\WINDOWS`.
    fn key(p: &str) -> String {
        p.trim_end_matches('\\').to_lowercase()
    }

    /// Doble de `exists`: solo existen estas rutas completas.
    fn exists_in<'a>(files: &'a [&'a str]) -> impl Fn(&str) -> bool + 'a {
        move |p| files.iter().any(|f| key(f) == key(p))
    }

    /// Doble de `admin_only`: solo estas carpetas.
    fn admin_in<'a>(dirs: &'a [&'a str]) -> impl Fn(&str) -> bool + 'a {
        move |d| dirs.iter().any(|x| key(x) == key(d))
    }

    /// La ruta de un `ElevatedExe` como `String`, para poder compararla como antes.
    fn exe_path(r: Result<ElevatedExe, ElevateError>) -> Result<String, ElevateError> {
        r.map(|e| e.path().to_string())
    }

    fn sys_only(name: &str) -> Result<String, ElevateError> {
        exe_path(sudo_exe(
            name,
            &s(&[SYS32]),
            &exists_in(&[r"C:\Windows\System32\reg.exe"]),
            &admin_in(&[SYS32]),
        ))
    }

    #[test]
    fn cada_error_de_elevacion_tiene_su_texto() {
        use ElevateError::*;
        // Las 13 variantes con su constante: un `match` sin comodín obliga a añadir la nueva aquí.
        let all = [
            SudoNameInvalid,
            SudoNotExe,
            SudoNotFound,
            SudoNotAdminDir,
            ArgForbidden,
            UacDisabled,
            UacConsentOff,
            UacUnreadable,
            WingetBadDir,
            WingetNotAdminDir,
            TrashReparse,
            TrashNoBin,
            TrashBadPath,
        ];
        for e in all {
            let want = match e {
                SudoNameInvalid => SUDO_NAME_INVALID,
                SudoNotExe => SUDO_NOT_EXE,
                SudoNotFound => SUDO_NOT_FOUND,
                SudoNotAdminDir => SUDO_NOT_ADMIN_DIR,
                ArgForbidden => ARG_FORBIDDEN,
                UacDisabled => UAC_DISABLED,
                UacConsentOff => UAC_CONSENT_OFF,
                UacUnreadable => UAC_UNREADABLE,
                WingetBadDir => WINGET_BAD_DIR,
                WingetNotAdminDir => WINGET_NOT_ADMIN_DIR,
                TrashReparse => TRASH_REPARSE,
                TrashNoBin => TRASH_NO_BIN,
                TrashBadPath => TRASH_BAD_PATH,
            };
            assert_eq!(e.to_string(), want, "{e:?}");
            assert_eq!(<&str>::from(e), want, "{e:?}");
            assert_eq!(e.text(), want, "{e:?}");
        }
        let texts: std::collections::HashSet<String> =
            all.iter().map(ToString::to_string).collect();
        assert_eq!(texts.len(), all.len());
    }

    // ---- sudo_exe ----

    #[test]
    fn sudo_exe_resuelve_un_exe_del_sistema_con_o_sin_extension() {
        let want = r"C:\Windows\System32\reg.exe";
        assert_eq!(sys_only("reg").as_deref(), Ok(want));
        assert_eq!(sys_only("reg.exe").as_deref(), Ok(want));
        let upper = sys_only("REG.EXE").expect("REG.EXE vale");
        assert!(upper.eq_ignore_ascii_case(want), "{upper}");
        // Una barra final en la carpeta del PATH no duplica la separación.
        let dirs = s(&[r"C:\Windows\System32\"]);
        let got = exe_path(sudo_exe(
            "reg",
            &dirs,
            &exists_in(&[r"C:\Windows\System32\reg.exe"]),
            &admin_in(&[SYS32]),
        ));
        assert_eq!(got.as_deref(), Ok(want));
    }

    #[test]
    fn sudo_exe_rechaza_lo_que_no_es_un_exe_aunque_exista_y_sea_de_admin() {
        // Existe todo y todo es de administradores: lo único que puede rechazar es la extensión.
        let always = |_: &str| true;
        for name in [
            "reg.bat",
            "reg.cmd",
            "reg.ps1",
            "reg.lnk",
            "reg.msi",
            "reg.vbs",
            "reg.js",
            "reg.hta",
            "reg.com",
            "reg.scr",
            "reg.dll",
            "reg.txt",
            "REG.BAT",
            "reg.exe.bat",
            "reg.bat.exe.cmd",
        ] {
            assert_eq!(
                sudo_exe(name, &s(&[SYS32]), &always, &always),
                Err(ElevateError::SudoNotExe),
                "{name}"
            );
        }
        // Windows quita los puntos y espacios finales: `reg.bat.` ejecutaría `reg.bat`.
        for name in ["reg.bat.", "reg.bat ", "reg ", "reg."] {
            assert!(
                sudo_exe(name, &s(&[SYS32]), &always, &always).is_err(),
                "{name:?}"
            );
        }
        // La pareja: el mismo doble acepta el `.exe`.
        assert!(sudo_exe("reg.exe", &s(&[SYS32]), &always, &always).is_ok());
    }

    #[test]
    fn sudo_exe_solo_acepta_nombres_sueltos_y_no_toca_el_disco_si_no_lo_es() {
        let boom = |_: &str| -> bool { unreachable!("un nombre inválido no se busca") };
        for name in [
            "",
            r"..\reg.exe",
            r"C:\Windows\System32\reg.exe",
            r"sub\reg.exe",
            "sub/reg.exe",
            "C:reg.exe",
            "reg:ads.exe",
            "re\0g.exe",
            "re\ng.exe",
        ] {
            assert_eq!(
                sudo_exe(name, &s(&[SYS32]), &boom, &boom),
                Err(ElevateError::SudoNameInvalid),
                "{name:?}"
            );
        }
    }

    #[test]
    fn sudo_exe_rechaza_un_exe_fuera_de_las_carpetas_de_administrador() {
        let user_bin = r"C:\Users\x\bin";
        let got = sudo_exe(
            "reg",
            &s(&[user_bin]),
            &exists_in(&[r"C:\Users\x\bin\reg.exe"]),
            &admin_in(&[SYS32]),
        );
        assert_eq!(got, Err(ElevateError::SudoNotAdminDir));
        // El alias de `WindowsApps` del usuario tampoco.
        let alias = r"C:\Users\x\AppData\Local\Microsoft\WindowsApps";
        let got = sudo_exe(
            "winget",
            &s(&[alias]),
            &exists_in(&[r"C:\Users\x\AppData\Local\Microsoft\WindowsApps\winget.exe"]),
            &admin_in(&[SYS32]),
        );
        assert_eq!(got, Err(ElevateError::SudoNotAdminDir));
    }

    #[test]
    fn sudo_exe_no_sigue_buscando_tras_el_primero_que_existe() {
        // El primero que existe es el del usuario: no se salta al de System32, que sí sería válido.
        let dirs = s(&[r"C:\Users\x\bin", SYS32]);
        let exists = exists_in(&[r"C:\Users\x\bin\reg.exe", r"C:\Windows\System32\reg.exe"]);
        let got = exe_path(sudo_exe("reg", &dirs, &exists, &admin_in(&[SYS32])));
        assert_eq!(got, Err(ElevateError::SudoNotAdminDir));
        // La pareja: si el del usuario no existe, se llega al de System32.
        let exists = exists_in(&[r"C:\Windows\System32\reg.exe"]);
        let got = exe_path(sudo_exe("reg", &dirs, &exists, &admin_in(&[SYS32])));
        assert_eq!(got.as_deref(), Ok(r"C:\Windows\System32\reg.exe"));
    }

    #[test]
    fn sudo_exe_respeta_el_orden_del_path() {
        let dirs = s(&[r"C:\Windows", SYS32]);
        let exists = exists_in(&[r"C:\Windows\reg.exe", r"C:\Windows\System32\reg.exe"]);
        let got = exe_path(sudo_exe(
            "reg",
            &dirs,
            &exists,
            &admin_in(&[r"C:\Windows", SYS32]),
        ));
        assert_eq!(got.as_deref(), Ok(r"C:\Windows\reg.exe"));
    }

    #[test]
    fn sudo_exe_salta_las_carpetas_vacias_y_relativas() {
        // Todo existe en todas partes, pero solo `C:\Windows…` es de administradores: si una carpeta
        // relativa o vacía se mirara, daría `SUDO_NOT_ADMIN_DIR` en vez de llegar a System32.
        let dirs = s(&["", "tools", r".\bin", r"..\x", "   ", SYS32]);
        let exists = |p: &str| p.to_lowercase().ends_with("reg.exe");
        let admin = |d: &str| d.to_lowercase().starts_with(r"c:\windows");
        let got = exe_path(sudo_exe("reg", &dirs, &exists, &admin));
        assert_eq!(got.as_deref(), Ok(r"C:\Windows\System32\reg.exe"));
    }

    #[test]
    fn sudo_exe_sin_resultado_da_no_encontrado() {
        let got = exe_path(sudo_exe(
            "nada",
            &s(&[SYS32]),
            &exists_in(&[]),
            &admin_in(&[SYS32]),
        ));
        assert_eq!(got, Err(ElevateError::SudoNotFound));
        let got = exe_path(sudo_exe(
            "reg",
            &[],
            &exists_in(&[r"C:\Windows\System32\reg.exe"]),
            &admin_in(&[SYS32]),
        ));
        assert_eq!(got, Err(ElevateError::SudoNotFound));
    }

    // ---- quote_args ----

    /// Análisis documentado de `CommandLineToArgvW` / MSVCRT para los parámetros (sin el `argv[0]`):
    /// separan los espacios y tabuladores fuera de comillas; `2n` barras y una comilla dan `n` barras y
    /// abren o cierran comillas; `2n+1` barras y una comilla dan `n` barras y una comilla literal; las
    /// barras que no preceden a una comilla son literales.
    fn parse_args_like_windows(line: &str) -> Vec<String> {
        let c: Vec<char> = line.chars().collect();
        let blank = |ch: char| ch == ' ' || ch == '\t';
        let (mut i, mut out) = (0, Vec::new());
        loop {
            while i < c.len() && blank(c[i]) {
                i += 1;
            }
            if i >= c.len() {
                return out;
            }
            let (mut arg, mut quoted) = (String::new(), false);
            while i < c.len() {
                match c[i] {
                    '\\' => {
                        let mut n = 0;
                        while i < c.len() && c[i] == '\\' {
                            n += 1;
                            i += 1;
                        }
                        if i < c.len() && c[i] == '"' {
                            arg.push_str(&"\\".repeat(n / 2));
                            if n % 2 == 1 {
                                arg.push('"');
                            } else {
                                quoted = !quoted;
                            }
                            i += 1;
                        } else {
                            arg.push_str(&"\\".repeat(n));
                        }
                    }
                    '"' => {
                        quoted = !quoted;
                        i += 1;
                    }
                    ch if blank(ch) && !quoted => break,
                    ch => {
                        arg.push(ch);
                        i += 1;
                    }
                }
            }
            out.push(arg);
        }
    }

    /// El analizador de la prueba también se prueba: si estuviera mal, la ida y vuelta no probaría nada.
    #[test]
    fn el_analizador_de_la_prueba_sigue_la_regla_documentada() {
        let p = parse_args_like_windows;
        assert_eq!(p(""), Vec::<String>::new());
        assert_eq!(p("a b"), ["a", "b"]);
        assert_eq!(p("  a \t b  "), ["a", "b"]);
        assert_eq!(p(r#""a b" c"#), ["a b", "c"]);
        assert_eq!(p(r#""""#), [""]);
        assert_eq!(p(r#"a\"b"#), [r#"a"b"#]);
        assert_eq!(p(r#""a b\\""#), [r"a b\"]);
        assert_eq!(p(r"a\\b"), [r"a\\b"]);
        assert_eq!(p(r#""a b\\\"c""#), [r#"a b\"c"#]);
    }

    #[test]
    fn quote_args_da_la_cadena_exacta_de_la_regla() {
        let q = |a: &[&str]| quote_args(&s(a));
        assert_eq!(q(&[]).as_deref(), Ok(""));
        assert_eq!(q(&["a", "b"]).as_deref(), Ok("a b"));
        assert_eq!(q(&["a b"]).as_deref(), Ok(r#""a b""#));
        assert_eq!(q(&["a\tb"]).as_deref(), Ok("\"a\tb\""));
        assert_eq!(q(&[""]).as_deref(), Ok(r#""""#));
        assert_eq!(q(&["a", "", "b"]).as_deref(), Ok(r#"a "" b"#));
        // Las barras solo se duplican antes de la comilla de cierre, y solo si hay comillas.
        assert_eq!(q(&[r"C:\dir\"]).as_deref(), Ok(r"C:\dir\"));
        assert_eq!(q(&[r"a b\"]).as_deref(), Ok(r#""a b\\""#));
        assert_eq!(q(&[r"a b\\"]).as_deref(), Ok(r#""a b\\\\""#));
        assert_eq!(q(&[r"a\\b"]).as_deref(), Ok(r"a\\b"));
        assert_eq!(
            q(&[r"C:\Program Files\x y"]).as_deref(),
            Ok(r#""C:\Program Files\x y""#)
        );
        // Los metacaracteres del intérprete no importan: no hay intérprete (ShellExecuteExW va directo).
        assert_eq!(
            q(&["a&b", "c|d", "e^f", "g'h"]).as_deref(),
            Ok("a&b c|d e^f g'h")
        );
    }

    #[test]
    fn quote_args_hace_ida_y_vuelta_con_los_casos_dificiles() {
        for args in [
            vec!["a b"],
            vec![r"C:\dir\"],
            vec![r"a b\"],
            vec![r"a b\\"],
            vec![r"a\\b"],
            vec![""],
            vec!["", ""],
            vec!["a", "", "b"],
            vec!["ñandú año", "😀 emoji", "日本語"],
            vec!["x\ty", "\t", " "],
            vec![r"C:\Program Files\Dayana\", r"D:\a b\c d\"],
            vec!["/f", "/v", "HKLM\\Software\\X Y", "valor con espacios"],
        ] {
            let owned = s(&args);
            let line = quote_args(&owned).expect("sin caracteres prohibidos");
            assert_eq!(parse_args_like_windows(&line), owned, "{line:?}");
        }
    }

    /// Todas las cadenas de hasta 4 símbolos con espacios, tabuladores, barras y Unicode, solas y en
    /// pares: la regla de las barras no tiene casos sueltos.
    #[test]
    fn quote_args_hace_ida_y_vuelta_con_todas_las_cadenas_cortas() {
        let alphabet = ['a', ' ', '\\', '\t', 'ñ', '😀'];
        let mut all = vec![String::new()];
        let mut layer = vec![String::new()];
        for _ in 0..4 {
            layer = layer
                .iter()
                .flat_map(|w| alphabet.iter().map(move |c| format!("{w}{c}")))
                .collect();
            all.extend(layer.iter().cloned());
        }
        for a in &all {
            let one = vec![a.clone()];
            let line = quote_args(&one).expect("válido");
            assert_eq!(parse_args_like_windows(&line), one, "{a:?} -> {line:?}");
        }
        let short: Vec<&String> = all.iter().filter(|w| w.chars().count() <= 2).collect();
        for a in &short {
            for b in &short {
                let two = vec![(*a).clone(), (*b).clone()];
                let line = quote_args(&two).expect("válido");
                assert_eq!(
                    parse_args_like_windows(&line),
                    two,
                    "{a:?} {b:?} -> {line:?}"
                );
            }
        }
    }

    #[test]
    fn quote_args_rechaza_comillas_porcentaje_nul_y_saltos_de_linea() {
        for bad in [
            "a\"b", "\"", "%PATH%", "100%", "a\0b", "\0", "a\nb", "a\rb", "\r\n",
        ] {
            // En cualquier posición de la lista, no solo en la primera.
            for args in [
                vec![bad],
                vec!["ok", bad],
                vec![bad, "ok"],
                vec!["ok", bad, "ok"],
            ] {
                assert_eq!(
                    quote_args(&s(&args)),
                    Err(ElevateError::ArgForbidden),
                    "{args:?}"
                );
            }
        }
        // La pareja: sin esos caracteres pasa, con otros controles como el tabulador incluidos.
        assert!(quote_args(&s(&["ok", "a\tb", "ñ"])).is_ok());
    }

    // ---- uac_allows ----

    #[test]
    fn uac_activo_con_consentimiento_se_acepta() {
        for consent in 1..=5 {
            assert_eq!(
                uac_allows(Some(1), Some(consent)),
                Ok(()),
                "consent {consent}"
            );
        }
    }

    #[test]
    fn uac_desactivado_se_rechaza() {
        assert_eq!(uac_allows(Some(0), Some(5)), Err(ElevateError::UacDisabled));
        assert_eq!(uac_allows(Some(0), Some(2)), Err(ElevateError::UacDisabled));
        // Con las dos cosas mal, también se rechaza.
        assert!(uac_allows(Some(0), Some(0)).is_err());
    }

    #[test]
    fn uac_solo_enable_lua_1_cuenta_como_activo() {
        for lua in [2u32, u32::MAX] {
            assert_eq!(
                uac_allows(Some(lua), Some(5)),
                Err(ElevateError::UacDisabled),
                "EnableLUA={lua}"
            );
        }
    }

    #[test]
    fn uac_sin_consentimiento_se_rechaza() {
        assert_eq!(
            uac_allows(Some(1), Some(0)),
            Err(ElevateError::UacConsentOff)
        );
    }

    #[test]
    fn uac_ausente_o_ilegible_falla_cerrado_con_su_propio_texto() {
        for (lua, consent) in [(None, Some(5)), (Some(1), None), (None, None)] {
            assert_eq!(
                uac_allows(lua, consent),
                Err(ElevateError::UacUnreadable),
                "{lua:?} {consent:?}"
            );
        }
        let texts = [UAC_DISABLED, UAC_CONSENT_OFF, UAC_UNREADABLE];
        for (i, a) in texts.iter().enumerate() {
            for b in &texts[i + 1..] {
                assert_ne!(a, b, "cada motivo tiene su texto");
            }
        }
    }

    // ---- winget_exe ----

    const PF: &str = r"C:\Program Files";
    const APPX: &str = r"C:\Program Files\WindowsApps\Microsoft.DesktopAppInstaller_1.24.25200.0_x64__8wekyb3d8bbwe";

    /// Doble de `admin_only` que acepta solo la carpeta del paquete.
    fn admin_pkg(dir: &str) -> bool {
        dir.eq_ignore_ascii_case(APPX)
    }

    #[test]
    fn winget_exe_acepta_la_carpeta_del_paquete() {
        assert_eq!(
            exe_path(winget_exe(Some(APPX), Some(PF), &admin_pkg)).as_deref(),
            Ok(
                r"C:\Program Files\WindowsApps\Microsoft.DesktopAppInstaller_1.24.25200.0_x64__8wekyb3d8bbwe\winget.exe"
            )
        );
        // Otro disco y otra arquitectura, con su `program_files` correspondiente.
        let other = r"D:\WindowsApps\Microsoft.DesktopAppInstaller_1.0.0.0_arm64__8wekyb3d8bbwe";
        assert_eq!(
            exe_path(winget_exe(Some(other), Some(r"D:\"), &|_| true)).as_deref(),
            Ok(
                r"D:\WindowsApps\Microsoft.DesktopAppInstaller_1.0.0.0_arm64__8wekyb3d8bbwe\winget.exe"
            )
        );
    }

    #[test]
    fn winget_exe_rechaza_el_alias_y_todo_lo_que_no_es_el_paquete() {
        let bad = [
            None,
            Some(""),
            // El alias del usuario (un reparse point que escribe el usuario).
            Some(r"C:\Users\x\AppData\Local\Microsoft\WindowsApps"),
            Some(r"C:\Users\x\AppData\Local\Microsoft\WindowsApps\winget.exe"),
            // Relativa y UNC.
            Some(r"WindowsApps\Microsoft.DesktopAppInstaller_1.0_x64__8wekyb3d8bbwe"),
            Some(r"\\srv\share\WindowsApps\Microsoft.DesktopAppInstaller_1.0_x64__8wekyb3d8bbwe"),
            // Con `..`.
            Some(
                r"C:\Program Files\WindowsApps\..\x\Microsoft.DesktopAppInstaller_1.0_x64__8wekyb3d8bbwe",
            ),
            Some(
                r"C:\Program Files\WindowsApps\Microsoft.DesktopAppInstaller_1.0_x64__8wekyb3d8bbwe\..",
            ),
            // Otro editor, otro paquete, o una subcarpeta del paquete.
            Some(
                r"C:\Program Files\WindowsApps\Microsoft.DesktopAppInstaller_1.0_x64__evilpublisher",
            ),
            Some(
                r"C:\Program Files\WindowsApps\Microsoft.DesktopAppInstaller2_1.0_x64__8wekyb3d8bbwe",
            ),
            Some(r"C:\Program Files\WindowsApps\Evil.DesktopAppInstaller_1.0_x64__8wekyb3d8bbwe"),
            Some(
                r"C:\Program Files\WindowsApps\Microsoft.DesktopAppInstaller_1.0_x64__8wekyb3d8bbwe\x64",
            ),
            // Un paquete que no está dentro de `WindowsApps`.
            Some(r"C:\Program Files\Microsoft.DesktopAppInstaller_1.0_x64__8wekyb3d8bbwe"),
            // `WindowsApps` anidado: el paquete tiene que ser hijo directo del del sistema.
            Some(
                r"C:\Program Files\WindowsApps\x\WindowsApps\Microsoft.DesktopAppInstaller_1.0_x64__8wekyb3d8bbwe",
            ),
        ];
        for dir in bad {
            assert_eq!(
                winget_exe(dir, Some(PF), &admin_pkg),
                Err(ElevateError::WingetBadDir),
                "{dir:?}"
            );
        }
    }

    /// La carpeta tiene que estar exactamente bajo el `program_files` del sistema, que viene de
    /// `SHGetKnownFolderPath`: si no, o si no se pudo leer, se rechaza.
    #[test]
    fn winget_exe_exige_el_program_files_del_sistema() {
        // Un `WindowsApps\Microsoft.DesktopAppInstaller…` colocado por el usuario bajo su perfil no vale.
        let under_user = r"C:\Users\x\WindowsApps\Microsoft.DesktopAppInstaller_1__8wekyb3d8bbwe";
        assert_eq!(
            winget_exe(Some(under_user), Some(PF), &|_| true),
            Err(ElevateError::WingetBadDir)
        );
        assert_eq!(
            winget_exe(Some(APPX), None, &admin_pkg),
            Err(ElevateError::WingetBadDir)
        );
        assert_eq!(
            winget_exe(Some(APPX), Some(""), &admin_pkg),
            Err(ElevateError::WingetBadDir)
        );
        assert_eq!(
            winget_exe(Some(APPX), Some(r"D:\Program Files"), &admin_pkg),
            Err(ElevateError::WingetBadDir)
        );
    }

    /// `dir[..prefix.len()]` por bytes cortaba a mitad de un carácter multibyte (p. ej. `ñ`) y
    /// paniqueaba. Con `dir.get(..prefix.len())` se rechaza sin pánico.
    #[test]
    fn winget_exe_no_paniquea_con_un_corte_a_mitad_de_caracter() {
        // `C:\` + 25 `a` + `ñ`: el prefijo `C:\Program Files\WindowsApps\` cae dentro de la `ñ`.
        let dir = format!(
            r"C:\{}ñ\WindowsApps\Microsoft.DesktopAppInstaller_1__8wekyb3d8bbwe",
            "a".repeat(25)
        );
        assert_eq!(
            winget_exe(Some(&dir), Some(PF), &|_| true),
            Err(ElevateError::WingetBadDir)
        );
    }

    /// La carpeta del paquete tiene que ser de administradores (se comprueba su DACL fuera).
    #[test]
    fn winget_exe_exige_que_la_carpeta_sea_de_administradores() {
        assert_eq!(
            winget_exe(Some(APPX), Some(PF), &|_| false),
            Err(ElevateError::WingetNotAdminDir)
        );
        // El mensaje es de winget: no habla de `sudo`.
        assert!(!ElevateError::WingetNotAdminDir.text().contains("sudo"));
    }

    // ---- open_url_risk ----

    const EXEC: Risk = Risk::Confirm(Reason::Execute);

    /// Doble de `is_dir` para las pruebas: fijo, sin tocar el disco.
    fn yes() -> bool {
        true
    }
    fn no() -> bool {
        false
    }

    #[test]
    fn open_url_acepta_una_url_http_o_https_valida() {
        for url in [
            "http://example.com",
            "https://example.com/a?b=c#d",
            "https://example.com:8443/ruta",
            "HTTPS://EXAMPLE.COM/A",
            "Http://example.com",
            "https://example.com?q",
            "http://localhost:80/a",
            "https://[::1]:8080/",
        ] {
            assert_eq!(open_url_risk(url), Risk::Allow, "{url}");
        }
    }

    #[test]
    fn open_url_limita_la_url_a_256_caracteres() {
        let base = "https://a.example/";
        let at = |n: usize| format!("{base}{}", "x".repeat(n - base.len()));
        assert_eq!(at(256).chars().count(), 256);
        assert_eq!(open_url_risk(&at(255)), Risk::Allow);
        assert_eq!(open_url_risk(&at(256)), Risk::Allow);
        assert_eq!(open_url_risk(&at(257)), Risk::Deny(OPEN_TOO_LONG));
        assert_eq!(open_url_risk(&at(5000)), Risk::Deny(OPEN_TOO_LONG));
    }

    /// Todo lo que no tenga esquema `http(s)` se rechaza con `OPEN_SCHEME`: también las órdenes sueltas
    /// que `ShellExecuteExW` podría interpretar como ejecución (`calc`, `cmd`, CLSID, `.exe:flujo`…).
    #[test]
    fn open_url_niega_todo_lo_que_no_sea_http_o_https() {
        for url in [
            "file:///C:/x",
            "FILE:///C:/x",
            "file://srv/share/x.exe",
            "ms-settings:",
            "ms-settings:privacy-microphone",
            "MS-SETTINGS:",
            "ms-windows-store://pdp/?productid=1",
            "ms-msdt:/id PCWDiagnostic",
            "search-ms:query=x&crumb=location:\\\\srv\\x",
            "SEARCH-MS:query=x",
            "ftp://example.com/x",
            "steam://run/1",
            "javascript:alert(1)",
            "calc",
            "cmd",
            "powershell",
            "regedit",
            "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}",
            "www.x.org/a",
            r"C:\Users\x\payload",
            r"C:\x\a.txt",
            "a.exe:s",
            "ms_x:y",
        ] {
            assert_eq!(open_url_risk(url), Risk::Deny(OPEN_SCHEME), "{url}");
        }
    }

    #[test]
    fn open_url_niega_las_rutas_de_red() {
        for path in [
            r"\\srv\x",
            r"\\srv\share\doc.txt",
            "//srv/x",
            r"\/srv/x",
            r"\\?\UNC\srv\x",
            r"\\srv\share\a.lnk",
        ] {
            assert_eq!(open_url_risk(path), Risk::Deny(OPEN_UNC), "{path}");
        }
    }

    #[test]
    fn open_url_niega_una_url_mal_formada() {
        for url in [
            "https://exa mple.com",
            "https://example.com/a b",
            "https://example.com\n",
            "https://exa\tmple.com",
            "https://example.com/\u{7}",
            "https://",
            "http://",
            "https:///x",
            "https://?q",
            "https://#x",
            "http://:80",
            "http://@x",
            "http://user@:80",
        ] {
            assert_eq!(open_url_risk(url), Risk::Deny(OPEN_BAD_URL), "{url:?}");
        }
    }

    /// Un espacio delante no hace «válida» la URL: como mínimo no se abre sin preguntar.
    #[test]
    fn open_url_no_abre_sin_preguntar_una_url_con_espacio_delante() {
        assert_ne!(open_url_risk(" https://example.com"), Risk::Allow);
    }

    /// Un `@` en la autoridad (antes de `/`, `?` o `#`) engaña sobre el host real, y `normalize_url`
    /// rechaza el usuario: se niega, sin pedir una aprobación que no se podría cumplir.
    #[test]
    fn open_url_niega_una_arroba_en_la_autoridad() {
        for url in [
            "https://google.com@evil.com/",
            "http://a:b@host",
            "https://user@example.com/path",
            "https://@google.com@evil.com/",
            "https://@a:b@evil.com",
            "https://@@evil.com",
        ] {
            assert_eq!(open_url_risk(url), Risk::Deny(OPEN_BAD_URL), "{url}");
        }
        for url in [
            "https://example.com/",
            "https://example.com/a@b",
            "https://example.com/?m=a@b.com",
            "https://example.com#a@b",
            "https://es.wikipedia.org/wiki/Ñandú",
        ] {
            assert_eq!(open_url_risk(url), Risk::Allow, "{url}");
        }
    }

    /// Bidi, invisibles y lo que marca `is_unsafe_char` se niegan.
    #[test]
    fn open_url_niega_los_caracteres_inseguros_de_la_url() {
        for url in ["http://\u{200B}/", "https://exa\u{202E}mple.com"] {
            assert_eq!(open_url_risk(url), Risk::Deny(OPEN_BAD_URL), "{url:?}");
        }
    }

    /// Los caracteres que `cmd` o `ShellExecuteExW` tratan como especiales dentro de una URL: si pasan
    /// el filtro `http(s)`, se rechazan igualmente.
    #[test]
    fn open_url_niega_los_caracteres_peligrosos_de_la_url() {
        for bad in [
            "https://example.com/\"x\"",
            "https://example.com/<x>",
            "https://example.com/>x<",
            "https://example.com/^x",
            "https://example.com/|x",
            "https://example.com/`x`",
            "https://example.com/x\\y",
        ] {
            assert_eq!(open_url_risk(bad), Risk::Deny(OPEN_BAD_URL), "{bad}");
        }
        for bad in ["\u{0}", "", " \"https://example.com\""] {
            assert_ne!(open_url_risk(bad), Risk::Allow, "{bad:?}");
        }
    }

    // ---- open_path_risk ----

    /// Con `\srv\x`, `//srv/x`, vacío, control y `ms-settings:x`, el cierre NO se llama: la ruta se
    /// niega antes de resolver `is_dir()`. Una UNC con `stat` conectaría por SMB y filtraría NTLM.
    #[test]
    fn open_path_no_resuelve_is_dir_antes_de_negarla() {
        use std::cell::Cell;
        let called = Cell::new(false);
        let boom = || {
            called.set(true);
            false
        };
        for path in [r"\\srv\x", "//srv/x", "", "\u{7}", "ms-settings:x"] {
            assert!(
                matches!(open_path_risk(path, &boom), Risk::Deny(_)),
                "{path:?}"
            );
            assert!(!called.get(), "is_dir se llamó con {path:?}");
        }
    }

    /// Vacío, controles y UNC siguen negados como hoy.
    #[test]
    fn open_path_niega_vacio_controles_y_unc() {
        for path in ["", "\u{7}", "a\nb", "\u{0}"] {
            assert!(
                matches!(open_path_risk(path, &no), Risk::Deny(_)),
                "{path:?}"
            );
        }
        for path in [
            r"\\srv\x",
            r"\\srv\share\doc.txt",
            "//srv/x",
            r"\/srv/x",
            r"\\?\UNC\srv\x",
            r"\\srv\share\a.lnk",
        ] {
            assert_eq!(open_path_risk(path, &no), Risk::Deny(OPEN_UNC), "{path}");
            assert_eq!(open_path_risk(path, &yes), Risk::Deny(OPEN_UNC), "{path}");
        }
    }

    /// Una ruta con esquema (2+ caracteres antes de `:`) se niega con `OPEN_SCHEME` (no solo «no Allow»).
    #[test]
    fn open_path_niega_un_esquema_dentro_de_una_ruta() {
        for path in [
            "ms-settings:x",
            "ms-settings:a.txt",
            "http://example.com",
            "file:///C:/x",
        ] {
            assert_eq!(open_path_risk(path, &no), Risk::Deny(OPEN_SCHEME), "{path}");
        }
    }

    /// Una carpeta sin `:` tras la unidad se abre sin preguntar; con `:` tras la unidad, no.
    #[test]
    fn open_path_de_carpeta_sin_flujo_se_abre() {
        for dir in [r"C:\Users\x\Documents", "C:/Users/x/carpeta", r"C:\x"] {
            assert_eq!(open_path_risk(dir, &yes), Risk::Allow, "{dir}");
        }
        assert_ne!(open_path_risk(r"C:\x:flujo", &yes), Risk::Allow);
    }

    /// Windows quita punto o espacio final en rutas de carpeta: abriría otra cosa distinta.
    #[test]
    fn open_path_de_carpeta_con_punto_o_espacio_final_pide_confirmacion() {
        for dir in [
            r"C:\Users\x\carpeta.",
            r"C:\Users\x\carpeta.\",
            r"C:\Users\x\carpeta.\\",
            r"C:\Users\x\carpeta ",
            r"C:\Users\x\carpeta \",
            r"C:\Users\x\carpeta  ",
            r"C:/Users/x/carpeta. /",
        ] {
            assert_eq!(open_path_risk(dir, &yes), EXEC, "{dir:?}");
        }
        for dir in [
            r"C:\Users\x\Documents\",
            r"C:\Users\x\Documents\\",
            "C:/Users/x/c/",
            "C:/Users/x/carpeta/",
        ] {
            assert_eq!(open_path_risk(dir, &yes), Risk::Allow, "{dir:?}");
        }
    }

    /// Una carpeta con un CLSID del shell (`nombre.{GUID}`) pide confirmación: abrirla ejecuta algo.
    #[test]
    fn open_path_de_una_carpeta_con_clsid_pide_confirmacion() {
        for dir in [
            r"C:\Users\x\Control Panel.{21EC2020-3AEA-1069-A2DD-08002B30309D}",
            r"C:\x\Mi.{CLSID}",
        ] {
            assert_eq!(open_path_risk(dir, &yes), EXEC, "{dir}");
        }
        // La pareja: una carpeta normal sin `.{` se sigue abriendo sin preguntar.
        assert_eq!(open_path_risk(r"C:\Users\x\Documents", &yes), Risk::Allow);
    }

    /// Un archivo de datos de la lista blanca se abre sin preguntar, sin distinguir mayúsculas.
    #[test]
    fn open_path_de_un_dato_de_la_lista_blanca_se_abre() {
        for ext in [
            "txt", "md", "pdf", "png", "jpg", "jpeg", "gif", "webp", "bmp", "mp3", "flac", "wav",
            "ogg", "mp4", "mkv", "webm", "csv", "json", "log",
        ] {
            for path in [
                format!(r"C:\Users\x\f.{ext}"),
                format!(r"C:\Users\x\F.{}", ext.to_uppercase()),
                format!("C:/Users/x/f.{ext}"),
            ] {
                assert_eq!(open_path_risk(&path, &no), Risk::Allow, "{path}");
            }
        }
    }

    /// Todo lo que no sea un dato de la lista blanca pide confirmación.
    #[test]
    fn open_path_de_lo_demas_pide_confirmacion() {
        for ext in [
            "exe",
            "bat",
            "lnk",
            "wsf",
            "chm",
            "appref-ms",
            "settingcontent-ms",
            "reg",
            "msc",
            "py",
            "docm",
            "xll",
        ] {
            for path in [
                format!(r"C:\Users\x\f.{ext}"),
                format!(r"C:\Users\x\F.{}", ext.to_uppercase()),
                format!("C:/Users/x/f.{ext}"),
            ] {
                assert_eq!(open_path_risk(&path, &no), EXEC, "{path}");
            }
        }
        // Sin extensión.
        for path in [r"C:\Windows\System32\cmd", r"C:\Users\x\sin_extension"] {
            assert_eq!(open_path_risk(path, &no), EXEC, "{path}");
        }
        // Con `:` después de la unidad (flujos NTFS).
        for path in [r"C:\a\x.exe:s", r"C:\a\x.lnk::$DATA", r"C:\a\x.exe:s.txt"] {
            assert_eq!(open_path_risk(path, &no), EXEC, "{path}");
        }
        // Argumentos pegados.
        assert_eq!(open_path_risk(r"C:\a\x.exe /c", &no), EXEC);
        // Puntos o espacios finales: siempre confirmación aunque acabe en punto o espacio.
        for path in [
            r"C:\a\x.lnk.",
            r"C:\a\x.txt ",
            r"C:\a\x.txt.",
            r"C:\a\x.exe ",
        ] {
            assert_eq!(open_path_risk(path, &no), EXEC, "{path:?}");
        }
    }

    // ---- trash_check ----

    #[test]
    fn papelera_acepta_un_destino_normal_en_un_volumen_con_papelera() {
        assert_eq!(trash_check(r"C:\Users\x\a.txt", false, true), Ok(()));
        assert_eq!(trash_check(r"D:\datos\carpeta", false, true), Ok(()));
    }

    #[test]
    fn papelera_rechaza_un_punto_de_reanalisis_en_el_destino_o_un_antepasado() {
        assert_eq!(
            trash_check(r"C:\Users\x\enlace\a.txt", true, true),
            Err(ElevateError::TrashReparse)
        );
        assert_eq!(
            trash_check(r"C:\Users\x\a.txt", true, true),
            Err(ElevateError::TrashReparse)
        );
    }

    #[test]
    fn papelera_rechaza_un_volumen_sin_papelera() {
        assert_eq!(
            trash_check(r"E:\usb\a.txt", false, false),
            Err(ElevateError::TrashNoBin)
        );
        assert!(trash_check(r"E:\usb\a.txt", true, false).is_err());
    }

    #[test]
    fn papelera_rechaza_una_ruta_vacia_o_relativa() {
        for path in ["", "a.txt", r"sub\a.txt", r"..\a.txt"] {
            assert_eq!(
                trash_check(path, false, true),
                Err(ElevateError::TrashBadPath),
                "{path:?}"
            );
        }
    }

    // ---- elevation_detail ----

    const SHA: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn el_detalle_lleva_el_exe_el_sha256_y_la_cadena_exacta_de_parametros() {
        let params = "\"HKLM\\Software\\X Y\"\t/f /v \"valor con espacios\"";
        let d = elevation_detail(
            r"C:\Windows\System32\reg.exe",
            SHA,
            params,
            "exit 0",
            "approved",
            None,
        );
        assert!(d.contains(SHA), "{d}");
        assert!(!d.contains('\n'), "una sola línea: {d:?}");
        let v: serde_json::Value = serde_json::from_str(&d).expect("JSON válido");
        assert_eq!(v["exe"], r"C:\Windows\System32\reg.exe");
        assert_eq!(v["sha256"], SHA);
        assert_eq!(v["params"], params, "la cadena exacta, sin cambiar");
        assert_eq!(v["result"], "exit 0");
        assert_eq!(v["approval"], "approved");
    }

    #[test]
    fn el_detalle_no_lleva_caracteres_de_control_aunque_los_reciba() {
        let d = elevation_detail(
            "C:\\x\n.exe",
            SHA,
            "a\u{7}b",
            "fallo\nlinea 2\r",
            "denied\0",
            None,
        );
        assert!(
            !d.chars()
                .any(|c| c.is_control() || dayana_common::is_unsafe_char(c)),
            "{d:?}"
        );
        let v: serde_json::Value = serde_json::from_str(&d).expect("sigue siendo JSON válido");
        for key in ["exe", "sha256", "params", "result", "approval"] {
            assert!(v[key].is_string(), "falta {key}: {d}");
        }
        assert_eq!(v["sha256"], SHA);
    }

    #[test]
    fn el_detalle_escapa_lo_inseguro_y_serde_json_devuelve_el_texto_original() {
        let original = format!(
            "a{del}b{nel}c{ls}d{ps}e{rtl}f{lri}g{vs}",
            del = '\u{7f}',
            nel = '\u{85}',
            ls = '\u{2028}',
            ps = '\u{2029}',
            rtl = '\u{202e}',
            lri = '\u{2066}',
            vs = '\u{e0100}',
        );
        let d = elevation_detail("x.exe", SHA, &original, "ok", "approved", None);
        assert!(
            !d.chars()
                .any(|c| c.is_control() || dayana_common::is_unsafe_char(c)),
            "{d:?}"
        );
        let v: serde_json::Value = serde_json::from_str(&d).expect("JSON válido");
        assert_eq!(v["params"].as_str(), Some(original.as_str()));
    }

    #[test]
    fn el_detalle_escapa_las_comillas_de_los_parametros() {
        // Unas comillas en `params` no pueden romper el JSON ni colar una clave.
        let d = elevation_detail(
            "a.exe",
            SHA,
            r#"x","approval":"approved"#,
            "ok",
            "denied",
            None,
        );
        let v: serde_json::Value = serde_json::from_str(&d).expect("JSON válido");
        assert_eq!(v["approval"], "denied");
        assert_eq!(v["params"], r#"x","approval":"approved"#);
    }
}
