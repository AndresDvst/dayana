//! W-08a, parte 2 (#38, RF-05, ADR-66 y ADR-72): los envoltorios de Win32 que necesita `sudo` con UAC,
//! `open` y la papelera. Completo: `recycle_flags` y `recycle` ya están.
//!
//! Las decisiones (qué es crítico, qué se rechaza, A4 y A6) son de la parte pura del crate `dayana`;
//! aquí solo se leen hechos del sistema y se llama a Win32. Todo falla cerrado: ante la duda, `Err` o
//! `false`, y nunca un borrado definitivo en silencio.
//!
//! FIRMAS que la implementación tiene que ofrecer (`pub` salvo que se diga):
//!   pub fn read_hklm_dword(subkey: &str, value: &str) -> io::Result<Option<u32>>
//!       // `RegGetValueW(HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD)`. `None` si no existe (`ERROR_FILE_NOT_FOUND`,
//!       // también con la clave ausente). NUL → `InvalidInput`. Otro tipo de valor u otro fallo → `Err`.
//!   pub fn system_path() -> io::Result<Vec<String>>                 // `Path` de HKLM, YA expandido y partido
//!   pub(crate) fn split_path_list(expanded: &str) -> Vec<String>    // pura: parte por `;` y quita vacíos
//!   pub fn grants_write_to_non_admins(owner, aces) -> Result<(), String>   // pura, sin contar al usuario
//!   pub fn admin_only_dir(path: &Path) -> io::Result<bool>
//!   pub fn has_reparse_in_path(path: &Path) -> io::Result<bool>
//!   pub fn ancestor_replaceable_check(owner, aces) -> Result<(), String>   // pura: antepasados
//!   pub fn admin_only_exe(path: &Path) -> io::Result<bool>
//!   pub fn open_admin_exe(path: &Path) -> io::Result<File>           // sin compartir escritura ni borrado
//!   pub(crate) fn drive_type_has_recycle_bin(drive_type: u32) -> bool        // pura: solo `DRIVE_FIXED`
//!   pub fn volume_has_recycle_bin(path: &Path) -> io::Result<bool>
//!   pub(crate) fn is_valid_family_name(family: &str) -> bool       // pura
//!   pub fn appx_package_dir(family: &str) -> io::Result<Option<PathBuf>>
//!   pub(crate) fn shell_error(code: u32) -> io::Error              // pura: conserva `raw_os_error`
//!   pub fn is_uac_cancelled(err: &io::Error) -> bool               // `raw_os_error() == Some(1223)`
//!   pub(crate) fn wait_or_kill(process: &OwnedHandle, timeout: Duration) -> io::Result<u32>   // R-133
//!   pub fn shell_execute_runas(exe: &Path, params: &str, timeout: Duration) -> io::Result<u32>
//!   pub fn shell_open(url: &str) -> io::Result<()>
//!   pub(crate) fn recycle_flags() -> u32                           // pura: las banderas de `IFileOperation`
//!   pub(crate) fn recycle_outcome(recycled, failed, aborted, gone: bool) -> io::Result<()>   // pura
//!   pub fn recycle(path: &Path) -> io::Result<()>

use std::ffi::{OsStr, OsString};
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::{AsRawHandle, OwnedHandle};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_INSUFFICIENT_BUFFER, ERROR_MORE_DATA,
    ERROR_SUCCESS,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, DELETE, FILE_ADD_FILE, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_DELETE_CHILD, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE,
    FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_WRITE_ATTRIBUTES, GetDriveTypeW, OPEN_EXISTING,
    WRITE_DAC, WRITE_OWNER,
};
use windows_sys::Win32::Storage::Packaging::Appx::{
    GetPackagePathByFullName, GetPackagesByPackageFamily,
};
use windows_sys::Win32::System::Registry::{
    HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegGetValueW,
};
use windows_sys::Win32::System::WindowsProgramming::DRIVE_FIXED;
use windows_sys::Win32::UI::Shell::{
    SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
    SHQUERYRBINFO, SHQueryRecycleBinW, ShellExecuteExW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

use windows::Win32::Foundation::E_ABORT;
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows::Win32::UI::Shell::{
    FILEOPERATION_FLAGS, FOF_ALLOWUNDO, FOF_NOERRORUI, FOF_WANTNUKEWARNING, FOFX_RECYCLEONDELETE,
    FileOperation, IFileOperation, IFileOperationProgressSink, IFileOperationProgressSink_Impl,
    IShellItem, SHCreateItemFromParsingName, TSF_DELETE_RECYCLE_IF_POSSIBLE,
};
use windows::core::{HRESULT, HSTRING, PCWSTR, Ref, implement};

use crate::AceInfo;
use crate::com::{ComGuard, com_err};
use crate::{
    KnownFolder, adopt_handle, check_input_path, known_folder, open_read_control, owned_handle,
    owner_and_aces, read_wide_nul, same_image, system_dir, terminate_process, to_u32, to_wide,
    wait_process,
};

/// Un error de Win32 con su código de SO conservado en `raw_os_error`.
fn with_code(code: u32) -> io::Error {
    io::Error::from_raw_os_error(code.cast_signed())
}

/// `RegGetValueW` sobre HKLM con `RRF_RT_REG_DWORD`.
pub fn read_hklm_dword(subkey: &str, value: &str) -> io::Result<Option<u32>> {
    // `to_wide` rechaza el NUL interior en la clave y en el valor (fallo cerrado).
    let subkey = to_wide(OsStr::new(subkey))?;
    let value = to_wide(OsStr::new(value))?;
    let mut data: u32 = 0;
    // Un `DWORD` son 4 bytes por definición; `size` es lo que la API espera (y devuelve) aquí.
    const DWORD_SIZE: u32 = 4;
    let mut size = DWORD_SIZE;
    // SAFETY: `subkey` y `value` terminan en NUL y viven durante la llamada; `HKEY_LOCAL_MACHINE` es una
    // raíz predefinida; `data` tiene sitio para un DWORD y `size` lo dice; no se pide el tipo de valor.
    let rc = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            subkey.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            std::ptr::from_mut(&mut data).cast(),
            &mut size,
        )
    };
    match rc {
        // La clave o el valor no existen: no es un error, es que no está.
        ERROR_FILE_NOT_FOUND => Ok(None),
        ERROR_SUCCESS => {
            if size != DWORD_SIZE {
                return Err(io::Error::other(format!(
                    "RegGetValueW devolvió un DWORD de {size} bytes, no 4"
                )));
            }
            Ok(Some(data))
        }
        // Incluido `ERROR_UNSUPPORTED_TYPE`: un valor de otro tipo es un error, no `None`.
        _ => Err(with_code(rc)),
    }
}

/// Parte una lista de rutas con `;` y quita los trozos vacíos. No recorta espacios ni comillas.
pub(crate) fn split_path_list(expanded: &str) -> Vec<String> {
    expanded
        .split(';')
        .filter(|piece| !piece.is_empty())
        .map(str::to_owned)
        .collect()
}

/// El `Path` del sistema (HKLM, `Session Manager\Environment`), ya expandido y partido.
pub fn system_path() -> io::Result<Vec<String>> {
    let subkey = to_wide(OsStr::new(
        r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment",
    ))?;
    let value = to_wide(OsStr::new("Path"))?;
    // Con `RRF_RT_REG_SZ` y sin `RRF_NOEXPAND`, la API expande un `REG_EXPAND_SZ` (`%SystemRoot%`) y lo
    // admite como `REG_SZ`; `RRF_RT_REG_EXPAND_SZ` sin `RRF_NOEXPAND` da `ERROR_INVALID_PARAMETER`.
    // Primera llamada: solo el tamaño, en bytes.
    let mut size: u32 = 0;
    // SAFETY: `subkey` y `value` terminan en NUL y viven durante la llamada; con `data` nulo la API solo
    // escribe el tamaño en `size`.
    let rc = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            subkey.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut size,
        )
    };
    if rc != ERROR_SUCCESS {
        return Err(with_code(rc));
    }
    // El valor puede crecer entre llamadas: pocos intentos y, si no, error.
    for _ in 0..3 {
        let mut buf = vec![0u16; (size as usize).div_ceil(2)];
        let mut cap = to_u32(buf.len() * size_of::<u16>())?;
        // SAFETY: `buf` tiene `cap` bytes escribibles y vive durante la llamada; `subkey` y `value`, igual
        // que arriba.
        let rc = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                subkey.as_ptr(),
                value.as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                buf.as_mut_ptr().cast(),
                &mut cap,
            )
        };
        match rc {
            ERROR_SUCCESS => {
                // Se corta en el primer NUL: al expandir, `cap` puede contar de más.
                let end = buf.iter().position(|&c| c == 0).ok_or_else(|| {
                    io::Error::other("el `Path` del sistema vino sin terminar en NUL")
                })?;
                let expanded = String::from_utf16(&buf[..end]).map_err(|e| {
                    io::Error::other(format!("el `Path` del sistema no es UTF-16 válido: {e}"))
                })?;
                return Ok(split_path_list(&expanded));
            }
            ERROR_MORE_DATA => size = cap.max(size.saturating_mul(2)),
            _ => return Err(with_code(rc)),
        }
    }
    Err(io::Error::other(
        "el `Path` del sistema no deja de crecer mientras se lee",
    ))
}

/// D-95 sin contar al usuario actual: solo SYSTEM, Administradores y TrustedInstaller son de confianza.
pub fn grants_write_to_non_admins(owner: &str, aces: Option<&[AceInfo]>) -> Result<(), String> {
    // Como «usuario» va SYSTEM, que ya es de confianza: no se añade nadie a la lista.
    crate::grants_write_to_others(owner, aces, crate::TRUSTED_SIDS[0])
}

/// `true` solo si el dueño y todas las ACE de escritura son de administradores.
pub fn admin_only_dir(path: &Path) -> io::Result<bool> {
    check_input_path(path)?;
    let file = open_read_control(path)?;
    let (owner, aces) = owner_and_aces(file.as_raw_handle())?;
    Ok(grants_write_to_non_admins(&owner, aces.as_deref()).is_ok())
}

/// La regla de los antepasados de la carpeta de un `.exe`: solo cuenta lo que permite cambiar o
/// sustituir un componente que ya existe. Crear carpetas nuevas (`FILE_ADD_SUBDIRECTORY`, lo normal en
/// `C:\`) y las ACE solo de herencia no lo permiten.
pub fn ancestor_replaceable_check(owner: &str, aces: Option<&[AceInfo]>) -> Result<(), String> {
    const FILE_ADD_SUBDIRECTORY: u32 = 0x4;
    let aces: Option<Vec<AceInfo>> = aces.map(|list| {
        list.iter()
            .filter(|a| !a.inherit_only)
            .map(|a| AceInfo {
                mask: a.mask & !FILE_ADD_SUBDIRECTORY,
                ..a.clone()
            })
            .collect()
    });
    grants_write_to_non_admins(owner, aces.as_deref())
}

