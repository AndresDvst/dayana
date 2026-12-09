//! Pruebas de `OwwDetector` (T1c, #146, ADR-78) con modelos ONNX de juguete: sin red, sin micrófono
//! y sin leer nada fuera de `tests/fixtures/oww/`. Necesitan la biblioteca de ONNX Runtime del
//! sistema, como las del VAD (en Windows se ignoran: se prueban en el PC, T2).
#![allow(clippy::unwrap_used, clippy::expect_used)] // en pruebas, un fallo de preparación aborta con mensaje

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use dayana_voice::oww::{OwwDetector, OwwError};
use dayana_voice::vad::{SpeechDetector, VadError};
use dayana_voice::wake::{FRAME_SAMPLES, VoiceGated, WakeDetector};

macro_rules! fx {
    ($name:literal) => {
        include_bytes!(concat!("fixtures/oww/", $name, ".mdl")) as &[u8]
    };
}

const EMB: &[u8] = fx!("embedding_ok");
const CLS: &[u8] = fx!("clasificador_ok");
const CLS_ORD: &[u8] = fx!("clasificador_ordenado");
const THRESHOLD: f32 = 0.855;

/// Trama en la que se completa el primer bloque con 16 embeddings. Cuenta: la primera ventana
/// necesita 1760 muestras (480 de contexto + 1280) y cada bloque nuevo, 1280; el primer embedding
/// sale con 76 tramas de mel, o sea al décimo bloque (8 × 10 = 80 ≥ 76), y hay 16 en el bloque 25.
/// El bloque 25 termina en la muestra 480 + 1280 × 25 = 32 480, que cae en la trama
/// ceil(32 480 / 512) = 64 (el 63.º no llega: 63 × 512 = 32 256).
const FIRST_SCORE_FRAME: usize = 64;
/// Puntuación de `clasificador_ok` con silencio: el mel de ceros vale −8 en todo (10·log10(1e-10) = −100,
/// ÷10 + 2), cada embedding vale −8 y sigmoide(0,001 × −8 × 1536) = 4,607e-6 en exacto. ONNX Runtime usa una
/// sigmoide aproximada (da 4,65e-6), por eso la comparación es relativa, al 5 %.
const SILENCE_SCORE: f32 = 4.607e-6;

fn load(emb: &[u8], cls: &[u8], threshold: f32) -> OwwDetector {
    OwwDetector::from_verified(emb, cls, threshold).unwrap_or_else(|e| panic!("no cargó: {e}"))
}

fn load_err(emb: &[u8], cls: &[u8], threshold: f32) -> OwwError {
    match OwwDetector::from_verified(emb, cls, threshold) {
        Ok(_) => panic!("se esperaba un error y cargó"),
        Err(e) => e,
    }
}

/// `frames` tramas de ruido determinista (xorshift) de amplitud `amp`.
fn noise(frames: usize, amp: f32) -> Vec<Vec<f32>> {
    let mut s = 0x9e37_79b9_u32;
    (0..frames)
        .map(|_| {
            (0..FRAME_SAMPLES)
                .map(|_| {
                    s ^= s << 13;
                    s ^= s >> 17;
                    s ^= s << 5;
                    (s as f32 / u32::MAX as f32 * 2.0 - 1.0) * amp
                })
                .collect()
        })
        .collect()
}

fn silence(frames: usize) -> Vec<Vec<f32>> {
    vec![vec![0.0; FRAME_SAMPLES]; frames]
}

/// Ruido de ±1,0 exactos (saturación): el signo del ruido.
fn saturated(frames: usize) -> Vec<Vec<f32>> {
    noise(frames, 1.0)
        .into_iter()
        .map(|f| f.into_iter().map(|v| v.signum()).collect())
        .collect()
}

fn feed_all(d: &mut OwwDetector, frames: &[Vec<f32>]) -> Vec<bool> {
    frames.iter().map(|f| d.feed(f)).collect()
}

// ---- from_verified: modelos ----

