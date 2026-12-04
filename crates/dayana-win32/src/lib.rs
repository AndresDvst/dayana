//! Único crate con `unsafe` (ADR-72): DPAPI, DACL al crear, `final_path` y comprobación de la tubería.
//! Solo expone funciones seguras. Vacío fuera de Windows.
#![cfg(windows)]
#![allow(unsafe_code)]
#![deny(
    unsafe_op_in_unsafe_fn,
    clippy::undocumented_unsafe_blocks,
    clippy::multiple_unsafe_ops_per_block
)]

pub mod audio;
mod com;
pub mod input_guard;
pub mod media;
mod pipe;
pub mod power;
pub mod window_style;

pub use pipe::{
    Child, create_pipe_pool, nonce_pipe, pipe_dacl_sddl, pipe_server_sddl, process_creation_time,
    process_id, same_image, spawn_child,
};

use std::ffi::{OsStr, OsString, c_void};
use std::fs::File;
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::MetadataExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, IntoRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::ptr;
use std::time::Duration;

use tokio::net::windows::named_pipe::{NamedPipeClient, NamedPipeServer};
use windows_sys::Win32::Foundation::{
    ERROR_INSUFFICIENT_BUFFER, GENERIC_READ, GENERIC_WRITE, GetLastError, HANDLE,
    INVALID_HANDLE_VALUE, LocalFree, WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSecurityDescriptorToStringSecurityDescriptorW, ConvertSidToStringSidW,
    ConvertStringSecurityDescriptorToSecurityDescriptorW, ConvertStringSidToSidW, GetSecurityInfo,
    SDDL_REVISION_1, SE_FILE_OBJECT, SE_OBJECT_TYPE,
};
use windows_sys::Win32::Security::Cryptography::{
    BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom, CRYPT_INTEGER_BLOB,
    CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};
use windows_sys::Win32::Security::{
    ACE_HEADER, ACL, CreateRestrictedToken, DACL_SECURITY_INFORMATION, DISABLE_MAX_PRIVILEGE,
    GetAce, GetLengthSid, GetTokenInformation, INHERIT_ONLY_ACE, IsValidSid,
    OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES,
    SID_AND_ATTRIBUTES, TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE, TOKEN_ELEVATION, TOKEN_GROUPS,
    TOKEN_INFORMATION_CLASS, TOKEN_QUERY, TOKEN_USER, TokenElevation, TokenLogonSid, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, CREATE_NEW, CreateDirectoryW, CreateFileW, FILE_ATTRIBUTE_NORMAL,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OVERLAPPED,
    FILE_NAME_NORMALIZED, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, FILE_TYPE_DISK, FILE_TYPE_PIPE, FILE_TYPE_UNKNOWN,
    GetFileInformationByHandle, GetFileType, GetFileVersionInfoSizeW, GetFileVersionInfoW,
    GetFinalPathNameByHandleW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    OPEN_EXISTING, READ_CONTROL, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT, VOLUME_NAME_DOS,
    VS_FIXEDFILEINFO, VerQueryValueW,
};
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject,
};
use windows_sys::Win32::System::LibraryLoader::{
    LOAD_LIBRARY_SEARCH_APPLICATION_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories,
    SetDllDirectoryW,
};
use windows_sys::Win32::System::Pipes::{GetNamedPipeClientProcessId, GetNamedPipeServerProcessId};
use windows_sys::Win32::System::SystemInformation::{
    GetSystemDirectoryW, GlobalMemoryStatusEx, MEMORYSTATUSEX,
};
use windows_sys::Win32::System::Threading::{
    CREATE_SUSPENDED, CreateProcessAsUserW, GetCurrentProcess, GetExitCodeProcess, INFINITE,
    OpenProcess, OpenProcessToken, PROCESS_INFORMATION, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, QueryFullProcessImageNameW,
    ResumeThread, STARTUPINFOW, TerminateProcess, WaitForSingleObject,
};
use windows_sys::Win32::UI::Shell::{
    FOLDERID_Documents, FOLDERID_LocalAppData, FOLDERID_Profile, FOLDERID_RoamingAppData,
    KF_FLAG_DEFAULT, SHGetKnownFolderPath,
};

/// SID marcador de la barrera (ADR-67, D-87): único y estable, no secreto.
/// Las tres subautoridades se eligieron al azar una sola vez; no se cambian nunca.
pub const MARKER_SID: &str = "S-1-5-21-3258657775-2065002515-2093347753-1000";

/// Entropía fija de DPAPI (B1, ADR-68). No es secreta ni protege frente a otro proceso del mismo
/// usuario, que puede leerla del binario: solo separa nuestros blobs de los de otras apps. La
/// protección real frente al hijo restringido es la DACL con la ACE `D` del marcador (ADR-67).
/// Cambiarla deja ilegibles los secretos ya guardados.
const DPAPI_ENTROPY: &[u8] = b"dayana-dpapi-secrets-v1";

/// Longitud máxima de una ruta de Win32 en UTF-16 (rutas `\\?\`), para `QueryFullProcessImageNameW`.
const MAX_WIDE_PATH: usize = 32_768;

/// Un SID en texto cabe de sobra en esto (S-1-…, 15 subautoridades como mucho: < 200).
const MAX_SID_TEXT: usize = 256;

/// Memoria reservada por Win32 que hay que liberar con `LocalFree` (ADR-72, regla 3).
struct LocalMem(*mut c_void);

impl Drop for LocalMem {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: el puntero lo reservó Win32 con `LocalAlloc` (lo dice la API que lo devolvió),
            // es el único dueño y no se usa después. El valor devuelto se descarta porque en `Drop` no
            // hay a quién informar; `LocalFree` solo falla con un puntero no válido.
            unsafe { LocalFree(self.0) };
        }
    }
}

/// Longitud que cabe en `u32` (frontera de las llamadas Win32, ADR-72 regla 4).
fn to_u32(len: usize) -> io::Result<u32> {
    u32::try_from(len).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("longitud {len} demasiado grande para Win32 (no cabe en u32)"),
        )
    })
}

/// UTF-16 terminado en NUL; rechaza los NUL interiores (ADR-72 regla 4).
fn to_wide(s: &OsStr) -> io::Result<Vec<u16>> {
    let mut wide: Vec<u16> = s.encode_wide().collect();
    if wide.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "la cadena para Win32 tiene un carácter NUL interior",
        ));
    }
    wide.push(0);
    Ok(wide)
}

/// Pasa un *handle* de `CreateFileW` u `OpenProcess` a `OwnedHandle`, o el error de Win32.
/// Hay que llamarla justo después de la llamada, antes de que otra cambie `GetLastError`.
fn owned_handle(raw: HANDLE) -> io::Result<OwnedHandle> {
    if raw.is_null() || raw == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `raw` es un handle válido recién abierto (no es nulo ni `INVALID_HANDLE_VALUE`) y nadie
    // más es su dueño: `OwnedHandle` lo cierra una sola vez.
    Ok(unsafe { OwnedHandle::from_raw_handle(raw) })
}

/// Igual que `owned_handle` pero sin error: un handle nulo o inválido es `None`. Para handles que ya
/// devolvió una llamada con éxito, donde `GetLastError` no dice nada.
fn adopt_handle(raw: HANDLE) -> Option<OwnedHandle> {
    if raw.is_null() || raw == INVALID_HANDLE_VALUE {
        return None;
    }
    // SAFETY: `raw` no es nulo ni `INVALID_HANDLE_VALUE`, lo devolvió una API de creación con éxito y
    // nadie más es su dueño: `OwnedHandle` lo cierra una sola vez.
    Some(unsafe { OwnedHandle::from_raw_handle(raw) })
}

/// Descripción de un búfer de entrada para DPAPI. DPAPI no escribe en él.
fn in_blob(data: &[u8]) -> io::Result<CRYPT_INTEGER_BLOB> {
    Ok(CRYPT_INTEGER_BLOB {
        cbData: to_u32(data.len())?,
        pbData: data.as_ptr().cast_mut(),
    })
}

/// Copia el blob de salida de DPAPI, lo pone a cero y lo libera con `LocalFree` (también si falla).
/// `pbData` nulo con `cbData > 0` es un fallo (fallo cerrado), nunca un resultado vacío.
/// El `Vec` devuelto puede contener un secreto: quien lo use debe borrarlo al terminar.
fn take_out_blob(out: CRYPT_INTEGER_BLOB) -> io::Result<Vec<u8>> {
    let mem = LocalMem(out.pbData.cast());
    if out.cbData == 0 {
        return Ok(Vec::new());
    }
    if mem.0.is_null() {
        return Err(io::Error::other("DPAPI devolvió datos con el puntero nulo"));
    }
    let len = out.cbData as usize; // `u32 → usize` no pierde nada en Windows
    // SAFETY: DPAPI devolvió `cbData` bytes válidos en `pbData`, que vive hasta que `mem` se libere,
    // al final de esta función y después de copiar.
    let copy = unsafe { std::slice::from_raw_parts(out.pbData, len) }.to_vec();
    // Se borra el original antes del `LocalFree`; `write_volatile` impide que se optimice.
    for i in 0..len {
        // SAFETY: `i < cbData`, así que la escritura cae dentro del búfer de DPAPI, que sigue vivo.
        unsafe { ptr::write_volatile(out.pbData.wrapping_add(i), 0) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
    Ok(copy)
}

/// Cifra con DPAPI en el ámbito del usuario, sin interfaz y con la entropía fija (B1, ADR-68).
pub fn dpapi_protect(data: &[u8]) -> io::Result<Vec<u8>> {
    let input = in_blob(data)?;
    let entropy = in_blob(DPAPI_ENTROPY)?;
    let mut out = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: ptr::null_mut(),
    };
    // SAFETY: `input` y `entropy` apuntan a slices vivos durante la llamada y con su longitud exacta;
    // la descripción, lo reservado y el *prompt* son nulos (permitido); `out` es un puntero de salida
    // válido que DPAPI rellena con memoria de `LocalAlloc`.
    let ok = unsafe {
        CryptProtectData(
            &input,
            ptr::null(),
            &entropy,
            ptr::null(),
            ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let blob = take_out_blob(out)?;
    if blob.is_empty() {
        // Un blob cifrado nunca está vacío: si lo está, algo falló (fallo cerrado).
        return Err(io::Error::other("DPAPI devolvió un blob cifrado vacío"));
    }
    Ok(blob)
}

/// Descifra un blob de `dpapi_protect`. Una entrada vacía o malformada → `Err`; solo un secreto que
/// se cifró vacío vuelve vacío. El `Vec` devuelto puede ser un secreto: quien lo use debe borrarlo.
/// El error de DPAPI se devuelve tal cual (con su código del SO): un fallo pasajero no es «corrupto».
pub fn dpapi_unprotect(data: &[u8]) -> io::Result<Vec<u8>> {
    if data.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "DPAPI: el blob cifrado está vacío",
        ));
    }
    let input = in_blob(data)?;
    let entropy = in_blob(DPAPI_ENTROPY)?;
    let mut out = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: ptr::null_mut(),
    };
    // SAFETY: como en `dpapi_protect`; además `ppszDataDescr` es nulo, así que DPAPI no reserva la
    // descripción y no hay nada más que liberar.
    let ok = unsafe {
        CryptUnprotectData(
            &input,
            ptr::null_mut(),
            &entropy,
            ptr::null(),
            ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    // Un secreto vacío cifrado a propósito vuelve vacío: es el dato real, no un valor por defecto.
    take_out_blob(out)
}

/// Ruta final de `path` tras resolver uniones y enlaces, en la forma estable que compara ADR-68.
///
/// `GetFinalPathNameByHandleW` devuelve la forma `\\?\`. Se normaliza así:
/// - `\\?\C:\…` → `C:\…` (solo si sigue una letra de unidad);
/// - `\\?\UNC\srv\share\…` → `\\srv\share\…`;
/// - cualquier otra forma (`\\?\Volume{…}\…`, `\\?\GLOBALROOT\…`) se deja igual: no tiene una
///   forma de unidad equivalente y quitarle el prefijo la haría ambigua;
/// - tampoco se quita si algún componente acaba en `.` o en espacio, o es un nombre reservado
///   (`CON`, `NUL`, `COM1`…): sin el prefijo, Win32 lo leería como otra ruta.
///
/// Fallo cerrado. Primero valida la ENTRADA (`check_input_path`, ADR-68 M2) y devuelve
/// `InvalidInput` si es un prefijo `\\?\`/`\\.\`/`\??\`, una ruta no absoluta (`C:foo`, `\foo`),
/// lleva un flujo alternativo (`:` que no sea el de la unidad), tiene un componente que acaba en `.`
/// o en espacio, o un nombre reservado. Después exige que lo abierto sea un archivo o carpeta de disco.
///
/// ATENCIÓN, esta función ABRE la ruta por su nombre (`CreateFileW`). Con una ruta UNC
/// (`\\servidor\recurso\…`) eso ya conecta por SMB y puede filtrar el hash NTLM del usuario; y una
/// UNC hacia `\pipe\` es la única tubería que puede llegar hasta aquí. Quien llama debe clasificar
/// la UNC como ruta protegida y conseguir la confirmación ANTES de llamar a `final_path` (ADR-68).
/// Al abrir por nombre queda además un TOCTOU menor entre la comprobación y el uso, que el llamante
/// asume.
pub fn final_path(path: &Path) -> io::Result<PathBuf> {
    let file = open_disk(path, FILE_READ_ATTRIBUTES)?;
    final_of(&file)
}

/// Valida la entrada y abre `path` una vez, con `access`, compartiéndolo todo. Exige que sea un archivo
/// o una carpeta de disco.
fn open_disk(path: &Path, access: u32) -> io::Result<OwnedHandle> {
    check_input_path(path)?;
    let wide = to_wide(path.as_os_str())?;
    // SAFETY: `wide` termina en NUL y vive durante la llamada; sin atributos de seguridad ni plantilla.
    // `FILE_FLAG_BACKUP_SEMANTICS` permite abrir carpetas.
    let raw = unsafe {
        CreateFileW(
            wide.as_ptr(),
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            ptr::null_mut(),
        )
    };
    let file = owned_handle(raw)?;
    // SAFETY: `file` es un handle abierto; `GetFileType` no tiene más precondiciones.
    let file_type = unsafe { GetFileType(file.as_raw_handle()) };
    if file_type != FILE_TYPE_DISK {
        if file_type == FILE_TYPE_UNKNOWN {
            // Leído justo después: `UNKNOWN` con un código distinto de 0 es un fallo real de la API.
            let err = io::Error::last_os_error();
            if err.raw_os_error() != Some(0) {
                return Err(err);
            }
        }
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "la ruta no es un archivo ni una carpeta de disco",
        ));
    }
    Ok(file)
}

/// La ruta final de un *handle* ya abierto, sin el prefijo `\\?\` cuando es seguro quitarlo.
fn final_of(file: &OwnedHandle) -> io::Result<PathBuf> {
    let flags = FILE_NAME_NORMALIZED | VOLUME_NAME_DOS;

    // Primera pasada: búfer nulo de tamaño 0, devuelve el tamaño necesario con el NUL.
    // SAFETY: `file` es un handle abierto; con tamaño 0 la API no escribe en el búfer nulo.
    let needed =
        unsafe { GetFinalPathNameByHandleW(file.as_raw_handle(), ptr::null_mut(), 0, flags) };
    if needed == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut buf = vec![0u16; needed as usize];
    let cap = to_u32(buf.len())?;
    // SAFETY: `buf` tiene exactamente `cap` elementos `u16` escribibles y vive durante la llamada.
    let len =
        unsafe { GetFinalPathNameByHandleW(file.as_raw_handle(), buf.as_mut_ptr(), cap, flags) };
    if len == 0 {
        return Err(io::Error::last_os_error());
    }
    if len >= cap {
        // La ruta creció entre las dos pasadas (la renombraron): fallo cerrado, sin reintentar.
        return Err(io::Error::other(
            "la ruta final cambió mientras se leía; vuelve a intentarlo",
        ));
    }
    buf.truncate(len as usize);
    Ok(stable_form(&buf))
}

/// Abre `path` UNA vez y devuelve el *handle* abierto para leer, la ruta final y el número de enlaces
/// (ADR-68 M2, W-07a): `check_input_path`, `CreateFileW` con `GENERIC_READ`, `FILE_FLAG_BACKUP_SEMANTICS` y
/// todo compartido, `GetFinalPathNameByHandleW` SOBRE ESE *handle* (con `stable_form`) y
/// `nNumberOfLinks` de `GetFileInformationByHandle`. Quien llama lee con el `File` devuelto y no vuelve a
/// abrir por la ruta (TOCTOU). Un archivo normal da 1; una carpeta, 1. Falla cerrado: `InvalidInput` con
/// `\\?\`, `\\.\`, `\??\`, rutas no absolutas, flujos, punto o espacio final, nombres reservados y
/// cualquier ruta UNC (`\\` o `//`): abrirla conecta por SMB y filtra el hash NTLM, así que no se abre
/// nunca desde aquí.
///
/// El *handle* es de SOLO LECTURA (`GENERIC_READ`). Escribir con el mismo *handle* necesitará una
/// variante con acceso de escritura, que llegará en W-07b.
pub fn open_final(path: &Path) -> io::Result<(File, PathBuf, u32)> {
    // `\/srv\x` y `/\srv\x` también son UNC: Win32 trata las dos barras igual.
    let text = path.to_string_lossy().replace('/', r"\");
    if text.starts_with(r"\\") {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "ruta rechazada: una UNC no se abre (conecta por SMB y filtra NTLM)",
        ));
    }
    let file = open_disk(path, GENERIC_READ)?;
    let resolved = final_of(&file)?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: `file` es un handle abierto y `info` es una estructura propia, escribible y viva durante la llamada.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((File::from(file), resolved, info.nNumberOfLinks))
}

/// Quita el prefijo `\\?\` según las reglas de `final_path`.
fn stable_form(wide: &[u16]) -> PathBuf {
    let unc: Vec<u16> = r"\\?\UNC\".encode_utf16().collect();
    let verbatim: Vec<u16> = r"\\?\".encode_utf16().collect();
    let out: Vec<u16> = if let Some(rest) = wide.strip_prefix(unc.as_slice()) {
        if is_ambiguous_without_prefix(rest) {
            wide.to_vec()
        } else {
            r"\\".encode_utf16().chain(rest.iter().copied()).collect()
        }
    } else if let Some(rest) = wide
        .strip_prefix(verbatim.as_slice())
        .filter(|rest| is_drive_root(rest) && !is_ambiguous_without_prefix(rest))
    {
        rest.to_vec()
    } else {
        wide.to_vec()
    };
    PathBuf::from(OsString::from_wide(&out))
}

