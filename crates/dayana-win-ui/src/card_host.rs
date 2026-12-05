//! W-10a C2 (#43, RF-05): la tarjeta de aprobación como lógica propia, sobre un rasgo mínimo de
//! ventana (`CardWindow`). Movida tal cual desde `ui`: mismas guardas (retardo, *digest*, entrada
//! real, O-1, ADR-64, M10) y mismo estado. Solo existe en Windows.
//!
//! La decisión de aprobar es de [`ApprovalView::approve_with`]; aquí se reúnen sus datos: el
//! `InputGuard` (marca de entrada real), la geometría de «Aprobar», el foco, el final del texto visto
//! y la activación de la ventana. Que el botón se vea habilitado es solo visual: al pulsar se decide
//! de nuevo.

use std::cell::RefCell;
use std::num::{NonZeroIsize, NonZeroU64};
use std::rc::Rc;
use std::time::{Duration, Instant};

use dayana_common::dbus_api::ApprovalWire;
use dayana_common::ui_text::{SCROLL_HINT, approve_enabled, seen_all};
use dayana_win32::input_guard::InputGuard;
use dayana_win32::window_style;

use slint::{SharedString, Timer, TimerMode, Weak};

use crate::{
    Activation, ApprovalView, ApproveInput, REAL_INPUT_MAX_AGE, ScreenRect, focus_trusted, still,
    track, window_unmoved,
};

/// El HWND de la ventana nativa; `None` mientras winit no la haya creado.
pub(crate) fn hwnd_of(window: &slint::Window) -> Option<NonZeroIsize> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    window
        .window_handle()
        .window_handle()
        .ok()
        .and_then(|handle| match handle.as_raw() {
            RawWindowHandle::Win32(win32) => Some(win32.hwnd),
            _ => None,
        })
}

/// El final del texto visto, según la regla que vive en Rust (`ui_text::seen_all`).
fn seen_end<W: CardWindow>(window: &W) -> bool {
    seen_all(
        f64::from(window.scroll_value()),
        f64::from(window.scroll_page()),
        f64::from(window.scroll_upper()),
    )
}

/// El rasgo mínimo que la tarjeta necesita de la ventana: los *getters* y *setters* que usa y su
/// `slint::Window`. Lo implementan `MainWindow` e `IslandWindow`. `StrongHandle` viene de Slint: `Weak<W>` lo exige.
pub(crate) trait CardWindow: slint::StrongHandle {
    fn set_card_visible(&self, visible: bool);
    fn set_approve_enabled(&self, enabled: bool);
    fn set_card_note(&self, note: SharedString);
    fn set_card_title(&self, title: SharedString);
    fn set_card_text(&self, text: SharedString);
    fn card_serial(&self) -> i32;
    fn set_card_serial(&self, serial: i32);
    fn scroll_value(&self) -> f32;
    fn scroll_page(&self) -> f32;
    fn scroll_upper(&self) -> f32;
    fn slint_window(&self) -> &slint::Window;
}

/// Implementa [`CardWindow`] sobre una ventana generada por Slint con las propiedades de la tarjeta.
macro_rules! impl_card_window {
    ($window:ty) => {
        impl $crate::card_host::CardWindow for $window {
            fn set_card_visible(&self, visible: bool) {
                <$window>::set_card_visible(self, visible);
            }
            fn set_approve_enabled(&self, enabled: bool) {
                <$window>::set_approve_enabled(self, enabled);
            }
            fn set_card_note(&self, note: slint::SharedString) {
                <$window>::set_card_note(self, note);
            }
            fn set_card_title(&self, title: slint::SharedString) {
                <$window>::set_card_title(self, title);
            }
            fn set_card_text(&self, text: slint::SharedString) {
                <$window>::set_card_text(self, text);
            }
            fn card_serial(&self) -> i32 {
                <$window>::get_card_serial(self)
            }
            fn set_card_serial(&self, serial: i32) {
                <$window>::set_card_serial(self, serial);
            }
            fn scroll_value(&self) -> f32 {
                <$window>::get_scroll_value(self)
            }
            fn scroll_page(&self) -> f32 {
                <$window>::get_scroll_page(self)
            }
            fn scroll_upper(&self) -> f32 {
                <$window>::get_scroll_upper(self)
            }
            fn slint_window(&self) -> &slint::Window {
                slint::ComponentHandle::window(self)
            }
        }
    };
}
pub(crate) use impl_card_window;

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

