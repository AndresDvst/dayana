//! Silero VAD con ONNX Runtime cargado en tiempo de ejecución (F3-U03; CC-01.2, RF-02.2, ADR-26,
//! R-25, R-27). Condiciones de SEC sobre `ort`: ver `docs/planes/fase-3.md`, «Revisión SEC previa».
//!
//! Orden obligatorio de `Vad::load`: 1) comprobar la biblioteca, 2) leer y verificar el modelo,
//! 3) `ort::init_from(ruta)`, que es la PRIMERA llamada a `ort` y solo está en `environment`,
//! 4) comprobar la versión, 5) `commit_from_memory` con los bytes ya verificados. Todo fallo es un
//! `VadError`, nunca un pánico.

use std::fmt;
use std::path::{Path, PathBuf};

use ort::session::Session;
use ort::value::Tensor;

use files::{LIBRARY_OWNER, check_library, read_model};
use library::environment;
use stream::{Stream, decide};

/// Biblioteca de Debian (`libonnxruntime1.21`); ruta absoluta fija.
#[cfg(unix)]
pub const ORT_LIB: &str = "/usr/lib/x86_64-linux-gnu/libonnxruntime.so.1.21";
/// Nombre del modelo de Silero dentro de `models_dir` (pieza fija del §0.2.13).
pub const SILERO_MODEL: &str = "silero_vad.onnx";
/// sha256 de `silero_vad.onnx` v6.2.3 (2 327 524 bytes).
const MODEL_SHA256: &str = "1a153a22f4509e292a94e67d6f9b85e8deb25b4988682b7e174c65279d8788e3";
/// Tope del archivo del modelo (~2,4 MB).
const MODEL_MAX_BYTES: u64 = 2_400_000;
/// Muestras de contexto que Silero espera delante de cada trama.
const CONTEXT_SAMPLES: usize = 64;
/// Muestras de la entrada: contexto + trama de 512.
const INPUT_SAMPLES: usize = 576;
/// Valores del estado de Silero, `[2, 1, 128]` aplanado.
const STATE_LEN: usize = 256;
/// Probabilidad desde la que una trama cuenta como voz.
const SPEECH_THRESHOLD: f32 = 0.5;
/// Frecuencia que recibe Silero en su entrada `sr`.
const SAMPLE_RATE: i64 = 16_000;
/// Prefijo del nombre real de la biblioteca; lo que sigue es su versión (`…so.1.21.0`).
#[cfg(unix)]
const LIB_PREFIX: &str = "libonnxruntime.so.";

/// Fallos del VAD. Los textos van en español y sin audio.
#[derive(Debug, thiserror::Error)]
pub enum VadError {
    /// La biblioteca de ONNX Runtime no es de fiar o no se pudo cargar.
    #[error("biblioteca de ONNX Runtime: {0}")]
    Library(String),
    /// El modelo no es de fiar (tipo, dueño, permisos, tamaño, sha256) o no se pudo cargar.
    #[error("modelo de Silero: {0}")]
    Model(String),
    /// La versión de la biblioteca no es la 1.21 contra la que se compiló `ort` (R-27).
    #[error("versión de ONNX Runtime no admitida: {0}")]
    Version(String),
    /// Fallo al crear tensores, ejecutar el modelo o leer su salida (incluye una trama que no mide 512).
    #[error("inferencia de Silero: {0}")]
    Inference(String),
}

mod files;
mod library;
mod stream;
#[cfg(test)]
mod testing;

pub use dayana_common::sha256::sha256;
pub(crate) use files::current_owner;
#[cfg(unix)]
pub use files::open_owned;
pub(crate) use files::read_owned;

/// Detector de voz que recibe el hilo de audio, trama a trama. En producción, [`Vad`]; en las
/// pruebas, un doble.
pub trait SpeechDetector: Send {
    /// ¿Hay voz en `frame` (`FRAME_SAMPLES` muestras f32 mono a 16 kHz, consecutiva a la anterior)?
    fn is_speech(&mut self, frame: &[f32]) -> Result<bool, VadError>;
    /// Olvida el estado entre tramas: la siguiente empieza un flujo nuevo.
    fn reset(&mut self);
    /// La escucha acaba (el hilo sale de `Listen`): el detector puede cerrar su diagnóstico. Por
    /// defecto no hace nada.
    fn end_listen(&mut self) {}
    /// Suelta lo caro (la sesión de ONNX Runtime) si el detector puede volver a cargarlo después;
    /// por defecto no hace nada.
    fn release(&mut self) {}
}

