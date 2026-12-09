//! Procesos para `process_list` y `process_kill` (W-10c; RF-05.10, ADR-70 M6): instantánea con
//! Toolhelp y un *handle* con el que se comprueba y se termina el MISMO proceso. Quién se puede
//! cerrar lo decide la política de `dayana`; aquí no hay lista alguna.

use std::io;
use std::os::windows::io::{AsRawHandle, OwnedHandle};
use std::path::PathBuf;
use std::time::Duration;

use windows_sys::Win32::Foundation::{
    ERROR_INVALID_PARAMETER, ERROR_NO_MORE_FILES, GetLastError, HWND, STILL_ACTIVE, WAIT_FAILED,
    WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows_sys::Win32::System::Threading::{
    GetExitCodeProcess, GetProcessId, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, WaitForSingleObject,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetWindowThreadProcessId, PostMessageW, WM_CLOSE,
};

use crate::{last_error, owned_handle, process_image, terminate_process, to_u32, with_api};

/// Una entrada de la instantánea.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessEntry {
    pub pid: u32,
    pub parent: u32,
    /// Nombre del archivo del exe, sin carpeta.
    pub name: String,
}

/// Todos los procesos de ahora. Fallo cerrado: si la instantánea no se lee entera, `Err`.
pub fn processes() -> io::Result<Vec<ProcessEntry>> {
    // SAFETY: `TH32CS_SNAPPROCESS` no usa el PID; el handle se comprueba en `owned_handle`.
    let raw = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    let snapshot = owned_handle(raw).map_err(|e| with_api("CreateToolhelp32Snapshot", e))?;
    let mut entry = PROCESSENTRY32W {
        dwSize: to_u32(std::mem::size_of::<PROCESSENTRY32W>())?,
        ..PROCESSENTRY32W::default()
    };
    let mut all = Vec::new();
    // SAFETY: `snapshot` es una instantánea abierta; `entry` tiene `dwSize` puesto y es de salida.
    let mut more = unsafe { Process32FirstW(snapshot.as_raw_handle(), &mut entry) };
    while more != 0 {
        let name = &entry.szExeFile;
        let len = name.iter().position(|&c| c == 0).unwrap_or(name.len());
        all.push(ProcessEntry {
            pid: entry.th32ProcessID,
            parent: entry.th32ParentProcessID,
            name: String::from_utf16_lossy(&name[..len]),
        });
        // SAFETY: igual que arriba.
        more = unsafe { Process32NextW(snapshot.as_raw_handle(), &mut entry) };
    }
    // SAFETY: `GetLastError` no tiene precondiciones; se lee justo después de la última llamada.
    let last = unsafe { GetLastError() };
    if last != ERROR_NO_MORE_FILES {
        return Err(io::Error::other(format!(
            "Process32FirstW/Process32NextW: no se leyeron todos los procesos (código {last})"
        )));
    }
    Ok(all)
}

/// Un proceso abierto. Mientras viva, su PID no puede pasar a otro.
#[derive(Debug)]
pub struct Process(OwnedHandle);

impl Process {
    /// Para consultarlo. `NotFound` si no existe y `PermissionDenied` si no se deja abrir.
    pub fn open(pid: u32) -> io::Result<Process> {
        Process::with_access(pid, PROCESS_QUERY_LIMITED_INFORMATION)
    }

    /// Para consultarlo, pedirle que cierre ([`Process::request_close`]), esperar su salida
    /// ([`Process::wait_exit`]) y terminarlo.
    pub fn open_to_terminate(pid: u32) -> io::Result<Process> {
        Process::with_access(
            pid,
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE | PROCESS_SYNCHRONIZE,
        )
    }

