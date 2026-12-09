//! Guardar Ajustes (F4-U08b, F4.6): los pasos de guardar y la respuesta de `ReloadConfig`.
//! Ningún mensaje lleva una clave: solo el número de fila y el proveedor.

use adw::prelude::*;
use dayana_common::config::{ConfigDraft, ProviderKind, VoiceConfig};
use dayana_common::fsutil::Written;
use dayana_common::paths::Paths;
use dayana_common::secrets::{Secrets, SecretsError, save_key};
use dayana_ui::{
    RELOAD_CONFIRM, SavePlan, SaveStep, alerts_merge, apply_voice_tab, apps_merge,
    check_watch_repos, missing_model, one_line, provider_label, reload_outcome, run_steps,
    save_outcome, save_steps, strip_unsafe, with_notes as notes,
};
use gtk::glib;

use std::rc::Rc;

use super::super::dbus::Order;
use super::Settings;
use crate::warn;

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
    /// `config.toml` con las 4 pestañas (la voz y sus parámetros incluidos, MB-06), cada clave,
    /// vaciar los campos guardados y un `ReloadConfig`. Si falla la escritura, nada más; si falla
    /// una clave, se siguen las demás y se pide igual (`run_steps`).
    // shortcut: save_config/save_key con fsync en el hilo de GTK (archivos < 1 KB); pasar a un hilo si da tirones en la G3.
    // shortcut: los proveedores se guardan sobre lo leído al abrir ([voice], [alerts] y [apps] se releen justo antes de escribir); releerlos también si otra herramienta edita config.toml a la vez.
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
        // Justo antes de escribir se relee: solo lo que el usuario cambió va encima, y lo que otro
        // cambió en el archivo mientras tanto se queda (SEC M1 de la G2 de MB-05; `[voice]`, R 2
        // de la G2 de MB-06).
        let read = self.read_config();
        // Si no se pudo releer, `read.voice` es la de serie: la base es la de pantalla.
        let fresh_voice = read.sections.is_some().then_some(read.voice);
        let fresh = read.sections;
        let loaded = self.loaded.borrow().clone();
        let alerts = alerts_merge(fresh.as_ref().map(|(a, _)| a), &loaded, &now, watch_repos);
        let apps_off = apps_merge(
            fresh.map(|(_, apps)| apps),
            loaded.apps_off,
            now.apps_off,
            self.sections_read.get(),
        );
        let rows = self.rows.borrow().clone();
        let models: Vec<String> = rows.iter().map(|r| r.model.text().to_string()).collect();
        let models: Vec<&str> = models.iter().map(String::as_str).collect();
        if let Some((i, why)) = missing_model(&models) {
            rows[i].model.add_css_class("error");
            return self.say(&why);
        }
        let typed: Vec<(ProviderKind, String)> = rows
            .iter()
            .map(|r| (r.kind(), r.key.text().to_string()))
            .collect();
        let keys: Vec<(ProviderKind, &str)> = typed.iter().map(|(k, t)| (*k, t.as_str())).collect();
        let plan = match save_steps(&keys, alerts, apps_off) {
            Ok(plan) => plan,
            Err(why) => return self.say(&why),
        };
        // La pestaña Voz entra en la misma escritura; un valor no válido no guarda nada (MB-06).
        let voice = match apply_voice_tab(fresh_voice, &self.voice.borrow(), &loaded, &now) {
            Ok(voice) => voice,
            Err(field) => {
                warn(&format!("Ajustes: no se guarda, {field}"));
                return self.say(&format!("No se guardó nada: {field} (pestaña Voz)."));
            }
        };
        // `and` con esto no cambia nada: es su neutro.
        let mut written = Written {
            dir_synced: true,
            unreadable: false,
            tmp_left: false,
        };
        let mut pending = Vec::new();
        let mut reload = false;
        let failed: Vec<(SaveStep, String)> = run_steps(&plan, |step| match step {
            SaveStep::WriteConfig => {
                let (w, note) = self.write_config(&paths, &now, &voice, &plan)?;
                written = written.and(w);
                pending.extend(note);
                Ok(())
            }
            SaveStep::SaveKey(i) => {
                let (kind, key) = &typed[i];
                written = written.and(save_one_key(&paths, i, *kind, key)?);
                rows[i].key.set_text("");
                Ok(())
            }
            // Se pide al final, con el mensaje ya puesto: `reload_daemon` puede contestar con él.
            SaveStep::Reload => {
                reload = true;
                Ok(())
            }
        });
        if let Some((_, why)) = failed.iter().find(|(s, _)| *s == SaveStep::WriteConfig) {
            return self.say(why);
        }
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

    /// La escritura de `config.toml` y, si fue bien, volver a mostrar la voz guardada y releer
    /// Avisos y Apps: lo que salvó `ConfigDraft` aparece antes de que nadie lo sustituya sin verlo,
    /// y ya no quedan filas vacías. Da lo escrito y las notas de la pestaña Voz y de una relectura
    /// fallida.
    fn write_config(
        self: &Rc<Self>,
        paths: &Paths,
        now: &dayana_ui::SettingsSnapshot,
        voice: &VoiceConfig,
        plan: &SavePlan,
    ) -> Result<(Written, Vec<String>), String> {
        let draft = ConfigDraft {
            providers: &now.providers,
            voice,
            alerts: plan.alerts.as_ref(),
            apps_off: plan.apps_off,
            island_position: dayana_ui::island_position_to_save(&self.loaded.borrow(), now),
            accent: dayana_ui::accent_to_save(&self.loaded.borrow(), now),
            ram_total_mb: None,
        };
        let written = draft.save(&paths.config_file).map_err(|e| {
            format!(
                "No se guardó nada: {}",
                one_line(&strip_unsafe(&e.to_string()))
            )
        })?;
        *self.voice.borrow_mut() = voice.clone();
        // Lo guardado, tal cual: lo que otro cambió en `[voice]` y aquí no se tocó también se ve.
        let voice_note = self.set_voice(voice);
        let note = self.reload_sections();
        let mut loaded = self.snapshot();
        // Como al abrir: un umbral del archivo fuera de rango sigue pendiente de guardar.
        loaded.wake_threshold = voice.wake_threshold();
        *self.loaded.borrow_mut() = loaded;
        // `with_notes` pone el punto final de cada nota.
        let voice_notes = voice_note.into_iter().flat_map(|n| {
            n.lines()
                .map(|l| l.trim_end_matches('.').to_owned())
                .collect::<Vec<_>>()
        });
        Ok((written, voice_notes.chain(note).collect()))
    }

    pub(super) fn reload_daemon(&self) {
        self.apply.set_visible(false);
        // Una espera anterior ya no vale: la respuesta de esta petición decide.
        self.reload_wait.borrow_mut().cancel();
        if self.orders.send(Order::Reload).is_err() {
            self.login_reload_failed(false);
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
            self.login_reload_failed(outcome.offer_apply);
            self.reload_wait.borrow_mut().cancel();
            return;
        }
        self.login_reload_ok();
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

    /// Volvió el demonio (`Up`) con la época `epoch`: si se esperaba tras un `ReloadConfig`,
    /// «Aplicado»; y se relee el estado de la cuenta de Google con ese demonio.
    pub fn daemon_up(&self, epoch: u64) {
        self.account_epoch(epoch);
        let text = self.reload_wait.borrow_mut().up();
        if let Some(text) = text {
            self.say(&text);
        }
    }
}

/// Guarda la clave de la fila `i`. El error solo lleva la fila y el proveedor: `SaveKeyError` no
/// lleva la clave, y el campo se queda para reintentar.
fn save_one_key(paths: &Paths, i: usize, kind: ProviderKind, key: &str) -> Result<Written, String> {
    save_key(&paths.secrets_file, kind, key).map_err(|e| {
        format!(
            "proveedor {} ({}): {}",
            i + 1,
            provider_label(kind.name()),
            one_line(&strip_unsafe(&e.to_string()))
        )
    })
}