/// Ruta fija de la biblioteca de ONNX Runtime: `ORT_LIB` en Unix; en Windows, `onnxruntime.dll` junto
/// al ejecutable, absoluta y sin leer ninguna variable de entorno (ADR-69).
#[cfg(unix)]
pub fn ort_lib_path() -> Result<PathBuf, VadError> {
    Ok(PathBuf::from(ORT_LIB))
}

#[cfg(windows)]
pub fn ort_lib_path() -> Result<PathBuf, VadError> {
    let exe = std::env::current_exe()
        .map_err(|e| VadError::Library(format!("no se pudo ubicar el ejecutable: {e}")))?;
    let dir = exe
        .parent()
        .ok_or_else(|| VadError::Library("el ejecutable no está dentro de una carpeta".into()))?;
    Ok(dir.join("onnxruntime.dll"))
}

/// Entorno compartido de ONNX Runtime para otros detectores (`oww`, ADR-78): la misma biblioteca fija,
/// con la misma comprobación (`check_library`, dueño root) y el mismo `Environment` que el VAD.
pub(crate) fn shared_environment() -> Result<ort::environment::Environment, VadError> {
    let lib = ort_lib_path()?;
    check_library(&lib, LIBRARY_OWNER)?;
    environment(&lib)
}

/// Silero VAD: una sesión de ONNX Runtime de 1 hilo y el estado entre tramas.
///
/// Varios `Vad` a la vez comparten un único entorno de ONNX Runtime, y la biblioteca, una vez
/// cargada, no se descarga nunca (soltar el `Vad` solo libera su sesión).
pub struct Vad {
    session: Session,
    stream: Stream,
    /// Diagnóstico (#151): lo que dio el modelo desde el último `reset`.
    listen: ListenStats,
}

/// Probabilidad máxima, tramas medidas y nivel de la señal de una escucha, para el `debug!` del
/// #151. El nivel dice si lo que llega al modelo es muy bajo (Silero no es invariante a la escala,
/// y el detector de «Dayana» sí lo es).
#[derive(Debug, Default)]
struct ListenStats {
    peak: f32,
    frames: u32,
    voiced: u32,
    /// Mayor valor absoluto de las muestras vistas.
    max_abs: f32,
    sum_sq: f64,
}

impl ListenStats {
    fn record(&mut self, prob: f32, voice: bool, frame: &[f32]) {
        self.peak = self.peak.max(prob);
        self.frames = self.frames.saturating_add(1);
        self.voiced = self.voiced.saturating_add(u32::from(voice));
        for s in frame {
            self.max_abs = self.max_abs.max(s.abs());
            self.sum_sq += f64::from(*s) * f64::from(*s);
        }
    }

    /// Una línea con las cifras de la escucha (nunca audio), o `None` si no midió ninguna trama.
    fn report(&self, frame_samples: usize) -> Option<String> {
        if self.frames == 0 {
            return None;
        }
        let n = f64::from(self.frames) * frame_samples as f64;
        Some(format!(
            "vad: escucha con probabilidad máxima {:.3}, {} de {} tramas con voz, pico de señal \
             {:.4}, RMS {:.4}",
            self.peak,
            self.voiced,
            self.frames,
            self.max_abs,
            (self.sum_sq / n).sqrt()
        ))
    }
}

impl fmt::Debug for Vad {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Vad")
            .field("stream", &self.stream)
            .finish_non_exhaustive()
    }
}

impl Vad {
    /// Carga la biblioteca fija (`ort_lib_path`) y el modelo `model` (ver el orden en el encabezado del
    /// módulo), con el sha256 `MODEL_SHA256`, el dueño `root` para la biblioteca y el uid propio
    /// para el modelo.
    pub fn load(model: &Path) -> Result<Vad, VadError> {
        Vad::load_with(&ort_lib_path()?, model, MODEL_SHA256)
    }

