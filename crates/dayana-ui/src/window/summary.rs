//! Los datos de resumen (MB-17b, ADR-47 §2 y §4, D-64, D-65): los contadores de notas y avisos de
//! la barra lateral y, arriba de Conversación, los avisos sin leer y el próximo recordatorio.
//! MB-17c les da el aspecto de tarjetas y añade «Próxima reunión» (`NextMeeting`).

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;

use adw::prelude::*;
use dayana_common::cut_chars;
use dayana_common::db::NextReminder;
use dayana_common::dbus_api::NextMeeting;
use dayana_ui::{
    AlertsView, alerts_badge_name, alerts_badge_text, alerts_card_text, meeting_text,
    notes_badge_name, notes_badge_text, one_line, reminder_line, strip_unsafe,
};
use gtk::{gio, glib};

use super::text;
use super::turns::{Unread, open_db};
use crate::warn;

/// Caracteres del error de una lectura en stderr.
const WARN_MAX: usize = 200;

pub struct Summary {
    /// La fila de arriba de Conversación.
    pub root: gtk::Box,
    /// «Próxima reunión»: oculta sin la propiedad `NextMeeting` o sin poder leerla.
    meeting_card: gtk::Box,
    meeting: gtk::Label,
    /// «Avisos sin leer»: al pulsarla se abre la página Avisos.
    pub alerts_card: gtk::Button,
    alerts_text: gtk::Label,
    reminder: gtk::Label,
    /// Los contadores de la barra lateral, en las filas de Notas y Avisos.
    notes_badge: gtk::Label,
    alerts_badge: gtk::Label,
    db_path: Option<PathBuf>,
    /// Cada lectura de la BD lleva su número: una vieja que vuelve tarde no pisa a una nueva.
    reads: Cell<u64>,
    /// Hay una lectura en curso: otra petición no lanza otra, solo pide repetir al terminar.
    busy: Cell<bool>,
    again: Cell<bool>,
}

impl Summary {
    pub fn new(
        db_path: Option<PathBuf>,
        notes_badge: gtk::Label,
        alerts_badge: gtk::Label,
    ) -> Rc<Summary> {
        let alerts_text = text(&alerts_card_text(&AlertsView::Unavailable), &[]);
        let alerts_card = gtk::Button::builder()
            .child(&alerts_text)
            .css_classes(["card", "dayana-summary"])
            .build();
        let meeting = text("", &["heading"]);
        meeting.set_ellipsize(gtk::pango::EllipsizeMode::End);
        let meeting_card = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(4)
            .css_classes(["card", "dayana-summary"])
            .visible(false)
            .build();
        meeting_card.append(&text("Próxima reunión", &["dayana-meeting-label"]));
        meeting_card.append(&meeting);
        let reminder = text("", &["card", "dayana-summary"]);
        reminder.set_ellipsize(gtk::pango::EllipsizeMode::End);
        reminder.set_hexpand(true);
        let root = gtk::Box::builder()
            .spacing(12)
            .margin_top(12)
            .margin_start(18)
            .margin_end(18)
            .homogeneous(true)
            .build();
        root.append(&meeting_card);
        root.append(&alerts_card);
        root.append(&reminder);
        Rc::new(Summary {
            root,
            meeting_card,
            meeting,
            alerts_card,
            alerts_text,
            reminder,
            notes_badge,
            alerts_badge,
            db_path,
            reads: Cell::new(0),
            busy: Cell::new(false),
            again: Cell::new(false),
        })
    }

    /// Cambió `Alerts`: el contador de la barra lateral (con su nombre en palabras) y la tarjeta.
    pub fn set_alerts(&self, view: &AlertsView) {
        let number = alerts_badge_text(view);
        self.alerts_badge.set_text(number.as_deref().unwrap_or(""));
        self.alerts_badge.set_visible(number.is_some());
        if view.warn() {
            self.alerts_badge.add_css_class("dayana-badge-warn");
        } else {
            self.alerts_badge.remove_css_class("dayana-badge-warn");
        }
        // El ámbar no lo lee Orca: el nombre dice «(alguno importante)».
        if let Some(name) = alerts_badge_name(view) {
            self.alerts_badge
                .update_property(&[gtk::accessible::Property::Label(&name)]);
        }
        self.alerts_text.set_text(&alerts_card_text(view));
    }

