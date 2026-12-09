//! W-05 (#32, RNF-04, ADR-65 y ADR-64 M1/M11): la tubería con nombre del demonio y el hijo que la usa.
//! Todo el `unsafe` vive aquí y en `lib.rs` (ADR-72); solo se exponen funciones seguras.

use std::ffi::{OsString, c_void};
use std::fs::File;
use std::io;
use std::mem::size_of;
use std::os::windows::io::{AsHandle, AsRawHandle, BorrowedHandle, OwnedHandle};
use std::path::Path;
use std::ptr;
use std::time::Duration;

use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
use windows_sys::Win32::Foundation::{
    ERROR_PIPE_LISTENING, ERROR_PIPE_NOT_CONNECTED, FILETIME, HANDLE, HANDLE_FLAG_INHERIT,
    SetHandleInformation,
};
use windows_sys::Win32::Globalization::{CSTR_EQUAL, CompareStringOrdinal};
use windows_sys::Win32::Security::Authorization::{SE_KERNEL_OBJECT, SetSecurityInfo};
use windows_sys::Win32::Security::{
    ACL, DACL_SECURITY_INFORMATION, GetSecurityDescriptorDacl, PROTECTED_DACL_SECURITY_INFORMATION,
    SECURITY_ATTRIBUTES,
};
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::Threading::{
    CreateProcessW, DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetProcessId,
    GetProcessTimes, InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
    PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROCESS_INFORMATION, STARTUPINFOEXW,
    UpdateProcThreadAttribute,
};
use windows_sys::core::BOOL;

use crate::{
    MARKER_SID, adopt_handle, build_command_line, current_user_sid, dacl_sddl, last_error,
    sddl_to_descriptor, terminate_process, to_u32, to_wide, wait_process, with_api, with_terminate,
};

/// SDDL de la tubería del demonio (ADR-65, A1): deniega al marcador y concede solo al usuario
/// `0x00120083` = `SYNCHRONIZE` (0x100000) | `READ_CONTROL` (0x20000) | `FILE_READ_ATTRIBUTES`
/// (0x80) | `FILE_WRITE_DATA` (0x2) | `FILE_READ_DATA` (0x1). No incluye `FILE_WRITE_ATTRIBUTES`
/// (0x100) ni `FILE_CREATE_PIPE_INSTANCE`: nadie más crea instancias. `(A;;;;;OW)` quita los
/// derechos implícitos del dueño. Sin SYSTEM, administradores ni «todos».
pub fn pipe_server_sddl(user_sid: &str) -> String {
    format!("D:P(D;;GA;;;{MARKER_SID})(A;;0x00120083;;;{user_sid})(A;;;;;OW)")
}

/// DACL provisional de la primera instancia: la de `pipe_server_sddl` más `FILE_CREATE_PIPE_INSTANCE`
/// para el usuario (`GA`), para poder crear las demás instancias. Sigue denegando al marcador.
fn pipe_boot_sddl(user_sid: &str) -> String {
    format!("D:P(D;;GA;;;{MARKER_SID})(A;;GA;;;{user_sid})")
}

/// Máximo de instancias de una tubería con nombre que admite `tokio` (y Win32).
const MAX_POOL: usize = 254;