    /// Como `load` con otra biblioteca y otro sha256 esperado (solo para las pruebas). Misma
    /// comprobación de la biblioteca (dueño root).
    pub(crate) fn load_with(
        ort_lib: &Path,
        model: &Path,
        expected_sha256: &str,
    ) -> Result<Vad, VadError> {
        check_library(ort_lib, LIBRARY_OWNER)?;
        let owner = current_owner().map_err(VadError::Model)?;
        let bytes = read_model(model, owner, expected_sha256, MODEL_MAX_BYTES)?;
        let env = environment(ort_lib)?;
        let opts = |e: ort::Error<_>| VadError::Library(format!("opciones de la sesión: {e}"));
        let session = Session::builder(&env)
            .map_err(|e| VadError::Library(format!("opciones de la sesión: {e}")))?
            .with_intra_threads(1)
            .map_err(opts)?
            .with_inter_threads(1)
            .map_err(opts)?
            .with_intra_op_spinning(false)
            .map_err(opts)?
            .with_inter_op_spinning(false)
            .map_err(opts)?
            .with_memory_pattern(false)
            .map_err(opts)?
            // Sin arena: la de la CPU retiene memoria tras cada sesión y no vuelve a reposo (AR-18).
            .with_execution_providers([ort::ep::CPU::default().with_arena_allocator(false).build()])
            .map_err(opts)?
            // Bytes ya verificados: ni TOCTOU ni `external_data` (condición 3 de SEC).
            .commit_from_memory(&bytes)
            .map_err(|e| VadError::Model(format!("no se pudo cargar: {e}")))?;
        Ok(Vad {
            session,
            stream: Stream::new(),
            listen: ListenStats::default(),
        })
    }

    /// Probabilidad de voz de `frame` (mismo avance de estado que `is_speech`). Solo diagnóstico.
    pub fn probability(&mut self, frame: &[f32]) -> Result<f32, VadError> {
        self.infer(frame).map(|(p, _)| p)
    }

    /// Una trama por el modelo: `(probabilidad, ¿voz?)`. Si falla, no cambia el estado.
    fn infer(&mut self, frame: &[f32]) -> Result<(f32, bool), VadError> {
        let err = |e: ort::Error| VadError::Inference(e.to_string());
        let input = Tensor::from_array(([1usize, INPUT_SAMPLES], self.stream.input(frame)?))
            .map_err(err)?;
        let state =
            Tensor::from_array(([2usize, 1, 128], self.stream.state().to_vec())).map_err(err)?;
        let sr = Tensor::from_array(((), vec![SAMPLE_RATE])).map_err(err)?;
        let outputs = self
            .session
            .run(ort::inputs!["input" => input, "state" => state, "sr" => sr])
            .map_err(err)?;
        // Por nombre: son los del modelo de Silero (C12 los daba por posición, en ese mismo orden).
        let (Some(prob), Some(new_state)) = (outputs.get("output"), outputs.get("stateN")) else {
            return Err(VadError::Inference(
                "el modelo no dio «output» y «stateN»".into(),
            ));
        };
        let (p, voice) = match prob.try_extract_tensor::<f32>().map_err(err)?.1 {
            [p] => (*p, decide(*p)?),
            other => {
                return Err(VadError::Inference(format!(
                    "la probabilidad tiene {} valores",
                    other.len()
                )));
            }
        };
        self.stream
            .advance(frame, new_state.try_extract_tensor::<f32>().map_err(err)?.1)?;
        self.listen.record(p, voice, frame);
        Ok((p, voice))
    }

    /// `debug!` de la escucha que acaba (si midió algo) y vuelta a cero. Solo cifras, nunca audio.
    fn log_listen(&mut self) {
        let s = std::mem::take(&mut self.listen);
        if let Some(line) = s.report(crate::wake::FRAME_SAMPLES) {
            tracing::debug!("{line}");
        }
    }
}

impl Drop for Vad {
    fn drop(&mut self) {
        self.log_listen();
    }
}

impl SpeechDetector for Vad {
    /// Guarda contexto y estado para la trama siguiente; si falla, no los cambia.
    fn is_speech(&mut self, frame: &[f32]) -> Result<bool, VadError> {
        self.infer(frame).map(|(_, voice)| voice)
    }

    fn reset(&mut self) {
        self.log_listen();
        self.stream.reset();
    }

    fn end_listen(&mut self) {
        self.log_listen();
    }
}

// Usa `/proc`, `ORT_LIB` y la biblioteca de Debian: solo Linux.
#[cfg(all(test, unix))]
#[allow(clippy::unwrap_used, clippy::expect_used)] // en pruebas, un fallo de preparación aborta con mensaje
mod tests {
    use super::*;
    use crate::wake::FRAME_SAMPLES;
    use dayana_common::sha256::sha256_hex;
    use std::fs;
    use std::path::PathBuf;

