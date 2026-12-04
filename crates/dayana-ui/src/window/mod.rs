//! `dayana-ui` sin argumentos (F4-U05b, F4.5, ADR-29): la ventana de Dayana. Una sola
//! `adw::Application`, una sola instancia y ninguna `GAction` (R-39): todo va con
//! `connect_clicked`, porque las acciones de `app.*` y `win.*` se publican en el bus.
//!
//! GTK va en el hilo principal y D-Bus en el suyo (`dbus.rs`).

mod accent;
mod actions;
mod alerts;
mod card;
mod character;
mod conversation;
mod dbus;
mod history;
mod notes;
mod settings;
mod summary;
mod turns;

use std::cell::Cell;
use std::path::PathBuf;
use std::process::ExitCode;
use std::rc::Rc;

use adw::prelude::*;
use dayana_common::cut_chars;
use dayana_common::dbus_api::ApprovalWire;
use dayana_common::paths::Paths;
use dayana_ui::{
    banner_text, became_idle, css_transition, dismiss_error_text, is_muted, mute_error_text,
    mute_label, one_line, provider_line, sidebar_pages, sidebar_state_label, state_view,
    strip_unsafe,
};
use gtk::glib;
use rustix::process::{Resource, Rlimit, setrlimit};
use tokio::sync::mpsc;

use crate::warn;
use actions::Actions;
use alerts::Alerts;
use character::Character;
use conversation::Conversation;
use dbus::{Event, Order};
use history::History;
use notes::Notes;
use settings::{Settings, SettingsEvent};
use summary::Summary;

const APP_ID: &str = "io.github.andresdvst.Dayana.Window";
/// Caracteres de un error del bus en stderr.
const WARN_MAX: usize = 200;

/// Las entradas de la barra lateral (nombre en la pila, título), en el orden del boceto.
const PAGES: [(&str, &str); 6] = sidebar_pages();
/// El icono simbólico de Adwaita de cada entrada de [`PAGES`] (D-63).
const ICONS: [&str; 6] = [
    "user-available-symbolic",
    "document-open-recent-symbolic",
    "accessories-text-editor-symbolic",
    "preferences-system-notifications-symbolic",
    "view-list-symbolic",
    "emblem-system-symbolic",
];

/// Abre la ventana, o trae al frente la que ya está abierta (la segunda instancia solo la
/// activa y sale). El proceso termina al cerrarla: sin `hold()`.
pub fn run() -> ExitCode {
    // O-5: un volcado de la ventana no debe llevar conversaciones ni claves de Ajustes.
    let no_core = setrlimit(
        Resource::Core,
        Rlimit {
            current: Some(0),
            maximum: Some(0),
        },
    );
    if let Err(e) = no_core {
        // Endurecimiento, no requisito para abrir (igual que en el demonio): se avisa y se sigue.
        warn(&format!(
            "no se pudo poner RLIMIT_CORE a 0; un volcado podría incluir la conversación: {e}"
        ));
    }
    // Antes de la aplicación: sin pantalla, GTK abortaría dentro de `startup`.
    if let Err(e) = adw::init() {
        warn(&format!(
            "no se pudo abrir la ventana (¿hay pantalla?): {e}"
        ));
        return ExitCode::FAILURE;
    }
    let app = adw::Application::builder().application_id(APP_ID).build();
    app.connect_activate(|app| {
        if let Some(window) = app.windows().first() {
            window.present();
            return;
        }
        build(app).present();
    });
    app.run_with_args::<&str>(&[]).into()
}

/// Las rutas de Dayana según `HOME` y XDG; `None` sin un `HOME` absoluto.
fn paths() -> Option<Paths> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    if !home.is_absolute() {
        return None;
    }
    Some(Paths::resolve(
        &home,
        std::env::var_os("XDG_CONFIG_HOME").as_deref(),
        std::env::var_os("XDG_DATA_HOME").as_deref(),
    ))
}