/// Crea `count` instancias del servidor de la tubería `name`, sin clientes remotos, y deja la tubería con
/// la DACL exacta de `pipe_server_sddl` del usuario actual. Falla cerrado: si cualquier paso falla,
/// devuelve `Err` y las instancias ya creadas se sueltan. Hay que llamarla dentro de un *runtime* de
/// tokio.
///
/// Por qué un conjunto fijo y no una instancia nueva tras cada conexión: la DACL pertenece a la tubería,
/// no a la instancia, y cada instancia adicional se comprueba contra ella. La de ADR-65 no da
/// `FILE_CREATE_PIPE_INSTANCE` a nadie (ni al propio demonio: `(A;;;;;OW)` quita los derechos de
/// dueño), así que con ella puesta ninguna instancia más se puede crear; en el PC, crear la siguiente
/// tras la primera conexión da `ERROR_ACCESS_DENIED` (#32, G2-A2). Por eso se crean todas al arrancar,
/// con una DACL de arranque que lo permite, y justo después se cierra la tubería con `SetSecurityInfo`
/// sobre el *handle* de la primera, que se abrió con `WRITE_DAC` (el creador no se comprueba). Las
/// instancias se reutilizan con `disconnect`, y el sistema da `ERROR_PIPE_BUSY` al cliente `count + 1`.
///
/// La primera lleva `FILE_FLAG_FIRST_PIPE_INSTANCE`: si otro proceso ya tiene el nombre, `Err` y no
/// arranca (nadie se adelanta suplantando).
// shortcut: ventana del arranque en la que el usuario puede crear instancias; la cubre el cliente de
// W-06b comparando GetNamedPipeServerProcessId con el PID del demonio
pub fn create_pipe_pool(name: &str, count: usize) -> io::Result<Vec<NamedPipeServer>> {
    if count == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "el conjunto de instancias de la tubería no puede estar vacío",
        ));
    }
    // `max_instances` de tokio entra en pánico por encima de 254 (el máximo de Win32).
    if count > MAX_POOL {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "el conjunto de instancias de la tubería no puede pasar de 254",
        ));
    }
    let sid = current_user_sid()?;
    let sd = sddl_to_descriptor(&pipe_boot_sddl(&sid))?;
    let mut attrs = SECURITY_ATTRIBUTES {
        nLength: to_u32(size_of::<SECURITY_ATTRIBUTES>())?,
        lpSecurityDescriptor: sd.0,
        bInheritHandle: 0,
    };
    let mut options = ServerOptions::new();
    options
        .first_pipe_instance(true)
        .reject_remote_clients(true)
        .write_dac(true)
        // Tope = `count`: una instancia ajena colada en el arranque deja al demonio sin arrancar, y tras
        // el conjunto no cabe ninguna más.
        .max_instances(count);
    // SAFETY: `attrs` y el descriptor al que apunta (`sd`) viven durante la llamada; la DACL de arranque
    // se aplica al crear, sin ventana en la que la tubería tenga otra.
    let first = unsafe {
        options.create_with_security_attributes_raw(name, (&raw mut attrs).cast::<c_void>())
    }?;
    let mut pool = Vec::with_capacity(count);
    pool.push(first);
    let mut rest = ServerOptions::new();
    rest.first_pipe_instance(false)
        .reject_remote_clients(true)
        .max_instances(count);
    for _ in 1..count {
        // Sin atributos: el descriptor es el de la tubería, ya fijado por la primera.
        pool.push(rest.create(name)?);
    }
    seal_pipe_dacl(&pool[0], &pipe_server_sddl(&sid))?;
    Ok(pool)
}

/// #84: desconecta una instancia para reutilizarla. Sin cliente, Windows real da éxito sobre una
/// instancia en escucha (visto en el PC); Wine da `ERROR_PIPE_LISTENING` (536) y una segunda desconexión
/// da `ERROR_PIPE_NOT_CONNECTED` (233). Los dos cuentan como éxito: si no, una instancia en escucha se
/// perdería por un fallo transitorio.
pub fn disconnect_pipe(server: &NamedPipeServer) -> io::Result<()> {
    match server.disconnect() {
        Err(e)
            if [ERROR_PIPE_NOT_CONNECTED, ERROR_PIPE_LISTENING]
                .iter()
                .any(|code| e.raw_os_error() == Some(code.cast_signed())) =>
        {
            Ok(())
        }
        other => other,
    }
}

