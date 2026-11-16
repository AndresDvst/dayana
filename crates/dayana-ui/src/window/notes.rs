//! Página Notas (F4-U07, F4.5, RF-06.1, RF-07.12, CC-07.5): la lista y un editor para crear,
//! cambiar y borrar notas. Lee por la conexión de solo lectura y escribe por
//! `Db::open_notes_writer`, en `IMMEDIATE`. Si una escritura falla, lo escrito sigue en el
//! formulario.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use adw::prelude::*;
use dayana_common::db::{
    Db, DbError, NOTES_WINDOW_SHOWN, NewNote, NoteFailure, NoteSource, StoredNote,
};
use dayana_ui::{
    NoteForm, cleaned_notice, editable_text, form_changed, note_error_text, note_subtitle,
    note_too_long, one_line, reminder_input, sendable, strip_unsafe,
};

use super::text;
use super::turns::{Unread, ask_discard, clear_list, more_note, open_db, open_with, placeholder};

/// La nota que se editaba ya no existe: lo escrito se queda y, si se guarda, será otra.
const GONE: &str = "Esa nota ya no existe. Si guardas, se creará una nueva con lo escrito.";

/// El aviso de CC-07.5, con las mismas palabras que la aprobación del demonio.
const ABOUT_USER_NOTICE: &str = "Se leerá en todas tus sesiones futuras";

pub struct Notes {
    pub root: gtk::Paned,
    list: gtk::ListBox,
    form: Form,
    db_path: Option<PathBuf>,
    /// Las notas de la lista, en su orden.
    notes: RefCell<Vec<StoredNote>>,
    /// La nota que se edita; `None` es una nueva.
    editing: Cell<Option<i64>>,
    /// Mientras se relee la lista, elegir la fila no carga el formulario (no pisa lo escrito).
    quiet: Cell<bool>,
    /// Lo que se cargó en el formulario (o se guardó), para saber si hay cambios sin guardar.
    loaded: RefCell<NoteForm>,
    /// Se llama tras guardar o borrar: los contadores del resumen se releen (MB-17b).
    changed: RefCell<Option<Box<dyn Fn()>>>,
}

/// Los campos del editor.
struct Form {
    root: gtk::Box,
    title: gtk::Entry,
    body: gtk::TextView,
    about_user: gtk::CheckButton,
    remind: gtk::Entry,
    status: gtk::Label,
    delete: gtk::Button,
    save: gtk::Button,
}

impl Notes {
    pub fn new(db_path: Option<PathBuf>) -> Rc<Notes> {
        let new_note = gtk::Button::builder()
            .label("Nueva nota")
            .margin_top(8)
            .margin_start(8)
            .margin_end(8)
            .build();
        let list = gtk::ListBox::builder()
            .css_classes(["navigation-sidebar"])
            .build();
        let side = gtk::Box::new(gtk::Orientation::Vertical, 4);
        side.append(&new_note);
        side.append(
            &gtk::ScrolledWindow::builder()
                .child(&list)
                .hscrollbar_policy(gtk::PolicyType::Never)
                .vexpand(true)
                .width_request(280)
                .build(),
        );
        let form = form();
        let root = gtk::Paned::builder()
            .orientation(gtk::Orientation::Horizontal)
            .start_child(&side)
            .end_child(&form.root)
            .shrink_start_child(false)
            .build();
        let this = Rc::new(Notes {
            root,
            list,
            form,
            db_path,
            notes: RefCell::new(Vec::new()),
            editing: Cell::new(None),
            quiet: Cell::new(false),
            loaded: RefCell::new(NoteForm::default()),
            changed: RefCell::new(None),
        });
        this.connect(&new_note);
        this.clear_form();
        this
    }

