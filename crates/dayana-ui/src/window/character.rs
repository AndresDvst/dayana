//! El personaje de la barra lateral (MB-17a, ADR-47 §3): las capas de MB-13 compuestas en un SVG
//! por estado ([`compose_character`]) y cargadas en una textura. Es decorativo: el estado lo dice
//! el texto de al lado, que es lo que lee Orca.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use adw::prelude::*;
use dayana_ui::{character_classes, compose_character, state_color};
use gtk::{gdk, glib};

use crate::warn;

/// Tamaño en la barra lateral, en píxeles lógicos.
const SIZE: i32 = 56;
/// Píxeles del SVG rasterizado: 56 a escala 2, nítido sin reescalar hacia arriba.
// shortcut: con una escala mayor que 2 se amplía un poco; leer `scale_factor` si llega a usarse.
const RASTER: u32 = 112;

pub struct Character {
    pub root: gtk::Picture,
    state: RefCell<Option<String>>,
    /// Una textura por clase de estado (la clase decide las capas y el color).
    textures: RefCell<HashMap<String, gdk::Texture>>,
}

impl Character {
    pub fn new() -> Rc<Self> {
        let root = gtk::Picture::builder()
            .width_request(SIZE)
            .height_request(SIZE)
            .content_fit(gtk::ContentFit::Contain)
            .can_shrink(true)
            .can_target(false)
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build();
        let character = Rc::new(Self {
            root,
            state: RefCell::new(None),
            textures: RefCell::new(HashMap::new()),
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
        let animations = gtk::Settings::default().is_some_and(|s| s.is_gtk_enable_animations());
        let classes = character_classes(state.as_deref(), animations && self.root.is_mapped());
        let refs: Vec<&str> = classes.iter().map(String::as_str).collect();
        self.root.set_css_classes(&refs);
        let Some(key) = classes.first() else {
            return;
        };
        let cached = self.textures.borrow().get(key).cloned();
        let texture = cached.or_else(|| {
            let texture = texture(state.as_deref())?;
            self.textures
                .borrow_mut()
                .insert(key.clone(), texture.clone());
            Some(texture)
        });
        // Sin textura se queda vacío: el estado sigue en el texto.
        self.root.set_paintable(texture.as_ref());
    }
}

/// El SVG compuesto del estado, rasterizado a [`RASTER`] píxeles.
fn texture(state: Option<&str>) -> Option<gdk::Texture> {
    let svg = match compose_character(state, state_color(state)) {
        Ok(svg) => svg,
        Err(e) => {
            warn(&format!(
                "el personaje tiene un color fuera de la tabla: {e:?}"
            ));
            return None;
        }
    };
    let sized = svg.replacen(
        "<svg ",
        &format!("<svg width=\"{RASTER}\" height=\"{RASTER}\" "),
        1,
    );
    match gdk::Texture::from_bytes(&glib::Bytes::from_owned(sized.into_bytes())) {
        Ok(texture) => Some(texture),
        Err(e) => {
            warn(&format!("no se pudo dibujar el personaje: {e}"));
            None
        }
    }
}