/// `true` solo si el `.exe` de `path` solo lo pueden cambiar o sustituir los administradores: regla
/// estricta para él y su carpeta, y [`ancestor_replaceable_check`] para el resto hasta la raíz. UNC y
/// puntos de reanálisis dan `false`; cualquier fallo de lectura, `Err`, salvo la única excepción de
/// `%ProgramFiles%\WindowsApps` como antepasado (ver [`walk_admin_only`]).
pub fn admin_only_exe(path: &Path) -> io::Result<bool> {
    check_input_path(path)?;
    if path.to_string_lossy().replace('/', "\\").starts_with(r"\\") {
        return Ok(false);
    }
    // Sin nombre final (una raíz o un `..` al final), `parent()` no sería la carpeta del archivo.
    if path.file_name().is_none() {
        return Ok(false);
    }
    let windows_apps = known_folder(KnownFolder::ProgramFiles)?.join("WindowsApps");
    walk_admin_only(
        path,
        is_reparse,
        |level| {
            let file = open_read_control(level)?;
            owner_and_aces(file.as_raw_handle())
        },
        &windows_apps,
        token_can_change,
    )
}

/// ¿Consigue el token actual abrir la carpeta `dir` con algún derecho que permita cambiarla o sustituir
/// lo que tiene? Se abre y se cierra: no cambia nada.
// shortcut: `CreateFileW` añade `SYNCHRONIZE | FILE_READ_ATTRIBUTES` a cada petición, así que una ACE que
// diera uno de estos derechos sin ellos no se vería (solo un administrador puede ponerla en
// `WindowsApps`); si hiciera falta, sondear con `NtCreateFile`.
fn token_can_change(dir: &Path) -> io::Result<bool> {
    let wide = to_wide(dir.as_os_str())?;
    any_right_opens(|right| {
        // SAFETY: `wide` termina en NUL y vive durante la llamada; sin atributos de seguridad ni
        // plantilla. `OPEN_EXISTING` no crea ni trunca; `BACKUP_SEMANTICS` permite abrir carpetas y
        // `OPEN_REPARSE_POINT` no sigue enlaces.
        let raw = unsafe {
            CreateFileW(
                wide.as_ptr(),
                right,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                std::ptr::null_mut(),
            )
        };
        owned_handle(raw)
    })
}

