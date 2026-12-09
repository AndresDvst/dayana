//! W-10a, tanda B1 (#43, RF-06.2, RF-06.3, ADR-64): lo que decide la isla de Windows, sin nada de Windows
//! para probarlo en Linux. La ventana Slint (`ui_island`) solo pinta lo que sale de aquí.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::{Connector, Event, Link, LinkError};
use dayana_common::accent::{Accent, Rgb, VIOLET};
use dayana_common::character::character_color;
use dayana_common::dbus_api::ApprovalWire;
use dayana_common::island::{IslandPosition, Rect, Size, island_origin};
use dayana_common::pipe::MeetProp;
use dayana_common::ui_text::{OPEN_WINDOW_HINT, state_view};

/// Lo que se pinta en la isla: la etiqueta y el nombre accesible (RNF-04, como `island.js`), más el
/// estado cuando es conocido (`None` si no llegó ninguno: nunca lleva texto de fuera). Un estado
/// recibido pero desconocido se pinta como el reposo y se guarda como `"idle"`. Así la isla sabe qué
/// postura del personaje pintar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IslandView {
    pub label: String,
    pub accessible_name: String,
    pub state: Option<String>,
}

/// Lo que cambia en la isla cuando llega algo del demonio.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IslandUpdate {
    /// Un `State` ya traducido a lo que se pinta.
    State(IslandView),
    /// El acento tal como llegó; B2 lo valida y lo pinta.
    Accent(String),
    /// El borde junto al que va la isla (W-10d, RF-06.12), ya validado.
    Position(IslandPosition),
    /// La aprobación pendiente, o `None` si no hay ninguna (W-10a C1).
    Approval(Option<ApprovalWire>),
    /// La contestación a una llamada: el `id` que devolvió `approve`, `reject` o `send_text` (W-10a C1).
    Reply {
        id: u64,
        ok: bool,
        error: Option<String>,
    },
    /// En qué está Meet (W-12a, RF-06.5).
    Meet(MeetProp),
}

/// La forma de la isla según tenga o no una tarjeta de aprobación (RF-05.11, RF-06.2, ADR-64).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IslandShape {
    /// Tamaño en píxeles lógicos.
    pub size: Size,
    /// Sin `WS_EX_NOACTIVATE`: solo con tarjeta, para que se pueda pulsar de verdad en ella.
    pub activatable: bool,
    /// Si pulsar el cuerpo (o su acción por defecto de UIA) abre la ventana.
    pub body_responds: bool,
}

/// La columna de la isla en reposo junto a `left` y `right`: 40 px de ancho; el alto da para el
/// personaje (18 px) y el botón compacto de Meet (28 px) con sus márgenes (RF-06.12, #150).
const COLUMN: Size = Size { w: 40, h: 120 };
/// La píldora de arriba y abajo.
const PILL: Size = Size { w: 240, h: 40 };
/// La tarjeta, ancha y alta para título, texto con desplazamiento y botones; igual en los cuatro bordes.
const CARD: Size = Size { w: 440, h: 400 };

/// Si la isla es una columna en reposo en ese borde (RF-06.12, #150).
#[must_use]
pub fn is_vertical(position: IslandPosition) -> bool {
    matches!(position, IslandPosition::Left | IslandPosition::Right)
}

/// La forma sin tarjeta: la píldora arriba y abajo, y la columna a los lados; con tarjeta, la misma
/// horizontal en los cuatro bordes, porque el texto no se recorta nunca.
pub fn island_shape(card: bool, position: IslandPosition) -> IslandShape {
    let size = match (card, is_vertical(position)) {
        (true, _) => CARD,
        (false, true) => COLUMN,
        (false, false) => PILL,
    };
    IslandShape {
        size,
        activatable: card,
        body_responds: !card,
    }
}

/// La etiqueta de reposo: «Dayana» es el estado `idle`, y es también lo que se pinta cuando no hay
/// estado o cuando el que llegó no es de esta versión.
fn resting_label() -> String {
    state_view("idle").label
}

/// Lo que se pinta con el último `State` recibido (`None` si todavía no llegó ninguno). Un valor que no
/// es de esta versión se pinta como el reposo: la etiqueta y el estado son los de `idle`, y nunca lleva
/// texto de fuera.
pub fn island_view(state: Option<&str>) -> IslandView {
    let known = state.map(state_view).filter(|view| !view.unknown);
    let label = known.map(|view| view.label).unwrap_or_else(resting_label);
    IslandView {
        accessible_name: format!("{label}. {OPEN_WINDOW_HINT}"),
        label,
        // Un estado recibido pero desconocido se pinta como el reposo (`idle`); sin ningún estado
        // sigue `None`.
        state: state.map(|s| {
            if state_view(s).unknown {
                "idle".to_owned()
            } else {
                s.to_owned()
            }
        }),
    }
}

