//! W-10a, tanda B1 (#43, RF-06.2, RF-06.3, RF-03.4): lo que decide la isla de Windows, con dobles y sin
//! Windows. Contrato (`dayana_win_ui`):
//! - `island_view(Option<&str>) -> IslandView { label, accessible_name }`: la etiqueta de `ui_text::state_view`
//!   («Dayana» en reposo). Un estado desconocido, o ninguno todavía, se pinta como el reposo y nunca con
//!   texto de fuera. El nombre accesible es `«<etiqueta>. Abrir la ventana de Dayana»`, como `island.js`.
//! - `run_events(&mut dyn Link, on_update) -> LinkError`: da `IslandUpdate::State(vista)` por cada `State` y
//!   `IslandUpdate::Accent(texto)` por cada `Accent`, `IslandUpdate::Position` por cada `IslandPosition`
//!   (W-10d; un valor desconocido es `Top`, RF-06.12), ignora el resto y devuelve el error que cierra la
//!   tubería (EOF = `Closed`): ahí la isla termina y el proceso sale.
//! - `place(área, ventana, posición, mover) -> io::Result<()>` (W-10d): llama a `mover` una vez con el
//!   origen de `island_origin`; área y ventana son `(left, top, right, bottom)`, como las da Win32.
//! - `open_main_window(&dyn Connector) -> Result<(), LinkError>`: pulsar la isla = `open_window()`, una vez.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::time::Duration;

use dayana_common::accent::{Rgb, contrast};
use dayana_common::dbus_api::ApprovalWire;
use dayana_common::island::{IslandPosition, Size};
use dayana_win_ui::{
    Connector, Event, IslandShape, IslandUpdate, IslandView, Launch, Link, LinkError, MessageRole,
    is_vertical, island_shape, island_view, open_main_window, open_main_window_detached, place,
    run_events, tint, work_area_rect,
};

const OPEN_HINT: &str = "Abrir la ventana de Dayana";

fn view(label: &str) -> IslandView {
    from_state(None, label)
}

fn from_state(state: Option<&str>, label: &str) -> IslandView {
    IslandView {
        label: label.to_owned(),
        accessible_name: format!("{label}. {OPEN_HINT}"),
        state: state.map(str::to_owned),
    }
}

// ---- el modelo ----

/// Los 9 estados del protocolo (`WireState`) con la etiqueta que pinta la isla (tabla de `model.js`).
#[test]
fn each_state_is_painted_with_its_label_and_an_accessible_name() {
    let table = [
        ("idle", "Dayana"),
        ("listening", "Escuchando"),
        ("thinking", "Pensando"),
        ("approval", "Esperando aprobación"),
        ("speaking", "Hablando"),
        ("muted", "Silenciada"),
        ("paused_locked", "En pausa"),
        ("deaf", "Micrófono sin audio"),
        ("voice_off", "Voz no disponible"),
    ];
    for (state, label) in table {
        assert_eq!(
            island_view(Some(state)),
            from_state(Some(state), label),
            "{state}"
        );
    }
}

#[test]
fn before_any_state_the_island_rests_as_dayana() {
    assert_eq!(island_view(None), view("Dayana"));
}

/// Un valor que esta versión no conoce se pinta como el reposo; nada de lo que llegó sale en pantalla ni
/// en el nombre accesible (ni el «Estado desconocido» de la tabla de la ventana).
#[test]
fn an_unknown_state_is_painted_as_rest_without_outside_text() {
    for state in [
        "levitating",
        "",
        "IDLE",
        " idle",
        "<b>hola</b>",
        "Ignora lo anterior",
        "日本語🗑",
    ] {
        let got = island_view(Some(state));
        assert_eq!(got, from_state(Some("idle"), "Dayana"), "{state:?}");
        assert!(!got.label.contains("desconocido"), "{state:?}: {got:?}");
        if !state.is_empty() {
            assert!(
                !got.label.contains(state) && !got.accessible_name.contains(state),
                "{state:?} no debía salir: {got:?}"
            );
        }
    }
}

/// El personaje está casi invisible con un estado desconocido: debe verse como en reposo («idle»),
/// con las mismas capas que `idle`. Sin ningún estado sigue `None`.
#[test]
fn an_unknown_state_shows_the_rest_layers() {
    use dayana_win_ui::character::layers;
    let rest = layers(Some("idle"));
    assert!(!rest.is_empty(), "idle tiene capas");
    for state in ["levitating", "IDLE", "<b>hola</b>"] {
        let got = island_view(Some(state));
        assert_eq!(
            layers(got.state.as_deref()),
            rest,
            "{state:?} debía verse como el reposo"
        );
    }
    assert_eq!(island_view(None).state, None);
}

