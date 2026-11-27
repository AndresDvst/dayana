//! Pestaña Proveedores de Ajustes (MB-05, ADR-42): de 1 a 3 proveedores, con su tipo, su modelo
//! y su clave.

use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;
use dayana_common::config::{ProviderConfig, ProviderKind};
use dayana_ui::{
    add_tooltip, can_add, can_remove, key_subtitle, kind_at, kind_edit, kind_labels, live_status,
    move_down, move_row, move_up,
};

use super::{Settings, combo, entry, icon_button};
use crate::warn;

/// Los widgets de un proveedor.
pub(super) struct Row {
    group: adw::PreferencesGroup,
    kind: adw::ComboRow,
    /// El tipo que tenía la fila antes del último cambio del desplegable (para `on_kind_changed`).
    shown: Cell<ProviderKind>,
    pub(super) model: adw::EntryRow,
    images: adw::SwitchRow,
    project: adw::EntryRow,
    location: adw::EntryRow,
    pub(super) key: adw::PasswordEntryRow,
    status: adw::ActionRow,
    up: gtk::Button,
    down: gtk::Button,
    remove: gtk::Button,
}

impl Row {
    pub(super) fn kind(&self) -> ProviderKind {
        let kind = usize::try_from(self.kind.selected()).ok().and_then(kind_at);
        // El desplegable solo tiene los 7: sin elección, el primero, como al crearlo.
        kind.unwrap_or_else(|| {
            warn("Ajustes: el desplegable de tipo no tiene elección; se toma el primero");
            ProviderKind::ALL[0]
        })
    }

    /// Lo que pide la fila; `project`/`location` solo para Vertex.
    fn config(&self) -> ProviderConfig {
        let vertex = self.kind() == ProviderKind::Vertex;
        let field = |e: &adw::EntryRow| vertex.then(|| e.text().to_string());
        ProviderConfig {
            kind: self.kind(),
            model: self.model.text().to_string(),
            images: self.images.is_active(),
            project: field(&self.project),
            location: field(&self.location),
        }
    }

    /// El desplegable cambió: aplica a los widgets lo que decide `kind_edit`.
    fn kind_changed(&self) {
        let edit = kind_edit(&self.config(), self.shown.get(), self.kind());
        if !edit.clear_key {
            return;
        }
        let p = edit.config;
        self.shown.set(p.kind);
        self.model.set_text(&p.model);
        self.images.set_active(p.images);
        self.project.set_text(p.project.as_deref().unwrap_or(""));
        self.location.set_text(p.location.as_deref().unwrap_or(""));
        self.key.set_text("");
    }
}

impl Settings {
    /// Los proveedores como están ahora en la página.
    pub(super) fn current(&self) -> Vec<ProviderConfig> {
        self.rows.borrow().iter().map(|r| r.config()).collect()
    }

    /// Quita todas las filas de proveedores.
    pub(super) fn clear_rows(&self) {
        // Fuera del préstamo: quitar un widget puede disparar señales que lean `rows`.
        let rows: Vec<_> = self.rows.borrow_mut().drain(..).collect();
        for row in rows {
            self.rows_box.remove(&row.group);
        }
    }

    /// Añade la fila de `p` al final.
    pub(super) fn push_row(self: &Rc<Self>, p: &ProviderConfig) {
        let row = Rc::new(row_widgets(p));
        self.connect_row(&row);
        self.rows_box.append(&row.group);
        self.rows.borrow_mut().push(row);
    }

    fn connect_row(self: &Rc<Self>, row: &Rc<Row>) {
        let on = |f: fn(&Rc<Settings>, &Rc<Row>)| {
            let (this, row) = (Rc::downgrade(self), Rc::downgrade(row));
            move || {
                if let (Some(this), Some(row)) = (this.upgrade(), row.upgrade()) {
                    f(&this, &row);
                }
            }
        };
        // El modelo de un proveedor no vale para otro (G3 de F5: Vertex se quedó con el de NVIDIA).
        let changed = on(|this, row| {
            row.kind_changed();
            this.refresh();
        });
        row.kind.connect_selected_notify(move |_| changed());
        let changed = on(|this, _| this.refresh());
        row.model.connect_changed(move |m| {
            m.remove_css_class("error");
            changed()
        });
        let up = on(|this, row| this.shift(row, true));
        row.up.connect_clicked(move |_| up());
        let down = on(|this, row| this.shift(row, false));
        row.down.connect_clicked(move |_| down());
        let remove = on(|this, row| this.remove(row));
        row.remove.connect_clicked(move |_| remove());
    }

    fn position(&self, row: &Rc<Row>) -> Option<usize> {
        self.rows.borrow().iter().position(|r| Rc::ptr_eq(r, row))
    }

