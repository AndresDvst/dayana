//! Cambios del área de trabajo (W-10d, RF-06.12, ADR-76): resolución, monitores o barra de tareas.
//! Windows los difunde a las ventanas de nivel superior, así que se escuchan con una oculta: una ventana
//! de mensajes (`HWND_MESSAGE`) no recibe difusiones.

use std::cell::RefCell;
use std::io;
use std::ptr;
use std::sync::mpsc;
use std::time::Duration;

use windows_sys::Win32::Foundation::{ERROR_CLASS_ALREADY_EXISTS, HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, RegisterClassW, WM_CLOSE, WM_DISPLAYCHANGE, WM_SETTINGCHANGE,
    WNDCLASSW, WS_EX_TOOLWINDOW, WS_POPUP,
};

use crate::notify::MessageLoop;
use crate::{last_error, with_api};

/// Tope para que el hilo del vigilante diga «creada» o «error».
const START_TIMEOUT: Duration = Duration::from_secs(5);

type Callback = Box<dyn Fn()>;

thread_local! {
    /// El aviso del vigilante, para el procedimiento de ventana (solo existe en el hilo de la ventana).
    static CALLBACK: RefCell<Option<Callback>> = const { RefCell::new(None) };
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // Solo se para con `WM_QUIT` (`MessageLoop::stop`): un `WM_CLOSE` ajeno destruiría la ventana por
    // `DefWindowProcW` y el vigilante seguiría vivo pero mudo (#116).
    if msg == WM_CLOSE {
        return 0;
    }
    // `WM_SETTINGCHANGE` llega por muchos ajustes además de la barra de tareas: recolocar de más no cuesta.
    if matches!(msg, WM_DISPLAYCHANGE | WM_SETTINGCHANGE) {
        CALLBACK.with(|c| {
            if let Some(on_change) = c.borrow().as_ref() {
                on_change();
            }
        });
    }
    // SAFETY: es el procedimiento por defecto, con los mismos argumentos que recibimos.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// Registra la clase (si ya existe, vale) y crea la ventana, que nunca se muestra. Windows la destruye al
/// acabar su hilo.
fn create_window() -> io::Result<isize> {
    let class: Vec<u16> = "DayanaWorkAreaWatcher\0".encode_utf16().collect();
    // SAFETY: con nulo devuelve el módulo del ejecutable; sin precondiciones.
    let module = unsafe { GetModuleHandleW(ptr::null()) };
    let wc = WNDCLASSW {
        style: 0,
        lpfnWndProc: Some(wndproc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: module,
        hIcon: ptr::null_mut(),
        hCursor: ptr::null_mut(),
        hbrBackground: ptr::null_mut(),
        lpszMenuName: ptr::null(),
        lpszClassName: class.as_ptr(),
    };
    // SAFETY: `wc` es válida y `class` (terminada en nulo) vive durante la llamada.
    if unsafe { RegisterClassW(&wc) } == 0 {
        let e = io::Error::last_os_error();
        if e.raw_os_error() != Some(ERROR_CLASS_ALREADY_EXISTS.cast_signed()) {
            return Err(with_api("RegisterClassW", e));
        }
    }
    // SAFETY: `class` terminada en nulo y registrada; los demás punteros son nulos (sin título, padre, menú
    // ni datos), que `CreateWindowExW` admite.
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class.as_ptr(),
            ptr::null(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            ptr::null_mut(),
            ptr::null_mut(),
            module,
            ptr::null(),
        )
    };
    if hwnd.is_null() {
        return Err(last_error("CreateWindowExW"));
    }
    Ok(hwnd as isize)
}

/// Llama a `on_change` (en el hilo del vigilante) cada vez que Windows avisa de un cambio de pantalla o de
/// ajustes. Se para con [`MessageLoop::stop`].
pub fn watch(on_change: impl Fn() + Send + 'static) -> io::Result<MessageLoop> {
    watch_window(on_change).map(|(looped, _)| looped)
}

/// [`watch`] con el `HWND` de la ventana, para las pruebas.
fn watch_window(on_change: impl Fn() + Send + 'static) -> io::Result<(MessageLoop, isize)> {
    let (tx, rx) = mpsc::channel();
    let looped = MessageLoop::spawn(move || {
        CALLBACK.with(|c| *c.borrow_mut() = Some(Box::new(on_change)));
        // Si no se puede enviar, quien llamó ya se rindió por el tope y para el bucle: no hay a quién avisar.
        tx.send(create_window()).ok();
    })?;
    let created = rx.recv_timeout(START_TIMEOUT).unwrap_or_else(|e| {
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            format!("la ventana del área de trabajo no respondió ({e})"),
        ))
    });
    match created {
        Ok(hwnd) => Ok((looped, hwnd)),
        Err(e) => Err(match looped.stop() {
            Ok(()) => e,
            Err(stop) => io::Error::new(e.kind(), format!("{e}; y su hilo no paró ({stop})")),
        }),
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, mpsc};
    use std::time::Duration;

    use windows_sys::Win32::UI::WindowsAndMessaging::{IsWindow, SendMessageW, WM_CLOSE, WM_NULL};

    use super::*;

    const WITHIN: Duration = Duration::from_secs(5);

    /// El procedimiento de ventana llama a `on_change` una vez por cada uno de los dos mensajes y por
    /// ningún otro. Sin ventana, así corre también en Wine sin pantalla.
    #[test]
    fn only_display_and_setting_changes_call_back() {
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&calls);
        CALLBACK.with(|c| {
            *c.borrow_mut() = Some(Box::new(move || {
                seen.fetch_add(1, Ordering::SeqCst);
            }));
        });
        for (msg, want) in [(WM_DISPLAYCHANGE, 1), (WM_SETTINGCHANGE, 2), (WM_NULL, 2)] {
            // SAFETY: con `HWND` nulo `DefWindowProcW` no hace nada; ninguno de estos mensajes lleva
            // punteros.
            unsafe { wndproc(ptr::null_mut(), msg, 0, 0) };
            assert_eq!(calls.load(Ordering::SeqCst), want, "mensaje {msg:#x}");
        }
        CALLBACK.with(|c| c.borrow_mut().take());
    }

    /// Arranca y para sin colgarse. Wine sin pantalla no crea ventanas de nivel superior: ahí el error de
    /// creación tiene que volver desde el hilo, nombrando la API.
    #[test]
    fn watch_starts_and_stops_or_returns_the_creation_error() {
        for i in 0..3 {
            match watch(|| {}) {
                Ok(watcher) => watcher.stop().unwrap_or_else(|e| panic!("stop ({i}): {e}")),
                Err(e) => assert!(e.to_string().contains("CreateWindowExW"), "{i}: {e}"),
            }
        }
    }

    /// Un `WM_CLOSE` ajeno no destruye la ventana (#116): el vigilante se para solo con `WM_QUIT`. Texto
    /// sobre el procedimiento de ventana, porque Wine sin pantalla no crea ventanas.
    #[test]
    fn the_wndproc_ignores_a_foreign_wm_close() {
        let source = include_str!("work_area.rs");
        let production = source
            .split(concat!("#[cfg", "(test)]"))
            .next()
            .expect("split da al menos un trozo");
        assert!(
            production.contains(concat!("msg == ", "WM_CLOSE")),
            "falta tratar WM_CLOSE"
        );
    }

    /// PC: un `WM_CLOSE` enviado a la ventana de verdad la deja viva, y el vigilante sigue avisando.
    #[test]
    #[ignore = "necesita ventana: Windows real (G3 en el PC con --include-ignored); Wine sin pantalla no puede crearlas"]
    fn a_foreign_wm_close_leaves_the_window_alive() {
        let (tx, rx) = mpsc::channel();
        let (watcher, hwnd) = watch_window(move || {
            tx.send(()).ok();
        })
        .expect("watch");
        let hwnd = hwnd as HWND;
        // SAFETY: el mensaje no lleva punteros; `SendMessageW` vuelve cuando el hilo lo atendió.
        unsafe { SendMessageW(hwnd, WM_CLOSE, 0, 0) };
        // SAFETY: `IsWindow` acepta cualquier HWND.
        let alive = unsafe { IsWindow(hwnd) };
        assert_ne!(alive, 0, "el WM_CLOSE destruyó la ventana");
        while rx.try_recv().is_ok() {}
        // SAFETY: igual que arriba.
        unsafe { SendMessageW(hwnd, WM_DISPLAYCHANGE, 0, 0) };
        assert_eq!(rx.try_recv(), Ok(()), "el vigilante dejó de avisar");
        watcher.stop().expect("stop");
    }

    /// Los dos mensajes enviados a la ventana de verdad llegan a `on_change`. Al parar, la ventana
    /// desaparece y el aviso se suelta.
    #[test]
    #[ignore = "necesita ventana: Windows real (G3 en el PC con --include-ignored); Wine sin pantalla no puede crearlas"]
    fn a_sent_change_reaches_the_callback() {
        let (tx, rx) = mpsc::channel();
        let (watcher, hwnd) = watch_window(move || {
            tx.send(()).ok();
        })
        .expect("watch");
        let hwnd = hwnd as HWND;
        for msg in [WM_DISPLAYCHANGE, WM_SETTINGCHANGE] {
            // Se vacía antes: Windows puede difundir por su cuenta.
            while rx.try_recv().is_ok() {}
            // SAFETY: el mensaje no lleva punteros; `SendMessageW` vuelve cuando el hilo lo atendió.
            unsafe { SendMessageW(hwnd, msg, 0, 0) };
            assert_eq!(rx.try_recv(), Ok(()), "mensaje {msg:#x}");
        }
        watcher.stop().expect("stop");
        // SAFETY: `IsWindow` acepta cualquier HWND.
        assert_eq!(unsafe { IsWindow(hwnd) }, 0, "la ventana sigue viva");
        while rx.try_recv().is_ok() {}
        assert_eq!(
            rx.recv_timeout(WITHIN),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
    }
}