/// La barra lateral, la pila de páginas y lo que cambia según el estado.
struct Shell {
    /// Envuelve toda la ventana: un aviso (p. ej., que Silenciar falló) se ve desde cualquier página.
    toasts: adw::ToastOverlay,
    split: adw::NavigationSplitView,
    stack: gtk::Stack,
    content: adw::NavigationPage,
    side: Sidebar,
    banner: adw::Banner,
    /// `State` es `muted`: el botón activa la escucha en vez de silenciar.
    muted: Cell<bool>,
    history: Rc<History>,
    actions: Rc<Actions>,
    notes: Rc<Notes>,
    settings: Rc<Settings>,
    alerts: Rc<Alerts>,
    summary: Rc<Summary>,
}

impl Shell {
    /// Lleva la vista a la página `index` de [`PAGES`].
    fn show(&self, index: usize) {
        let Some((name, title)) = PAGES.get(index) else {
            return;
        };
        self.stack.set_visible_child_name(name);
        // Al mostrarse, Historial y Registro se releen; los contadores, con cualquier página.
        self.reload(name);
        self.summary.reload();
        self.content.set_title(title);
        self.split.set_show_content(true);
        // `index` sale de `PAGES` (6 entradas): siempre cabe en `i32`.
        if let Some(row) = i32::try_from(index)
            .ok()
            .and_then(|i| self.side.list.row_at_index(i))
        {
            self.side.list.select_row(Some(&row));
        }
    }

    /// Relee la página `name` si lee la BD. Conversación se relee por su cuenta.
    fn reload(&self, name: &str) {
        match name {
            "history" => self.history.reload(),
            "log" => self.actions.reload(),
            "notes" => self.notes.reload(),
            // Lo que se esté editando no se pisa: Ajustes solo se relee sin cambios pendientes.
            "settings" => {
                if !self.settings.has_unsaved() {
                    self.settings.reload();
                }
                // El estado de la cuenta de Google se relee siempre: no se edita (MB-11).
                self.settings.request_accounts();
            }
            _ => {}
        }
    }

    /// Relee la página que se ve; las otras se releen al mostrarse. Ajustes no: rehacer sus filas
    /// le quitaría el foco a quien escribe, y su estado en vivo llega por `Providers`.
    fn reload_visible(&self) {
        self.summary.reload();
        if let Some(name) = self.stack.visible_child_name()
            && name != "settings"
        {
            self.reload(&name);
        }
    }

    /// El estado en la cabecera de la barra lateral, en el personaje y en Silenciar. `state` es
    /// el valor de `State`, o `None` si no se sabe (sin demonio o sin leer).
    fn set_status(&self, label: &str, class: &str, state: Option<&str>) {
        self.side.state.set_text(label);
        self.side.status.set_css_classes(&["dayana-state", class]);
        self.side.character.set_state(state);
        self.muted.set(is_muted(state));
        let mute = state.and_then(mute_label);
        if let Some(label) = mute {
            self.side.mute_content.set_label(label);
        }
        self.side.mute.set_visible(mute.is_some());
        // El clic de Silenciar lo desactivó hasta saber cómo quedó.
        self.side.mute.set_sensitive(true);
    }

    fn toast(&self, text: &str) {
        // `AdwToast` interpreta markup por defecto (O-2).
        let toast = adw::Toast::builder().title(text).use_markup(false).build();
        self.toasts.add_toast(toast);
    }

    /// Cambió `Alerts` (`None`: sin demonio o sin poder leerla): la página, los contadores y, como un recordatorio
    /// avisado deja de ser el próximo, el resumen de la BD.
    fn set_alerts(&self, rows: Option<&[(u64, String, String)]>) {
        let view = self.alerts.set(rows);
        self.summary.set_alerts(&view);
        if rows.is_some() {
            self.summary.reload();
        }
    }

