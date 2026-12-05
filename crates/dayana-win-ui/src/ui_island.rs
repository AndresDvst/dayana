//! W-10a, tanda B1 (#43, ADR-63, ADR-64): la ventana Slint de la isla. Solo existe en Windows.
//!
//! Pinta el personaje y la etiqueta del estado y, al pulsarla, pide abrir la ventana normal. Lo que se
//! decide está en [`crate::island`] y [`crate::character`]; aquí solo la ventana, sus temporizadores,
//! sus estilos de Win32 y su sitio en la pantalla.

use std::cell::RefCell;
use std::io;
use std::num::NonZeroIsize;
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use dayana_common::island::{IslandPosition, Size, island_origin};
use dayana_win32::window_style;
use slint::winit_030::WinitWindowAccessor;
use slint::winit_030::winit::platform::windows::{WindowAttributesExtWindows, WindowExtWindows};
use slint::{
    ComponentHandle, Image, Model, ModelRc, PlatformError, Timer, TimerMode, VecModel, Weak,
};

use crate::character::{
    Layer, blink_delay_ms, blink_random, layers, restarts, rotated_svg, sprite, timers,
};
use crate::ui::{UiError, hwnd_of};
use crate::{
    Connector, IslandUpdate, IslandView, Link, island_view, open_main_window, run_events, tint,
    work_area_rect,
};

/// El código de Slint va dentro de un módulo privado para no exponer sus tipos generados.
mod view {
    slint::slint! {
        #[edition = "1.19"]

        // Una capa del personaje ya colocada dentro de su caja de 18 px.
        export struct LayerItem {
            source: image,
            tinted: bool,
            x: length,
            y: length,
            w: length,
            h: length,
            opacity: float,
        }

        export component IslandWindow inherits Window {
            title: "Dayana";
            no-frame: true;
            always-on-top: true;
            // Tamaño fijo: un cambio de etiqueta no cambia las restricciones de la ventana.
            width: 240px;
            height: 40px;
            background: #000;

            in property <string> label;
            in property <string> name;
            in property <color> tint;
            in property <[LayerItem]> layers;
            callback activated();
            // Del hilo de eventos al de la interfaz, que es donde viven los temporizadores.
            callback state-changed(string);
            callback accent-changed(string);

            // La isla nunca tiene el foco: se pulsa con el ratón o con la acción por defecto de UIA.
            Rectangle {
                accessible-role: button;
                accessible-label: root.name;
                accessible-action-default => { root.activated(); }

                HorizontalLayout {
                    alignment: center;
                    spacing: 8px;
                    padding-left: 12px;
                    padding-right: 12px;

                    VerticalLayout {
                        alignment: center;
                        Rectangle {
                            width: 18px;
                            height: 18px;
                            for item in root.layers: Image {
                                x: item.x;
                                y: item.y;
                                width: item.w;
                                height: item.h;
                                source: item.source;
                                image-fit: fill;
                                // `transparent` deja los colores del SVG.
                                colorize: item.tinted ? root.tint : transparent;
                                opacity: item.opacity;
                                // Defensa: el renderizador por software hace `unimplemented!` si un SVG sale sin área.
                                visible: item.w >= 1px && item.h >= 1px;
                                accessible-role: none;
                            }
                        }
                    }

                    Text {
                        text: root.label;
                        color: white;
                        font-size: 13px;
                        font-weight: 500;
                        vertical-alignment: center;
                        overflow: elide;
                        accessible-role: none;
                    }
                }

                TouchArea {
                    clicked => { root.activated(); }
                }
            }
        }
    }
}

use view::{IslandWindow, LayerItem};

