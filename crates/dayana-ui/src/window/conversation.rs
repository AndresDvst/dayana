//! Página Conversación (F4-U05b, F4.5, RF-06.1, RF-08.4, RF-05.4): la sesión más reciente,
//! la entrada de texto, Detener y la tarjeta de aprobación (`card.rs`).
//!
//! Todo el texto de fuera (turnos, aprobación, errores) pasa por `strip_unsafe` y va con
//! `set_text`, en etiquetas sin markup o en un `TextBuffer`.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use adw::prelude::*;
use dayana_common::db::{Db, DbError, ShownRole, ShownTurn};
use dayana_common::dbus_api::ApprovalWire;
use dayana_ui::{
    ClientError, Shown, answer_id, answer_text, approve_wait, cancel_text, one_line, sendable,
    skipped_text, strip_unsafe,
};
use gtk::glib;
use tokio::sync::mpsc;

use super::card::{CardUi, now_unix};
use super::dbus::Order;
use super::text;

pub struct Conversation {
    pub root: adw::ToastOverlay,
    window: glib::WeakRef<adw::Window>,
    turns: gtk::Box,
    entry: gtk::Entry,
    send: gtk::Button,
    card: CardUi,
    orders: mpsc::UnboundedSender<Order>,
    db_path: Option<PathBuf>,
    /// «Nueva conversación»: el siguiente envío abre otra sesión.
    new_session: Cell<bool>,
    /// El último envío `(texto, new_session)`, para devolverlo a la entrada si falla.
    last_sent: RefCell<Option<(String, bool)>>,
    /// Desde cuándo está activa la ventana; `None` mientras no lo está.
    active_since: Cell<Option<Instant>>,
    shown: RefCell<Shown>,
    /// La época del demonio verificado ahora (ver `dayana_ui::deliverable`).
    epoch: Cell<u64>,
    /// «Caduca en m:ss»: solo existe mientras hay una tarjeta.
    expiry_timer: RefCell<Option<glib::SourceId>>,
    /// La próxima vez que se mira Aprobar; uno como mucho.
    approve_timer: RefCell<Option<glib::SourceId>>,
}

impl Conversation {
    pub fn new(
        window: &adw::Window,
        orders: mpsc::UnboundedSender<Order>,
        db_path: Option<PathBuf>,
    ) -> Rc<Conversation> {
        let (turns, scroller) = turn_list();
        let new_chat = gtk::Button::builder().label("Nueva conversación").build();
        let stop = gtk::Button::builder().label("Detener").build();
        let tools = bar(&[new_chat.upcast_ref(), stop.upcast_ref()]);
        tools.set_halign(gtk::Align::End);
        let entry = gtk::Entry::builder()
            .placeholder_text("Escribe a Dayana…")
            .hexpand(true)
            .build();
        let send = gtk::Button::builder()
            .label("Enviar")
            .css_classes(["suggested-action"])
            .build();
        let input = bar(&[entry.upcast_ref(), send.upcast_ref()]);
        input.set_margin_bottom(12);
        let card = CardUi::new();
        let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
        page.append(&tools);
        page.append(&scroller);
        page.append(&card.frame);
        page.append(&input);
        let root = adw::ToastOverlay::new();
        root.set_child(Some(&page));

        let this = Rc::new(Conversation {
            root,
            window: window.downgrade(),
            turns,
            entry,
            send,
            card,
            orders,
            db_path,
            new_session: Cell::new(false),
            last_sent: RefCell::new(None),
            active_since: Cell::new(None),
            shown: RefCell::new(Shown::default()),
            epoch: Cell::new(0),
            expiry_timer: RefCell::new(None),
            approve_timer: RefCell::new(None),
        });
        let weak = Rc::downgrade(&this);
        this.send.connect_clicked(on(weak.clone(), |c| c.submit()));
        this.entry
            .connect_activate(on(weak.clone(), |c| c.submit()));
        new_chat.connect_clicked(on(weak.clone(), |c| c.start_new()));
        stop.connect_clicked(on(weak.clone(), |c| c.stop()));
        this.card
            .approve
            .connect_clicked(on(weak.clone(), |c| c.click(true)));
        this.card
            .reject
            .connect_clicked(on(weak.clone(), |c| c.click(false)));
        this.reload();
        this
    }

