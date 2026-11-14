//! Página Registro (F4-U06, F4.5, RF-08.3): las acciones más recientes, con quién aprobó y cómo
//! acabaron, y el interruptor «Solo con aprobación». Solo lee la BD.

use std::path::PathBuf;
use std::rc::Rc;

use adw::prelude::*;
use dayana_common::db::{ACTIONS_SHOWN, ActionRow};
use dayana_ui::{action_subtitle, one_line, strip_unsafe};

use super::text;
use super::turns::{Unread, clear_list, more_note, open_db, placeholder};

pub struct Actions {
    pub root: gtk::Box,
    list: gtk::ListBox,
    only_critical: gtk::Switch,
    db_path: Option<PathBuf>,
}

impl Actions {
    pub fn new(db_path: Option<PathBuf>) -> Rc<Actions> {
        // Filtra por `approval != 'no_requerida'`: las que pedían una aprobación.
        let label = text("Solo con aprobación", &[]);
        let only_critical = gtk::Switch::builder().valign(gtk::Align::Center).build();
        only_critical
            .update_relation(&[gtk::accessible::Relation::LabelledBy(&[label.upcast_ref()])]);
        let filter = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        filter.set_halign(gtk::Align::End);
        filter.set_margin_top(8);
        filter.set_margin_end(18);
        filter.append(&label);
        filter.append(&only_critical);
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list"])
            .margin_top(8)
            .margin_bottom(12)
            .margin_start(18)
            .margin_end(18)
            .valign(gtk::Align::Start)
            .build();
        let scroller = gtk::ScrolledWindow::builder()
            .child(&list)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .build();
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.append(&filter);
        root.append(&scroller);
        let this = Rc::new(Actions {
            root,
            list,
            only_critical,
            db_path,
        });
        let weak = Rc::downgrade(&this);
        this.only_critical.connect_active_notify(move |_| {
            if let Some(this) = weak.upgrade() {
                this.reload();
            }
        });
        this
    }

    /// Relee las acciones con el filtro de ahora.
    pub fn reload(&self) {
        clear_list(&self.list);
        let only_critical = self.only_critical.is_active();
        let page = open_db(self.db_path.as_deref())
            .and_then(|db| db.actions_page(only_critical).map_err(Unread::from));
        let page = match page {
            Ok(page) => page,
            Err(e) => {
                let note = placeholder(&e.text("el registro"));
                self.list.set_placeholder(Some(&note));
                return;
            }
        };
        let empty = if only_critical {
            "No hay acciones que pidieran aprobación."
        } else {
            "Dayana todavía no ha hecho nada en el equipo."
        };
        self.list.set_placeholder(Some(&placeholder(empty)));
        for row in &page.rows {
            self.list.append(&action_row(row));
        }
        if page.more {
            self.list.append(&more_note(ACTIONS_SHOWN));
        }
    }
}

/// El resumen y, debajo, hora, herramienta, riesgo, aprobación, resultado y código.
fn action_row(row: &ActionRow) -> adw::ActionRow {
    let summary = one_line(&strip_unsafe(&row.summary));
    // `AdwActionRow` interpreta markup por defecto (O-2), en el título y en el subtítulo.
    adw::ActionRow::builder()
        .title(if summary.is_empty() {
            "(sin resumen)".to_owned()
        } else {
            summary
        })
        .subtitle(action_subtitle(row))
        .use_markup(false)
        .title_lines(2)
        .subtitle_lines(2)
        .build()
}
