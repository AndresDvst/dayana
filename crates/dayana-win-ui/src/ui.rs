//! Ventana de Windows de Dayana: conversación y tarjeta de aprobación (W-06b, ADR-63, RF-06.1).
//!
//! La decisión de aprobar es de `ApprovalView::approve_with` (retardo, *digest*, entrada real, O-1,
//! ADR-64, M10); aquí se reúnen sus datos: el `InputGuard` (marca de entrada real), la geometría
//! de «Aprobar», el foco, el final del texto visto y la activación de la ventana. Que el botón se
//! vea habilitado es solo visual: al pulsar se decide de nuevo.

use std::cell::RefCell;
use std::fmt;
use std::num::NonZeroIsize;
use std::rc::Rc;
use std::time::{Duration, Instant};

use dayana_common::dbus_api::ApprovalWire;
use dayana_common::ui_text::{SCROLL_HINT, approve_enabled, seen_all};
use dayana_win32::input_guard::InputGuard;
use dayana_win32::window_style;

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use slint::{
    ComponentHandle, ModelRc, PlatformError, SharedString, Timer, TimerMode, VecModel, Weak,
};

use crate::{
    Activation, ApprovalAction, ApprovalState, ApprovalView, ApproveInput, Event, Link, LinkError,
    MessageRole, REAL_INPUT_MAX_AGE, ScreenRect, focus_trusted, still, track, window_unmoved,
};