/// El estado de la tarjeta y su temporizador, sobre una ventana `W`.
pub(crate) struct CardHost<W: CardWindow> {
    card: RefCell<Option<CardState>>,
    timer: Timer,
    window: Weak<W>,
    /// En la ventana `--sudo`, su id: la tarjeta es solo la de esa petición. `None`, las `normal`.
    sudo: Option<NonZeroU64>,
}

impl<W: CardWindow + 'static> CardHost<W> {
    /// Crea el estado de la tarjeta, ligado a `window` (aún sin callbacks).
    pub(crate) fn new(window: Weak<W>) -> Self {
        Self {
            card: RefCell::new(None),
            timer: Timer::default(),
            window,
            sudo: None,
        }
    }

    /// El de la ventana `--sudo <own>` (W-08a, ADR-66).
    pub(crate) fn for_sudo(window: Weak<W>, own: NonZeroU64) -> Self {
        Self {
            sudo: Some(own),
            ..Self::new(window)
        }
    }

    /// «Aprobar» ganó o perdió el foco: ganarlo cuenta como de confianza solo si hubo un Tab real justo antes.
    pub(crate) fn on_approve_focus(&self, gained: bool) {
        let mut slot = self.card.borrow_mut();
        if let Some(card) = slot.as_mut() {
            card.focus_trusted = focus_trusted(gained, || {
                card.guard
                    .as_ref()
                    .is_some_and(|guard| guard.take_real_navigation(REAL_INPUT_MAX_AGE))
            });
        }
    }

    /// Al pulsar «Aprobar»: reúne los datos y deja que `ApprovalView::approve_with` decida. `geometry`
    /// es x, y, ancho y alto del botón en píxeles lógicos de la ventana. Con `None` no se aprueba nada.
    pub(crate) fn try_approve(
        &self,
        geometry: (f32, f32, f32, f32),
        focused: bool,
    ) -> Option<(u64, [u8; 32], Activation)> {
        let window = self.window.upgrade()?;
        let mut slot = self.card.borrow_mut();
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
            .inspect_err(|error| {
                crate::diag!("dayana-win-ui: no se pudo medir la ventana ({error})")
            })
            .ok()
            .and_then(|(origin, rect)| {
                ScreenRect::from_logical(
                    origin,
                    (x, y),
                    (w, h),
                    window.slint_window().scale_factor(),
                )
                .map(|approve_rect| (approve_rect, rect))
            });
        let Some((approve_rect, rect_now)) = measured else {
            card.notice = Some((Notice::Check, now));
            return None;
        };
        // La ventana no se movió desde la marca ni desde el último tick estable (A2).
        let window_unmoved =
            window_unmoved(real.map(|real| real.window_rect), rect_now, card.last_rect);
        let activation =
            real.map(|real| Activation::from_click(real.click.map(|c| (c.down, c.up))));
        let input = ApproveInput {
            activation,
            approve_rect,
            approve_focused: focused && card.focus_trusted,
            seen_all: seen_end(&window),
            active_since: card.active_since,
            window_unmoved,
        };
        let approved = view.approve_with(now, &input).zip(activation);
        if approved.is_none() {
            card.notice = Some((Notice::Press, now));
        }
        approved.map(|((id, digest), activation)| (id, digest, activation))
    }

    /// La vista que le toca a esta ventana, o `None` si no es suya.
    fn view(sudo: Option<NonZeroU64>, wire: &ApprovalWire, at: Instant) -> Option<ApprovalView> {
        match sudo {
            Some(own) => ApprovalView::sudo(wire, own, at),
            None => ApprovalView::new(wire, at),
        }
    }

    /// Muestra la tarjeta de una aprobación normal (o la de `sudo` en su ventana); una nueva sustituye a la anterior. `false` si no
    /// tiene vista (no es `Normal` o no trae id): no se muestra nada y quien llama decide.
    #[must_use = "con `false` no se mostró nada y quien llama debe decidir qué hacer"]
    pub(crate) fn show_approval(self: &Rc<Self>, wire: &ApprovalWire) -> bool {
        self.show(wire, None)
    }

    /// Vuelve a mostrar una tarjeta que el servidor no aceptó al aprobar (D9): el retardo de «Aprobar»
    /// empieza otra vez y el error se ve bajo el texto.
    #[must_use = "con `false` no se mostró nada y quien llama debe decidir qué hacer"]
    pub(crate) fn show_approval_again(self: &Rc<Self>, wire: &ApprovalWire, error: &str) -> bool {
        self.show(wire, Some(error.to_owned()))
    }

    fn show(self: &Rc<Self>, wire: &ApprovalWire, server_error: Option<String>) -> bool {
        let Some(window) = self.window.upgrade() else {
            return false;
        };
        // Solo para validar y leer lo que se pinta; la vista de verdad nace al verse la ventana.
        let Some(probe) = Self::view(self.sudo, wire, Instant::now()) else {
            return false;
        };
        let card = probe.card();
        // Soltar la tarjeta anterior suelta su guardián antes de que se instale otro.
        *self.card.borrow_mut() = Some(CardState {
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
        window.set_card_title(SharedString::from(&card.title));
        window.set_card_text(SharedString::from(&card.text));
        window.set_card_note(SharedString::default());
        window.set_approve_enabled(false);
        window.set_card_serial(window.card_serial().wrapping_add(1));
        window.set_card_visible(true);
        self.start_tick();
        true
    }

    /// Arranca el temporizador: cada `TICK` revisa el guardián, la vista, la activación y el aspecto
    /// de «Aprobar». Se guarda con `Rc::downgrade` para no retener el estado desde el bucle de eventos.
    fn start_tick(self: &Rc<Self>) {
        let weak_window = self.window.clone();
        let weak_host = Rc::downgrade(self);
        self.timer.start(TimerMode::Repeated, TICK, move || {
            if let (Some(window), Some(host)) = (weak_window.upgrade(), weak_host.upgrade()) {
                host.tick(&window);
            }
        });
    }

    /// Se revisa cada `TICK` mientras hay tarjeta: guardián, vista, activación y el aspecto de «Aprobar».
    fn tick(&self, window: &W) {
        let mut slot = self.card.borrow_mut();
        let Some(card) = slot.as_mut() else {
            self.timer.stop();
            return;
        };
        let now = Instant::now();
        let hwnd = hwnd_of(window.slint_window());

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
                        crate::diag!(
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
            crate::diag!("dayana-win-ui: la ventana no tiene HWND, «Aprobar» desactivado");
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
                .or_else(|| Self::view(self.sudo, &card.wire, at)),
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

    /// El id de la tarjeta en pantalla, si la hay.
    pub(crate) fn card_id(&self) -> Option<u64> {
        self.card.borrow().as_ref().map(|card| card.id)
    }

    /// Oculta la tarjeta y suelta el estado (también el guardián de entrada).
    pub(crate) fn hide(&self) {
        self.timer.stop();
        *self.card.borrow_mut() = None;
        if let Some(window) = self.window.upgrade() {
            window.set_card_visible(false);
            window.set_approve_enabled(false);
            window.set_card_note(SharedString::default());
        }
    }
}