    /// Relee la conversación más reciente de la BD y la vuelve a dibujar. Con «Nueva
    /// conversación» pendiente no se relee la vieja.
    // shortcut: la consulta va en el hilo de GTK y podría parar la ventana hasta 2 s
    // (busy_timeout) si el demonio escribe; pasarla a otro hilo si en la sesión 2 se nota.
    pub fn reload(&self) {
        clear(&self.turns);
        if self.new_session.get() {
            self.turns.append(&placeholder(
                "Conversación nueva: lo próximo que escribas empieza otra.",
            ));
            return;
        }
        match read(self.db_path.as_deref()) {
            Ok(turns) if turns.is_empty() => self.turns.append(&placeholder(
                "Todavía no hay ninguna conversación. Escribe abajo para empezar.",
            )),
            Ok(turns) => {
                for turn in &turns {
                    self.turns.append(&turn_widget(turn));
                }
            }
            Err(e) => self.turns.append(&placeholder(&format!(
                "No se pudo leer la conversación: {}",
                one_line(&strip_unsafe(&e))
            ))),
        }
    }

    fn submit(&self) {
        // Un turno cada vez: el demonio rechazaría otro, e Intro no se salta el botón apagado.
        if !self.send.is_sensitive() {
            return;
        }
        let raw = self.entry.text();
        let Some(text) = sendable(&raw).map(str::to_owned) else {
            return;
        };
        let new_session = self.new_session.replace(false);
        if new_session {
            clear(&self.turns);
        }
        // Se ve ya; al volver `SendText` se relee de la BD.
        self.turns.append(&turn_widget(&ShownTurn {
            role: ShownRole::User,
            at_local: String::new(),
            text: text.clone(),
            tools: Vec::new(),
            skipped: 0,
        }));
        self.entry.set_text("");
        self.send.set_sensitive(false);
        *self.last_sent.borrow_mut() = Some((text.clone(), new_session));
        if !self.order(Order::Send { text, new_session }) {
            self.sent(Err(thread_gone()));
        }
    }

    fn start_new(&self) {
        self.new_session.set(true);
        self.reload();
    }

    fn stop(&self) {
        if !self.order(Order::Cancel) {
            self.cancelled(Err(thread_gone()));
        }
    }

    /// `false` si el hilo de D-Bus ya no recibe órdenes.
    fn order(&self, order: Order) -> bool {
        self.orders.send(order).is_ok()
    }

    pub fn sent(&self, sent: Result<u64, ClientError>) {
        self.send.set_sensitive(true);
        let last = self.last_sent.borrow_mut().take();
        if let Err(e) = sent {
            // Ni el texto ni «Nueva conversación» se pierden: vuelven para reintentar.
            if let Some((text, new_session)) = last {
                if self.entry.text().is_empty() {
                    self.entry.set_text(&text);
                }
                if new_session {
                    self.new_session.set(true);
                }
            }
            self.toast(&format!(
                "No se pudo enviar: {}. El texto vuelve a la entrada.",
                one_line(&strip_unsafe(&e.to_string()))
            ));
        }
        // Quita la burbuja provisional y pone lo que de verdad se guardó.
        self.reload();
    }

    pub fn cancelled(&self, done: Result<bool, ClientError>) {
        self.send.set_sensitive(true);
        if let Some(text) = cancel_text(&done) {
            self.toast(&text);
        }
    }

    pub fn answered(self: &Rc<Self>, sent: Result<bool, ClientError>) {
        // Con `true`, la respuesta en curso sigue hasta que cambie `Approval`: sin segundo clic.
        if sent != Ok(true) {
            self.shown.borrow_mut().answering = false;
            self.card.reject.set_sensitive(true);
        }
        if let Some(text) = answer_text(&sent) {
            self.toast(&text);
        }
        self.refresh_approve();
    }

    /// Hay un demonio verificado nuevo: las tarjetas de antes no se le pueden responder.
    pub fn set_epoch(&self, epoch: u64) {
        self.epoch.set(epoch);
    }

    /// Sin demonio: nada que aprobar, y Enviar vuelve (la orden recibirá el error).
    pub fn link_down(self: &Rc<Self>) {
        self.send.set_sensitive(true);
        self.set_approval(ApprovalWire::default());
    }

    pub fn toast(&self, text: &str) {
        // `AdwToast` interpreta markup por defecto (O-2).
        let toast = adw::Toast::builder().title(text).use_markup(false).build();
        self.root.add_toast(toast);
    }