    use super::diag_tests::read_wav_pcm16;

    #[test]
    fn el_sha_fijado_es_hex_minuscula_de_64_caracteres() {
        assert_eq!(MODEL_SHA256.len(), 64);
        assert!(
            MODEL_SHA256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        );
    }

    /// `(RssAnon, RssFile)` en kB, de `/proc/self/status`.
    fn rss_kb() -> (u64, u64) {
        let status = fs::read_to_string("/proc/self/status").unwrap();
        let get = |key: &str| {
            status
                .lines()
                .find_map(|l| l.strip_prefix(key))
                .and_then(|v| v.trim().trim_end_matches("kB").trim().parse::<u64>().ok())
                .unwrap_or_else(|| panic!("falta {key} en /proc/self/status"))
        };
        (get("RssAnon:"), get("RssFile:"))
    }

    #[test]
    #[ignore = "necesita libonnxruntime1.21 y el modelo en ~/.local/share/dayana/models"]
    fn real_silencio_no_es_voz_voz_si_y_rss_de_cargar() {
        let home = std::env::var("HOME").expect("HOME");
        let model = PathBuf::from(home).join(".local/share/dayana/models/silero_vad.onnx");
        let lib = Path::new(ORT_LIB);
        assert!(
            lib.exists(),
            "falta {ORT_LIB} (sudo apt-get install libonnxruntime1.21)"
        );

        assert_eq!(
            sha256_hex(&fs::read(&model).expect("leer el modelo")),
            MODEL_SHA256,
            "MODEL_SHA256 debe ser el del archivo descargado"
        );
        let before = rss_kb();
        let mut vad = Vad::load(&model).expect("cargar Silero");
        let loaded = rss_kb();

        // Silencio: 100 tramas (3,2 s) sin una sola con voz.
        let silence = vec![0.0f32; FRAME_SAMPLES];
        for i in 0..100 {
            assert!(!vad.is_speech(&silence).unwrap(), "trama {i} de silencio");
        }

        // Voz real, si hay: DAYANA_TEST_WAV (WAV PCM16 mono 16 kHz con alguien hablando).
        match std::env::var("DAYANA_TEST_WAV") {
            Ok(wav) => {
                vad.reset();
                let samples = read_wav_pcm16(Path::new(&wav));
                let voiced = samples
                    .as_chunks::<FRAME_SAMPLES>()
                    .0
                    .iter()
                    .filter(|f| vad.is_speech(&f[..]).unwrap())
                    .count();
                println!(
                    "tramas con voz: {voiced} de {}",
                    samples.len() / FRAME_SAMPLES
                );
                assert!(
                    voiced >= 10,
                    "el WAV de voz debía dar al menos 10 tramas con voz"
                );
            }
            Err(_) => println!(
                "AVISO: sin DAYANA_TEST_WAV no se ha probado que la voz dé voz (solo el silencio)"
            ),
        }

        // El estado no se pega entre flujos: tras `reset`, el silencio vuelve a no ser voz.
        vad.reset();
        assert!(!vad.is_speech(&silence).unwrap());

        let used = rss_kb();
        drop(vad);
        let freed = rss_kb();
        println!("RSS (RssAnon, RssFile) en kB:");
        println!("  antes de cargar : {before:?}");
        println!("  tras cargar     : {loaded:?}");
        println!("  tras inferir    : {used:?}");
        println!("  tras soltar     : {freed:?}");
        // Condición 5 de SEC: si ONNX Runtime + Silero pasan de 50 MB, se escala antes del commit.
        let grown_mb = (used.0 + used.1).saturating_sub(before.0 + before.1) / 1024;
        println!("  crecimiento     : {grown_mb} MB");
        assert!(
            grown_mb <= 50,
            "ONNX Runtime + Silero ocupan {grown_mb} MB (> 50): escalar"
        );
    }
}

// Diagnóstico del #151: sin `unix`, para pasarlo también en el PC con Windows.
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)] // en pruebas, un fallo de preparación aborta con mensaje
mod diag_tests {
    use super::*;
    use crate::wake::FRAME_SAMPLES;
    use std::fs;
    use std::path::{Path, PathBuf};