    /// «Usando <proveedor> · <modelo>» al pie; oculto si no hay nada que decir.
    fn set_provider(&self, rows: Option<&[(String, String, String)]>) {
        let line = provider_line(rows);
        self.side.provider.set_text(&line);
        self.side.provider.set_visible(!line.is_empty());
        // El id completo del modelo activo, por si el nombre bonito no basta.
        let model = rows
            .and_then(|r| r.iter().find(|(_, _, s)| s == "ok"))
            .map(|(_, m, _)| cut_chars(strip_unsafe(m).chars(), 200))
            .filter(|m| !m.trim().is_empty());
        self.side.provider.set_tooltip_text(model.as_deref());
    }
}

/// `adw::Window` y no `ApplicationWindow`: esta añadiría la acción `win.show-menubar` (R-39).
fn build(app: &adw::Application) -> adw::Window {
    let (order_tx, order_rx) = mpsc::unbounded_channel();
    let (event_tx, event_rx) = mpsc::unbounded_channel();
    dbus::spawn(order_rx, event_tx);

    let window = adw::Window::builder()
        .application(app)
        .title("Dayana")
        .default_width(900)
        .default_height(640)
        .build();
    load_theme();
    let paths = paths();
    let db = paths.as_ref().map(|p| p.db_file.clone());
    let settings = Settings::new(paths, order_tx.clone());
    let mute_orders = order_tx.clone();
    let alerts = Alerts::new(order_tx.clone());
    let conversation = Conversation::new(&window, order_tx, db.clone());
    let shell = Rc::new(shell(
        &conversation,
        Pages {
            history: History::new(db.clone()),
            actions: Actions::new(db.clone()),
            notes: Notes::new(db.clone()),
            settings,
            alerts,
        },
        db,
    ));
    window.set_content(Some(&shell.toasts));
    shell.side.mute.connect_clicked({
        let shell = Rc::downgrade(&shell);
        let conversation = Rc::downgrade(&conversation);
        move |button| {
            let Some(shell) = shell.upgrade() else {
                return;
            };
            let mute = !shell.muted.get();
            if mute_orders.send(Order::SetMuted(mute)).is_err() {
                shell.toast("No se pudo cambiar el silencio: el hilo de D-Bus terminó");
                return;
            }
            // Activar escucha no la vuelve a mostrar: eso lo dice el siguiente `State`.
            if mute && let Some(conversation) = conversation.upgrade() {
                conversation.muted_here();
            }
            // Hasta `Muted` o el siguiente `State`: sin un segundo clic sobre un estado viejo.
            button.set_sensitive(false);
        }
    });
    shell.summary.alerts_card.connect_clicked({
        let shell = Rc::downgrade(&shell);
        move |_| {
            if let Some(shell) = shell.upgrade()
                && let Some(index) = PAGES.iter().position(|(name, _)| *name == "alerts")
            {
                shell.show(index);
            }
        }
    });
    shell.history.connect_resume({
        let shell = Rc::downgrade(&shell);
        let conversation = Rc::downgrade(&conversation);
        move |id| {
            let (Some(shell), Some(conversation)) = (shell.upgrade(), conversation.upgrade())
            else {
                return;
            };
            // Retomar: lo próximo que se escriba continúa esa conversación, y se va a Conversación.
            conversation.resume_request(id);
            if let Some(index) = PAGES.iter().position(|(name, _)| *name == "conversation") {
                shell.show(index);
            }
        }
    });
    shell.notes.connect_changed({
        let summary = Rc::downgrade(&shell.summary);
        move || {
            if let Some(summary) = summary.upgrade() {
                summary.reload();
            }
        }
    });
    shell.side.list.connect_row_activated({
        // Débil: la lista es de `Shell`, y un `Rc` aquí lo mantendría vivo para siempre.
        let shell = Rc::downgrade(&shell);
        // `index()` da -1 si la fila no está en la lista: entonces no hay nada que mostrar.
        move |_, row| {
            if let (Some(shell), Ok(index)) = (shell.upgrade(), usize::try_from(row.index())) {
                shell.show(index);
            }
        }
    });
    shell.show(0);
    window.connect_is_active_notify({
        let conversation = conversation.clone();
        move |window| conversation.set_active(window.is_active())
    });
    guard_close(&window, &shell, &conversation);
    glib::spawn_future_local(listen(event_rx, shell, conversation));
    window
}

