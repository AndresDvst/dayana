//! Detector de la palabra de activación: trait definitivo, filtro refractario puro y detector
//! propio MFCC + DTW contra referencias WAV (ADR-15 revisado, F3-U04a).

use std::collections::VecDeque;
use std::io::Cursor;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};

use crate::mfcc::{HOP, Mfcc, MfccVec, N_MFCC, WINDOW, mfcc_all};
use crate::vad::{SpeechDetector, current_owner, read_owned};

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

    /// Mejor puntuación de la última trama evaluada, para el diagnóstico; `None` si el detector
    /// no puntúa o aún no hay ventanas suficientes.
    fn last_score(&self) -> Option<f32> {
        None
    }

    /// ¿El veredicto de la última trama salió de una evaluación nueva? Los detectores que repiten
    /// el veredicto en las tramas que no evalúan (`DtwDetector`) devuelven `false` en ellas, para
    /// que `WakeGate` cuente evaluaciones y no tramas. Por defecto, todas lo son.
    fn evaluated(&self) -> bool {
        true
    }
}

/// Tope de referencias WAV en la carpeta del detector.
pub const MAX_REFS: usize = 8;
/// Tope de bytes de cada referencia WAV (128 KiB).
pub(crate) const MAX_REF_BYTES: u64 = 128 * 1024;
/// Ventanas MFCC mínimas de una referencia tras el recorte (0,3 s).
pub(crate) const MIN_REF_WINDOWS: usize = 30;
/// Ventanas MFCC máximas de una referencia tras el recorte (1,5 s).
pub(crate) const MAX_REF_WINDOWS: usize = 150;
/// Las ventanas que quedan tantos dB por debajo del pico se recortan de los extremos.
pub(crate) const TRIM_DB: f32 = 35.0;
/// Además, se recortan las que no superan en tantos dB al ruido de fondo (percentil 10 sin los
/// ceros digitales): con el micro real del usuario el suelo queda a 9-20 dB del pico y `TRIM_DB`
/// solo no recorta nada.
const NOISE_MARGIN_DB: f32 = 12.0;
/// Dos ventanas seguidas a menos de esta distancia son la misma (en log-energía, ~0,004 dB).
const SAME_WINDOW_NORM: f32 = 1e-3;
/// Una referencia con más de esta fracción de ventanas repetidas no tiene contenido espectral.
const MAX_SAME_FRACTION: f32 = 0.5;

/// El DTW se evalúa en una de cada `EVAL_EVERY` tramas (R-56): con 8 referencias de 1,5 s el
/// banco pasaba de 180 s de CPU por hora en cada trama. El MFCC se calcula en todas.
const EVAL_EVERY: u32 = 2;

/// Umbrales admitidos para `wake_threshold` (R-57: nunca por debajo de 0,30). Copia de
/// `dayana_common::config::WAKE_THRESHOLD_RANGE` (este crate no depende de ninguno interno);
/// `crates/dayana/tests/voice.rs` comprueba que son iguales.
pub const WAKE_THRESHOLD_RANGE: RangeInclusive<f32> = 0.30..=0.95;
/// Evaluaciones seguidas con detección y voz que exige `WakeGate` (#147): una sola puntuación alta
/// aislada (música, ruido) no activa.
pub const CONFIRM_HITS: u32 = 2;

/// Umbral por defecto de `wake_threshold`: decisión de Andrés del 2026-11-17 en el PC (sus
/// puntuaciones reales van de 0,60 a 0,65 con el micrófono limpio; con 0,70 casi no oía). Depende
/// del recorte: si cambian `TRIM_DB` o `NOISE_MARGIN_DB`, hay que recalibrarlo con el banco (R-55).
// #147: subirlo a 0,62 queda para cuando se mida con WAV; mientras tanto la compuerta `VoiceGated`
// (voz + 2 aciertos seguidos) frena las falsas activaciones.
pub const DEFAULT_WAKE_THRESHOLD: f32 = 0.55;

/// Fallo al cargar las referencias. Los mensajes llevan el nombre del archivo, nunca la ruta.
#[derive(Debug, thiserror::Error)]
pub enum WakeError {
    /// La carpeta no existe, no se puede listar o tiene un número de `.wav` no admitido.
    #[error("carpeta de referencias: {0}")]
    Folder(String),
    /// Una referencia no es válida (formato, tamaño, permisos, duración, audio corrupto).
    #[error("referencia: {0}")]
    Reference(String),
    /// El umbral es NaN o está fuera de `WAKE_THRESHOLD_RANGE`.
    #[error("umbral de activación {0} fuera de {r:?}", r = WAKE_THRESHOLD_RANGE)]
    Threshold(f32),
}

/// Detector MFCC + DTW: compara las últimas ventanas del flujo con cada referencia.
pub struct DtwDetector {
    /// Referencias ya con CMN y norma 1.
    refs: Vec<Vec<MfccVec>>,
    threshold: f32,
    mfcc: Mfcc,
    /// Las últimas ventanas del flujo, como mucho tantas como la referencia más larga.
    ring: Vec<MfccVec>,
    ring_cap: usize,
    last: Option<f32>,
    /// Tramas desde la última evaluación del DTW.
    since_eval: u32,
    // Búferes reutilizados en cada `feed`: el tramo normalizado y las dos filas del DTW.
    tail: Vec<MfccVec>,
    prev_row: Vec<f32>,
    cur_row: Vec<f32>,
}

impl DtwDetector {
    /// Puro: `refs` ya son MFCC (recortados). Detecta si la mejor puntuación es >= `threshold`.
    /// Error sin referencias, con una vacía o con un umbral fuera de `WAKE_THRESHOLD_RANGE`.
    pub(crate) fn new(refs: Vec<Vec<MfccVec>>, threshold: f32) -> Result<Self, WakeError> {
        check_threshold(threshold)?;
        if refs.is_empty() || refs.iter().any(Vec::is_empty) {
            return Err(WakeError::Reference(
                "hace falta al menos una referencia y ninguna vacía".into(),
            ));
        }
        let refs: Vec<Vec<MfccVec>> = refs.iter().map(|r| normalize(r)).collect();
        // `refs` no está vacío (comprobado arriba): el 0 no se da.
        let ring_cap = refs.iter().map(Vec::len).max().unwrap_or(0);
        Ok(Self {
            refs,
            threshold,
            mfcc: Mfcc::new(),
            ring: Vec::with_capacity(ring_cap + FRAME_SAMPLES / HOP + 1),
            ring_cap,
            last: None,
            since_eval: 0,
            tail: Vec::with_capacity(ring_cap),
            prev_row: Vec::with_capacity(ring_cap),
            cur_row: Vec::with_capacity(ring_cap),
        })
    }

    /// Carga de 1 a `MAX_REFS` WAV (PCM 16 bits, mono, 16 kHz) de `dir`. Ignora lo que no es `.wav`
    /// y las subcarpetas. Una referencia inválida es un error: no se salta.
    pub fn load(dir: &Path, threshold: f32) -> Result<Self, WakeError> {
        check_threshold(threshold)?;
        let mut files = reference_files(dir)
            .map_err(|e| WakeError::Folder(format!("no se pudo listar: {e}")))?;
        if files.is_empty() || files.len() > MAX_REFS {
            return Err(WakeError::Folder(format!(
                "hay {} .wav y se admiten de 1 a {MAX_REFS}",
                files.len()
            )));
        }
        files.sort();
        let refs = files
            .iter()
            .map(|p| load_reference(p))
            .collect::<Result<Vec<_>, _>>()?;
        Self::new(refs, threshold)
    }

    /// Número de referencias cargadas (para el registro).
    pub fn refs_len(&self) -> usize {
        self.refs.len()
    }

    #[cfg(test)]
    fn ring_len(&self) -> usize {
        self.ring.len()
    }
}

impl WakeDetector for DtwDetector {
    fn feed(&mut self, frame: &[f32]) -> bool {
        debug_assert_eq!(
            frame.len(),
            FRAME_SAMPLES,
            "la trama debe medir FRAME_SAMPLES"
        );
        if frame.len() != FRAME_SAMPLES {
            return false;
        }
        self.mfcc.push(frame, &mut self.ring);
        if self.ring.len() > self.ring_cap {
            self.ring.drain(..self.ring.len() - self.ring_cap);
        }
        self.since_eval += 1;
        if self.last.is_some() && self.since_eval < EVAL_EVERY {
            // Trama sin evaluar: repite la decisión anterior; `Refractory` la cuenta una vez.
            return self.last.is_some_and(|s| s >= self.threshold);
        }
        let mut best: Option<f32> = None;
        for r in &self.refs {
            let Some(start) = self.ring.len().checked_sub(r.len()) else {
                continue;
            };
            normalize_into(&self.ring[start..], &mut self.tail);
            let s = dtw_normalized(r, &self.tail, &mut self.prev_row, &mut self.cur_row);
            best = Some(best.map_or(s, |b| b.max(s)));
        }
        self.last = best;
        if best.is_some() {
            self.since_eval = 0;
        }
        best.is_some_and(|s| s >= self.threshold)
    }

    fn reset(&mut self) {
        self.mfcc.reset();
        self.ring.clear();
        self.last = None;
        self.since_eval = 0;
    }

    /// `None` también tras `reset`. Sirve para calibrar el umbral.
    fn last_score(&self) -> Option<f32> {
        self.last
    }

    /// Sin puntuación (ventana corta) toda trama se evalúa; si no, solo la que acaba de evaluar.
    fn evaluated(&self) -> bool {
        self.last.is_none() || self.since_eval == 0
    }
}

fn check_threshold(threshold: f32) -> Result<(), WakeError> {
    // `contains` es falso con NaN.
    if WAKE_THRESHOLD_RANGE.contains(&threshold) {
        Ok(())
    } else {
        Err(WakeError::Threshold(threshold))
    }
}

/// Exige PCM entero de 16 bits, mono, `SAMPLE_RATE` y al menos una muestra. No convierte nada.
pub fn check_spec(spec: hound::WavSpec, duration: u32) -> Result<(), String> {
    if spec.sample_rate != SAMPLE_RATE
        || spec.channels != 1
        || spec.bits_per_sample != 16
        || spec.sample_format != hound::SampleFormat::Int
    {
        return Err(format!(
            "formato no admitido ({} Hz, {} canales, {} bits, {:?}); \
             hace falta WAV PCM de 16 bits, mono, 16000 Hz",
            spec.sample_rate, spec.channels, spec.bits_per_sample, spec.sample_format
        ));
    }
    if duration == 0 {
        return Err("el WAV está vacío".into());
    }
    Ok(())
}

