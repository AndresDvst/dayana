//! Pestaña Avisos de Ajustes (MB-05, ADR-42, RF-06.7): los interruptores de batería, disco y voz
//! y los repositorios vigilados de `[alerts].watch_repos` (F5-U11, RF-08.11).

use std::rc::Rc;

use adw::prelude::*;
use dayana_common::config::AlertsConfig;
use dayana_ui::can_add_repo;

use super::{Settings, entry, icon_button};

/// Los widgets de un repositorio vigilado: el texto tal cual y su botón de quitar.
pub(super) struct RepoRow {
    pub(super) entry: adw::EntryRow,
    remove: gtk::Button,
}

/// Los interruptores de `[alerts]`: batería, disco y decirlos en voz alta.
pub(super) struct Switches {
    pub(super) group: adw::PreferencesGroup,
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
        let group = adw::PreferencesGroup::new();
        group.add(&battery);
        group.add(&disk);
        group.add(&speak);
        Switches {
            group,
            battery,
            disk,
            speak,
        }
    }

    /// `(battery, disk, speak)` como están en la pantalla.
    pub(super) fn get(&self) -> (bool, bool, bool) {
        (
            self.battery.is_active(),
            self.disk.is_active(),
            self.speak.is_active(),
        )
    }

    fn set(&self, alerts: &AlertsConfig) {
        self.battery.set_active(alerts.battery);
        self.disk.set_active(alerts.disk);
        self.speak.set_active(alerts.speak);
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
    /// Relee solo `[alerts]` y `[apps]` (tras guardar): las claves que fallaron siguen en sus
    /// campos. Si no se puede releer, la pantalla se queda como está y se da la nota para el
    /// mensaje; el siguiente Guardar sin tocarla conserva lo del archivo (`alerts_draft`,
    /// `apps_to_save`).
    pub(super) fn reload_sections(self: &Rc<Self>) -> Option<String> {
        let read = self.read_config();
        if read.alerts.is_none() {
            *self.alerts_read.borrow_mut() = None;
            self.apps_read.set(None);
            // `with_notes` pone el punto final.
            return Some(read.note.trim_end_matches('.').to_owned());
        }
        self.set_repos(read.alerts);
        self.set_apps(read.apps_off);
        None
    }

    /// Cambia las filas de repositorios por las de `alerts`; `None` = el archivo no se pudo leer.
    pub(super) fn set_repos(self: &Rc<Self>, alerts: Option<AlertsConfig>) {
        // Fuera del préstamo: quitar un widget puede disparar señales que lean `repos`.
        let old: Vec<_> = self.repos.borrow_mut().drain(..).collect();
        for repo in old {
            self.repos_group.remove(&repo.entry);
        }
        for repo in alerts.iter().flat_map(|a| a.watch_repos.iter()) {
            self.push_repo(&repo.to_string());
        }
        // Sin `[alerts]` legible, los de serie; si no se tocan, el archivo conserva lo que pueda.
        self.switches
            .set(alerts.as_ref().unwrap_or(&AlertsConfig::default()));
        // Se guarda entero: es la base de `alerts_to_save` (no pierde `battery`, `disk` ni `speak`).
        *self.alerts_read.borrow_mut() = alerts;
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