#[test]
#[cfg_attr(windows, ignore = "necesita onnxruntime.dll del PC: se prueba en T2")]
fn acepta_los_modelos_validos_y_los_de_lote_simbolico() {
    load(EMB, CLS, THRESHOLD);
    load(EMB, CLS_ORD, THRESHOLD);
    load(fx!("embedding_batch_dinamico"), CLS, THRESHOLD);
    load(EMB, fx!("clasificador_batch_dinamico"), THRESHOLD);
}

#[test]
#[cfg_attr(windows, ignore = "necesita onnxruntime.dll del PC: se prueba en T2")]
fn rechaza_un_embedding_roto_con_la_variante_correcta() {
    let e = load_err(fx!("embedding_entrada_mala"), CLS, THRESHOLD);
    assert!(
        matches!(
            e,
            OwwError::BadShape {
                model: "embedding",
                ..
            }
        ),
        "{e}"
    );
    let e = load_err(fx!("embedding_salida_mala"), CLS, THRESHOLD);
    assert!(
        matches!(
            e,
            OwwError::BadShape {
                model: "embedding",
                ..
            }
        ),
        "{e}"
    );
    let e = load_err(fx!("embedding_f64"), CLS, THRESHOLD);
    assert!(
        matches!(
            e,
            OwwError::BadShape {
                model: "embedding",
                ..
            }
        ),
        "{e}"
    );
    let e = load_err(fx!("embedding_nan"), CLS, THRESHOLD);
    assert!(
        matches!(
            e,
            OwwError::BadOutput {
                model: "embedding",
                ..
            }
        ),
        "{e}"
    );
}

#[test]
#[cfg_attr(windows, ignore = "necesita onnxruntime.dll del PC: se prueba en T2")]
fn rechaza_un_clasificador_roto_con_la_variante_correcta() {
    let e = load_err(EMB, fx!("clasificador_entrada_mala"), THRESHOLD);
    assert!(
        matches!(
            e,
            OwwError::BadShape {
                model: "classifier",
                ..
            }
        ),
        "{e}"
    );
    let e = load_err(EMB, fx!("clasificador_salida_mala"), THRESHOLD);
    assert!(
        matches!(
            e,
            OwwError::BadShape {
                model: "classifier",
                ..
            }
        ),
        "{e}"
    );
    let e = load_err(EMB, fx!("clasificador_f64"), THRESHOLD);
    assert!(
        matches!(
            e,
            OwwError::BadShape {
                model: "classifier",
                ..
            }
        ),
        "{e}"
    );
    let e = load_err(EMB, fx!("clasificador_fuera_de_rango"), THRESHOLD);
    assert!(
        matches!(
            e,
            OwwError::BadOutput {
                model: "classifier",
                ..
            }
        ),
        "{e}"
    );
    let e = load_err(EMB, fx!("clasificador_nan"), THRESHOLD);
    assert!(
        matches!(
            e,
            OwwError::BadOutput {
                model: "classifier",
                ..
            }
        ),
        "{e}"
    );
}

#[test]
#[cfg_attr(windows, ignore = "necesita onnxruntime.dll del PC: se prueba en T2")]
fn rechaza_bytes_que_no_son_un_modelo_y_los_modelos_cambiados_de_sitio() {
    let junk = fx!("basura");
    assert!(matches!(load_err(junk, CLS, THRESHOLD), OwwError::Ort(_)));
    assert!(matches!(load_err(EMB, junk, THRESHOLD), OwwError::Ort(_)));
    assert!(matches!(load_err(&[], CLS, THRESHOLD), OwwError::Ort(_)));
    assert!(matches!(load_err(EMB, &[], THRESHOLD), OwwError::Ort(_)));
    // El clasificador donde va el embedding, y al revés: la forma no coincide.
    assert!(matches!(
        load_err(CLS, EMB, THRESHOLD),
        OwwError::BadShape {
            model: "embedding",
            ..
        }
    ));
    assert!(matches!(
        load_err(EMB, EMB, THRESHOLD),
        OwwError::BadShape {
            model: "classifier",
            ..
        }
    ));
}