/// El código de Slint va dentro de un módulo privado para no exponer sus tipos generados.
mod view {
    slint::slint! {
        // El estilo es Fluent por defecto; se fija aquí para que `SLINT_STYLE` en el entorno de
        // compilación no lo cambie.
        #[style = "fluent"]
        #[edition = "1.19"]
        import { Button, LineEdit, ListView, ScrollView, Palette } from "std-widgets.slint";

        export struct Message { from-user: bool, is-error: bool, text: string }

        export component MainWindow inherits Window {
            title: "Dayana";
            min-width: 320px;
            min-height: 360px;
            preferred-width: 440px;
            preferred-height: 640px;
            // Con Mica activo el fondo es transparente y DWM pinta el material; si no, color sólido.
            background: root.backdrop-active ? Colors.transparent : Palette.background;

            in property <[Message]> messages;
            in property <bool> card-visible;
            in property <string> card-title;
            in property <string> card-text;
            // Una tarjeta nueva sube el número: el foco vuelve a «Cancelar» y el texto, al principio.
            in property <int> card-serial;
            // Aviso bajo el texto (sin entrada comprobable, falta bajar, pulsar de verdad).
            in property <string> card-note;
            // Solo visual: «Aprobar» se ve habilitado cuando Rust lo permite; la decisión es de Rust.
            in property <bool> approve-enabled;
            // Desplazamiento del texto de la tarjeta, para `ui_text::seen_all` (la regla vive en Rust).
            in-out property <length> scroll-value;
            in-out property <length> scroll-page;
            in-out property <length> scroll-upper;
            in-out property <bool> backdrop-active;
            // Tema actual (winit lo sigue por `AppsUseLightTheme` y `WM_SETTINGCHANGE`).
            out property <bool> dark: Palette.color-scheme == ColorScheme.dark;

            callback send-text(string);
            // x, y, ancho y alto del botón en píxeles lógicos de la ventana, y si tiene el foco.
            callback approve-clicked(float, float, float, float, bool);
            callback reject-clicked();
            // «Aprobar» ganó (true) o perdió (false) el foco del teclado.
            callback approve-focus-changed(bool);

            function update-scroll(y: length, page: length, upper: length) {
                root.scroll-value = -y;
                root.scroll-page = page;
                root.scroll-upper = upper;
            }

            function submit() {
                if (input.text != "") {
                    root.send-text(input.text);
                    input.text = "";
                }
            }

            VerticalLayout {
                padding: 12px;
                spacing: 8px;

                list := ListView {
                    accessible-label: "Conversación con Dayana";
                    // Al llegar un mensaje, baja hasta el final.
                    changed content-height => {
                        self.content-y = min(0px, self.visible-height - self.content-height);
                    }

                    for m in root.messages : Rectangle {
                        background: m.from-user ? Palette.control-background : Palette.alternate-background;
                        border-radius: 6px;
                        accessible-role: text;
                        accessible-label: (m.from-user ? "Tú: " : m.is-error ? "Error: " : "Dayana: ") + m.text;

                        VerticalLayout {
                            padding: 8px;
                            Text {
                                text: (m.from-user ? "Tú: " : m.is-error ? "Error: " : "Dayana: ") + m.text;
                                wrap: word-wrap;
                                color: Palette.foreground;
                                accessible-role: none;
                            }
                        }
                    }
                }

                HorizontalLayout {
                    spacing: 8px;

                    input := LineEdit {
                        enabled: !root.card-visible;
                        placeholder-text: "Escribe un mensaje";
                        accessible-role: text-input;
                        accessible-label: "Mensaje para Dayana";
                        accepted => { root.submit(); }
                    }

                    Button {
                        text: "Enviar";
                        primary: true;
                        enabled: !root.card-visible;
                        accessible-role: button;
                        accessible-label: "Enviar mensaje";
                        clicked => { root.submit(); }
                    }
                }
            }

            // Tarjeta de aprobación: tapa la conversación y no deja pulsar nada de debajo.
            if root.card-visible : Rectangle {
                background: #00000099;
                accessible-role: none;
                in property <int> serial: root.card-serial;
                changed serial => {
                    cancel.focus();
                    body.content-y = 0px;
                    // Una tarjeta nueva de la misma altura no cambia `content-height`: se recalcula aquí.
                    root.update-scroll(body.content-y, body.visible-height, body.content-height);
                }
                TouchArea { }

                Rectangle {
                    x: 16px;
                    y: 16px;
                    width: parent.width - 32px;
                    height: parent.height - 32px;
                    background: Palette.alternate-background;
                    border-color: Palette.border;
                    border-width: 1px;
                    border-radius: 8px;
                    accessible-role: groupbox;
                    accessible-label: "Solicitud de aprobación";

                    VerticalLayout {
                        padding: 16px;
                        spacing: 12px;

                        Text {
                            text: root.card-title;
                            font-size: 18px;
                            font-weight: 700;
                            wrap: word-wrap;
                            color: Palette.foreground;
                            accessible-role: text;
                            accessible-label: root.card-title;
                        }

                        // El texto va entero, con desplazamiento: nunca se recorta.
                        body := ScrollView {
                            accessible-role: text;
                            accessible-label: root.card-text;
                            init => { root.update-scroll(self.content-y, self.visible-height, self.content-height); }
                            changed content-y => { root.update-scroll(self.content-y, self.visible-height, self.content-height); }
                            changed visible-height => { root.update-scroll(self.content-y, self.visible-height, self.content-height); }
                            changed content-height => { root.update-scroll(self.content-y, self.visible-height, self.content-height); }

                            VerticalLayout {
                                Text {
                                    text: root.card-text;
                                    wrap: word-wrap;
                                    width: body.visible-width;
                                    color: Palette.foreground;
                                    accessible-role: none;
                                }
                            }
                        }

                        if root.card-note != "" : Text {
                            text: root.card-note;
                            wrap: word-wrap;
                            color: Palette.foreground;
                            accessible-role: text;
                            accessible-label: root.card-note;
                        }

                        HorizontalLayout {
                            spacing: 8px;
                            alignment: end;

                            cancel := Button {
                                text: "Cancelar";
                                primary: true;
                                accessible-role: button;
                                accessible-label: "Cancelar: rechazar la acción";
                                clicked => { root.reject-clicked(); }
                                // El foco empieza en «Cancelar», nunca en «Aprobar» (M10).
                                init => { self.focus(); }
                            }

                            Button {
                                text: "Aprobar";
                                enabled: root.approve-enabled;
                                changed has-focus => { root.approve-focus-changed(self.has-focus); }
                                accessible-role: button;
                                accessible-label: "Aprobar: permitir la acción";
                                clicked => {
                                    root.approve-clicked(
                                        self.absolute-position.x / 1px,
                                        self.absolute-position.y / 1px,
                                        self.width / 1px,
                                        self.height / 1px,
                                        self.has-focus);
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

use view::{MainWindow, Message};

/// Aviso cuando no hay *hooks* de entrada: sin ellos no se puede comprobar que la pulsación es real.
const NO_GUARD_NOTE: &str = "No puedo comprobar que la pulsación es tuya, así que «Aprobar» está desactivado. Puedes cancelar.";
/// Aviso cuando una pulsación sobre «Aprobar» no aprobó (sin entrada real, o sin foco llegado con Tab).
const PRESS_NOTE: &str = "Pulsa «Aprobar» con el ratón, o llega a él con Tab y pulsa Intro.";
/// Aviso cuando no se pudo medir dónde está el botón al decidir.
const CHECK_NOTE: &str = "No puedo comprobar dónde está el botón: cancela y vuelve a intentarlo.";
/// Cuánto dura un aviso de pulsación si «Aprobar» no vuelve a habilitarse antes.
const NOTICE_TTL: Duration = Duration::from_secs(3);
/// Con la tarjeta visible y sin HWND más de esto, se avisa de que no se puede comprobar la entrada.
const NO_HWND_GRACE: Duration = Duration::from_secs(2);
/// Cada cuánto se revisa la ventana mientras hay una tarjeta.
const TICK: Duration = Duration::from_millis(100);

/// Quién escribe un mensaje de la conversación.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sender {
    User,
    Dayana,
    /// Un fallo del turno o de la tubería, con otro rótulo.
    Error,
}

/// Fallo de la ventana (sin pantalla, sin controlador gráfico…). `Display` va a mano para no añadir
/// `thiserror` a este crate.
#[derive(Debug)]
pub struct UiError(PlatformError);

impl fmt::Display for UiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "no se pudo mostrar la ventana: {}", self.0)
    }
}

impl std::error::Error for UiError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}

impl From<PlatformError> for UiError {
    fn from(error: PlatformError) -> Self {
        Self(error)
    }
}

/// Un aviso breve bajo el texto tras una pulsación que no aprobó.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Notice {
    Press,
    Check,
}

/// La tarjeta que hay en pantalla y todo lo que hace falta para decidir si se puede aprobar.
struct CardState {
    /// El id que responden «Aprobar» y «Cancelar»; vale aunque aún no haya vista.
    id: u64,
    wire: ApprovalWire,
    /// Se crea en el primer *tick* en que la ventana se ve y está quieta; se tira si deja de verse
    /// o se mueve (M10).
    view: Option<ApprovalView>,
    /// Solo es `Some` si hay `view`: desde cuándo se ve, seguido y sin moverse.
    shown_at: Option<Instant>,
    /// El HWND para el que está instalado `guard` (o se intentó).
    hwnd: Option<NonZeroIsize>,
    guard: Option<InputGuard>,
    guard_failed: bool,
    /// Desde cuándo la ventana está en primer plano seguida y quieta; `None` si no lo está.
    active_since: Option<Instant>,
    /// El rectángulo de la ventana en el último *tick* (la ventana estaba quieta si no cambia).
    last_rect: Option<(i32, i32, i32, i32)>,
    /// «Aprobar» tiene el foco y llegó a él con un Tab real (no por UIA `SetFocus` ni un Tab inyectado).
    focus_trusted: bool,
    /// Desde cuándo la tarjeta no tiene HWND, y si ya se escribió la línea de stderr.
    no_hwnd_since: Option<Instant>,
    no_hwnd_logged: bool,
    notice: Option<(Notice, Instant)>,
    was_enabled: bool,
    /// Lo que dijo el servidor al rechazar el último `approve` de esta tarjeta (D9): texto fijo suyo.
    server_error: Option<String>,
}

struct Shared {
    card: RefCell<Option<CardState>>,
    timer: Timer,
}

/// La ventana de Dayana. Se cierra el proceso al cerrarla (`run` vuelve).
pub struct DayanaWindow {
    window: MainWindow,
    messages: Rc<VecModel<Message>>,
    shared: Rc<Shared>,
}

impl DayanaWindow {
    pub fn new() -> Result<Self, UiError> {
        let window = MainWindow::new()?;
        let messages = Rc::new(VecModel::<Message>::default());
        window.set_messages(ModelRc::from(messages.clone()));
        let shared = Rc::new(Shared {
            card: RefCell::new(None),
            timer: Timer::default(),
        });
        let (weak, trust) = (window.as_weak(), shared.clone());
        window.on_approve_focus_changed(move |gained| {
            if weak.upgrade().is_some() {
                on_approve_focus(&trust, gained);
            }
        });
        Ok(Self {
            window,
            messages,
            shared,
        })
    }

    /// Texto enviado por el usuario. Se ignora el que solo tiene espacios.
    pub fn on_send_text(&self, mut f: impl FnMut(String) + 'static) {
        self.window.on_send_text(move |text| {
            if !text.trim().is_empty() {
                f(text.to_string());
            }
        });
    }

    /// «Aprobar» aceptado: id, *digest* de lo mostrado y cómo se activó (para el registro, RF-08.3).
    /// La tarjeta se oculta antes de llamar a `f`.
    pub fn on_approve(&self, mut f: impl FnMut(u64, [u8; 32], Activation) + 'static) {
        let (weak, shared) = (self.window.as_weak(), self.shared.clone());
        self.window.on_approve_clicked(move |x, y, w, h, focused| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            if let Some((id, digest, activation)) =
                try_approve(&window, &shared, (x, y, w, h), focused)
            {
                hide(&window, &shared);
                f(id, digest, activation);
            }
        });
    }

    /// «Cancelar» (siempre funciona): el id de la tarjeta. Se oculta antes de llamar a `f`.
    pub fn on_reject(&self, mut f: impl FnMut(u64) + 'static) {
        let (weak, shared) = (self.window.as_weak(), self.shared.clone());
        self.window.on_reject_clicked(move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let id = shared.card.borrow().as_ref().map(|card| card.id);
            hide(&window, &shared);
            if let Some(id) = id {
                f(id);
            }
        });
    }

    /// Muestra la tarjeta de una aprobación normal; una nueva sustituye a la anterior. `false` si no
    /// tiene vista (no es `Normal` o no trae id): no se muestra nada y quien llama decide.
    #[must_use = "con `false` no se mostró nada y quien llama debe decidir qué hacer"]
    pub fn show_approval(&self, wire: &ApprovalWire) -> bool {
        self.show(wire, None)
    }

    /// Vuelve a mostrar una tarjeta que el servidor no aceptó al aprobar (D9): el retardo de «Aprobar»
    /// empieza otra vez y el error se ve bajo el texto.
    #[must_use = "con `false` no se mostró nada y quien llama debe decidir qué hacer"]
    pub fn show_approval_again(&self, wire: &ApprovalWire, error: &str) -> bool {
        self.show(wire, Some(error.to_owned()))
    }

    fn show(&self, wire: &ApprovalWire, server_error: Option<String>) -> bool {
        // Solo para validar y leer lo que se pinta; la vista de verdad nace al verse la ventana.
        let Some(probe) = ApprovalView::new(wire, Instant::now()) else {
            return false;
        };
        let card = probe.card();
        // Soltar la tarjeta anterior suelta su guardián antes de que se instale otro.
        *self.shared.card.borrow_mut() = Some(CardState {
            id: probe.reject(),
            wire: wire.clone(),
            view: None,
            shown_at: None,
            hwnd: None,
            guard: None,
            guard_failed: false,
            active_since: None,
            last_rect: None,
            focus_trusted: false,
            no_hwnd_since: None,
            no_hwnd_logged: false,
            notice: None,
            was_enabled: false,
            server_error,
        });
        self.window.set_card_title(SharedString::from(&card.title));
        self.window.set_card_text(SharedString::from(&card.text));
        self.window.set_card_note(SharedString::default());
        self.window.set_approve_enabled(false);
        self.window
            .set_card_serial(self.window.get_card_serial().wrapping_add(1));
        self.window.set_card_visible(true);
        let (weak, shared) = (self.window.as_weak(), Rc::downgrade(&self.shared));
        self.shared.timer.start(TimerMode::Repeated, TICK, move || {
            if let (Some(window), Some(shared)) = (weak.upgrade(), shared.upgrade()) {
                tick(&window, &shared);
            }
        });
        true
    }

    pub fn hide_card(&self) {
        hide(&self.window, &self.shared);
    }

    pub fn push_message(&self, sender: Sender, text: &str) {
        self.messages.push(Message {
            from_user: sender == Sender::User,
            is_error: sender == Sender::Error,
            text: SharedString::from(text),
        });
    }

    /// Muestra la ventana y corre hasta que se cierra.
    pub fn run(&self) -> Result<(), UiError> {
        self.window.show()?;
        // winit crea la ventana de verdad cuando arranca el bucle: el HWND aún no existe aquí.
        apply_backdrop_when_ready(self.window.as_weak(), 40);
        slint::run_event_loop()?;
        self.window.hide()?;
        Ok(())
    }
}

/// El HWND de la ventana nativa; `None` mientras winit no la haya creado.
pub(crate) fn hwnd_of(window: &slint::Window) -> Option<NonZeroIsize> {
    window
        .window_handle()
        .window_handle()
        .ok()
        .and_then(|handle| match handle.as_raw() {
            RawWindowHandle::Win32(win32) => Some(win32.hwnd),
            _ => None,
        })
}

/// Oculta la tarjeta y suelta el estado (también el guardián de entrada).
fn hide(window: &MainWindow, shared: &Shared) {
    shared.timer.stop();
    *shared.card.borrow_mut() = None;
    window.set_card_visible(false);
    window.set_approve_enabled(false);
    window.set_card_note(SharedString::default());
}

fn seen_end(window: &MainWindow) -> bool {
    seen_all(
        f64::from(window.get_scroll_value()),
        f64::from(window.get_scroll_page()),
        f64::from(window.get_scroll_upper()),
    )
}

/// «Aprobar» ganó o perdió el foco: ganarlo cuenta como de confianza solo si hubo un Tab real justo antes.
fn on_approve_focus(shared: &Shared, gained: bool) {
    let mut slot = shared.card.borrow_mut();
    if let Some(card) = slot.as_mut() {
        card.focus_trusted = focus_trusted(gained, || {
            card.guard
                .as_ref()
                .is_some_and(|guard| guard.take_real_navigation(REAL_INPUT_MAX_AGE))
        });
    }
}

/// Se revisa cada `TICK` mientras hay tarjeta: guardián, vista, activación y el aspecto de «Aprobar».
fn tick(window: &MainWindow, shared: &Shared) {
    let mut slot = shared.card.borrow_mut();
    let Some(card) = slot.as_mut() else {
        shared.timer.stop();
        return;
    };
    let now = Instant::now();
    let hwnd = hwnd_of(window.window());

    // Guardián nuevo con cada tarjeta y con cada HWND (si la ventana se recrea): se suelta el
    // anterior, se instala y se descarta la marca que hubiera.
    if card.hwnd != hwnd {
        card.guard = None;
        card.view = None;
        card.shown_at = None;
        card.active_since = None;
        card.last_rect = None;
        card.focus_trusted = false;
        card.hwnd = hwnd;
        if let Some(hwnd) = hwnd {
            match InputGuard::install(hwnd) {
                Ok(guard) => {
                    // La marca vieja no cuenta para esta tarjeta; el resultado se tira a propósito.
                    guard.take_real_input(REAL_INPUT_MAX_AGE);
                    guard.take_real_navigation(REAL_INPUT_MAX_AGE);
                    card.guard = Some(guard);
                    card.guard_failed = false;
                }
                Err(error) => {
                    card.guard_failed = true;
                    eprintln!(
                        "dayana-win-ui: sin guardián de entrada, «Aprobar» desactivado ({error})"
                    );
                }
            }
        }
    }

    // Sin HWND más de `NO_HWND_GRACE` no hay forma de comprobar la entrada: se avisa, y una vez a stderr.
    track(&mut card.no_hwnd_since, hwnd.is_none(), now);
    let no_hwnd = card
        .no_hwnd_since
        .is_some_and(|since| now.saturating_duration_since(since) > NO_HWND_GRACE);
    if no_hwnd && !card.no_hwnd_logged {
        card.no_hwnd_logged = true;
        eprintln!("dayana-win-ui: la ventana no tiene HWND, «Aprobar» desactivado");
    }

    // Ventana quieta: el mismo rectángulo que en el tick anterior (A3). Un salto reinicia los dos
    // relojes, así que un traslado bajo el cursor no hereda el tiempo ya contado.
    let rect = hwnd.and_then(|hwnd| window_style::window_rect(hwnd).ok());
    let still = still(rect, card.last_rect);
    card.last_rect = rect;

    // `shown_at` cuenta solo el tiempo seguido a la vista y quieta: si deja de verse o se mueve, la
    // vista se tira y nace otra con el `now` nuevo.
    // shortcut: `shown_at` puede adelantarse un tick (100 ms) al primer fotograma pintado; medirlo
    // con el primer fotograma real cuando haya notificador de render para el renderizador por software.
    let shown = still && hwnd.is_some_and(window_style::is_shown);
    track(&mut card.shown_at, shown, now);
    card.view = match card.shown_at {
        Some(at) => card
            .view
            .take()
            .or_else(|| ApprovalView::new(&card.wire, at)),
        None => None,
    };
    if card.view.is_none() {
        card.shown_at = None;
    }

    // shortcut: una desactivación y reactivación dentro del mismo tick (100 ms) no se ve; mejorarlo
    // con WM_ACTIVATE si se necesita precisión.
    let foreground = still && hwnd.is_some_and(window_style::is_foreground);
    track(&mut card.active_since, foreground, now);

    let seen = seen_end(window);
    let enabled = card.guard.is_some()
        && card.view.is_some()
        && seen
        && match (card.shown_at, card.active_since) {
            (Some(shown), Some(active)) => approve_enabled(
                true,
                now.saturating_duration_since(shown),
                now.saturating_duration_since(active),
            ),
            _ => false,
        };
    window.set_approve_enabled(enabled);

    // Un aviso de pulsación se va a los 3 s o cuando «Aprobar» vuelve a habilitarse.
    if (enabled && !card.was_enabled)
        || card
            .notice
            .is_some_and(|(_, at)| now.saturating_duration_since(at) >= NOTICE_TTL)
    {
        card.notice = None;
    }
    card.was_enabled = enabled;

    let note = if card.guard_failed || no_hwnd {
        NO_GUARD_NOTE
    } else if let Some(error) = card.server_error.as_deref() {
        error
    } else if !seen {
        SCROLL_HINT
    } else {
        match card.notice {
            Some((Notice::Check, _)) => CHECK_NOTE,
            Some((Notice::Press, _)) => PRESS_NOTE,
            None => "",
        }
    };
    window.set_card_note(SharedString::from(note));
}

/// Al pulsar «Aprobar»: reúne los datos y deja que `ApprovalView::approve_with` decide. `geometry` es
/// x, y, ancho y alto del botón en píxeles lógicos de la ventana. Con `None` no se aprueba nada.
fn try_approve(
    window: &MainWindow,
    shared: &Shared,
    geometry: (f32, f32, f32, f32),
    focused: bool,
) -> Option<(u64, [u8; 32], Activation)> {
    let mut slot = shared.card.borrow_mut();
    let card = slot.as_mut()?;
    // Sin guardián no hay entrada que comprobar. Con él, la marca se consume antes que nada más.
    let real = card.guard.as_ref()?.take_real_input(REAL_INPUT_MAX_AGE);
    let (view, hwnd) = (card.view.as_ref()?, card.hwnd?);
    let now = Instant::now();
    // La ventana tiene que seguir viéndose y en primer plano justo ahora, no solo en el último tick.
    if !(window_style::is_foreground(hwnd) && window_style::is_shown(hwnd)) {
        card.notice = Some((Notice::Press, now));
        return None;
    }
    let (x, y, w, h) = geometry;
    let measured = window_style::client_to_screen(hwnd, 0, 0)
        .and_then(|origin| window_style::window_rect(hwnd).map(|rect| (origin, rect)))
        .inspect_err(|error| eprintln!("dayana-win-ui: no se pudo medir la ventana ({error})"))
        .ok()
        .and_then(|(origin, rect)| {
            ScreenRect::from_logical(origin, (x, y), (w, h), window.window().scale_factor())
                .map(|approve_rect| (approve_rect, rect))
        });
    let Some((approve_rect, rect_now)) = measured else {
        card.notice = Some((Notice::Check, now));
        return None;
    };
    // La ventana no se movió desde la marca ni desde el último tick estable (A2).
    let window_unmoved =
        window_unmoved(real.map(|real| real.window_rect), rect_now, card.last_rect);
    let activation = real.map(|real| Activation::from_click(real.click.map(|c| (c.down, c.up))));
    let input = ApproveInput {
        activation,
        approve_rect,
        approve_focused: focused && card.focus_trusted,
        seen_all: seen_end(window),
        active_since: card.active_since,
        window_unmoved,
    };
    let approved = view.approve_with(now, &input).zip(activation);
    if approved.is_none() {
        card.notice = Some((Notice::Press, now));
    }
    approved.map(|((id, digest), activation)| (id, digest, activation))
}

/// Pide Mica en cuanto la ventana nativa existe. Si falla, queda el color sólido (una línea a stderr).
fn apply_backdrop_when_ready(window: Weak<MainWindow>, tries_left: u32) {
    let Some(strong) = window.upgrade() else {
        return;
    };
    match hwnd_of(strong.window()) {
        Some(hwnd) => match window_style::set_backdrop(hwnd, strong.get_dark()) {
            Ok(()) => strong.set_backdrop_active(true),
            Err(error) => eprintln!("dayana-win-ui: sin Mica, queda el color sólido ({error})"),
        },
        None if tries_left > 0 => {
            Timer::single_shot(Duration::from_millis(25), move || {
                apply_backdrop_when_ready(window, tries_left - 1);
            });
        }
        None => eprintln!("dayana-win-ui: sin HWND, queda el color sólido"),
    }
}

/// Todo lo de la sesión con el demonio que vive en el hilo de la interfaz.
struct Session {
    window: DayanaWindow,
    link: RefCell<Box<dyn Link>>,
    /// La aprobación que está en pantalla y los `approve` en vuelo (W-10a C1: lógica pura en
    /// `approval_state`).
    approvals: RefCell<ApprovalState>,
}

thread_local! {
    /// Quién atiende los eventos del demonio; solo se toca en el hilo de la interfaz.
    static HANDLER: RefCell<Option<Rc<Session>>> = const { RefCell::new(None) };
}

impl Session {
    fn error(&self, text: &str) {
        self.window.push_message(Sender::Error, text);
    }

