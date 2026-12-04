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
use dayana_common::db::{HISTORY_SHOWN, Page, ShownRole, ShownTurn};
use dayana_common::dbus_api::{ApprovalWire, MeetWire, WireState};
use dayana_ui::{
    AttachKind, ClientError, FILE_FILTERS, Painted, Shown, aloud_visible, answer_id, answer_text,
    approve_wait, attach_kind, attach_line, attach_name, cancel_text, chip_text, dictate_enabled,
    dictation_overdue, failed_send_text, heard_state, one_line, outgoing, painted_session,
    restore_attach, restore_failed, strip_unsafe, submission, typing_visible, voice_hint_visible,
};
use gtk::glib;
use tokio::sync::mpsc;

// `now_unix` de `dayana_ui`: con un reloj anterior a 1970 da 0 y Aprobar sigue sin caducar (lo
// decide el demonio); con uno que no cabe, el máximo, y Aprobar queda desactivado (falla cerrado).
use super::card::CardUi;
use super::dbus::{DICTATE_TIMEOUT, Order};
use super::text;
use super::turns::{Unread, clear, more_note, open_db, placeholder, turn_widget};
use dayana_ui::now_unix;

pub struct Conversation {
    pub root: adw::ToastOverlay,
    window: glib::WeakRef<adw::Window>,
    turns: gtk::Box,
    /// La burbuja «escribiendo» (PN.1, RF-06.1), visible solo con `thinking`. Va fuera de `turns`,
    /// así que `reload()` y `clear()` no la tocan.
    typing: gtk::Box,
    entry: gtk::Entry,
    send: gtk::Button,
    /// «Dictar» (PN4c): pide una frase y la deja en la entrada.
    dictate: gtk::Button,
    /// Hay un `Dictate` en curso: «Dictar» sigue apagado aunque cambie `State`.
    dictating: Cell<bool>,
    /// El número del último dictado pedido, para que su guardia no cierre otro.
    dictation: Cell<u64>,
    /// El chip «nombre ✕» sobre la entrada (PN4c); pulsarlo quita el adjunto. Oculto sin adjunto.
    chip: gtk::Button,
    /// El adjunto del próximo envío (PN4c): su ruta y lo que enseña el chip, nunca el contenido.
    attach: RefCell<Option<Pending>>,
    /// «Con voz»: la respuesta de lo que se envíe se dice en voz alta.
    aloud: gtk::ToggleButton,
    card: CardUi,
    orders: mpsc::UnboundedSender<Order>,
    db_path: Option<PathBuf>,
    /// «Nueva conversación»: el siguiente envío abre otra sesión.
    new_session: Cell<bool>,
    /// La sesión que se retoma (PN2b): el siguiente envío lleva su id y ya vuelve a cero; `None`
    /// si no se ha pedido ninguna y «Nueva conversación» la anula.
    pending_resume: Cell<Option<u64>>,
    /// El último envío `(texto, new_session, resume)` y su adjunto, para devolverlos si falla
    /// (PN2b, PN4c).
    last_sent: RefCell<Option<(Sent, Option<Pending>)>>,
    /// Desde cuándo está activa la ventana; `None` mientras no lo está.
    active_since: Cell<Option<Instant>>,
    shown: RefCell<Shown>,
    /// La época del demonio verificado ahora (ver `dayana_ui::deliverable`).
    epoch: Cell<u64>,
    /// «Caduca en m:ss»: solo existe mientras hay una tarjeta.
    expiry_timer: RefCell<Option<glib::SourceId>>,
    /// La próxima vez que se mira Aprobar; uno como mucho.
    approve_timer: RefCell<Option<glib::SourceId>>,
    /// Lo último que `State` dijo de la voz ([`heard_state`]); `None` si no se sabe.
    heard: Cell<Option<WireState>>,
    /// El último `State` tal cual (con `thinking` y `approval`); `None` si no se sabe.
    state: Cell<Option<WireState>>,
    /// El estado de `Meet`; `None` si no se sabe (sin leer, o sin la propiedad).
    meet: Cell<Option<MeetWire>>,
}

/// `(texto, new_session, resume)` de un envío, como lo devuelve [`restore_failed`].
type Sent = (String, bool, u64);

