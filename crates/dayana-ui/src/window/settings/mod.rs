//! Página Ajustes (F4-U08b, F4.6, ADR-30, RF-01.4, RF-02.1, RNF-05, CC-03.5), en 4 pestañas
//! (MB-05, ADR-42, RF-06.7): Proveedores (de 1 a 3, con sus claves), Voz (el Whisper de
//! `[voice].stt`, la voz de Piper, sus parámetros y el umbral, MB-06), Apps (`[apps] off`, ADR-43) y Avisos (`[alerts]`: batería, disco, voz y los
//! repositorios vigilados, F5-U11, RF-08.11). Un solo Guardar para las 4.
//!
//! **La clave nunca se muestra ni se guarda aquí:** el campo empieza vacío («vacío = sin
//! cambios»); para saber si hay una se carga `secrets.toml`, se mira con `get(kind).is_some()` y
//! se suelta. Lo tecleado solo va a `save_key` y el campo se vacía al guardar.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use dayana_common::accent::Accent;
use dayana_common::config::{
    AlertsConfig, AppsOff, Config, ConfigError, ProviderConfig, ProviderKind, VoiceConfig,
};
use dayana_common::island::IslandPosition;
use dayana_common::paths::Paths;
use dayana_common::ram::{TOPE_INVALID_NOTE, checked_tope, read_ram};
use dayana_ui::{ReloadWait, SettingsSnapshot, can_add, can_add_repo, one_line, strip_unsafe};
use tokio::sync::mpsc;

use super::dbus::Order;
use super::text;
use alerts::{RepoRow, Switches};
use providers::{Row, blank};

mod accounts;
mod alerts;
mod apps;
mod providers;
mod save;
mod voice;

/// Lo que el hilo de D-Bus avisa a Ajustes (ADR-42): una sola variante en `Event`.
pub enum SettingsEvent {
    /// `Providers`, para el estado en vivo.
    Providers(Vec<(String, String, String)>),
    /// Volvió `ReloadConfig`, con el error del bus tal cual: lo traduce `reload_outcome`.
    Reloaded(zbus::Result<()>),
    /// Volvió `PreviewVoice` (MB-07c), con el error del bus tal cual: lo traduce `preview_error_text`.
    Previewed(zbus::Result<()>),
    /// Volvió `VoiceCatalog` (MB-09).
    Catalog(zbus::Result<Vec<dayana_ui::CatalogVoice>>),
    /// Volvió `DownloadVoice` de esa clave (MB-09).
    Downloaded(String, zbus::Result<()>),
    /// Volvió `DeleteVoice` de esa clave (MB-09).
    Deleted(String, zbus::Result<()>),
    /// Volvió `AccountStatus` (MB-11): `(id, estado, desde, concedidos)`.
    Accounts(zbus::Result<Vec<dayana_ui::AccountRow>>),
    /// `StartGoogleLogin` dio la URL de consentimiento (MB-11); `FinishGoogleLogin` ya espera.
    LoginUrl(String),
    /// Acabó el *login* de Google (MB-11): el fallo de `Start` o el resultado de `Finish`.
    LoginDone(zbus::Result<()>),
    /// Volvió `DisconnectGoogle` (MB-11).
    Disconnected(zbus::Result<bool>),
}

/// Lo leído de `config.toml`. `sections` (`[alerts]` y `[apps]`) es `None` si el archivo existe
/// pero no se pudo leer (no se sabe qué tenía); `note` dice por qué, o está vacía.
struct ReadConfig {
    providers: Vec<ProviderConfig>,
    voice: VoiceConfig,
    sections: Option<(AlertsConfig, AppsOff)>,
    /// `Top` si el archivo no se pudo leer, como los demás campos.
    island_position: IslandPosition,
    /// El acento por defecto si el archivo no se pudo leer.
    accent: Accent,
    note: String,
}

