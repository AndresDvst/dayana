//! W-10a, tanda B1 (#43, RF-06.2, RF-06.3, ADR-64): lo que decide la isla de Windows, sin nada de Windows
//! para probarlo en Linux. La ventana Slint (`ui_island`) solo pinta lo que sale de aquí.

use crate::{Connector, Link, LinkError};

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

/// Lo que se pinta con el último `State` recibido (`None` si todavía no llegó ninguno). Un valor que no
/// es de esta versión se pinta como el reposo: nunca lleva texto de fuera.
pub fn island_view(state: Option<&str>) -> IslandView {
    // RED: todavía no consulta `ui_text::state_view`.
    let _ = state;
    IslandView {
        label: String::new(),
        accessible_name: String::new(),
    }
}

/// Atiende los eventos del demonio hasta que la tubería se cierra o falla, y devuelve ese error: con él
/// la isla termina y el proceso sale. `State` y `Accent` llegan a `on_update`; lo demás no es de la isla.
pub fn run_events(link: &mut dyn Link, on_update: impl FnMut(IslandUpdate)) -> LinkError {
    // RED: todavía no lee ningún evento.
    let _ = (link, on_update);
    LinkError::NonceUnavailable
}

/// Pulsar la isla: pide al demonio abrir la ventana (`open_window`, sin rol). Si falla, devuelve el error
/// para que quien llama lo registre; la isla sigue viva y la siguiente pulsación lo reintenta.
pub fn open_main_window(connector: &dyn Connector) -> Result<(), LinkError> {
    // RED: todavía no abre nada.
    let _ = connector;
    Ok(())
}
