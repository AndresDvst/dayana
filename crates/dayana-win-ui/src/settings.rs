//! Los Ajustes de la ventana de Windows sin Slint (W-11b, RF-06.7): cargar, la foto de lo que se
//! ve y un solo Guardar. Las reglas son las de [`dayana_common::ui_settings`] y la conducta, la de
//! `dayana-ui/src/window/settings/`. `ui_settings.rs` solo pinta lo que se da aquí.
//!
//! Secretos: aquí no se guarda ninguna clave. De `secrets.bin` solo queda de quién hay una, y lo
//! tecleado llega a [`SettingsModel::save`] como préstamo y solo va a `save_key`.

use dayana_common::accent::Accent;
use dayana_common::config::{
    AlertsConfig, App, AppsOff, Config, ConfigDraft, ConfigError, DEFAULT_PIPER_VOICE,
    ProviderConfig, ProviderKind, SttChoice, VoiceConfig,
};
use dayana_common::fsutil::Written;
use dayana_common::island::IslandPosition;
use dayana_common::paths::Paths;
use dayana_common::ram::{read_ram, tope_note};
use dayana_common::secrets::{Secrets, SecretsError, save_key};
use dayana_common::ui_settings::{
    ACCENTS, AlertSwitches, SPEECH_DEFAULT, SaveStep, SettingsSnapshot, accent_choice,
    accent_index, accent_to_save, alerts_merge, apply_voice_tab, apps_merge, apps_to_show,
    check_watch_repos, clamp_threshold, island_position_at, island_position_to_save, key_subtitle,
    missing_model, run_steps, save_outcome, save_steps, scan_voices, sensitivity_shown,
    speech_to_save, stt_provider, stt_warning, threshold_to_save, with_notes,
};
use dayana_common::ui_text::{one_line, provider_label, strip_unsafe};
use dayana_common::ui_views::{RESTARTED_NOTE, RESTARTING_NOTE};

use crate::Focus;
use crate::pages::Confirm;

/// Lo primero que se dice tras un Guardar que no cambió nada que aplicar, o cuando no se pudo pedir
/// a Dayana que aplicara lo guardado.
pub const SAVED_NOTE: &str = "Guardado";

/// Lo primero que se dice si Dayana no pudo aplicar ya el acento ni la posición: lo guardado no promete
/// nada de ellos, porque quizá ni al reiniciar se apliquen (p. ej. si `config.toml` no se lee).
pub const NOT_APPLIED_NOTE: &str =
    "Guardado. No se pudo aplicar ya el acento ni la posición de la isla";

/// Lo que se dice mientras Dayana aplica el acento y la posición.
pub const APPLYING_NOTE: &str = "Guardado; aplicando el acento y la posición de la isla…";
/// Lo que se dice mientras Dayana decide si se reinicia para aplicar lo guardado (#117, T9).
pub const ASKING_RESTART_NOTE: &str = "Guardado; pidiendo a Dayana que se reinicie…";
/// Lo que se dice cuando Dayana confirma que los aplicó.
pub const APPLIED_NOTE: &str = "Guardado; el acento y la posición de la isla ya se aplicaron";

/// Lo que la pestaña promete y el demonio de Windows todavía no lee (`main_windows.rs`): se dice en
/// su sitio y los controles siguen guardando.
// shortcut: quitar cada nota (y su parte de `changes_without_effect`) cuando el demonio de Windows lea eso.
pub const ALERTS_IDLE_NOTE: &str = "Los avisos de batería y de disco lleno todavía no tienen \
     efecto en Windows; se guardan para cuando lleguen.";
pub const REPOS_IDLE_NOTE: &str = "La vigilancia de repositorios todavía no tiene efecto en \
     Windows; la lista se guarda para cuando llegue.";
/// Lo que añade Guardar si cambió algo de eso (sin punto: lo pone `with_notes`).
pub const IDLE_SAVED_NOTE: &str = "Los cambios en los avisos de batería y de disco y en los \
     repositorios todavía no tienen efecto en Windows, tampoco al reiniciar";