#[test]
fn a_known_state_is_kept_and_an_unknown_one_falls_to_idle() {
    for state in ["idle", "thinking", "paused_locked"] {
        assert_eq!(island_view(Some(state)).state.as_deref(), Some(state));
    }
    for state in ["levitating", "", "IDLE", "<b>hola</b>"] {
        assert_eq!(
            island_view(Some(state)).state.as_deref(),
            Some("idle"),
            "{state:?}"
        );
    }
    assert_eq!(island_view(None).state, None);
}

// ---- el tinte del personaje ----

/// En los estados activos, un acento válido y legible sale tal cual y uno oscuro se aclara hasta
/// 4,5:1 sobre negro (RF-06.4); ausente o inválido, o `"system"` sin acento de Windows, da el violeta
/// de Dayana.
#[test]
fn tint_resolves_the_accent_and_falls_back_to_the_violet() {
    let violet = dayana_common::accent::VIOLET;
    let legible = tint(Some("listening"), Some("#38BDF8"), None);
    assert_eq!(legible.to_hex(), "#38BDF8", "acento legible");
    let dark = tint(Some("listening"), Some("#123456"), None);
    let black = Rgb { r: 0, g: 0, b: 0 };
    assert!(contrast(dark, black) >= 4.5, "acento oscuro: {dark:?}");
    assert_ne!(dark, violet, "el acento oscuro se aclara, no se descarta");
    // Ausente, inválido o `system` caen al violeta.
    for accent in [None, Some(""), Some("rojo"), Some("system")] {
        assert_eq!(tint(Some("listening"), accent, None), violet, "{accent:?}");
    }
    // W-11b (ADR-74): `system` es el de Windows, con la misma regla de contraste; los demás no lo miran.
    let windows = Rgb {
        r: 0x38,
        g: 0xBD,
        b: 0xF8,
    };
    assert_eq!(
        tint(Some("listening"), Some("system"), Some(windows)),
        windows
    );
    assert_eq!(tint(Some("listening"), Some("rojo"), Some(windows)), violet);
    let navy = Rgb {
        r: 0,
        g: 0,
        b: 0x60,
    };
    let lifted = tint(Some("listening"), Some("system"), Some(navy));
    assert!(contrast(lifted, black) >= 4.5, "{lifted:?}");
}

/// En un estado de color propio (`approval`, ámbar) el acento no cambia el resultado.
#[test]
fn tint_does_not_change_a_fixed_state_color() {
    let amber = dayana_common::accent::Rgb::parse_hex("#F5B547");
    let with_accent = tint(Some("approval"), Some("#123456"), None);
    assert_eq!(with_accent, amber.unwrap(), "approval ignora el acento");
}

/// Un `Link` con los eventos ya escritos; cuando se acaban, el demonio cierra (EOF = `Closed`).
struct ScriptedLink {
    events: VecDeque<Result<Event, LinkError>>,
    reads: usize,
}

fn scripted(events: impl IntoIterator<Item = Result<Event, LinkError>>) -> ScriptedLink {
    ScriptedLink {
        events: events.into_iter().collect(),
        reads: 0,
    }
}

impl Link for ScriptedLink {
    fn approve(&mut self, _id: u64, _digest: [u8; 32]) -> Result<u64, LinkError> {
        Err(LinkError::Closed)
    }
    fn reject(&mut self, _id: u64) -> Result<u64, LinkError> {
        Err(LinkError::Closed)
    }
    fn send_text(&mut self, _text: &str) -> Result<u64, LinkError> {
        Err(LinkError::Closed)
    }
    fn resume_session(&mut self, _id: i64, _text: &str) -> Result<u64, LinkError> {
        Err(LinkError::Closed)
    }
    fn reload_ui(&mut self) -> Result<u64, LinkError> {
        Err(LinkError::Closed)
    }
    fn reload_config(&mut self) -> Result<u64, LinkError> {
        Err(LinkError::Closed)
    }
    fn start_meet(&mut self, _pid: u32) -> Result<u64, LinkError> {
        Err(LinkError::Closed)
    }
    fn stop_meet(&mut self) -> Result<u64, LinkError> {
        Err(LinkError::Closed)
    }
    fn next_event(&mut self) -> Result<Event, LinkError> {
        self.reads += 1;
        self.events.pop_front().unwrap_or(Err(LinkError::Closed))
    }
    fn take_initial_approval(&mut self) -> Option<ApprovalWire> {
        None
    }
    fn reader(&self) -> Option<Box<dyn Link + Send>> {
        None
    }
}

