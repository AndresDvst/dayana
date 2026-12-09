//! Ventanas de primer nivel y vida de un proceso (W-12a, RF-07.13, ADR-69): de aquí sale el PID de la app
//! de la reunión para el loopback por proceso. Solo lee; no toca ninguna ventana ni proceso.

use std::io;
use std::num::NonZeroIsize;
use std::os::windows::io::{AsRawHandle, OwnedHandle};
use std::path::PathBuf;

use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_INVALID_PARAMETER, HWND, LPARAM, WAIT_FAILED, WAIT_TIMEOUT,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, WaitForSingleObject,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetShellWindow, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId,
    IsWindowVisible, PostMessageW, WM_CLOSE,
};

use crate::{last_error, owned_handle, process_image, with_api};

/// Una ventana visible con título.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowInfo {
    pub pid: u32,
    /// Es de terceros: quien lo muestre lo sanea.
    pub title: String,
    /// El asa de la ventana (p. ej. para mirar sus estilos con `window_style`).
    pub hwnd: NonZeroIsize,
}

/// Lo que se sabe de `hwnd` si es visible, tiene título y pertenece a un proceso.
fn window_info(hwnd: HWND) -> Option<WindowInfo> {
    // SAFETY: `hwnd` lo entrega `EnumWindows`; la función solo lee y acepta un HWND ya destruido.
    if unsafe { IsWindowVisible(hwnd) } == 0 {
        return None;
    }
    // SAFETY: como arriba; solo lee.
    let len = usize::try_from(unsafe { GetWindowTextLengthW(hwnd) }).ok()?;
    if len == 0 {
        return None;
    }
    // Tamaño variable: se pide la longitud antes (lo documentado) y se deja sitio para el NUL.
    let mut buf = vec![0u16; len + 1];
    // SAFETY: `buf` tiene `len + 1` elementos y `GetWindowTextW` no escribe más que ese tamaño.
    let copied = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), i32::try_from(buf.len()).ok()?) };
    let title = String::from_utf16_lossy(&buf[..usize::try_from(copied).ok()?.min(len)]);
    if title.is_empty() {
        return None;
    }
    let mut pid = 0u32;
    // SAFETY: `pid` es un `u32` válido para escribir durante la llamada.
    unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    let hwnd = NonZeroIsize::new(hwnd as isize)?;
    (pid != 0).then_some(WindowInfo { pid, title, hwnd })
}

/// Callback de `EnumWindows`: `lparam` es el `&mut Vec<WindowInfo>` de `visible_windows`. Sin pánicos:
/// un pánico no puede cruzar FFI.
unsafe extern "system" fn collect(hwnd: HWND, lparam: LPARAM) -> i32 {
    // SAFETY: `visible_windows` pasa un `&mut Vec` vivo, y `EnumWindows` llama en su mismo hilo y
    // mientras dura su llamada.
    let out = unsafe { &mut *(lparam as *mut Vec<WindowInfo>) };
    if let Some(info) = window_info(hwnd) {
        out.push(info);
    }
    1
}

/// Ventanas de primer nivel visibles y con título (`EnumWindows` + `IsWindowVisible` + `GetWindowTextW`
/// + `GetWindowThreadProcessId`).
pub fn visible_windows() -> io::Result<Vec<WindowInfo>> {
    let mut out: Vec<WindowInfo> = Vec::new();
    // SAFETY: `collect` solo usa `lparam` como el `&mut Vec` que se le pasa, vivo durante la llamada.
    let ok = unsafe { EnumWindows(Some(collect), std::ptr::from_mut(&mut out) as LPARAM) };
    if ok == 0 {
        return Err(last_error("EnumWindows"));
    }
    Ok(out)
}

