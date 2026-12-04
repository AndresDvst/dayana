//! Lo que comparten las páginas que leen la BD (F4-U05b, F4-U06): abrirla sin crear nada y
//! dibujar un turno igual en Conversación y en Historial.

use std::path::{Path, PathBuf};

use adw::prelude::*;
use dayana_common::db::{Db, DbError, ShownRole, ShownTool, ShownTurn};
use dayana_ui::{
    AttachKind, BubbleSide, attach_a11y, attach_icon, attach_line, bubble_attachments, bubble_side,
    bubble_visible, markdown_markup, one_line, skipped_text, strip_unsafe, tool_line, turn_time,
};

use super::character::avatar;
use super::text;

/// Por qué una página no pudo leer la BD.
pub enum Unread {
    /// No existe donde se buscó: el demonio aún no la creó, o la ventana mira en otra ruta.
    Missing(PathBuf),
    Failed(String),
}

impl From<DbError> for Unread {
    fn from(e: DbError) -> Unread {
        Unread::Failed(e.to_string())
    }
}

impl Unread {
    /// El aviso para la página, ya limpio. `what` es lo que no se pudo leer.
    pub fn text(&self, what: &str) -> String {
        match self {
            Unread::Missing(path) => format!(
                "Todavía no existe la base de datos de Dayana ({})",
                one_line(&strip_unsafe(&path.display().to_string()))
            ),
            Unread::Failed(e) => {
                format!("No se pudo leer {what}: {}", one_line(&strip_unsafe(e)))
            }
        }
    }
}

/// Abre la BD para leer (solo lectura), sin crear nada.
pub fn open_db(path: Option<&Path>) -> Result<Db, Unread> {
    open_with(path, Db::open_existing)
}

/// Abre la BD con `open` (`Db::open_existing` o `Db::open_notes_writer`), sin crear nada.
pub fn open_with(
    path: Option<&Path>,
    open: fn(&Path) -> Result<Db, DbError>,
) -> Result<Db, Unread> {
    let Some(path) = path else {
        return Err(Unread::Failed(
            "no se sabe dónde está la base de datos (falta HOME)".to_owned(),
        ));
    };
    match open(path) {
        Ok(db) => Ok(db),
        Err(DbError::Io { source, .. }) if source.kind() == std::io::ErrorKind::NotFound => {
            Err(Unread::Missing(path.to_path_buf()))
        }
        Err(e) => Err(e.into()),
    }
}

/// La fila final de una lista con tope: hay más antiguas que no se muestran.
pub fn more_note(shown: i64) -> gtk::Label {
    let note = text(
        &format!("Se muestran las {shown} más recientes; hay más antiguas."),
        &["caption", "dim-label"],
    );
    note.set_halign(gtk::Align::Center);
    note.set_margin_top(8);
    note.set_margin_bottom(8);
    note
}

pub fn clear_list(list: &gtk::ListBox) {
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }
}

pub fn clear(list: &gtk::Box) {
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }
}

pub fn placeholder(message: &str) -> gtk::Label {
    let label = text(message, &["dim-label"]);
    label.set_wrap(true);
    label.set_vexpand(true);
    label.set_valign(gtk::Align::Center);
    label.set_halign(gtk::Align::Center);
    label
}

/// Un turno como burbuja (MB-17c, ADR-47 §1): quién y cuándo, su texto y lo que no se pudo
/// mostrar; debajo, una línea discreta por llamada a una herramienta (AR-09b). Un turno con solo
/// llamadas enseña solo esas líneas, sin burbuja vacía. Las del usuario van a la derecha con el acento; las de Dayana,
/// a la izquierda con su avatar quieto (una sola textura para todos).
pub fn turn_widget(turn: &ShownTurn) -> gtk::Box {
    let column = gtk::Box::new(gtk::Orientation::Vertical, 4);
    if bubble_visible(turn) {
        column.append(&bubble_row(turn));
    }
    for tool in &turn.calls {
        column.append(&tool_row(tool));
    }
    column
}

