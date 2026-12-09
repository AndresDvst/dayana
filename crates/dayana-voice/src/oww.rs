//! Detector de «Dayana» con un modelo propio estilo openWakeWord (ADR-78, #146, T1c).
//!
//! Flujo: tramas f32 de `FRAME_SAMPLES` (512) → int16 sin normalizar → bloques de 1280 muestras
//! (80 ms) con 480 de contexto = ventana de 1760 → `Mel` (8 tramas × 32) → ventana de 76 tramas →
//! embedding ONNX (96 valores, uno por bloque) → los últimos 16 embeddings → clasificador ONNX.
//!
//! Seguridad (ADR-78 §5): los modelos se cargan solo con `commit_from_memory` desde bytes que el
//! llamador ya verificó por sha256 (nunca por ruta, sin TOCTOU); se validan tipos, formas y salidas
//! antes de usarlos; una entrada rara nunca provoca un pánico.

use std::collections::VecDeque;

use ort::environment::Environment;
use ort::session::Session;
use ort::value::{Outlet, Tensor, TensorElementType, ValueType};
use serde_json::Value;
use thiserror::Error;

use crate::mel::{Mel, MelError, N_MELS};
use crate::wake::{FRAME_SAMPLES, WakeDetector};

/// Muestras que avanza cada evaluación (80 ms a 16 kHz).
const BLOCK: usize = 1280;
/// Contexto que se conserva delante de cada bloque.
const CONTEXT: usize = 480;
/// Muestras de cada ventana de mel: contexto + bloque.
const WINDOW: usize = CONTEXT + BLOCK;
/// Tramas de mel que ve el embedding.
const MEL_FRAMES: usize = 76;
/// Valores de un embedding.
const EMB_LEN: usize = 96;
/// Embeddings que ve el clasificador.
const EMB_COUNT: usize = 16;

