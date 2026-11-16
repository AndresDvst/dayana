//! La fila de la cuenta de Google en Ajustes → Apps (MB-11, RF-06.7, RF-08.10, ADR-44): su
//! estado y Conectar / Reconectar / Desconectar. La ventana nunca ve el *token* ni el contenido del
//! JSON del cliente: al demonio solo va la ruta que elige el usuario.

use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;
use dayana_ui::{
    ACCOUNT_UNKNOWN, AccountActions, account_error_text, account_view, can_connect,
    disconnect_outcome_text, google_apps_to_request, is_consent_url, login_unapplied_text,
    now_unix, one_line, strip_unsafe,
};
use gtk::gio;

use super::{Settings, text};
use crate::window::dbus::Order;

/// La fila de la cuenta y su aviso.
pub(super) struct Account {
    pub(super) row: adw::ActionRow,
    connect: gtk::Button,
    reconnect: gtk::Button,
    disconnect: gtk::Button,
    /// Los avisos de conectar y desconectar; no los de Guardar.
    pub(super) note: gtk::Label,
    /// Los botones del último `AccountStatus` (ninguno: no se sabe).
    actions: Cell<AccountActions>,
    /// Tras un *login* bueno, falta saber si `ReloadConfig` se hizo.
    reload_after_login: Cell<bool>,
    /// Un *login* o una desconexión en curso: los tres botones, inactivos.
    busy: Cell<bool>,
    /// La época del demonio con el que se leyó el estado.
    epoch: Cell<u64>,
}

impl Account {
    pub(super) fn new() -> Account {
        let button = |label: &str| {
            gtk::Button::builder()
                .label(label)
                .valign(gtk::Align::Center)
                .visible(false)
                .build()
        };
        let row = adw::ActionRow::builder()
            .title("Cuenta de Google")
            .subtitle(ACCOUNT_UNKNOWN)
            .use_markup(false)
            .build();
        let account = Account {
            row,
            connect: button("Conectar"),
            reconnect: button("Reconectar"),
            disconnect: button("Desconectar"),
            note: text("", &["caption"]),
            actions: Cell::new(AccountActions::default()),
            reload_after_login: Cell::new(false),
            busy: Cell::new(false),
            epoch: Cell::new(0),
        };
        account.connect.add_css_class("suggested-action");
        account.disconnect.add_css_class("destructive-action");
        for b in [&account.connect, &account.reconnect, &account.disconnect] {
            account.row.add_suffix(b);
        }
        account.note.set_wrap(true);
        account.note.set_visible(false);
        account
    }
}