    fn on_event(&self, event: Event) {
        match event {
            Event::Approval(wire) => {
                let action = self.approvals.borrow_mut().on_approval(wire, |wire| {
                    // Sin vista (no es una aprobación normal, D10): no se pinta nada ni se puede aprobar.
                    ApprovalView::new(wire, Instant::now()).is_some()
                });
                match action {
                    ApprovalAction::Show(wire) => {
                        if !self.window.show_approval(&wire) {
                            self.window.hide_card();
                            self.approvals.borrow_mut().clear();
                        }
                    }
                    ApprovalAction::Hide => self.window.hide_card(),
                    // La misma tarjeta otra vez: no reinicia el retardo.
                    ApprovalAction::Ignore => {}
                    // `on_approval` nunca vuelve a mostrar ni da error suelto; eso es del `Reply`.
                    ApprovalAction::ShowAgain(_, _) | ApprovalAction::Error(_) => {}
                }
            }
            Event::Message { role, text } => {
                let sender = match role {
                    MessageRole::Assistant => Sender::Dayana,
                    MessageRole::Error => Sender::Error,
                };
                self.window.push_message(sender, &text);
            }
            Event::Reply { id, ok, error } => {
                let action = self.approvals.borrow_mut().on_reply(id, ok, error);
                match action {
                    // Un `approve` rechazado deja la aprobación pendiente: vuelve con el error.
                    ApprovalAction::ShowAgain(wire, error) => {
                        if !self.window.show_approval_again(&wire, &error) {
                            self.approvals.borrow_mut().clear();
                            self.error(&error);
                        }
                    }
                    // Un `Reply` con error que no era de un `approve` nuestro: error suelto.
                    ApprovalAction::Error(error) => self.error(&error),
                    ApprovalAction::Ignore => {}
                    ApprovalAction::Show(_) | ApprovalAction::Hide => {}
                }
            }
            // El estado y el acento son de la isla (W-10a): la ventana no los pinta y sigue abierta.
            Event::State(_) | Event::Accent(_) => {}
        }
    }

