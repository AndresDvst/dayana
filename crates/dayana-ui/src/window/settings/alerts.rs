//! Pestaña Avisos de Ajustes (MB-05, ADR-42, RF-06.7): los interruptores de batería, disco y voz
//! y los repositorios vigilados de `[alerts].watch_repos` (F5-U11, RF-08.11).

use std::rc::Rc;

use adw::prelude::*;
use dayana_common::accent::Accent;
use dayana_common::config::{AlertsConfig, AppsOff};
use dayana_common::island::IslandPosition;
use dayana_ui::{
    ACCENTS, AlertSwitches, ISLAND_POSITIONS, accent_choice, accent_index, can_add_repo,
    island_position_at, island_position_index,
};

use super::{Settings, entry, icon_button, text};
use crate::warn;

/// Los widgets de un repositorio vigilado: el texto tal cual y su botón de quitar.
pub(super) struct RepoRow {
    pub(super) entry: adw::EntryRow,
    remove: gtk::Button,
}

/// Los interruptores de `[alerts]`: batería, disco y decirlos en voz alta, con el aviso de un
/// `[alerts]` ilegible encima.
pub(super) struct Switches {
    pub(super) group: adw::PreferencesGroup,
    warn: gtk::Label,
    battery: adw::SwitchRow,
    disk: adw::SwitchRow,
    speak: adw::SwitchRow,
}

impl Switches {
    pub(super) fn new() -> Switches {
        // El título es también su nombre accesible.
        let switch = |title: &str| {
            adw::SwitchRow::builder()
                .title(title)
                .use_markup(false)
                .build()
        };
        let (battery, disk, speak) = (
            switch("Avisos de batería"),
            switch("Avisos de disco lleno"),
            switch("Decir los avisos en voz alta"),
        );
        let warn = text(
            "No se pudieron leer los avisos de config.toml: se muestran los de serie. Si no los \
             tocas, al guardar se conserva lo que se pueda del archivo.",
            &["warning"],
        );
        warn.set_wrap(true);
        warn.set_margin_bottom(12);
        warn.set_visible(false);
        let group = adw::PreferencesGroup::new();
        group.add(&warn);
        group.add(&battery);
        group.add(&disk);
        group.add(&speak);
        Switches {
            group,
            warn,
            battery,
            disk,
            speak,
        }
    }

    /// Como están en la pantalla.
    pub(super) fn get(&self) -> AlertSwitches {
        AlertSwitches {
            battery: self.battery.is_active(),
            disk: self.disk.is_active(),
            speak: self.speak.is_active(),
        }
    }

    /// Los de `alerts`, o los de serie con el aviso si no se pudo leer.
    fn set(&self, alerts: Option<&AlertsConfig>) {
        let shown = alerts.map_or_else(AlertSwitches::default, AlertSwitches::from);
        self.battery.set_active(shown.battery);
        self.disk.set_active(shown.disk);
        self.speak.set_active(shown.speak);
        self.warn.set_visible(alerts.is_none());
    }
}

/// El grupo de los repositorios (sus filas se añaden después) y el botón de añadir.
pub(super) fn widgets() -> (adw::PreferencesGroup, gtk::Button) {
    let group = adw::PreferencesGroup::builder()
        .title("Repositorios vigilados")
        .description(
            "Dayana avisa de lo nuevo en ellos. Uno por fila, como mucho 10: \
             github:dueño/repo o gitlab:grupo/proyecto.",
        )
        .build();
    let add = gtk::Button::builder()
        .label("Añadir repositorio")
        .halign(gtk::Align::Start)
        .build();
    (group, add)
}

impl Settings {
    /// Pone Avisos y Apps según lo leído; `None` = `config.toml` no se pudo leer (con los dos
    /// avisos y, en Apps, todas apagadas).
    pub(super) fn set_sections(self: &Rc<Self>, sections: Option<(AlertsConfig, AppsOff)>) {
        self.sections_read.set(sections.is_some());
        let (alerts, apps_off) = sections.unzip();
        self.set_repos(alerts.as_ref());
        self.switches.set(alerts.as_ref());
        self.set_apps(apps_off);
    }

    /// Relee `[alerts]` y `[apps]` tras guardar (las claves que fallaron siguen en sus campos).
    /// Si no se puede releer, las filas de repositorios se quedan, Apps pasa a todas apagadas y
    /// las dos pestañas avisan: el siguiente Guardar escribe lo que se ve (`apps_merge`). Se da la
    /// nota para el mensaje.
    pub(super) fn reload_sections(self: &Rc<Self>) -> Option<String> {
        let read = self.read_config();
        if read.sections.is_some() {
            self.set_sections(read.sections);
            // Lo que haya en el archivo ahora, para que `loaded` no quede en `Top` si decía otra.
            self.set_island_position(read.island_position);
            self.set_accent(read.accent);
            return None;
        }
        self.sections_read.set(false);
        self.switches.warn.set_visible(true);
        self.set_apps(None);
        // `with_notes` pone el punto final.
        Some(read.note.trim_end_matches('.').to_owned())
    }

