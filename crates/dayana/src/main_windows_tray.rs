//! La bandeja y los *toasts* del demonio de Windows (W-08b, #39, ADR-64). La lógica pura (menú, XML,
//! avisos pendientes) vive en `dayana::tray`; aquí solo se cablea con `tray-icon` y `dayana-win32`.
//! RF-05: la bandeja abre la ventana, relanza la isla o silencia a Dayana (voz y avisos); nada más, y un
//! *toast* nunca aprueba nada.

use std::cell::RefCell;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use dayana::alerts::AlertStore;
use dayana::daemon::VoiceLink;
use dayana::island::IslandCommand;
use dayana::pipe_server::os::Shared;
use dayana::tray::{self, TrayAction};
use dayana_win32::notify::{MessageLoop, show_toast};
use dayana_win32::session_lock::{SessionLock, current_session_lock};
use tokio::sync::mpsc::{self, error::TrySendError};
use tokio_util::sync::CancellationToken;
use tray_icon::menu::{Menu, MenuEvent, MenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

/// Plazo de cada aviso (`current_session_lock` + `show_toast`). Si WinRT se cuelga, la cola no puede
/// quedarse parada para siempre: pasado el plazo se sigue con el siguiente.
const TOAST_TIMEOUT: Duration = Duration::from_secs(10);

/// Cuánto se espera a que la bandeja se cree en su hilo.
const TRAY_SETUP_WAIT: Duration = Duration::from_secs(30);

/// Id del recurso de icono que incrusta `build.rs`.
const ICON_RESOURCE: u16 = 1;

/// Lo que debe seguir vivo en el hilo del bucle: si se suelta el icono, desaparece de la bandeja. Los
/// destructores del hilo lo sueltan al acabar el bucle, en el mismo hilo que lo creó.
struct TrayParts {
    _tray: TrayIcon,
    mute_item: MenuItem,
}

thread_local! {
    static PARTS: RefCell<Option<TrayParts>> = const { RefCell::new(None) };
}

/// El bucle de la bandeja; al soltarlo se para, y así el icono no queda «fantasma» tras un Ctrl+C.
pub(crate) struct TrayLoop(Option<MessageLoop>);

impl Drop for TrayLoop {
    fn drop(&mut self) {
        if let Some(looped) = self.0.take() {
            // El manejador es global y guarda el estado del demonio: se suelta al parar.
            clear_menu_handler();
            if let Err(e) = looped.stop() {
                tracing::warn!(error = %e, "la bandeja no se cerró bien");
            }
        }
    }
}

fn clear_menu_handler() {
    MenuEvent::set_event_handler(None::<fn(MenuEvent)>);
}

/// Arranca la bandeja. Si no se puede (el hilo, el icono o el menú), el demonio sigue sin ella: no es
/// crítica, pero queda el aviso en el registro.
pub(crate) fn start(shared: Arc<Shared>, island: mpsc::Sender<IslandCommand>) -> TrayLoop {
    // Plazo largo: `setup` espera al Explorador, que en el arranque puede tardar más de los 5 s normales.
    match MessageLoop::spawn_fallible_with_wait(TRAY_SETUP_WAIT, move || build(shared, island)) {
        Ok(looped) => TrayLoop(Some(looped)),
        Err(e) => {
            // Si `setup` falló o se rindió por tiempo, el manejador global sigue con el `Arc<Shared>`.
            clear_menu_handler();
            tracing::warn!(error = %e, "no se pudo iniciar la bandeja");
            TrayLoop(None)
        }
    }
}

/// Corre en el hilo del bucle: los eventos del menú llegan a ese mismo hilo. Si falla, el bucle no arranca.
fn build(shared: Arc<Shared>, island: mpsc::Sender<IslandCommand>) -> io::Result<()> {
    // Puede arrancar ya silenciada: el texto del menú sale de la voz.
    let muted = *shared.voice.muted().borrow();
    MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
        on_event(&shared, &island, &event);
    }));
    create(muted).map_err(|e| {
        clear_menu_handler();
        io::Error::other(e)
    })
}

fn create(muted: bool) -> Result<(), String> {
    let icon = Icon::from_resource(ICON_RESOURCE, None).map_err(|e| format!("icono: {e}"))?;
    let [
        (open, open_text),
        (open_island, island_text),
        (mute, mute_text),
    ] = tray::menu(muted);
    let open_item = MenuItem::with_id(tray::action_id(open), open_text, true, None);
    let island_item = MenuItem::with_id(tray::action_id(open_island), island_text, true, None);
    let mute_item = MenuItem::with_id(tray::action_id(mute), mute_text, true, None);
    let menu = Menu::new();
    menu.append(&open_item).map_err(|e| format!("menú: {e}"))?;
    menu.append(&island_item)
        .map_err(|e| format!("menú: {e}"))?;
    menu.append(&mute_item).map_err(|e| format!("menú: {e}"))?;
    let tray = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_icon(icon)
        .with_tooltip("Dayana")
        .build()
        .map_err(|e| format!("icono de la bandeja: {e}"))?;
    PARTS.with_borrow_mut(|parts| {
        *parts = Some(TrayParts {
            _tray: tray,
            mute_item,
        });
    });
    Ok(())
}