/// Fallos de `OwwDetector` y de `OwwMeta`. Los textos no llevan audio ni rutas.
#[derive(Debug, Error)]
pub enum OwwError {
    /// ONNX Runtime no pudo cargar o ejecutar el modelo (bytes que no son un modelo, biblioteca…).
    #[error("ONNX Runtime: {0}")]
    Ort(String),
    /// Forma o tipo de la entrada o de la salida distinto del esperado. `model` es `"embedding"` o
    /// `"classifier"`.
    #[error("modelo {model}: se esperaba {expected} y es {got}")]
    BadShape {
        model: &'static str,
        expected: String,
        got: String,
    },
    /// La inferencia de prueba con ceros dio una salida no finita o fuera de rango.
    #[error("modelo {model}: salida no válida ({detail})")]
    BadOutput { model: &'static str, detail: String },
    /// El umbral no está en (0, 1] o es NaN.
    #[error("umbral {0} fuera de (0, 1]")]
    BadThreshold(f32),
    /// `dayana.json` no se pudo leer o tiene un valor no válido.
    #[error("metadatos: {0}")]
    Meta(String),
    /// El cálculo del mel falló.
    #[error(transparent)]
    Mel(#[from] MelError),
}

/// Metadatos de `dayana.json` que usa el detector. La verificación de los sha256 contra `PINNED` es de T2.
#[derive(Debug, Clone, PartialEq)]
pub struct OwwMeta {
    /// `umbral_recomendado`, en (0, 1].
    pub threshold: f32,
    /// `aciertos_seguidos` (≥ 1): lo aplica `VoiceGated`, no el detector.
    pub consecutive_hits: u32,
    /// `refractario_s` (≥ 0).
    pub refractory_s: f32,
    /// `sha256["embedding.onnx"]`: 64 caracteres hexadecimales en minúscula.
    pub embedding_sha256: String,
    /// `sha256["dayana.onnx"]`: igual.
    pub classifier_sha256: String,
}

fn meta_err(what: &str) -> OwwError {
    OwwError::Meta(what.to_owned())
}

fn sha_field(json: &Value, name: &str) -> Result<String, OwwError> {
    let sha = json["sha256"][name]
        .as_str()
        .ok_or_else(|| OwwError::Meta(format!("falta el sha256 de {name}")))?;
    if sha.len() == 64 && sha.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        Ok(sha.to_owned())
    } else {
        Err(OwwError::Meta(format!(
            "el sha256 de {name} no son 64 caracteres hexadecimales en minúscula"
        )))
    }
}

impl OwwMeta {
    /// Lee `dayana.json`. Rechaza una versión desconocida (solo existe la 1), un umbral fuera de
    /// (0, 1], aciertos 0, un refractario negativo, un sha256 que no sean 64 hex en minúscula, claves
    /// que faltan y JSON mal formado. Ignora las claves que no usa.
    pub fn parse(json: &[u8]) -> Result<OwwMeta, OwwError> {
        let json: Value = serde_json::from_slice(json)
            .map_err(|e| OwwError::Meta(format!("JSON no válido: {e}")))?;
        if json["version"].as_u64() != Some(1) {
            return Err(meta_err("falta la versión o no es la 1"));
        }
        let threshold = json["umbral_recomendado"]
            .as_f64()
            .filter(|t| *t > 0.0 && *t <= 1.0)
            .ok_or_else(|| meta_err("el umbral falta o está fuera de (0, 1]"))?;
        let hits_err = || meta_err("aciertos_seguidos falta o es menor que 1");
        let consecutive_hits = json["aciertos_seguidos"]
            .as_u64()
            .filter(|n| *n >= 1)
            .ok_or_else(hits_err)?;
        let consecutive_hits = u32::try_from(consecutive_hits).map_err(|_| hits_err())?;
        let refractory_s = json["refractario_s"]
            .as_f64()
            .filter(|r| r.is_finite() && *r >= 0.0)
            .ok_or_else(|| meta_err("refractario_s falta o es negativo"))?;
        Ok(OwwMeta {
            threshold: threshold as f32,
            consecutive_hits,
            refractory_s: refractory_s as f32,
            embedding_sha256: sha_field(&json, "embedding.onnx")?,
            classifier_sha256: sha_field(&json, "dayana.onnx")?,
        })
    }
}

/// int16 sin normalizar (×32768) con saturación en ±1,0; NaN pasa a 0 (silencio) y ±inf satura.
/// Redondea al entero más cercano.
pub(crate) fn to_i16(frame: &[f32]) -> Vec<i16> {
    // `as i16` ya satura en los extremos y manda NaN a 0.
    frame.iter().map(|v| (v * 32768.0).round() as i16).collect()
}

/// Una sesión de ONNX Runtime con los nombres de su única entrada y su única salida.
struct Model {
    session: Session,
    input: String,
    output: String,
}

fn ort_err<E: std::fmt::Display>(e: E) -> OwwError {
    OwwError::Ort(e.to_string())
}

/// `got` casa con `want`; la dimensión de lote (la primera) puede ser simbólica (`-1`).
fn shape_matches(got: &[i64], want: &[i64]) -> bool {
    got.len() == want.len()
        && got
            .iter()
            .zip(want)
            .enumerate()
            .all(|(i, (g, w))| g == w || (i == 0 && *g == -1))
}

fn bad_shape(model: &'static str, want: &[i64], got: String) -> OwwError {
    OwwError::BadShape {
        model,
        expected: format!("f32 {want:?}"),
        got,
    }
}

/// Un tensor f32 de forma `want` en el borde `edge` (una entrada o una salida).
fn check_edge(model: &'static str, edge: &Outlet, want: &[i64]) -> Result<(), OwwError> {
    match edge.dtype() {
        ValueType::Tensor { ty, shape, .. }
            if *ty == TensorElementType::Float32 && shape_matches(shape, want) =>
        {
            Ok(())
        }
        ValueType::Tensor { ty, shape, .. } => {
            Err(bad_shape(model, want, format!("{ty:?} {shape}")))
        }
        _ => Err(bad_shape(
            model,
            want,
            "algo que no es un tensor".to_owned(),
        )),
    }
}

impl Model {
    /// Carga `bytes` (ya verificados) y valida la entrada y la salida únicas.
    fn load(
        env: &Environment,
        model: &'static str,
        bytes: &[u8],
        input: &[i64],
        output: &[i64],
    ) -> Result<Model, OwwError> {
        let session = Session::builder(env)
            .map_err(ort_err)?
            .with_intra_threads(1)
            .map_err(ort_err)?
            .with_inter_threads(1)
            .map_err(ort_err)?
            .with_intra_op_spinning(false)
            .map_err(ort_err)?
            .with_inter_op_spinning(false)
            .map_err(ort_err)?
            .with_memory_pattern(false)
            .map_err(ort_err)?
            // Sin arena, como el VAD: la de la CPU retiene memoria y no vuelve a reposo (AR-18).
            .with_execution_providers([ort::ep::CPU::default().with_arena_allocator(false).build()])
            .map_err(ort_err)?
            // Bytes ya verificados: ni TOCTOU ni `external_data` (ADR-78 §5).
            .commit_from_memory(bytes)
            .map_err(ort_err)?;
        let (inputs, outputs) = (session.inputs(), session.outputs());
        let [i] = inputs else {
            return Err(bad_shape(
                model,
                input,
                format!("{} entradas", inputs.len()),
            ));
        };
        let [o] = outputs else {
            return Err(bad_shape(
                model,
                output,
                format!("{} salidas", outputs.len()),
            ));
        };
        check_edge(model, i, input)?;
        check_edge(model, o, output)?;
        let (input_name, output_name) = (i.name().to_owned(), o.name().to_owned());
        Ok(Model {
            session,
            input: input_name,
            output: output_name,
        })
    }