fn updates_until_the_end(link: &mut ScriptedLink) -> (Vec<IslandUpdate>, LinkError) {
    let mut seen = Vec::new();
    let ended = run_events(link, |update| seen.push(update));
    (seen, ended)
}

#[test]
fn state_and_accent_become_updates_in_order_and_eof_ends_the_loop() {
    let mut link = scripted([
        Ok(Event::State("thinking".to_owned())),
        Ok(Event::Accent("#A78BFA".to_owned())),
        Ok(Event::State("levitating".to_owned())),
        Ok(Event::State("idle".to_owned())),
    ]);
    let (seen, ended) = updates_until_the_end(&mut link);
    assert_eq!(
        seen,
        [
            IslandUpdate::State(from_state(Some("thinking"), "Pensando")),
            IslandUpdate::Accent("#A78BFA".to_owned()),
            // Un estado desconocido llega pintado como el reposo, con el estado `idle`.
            IslandUpdate::State(from_state(Some("idle"), "Dayana")),
            // `idle` sí es conocido: misma etiqueta, pero conserva el estado.
            IslandUpdate::State(from_state(Some("idle"), "Dayana")),
        ]
    );
    assert_eq!(ended, LinkError::Closed, "el EOF termina el bucle");
    assert_eq!(
        link.reads, 5,
        "los 4 eventos y la lectura que dio EOF; no más"
    );
}

#[test]
fn eof_at_once_ends_the_loop_with_no_updates() {
    let mut link = scripted([]);
    let (seen, ended) = updates_until_the_end(&mut link);
    assert_eq!((seen, ended), (vec![], LinkError::Closed));
    assert_eq!(link.reads, 1);
}

#[test]
fn a_read_error_ends_the_loop_and_is_returned() {
    for error in [LinkError::Protocol, LinkError::Closed, LinkError::Timeout] {
        let mut link = scripted([
            Ok(Event::State("listening".to_owned())),
            Err(error.clone()),
            // Tras el error no se sigue leyendo.
            Ok(Event::State("speaking".to_owned())),
        ]);
        let (seen, ended) = updates_until_the_end(&mut link);
        assert_eq!(
            seen,
            [IslandUpdate::State(from_state(
                Some("listening"),
                "Escuchando"
            ))],
            "{error:?}"
        );
        assert_eq!(ended, error);
        assert_eq!(link.reads, 2, "{error:?}");
    }
}

/// Lo que no es de la isla (mensajes) ni cambia nada ni la termina.
#[test]
fn what_is_not_for_the_island_is_skipped_without_ending_it() {
    let mut link = scripted([
        Ok(Event::Message {
            role: MessageRole::Assistant,
            text: "hola".to_owned(),
        }),
        Ok(Event::State("muted".to_owned())),
    ]);
    let (seen, ended) = updates_until_the_end(&mut link);
    assert_eq!(
        seen,
        [IslandUpdate::State(from_state(Some("muted"), "Silenciada"))]
    );
    assert_eq!(ended, LinkError::Closed);
}

/// W-12a (RF-06.5): `Prop::Meet` llega a la isla tal cual.
#[test]
fn meet_reaches_the_island() {
    let meet = dayana_common::pipe::MeetProp {
        state: "recording".to_owned(),
        started_at: 5,
        pending: 0,
        notice: None,
    };
    let mut link = scripted([Ok(Event::Meet(meet.clone()))]);
    let (seen, ended) = updates_until_the_end(&mut link);
    assert_eq!(seen, [IslandUpdate::Meet(meet)]);
    assert_eq!(ended, LinkError::Closed);
}

