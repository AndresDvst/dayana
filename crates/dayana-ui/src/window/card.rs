//! La tarjeta de aprobación de la ventana (F4-U05b, RF-05.4): solo los widgets. Qué se responde
//! y cuándo lo decide `dayana_ui::answer_id`; la cuenta, `dayana_ui::Shown`. Desde MB-17c (ADR-47
//! §6) es una burbuja de Dayana con `avatar-alert.svg`.

use adw::prelude::*;
use dayana_ui::{
    Card, CardKind, LineKind, SCROLL_HINT, VOICE_HINT, detail_cut_height, diff_lines, expiry_text,
    now_unix, seen_all,
};

use gtk::glib;

use super::character::avatar;
use super::text;

pub struct CardUi {
    /// El avatar y la burbuja; es lo que se muestra y se oculta.
    pub frame: gtk::Box,
    title: gtk::Label,
    /// El texto de un `sudo` o de un tipo desconocido.
    note: gtk::Label,
    /// El detalle de una `normal`, con las líneas `+` y `-` marcadas.
    diff: gtk::TextView,
    diff_box: gtk::ScrolledWindow,
    /// [`SCROLL_HINT`] mientras el detalle no se vea hasta el final (A1 de la G2 de cierre de F4).
    scroll_hint: gtk::Label,
    /// [`VOICE_HINT`], solo si la voz puede preguntarlo (`voice_hint_visible`).
    voice_hint: gtk::Label,
    expiry: gtk::Label,
    buttons: gtk::Box,
    pub approve: gtk::Button,
    pub reject: gtk::Button,
}

impl CardUi {
    pub fn new() -> CardUi {
        let title = text("", &["heading"]);
        title.set_wrap(true);
        let note = text("", &[]);
        note.set_wrap(true);
        let (diff, diff_box) = diff_view();
        let scroll_hint = text(SCROLL_HINT, &["caption", "warning"]);
        scroll_hint.set_wrap(true);
        scroll_hint.set_visible(false);
        let (buttons, reject, approve) = answer_buttons();
        let voice_hint = text(VOICE_HINT, &["caption", "dim-label"]);
        voice_hint.set_wrap(true);
        voice_hint.set_visible(false);
        let expiry = text("", &["caption", "dim-label", "numeric"]);
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .margin_top(14)
            .margin_bottom(14)
            .margin_start(16)
            .margin_end(16)
            .build();
        content.append(&text(
            "Dayana pide tu aprobación",
            &["caption-heading", "accent"],
        ));
        for widget in [
            title.upcast_ref::<gtk::Widget>(),
            note.upcast_ref(),
            diff_box.upcast_ref(),
            scroll_hint.upcast_ref(),
            buttons.upcast_ref(),
            voice_hint.upcast_ref(),
            expiry.upcast_ref(),
        ] {
            content.append(widget);
        }
        let bubble = gtk::Box::builder()
            .hexpand(true)
            .css_classes(["card", "dayana-bubble", "dayana-approval-card"])
            .build();
        bubble.append(&content);
        let frame = gtk::Box::builder()
            .spacing(10)
            .margin_start(18)
            .margin_end(18)
            .margin_top(8)
            .visible(false)
            .build();
        let alert = avatar(true);
        alert.set_valign(gtk::Align::Start);
        frame.append(&alert);
        frame.append(&bubble);
        CardUi {
            frame,
            title,
            note,
            diff,
            diff_box,
            scroll_hint,
            voice_hint,
            expiry,
            buttons,
            approve,
            reject,
        }
    }

    /// Dibuja `card`, o esconde la tarjeta con `None`. Todo sale de `card`, ya limpio: el detalle
    /// de una vista que no es `normal` no llega ni al búfer oculto.
    pub fn show(&self, card: Option<&Card>, expires_at: i64) {
        let Some(card) = card else {
            self.frame.set_visible(false);
            self.scroll_hint.set_visible(false);
            self.diff.buffer().set_text("");
            return;
        };
        let normal = card.kind == CardKind::Normal;
        self.title.set_text(&card.title);
        self.note.set_text(if normal { "" } else { &card.text });
        self.note.set_visible(!normal);
        fill_diff(&self.diff.buffer(), if normal { &card.text } else { "" });
        // Un detalle nuevo empieza arriba: estar «al final» de otro no cuenta como haberlo visto.
        self.diff_box.vadjustment().set_value(0.0);
        self.diff_box.set_visible(normal);
        self.buttons.set_visible(card.approve_id.is_some());
        // Aún sin medir: tras medir, el aviso sale si el final no se ve; luego lo lleva
        // `set_scroll_hint` cuando se mira Aprobar.
        self.scroll_hint.set_visible(false);
        if normal && card.approve_id.is_some() {
            let (adj, hint) = (self.diff_box.vadjustment(), self.scroll_hint.clone());
            glib::idle_add_local_once(move || {
                hint.set_visible(!seen_all(adj.value(), adj.page_size(), adj.upper()));
            });
        }
        self.approve.set_sensitive(false);
        self.reject.set_sensitive(true);
        self.set_expiry(expires_at);
        self.frame.set_visible(true);
    }