/// Nombres de dispositivo de DOS: Win32 los trata como el dispositivo aunque lleven extensión.
fn is_reserved_name(component: &str) -> bool {
    // `NUL.txt` y `NUL:` también son el dispositivo.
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
    let numbered = stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"));
    // `¹ ² ³` también cuentan como dígito en COM/LPT (Windows 10).
    // `COM0` y `LPT0` también están reservados.
    numbered.is_some_and(|n| {
        n.chars().count() == 1 && matches!(n.chars().next(), Some('0'..='9' | '¹' | '²' | '³'))
    })
}

/// Algún componente que Win32 interpretaría distinto sin `\\?\`: acaba en `.` o en espacio, o es un
/// nombre reservado.
fn is_ambiguous_without_prefix(rest: &[u16]) -> bool {
    String::from_utf16_lossy(rest)
        .split('\\')
        .filter(|c| !c.is_empty())
        .any(|c| c.ends_with(['.', ' ']) || is_reserved_name(c))
}

/// Valida la ENTRADA antes de abrir (ADR-68 M2). `/` cuenta como `\`. Rechaza con `InvalidInput`:
/// los prefijos `\\?\`, `\\.\` y `\??\`; las rutas no absolutas; cualquier `:` que no sea el de la
/// unidad (flujos alternativos); los componentes que acaban en `.` o en espacio (salvo `.` y `..`) y
/// los nombres reservados. Las UNC pasan: son rutas protegidas y las confirma quien llama.
fn check_input_path(path: &Path) -> io::Result<()> {
    let text = path.to_string_lossy().replace('/', "\\");
    let reason = if [r"\\?\", r"\\.\", r"\??\"]
        .iter()
        .any(|prefix| text.starts_with(prefix))
    {
        Some("prefijo de dispositivo o de ruta extendida")
    } else if !path.is_absolute() {
        Some("la ruta no es absoluta")
    } else {
        // Se quita `X:` del principio; cualquier otro `:` es un flujo alternativo.
        let rest = match text.as_bytes() {
            [letter, b':', ..] if letter.is_ascii_alphabetic() => &text[2..],
            _ => text.as_str(),
        };
        if rest.contains(':') {
            Some("flujo alternativo o `:` fuera de la unidad")
        } else if rest
            .split('\\')
            .filter(|c| !c.is_empty())
            .any(|c| c != "." && c != ".." && (c.ends_with(['.', ' ']) || is_reserved_name(c)))
        {
            Some("componente con punto o espacio final, o nombre reservado de Windows")
        } else {
            None
        }
    };
    match reason {
        Some(why) => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("ruta rechazada: {why}"),
        )),
        None => Ok(()),
    }
}

/// `X:\…` con `X` una letra ASCII.
fn is_drive_root(s: &[u16]) -> bool {
    matches!(s, [letter, colon, slash, ..]
        if u8::try_from(*letter).is_ok_and(|l| l.is_ascii_alphabetic())
            && *colon == u16::from(b':')
            && *slash == u16::from(b'\\'))
}

/// Abre el token del propio proceso con los accesos pedidos.
fn open_own_token(access: u32) -> io::Result<OwnedHandle> {
    // SAFETY: `GetCurrentProcess` no tiene precondiciones; devuelve un pseudo-handle que no se cierra.
    let process = unsafe { GetCurrentProcess() };
    let mut raw: HANDLE = ptr::null_mut();
    // SAFETY: `process` es el pseudo-handle de este proceso y `raw` un puntero de salida válido.
    let ok = unsafe { OpenProcessToken(process, access, &mut raw) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    if raw.is_null() {
        return Err(io::Error::other("OpenProcessToken dio un handle nulo"));
    }
    owned_handle(raw)
}

/// Lee una clase de `GetTokenInformation` en dos pasadas. Solo sirve para clases de tamaño variable:
/// con las de tamaño fijo (p. ej. `TokenElevation`) Windows da ERROR_BAD_LENGTH en la primera.
/// El búfer es de `u64` para que quede alineado para cualquier estructura de token; quien lo usa lo reinterpreta según la clase pedida.
fn token_info(token: &OwnedHandle, class: TOKEN_INFORMATION_CLASS) -> io::Result<Vec<u64>> {
    // Primera pasada: sin búfer; debe fallar con ERROR_INSUFFICIENT_BUFFER y dar el tamaño.
    let mut needed = 0u32;
    // SAFETY: `token` es un handle abierto con TOKEN_QUERY; búfer nulo con tamaño 0 y `needed` válido.
    let ok = unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            class,
            ptr::null_mut(),
            0,
            &mut needed,
        )
    };
    // SAFETY: `GetLastError` no tiene precondiciones.
    let last = unsafe { GetLastError() };
    if ok != 0 || last != ERROR_INSUFFICIENT_BUFFER || needed == 0 {
        return Err(io::Error::other(format!(
            "GetTokenInformation(clase {class}) no dio el tamaño (código {last})"
        )));
    }
    let words = (needed as usize).div_ceil(std::mem::size_of::<u64>());
    let mut buf = vec![0u64; words];
    let buf_len = to_u32(words * std::mem::size_of::<u64>())?;
    // SAFETY: `buf` tiene `buf_len` bytes escribibles y alineados a 8, y vive durante la llamada.
    let ok = unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            class,
            buf.as_mut_ptr().cast(),
            buf_len,
            &mut needed,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(buf)
}

/// SID en texto (`S-1-…`). `sid` debe ser un SID válido que viva durante la llamada.
fn sid_to_string(sid: PSID) -> io::Result<String> {
    let mut text: *mut u16 = ptr::null_mut();
    // SAFETY: `sid` es un SID válido (lo exige el contrato de esta función); `text` es de salida.
    let ok = unsafe { ConvertSidToStringSidW(sid, &mut text) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let mem = LocalMem(text.cast());
    if text.is_null() {
        return Err(io::Error::other(
            "ConvertSidToStringSidW dio un puntero nulo",
        ));
    }
    // SAFETY: `text` no es nulo y es la cadena terminada en NUL que Win32 acaba de devolver; `mem` la
    // libera después, al final de la función.
    let wide = unsafe { read_wide_nul(text, MAX_SID_TEXT) }?;
    drop(mem);
    String::from_utf16(&wide).map_err(|_| io::Error::other("el SID en texto no es UTF-16 válido"))
}

/// SID del usuario del proceso, sacado de su token (`TokenUser`), nunca del entorno.
pub fn current_user_sid() -> io::Result<String> {
    let token = open_own_token(TOKEN_QUERY)?;
    // `TOKEN_USER` pide como mucho la alineación de un `u64`, que es la del búfer.
    const _: () = assert!(std::mem::align_of::<TOKEN_USER>() <= std::mem::align_of::<u64>());
    let buf = token_info(&token, TokenUser)?;
    let user = buf.as_ptr().cast::<TOKEN_USER>();
    // SAFETY: la llamada tuvo éxito, así que `buf` empieza con un `TOKEN_USER` inicializado y alineado;
    // `Sid` apunta dentro de `buf`, que sigue vivo hasta el final de la función.
    let sid = unsafe { (*user).User.Sid };
    sid_to_string(sid)
}

/// SID de inicio de sesión del token (`TokenLogonSid`): sin él, el token restringido no vería su propia
/// ventana de estación. Un token sin ninguno es un error (fallo cerrado).
fn logon_sid(token: &OwnedHandle) -> io::Result<String> {
    const _: () = assert!(std::mem::align_of::<TOKEN_GROUPS>() <= std::mem::align_of::<u64>());
    let buf = token_info(token, TokenLogonSid)?;
    let groups = buf.as_ptr().cast::<TOKEN_GROUPS>();
    // SAFETY: la llamada tuvo éxito, así que `buf` empieza con un `TOKEN_GROUPS` inicializado y alineado.
    let count = unsafe { (*groups).GroupCount };
    if count == 0 {
        return Err(io::Error::other(
            "el token no tiene SID de inicio de sesión",
        ));
    }
    // SAFETY: `GroupCount >= 1`, así que el primer elemento existe dentro de `buf`, que sigue vivo.
    let sid = unsafe { (*groups).Groups[0].Sid };
    sid_to_string(sid)
}

/// Lee una cadena UTF-16 terminada en NUL, de `max` caracteres como mucho (si no, `Err`).
///
/// # Safety
/// `p` no es nulo y apunta a una cadena UTF-16 válida terminada en NUL que vive durante la llamada.
unsafe fn read_wide_nul(p: *const u16, max: usize) -> io::Result<Vec<u16>> {
    let mut out = Vec::new();
    for i in 0..max {
        // SAFETY: por el contrato, `p` es una cadena terminada en NUL y se para en el primer NUL,
        // así que nunca se lee más allá de su final.
        let c = unsafe { *p.wrapping_add(i) };
        if c == 0 {
            return Ok(out);
        }
        out.push(c);
    }
    Err(io::Error::other(
        "cadena de Win32 sin terminar o demasiado larga",
    ))
}

/// SDDL del archivo privado (C1, ADR-67): deniega al marcador, permite al usuario y a SYSTEM.
/// `P` protege la DACL de la herencia. Se usan derechos concretos (`FA` = `FILE_ALL_ACCESS`, que
/// incluye `DELETE`, `WRITE_DAC` y `WRITE_OWNER`) y no `GA`, un derecho genérico cuya traducción no
/// está garantizada. `(A;;;;;OW)` (como en ADR-65) quita los derechos implícitos del dueño
/// (`READ_CONTROL` y `WRITE_DAC`), que la ACE `D` del marcador no quita. `user_sid` viene de
/// `current_user_sid`, nunca de fuera.
fn private_file_sddl(user_sid: &str) -> String {
    format!("D:P(D;;FA;;;{MARKER_SID})(A;;FA;;;{user_sid})(A;;FA;;;SY)(A;;;;;OW)")
}

/// `N` bytes del generador aleatorio del sistema (`BCryptGenRandom`), para nombres y *nonces*.
pub fn random_bytes<const N: usize>() -> io::Result<[u8; N]> {
    let mut bytes = [0u8; N];
    let len = to_u32(N)?;
    // SAFETY: `bytes` tiene `len` bytes escribibles; con `BCRYPT_USE_SYSTEM_PREFERRED_RNG` el
    // algoritmo debe ser nulo.
    let status = unsafe {
        BCryptGenRandom(
            ptr::null_mut(),
            bytes.as_mut_ptr(),
            len,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    if status != 0 {
        return Err(io::Error::other(format!(
            "BCryptGenRandom falló (NTSTATUS {status:#010x})"
        )));
    }
    Ok(bytes)
}

/// Crea `<dir>\<aleatorio>.tmp` con `CREATE_NEW` y la DACL puesta al crear.
///
/// `dir` pasa la misma validación de entrada que `final_path` (`check_input_path`: absoluta, sin
/// `\\?\`, flujos ni nombres reservados; si no, `InvalidInput`), y quien llama debe pasarla ya resuelta con
/// `final_path` y protegida para el marcador: `FILE_DELETE_CHILD` en la carpeta permite borrar o
/// renombrar el `.tmp` aunque el archivo lo deniegue (ADR-67: `(D;OICI;…;;;marcador)` en las
/// carpetas de Dayana). Hay que soltar el `File` antes de renombrar (lo hará `write_atomic`, W-04).
pub fn create_private_file(dir: &Path) -> io::Result<(File, PathBuf)> {
    // Se valida antes de gastar aleatoriedad o abrir el token.
    check_input_path(dir)?;
    to_wide(dir.as_os_str())?;
    let bytes = random_bytes::<16>()?;
    let mut name: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    name.push_str(".tmp");
    create_private_file_named(dir, &name)
}

/// Igual que `create_private_file` pero con el nombre dado: `dayana-common` crea así `dayana.db`.
/// Con `CREATE_NEW` (si el nombre ya existe, `AlreadyExists`) y la DACL puesta al crear.
///
/// Valida la entrada con `InvalidInput`: `name` ha de ser un único componente normal (sin
/// separadores, `.` ni `..`) y `dir/name` pasa por `check_input_path` (absoluta, sin flujos ni
/// prefijos `\\?\`, ni nombres reservados). No resuelve enlaces de `dir`: eso es de `final_path`.
pub fn create_private_file_named(dir: &Path, name: &str) -> io::Result<(File, PathBuf)> {
    if name.is_empty()
        || name.contains(['\\', '/'])
        || Path::new(name).file_name() != Some(OsStr::new(name))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "el nombre debe ser un único componente de archivo",
        ));
    }
    let path = dir.join(name);
    check_input_path(&path)?;
    let wide_path = to_wide(path.as_os_str())?;
    let sd = sddl_to_descriptor(&private_file_sddl(&current_user_sid()?))?;
    let attrs = SECURITY_ATTRIBUTES {
        nLength: to_u32(std::mem::size_of::<SECURITY_ATTRIBUTES>())?,
        lpSecurityDescriptor: sd.0,
        bInheritHandle: 0,
    };
    // SAFETY: `wide_path` termina en NUL; `attrs` y el descriptor al que apunta viven durante la
    // llamada. La DACL se aplica al crear (C1, R-150); `CREATE_NEW` falla si ya existe.
    let raw = unsafe {
        CreateFileW(
            wide_path.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            0,
            &attrs,
            CREATE_NEW,
            FILE_ATTRIBUTE_NORMAL,
            ptr::null_mut(),
        )
    };
    let handle = owned_handle(raw)?;
    Ok((File::from(handle), path))
}

/// Convierte un SDDL en un descriptor de seguridad que libera `LocalMem`. Un descriptor nulo es un
/// error: sin él, lo que se cree heredaría la DACL de la carpeta (fallo abierto).
fn sddl_to_descriptor(sddl: &str) -> io::Result<LocalMem> {
    let sddl = to_wide(OsStr::new(sddl))?;
    let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
    // SAFETY: `sddl` termina en NUL y vive durante la llamada; `sd` es un puntero de salida válido y
    // el tamaño de salida es opcional (nulo).
    let ok = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut sd,
            ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let sd = LocalMem(sd);
    if sd.0.is_null() {
        return Err(io::Error::other(
            "la conversión del SDDL no devolvió un descriptor de seguridad",
        ));
    }
    Ok(sd)
}

/// Una carpeta conocida de Windows (W-04c, C1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KnownFolder {
    RoamingAppData,
    LocalAppData,
    Documents,
    /// La carpeta personal del usuario (`Paths.home`).
    Profile,
}

/// La memoria que reservó el shell: se libera con `CoTaskMemFree`, también si la llamada falló.
struct CoTaskMem(*mut u16);

impl Drop for CoTaskMem {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: el puntero lo reservó `SHGetKnownFolderPath` con el asignador de COM, es el
            // único dueño y no se usa después.
            unsafe { CoTaskMemFree(self.0.cast()) };
        }
    }
}

/// La ruta de una carpeta conocida, preguntada al shell (`SHGetKnownFolderPath`) y nunca al entorno
/// (A8: `%APPDATA%` lo puede cambiar quien lance el proceso). Pasa por `check_input_path`.
pub fn known_folder(folder: KnownFolder) -> io::Result<PathBuf> {
    let id = match folder {
        KnownFolder::RoamingAppData => FOLDERID_RoamingAppData,
        KnownFolder::LocalAppData => FOLDERID_LocalAppData,
        KnownFolder::Documents => FOLDERID_Documents,
        KnownFolder::Profile => FOLDERID_Profile,
    };
    let mut raw: *mut u16 = ptr::null_mut();
    // SAFETY: `id` es un GUID válido que vive durante la llamada; el token nulo es el del usuario del
    // proceso; `raw` es un puntero de salida válido.
    let hr = unsafe {
        SHGetKnownFolderPath(
            &id,
            KF_FLAG_DEFAULT.cast_unsigned(),
            ptr::null_mut(),
            &mut raw,
        )
    };
    // Antes de mirar `hr`: el shell pide liberar el puntero aunque la llamada falle.
    let mem = CoTaskMem(raw);
    if hr < 0 {
        return Err(io::Error::other(format!(
            "SHGetKnownFolderPath({folder:?}) falló (HRESULT {hr:#010x})"
        )));
    }
    if raw.is_null() {
        return Err(io::Error::other("SHGetKnownFolderPath dio un puntero nulo"));
    }
    // SAFETY: `raw` no es nulo y es la cadena terminada en NUL que el shell acaba de devolver; `mem`
    // la libera después, al final de la función.
    let wide = unsafe { read_wide_nul(raw, MAX_WIDE_PATH) }?;
    drop(mem);
    let path = PathBuf::from(OsString::from_wide(&wide));
    check_input_path(&path)?;
    Ok(path)
}

/// Lo primero que hace el demonio (M3, R-141): las DLL se buscan solo en `System32` y en la carpeta
/// del exe, y no en el directorio actual. Cada fallo es un error: el demonio no arranca.
// Las DLL de importación estática ya están cargadas antes de `main`: las cubren D-95 sobre `exe_dir`
// y el instalador; esto cierra las cargas dinámicas posteriores.
pub fn harden_dll_search() -> io::Result<()> {
    // SAFETY: sin punteros; solo marcas de búsqueda de `LoadLibrary`.
    let ok = unsafe {
        SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32 | LOAD_LIBRARY_SEARCH_APPLICATION_DIR)
    };
    if ok == 0 {
        return Err(last_error("SetDefaultDllDirectories"));
    }
    let empty = [0u16];
    // SAFETY: `empty` es una cadena vacía terminada en NUL que vive durante la llamada.
    let ok = unsafe { SetDllDirectoryW(empty.as_ptr()) };
    if ok == 0 {
        return Err(last_error("SetDllDirectoryW"));
    }
    Ok(())
}