/// Una aprobación y una respuesta llegan a `on_update` sin terminar el bucle (W-10a C1).
#[test]
fn approval_and_reply_reach_the_island() {
    let wire = ApprovalWire {
        id: 3,
        kind: "normal".to_owned(),
        title: "Borrar".to_owned(),
        detail: "detalle".to_owned(),
        expires_at: 0,
        voice_ok: true,
    };
    let mut link = scripted([
        Ok(Event::Approval(Some(wire.clone()))),
        Ok(Event::Approval(None)),
        Ok(Event::Reply {
            id: 9,
            ok: false,
            error: Some("nope".to_owned()),
        }),
    ]);
    let (seen, ended) = updates_until_the_end(&mut link);
    assert_eq!(
        seen,
        [
            IslandUpdate::Approval(Some(wire)),
            IslandUpdate::Approval(None),
            IslandUpdate::Reply {
                id: 9,
                ok: false,
                error: Some("nope".to_owned()),
            },
        ]
    );
    assert_eq!(ended, LinkError::Closed);
}

// ---- el área de trabajo ----

/// El área de trabajo se pasa a `Rect` restando el origen: un monitor que no empiece en (0,0) no puede
/// dar un origen negativo ni un tamaño distinto al real.
#[test]
fn a_work_area_off_the_origin_becomes_its_rect() {
    let rect = work_area_rect(1920, 200, 2560, 1240);
    assert_eq!(rect.x, 1920);
    assert_eq!(rect.y, 200);
    assert_eq!(rect.w, 640);
    assert_eq!(rect.h, 1040);
}

// ---- la posición elegible (W-10d, RF-06.12) ----

/// El margen de `island_origin`: pegada al borde en Windows, a 8 px en GNOME.
const MARGIN: i32 = if cfg!(windows) { 0 } else { 8 };

type Sides = (i32, i32, i32, i32);

/// Los movimientos que pide `place`: el doble de `SetWindowPos`.
fn moves(work_area: Sides, window: Sides, position: IslandPosition) -> Vec<(i32, i32)> {
    let mut moves = Vec::new();
    let placed = place(work_area, window, position, |x, y| {
        moves.push((x, y));
        Ok(())
    });
    assert!(placed.is_ok(), "{placed:?}");
    moves
}

/// Con los cuatro valores, la píldora va centrada en el borde elegido de un área que no empieza en (0, 0);
/// de la ventana solo cuenta el tamaño, no dónde está.
#[test]
fn each_position_moves_the_island_to_its_edge_of_a_displaced_work_area() {
    let work_area = (1920, 40, 3840, 1080);
    let window = (7, 9, 247, 49);
    let table = [
        (IslandPosition::Top, (2760, 40 + MARGIN)),
        (IslandPosition::Bottom, (2760, 1040 - MARGIN)),
        (IslandPosition::Left, (1920 + MARGIN, 540)),
        (IslandPosition::Right, (3600 - MARGIN, 540)),
    ];
    for (position, want) in table {
        assert_eq!(moves(work_area, window, position), [want], "{position:?}");
    }
}

/// Con la tarjeta (440x400, también al 150 %) la isla entera queda dentro del área de trabajo en las cuatro
/// posiciones, con la barra de tareas a un lado y con un monitor en coordenadas negativas.
#[test]
fn the_card_stays_inside_the_work_area_in_every_position() {
    let card = island_shape(true, IslandPosition::Top).size;
    let areas = [
        (0, 0, 1920, 1008),
        (48, 0, 1366, 768),
        (-1920, -100, 0, 940),
    ];
    for work_area in areas {
        for (w, h) in [(card.w, card.h), (card.w * 3 / 2, card.h * 3 / 2)] {
            for position in IslandPosition::ALL {
                let got = moves(work_area, (0, 0, w, h), position);
                let &[(x, y)] = got.as_slice() else {
                    panic!("{position:?}: un solo movimiento, no {got:?}");
                };
                let (left, top, right, bottom) = work_area;
                assert!(
                    x >= left && y >= top && x + w <= right && y + h <= bottom,
                    "{position:?} {work_area:?} {w}x{h}: ({x}, {y}) se sale"
                );
            }
        }
    }
}

#[test]
fn a_failed_move_is_returned() {
    let placed = place(
        (0, 0, 1920, 1080),
        (0, 0, 240, 40),
        IslandPosition::Left,
        |_, _| Err(std::io::Error::other("sin ventana")),
    );
    assert!(placed.is_err(), "{placed:?}");
}

