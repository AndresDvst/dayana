//! Melspectrograma de openWakeWord en Rust puro, sin FFT externa (ADR-78 §2, #146).
//!
//! Parámetros: sr 16000, `n_fft` 512, ventana Hann periódica de 400, hop 160, 32 bandas Slaney de
//! 60 a 3800 Hz, potencia 2, `10·log10(max(x, 1e-10))` y recorte a `máximo_de_la_llamada - 80` dB.

use thiserror::Error;

/// Bandas mel de cada trama.
pub const N_MELS: usize = 32;
/// Muestras mínimas para una trama (`n_fft`).
pub const MIN_SAMPLES: usize = 512;

/// Fallos de [`Mel::compute`].
#[derive(Debug, Error, PartialEq, Eq)]
pub enum MelError {
    /// Menos muestras que `n_fft`: no cabe ni una trama.
    #[error("hacen falta al menos {min} muestras y llegaron {got}")]
    TooShort { got: usize, min: usize },
}

/// Calculador con las tablas precalculadas.
#[allow(dead_code)] // RED: la GREEN lee las tablas
pub struct Mel {
    /// Ventana Hann periódica, 400 valores.
    hann: Vec<f32>,
    /// Banco mel Slaney, 32×257 por filas.
    bank: Vec<f32>,
}

impl Mel {
    /// Construye las tablas (ventana, DFT 257×400 y banco mel).
    pub fn new() -> Mel {
        // RED: sin implementar.
        Mel {
            hann: Vec::new(),
            bank: Vec::new(),
        }
    }

    /// DB antes de `x/10 + 2`: una fila de 32 bandas por trama.
    pub fn compute_db(&self, _samples: &[i16]) -> Result<Vec<[f32; N_MELS]>, MelError> {
        todo!("GREEN: melspectrograma en dB")
    }

    /// Salida final que consume el embedding: `db/10 + 2`.
    pub fn compute(&self, _samples: &[i16]) -> Result<Vec<[f32; N_MELS]>, MelError> {
        todo!("GREEN: db/10 + 2")
    }
}

impl Default for Mel {
    fn default() -> Self {
        Mel::new()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)] // en pruebas, un fallo de preparación aborta con mensaje
mod tests {
    use super::*;

    const CASES: [(&str, &str); 10] = [
        (
            "barrido_1760",
            include_str!("../tests/fixtures/mel/barrido_1760.txt"),
        ),
        (
            "ruido_1760",
            include_str!("../tests/fixtures/mel/ruido_1760.txt"),
        ),
        (
            "silencio_clic_1760",
            include_str!("../tests/fixtures/mel/silencio_clic_1760.txt"),
        ),
        (
            "silencio_total_1760",
            include_str!("../tests/fixtures/mel/silencio_total_1760.txt"),
        ),
        (
            "clic_con_ruido_1760",
            include_str!("../tests/fixtures/mel/clic_con_ruido_1760.txt"),
        ),
        (
            "voz0_1760",
            include_str!("../tests/fixtures/mel/voz0_1760.txt"),
        ),
        (
            "voz1_1760",
            include_str!("../tests/fixtures/mel/voz1_1760.txt"),
        ),
        (
            "voz2_1760",
            include_str!("../tests/fixtures/mel/voz2_1760.txt"),
        ),
        (
            "voz3_1760",
            include_str!("../tests/fixtures/mel/voz3_1760.txt"),
        ),
        (
            "voz4_1760",
            include_str!("../tests/fixtures/mel/voz4_1760.txt"),
        ),
    ];
    const HANN: &str = include_str!("../tests/fixtures/mel/hann_400.txt");
    const BANK: &str = include_str!("../tests/fixtures/mel/mel_bank_32x257.txt");

    /// Tolerancias de ADR-78 §2.
    const TOL_DB: f32 = 0.05;
    const TOL_AFTER: f32 = 5e-3;

    /// Valores de la línea `key v1 v2 ...` de un fixture.
    fn line<T: std::str::FromStr>(text: &str, key: &str) -> Vec<T>
    where
        T::Err: std::fmt::Debug,
    {
        let l = text
            .lines()
            .find(|l| l.split(' ').next() == Some(key))
            .unwrap_or_else(|| panic!("falta la clave {key}"));
        l.split(' ').skip(1).map(|v| v.parse().unwrap()).collect()
    }

    fn flat(m: &[[f32; N_MELS]]) -> Vec<f32> {
        m.iter().flatten().copied().collect()
    }

