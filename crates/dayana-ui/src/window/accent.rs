//! El color de acento de la ventana (W-P5, RF-06.9, ADR-74): un segundo proveedor de CSS, después
//! del de `style.css` y con su mismo interruptor de Contraste alto (D-60), más el color que usa el
//! personaje. Todo va en el hilo de GTK.

use std::cell::{Cell, RefCell};

use dayana_common::accent::{Accent, Rgb, VIOLET};
use dayana_ui::{accent_css, accent_to_apply, rgb_from_unit};
use gtk::gdk;

use crate::warn;

/// El proveedor y la pantalla donde se pone; solo hay uno por proceso (`install`).
struct Target {
    display: gdk::Display,
    provider: gtk::CssProvider,
}

#[derive(Default)]
struct State {
    target: RefCell<Option<Target>>,
    /// El de `[ui] accent`; `None` hasta el primer `Accent` del demonio (manda el violeta de `style.css`).
    accent: Cell<Option<Accent>>,
    /// `style.css` está puesto (no hay Contraste alto): sin él no hay acento.
    custom_css: Cell<bool>,
    attached: Cell<bool>,
    /// Quien pinta con el acento (el personaje) y debe repintarse al cambiar.
    listeners: RefCell<Vec<Box<dyn Fn()>>>,
}

thread_local! {
    static STATE: State = State::default();
}

/// Registra el proveedor del acento y sigue el acento del sistema; una sola vez, desde `load_theme`.
pub fn install(display: gdk::Display, provider: gtk::CssProvider) {
    provider.connect_parsing_error(|_, section, error| {
        warn(&format!(
            "acento de la ventana: {error} ({})",
            section.to_str()
        ));
    });
    STATE.with(|s| *s.target.borrow_mut() = Some(Target { display, provider }));
    adw::StyleManager::default().connect_accent_color_rgba_notify(|_| {
        if STATE.with(|s| s.accent.get()) == Some(Accent::System) {
            changed();
        }
    });
}

/// `style.css` se puso o se quitó (Contraste alto): el acento va con él.
pub fn set_custom_css(on: bool) {
    STATE.with(|s| s.custom_css.set(on));
    changed();
}

/// El acento que manda el demonio.
pub fn set(accent: Accent) {
    STATE.with(|s| s.accent.set(Some(accent)));
    changed();
}

/// Para repintar cuando cambie el color.
pub fn subscribe(listener: impl Fn() + 'static) {
    STATE.with(|s| s.listeners.borrow_mut().push(Box::new(listener)));
}

/// El color que se pinta ahora: el del acento elegido o, sin acento (no ha llegado o hay Contraste
/// alto), el violeta de serie.
pub fn current() -> Rgb {
    STATE.with(applied).unwrap_or(VIOLET)
}

/// Lo que va encima de `style.css` (ver `accent_to_apply`).
fn applied(s: &State) -> Option<Rgb> {
    let manager = adw::StyleManager::default();
    let system = manager.is_system_supports_accent_colors().then(|| {
        let c = manager.accent_color_rgba();
        rgb_from_unit(c.red(), c.green(), c.blue())
    });
    accent_to_apply(s.accent.get(), s.custom_css.get(), system)
}

/// Pone, cambia o quita el CSS del acento y avisa a quien pinta con él.
fn changed() {
    STATE.with(|s| {
        if let Some(Target { display, provider }) = s.target.borrow().as_ref() {
            match applied(s) {
                Some(color) => {
                    provider.load_from_data(&accent_css(color));
                    if !s.attached.replace(true) {
                        gtk::style_context_add_provider_for_display(
                            display,
                            provider,
                            // Por encima del de `style.css`, sin depender del orden de inserción.
                            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1,
                        );
                    }
                }
                None => {
                    if s.attached.replace(false) {
                        gtk::style_context_remove_provider_for_display(display, provider);
                    }
                }
            }
        }
        for listener in s.listeners.borrow().iter() {
            listener();
        }
    });
}
