//! Bandeja y avisos (W-08b, ADR-64): el bucle de mensajes donde vive la bandeja y el *toast*. Si la sesión
//! está bloqueada lo dice `session_lock`. No hace nada crítico (RF-05): solo muestra y escucha.

use std::io;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle, sleep};
use std::time::{Duration, Instant};

use windows::Data::Xml::Dom::XmlDocument;
use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};
use windows::core::HSTRING;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, MSG, PM_NOREMOVE, PeekMessageW, PostThreadMessageW,
    TranslateMessage, WM_QUIT, WM_USER,
};

use crate::com::{ComGuard, com_err};

/// Cuánto se espera al hilo del bucle al crearlo y al pararlo.
const LOOP_WAIT: Duration = Duration::from_secs(5);
const POLL_EVERY: Duration = Duration::from_millis(10);

/// Un hilo con su bucle de mensajes (`GetMessageW`/`DispatchMessageW`). La bandeja de `tray-icon` se
/// crea dentro de `setup`, en ese hilo, porque la ventana oculta solo recibe mensajes del hilo que la creó.
#[derive(Debug)]
pub struct MessageLoop {
    thread_id: u32,
    thread: JoinHandle<io::Result<()>>,
}

impl MessageLoop {
    /// Crea el hilo, ejecuta `setup` en él y entra en el bucle.
    pub fn spawn(setup: impl FnOnce() + Send + 'static) -> io::Result<MessageLoop> {
        Self::spawn_fallible(move || {
            setup();
            Ok(())
        })
    }

    /// Como [`MessageLoop::spawn`], pero si `setup` falla no se entra en el bucle y el error llega a quien
    /// llama: así no queda un bucle vivo sin su icono.
    pub fn spawn_fallible(
        setup: impl FnOnce() -> io::Result<()> + Send + 'static,
    ) -> io::Result<MessageLoop> {
        Self::spawn_fallible_with_wait(LOOP_WAIT, setup)
    }

    /// Como [`MessageLoop::spawn_fallible`], con el plazo de espera a `setup` elegido por quien llama.
    pub fn spawn_fallible_with_wait(
        wait: Duration,
        setup: impl FnOnce() -> io::Result<()> + Send + 'static,
    ) -> io::Result<MessageLoop> {
        let (tx, rx) = mpsc::channel::<io::Result<u32>>();
        // «Me rendí»: si el hilo llega tarde, ni ejecuta `setup` ni deja nada vivo (un icono huérfano).
        let cancelled = Arc::new(AtomicBool::new(false));
        let late = Arc::clone(&cancelled);
        let thread = thread::Builder::new()
            .name("tray-loop".to_owned())
            .spawn(move || run_loop(&tx, &late, setup))?;
        match rx.recv_timeout(wait) {
            Ok(Ok(thread_id)) => Ok(MessageLoop { thread_id, thread }),
            Ok(Err(setup_err)) => Err(setup_err),
            // El hilo murió antes de dar su id: su error es el que importa.
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(join_error(thread.join())),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                cancelled.store(true, Ordering::Release);
                Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "el hilo de la bandeja no arrancó",
                ))
            }
        }
    }

    /// Manda `WM_QUIT` al hilo y espera a que acabe, con plazo; si no acaba, `Err`.
    pub fn stop(self) -> io::Result<()> {
        // SAFETY: `PostThreadMessageW` no toca memoria del proceso; el id es el de nuestro hilo y, si ya
        // acabó, la llamada falla sin más.
        let posted = unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, 0, 0) };
        let post_err = (posted == 0).then(io::Error::last_os_error);
        let deadline = Instant::now() + LOOP_WAIT;
        while !self.thread.is_finished() {
            if Instant::now() >= deadline {
                return Err(post_err.unwrap_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::TimedOut,
                        "el hilo de la bandeja no acabó a tiempo",
                    )
                }));
            }
            sleep(POLL_EVERY);
        }
        join_error_or_ok(self.thread.join())
    }
}

type Joined = Result<io::Result<()>, Box<dyn std::any::Any + Send>>;

fn join_error_or_ok(joined: Joined) -> io::Result<()> {
    match joined {
        Ok(result) => result,
        Err(_) => Err(io::Error::other(
            "el hilo de la bandeja terminó con un pánico",
        )),
    }
}

fn join_error(joined: Joined) -> io::Error {
    match join_error_or_ok(joined) {
        Err(e) => e,
        Ok(()) => io::Error::other("el hilo de la bandeja terminó antes de arrancar"),
    }
}