    fn on_closed(&self, error: &LinkError) {
        self.window.hide_card();
        self.approvals.borrow_mut().clear();
        self.error(&error.to_string());
    }
}

/// Muestra la ventana con el enlace ya comprobado y corre hasta que se cierra. La E/S es dúplex: otro
/// hilo espera los eventos en su asa (`Link::reader`) y los pinta con `invoke_from_event_loop`; las
/// llamadas salen desde aquí, sin esperar nunca a la tubería.
pub fn run_session(mut link: Box<dyn Link>) -> Result<(), UiError> {
    let initial = link.take_initial_approval();
    let reader = link.reader();
    let window = DayanaWindow::new()?;
    let session = Rc::new(Session {
        window,
        link: RefCell::new(link),
        approvals: RefCell::new(ApprovalState::new()),
    });
    if let Some(wire) = initial {
        session.on_event(Event::Approval(Some(wire)));
    }

    let s = session.clone();
    session.window.on_send_text(move |text| {
        s.window.push_message(Sender::User, &text);
        if let Err(e) = s.link.borrow_mut().send_text(&text) {
            s.error(&e.to_string());
        }
    });
    let s = session.clone();
    session.window.on_approve(move |id, digest, _activation| {
        let sent = s.link.borrow_mut().approve(id, digest);
        match sent {
            Ok(call) => s.approvals.borrow_mut().note_approve_sent(call, id),
            Err(e) => s.error(&e.to_string()),
        }
    });
    let s = session.clone();
    session.window.on_reject(move |id| {
        if let Err(e) = s.link.borrow_mut().reject(id) {
            s.error(&e.to_string());
        }
    });

    HANDLER.with(|h| *h.borrow_mut() = Some(session.clone()));
    match reader {
        Some(reader) => spawn_reader(reader),
        None => session.error("No se pudo esperar a Dayana en segundo plano."),
    }
    let result = session.window.run();
    // El hilo de eventos sigue esperando en la tubería: al terminar el proceso se cierra solo.
    HANDLER.with(|h| *h.borrow_mut() = None);
    result
}

/// El hilo que espera eventos. Cada uno pasa al hilo de la interfaz por `invoke_from_event_loop`; un
/// fallo cierra el enlace y termina el hilo.
fn spawn_reader(mut reader: Box<dyn Link + Send>) {
    let spawned = std::thread::Builder::new()
        .name("dayana-eventos".to_owned())
        .spawn(move || {
            loop {
                let next = reader.next_event();
                let failed = next.as_ref().err().cloned();
                let delivered = slint::invoke_from_event_loop(move || {
                    HANDLER.with(|h| {
                        let Some(session) = h.borrow().clone() else {
                            return;
                        };
                        match next {
                            Ok(event) => session.on_event(event),
                            Err(error) => session.on_closed(&error),
                        }
                    });
                });
                // Sin bucle de eventos (la ventana se cerró) o con un fallo, no hay más que esperar.
                if failed.is_some() || delivered.is_err() {
                    return;
                }
            }
        });
    if let Err(e) = spawned {
        eprintln!("dayana-win-ui: no se pudo lanzar el hilo de eventos ({e})");
    }
}
