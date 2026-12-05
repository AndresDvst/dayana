//! W-10a, tanda B1 (#43, ADR-63, ADR-64): la ventana Slint de la isla. Solo existe en Windows.
//!
//! Pinta la etiqueta del estado y, al pulsarla, pide abrir la ventana normal. Lo que se decide está en
//! [`crate::island`]; aquí solo la ventana, sus estilos de Win32 y su sitio en la pantalla.

use std::io;
use std::num::NonZeroIsize;
use std::rc::Rc;
use std::time::Duration;

use dayana_common::island::{IslandPosition, Size, island_origin};
use dayana_win32::window_style;
use slint::winit_030::WinitWindowAccessor;
use slint::winit_030::winit::platform::windows::{WindowAttributesExtWindows, WindowExtWindows};
use slint::{ComponentHandle, PlatformError, Timer, Weak};

use crate::ui::{UiError, hwnd_of};
use crate::{
    Connector, IslandUpdate, IslandView, Link, island_view, open_main_window, run_events,
    work_area_rect,
};

/// El código de Slint va dentro de un módulo privado para no exponer sus tipos generados.
mod view {
    slint::slint! {
        #[style = "fluent"]
        #[edition = "1.19"]
        import { Button } from "std-widgets.slint";

        export component IslandWindow inherits Window {
            title: "Dayana";
            no-frame: true;
            always-on-top: true;
            // Tamaño fijo: un cambio de etiqueta no cambia las restricciones de la ventana.
            width: 240px;
            height: 40px;

            in property <string> label;
            in property <string> name;
            callback activated();

            // La isla nunca tiene el foco: se pulsa con el ratón o con la acción por defecto de UIA.
            Button {
                width: 100%;
                height: 100%;
                text: root.label;
                accessible-label: root.name;
                clicked => { root.activated(); }
            }
        }
    }
}

use view::IslandWindow;

/// Cada cuánto se intenta aplicar los estilos mientras no hay HWND, y cuántas veces.
const SETTLE_DELAY: Duration = Duration::from_millis(25);
const SETTLE_TRIES: u32 = 80;

/// Elige el *backend* winit de Slint con la ventana creada SIN activarse (`with_active(false)`, que en
/// Windows muestra con `SW_SHOWNOACTIVATE`) y sin botón en la barra de tareas: la isla no roba el foco al
/// arrancar ni al mostrarse (RF-06.2). Hay que llamarla antes de crear cualquier ventana. Usa la *feature*
/// `unstable-winit-030` de `slint` (fuera de semver: por eso la versión va fijada con `=`).
pub fn select_no_focus_backend() -> Result<(), UiError> {
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .with_winit_window_attributes_hook(|attributes| {
            attributes.with_active(false).with_skip_taskbar(true)
        })
        .select()
        .map_err(UiError::from)
}

/// Muestra la isla y corre hasta que el demonio cierra la tubería. `connector` abre la ventana normal al
/// pulsar la isla.
pub fn run_island(link: Box<dyn Link>, connector: Rc<dyn Connector>) -> Result<(), UiError> {
    // Sin asa para otro hilo no llegaría ningún estado: mejor salir que dejar una isla muerta.
    let reader = link.reader().ok_or_else(|| {
        UiError::from(PlatformError::Other(
            "no se pudo esperar a Dayana en segundo plano".to_owned(),
        ))
    })?;
    let window = IslandWindow::new()?;
    paint(&window, &island_view(None));
    window.on_activated(move || {
        // shortcut: se llama en el hilo de la interfaz y con la tubería ocupada puede congelar la isla
        // unos segundos; pasarlo a otro hilo cuando la isla tenga animaciones (B2).
        if let Err(e) = open_main_window(&*connector) {
            crate::diag!("dayana-win-ui: no se pudo abrir la ventana ({e})");
        }
    });
    spawn_reader(reader, window.as_weak())?;
    window.show()?;
    // winit crea la ventana de verdad cuando arranca el bucle: el HWND aún no existe aquí.
    settle_when_ready(window.as_weak(), SETTLE_TRIES);
    slint::run_event_loop()?;
    window.hide()?;
    Ok(())
}