/// Un adjunto elegido y aún sin enviar (PN4c).
#[derive(Clone)]
struct Pending {
    path: String,
    name: String,
    kind: AttachKind,
    size: u64,
}

impl Conversation {
    pub fn new(
        window: &adw::Window,
        orders: mpsc::UnboundedSender<Order>,
        db_path: Option<PathBuf>,
    ) -> Rc<Conversation> {
        let (turns, typing, scroller) = turn_list();
        let new_chat = gtk::Button::builder().label("Nueva conversación").build();
        let stop = gtk::Button::builder().label("Detener").build();
        // Empieza apagado y oculto; `set_state` lo muestra si la voz no está apagada.
        let aloud = gtk::ToggleButton::builder()
            .label("Con voz")
            .tooltip_text(
                "Dayana dice la respuesta en voz alta (no con la pantalla bloqueada ni en una reunión)",
            )
            .visible(false)
            .build();
        let title = text("Conversación", &["title-1"]);
        title.set_hexpand(true);
        let tools = bar(&[
            title.upcast_ref(),
            aloud.upcast_ref(),
            new_chat.upcast_ref(),
            stop.upcast_ref(),
        ]);
        let entry = gtk::Entry::builder()
            .placeholder_text("Escribe a Dayana…")
            .hexpand(true)
            .build();
        let send = gtk::Button::builder()
            .label("Enviar")
            .css_classes(["suggested-action"])
            .build();
        // PN4c: la etiqueta es el nombre accesible (Orca lee «Adjuntar» y «Dictar»). «Dictar» nace
        // apagado hasta el primer `State`.
        let attach = icon_button("mail-attachment-symbolic", "Adjuntar");
        attach.set_tooltip_text(Some("Adjuntar un archivo de texto, una imagen o un PDF"));
        let dictate = icon_button("audio-input-microphone-symbolic", "Dictar");
        dictate.set_sensitive(false);
        dictate.set_tooltip_text(Some(DICTATE_OFF));
        let input = bar(&[
            attach.upcast_ref(),
            dictate.upcast_ref(),
            entry.upcast_ref(),
            send.upcast_ref(),
        ]);
        input.set_margin_bottom(12);
        let chip = gtk::Button::builder()
            .css_classes(["dayana-attach-chip"])
            .tooltip_text("Quitar el adjunto")
            .halign(gtk::Align::Start)
            .margin_top(8)
            .margin_start(18)
            .visible(false)
            .build();
        let card = CardUi::new();
        let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
        page.append(&tools);
        page.append(&scroller);
        page.append(&card.frame);
        page.append(&chip);
        page.append(&input);
        let root = adw::ToastOverlay::new();
        root.set_child(Some(&page));

        let this = Rc::new(Conversation {
            root,
            window: window.downgrade(),
            turns,
            typing,
            entry,
            send,
            dictate,
            dictating: Cell::new(false),
            dictation: Cell::new(0),
            chip,
            attach: RefCell::new(None),
            aloud,
            card,
            orders,
            db_path,
            new_session: Cell::new(false),
            pending_resume: Cell::new(None),
            last_sent: RefCell::new(None),
            active_since: Cell::new(None),
            shown: RefCell::new(Shown::default()),
            epoch: Cell::new(0),
            expiry_timer: RefCell::new(None),
            approve_timer: RefCell::new(None),
            heard: Cell::new(None),
            state: Cell::new(None),
            meet: Cell::new(None),
        });
        let weak = Rc::downgrade(&this);
        this.send.connect_clicked(on(weak.clone(), |c| c.submit()));
        this.entry
            .connect_activate(on(weak.clone(), |c| c.submit()));
        attach.connect_clicked(on(weak.clone(), |c| c.pick_attach()));
        this.dictate
            .connect_clicked(on(weak.clone(), |c| c.start_dictation()));
        this.chip
            .connect_clicked(on(weak.clone(), |c| c.set_attach(None)));
        new_chat.connect_clicked(on(weak.clone(), |c| c.start_new()));
        stop.connect_clicked(on(weak.clone(), |c| c.stop()));
        this.card
            .approve
            .connect_clicked(on(weak.clone(), |c| c.click(true)));
        this.card
            .reject
            .connect_clicked(on(weak.clone(), |c| c.click(false)));
        // A1 de la G2 de cierre de F4: al bajar por el detalle, Aprobar se vuelve a mirar.
        let scrolled = weak.clone();
        this.card.connect_scrolled(move || {
            if let Some(this) = scrolled.upgrade() {
                this.refresh_approve();
            }
        });
        this.reload();
        this
    }