    fn with_access(pid: u32, access: u32) -> io::Result<Process> {
        // SAFETY: sin precondiciones de memoria; el handle devuelto se comprueba en `owned_handle`.
        let raw = unsafe { OpenProcess(access, 0, pid) };
        owned_handle(raw).map(Process).map_err(|e| {
            // Con un PID que no existe, `OpenProcess` da «parámetro no válido».
            let e = if e.raw_os_error() == Some(ERROR_INVALID_PARAMETER.cast_signed()) {
                io::Error::new(io::ErrorKind::NotFound, e)
            } else {
                e
            };
            with_api("OpenProcess", e)
        })
    }

    /// El PID del proceso del *handle*: `OpenProcess` ignora los dos bits bajos del que se le pide.
    pub fn pid(&self) -> io::Result<u32> {
        // SAFETY: handle abierto con acceso de consulta.
        match unsafe { GetProcessId(self.0.as_raw_handle()) } {
            0 => Err(last_error("GetProcessId")),
            pid => Ok(pid),
        }
    }

    /// La ruta Win32 de su imagen, sin normalizar. `NotFound` si el proceso ya terminó (Windows da
    /// entonces «error 31» al consultar un *handle* que sigue abierto).
    pub fn image_path(&self) -> io::Result<PathBuf> {
        process_image(&self.0).map_err(|e| {
            let e = if self.has_exited() {
                io::Error::new(io::ErrorKind::NotFound, e)
            } else {
                e
            };
            with_api("QueryFullProcessImageNameW", e)
        })
    }

    /// `true` solo si Windows confirma que terminó. Cualquier duda es `false`: falla cerrado.
    // shortcut: un proceso que sale con el código 259 (STILL_ACTIVE) parece vivo; solo se
    // pierde el aviso «ya no existe», nunca se cierra nada de más.
    fn has_exited(&self) -> bool {
        let mut code = 0u32;
        // SAFETY: handle abierto con acceso de consulta; `code` es una variable propia de salida.
        let ok = unsafe { GetExitCodeProcess(self.0.as_raw_handle(), &mut code) };
        ok != 0 && code != STILL_ACTIVE.cast_unsigned()
    }

    /// Memoria residente (*working set*) en bytes.
    pub fn working_set(&self) -> io::Result<u64> {
        let size = to_u32(std::mem::size_of::<PROCESS_MEMORY_COUNTERS>())?;
        let mut counters = PROCESS_MEMORY_COUNTERS {
            cb: size,
            ..PROCESS_MEMORY_COUNTERS::default()
        };
        // SAFETY: `counters` es una estructura propia de `size` bytes, viva durante la llamada.
        if unsafe { K32GetProcessMemoryInfo(self.0.as_raw_handle(), &mut counters, size) } == 0 {
            return Err(last_error("GetProcessMemoryInfo"));
        }
        // `usize → u64` no pierde nada.
        Ok(counters.WorkingSetSize as u64)
    }

    /// Manda `WM_CLOSE` a las ventanas visibles con título de este proceso (el cierre normal, que le deja
    /// guardar su trabajo) y da cuántas se avisaron. No espera ni cierra nada a la fuerza.
    // shortcut: solo las ventanas visibles y con título; una app que cierra desde una oculta o la
    // bandeja recibe `TerminateProcess` al vencer la cortesía. Ampliar si molesta en el PC.
    pub fn request_close(&self) -> io::Result<usize> {
        // El PID sale del handle, que lo fija: no puede ser otro proceso.
        let pid = self.pid()?;
        let (mut present, mut asked) = (0usize, 0usize);
        for window in crate::window_list::visible_windows()? {
            if window.pid != pid {
                continue;
            }
            // El HWND viene de `EnumWindows` y pudo pasar a otro proceso desde entonces: se vuelve a
            // mirar de quién es justo antes de avisar. Con el handle abierto el PID no se reutiliza.
            let hwnd = window.hwnd.get() as HWND;
            let mut owner = 0u32;
            // SAFETY: `owner` es un `u32` válido para escribir; un HWND ya destruido deja 0.
            unsafe { GetWindowThreadProcessId(hwnd, &mut owner) };
            if owner != pid {
                continue;
            }
            present += 1;
            // SAFETY: `PostMessageW` solo encola; con un HWND ya destruido falla sin más.
            if unsafe { PostMessageW(hwnd, WM_CLOSE, 0, 0) } != 0 {
                asked += 1;
            }
        }
        // Con ventanas pero sin ningún aviso entregado (p. ej. UIPI: el proceso es de más integridad)
        // se dice, para que quien llama lo registre y siga al `TerminateProcess`.
        if present > 0 && asked == 0 {
            return Err(last_error("PostMessageW"));
        }
        Ok(asked)
    }

