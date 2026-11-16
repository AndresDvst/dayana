//! Los datos de resumen (MB-17b, ADR-47 §2 y §4, D-64, D-65): los contadores de notas y avisos de
//! la barra lateral y, arriba de Conversación, los avisos sin leer y el próximo recordatorio.
//! MB-17c les da el aspecto de tarjetas.

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;

use adw::prelude::*;
use dayana_common::cut_chars;
use dayana_common::db::NextReminder;
use dayana_ui::{AlertsView, alerts_badge_name, one_line, strip_unsafe};
use gtk::{gio, glib};

use super::text;
use super::turns::{Unread, open_db};

/// Caracteres del título del recordatorio en la tarjeta.
const REMINDER_TITLE_MAX: usize = 80;

pub struct Summary {
    /// La fila de arriba de Conversación.
    pub root: gtk::Box,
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
}

impl Summary {
    pub fn new(
        db_path: Option<PathBuf>,
        notes_badge: gtk::Label,
        alerts_badge: gtk::Label,
    ) -> Rc<Summary> {
        let alerts_text = text("Sin avisos", &[]);
        let alerts_card = gtk::Button::builder()
            .child(&alerts_text)
            .css_classes(["card", "dayana-summary"])
            .build();
        let reminder = text("", &["card", "dayana-summary"]);
        reminder.set_ellipsize(gtk::pango::EllipsizeMode::End);
        reminder.set_hexpand(true);
        let root = gtk::Box::builder()
            .spacing(12)
            .margin_top(12)
            .margin_start(18)
            .margin_end(18)
            .build();
        root.append(&alerts_card);
        root.append(&reminder);
        Rc::new(Summary {
            root,
            alerts_card,
            alerts_text,
            reminder,
            notes_badge,
            alerts_badge,
            db_path,
            reads: Cell::new(0),
        })
    }

    /// Cambió `Alerts`: el contador de la barra lateral (con su nombre en palabras) y la tarjeta.
    pub fn set_alerts(&self, view: &AlertsView) {
        let name = alerts_badge_name(view);
        let number = if view.malformed {
            "?".to_owned()
        } else {
            view.badge.map(|n| n.to_string()).unwrap_or_default()
        };
        self.alerts_badge.set_text(&number);
        self.alerts_badge.set_visible(name.is_some());
        if view.warn {
            self.alerts_badge.add_css_class("dayana-badge-warn");
        } else {
            self.alerts_badge.remove_css_class("dayana-badge-warn");
        }
        // El ámbar no lo lee Orca: el nombre dice «(alguno importante)».
        if let Some(name) = &name {
            self.alerts_badge
                .update_property(&[gtk::accessible::Property::Label(name)]);
        }
        let card = match (view.malformed, view.badge, &name) {
            (false, Some(_), Some(name)) => format!("Avisos sin leer: {name}"),
            (true, _, _) => "Avisos ilegibles".to_owned(),
            _ => "Sin avisos".to_owned(),
        };
        self.alerts_text.set_text(&card);
    }

    /// Relee de la BD cuántas notas hay y el próximo recordatorio, en otro hilo: la consulta puede
    /// esperar hasta 2 s (`busy_timeout`) si el demonio escribe.
    pub fn reload(self: &Rc<Self>) {
        let read = self.reads.get() + 1;
        self.reads.set(read);
        let db_path = self.db_path.clone();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let got = gio::spawn_blocking(move || read_summary(db_path)).await;
            let Some(this) = weak.upgrade() else {
                return;
            };
            if this.reads.get() != read {
                return;
            }
            match got {
                Ok(Ok(found)) => this.show(found),
                Ok(Err(e)) => this.unread(&e),
                Err(_) => this.unread(&Unread::Failed("la lectura se interrumpió".to_owned())),
            }
        });
    }

    fn show(&self, (notes, next): (i64, Option<NextReminder>)) {
        self.notes_badge.set_text(&notes.to_string());
        self.notes_badge
            .update_property(&[gtk::accessible::Property::Label(&match notes {
                1 => "1 nota".to_owned(),
                n => format!("{n} notas"),
            })]);
        self.notes_badge.set_visible(true);
        let line = match next {
            Some(r) => format!(
                "Próximo recordatorio: {} · {}",
                r.remind_local,
                cut_chars(
                    one_line(&strip_unsafe(&r.title)).chars(),
                    REMINDER_TITLE_MAX
                )
            ),
            None => "Sin recordatorios pendientes".to_owned(),
        };
        self.reminder.set_text(&line);
    }

    fn unread(&self, e: &Unread) {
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
