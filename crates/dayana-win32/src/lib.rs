//! Único crate con `unsafe` (ADR-72): DPAPI, DACL al crear, `final_path` y comprobación de la tubería.
//! Solo expone funciones seguras. Vacío fuera de Windows.
#![cfg(windows)]
#![allow(unsafe_code)]
#![deny(
    unsafe_op_in_unsafe_fn,
    clippy::undocumented_unsafe_blocks,
    clippy::multiple_unsafe_ops_per_block
)]

use std::ffi::{OsStr, OsString, c_void};
use std::fs::File;
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::ptr;

use tokio::net::windows::named_pipe::NamedPipeServer;
use windows_sys::Win32::Foundation::{
    ERROR_INSUFFICIENT_BUFFER, GENERIC_READ, GENERIC_WRITE, GetLastError, HANDLE,
    INVALID_HANDLE_VALUE, LocalFree, WAIT_FAILED, WAIT_TIMEOUT,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::Cryptography::{
    BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom, CRYPT_INTEGER_BLOB,
    CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
    TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, CREATE_NEW, CreateFileW, FILE_ATTRIBUTE_NORMAL,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_NAME_NORMALIZED, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE,
    FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TYPE_DISK, FILE_TYPE_UNKNOWN,
    GetFileInformationByHandle, GetFileType, GetFinalPathNameByHandleW, OPEN_EXISTING,
    VOLUME_NAME_DOS,
};
use windows_sys::Win32::System::Pipes::GetNamedPipeClientProcessId;
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, QueryFullProcessImageNameW,
    WaitForSingleObject,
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
/// `\\?\`, `\\.\`, `\??\`, rutas no absolutas, flujos, punto o espacio final y nombres reservados.
///
/// ATENCIÓN: como `final_path`, abre la ruta por su nombre; una UNC se confirma ANTES de llamarla.
pub fn open_final(path: &Path) -> io::Result<(File, PathBuf, u32)> {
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
    numbered.is_some_and(|n| {
        n.chars().count() == 1 && matches!(n.chars().next(), Some('1'..='9' | '¹' | '²' | '³'))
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

/// SID del usuario del proceso, sacado de su token (`TokenUser`), nunca del entorno.
pub fn current_user_sid() -> io::Result<String> {
    // SAFETY: `GetCurrentProcess` no tiene precondiciones; devuelve un pseudo-handle que no se cierra.
    let process = unsafe { GetCurrentProcess() };
    let mut raw: HANDLE = ptr::null_mut();
    // SAFETY: `process` es el pseudo-handle de este proceso y `raw` un puntero de salida válido.
    let ok = unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut raw) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    if raw.is_null() {
        return Err(io::Error::other("OpenProcessToken dio un handle nulo"));
    }
    let token = owned_handle(raw)?;

    // Primera pasada: sin búfer; debe fallar con ERROR_INSUFFICIENT_BUFFER y dar el tamaño.
    let mut needed = 0u32;
    // SAFETY: `token` es un handle abierto con TOKEN_QUERY; búfer nulo con tamaño 0 y `needed` válido.
    let ok = unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            ptr::null_mut(),
            0,
            &mut needed,
        )
    };
    // SAFETY: `GetLastError` no tiene precondiciones.
    let last = unsafe { GetLastError() };
    if ok != 0 || last != ERROR_INSUFFICIENT_BUFFER || needed == 0 {
        return Err(io::Error::other(format!(
            "GetTokenInformation(TokenUser) no dio el tamaño (código {last})"
        )));
    }

    // Búfer alineado para `TOKEN_USER`: se reserva en `u64`, que tiene su alineación o más.
    const _: () = assert!(std::mem::align_of::<TOKEN_USER>() <= std::mem::align_of::<u64>());
    let words = (needed as usize).div_ceil(std::mem::size_of::<u64>());
    let mut buf = vec![0u64; words];
    let buf_len = to_u32(words * std::mem::size_of::<u64>())?;
    // SAFETY: `buf` tiene `buf_len` bytes escribibles, alineados para `TOKEN_USER`, y vive durante la llamada.
    let ok = unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            buf.as_mut_ptr().cast(),
            buf_len,
            &mut needed,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let user = buf.as_ptr().cast::<TOKEN_USER>();
    // SAFETY: la llamada tuvo éxito, así que `buf` empieza con un `TOKEN_USER` inicializado y alineado;
    // `Sid` apunta dentro de `buf`, que sigue vivo hasta el final de la función.
    let sid = unsafe { (*user).User.Sid };

    let mut text: *mut u16 = ptr::null_mut();
    // SAFETY: `sid` es un SID válido dentro de `buf`; `text` es un puntero de salida válido.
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
    let mut bytes = [0u8; 16];
    let len = to_u32(bytes.len())?;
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
    let mut name: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    name.push_str(".tmp");
    create_private_file_named(dir, &name)
}

/// Igual que `create_private_file` pero con el nombre dado (para probar `CREATE_NEW`).
fn create_private_file_named(dir: &Path, name: &str) -> io::Result<(File, PathBuf)> {
    let path = dir.join(name);
    let wide_path = to_wide(path.as_os_str())?;
    let sddl = to_wide(OsStr::new(&private_file_sddl(&current_user_sid()?)))?;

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
        // Sin descriptor, el archivo heredaría la DACL de la carpeta: fallo abierto. No se crea.
        return Err(io::Error::other(
            "la conversión del SDDL no devolvió un descriptor de seguridad",
        ));
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;
    use std::ptr;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::{
        ConvertSecurityDescriptorToStringSecurityDescriptorW, ConvertStringSidToSidW,
        GetSecurityInfo, SE_FILE_OBJECT,
    };
    use windows_sys::Win32::Security::{ACL, DACL_SECURITY_INFORMATION};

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

    /// Lee la DACL de un archivo y la devuelve en SDDL (`LocalMem` libera el descriptor y el texto).
    fn dacl_sddl(file: &File) -> io::Result<String> {
        let mut dacl: *mut ACL = ptr::null_mut();
        let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
        // SAFETY: `file` es un handle abierto con READ_CONTROL; los punteros de salida son válidos y
        // los no pedidos (dueño, grupo, SACL) son nulos.
        let rc = unsafe {
            GetSecurityInfo(
                file.as_raw_handle(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                ptr::null_mut(),
                ptr::null_mut(),
                &mut dacl,
                ptr::null_mut(),
                &mut sd,
            )
        };
        let _sd_guard = LocalMem(sd);
        if rc != 0 {
            return Err(io::Error::from_raw_os_error(rc as i32));
        }
        let mut text: *mut u16 = ptr::null_mut();
        // SAFETY: `sd` es el descriptor que acaba de dar `GetSecurityInfo`; `text` es de salida y el
        // tamaño de salida es opcional (nulo).
        let ok = unsafe {
            ConvertSecurityDescriptorToStringSecurityDescriptorW(
                sd,
                SDDL_REVISION_1,
                DACL_SECURITY_INFORMATION,
                &mut text,
                ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        let _text_guard = LocalMem(text.cast());
        assert!(!text.is_null());
        // SAFETY: `text` no es nulo y es una cadena terminada en NUL recién devuelta por Win32.
        let wide = unsafe { read_wide_nul(text, 4096) }?;
        String::from_utf16(&wide).map_err(io::Error::other)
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
        ] {
            let err = open_final(Path::new(&p)).expect_err(&p);
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{p}");
        }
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
        let (file, _path) = create_private_file(dir.path()).expect("create");
        let sddl = dacl_sddl(&file).expect("leer la DACL");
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
}
