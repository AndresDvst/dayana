//! Arranque de la voz (F3-U07b): comprobar las piezas fijas del §0.2.13 y montar las de producción
//! (`pw-record`, Silero perezoso y Piper). `main.rs` las junta con lo que comparte el demonio.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use dayana_common::config::VoiceConfig;
use dayana_common::paths::Paths;
use dayana_voice::segment::{Ring, Segmenter};
use dayana_voice::vad::{SILERO_MODEL, SpeechDetector, Vad, VadError};
use dayana_voice::wake::{
    DEFAULT_WAKE_THRESHOLD, DtwDetector, REFRACTORY_SAMPLES, Refractory, WakeDetector,
};
use tokio::sync::mpsc;

use super::capture::{Launcher, Pieces, Source, pw_record_system, spawn_recorder};
use super::stt::local::helper_path;
use super::tts::{
    PiperConfig, PiperSpeaker, SpeakEvent, Speaker, check_owner, check_owner_or_root,
};
use super::{LauncherFactory, VoiceError};

pub const HELPER: &str = "el ayudante dayana-stt";
pub const WHISPER: &str = "el modelo de Whisper";
pub const ORT: &str = "ONNX Runtime";
pub const SILERO: &str = "el modelo Silero";
pub const DETECTOR: &str = "el detector de \"Dayana\"";
pub const PIPER: &str = "piper";
pub const PIPER_VOICE: &str = "la voz de piper";
pub const MODELS: &str = "una carpeta de modelos del usuario y sin escritura ajena";
pub const WAKE_DIR: &str =
    "la carpeta models/wake, del usuario y sin escritura de grupo ni de otros";

/// Las piezas fijas, por este orden: el ayudante junto a `exe`, el modelo de Whisper, ONNX Runtime
/// (`ort_lib`), Silero, el detector (`models_dir/wake/` con algo dentro), piper y su voz (el `.onnx`
/// y el `.onnx.json`, que Piper también exige).
/// La primera que falta da `VoiceError::Missing(<nombre>)`. Después, el ayudante y su carpeta tienen
/// que ser del usuario o de root y sin escritura ajena (si no, `Missing(HELPER)`), y `models_dir`, del
/// usuario y sin escritura ajena, como piper (SEC M2 de U05; si no, `Missing(MODELS)`).
pub fn check_pieces(
    paths: &Paths,
    voice: &VoiceConfig,
    exe: &Path,
    ort_lib: &Path,
) -> Result<(), VoiceError> {
    let models = &paths.models_dir;
    let file = |name, path: &Path| present(name, fs::metadata(path).map(|m| m.is_file()));
    let pieces = [
        (HELPER, helper_path(exe).is_some_and(|h| file(HELPER, &h))),
        (WHISPER, file(WHISPER, &models.join(voice.whisper_model()))),
        (ORT, file(ORT, ort_lib)),
        (SILERO, file(SILERO, &models.join(SILERO_MODEL))),
        (
            DETECTOR,
            present(
                DETECTOR,
                fs::read_dir(models.join("wake")).map(|mut d| d.next().is_some()),
            ),
        ),
        (
            PIPER,
            file(PIPER, &paths.data_dir.join("piper").join("piper")),
        ),
        (
            PIPER_VOICE,
            ["onnx", "onnx.json"].iter().all(|ext| {
                file(
                    PIPER_VOICE,
                    &models.join(format!("{}.{ext}", voice.piper_voice())),
                )
            }),
        ),
    ];
    if let Some((name, _)) = pieces.into_iter().find(|(_, there)| !there) {
        return Err(VoiceError::Missing(name));
    }
    // Hay ayudante: `helper_path` ya dio una ruta con carpeta absoluta.
    if let Some(helper) = helper_path(exe)
        && let Some(dir) = helper.parent()
    {
        for (what, path) in [("el programa", helper.as_path()), ("su carpeta", dir)] {
            safe(path, check_owner_or_root).map_err(|e| {
                tracing::warn!("voz: el ayudante dayana-stt no es seguro ({what}): {e}");
                VoiceError::Missing(HELPER)
            })?;
        }
    }
    safe(models, check_owner).map_err(|e| {
        tracing::warn!("voz: la carpeta de modelos no es segura: {e}");
        VoiceError::Missing(MODELS)
    })
}

/// `stat` (sigue enlaces, como `check_piper`) y el chequeo de dueño y modo.
fn safe(path: &Path, check: fn(u32, u32) -> Result<(), &'static str>) -> Result<(), String> {
    let st = rustix::fs::stat(path).map_err(|e| e.to_string())?;
    check(st.st_uid, st.st_mode).map_err(str::to_owned)
}

/// `NotFound` es que falta; otro error de E/S (permisos, E/S rota) también cuenta como falta, pero
/// se registra para no confundirlo con una pieza sin instalar.
fn present(name: &str, probe: io::Result<bool>) -> bool {
    match probe {
        Ok(there) => there,
        Err(e) if e.kind() == io::ErrorKind::NotFound => false,
        Err(e) => {
            tracing::warn!("voz: no se pudo comprobar {name}: {e}");
            false
        }
    }
}