/// Cerrar la ventana con cambios sin guardar en Notas o en Ajustes pregunta antes.
fn guard_close(window: &adw::Window, shell: &Rc<Shell>, conversation: &Rc<Conversation>) {
    window.connect_close_request({
        let (conversation, shell) = (conversation.clone(), Rc::downgrade(shell));
        // Ya se dijo «Descartar»: el segundo cierre no vuelve a preguntar.
        let discarded = Rc::new(Cell::new(false));
        move |window| {
            let unsaved = shell
                .upgrade()
                .is_some_and(|s| s.notes.has_unsaved() || s.settings.has_unsaved());
            if unsaved && !discarded.get() {
                let (weak, discarded) = (window.downgrade(), discarded.clone());
                turns::ask_discard(
                    window,
                    "Hay cambios sin guardar en Notas o en Ajustes; se perderán.",
                    move || {
                        discarded.set(true);
                        if let Some(window) = weak.upgrade() {
                            window.close();
                        }
                    },
                    || {},
                );
                return glib::Propagation::Stop;
            }
            conversation.close();
            glib::Propagation::Proceed
        }
    });
}

/// Las páginas, además de Conversación.
struct Pages {
    history: Rc<History>,
    actions: Rc<Actions>,
    notes: Rc<Notes>,
    settings: Rc<Settings>,
    alerts: Rc<Alerts>,
}

/// La barra lateral y el cuerpo, con las seis páginas.
fn shell(conversation: &Conversation, pages: Pages, db: Option<PathBuf>) -> Shell {
    let Pages {
        history,
        actions,
        notes,
        settings,
        alerts,
    } = pages;
    let side = sidebar();
    let summary = Summary::new(db, side.notes_badge.clone(), side.alerts_badge.clone());
    // El resumen va arriba de Conversación (ADR-47 §4).
    let talk = gtk::Box::new(gtk::Orientation::Vertical, 0);
    talk.append(&summary.root);
    conversation.root.set_vexpand(true);
    talk.append(&conversation.root);
    let stack = gtk::Stack::new();
    for (name, title) in PAGES {
        let page: gtk::Widget = match name {
            "conversation" => talk.clone().upcast(),
            "history" => history.root.clone().upcast(),
            "notes" => notes.root.clone().upcast(),
            "alerts" => alerts.root.clone().upcast(),
            "log" => actions.root.clone().upcast(),
            _ => settings.root.clone().upcast(),
        };
        // Conversación trae su título en la fila de botones; el resto lo recibe aquí (AR-10b).
        let page = if name == "conversation" {
            page
        } else {
            let heading = text(title, &["title-1"]);
            heading.set_margin_top(28);
            heading.set_margin_start(32);
            heading.set_margin_end(32);
            let framed = gtk::Box::new(gtk::Orientation::Vertical, 0);
            framed.append(&heading);
            page.set_vexpand(true);
            framed.append(&page);
            framed.upcast()
        };
        stack.add_named(&page, Some(name));
    }
    // `AdwBanner` interpreta markup por defecto (O-2) y su texto puede traer un error de fuera.
    let banner = adw::Banner::builder()
        .title("Dayana no está activa")
        .use_markup(false)
        .revealed(false)
        .build();
    let body = adw::ToolbarView::new();
    body.add_top_bar(&adw::HeaderBar::builder().show_title(false).build());
    body.add_top_bar(&banner);
    body.set_content(Some(&stack));
    let content = adw::NavigationPage::builder()
        .title(PAGES[0].1)
        .child(&body)
        .build();

    let split = adw::NavigationSplitView::builder()
        .sidebar(&side.page)
        .content(&content)
        .build();
    let toasts = adw::ToastOverlay::new();
    toasts.set_child(Some(&split));
    Shell {
        toasts,
        split,
        stack,
        content,
        side,
        banner,
        muted: Cell::new(false),
        history,
        actions,
        notes,
        settings,
        alerts,
        summary,
    }
}