/// Los `.wav` de `dir`, que son los que carga el detector: se ignora lo demás y las subcarpetas.
pub fn reference_files(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        // `file_type` no sigue enlaces: un enlace `.wav` entra y `read_owned` lo rechaza.
        if entry.file_type()?.is_dir() {
            continue;
        }
        let path = entry.path();
        if path
            .extension()
            .is_some_and(|x| x.eq_ignore_ascii_case("wav"))
        {
            files.push(path);
        }
    }
    Ok(files)
}

/// El criterio con el que `DtwDetector::load` acepta el contenido de una referencia (no mira el
/// dueño ni los permisos del archivo).
pub fn check_reference(wav: &[u8]) -> Result<(), String> {
    if wav.len() as u64 > MAX_REF_BYTES {
        return Err(format!("pasa de {MAX_REF_BYTES} bytes"));
    }
    reference_windows(wav).map(drop)
}

/// Lee, valida y recorta una referencia; da sus MFCC.
fn load_reference(path: &Path) -> Result<Vec<MfccVec>, WakeError> {
    // Por archivo: en Windows el dueño es un SID (`String`), que no es `Copy`.
    let owner = current_owner().map_err(WakeError::Reference)?;
    let bytes = read_owned(path, owner, MAX_REF_BYTES).map_err(WakeError::Reference)?;
    let name = path
        .file_name()
        .map_or_else(|| "?".into(), |n| n.to_string_lossy());
    let fail = |what: String| WakeError::Reference(format!("«{name}»: {what}"));
    reference_windows(&bytes).map_err(fail)
}

/// Valida y recorta el contenido de una referencia; da sus MFCC.
fn reference_windows(bytes: &[u8]) -> Result<Vec<MfccVec>, String> {
    let reader = hound::WavReader::new(Cursor::new(bytes))
        .map_err(|e| format!("no es un WAV legible: {e}"))?;
    check_spec(reader.spec(), reader.duration())?;
    let samples = reader
        .into_samples::<i16>()
        .map(|s| s.map(|v| f32::from(v) / 32768.0))
        .collect::<Result<Vec<f32>, _>>()
        .map_err(|e| format!("audio corrupto: {e}"))?;
    if samples.len() < WINDOW {
        return Err(format!(
            "demasiado corto: {} muestras y hacen falta al menos {WINDOW}",
            samples.len()
        ));
    }
    let (first, last) = voiced_windows(&samples).ok_or_else(|| {
        format!(
            "solo hay silencio o ruido: la voz no destaca al menos {NOISE_MARGIN_DB} dB del ruido \
             de fondo; graba más cerca del micrófono o con menos ruido"
        )
    })?;
    let n = last - first + 1;
    if !(MIN_REF_WINDOWS..=MAX_REF_WINDOWS).contains(&n) {
        return Err(format!(
            "tras recortar el silencio y el ruido de fondo dura {n} ventanas y se admiten de \
             {MIN_REF_WINDOWS} a {MAX_REF_WINDOWS}"
        ));
    }
    let windows = mfcc_all(&samples[first * HOP..last * HOP + WINDOW]);
    // Un tono alineado con el salto o un valor constante repiten la ventana: tras la CMN quedan
    // vectores nulos y la referencia no puntúa nada. Un tono no alineado varía por la fuga y pasa.
    let same = windows
        .windows(2)
        .filter(|p| {
            let d2: f32 = p[0].iter().zip(&p[1]).map(|(x, y)| (x - y) * (x - y)).sum();
            d2.sqrt() < SAME_WINDOW_NORM
        })
        .count();
    if same as f32 > MAX_SAME_FRACTION * (windows.len() - 1) as f32 {
        return Err(format!(
            "sin contenido espectral ({same} de {} ventanas repetidas): ¿un tono o un valor constante?",
            windows.len()
        ));
    }
    Ok(windows)
}

/// Primera y última ventana cuya energía alcanza el mayor de dos límites: `TRIM_DB` bajo el pico y
/// `NOISE_MARGIN_DB` sobre el suelo (percentil 10; ver abajo). `None` si todo es silencio o
/// ruido: nada supera el límite o este queda por encima del pico.
// shortcut: una referencia sin silencio ni ruido alrededor puede recortarse de más (el suelo sale de la propia palabra); medir el suelo solo en los extremos si el usuario recorta sus grabaciones a mano
fn voiced_windows(samples: &[f32]) -> Option<(usize, usize)> {
    let energy: Vec<f32> = samples
        .windows(WINDOW)
        .step_by(HOP)
        .map(|w| w.iter().map(|x| x * x).sum())
        .collect();
    let peak = energy.iter().copied().fold(0.0, f32::max);
    if peak <= 0.0 {
        return None;
    }
    let mut sorted = energy.clone();
    sorted.sort_by(f32::total_cmp);
    // El suelo, primero sin los ceros digitales (el relleno de `pw-record` no es el ruido); si así
    // nada destaca, con ellos: en una referencia limpia lo que no es cero es solo la palabra.
    // `sounding` no está vacío porque `peak > 0`.
    let sounding = &sorted[sorted.partition_point(|e| *e <= 0.0)..];
    let limit = [sounding[sounding.len() / 10], sorted[sorted.len() / 10]]
        .into_iter()
        .map(|noise| {
            (peak * 10f32.powf(-TRIM_DB / 10.0)).max(noise * 10f32.powf(NOISE_MARGIN_DB / 10.0))
        })
        .find(|limit| *limit <= peak)?;
    let first = energy.iter().position(|e| *e >= limit)?;
    let last = energy.iter().rposition(|e| *e >= limit)?;
    Some((first, last))
}

fn normalize(seq: &[MfccVec]) -> Vec<MfccVec> {
    let mut out = Vec::with_capacity(seq.len());
    normalize_into(seq, &mut out);
    out
}

/// CMN sobre la secuencia y cada vector a norma 1, en `out`. Un vector nulo tras la CMN (silencio
/// exacto) se queda nulo: su distancia a todo es 1, sin NaN.
fn normalize_into(seq: &[MfccVec], out: &mut Vec<MfccVec>) {
    let mut mean = [0.0f32; N_MFCC];
    for v in seq {
        for (m, x) in mean.iter_mut().zip(v) {
            *m += x;
        }
    }
    let n = seq.len().max(1) as f32;
    mean.iter_mut().for_each(|m| *m /= n);
    out.clear();
    out.extend(seq.iter().map(|v| {
        let mut o = [0.0f32; N_MFCC];
        for ((o, x), m) in o.iter_mut().zip(v).zip(&mean) {
            *o = x - m;
        }
        let norm = o.iter().map(|x| x * x).sum::<f32>().sqrt();
        if norm > 0.0 {
            o.iter_mut().for_each(|x| *x /= norm);
        }
        o
    }));
}

/// Puntuación DTW en [.., 1] entre dos secuencias de MFCC (1 = idénticas): CMN en cada una,
/// vectores a norma 1, distancia 1 - coseno, DTW symmetric2 con banda de Sakoe-Chiba de
/// `max(len)/4`, coste dividido entre `len(a) + len(b)`. Simétrica en sus argumentos.
// Solo en pruebas: el detector normaliza cada referencia una vez y llama a `dtw_normalized`.
#[cfg(test)]
pub(crate) fn dtw_score(a: &[MfccVec], b: &[MfccVec]) -> f32 {
    dtw_normalized(
        &normalize(a),
        &normalize(b),
        &mut Vec::new(),
        &mut Vec::new(),
    )
}

/// `dtw_score` sobre secuencias ya normalizadas; `prev` y `cur` son búferes reutilizables.
fn dtw_normalized(a: &[MfccVec], b: &[MfccVec], prev: &mut Vec<f32>, cur: &mut Vec<f32>) -> f32 {
    let (la, lb) = (a.len(), b.len());
    if la == 0 || lb == 0 {
        return f32::NEG_INFINITY;
    }
    // La banda cubre al menos la diferencia de longitudes, para que el final sea alcanzable.
    let band = (la.max(lb) / 4).max(la.abs_diff(lb));
    let dist = |i: usize, j: usize| 1.0 - a[i].iter().zip(&b[j]).map(|(x, y)| x * y).sum::<f32>();
    prev.clear();
    prev.resize(lb, f32::INFINITY);
    cur.clear();
    cur.resize(lb, f32::INFINITY);
    for i in 0..la {
        cur.fill(f32::INFINITY);
        for j in i.saturating_sub(band)..=(i + band).min(lb - 1) {
            let d = dist(i, j);
            cur[j] = if i == 0 && j == 0 {
                2.0 * d
            } else {
                let diag = if i > 0 && j > 0 {
                    prev[j - 1] + 2.0 * d
                } else {
                    f32::INFINITY
                };
                let up = if i > 0 { prev[j] + d } else { f32::INFINITY };
                let left = if j > 0 { cur[j - 1] + d } else { f32::INFINITY };
                diag.min(up).min(left)
            };
        }
        std::mem::swap(prev, cur);
    }
    1.0 - prev[lb - 1] / (la + lb) as f32
}