pub struct Settings {
    pub root: adw::ToolbarView,
    rows_box: gtk::Box,
    rows: RefCell<Vec<Rc<Row>>>,
    add: gtk::Button,
    repos_group: adw::PreferencesGroup,
    repos: RefCell<Vec<Rc<RepoRow>>>,
    add_repo: gtk::Button,
    switches: Switches,
    /// Un interruptor por app, en el orden de `App::ALL`.
    app_switches: Vec<adw::SwitchRow>,
    apps_warn: gtk::Label,
    /// La fila de la cuenta de Google, en «Cuentas de Google» de Apps (MB-11).
    account: accounts::Account,
    /// `false` si `[alerts]` y `[apps]` no se pudieron leer (al abrir o al releer tras guardar):
    /// Apps muestra todas apagadas y Guardar escribe lo que se ve (R-65, `apps_merge`).
    sections_read: Cell<bool>,
    stt: adw::ComboRow,
    /// «Posición de la isla», en Avisos (W-P8).
    island: adw::ComboRow,
    /// «Color de acento», junto a la posición de la isla (W-P5).
    accent: adw::ComboRow,
    stt_note: gtk::Label,
    piper: voice::Piper,
    message: gtk::Label,
    apply: gtk::Button,
    paths: Option<Paths>,
    orders: mpsc::UnboundedSender<Order>,
    /// La `[voice]` cargada: se guarda igual salvo lo de la pestaña Voz (whisper_model…).
    voice: RefCell<VoiceConfig>,
    /// Lo cargado o guardado, para saber si hay cambios sin guardar.
    loaded: RefCell<SettingsSnapshot>,
    /// `Providers` del demonio, para el estado en vivo; vacío sin datos del demonio.
    live: RefCell<Vec<(String, String, String)>>,
    /// Qué proveedores tienen clave en `secrets.toml`, o por qué no se pudo leer. Se mira al
    /// cargar y al guardar, no en cada pulsación; nunca guarda una clave, solo de quién hay.
    keys: RefCell<Result<Vec<ProviderKind>, String>>,
    /// Lo que hay que añadir a la respuesta de `ReloadConfig` (claves que fallaron, el disco sin
    /// confirmar), para que no se pierda ninguna nota.
    pending: RefCell<Vec<String>>,
    /// Tras un `ReloadConfig` con `Ok`, hasta que vuelva el demonio o venza el plazo.
    reload_wait: RefCell<ReloadWait>,
}

impl Settings {
    pub fn new(paths: Option<Paths>, orders: mpsc::UnboundedSender<Order>) -> Rc<Settings> {
        let rows_box = gtk::Box::new(gtk::Orientation::Vertical, 18);
        let add = gtk::Button::builder()
            .label("Añadir proveedor")
            .halign(gtk::Align::Start)
            .build();
        let (voice_group, stt, stt_note, piper) = voice::widgets();
        let (repos_group, add_repo) = alerts::widgets();
        let (island_group, island, accent) = alerts::island_widgets();
        // Junto a los botones (AR-10d): ocupa lo que sobra a su izquierda.
        let message = text("", &["caption"]);
        message.set_wrap(true);
        message.set_hexpand(true);
        let (actions, apply, save) = save_buttons();
        let account = accounts::Account::new();
        let (apps_group, app_switches, apps_warn) = apps::widgets(&account);
        let switches = Switches::new();
        let stack = adw::ViewStack::new();
        let tabs: [(&str, &str, &[&gtk::Widget]); 4] = [
            (
                "providers",
                "Proveedores",
                &[rows_box.upcast_ref(), add.upcast_ref()],
            ),
            ("voice", "Voz", &[voice_group.upcast_ref()]),
            ("apps", "Apps", &[apps_group.upcast_ref()]),
            (
                "alerts",
                "Avisos",
                &[
                    switches.group.upcast_ref(),
                    island_group.upcast_ref(),
                    repos_group.upcast_ref(),
                    add_repo.upcast_ref(),
                ],
            ),
        ];
        for (name, title, widgets) in tabs {
            stack.add_titled(&tab(widgets), Some(name), title);
        }
        let root = adw::ToolbarView::builder().content(&stack).build();
        root.add_top_bar(
            &adw::InlineViewSwitcher::builder()
                .stack(&stack)
                .halign(gtk::Align::Center)
                .margin_top(12)
                .margin_bottom(6)
                .build(),
        );
        // Abajo y fija, fuera de las pestañas: el mensaje a la izquierda y Aplicar y Guardar en la misma fila; valen para las 4.
        let bar = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(12)
            .margin_top(12)
            .margin_bottom(12)
            .margin_start(18)
            .margin_end(18)
            .build();
        bar.append(&message);
        bar.append(&actions);
        root.add_bottom_bar(&bar);
        let this = Rc::new(Settings {
            root,
            rows_box,
            rows: RefCell::new(Vec::new()),
            add,
            repos_group,
            repos: RefCell::new(Vec::new()),
            add_repo,
            switches,
            app_switches,
            apps_warn,
            account,
            sections_read: Cell::new(true),
            stt,
            island,
            accent,
            stt_note,
            piper,
            message,
            apply,
            paths,
            orders,
            voice: RefCell::new(VoiceConfig::default()),
            loaded: RefCell::new(SettingsSnapshot::default()),
            live: RefCell::new(Vec::new()),
            keys: RefCell::new(Ok(Vec::new())),
            pending: RefCell::new(Vec::new()),
            reload_wait: RefCell::new(ReloadWait::default()),
        });
        this.connect(&save);
        this.reload();
        this
    }