/// Pide a la ventana `hwnd` que se cierre (`PostMessageW(WM_CLOSE)`, como la X): no espera ni termina nada
/// (P2-T3, #123). El HWND viene de una lista vieja y pudo pasar a otro proceso: solo se avisa si su dueño
/// sigue siendo `pid`; si no, o si no se pudo encolar, es un error.
pub fn post_close(pid: u32, hwnd: NonZeroIsize) -> io::Result<()> {
    let hwnd = hwnd.get() as HWND;
    let mut owner = 0u32;
    // SAFETY: `owner` es un `u32` válido para escribir; con un HWND ya destruido deja 0.
    unsafe { GetWindowThreadProcessId(hwnd, &mut owner) };
    if owner != pid {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "la ventana ya no es del proceso",
        ));
    }
    // SAFETY: `PostMessageW` solo encola; con un HWND ya destruido falla sin más.
    if unsafe { PostMessageW(hwnd, WM_CLOSE, 0, 0) } == 0 {
        return Err(last_error("PostMessageW"));
    }
    Ok(())
}

/// Si `pid` es el proceso del escritorio (`GetShellWindow`) o un `explorer.exe`: las carpetas abiertas
/// son de ese proceso. Si no se puede saber, error (quien llama falla cerrado).
pub fn is_shell_process(pid: u32) -> io::Result<bool> {
    // SAFETY: sin precondiciones; solo lee. Sin escritorio devuelve nulo.
    let hwnd = unsafe { GetShellWindow() };
    let mut shell = 0u32;
    // SAFETY: `shell` es un `u32` válido para escribir; con un HWND nulo o destruido queda en 0.
    unsafe { GetWindowThreadProcessId(hwnd, &mut shell) };
    // SAFETY: sin precondiciones de memoria; el handle devuelto se comprueba en `owned_handle`.
    let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    let image = owned_handle(raw).and_then(|process| process_image(&process));
    shell_verdict(pid, shell, image)
}

/// La decisión de [`is_shell_process`]; `shell` es 0 si no hay ventana del escritorio.
fn shell_verdict(pid: u32, shell: u32, image: io::Result<PathBuf>) -> io::Result<bool> {
    if shell != 0 && pid == shell {
        return Ok(true);
    }
    if image?
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("explorer.exe"))
    {
        return Ok(true);
    }
    if shell == 0 {
        return Err(io::Error::other(
            "no se puede saber cuál es el proceso del escritorio",
        ));
    }
    Ok(false)
}

/// Si el proceso sigue vivo (`OpenProcess` + `WaitForSingleObject(0)`). Un PID que no existe da
/// `Ok(false)`; acceso denegado da `Ok(true)` (existe). Si el handle queda abandonado
/// (`WAIT_ABANDONED`), se trata como terminado (`Ok(false)`); si solo se puede abrir en consulta
/// limitada por permisos, sigue contando como vivo aunque Windows reutilice PID más tarde.
pub fn process_alive(pid: u32) -> io::Result<bool> {
    match ProcessWatch::open(pid) {
        Ok(watch) => watch.alive(),
        Err(e) => {
            // Se decide con el código ANTES de envolver el error: `with_api` lo pierde.
            let code = e.raw_os_error().map(i32::cast_unsigned);
            code.and_then(alive_from_open_error)
                .ok_or_else(|| with_api("OpenProcess", e))
        }
    }
}

/// Un proceso vigilado con su handle abierto: mientras viva, Windows no reutiliza su PID.
#[derive(Debug)]
pub struct ProcessWatch(OwnedHandle);

impl ProcessWatch {
    /// Abre `pid`. Un PID que no existe, o uno que no deja abrirse, es un error (falla cerrado), con
    /// el código del sistema sin envolver.
    pub fn open(pid: u32) -> io::Result<ProcessWatch> {
        // `SYNCHRONIZE`: sin él, `WaitForSingleObject` falla con acceso denegado.
        // SAFETY: sin precondiciones de memoria; el handle devuelto se comprueba en `owned_handle`.
        let raw = unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                0,
                pid,
            )
        };
        owned_handle(raw).map(ProcessWatch)
    }

    /// Si el proceso aún no ha terminado.
    pub fn alive(&self) -> io::Result<bool> {
        // SAFETY: el handle es nuestro, está abierto con `SYNCHRONIZE`; el tiempo de espera es 0.
        let waited = unsafe { WaitForSingleObject(self.0.as_raw_handle(), 0) };
        match waited {
            WAIT_TIMEOUT => Ok(true),
            WAIT_FAILED => Err(last_error("WaitForSingleObject")),
            // Señalado: el proceso terminó.
            _ => Ok(false),
        }
    }
}