    /// Cambió `NextMeeting` (`None`: sin la propiedad, sin demonio o sin poder leerla).
    pub fn set_meeting(&self, next: Option<&NextMeeting>) {
        let hhmm = match next {
            Some(NextMeeting::At(m)) => local_hhmm(m.start()),
            _ => String::new(),
        };
        let line = meeting_text(next, &hhmm);
        self.meeting.set_text(line.as_deref().unwrap_or(""));
        self.meeting_card.set_visible(line.is_some());
    }

    /// Relee de la BD cuántas notas hay y el próximo recordatorio, en otro hilo: la consulta puede
    /// esperar hasta 2 s (`busy_timeout`) si el demonio escribe.
    /// Mientras una está en curso no se lanza otra: al terminar se repite una sola vez.
    pub fn reload(self: &Rc<Self>) {
        if self.busy.replace(true) {
            self.again.set(true);
            return;
        }
        let read = self.reads.get() + 1;
        self.reads.set(read);
        let db_path = self.db_path.clone();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let got = gio::spawn_blocking(move || read_summary(db_path)).await;
            let Some(this) = weak.upgrade() else {
                return;
            };
            this.busy.set(false);
            if this.reads.get() == read {
                match got {
                    Ok(Ok(found)) => this.show(found),
                    Ok(Err(e)) => this.unread(&e),
                    Err(_) => this.unread(&Unread::Failed("la lectura se interrumpió".to_owned())),
                }
            }
            if this.again.replace(false) {
                this.reload();
            }
        });
    }

    fn show(&self, (notes, next): (i64, Option<NextReminder>)) {
        let badge = notes_badge_text(notes);
        self.notes_badge.set_text(badge.as_deref().unwrap_or(""));
        self.notes_badge
            .update_property(&[gtk::accessible::Property::Label(&notes_badge_name(notes))]);
        self.notes_badge.set_visible(badge.is_some());
        self.reminder.set_text(&reminder_line(
            next.as_ref()
                .map(|r| (r.remind_local.as_str(), r.title.as_str())),
        ));
    }

    fn unread(&self, e: &Unread) {
        // Sin BD todavía no es un fallo: la página ya lo dice.
        if let Unread::Failed(why) = e {
            warn(&format!(
                "no se pudo leer el resumen: {}",
                cut_chars(one_line(&strip_unsafe(why)).chars(), WARN_MAX)
            ));
        }
        self.notes_badge.set_visible(false);
        self.reminder.set_text(&e.text("el próximo recordatorio"));
    }
}

/// La lectura de la BD, fuera del hilo de GTK.
fn read_summary(db_path: Option<PathBuf>) -> Result<(i64, Option<NextReminder>), Unread> {
    let db = open_db(db_path.as_deref())?;
    let now = db.utc_now()?;
    Ok((db.count_notes()?, db.next_reminder(&now)?))
}

/// `HH:MM` local de `start` (segundos Unix). Un inicio que GLib no puede representar se ve como
/// «--:--»: el título sigue, y la hora no se inventa.
fn local_hhmm(start: i64) -> String {
    match glib::DateTime::from_unix_local(start).and_then(|t| t.format("%H:%M")) {
        Ok(hhmm) => hhmm.to_string(),
        Err(e) => {
            warn(&format!(
                "no se pudo dar la hora local de la reunión ({start}): {}",
                cut_chars(one_line(&strip_unsafe(&e.to_string())).chars(), WARN_MAX)
            ));
            "--:--".to_owned()
        }
    }
}