    fn connect(self: &Rc<Self>, save: &gtk::Button) {
        let weak = Rc::downgrade(self);
        self.add.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade()
                && can_add(this.rows.borrow().len())
            {
                this.push_row(&blank());
                this.relayout();
            }
        });
        let weak = Rc::downgrade(self);
        self.add_repo.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade()
                && can_add_repo(this.repos.borrow().len())
            {
                this.push_repo("");
                this.relayout_repos();
            }
        });
        let weak = Rc::downgrade(self);
        self.stt.connect_selected_notify(move |_| {
            if let Some(this) = weak.upgrade() {
                this.refresh();
            }
        });
        self.connect_preview();
        self.connect_voice_ops();
        self.connect_account();
        let weak = Rc::downgrade(self);
        save.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.save();
            }
        });
        let weak = Rc::downgrade(self);
        self.apply.connect_clicked(move |button| {
            button.set_visible(false);
            if let Some(this) = weak.upgrade() {
                this.reload_daemon();
            }
        });
    }

    /// Lo que avisa el hilo de D-Bus.
    pub fn handle(self: &Rc<Self>, event: SettingsEvent) {
        match event {
            SettingsEvent::Providers(live) => self.set_live(live),
            SettingsEvent::Reloaded(result) => self.reloaded(&result),
            SettingsEvent::Previewed(result) => self.previewed(&result),
            SettingsEvent::Catalog(result) => self.catalog_arrived(result),
            SettingsEvent::Downloaded(key, result) => self.downloaded(&key, &result),
            SettingsEvent::Deleted(key, result) => self.deleted(&key, &result),
            SettingsEvent::Accounts(result) => self.accounts_arrived(result),
            SettingsEvent::LoginUrl(url) => self.login_url(&url),
            SettingsEvent::LoginDone(result) => self.login_done(&result),
            SettingsEvent::Disconnected(result) => self.disconnected(&result),
        }
    }

    /// Vuelve a leer `config.toml`. Lo que hubiera en la página se pierde: quien llama mira antes
    /// [`Settings::has_unsaved`].
    pub fn reload(self: &Rc<Self>) {
        self.clear_rows();
        let ReadConfig {
            providers,
            voice,
            sections,
            island_position,
            accent,
            note,
        } = self.read_config();
        self.set_sections(sections);
        for p in &providers {
            self.push_row(p);
        }
        if providers.is_empty() {
            self.push_row(&blank());
        }
        self.set_stt(voice.stt);
        self.set_island_position(island_position);
        // Antes de `set_accent`: sin elección en la fila, `accent_choice` lee `loaded`.
        self.loaded.borrow_mut().accent = accent;
        self.set_accent(accent);
        let voice_note = self.set_voice(&voice);
        let original_threshold = voice.wake_threshold();
        *self.voice.borrow_mut() = voice;
        // «Eliminar» con la configurada recién leída, no con la de antes.
        self.refresh_voice_ops();
        let mut loaded = self.snapshot();
        // Un umbral llevado a su rango cuenta como cambio: hay algo por guardar (PT M-2).
        loaded.wake_threshold = original_threshold;
        // Un acento que la lista no tiene deja la fila sin elección: lo cargado es el del archivo.
        loaded.accent = accent;
        *self.loaded.borrow_mut() = loaded;
        self.load_keys();
        // El motivo de un `secrets.toml` ilegible también aquí, no solo en la pestaña Voz.
        let message: Vec<String> = [Some(note), voice_note, self.keys_note()]
            .into_iter()
            .flatten()
            .filter(|m| !m.is_empty())
            .collect();
        self.say(&message.join("\n"));
        self.relayout();
    }

    /// Lo de `config.toml`, o una página vacía y el porqué si no se puede leer.
    fn read_config(&self) -> ReadConfig {
        let empty = |sections, note: String| ReadConfig {
            providers: Vec::new(),
            voice: VoiceConfig::default(),
            sections,
            island_position: IslandPosition::default(),
            accent: Accent::default(),
            note,
        };
        let Some(paths) = &self.paths else {
            let note = "No se sabe dónde está la configuración (falta HOME).".to_owned();
            return empty(None, note);
        };
        match Config::load(&paths.config_file) {
            Ok(config) => ReadConfig {
                providers: config.providers().to_vec(),
                voice: config.voice().clone(),
                sections: Some((config.alerts().clone(), config.apps_off())),
                island_position: config.island_position(),
                accent: config.accent(),
                // Sin poder leer la RAM no se sabe: la nota solo sale con un tope que no cabe.
                note: match read_ram() {
                    Ok(r) if checked_tope(config.ram().tope_mb, r.total_mb).is_none() => {
                        TOPE_INVALID_NOTE.to_owned()
                    }
                    _ => String::new(),
                },
            },
            Err(ConfigError::Io { source, .. })
                if source.kind() == std::io::ErrorKind::NotFound =>
            {
                let note = "Todavía no hay config.toml: se creará al guardar.".to_owned();
                empty(Some((AlertsConfig::default(), AppsOff::default())), note)
            }
            // `ConfigError` no lleva valores del archivo (solo la línea).
            Err(e) => empty(
                None,
                format!(
                    "No se pudo leer config.toml ({}). Si guardas, se sustituirá por lo de esta página \
                     y las apps quedarán apagadas salvo las que enciendas en Apps (la posición de la isla y el acento se \
                     conservan si no los cambias); el archivo de ahora se copia antes a config.toml.ilegible.",
                    one_line(&strip_unsafe(&e.to_string()))
                ),
            ),
        }
    }

    /// Lo que muestra ahora la página.
    fn snapshot(&self) -> SettingsSnapshot {
        let (length_scale, noise_scale, noise_w) = self.speech_shown();
        SettingsSnapshot {
            providers: self.current(),
            stt: self.stt_choice(),
            watch_repos: self.repo_texts(),
            apps_off: self.apps_shown(),
            alerts: self.switches.get(),
            piper_voice: self.piper_voice_shown(),
            length_scale,
            noise_scale,
            noise_w,
            wake_threshold: self.threshold_shown(),
            island_position: self.island_position_choice(),
            accent: self.accent_choice(),
        }
    }

    /// `true` si hay cambios sin guardar (ver `SettingsSnapshot::has_unsaved`).
    pub fn has_unsaved(&self) -> bool {
        let typed = self.rows.borrow().iter().any(|r| !r.key.text().is_empty());
        self.loaded.borrow().has_unsaved(&self.snapshot(), typed)
    }

    /// `Some(si tiene clave)`, o `None` si `secrets.toml` no se pudo leer.
    fn has_key(&self, kind: ProviderKind) -> Option<bool> {
        self.keys
            .borrow()
            .as_ref()
            .ok()
            .map(|kinds| kinds.contains(&kind))
    }

    /// `Providers` del demonio ha cambiado.
    pub fn set_live(&self, live: Vec<(String, String, String)>) {
        *self.live.borrow_mut() = live;
        self.refresh();
    }

    /// Por qué no se pudo leer `secrets.toml`, si es el caso.
    fn keys_note(&self) -> Option<String> {
        let keys = self.keys.borrow();
        let why = keys.as_ref().err()?;
        Some(format!("No se pudo leer secrets.toml: {why}"))
    }

    fn say(&self, message: &str) {
        self.message.set_text(message);
        self.message.set_visible(!message.is_empty());
    }

    /// El estado en vivo, si hay clave y el aviso del Whisper.
    fn refresh(&self) {
        self.refresh_rows();
        self.refresh_stt();
    }
}

