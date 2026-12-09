//! La bandeja y los *toasts* del demonio de Windows (W-08b, #39, ADR-64). La lógica pura (menú, XML,
//! avisos pendientes) vive en `dayana::tray`; aquí solo se cablea con `tray-icon` y `dayana-win32`.
//! RF-05: la bandeja abre la ventana, relanza la isla o silencia a Dayana (voz y avisos); nada más, y un
//! *toast* nunca aprueba nada.

use std::cell::RefCell;
use std::sync::Arc;
use std::time::Duration;

use dayana::alerts::AlertStore;
use dayana::daemon::VoiceLink;
use dayana::island::IslandCommand;
use dayana::pipe_server::os::Shared;
use dayana::tray::{self, TrayAction};
use dayana_win32::notify::{MessageLoop, session_locked, show_toast};
use tokio::sync::mpsc::{self, error::TrySendError};
use tokio_util::sync::CancellationToken;
use tray_icon::menu::{Menu, MenuEvent, MenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

/// Plazo de cada aviso (`session_locked` + `show_toast`). Si WinRT se cuelga, la cola no puede
/// quedarse parada para siempre: pasado el plazo se sigue con el siguiente.
const TOAST_TIMEOUT: Duration = Duration::from_secs(10);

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
        if let Some(looped) = self.0.take()
            && let Err(e) = looped.stop()
        {
            tracing::warn!(error = %e, "la bandeja no se cerró bien");
        }
    }
}

/// Arranca la bandeja. Si no se puede, el demonio sigue sin ella: no es crítica.
pub(crate) fn start(shared: Arc<Shared>, island: mpsc::Sender<IslandCommand>) -> TrayLoop {
    match MessageLoop::spawn(move || build(shared, island)) {
        Ok(looped) => TrayLoop(Some(looped)),
        Err(e) => {
            tracing::warn!(error = %e, "no se pudo iniciar el hilo de la bandeja");
            TrayLoop(None)
        }
    }
}

/// Corre en el hilo del bucle: los eventos del menú llegan a ese mismo hilo.
fn build(shared: Arc<Shared>, island: mpsc::Sender<IslandCommand>) {
    // Puede arrancar ya silenciada: el texto del menú sale de la voz.
    let muted = *shared.voice.muted().borrow();
    MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
        on_event(&shared, &island, &event);
    }));
    if let Err(e) = create(muted) {
        tracing::warn!(error = %e, "no se pudo crear la bandeja");
    }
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

/// Muestra un *toast* por cada aviso nuevo hasta que se cierra el demonio. Con la sesión bloqueada (o si
/// no se puede saber) no sale el texto del aviso. Un fallo se registra sin el texto y se sigue.
pub(crate) async fn run_toasts(
    alerts: Arc<AlertStore>,
    voice: Arc<VoiceLink>,
    shutdown: CancellationToken,
) {
    let muted = voice.muted();
    let mut rows = alerts.watch();
    let mut last_shown = 0;
    loop {
        let fresh: Vec<String> = {
            let current = rows.borrow_and_update();
            let (shown, last) = tray::pending_toasts(&current, last_shown, *muted.borrow());
            last_shown = last;
            shown.into_iter().map(|a| a.text.clone()).collect()
        };
        for text in fresh {
            // `show_toast` espera a WinRT: fuera del hilo del runtime, que es de un solo hilo.
            // shortcut: al vencer el plazo el hilo bloqueado no se puede matar y queda ocupado hasta que
            // WinRT vuelva; se revisa si se observa que se acumulan.
            let task = tokio::task::spawn_blocking(move || {
                // Si no se puede saber, `toast_text` lo trata como bloqueada (falla cerrado).
                let locked = session_locked()
                    .inspect_err(|e| {
                        tracing::warn!(error = %e, "no se pudo saber si la sesión está bloqueada");
                    })
                    .ok();
                show_toast(
                    tray::AUMID,
                    &tray::toast_xml(&tray::toast_text(locked, &text)),
                )
            });
            match tokio::time::timeout(TOAST_TIMEOUT, task).await {
                Ok(Ok(Ok(()))) => {}
                Ok(Ok(Err(e))) => tracing::warn!(error = %e, "no se pudo mostrar el aviso"),
                Ok(Err(e)) => tracing::warn!(error = %e, "la tarea del aviso falló"),
                Err(_) => tracing::warn!("el aviso no terminó a tiempo; se sigue con el siguiente"),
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