/// Fija la DACL de la tubería (no de una instancia) con `SetSecurityInfo`, protegida. El *handle* tiene
/// que tener `WRITE_DAC`.
fn seal_pipe_dacl(server: &NamedPipeServer, sddl: &str) -> io::Result<()> {
    let sd = sddl_to_descriptor(sddl)?;
    let (mut present, mut defaulted): (BOOL, BOOL) = (0, 0);
    let mut dacl: *mut ACL = ptr::null_mut();
    // SAFETY: `sd` es un descriptor válido y vivo; las tres salidas son válidas. `dacl` apunta dentro de
    // `sd`, que no se libera hasta salir de esta función.
    let ok = unsafe { GetSecurityDescriptorDacl(sd.0, &mut present, &mut dacl, &mut defaulted) };
    if ok == 0 {
        return Err(last_error("GetSecurityDescriptorDacl"));
    }
    if present == 0 || dacl.is_null() {
        return Err(io::Error::other("el SDDL de la tubería no trae DACL"));
    }
    // SAFETY: el *handle* es de la primera instancia, viva y abierta con `WRITE_DAC`; `dacl` es la DACL
    // de `sd`, viva durante la llamada; dueño, grupo y SACL son nulos porque no se piden.
    let rc = unsafe {
        SetSecurityInfo(
            server.as_raw_handle(),
            SE_KERNEL_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            dacl,
            ptr::null(),
        )
    };
    if rc != 0 {
        // `SetSecurityInfo` devuelve el código de error; no usa `GetLastError`.
        return Err(with_api(
            "SetSecurityInfo",
            io::Error::from_raw_os_error(rc.cast_signed()),
        ));
    }
    Ok(())
}

/// DACL de la tubería en SDDL, para comprobar en el PC que quedó como se pidió. Tokio abre el servidor
/// con `READ_CONTROL` (derecho de `GENERIC_READ`).
pub fn pipe_dacl_sddl(server: &NamedPipeServer) -> io::Result<String> {
    dacl_sddl(server.as_raw_handle(), SE_KERNEL_OBJECT)
}