    /// Las señales de la lista y del editor, con referencias débiles a la página.
    fn connect(self: &Rc<Self>, new_note: &gtk::Button) {
        let weak = Rc::downgrade(self);
        self.list.connect_row_selected(move |_, row| {
            let (Some(this), Some(row)) = (weak.upgrade(), row) else {
                return;
            };
            if this.quiet.get() {
                return;
            }
            // `index()` da -1 si la fila no está en la lista.
            let note = usize::try_from(row.index())
                .ok()
                .and_then(|i| this.notes.borrow().get(i).cloned())
                .filter(|note| this.editing.get() != Some(note.id));
            if let Some(note) = note {
                this.guard(move |this| this.load(&note));
            }
        });
        let weak = Rc::downgrade(self);
        new_note.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.guard(|this| {
                    this.quietly(|| this.list.unselect_all());
                    this.clear_form();
                });
            }
        });
        let weak = Rc::downgrade(self);
        self.form.save.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.save();
            }
        });
        let weak = Rc::downgrade(self);
        self.form.delete.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.confirm_delete();
            }
        });
    }

    /// Hace `then` si el formulario no tiene cambios sin guardar; si los tiene, lo pregunta antes.
    /// Al cancelar, la lista vuelve a la nota que se edita.
    fn guard(self: &Rc<Self>, then: impl Fn(&Notes) + 'static) {
        if !self.has_unsaved() {
            return then(self);
        }
        self.ask_discard(then, Notes::reselect);
    }

    /// [`ask_discard`] sobre esta página, con referencias débiles a ella.
    fn ask_discard(
        self: &Rc<Self>,
        discard: impl Fn(&Notes) + 'static,
        cancel: impl Fn(&Notes) + 'static,
    ) {
        let (on_discard, on_cancel) = (Rc::downgrade(self), Rc::downgrade(self));
        ask_discard(
            &self.root,
            "Lo que escribiste en esta nota y no guardaste se perderá.",
            move || {
                if let Some(this) = on_discard.upgrade() {
                    discard(&this);
                }
            },
            move || {
                if let Some(this) = on_cancel.upgrade() {
                    cancel(&this);
                }
            },
        );
    }

    /// Vuelve a marcar en la lista la nota que se edita (o ninguna), sin cargar nada.
    fn reselect(&self) {
        let row = self
            .editing
            .get()
            .and_then(|id| self.notes.borrow().iter().position(|n| n.id == id))
            // Como mucho `NOTES_WINDOW_SHOWN` (500) filas: siempre cabe en `i32`.
            .and_then(|i| i32::try_from(i).ok())
            .and_then(|i| self.list.row_at_index(i));
        self.quietly(|| match &row {
            Some(row) => self.list.select_row(Some(row)),
            None => self.list.unselect_all(),
        });
    }

    /// Cambia la lista sin que elegir una fila cargue el formulario.
    fn quietly(&self, f: impl FnOnce()) {
        let was = self.quiet.replace(true);
        f();
        self.quiet.set(was);
    }

    /// Relee la lista. El formulario no se toca: lo que se esté escribiendo sigue ahí.
    pub fn reload(&self) {
        self.quiet.set(true);
        clear_list(&self.list);
        let page =
            open_db(self.db_path.as_deref()).and_then(|db| db.window_notes().map_err(Unread::from));
        match page {
            Ok(page) => {
                self.list
                    .set_placeholder(Some(&placeholder("Todavía no hay notas.")));
                for note in &page.rows {
                    self.list.append(&note_row(note));
                }
                if page.more {
                    let note = gtk::ListBoxRow::builder()
                        .child(&more_note(NOTES_WINDOW_SHOWN))
                        .selectable(false)
                        .activatable(false)
                        .build();
                    self.list.append(&note);
                }
                let keep = self
                    .editing
                    .get()
                    .and_then(|id| page.rows.iter().position(|n| n.id == id))
                    // Como mucho `NOTES_WINDOW_SHOWN` (500) filas: siempre cabe en `i32`.
                    .and_then(|i| i32::try_from(i).ok())
                    .and_then(|i| self.list.row_at_index(i));
                match keep {
                    Some(row) => self.list.select_row(Some(&row)),
                    // Otro la borró: si la lista está entera, ya no existe.
                    None if self.editing.get().is_some() && !page.more => self.lost(),
                    None => {}
                }
                *self.notes.borrow_mut() = page.rows;
            }
            Err(e) => {
                self.notes.borrow_mut().clear();
                self.list
                    .set_placeholder(Some(&placeholder(&e.text("las notas"))));
            }
        }
        self.quiet.set(false);
    }

    /// Carga la nota en el editor tal cual (sin markup no hace falta limpiarla, y limpiarla la
    /// cambiaría al guardar); solo se quitan los controles C0, y se avisa.
    fn load(&self, note: &StoredNote) {
        let (title, in_title) = editable_text(&note.title);
        let (body, in_body) = editable_text(&note.body);
        let form = NoteForm {
            title,
            body,
            // Sale de `strftime` en la BD: siempre `AAAA-MM-DD HH:MM` o nada.
            remind: note.remind_local.clone().unwrap_or_default(),
            about_user: note.about_user,
        };
        self.set_form(&form);
        *self.loaded.borrow_mut() = form;
        self.editing.set(Some(note.id));
        self.form.delete.set_sensitive(true);
        self.say(&cleaned_notice(in_title + in_body).unwrap_or_default());
    }

    fn clear_form(&self) {
        self.set_form(&NoteForm::default());
        *self.loaded.borrow_mut() = NoteForm::default();
        self.editing.set(None);
        self.form.delete.set_sensitive(false);
        self.say("");
    }

    fn set_form(&self, form: &NoteForm) {
        let f = &self.form;
        f.title.set_text(&form.title);
        f.body.buffer().set_text(&form.body);
        f.about_user.set_active(form.about_user);
        f.remind.set_text(&form.remind);
    }

    /// Lo que hay ahora en el formulario.
    fn current(&self) -> NoteForm {
        let f = &self.form;
        let buffer = f.body.buffer();
        NoteForm {
            title: f.title.text().into(),
            body: buffer
                .text(&buffer.start_iter(), &buffer.end_iter(), false)
                .into(),
            remind: f.remind.text().into(),
            about_user: f.about_user.is_active(),
        }
    }

    fn say(&self, message: &str) {
        self.form.status.set_text(message);
        self.form.status.set_visible(!message.is_empty());
    }

    /// Guarda lo del formulario: crea una nota nueva o cambia la que se edita. Si falla, lo
    /// escrito no se borra.
    fn save(&self) {
        let form = self.current();
        let Some(title) = sendable(&form.title) else {
            self.say("La nota necesita un título.");
            return;
        };
        if let Some(why) = note_too_long(title, &form.body) {
            return self.say(&why);
        }
        let remind = match reminder_input(&form.remind) {
            Ok(remind) => remind,
            Err(why) => return self.say(why),
        };
        let (body, about_user) = (form.body.as_str(), form.about_user);
        let Some(db) = self.writer("guardar") else {
            return;
        };
        let saved = db.local_now().and_then(|now| match self.editing.get() {
            Some(id) => db
                .update_note(id, title, body, remind, about_user, &now)
                .map(|found| found.then_some(id)),
            None => db
                .insert_note(&NewNote {
                    created_at: &now,
                    title,
                    body,
                    remind_local: remind,
                    source: NoteSource::Window,
                    about_user,
                })
                .map(Some),
        });
        match saved {
            Ok(Some(id)) => {
                self.editing.set(Some(id));
                *self.loaded.borrow_mut() = form;
                self.form.delete.set_sensitive(true);
                self.reload();
                self.notify_changed();
                self.say("Guardada.");
            }
            Ok(None) => self.gone(),
            Err(e) => self.failed(&e, "guardar"),
        }
    }

    /// La nota que se editaba ya no existe (otro la borró): lo escrito se queda y, si se guarda,
    /// será una nota nueva.
    fn gone(&self) {
        self.lost();
        self.reload();
    }

    /// La nota que se editaba ya no está. Lo escrito sigue en el formulario y cuenta como cambio
    /// sin guardar: cambiar de nota preguntará antes de descartarlo.
    fn lost(&self) {
        self.editing.set(None);
        *self.loaded.borrow_mut() = NoteForm::default();
        self.form.delete.set_sensitive(false);
        self.say(GONE);
    }

    /// `f` se llama cada vez que se guarda o se borra una nota.
    pub fn connect_changed(&self, f: impl Fn() + 'static) {
        *self.changed.borrow_mut() = Some(Box::new(f));
    }

    fn notify_changed(&self) {
        if let Some(f) = &*self.changed.borrow() {
            f();
        }
    }

    /// `true` si el formulario tiene cambios sin guardar.
    pub fn has_unsaved(&self) -> bool {
        form_changed(&self.loaded.borrow(), &self.current())
    }

    fn confirm_delete(self: &Rc<Self>) {
        let Some(id) = self.editing.get() else {
            return;
        };
        // Textos fijos: el diálogo no muestra nada de la nota.
        let dialog = adw::AlertDialog::new(Some("¿Borrar la nota?"), Some("No se puede deshacer."));
        dialog.add_responses(&[("cancel", "Cancelar"), ("delete", "Borrar")]);
        dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
        // Intro o Escape sin mirar no borran.
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        let weak = Rc::downgrade(self);
        dialog.connect_response(Some("delete"), move |_, _| {
            if let Some(this) = weak.upgrade() {
                this.delete(id);
            }
        });
        dialog.present(Some(&self.root));
    }

    fn delete(&self, id: i64) {
        let Some(db) = self.writer("borrar") else {
            return;
        };
        match db.delete_note(id) {
            Ok(found) => {
                if self.editing.get() == Some(id) {
                    self.clear_form();
                }
                self.reload();
                self.notify_changed();
                self.say(if found {
                    "Borrada."
                } else {
                    "Esa nota ya no existía."
                });
            }
            Err(e) => self.failed(&e, "borrar"),
        }
    }

    /// Dice por qué falló `what`. Un `Denied` no debería pasar nunca (C6): queda también en stderr.
    fn failed(&self, e: &DbError, what: &str) {
        let failure = NoteFailure::from(e);
        if failure == NoteFailure::Denied {
            crate::warn(&format!(
                "el autorizador de notas negó una sentencia al {what}: {e}"
            ));
        }
        self.say(&note_error_text(&failure, what));
    }

    /// La conexión que escribe, abierta para `what` («guardar», «borrar»); si no se puede, lo dice.
    fn writer(&self, what: &str) -> Option<Db> {
        match open_with(self.db_path.as_deref(), Db::open_notes_writer) {
            Ok(db) => Some(db),
            // Falló al abrir para escribir: no es una lectura.
            Err(Unread::Failed(why)) => {
                self.say(&note_error_text(&NoteFailure::Other(why), what));
                None
            }
            Err(missing) => {
                self.say(&missing.text("las notas"));
                None
            }
        }
    }
}