/// `true` si el token del proceso está elevado (C8): Dayana no corre como administrador.
pub fn is_elevated() -> io::Result<bool> {
    let token = open_own_token(TOKEN_QUERY)?;
    let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
    let mut returned = 0u32;
    // Una sola llamada: `TokenElevation` es de tamaño fijo y la pasada de tamaño de `token_info` da
    // ERROR_BAD_LENGTH en Windows real.
    // SAFETY: `token` es un handle abierto con TOKEN_QUERY; `elevation` es un `TOKEN_ELEVATION` en la
    // pila con su tamaño exacto y `returned` es válido; ambos viven durante la llamada.
    let ok = unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenElevation,
            ptr::from_mut(&mut elevation).cast::<c_void>(),
            to_u32(std::mem::size_of::<TOKEN_ELEVATION>())?,
            &mut returned,
        )
    };
    if ok == 0 {
        return Err(last_error("GetTokenInformation"));
    }
    if returned as usize != std::mem::size_of::<TOKEN_ELEVATION>() {
        return Err(io::Error::other(
            "GetTokenInformation(TokenElevation) devolvió un tamaño inesperado",
        ));
    }
    Ok(elevation.TokenIsElevated != 0)
}

/// SDDL de una carpeta privada (ADR-67): como `private_file_sddl`, pero heredable (`OICI`), para que
/// lo que se cree dentro también deniegue al marcador. Sin `(A;;;;;OW)`: la carpeta ya es del usuario.
fn private_dir_sddl(user_sid: &str) -> String {
    format!("D:P(D;OICI;FA;;;{MARKER_SID})(A;OICI;FA;;;{user_sid})(A;OICI;FA;;;SY)")
}

/// Crea la carpeta (el padre debe existir) con la DACL privada al crear. Si ya existe NO se toca su
/// DACL: debe ser una carpeta real, no un enlace ni una unión, y pasar `check_not_writable_by_others`
/// (C1, D-95); si no, `Err`. `path` pasa por `check_input_path`.
pub fn create_private_dir(path: &Path) -> io::Result<()> {
    check_input_path(path)?;
    let wide = to_wide(path.as_os_str())?;
    let sd = sddl_to_descriptor(&private_dir_sddl(&current_user_sid()?))?;
    let attrs = SECURITY_ATTRIBUTES {
        nLength: to_u32(std::mem::size_of::<SECURITY_ATTRIBUTES>())?,
        lpSecurityDescriptor: sd.0,
        bInheritHandle: 0,
    };
    // SAFETY: `wide` termina en NUL; `attrs` y el descriptor al que apunta viven durante la llamada.
    // La DACL se aplica al crear.
    let ok = unsafe { CreateDirectoryW(wide.as_ptr(), &attrs) };
    if ok != 0 {
        return Ok(());
    }
    let err = last_error("CreateDirectoryW");
    if err.kind() != io::ErrorKind::AlreadyExists {
        return Err(err);
    }
    // Ya existía (o es un archivo): se comprueba, no se «arregla».
    // shortcut: hay una ventana entre `symlink_metadata` y la lectura de la DACL; está mitigada
    // porque `check_not_writable_by_others` comprueba la DACL de lo que se abre. Lo ideal es un único
    // *handle* con `FILE_FLAG_OPEN_REPARSE_POINT`; mejorarlo con el endurecimiento de W-07b.
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.is_dir() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "ya existe y no es una carpeta real (es un archivo, un enlace o una unión)",
        ));
    }
    check_not_writable_by_others(path)
}

/// Una entrada de la DACL, ya leída (D-95).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AceInfo {
    pub sid: String,
    /// `false` en las ACE de denegar.
    pub allow: bool,
    /// Solo la heredan los hijos: no se aplica al propio objeto.
    pub inherit_only: bool,
    pub mask: u32,
}

/// Los SID de confianza además del usuario actual: SYSTEM, Administradores y TrustedInstaller.
const TRUSTED_SIDS: [&str; 3] = [
    "S-1-5-18",
    "S-1-5-32-544",
    "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464",
];

/// Cualquier derecho que permite escribir o cambiar permisos (D-95): `ADD_FILE`, `ADD_SUBDIRECTORY`,
/// `WRITE_EA`, `DELETE_CHILD`, `WRITE_ATTRIBUTES`, `DELETE`, `WRITE_DAC`, `WRITE_OWNER`,
/// `GENERIC_WRITE`, `GENERIC_ALL` y `MAXIMUM_ALLOWED`.
const WRITE_RIGHTS: u32 = 0x2
    | 0x4
    | 0x10
    | 0x40
    | 0x100
    | 0x1_0000
    | 0x4_0000
    | 0x8_0000
    | 0x4000_0000
    | 0x1000_0000
    | 0x0200_0000;

/// CREATOR OWNER: una ACE heredable suya solo da algo a quien ya puede crear hijos, y eso lo deciden
/// las demás ACE. Está en casi todas las carpetas de Windows (Program Files, el perfil).
const CREATOR_OWNER_SID: &str = "S-1-3-0";

/// D-95, la decisión pura: `Err(motivo)` si alguien que no es de confianza puede escribir o cambiar
/// los permisos, o `Ok(())` si es seguro. En `aces`, `None` es una DACL nula (insegura: todos con
/// acceso total) y `Some(&[])` una DACL vacía (segura: nadie tiene acceso). El dueño fuera de la
/// lista de confianza ya es inseguro (tiene `WRITE_DAC` implícito). Las ACE de denegar no cuentan.
/// Las ACE solo heredables sí (G2): las heredan los archivos que se creen después (`-wal`, `-shm`,
/// temporales), salvo las de CREATOR OWNER.
pub fn grants_write_to_others(
    owner: &str,
    aces: Option<&[AceInfo]>,
    user_sid: &str,
) -> Result<(), String> {
    let trusted = |sid: &str| sid == user_sid || TRUSTED_SIDS.contains(&sid);
    if !trusted(owner) {
        return Err(format!("el dueño es {owner}, que no es de confianza"));
    }
    let Some(aces) = aces else {
        return Err("la carpeta no tiene DACL: todos tienen acceso total".to_owned());
    };
    let unsafe_ace = aces.iter().find(|a| {
        a.allow
            && a.mask & WRITE_RIGHTS != 0
            && !trusted(&a.sid)
            && !(a.inherit_only && a.sid == CREATOR_OWNER_SID)
    });
    match unsafe_ace {
        Some(a) => Err(format!("{} puede escribir (derechos {:#x})", a.sid, a.mask)),
        None => Ok(()),
    }
}

/// ACE de permitir y de denegar (`ACCESS_ALLOWED_ACE_TYPE` y `ACCESS_DENIED_ACE_TYPE`): llevan la
/// máscara en el byte 4 y el SID en el 8.
const ACE_ALLOWED: u8 = 0;
const ACE_DENIED: u8 = 1;

/// La ACE número `index` de `acl`.
///
/// Fallo cerrado: un tipo de ACE que no es de permitir ni de denegar (de objeto, con condición…) se
/// lee como una ACE de permitir con ese SID inventado y la máscara del byte 4, para que cuente.
fn read_ace(acl: *const ACL, index: u32) -> io::Result<AceInfo> {
    let mut raw: *mut c_void = ptr::null_mut();
    // SAFETY: `acl` es la ACL que acaba de dar `GetSecurityInfo` y `index` es menor que su `AceCount`;
    // `raw` es un puntero de salida válido.
    let ok = unsafe { GetAce(acl, index, &mut raw) };
    if ok == 0 || raw.is_null() {
        return Err(last_error("GetAce"));
    }
    // SAFETY: `GetAce` devolvió un puntero a una ACE dentro de la ACL, que empieza por su cabecera.
    let header = unsafe { ptr::read_unaligned(raw.cast::<ACE_HEADER>()) };
    // La cabecera (4 bytes) y la máscara (4 bytes) caben en toda ACE con máscara.
    if header.AceSize < 8 {
        return Err(io::Error::other(format!(
            "ACE de tipo {} con un tamaño imposible ({})",
            header.AceType, header.AceSize
        )));
    }
    // SAFETY: `AceSize >= 8`, así que los 4 bytes de la máscara (del 4 al 7) están dentro de la ACE.
    let mask = unsafe { ptr::read_unaligned(raw.cast::<u8>().wrapping_add(4).cast::<u32>()) };
    let inherit_only = u32::from(header.AceFlags) & INHERIT_ONLY_ACE != 0;
    let (sid, allow) = match header.AceType {
        ACE_ALLOWED | ACE_DENIED => {
            // El SID más corto son 8 bytes: con menos no cabe ni uno.
            if header.AceSize < 16 {
                return Err(io::Error::other("ACE sin sitio para su SID"));
            }
            let sid: PSID = raw.cast::<u8>().wrapping_add(8).cast();
            // SAFETY: `AceSize >= 16`, así que el SID empieza dentro de la ACE; `IsValidSid` solo lee
            // su cabecera.
            if unsafe { IsValidSid(sid) } == 0 {
                return Err(io::Error::other("ACE con un SID no válido"));
            }
            // SAFETY: el SID ya es válido (su cabecera cabe y es coherente).
            let sid_len = unsafe { GetLengthSid(sid) };
            if 8u32.saturating_add(sid_len) > u32::from(header.AceSize) {
                return Err(io::Error::other("el SID de la ACE no cabe en su tamaño"));
            }
            (sid_to_string(sid)?, header.AceType == ACE_ALLOWED)
        }
        other => (format!("ACE de tipo {other}"), true),
    };
    Ok(AceInfo {
        sid,
        allow,
        inherit_only,
        mask,
    })
}

/// D-95: `path` solo lo pueden escribir o cambiar el usuario, SYSTEM, Administradores y
/// TrustedInstaller. Lee el dueño y la DACL (siguiendo enlaces: comprueba lo que se va a usar) y
/// decide con `grants_write_to_others`. Si es inseguro o no se puede comprobar, `Err` (fallo
/// cerrado); el inseguro es `PermissionDenied` con el motivo.
pub fn check_not_writable_by_others(path: &Path) -> io::Result<()> {
    check_input_path(path)?;
    let file = open_read_control(path)?;
    check_handle_not_writable_by_others(file.as_raw_handle())
}

/// Dueño y DACL de un objeto de archivos ya abierto (con `READ_CONTROL`), por `GetSecurityInfo`.
/// `None` en las ACE = DACL nula.
fn owner_and_aces(handle: HANDLE) -> io::Result<(String, Option<Vec<AceInfo>>)> {
    let mut owner: PSID = ptr::null_mut();
    let mut dacl: *mut ACL = ptr::null_mut();
    let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
    // SAFETY: `handle` es un handle abierto con `READ_CONTROL` que quien llama mantiene vivo; los
    // punteros de salida son válidos y los no pedidos (grupo, SACL) son nulos.
    let rc = unsafe {
        GetSecurityInfo(
            handle,
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            ptr::null_mut(),
            &mut dacl,
            ptr::null_mut(),
            &mut sd,
        )
    };
    // `owner` y `dacl` apuntan dentro de `sd`: vive hasta el final de la función.
    let _guard = LocalMem(sd);
    if rc != 0 {
        return Err(with_api(
            "GetSecurityInfo",
            io::Error::from_raw_os_error(rc.cast_signed()),
        ));
    }
    if owner.is_null() || sd.is_null() {
        return Err(io::Error::other(
            "GetSecurityInfo no devolvió el dueño o el descriptor de seguridad",
        ));
    }
    let owner = sid_to_string(owner)?;
    let aces = if dacl.is_null() {
        None
    } else {
        // SAFETY: `dacl` no es nulo y es la ACL de `sd`, que sigue vivo.
        let count = unsafe { (*dacl).AceCount };
        Some(
            (0..u32::from(count))
                .map(|i| read_ace(dacl, i))
                .collect::<io::Result<Vec<_>>>()?,
        )
    };
    Ok((owner, aces))
}

/// D-95 sobre un handle abierto: dueño y DACL con `grants_write_to_others`.
fn check_handle_not_writable_by_others(handle: HANDLE) -> io::Result<()> {
    let user = current_user_sid()?;
    let (owner, aces) = owner_and_aces(handle)?;
    grants_write_to_others(&owner, aces.as_deref(), &user)
        .map_err(|why| io::Error::new(io::ErrorKind::PermissionDenied, why))
}

/// El SID dueño de `file`, un archivo YA ABIERTO: se lee de su handle con `GetSecurityInfo`, sin
/// volver a resolver la ruta (sin TOCTOU). Es el SID completo, para comparar y nunca para mostrar.
/// El handle necesita `READ_CONTROL` (lo incluye `GENERIC_READ`, el acceso de `File::open`).
pub fn file_owner_sid(file: &File) -> io::Result<String> {
    owner_and_aces(file.as_raw_handle()).map(|(owner, _)| owner)
}

/// D-95 sobre un archivo YA ABIERTO (`check_not_writable_by_others` por handle): mismo criterio y
/// mismos errores, sin volver a resolver la ruta.
pub fn check_file_not_writable_by_others(file: &File) -> io::Result<()> {
    check_handle_not_writable_by_others(file.as_raw_handle())
}

/// Firma de `VS_FIXEDFILEINFO` (`dwSignature`).
pub const FIXED_FILE_INFO_SIGNATURE: u32 = 0xFEEF_04BD;

/// Tope del recurso de versión que se lee (un recurso normal mide unos KB): protege de un archivo
/// que declare un tamaño absurdo.
const MAX_VERSION_INFO_BYTES: u32 = 1 << 20;

/// La versión de `VS_FIXEDFILEINFO`, decisión pura: `[mayor, menor, compilación, privada]` si la firma
/// es la buena (`HIWORD(ms)`, `LOWORD(ms)`, `HIWORD(ls)`, `LOWORD(ls)`), o `None`.
pub fn fixed_file_version(signature: u32, ms: u32, ls: u32) -> Option<[u16; 4]> {
    if signature != FIXED_FILE_INFO_SIGNATURE {
        return None;
    }
    // `& 0xFFFF` deja 16 bits: el `as u16` no puede truncar.
    let word = |v: u32, shift: u32| ((v >> shift) & 0xFFFF) as u16;
    Some([word(ms, 16), word(ms, 0), word(ls, 16), word(ls, 0)])
}

/// La versión del recurso de versión de un ejecutable o DLL (`VS_FIXEDFILEINFO`), sin cargarlo. `Err` si
/// no se puede leer o no tiene recurso de versión (nunca un valor inventado).
pub fn file_version(path: &Path) -> io::Result<[u16; 4]> {
    check_input_path(path)?;
    let wide = to_wide(path.as_os_str())?;
    let mut ignored: u32 = 0;
    // SAFETY: `wide` termina en NUL y vive durante la llamada; `ignored` es un `u32` escribible.
    let size = unsafe { GetFileVersionInfoSizeW(wide.as_ptr(), &mut ignored) };
    // 0 es el error; el motivo hay que leerlo justo después de la llamada.
    if size == 0 {
        return Err(last_error("GetFileVersionInfoSizeW"));
    }
    if size > MAX_VERSION_INFO_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "el recurso de versión pesa {size} bytes (el tope es {MAX_VERSION_INFO_BYTES})"
            ),
        ));
    }
    let mut block = vec![0u8; size as usize];
    // SAFETY: `wide` termina en NUL; `block` tiene `size` bytes escribibles y vive durante la llamada.
    let ok = unsafe { GetFileVersionInfoW(wide.as_ptr(), 0, size, block.as_mut_ptr().cast()) };
    if ok == 0 {
        return Err(last_error("GetFileVersionInfoW"));
    }
    let root = to_wide(OsStr::new("\\"))?;
    let mut info: *mut c_void = ptr::null_mut();
    let mut len: u32 = 0;
    // SAFETY: `block` es el bloque que rellenó `GetFileVersionInfoW`; `root` termina en NUL; los
    // punteros de salida son válidos. `info` apunta dentro de `block`, que sigue vivo.
    let ok = unsafe { VerQueryValueW(block.as_ptr().cast(), root.as_ptr(), &mut info, &mut len) };
    if ok == 0 {
        return Err(last_error("VerQueryValueW"));
    }
    // Wine no es Windows: se comprueba la longitud y no solo el puntero.
    if info.is_null() || (len as usize) < size_of::<VS_FIXEDFILEINFO>() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "VerQueryValueW: el recurso de versión fija no existe o es más corto de lo debido",
        ));
    }
    // SAFETY: `info` no es nulo y apunta a `len >= size_of::<VS_FIXEDFILEINFO>()` bytes dentro de
    // `block`; puede no estar alineado, de ahí `read_unaligned`.
    let fixed = unsafe { ptr::read_unaligned(info.cast::<VS_FIXEDFILEINFO>()) };
    fixed_file_version(
        fixed.dwSignature,
        fixed.dwFileVersionMS,
        fixed.dwFileVersionLS,
    )
    .ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "el recurso de versión tiene una firma que no es la de VS_FIXEDFILEINFO",
        )
    })
}

/// Abre un archivo o carpeta con solo `READ_CONTROL` (sin compartir nada en contra). Sigue enlaces.
fn open_read_control(path: &Path) -> io::Result<OwnedHandle> {
    let wide = to_wide(path.as_os_str())?;
    // SAFETY: `wide` termina en NUL y vive durante la llamada; sin atributos de seguridad ni plantilla.
    // `FILE_FLAG_BACKUP_SEMANTICS` permite abrir carpetas; el acceso es solo `READ_CONTROL`.
    let raw = unsafe {
        CreateFileW(
            wide.as_ptr(),
            READ_CONTROL,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            ptr::null_mut(),
        )
    };
    owned_handle(raw)
}

