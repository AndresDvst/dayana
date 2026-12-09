//! W-10a, tanda B1 (#43, ADR-63, ADR-64): la ventana Slint de la isla. Solo existe en Windows.
//!
//! Pinta el personaje y la etiqueta del estado y, al pulsarla, pide abrir la ventana normal. Con una
//! aprobación pendiente crece y enseña la tarjeta (W-10a C4, RF-05.11). Lo que se decide está en
//! [`crate::island`], [`crate::approval_state`] y [`crate::character`]; aquí solo la ventana, sus
//! temporizadores, sus estilos de Win32 y su sitio en la pantalla.

use std::cell::{Cell, RefCell};
use std::io;
use std::num::NonZeroIsize;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use dayana_common::dbus_api::ApprovalWire;
use dayana_common::island::IslandPosition;
use dayana_common::pipe::MeetProp;
use dayana_win32::notify::MessageLoop;
use dayana_win32::{window_list, window_style, work_area};
use slint::winit_030::winit::event::WindowEvent;
use slint::winit_030::winit::platform::windows::{WindowAttributesExtWindows, WindowExtWindows};
use slint::winit_030::{EventResult, WinitWindowAccessor};
use slint::{
    CloseRequestResponse, ComponentHandle, Image, LogicalSize, Model, ModelRc, PlatformError,
    SharedString, Timer, TimerMode, VecModel, Weak,
};

use crate::card_host::{CardHost, impl_card_window};
use crate::character::{
    Layer, blink_delay_ms, blink_random, layers, restarts, rotated_svg, sprite, timers,
};
use crate::meet::{
    MEET_MESSAGE_FOR, MEET_REPLY_WITHIN, MeetButton, MeetUi, Press, wide_pill, without_shell,
};
use crate::ui::{UiError, hwnd_of};
use crate::{
    ApprovalAction, ApprovalState, Connector, IslandApproval, IslandShape, IslandUpdate,
    IslandView, Link, LinkError, is_vertical, island_approval, island_colors, island_shape,
    island_view, look, open_main_window_detached, place, run_events,
};
use dayana_common::accent::Rgb;
use dayana_common::cut_chars;