/// El cuerpo del hilo: fuerza su cola de mensajes, ejecuta `setup`, avisa del id y reparte mensajes. El id
/// se avisa después de `setup`: si este falla, `spawn_fallible` recibe el error en vez del id.
fn run_loop(
    id_tx: &mpsc::Sender<io::Result<u32>>,
    cancelled: &AtomicBool,
    setup: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    let mut msg = MSG::default();
    // SAFETY: `msg` es un `MSG` válido y vivo; un filtro de un solo mensaje (`WM_USER`) con `PM_NOREMOVE`
    // no quita nada: solo crea la cola del hilo, para que el `PostThreadMessageW` de `stop` no se pierda.
    unsafe { PeekMessageW(&mut msg, null_mut(), WM_USER, WM_USER, PM_NOREMOVE) };
    if cancelled.load(Ordering::Acquire) {
        return Err(io::Error::other(
            "spawn se rindió antes de que arrancara el hilo",
        ));
    }
    if let Err(e) = setup() {
        // `io::Error` no es `Clone`: una copia para quien espera y el original para el hilo.
        let reported = io::Error::new(e.kind(), e.to_string());
        // Si `spawn` ya se rindió, nadie lee la copia; el error sigue saliendo por el hilo.
        let _unread = id_tx.send(Err(reported));
        return Err(e);
    }
    // SAFETY: sin argumentos ni punteros.
    let thread_id = unsafe { GetCurrentThreadId() };
    if cancelled.load(Ordering::Acquire) || id_tx.send(Ok(thread_id)).is_err() {
        // `spawn` ya se rindió: nadie va a parar este bucle. Al volver, lo que `setup` dejó en el hilo
        // (el icono) se suelta con él.
        return Err(io::Error::other("nadie espera al hilo de la bandeja"));
    }
    loop {
        // SAFETY: `msg` es válido y vivo; ventana nula = los mensajes de todo el hilo.
        let got = unsafe { GetMessageW(&mut msg, null_mut(), 0, 0) };
        match got {
            // `WM_QUIT`.
            0 => return Ok(()),
            -1 => {
                let e = io::Error::other(format!("GetMessageW: {}", io::Error::last_os_error()));
                // El error solo llega a quien llame a `stop`; mientras, el hilo (bandeja o vigilante) ya
                // está muerto y nadie lo sabría (#116).
                tracing::error!(error = %e, "el bucle de mensajes se paró: la bandeja o el vigilante ya no responden");
                return Err(e);
            }
            _ => {
                // SAFETY: `msg` lo acaba de rellenar `GetMessageW`. Lo que devuelve es solo informativo.
                unsafe { TranslateMessage(&msg) };
                // SAFETY: igual que arriba; reparte el mensaje a la ventana oculta de la bandeja.
                unsafe { DispatchMessageW(&msg) };
            }
        }
    }
}

