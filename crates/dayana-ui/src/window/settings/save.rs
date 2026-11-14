//! Guardar Ajustes (F4-U08b, F4.6): los pasos de guardar y la respuesta de `ReloadConfig`.
//! Ningún mensaje lleva una clave: solo el número de fila y el proveedor.

use adw::prelude::*;
use dayana_common::config::{ProviderKind, save_config};
use dayana_common::secrets::{Secrets, SecretsError, save_key};
use dayana_ui::{one_line, plan_save, reload_outcome, save_outcome, strip_unsafe};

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

    /// Guarda en el orden de F4.6: comprobar las claves tecleadas (y que no haya dos del mismo
    /// proveedor), `config.toml`, cada clave, vaciar los campos guardados y pedir `ReloadConfig`.
    /// Si falla una clave, la configuración ya está escrita: se siguen las demás y se pide igual.
    // shortcut: save_config/save_key con fsync en el hilo de GTK (archivos < 1 KB); pasar a un hilo si da tirones en la G3.
    // shortcut: se guarda sobre lo leído al abrir, sin comprobar mtime; comprobarlo si otra herramienta edita config.toml a la vez.
    pub(super) fn save(&self) {
        let Some(paths) = self.paths.clone() else {
            self.say("No se sabe dónde guardar (falta HOME).");
            return;
        };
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
        let mut written = match save_config(&paths.config_file, &providers, &voice) {
            Ok(written) => written,
            Err(e) => {
                return self.say(&format!(
                    "No se guardó nada: {}",
                    one_line(&strip_unsafe(&e.to_string()))
                ));
            }
        };
        *self.voice.borrow_mut() = voice;
        *self.loaded.borrow_mut() = (providers, self.stt_choice());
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
        let mut pending = Vec::new();
        if !failed.is_empty() {
            pending.push(format!(
                "La configuración se guardó, pero no estas claves: {}",
                failed.join("; ")
            ));
        }
        pending.extend(save_outcome(written));
        self.say(&notes(
            "Guardado. Pidiendo a Dayana que lo aplique…",
            &pending,
        ));
        *self.pending.borrow_mut() = pending;
        self.load_keys();
        self.refresh();
        self.reload_daemon();
    }

    pub(super) fn reload_daemon(&self) {
        self.apply.set_visible(false);
        if self.orders.send(Order::Reload).is_err() {
            let pending = std::mem::take(&mut *self.pending.borrow_mut());
            self.say(&notes(
                "Guardado; no se pudo hablar con Dayana (el hilo de D-Bus terminó)",
                &pending,
            ));
        }
    }

    /// La respuesta de `ReloadConfig`, tal cual la dio el bus, con las notas del guardado.
    pub fn reloaded(&self, result: &zbus::Result<()>) {
        let outcome = reload_outcome(result);
        let pending = std::mem::take(&mut *self.pending.borrow_mut());
        self.say(&notes(&outcome.text, &pending));
        self.apply.set_visible(outcome.offer_apply);
    }
}

/// `first` y después cada nota, en frases separadas.
fn notes(first: &str, pending: &[String]) -> String {
    let mut text = first.to_owned();
    for note in pending {
        text.push_str(&format!(" {note}."));
    }
    text
}
