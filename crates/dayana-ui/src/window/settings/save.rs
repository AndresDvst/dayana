//! Guardar Ajustes (F4-U08b, F4.6): los pasos de guardar y la respuesta de `ReloadConfig`.
//! Ningún mensaje lleva una clave: solo el número de fila y el proveedor.

use adw::prelude::*;
use dayana_common::config::{ConfigDraft, ProviderKind};
use dayana_common::secrets::{Secrets, SecretsError, save_key};
use dayana_ui::{
    RELOAD_CONFIRM, alerts_to_save, check_watch_repos, one_line, plan_save, reload_outcome,
    save_outcome, strip_unsafe, with_notes as notes,
};
use gtk::glib;

use std::rc::Rc;

use super::super::dbus::Order;
use super::Settings;

impl Settings {
    /// Mira qué proveedores tienen clave en `secrets.toml`: se carga, se mira con `is_some()` y
    /// se suelta. Solo se guarda de quién hay clave, nunca la clave.
    pub(super) fn load_keys(&self) {
        let keys = match &self.paths {
            None => Err("falta HOME".to_owned()),
            Some(paths) => match Secrets::load(&paths.secrets_file) {
                Ok(secrets) => Ok(ProviderKind::ALL
                    .into_iter()
                    .filter(|kind| secrets.get(*kind).is_some())
                    .collect()),
                Err(SecretsError::Io { source, .. })
                    if source.kind() == std::io::ErrorKind::NotFound =>
                {
                    Ok(Vec::new())
                }
                // `SecretsError` no lleva valores del archivo.
                Err(e) => Err(one_line(&strip_unsafe(&e.to_string()))),
            },
        };
        *self.keys.borrow_mut() = keys;
    }

    /// Guarda en el orden de F4.6: comprobar los repositorios (RF-08.11) y las claves tecleadas (y
    /// que no haya dos del mismo proveedor), `config.toml`, cada clave, vaciar los campos
    /// guardados y pedir `ReloadConfig`.
    /// Si falla una clave, la configuración ya está escrita: se siguen las demás y se pide igual.
    // shortcut: save_config/save_key con fsync en el hilo de GTK (archivos < 1 KB); pasar a un hilo si da tirones en la G3.
    // shortcut: se guarda sobre lo leído al abrir, sin comprobar mtime; comprobarlo si otra herramienta edita config.toml a la vez.
    pub(super) fn save(self: &Rc<Self>) {
        let Some(paths) = self.paths.clone() else {
            self.say("No se sabe dónde guardar (falta HOME).");
            return;
        };
        let repo_texts = self.repo_texts();
        let watch_repos = match check_watch_repos(&repo_texts) {
            Ok(repos) => repos,
            Err((row, why)) => {
                if let Some(repo) = row.and_then(|i| self.repos.borrow().get(i).cloned()) {
                    repo.entry.add_css_class("error");
                }
                return self.say(&why);
            }
        };
        // Con un `config.toml` ilegible y los repositorios sin tocar, `None`: se intenta conservar
        // lo que `kept_alerts` pueda salvar de su `[alerts]` (si no es TOML, nada; lo avisa la nota
        // de carga).
        let alerts = alerts_to_save(
            self.alerts_read.borrow().as_ref(),
            &self.loaded.borrow().watch_repos,
            &repo_texts,
            watch_repos,
        );
        let rows = self.rows.borrow().clone();
        let typed: Vec<(ProviderKind, String)> = rows
            .iter()
            .map(|r| (r.kind(), r.key.text().to_string()))
            .collect();
        let plan: Vec<(ProviderKind, &str)> = typed.iter().map(|(k, t)| (*k, t.as_str())).collect();
        let to_write = match plan_save(&plan) {
            Ok(to_write) => to_write,
            Err(why) => return self.say(&why),
        };
        let providers = self.current();
        let mut voice = self.voice.borrow().clone();
        voice.stt = self.stt_choice();
        // `apps_off: None`: la ventana aún no edita `[apps]` (MB-05); así se conserva, o R-65 la rescata.
        let draft = ConfigDraft {
            providers: &providers,
            voice: &voice,
            alerts: alerts.as_ref(),
            apps_off: None,
        };
        let mut written = match draft.save(&paths.config_file) {
            Ok(written) => written,
            Err(e) => {
                return self.say(&format!(
                    "No se guardó nada: {}",
                    one_line(&strip_unsafe(&e.to_string()))
                ));
            }
        };
        *self.voice.borrow_mut() = voice;
        // Se releen los repositorios: con `None`, los que salvó `kept_alerts` aparecen antes de
        // que nadie los sustituya sin verlos; y ya no quedan filas vacías.
        let mut pending: Vec<String> = self.reload_repos().into_iter().collect();
        *self.loaded.borrow_mut() = self.snapshot();
        let mut failed = Vec::new();
        for i in to_write {
            let (kind, key) = &typed[i];
            match save_key(&paths.secrets_file, *kind, key) {
                Ok(w) => {
                    written = written.and(w);
                    rows[i].key.set_text("");
                }
                // `SaveKeyError` no lleva la clave; el campo se queda para reintentar.
                Err(e) => failed.push(format!(
                    "proveedor {} ({}): {}",
                    i + 1,
                    kind.name(),
                    one_line(&strip_unsafe(&e.to_string()))
                )),
            }
        }
        if !failed.is_empty() {
            pending.push(format!(
                "La configuración se guardó, pero no estas claves: {}",
                failed.join("; ")
            ));
        }
        pending.extend(save_outcome(written));
        self.load_keys();
        pending.extend(self.keys_note());
        self.say(&notes(
            "Guardado. Pidiendo a Dayana que lo aplique…",
            &pending,
        ));
        *self.pending.borrow_mut() = pending;
        self.refresh();
        self.reload_daemon();
    }

