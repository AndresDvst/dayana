//! Pestaña Voz de Ajustes (MB-05, MB-06, ADR-42, RF-06.7): el Whisper de `[voice].stt`, la voz
//! de Piper (de las instaladas), su velocidad, expresividad y variación, y el umbral de «Dayana».

use std::cell::RefCell;

use adw::prelude::*;
use dayana_common::config::{SttChoice, VoiceConfig, WAKE_THRESHOLD_RANGE};
use dayana_ui::{
    LENGTH_SPIN, NOISE_SPIN, NOISE_W_SPIN, SPEECH_DEFAULT, Spin, THRESHOLD_SPIN,
    WAKE_THRESHOLD_DEFAULT, installed_voices, speech_to_save, stt_provider, stt_warning,
    threshold_to_save,
};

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

/// La voz de Piper y sus parámetros, y el umbral de «Dayana».
pub(super) struct Piper {
    voice: adw::ComboRow,
    /// Los nombres del desplegable `voice`, en su orden (sin «(no instalada)»).
    voices: RefCell<Vec<String>>,
    length: adw::SpinRow,
    noise: adw::SpinRow,
    noise_w: adw::SpinRow,
    threshold: adw::SpinRow,
}

/// `(pestaña, desplegable del Whisper, nota bajo él, voz y parámetros)`.
pub(super) fn widgets() -> (gtk::Box, adw::ComboRow, gtk::Label, Piper) {
    let stt = combo(
        "Whisper (qué transcribe lo que dices)",
        &STT.map(|(_, l)| l),
        0,
    );
    let stt_note = text("", &["caption", "warning"]);
    stt_note.set_wrap(true);
    stt_note.set_margin_top(12);
    let whisper = adw::PreferencesGroup::new();
    whisper.add(&stt);
    whisper.add(&stt_note);
    let piper = Piper {
        voice: combo("Voz", &[], 0),
        voices: RefCell::new(Vec::new()),
        length: spin_row("Velocidad", "Más alto, habla más despacio", LENGTH_SPIN),
        noise: spin_row("Expresividad", "Más alto, entonación más viva", NOISE_SPIN),
        noise_w: spin_row(
            "Variación",
            "Más alto, ritmo menos regular entre palabras",
            NOISE_W_SPIN,
        ),
        threshold: spin_row(
            "Sensibilidad de «Dayana»",
            "Más alto, hay que decirlo más claro; más bajo, se activa más fácil",
            THRESHOLD_SPIN,
        ),
    };
    let speech = adw::PreferencesGroup::builder()
        .title("Cómo habla Dayana")
        .build();
    speech.add(&piper.voice);
    speech.add(&piper.length);
    speech.add(&piper.noise);
    speech.add(&piper.noise_w);
    let wake = adw::PreferencesGroup::builder()
        .title("Cómo te oye")
        .build();
    wake.add(&piper.threshold);
    let tab = gtk::Box::new(gtk::Orientation::Vertical, 18);
    tab.append(&whisper);
    tab.append(&speech);
    tab.append(&wake);
    (tab, stt, stt_note, piper)
}

/// Un `SpinRow` con el rango de `dayana-common`; título y subtítulo fijos y sin markup (O-2).
fn spin_row(title: &str, subtitle: &str, spin: Spin) -> adw::SpinRow {
    let row = adw::SpinRow::with_range(spin.min, spin.max, spin.step);
    row.set_title(title);
    row.set_subtitle(subtitle);
    row.set_use_markup(false);
    row.set_digits(2);
    row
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

impl Settings {
    /// Muestra la voz y los parámetros de `voice`. La voz configurada sale aunque no esté
    /// instalada, marcada, para no perderla al guardar. Un umbral fuera de su rango (serde solo
    /// pide que sea finito) se lleva al más cercano, que es lo que se muestra y se guardará; da el
    /// aviso.
    pub(super) fn set_voice(&self, voice: &mut VoiceConfig) -> Option<String> {
        // Sin `paths` ya se avisa de que falta HOME: solo queda la configurada.
        let mut names = self
            .paths
            .as_ref()
            .map(|p| installed_voices(&p.models_dir))
            .unwrap_or_default();
        let mut labels = names.clone();
        let configured = voice.piper_voice().to_owned();
        let index = names
            .iter()
            .position(|n| *n == configured)
            .unwrap_or_else(|| {
                labels.push(format!("{configured} (no instalada)"));
                names.push(configured);
                names.len() - 1
            });
        let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
        self.piper
            .voice
            .set_model(Some(&gtk::StringList::new(&labels)));
        // `index < names.len()`, que viene de una lista de archivos: cabe en `u32`.
        self.piper
            .voice
            .set_selected(u32::try_from(index).unwrap_or(0));
        *self.piper.voices.borrow_mut() = names;

        let (l, n, w) = SPEECH_DEFAULT;
        let p = &self.piper;
        p.length
            .set_value(voice.length_scale().map_or(l, f64::from));
        p.noise.set_value(voice.noise_scale().map_or(n, f64::from));
        p.noise_w.set_value(voice.noise_w().map_or(w, f64::from));

        let read = voice.wake_threshold();
        let (low, high) = (*WAKE_THRESHOLD_RANGE.start(), *WAKE_THRESHOLD_RANGE.end());
        let note = read.filter(|t| !WAKE_THRESHOLD_RANGE.contains(t)).map(|t| {
            let near = t.clamp(low, high);
            // `near` está dentro del rango: `with_wake_threshold` no puede fallar.
            if let Ok(v) = voice.clone().with_wake_threshold(Some(near)) {
                *voice = v;
            }
            format!(
                "El umbral de config.toml ({}) está fuera de {}–{}: se muestra {} y se guardará así.",
                comma(t),
                comma(low),
                comma(high),
                comma(near)
            )
        });
        p.threshold.set_value(
            voice
                .wake_threshold()
                .map_or(WAKE_THRESHOLD_DEFAULT, f64::from),
        );
        note
    }

    /// La voz elegida; sin elección, la cargada.
    pub(super) fn piper_voice_shown(&self) -> String {
        let voices = self.piper.voices.borrow();
        usize::try_from(self.piper.voice.selected())
            .ok()
            .and_then(|i| voices.get(i).cloned())
            .unwrap_or_else(|| self.voice.borrow().piper_voice().to_owned())
    }

    /// Velocidad, expresividad y variación tal como se guardarían: lo cargado si no se tocaron.
    pub(super) fn speech_shown(&self) -> (Option<f32>, Option<f32>, Option<f32>) {
        let voice = self.voice.borrow();
        let p = &self.piper;
        speech_to_save(
            (voice.length_scale(), voice.noise_scale(), voice.noise_w()),
            (p.length.value(), p.noise.value(), p.noise_w.value()),
        )
    }

    /// El umbral tal como se guardaría: el cargado si no se tocó.
    pub(super) fn threshold_shown(&self) -> Option<f32> {
        threshold_to_save(
            self.voice.borrow().wake_threshold(),
            self.piper.threshold.value(),
        )
    }
}

/// `0,3` en vez de `0.3`.
fn comma(v: f32) -> String {
    format!("{v:.2}").replace('.', ",")
}