    /// Mayor diferencia absoluta; falla si las longitudes no coinciden.
    fn max_err(got: &[f32], want: &[f32]) -> f32 {
        assert_eq!(got.len(), want.len(), "longitud distinta");
        got.iter()
            .zip(want)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f32::max)
    }

    fn case(name: &str) -> &'static str {
        CASES.iter().find(|(n, _)| *n == name).unwrap().1
    }

    /// Ruido int16 determinista (congruencial lineal) de amplitud `amp`.
    fn noise(n: usize, amp: i32, mut seed: u32) -> Vec<i16> {
        (0..n)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                ((seed >> 16) as i32 % (2 * amp + 1) - amp) as i16
            })
            .collect()
    }

    #[test]
    fn la_ventana_hann_coincide_con_la_referencia() {
        let want: Vec<f32> = line(HANN, "values");
        let got = &Mel::new().hann;
        assert_eq!(got.len(), 400);
        // Error relativo al máximo de la tabla (1,0).
        assert!(max_err(got, &want) <= 1e-6, "Hann fuera de tolerancia");
    }

    #[test]
    fn el_banco_mel_coincide_con_la_referencia() {
        let want: Vec<f32> = line(BANK, "rows");
        let got = &Mel::new().bank;
        assert_eq!(got.len(), 32 * 257);
        let peak = want.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        // Error relativo al máximo de la tabla: los valores pequeños no exigen más que los grandes.
        assert!(
            max_err(got, &want) <= 1e-6 * peak,
            "banco mel fuera de tolerancia"
        );
    }

    #[test]
    fn los_diez_fixtures_coinciden_en_db_y_tras_la_transformacion() {
        let mel = Mel::new();
        for (name, text) in CASES {
            let samples: Vec<i16> = line(text, "samples");
            assert_eq!(samples.len(), 1760, "{name}");
            let before: Vec<f32> = line(text, "before");
            let after: Vec<f32> = line(text, "after");

            let db = mel.compute_db(&samples).unwrap();
            assert_eq!(db.len(), 8, "{name}: tramas");
            let e = max_err(&flat(&db), &before);
            assert!(e <= TOL_DB, "{name}: dB, error {e} > {TOL_DB}");

            let out = mel.compute(&samples).unwrap();
            let e = max_err(&flat(&out), &after);
            assert!(
                e <= TOL_AFTER,
                "{name}: tras x/10+2, error {e} > {TOL_AFTER}"
            );
        }
    }

    #[test]
    fn el_numero_de_tramas_es_n_menos_512_entre_160_mas_1() {
        let mel = Mel::new();
        assert_eq!(mel.compute(&noise(1760, 1000, 1)).unwrap().len(), 8);
        assert_eq!(mel.compute(&noise(16000, 1000, 2)).unwrap().len(), 97);
        assert_eq!(mel.compute(&noise(512, 1000, 3)).unwrap().len(), 1);
        // No múltiplo de 160: las muestras sobrantes no dan trama.
        assert_eq!(mel.compute(&noise(1000, 1000, 4)).unwrap().len(), 4);
    }

    #[test]
    fn con_menos_de_512_muestras_da_error() {
        let mel = Mel::new();
        let short = MelError::TooShort { got: 511, min: 512 };
        assert_eq!(mel.compute(&noise(511, 1000, 5)).unwrap_err(), short);
        assert_eq!(mel.compute_db(&noise(511, 1000, 5)).unwrap_err(), short);
        assert_eq!(
            mel.compute(&[]).unwrap_err(),
            MelError::TooShort { got: 0, min: 512 }
        );
    }

    #[test]
    fn el_silencio_total_da_menos_100_db_y_menos_8_tras_la_transformacion() {
        let mel = Mel::new();
        let zeros = vec![0i16; 1760];
        assert!(
            flat(&mel.compute_db(&zeros).unwrap())
                .iter()
                .all(|v| (v + 100.0).abs() < 1e-3)
        );
        assert!(
            flat(&mel.compute(&zeros).unwrap())
                .iter()
                .all(|v| (v + 8.0).abs() < 1e-4)
        );
    }

    #[test]
    fn un_clic_en_silencio_deja_el_suelo_en_max_menos_80() {
        let samples: Vec<i16> = line(case("silencio_clic_1760"), "samples");
        let db = flat(&Mel::new().compute_db(&samples).unwrap());
        let max = db.iter().copied().fold(f32::MIN, f32::max);
        let min = db.iter().copied().fold(f32::MAX, f32::min);
        assert!(
            max > -100.0 + 80.0,
            "el clic tiene que sobresalir del silencio"
        );
        assert!(
            (min - (max - 80.0)).abs() < 1e-3,
            "suelo {min}, esperado {}",
            max - 80.0
        );
    }

    #[test]
    fn el_recorte_top_db_es_sobre_toda_la_llamada_y_no_por_trama() {
        // Primero ruido casi mudo (frames 0..=3 enteramente en él) y después una señal fuerte.
        let mut samples = noise(1000, 1, 7);
        samples.extend((0..760).map(|i| (20000.0 * (i as f32 * 0.3).sin()) as i16));
        let db = Mel::new().compute_db(&samples).unwrap();
        let max = flat(&db).iter().copied().fold(f32::MIN, f32::max);
        for band in db[0] {
            assert!(
                (band - (max - 80.0)).abs() < 1e-3,
                "la trama 0 debe quedar recortada al suelo global"
            );
        }
        assert!(flat(&db).iter().all(|v| *v >= max - 80.0 - 1e-3));
    }

    #[test]
    fn es_determinista_y_la_salida_es_finita() {
        let mel = Mel::new();
        let samples = noise(16000, i16::MAX as i32, 9);
        let a = mel.compute(&samples).unwrap();
        assert_eq!(a, mel.compute(&samples).unwrap());
        assert_eq!(a, Mel::new().compute(&samples).unwrap());
        assert!(flat(&a).iter().all(|v| v.is_finite()));
        // Extremos del rango int16.
        let extremes: Vec<i16> = (0..1760)
            .map(|i| if i % 2 == 0 { i16::MIN } else { i16::MAX })
            .collect();
        assert!(
            flat(&mel.compute(&extremes).unwrap())
                .iter()
                .all(|v| v.is_finite())
        );
    }
}