    /// Ejecuta el modelo con `data` en la forma `shape` y devuelve la salida f32 plana.
    fn run(&mut self, shape: &[usize], data: Vec<f32>) -> Result<Vec<f32>, OwwError> {
        let tensor = Tensor::from_array((shape.to_vec(), data)).map_err(ort_err)?;
        let outputs = self
            .session
            .run(ort::inputs![self.input.as_str() => tensor])
            .map_err(ort_err)?;
        let out = outputs
            .get(self.output.as_str())
            .ok_or_else(|| OwwError::Ort("el modelo no dio la salida esperada".into()))?;
        let (_, values) = out.try_extract_tensor::<f32>().map_err(ort_err)?;
        Ok(values.to_vec())
    }
}

/// Detector de «Dayana» con dos sesiones de ONNX Runtime (embedding y clasificador).
pub struct OwwDetector {
    embedding: Model,
    classifier: Model,
    mel: Mel,
    threshold: f32,
    /// Muestras int16 pendientes: nunca pasan de `WINDOW + FRAME_SAMPLES`.
    audio: Vec<i16>,
    /// Las últimas `MEL_FRAMES` tramas de mel.
    mel_rows: VecDeque<[f32; N_MELS]>,
    /// Los últimos `EMB_COUNT` embeddings, el más viejo primero.
    embeddings: VecDeque<[f32; EMB_LEN]>,
    last_score: Option<f32>,
    evaluated: bool,
    /// Ya se registró una trama de longitud incorrecta en esta racha (se borra con una evaluación buena).
    warned_frame: bool,
    /// Bloques seguidos en los que el modelo o el mel fallaron; 0 con una evaluación buena y en `reset`.
    consecutive_failures: u32,
}

/// Cada cuántos fallos seguidos se repite el aviso (250 bloques de 80 ms = 20 s).
const WARN_EVERY: u32 = 250;

/// Salida finita de longitud `len`, o `BadOutput`.
fn finite_output(model: &'static str, values: Vec<f32>, len: usize) -> Result<Vec<f32>, OwwError> {
    if values.len() != len {
        return Err(OwwError::BadOutput {
            model,
            detail: format!("{} valores y se esperaban {len}", values.len()),
        });
    }
    if values.iter().any(|v| !v.is_finite()) {
        return Err(OwwError::BadOutput {
            model,
            detail: "valores no finitos".to_owned(),
        });
    }
    Ok(values)
}

/// La salida del clasificador: un valor finito en [0, 1].
fn score_of(values: Vec<f32>) -> Result<f32, OwwError> {
    match finite_output("classifier", values, 1)?[..] {
        [s] if (0.0..=1.0).contains(&s) => Ok(s),
        [s] => Err(OwwError::BadOutput {
            model: "classifier",
            detail: format!("{s} fuera de [0, 1]"),
        }),
        _ => Err(OwwError::BadOutput {
            model: "classifier",
            detail: "sin valor".to_owned(),
        }),
    }
}

impl Model {
    fn embed(&mut self, mel: &VecDeque<[f32; N_MELS]>) -> Result<[f32; EMB_LEN], OwwError> {
        let data: Vec<f32> = mel.iter().flatten().copied().collect();
        let out = finite_output(
            "embedding",
            self.run(&[1, MEL_FRAMES, N_MELS, 1], data)?,
            EMB_LEN,
        )?;
        let mut emb = [0.0; EMB_LEN];
        emb.copy_from_slice(&out);
        Ok(emb)
    }