/// El código de Slint va dentro de un módulo privado para no exponer sus tipos generados.
mod view {
    slint::slint! {
        // El mismo estilo que la ventana, para la tarjeta.
        #[style = "fluent"]
        #[edition = "1.19"]
        import { ApprovalPanel } from "ui/card.slint";
        import { MeetPicker, MeetRow } from "ui/meet.slint";
        import { Button } from "std-widgets.slint";
        export { MeetRow }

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

        // Un texto de Meet bajo la píldora; vacío no ocupa nada. Sin `if` ni *layout*: así su alto
        // se sabe al momento, sin esperar a un fotograma.
        component MeetLine inherits Text {
            x: 12px;
            width: 296px;
            height: self.text == "" ? 0px : self.preferred-height + 4px;
            visible: self.text != "";
            wrap: word-wrap;
            font-size: 12px;
            accessible-role: text;
            accessible-label: self.text;
        }

        // El personaje en su caja de 18 px; el mismo en la píldora y en la columna.
        component CharacterBox inherits Rectangle {
            in property <[LayerItem]> layers;
            in property <color> tint;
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

        export component IslandWindow inherits Window {
            title: "Dayana";
            no-frame: true;
            always-on-top: true;
            // Tamaño fijo, que solo cambia con la tarjeta, la lista o Meet (`shape_of`): la etiqueta
            // no lo toca.
            in property <length> frame-width: 240px;
            in property <length> frame-height: 40px;
            // La columna de `left` y `right` en reposo (RF-06.12, #150): sin el texto del estado, que va a
            // la descripción emergente; con tarjeta o textos de Meet, la isla vuelve a ser horizontal.
            in property <bool> vertical;
            width: root.frame-width;
            height: root.frame-height;
            background: root.back;

            // Negro con texto blanco; con un tema de contraste, los de Windows (`look::island_colors`).
            in property <color> back: #000;
            in property <color> fore: white;
            in property <string> label;
            in property <string> name;
            in property <color> tint;
            in property <[LayerItem]> layers;
            callback activated();
            // Del hilo de eventos al de la interfaz, que es donde viven los temporizadores.
            callback state-changed(string);
            callback accent-changed(string);
            // Cambiaron los ajustes de Windows (acento o tema de contraste).
            callback system-changed();

            // La tarjeta que se contesta aquí; las mismas propiedades que en la ventana (`CardHost`).
            in property <bool> card-visible;
            in property <string> card-title;
            in property <string> card-text;
            in property <int> card-serial;
            in property <string> card-note;
            in property <bool> approve-enabled;
            in-out property <length> scroll-value;
            in-out property <length> scroll-page;
            in-out property <length> scroll-upper;
            // La aprobación que no se contesta aquí: usa el mismo título y texto, sin «Aprobar».
            in property <bool> notice-visible;
            in property <bool> notice-can-reject;
            in property <bool> notice-can-open;
            callback approve-clicked(float, float, float, float, bool);
            callback reject-clicked();
            callback approve-focus-changed(bool);
            callback open-clicked();

            // Meet (W-12a): lo que sale de `meet::MeetLines`. Los textos vacíos no se pintan.
            in property <string> meet-button;
            in property <string> meet-button-name;
            // La inicial del botón, para la columna.
            in property <string> meet-glyph;
            in property <bool> meet-enabled;
            in property <bool> meet-wide;
            in property <string> meet-status;
            in property <string> meet-hint;
            in property <string> meet-notice;
            in property <string> meet-message;
            in property <bool> picker-visible;
            in property <[MeetRow]> picker-rows;
            callback meet-clicked();
            callback meet-picked(int);
            callback meet-cancelled();
            // Lo que ocupan los textos de Meet bajo la fila del personaje.
            out property <length> details-height: root.has-details
                ? message-line.y + message-line.height + 4px : 0px;
            property <bool> pill-visible: !root.card-visible && !root.notice-visible && !root.picker-visible;
            property <bool> has-details: root.meet-status != "" || root.meet-hint != ""
                || root.meet-notice != "" || root.meet-message != "";

            // Sin tarjeta ni lista la isla nunca tiene el foco: se pulsa con el ratón o con la acción
            // por defecto de UIA. Con tarjeta el cuerpo no existe: no se puede pulsar de ninguna forma.
            if root.pill-visible && !root.vertical : HorizontalLayout {
                x: 0px;
                y: 0px;
                width: root.frame-width;
                height: 40px;

                Rectangle {
                    horizontal-stretch: 1;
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
                            CharacterBox {
                                layers: root.layers;
                                tint: root.tint;
                            }
                        }

                        Text {
                            text: root.label;
                            color: root.fore;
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

                if root.meet-button != "" : VerticalLayout {
                    alignment: center;
                    padding-right: 6px;
                    Button {
                        text: root.meet-button;
                        enabled: root.meet-enabled;
                        accessible-role: button;
                        accessible-label: root.meet-button-name;
                        clicked => { root.meet-clicked(); }
                    }
                }
            }

            // La columna: el personaje arriba y el botón de Meet, compacto, debajo. El nombre accesible es el de
            // siempre; el estado, que no cabe, va además a la descripción emergente.
            if root.pill-visible && root.vertical : VerticalLayout {
                x: 0px;
                y: 0px;
                width: root.frame-width;
                height: root.frame-height;
                padding: 6px;
                spacing: 6px;

                Rectangle {
                    vertical-stretch: 1;
                    accessible-role: button;
                    accessible-label: root.name;
                    accessible-description: root.label;
                    accessible-action-default => { root.activated(); }

                    CharacterBox {
                        x: (parent.width - self.width) / 2;
                        y: (parent.height - self.height) / 2;
                        layers: root.layers;
                        tint: root.tint;
                    }

                    TouchArea {
                        clicked => { root.activated(); }
                    }
                }

                if root.meet-button != "" : Rectangle {
                    height: 28px;
                    border-width: 1px;
                    border-color: root.fore;
                    opacity: root.meet-enabled ? 1.0 : 0.5;
                    accessible-role: button;
                    accessible-label: root.meet-button-name;
                    accessible-description: root.meet-button;
                    accessible-action-default => {
                        if (root.meet-enabled) { root.meet-clicked(); }
                    }

                    Text {
                        text: root.meet-glyph;
                        color: root.fore;
                        font-size: 13px;
                        font-weight: 700;
                        horizontal-alignment: center;
                        vertical-alignment: center;
                        accessible-role: none;
                    }

                    TouchArea {
                        enabled: root.meet-enabled;
                        clicked => { root.meet-clicked(); }
                    }
                }
            }

            Rectangle {
                x: 0px;
                y: 40px;
                width: 320px;
                height: root.details-height;
                visible: root.pill-visible && root.has-details;

                status-line := MeetLine {
                    y: 0px;
                    text: root.meet-status;
                    color: root.fore;
                    font-size: 13px;
                    font-weight: 700;
                }
                notice-line := MeetLine {
                    y: status-line.y + status-line.height;
                    text: root.meet-notice;
                    color: root.fore;
                    font-size: 13px;
                    font-weight: 700;
                    accessible-label: "Aviso: " + self.text;
                }
                hint-line := MeetLine {
                    y: notice-line.y + notice-line.height;
                    text: root.meet-hint;
                    color: root.fore;
                }
                message-line := MeetLine {
                    y: hint-line.y + hint-line.height;
                    text: root.meet-message;
                    color: root.fore;
                }
            }

            if root.picker-visible && !root.card-visible && !root.notice-visible : MeetPicker {
                rows: root.picker-rows;
                picked(row) => { root.meet-picked(row); }
                cancelled => { root.meet-cancelled(); }
            }

            if root.card-visible || root.notice-visible : ApprovalPanel {
                card-title: root.card-title;
                card-text: root.card-text;
                card-serial: root.card-serial;
                card-note: root.card-note;
                approve-enabled: root.approve-enabled;
                can-approve: root.card-visible;
                can-reject: root.card-visible || root.notice-can-reject;
                can-open: root.notice-visible && root.notice-can-open;
                scroll-value <=> root.scroll-value;
                scroll-page <=> root.scroll-page;
                scroll-upper <=> root.scroll-upper;
                reject-clicked => { root.reject-clicked(); }
                open-clicked => { root.open-clicked(); }
                approve-focus-changed(focused) => { root.approve-focus-changed(focused); }
                approve-clicked(x, y, w, h, focused) => { root.approve-clicked(x, y, w, h, focused); }
            }
        }
    }
}

use view::{IslandWindow, LayerItem, MeetRow};

/// El lado de la caja del personaje, en píxeles lógicos (los 18 px de la píldora, ADR-46).
const CHARACTER_SIDE: f32 = 18.0;
/// Lo que cabe del título en una fila de la lista; Narrador lo oye entero.
const ROW_CHARS: usize = 44;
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

impl_card_window!(IslandWindow);

/// La isla en el hilo de la interfaz: la aprobación que enseña y por dónde se contesta.
struct Panel {
    window: Weak<IslandWindow>,
    card: Rc<CardHost<IslandWindow>>,
    link: RefCell<Box<dyn Link>>,
    approvals: RefCell<ApprovalState>,
    /// El id que responde «Cancelar» en una tarjeta sin «Aprobar».
    notice_reject: Cell<Option<u64>>,
    connector: Arc<dyn Connector + Send + Sync>,
    opening: Arc<AtomicBool>,
    meet: RefCell<MeetUi>,
    /// De dónde sale la lista de ventanas (las pruebas ponen una fija).
    list_windows: Cell<WindowLister>,
    /// La duración (solo grabando), el borrado del mensaje y el plazo de la respuesta (CC-01: sin
    /// reunión no corre ninguno).
    meet_tick: Timer,
    meet_message: Timer,
    meet_deadline: Timer,
    /// El mensaje cuyo borrado ya está armado.
    armed_message: RefCell<String>,
}

type WindowLister = fn() -> io::Result<Vec<(u32, String)>>;

/// Las ventanas visibles ahora. Los títulos son de terceros: `meet` los sanea y no van al registro.
fn open_windows() -> io::Result<Vec<(u32, String)>> {
    let windows = window_list::visible_windows()?
        .into_iter()
        .map(|w| (w.pid, dayana_common::window_title(&w.title)))
        .collect();
    Ok(without_shell(windows, window_list::is_shell_process))
}

/// Segundos desde 1970.
fn unix_now() -> u64 {
    // CC-03: un reloj anterior a 1970 solo deja la duración en 00:00.
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

thread_local! {
    /// El borde junto al que va la isla (RF-06.12); arriba hasta que el demonio diga otro. Solo se toca en
    /// el hilo de la interfaz.
    static POSITION: Cell<IslandPosition> = const { Cell::new(IslandPosition::Top) };
    /// Quién atiende las aprobaciones; solo se toca en el hilo de la interfaz.
    static PANEL: RefCell<Option<Rc<Panel>>> = const { RefCell::new(None) };
}

impl Panel {
    fn attach(
        window: &IslandWindow,
        link: Box<dyn Link>,
        connector: Arc<dyn Connector + Send + Sync>,
    ) -> Rc<Self> {
        let panel = Rc::new(Panel {
            window: window.as_weak(),
            card: Rc::new(CardHost::new(window.as_weak())),
            link: RefCell::new(link),
            approvals: RefCell::new(ApprovalState::new()),
            notice_reject: Cell::new(None),
            connector,
            opening: Arc::default(),
            meet: RefCell::default(),
            list_windows: Cell::new(open_windows),
            meet_tick: Timer::default(),
            meet_message: Timer::default(),
            meet_deadline: Timer::default(),
            armed_message: RefCell::default(),
        });
        // Débil: la ventana guarda estos *callbacks* y el panel guarda la ventana solo en débil.
        let p = Rc::downgrade(&panel);
        window.on_meet_clicked(move || {
            if let Some(p) = p.upgrade() {
                p.meet_clicked();
            }
        });
        let p = Rc::downgrade(&panel);
        window.on_meet_picked(move |row| {
            if let Some(p) = p.upgrade() {
                p.meet_picked(row);
            }
        });
        let p = Rc::downgrade(&panel);
        window.on_meet_cancelled(move || {
            if let Some(p) = p.upgrade() {
                p.close_picker();
            }
        });
        let p = panel.clone();
        window.on_activated(move || {
            if p.window
                .upgrade()
                .is_some_and(|w| shape_of(&w).body_responds)
            {
                p.open_window();
            }
        });
        let p = panel.clone();
        window.on_open_clicked(move || p.open_window());
        let p = panel.clone();
        window.on_approve_focus_changed(move |gained| p.card.on_approve_focus(gained));
        let p = panel.clone();
        window.on_approve_clicked(move |x, y, w, h, focused| p.approve((x, y, w, h), focused));
        let p = panel.clone();
        window.on_reject_clicked(move || p.reject());
        panel
    }

    fn open_window(&self) {
        if let Err(e) = open_main_window_detached(&self.connector, &self.opening) {
            crate::diag!("dayana-win-ui: no se pudo abrir la ventana ({e})");
        }
    }

    fn on_approval(self: &Rc<Self>, wire: Option<ApprovalWire>) {
        let action = self
            .approvals
            .borrow_mut()
            .on_approval(wire, |wire| island_approval(wire).is_some());
        match action {
            ApprovalAction::Show(wire) => self.show(&wire, None),
            ApprovalAction::Hide => self.dismiss(),
            // La misma tarjeta otra vez no reinicia el retardo; lo demás es solo de un `Reply`.
            ApprovalAction::Ignore | ApprovalAction::ShowAgain(_, _) | ApprovalAction::Error(_) => {
            }
        }
    }

    fn on_meet(self: &Rc<Self>, prop: MeetProp) {
        self.meet.borrow_mut().on_prop(prop, Instant::now());
        self.paint_meet();
    }

    fn meet_clicked(self: &Rc<Self>) {
        let press = self.meet.borrow_mut().press(Instant::now());
        match press {
            Press::ListWindows => {
                let windows = (self.list_windows.get())();
                self.meet
                    .borrow_mut()
                    .open_picker(windows, std::process::id(), Instant::now());
                self.paint_meet();
            }
            Press::Stop => {
                let sent = self.link.borrow_mut().stop_meet();
                self.meet_sent(sent);
            }
            Press::Nothing => self.paint_meet(),
        }
    }

    fn meet_picked(self: &Rc<Self>, row: i32) {
        let pid = usize::try_from(row)
            .ok()
            .and_then(|row| self.meet.borrow_mut().pick(row, Instant::now()));
        if let Some(pid) = pid {
            let sent = self.link.borrow_mut().start_meet(pid);
            self.meet_sent(sent);
        }
    }

    /// Apunta la llamada y arma su plazo. No espera: la respuesta llega como cualquier otra.
    fn meet_sent(self: &Rc<Self>, sent: Result<u64, LinkError>) {
        if let Ok(id) = &sent {
            let (id, panel) = (*id, Rc::downgrade(self));
            self.meet_deadline
                .start(TimerMode::SingleShot, MEET_REPLY_WITHIN, move || {
                    if let Some(panel) = panel.upgrade()
                        && panel.meet.borrow_mut().reply_late(id)
                    {
                        panel.paint_meet();
                    }
                });
        }
        self.meet.borrow_mut().sent(sent);
        self.paint_meet();
    }

    fn close_picker(self: &Rc<Self>) {
        self.meet.borrow_mut().close_picker();
        self.paint_meet();
    }

    /// Pone en la ventana lo de Meet, arma sus temporizadores y le da la forma que toque.
    fn paint_meet(self: &Rc<Self>) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let before = shape_of(&window);
        let (lines, rows, ticking) = {
            let meet = self.meet.borrow();
            let rows = meet.picker().map(|apps| {
                apps.iter()
                    .map(|app| MeetRow {
                        label: cut_chars(app.title.chars(), ROW_CHARS).into(),
                        name: format!("Transcribir {}", app.title).into(),
                    })
                    .collect::<Vec<_>>()
            });
            (meet.lines(unix_now()), rows, meet.ticking())
        };
        let button = lines.button;
        window.set_meet_button(button.map_or("", MeetButton::label).into());
        window.set_meet_button_name(button.map_or("", MeetButton::accessible_name).into());
        let glyph = button.and_then(|b| b.label().chars().next());
        window.set_meet_glyph(glyph.map_or_else(String::new, String::from).into());
        window.set_meet_enabled(lines.enabled);
        window.set_meet_wide(lines.wide());
        window.set_meet_status(lines.status.as_str().into());
        window.set_meet_hint(lines.hint.as_str().into());
        window.set_meet_notice(lines.notice.as_str().into());
        window.set_meet_message(lines.message.as_str().into());
        // La lista solo se rehace al abrirse o cerrarse: rehacerla perdería el foco y el desplazamiento.
        if rows.is_some() != window.get_picker_visible() {
            window.set_picker_visible(rows.is_some());
            window.set_picker_rows(ModelRc::new(VecModel::from(rows.unwrap_or_default())));
        }
        if !ticking {
            self.meet_tick.stop();
        } else if !self.meet_tick.running() {
            let panel = Rc::downgrade(self);
            self.meet_tick
                .start(TimerMode::Repeated, Duration::from_secs(1), move || {
                    if let Some(panel) = panel.upgrade()
                        && let Some(window) = panel.window.upgrade()
                    {
                        let lines = panel.meet.borrow().lines(unix_now());
                        window.set_meet_status(lines.status.as_str().into());
                    }
                });
        }
        if *self.armed_message.borrow() != lines.message {
            self.armed_message.replace(lines.message.clone());
            if lines.message.is_empty() {
                self.meet_message.stop();
            } else {
                let panel = Rc::downgrade(self);
                self.meet_message
                    .start(TimerMode::SingleShot, MEET_MESSAGE_FOR, move || {
                        if let Some(panel) = panel.upgrade() {
                            panel.meet.borrow_mut().clear_message();
                            panel.paint_meet();
                        }
                    });
            }
        }
        if shape_of(&window) != before {
            reframe(&window);
        }
    }

    fn on_reply(self: &Rc<Self>, id: u64, ok: bool, error: Option<String>) {
        if self.meet.borrow_mut().on_reply(id, ok, error.clone()) {
            self.meet_deadline.stop();
            self.paint_meet();
            return;
        }
        let action = self.approvals.borrow_mut().on_reply(id, ok, error);
        match action {
            ApprovalAction::ShowAgain(wire, error) => self.show(&wire, Some(&error)),
            // La píldora no tiene dónde enseñarlo (p. ej. un «Cancelar» que llegó tarde).
            ApprovalAction::Error(error) => {
                crate::diag!("dayana-win-ui: Dayana no aceptó la petición ({error})");
            }
            ApprovalAction::Ignore | ApprovalAction::Show(_) | ApprovalAction::Hide => {}
        }
    }

    /// Enseña la aprobación: con «Aprobar» solo si [`island_approval`] da botones. Lo que no se pueda
    /// pintar no deja nada en pantalla.
    fn show(self: &Rc<Self>, wire: &ApprovalWire, error: Option<&str>) {
        // La aprobación manda: la lista de Meet se cierra y no vuelve sola.
        self.close_picker();
        let Some(window) = self.window.upgrade() else {
            return;
        };
        self.notice_reject.set(None);
        match island_approval(wire) {
            Some(IslandApproval::Buttons(_)) => {
                window.set_notice_visible(false);
                let shown = match error {
                    None => self.card.show_approval(wire),
                    Some(error) => self.card.show_approval_again(wire, error),
                };
                if !shown {
                    self.approvals.borrow_mut().clear();
                    self.card.hide();
                }
            }
            Some(IslandApproval::SeeInWindow(notice) | IslandApproval::SudoNotice(notice)) => {
                self.card.hide();
                self.notice_reject.set(notice.reject_id);
                window.set_card_title(SharedString::from(&notice.title));
                window.set_card_text(SharedString::from(&notice.text));
                window.set_card_note(SharedString::from(error.unwrap_or_default()));
                window.set_card_serial(window.get_card_serial().wrapping_add(1));
                window.set_notice_can_reject(notice.reject_id.is_some());
                window.set_notice_can_open(notice.open_window);
                window.set_notice_visible(true);
            }
            None => return self.dismiss(),
        }
        reframe(&window);
    }

    /// Quita la tarjeta (y con ella el guardián de entrada) y vuelve a la píldora.
    fn dismiss(&self) {
        self.notice_reject.set(None);
        self.card.hide();
        if let Some(window) = self.window.upgrade() {
            window.set_notice_visible(false);
            reframe(&window);
        }
    }

    fn approve(&self, geometry: (f32, f32, f32, f32), focused: bool) {
        if let Some((id, digest, _activation)) = self.card.try_approve(geometry, focused) {
            self.send_approval(id, digest);
        }
    }

    /// Lo que sigue a un «Aprobar» ya decidido por `CardHost::try_approve`.
    fn send_approval(&self, id: u64, digest: [u8; 32]) {
        self.dismiss();
        let sent = self.link.borrow_mut().approve(id, digest);
        match sent {
            Ok(call) => self.approvals.borrow_mut().note_approve_sent(call, id),
            Err(e) => crate::diag!("dayana-win-ui: no se pudo enviar la aprobación ({e})"),
        }
    }

    fn reject(&self) {
        let id = self.card.card_id().or(self.notice_reject.get());
        self.dismiss();
        if let Some(id) = id {
            let sent = self.link.borrow_mut().reject(id);
            if let Err(e) = sent {
                crate::diag!("dayana-win-ui: no se pudo enviar el rechazo ({e})");
            }
        }
    }

    fn on_closed(self: &Rc<Self>) {
        self.meet.borrow_mut().close_picker();
        self.approvals.borrow_mut().clear();
        self.dismiss();
    }
}

/// Lleva al hilo de la interfaz algo para el [`Panel`].
fn to_panel(f: impl FnOnce(&Rc<Panel>) + Send + 'static) -> Result<(), slint::EventLoopError> {
    slint::invoke_from_event_loop(move || {
        // Se clona para no tener el préstamo tomado mientras se atiende.
        if let Some(panel) = PANEL.with(|p| p.borrow().clone()) {
            f(&panel);
        }
    })
}

/// La forma que le toca a la isla según lo que enseña ahora. La lista de Meet tiene la de la tarjeta.
fn shape_of(window: &IslandWindow) -> IslandShape {
    let mut shape = island_shape(
        window.get_card_visible() || window.get_notice_visible() || window.get_picker_visible(),
        POSITION.get(),
    );
    // En la columna el botón de Meet cabe sin ensancharla: solo sus textos la abren, en horizontal.
    let needs_room = !is_vertical(POSITION.get()) || window.get_details_height() > 0.0;
    if shape.body_responds && window.get_meet_wide() && needs_room {
        shape.size = wide_pill(window.get_details_height());
    }
    shape
}

/// Da a la ventana su tamaño y después sus estilos y su sitio (aunque el tamaño no cambie).
fn reframe(window: &IslandWindow) {
    let size = shape_of(window).size;
    // La columna solo mientras la forma sea la de reposo de `left` o `right`.
    let column = island_shape(false, POSITION.get());
    window.set_vertical(is_vertical(POSITION.get()) && size == column.size);
    let logical = LogicalSize::new(size.w as f32, size.h as f32);
    window.set_frame_width(logical.width);
    window.set_frame_height(logical.height);
    settle_when_ready(window.as_weak(), SETTLE_TRIES);
}

/// Recoloca la isla tras cada cambio de tamaño de la ventana nativa, que llega cuando winit quiere.
fn dock_on_resize(window: &IslandWindow) {
    let weak = window.as_weak();
    // Solo un tamaño distinto: recolocar no puede encadenar otra recolocación.
    let mut last = None;
    window.window().on_winit_window_event(move |_, event| {
        if let WindowEvent::Resized(size) = event
            && last.replace(*size) != Some(*size)
        {
            settle_when_ready(weak.clone(), SETTLE_TRIES);
        }
        EventResult::Propagate
    });
}

/// Muestra la isla y corre hasta que el demonio cierra la tubería. `connector` abre la ventana normal al
/// pulsar la isla.
pub fn run_island(
    mut link: Box<dyn Link>,
    connector: Arc<dyn Connector + Send + Sync>,
) -> Result<(), UiError> {
    let initial = link.take_initial_approval();
    // Sin asa para otro hilo no llegaría ningún estado: mejor salir que dejar una isla muerta.
    let reader = link.reader().ok_or_else(|| {
        UiError::from(PlatformError::Other(
            "no se pudo esperar a Dayana en segundo plano".to_owned(),
        ))
    })?;
    let window = IslandWindow::new()?;
    paint(&window, &island_view(None));
    Stage::attach(&window);
    let panel = Panel::attach(&window, link, connector);
    PANEL.with(|p| *p.borrow_mut() = Some(panel.clone()));
    // Con tarjeta la isla puede tener el foco: Alt+F4 no la cierra.
    window
        .window()
        .on_close_requested(|| CloseRequestResponse::KeepWindowShown);
    dock_on_resize(&window);
    panel.on_approval(initial);
    spawn_reader(reader, window.as_weak())?;
    window.show()?;
    // winit crea la ventana de verdad cuando arranca el bucle: el HWND aún no existe aquí.
    settle_when_ready(window.as_weak(), SETTLE_TRIES);
    let watcher = watch_work_area(window.as_weak());
    slint::run_event_loop()?;
    if let Some(Err(e)) = watcher.map(MessageLoop::stop) {
        crate::diag!("dayana-win-ui: no se pudo dejar de vigilar el área de trabajo ({e})");
    }
    PANEL.with(|p| *p.borrow_mut() = None);
    window.hide()?;
    Ok(())
}

/// Recoloca y repinta la isla cuando cambian el área de trabajo o los ajustes de Windows (acento,
/// contraste). Sin vigilante la isla sigue: se recoloca y repinta igual con cada cambio de estado.
fn watch_work_area(window: Weak<IslandWindow>) -> Option<MessageLoop> {
    let watched = work_area::watch(move || {
        let delivered = window.upgrade_in_event_loop(|window| {
            window.invoke_system_changed();
            settle_when_ready(window.as_weak(), SETTLE_TRIES);
        });
        if let Err(e) = delivered {
            crate::diag!("dayana-win-ui: no se pudo recolocar ni repintar la isla ({e})");
        }
    });
    match watched {
        Ok(watcher) => Some(watcher),
        Err(e) => {
            crate::diag!("dayana-win-ui: no se vigila el área de trabajo ({e})");
            None
        }
    }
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
        let on_accent = stage.clone();
        window.on_accent_changed(move |accent| {
            on_accent.scene.borrow_mut().accent = Some(accent.to_string());
            on_accent.paint_colors();
        });
        window.on_system_changed(move || stage.paint_colors());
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
        self.paint_colors();
        if self.render() {
            self.run_frames();
        }
        if blinks {
            self.arm_blink();
        }
    }

    /// Los colores de la píldora y del personaje, con lo que diga Windows ahora (W-11b).
    fn paint_colors(&self) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let scene = self.scene.borrow();
        let colors = island_colors(
            scene.state.as_deref(),
            scene.accent.as_deref(),
            &look::read(),
        );
        let color = |c: Rgb| slint::Color::from_rgb_u8(c.r, c.g, c.b);
        window.set_back(color(colors.background));
        window.set_fore(color(colors.text));
        window.set_tint(color(colors.tint));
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
        crate::diag!("dayana-win-ui: no se sabe si hay animaciones, la isla queda quieta ({e})");
        false
    })
}