    /// Relee la conversación más reciente de la BD y la vuelve a dibujar. Con «Nueva
    /// conversación» pendiente no se relee la vieja.
    // shortcut: la consulta va en el hilo de GTK y podría parar la ventana hasta 2 s
    // (busy_timeout) si el demonio escribe; pasarla a otro hilo si en la sesión 2 se nota.
    pub fn reload(&self) {
        clear(&self.turns);
        // Qué se pinta lo decide la vista (PN2b): con una sesión pendiente de retomar, su cadena.
        let painted = painted_session(self.new_session.get(), self.pending_resume.get());
        if painted == Painted::New {
            self.turns.append(&placeholder(
                "Conversación nueva: lo próximo que escribas empieza otra.",
            ));
            return;
        }
        match read(self.db_path.as_deref(), painted) {
            Ok(page) if page.rows.is_empty() => self.turns.append(&placeholder(
                "Todavía no hay ninguna conversación. Escribe abajo para empezar.",
            )),
            Ok(page) => {
                if page.more {
                    self.turns.append(&more_note(HISTORY_SHOWN));
                }
                for turn in &page.rows {
                    self.turns.append(&turn_widget(turn));
                }
            }
            Err(e) => self.turns.append(&placeholder(&e.text("la conversación"))),
        }
        // Se va a retomar: lo próximo que escriba continúa esa conversación (PN2b).
        if matches!(painted, Painted::Chain(_)) {
            self.turns
                .append(&placeholder("Lo que escribas continúa esta conversación."));
        }
    }

    fn submit(&self) {
        // Un turno cada vez: el demonio rechazaría otro, e Intro no se salta el botón apagado.
        if !self.send.is_sensitive() {
            return;
        }
        let raw = self.entry.text();
        let attach = self.attach.borrow().clone();
        // Solo la ruta viaja, nunca el contenido; con adjunto, el texto puede ir vacío (ADR-61).
        let Some((text, path)) = outgoing(&raw, attach.as_ref().map(|a| a.path.as_str()))
            .map(|(t, p)| (t.to_owned(), p.to_owned()))
        else {
            return;
        };
        let new_session = self.new_session.replace(false);
        // El `resume` y lo que queda pendiente, en la vista (PN2b).
        let plan = submission(self.pending_resume.get(), new_session);
        self.pending_resume.set(plan.pending_after);
        let resume = plan.resume;
        if new_session {
            clear(&self.turns);
        }
        // Se ve ya, como saldrá de la BD; al volver `SendText` se relee.
        let shown = [
            text.clone(),
            attach
                .as_ref()
                .map_or_else(String::new, |a| attach_line(a.kind, &a.name)),
        ];
        self.turns.append(&turn_widget(&ShownTurn {
            role: ShownRole::User,
            at_local: String::new(),
            text: shown
                .iter()
                .filter(|t| !t.is_empty())
                .cloned()
                .collect::<Vec<_>>()
                .join("\n"),
            calls: Vec::new(),
            skipped: 0,
        }));
        self.entry.set_text("");
        self.set_attach(None);
        self.send.set_sensitive(false);
        *self.last_sent.borrow_mut() = Some(((text.clone(), new_session, resume), attach));
        if !self.order(Order::Send {
            text,
            new_session,
            resume,
            path,
            aloud: self.aloud.is_active(),
        }) {
            self.sent(Err(thread_gone()));
        }
    }

