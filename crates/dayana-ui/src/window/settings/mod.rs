//! Página Ajustes (F4-U08b, F4.6, ADR-30, RF-01.4, RF-02.1, RNF-05, CC-03.5): de 1 a 3
//! proveedores, sus claves, el Whisper de `[voice].stt` y los repositorios vigilados de
//! `[alerts].watch_repos` (F5-U11, RF-08.11).
//!
//! **La clave nunca se muestra ni se guarda aquí:** el campo empieza vacío («vacío = sin
//! cambios»); para saber si hay una se carga `secrets.toml`, se mira con `get(kind).is_some()` y
//! se suelta. Lo tecleado solo va a `save_key` y el campo se vacía al guardar.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use dayana_common::config::{
    AlertsConfig, Config, ConfigError, ProviderConfig, ProviderKind, SttChoice, VoiceConfig,
};
use dayana_common::paths::Paths;
use dayana_ui::{
    ReloadWait, can_add, can_add_repo, can_remove, key_subtitle, live_status, move_down, move_up,
    one_line, settings_unsaved, strip_unsafe, stt_provider, stt_warning,
};
use tokio::sync::mpsc;

use super::dbus::Order;
use super::text;

mod save;

/// Las opciones de `[voice].stt`, en el orden del desplegable.
const STT: [(SttChoice, &str); 4] = [
    (SttChoice::Groq, "Groq (remoto, con el local de respaldo)"),
    (SttChoice::Local, "Local (en el PC)"),
    (
        SttChoice::Nvidia,
        "Nvidia (remoto, con el local de respaldo)",
    ),
    (
        SttChoice::OpenRouter,
        "OpenRouter (remoto, con el local de respaldo)",
    ),
];

/// Los widgets de un proveedor.
struct Row {
    group: adw::PreferencesGroup,
    kind: adw::ComboRow,
    model: adw::EntryRow,
    images: adw::SwitchRow,
    project: adw::EntryRow,
    location: adw::EntryRow,
    key: adw::PasswordEntryRow,
    status: adw::ActionRow,
    up: gtk::Button,
    down: gtk::Button,
    remove: gtk::Button,
}

impl Row {
    fn kind(&self) -> ProviderKind {
        usize::try_from(self.kind.selected())
            .ok()
            .and_then(|i| ProviderKind::ALL.get(i).copied())
            // El desplegable solo tiene los 7: sin elección, el primero, como al crearlo.
            .unwrap_or(ProviderKind::ALL[0])
    }

    /// Lo que pide la fila; `project`/`location` solo para Vertex.
    fn config(&self) -> ProviderConfig {
        let vertex = self.kind() == ProviderKind::Vertex;
        let field = |e: &adw::EntryRow| vertex.then(|| e.text().to_string());
        ProviderConfig {
            kind: self.kind(),
            model: self.model.text().to_string(),
            images: self.images.is_active(),
            project: field(&self.project),
            location: field(&self.location),
        }
    }
}

/// Los widgets de un repositorio vigilado: el texto tal cual y su botón de quitar.
struct RepoRow {
    entry: adw::EntryRow,
    remove: gtk::Button,
}