/// Título y, debajo, cuándo se creó, su aviso y si es «sobre ti».
fn note_row(note: &StoredNote) -> adw::ActionRow {
    let title = one_line(&strip_unsafe(&note.title));
    // `AdwActionRow` interpreta markup por defecto (O-2), en el título y en el subtítulo.
    adw::ActionRow::builder()
        .title(if title.is_empty() {
            "(sin título)".to_owned()
        } else {
            title
        })
        .subtitle(note_subtitle(note))
        .use_markup(false)
        .title_lines(1)
        .subtitle_lines(1)
        .build()
}

fn form() -> Form {
    let (title, body, body_box, remind) = text_fields();
    let about_user = gtk::CheckButton::with_label("Sobre ti");
    let notice = text(ABOUT_USER_NOTICE, &["caption", "warning"]);
    notice.set_visible(false);
    about_user.connect_toggled({
        let notice = notice.clone();
        move |check| notice.set_visible(check.is_active())
    });
    let status = text("", &["caption"]);
    status.set_wrap(true);
    let (buttons, delete, save) = form_buttons();
    let root = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(10)
        .margin_top(12)
        .margin_bottom(12)
        .margin_start(18)
        .margin_end(18)
        .hexpand(true)
        .build();
    for widget in [
        title.upcast_ref::<gtk::Widget>(),
        body_box.upcast_ref(),
        about_user.upcast_ref(),
        notice.upcast_ref(),
        remind.upcast_ref(),
        status.upcast_ref(),
        buttons.upcast_ref(),
    ] {
        root.append(widget);
    }
    Form {
        root,
        title,
        body,
        about_user,
        remind,
        status,
        delete,
        save,
    }
}