    /// «Retomar esta conversación» (PN2b): lo próximo que se escriba continúa la sesión `id`.
    /// Anula «Nueva conversación» y deja la nota a la vista.
    pub fn resume_request(&self, id: i64) {
        // Los ids de sesión son positivos y caben en `u64`; uno negativo o cero no puede
        // retomarse. El id viene de la propia lista del Historial (siempre positivo), así que
        // esto solo cubre un dato corrupto: se avisa en el registro (dayana-ui no usa `tracing`).
        let Some(id) = u64::try_from(id).ok().filter(|id| *id != 0) else {
            eprintln!("dayana-ui: se ignora «Retomar» con un id de sesión no válido ({id})");
            return;
        };
        self.new_session.set(false);
        self.pending_resume.set(Some(id));
        self.reload();
    }

    fn start_new(&self) {
        self.new_session.set(true);
        // «Nueva conversación» deja de retomar la vieja (PN2b).
        self.pending_resume.set(None);
        self.reload();
    }

    fn stop(&self) {
        if !self.order(Order::Cancel) {
            self.cancelled(Err(thread_gone()));
        }
    }

    /// Pone (o quita, con `None`) el adjunto del próximo envío y su chip (PN4c).
    fn set_attach(&self, pending: Option<Pending>) {
        if let Some(p) = &pending {
            self.chip.set_label(&chip_text(&p.name, p.size, p.kind));
        }
        self.chip.set_visible(pending.is_some());
        *self.attach.borrow_mut() = pending;
    }

    /// «Adjuntar» (PN4c): el diálogo de archivos con los filtros de [`FILE_FILTERS`]. Solo se
    /// guarda la ruta: el contenido lo lee el demonio, con su política de rutas.
    fn pick_attach(self: &Rc<Self>) {
        // El diálogo abre con el primer filtro de `FILE_FILTERS`, «Todo lo admitido» (AR-24).
        let filters = gtk::gio::ListStore::new::<gtk::FileFilter>();
        for f in FILE_FILTERS {
            let filter = gtk::FileFilter::new();
            filter.set_name(Some(f.name));
            for suffix in f.suffixes {
                filter.add_suffix(suffix);
            }
            for mime in f.mimes {
                filter.add_mime_type(mime);
            }
            filters.append(&filter);
        }
        let dialog = gtk::FileDialog::builder()
            .title("Adjuntar un archivo")
            .modal(true)
            .filters(&filters)
            .build();
        let weak = Rc::downgrade(self);
        let window = self.window.upgrade();
        dialog.open(
            window.as_ref(),
            gtk::gio::Cancellable::NONE,
            move |result| {
                let Some(this) = weak.upgrade() else {
                    return;
                };
                match result {
                    Ok(file) => this.picked(&file),
                    // Cerrar el diálogo no es un error.
                    Err(e) if e.matches(gtk::DialogError::Dismissed) => {}
                    Err(e) => this.toast(&format!(
                        "No se pudo abrir el diálogo de archivos: {}",
                        one_line(&strip_unsafe(e.message()))
                    )),
                }
            },
        );
    }

    /// El archivo elegido en «Adjuntar». D-Bus solo lleva UTF-8, y el demonio solo lee rutas
    /// locales: lo demás se avisa aquí en vez de mandar una ruta rota. El tamaño (para el aviso
    /// del chip) se pide a GIO sin parar el hilo de GTK; el chip sale al volver.
    fn picked(self: &Rc<Self>, file: &gtk::gio::File) {
        let Some(path) = file.path() else {
            self.toast("Solo se pueden adjuntar archivos de este equipo");
            return;
        };
        let Some(text) = path.to_str().map(str::to_owned) else {
            self.toast("No se puede adjuntar: el nombre del archivo no es UTF-8");
            return;
        };
        let weak = Rc::downgrade(self);
        file.query_info_async(
            gtk::gio::FILE_ATTRIBUTE_STANDARD_SIZE,
            gtk::gio::FileQueryInfoFlags::NONE,
            glib::Priority::DEFAULT,
            gtk::gio::Cancellable::NONE,
            move |info| {
                let Some(this) = weak.upgrade() else {
                    return;
                };
                match info {
                    // GIO no da tamaños negativos; si alguno llegara, 0 solo quita el aviso.
                    Ok(info) => this.set_attach(Some(Pending {
                        name: attach_name(&path),
                        kind: attach_kind(&path),
                        size: u64::try_from(info.size()).unwrap_or(0),
                        path: text,
                    })),
                    Err(e) => this.toast(&format!(
                        "No se puede leer el archivo: {}",
                        one_line(&strip_unsafe(e.message()))
                    )),
                }
            },
        );
    }