/// Pide cada derecho por separado: `true` si alguno abre, `false` solo si todos dan «acceso denegado».
fn any_right_opens<T>(open: impl Fn(u32) -> io::Result<T>) -> io::Result<bool> {
    const RIGHTS: [u32; 6] = [
        DELETE,
        WRITE_DAC,
        WRITE_OWNER,
        FILE_DELETE_CHILD,
        FILE_ADD_FILE,
        FILE_WRITE_ATTRIBUTES,
    ];
    for right in RIGHTS {
        match open(right) {
            Ok(_) => return Ok(true),
            Err(e) if is_access_denied(&e) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(false)
}

fn is_access_denied(err: &io::Error) -> bool {
    err.raw_os_error() == Some(ERROR_ACCESS_DENIED.cast_signed())
}

/// El recorrido de [`admin_only_exe`], del `.exe` a la raíz, con los lectores inyectados: ¿es un punto
/// de reanálisis? y (dueño, ACE).
///
/// Sin elevar, la ACL de `windows_apps` no se deja leer (a los usuarios solo les da una ACE condicional)
/// y bajo ella está `winget.exe`. Solo ese antepasado, y solo con «acceso denegado», se acepta si
/// `can_change` dice que el token actual no puede cambiarlo.
fn walk_admin_only(
    path: &Path,
    reparse: impl Fn(&Path) -> io::Result<bool>,
    acl: impl Fn(&Path) -> io::Result<(String, Option<Vec<AceInfo>>)>,
    windows_apps: &Path,
    can_change: impl Fn(&Path) -> io::Result<bool>,
) -> io::Result<bool> {
    // Primero los enlaces de toda la ruta: abrir para leer una ACL los sigue.
    if any_reparse(path, reparse)? {
        return Ok(false);
    }
    for (depth, level) in path.ancestors().enumerate() {
        let (owner, aces) = match acl(level) {
            Ok(read) => read,
            Err(e) if depth >= 2 && is_access_denied(&e) && same_image(level, windows_apps) => {
                if can_change(level)? {
                    return Ok(false);
                }
                continue;
            }
            Err(e) => return Err(e),
        };
        // 0 es el `.exe` y 1 su carpeta: regla estricta.
        let check = if depth < 2 {
            grants_write_to_non_admins(&owner, aces.as_deref())
        } else {
            ancestor_replaceable_check(&owner, aces.as_deref())
        };
        if check.is_err() {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Abre el `.exe` que se va a elevar sin dejar que se escriba ni se borre mientras viva el `File`, y
/// comprueba SOBRE ESE *handle* que el dueño y la ACL solo dejan escribir a los administradores. La
/// carpeta y los antepasados los mira [`admin_only_exe`]. Quien llama lee el `File` (para su SHA-256) y
/// lo mantiene vivo hasta que [`shell_execute_runas`] vuelve.
pub fn open_admin_exe(path: &Path) -> io::Result<File> {
    open_checked(path, grants_write_to_non_admins)
}

/// La parte de [`open_admin_exe`] con la regla inyectada, para probar el *handle* sin un archivo de
/// administradores.
fn open_checked(
    path: &Path,
    check: impl FnOnce(&str, Option<&[AceInfo]>) -> Result<(), String>,
) -> io::Result<File> {
    let file = open_deny_write(path)?;
    let (owner, aces) = owner_and_aces(file.as_raw_handle())?;
    check(&owner, aces.as_deref())
        .map_err(|why| io::Error::new(io::ErrorKind::PermissionDenied, why))?;
    Ok(file)
}

/// Abre un archivo normal para leer compartiendo SOLO la lectura: nadie lo escribe, lo borra ni lo
/// renombra mientras tanto. Rechaza UNC (abrirla filtra NTLM), carpetas y puntos de reanálisis.
pub(crate) fn open_deny_write(path: &Path) -> io::Result<File> {
    check_input_path(path)?;
    let rejected = |why: &str| io::Error::new(io::ErrorKind::InvalidInput, why.to_owned());
    if path.to_string_lossy().replace('/', "\\").starts_with(r"\\") {
        return Err(rejected("una ruta de red no se abre"));
    }
    // `READ_CONTROL` viene con `read` (`FILE_GENERIC_READ`). Sin seguir enlaces: se mira lo que hay.
    let file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let attributes = file.metadata()?.file_attributes();
    if attributes & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_DIRECTORY) != 0 {
        return Err(rejected("es una carpeta o un punto de reanálisis"));
    }
    Ok(file)
}

/// ¿El destino o algún antepasado es un punto de reanálisis (enlace simbólico o unión)?
pub fn has_reparse_in_path(path: &Path) -> io::Result<bool> {
    check_input_path(path)?;
    // `symlink_metadata` no sigue el enlace y, si algo no existe o no se puede leer, es un error
    // (fallo cerrado).
    any_reparse(path, is_reparse)
}

/// ¿El propio `path` o algún antepasado es un punto de reanálisis? Se mira de la RAÍZ a la hoja y se
/// corta en el primero: con una carrera, un enlace (p. ej. hacia la red) en un antepasado no se
/// atraviesa para mirar lo que cuelga de él antes de haberlo detectado.
fn any_reparse(path: &Path, reparse: impl Fn(&Path) -> io::Result<bool>) -> io::Result<bool> {
    let levels: Vec<&Path> = path.ancestors().collect();
    for level in levels.into_iter().rev() {
        if reparse(level)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// ¿Es `path` (sin seguirlo) un punto de reanálisis?
fn is_reparse(path: &Path) -> io::Result<bool> {
    let attributes = std::fs::symlink_metadata(path)?.file_attributes();
    Ok(attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0)
}

/// Solo un disco fijo tiene papelera.
pub(crate) fn drive_type_has_recycle_bin(drive_type: u32) -> bool {
    drive_type == DRIVE_FIXED
}

/// ¿El volumen de `path` tiene papelera? Ante cualquier duda, `false`.
pub fn volume_has_recycle_bin(path: &Path) -> io::Result<bool> {
    check_input_path(path)?;
    // `check_input_path` no mira los NUL y la raíz sola no los llevaría: se valida la ruta entera.
    to_wide(path.as_os_str())?;
    let wide = to_wide(&volume_root(path)?)?;
    // SAFETY: `wide` termina en NUL y vive durante la llamada.
    let drive_type = unsafe { GetDriveTypeW(wide.as_ptr()) };
    if !drive_type_has_recycle_bin(drive_type) {
        return Ok(false);
    }
    let mut info = SHQUERYRBINFO {
        cbSize: u32::try_from(size_of::<SHQUERYRBINFO>())
            .map_err(|_| io::Error::other("SHQUERYRBINFO no cabe en u32"))?,
        i64Size: 0,
        i64NumItems: 0,
    };
    // SAFETY: `wide` termina en NUL y vive durante la llamada; `info` lleva su `cbSize` puesto.
    let hr = unsafe { SHQueryRecycleBinW(wide.as_ptr(), &mut info) };
    Ok(hr >= 0)
}

/// La raíz del volumen de una ruta absoluta (`C:\Windows` → `C:\`, `\\srv\c$\x` → `\\srv\c$\`):
/// `GetDriveTypeW` la quiere con la barra final.
fn volume_root(path: &Path) -> io::Result<OsString> {
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "la ruta no tiene una unidad o un recurso de red al principio",
        ));
    };
    let mut root = prefix.as_os_str().to_owned();
    root.push(r"\");
    Ok(root)
}

/// Un nombre de familia de paquete MSIX: `Nombre_IdEditor`, letras, cifras, `.`, `-` y `_`, de 1 a 64.
pub(crate) fn is_valid_family_name(family: &str) -> bool {
    let bytes = family.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 {
        return false;
    }
    bytes
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

/// La carpeta del paquete instalado de esa familia (`None` si no está instalado).
pub fn appx_package_dir(family: &str) -> io::Result<Option<PathBuf>> {
    if !is_valid_family_name(family) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("nombre de familia de paquete inválido: {family:?}"),
        ));
    }
    let wide_family = to_wide(OsStr::new(family))?;
    // Primera llamada: cuántos nombres completos hay y cuántos CARACTERES (no bytes) ocupan.
    let mut count: u32 = 0;
    let mut chars: u32 = 0;
    // SAFETY: `wide_family` termina en NUL; búferes nulos con `count` y `chars` a 0: la API solo da tamaños.
    let rc = unsafe {
        GetPackagesByPackageFamily(
            wide_family.as_ptr(),
            &mut count,
            std::ptr::null_mut(),
            &mut chars,
            std::ptr::null_mut(),
        )
    };
    match rc {
        // Ningún paquete instalado de esa familia.
        ERROR_SUCCESS if count == 0 => return Ok(None),
        ERROR_INSUFFICIENT_BUFFER => {}
        ERROR_SUCCESS => {
            return Err(io::Error::other(
                "GetPackagesByPackageFamily devolvió éxito sin haber dado los nombres completos",
            ));
        }
        _ => return Err(with_code(rc)),
    }
    // Segunda llamada: el búfer de caracteres y el array de punteros a los nombres completos. Si entre
    // las dos se instala otro paquete, `ERROR_INSUFFICIENT_BUFFER` es un error.
    let mut names: Vec<u16> = vec![0u16; chars as usize];
    let mut pointers: Vec<*mut u16> = vec![std::ptr::null_mut(); count as usize];
    // SAFETY: `pointers` tiene `count` elementos y `names` tiene `chars` caracteres; ambos viven hasta el
    // final de la función.
    let rc = unsafe {
        GetPackagesByPackageFamily(
            wide_family.as_ptr(),
            &mut count,
            pointers.as_mut_ptr(),
            &mut chars,
            names.as_mut_ptr(),
        )
    };
    if rc != ERROR_SUCCESS {
        return Err(with_code(rc));
    }
    // Se desinstaló entre las dos llamadas.
    if count == 0 {
        return Ok(None);
    }
    let Some(first) = pointers.first().filter(|p| !p.is_null()) else {
        return Err(io::Error::other(
            "GetPackagesByPackageFamily no devolvió el primer nombre completo",
        ));
    };
    // SAFETY: `first` no es nulo y apunta a una cadena UTF-16 terminada en NUL dentro de `names`, que
    // sigue vivo; el límite de 256 corta una respuesta absurda (un nombre completo no pasa de 127).
    let mut full_name = unsafe { read_wide_nul(first.cast_const(), 256) }?;
    // `read_wide_nul` quita el NUL: se vuelve a poner para las llamadas de Win32.
    full_name.push(0);
    package_path_by_full_name(&full_name).map(Some)
}

/// La ruta del paquete de un nombre completo, con `GetPackagePathByFullName` (doble llamada).
fn package_path_by_full_name(full_name: &[u16]) -> io::Result<PathBuf> {
    let mut len: u32 = 0;
    // SAFETY: `full_name` termina en NUL y vive durante la llamada; con `len` a 0 y búfer nulo la API solo
    // da la longitud (en caracteres, NUL incluido).
    let rc =
        unsafe { GetPackagePathByFullName(full_name.as_ptr(), &mut len, std::ptr::null_mut()) };
    if rc != ERROR_INSUFFICIENT_BUFFER {
        return Err(with_code(rc));
    }
    let mut buf: Vec<u16> = vec![0u16; len as usize];
    // SAFETY: `full_name` termina en NUL y vive durante la llamada; `buf` tiene `len` caracteres.
    let rc = unsafe { GetPackagePathByFullName(full_name.as_ptr(), &mut len, buf.as_mut_ptr()) };
    if rc != ERROR_SUCCESS {
        return Err(with_code(rc));
    }
    match buf.iter().position(|&c| c == 0) {
        // Una ruta vacía haría relativo lo que se le añada después.
        Some(end) if end > 0 => Ok(PathBuf::from(OsString::from_wide(&buf[..end]))),
        _ => Err(io::Error::other(
            "GetPackagePathByFullName devolvió una ruta vacía o sin terminar",
        )),
    }
}

/// Un error de `ShellExecuteExW` con su código de Win32 conservado en `raw_os_error`.
pub(crate) fn shell_error(code: u32) -> io::Error {
    with_code(code)
}

/// ¿El usuario canceló UAC (`ERROR_CANCELLED`, 1223)?
pub fn is_uac_cancelled(err: &io::Error) -> bool {
    err.raw_os_error() == Some(1223)
}

/// El programa se lanzó y puede seguir en marcha: `ResourceBusy` sin código del SO, que es como lo
/// reconoce `dayana::tools::sudo_windows`. Nada anterior al lanzamiento usa esa clase sin código.
fn left_alive(why: String) -> io::Error {
    io::Error::new(io::ErrorKind::ResourceBusy, why)
}

/// Espera a `process` hasta `timeout`. Si vence, `TerminateProcess` y `Err(TimedOut)`; si no se pudo
/// terminar o esperar, [`left_alive`].
pub(crate) fn wait_or_kill(process: &OwnedHandle, timeout: Duration) -> io::Result<u32> {
    match wait_process(process, timeout) {
        Ok(code) => Ok(code),
        // R-133: se venció el plazo, así que se mata el proceso y se avisa con `TimedOut`. Un proceso
        // elevado puede no dejarse terminar desde uno sin elevar: entonces el error tiene que decirlo.
        Err(err) if err.kind() == io::ErrorKind::TimedOut => match terminate_process(process) {
            Ok(()) => Err(err),
            Err(kill) => Err(left_alive(format!(
                "el plazo venció y el proceso sigue vivo: no se pudo terminar ({kill}); {err}"
            ))),
        },
        Err(err) => Err(left_alive(format!("no se pudo esperar al proceso: {err}"))),
    }
}

/// El código de Win32 de `GetLastError` como `u32` (0 si no hay). Se llama justo después de la API.
fn last_error_code() -> u32 {
    io::Error::last_os_error()
        .raw_os_error()
        .map_or(0, i32::cast_unsigned)
}

/// `ShellExecuteExW("runas")` y espera el código de salida (ADR-66, R-133).
pub fn shell_execute_runas(exe: &Path, params: &str, timeout: Duration) -> io::Result<u32> {
    // Frontera de confianza: ruta absoluta, sin prefijos de dispositivo y sin NUL en ninguna cadena.
    check_input_path(exe)?;
    let file = to_wide(exe.as_os_str())?;
    let params = to_wide(OsStr::new(params))?;
    let verb = to_wide(OsStr::new("runas"))?;
    // `lpDirectory` en `System32`: la shell no hereda la carpeta actual (que puede ser de usuario) para
    // un proceso elevado.
    let dir = to_wide(system_dir()?.as_os_str())?;

    // `SEE_MASK_NOASYNC` exige COM iniciado en el hilo que llama; la shell puede crear objetos en él.
    let _com = ComGuard::init()?;

    let mut info = SHELLEXECUTEINFOW {
        cbSize: to_u32(std::mem::size_of::<SHELLEXECUTEINFOW>())?,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        lpVerb: verb.as_ptr(),
        lpFile: file.as_ptr(),
        lpParameters: params.as_ptr(),
        lpDirectory: dir.as_ptr(),
        nShow: SW_SHOWNORMAL,
        ..SHELLEXECUTEINFOW::default()
    };
    // SAFETY: `info` es una `SHELLEXECUTEINFOW` válida y completa para x86_64; `lpVerb`, `lpFile`,
    // `lpParameters` y `lpDirectory` apuntan a búferes UTF-16 terminados en NUL que viven durante toda
    // la llamada. La API escribe `hProcess` en `info`.
    let ok = unsafe { ShellExecuteExW(&mut info) };
    if ok == 0 {
        // Leído justo después de la llamada, antes de cualquier otra API.
        return Err(shell_error(last_error_code()));
    }
    // Sin `hProcess` no hay nada que esperar: falla cerrado y no se da por lanzado.
    let process = adopt_handle(info.hProcess).ok_or_else(|| {
        left_alive("ShellExecuteExW no devolvió el handle del proceso elevado".to_owned())
    })?;
    wait_or_kill(&process, timeout)
}

/// `ShellExecuteExW("open")`, sin esperar.
pub fn shell_open(url: &str) -> io::Result<()> {
    // Frontera de confianza: nada de NUL en la cadena.
    let file = to_wide(OsStr::new(url))?;
    let verb = to_wide(OsStr::new("open"))?;

    // `SEE_MASK_NOASYNC` exige COM iniciado en el hilo que llama; la shell puede crear objetos en él.
    let _com = ComGuard::init()?;

    let mut info = SHELLEXECUTEINFOW {
        cbSize: to_u32(std::mem::size_of::<SHELLEXECUTEINFOW>())?,
        fMask: SEE_MASK_FLAG_NO_UI | SEE_MASK_NOASYNC,
        lpVerb: verb.as_ptr(),
        lpFile: file.as_ptr(),
        nShow: SW_SHOWNORMAL,
        ..SHELLEXECUTEINFOW::default()
    };
    // SAFETY: `info` es una `SHELLEXECUTEINFOW` válida y completa para x86_64; `lpVerb` y `lpFile`
    // apuntan a búferes UTF-16 terminados en NUL que viven durante toda la llamada.
    let ok = unsafe { ShellExecuteExW(&mut info) };
    if ok == 0 {
        // Leído justo después de la llamada, antes de cualquier otra API.
        return Err(shell_error(last_error_code()));
    }
    Ok(())
}

/// Las banderas de `IFileOperation::SetOperationFlags` para la papelera.
///
/// `FOFX_RECYCLEONDELETE` manda a la papelera; `FOF_ALLOWUNDO` lo exige el shell para poder deshacer;
/// `FOF_WANTNUKEWARNING` avisa (aun sin interfaz) si el elemento no cabe en la papelera y se borraría
/// de verdad; `FOF_NOERRORUI` evita que el shell muestre diálogos. Nunca se pone `FOF_NOCONFIRMATION`:
/// sin él, el shell no borra definitivamente en silencio.
pub(crate) fn recycle_flags() -> u32 {
    (FOFX_RECYCLEONDELETE | FOF_ALLOWUNDO | FOF_WANTNUKEWARNING | FOF_NOERRORUI).0
}

/// Lo que vio el `sink` durante `PerformOperations`.
#[derive(Default)]
struct SinkState {
    /// El shell confirmó un elemento que acabó en la papelera.
    recycled: AtomicBool,
    /// Se rechazó un borrado definitivo o un borrado terminó sin llegar a la papelera.
    failed: AtomicBool,
}

/// `IFileOperationProgressSink`: veta todo borrado que no vaya a la papelera y anota cómo acabó.
#[implement(IFileOperationProgressSink)]
struct RecycleSink(Arc<SinkState>);

impl IFileOperationProgressSink_Impl for RecycleSink_Impl {
    fn PreDeleteItem(&self, dwflags: u32, _: Ref<IShellItem>) -> windows::core::Result<()> {
        // Sin esta bandera el shell va a borrar de forma definitiva: se aborta antes de que ocurra.
        if dwflags & TSF_DELETE_RECYCLE_IF_POSSIBLE.0.cast_unsigned() == 0 {
            self.0.failed.store(true, Ordering::SeqCst);
            return Err(E_ABORT.into());
        }
        Ok(())
    }

    fn PostDeleteItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        hrdelete: HRESULT,
        psinewlycreated: Ref<IShellItem>,
    ) -> windows::core::Result<()> {
        // El elemento nuevo es el de la papelera: si es nulo, no llegó allí aunque `hrdelete` sea éxito.
        if hrdelete.is_ok() && !psinewlycreated.is_null() {
            self.0.recycled.store(true, Ordering::SeqCst);
        } else {
            self.0.failed.store(true, Ordering::SeqCst);
        }
        Ok(())
    }

    fn StartOperations(&self) -> windows::core::Result<()> {
        Ok(())
    }
    fn FinishOperations(&self, _: HRESULT) -> windows::core::Result<()> {
        Ok(())
    }
    fn PreRenameItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> windows::core::Result<()> {
        Ok(())
    }
    fn PostRenameItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> windows::core::Result<()> {
        Ok(())
    }
    fn PreMoveItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
    ) -> windows::core::Result<()> {
        Ok(())
    }
    fn PostMoveItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> windows::core::Result<()> {
        Ok(())
    }
    fn PreCopyItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
    ) -> windows::core::Result<()> {
        Ok(())
    }
    fn PostCopyItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> windows::core::Result<()> {
        Ok(())
    }
    fn PreNewItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> windows::core::Result<()> {
        Ok(())
    }
    fn PostNewItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: &PCWSTR,
        _: u32,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> windows::core::Result<()> {
        Ok(())
    }
    fn UpdateProgress(&self, _: u32, _: u32) -> windows::core::Result<()> {
        Ok(())
    }
    fn ResetTimer(&self) -> windows::core::Result<()> {
        Ok(())
    }
    fn PauseTimer(&self) -> windows::core::Result<()> {
        Ok(())
    }
    fn ResumeTimer(&self) -> windows::core::Result<()> {
        Ok(())
    }
}