    /// WAV PCM16 mono a 16 kHz mínimo: busca el bloque `data`. Sin crate (hound es del banco).
    pub(super) fn read_wav_pcm16(path: &Path) -> Vec<f32> {
        let b = fs::read(path).unwrap();
        assert!(
            b.len() > 44 && &b[..4] == b"RIFF" && &b[8..12] == b"WAVE",
            "no es un WAV"
        );
        let mut i = 12;
        while i + 8 <= b.len() {
            let size = u32::from_le_bytes(b[i + 4..i + 8].try_into().unwrap()) as usize;
            if &b[i..i + 4] == b"data" {
                let end = (i + 8 + size).min(b.len());
                return b[i + 8..end]
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|c| f32::from(i16::from_le_bytes([c[0], c[1]])) / 32768.0)
                    .collect();
            }
            i += 8 + size + (size & 1);
        }
        panic!("el WAV no tiene bloque data");
    }

    /// Diagnóstico del #151: pasa Silero por un WAV y cuenta qué probabilidades da.
    /// `DAYANA_VAD_WAV=<ruta> [DAYANA_VAD_MODEL=<silero_vad.onnx>] cargo test -p dayana-voice
    /// real_probabilidades -- --ignored --nocapture`. Sin `DAYANA_VAD_MODEL`, en Unix usa
    /// `~/.local/share/dayana/models/silero_vad.onnx`. La biblioteca la da `ort_lib_path()`: en Linux la de
    /// Debian y en Windows `onnxruntime.dll` junto al exe de la prueba (`target\debug\deps\`).
    /// Sin WAV usa un tono y silencio sintéticos (solo prueba que no revienta).
    #[test]
    #[ignore = "necesita ONNX Runtime 1.21 y el modelo de Silero (DAYANA_VAD_MODEL)"]
    fn real_probabilidades_de_un_wav() {
        let model = match std::env::var_os("DAYANA_VAD_MODEL") {
            Some(m) => PathBuf::from(m),
            #[cfg(unix)]
            None => PathBuf::from(std::env::var("HOME").expect("HOME"))
                .join(".local/share/dayana/models/silero_vad.onnx"),
            #[cfg(not(unix))]
            None => panic!("falta DAYANA_VAD_MODEL (ruta de silero_vad.onnx)"),
        };
        let mut vad = Vad::load(&model).expect("cargar Silero");

        let samples = match std::env::var("DAYANA_VAD_WAV") {
            Ok(wav) => {
                let head = fs::read(&wav).expect("leer el WAV");
                let (channels, rate) = (
                    u16::from_le_bytes([head[22], head[23]]),
                    u32::from_le_bytes([head[24], head[25], head[26], head[27]]),
                );
                assert_eq!(
                    (channels, rate),
                    (1, 16_000),
                    "el WAV debe ser mono a 16 kHz"
                );
                read_wav_pcm16(Path::new(&wav))
            }
            Err(_) => {
                println!("AVISO: sin DAYANA_VAD_WAV, señal sintética (tono de 440 Hz y silencio)");
                let tone = (0..16_000)
                    .map(|i| 0.3 * (i as f32 * 440.0 * std::f32::consts::TAU / 16_000.0).sin());
                tone.chain(std::iter::repeat_n(0.0, 16_000)).collect()
            }
        };
        let probs: Vec<f32> = samples
            .as_chunks::<FRAME_SAMPLES>()
            .0
            .iter()
            .map(|f| vad.probability(&f[..]).unwrap())
            .collect();
        assert!(
            !probs.is_empty(),
            "el audio no llega a una trama de {FRAME_SAMPLES}"
        );
        let max = probs.iter().copied().fold(0.0f32, f32::max);
        let mean = probs.iter().sum::<f32>() / probs.len() as f32;
        let over = probs.iter().filter(|&&p| p >= SPEECH_THRESHOLD).count();
        let peak = samples.iter().fold(0.0f32, |m, x| m.max(x.abs()));
        println!(
            "tramas: {}, prob. máxima: {max:.3}, media: {mean:.3}, tramas >= {SPEECH_THRESHOLD}: {over}, pico de la señal: {peak:.3}",
            probs.len()
        );
    }
}

// ADR-69 (A8): la DLL va junto al ejecutable y no se lee ninguna variable de entorno.
#[cfg(all(test, windows))]
#[allow(clippy::unwrap_used, clippy::expect_used)] // en pruebas, un fallo de preparación aborta con mensaje
mod windows_tests {
    use super::*;