/// Una pestaña: los `widgets` en columna dentro de una página de preferencias (con su scroll).
fn tab(widgets: &[&gtk::Widget]) -> adw::PreferencesPage {
    let body = gtk::Box::new(gtk::Orientation::Vertical, 18);
    for widget in widgets {
        body.append(*widget);
    }
    let group = adw::PreferencesGroup::new();
    group.add(&body);
    let page = adw::PreferencesPage::new();
    page.add(&group);
    page
}

/// Un desplegable con `options`; el título es fijo y sin markup (O-2).
fn combo(title: &str, options: &[&str], selected: u32) -> adw::ComboRow {
    adw::ComboRow::builder()
        .title(title)
        .use_markup(false)
        .model(&gtk::StringList::new(options))
        .selected(selected)
        .build()
}

/// Un campo de texto con `value`; su título es fijo y sin markup (O-2).
fn entry(title: &str, value: &str) -> adw::EntryRow {
    adw::EntryRow::builder()
        .title(title)
        .use_markup(false)
        .text(value)
        .build()
}

/// Un botón de icono con su nombre accesible.
fn icon_button(icon: &str, label: &str) -> gtk::Button {
    let button = gtk::Button::builder()
        .icon_name(icon)
        .tooltip_text(label)
        .css_classes(["flat"])
        .build();
    button.update_property(&[gtk::accessible::Property::Label(label)]);
    button
}

/// `(fila, Aplicar, Guardar)`; Aplicar solo aparece si `ReloadConfig` lo ofrece.
fn save_buttons() -> (gtk::Box, gtk::Button, gtk::Button) {
    let save = gtk::Button::builder()
        .label("Guardar")
        .css_classes(["suggested-action"])
        .build();
    let apply = gtk::Button::builder()
        .label("Aplicar")
        .visible(false)
        .build();
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    row.set_halign(gtk::Align::End);
    row.set_valign(gtk::Align::Center);
    row.append(&apply);
    row.append(&save);
    (row, apply, save)
}
