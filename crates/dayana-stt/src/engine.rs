//! Motor real sobre `whisper-rs`, solo con su API segura (revisión SEC previa de F3-U01a).

use crate::{Engine, Segment};
use std::path::Path;
use whisper_rs::{
    FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters, WhisperState,
};

/// Valor por defecto de whisper.cpp: por encima, el segmento se trata como silencio.
const NO_SPEECH_THOLD: f32 = 0.6;

/// Contexto del codificador (AR-06): una trama cada 320 muestras más 150 de margen (3 s), entre
/// 384 (7,7 s) y 1500 (los 30 s, tope de whisper.cpp). Así una orden corta no paga los 30 s enteros.
pub(crate) fn audio_ctx_for(samples: usize) -> i32 {
    let ctx = samples.div_ceil(320).saturating_add(150).clamp(384, 1500);
    // Inalcanzable tras el `clamp`: `ctx` queda en 384..=1500 y siempre cabe en `i32`.
    i32::try_from(ctx).unwrap_or(1500)
}

/// Motor real sobre `whisper-rs`. El estado guarda su propio `Arc` del contexto.
pub(crate) struct WhisperEngine {
    state: WhisperState,
    threads: i32,
}

impl Engine for WhisperEngine {
    fn transcribe(&mut self, samples: &[f32]) -> Result<Vec<Segment>, String> {
        // whisper-rs rechaza 0 muestras (`NoSamples`): sin audio no hay voz.
        if samples.is_empty() {
            return Ok(Vec::new());
        }
        let mut p = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        p.set_language(Some("es"));
        p.set_translate(false);
        p.set_no_context(true);
        p.set_single_segment(true);
        p.set_n_threads(self.threads);
        p.set_no_speech_thold(NO_SPEECH_THOLD);
        // Sin reintentos subiendo la temperatura: acota el peor caso de latencia.
        p.set_temperature_inc(0.0);
        // Una orden es una sola frase: los tiempos por segmento no se usan.
        p.set_no_timestamps(true);
        // Quita marcas no habladas como «[Música]», que salen con silencio.
        p.set_suppress_nst(true);
        // AR-06: sin esto el codificador procesa siempre 30 s y el local no llega a tiempo en el
        // i5-7300U. Riesgo: la calidad con contexto corto se mide en la G3 del PC.
        p.set_audio_ctx(audio_ctx_for(samples.len()));
        // stdout es solo del protocolo (condición 4 de SEC): todo a `false` explícitamente.
        p.set_print_realtime(false);
        p.set_print_progress(false);
        p.set_print_special(false);
        p.set_print_timestamps(false);
        p.set_debug_mode(false);
        self.state
            .full(p, samples)
            .map_err(|e| format!("falló la transcripción: {e}"))?;
        self.state
            .as_iter()
            .map(|s| {
                // shortcut: U+FFFD si whisper parte un carácter entre tokens; el demonio lo trata como
                // «no se entendió» (U01d). Mejorar si las frases reales de C5 lo muestran.
                let text = s
                    .to_str_lossy()
                    .map_err(|e| format!("segmento ilegible: {e}"))?;
                Ok(Segment {
                    text: text.into_owned(),
                    no_speech: s.no_speech_probability(),
                })
            })
            .collect()
    }
}

pub(crate) fn load_whisper(model: &Path, threads: usize) -> Result<WhisperEngine, String> {
    // Antes del contexto: sin feature de registro, descarta los mensajes de whisper.cpp.
    whisper_rs::install_logging_hooks();
    let threads = i32::try_from(threads).map_err(|_| "número de hilos inválido".to_string())?;
    let ctx = WhisperContext::new_with_params(model, WhisperContextParameters::default())
        .map_err(|e| format!("no se pudo cargar el modelo: {e}"))?;
    let state = ctx
        .create_state()
        .map_err(|e| format!("no se pudo crear el estado de Whisper: {e}"))?;
    Ok(WhisperEngine { state, threads })
}