/// La barra lateral del boceto (ADR-47 §2): arriba el personaje, «Dayana» y el estado; las seis
/// entradas en losetas; abajo Silenciar y el proveedor.
struct Sidebar {
    page: adw::NavigationPage,
    list: gtk::ListBox,
    character: Rc<Character>,
    /// El punto y el texto del estado; lleva la clase del estado.
    status: gtk::Box,
    state: gtk::Label,
    mute: gtk::Button,
    mute_content: adw::ButtonContent,
    provider: gtk::Label,
    /// Los contadores de Notas y de Avisos (ADR-47 §2), ocultos hasta saber el número.
    notes_badge: gtk::Label,
    alerts_badge: gtk::Label,
}

fn sidebar() -> Sidebar {
    let character = Character::new();
    let state = text("Desconectada", &[]);
    let dot = gtk::Box::builder()
        .css_classes(["dayana-dot"])
        .valign(gtk::Align::Center)
        .build();
    let status = gtk::Box::builder()
        .spacing(6)
        .css_classes(["dayana-state", "dayana-unknown"])
        .build();
    status.append(&dot);
    status.append(&state);
    let names = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(2)
        .valign(gtk::Align::Center)
        .build();
    names.append(&text("Dayana", &["dayana-name"]));
    names.append(&status);
    let head = gtk::Box::builder()
        .spacing(12)
        .margin_start(12)
        .margin_end(12)
        .margin_bottom(12)
        .build();
    head.append(&character.root);
    head.append(&names);

    let list = gtk::ListBox::builder()
        .css_classes(["navigation-sidebar"])
        .vexpand(true)
        .build();
    let notes_badge = text("", &["dayana-badge"]);
    let alerts_badge = text("", &["dayana-badge"]);
    for ((name, title), icon) in PAGES.iter().zip(ICONS) {
        let tile = gtk::Box::builder()
            .css_classes(["dayana-tile"])
            .halign(gtk::Align::Start)
            .valign(gtk::Align::Center)
            // Explícito: si no, el `hexpand` del icono se propaga y la loseta se ensancha.
            .hexpand(false)
            .build();
        tile.append(
            &gtk::Image::builder()
                .icon_name(icon)
                .hexpand(true)
                .halign(gtk::Align::Center)
                .accessible_role(gtk::AccessibleRole::Presentation)
                .build(),
        );
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        row.append(&tile);
        let label = text(title, &[]);
        label.set_hexpand(true);
        label.set_xalign(0.0);
        row.append(&label);
        let badge = match *name {
            "notes" => Some(&notes_badge),
            "alerts" => Some(&alerts_badge),
            _ => None,
        };
        if let Some(badge) = badge {
            badge.set_visible(false);
            badge.set_halign(gtk::Align::End);
            badge.set_valign(gtk::Align::Center);
            row.append(badge);
        }
        list.append(&row);
    }

    // La etiqueta del botón es su nombre accesible: Orca lee «Silenciar» o «Activar escucha».
    let mute_content = adw::ButtonContent::builder()
        .icon_name("audio-input-microphone-symbolic")
        .label("Silenciar")
        .use_underline(false)
        .halign(gtk::Align::Start)
        .build();
    let mute = gtk::Button::builder()
        .child(&mute_content)
        .css_classes(["dayana-mute"])
        .visible(false)
        .build();
    let provider = text("", &["dayana-provider"]);
    provider.set_ellipsize(gtk::pango::EllipsizeMode::End);
    provider.set_visible(false);
    let foot = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .margin_start(12)
        .margin_end(12)
        .margin_top(6)
        .margin_bottom(12)
        .build();
    foot.append(&mute);
    foot.append(&provider);

    let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
    column.append(&head);
    column.append(&list);
    let side = adw::ToolbarView::new();
    side.add_top_bar(&adw::HeaderBar::builder().show_title(false).build());
    side.set_content(Some(&column));
    side.add_bottom_bar(&foot);
    let page = adw::NavigationPage::builder()
        .title("Dayana")
        .child(&side)
        .build();
    Sidebar {
        page,
        list,
        character,
        status,
        state,
        mute,
        mute_content,
        provider,
        notes_badge,
        alerts_badge,
    }
}