fn load_svg(key: &str, svg: &str) -> Option<Image> {
    Image::load_from_svg_data(svg.as_bytes())
        .inspect_err(|e| crate::diag!("dayana-win-ui: no se pudo leer la capa {key} ({e})"))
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
                        crate::diag!("dayana-win-ui: no se pudo pintar el estado ({e})");
                    }
                }
                IslandUpdate::Accent(accent) => {
                    let delivered = window.upgrade_in_event_loop(move |window| {
                        window.invoke_accent_changed(accent.into());
                    });
                    if let Err(e) = delivered {
                        crate::diag!("dayana-win-ui: no se pudo pintar el acento ({e})");
                    }
                }
                IslandUpdate::Position(position) => {
                    let delivered = window.upgrade_in_event_loop(move |window| {
                        POSITION.set(position);
                        // El tamaño depende del borde: la columna de `left` y `right` no es la píldora.
                        reframe(&window);
                    });
                    if let Err(e) = delivered {
                        crate::diag!("dayana-win-ui: no se pudo mover la isla ({e})");
                    }
                }
                IslandUpdate::Approval(wire) => {
                    if let Err(e) = to_panel(move |panel| panel.on_approval(wire)) {
                        crate::diag!("dayana-win-ui: no se pudo mostrar la aprobación ({e})");
                    }
                }
                IslandUpdate::Meet(meet) => {
                    if let Err(e) = to_panel(move |panel| panel.on_meet(meet)) {
                        crate::diag!("dayana-win-ui: no se pudo pintar la reunión ({e})");
                    }
                }
                IslandUpdate::Reply { id, ok, error } => {
                    if let Err(e) = to_panel(move |panel| panel.on_reply(id, ok, error)) {
                        crate::diag!("dayana-win-ui: no se pudo atender la respuesta ({e})");
                    }
                }
            });
            crate::diag!("dayana-win-ui: {error}; la isla se cierra");
            // El bucle de la interfaz aún no arranca cuando este hilo empieza, y `quit_event_loop`
            // desde fuera ignora un Exit de una generación anterior: hay que pedirlo DENTRO del bucle
            // o la isla quedaría viva y muda. Si ni eso se puede, no se deja viva.
            if let Err(e) = slint::invoke_from_event_loop(move || {
                if let Some(panel) = PANEL.with(|p| p.borrow().clone()) {
                    panel.on_closed();
                }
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
                // Se lee ahora y no al pedirlo: así nunca se repone `NOACTIVATE` con una tarjeta puesta
                // ni se olvida al quitarla.
                if let Err(e) = dock(hwnd, shape_of(&strong).activatable) {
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

/// Los estilos de la isla y su sitio en el borde elegido del monitor principal (RF-06.12).
fn dock(hwnd: NonZeroIsize, activatable: bool) -> io::Result<()> {
    window_style::apply_island_styles(hwnd, activatable)?;
    place(
        window_style::primary_work_area()?,
        window_style::window_rect(hwnd)?,
        POSITION.get(),
        |x, y| window_style::move_window(hwnd, x, y),
    )
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::sync::Arc;
    use std::time::Duration;

    use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
    use slint::platform::{Key, Platform, PointerEventButton, WindowAdapter, WindowEvent as Input};
    use slint::{ComponentHandle, LogicalPosition, PhysicalSize, PlatformError, Rgb8Pixel};

    use dayana_common::dbus_api::{ApprovalWire, KIND_NORMAL, KIND_SUDO};

    use dayana_common::pipe::MeetProp;

    use super::{IslandWindow, POSITION, Panel, Stage, island_shape, reframe, shape_of};
    use crate::approval_state::ISLAND_DETAIL_MAX;
    use crate::meet::{MEET_SETTLE, wide_pill};
    use crate::{Connector, Event, Launch, Link, LinkError};
    use dayana_common::island::IslandPosition;

    const WHOLE: &str = "No grabo solo la reunión: grabo todo el sonido del equipo";

    struct Headless(Rc<MinimalSoftwareWindow>);

    impl Platform for Headless {
        fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
            Ok(self.0.clone())
        }
    }

    /// RF-05.11 (#43): el cableado de la tarjeta en `IslandWindow`, sin pantalla: con cualquier
    /// tarjeta el cuerpo no se pulsa, el foco empieza en «Cancelar» y sin «Cancelar» ni «Aprobar» el
    /// teclado no contesta nada.
    #[test]
    #[ignore = "necesita una fuente: en Wine, SLINT_DEFAULT_FONT=<archivo .ttf>"]
    fn island_card_wiring() -> Result<(), Box<dyn std::error::Error>> {
        let screen = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(Headless(screen.clone())))?;
        let window = IslandWindow::new()?;
        let log = Rc::new(RefCell::new(Vec::<&str>::new()));
        let l = log.clone();
        window.on_activated(move || l.borrow_mut().push("body"));
        let l = log.clone();
        window.on_reject_clicked(move || l.borrow_mut().push("reject"));
        let l = log.clone();
        window.on_open_clicked(move || l.borrow_mut().push("open"));
        let l = log.clone();
        window.on_approve_clicked(move |_, _, _, _, _| l.borrow_mut().push("approve"));
        screen.set_size(PhysicalSize::new(440, 400));
        window.show()?;
        let mut buffer = vec![Rgb8Pixel::default(); 440 * 400];
        let mut frame = || {
            for _ in 0..4 {
                slint::platform::update_timers_and_animations();
                screen.request_redraw();
                screen.draw_if_needed(|r| {
                    r.render(&mut buffer, 440);
                });
            }
        };
        let press = |key: Key| {
            let text = slint::SharedString::from(key);
            let w = window.window();
            w.dispatch_event(Input::KeyPressed { text: text.clone() });
            w.dispatch_event(Input::KeyReleased { text });
        };
        // Dónde pulsa `tests/island_real.rs` en el PC: si la tarjeta cambia de sitio, falla aquí.
        let click_at = |(x, y): (f32, f32)| {
            let position = LogicalPosition::new(x, y);
            let button = PointerEventButton::Left;
            let w = window.window();
            w.dispatch_event(Input::PointerMoved { position });
            w.dispatch_event(Input::PointerPressed { position, button });
            w.dispatch_event(Input::PointerReleased { position, button });
        };
        // Arriba a la izquierda: en la píldora es el cuerpo; con tarjeta, el borde que la rodea.
        let click_body = || {
            let position = LogicalPosition::new(4.0, 4.0);
            let button = PointerEventButton::Left;
            let w = window.window();
            w.dispatch_event(Input::PointerPressed { position, button });
            w.dispatch_event(Input::PointerReleased { position, button });
        };
        window
            .window()
            .dispatch_event(Input::WindowActiveChanged(true));
        frame();
        click_body();
        assert_eq!(log.take(), ["body"], "sin tarjeta el cuerpo responde");

        // Tarjeta que se contesta aquí, con el tamaño que le da `island_shape`.
        window.set_frame_width(440.0);
        window.set_frame_height(400.0);
        window.set_card_visible(true);
        window.set_card_serial(1);
        frame();
        click_body();
        frame();
        assert!(log.borrow().is_empty(), "{:?}", log.borrow());
        press(Key::Return);
        frame();
        assert_eq!(log.take(), ["reject"], "el foco empieza en «Cancelar»");
        window.set_approve_enabled(true);
        frame();
        press(Key::Tab);
        frame();
        press(Key::Return);
        frame();
        assert_eq!(log.take(), ["approve"]);
        let shift = slint::SharedString::from(Key::Shift);
        window.window().dispatch_event(Input::KeyPressed {
            text: shift.clone(),
        });
        press(Key::Tab);
        window
            .window()
            .dispatch_event(Input::KeyReleased { text: shift });
        frame();
        press(Key::Return);
        frame();
        assert_eq!(log.take(), ["reject"], "Mayús+Tab vuelve a «Cancelar»");
        click_at((60.0, 42.0)); // el título
        frame();
        assert!(log.borrow().is_empty(), "{:?}", log.borrow());
        click_at((388.0, 352.0));
        frame();
        assert_eq!(log.take(), ["approve"], "ahí está «Aprobar»");
        click_at((284.0, 352.0));
        frame();
        assert_eq!(log.take(), ["reject"], "ahí está «Cancelar»");

        // «Ver en la ventana» y «Cancelar», sin «Aprobar»: ningún recorrido con Tab llega a aprobar.
        window.set_card_visible(false);
        window.set_notice_can_reject(true);
        window.set_notice_can_open(true);
        window.set_notice_visible(true);
        window.set_card_serial(2);
        frame();
        click_body();
        press(Key::Return);
        frame();
        assert_eq!(log.take(), ["reject"], "el foco vuelve a «Cancelar»");
        for _ in 0..4 {
            press(Key::Tab);
            frame();
            press(Key::Return);
            frame();
        }
        let seen = log.take();
        assert!(seen.contains(&"open"), "{seen:?}");
        assert!(
            !seen.contains(&"approve") && !seen.contains(&"body"),
            "{seen:?}"
        );

        // Sin ningún botón (sudo, tipo desconocido): nada contesta.
        window.set_notice_can_reject(false);
        window.set_notice_can_open(false);
        window.set_card_serial(3);
        frame();
        click_body();
        for _ in 0..3 {
            press(Key::Return);
            press(Key::Tab);
            frame();
        }
        assert!(log.borrow().is_empty(), "{:?}", log.borrow());

        // Sin tarjeta vuelve la píldora.
        window.set_notice_visible(false);
        frame();
        click_body();
        assert_eq!(log.take(), ["body"]);
        Ok(())
    }

    /// W-11b (RF-06.9): el acento que llega tiñe el personaje, y un cambio de ajustes de Windows
    /// vuelve a pintar la píldora.
    #[test]
    #[ignore = "necesita una fuente: en Wine, SLINT_DEFAULT_FONT=<archivo .ttf>"]
    fn the_island_takes_the_accent_and_repaints_on_a_system_change()
    -> Result<(), Box<dyn std::error::Error>> {
        let screen = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(Headless(screen)))?;
        let window = IslandWindow::new()?;
        Stage::attach(&window);
        window.invoke_state_changed("listening".into());
        window.invoke_accent_changed("#38BDF8".into());
        let picked = slint::Color::from_rgb_u8(0x38, 0xBD, 0xF8);
        assert_eq!(window.get_tint(), picked);
        window.set_tint(slint::Color::from_rgb_u8(1, 2, 3));
        window.set_back(slint::Color::from_rgb_u8(1, 2, 3));
        window.invoke_system_changed();
        assert_eq!(window.get_tint(), picked);
        assert_eq!(window.get_back(), slint::Color::from_rgb_u8(0, 0, 0));
        Ok(())
    }

    /// El demonio doble de [`Panel`]: apunta lo que se le pide. Un `approve` de `id` da la llamada `100 + id`.
    struct Double(Rc<RefCell<Vec<String>>>);

    impl Link for Double {
        fn approve(&mut self, id: u64, _digest: [u8; 32]) -> Result<u64, LinkError> {
            self.0.borrow_mut().push(format!("approve {id}"));
            Ok(100 + id)
        }
        fn reject(&mut self, id: u64) -> Result<u64, LinkError> {
            self.0.borrow_mut().push(format!("reject {id}"));
            Ok(200 + id)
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
        fn start_meet(&mut self, pid: u32) -> Result<u64, LinkError> {
            self.0.borrow_mut().push(format!("start_meet {pid}"));
            Ok(300)
        }
        fn stop_meet(&mut self) -> Result<u64, LinkError> {
            self.0.borrow_mut().push("stop_meet".to_owned());
            Ok(301)
        }
        fn next_event(&mut self) -> Result<Event, LinkError> {
            Err(LinkError::Closed)
        }
        fn take_initial_approval(&mut self) -> Option<ApprovalWire> {
            None
        }
        fn reader(&self) -> Option<Box<dyn Link + Send>> {
            None
        }
    }

    struct NoConnector;

    impl Connector for NoConnector {
        fn connect(&self, _launch: &Launch) -> Result<Box<dyn Link>, LinkError> {
            Err(LinkError::Closed)
        }
        fn open_window(&self) -> Result<(), LinkError> {
            Err(LinkError::Closed)
        }
    }

    fn wire(id: u64, kind: &str, detail: &str) -> ApprovalWire {
        ApprovalWire {
            id,
            kind: kind.to_owned(),
            title: "Borrar archivo".to_owned(),
            detail: detail.to_owned(),
            expires_at: 0,
            voice_ok: true,
        }
    }

    fn assert_pill(panel: &Panel, window: &IslandWindow, step: &str) {
        assert!(
            !window.get_card_visible() && !window.get_notice_visible(),
            "{step}: queda una tarjeta"
        );
        assert_eq!(panel.card.card_id(), None, "{step}");
        assert_eq!(panel.notice_reject.get(), None, "{step}");
        assert!(shape_of(window).body_responds, "{step}");
        assert_eq!(window.get_frame_width(), 240.0, "{step}");
        assert!(!window.get_vertical(), "{step}");
    }

    fn meet_prop(state: &str, notice: Option<&str>) -> MeetProp {
        MeetProp {
            state: state.to_owned(),
            started_at: 1,
            pending: 0,
            notice: notice.map(str::to_owned),
        }
    }

    /// W-12a (RF-06.5, RF-07.13): el cableado de Meet en la isla, sin pantalla y sin abrir audio: el
    /// botón, la lista, la llamada, el error, el aviso, «Parar» y la tarjeta por encima de todo.
    #[test]
    #[ignore = "necesita una fuente: en Wine, SLINT_DEFAULT_FONT=<archivo .ttf>"]
    fn the_island_runs_meet_from_its_button() -> Result<(), Box<dyn std::error::Error>> {
        let screen = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(Headless(screen)))?;
        let window = IslandWindow::new()?;
        let calls = Rc::new(RefCell::new(Vec::<String>::new()));
        let panel = Panel::attach(
            &window,
            Box::new(Double(calls.clone())),
            Arc::new(NoConnector),
        );
        panel
            .list_windows
            .set(|| Ok(vec![(10, "Meet - Edge".to_owned())]));
        let settle = || std::thread::sleep(MEET_SETTLE + Duration::from_millis(20));

        panel.on_meet(meet_prop("off", None));
        assert_eq!(window.get_meet_button(), "Reunión");
        assert_eq!(shape_of(&window).size, wide_pill(0.0));
        settle();
        window.invoke_meet_clicked();
        assert!(window.get_picker_visible());
        assert!(shape_of(&window).activatable && !shape_of(&window).body_responds);
        window.invoke_meet_picked(0);
        assert!(calls.borrow().is_empty(), "recién abierta no cuenta");
        window.invoke_meet_cancelled();
        assert!(!window.get_picker_visible());

        window.invoke_meet_clicked();
        settle();
        window.invoke_meet_picked(0);
        assert_eq!(calls.take(), ["start_meet 10"]);
        assert!(!window.get_picker_visible() && !window.get_meet_enabled());
        panel.on_reply(300, false, Some("No puedo grabar esa app".to_owned()));
        assert_eq!(window.get_meet_message(), "No puedo grabar esa app");
        assert!(window.get_meet_enabled());
        let with_error = window.get_frame_height();
        assert!(with_error > 40.0, "{with_error}");

        panel.on_meet(meet_prop("recording", None));
        let without_notice = window.get_frame_height();
        panel.on_meet(meet_prop("recording", Some(WHOLE)));
        // El aviso no cabe en una línea: la píldora crece lo de dos, no lo recorta.
        let grew = window.get_frame_height() - without_notice;
        assert!(grew >= 30.0, "{grew}");
        assert_eq!(window.get_meet_button(), "Parar");
        assert_eq!(window.get_meet_notice(), WHOLE);
        assert!(panel.meet_tick.running());
        assert!(window.get_frame_height() > with_error);
        settle();
        window.invoke_meet_clicked();
        assert_eq!(calls.take(), ["stop_meet"]);
        panel.on_reply(301, true, None);

        panel.on_meet(meet_prop("off", None));
        assert!(!panel.meet_tick.running());
        settle();
        window.invoke_meet_clicked();
        panel.on_approval(Some(wire(7, KIND_NORMAL, "Se va a borrar un archivo.")));
        assert!(window.get_card_visible() && !window.get_picker_visible());
        assert_eq!(window.get_frame_height(), 400.0);
        panel.on_approval(None);
        assert!(!window.get_picker_visible());
        assert_eq!(window.get_frame_height(), 40.0);

        panel.on_meet(meet_prop("disabled", None));
        assert_eq!(window.get_meet_button(), "");
        assert_pill(&panel, &window, "con Meet apagado");
        assert!(calls.borrow().is_empty(), "{:?}", calls.borrow());

        // RF-06.12 (#150): en `left` la isla es una columna con el botón de Meet compacto; con textos de
        // Meet o con la lista toma la forma ancha, en horizontal, como la tarjeta.
        POSITION.set(IslandPosition::Left);
        panel.on_meet(meet_prop("off", None));
        reframe(&window);
        assert!(window.get_vertical());
        assert_eq!(window.get_meet_glyph(), "R");
        assert_eq!(
            shape_of(&window).size,
            island_shape(false, IslandPosition::Left).size
        );
        assert_eq!(window.get_frame_height(), 120.0);
        panel.on_meet(meet_prop("recording", Some(WHOLE)));
        assert!(!window.get_vertical());
        assert_eq!(
            shape_of(&window).size,
            wide_pill(window.get_details_height())
        );
        assert!(window.get_frame_width() > 40.0 && window.get_frame_height() > 40.0);
        panel.on_meet(meet_prop("off", None));
        assert!(window.get_vertical());
        settle();
        window.invoke_meet_clicked();
        assert!(window.get_picker_visible() && !window.get_vertical());
        assert_eq!(window.get_frame_width(), 440.0);
        window.invoke_meet_cancelled();
        POSITION.set(IslandPosition::Top);
        reframe(&window);
        Ok(())
    }

    /// RF-05.4, RF-05.11, CC-03.3 (#43): lo que `Panel` hace con cada aprobación y respuesta, sin
    /// pantalla. Aquí no hay HWND ni guardián: que «Aprobar» exija entrada real se mira en el PC.
    #[test]
    #[ignore = "necesita una fuente: en Wine, SLINT_DEFAULT_FONT=<archivo .ttf>"]
    fn island_panel_answers_only_what_it_shows() -> Result<(), Box<dyn std::error::Error>> {
        let screen = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(Headless(screen.clone())))?;
        let window = IslandWindow::new()?;
        let calls = Rc::new(RefCell::new(Vec::<String>::new()));
        let panel = Panel::attach(
            &window,
            Box::new(Double(calls.clone())),
            Arc::new(NoConnector),
        );
        let normal = wire(7, KIND_NORMAL, "Se va a borrar un archivo.");
        let other = wire(8, KIND_NORMAL, "Otra cosa.");

        panel.on_approval(Some(normal.clone()));
        assert!(window.get_card_visible() && !window.get_notice_visible());
        assert_eq!(panel.card.card_id(), Some(7));
        assert_eq!(window.get_frame_width(), 440.0);

        // Los avisos, el primero encima de la tarjeta normal: sin «Aprobar» ni nada que aprobar.
        let long = "a".repeat(ISLAND_DETAIL_MAX + 1);
        for (notice, reject) in [
            (wire(1, KIND_NORMAL, ""), Some(1)),
            (wire(2, KIND_NORMAL, &long), Some(2)),
            (wire(3, KIND_SUDO, "corto"), None),
            (wire(4, "loquesea", "corto"), None),
        ] {
            let id = notice.id;
            panel.on_approval(Some(notice));
            assert!(
                !window.get_card_visible() && window.get_notice_visible(),
                "{id}: solo aviso"
            );
            assert_eq!(panel.card.card_id(), None, "{id}");
            assert_eq!(window.get_notice_can_reject(), reject.is_some(), "{id}");
            window.invoke_approve_clicked(1.0, 1.0, 1.0, 1.0, true);
            assert!(calls.borrow().is_empty(), "{id}: {:?}", calls.borrow());
            window.invoke_reject_clicked();
            let expected: Vec<String> = reject.iter().map(|id| format!("reject {id}")).collect();
            assert_eq!(calls.take(), expected, "{id}");
            assert_pill(&panel, &window, "tras cancelar un aviso");
        }

        panel.on_approval(Some(normal.clone()));
        window.invoke_reject_clicked();
        assert_eq!(calls.take(), ["reject 7"]);
        assert_pill(&panel, &window, "tras cancelar");

        // El `approve` rechazado repinta su tarjeta, con el error.
        panel.on_approval(Some(normal.clone()));
        panel.send_approval(7, [0; 32]);
        assert_eq!(calls.take(), ["approve 7"]);
        assert_pill(&panel, &window, "tras aprobar");
        panel.on_reply(107, false, Some("nope".to_owned()));
        assert!(window.get_card_visible());
        assert_eq!(panel.card.card_id(), Some(7));
        // El aviso lo pone el *tick* de la tarjeta (cada 100 ms).
        std::thread::sleep(std::time::Duration::from_millis(150));
        slint::platform::update_timers_and_animations();
        assert_eq!(window.get_card_note(), "nope");

        // El error tarde ni resucita una resuelta ni tapa la nueva.
        panel.send_approval(7, [0; 32]);
        panel.on_approval(None);
        panel.on_reply(107, false, Some("nope".to_owned()));
        assert_pill(&panel, &window, "error tras resolverse");
        panel.on_approval(Some(normal.clone()));
        panel.send_approval(7, [0; 32]);
        panel.on_approval(Some(other));
        panel.on_reply(107, false, Some("nope".to_owned()));
        assert_eq!(panel.card.card_id(), Some(8), "la nueva sigue a la vista");
        calls.borrow_mut().clear();

        for last in [normal, wire(3, KIND_SUDO, "corto")] {
            panel.on_approval(Some(last.clone()));
            panel.on_approval(None);
            assert_pill(&panel, &window, "Approval(None)");
            panel.on_approval(Some(last));
            panel.on_closed();
            assert_pill(&panel, &window, "on_closed");
        }
        assert!(calls.borrow().is_empty(), "{:?}", calls.borrow());
        Ok(())
    }
}