/// Hora de creación del proceso (`FILETIME` de 100 ns desde 1601), junto con el PID identifica a un
/// proceso aunque el PID se reutilice. El *handle* necesita `PROCESS_QUERY_LIMITED_INFORMATION`.
pub fn process_creation_time(process: impl AsHandle) -> io::Result<u64> {
    let zero = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
    // SAFETY: el *handle* lo presta `process` y es de un proceso; las cuatro salidas son válidas.
    let ok = unsafe {
        GetProcessTimes(
            process.as_handle().as_raw_handle(),
            &mut created,
            &mut exited,
            &mut kernel,
            &mut user,
        )
    };
    if ok == 0 {
        return Err(last_error("GetProcessTimes"));
    }
    Ok((u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
}

/// PID del proceso de un *handle* (`GetProcessId`). Sirve para que PID y hora de creación salgan del
/// mismo *handle* y no de dos lecturas distintas. El *handle* necesita `PROCESS_QUERY_LIMITED_INFORMATION`.
pub fn process_id(process: impl AsHandle) -> io::Result<u32> {
    // SAFETY: el *handle* lo presta `process`; la llamada no toca memoria y da 0 si falla.
    let pid = unsafe { GetProcessId(process.as_handle().as_raw_handle()) };
    if pid == 0 {
        return Err(last_error("GetProcessId"));
    }
    Ok(pid)
}

/// ¿Son la misma ruta, sin distinguir mayúsculas (`CompareStringOrdinal(…, TRUE)`, ADR-68)? Falla
/// cerrado: una ruta vacía, con NUL o que no cabe en `i32` nunca es «la misma imagen».
pub fn same_image(a: &Path, b: &Path) -> bool {
    let (Ok(a), Ok(b)) = (to_wide(a.as_os_str()), to_wide(b.as_os_str())) else {
        return false;
    };
    // `to_wide` añade el NUL final: sin él, una ruta vacía mide 0.
    let (Ok(len_a), Ok(len_b)) = (i32::try_from(a.len() - 1), i32::try_from(b.len() - 1)) else {
        return false;
    };
    if len_a == 0 || len_b == 0 {
        return false;
    }
    // SAFETY: dos búferes UTF-16 vivos, con su longitud en caracteres (sin el NUL).
    unsafe { CompareStringOrdinal(a.as_ptr(), len_a, b.as_ptr(), len_b, 1) == CSTR_EQUAL }
}

/// Tubería anónima del *nonce* (M11): `(lectura, escritura)`. Solo la lectura es heredable, para ir en
/// la lista de `spawn_child`; la escritura se queda en el padre, que escribe el *nonce* cuando ya sabe
/// el PID y la hora de creación del hijo y la suelta para que el hijo vea el final.
pub fn nonce_pipe() -> io::Result<(OwnedHandle, File)> {
    let (mut read, mut write): (HANDLE, HANDLE) = (ptr::null_mut(), ptr::null_mut());
    // SAFETY: las dos salidas son válidas; sin atributos, los dos extremos nacen no heredables; tamaño
    // del búfer por defecto.
    let ok = unsafe { CreatePipe(&mut read, &mut write, ptr::null(), 0) };
    if ok == 0 {
        return Err(last_error("CreatePipe"));
    }
    // Los dos se adoptan ya, para que un error posterior no pierda ninguno.
    let (Some(read), Some(write)) = (adopt_handle(read), adopt_handle(write)) else {
        return Err(io::Error::other("CreatePipe no devolvió los dos handles"));
    };
    // SAFETY: `read` es un handle propio y vivo.
    let ok = unsafe {
        SetHandleInformation(
            read.as_raw_handle(),
            HANDLE_FLAG_INHERIT,
            HANDLE_FLAG_INHERIT,
        )
    };
    if ok == 0 {
        return Err(last_error("SetHandleInformation"));
    }
    Ok((read, File::from(write)))
}

/// Proceso hijo lanzado por `spawn_child`. Soltarlo cierra el *handle* pero no mata al hijo.
#[derive(Debug)]
pub struct Child {
    handle: OwnedHandle,
    pid: u32,
    /// `process_creation_time` leída al lanzarlo: con el PID ata el *nonce* a este proceso.
    creation_time: u64,
}

impl Child {
    /// El *handle* del proceso.
    pub fn handle(&self) -> &OwnedHandle {
        &self.handle
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// `process_creation_time` leída al lanzarlo: con el PID ata el *nonce* a este proceso.
    pub fn creation_time(&self) -> u64 {
        self.creation_time
    }

    /// Otro `Child` sobre el mismo proceso (duplica el *handle*). Sirve para seguir vigilando o
    /// terminando un hijo cuyo `Child` original se entregó a otro dueño.
    pub fn try_clone(&self) -> io::Result<Self> {
        Ok(Self {
            handle: self.handle.try_clone()?,
            pid: self.pid,
            creation_time: self.creation_time,
        })
    }

    /// Espera como mucho `timeout` y da el código de salida; `Err(TimedOut)` si no termina.
    pub fn wait(&self, timeout: Duration) -> io::Result<u32> {
        wait_process(&self.handle, timeout)
    }

    /// Mata el proceso con `TerminateProcess(handle, 1)`, sin esperar. Lo usa la prueba real de la isla
    /// para no dejar `dayana-win-ui.exe` vivo si no salió solo.
    pub fn terminate(&self) -> io::Result<()> {
        terminate_process(&self.handle)
    }
}

/// Lista de atributos de `CreateProcessW` con su `DeleteProcThreadAttributeList` al soltarla.
struct AttributeList {
    /// `u64` para que quede alineada como un puntero.
    buf: Vec<u64>,
}

impl AttributeList {
    fn with_handle_list(handles: &mut [HANDLE]) -> io::Result<Self> {
        let mut size = 0usize;
        // SAFETY: consulta de tamaño documentada: con lista nula devuelve FALSE y rellena `size`.
        unsafe { InitializeProcThreadAttributeList(ptr::null_mut(), 1, 0, &mut size) };
        if size == 0 {
            return Err(last_error("InitializeProcThreadAttributeList (tamaño)"));
        }
        let mut list = Self {
            buf: vec![0u64; size.div_ceil(size_of::<u64>())],
        };
        // SAFETY: `buf` tiene al menos `size` bytes y alineación de `u64`.
        let ok = unsafe { InitializeProcThreadAttributeList(list.as_ptr(), 1, 0, &mut size) };
        if ok == 0 {
            // Sin inicializar no se puede borrar: se vacía antes de que `Drop` la mire.
            list.buf.clear();
            return Err(last_error("InitializeProcThreadAttributeList"));
        }
        // SAFETY: la lista está inicializada; `handles` vive hasta `CreateProcessW` (lo exige quien
        // llama) y el atributo se copia por referencia, no por valor.
        let ok = unsafe {
            UpdateProcThreadAttribute(
                list.as_ptr(),
                0,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                handles.as_mut_ptr().cast::<c_void>(),
                size_of_val(handles),
                ptr::null_mut(),
                ptr::null(),
            )
        };
        if ok == 0 {
            return Err(last_error("UpdateProcThreadAttribute"));
        }
        Ok(list)
    }

    fn as_ptr(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        self.buf.as_mut_ptr().cast()
    }
}

impl Drop for AttributeList {
    fn drop(&mut self) {
        if !self.buf.is_empty() {
            // SAFETY: la lista se inicializó con éxito en `with_handle_list` y se borra una sola vez.
            unsafe { DeleteProcThreadAttributeList(self.as_ptr()) };
        }
    }
}

/// Lanza `exe` (ruta absoluta; `InvalidInput` si no) con `args` y sin token restringido. El hijo hereda
/// SOLO los *handles* de `inherit` (`PROC_THREAD_ATTRIBUTE_HANDLE_LIST`, M11): cada uno tiene que ser
/// heredable. Con `inherit` vacío no hereda ninguno. Los argumentos se citan para que el hijo reciba
/// cada uno entero (reglas de MSVCRT) y no se lanzan `.bat` ni `.cmd`.
pub fn spawn_child(
    exe: &Path,
    args: &[OsString],
    inherit: &[BorrowedHandle<'_>],
) -> io::Result<Child> {
    let mut command_line = build_command_line(exe, args)?;
    let exe_wide = to_wide(exe.as_os_str())?;
    let mut handles: Vec<HANDLE> = inherit.iter().map(AsRawHandle::as_raw_handle).collect();
    // Tiene que vivir hasta después de `CreateProcessW`.
    let mut list = if handles.is_empty() {
        None
    } else {
        Some(AttributeList::with_handle_list(&mut handles)?)
    };
    // SAFETY: `STARTUPINFOEXW` es una estructura plana de enteros y punteros; todo a cero es válido.
    let mut startup: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
    startup.StartupInfo.cb = to_u32(size_of::<STARTUPINFOEXW>())?;
    let mut flags = 0;
    if let Some(list) = list.as_mut() {
        startup.lpAttributeList = list.as_ptr();
        flags = EXTENDED_STARTUPINFO_PRESENT;
    }
    let mut info = PROCESS_INFORMATION::default();
    // SAFETY: `exe_wide` y `command_line` terminan en NUL y viven durante la llamada (`command_line` es
    // escribible, como exige la API); sin atributos de seguridad, entorno ni carpeta (nulos, hereda);
    // con lista, `bInheritHandles` es TRUE pero solo se heredan los de la lista; `startup` (con `cb` del
    // tamaño de `STARTUPINFOEXW`) e `info` son válidos.
    let ok = unsafe {
        CreateProcessW(
            exe_wide.as_ptr(),
            command_line.as_mut_ptr(),
            ptr::null(),
            ptr::null(),
            i32::from(list.is_some()),
            flags,
            ptr::null(),
            ptr::null(),
            &startup.StartupInfo,
            &mut info,
        )
    };
    if ok == 0 {
        return Err(last_error("CreateProcessW"));
    }
    // El proceso ya corre: los dos handles se adoptan YA para no perderlos.
    let (process, _thread) = (adopt_handle(info.hProcess), adopt_handle(info.hThread));
    let Some(process) = process else {
        return Err(io::Error::other(
            "CreateProcessW no devolvió el handle del proceso",
        ));
    };
    // Sin la hora de creación el hijo no se puede atar a un *nonce*: no se deja corriendo.
    match process_creation_time(&process) {
        Ok(creation_time) => Ok(Child {
            handle: process,
            pid: info.dwProcessId,
            creation_time,
        }),
        Err(err) => Err(with_terminate(err, terminate_process(&process))),
    }
}