    /// «Dictar» (PN4c): pide una frase; vuelve en [`Conversation::dictated`]. Si el hilo de D-Bus
    /// muriera con la orden ya aceptada, nadie contestaría: un guardia, algo después del plazo de
    /// la llamada, lo cierra para que «Dictar» no quede apagado para siempre.
    fn start_dictation(self: &Rc<Self>) {
        let id = self.dictation.get().wrapping_add(1);
        self.dictation.set(id);
        self.dictating.set(true);
        self.refresh_dictate();
        if !self.order(Order::Dictate) {
            self.dictated(Err(format!("No se pudo dictar: {}", thread_gone())));
            return;
        }
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(DICTATE_TIMEOUT + DICTATE_GUARD_MARGIN, move || {
            if let Some(this) = weak.upgrade()
                && dictation_overdue(this.dictating.get(), this.dictation.get(), id)
            {
                this.dictated(Err(
                    "Dayana no contestó al dictado: vuelve a intentarlo".into()
                ));
            }
        });
    }

    /// Volvió `Dictate` (PN4c): el texto se añade a la entrada **sin enviarlo**, para revisarlo.
    pub fn dictated(&self, result: Result<String, String>) {
        self.dictating.set(false);
        self.refresh_dictate();
        match result {
            Ok(said) => {
                let said = one_line(&strip_unsafe(&said));
                let said = said.trim();
                if said.is_empty() {
                    self.toast("No te oí: vuelve a intentarlo");
                    return;
                }
                let mut text = self.entry.text().to_string();
                if !text.is_empty() && !text.ends_with(' ') {
                    text.push(' ');
                }
                text.push_str(said);
                self.entry.set_text(&text);
                self.entry.grab_focus_without_selecting();
                self.entry.set_position(-1);
            }
            Err(why) => self.toast(&one_line(&strip_unsafe(&why))),
        }
    }

    /// «Dictar» se apaga con la voz silenciada o apagada (ADR-61 punto 11), con una aprobación
    /// pendiente y mientras dicta. `heard` dice cómo está la voz bajo `thinking` y `approval`.
    fn refresh_dictate(&self) {
        let heard = dictate_enabled(self.heard.get().map(WireState::as_str));
        // Con la voz bien, lo único que `State` añade es `approval`.
        let free = dictate_enabled(self.state.get().map(WireState::as_str));
        self.dictate
            .set_sensitive(heard && free && !self.dictating.get());
        self.dictate.set_tooltip_text(Some(if !heard {
            DICTATE_OFF
        } else if !free {
            "Contesta primero la aprobación pendiente"
        } else {
            "Dicta una frase: se escribe en la entrada sin enviarse"
        }));
    }

    /// `false` si el hilo de D-Bus ya no recibe órdenes.
    fn order(&self, order: Order) -> bool {
        self.orders.send(order).is_ok()
    }