    fn classify(&mut self, embeddings: &VecDeque<[f32; EMB_LEN]>) -> Result<f32, OwwError> {
        let data: Vec<f32> = embeddings.iter().flatten().copied().collect();
        score_of(self.run(&[1, EMB_COUNT, EMB_LEN], data)?)
    }
}

impl OwwDetector {
    /// Carga los dos modelos desde bytes YA verificados por sha256 por el llamador (nunca por ruta:
    /// sin TOCTOU, ADR-78 §5). Valida forma y tipo f32 de entrada y salida de ambos (el lote puede ser
    /// simbólico) y que una inferencia con ceros dé una salida finita (embedding) y en [0, 1]
    /// (clasificador). `threshold` en (0, 1].
    pub fn from_verified(
        embedding: &[u8],
        classifier: &[u8],
        threshold: f32,
    ) -> Result<Self, OwwError> {
        if !(threshold > 0.0 && threshold <= 1.0) {
            return Err(OwwError::BadThreshold(threshold));
        }
        let env = crate::vad::shared_environment().map_err(ort_err)?;
        let mut embedding = Model::load(
            &env,
            "embedding",
            embedding,
            &[1, MEL_FRAMES as i64, N_MELS as i64, 1],
            &[1, 1, 1, EMB_LEN as i64],
        )?;
        let mut classifier = Model::load(
            &env,
            "classifier",
            classifier,
            &[1, EMB_COUNT as i64, EMB_LEN as i64],
            &[1, 1],
        )?;
        // Inferencia de prueba con ceros: salida finita y, en el clasificador, en [0, 1].
        embedding.embed(&VecDeque::from(vec![[0.0; N_MELS]; MEL_FRAMES]))?;
        classifier.classify(&VecDeque::from(vec![[0.0; EMB_LEN]; EMB_COUNT]))?;
        Ok(OwwDetector {
            embedding,
            classifier,
            mel: Mel::new(),
            threshold,
            audio: Vec::with_capacity(WINDOW + FRAME_SAMPLES),
            mel_rows: VecDeque::with_capacity(MEL_FRAMES + N_MELS),
            embeddings: VecDeque::with_capacity(EMB_COUNT + 1),
            last_score: None,
            evaluated: false,
            warned_frame: false,
            consecutive_failures: 0,
        })
    }

    /// Bloques seguidos en los que el modelo o el mel fallaron (saturante). Un valor mayor que 0
    /// significa que el detector está sordo: lo consultará quien supervise su salud (T2).
    pub fn consecutive_failures(&self) -> u32 {
        self.consecutive_failures
    }

    /// Procesa un bloque completo (`audio` ya tiene `WINDOW` muestras). `Some(puntuación)` solo con
    /// los 16 embeddings.
    fn step(&mut self) -> Result<Option<f32>, OwwError> {
        let rows = self.mel.compute(&self.audio[..WINDOW])?;
        self.mel_rows.extend(rows);
        while self.mel_rows.len() > MEL_FRAMES {
            self.mel_rows.pop_front();
        }
        if self.mel_rows.len() < MEL_FRAMES {
            return Ok(None);
        }
        let emb = self.embedding.embed(&self.mel_rows)?;
        self.embeddings.push_back(emb);
        while self.embeddings.len() > EMB_COUNT {
            self.embeddings.pop_front();
        }
        if self.embeddings.len() < EMB_COUNT {
            return Ok(None);
        }
        self.classifier.classify(&self.embeddings).map(Some)
    }