#[test]
#[cfg_attr(windows, ignore = "necesita onnxruntime.dll del PC: se prueba en T2")]
fn el_umbral_tiene_que_estar_en_cero_exclusivo_y_uno_inclusivo() {
    for ok in [THRESHOLD, 1.0, 0.5, f32::MIN_POSITIVE] {
        load(EMB, CLS, ok);
    }
    for bad in [
        0.0,
        -0.0,
        -0.5,
        1.000_1,
        2.0,
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
    ] {
        let e = load_err(EMB, CLS, bad);
        assert!(matches!(e, OwwError::BadThreshold(_)), "umbral {bad}: {e}");
    }
}

// ---- streaming ----

#[test]
#[cfg_attr(windows, ignore = "necesita onnxruntime.dll del PC: se prueba en T2")]
fn no_puntua_hasta_tener_16_embeddings_y_evalua_solo_al_completar_un_bloque() {
    let mut d = load(EMB, CLS, THRESHOLD);
    let frames = silence(FIRST_SCORE_FRAME + 3);
    for (i, f) in frames.iter().enumerate() {
        let n = i + 1;
        let hit = d.feed(f);
        assert!(!hit, "trama {n}: el silencio no detecta");
        match n {
            ..FIRST_SCORE_FRAME => {
                assert_eq!(d.last_score(), None, "trama {n}: aún no hay 16 embeddings");
                assert!(!d.evaluated(), "trama {n}");
            }
            FIRST_SCORE_FRAME => {
                let s = d.last_score().expect("debe puntuar en la trama 64");
                assert!((s / SILENCE_SCORE - 1.0).abs() < 0.05, "puntuación {s}");
                assert!(d.evaluated());
            }
            // 65 no completa un bloque (el siguiente acaba en la muestra 33 760 → trama 66).
            n if n == FIRST_SCORE_FRAME + 1 => {
                assert!(!d.evaluated(), "trama {n}");
                assert!(d.last_score().is_some(), "conserva la puntuación anterior");
            }
            n if n == FIRST_SCORE_FRAME + 2 => {
                assert!(d.evaluated(), "trama {n} completa el bloque 26");
            }
            // 67 tampoco: el bloque 27 acaba en la muestra 35 040 → trama 69.
            _ => assert!(!d.evaluated(), "trama {n}"),
        }
    }
}

#[test]
#[cfg_attr(windows, ignore = "necesita onnxruntime.dll del PC: se prueba en T2")]
fn ruido_fuerte_detecta_en_la_primera_trama_que_puntua_y_en_las_que_evaluan() {
    let mut d = load(EMB, CLS, THRESHOLD);
    let hits = feed_all(&mut d, &noise(FIRST_SCORE_FRAME + 2, 0.8));
    assert!(hits[..FIRST_SCORE_FRAME - 1].iter().all(|h| !h));
    assert!(hits[FIRST_SCORE_FRAME - 1], "debe detectar en la trama 64");
    assert!(d.last_score().unwrap() >= THRESHOLD);
    // La trama 65 no evalúa: `false` aunque la puntuación siga alta.
    assert!(!hits[FIRST_SCORE_FRAME]);
    assert!(hits[FIRST_SCORE_FRAME + 1], "la 66 evalúa de nuevo");
}

#[test]
#[cfg_attr(windows, ignore = "necesita onnxruntime.dll del PC: se prueba en T2")]
fn el_silencio_nunca_detecta() {
    let mut d = load(EMB, CLS, THRESHOLD);
    assert!(feed_all(&mut d, &silence(200)).iter().all(|h| !h));
}

#[test]
#[cfg_attr(windows, ignore = "necesita onnxruntime.dll del PC: se prueba en T2")]
fn reset_borra_las_ventanas_y_la_cuenta_vuelve_a_empezar() {
    let signal = noise(FIRST_SCORE_FRAME, 0.5);
    let mut fresh = load(EMB, CLS, THRESHOLD);
    feed_all(&mut fresh, &signal);
    let want = fresh.last_score().unwrap();

    let mut d = load(EMB, CLS, THRESHOLD);
    feed_all(&mut d, &noise(100, 0.9));
    assert!(d.last_score().is_some());
    d.reset();
    assert_eq!(d.last_score(), None);
    assert!(!d.evaluated());
    for f in &signal[..FIRST_SCORE_FRAME - 1] {
        d.feed(f);
        assert_eq!(d.last_score(), None);
    }
    d.feed(&signal[FIRST_SCORE_FRAME - 1]);
    // Mismas muestras desde cero: la misma puntuación, bit a bit.
    assert_eq!(d.last_score().map(f32::to_bits), Some(want.to_bits()));
}