    // Tiene que coincidir con la ruta de la prueba de abajo: el hijo la busca por este nombre.
    const TEST_NAME: &str =
        "vad::windows_tests::ort_lib_path_es_absoluta_y_esta_junto_al_ejecutable";

    #[test]
    fn ort_lib_path_es_absoluta_y_esta_junto_al_ejecutable() {
        let path = ort_lib_path().unwrap();
        assert!(path.is_absolute(), "{path:?}");
        assert_eq!(path.file_name().unwrap(), "onnxruntime.dll");
        let exe = std::env::current_exe().unwrap();
        assert_eq!(path.parent(), exe.parent());
    }

    #[test]
    #[allow(clippy::disallowed_methods)] // el hijo es el propio binario de pruebas, sin `reaper`
    fn ort_lib_path_no_lee_ort_dylib_path() {
        // Sin `set_var` (prohibido): se repite la prueba anterior en un proceso hijo con la variable
        // puesta a otra carpeta; si la leyera, el hijo falla.
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", TEST_NAME])
            .env("ORT_DYLIB_PATH", r"C:\otra\onnxruntime.dll")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        // «1 passed» garantiza que el filtro eligió la prueba (con 0 pruebas el hijo saldría bien).
        assert!(
            out.status.success() && stdout.contains("1 passed"),
            "{stdout}\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn load_con_una_dll_sin_version_falla_antes_de_leer_el_modelo_y_sin_el_fallo_cerrado_fijo() {
        // La DLL «x» pasa las ACL (es un temporal propio) pero no tiene recurso de versión: el error
        // es de la biblioteca o de su versión, nunca `Model` (la biblioteca va primero) y nunca el
        // texto del esqueleto que falla siempre.
        let d = crate::vad::testing::TempDir::new("w-load");
        let bad_model = d.file("m.onnx", b"abd", 0);
        let lib = d.file("onnxruntime.dll", b"x", 0);
        let abc = crate::vad::testing::ABC_SHA;
        for r in [
            Vad::load_with(&lib, &bad_model, abc),
            // `Vad::load` busca `onnxruntime.dll` junto al binario de pruebas: no existe.
            Vad::load(&bad_model),
        ] {
            let msg = match r {
                Err(VadError::Library(msg) | VadError::Version(msg)) => msg,
                other => panic!("debía ser Library o Version: {other:?}"),
            };
            assert!(!msg.contains("W-04c"), "{msg}");
        }
    }
}

#[cfg(test)]
mod stats_tests {
    use super::*;
    use crate::wake::FRAME_SAMPLES;

    #[test]
    fn sin_tramas_no_hay_informe() {
        assert!(ListenStats::default().report(FRAME_SAMPLES).is_none());
    }

    /// #151: la escucha cuenta tramas, tramas con voz, probabilidad máxima, pico y RMS.
    #[test]
    fn la_escucha_cuenta_prob_voz_pico_y_rms() {
        let mut s = ListenStats::default();
        let quiet = vec![0.1_f32; FRAME_SAMPLES];
        let mut loud = vec![0.0_f32; FRAME_SAMPLES];
        loud[0] = -0.5;
        s.record(0.2, false, &quiet);
        s.record(0.9, true, &loud);
        assert_eq!((s.frames, s.voiced), (2, 1));
        assert!((s.peak - 0.9).abs() < f32::EPSILON);
        assert!((s.max_abs - 0.5).abs() < f32::EPSILON);
        let line = s.report(FRAME_SAMPLES).expect("hay tramas");
        assert!(line.contains("probabilidad máxima 0.900"), "{line}");
        assert!(line.contains("1 de 2 tramas con voz"), "{line}");
        assert!(line.contains("pico de señal 0.5000"), "{line}");
        // RMS = sqrt((512 * 0.01 + 0.25) / 1024) = 0.0724
        assert!(line.contains("RMS 0.0724"), "{line}");
    }

    /// `take` deja la cuenta a cero: la escucha siguiente no hereda la anterior.
    #[test]
    fn take_deja_la_cuenta_a_cero() {
        let mut s = ListenStats::default();
        s.record(0.7, true, &[0.3; FRAME_SAMPLES]);
        let taken = std::mem::take(&mut s);
        assert_eq!(taken.frames, 1);
        assert!(s.report(FRAME_SAMPLES).is_none());
        assert_eq!(s.max_abs, 0.0);
    }
}