    pub(super) fn reload_daemon(&self) {
        self.apply.set_visible(false);
        // Una espera anterior ya no vale: la respuesta de esta petición decide.
        self.reload_wait.borrow_mut().cancel();
        if self.orders.send(Order::Reload).is_err() {
            let pending = std::mem::take(&mut *self.pending.borrow_mut());
            self.say(&notes(
                "Guardado; no se pudo hablar con Dayana (el hilo de D-Bus terminó)",
                &pending,
            ));
        }
    }

    /// La respuesta de `ReloadConfig`, tal cual la dio el bus, con las notas del guardado. Con `Ok`
    /// se espera a que vuelva el demonio (`daemon_up`) o a que venza [`RELOAD_CONFIRM`].
    pub(super) fn reloaded(self: &Rc<Self>, result: &zbus::Result<()>) {
        let outcome = reload_outcome(result);
        let pending = std::mem::take(&mut *self.pending.borrow_mut());
        self.say(&notes(&outcome.text, &pending));
        self.apply.set_visible(outcome.offer_apply);
        if result.is_err() {
            self.reload_wait.borrow_mut().cancel();
            return;
        }
        let round = self.reload_wait.borrow_mut().start(pending);
        let weak = Rc::downgrade(self);
        // Sin `SourceId` que quitar: si el demonio vuelve antes, la ronda ya no se espera.
        glib::timeout_add_local_once(RELOAD_CONFIRM, move || {
            if let Some(this) = weak.upgrade() {
                let text = this.reload_wait.borrow_mut().expired(round);
                if let Some(text) = text {
                    this.say(&text);
                }
            }
        });
    }

    /// Volvió el demonio (`Up`): si se esperaba tras un `ReloadConfig`, «Aplicado».
    pub fn daemon_up(&self) {
        let text = self.reload_wait.borrow_mut().up();
        if let Some(text) = text {
            self.say(&text);
        }
    }
}
