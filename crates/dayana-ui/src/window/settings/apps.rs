//! Pestaña Apps de Ajustes (MB-05, ADR-42, ADR-43, CC-11.8): un interruptor por app de
//! `[apps] off`, por secciones. Encendido = permitida.

use adw::prelude::*;
use dayana_common::config::{App, AppsOff};
use dayana_ui::{ALWAYS_ON, AppSection, app_label, apps_in, apps_to_show, section_title};

use super::accounts::Account;
use super::{Settings, text};

/// `(pestaña, un interruptor por app en el orden de App::ALL, aviso de [apps] ilegible)`.
/// Se ven por secciones (CC-11.8) y, debajo, «Siempre activas» sin interruptor. La fila de la
/// cuenta de Google (MB-11) va encima de los interruptores de «Cuentas de Google».
pub(super) fn widgets(account: &Account) -> (gtk::Box, Vec<adw::SwitchRow>, gtk::Label) {
    let warn = text(
        "No se pudo leer qué apps estaban apagadas en config.toml: se muestran todas apagadas y, \
         si guardas, se guardarán así salvo las que enciendas.",
        &["warning"],
    );
    warn.set_wrap(true);
    warn.set_visible(false);
    let body = gtk::Box::new(gtk::Orientation::Vertical, 18);
    body.append(&warn);
    body.append(
        &adw::PreferencesGroup::builder()
            .description("Lo que apagues aquí, Dayana no lo usa ni con aprobación.")
            .build(),
    );
    let switches: Vec<adw::SwitchRow> = App::ALL
        .into_iter()
        .map(|app| {
            // El título es también su nombre accesible.
            adw::SwitchRow::builder()
                .title(app_label(app))
                .use_markup(false)
                .build()
        })
        .collect();
    for section in AppSection::ALL {
        let group = adw::PreferencesGroup::builder()
            .title(section_title(section))
            .build();
        if section == AppSection::Google {
            group.add(&account.row);
            group.add(&account.note);
        }
        for app in apps_in(section) {
            // Sin fallo mudo: `app as usize` es la posición de `app` en App::ALL (la macro
            // `apps!` declara los dos con la misma lista; lo prueba `cada_app_*` en config.rs),
            // y `switches` tiene una fila por cada una.
            group.add(&switches[app as usize]);
        }
        body.append(&group);
    }
    let always = adw::PreferencesGroup::builder()
        .title("Siempre activas")
        .build();
    for name in ALWAYS_ON {
        // Sin interruptor ni activación: el subtítulo dice, también al lector de pantalla, que
        // no se puede apagar.
        always.add(
            &adw::ActionRow::builder()
                .title(*name)
                .subtitle("No se puede apagar")
                .use_markup(false)
                .activatable(false)
                .build(),
        );
    }
    body.append(&always);
    (body, switches, warn)
}

impl Settings {
    /// Pone los interruptores según el `[apps]` leído (`None` = no se pudo leer).
    pub(super) fn set_apps(&self, read: Option<AppsOff>) {
        let view = apps_to_show(read);
        for (app, switch) in App::ALL.into_iter().zip(&self.app_switches) {
            switch.set_active(!view.shown.is_off(app));
        }
        self.apps_warn.set_visible(view.warn);
    }

    /// Las apps apagadas en la pantalla.
    pub(super) fn apps_shown(&self) -> AppsOff {
        App::ALL
            .into_iter()
            .zip(&self.app_switches)
            .filter(|(_, switch)| !switch.is_active())
            .fold(AppsOff::default(), |off, (app, _)| off.with(app))
    }
}