/// Cada `Launcher` lanza `pw-record` del sistema en cada intento: si no está, el vigilante del hilo
/// lo reintenta y lo avisa con su calendario, sin inundar el registro.
pub fn launcher() -> LauncherFactory {
    Box::new(|| -> Launcher {
        Box::new(|| {
            let recorder = spawn_recorder(&pw_record_system()?)?;
            Ok(Box::new(recorder) as Box<dyn Source>)
        })
    })
}

/// El detector de «Dayana» con las referencias de `models_dir/wake/` y el umbral de `[voice]`.
/// Sin la carpeta es `Missing(DETECTOR)`; si no es del usuario o la pueden escribir otros,
/// `Missing(WAKE_DIR)`; un umbral fuera de rango o una referencia mala es `Detector`.
pub fn detector(paths: &Paths, voice: &VoiceConfig) -> Result<Box<dyn WakeDetector>, VoiceError> {
    let dir = paths.models_dir.join("wake");
    safe(&dir, check_owner).map_err(|e| {
        // Que no exista es que falta el detector, no un problema de permisos.
        if fs::metadata(&dir).is_err_and(|m| m.kind() == io::ErrorKind::NotFound) {
            return VoiceError::Missing(DETECTOR);
        }
        tracing::warn!("voz: la carpeta models/wake no es segura: {e}");
        VoiceError::Missing(WAKE_DIR)
    })?;
    let threshold = voice.wake_threshold().unwrap_or(DEFAULT_WAKE_THRESHOLD);
    let detector = DtwDetector::load(&dir, threshold).map_err(VoiceError::Detector)?;
    tracing::info!(
        "voz: detector de \"Dayana\" con {} referencias y umbral {threshold}",
        detector.refs_len()
    );
    Ok(Box::new(detector))
}

/// Las piezas del hilo de audio de producción, con Silero perezoso.
#[must_use]
pub fn pieces(models_dir: &Path, detector: Box<dyn WakeDetector>) -> Pieces {
    Pieces {
        detector,
        refractory: Refractory::new(REFRACTORY_SAMPLES),
        ring: Ring::new(),
        vad: Box::new(LazyVad::new(models_dir.join(SILERO_MODEL))),
        segmenter: Segmenter::new(),
    }
}

/// Piper con la configuración de producción.
pub fn speaker(
    paths: &Paths,
    voice: &VoiceConfig,
) -> Result<(Box<dyn Speaker>, mpsc::Receiver<SpeakEvent>), VoiceError> {
    let cfg = PiperConfig::system(paths, voice).map_err(VoiceError::Speaker)?;
    let (speaker, events) = PiperSpeaker::new(cfg);
    Ok((Box::new(speaker), events))
}

/// Silero se carga en la primera trama de `Listen`, nunca al arrancar: ONNX Runtime no se descarga
/// una vez cargado, y el reposo no debe pagarlo (U03, CC-01). Un fallo de carga se guarda para no
/// releer el modelo en cada trama; el hilo lo trata como silencio y acaba en `VadFailed`.
// shortcut: el fallo de carga de Silero dura hasta reiniciar el demonio, reintentar si se ve en el uso real
struct LazyVad {
    model: PathBuf,
    vad: Option<Result<Vad, String>>,
}

impl LazyVad {
    fn new(model: PathBuf) -> LazyVad {
        LazyVad { model, vad: None }
    }
}

impl SpeechDetector for LazyVad {
    fn is_speech(&mut self, frame: &[f32]) -> Result<bool, VadError> {
        let model = &self.model;
        let vad = self.vad.get_or_insert_with(|| {
            Vad::load(model).map_err(|e| {
                tracing::error!("voz: no se pudo cargar Silero: {e}");
                e.to_string()
            })
        });
        match vad {
            Ok(vad) => vad.is_speech(frame),
            Err(e) => Err(VadError::Model(e.clone())),
        }
    }

    fn reset(&mut self) {
        if let Some(Ok(vad)) = &mut self.vad {
            vad.reset();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// PT del cierre de F3: no carga al construirse, y un modelo malo falla una vez y se queda
    /// guardado (no se relee en cada trama). Falla antes de cargar ONNX Runtime: el sha256 no casa.
    #[test]
    fn lazy_vad_no_carga_al_construirse_y_guarda_el_fallo() {
        let dir = tempfile::tempdir().expect("tempdir");
        let model = dir.path().join(SILERO_MODEL);
        fs::write(&model, b"no es un modelo").expect("modelo basura");
        let mut lazy = LazyVad::new(model.clone());
        assert!(lazy.vad.is_none(), "cargó Silero al construirse");

        let first = lazy.is_speech(&[]).expect_err("un modelo basura no carga");
        assert!(matches!(first, VadError::Model(_)), "{first}");
        assert!(matches!(lazy.vad, Some(Err(_))), "el fallo no se guardó");

        // Releerlo daría otro error (ya no existe): el mismo prueba que no se relee.
        fs::remove_file(&model).expect("borrar el modelo");
        let second = lazy.is_speech(&[]).expect_err("sigue fallando");
        assert_eq!(second.to_string(), first.to_string());
    }
}