    /// Muestra la aprobación pendiente (`ApprovalWire::default()` si no hay). `true` si aparece
    /// una tarjeta nueva, para que la ventana la lleve a la vista.
    pub fn set_approval(self: &Rc<Self>, view: ApprovalWire) -> bool {
        {
            let mut shown = self.shown.borrow_mut();
            if !shown.set(view, Instant::now()) {
                return false;
            }
            shown.epoch = self.epoch.get();
        }
        let shown = self.shown.borrow();
        self.card.show(shown.card.as_ref(), shown.view.expires_at);
        let has_card = shown.card.is_some();
        let answerable = shown.card.as_ref().is_some_and(|c| c.approve_id.is_some());
        drop(shown);
        if let Some(window) = self.window.upgrade() {
            // Un Intro sin mirar rechaza; nunca aprueba (RF-05.4).
            let default = answerable.then_some(&self.card.reject);
            window.set_default_widget(default);
        }
        if has_card {
            self.start_expiry();
        } else if let Some(timer) = self.expiry_timer.borrow_mut().take() {
            timer.remove();
        }
        self.refresh_approve();
        has_card
    }

    fn start_expiry(self: &Rc<Self>) {
        if self.expiry_timer.borrow().is_some() {
            return;
        }
        let weak = Rc::downgrade(self);
        let timer = glib::timeout_add_local(Duration::from_secs(1), move || {
            let Some(this) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let at = this.shown.borrow().view.expires_at;
            this.card.set_expiry(at);
            // Al caducar, Aprobar se apaga.
            this.refresh_approve();
            glib::ControlFlow::Continue
        });
        *self.expiry_timer.borrow_mut() = Some(timer);
    }

    /// La ventana se activó o se desactivó: la cuenta de la activación empieza de nuevo.
    pub fn set_active(self: &Rc<Self>, active: bool) {
        self.active_since.set(active.then(Instant::now));
        self.refresh_approve();
    }

    /// Al cerrar la ventana: sin temporizadores sueltos.
    pub fn close(&self) {
        for timer in [&self.expiry_timer, &self.approve_timer] {
            if let Some(timer) = timer.borrow_mut().take() {
                timer.remove();
            }
        }
    }

    /// El id que manda ahora el botón (Aprobar o Rechazar), según `answer_id`.
    fn answer(&self, approve: bool) -> Option<u64> {
        let (active, since_shown, since_activated, expired) = self.clocks();
        let shown = self.shown.borrow();
        answer_id(
            shown.card.as_ref(),
            shown.answering,
            approve,
            active,
            since_shown,
            since_activated,
            expired,
        )
    }

    /// `(activa, desde que se vio, desde la activación, caducada)` de ahora.
    fn clocks(&self) -> (bool, Option<Duration>, Duration, bool) {
        let active = self.window.upgrade().is_some_and(|w| w.is_active());
        let shown = self.shown.borrow();
        let since_activated = self
            .active_since
            .get()
            .map_or(Duration::ZERO, |at| at.elapsed());
        let expired = now_unix() >= shown.view.expires_at;
        (
            active,
            shown.shown_at.map(|at| at.elapsed()),
            since_activated,
            expired,
        )
    }

    /// Activa o desactiva Aprobar y, si aún falta, lo vuelve a mirar cuando toque.
    fn refresh_approve(self: &Rc<Self>) {
        self.card.approve.set_sensitive(self.answer(true).is_some());
        if let Some(old) = self.approve_timer.borrow_mut().take() {
            old.remove();
        }
        // Solo si Aprobar podría activarse esperando: hay `approve_id`, nada en curso y no caducó.
        let (active, since_shown, since_activated, expired) = self.clocks();
        let waiting = {
            let shown = self.shown.borrow();
            !shown.answering
                && !expired
                && shown.card.as_ref().is_some_and(|c| c.approve_id.is_some())
        };
        let Some(wait) = since_shown
            .filter(|_| waiting)
            .and_then(|shown| approve_wait(active, shown, since_activated))
        else {
            return;
        };
        // GLib puede llegar unos ms antes: entonces se vuelve a armar con lo que falte.
        let weak = Rc::downgrade(self);
        let timer = glib::timeout_add_local_once(wait, move || {
            if let Some(this) = weak.upgrade() {
                // Este ya se disparó: no se quita después.
                *this.approve_timer.borrow_mut() = None;
                this.refresh_approve();
            }
        });
        *self.approve_timer.borrow_mut() = Some(timer);
    }

    /// Aprobar o Rechazar: `answer_id` se mira otra vez aquí, justo antes de enviar la orden.
    fn click(self: &Rc<Self>, approve: bool) {
        let Some(id) = self.answer(approve) else {
            return;
        };
        let epoch = {
            let mut shown = self.shown.borrow_mut();
            shown.answering = true;
            shown.epoch
        };
        self.card.approve.set_sensitive(false);
        self.card.reject.set_sensitive(false);
        if !self.order(Order::Answer { id, approve, epoch }) {
            self.answered(Err(thread_gone()));
        }
    }
}

