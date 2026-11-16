//! Pestaña Apps de Ajustes (MB-05, ADR-42, ADR-43): un interruptor por app de `[apps] off`.
//! Encendido = permitida.

use adw::prelude::*;
use dayana_common::config::{App, AppsOff};
use dayana_ui::apps_to_show;

use super::{Settings, text};

/// El nombre de cada app en Ajustes. Sin `_ =>`: una app nueva no compila sin su nombre.
fn label(app: App) -> &'static str {
    match app {
        App::Music => "Música",
        App::Apps => "Abrir apps",
        App::WifiBluetooth => "Wi-Fi y Bluetooth",
        App::ClaudeCode => "Claude Code",
        App::Screen => "Pantalla",
        App::Meet => "Meet",
        App::Terminal => "Terminal",
        App::Calendar => "Calendario",
        App::Github => "GitHub",
        App::Gitlab => "GitLab",
    }
}

/// `(grupo, un interruptor por app en el orden de App::ALL, aviso de [apps] ilegible)`.
pub(super) fn widgets() -> (adw::PreferencesGroup, Vec<adw::SwitchRow>, gtk::Label) {
    let warn = text(
        "No se pudo leer qué apps estaban apagadas en config.toml: se muestran todas apagadas y, \
         si guardas, se guardarán así salvo las que enciendas.",
        &["warning"],
    );
    warn.set_wrap(true);
    warn.set_margin_bottom(12);
    warn.set_visible(false);
    let group = adw::PreferencesGroup::builder()
        .description("Lo que apagues aquí, Dayana no lo usa ni con aprobación.")
        .build();
    group.add(&warn);
    let switches: Vec<adw::SwitchRow> = App::ALL
        .into_iter()
        .map(|app| {
            // El título es también su nombre accesible.
            adw::SwitchRow::builder()
                .title(label(app))
                .use_markup(false)
                .build()
        })
        .collect();
    for switch in &switches {
        group.add(switch);
    }
    (group, switches, warn)
}

impl Settings {
    /// Pone los interruptores según el `[apps]` leído (`None` = no se pudo leer).
    pub(super) fn set_apps(&self, read: Option<AppsOff>) {
        let view = apps_to_show(read);
        for (app, switch) in App::ALL.into_iter().zip(&self.app_switches) {
            switch.set_active(!view.shown.is_off(app));
        }
        self.apps_warn.set_visible(view.warn);
        self.apps_read.set(read);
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
