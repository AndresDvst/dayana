//! La tarjeta de aprobación de la ventana (F4-U05b, RF-05.4): solo los widgets. Qué se responde
//! y cuándo lo decide `dayana_ui::answer_id`; la cuenta, `dayana_ui::Shown`.

use std::time::{SystemTime, UNIX_EPOCH};

use adw::prelude::*;
use dayana_ui::{Card, CardKind, LineKind, diff_lines, expiry_text};

use super::text;

pub struct CardUi {
    pub frame: gtk::Box,
    title: gtk::Label,
    /// El texto de un `sudo` o de un tipo desconocido.
    note: gtk::Label,
    /// El detalle de una `normal`, con las líneas `+` y `-` marcadas.
    diff: gtk::TextView,
    diff_box: gtk::ScrolledWindow,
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
        let (buttons, reject, approve) = answer_buttons();
        let expiry = text("", &["caption", "dim-label", "numeric"]);
        let frame = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .margin_start(18)
            .margin_end(18)
            .margin_top(8)
            .visible(false)
            .build();
        frame.append(&text(
            "Dayana pide tu aprobación",
            &["caption-heading", "accent"],
        ));
        for widget in [
            title.upcast_ref::<gtk::Widget>(),
            note.upcast_ref(),
            diff_box.upcast_ref(),
            buttons.upcast_ref(),
            expiry.upcast_ref(),
        ] {
            frame.append(widget);
        }
        CardUi {
            frame,
            title,
            note,
            diff,
            diff_box,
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
            self.diff.buffer().set_text("");
            return;
        };
        let normal = card.kind == CardKind::Normal;
        self.title.set_text(&card.title);
        self.note.set_text(if normal { "" } else { &card.text });
        self.note.set_visible(!normal);
        fill_diff(&self.diff.buffer(), if normal { &card.text } else { "" });
        self.diff_box.set_visible(normal);
        self.buttons.set_visible(card.approve_id.is_some());
        self.approve.set_sensitive(false);
        self.reject.set_sensitive(true);
        self.set_expiry(expires_at);
        self.frame.set_visible(true);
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
        .max_content_height(220)
        .propagate_natural_height(true)
        .css_classes(["card"])
        .build();
    (diff, scroller)
}

/// `(fila, Rechazar, Aprobar)`; Aprobar empieza desactivado.
fn answer_buttons() -> (gtk::Box, gtk::Button, gtk::Button) {
    let reject = gtk::Button::builder()
        .label("Rechazar")
        .hexpand(true)
        .build();
    let approve = gtk::Button::builder()
        .label("Aprobar")
        .hexpand(true)
        .sensitive(false)
        .css_classes(["destructive-action"])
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

/// Segundos Unix de ahora. Un reloj anterior a 1970 da 0 y uno que no cabe, el máximo: la cuenta
/// atrás solo informa (el plazo lo lleva el demonio). Con 0, Aprobar seguiría sin caducar y lo
/// decide el demonio; con el máximo, Aprobar queda desactivado (falla cerrado).
pub fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}