#[test]
#[cfg_attr(windows, ignore = "necesita onnxruntime.dll del PC: se prueba en T2")]
fn una_trama_de_longitud_incorrecta_no_entra_en_panico_ni_cuenta() {
    let signal = noise(FIRST_SCORE_FRAME, 0.5);
    let mut d = load(EMB, CLS, THRESHOLD);
    for f in &signal[..FIRST_SCORE_FRAME - 1] {
        d.feed(f);
    }
    for len in [0, 1, FRAME_SAMPLES - 1, FRAME_SAMPLES + 1, 1280, 2560] {
        assert!(!d.feed(&vec![0.9; len]), "longitud {len}");
        assert_eq!(d.last_score(), None, "longitud {len}: no debe avanzar");
        assert!(!d.evaluated(), "longitud {len}");
    }
    // Las malas no contaron: la trama 64 buena sigue siendo la primera que puntúa.
    d.feed(&signal[FIRST_SCORE_FRAME - 1]);
    assert!(d.last_score().is_some());
}

#[test]
#[cfg_attr(windows, ignore = "necesita onnxruntime.dll del PC: se prueba en T2")]
fn dos_detectores_con_la_misma_entrada_dan_las_mismas_salidas() {
    let signal = noise(120, 0.7);
    let (mut a, mut b) = (load(EMB, CLS, THRESHOLD), load(EMB, CLS, THRESHOLD));
    for f in &signal {
        assert_eq!(a.feed(f), b.feed(f));
        assert_eq!(
            a.last_score().map(f32::to_bits),
            b.last_score().map(f32::to_bits)
        );
        assert_eq!(a.evaluated(), b.evaluated());
    }
}

#[test]
#[cfg_attr(windows, ignore = "necesita onnxruntime.dll del PC: se prueba en T2")]
fn ceros_saturacion_y_valores_no_finitos_no_dan_nan_ni_panico() {
    let mut weird = saturated(70);
    weird.push(vec![f32::NAN; FRAME_SAMPLES]);
    weird.push(vec![f32::INFINITY; FRAME_SAMPLES]);
    weird.push(vec![f32::NEG_INFINITY; FRAME_SAMPLES]);
    weird.extend(silence(70));
    let mut d = load(EMB, CLS, THRESHOLD);
    for f in &weird {
        d.feed(f);
        if let Some(s) = d.last_score() {
            assert!(s.is_finite() && (0.0..=1.0).contains(&s), "puntuación {s}");
        }
    }
    assert!(d.last_score().is_some());
}

#[test]
#[cfg_attr(windows, ignore = "necesita onnxruntime.dll del PC: se prueba en T2")]
fn el_clasificador_ve_los_16_embeddings_con_el_mas_viejo_primero() {
    // `clasificador_ordenado` pesa más lo reciente: silencio y luego ruido puntúa alto; ruido y luego
    // silencio, bajo.
    let score = |frames: Vec<Vec<f32>>| {
        let mut d = load(EMB, CLS_ORD, THRESHOLD);
        feed_all(&mut d, &frames);
        d.last_score().expect("debe puntuar")
    };
    let mut rising = silence(40);
    rising.extend(noise(40, 0.8));
    let mut falling = noise(40, 0.8);
    falling.extend(silence(40));
    let (up, down) = (score(rising), score(falling));
    assert!(up > 0.9, "silencio y luego ruido: {up}");
    assert!(down < 0.1, "ruido y luego silencio: {down}");
}

// ---- integración con VoiceGated ----

struct Vad {
    speech: bool,
    calls: Arc<AtomicUsize>,
}

impl SpeechDetector for Vad {
    fn is_speech(&mut self, _frame: &[f32]) -> Result<bool, VadError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(self.speech)
    }
    fn reset(&mut self) {}
}