/// `true` si `now` cambia algo de lo que las notas de arriba dicen que no tiene efecto.
fn changes_without_effect(loaded: &SettingsSnapshot, now: &SettingsSnapshot) -> bool {
    let effective = SettingsSnapshot {
        alerts: AlertSwitches {
            speak: now.alerts.speak,
            ..loaded.alerts
        },
        watch_repos: loaded.watch_repos.clone(),
        ..now.clone()
    };
    effective != *now
}

/// Qué le pide un Guardar a Dayana (#117, T9): relee solo `[ui]` y lo aplica en caliente, o valida
/// todo y se reinicia.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReloadKind {
    /// Solo cambió `[ui]`: `Link::reload_ui`.
    Ui,
    /// Cambió algo más (o una clave): `Link::reload_config`.
    Config,
}

/// Un Guardar que cambió algo y espera que Dayana lo aplique.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PendingUi {
    /// Además cambió algo que no es de `[ui]`: hace falta reiniciar, no solo releer `[ui]`.
    restart_too: bool,
    notes: Vec<String>,
}

impl PendingUi {
    /// Este Guardar, con otro anterior aún sin contestar: lo que aquel dejó para el reinicio sigue ahí.
    #[must_use]
    pub fn after(mut self, older: Option<PendingUi>) -> PendingUi {
        self.restart_too |= older.is_some_and(|o| o.restart_too);
        self
    }

    /// Qué llamada hace falta: el reinicio ya aplica también el acento y la posición.
    #[must_use]
    pub fn kind(&self) -> ReloadKind {
        if self.restart_too {
            ReloadKind::Config
        } else {
            ReloadKind::Ui
        }
    }

    /// Lo que se dice mientras no llega la respuesta.
    fn waiting(&self) -> String {
        let head = match self.kind() {
            ReloadKind::Ui => APPLYING_NOTE,
            ReloadKind::Config => ASKING_RESTART_NOTE,
        };
        with_notes(head, &self.notes)
    }

    /// Si Dayana aceptó reiniciarse: desde ahí, la tubería se va a cerrar a propósito.
    #[must_use]
    pub fn restarts(&self, result: Result<(), &str>) -> bool {
        self.kind() == ReloadKind::Config && result.is_ok()
    }

    /// El mensaje según lo que contestó Dayana (o por qué no se le pudo pedir).
    #[must_use]
    pub fn finished(&self, result: Result<(), &str>) -> String {
        let head = match (self.kind(), result) {
            (ReloadKind::Config, Ok(())) => RESTARTING_NOTE.to_owned(),
            (ReloadKind::Ui, Ok(())) => format!("{APPLIED_NOTE}."),
            (ReloadKind::Config, Err(why)) => format!(
                "{SAVED_NOTE}. No se pudo reiniciar Dayana para aplicarlo: {}.",
                clean(&why)
            ),
            (ReloadKind::Ui, Err(why)) => format!("{NOT_APPLIED_NOTE}: {}.", clean(&why)),
        };
        with_notes(&head, &self.notes)
    }
}

/// Lo que dice la ventana cuando la tubería se cierra: durante un reinicio pedido no es un error, y como
/// esta ventana no puede reconectar con el demonio nuevo (ADR-65), se avisa al momento y sin reintentos.
#[must_use]
pub fn closed_note(restarting: bool, error: &crate::LinkError) -> String {
    if restarting {
        RESTARTED_NOTE.to_owned()
    } else {
        error.to_string()
    }
}

/// Las apps que existen en Windows, en el orden de `DISPLAY_ORDER`. Las demás no se muestran y se
/// conservan como estén al guardar.
// shortcut: «Abrir y cerrar apps» entra con #123, Meet con W-12a, y Google cuando exista en Windows.
pub const WINDOWS_APPS: [App; 7] = [
    App::Music,
    App::Screen,
    App::WifiBluetooth,
    App::Terminal,
    App::ClaudeCode,
    App::Github,
    App::Gitlab,
];