    /// Cambia las filas de repositorios por las de `alerts` (ninguna con `None`).
    fn set_repos(self: &Rc<Self>, alerts: Option<&AlertsConfig>) {
        // Fuera del préstamo: quitar un widget puede disparar señales que lean `repos`.
        let old: Vec<_> = self.repos.borrow_mut().drain(..).collect();
        for repo in old {
            self.repos_group.remove(&repo.entry);
        }
        for repo in alerts.iter().flat_map(|a| a.watch_repos.iter()) {
            self.push_repo(&repo.to_string());
        }
        self.relayout_repos();
    }

    /// Las filas de repositorios como están ahora, tal cual (vacías incluidas).
    pub(super) fn repo_texts(&self) -> Vec<String> {
        self.repos
            .borrow()
            .iter()
            .map(|r| r.entry.text().to_string())
            .collect()
    }

    /// Añade la fila de un repositorio al final; al escribir se le quita la marca de error.
    pub(super) fn push_repo(self: &Rc<Self>, text: &str) {
        let entry = entry("Repositorio", text);
        let remove = icon_button("user-trash-symbolic", "Quitar");
        remove.set_valign(gtk::Align::Center);
        entry.add_suffix(&remove);
        entry.connect_changed(|e| e.remove_css_class("error"));
        let row = Rc::new(RepoRow { entry, remove });
        let (this, weak_row) = (Rc::downgrade(self), Rc::downgrade(&row));
        row.remove.connect_clicked(move |_| {
            if let (Some(this), Some(row)) = (this.upgrade(), weak_row.upgrade()) {
                this.repos.borrow_mut().retain(|r| !Rc::ptr_eq(r, &row));
                this.repos_group.remove(&row.entry);
                this.relayout_repos();
            }
        });
        self.repos_group.add(&row.entry);
        self.repos.borrow_mut().push(row);
    }

    /// El número y el nombre accesible de cada repositorio, y si cabe otro. La lista puede
    /// quedar vacía.
    pub(super) fn relayout_repos(&self) {
        let repos = self.repos.borrow();
        for (i, repo) in repos.iter().enumerate() {
            let title = format!("Repositorio {}", i + 1);
            repo.entry.set_title(&title);
            // `adw::EntryRow` solo es `Accessible` con `gtk_v4_10` en adw: se pasa por `Widget`.
            repo.entry
                .upcast_ref::<gtk::Widget>()
                .update_property(&[gtk::accessible::Property::Label(&title)]);
            let remove = format!("Quitar el repositorio {}", i + 1);
            repo.remove.set_tooltip_text(Some(&remove));
            repo.remove
                .update_property(&[gtk::accessible::Property::Label(&remove)]);
        }
        self.add_repo.set_sensitive(can_add_repo(repos.len()));
    }
}

/// El grupo «Apariencia» de Avisos: el borde de la isla (W-P8, RF-06.12) y el color de acento (W-P5, RF-06.9).
pub(super) fn island_widgets() -> (adw::PreferencesGroup, adw::ComboRow, adw::ComboRow) {
    let row = super::combo(
        "Posición de la isla",
        &ISLAND_POSITIONS.map(|(_, l)| l),
        island_position_index(IslandPosition::default()),
    );
    let accent = super::combo(
        "Color de acento",
        &ACCENTS.map(|(_, l)| l),
        accent_index(Accent::default()).unwrap_or(gtk::INVALID_LIST_POSITION),
    );
    accent.set_subtitle("Con Contraste alto se usan los colores del sistema");
    let group = adw::PreferencesGroup::builder().title("Apariencia").build();
    group.add(&row);
    group.add(&accent);
    (group, row, accent)
}

impl Settings {
    /// La posición elegida; con un desplegable sin elección, la ya cargada (no se escribe nada que
    /// nadie eligió) y un aviso.
    pub(super) fn island_position_choice(&self) -> IslandPosition {
        island_position_at(self.island.selected()).unwrap_or_else(|| {
            warn("Ajustes: el desplegable de la isla no tiene elección; se deja la cargada");
            self.loaded.borrow().island_position
        })
    }

    pub(super) fn set_island_position(&self, position: IslandPosition) {
        self.island.set_selected(island_position_index(position));
    }

    /// El acento elegido; si la fila no tiene elección (un `#RRGGBB` del archivo que la lista no
    /// trae), el ya cargado: no se escribe nada que nadie eligió.
    // shortcut: un #RRGGBB escrito a mano no tiene fila; si se pide, una fila «Personalizado».
    pub(super) fn accent_choice(&self) -> Accent {
        accent_choice(self.accent.selected(), self.loaded.borrow().accent)
    }

    pub(super) fn set_accent(&self, accent: Accent) {
        self.accent
            .set_selected(accent_index(accent).unwrap_or(gtk::INVALID_LIST_POSITION));
    }
}