fn gated(speech: bool) -> (VoiceGated, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let vad = Vad {
        speech,
        calls: calls.clone(),
    };
    let gate = VoiceGated::new(Box::new(load(EMB, CLS, THRESHOLD)), Box::new(vad));
    (gate, calls)
}

#[test]
#[cfg_attr(windows, ignore = "necesita onnxruntime.dll del PC: se prueba en T2")]
fn voice_gated_con_oww_no_se_dispara_sin_voz() {
    let (mut g, calls) = gated(false);
    let hits = feed_all_gated(&mut g, &noise(300, 0.8));
    assert!(hits.iter().all(|h| !h));
    // El detector sí acertó (por eso se le preguntó al VAD): la que frena es la voz.
    assert!(calls.load(Ordering::SeqCst) > 0);
}

#[test]
#[cfg_attr(windows, ignore = "necesita onnxruntime.dll del PC: se prueba en T2")]
fn voice_gated_con_oww_dispara_a_la_segunda_evaluacion_con_voz() {
    // Evaluaciones en las tramas 64 (1.ª) y 66 (2.ª): la 65 no evalúa y no suma ni reinicia.
    let (mut g, _) = gated(true);
    let hits = feed_all_gated(&mut g, &noise(FIRST_SCORE_FRAME + 4, 0.8));
    let first = hits.iter().position(|h| *h).map(|i| i + 1);
    assert_eq!(first, Some(FIRST_SCORE_FRAME + 2));
}

fn feed_all_gated(g: &mut VoiceGated, frames: &[Vec<f32>]) -> Vec<bool> {
    frames.iter().map(|f| g.feed(f)).collect()
}

// ---- fallos del modelo en marcha ----

/// Pasa la carga (con ceros) pero da NaN con silencio: el fallo aparece ya con el detector en marcha.
const EMB_FALLA: &[u8] = fx!("embedding_nan_con_silencio");

#[test]
#[cfg_attr(windows, ignore = "necesita onnxruntime.dll del PC: se prueba en T2")]
fn un_modelo_que_falla_en_marcha_sube_el_contador_sin_panico_y_se_recupera() {
    let mut d = load(EMB_FALLA, CLS, THRESHOLD);
    assert_eq!(d.consecutive_failures(), 0);
    // Con ruido hay puntuación; luego el silencio rompe el embedding en cada bloque.
    feed_all(&mut d, &noise(80, 0.8));
    assert!(d.last_score().is_some());
    assert_eq!(d.consecutive_failures(), 0);
    let mut previous = 0;
    for f in &silence(200) {
        // Al principio la ventana aún trae ruido y puede acertar; con fallos, nunca.
        let hit = d.feed(f);
        let n = d.consecutive_failures();
        assert!(n >= previous, "el contador no baja mientras falla");
        previous = n;
        if n > 0 {
            assert!(!hit);
            assert_eq!(
                d.last_score(),
                None,
                "tras un fallo no queda puntuación vieja"
            );
            assert!(!d.evaluated());
        }
    }
    assert!(previous >= 20, "contador {previous}");
    // Con ruido otra vez el flujo no se atasca: vuelve a puntuar y el contador se reinicia.
    feed_all(&mut d, &noise(300, 0.8));
    assert!(d.last_score().is_some());
    assert_eq!(d.consecutive_failures(), 0);
}

#[test]
#[cfg_attr(windows, ignore = "necesita onnxruntime.dll del PC: se prueba en T2")]
fn reset_pone_a_cero_el_contador_de_fallos() {
    let mut d = load(EMB_FALLA, CLS, THRESHOLD);
    feed_all(&mut d, &silence(100));
    assert!(d.consecutive_failures() > 0);
    d.reset();
    assert_eq!(d.consecutive_failures(), 0);
    assert_eq!(d.last_score(), None);
}

#[test]
#[cfg_attr(windows, ignore = "necesita onnxruntime.dll del PC: se prueba en T2")]
fn las_tramas_de_longitud_incorrecta_no_cuentan_como_fallo_del_modelo() {
    let mut d = load(EMB, CLS, THRESHOLD);
    for _ in 0..10 {
        assert!(!d.feed(&[0.5; 10]));
    }
    assert_eq!(d.consecutive_failures(), 0);
}