pub struct Settings {
    pub root: gtk::ScrolledWindow,
    rows_box: gtk::Box,
    rows: RefCell<Vec<Rc<Row>>>,
    add: gtk::Button,
    repos_group: adw::PreferencesGroup,
    repos: RefCell<Vec<Rc<RepoRow>>>,
    add_repo: gtk::Button,
    /// El `[alerts]` leído, de base al guardar. `None` si `config.toml` existía y no se pudo leer:
    /// no se sabe qué tenía, y al guardar sin tocar los repositorios se deja que `ConfigDraft` con
    /// `alerts: None` lo salve.
    alerts_read: RefCell<Option<AlertsConfig>>,
    stt: adw::ComboRow,
    stt_note: gtk::Label,
    message: gtk::Label,
    apply: gtk::Button,
    paths: Option<Paths>,
    orders: mpsc::UnboundedSender<Order>,
    /// La `[voice]` cargada: se guarda igual salvo `stt` (whisper_model, piper_voice…).
    voice: RefCell<VoiceConfig>,
    /// Lo cargado o guardado (con las filas de repositorios tal cual), para saber si hay cambios
    /// sin guardar.
    loaded: RefCell<(Vec<ProviderConfig>, SttChoice, Vec<String>)>,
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
        let stt = combo(
            "Whisper (qué transcribe lo que dices)",
            &STT.map(|(_, l)| l),
            0,
        );
        let stt_note = text("", &["caption", "warning"]);
        stt_note.set_wrap(true);
        let voice_group = adw::PreferencesGroup::builder().title("Voz").build();
        voice_group.add(&stt);
        let repos_group = adw::PreferencesGroup::builder()
            .title("Repositorios vigilados")
            .description(
                "Dayana avisa de lo nuevo en ellos. Uno por fila, como mucho 10: \
                 github:dueño/repo o gitlab:grupo/proyecto.",
            )
            .build();
        let add_repo = gtk::Button::builder()
            .label("Añadir repositorio")
            .halign(gtk::Align::Start)
            .build();
        let message = text("", &[]);
        message.set_wrap(true);
        let (actions, apply, save) = save_buttons();
        let body = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(18)
            .margin_top(18)
            .margin_bottom(18)
            .margin_start(18)
            .margin_end(18)
            .build();
        for widget in [
            rows_box.upcast_ref::<gtk::Widget>(),
            add.upcast_ref(),
            voice_group.upcast_ref(),
            stt_note.upcast_ref(),
            repos_group.upcast_ref(),
            add_repo.upcast_ref(),
            message.upcast_ref(),
            actions.upcast_ref(),
        ] {
            body.append(widget);
        }
        let root = gtk::ScrolledWindow::builder()
            .child(&adw::Clamp::builder().child(&body).build())
            .hscrollbar_policy(gtk::PolicyType::Never)
            .build();
        let this = Rc::new(Settings {
            root,
            rows_box,
            rows: RefCell::new(Vec::new()),
            add,
            repos_group,
            repos: RefCell::new(Vec::new()),
            add_repo,
            alerts_read: RefCell::new(Some(AlertsConfig::default())),
            stt,
            stt_note,
            message,
            apply,
            paths,
            orders,
            voice: RefCell::new(VoiceConfig::default()),
            loaded: RefCell::new((Vec::new(), SttChoice::default(), Vec::new())),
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

    /// Vuelve a leer `config.toml`. Lo que hubiera en la página se pierde: quien llama mira antes
    /// [`Settings::has_unsaved`].
    pub fn reload(self: &Rc<Self>) {
        while let Some(child) = self.rows_box.first_child() {
            self.rows_box.remove(&child);
        }
        self.rows.borrow_mut().clear();
        let (providers, voice, alerts, note) = self.read_config();
        self.set_repos(alerts);
        for p in &providers {
            self.push_row(p);
        }
        if providers.is_empty() {
            self.push_row(&blank());
        }
        let choice = voice.stt;
        // `STT` tiene las 4 opciones de `SttChoice` y cabe en `u32`: los `unwrap_or` no se dan.
        let index = STT.iter().position(|(c, _)| *c == choice).unwrap_or(0);
        self.stt.set_selected(u32::try_from(index).unwrap_or(0));
        *self.voice.borrow_mut() = voice;
        *self.loaded.borrow_mut() = (self.current(), choice, self.repo_texts());
        self.load_keys();
        self.say(&note);
        self.relayout();
    }

    /// Relee solo `[alerts]` (tras guardar): las claves que fallaron siguen en sus campos.
    fn reload_repos(self: &Rc<Self>) {
        let (_, _, alerts, _) = self.read_config();
        self.set_repos(alerts);
        self.loaded.borrow_mut().2 = self.repo_texts();
    }

    /// Cambia las filas de repositorios por las de `alerts`; `None` = el archivo no se pudo leer.
    fn set_repos(self: &Rc<Self>, alerts: Option<AlertsConfig>) {
        for repo in self.repos.borrow_mut().drain(..) {
            self.repos_group.remove(&repo.entry);
        }
        for repo in alerts.iter().flat_map(|a| a.watch_repos.iter()) {
            self.push_repo(&repo.to_string());
        }
        *self.alerts_read.borrow_mut() = alerts;
        self.relayout_repos();
    }

    /// Lo de `config.toml`, o una página vacía y el porqué si no se puede leer. El `[alerts]` es
    /// `None` si el archivo existe pero no se pudo leer (no se sabe qué tenía).
    fn read_config(
        &self,
    ) -> (
        Vec<ProviderConfig>,
        VoiceConfig,
        Option<AlertsConfig>,
        String,
    ) {
        let Some(paths) = &self.paths else {
            let note = "No se sabe dónde está la configuración (falta HOME).".to_owned();
            return (Vec::new(), VoiceConfig::default(), None, note);
        };
        match Config::load(&paths.config_file) {
            Ok(config) => (
                config.providers().to_vec(),
                config.voice().clone(),
                Some(config.alerts().clone()),
                String::new(),
            ),
            Err(ConfigError::Io { source, .. })
                if source.kind() == std::io::ErrorKind::NotFound =>
            {
                let note = "Todavía no hay config.toml: se creará al guardar.".to_owned();
                (
                    Vec::new(),
                    VoiceConfig::default(),
                    Some(AlertsConfig::default()),
                    note,
                )
            }
            // `ConfigError` no lleva valores del archivo (solo la línea).
            Err(e) => (
                Vec::new(),
                VoiceConfig::default(),
                None,
                format!(
                    "No se pudo leer config.toml ({}). Si guardas, se sustituirá por lo de esta página; \
                     el archivo de ahora se copia antes a config.toml.ilegible.",
                    one_line(&strip_unsafe(&e.to_string()))
                ),
            ),
        }
    }

    /// Los proveedores como están ahora en la página.
    fn current(&self) -> Vec<ProviderConfig> {
        self.rows.borrow().iter().map(|r| r.config()).collect()
    }

    /// Las filas de repositorios como están ahora, tal cual (vacías incluidas).
    fn repo_texts(&self) -> Vec<String> {
        self.repos
            .borrow()
            .iter()
            .map(|r| r.entry.text().to_string())
            .collect()
    }

    fn stt_choice(&self) -> SttChoice {
        usize::try_from(self.stt.selected())
            .ok()
            .and_then(|i| STT.get(i))
            .map_or(SttChoice::default(), |(c, _)| *c)
    }

    /// `true` si hay cambios sin guardar (ver `settings_unsaved`).
    pub fn has_unsaved(&self) -> bool {
        let (providers, stt, repos) = &*self.loaded.borrow();
        let typed = self.rows.borrow().iter().any(|r| !r.key.text().is_empty());
        settings_unsaved(
            (providers, *stt, repos),
            (&self.current(), self.stt_choice(), &self.repo_texts()),
            typed,
        )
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

    fn say(&self, message: &str) {
        self.message.set_text(message);
        self.message.set_visible(!message.is_empty());
    }

    /// Añade la fila de `p` al final.
    fn push_row(self: &Rc<Self>, p: &ProviderConfig) {
        let row = Rc::new(row_widgets(p));
        self.connect_row(&row);
        self.rows_box.append(&row.group);
        self.rows.borrow_mut().push(row);
    }

    fn connect_row(self: &Rc<Self>, row: &Rc<Row>) {
        let on = |f: fn(&Rc<Settings>, &Rc<Row>)| {
            let (this, row) = (Rc::downgrade(self), Rc::downgrade(row));
            move || {
                if let (Some(this), Some(row)) = (this.upgrade(), row.upgrade()) {
                    f(&this, &row);
                }
            }
        };
        // El modelo de un proveedor no vale para otro (G3 de F5: Vertex se quedó con el de NVIDIA):
        // al cambiar el tipo se vacía, y guardar sin escribir otro da «model vacío».
        let changed = on(|this, row| {
            row.model.set_text("");
            this.refresh();
        });
        row.kind.connect_selected_notify(move |_| changed());
        let changed = on(|this, _| this.refresh());
        row.model.connect_changed(move |_| changed());
        let up = on(|this, row| this.shift(row, move_up));
        row.up.connect_clicked(move |_| up());
        let down = on(|this, row| this.shift(row, move_down));
        row.down.connect_clicked(move |_| down());
        let remove = on(|this, row| this.remove(row));
        row.remove.connect_clicked(move |_| remove());
    }

    fn position(&self, row: &Rc<Row>) -> Option<usize> {
        self.rows.borrow().iter().position(|r| Rc::ptr_eq(r, row))
    }

    fn shift(&self, row: &Rc<Row>, step: fn(usize, usize) -> usize) {
        let Some(i) = self.position(row) else {
            return;
        };
        let n = self.rows.borrow().len();
        let j = step(i, n);
        if i != j {
            self.rows.borrow_mut().swap(i, j);
            self.relayout();
        }
    }

    fn remove(&self, row: &Rc<Row>) {
        let Some(i) = self.position(row) else {
            return;
        };
        if !can_remove(self.rows.borrow().len()) {
            return;
        }
        self.rows.borrow_mut().remove(i);
        self.rows_box.remove(&row.group);
        self.relayout();
    }

    /// Añade la fila de un repositorio al final; al escribir se le quita la marca de error.
    fn push_repo(self: &Rc<Self>, text: &str) {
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
    fn relayout_repos(&self) {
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

    /// Vuelve a poner las filas en su orden, con su número y sus botones.
    fn relayout(&self) {
        let rows = self.rows.borrow();
        let n = rows.len();
        for (i, row) in rows.iter().enumerate() {
            self.rows_box.remove(&row.group);
            self.rows_box.append(&row.group);
            row.group.set_title(&format!("Proveedor {}", i + 1));
            row.up.set_sensitive(move_up(i, n) != i);
            row.down.set_sensitive(move_down(i, n) != i);
            row.remove.set_sensitive(can_remove(n));
        }
        self.add.set_sensitive(can_add(n));
        drop(rows);
        self.refresh();
    }

    /// El estado en vivo, si hay clave (de la caché de `load_keys`) y el aviso del Whisper.
    fn refresh(&self) {
        let has = |kind| self.has_key(kind);
        let live = self.live.borrow();
        for (i, row) in self.rows.borrow().iter().enumerate() {
            let kind = row.kind();
            let vertex = kind == ProviderKind::Vertex;
            row.project.set_visible(vertex);
            row.location.set_visible(vertex);
            row.key
                .set_title(&format!("Clave de API · {}", key_subtitle(has(kind))));
            row.status
                .set_subtitle(&live_status(i, kind, &row.model.text(), &live));
        }
        let mut note = stt_provider(self.stt_choice())
            .and_then(|(kind, _)| stt_warning(self.stt_choice(), has(kind)))
            .unwrap_or_default();
        if let Err(why) = &*self.keys.borrow() {
            note.push_str(&format!(
                "{}No se pudo leer secrets.toml: {why}",
                if note.is_empty() { "" } else { "\n" },
            ));
        }
        self.stt_note.set_text(&note);
        self.stt_note.set_visible(!note.is_empty());
    }
}

/// La fila de un proveedor nuevo.
fn blank() -> ProviderConfig {
    ProviderConfig {
        kind: ProviderKind::ALL[0],
        model: String::new(),
        images: false,
        project: None,
        location: None,
    }
}

/// Los widgets de la fila de `p`. Todas las filas de texto llevan `use_markup(false)` (O-2).
fn row_widgets(p: &ProviderConfig) -> Row {
    // `p.kind` siempre está en `ALL` (7 entradas, cabe en `u32`): el `unwrap_or` no se da.
    let kind_index = ProviderKind::ALL
        .iter()
        .position(|k| *k == p.kind)
        .and_then(|i| u32::try_from(i).ok())
        .unwrap_or(0);
    let kind = combo(
        "Tipo",
        &ProviderKind::ALL.map(ProviderKind::name),
        kind_index,
    );
    let model = entry("Modelo", &p.model);
    let project = entry("Proyecto (Vertex)", p.project.as_deref().unwrap_or(""));
    let location = entry("Región (Vertex)", p.location.as_deref().unwrap_or(""));
    let images = adw::SwitchRow::builder()
        .title("Acepta imágenes")
        .use_markup(false)
        .active(p.images)
        .build();
    // Nunca se rellena: vacío es «sin cambios».
    let key = adw::PasswordEntryRow::builder()
        .title("Clave de API")
        .use_markup(false)
        .build();
    let status = adw::ActionRow::builder()
        .title("Estado ahora")
        .use_markup(false)
        .build();
    let up = icon_button("go-up-symbolic", "Subir");
    let down = icon_button("go-down-symbolic", "Bajar");
    let remove = icon_button("user-trash-symbolic", "Quitar");
    let tools = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    tools.append(&up);
    tools.append(&down);
    tools.append(&remove);
    let group = adw::PreferencesGroup::builder()
        .header_suffix(&tools)
        .build();
    for widget in [
        kind.upcast_ref::<gtk::Widget>(),
        model.upcast_ref(),
        images.upcast_ref(),
        project.upcast_ref(),
        location.upcast_ref(),
        key.upcast_ref(),
        status.upcast_ref(),
    ] {
        group.add(widget);
    }
    Row {
        group,
        kind,
        model,
        images,
        project,
        location,
        key,
        status,
        up,
        down,
        remove,
    }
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
    row.append(&apply);
    row.append(&save);
    (row, apply, save)
}
