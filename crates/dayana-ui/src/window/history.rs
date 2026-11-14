//! Página Historial (F4-U06, F4.5, RF-06.1): las sesiones más recientes y, al elegir una, sus
//! turnos en solo lectura, con el mismo dibujo que Conversación. Solo lee la BD.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use adw::prelude::*;
use dayana_common::db::{HISTORY_SHOWN, SessionRow};
use dayana_ui::{channel_label, one_line, strip_unsafe};

use super::text;
use super::turns::{Unread, clear, clear_list, more_note, open_db, placeholder, turn_widget};

pub struct History {
    pub root: gtk::Paned,
    list: gtk::ListBox,
    turns: gtk::Box,
    db_path: Option<PathBuf>,
    /// Los ids de las filas de `list`, en el mismo orden.
    ids: RefCell<Vec<i64>>,
    /// La sesión elegida, que se vuelve a elegir al releer.
    selected: Cell<Option<i64>>,
}

impl History {
    pub fn new(db_path: Option<PathBuf>) -> Rc<History> {
        let list = gtk::ListBox::builder()
            .css_classes(["navigation-sidebar"])
            .build();
        let sessions = gtk::ScrolledWindow::builder()
            .child(&list)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .width_request(300)
            .build();
        let turns = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .margin_top(12)
            .margin_bottom(12)
            .margin_start(18)
            .margin_end(18)
            .build();
        let reading = gtk::ScrolledWindow::builder()
            .child(&turns)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .hexpand(true)
            .build();
        let root = gtk::Paned::builder()
            .orientation(gtk::Orientation::Horizontal)
            .start_child(&sessions)
            .end_child(&reading)
            .shrink_start_child(false)
            .build();
        let this = Rc::new(History {
            root,
            list,
            turns,
            db_path,
            ids: RefCell::new(Vec::new()),
            selected: Cell::new(None),
        });
        let weak = Rc::downgrade(&this);
        this.list.connect_row_selected(move |_, row| {
            // Al vaciar la lista llega `None`: no cambia la elegida.
            let (Some(this), Some(row)) = (weak.upgrade(), row) else {
                return;
            };
            // `index()` da -1 si la fila no está en la lista.
            let id = usize::try_from(row.index())
                .ok()
                .and_then(|i| this.ids.borrow().get(i).copied());
            if let Some(id) = id {
                this.selected.set(Some(id));
                this.show_session(id);
            }
        });
        this
    }

    /// Relee la lista de sesiones y, si sigue en ella, la elegida.
    pub fn reload(&self) {
        clear_list(&self.list);
        let page =
            open_db(self.db_path.as_deref()).and_then(|db| db.history_page().map_err(Unread::from));
        let (rows, more) = match page {
            Ok(page) => (page.rows, page.more),
            Err(e) => {
                // Sin lista no queda ninguna elegida: tampoco a la derecha.
                self.ids.borrow_mut().clear();
                self.list
                    .set_placeholder(Some(&placeholder(&e.text("el historial"))));
                self.unselect("No hay ninguna conversación que leer.");
                return;
            }
        };
        self.list.set_placeholder(Some(&placeholder(
            "Todavía no hay conversaciones guardadas.",
        )));
        *self.ids.borrow_mut() = rows.iter().map(|r| r.id).collect();
        for row in &rows {
            self.list.append(&session_row(row, &rows));
        }
        if more {
            // Al final y sin elegir: no desplaza los índices de `ids`.
            let note = gtk::ListBoxRow::builder()
                .child(&more_note(HISTORY_SHOWN))
                .selectable(false)
                .activatable(false)
                .build();
            self.list.append(&note);
        }
        let keep = self
            .selected
            .get()
            .and_then(|id| rows.iter().position(|r| r.id == id))
            // Como mucho `HISTORY_SHOWN` (200) filas: siempre cabe en `i32`.
            .and_then(|i| i32::try_from(i).ok())
            .and_then(|i| self.list.row_at_index(i));
        match keep {
            Some(row) => self.list.select_row(Some(&row)),
            None => self.unselect("Elige una conversación para leerla."),
        }
    }

    fn unselect(&self, message: &str) {
        self.selected.set(None);
        clear(&self.turns);
        self.turns.append(&placeholder(message));
    }

    /// Los turnos de la sesión `id`, en solo lectura.
    fn show_session(&self, id: i64) {
        clear(&self.turns);
        let turns = open_db(self.db_path.as_deref())
            .and_then(|db| db.conversation_turns(id).map_err(Unread::from));
        match turns {
            Ok(turns) if turns.is_empty() => self.turns.append(&placeholder(
                "Esta conversación no tiene turnos que mostrar.",
            )),
            Ok(turns) => {
                for turn in &turns {
                    self.turns.append(&turn_widget(turn));
                }
            }
            Err(e) => self.turns.append(&placeholder(&e.text("la conversación"))),
        }
    }
}

/// Fecha y canal; debajo, la vista previa; y «continúa de…» si resume otra sesión.
fn session_row(row: &SessionRow, all: &[SessionRow]) -> adw::ActionRow {
    let clean = |s: &str| one_line(&strip_unsafe(s));
    let preview = clean(&row.preview);
    // `AdwActionRow` interpreta markup por defecto (O-2), en el título y en el subtítulo.
    let item = adw::ActionRow::builder()
        .title(format!(
            "{} · {}",
            clean(&row.started_local),
            channel_label(&row.channel)
        ))
        .subtitle(if preview.is_empty() {
            "(sin texto)".to_owned()
        } else {
            preview
        })
        .use_markup(false)
        .title_lines(1)
        .subtitle_lines(2)
        .build();
    if let Some(from) = row.compacted_from {
        let note = all.iter().find(|r| r.id == from).map_or_else(
            || "continúa de una anterior".to_owned(),
            |r| format!("continúa de la del {}", clean(&r.started_local)),
        );
        item.add_suffix(&text(&note, &["caption", "dim-label"]));
    }
    item
}
