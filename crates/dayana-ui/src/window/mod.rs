//! `dayana-ui` sin argumentos (F4-U05b, F4.5, ADR-29): la ventana de Dayana. Una sola
//! `adw::Application`, una sola instancia y ninguna `GAction` (R-39): todo va con
//! `connect_clicked`, porque las acciones de `app.*` y `win.*` se publican en el bus.
//!
//! GTK va en el hilo principal y D-Bus en el suyo (`dbus.rs`).

mod actions;
mod card;
mod conversation;
mod dbus;
mod history;
mod notes;
mod settings;
mod turns;

use std::cell::Cell;
use std::path::PathBuf;
use std::process::ExitCode;
use std::rc::Rc;

use adw::prelude::*;
use dayana_common::paths::Paths;
use dayana_ui::{banner_text, became_idle, state_view, strip_unsafe};
use gtk::glib;
use rustix::process::{Resource, Rlimit, setrlimit};
use tokio::sync::mpsc;

use crate::warn;
use actions::Actions;
use conversation::Conversation;
use dbus::Event;
use history::History;
use notes::Notes;
use settings::Settings;

const APP_ID: &str = "io.github.andresdvst.Dayana.Window";

/// Las entradas de la barra lateral: nombre en la pila, título e icono.
const PAGES: [(&str, &str, &str); 5] = [
    ("conversation", "Conversación", "user-available-symbolic"),
    ("history", "Historial", "document-open-recent-symbolic"),
    ("log", "Registro", "view-list-symbolic"),
    ("notes", "Notas", "accessories-text-editor-symbolic"),
    ("settings", "Ajustes", "emblem-system-symbolic"),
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
    split: adw::NavigationSplitView,
    stack: gtk::Stack,
    content: adw::NavigationPage,
    list: gtk::ListBox,
    banner: adw::Banner,
    pill: gtk::Label,
    history: Rc<History>,
    actions: Rc<Actions>,
    notes: Rc<Notes>,
    settings: Rc<Settings>,
}

impl Shell {
    /// Lleva la vista a la página `index` de [`PAGES`].
    fn show(&self, index: usize) {
        let Some((name, title, _)) = PAGES.get(index) else {
            return;
        };
        self.stack.set_visible_child_name(name);
        // Al mostrarse, Historial y Registro se releen.
        self.reload(name);
        self.content.set_title(title);
        self.split.set_show_content(true);
        // `index` sale de `PAGES` (5 entradas): siempre cabe en `i32`.
        if let Some(row) = i32::try_from(index)
            .ok()
            .and_then(|i| self.list.row_at_index(i))
        {
            self.list.select_row(Some(&row));
        }
    }

    /// Relee la página `name` si lee la BD. Conversación se relee por su cuenta.
    fn reload(&self, name: &str) {
        match name {
            "history" => self.history.reload(),
            "log" => self.actions.reload(),
            "notes" => self.notes.reload(),
            // Lo que se esté editando no se pisa: Ajustes solo se relee sin cambios pendientes.
            "settings" if !self.settings.has_unsaved() => self.settings.reload(),
            _ => {}
        }
    }

    /// Relee la página que se ve; las otras se releen al mostrarse. Ajustes no: rehacer sus filas
    /// le quitaría el foco a quien escribe, y su estado en vivo llega por `Providers`.
    fn reload_visible(&self) {
        if let Some(name) = self.stack.visible_child_name()
            && name != "settings"
        {
            self.reload(&name);
        }
    }