/// El tema oscuro del boceto (ADR-47 §1). Con Contraste alto se quita el CSS propio y manda el
/// del sistema; si el usuario lo cambia con la ventana abierta, se sigue al momento. Una sola vez
/// por proceso: el proveedor y la señal son de la pantalla, no de la ventana.
fn load_theme() {
    static LOADED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if LOADED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    let Some(display) = gtk::gdk::Display::default() else {
        warn("no hay pantalla para el tema de la ventana");
        return;
    };
    let manager = adw::StyleManager::default();
    manager.set_color_scheme(adw::ColorScheme::ForceDark);
    let css = gtk::CssProvider::new();
    css.connect_parsing_error(|_, section, error| {
        warn(&format!(
            "style.css de la ventana: {error} ({})",
            section.to_str()
        ));
    });
    css.load_from_data(include_str!("style.css"));
    let loaded = Cell::new(false);
    accent::install(display.clone(), gtk::CssProvider::new());
    let apply = move |high_contrast: bool| {
        match css_transition(loaded.get(), high_contrast) {
            Some(true) => {
                gtk::style_context_add_provider_for_display(
                    &display,
                    &css,
                    gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
                );
                loaded.set(true);
            }
            Some(false) => {
                gtk::style_context_remove_provider_for_display(&display, &css);
                loaded.set(false);
            }
            None => {}
        }
        // El acento va y viene con `style.css`: con Contraste alto no hay acento (D-60).
        accent::set_custom_css(loaded.get());
    };
    apply(manager.is_high_contrast());
    manager.connect_high_contrast_notify(move |m| apply(m.is_high_contrast()));
}

