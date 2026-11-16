//! Umbral de voz y estado de Silero entre tramas.

use std::fmt;

use crate::wake::FRAME_SAMPLES;

use super::{CONTEXT_SAMPLES, SPEECH_THRESHOLD, STATE_LEN, VadError};

/// `prob >= SPEECH_THRESHOLD`. Una probabilidad no finita (NaN, infinito) es `VadError::Inference`:
/// el modelo está roto y no se oculta como silencio.
pub(crate) fn decide(prob: f32) -> Result<bool, VadError> {
    if prob.is_finite() {
        Ok(prob >= SPEECH_THRESHOLD)
    } else {
        Err(VadError::Inference(format!(
            "la probabilidad no es finita ({prob})"
        )))
    }
}

/// Estado de Silero entre tramas: el contexto de 64 muestras y el estado `[2, 1, 128]`. Puro.
pub(crate) struct Stream {
    context: [f32; CONTEXT_SAMPLES],
    state: [f32; STATE_LEN],
}

impl fmt::Debug for Stream {
    /// Sin muestras: el audio no sale ni por un `{:?}` en el registro.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Stream").finish_non_exhaustive()
    }
}

impl Stream {
    /// Contexto y estado a ceros.
    pub(crate) fn new() -> Stream {
        Stream {
            context: [0.0; CONTEXT_SAMPLES],
            state: [0.0; STATE_LEN],
        }
    }

    /// Entrada del modelo para `frame`: el contexto seguido de las 512 muestras (576 en total). Es
    /// `VadError::Inference` si `frame` no mide `FRAME_SAMPLES`. No cambia el estado.
    pub(crate) fn input(&self, frame: &[f32]) -> Result<Vec<f32>, VadError> {
        check_len("la trama", frame.len(), FRAME_SAMPLES)?;
        Ok([&self.context[..], frame].concat())
    }

    /// Tras ejecutar el modelo: el contexto pasa a ser las 64 últimas muestras de `frame` y el estado
    /// `new_state`. Con tamaños distintos de 512 y `STATE_LEN`, o un estado con valores no finitos,
    /// da `VadError::Inference` y NO cambia nada.
    pub(crate) fn advance(&mut self, frame: &[f32], new_state: &[f32]) -> Result<(), VadError> {
        check_len("la trama", frame.len(), FRAME_SAMPLES)?;
        check_len("el estado", new_state.len(), STATE_LEN)?;
        if !new_state.iter().all(|v| v.is_finite()) {
            return Err(VadError::Inference(
                "el estado nuevo tiene valores no finitos".into(),
            ));
        }
        self.context
            .copy_from_slice(&frame[FRAME_SAMPLES - CONTEXT_SAMPLES..]);
        self.state.copy_from_slice(new_state);
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn context(&self) -> &[f32] {
        &self.context
    }

    pub(crate) fn state(&self) -> &[f32] {
        &self.state
    }

    /// Vuelve a ceros.
    pub(crate) fn reset(&mut self) {
        *self = Stream::new();
    }
}

fn check_len(what: &str, got: usize, want: usize) -> Result<(), VadError> {
    if got == want {
        Ok(())
    } else {
        Err(VadError::Inference(format!(
            "{what} mide {got} y debía medir {want}"
        )))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)] // en pruebas, un fallo de preparación aborta con mensaje
mod tests {
    use super::*;
    use crate::vad::INPUT_SAMPLES;

    #[test]
    fn el_umbral_es_0_5_incluido() {
        assert!(decide(0.5).unwrap());
        assert!(decide(0.99).unwrap());
        assert!(!decide(0.499_999).unwrap());
        assert!(!decide(0.0).unwrap());
        assert!((SPEECH_THRESHOLD - 0.5).abs() < f32::EPSILON);
    }

    #[test]
    fn una_probabilidad_no_finita_es_un_error_de_inferencia() {
        for p in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert!(matches!(decide(p), Err(VadError::Inference(_))), "{p}");
        }
    }

    // ---- entrada y estado de Silero (puro) ----

    #[test]
    fn las_medidas_de_silero() {
        assert_eq!(CONTEXT_SAMPLES + FRAME_SAMPLES, INPUT_SAMPLES);
        assert_eq!(INPUT_SAMPLES, 576);
        assert_eq!(STATE_LEN, 2 * 128);
    }

    fn ramp(from: usize) -> Vec<f32> {
        (0..FRAME_SAMPLES).map(|i| (from + i) as f32).collect()
    }