/// Las opciones de `[voice].stt`, en el orden del desplegable.
pub const STT_OPTIONS: [(SttChoice, &str); 4] = [
    (SttChoice::Groq, "Groq (remoto, con el local de respaldo)"),
    (SttChoice::Local, "Local (en el PC)"),
    (
        SttChoice::Nvidia,
        "Nvidia (remoto, con el local de respaldo)",
    ),
    (
        SttChoice::OpenRouter,
        "OpenRouter (remoto, con el local de respaldo)",
    ),
];

/// Lo que hay en la pantalla, tal cual lo da la vista. Sin claves.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Screen {
    pub providers: Vec<ProviderConfig>,
    pub stt: SttChoice,
    pub piper_voice: String,
    /// Velocidad, expresividad y variación como las enseñan los controles.
    pub speech: (f64, f64, f64),
    /// La sensibilidad (1 − umbral).
    pub sensitivity: f64,
    pub watch_repos: Vec<String>,
    /// Todas las apps apagadas, también las que no se muestran.
    pub apps_off: AppsOff,
    pub alerts: AlertSwitches,
    pub island_position: IslandPosition,
    pub accent: Accent,
}

/// Lo que se pinta tras cargar o guardar.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Shown {
    pub screen: Screen,
    /// Las voces del desplegable, en su orden, y sus rótulos.
    pub voices: Vec<String>,
    pub voice_labels: Vec<String>,
    /// `false` si `[alerts]` y `[apps]` no se pudieron leer: las dos secciones avisan.
    pub sections_read: bool,
}

/// El resultado de un Guardar.
#[derive(Debug)]
pub struct SaveReport {
    pub message: String,
    /// Las filas cuya clave se guardó: su campo se vacía. Las que fallan se quedan.
    pub saved_keys: Vec<usize>,
    /// `Some` si `config.toml` se escribió: con qué volver a pintar.
    pub shown: Option<Shown>,
    /// `Some` si cambió el acento o la posición: hay que pedir a Dayana que los aplique.
    pub reload: Option<PendingUi>,
}

impl SaveReport {
    fn refused(message: String) -> SaveReport {
        SaveReport {
            message,
            saved_keys: Vec::new(),
            shown: None,
            reload: None,
        }
    }
}

/// Lo leído de `config.toml`. `sections` es `None` si existe pero no se pudo leer.
struct ReadConfig {
    providers: Vec<ProviderConfig>,
    voice: VoiceConfig,
    sections: Option<(AlertsConfig, AppsOff)>,
    island_position: IslandPosition,
    accent: Accent,
    note: String,
}

/// El estado de la pestaña: lo cargado y de quién hay clave.
pub struct SettingsModel {
    paths: Option<Paths>,
    /// `false` hasta la primera carga: no hay nada sin guardar.
    ready: bool,
    loaded: SettingsSnapshot,
    voice: VoiceConfig,
    /// Las voces del desplegable, en su orden.
    voices: Vec<String>,
    sections_read: bool,
    /// De quién hay clave en `secrets.bin`, o por qué no se pudo leer.
    keys: Result<Vec<ProviderKind>, String>,
}

impl SettingsModel {
    /// Sin leer nada hasta [`Self::load`]. `None`: Windows no dio las carpetas.
    pub fn new(paths: Option<Paths>) -> SettingsModel {
        SettingsModel {
            paths,
            ready: false,
            // Falla cerrado: antes de cargar, ninguna app oculta cuenta como encendida.
            loaded: SettingsSnapshot {
                apps_off: AppsOff::ALL,
                ..SettingsSnapshot::default()
            },
            voice: VoiceConfig::default(),
            voices: Vec::new(),
            sections_read: false,
            keys: Ok(Vec::new()),
        }
    }

