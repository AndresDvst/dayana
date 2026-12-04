//! W-10a, tanda B1 (#43, RF-06.2, RF-06.3, ADR-64): lo que decide la isla de Windows, sin nada de Windows
//! para probarlo en Linux. La ventana Slint (`ui_island`) solo pinta lo que sale de aquí.

use crate::{Connector, Event, Link, LinkError};
use dayana_common::ui_text::{OPEN_WINDOW_HINT, state_view};

/// Lo que se pinta en la isla: la etiqueta y el nombre accesible (RNF-04, como `island.js`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IslandView {
    pub label: String,
    pub accessible_name: String,
}

/// Lo que cambia en la isla cuando llega algo del demonio.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IslandUpdate {
    /// Un `State` ya traducido a lo que se pinta.
    State(IslandView),
    /// El acento tal como llegó; B2 lo valida y lo pinta.
    Accent(String),
}

/// La etiqueta de reposo: «Dayana» es el estado `idle`, y es también lo que se pinta cuando no hay
/// estado o cuando el que llegó no es de esta versión.
fn resting_label() -> String {
    state_view("idle").label
}

/// Lo que se pinta con el último `State` recibido (`None` si todavía no llegó ninguno). Un valor que no
/// es de esta versión se pinta como el reposo: nunca lleva texto de fuera.
pub fn island_view(state: Option<&str>) -> IslandView {
    let known = state.map(state_view).filter(|view| !view.unknown);
    let label = known.map(|view| view.label).unwrap_or_else(resting_label);
    IslandView {
        accessible_name: format!("{label}. {OPEN_WINDOW_HINT}"),
        label,
    }
}

/// Atiende los eventos del demonio hasta que la tubería se cierra o falla, y devuelve ese error: con él
/// la isla termina y el proceso sale. `State` y `Accent` llegan a `on_update`; lo demás no es de la isla.
pub fn run_events(link: &mut dyn Link, mut on_update: impl FnMut(IslandUpdate)) -> LinkError {
    loop {
        match link.next_event() {
            Ok(Event::State(state)) => on_update(IslandUpdate::State(island_view(Some(&state)))),
            Ok(Event::Accent(accent)) => on_update(IslandUpdate::Accent(accent)),
            // Mensajes y respuestas no son de la isla: se ignoran sin terminar el bucle.
            Ok(Event::Message { .. } | Event::Reply { .. } | Event::Approval(_)) => {}
            Err(error) => return error,
        }
    }
}

/// Pulsar la isla: pide al demonio abrir la ventana (`open_window`, sin rol). Si falla, devuelve el error
/// para que quien llama lo registre; la isla sigue viva y la siguiente pulsación lo reintenta.
pub fn open_main_window(connector: &dyn Connector) -> Result<(), LinkError> {
    connector.open_window()
}