    #[test]
    fn al_empezar_contexto_y_estado_son_ceros() {
        let s = Stream::new();
        assert_eq!(s.context(), &[0.0; CONTEXT_SAMPLES][..]);
        assert_eq!(s.state(), &[0.0; STATE_LEN][..]);
    }

    #[test]
    fn la_primera_entrada_es_64_ceros_mas_la_trama() {
        let s = Stream::new();
        let f = ramp(1);
        let input = s.input(&f).unwrap();
        assert_eq!(input.len(), INPUT_SAMPLES);
        assert_eq!(&input[..CONTEXT_SAMPLES], &[0.0; CONTEXT_SAMPLES][..]);
        assert_eq!(&input[CONTEXT_SAMPLES..], &f[..]);
    }

    #[test]
    fn input_no_cambia_el_estado() {
        let s = Stream::new();
        s.input(&ramp(1)).unwrap();
        assert_eq!(s.context(), &[0.0; CONTEXT_SAMPLES][..]);
    }

    #[test]
    fn advance_guarda_las_64_ultimas_y_el_estado_nuevo_y_la_siguiente_entrada_las_usa() {
        let mut s = Stream::new();
        let f1 = ramp(0);
        let st: Vec<f32> = (0..STATE_LEN).map(|i| i as f32 + 0.5).collect();
        s.advance(&f1, &st).unwrap();
        assert_eq!(s.context(), &f1[FRAME_SAMPLES - CONTEXT_SAMPLES..]);
        assert_eq!(s.state(), &st[..]);
        let f2 = ramp(1000);
        let input = s.input(&f2).unwrap();
        assert_eq!(
            &input[..CONTEXT_SAMPLES],
            &f1[FRAME_SAMPLES - CONTEXT_SAMPLES..]
        );
        assert_eq!(&input[CONTEXT_SAMPLES..], &f2[..]);
        assert_eq!(input[CONTEXT_SAMPLES - 1], 511.0);
    }

    #[test]
    fn tramas_o_estados_de_tamano_incorrecto_dan_error_y_no_cambian_nada() {
        let mut s = Stream::new();
        let st = vec![1.0; STATE_LEN];
        s.advance(&ramp(0), &st).unwrap();
        let (ctx, state) = (s.context().to_vec(), s.state().to_vec());
        for n in [0, 1, 511, 513, 1024] {
            assert!(
                matches!(s.input(&vec![0.0; n]), Err(VadError::Inference(_))),
                "input {n}"
            );
            assert!(
                matches!(s.advance(&vec![9.0; n], &st), Err(VadError::Inference(_))),
                "advance trama {n}"
            );
        }
        for n in [0, 255, 257] {
            assert!(
                matches!(
                    s.advance(&ramp(7), &vec![9.0; n]),
                    Err(VadError::Inference(_))
                ),
                "advance estado {n}"
            );
        }
        assert_eq!(s.context(), &ctx[..]);
        assert_eq!(s.state(), &state[..]);
    }

    #[test]
    fn un_estado_no_finito_da_error_y_no_cambia_nada() {
        let mut s = Stream::new();
        s.advance(&ramp(0), &[1.0; STATE_LEN]).unwrap();
        let (ctx, state) = (s.context().to_vec(), s.state().to_vec());
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut st = vec![0.5; STATE_LEN];
            st[STATE_LEN - 1] = bad;
            assert!(
                matches!(s.advance(&ramp(9), &st), Err(VadError::Inference(_))),
                "{bad}"
            );
        }
        assert_eq!(s.context(), &ctx[..]);
        assert_eq!(s.state(), &state[..]);
    }

    #[test]
    fn reset_vuelve_a_ceros() {
        let mut s = Stream::new();
        s.advance(&ramp(3), &vec![1.0; STATE_LEN]).unwrap();
        s.reset();
        assert_eq!(s.context(), &[0.0; CONTEXT_SAMPLES][..]);
        assert_eq!(s.state(), &[0.0; STATE_LEN][..]);
    }

    #[test]
    fn debug_no_muestra_muestras() {
        let mut s = Stream::new();
        s.advance(&vec![0.123_456; FRAME_SAMPLES], &[0.0; STATE_LEN])
            .unwrap();
        assert!(
            !format!("{s:?}").contains("0.123"),
            "el audio no sale por Debug"
        );
    }
}