    /// Lee `config.toml`, las voces instaladas y de quién hay clave. Da lo que se pinta y el mensaje.
    pub fn load(&mut self) -> (Shown, String) {
        let read = read_config(self.paths.as_ref());
        self.sections_read = read.sections.is_some();
        let (alerts, apps_off) = read.sections.unzip();
        self.voice = read.voice;
        let mut providers = read.providers;
        if providers.is_empty() {
            providers.push(blank_provider());
        }
        let (shown, voice_notes) = self.shown(Screen {
            providers,
            watch_repos: alerts.as_ref().map(repo_texts).unwrap_or_default(),
            apps_off: apps_to_show(apps_off).shown,
            alerts: alerts.as_ref().map(AlertSwitches::from).unwrap_or_default(),
            island_position: read.island_position,
            accent: read.accent,
            ..Screen::default()
        });
        self.mark_loaded(&shown.screen);
        // Un umbral llevado a su rango cuenta como cambio: hay algo por guardar.
        self.loaded.wake_threshold = self.voice.wake_threshold();
        self.load_keys();
        let message: Vec<String> = [Some(read.note)]
            .into_iter()
            .chain(voice_notes.into_iter().map(Some))
            .chain([self.keys_note()])
            .flatten()
            .filter(|m| !m.is_empty())
            .collect();
        (shown, message.join("\n"))
    }

    /// Completa `rest` con la pestaña Voz de la `[voice]` cargada. Da también sus avisos.
    fn shown(&mut self, rest: Screen) -> (Shown, Vec<String>) {
        let scan = self
            .paths
            .as_ref()
            .map(|p| scan_voices(&p.models_dir))
            .unwrap_or_default();
        let mut notes: Vec<String> = scan.note().into_iter().collect();
        let configured = self.voice.piper_voice();
        // shortcut: Piper en Windows solo carga la voz fijada (`verified::PINNED`, que es la de serie);
        // ofrecer más cuando se fijen otras voces.
        let mut voices: Vec<String> = scan
            .voices
            .into_iter()
            .filter(|v| v == DEFAULT_PIPER_VOICE)
            .collect();
        let mut voice_labels = voices.clone();
        // La configurada sale aunque no se pueda usar, para no perderla al guardar.
        if !voices.iter().any(|v| v == configured) {
            voices.push(configured.to_owned());
            voice_labels.push(if configured == DEFAULT_PIPER_VOICE {
                format!("{configured} (no instalada)")
            } else {
                format!("{configured} (no disponible en Windows)")
            });
        }
        let (threshold, clamp_note) = clamp_threshold(self.voice.wake_threshold());
        notes.extend(clamp_note);
        let (length, noise, noise_w) = SPEECH_DEFAULT;
        let screen = Screen {
            stt: self.voice.stt,
            piper_voice: configured.to_owned(),
            speech: (
                self.voice.length_scale().map_or(length, f64::from),
                self.voice.noise_scale().map_or(noise, f64::from),
                self.voice.noise_w().map_or(noise_w, f64::from),
            ),
            sensitivity: sensitivity_shown(threshold),
            ..rest
        };
        self.voices.clone_from(&voices);
        let shown = Shown {
            screen,
            voices,
            voice_labels,
            sections_read: self.sections_read,
        };
        (shown, notes)
    }

    /// Lo que se guardaría de `screen`: lo que no se tocó en la voz queda como se leyó.
    fn snapshot(&self, screen: &Screen) -> SettingsSnapshot {
        let v = &self.voice;
        let (length_scale, noise_scale, noise_w) = speech_to_save(
            (v.length_scale(), v.noise_scale(), v.noise_w()),
            screen.speech,
        );
        let (threshold, _) = clamp_threshold(v.wake_threshold());
        SettingsSnapshot {
            providers: screen.providers.clone(),
            stt: screen.stt,
            watch_repos: screen.watch_repos.clone(),
            apps_off: screen.apps_off,
            alerts: screen.alerts,
            piper_voice: screen.piper_voice.clone(),
            length_scale,
            noise_scale,
            noise_w,
            wake_threshold: threshold_to_save(threshold, screen.sensitivity),
            island_position: screen.island_position,
            accent: screen.accent,
        }
    }