/// El lado de la caja del personaje, en píxeles lógicos (los 18 px de la píldora, ADR-46).
const CHARACTER_SIDE: f32 = 18.0;
/// Unos 30 fotogramas por segundo, solo mientras algo se mueve (CC-01).
const FRAME_EVERY: Duration = Duration::from_millis(33);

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
    Stage::attach(&window);
    window.on_activated(move || {
        // shortcut: se llama en el hilo de la interfaz y con la tubería ocupada puede congelar la isla
        // y sus animaciones unos segundos; pasarlo a otro hilo si se nota en el PC.
        if let Err(e) = open_main_window(&*connector) {
            eprintln!("dayana-win-ui: no se pudo abrir la ventana ({e})");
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

/// El personaje en el hilo de la interfaz: qué capas se ven y los temporizadores que las mueven. Sin
/// movimiento no queda ningún temporizador en marcha salvo el disparo del siguiente parpadeo.
struct Stage {
    window: Weak<IslandWindow>,
    items: Rc<VecModel<LayerItem>>,
    scene: RefCell<Scene>,
    frames: Timer,
    blink: Timer,
}

struct Scene {
    state: Option<String>,
    accent: Option<String>,
    animate: bool,
    /// Las capas del estado con su imagen sin girar, en el orden de `items`.
    layers: Vec<(Layer, Image)>,
    since: Instant,
    blink_since: Option<Instant>,
}

impl Stage {
    /// Pinta el personaje sin estado y engancha los avisos de la ventana, que se queda con él.
    fn attach(window: &IslandWindow) {
        let stage = Rc::new(Stage {
            window: window.as_weak(),
            items: Rc::new(VecModel::default()),
            scene: RefCell::new(Scene {
                state: None,
                accent: None,
                animate: animations(),
                layers: Vec::new(),
                since: Instant::now(),
                blink_since: None,
            }),
            frames: Timer::default(),
            blink: Timer::default(),
        });
        window.set_layers(ModelRc::from(stage.items.clone()));
        stage.enter();
        let on_state = stage.clone();
        window.on_state_changed(move |state| {
            let state = Some(state.to_string()).filter(|s| !s.is_empty());
            let animate = animations();
            {
                let mut scene = on_state.scene.borrow_mut();
                if !restarts(
                    (scene.state.as_deref(), scene.animate),
                    (state.as_deref(), animate),
                ) {
                    return;
                }
                scene.state = state;
                scene.animate = animate;
            }
            on_state.enter();
        });
        window.on_accent_changed(move |accent| {
            stage.scene.borrow_mut().accent = Some(accent.to_string());
            stage.paint_tint();
        });
    }

    /// Entra en el estado de la escena: carga sus imágenes, pinta el primer fotograma y arma lo que
    /// haga falta para moverlo.
    fn enter(self: &Rc<Self>) {
        self.frames.stop();
        self.blink.stop();
        let blinks = {
            let mut scene = self.scene.borrow_mut();
            scene.since = Instant::now();
            scene.blink_since = None;
            scene.layers = layers(scene.state.as_deref())
                .into_iter()
                .filter_map(|layer| load_svg(layer.key, layer.svg).map(|image| (layer, image)))
                .collect();
            let blank: Vec<LayerItem> = scene.layers.iter().map(|_| LayerItem::default()).collect();
            self.items.set_vec(blank);
            timers(scene.state.as_deref(), scene.animate, 0, None).blink
        };
        self.paint_tint();
        if self.render() {
            self.run_frames();
        }
        if blinks {
            self.arm_blink();
        }
    }

    fn paint_tint(&self) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let scene = self.scene.borrow();
        let color = tint(scene.state.as_deref(), scene.accent.as_deref());
        window.set_tint(slint::Color::from_rgb_u8(color.r, color.g, color.b));
    }

    /// Pinta el instante actual y dice si hacen falta más fotogramas.
    fn render(&self) -> bool {
        let scene = self.scene.borrow();
        let state = scene.state.as_deref();
        let t = elapsed_ms(scene.since);
        let blink_t = scene.blink_since.map(elapsed_ms);
        for (row, (layer, upright)) in scene.layers.iter().enumerate() {
            let at = sprite(state, layer.key, t, blink_t, scene.animate, CHARACTER_SIDE);
            let turned = (at.angle != 0.0)
                .then(|| rotated_svg(layer.svg, at.angle))
                .flatten()
                .and_then(|svg| load_svg(layer.key, &svg));
            self.items.set_row_data(
                row,
                LayerItem {
                    source: turned.unwrap_or_else(|| upright.clone()),
                    tinted: layer.tinted,
                    x: at.x,
                    y: at.y,
                    w: at.w,
                    h: at.h,
                    opacity: at.opacity,
                },
            );
        }
        timers(state, scene.animate, t, blink_t).frames
    }

    fn run_frames(self: &Rc<Self>) {
        let stage = Rc::downgrade(self);
        self.frames
            .start(TimerMode::Repeated, FRAME_EVERY, move || {
                if let Some(stage) = stage.upgrade()
                    && !stage.render()
                {
                    stage.frames.stop();
                }
            });
    }

    /// Un único disparo: al saltar parpadea y arma el siguiente.
    fn arm_blink(self: &Rc<Self>) {
        // Un reloj anterior a 1970 sirve igual: solo se buscan nanosegundos que varíen.
        let nanos = match SystemTime::now().duration_since(UNIX_EPOCH) {
            Ok(since) => since.subsec_nanos(),
            Err(before) => before.duration().subsec_nanos(),
        };
        let delay = Duration::from_millis(blink_delay_ms(blink_random(nanos)).into());
        let stage = Rc::downgrade(self);
        self.blink.start(TimerMode::SingleShot, delay, move || {
            if let Some(stage) = stage.upgrade() {
                stage.scene.borrow_mut().blink_since = Some(Instant::now());
                stage.run_frames();
                stage.arm_blink();
            }
        });
    }
}

/// Si Windows tiene las animaciones activadas; si no se puede saber, el personaje se queda quieto.
fn animations() -> bool {
    window_style::animations_enabled().unwrap_or_else(|e| {
        eprintln!("dayana-win-ui: no se sabe si hay animaciones, la isla queda quieta ({e})");
        false
    })
}

fn load_svg(key: &str, svg: &str) -> Option<Image> {
    Image::load_from_svg_data(svg.as_bytes())
        .inspect_err(|e| eprintln!("dayana-win-ui: no se pudo leer la capa {key} ({e})"))
        .ok()
}

/// Milisegundos desde `since`; satura a los 49 días en el mismo estado.
fn elapsed_ms(since: Instant) -> u32 {
    u32::try_from(since.elapsed().as_millis()).unwrap_or(u32::MAX)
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
                        // Vacío = sin estado: `island_view` solo deja pasar estados conocidos.
                        window.invoke_state_changed(view.state.unwrap_or_default().into());
                        // Se reaplica tras cada cambio, por si winit reescribió los estilos.
                        settle_when_ready(window.as_weak(), SETTLE_TRIES);
                    });
                    if let Err(e) = delivered {
                        eprintln!("dayana-win-ui: no se pudo pintar el estado ({e})");
                    }
                }
                IslandUpdate::Accent(accent) => {
                    let delivered = window.upgrade_in_event_loop(move |window| {
                        window.invoke_accent_changed(accent.into());
                    });
                    if let Err(e) = delivered {
                        eprintln!("dayana-win-ui: no se pudo pintar el acento ({e})");
                    }
                }
                // W-10a C4
                IslandUpdate::Approval(_) => {}
                // W-10a C4
                IslandUpdate::Reply { .. } => {}
            });
            eprintln!("dayana-win-ui: {error}; la isla se cierra");
            // El bucle de la interfaz aún no arranca cuando este hilo empieza, y `quit_event_loop`
            // desde fuera ignora un Exit de una generación anterior: hay que pedirlo DENTRO del bucle
            // o la isla quedaría viva y muda. Si ni eso se puede, no se deja viva.
            if let Err(e) = slint::invoke_from_event_loop(move || {
                if let Err(e) = slint::quit_event_loop() {
                    eprintln!("dayana-win-ui: no se pudo cerrar la isla ({e})");
                }
            }) {
                eprintln!("dayana-win-ui: no se pudo cerrar la isla ({e})");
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
                    eprintln!("dayana-win-ui: no se pudo preparar la isla ({e})");
                }
                // Quita el botón de la barra de tareas que Windows pudo crear al mostrarla con
                // `APPWINDOW`: cambiar el estilo de una ventana visible no siempre lo retira.
                strong
                    .window()
                    .with_winit_window(|native| native.set_skip_taskbar(true));
            }
            None if tries_left > 0 => settle_when_ready(window, tries_left - 1),
            None => eprintln!("dayana-win-ui: sin HWND, la isla queda sin sus estilos"),
        }
    });
}

/// Los estilos de la isla y arriba al centro del monitor principal (la posición elegible es de W-10d).
fn dock(hwnd: NonZeroIsize) -> io::Result<()> {
    window_style::apply_island_styles(hwnd, false)?;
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