/// Filtro refractario puro: convierte detecciones en bruto en activaciones. No lee el reloj.
///
/// La marca `at` de cada detección es un contador de muestras MONÓTONO (no decreciente) del flujo,
/// tomado al FINAL de la trama en la que `feed` devolvió `true` (muestras alimentadas hasta esa
/// trama, incluida). Si el contador vuelve a empezar, hay que llamar a `reset` (si no, la primera
/// marca menor que la última aceptada se acepta igual: ver `accept`).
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
    /// Una marca anterior a la última aceptada significa que el contador volvió a empezar sin
    /// `reset`: se trata como la primera (se acepta y pasa a ser la última). Rechazarla dejaría la
    /// voz sorda sin rastro hasta que el contador nuevo alcanzara al viejo.
    #[must_use]
    pub fn accept(&mut self, at: u64) -> bool {
        let is_new = self.last_accepted.is_none_or(|last| {
            at.checked_sub(last)
                .is_none_or(|elapsed| elapsed >= self.window)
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

/// Compuerta de la activación (#147): acepta tras `hits_needed` observaciones seguidas con detección
/// Y voz. Cualquier observación sin una de las dos reinicia la cuenta. Pura: no lee el reloj.
#[derive(Debug, Clone)]
pub struct WakeGate {
    needed: u32,
    run: u32,
}

impl WakeGate {
    #[must_use]
    pub fn new(hits_needed: u32) -> Self {
        Self {
            needed: hits_needed,
            run: 0,
        }
    }

    /// `true` si esta observación completa los aciertos seguidos que se piden.
    pub fn observe(&mut self, detected: bool, voice: bool) -> bool {
        if !(detected && voice) {
            self.run = 0;
            return false;
        }
        self.run = self.run.saturating_add(1);
        if self.run < self.needed {
            return false;
        }
        self.run = 0;
        true
    }

    /// Olvida la cuenta (flujo nuevo).
    pub fn reset(&mut self) {
        self.run = 0;
    }
}

/// Tramas que guarda la compuerta para calentar el VAD cuando el detector acierta (~320 ms).
const GATE_RING: usize = 10;
/// Evaluaciones seguidas sin detección tras las que la compuerta suelta el VAD (~2 s a 1 de cada
/// `EVAL_EVERY` tramas): en reposo no hay Silero ni ONNX Runtime cargados (CC-01, AR-18).
const VAD_IDLE_EVALS: u32 = 30;

/// Detector de «Dayana» con compuerta (#147): el de dentro solo vale si, además, el VAD oye voz en
/// la misma trama y ocurre `CONFIRM_HITS` veces seguidas. Evita las activaciones con música.
///
/// El VAD solo corre en ráfagas: cuando `inner` acierta se le pasan las últimas tramas guardadas
/// y, mientras siga acertando, las que van llegando. Sin aciertos no se le llama y se suelta.
pub struct VoiceGated {
    inner: Box<dyn WakeDetector>,
    vad: Box<dyn SpeechDetector>,
    gate: WakeGate,
    /// Las últimas `GATE_RING` tramas, la más reciente al final.
    ring: VecDeque<Vec<f32>>,
    /// Tramas llegadas desde la última que se le pasó al VAD (la actual incluida).
    pending: usize,
    /// El VAD lleva estado de un flujo en curso (no se ha soltado ni reiniciado).
    warm: bool,
    /// Evaluaciones seguidas sin detección desde la última ráfaga.
    idle: u32,
    /// El último `is_speech` falló: el aviso va solo en la transición, no por trama.
    vad_failing: bool,
}

impl VoiceGated {
    #[must_use]
    pub fn new(inner: Box<dyn WakeDetector>, vad: Box<dyn SpeechDetector>) -> Self {
        Self {
            inner,
            vad,
            gate: WakeGate::new(CONFIRM_HITS),
            ring: VecDeque::with_capacity(GATE_RING),
            pending: 0,
            warm: false,
            idle: 0,
            vad_failing: false,
        }
    }

    fn push_ring(&mut self, frame: &[f32]) {
        let mut buf = if self.ring.len() == GATE_RING {
            self.ring.pop_front().unwrap_or_default()
        } else {
            Vec::with_capacity(FRAME_SAMPLES)
        };
        buf.clear();
        buf.extend_from_slice(frame);
        self.ring.push_back(buf);
        self.pending = self.pending.saturating_add(1);
    }

    /// ¿Hay voz en la trama actual? Calienta el VAD con las tramas que no ha visto (todo el anillo
    /// si arranca de cero o se perdieron tramas). Un fallo cuenta como sin voz: falla cerrado.
    fn voice_now(&mut self) -> bool {
        let n = if self.warm && self.pending <= self.ring.len() {
            self.pending
        } else {
            self.vad.reset();
            self.ring.len()
        };
        self.pending = 0;
        // Solo cuenta el veredicto de la trama actual (la última): las del anillo son para que el
        // VAD tenga contexto, y un fallo en una vieja no debe tumbar la ráfaga.
        let mut last = Ok(false);
        for f in self.ring.iter().skip(self.ring.len() - n) {
            last = self.vad.is_speech(f);
        }
        note_vad(&mut self.vad_failing, &last);
        self.warm = last.is_ok();
        matches!(last, Ok(true))
    }

    /// Una evaluación sin detección: tras `VAD_IDLE_EVALS` seguidas suelta el VAD.
    fn idle_tick(&mut self) {
        if !self.warm {
            return;
        }
        self.idle += 1;
        if self.idle >= VAD_IDLE_EVALS {
            self.vad.release();
            self.warm = false;
        }
    }
}

/// Deja rastro del fallo del VAD solo al empezar y al acabar (una línea, no una por trama).
fn note_vad(failing: &mut bool, res: &Result<bool, crate::vad::VadError>) {
    match res {
        Err(e) if !*failing => {
            tracing::warn!("voz: el VAD de la compuerta falla, «Dayana» no se acepta: {e}");
            *failing = true;
        }
        Ok(_) if *failing => {
            tracing::info!("voz: el VAD de la compuerta vuelve a responder");
            *failing = false;
        }
        _ => {}
    }
}

impl WakeDetector for VoiceGated {
    fn feed(&mut self, frame: &[f32]) -> bool {
        self.push_ring(frame);
        let detected = self.inner.feed(frame);
        // Una trama sin evaluación nueva repite el veredicto anterior: no suma ni reinicia.
        if !self.inner.evaluated() {
            return false;
        }
        if !detected {
            self.idle_tick();
            return self.gate.observe(false, false);
        }
        self.idle = 0;
        let voice = self.voice_now();
        self.gate.observe(true, voice)
    }

    fn reset(&mut self) {
        self.inner.reset();
        self.vad.reset();
        self.gate.reset();
        self.ring.clear();
        self.pending = 0;
        self.warm = false;
        self.idle = 0;
    }

    fn last_score(&self) -> Option<f32> {
        self.inner.last_score()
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

    /// M11: el contador volvió a empezar sin `reset`; la marca menor se acepta como la primera y la
    /// ventana se mide ya desde ella.
    #[test]
    fn marca_que_retrocede_se_acepta_como_la_primera() {
        let mut r = Refractory::new(REFRACTORY_SAMPLES);
        assert!(r.accept(5 * REFRACTORY_SAMPLES));
        assert!(r.accept(5 * REFRACTORY_SAMPLES - 1), "una menor que N");
        assert!(
            !r.accept(6 * REFRACTORY_SAMPLES - 2),
            "dentro de la ventana nueva"
        );
        assert!(
            r.accept(6 * REFRACTORY_SAMPLES - 1),
            "el borde de la ventana nueva"
        );
    }

    // ---- lo que usa `dayana --record-wake` (#119) ----

    #[test]
    fn check_reference_acepta_la_palabra_y_rechaza_lo_que_la_carga_rechazaria() {
        let take = |samples: &[f32]| crate::wav::wav_bytes(samples, SAMPLE_RATE).expect("cabe");
        let good = [silence(0.4), word(), silence(0.6)].concat();
        check_reference(&take(&good)).expect("vale");
        for (bad, why) in [
            (silence(2.0), "silencio"),
            (
                [silence(0.2), chirp(300.0, 3000.0, 1.6, 0.5), silence(0.2)].concat(),
                "ventanas",
            ),
        ] {
            let e = check_reference(&take(&bad)).expect_err(why);
            assert!(e.contains(why), "{why}: {e}");
        }
        assert!(check_reference(b"no es un wav").is_err());
        let huge = check_reference(&take(&silence(5.0))).expect_err("pasa del tope");
        assert!(huge.contains("bytes"), "{huge}");
    }

    #[test]
    fn reference_files_solo_da_los_wav_y_no_las_carpetas() {
        let dir = std::env::temp_dir().join(format!("dayana-reffiles-{}", std::process::id()));
        fs::create_dir_all(dir.join("sub.wav")).expect("carpetas");
        for name in ["a.wav", "B.WAV", "c.tmp", "d.txt"] {
            fs::write(dir.join(name), b"x").expect("archivo");
        }
        let mut names: Vec<_> = reference_files(&dir)
            .expect("lista")
            .iter()
            .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .collect();
        names.sort();
        fs::remove_dir_all(&dir).expect("limpiar");
        assert_eq!(names, ["B.WAV", "a.wav"]);
    }

    // ---- detector MFCC + DTW (F3-U04a) ----

    use crate::mfcc::mfcc_all;
    use std::f64::consts::PI;
    use std::fs;
    use std::io::Cursor;
    #[cfg(unix)]
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::PathBuf;

    const THRESHOLD: f32 = 0.7;

    /// Barrido de tonos lineal de `f0` a `f1` Hz: la «palabra» sintética.
    fn chirp(f0: f64, f1: f64, secs: f64, amp: f32) -> Vec<f32> {
        let n = (secs * f64::from(SAMPLE_RATE)) as usize;
        (0..n)
            .map(|i| {
                let t = i as f64 / f64::from(SAMPLE_RATE);
                let phase = 2.0 * PI * (f0 * t + (f1 - f0) * t * t / (2.0 * secs));
                amp * phase.sin() as f32
            })
            .collect()
    }

    fn silence(secs: f64) -> Vec<f32> {
        vec![0.0; (secs * f64::from(SAMPLE_RATE)) as usize]
    }

    fn word() -> Vec<f32> {
        chirp(300.0, 3000.0, 1.0, 0.5)
    }

    fn detector() -> DtwDetector {
        DtwDetector::new(vec![mfcc_all(&word())], THRESHOLD).unwrap()
    }

    /// Alimenta `signal` en tramas de 512 (la última, rellena de ceros) y da los índices de trama con `true`.
    fn hits(det: &mut impl WakeDetector, signal: &[f32]) -> Vec<usize> {
        let mut out = Vec::new();
        for (i, c) in signal.chunks(FRAME_SAMPLES).enumerate() {
            let mut frame = c.to_vec();
            frame.resize(FRAME_SAMPLES, 0.0);
            if det.feed(&frame) {
                out.push(i);
            }
        }
        out
    }

    fn concat(parts: &[&[f32]]) -> Vec<f32> {
        parts.concat()
    }

    // DTW

    #[test]
    fn dtw_de_una_secuencia_consigo_misma_da_1() {
        let a = mfcc_all(&word());
        assert!((dtw_score(&a, &a) - 1.0).abs() < 1e-4);
    }

    #[test]
    fn dtw_la_version_estirada_puntua_mas_que_una_distinta() {
        let a = mfcc_all(&word());
        let stretched = mfcc_all(&chirp(300.0, 3000.0, 1.1, 0.5));
        let other = mfcc_all(&chirp(3000.0, 300.0, 1.0, 0.5));
        let (s, o) = (dtw_score(&a, &stretched), dtw_score(&a, &other));
        assert!(s > o, "estirada {s} <= distinta {o}");
        assert!(
            s >= THRESHOLD,
            "la estirada debe superar el umbral de prueba: {s}"
        );
        assert!(o < THRESHOLD, "la distinta no debe superarlo: {o}");
    }

    #[test]
    fn dtw_es_simetrica() {
        let a = mfcc_all(&word());
        let b = mfcc_all(&chirp(300.0, 3000.0, 1.1, 0.5));
        assert!((dtw_score(&a, &b) - dtw_score(&b, &a)).abs() < 1e-5);
    }

    // detector

    #[test]
    fn detecta_la_palabra_al_30_por_ciento_y_un_10_por_ciento_mas_lenta() {
        let slow = chirp(300.0, 3000.0, 1.1, 0.15);
        let stream = concat(&[&silence(1.0), &slow, &silence(1.0)]);
        assert!(!hits(&mut detector(), &stream).is_empty());
    }

    #[test]
    fn un_barrido_que_baja_nunca_detecta() {
        let down = chirp(3000.0, 300.0, 1.0, 0.5);
        let stream = concat(&[&silence(1.0), &down, &silence(1.0)]);
        assert!(hits(&mut detector(), &stream).is_empty());
    }

    #[test]
    fn solo_silencio_nunca_detecta() {
        assert!(hits(&mut detector(), &silence(5.0)).is_empty());
    }

    #[test]
    fn la_parte_del_flujo_sin_la_palabra_no_detecta() {
        let stream = concat(&[&silence(2.0), &word(), &silence(2.0)]);
        let start = 2 * SAMPLE_RATE as usize / FRAME_SAMPLES;
        let end = 3 * SAMPLE_RATE as usize / FRAME_SAMPLES + 10; // el final de la palabra + ~0,3 s
        let h = hits(&mut detector(), &stream);
        assert!(!h.is_empty());
        assert!(h.iter().all(|i| (start..=end).contains(i)), "{h:?}");
    }

    #[test]
    fn last_score_es_none_al_inicio_y_coincide_con_feed() {
        let mut d = detector();
        assert_eq!(d.last_score(), None);
        let stream = concat(&[&silence(1.0), &word(), &silence(0.5)]);
        let mut seen = false;
        for c in stream.as_chunks::<FRAME_SAMPLES>().0 {
            let hit = d.feed(c);
            if let Some(s) = d.last_score() {
                seen = true;
                assert_eq!(hit, s >= THRESHOLD, "feed y last_score discrepan: {s}");
            } else {
                assert!(!hit);
            }
        }
        assert!(seen, "tras 1 s de audio debe haber puntuación");
    }

    /// MA-07: el trait da la puntuación del DTW (el llamador solo ve `&dyn WakeDetector`).
    #[test]
    fn last_score_por_el_trait_coincide_con_la_del_detector() {
        let mut d = detector();
        let stream = concat(&[&silence(1.0), &word(), &silence(0.5)]);
        let mut seen = false;
        for c in stream.as_chunks::<FRAME_SAMPLES>().0 {
            d.feed(c);
            let own = d.last_score();
            let dynd: &dyn WakeDetector = &d;
            assert_eq!(dynd.last_score(), own);
            seen |= own.is_some();
        }
        assert!(seen, "debía haber puntuación por el trait");
    }

    /// MA-07: un detector que no puntúa no obliga a implementar `last_score`.
    #[test]
    fn un_detector_sin_puntuacion_da_none_por_defecto() {
        struct Mudo;
        impl WakeDetector for Mudo {
            fn feed(&mut self, _frame: &[f32]) -> bool {
                false
            }
            fn reset(&mut self) {}
        }
        assert_eq!(Mudo.last_score(), None);
    }

    #[test]
    fn reset_descarta_media_palabra() {
        let w = word();
        let half = w.len() / 2 / FRAME_SAMPLES * FRAME_SAMPLES;
        let (first, second) = w.split_at(half);
        let tail = silence(1.5);
        // Control: sin reset, la palabra completa detecta.
        let whole = concat(&[&silence(1.0), first, second, &tail]);
        assert!(!hits(&mut detector(), &whole).is_empty());

        let mut d = detector();
        assert!(hits(&mut d, &concat(&[&silence(1.0), first])).is_empty());
        d.reset();
        assert_eq!(d.last_score(), None);
        assert!(hits(&mut d, &concat(&[second, &tail])).is_empty());
        // Tras el reset, la palabra entera sí detecta.
        assert!(!hits(&mut d, &concat(&[&silence(1.0), &w, &silence(0.5)])).is_empty());
    }

    #[test]
    #[cfg_attr(debug_assertions, should_panic(expected = "FRAME_SAMPLES"))]
    fn una_trama_que_no_mide_512_es_falso_en_release_y_assert_en_debug() {
        let mut d = detector();
        assert!(!d.feed(&[0.1; 100]));
    }

    // load

    /// Carpeta temporal propia, borrada al terminar.
    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> TempDir {
            let dir =
                std::env::temp_dir().join(format!("dayana-wake-{tag}-{}", std::process::id()));
            fs::remove_dir_all(&dir).ok();
            fs::create_dir_all(&dir).unwrap();
            TempDir(dir)
        }

        fn file(&self, name: &str, content: &[u8], mode: u32) -> PathBuf {
            let p = self.0.join(name);
            fs::write(&p, content).unwrap();
            // En Windows no hay modo (los permisos son ACL, W-04c).
            #[cfg(unix)]
            fs::set_permissions(&p, fs::Permissions::from_mode(mode)).unwrap();
            #[cfg(not(unix))]
            let _ = mode;
            p
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).ok();
        }
    }

    /// WAV en memoria con el formato pedido (cada muestra se repite por canal).
    fn wav(rate: u32, channels: u16, bits: u16, samples: &[f32]) -> Vec<u8> {
        let spec = hound::WavSpec {
            channels,
            sample_rate: rate,
            bits_per_sample: bits,
            sample_format: hound::SampleFormat::Int,
        };
        let mut buf = Cursor::new(Vec::new());
        let mut w = hound::WavWriter::new(&mut buf, spec).unwrap();
        for s in samples {
            for _ in 0..channels {
                if bits == 16 {
                    w.write_sample((s * 32767.0) as i16).unwrap();
                } else {
                    w.write_sample((s * 127.0) as i8).unwrap();
                }
            }
        }
        w.finalize().unwrap();
        buf.into_inner()
    }

    fn good_wav() -> Vec<u8> {
        wav(
            16_000,
            1,
            16,
            &concat(&[&silence(0.4), &word(), &silence(0.4)]),
        )
    }

    /// `load` debe fallar con un `WakeError` cuyo texto no lleva la ruta de la carpeta.
    fn assert_load_err(d: &TempDir) {
        match DtwDetector::load(&d.0, THRESHOLD) {
            Ok(_) => panic!("load debía fallar"),
            Err(e) => {
                let msg = e.to_string();
                assert!(!msg.is_empty());
                assert!(
                    !msg.contains(d.0.to_str().unwrap()),
                    "la ruta no va en el mensaje: {msg}"
                );
            }
        }
    }

    #[test]
    fn load_con_una_referencia_valida_recorta_el_silencio_y_detecta() {
        let d = TempDir::new("ok");
        d.file("dayana.wav", &good_wav(), 0o600);
        let mut det = DtwDetector::load(&d.0, THRESHOLD).unwrap();
        let stream = concat(&[&silence(1.0), &word(), &silence(1.0)]);
        assert!(!hits(&mut det, &stream).is_empty());
    }

    #[test]
    fn load_ignora_lo_que_no_es_wav_y_las_subcarpetas() {
        let d = TempDir::new("ignora");
        d.file("dayana.wav", &good_wav(), 0o600);
        d.file("notas.txt", b"no soy audio", 0o600);
        d.file("sin-extension", b"nada", 0o600);
        fs::create_dir(d.0.join("sub")).unwrap();
        fs::write(d.0.join("sub").join("otra.wav"), b"basura").unwrap();
        assert!(DtwDetector::load(&d.0, THRESHOLD).is_ok());
    }

    #[test]
    fn load_admite_hasta_ocho_referencias() {
        let d = TempDir::new("ocho");
        for i in 0..8 {
            d.file(&format!("r{i}.wav"), &good_wav(), 0o600);
        }
        assert!(DtwDetector::load(&d.0, THRESHOLD).is_ok());
    }

    #[test]
    fn load_falla_si_la_carpeta_no_existe() {
        let d = TempDir::new("noexiste");
        let missing = d.0.join("fantasma");
        let msg = DtwDetector::load(&missing, THRESHOLD)
            .err()
            .unwrap()
            .to_string();
        assert!(!msg.contains(missing.to_str().unwrap()), "{msg}");
    }

    #[test]
    fn load_falla_sin_ningun_wav() {
        let d = TempDir::new("cero");
        d.file("notas.txt", b"x", 0o600);
        assert_load_err(&d);
    }

    #[test]
    fn load_falla_con_nueve_wav() {
        let d = TempDir::new("nueve");
        for i in 0..9 {
            d.file(&format!("r{i}.wav"), &good_wav(), 0o600);
        }
        assert_load_err(&d);
    }

    #[test]
    fn load_falla_si_un_archivo_pasa_de_128_kib() {
        let d = TempDir::new("grande");
        let big = wav(16_000, 1, 16, &chirp(300.0, 3000.0, 5.0, 0.5));
        assert!(big.len() as u64 > MAX_REF_BYTES);
        d.file("grande.wav", &big, 0o600);
        assert_load_err(&d);
    }

    #[test]
    fn load_falla_con_otro_formato() {
        let w = word();
        for (tag, rate, ch, bits) in [
            ("44k", 44_100, 1, 16),
            ("estereo", 16_000, 2, 16),
            ("8bits", 16_000, 1, 8),
        ] {
            let d = TempDir::new(tag);
            d.file("r.wav", &wav(rate, ch, bits, &w), 0o600);
            assert_load_err(&d);
        }
    }

    #[test]
    fn load_falla_con_bytes_corruptos() {
        let d = TempDir::new("corrupto");
        let mut bytes = good_wav();
        bytes.truncate(60);
        d.file("trunco.wav", &bytes, 0o600);
        assert_load_err(&d);
        let d = TempDir::new("basura");
        d.file(
            "basura.wav",
            b"RIFF....WAVEfmt basura que no es audio",
            0o600,
        );
        assert_load_err(&d);
    }

    #[cfg(unix)]
    #[test]
    fn load_falla_con_un_enlace_simbolico() {
        let d = TempDir::new("enlace");
        let t = TempDir::new("enlace-destino");
        let real = t.file("real.wav", &good_wav(), 0o600);
        symlink(&real, d.0.join("link.wav")).unwrap();
        assert_load_err(&d);
    }

    #[cfg(unix)]
    #[test]
    fn load_falla_con_modo_0664() {
        let d = TempDir::new("modo");
        d.file("r.wav", &good_wav(), 0o664);
        assert_load_err(&d);
    }

    #[cfg(unix)]
    #[test]
    fn una_referencia_invalida_impide_cargar_aunque_haya_otras_buenas() {
        let d = TempDir::new("mezcla");
        d.file("buena.wav", &good_wav(), 0o600);
        d.file("mala.wav", &good_wav(), 0o664);
        assert_load_err(&d);
    }

    // En Windows no hay modo 0664: la referencia mala es un `.wav` corrupto.
    #[cfg(windows)]
    #[test]
    fn una_referencia_invalida_impide_cargar_aunque_haya_otras_buenas_en_windows() {
        let d = TempDir::new("mezcla-w");
        d.file("buena.wav", &good_wav(), 0);
        d.file("mala.wav", b"esto no es un wav", 0);
        assert_load_err(&d);
    }

    #[test]
    fn load_falla_si_la_referencia_es_solo_silencio() {
        let d = TempDir::new("silencio");
        d.file("r.wav", &wav(16_000, 1, 16, &silence(1.0)), 0o600);
        assert_load_err(&d);
    }

    #[test]
    fn load_falla_si_tras_el_recorte_pasa_de_150_ventanas() {
        let d = TempDir::new("larga");
        d.file(
            "r.wav",
            &wav(16_000, 1, 16, &chirp(300.0, 3000.0, 2.0, 0.5)),
            0o600,
        );
        assert_load_err(&d);
    }

    #[test]
    fn load_falla_si_tras_el_recorte_queda_menos_de_30_ventanas() {
        let d = TempDir::new("corta");
        let s = concat(&[
            &silence(0.5),
            &chirp(300.0, 3000.0, 0.2, 0.5),
            &silence(0.5),
        ]);
        d.file("r.wav", &wav(16_000, 1, 16, &s), 0o600);
        assert_load_err(&d);
    }

    /// Con grabaciones reales (P-20): `DAYANA_WAKE_DATA=<carpeta>` con `entrenamiento/`, `positivos/`
    /// y `parecidas/`; el umbral sale de `DAYANA_WAKE_THRESHOLD` (`DEFAULT_WAKE_THRESHOLD` si falta).
    #[test]
    #[ignore = "necesita las grabaciones de P-20 en DAYANA_WAKE_DATA"]
    fn real_un_dayana_detecta_y_una_palabra_parecida_no() {
        let base =
            PathBuf::from(std::env::var("DAYANA_WAKE_DATA").expect("falta DAYANA_WAKE_DATA"));
        let threshold =
            std::env::var("DAYANA_WAKE_THRESHOLD").map_or(DEFAULT_WAKE_THRESHOLD, |v| {
                v.parse()
                    .unwrap_or_else(|_| panic!("DAYANA_WAKE_THRESHOLD no es un número: {v:?}"))
            });
        let detected = |dir: &str, file: &Path| {
            let mut det = DtwDetector::load(&base.join("entrenamiento"), threshold).unwrap();
            let samples: Vec<f32> = hound::WavReader::open(file)
                .unwrap()
                .samples::<i16>()
                .map(|s| f32::from(s.unwrap()) / 32768.0)
                .collect();
            let padded = concat(&[&silence(1.0), &samples, &silence(1.0)]);
            let hit = !hits(&mut det, &padded).is_empty();
            eprintln!("{dir}/{}: {hit}", file.display());
            hit
        };
        let wavs = |dir: &str| -> Vec<PathBuf> {
            fs::read_dir(base.join(dir))
                .unwrap()
                .map(|e| e.unwrap().path())
                .filter(|p| p.extension().is_some_and(|x| x == "wav"))
                .collect()
        };
        for f in wavs("positivos") {
            assert!(detected("positivos", &f), "debía detectar {f:?}");
        }
        for f in wavs("parecidas") {
            assert!(!detected("parecidas", &f), "no debía detectar {f:?}");
        }
    }

    // ---- ronda 1 de la G2 (PT) ----

    /// Ruido de signo aleatorio y amplitud fija: cada muestra aporta `amp²` de energía.
    fn binary_noise(n: usize, amp: f32, seed: u32) -> Vec<f32> {
        let mut x = seed;
        (0..n)
            .map(|_| {
                x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                if x & 0x8000_0000 == 0 { amp } else { -amp }
            })
            .collect()
    }

    fn load_one(tag: &str, samples: &[f32]) -> Result<DtwDetector, WakeError> {
        let d = TempDir::new(tag);
        d.file("r.wav", &wav(16_000, 1, 16, samples), 0o600);
        DtwDetector::load(&d.0, THRESHOLD)
    }

    /// Vector con `sign` en c1 y el resto a 0: tras CMN y norma queda en ±c1.
    fn unit(sign: f32) -> MfccVec {
        let mut v = [0.0; 12];
        v[0] = sign;
        v
    }

    fn seq(signs: &[f32]) -> Vec<MfccVec> {
        signs.iter().map(|s| unit(*s)).collect()
    }

    // umbral

    #[test]
    fn el_umbral_por_defecto_esta_en_el_rango() {
        assert!(WAKE_THRESHOLD_RANGE.contains(&DEFAULT_WAKE_THRESHOLD));
        assert_eq!(WAKE_THRESHOLD_RANGE, 0.30..=0.95);
    }

    #[test]
    fn new_y_load_rechazan_un_umbral_fuera_de_rango_o_nan() {
        for t in [0.29, 0.951, f32::NAN, -1.0, f32::INFINITY] {
            assert!(
                matches!(
                    DtwDetector::new(vec![mfcc_all(&word())], t),
                    Err(WakeError::Threshold(_))
                ),
                "new con {t}"
            );
            let d = TempDir::new("umbral");
            d.file("r.wav", &good_wav(), 0o600);
            assert!(
                matches!(DtwDetector::load(&d.0, t), Err(WakeError::Threshold(_))),
                "load con {t}"
            );
        }
        for t in [0.30, 0.95] {
            assert!(DtwDetector::new(vec![mfcc_all(&word())], t).is_ok(), "{t}");
        }
    }

    #[test]
    fn new_sin_referencias_o_con_una_vacia_es_error() {
        assert!(matches!(
            DtwDetector::new(vec![], THRESHOLD),
            Err(WakeError::Reference(_))
        ));
        assert!(matches!(
            DtwDetector::new(vec![mfcc_all(&word()), vec![]], THRESHOLD),
            Err(WakeError::Reference(_))
        ));
    }

    // referencias degeneradas

    #[test]
    fn load_rechaza_un_tono_o_un_valor_constante() {
        let tone: Vec<f32> = (0..16_000)
            .map(|i| 0.5 * (2.0 * PI * 1000.0 * i as f64 / 16_000.0).sin() as f32)
            .collect();
        // Con silencio alrededor: una señal plana sola tiene la energía del suelo y ya cae antes
        // como «solo hay silencio o ruido» (NOISE_MARGIN_DB); aquí se prueba el control espectral.
        for (tag, x) in [("tono", tone), ("constante", vec![0.3; 16_000])] {
            let x = concat(&[&silence(0.4), &x, &silence(0.4)]);
            let msg = load_one(tag, &x).err().unwrap().to_string();
            assert!(msg.contains("sin contenido espectral"), "{tag}: {msg}");
        }
    }

    #[test]
    fn load_rechaza_menos_de_400_muestras_como_demasiado_corto() {
        let msg = load_one("corto400", &binary_noise(399, 0.5, 1))
            .err()
            .unwrap()
            .to_string();
        assert!(msg.contains("demasiado corto"), "{msg}");
    }

    // CMN y DTW

    #[test]
    fn dtw_ignora_un_desplazamiento_constante_por_la_cmn() {
        let a = mfcc_all(&word());
        let shifted: Vec<MfccVec> = a
            .iter()
            .map(|v| std::array::from_fn(|k| v[k] + 5.0 + k as f32))
            .collect();
        assert!((dtw_score(&a, &shifted) - 1.0).abs() < 1e-4);
    }

    #[test]
    fn dtw_da_el_valor_exacto_calculado_a_mano() {
        // a: 4 «+» y 4 «−»; b: 1 «+» y 7 «−». Banda 8/4 = 2. En la fila 3 (a = +) toda celda de
        // la banda tiene b = −, d = 2, y solo se llega por la diagonal desde (2,0): coste 2·2 = 4.
        // Puntuación 1 − 4/16 = 0,75. Con banda 0 o /16: 1 − 12/16 = 0,25; sin límite: 1; con
        // peso 1 en la diagonal: 1 − 2/16 = 0,875.
        let a = seq(&[1.0, 1.0, 1.0, 1.0, -1.0, -1.0, -1.0, -1.0]);
        let b = seq(&[1.0, -1.0, -1.0, -1.0, -1.0, -1.0, -1.0, -1.0]);
        assert!(
            (dtw_score(&a, &b) - 0.75).abs() < 1e-6,
            "{}",
            dtw_score(&a, &b)
        );
        assert!((dtw_score(&b, &a) - 0.75).abs() < 1e-6);
    }

    #[test]
    fn dtw_con_longitudes_distintas_alcanza_el_final() {
        // 2 contra 4: la banda 4/4 = 1 no llega a (1,3); con |2 − 4| = 2 sí, y el camino es exacto.
        let a = seq(&[1.0, -1.0]);
        let b = seq(&[1.0, 1.0, -1.0, -1.0]);
        assert_eq!(dtw_score(&a, &b), 1.0);
        assert_eq!(dtw_score(&b, &a), 1.0);
    }

    // detector

    #[test]
    fn con_dos_referencias_de_longitud_distinta_gana_la_mejor() {
        let low = mfcc_all(&chirp(3000.0, 300.0, 0.6, 0.5));
        let high = mfcc_all(&word());
        assert!(low.len() < high.len());
        let stream = concat(&[&silence(1.0), &word(), &silence(1.0)]);
        // Control: la baja sola no detecta.
        let mut only_low = DtwDetector::new(vec![low.clone()], THRESHOLD).unwrap();
        assert!(hits(&mut only_low, &stream).is_empty());
        let mut both = DtwDetector::new(vec![low, high], THRESHOLD).unwrap();
        assert!(!hits(&mut both, &stream).is_empty());
    }

    #[test]
    fn el_anillo_no_pasa_de_la_referencia_mas_larga() {
        let mut d = detector();
        let cap = mfcc_all(&word()).len();
        hits(&mut d, &binary_noise(5 * SAMPLE_RATE as usize, 0.3, 7));
        assert_eq!(d.ring_len(), cap);
    }

    #[test]
    fn reset_deja_el_detector_como_nuevo() {
        let stream = concat(&[&silence(0.5), &word(), &silence(0.5)]);
        let scores = |d: &mut DtwDetector| -> Vec<Option<f32>> {
            stream
                .as_chunks::<FRAME_SAMPLES>()
                .0
                .iter()
                .map(|c| {
                    d.feed(c);
                    d.last_score()
                })
                .collect()
        };
        let fresh = scores(&mut detector());
        let mut used = detector();
        // Medio segundo de ruido y una trama: deja ventanas y muestras pendientes en el MFCC.
        hits(&mut used, &binary_noise(8_000 + 300, 0.3, 3));
        used.reset();
        assert_eq!(scores(&mut used), fresh);
    }

    // load (MEDIO)

    #[test]
    fn load_admite_la_extension_en_mayusculas_e_ignora_una_carpeta_x_wav() {
        let d = TempDir::new("mayus");
        d.file("DAYANA.WAV", &good_wav(), 0o600);
        fs::create_dir(d.0.join("x.wav")).unwrap();
        let det = DtwDetector::load(&d.0, THRESHOLD).unwrap();
        assert_eq!(det.refs.len(), 1);
    }

    #[test]
    fn load_falla_con_estereo_aunque_el_doble_de_muestras_fuera_valido() {
        // 0,5 s en estéreo leídos como mono serían 1 s: sin comprobar los canales, cargaría.
        let d = TempDir::new("estereo-corto");
        d.file(
            "r.wav",
            &wav(16_000, 2, 16, &chirp(300.0, 3000.0, 0.5, 0.5)),
            0o600,
        );
        assert_load_err(&d);
    }

    #[test]
    fn load_falla_con_muestras_float() {
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 16_000,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        };
        let mut buf = Cursor::new(Vec::new());
        let mut w = hound::WavWriter::new(&mut buf, spec).unwrap();
        for s in concat(&[&silence(0.2), &word(), &silence(0.2)]) {
            w.write_sample(s).unwrap();
        }
        w.finalize().unwrap();
        let d = TempDir::new("float");
        d.file("r.wav", &buf.into_inner(), 0o600);
        assert_load_err(&d);
    }

    #[test]
    fn load_falla_con_datos_truncados_y_cabecera_valida() {
        // La mitad conserva 0,4 s de silencio y 0,5 s de palabra: tragarse el error cargaría.
        let mut bytes = good_wav();
        bytes.truncate(bytes.len() / 2);
        let d = TempDir::new("mitad");
        d.file("r.wav", &bytes, 0o600);
        assert_load_err(&d);
    }

    #[test]
    fn el_recorte_quita_el_ruido_de_fondo_bajo_con_las_ventanas_exactas() {
        // Fondo a −38 dB del pico (se recorta con 35 dB, no con 40). La señal empieza en la muestra
        // 1600 y dura 16 000: las ventanas que la tocan van de la 8 a la 109, 102 en total.
        let x = concat(&[
            &binary_noise(1600, 0.006, 1),
            &binary_noise(16_000, 0.5, 2),
            &binary_noise(1600, 0.006, 3),
        ]);
        let det = load_one("recorte", &x).unwrap();
        assert_eq!(det.refs[0].len(), 102);
    }

    #[test]
    fn la_frontera_de_ventanas_es_29_falla_y_30_vale() {
        // Señal desde la muestra 1600 durante `n`: ventanas de la 8 a (1599 + n) / 160.
        let with = |n: usize| concat(&[&silence(0.1), &binary_noise(n, 0.5, 4), &silence(0.1)]);
        assert_eq!(load_one("v30", &with(4400)).unwrap().refs[0].len(), 30);
        assert!(load_one("v29", &with(4240)).is_err());
    }

    #[test]
    fn el_dtw_se_evalua_una_de_cada_dos_tramas() {
        let mut d = detector();
        let noise = binary_noise(4 * SAMPLE_RATE as usize, 0.3, 9);
        let scores: Vec<f32> = noise
            .as_chunks::<FRAME_SAMPLES>()
            .0
            .iter()
            .filter_map(|c| {
                d.feed(c);
                d.last_score()
            })
            .collect();
        assert!(scores.len() > 10);
        // La primera puntuación sale en cuanto hay ventanas; después, una nueva cada 2 tramas.
        for (i, pair) in scores.windows(2).enumerate() {
            if i % 2 == 0 {
                assert_eq!(pair[0], pair[1], "trama {} sin evaluar cambió", i + 1);
            } else {
                assert_ne!(pair[0], pair[1], "trama {} debía evaluarse", i + 1);
            }
        }
    }

    // ---- calibración con micro ruidoso (F3-U04c) ----

    /// Primera y última ventana (400 muestras, salto 160) que pisan `word()` entre 0,4 s de silencio.
    const CLEAN_FIRST: usize = 38;
    const CLEAN_LAST: usize = 139;

    /// Ruido a ~15 dB bajo el pico de la «palabra» (energía 0,125 por muestra frente a 0,004).
    const NOISE_AMP: f32 = 0.063;

    /// Error de `load_one`, que debe fallar.
    fn load_err(tag: &str, x: &[f32]) -> String {
        load_one(tag, x).err().expect("debe fallar").to_string()
    }

    fn noisy(word: &[f32], seeds: [u32; 2]) -> Vec<f32> {
        // El ruido se suma a la palabra para que el fondo suene también durante ella.
        let w_noise = binary_noise(word.len(), NOISE_AMP, seeds[0] + 100);
        let w: Vec<f32> = word.iter().zip(&w_noise).map(|(a, b)| a + b).collect();
        concat(&[
            &binary_noise(9_600 + 4_800, NOISE_AMP, seeds[0]),
            &w,
            &binary_noise(38_400 - 9_600 - 4_800 - word.len(), NOISE_AMP, seeds[1]),
        ])
    }

    fn word_06() -> Vec<f32> {
        chirp(300.0, 3000.0, 0.6, 0.5)
    }

    #[test]
    fn el_umbral_por_defecto_es_0_55() {
        assert_eq!(DEFAULT_WAKE_THRESHOLD, 0.55);
        assert!(WAKE_THRESHOLD_RANGE.contains(&DEFAULT_WAKE_THRESHOLD));
    }

    #[test]
    fn una_referencia_con_ruido_de_fondo_alto_se_recorta_a_la_palabra_y_carga() {
        let x = noisy(&word_06(), [1, 2]);
        let det = load_one("ruidosa", &x).expect("debe cargar");
        // 0,6 s son ~58 ventanas; se admiten unas pocas de margen por cada lado.
        let n = det.refs[0].len();
        assert!((50..=70).contains(&n), "ventanas tras el recorte: {n}");
    }

    #[test]
    fn la_referencia_limpia_se_recorta_igual_que_antes() {
        // Silencio digital: sin los ceros el suelo sería la propia palabra, así que vale el suelo con
        // ceros (0) y manda el límite de pico − 35 dB.
        let x = concat(&[&silence(0.4), &word(), &silence(0.4)]);
        assert_eq!(voiced_windows(&x), Some((CLEAN_FIRST, CLEAN_LAST)));
    }

    #[test]
    fn un_archivo_de_solo_ruido_es_solo_silencio() {
        let e = load_err("ruido", &binary_noise(38_400, NOISE_AMP, 5));
        assert!(e.contains("solo hay silencio o ruido"), "{e}");
        assert!(
            e.contains("12 dB") && e.contains("más cerca del micrófono"),
            "{e}"
        );
    }

    /// Chirp de 0,6 s cuya suma con el ruido queda `db` dB sobre el ruido solo.
    fn word_at_db(db: f32) -> Vec<f32> {
        let energy = NOISE_AMP * NOISE_AMP * (10f32.powf(db / 10.0) - 1.0);
        chirp(300.0, 3000.0, 0.6, (2.0 * energy).sqrt())
    }

    // El par fija NOISE_MARGIN_DB = 12 por los dos lados: con 10 cargaría la de 11 dB y con 14 se
    // rechazaría la de 13.
    #[test]
    fn una_palabra_a_11_db_del_ruido_se_rechaza() {
        let e = load_err("casi", &noisy(&word_at_db(11.0), [6, 7]));
        assert!(e.contains("solo hay silencio o ruido"), "{e}");
    }

    #[test]
    fn una_palabra_a_13_db_del_ruido_se_recorta_a_la_palabra_y_carga() {
        let det = load_one("justa", &noisy(&word_at_db(13.0), [6, 7])).expect("debe cargar");
        let n = det.refs[0].len();
        assert!((50..=70).contains(&n), "ventanas tras el recorte: {n}");
    }

    #[test]
    fn con_ceros_digitales_al_inicio_y_ruido_alto_se_recorta_a_la_palabra() {
        // 0,4 s de ceros (el relleno de pw-record, un 14 % del archivo): si contaran para el suelo,
        // este sería 0 y quedaría todo el ruido, más de MAX_REF_WINDOWS ventanas.
        let x = concat(&[&silence(0.4), &noisy(&word_06(), [3, 4])]);
        let det = load_one("ceros", &x).expect("debe cargar");
        let n = det.refs[0].len();
        assert!((50..=70).contains(&n), "ventanas tras el recorte: {n}");
    }

    #[test]
    fn con_un_bajon_breve_del_ruido_el_suelo_sigue_siendo_el_ruido() {
        // 0,1 s (~4 % de las ventanas) con el ruido 20 dB más bajo: con el mínimo como suelo todo el
        // ruido superaría el margen; con el percentil 10, el suelo es el ruido y se recorta igual.
        let mut x = noisy(&word_06(), [8, 9]);
        x[30_000..31_600].iter_mut().for_each(|s| *s /= 10.0);
        let det = load_one("bajon", &x).expect("debe cargar");
        let n = det.refs[0].len();
        assert!((50..=70).contains(&n), "ventanas tras el recorte: {n}");
    }

    #[test]
    fn una_referencia_a_ras_de_la_palabra_se_rechaza_como_ruido() {
        // Límite conocido (shortcut en voiced_windows): sin nada alrededor, el suelo es la palabra.
        let e = load_err("a-ras", &word());
        assert!(e.contains("solo hay silencio o ruido"), "{e}");
    }

    #[test]
    fn con_referencia_ruidosa_detecta_la_palabra_con_ruido_y_no_el_ruido_solo() {
        let d = TempDir::new("det-ruido");
        d.file(
            "r.wav",
            &wav(16_000, 1, 16, &noisy(&word_06(), [1, 2])),
            0o600,
        );
        let mut det = DtwDetector::load(&d.0, DEFAULT_WAKE_THRESHOLD).expect("debe cargar");
        let con_palabra = concat(&[
            &binary_noise(16_000, NOISE_AMP, 11),
            &noisy(&word_06(), [12, 13]),
        ]);
        assert!(!hits(&mut det, &con_palabra).is_empty());
        det.reset();
        let solo_ruido = binary_noise(48_000, NOISE_AMP, 14);
        assert!(hits(&mut det, &solo_ruido).is_empty());
    }
    // ---- #147: «Dayana» solo si Silero oye voz en la misma ventana y a la segunda seguida ----

    use crate::vad::{SpeechDetector, VadError};
    use std::sync::{Arc, Mutex};

    /// Detector en bruto de las pruebas: `true` en las llamadas a `feed` cuyo número está en `hits`.
    /// `unevaluated` son las llamadas que repiten el veredicto anterior (`evaluated() == false`).
    struct ScriptedWake {
        hits: Vec<usize>,
        unevaluated: Vec<usize>,
        calls: usize,
        resets: Arc<Mutex<usize>>,
    }

    impl WakeDetector for ScriptedWake {
        fn feed(&mut self, _: &[f32]) -> bool {
            self.calls += 1;
            self.hits.contains(&(self.calls - 1))
        }
        fn reset(&mut self) {
            self.calls = 0;
            *self.resets.lock().expect("mutex") += 1;
        }
        fn last_score(&self) -> Option<f32> {
            Some(0.7)
        }
        fn evaluated(&self) -> bool {
            !self.unevaluated.contains(&(self.calls - 1))
        }
    }

    /// Contadores compartidos del VAD de las pruebas.
    #[derive(Default)]
    struct VadCounts {
        resets: usize,
        calls: usize,
        releases: usize,
    }

    /// VAD de las pruebas: la trama lleva su número en la muestra 0 (`accepted`), así que el
    /// veredicto no depende de cuántas veces se le llame. Voz en las tramas de `voiced`; `Err` en
    /// las de `failing`.
    struct ScriptedVad {
        voiced: Vec<usize>,
        failing: Vec<usize>,
        counts: Arc<Mutex<VadCounts>>,
    }

    impl SpeechDetector for ScriptedVad {
        fn is_speech(&mut self, f: &[f32]) -> Result<bool, VadError> {
            self.counts.lock().expect("mutex").calls += 1;
            let n = f[0] as usize;
            if self.failing.contains(&n) {
                return Err(VadError::Inference("fallo de prueba".into()));
            }
            Ok(self.voiced.contains(&n))
        }
        fn reset(&mut self) {
            self.counts.lock().expect("mutex").resets += 1;
        }
        fn release(&mut self) {
            self.counts.lock().expect("mutex").releases += 1;
        }
    }

    /// Detector con compuerta y los contadores de sus dos piezas.
    struct Rig {
        det: VoiceGated,
        wake_resets: Arc<Mutex<usize>>,
        vad: Arc<Mutex<VadCounts>>,
    }

    impl Rig {
        fn vad_calls(&self) -> usize {
            self.vad.lock().expect("mutex").calls
        }
        fn vad_releases(&self) -> usize {
            self.vad.lock().expect("mutex").releases
        }
    }

    fn gated(hits: &[usize], voiced: &[usize], failing: &[usize]) -> Rig {
        gated_with(hits, &[], voiced, failing)
    }

    fn gated_with(
        hits: &[usize],
        unevaluated: &[usize],
        voiced: &[usize],
        failing: &[usize],
    ) -> Rig {
        let wake_resets = Arc::new(Mutex::new(0));
        let vad = Arc::new(Mutex::new(VadCounts::default()));
        let det = VoiceGated::new(
            Box::new(ScriptedWake {
                hits: hits.to_vec(),
                unevaluated: unevaluated.to_vec(),
                calls: 0,
                resets: wake_resets.clone(),
            }),
            Box::new(ScriptedVad {
                voiced: voiced.to_vec(),
                failing: failing.to_vec(),
                counts: vad.clone(),
            }),
        );
        Rig {
            det,
            wake_resets,
            vad,
        }
    }

    /// Trama número `i` (su número va en la muestra 0, para `ScriptedVad`).
    fn numbered(i: usize) -> Vec<f32> {
        let mut f = vec![0.0_f32; FRAME_SAMPLES];
        f[0] = i as f32;
        f
    }

    /// Las tramas (de las `n` primeras) en que la compuerta acepta.
    fn accepted(det: &mut VoiceGated, n: usize) -> Vec<usize> {
        (0..n)
            .filter(|i| det.feed(&numbered(*i)))
            .collect::<Vec<_>>()
    }

    #[test]
    fn la_compuerta_pide_2_aciertos_seguidos() {
        assert_eq!(CONFIRM_HITS, 2);
    }

    #[test]
    fn sin_voz_en_la_ventana_nunca_acepta_aunque_detecte_muchas_tramas() {
        let mut g = WakeGate::new(CONFIRM_HITS);
        assert!((0..50).all(|_| !g.observe(true, false)));
    }

    #[test]
    fn un_solo_acierto_con_voz_no_acepta() {
        let mut g = WakeGate::new(CONFIRM_HITS);
        assert!(!g.observe(true, true));
        assert!(!g.observe(false, true));
        assert!(!g.observe(false, false));
    }

    #[test]
    fn dos_aciertos_seguidos_con_voz_aceptan() {
        let mut g = WakeGate::new(CONFIRM_HITS);
        assert!(!g.observe(true, true));
        assert!(g.observe(true, true));
    }

    #[test]
    fn un_fallo_en_medio_reinicia_la_cuenta() {
        let mut g = WakeGate::new(CONFIRM_HITS);
        assert!(!g.observe(true, true));
        assert!(!g.observe(false, true), "el detector no detectó");
        assert!(!g.observe(true, true), "empieza otra vez desde 1");
        assert!(g.observe(true, true), "el 2.º seguido sí acepta");
        let mut g = WakeGate::new(CONFIRM_HITS);
        assert!(!g.observe(true, true));
        assert!(!g.observe(true, false), "detectó pero sin voz: reinicia");
        assert!(!g.observe(true, true), "vuelve a ser el 1.º");
        assert!(g.observe(true, true));
    }

    #[test]
    fn reset_de_la_compuerta_borra_la_cuenta() {
        let mut g = WakeGate::new(CONFIRM_HITS);
        assert!(!g.observe(true, true));
        g.reset();
        assert!(!g.observe(true, true), "tras `reset` es el 1.º");
    }

    #[test]
    fn el_detector_con_compuerta_acepta_en_la_2_trama_seguida_con_voz() {
        let mut r = gated(&[5, 6], &[5, 6], &[]);
        assert_eq!(accepted(&mut r.det, 12), vec![6]);
    }

    #[test]
    fn el_detector_con_compuerta_no_acepta_si_silero_no_oye_voz() {
        // Música: el DTW dispara en seguidas, pero Silero no marca voz en esas tramas.
        let mut r = gated(&[5, 6, 7, 8], &[], &[]);
        assert_eq!(accepted(&mut r.det, 12), Vec::<usize>::new());
    }

    #[test]
    fn la_voz_tiene_que_estar_en_las_mismas_tramas_que_la_deteccion() {
        // Voz antes y después, pero no en las tramas del acierto (el anillo calienta el VAD con
        // las anteriores, pero solo vale el veredicto de la trama actual).
        let mut r = gated(&[5, 6], &[3, 4, 7, 8], &[]);
        assert_eq!(accepted(&mut r.det, 12), Vec::<usize>::new());
        // Voz solo en la 1.ª del par: tampoco.
        let mut r = gated(&[5, 6], &[5], &[]);
        assert_eq!(accepted(&mut r.det, 12), Vec::<usize>::new());
    }

    #[test]
    fn dos_aciertos_separados_no_suman() {
        let mut r = gated(&[5, 7], &[5, 6, 7], &[]);
        assert_eq!(accepted(&mut r.det, 12), Vec::<usize>::new());
    }

    #[test]
    fn si_el_vad_falla_el_detector_no_acepta() {
        // Falla cerrado (CC-03): una trama sin veredicto no cuenta como voz.
        let mut r = gated(&[5, 6], &[5, 6], &[6]);
        assert_eq!(accepted(&mut r.det, 12), Vec::<usize>::new());
    }

    #[test]
    fn un_acierto_sin_evaluar_no_suma_ni_reinicia() {
        // Trama 6 repite el veredicto del acierto 5 sin evaluar: no es el 2.º. El 2.º acierto es la
        // siguiente evaluación (7).
        let mut r = gated_with(&[5, 6, 7], &[6], &[5, 6, 7], &[]);
        assert_eq!(accepted(&mut r.det, 12), vec![7]);
        // Dos tramas repetidas con el mismo veredicto tampoco suman.
        let mut r = gated_with(&[5, 6, 7], &[6, 7], &[5, 6, 7], &[]);
        assert_eq!(accepted(&mut r.det, 12), Vec::<usize>::new());
        // Y una repetida entre dos evaluaciones sin acierto no rompe la cuenta.
        let mut r = gated_with(&[5, 7], &[6], &[5, 6, 7], &[]);
        assert_eq!(accepted(&mut r.det, 12), vec![7]);
    }

    #[test]
    fn en_reposo_no_se_llama_al_vad() {
        // El detector no acierta nunca: ni una inferencia en 200 tramas.
        let mut r = gated(&[], &[], &[]);
        assert_eq!(accepted(&mut r.det, 200), Vec::<usize>::new());
        assert_eq!(
            r.vad_calls(),
            0,
            "el VAD solo corre cuando el detector acierta"
        );
    }

    #[test]
    fn el_vad_recibe_el_anillo_al_primer_acierto_y_despues_solo_las_tramas_nuevas() {
        let mut r = gated(&[15, 16], &[15, 16], &[]);
        let _ = accepted(&mut r.det, 15);
        assert_eq!(r.vad_calls(), 0);
        // 1.er acierto: reinicia el VAD y le pasa las 10 últimas tramas.
        assert!(!r.det.feed(&numbered(15)));
        assert_eq!(r.vad_calls(), GATE_RING);
        assert_eq!(r.vad.lock().expect("mutex").resets, 1);
        // 2.º acierto: solo la trama nueva, sin reiniciar.
        assert!(r.det.feed(&numbered(16)));
        assert_eq!(r.vad_calls(), GATE_RING + 1);
        assert_eq!(r.vad.lock().expect("mutex").resets, 1);
    }

    #[test]
    fn tras_un_rato_sin_aciertos_suelta_el_vad_una_sola_vez() {
        let idle = VAD_IDLE_EVALS as usize;
        let mut r = gated(&[3], &[3], &[]);
        // Acierto en la trama 3; las `idle - 1` evaluaciones siguientes sin acierto no bastan.
        let _ = accepted(&mut r.det, 4 + idle - 1);
        assert_eq!(r.vad_releases(), 0, "todavía no ha pasado el tiempo");
        let _ = r.det.feed(&numbered(4 + idle - 1));
        assert_eq!(r.vad_releases(), 1);
        // Más reposo no vuelve a soltar un VAD que ya no está cargado.
        let _ = accepted(&mut r.det, 100);
        assert_eq!(r.vad_releases(), 1);
    }

    #[test]
    fn un_acierto_tras_soltar_el_vad_lo_vuelve_a_calentar_con_el_anillo() {
        let idle = VAD_IDLE_EVALS as usize;
        let hit = 3 + idle + 5;
        let mut r = gated(&[3, hit], &[], &[]);
        let _ = accepted(&mut r.det, hit);
        assert_eq!(r.vad_releases(), 1);
        let (calls, resets) = {
            let c = r.vad.lock().expect("mutex");
            (c.calls, c.resets)
        };
        assert!(!r.det.feed(&numbered(hit)));
        let c = r.vad.lock().expect("mutex");
        assert_eq!(c.resets, resets + 1, "tras soltarlo, reinicia");
        assert_eq!(c.calls, calls + GATE_RING, "y recibe el anillo entero");
    }

    #[test]
    fn reset_reinicia_el_detector_el_vad_y_la_cuenta() {
        let mut r = gated(&[0, 1], &[0, 1], &[]);
        assert!(!r.det.feed(&numbered(0)), "1.º acierto");
        let vad_resets = r.vad.lock().expect("mutex").resets;
        r.det.reset();
        assert_eq!(*r.wake_resets.lock().expect("mutex"), 1);
        assert_eq!(r.vad.lock().expect("mutex").resets, vad_resets + 1);
        // Tras el `reset` el doble vuelve a contar desde 0: el acierto de la llamada 0 es el 1.º.
        assert!(!r.det.feed(&numbered(0)));
        assert!(r.det.feed(&numbered(1)), "y el de la 1 es el 2.º");
    }

    #[test]
    fn la_puntuacion_es_la_del_detector_de_dentro() {
        let r = gated(&[], &[], &[]);
        assert_eq!(r.det.last_score(), Some(0.7));
    }

    // ---- DtwDetector::evaluated ----

    #[test]
    fn dtw_evaluated_es_true_sin_puntuacion_alterna_y_vuelve_a_true_tras_reset() {
        let mut det = detector();
        let frame = vec![0.0_f32; FRAME_SAMPLES];
        // Sin puntuación todavía (ventana corta): toda trama cuenta como evaluada.
        let mut i = 0;
        while det.last_score().is_none() {
            let _ = det.feed(&frame);
            assert!(det.evaluated(), "sin puntuación, la trama {i} es evaluada");
            i += 1;
            assert!(i < 200, "nunca hubo puntuación");
        }
        // Con puntuación: una de cada EVAL_EVERY tramas se evalúa.
        let mut pattern = Vec::new();
        for _ in 0..(2 * EVAL_EVERY) {
            let _ = det.feed(&frame);
            pattern.push(det.evaluated());
        }
        let expected: Vec<bool> = (0..2 * EVAL_EVERY)
            .map(|k| (k + 1) % EVAL_EVERY == 0)
            .collect();
        assert_eq!(pattern, expected);
        det.reset();
        assert!(det.evaluated(), "tras reset no hay puntuación: evaluada");
    }

    // ---- integración: DtwDetector real + VoiceGated + VAD doble ----

    /// VAD de integración: `Ok(voice)` siempre o `Err` siempre, y cuántas veces se le llamó.
    struct FixedVad {
        verdict: Option<bool>,
        calls: Arc<Mutex<usize>>,
    }

    impl SpeechDetector for FixedVad {
        fn is_speech(&mut self, _: &[f32]) -> Result<bool, VadError> {
            *self.calls.lock().expect("mutex") += 1;
            self.verdict
                .ok_or_else(|| VadError::Inference("fallo de prueba".into()))
        }
        fn reset(&mut self) {}
    }

    fn real_gated(verdict: Option<bool>) -> (VoiceGated, Arc<Mutex<usize>>) {
        let calls = Arc::new(Mutex::new(0));
        let det = VoiceGated::new(
            Box::new(detector()),
            Box::new(FixedVad {
                verdict,
                calls: calls.clone(),
            }),
        );
        (det, calls)
    }

    #[test]
    fn con_el_dtw_real_y_voz_acepta_una_activacion_y_no_antes_de_la_2_evaluacion() {
        let stream = concat(&[&silence(1.0), &word(), &silence(1.0)]);
        let raw = hits(&mut detector(), &stream);
        let first = *raw.first().expect("la palabra debe detectarse en bruto");
        let (mut det, calls) = real_gated(Some(true));
        let ok = hits(&mut det, &stream);
        assert!(
            ok.first()
                .is_some_and(|i| *i >= first + EVAL_EVERY as usize),
            "aceptó en {ok:?} con el primer acierto en {first}"
        );
        // Una palabra larga acepta cada 2 evaluaciones; el filtro refractario la deja en una.
        let mut refractory = Refractory::new(REFRACTORY_SAMPLES);
        let activations = ok
            .iter()
            .filter(|i| refractory.accept((**i * FRAME_SAMPLES) as u64))
            .count();
        assert_eq!(activations, 1, "{ok:?}");
        // Antes del primer acierto del DTW, el VAD ni se tocó.
        assert!(*calls.lock().expect("mutex") > 0);
    }

    #[test]
    fn con_el_dtw_real_sin_voz_o_con_el_vad_roto_no_acepta_nunca() {
        let stream = concat(&[&silence(1.0), &word(), &silence(1.0)]);
        for verdict in [Some(false), None] {
            let (mut det, _) = real_gated(verdict);
            assert!(hits(&mut det, &stream).is_empty(), "veredicto {verdict:?}");
        }
    }

    #[test]
    fn con_el_dtw_real_el_vad_no_se_toca_hasta_el_primer_acierto() {
        let (mut det, calls) = real_gated(Some(true));
        let _ = hits(&mut det, &silence(3.0));
        assert_eq!(*calls.lock().expect("mutex"), 0);
    }

    // ---- aviso del VAD que falla ----

    /// Recoge los avisos y `info` que emite la compuerta (sin dependencias nuevas).
    #[derive(Clone, Default)]
    struct Events(Arc<Mutex<Vec<(tracing::Level, String)>>>);

    struct Msg(String);

    impl tracing::field::Visit for Msg {
        fn record_debug(&mut self, f: &tracing::field::Field, v: &dyn std::fmt::Debug) {
            if f.name() == "message" {
                self.0 = format!("{v:?}");
            }
        }
    }

    impl tracing::Subscriber for Events {
        fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
            true
        }
        fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
            tracing::span::Id::from_u64(1)
        }
        fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
        fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
        fn event(&self, e: &tracing::Event<'_>) {
            let mut m = Msg(String::new());
            e.record(&mut m);
            self.0
                .lock()
                .expect("mutex")
                .push((*e.metadata().level(), m.0));
        }
        fn enter(&self, _: &tracing::span::Id) {}
        fn exit(&self, _: &tracing::span::Id) {}
    }

    /// Un despachador fijo para todo el binario: véase `pin_dispatchers` de
    /// `crates/dayana/tests/it/alerts.rs` (con uno solo vivo, el interés de un `tracing::…!` se
    /// cachea con el de la primera prueba que lo toca).
    fn pin_dispatchers() {
        static OTHER: std::sync::OnceLock<tracing::Dispatch> = std::sync::OnceLock::new();
        OTHER.get_or_init(|| tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default()));
    }

    #[test]
    fn el_fallo_del_vad_deja_un_aviso_al_empezar_y_un_info_al_recuperarse() {
        pin_dispatchers();
        let events = Events::default();
        let _guard = tracing::subscriber::set_default(events.clone());
        // El VAD falla en las tramas 5 a 7 (todas con acierto) y responde después.
        let mut r = gated(&[5, 6, 7, 8, 9], &[8, 9], &[5, 6, 7]);
        let _ = accepted(&mut r.det, 12);
        let log = events.0.lock().expect("mutex").clone();
        let warns = log
            .iter()
            .filter(|(l, _)| *l == tracing::Level::WARN)
            .count();
        let infos = log
            .iter()
            .filter(|(l, m)| *l == tracing::Level::INFO && m.contains("vuelve a responder"))
            .count();
        assert_eq!(warns, 1, "un aviso por transición, no por trama: {log:?}");
        assert_eq!(infos, 1, "{log:?}");
    }
}