fn on_event(shared: &Shared, island: &mpsc::Sender<IslandCommand>, event: &MenuEvent) {
    match tray::action_from_id(event.id().as_ref()) {
        Some(TrayAction::OpenWindow) => {
            if let Err(e) = shared.launcher.open(&shared.nonces) {
                tracing::warn!(error = %e, "la bandeja no pudo abrir la ventana");
            }
        }
        // Sin esperar: la bandeja no se bloquea si el supervisor está ocupado o ya terminó.
        Some(TrayAction::OpenIsland) => {
            match island.try_send(IslandCommand::Open) {
                Ok(()) => {}
                // Hay órdenes sin atender: se descarta esta pulsación.
                Err(TrySendError::Full(_)) => {
                    tracing::warn!("la bandeja descartó «Abrir isla»: el supervisor está ocupado");
                }
                // El supervisor ya no existe: «Abrir isla» no volverá a funcionar hasta reiniciar Dayana.
                // shortcut: solo se registra; reiniciar el supervisor o avisar al usuario, cuando haga falta.
                Err(TrySendError::Closed(_)) => {
                    tracing::error!(
                        "el supervisor de la isla terminó: «Abrir isla» no funcionará hasta reiniciar Dayana"
                    );
                }
            }
        }
        Some(TrayAction::ToggleMute) => {
            // Solo escribe este hilo: leer y escribir no se pisa. Lo leen la voz y los *toasts*.
            let now = !*shared.voice.muted().borrow();
            shared.voice.set_muted(now);
            PARTS.with_borrow(|parts| {
                if let Some(parts) = parts {
                    parts.mute_item.set_text(tray::menu(now)[2].1);
                }
            });
        }
        None => tracing::debug!("id de menú de la bandeja desconocido"),
    }
}

/// Cómo acabó un aviso.
#[derive(Debug, PartialEq, Eq)]
enum ToastOutcome {
    Shown,
    Failed,
    Aborted,
    TimedOut,
    Shutdown,
}

/// ¿Está la sesión desbloqueada con seguridad? `Some(false)` solo si lo está; `Some(true)` bloqueada y
/// `None` si no se sabe (`Unknown` o error): `toast_text` trata las dos últimas como bloqueada (ADR-64).
fn alert_lock(lock: io::Result<SessionLock>) -> Option<bool> {
    match lock {
        Ok(SessionLock::Unlocked) => Some(false),
        Ok(SessionLock::Locked) => Some(true),
        Ok(SessionLock::Unknown) => None,
        Err(e) => {
            tracing::warn!(error = %e, "no se pudo saber si la sesión está bloqueada");
            None
        }
    }
}

/// Muestra un *toast* por cada aviso nuevo hasta que se cierra el demonio. Con la sesión bloqueada (o si
/// no se puede saber) no sale el texto del aviso. Un fallo se registra sin el texto y se sigue.
pub(crate) async fn run_toasts(
    alerts: Arc<AlertStore>,
    voice: Arc<VoiceLink>,
    shutdown: CancellationToken,
) {
    // Quien nos lanza descarta el `JoinHandle` de esta tarea; el de la que trabaja se vigila aquí, para que
    // un pánico quede en el registro y no en silencio.
    let worker = tokio::spawn(toast_loop(alerts, voice, shutdown));
    match worker.await {
        Ok(()) => {}
        // Un cierre normal cancela la tarea: no es un fallo.
        Err(e) if e.is_cancelled() => {}
        Err(e) if e.is_panic() => {
            tracing::error!("la tarea de avisos murió por un pánico: ya no saldrán avisos");
        }
        Err(e) => tracing::error!(error = %e, "la tarea de avisos acabó mal: ya no saldrán avisos"),
    }
}

async fn toast_loop(alerts: Arc<AlertStore>, voice: Arc<VoiceLink>, shutdown: CancellationToken) {
    let muted = voice.muted();
    let mut rows = alerts.watch();
    // shortcut: el cursor avanza antes de mostrar el aviso, así que si vence el plazo o el demonio se cierra
    // en medio, ese aviso no se reintenta; se mejora si se ve que se pierden avisos que importan.
    let mut last_shown = 0;
    loop {
        let fresh: Vec<(u64, String)> = {
            let current = rows.borrow_and_update();
            let (shown, last) = tray::pending_toasts(&current, last_shown, *muted.borrow());
            last_shown = last;
            shown.into_iter().map(|a| (a.id, a.text.clone())).collect()
        };
        for (id, text) in fresh {
            let job = move || {
                // Si no se puede saber, `toast_text` lo trata como bloqueada (falla cerrado).
                let locked = alert_lock(current_session_lock());
                show_toast(
                    tray::AUMID,
                    &tray::toast_xml(&tray::toast_text(locked, &text)),
                )
            };
            if show_with_deadline(id, &shutdown, TOAST_TIMEOUT, job).await == ToastOutcome::Shutdown
            {
                return;
            }
        }
        tokio::select! {
            () = shutdown.cancelled() => return,
            changed = rows.changed() => {
                if changed.is_err() {
                    return;
                }
            }
        }
    }
}