fn thread_gone() -> ClientError {
    ClientError::Dbus("el hilo de D-Bus terminó".to_owned())
}

/// Un manejador de señal que llama a `f` mientras la página exista.
fn on<W>(weak: Weak<Conversation>, f: impl Fn(&Rc<Conversation>) + 'static) -> impl Fn(&W) {
    move |_| {
        if let Some(this) = weak.upgrade() {
            f(&this);
        }
    }
}

fn clear(list: &gtk::Box) {
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }
}

/// La lista de turnos dentro de su `ScrolledWindow`.
fn turn_list() -> (gtk::Box, gtk::ScrolledWindow) {
    let turns = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(12)
        .margin_bottom(12)
        .margin_start(18)
        .margin_end(18)
        .build();
    let scroller = gtk::ScrolledWindow::builder()
        .child(&turns)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .build();
    // Lo nuevo está abajo: al crecer el contenido, se baja hasta el final.
    scroller
        .vadjustment()
        .connect_upper_notify(|adj| adj.set_value(adj.upper()));
    (turns, scroller)
}

/// Una fila de controles con los márgenes de la página.
fn bar(widgets: &[&gtk::Widget]) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    row.set_margin_top(8);
    row.set_margin_start(18);
    row.set_margin_end(18);
    for widget in widgets {
        row.append(*widget);
    }
    row
}

/// Los turnos de la sesión más reciente; vacío si aún no hay BD o sesión.
fn read(path: Option<&Path>) -> Result<Vec<ShownTurn>, String> {
    let Some(path) = path else {
        return Err("no se sabe dónde está la base de datos (falta HOME)".to_owned());
    };
    let db = match Db::open_existing(path) {
        Ok(db) => db,
        // El demonio aún no la ha creado: no hay conversación, no es un fallo.
        Err(DbError::Io { source, .. }) if source.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Vec::new());
        }
        Err(e) => return Err(e.to_string()),
    };
    match db.latest_session().map_err(|e| e.to_string())? {
        Some(session) => db.conversation_turns(session).map_err(|e| e.to_string()),
        None => Ok(Vec::new()),
    }
}

fn placeholder(message: &str) -> gtk::Label {
    let label = text(message, &["dim-label"]);
    label.set_wrap(true);
    label.set_vexpand(true);
    label.set_valign(gtk::Align::Center);
    label.set_halign(gtk::Align::Center);
    label
}

/// Un turno: quién y cuándo, su texto, sus herramientas como chips y lo que no se pudo mostrar.
fn turn_widget(turn: &ShownTurn) -> gtk::Box {
    let who = match turn.role {
        ShownRole::User => "Tú",
        ShownRole::Assistant => "Dayana",
    };
    let bubble = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .css_classes(["card"])
        .build();
    let head = if turn.at_local.is_empty() {
        who.to_owned()
    } else {
        format!("{who} · {}", one_line(&strip_unsafe(&turn.at_local)))
    };
    bubble.append(&padded(text(&head, &["caption-heading", "dim-label"])));
    if !turn.text.is_empty() {
        let body = text(&strip_unsafe(&turn.text), &[]);
        body.set_wrap(true);
        body.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        body.set_selectable(true);
        bubble.append(&padded(body));
    }
    if !turn.tools.is_empty() {
        bubble.append(&chips(&turn.tools));
    }
    if let Some(note) = skipped_text(turn.skipped) {
        bubble.append(&padded(text(&note, &["caption", "dim-label"])));
    }
    if turn.role == ShownRole::User {
        bubble.set_margin_start(48);
    } else {
        bubble.set_margin_end(48);
    }
    bubble
}

/// Los nombres de las herramientas, como chips de texto.
fn chips(tools: &[String]) -> gtk::FlowBox {
    let chips = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .column_spacing(6)
        .row_spacing(6)
        .margin_start(12)
        .margin_end(12)
        .margin_bottom(8)
        .build();
    for tool in tools {
        chips.append(&text(
            &one_line(&strip_unsafe(tool)),
            &["caption", "monospace"],
        ));
    }
    chips
}

fn padded(label: gtk::Label) -> gtk::Label {
    label.set_margin_top(6);
    label.set_margin_bottom(6);
    label.set_margin_start(12);
    label.set_margin_end(12);
    label
}
