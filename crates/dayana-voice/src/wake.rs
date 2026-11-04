//! Detector de la palabra de activación: trait definitivo y filtro refractario puro.

/// Frecuencia de muestreo de la tubería de voz, en Hz (audio mono f32).
pub const SAMPLE_RATE: u32 = 16_000;
/// Muestras de una trama: 32 ms a `SAMPLE_RATE`. Es el tamaño exacto que recibe `WakeDetector::feed`.
pub const FRAME_SAMPLES: usize = 512;
/// Ventana refractaria en muestras (2 s): detecciones más juntas cuentan como una activación.
pub const REFRACTORY_SAMPLES: u64 = 2 * SAMPLE_RATE as u64;

/// Detector de "Dayana" alimentado en streaming, trama a trama.
pub trait WakeDetector: Send {
    /// Procesa la trama siguiente del flujo: `FRAME_SAMPLES` muestras f32 mono a `SAMPLE_RATE`,
    /// normalizadas a [-1, 1] y consecutivas a la anterior. Exige `frame.len() == FRAME_SAMPLES`.
    ///
    /// `true` es una detección EN BRUTO: puede repetirse en tramas seguidas para la misma palabra,
    /// así que el llamador la filtra con `Refractory` para contar activaciones.
    ///
    /// Los fallos internos del detector deben registrarse, no tragarse: el `bool` no los transmite
    /// (si `feed` pasa a devolver `Result` se decidirá al integrar el ganador, F3-U04).
    fn feed(&mut self, frame: &[f32]) -> bool;

    /// Borra todo el estado acumulado del flujo (búferes de audio, ventanas de características y
    /// detecciones parciales) para que la trama siguiente empiece un flujo nuevo. No descarga el
    /// modelo ni cambia la configuración.
    fn reset(&mut self);
}

/// Filtro refractario puro: convierte detecciones en bruto en activaciones. No lee el reloj.
///
/// La marca `at` de cada detección es un contador de muestras MONÓTONO (no decreciente) del flujo,
/// tomado al FINAL de la trama en la que `feed` devolvió `true` (muestras alimentadas hasta esa
/// trama, incluida). Si el contador vuelve a empezar, hay que llamar a `reset`.
///
/// Criterio: una detección se acepta si pasaron `>= window` muestras desde la última ACEPTADA (el
/// borde exacto cuenta como nueva). Las suprimidas no alargan la ventana.
#[derive(Debug, Clone)]
pub struct Refractory {
    window: u64,
    last_accepted: Option<u64>,
}

impl Refractory {
    /// Filtro con una ventana de `window_samples` muestras.
    ///
    /// # Panics
    /// Si `window_samples == 0`: sin ventana no hay filtro, es un error de programación.
    pub fn new(window_samples: u64) -> Self {
        assert!(
            window_samples > 0,
            "la ventana refractaria debe ser > 0 muestras"
        );
        Self {
            window: window_samples,
            last_accepted: None,
        }
    }

    /// true si la detección con marca `at` cuenta como activación nueva.
    ///
    /// Una marca anterior a la última aceptada viola el contrato: salta un `debug_assert!` y, en
    /// release, se rechaza sin cambiar el estado.
    #[must_use]
    pub fn accept(&mut self, at: u64) -> bool {
        let is_new = self.last_accepted.is_none_or(|last| {
            debug_assert!(
                at >= last,
                "marca {at} anterior a la última aceptada {last}"
            );
            at.checked_sub(last)
                .is_some_and(|elapsed| elapsed >= self.window)
        });
        if is_new {
            self.last_accepted = Some(at);
        }
        is_new
    }

    /// Olvida la última aceptada; para cuando el contador de muestras vuelve a empezar.
    pub fn reset(&mut self) {
        self.last_accepted = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Cuenta activaciones de una lista de marcas en segundos con la ventana de 2 s.
    fn count(secs: &[f64]) -> usize {
        let mut r = Refractory::new(REFRACTORY_SAMPLES);
        secs.iter()
            .filter(|s| r.accept((**s * SAMPLE_RATE as f64) as u64))
            .count()
    }

    #[test]
    fn dos_detecciones_a_medio_segundo_son_una() {
        assert_eq!(count(&[0.0, 0.5]), 1);
    }

    #[test]
    fn dos_detecciones_a_2_1_s_son_dos() {
        assert_eq!(count(&[0.0, 2.1]), 2);
    }

    #[test]
    fn rafaga_de_cinco_en_un_segundo_es_una() {
        assert_eq!(count(&[0.0, 0.25, 0.5, 0.75, 1.0]), 1);
    }

    #[test]
    fn borde_exacto_de_2_s_cuenta_como_nueva() {
        assert_eq!(count(&[0.0, 2.0]), 2);
    }

    #[test]
    fn una_muestra_antes_del_borde_no_cuenta() {
        let mut r = Refractory::new(REFRACTORY_SAMPLES);
        assert!(r.accept(0));
        assert!(!r.accept(REFRACTORY_SAMPLES - 1));
    }

    #[test]
    fn la_ventana_se_mide_desde_la_ultima_aceptada_no_desde_la_suprimida() {
        // 0 aceptada; 1,5 suprimida (no alarga); 3,0 está a 3 s de la aceptada -> nueva.
        assert_eq!(count(&[0.0, 1.5, 3.0]), 2);
    }

    #[test]
    fn la_primera_deteccion_siempre_cuenta_incluso_en_la_muestra_0() {
        assert_eq!(count(&[0.0]), 1);
        assert_eq!(count(&[]), 0);
    }

    #[test]
    fn cada_ventana_se_mide_desde_la_ultima_aceptada_en_cadena() {
        // 2,1 aceptada; 3,0 suprimida (0,9 s); 4,1 está justo a 2 s de 2,1 -> nueva.
        // Una versión que solo recordara la primera aceptada contaría 4.
        assert_eq!(count(&[0.0, 2.1, 3.0, 4.1]), 3);
    }

    #[test]
    fn bordes_exactos_encadenados_cuentan_todos() {
        assert_eq!(count(&[0.0, 2.0, 4.0]), 3);
    }

    #[test]
    #[should_panic(expected = "debe ser > 0")]
    fn ventana_cero_es_error_de_programacion() {
        Refractory::new(0);
    }

    #[test]
    fn reset_olvida_la_ultima_aceptada() {
        let mut r = Refractory::new(REFRACTORY_SAMPLES);
        assert!(r.accept(10 * REFRACTORY_SAMPLES));
        r.reset();
        assert!(r.accept(0));
    }

    /// En debug salta el `debug_assert!` (contrato violado); en release (`cargo test --release`)
    /// la marca que retrocede se rechaza sin pánico y sin mover la última aceptada.
    #[test]
    #[cfg_attr(
        debug_assertions,
        should_panic(expected = "anterior a la última aceptada")
    )]
    fn marca_que_retrocede_se_rechaza() {
        let mut r = Refractory::new(REFRACTORY_SAMPLES);
        assert!(r.accept(5 * REFRACTORY_SAMPLES));
        assert!(!r.accept(0));
        assert!(!r.accept(6 * REFRACTORY_SAMPLES - 1));
        assert!(r.accept(6 * REFRACTORY_SAMPLES));
    }
}