    /// Anota un bloque fallido: no se puntúa con una ventana con hueco (se descarta la puntuación y la
    /// cola de embeddings) y se avisa en el primer fallo y luego cada `WARN_EVERY`, sin inundar el registro.
    fn note_failure(&mut self, e: &OwwError) {
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        self.last_score = None;
        self.embeddings.clear();
        let n = self.consecutive_failures;
        if n == 1 || n.is_multiple_of(WARN_EVERY) {
            tracing::warn!("oww: el modelo falla ({n} bloques seguidos): {e}");
        }
    }
}

impl WakeDetector for OwwDetector {
    /// `false` si la trama no mide `FRAME_SAMPLES` (se registra y no cuenta). Con 512 muestras por
    /// trama y 1280 por bloque, solo algunas tramas completan un bloque nuevo y evalúan; en las demás
    /// devuelve `false`. Puntúa desde que hay 16 embeddings.
    fn feed(&mut self, frame: &[f32]) -> bool {
        self.evaluated = false;
        if frame.len() != FRAME_SAMPLES {
            if !self.warned_frame {
                self.warned_frame = true;
                tracing::warn!("oww: trama con longitud incorrecta");
            }
            return false;
        }
        // Sin prefijo de ruido: el flujo real ya trae audio previo y no se puntúa antes de tener 16
        // embeddings (`prefijo_entrenamiento` solo describe cómo se prepararon los clips).
        self.audio.extend(to_i16(frame));
        if self.audio.len() < WINDOW {
            return false;
        }
        let result = self.step();
        // El bloque se consume aunque falle, para no atascar el flujo.
        self.audio.drain(..BLOCK);
        match result {
            Ok(Some(score)) => {
                self.warned_frame = false;
                self.consecutive_failures = 0;
                self.last_score = Some(score);
                self.evaluated = true;
                score >= self.threshold
            }
            Ok(None) => false,
            Err(e) => {
                self.note_failure(&e);
                false
            }
        }
    }

    fn reset(&mut self) {
        self.audio.clear();
        self.mel_rows.clear();
        self.embeddings.clear();
        self.last_score = None;
        self.evaluated = false;
        self.warned_frame = false;
        self.consecutive_failures = 0;
    }

    /// Última puntuación del clasificador; `None` hasta tener 16 embeddings y tras `reset`.
    fn last_score(&self) -> Option<f32> {
        self.last_score
    }

    /// `true` solo en la trama que acaba de completar un bloque y puntuar (`VoiceGated` cuenta
    /// evaluaciones, no tramas).
    fn evaluated(&self) -> bool {
        self.evaluated
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)] // en pruebas, un fallo de preparación aborta con mensaje
mod tests {
    use super::*;
    use crate::mel::Mel;

    const DAYANA_JSON: &str = include_str!("../tests/fixtures/oww/dayana.json");
    const VOZ0: &str = include_str!("../tests/fixtures/mel/voz0_1760.txt");
    const RUIDO: &str = include_str!("../tests/fixtures/mel/ruido_1760.txt");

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

    // ---- to_i16 ----

    #[test]
    fn to_i16_escala_por_32768_y_satura_en_los_extremos() {
        let got = to_i16(&[0.0, 1.0, -1.0, 2.0, -2.0, f32::INFINITY, f32::NEG_INFINITY]);
        assert_eq!(got, [0, 32767, -32768, 32767, -32768, 32767, -32768]);
    }

    #[test]
    fn to_i16_pasa_nan_a_cero_y_redondea_al_mas_cercano() {
        assert_eq!(to_i16(&[f32::NAN]), [0]);
        assert_eq!(to_i16(&[100.4 / 32768.0, 100.6 / 32768.0]), [100, 101]);
        assert_eq!(to_i16(&[-100.4 / 32768.0, -100.6 / 32768.0]), [-100, -101]);
        assert!(to_i16(&[]).is_empty());
    }

    #[test]
    fn to_i16_devuelve_las_mismas_muestras_que_se_normalizaron() {
        // Un int16 pasado a f32 (÷32768) es exacto, y volver con ×32768 tiene que dar el mismo int16.
        for text in [VOZ0, RUIDO] {
            let samples: Vec<i16> = line(text, "samples");
            let x: Vec<f32> = samples.iter().map(|&s| f32::from(s) / 32768.0).collect();
            assert_eq!(to_i16(&x), samples);
        }
    }

    #[test]
    fn el_mel_recibe_int16_sin_normalizar_y_coincide_con_la_referencia() {
        let mel = Mel::new();
        for text in [VOZ0, RUIDO] {
            let samples: Vec<i16> = line(text, "samples");
            let x: Vec<f32> = samples.iter().map(|&s| f32::from(s) / 32768.0).collect();
            let got = mel.compute(&to_i16(&x)).unwrap();
            let want: Vec<f32> = line(text, "after");
            assert_eq!(got.len() * 32, want.len());
            let worst = got
                .iter()
                .flatten()
                .zip(&want)
                .map(|(a, b)| (a - b).abs())
                .fold(0.0, f32::max);
            assert!(worst <= 5e-3, "error máximo {worst}");
        }
    }