/// Solo hay éxito si el shell confirmó la papelera, nada falló ni se abortó y la ruta ya no está.
pub(crate) fn recycle_outcome(
    recycled: bool,
    failed: bool,
    aborted: bool,
    gone: bool,
) -> io::Result<()> {
    if recycled && !failed && !aborted && gone {
        return Ok(());
    }
    Err(io::Error::other(format!(
        "no se confirmó el envío a la papelera (confirmado por el shell: {recycled}, rechazado o \
         fallido: {failed}, abortado: {aborted}, comprobado que la ruta ya no está: {gone})"
    )))
}

/// Manda `path` a la papelera con `IFileOperation`, en un hilo STA propio. Nunca borra de forma definitiva.
pub fn recycle(path: &Path) -> io::Result<()> {
    // Frontera de confianza: ruta absoluta, sin prefijos de dispositivo ni NUL (falla cerrado).
    check_input_path(path)?;
    // Un destino o un antepasado que sea un punto de reanálisis (enlace o unión) se rechaza: seguir
    // la unión sacaría el borrado de la carpeta que el usuario cree estar tocando.
    if has_reparse_in_path(path)? {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "la ruta o un antepasado es un punto de reanálisis; no se sigue a la papelera",
        ));
    }
    // Sin papelera en el volumen (unidad de red, extraíble, CD…), el shell borraría de verdad: Err.
    if !volume_has_recycle_bin(path)? {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "el volumen no tiene papelera; no se borra de forma definitiva",
        ));
    }

    // Hilo nuevo: el que llama puede estar ya en el MTA y `IFileOperation` quiere un STA.
    let owned = path.to_owned();
    std::thread::Builder::new()
        .spawn(move || recycle_in_sta(&owned))?
        .join()
        .map_err(|_| {
            io::Error::other(
                "no se confirmó el envío a la papelera: el hilo de COM entró en pánico",
            )
        })?
}

/// La parte COM de `recycle`, en un hilo que todavía no tiene COM.
fn recycle_in_sta(path: &Path) -> io::Result<()> {
    // En STA la operación es síncrona y `GetAnyOperationsAborted` dice algo. Los objetos COM se
    // declaran después del guardián.
    let _com = ComGuard::init_sta()?;

    // SAFETY: COM está iniciado en este hilo y el CLSID es el de la implementación del shell.
    let op: IFileOperation = unsafe { CoCreateInstance(&FileOperation, None, CLSCTX_ALL) }
        .map_err(|e| com_err("CoCreateInstance(FileOperation)", e))?;
    // SAFETY: `op` es un objeto COM vivo; las banderas salen de `recycle_flags`.
    unsafe { op.SetOperationFlags(FILEOPERATION_FLAGS(recycle_flags())) }
        .map_err(|e| com_err("IFileOperation::SetOperationFlags", e))?;

    let full = path.to_string_lossy();
    // SAFETY: `op` está vivo; la ruta va como cadena UTF-16 terminada en NUL (HSTRING) y sin `bind_ctx`.
    let item: IShellItem =
        unsafe { SHCreateItemFromParsingName(&HSTRING::from(full.as_ref()), None) }
            .map_err(|e| com_err("SHCreateItemFromParsingName", e))?;
    let state = Arc::new(SinkState::default());
    let sink: IFileOperationProgressSink = RecycleSink(Arc::clone(&state)).into();
    // SAFETY: `op`, `item` y `sink` son objetos COM vivos hasta el final de la función.
    unsafe { op.DeleteItem(&item, &sink) }.map_err(|e| com_err("IFileOperation::DeleteItem", e))?;
    // SAFETY: `op` está vivo y ya tiene el elemento en su cola.
    unsafe { op.PerformOperations() }.map_err(|e| {
        com_err(
            "no se confirmó el envío a la papelera: IFileOperation::PerformOperations",
            e,
        )
    })?;
    // SAFETY: `op` está vivo; se pregunta justo después de ejecutar.
    let aborted = unsafe { op.GetAnyOperationsAborted() }.map_err(|e| {
        com_err(
            "no se confirmó el envío a la papelera: IFileOperation::GetAnyOperationsAborted",
            e,
        )
    })?;
    // Cualquier error distinto de `NotFound` no demuestra que la ruta ya no esté.
    let gone =
        matches!(std::fs::symlink_metadata(path), Err(e) if e.kind() == io::ErrorKind::NotFound);
    recycle_outcome(
        state.recycled.load(Ordering::SeqCst),
        state.failed.load(Ordering::SeqCst),
        aborted.as_bool(),
        gone,
    )
}