/// Qué dice el error de `OpenProcess`: `ERROR_INVALID_PARAMETER` → no existe, `ERROR_ACCESS_DENIED` →
/// existe; cualquier otro código no decide nada. Se decide con el código ANTES de envolver el error.
fn alive_from_open_error(code: u32) -> Option<bool> {
    match code {
        ERROR_INVALID_PARAMETER => Some(false),
        ERROR_ACCESS_DENIED => Some(true),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use windows_sys::Win32::Foundation::{
        ERROR_ACCESS_DENIED, ERROR_INVALID_PARAMETER, ERROR_NOT_FOUND, SetLastError,
    };

    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, DispatchMessageW, HWND_MESSAGE, IsWindow, MSG, PM_REMOVE,
        PeekMessageW,
    };

    use super::*;

    /// Un PID que no puede existir (los PID de Windows son múltiplos de 4 y pequeños).
    const MISSING_PID: u32 = 0xFFFF_FFF0;

    #[test]
    fn the_own_process_is_alive() {
        assert!(process_alive(std::process::id()).unwrap());
    }

    // Se espera al hijo en la misma prueba: no hay nada que registrar en el reaper.
    #[allow(clippy::disallowed_methods)]
    #[test]
    fn a_child_that_exited_is_not_alive() {
        let mut child = Command::new("cmd")
            .args(["/c", "exit", "0"])
            .spawn()
            .unwrap();
        let pid = child.id();
        child.wait().unwrap();
        assert!(!process_alive(pid).unwrap());
    }

    #[test]
    fn a_pid_that_does_not_exist_is_not_alive() {
        assert!(!process_alive(MISSING_PID).unwrap());
    }

    #[allow(clippy::disallowed_methods)] // como arriba: se espera al hijo aquí
    #[test]
    fn a_watched_process_is_alive_until_it_exits() {
        assert!(
            ProcessWatch::open(std::process::id())
                .unwrap()
                .alive()
                .unwrap()
        );
        let mut child = Command::new("cmd")
            .args(["/c", "exit", "0"])
            .spawn()
            .unwrap();
        // El `Child` guarda su handle: el PID sigue siendo suyo aunque ya haya salido.
        let watch = ProcessWatch::open(child.id()).unwrap();
        child.wait().unwrap();
        assert!(!watch.alive().unwrap());
    }

    #[test]
    fn a_pid_that_does_not_exist_cannot_be_watched() {
        assert!(ProcessWatch::open(MISSING_PID).is_err());
    }

    #[test]
    fn visible_windows_does_not_fail() {
        // En Wine puede venir vacía.
        assert!(visible_windows().is_ok());
    }

    #[test]
    fn the_shell_pid_and_any_explorer_are_the_shell() {
        let image = |p: &str| Ok(PathBuf::from(p));
        assert!(shell_verdict(8, 8, image(r"C:\x\otro.exe")).unwrap());
        assert!(shell_verdict(9, 8, image(r"C:\Windows\Explorer.EXE")).unwrap());
        assert!(shell_verdict(9, 0, image(r"C:\Windows\explorer.exe")).unwrap());
        assert!(!shell_verdict(9, 8, image(r"C:\x\msedge.exe")).unwrap());
        // El PID del escritorio basta aunque no se pueda leer su imagen.
        assert!(shell_verdict(8, 8, Err(io::ErrorKind::PermissionDenied.into())).unwrap());
    }

    /// Fallo cerrado: sin imagen o sin ventana del escritorio no se afirma que no lo sea.
    #[test]
    fn not_knowing_is_an_error() {
        assert!(shell_verdict(9, 8, Err(io::ErrorKind::PermissionDenied.into())).is_err());
        assert!(shell_verdict(9, 0, Ok(PathBuf::from(r"C:\x\msedge.exe"))).is_err());
    }

    /// 3 veces en el mismo hilo y 2 en hilos nuevos (lección de W-12b). No abre audio.
    #[test]
    #[ignore = "PC real: lee el PID del escritorio y las imágenes de los procesos"]
    fn the_real_shell_is_recognised_and_this_process_is_not() {
        fn once() {
            // SAFETY: sin precondiciones; solo lee.
            let hwnd = unsafe { GetShellWindow() };
            let mut shell = 0u32;
            // SAFETY: `shell` es un `u32` válido para escribir; un HWND nulo solo da 0.
            unsafe { GetWindowThreadProcessId(hwnd, &mut shell) };
            assert!(shell != 0, "sin ventana del escritorio");
            assert!(is_shell_process(shell).unwrap());
            assert!(!is_shell_process(std::process::id()).unwrap());
            for window in visible_windows().unwrap() {
                let verdict = is_shell_process(window.pid);
                println!("pid {} -> {verdict:?}", window.pid);
            }
        }
        for _ in 0..3 {
            once();
        }
        for _ in 0..2 {
            std::thread::spawn(once).join().unwrap();
        }
    }

    /// Con un `pid` que no es el dueño no se manda nada y se dice. Se usa una ventana propia y viva: si
    /// faltara la comprobación del dueño, `PostMessageW` tendría éxito y la ventana recibiría `WM_CLOSE`.
    #[test]
    fn post_close_refuses_a_window_that_is_not_the_process_s() {
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        // Ventana solo de mensajes (padre `HWND_MESSAGE`): no necesita escritorio interactivo.
        // SAFETY: clase del sistema ya registrada, sin parámetros; el HWND se destruye abajo.
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                class.as_ptr(),
                0,
                0,
                0,
                10,
                10,
                HWND_MESSAGE,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            )
        };
        let handle = NonZeroIsize::new(hwnd as isize).expect("crear la ventana de prueba");
        let own = std::process::id();
        assert_eq!(
            post_close(own + 1, handle).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        // La ventana no recibió `WM_CLOSE`: STATIC lo trata destruyéndose, así que seguiría viva solo si
        // no se mandó. Se deja la cola atender cualquier mensaje pendiente antes de comprobarlo.
        let mut msg = MSG::default();
        // SAFETY: `msg` es un `MSG` válido para escribir; solo se leen los mensajes de este hilo.
        while unsafe { PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) } != 0 {
            // SAFETY: `msg` lo acaba de rellenar `PeekMessageW`.
            unsafe { DispatchMessageW(&msg) };
        }
        // SAFETY: `hwnd` es nuestra, creada en este hilo; solo lee.
        let alive = unsafe { IsWindow(hwnd) } != 0;
        // SAFETY: como arriba; si ya se destruyó, falla sin más.
        unsafe { DestroyWindow(hwnd) };
        assert!(alive, "la ventana ajena recibió WM_CLOSE");
    }

    #[test]
    fn the_open_error_code_decides_existence() {
        assert_eq!(alive_from_open_error(ERROR_INVALID_PARAMETER), Some(false));
        assert_eq!(alive_from_open_error(ERROR_ACCESS_DENIED), Some(true));
        assert_eq!(alive_from_open_error(ERROR_NOT_FOUND), None);
    }

    /// Mismo camino que producción: el código sale de `last_os_error()` tras un fallo del sistema,
    /// no de un error fabricado aparte (lección de #92).
    #[test]
    fn the_decision_reads_the_code_the_way_production_does() {
        for (code, expected) in [
            (ERROR_INVALID_PARAMETER, Some(false)),
            (ERROR_ACCESS_DENIED, Some(true)),
            (ERROR_NOT_FOUND, None),
        ] {
            // SAFETY: `SetLastError` solo escribe el código de error del hilo actual.
            unsafe { SetLastError(code) };
            let read = io::Error::last_os_error()
                .raw_os_error()
                .map(i32::cast_unsigned);
            assert_eq!(read.and_then(alive_from_open_error), expected, "{code}");
        }
    }

    /// Una ventana con título y PID de verdad. 3 veces en el mismo hilo y 2 en hilos nuevos, por si la
    /// segunda llamada se cae (lección de W-12b).
    #[test]
    #[ignore = "PC real: lista las ventanas del escritorio interactivo"]
    fn visible_windows_lists_some_titled_window() {
        fn once() {
            let windows = visible_windows().unwrap();
            assert!(
                windows.iter().any(|w| w.pid > 0 && !w.title.is_empty()),
                "{} ventanas, ninguna con PID y título",
                windows.len()
            );
        }
        for _ in 0..3 {
            once();
        }
        for _ in 0..2 {
            std::thread::spawn(once).join().unwrap();
        }
    }
}