/// Muestra un *toast* con `xml` (de `toast_xml`) a nombre de `aumid`. Todo error es `Err` que empieza por
/// `show_toast:` y nombra el paso (`LoadXml`, `CreateToastNotifierWithId`, `Show`…); nunca un pánico.
pub fn show_toast(aumid: &str, xml: &str) -> io::Result<()> {
    // WinRT necesita COM iniciado en el hilo; el guardián se declara antes que los objetos, que se
    // sueltan primero.
    let _com = ComGuard::init().map_err(|e| io::Error::other(format!("show_toast: {e}")))?;
    let doc = XmlDocument::new().map_err(|e| com_err("show_toast: XmlDocument", e))?;
    doc.LoadXml(&HSTRING::from(xml))
        .map_err(|e| com_err("show_toast: LoadXml", e))?;
    let toast = ToastNotification::CreateToastNotification(&doc)
        .map_err(|e| com_err("show_toast: CreateToastNotification", e))?;
    let notifier = ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(aumid))
        .map_err(|e| com_err("show_toast: CreateToastNotifierWithId", e))?;
    notifier
        .Show(&toast)
        .map_err(|e| com_err("show_toast: Show", e))
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::let_underscore_must_use)] // en pruebas, un fallo de preparación aborta
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc;
    use std::thread::{self, ThreadId};
    use std::time::{Duration, Instant};

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, HWND, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{
        OpenThread, THREAD_SYNCHRONIZE, WaitForSingleObject,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::SetTimer;

    use super::*;

    const AUMID: &str = "io.github.andresdvst.Dayana";
    const TOAST: &str = "<toast><visual><binding template=\"ToastGeneric\"><text>Dayana</text><text>Prueba de W-08b</text></binding></visual></toast>";
    const TICKED_WAIT: Duration = Duration::from_secs(5);

    static TICKED: AtomicBool = AtomicBool::new(false);

    extern "system" fn on_tick(_hwnd: HWND, _msg: u32, _id: usize, _time: u32) {
        TICKED.store(true, Ordering::SeqCst);
    }

    fn started(setup: impl FnOnce() + Send + 'static) -> MessageLoop {
        match MessageLoop::spawn(setup) {
            Ok(l) => l,
            Err(err) => panic!("MessageLoop::spawn debía crear el hilo: {err}"),
        }
    }

    #[test]
    fn setup_runs_on_the_loop_thread_and_stop_returns_quickly() {
        let (tx, rx) = mpsc::channel::<ThreadId>();
        let looped = started(move || {
            let _ = tx.send(thread::current().id());
        });
        let loop_thread = rx.recv_timeout(TICKED_WAIT);
        assert!(loop_thread.is_ok(), "setup no corrió");
        assert_ne!(loop_thread.ok(), Some(thread::current().id()));
        let t0 = Instant::now();
        let stopped = looped.stop();
        assert!(stopped.is_ok(), "stop: {stopped:?}");
        assert!(
            t0.elapsed() < Duration::from_secs(5),
            "stop tardó {:?}",
            t0.elapsed()
        );
    }

    /// Demuestra que el hilo está de verdad en `GetMessageW`/`DispatchMessageW`: un temporizador del hilo
    /// (sin ventana) solo llega a su función si el bucle reparte mensajes.
    #[test]
    fn loop_dispatches_messages() {
        TICKED.store(false, Ordering::SeqCst);
        let looped = started(|| {
            // SAFETY: `SetTimer` con ventana nula crea un temporizador del hilo; `on_tick` es una
            // `TIMERPROC` válida con la firma exacta y no usa nada del hilo que llama.
            let id = unsafe { SetTimer(std::ptr::null_mut(), 0, 10, Some(on_tick)) };
            assert_ne!(id, 0, "SetTimer");
        });
        let t0 = Instant::now();
        while !TICKED.load(Ordering::SeqCst) && t0.elapsed() < TICKED_WAIT {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(
            TICKED.load(Ordering::SeqCst),
            "el bucle no repartió WM_TIMER"
        );
        assert!(looped.stop().is_ok());
    }

    /// Si `setup` falla, `spawn_fallible` devuelve ese error y el hilo no entra en el bucle (sin bucle vivo
    /// y sin icono).
    #[test]
    fn a_failing_setup_is_reported_and_leaves_no_loop() {
        let (id_tx, id_rx) = mpsc::channel::<u32>();
        let err = MessageLoop::spawn_fallible(move || {
            // SAFETY: sin argumentos ni punteros.
            let _ = id_tx.send(unsafe { GetCurrentThreadId() });
            Err(io::Error::new(
                io::ErrorKind::NotFound,
                "sin icono de prueba",
            ))
        })
        .expect_err("un setup fallido no deja bucle");
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
        assert!(err.to_string().contains("sin icono de prueba"), "{err}");
        let id = id_rx.recv_timeout(TICKED_WAIT).expect("setup no corrió");
        assert!(thread_is_gone(id), "el hilo siguió vivo tras el fallo");
    }

    /// ¿Ya no existe el hilo `id`? Un hilo con bucle (o vivo) acepta el `WM_QUIT`; uno que acabó, no.
    fn thread_is_gone(id: u32) -> bool {
        let deadline = Instant::now() + TICKED_WAIT;
        while Instant::now() < deadline {
            // SAFETY: `PostThreadMessageW` no toca memoria; con un hilo ya terminado solo falla.
            if unsafe { PostThreadMessageW(id, WM_QUIT, 0, 0) } == 0 {
                return true;
            }
            thread::sleep(Duration::from_millis(10));
        }
        false
    }

    /// Asa de espera al hilo `id`, que debe seguir vivo al abrirla: una vez acabado, `OpenThread` falla
    /// y el id podría ser de otro hilo.
    fn open_thread(id: u32) -> HANDLE {
        // SAFETY: `OpenThread` solo pide un asa de espera al hilo `id`, que sigue vivo (bloqueado en `setup`).
        let handle = unsafe { OpenThread(THREAD_SYNCHRONIZE, 0, id) };
        assert!(
            !handle.is_null(),
            "OpenThread: {}",
            io::Error::last_os_error()
        );
        handle
    }

    /// ¿Acaba por sí solo el hilo de `handle` (id `id`), sin que nadie le mande `WM_QUIT`? Un hilo metido
    /// en el bucle de mensajes nunca acaba así; `thread_is_gone` no los distingue, porque su propio
    /// `WM_QUIT` lo saca. Cierra el asa en todas las rutas.
    fn exits_by_itself(handle: HANDLE, id: u32) -> bool {
        // SAFETY: `handle` es un asa válida con `SYNCHRONIZE`; solo se espera.
        let waited = unsafe { WaitForSingleObject(handle, 5_000) };
        if waited != WAIT_OBJECT_0 {
            // Sigue vivo (en el bucle, y es nuestro): se le manda `WM_QUIT` para no dejarlo colgado.
            // SAFETY: `PostThreadMessageW` no toca memoria; el asa abierta evita que `id` sea de otro hilo.
            unsafe { PostThreadMessageW(id, WM_QUIT, 0, 0) };
        }
        // SAFETY: el asa es nuestra y no se vuelve a usar.
        unsafe { CloseHandle(handle) };
        waited == WAIT_OBJECT_0
    }

    /// Un `setup` más lento que el plazo: `spawn` se rinde con `TimedOut` y el hilo tardío acaba sin
    /// entrar en el bucle (sin él, quedaría un bucle vivo con su icono y nadie que lo pare).
    /// Sin relojes justos: `setup` no acaba hasta que la prueba lo suelta, ya rendido `spawn`. Si con la
    /// máquina cargada el hilo ni arrancó dentro del plazo, `setup` no corre (caso de
    /// `a_cancelled_loop_does_not_run_setup`) y se reintenta.
    #[test]
    fn a_setup_slower_than_the_wait_times_out_and_leaves_no_loop() {
        for _attempt in 0..5 {
            let (id_tx, id_rx) = mpsc::channel::<u32>();
            let (release_tx, release_rx) = mpsc::channel::<()>();
            let err =
                MessageLoop::spawn_fallible_with_wait(Duration::from_millis(500), move || {
                    // SAFETY: sin argumentos ni punteros.
                    let _ = id_tx.send(unsafe { GetCurrentThreadId() });
                    let _ = release_rx.recv_timeout(TICKED_WAIT);
                    Ok(())
                })
                .expect_err("setup tarda más que el plazo");
            assert_eq!(err.kind(), io::ErrorKind::TimedOut);
            // `Disconnected`: el hilo llegó tarde, vio `cancelled` y soltó `setup` sin ejecutarlo.
            let Ok(id) = id_rx.recv_timeout(TICKED_WAIT) else {
                continue;
            };
            // El asa se abre con el hilo aún vivo, bloqueado en `setup`; solo entonces se le suelta.
            let handle = open_thread(id);
            let _ = release_tx.send(());
            assert!(
                exits_by_itself(handle, id),
                "el hilo tardío entró en el bucle (no acabó sin un WM_QUIT)"
            );
            return;
        }
        panic!("setup no llegó a correr en 5 intentos");
    }

    /// Si `spawn` ya se rindió cuando el hilo arranca, `setup` no llega a ejecutarse.
    #[test]
    fn a_cancelled_loop_does_not_run_setup() {
        let (tx, _rx) = mpsc::channel::<io::Result<u32>>();
        let cancelled = AtomicBool::new(true);
        let ran = AtomicBool::new(false);
        let out = run_loop(&tx, &cancelled, || {
            ran.store(true, Ordering::SeqCst);
            Ok(())
        });
        assert!(out.is_err());
        assert!(!ran.load(Ordering::SeqCst), "setup corrió tras rendirse");
    }

    /// Un XML roto nunca da pánico ni `Ok`; el error dice de dónde viene (en Wine, aunque no haya WinRT).
    #[test]
    fn broken_xml_is_an_error_naming_show_toast() {
        let err = show_toast(AUMID, "<toast><visual>").expect_err("un XML roto no se muestra");
        let msg = err.to_string();
        assert!(msg.starts_with("show_toast"), "{msg}");
    }

    #[test]
    #[ignore = "necesita WinRT y el AUMID registrado a mano (HKCU\\Software\\Classes\\AppUserModelId); se comprueba en el PC (#39)"]
    fn show_toast_shows_a_valid_toast() {
        show_toast(AUMID, TOAST).expect("show_toast");
    }

    #[test]
    #[ignore = "necesita WinRT; se comprueba en el PC (#39)"]
    fn show_toast_rejects_broken_xml_at_load_xml() {
        let err = show_toast(AUMID, "<toast><visual>").expect_err("XML roto");
        assert!(err.to_string().contains("LoadXml"), "{err}");
    }
}
