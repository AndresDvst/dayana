//! El personaje de la barra lateral (MB-17a, ADR-47 §3): las capas de MB-13 en dos imágenes
//! superpuestas. La base (cuerpo y ojos) no se mueve nunca; los acentos (`*-symbolic.svg`: arcos,
//! puntos, insignia y «z») llevan el bucle, así que al hablar solo laten los arcos (CC-11.2). Es
//! decorativo: el estado lo dice el texto de al lado, que es lo que lee Orca.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use adw::prelude::*;
use dayana_ui::{character_classes, character_color, character_parts, compose_layers};
use gtk::{gdk, glib};

use super::accent;
use crate::warn;

/// Tamaño en la barra lateral, en píxeles lógicos.
const SIZE: i32 = 56;
/// Píxeles del SVG rasterizado: 56 a escala 2, nítido sin reescalar hacia arriba.
// shortcut: con una escala mayor que 2 se amplía un poco; leer `scale_factor` si llega a usarse.
const RASTER: u32 = 112;

/// Las texturas de un estado: [base, acentos]; `None` si esa parte no tiene capas.
type Textures = [Option<gdk::Texture>; 2];

pub struct Character {
    pub root: gtk::Overlay,
    base: gtk::Image,
    accents: gtk::Image,
    state: RefCell<Option<String>>,
    /// Por clase de estado (la clase decide las capas y el color).
    textures: RefCell<HashMap<String, Textures>>,
    /// Una textura no se pudo dibujar (p. ej., sin el cargador SVG): se avisó y no se reintenta.
    failed: Cell<bool>,
}

// `gtk::Image` con `pixel_size`: fija el tamaño exacto (el widget de imagen escalable crecía hasta la textura).
fn picture() -> gtk::Image {
    gtk::Image::builder()
        .pixel_size(SIZE)
        .can_target(false)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build()
}

impl Character {
    pub fn new() -> Rc<Self> {
        let (base, accents) = (picture(), picture());
        let root = gtk::Overlay::builder()
            .child(&base)
            .can_target(false)
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build();
        root.add_overlay(&accents);
        let character = Rc::new(Self {
            root,
            base,
            accents,
            state: RefCell::new(None),
            textures: RefCell::new(HashMap::new()),
            failed: Cell::new(false),
        });
        // El bucle solo con el personaje en pantalla y con las animaciones del sistema activas.
        let weak = Rc::downgrade(&character);
        let refresh = move || {
            if let Some(c) = weak.upgrade() {
                c.refresh();
            }
        };
        character.root.connect_map({
            let refresh = refresh.clone();
            move |_| refresh()
        });
        character.root.connect_unmap({
            let refresh = refresh.clone();
            move |_| refresh()
        });
        if let Some(settings) = gtk::Settings::default() {
            settings.connect_gtk_enable_animations_notify(move |_| refresh());
        }
        // Otro acento: las texturas guardadas llevan el color viejo.
        let weak = Rc::downgrade(&character);
        accent::subscribe(move || {
            if let Some(c) = weak.upgrade() {
                c.textures.borrow_mut().clear();
                c.refresh();
            }
        });
        character.refresh();
        character
    }

    /// `None`: sin conexión con Dayana.
    pub fn set_state(&self, state: Option<&str>) {
        *self.state.borrow_mut() = state.map(str::to_owned);
        self.refresh();
    }

    fn refresh(&self) {
        let state = self.state.borrow();
        let state = state.as_deref();
        let animations = gtk::Settings::default().is_some_and(|s| s.is_gtk_enable_animations());
        let base = character_classes(state, false);
        let accents = character_classes(state, animations && self.root.is_mapped());
        fn refs(c: &[String]) -> Vec<&str> {
            c.iter().map(String::as_str).collect()
        }
        self.base.set_css_classes(&refs(&base));
        self.accents.set_css_classes(&refs(&accents));
        let Some(key) = base.first() else {
            self.base.set_paintable(None::<&gdk::Paintable>);
            self.accents.set_paintable(None::<&gdk::Paintable>);
            return;
        };
        let cached = self.textures.borrow().get(key).cloned();
        let [base, accents] = cached.unwrap_or_else(|| {
            let (base_layers, accent_layers) = character_parts(state);
            let made = [
                self.texture(&base_layers, state),
                self.texture(&accent_layers, state),
            ];
            self.textures.borrow_mut().insert(key.clone(), made.clone());
            made
        });
        // Sin textura se queda vacío: el estado sigue en el texto.
        self.base.set_paintable(base.as_ref());
        self.accents.set_paintable(accents.as_ref());
    }

    /// Las capas `layers` compuestas y rasterizadas a [`RASTER`] píxeles; `None` sin capas o si no
    /// se puede dibujar (avisado una sola vez).
    fn texture(&self, layers: &[&str], state: Option<&str>) -> Option<gdk::Texture> {
        if layers.is_empty() || self.failed.get() {
            return None;
        }
        let made = compose_layers(layers, &character_color(state, accent::current()))
            .map_err(|e| format!("el color del personaje no es un #RRGGBB válido: {e:?}"))
            .and_then(|svg| rasterize(&svg, RASTER));
        match made {
            Ok(texture) => Some(texture),
            Err(why) => {
                self.failed.set(true);
                warn(&format!("{why}; el estado sigue en texto"));
                None
            }
        }
    }
}

/// `svg` rasterizado a `px` píxeles de lado.
fn rasterize(svg: &str, px: u32) -> Result<gdk::Texture, String> {
    let sized = svg.replacen("<svg ", &format!("<svg width=\"{px}\" height=\"{px}\" "), 1);
    gdk::Texture::from_bytes(&glib::Bytes::from_owned(sized.into_bytes()))
        .map_err(|e| format!("no se pudo dibujar el personaje: {e}"))
}

/// Tamaño del avatar de las burbujas de Dayana (ADR-47 §1), y sus píxeles a escala 2.
const AVATAR: i32 = 32;
const AVATAR_RASTER: u32 = 64;

thread_local! {
    /// `[avatar.svg, avatar-alert.svg]`, dibujados una vez por proceso: todas las burbujas
    /// comparten la misma textura. `None` si no se pudo dibujar (avisado una vez).
    static AVATARS: [Option<gdk::Texture>; 2] = [
        include_str!("../../../../extension/dayana@andresdvst.github.io/character/avatar.svg"),
        include_str!("../../../../extension/dayana@andresdvst.github.io/character/avatar-alert.svg"),
    ]
    .map(|svg| match rasterize(svg, AVATAR_RASTER) {
        Ok(texture) => Some(texture),
        Err(why) => {
            warn(&format!("{why}; las burbujas siguen sin avatar"));
            None
        }
    });
}

/// El avatar quieto de 32 px de una burbuja de Dayana; `alert` es el de la aprobación. Decorativo:
/// el lector de pantalla lee el texto de la burbuja.
pub fn avatar(alert: bool) -> gtk::Image {
    let picture = gtk::Image::builder()
        .pixel_size(AVATAR)
        .can_target(false)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    AVATARS.with(|avatars| picture.set_paintable(avatars[usize::from(alert)].as_ref()));
    picture
}