/// El área de trabajo del monitor principal como `Rect` de `dayana_common`. Puro para poder probarlo sin
/// Windows: `(left, top, right, bottom)` son las cuatro esquinas tal como las da Win32.
pub fn work_area_rect(left: i32, top: i32, right: i32, bottom: i32) -> Rect {
    Rect {
        x: left,
        y: top,
        w: right - left,
        h: bottom - top,
    }
}

/// Coloca la isla en el borde `position` del área de trabajo: pide a `move_to` (`SetWindowPos`) el
/// origen de [`island_origin`]. `work_area` y `window` son `(left, top, right, bottom)`, como las da
/// Win32; de la ventana solo cuenta el tamaño.
pub fn place(
    work_area: (i32, i32, i32, i32),
    window: (i32, i32, i32, i32),
    position: IslandPosition,
    move_to: impl FnOnce(i32, i32) -> io::Result<()>,
) -> io::Result<()> {
    let (left, top, right, bottom) = work_area;
    let size = Size {
        w: window.2 - window.0,
        h: window.3 - window.1,
    };
    let origin = island_origin(work_area_rect(left, top, right, bottom), size, position);
    move_to(origin.x, origin.y)
}

/// Atiende los eventos del demonio hasta que la tubería se cierra o falla, y devuelve ese error: con él
/// la isla termina y el proceso sale. `State`, `Accent`, `IslandPosition`, `Approval`, `Reply` y `Meet`
/// llegan a `on_update`; los mensajes no son de la isla.
pub fn run_events(link: &mut dyn Link, mut on_update: impl FnMut(IslandUpdate)) -> LinkError {
    loop {
        match link.next_event() {
            Ok(Event::State(state)) => on_update(IslandUpdate::State(island_view(Some(&state)))),
            Ok(Event::Accent(accent)) => on_update(IslandUpdate::Accent(accent)),
            Ok(Event::IslandPosition(text)) => {
                // CC-03, valor por defecto justificado (RF-06.12): un valor desconocido es `top`.
                let position = IslandPosition::parse(&text).unwrap_or_else(|| {
                    crate::diag!("dayana-win-ui: posición de la isla desconocida; va arriba");
                    IslandPosition::default()
                });
                on_update(IslandUpdate::Position(position));
            }
            Ok(Event::Approval(approval)) => on_update(IslandUpdate::Approval(approval)),
            Ok(Event::Reply { id, ok, error }) => on_update(IslandUpdate::Reply { id, ok, error }),
            // Los mensajes no son de la isla: se ignoran sin terminar el bucle.
            Ok(Event::Message { .. }) => {}
            Ok(Event::Meet(meet)) => on_update(IslandUpdate::Meet(meet)),
            Err(error) => return error,
        }
    }
}

/// Pulsar la isla: pide al demonio abrir la ventana (`open_window`, sin rol). Si falla, devuelve el error
/// para que quien llama lo registre; la isla sigue viva y la siguiente pulsación lo reintenta.
pub fn open_main_window(connector: &dyn Connector) -> Result<(), LinkError> {
    connector.open_window()
}

/// [`open_main_window`] en otro hilo: la tubería puede tardar segundos, y el hilo de la interfaz tiene
/// los *hooks* de entrada de la tarjeta, así que bloquearlo retrasaría la entrada de todo el sistema.
/// Con una petición en curso (`busy`), las siguientes se ignoran.
pub fn open_main_window_detached(
    connector: &Arc<dyn Connector + Send + Sync>,
    busy: &Arc<AtomicBool>,
) -> io::Result<()> {
    if busy.swap(true, Ordering::SeqCst) {
        return Ok(());
    }
    let (connector, done) = (Arc::clone(connector), Arc::clone(busy));
    std::thread::Builder::new()
        .name("dayana-abrir".to_owned())
        .spawn(move || {
            if let Err(e) = open_main_window(&*connector) {
                crate::diag!("dayana-win-ui: no se pudo abrir la ventana ({e})");
            }
            done.store(false, Ordering::SeqCst);
        })
        .map(drop)
        .inspect_err(|_| busy.store(false, Ordering::SeqCst))
}

/// El color con el que se tintan las capas de estado (`*-symbolic.svg`) del personaje: el acento del
/// estado `state` resuelto con el acento configurado; `system` es el de Windows (`system`, W-11b). Un
/// acento ausente o inválido, o `system` sin él, da el violeta de Dayana.
pub fn tint(state: Option<&str>, accent: Option<&str>, system: Option<Rgb>) -> Rgb {
    let accent = accent
        .and_then(Accent::parse)
        .unwrap_or(Accent::Color(VIOLET));
    // CC-03, `unwrap_or` justificado: `character_color` sale de `to_hex` o de `STATE_COLORS`, siempre
    // `#RRGGBB`, así que el parseo no puede fallar.
    Rgb::parse_hex(&character_color(state, accent.resolve(system))).unwrap_or(VIOLET)
}