    fn set_pill(&self, label: &str, class: &str) {
        self.pill.set_text(label);
        self.pill.set_css_classes(&["caption-heading", class]);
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
    let paths = paths();
    let db = paths.as_ref().map(|p| p.db_file.clone());
    let settings = Settings::new(paths, order_tx.clone());
    let conversation = Conversation::new(&window, order_tx, db.clone());
    let shell = Rc::new(shell(
        &conversation,
        Pages {
            history: History::new(db.clone()),
            actions: Actions::new(db.clone()),
            notes: Notes::new(db),
            settings,
        },
    ));
    window.set_content(Some(&shell.split));
    shell.list.connect_row_activated({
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

/// La barra lateral y el cuerpo, con las cinco páginas.
/// Las páginas que leen la BD, además de Conversación.
struct Pages {
    history: Rc<History>,
    actions: Rc<Actions>,
    notes: Rc<Notes>,
    settings: Rc<Settings>,
}

fn shell(conversation: &Conversation, pages: Pages) -> Shell {
    let Pages {
        history,
        actions,
        notes,
        settings,
    } = pages;
    let stack = gtk::Stack::new();
    stack.add_named(&conversation.root, Some(PAGES[0].0));
    stack.add_named(&history.root, Some(PAGES[1].0));
    stack.add_named(&actions.root, Some(PAGES[2].0));
    stack.add_named(&notes.root, Some(PAGES[3].0));
    stack.add_named(&settings.root, Some(PAGES[4].0));
    // `AdwBanner` interpreta markup por defecto (O-2) y su texto puede traer un error de fuera.
    let banner = adw::Banner::builder()
        .title("Dayana no está activa")
        .use_markup(false)
        .revealed(false)
        .build();
    let body = adw::ToolbarView::new();
    body.add_top_bar(&adw::HeaderBar::new());
    body.add_top_bar(&banner);
    body.set_content(Some(&stack));
    let content = adw::NavigationPage::builder()
        .title(PAGES[0].1)
        .child(&body)
        .build();

    let (sidebar, list, pill) = sidebar();
    let split = adw::NavigationSplitView::builder()
        .sidebar(&sidebar)
        .content(&content)
        .build();
    Shell {
        split,
        stack,
        content,
        list,
        banner,
        pill,
        history,
        actions,
        notes,
        settings,
    }
}

/// La barra lateral: las 5 entradas y, abajo, la minipíldora del estado.
fn sidebar() -> (adw::NavigationPage, gtk::ListBox, gtk::Label) {
    let list = gtk::ListBox::builder()
        .css_classes(["navigation-sidebar"])
        .build();
    for (_, title, icon) in &PAGES {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        row.append(&gtk::Image::from_icon_name(icon));
        row.append(&text(title, &[]));
        list.append(&row);
    }
    let pill = text("Desconectada", &["caption-heading", "dayana-unknown"]);
    pill.set_margin_top(8);
    pill.set_margin_bottom(8);
    pill.set_halign(gtk::Align::Center);
    let side = adw::ToolbarView::new();
    side.add_top_bar(&adw::HeaderBar::new());
    side.set_content(Some(&list));
    side.add_bottom_bar(&pill);
    let page = adw::NavigationPage::builder()
        .title("Dayana")
        .child(&side)
        .build();
    (page, list, pill)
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
                shell.banner.set_revealed(false);
                // Tras un `ReloadConfig`, Ajustes pasa de «Reiniciando Dayana…» a «Aplicado».
                shell.settings.daemon_up();
                // Hasta el primer `State` de este demonio no se sabe cómo está (M8).
                shell.set_pill("Estado desconocido", "dayana-unknown");
                state.clear();
            }
            Event::Down(e) => {
                shell.banner.set_title(&banner_text(&e));
                shell.banner.set_revealed(true);
                shell.set_pill("Desconectada", "dayana-unknown");
                conversation.link_down();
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
                shell.set_pill(&view.label, &view.class);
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
            Event::ReadFailed => {
                conversation.toast("No pude leer el estado de Dayana");
                // Lo último que se vio puede ya no ser cierto; el próximo `State` relee si es reposo.
                shell.set_pill("Estado desconocido", "dayana-unknown");
                state.clear();
            }
            Event::Sent(sent) => conversation.sent(sent),
            Event::Cancelled(done) => conversation.cancelled(done),
            Event::Answered(sent) => conversation.answered(sent),
            Event::Providers(live) => shell.settings.set_live(live),
            Event::Reloaded(result) => shell.settings.reloaded(&result),
        }
    }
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