/// Mueve `from` a `to`, reemplazando `to` si existe, y no vuelve hasta que el disco lo confirma
/// (`MOVEFILE_WRITE_THROUGH`: en Windows no se sincroniza la carpeta, W-04a). Si falla, `to` queda
/// intacto. Ninguno de los dos puede estar abierto sin compartir: quien llama suelta antes su `File`.
/// `WRITE_THROUGH` espera al disco, pero no está probado contra cortes de luz (G3-E1).
///
/// Valida las dos rutas con `check_input_path` (`InvalidInput`).
pub fn replace_file(from: &Path, to: &Path) -> io::Result<()> {
    check_input_path(from)?;
    check_input_path(to)?;
    let from = to_wide(from.as_os_str())?;
    let to = to_wide(to.as_os_str())?;
    // SAFETY: `from` y `to` terminan en NUL y viven durante la llamada.
    let ok = unsafe {
        MoveFileExW(
            from.as_ptr(),
            to.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if ok == 0 {
        return Err(last_error("MoveFileExW"));
    }
    Ok(())
}

/// Tope del SDDL de una DACL en UTF-16: una DACL normal cabe de sobra; si no cabe, `Err`.
const MAX_SDDL_TEXT: usize = 32_768;

/// DACL de un archivo o carpeta en SDDL (`D:P(D;;FA;;;…)…`), leída con `READ_CONTROL`. Sirve para
/// comprobar en el PC que la DACL de `create_private_file` quedó como se pidió (W-03, W-07s).
///
/// Valida la ruta como `final_path` (`InvalidInput` si no es absoluta, lleva prefijo `\\?\`, flujos
/// o nombres reservados) y falla si no se puede abrir o leer; nunca devuelve un texto vacío.
/// Si el archivo se creó con `create_private_file`, hay que soltar antes su `File` (se abrió sin
/// compartir).
///
/// Sigue enlaces simbólicos y uniones (abre sin `FILE_FLAG_OPEN_REPARSE_POINT`): solo sirve para
/// leer o comprobar una DACL, nunca como control de acceso.
pub fn file_dacl_sddl(path: &Path) -> io::Result<String> {
    check_input_path(path)?;
    let file = open_read_control(path)?;
    dacl_sddl(file.as_raw_handle(), SE_FILE_OBJECT)
}

/// DACL del objeto abierto con `READ_CONTROL` (archivo, tubería…) en SDDL; nunca un texto vacío.
fn dacl_sddl(handle: HANDLE, kind: SE_OBJECT_TYPE) -> io::Result<String> {
    let mut dacl: *mut ACL = ptr::null_mut();
    let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
    // SAFETY: `handle` es un handle abierto con `READ_CONTROL` que quien llama mantiene vivo; los
    // punteros de salida son válidos y los no pedidos (dueño, grupo, SACL) son nulos.
    let rc = unsafe {
        GetSecurityInfo(
            handle,
            kind,
            DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            &mut dacl,
            ptr::null_mut(),
            &mut sd,
        )
    };
    // `sd` es nulo si falló, y `LocalMem` lo acepta.
    let sd = LocalMem(sd);
    if rc != 0 {
        // `GetSecurityInfo` devuelve el código de error; no usa `GetLastError`.
        return Err(with_api(
            "GetSecurityInfo",
            io::Error::from_raw_os_error(rc.cast_signed()),
        ));
    }
    if sd.0.is_null() {
        return Err(io::Error::other(
            "GetSecurityInfo no devolvió un descriptor de seguridad",
        ));
    }
    let mut text: *mut u16 = ptr::null_mut();
    // SAFETY: `sd` es el descriptor que acaba de dar `GetSecurityInfo`; `text` es de salida y el
    // tamaño de salida es opcional (nulo).
    let ok = unsafe {
        ConvertSecurityDescriptorToStringSecurityDescriptorW(
            sd.0,
            SDDL_REVISION_1,
            DACL_SECURITY_INFORMATION,
            &mut text,
            ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(with_api(
            "ConvertSecurityDescriptorToStringSecurityDescriptorW",
            io::Error::last_os_error(),
        ));
    }
    let text_mem = LocalMem(text.cast());
    if text.is_null() {
        return Err(io::Error::other(
            "la conversión de la DACL a SDDL dio un puntero nulo",
        ));
    }
    // SAFETY: `text` no es nulo y es una cadena terminada en NUL recién devuelta por Win32; `text_mem`
    // la libera después, al final de la función.
    let wide = unsafe { read_wide_nul(text, MAX_SDDL_TEXT) }?;
    drop(text_mem);
    drop(sd);
    String::from_utf16(&wide).map_err(|_| io::Error::other("el SDDL no es UTF-16 válido"))
}

/// PID del cliente de la tubería (error si no hay cliente).
fn pipe_client_pid(server: &NamedPipeServer) -> io::Result<u32> {
    let mut pid = 0u32;
    // SAFETY: el handle de la tubería es válido mientras `server` esté prestado; `pid` es de salida.
    let ok = unsafe { GetNamedPipeClientProcessId(server.as_raw_handle(), &mut pid) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    if pid == 0 {
        return Err(io::Error::other("la tubería no tiene un proceso cliente"));
    }
    Ok(pid)
}

/// PID del servidor de una tubería abierta como cliente (`GetNamedPipeServerProcessId`, W-06b C). Error
/// si la llamada falla, si el *handle* no es una tubería o si da 0: con 0 no hay servidor que comparar.
/// La comprobación va ANTES de mandar el *nonce* (ADR-65); cubre el hueco del arranque de la DACL.
pub fn pipe_server_pid(pipe: &impl AsRawHandle) -> io::Result<u32> {
    let mut pid = 0u32;
    // SAFETY: el handle es válido mientras `pipe` esté prestado; `pid` es de salida y la llamada no
    // pide ningún tamaño.
    let ok = unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut pid) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    if pid == 0 {
        return Err(io::Error::other("la tubería no tiene un proceso servidor"));
    }
    Ok(pid)
}

/// Los derechos que la DACL de la tubería concede al usuario (`pipe_server_sddl`): leer, escribir, leer
/// atributos, `READ_CONTROL` y `SYNCHRONIZE`. `ClientOptions` de tokio pide `GENERIC_READ | GENERIC_WRITE`,
/// que incluye más (`FILE_READ_EA`, `FILE_APPEND_DATA`…) y con esa DACL da acceso denegado.
const PIPE_CLIENT_ACCESS: u32 = 0x0012_0083;

/// Abre `name` como cliente de la tubería del demonio (W-06b C, ADR-65): con exactamente los derechos de la
/// DACL, solapada (la usa tokio) y con `SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION`, para que un
/// servidor falso no pueda suplantar al usuario con más que su identificación. Hay que llamarla dentro de
/// un *runtime* de tokio. `ERROR_PIPE_BUSY` (231) llega tal cual en `raw_os_error`.
pub fn open_pipe_client(name: &str) -> io::Result<NamedPipeClient> {
    use std::os::windows::fs::OpenOptionsExt;
    let file = std::fs::OpenOptions::new()
        .access_mode(PIPE_CLIENT_ACCESS)
        .security_qos_flags(SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION)
        .custom_flags(FILE_FLAG_OVERLAPPED)
        .open(name)?;
    // SAFETY: el handle es de una tubería recién abierta con `FILE_FLAG_OVERLAPPED`, sin más dueño que
    // este: tokio lo toma y lo cierra al soltarse.
    unsafe { NamedPipeClient::from_raw_handle(file.into_raw_handle()) }
}

/// Toma posesión del *handle* heredado `handle` (el número que el demonio pasa en `--nonce-handle`,
/// W-06b C, M11) si es una tubería (`GetFileType == FILE_TYPE_PIPE`): se cierra al soltar el `File`.
/// Si no lo es, lo cierra y da `Err`; un número que no es ningún *handle* da `Err` sin cerrar nada.
/// Quien llama lee el *nonce* del `File` (con su plazo).
pub fn inherited_pipe(handle: usize) -> io::Result<File> {
    let raw = handle as HANDLE;
    if raw.is_null() || raw == INVALID_HANDLE_VALUE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "el handle heredado no es válido",
        ));
    }
    // SAFETY: `GetFileType` no tiene más precondiciones; con un número que no es un handle devuelve
    // `FILE_TYPE_UNKNOWN` y un error, sin tocar memoria.
    let file_type = unsafe { GetFileType(raw) };
    if file_type == FILE_TYPE_UNKNOWN {
        // Leído justo después: con un código distinto de 0 no es un handle nuestro y no se cierra.
        let err = io::Error::last_os_error();
        if err.raw_os_error() != Some(0) {
            return Err(err);
        }
    }
    // SAFETY: el demonio heredó este handle en la lista estricta y lo da por entregado: aquí empieza a
    // ser nuestro y nadie más lo cierra. Un handle de otra clase también se cierra al soltar el `File`.
    let file = unsafe { File::from_raw_handle(raw) };
    if file_type != FILE_TYPE_PIPE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "el handle heredado no es una tubería",
        ));
    }
    Ok(file)
}

/// Proceso que está al otro lado de la tubería: su *handle* y la ruta de su exe.
///
/// La ruta es la de `QueryFullProcessImageNameW`: forma Win32 (`C:\…`), sin normalizar. Quien la
/// compare debe pasar los dos lados por `final_path` y usar `CompareStringOrdinal(…, TRUE)` (ADR-68),
/// no `to_lowercase`. `final_path` abre la ruta por su nombre: queda un TOCTOU menor que el llamante
/// asume. El exe no se reabre por su ruta.
///
/// Carrera del PID: `GetNamedPipeClientProcessId` devuelve el PID guardado al conectar, así que
/// releerlo no aporta nada. Tras `OpenProcess` solo se comprueba que el proceso siga vivo, y eso solo
/// detecta «el cliente murió y su PID aún no se ha reutilizado»: si otro proceso vivo ya tiene ese
/// PID, se devuelve el exe de ese otro proceso. La defensa real es el *nonce* y el *digest* de
/// ADR-65; quien llama usa el *handle* devuelto y nunca el PID.
pub fn pipe_client_exe(server: &NamedPipeServer) -> io::Result<(OwnedHandle, PathBuf)> {
    let pid = pipe_client_pid(server)?;
    // SAFETY: sin precondiciones de memoria; el handle devuelto se comprueba en `owned_handle`.
    let raw = unsafe {
        OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
            0,
            pid,
        )
    };
    let process = owned_handle(raw)?;

    // El proceso debe seguir vivo (no señalado).
    // SAFETY: `process` es un handle abierto con `SYNCHRONIZE`; el tiempo de espera es 0.
    let waited = unsafe { WaitForSingleObject(process.as_raw_handle(), 0) };
    if waited == WAIT_FAILED {
        // Leído justo después de la llamada, antes de que otra cambie el último error.
        return Err(io::Error::last_os_error());
    }
    if waited != WAIT_TIMEOUT {
        return Err(io::Error::other(
            "el proceso cliente de la tubería ya no está vivo",
        ));
    }

    let mut buf = vec![0u16; MAX_WIDE_PATH];
    let mut size = to_u32(buf.len())?;
    // SAFETY: `buf` tiene `size` elementos `u16` escribibles; `size` es de entrada y salida.
    let ok = unsafe {
        QueryFullProcessImageNameW(
            process.as_raw_handle(),
            PROCESS_NAME_WIN32,
            buf.as_mut_ptr(),
            &mut size,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    if size == 0 || size as usize >= buf.len() {
        return Err(io::Error::other(
            "QueryFullProcessImageNameW devolvió una longitud no válida",
        ));
    }
    buf.truncate(size as usize);
    Ok((process, PathBuf::from(OsString::from_wide(&buf))))
}

// --- Barrera de `run_command` (W-07s, ADR-67): token restringido + job, con fallo cerrado ---

/// Mismo tipo de error con el nombre de la API por delante, para diagnosticar en el PC. Conserva el
/// `ErrorKind`; el código del SO queda en el texto (`(os error N)`), no en `raw_os_error`.
// shortcut: el código del SO queda en el texto y en el ErrorKind, pero raw_os_error() da None; si W-07b necesita el código numérico, envolver el original como source
fn with_api(api: &str, err: io::Error) -> io::Error {
    io::Error::new(err.kind(), format!("{api}: {err}"))
}

/// El último error de Win32 con el nombre de la API. Hay que llamarla justo después de la llamada.
fn last_error(api: &str) -> io::Error {
    with_api(api, io::Error::last_os_error())
}

/// `%SystemRoot%\System32\cmd.exe` por `GetSystemDirectoryW`: nunca `%COMSPEC%` ni el PATH. Fallo cerrado
/// si la API falla, el búfer no basta o la ruta no es absoluta.
pub fn system_cmd_exe() -> io::Result<PathBuf> {
    // `MAX_PATH`: la carpeta del sistema nunca es más larga; si lo fuera, es un error y no se recorta.
    let mut buf = [0u16; 260];
    let cap = to_u32(buf.len())?;
    // SAFETY: `buf` tiene `cap` elementos `u16` escribibles y vive durante la llamada.
    let n = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), cap) };
    if n == 0 {
        return Err(last_error("GetSystemDirectoryW"));
    }
    if n >= cap {
        return Err(io::Error::other(format!(
            "GetSystemDirectoryW: la carpeta del sistema no cabe en {cap} caracteres (hacen falta {n})"
        )));
    }
    let dir = PathBuf::from(OsString::from_wide(&buf[..n as usize]));
    if !dir.is_absolute() {
        return Err(io::Error::other(format!(
            "GetSystemDirectoryW devolvió una ruta no absoluta: {}",
            dir.display()
        )));
    }
    Ok(dir.join("cmd.exe"))
}

/// RAM física en bytes, `(total, disponible)`, por `GlobalMemoryStatusEx` (W-13a).
pub fn memory_status() -> io::Result<(u64, u64)> {
    // SAFETY: `MEMORYSTATUSEX` es una estructura de enteros; el valor cero es válido.
    let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    status.dwLength = to_u32(std::mem::size_of::<MEMORYSTATUSEX>())?;
    // SAFETY: `status` es un `MEMORYSTATUSEX` con `dwLength` puesto y vive durante la llamada.
    let ok = unsafe { GlobalMemoryStatusEx(&mut status) };
    if ok == 0 {
        return Err(last_error("GlobalMemoryStatusEx"));
    }
    Ok((status.ullTotalPhys, status.ullAvailPhys))
}

/// Everyone, BUILTIN\Users, Authenticated Users y RESTRICTED (ADR-67): con ellos pasan las ACL normales.
const WELL_KNOWN_RESTRICTING_SIDS: [&str; 4] = ["S-1-1-0", "S-1-5-32-545", "S-1-5-11", "S-1-5-12"];

/// Los 7 SID restrictivos del token: el usuario, el SID de inicio de sesión, los cuatro conocidos y el
/// marcador, en ese orden. Una función pura para poder comprobar la lista sin Windows.
fn restricting_sids(user: &str, logon: &str) -> [String; 7] {
    let [a, b, c, d] = WELL_KNOWN_RESTRICTING_SIDS;
    [user, logon, a, b, c, d, MARKER_SID].map(String::from)
}

/// Un argumento con las reglas de `CommandLineToArgvW` (UTF-16, sin NUL final): entre comillas si está
/// vacío o lleva espacio o tabulador; cada `"` va con `\`, y las barras previas a una comilla (o al final
/// de un argumento entrecomillado) se duplican. Frontera de seguridad: un argumento nunca puede
/// convertirse en dos. Un NUL interior es `InvalidInput`.
// shortcut: no aplica las reglas de `cmd.exe /c` (`%`, `^`, `&`, `|`); quien lance `cmd` las tiene que
// tratar (W-07b).
fn quote_arg(arg: &OsStr) -> io::Result<Vec<u16>> {
    let units: Vec<u16> = arg.encode_wide().collect();
    if units.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "el argumento tiene un carácter NUL interior",
        ));
    }
    let (quote, backslash) = (u16::from(b'"'), u16::from(b'\\'));
    let needs_quotes = units.is_empty() || units.iter().any(|c| *c == u16::from(b' ') || *c == 9);
    let mut out = Vec::with_capacity(units.len() + 2);
    if needs_quotes {
        out.push(quote);
    }
    let mut slashes = 0usize;
    for c in units {
        if c == backslash {
            slashes += 1;
            continue;
        }
        if c == quote {
            // Las barras previas se duplican y la comilla se escapa.
            out.extend(std::iter::repeat_n(backslash, slashes * 2 + 1));
        } else {
            out.extend(std::iter::repeat_n(backslash, slashes));
        }
        slashes = 0;
        out.push(c);
    }
    if needs_quotes {
        // Antes de la comilla de cierre las barras se duplican para no escaparla.
        out.extend(std::iter::repeat_n(backslash, slashes * 2));
        out.push(quote);
    } else {
        out.extend(std::iter::repeat_n(backslash, slashes));
    }
    Ok(out)
}

/// `"<exe>" arg1 arg2…` terminado en NUL, listo para `CreateProcessAsUserW`. El `exe` va entre comillas
/// tal cual (no se escapa), así que uno con `"` o NUL es `InvalidInput`. Frontera de seguridad: `exe`
/// tiene que ser absoluto y pasar `check_input_path`, y no puede ser `.bat` ni `.cmd` (sin distinguir
/// mayúsculas): `cmd` reinterpreta los argumentos de un script («BatBadBut») y las reglas de
/// `quote_arg` no bastan. Todo ello `InvalidInput`.
// shortcut: no aplica las reglas de `cmd.exe /c` (`%`, `^`, `&`, `|`); quien lance `cmd` las tiene que
// tratar (W-07b).
fn build_command_line(exe: &Path, args: &[OsString]) -> io::Result<Vec<u16>> {
    check_input_path(exe)?;
    if exe
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("bat") || ext.eq_ignore_ascii_case("cmd"))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "los scripts .bat y .cmd no se lanzan con la barrera",
        ));
    }
    let quote = u16::from(b'"');
    let exe_units: Vec<u16> = exe.as_os_str().encode_wide().collect();
    if exe_units.iter().any(|c| *c == 0 || *c == quote) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "la ruta del ejecutable tiene un NUL o una comilla",
        ));
    }
    let mut line = vec![quote];
    line.extend(exe_units);
    line.push(quote);
    for arg in args {
        line.push(u16::from(b' '));
        line.extend(quote_arg(arg)?);
    }
    line.push(0);
    Ok(line)
}

/// Cada paso de Win32 que toca `spawn_with`. La versión real llama a Win32; la de las pruebas es un doble
/// que registra las llamadas y falla donde se le diga. Privado: las firmas públicas no lo exponen.
trait BarrierSys {
    type Token;
    type Job;
    type Proc;
    /// `CreateRestrictedToken` con `DISABLE_MAX_PRIVILEGE` y `restricting_sids`.
    fn restricted_token(&self) -> io::Result<Self::Token>;
    /// Job con `KILL_ON_JOB_CLOSE` y sin `BREAKAWAY_OK`.
    fn create_job(&self) -> io::Result<Self::Job>;
    /// `CreateProcessAsUserW` con `CREATE_SUSPENDED`.
    fn create_suspended(
        &self,
        token: &Self::Token,
        exe: &Path,
        cmdline: &mut [u16],
    ) -> io::Result<Self::Proc>;
    fn assign(&self, job: &Self::Job, process: &Self::Proc) -> io::Result<()>;
    fn resume(&self, process: &Self::Proc) -> io::Result<()>;
    /// `TerminateProcess` de un proceso suspendido que no se pudo dejar bajo el job.
    fn terminate(&self, process: &Self::Proc) -> io::Result<()>;
}