/// Atiende los avisos del hilo de D-Bus mientras la ventana exista.
async fn listen(
    mut events: mpsc::UnboundedReceiver<Event>,
    shell: Rc<Shell>,
    conversation: Rc<Conversation>,
) {
    let mut state = String::new();
    while let Some(event) = events.recv().await {
        match event {
            Event::Up(epoch) => {
                conversation.set_epoch(epoch);
                shell.alerts.set_epoch(epoch);
                shell.banner.set_revealed(false);
                // Tras un `ReloadConfig`, Ajustes pasa de «Reiniciando Dayana…» a «Aplicado».
                shell.settings.daemon_up(epoch);
                // Hasta el primer `State` de este demonio no se sabe cómo está (M8).
                shell.set_status("Estado desconocido", "dayana-unknown", None);
                shell.set_provider(None);
                forget_live(&shell, &conversation);
                state.clear();
            }
            Event::Down(e) => {
                shell.banner.set_title(&banner_text(&e));
                shell.banner.set_revealed(true);
                shell.set_status("Desconectada", "dayana-unknown", None);
                shell.set_provider(None);
                shell.set_alerts(None);
                conversation.link_down();
                forget_live(&shell, &conversation);
                shell.settings.set_live(Vec::new());
                // Al volver, el primer `idle` relee la conversación.
                state.clear();
            }
            Event::State(now) => {
                let view = state_view(&now);
                if view.unknown {
                    warn(&format!(
                        "estado desconocido de Dayana: {:?}",
                        strip_unsafe(&now)
                    ));
                }
                shell.set_status(&sidebar_state_label(&now), &view.class, Some(&now));
                conversation.set_state(Some(&now));
                if became_idle(&state, &now) {
                    conversation.reload();
                    shell.reload_visible();
                }
                state = now;
            }
            Event::Approval(view) => {
                // Un Rechazar por defecto no puede quedar sobre una tarjeta que no se ve.
                if conversation.set_approval(view) {
                    shell.show(0);
                }
            }
            Event::ApprovalFailed => {
                conversation.set_approval(ApprovalWire::default());
                conversation.toast("No pude leer la aprobación pendiente: abre Dayana actualizada");
            }
            Event::ReadFailed => {
                conversation.toast("No pude leer el estado de Dayana");
                // Lo último que se vio puede ya no ser cierto; el próximo `State` relee si es reposo.
                shell.set_status("Estado desconocido", "dayana-unknown", None);
                conversation.set_state(None);
                state.clear();
            }
            Event::Sent(sent) => conversation.sent(sent),
            Event::Dictated(said) => conversation.dictated(said),
            Event::Cancelled(done) => conversation.cancelled(done),
            Event::Answered(sent) => conversation.answered(sent),
            Event::Relinking => {
                shell.settings.set_live(Vec::new());
                // Hasta el primer `Providers` y `Alerts` del demonio nuevo no se sabe nada.
                shell.set_provider(None);
                shell.set_alerts(None);
                forget_live(&shell, &conversation);
            }
            Event::Muted(done) => {
                shell.side.mute.set_sensitive(true);
                if let Err(e) = done {
                    shell.toast(&mute_error_text(&e));
                }
            }
            Event::Settings(event) => {
                if let SettingsEvent::Providers(live) = &event {
                    shell.set_provider(Some(live));
                }
                shell.settings.handle(event);
            }
            Event::Alerts(rows) => shell.set_alerts(Some(&rows)),
            // Sin la lista no se sabe qué avisos hay: ni la vieja con sus Entendido ni «sin avisos».
            Event::AlertsFailed => shell.set_alerts(None),
            Event::Dismissed(done) => {
                if let Err(e) = &done {
                    warn(&format!(
                        "DismissAlert falló: {}",
                        cut_chars(one_line(&strip_unsafe(&e.to_string())).chars(), WARN_MAX)
                    ));
                }
                if let Some(text) = dismiss_error_text(&done) {
                    shell.toast(text);
                }
                // Si no se quitó (fallo, o `false`: ya no estaba y quizá no llegue otra lista), el
                // Entendido que se apagó al pulsarlo vuelve a estar activo.
                if !matches!(done, Ok(true)) {
                    shell.alerts.redraw();
                }
            }
            Event::NextMeeting(next) => {
                shell.summary.set_meeting(Some(&next));
                // ADR-47 §4: el resumen se relee también al cambiar la reunión.
                shell.summary.reload();
            }
            Event::MeetingFailed => shell.summary.set_meeting(None),
            Event::Meet(now) => conversation.set_meet(Some(now)),
            Event::MeetFailed => conversation.set_meet(None),
            Event::Accent(parsed) => accent::set(parsed),
            Event::AccentFailed => {
                warn("no se pudo leer el acento del demonio; se queda el que había");
            }
        }
    }
}

/// Sin demonio, o con otro: la reunión, Meet y la voz ya no se saben hasta su primer valor.
fn forget_live(shell: &Shell, conversation: &Conversation) {
    shell.summary.set_meeting(None);
    conversation.set_meet(None);
    conversation.set_state(None);
}

/// Etiqueta de texto plano: `use_markup` y `use_underline` a `false` a propósito, aunque sean los
/// valores por defecto, porque el texto puede venir de fuera.
fn text(label: &str, classes: &[&str]) -> gtk::Label {
    gtk::Label::builder()
        .label(label)
        .use_markup(false)
        .use_underline(false)
        .xalign(0.0)
        .css_classes(classes.to_vec())
        .build()
}