impl Settings {
    pub(super) fn connect_account(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.account.connect.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.pick_client_json();
            }
        });
        let weak = Rc::downgrade(self);
        self.account.reconnect.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                // `""`: el cliente OAuth ya guardado.
                this.login(String::new());
            }
        });
        let weak = Rc::downgrade(self);
        self.account.disconnect.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.ask_disconnect();
            }
        });
        // Conectar depende de qué apps de Google están encendidas en la pantalla.
        for switch in &self.app_switches {
            let weak = Rc::downgrade(self);
            switch.connect_active_notify(move |_| {
                if let Some(this) = weak.upgrade() {
                    this.refresh_account();
                }
            });
        }
    }

    /// Las apps de Google encendidas ahora en la pestaña Apps (guardadas o no).
    fn apps_to_request(&self) -> Vec<&'static str> {
        google_apps_to_request(self.apps_shown())
    }

    /// Pide `AccountStatus`: al abrir Ajustes, al volver el demonio y tras cada acción.
    pub fn request_accounts(&self) {
        if self.orders.send(Order::AccountStatus).is_err() {
            self.show_account(None);
        }
    }

    /// Volvió el demonio con la época `epoch`.
    pub(super) fn account_epoch(&self, epoch: u64) {
        self.account.epoch.set(epoch);
        self.request_accounts();
    }

    /// Volvió `AccountStatus`.
    pub(super) fn accounts_arrived(&self, result: zbus::Result<Vec<dayana_ui::AccountRow>>) {
        match result {
            Ok(rows) => self.show_account(Some(&rows)),
            Err(e) => {
                self.show_account(None);
                self.account_say(&account_error_text(&e));
            }
        }
    }

    /// Pinta el estado (`None`: no se sabe) y los botones que tocan.
    fn show_account(&self, rows: Option<&[dayana_ui::AccountRow]>) {
        // shortcut: la ventana no sabe si la app de Google sigue en «Testing» (D-41: Producción),
        // así que nunca dice «caduca en N días»; si el demonio lo publica algún día, pasarlo aquí.
        let testing = false;
        let view = account_view(rows, now_unix(), testing);
        if let Some(warning) = view.warning {
            crate::warn(warning);
        }
        self.account.row.set_subtitle(&view.text);
        self.account.actions.set(view.actions);
        self.refresh_account();
    }

    /// Qué botones se ven y cuáles se pueden pulsar.
    fn refresh_account(&self) {
        let a = &self.account;
        let AccountActions {
            connect,
            reconnect,
            disconnect,
        } = a.actions.get();
        let free = !a.busy.get();
        let has_apps = can_connect(&self.apps_to_request());
        a.connect.set_visible(connect);
        a.connect.set_sensitive(free && has_apps);
        a.reconnect.set_visible(reconnect);
        a.reconnect.set_sensitive(free && has_apps);
        a.disconnect.set_visible(disconnect);
        a.disconnect.set_sensitive(free);
        // Por qué Conectar / Reconectar no se pueden pulsar, también para el lector de pantalla.
        let hint = if has_apps {
            ""
        } else {
            "Enciende Calendar en esta sección para poder conectar la cuenta."
        };
        for b in [&a.connect, &a.reconnect] {
            b.set_tooltip_text(Some(hint).filter(|h| !h.is_empty()));
            b.update_property(&[gtk::accessible::Property::Description(hint)]);
        }
    }

    /// Un aviso bajo la fila; vacío lo esconde. Nunca con markup (es un `gtk::Label` sin él).
    fn account_say(&self, message: &str) {
        let a = &self.account;
        a.note.set_selectable(false);
        a.note.set_text(message);
        a.note.set_visible(!message.is_empty());
    }

    fn set_account_busy(&self, busy: bool) {
        self.account.busy.set(busy);
        self.refresh_account();
    }

    /// Conectar: elegir el JSON del cliente OAuth de Google Cloud.
    fn pick_client_json(self: &Rc<Self>) {
        if self.account.busy.get() {
            return;
        }
        let filter = gtk::FileFilter::new();
        filter.set_name(Some("JSON del cliente OAuth"));
        filter.add_pattern("*.json");
        filter.add_mime_type("application/json");
        let filters = gio::ListStore::new::<gtk::FileFilter>();
        filters.append(&filter);
        let dialog = gtk::FileDialog::builder()
            .title("Elige el JSON del cliente OAuth de Google")
            .accept_label("Conectar")
            .modal(true)
            .filters(&filters)
            .build();
        let parent = self.root.root().and_downcast::<gtk::Window>();
        let weak = Rc::downgrade(self);
        dialog.open(parent.as_ref(), None::<&gio::Cancellable>, move |chosen| {
            let Some(this) = weak.upgrade() else {
                return;
            };
            let file = match chosen {
                Ok(file) => file,
                // Cancelar o cerrar el diálogo no es un fallo.
                Err(e) if e.matches(gtk::DialogError::Dismissed) => return,
                Err(e) if e.matches(gtk::DialogError::Cancelled) => return,
                Err(e) => {
                    crate::warn(&format!("el selector de archivos falló: {e}"));
                    this.account_say("No se pudo abrir el selector de archivos.");
                    return;
                }
            };
            // Solo la ruta va al demonio, que lee el archivo; aquí no se abre ni se registra.
            match file.path().and_then(|p| p.to_str().map(str::to_owned)) {
                Some(path) => this.login(path),
                None => this.account_say(
                    "Ese archivo no tiene una ruta que Dayana pueda leer: cópialo a tu carpeta \
                     personal y elígelo de nuevo.",
                ),
            }
        });
    }

    /// Conectar (con la ruta) o Reconectar (con `""`): un *login* a la vez.
    // shortcut: sin cancelar el login (el demonio lo mantiene hasta su plazo y solo uno a la vez;
    // cerrar la ventana sí lo cancela por `sender_gone`), cuando el demonio exponga CancelGoogleLogin.
    fn login(&self, client_json: String) {
        let apps = self.apps_to_request();
        if self.account.busy.get() || !can_connect(&apps) {
            return;
        }
        let order = Order::GoogleLogin {
            client_json,
            apps: apps.into_iter().map(str::to_owned).collect(),
            epoch: self.account.epoch.get(),
        };
        if self.orders.send(order).is_err() {
            self.account_say("No se pudo hablar con Dayana.");
            return;
        }
        self.set_account_busy(true);
        self.account_say("Preparando la conexión con Google…");
    }

    /// El demonio dio la URL de consentimiento: se abre en el navegador. Si no se puede abrir, se
    /// enseña para copiarla (no lleva secretos: MB-10b).
    pub(super) fn login_url(&self, url: &str) {
        if !is_consent_url(url) {
            crate::warn("StartGoogleLogin dio una URL que no es la de Google; no se abre");
            self.account_say(
                "Dayana dio una dirección que no es de Google; no se abre. Espera unos minutos o \
                 cierra esta ventana y vuelve a intentarlo.",
            );
            return;
        }
        self.account_say(
            "Termina en el navegador: elige tu cuenta y acepta los permisos. Para dejarlo, espera \
             unos minutos o cierra esta ventana.",
        );
        let parent = self.root.root().and_downcast::<gtk::Window>();
        let shown = one_line(&strip_unsafe(url));
        let note = self.account.note.downgrade();
        gtk::UriLauncher::new(url).launch(
            parent.as_ref(),
            None::<&gio::Cancellable>,
            move |launched| {
                let Err(e) = launched else {
                    return;
                };
                crate::warn(&format!("no se pudo abrir el navegador: {e}"));
                if let Some(note) = note.upgrade() {
                    note.set_text(&format!(
                        "No se pudo abrir el navegador. Abre esta dirección a mano: {shown}"
                    ));
                    note.set_selectable(true);
                    note.set_visible(true);
                }
            },
        );
    }

    /// Volvió el *login* (`StartGoogleLogin` o `FinishGoogleLogin`).
    pub(super) fn login_done(&self, result: &zbus::Result<()>) {
        self.set_account_busy(false);
        match result {
            Ok(()) => {
                self.account_say("Cuenta de Google conectada.");
                // Calendar usa el permiso nuevo tras reiniciar; el estado se relee ya y al volver
                // el demonio (por si el reinicio no se pudo hacer ahora).
                self.request_accounts();
                self.account.reload_after_login.set(true);
                self.reload_daemon();
            }
            Err(e) => {
                self.account_say(&account_error_text(e));
                self.request_accounts();
            }
        }
    }

    /// Si el `ReloadConfig` de tras un *login* no se hizo, la nota de la cuenta lo dice; el aviso
    /// general de Ajustes también sale, pero queda lejos de la fila.
    pub(super) fn login_reload_failed(&self, offer_apply: bool) {
        if self.account.reload_after_login.take() {
            self.account_say(login_unapplied_text(offer_apply));
        }
    }

    /// Ya se sabe cómo acabó el `ReloadConfig` de tras un *login*.
    pub(super) fn login_reload_ok(&self) {
        self.account.reload_after_login.set(false);
    }

    /// Desconectar: antes, la pregunta. Cancelar es lo de por defecto y lo que da cerrar.
    fn ask_disconnect(self: &Rc<Self>) {
        if self.account.busy.get() {
            return;
        }
        let dialog = adw::AlertDialog::new(
            Some("¿Desconectar la cuenta de Google?"),
            Some(
                "Dayana dejará de usar Calendar, Gmail y Drive con esta cuenta: se le quita el \
                 permiso en Google y se borra del PC. Para volver a usarlos habrá que conectarla \
                 de nuevo.",
            ),
        );
        dialog.add_responses(&[("cancel", "Cancelar"), ("disconnect", "Desconectar")]);
        dialog.set_response_appearance("disconnect", adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        let weak = Rc::downgrade(self);
        dialog.connect_response(None, move |_, response| {
            if response == "disconnect"
                && let Some(this) = weak.upgrade()
            {
                this.disconnect();
            }
        });
        dialog.present(Some(&self.root));
    }

    fn disconnect(&self) {
        if self.account.busy.get() {
            return;
        }
        let order = Order::DisconnectGoogle {
            epoch: self.account.epoch.get(),
        };
        if self.orders.send(order).is_err() {
            self.account_say("No se pudo hablar con Dayana.");
            return;
        }
        self.set_account_busy(true);
        self.account_say("Desconectando la cuenta de Google…");
    }

    /// Volvió `DisconnectGoogle`.
    pub(super) fn disconnected(&self, result: &zbus::Result<bool>) {
        self.set_account_busy(false);
        match result {
            Ok(erased) => {
                self.account_say("");
                self.toast(disconnect_outcome_text(*erased));
            }
            Err(e) => self.account_say(&account_error_text(e)),
        }
        self.request_accounts();
    }

    /// Un aviso de la ventana (`AdwToast`), o bajo la fila si Ajustes no está dentro de uno.
    fn toast(&self, message: &str) {
        let overlay = self
            .root
            .ancestor(adw::ToastOverlay::static_type())
            .and_downcast::<adw::ToastOverlay>();
        match overlay {
            // `AdwToast` interpreta markup por defecto (O-2).
            Some(overlay) => overlay.add_toast(
                adw::Toast::builder()
                    .title(message)
                    .use_markup(false)
                    .build(),
            ),
            None => self.account_say(message),
        }
    }
}