    fn mark_loaded(&mut self, screen: &Screen) {
        self.loaded = self.snapshot(screen);
        self.ready = true;
    }

    /// `true` si hay cambios sin guardar o una clave tecleada.
    pub fn has_unsaved(&self, screen: &Screen, key_typed: bool) -> bool {
        self.ready && self.loaded.has_unsaved(&self.snapshot(screen), key_typed)
    }

    fn load_keys(&mut self) {
        self.keys = match &self.paths {
            None => Err("faltan las carpetas de Windows".to_owned()),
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
                Err(e) => Err(clean(&e)),
            },
        };
    }

    /// `Some(si tiene clave)`, o `None` si `secrets.bin` no se pudo leer.
    fn has_key(&self, kind: ProviderKind) -> Option<bool> {
        match &self.keys {
            Ok(kinds) => Some(kinds.contains(&kind)),
            Err(_) => None,
        }
    }

    fn keys_note(&self) -> Option<String> {
        let why = self.keys.as_ref().err()?;
        Some(format!("No se pudieron leer las claves guardadas: {why}"))
    }

    /// El rótulo del campo de la clave: solo si hay una, nunca cuál.
    pub fn key_label(&self, kind: ProviderKind) -> String {
        format!("Clave de API · {}", key_subtitle(self.has_key(kind)))
    }

    /// El aviso bajo el Whisper elegido; vacío si no hay.
    pub fn stt_note(&self, choice: SttChoice) -> String {
        let warning =
            stt_provider(choice).and_then(|(kind, _)| stt_warning(choice, self.has_key(kind)));
        let notes: Vec<String> = [warning, self.keys_note()].into_iter().flatten().collect();
        notes.join("\n")
    }

    /// Las apps apagadas con los interruptores `allowed` (en el orden de [`WINDOWS_APPS`]) y las
    /// que no se muestran como se cargaron.
    pub fn apps_off(&self, allowed: &[bool]) -> AppsOff {
        App::ALL
            .into_iter()
            .filter(|app| {
                let shown = WINDOWS_APPS.iter().position(|a| a == app);
                match shown.and_then(|i| allowed.get(i)) {
                    Some(on) => !on,
                    None => self.loaded.apps_off.is_off(*app),
                }
            })
            .fold(AppsOff::default(), AppsOff::with)
    }

    /// El acento de la fila `index`; sin elección válida (la personalizada, un índice de más o -1),
    /// el cargado: no se escribe nada que nadie eligió.
    pub fn accent_from_index(&self, index: i32) -> Accent {
        match u32::try_from(index) {
            Ok(i) => accent_choice(i, self.loaded.accent),
            Err(_) => self.loaded.accent,
        }
    }

    /// La posición de la fila `index`; fuera de las cuatro, la cargada.
    pub fn island_from_index(&self, index: i32) -> IslandPosition {
        match u32::try_from(index).map(island_position_at) {
            Ok(Some(position)) => position,
            _ => {
                crate::diag!("Ajustes: la posición de la isla no tiene elección; queda la cargada");
                self.loaded.island_position
            }
        }
    }

    /// La voz de la fila `index`; sin elección, la cargada.
    pub fn voice_from_index(&self, index: i32) -> String {
        match usize::try_from(index).map(|i| self.voices.get(i)) {
            Ok(Some(voice)) => voice.clone(),
            _ => self.voice.piper_voice().to_owned(),
        }
    }

    /// El Whisper de la fila `index`; sin elección, el cargado.
    pub fn stt_from_index(&self, index: i32) -> SttChoice {
        match usize::try_from(index).map(|i| STT_OPTIONS.get(i)) {
            Ok(Some((choice, _))) => *choice,
            _ => {
                crate::diag!("Ajustes: el Whisper no tiene elección; queda el cargado");
                self.loaded.stt
            }
        }
    }

    /// Un solo Guardar, en el orden de GTK (`save_steps` / `run_steps`): comprobar repositorios,
    /// modelos y claves tecleadas, releer y unir, escribir `config.toml` (privado) y cada clave
    /// (`keys`, una por fila; vacía = sin cambios). Si algo no vale, no se escribe nada.
    pub fn save(&mut self, screen: &Screen, keys: &[&str]) -> SaveReport {
        let Some(paths) = self.paths.clone() else {
            return SaveReport::refused(
                "No se sabe dónde guardar (faltan las carpetas de Windows).".to_owned(),
            );
        };
        let now = self.snapshot(screen);
        let watch_repos = match check_watch_repos(&now.watch_repos) {
            Ok(repos) => repos,
            Err((_, why)) => return SaveReport::refused(why),
        };
        let models: Vec<&str> = now.providers.iter().map(|p| p.model.as_str()).collect();
        if let Some((_, why)) = missing_model(&models) {
            return SaveReport::refused(why);
        }
        // Qué se puede aplicar ya (`[ui]`) y si, además, queda algo para el reinicio.
        let ui_changed = accent_to_save(&self.loaded, &now).is_some()
            || island_position_to_save(&self.loaded, &now).is_some();
        let without_ui = SettingsSnapshot {
            island_position: now.island_position,
            accent: now.accent,
            ..self.loaded.clone()
        };
        // Justo antes de escribir se relee: solo lo que el usuario cambió va encima.
        let read = read_config(Some(&paths));
        // Un `config.toml` ilegible (al cargar o ahora) se sustituye entero: no es solo `[ui]`.
        let restart_too = without_ui != now
            || keys.iter().any(|key| !key.is_empty())
            || !self.sections_read
            || read.sections.is_none();
        // Si no se pudo releer, `read.voice` es la de serie: la base es la cargada.
        let fresh_voice = read.sections.is_some().then_some(read.voice);
        let alerts = alerts_merge(
            read.sections.as_ref().map(|(a, _)| a),
            &self.loaded,
            &now,
            watch_repos,
        );
        let apps_off = apps_merge(
            read.sections.map(|(_, apps)| apps),
            self.loaded.apps_off,
            now.apps_off,
            self.sections_read,
        );
        let typed: Vec<(ProviderKind, &str)> = now
            .providers
            .iter()
            .enumerate()
            .map(|(i, p)| (p.kind, keys.get(i).copied().unwrap_or_default()))
            .collect();
        let plan = match save_steps(&typed, alerts, apps_off) {
            Ok(plan) => plan,
            Err(why) => return SaveReport::refused(why),
        };
        let voice = match apply_voice_tab(fresh_voice, &self.voice, &self.loaded, &now) {
            Ok(voice) => voice,
            Err(field) => {
                crate::diag!("Ajustes: no se guarda, {field}");
                return SaveReport::refused(format!("No se guardó nada: {field} (pestaña Voz)."));
            }
        };
        // `and` con esto no cambia nada: es su neutro.
        let mut written = Written {
            dir_synced: true,
            unreadable: false,
            tmp_left: false,
        };
        let mut saved_keys = Vec::new();
        let failed: Vec<(SaveStep, String)> = run_steps(&plan, |step| match step {
            SaveStep::WriteConfig => {
                let draft = ConfigDraft {
                    providers: &now.providers,
                    voice: &voice,
                    alerts: plan.alerts.as_ref(),
                    apps_off: plan.apps_off,
                    island_position: island_position_to_save(&self.loaded, &now),
                    accent: accent_to_save(&self.loaded, &now),
                    ram_total_mb: None,
                };
                let w = draft
                    .save(&paths.config_file)
                    .map_err(|e| format!("No se guardó nada: {}", clean(&e)))?;
                written = written.and(w);
                Ok(())
            }
            // El error solo lleva la fila y el proveedor: `SaveKeyError` no lleva la clave.
            SaveStep::SaveKey(i) => {
                let (kind, key) = typed[i];
                let w = save_key(&paths.secrets_file, kind, key).map_err(|e| {
                    format!(
                        "proveedor {} ({}): {}",
                        i + 1,
                        provider_label(kind.name()),
                        clean(&e)
                    )
                })?;
                written = written.and(w);
                saved_keys.push(i);
                Ok(())
            }
            // Aquí no hay tubería: el acento y la posición se piden después (`SaveReport::reload`) y lo
            // demás se aplica al reiniciar.
            SaveStep::Reload => Ok(()),
        });
        if let Some((_, why)) = failed.iter().find(|(s, _)| *s == SaveStep::WriteConfig) {
            return SaveReport::refused(why.clone());
        }
        let mut notes = Vec::new();
        if changes_without_effect(&self.loaded, &now) {
            notes.push(IDLE_SAVED_NOTE.to_owned());
        }
        let failed: Vec<String> = failed.into_iter().map(|(_, why)| why).collect();
        if !failed.is_empty() {
            notes.push(format!(
                "La configuración se guardó, pero no estas claves: {}",
                failed.join("; ")
            ));
        }
        notes.extend(save_outcome(written));

        // Lo guardado, releído: lo que otro cambió y aquí no se tocó también se ve.
        self.voice = voice;
        let reread = read_config(Some(&paths));
        self.sections_read = reread.sections.is_some();
        let rest = match reread.sections {
            Some((alerts, apps_off)) => Screen {
                providers: now.providers,
                watch_repos: repo_texts(&alerts),
                apps_off,
                alerts: AlertSwitches::from(&alerts),
                island_position: reread.island_position,
                accent: reread.accent,
                ..Screen::default()
            },
            None => {
                // `with_notes` pone el punto final.
                notes.push(reread.note.trim_end_matches('.').to_owned());
                Screen {
                    providers: now.providers,
                    watch_repos: now.watch_repos,
                    apps_off: AppsOff::ALL,
                    alerts: now.alerts,
                    island_position: now.island_position,
                    accent: now.accent,
                    ..Screen::default()
                }
            }
        };
        let (shown, voice_notes) = self.shown(rest);
        notes.extend(
            voice_notes
                .iter()
                .map(|n| n.trim_end_matches('.').to_owned()),
        );
        self.mark_loaded(&shown.screen);
        self.load_keys();
        notes.extend(self.keys_note());
        let (message, reload) = if ui_changed || restart_too {
            let pending = PendingUi { restart_too, notes };
            (pending.waiting(), Some(pending))
        } else {
            (with_notes(&format!("{SAVED_NOTE}."), &notes), None)
        };
        SaveReport {
            message,
            saved_keys,
            shown: Some(shown),
            reload,
        }
    }
}