    /// `true` si el detalle se ve ahora hasta el final ([`seen_all`]): cabe sin desplazarse o se
    /// bajó hasta abajo. Se mira en cada momento, no se recuerda: si el detalle crece, vuelve a
    /// faltar.
    pub fn seen_end(&self) -> bool {
        let adj = self.diff_box.vadjustment();
        seen_all(adj.value(), adj.page_size(), adj.upper())
    }

    /// Muestra u oculta [`SCROLL_HINT`]. El aviso es una etiqueta visible: también lo lee el lector
    /// de pantalla.
    pub fn set_scroll_hint(&self, visible: bool) {
        self.scroll_hint.set_visible(visible);
    }

    /// Llama a `f` cuando el detalle se desplaza o cambia de tamaño. En un `idle`: la señal `changed`
    /// puede llegar en mitad de la asignación de tamaños, y `f` cambia widgets.
    pub fn connect_scrolled(&self, f: impl Fn() + Clone + 'static) {
        let adj = self.diff_box.vadjustment();
        let later = move |_: &gtk::Adjustment| {
            glib::idle_add_local_once(f.clone());
        };
        adj.connect_value_changed(later.clone());
        adj.connect_changed(later);
    }

    /// Muestra u oculta [`VOICE_HINT`]; es una etiqueta visible, así que también la lee Orca.
    pub fn set_voice_hint(&self, visible: bool) {
        self.voice_hint.set_visible(visible);
    }

    pub fn set_expiry(&self, expires_at: i64) {
        self.expiry.set_text(&expiry_text(expires_at, now_unix()));
    }
}

/// El `TextView` no editable del detalle, con las etiquetas `added` y `removed`.
fn diff_view() -> (gtk::TextView, gtk::ScrolledWindow) {
    let diff = gtk::TextView::builder()
        .editable(false)
        .cursor_visible(false)
        .monospace(true)
        .wrap_mode(gtk::WrapMode::Char)
        .top_margin(8)
        .bottom_margin(8)
        .left_margin(8)
        .right_margin(8)
        .build();
    let tags = diff.buffer().tag_table();
    for (name, color) in [("added", "#26a269"), ("removed", "#c01c28")] {
        tags.add(&gtk::TextTag::builder().name(name).foreground(color).build());
    }
    let scroller = gtk::ScrolledWindow::builder()
        .child(&diff)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .css_classes(["card"])
        .build();
    // El alto de línea real de la fuente monoespaciada, para cortar una por la mitad.
    let metrics = diff.pango_context().metrics(None, None);
    let line = (metrics.height() / gtk::pango::SCALE).max(1);
    scroller.set_max_content_height(detail_cut_height(line, diff.top_margin()));
    (diff, scroller)
}

/// `(fila, Rechazar, Aprobar)`; Aprobar empieza desactivado.
fn answer_buttons() -> (gtk::Box, gtk::Button, gtk::Button) {
    let reject = gtk::Button::builder()
        .label("Rechazar")
        .hexpand(true)
        .css_classes(["dayana-reject"])
        .build();
    let approve = gtk::Button::builder()
        .label("Aprobar")
        .hexpand(true)
        .sensitive(false)
        // `suggested-action` es el acento también con Contraste alto, sin nuestro CSS.
        .css_classes(["suggested-action", "dayana-approve"])
        .build();
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    row.set_homogeneous(true);
    row.append(&reject);
    row.append(&approve);
    (row, reject, approve)
}

/// El detalle en el búfer, línea a línea con su etiqueta.
fn fill_diff(buffer: &gtk::TextBuffer, detail: &str) {
    buffer.set_text("");
    for (i, (kind, line)) in diff_lines(detail).into_iter().enumerate() {
        let mut end = buffer.end_iter();
        if i > 0 {
            buffer.insert(&mut end, "\n");
        }
        match kind {
            LineKind::Added => buffer.insert_with_tags_by_name(&mut end, &line, &["added"]),
            LineKind::Removed => buffer.insert_with_tags_by_name(&mut end, &line, &["removed"]),
            LineKind::Context => buffer.insert(&mut end, &line),
        }
    }
}