/// Orden fijo: línea de órdenes → token → job → crear suspendido → asignar → reanudar. Si algo falla,
/// no se ejecuta nada: el proceso suspendido se termina y no se reanuda nunca, y se devuelve `Err`.
fn spawn_with<S: BarrierSys>(
    sys: &S,
    exe: &Path,
    args: &[OsString],
) -> io::Result<(S::Job, S::Proc)> {
    // Los argumentos malos se rechazan antes de tocar nada.
    let mut cmdline = build_command_line(exe, args)?;
    let token = sys.restricted_token()?;
    let job = sys.create_job()?;
    let process = sys.create_suspended(&token, exe, &mut cmdline)?;
    if let Err(err) = sys
        .assign(&job, &process)
        .and_then(|()| sys.resume(&process))
    {
        // Nunca se reanuda un proceso que no quedó bajo el job.
        return Err(with_terminate(err, sys.terminate(&process)));
    }
    Ok((job, process))
}

/// `err` tal cual si el proceso suspendido se terminó; si no, el mismo `ErrorKind` con las dos causas.
fn with_terminate(err: io::Error, terminated: io::Result<()>) -> io::Error {
    match terminated {
        Ok(()) => err,
        Err(term) => io::Error::new(
            err.kind(),
            format!("{err}; además no se pudo terminar el proceso suspendido (terminate): {term}"),
        ),
    }
}

/// `TerminateProcess(process, 1)`.
fn terminate_process(process: &OwnedHandle) -> io::Result<()> {
    // SAFETY: `process` es un handle abierto con derechos de proceso completos (viene de `CreateProcess`).
    let ok = unsafe { TerminateProcess(process.as_raw_handle(), 1) };
    if ok == 0 {
        return Err(last_error("TerminateProcess"));
    }
    Ok(())
}

/// Implementación real de `BarrierSys` sobre Win32.
struct RealSys;

/// Proceso recién creado: su *handle* y el de su hilo principal (suspendido).
struct RealProc {
    process: OwnedHandle,
    thread: OwnedHandle,
}

impl BarrierSys for RealSys {
    type Token = OwnedHandle;
    type Job = OwnedHandle;
    type Proc = RealProc;

    fn restricted_token(&self) -> io::Result<OwnedHandle> {
        // Lo mínimo que pide `CreateRestrictedToken` sobre el token de origen.
        let token = open_own_token(TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_ASSIGN_PRIMARY)
            .map_err(|e| with_api("OpenProcessToken", e))?;
        let user = current_user_sid().map_err(|e| with_api("SID del usuario", e))?;
        let logon = logon_sid(&token).map_err(|e| with_api("SID de inicio de sesión", e))?;
        let texts = restricting_sids(&user, &logon);
        // Los `LocalMem` y los `SID_AND_ATTRIBUTES` viven hasta después de `CreateRestrictedToken`.
        let mut guards = Vec::with_capacity(texts.len());
        let mut entries = Vec::with_capacity(texts.len());
        for text in &texts {
            let wide = to_wide(OsStr::new(text))?;
            let mut sid: PSID = ptr::null_mut();
            // SAFETY: `wide` termina en NUL y vive durante la llamada; `sid` es de salida.
            let ok = unsafe { ConvertStringSidToSidW(wide.as_ptr(), &mut sid) };
            if ok == 0 {
                return Err(last_error("ConvertStringSidToSidW"));
            }
            guards.push(LocalMem(sid));
            if sid.is_null() {
                return Err(io::Error::other("ConvertStringSidToSidW dio un SID nulo"));
            }
            entries.push(SID_AND_ATTRIBUTES {
                Sid: sid,
                Attributes: 0,
            });
        }
        let count = to_u32(entries.len())?;
        let mut restricted: HANDLE = ptr::null_mut();
        // SAFETY: `token` es un handle con DUPLICATE, QUERY y ASSIGN_PRIMARY; `entries` tiene `count`
        // elementos con SID vivos (por `guards`) durante la llamada; el resto de listas son nulas con
        // cuenta 0; `restricted` es de salida.
        let ok = unsafe {
            CreateRestrictedToken(
                token.as_raw_handle(),
                DISABLE_MAX_PRIVILEGE,
                0,
                ptr::null(),
                0,
                ptr::null(),
                count,
                entries.as_ptr(),
                &mut restricted,
            )
        };
        if ok == 0 {
            return Err(last_error("CreateRestrictedToken"));
        }
        owned_handle(restricted).map_err(|e| with_api("CreateRestrictedToken", e))
    }

    fn create_job(&self) -> io::Result<OwnedHandle> {
        // SAFETY: sin atributos de seguridad ni nombre (nulos, permitido); se comprueba el handle.
        let raw = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
        let job = owned_handle(raw).map_err(|e| with_api("CreateJobObjectW", e))?;
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        // Solo matar al cerrar: sin `BREAKAWAY_OK` ni `SILENT_BREAKAWAY_OK`, nada se escapa del job.
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let size = to_u32(std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>())?;
        // SAFETY: `job` es un handle de job abierto; `info` es una estructura inicializada de `size`
        // bytes que vive durante la llamada.
        let ok = unsafe {
            SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                ptr::from_ref(&info).cast::<c_void>(),
                size,
            )
        };
        if ok == 0 {
            return Err(last_error("SetInformationJobObject"));
        }
        Ok(job)
    }

    fn create_suspended(
        &self,
        token: &OwnedHandle,
        exe: &Path,
        cmdline: &mut [u16],
    ) -> io::Result<RealProc> {
        let exe_wide = to_wide(exe.as_os_str())?;
        let startup = STARTUPINFOW {
            cb: to_u32(std::mem::size_of::<STARTUPINFOW>())?,
            ..STARTUPINFOW::default()
        };
        let mut info = PROCESS_INFORMATION::default();
        // SAFETY: `token` es un token primario abierto; `exe_wide` y `cmdline` terminan en NUL y viven
        // durante la llamada (`cmdline` es escribible, como exige la API); sin atributos, entorno ni
        // carpeta (nulos, hereda); `bInheritHandles` es FALSE: el hijo no hereda ningún handle;
        // `startup` e `info` son válidos.
        let ok = unsafe {
            CreateProcessAsUserW(
                token.as_raw_handle(),
                exe_wide.as_ptr(),
                cmdline.as_mut_ptr(),
                ptr::null(),
                ptr::null(),
                0,
                CREATE_SUSPENDED,
                ptr::null(),
                ptr::null(),
                &startup,
                &mut info,
            )
        };
        if ok == 0 {
            return Err(last_error("CreateProcessAsUserW"));
        }
        // El proceso ya existe, suspendido: los dos handles se adoptan YA, para que no se pierdan. El
        // hilo va primero porque, sin él, aún se puede terminar el proceso; al revés, no.
        let thread = adopt_handle(info.hThread);
        let process = adopt_handle(info.hProcess);
        match (process, thread) {
            (Some(process), Some(thread)) => Ok(RealProc { process, thread }),
            (Some(process), None) => {
                // Sin el hilo no se puede reanudar ni vigilar: no se deja un proceso suspendido suelto.
                let err = io::Error::other("CreateProcessAsUserW no devolvió el handle del hilo");
                Err(with_terminate(err, terminate_process(&process)))
            }
            // shortcut: sin handle de proceso no se puede terminar el suspendido; queda congelado y fuera
            // de toda ejecución. No debería pasar si `CreateProcessAsUserW` tuvo éxito; mejorar abriéndolo
            // por PID (`info.dwProcessId`) si alguna vez ocurre.
            (None, _) => Err(io::Error::other(
                "CreateProcessAsUserW no devolvió el handle del proceso; el proceso queda suspendido",
            )),
        }
    }

    fn assign(&self, job: &OwnedHandle, process: &RealProc) -> io::Result<()> {
        // SAFETY: ambos son handles abiertos; el del proceso tiene `PROCESS_SET_QUOTA` y `TERMINATE`.
        let ok = unsafe {
            AssignProcessToJobObject(job.as_raw_handle(), process.process.as_raw_handle())
        };
        if ok == 0 {
            return Err(last_error("AssignProcessToJobObject"));
        }
        Ok(())
    }

    fn resume(&self, process: &RealProc) -> io::Result<()> {
        // SAFETY: `thread` es un handle de hilo abierto con `THREAD_SUSPEND_RESUME`.
        let previous = unsafe { ResumeThread(process.thread.as_raw_handle()) };
        if previous == u32::MAX {
            return Err(last_error("ResumeThread"));
        }
        if previous != 1 {
            // Un hilo recién creado suspendido tiene cuenta 1; otra cosa no es lo que esperábamos.
            return Err(io::Error::other(format!(
                "ResumeThread devolvió la cuenta de suspensión {previous}, no 1"
            )));
        }
        Ok(())
    }

    fn terminate(&self, process: &RealProc) -> io::Result<()> {
        terminate_process(&process.process)
    }
}

/// Proceso hijo lanzado con la barrera. Es dueño de su *handle* y del *job*: al soltarlo se cierra el
/// *job* y `KILL_ON_JOB_CLOSE` mata lo que siga vivo del árbol.
#[derive(Debug)]
#[must_use = "al soltar el RestrictedChild se mata el proceso y su árbol (KILL_ON_JOB_CLOSE)"]
pub struct RestrictedChild {
    // Los campos se sueltan en este orden: primero el proceso y después el job que lo mata.
    process: OwnedHandle,
    /// Solo se guarda para cerrarlo al soltar el hijo.
    _job: OwnedHandle,
}

impl RestrictedChild {
    /// Espera como mucho `timeout` a que el proceso termine y devuelve su código de salida.
    ///
    /// Bloquea el hilo que llama. Si pasa el tiempo, `Err(TimedOut)`: quien llama suelta el hijo y
    /// `KILL_ON_JOB_CLOSE` lo mata a él y a su árbol. Se puede llamar varias veces, también tras
    /// terminar: el código de salida no cambia. Un tiempo mayor que unos 49 días se recorta a eso.
    pub fn wait(&self, timeout: Duration) -> io::Result<u32> {
        wait_process(&self.process, timeout)
    }
}

/// Espera como mucho `timeout` a que el proceso termine y da su código de salida (`RestrictedChild::wait`
/// y `Child::wait`). El *handle* necesita `SYNCHRONIZE` y `PROCESS_QUERY_LIMITED_INFORMATION`.
fn wait_process(process: &OwnedHandle, timeout: Duration) -> io::Result<u32> {
    // `INFINITE` (u32::MAX) no se admite nunca: el límite máximo es el anterior.
    let millis = u32::try_from(timeout.as_millis()).map_or(INFINITE - 1, |m| m.min(INFINITE - 1));
    // SAFETY: `process` es un handle abierto con `SYNCHRONIZE`.
    let waited = unsafe { WaitForSingleObject(process.as_raw_handle(), millis) };
    if waited == WAIT_FAILED {
        // Leído justo después de la llamada.
        return Err(last_error("WaitForSingleObject"));
    }
    if waited == WAIT_TIMEOUT {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            format!("el proceso no terminó en {timeout:?}"),
        ));
    }
    if waited != WAIT_OBJECT_0 {
        return Err(io::Error::other(format!(
            "WaitForSingleObject devolvió {waited:#x}"
        )));
    }
    let mut code = 0u32;
    // SAFETY: `process` es un handle abierto con `PROCESS_QUERY_LIMITED_INFORMATION`; `code` es de salida.
    let ok = unsafe { GetExitCodeProcess(process.as_raw_handle(), &mut code) };
    if ok == 0 {
        return Err(last_error("GetExitCodeProcess"));
    }
    Ok(code)
}