    pub fn sent(&self, sent: Result<u64, ClientError>) {
        self.send.set_sensitive(true);
        let last = self.last_sent.borrow_mut().take();
        if let Err(e) = sent {
            // Ni el texto, ni «Nueva conversación», ni retomar se pierden: vuelven a intentarlo.
            // La regla está en la vista (`restore_failed`) para poder probarla sin GTK.
            // Si mientras iba el envío se pulsó «Retomar» o «Nueva conversación», eso manda.
            let chose = self.new_session.get() || self.pending_resume.get().is_some();
            let (sent, attach) = last.unzip();
            let empty = self.entry.text().is_empty();
            let restored = restore_failed(sent, empty, chose);
            // El chip vuelve con su texto, salvo que se eligiera otro adjunto entretanto (PN4c).
            let taken = self.attach.borrow().is_some();
            let attach = attach.flatten();
            let had_attach = attach.is_some();
            let back = restore_attach(attach, empty, taken);
            let attach_lost = had_attach && back.is_none();
            // Un envío con solo el adjunto no tiene texto que devolver.
            let text_back = restored.text.as_ref().is_some_and(|t| !t.is_empty());
            if let Some(text) = restored.text {
                self.entry.set_text(&text);
            }
            if restored.new_session {
                self.new_session.set(true);
            }
            if let Some(pending) = restored.pending {
                self.pending_resume.set(Some(pending));
            }
            if back.is_some() {
                self.set_attach(back);
            }
            self.toast(&failed_send_text(
                &one_line(&strip_unsafe(&e.to_string())),
                text_back,
                attach_lost,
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
        self.refresh_voice_hint();
        has_card
    }

    /// Cambió `State` (`None`: no se sabe, sin demonio o sin leer).
    pub fn set_state(&self, state: Option<&str>) {
        self.heard.set(heard_state(self.heard.get(), state));
        self.state.set(state.and_then(WireState::parse));
        // La burbuja «escribiendo» solo con `thinking` (PN.1, RF-06.1).
        self.typing.set_visible(typing_visible(state));
        self.refresh_aloud();
        self.refresh_dictate();
        self.refresh_voice_hint();
    }

    /// Cambió `Meet` (`None`: no se sabe).
    pub fn set_meet(&self, meet: Option<MeetWire>) {
        self.meet.set(meet);
        self.refresh_voice_hint();
    }

    /// Se pulsó Silenciar en la ventana: la pista se oculta ya, sin esperar a un `State` que,
    /// durante una aprobación, seguiría en `approval` (ver el `shortcut:` de [`heard_state`]).
    pub fn muted_here(&self) {
        self.heard.set(Some(WireState::Muted));
        self.refresh_aloud();
        self.refresh_dictate();
        self.refresh_voice_hint();
    }

    /// «Con voz» se ve solo si la voz no está apagada; al ocultarse se apaga.
    fn refresh_aloud(&self) {
        let visible = aloud_visible(self.heard.get());
        self.aloud.set_visible(visible);
        if !visible {
            self.aloud.set_active(false);
        }
    }

    /// La pista de la voz (ADR-47 §6), según [`voice_hint_visible`].
    fn refresh_voice_hint(&self) {
        let (kind, voice_ok) = {
            let shown = self.shown.borrow();
            (shown.card.as_ref().map(|c| c.kind), shown.view.voice_ok)
        };
        self.card.set_voice_hint(voice_hint_visible(
            self.heard.get(),
            self.meet.get(),
            kind,
            voice_ok,
        ));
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
            self.card.seen_end(),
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
        // El aviso solo con una `normal` que aún se podría aprobar y cuyo final no se ve.
        let unseen = {
            let shown = self.shown.borrow();
            !shown.answering
                && shown.card.as_ref().is_some_and(|c| c.approve_id.is_some())
                && !self.card.seen_end()
        };
        self.card.set_scroll_hint(unseen);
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

/// Lo que el guardia de «Dictar» espera más allá del plazo de la llamada: si el hilo vive, su
/// respuesta (o su `NoReply`) llega antes.
const DICTATE_GUARD_MARGIN: Duration = Duration::from_secs(5);

/// La nota de «Dictar» apagado (ADR-61 punto 11).
const DICTATE_OFF: &str = "Activa la escucha para dictar";

/// Un botón con icono y etiqueta, como Silenciar: la etiqueta es su nombre accesible.
fn icon_button(icon: &str, label: &str) -> gtk::Button {
    let content = adw::ButtonContent::builder()
        .icon_name(icon)
        .label(label)
        .use_underline(false)
        .build();
    gtk::Button::builder().child(&content).build()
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

/// La lista de turnos dentro de su `ScrolledWindow`, con la burbuja «escribiendo» debajo (PN.1,
/// RF-06.1). El hijo del `ScrolledWindow` es una caja vertical `[turns, typing]`: así `reload()` y
/// `clear()`, que vacían `turns`, no tocan la burbuja.
fn turn_list() -> (gtk::Box, gtk::Box, gtk::ScrolledWindow) {
    let turns = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(12)
        .margin_bottom(12)
        .margin_start(18)
        .margin_end(18)
        .build();
    let typing = typing_bubble();
    typing.set_visible(false);
    // MEDIO 1 (G2 ronda 1): la burbuja lleva halign(Start) y los márgenes del contenedor `turns`
    // (18 a los lados, 12 arriba y abajo), como las burbujas Start de turns.rs:138-148. Sin esto
    // ocuparía todo el ancho pegada al borde del scroller.
    typing.set_halign(gtk::Align::Start);
    typing.set_margin_start(18);
    typing.set_margin_end(18);
    typing.set_margin_top(12);
    typing.set_margin_bottom(12);
    let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
    column.append(&turns);
    column.append(&typing);
    let scroller = gtk::ScrolledWindow::builder()
        .child(&column)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .build();
    // Lo nuevo está abajo: al crecer el contenido, se baja hasta el final. La burbuja, al
    // aparecer, también empuja y se queda a la vista.
    scroller
        .vadjustment()
        .connect_upper_notify(|adj| adj.set_value(adj.upper()));
    (turns, typing, scroller)
}

/// La burbuja «escribiendo» (PN.1, RF-06.1): el avatar quieto de 32 px de `character::avatar` y tres
/// puntos animados. El nombre accesible (lo que leería el lector de pantalla al aparecer) se fija con
/// `update_property` sobre la caja con rol `Status` (MEDIO 3, G2 ronda 1): el rol genérico no expone
/// la propiedad `Label`, `Status` sí. Que Orca lo anuncie al aparecer se comprueba en la G3 del PC,
/// no aquí. Los puntos llevan `AccessibleRole::Presentation` para que no se anuncien por separado. El
/// parpadeo de los puntos solo se activa con `gtk-enable-animations` (como hace `character.rs`,
/// ADR-47 §3): con Contraste alto no se carga el CSS propio (D-60) y quedan quietos.
fn typing_bubble() -> gtk::Box {
    let avatar = super::character::avatar(false);
    avatar.set_valign(gtk::Align::Start);
    let dots = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(4)
        .css_classes(["dayana-typing-dots"])
        .build();
    for i in 0..3u32 {
        let dot = gtk::Label::new(Some("•"));
        dot.set_accessible_role(gtk::AccessibleRole::Presentation);
        dot.add_css_class("dayana-typing-dot");
        dot.add_css_class(&format!("dayana-typing-dot-{i}"));
        dots.append(&dot);
    }
    let bubble = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(8)
        .css_classes(["card", "dayana-bubble", "dayana-typing"])
        .accessible_role(gtk::AccessibleRole::Status)
        .build();
    bubble.update_property(&[gtk::accessible::Property::Label("Dayana está pensando")]);
    bubble.append(&avatar);
    bubble.append(&dots);
    // El parpadeo de los puntos solo se activa con las animaciones del sistema (como hace
    // `character.rs`). Se usa una clase propia `dayana-typing-animated` (no `dayana-loop`, que
    // haría `dayana-pulse` en la burbuja entera): la animación va en los puntos, con un retardo
    // por punto. Con Contraste alto no se carga este CSS (D-60) y los puntos quedan quietos.
    let weak = bubble.downgrade();
    let refresh = move || {
        if let Some(b) = weak.upgrade() {
            let on = gtk::Settings::default().is_some_and(|s| s.is_gtk_enable_animations());
            if on {
                b.add_css_class("dayana-typing-animated");
            } else {
                b.remove_css_class("dayana-typing-animated");
            }
        }
    };
    refresh();
    if let Some(settings) = gtk::Settings::default() {
        settings.connect_gtk_enable_animations_notify(move |_| refresh());
    }
    bubble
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

/// Los turnos de lo que se pinta: la cadena de la sesión a retomar (con su «hay más») o la sesión
/// más reciente; vacío si aún no hay ninguna.
fn read(path: Option<&Path>, painted: Painted) -> Result<Page<ShownTurn>, Unread> {
    let db = open_db(path)?;
    let latest = match painted {
        Painted::Chain(id) => return Ok(db.conversation_chain(id)?),
        Painted::Latest => db.latest_session()?,
        Painted::New => None,
    };
    let rows = match latest {
        Some(session) => db.conversation_turns(session)?,
        None => Vec::new(),
    };
    Ok(Page { rows, more: false })
}
