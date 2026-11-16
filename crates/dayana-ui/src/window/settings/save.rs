//! Guardar Ajustes (F4-U08b, F4.6): los pasos de guardar y la respuesta de `ReloadConfig`.
//! Ningún mensaje lleva una clave: solo el número de fila y el proveedor.

use adw::prelude::*;
use dayana_common::config::{ConfigDraft, ProviderKind};
use dayana_common::secrets::{Secrets, SecretsError, save_key};
use dayana_ui::{
    RELOAD_CONFIRM, SaveStep, alerts_draft, apps_to_save, check_watch_repos, one_line,
    reload_outcome, run_steps, save_outcome, save_steps, strip_unsafe, with_notes as notes,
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

    /// Guarda en el orden de F4.6 con un solo plan (`save_steps`): comprobar los repositorios
    /// (RF-08.11) y las claves tecleadas (y que no haya dos del mismo proveedor), una escritura de
    /// `config.toml` con las 4 pestañas, cada clave, vaciar los campos guardados y un
    /// `ReloadConfig`. Si falla la escritura, nada más; si falla una clave, se siguen las demás y se
    /// pide igual (`run_steps`).
    // shortcut: save_config/save_key con fsync en el hilo de GTK (archivos < 1 KB); pasar a un hilo si da tirones en la G3.
    // shortcut: se guarda sobre lo leído al abrir, sin comprobar mtime; comprobarlo si otra herramienta edita config.toml a la vez.
    pub(super) fn save(self: &Rc<Self>) {
        let Some(paths) = self.paths.clone() else {
            self.say("No se sabe dónde guardar (falta HOME).");
            return;
        };
        let now = self.snapshot();
        let watch_repos = match check_watch_repos(&now.watch_repos) {
            Ok(repos) => repos,
            Err((row, why)) => {
                if let Some(repo) = row.and_then(|i| self.repos.borrow().get(i).cloned()) {
                    repo.entry.add_css_class("error");
                }
                return self.say(&why);
            }
        };
        // Con un `config.toml` ilegible y Avisos sin tocar, `None`: se intenta conservar lo que
        // `ConfigDraft` pueda salvar de su `[alerts]` (si no es TOML, nada; lo avisa la nota de
        // carga). Igual con `[apps]`, o R-65 las apaga todas.
        let alerts = alerts_draft(
            self.alerts_read.borrow().as_ref(),
            &self.loaded.borrow(),
            &now,
            watch_repos,
        );
        let apps_off = apps_to_save(self.apps_read.get(), now.apps_off);
        let rows = self.rows.borrow().clone();
        let typed: Vec<(ProviderKind, String)> = rows
            .iter()
            .map(|r| (r.kind(), r.key.text().to_string()))
            .collect();
        let plan: Vec<(ProviderKind, &str)> = typed.iter().map(|(k, t)| (*k, t.as_str())).collect();
        let steps = match save_steps(&plan, alerts, apps_off) {
            Ok(steps) => steps,
            Err(why) => return self.say(&why),
        };
        let mut voice = self.voice.borrow().clone();
        voice.stt = now.stt;
        let mut written = None;
        let mut pending = Vec::new();
        let mut reload = false;
        let failed = run_steps(&steps, |step| match step {
            SaveStep::WriteConfig { alerts, apps_off } => {
                let draft = ConfigDraft {
                    providers: &now.providers,
                    voice: &voice,
                    alerts: alerts.as_ref(),
                    apps_off: *apps_off,
                };
                let w = draft.save(&paths.config_file).map_err(|e| {
                    format!(
                        "No se guardó nada: {}",
                        one_line(&strip_unsafe(&e.to_string()))
                    )
                })?;
                written = Some(w);
                *self.voice.borrow_mut() = voice.clone();
                // Se releen `[alerts]` y `[apps]`: lo que salvó `ConfigDraft` aparece antes de que
                // nadie lo sustituya sin verlo; y ya no quedan filas vacías.
                pending.extend(self.reload_sections());
                *self.loaded.borrow_mut() = self.snapshot();
                Ok(())
            }
            SaveStep::SaveKey(i) => {
                let (kind, key) = &typed[*i];
                match save_key(&paths.secrets_file, *kind, key) {
                    Ok(w) => {
                        written = written.map(|written| written.and(w));
                        rows[*i].key.set_text("");
                        Ok(())
                    }
                    // `SaveKeyError` no lleva la clave; el campo se queda para reintentar.
                    Err(e) => Err(format!(
                        "proveedor {} ({}): {}",
                        i + 1,
                        kind.name(),
                        one_line(&strip_unsafe(&e.to_string()))
                    )),
                }
            }
            // Se pide al final, con el mensaje ya puesto: `reload_daemon` puede contestar con él.
            SaveStep::Reload => {
                reload = true;
                Ok(())
            }
        });
        let Some(written) = written else {
            // Sin `written`, falló la escritura (el primer paso) y `run_steps` paró ahí: su error
            // es el único. El texto fijo solo cubre un plan sin `WriteConfig`, que no se da.
            let why = failed.into_iter().next().map(|(_, why)| why);
            return self.say(&why.unwrap_or_else(|| "No se guardó nada.".to_owned()));
        };
        let keys: Vec<String> = failed.into_iter().map(|(_, why)| why).collect();
        if !keys.is_empty() {
            pending.push(format!(
                "La configuración se guardó, pero no estas claves: {}",
                keys.join("; ")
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
        if reload {
            self.reload_daemon();
        }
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
