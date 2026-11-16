//! Página Avisos (MB-17b, ADR-47 §5, RF-08.11): la lista de `Alerts` con el nivel de cada aviso y
//! un Entendido por fila, que manda `DismissAlert` con el id de esa fila. La lista nueva llega por
//! `PropertiesChanged`: aquí no se quita ninguna fila a mano.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use dayana_ui::{
    AlertItem, AlertLevel, AlertOrder, AlertsView, alerts_empty_text, alerts_view, dismiss_order,
};
use tokio::sync::mpsc;

use super::dbus::Order;
use super::text;
use super::turns::{clear_list, placeholder};

pub struct Alerts {
    pub root: gtk::ScrolledWindow,
    list: gtk::ListBox,
    orders: mpsc::UnboundedSender<Order>,
    /// La última lista recibida, para volver a dibujarla si un Entendido falla.
    view: RefCell<AlertsView>,
    /// La época del demonio que publicó la lista: un Entendido no va a otro demonio.
    epoch: Cell<u64>,
}

impl Alerts {
    pub fn new(orders: mpsc::UnboundedSender<Order>) -> Rc<Alerts> {
        let list = gtk::ListBox::builder()
            .css_classes(["boxed-list"])
            .selection_mode(gtk::SelectionMode::None)
            .valign(gtk::Align::Start)
            .margin_top(18)
            .margin_bottom(18)
            .margin_start(18)
            .margin_end(18)
            .build();
        let root = gtk::ScrolledWindow::builder()
            .child(&list)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .build();
        let this = Rc::new(Alerts {
            root,
            list,
            orders,
            view: RefCell::new(alerts_view(None)),
            epoch: Cell::new(0),
        });
        this.render();
        this
    }

    pub fn set_epoch(&self, epoch: u64) {
        self.epoch.set(epoch);
    }

    /// Cambió `Alerts` (`None`: sin demonio o aún sin leer). Devuelve la vista para los contadores.
    pub fn set(self: &Rc<Self>, alerts: Option<&[(u64, String, String)]>) -> AlertsView {
        let view = alerts_view(alerts);
        *self.view.borrow_mut() = view.clone();
        self.render();
        view
    }

    /// Vuelve a dibujar la última lista: un Entendido que falló vuelve a estar activo.
    pub fn redraw(self: &Rc<Self>) {
        self.render();
    }

    fn render(self: &Rc<Self>) {
        clear_list(&self.list);
        let view = self.view.borrow();
        self.list
            .set_placeholder(Some(&placeholder(alerts_empty_text(&view))));
        for item in &view.items {
            self.list.append(&self.row(item));
        }
    }

    /// Un aviso: el punto de su nivel, «Importante» en palabras si es `warn` (el color no basta, y
    /// con Contraste alto no hay CSS propio), el texto y Entendido.
    fn row(self: &Rc<Self>, item: &AlertItem) -> gtk::Box {
        let warn = item.level == AlertLevel::Warn;
        let dot = gtk::Box::builder()
            .css_classes([
                "dayana-alert-dot",
                if warn {
                    "dayana-alert-warn"
                } else {
                    "dayana-alert-info"
                },
            ])
            .valign(gtk::Align::Center)
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build();
        // `text` ya es `use_markup(false)`: un `<b>` del aviso se ve tal cual.
        let label = text(&item.label, &[]);
        label.set_wrap(true);
        label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        label.set_hexpand(true);
        let words = gtk::Box::new(gtk::Orientation::Vertical, 2);
        if warn {
            words.append(&text("Importante", &["caption", "dayana-alert-warn-text"]));
        }
        words.append(&label);
        let ok = gtk::Button::builder()
            .label("Entendido")
            .use_underline(false)
            .valign(gtk::Align::Center)
            .build();
        // Varias filas tienen «Entendido»: el nombre accesible dice cuál.
        ok.update_property(&[gtk::accessible::Property::Label(&format!(
            "Entendido: {}",
            item.label
        ))]);
        let (weak, order) = (Rc::downgrade(self), dismiss_order(item));
        ok.connect_clicked(move |button| {
            let Some(this) = weak.upgrade() else {
                return;
            };
            let AlertOrder::Dismiss { id } = order;
            let sent = this.orders.send(Order::Dismiss {
                id,
                epoch: this.epoch.get(),
            });
            // Hasta que llegue la lista nueva o el fallo: sin dos clics sobre el mismo aviso.
            button.set_sensitive(sent.is_ok());
        });
        let row = gtk::Box::builder()
            .spacing(12)
            .margin_top(10)
            .margin_bottom(10)
            .margin_start(12)
            .margin_end(12)
            .build();
        row.append(&dot);
        row.append(&words);
        row.append(&ok);
        row
    }
}