/// Lo de `config.toml`, o nada y el porqué si no se puede leer.
fn read_config(paths: Option<&Paths>) -> ReadConfig {
    let empty = |sections, note: String| ReadConfig {
        providers: Vec::new(),
        voice: VoiceConfig::default(),
        sections,
        island_position: IslandPosition::default(),
        accent: Accent::default(),
        note,
    };
    let Some(paths) = paths else {
        let note = "No se sabe dónde está la configuración (faltan las carpetas de Windows).";
        return empty(None, note.to_owned());
    };
    match Config::load(&paths.config_file) {
        Ok(config) => ReadConfig {
            providers: config.providers().to_vec(),
            voice: config.voice().clone(),
            sections: Some((config.alerts().clone(), config.apps_off())),
            island_position: config.island_position(),
            accent: config.accent(),
            note: ram_note(config.ram().tope_mb),
        },
        Err(ConfigError::Io { source, .. }) if source.kind() == std::io::ErrorKind::NotFound => {
            let note = "Todavía no hay config.toml: se creará al guardar.".to_owned();
            empty(Some((AlertsConfig::default(), AppsOff::default())), note)
        }
        // `ConfigError` no lleva valores del archivo (solo la línea).
        Err(e) => empty(
            None,
            format!(
                "No se pudo leer config.toml ({}). Si guardas, se sustituirá por lo de esta página \
                 y las apps quedarán apagadas salvo las que enciendas en Apps (la posición de la isla y el acento se \
                 conservan si no los cambias); el archivo de ahora se copia antes a config.toml.ilegible.",
                clean(&e)
            ),
        ),
    }
}