    /// Espera hasta `limit` a que el proceso salga: `true` si salió. Necesita [`Process::open_to_terminate`].
    pub fn wait_exit(&self, limit: Duration) -> io::Result<bool> {
        // `INFINITE` es u32::MAX: un plazo mayor que cabe se recorta justo debajo.
        let ms = u32::try_from(limit.as_millis()).unwrap_or(u32::MAX - 1);
        // SAFETY: handle abierto con `SYNCHRONIZE`.
        match unsafe { WaitForSingleObject(self.0.as_raw_handle(), ms) } {
            WAIT_OBJECT_0 => Ok(true),
            WAIT_TIMEOUT => Ok(false),
            WAIT_FAILED => Err(last_error("WaitForSingleObject")),
            other => Err(io::Error::other(format!(
                "WaitForSingleObject: respuesta inesperada ({other})"
            ))),
        }
    }

    /// Lo corta sin pedirle nada. Necesita [`Process::open_to_terminate`].
    pub fn terminate(&self) -> io::Result<()> {
        terminate_process(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Child, Command, Stdio};

    /// Un hijo PROPIO que dura un minuto. Se mata al soltarlo, también si la prueba falla.
    struct Own(Child);

    impl Own {
        // El segador de `disallowed_methods` es del demonio en Linux: este hijo lo recoge `Own`.
        #[allow(clippy::disallowed_methods)]
        fn ping() -> Own {
            let exe = crate::system_dir()
                .unwrap_or_else(|e| panic!("sin System32: {e}"))
                .join("ping.exe");
            Own(Command::new(exe)
                .args(["-n", "60", "127.0.0.1"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap_or_else(|e| panic!("no arrancó ping: {e}")))
        }
    }

    impl Drop for Own {
        fn drop(&mut self) {
            if matches!(self.0.try_wait(), Ok(None))
                && let Err(e) = self.0.kill().and_then(|()| self.0.wait().map(drop))
            {
                eprintln!("no se pudo cerrar el hijo de la prueba: {e}");
            }
        }
    }

    #[test]
    fn un_pid_que_no_existe_es_not_found() {
        let e = Process::open(u32::MAX - 3)
            .err()
            .unwrap_or_else(|| panic!("no puede existir"));
        assert_eq!(e.kind(), io::ErrorKind::NotFound, "{e}");
    }

    #[test]
    fn la_instantanea_incluye_este_proceso() {
        let me = std::process::id();
        let all = processes().unwrap_or_else(|e| panic!("instantánea: {e}"));
        let mine = all
            .iter()
            .find(|p| p.pid == me)
            .unwrap_or_else(|| panic!("falta el {me}"));
        assert!(mine.name.to_lowercase().ends_with(".exe"), "{mine:?}");
        assert!(!mine.name.contains(['\\', '/', '\0']), "{mine:?}");
    }

    #[test]
    fn de_este_proceso_se_leen_pid_imagen_y_memoria() {
        for _ in 0..5 {
            let p = Process::open(std::process::id()).unwrap_or_else(|e| panic!("abrir: {e}"));
            assert_eq!(
                p.pid().unwrap_or_else(|e| panic!("pid: {e}")),
                std::process::id()
            );
            let image = p.image_path().unwrap_or_else(|e| panic!("imagen: {e}"));
            assert!(image.is_absolute(), "{}", image.display());
            assert!(p.working_set().unwrap_or_else(|e| panic!("memoria: {e}")) > 0);
        }
    }

    #[test]
    #[ignore = "crea un ping.exe PROPIO y lo termina; se pasa en el PC con --include-ignored"]
    fn la_imagen_de_un_proceso_ya_terminado_es_not_found() {
        let mut child = Own::ping();
        let p = Process::open_to_terminate(child.0.id()).unwrap_or_else(|e| panic!("abrir: {e}"));
        p.image_path()
            .unwrap_or_else(|e| panic!("vivo, debe leerse: {e}"));
        p.terminate().unwrap_or_else(|e| panic!("terminar: {e}"));
        child.0.wait().unwrap_or_else(|e| panic!("esperar: {e}"));
        // Con el proceso muerto y el handle abierto, Windows da «error 31» al leer la imagen.
        if let Err(e) = p.image_path() {
            assert_eq!(e.kind(), io::ErrorKind::NotFound, "{e}");
        }
    }

    #[test]
    #[ignore = "crea un ping.exe PROPIO (sin ventanas) y espera su salida; se pasa en el PC con --include-ignored"]
    fn un_hijo_propio_sin_ventanas_no_recibe_wm_close_y_se_espera_su_salida() {
        let child = Own::ping();
        let p = Process::open_to_terminate(child.0.id()).unwrap_or_else(|e| panic!("abrir: {e}"));
        assert_eq!(
            p.request_close().unwrap_or_else(|e| panic!("cierre: {e}")),
            0
        );
        assert!(
            !p.wait_exit(Duration::from_millis(100))
                .unwrap_or_else(|e| panic!("espera: {e}")),
            "vivo"
        );
        p.terminate().unwrap_or_else(|e| panic!("terminar: {e}"));
        assert!(
            p.wait_exit(Duration::from_secs(5))
                .unwrap_or_else(|e| panic!("espera: {e}")),
            "terminado"
        );
    }

    #[test]
    #[ignore = "crea un ping.exe PROPIO y lo termina, 5 veces; se pasa en el PC con --include-ignored"]
    fn se_termina_un_hijo_propio_con_el_mismo_handle() {
        for round in 0..5 {
            let mut child = Own::ping();
            let pid = child.0.id();
            let p = Process::open_to_terminate(pid).unwrap_or_else(|e| panic!("{round}: {e}"));
            assert_eq!(p.pid().unwrap_or_else(|e| panic!("{round}: {e}")), pid);
            let image = p.image_path().unwrap_or_else(|e| panic!("{round}: {e}"));
            assert!(
                image
                    .to_string_lossy()
                    .to_lowercase()
                    .ends_with(r"\ping.exe"),
                "{}",
                image.display()
            );
            assert!(p.working_set().unwrap_or_else(|e| panic!("{round}: {e}")) > 0);
            let entry = processes()
                .unwrap_or_else(|e| panic!("{round}: {e}"))
                .into_iter()
                .find(|e| e.pid == pid)
                .unwrap_or_else(|| panic!("{round}: el hijo no sale en la instantánea"));
            assert_eq!(entry.parent, std::process::id(), "{round}: {entry:?}");
            // Windows ignora los dos bits bajos del PID al abrir: `pid + 1` puede dar ESTE hijo, y
            // por eso quien cierra compara `Process::pid` con el número pedido.
            match Process::open(pid + 1) {
                Ok(alias) => {
                    let real = alias.pid().unwrap_or_else(|e| panic!("{round}: {e}"));
                    println!("{round}: abrir {} dio el {real}", pid + 1);
                }
                Err(e) => println!("{round}: abrir {} falla: {e}", pid + 1),
            }
            p.terminate().unwrap_or_else(|e| panic!("{round}: {e}"));
            let status = child.0.wait().unwrap_or_else(|e| panic!("{round}: {e}"));
            assert_eq!(status.code(), Some(1), "{round}");
        }
    }
}