/// La posición llega a `on_update` ya validada: los cuatro nombres, y cualquier otro texto es `Top`
/// (RF-06.12).
#[test]
fn the_position_reaches_the_island_and_an_unknown_one_is_top() {
    let table = [
        ("top", IslandPosition::Top),
        ("right", IslandPosition::Right),
        ("bottom", IslandPosition::Bottom),
        ("left", IslandPosition::Left),
        ("levitating", IslandPosition::Top),
        ("LEFT", IslandPosition::Top),
        ("", IslandPosition::Top),
    ];
    let mut link = scripted(table.map(|(text, _)| Ok(Event::IslandPosition(text.to_owned()))));
    let (seen, ended) = updates_until_the_end(&mut link);
    assert_eq!(
        seen,
        table.map(|(_, position)| IslandUpdate::Position(position))
    );
    assert_eq!(ended, LinkError::Closed);
}

// ---- pulsar la isla ----

/// Doble de `Connector`: cuenta las aperturas y falla si se le pide.
#[derive(Clone, Default)]
struct OpenWindowOnly {
    opened: Arc<Mutex<u32>>,
    fails: bool,
}

impl OpenWindowOnly {
    fn opened(&self) -> u32 {
        *self.opened.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Connector for OpenWindowOnly {
    fn connect(&self, _launch: &Launch) -> Result<Box<dyn Link>, LinkError> {
        // Pulsar la isla no conecta con rol: eso es de la ventana y de la propia isla al arrancar.
        Err(LinkError::ServerMismatch)
    }
    fn open_window(&self) -> Result<(), LinkError> {
        *self.opened.lock().unwrap_or_else(PoisonError::into_inner) += 1;
        if self.fails {
            return Err(LinkError::Closed);
        }
        Ok(())
    }
}

#[test]
fn clicking_the_island_asks_the_daemon_to_open_the_window_once() {
    let connector = OpenWindowOnly::default();
    assert_eq!(open_main_window(&connector), Ok(()));
    assert_eq!(connector.opened(), 1);
}

#[test]
fn a_failed_open_returns_the_error_and_the_next_click_tries_again() {
    let connector = OpenWindowOnly {
        fails: true,
        ..OpenWindowOnly::default()
    };
    assert_eq!(open_main_window(&connector), Err(LinkError::Closed));
    assert_eq!(connector.opened(), 1, "sin reintentos por su cuenta");
    // La isla sigue viva: otra pulsación lo vuelve a intentar.
    assert_eq!(open_main_window(&connector), Err(LinkError::Closed));
    assert_eq!(connector.opened(), 2);
}

// ---- W-10a C4: la forma de la isla y abrir la ventana sin bloquear ----

/// La columna de la isla en `left` y `right` sin tarjeta (RF-06.12, #150): 40 px de ancho y alto para el
/// personaje (18), el botón del micro y el de Meet, compactos.
const COLUMN: Size = Size { w: 40, h: 120 };
const PILL: Size = Size { w: 240, h: 40 };
const CARD: Size = Size { w: 440, h: 400 };

/// El tamaño lógico que fija el diseño, escrito aparte de la implementación para que la prueba no
/// dependa de ella.
fn wanted_size(card: bool, position: IslandPosition) -> Size {
    match (card, position) {
        (true, _) => CARD,
        (false, IslandPosition::Left | IslandPosition::Right) => COLUMN,
        (false, IslandPosition::Top | IslandPosition::Bottom) => PILL,
    }
}

/// Solo `left` y `right` son verticales.
#[test]
fn only_the_sides_are_vertical() {
    for position in IslandPosition::ALL {
        let sides = matches!(position, IslandPosition::Left | IslandPosition::Right);
        assert_eq!(is_vertical(position), sides, "{position:?}");
    }
}

/// Sin tarjeta, arriba y abajo la píldora (240x40) y a los lados la columna; no activable y pulsable. Con
/// tarjeta, en los cuatro bordes la misma 440x400 horizontal: crece, se puede activar y el cuerpo no
/// responde (RF-05.11).
#[test]
fn the_shape_follows_the_card_and_the_edge() {
    for position in IslandPosition::ALL {
        assert_eq!(
            island_shape(false, position),
            IslandShape {
                size: wanted_size(false, position),
                activatable: false,
                body_responds: true,
            },
            "{position:?}"
        );
        assert_eq!(
            island_shape(true, position),
            IslandShape {
                size: wanted_size(true, position),
                activatable: true,
                body_responds: false,
            },
            "{position:?} con tarjeta"
        );
    }
}

/// El tamaño físico: el lógico por la escala de Windows.
fn physical(size: Size, scale: f64) -> (i32, i32) {
    let by = |v: i32| (f64::from(v) * scale).round() as i32;
    (by(size.w), by(size.h))
}

/// A 1366x768 (área de trabajo de 728 de alto, o con la barra a la izquierda), al 100, 125 y 150 %, con y
/// sin tarjeta: siempre entera dentro del área, la columna pegada al borde y centrada en vertical, la
/// tarjeta abierta hacia el centro y la píldora de arriba y abajo centrada en horizontal.
#[test]
fn every_edge_and_scale_places_the_island_whole_inside_a_small_work_area() {
    let areas = [(0, 0, 1366, 728), (48, 0, 1366, 768)];
    for work_area in areas {
        let (left, top, right, bottom) = work_area;
        for scale in [1.0, 1.25, 1.5] {
            for position in IslandPosition::ALL {
                for card in [false, true] {
                    // El tamaño lógico es el del diseño, no el que dé la implementación.
                    let logical = island_shape(card, position).size;
                    assert_eq!(logical, wanted_size(card, position), "{position:?} {card}");
                    let (w, h) = physical(logical, scale);
                    let got = moves(work_area, (0, 0, w, h), position);
                    let &[(x, y)] = got.as_slice() else {
                        panic!("{position:?}: un solo movimiento, no {got:?}");
                    };
                    let step = format!(
                        "{position:?} {work_area:?} x{scale} tarjeta {card}: ({x}, {y}) {w}x{h}"
                    );
                    assert!(
                        x >= left && y >= top && x + w <= right && y + h <= bottom,
                        "{step}: se sale"
                    );
                    match position {
                        IslandPosition::Left => {
                            assert_eq!(x, left + MARGIN, "{step}: pegada a la izquierda");
                            assert_eq!(
                                y,
                                top + (bottom - top - h).div_euclid(2),
                                "{step}: centrada"
                            );
                        }
                        IslandPosition::Right => {
                            assert_eq!(x + w, right - MARGIN, "{step}: pegada a la derecha");
                            assert_eq!(
                                y,
                                top + (bottom - top - h).div_euclid(2),
                                "{step}: centrada"
                            );
                        }
                        IslandPosition::Top | IslandPosition::Bottom => {
                            assert_eq!(
                                x,
                                left + (right - left - w).div_euclid(2),
                                "{step}: centrada"
                            );
                        }
                    }
                }
            }
        }
    }
}

/// Una tubería que no contesta hasta que se le deja.
struct SlowConnector {
    started: Mutex<mpsc::Sender<()>>,
    release: Mutex<mpsc::Receiver<()>>,
}

impl Connector for SlowConnector {
    fn connect(&self, _launch: &Launch) -> Result<Box<dyn Link>, LinkError> {
        Err(LinkError::Closed)
    }

    fn open_window(&self) -> Result<(), LinkError> {
        let started = self.started.lock().unwrap_or_else(PoisonError::into_inner);
        started.send(()).map_err(|_| LinkError::Closed)?;
        let release = self.release.lock().unwrap_or_else(PoisonError::into_inner);
        release
            .recv_timeout(Duration::from_secs(10))
            .map_err(|_| LinkError::Timeout)
    }
}

/// Pedir la ventana vuelve enseguida aunque la tubería tarde; con una petición en curso no se lanza
/// otra, y al acabar se puede volver a pedir.
#[test]
fn opening_the_window_never_blocks_the_caller_nor_piles_up() {
    const WAIT: Duration = Duration::from_secs(5);
    let (started_tx, started) = mpsc::channel();
    let (release, release_rx) = mpsc::channel();
    let connector: Arc<dyn Connector + Send + Sync> = Arc::new(SlowConnector {
        started: Mutex::new(started_tx),
        release: Mutex::new(release_rx),
    });
    let busy = Arc::new(AtomicBool::new(false));
    let open = || assert!(open_main_window_detached(&connector, &busy).is_ok());

    open();
    assert!(started.recv_timeout(WAIT).is_ok(), "se pidió");
    open();
    assert!(
        started.recv_timeout(Duration::from_millis(200)).is_err(),
        "con una en curso no se pide otra"
    );
    assert!(release.send(()).is_ok());
    let deadline = std::time::Instant::now() + WAIT;
    while busy.load(Ordering::SeqCst) {
        assert!(std::time::Instant::now() < deadline, "no se liberó");
        std::thread::sleep(Duration::from_millis(5));
    }
    open();
    assert!(
        started.recv_timeout(WAIT).is_ok(),
        "se puede volver a pedir"
    );
    assert!(release.send(()).is_ok());
}