/// El aviso de un `[ram] tope_mb` que no cabe en este equipo (W-13a); vacío si vale.
fn ram_note(tope_mb: u64) -> String {
    match read_ram() {
        Ok(ram) => tope_note(tope_mb, ram.total_mb)
            .unwrap_or_default()
            .to_owned(),
        Err(e) => {
            crate::diag!("Ajustes: no se pudo leer la RAM; no se comprueba tope_mb ({e})");
            String::new()
        }
    }
}

/// El texto de un error en una línea y sin caracteres invisibles.
fn clean(e: &dyn std::fmt::Display) -> String {
    one_line(&strip_unsafe(&e.to_string()))
}

fn repo_texts(alerts: &AlertsConfig) -> Vec<String> {
    alerts.watch_repos.iter().map(ToString::to_string).collect()
}

/// El tipo de la fila `index` del desplegable (el orden de `ProviderKind::ALL`); sin elección,
/// `current`.
pub fn kind_from_index(index: i32, current: ProviderKind) -> ProviderKind {
    match usize::try_from(index).map(|i| ProviderKind::ALL.get(i)) {
        Ok(Some(kind)) => *kind,
        _ => {
            crate::diag!("Ajustes: el tipo de un proveedor no tiene elección; queda el que tenía");
            current
        }
    }
}