    /// Sube o baja la fila entera: sus widgets viajan juntos (error 5). El foco sigue en la
    /// flecha pulsada, o en la otra si la fila llegó al borde (`relayout` rehace los grupos).
    fn shift(&self, row: &Rc<Row>, up: bool) {
        let Some(i) = self.position(row) else {
            return;
        };
        let j = move_row(&mut self.rows.borrow_mut(), i, up);
        if i != j {
            self.relayout();
            let (pressed, other) = if up {
                (&row.up, &row.down)
            } else {
                (&row.down, &row.up)
            };
            let target = if pressed.is_sensitive() {
                pressed
            } else {
                other
            };
            target.grab_focus();
        }
    }

    fn remove(&self, row: &Rc<Row>) {
        let Some(i) = self.position(row) else {
            return;
        };
        if !can_remove(self.rows.borrow().len()) {
            return;
        }
        self.rows.borrow_mut().remove(i);
        self.rows_box.remove(&row.group);
        self.relayout();
    }

    /// Vuelve a poner las filas en su orden, con su número y sus botones.
    pub(super) fn relayout(&self) {
        let rows = self.rows.borrow();
        let n = rows.len();
        for (i, row) in rows.iter().enumerate() {
            self.rows_box.remove(&row.group);
            self.rows_box.append(&row.group);
            row.group.set_title(&format!("Proveedor {}", i + 1));
            row.up.set_sensitive(move_up(i, n) != i);
            row.down.set_sensitive(move_down(i, n) != i);
            row.remove.set_sensitive(can_remove(n));
        }
        self.add.set_sensitive(can_add(n));
        self.add.set_tooltip_text(add_tooltip(n));
        drop(rows);
        self.refresh();
    }

    /// El estado en vivo de cada fila y si tiene clave (de la caché de `load_keys`).
    pub(super) fn refresh_rows(&self) {
        let live = self.live.borrow();
        for (i, row) in self.rows.borrow().iter().enumerate() {
            let kind = row.kind();
            let vertex = kind == ProviderKind::Vertex;
            row.project.set_visible(vertex);
            row.location.set_visible(vertex);
            row.key.set_title(&format!(
                "Clave de API · {}",
                key_subtitle(self.has_key(kind))
            ));
            row.status
                .set_subtitle(&live_status(i, kind, &row.model.text(), &live));
        }
    }
}

/// La fila de un proveedor nuevo.
pub(super) fn blank() -> ProviderConfig {
    ProviderConfig {
        kind: ProviderKind::ALL[0],
        model: String::new(),
        images: false,
        project: None,
        location: None,
    }
}

/// Los widgets de la fila de `p`. Todas las filas de texto llevan `use_markup(false)` (O-2).
fn row_widgets(p: &ProviderConfig) -> Row {
    // `p.kind` siempre está en `ALL` (7 entradas, cabe en `u32`): el `unwrap_or` no se da.
    let kind_index = ProviderKind::ALL
        .iter()
        .position(|k| *k == p.kind)
        .and_then(|i| u32::try_from(i).ok())
        .unwrap_or(0);
    let kind = combo(
        "Tipo",
        // Se enseña el nombre visible; lo que se guarda sale del índice (`Row::kind`), no del texto.
        &kind_labels(),
        kind_index,
    );
    let model = entry("Modelo", &p.model);
    let project = entry("Proyecto (Vertex)", p.project.as_deref().unwrap_or(""));
    let location = entry("Región (Vertex)", p.location.as_deref().unwrap_or(""));
    let images = adw::SwitchRow::builder()
        .title("Acepta imágenes")
        .use_markup(false)
        .active(p.images)
        .build();
    // Nunca se rellena: vacío es «sin cambios».
    let key = adw::PasswordEntryRow::builder()
        .title("Clave de API")
        .use_markup(false)
        .build();
    let status = adw::ActionRow::builder()
        .title("Estado ahora")
        .use_markup(false)
        .build();
    let up = icon_button("go-up-symbolic", "Subir");
    let down = icon_button("go-down-symbolic", "Bajar");
    let remove = icon_button("user-trash-symbolic", "Quitar");
    let tools = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    tools.append(&up);
    tools.append(&down);
    tools.append(&remove);
    let group = adw::PreferencesGroup::builder()
        .header_suffix(&tools)
        .build();
    for widget in [
        kind.upcast_ref::<gtk::Widget>(),
        model.upcast_ref(),
        images.upcast_ref(),
        project.upcast_ref(),
        location.upcast_ref(),
        key.upcast_ref(),
        status.upcast_ref(),
    ] {
        group.add(widget);
    }
    Row {
        group,
        kind,
        shown: Cell::new(p.kind),
        model,
        images,
        project,
        location,
        key,
        status,
        up,
        down,
        remove,
    }
}