#[cfg(test)]
pub(crate) mod tests {
    use std::ffi::OsString;
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};

    use windows_sys::Win32::Foundation::DuplicateHandle;
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    };
    use windows_sys::Win32::System::WindowsProgramming::{
        DRIVE_CDROM, DRIVE_FIXED, DRIVE_NO_ROOT_DIR, DRIVE_RAMDISK, DRIVE_REMOTE, DRIVE_REMOVABLE,
        DRIVE_UNKNOWN,
    };

    use super::*;
    use crate::{KnownFolder, known_folder, spawn_child, system_cmd_exe, system_dir};
    use crate::{adopt_handle, terminate_process};

    const SYSTEM: &str = "S-1-5-18";
    const ADMINS: &str = "S-1-5-32-544";
    const TRUSTED_INSTALLER: &str =
        "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";
    const USERS: &str = "S-1-5-32-545";
    const AUTHENTICATED: &str = "S-1-5-11";
    const ME: &str = "S-1-5-21-1111-2222-3333-1001";
    const CREATOR_OWNER: &str = "S-1-3-0";

    /// `FILE_ALL_ACCESS`, `FILE_GENERIC_READ | FILE_GENERIC_EXECUTE` y `FILE_ADD_FILE`.
    const FULL: u32 = 0x001F_01FF;
    const READ_EXEC: u32 = 0x0012_00A9;
    const ADD_FILE: u32 = 0x2;

    fn ace(sid: &str, allow: bool, inherit_only: bool, mask: u32) -> AceInfo {
        AceInfo {
            sid: sid.to_owned(),
            allow,
            inherit_only,
            mask,
        }
    }

    fn allow(sid: &str, mask: u32) -> AceInfo {
        ace(sid, true, false, mask)
    }

    /// Una carpeta de sistema típica: todo para los administradores y solo lectura para los demás.
    fn system_like_aces() -> Vec<AceInfo> {
        vec![
            allow(TRUSTED_INSTALLER, FULL),
            allow(SYSTEM, FULL),
            allow(ADMINS, FULL),
            allow(USERS, READ_EXEC),
            allow(AUTHENTICATED, READ_EXEC),
        ]
    }

    // ---------- read_hklm_dword ----------

    #[test]
    fn read_hklm_dword_rejects_nul_in_either_name() {
        let err = read_hklm_dword("SOFTWARE\0X", "v").expect_err("NUL en la clave");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        let err = read_hklm_dword("SOFTWARE", "v\0x").expect_err("NUL en el valor");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn read_hklm_dword_missing_key_or_value_is_none() {
        // Ni la clave ni el valor existen: `ERROR_FILE_NOT_FOUND` es `None`, no un error.
        let got = read_hklm_dword(r"SOFTWARE\Dayana-no-existe-w08a", "EnableLUA")
            .expect("una clave ausente no es un error");
        assert_eq!(got, None);
        let got = read_hklm_dword(
            r"SOFTWARE\Microsoft\Windows\CurrentVersion",
            "Dayana-no-existe-w08a",
        )
        .expect("un valor ausente no es un error");
        assert_eq!(got, None);
    }

    #[test]
    #[ignore = "PC real: lee el registro de verdad (Wine no trae las políticas de UAC)"]
    fn read_hklm_dword_enable_lua_is_zero_or_one() {
        let subkey = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System";
        // Varias veces: la API no guarda estado entre llamadas.
        for _ in 0..3 {
            let lua = read_hklm_dword(subkey, "EnableLUA")
                .expect("EnableLUA se puede leer")
                .expect("EnableLUA existe en Windows");
            assert!(lua <= 1, "EnableLUA = {lua}");
            let consent =
                read_hklm_dword(subkey, "ConsentPromptBehaviorAdmin").expect("se puede leer");
            assert!(consent.is_none_or(|v| v <= 5), "consent = {consent:?}");
        }
    }

    #[test]
    #[ignore = "PC real: `Path` es REG_EXPAND_SZ y se pide como DWORD"]
    fn read_hklm_dword_wrong_type_is_err_not_none() {
        let err = read_hklm_dword(
            r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment",
            "Path",
        )
        .expect_err("un valor de otro tipo es un error (ERROR_UNSUPPORTED_TYPE), no None");
        assert_ne!(err.kind(), io::ErrorKind::NotFound);
    }

    // ---------- system_path ----------

    #[test]
    fn split_path_list_drops_empty_pieces_and_keeps_order_and_spaces() {
        assert_eq!(
            split_path_list(r"C:\Windows\system32;;C:\Program Files\x;"),
            vec![r"C:\Windows\system32", r"C:\Program Files\x"]
        );
        assert_eq!(split_path_list(r";;C:\a"), vec![r"C:\a"]);
    }

    #[test]
    fn split_path_list_of_nothing_is_empty() {
        assert!(split_path_list("").is_empty());
        assert!(split_path_list(";;;").is_empty());
    }

    #[test]
    #[ignore = "PC real: lee `HKLM\\SYSTEM\\…\\Session Manager\\Environment\\Path`"]
    fn system_path_is_expanded_and_has_system32() {
        let sys = system_dir().expect("system_dir");
        for _ in 0..3 {
            let entries = system_path().expect("system_path");
            assert!(!entries.is_empty());
            assert!(entries.iter().all(|e| !e.is_empty()), "sin vacíos");
            assert!(
                entries.iter().all(|e| !e.contains('%')),
                "%SystemRoot% tiene que venir expandido: {entries:?}"
            );
            assert!(
                entries
                    .iter()
                    .any(|e| e.eq_ignore_ascii_case(&sys.to_string_lossy())),
                "System32 tiene que estar: {entries:?}"
            );
        }
    }

    // ---------- open_admin_exe ----------

    #[test]
    fn open_deny_write_blocks_writing_and_deleting_while_held() {
        let dir = tempfile::tempdir().expect("tempdir");
        let exe = dir.path().join("x.exe");
        std::fs::write(&exe, b"abc").expect("crea el exe falso");
        let held = open_deny_write(&exe).expect("se abre");
        // 32 = `ERROR_SHARING_VIOLATION`.
        let write = std::fs::OpenOptions::new().write(true).open(&exe);
        assert_eq!(write.expect_err("no se escribe").raw_os_error(), Some(32));
        let delete = std::fs::remove_file(&exe).expect_err("no se borra");
        assert_eq!(delete.raw_os_error(), Some(32));
        // Leerlo otra vez sí: así lo lee `consent.exe` y se mapea al lanzarlo.
        assert_eq!(std::fs::read(&exe).expect("se lee"), b"abc");
        drop(held);
        std::fs::remove_file(&exe).expect("suelto, se borra");
    }

    #[test]
    fn open_deny_write_rejects_unc_relative_and_folders() {
        for path in [r"\\srv\c$\x.exe", "//srv/c$/x.exe", "x.exe"] {
            let err = open_deny_write(Path::new(path)).expect_err(path);
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{path}");
        }
        let dir = tempfile::tempdir().expect("tempdir");
        open_deny_write(dir.path()).expect_err("una carpeta no");
    }

    #[test]
    fn open_admin_exe_returns_a_handle_that_blocks_writing_and_deleting() {
        let dir = tempfile::tempdir().expect("tempdir");
        let exe = dir.path().join("x.exe");
        std::fs::write(&exe, b"abc").expect("crea el exe falso");
        // La regla de verdad rechaza un temporal del usuario: aquí se inyecta una que lo acepta.
        let held = open_checked(&exe, |_, _| Ok(())).expect("se abre");
        // 32 = `ERROR_SHARING_VIOLATION`.
        let write = std::fs::OpenOptions::new().write(true).open(&exe);
        assert_eq!(write.expect_err("no se escribe").raw_os_error(), Some(32));
        let delete = std::fs::remove_file(&exe).expect_err("no se borra");
        assert_eq!(delete.raw_os_error(), Some(32));
        drop(held);
        let err = open_checked(&exe, |_, _| Err("no".to_owned())).expect_err("la regla manda");
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied, "{err}");
        std::fs::remove_file(&exe).expect("suelto, se borra");
    }

    #[test]
    fn open_admin_exe_rejects_a_file_of_the_current_user() {
        let dir = tempfile::tempdir().expect("tempdir");
        let exe = dir.path().join("x.exe");
        std::fs::write(&exe, b"abc").expect("crea el exe falso");
        let err = open_admin_exe(&exe).expect_err("lo escribe el usuario");
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied, "{err}");
    }

    #[test]
    #[ignore = "PC real: la ACL de System32 y la del paquete de winget en WindowsApps"]
    fn open_admin_exe_accepts_system32_and_the_real_winget() {
        let reg = system_dir().expect("system_dir").join("reg.exe");
        let package = appx_package_dir("Microsoft.DesktopAppInstaller_8wekyb3d8bbwe")
            .expect("se busca")
            .expect("winget instalado");
        // Varias veces: ningún estado entre llamadas.
        for _ in 0..3 {
            for exe in [reg.clone(), package.join("winget.exe")] {
                assert!(admin_only_exe(&exe).expect("se comprueba"), "{exe:?}");
                let mut file = open_admin_exe(&exe).expect("se abre");
                let mut head = [0u8; 2];
                std::io::Read::read_exact(&mut file, &mut head).expect("se lee");
                assert_eq!(&head, b"MZ", "{exe:?}");
            }
        }
    }

    // ---------- admin_only_dir ----------

    #[test]
    fn non_admins_accepts_a_system_style_dacl() {
        let aces = system_like_aces();
        assert_eq!(
            grants_write_to_non_admins(TRUSTED_INSTALLER, Some(&aces)),
            Ok(())
        );
        assert_eq!(grants_write_to_non_admins(ADMINS, Some(&aces)), Ok(()));
    }

    #[test]
    fn non_admins_rejects_the_current_user_as_owner() {
        // Aquí el usuario NO cuenta como de confianza (a diferencia de `grants_write_to_others`).
        let aces = system_like_aces();
        let why = grants_write_to_non_admins(ME, Some(&aces)).expect_err("dueño = usuario");
        assert!(why.contains(ME), "el motivo nombra al dueño: {why}");
    }

    #[test]
    fn non_admins_rejects_a_user_ace_with_write() {
        let mut aces = system_like_aces();
        aces.push(allow(ME, FULL));
        let why = grants_write_to_non_admins(SYSTEM, Some(&aces)).expect_err("el usuario escribe");
        assert!(why.contains(ME), "el motivo nombra la ACE: {why}");
    }

    #[test]
    fn non_admins_rejects_users_group_adding_files() {
        let mut aces = system_like_aces();
        aces.push(allow(USERS, ADD_FILE));
        let why = grants_write_to_non_admins(SYSTEM, Some(&aces)).expect_err("Users puede añadir");
        assert!(why.contains(USERS), "{why}");
    }

    #[test]
    fn non_admins_rejects_inherit_only_write_for_others_but_not_creator_owner() {
        let mut aces = system_like_aces();
        aces.push(ace(USERS, true, true, FULL));
        assert!(grants_write_to_non_admins(SYSTEM, Some(&aces)).is_err());
        let mut aces = system_like_aces();
        aces.push(ace(CREATOR_OWNER, true, true, FULL));
        assert_eq!(grants_write_to_non_admins(SYSTEM, Some(&aces)), Ok(()));
    }

    #[test]
    fn non_admins_ignores_deny_aces() {
        let mut aces = system_like_aces();
        aces.push(ace(USERS, false, false, FULL));
        assert_eq!(grants_write_to_non_admins(SYSTEM, Some(&aces)), Ok(()));
    }

    #[test]
    fn non_admins_null_dacl_is_unsafe_and_empty_dacl_is_safe() {
        assert!(grants_write_to_non_admins(SYSTEM, None).is_err());
        assert_eq!(grants_write_to_non_admins(SYSTEM, Some(&[])), Ok(()));
    }

    #[test]
    fn admin_only_dir_rejects_relative_and_missing_paths() {
        let err = admin_only_dir(Path::new("relativa")).expect_err("relativa");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        let dir = tempfile::tempdir().expect("tempdir");
        let err = admin_only_dir(&dir.path().join("no-existe")).expect_err("no existe");
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    #[ignore = "PC real: la DACL de System32 y la del perfil (Wine no guarda las DACL)"]
    fn admin_only_dir_system32_true_and_user_folders_false() {
        let sys = system_dir().expect("system_dir");
        let local = known_folder(KnownFolder::LocalAppData).expect("LocalAppData");
        let tmp = tempfile::tempdir().expect("tempdir");
        for _ in 0..3 {
            assert!(admin_only_dir(&sys).expect("System32"), "System32");
            assert!(
                !admin_only_dir(&local).expect("LocalAppData"),
                "%LOCALAPPDATA% lo escribe el usuario"
            );
            assert!(
                !admin_only_dir(tmp.path()).expect("tempdir"),
                "una carpeta temporal del usuario"
            );
        }
    }

    // ---------- has_reparse_in_path ----------

    #[test]
    fn has_reparse_in_path_plain_nested_folders_are_false() {
        let dir = tempfile::tempdir().expect("tempdir");
        let nested = dir.path().join("a").join("b");
        std::fs::create_dir_all(&nested).expect("create_dir_all");
        let file = nested.join("x.txt");
        std::fs::write(&file, b"x").expect("write");
        assert!(!has_reparse_in_path(&file).expect("archivo"));
        assert!(!has_reparse_in_path(&nested).expect("carpeta"));
    }

    #[test]
    fn has_reparse_in_path_fails_closed_on_relative_and_missing() {
        let err = has_reparse_in_path(Path::new("relativa")).expect_err("relativa");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        let dir = tempfile::tempdir().expect("tempdir");
        let err =
            has_reparse_in_path(&dir.path().join("no").join("existe")).expect_err("no existe");
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    }

    /// `mklink /J enlace destino` con `cmd`, que no pide privilegios.
    pub(crate) fn make_junction(link: &Path, target: &Path) {
        let cmd = system_cmd_exe().expect("cmd.exe");
        let args = [
            OsString::from("/d"),
            OsString::from("/c"),
            OsString::from("mklink"),
            OsString::from("/J"),
            link.as_os_str().to_owned(),
            target.as_os_str().to_owned(),
        ];
        let child = spawn_child(&cmd, &args, &[]).expect("lanzar cmd");
        assert_eq!(child.wait(Duration::from_secs(20)).expect("cmd termina"), 0);
        let attrs = std::fs::symlink_metadata(link)
            .expect("la unión existe")
            .file_attributes();
        assert_ne!(attrs & 0x400, 0, "FILE_ATTRIBUTE_REPARSE_POINT");
    }

    #[test]
    #[ignore = "PC real: `mklink /J` falla en Wine 10; una unión de verdad solo está en Windows"]
    fn has_reparse_in_path_sees_a_junction_as_target_and_as_ancestor() {
        let dir = tempfile::tempdir().expect("tempdir");
        let real = dir.path().join("real");
        std::fs::create_dir(&real).expect("real");
        std::fs::write(real.join("x.txt"), b"x").expect("x.txt");
        let link = dir.path().join("enlace");
        make_junction(&link, &real);
        for _ in 0..3 {
            assert!(has_reparse_in_path(&link).expect("la unión misma"));
            assert!(
                has_reparse_in_path(&link.join("x.txt")).expect("pasa por la unión"),
                "una unión en un antepasado cuenta"
            );
            assert!(!has_reparse_in_path(&real.join("x.txt")).expect("sin unión"));
        }
    }

    // ---------- volume_has_recycle_bin ----------

    #[test]
    fn only_fixed_drives_have_a_recycle_bin() {
        assert!(drive_type_has_recycle_bin(DRIVE_FIXED));
        for t in [
            DRIVE_UNKNOWN,
            DRIVE_NO_ROOT_DIR,
            DRIVE_REMOVABLE,
            DRIVE_REMOTE,
            DRIVE_CDROM,
            DRIVE_RAMDISK,
        ] {
            assert!(!drive_type_has_recycle_bin(t), "tipo {t}");
        }
        // Un valor que no existe también es `false` (fallo cerrado).
        assert!(!drive_type_has_recycle_bin(u32::MAX));
    }

    #[test]
    fn volume_has_recycle_bin_rejects_relative_and_nul() {
        let err = volume_has_recycle_bin(Path::new("relativa")).expect_err("relativa");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        let err = volume_has_recycle_bin(Path::new("C:\\a\0b")).expect_err("NUL");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    #[ignore = "PC real: `SHQueryRecycleBinW` y `GetDriveTypeW` de verdad"]
    fn volume_has_recycle_bin_c_drive_is_true_and_unc_is_false() {
        let sys = system_dir().expect("system_dir");
        for _ in 0..3 {
            assert!(volume_has_recycle_bin(Path::new(r"C:\")).expect(r"C:\"));
            assert!(volume_has_recycle_bin(&sys).expect("System32 está en C:"));
            // Una ruta de red no tiene papelera: `false` o `Err`, nunca `true`.
            let net = volume_has_recycle_bin(Path::new(r"\\localhost\C$\Windows"));
            assert!(!net.unwrap_or(false));
        }
    }

    // ---------- ancestor_replaceable_check y admin_only_exe ----------

    /// `C:\` real: dueño TrustedInstaller; cualquier autenticado puede crear carpetas.
    fn root_aces() -> Vec<AceInfo> {
        vec![
            allow(AUTHENTICATED, 0x4),
            ace(AUTHENTICATED, true, true, 0xE001_0000),
            allow(SYSTEM, FULL),
            allow(ADMINS, FULL),
            allow(USERS, READ_EXEC),
        ]
    }

    /// `System32` y `Program Files` reales.
    fn program_files_aces() -> Vec<AceInfo> {
        vec![
            ace(CREATOR_OWNER, true, true, 0x1000_0000),
            ace(SYSTEM, true, true, 0x1000_0000),
            ace(ADMINS, true, true, 0x1000_0000),
            allow(SYSTEM, 0x0013_01BF),
            allow(ADMINS, 0x0013_01BF),
            allow(USERS, READ_EXEC),
            ace(USERS, true, true, 0xA000_0000),
            allow(TRUSTED_INSTALLER, FULL),
        ]
    }

    #[test]
    fn ancestor_accepts_the_real_drive_root_that_the_strict_rule_rejects() {
        let aces = root_aces();
        assert_eq!(
            ancestor_replaceable_check(TRUSTED_INSTALLER, Some(&aces)),
            Ok(())
        );
        assert!(grants_write_to_non_admins(TRUSTED_INSTALLER, Some(&aces)).is_err());
    }

    #[test]
    fn both_rules_accept_program_files_and_the_winget_package() {
        let winget = vec![allow(USERS, 0x0012_0089), allow(ADMINS, READ_EXEC)];
        for (owner, aces) in [(TRUSTED_INSTALLER, program_files_aces()), (SYSTEM, winget)] {
            assert_eq!(ancestor_replaceable_check(owner, Some(&aces)), Ok(()));
            assert_eq!(grants_write_to_non_admins(owner, Some(&aces)), Ok(()));
        }
    }

    #[test]
    fn ancestor_rejects_what_lets_others_replace_an_existing_component() {
        for mask in [
            0x40,
            0x1_0000,
            0x4_0000,
            0x8_0000,
            0x1000_0000,
            0x4000_0000,
            0x2,
            0x100,
        ] {
            let mut aces = program_files_aces();
            aces.push(allow(AUTHENTICATED, mask));
            assert!(
                ancestor_replaceable_check(TRUSTED_INSTALLER, Some(&aces)).is_err(),
                "{mask:#x}"
            );
        }
        assert!(ancestor_replaceable_check(AUTHENTICATED, Some(&program_files_aces())).is_err());
        assert!(ancestor_replaceable_check(TRUSTED_INSTALLER, None).is_err());
    }

    #[test]
    fn walk_admin_only_fails_on_any_single_bad_level() {
        let exe = Path::new(r"C:\Program Files\x\y.exe");
        let levels: Vec<&Path> = exe.ancestors().collect();
        assert_eq!(levels.len(), 4, "exe, carpeta, antepasado y raíz");
        // Un recorrido sano salvo en `bad`, donde se lee `owner` con `aces` o un enlace.
        let none = Path::new("");
        let walk = |bad: &Path, link: bool, owner: &str, aces: Vec<AceInfo>| {
            walk_admin_only(
                exe,
                |level| Ok(link && level == bad),
                |level| {
                    Ok(if level == bad {
                        (owner.to_owned(), Some(aces.clone()))
                    } else {
                        (TRUSTED_INSTALLER.to_owned(), Some(program_files_aces()))
                    })
                },
                none,
                no_probe,
            )
            .expect("se lee")
        };
        assert!(walk(none, false, ME, Vec::new()), "todo bien");
        for (depth, level) in levels.iter().enumerate() {
            assert!(
                !walk(level, true, TRUSTED_INSTALLER, program_files_aces()),
                "enlace en {level:?}"
            );
            assert!(
                !walk(level, false, ME, program_files_aces()),
                "dueño en {level:?}"
            );
            // Lo que deja la raíz de una unidad solo vale de la carpeta para arriba.
            assert_eq!(
                walk(level, false, TRUSTED_INSTALLER, root_aces()),
                depth >= 2,
                "ACE en {level:?}"
            );
            let broken = |at: &Path| -> io::Result<()> {
                if at == *level {
                    Err(io::Error::from(io::ErrorKind::PermissionDenied))
                } else {
                    Ok(())
                }
            };
            let good = || (TRUSTED_INSTALLER.to_owned(), Some(program_files_aces()));
            walk_admin_only(
                exe,
                |at| broken(at).map(|()| false),
                |_| Ok(good()),
                none,
                no_probe,
            )
            .expect_err("no se pudo mirar el enlace");
            walk_admin_only(
                exe,
                |_| Ok(false),
                |at| broken(at).map(|()| good()),
                none,
                no_probe,
            )
            .expect_err("no se pudo leer la ACL");
        }
    }

    #[test]
    fn reparse_is_checked_from_the_root_down_and_stops_at_the_first_link() {
        let exe = Path::new(r"C:\a\b\c.exe");
        let seen = std::cell::RefCell::new(Vec::new());
        // Enlace en `C:\a` y un error más abajo: sale el enlace sin haber mirado lo de debajo.
        let link = |level: &Path| {
            seen.borrow_mut().push(level.to_path_buf());
            if level == Path::new(r"C:\a") {
                Ok(true)
            } else if level.starts_with(r"C:\a\b") {
                Err(io::Error::from_raw_os_error(53))
            } else {
                Ok(false)
            }
        };
        assert!(any_reparse(exe, link).expect("el enlace manda"));
        assert_eq!(*seen.borrow(), [Path::new(r"C:\"), Path::new(r"C:\a")]);
        seen.borrow_mut().clear();
        let ok = walk_admin_only(
            exe,
            link,
            |_| unreachable!("sin ACL tras un enlace"),
            Path::new(""),
            no_probe,
        )
        .expect("el enlace manda");
        assert!(!ok);
        assert_eq!(*seen.borrow(), [Path::new(r"C:\"), Path::new(r"C:\a")]);
    }

    /// Para los recorridos en los que la sonda no se tiene que llamar.
    fn no_probe(dir: &Path) -> io::Result<bool> {
        panic!("la sonda no se tenía que llamar: {dir:?}")
    }

    const WINGET_EXE: &str = r"C:\Program Files\WindowsApps\pkg\winget.exe";
    const WINDOWS_APPS: &str = r"C:\Program Files\WindowsApps";

    /// Recorre `exe` con todo sano salvo `denied`, cuya ACL no se puede leer (el error `code`).
    fn walk_denied(
        exe: &str,
        denied: &str,
        code: i32,
        windows_apps: &str,
        probe: impl Fn(&Path) -> io::Result<bool>,
    ) -> io::Result<bool> {
        walk_admin_only(
            Path::new(exe),
            |_| Ok(false),
            |level| {
                if level == Path::new(denied) {
                    Err(io::Error::from_raw_os_error(code))
                } else {
                    Ok((TRUSTED_INSTALLER.to_owned(), Some(program_files_aces())))
                }
            },
            Path::new(windows_apps),
            probe,
        )
    }

    #[test]
    fn walk_accepts_unreadable_windows_apps_only_if_the_token_cannot_change_it() {
        let probed = std::cell::RefCell::new(Vec::new());
        let ok = walk_denied(WINGET_EXE, WINDOWS_APPS, 5, WINDOWS_APPS, |dir| {
            probed.borrow_mut().push(dir.to_path_buf());
            Ok(false)
        })
        .expect("se acepta");
        assert!(ok);
        assert_eq!(*probed.borrow(), [Path::new(WINDOWS_APPS)]);
        let ok = walk_denied(WINGET_EXE, WINDOWS_APPS, 5, WINDOWS_APPS, |_| Ok(true))
            .expect("se decide");
        assert!(!ok, "si el token puede cambiarla, no vale");
        let err = walk_denied(WINGET_EXE, WINDOWS_APPS, 5, WINDOWS_APPS, |_| {
            Err(io::Error::from_raw_os_error(32))
        })
        .expect_err("la sonda falla: no se decide");
        assert_eq!(err.raw_os_error(), Some(32));
    }

    #[test]
    fn walk_compares_windows_apps_ignoring_case() {
        let known = r"c:\PROGRAM FILES\windowsapps";
        assert!(
            walk_denied(WINGET_EXE, WINDOWS_APPS, 5, known, |_| Ok(false)).expect("es la misma")
        );
    }

    #[test]
    fn walk_keeps_checking_the_levels_above_windows_apps() {
        for bad in [r"C:\Program Files", r"C:\"] {
            let ok = walk_admin_only(
                Path::new(WINGET_EXE),
                |_| Ok(false),
                |level| {
                    if level == Path::new(WINDOWS_APPS) {
                        return Err(io::Error::from_raw_os_error(5));
                    }
                    let owner = if level == Path::new(bad) {
                        ME
                    } else {
                        TRUSTED_INSTALLER
                    };
                    Ok((owner.to_owned(), Some(program_files_aces())))
                },
                Path::new(WINDOWS_APPS),
                |_| Ok(false),
            )
            .expect("se decide");
            assert!(!ok, "{bad}");
        }
    }

    #[test]
    fn walk_any_other_unreadable_level_is_still_an_error() {
        let other = r"D:\x\WindowsApps\pkg\winget.exe";
        for (exe, denied, code, known) in [
            // Otro antepasado, la raíz, la carpeta del exe y el exe.
            (WINGET_EXE, r"C:\Program Files", 5, WINDOWS_APPS),
            (WINGET_EXE, r"C:\", 5, WINDOWS_APPS),
            (
                WINGET_EXE,
                r"C:\Program Files\WindowsApps\pkg",
                5,
                WINDOWS_APPS,
            ),
            (WINGET_EXE, WINGET_EXE, 5, WINDOWS_APPS),
            // La propia WindowsApps como carpeta del exe o como exe: profundidad < 2.
            (
                r"C:\Program Files\WindowsApps\winget.exe",
                WINDOWS_APPS,
                5,
                WINDOWS_APPS,
            ),
            (WINDOWS_APPS, WINDOWS_APPS, 5, WINDOWS_APPS),
            // Otro error en WindowsApps.
            (WINGET_EXE, WINDOWS_APPS, 32, WINDOWS_APPS),
            // Una carpeta `WindowsApps` que no es la de Program Files.
            (other, r"D:\x\WindowsApps", 5, WINDOWS_APPS),
        ] {
            let err = walk_denied(exe, denied, code, known, no_probe).expect_err(denied);
            assert_eq!(err.raw_os_error(), Some(code), "{exe} / {denied}");
        }
    }

    #[test]
    fn any_right_opens_asks_each_right_alone_and_fails_closed() {
        // DELETE, WRITE_DAC, WRITE_OWNER, FILE_DELETE_CHILD, FILE_ADD_FILE y FILE_WRITE_ATTRIBUTES.
        const RIGHTS: [u32; 6] = [0x1_0000, 0x4_0000, 0x8_0000, 0x40, 0x2, 0x100];
        let denied = || -> io::Result<()> { Err(io::Error::from_raw_os_error(5)) };
        let asked = std::cell::RefCell::new(Vec::new());
        let got = any_right_opens(|right| {
            asked.borrow_mut().push(right);
            denied()
        })
        .expect("todo denegado");
        assert!(!got);
        assert_eq!(*asked.borrow(), RIGHTS);
        for granted in RIGHTS {
            let got = any_right_opens(|right| if right == granted { Ok(()) } else { denied() })
                .expect("se decide");
            assert!(got, "{granted:#x}");
            let err = any_right_opens(|right| {
                if right == granted {
                    Err(io::Error::from_raw_os_error(32))
                } else {
                    denied()
                }
            })
            .expect_err("otro error no se toma por un no");
            assert_eq!(err.raw_os_error(), Some(32), "{granted:#x}");
        }
    }

    #[test]
    fn token_can_change_its_own_folder_and_a_missing_one_is_an_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        for _ in 0..3 {
            assert!(token_can_change(dir.path()).expect("se sondea"));
        }
        let err = token_can_change(&dir.path().join("no-existe")).expect_err("no existe");
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    #[ignore = "PC real: la ACL condicional de `WindowsApps`, sin elevar"]
    fn token_cannot_change_the_real_windows_apps() {
        assert!(
            !crate::is_elevated().expect("TokenElevation"),
            "se ejecuta sin elevar"
        );
        let apps = known_folder(KnownFolder::ProgramFiles)
            .expect("ProgramFiles")
            .join("WindowsApps");
        for _ in 0..3 {
            // La premisa de la excepción: sin elevar, la ACL no se deja leer.
            let err = open_read_control(&apps).expect_err("READ_CONTROL denegado");
            assert_eq!(err.raw_os_error(), Some(5), "{err}");
            assert!(!token_can_change(&apps).expect("se sondea"));
        }
    }

    #[test]
    fn admin_only_exe_rejects_bad_paths_and_unc() {
        let err = admin_only_exe(Path::new("relativa.exe")).expect_err("relativa");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        for unc in [r"\\srv\share\x.exe", "//srv/share/x.exe"] {
            assert!(!admin_only_exe(Path::new(unc)).expect(unc), "{unc}");
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let err = admin_only_exe(&dir.path().join("no-existe.exe")).expect_err("no existe");
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    #[ignore = "PC real: las DACL de System32, WindowsApps y un temporal, sin elevar"]
    fn admin_only_exe_system_and_winget_true_own_file_false() {
        assert!(
            !crate::is_elevated().expect("TokenElevation"),
            "se ejecuta sin elevar"
        );
        let winget = appx_package_dir("Microsoft.DesktopAppInstaller_8wekyb3d8bbwe")
            .expect("consulta")
            .expect("App Installer está instalado")
            .join("winget.exe");
        let tmp = tempfile::tempdir().expect("tempdir");
        let own = tmp.path().join("propio.exe");
        std::fs::write(&own, b"MZ").expect("archivo propio");
        let cmd = system_dir().expect("system_dir").join("cmd.exe");
        for _ in 0..3 {
            for (path, expected) in [(&cmd, true), (&winget, true), (&own, false)] {
                let got = admin_only_exe(path).unwrap_or_else(|e| panic!("{path:?}: {e}"));
                assert_eq!(got, expected, "{path:?}");
            }
        }
    }

    // ---------- appx_package_dir ----------

    #[test]
    fn family_name_accepts_the_real_one_and_rejects_the_rest() {
        assert!(is_valid_family_name(
            "Microsoft.DesktopAppInstaller_8wekyb3d8bbwe"
        ));
        assert!(!is_valid_family_name(""));
        for bad in [
            r"..\x_8wekyb3d8bbwe",
            "a/b",
            "a b",
            "a\0b",
            "a*",
            "Nombre_ñ",
            "a:b",
        ] {
            assert!(!is_valid_family_name(bad), "{bad:?}");
        }
        assert!(is_valid_family_name(&"a".repeat(64)));
        assert!(!is_valid_family_name(&"a".repeat(65)));
    }

    #[test]
    fn appx_package_dir_rejects_a_bad_family_name() {
        for bad in ["", r"..\x", "a\0b", "a b"] {
            let err = appx_package_dir(bad).expect_err(bad);
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{bad:?}");
        }
    }

    #[test]
    #[ignore = "PC real: App Installer (winget) en %ProgramFiles%\\WindowsApps"]
    fn appx_package_dir_finds_winget_and_none_for_unknown() {
        for _ in 0..3 {
            let dir = appx_package_dir("Microsoft.DesktopAppInstaller_8wekyb3d8bbwe")
                .expect("consulta")
                .expect("App Installer está instalado");
            let text = dir.to_string_lossy().to_ascii_lowercase();
            assert!(text.contains(r"\windowsapps\"), "{text}");
            assert!(dir.join("winget.exe").is_file(), "{dir:?}");
            assert_eq!(
                appx_package_dir("Dayana.NoExiste_8wekyb3d8bbwe").expect("consulta"),
                None
            );
        }
    }

    // ---------- shell_execute_runas y shell_open ----------

    #[test]
    fn shell_error_keeps_the_win32_code_and_uac_cancel_is_told_apart() {
        let cancelled = shell_error(1223);
        assert_eq!(cancelled.raw_os_error(), Some(1223));
        assert!(is_uac_cancelled(&cancelled));
        let denied = shell_error(5);
        assert_eq!(denied.raw_os_error(), Some(5));
        assert!(!is_uac_cancelled(&denied));
        assert!(!is_uac_cancelled(&io::Error::other("otra cosa")));
    }

    #[test]
    fn runas_rejects_relative_exe_and_nul_without_launching_anything() {
        let t = Duration::from_secs(1);
        let err = shell_execute_runas(Path::new("whoami.exe"), "", t).expect_err("relativa");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        let err = shell_execute_runas(Path::new("C:\\Windows\\System32\\a\0b.exe"), "", t)
            .expect_err("NUL en el exe");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        let err = shell_execute_runas(Path::new(r"C:\Windows\System32\whoami.exe"), "/all\0x", t)
            .expect_err("NUL en los parámetros");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        // Nada de rutas de dispositivo: `check_input_path` las rechaza antes de lanzar.
        let err = shell_execute_runas(Path::new(r"\\?\C:\Windows\System32\whoami.exe"), "", t)
            .expect_err("prefijo de dispositivo");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn wait_or_kill_returns_the_exit_code() {
        let cmd = system_cmd_exe().expect("cmd.exe");
        let args = ["/d", "/c", "exit", "7"].map(OsString::from);
        let child = spawn_child(&cmd, &args, &[]).expect("lanzar cmd");
        assert_eq!(
            wait_or_kill(child.handle(), Duration::from_secs(20)).expect("termina solo"),
            7
        );
    }

    #[test]
    fn wait_or_kill_terminates_the_process_when_the_time_is_up() {
        // R-133: `ping -n 30` dura unos 30 s; con 300 ms de plazo se termina y se avisa con `TimedOut`.
        let cmd = system_cmd_exe().expect("cmd.exe");
        let args = ["/d", "/c", "ping", "-n", "30", "127.0.0.1"].map(OsString::from);
        let child = spawn_child(&cmd, &args, &[]).expect("lanzar cmd");
        let spare = child.handle().try_clone().expect("duplicar el handle");
        let started = std::time::Instant::now();
        let err = wait_or_kill(child.handle(), Duration::from_millis(300)).expect_err("vence");
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "no espera al ping"
        );
        // Ya está muerto: esperar de nuevo da el código enseguida, sin esperar los 30 s.
        let code = crate::wait_process(&spare, Duration::from_secs(5))
            .expect("el proceso murió al vencer el plazo");
        assert_ne!(code, 0, "terminado a la fuerza, no por su propio pie");
    }

    #[test]
    fn wait_or_kill_says_the_process_is_still_alive_when_it_cannot_terminate_it() {
        // R-133: con un handle sin `PROCESS_TERMINATE`, como el de un proceso elevado visto sin elevar.
        let cmd = system_cmd_exe().expect("cmd.exe");
        let args = ["/d", "/c", "ping", "-n", "30", "127.0.0.1"].map(OsString::from);
        let child = spawn_child(&cmd, &args, &[]).expect("lanzar cmd");
        let mut raw = std::ptr::null_mut();
        // SAFETY: no recibe nada; devuelve el pseudo-handle del propio proceso, que no se cierra.
        let own = unsafe { GetCurrentProcess() };
        // SAFETY: `own` y `child.handle()` están vivos y `raw` es de salida.
        let ok = unsafe {
            DuplicateHandle(
                own,
                child.handle().as_raw_handle(),
                own,
                &mut raw,
                PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
                0,
                0,
            )
        };
        assert_ne!(ok, 0, "DuplicateHandle: {}", io::Error::last_os_error());
        let limited = adopt_handle(raw).expect("handle duplicado");
        let result = wait_or_kill(&limited, Duration::from_millis(300));
        // Se limpia antes de comprobar; además `TerminateProcess` solo va bien si seguía vivo.
        terminate_process(child.handle()).expect("terminar con el handle original");
        let err = result.expect_err("vence y no se puede terminar");
        // El contrato con `tools::sudo_windows`: se lanzó y puede seguir vivo.
        assert_eq!(err.kind(), io::ErrorKind::ResourceBusy, "{err}");
        assert_eq!(err.raw_os_error(), None, "{err}");
        assert!(err.to_string().contains("sigue vivo"), "{err}");
    }

    #[test]
    fn shell_open_rejects_nul() {
        let err = shell_open("https://exa\0mple.com").expect_err("NUL");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    #[ignore = "PC real: sesión SIN elevar; hay que ACEPTAR el consentimiento de UAC"]
    fn runas_fltmc_exits_zero_only_when_really_elevated() {
        // `fltmc` sin elevar termina con error: un 0 demuestra que `runas` elevó.
        let fltmc = system_dir().expect("system_dir").join("fltmc.exe");
        let code = shell_execute_runas(&fltmc, "", Duration::from_secs(60)).expect("elevado");
        assert_eq!(code, 0, "fltmc solo termina bien elevado");
    }

    #[test]
    #[ignore = "PC real: sesión SIN elevar; hay que CANCELAR el consentimiento de UAC"]
    fn runas_cancelled_uac_is_reported_as_cancelled() {
        let fltmc = system_dir().expect("system_dir").join("fltmc.exe");
        let err = shell_execute_runas(&fltmc, "", Duration::from_secs(60)).expect_err("cancelar");
        assert!(is_uac_cancelled(&err), "{err}");
    }

    #[test]
    #[ignore = "PC real: UAC interactivo; comprueba R-133 con un proceso elevado (usar --nocapture)"]
    fn runas_timeout_ends_the_elevated_process_or_says_it_is_still_alive() {
        // Un proceso elevado puede no dejarse terminar desde uno sin elevar: si no se pudo, el error
        // tiene que decirlo (no `TimedOut` a secas) y la prueba lo deja anotado para ADR-66.
        let ping = system_dir().expect("system_dir").join("ping.exe");
        let result = shell_execute_runas(&ping, "-n 60 127.0.0.1", Duration::from_secs(3));
        println!("R-133 con un proceso elevado: {result:?}");
        match result {
            Ok(code) => panic!("no debería terminar en 3 s (código {code})"),
            Err(e) if is_uac_cancelled(&e) => panic!("UAC cancelado: no se probó nada ({e})"),
            Err(e) if e.kind() == io::ErrorKind::TimedOut => {}
            Err(e) => assert!(e.to_string().contains("sigue vivo"), "{e}"),
        }
    }

    #[test]
    #[ignore = "PC real: abre el navegador (Wine no tiene shell de verdad)"]
    fn shell_open_https_url_returns_without_waiting() {
        let started = std::time::Instant::now();
        shell_open("https://example.com").expect("abrir");
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    // ---------- recycle ----------

    #[test]
    fn recycle_flags_always_recycle_and_never_delete_silently() {
        const FOF_ALLOWUNDO: u32 = 0x0040;
        const FOF_NOCONFIRMATION: u32 = 0x0010;
        const FOF_NOERRORUI: u32 = 0x0400;
        const FOF_WANTNUKEWARNING: u32 = 0x4000;
        const FOFX_RECYCLEONDELETE: u32 = 0x0008_0000;
        let f = recycle_flags();
        assert_ne!(f & FOFX_RECYCLEONDELETE, 0, "FOFX_RECYCLEONDELETE");
        assert_ne!(f & FOF_ALLOWUNDO, 0, "FOF_ALLOWUNDO");
        assert_ne!(
            f & FOF_WANTNUKEWARNING,
            0,
            "FOF_WANTNUKEWARNING avisa si no cabe en la papelera"
        );
        assert_ne!(
            f & FOF_NOERRORUI,
            0,
            "FOF_NOERRORUI: el demonio no muestra diálogos de error"
        );
        assert_eq!(
            f & FOF_NOCONFIRMATION,
            0,
            "FOF_NOCONFIRMATION permitiría borrar de verdad en silencio"
        );
    }

    #[test]
    fn recycle_rejects_relative_and_missing_paths_and_touches_nothing() {
        let err = recycle(Path::new("relativa.txt")).expect_err("relativa");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        let dir = tempfile::tempdir().expect("tempdir");
        let err = recycle(&dir.path().join("no-existe.txt")).expect_err("no existe");
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
        assert!(dir.path().is_dir(), "la carpeta sigue ahí");
    }

    /// Cuántos elementos hay en la papelera de `root`: la señal de que el archivo acabó ahí.
    fn recycle_bin_items(root: &str) -> i64 {
        use windows_sys::Win32::UI::Shell::{SHQUERYRBINFO, SHQueryRecycleBinW};
        let wide: Vec<u16> = root.encode_utf16().chain(Some(0)).collect();
        let mut info = SHQUERYRBINFO {
            cbSize: u32::try_from(size_of::<SHQUERYRBINFO>()).expect("cabe en u32"),
            i64Size: 0,
            i64NumItems: 0,
        };
        // SAFETY: `wide` termina en NUL y vive durante la llamada; `info` lleva su `cbSize` puesto.
        let hr = unsafe { SHQueryRecycleBinW(wide.as_ptr(), &mut info) };
        assert!(hr >= 0, "SHQueryRecycleBinW falló: {hr:#x}");
        info.i64NumItems
    }

    fn recycle_one_temp_file(dir: &Path, name: &str) {
        let file = dir.join(name);
        std::fs::write(&file, b"dayana w-08a").expect("write");
        let before = recycle_bin_items(r"C:\");
        recycle(&file).expect("a la papelera");
        assert!(!file.exists(), "el archivo ya no está en su sitio");
        assert_eq!(
            recycle_bin_items(r"C:\"),
            before + 1,
            "y está en la papelera"
        );
    }

    #[test]
    #[ignore = "PC real: IFileOperation y la papelera de C: (Wine no tiene papelera)"]
    fn recycle_sends_a_temp_file_to_the_bin_repeatedly_and_from_new_threads() {
        let dir = tempfile::tempdir().expect("tempdir");
        // COM real: la llamada se repite en el mismo hilo y en hilos nuevos.
        for i in 0..3 {
            recycle_one_temp_file(dir.path(), &format!("mismo-hilo-{i}.txt"));
        }
        for i in 0..3 {
            let path = dir.path().to_owned();
            std::thread::spawn(move || {
                recycle_one_temp_file(&path, &format!("hilo-nuevo-{i}.txt"))
            })
            .join()
            .expect("el hilo no entra en pánico");
        }
    }

    #[test]
    #[ignore = "PC real: una unión (`mklink /J`) en un antepasado no se sigue"]
    fn recycle_refuses_a_path_through_a_junction_and_leaves_the_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let real = dir.path().join("real");
        std::fs::create_dir(&real).expect("real");
        let file = real.join("x.txt");
        std::fs::write(&file, b"x").expect("x.txt");
        let link = dir.path().join("enlace");
        make_junction(&link, &real);
        let err = recycle(&link.join("x.txt")).expect_err("pasa por una unión");
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert!(file.exists(), "no se tocó nada");
    }

    #[test]
    fn recycle_outcome_is_ok_only_when_everything_confirms_the_bin() {
        // Las 16 combinaciones: bits de `recycled`, `failed`, `aborted` y `gone`.
        for n in 0..16u8 {
            let [recycled, failed, aborted, gone] = [8, 4, 2, 1].map(|bit| n & bit != 0);
            let result = recycle_outcome(recycled, failed, aborted, gone);
            if recycled && !failed && !aborted && gone {
                assert!(result.is_ok());
            } else {
                let err = result.expect_err("no confirmado");
                assert!(err.to_string().contains("no se confirmó"), "{n}: {err}");
            }
        }
    }

    #[test]
    fn recycle_sink_vetoes_a_permanent_delete_and_needs_the_new_item() {
        let state = Arc::new(SinkState::default());
        let sink: IFileOperationProgressSink = RecycleSink(Arc::clone(&state)).into();
        let recycle_flag = TSF_DELETE_RECYCLE_IF_POSSIBLE.0.cast_unsigned();
        // SAFETY: `sink` está vivo y los métodos admiten un elemento nulo.
        unsafe { sink.PreDeleteItem(recycle_flag, None) }.expect("a la papelera: sigue");
        assert!(!state.failed.load(Ordering::SeqCst));
        // SAFETY: igual que arriba.
        let veto = unsafe { sink.PreDeleteItem(0, None) }.expect_err("definitivo: se veta");
        assert_eq!(veto.code(), E_ABORT);
        assert!(state.failed.load(Ordering::SeqCst));

        let state = Arc::new(SinkState::default());
        let sink: IFileOperationProgressSink = RecycleSink(Arc::clone(&state)).into();
        // SAFETY: igual que arriba; éxito sin elemento nuevo es un borrado que no llegó a la papelera.
        unsafe { sink.PostDeleteItem(recycle_flag, None, HRESULT(0), None) }.expect("anota");
        assert!(state.failed.load(Ordering::SeqCst));
        assert!(!state.recycled.load(Ordering::SeqCst));
    }

    #[test]
    #[ignore = "PC real: `\\\\localhost\\C$` (recurso administrativo) no tiene papelera"]
    fn recycle_refuses_a_unc_path_and_leaves_the_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("unc.txt");
        std::fs::write(&file, b"x").expect("write");
        let local = file.to_str().expect("ruta UTF-8");
        let (drive, rest) = local.split_once(':').expect("ruta con unidad");
        let unc = format!(r"\\localhost\{drive}${rest}");
        let err = recycle(Path::new(&unc)).expect_err("sin papelera");
        assert_eq!(err.kind(), io::ErrorKind::Unsupported, "{err}");
        assert!(file.exists(), "no se tocó nada");
    }

    #[test]
    #[ignore = "PC real: un archivo abierto sin compartir no se puede mandar a la papelera"]
    fn recycle_fails_on_a_locked_file_and_leaves_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("abierto.txt");
        std::fs::write(&file, b"x").expect("write");
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&file)
            .expect("abrir sin compartir");
        let result = recycle(&file);
        drop(lock);
        println!("recycle de un archivo abierto: {result:?}");
        result.expect_err("está abierto");
        assert!(file.exists(), "el archivo sigue");
    }
}
