//! MFCC propios para el detector de activación (ADR-15 revisado, F3-U04a): FFT radix-2 de 512,
//! preénfasis, ventana Hamming de 25 ms con salto de 10 ms, 26 filtros mel y c1–c12.

use std::f64::consts::PI;

/// Tamaño de la FFT (ventana de 400 muestras rellenada a 512).
pub const FFT_SIZE: usize = 512;
/// Muestras de una ventana de análisis (25 ms a 16 kHz).
pub const WINDOW: usize = 400;
/// Salto entre ventanas (10 ms a 16 kHz).
pub const HOP: usize = 160;
/// Coeficientes por ventana: c1–c12 (sin c0).
pub const N_MFCC: usize = 12;

/// Los coeficientes de una ventana.
pub type MfccVec = [f32; N_MFCC];

const PRE_EMPHASIS: f32 = 0.97;
const N_MEL: usize = 26;
const MEL_LOW_HZ: f64 = 20.0;
const MEL_HIGH_HZ: f64 = 8000.0;
const N_BINS: usize = FFT_SIZE / 2 + 1;
const SAMPLE_RATE_HZ: f64 = 16_000.0;
const LOG_FLOOR: f32 = 1e-10;

/// FFT in situ, radix-2 iterativa de `FFT_SIZE` puntos (parte real e imaginaria).
pub fn fft(re: &mut [f32; FFT_SIZE], im: &mut [f32; FFT_SIZE]) {
    let bits = FFT_SIZE.trailing_zeros();
    for i in 0..FFT_SIZE {
        let j = i.reverse_bits() >> (usize::BITS - bits);
        if j > i {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= FFT_SIZE {
        let half = len / 2;
        for k in 0..half {
            // Los giros en f64: la recurrencia en f32 acumula error en las 9 etapas.
            let angle = -2.0 * PI * k as f64 / len as f64;
            let (wr, wi) = (angle.cos() as f32, angle.sin() as f32);
            for start in (0..FFT_SIZE).step_by(len) {
                let (a, b) = (start + k, start + k + half);
                let tr = re[b] * wr - im[b] * wi;
                let ti = re[b] * wi + im[b] * wr;
                re[b] = re[a] - tr;
                im[b] = im[a] - ti;
                re[a] += tr;
                im[a] += ti;
            }
        }
        len *= 2;
    }
}

fn hz_to_mel(hz: f64) -> f64 {
    2595.0 * (1.0 + hz / 700.0).log10()
}

fn mel_to_hz(mel: f64) -> f64 {
    700.0 * (10f64.powf(mel / 2595.0) - 1.0)
}

/// MFCC en streaming: guarda las muestras que no completan una ventana (arrastre entre tramas).
#[derive(Debug)]
pub struct Mfcc {
    hamming: Vec<f32>,
    /// `N_MEL` filas de `N_BINS` pesos triangulares.
    filters: Vec<[f32; N_BINS]>,
    /// `N_MFCC` filas de la DCT-II para c1..c12.
    dct: Vec<[f32; N_MEL]>,
    /// Muestras en bruto aún sin consumir; `pending[0]` es el inicio de la ventana siguiente.
    pending: Vec<f32>,
    /// Muestra anterior a `pending[0]`, para el preénfasis (0 al empezar el flujo).
    prev: f32,
}

impl Default for Mfcc {
    fn default() -> Self {
        Self::new()
    }
}

impl Mfcc {
    pub fn new() -> Self {
        let hamming = (0..WINDOW)
            .map(|n| (0.54 - 0.46 * (2.0 * PI * n as f64 / (WINDOW - 1) as f64).cos()) as f32)
            .collect();
        let (lo, hi) = (hz_to_mel(MEL_LOW_HZ), hz_to_mel(MEL_HIGH_HZ));
        let edges: Vec<f64> = (0..N_MEL + 2)
            .map(|i| mel_to_hz(lo + (hi - lo) * i as f64 / (N_MEL + 1) as f64))
            .collect();
        // Triángulos sobre la frecuencia continua de cada bin: sin redondear a bins, ningún filtro
        // queda vacío en graves.
        let filters = edges
            .windows(3)
            .map(|e| {
                let mut row = [0.0; N_BINS];
                for (k, w) in row.iter_mut().enumerate() {
                    let f = k as f64 * SAMPLE_RATE_HZ / FFT_SIZE as f64;
                    let up = (f - e[0]) / (e[1] - e[0]);
                    let down = (e[2] - f) / (e[2] - e[1]);
                    *w = up.min(down).max(0.0) as f32;
                }
                row
            })
            .collect();
        let dct = (1..=N_MFCC)
            .map(|k| {
                let mut row = [0.0; N_MEL];
                for (m, c) in row.iter_mut().enumerate() {
                    *c = (PI * k as f64 * (m as f64 + 0.5) / N_MEL as f64).cos() as f32;
                }
                row
            })
            .collect();
        Self {
            hamming,
            filters,
            dct,
            pending: Vec::new(),
            prev: 0.0,
        }
    }

    /// Añade muestras y agrega a `out` las ventanas nuevas completadas (puede ser ninguna). Sin
    /// asignaciones una vez que los búferes alcanzan su tamaño: se llama en cada trama.
    pub fn push(&mut self, samples: &[f32], out: &mut Vec<MfccVec>) {
        self.pending.extend_from_slice(samples);
        let mut start = 0;
        while self.pending.len() - start >= WINDOW {
            out.push(self.window(start));
            start += HOP;
        }
        if start > 0 {
            self.prev = self.pending[start - 1];
            self.pending.drain(..start);
        }
    }

    /// Olvida el arrastre.
    pub fn reset(&mut self) {
        self.pending.clear();
        self.prev = 0.0;
    }

    /// MFCC de la ventana que empieza en `pending[start]`.
    fn window(&self, start: usize) -> MfccVec {
        let mut re = [0.0; FFT_SIZE];
        let mut im = [0.0; FFT_SIZE];
        let mut last = if start == 0 {
            self.prev
        } else {
            self.pending[start - 1]
        };
        for (i, (x, h)) in self.pending[start..start + WINDOW]
            .iter()
            .zip(&self.hamming)
            .enumerate()
        {
            re[i] = (x - PRE_EMPHASIS * last) * h;
            last = *x;
        }
        fft(&mut re, &mut im);
        let mut power = [0.0; N_BINS];
        for (k, p) in power.iter_mut().enumerate() {
            *p = re[k] * re[k] + im[k] * im[k];
        }
        let mut log_mel = [0.0; N_MEL];
        for (l, row) in log_mel.iter_mut().zip(&self.filters) {
            let e: f32 = row.iter().zip(&power).map(|(w, p)| w * p).sum();
            *l = e.max(LOG_FLOOR).ln();
        }
        let mut out = [0.0; N_MFCC];
        for (c, row) in out.iter_mut().zip(&self.dct) {
            *c = row.iter().zip(&log_mel).map(|(d, l)| d * l).sum();
        }
        out
    }
}

/// MFCC de una señal entera: `1 + (N - 400) / 160` ventanas, o ninguna si `N < 400`.
pub fn mfcc_all(signal: &[f32]) -> Vec<MfccVec> {
    let mut out = Vec::new();
    Mfcc::new().push(signal, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    /// Señal pseudoaleatoria determinista en [-0,5, 0,5].
    fn noise(n: usize) -> Vec<f32> {
        let mut x: u32 = 12345;
        (0..n)
            .map(|_| {
                x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (x >> 8) as f32 / (1u32 << 24) as f32 - 0.5
            })
            .collect()
    }

    fn naive_dft(x: &[f32]) -> (Vec<f64>, Vec<f64>) {
        let n = x.len();
        let mut re = vec![0.0; n];
        let mut im = vec![0.0; n];
        for k in 0..n {
            for (t, v) in x.iter().enumerate() {
                let a = -2.0 * PI * (k * t) as f64 / n as f64;
                re[k] += f64::from(*v) * a.cos();
                im[k] += f64::from(*v) * a.sin();
            }
        }
        (re, im)
    }

    fn run_fft(x: &[f32]) -> ([f32; FFT_SIZE], [f32; FFT_SIZE]) {
        let mut re = [0.0; FFT_SIZE];
        let mut im = [0.0; FFT_SIZE];
        re.copy_from_slice(x);
        fft(&mut re, &mut im);
        (re, im)
    }

    #[test]
    fn la_fft_iguala_a_una_dft_ingenua() {
        let x = noise(FFT_SIZE);
        let (re, im) = run_fft(&x);
        let (nre, nim) = naive_dft(&x);
        for k in 0..FFT_SIZE {
            assert!((f64::from(re[k]) - nre[k]).abs() <= 1e-3, "re[{k}]");
            assert!((f64::from(im[k]) - nim[k]).abs() <= 1e-3, "im[{k}]");
        }
    }

    #[test]
    fn un_seno_en_el_bin_k_da_el_maximo_en_k() {
        let k = 37;
        let x: Vec<f32> = (0..FFT_SIZE)
            .map(|n| (2.0 * PI * (k * n) as f64 / FFT_SIZE as f64).sin() as f32)
            .collect();
        let (re, im) = run_fft(&x);
        let mag: Vec<f32> = (0..=FFT_SIZE / 2).map(|i| re[i].hypot(im[i])).collect();
        let best = (0..mag.len())
            .max_by(|a, b| mag[*a].total_cmp(&mag[*b]))
            .unwrap();
        assert_eq!(best, k);
    }

    #[test]
    fn el_numero_de_ventanas_es_1_mas_n_menos_400_entre_160() {
        for (n, want) in [(0, 0), (399, 0), (400, 1), (559, 1), (560, 2), (16_000, 98)] {
            assert_eq!(mfcc_all(&noise(n)).len(), want, "N = {n}");
        }
    }

    #[test]
    fn el_silencio_da_valores_finitos() {
        let w = mfcc_all(&vec![0.0; 4000]);
        assert!(!w.is_empty());
        assert!(w.iter().flatten().all(|v| v.is_finite()));
    }

    #[test]
    fn el_ruido_da_valores_finitos_y_no_todos_cero() {
        let w = mfcc_all(&noise(4000));
        assert!(w.iter().flatten().all(|v| v.is_finite()));
        assert!(w.iter().flatten().any(|v| v.abs() > 1e-3));
    }

    #[test]
    fn tramas_de_512_dan_lo_mismo_que_la_senal_entera() {
        let x = noise(16_000);
        let whole = mfcc_all(&x);
        let mut m = Mfcc::new();
        let mut chunked = Vec::new();
        for c in x.chunks(FFT_SIZE) {
            m.push(c, &mut chunked);
        }
        assert_eq!(chunked.len(), whole.len());
        for (a, b) in chunked.iter().zip(&whole) {
            for (x, y) in a.iter().zip(b) {
                assert!((x - y).abs() <= 1e-4, "{x} != {y}");
            }
        }
    }

    #[test]
    fn reset_olvida_el_arrastre() {
        let x = noise(1000);
        let mut m = Mfcc::new();
        let mut after = Vec::new();
        m.push(&x[..300], &mut after);
        m.reset();
        after.clear();
        m.push(&x[300..], &mut after);
        assert_eq!(after, mfcc_all(&x[300..]));
    }

    /// MFCC ingenuos en f64, escritos aparte de la implementación: preénfasis 0,97 sobre la señal
    /// entera, Hamming de 400 rellenada a 512, DFT, potencia, 26 triángulos mel de 20 a 8000 Hz,
    /// `ln(max(e, 1e-10))` y DCT-II con k = 1..=12.
    fn naive_mfcc(x: &[f32]) -> Vec<[f64; 12]> {
        let x: Vec<f64> = x.iter().map(|v| f64::from(*v)).collect();
        let pre: Vec<f64> = (0..x.len())
            .map(|n| x[n] - 0.97 * if n > 0 { x[n - 1] } else { 0.0 })
            .collect();
        let mel = |f: f64| 2595.0 * (1.0 + f / 700.0).log10();
        let hz = |m: f64| 700.0 * (10f64.powf(m / 2595.0) - 1.0);
        let edges: Vec<f64> = (0..28)
            .map(|i| hz(mel(20.0) + (mel(8000.0) - mel(20.0)) * i as f64 / 27.0))
            .collect();
        let mut out = Vec::new();
        let mut start = 0;
        while start + 400 <= x.len() {
            let mut frame = vec![0.0; 512];
            for n in 0..400 {
                let w = 0.54 - 0.46 * (2.0 * PI * n as f64 / 399.0).cos();
                frame[n] = pre[start + n] * w;
            }
            let (re, im) = naive_dft_f64(&frame);
            let power: Vec<f64> = (0..=256).map(|k| re[k] * re[k] + im[k] * im[k]).collect();
            let logs: Vec<f64> = (0..26)
                .map(|m| {
                    let (l, c, r) = (edges[m], edges[m + 1], edges[m + 2]);
                    let e: f64 = (0..=256)
                        .map(|k| {
                            let f = k as f64 * 16_000.0 / 512.0;
                            ((f - l) / (c - l)).min((r - f) / (r - c)).max(0.0) * power[k]
                        })
                        .sum();
                    e.max(1e-10).ln()
                })
                .collect();
            let mut c = [0.0; 12];
            for (k, ck) in c.iter_mut().enumerate() {
                *ck = (0..26)
                    .map(|m| logs[m] * (PI * (k + 1) as f64 * (m as f64 + 0.5) / 26.0).cos())
                    .sum();
            }
            out.push(c);
            start += 160;
        }
        out
    }

    fn naive_dft_f64(x: &[f64]) -> (Vec<f64>, Vec<f64>) {
        let n = x.len();
        let mut re = vec![0.0; n];
        let mut im = vec![0.0; n];
        for k in 0..=n / 2 {
            for (t, v) in x.iter().enumerate() {
                let a = -2.0 * PI * ((k * t) % n) as f64 / n as f64;
                re[k] += v * a.cos();
                im[k] += v * a.sin();
            }
        }
        (re, im)
    }

    fn assert_matches_naive(x: &[f32]) {
        let got = mfcc_all(x);
        let want = naive_mfcc(x);
        assert_eq!(got.len(), want.len());
        for (w, (g, n)) in got.iter().zip(&want).enumerate() {
            for k in 0..12 {
                let err = (f64::from(g[k]) - n[k]).abs();
                assert!(err <= 1e-2, "ventana {w}, c{}: {} != {}", k + 1, g[k], n[k]);
            }
        }
    }

    #[test]
    fn los_mfcc_coinciden_con_una_version_ingenua_en_f64() {
        assert_eq!(N_MFCC, 12);
        // Ruido: ningún filtro llega al suelo del logaritmo.
        assert_matches_naive(&noise(1200));
        // Un tono grave muy flojo: los filtros altos caen por debajo de 1e-10 y fijan el suelo.
        let tone: Vec<f32> = (0..1200)
            .map(|n| (1e-5 * (2.0 * PI * 300.0 * n as f64 / 16_000.0).sin()) as f32)
            .collect();
        assert_matches_naive(&tone);
    }

    #[test]
    fn reset_tras_consumir_ventanas_olvida_tambien_la_muestra_previa() {
        let x = noise(2000);
        let mut m = Mfcc::new();
        let mut out = Vec::new();
        // 1000 muestras consumen ventanas: `prev` deja de ser 0.
        m.push(&x[..1000], &mut out);
        m.reset();
        out.clear();
        m.push(&x[1000..], &mut out);
        assert_eq!(out, mfcc_all(&x[1000..]));
    }
}