/// `(título, cuerpo, su marco, aviso)`, con su nombre accesible: el texto de ayuda desaparece
/// al escribir y un lector de pantalla no tendría otro.
fn text_fields() -> (gtk::Entry, gtk::TextView, gtk::ScrolledWindow, gtk::Entry) {
    use gtk::accessible::Property;
    let title = gtk::Entry::builder().placeholder_text("Título").build();
    title.update_property(&[Property::Label("Título de la nota")]);
    let body = gtk::TextView::builder()
        .wrap_mode(gtk::WrapMode::WordChar)
        .top_margin(8)
        .bottom_margin(8)
        .left_margin(8)
        .right_margin(8)
        .build();
    body.update_property(&[Property::Label("Texto de la nota")]);
    let body_box = gtk::ScrolledWindow::builder()
        .child(&body)
        .vexpand(true)
        .css_classes(["card"])
        .build();
    let remind = gtk::Entry::builder()
        .placeholder_text("Aviso: AAAA-MM-DD HH:MM (vacío, sin aviso)")
        .build();
    remind.update_property(&[Property::Label(
        "Aviso, como AAAA-MM-DD HH:MM; vacío, sin aviso",
    )]);
    (title, body, body_box, remind)
}

/// `(fila, Borrar, Guardar)`; Borrar empieza desactivado hasta que haya una nota elegida.
fn form_buttons() -> (gtk::Box, gtk::Button, gtk::Button) {
    let delete = gtk::Button::builder()
        .label("Borrar")
        .sensitive(false)
        .css_classes(["destructive-action"])
        .build();
    let save = gtk::Button::builder()
        .label("Guardar")
        .css_classes(["suggested-action"])
        .build();
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    row.set_halign(gtk::Align::End);
    row.append(&delete);
    row.append(&save);
    (row, delete, save)
}