fn bubble_row(turn: &ShownTurn) -> gtk::Box {
    let side = bubble_side(turn.role);
    let (who, bubble_class) = match turn.role {
        ShownRole::User => ("Tú", "dayana-bubble-user"),
        ShownRole::Assistant => ("Dayana", "dayana-bubble"),
    };
    // `dim-label` baja la opacidad: sobre el acento quedaría por debajo de 4,5:1.
    let dim: &[&str] = match side {
        BubbleSide::End => &[],
        BubbleSide::Start => &["dim-label"],
    };
    let bubble = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .css_classes(["card", bubble_class])
        .build();
    let head = if turn.at_local.is_empty() {
        who.to_owned()
    } else {
        // Si el reloj de glib falla, `today` queda vacío y sale siempre la fecha.
        let today = gtk::glib::DateTime::now_local()
            .and_then(|t| t.format("%Y-%m-%d"))
            .map(|t| t.to_string())
            .unwrap_or_default();
        let at = turn_time(&turn.at_local, &today);
        format!("{who} · {}", one_line(&strip_unsafe(&at)))
    };
    bubble.append(&padded(text(&head, &[&["caption-heading"], dim].concat())));
    let mut clean = strip_unsafe(&turn.text);
    // shortcut: la línea del adjunto se reconoce por su prefijo, y un texto tecleado igual también
    // saldría con icono (solo estético); pasar a un campo de ShownTurn si molesta.
    let (attachments, rest) = bubble_attachments(turn.role, &clean);
    for (kind, name) in attachments {
        bubble.append(&attachment_row(kind, &name));
    }
    clean = rest;
    if !clean.is_empty() {
        let body = text(&clean, &[]);
        // AR-09c: solo las respuestas de Dayana llevan negrita y código; las del usuario, tal cual.
        if turn.role == ShownRole::Assistant {
            let markup = markdown_markup(&clean);
            if gtk::pango::parse_markup(&markup, '\0').is_ok() {
                body.set_markup(&markup);
            } else {
                // dayana-ui no usa `tracing`: el aviso va al registro como en el resto de la ventana.
                eprintln!(
                    "dayana-ui: aviso: el markup de una respuesta no es válido; se muestra en texto plano"
                );
            }
        }
        body.set_wrap(true);
        body.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        body.set_selectable(true);
        bubble.append(&padded(body));
    }
    if let Some(note) = skipped_text(turn.skipped) {
        bubble.append(&padded(text(&note, &[&["caption"], dim].concat())));
    }
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    match side {
        BubbleSide::End => {
            row.set_halign(gtk::Align::End);
            row.set_margin_start(48);
        }
        BubbleSide::Start => {
            let avatar = avatar(false);
            avatar.set_valign(gtk::Align::End);
            row.append(&avatar);
            row.set_halign(gtk::Align::Start);
            row.set_margin_end(48);
        }
    }
    row.append(&bubble);
    row
}

/// Una llamada como línea `caption dim-label` con el icono de su app, del lado de Dayana.
fn tool_row(tool: &ShownTool) -> gtk::Box {
    let (icon, line) = tool_line(tool);
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    // Alineada con el texto de las burbujas de Dayana: avatar (32) + separación (10) + margen (12).
    row.set_margin_start(54);
    row.set_margin_end(48);
    row.set_halign(gtk::Align::Start);
    let image = gtk::Image::from_icon_name(icon);
    image.add_css_class("dim-label");
    // El icono es decorativo: la línea ya dice qué hizo.
    image.set_accessible_role(gtk::AccessibleRole::Presentation);
    row.append(&image);
    let label = text(&line, &["caption", "dim-label"]);
    label.set_wrap(true);
    label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    row.append(&label);
    row
}

/// La fila de un adjunto en la burbuja del usuario (W-P7, RF-06.11): el icono de su clase, sin
/// papel accesible para que Orca no lo lea doble, y la línea de siempre con su nombre accesible.
fn attachment_row(kind: AttachKind, name: &str) -> gtk::Box {
    let icon = gtk::Image::builder()
        .icon_name(attach_icon(kind))
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    let label = text(&attach_line(kind, name), &[]);
    label.update_property(&[gtk::accessible::Property::Label(&attach_a11y(kind, name))]);
    // Como el cuerpo de la burbuja: un nombre largo baja de línea en vez de ensanchar la burbuja.
    label.set_wrap(true);
    label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    label.set_hexpand(true);
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    row.set_margin_top(6);
    row.set_margin_start(12);
    row.set_margin_end(12);
    row.append(&icon);
    row.append(&label);
    row
}

pub fn padded(label: gtk::Label) -> gtk::Label {
    label.set_margin_top(6);
    label.set_margin_bottom(6);
    label.set_margin_start(12);
    label.set_margin_end(12);
    label
}

/// «¿Descartar los cambios?», con Cancelar por defecto y también al cerrar el diálogo: Intro o
/// Escape sin mirar no descartan nada. `body` dice qué se perdería.
pub fn ask_discard(
    parent: &impl IsA<gtk::Widget>,
    body: &str,
    discard: impl Fn() + 'static,
    cancel: impl Fn() + 'static,
) {
    let dialog = adw::AlertDialog::new(Some("¿Descartar los cambios?"), Some(body));
    dialog.add_responses(&[("cancel", "Cancelar"), ("discard", "Descartar")]);
    dialog.set_response_appearance("discard", adw::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    dialog.connect_response(None, move |_, response| {
        if response == "discard" {
            discard();
        } else {
            cancel();
        }
    });
    dialog.present(Some(parent));
}