    // ---- OwwMeta ----

    /// Cambia `from` por `to` en el JSON real y exige que el cambio haya ocurrido.
    fn mutated(from: &str, to: &str) -> String {
        assert!(
            DAYANA_JSON.contains(from),
            "el fixture ya no contiene {from:?}"
        );
        DAYANA_JSON.replacen(from, to, 1)
    }

    #[test]
    fn meta_lee_el_dayana_json_real() {
        let m = OwwMeta::parse(DAYANA_JSON.as_bytes()).unwrap();
        assert!((m.threshold - 0.855).abs() < 1e-6);
        assert_eq!(m.consecutive_hits, 2);
        assert!((m.refractory_s - 2.0).abs() < 1e-6);
        assert_eq!(
            m.classifier_sha256,
            "26c6b45032014a1c192754e0871b50310f8000d7bae95ac8d39c1801ee43e4fa"
        );
        assert_eq!(
            m.embedding_sha256,
            "efd24edf57f73a26e86d1b439c059fd9f3b511a91046b38b8d8e4f4d47fd6adb"
        );
    }

    #[test]
    fn meta_rechaza_cada_valor_no_valido() {
        let sha_cls = "26c6b45032014a1c192754e0871b50310f8000d7bae95ac8d39c1801ee43e4fa";
        let casos = [
            mutated("\"version\": 1", "\"version\": 2"),
            mutated("\"version\": 1", "\"version\": \"1\""),
            mutated(
                "\"umbral_recomendado\": 0.855",
                "\"umbral_recomendado\": 0.0",
            ),
            mutated(
                "\"umbral_recomendado\": 0.855",
                "\"umbral_recomendado\": -0.5",
            ),
            mutated(
                "\"umbral_recomendado\": 0.855",
                "\"umbral_recomendado\": 1.5",
            ),
            mutated(
                "\"umbral_recomendado\": 0.855",
                "\"umbral_recomendado\": \"0.855\"",
            ),
            mutated("\"aciertos_seguidos\": 2", "\"aciertos_seguidos\": 0"),
            mutated("\"refractario_s\": 2.0", "\"refractario_s\": -1.0"),
            mutated(sha_cls, &sha_cls[..63]), // 63 caracteres
            mutated(sha_cls, &format!("{sha_cls}0")), // 65 caracteres
            mutated(sha_cls, &sha_cls.replace('2', "g")), // no es hex
            mutated(sha_cls, &sha_cls.to_uppercase()), // solo minúscula
            mutated("\"version\": 1", "\"versionx\": 1"), // falta la versión
            mutated("\"umbral_recomendado\"", "\"umbral_otro\""), // falta el umbral
            mutated("\"dayana.onnx\": \"26c6", "\"otro.onnx\": \"26c6"), // falta un hash
            String::new(),
            "no es json".to_owned(),
            "[]".to_owned(),
        ];
        for (i, json) in casos.iter().enumerate() {
            assert!(
                matches!(OwwMeta::parse(json.as_bytes()), Err(OwwError::Meta(_))),
                "el caso {i} debería ser OwwError::Meta"
            );
        }
        assert!(matches!(
            OwwMeta::parse(&[0xff, 0xfe, 0x00]),
            Err(OwwError::Meta(_))
        ));
    }

    // ---- sin unwrap/expect en producción ----

    #[test]
    fn la_parte_de_produccion_no_usa_unwrap_ni_expect() {
        let src = include_str!("oww.rs");
        // Las cadenas buscadas se arman con `concat!` para que la prueba no se case a sí misma.
        let marker = concat!("#[cfg", "(test)]");
        let prod = src.split(marker).next().unwrap();
        assert!(
            prod.len() < src.len(),
            "no se encontró el módulo de pruebas"
        );
        for needle in [
            concat!(".unw", "rap("),
            concat!(".exp", "ect("),
            concat!("unwrap_or", "_default("),
            concat!("let _", " ="),
            concat!(".o", "k()"),
        ] {
            assert!(!prod.contains(needle), "producción usa {needle}");
        }
    }
}