/// La fila de [`kind_from_index`]; `kind` siempre está en `ProviderKind::ALL`.
pub fn kind_index(kind: ProviderKind) -> i32 {
    let index = ProviderKind::ALL.iter().position(|k| *k == kind);
    i32::try_from(index.unwrap_or_default()).unwrap_or_default()
}

/// La fila de un proveedor nuevo.
pub fn blank_provider() -> ProviderConfig {
    row_config(ProviderKind::ALL[0], "", false, "", "")
}

/// Lo que pide una fila; `project` y `location` solo para Vertex.
pub fn row_config(
    kind: ProviderKind,
    model: &str,
    images: bool,
    project: &str,
    location: &str,
) -> ProviderConfig {
    let field = |text: &str| (kind == ProviderKind::Vertex).then(|| text.to_owned());
    ProviderConfig {
        kind,
        model: model.to_owned(),
        images,
        project: field(project),
        location: field(location),
    }
}

/// Las filas del desplegable del acento: las fijas y, si el del archivo no es ninguna, la suya.
pub fn accent_labels(accent: Accent) -> Vec<String> {
    let mut labels: Vec<String> = ACCENTS.iter().map(|(_, l)| (*l).to_owned()).collect();
    if accent_index(accent).is_none() {
        // Con una fila propia: sin elección, el desplegable de Slint saltaría a la primera.
        labels.push(format!("Personalizado ({})", accent.as_config_str()));
    }
    labels
}

/// La fila de `accent` en [`accent_labels`].
pub fn accent_to_index(accent: Accent) -> i32 {
    let index = ACCENTS.iter().position(|(a, _)| *a == accent);
    // Como mucho 6: cabe siempre. `i32::MAX` tampoco sería una elección.
    i32::try_from(index.unwrap_or(ACCENTS.len())).unwrap_or(i32::MAX)
}

/// La pregunta antes de cerrar con cambios sin guardar, como la de GTK. El foco, en «Cancelar».
pub const DISCARD_QUESTION: Confirm = Confirm {
    title: "¿Descartar los cambios?",
    body: "Hay cambios sin guardar en Notas o en Ajustes; se perderán.",
    cancel: "Cancelar",
    accept: "Descartar",
    focus: Focus::Cancel,
};
