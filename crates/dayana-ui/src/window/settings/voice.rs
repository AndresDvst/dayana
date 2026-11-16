//! Pestaña Voz de Ajustes (MB-05, ADR-42): de momento solo el Whisper de `[voice].stt`.

use adw::prelude::*;
use dayana_common::config::SttChoice;
use dayana_ui::{stt_provider, stt_warning};

use super::{Settings, combo, text};
use crate::warn;

/// Las opciones de `[voice].stt`, en el orden del desplegable.
const STT: [(SttChoice, &str); 4] = [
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

/// `(grupo, desplegable del Whisper, nota bajo él)`.
pub(super) fn widgets() -> (adw::PreferencesGroup, adw::ComboRow, gtk::Label) {
    let stt = combo(
        "Whisper (qué transcribe lo que dices)",
        &STT.map(|(_, l)| l),
        0,
    );
    let stt_note = text("", &["caption", "warning"]);
    stt_note.set_wrap(true);
    stt_note.set_margin_top(12);
    let group = adw::PreferencesGroup::new();
    group.add(&stt);
    group.add(&stt_note);
    (group, stt, stt_note)
}

impl Settings {
    pub(super) fn stt_choice(&self) -> SttChoice {
        let choice = usize::try_from(self.stt.selected())
            .ok()
            .and_then(|i| STT.get(i));
        choice.map_or_else(
            || {
                warn("Ajustes: el desplegable del Whisper no tiene elección; se toma el de serie");
                SttChoice::default()
            },
            |(c, _)| *c,
        )
    }

    pub(super) fn set_stt(&self, choice: SttChoice) {
        // `STT` tiene las 4 opciones de `SttChoice` y cabe en `u32`: no debería darse.
        let index = STT
            .iter()
            .position(|(c, _)| *c == choice)
            .and_then(|i| u32::try_from(i).ok());
        self.stt.set_selected(index.unwrap_or_else(|| {
            warn("Ajustes: el Whisper cargado no está en el desplegable; se muestra el primero");
            0
        }));
    }

    /// El aviso del Whisper y, si `secrets.toml` no se pudo leer, el porqué.
    pub(super) fn refresh_stt(&self) {
        let mut note = stt_provider(self.stt_choice())
            .and_then(|(kind, _)| stt_warning(self.stt_choice(), self.has_key(kind)))
            .unwrap_or_default();
        if let Some(keys) = self.keys_note() {
            if !note.is_empty() {
                note.push('\n');
            }
            note.push_str(&keys);
        }
        self.stt_note.set_text(&note);
        self.stt_note.set_visible(!note.is_empty());
    }
}