/// Lanza `exe` con la barrera de ADR-67 (token restringido de 7 SID dentro de un *job*), con fallo
/// cerrado: ante cualquier error no se ejecuta nada y se devuelve `Err`. `exe` tiene que ser una ruta
/// absoluta y no `.bat` ni `.cmd` (`InvalidInput`).
// shortcut: de W-07b faltan el entorno mínimo (hoy el hijo hereda el del padre), la carpeta actual
// (hereda la del padre), `HANDLE_LIST` (la consola y stdin del padre se heredan), el escritorio privado,
// stdin cerrado y las reglas de `cmd` para `%`, `^`, `&` y `|`. Nada de esto sirve para `run_command`
// sin W-07b; hoy solo lo usa la sonda `barrier_probe`.
pub fn restricted_spawn(exe: &Path, args: &[OsString]) -> io::Result<RestrictedChild> {
    let (job, proc) = spawn_with(&RealSys, exe, args)?;
    Ok(RestrictedChild {
        process: proc.process,
        _job: job,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;
    use std::ptr;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::TokenRestrictedSids;
    use windows_sys::Win32::System::JobObjects::{
        JOB_OBJECT_LIMIT_BREAKAWAY_OK, JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK,
        QueryInformationJobObject,
    };

    /// Comprueba con Windows que el texto es un SID (única prueba con `unsafe`).
    fn is_valid_sid(sid: &str) -> bool {
        let wide: Vec<u16> = sid.encode_utf16().chain(Some(0)).collect();
        let mut out = ptr::null_mut();
        // SAFETY: `wide` termina en NUL y vive durante la llamada; `out` es un puntero de salida válido.
        let ok = unsafe { ConvertStringSidToSidW(wide.as_ptr(), &mut out) };
        if ok == 0 {
            return false;
        }
        // SAFETY: `out` lo reservó `ConvertStringSidToSidW` y hay que liberarlo con `LocalFree`.
        unsafe { LocalFree(out) };
        true
    }

    // --- frontera: NUL interior y longitudes ---

    #[test]
    fn to_u32_accepts_small_and_rejects_over_u32() {
        assert_eq!(to_u32(5).expect("5 cabe en u32"), 5);
        assert_eq!(to_u32(u32::MAX as usize).expect("el máximo cabe"), u32::MAX);
        // Sin reservar memoria: se valida solo el número.
        assert!(to_u32(u32::MAX as usize + 1).is_err());
    }

    #[test]
    fn to_wide_rejects_interior_nul_and_terminates() {
        assert!(to_wide(OsStr::new("a\0b")).is_err());
        assert_eq!(to_wide(OsStr::new("ab")).expect("válida"), vec![97, 98, 0]);
    }

    #[test]
    fn final_path_rejects_interior_nul() {
        assert!(final_path(Path::new("C:\\a\0b")).is_err());
    }

    #[test]
    fn create_private_file_rejects_interior_nul_in_dir() {
        assert!(create_private_file(Path::new("C:\\a\0b")).is_err());
        let dir = tempfile::tempdir().expect("tempdir");
        assert!(create_private_file_named(dir.path(), "a\0b.tmp").is_err());
    }

    // --- DPAPI ---

    #[test]
    fn dpapi_roundtrip() {
        let secret = b"clave-de-prueba \xf0\x9f\x94\x91";
        let blob = dpapi_protect(secret).expect("protect");
        assert_ne!(blob, secret);
        assert_eq!(dpapi_unprotect(&blob).expect("unprotect"), secret);
    }

    #[test]
    fn take_out_blob_null_pointer_is_err_and_empty_is_ok() {
        let null_with_len = CRYPT_INTEGER_BLOB {
            cbData: 5,
            pbData: ptr::null_mut(),
        };
        assert!(take_out_blob(null_with_len).is_err());
        let empty = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: ptr::null_mut(),
        };
        assert!(take_out_blob(empty).expect("vacío").is_empty());
    }

    /// Decisión: un secreto vacío se cifra y vuelve vacío (es el dato real, no un fallo).
    #[test]
    fn dpapi_empty_secret_roundtrips_to_empty() {
        let blob = dpapi_protect(&[]).expect("protect vacío");
        assert!(!blob.is_empty());
        assert!(dpapi_unprotect(&blob).expect("unprotect").is_empty());
    }

    #[test]
    fn dpapi_unprotect_corrupt_data_is_err_never_empty() {
        assert!(dpapi_unprotect(b"esto no es un blob DPAPI").is_err());
        assert!(dpapi_unprotect(&[]).is_err());
        let mut blob = dpapi_protect(b"abc").expect("protect");
        let last = blob.len() - 1;
        blob[last] ^= 0xff;
        assert!(dpapi_unprotect(&blob).is_err());
    }

    // --- final_path ---

    #[test]
    fn final_path_resolves_plain_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("a.txt");
        std::fs::write(&file, b"x").expect("write");
        let resolved = final_path(&file).expect("final_path");
        assert!(resolved.ends_with("a.txt"));
        assert!(resolved.is_absolute());
        assert!(
            !resolved.to_string_lossy().starts_with(r"\\?\"),
            "{resolved:?}"
        );
    }

    #[test]
    fn final_path_normalizes_dotdot() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir(dir.path().join("sub")).expect("mkdir");
        let file = dir.path().join("f");
        std::fs::write(&file, b"x").expect("write");
        let via_dotdot = final_path(&dir.path().join("sub").join("..").join("f")).expect("..");
        assert_eq!(via_dotdot, final_path(&file).expect("directa"));
    }

    #[test]
    fn final_path_missing_path_is_err() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert!(final_path(&dir.path().join("no-existe")).is_err());
    }

    #[test]
    fn final_path_refuses_devices_pipes_and_tricky_names() {
        let dir = tempfile::tempdir().expect("tempdir");
        let t = dir.path().display().to_string();
        let inputs = [
            r"\\?\C:\x".to_string(),
            r"\\?\pipe\x".to_string(),
            r"\??\C:\x".to_string(),
            "//./pipe/x".to_string(),
            r"\\.\pipe\x".to_string(),
            r"\\?\GLOBALROOT\Device\x".to_string(),
            "NUL".to_string(),
            "C:foo".to_string(),
            "C:NUL".to_string(),
            "C:COM1".to_string(),
            r"\foo".to_string(),
            format!(r"{t}\a.txt:s"),
            format!(r"{t}\a.txt::$DATA"),
            format!(r"{t}\a."),
            format!(r"{t}\a "),
            format!(r"{t}\con.txt"),
            format!(r"{t}\sub\NUL\x"),
            format!(r"{t}\lpt9 .x"),
            r"\\srv\share:x\f".to_string(),
        ];
        for p in &inputs {
            let err = final_path(Path::new(p)).expect_err(p);
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{p}");
        }
    }

    #[test]
    fn com0_and_lpt0_are_reserved() {
        for n in ["COM0", "lpt0", "com0.txt"] {
            assert!(is_reserved_name(n), "{n}");
        }
        assert!(!is_reserved_name("COM10"));
    }

    #[test]
    fn check_input_path_accepts_plain_dotdot_and_unc() {
        for p in [
            r"C:\a\b.txt",
            r"C:\a\..\b",
            r"C:\a\.\b",
            "C:/a/b",
            r"\\srv\share\x",
        ] {
            check_input_path(Path::new(p)).expect(p);
        }
    }

    #[test]
    #[ignore = "en Wine 10, `cmd /C mklink /J` sale con error («Failed to open '…\\enlace'») y no crea la unión; se comprueba en el PC (G3-E1)"]
    // Prueba sin reaper (no hay `dayana` aquí) y sin efectos fuera del tempdir.
    #[allow(clippy::disallowed_methods)]
    fn final_path_resolves_junction() {
        let dir = tempfile::tempdir().expect("tempdir");
        let target = dir.path().join("real");
        std::fs::create_dir(&target).expect("mkdir");
        std::fs::write(target.join("f.txt"), b"x").expect("write");
        let link = dir.path().join("enlace");
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&target)
            .status()
            .expect("cmd");
        assert!(status.success(), "mklink /J falló");
        let via_link = final_path(&link.join("f.txt")).expect("final_path");
        let direct = final_path(&target.join("f.txt")).expect("final_path");
        assert_eq!(via_link, direct);
        assert!(!via_link.to_string_lossy().contains("enlace"));
    }

    // --- open_final ---

    #[test]
    fn open_final_plain_file_gives_handle_final_path_and_one_link() {
        use std::io::Read;
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("a.txt");
        std::fs::write(&file, b"hola").expect("write");
        let (mut handle, resolved, links) = open_final(&file).expect("open_final");
        assert_eq!(links, 1);
        assert!(resolved.ends_with("a.txt"));
        assert!(resolved.is_absolute());
        assert!(
            !resolved.to_string_lossy().starts_with(r"\\?\"),
            "{resolved:?}"
        );
        assert_eq!(resolved, final_path(&file).expect("final_path"));
        let mut text = String::new();
        handle
            .read_to_string(&mut text)
            .expect("leer con el handle");
        assert_eq!(text, "hola");
    }

    #[test]
    fn open_final_counts_hard_links() {
        let dir = tempfile::tempdir().expect("tempdir");
        let a = dir.path().join("a.txt");
        let b = dir.path().join("b.txt");
        std::fs::write(&a, b"x").expect("write");
        std::fs::hard_link(&a, &b).expect("hard_link");
        assert_eq!(open_final(&a).expect("a").2, 2);
        let (_, resolved, links) = open_final(&b).expect("b");
        assert_eq!(links, 2);
        assert!(
            resolved.ends_with("b.txt"),
            "la ruta final es la del nombre abierto"
        );
    }

    #[test]
    fn open_final_opens_directories_and_shares_everything() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (_, resolved, links) = open_final(dir.path()).expect("carpeta");
        assert_eq!(resolved, final_path(dir.path()).expect("final_path"));
        assert_eq!(links, 1);
        // Con un escritor abierto y abierto otra vez: se comparte todo.
        let file = dir.path().join("a.txt");
        std::fs::write(&file, b"x").expect("write");
        let _writer = std::fs::OpenOptions::new()
            .write(true)
            .open(&file)
            .expect("escritor");
        open_final(&file).expect("primera");
        open_final(&file).expect("segunda");
    }

    #[test]
    fn open_final_missing_or_tricky_input_is_err() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert!(open_final(&dir.path().join("no-existe")).is_err());
        let t = dir.path().display().to_string();
        for p in [
            r"\\?\C:\x".to_string(),
            r"\\.\pipe\x".to_string(),
            r"\??\C:\x".to_string(),
            "C:foo".to_string(),
            format!(r"{t}\a.txt:s"),
            format!(r"{t}\a."),
            format!(r"{t}\con.txt"),
            format!(r"{t}\com0"),
            format!(r"{t}\LPT0.txt"),
            r"\\srv\share\x".to_string(),
            "//srv/share/x".to_string(),
            r"\\localhost\c$\x".to_string(),
            r"\/srv\x".to_string(),
            r"/\srv\x".to_string(),
        ] {
            let err = open_final(Path::new(&p)).expect_err(&p);
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{p}");
        }
    }

    #[test]
    fn open_final_handle_keeps_reading_the_original_after_a_rename() {
        use std::io::Read;
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("a.txt");
        std::fs::write(&file, b"original").expect("write");
        let (mut handle, opened, links) = open_final(&file).expect("open_final");
        // Se comparte DELETE: renombrar con el handle abierto es posible, y el handle sigue en el archivo.
        std::fs::rename(&file, dir.path().join("b.txt")).expect("rename");
        // La ruta que devolvió `open_final` es una foto del momento de abrir: lleva el nombre VIEJO y no
        // sigue al archivo. Quien la use después del renombrado ve `a.txt`. (Wine 10 tampoco actualiza el
        // nombre del handle tras renombrar, así que el nombre vivo no se comprueba aquí.)
        assert!(opened.ends_with("a.txt"), "{opened:?}");
        assert_eq!(links, 1);
        std::fs::write(&file, b"otro").expect("un archivo nuevo con el nombre viejo");
        let mut text = String::new();
        handle
            .read_to_string(&mut text)
            .expect("leer con el handle");
        assert_eq!(text, "original");
    }

    #[test]
    fn stable_form_strips_only_drive_and_unc_prefixes() {
        let f = |s: &str| stable_form(&s.encode_utf16().collect::<Vec<u16>>());
        assert_eq!(f(r"\\?\C:\a\b.txt"), PathBuf::from(r"C:\a\b.txt"));
        assert_eq!(f(r"\\?\UNC\srv\share\x"), PathBuf::from(r"\\srv\share\x"));
        let volume = r"\\?\Volume{0000}\x";
        assert_eq!(f(volume), PathBuf::from(volume));
        assert_eq!(f(r"\\?\1:\x"), PathBuf::from(r"\\?\1:\x"));
        assert_eq!(f(r"C:\a"), PathBuf::from(r"C:\a"));
        // Con componentes ambiguos sin el prefijo, se deja `\\?\`.
        for p in [
            r"\\?\C:\a.\b",
            r"\\?\C:\a \b",
            r"\\?\C:\a\b.",
            r"\\?\C:\a\NUL",
            r"\\?\C:\a\nul.txt",
            r"\\?\C:\a\Con",
            r"\\?\C:\a\com1",
            r"\\?\C:\a\LPT9.log",
            r"\\?\C:\a\PRN",
            r"\\?\C:\a\aux.x",
            r"\\?\UNC\srv\share\NUL",
            r"\\?\UNC\srv\sh.\x",
        ] {
            assert_eq!(f(p), PathBuf::from(p), "{p}");
        }
        // COM10 y nombres parecidos no son reservados.
        assert_eq!(f(r"\\?\C:\a\com10"), PathBuf::from(r"C:\a\com10"));
        assert_eq!(f(r"\\?\C:\a\console"), PathBuf::from(r"C:\a\console"));
    }

    // --- create_private_file y SDDL ---

    #[test]
    fn create_private_file_two_calls_do_not_collide() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (_f1, p1) = create_private_file(dir.path()).expect("primero");
        let (_f2, p2) = create_private_file(dir.path()).expect("segundo");
        assert_ne!(p1, p2);
        for p in [&p1, &p2] {
            assert!(p.starts_with(dir.path()), "{p:?} fuera de dir");
            assert_eq!(p.extension().and_then(|e| e.to_str()), Some("tmp"));
            assert!(p.exists());
        }
    }

    #[test]
    fn create_private_file_fails_on_missing_or_relative_dir() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert!(create_private_file(&dir.path().join("no-existe")).is_err());
        let err = create_private_file(Path::new("relativa")).expect_err("relativa");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        for bad in [r"\\?\C:\x", r"C:\x:s", r"C:\x.", r"C:\NUL"] {
            let err = create_private_file(Path::new(bad)).expect_err(bad);
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{bad}");
        }
    }

    #[test]
    fn create_private_file_fails_if_file_exists() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (_f, path) = create_private_file_named(dir.path(), "fijo.tmp").expect("primero");
        assert!(path.exists());
        let again = create_private_file_named(dir.path(), "fijo.tmp");
        assert_eq!(
            again.expect_err("CREATE_NEW debe fallar").kind(),
            io::ErrorKind::AlreadyExists
        );
    }

    // --- replace_file (W-04a) ---

    use std::os::windows::fs::OpenOptionsExt;

    #[test]
    fn replace_file_overwrites_an_existing_destination() {
        let dir = tempfile::tempdir().expect("tempdir");
        let from = dir.path().join("nuevo.tmp");
        let to = dir.path().join("destino.bin");
        std::fs::write(&from, b"nuevo").expect("preparar");
        std::fs::write(&to, b"viejo").expect("preparar");
        replace_file(&from, &to).expect("reemplazar");
        assert_eq!(std::fs::read(&to).expect("leer"), b"nuevo");
        assert!(!from.exists(), "el origen debía moverse");
    }

    #[test]
    fn replace_file_creates_a_missing_destination() {
        let dir = tempfile::tempdir().expect("tempdir");
        let from = dir.path().join("nuevo.tmp");
        let to = dir.path().join("destino.bin");
        std::fs::write(&from, b"nuevo").expect("preparar");
        replace_file(&from, &to).expect("mover");
        assert_eq!(std::fs::read(&to).expect("leer"), b"nuevo");
    }

    #[test]
    fn replace_file_with_a_missing_source_is_err_and_keeps_the_destination() {
        let dir = tempfile::tempdir().expect("tempdir");
        let to = dir.path().join("destino.bin");
        std::fs::write(&to, b"viejo").expect("preparar");
        assert!(replace_file(&dir.path().join("no-existe.tmp"), &to).is_err());
        assert_eq!(std::fs::read(&to).expect("leer"), b"viejo");
    }

    #[test]
    fn replace_file_over_a_destination_open_without_sharing_is_err() {
        let dir = tempfile::tempdir().expect("tempdir");
        let from = dir.path().join("nuevo.tmp");
        let to = dir.path().join("destino.bin");
        std::fs::write(&from, b"nuevo").expect("preparar");
        std::fs::write(&to, b"viejo").expect("preparar");
        let held = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(&to)
            .expect("abrir sin compartir");
        let r = replace_file(&from, &to);
        drop(held);
        assert!(r.is_err(), "ERROR_SHARING_VIOLATION esperado");
        assert_eq!(std::fs::read(&to).expect("leer"), b"viejo");
        assert_eq!(std::fs::read(&from).expect("leer"), b"nuevo");
    }

    #[test]
    fn replace_file_rejects_a_stream_destination_and_keeps_the_source() {
        let dir = tempfile::tempdir().expect("tempdir");
        let from = dir.path().join("a.tmp");
        std::fs::write(&from, b"x").expect("preparar");
        let e = replace_file(&from, &dir.path().join("b.bin:flujo")).expect_err("flujo");
        assert_eq!(e.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(std::fs::read(&from).expect("leer"), b"x");
    }

    #[test]
    fn replace_file_rejects_interior_nul() {
        let dir = tempfile::tempdir().expect("tempdir");
        let from = dir.path().join("a.tmp");
        std::fs::write(&from, b"x").expect("preparar");
        assert!(replace_file(&from, &dir.path().join("b\0c")).is_err());
        assert!(replace_file(&dir.path().join("b\0c"), &from).is_err());
        assert_eq!(std::fs::read(&from).expect("leer"), b"x");
    }

    #[test]
    fn sddl_is_exactly_the_expected_text() {
        assert_eq!(
            private_file_sddl("S-1-5-21-1-2-3-1001"),
            format!("D:P(D;;FA;;;{MARKER_SID})(A;;FA;;;S-1-5-21-1-2-3-1001)(A;;FA;;;SY)(A;;;;;OW)")
        );
    }

    #[test]
    #[ignore = "Wine 10 no guarda la DACL del archivo: al leerla devuelve una sintetizada, `D:(A;;FA;;;SY)(A;;FA;;;S-1-5-21-0-0-0-1000)`, sin `P` ni la denegación; se comprueba en el PC (W-07s)"]
    fn created_file_dacl_is_protected_and_denies_marker_with_fa() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (file, path) = create_private_file(dir.path()).expect("create");
        drop(file); // se abrió sin compartir: hay que soltarlo antes de leer la DACL por ruta
        let sddl = file_dacl_sddl(&path).expect("leer la DACL");
        assert!(sddl.starts_with("D:P"), "DACL no protegida: {sddl}");
        // `FA` es 0x1F01FF; `GA` (0x10000000) no debe aparecer en ninguna ACE.
        let first = format!("(D;;FA;;;{MARKER_SID})");
        assert!(sddl[3..].starts_with(&first), "primera ACE: {sddl}");
        assert!(!sddl.contains("GA"), "{sddl}");
    }

    // --- SID ---

    #[test]
    fn marker_sid_is_valid_and_well_formed() {
        assert!(is_valid_sid(MARKER_SID));
        let parts: Vec<&str> = MARKER_SID.split('-').collect();
        assert_eq!(&parts[..3], ["S", "1", "5"]);
        assert_eq!(parts[3], "21");
        assert_eq!(parts.len(), 8, "S-1-5-21-x-y-z-1000");
        assert!(parts[4..7].iter().all(|p| p.parse::<u32>().is_ok()));
        assert_eq!(parts[7], "1000");
    }

    #[test]
    fn current_user_sid_is_valid() {
        let sid = current_user_sid().expect("sid");
        assert!(sid.starts_with("S-1-5-"), "{sid}");
        assert!(is_valid_sid(&sid));
        assert_ne!(sid, MARKER_SID);
    }

    // --- memoria (W-13a) ---

    #[test]
    fn memory_status_gives_a_total_and_an_available_that_fits_in_it() {
        let (total, avail) = memory_status().expect("memoria");
        assert!(total > 0, "total {total}");
        assert!(avail <= total, "disponible {avail} > total {total}");
    }

    // --- tubería ---

    #[tokio::test]
    async fn pipe_client_exe_without_client_is_err() {
        use tokio::net::windows::named_pipe::ServerOptions;
        let name = format!(
            r"\\.\pipe\dayana-win32-test-sin-cliente-{}",
            std::process::id()
        );
        let server = ServerOptions::new().create(&name).expect("server");
        assert!(pipe_client_exe(&server).is_err());
    }

    #[tokio::test]
    async fn pipe_client_exe_is_this_executable() {
        use tokio::net::windows::named_pipe::{ClientOptions, ServerOptions};
        let name = format!(r"\\.\pipe\dayana-win32-test-{}", std::process::id());
        let server = ServerOptions::new().create(&name).expect("server");
        let _client = ClientOptions::new().open(&name).expect("client");
        let (_handle, exe) = pipe_client_exe(&server).expect("pipe_client_exe");
        let me = final_path(&std::env::current_exe().expect("current_exe")).expect("final_path");
        assert!(
            exe.to_string_lossy()
                .eq_ignore_ascii_case(&me.to_string_lossy()),
            "{exe:?} != {me:?}"
        );
    }

    // --- barrera (W-07s) ---

    use std::cell::RefCell;

    const USER_SID: &str = "S-1-5-21-1-2-3-1001";
    const LOGON_SID: &str = "S-1-5-5-0-123456";

    #[test]
    fn restricting_sids_are_exactly_the_seven() {
        let sids = restricting_sids(USER_SID, LOGON_SID);
        assert_eq!(
            sids,
            [
                USER_SID,
                LOGON_SID,
                "S-1-1-0",
                "S-1-5-32-545",
                "S-1-5-11",
                "S-1-5-12",
                MARKER_SID,
            ]
        );
        let unique: std::collections::HashSet<&String> = sids.iter().collect();
        assert_eq!(unique.len(), 7, "hay SID repetidos: {sids:?}");
        assert!(sids.iter().any(|s| s == MARKER_SID));
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    fn quoted(s: &str) -> String {
        let out = quote_arg(OsStr::new(s)).expect("quote_arg");
        String::from_utf16(&out).expect("utf16")
    }

    #[test]
    fn quote_arg_known_cases() {
        assert_eq!(quoted(""), r#""""#);
        assert_eq!(quoted("abc"), "abc");
        assert_eq!(quoted("a b"), r#""a b""#);
        assert_eq!(quoted("a\tb"), "\"a\tb\"");
        assert_eq!(quoted(r#"a"b"#), r#"a\"b"#);
        // Barras que no preceden a una comilla ni al final entrecomillado se dejan.
        assert_eq!(quoted(r"C:\dir\file"), r"C:\dir\file");
        assert_eq!(quoted(r"C:\dir\"), r"C:\dir\");
        // Con espacio, la barra final se duplica para no escapar la comilla de cierre.
        assert_eq!(quoted(r"C:\my dir\"), r#""C:\my dir\\""#);
        // `\\"` son dos barras y una comilla: 2*2 barras + una más para escapar la comilla.
        assert_eq!(quoted(r#"a\\"b"#), r#"a\\\\\"b"#);
    }

    #[test]
    fn quote_arg_rejects_interior_nul() {
        let err = quote_arg(OsStr::new("a\0b")).expect_err("NUL interior");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }

    /// Lo que Windows entiende de una línea de órdenes, con `CommandLineToArgvW`.
    fn parse_command_line(line: &[u16]) -> Vec<String> {
        use windows_sys::Win32::UI::Shell::CommandLineToArgvW;
        let mut nul_terminated = line.to_vec();
        nul_terminated.push(0);
        let mut argc = 0i32;
        // SAFETY: `nul_terminated` termina en NUL y vive durante la llamada; `argc` es de salida.
        let argv = unsafe { CommandLineToArgvW(nul_terminated.as_ptr(), &mut argc) };
        assert!(!argv.is_null(), "CommandLineToArgvW falló");
        let guard = LocalMem(argv.cast());
        let mut out = Vec::new();
        for i in 0..usize::try_from(argc).expect("argc") {
            let slot = argv.wrapping_add(i);
            // SAFETY: `argv` tiene `argc` punteros válidos (`i < argc`) y `guard` los mantiene vivos.
            let p = unsafe { *slot };
            // SAFETY: cada elemento es una cadena terminada en NUL que reservó Windows.
            let w = unsafe { read_wide_nul(p, 4096) }.expect("argumento");
            out.push(String::from_utf16(&w).expect("utf16"));
        }
        drop(guard);
        out
    }

    #[test]
    fn built_command_line_round_trips_through_commandlinetoargv() {
        let hard = [
            "",
            "a b",
            "a\tb",
            r#"a"b"#,
            r"C:\dir\",
            r"C:\my dir\",
            r#"a\\"b"#,
            r#"\"#,
            r#"x\"y z"#,
            r#""""#,
            "ñandú 😀",
            "a&b|c>d",
        ];
        let args: Vec<OsString> = hard.iter().map(OsString::from).collect();
        let line =
            build_command_line(Path::new(r"C:\Program Files\app.exe"), &args).expect("línea");
        assert_eq!(line.last(), Some(&0), "debe terminar en NUL");
        assert_eq!(line.iter().filter(|c| **c == 0).count(), 1, "un solo NUL");
        let parsed = parse_command_line(&line[..line.len() - 1]);
        let mut expected = vec![r"C:\Program Files\app.exe".to_string()];
        expected.extend(hard.iter().map(|s| s.to_string()));
        assert_eq!(parsed, expected);
    }

    #[test]
    fn build_command_line_quotes_exe_and_joins_args() {
        let line = build_command_line(
            Path::new(r"C:\Program Files\x.exe"),
            &[OsString::from("a b"), OsString::from("")],
        )
        .expect("línea");
        let mut expected = wide(r#""C:\Program Files\x.exe" "a b" """#);
        expected.push(0);
        assert_eq!(line, expected);
    }

    #[test]
    fn build_command_line_rejects_nul_and_quote_in_exe_and_nul_in_args() {
        for (exe, arg) in [
            (r#"C:\a"b.exe"#, "x"),
            ("C:\\a\0b.exe", "x"),
            (r"C:\a.exe", "x\0y"),
        ] {
            let err = build_command_line(Path::new(exe), &[OsString::from(arg)])
                .expect_err("debe rechazarse");
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{exe:?} {arg:?}");
        }
    }

    #[test]
    fn build_command_line_rejects_relative_exe_and_batch_scripts() {
        for exe in [
            "cmd.exe",
            r"sub\app.exe",
            r"\app.exe",
            r"C:app.exe",
            r"C:\x\run.bat",
            r"C:\x\run.cmd",
            r"C:\x\RUN.BAT",
            r"C:\x\Run.CmD",
            // Win32 quita los puntos y espacios finales: seguiría siendo un script.
            r"C:\x\run.bat.",
            r"C:\x\run.cmd ",
        ] {
            let err = build_command_line(Path::new(exe), &[]).expect_err(exe);
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{exe}");
        }
        // Un `.bat` en una carpeta o dentro del nombre no es un script.
        for exe in [r"C:\x.bat\app.exe", r"C:\x\app.bat.exe", r"C:\x\cmd.exe"] {
            build_command_line(Path::new(exe), &[]).expect(exe);
        }
    }

    /// Todas las cadenas del alfabeto `{a, espacio, \, "}` de longitud 0 a 5, como un argumento
    /// seguido de otro (`x`): Windows tiene que entender exactamente los mismos argumentos.
    #[test]
    fn quoting_round_trips_every_short_string_over_the_hard_alphabet() {
        const ALPHABET: [char; 4] = ['a', ' ', '\\', '"'];
        let exe = r"C:\Program Files\app.exe";
        let mut count = 0usize;
        for len in 0..=5u32 {
            for n in 0..4usize.pow(len) {
                let arg: String = (0..len)
                    .map(|k| ALPHABET[(n / 4usize.pow(k)) % 4])
                    .collect();
                let line = build_command_line(
                    Path::new(exe),
                    &[OsString::from(&arg), OsString::from("x")],
                )
                .expect("línea");
                let parsed = parse_command_line(&line[..line.len() - 1]);
                assert_eq!(parsed, [exe, arg.as_str(), "x"], "argumento {arg:?}");
                count += 1;
            }
        }
        assert_eq!(count, 1 + 4 + 16 + 64 + 256 + 1024);
    }

    // Identificadores de los objetos del doble: así se ve QUÉ objeto recibe cada paso.
    const TOKEN_ID: u32 = 11;
    const JOB_ID: u32 = 22;
    const PROC_ID: u32 = 33;

    // Doble de prueba: registra las llamadas y falla en el paso que se le diga.
    #[derive(Default)]
    struct FakeSys {
        fail_at: Option<&'static str>,
        terminate_fails: bool,
        log: RefCell<Vec<&'static str>>,
        /// Qué objeto recibió cada paso (`create:token=11`…).
        seen: RefCell<Vec<String>>,
        cmdline: RefCell<Option<String>>,
    }

    impl FakeSys {
        fn failing_at(step: &'static str) -> Self {
            Self {
                fail_at: Some(step),
                ..Self::default()
            }
        }
        fn step(&self, name: &'static str) -> io::Result<()> {
            self.log.borrow_mut().push(name);
            if self.fail_at == Some(name) {
                return Err(io::Error::new(io::ErrorKind::PermissionDenied, name));
            }
            Ok(())
        }
        fn calls(&self) -> Vec<&'static str> {
            self.log.borrow().clone()
        }
        fn saw(&self) -> Vec<String> {
            self.seen.borrow().clone()
        }
    }

    impl BarrierSys for FakeSys {
        type Token = u32;
        type Job = u32;
        type Proc = u32;
        fn restricted_token(&self) -> io::Result<u32> {
            self.step("token")?;
            Ok(TOKEN_ID)
        }
        fn create_job(&self) -> io::Result<u32> {
            self.step("job")?;
            Ok(JOB_ID)
        }
        fn create_suspended(
            &self,
            token: &u32,
            _exe: &Path,
            cmdline: &mut [u16],
        ) -> io::Result<u32> {
            *self.cmdline.borrow_mut() = Some(String::from_utf16_lossy(cmdline));
            self.seen.borrow_mut().push(format!("create:token={token}"));
            self.step("create")?;
            Ok(PROC_ID)
        }
        fn assign(&self, job: &u32, process: &u32) -> io::Result<()> {
            self.seen
                .borrow_mut()
                .push(format!("assign:job={job},proc={process}"));
            self.step("assign")
        }
        fn resume(&self, process: &u32) -> io::Result<()> {
            self.seen
                .borrow_mut()
                .push(format!("resume:proc={process}"));
            self.step("resume")
        }
        fn terminate(&self, process: &u32) -> io::Result<()> {
            self.log.borrow_mut().push("terminate");
            self.seen
                .borrow_mut()
                .push(format!("terminate:proc={process}"));
            if self.terminate_fails {
                return Err(io::Error::other("terminate-boom"));
            }
            Ok(())
        }
    }

    fn run(sys: &FakeSys) -> io::Result<(u32, u32)> {
        spawn_with(sys, Path::new(r"C:\x\app.exe"), &[OsString::from("a b")])
    }

    #[test]
    fn spawn_with_happy_path_runs_steps_in_order_with_the_built_command_line() {
        let sys = FakeSys::default();
        let (job, process) = run(&sys).expect("debe lanzar");
        assert_eq!(sys.calls(), ["token", "job", "create", "assign", "resume"]);
        let line = sys.cmdline.borrow().clone().expect("línea");
        assert_eq!(line, "\"C:\\x\\app.exe\" \"a b\"\0");
        // Cada paso recibe EL objeto creado, y `spawn_with` devuelve esos mismos.
        assert_eq!(
            sys.saw(),
            ["create:token=11", "assign:job=22,proc=33", "resume:proc=33"]
        );
        assert_eq!((job, process), (JOB_ID, PROC_ID));
    }

    #[test]
    fn spawn_with_token_failure_creates_nothing() {
        let sys = FakeSys::failing_at("token");
        let err = run(&sys).expect_err("debe fallar");
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(sys.calls(), ["token"]);
    }

    #[test]
    fn spawn_with_job_failure_creates_no_process() {
        let sys = FakeSys::failing_at("job");
        let err = run(&sys).expect_err("debe fallar");
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(sys.calls(), ["token", "job"]);
    }

    #[test]
    fn spawn_with_create_failure_never_resumes_or_terminates() {
        let sys = FakeSys::failing_at("create");
        let err = run(&sys).expect_err("debe fallar");
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        // No hay proceso que terminar: no se creó.
        assert_eq!(sys.calls(), ["token", "job", "create"]);
    }

    #[test]
    fn spawn_with_assign_failure_terminates_and_never_resumes() {
        let sys = FakeSys::failing_at("assign");
        let err = run(&sys).expect_err("debe fallar");
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(
            sys.calls(),
            ["token", "job", "create", "assign", "terminate"]
        );
        // Se termina EL proceso creado.
        assert_eq!(
            sys.saw().last().map(String::as_str),
            Some("terminate:proc=33")
        );
    }

    #[test]
    fn spawn_with_resume_failure_terminates_the_process() {
        let sys = FakeSys::failing_at("resume");
        let err = run(&sys).expect_err("debe fallar");
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(
            sys.calls(),
            ["token", "job", "create", "assign", "resume", "terminate"]
        );
    }

    #[test]
    fn spawn_with_terminate_failure_is_still_err_and_mentions_it() {
        for (step, calls) in [
            (
                "assign",
                vec!["token", "job", "create", "assign", "terminate"],
            ),
            (
                "resume",
                vec!["token", "job", "create", "assign", "resume", "terminate"],
            ),
        ] {
            let sys = FakeSys {
                terminate_fails: true,
                ..FakeSys::failing_at(step)
            };
            let err = run(&sys).expect_err("debe fallar");
            assert_eq!(err.kind(), io::ErrorKind::PermissionDenied, "{step}");
            let text = err.to_string();
            assert!(text.contains("terminate-boom"), "{step}: {text}");
            assert!(text.contains(step), "{step}: {text}");
            assert_eq!(sys.calls(), calls, "{step}");
        }
    }

    #[test]
    fn spawn_with_rejects_bad_arguments_before_touching_anything() {
        let sys = FakeSys::default();
        let err = spawn_with(&sys, Path::new(r"C:\x\app.exe"), &[OsString::from("a\0b")])
            .expect_err("NUL en un argumento");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert!(
            sys.calls().is_empty(),
            "no debe tocar Win32: {:?}",
            sys.calls()
        );
    }

    #[test]
    fn spawn_with_rejects_bad_exe_before_touching_anything() {
        for exe in [
            r#"C:\x\a"b.exe"#,
            "C:\\x\\a\0b.exe",
            "app.exe",
            r"C:\x\run.bat",
            r"C:\x\run.CMD",
        ] {
            let sys = FakeSys::default();
            let err = spawn_with(&sys, Path::new(exe), &[]).expect_err(exe);
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{exe:?}");
            assert!(sys.calls().is_empty(), "{exe:?}: {:?}", sys.calls());
        }
    }

    // --- lo real, leído de vuelta ---

    /// Los SID de una clase de `TOKEN_GROUPS` (p. ej. `TokenRestrictedSids`), en texto.
    fn token_group_sids(token: &OwnedHandle, class: TOKEN_INFORMATION_CLASS) -> Vec<String> {
        let buf = token_info(token, class).expect("GetTokenInformation");
        let groups = buf.as_ptr().cast::<TOKEN_GROUPS>();
        // SAFETY: la llamada tuvo éxito, así que `buf` empieza con un `TOKEN_GROUPS` inicializado.
        let count = unsafe { (*groups).GroupCount } as usize;
        // SAFETY: solo se calcula la dirección del primer elemento de `Groups`, dentro de `buf`.
        let first = unsafe { ptr::addr_of!((*groups).Groups) }.cast::<SID_AND_ATTRIBUTES>();
        (0..count)
            .map(|i| {
                let slot = first.wrapping_add(i);
                // SAFETY: Windows escribió `GroupCount` elementos seguidos dentro de `buf`, y `i < count`.
                let entry = unsafe { ptr::read(slot) };
                sid_to_string(entry.Sid).expect("SID en texto")
            })
            .collect()
    }

    #[test]
    #[ignore = "en Wine 10, `GetTokenInformation(TokenRestrictedSids)` falla con el código 1 (ERROR_INVALID_FUNCTION: clase no implementada); se comprueba en el PC (W-07s)"]
    fn real_restricted_token_has_exactly_the_seven_restricting_sids() {
        let token = RealSys.restricted_token().expect("token restringido");
        let mut found = token_group_sids(&token, TokenRestrictedSids);
        assert_eq!(found.len(), 7, "{found:?}");
        assert!(found.iter().any(|s| s == MARKER_SID), "{found:?}");
        let own = open_own_token(TOKEN_QUERY).expect("token propio");
        let mut expected = restricting_sids(
            &current_user_sid().expect("usuario"),
            &logon_sid(&own).expect("inicio de sesión"),
        )
        .to_vec();
        found.sort();
        expected.sort();
        assert_eq!(found, expected);
    }

    #[test]
    #[ignore = "en Wine 10, `QueryInformationJobObject` devuelve `LimitFlags` = 0 (Basic y Extended) aunque KILL_ON_JOB_CLOSE sí funciona (lo prueba `dropping_the_child_kills_the_child`); se comprueba en el PC (W-07s)"]
    fn real_job_has_kill_on_close_and_no_breakaway() {
        let job = RealSys.create_job().expect("job");
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        let size =
            to_u32(std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>()).expect("u32");
        // SAFETY: `job` es un handle de job con `JOB_OBJECT_QUERY`; `info` mide `size` bytes y vive
        // durante la llamada; la longitud devuelta es opcional (nula).
        let ok = unsafe {
            QueryInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                ptr::from_mut(&mut info).cast::<c_void>(),
                size,
                ptr::null_mut(),
            )
        };
        assert_ne!(
            ok,
            0,
            "QueryInformationJobObject: {}",
            io::Error::last_os_error()
        );
        let flags = info.BasicLimitInformation.LimitFlags;
        assert_ne!(flags & JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, 0, "{flags:#x}");
        let breakaway = JOB_OBJECT_LIMIT_BREAKAWAY_OK | JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK;
        assert_eq!(flags & breakaway, 0, "{flags:#x}");
    }

    /// `%SystemRoot%\System32\cmd.exe`.
    fn cmd_exe() -> PathBuf {
        system_cmd_exe().expect("system_cmd_exe")
    }

    #[test]
    fn system_cmd_exe_is_absolute_and_exists() {
        let cmd = cmd_exe();
        assert!(cmd.is_absolute(), "{cmd:?}");
        assert!(
            cmd.file_name()
                .is_some_and(|n| n.eq_ignore_ascii_case("cmd.exe"))
        );
        assert!(cmd.is_file(), "{cmd:?}");
    }

    #[test]
    fn restricted_spawn_runs_cmd_and_returns_its_exit_code() {
        let args = ["/d", "/c", "exit 7"].map(OsString::from);
        let child = restricted_spawn(&cmd_exe(), &args).expect("restricted_spawn");
        let timeout = Duration::from_secs(30);
        assert_eq!(child.wait(timeout).expect("wait"), 7);
        // Llamarlo otra vez es seguro y da lo mismo.
        assert_eq!(child.wait(timeout).expect("wait 2"), 7);
    }

    #[test]
    fn restricted_spawn_rejects_relative_exe_and_batch_scripts() {
        for exe in ["cmd.exe", r"C:\x\run.bat", r"C:\x\run.CMD"] {
            let err = restricted_spawn(Path::new(exe), &[]).expect_err(exe);
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{exe}");
        }
    }

    #[test]
    fn file_dacl_sddl_rejects_bad_paths_and_missing_files() {
        let err = file_dacl_sddl(Path::new("relativa.txt")).expect_err("relativa");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        let dir = tempfile::tempdir().expect("tempdir");
        assert!(file_dacl_sddl(&dir.path().join("no-existe")).is_err());
        // De una carpeta existente da una DACL no vacía.
        assert!(
            file_dacl_sddl(dir.path())
                .expect("carpeta")
                .starts_with("D:")
        );
    }

    #[test]
    fn dropping_the_child_kills_the_child() {
        // `ping -n 30` dura unos 30 s: tiene que morir mucho antes por soltar el `RestrictedChild`.
        let args = ["/d", "/c", "ping", "-n", "30", "127.0.0.1"].map(OsString::from);
        let child = restricted_spawn(&cmd_exe(), &args).expect("restricted_spawn");
        let err = child
            .wait(Duration::from_millis(300))
            .expect_err("sigue vivo tras 300 ms");
        assert_eq!(err.kind(), io::ErrorKind::TimedOut, "{err}");
        let watcher = child.process.try_clone().expect("duplicar el handle");
        drop(child);
        // SAFETY: `watcher` es un handle abierto con `SYNCHRONIZE` (copia del del proceso).
        let waited = unsafe { WaitForSingleObject(watcher.as_raw_handle(), 15_000) };
        assert_eq!(
            waited, WAIT_OBJECT_0,
            "el proceso sigue vivo tras soltar el hijo"
        );
    }

    // --- W-04c (#31): carpetas conocidas, DLL, administrador, carpetas privadas y D-95 ---
    //
    // FIRMAS que la implementación tiene que ofrecer (todas `pub` salvo `private_dir_sddl`):
    //   pub enum KnownFolder { RoamingAppData, LocalAppData, Documents, Profile }
    //   pub fn known_folder(folder: KnownFolder) -> io::Result<PathBuf>
    //   pub fn harden_dll_search() -> io::Result<()>
    //   pub fn is_elevated() -> io::Result<bool>
    //   fn private_dir_sddl(user_sid: &str) -> String
    //   pub fn create_private_dir(path: &Path) -> io::Result<()>
    //   pub struct AceInfo { pub sid: String, pub allow: bool, pub inherit_only: bool, pub mask: u32 }
    //   pub fn grants_write_to_others(owner: &str, aces: Option<&[AceInfo]>, user_sid: &str)
    //       -> Result<(), String>    // `None` en `aces` = DACL nula
    //   pub fn check_not_writable_by_others(path: &Path) -> io::Result<()>
    //
    // Wine 10 no guarda las DACL de archivos y carpetas (ver `created_file_dacl_is_protected…`):
    // lo que depende de leerlas de vuelta va con `#[ignore]` y se comprueba en el PC (G3-E1).

    const SYSTEM_SID: &str = "S-1-5-18";
    const ADMINS_SID: &str = "S-1-5-32-544";
    const TRUSTED_INSTALLER_SID: &str =
        "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";
    const USERS_SID: &str = "S-1-5-32-545";
    const EVERYONE_SID: &str = "S-1-1-0";
    const OTHER_USER_SID: &str = "S-1-5-21-9-9-9-1002";
    const FILE_ALL_ACCESS: u32 = 0x001F_01FF;
    const READ_AND_EXECUTE: u32 = 0x0012_00A9;
    /// Cada bit que permite escribir o cambiar permisos (D-95): `ADD_FILE`, `ADD_SUBDIRECTORY`,
    /// `WRITE_EA`, `DELETE_CHILD`, `WRITE_ATTRIBUTES`, `DELETE`, `WRITE_DAC`, `WRITE_OWNER`,
    /// `GENERIC_WRITE`, `GENERIC_ALL` y `MAXIMUM_ALLOWED`.
    const WRITE_BITS: [u32; 11] = [
        0x2,
        0x4,
        0x10,
        0x40,
        0x100,
        0x1_0000,
        0x4_0000,
        0x8_0000,
        0x4000_0000,
        0x1000_0000,
        0x0200_0000,
    ];

    fn allow(sid: &str, mask: u32) -> AceInfo {
        AceInfo {
            sid: sid.to_owned(),
            allow: true,
            inherit_only: false,
            mask,
        }
    }

    /// `grants_write_to_others` con el usuario de siempre como dueño.
    fn verdict(aces: &[AceInfo]) -> Result<(), String> {
        grants_write_to_others(USER_SID, Some(aces), USER_SID)
    }

    // known_folder

    #[test]
    fn known_folders_are_absolute_and_distinct() {
        let all = [
            KnownFolder::RoamingAppData,
            KnownFolder::LocalAppData,
            KnownFolder::Documents,
            KnownFolder::Profile,
        ];
        let paths: Vec<PathBuf> = all
            .into_iter()
            .map(|f| known_folder(f).expect("carpeta conocida"))
            .collect();
        for p in &paths {
            assert!(p.is_absolute(), "{p:?}");
            assert!(
                !p.to_string_lossy().starts_with(r"\\?\"),
                "sin prefijo extendido: {p:?}"
            );
        }
        for (i, a) in paths.iter().enumerate() {
            for b in &paths[i + 1..] {
                assert_ne!(
                    a, b,
                    "dos carpetas conocidas distintas dieron la misma ruta"
                );
            }
        }
        // La carpeta personal existe siempre; Documents y las de AppData las crea el primer uso.
        assert!(paths[3].is_dir(), "{:?}", paths[3]);
    }

    // DLL y administrador

    #[test]
    fn harden_dll_search_succeeds_and_can_be_repeated() {
        harden_dll_search().expect("SetDefaultDllDirectories y SetDllDirectoryW");
        harden_dll_search().expect("repetirla no falla");
    }

    /// Wine puede decir que sí: solo se mira que la lectura del token funcione (C8).
    #[test]
    fn is_elevated_reads_the_token() {
        let _elevated: bool = is_elevated().expect("TokenElevation del proceso");
    }

    // D-95: la decisión pura

    #[test]
    fn the_user_system_admins_and_trusted_installer_with_full_control_are_safe() {
        for sid in [USER_SID, SYSTEM_SID, ADMINS_SID, TRUSTED_INSTALLER_SID] {
            assert_eq!(verdict(&[allow(sid, FILE_ALL_ACCESS)]), Ok(()), "{sid}");
        }
        let all = [USER_SID, SYSTEM_SID, ADMINS_SID, TRUSTED_INSTALLER_SID]
            .map(|sid| allow(sid, FILE_ALL_ACCESS));
        assert_eq!(verdict(&all), Ok(()));
    }

    #[test]
    fn users_with_any_write_bit_is_unsafe_and_the_reason_names_the_sid() {
        for bit in WRITE_BITS {
            let why = verdict(&[allow(USERS_SID, bit)])
                .expect_err(&format!("el bit {bit:#x} para Users debe ser inseguro"));
            assert!(why.contains(USERS_SID), "{why}");
        }
    }

    #[test]
    fn everyone_with_generic_all_and_any_other_account_with_write_are_unsafe() {
        assert!(verdict(&[allow(EVERYONE_SID, 0x1000_0000)]).is_err());
        assert!(verdict(&[allow(OTHER_USER_SID, FILE_ALL_ACCESS)]).is_err());
        // Un SID de confianza solo lo es si coincide con el usuario actual, no con cualquier usuario.
        assert!(
            grants_write_to_others(
                OTHER_USER_SID,
                Some(&[allow(USER_SID, FILE_ALL_ACCESS)]),
                OTHER_USER_SID
            )
            .is_err(),
            "otro usuario con escritura sobre lo de {OTHER_USER_SID}"
        );
    }

    #[test]
    fn users_with_only_read_and_execute_is_safe() {
        assert_eq!(verdict(&[allow(USERS_SID, READ_AND_EXECUTE)]), Ok(()));
        assert_eq!(verdict(&[allow(EVERYONE_SID, READ_AND_EXECUTE)]), Ok(()));
    }

    /// Cambió por la G2: antes una ACE solo heredable de `Users` con escritura era segura («no se
    /// aplica al objeto»), pero la heredan los archivos que se crean después (`-wal`, `-shm`,
    /// temporales): ahora es insegura.
    #[test]
    fn an_inherit_only_write_ace_is_unsafe_because_new_children_inherit_it() {
        let ace = AceInfo {
            inherit_only: true,
            ..allow(USERS_SID, FILE_ALL_ACCESS)
        };
        let why = verdict(&[ace]).expect_err("heredable con escritura");
        assert!(why.contains(USERS_SID), "{why}");
    }

    #[test]
    fn an_inherit_only_read_ace_is_safe() {
        let ace = AceInfo {
            inherit_only: true,
            ..allow(USERS_SID, READ_AND_EXECUTE)
        };
        assert_eq!(verdict(&[ace]), Ok(()));
    }

    /// CREATOR OWNER (`S-1-3-0`) solo da algo a quien ya puede crear hijos: sale en casi todas las
    /// carpetas de Windows y no cuenta, pero solo si es heredable.
    #[test]
    fn creator_owner_inherit_only_with_generic_all_is_safe_but_not_when_it_applies_to_the_dir() {
        let heritable = AceInfo {
            inherit_only: true,
            ..allow("S-1-3-0", 0x1000_0000)
        };
        assert_eq!(verdict(std::slice::from_ref(&heritable)), Ok(()));
        let direct = AceInfo {
            inherit_only: false,
            ..heritable
        };
        assert!(verdict(&[direct]).is_err());
    }

    #[test]
    fn deny_aces_are_ignored_and_do_not_cancel_an_allow() {
        let deny = AceInfo {
            allow: false,
            ..allow(USERS_SID, FILE_ALL_ACCESS)
        };
        assert_eq!(verdict(std::slice::from_ref(&deny)), Ok(()));
        assert!(
            verdict(&[deny, allow(USERS_SID, 0x2)]).is_err(),
            "una ACE de denegar no sustituye a revisar las de permitir"
        );
    }

    #[test]
    fn an_owner_outside_the_trusted_list_is_unsafe_even_with_no_ace_for_it() {
        // El dueño tiene `WRITE_DAC` implícito.
        let why = grants_write_to_others(USERS_SID, Some(&[]), USER_SID)
            .expect_err("dueño de fuera de la lista");
        assert!(why.contains(USERS_SID), "{why}");
        for owner in [USER_SID, SYSTEM_SID, ADMINS_SID, TRUSTED_INSTALLER_SID] {
            assert_eq!(grants_write_to_others(owner, Some(&[]), USER_SID), Ok(()));
        }
    }

    #[test]
    fn a_null_dacl_is_unsafe_and_an_empty_one_is_not() {
        assert!(grants_write_to_others(USER_SID, None, USER_SID).is_err());
        assert_eq!(
            grants_write_to_others(USER_SID, Some(&[]), USER_SID),
            Ok(())
        );
    }

    // check_not_writable_by_others y create_private_dir

    #[test]
    fn check_not_writable_by_others_rejects_relative_and_missing_paths() {
        let err = check_not_writable_by_others(Path::new("relativa")).expect_err("relativa");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        let dir = tempfile::tempdir().expect("tempdir");
        assert!(check_not_writable_by_others(&dir.path().join("no-existe")).is_err());
    }

    #[test]
    fn private_dir_sddl_is_exactly_the_expected_text() {
        assert_eq!(
            private_dir_sddl("S-1-5-21-1-2-3-1001"),
            format!(
                "D:P(D;OICI;FA;;;{MARKER_SID})(A;OICI;FA;;;S-1-5-21-1-2-3-1001)(A;OICI;FA;;;SY)"
            )
        );
    }

    #[test]
    fn create_private_dir_creates_it_and_accepts_a_second_call() {
        let dir = tempfile::tempdir().expect("tempdir");
        let target = dir.path().join("Dayana");
        create_private_dir(&target).expect("crear");
        assert!(target.is_dir());
        // Si ya existe no se toca su DACL: solo se comprueba (C1).
        create_private_dir(&target).expect("la segunda vez, sobre la misma carpeta");
    }

    #[test]
    fn create_private_dir_fails_on_a_missing_parent_a_relative_path_and_a_nul() {
        let dir = tempfile::tempdir().expect("tempdir");
        let orphan = dir.path().join("falta").join("Dayana");
        assert!(create_private_dir(&orphan).is_err());
        assert!(!orphan.exists() && !dir.path().join("falta").exists());
        let rel = create_private_dir(Path::new("relativa")).expect_err("relativa");
        assert_eq!(rel.kind(), io::ErrorKind::InvalidInput);
        let nul = create_private_dir(&dir.path().join("a\0b")).expect_err("NUL");
        assert_eq!(nul.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn create_private_dir_over_a_regular_file_is_err_and_leaves_the_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("Dayana");
        std::fs::write(&file, b"x").expect("write");
        assert!(create_private_dir(&file).is_err());
        assert!(file.is_file(), "el archivo sigue ahí");
    }

    #[test]
    #[ignore = "Wine 10 no guarda la DACL de las carpetas: devuelve una sintetizada, sin `P` ni la denegación; se comprueba en el PC (G3-E1)"]
    fn created_dir_dacl_is_protected_and_denies_the_marker_with_inheritance() {
        let dir = tempfile::tempdir().expect("tempdir");
        let target = dir.path().join("Dayana");
        create_private_dir(&target).expect("crear");
        let sddl = file_dacl_sddl(&target).expect("leer la DACL");
        assert!(sddl.starts_with("D:P"), "DACL no protegida: {sddl}");
        let first = format!("(D;OICI;FA;;;{MARKER_SID})");
        assert!(sddl[3..].starts_with(&first), "primera ACE: {sddl}");
    }

    #[test]
    #[ignore = "Wine 10 no guarda ni hereda DACL; se comprueba en el PC (G3-E1)"]
    fn a_file_created_inside_inherits_the_marker_deny() {
        let dir = tempfile::tempdir().expect("tempdir");
        let target = dir.path().join("Dayana");
        create_private_dir(&target).expect("crear");
        // Un archivo normal, no `create_private_file`: la ACE `D` tiene que llegarle por herencia.
        let inner = target.join("dentro.txt");
        std::fs::write(&inner, b"x").expect("write");
        let sddl = file_dacl_sddl(&inner).expect("leer la DACL");
        assert!(
            sddl.contains(&format!("(D;ID;FA;;;{MARKER_SID})")),
            "no heredó la ACE D del marcador: {sddl}"
        );
    }

    #[test]
    #[ignore = "Wine 10 no guarda las DACL y no tiene `icacls`; se comprueba en el PC (G3-E1)"]
    // Prueba sin reaper y sin efectos fuera del tempdir.
    #[allow(clippy::disallowed_methods)]
    fn a_dir_that_users_can_write_is_refused_and_a_fresh_private_one_is_not() {
        let dir = tempfile::tempdir().expect("tempdir");
        let target = dir.path().join("Dayana");
        create_private_dir(&target).expect("crear");
        check_not_writable_by_others(&target).expect("recién creada es segura");

        let open = dir.path().join("abierta");
        std::fs::create_dir(&open).expect("mkdir");
        let status = std::process::Command::new("icacls")
            .arg(&open)
            .args(["/grant", "*S-1-5-32-545:(OI)(CI)F"])
            .status()
            .expect("icacls");
        assert!(status.success(), "icacls falló");
        let err = check_not_writable_by_others(&open).expect_err("Users con control total");
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied, "{err}");
        // La carpeta existente no se «arregla»: se rechaza sin tocarla (C1).
        let err = create_private_dir(&open).expect_err("existe y es insegura");
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied, "{err}");
    }

    #[test]
    #[ignore = "en Wine 10, `cmd /C mklink /J` no crea la unión; se comprueba en el PC (G3-E1)"]
    // Prueba sin reaper y sin efectos fuera del tempdir.
    #[allow(clippy::disallowed_methods)]
    fn create_private_dir_refuses_an_existing_junction() {
        let dir = tempfile::tempdir().expect("tempdir");
        let real = dir.path().join("real");
        std::fs::create_dir(&real).expect("mkdir");
        let link = dir.path().join("Dayana");
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&real)
            .status()
            .expect("cmd");
        assert!(status.success(), "mklink /J falló");
        assert!(
            create_private_dir(&link).is_err(),
            "un punto de reanálisis no vale"
        );
    }

    // W-09a (2a): dueño por handle, D-95 por handle y versión del recurso.
    // Para la GREEN: `GetFileVersionInfoSizeW` y `GetFileVersionInfoW` son de tamaño variable (doble
    // llamada documentada), pero `VerQueryValueW("\\")` debe devolver una longitud >= `size_of::<VS_FIXEDFILEINFO>()`
    // (Wine no es Windows: se comprueba la longitud, no solo el puntero).

    const GOOD_SIG: u32 = 0xFEEF_04BD;

    #[test]
    fn fixed_file_version_reads_the_four_words_when_the_signature_is_good() {
        // 1.21 en ms; compilación 2 y privada 3 en ls.
        assert_eq!(
            fixed_file_version(GOOD_SIG, 0x0001_0015, 0x0002_0003),
            Some([1, 21, 2, 3])
        );
        assert_eq!(
            fixed_file_version(GOOD_SIG, 0xFFFF_FFFF, 0),
            Some([0xFFFF, 0xFFFF, 0, 0])
        );
    }

    #[test]
    fn fixed_file_version_rejects_a_bad_signature() {
        for sig in [0, GOOD_SIG ^ 1, u32::MAX] {
            assert_eq!(fixed_file_version(sig, 0x0001_0015, 0), None, "{sig:#x}");
        }
    }

    #[test]
    fn file_version_of_a_file_without_a_version_resource_is_an_error_about_the_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let f = dir.path().join("x.dll");
        std::fs::write(&f, b"x").expect("write");
        let err = file_version(&f).expect_err("«x» no tiene recurso de versión");
        // `Unsupported` es el esqueleto: el error tiene que venir de leer el archivo.
        assert_ne!(err.kind(), io::ErrorKind::Unsupported, "{err}");
        assert!(file_version(&dir.path().join("no-existe.dll")).is_err());
        assert_ne!(
            file_version(&dir.path().join("no-existe.dll"))
                .expect_err("no existe")
                .kind(),
            io::ErrorKind::Unsupported
        );
    }

    #[test]
    #[ignore = "PC real: lee el recurso de versión de kernel32.dll; en Wine lo decide la DLL falsa"]
    fn file_version_of_kernel32_has_a_major_of_at_least_6() {
        let v = file_version(Path::new(r"C:\Windows\System32\kernel32.dll")).expect("versión");
        assert!(v[0] >= 6, "{v:?}");
    }

    #[test]
    fn file_owner_sid_of_a_fresh_temp_file_is_the_user_or_the_admins_when_elevated() {
        let dir = tempfile::tempdir().expect("tempdir");
        let f = dir.path().join("x.txt");
        std::fs::write(&f, b"x").expect("write");
        let file = File::open(&f).expect("open");
        let owner = file_owner_sid(&file).expect("dueño del handle");
        // Elevado, Windows pone de dueño a Administradores; sin elevar, al usuario.
        let expected = if is_elevated().expect("elevación") {
            ADMINS_SID.to_owned()
        } else {
            current_user_sid().expect("usuario")
        };
        assert_eq!(owner, expected);
    }

    #[test]
    fn file_owner_sid_does_not_depend_on_the_path_after_opening() {
        // El dueño sale del handle: renombrar el archivo abierto no lo cambia.
        let dir = tempfile::tempdir().expect("tempdir");
        let f = dir.path().join("a.txt");
        std::fs::write(&f, b"x").expect("write");
        let file = File::open(&f).expect("open");
        let before = file_owner_sid(&file).expect("antes");
        std::fs::rename(&f, dir.path().join("b.txt")).expect("renombrar");
        assert_eq!(file_owner_sid(&file).expect("después"), before);
    }

    #[test]
    fn check_file_not_writable_by_others_accepts_a_fresh_temp_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let f = dir.path().join("x.txt");
        std::fs::write(&f, b"x").expect("write");
        let file = File::open(&f).expect("open");
        check_file_not_writable_by_others(&file).expect("un temporal propio es seguro");
    }

    #[test]
    #[ignore = "PC real: Wine 10 no guarda las DACL y no tiene `icacls`; solo sobre un temporal propio"]
    // Prueba sin reaper y sin efectos fuera del tempdir.
    #[allow(clippy::disallowed_methods)]
    fn check_file_not_writable_by_others_refuses_a_file_that_users_can_write() {
        let dir = tempfile::tempdir().expect("tempdir");
        let f = dir.path().join("abierto.txt");
        std::fs::write(&f, b"x").expect("write");
        let status = std::process::Command::new("icacls")
            .arg(&f)
            .args(["/grant", "*S-1-5-32-545:F"])
            .status()
            .expect("icacls");
        assert!(status.success(), "icacls falló");
        let file = File::open(&f).expect("open");
        let err = check_file_not_writable_by_others(&file).expect_err("Users con control total");
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied, "{err}");
    }

    #[test]
    #[ignore = "PC real: solo lectura sobre una DLL de System32"]
    fn check_file_not_writable_by_others_accepts_a_system32_dll() {
        let file = File::open(r"C:\Windows\System32\kernel32.dll").expect("abrir kernel32");
        check_file_not_writable_by_others(&file).expect("System32 no es escribible por otros");
    }
}

// Al final: `dayana-common/tests/win32_token_elevation.rs` toma como producción lo anterior al primer `#[cfg(test)]`.
#[cfg(test)]
mod pipe_tests;