/// Un aviso con plazo; también atiende al cierre del demonio, para que no espere hasta `limit`.
async fn show_with_deadline(
    id: u64,
    shutdown: &CancellationToken,
    limit: Duration,
    job: impl FnOnce() -> io::Result<()> + Send + 'static,
) -> ToastOutcome {
    // `show_toast` espera a WinRT: fuera del hilo del runtime, que es de un solo hilo.
    // shortcut: al vencer el plazo el hilo bloqueado no se puede matar y queda ocupado hasta que WinRT
    // vuelva; se revisa si se observa que se acumulan.
    let task = tokio::task::spawn_blocking(job);
    tokio::select! {
        () = shutdown.cancelled() => ToastOutcome::Shutdown,
        done = tokio::time::timeout(limit, task) => match done {
            Ok(Ok(Ok(()))) => ToastOutcome::Shown,
            Ok(Ok(Err(e))) => {
                tracing::warn!(id, error = %e, "no se pudo mostrar el aviso");
                ToastOutcome::Failed
            }
            Ok(Err(e)) => {
                tracing::warn!(id, error = %e, "la tarea del aviso falló");
                ToastOutcome::Aborted
            }
            Err(_) => {
                tracing::warn!(id, "el aviso no terminó a tiempo; se sigue con el siguiente");
                ToastOutcome::TimedOut
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMIT: Duration = Duration::from_millis(50);
    const SLOW: Duration = Duration::from_millis(400);

    #[test]
    fn only_a_known_unlocked_session_shows_the_alert_text() {
        assert_eq!(alert_lock(Ok(SessionLock::Unlocked)), Some(false));
        assert_eq!(alert_lock(Ok(SessionLock::Locked)), Some(true));
        // Falla cerrado: lo que no se sabe no enseña el texto.
        assert_eq!(alert_lock(Ok(SessionLock::Unknown)), None);
        assert_eq!(alert_lock(Err(io::Error::other("WTS"))), None);
        for lock in [Some(true), None] {
            assert_eq!(tray::toast_text(lock, "secreto"), "Dayana tiene un aviso");
        }
    }

    #[tokio::test]
    async fn a_quick_job_is_shown_and_its_failure_is_reported() {
        let shutdown = CancellationToken::new();
        let ok = show_with_deadline(1, &shutdown, SLOW, || Ok(())).await;
        assert_eq!(ok, ToastOutcome::Shown);
        let failed = show_with_deadline(2, &shutdown, SLOW, || Err(io::Error::other("x"))).await;
        assert_eq!(failed, ToastOutcome::Failed);
        let panicked = show_with_deadline(3, &shutdown, SLOW, || panic!("prueba")).await;
        assert_eq!(panicked, ToastOutcome::Aborted);
    }

    #[tokio::test]
    async fn a_slow_job_times_out_and_the_queue_goes_on() {
        let shutdown = CancellationToken::new();
        let out = show_with_deadline(1, &shutdown, LIMIT, || {
            std::thread::sleep(SLOW);
            Ok(())
        })
        .await;
        assert_eq!(out, ToastOutcome::TimedOut);
    }

    /// El cierre del demonio no espera al plazo (10 s en producción).
    #[tokio::test]
    async fn shutdown_does_not_wait_for_the_deadline() {
        let shutdown = CancellationToken::new();
        shutdown.cancel();
        let t0 = std::time::Instant::now();
        let out = show_with_deadline(1, &shutdown, Duration::from_secs(10), || {
            std::thread::sleep(SLOW);
            Ok(())
        })
        .await;
        assert_eq!(out, ToastOutcome::Shutdown);
        assert!(t0.elapsed() < Duration::from_secs(5), "{:?}", t0.elapsed());
    }

    /// PC: un texto hostil que `toast_xml` deja pasar tiene que aceptarlo el `LoadXml` real, y salir el
    /// aviso. Sale un aviso en pantalla.
    #[test]
    #[ignore = "PC real: muestra un aviso y necesita el AUMID registrado por el instalador (#91)"]
    fn a_hostile_text_is_accepted_by_the_real_load_xml() {
        let hostile = "a<b>&\"'\u{0}\u{1b}\u{FFFE}\u{FFFF}</text><actions/>🎉";
        let shown = show_toast(tray::AUMID, &tray::toast_xml(hostile));
        assert!(shown.is_ok(), "{shown:?}");
    }

    /// PC: con la sesión bloqueada de verdad (lanzado con `schtasks /IT` y bloqueando con Win+L), el aviso no
    /// enseña el texto. No hay que dejar la sesión bloqueada más de unos segundos.
    #[test]
    #[ignore = "PC real: hay que bloquear la sesión mientras corre (#91)"]
    fn a_locked_session_hides_the_alert_text() {
        std::thread::sleep(Duration::from_secs(15));
        let locked = alert_lock(current_session_lock());
        assert_eq!(locked, Some(true));
        assert_eq!(tray::toast_text(locked, "secreto"), "Dayana tiene un aviso");
    }
}