fn paint(window: &IslandWindow, view: &IslandView) {
    window.set_label(view.label.as_str().into());
    window.set_name(view.accessible_name.as_str().into());
}

/// El hilo que espera al demonio. Cuando la tubería se cierra o falla, sale del bucle de la interfaz y
/// con él termina el proceso.
fn spawn_reader(
    mut reader: Box<dyn Link + Send>,
    window: Weak<IslandWindow>,
) -> Result<(), UiError> {
    std::thread::Builder::new()
        .name("dayana-eventos".to_owned())
        .spawn(move || {
            let error = run_events(&mut *reader, |update| match update {
                IslandUpdate::State(view) => {
                    let delivered = window.upgrade_in_event_loop(move |window| {
                        paint(&window, &view);
                        // Se reaplica tras cada cambio, por si winit reescribió los estilos.
                        settle_when_ready(window.as_weak(), SETTLE_TRIES);
                    });
                    if let Err(e) = delivered {
                        crate::diag!("dayana-win-ui: no se pudo pintar el estado ({e})");
                    }
                }
                // El acento es de B2 (lo valida y lo pinta): hasta entonces se ignora.
                IslandUpdate::Accent(_) => {}
            });
            crate::diag!("dayana-win-ui: {error}; la isla se cierra");
            // El bucle de la interfaz aún no arranca cuando este hilo empieza, y `quit_event_loop`
            // desde fuera ignora un Exit de una generación anterior: hay que pedirlo DENTRO del bucle
            // o la isla quedaría viva y muda. Si ni eso se puede, no se deja viva.
            if let Err(e) = slint::invoke_from_event_loop(move || {
                if let Err(e) = slint::quit_event_loop() {
                    crate::diag!("dayana-win-ui: no se pudo cerrar la isla ({e})");
                }
            }) {
                crate::diag!("dayana-win-ui: no se pudo cerrar la isla ({e})");
                std::process::exit(1);
            }
        })
        .map(drop)
        .map_err(|e| {
            UiError::from(PlatformError::Other(format!(
                "no se pudo lanzar el hilo de eventos: {e}"
            )))
        })
}

/// Pone los estilos y el sitio de la isla en cuanto la ventana nativa existe. winit reescribe
/// `GWL_EXSTYLE` entero cuando cambia el estado de la ventana (mostrar, ocultar…): borra `NOACTIVATE` y
/// `TOOLWINDOW` y repone `APPWINDOW`. Por eso se llama después de mostrar y tras cada cambio.
fn settle_when_ready(window: Weak<IslandWindow>, tries_left: u32) {
    Timer::single_shot(SETTLE_DELAY, move || {
        let Some(strong) = window.upgrade() else {
            return;
        };
        match hwnd_of(strong.window()) {
            Some(hwnd) => {
                if let Err(e) = dock(hwnd) {
                    crate::diag!("dayana-win-ui: no se pudo preparar la isla ({e})");
                }
                // Quita el botón de la barra de tareas que Windows pudo crear al mostrarla con
                // `APPWINDOW`: cambiar el estilo de una ventana visible no siempre lo retira.
                strong
                    .window()
                    .with_winit_window(|native| native.set_skip_taskbar(true));
            }
            None if tries_left > 0 => settle_when_ready(window, tries_left - 1),
            None => crate::diag!("dayana-win-ui: sin HWND, la isla queda sin sus estilos"),
        }
    });
}

/// Los estilos de la isla y arriba al centro del monitor principal (la posición elegible es de W-10d).
fn dock(hwnd: NonZeroIsize) -> io::Result<()> {
    window_style::apply_island_styles(hwnd)?;
    let (left, top, right, bottom) = window_style::primary_work_area()?;
    let work_area = work_area_rect(left, top, right, bottom);
    let (left, top, right, bottom) = window_style::window_rect(hwnd)?;
    let size = Size {
        w: right - left,
        h: bottom - top,
    };
    let origin = island_origin(work_area, size, IslandPosition::Top);
    window_style::move_window(hwnd, origin.x, origin.y)
}
