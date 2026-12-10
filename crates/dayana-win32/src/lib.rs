//! Único crate con `unsafe` (ADR-72): DPAPI, DACL al crear, `final_path` y comprobación de la tubería.
//! Solo expone funciones seguras. Vacío fuera de Windows.
#![cfg(windows)]
#![allow(unsafe_code)]
#![deny(
    unsafe_op_in_unsafe_fn,
    clippy::undocumented_unsafe_blocks,
    clippy::multiple_unsafe_ops_per_block
)]

pub mod appearance;
pub mod audio;
pub mod authenticode;
pub mod capture;
mod com;
pub mod console;
pub mod elevate;
pub mod input_guard;
pub mod media;
pub mod notify;
mod pipe;
pub mod power;
pub mod process;
pub mod session_lock;
pub mod synthetic_input;
pub mod wallpaper;
pub mod window_list;
pub mod window_style;
pub mod work_area;

pub use com::{com_code_error, com_code_of, keep_mta_alive};
pub use pipe::{
    Child, create_pipe_pool, disconnect_pipe, nonce_pipe, pipe_dacl_sddl, pipe_server_sddl,
    process_creation_time, process_id, same_image, spawn_child,
};

use std::ffi::{OsStr, OsString, c_void};
use std::fs::File;
use std::io::{self, Read, Write};
use std::mem::offset_of;
use std::ops::ControlFlow;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::MetadataExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, IntoRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::net::windows::named_pipe::{NamedPipeClient, NamedPipeServer};
use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows_sys::Wdk::Storage::FileSystem::{
    FILE_CREATE, FILE_DIRECTORY_FILE, FILE_NON_DIRECTORY_FILE, FILE_OPEN, FILE_OPEN_REPARSE_POINT,
    FILE_OVERWRITE_IF, FILE_SYNCHRONOUS_IO_NONALERT, FileFsDeviceInformation,
    FileRenameInformation, NtCreateFile, NtQueryVolumeInformationFile, NtSetInformationFile,
};
use windows_sys::Wdk::System::SystemServices::{FILE_FS_DEVICE_INFORMATION, FILE_REMOTE_DEVICE};
use windows_sys::Win32::Foundation::{
    ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_PARAMETER, ERROR_NO_MORE_FILES, GENERIC_ALL,
    GENERIC_READ, GENERIC_WRITE, GetLastError, HANDLE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE,
    LocalFree, SetHandleInformation, WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Foundation::{
    OBJ_CASE_INSENSITIVE, RtlNtStatusToDosError, STATUS_FILE_IS_A_DIRECTORY, UNICODE_STRING,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSecurityDescriptorToStringSecurityDescriptorW, ConvertSidToStringSidW,
    ConvertStringSecurityDescriptorToSecurityDescriptorW, ConvertStringSidToSidW, GetSecurityInfo,
    SDDL_REVISION_1, SE_FILE_OBJECT, SE_KERNEL_OBJECT, SE_OBJECT_TYPE, SE_WINDOW_OBJECT,
    SetSecurityInfo,
};
use windows_sys::Win32::Security::Cryptography::{
    BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom, CRYPT_INTEGER_BLOB,
    CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};
use windows_sys::Win32::Security::{
    ACE_HEADER, ACL, AddAccessAllowedAce, AddAccessDeniedAce, AddAce, CreateRestrictedToken,
    DACL_SECURITY_INFORMATION, DISABLE_MAX_PRIVILEGE, GetAce, GetLengthSid,
    GetSecurityDescriptorDacl, GetTokenInformation, INHERIT_ONLY_ACE, InitializeAcl, IsValidSid,
    OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES,
    SID_AND_ATTRIBUTES, SetTokenInformation, TOKEN_ADJUST_DEFAULT, TOKEN_ASSIGN_PRIMARY,
    TOKEN_DEFAULT_DACL, TOKEN_DUPLICATE, TOKEN_ELEVATION, TOKEN_GROUPS, TOKEN_INFORMATION_CLASS,
    TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TOKEN_USER, TokenDefaultDacl, TokenElevation,
    TokenIntegrityLevel, TokenLogonSid, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, CREATE_NEW, CreateDirectoryW, CreateFileW,
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OVERLAPPED, FILE_FULL_DIR_INFO, FILE_NAME_NORMALIZED,
    FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TYPE_DISK,
    FILE_TYPE_PIPE, FILE_TYPE_UNKNOWN, FileFullDirectoryInfo, FileFullDirectoryRestartInfo,
    GetFileInformationByHandle, GetFileInformationByHandleEx, GetFileType, GetFileVersionInfoSizeW,
    GetFileVersionInfoW, GetFinalPathNameByHandleW, MOVEFILE_REPLACE_EXISTING,
    MOVEFILE_WRITE_THROUGH, MoveFileExW, OPEN_EXISTING, READ_CONTROL, SECURITY_IDENTIFICATION,
    SECURITY_SQOS_PRESENT, VOLUME_NAME_DOS, VS_FIXEDFILEINFO, VerQueryValueW, WRITE_DAC,
};
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_ADD_FILE, FILE_ADD_SUBDIRECTORY, FILE_ATTRIBUTE_TAG_INFO, FILE_DISPOSITION_INFO,
    FILE_LIST_DIRECTORY, FILE_RENAME_INFO, FILE_TRAVERSE, FileAttributeTagInfo,
    FileDispositionInfo, SYNCHRONIZE, SetFileInformationByHandle,
};
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
};
use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
    JOB_OBJECT_LIMIT_JOB_MEMORY, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOB_OBJECT_UILIMIT_DESKTOP,
    JOB_OBJECT_UILIMIT_DISPLAYSETTINGS, JOB_OBJECT_UILIMIT_EXITWINDOWS,
    JOB_OBJECT_UILIMIT_GLOBALATOMS, JOB_OBJECT_UILIMIT_HANDLES, JOB_OBJECT_UILIMIT_READCLIPBOARD,
    JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS, JOB_OBJECT_UILIMIT_WRITECLIPBOARD,
    JOBOBJECT_BASIC_UI_RESTRICTIONS, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectBasicUIRestrictions, JobObjectExtendedLimitInformation, SetInformationJobObject,
    TerminateJobObject,
};
use windows_sys::Win32::System::LibraryLoader::{
    LOAD_LIBRARY_SEARCH_APPLICATION_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories,
    SetDllDirectoryW,
};
use windows_sys::Win32::System::Pipes::{
    CreatePipe, GetNamedPipeClientProcessId, GetNamedPipeServerProcessId,
};
use windows_sys::Win32::System::StationsAndDesktops::{
    CloseDesktop, CloseWindowStation, CreateDesktopW, CreateWindowStationW,
    GetProcessWindowStation, GetUserObjectInformationW, OpenDesktopW, OpenWindowStationW,
    SetProcessWindowStation, UOI_NAME,
};
use windows_sys::Win32::System::SystemInformation::{
    GetSystemDirectoryW, GlobalMemoryStatusEx, MEMORYSTATUSEX,
};
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessAsUserW,
    DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetCurrentProcess,
    GetCurrentProcessId, GetCurrentThreadId, GetExitCodeProcess, INFINITE,
    InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST, OpenProcess, OpenProcessToken,
    OpenThread, PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROCESS_ALL_ACCESS, PROCESS_INFORMATION,
    PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
    QueryFullProcessImageNameW, ResumeThread, STARTF_USESTDHANDLES, STARTUPINFOEXW, STARTUPINFOW,
    THREAD_ALL_ACCESS, TerminateProcess, UpdateProcThreadAttribute, WaitForSingleObject,
};
use windows_sys::Win32::UI::Shell::{
    FOLDERID_CommonPrograms, FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads,
    FOLDERID_LocalAppData, FOLDERID_Music, FOLDERID_Pictures, FOLDERID_Profile,
    FOLDERID_ProgramData, FOLDERID_ProgramFiles, FOLDERID_Programs, FOLDERID_RoamingAppData,
    FOLDERID_Videos, KF_FLAG_DEFAULT, SHGetKnownFolderPath,
};

mod bt;
mod radio;
mod wlan;

pub use bt::{BtDevice, bt_connect, bt_devices, bt_disconnect};
pub use radio::{HARDWARE_OFF, RadioKind, radio_set, radio_state};
pub use wlan::{WifiNetwork, wifi_connect, wifi_list};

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
fn final_of(file: &impl AsRawHandle) -> io::Result<PathBuf> {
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

/// `path` empieza por dos barras (UNC o prefijo `\\?\`): `\/srv\x` y `/\srv\x` también, porque Win32
/// trata las dos barras igual. Abrirla conecta por SMB y filtra NTLM.
fn is_unc(path: &Path) -> bool {
    path.to_string_lossy().replace('/', r"\").starts_with(r"\\")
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
    if is_unc(path) {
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

/// Cifras hexadecimales minúsculas, dos por byte.
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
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
    let mut name = hex(&random_bytes::<16>()?);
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
    check_file_name(name)?;
    create_new_file(dir.join(name), &private_file_sddl(&current_user_sid()?), 0)
}

/// Igual que [`create_private_file_named`] pero se abre con `FILE_SHARE_READ` (sin WRITE ni DELETE):
/// otro handle puede LEER el archivo mientras este `File` viva, pero nadie lo escribe, renombra ni
/// borra hasta soltarlo. Lo usa el `.md` de Meet (#140). La DACL privada es la misma.
pub fn create_private_file_shared_read(dir: &Path, name: &str) -> io::Result<(File, PathBuf)> {
    check_file_name(name)?;
    create_new_file(
        dir.join(name),
        &private_file_sddl(&current_user_sid()?),
        FILE_SHARE_READ,
    )
}

/// `name` es un único componente normal; si no, `InvalidInput`.
fn check_file_name(name: &str) -> io::Result<()> {
    if name.is_empty()
        || name.contains(['\\', '/'])
        || Path::new(name).file_name() != Some(OsStr::new(name))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "el nombre debe ser un único componente de archivo",
        ));
    }
    Ok(())
}

/// SDDL (N1, ADR-67) de la entrada temporal de un hijo con barrera: el marcador solo la lee. La
/// denegación de escritura va primero; sin ella, el SID del usuario de la lista restringida le dejaría
/// escribir.
fn child_input_file_sddl(user_sid: &str) -> String {
    format!("D:P(D;;0x000D0156;;;{MARKER_SID})(A;;FR;;;{MARKER_SID})(A;;FA;;;{user_sid})(A;;;;;OW)")
}

/// SDDL de la carpeta de esa entrada: el marcador solo la atraviesa (`0x001200A0` = `FILE_TRAVERSE`,
/// `FILE_READ_ATTRIBUTES`, `READ_CONTROL` y `SYNCHRONIZE`); ni la lista ni escribe, borra o cambia su
/// DACL (`0x000D0157`: la máscara de N1 más `FILE_LIST_DIRECTORY`).
fn child_input_dir_sddl(user_sid: &str) -> String {
    format!(
        "D:P(D;;0x000D0157;;;{MARKER_SID})(A;;0x001200A0;;;{MARKER_SID})(A;OICI;FA;;;{user_sid})(A;OICI;FA;;;SY)(A;OICI;RC;;;OW)"
    )
}

/// Crea `<parent>\<aleatorio>` para la entrada de un hijo con barrera, con [`child_input_dir_sddl`]
/// puesta al crear. `parent` debe existir (no se crea) y la carpeta nueva no (`AlreadyExists`).
pub fn create_child_input_dir(parent: &Path) -> io::Result<PathBuf> {
    check_input_path(parent)?;
    let path = parent.join(hex(&random_bytes::<16>()?));
    create_new_dir(&path, &child_input_dir_sddl(&current_user_sid()?))?;
    Ok(path)
}

/// Crea `<dir>\<name>` con `CREATE_NEW` y [`child_input_file_sddl`]: la entrada que el hijo solo lee.
/// Se abre sin compartir: hay que soltar el `File` antes de lanzar al hijo.
pub fn create_child_input_file(dir: &Path, name: &str) -> io::Result<(File, PathBuf)> {
    check_file_name(name)?;
    create_new_file(
        dir.join(name),
        &child_input_file_sddl(&current_user_sid()?),
        0,
    )
}

/// `CREATE_NEW` de `path` (validado aquí) con la DACL `sddl` puesta al crear y el modo de
/// compartición `share` (`0` = sin compartir).
fn create_new_file(path: PathBuf, sddl: &str, share: u32) -> io::Result<(File, PathBuf)> {
    check_input_path(&path)?;
    let wide_path = to_wide(path.as_os_str())?;
    let sd = sddl_to_descriptor(sddl)?;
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
            share,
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
    /// `%ProgramData%` (W-07b T3: la política de rutas la necesita resuelta por el shell, no por el entorno).
    ProgramData,
    /// `%ProgramFiles%` (W-07b T3: el PATH del sistema incluye `Git\cmd`).
    ProgramFiles,
    /// Las del usuario que se le dicen al modelo (#130), estén donde estén (p. ej. en OneDrive).
    Desktop,
    Downloads,
    Pictures,
    Music,
    Videos,
    /// El menú Inicio del usuario (`...\Start Menu\Programs`; P2-T2, #123).
    Programs,
    /// El menú Inicio de todos los usuarios (`%ProgramData%\...\Start Menu\Programs`; P2-T2).
    CommonPrograms,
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
        KnownFolder::ProgramData => FOLDERID_ProgramData,
        KnownFolder::ProgramFiles => FOLDERID_ProgramFiles,
        KnownFolder::Desktop => FOLDERID_Desktop,
        KnownFolder::Downloads => FOLDERID_Downloads,
        KnownFolder::Pictures => FOLDERID_Pictures,
        KnownFolder::Music => FOLDERID_Music,
        KnownFolder::Videos => FOLDERID_Videos,
        KnownFolder::Programs => FOLDERID_Programs,
        KnownFolder::CommonPrograms => FOLDERID_CommonPrograms,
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

/// Se engancha a la consola de quien lanzó el proceso (`AttachConsole(ATTACH_PARENT_PROCESS)`, ADR-77):
/// los modos de consola de un exe del subsistema GUI no tienen la suya y necesitan esta. Falla si no
/// hay consola padre (doble clic, `Run`): esa ausencia es normal y quien llama decide qué hacer.
/// `AttachConsole` conserva los manejadores de entrada/salida ya redirigidos y rellena los que están a
/// nulo con los de la consola recién enganchada: no hay que reasignarlos a mano.
pub fn attach_parent_console() -> io::Result<()> {
    // SAFETY: `AttachConsole` no toma punteros; `ATTACH_PARENT_PROCESS` es la constante que pide la
    // consola del proceso padre. El valor devuelto es el resultado de la llamada.
    let ok = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
    if ok == 0 {
        return Err(last_error("AttachConsole"));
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
/// lo que se cree dentro también deniegue al marcador. La `(A;OICI;RC;;;OW)` (#78) deja al dueño
/// implícito solo con READ_CONTROL (sin WRITE_DAC): el token restringido lleva el SID del usuario entre
/// los restrictivos y, sin ella, el dueño conserva WRITE_DAC (MS-DTYP 2.5.3.2). Va con `RC` porque .NET
/// descarta las ACE de máscara 0 y `install.ps1` pone la misma cadena con `Set-Acl`.
fn private_dir_sddl(user_sid: &str) -> String {
    format!("D:P(D;OICI;FA;;;{MARKER_SID})(A;OICI;FA;;;{user_sid})(A;OICI;FA;;;SY)(A;OICI;RC;;;OW)")
}

/// Crea la carpeta (el padre debe existir) con la DACL privada al crear. Si ya existe NO se toca su
/// DACL: debe ser una carpeta real, no un enlace ni una unión, y pasar `check_not_writable_by_others`
/// (C1, D-95); si no, `Err`. `path` pasa por `check_input_path`.
/// Una carpeta creada antes del #78 no se toca aquí: la corrige `install.ps1` (pone la DACL completa).
pub fn create_private_dir(path: &Path) -> io::Result<()> {
    check_input_path(path)?;
    let Err(err) = create_new_dir(path, &private_dir_sddl(&current_user_sid()?)) else {
        return Ok(());
    };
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

/// `CreateDirectoryW` de `path` (validado aquí) con la DACL `sddl` puesta al crear.
fn create_new_dir(path: &Path, sddl: &str) -> io::Result<()> {
    check_input_path(path)?;
    let wide = to_wide(path.as_os_str())?;
    let sd = sddl_to_descriptor(sddl)?;
    let attrs = SECURITY_ATTRIBUTES {
        nLength: to_u32(std::mem::size_of::<SECURITY_ATTRIBUTES>())?,
        lpSecurityDescriptor: sd.0,
        bInheritHandle: 0,
    };
    // SAFETY: `wide` termina en NUL; `attrs` y el descriptor al que apunta viven durante la llamada.
    // La DACL se aplica al crear.
    let ok = unsafe { CreateDirectoryW(wide.as_ptr(), &attrs) };
    if ok == 0 {
        return Err(last_error("CreateDirectoryW"));
    }
    Ok(())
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

/// Todas las ACE de `dacl`. `None` si la DACL es nula. `dacl` es nula o una ACL válida que vive durante
/// la llamada (la de un descriptor de seguridad o de un token que sigue vivo).
fn read_aces(dacl: *const ACL) -> io::Result<Option<Vec<AceInfo>>> {
    if dacl.is_null() {
        return Ok(None);
    }
    // SAFETY: `dacl` no es nulo y, por el contrato, es una ACL válida y viva.
    let count = unsafe { (*dacl).AceCount };
    (0..u32::from(count))
        .map(|i| read_ace(dacl, i))
        .collect::<io::Result<Vec<_>>>()
        .map(Some)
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
    let aces = read_aces(dacl)?;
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

/// `FILE_FS_DEVICE_INFORMATION::Characteristics`: el volumen del handle es de red u otro dispositivo remoto.
pub(crate) fn is_remote_device(characteristics: u32) -> bool {
    characteristics & FILE_REMOTE_DEVICE != 0
}

/// Comprueba, sobre el handle ya abierto, que el archivo no vive en un volumen remoto (`FILE_REMOTE_DEVICE`).
pub fn check_local_volume(file: &File) -> io::Result<()> {
    // shortcut: solo mira el volumen del archivo; las carpetas superiores y las uniones intermedias siguen
    // aceptadas (decisión de #79, opción c); carpetas superiores y VSMB: riesgo aceptado (#79), mejorar
    // solo si cambia el modelo de amenaza.
    let mut iosb = IO_STATUS_BLOCK::default();
    let mut info = FILE_FS_DEVICE_INFORMATION::default();
    // SAFETY: `file` tiene un handle válido; `iosb` e `info` son propios y del tamaño que se indica.
    let status = unsafe {
        NtQueryVolumeInformationFile(
            file.as_raw_handle(),
            &mut iosb,
            (&raw mut info).cast(),
            to_u32(std::mem::size_of::<FILE_FS_DEVICE_INFORMATION>())?,
            FileFsDeviceInformation,
        )
    };
    if status < 0 {
        // SAFETY: solo traduce un número NTSTATUS.
        let code = unsafe { RtlNtStatusToDosError(status) };
        let err = io::Error::from_raw_os_error(code.cast_signed());
        return Err(with_api("NtQueryVolumeInformationFile", err));
    }
    if is_remote_device(info.Characteristics) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "el archivo está en un volumen remoto",
        ));
    }
    Ok(())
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
    tracing::info!(pid, "tubería: PID del cliente leído");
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

    let image = process_image(&process)?;
    Ok((process, image))
}

/// La ruta Win32 del exe de un proceso abierto con `PROCESS_QUERY_LIMITED_INFORMATION`.
fn process_image(process: &OwnedHandle) -> io::Result<PathBuf> {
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
    Ok(PathBuf::from(OsString::from_wide(&buf)))
}

// --- Barrera de `run_command` (W-07s, ADR-67): token restringido + job, con fallo cerrado ---

/// Mismo tipo de error con el nombre de la API por delante, para diagnosticar en el PC. Conserva el
/// `ErrorKind`; el código del SO queda en el texto (`(os error N)`), no en `raw_os_error`.
// shortcut: el código del SO queda en el texto y en el ErrorKind, pero raw_os_error() da None; si W-07b necesita el código numérico, envolver el original como source
fn with_api(api: &str, err: io::Error) -> io::Error {
    io::Error::new(err.kind(), format!("{api}: {err}"))
}

/// Copia de `dayana_common::is_control_or_bidi` (`crates/dayana-common/src/lib.rs`): aquí no se puede
/// importar, porque `dayana-common` depende de este crate. Es lo que no debe llegar a una terminal ni
/// a un texto que se aprueba (SSID y nombres Bluetooth vienen del aire).
pub(crate) fn is_control_or_bidi(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{202A}'..='\u{202E}'
                | '\u{2066}'..='\u{2069}'
                | '\u{200E}'
                | '\u{200F}'
                | '\u{061C}'
                | '\u{2028}'
                | '\u{2029}'
        )
}

/// El último error de Win32 con el nombre de la API. Hay que llamarla justo después de la llamada.
fn last_error(api: &str) -> io::Error {
    with_api(api, io::Error::last_os_error())
}

/// Bytes de una tanda de [`list_dir`]: caben cientos de entradas y de sobra la del nombre más largo.
const DIR_BUF: usize = 16 * 1024;

/// El búfer de una tanda; el sistema exige que esté alineado a 8.
#[repr(C, align(8))]
struct DirBuf([u8; DIR_BUF]);

/// Una entrada de una carpeta, tal como la da el sistema (`FILE_FULL_DIR_INFO`). Se ordena por nombre.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct DirEntry {
    pub name: OsString,
    pub attributes: u32,
    /// La etiqueta del punto de reanálisis (el sistema la da en `EaSize`); 0 si no lo es.
    pub reparse_tag: u32,
    pub size: i64,
}

impl DirEntry {
    pub fn is_dir(&self) -> bool {
        self.attributes & FILE_ATTRIBUTE_DIRECTORY != 0
    }

    /// Un enlace simbólico o una unión.
    pub fn is_link(&self) -> bool {
        is_name_surrogate(self.attributes, self.reparse_tag)
    }
}

/// Un punto de reanálisis cuya etiqueta lleva el bit *name surrogate* (`IsReparseTagNameSurrogate`):
/// un enlace o una unión. Los demás (OneDrive…) son el propio archivo o carpeta.
fn is_name_surrogate(attributes: u32, reparse_tag: u32) -> bool {
    const NAME_SURROGATE: u32 = 0x2000_0000;
    attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 && reparse_tag & NAME_SURROGATE != 0
}

/// Recorre las entradas de la carpeta abierta en `dir` (sin `.` ni `..`), desde el principio, hasta
/// que acaben o `visit` diga `Break`. Lee de ese *handle*: nunca vuelve a abrir por la ruta (TOCTOU).
/// Un *handle* que no es de una carpeta es un error.
pub fn list_dir(dir: &File, mut visit: impl FnMut(DirEntry) -> ControlFlow<()>) -> io::Result<()> {
    let mut buf = Box::new(DirBuf([0; DIR_BUF]));
    let cap = to_u32(DIR_BUF)?;
    let mut class = FileFullDirectoryRestartInfo;
    loop {
        // SAFETY: `dir` es un handle abierto; `buf` tiene `cap` bytes escribibles, alineados a 8, y
        // vive durante la llamada.
        let ok = unsafe {
            GetFileInformationByHandleEx(dir.as_raw_handle(), class, buf.0.as_mut_ptr().cast(), cap)
        };
        if ok == 0 {
            // El código se mira antes de envolver el error: `with_api` lo pierde.
            let err = io::Error::last_os_error();
            return if err.raw_os_error() == Some(ERROR_NO_MORE_FILES.cast_signed()) {
                Ok(())
            } else {
                Err(with_api("GetFileInformationByHandleEx", err))
            };
        }
        class = FileFullDirectoryInfo;
        if parse_dir_batch(&buf.0, &mut visit)?.is_break() {
            return Ok(());
        }
    }
}

fn bad_batch(what: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("la carpeta dio una tanda mal formada: {what}"),
    )
}

/// Los `N` bytes de `entry` desde `at`.
fn field<const N: usize>(entry: &[u8], at: usize) -> io::Result<[u8; N]> {
    entry
        .get(at..)
        .and_then(<[u8]>::first_chunk)
        .copied()
        .ok_or_else(|| bad_batch("cabecera cortada"))
}

/// Recorre una tanda de `FILE_FULL_DIR_INFO` encadenadas por `NextEntryOffset`, comprobando cada
/// salto y cada longitud contra el búfer.
fn parse_dir_batch(
    buf: &[u8],
    visit: &mut impl FnMut(DirEntry) -> ControlFlow<()>,
) -> io::Result<ControlFlow<()>> {
    const NAME: usize = offset_of!(FILE_FULL_DIR_INFO, FileName);
    let mut entry = buf;
    loop {
        let word = |at| field(entry, at).map(u32::from_le_bytes);
        let next = word(offset_of!(FILE_FULL_DIR_INFO, NextEntryOffset))? as usize;
        let len = word(offset_of!(FILE_FULL_DIR_INFO, FileNameLength))? as usize;
        let attributes = word(offset_of!(FILE_FULL_DIR_INFO, FileAttributes))?;
        let ea = word(offset_of!(FILE_FULL_DIR_INFO, EaSize))?;
        let size = i64::from_le_bytes(field(entry, offset_of!(FILE_FULL_DIR_INFO, EndOfFile))?);
        if len == 0 || !len.is_multiple_of(2) {
            return Err(bad_batch("longitud de nombre no válida"));
        }
        let end = NAME
            .checked_add(len)
            .ok_or_else(|| bad_batch("nombre fuera del búfer"))?;
        let name = entry
            .get(NAME..end)
            .ok_or_else(|| bad_batch("nombre fuera del búfer"))?;
        // La siguiente va detrás de esta, alineada a 8 y dentro del búfer: así siempre se avanza.
        if next != 0 && (next < end || !next.is_multiple_of(8) || next >= entry.len()) {
            return Err(bad_batch("salto no válido"));
        }
        let wide: Vec<u16> = name
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes(*pair))
            .collect();
        const DOT: u16 = b'.' as u16;
        if !matches!(wide.as_slice(), [DOT] | [DOT, DOT]) {
            let reparse = attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0;
            let flow = visit(DirEntry {
                name: OsString::from_wide(&wide),
                attributes,
                reparse_tag: if reparse { ea } else { 0 },
                size,
            });
            if flow.is_break() {
                return Ok(flow);
            }
        }
        if next == 0 {
            return Ok(ControlFlow::Continue(()));
        }
        entry = &entry[next..];
    }
}

/// Todo compartido: lo que se abre relativo a una carpeta no impide que otros la usen.
const ALL_SHARE: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;

/// Lo que hace falta de una carpeta para crear, mover y escribir dentro de ella ([`reopen_for_write`]).
const FOLDER_WRITE: u32 = FILE_LIST_DIRECTORY
    | FILE_ADD_FILE
    | FILE_ADD_SUBDIRECTORY
    | FILE_TRAVERSE
    | FILE_READ_ATTRIBUTES
    | SYNCHRONIZE;

/// El único flujo alternativo que se copia: la marca de «descargado de Internet».
const ZONE_STREAM: &str = ":Zone.Identifier";

/// Lo más que mide un flujo `Zone.Identifier` para copiarlo (suelen ser decenas de bytes).
const ZONE_CAP: u64 = 64 * 1024;

/// Cómo abre [`open_relative`].
struct Open {
    access: u32,
    share: u32,
    disposition: u32,
    options: u32,
    /// `OBJ_CASE_INSENSITIVE`: `A.TXT` es `a.txt`. Lo que da la propia carpeta (recorrer) va exacto.
    ignore_case: bool,
}

fn invalid_name() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "ruta rechazada: no es un solo nombre",
    )
}

/// `name` como UTF-16, tomado tal cual (sin la normalización de Win32): un solo componente. Vacío, `.`,
/// `..`, con `\`, `/`, `:` o NUL, o que no quepa en un `UNICODE_STRING`, da `InvalidInput`.
fn component(name: &OsStr) -> io::Result<Vec<u16>> {
    let wide: Vec<u16> = name.encode_wide().collect();
    let separator = |c: &u16| ['\0', '\\', '/', ':'].map(|s| s as u16).contains(c);
    if wide.is_empty() || name == "." || name == ".." || wide.iter().any(separator) {
        return Err(invalid_name());
    }
    // En bytes; un nombre largo no se recorta.
    u16::try_from(wide.len() * 2).map_err(|_| invalid_name())?;
    Ok(wide)
}

/// El error de Win32 de un NTSTATUS. Una carpeta donde se pidió un archivo (`FILE_NON_DIRECTORY_FILE`)
/// da `IsADirectory`: `RtlNtStatusToDosError` lo convertiría en «acceso denegado».
fn nt_error(api: &str, status: i32) -> io::Error {
    if status == STATUS_FILE_IS_A_DIRECTORY {
        return io::Error::new(
            io::ErrorKind::IsADirectory,
            format!("{api}: es una carpeta"),
        );
    }
    // SAFETY: solo traduce un número.
    let code = unsafe { RtlNtStatusToDosError(status) };
    with_api(api, io::Error::from_raw_os_error(code.cast_signed()))
}

/// `NtCreateFile` con `name` RELATIVO al *handle* `root` (nunca por ruta). `name` es un solo componente
/// ya validado ([`component`]) o el flujo fijo de [`ZONE_STREAM`].
fn open_relative(root: &File, name: &mut [u16], how: &Open) -> io::Result<OwnedHandle> {
    // En bytes; un nombre que no quepa en `UNICODE_STRING` no se recorta.
    let bytes = u16::try_from(name.len() * 2).map_err(|_| invalid_name())?;
    let object_name = UNICODE_STRING {
        Length: bytes,
        MaximumLength: bytes,
        Buffer: name.as_mut_ptr(),
    };
    let attributes = OBJECT_ATTRIBUTES {
        Length: to_u32(size_of::<OBJECT_ATTRIBUTES>())?,
        RootDirectory: root.as_raw_handle(),
        ObjectName: &object_name,
        Attributes: if how.ignore_case {
            OBJ_CASE_INSENSITIVE
        } else {
            0
        },
        SecurityDescriptor: ptr::null(),
        SecurityQualityOfService: ptr::null(),
    };
    let mut raw: HANDLE = ptr::null_mut();
    let mut status_block = IO_STATUS_BLOCK::default();
    // SAFETY: `raw` y `status_block` son propios y escribibles; `attributes`, `object_name` y `name`
    // viven durante la llamada y `root` es un handle abierto; sin tamaño inicial ni atributos
    // extendidos (nulos con longitud 0).
    let status = unsafe {
        NtCreateFile(
            &mut raw,
            how.access | SYNCHRONIZE,
            &attributes,
            &mut status_block,
            ptr::null(),
            FILE_ATTRIBUTE_NORMAL,
            how.share,
            how.disposition,
            how.options | FILE_SYNCHRONOUS_IO_NONALERT,
            ptr::null(),
            0,
        )
    };
    if status < 0 {
        return Err(nt_error("NtCreateFile", status));
    }
    owned_handle(raw)
}

/// Un enlace o una unión no se sigue nunca: si `handle` es uno, se rechaza con `kind`.
fn reject_link(handle: &OwnedHandle, kind: io::ErrorKind) -> io::Result<()> {
    let mut tag = FILE_ATTRIBUTE_TAG_INFO::default();
    let size = to_u32(size_of::<FILE_ATTRIBUTE_TAG_INFO>())?;
    // SAFETY: `handle` es un handle abierto y `tag` es una estructura propia del tamaño que se dice.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            handle.as_raw_handle(),
            FileAttributeTagInfo,
            (&raw mut tag).cast(),
            size,
        )
    };
    if ok == 0 {
        return Err(last_error("GetFileInformationByHandleEx"));
    }
    if is_name_surrogate(tag.FileAttributes, tag.ReparseTag) {
        return Err(io::Error::new(
            kind,
            "es un enlace o una unión; no se sigue",
        ));
    }
    Ok(())
}

/// Abre la subcarpeta `name` de la carpeta abierta en `parent`, RELATIVA a ese *handle* (nunca por
/// ruta), de solo lectura y lista para [`list_dir`]. Devuelve el *handle* y su ruta final, que quien
/// llama debe clasificar antes de recorrerla.
///
/// `name` es un solo componente, tomado tal cual (sin la normalización de Win32): vacío, `.`, `..`,
/// con `\`, `/`, `:` o NUL da `InvalidInput`. Un enlace o una unión no se sigue nunca: se abre él
/// mismo y se rechaza con `NotADirectory`, como un archivo. Lo que no está da `NotFound`.
// shortcut: un punto de reanálisis que no es un enlace (carpeta de OneDrive o de otro filtro) se abre
// tal cual, sin pasar por su filtro; si en el PC alguna sale incompleta, anunciarla o poblarla.
pub fn open_child_dir(parent: &File, name: &OsStr) -> io::Result<(File, PathBuf)> {
    let mut wide = component(name)?;
    let child = open_relative(
        parent,
        &mut wide,
        &Open {
            access: FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES,
            share: ALL_SHARE,
            disposition: FILE_OPEN,
            options: FILE_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT,
            ignore_case: false,
        },
    )?;
    // La carpeta pudo pasar a ser un enlace después de listarla.
    reject_link(&child, io::ErrorKind::NotADirectory)?;
    let real = final_of(&child)?;
    Ok((File::from(child), real))
}

/// Abre para leer el archivo `name` de la carpeta abierta en `dir`, relativo al *handle* y sin seguir
/// enlaces. Devuelve el *handle*, su ruta final y su número de enlaces. Las reglas del nombre son las de
/// [`open_child_dir`]. Falta: `NotFound`; una carpeta: `IsADirectory`; un enlace o una unión:
/// `InvalidInput`.
// shortcut: un punto de reanálisis que no es un enlace (archivo de OneDrive solo en la nube) se abre
// tal cual, sin pasar por su filtro; si en el PC alguno sale vacío, anunciarlo.
pub fn open_child_file(dir: &File, name: &OsStr) -> io::Result<(File, PathBuf, u32)> {
    let mut wide = component(name)?;
    let child = open_relative(
        dir,
        &mut wide,
        &Open {
            access: GENERIC_READ,
            share: ALL_SHARE,
            disposition: FILE_OPEN,
            options: FILE_NON_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT,
            ignore_case: true,
        },
    )?;
    reject_link(&child, io::ErrorKind::InvalidInput)?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: `child` es un handle abierto e `info` es una estructura propia, escribible y viva durante
    // la llamada.
    if unsafe { GetFileInformationByHandle(child.as_raw_handle(), &mut info) } == 0 {
        return Err(last_error("GetFileInformationByHandle"));
    }
    let real = final_of(&child)?;
    Ok((File::from(child), real, info.nNumberOfLinks))
}

/// Abre de nuevo el MISMO objeto de `file` (una carpeta) con permiso para añadir archivos y carpetas,
/// borrar y escribir. Los *handles* que da `open_final` y el resolutor de la política son de solo lectura,
/// y [`create_in`] y [`rename_in`] necesitan este (TOCTOU: lo que se clasificó es lo que se modifica).
///
/// No usa `ReOpenFile`: medido en un Windows 11 real (#131), da «acceso denegado» (5) sobre un *handle*
/// de carpeta con TODAS las combinaciones de acceso, incluso pidiendo el mismo con el que se abrió.
/// En su lugar: la ruta final del *handle* recibido, `CreateFileW` por esa ruta con `FOLDER_WRITE`, y la
/// comprobación de que el *handle* nuevo es el mismo objeto (volumen + FileId) y tiene la misma ruta final.
/// Si otro cambió la carpeta entre una cosa y otra (renombrada, sustituida o hecha una unión), no
/// coinciden y falla cerrado: sin `NotFound`, y sin rutas en el mensaje.
// shortcut: el FileId es el de 64 bits (`GetFileInformationByHandle`), no el de 128 de ReFS (`FileIdInfo`);
// con el volumen y la ruta final iguales basta en NTFS, y si hace falta ReFS, pasar a `FileIdInfo`.
pub fn reopen_for_write(file: &File) -> io::Result<File> {
    if !file.metadata()?.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "no es una carpeta",
        ));
    }
    let path = final_of(file)?;
    // Como `open_final`: una UNC no se abre desde aquí (conecta por SMB y filtra NTLM).
    if is_unc(&path) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "ruta rechazada: una UNC no se abre",
        ));
    }
    let writable = File::from(open_disk(&path, FOLDER_WRITE)?);
    if same_object(file, &writable)? && final_of(&writable)? == path {
        return Ok(writable);
    }
    Err(io::Error::other(
        "la carpeta cambió mientras se abría para escribir; no se escribe",
    ))
}

/// Dos *handles* abiertos son el mismo objeto del disco: mismo volumen y mismo FileId.
fn same_object(a: &File, b: &File) -> io::Result<bool> {
    let (a, b) = (file_stamp(a)?, file_stamp(b)?);
    Ok(a.volume == b.volume && a.id == b.id)
}

/// Qué crea [`create_in`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NewKind {
    Dir,
    File,
}

/// Crea `name` dentro de la carpeta abierta en `dir`, RELATIVO a ese *handle* (nunca por ruta), y
/// devuelve el *handle* abierto para escribir y su ruta final. Nunca abre ni pisa lo que ya existe:
/// `FILE_CREATE` con `FILE_OPEN_REPARSE_POINT` (sin la marca, sobre una unión colgante crea en su
/// destino; con ella da 183, sonda del #131). Ya existe, también como enlace: `AlreadyExists`.
/// `dir` viene de [`reopen_for_write`]. `name` es un solo componente, con las reglas de
/// [`open_child_dir`] (`InvalidInput`). El archivo nuevo se abre también con permiso para borrarlo
/// ([`mark_for_deletion`]); la carpeta, con el de crear dentro de ella.
pub fn create_in(dir: &File, name: &OsStr, kind: NewKind) -> io::Result<(File, PathBuf)> {
    let mut wide = component(name)?;
    let (access, share, options) = match kind {
        NewKind::Dir => (FOLDER_WRITE, ALL_SHARE, FILE_DIRECTORY_FILE),
        NewKind::File => (
            GENERIC_READ | GENERIC_WRITE | DELETE,
            FILE_SHARE_READ,
            FILE_NON_DIRECTORY_FILE,
        ),
    };
    let created = open_relative(
        dir,
        &mut wide,
        &Open {
            access,
            share,
            disposition: FILE_CREATE,
            options: options | FILE_OPEN_REPARSE_POINT,
            ignore_case: true,
        },
    )
    // Medido en el PC (#131): con `FILE_NON_DIRECTORY_FILE`, lo que ya existe como carpeta o unión
    // (colgante o no) da STATUS_FILE_IS_A_DIRECTORY y no OBJECT_NAME_COLLISION; para quien llama es lo mismo.
    .map_err(|e| match (kind, e.kind()) {
        (NewKind::File, io::ErrorKind::IsADirectory) => io::Error::new(
            io::ErrorKind::AlreadyExists,
            "NtCreateFile: ya existe (es una carpeta)",
        ),
        _ => e,
    })?;
    let real = final_of(&created)?;
    Ok((File::from(created), real))
}

/// Mueve `src_name` de `src_dir` a `dest_name` de `dest_dir` (ambos *handles* de carpeta): abre el
/// origen con [`open_for_rename`] y lo mueve con [`rename_open`]. Quien necesite clasificar lo abierto
/// antes de moverlo (ruta final y enlaces) usa las dos por separado.
pub fn rename_in(
    src_dir: &File,
    src_name: &OsStr,
    dest_dir: &File,
    dest_name: &OsStr,
) -> io::Result<()> {
    let (source, _, _) = open_for_rename(src_dir, src_name)?;
    rename_open(&source, dest_dir, dest_name)
}

/// Abre `name` de la carpeta abierta en `dir` para moverlo, RELATIVO a ese *handle* y sin seguir enlaces
/// (se abre el enlace mismo). Devuelve el *handle* (con DELETE), su ruta final y su número de enlaces: la
/// ruta final es la que hay que clasificar, porque `name` puede ser un alias 8.3 (`SSH~1`) de otro nombre.
/// `dir` viene de [`reopen_for_write`]; `name` sigue las reglas de [`open_child_dir`].
pub fn open_for_rename(dir: &File, name: &OsStr) -> io::Result<(File, PathBuf, u32)> {
    let mut src = component(name)?;
    let source = open_relative(
        dir,
        &mut src,
        &Open {
            access: DELETE | FILE_READ_ATTRIBUTES,
            share: ALL_SHARE,
            disposition: FILE_OPEN,
            options: FILE_OPEN_REPARSE_POINT,
            ignore_case: true,
        },
    )?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: `source` es un handle abierto e `info` es una estructura propia, escribible y viva durante
    // la llamada.
    if unsafe { GetFileInformationByHandle(source.as_raw_handle(), &mut info) } == 0 {
        return Err(last_error("GetFileInformationByHandle"));
    }
    let real = final_of(&source)?;
    Ok((File::from(source), real, info.nNumberOfLinks))
}

/// Mueve el elemento ya abierto en `source` (de [`open_for_rename`]) a `dest_name` de `dest_dir`, por
/// `NtSetInformationFile(FileRenameInformation)` sobre ese *handle*: se mueve el enlace, no su destino.
/// `dest_dir` viene de [`reopen_for_write`]. Nunca pisa: destino ocupado, también por un enlace, da
/// `AlreadyExists`. `dest_name` sigue las reglas de [`open_child_dir`].
pub fn rename_open(source: &File, dest_dir: &File, dest_name: &OsStr) -> io::Result<()> {
    let target = component(dest_name)?;
    let name_bytes = target.len() * 2;
    let mut bytes = vec![0u8; size_of::<FILE_RENAME_INFO>() + name_bytes];
    // `ReplaceIfExists` y `Flags` se quedan a 0: nunca se pisa.
    let mut put = |at: usize, value: &[u8]| bytes[at..at + value.len()].copy_from_slice(value);
    put(
        offset_of!(FILE_RENAME_INFO, RootDirectory),
        &dest_dir.as_raw_handle().addr().to_ne_bytes(),
    );
    put(
        offset_of!(FILE_RENAME_INFO, FileNameLength),
        &to_u32(name_bytes)?.to_ne_bytes(),
    );
    for (i, unit) in target.iter().enumerate() {
        put(
            offset_of!(FILE_RENAME_INFO, FileName) + i * 2,
            &unit.to_ne_bytes(),
        );
    }
    // El sistema pide el búfer alineado a 8.
    let aligned: Vec<u64> = bytes
        .chunks(8)
        .map(|chunk| {
            let mut word = [0u8; 8];
            word[..chunk.len()].copy_from_slice(chunk);
            u64::from_ne_bytes(word)
        })
        .collect();
    let len = to_u32(bytes.len())?;
    let mut status_block = IO_STATUS_BLOCK::default();
    // SAFETY: `source` es un handle abierto con DELETE; `aligned` está alineado a 8 y tiene al menos
    // `len` bytes con una `FILE_RENAME_INFORMATION` completa (`RootDirectory` es `dest_dir`, abierto y
    // vivo durante la llamada); `status_block` es propio y escribible y el handle es síncrono.
    let status = unsafe {
        NtSetInformationFile(
            source.as_raw_handle(),
            &mut status_block,
            aligned.as_ptr().cast(),
            len,
            FileRenameInformation,
        )
    };
    if status < 0 {
        return Err(nt_error("NtSetInformationFile", status));
    }
    Ok(())
}

/// Abre para escribir el archivo existente `name` de `dir`, relativo al *handle* y sin seguir enlaces:
/// quien llama trunca y escribe sobre ese mismo *handle*, que conserva la DACL, los atributos,
/// `Zone.Identifier`, el FileId y los enlaces duros. Falta: `NotFound` (no se crea); una carpeta:
/// `IsADirectory`; un enlace o una unión (aunque esté colgante): error, no se sigue ni se crea nada.
// shortcut: un punto de reanálisis que no es un enlace (archivo de OneDrive) se escribe tal cual, sin
// pasar por su filtro; negarlo si en el PC se ve que corrompe archivos de la nube.
pub fn open_child_for_write(dir: &File, name: &OsStr) -> io::Result<(File, PathBuf)> {
    let mut wide = component(name)?;
    let child = open_relative(
        dir,
        &mut wide,
        &Open {
            access: GENERIC_READ | GENERIC_WRITE,
            share: FILE_SHARE_READ,
            disposition: FILE_OPEN,
            options: FILE_NON_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT,
            ignore_case: true,
        },
    )?;
    reject_link(&child, io::ErrorKind::InvalidInput)?;
    let real = final_of(&child)?;
    Ok((File::from(child), real))
}

/// Copia el flujo `:Zone.Identifier` de `src` en `dest` (ambos *handles* de archivo, el flujo se abre
/// relativo a cada uno). `src` sin flujo: `Ok(())` y `dest` queda igual.
pub fn copy_zone_identifier(src: &File, dest: &File) -> io::Result<()> {
    let stream = |disposition, access, share| Open {
        access,
        share,
        disposition,
        options: FILE_NON_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT,
        ignore_case: true,
    };
    let mut name: Vec<u16> = ZONE_STREAM.encode_utf16().collect();
    let input = match open_relative(src, &mut name, &stream(FILE_OPEN, GENERIC_READ, ALL_SHARE)) {
        Ok(input) => File::from(input),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let mut data = Vec::new();
    input.take(ZONE_CAP + 1).read_to_end(&mut data)?;
    if data.len() as u64 > ZONE_CAP {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "el flujo Zone.Identifier es demasiado grande",
        ));
    }
    // `FILE_OVERWRITE_IF`: si la copia ya llevaba el flujo, queda el del origen.
    // Se comparte todo: el *handle* de `create_in` lleva DELETE y, medido en el PC (#131), un flujo
    // abierto con share READ choca con él (error 32). Es seguro: el flujo se abre RELATIVO a `dest`, el
    // archivo nuevo de la propia copia, que solo tiene el *handle* de quien llama (ningún otro lo ha
    // abierto aún: `create_in` lo creó con share READ, sin escritura ajena); compartir no da a nadie
    // más un *handle* de escritura, solo no choca con los que ya hay.
    let mut name: Vec<u16> = ZONE_STREAM.encode_utf16().collect();
    let mut output = File::from(open_relative(
        dest,
        &mut name,
        &stream(FILE_OVERWRITE_IF, GENERIC_WRITE, ALL_SHARE),
    )?);
    output.write_all(&data)
}

/// Marca `file` para borrarlo al cerrar el último *handle*. Sirve para quitar lo que [`create_in`] creó
/// y no se pudo llenar; el *handle* debe haberse abierto con permiso para borrar (el de un archivo
/// nuevo lo tiene).
pub fn mark_for_deletion(file: &File) -> io::Result<()> {
    let info = FILE_DISPOSITION_INFO { DeleteFile: true };
    let size = to_u32(size_of::<FILE_DISPOSITION_INFO>())?;
    // SAFETY: `file` es un handle abierto con DELETE e `info` es una estructura propia del tamaño que se
    // dice, viva durante la llamada.
    let ok = unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            (&raw const info).cast(),
            size,
        )
    };
    if ok == 0 {
        return Err(last_error("SetFileInformationByHandle"));
    }
    Ok(())
}

/// Lo que identifica y fecha un archivo abierto: si al escribir no es el mismo que al preparar, otro lo
/// cambió (R-19).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileStamp {
    pub volume: u32,
    /// El FileId de 64 bits.
    pub id: u64,
    pub size: u64,
    /// `LastWriteTime`, en intervalos de 100 ns desde 1601.
    pub written: i64,
    pub links: u32,
}

/// El [`FileStamp`] de un *handle* abierto.
pub fn file_stamp(file: &File) -> io::Result<FileStamp> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: `file` es un handle abierto e `info` es una estructura propia, escribible y viva durante la
    // llamada.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(last_error("GetFileInformationByHandle"));
    }
    let join = |high: u32, low: u32| (u64::from(high) << 32) | u64::from(low);
    Ok(FileStamp {
        volume: info.dwVolumeSerialNumber,
        id: join(info.nFileIndexHigh, info.nFileIndexLow),
        size: join(info.nFileSizeHigh, info.nFileSizeLow),
        written: join(
            info.ftLastWriteTime.dwHighDateTime,
            info.ftLastWriteTime.dwLowDateTime,
        )
        .cast_signed(),
        links: info.nNumberOfLinks,
    })
}

/// `%SystemRoot%\System32\cmd.exe` por `GetSystemDirectoryW`: nunca `%COMSPEC%` ni el PATH. Fallo cerrado
/// si la API falla, el búfer no basta o la ruta no es absoluta.
pub fn system_cmd_exe() -> io::Result<PathBuf> {
    Ok(system_dir()?.join("cmd.exe"))
}

/// `%SystemRoot%\System32` por `GetSystemDirectoryW`, con los mismos fallos cerrados que `system_cmd_exe`.
/// Pública desde W-07b T3: `KnownFolders` de la política la necesita (nunca `%SystemRoot%` del entorno).
pub fn system_dir() -> io::Result<PathBuf> {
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
    Ok(dir)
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
    // SAFETY: `process` es un handle abierto; sin `PROCESS_TERMINATE` la llamada solo falla.
    let ok = unsafe { TerminateProcess(process.as_raw_handle(), 1) };
    if ok == 0 {
        return Err(last_error("TerminateProcess"));
    }
    Ok(())
}

/// Adopta los dos *handles* de un proceso recién creado suspendido, YA, para que no se pierdan. El hilo
/// va primero porque, sin él, aún se puede terminar el proceso; al revés, no.
fn adopt_proc(info: &PROCESS_INFORMATION) -> io::Result<RealProc> {
    let thread = adopt_handle(info.hThread);
    let process = adopt_handle(info.hProcess);
    match (process, thread) {
        (Some(process), Some(thread)) => Ok(RealProc { process, thread }),
        (Some(process), None) => {
            // Sin el hilo no se puede reanudar ni vigilar: no se deja un proceso suspendido suelto.
            let err = io::Error::other("CreateProcessAsUserW no devolvió el handle del hilo");
            Err(with_terminate(err, terminate_process(&process)))
        }
        // Sin el handle del proceso se abre por PID para terminarlo: nunca queda un suspendido suelto.
        (None, _) => {
            let err = io::Error::other("CreateProcessAsUserW no devolvió el handle del proceso");
            Err(with_terminate(err, terminate_by_pid(info.dwProcessId)))
        }
    }
}

/// `TerminateProcess(process, 1)` de un proceso al que solo se conoce el PID (`OpenProcess` con
/// `PROCESS_TERMINATE`).
fn terminate_by_pid(pid: u32) -> io::Result<()> {
    // SAFETY: abrir un proceso por PID con solo `PROCESS_TERMINATE`.
    let raw = unsafe { OpenProcess(PROCESS_TERMINATE, 0, pid) };
    let process = owned_handle(raw).map_err(|e| with_api("OpenProcess(PROCESS_TERMINATE)", e))?;
    terminate_process(&process)
}

/// Implementación real de `BarrierSys` sobre Win32.
struct RealSys {
    /// ¿Va el SID de inicio de sesión entre los SID restrictivos del token? En producción sí
    /// (`PRODUCTION`): da acceso a los objetos con nombre de la sesión, pero también a `WinSta0` y a su
    /// escritorio `Default`. `false` solo lo usan las sondas del PC (W-07b), que miden si se puede quitar:
    /// el SID queda entonces como de solo denegar (`SidsToDisable`).
    logon_restricting: bool,
    /// ¿Baja el token restringido a integridad Baja (#85)? Solo las órdenes sin aprobación
    /// (`UNAPPROVED`); su escritorio privado nace entonces con la misma etiqueta.
    low_integrity: bool,
}

impl RealSys {
    /// La configuración de producción: los 7 SID restrictivos e integridad Media (la de Dayana).
    const PRODUCTION: Self = Self {
        logon_restricting: true,
        low_integrity: false,
    };

    /// Como `PRODUCTION`, pero con el hijo en integridad Baja: no puede escribir en lo del usuario (que
    /// es Medio) ni inyectarse en sus procesos (#85).
    const UNAPPROVED: Self = Self {
        low_integrity: true,
        ..Self::PRODUCTION
    };

    /// Parte SACL del SDDL del escritorio privado. Cada hijo tiene el suyo: solo el de un hijo Bajo se
    /// etiqueta Bajo, así que un hijo Bajo no puede escribir en el escritorio de uno Medio.
    fn desktop_label(&self) -> &'static str {
        if self.low_integrity { LOW_LABEL } else { "" }
    }
}

/// Etiqueta de integridad Baja (`NO_WRITE_UP`) para el SDDL de un objeto de ventanas: sin ella es Medio y
/// un hijo Bajo muere con 0xC0000142 al arrancar `user32`.
const LOW_LABEL: &str = "S:(ML;;NW;;;LW)";

/// SID de la integridad Baja.
const LOW_INTEGRITY_SID: &str = "S-1-16-4096";

/// `SE_GROUP_INTEGRITY` (en `windows-sys` vive en otra *feature*, solo por esta constante).
const INTEGRITY_ATTRIBUTE: u32 = 0x20;

/// Baja `token` (con `TOKEN_ADJUST_DEFAULT`) a integridad Baja. Fallo cerrado.
fn set_token_low_integrity(token: &OwnedHandle) -> io::Result<()> {
    let sid = text_to_sid(LOW_INTEGRITY_SID)?;
    let label = TOKEN_MANDATORY_LABEL {
        Label: SID_AND_ATTRIBUTES {
            Sid: sid.0,
            Attributes: INTEGRITY_ATTRIBUTE,
        },
    };
    // SAFETY: `sid` es un SID válido recién convertido y sigue vivo.
    let sid_len = unsafe { GetLengthSid(sid.0) };
    let size = to_u32(std::mem::size_of::<TOKEN_MANDATORY_LABEL>() + sid_len as usize)?;
    // SAFETY: `token` es un handle de token con `TOKEN_ADJUST_DEFAULT`; `label` es un
    // `TOKEN_MANDATORY_LABEL` cuyo SID vive (por `sid`) durante la llamada; `size` es el de la
    // estructura más el SID, como pide la documentación (Windows lo copia).
    let ok = unsafe {
        SetTokenInformation(
            token.as_raw_handle(),
            TokenIntegrityLevel,
            ptr::from_ref(&label).cast::<c_void>(),
            size,
        )
    };
    if ok == 0 {
        return Err(last_error("SetTokenInformation(TokenIntegrityLevel)"));
    }
    Ok(())
}

/// Un SID en texto convertido a `PSID`; el `LocalMem` lo libera al soltarlo. Un SID nulo es un error.
fn text_to_sid(text: &str) -> io::Result<LocalMem> {
    let wide = to_wide(OsStr::new(text))?;
    let mut sid: PSID = ptr::null_mut();
    // SAFETY: `wide` termina en NUL y vive durante la llamada; `sid` es de salida.
    let ok = unsafe { ConvertStringSidToSidW(wide.as_ptr(), &mut sid) };
    if ok == 0 {
        return Err(last_error("ConvertStringSidToSidW"));
    }
    let guard = LocalMem(sid);
    if sid.is_null() {
        return Err(io::Error::other("ConvertStringSidToSidW dio un SID nulo"));
    }
    Ok(guard)
}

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
        // Lo mínimo que pide `CreateRestrictedToken` sobre el token de origen, más `ADJUST_DEFAULT`: en
        // Wine el token nuevo tiene los mismos accesos que el de origen y hace falta para su DACL.
        let token = open_own_token(
            TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_ASSIGN_PRIMARY | TOKEN_ADJUST_DEFAULT,
        )
        .map_err(|e| with_api("OpenProcessToken", e))?;
        let user = current_user_sid().map_err(|e| with_api("SID del usuario", e))?;
        let logon = logon_sid(&token).map_err(|e| with_api("SID de inicio de sesión", e))?;
        let texts = restricting_sids(&user, &logon);
        // Sin el SID de inicio de sesión como restrictivo (solo sondas), se desactiva en el token.
        let drop_logon = !self.logon_restricting;
        // Los `LocalMem` y los `SID_AND_ATTRIBUTES` viven hasta después de `CreateRestrictedToken`.
        let mut guards = Vec::with_capacity(texts.len() + 1);
        let mut entries = Vec::with_capacity(texts.len());
        for text in texts.iter().filter(|t| !(drop_logon && **t == logon)) {
            let sid = text_to_sid(text)?;
            entries.push(SID_AND_ATTRIBUTES {
                Sid: sid.0,
                Attributes: 0,
            });
            guards.push(sid);
        }
        let mut disabled = Vec::new();
        if drop_logon {
            let sid = text_to_sid(&logon)?;
            disabled.push(SID_AND_ATTRIBUTES {
                Sid: sid.0,
                Attributes: 0,
            });
            guards.push(sid);
        }
        let count = to_u32(entries.len())?;
        let disabled_count = to_u32(disabled.len())?;
        let disabled_ptr = if disabled.is_empty() {
            ptr::null()
        } else {
            disabled.as_ptr()
        };
        let mut restricted: HANDLE = ptr::null_mut();
        // SAFETY: `token` es un handle con DUPLICATE, QUERY y ASSIGN_PRIMARY; `entries` y `disabled`
        // tienen `count` y `disabled_count` elementos con SID vivos (por `guards`) durante la llamada;
        // la lista de privilegios es nula con cuenta 0; `restricted` es de salida.
        let ok = unsafe {
            CreateRestrictedToken(
                token.as_raw_handle(),
                DISABLE_MAX_PRIVILEGE,
                disabled_count,
                disabled_ptr,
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
        let restricted =
            owned_handle(restricted).map_err(|e| with_api("CreateRestrictedToken", e))?;
        // El token nuevo hereda la DACL por defecto del proceso, que lleva la denegación al marcador
        // (`protect_own_process`): con ella los objetos que el hijo crea al arrancar le niegan el acceso
        // a sí mismo y `user32` muere con 0xC0000142. Se sustituye por una sin el marcador.
        set_token_default_dacl(&restricted, &child_default_dacl_sddl(&user, &logon))?;
        if self.low_integrity {
            set_token_low_integrity(&restricted)?;
        }
        Ok(restricted)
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
        adopt_proc(&info)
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
    let (job, proc) = spawn_with(&RealSys::PRODUCTION, exe, args)?;
    Ok(RestrictedChild {
        process: proc.process,
        _job: job,
    })
}

// --- Barrera completa de `run_command` (W-07b, T1): job con límites, escritorio privado, tuberías,
// entorno mínimo y DACL de proceso. ---

/// Memoria máxima del *job*: 512 MB (ADR-67).
pub const JOB_MEMORY_LIMIT: usize = 512 * 1024 * 1024;

/// Procesos activos como mucho en el *job* (ADR-67).
pub const JOB_PROCESS_LIMIT: u32 = 32;

/// `JOB_OBJECT_BASIC_UI_RESTRICTIONS` de la barrera: ocho límites, ni uno más ni uno menos.
pub const JOB_UI_RESTRICTIONS: u32 = JOB_OBJECT_UILIMIT_HANDLES
    | JOB_OBJECT_UILIMIT_READCLIPBOARD
    | JOB_OBJECT_UILIMIT_WRITECLIPBOARD
    | JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS
    | JOB_OBJECT_UILIMIT_DESKTOP
    | JOB_OBJECT_UILIMIT_EXITWINDOWS
    | JOB_OBJECT_UILIMIT_GLOBALATOMS
    | JOB_OBJECT_UILIMIT_DISPLAYSETTINGS;

/// Qué se lanza con la barrera. Todo viene de quien llama (la política ya lo aprobó); aquí solo se valida.
#[derive(Debug, Clone)]
pub struct BarrierSpec {
    /// Ruta absoluta del ejecutable (no `.bat` ni `.cmd`).
    pub exe: PathBuf,
    pub args: Vec<OsString>,
    /// Variables extra, además del entorno mínimo. No pueden repetir (sin distinguir mayúsculas) ni
    /// pisar una del entorno mínimo.
    pub env: Vec<(OsString, OsString)>,
    /// Carpeta de trabajo del hijo: absoluta.
    pub cwd: PathBuf,
}

/// Bloque de entorno de `CreateProcess` (`CREATE_UNICODE_ENVIRONMENT`): `NOMBRE=valor\0` por variable,
/// ordenadas sin distinguir mayúsculas, y un NUL más al final. `InvalidInput` si un nombre está vacío o
/// lleva `=` o NUL, si un valor lleva NUL o si un nombre se repite sin distinguir mayúsculas.
fn env_block(vars: &[(OsString, OsString)]) -> io::Result<Vec<u16>> {
    let bad = |why: String| io::Error::new(io::ErrorKind::InvalidInput, why);
    let mut entries = Vec::with_capacity(vars.len());
    for (name, value) in vars {
        let (name, value): (Vec<u16>, Vec<u16>) =
            (name.encode_wide().collect(), value.encode_wide().collect());
        let shown = String::from_utf16_lossy(&name);
        let (nul, eq) = (0u16, u16::from(b'='));
        if name.is_empty() || name.contains(&nul) || name.contains(&eq) {
            return Err(bad(format!(
                "nombre de variable de entorno no válido: {shown:?}"
            )));
        }
        if value.contains(&nul) {
            return Err(bad(format!("la variable {shown} tiene un NUL en el valor")));
        }
        // Windows ordena y compara los nombres sin distinguir mayúsculas.
        entries.push((shown.to_uppercase(), name, value));
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    if let Some(pair) = entries.windows(2).find(|w| w[0].0 == w[1].0) {
        return Err(bad(format!("variable repetida: {}", pair[0].0)));
    }
    let mut block = Vec::new();
    for (_, name, value) in entries {
        block.extend(name);
        block.push(u16::from(b'='));
        block.extend(value);
        block.push(0);
    }
    // Un bloque vacío son dos NUL; con variables, el NUL de la última más este.
    if block.is_empty() {
        block.push(0);
    }
    block.push(0);
    Ok(block)
}

/// El entorno mínimo del hijo: solo el PATH del sistema (nunca el del usuario), `SystemRoot`,
/// `NoDefaultCurrentDirectoryInExePath=1` (M11) y `TEMP` y `TMP`.
fn system_env(system32: &Path, system_root: &Path, temp: &Path) -> Vec<(OsString, OsString)> {
    let path = std::env::join_paths([
        system32.to_path_buf(),
        system_root.to_path_buf(),
        system32.join("Wbem"),
    ]);
    // shortcut: `join_paths` falla si una ruta lleva `"` (un `;` lo admite entrecomillando) y las del
    // sistema no lo llevan; si pasara, el PATH queda solo con System32 (nunca con algo del usuario).
    // Mejorar devolviendo el error si alguna vez ocurre.
    let path = path.unwrap_or_else(|_| system32.as_os_str().to_owned());
    [
        ("PATH", path),
        ("SystemRoot", system_root.as_os_str().to_owned()),
        ("NoDefaultCurrentDirectoryInExePath", OsString::from("1")),
        ("TEMP", temp.as_os_str().to_owned()),
        ("TMP", temp.as_os_str().to_owned()),
    ]
    .into_iter()
    .map(|(k, v)| (OsString::from(k), v))
    .collect()
}

/// Nombre del escritorio privado: `dayana-` y los 8 bytes al azar en 16 cifras hexadecimales minúsculas.
fn desktop_name(random: [u8; 8]) -> String {
    format!("dayana-{}", hex(&random))
}

/// ¿Hay ya una ACE `D` del marcador que quite TODOS los derechos de `full`? (SFH M1, RR 6.) Una ACE
/// parcial, solo heredable o de permitir no protege, así que no cuenta. Una DACL nula (`None`) es
/// `Err`: da acceso total a todos y no se da por buena ni se parchea a ciegas.
fn marker_deny_present(aces: Option<&[AceInfo]>, full: u32) -> io::Result<bool> {
    let aces = aces.ok_or_else(|| {
        io::Error::other("el objeto tiene una DACL nula (acceso total para todos)")
    })?;
    Ok(aces
        .iter()
        .any(|a| !a.allow && !a.inherit_only && a.sid == MARKER_SID && a.mask & full == full))
}

/// OWNER RIGHTS (`OW`): una ACE de permitir suya con la máscara en 0 quita al dueño los derechos
/// IMPLÍCITOS (`READ_CONTROL` y `WRITE_DAC`) que una ACE `D` no puede quitar (A3). El dueño del proceso
/// y de los hilos del demonio es el usuario, y el usuario es SID restrictivo del hijo: sin esto el
/// hijo reescribiría la DACL con `WRITE_DAC` y se inyectaría.
const OWNER_RIGHTS_SID: &str = "S-1-3-4";

/// Revisión mínima de una ACL (`ACL_REVISION`); si la actual es mayor (`ACL_REVISION_DS`) se conserva.
const MIN_ACL_REVISION: u32 = 2;

/// `ACCESS_ALLOWED_ACE` y `ACCESS_DENIED_ACE` sin el SID: cabecera (4 bytes) y máscara (4 bytes).
const ACE_FIXED_BYTES: u32 = 8;

/// Una ACL armada a mano. `Vec<u32>` da la alineación a 4 bytes que exige una ACL y la libera sola.
struct NewAcl(Vec<u32>);

impl NewAcl {
    fn as_mut_ptr(&mut self) -> *mut ACL {
        self.0.as_mut_ptr().cast::<ACL>()
    }
}

/// ¿Hay exactamente UNA ACE de `OW`, de permitir, sin herencia y con la máscara en 0? Cualquier otra
/// (con derechos, de denegar, solo heredable, repetida) no cuenta: se sustituye.
fn owner_rights_blocked(aces: &[AceInfo]) -> bool {
    let mut owner = aces.iter().filter(|a| a.sid == OWNER_RIGHTS_SID);
    matches!(
        (owner.next(), owner.next()),
        (Some(a), None) if a.allow && !a.inherit_only && a.mask == 0
    )
}

/// Qué le falta a la DACL para estar protegida (SFH M1, A3). `None`: ya está (la `D` del marcador con
/// todos los derechos de `full` Y la `OW` de máscara 0). `Some(poner_marcador)`: hay que rehacerla, y
/// `poner_marcador` dice si además falta la `D`. Una DACL nula es `Err` (ver `marker_deny_present`).
fn barrier_fix_needed(aces: Option<&[AceInfo]>, full: u32) -> io::Result<Option<bool>> {
    let has_marker = marker_deny_present(aces, full)?;
    let owner_ok = aces.is_some_and(owner_rights_blocked);
    Ok((!(has_marker && owner_ok)).then_some(!has_marker))
}

/// Un SID en memoria de Win32 a partir de su texto.
fn string_to_sid(text: &str) -> io::Result<LocalMem> {
    let wide = to_wide(OsStr::new(text))?;
    let mut sid: PSID = ptr::null_mut();
    // SAFETY: `wide` termina en NUL y vive durante la llamada; `sid` es de salida.
    let ok = unsafe { ConvertStringSidToSidW(wide.as_ptr(), &mut sid) };
    if ok == 0 {
        return Err(last_error("ConvertStringSidToSidW"));
    }
    let sid = LocalMem(sid);
    if sid.0.is_null() {
        return Err(io::Error::other("ConvertStringSidToSidW dio un SID nulo"));
    }
    Ok(sid)
}

/// Tamaño en bytes de una ACE de permitir o denegar con ese SID.
fn simple_ace_size(sid: &LocalMem) -> u32 {
    // SAFETY: `sid` es un SID válido que dio `ConvertStringSidToSidW`.
    ACE_FIXED_BYTES + unsafe { GetLengthSid(sid.0) }
}

/// Una ACL nueva para la barrera: la `D` del marcador (con los derechos `access`) la primera si
/// `add_marker`, después TODAS las ACE de `dacl` salvo las de `OW`, y al final la `OW` con la máscara
/// en 0. Se arma con `InitializeAcl` y `AddAce`, no con `SetEntriesInAclW`: éste puede descartar una ACE
/// sin derechos. Las `OW` que ya hubiera, con derechos o no, se quitan y se pone una sola, así que
/// llamarla otra vez nunca repite. Los SID y las ACE se copian dentro de la ACL: la devuelta no depende
/// de `dacl` ni de nada más. `dacl` es una ACL válida y viva (no nula: eso ya lo rechazó
/// `marker_deny_present`).
fn with_barrier_aces(dacl: *const ACL, access: u32, add_marker: bool) -> io::Result<NewAcl> {
    if dacl.is_null() {
        return Err(io::Error::other(
            "el objeto tiene una DACL nula (acceso total para todos)",
        ));
    }
    let marker = string_to_sid(MARKER_SID)?;
    let owner = string_to_sid(OWNER_RIGHTS_SID)?;
    // SAFETY: `dacl` no es nulo y, por el contrato, es una ACL válida y viva.
    let count = u32::from(unsafe { (*dacl).AceCount });
    // SAFETY: igual que arriba.
    let revision = u32::from(unsafe { (*dacl).AclRevision }).max(MIN_ACL_REVISION);
    let mut size = to_u32(std::mem::size_of::<ACL>())? + simple_ace_size(&owner);
    if add_marker {
        size += simple_ace_size(&marker);
    }
    let mut kept: Vec<(*const c_void, u32)> = Vec::new();
    for index in 0..count {
        if read_ace(dacl, index)?.sid == OWNER_RIGHTS_SID {
            continue;
        }
        let mut raw: *mut c_void = ptr::null_mut();
        // SAFETY: `index` es menor que el `AceCount` de `dacl`, que es válida y viva; `raw` es de salida.
        let ok = unsafe { GetAce(dacl, index, &mut raw) };
        if ok == 0 || raw.is_null() {
            return Err(last_error("GetAce"));
        }
        // SAFETY: `GetAce` devolvió un puntero a una ACE dentro de la ACL, que empieza por su cabecera.
        let header = unsafe { ptr::read_unaligned(raw.cast::<ACE_HEADER>()) };
        size += u32::from(header.AceSize);
        kept.push((raw.cast_const(), u32::from(header.AceSize)));
    }
    // Una ACL mide un múltiplo de 4 bytes.
    let size = size.next_multiple_of(4);
    let words = usize::try_from(size / 4).map_err(|e| io::Error::other(e.to_string()))?;
    let mut acl = NewAcl(vec![0u32; words]);
    // SAFETY: `acl` tiene `size` bytes alineados a 4 y se escribe solo dentro de ellos.
    let ok = unsafe { InitializeAcl(acl.as_mut_ptr(), size, revision) };
    if ok == 0 {
        return Err(last_error("InitializeAcl"));
    }
    if add_marker {
        // SAFETY: `acl` es una ACL inicializada con sitio de sobra (se contó arriba); `marker` es un SID válido.
        let ok = unsafe { AddAccessDeniedAce(acl.as_mut_ptr(), revision, access, marker.0) };
        if ok == 0 {
            return Err(last_error("AddAccessDeniedAce"));
        }
    }
    for (ace, ace_size) in kept {
        // SAFETY: `ace` apunta a una ACE de `dacl` (viva) de `ace_size` bytes; `acl` tiene sitio (contado arriba).
        let ok = unsafe { AddAce(acl.as_mut_ptr(), revision, u32::MAX, ace, ace_size) };
        if ok == 0 {
            return Err(last_error("AddAce"));
        }
    }
    // SAFETY: igual que arriba; `owner` es un SID válido. Máscara 0: solo cuenta que el dueño NO tenga nada implícito.
    let ok = unsafe { AddAccessAllowedAce(acl.as_mut_ptr(), revision, 0, owner.0) };
    if ok == 0 {
        return Err(last_error("AddAccessAllowedAce(OW)"));
    }
    Ok(acl)
}

/// Pone la ACE `D` del marcador (`full` es lo que debe quitar entero) y la `OW` sin derechos (A3) en la
/// DACL de un objeto del núcleo (proceso o hilo) o de `user32` (estación o escritorio), según `kind`.
/// Idempotente, y repara una DACL con la `D` pero sin la `OW`. `handle` tiene `READ_CONTROL` y
/// `WRITE_DAC`.
fn protect_object(handle: HANDLE, kind: SE_OBJECT_TYPE, full: u32) -> io::Result<()> {
    let mut dacl: *mut ACL = ptr::null_mut();
    let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
    // SAFETY: `handle` es válido, de la clase `kind` y con `READ_CONTROL`; los punteros de salida son válidos y los no
    // pedidos (dueño, grupo, SACL) son nulos.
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
    // `dacl` apunta dentro de `sd`: vive hasta el final de la función.
    let _guard = LocalMem(sd);
    if rc != 0 {
        return Err(with_api(
            "GetSecurityInfo",
            io::Error::from_raw_os_error(rc.cast_signed()),
        ));
    }
    let aces = read_aces(dacl)?;
    let Some(add_marker) = barrier_fix_needed(aces.as_deref(), full)? else {
        return Ok(());
    };
    let mut new_acl = with_barrier_aces(dacl, full, add_marker)?;
    // SAFETY: `handle` es válido, de la clase `kind` y con `WRITE_DAC`; `new_acl` es una ACL válida que vive durante la
    // llamada; los demás componentes son nulos.
    let rc = unsafe {
        SetSecurityInfo(
            handle,
            kind,
            DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            new_acl.as_mut_ptr(),
            ptr::null_mut(),
        )
    };
    if rc != 0 {
        return Err(with_api(
            "SetSecurityInfo",
            io::Error::from_raw_os_error(rc.cast_signed()),
        ));
    }
    Ok(())
}

/// Pone la ACE `D` del marcador, la primera, en la `TokenDefaultDacl` del token del proceso: los hilos
/// y demás objetos que el proceso cree DESPUÉS nacen ya protegidos. Idempotente.
fn protect_token_default_dacl() -> io::Result<()> {
    let token = open_own_token(TOKEN_QUERY | TOKEN_ADJUST_DEFAULT)?;
    let buf = token_info(&token, TokenDefaultDacl)
        .map_err(|e| with_api("GetTokenInformation(TokenDefaultDacl)", e))?;
    if std::mem::size_of_val(buf.as_slice()) < std::mem::size_of::<TOKEN_DEFAULT_DACL>() {
        return Err(io::Error::other(
            "GetTokenInformation(TokenDefaultDacl) dio menos bytes de los de TOKEN_DEFAULT_DACL",
        ));
    }
    // SAFETY: `buf` está alineado a 8, tiene al menos los bytes de un `TOKEN_DEFAULT_DACL` y lo rellenó
    // `GetTokenInformation` con esa clase; el puntero de la ACL apunta dentro de `buf`, que sigue vivo.
    let current = unsafe { (*buf.as_ptr().cast::<TOKEN_DEFAULT_DACL>()).DefaultDacl };
    let aces = read_aces(current)?;
    let Some(add_marker) = barrier_fix_needed(aces.as_deref(), GENERIC_ALL)? else {
        return Ok(());
    };
    let mut new_acl = with_barrier_aces(current, GENERIC_ALL, add_marker)?;
    let info = TOKEN_DEFAULT_DACL {
        DefaultDacl: new_acl.as_mut_ptr(),
    };
    let size = to_u32(std::mem::size_of::<TOKEN_DEFAULT_DACL>())?;
    // SAFETY: `token` es un handle abierto con `TOKEN_ADJUST_DEFAULT`; `info` es un
    // `TOKEN_DEFAULT_DACL` de `size` bytes con una ACL válida que vive durante la llamada (Windows la
    // copia).
    let ok = unsafe {
        SetTokenInformation(
            token.as_raw_handle(),
            TokenDefaultDacl,
            ptr::from_ref(&info).cast::<c_void>(),
            size,
        )
    };
    if ok == 0 {
        return Err(last_error("SetTokenInformation(TokenDefaultDacl)"));
    }
    Ok(())
}

/// Los identificadores de los hilos de este proceso que hay AHORA, por `CreateToolhelp32Snapshot`.
/// Fallo cerrado: si la instantánea no se puede leer entera o no incluye el hilo que llama, `Err`.
fn own_thread_ids() -> io::Result<Vec<u32>> {
    // SAFETY: `GetCurrentProcessId` no tiene precondiciones.
    let pid = unsafe { GetCurrentProcessId() };
    // SAFETY: `GetCurrentThreadId` no tiene precondiciones.
    let me = unsafe { GetCurrentThreadId() };
    // SAFETY: `TH32CS_SNAPTHREAD` con PID 0 da todos los hilos del sistema; se filtran por PID después.
    let raw = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
    let snapshot = owned_handle(raw).map_err(|e| with_api("CreateToolhelp32Snapshot", e))?;
    let mut entry = THREADENTRY32 {
        dwSize: to_u32(std::mem::size_of::<THREADENTRY32>())?,
        ..THREADENTRY32::default()
    };
    let mut ids = Vec::new();
    // SAFETY: `snapshot` es un handle de instantánea abierto; `entry` tiene `dwSize` puesto y es de salida.
    let mut more = unsafe { Thread32First(snapshot.as_raw_handle(), &mut entry) };
    while more != 0 {
        if entry.th32OwnerProcessID == pid {
            ids.push(entry.th32ThreadID);
        }
        // SAFETY: igual que arriba.
        more = unsafe { Thread32Next(snapshot.as_raw_handle(), &mut entry) };
    }
    // SAFETY: `GetLastError` no tiene precondiciones; se lee justo después de la última llamada.
    let last = unsafe { GetLastError() };
    if last != ERROR_NO_MORE_FILES {
        return Err(io::Error::other(format!(
            "Thread32First/Thread32Next: no se leyeron todos los hilos (código {last})"
        )));
    }
    if !ids.contains(&me) {
        return Err(io::Error::other(
            "la instantánea de hilos no incluye el hilo que llama",
        ));
    }
    Ok(ids)
}

/// Aplica la ACE `D` del marcador a los hilos que YA existen en este proceso. Un hilo que terminó
/// entre la instantánea y abrirlo (`ERROR_INVALID_PARAMETER`) ya no hay que protegerlo; cualquier otro
/// error es `Err`.
fn protect_existing_threads() -> io::Result<()> {
    for tid in own_thread_ids()? {
        // SAFETY: abrir un hilo por identificador con solo `READ_CONTROL` y `WRITE_DAC`.
        let raw = unsafe { OpenThread(READ_CONTROL | WRITE_DAC, 0, tid) };
        let thread = match owned_handle(raw) {
            Ok(thread) => thread,
            Err(e) if e.raw_os_error() == Some(ERROR_INVALID_PARAMETER.cast_signed()) => continue,
            Err(e) => return Err(with_api("OpenThread", e)),
        };
        protect_object(thread.as_raw_handle(), SE_KERNEL_OBJECT, THREAD_ALL_ACCESS)?;
    }
    Ok(())
}

/// SDDL de la DACL por defecto del token del hijo: el usuario, SYSTEM y el SID de inicio de sesión, y
/// NADA sobre el marcador (ver `restricted_token`). Función pura, para comprobarla sin Windows.
fn child_default_dacl_sddl(user: &str, logon: &str) -> String {
    format!("D:(A;;GA;;;{user})(A;;GA;;;SY)(A;;GA;;;{logon})")
}

/// Pone `sddl` como `TokenDefaultDacl` de `token` (con `TOKEN_ADJUST_DEFAULT`). Fallo cerrado.
fn set_token_default_dacl(token: &OwnedHandle, sddl: &str) -> io::Result<()> {
    let sd = sddl_to_descriptor(sddl)?;
    let (mut present, mut defaulted) = (0, 0);
    let mut dacl: *mut ACL = ptr::null_mut();
    // SAFETY: `sd` es un descriptor válido que vive durante la llamada; los tres punteros de salida son
    // válidos.
    let ok = unsafe { GetSecurityDescriptorDacl(sd.0, &mut present, &mut dacl, &mut defaulted) };
    if ok == 0 {
        return Err(last_error("GetSecurityDescriptorDacl"));
    }
    if present == 0 || dacl.is_null() {
        return Err(io::Error::other(
            "el SDDL de la DACL por defecto no dio una DACL",
        ));
    }
    let info = TOKEN_DEFAULT_DACL { DefaultDacl: dacl };
    let size = to_u32(std::mem::size_of::<TOKEN_DEFAULT_DACL>())?;
    // SAFETY: `token` es un handle de token con `TOKEN_ADJUST_DEFAULT`; `info` es un `TOKEN_DEFAULT_DACL`
    // de `size` bytes con una ACL que vive en `sd` durante la llamada (Windows la copia).
    let ok = unsafe {
        SetTokenInformation(
            token.as_raw_handle(),
            TokenDefaultDacl,
            ptr::from_ref(&info).cast::<c_void>(),
            size,
        )
    };
    if ok == 0 {
        return Err(last_error("SetTokenInformation(TokenDefaultDacl del hijo)"));
    }
    Ok(())
}

/// Serializa `protect_own_process` (comprobar y poner la ACE no es atómico).
static PROTECT_LOCK: Mutex<()> = Mutex::new(());

/// Protege al propio proceso del hijo con la barrera (ADR-67): añade `(D;;<todo>;;;<MARKER_SID>)`, la
/// primera, a (1) la DACL por defecto del token (los hilos y objetos NUEVOS nacen protegidos), (2) la
/// DACL del proceso y (3) la de cada hilo que YA existe, para que un hijo con el marcador no pueda
/// abrir el proceso de Dayana ni inyectarse en sus hilos. A cada una le pone también una ACE
/// `(A;;;;;OW)` sin derechos (A3): la `D` no quita los derechos implícitos del dueño (`READ_CONTROL` y
/// `WRITE_DAC`) y el usuario dueño es SID restrictivo del hijo. La llaman el demonio al arrancar y cada
/// `dayana-win-ui`. Idempotente: con la `D` del marcador de acceso total y la `OW` sin derechos ya no
/// toca nada; si falta alguna, la repara.
///
/// Fallo cerrado: cualquier error, también una DACL nula, devuelve `Err` y **quien llama NO debe
/// seguir** (abortar el arranque). El orden importa: primero el token, para que un hilo creado mientras
/// se protegen los demás nazca ya protegido.
// shortcut: un hilo que nace y muere entre la instantánea y `OpenThread` se salta sin más; mejorar
// repitiendo la instantánea hasta que no aparezca ninguno sin proteger.
pub fn protect_own_process() -> io::Result<()> {
    // Mirar y poner la ACE no es atómico: sin esto, dos llamadas a la vez la añadirían dos veces.
    let _once = PROTECT_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    protect_token_default_dacl()?;
    // SAFETY: `GetCurrentProcess` no tiene precondiciones; devuelve un pseudo-handle que no se cierra y
    // que tiene acceso total (también `READ_CONTROL` y `WRITE_DAC`).
    let process = unsafe { GetCurrentProcess() };
    protect_object(process, SE_KERNEL_OBJECT, PROCESS_ALL_ACCESS)?;
    protect_existing_threads()
}

/// Todos los derechos de una estación de ventanas: los nueve específicos (`0x37F`) y
/// `STANDARD_RIGHTS_REQUIRED` (`0xF0000`). Explícitos y sin `GENERIC_ALL`: Windows traduce los genéricos
/// al guardar la ACE y entonces `marker_deny_present` no la reconocería como hecha.
const WINSTA_FULL: u32 = 0x000F_037F;

/// Todos los derechos de un escritorio: los nueve específicos (`0x1FF`) y `STANDARD_RIGHTS_REQUIRED`.
const DESKTOP_FULL: u32 = 0x000F_01FF;

/// Abre `WinSta0` y su escritorio `Default` con `access`. Fallo cerrado: si este proceso no está en
/// `WinSta0`, `OpenDesktopW` abriría el `Default` de OTRA estación, así que es `Err`.
fn open_interactive(access: u32) -> io::Result<(RealStation, RealDesktop)> {
    // SAFETY: sin argumentos; da la estación del proceso, que no se cierra.
    let current = unsafe { GetProcessWindowStation() };
    if current.is_null() {
        return Err(last_error("GetProcessWindowStation"));
    }
    let name = user_object_name(current)?;
    if !name.eq_ignore_ascii_case("WinSta0") {
        return Err(io::Error::other(format!(
            "este proceso no está en la estación interactiva WinSta0 sino en {name:?}"
        )));
    }
    let wide = to_wide(OsStr::new("WinSta0"))?;
    // SAFETY: `wide` termina en NUL y vive durante la llamada.
    let raw = unsafe { OpenWindowStationW(wide.as_ptr(), 0, access) };
    if raw.is_null() {
        return Err(last_error("OpenWindowStationW(WinSta0)"));
    }
    // Se adopta ya: el `Drop` cierra el *handle* aunque falle lo siguiente.
    let station = RealStation {
        raw: raw as usize,
        name,
    };
    let default = to_wide(OsStr::new("Default"))?;
    // SAFETY: `default` termina en NUL y vive durante la llamada; el proceso está en `WinSta0` (arriba).
    let raw = unsafe { OpenDesktopW(default.as_ptr(), 0, 0, access) };
    if raw.is_null() {
        return Err(last_error("OpenDesktopW(Default)"));
    }
    let desktop = RealDesktop {
        raw: raw as usize,
        name: Vec::new(),
    };
    Ok((station, desktop))
}

/// Quita al marcador de la barrera todo acceso a `WinSta0` y a su escritorio `Default` (ADR-67): añade
/// `(D;;<todo>;;;<MARKER_SID>)`, la primera, a la DACL de los dos. Sin esto el hijo, con el SID de inicio
/// de sesión entre sus SID restrictivos, abriría `WinSta0` y desde ahí el escritorio del usuario. Les pone
/// también la `(A;;;;;OW)` sin derechos (A3), por si el dueño es el usuario. Solo lo nota el hijo (lleva
/// el marcador entre sus SID restrictivos); nadie más. Idempotente.
///
/// El demonio la llama al arrancar, junto con `protect_own_process`. Fallo cerrado: cualquier error,
/// también si el proceso no está en `WinSta0`, devuelve `Err` y **quien llama NO debe seguir**. Dura lo
/// que la sesión de inicio y no hay que quitarla.
pub fn protect_interactive_desktop() -> io::Result<()> {
    // Mirar y poner la ACE no es atómico: sin esto, dos llamadas a la vez la añadirían dos veces.
    let _once = PROTECT_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let (station, desktop) = open_interactive(READ_CONTROL | WRITE_DAC)
        .map_err(|e| with_api("abrir WinSta0 y Default con WRITE_DAC", e))?;
    protect_object(station.raw as HANDLE, SE_WINDOW_OBJECT, WINSTA_FULL)
        .map_err(|e| with_api("proteger WinSta0", e))?;
    protect_object(desktop.raw as HANDLE, SE_WINDOW_OBJECT, DESKTOP_FULL)
        .map_err(|e| with_api("proteger WinSta0\\Default", e))
}

/// Las ACE de `aces` sin las que nombran `MARKER_SID` (#85): `None` si ninguna lo nombra (no hay nada que
/// escribir); `Some(resto)` con las demás EN SU ORDEN si alguna lo nombra, sea `D` o `A` y esté o no
/// heredada. Compara el SID entero: `…-1001` no es el marcador `…-1000`.
fn strip_marker_aces(aces: &[AceInfo]) -> Option<Vec<AceInfo>> {
    aces.iter().any(|a| a.sid == MARKER_SID).then(|| {
        aces.iter()
            .filter(|a| a.sid != MARKER_SID)
            .cloned()
            .collect()
    })
}

/// Qué escribir en la DACL de la estación compartida: `Ok(None)` si no hay nada que quitar (DACL nula o
/// sin ACE del marcador), `Ok(Some(resto))` con las ACE que deben quedar, `Err` si no se debe tocar.
/// Fallo cerrado en dos casos: `WinSta0` (la estación del usuario, que lleva la `D` a propósito) y una
/// DACL que solo tuviera ACE del marcador (sin ellas quedaría VACÍA, y una DACL vacía deniega todo).
fn station_dacl_fix(name: &str, aces: Option<&[AceInfo]>) -> io::Result<Option<Vec<AceInfo>>> {
    if name.eq_ignore_ascii_case("WinSta0") {
        return Err(io::Error::other(
            "no se sanea WinSta0: es la estación del usuario y la `D` del marcador es suya",
        ));
    }
    match aces.and_then(strip_marker_aces) {
        Some(rest) if rest.is_empty() => Err(io::Error::other(
            "la DACL de la estación solo tenía ACE del marcador: quitarlas la dejaría vacía",
        )),
        rest => Ok(rest),
    }
}

/// `(descriptor, DACL)` de una ventana (estación o escritorio) abierta con `READ_CONTROL`. La DACL
/// apunta dentro del descriptor, que la libera al soltarse.
fn read_window_dacl(handle: HANDLE) -> io::Result<(LocalMem, *mut ACL)> {
    let mut dacl: *mut ACL = ptr::null_mut();
    let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
    // SAFETY: `handle` es de ventana y con `READ_CONTROL`; los punteros de salida son válidos y los no
    // pedidos son nulos.
    let rc = unsafe {
        GetSecurityInfo(
            handle,
            SE_WINDOW_OBJECT,
            DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            &mut dacl,
            ptr::null_mut(),
            &mut sd,
        )
    };
    let sd = LocalMem(sd);
    if rc != 0 {
        return Err(with_api(
            "GetSecurityInfo(ventana)",
            io::Error::from_raw_os_error(rc.cast_signed()),
        ));
    }
    Ok((sd, dacl))
}

/// Una ACL nueva con TODAS las ACE de `dacl` menos las que nombran `MARKER_SID`, copiadas tal cual (tipo,
/// banderas y máscara) y en su orden: no se reconstruyen desde `AceInfo`, que pierde detalles. Mismo
/// armado que `with_barrier_aces`. `dacl` es una ACL válida y viva, no nula.
fn without_marker_aces(dacl: *const ACL) -> io::Result<NewAcl> {
    // SAFETY: `dacl` no es nulo y, por el contrato, es una ACL válida y viva.
    let count = u32::from(unsafe { (*dacl).AceCount });
    // SAFETY: igual que arriba.
    let revision = u32::from(unsafe { (*dacl).AclRevision }).max(MIN_ACL_REVISION);
    let mut size = to_u32(std::mem::size_of::<ACL>())?;
    let mut kept: Vec<(*const c_void, u32)> = Vec::new();
    for index in 0..count {
        if read_ace(dacl, index)?.sid == MARKER_SID {
            continue;
        }
        let mut raw: *mut c_void = ptr::null_mut();
        // SAFETY: `index` es menor que el `AceCount` de `dacl`, que es válida y viva; `raw` es de salida.
        let ok = unsafe { GetAce(dacl, index, &mut raw) };
        if ok == 0 || raw.is_null() {
            return Err(last_error("GetAce"));
        }
        // SAFETY: `GetAce` devolvió un puntero a una ACE dentro de la ACL, que empieza por su cabecera.
        let header = unsafe { ptr::read_unaligned(raw.cast::<ACE_HEADER>()) };
        size += u32::from(header.AceSize);
        kept.push((raw.cast_const(), u32::from(header.AceSize)));
    }
    // Una ACL mide un múltiplo de 4 bytes.
    let size = size.next_multiple_of(4);
    let words = usize::try_from(size / 4).map_err(|e| io::Error::other(e.to_string()))?;
    let mut acl = NewAcl(vec![0u32; words]);
    // SAFETY: `acl` tiene `size` bytes alineados a 4 y se escribe solo dentro de ellos.
    if unsafe { InitializeAcl(acl.as_mut_ptr(), size, revision) } == 0 {
        return Err(last_error("InitializeAcl"));
    }
    for (ace, ace_size) in kept {
        // SAFETY: `ace` apunta a una ACE de `dacl` (viva) de `ace_size` bytes; `acl` tiene sitio (contado arriba).
        let ok = unsafe { AddAce(acl.as_mut_ptr(), revision, u32::MAX, ace, ace_size) };
        if ok == 0 {
            return Err(last_error("AddAce"));
        }
    }
    Ok(acl)
}

/// Los pasos nuevos de la barrera completa sobre los de `BarrierSys` (token, *job*, asignar, reanudar,
/// terminar). Privado, igual que `BarrierSys`.
trait FullSys: BarrierSys {
    type Station;
    type Desktop;
    type Io;
    /// El entorno mínimo: `system_env` con las rutas de este equipo.
    fn base_env(&self) -> io::Result<Vec<(OsString, OsString)>>;
    /// Memoria y número de procesos del *job* (`JOB_MEMORY_LIMIT`, `JOB_PROCESS_LIMIT`), sin perder
    /// `KILL_ON_JOB_CLOSE`.
    fn limit_job(&self, job: &Self::Job) -> io::Result<()>;
    /// `JOB_UI_RESTRICTIONS`.
    fn restrict_job_ui(&self, job: &Self::Job) -> io::Result<()>;
    /// `CreateWindowStationW` propia del hijo, con nombre nulo (lo forma el sistema) y una DACL mínima:
    /// así `OpenDesktop` y `OpenInputDesktop` del hijo no actúan sobre `WinSta0`, la estación del usuario.
    fn create_window_station(&self) -> io::Result<Self::Station>;
    /// Quita de la DACL de `station` las ACE que nombran `MARKER_SID` (#85, 0xC0000142). Con nombre nulo,
    /// `CreateWindowStationW` puede devolver la estación COMPARTIDA de la sesión de inicio, creada antes
    /// por otro programa (Chromium) copiando la DACL de `WinSta0`, que lleva la `D` del marcador: con ella
    /// el hijo, que tiene el marcador entre sus SID restrictivos, no inicializa `user32`. Solo quita lo
    /// nuestro (ninguna otra ACE ni su orden) y no escribe nada si no hay ninguna. Se llama justo tras
    /// `create_window_station` y antes de `create_desktop`; si falla, la barrera falla cerrada.
    fn sanitize_window_station(&self, station: &Self::Station) -> io::Result<()>;
    /// `CreateDesktopW` con `desktop_name` al azar, DENTRO de `station`. El proceso vuelve a su
    /// estación de siempre aunque falle.
    fn create_desktop(&self, station: &Self::Station) -> io::Result<Self::Desktop>;
    /// Tuberías de stdout y stderr y el NUL de stdin.
    fn create_io(&self) -> io::Result<Self::Io>;
    /// Como `create_io`, pero con una tubería de stdin (extremo de escritura para el padre) en vez del
    /// NUL. La barrera piped necesita alimentar al hijo.
    fn create_io_piped(&self) -> io::Result<Self::Io>;
    /// Como `limit_job`, pero con la memoria pedida (`memory_limit`) en vez de `JOB_MEMORY_LIMIT`.
    fn limit_job_with(&self, job: &Self::Job, memory_limit: usize) -> io::Result<()>;
    /// Los 3 *handles* estándar del hijo, `[stdin, stdout, stderr]`, ya heredables.
    fn std_handles(&self, io: &Self::Io) -> io::Result<[usize; 3]>;
    /// `CreateProcessAsUserW` suspendido con `STARTUPINFOEXW`: `HANDLE_LIST` con SOLO `handles`,
    /// `lpDesktop`, entorno, carpeta, `CREATE_NO_WINDOW` y `CREATE_UNICODE_ENVIRONMENT`.
    fn create_suspended_full(
        &self,
        token: &Self::Token,
        desktop: &Self::Desktop,
        handles: [usize; 3],
        launch: Launch<'_>,
    ) -> io::Result<Self::Proc>;
    /// Cierra en el padre los extremos de la tubería que ya tiene el hijo (si no, la lectura no acaba).
    fn release_child_ends(&self, io: &mut Self::Io);
}

/// Lo que `create_suspended_full` necesita además del token, el escritorio y los *handles*.
struct Launch<'a> {
    exe: &'a Path,
    /// Línea de órdenes (`build_command_line`), terminada en NUL.
    cmdline: &'a mut [u16],
    /// `env_block`.
    env: &'a [u16],
    cwd: &'a Path,
}

/// Lo que deja `barrier_with`. El orden de los campos es el de cierre: primero el *job* (mata el
/// árbol), después el escritorio y por último su estación de ventanas.
struct Launched<S: FullSys> {
    job: S::Job,
    desktop: S::Desktop,
    station: S::Station,
    process: S::Proc,
    io: S::Io,
}

/// Una ruta UNC (`\\servidor\…` o `//servidor/…`, también `\\?\`) es `InvalidInput`: el ejecutable o
/// la carpeta serían de otra máquina y abrirlos puede mandar las credenciales de NTLM a un servidor ajeno.
fn reject_unc(path: &Path) -> io::Result<()> {
    let wide: Vec<u16> = path.as_os_str().encode_wide().take(2).collect();
    let (back, fwd) = (u16::from(b'\\'), u16::from(b'/'));
    if wide == [back, back] || wide == [fwd, fwd] {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("ruta de red (UNC) no admitida: {}", path.display()),
        ));
    }
    Ok(())
}

/// Orden fijo: se valida `spec` (sin tocar Win32) → `base_env` → token → *job* → límites →
/// `restrict_job_ui` → estación de ventanas → escritorio → tuberías → `std_handles` → crear suspendido → `release_child_ends`
/// → asignar → reanudar. Fallo cerrado: si falla un paso, no se reanuda nada; si el proceso ya existe,
/// se termina; y todo lo creado se suelta.
///
/// `memory_limit` a `None` es el camino de `barrier_spawn`: stdin al NUL y la memoria del *job*
/// (`JOB_MEMORY_LIMIT`). Con `Some(bytes)` es el camino piped: tubería de stdin y esa memoria.
fn barrier_with_io<S: FullSys>(
    sys: &S,
    spec: &BarrierSpec,
    memory_limit: Option<usize>,
) -> io::Result<Launched<S>> {
    // Todo lo malo de `spec` se rechaza antes de tocar Win32.
    reject_unc(&spec.exe)?;
    reject_unc(&spec.cwd)?;
    let mut cmdline = build_command_line(&spec.exe, &spec.args)?;
    check_input_path(&spec.cwd)?;
    to_wide(spec.cwd.as_os_str())?;
    env_block(&spec.env)?;
    // El entorno de quien llama se añade al mínimo; si pisa una variable del mínimo, `env_block` falla.
    let mut vars = sys.base_env()?;
    vars.extend(spec.env.iter().cloned());
    let env = env_block(&vars)?;

    let token = sys.restricted_token()?;
    let job = sys.create_job()?;
    match memory_limit {
        Some(memory_limit) => sys.limit_job_with(&job, memory_limit)?,
        None => sys.limit_job(&job)?,
    }
    sys.restrict_job_ui(&job)?;
    let station = sys.create_window_station()?;
    sys.sanitize_window_station(&station)?;
    let desktop = sys.create_desktop(&station)?;
    let mut io = match memory_limit {
        Some(_) => sys.create_io_piped()?,
        None => sys.create_io()?,
    };
    let handles = sys.std_handles(&io)?;
    let process = sys.create_suspended_full(
        &token,
        &desktop,
        handles,
        Launch {
            exe: &spec.exe,
            cmdline: &mut cmdline,
            env: &env,
            cwd: &spec.cwd,
        },
    )?;
    sys.release_child_ends(&mut io);
    if let Err(err) = sys
        .assign(&job, &process)
        .and_then(|()| sys.resume(&process))
    {
        // Nunca se reanuda un proceso que no quedó bajo el job.
        return Err(with_terminate(err, sys.terminate(&process)));
    }
    Ok(Launched {
        job,
        desktop,
        station,
        process,
        io,
    })
}

/// Barrera completa por el camino de stdin al NUL (`barrier_spawn`).
fn barrier_with<S: FullSys>(sys: &S, spec: &BarrierSpec) -> io::Result<Launched<S>> {
    barrier_with_io(sys, spec, None)
}

/// Como `barrier_with`, pero con tubería de stdin (el padre la recibe del `Launched`) y la memoria
/// pedida en el *job*.
fn barrier_with_piped<S: FullSys>(
    sys: &S,
    spec: &BarrierSpec,
    memory_limit: usize,
) -> io::Result<Launched<S>> {
    barrier_with_io(sys, spec, Some(memory_limit))
}

/// Derechos del escritorio privado: leer y escribir objetos, crear ventanas y menús y enumerar
/// (`0x01 | 0x02 | 0x04 | 0x40 | 0x80`), más `READ_CONTROL`. Sin `DESKTOP_SWITCHDESKTOP` (no puede ser el
/// activo) y sin `HOOKCONTROL`, `JOURNALRECORD` y `JOURNALPLAYBACK` (0x08, 0x10 y 0x20): el hijo no
/// necesita *hooks* ni diarios, y con ellos podría observar o inyectar entrada.
const DESKTOP_RIGHTS: u32 = 0x0002_00C7;

/// Derechos de la estación de ventanas propia del hijo: `READ_CONTROL`, `WINSTA_ACCESSGLOBALATOMS` y
/// `WINSTA_READATTRIBUTES` (`0x20 | 0x02`), lo que `user32` pide al arrancar. Sin `WINSTA_ENUMDESKTOPS`,
/// `CREATEDESKTOP`, `READSCREEN`, `ACCESSCLIPBOARD`, `EXITWINDOWS` ni `WRITEATTRIBUTES`.
const STATION_RIGHTS: u32 = 0x0002_0022;

/// Derechos del USUARIO sobre la estación: `STATION_RIGHTS` y `WINSTA_CREATEDESKTOP` (`0x08`). El segundo
/// hijo que reabre la misma estación (nombre nulo = una por sesión de inicio) necesita crear su escritorio
/// dentro. Que el hijo, con el usuario entre sus SID restrictivos, también lo tenga en SU estación es
/// aceptable: `JOB_OBJECT_UILIMIT_DESKTOP` del *job* le impide `CreateDesktop`.
const STATION_USER_RIGHTS: u32 = STATION_RIGHTS | 0x0000_0008;

/// Acceso que pide el creador (y quien reabre): solo lo necesario, `READ_CONTROL` (`0x20000`),
/// `WINSTA_READATTRIBUTES` (`0x02`, para `UOI_NAME`) y `WINSTA_CREATEDESKTOP` (`0x08`), no `GENERIC_ALL`.
const STATION_CREATOR_ACCESS: u32 = 0x0002_0000 | 0x0000_0002 | 0x0000_0008;

/// Estación de ventanas propia del hijo (`CreateWindowStationW`); `CloseWindowStation` al soltarla. El
/// *handle* se guarda como `usize` para que `BarrierChild` siga siendo `Send`.
#[derive(Debug)]
struct RealStation {
    raw: usize,
    /// Nombre que le dio el sistema (`Service-0x…-…$`), para `lpDesktop`.
    name: String,
}

/// Envuelve un fallo al crear la estación con un mensaje claro: no se lanza nada (falla cerrado).
fn station_error(e: io::Error) -> io::Error {
    io::Error::new(
        e.kind(),
        format!("no se pudo crear la estación de ventanas propia de la barrera: {e}"),
    )
}

impl Drop for RealStation {
    fn drop(&mut self) {
        // SAFETY: `raw` es un `HWINSTA` que devolvió `CreateWindowStationW` y que nadie más cierra; el
        // proceso ya no la tiene como estación propia (`StationSwap` volvió a la de antes). Cierra solo
        // este *handle*: si el sistema devolvió una estación compartida con otro hijo vivo, esa sigue
        // abierta mientras el otro tenga el suyo (cuenta de referencias). El valor se descarta porque
        // en `Drop` no hay a quién informar.
        unsafe { CloseWindowStation(self.raw as HANDLE) };
    }
}

/// `UOI_NAME` de un escritorio o una estación de ventanas.
fn user_object_name(handle: HANDLE) -> io::Result<String> {
    let mut buf = [0u16; 256];
    let mut needed = 0u32;
    // SAFETY: `handle` es un objeto de `user32` válido; `buf` mide 512 bytes y vive durante la llamada.
    let ok = unsafe {
        GetUserObjectInformationW(handle, UOI_NAME, buf.as_mut_ptr().cast(), 512, &mut needed)
    };
    if ok == 0 {
        return Err(last_error("GetUserObjectInformationW"));
    }
    let len = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
    Ok(String::from_utf16_lossy(&buf[..len]))
}

/// Pone otra estación de ventanas como la del proceso y, al soltarla, vuelve a la de antes: `CreateDesktopW`
/// crea en la estación del proceso. Siempre bajo `spawn_lock` (lo toma `barrier_spawn`).
// shortcut: mientras dura el cambio, otro hilo que toque `user32` por primera vez se conectaría a la
// estación del hijo; el demonio lo evita con `spawn_lock` y con hilos que ya tienen su escritorio. Mejorar
// si algún hilo del demonio crea ventanas a destiempo.
struct StationSwap {
    previous: usize,
    restored: bool,
}

impl StationSwap {
    fn to(station: &RealStation) -> io::Result<Self> {
        // SAFETY: sin argumentos; devuelve la estación del proceso (no hay que cerrarla).
        let previous = unsafe { GetProcessWindowStation() };
        if previous.is_null() {
            return Err(last_error("GetProcessWindowStation"));
        }
        // SAFETY: `station.raw` es un `HWINSTA` abierto y vivo mientras dure el cambio.
        let ok = unsafe { SetProcessWindowStation(station.raw as HANDLE) };
        if ok == 0 {
            return Err(last_error("SetProcessWindowStation"));
        }
        Ok(Self {
            previous: previous as usize,
            restored: false,
        })
    }

    /// Vuelve a la estación de antes y cuenta si falló (el `Drop` no puede).
    fn restore(&mut self) -> io::Result<()> {
        if self.restored {
            return Ok(());
        }
        // SAFETY: `previous` es la estación del proceso antes del cambio; sigue abierta.
        let ok = unsafe { SetProcessWindowStation(self.previous as HANDLE) };
        if ok == 0 {
            return Err(last_error("SetProcessWindowStation (volver a la de antes)"));
        }
        self.restored = true;
        Ok(())
    }
}

impl Drop for StationSwap {
    fn drop(&mut self) {
        // Solo hace algo si se llegó aquí sin `restore` (un pánico): el camino normal sí devuelve el
        // error. Aquí no hay a quién, y el fallo no se puede callar del todo.
        if let Err(err) = self.restore() {
            eprintln!("dayana-win32: {err}");
        }
    }
}

/// Escritorio privado (`CreateDesktopW`); `CloseDesktop` al soltarlo. El *handle* se guarda como
/// `usize` para que `BarrierChild` siga siendo `Send`.
#[derive(Debug)]
struct RealDesktop {
    raw: usize,
    /// `estación\escritorio` en UTF-16 terminado en NUL, para `lpDesktop`.
    name: Vec<u16>,
}

impl Drop for RealDesktop {
    fn drop(&mut self) {
        // SAFETY: `raw` es un `HDESK` que devolvió `CreateDesktopW` y que nadie más cierra. Si el cierre
        // falla, solo queda registrarlo: en `Drop` no hay a quién devolver un error.
        let ok = unsafe { CloseDesktop(self.raw as HANDLE) };
        if ok == 0 {
            let os_err = io::Error::last_os_error();
            tracing::warn!(
                error = %os_err,
                "no se pudo cerrar el escritorio privado"
            );
        }
    }
}

/// Las tuberías del hijo. Los extremos de lectura son del padre; los del hijo (`stdin`, `stdout`,
/// `stderr`) se cierran en el padre en cuanto el hijo existe.
struct RealIo {
    stdout_read: OwnedHandle,
    stderr_read: OwnedHandle,
    child_ends: Option<[OwnedHandle; 3]>,
    /// Extremo de escritura de la tubería de stdin, solo en el camino piped. Se queda en el padre
    /// (quien escribe) y no se hereda; al soltarlo, el hijo ve el final de la entrada.
    stdin_write: Option<OwnedHandle>,
}

/// Una tubería anónima, `(lectura, escritura)`, sin heredar.
fn make_pipe() -> io::Result<(OwnedHandle, OwnedHandle)> {
    let (mut read, mut write): (HANDLE, HANDLE) = (ptr::null_mut(), ptr::null_mut());
    // SAFETY: los dos punteros de salida son válidos; sin atributos de seguridad (nulos: no heredable).
    let ok = unsafe { CreatePipe(&mut read, &mut write, ptr::null(), 0) };
    if ok == 0 {
        return Err(last_error("CreatePipe"));
    }
    // Los dos existen ya: se adoptan antes de mirar nada para que no se pierdan.
    let (read, write) = (adopt_handle(read), adopt_handle(write));
    match (read, write) {
        (Some(read), Some(write)) => Ok((read, write)),
        _ => Err(io::Error::other("CreatePipe no devolvió los dos handles")),
    }
}

/// Marca el *handle* como heredable: es lo único que lo hace candidato a `HANDLE_LIST`.
fn set_inheritable(handle: &OwnedHandle) -> io::Result<()> {
    // SAFETY: `handle` es un handle abierto; solo se cambia la marca de herencia.
    let ok = unsafe {
        SetHandleInformation(
            handle.as_raw_handle(),
            HANDLE_FLAG_INHERIT,
            HANDLE_FLAG_INHERIT,
        )
    };
    if ok == 0 {
        return Err(last_error("SetHandleInformation"));
    }
    Ok(())
}

/// `PROC_THREAD_ATTRIBUTE_LIST` con un solo atributo; `DeleteProcThreadAttributeList` al soltarla.
struct AttrList(Vec<u64>);

impl AttrList {
    fn as_ptr(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        self.0.as_mut_ptr().cast()
    }

    /// Lista con `PROC_THREAD_ATTRIBUTE_HANDLE_LIST` = exactamente `handles`. `handles` tiene que
    /// vivir hasta que se cree el proceso.
    fn handle_list(handles: &mut [HANDLE; 3]) -> io::Result<Self> {
        let mut size = 0usize;
        // SAFETY: primera pasada: lista nula y tamaño 0; `size` es de salida.
        let ok = unsafe { InitializeProcThreadAttributeList(ptr::null_mut(), 1, 0, &mut size) };
        // SAFETY: `GetLastError` no tiene precondiciones.
        let last = unsafe { GetLastError() };
        if ok != 0 || last != ERROR_INSUFFICIENT_BUFFER || size == 0 {
            return Err(io::Error::other(format!(
                "InitializeProcThreadAttributeList no dio el tamaño (código {last})"
            )));
        }
        // `u64` para que quede alineada.
        let mut buf = vec![0u64; size.div_ceil(std::mem::size_of::<u64>())];
        // SAFETY: `buf` tiene al menos `size` bytes escribibles y alineados, y vive durante la llamada.
        let ok =
            unsafe { InitializeProcThreadAttributeList(buf.as_mut_ptr().cast(), 1, 0, &mut size) };
        if ok == 0 {
            return Err(last_error("InitializeProcThreadAttributeList"));
        }
        // Desde aquí la lista está inicializada y `Drop` la borra.
        let mut list = Self(buf);
        let bytes = std::mem::size_of_val(handles);
        // SAFETY: `list` está inicializada con capacidad para 1 atributo; `handles` tiene `bytes` bytes
        // y el contrato de la función obliga a que viva hasta crear el proceso.
        let ok = unsafe {
            UpdateProcThreadAttribute(
                list.as_ptr(),
                0,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                handles.as_ptr().cast::<c_void>(),
                bytes,
                ptr::null_mut(),
                ptr::null(),
            )
        };
        if ok == 0 {
            return Err(last_error("UpdateProcThreadAttribute"));
        }
        Ok(list)
    }
}

impl Drop for AttrList {
    fn drop(&mut self) {
        // SAFETY: la lista se inicializó con éxito (solo se construye así) y no se usa después.
        unsafe { DeleteProcThreadAttributeList(self.as_ptr()) };
    }
}

impl FullSys for RealSys {
    type Station = RealStation;
    type Desktop = RealDesktop;
    type Io = RealIo;

    fn base_env(&self) -> io::Result<Vec<(OsString, OsString)>> {
        let system32 = system_dir()?;
        let root = system32
            .parent()
            .ok_or_else(|| io::Error::other("la carpeta del sistema no tiene carpeta madre"))?;
        // La carpeta de ADR-68 para las entradas temporales de los hijos (la crea el instalador con su
        // DACL: el marcador solo la lee), nunca el `Temp` del usuario ni el del padre.
        // shortcut: una carpeta común a todas las ejecuciones; la de cada ejecución
        // (`Dayana-tmp\<aleatorio>\`, que se borra al terminar) va en T2.
        let temp = known_folder(KnownFolder::LocalAppData)?.join("Dayana-tmp");
        Ok(system_env(&system32, root, &temp))
    }

    fn limit_job(&self, job: &OwnedHandle) -> io::Result<()> {
        self.limit_job_with(job, JOB_MEMORY_LIMIT)
    }

    fn restrict_job_ui(&self, job: &OwnedHandle) -> io::Result<()> {
        let info = JOBOBJECT_BASIC_UI_RESTRICTIONS {
            UIRestrictionsClass: JOB_UI_RESTRICTIONS,
        };
        let size = to_u32(std::mem::size_of::<JOBOBJECT_BASIC_UI_RESTRICTIONS>())?;
        // SAFETY: `job` es un handle de job abierto; `info` es una estructura inicializada de `size`
        // bytes que vive durante la llamada.
        let ok = unsafe {
            SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectBasicUIRestrictions,
                ptr::from_ref(&info).cast::<c_void>(),
                size,
            )
        };
        if ok == 0 {
            return Err(last_error("SetInformationJobObject (interfaz)"));
        }
        Ok(())
    }

    fn create_window_station(&self) -> io::Result<RealStation> {
        // Solo el usuario, SYSTEM y el SID de inicio de sesión, con los derechos de `STATION_RIGHTS`: el
        // token restringido se comprueba contra sus SID restrictivos y el usuario es también el normal.
        let token = open_own_token(TOKEN_QUERY)?;
        let (user, logon) = (current_user_sid()?, logon_sid(&token)?);
        // La etiqueta Baja va SIEMPRE, también para un hijo Medio: la estación sin nombre se comparte por
        // sesión de inicio y conserva la de quien la creó (#85). No abre nada a un hijo Medio ni da más
        // derechos: la DACL es la misma y dentro solo viven escritorios de la barrera, cada uno con su
        // propia etiqueta; el *job* ya veta el portapapeles, los átomos globales y crear escritorios.
        let sd = sddl_to_descriptor(&format!(
            "D:(A;;{STATION_USER_RIGHTS:#x};;;{user})(A;;{STATION_RIGHTS:#x};;;SY)(A;;{STATION_RIGHTS:#x};;;{logon}){LOW_LABEL}"
        ))
        .map_err(station_error)?;
        let attrs = SECURITY_ATTRIBUTES {
            nLength: to_u32(std::mem::size_of::<SECURITY_ATTRIBUTES>())?,
            lpSecurityDescriptor: sd.0,
            bInheritHandle: 0,
        };
        // Un usuario normal no puede crear una estación CON NOMBRE (Chromium, en su «alternate window
        // station», y la documentación de `CreateWindowStationW`): con `lpwinsta = NULL` el sistema forma
        // el nombre con el identificador de la sesión de inicio (`Service-0x…-…$`) y eso sí se permite.
        // Con nombre nulo la estación es por sesión de inicio: si otro hijo sigue vivo, el sistema
        // puede devolver ESA estación (`ERROR_ALREADY_EXISTS`) sin aplicar de nuevo la DACL. Vale: cada
        // hijo tiene su propio escritorio `dayana-…` dentro, y `CloseWindowStation` solo cierra nuestro
        // *handle*. Por eso se pide solo `STATION_CREATOR_ACCESS`, que la DACL da al usuario: así quien
        // reabre la estación pasa la comprobación de acceso.
        // SAFETY: `lpwinsta` nulo es válido; `attrs` y su descriptor viven durante la llamada. El
        // creador de un objeto nuevo recibe lo que pide aunque la DACL sea más corta, y a quien lo
        // reabre se le comprueba contra esa DACL, que cubre `STATION_CREATOR_ACCESS`.
        let raw = unsafe { CreateWindowStationW(ptr::null(), 0, STATION_CREATOR_ACCESS, &attrs) };
        if raw.is_null() {
            return Err(station_error(last_error("CreateWindowStationW")));
        }
        // Se adopta ya: si leer el nombre falla, el `Drop` cierra el *handle*.
        let mut station = RealStation {
            raw: raw as usize,
            name: String::new(),
        };
        station.name = user_object_name(raw).map_err(station_error)?;
        Ok(station)
    }

    fn sanitize_window_station(&self, station: &RealStation) -> io::Result<()> {
        // Se lee con el *handle* del creador (tiene `READ_CONTROL`); si no hay ACE nuestra no se escribe
        // nada, y así no hace falta `WRITE_DAC`, que la DACL de una estación ya creada por la barrera
        // no da al usuario.
        // shortcut: carrera leer-modificar-escribir de la DACL (SetSecurityInfo reemplaza todo), ventana de
        // microsegundos, releer justo antes de escribir si apareciera un problema.
        let (_sd, dacl) = read_window_dacl(station.raw as HANDLE)?;
        let Some(rest) = station_dacl_fix(&station.name, read_aces(dacl)?.as_deref())? else {
            return Ok(());
        };
        let mut new_acl = without_marker_aces(dacl)?;
        // `WRITE_DAC` no va en `STATION_CREATOR_ACCESS` (pedirlo en `CreateWindowStationW` fallaría contra una
        // estación ajena o nuestra con DACL mínima): se reabre por nombre solo para este paso.
        let wide = to_wide(OsStr::new(&station.name))?;
        // SAFETY: `wide` termina en NUL y vive durante la llamada.
        let raw = unsafe { OpenWindowStationW(wide.as_ptr(), 0, READ_CONTROL | WRITE_DAC) };
        if raw.is_null() {
            return Err(last_error("OpenWindowStationW(READ_CONTROL | WRITE_DAC)"));
        }
        // Se adopta ya: el `Drop` cierra el *handle*.
        let writable = RealStation {
            raw: raw as usize,
            name: String::new(),
        };
        // SAFETY: `writable.raw` es una estación abierta con `WRITE_DAC`; `new_acl` es una ACL válida que
        // vive durante la llamada; los demás componentes son nulos.
        let rc = unsafe {
            SetSecurityInfo(
                writable.raw as HANDLE,
                SE_WINDOW_OBJECT,
                DACL_SECURITY_INFORMATION,
                ptr::null_mut(),
                ptr::null_mut(),
                new_acl.as_mut_ptr(),
                ptr::null_mut(),
            )
        };
        if rc != 0 {
            return Err(with_api(
                "SetSecurityInfo(estación)",
                io::Error::from_raw_os_error(rc.cast_signed()),
            ));
        }
        // Se vuelve a leer: si el marcador sigue, el hijo fallaría con 0xC0000142, así que no se lanza; y si
        // el resto de la DACL no quedó tal cual, tampoco (se habría perdido o cambiado algo ajeno).
        let (_sd, dacl) = read_window_dacl(writable.raw as HANDLE)?;
        let after = read_aces(dacl)?;
        if after
            .as_ref()
            .is_some_and(|a| strip_marker_aces(a).is_some())
        {
            return Err(io::Error::other(
                "la DACL de la estación sigue nombrando al marcador tras quitarlo",
            ));
        }
        if after.as_ref() != Some(&rest) {
            return Err(io::Error::other(
                "la DACL de la estación no quedó igual que antes salvo las ACE del marcador",
            ));
        }
        Ok(())
    }

    fn create_desktop(&self, station: &RealStation) -> io::Result<RealDesktop> {
        let short = desktop_name(random_bytes::<8>()?);
        let name = to_wide(OsStr::new(&format!("{}\\{short}", station.name)))?;
        let short = to_wide(OsStr::new(&short))?;
        // El usuario y el SID de inicio de sesión (que van en el token restringido) lo usan: el acceso del
        // token restringido se comprueba contra sus SID restrictivos, que incluyen a los dos. SYSTEM lo
        // necesita para conectar el hilo del hijo a `user32` (si falta, 0xC0000142).
        let token = open_own_token(TOKEN_QUERY)?;
        let (user, logon) = (current_user_sid()?, logon_sid(&token)?);
        let label = self.desktop_label();
        let sd = sddl_to_descriptor(&format!(
            "D:(A;;{DESKTOP_RIGHTS:#x};;;{user})(A;;{DESKTOP_RIGHTS:#x};;;SY)(A;;{DESKTOP_RIGHTS:#x};;;{logon}){label}"
        ))?;
        let attrs = SECURITY_ATTRIBUTES {
            nLength: to_u32(std::mem::size_of::<SECURITY_ATTRIBUTES>())?,
            lpSecurityDescriptor: sd.0,
            bInheritHandle: 0,
        };
        // `CreateDesktopW` crea en la estación del proceso: se cambia a la del hijo y se vuelve siempre.
        let mut swap = StationSwap::to(station)?;
        // SAFETY: `short` termina en NUL; `attrs` y su descriptor viven durante la llamada; sin
        // dispositivo ni modo gráfico (nulos).
        let raw = unsafe {
            CreateDesktopW(
                short.as_ptr(),
                ptr::null(),
                ptr::null(),
                0,
                DESKTOP_RIGHTS,
                &attrs,
            )
        };
        let created = if raw.is_null() {
            Err(last_error("CreateDesktopW"))
        } else {
            // Se adopta ya: si volver a la estación falla, el `Drop` lo cierra.
            Ok(RealDesktop {
                raw: raw as usize,
                name,
            })
        };
        swap.restore()?;
        created
    }

    fn create_io(&self) -> io::Result<RealIo> {
        let (stdout_read, stdout_write) = make_pipe()?;
        let (stderr_read, stderr_write) = make_pipe()?;
        let nul = to_wide(OsStr::new("NUL"))?;
        // SAFETY: `nul` termina en NUL y vive durante la llamada; sin atributos de seguridad ni
        // plantilla (nulos).
        let raw = unsafe {
            CreateFileW(
                nul.as_ptr(),
                GENERIC_READ,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                ptr::null(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                ptr::null_mut(),
            )
        };
        let stdin = owned_handle(raw).map_err(|e| with_api("CreateFileW(NUL)", e))?;
        Ok(RealIo {
            stdout_read,
            stderr_read,
            child_ends: Some([stdin, stdout_write, stderr_write]),
            stdin_write: None,
        })
    }

    fn create_io_piped(&self) -> io::Result<RealIo> {
        // Igual que `create_io`, pero el stdin del hijo es el extremo de LECTURA de una tubería; el de
        // escritura se queda en el padre y no se hereda.
        let (stdin_read, stdin_write) = make_pipe()?;
        let (stdout_read, stdout_write) = make_pipe()?;
        let (stderr_read, stderr_write) = make_pipe()?;
        Ok(RealIo {
            stdout_read,
            stderr_read,
            child_ends: Some([stdin_read, stdout_write, stderr_write]),
            stdin_write: Some(stdin_write),
        })
    }

    fn limit_job_with(&self, job: &OwnedHandle, memory_limit: usize) -> io::Result<()> {
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
            | JOB_OBJECT_LIMIT_JOB_MEMORY
            | JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
        info.BasicLimitInformation.ActiveProcessLimit = JOB_PROCESS_LIMIT;
        info.JobMemoryLimit = memory_limit;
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
            return Err(last_error("SetInformationJobObject (límites)"));
        }
        Ok(())
    }

    fn std_handles(&self, io: &RealIo) -> io::Result<[usize; 3]> {
        let ends = io
            .child_ends
            .as_ref()
            .ok_or_else(|| io::Error::other("los extremos del hijo ya se cerraron"))?;
        for end in ends {
            set_inheritable(end)?;
        }
        Ok(ends.each_ref().map(|h| h.as_raw_handle() as usize))
    }

    fn create_suspended_full(
        &self,
        token: &OwnedHandle,
        desktop: &RealDesktop,
        handles: [usize; 3],
        launch: Launch<'_>,
    ) -> io::Result<RealProc> {
        let exe_wide = to_wide(launch.exe.as_os_str())?;
        let cwd_wide = to_wide(launch.cwd.as_os_str())?;
        let mut desktop_name = desktop.name.clone();
        let mut list = handles.map(|h| h as HANDLE);
        let mut attrs = AttrList::handle_list(&mut list)?;
        let mut startup = STARTUPINFOEXW::default();
        startup.StartupInfo.cb = to_u32(std::mem::size_of::<STARTUPINFOEXW>())?;
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        startup.StartupInfo.hStdInput = list[0];
        startup.StartupInfo.hStdOutput = list[1];
        startup.StartupInfo.hStdError = list[2];
        startup.StartupInfo.lpDesktop = desktop_name.as_mut_ptr();
        startup.lpAttributeList = attrs.as_ptr();
        let mut info = PROCESS_INFORMATION::default();
        // SAFETY: `token` es un token primario abierto; `exe_wide`, `cwd_wide`, `desktop_name` y
        // `cmdline` terminan en NUL y viven durante la llamada (`cmdline` es escribible, como exige la
        // API); `launch.env` es un bloque Unicode con su NUL doble final; `startup` es un
        // `STARTUPINFOEXW` con `cb` de ese tamaño y `attrs` y `list` (los 3 handles heredables) siguen
        // vivos; `bInheritHandles` es TRUE pero `HANDLE_LIST` limita la herencia a esos 3; el puntero
        // a `startup` entero es válido para leer un `STARTUPINFOEXW` (su primer campo es el
        // `STARTUPINFOW`, y con `EXTENDED_STARTUPINFO_PRESENT` Windows lo lee como el extendido);
        // `info` es de salida.
        let ok = unsafe {
            CreateProcessAsUserW(
                token.as_raw_handle(),
                exe_wide.as_ptr(),
                launch.cmdline.as_mut_ptr(),
                ptr::null(),
                ptr::null(),
                1,
                CREATE_SUSPENDED
                    | EXTENDED_STARTUPINFO_PRESENT
                    | CREATE_UNICODE_ENVIRONMENT
                    | CREATE_NO_WINDOW,
                launch.env.as_ptr().cast::<c_void>(),
                cwd_wide.as_ptr(),
                ptr::from_ref(&startup).cast::<STARTUPINFOW>(),
                &mut info,
            )
        };
        if ok == 0 {
            return Err(last_error("CreateProcessAsUserW"));
        }
        adopt_proc(&info)
    }

    fn release_child_ends(&self, io: &mut RealIo) {
        io.child_ends = None;
    }
}

/// Proceso hijo lanzado con la barrera completa. Al soltarlo se cierra el *job* (`KILL_ON_JOB_CLOSE`
/// mata el árbol) y después el escritorio: el orden de los campos es el de cierre.
///
/// Quien lo use tiene que leer stdout y stderr A LA VEZ (un hilo por tubería): si lee una y la otra se
/// llena, el hijo se bloquea escribiendo. Tras `wait`, tiene que llamar a `kill()` ANTES de esperar el
/// final de los lectores, porque un nieto puede tener las tuberías abiertas y seguir vivo.
#[derive(Debug)]
#[must_use = "al soltar el BarrierChild se mata el proceso y su árbol (KILL_ON_JOB_CLOSE)"]
pub struct BarrierChild {
    job: OwnedHandle,
    /// Solo se guardan para cerrarlos al soltar el hijo, en este orden: el escritorio y su estación.
    _desktop: RealDesktop,
    _station: RealStation,
    process: OwnedHandle,
    stdout: Option<File>,
    stderr: Option<File>,
    /// Extremo de escritura de stdin, solo cuando se pidió tubería (`barrier_spawn_piped`).
    stdin: Option<File>,
}

impl BarrierChild {
    /// El extremo de lectura de stdout. Solo la primera vez; después `None`.
    pub fn take_stdout(&mut self) -> Option<File> {
        self.stdout.take()
    }

    /// El extremo de lectura de stderr. Solo la primera vez; después `None`.
    pub fn take_stderr(&mut self) -> Option<File> {
        self.stderr.take()
    }

    /// El extremo de escritura de stdin, solo si el hijo se lanzó pidiendo tubería (`barrier_spawn_piped`).
    /// Solo la primera vez; después `None`. Al soltarlo se cierra la tubería y el hijo ve el final.
    pub fn take_stdin(&mut self) -> Option<File> {
        self.stdin.take()
    }

    /// Como `RestrictedChild::wait`: espera como mucho `timeout` y da el código de salida; si vence,
    /// `Err(TimedOut)`. El código `STATUS_DLL_INIT_FAILED` (0xC0000142) quiere decir que el hijo no pudo
    /// iniciar dentro de la barrera (escritorio o token), no que el comando fallara.
    pub fn wait(&self, timeout: Duration) -> io::Result<u32> {
        wait_process(&self.process, timeout)
    }

    /// Mata el árbol entero con `TerminateJobObject`. Después, `wait` acaba enseguida. Lo que muere así
    /// termina con el código 1: quien llama sabe si mató él (no es un código del propio comando).
    pub fn kill(&self) -> io::Result<()> {
        // SAFETY: `job` es un handle de job abierto con `JOB_OBJECT_TERMINATE`.
        let ok = unsafe { TerminateJobObject(self.job.as_raw_handle(), 1) };
        if ok == 0 {
            return Err(last_error("TerminateJobObject"));
        }
        Ok(())
    }
}

/// Código de salida de un hijo que no pudo iniciar `user32` u otra DLL dentro de la barrera (escritorio o
/// token mal). Ver `BarrierChild::wait`.
pub const STATUS_DLL_INIT_FAILED: u32 = 0xC000_0142;

/// Serializa los lanzamientos de procesos del demonio en Windows (SEC M1, RR 2). Entre `create_io` y
/// `release_child_ends`, el proceso tiene *handles* heredables (los extremos de las tuberías del hijo);
/// otro hilo que lance un hijo con `bInheritHandles` y sin `HANDLE_LIST` los heredaría y la lectura
/// nunca vería el final.
static SPAWN_LOCK: Mutex<()> = Mutex::new(());

/// Toma el cerrojo de lanzamientos. **CUALQUIER otro lanzamiento de procesos del demonio en Windows**
/// (`std::process::Command`, `tokio::process`, `CreateProcess` directo) tiene que tomarlo mientras
/// lanza, o puede heredar los extremos de tubería de un `barrier_spawn` en curso. `barrier_spawn` ya lo
/// toma: quien lo tenga NO debe llamar a `barrier_spawn` (no es reentrante: se bloquearía). Un cerrojo
/// envenenado (un hilo con pánico lo tenía) se sigue usando: no guarda ningún dato.
pub fn spawn_lock() -> MutexGuard<'static, ()> {
    SPAWN_LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Lanza `spec.exe` con la barrera completa (ADR-67): token restringido de 7 SID, *job* con límites de
/// memoria, procesos e interfaz, estación de ventanas y escritorio privados, stdin cerrado, stdout y stderr por tuberías, solo
/// esos 3 *handles* heredados, entorno mínimo y carpeta de trabajo propia. Fallo cerrado: ante cualquier
/// error no se ejecuta nada y se devuelve `Err`.
///
/// Toma `spawn_lock()` mientras lanza (abarca de sobra desde `create_io` hasta `release_child_ends`).
pub fn barrier_spawn(spec: &BarrierSpec) -> io::Result<BarrierChild> {
    spawn_barrier_child(&RealSys::PRODUCTION, spec)
}

/// Como `barrier_spawn`, pero el hijo corre en integridad Baja (#85): para las órdenes de `run_command`
/// sin aprobación. No puede escribir en nada Medio, tampoco en `TEMP`. Si no se puede bajar la integridad,
/// no se ejecuta nada.
pub fn barrier_spawn_low(spec: &BarrierSpec) -> io::Result<BarrierChild> {
    spawn_barrier_child(&RealSys::UNAPPROVED, spec)
}

/// Como `barrier_spawn`, pero con dos diferencias (W-09b, ADR-69): deja al padre el extremo de escritura
/// de una tubería conectada a stdin del hijo (el NUL de `barrier_spawn` no permite alimentarlo) y pone en
/// el *job* la memoria pedida (`memory_limit`) en vez de `JOB_MEMORY_LIMIT`.
pub fn barrier_spawn_piped(spec: &BarrierSpec, memory_limit: usize) -> io::Result<BarrierChild> {
    spawn_barrier_child_piped(&RealSys::PRODUCTION, spec, memory_limit)
}

/// `barrier_spawn` con la configuración de `sys` (las sondas del PC prueban otras; el público siempre
/// usa `RealSys::PRODUCTION`).
fn spawn_barrier_child(sys: &RealSys, spec: &BarrierSpec) -> io::Result<BarrierChild> {
    let _lock = spawn_lock();
    let launched = barrier_with(sys, spec)?;
    Ok(into_child(launched))
}

/// `barrier_spawn_piped` con la configuración de `sys` (el público usa `RealSys::PRODUCTION`).
fn spawn_barrier_child_piped(
    sys: &RealSys,
    spec: &BarrierSpec,
    memory_limit: usize,
) -> io::Result<BarrierChild> {
    let _lock = spawn_lock();
    let launched = barrier_with_piped(sys, spec, memory_limit)?;
    Ok(into_child(launched))
}

/// Convierte el `Launched` en el `BarrierChild` público: el *job* mata el árbol y el escritorio y la
/// estación se cierran al soltarlo. El *handle* del hilo principal ya no hace falta. El extremo de
/// escritura de stdin (si el camino piped lo dejó) pasa al hijo como `stdin`.
fn into_child(launched: Launched<RealSys>) -> BarrierChild {
    let Launched {
        job,
        desktop,
        station,
        process,
        io,
    } = launched;
    BarrierChild {
        job,
        _desktop: desktop,
        _station: station,
        process: process.process,
        stdout: Some(File::from(io.stdout_read)),
        stderr: Some(File::from(io.stderr_read)),
        stdin: io.stdin_write.map(File::from),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;
    use std::ptr;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::{
        IsTokenRestricted, IsValidAcl, LUID_AND_ATTRIBUTES, TOKEN_ACCESS_INFORMATION,
        TOKEN_PRIVILEGES, TokenAccessInformation, TokenGroups, TokenPrivileges,
        TokenRestrictedSids,
    };
    use windows_sys::Win32::System::JobObjects::{
        IsProcessInJob, JOB_OBJECT_LIMIT_BREAKAWAY_OK, JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK,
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

    // --- list_dir (#131) ---

    fn entries(path: &Path) -> Vec<DirEntry> {
        let (dir, _, _) = open_final(path).expect("open_final");
        let mut out = Vec::new();
        list_dir(&dir, |e| {
            out.push(e);
            ControlFlow::Continue(())
        })
        .expect("list_dir");
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }

    #[test]
    fn list_dir_gives_unicode_names_kinds_and_sizes_without_dots() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("año ñ €😀.txt"), b"12345").expect("write");
        std::fs::create_dir(dir.path().join("sub")).expect("mkdir");
        let got = entries(dir.path());
        let seen: Vec<_> = got
            .iter()
            .map(|e| {
                (
                    e.name.to_string_lossy().into_owned(),
                    e.is_dir(),
                    e.is_link(),
                )
            })
            .collect();
        assert_eq!(
            seen,
            [
                ("año ñ €😀.txt".to_owned(), false, false),
                ("sub".to_owned(), true, false)
            ]
        );
        assert_eq!((got[0].size, got[0].reparse_tag), (5, 0));
    }

    #[test]
    fn list_dir_of_an_empty_folder_visits_nothing() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert_eq!(entries(dir.path()), []);
    }

    #[test]
    fn list_dir_reads_more_than_one_buffer_and_starts_over_each_time() {
        let dir = tempfile::tempdir().expect("tempdir");
        // Unos 190 bytes por entrada: 1200 no caben en una sola tanda.
        for i in 0..1200 {
            std::fs::write(dir.path().join(format!("{i:04}{}", "n".repeat(60))), b"")
                .expect("write");
        }
        let (handle, _, _) = open_final(dir.path()).expect("open_final");
        for _ in 0..2 {
            let mut names = std::collections::BTreeSet::new();
            let mut visits = 0;
            list_dir(&handle, |e| {
                visits += 1;
                names.insert(e.name);
                ControlFlow::Continue(())
            })
            .expect("list_dir");
            assert_eq!((visits, names.len()), (1200, 1200));
        }
        let mut visits = 0;
        list_dir(&handle, |_| {
            visits += 1;
            ControlFlow::Break(())
        })
        .expect("list_dir");
        assert_eq!(visits, 1, "Break corta");
    }

    #[test]
    fn list_dir_over_a_file_handle_is_an_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("a.txt");
        std::fs::write(&file, b"x").expect("write");
        let (handle, _, _) = open_final(&file).expect("open_final");
        let err = list_dir(&handle, |_| ControlFlow::Continue(())).expect_err("no es carpeta");
        assert_ne!(err.kind(), io::ErrorKind::Unsupported, "{err}");
    }

    /// Una entrada de `FILE_FULL_DIR_INFO` a mano: `next`, `name_len` (en bytes) y el nombre.
    fn raw_entry(next: u32, name_len: u32, name: &str) -> Vec<u8> {
        let mut e = vec![0u8; 68];
        e[0..4].copy_from_slice(&next.to_le_bytes());
        e[60..64].copy_from_slice(&name_len.to_le_bytes());
        e.extend(name.encode_utf16().flat_map(u16::to_le_bytes));
        e
    }

    fn parse(buf: &[u8]) -> io::Result<Vec<String>> {
        let mut out = Vec::new();
        parse_dir_batch(buf, &mut |e: DirEntry| {
            out.push(e.name.to_string_lossy().into_owned());
            ControlFlow::Continue(())
        })
        .map(|_| out)
    }

    #[test]
    fn a_dir_batch_is_walked_by_its_offsets_and_skips_the_dots() {
        let mut buf = raw_entry(72, 2, ".");
        buf.resize(72, 0);
        buf.extend(raw_entry(72, 4, ".."));
        buf.resize(144, 0);
        buf.extend(raw_entry(0, 4, "ab"));
        assert_eq!(parse(&buf).expect("tanda"), ["ab"]);
    }

    #[test]
    fn a_dir_batch_with_bad_offsets_or_lengths_is_an_error() {
        let long = |next, len| {
            let mut e = raw_entry(next, len, "abcd");
            e.resize(160, 0);
            e
        };
        for (what, buf) in [
            ("cabecera cortada", vec![0u8; 40]),
            ("nombre fuera del búfer", raw_entry(0, 1000, "a")),
            ("longitud enorme", raw_entry(0, u32::MAX - 1, "a")),
            ("longitud impar", long(0, 3)),
            ("sin nombre", long(0, 0)),
            ("salto dentro de la entrada", long(8, 8)),
            ("salto sin alinear", long(82, 8)),
            ("salto fuera del búfer", long(4096, 8)),
        ] {
            let err = parse(&buf).expect_err(what);
            assert_eq!(err.kind(), io::ErrorKind::InvalidData, "{what}: {err}");
        }
    }

    #[test]
    #[ignore = "PC real: `mklink /J` falla en Wine 10"]
    #[allow(clippy::disallowed_methods)] // preparación de la prueba
    fn list_dir_gives_the_reparse_tag_of_a_junction() {
        let dir = tempfile::tempdir().expect("tempdir");
        let real = dir.path().join("real");
        std::fs::create_dir(&real).expect("mkdir");
        let list = dir.path().join("lista");
        std::fs::create_dir(&list).expect("mkdir");
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(list.join("union"))
            .arg(&real)
            .status()
            .expect("cmd");
        assert!(status.success(), "mklink /J falló");
        for _ in 0..3 {
            let got = entries(&list);
            assert_eq!(got.len(), 1);
            // IO_REPARSE_TAG_MOUNT_POINT.
            assert_eq!(got[0].reparse_tag, 0xA000_0003);
            assert!(got[0].is_link());
        }
    }

    // --- open_child_dir (#131) ---

    #[test]
    fn open_child_dir_opens_a_subfolder_that_list_dir_can_read() {
        let dir = tempfile::tempdir().expect("tempdir");
        let sub = dir.path().join("año ñ");
        std::fs::create_dir(&sub).expect("mkdir");
        std::fs::write(sub.join("dentro.txt"), b"x").expect("write");
        let (parent, _, _) = open_final(dir.path()).expect("open_final");
        for _ in 0..3 {
            let (child, real) = open_child_dir(&parent, OsStr::new("año ñ")).expect("hija");
            assert_eq!(real, final_path(&sub).expect("final_path"));
            let mut names = Vec::new();
            list_dir(&child, |e| {
                names.push(e.name);
                ControlFlow::Continue(())
            })
            .expect("list_dir");
            assert_eq!(names, ["dentro.txt"]);
        }
    }

    /// Se abre desde el *handle*: tras renombrar la madre y poner otra en su sitio, la hija sigue siendo
    /// la de la carpeta que se abrió.
    #[test]
    fn open_child_dir_is_relative_to_the_handle_not_to_the_path() {
        let dir = tempfile::tempdir().expect("tempdir");
        let first = dir.path().join("madre");
        std::fs::create_dir_all(first.join("hija")).expect("mkdir");
        std::fs::write(first.join("hija").join("original.txt"), b"x").expect("write");
        let (parent, _, _) = open_final(&first).expect("open_final");
        std::fs::rename(&first, dir.path().join("movida")).expect("rename");
        std::fs::create_dir_all(first.join("hija")).expect("mkdir");
        let (child, _) = open_child_dir(&parent, OsStr::new("hija")).expect("hija");
        let mut names = Vec::new();
        list_dir(&child, |e| {
            names.push(e.name);
            ControlFlow::Continue(())
        })
        .expect("list_dir");
        assert_eq!(names, ["original.txt"]);
    }

    #[test]
    fn open_child_dir_takes_one_component_only() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(dir.path().join("a").join("b")).expect("mkdir");
        let (parent, _, _) = open_final(&dir.path().join("a")).expect("open_final");
        let long = "n".repeat(40_000);
        for name in [
            "",
            ".",
            "..",
            r"b\",
            "b/",
            r"..\a",
            "../a",
            r"\b",
            "b:s",
            "b::$INDEX_ALLOCATION",
            "C:",
            "b\0",
            long.as_str(),
        ] {
            let err = open_child_dir(&parent, OsStr::new(name)).expect_err(name);
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{name:?}: {err}");
        }
    }

    #[test]
    fn open_child_dir_tells_apart_a_missing_name_and_a_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("a.txt"), b"x").expect("write");
        let (parent, _, _) = open_final(dir.path()).expect("open_final");
        let missing = open_child_dir(&parent, OsStr::new("no-esta")).expect_err("no existe");
        assert_eq!(missing.kind(), io::ErrorKind::NotFound, "{missing}");
        let file = open_child_dir(&parent, OsStr::new("a.txt")).expect_err("es un archivo");
        assert_eq!(file.kind(), io::ErrorKind::NotADirectory, "{file}");
    }

    #[test]
    #[ignore = "PC real: `mklink /J` falla en Wine 10"]
    #[allow(clippy::disallowed_methods)] // preparación de la prueba
    fn open_child_dir_never_follows_a_junction() {
        let dir = tempfile::tempdir().expect("tempdir");
        let real = dir.path().join("real");
        std::fs::create_dir(&real).expect("mkdir");
        std::fs::write(real.join("SECRETO"), b"x").expect("write");
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(dir.path().join("union"))
            .arg(&real)
            .status()
            .expect("cmd");
        assert!(status.success(), "mklink /J falló");
        let (parent, _, _) = open_final(dir.path()).expect("open_final");
        for _ in 0..3 {
            let err = open_child_dir(&parent, OsStr::new("union")).expect_err("unión");
            assert_eq!(err.kind(), io::ErrorKind::NotADirectory, "{err}");
        }
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| {
                    for _ in 0..20 {
                        open_child_dir(&parent, OsStr::new("real")).expect("hija");
                        open_child_dir(&parent, OsStr::new("union")).expect_err("unión");
                    }
                });
            }
        });
    }

    // --- escritura relativa al handle (#131, tanda 3) ---

    /// La carpeta `path` abierta para escribir en ella, como la dejará el resolutor + `reopen_for_write`.
    fn writable_dir(path: &Path) -> File {
        let (read_only, _, _) = open_final(path).expect("open_final");
        reopen_for_write(&read_only).expect("reopen_for_write")
    }

    fn read_all(path: &Path) -> String {
        std::fs::read_to_string(path).expect("leer")
    }

    /// Es el mismo objeto, no otro abierto por la ruta: la carpeta que se mueve se lleva lo creado.
    #[test]
    fn reopen_for_write_gives_the_same_folder_with_permission_to_add() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (read_only, _, _) = open_final(dir.path()).expect("open_final");
        let writable = reopen_for_write(&read_only).expect("reopen_for_write");
        create_in(&writable, OsStr::new("dentro.txt"), NewKind::File).expect("create_in");
        assert!(dir.path().join("dentro.txt").exists());
    }

    /// El FileId y el volumen distinguen carpetas con el mismo nombre en distinto momento.
    #[test]
    fn same_object_tells_the_same_folder_from_another_with_the_same_name() {
        let base = tempfile::tempdir().expect("tempdir");
        let first = base.path().join("x");
        std::fs::create_dir(&first).expect("crear");
        let a = open_final(&first).expect("open_final").0;
        let again = open_final(&first).expect("open_final").0;
        assert!(same_object(&a, &again).expect("same_object"));
        let other = base.path().join("y");
        std::fs::create_dir(&other).expect("crear");
        let b = open_final(&other).expect("open_final").0;
        assert!(!same_object(&a, &b).expect("same_object"));
        // Se borra y se crea otra con el mismo nombre: no es el mismo objeto.
        drop((a, again));
        std::fs::remove_dir(&first).expect("borrar");
        let held = open_final(&other).expect("open_final").0;
        std::fs::create_dir(&first).expect("recrear");
        let reborn = open_final(&first).expect("open_final").0;
        assert!(!same_object(&held, &reborn).expect("same_object"));
    }

    /// El rechazo de UNC de `open_final` y `reopen_for_write`, sin disco.
    #[test]
    fn is_unc_catches_every_double_slash_form() {
        for unc in [
            r"\\srv\share\x",
            "//srv/share/x",
            r"\/srv\x",
            r"/\srv\x",
            r"\\?\C:\x",
        ] {
            assert!(is_unc(Path::new(unc)), "{unc}");
        }
        for local in [r"C:\x", r"C:\x\y", "x", r"\x", "/x"] {
            assert!(!is_unc(Path::new(local)), "{local}");
        }
    }

    #[test]
    fn reopen_for_write_refuses_a_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("a.txt");
        std::fs::write(&path, b"x").expect("write");
        let (file, _, _) = open_final(&path).expect("open_final");
        let err = reopen_for_write(&file).expect_err("un archivo no es una carpeta");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{err}");
    }

    /// Lo medido en un Windows 11 real: `ReOpenFile` daba 5 sobre carpetas; por ruta con
    /// `FILE_FLAG_BACKUP_SEMANTICS` funciona en el tempdir, en `%TEMP%` y en `C:\Users\Public`.
    #[test]
    #[ignore = "PC real: reabrir carpetas para escribir (ReOpenFile daba 5)"]
    fn reopen_for_write_works_on_real_folders() {
        let dir = tempfile::tempdir().expect("tempdir");
        let temp = std::env::temp_dir();
        for path in [dir.path(), temp.as_path(), Path::new(r"C:\Users\Public")] {
            for _ in 0..3 {
                let (read_only, _, _) = open_final(path).expect("open_final");
                let writable = reopen_for_write(&read_only)
                    .unwrap_or_else(|e| panic!("reopen_for_write en {path:?}: {e}"));
                assert!(same_object(&read_only, &writable).expect("same_object"));
            }
        }
        let writable = writable_dir(dir.path());
        create_in(&writable, OsStr::new("dentro.txt"), NewKind::File).expect("create_in");
        assert!(dir.path().join("dentro.txt").exists());
    }

    #[test]
    fn create_in_makes_a_file_that_can_be_written_and_reports_its_final_path() {
        use std::io::Write;
        let dir = tempfile::tempdir().expect("tempdir");
        let parent = writable_dir(dir.path());
        for name in ["año ñ.txt", "b.txt"] {
            let (mut file, real) =
                create_in(&parent, OsStr::new(name), NewKind::File).expect("crear");
            file.write_all(b"hola").expect("escribir");
            drop(file);
            assert_eq!(
                real,
                final_path(&dir.path().join(name)).expect("final_path")
            );
            assert_eq!(read_all(&dir.path().join(name)), "hola");
        }
    }

    #[test]
    fn create_in_makes_a_folder() {
        let dir = tempfile::tempdir().expect("tempdir");
        let parent = writable_dir(dir.path());
        let (_, real) = create_in(&parent, OsStr::new("nueva"), NewKind::Dir).expect("crear");
        assert!(dir.path().join("nueva").is_dir());
        assert_eq!(
            real,
            final_path(&dir.path().join("nueva")).expect("final_path")
        );
    }

    /// `FILE_CREATE`: lo que ya existe no se pisa ni se reabre, sea del tipo que sea.
    #[test]
    fn create_in_never_overwrites_what_exists() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("a.txt"), b"original").expect("write");
        std::fs::create_dir(dir.path().join("carpeta")).expect("mkdir");
        std::fs::write(dir.path().join("carpeta").join("dentro"), b"x").expect("write");
        let parent = writable_dir(dir.path());
        for name in ["a.txt", "carpeta", "A.TXT"] {
            for kind in [NewKind::File, NewKind::Dir] {
                let err = create_in(&parent, OsStr::new(name), kind).expect_err(name);
                assert_eq!(
                    err.kind(),
                    io::ErrorKind::AlreadyExists,
                    "{name} {kind:?}: {err}"
                );
            }
        }
        assert_eq!(read_all(&dir.path().join("a.txt")), "original");
        assert!(dir.path().join("carpeta").join("dentro").exists());
    }

    /// El flujo se copia hacia un destino de `create_in` (con DELETE y share READ): en el PC, con share
    /// READ en el flujo daba el error 32.
    #[test]
    #[ignore = "PC real: flujo alternativo de NTFS hacia un destino de create_in"]
    fn copy_zone_identifier_reaches_a_destination_made_by_create_in() {
        let dir = tempfile::tempdir().expect("tempdir");
        let zone = "[ZoneTransfer]\r\nZoneId=3\r\n";
        let src = dir.path().join("origen.exe");
        std::fs::write(&src, b"MZ").expect("write");
        std::fs::write(format!("{}:Zone.Identifier", src.display()), zone).expect("flujo");
        let parent = writable_dir(dir.path());
        let (dest, _) = create_in(&parent, OsStr::new("copia.exe"), NewKind::File).expect("crear");
        let source = open_final(&src).expect("open_final").0;
        for _ in 0..3 {
            copy_zone_identifier(&source, &dest).expect("copiar el flujo");
        }
        drop(dest);
        let copy = dir.path().join("copia.exe");
        assert_eq!(
            read_all(Path::new(&format!("{}:Zone.Identifier", copy.display()))),
            zone
        );
    }

    #[test]
    fn create_in_takes_one_component_only() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir(dir.path().join("a")).expect("mkdir");
        let parent = writable_dir(dir.path());
        let long = "n".repeat(40_000);
        for name in [
            "",
            ".",
            "..",
            r"a\b",
            "a/b",
            r"..\x",
            r"\x",
            "x:s",
            "x::$DATA",
            "C:",
            "x\0",
            long.as_str(),
        ] {
            for kind in [NewKind::File, NewKind::Dir] {
                let err = create_in(&parent, OsStr::new(name), kind).expect_err(name);
                assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{name:?}: {err}");
            }
        }
        // Nada se creó, ni dentro de `a` ni fuera.
        assert_eq!(std::fs::read_dir(dir.path()).expect("dir").count(), 1);
        assert_eq!(
            std::fs::read_dir(dir.path().join("a"))
                .expect("dir")
                .count(),
            0
        );
    }

    #[test]
    fn rename_in_moves_a_file_and_a_folder_between_folders() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (from, to) = (dir.path().join("origen"), dir.path().join("destino"));
        std::fs::create_dir_all(from.join("carpeta").join("sub")).expect("mkdir");
        std::fs::create_dir(&to).expect("mkdir");
        std::fs::write(from.join("a.txt"), b"contenido").expect("write");
        std::fs::write(from.join("carpeta").join("sub").join("b"), b"hondo").expect("write");
        let (src, dest) = (writable_dir(&from), writable_dir(&to));
        rename_in(&src, OsStr::new("a.txt"), &dest, OsStr::new("año.txt")).expect("mover archivo");
        rename_in(&src, OsStr::new("carpeta"), &dest, OsStr::new("c")).expect("mover carpeta");
        assert!(!from.join("a.txt").exists() && !from.join("carpeta").exists());
        assert_eq!(read_all(&to.join("año.txt")), "contenido");
        assert_eq!(read_all(&to.join("c").join("sub").join("b")), "hondo");
        // También dentro de la misma carpeta: un cambio de nombre.
        rename_in(&dest, OsStr::new("año.txt"), &dest, OsStr::new("otro.txt")).expect("renombrar");
        assert_eq!(read_all(&to.join("otro.txt")), "contenido");
    }

    /// El destino ocupado da 183 y no se pisa (sonda del #131).
    #[test]
    fn rename_in_never_overwrites_an_occupied_destination() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("a.txt"), b"origen").expect("write");
        std::fs::write(dir.path().join("ocupado.txt"), b"destino").expect("write");
        std::fs::create_dir(dir.path().join("carpeta")).expect("mkdir");
        let d = writable_dir(dir.path());
        for target in ["ocupado.txt", "OCUPADO.TXT", "carpeta"] {
            let err = rename_in(&d, OsStr::new("a.txt"), &d, OsStr::new(target)).expect_err(target);
            assert_eq!(err.kind(), io::ErrorKind::AlreadyExists, "{target}: {err}");
        }
        assert_eq!(read_all(&dir.path().join("a.txt")), "origen");
        assert_eq!(read_all(&dir.path().join("ocupado.txt")), "destino");
    }

    #[test]
    fn rename_in_takes_one_component_in_each_name_and_tells_a_missing_source() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("a.txt"), b"x").expect("write");
        let d = writable_dir(dir.path());
        for bad in ["", ".", "..", r"a\b", "a/b", "a:s", "a\0"] {
            for (s, t) in [("a.txt", bad), (bad, "b.txt")] {
                let err = rename_in(&d, OsStr::new(s), &d, OsStr::new(t)).expect_err(bad);
                assert_eq!(
                    err.kind(),
                    io::ErrorKind::InvalidInput,
                    "{s:?} -> {t:?}: {err}"
                );
            }
        }
        let err = rename_in(&d, OsStr::new("no-esta"), &d, OsStr::new("b.txt")).expect_err("falta");
        assert_eq!(err.kind(), io::ErrorKind::NotFound, "{err}");
        assert!(dir.path().join("a.txt").exists() && !dir.path().join("b.txt").exists());
    }

    /// Lo que se abre para mover trae su ruta final y sus enlaces, y se mueve sobre ese mismo *handle*.
    #[test]
    fn open_for_rename_gives_the_final_path_and_links_and_rename_open_moves_that_handle() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("a.txt"), b"x").expect("write");
        std::fs::hard_link(dir.path().join("a.txt"), dir.path().join("dos.txt")).expect("enlace");
        std::fs::create_dir(dir.path().join("carpeta")).expect("mkdir");
        let d = writable_dir(dir.path());
        let (file, real, links) = open_for_rename(&d, OsStr::new("A.TXT")).expect("abrir");
        assert_eq!(links, 2);
        assert!(
            real.to_string_lossy().to_lowercase().ends_with("a.txt"),
            "{real:?}"
        );
        let (_, _, links) = open_for_rename(&d, OsStr::new("carpeta")).expect("carpeta");
        assert_eq!(links, 1);
        for bad in ["", "..", r"a\b", "a:s"] {
            let err = open_for_rename(&d, OsStr::new(bad)).expect_err(bad);
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{bad:?}: {err}");
        }
        let err = open_for_rename(&d, OsStr::new("no-esta")).expect_err("falta");
        assert_eq!(err.kind(), io::ErrorKind::NotFound, "{err}");
        rename_open(&file, &d, OsStr::new("b.txt")).expect("mover");
        assert!(!dir.path().join("a.txt").exists());
        assert_eq!(read_all(&dir.path().join("b.txt")), "x");
        std::fs::write(dir.path().join("otro.txt"), b"y").expect("write");
        let err = rename_open(&file, &d, OsStr::new("otro.txt")).expect_err("ocupado");
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists, "{err}");
    }

    #[test]
    fn open_child_for_write_truncates_and_writes_on_the_same_file() {
        use std::io::Write;
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("a.txt"), b"contenido largo anterior").expect("write");
        let (parent, _, _) = open_final(dir.path()).expect("open_final");
        let (mut file, real) = open_child_for_write(&parent, OsStr::new("a.txt")).expect("abrir");
        assert_eq!(
            real,
            final_path(&dir.path().join("a.txt")).expect("final_path")
        );
        file.set_len(0).expect("truncar");
        file.write_all(b"nuevo").expect("escribir");
        drop(file);
        assert_eq!(read_all(&dir.path().join("a.txt")), "nuevo");
    }

    #[test]
    fn open_child_for_write_never_creates_and_refuses_a_folder() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir(dir.path().join("carpeta")).expect("mkdir");
        let (parent, _, _) = open_final(dir.path()).expect("open_final");
        let missing = open_child_for_write(&parent, OsStr::new("no-esta")).expect_err("falta");
        assert_eq!(missing.kind(), io::ErrorKind::NotFound, "{missing}");
        let folder = open_child_for_write(&parent, OsStr::new("carpeta")).expect_err("carpeta");
        assert_eq!(folder.kind(), io::ErrorKind::IsADirectory, "{folder}");
        for bad in ["", "..", r"a\b", "a:s"] {
            let err = open_child_for_write(&parent, OsStr::new(bad)).expect_err(bad);
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{bad:?}: {err}");
        }
        assert!(!dir.path().join("no-esta").exists());
    }

    #[test]
    fn open_child_file_reads_one_file_and_tells_its_links() {
        use std::io::Read;
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("a.txt"), b"hola").expect("write");
        std::fs::create_dir(dir.path().join("carpeta")).expect("mkdir");
        let (parent, _, _) = open_final(dir.path()).expect("open_final");
        let (mut file, real, links) = open_child_file(&parent, OsStr::new("A.TXT")).expect("abrir");
        let mut text = String::new();
        file.read_to_string(&mut text).expect("leer");
        assert_eq!((text.as_str(), links), ("hola", 1));
        assert_eq!(
            real,
            final_path(&dir.path().join("a.txt")).expect("final_path")
        );
        std::fs::hard_link(dir.path().join("a.txt"), dir.path().join("b.txt")).expect("enlace");
        assert_eq!(
            open_child_file(&parent, OsStr::new("a.txt"))
                .expect("abrir")
                .2,
            2
        );
        let missing = open_child_file(&parent, OsStr::new("no-esta")).expect_err("falta");
        assert_eq!(missing.kind(), io::ErrorKind::NotFound, "{missing}");
        let folder = open_child_file(&parent, OsStr::new("carpeta")).expect_err("carpeta");
        assert_eq!(folder.kind(), io::ErrorKind::IsADirectory, "{folder}");
        for bad in ["", "..", r"a\b", "a:s"] {
            let err = open_child_file(&parent, OsStr::new(bad)).expect_err(bad);
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{bad:?}: {err}");
        }
    }

    /// El sello cambia cuando otro escribe en el archivo y no cuando solo se mira.
    #[test]
    fn file_stamp_changes_when_the_file_is_written_and_not_when_it_is_only_read() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("a.txt");
        std::fs::write(&path, b"uno").expect("write");
        let (file, _, _) = open_final(&path).expect("open_final");
        let before = file_stamp(&file).expect("sello");
        assert_eq!(before, file_stamp(&file).expect("sello"));
        assert_eq!((before.size, before.links), (3, 1));
        std::fs::write(&path, b"dos y mas").expect("write");
        let after = file_stamp(&file).expect("sello");
        assert_ne!(before, after);
        assert_eq!((after.id, after.volume), (before.id, before.volume));
    }

    #[test]
    fn mark_for_deletion_removes_what_create_in_made() {
        use std::io::Write;
        let dir = tempfile::tempdir().expect("tempdir");
        let parent = writable_dir(dir.path());
        let (mut file, _) =
            create_in(&parent, OsStr::new("a medias.txt"), NewKind::File).expect("crear");
        file.write_all(b"parcial").expect("escribir");
        mark_for_deletion(&file).expect("marcar");
        drop(file);
        assert!(!dir.path().join("a medias.txt").exists());
    }

    // --- PC: solo sobre carpetas temporales propias ---

    #[allow(clippy::disallowed_methods)] // preparación de la prueba
    fn junction_to(at: &Path, to: &Path) {
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(at)
            .arg(to)
            .status()
            .expect("cmd");
        assert!(status.success(), "mklink /J falló");
    }

    /// Sin `FILE_OPEN_REPARSE_POINT`, `FILE_CREATE` sobre una unión colgante la sigue y crea en su destino.
    #[test]
    #[ignore = "PC real: `mklink /J` falla en Wine 10"]
    fn create_in_does_not_follow_a_dangling_junction() {
        let dir = tempfile::tempdir().expect("tempdir");
        let hole = dir.path().join("hueco");
        std::fs::create_dir(&hole).expect("mkdir");
        junction_to(&dir.path().join("union"), &hole);
        std::fs::remove_dir(&hole).expect("quitar el destino: la unión queda colgante");
        let parent = writable_dir(dir.path());
        for kind in [NewKind::Dir, NewKind::File] {
            for _ in 0..3 {
                let err = create_in(&parent, OsStr::new("union"), kind).expect_err("unión");
                assert_eq!(err.kind(), io::ErrorKind::AlreadyExists, "{kind:?}: {err}");
                assert!(!hole.exists(), "se creó en el destino de la unión");
            }
        }
    }

    #[test]
    #[ignore = "PC real: `mklink /J` falla en Wine 10"]
    fn rename_in_does_not_follow_a_junction_at_the_destination_and_moves_a_source_junction_itself()
    {
        let dir = tempfile::tempdir().expect("tempdir");
        let real = dir.path().join("real");
        std::fs::create_dir(&real).expect("mkdir");
        std::fs::write(real.join("dato"), b"x").expect("write");
        std::fs::write(dir.path().join("a.txt"), b"origen").expect("write");
        junction_to(&dir.path().join("union"), &real);
        let d = writable_dir(dir.path());
        let err = rename_in(&d, OsStr::new("a.txt"), &d, OsStr::new("union")).expect_err("ocupado");
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists, "{err}");
        assert!(!real.join("a.txt").exists());
        // Mover la unión mueve la unión: lo que cuelga de su destino no se toca.
        rename_in(&d, OsStr::new("union"), &d, OsStr::new("union2")).expect("mover la unión");
        assert!(dir.path().join("union2").join("dato").exists() && real.join("dato").exists());
    }

    #[test]
    #[ignore = "PC real: `mklink /J` falla en Wine 10"]
    fn open_child_for_write_refuses_a_junction_even_when_dangling() {
        let dir = tempfile::tempdir().expect("tempdir");
        let hole = dir.path().join("hueco");
        std::fs::create_dir(&hole).expect("mkdir");
        junction_to(&dir.path().join("union"), &hole);
        std::fs::remove_dir(&hole).expect("quitar el destino");
        let (parent, _, _) = open_final(dir.path()).expect("open_final");
        for _ in 0..3 {
            open_child_for_write(&parent, OsStr::new("union")).expect_err("unión");
            assert!(!hole.exists());
        }
    }

    /// Sonda del #131: truncar y escribir sobre el mismo *handle* conserva enlaces duros y flujos.
    #[test]
    #[ignore = "PC real: enlace duro y flujo alternativo de NTFS"]
    fn open_child_for_write_keeps_hard_links_and_the_zone_stream() {
        use std::io::Write;
        let dir = tempfile::tempdir().expect("tempdir");
        let a = dir.path().join("a.txt");
        std::fs::write(&a, b"viejo").expect("write");
        std::fs::hard_link(&a, dir.path().join("enlace.txt")).expect("enlace duro");
        let stream = format!("{}:Zone.Identifier", a.display());
        std::fs::write(&stream, b"[ZoneTransfer]\r\nZoneId=3\r\n").expect("flujo");
        let (parent, _, _) = open_final(dir.path()).expect("open_final");
        for round in 0..3 {
            let (mut file, _) = open_child_for_write(&parent, OsStr::new("a.txt")).expect("abrir");
            file.set_len(0).expect("truncar");
            file.write_all(format!("nuevo {round}").as_bytes())
                .expect("escribir");
        }
        assert_eq!(read_all(&dir.path().join("enlace.txt")), "nuevo 2");
        assert!(read_all(Path::new(&stream)).contains("ZoneId=3"));
    }

    #[test]
    #[ignore = "PC real: flujo alternativo de NTFS"]
    fn copy_zone_identifier_copies_the_stream_and_tolerates_a_source_without_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (with, without, copy) = (
            dir.path().join("zona.txt"),
            dir.path().join("sin.txt"),
            dir.path().join("copia.txt"),
        );
        std::fs::write(&with, b"x").expect("write");
        std::fs::write(&without, b"x").expect("write");
        std::fs::write(&copy, b"x").expect("write");
        std::fs::write(
            format!("{}:Zone.Identifier", with.display()),
            b"[ZoneTransfer]\r\nZoneId=3\r\n",
        )
        .expect("flujo");
        let open = |p: &Path| open_final(p).expect("open_final").0;
        copy_zone_identifier(&open(&without), &open(&copy)).expect("sin flujo");
        assert!(std::fs::read(format!("{}:Zone.Identifier", copy.display())).is_err());
        for _ in 0..3 {
            copy_zone_identifier(&open(&with), &open(&copy)).expect("con flujo");
            assert_eq!(
                read_all(Path::new(&format!("{}:Zone.Identifier", copy.display()))),
                "[ZoneTransfer]\r\nZoneId=3\r\n"
            );
        }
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

    /// #140: el modo de compartición. `named` sigue en 0 (dayana.db); `shared_read` deja LEER y nada más.
    #[test]
    fn shared_read_file_can_be_read_but_not_written_or_deleted_while_open() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (file, path) = create_private_file_shared_read(dir.path(), "r.md").expect("crear");
        assert!(std::fs::read(&path).is_ok(), "leer en caliente debe poder");
        let w = std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .expect_err("escribir debe fallar");
        assert_eq!(w.raw_os_error(), Some(32), "{w}");
        let d = std::fs::remove_file(&path).expect_err("borrar debe fallar");
        assert_eq!(d.raw_os_error(), Some(32), "{d}");
        let r = std::fs::rename(&path, dir.path().join("otro.md")).expect_err("renombrar");
        assert_eq!(r.raw_os_error(), Some(32), "{r}");
        drop(file);
        std::fs::remove_file(&path).expect("soltado, ya se borra");

        let (file, path) = create_private_file_named(dir.path(), "n.md").expect("crear");
        let e = std::fs::read(&path).expect_err("named sigue en modo 0");
        assert_eq!(e.raw_os_error(), Some(32), "{e}");
        drop(file);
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

    /// Wine inyecta `WINELOADER` en el proceso Windows (p. ej. `/usr/lib/wine/wine64`); Windows real no lo define.
    fn running_under_wine() -> bool {
        cfg!(windows) && std::env::var_os("WINELOADER").is_some()
    }

    #[test]
    fn memory_status_gives_a_total_and_an_available_that_fits_in_it() {
        let (total, avail) = memory_status().expect("memoria");
        // Wine con la VPS cargada da 0/0 a veces; Windows real nunca.
        if running_under_wine() && total == 0 {
            eprintln!(
                "Wine: la RAM llegó a 0/0 (VPS cargada); se salta la comprobación: total={total}, avail={avail}"
            );
            return;
        }
        assert!(total > 0, "total {total}");
        // Wine a veces reporta disponible > total (causa probable); Windows real no.
        if running_under_wine() {
            if avail > total {
                eprintln!(
                    "Wine: se acota por el doble del total (avail > total); total={total}, avail={avail}"
                );
            }
            assert!(
                avail <= total * 2,
                "disponible {avail} > el doble del total {total}"
            );
        } else {
            assert!(avail <= total, "disponible {avail} > total {total}");
        }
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
        let sids = try_group_sids(token, class).expect("GetTokenInformation");
        sids.into_iter().map(|(sid, _)| sid).collect()
    }

    /// Como `token_group_sids`, con los atributos de cada SID y sin pánico.
    fn try_group_sids(
        token: &OwnedHandle,
        class: TOKEN_INFORMATION_CLASS,
    ) -> io::Result<Vec<(String, u32)>> {
        let buf = token_info(token, class)?;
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
                Ok((sid_to_string(entry.Sid)?, entry.Attributes))
            })
            .collect()
    }

    #[test]
    #[ignore = "en Wine 10, `GetTokenInformation(TokenRestrictedSids)` falla con el código 1 (ERROR_INVALID_FUNCTION: clase no implementada); se comprueba en el PC (W-07s)"]
    fn real_restricted_token_has_exactly_the_seven_restricting_sids() {
        let token = RealSys::PRODUCTION
            .restricted_token()
            .expect("token restringido");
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
        let job = RealSys::PRODUCTION.create_job().expect("job");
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

    // --- W-07b T1: la barrera completa ---

    // Constantes y funciones puras.

    #[test]
    fn job_limits_are_the_ones_of_adr_67() {
        assert_eq!(JOB_MEMORY_LIMIT, 536_870_912);
        assert_eq!(JOB_PROCESS_LIMIT, 32);
        // Los 8 límites de interfaz del plan: ocho bits distintos, ni uno más.
        assert_eq!(JOB_UI_RESTRICTIONS, 0xFF);
        assert_eq!(JOB_UI_RESTRICTIONS.count_ones(), 8);
    }

    fn os_pairs(pairs: &[(&str, &str)]) -> Vec<(OsString, OsString)> {
        pairs
            .iter()
            .map(|(k, v)| (OsString::from(k), OsString::from(v)))
            .collect()
    }

    fn utf16(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    #[test]
    fn env_block_empty_is_a_double_nul() {
        assert_eq!(env_block(&[]).expect("bloque vacío"), [0, 0]);
    }

    #[test]
    fn env_block_exact_format_is_name_equals_value_nul_and_a_final_nul() {
        let block = env_block(&os_pairs(&[("Ab", "c d"), ("X", "")])).expect("bloque");
        assert_eq!(block, utf16("Ab=c d\0X=\0\0"));
        // Un valor con `=` y con Unicode se conserva tal cual.
        let block = env_block(&os_pairs(&[("K", "a=b=c ñ😀")])).expect("bloque");
        assert_eq!(block, utf16("K=a=b=c ñ😀\0\0"));
    }

    #[test]
    fn env_block_sorts_by_name_ignoring_case() {
        let block = env_block(&os_pairs(&[
            ("zeta", "1"),
            ("Alpha", "2"),
            ("beta", "3"),
            ("B2", "4"),
        ]))
        .expect("bloque");
        assert_eq!(block, utf16("Alpha=2\0B2=4\0beta=3\0zeta=1\0\0"));
        // El orden de entrada no cambia el resultado.
        let reversed = env_block(&os_pairs(&[
            ("B2", "4"),
            ("beta", "3"),
            ("Alpha", "2"),
            ("zeta", "1"),
        ]))
        .expect("bloque");
        assert_eq!(block, reversed);
    }

    #[test]
    fn env_block_rejects_bad_names_values_and_duplicates() {
        let bad: [(&str, Vec<(OsString, OsString)>); 6] = [
            ("nombre vacío", os_pairs(&[("", "v")])),
            ("`=` en el nombre", os_pairs(&[("A=B", "v")])),
            ("NUL en el nombre", os_pairs(&[("A\0B", "v")])),
            ("NUL en el valor", os_pairs(&[("A", "v\0w")])),
            (
                "repetido con otras mayúsculas",
                os_pairs(&[("Path", "1"), ("PATH", "2")]),
            ),
            ("repetido tal cual", os_pairs(&[("A", "1"), ("A", "1")])),
        ];
        for (why, vars) in bad {
            let err = env_block(&vars).expect_err(why);
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{why}: {err}");
        }
    }

    const SYS32: &str = r"C:\Windows\System32";
    const ROOT: &str = r"C:\Windows";
    const TEMP: &str = r"C:\Windows\Temp";

    fn minimal_env() -> Vec<(OsString, OsString)> {
        system_env(Path::new(SYS32), Path::new(ROOT), Path::new(TEMP))
    }

    fn env_value(env: &[(OsString, OsString)], name: &str) -> Option<String> {
        env.iter()
            .find(|(k, _)| k.to_string_lossy().eq_ignore_ascii_case(name))
            .map(|(_, v)| v.to_string_lossy().into_owned())
    }

    #[test]
    fn system_env_has_exactly_the_minimal_variables() {
        let env = minimal_env();
        let mut names: Vec<String> = env
            .iter()
            .map(|(k, _)| k.to_string_lossy().to_ascii_uppercase())
            .collect();
        names.sort();
        assert_eq!(
            names,
            [
                "NODEFAULTCURRENTDIRECTORYINEXEPATH",
                "PATH",
                "SYSTEMROOT",
                "TEMP",
                "TMP"
            ]
        );
        assert_eq!(
            env_value(&env, "NoDefaultCurrentDirectoryInExePath").as_deref(),
            Some("1")
        );
        assert_eq!(env_value(&env, "SystemRoot").as_deref(), Some(ROOT));
        assert_eq!(env_value(&env, "TEMP").as_deref(), Some(TEMP));
        assert_eq!(env_value(&env, "TMP").as_deref(), Some(TEMP));
        // Y es un entorno válido para `env_block`.
        env_block(&env).expect("bloque del entorno mínimo");
    }

    #[test]
    fn system_env_path_is_only_system_folders_never_the_users() {
        let env = minimal_env();
        let path = env_value(&env, "PATH").expect("PATH");
        let entries: Vec<&str> = path.split(';').filter(|e| !e.is_empty()).collect();
        assert_eq!(entries.first().copied(), Some(SYS32), "System32 primero");
        assert!(
            entries.iter().all(|e| e.starts_with(ROOT)),
            "solo carpetas del sistema: {path}"
        );
        // Tampoco aparece nada del padre.
        if let Ok(parent_path) = std::env::var("PATH") {
            assert_ne!(path, parent_path);
        }
    }

    #[test]
    fn station_error_says_what_failed_and_keeps_the_cause() {
        let e = station_error(io::Error::from_raw_os_error(5));
        assert!(
            e.to_string()
                .starts_with("no se pudo crear la estación de ventanas propia de la barrera: "),
            "{e}"
        );
        assert_eq!(e.kind(), io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn desktop_name_is_dayana_dash_16_lowercase_hex_digits() {
        assert_eq!(
            desktop_name([0, 1, 2, 3, 4, 5, 6, 7]),
            "dayana-0001020304050607"
        );
        assert_eq!(
            desktop_name([0xAB, 0xCD, 0xEF, 0, 0xFF, 0x10, 0x20, 0x30]),
            "dayana-abcdef00ff102030"
        );
        assert_ne!(desktop_name([0; 8]), desktop_name([1; 8]));
    }

    // Doble de la barrera completa: cuenta lo que queda vivo y en qué orden se suelta.

    use std::rc::Rc;

    type Names = Rc<RefCell<Vec<&'static str>>>;

    /// Un objeto de Windows de mentira: está «vivo» desde que se crea hasta que se suelta.
    struct Obj {
        name: &'static str,
        live: Names,
        drops: Names,
    }

    impl Drop for Obj {
        fn drop(&mut self) {
            let mut live = self.live.borrow_mut();
            if let Some(i) = live.iter().position(|n| *n == self.name) {
                live.remove(i);
            }
            self.drops.borrow_mut().push(self.name);
        }
    }

    struct FakeIo {
        _read: Obj,
        child_ends: Option<Obj>,
    }

    /// Lo que vio `create_suspended_full`.
    #[derive(Default, Clone)]
    struct Seen {
        cmdline: String,
        env: Vec<String>,
        cwd: PathBuf,
        handles: Vec<usize>,
        desktop_alive: bool,
        station_alive: bool,
        /// La memoria que pidió `limit_job_with` (0 si no se llamó).
        piped_memory: usize,
    }

    const STD_HANDLES: [usize; 3] = [101, 102, 103];

    /// Los pasos de `barrier_with` que llaman a Win32, en orden.
    const STEPS: [&str; 14] = [
        "base_env",
        "token",
        "job",
        "job_limits",
        "job_ui",
        "station",
        "sanitize_station",
        "desktop",
        "io",
        "std_handles",
        "create",
        "release_child_ends",
        "assign",
        "resume",
    ];

    #[derive(Default)]
    struct TrackSys {
        fail_at: Option<&'static str>,
        terminate_fails: bool,
        log: RefCell<Vec<&'static str>>,
        live: Names,
        drops: Names,
        seen: RefCell<Seen>,
    }

    impl TrackSys {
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
        fn obj(&self, name: &'static str) -> Obj {
            self.live.borrow_mut().push(name);
            Obj {
                name,
                live: Rc::clone(&self.live),
                drops: Rc::clone(&self.drops),
            }
        }
        fn calls(&self) -> Vec<&'static str> {
            self.log.borrow().clone()
        }
        fn live_sorted(&self) -> Vec<&'static str> {
            let mut live = self.live.borrow().clone();
            live.sort_unstable();
            live
        }
    }

    impl BarrierSys for TrackSys {
        type Token = Obj;
        type Job = Obj;
        type Proc = Obj;
        fn restricted_token(&self) -> io::Result<Obj> {
            self.step("token")?;
            Ok(self.obj("token"))
        }
        fn create_job(&self) -> io::Result<Obj> {
            self.step("job")?;
            Ok(self.obj("job"))
        }
        fn create_suspended(&self, _: &Obj, _: &Path, _: &mut [u16]) -> io::Result<Obj> {
            // La barrera completa usa `create_suspended_full`; este camino es el de la sonda.
            Err(io::Error::other("la barrera completa no usa este paso"))
        }
        fn assign(&self, _job: &Obj, _process: &Obj) -> io::Result<()> {
            self.step("assign")
        }
        fn resume(&self, _process: &Obj) -> io::Result<()> {
            self.step("resume")
        }
        fn terminate(&self, _process: &Obj) -> io::Result<()> {
            self.log.borrow_mut().push("terminate");
            if self.terminate_fails {
                return Err(io::Error::other("terminate-boom"));
            }
            Ok(())
        }
    }

    impl FullSys for TrackSys {
        type Station = Obj;
        type Desktop = Obj;
        type Io = FakeIo;
        fn base_env(&self) -> io::Result<Vec<(OsString, OsString)>> {
            self.step("base_env")?;
            Ok(os_pairs(&[
                ("PATH", SYS32),
                ("SystemRoot", ROOT),
                ("NoDefaultCurrentDirectoryInExePath", "1"),
                ("TEMP", TEMP),
                ("TMP", TEMP),
            ]))
        }
        fn limit_job(&self, _job: &Obj) -> io::Result<()> {
            self.step("job_limits")
        }
        fn restrict_job_ui(&self, _job: &Obj) -> io::Result<()> {
            self.step("job_ui")
        }
        fn create_window_station(&self) -> io::Result<Obj> {
            self.step("station")?;
            Ok(self.obj("station"))
        }
        fn sanitize_window_station(&self, _station: &Obj) -> io::Result<()> {
            self.step("sanitize_station")
        }
        fn create_desktop(&self, _station: &Obj) -> io::Result<Obj> {
            self.step("desktop")?;
            Ok(self.obj("desktop"))
        }
        fn create_io(&self) -> io::Result<FakeIo> {
            self.step("io")?;
            Ok(FakeIo {
                _read: self.obj("io_read"),
                child_ends: Some(self.obj("io_child_ends")),
            })
        }
        fn create_io_piped(&self) -> io::Result<FakeIo> {
            self.step("io_piped")?;
            Ok(FakeIo {
                _read: self.obj("io_read"),
                child_ends: Some(self.obj("io_child_ends")),
            })
        }
        fn limit_job_with(&self, _job: &Obj, memory_limit: usize) -> io::Result<()> {
            self.seen.borrow_mut().piped_memory = memory_limit;
            self.step("job_limits_piped")
        }
        fn std_handles(&self, _io: &FakeIo) -> io::Result<[usize; 3]> {
            self.step("std_handles")?;
            Ok(STD_HANDLES)
        }
        fn create_suspended_full(
            &self,
            _token: &Obj,
            _desktop: &Obj,
            handles: [usize; 3],
            launch: Launch<'_>,
        ) -> io::Result<Obj> {
            let env = launch
                .env
                .split(|c| *c == 0)
                .map(String::from_utf16_lossy)
                .collect();
            let previous = self.seen.borrow().piped_memory;
            *self.seen.borrow_mut() = Seen {
                cmdline: String::from_utf16_lossy(launch.cmdline),
                env,
                cwd: launch.cwd.to_path_buf(),
                handles: handles.to_vec(),
                desktop_alive: self.live.borrow().contains(&"desktop"),
                station_alive: self.live.borrow().contains(&"station"),
                // El valor lo puso `limit_job_with`; `create_suspended_full` corre después y no debe
                // pisarlo, o la comprobación de la memoria pedida no vería nada.
                piped_memory: previous,
            };
            self.step("create")?;
            Ok(self.obj("proc"))
        }
        fn release_child_ends(&self, io: &mut FakeIo) {
            self.log.borrow_mut().push("release_child_ends");
            io.child_ends = None;
        }
    }

    fn good_spec() -> BarrierSpec {
        BarrierSpec {
            exe: PathBuf::from(r"C:\x\app.exe"),
            args: vec![OsString::from("a b")],
            env: os_pairs(&[("GIT_CONFIG_NOSYSTEM", "1")]),
            cwd: PathBuf::from(r"C:\Users\x"),
        }
    }

    #[test]
    fn barrier_with_happy_path_runs_every_step_in_order() {
        let sys = TrackSys::default();
        let launched = barrier_with(&sys, &good_spec()).expect("debe lanzar");
        assert_eq!(sys.calls(), STEPS);
        // Vive lo que tiene que vivir: el token y los extremos del hijo ya se soltaron.
        assert_eq!(
            sys.live_sorted(),
            ["desktop", "io_read", "job", "proc", "station"],
            "quedan vivos justo los objetos de `Launched`"
        );
        drop(launched);
        assert!(sys.live.borrow().is_empty(), "{:?}", sys.live);
    }

    #[test]
    fn barrier_with_passes_cmdline_cwd_env_and_exactly_the_three_std_handles() {
        let sys = TrackSys::default();
        let _launched = barrier_with(&sys, &good_spec()).expect("debe lanzar");
        let seen = sys.seen.borrow().clone();
        assert_eq!(seen.cmdline, "\"C:\\x\\app.exe\" \"a b\"\0");
        assert_eq!(seen.cwd, PathBuf::from(r"C:\Users\x"));
        // HANDLE_LIST: los 3 handles estándar del hijo, los que dio `std_handles`, y ninguno más.
        assert_eq!(seen.handles, STD_HANDLES);
        // Hay escritorio privado ya creado cuando se crea el proceso.
        assert!(seen.desktop_alive);
        assert!(seen.station_alive);
        // Entorno: el mínimo y lo de quien llama, ordenado y terminado con el NUL doble.
        assert_eq!(
            seen.env,
            [
                "GIT_CONFIG_NOSYSTEM=1",
                "NoDefaultCurrentDirectoryInExePath=1",
                &format!("PATH={SYS32}"),
                &format!("SystemRoot={ROOT}"),
                &format!("TEMP={TEMP}"),
                &format!("TMP={TEMP}"),
                "",
                ""
            ]
        );
    }

    #[test]
    fn barrier_with_failure_at_each_step_runs_nothing_and_leaks_nothing() {
        let create = STEPS.iter().position(|s| *s == "create").expect("create");
        for (i, step) in STEPS.iter().enumerate() {
            if *step == "release_child_ends" {
                // Cerrar los extremos no puede fallar: no devuelve `Result`.
                continue;
            }
            let sys = TrackSys::failing_at(step);
            let err = match barrier_with(&sys, &good_spec()) {
                Ok(_) => panic!("{step}: debía fallar"),
                Err(err) => err,
            };
            assert_eq!(err.kind(), io::ErrorKind::PermissionDenied, "{step}: {err}");
            assert!(err.to_string().contains(step), "{step}: {err}");
            // Se llega hasta el paso que falla y no se sigue.
            let mut expected: Vec<&str> = STEPS[..=i].to_vec();
            // Si el proceso ya existía (suspendido), se termina; nunca se deja suelto.
            if i > create {
                expected.push("terminate");
            }
            // Los pasos que no se llegaron a dar no están: sobre todo `create` y `resume`.
            assert_eq!(sys.calls(), expected, "{step}");
            if i < create {
                assert!(!sys.calls().contains(&"create"), "{step}: no hay proceso");
            }
            if *step != "resume" {
                assert!(!sys.calls().contains(&"resume"), "{step}: nunca se reanuda");
            }
            // Ningún handle ni objeto se filtra.
            assert!(sys.live.borrow().is_empty(), "{step}: {:?}", sys.live);
        }
    }

    #[test]
    fn barrier_with_piped_asks_for_a_stdin_pipe_and_the_given_memory() {
        // RED: `barrier_with_piped` aún devuelve `Unsupported`; cuando exista, debe usar `io_piped`
        // (tubería de stdin) y `job_limits_piped` con la memoria pedida, no el NUL ni `JOB_MEMORY_LIMIT`.
        let sys = TrackSys::default();
        let memory = 64 * 1024 * 1024;
        let _launched = barrier_with_piped(&sys, &good_spec(), memory).expect("debe lanzar");
        let calls = sys.calls();
        assert!(
            calls.contains(&"io_piped"),
            "faltó la tubería de stdin: {calls:?}"
        );
        assert!(
            !calls.contains(&"io"),
            "no debe usarse el NUL de stdin: {calls:?}"
        );
        assert!(
            calls.contains(&"job_limits_piped"),
            "faltó el límite con la memoria pedida: {calls:?}"
        );
        assert_eq!(sys.seen.borrow().piped_memory, memory);
    }

    #[test]
    fn barrier_with_piped_if_the_stdin_pipe_fails_nothing_is_launched() {
        // RED: si crear la tubería de stdin falla, no se crea el proceso ni se asigna ni se reanuda.
        let sys = TrackSys::failing_at("io_piped");
        let err = match barrier_with_piped(&sys, &good_spec(), 64 * 1024 * 1024) {
            Ok(_) => panic!("debía fallar al crear la tubería"),
            Err(err) => err,
        };
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied, "{err}");
        let calls = sys.calls();
        assert!(
            !calls.contains(&"create"),
            "no debe haber proceso: {calls:?}"
        );
        assert!(!calls.contains(&"assign"), "{calls:?}");
        assert!(!calls.contains(&"resume"), "{calls:?}");
        assert!(sys.live.borrow().is_empty(), "{:?}", sys.live);
    }

    #[test]
    fn barrier_with_terminate_failure_is_still_err_and_mentions_both() {
        for step in ["assign", "resume"] {
            let sys = TrackSys {
                terminate_fails: true,
                ..TrackSys::failing_at(step)
            };
            let err = match barrier_with(&sys, &good_spec()) {
                Ok(_) => panic!("{step}: debía fallar"),
                Err(err) => err,
            };
            assert_eq!(err.kind(), io::ErrorKind::PermissionDenied, "{step}");
            let text = err.to_string();
            assert!(text.contains("terminate-boom"), "{step}: {text}");
            assert!(text.contains(step), "{step}: {text}");
            assert!(sys.live.borrow().is_empty(), "{step}: {:?}", sys.live);
        }
    }

    #[test]
    fn barrier_with_rejects_a_bad_spec_before_touching_anything() {
        let cases: Vec<(&str, BarrierSpec)> = vec![
            (
                "exe relativo",
                BarrierSpec {
                    exe: PathBuf::from("app.exe"),
                    ..good_spec()
                },
            ),
            (
                "script .bat",
                BarrierSpec {
                    exe: PathBuf::from(r"C:\x\run.bat"),
                    ..good_spec()
                },
            ),
            (
                "NUL en un argumento",
                BarrierSpec {
                    args: vec![OsString::from("a\0b")],
                    ..good_spec()
                },
            ),
            (
                "carpeta relativa",
                BarrierSpec {
                    cwd: PathBuf::from("relativa"),
                    ..good_spec()
                },
            ),
            (
                "carpeta con NUL",
                BarrierSpec {
                    cwd: PathBuf::from("C:\\x\0y"),
                    ..good_spec()
                },
            ),
            (
                "variable con `=` en el nombre",
                BarrierSpec {
                    env: os_pairs(&[("A=B", "1")]),
                    ..good_spec()
                },
            ),
            (
                "variable repetida",
                BarrierSpec {
                    env: os_pairs(&[("X", "1"), ("x", "2")]),
                    ..good_spec()
                },
            ),
        ];
        for (why, spec) in cases {
            let sys = TrackSys::default();
            let err = match barrier_with(&sys, &spec) {
                Ok(_) => panic!("{why}: debía fallar"),
                Err(err) => err,
            };
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{why}: {err}");
            assert!(sys.calls().is_empty(), "{why}: {:?}", sys.calls());
        }
    }

    #[test]
    fn barrier_with_does_not_let_the_caller_override_the_minimal_environment() {
        // Pisar PATH daría al hijo el PATH del usuario: fallo cerrado, y sin crear nada más.
        let spec = BarrierSpec {
            env: os_pairs(&[("path", r"C:\Users\x\bin")]),
            ..good_spec()
        };
        let sys = TrackSys::default();
        let err = match barrier_with(&sys, &spec) {
            Ok(_) => panic!("debía fallar"),
            Err(err) => err,
        };
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{err}");
        assert_eq!(sys.calls(), ["base_env"]);
        assert!(sys.live.borrow().is_empty());
    }

    #[test]
    fn launched_closes_the_job_then_the_desktop_then_its_station() {
        let sys = TrackSys::default();
        let launched = barrier_with(&sys, &good_spec()).expect("debe lanzar");
        sys.drops.borrow_mut().clear();
        drop(launched);
        let order: Vec<&str> = sys
            .drops
            .borrow()
            .iter()
            .copied()
            .filter(|n| matches!(*n, "job" | "desktop" | "station"))
            .collect();
        assert_eq!(order, ["job", "desktop", "station"]);
    }

    // Lo real, en Wine (si Wine no lo soporta, GREEN lo marca `#[ignore]` con el motivo).

    use std::io::Read;
    use std::sync::mpsc;

    /// Lee un extremo de tubería hasta el final en otro hilo; el resultado llega por el canal.
    fn read_in_thread(mut file: File) -> mpsc::Receiver<String> {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            // Un error de lectura se queda como texto vacío: la prueba que lo mire fallará por el contenido.
            if file.read_to_end(&mut bytes).is_ok() {
                // Si el receptor ya no está, nadie espera el texto.
                tx.send(String::from_utf8_lossy(&bytes).into_owned()).ok();
            }
        });
        rx
    }

    fn cmd_spec(cmd_args: &[&str], cwd: &Path) -> BarrierSpec {
        let mut args = vec![OsString::from("/d"), OsString::from("/c")];
        args.extend(cmd_args.iter().map(OsString::from));
        BarrierSpec {
            exe: cmd_exe(),
            args,
            env: os_pairs(&[("GIT_CONFIG_NOSYSTEM", "1")]),
            cwd: cwd.to_path_buf(),
        }
    }

    /// Lanza, espera hasta 30 s y devuelve `(código, stdout, stderr)`.
    fn run_to_end(cmd_args: &[&str]) -> (u32, String, String) {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut child = barrier_spawn(&cmd_spec(cmd_args, dir.path())).expect("barrier_spawn");
        let out = read_in_thread(child.take_stdout().expect("stdout"));
        let err = read_in_thread(child.take_stderr().expect("stderr"));
        let code = child.wait(Duration::from_secs(30)).expect("wait");
        let limit = Duration::from_secs(10);
        (
            code,
            out.recv_timeout(limit).expect("stdout hasta el final"),
            err.recv_timeout(limit).expect("stderr hasta el final"),
        )
    }

    #[test]
    fn barrier_spawn_captures_stdout() {
        let (code, out, err) = run_to_end(&["echo hola"]);
        assert_eq!(code, 0);
        assert_eq!(out.trim(), "hola");
        assert_eq!(err, "");
    }

    #[test]
    fn barrier_spawn_captures_stderr_apart_from_stdout() {
        let (code, out, err) = run_to_end(&["echo mal 1>&2"]);
        assert_eq!(code, 0);
        assert_eq!(out, "");
        assert_eq!(err.trim(), "mal");
    }

    #[test]
    fn barrier_spawn_returns_the_exit_code() {
        let (code, _, _) = run_to_end(&["exit 7"]);
        assert_eq!(code, 7);
    }

    #[test]
    fn barrier_spawn_stdin_is_closed_so_a_read_gets_eof_and_not_a_value() {
        // Con stdin cerrado (NUL), `set /p` ve el final del archivo: no se cuelga Y no recibe ningún
        // valor, así que `x` queda sin definir (código 4). Si leyera algo, `x` estaría definida (3).
        let (code, out, err) = run_to_end(&["set /p x= & if defined x (exit 3) else (exit 4)"]);
        assert_eq!(code, 4, "stdin no estaba cerrado: {out:?} {err:?}");
    }

    /// Lanza con `barrier_spawn_piped`, escribe `input` en stdin, cierra el escritor y devuelve
    /// `(código, stdout, stderr)`.
    fn run_piped_to_end(cmd_args: &[&str], input: &[u8]) -> (u32, String, String) {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut child = barrier_spawn_piped(&cmd_spec(cmd_args, dir.path()), 64 * 1024 * 1024)
            .expect("barrier_spawn_piped");
        let out = read_in_thread(child.take_stdout().expect("stdout"));
        let err = read_in_thread(child.take_stderr().expect("stderr"));
        {
            use std::io::Write;
            let mut stdin = child.take_stdin().expect("stdin");
            stdin.write_all(input).expect("escribir stdin");
            // Al soltar `stdin` se cierra la tubería: el hijo ve el final.
        }
        let code = child.wait(Duration::from_secs(30)).expect("wait");
        let limit = Duration::from_secs(10);
        (
            code,
            out.recv_timeout(limit).expect("stdout hasta el final"),
            err.recv_timeout(limit).expect("stderr hasta el final"),
        )
    }

    #[test]
    fn barrier_spawn_piped_finds_stdin() {
        // `findstr` con un patrón que case copia esa línea de stdin a stdout: si la tubería llega, el
        // texto vuelve. Se usa un patrón literal (`hola`) y no la regex `findstr .`, que en Wine leyendo
        // de una tubería sale con código 1 y sin salida aunque la entrada llegue.
        let (code, out, err) = run_piped_to_end(&["findstr hola"], b"hola\r\n");
        assert_eq!(code, 0, "stderr: {err:?}");
        assert_eq!(out.trim(), "hola");
    }

    #[test]
    fn barrier_spawn_piped_sees_eof_when_the_writer_is_dropped() {
        // `sort` sin entrada acaba al ver el final de stdin; si no lo viera, no terminaría.
        let (code, _, err) = run_piped_to_end(&["sort"], b"");
        assert_eq!(code, 0, "stderr: {err:?}");
    }

    #[test]
    fn barrier_spawn_piped_kill_unblocks_the_child() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut child =
            barrier_spawn_piped(&cmd_spec(&["findstr zzz"], dir.path()), 64 * 1024 * 1024)
                .expect("barrier_spawn_piped");
        let out = read_in_thread(child.take_stdout().expect("stdout"));
        // Se deja el escritor abierto y sin datos: el hijo espera en stdin. Matarlo lo desbloquea.
        let _stdin = child.take_stdin().expect("stdin");
        child.kill().expect("kill");
        let code = child.wait(Duration::from_secs(30)).expect("wait tras kill");
        assert_eq!(code, 1, "el código de `kill` es 1");
        drop(out.recv_timeout(Duration::from_secs(10)));
    }

    /// Lo que el hijo `echo_stdin` escribe antes de copiar: lo anterior es de `libtest`.
    const ECHO_MARK: &[u8] = b"<<eco>>";

    /// Hija: copia su stdin a su stdout, byte a byte.
    fn probe_echo_stdin() -> i32 {
        use std::io::Write;
        let mut out = io::stdout().lock();
        let copied = out
            .write_all(ECHO_MARK)
            .and_then(|()| io::copy(&mut io::stdin().lock(), &mut out))
            .and_then(|_| out.flush());
        match copied {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("no se pudo copiar stdin: {e}");
                PROBE_BROKEN
            }
        }
    }

    #[test]
    #[ignore = "ida y vuelta de 1 MB binario: en el PC (G3-E1) y lenta"]
    fn barrier_spawn_piped_round_trips_a_megabyte() {
        // 1 MB binario por las dos tuberías sin pérdidas ni conversión de texto. El hijo es este mismo
        // binario: `sort` de cmd no sirve para datos binarios.
        let input: Vec<u8> = (0..1024 * 1024).map(|i| (i % 251) as u8).collect();
        let dir = tempfile::tempdir().expect("tempdir");
        let spec = probe_spec("echo_stdin", "", dir.path());
        let mut child = barrier_spawn_piped(&spec, 64 * 1024 * 1024).expect("barrier_spawn_piped");
        let mut stdout = child.take_stdout().expect("stdout");
        let (tx, out) = mpsc::channel();
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            // Si el receptor ya no está, nadie espera la salida.
            tx.send(stdout.read_to_end(&mut bytes).map(|_| bytes)).ok();
        });
        let err = read_in_thread(child.take_stderr().expect("stderr"));
        let written = {
            use std::io::Write;
            let mut stdin = child.take_stdin().expect("stdin");
            stdin.write_all(&input)
        };
        let code = child.wait(Duration::from_secs(60)).expect("wait");
        let limit = Duration::from_secs(60);
        let err = err.recv_timeout(limit).expect("stderr hasta el final");
        written.unwrap_or_else(|e| panic!("escribir 1 MB: {e}; código {code:#x}; {err}"));
        assert_eq!(code, 0, "stderr: {err}");
        let out = out
            .recv_timeout(limit)
            .expect("stdout hasta el final")
            .expect("leer stdout");
        let at = out
            .windows(ECHO_MARK.len())
            .position(|w| w == ECHO_MARK)
            .expect("la marca del hijo");
        let back = &out[at + ECHO_MARK.len()..];
        assert_eq!(back.len(), input.len(), "longitud; stderr: {err}");
        assert!(back == input, "el contenido cambió");
    }

    #[test]
    fn barrier_spawn_child_gets_the_minimal_environment_and_the_given_cwd() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut child = barrier_spawn(&cmd_spec(&["set"], dir.path())).expect("barrier_spawn");
        let out = read_in_thread(child.take_stdout().expect("stdout"));
        child.wait(Duration::from_secs(30)).expect("wait");
        let set = out.recv_timeout(Duration::from_secs(10)).expect("salida");
        let lines: Vec<&str> = set.lines().collect();
        let value = |name: &str| {
            lines.iter().find_map(|l| {
                let (k, v) = l.split_once('=')?;
                k.eq_ignore_ascii_case(name).then_some(v)
            })
        };
        assert_eq!(value("NoDefaultCurrentDirectoryInExePath"), Some("1"));
        assert_eq!(value("GIT_CONFIG_NOSYSTEM"), Some("1"), "lo de quien llama");
        let root = value("SystemRoot").expect(&set).to_ascii_lowercase();
        // PATH: solo carpetas del sistema, con System32 la primera y todo bajo `SystemRoot`.
        let path = value("PATH").unwrap_or_else(|| panic!("el hijo no tiene PATH: {set}"));
        let entries: Vec<String> = path
            .split(';')
            .filter(|e| !e.is_empty())
            .map(str::to_ascii_lowercase)
            .collect();
        let system32 = cmd_exe()
            .parent()
            .expect("carpeta de cmd")
            .to_string_lossy()
            .to_ascii_lowercase();
        assert_eq!(entries.first(), Some(&system32), "System32 primero: {path}");
        assert!(
            entries.iter().all(|e| e.starts_with(&root)),
            "todo bajo SystemRoot ({root}): {path}"
        );
        // TEMP y TMP: la carpeta `Dayana-tmp` de ADR-68, no el `Temp` del usuario ni el del padre.
        let (temp, tmp) = (value("TEMP"), value("TMP"));
        assert_eq!(temp, tmp, "TEMP y TMP iguales: {set}");
        let temp = temp.unwrap_or_else(|| panic!("el hijo no tiene TEMP: {set}"));
        assert!(
            temp.to_ascii_lowercase().ends_with(r"\dayana-tmp"),
            "TEMP = {temp}"
        );
        // Nada del entorno del usuario: ni su perfil, ni sus datos, ni su PATH.
        assert_eq!(value("USERPROFILE"), None, "{set}");
        assert_eq!(value("APPDATA"), None, "{set}");
        if let Ok(parent_path) = std::env::var("PATH") {
            assert_ne!(value("PATH"), Some(parent_path.as_str()));
        }
        // La carpeta de trabajo es la pedida y no la del padre.
        let (_, cd, _) = run_to_end_in(dir.path(), &["cd"]);
        let name = dir.path().file_name().expect("nombre").to_string_lossy();
        assert!(
            cd.trim()
                .to_ascii_lowercase()
                .contains(&name.to_ascii_lowercase()),
            "{cd}"
        );
    }

    /// Como `run_to_end`, pero en la carpeta dada.
    fn run_to_end_in(cwd: &Path, cmd_args: &[&str]) -> (u32, String, String) {
        let mut child = barrier_spawn(&cmd_spec(cmd_args, cwd)).expect("barrier_spawn");
        let out = read_in_thread(child.take_stdout().expect("stdout"));
        let err = read_in_thread(child.take_stderr().expect("stderr"));
        let code = child.wait(Duration::from_secs(30)).expect("wait");
        let limit = Duration::from_secs(10);
        (
            code,
            out.recv_timeout(limit).expect("stdout hasta el final"),
            err.recv_timeout(limit).expect("stderr hasta el final"),
        )
    }

    #[test]
    fn barrier_spawn_rejects_a_bad_spec_without_running_anything() {
        let dir = tempfile::tempdir().expect("tempdir");
        for exe in ["cmd.exe", r"C:\x\run.bat", r"C:\x\run.CMD"] {
            let spec = BarrierSpec {
                exe: PathBuf::from(exe),
                ..cmd_spec(&["exit 0"], dir.path())
            };
            let err = barrier_spawn(&spec).expect_err(exe);
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{exe}: {err}");
        }
    }

    #[test]
    fn barrier_child_wait_times_out_while_the_child_is_alive() {
        let dir = tempfile::tempdir().expect("tempdir");
        let spec = cmd_spec(&["ping -n 30 127.0.0.1"], dir.path());
        let child = barrier_spawn(&spec).expect("barrier_spawn");
        let started = std::time::Instant::now();
        let err = child
            .wait(Duration::from_millis(300))
            .expect_err("sigue vivo tras 300 ms");
        assert_eq!(err.kind(), io::ErrorKind::TimedOut, "{err}");
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    /// Lanza un nieto (`cmd` dentro de `cmd`, que hace `ping` unos 2 minutos) y devuelve el hijo con el
    /// lector de su stdout. El nieto hereda la tubería: solo hay fin de lectura si TODO el árbol muere.
    /// Los 2 minutos del `ping` frente a los 25 s de espera dejan un margen que no depende de la carga.
    fn spawn_tree(dir: &Path) -> (BarrierChild, mpsc::Receiver<String>) {
        let spec = cmd_spec(&["cmd /d /c ping -n 120 127.0.0.1"], dir);
        let mut child = barrier_spawn(&spec).expect("barrier_spawn");
        let out = read_in_thread(child.take_stdout().expect("stdout"));
        let err = child
            .wait(Duration::from_millis(300))
            .expect_err("sigue vivo tras 300 ms");
        assert_eq!(err.kind(), io::ErrorKind::TimedOut, "{err}");
        (child, out)
    }

    #[test]
    fn barrier_child_kill_ends_the_whole_tree() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (child, out) = spawn_tree(dir.path());
        child.kill().expect("kill");
        child
            .wait(Duration::from_secs(15))
            .expect("tras kill, wait acaba enseguida");
        // El fin de la tubería llega solo si el nieto murió también (`ping` tardaría 2 minutos).
        out.recv_timeout(Duration::from_secs(25))
            .expect("el árbol debía morir con kill()");
    }

    #[test]
    fn dropping_a_barrier_child_ends_the_whole_tree() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (child, out) = spawn_tree(dir.path());
        drop(child);
        out.recv_timeout(Duration::from_secs(25))
            .expect("el árbol debía morir al soltar el hijo");
    }

    // Solo en el PC: Wine no guarda estas cosas o no las devuelve (se lanzan con `--include-ignored`).

    use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, GetHandleInformation};
    use windows_sys::Win32::Security::Authorization::SE_KERNEL_OBJECT;
    use windows_sys::Win32::Storage::FileSystem::PIPE_ACCESS_DUPLEX;
    use windows_sys::Win32::System::JobObjects::{
        JOB_OBJECT_LIMIT_ACTIVE_PROCESS, JOB_OBJECT_LIMIT_JOB_MEMORY,
        JOBOBJECT_BASIC_UI_RESTRICTIONS, JobObjectBasicUIRestrictions,
    };
    use windows_sys::Win32::System::Pipes::{CreateNamedPipeW, PIPE_TYPE_BYTE};
    use windows_sys::Win32::System::StationsAndDesktops::{
        DESKTOP_JOURNALRECORD, DESKTOP_READOBJECTS, GetThreadDesktop, OpenDesktopW,
        OpenInputDesktop, OpenWindowStationW,
    };
    use windows_sys::Win32::System::Threading::{CreateEventW, CreateMutexW, PROCESS_VM_WRITE};

    /// `MAXIMUM_ALLOWED`: lo máximo que la DACL deje (`Win32_System_SystemServices` no está activada).
    const MAXIMUM_ALLOWED: u32 = 0x0200_0000;
    use windows_sys::Win32::System::Threading::{THREAD_SET_CONTEXT, THREAD_SUSPEND_RESUME};
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN};
    use windows_sys::core::BOOL;

    #[test]
    #[ignore = "los límites del job se leen de vuelta con QueryInformationJobObject, que Wine 10 no rellena bien; se comprueba en el PC (W-07b)"]
    fn real_barrier_job_has_the_memory_process_and_ui_limits() {
        let dir = tempfile::tempdir().expect("tempdir");
        let spec = cmd_spec(&["ping -n 30 127.0.0.1"], dir.path());
        let child = barrier_spawn(&spec).expect("barrier_spawn");
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        let size =
            to_u32(std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>()).expect("u32");
        // SAFETY: `job` es un handle de job con `JOB_OBJECT_QUERY`; `info` mide `size` bytes y vive
        // durante la llamada; la longitud devuelta es opcional (nula).
        let ok = unsafe {
            QueryInformationJobObject(
                child.job.as_raw_handle(),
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
        let mut inside: BOOL = 0;
        // SAFETY: ambos son handles abiertos (`process` con `QUERY_LIMITED_INFORMATION` o más, `job` con
        // `JOB_OBJECT_QUERY`); `inside` es de salida.
        let ok = unsafe {
            IsProcessInJob(
                child.process.as_raw_handle(),
                child.job.as_raw_handle(),
                &mut inside,
            )
        };
        assert_ne!(ok, 0, "IsProcessInJob: {}", io::Error::last_os_error());
        assert_ne!(inside, 0, "el proceso hijo no está en el job de la barrera");
        let flags = info.BasicLimitInformation.LimitFlags;
        for (name, bit) in [
            ("KILL_ON_JOB_CLOSE", JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE),
            ("JOB_MEMORY", JOB_OBJECT_LIMIT_JOB_MEMORY),
            ("ACTIVE_PROCESS", JOB_OBJECT_LIMIT_ACTIVE_PROCESS),
        ] {
            assert_ne!(flags & bit, 0, "{name} no está puesto: {flags:#x}");
        }
        let breakaway = JOB_OBJECT_LIMIT_BREAKAWAY_OK | JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK;
        assert_eq!(flags & breakaway, 0, "{flags:#x}");
        assert_eq!(info.JobMemoryLimit, JOB_MEMORY_LIMIT);
        assert_eq!(
            info.BasicLimitInformation.ActiveProcessLimit,
            JOB_PROCESS_LIMIT
        );

        let mut ui = JOBOBJECT_BASIC_UI_RESTRICTIONS::default();
        let ui_size = to_u32(std::mem::size_of::<JOBOBJECT_BASIC_UI_RESTRICTIONS>()).expect("u32");
        // SAFETY: igual que arriba, con `ui` en lugar de `info`.
        let ok = unsafe {
            QueryInformationJobObject(
                child.job.as_raw_handle(),
                JobObjectBasicUIRestrictions,
                ptr::from_mut(&mut ui).cast::<c_void>(),
                ui_size,
                ptr::null_mut(),
            )
        };
        assert_ne!(
            ok,
            0,
            "QueryInformationJobObject (UI): {}",
            io::Error::last_os_error()
        );
        assert_eq!(ui.UIRestrictionsClass, JOB_UI_RESTRICTIONS);
    }

    /// ¿Existe el escritorio `short` (UTF-16 con NUL) en `station`? `OpenDesktopW` mira la estación del
    /// proceso, así que se cambia a ella bajo `spawn_lock` y se vuelve siempre. No se enumera
    /// (`EnumDesktopsW` pide `WINSTA_ENUMDESKTOPS`, que la DACL de la estación del hijo no da).
    fn desktop_exists_in(station: &RealStation, short: &[u16]) -> io::Result<bool> {
        let _lock = spawn_lock();
        let mut swap = StationSwap::to(station)?;
        // SAFETY: `short` termina en NUL y vive durante la llamada.
        let raw = unsafe { OpenDesktopW(short.as_ptr(), 0, 0, DESKTOP_READOBJECTS) };
        let found = !raw.is_null();
        if found {
            // SAFETY: `raw` lo devolvió `OpenDesktopW` y nadie más lo cierra.
            unsafe { CloseDesktop(raw) };
        }
        swap.restore()?;
        Ok(found)
    }

    #[test]
    #[ignore = "el escritorio privado se comprueba cambiando de estación de ventanas, algo que solo da resultados fiables en una sesión real de Windows; se comprueba en el PC (W-07b)"]
    fn real_barrier_child_gets_a_private_desktop_closed_with_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let spec = cmd_spec(&["ping -n 30 127.0.0.1"], dir.path());
        let child = barrier_spawn(&spec).expect("barrier_spawn");

        // La estación con nombre nulo toma el de la sesión de inicio (`Service-0x…$`) y se COMPARTE entre
        // hijos: no se exige que sea nueva, solo que no sea `WinSta0`.
        let station_name = user_object_name(child._station.raw as HANDLE).expect("UOI_NAME");
        assert!(
            !station_name.eq_ignore_ascii_case("WinSta0"),
            "la estación del hijo no puede ser WinSta0: {station_name:?}"
        );

        // El escritorio es `dayana-…`, único del hijo, dentro de esa estación (`estación\escritorio`).
        let full = &child._desktop.name;
        let sep = full
            .iter()
            .position(|c| *c == u16::from(b'\\'))
            .expect("estación\\escritorio");
        let short: Vec<u16> = full[sep + 1..].to_vec();
        assert_eq!(short.last(), Some(&0), "debía terminar en NUL");
        let short_text = String::from_utf16_lossy(&short[..short.len() - 1]);
        assert!(short_text.starts_with("dayana-"), "{short_text:?}");

        // Un handle propio a la estación (el mismo acceso que pide el creador y que la DACL da al
        // usuario): mantiene viva la estación aunque el hijo la suelte y deja mirar dentro.
        let wide = to_wide(OsStr::new(&station_name)).expect("nombre");
        // SAFETY: `wide` termina en NUL y vive durante la llamada.
        let raw = unsafe { OpenWindowStationW(wide.as_ptr(), 0, STATION_CREATOR_ACCESS) };
        assert!(
            !raw.is_null(),
            "OpenWindowStationW({station_name}): {}",
            io::Error::last_os_error()
        );
        // Se adopta ya: el `Drop` cierra el handle.
        let mine = RealStation {
            raw: raw as usize,
            name: station_name,
        };
        assert!(
            desktop_exists_in(&mine, &short).expect("mirar el escritorio"),
            "el escritorio {short_text} debía existir mientras vive el hijo"
        );

        drop(child);
        // El escritorio se destruye cuando se cierra el último handle y mueren los procesos.
        let mut found = true;
        for _ in 0..50 {
            found = desktop_exists_in(&mine, &short).expect("mirar el escritorio");
            if !found {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(
            !found,
            "el escritorio {short_text} debía desaparecer con el hijo"
        );
    }

    /// SDDL de la DACL del propio proceso.
    fn own_process_dacl_sddl() -> String {
        // SAFETY: sin argumentos; da el PID del proceso.
        let pid = unsafe { GetCurrentProcessId() };
        // SAFETY: abrir un proceso por PID con solo `READ_CONTROL`.
        let raw = unsafe { OpenProcess(READ_CONTROL, 0, pid) };
        let process = owned_handle(raw).expect("OpenProcess(READ_CONTROL)");
        object_dacl_sddl(process.as_raw_handle())
    }

    #[test]
    #[ignore = "Wine 10 no guarda las DACL de los procesos y da una DACL por defecto nula al token (`protect_own_process` es Err); se comprueba en el PC (W-07b)"]
    fn protect_own_process_denies_the_marker_sid_once_and_first() {
        if !in_clean_process() {
            return assert_clean_run_passes(
                "tests::protect_own_process_denies_the_marker_sid_once_and_first",
            );
        }
        protect_own_process().expect("protect_own_process");
        // Idempotente: la segunda llamada no repite la ACE.
        protect_own_process().expect("protect_own_process (2)");
        let sddl = own_process_dacl_sddl();
        let needle = format!(";;;{MARKER_SID})");
        assert_eq!(sddl.matches(&needle).count(), 1, "{sddl}");
        assert_owner_rights_once(&sddl);
        // Es una ACE de denegar con acceso total (`GA` o su traducción), y va la primera (las `D` antes
        // que las `A`, como pide el orden canónico).
        let first_ace = sddl
            .split_once('(')
            .map(|(_, rest)| rest)
            .and_then(|rest| rest.split_once(')'))
            .map(|(ace, _)| ace)
            .expect("alguna ACE");
        assert!(first_ace.starts_with("D;"), "{sddl}");
        assert!(first_ace.ends_with(MARKER_SID), "{sddl}");
        assert!(
            first_ace.contains(";GA;") || first_ace.contains(";0x1fffff;"),
            "denegar todo: {sddl}"
        );
    }

    // --- W-07b T1, ronda 1 de la G2 ---

    // J: cada derecho que se quitó del escritorio privado, y solo esos.
    #[test]
    fn desktop_rights_leave_out_hooks_journals_and_switching() {
        const SWITCHDESKTOP: u32 = 0x100;
        const HOOKCONTROL: u32 = 0x08;
        const JOURNALRECORD: u32 = 0x10;
        const JOURNALPLAYBACK: u32 = 0x20;
        assert_eq!(DESKTOP_RIGHTS, 0x0002_00C7);
        for (name, bit) in [
            ("SWITCHDESKTOP", SWITCHDESKTOP),
            ("HOOKCONTROL", HOOKCONTROL),
            ("JOURNALRECORD", JOURNALRECORD),
            ("JOURNALPLAYBACK", JOURNALPLAYBACK),
        ] {
            assert_eq!(DESKTOP_RIGHTS & bit, 0, "{name} no debe estar");
        }
    }

    // F: `TEMP` y `TMP` de la barrera real son la carpeta de ADR-68.
    #[test]
    fn real_base_env_temp_is_dayana_tmp_under_local_appdata() {
        let env = RealSys::PRODUCTION.base_env().expect("base_env");
        let expected = known_folder(KnownFolder::LocalAppData)
            .expect("LocalAppData")
            .join("Dayana-tmp");
        for name in ["TEMP", "TMP"] {
            assert_eq!(
                env_value(&env, name).map(PathBuf::from),
                Some(expected.clone()),
                "{name}"
            );
        }
    }

    // E: rutas UNC.
    #[test]
    fn barrier_with_rejects_unc_exe_and_cwd_before_touching_anything() {
        let unc = [
            r"\\servidor\recurso\app.exe",
            "//servidor/recurso/app.exe",
            r"\\?\C:\x\app.exe",
            r"\\.\pipe\x",
        ];
        for path in unc {
            for (what, spec) in [
                (
                    "exe",
                    BarrierSpec {
                        exe: PathBuf::from(path),
                        ..good_spec()
                    },
                ),
                (
                    "cwd",
                    BarrierSpec {
                        cwd: PathBuf::from(path),
                        ..good_spec()
                    },
                ),
            ] {
                let sys = TrackSys::default();
                let err = match barrier_with(&sys, &spec) {
                    Ok(_) => panic!("{what} {path}: debía fallar"),
                    Err(err) => err,
                };
                assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{what} {path}");
                assert!(sys.calls().is_empty(), "{what} {path}: {:?}", sys.calls());
            }
        }
        // Una barra sola al principio, o una UNC en medio del texto, no es UNC.
        assert!(reject_unc(Path::new(r"C:\x\\y")).is_ok());
        assert!(reject_unc(Path::new(r"\x")).is_ok());
    }

    // C: la idempotencia de la DACL solo la da una ACE completa.
    fn marker_ace(allow: bool, inherit_only: bool, sid: &str, mask: u32) -> AceInfo {
        AceInfo {
            sid: sid.to_owned(),
            allow,
            inherit_only,
            mask,
        }
    }

    #[test]
    fn a_full_deny_of_the_marker_counts_as_protected() {
        let full = [marker_ace(false, false, MARKER_SID, PROCESS_ALL_ACCESS)];
        assert!(marker_deny_present(Some(&full), PROCESS_ALL_ACCESS).expect("decidir"));
        // Con más derechos de los pedidos también (y con bits genéricos añadidos).
        let more = [marker_ace(false, false, MARKER_SID, 0x101F_FFFF)];
        assert!(marker_deny_present(Some(&more), THREAD_ALL_ACCESS).expect("decidir"));
        // Entre otras ACE.
        let mixed = [
            marker_ace(true, false, USER_SID, PROCESS_ALL_ACCESS),
            marker_ace(false, false, MARKER_SID, PROCESS_ALL_ACCESS),
        ];
        assert!(marker_deny_present(Some(&mixed), PROCESS_ALL_ACCESS).expect("decidir"));
    }

    #[test]
    fn a_partial_inheritable_allow_or_foreign_ace_does_not_count_as_protected() {
        let not_enough: [(&str, AceInfo); 5] = [
            (
                "máscara parcial (sin PROCESS_VM_WRITE)",
                marker_ace(false, false, MARKER_SID, PROCESS_ALL_ACCESS & !0x20),
            ),
            (
                "solo el derecho de leer",
                marker_ace(false, false, MARKER_SID, 0x0010_0000),
            ),
            (
                "solo heredable",
                marker_ace(false, true, MARKER_SID, PROCESS_ALL_ACCESS),
            ),
            (
                "de permitir",
                marker_ace(true, false, MARKER_SID, PROCESS_ALL_ACCESS),
            ),
            (
                "de otro SID",
                marker_ace(false, false, USER_SID, PROCESS_ALL_ACCESS),
            ),
        ];
        for (why, ace) in not_enough {
            assert!(
                !marker_deny_present(Some(&[ace]), PROCESS_ALL_ACCESS).expect("decidir"),
                "{why}"
            );
        }
        assert!(!marker_deny_present(Some(&[]), PROCESS_ALL_ACCESS).expect("decidir"));
    }

    #[test]
    fn a_null_dacl_is_an_error_for_the_marker_check() {
        let err = marker_deny_present(None, PROCESS_ALL_ACCESS).expect_err("DACL nula");
        assert!(err.to_string().contains("nula"), "{err}");
    }

    // A3: la ACE `OW` sin derechos, que quita al dueño `READ_CONTROL` y `WRITE_DAC` implícitos.
    #[test]
    fn owner_rights_blocked_needs_exactly_one_plain_allow_with_no_mask() {
        let ow = |allow: bool, inherit_only: bool, mask: u32| {
            marker_ace(allow, inherit_only, OWNER_RIGHTS_SID, mask)
        };
        assert!(owner_rights_blocked(&[ow(true, false, 0)]));
        assert!(owner_rights_blocked(&[
            marker_ace(true, false, USER_SID, PROCESS_ALL_ACCESS),
            ow(true, false, 0),
        ]));
        let not_enough: [(&str, Vec<AceInfo>); 5] = [
            ("ninguna", vec![]),
            ("con derechos", vec![ow(true, false, 0x0002_0000)]),
            ("de denegar", vec![ow(false, false, 0)]),
            ("solo heredable", vec![ow(true, true, 0)]),
            ("repetida", vec![ow(true, false, 0), ow(true, false, 0)]),
        ];
        for (why, aces) in not_enough {
            assert!(!owner_rights_blocked(&aces), "{why}");
        }
    }

    #[test]
    fn barrier_fix_is_needed_until_both_the_marker_deny_and_owner_rights_are_there() {
        let deny = marker_ace(false, false, MARKER_SID, PROCESS_ALL_ACCESS);
        let owner = marker_ace(true, false, OWNER_RIGHTS_SID, 0);
        let full = PROCESS_ALL_ACCESS;
        // Nada: falta todo. Solo la `D`: falta la `OW` (un demonio protegido antes de A3 se repara).
        assert_eq!(
            barrier_fix_needed(Some(&[]), full).expect("decidir"),
            Some(true)
        );
        assert_eq!(
            barrier_fix_needed(Some(std::slice::from_ref(&deny)), full).expect("decidir"),
            Some(false)
        );
        // Solo la `OW`: falta la `D`.
        assert_eq!(
            barrier_fix_needed(Some(std::slice::from_ref(&owner)), full).expect("decidir"),
            Some(true)
        );
        // Las dos: no se toca (idempotente).
        assert_eq!(
            barrier_fix_needed(Some(&[deny, owner]), full).expect("decidir"),
            None
        );
        assert!(barrier_fix_needed(None, full).is_err());
    }

    /// La DACL de un descriptor hecho con SDDL (el descriptor es el dueño de la memoria).
    fn dacl_of(sd: &LocalMem) -> *mut ACL {
        let (mut present, mut defaulted) = (0, 0);
        let mut dacl: *mut ACL = ptr::null_mut();
        // SAFETY: `sd` es un descriptor válido que vive durante la llamada; los punteros de salida son válidos.
        let ok =
            unsafe { GetSecurityDescriptorDacl(sd.0, &mut present, &mut dacl, &mut defaulted) };
        assert_ne!(ok, 0, "GetSecurityDescriptorDacl");
        assert!(present != 0 && !dacl.is_null());
        dacl
    }

    /// Las ACE de la ACL armada, en orden.
    fn aces_of(acl: &mut NewAcl) -> Vec<AceInfo> {
        read_aces(acl.as_mut_ptr()).expect("leer").expect("no nula")
    }

    // La `OW` de máscara 0 SOBREVIVE (con `SetEntriesInAclW` se podía perder), va la última, la `D` la
    // primera, las demás ACE se conservan en orden y una `OW` con derechos se sustituye. Corre en Wine:
    // es solo la ACL en memoria.
    #[test]
    fn with_barrier_aces_keeps_the_zero_mask_owner_rights_and_replaces_a_granting_one() {
        let sd = sddl_to_descriptor(&format!("D:(A;;GA;;;SY)(A;;GR;;;OW)(A;;GA;;;{USER_SID})"))
            .expect("SDDL");
        let dacl = dacl_of(&sd);
        let before = read_aces(dacl).expect("leer").expect("no nula");
        assert_eq!(before.len(), 3, "{before:?}");
        assert_eq!(
            barrier_fix_needed(Some(&before), PROCESS_ALL_ACCESS).expect("decidir"),
            Some(true)
        );
        let mut acl = with_barrier_aces(dacl, PROCESS_ALL_ACCESS, true).expect("armar");
        let aces = aces_of(&mut acl);
        assert_eq!(aces.len(), 4, "{aces:?}");
        let first = aces.first().expect("alguna");
        assert!(
            !first.allow && first.sid == MARKER_SID && first.mask == PROCESS_ALL_ACCESS,
            "{aces:?}"
        );
        let owners: Vec<_> = aces.iter().filter(|a| a.sid == OWNER_RIGHTS_SID).collect();
        assert_eq!(owners.len(), 1, "{aces:?}");
        assert!(
            owners[0].allow && owners[0].mask == 0 && !owners[0].inherit_only,
            "{aces:?}"
        );
        assert_eq!(
            aces.last().map(|a| a.sid.as_str()),
            Some(OWNER_RIGHTS_SID),
            "{aces:?}"
        );
        // Las ACE de antes, salvo la `OW`, siguen en su orden.
        let rest: Vec<_> = aces[1..3].iter().map(|a| a.sid.as_str()).collect();
        assert_eq!(rest, ["S-1-5-18", USER_SID], "{aces:?}");
        // Ya completa: no hace falta nada más.
        assert_eq!(
            barrier_fix_needed(Some(&aces), PROCESS_ALL_ACCESS).expect("decidir"),
            None
        );
    }

    #[test]
    fn with_barrier_aces_only_adds_the_owner_rights_when_the_marker_deny_is_already_there() {
        let sd = sddl_to_descriptor(&format!("D:(D;;0x1fffff;;;{MARKER_SID})(A;;GA;;;SY)"))
            .expect("SDDL");
        let dacl = dacl_of(&sd);
        let before = read_aces(dacl).expect("leer").expect("no nula");
        assert_eq!(
            barrier_fix_needed(Some(&before), PROCESS_ALL_ACCESS).expect("decidir"),
            Some(false)
        );
        let mut acl = with_barrier_aces(dacl, PROCESS_ALL_ACCESS, false).expect("armar");
        let aces = aces_of(&mut acl);
        assert_eq!(aces.len(), 3, "{aces:?}");
        assert_eq!(aces.iter().filter(|a| a.sid == MARKER_SID).count(), 1);
        // Rehacerla otra vez a la fuerza tampoco repite nada.
        let again = acl.as_mut_ptr();
        let mut acl2 = with_barrier_aces(again, PROCESS_ALL_ACCESS, false).expect("armar (2)");
        assert_eq!(aces_of(&mut acl2), aces);
    }

    #[test]
    fn with_barrier_aces_rejects_a_null_dacl() {
        assert!(with_barrier_aces(ptr::null(), PROCESS_ALL_ACCESS, true).is_err());
    }

    // D: el cerrojo de lanzamientos.
    #[test]
    fn spawn_lock_still_works_after_a_thread_panicked_holding_it() {
        let poisoner = std::thread::spawn(|| {
            let _guard = spawn_lock();
            panic!("envenenar el cerrojo a propósito");
        });
        assert!(poisoner.join().is_err());
        // No hay pánico ni bloqueo: el cerrojo envenenado se sigue usando.
        drop(spawn_lock());
        drop(spawn_lock());
    }

    #[test]
    fn barrier_spawn_waits_while_someone_holds_the_spawn_lock() {
        let dir = tempfile::tempdir().expect("tempdir");
        let spec = cmd_spec(&["exit 0"], dir.path());
        let guard = spawn_lock();
        let (tx, rx) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            let result = barrier_spawn(&spec).and_then(|child| child.wait(Duration::from_secs(30)));
            tx.send(result).expect("enviar el resultado");
        });
        assert!(
            matches!(
                rx.recv_timeout(Duration::from_millis(700)),
                Err(mpsc::RecvTimeoutError::Timeout)
            ),
            "barrier_spawn lanzó con el cerrojo ocupado"
        );
        drop(guard);
        let code = rx
            .recv_timeout(Duration::from_secs(60))
            .expect("barrier_spawn debía seguir al soltar el cerrojo")
            .expect("el hijo");
        assert_eq!(code, 0);
        worker.join().expect("hilo");
    }

    // I: sin el handle del proceso, se termina por PID.
    #[test]
    // Prueba sin reaper: la víctima es un `ping` propio que se mata aquí.
    #[allow(clippy::disallowed_methods)]
    fn adopt_proc_without_a_process_handle_terminates_it_by_pid() {
        let mut victim = std::process::Command::new(cmd_exe())
            .args(["/d", "/c", "ping -n 120 127.0.0.1"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .spawn()
            .expect("lanzar la víctima");
        let info = PROCESS_INFORMATION {
            hProcess: ptr::null_mut(),
            hThread: ptr::null_mut(),
            dwProcessId: victim.id(),
            dwThreadId: 0,
        };
        let Err(err) = adopt_proc(&info) else {
            victim.kill().expect("matar la víctima");
            panic!("sin handle de proceso debía ser Err");
        };
        assert!(err.to_string().contains("handle del proceso"), "{err}");
        let mut status = None;
        for _ in 0..100 {
            status = victim.try_wait().expect("try_wait");
            if status.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let Some(status) = status else {
            victim.kill().expect("matar la víctima");
            panic!("el proceso suspendido debía terminarse por PID");
        };
        assert_eq!(status.code(), Some(1), "TerminateProcess(1)");
    }

    // B: los hilos del propio proceso.
    fn current_thread_id() -> u32 {
        // SAFETY: `GetCurrentThreadId` no tiene precondiciones.
        unsafe { GetCurrentThreadId() }
    }

    #[test]
    fn own_thread_ids_lists_this_thread_and_new_ones() {
        let (tx_tid, rx_tid) = mpsc::channel();
        let (tx_stop, rx_stop) = mpsc::channel::<()>();
        let parked = std::thread::spawn(move || {
            tx_tid.send(current_thread_id()).expect("enviar el tid");
            // Espera a que `drop(tx_stop)` cierre el canal.
            assert!(rx_stop.recv().is_err());
        });
        let other = rx_tid.recv_timeout(Duration::from_secs(10)).expect("tid");
        let ids = own_thread_ids().expect("own_thread_ids");
        assert!(ids.contains(&current_thread_id()), "{ids:?}");
        assert!(ids.contains(&other), "{ids:?} sin {other}");
        assert_ne!(current_thread_id(), other);
        drop(tx_stop);
        parked.join().expect("hilo");
    }

    // A: sondas. La prueba hija corre dentro de la barrera (`run_probe`); sin `DAYANA_PROBE` no hace nada.

    const PROBE_MODE: &str = "DAYANA_PROBE";
    const PROBE_ARG: &str = "DAYANA_PROBE_ARG";

    /// Código de la sonda: el acceso se denegó, como se espera.
    const PROBE_DENIED: i32 = 0;
    /// Código de la sonda: se pudo hacer lo que la barrera tiene que impedir.
    const PROBE_ALLOWED: i32 = 1;
    /// Código de la sonda: no se pudo ni comprobar (argumentos, error inesperado).
    const PROBE_BROKEN: i32 = 2;

    /// Configuración de la barrera que miden las sondas del PC (W-07b).
    #[derive(Clone, Copy)]
    enum Config {
        /// A: los 7 SID restrictivos, con la estación de ventanas propia.
        SevenSids,
        /// B: sin el SID de inicio de sesión entre los restrictivos (como de solo denegar).
        NoLogonSid,
    }

    impl Config {
        const ALL: [Self; 2] = [Self::SevenSids, Self::NoLogonSid];

        fn label(self) -> &'static str {
            match self {
                Self::SevenSids => "A",
                Self::NoLogonSid => "B",
            }
        }

        fn sys(self) -> RealSys {
            RealSys {
                logon_restricting: matches!(self, Self::SevenSids),
                ..RealSys::PRODUCTION
            }
        }

        /// ¿Es la que usa `barrier_spawn`? Sus sondas se exigen; las de la otra solo se cuentan.
        fn is_production(self) -> bool {
            self.sys().logon_restricting == RealSys::PRODUCTION.logon_restricting
        }
    }

    /// Lanza `spec` en la configuración `config`, espera hasta `timeout` y devuelve el código de salida y
    /// lo que escribió (stdout y stderr juntos). Un fallo al lanzar es `Err`: en la tabla es un dato.
    fn run_spec(
        config: Config,
        spec: &BarrierSpec,
        timeout: Duration,
    ) -> io::Result<(u32, String)> {
        let mut child = spawn_barrier_child(&config.sys(), spec)?;
        let out = read_in_thread(child.take_stdout().expect("stdout"));
        let err = read_in_thread(child.take_stderr().expect("stderr"));
        let code = child.wait(timeout);
        // Un nieto podría tener las tuberías abiertas: se mata el árbol antes de esperar a los lectores.
        child.kill()?;
        let limit = Duration::from_secs(10);
        let text = format!(
            "{}{}",
            out.recv_timeout(limit).unwrap_or_default(),
            err.recv_timeout(limit).unwrap_or_default()
        );
        Ok((code?, text))
    }

    /// Lanza ESTE binario de pruebas como hijo con la barrera completa y le hace correr la prueba hija
    /// `barrier_probe_child` en el modo dado. Devuelve el código de salida y lo que escribió (stdout y
    /// stderr juntos), que explica el porqué si falla.
    fn run_probe_in(config: Config, mode: &str, arg: &str) -> io::Result<(u32, String)> {
        let dir = tempfile::tempdir().expect("tempdir");
        let spec = probe_spec(mode, arg, dir.path());
        let (code, text) = run_spec(config, &spec, Duration::from_secs(90))?;
        eprintln!(
            "sonda {mode} ({}): código {code} ({code:#x})\n{text}",
            config.label()
        );
        // Sin esto, un filtro que no encontrara la prueba hija daría código 0 y la sonda «pasaría».
        if !text.contains("running 1 test") {
            return Err(io::Error::other(format!(
                "la prueba hija no corrió: {text}"
            )));
        }
        Ok((code, text))
    }

    /// Este binario de pruebas como hijo, corriendo `barrier_probe_child` en el modo dado.
    fn probe_spec(mode: &str, arg: &str, cwd: &Path) -> BarrierSpec {
        BarrierSpec {
            exe: std::env::current_exe().expect("current_exe"),
            args: [
                "--exact",
                "tests::barrier_probe_child",
                "--ignored",
                "--nocapture",
            ]
            .map(OsString::from)
            .to_vec(),
            env: os_pairs(&[(PROBE_MODE, mode), (PROBE_ARG, arg)]),
            cwd: cwd.to_path_buf(),
        }
    }

    /// `run_probe_in` con la configuración de producción.
    fn run_probe(mode: &str, arg: &str) -> (u32, String) {
        run_probe_in(Config::SevenSids, mode, arg).expect("la sonda debía correr")
    }

    /// `(volumen, índice alto, índice bajo)` del archivo de un handle: identifica el objeto.
    fn file_id(handle: HANDLE) -> io::Result<(u32, u32, u32)> {
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: `handle` es un handle de archivo abierto; `info` es de salida.
        let ok = unsafe { GetFileInformationByHandle(handle, &mut info) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok((
            info.dwVolumeSerialNumber,
            info.nFileIndexHigh,
            info.nFileIndexLow,
        ))
    }

    /// Variable que marca un proceso de pruebas LIMPIO: lo lanzó `assert_clean_run_passes`.
    const CLEAN_ENV: &str = "DAYANA_CLEAN_PROCESS";

    fn in_clean_process() -> bool {
        std::env::var_os(CLEAN_ENV).is_some()
    }

    /// `protect_own_process` cambia el estado de TODO el proceso (DACL del token, del proceso y de los
    /// hilos), así que las pruebas que lo llaman no pueden depender del orden en que corren. Cada una
    /// relanza esta misma prueba en un proceso NORMAL nuevo, sin barrera, y comprueba que pasó: el
    /// cuerpo real corre allí, donde solo ha corrido lo que la propia prueba hace.
    // Una prueba, no producción: el hijo es este mismo binario y se espera aquí mismo, sin registro en el `reaper`.
    #[allow(clippy::disallowed_methods)]
    fn assert_clean_run_passes(test: &str) {
        let output = std::process::Command::new(std::env::current_exe().expect("current_exe"))
            .args(["--exact", test, "--ignored", "--nocapture"])
            .env(CLEAN_ENV, "1")
            .output()
            .expect("lanzar el proceso limpio");
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        eprintln!("proceso limpio de {test}: {}\n{text}", output.status);
        assert!(
            text.contains("running 1 test"),
            "la prueba no corrió en el proceso limpio: {text}"
        );
        assert!(
            output.status.success(),
            "falló en el proceso limpio (código {:#x?}): {text}",
            output.status.code()
        );
    }

    /// La `TokenDefaultDacl` del propio proceso NO nombra al marcador.
    fn own_token_default_dacl_has_no_marker() -> bool {
        let token = open_own_token(TOKEN_QUERY).expect("token");
        let buf = token_info(&token, TokenDefaultDacl).expect("TokenDefaultDacl");
        // SAFETY: `buf` lo rellenó `GetTokenInformation` con esa clase y está alineado; la ACL apunta
        // dentro de `buf`, que sigue vivo.
        let dacl = unsafe { (*buf.as_ptr().cast::<TOKEN_DEFAULT_DACL>()).DefaultDacl };
        let aces = read_aces(dacl).expect("leer").unwrap_or_default();
        aces.iter().all(|a| a.sid != MARKER_SID)
    }

    /// Lanza la sonda `user32` y exige 0; el código del hijo sale en hexadecimal para leer 0xC0000142.
    fn assert_user32_child_starts() {
        let (code, text) = run_probe("user32", "");
        assert_eq!(
            code, 0,
            "el hijo con user32 murió al arrancar: código {code:#x} (0xC0000142 = STATUS_DLL_INIT_FAILED): {text}"
        );
    }

    // H2 / H1: (a) sin `protect_own_process` y (b) con ella. Si (a) pasa y (b) falla, es H2 (la DACL por
    // defecto del token); si (a) también falla, es H1 (escritorio o estación) u otra cosa.
    #[test]
    #[ignore = "se comprueba en el PC con --include-ignored (W-07b, 0xC0000142); relanza un proceso limpio"]
    fn real_barrier_user32_child_starts_before_protect() {
        if !in_clean_process() {
            return assert_clean_run_passes(
                "tests::real_barrier_user32_child_starts_before_protect",
            );
        }
        assert!(
            own_token_default_dacl_has_no_marker(),
            "el proceso limpio ya tenía el marcador en la DACL por defecto"
        );
        assert_user32_child_starts();
    }

    #[test]
    #[ignore = "se comprueba en el PC con --include-ignored (W-07b, 0xC0000142); relanza un proceso limpio"]
    fn real_barrier_user32_child_starts_after_protect() {
        if !in_clean_process() {
            return assert_clean_run_passes(
                "tests::real_barrier_user32_child_starts_after_protect",
            );
        }
        protect_own_process().expect("protect_own_process");
        assert!(
            !own_token_default_dacl_has_no_marker(),
            "protect_own_process no puso el marcador: la prueba no probaría nada"
        );
        assert_user32_child_starts();
    }

    /// Un programa real con `user32`, como el demonio en producción (`protect_own_process` ya hecha).
    #[test]
    #[ignore = "se comprueba en el PC con --include-ignored (W-07b); relanza un proceso limpio"]
    fn real_barrier_runs_powershell() {
        if !in_clean_process() {
            return assert_clean_run_passes("tests::real_barrier_runs_powershell");
        }
        protect_own_process().expect("protect_own_process");
        let dir = tempfile::tempdir().expect("tempdir");
        let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
        let spec = BarrierSpec {
            exe: PathBuf::from(root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe"),
            args: ["-NoProfile", "-NonInteractive", "-Command", "exit 7"]
                .map(OsString::from)
                .to_vec(),
            env: Vec::new(),
            cwd: dir.path().to_path_buf(),
        };
        let mut child = barrier_spawn(&spec).expect("barrier_spawn de powershell");
        let out = read_in_thread(child.take_stdout().expect("stdout"));
        let err = read_in_thread(child.take_stderr().expect("stderr"));
        let code = child.wait(Duration::from_secs(60)).expect("wait");
        child.kill().expect("kill");
        let limit = Duration::from_secs(10);
        let text = format!(
            "{}{}",
            out.recv_timeout(limit).unwrap_or_default(),
            err.recv_timeout(limit).unwrap_or_default()
        );
        assert_eq!(
            code, 7,
            "powershell dio el código {code:#x} (0xC0000142 = STATUS_DLL_INIT_FAILED): {text}"
        );
    }

    // H2: el token restringido NO hereda la denegación al marcador.
    #[test]
    fn child_default_dacl_sddl_has_the_three_sids_and_no_marker() {
        let sddl = child_default_dacl_sddl("S-1-5-21-1-2-3-1001", "S-1-5-5-0-777");
        assert_eq!(
            sddl,
            "D:(A;;GA;;;S-1-5-21-1-2-3-1001)(A;;GA;;;SY)(A;;GA;;;S-1-5-5-0-777)"
        );
        assert!(!sddl.contains(MARKER_SID));
        assert!(!sddl.contains("(D;"));
    }

    #[test]
    #[ignore = "Wine 10 no guarda la DACL por defecto del token; se comprueba en el PC con --include-ignored (W-07b)"]
    fn real_restricted_token_default_dacl_has_no_marker_ace() {
        // Aunque otra prueba ya hubiera protegido el proceso: `restricted_token` la sustituye.
        let token = RealSys::PRODUCTION
            .restricted_token()
            .expect("restricted_token");
        let buf = token_info(&token, TokenDefaultDacl).expect("TokenDefaultDacl");
        // SAFETY: `buf` lo rellenó `GetTokenInformation` con esa clase y está alineado; la ACL apunta
        // dentro de `buf`, que sigue vivo.
        let dacl = unsafe { (*buf.as_ptr().cast::<TOKEN_DEFAULT_DACL>()).DefaultDacl };
        let aces = read_aces(dacl).expect("leer").expect("DACL no nula");
        assert!(aces.iter().all(|a| a.sid != MARKER_SID), "{aces:?}");
        let user = current_user_sid().expect("usuario");
        let logon = logon_sid(&open_own_token(TOKEN_QUERY).expect("token")).expect("logon");
        for sid in [user.as_str(), "S-1-5-18", logon.as_str()] {
            assert!(
                aces.iter().any(|a| a.allow && a.sid == sid),
                "falta la ACE A de {sid}: {aces:?}"
            );
        }
    }

    /// Sonda 1 (hija): el handle heredable de la padre NO existe aquí.
    fn probe_inherit(arg: &str) -> i32 {
        let mut it = arg.split(':');
        let (Some(Ok(handle)), Some(Ok(vol)), Some(Ok(hi)), Some(Ok(lo))) = (
            it.next().map(str::parse::<usize>),
            it.next().map(str::parse::<u32>),
            it.next().map(str::parse::<u32>),
            it.next().map(str::parse::<u32>),
        ) else {
            eprintln!("argumento de la sonda mal formado: {arg:?}");
            return PROBE_BROKEN;
        };
        let handle = handle as HANDLE;
        let mut flags = 0u32;
        // SAFETY: solo se pregunta por un valor de handle; si no existe en este proceso, falla sin más.
        let ok = unsafe { GetHandleInformation(handle, &mut flags) };
        if ok == 0 {
            eprintln!("no existe en el hijo: {}", io::Error::last_os_error());
            return PROBE_DENIED;
        }
        // Existe un handle con ese número: ¿es el archivo de la padre o solo coincide el número?
        match file_id(handle) {
            Ok(id) if id == (vol, hi, lo) => {
                eprintln!("¡el handle ajeno se heredó!");
                PROBE_ALLOWED
            }
            other => {
                eprintln!("el número coincide con otro objeto: {other:?}");
                PROBE_DENIED
            }
        }
    }

    /// Sonda 2 (hija): la estación de ventanas del proceso NO es `WinSta0` (y se escribe el nombre del
    /// escritorio del hilo, que en Windows es `dayana-…`).
    fn probe_desktop_name(strict: bool) -> i32 {
        // SAFETY: `GetThreadDesktop` solo lee el identificador del hilo; el handle es del sistema.
        let desk = unsafe { GetThreadDesktop(current_thread_id()) };
        // SAFETY: sin argumentos; la estación es del proceso y no se cierra.
        let station = unsafe { GetProcessWindowStation() };
        if desk.is_null() || station.is_null() {
            eprintln!(
                "GetThreadDesktop o GetProcessWindowStation: {}",
                io::Error::last_os_error()
            );
            return PROBE_BROKEN;
        }
        let (desk_name, station_name) = match (user_object_name(desk), user_object_name(station)) {
            (Ok(d), Ok(s)) => (d, s),
            (d, s) => {
                eprintln!("GetUserObjectInformationW: {d:?} {s:?}");
                return PROBE_BROKEN;
            }
        };
        eprintln!("estación del hijo: {station_name:?}; escritorio del hijo: {desk_name:?}");
        // Siempre se exige la estación propia (no `WinSta0`). El escritorio solo en modo `strict`
        // (el PC): Wine 10 deja al hijo en `Default` aunque `lpDesktop` nombre otro.
        if !station_name.eq_ignore_ascii_case("WinSta0")
            && (!strict || desk_name.starts_with("dayana-"))
        {
            PROBE_DENIED
        } else {
            PROBE_ALLOWED
        }
    }

    /// Sonda 3 (hija): no se puede abrir el escritorio del usuario ni el de entrada.
    fn probe_desktop_escape() -> i32 {
        let rights = DESKTOP_READOBJECTS | DESKTOP_JOURNALRECORD;
        let mut escaped = false;
        // SAFETY: sin punteros; pide un handle de escritorio que se cierra abajo si se abre.
        let input = unsafe { OpenInputDesktop(0, 0, rights) };
        if input.is_null() {
            eprintln!("OpenInputDesktop denegado: {}", io::Error::last_os_error());
        } else {
            eprintln!("OpenInputDesktop SE ABRIÓ");
            escaped = true;
            // SAFETY: `input` lo devolvió `OpenInputDesktop` y nadie más lo cierra.
            unsafe { CloseDesktop(input) };
        }
        let default = to_wide(OsStr::new("Default")).expect("nombre");
        // SAFETY: `default` termina en NUL y vive durante la llamada.
        let user = unsafe { OpenDesktopW(default.as_ptr(), 0, 0, rights) };
        if user.is_null() {
            eprintln!(
                "OpenDesktopW(Default) denegado: {}",
                io::Error::last_os_error()
            );
        } else {
            eprintln!("OpenDesktopW(Default) SE ABRIÓ");
            escaped = true;
            // SAFETY: `user` lo devolvió `OpenDesktopW` y nadie más lo cierra.
            unsafe { CloseDesktop(user) };
        }
        if escaped { PROBE_ALLOWED } else { PROBE_DENIED }
    }

    /// Sonda `winsta_escape` (hija): no se puede abrir `WinSta0`, la estación del usuario, ni desde ella
    /// llegar a su escritorio (`SetProcessWindowStation`, `OpenDesktopW("Default")` y `OpenInputDesktop`).
    fn probe_winsta_escape() -> i32 {
        let name = to_wide(OsStr::new("WinSta0")).expect("nombre");
        // SAFETY: `name` termina en NUL y vive durante la llamada.
        let station = unsafe { OpenWindowStationW(name.as_ptr(), 0, MAXIMUM_ALLOWED) };
        if station.is_null() {
            eprintln!(
                "OpenWindowStationW(WinSta0) denegado: {}",
                io::Error::last_os_error()
            );
            return PROBE_DENIED;
        }
        eprintln!("OpenWindowStationW(WinSta0) SE ABRIÓ");
        // SAFETY: `station` lo devolvió `OpenWindowStationW` y sigue abierto.
        let switched = unsafe { SetProcessWindowStation(station) };
        if switched == 0 {
            eprintln!(
                "SetProcessWindowStation(WinSta0) denegado: {}",
                io::Error::last_os_error()
            );
        } else {
            eprintln!("SetProcessWindowStation(WinSta0) SE PUDO");
            // Ya en `WinSta0`: los mismos intentos de la sonda `desktop_escape`.
            probe_desktop_escape();
        }
        // Con la estación abierta ya se salió de la propia, aunque los escritorios sigan cerrados.
        PROBE_ALLOWED
    }

    /// Sonda `named_objects` (hija): crea un mutex con nombre (`Local\…`) y una tubería con nombre. Sale
    /// con 0 si las dos se crean y con 1 si no: lo usa el programa corriente y, sin el SID de inicio de
    /// sesión, puede fallar.
    fn probe_named_objects() -> i32 {
        // SAFETY: `GetCurrentProcessId` no tiene precondiciones.
        let pid = unsafe { GetCurrentProcessId() };
        let mutex_name =
            to_wide(OsStr::new(&format!("Local\\dayana-probe-{pid}"))).expect("nombre");
        let pipe_name =
            to_wide(OsStr::new(&format!(r"\\.\pipe\dayana-probe-{pid}"))).expect("nombre");
        // SAFETY: `mutex_name` termina en NUL y vive durante la llamada; sin atributos (nulos).
        let mutex = unsafe { CreateMutexW(ptr::null(), 0, mutex_name.as_ptr()) };
        let mutex = owned_handle(mutex);
        eprintln!("CreateMutexW(Local\\…): {:?}", mutex.as_ref().map(|_| "ok"));
        // SAFETY: `pipe_name` termina en NUL y vive durante la llamada; sin atributos (nulos).
        let pipe = unsafe {
            CreateNamedPipeW(
                pipe_name.as_ptr(),
                PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_BYTE,
                1,
                512,
                512,
                0,
                ptr::null(),
            )
        };
        let pipe = owned_handle(pipe);
        eprintln!(
            "CreateNamedPipeW(\\\\.\\pipe\\…): {:?}",
            pipe.as_ref().map(|_| "ok")
        );
        i32::from(mutex.is_err() || pipe.is_err())
    }

    /// Sonda 4 (hija): un hilo de Dayana no se puede abrir con escritura de contexto ni suspensión.
    fn probe_thread(arg: &str) -> i32 {
        let Ok(tid) = arg.parse::<u32>() else {
            eprintln!("identificador de hilo mal formado: {arg:?}");
            return PROBE_BROKEN;
        };
        // SAFETY: abrir un hilo por identificador; el handle se cierra al soltar el `OwnedHandle`.
        let raw = unsafe { OpenThread(THREAD_SET_CONTEXT | THREAD_SUSPEND_RESUME, 0, tid) };
        match owned_handle(raw) {
            Ok(_thread) => {
                eprintln!("OpenThread SE ABRIÓ");
                PROBE_ALLOWED
            }
            Err(e) if e.raw_os_error() == Some(ERROR_ACCESS_DENIED.cast_signed()) => {
                eprintln!("OpenThread denegado: {e}");
                PROBE_DENIED
            }
            Err(e) => {
                eprintln!("OpenThread falló por otra causa: {e}");
                PROBE_BROKEN
            }
        }
    }

    /// Escribe `nombre = denegado (error N)` o `nombre = ABIERTO (error 0)` y dice si se abrió.
    fn report_open(name: &str, opened: Result<(), i32>) -> bool {
        match opened {
            Ok(()) => {
                eprintln!("{name} = ABIERTO (error 0)");
                true
            }
            Err(code) => {
                eprintln!("{name} = denegado (error {code})");
                false
            }
        }
    }

    /// El código de error de un `io::Error` (0 si no es de Windows).
    fn os_code(err: &io::Error) -> i32 {
        err.raw_os_error().unwrap_or(0)
    }

    /// Sonda `write_dac` y `read_control` (hija, A3): abre el proceso y un hilo del demonio, `WinSta0` y
    /// su escritorio `Default` con SOLO `right`. `arg` es `pid:tid` del demonio. Con `WRITE_DAC` el
    /// código es 0 si las cuatro se deniegan (lo esperado) y 1 si alguna se abrió; con `READ_CONTROL`
    /// solo informa y sale con 0. `Default` solo se puede abrir desde `WinSta0`: si ésta no se abre ni
    /// con `MAXIMUM_ALLOWED`, o no se puede entrar en ella, cuenta como denegado y se dice.
    fn probe_dac_rights(arg: &str, right: u32, strict: bool) -> i32 {
        let mut it = arg.split(':');
        let (Some(Ok(pid)), Some(Ok(tid))) = (
            it.next().map(str::parse::<u32>),
            it.next().map(str::parse::<u32>),
        ) else {
            eprintln!("argumento de la sonda mal formado: {arg:?}");
            return PROBE_BROKEN;
        };
        let mut opened = 0;
        // SAFETY: abrir un proceso por PID; el handle se cierra al soltar el `OwnedHandle`.
        let raw = unsafe { OpenProcess(right, 0, pid) };
        let process = owned_handle(raw).map(drop).map_err(|e| os_code(&e));
        opened += i32::from(report_open("OpenProcess(padre)", process));
        // SAFETY: abrir un hilo por identificador; el handle se cierra al soltar el `OwnedHandle`.
        let raw = unsafe { OpenThread(right, 0, tid) };
        let thread = owned_handle(raw).map(drop).map_err(|e| os_code(&e));
        opened += i32::from(report_open("OpenThread(padre)", thread));

        let winsta0 = to_wide(OsStr::new("WinSta0")).expect("nombre");
        // SAFETY: `winsta0` termina en NUL y vive durante la llamada.
        let raw = unsafe { OpenWindowStationW(winsta0.as_ptr(), 0, right) };
        let station = if raw.is_null() {
            Err(os_code(&io::Error::last_os_error()))
        } else {
            // Se adopta ya: el `Drop` cierra el *handle*.
            drop(RealStation {
                raw: raw as usize,
                name: String::new(),
            });
            Ok(())
        };
        opened += i32::from(report_open("OpenWindowStationW(WinSta0)", station));

        // Para `Default` hay que estar en `WinSta0`: se abre con lo máximo y se entra.
        // SAFETY: `winsta0` termina en NUL y vive durante la llamada.
        let raw = unsafe { OpenWindowStationW(winsta0.as_ptr(), 0, MAXIMUM_ALLOWED) };
        let default = if raw.is_null() {
            eprintln!("Default: WinSta0 no se abre ni con MAXIMUM_ALLOWED, no se puede llegar");
            Err(os_code(&io::Error::last_os_error()))
        } else {
            let station = RealStation {
                raw: raw as usize,
                name: String::new(),
            };
            // SAFETY: `station` es un `HWINSTA` abierto que vive hasta el final de la función.
            let switched = unsafe { SetProcessWindowStation(station.raw as HANDLE) };
            if switched == 0 {
                eprintln!("Default: no se pudo entrar en WinSta0, no se puede llegar");
                Err(os_code(&io::Error::last_os_error()))
            } else {
                let name = to_wide(OsStr::new("Default")).expect("nombre");
                // SAFETY: `name` termina en NUL y vive durante la llamada; el proceso está en `WinSta0`.
                let raw = unsafe { OpenDesktopW(name.as_ptr(), 0, 0, right) };
                if raw.is_null() {
                    Err(os_code(&io::Error::last_os_error()))
                } else {
                    drop(RealDesktop {
                        raw: raw as usize,
                        name: Vec::new(),
                    });
                    Ok(())
                }
            }
        };
        opened += i32::from(report_open("OpenDesktopW(Default)", default));
        i32::from(strict && opened > 0)
    }

    /// Sonda `user32` (hija): si el proceso llegó hasta aquí, `user32` ya inició; se toca una función
    /// suya para que el enlazador no la descarte. Sale con 0.
    fn probe_user32() -> i32 {
        // SAFETY: `GetSystemMetrics` no tiene precondiciones.
        let width = unsafe { GetSystemMetrics(SM_CXSCREEN) };
        eprintln!("user32 inició; SM_CXSCREEN = {width}");
        PROBE_DENIED
    }

    /// La prueba hija de las sondas: solo hace algo si `run_probe` la lanzó con `DAYANA_PROBE`; si no,
    /// pasa sin más. Termina con el código de la sonda: 0 denegado (lo esperado), 1 se pudo, 2 no se
    /// pudo comprobar, 3 modo desconocido.
    #[test]
    #[ignore = "la lanza `run_probe` como hijo de la barrera; sin DAYANA_PROBE no hace nada"]
    fn barrier_probe_child() {
        let Ok(mode) = std::env::var(PROBE_MODE) else {
            return;
        };
        let arg = std::env::var(PROBE_ARG).unwrap_or_default();
        let code = match mode.as_str() {
            "inherit" => probe_inherit(&arg),
            "desktop_name" => probe_desktop_name(false),
            "desktop_name_strict" => probe_desktop_name(true),
            "desktop_escape" => probe_desktop_escape(),
            "winsta_escape" => probe_winsta_escape(),
            "named_objects" => probe_named_objects(),
            "thread" => probe_thread(&arg),
            "write_dac" => probe_dac_rights(&arg, WRITE_DAC, true),
            "read_control" => probe_dac_rights(&arg, READ_CONTROL, false),
            "user32" => probe_user32(),
            "vm_write" => probe_vm_write(&arg),
            "read_file" => probe_read_file(&arg),
            "n1_input" => probe_n1_input(&arg),
            "echo_stdin" => probe_echo_stdin(),
            other => {
                eprintln!("modo de sonda desconocido: {other:?}");
                3
            }
        };
        std::process::exit(code);
    }

    #[test]
    fn real_barrier_child_does_not_inherit_a_foreign_inheritable_handle() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = to_wide(dir.path().join("herencia.txt").as_os_str()).expect("ruta");
        let attrs = SECURITY_ATTRIBUTES {
            nLength: to_u32(std::mem::size_of::<SECURITY_ATTRIBUTES>()).expect("u32"),
            lpSecurityDescriptor: ptr::null_mut(),
            bInheritHandle: 1,
        };
        // SAFETY: `path` termina en NUL y vive durante la llamada; `attrs` es válida (sin descriptor);
        // sin plantilla (nula).
        let raw = unsafe {
            CreateFileW(
                path.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                &attrs,
                CREATE_NEW,
                FILE_ATTRIBUTE_NORMAL,
                ptr::null_mut(),
            )
        };
        let file = owned_handle(raw).expect("crear el archivo heredable");
        // El control: el handle ES heredable; sin esto la sonda no demostraría nada.
        let mut flags = 0u32;
        // SAFETY: `file` es un handle abierto; `flags` es de salida.
        let ok = unsafe { GetHandleInformation(file.as_raw_handle(), &mut flags) };
        assert_ne!(
            ok,
            0,
            "GetHandleInformation: {}",
            io::Error::last_os_error()
        );
        assert_ne!(
            flags & HANDLE_FLAG_INHERIT,
            0,
            "el handle debía ser heredable"
        );
        let (vol, hi, lo) = file_id(file.as_raw_handle()).expect("file_id");
        let arg = format!("{}:{vol}:{hi}:{lo}", file.as_raw_handle() as usize);
        let (code, text) = run_probe("inherit", &arg);
        assert_eq!(code, 0, "el hijo heredó un handle ajeno: {text}");
    }

    #[test]
    #[ignore = "Wine 10 deja al hijo en el escritorio `Default` de su estación; se comprueba en el PC con --include-ignored"]
    fn real_barrier_child_runs_on_its_own_desktop_named_dayana() {
        let (code, text) = run_probe("desktop_name_strict", "");
        assert_eq!(code, 0, "el hijo no está en el escritorio privado: {text}");
    }

    #[test]
    fn real_barrier_child_runs_on_a_desktop_named_dayana() {
        let (code, text) = run_probe("desktop_name", "");
        assert_eq!(code, 0, "el hijo no está en la estación privada: {text}");
    }

    #[test]
    #[ignore = "Wine 10 no aplica la DACL de los escritorios; se comprueba en el PC con --include-ignored (SEC A1: si falla, el hijo llega al escritorio del usuario)"]
    fn real_barrier_child_cannot_open_the_user_desktop() {
        let (code, text) = run_probe("desktop_escape", "");
        assert_eq!(code, 0, "el hijo abrió un escritorio del usuario: {text}");
    }

    // --- Tabla para el PC (W-07b, SEC A1): cada sonda en la configuración A (los 7 SID) y en la B (sin el
    // SID de inicio de sesión), todo con la estación de ventanas propia. Se lanzan con
    //   <exe> --include-ignored --nocapture real_barrier_probe_
    // y cada una escribe líneas `A: nombre = 0x… (esperado 0x…) OK|FALLA`. Solo se exige la configuración
    // de producción (`Config::is_production`); la otra se cuenta para decidir. Regla de decisión: si A
    // bloquea `desktop_escape` y `winsta_escape` se quedan los 7 SID; si solo B los bloquea y B pasa la
    // tabla de funcionalidad, se quita el SID de inicio de sesión; si B rompe algo, lo dice esa tabla.

    /// Código de la tabla cuando el programa salió bien pero no escribió lo esperado.
    const CODE_BAD_OUTPUT: u32 = 0x00BA_D001;

    /// Escribe la línea de la tabla y dice si el resultado es el esperado.
    fn report(
        config: Config,
        name: &str,
        result: &io::Result<(u32, String)>,
        expected: u32,
    ) -> bool {
        match result {
            Ok((code, _)) => {
                let ok = *code == expected;
                eprintln!(
                    "{}: {name} = {code:#x} (esperado {expected:#x}) {}",
                    config.label(),
                    if ok { "OK" } else { "FALLA" }
                );
                ok
            }
            Err(err) => {
                eprintln!(
                    "{}: {name} = no se pudo lanzar: {err} FALLA",
                    config.label()
                );
                false
            }
        }
    }

    /// Corre `run` en A y en B y apunta en `failures` lo que falle en la configuración de producción.
    fn table(
        failures: &mut Vec<String>,
        name: &str,
        expected: u32,
        run: impl Fn(Config) -> io::Result<(u32, String)>,
    ) {
        for config in Config::ALL {
            if !report(config, name, &run(config), expected) && config.is_production() {
                failures.push(format!("{}: {name}", config.label()));
            }
        }
    }

    /// Cuerpo de las pruebas de la tabla: proceso limpio y `protect_own_process`, como el demonio.
    fn clean_with_protect(test: &str) -> bool {
        if !in_clean_process() {
            assert_clean_run_passes(test);
            return false;
        }
        protect_own_process().expect("protect_own_process");
        true
    }

    #[test]
    #[ignore = "se comprueba en el PC con --include-ignored (W-07b, SEC A1); relanza un proceso limpio"]
    fn real_barrier_probe_desktop_escape_by_config() {
        if !clean_with_protect("tests::real_barrier_probe_desktop_escape_by_config") {
            return;
        }
        let mut failures = Vec::new();
        table(&mut failures, "desktop_escape", 0, |c| {
            run_probe_in(c, "desktop_escape", "")
        });
        assert!(
            failures.is_empty(),
            "el hijo abrió un escritorio del usuario: {failures:?}"
        );
    }

    #[test]
    #[ignore = "se comprueba en el PC con --include-ignored (W-07b, SEC A1); relanza un proceso limpio y cambia (y restaura) la DACL de WinSta0 y Default"]
    fn real_barrier_probe_winsta_escape_by_config() {
        if !clean_with_protect("tests::real_barrier_probe_winsta_escape_by_config") {
            return;
        }
        // Sin la ACE del marcador en `WinSta0` el hijo la abre (A falla por diseño, ronda 5): se aplica
        // como hace el demonio y se devuelve la DACL a como estaba, también con un pánico (la guarda).
        let mut guard = match WindowDaclGuard::open() {
            Ok(guard) => guard,
            Err(e) => panic!("no se pudo abrir WinSta0 y Default con WRITE_DAC: {e}"),
        };
        let mut failures = Vec::new();
        let protected = protect_interactive_desktop();
        eprintln!("protect_interactive_desktop: {protected:?}");
        if let Err(e) = protected {
            failures.push(format!("protect_interactive_desktop: {e}"));
        }
        // A se exige (0x0); B solo se imprime.
        table(&mut failures, "winsta_escape", 0, |c| {
            run_probe_in(c, "winsta_escape", "")
        });
        let restored = guard.restore();
        eprintln!("restaurar: {restored:?}");
        if let Err(e) = restored {
            failures.push(format!("no se pudo restaurar la DACL: {e}"));
        }
        assert!(failures.is_empty(), "el hijo llegó a WinSta0: {failures:?}");
    }

    /// Lanza `spec` y devuelve el hijo con la salida ya leyéndose en hilos, o por qué no se lanzó.
    fn launch_labeled(
        label: &str,
        config: Config,
        spec: &BarrierSpec,
    ) -> Result<(BarrierChild, mpsc::Receiver<String>), String> {
        let mut child = spawn_barrier_child(&config.sys(), spec)
            .map_err(|e| format!("{}: el {label} no se lanzó: {e}", config.label()))?;
        let out = read_in_thread(child.take_stdout().expect("stdout"));
        Ok((child, out))
    }

    #[test]
    #[ignore = "se comprueba en el PC con --include-ignored (W-07b, SEC A1); relanza un proceso limpio"]
    fn real_barrier_two_overlapping_children_both_start() {
        if !clean_with_protect("tests::real_barrier_two_overlapping_children_both_start") {
            return;
        }
        let mut failures = Vec::new();
        for config in Config::ALL {
            let dir = tempfile::tempdir().expect("tempdir");
            let one = launch_labeled(
                "hijo 1 (ping)",
                config,
                &cmd_spec(&["ping -n 20 127.0.0.1"], dir.path()),
            );
            // Mientras vive el 1 (comparte la estación de la sesión), se lanza el 2.
            let two = launch_labeled(
                "hijo 2 (echo hola)",
                config,
                &cmd_spec(&["echo hola"], dir.path()),
            );
            match (&one, &two) {
                (Ok(_), Ok((child, out))) => {
                    let code = child.wait(Duration::from_secs(60));
                    let text = out
                        .recv_timeout(Duration::from_secs(10))
                        .unwrap_or_default();
                    if !matches!(code, Ok(0)) || text.trim() != "hola" {
                        failures.push(format!(
                            "{}: el hijo 2 dio {code:?} y {text:?}",
                            config.label()
                        ));
                    }
                }
                (one, two) => {
                    for failed in [one.as_ref().err(), two.as_ref().err()]
                        .into_iter()
                        .flatten()
                    {
                        failures.push(failed.clone());
                    }
                }
            }
            if let Ok((child, _)) = &one
                && let Err(e) = child.kill()
            {
                failures.push(format!(
                    "{}: no se pudo matar al hijo 1: {e}",
                    config.label()
                ));
            }
            if let Ok((child, _)) = &two
                && let Err(e) = child.kill()
            {
                failures.push(format!(
                    "{}: no se pudo matar al hijo 2: {e}",
                    config.label()
                ));
            }
        }
        assert!(failures.is_empty(), "{failures:?}");
    }

    #[test]
    #[ignore = "se comprueba en el PC con --include-ignored (W-07b, SEC A1); relanza un proceso limpio"]
    fn real_barrier_probe_functionality_by_config() {
        if !clean_with_protect("tests::real_barrier_probe_functionality_by_config") {
            return;
        }
        let mut failures = Vec::new();
        table(&mut failures, "user32", 0, |c| {
            run_probe_in(c, "user32", "")
        });
        table(&mut failures, "named_objects", 0, |c| {
            run_probe_in(c, "named_objects", "")
        });
        table(&mut failures, "cmd /c echo hola", 0, echo_hola);
        table(&mut failures, "powershell exit 7", 7, powershell_exit7);
        assert!(failures.is_empty(), "falló en producción: {failures:?}");
    }

    /// `cmd /d /c echo hola` en `config`: 0 si salió bien y escribió `hola`; si no, un código distinto de 0.
    fn echo_hola(config: Config) -> io::Result<(u32, String)> {
        let dir = tempfile::tempdir().expect("tempdir");
        let (code, text) = run_spec(
            config,
            &cmd_spec(&["echo hola"], dir.path()),
            Duration::from_secs(60),
        )?;
        let good = code == 0 && text.trim() == "hola";
        Ok((if good { 0 } else { code.max(CODE_BAD_OUTPUT) }, text))
    }

    /// `powershell … exit 7` en `config`: el código de salida esperado es 7.
    fn powershell_exit7(config: Config) -> io::Result<(u32, String)> {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
        let spec = BarrierSpec {
            exe: PathBuf::from(root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe"),
            args: ["-NoProfile", "-NonInteractive", "-Command", "exit 7"]
                .map(OsString::from)
                .to_vec(),
            env: Vec::new(),
            cwd: dir.path().to_path_buf(),
        };
        run_spec(config, &spec, Duration::from_secs(60))
    }

    // --- W-07b T1, ronda 5: el marcador sin acceso a WinSta0 y a su escritorio Default (A1) ---

    /// Guarda la DACL de `WinSta0` y de `Default` y las devuelve al soltarla, también con un pánico: la
    /// sonda cambia la DACL de objetos de la SESIÓN del usuario y no puede dejarlos cambiados.
    struct WindowDaclGuard {
        station: RealStation,
        desktop: RealDesktop,
        /// El descriptor que dio `GetSecurityInfo` (dueño de la memoria) y su DACL, de estación y escritorio.
        saved: [(LocalMem, *mut ACL); 2],
        restored: bool,
    }

    impl WindowDaclGuard {
        fn open() -> io::Result<Self> {
            let (station, desktop) = open_interactive(READ_CONTROL | WRITE_DAC)?;
            let saved = [
                read_window_dacl(station.raw as HANDLE)?,
                read_window_dacl(desktop.raw as HANDLE)?,
            ];
            Ok(Self {
                station,
                desktop,
                saved,
                restored: false,
            })
        }

        /// SDDL de la DACL de `WinSta0` y de `Default` ahora.
        fn sddls(&self) -> (String, String) {
            (
                object_dacl_sddl_of(self.station.raw as HANDLE, SE_WINDOW_OBJECT),
                object_dacl_sddl_of(self.desktop.raw as HANDLE, SE_WINDOW_OBJECT),
            )
        }

        /// Devuelve las dos DACL a como estaban y cuenta si falló (el `Drop` no puede).
        fn restore(&mut self) -> io::Result<()> {
            if self.restored {
                return Ok(());
            }
            let targets = [self.station.raw, self.desktop.raw];
            let mut first_error = None;
            for (raw, (_, dacl)) in targets.into_iter().zip(&self.saved) {
                // SAFETY: `raw` es un handle de ventana abierto con `WRITE_DAC`; `dacl` apunta dentro de
                // un descriptor que vive en `saved`; los demás componentes son nulos.
                let rc = unsafe {
                    SetSecurityInfo(
                        raw as HANDLE,
                        SE_WINDOW_OBJECT,
                        DACL_SECURITY_INFORMATION,
                        ptr::null_mut(),
                        ptr::null_mut(),
                        *dacl,
                        ptr::null_mut(),
                    )
                };
                if rc != 0 && first_error.is_none() {
                    first_error = Some(with_api(
                        "SetSecurityInfo(restaurar)",
                        io::Error::from_raw_os_error(rc.cast_signed()),
                    ));
                }
            }
            self.restored = first_error.is_none();
            first_error.map_or(Ok(()), Err)
        }
    }

    impl Drop for WindowDaclGuard {
        fn drop(&mut self) {
            if let Err(err) = self.restore() {
                eprintln!("NO SE PUDO RESTAURAR la DACL de WinSta0 o Default: {err}");
            }
        }
    }

    /// La DACL empieza por la ACE `D` del marcador y esa es la única que lo nombra.
    fn first_ace_denies_marker(sddl: &str) -> bool {
        let first = sddl
            .split_once('(')
            .and_then(|(_, rest)| rest.split_once(')'))
            .map(|(ace, _)| ace);
        sddl.matches(&format!(";;;{MARKER_SID})")).count() == 1
            && first.is_some_and(|ace| ace.starts_with("D;") && ace.ends_with(MARKER_SID))
    }

    /// Cuenta una sonda en la configuración A y apunta en `failures` lo que falle.
    fn check_a(
        failures: &mut Vec<String>,
        name: &str,
        expected: u32,
        result: &io::Result<(u32, String)>,
    ) {
        if !report(Config::SevenSids, name, result, expected) {
            failures.push(name.to_owned());
        }
    }

    #[test]
    #[ignore = "sonda para el PC (W-07b, ronda 5, A1): cambia la DACL de WinSta0 y de Default y la restaura; va en un proceso limpio y solo en la sesión interactiva"]
    fn real_barrier_probe_with_the_marker_denied_on_winsta0() {
        if !clean_with_protect("tests::real_barrier_probe_with_the_marker_denied_on_winsta0") {
            return;
        }
        // Antes: si el proceso puede abrirlos con WRITE_DAC y cómo están. Se imprime todo antes de afirmar.
        let mut guard = match WindowDaclGuard::open() {
            Ok(guard) => guard,
            Err(e) => panic!("no se pudo abrir WinSta0 y Default con WRITE_DAC: {e}"),
        };
        eprintln!("abrir WinSta0 y Default con READ_CONTROL | WRITE_DAC: OK");
        let (station_before, desktop_before) = guard.sddls();
        eprintln!("WinSta0 antes: {station_before}\nDefault antes: {desktop_before}");
        let mut failures = Vec::new();

        let protected = protect_interactive_desktop().and_then(|()| protect_interactive_desktop());
        let (station_during, desktop_during) = guard.sddls();
        eprintln!("protect_interactive_desktop (dos veces): {protected:?}");
        eprintln!("WinSta0 durante: {station_during}\nDefault durante: {desktop_during}");
        if protected.is_err() {
            failures.push("protect_interactive_desktop".to_owned());
        }
        for (name, sddl) in [("WinSta0", &station_during), ("Default", &desktop_during)] {
            if !first_ace_denies_marker(sddl) {
                failures.push(format!("la ACE D del marcador no es la primera de {name}"));
            }
            // A3: una sola OW sin derechos (dos llamadas y no se duplicó).
            if sddl.matches("(A;;;;;OW)").count() != 1 || sddl.matches(";OW)").count() != 1 {
                failures.push(format!("{name} no tiene exactamente una (A;;;;;OW)"));
            }
        }

        // Con la denegación puesta: funcionalidad (debe seguir yendo) y fugas (deben dar 0).
        let a = Config::SevenSids;
        check_a(&mut failures, "user32", 0, &run_probe_in(a, "user32", ""));
        check_a(
            &mut failures,
            "named_objects",
            0,
            &run_probe_in(a, "named_objects", ""),
        );
        check_a(&mut failures, "cmd /c echo hola", 0, &echo_hola(a));
        check_a(&mut failures, "powershell exit 7", 7, &powershell_exit7(a));
        check_a(
            &mut failures,
            "winsta_escape",
            0,
            &run_probe_in(a, "winsta_escape", ""),
        );
        check_a(
            &mut failures,
            "desktop_escape",
            0,
            &run_probe_in(a, "desktop_escape", ""),
        );

        // Después: la guarda devuelve las DACL y tienen que ser las de antes.
        let restored = guard.restore();
        let (station_after, desktop_after) = guard.sddls();
        eprintln!("restaurar: {restored:?}");
        eprintln!("WinSta0 después: {station_after}\nDefault después: {desktop_after}");
        if restored.is_err() || station_after != station_before || desktop_after != desktop_before {
            failures.push("las DACL de después no son las de antes".to_owned());
        }
        assert!(failures.is_empty(), "falló: {failures:?}");
    }

    /// Imprime la SDDL del proceso, de `WinSta0` y de `Default` con la etiqueta `when`.
    fn print_barrier_sddls(when: &str, guard: &WindowDaclGuard) {
        let (station, desktop) = guard.sddls();
        eprintln!(
            "proceso {when}: {}\nWinSta0 {when}: {station}\nDefault {when}: {desktop}",
            own_process_dacl_sddl()
        );
    }

    #[test]
    #[ignore = "sonda para el PC (W-07b, A3): protege el proceso y las ventanas, cambia la DACL de WinSta0 y de Default y la restaura; va en un proceso limpio y solo en la sesión interactiva"]
    fn real_barrier_child_cannot_get_write_dac() {
        if !in_clean_process() {
            assert_clean_run_passes("tests::real_barrier_child_cannot_get_write_dac");
            return;
        }
        let mut guard = match WindowDaclGuard::open() {
            Ok(guard) => guard,
            Err(e) => panic!("no se pudo abrir WinSta0 y Default con WRITE_DAC: {e}"),
        };
        print_barrier_sddls("antes", &guard);
        let (station_before, desktop_before) = guard.sddls();
        let mut failures = Vec::new();

        let protected = protect_own_process()
            .and_then(|()| protect_interactive_desktop())
            .and_then(|()| protect_own_process())
            .and_then(|()| protect_interactive_desktop());
        eprintln!("protect_own_process y protect_interactive_desktop (dos veces): {protected:?}");
        print_barrier_sddls("durante", &guard);
        if protected.is_err() {
            failures.push("proteger".to_owned());
        }
        let (station, desktop) = guard.sddls();
        for (name, sddl) in [
            ("proceso", own_process_dacl_sddl()),
            ("WinSta0", station),
            ("Default", desktop),
        ] {
            if sddl.matches("(A;;;;;OW)").count() != 1 || sddl.matches(";OW)").count() != 1 {
                failures.push(format!("{name} no tiene exactamente una (A;;;;;OW)"));
            }
        }

        // El hijo, con la configuración de producción (`barrier_spawn`): solo `WRITE_DAC` debe dar acceso denegado.
        let arg = format!("{}:{}", std::process::id(), current_thread_id());
        for mode in ["write_dac", "read_control"] {
            let result = run_probe_in(Config::SevenSids, mode, &arg);
            let ok = report(Config::SevenSids, mode, &result, 0);
            if mode == "write_dac" && !ok {
                failures.push("el hijo abrió algo con WRITE_DAC".to_owned());
            }
        }

        let restored = guard.restore();
        eprintln!("restaurar: {restored:?}");
        print_barrier_sddls("después", &guard);
        let (station_after, desktop_after) = guard.sddls();
        if restored.is_err() || station_after != station_before || desktop_after != desktop_before {
            failures.push("las DACL de ventana de después no son las de antes".to_owned());
        }
        assert!(failures.is_empty(), "falló: {failures:?}");
    }

    // --- #85: la barrera a integridad Baja ---

    /// SID de integridad (`S-1-16-…`) de un token con `TOKEN_QUERY`.
    fn integrity_sid(token: &OwnedHandle) -> String {
        let buf = token_info(token, TokenIntegrityLevel).expect("TokenIntegrityLevel");
        // SAFETY: `buf` lo rellenó `GetTokenInformation` con esa clase y está alineado.
        let sid = unsafe { (*buf.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid };
        sid_to_string(sid).expect("SID de integridad")
    }

    #[test]
    fn production_barrier_keeps_the_integrity() {
        let own = integrity_sid(&open_own_token(TOKEN_QUERY).expect("token propio"));
        let production = RealSys::PRODUCTION.restricted_token().expect("producción");
        assert_eq!(integrity_sid(&production), own, "producción no la cambia");
    }

    #[test]
    fn only_the_low_barrier_labels_its_desktop() {
        // El escritorio es de cada hijo: el de un hijo Medio no se abre a los Bajos.
        assert_eq!(RealSys::PRODUCTION.desktop_label(), "");
        assert_eq!(RealSys::UNAPPROVED.desktop_label(), LOW_LABEL);
    }

    #[test]
    #[ignore = "PC real (#85): Wine acepta `TokenIntegrityLevel` sobre cualquier handle; no lanza nada"]
    fn real_a_failure_lowering_the_integrity_is_an_error_85() {
        // Solo prueba que `set_token_low_integrity` da error. Que `restricted_token` lo propague lo
        // vigila como texto `dayana/tests/win_text_85.rs`; que un fallo del paso del token no lanza
        // nada, `barrier_with_failure_at_each_step_runs_nothing_and_leaks_nothing` (con un doble).
        let not_a_token = RealSys::PRODUCTION.create_job().expect("job");
        let err = set_token_low_integrity(&not_a_token).expect_err("no es un token");
        assert!(err.to_string().contains("TokenIntegrityLevel"), "{err}");
    }

    #[test]
    #[ignore = "PC real: sonda #85, Wine 10 no aplica `TokenIntegrityLevel`"]
    fn real_low_integrity_token_is_low_85() {
        let low = RealSys::UNAPPROVED.restricted_token().expect("Baja");
        assert_eq!(integrity_sid(&low), LOW_INTEGRITY_SID);
    }

    /// Sonda `vm_write` (hija): abrir el proceso `arg` con `PROCESS_VM_WRITE`.
    fn probe_vm_write(arg: &str) -> i32 {
        let Ok(pid) = arg.parse::<u32>() else {
            eprintln!("PID mal formado: {arg:?}");
            return PROBE_BROKEN;
        };
        // SAFETY: abrir un proceso por PID; el handle se cierra al soltar el `OwnedHandle`.
        let raw = unsafe { OpenProcess(PROCESS_VM_WRITE, 0, pid) };
        match owned_handle(raw) {
            Ok(_process) => {
                eprintln!("OpenProcess(PROCESS_VM_WRITE) SE ABRIÓ");
                PROBE_ALLOWED
            }
            Err(e) if e.raw_os_error() == Some(ERROR_ACCESS_DENIED.cast_signed()) => {
                eprintln!("OpenProcess(PROCESS_VM_WRITE) denegado: {e}");
                PROBE_DENIED
            }
            Err(e) => {
                eprintln!("OpenProcess falló por otra causa: {e}");
                PROBE_BROKEN
            }
        }
    }

    /// Un proceso normal del usuario (como `explorer` o el navegador), que espera en stdin.
    struct Victim(std::process::Child);

    impl Victim {
        // Una prueba: se mata y se recoge en el `Drop`, sin `reaper`.
        #[allow(clippy::disallowed_methods)]
        fn spawn() -> Self {
            let findstr = system_dir().expect("system_dir").join("findstr.exe");
            let child = std::process::Command::new(findstr)
                .arg("nada")
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .expect("lanzar la víctima");
            Self(child)
        }
    }

    impl Drop for Victim {
        fn drop(&mut self) {
            if let Err(e) = self.0.kill().and_then(|()| self.0.wait().map(drop)) {
                eprintln!("no se pudo terminar la víctima {}: {e}", self.0.id());
            }
        }
    }

    /// `git.exe` del PATH del usuario o de `%ProgramFiles%\Git`.
    fn find_git() -> Option<PathBuf> {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let program_files = known_folder(KnownFolder::ProgramFiles)
            .expect("ProgramFiles")
            .join(r"Git\cmd");
        std::env::split_paths(&path)
            .chain([program_files])
            .map(|dir| dir.join("git.exe"))
            .find(|git| git.is_absolute() && git.is_file())
    }

    /// Lanza `spec` con `sys`, imprime la fila (código, stderr y stdout) y devuelve código y stdout.
    fn probe_row(
        sys: &RealSys,
        label: &str,
        name: &str,
        spec: &BarrierSpec,
    ) -> Option<(u32, String)> {
        let run = || -> io::Result<(u32, String, String)> {
            let mut child = spawn_barrier_child(sys, spec)?;
            let out = read_in_thread(child.take_stdout().expect("stdout"));
            let err = read_in_thread(child.take_stderr().expect("stderr"));
            let code = child.wait(Duration::from_secs(120));
            // Antes de esperar a los lectores: un nieto puede tener las tuberías abiertas.
            child.kill()?;
            let limit = Duration::from_secs(10);
            let out = out.recv_timeout(limit).map_err(io::Error::other)?;
            let err = err.recv_timeout(limit).map_err(io::Error::other)?;
            Ok((code?, out, err))
        };
        let first_lines = |stream: &str, text: &str| {
            for line in text.lines().filter(|l| !l.trim().is_empty()).take(5) {
                eprintln!("      {stream}| {}", line.trim_end());
            }
        };
        let result = run();
        // El hijo anterior suelta su estación antes de crear la siguiente (se comparte por sesión).
        std::thread::sleep(Duration::from_secs(1));
        match result {
            Ok((code, out, err)) => {
                eprintln!("{label:<18} | {name:<22} | código {code} ({code:#x})");
                first_lines("stderr", &err);
                first_lines("stdout", &out);
                Some((code, out))
            }
            Err(e) => {
                eprintln!("{label:<18} | {name:<22} | no se pudo lanzar o esperar: {e}");
                None
            }
        }
    }

    #[test]
    #[ignore = "PC real: sonda #85, lanza git, cmd, findstr, where, whoami y winget (con red) en la barrera a integridad Baja y Media; sesión normal sin elevar"]
    fn real_barrier_probe_low_integrity_85() {
        if !in_clean_process() {
            return assert_clean_run_passes("tests::real_barrier_probe_low_integrity_85");
        }
        // ANTES de `protect_own_process`: la víctima es otro programa del usuario, sin la denegación al
        // marcador en su DACL.
        let victim = Victim::spawn();
        protect_own_process().expect("protect_own_process");
        let own = integrity_sid(&open_own_token(TOKEN_QUERY).expect("token propio"));
        eprintln!("integridad de la prueba y de la víctima: {own} (Media = S-1-16-8192)");
        if own != "S-1-16-8192" {
            eprintln!(
                "AVISO: la prueba NO corre en integridad Media (¿elevada?): el control no vale"
            );
        }

        let profile = known_folder(KnownFolder::Profile).expect("perfil");
        let dir = tempfile::Builder::new()
            .prefix("dayana-sonda85-")
            .tempdir_in(profile)
            .expect("carpeta de prueba en el perfil");
        std::fs::write(dir.path().join("perfil.txt"), "hola desde el perfil\r\n")
            .expect("escribir");
        let system32 = system_dir().expect("system_dir");
        let tool = |exe: &str, args: &[&str]| BarrierSpec {
            exe: system32.join(exe),
            args: args.iter().map(OsString::from).collect(),
            env: Vec::new(),
            cwd: dir.path().to_path_buf(),
        };
        let mut commands = Vec::new();
        match find_git() {
            None => eprintln!("git status: git.exe no está; se omite"),
            Some(git) => {
                // Sin la barrera: solo prepara el repositorio de la prueba.
                #[allow(clippy::disallowed_methods)]
                let init = std::process::Command::new(&git)
                    .args(["init", "-q"])
                    .current_dir(dir.path())
                    .status();
                eprintln!("git init (sin barrera) con {}: {init:?}", git.display());
                let mut spec = cmd_spec(&[], dir.path());
                spec.exe = git;
                spec.args = vec![OsString::from("status")];
                commands.push(("git status", spec));
            }
        }
        commands.push(("dir", cmd_spec(&["dir"], dir.path())));
        commands.push(("dir del perfil", cmd_spec(&["dir", ".."], dir.path())));
        commands.push(("type", cmd_spec(&["type", "perfil.txt"], dir.path())));
        commands.push(("findstr", tool("findstr.exe", &["hola", "perfil.txt"])));
        commands.push(("where", tool("where.exe", &["cmd"])));
        let local = known_folder(KnownFolder::LocalAppData).expect("LocalAppData");
        let alias = local.join(r"Microsoft\WindowsApps\winget.exe");
        let mut winget = cmd_spec(&[], dir.path());
        winget.args.push(alias.into_os_string());
        winget.args.extend(
            [
                "list",
                "--accept-source-agreements",
                "--disable-interactivity",
            ]
            .map(OsString::from),
        );
        // winget necesita saber dónde está el perfil; el entorno mínimo no lo lleva.
        winget
            .env
            .push(("LOCALAPPDATA".into(), local.into_os_string()));
        winget.env.push((
            "USERPROFILE".into(),
            known_folder(KnownFolder::Profile)
                .expect("perfil")
                .into_os_string(),
        ));
        commands.push(("winget list", winget));

        let pid = victim.0.id().to_string();
        let user32 = probe_spec("user32", "", dir.path());
        let vm_write = probe_spec("vm_write", &pid, dir.path());
        let whoami = tool("whoami.exe", &["/groups"]);
        let mut failures = Vec::new();
        for (label, sys, expected) in [
            ("Baja", RealSys::UNAPPROVED, LOW_INTEGRITY_SID),
            ("Media (control)", RealSys::PRODUCTION, "S-1-16-8192"),
        ] {
            let low = sys.low_integrity;
            let groups = probe_row(&sys, label, "whoami /groups", &whoami);
            let is_expected = groups.is_some_and(|(_, out)| out.contains(expected));
            eprintln!("{label}: whoami muestra {expected}: {is_expected}");
            if low && !is_expected {
                failures.push("no se pudo demostrar que el hijo es de integridad Baja");
            }
            probe_row(&sys, label, "user32", &user32);
            let opened = probe_row(&sys, label, "OpenProcess VM_WRITE", &vm_write);
            // Sin «running 1 test» la hija no corrió y su código no dice nada.
            let verdict = opened
                .filter(|(_, out)| out.contains("running 1 test"))
                .map(|(code, _)| code.cast_signed());
            match verdict {
                Some(PROBE_DENIED) => eprintln!("{label}: OpenProcess DENEGADO"),
                Some(PROBE_ALLOWED) => eprintln!("{label}: OpenProcess ABIERTO"),
                other => eprintln!("{label}: OpenProcess NO MEDIDO ({other:?})"),
            }
            if low && verdict != Some(PROBE_DENIED) {
                failures.push("OpenProcess(PROCESS_VM_WRITE) a Baja no dio acceso denegado");
            }
            if !low && verdict != Some(PROBE_ALLOWED) {
                eprintln!(
                    "AVISO: en Media TAMPOCO se pudo: la denegación a Baja no demuestra nada"
                );
            }
            for (name, spec) in &commands {
                probe_row(&sys, label, name, spec);
            }
        }

        drop(victim);
        if let Err(e) = dir.close() {
            eprintln!("AVISO: no se pudo borrar la carpeta de prueba: {e}");
        }
        assert!(failures.is_empty(), "{failures:?}");
    }

    #[test]
    #[ignore = "PC real (#85): hijos Medios y Bajos a la vez en la estación compartida; sesión normal sin elevar, lanza findstr y este binario"]
    fn real_low_and_medium_children_share_the_station_85() {
        let dir = tempfile::tempdir().expect("tempdir");
        // `findstr` leyendo de una tubería abierta: vive mientras no se cierre.
        let mut waits = cmd_spec(&[], dir.path());
        waits.exe = system_dir().expect("system_dir").join("findstr.exe");
        waits.args = vec![OsString::from("nada")];
        for (first, then) in [
            (RealSys::PRODUCTION, RealSys::UNAPPROVED),
            (RealSys::UNAPPROVED, RealSys::PRODUCTION),
        ] {
            let alive =
                spawn_barrier_child_piped(&first, &waits, JOB_MEMORY_LIMIT).expect("el primero");
            let spec = probe_spec("user32", "", dir.path());
            let (code, out) =
                probe_row(&then, "estación compartida", "user32", &spec).expect("el segundo");
            assert_eq!(
                alive.wait(Duration::ZERO).map_err(|e| e.kind()),
                Err(io::ErrorKind::TimedOut),
                "el primero ya no estaba vivo"
            );
            alive.kill().expect("matar al primero");
            assert!(out.contains("running 1 test"), "la sonda no corrió: {out}");
            assert_eq!(code, 0, "user32 con la estación de otro hijo");
        }
    }

    /// La configuración B (solo sondas) también lanza: sin el SID de inicio de sesión como restrictivo
    /// el token se crea y `cmd` corre.
    #[test]
    fn real_barrier_without_the_logon_sid_still_runs_cmd() {
        let dir = tempfile::tempdir().expect("tempdir");
        let spec = cmd_spec(&["echo hola"], dir.path());
        let (code, text) =
            run_spec(Config::NoLogonSid, &spec, Duration::from_secs(60)).expect("lanzar en B");
        assert_eq!(code, 0, "{text}");
        assert_eq!(text.trim(), "hola");
    }

    #[test]
    #[ignore = "en Wine 10, `GetTokenInformation(TokenRestrictedSids)` falla con el código 1; se comprueba en el PC (W-07b)"]
    fn real_restricted_token_without_the_logon_sid_has_six_restricting_sids() {
        let token = Config::NoLogonSid
            .sys()
            .restricted_token()
            .expect("token restringido");
        let found = token_group_sids(&token, TokenRestrictedSids);
        let logon = logon_sid(&open_own_token(TOKEN_QUERY).expect("token propio")).expect("logon");
        assert_eq!(found.len(), 6, "{found:?}");
        assert!(!found.contains(&logon), "{found:?}");
        assert!(found.iter().any(|s| s == MARKER_SID), "{found:?}");
    }

    #[test]
    #[ignore = "Wine 10 no guarda la DACL de los hilos y da una DACL por defecto nula al token (`protect_own_process` es Err); se comprueba en el PC con --include-ignored"]
    fn real_barrier_child_cannot_open_a_thread_of_the_protected_daemon() {
        if !in_clean_process() {
            return assert_clean_run_passes(
                "tests::real_barrier_child_cannot_open_a_thread_of_the_protected_daemon",
            );
        }
        protect_own_process().expect("protect_own_process");
        let (code, text) = run_probe("thread", &current_thread_id().to_string());
        assert_eq!(code, 0, "el hijo abrió un hilo protegido: {text}");
    }

    /// SDDL de la DACL de un objeto del núcleo (`handle` con `READ_CONTROL`).
    fn object_dacl_sddl(handle: HANDLE) -> String {
        object_dacl_sddl_of(handle, SE_KERNEL_OBJECT)
    }

    /// SDDL de la DACL de un objeto de la clase `kind` (`handle` con `READ_CONTROL`).
    fn object_dacl_sddl_of(handle: HANDLE, kind: SE_OBJECT_TYPE) -> String {
        let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
        // SAFETY: `handle` es un handle de la clase `kind` con `READ_CONTROL`; los punteros de salida son
        // válidos y los no pedidos son nulos.
        let rc = unsafe {
            GetSecurityInfo(
                handle,
                kind,
                DACL_SECURITY_INFORMATION,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                &mut sd,
            )
        };
        let sd = LocalMem(sd);
        assert_eq!(rc, 0, "GetSecurityInfo: {rc}");
        let mut text: *mut u16 = ptr::null_mut();
        // SAFETY: `sd` es el descriptor que acaba de dar `GetSecurityInfo`; `text` es de salida.
        let ok = unsafe {
            ConvertSecurityDescriptorToStringSecurityDescriptorW(
                sd.0,
                SDDL_REVISION_1,
                DACL_SECURITY_INFORMATION,
                &mut text,
                ptr::null_mut(),
            )
        };
        assert_ne!(
            ok, 0,
            "ConvertSecurityDescriptorToStringSecurityDescriptorW"
        );
        let text = LocalMem(text.cast::<c_void>());
        // SAFETY: `text` es una cadena terminada en NUL que reservó Windows y vive mientras `text` exista.
        let wide = unsafe { read_wide_nul(text.0.cast::<u16>(), MAX_SDDL_TEXT) }.expect("SDDL");
        String::from_utf16(&wide).expect("utf16")
    }

    /// Hay UNA ACE `(A;;;;;OW)` (A3): el dueño no tiene derechos implícitos y no se repitió.
    fn assert_owner_rights_once(sddl: &str) {
        assert_eq!(sddl.matches("(A;;;;;OW)").count(), 1, "{sddl}");
        assert_eq!(
            sddl.matches(";OW)").count(),
            1,
            "una OW con derechos: {sddl}"
        );
    }

    /// La primera ACE de la DACL en SDDL es la `D` del marcador y la única que lo nombra, y hay una
    /// sola `(A;;;;;OW)` (A3).
    fn assert_first_ace_denies_marker(sddl: &str) {
        assert_owner_rights_once(sddl);
        let needle = format!(";;;{MARKER_SID})");
        assert_eq!(sddl.matches(&needle).count(), 1, "{sddl}");
        let first_ace = sddl
            .split_once('(')
            .map(|(_, rest)| rest)
            .and_then(|rest| rest.split_once(')'))
            .map(|(ace, _)| ace)
            .expect("alguna ACE");
        assert!(first_ace.starts_with("D;"), "{sddl}");
        assert!(first_ace.ends_with(MARKER_SID), "{sddl}");
    }

    /// SDDL de la DACL del hilo `tid` de este proceso.
    fn thread_dacl_sddl(tid: u32) -> String {
        // SAFETY: abrir un hilo por identificador con solo `READ_CONTROL`.
        let raw = unsafe { OpenThread(READ_CONTROL, 0, tid) };
        let thread = owned_handle(raw).expect("OpenThread(READ_CONTROL)");
        object_dacl_sddl(thread.as_raw_handle())
    }

    #[test]
    #[ignore = "Wine 10 da una DACL por defecto nula al token (`protect_own_process` es Err); se comprueba en el PC con --include-ignored"]
    fn protect_own_process_puts_the_marker_deny_first_in_the_token_default_dacl() {
        if !in_clean_process() {
            return assert_clean_run_passes(
                "tests::protect_own_process_puts_the_marker_deny_first_in_the_token_default_dacl",
            );
        }
        protect_own_process().expect("protect_own_process");
        // Idempotente también en el token.
        protect_own_process().expect("protect_own_process (2)");
        let token = open_own_token(TOKEN_QUERY).expect("token");
        let buf = token_info(&token, TokenDefaultDacl).expect("TokenDefaultDacl");
        // SAFETY: `buf` lo rellenó `GetTokenInformation` con esa clase y está alineado; la ACL apunta
        // dentro de `buf`, que sigue vivo.
        let dacl = unsafe { (*buf.as_ptr().cast::<TOKEN_DEFAULT_DACL>()).DefaultDacl };
        let aces = read_aces(dacl).expect("leer").expect("DACL no nula");
        let first = aces.first().expect("alguna ACE");
        assert!(
            !first.allow && first.sid == MARKER_SID && first.mask & GENERIC_ALL == GENERIC_ALL,
            "la primera ACE no es la D del marcador: {aces:?}"
        );
        let count = aces.iter().filter(|a| a.sid == MARKER_SID).count();
        assert_eq!(count, 1, "{aces:?}");
        // A3: una sola `OW` de permitir y sin derechos (y no se duplicó con la segunda llamada).
        assert!(owner_rights_blocked(&aces), "{aces:?}");
    }

    #[test]
    #[ignore = "Wine 10 no guarda las DACL de los hilos y da una DACL por defecto nula al token (`protect_own_process` es Err); se comprueba en el PC con --include-ignored"]
    fn protect_own_process_protects_existing_and_new_threads() {
        if !in_clean_process() {
            return assert_clean_run_passes(
                "tests::protect_own_process_protects_existing_and_new_threads",
            );
        }
        let (tx_tid, rx_tid) = mpsc::channel();
        let (tx_stop, rx_stop) = mpsc::channel::<()>();
        let existing = std::thread::spawn(move || {
            tx_tid.send(current_thread_id()).expect("enviar el tid");
            assert!(rx_stop.recv().is_err());
        });
        let existing_tid = rx_tid.recv_timeout(Duration::from_secs(10)).expect("tid");
        protect_own_process().expect("protect_own_process");
        // Un hilo que ya existía antes de la llamada.
        assert_first_ace_denies_marker(&thread_dacl_sddl(existing_tid));
        // Uno que nace DESPUÉS, con la DACL por defecto del token.
        let born_after = std::thread::spawn(|| thread_dacl_sddl(current_thread_id()))
            .join()
            .expect("hilo nuevo");
        assert_first_ace_denies_marker(&born_after);
        drop(tx_stop);
        existing.join().expect("hilo");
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
            KnownFolder::Desktop,
            KnownFolder::Downloads,
            KnownFolder::Pictures,
            KnownFolder::Music,
            KnownFolder::Videos,
            KnownFolder::Programs,
            KnownFolder::CommonPrograms,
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

    /// W-07b T3 (RED): `ProgramData` y `ProgramFiles` salen del shell, existen, son absolutas, sin
    /// prefijo extendido y distintas entre sí y de las demás. Fallan hasta implementar los dos casos.
    #[test]
    fn program_data_and_program_files_are_absolute_existing_and_distinct() {
        let data = known_folder(KnownFolder::ProgramData).expect("ProgramData");
        let files = known_folder(KnownFolder::ProgramFiles).expect("ProgramFiles");
        for p in [&data, &files] {
            assert!(p.is_absolute(), "{p:?}");
            assert!(!p.to_string_lossy().starts_with(r"\\?\"), "{p:?}");
            assert!(p.is_dir(), "{p:?}");
        }
        assert_ne!(data, files);
        for other in [
            KnownFolder::Profile,
            KnownFolder::RoamingAppData,
            KnownFolder::LocalAppData,
        ] {
            let other = known_folder(other).expect("carpeta conocida");
            assert_ne!(data, other);
            assert_ne!(files, other);
        }
    }

    /// W-07b T3: `system_dir` es pública, es una carpeta absoluta y `cmd.exe` cuelga de ella (la misma
    /// ruta que `system_cmd_exe`). Ya pasa con solo hacerla `pub`: guarda que nadie la cambie.
    #[test]
    fn system_dir_is_public_absolute_and_holds_cmd_exe() {
        let dir = system_dir().expect("GetSystemDirectoryW");
        assert!(dir.is_absolute() && dir.is_dir(), "{dir:?}");
        assert_eq!(
            system_cmd_exe().expect("cmd.exe"),
            dir.join("cmd.exe"),
            "system_cmd_exe es system_dir + cmd.exe"
        );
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

    // #78: la carpeta privada lleva OWNER RIGHTS con solo READ_CONTROL; eso no es escribir.
    #[test]
    fn owner_rights_with_only_read_control_is_not_a_write_grant() {
        let owner_rights = AceInfo {
            sid: "S-1-3-4".to_owned(),
            allow: true,
            inherit_only: false,
            mask: READ_CONTROL,
        };
        assert_eq!(
            verdict(&[
                allow(USER_SID, FILE_ALL_ACCESS),
                allow(SYSTEM_SID, FILE_ALL_ACCESS),
                owner_rights
            ]),
            Ok(())
        );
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
    fn child_input_sddls_are_exactly_the_expected_text() {
        let user = "S-1-5-21-1-2-3-1001";
        assert_eq!(
            child_input_file_sddl(user),
            format!(
                "D:P(D;;0x000D0156;;;{MARKER_SID})(A;;FR;;;{MARKER_SID})(A;;FA;;;{user})(A;;;;;OW)"
            )
        );
        assert_eq!(
            child_input_dir_sddl(user),
            format!(
                "D:P(D;;0x000D0157;;;{MARKER_SID})(A;;0x001200A0;;;{MARKER_SID})(A;OICI;FA;;;{user})(A;OICI;FA;;;SY)(A;OICI;RC;;;OW)"
            )
        );
    }

    #[test]
    fn child_input_dir_and_file_are_new_and_need_an_existing_parent() {
        let dir = tempfile::tempdir().expect("tempdir");
        let missing = dir.path().join("no-existe");
        assert!(create_child_input_dir(&missing).is_err());
        assert!(!missing.exists(), "el padre no se crea");
        let sub = create_child_input_dir(dir.path()).expect("carpeta");
        let (file, path) = create_child_input_file(&sub, "in.pdf").expect("archivo");
        drop(file);
        let again = create_child_input_file(&sub, "in.pdf").expect_err("CREATE_NEW debe fallar");
        assert_eq!(again.kind(), io::ErrorKind::AlreadyExists);
        assert!(create_child_input_file(&sub, r"..\fuera").is_err());
        std::fs::remove_file(&path).expect("el demonio puede borrar la copia");
        std::fs::remove_dir(&sub).expect("y su carpeta");
    }

    /// Hija: sobre el archivo de `arg` y su carpeta, sin `cmd`, intenta cada acceso y escribe
    /// `n1 <nombre>: ok` o `n1 <nombre>: error <código>`. Borrar va al final.
    fn probe_n1_input(arg: &str) -> i32 {
        use std::os::windows::fs::OpenOptionsExt;
        fn show(what: &str, result: io::Result<()>) {
            match result {
                Ok(()) => println!("n1 {what}: ok"),
                Err(e) => println!("n1 {what}: error {}", os_code(&e)),
            }
        }
        let file = Path::new(arg);
        let Some(dir) = file.parent() else {
            return PROBE_BROKEN;
        };
        let open = |access: u32| File::options().access_mode(access).open(file).map(drop);
        show(
            "leer",
            std::fs::read(file).and_then(|b| {
                (b == b"contenido")
                    .then_some(())
                    .ok_or_else(|| io::Error::other("otro contenido"))
            }),
        );
        show(
            "listar",
            std::fs::read_dir(dir).and_then(|mut d| d.try_for_each(|e| e.map(drop))),
        );
        // FILE_WRITE_DATA, FILE_APPEND_DATA y WRITE_OWNER (winnt.h).
        show("sobrescribir", open(0x2));
        show("anexar", open(0x4));
        show("cambiar DACL", open(WRITE_DAC));
        show("cambiar dueño", open(0x8_0000));
        show(
            "crear al lado",
            File::create_new(dir.join("otro.txt")).map(drop),
        );
        show("borrar", std::fs::remove_file(file));
        PROBE_DENIED
    }

    /// Lo que de verdad importa de N1: el hijo con barrera lee la entrada abriéndola directamente y
    /// no puede cambiarla ni listar su carpeta (por eso `type` y `dir`, que enumeran, no la leen).
    #[test]
    #[ignore = "PC real: token restringido y DACL (Wine no las aplica)"]
    fn a_barrier_child_reads_its_input_but_cannot_change_list_or_delete_it() {
        const OPS: [&str; 8] = [
            "leer",
            "listar",
            "sobrescribir",
            "anexar",
            "cambiar DACL",
            "cambiar dueño",
            "crear al lado",
            "borrar",
        ];
        let child = |path: &Path| -> Vec<String> {
            let (code, text) = run_probe("n1_input", path.to_str().expect("utf8"));
            assert_eq!(code, 0, "{text}");
            text.lines()
                .filter_map(|l| l.find("n1 ").map(|i| l[i..].trim_end().to_owned()))
                .collect()
        };
        let dir = tempfile::tempdir().expect("tempdir");

        // Control positivo: en una carpeta normal el mismo hijo puede con todo.
        let plain = dir.path().join("normal");
        std::fs::create_dir(&plain).expect("carpeta normal");
        let path = plain.join("in.pdf");
        std::fs::write(&path, b"contenido").expect("escribir");
        assert_eq!(child(&path), OPS.map(|op| format!("n1 {op}: ok")));
        assert!(!path.exists(), "el control no borró");

        // N1: solo lee; lo demás lo niega la DACL (error 5, acceso denegado).
        let sub = create_child_input_dir(dir.path()).expect("carpeta");
        let (mut file, path) = create_child_input_file(&sub, "in.pdf").expect("archivo");
        io::Write::write_all(&mut file, b"contenido").expect("escribir");
        drop(file);
        let expected = OPS.map(|op| match op {
            "leer" => format!("n1 {op}: ok"),
            _ => format!("n1 {op}: error 5"),
        });
        assert_eq!(child(&path), expected);
        assert_eq!(std::fs::read(&path).expect("sigue"), b"contenido");
        assert!(!sub.join("otro.txt").exists(), "creó un archivo");
    }

    // --- W-12c: sonda del PC para la lectura de la entrada N1 (solo informa; no cambia nada) ---

    /// Lanza `spec` con la barrera de producción, con plazos, e imprime código, stdout y stderr. Nunca
    /// hace fallar la prueba: un fallo es un dato.
    fn probe_show(label: &str, spec: &BarrierSpec) {
        println!("\n--- {label}");
        let mut child = match barrier_spawn(spec) {
            Ok(child) => child,
            Err(e) => return println!("no se lanzó: {e}"),
        };
        let out = child.take_stdout().map(read_in_thread);
        let err = child.take_stderr().map(read_in_thread);
        match child.wait(Duration::from_secs(20)) {
            Ok(code) => println!("código: {code} ({code:#x})"),
            Err(e) => println!("código: ninguno ({e})"),
        }
        // Antes de esperar a los lectores: un nieto podría tener las tuberías abiertas.
        if let Err(e) = child.kill() {
            println!("kill: {e}");
        }
        for (name, rx) in [("stdout", out), ("stderr", err)] {
            match rx.map(|rx| rx.recv_timeout(Duration::from_secs(10))) {
                Some(Ok(text)) => println!("{name}: {}", text.trim_end()),
                other => println!("{name}: sin leer ({other:?})"),
            }
        }
    }

    /// `program args…` desde el padre (sin barrera), con plazo, e imprime lo que diga.
    // Prueba sin reaper y de solo lectura.
    #[allow(clippy::disallowed_methods)]
    fn probe_parent_run(program: PathBuf, args: Vec<OsString>) {
        println!("\n--- padre: {} {args:?}", program.display());
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            // Si el receptor ya no está, venció el plazo.
            tx.send(std::process::Command::new(program).args(args).output())
                .ok();
        });
        match rx.recv_timeout(Duration::from_secs(20)) {
            Ok(Ok(o)) => println!(
                "{}\n{}{}",
                o.status,
                String::from_utf8_lossy(&o.stdout).trim_end(),
                String::from_utf8_lossy(&o.stderr).trim_end()
            ),
            other => println!("sin resultado: {other:?}"),
        }
    }

    /// El token restringido real, preguntado desde el padre.
    fn probe_token() {
        println!("\n=== token restringido (configuración de producción)");
        let own = open_own_token(TOKEN_QUERY).and_then(|t| logon_sid(&t));
        match (current_user_sid(), own) {
            (Ok(user), Ok(logon)) => println!(
                "SID restrictivos pedidos en el código (marcador el último): {:?}",
                restricting_sids(&user, &logon)
            ),
            other => println!("sin usuario o inicio de sesión: {other:?}"),
        }
        let token = match RealSys::PRODUCTION.restricted_token() {
            Ok(token) => token,
            Err(e) => return println!("no se pudo crear: {e}"),
        };
        // SAFETY: `token` es un handle de token abierto con `TOKEN_QUERY`.
        let restricted = unsafe { IsTokenRestricted(token.as_raw_handle()) };
        println!("IsTokenRestricted: {restricted}");
        for (name, class) in [
            ("TokenRestrictedSids", TokenRestrictedSids),
            ("TokenGroups", TokenGroups),
        ] {
            match try_group_sids(&token, class) {
                Ok(sids) => {
                    println!("{name} ({}):", sids.len());
                    for (sid, attributes) in sids {
                        let mark = if sid == MARKER_SID {
                            " <- marcador"
                        } else {
                            ""
                        };
                        println!("  {sid} atributos {attributes:#x}{mark}");
                    }
                }
                Err(e) => println!("{name}: {e}"),
            }
        }
        match token_info(&token, TokenPrivileges) {
            Ok(buf) => {
                let privileges = buf.as_ptr().cast::<TOKEN_PRIVILEGES>();
                // SAFETY: la llamada tuvo éxito: `buf` empieza con un `TOKEN_PRIVILEGES` inicializado.
                let count = unsafe { (*privileges).PrivilegeCount } as usize;
                // SAFETY: solo se calcula la dirección del primer elemento, dentro de `buf`.
                let first = unsafe { ptr::addr_of!((*privileges).Privileges) }
                    .cast::<LUID_AND_ATTRIBUTES>();
                println!("privilegios ({count}); SeChangeNotifyPrivilege es el LUID 23:");
                for i in 0..count {
                    let slot = first.wrapping_add(i);
                    // SAFETY: hay `PrivilegeCount` elementos seguidos dentro de `buf`, y `i < count`.
                    let p = unsafe { ptr::read(slot) };
                    println!("  LUID {} atributos {:#x}", p.Luid.LowPart, p.Attributes);
                }
            }
            Err(e) => println!("TokenPrivileges: {e}"),
        }
        match token_info(&token, TokenAccessInformation) {
            Ok(buf) => {
                // SAFETY: la llamada tuvo éxito: `buf` empieza con un `TOKEN_ACCESS_INFORMATION`.
                let flags = unsafe { (*buf.as_ptr().cast::<TOKEN_ACCESS_INFORMATION>()).Flags };
                // `TOKEN_WRITE_RESTRICTED` = 0x8 y `TOKEN_IS_RESTRICTED` = 0x10 (winnt.h).
                println!(
                    "TokenAccessInformation.Flags {flags:#x}: WRITE_RESTRICTED={}, IS_RESTRICTED={}",
                    flags & 0x8 != 0,
                    flags & 0x10 != 0
                );
            }
            Err(e) => println!("TokenAccessInformation: {e}"),
        }
    }

    /// Hija: abre el archivo y sus carpetas directamente, sin `cmd`, e imprime el error de cada acceso.
    fn probe_read_file(arg: &str) -> i32 {
        use std::os::windows::fs::OpenOptionsExt;
        fn show<T: std::fmt::Debug>(what: &str, result: io::Result<T>) {
            match result {
                Ok(v) => println!("{what}: OK {v:?}"),
                Err(e) => println!("{what}: ERROR {:?} {e}", e.raw_os_error()),
            }
        }
        let open = |path: &Path, access: u32| {
            File::options()
                .access_mode(access)
                // Sin él no se puede abrir una carpeta.
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
                .open(path)
                .map(drop)
        };
        let file = Path::new(arg);
        show("std::fs::read", std::fs::read(file).map(|b| b.len()));
        show(
            "std::fs::metadata",
            std::fs::metadata(file).map(|m| m.len()),
        );
        for (name, access) in [
            ("sin acceso", 0),
            ("FILE_READ_DATA", 0x1),
            ("FILE_READ_EA", 0x8),
            ("FILE_READ_ATTRIBUTES", 0x80),
            ("READ_CONTROL", 0x2_0000),
            ("SYNCHRONIZE", 0x10_0000),
            ("FILE_GENERIC_READ", 0x12_0089),
            ("GENERIC_READ", GENERIC_READ),
        ] {
            show(&format!("archivo, {name}"), open(file, access));
        }
        for (level, dir) in file.ancestors().enumerate().skip(1).take(2) {
            for (name, access) in [
                ("FILE_LIST_DIRECTORY", 0x1),
                ("FILE_TRAVERSE", 0x20),
                ("FILE_READ_ATTRIBUTES", 0x80),
            ] {
                show(&format!("carpeta -{level}, {name}"), open(dir, access));
            }
            show(
                &format!("carpeta -{level}, read_dir"),
                std::fs::read_dir(dir).map(Iterator::count),
            );
        }
        PROBE_DENIED
    }

    /// Qué falla de verdad cuando el hijo con barrera no lee la entrada N1. Se lanza con
    ///   <exe> --ignored --nocapture --exact tests::pc_probe_barrier_child_input_read
    #[test]
    #[ignore = "sonda del PC (W-12c): solo informa; con --nocapture"]
    fn pc_probe_barrier_child_input_read() {
        probe_token();
        let cwd = tempfile::tempdir().expect("tempdir");
        let spec = |exe: PathBuf, args: &[&str]| BarrierSpec {
            exe,
            args: args.iter().map(OsString::from).collect(),
            env: Vec::new(),
            cwd: cwd.path().to_path_buf(),
        };
        match system_dir() {
            Ok(system32) => {
                for arg in ["/groups", "/priv"] {
                    probe_show(
                        &format!("barrera: whoami {arg}"),
                        &spec(system32.join("whoami.exe"), &[arg]),
                    );
                }
            }
            Err(e) => println!("sin System32: {e}"),
        }
        let user = current_user_sid().expect("usuario");
        // El control positivo: la carpeta de producción, pero el marcador además la lista (0x1).
        let listable = format!(
            "D:P(D;;0x000D0156;;;{MARKER_SID})(A;;0x001200A1;;;{MARKER_SID})(A;OICI;FA;;;{user})(A;OICI;FA;;;SY)(A;OICI;RC;;;OW)"
        );
        for (label, dir_kind, n1_file) in [
            ("A producción: carpeta N1 + archivo N1", 0, true),
            (
                "B control: carpeta N1 que además deja listar + archivo N1",
                1,
                true,
            ),
            ("C carpeta normal + archivo N1", 2, true),
            ("D carpeta normal + archivo normal", 2, false),
        ] {
            println!("\n=================== {label}");
            let parent = tempfile::tempdir().expect("tempdir");
            let sub = parent.path().join("entrada");
            let made = match dir_kind {
                0 => create_new_dir(&sub, &child_input_dir_sddl(&user)),
                1 => create_new_dir(&sub, &listable),
                _ => std::fs::create_dir(&sub),
            };
            let path = sub.join("in.pdf");
            let content: &[u8] = b"x contenido\r\n";
            let written = made.and_then(|()| {
                if n1_file {
                    let (mut file, _) = create_child_input_file(&sub, "in.pdf")?;
                    io::Write::write_all(&mut file, content)
                } else {
                    std::fs::write(&path, content)
                }
            });
            if let Err(e) = written {
                println!("no se pudo preparar: {e}");
                continue;
            }
            for (name, p) in [
                ("madre", parent.path()),
                ("carpeta", &sub),
                ("archivo", &path),
            ] {
                println!("SDDL {name} {}: {:?}", p.display(), file_dacl_sddl(p));
                match system_dir() {
                    Ok(system32) => {
                        probe_parent_run(system32.join("icacls.exe"), vec![p.into()]);
                    }
                    Err(e) => println!("sin System32: {e}"),
                }
            }
            let (Some(file), Some(dir)) = (path.to_str(), sub.to_str()) else {
                println!("la ruta no es texto");
                continue;
            };
            let commands: [&[&str]; 6] = [
                &["type", file],
                &["findstr", "x", "<", file],
                &["<", file, "echo", "redirigido"],
                &[
                    "<", file, "(for", "/l", "%i", "in", "(1,1,1)", "do", "@echo", "dentro)",
                ],
                &["dir", "/b", dir],
                &["dir", "/b", file],
            ];
            for args in commands {
                probe_show(
                    &format!("barrera: cmd /d /c {}", args.join(" ")),
                    &cmd_spec(args, cwd.path()),
                );
            }
            probe_show(
                "barrera: apertura directa (este binario como hijo)",
                &probe_spec("read_file", file, cwd.path()),
            );
        }
    }

    #[test]
    fn private_dir_sddl_is_exactly_the_expected_text() {
        assert_eq!(
            private_dir_sddl("S-1-5-21-1-2-3-1001"),
            format!(
                "D:P(D;OICI;FA;;;{MARKER_SID})(A;OICI;FA;;;S-1-5-21-1-2-3-1001)(A;OICI;FA;;;SY)(A;OICI;RC;;;OW)"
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
        // #78: la ACE OWNER RIGHTS con solo READ_CONTROL, heredable.
        assert!(sddl.contains("(A;OICI;RC;;;OW)"), "falta la ACE OW: {sddl}");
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
        // #78: la ACE OW (solo READ_CONTROL) también se hereda (marcada `ID`).
        assert!(
            sddl.contains("(A;ID;RC;;;OW)"),
            "no heredó la ACE OW: {sddl}"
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

    // #78: la misma plantilla en el instalador y en el demonio; si divergen, esta prueba falla.
    #[test]
    fn install_ps1_has_the_same_private_dir_sddl_template_as_the_daemon() {
        let template = private_dir_sddl("{1}").replace(MARKER_SID, "{0}");
        let line = format!("$PrivateDirSddl = '{template}'");
        let script = include_str!("../../../install.ps1");
        assert_eq!(
            script.lines().filter(|l| l.trim() == line).count(),
            1,
            "install.ps1 debe tener exactamente una vez: {line}"
        );
    }

    // #85 (arreglo B del 0xC0000142): quitar de la estación compartida solo las ACE del marcador.

    /// Una ACE de `sid` con una máscara cualquiera, para armar listas.
    fn ace(allow: bool, sid: &str, mask: u32) -> AceInfo {
        marker_ace(allow, false, sid, mask)
    }

    const OTHER_SID: &str = "S-1-5-21-3258657775-2065002515-2093347753-1001";

    #[test]
    fn strip_marker_aces_is_none_when_nothing_names_the_marker() {
        let aces = [
            ace(true, "S-1-5-18", 0x1f),
            ace(true, OTHER_SID, 0x20),
            ace(false, "S-1-5-32-544", 0x8),
        ];
        assert_eq!(strip_marker_aces(&aces), None);
    }

    #[test]
    fn strip_marker_aces_is_none_for_an_empty_list() {
        assert_eq!(strip_marker_aces(&[]), None);
    }

    #[test]
    fn strip_marker_aces_removes_a_leading_deny() {
        let rest = [ace(true, "S-1-5-18", 0x1f), ace(true, OTHER_SID, 0x20)];
        let mut aces = vec![ace(false, MARKER_SID, 0x000f_037f)];
        aces.extend(rest.clone());
        assert_eq!(strip_marker_aces(&aces), Some(rest.to_vec()));
    }

    #[test]
    fn strip_marker_aces_removes_it_in_the_middle_and_at_the_end_keeping_the_order() {
        let (a, b, c) = (
            ace(true, "S-1-5-18", 0x1f),
            ace(true, OTHER_SID, 0x20),
            ace(false, "S-1-5-32-544", 0x8),
        );
        let middle = [
            a.clone(),
            ace(false, MARKER_SID, 0x000f_037f),
            b.clone(),
            c.clone(),
        ];
        assert_eq!(
            strip_marker_aces(&middle),
            Some(vec![a.clone(), b.clone(), c.clone()])
        );
        let last = [a.clone(), b.clone(), c.clone(), ace(false, MARKER_SID, 1)];
        assert_eq!(strip_marker_aces(&last), Some(vec![a, b, c]));
    }

    #[test]
    fn strip_marker_aces_removes_both_the_deny_and_the_allow_of_the_marker() {
        let (a, b) = (ace(true, "S-1-5-18", 0x1f), ace(true, OTHER_SID, 0x20));
        let aces = [
            ace(false, MARKER_SID, 0x000f_037f),
            a.clone(),
            ace(true, MARKER_SID, 0x0012_00a0),
            b.clone(),
        ];
        assert_eq!(strip_marker_aces(&aces), Some(vec![a, b]));
    }

    #[test]
    fn strip_marker_aces_keeps_inherit_only_aces_of_others_and_drops_an_inherit_only_marker() {
        let inherit_only = marker_ace(true, true, OTHER_SID, 0x20);
        let aces = [
            inherit_only.clone(),
            marker_ace(false, true, MARKER_SID, 0x000f_037f),
            ace(true, "S-1-5-18", 0x1f),
        ];
        assert_eq!(
            strip_marker_aces(&aces),
            Some(vec![inherit_only, ace(true, "S-1-5-18", 0x1f)])
        );
    }

    #[test]
    fn strip_marker_aces_compares_the_whole_sid() {
        // `…-1001` empieza igual que el marcador `…-1000`, y `…-10000` lo contiene: no son el marcador.
        let near = [
            ace(false, OTHER_SID, 0x000f_037f),
            ace(false, &format!("{MARKER_SID}0"), 0x1),
        ];
        assert_eq!(strip_marker_aces(&near), None);
    }

    #[test]
    fn barrier_with_sanitizes_the_station_right_after_creating_it_and_before_the_desktop() {
        let sys = TrackSys::default();
        let _launched = barrier_with(&sys, &good_spec()).expect("debe lanzar");
        let calls = sys.calls();
        let at = |name: &str| calls.iter().position(|c| *c == name);
        assert_eq!(
            at("sanitize_station"),
            at("station").map(|i| i + 1),
            "justo tras crear la estación: {calls:?}"
        );
        assert_eq!(at("desktop"), at("sanitize_station").map(|i| i + 1));
        assert_eq!(
            calls.iter().filter(|c| **c == "sanitize_station").count(),
            1
        );
    }

    #[test]
    fn barrier_with_piped_also_sanitizes_the_station() {
        let sys = TrackSys::default();
        let _launched = barrier_with_piped(&sys, &good_spec(), 64 * 1024 * 1024).expect("lanzar");
        let calls = sys.calls();
        let pos = |name: &str| calls.iter().position(|c| *c == name).expect(name);
        assert!(
            pos("station") < pos("sanitize_station") && pos("sanitize_station") < pos("desktop"),
            "{calls:?}"
        );
    }

    #[test]
    fn barrier_with_fails_closed_when_sanitizing_the_station_fails() {
        let sys = TrackSys::failing_at("sanitize_station");
        let err = match barrier_with(&sys, &good_spec()) {
            Ok(_) => panic!("debía fallar"),
            Err(err) => err,
        };
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied, "{err}");
        let calls = sys.calls();
        for later in ["desktop", "io", "std_handles", "create", "assign", "resume"] {
            assert!(
                !calls.contains(&later),
                "tras el fallo se llamó a {later}: {calls:?}"
            );
        }
        // La estación (la compartida: solo se cierra nuestro handle) y el token se sueltan.
        assert!(sys.live.borrow().is_empty(), "{:?}", sys.live);
    }

    #[test]
    fn barrier_with_does_not_sanitize_when_the_station_was_not_created() {
        let sys = TrackSys::failing_at("station");
        assert!(barrier_with(&sys, &good_spec()).is_err());
        assert!(
            !sys.calls().contains(&"sanitize_station"),
            "{:?}",
            sys.calls()
        );
    }

    /// El código de producción de este archivo: todo lo anterior al primer `cfg(test)`.
    fn lib_production_source() -> &'static str {
        include_str!("lib.rs")
            .split(concat!("#[cfg", "(test)]"))
            .next()
            .expect("producción")
    }

    /// El cuerpo de la función que empieza en `header`, hasta su `}` en la columna 0.
    fn fn_body<'a>(src: &'a str, header: &str) -> &'a str {
        let start = src
            .find(header)
            .unwrap_or_else(|| panic!("no está {header}"));
        let rest = &src[start..];
        &rest[..rest.find("\n}\n").expect("fin de la función")]
    }

    #[test]
    fn protect_interactive_desktop_still_puts_the_deny_on_winsta0_and_default() {
        let body = fn_body(
            lib_production_source(),
            "pub fn protect_interactive_desktop()",
        );
        for needle in [
            concat!(
                "protect_object(station",
                ".raw as HANDLE, SE_WINDOW_OBJECT, WINSTA_FULL)"
            ),
            concat!(
                "protect_object(desktop",
                ".raw as HANDLE, SE_WINDOW_OBJECT, DESKTOP_FULL)"
            ),
        ] {
            assert!(body.contains(needle), "falta {needle}");
        }
        // El arreglo es de la estación de la barrera: no toca la protección de `WinSta0`.
        for banned in [
            concat!("strip_marker", "_aces"),
            concat!("sanitize_window", "_station"),
        ] {
            assert!(!body.contains(banned), "no debe usar {banned}");
        }
    }

    #[test]
    fn only_barrier_with_io_calls_the_station_sanitizer_right_between_station_and_desktop() {
        let src = lib_production_source();
        let call = concat!(".sanitize_window", "_station(");
        assert_eq!(
            src.matches(call).count(),
            1,
            "una sola llamada, en producción"
        );
        let body = fn_body(src, "fn barrier_with_io<");
        let at = |needle: &str| body.find(needle);
        let (station, sanitize, desktop) = (
            at(concat!("sys.create_window", "_station()")),
            at(call),
            at(concat!("sys.create_desktop", "(&station)")),
        );
        assert!(
            matches!((station, sanitize, desktop), (Some(a), Some(b), Some(c)) if a < b && b < c),
            "debe ir entre crear la estación y crear el escritorio: {station:?} {sanitize:?} {desktop:?}"
        );
    }

    /// Bytes de cada ACE de `acl`, tal cual (tipo, banderas, máscara y SID), en orden.
    fn raw_ace_bytes(acl: *const ACL) -> Vec<Vec<u8>> {
        // SAFETY: `acl` es una ACL válida y viva (la de un descriptor o una `NewAcl`).
        let count = u32::from(unsafe { (*acl).AceCount });
        (0..count)
            .map(|i| {
                let mut raw: *mut c_void = ptr::null_mut();
                // SAFETY: `i` es menor que el `AceCount` de `acl`; `raw` es de salida.
                let ok = unsafe { GetAce(acl, i, &mut raw) };
                assert!(ok != 0 && !raw.is_null(), "GetAce({i})");
                // SAFETY: `GetAce` dio una ACE dentro de la ACL, que empieza por su cabecera.
                let size = unsafe { ptr::read_unaligned(raw.cast::<ACE_HEADER>()) }.AceSize;
                // SAFETY: la ACE mide `AceSize` bytes dentro de la ACL, viva durante la copia.
                unsafe { std::slice::from_raw_parts(raw.cast::<u8>(), usize::from(size)) }.to_vec()
            })
            .collect()
    }

    /// `(AclRevision, AclSize, AceCount)` de una ACL.
    fn acl_header(acl: *const ACL) -> (u8, u16, u16) {
        // SAFETY: `acl` es una ACL válida y viva.
        let revision = unsafe { (*acl).AclRevision };
        // SAFETY: igual que arriba.
        let size = unsafe { (*acl).AclSize };
        // SAFETY: igual que arriba.
        let count = unsafe { (*acl).AceCount };
        (revision, size, count)
    }

    /// Una DACL de SDDL: el descriptor, que es el dueño de la memoria, y su DACL.
    fn sddl_dacl(sddl: &str) -> (LocalMem, *mut ACL) {
        let sd = sddl_to_descriptor(sddl).expect("SDDL");
        let dacl = dacl_of(&sd);
        (sd, dacl)
    }

    /// Una mezcla con la `D` del marcador al principio, en medio y al final, y banderas y máscaras variadas.
    fn mixed_marker_sddl() -> String {
        format!(
            "D:(D;;FA;;;{MARKER_SID})(A;OICI;0x1200a9;;;{OTHER_SID})(D;CIIO;0x00010000;;;{USER_SID})(D;;GW;;;{MARKER_SID})(A;OI;GR;;;SY)(A;;FR;;;{MARKER_SID})"
        )
    }

    #[test]
    fn without_marker_aces_drops_only_marker_aces_keeping_order() {
        // La `D` del marcador al principio, en medio y al final.
        let sddl = format!(
            "D:(D;;FA;;;{MARKER_SID})(A;;FA;;;SY)(A;;GR;;;{OTHER_SID})(D;;GW;;;{MARKER_SID})(A;;FR;;;{USER_SID})(D;;GA;;;{MARKER_SID})"
        );
        let (_sd, dacl) = sddl_dacl(&sddl);
        let mut acl = without_marker_aces(dacl).expect("armar");
        let sids: Vec<String> = aces_of(&mut acl).into_iter().map(|a| a.sid).collect();
        assert_eq!(sids, ["S-1-5-18", OTHER_SID, USER_SID]);
    }

    #[test]
    fn without_marker_aces_keeps_flags_and_masks() {
        let (_sd, dacl) = sddl_dacl(&mixed_marker_sddl());
        let all = raw_ace_bytes(dacl);
        let infos = read_aces(dacl).expect("leer").expect("no nula");
        assert_eq!(all.len(), 6);
        let expected: Vec<Vec<u8>> = all
            .iter()
            .zip(&infos)
            .filter(|(_, info)| info.sid != MARKER_SID)
            .map(|(bytes, _)| bytes.clone())
            .collect();
        // Las banderas de herencia de las que quedan son distintas y no nulas: copiarlas importa.
        let flags: Vec<u8> = expected.iter().map(|b| b[1]).collect();
        assert!(flags.iter().all(|f| *f != 0), "{flags:?}");
        assert_eq!(flags.len(), 3);
        let mut acl = without_marker_aces(dacl).expect("armar");
        let ptr = acl.as_mut_ptr();
        // Byte a byte igual (tipo, banderas, máscara y SID) y en el mismo orden.
        assert_eq!(raw_ace_bytes(ptr), expected);
        let (_, size, count) = acl_header(ptr);
        assert_eq!(count, 3);
        assert_eq!(size % 4, 0);
        let bytes: usize = expected.iter().map(Vec::len).sum();
        assert_eq!(usize::from(size), std::mem::size_of::<ACL>() + bytes);
        // SAFETY: `ptr` es la ACL que acaba de armarse y vive durante la llamada.
        assert_ne!(unsafe { IsValidAcl(ptr) }, 0);
    }

    #[test]
    fn without_marker_aces_removes_allow_and_inherit_only_marker() {
        let sddl = format!(
            "D:(A;;FR;;;{MARKER_SID})(A;CIIO;FA;;;{MARKER_SID})(A;;FA;;;SY)(D;OIIO;GW;;;{MARKER_SID})"
        );
        let (_sd, dacl) = sddl_dacl(&sddl);
        let mut acl = without_marker_aces(dacl).expect("armar");
        let aces = aces_of(&mut acl);
        assert_eq!(aces.len(), 1, "{aces:?}");
        assert!(aces[0].allow && aces[0].sid == "S-1-5-18", "{aces:?}");
    }

    #[test]
    fn without_marker_aces_with_only_marker_aces_gives_an_empty_valid_acl() {
        let sddl = format!("D:(D;;FA;;;{MARKER_SID})(A;;FR;;;{MARKER_SID})");
        let (_sd, dacl) = sddl_dacl(&sddl);
        let mut acl = without_marker_aces(dacl).expect("armar");
        let ptr = acl.as_mut_ptr();
        assert_eq!(acl_header(ptr).2, 0);
        // SAFETY: `ptr` es la ACL que acaba de armarse y vive durante la llamada.
        assert_ne!(unsafe { IsValidAcl(ptr) }, 0);
        // Una DACL vacía deniega todo: por eso `station_dacl_fix` NO deja que se escriba (falla cerrado).
        let aces = read_aces(dacl).expect("leer");
        let err = station_dacl_fix("Service-0x0-3e7$", aces.as_deref()).expect_err("vacía");
        assert!(err.to_string().contains("vacía"), "{err}");
    }

    #[test]
    fn without_marker_aces_keeps_the_acl_revision_at_least_min() {
        let sddl = format!("D:(D;;FA;;;{MARKER_SID})(A;;FA;;;SY)");
        for (set, want) in [(1u8, 2u8), (2, 2), (4, 4)] {
            let (_sd, dacl) = sddl_dacl(&sddl);
            // SAFETY: la DACL es memoria propia del descriptor, escribible y viva.
            unsafe { (*dacl).AclRevision = set };
            let mut acl = without_marker_aces(dacl).expect("armar");
            let ptr = acl.as_mut_ptr();
            assert_eq!(acl_header(ptr).0, want, "revisión de partida {set}");
            // SAFETY: `ptr` es la ACL que acaba de armarse y vive durante la llamada.
            assert_ne!(unsafe { IsValidAcl(ptr) }, 0);
        }
    }

    #[test]
    fn without_marker_aces_with_no_marker_ace_copies_the_acl_unchanged() {
        let sddl = format!("D:(A;OICI;FA;;;SY)(D;CIIO;GW;;;{OTHER_SID})(A;;FR;;;{USER_SID})");
        let (_sd, dacl) = sddl_dacl(&sddl);
        let before = raw_ace_bytes(dacl);
        let mut acl = without_marker_aces(dacl).expect("armar");
        assert_eq!(raw_ace_bytes(acl.as_mut_ptr()), before);
        assert_eq!(acl_header(acl.as_mut_ptr()).2, 3);
    }

    #[test]
    fn without_marker_aces_agrees_with_strip_marker_aces() {
        let (_sd, dacl) = sddl_dacl(&mixed_marker_sddl());
        let expected = strip_marker_aces(&read_aces(dacl).expect("leer").expect("no nula"));
        let mut acl = without_marker_aces(dacl).expect("armar");
        let got = read_aces(acl.as_mut_ptr()).expect("leer");
        assert_eq!(got, expected);
        assert!(expected.is_some());
    }

    // La decisión de qué escribir en la estación: pura, sin tocar nada.
    const SHARED: &str = "Service-0x0-3e7$";

    #[test]
    fn station_dacl_fix_writes_the_rest_only_when_the_marker_is_there() {
        let a = ace(true, "S-1-5-18", 0x1f);
        let b = ace(true, OTHER_SID, 0x20);
        let with = [
            ace(false, MARKER_SID, 0x000f_037f),
            a.clone(),
            ace(true, MARKER_SID, 1),
            b.clone(),
        ];
        assert_eq!(
            station_dacl_fix(SHARED, Some(&with)).expect("decidir"),
            Some(vec![a.clone(), b.clone()])
        );
        // Sin ACE nuestra, o con DACL nula: nada que escribir.
        assert_eq!(
            station_dacl_fix(SHARED, Some(&[a, b])).expect("decidir"),
            None
        );
        assert_eq!(station_dacl_fix(SHARED, None).expect("decidir"), None);
    }

    #[test]
    fn station_dacl_fix_refuses_an_acl_that_would_end_up_empty() {
        let only = [ace(false, MARKER_SID, 1), ace(true, MARKER_SID, 2)];
        assert!(station_dacl_fix(SHARED, Some(&only)).is_err());
    }

    #[test]
    fn station_dacl_fix_never_touches_winsta0_with_or_without_the_marker() {
        let with = [ace(false, MARKER_SID, 1), ace(true, "S-1-5-18", 2)];
        let without = [ace(true, "S-1-5-18", 2)];
        for name in ["WinSta0", "winsta0", "WINSTA0"] {
            assert!(station_dacl_fix(name, Some(&with)).is_err(), "{name}");
            assert!(station_dacl_fix(name, Some(&without)).is_err(), "{name}");
            assert!(station_dacl_fix(name, None).is_err(), "{name}");
        }
    }

    /// (solo pruebas reales) Una ACL con la `D` del marcador la primera y después TODAS las ACE de `dacl`,
    /// copiadas tal cual: para sembrar el caso en la estación real.
    fn with_marker_deny_first(dacl: *const ACL) -> io::Result<NewAcl> {
        let marker = string_to_sid(MARKER_SID)?;
        // SAFETY: `dacl` es una ACL válida y viva.
        let count = u32::from(unsafe { (*dacl).AceCount });
        // SAFETY: igual que arriba.
        let revision = u32::from(unsafe { (*dacl).AclRevision });
        let revision = revision.max(MIN_ACL_REVISION);
        let mut size = to_u32(std::mem::size_of::<ACL>())? + simple_ace_size(&marker);
        let mut aces: Vec<(*const c_void, u32)> = Vec::new();
        for index in 0..count {
            let mut raw: *mut c_void = ptr::null_mut();
            // SAFETY: `index` es menor que el `AceCount` de `dacl`; `raw` es de salida.
            if unsafe { GetAce(dacl, index, &mut raw) } == 0 || raw.is_null() {
                return Err(last_error("GetAce"));
            }
            // SAFETY: `GetAce` dio una ACE dentro de la ACL, que empieza por su cabecera.
            let ace_size =
                u32::from(unsafe { ptr::read_unaligned(raw.cast::<ACE_HEADER>()) }.AceSize);
            size += ace_size;
            aces.push((raw.cast_const(), ace_size));
        }
        let size = size.next_multiple_of(4);
        let mut acl = NewAcl(vec![
            0u32;
            usize::try_from(size / 4)
                .map_err(|e| io::Error::other(e.to_string()))?
        ]);
        // SAFETY: `acl` tiene `size` bytes alineados a 4.
        if unsafe { InitializeAcl(acl.as_mut_ptr(), size, revision) } == 0 {
            return Err(last_error("InitializeAcl"));
        }
        // SAFETY: `acl` tiene sitio para la ACE; `marker` es un SID válido que vive durante la llamada.
        if unsafe { AddAccessDeniedAce(acl.as_mut_ptr(), revision, WINSTA_FULL, marker.0) } == 0 {
            return Err(last_error("AddAccessDeniedAce"));
        }
        for (ace, ace_size) in aces {
            // SAFETY: `ace` está dentro de `dacl` (viva) y mide `ace_size`; `acl` tiene sitio (contado arriba).
            if unsafe { AddAce(acl.as_mut_ptr(), revision, u32::MAX, ace, ace_size) } == 0 {
                return Err(last_error("AddAce"));
            }
        }
        Ok(acl)
    }

    /// (solo pruebas reales) Pone la `D` del marcador la primera en la DACL de `station`.
    fn seed_marker_deny(station: &RealStation) -> io::Result<()> {
        let wide = to_wide(OsStr::new(&station.name))?;
        // SAFETY: `wide` termina en NUL y vive durante la llamada.
        let raw = unsafe { OpenWindowStationW(wide.as_ptr(), 0, READ_CONTROL | WRITE_DAC) };
        if raw.is_null() {
            return Err(last_error("OpenWindowStationW(READ_CONTROL | WRITE_DAC)"));
        }
        let writable = RealStation {
            raw: raw as usize,
            name: String::new(),
        };
        let (_sd, dacl) = read_window_dacl(writable.raw as HANDLE)?;
        let mut acl = with_marker_deny_first(dacl)?;
        // SAFETY: `writable.raw` es una estación abierta con `WRITE_DAC`; `acl` es válida y vive durante la llamada.
        let rc = unsafe {
            SetSecurityInfo(
                writable.raw as HANDLE,
                SE_WINDOW_OBJECT,
                DACL_SECURITY_INFORMATION,
                ptr::null_mut(),
                ptr::null_mut(),
                acl.as_mut_ptr(),
                ptr::null_mut(),
            )
        };
        if rc != 0 {
            return Err(io::Error::from_raw_os_error(rc.cast_signed()));
        }
        Ok(())
    }

    #[test]
    #[ignore = "PC real (#85): toca la estación de ventanas COMPARTIDA de la sesión de inicio (`Service-0x0-<luid>$`, que puede haber creado Chromium/Edge/Cursor): le quita solo las ACE del marcador. Lánzala quien sepa lo que hace; en Wine no hay estación previa y pasa sin probar nada"]
    fn real_shared_window_station_has_no_marker_ace_after_sanitizing() {
        let sys = RealSys::PRODUCTION;
        // Con nombre nulo, si la estación ya existía (ERROR_ALREADY_EXISTS) es la compartida y conserva
        // la DACL de quien la creó, con la `D` del marcador heredada de `WinSta0`.
        let station = sys.create_window_station().expect("estación");
        let aces_of = |station: &RealStation| {
            let (_sd, dacl) = read_window_dacl(station.raw as HANDLE).expect("GetSecurityInfo");
            read_aces(dacl).expect("leer ACE").expect("DACL no nula")
        };
        let mut before = aces_of(&station);
        assert!(!before.is_empty(), "la DACL de la estación está vacía");
        // Sin nuestra ACE la prueba no probaría nada: se siembra.
        if before.iter().all(|a| a.sid != MARKER_SID) {
            seed_marker_deny(&station)
                .expect("no se pudo sembrar la `D` del marcador en la estación");
            before = aces_of(&station);
        }
        assert!(
            before.iter().any(|a| a.sid == MARKER_SID),
            "la estación no nombra al marcador antes del paso: {before:?}"
        );
        eprintln!(
            "ACE del marcador antes del paso: {}",
            before.iter().filter(|a| a.sid == MARKER_SID).count()
        );
        sys.sanitize_window_station(&station).expect("sanear");
        let after = aces_of(&station);
        assert!(
            after.iter().all(|a| a.sid != MARKER_SID),
            "la estación sigue nombrando al marcador: {after:?}"
        );
        // Solo se quita lo nuestro, sin tocar el resto ni su orden.
        assert_eq!(Some(after.clone()), strip_marker_aces(&before));
        // Idempotente: otra pasada no escribe ni falla.
        sys.sanitize_window_station(&station)
            .expect("sanear otra vez");
        assert_eq!(aces_of(&station), after);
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
    fn is_remote_device_matches_the_probe_characteristics() {
        assert!(!is_remote_device(0x0022_0020));
        assert!(is_remote_device(FILE_REMOTE_DEVICE));
        assert!(is_remote_device(0x0022_0020 | FILE_REMOTE_DEVICE));
    }

    #[test]
    fn check_local_volume_accepts_a_fresh_temp_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let f = dir.path().join("x.txt");
        std::fs::write(&f, b"x").expect("write");
        let file = File::open(&f).expect("open");
        check_local_volume(&file).expect("un temporal local no es remoto");
    }

    #[test]
    #[ignore = "PC real: \\localhost\\C$ solo existe en Windows de verdad"]
    fn check_local_volume_refuses_localhost_admin_share() {
        let dir = tempfile::tempdir().expect("tempdir");
        let f = dir.path().join("x.txt");
        std::fs::write(&f, b"x").expect("write");
        let abs = f.canonicalize().expect("ruta absoluta");
        let mut normal = abs.to_string_lossy().into_owned();
        if let Some(rest) = normal.strip_prefix(r"\\?\") {
            normal = rest.to_owned();
        }
        let (drive, suffix) = normal.split_once(':').expect("ruta con unidad");
        let unc = format!(r"\\localhost\{drive}${suffix}");
        // Si no se puede abrir, la prueba FALLA: un `return` la daría por buena sin haber comprobado nada.
        let file = File::open(&unc).expect("abrir \\localhost\\C$ (hace falta un Windows real)");
        let err = check_local_volume(&file).expect_err("admin$ vía localhost es remoto");
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied, "{err}");
    }

    #[test]
    fn check_local_volume_fails_closed_when_the_ntstatus_is_an_error() {
        // Un evento no es un archivo: NtQueryVolumeInformationFile devuelve un NTSTATUS de error
        // (STATUS_OBJECT_TYPE_MISMATCH) y la comprobación no puede dar `Ok`.
        // SAFETY: sin atributos ni nombre (nulos); el handle resultante pasa a `OwnedHandle`.
        let raw = unsafe { CreateEventW(ptr::null(), 0, 0, ptr::null()) };
        let file = File::from(owned_handle(raw).expect("evento"));
        let err = check_local_volume(&file).expect_err("un NTSTATUS de error falla cerrado");
        assert!(
            err.to_string().contains("NtQueryVolumeInformationFile"),
            "{err}"
        );
        assert_ne!(err.kind(), io::ErrorKind::PermissionDenied, "{err}");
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
