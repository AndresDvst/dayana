//! Arranque de la voz (F3-U07b, W-09c): comprobar las piezas fijas del §0.2.13 y montar las de
//! producción. Lo común (qué piezas, el detector y Silero perezoso) está aquí; lo de cada sistema, en
//! `os` (Linux: `pw-record`, `dayana-stt` y Piper) y en `platform::windows::voice` (WASAPI,
//! `whisper-cli.exe` y `piper.exe`). El `main` de cada sistema las junta con lo del demonio.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use dayana_common::config::VoiceConfig;
use dayana_common::paths::Paths;
use dayana_voice::segment::{Ring, Segmenter};
use dayana_voice::vad::{SILERO_MODEL, SpeechDetector, Vad, VadError};
use dayana_voice::wake::{
    DEFAULT_WAKE_THRESHOLD, DtwDetector, REFRACTORY_SAMPLES, Refractory, VoiceGated, WakeDetector,
};

pub use super::DETECTOR;
use super::VoiceError;
use super::capture::Pieces;
#[cfg(windows)]
use crate::platform::windows::voice as os;
#[cfg(target_os = "linux")]
use linux as os;
#[cfg(target_os = "linux")]
pub use linux::{CLEAN_SOURCE, launcher, launcher_from, pick_recorder, speaker};
pub(crate) use os::check_user_dir;
#[cfg(windows)]
pub use os::{launcher, meet_stt, speaker, stt};

#[cfg(target_os = "linux")]
pub const HELPER: &str = "el ayudante dayana-stt";
#[cfg(windows)]
pub const HELPER: &str = "Whisper (whisper-cli.exe)";
pub(crate) const WHISPER: &str = "el modelo de Whisper";
pub const ORT: &str = "ONNX Runtime";
pub(crate) const SILERO: &str = "el modelo Silero";
pub(crate) const PIPER: &str = "piper";
const PIPER_VOICE: &str = "la voz de piper";
pub const MODELS: &str = "una carpeta de modelos del usuario y sin escritura ajena";
pub const WAKE_DIR: &str =
    "la carpeta models/wake, del usuario y sin escritura de grupo ni de otros";

/// Las piezas fijas, por este orden: el ayudante junto a `exe`, el modelo de Whisper, ONNX Runtime
/// (`ort_lib`), Silero, el detector (`models_dir/wake/` con algo dentro), piper y su voz (el `.onnx`
/// y el `.onnx.json`, que Piper también exige).
/// La primera que falta da `VoiceError::Missing(<nombre>)`, salvo la voz, que da
/// `PiperVoice(<voz>)` para que el aviso diga cuál instalar. Después, los programas: en Linux, el
/// ayudante y su carpeta, del usuario o de root y sin escritura ajena (si no, `Missing(HELPER)`); en
/// Windows, las carpetas de Whisper y de Piper (D-95; `Missing(HELPER)` o `Missing(PIPER)`). Y
/// `models_dir`, del usuario y sin escritura ajena (SEC M2 de U05; si no, `Missing(MODELS)`).
pub fn check_pieces(
    paths: &Paths,
    voice: &VoiceConfig,
    exe: &Path,
    ort_lib: &Path,
) -> Result<(), VoiceError> {
    let models = &paths.models_dir;
    let file = |name, path: &Path| present(name, fs::metadata(path).map(|m| m.is_file()));
    let pieces = [
        (
            HELPER,
            os::helper_file(exe).is_some_and(|h| file(HELPER, &h)),
        ),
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
            os::piper_file(paths, exe).is_some_and(|p| file(PIPER, &p)),
        ),
    ];
    if let Some((name, _)) = pieces.into_iter().find(|(_, there)| !there) {
        return Err(VoiceError::Missing(name));
    }
    let piper_voice = voice.piper_voice();
    if !["onnx", "onnx.json"]
        .iter()
        .all(|ext| file(PIPER_VOICE, &models.join(format!("{piper_voice}.{ext}"))))
    {
        return Err(VoiceError::PiperVoice(piper_voice.to_owned()));
    }
    os::check_programs(exe)?;
    check_user_dir(models).map_err(|e| {
        tracing::warn!("voz: la carpeta de modelos no es segura: {e}");
        VoiceError::Missing(MODELS)
    })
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

/// Lo de Linux: los programas, `pw-record` y el Piper de PipeWire.
#[cfg(target_os = "linux")]
mod linux {
    use std::io;
    use std::path::{Path, PathBuf};

    use dayana_common::config::VoiceConfig;
    use dayana_common::paths::Paths;
    use tokio::sync::mpsc;
    use tokio_util::sync::CancellationToken;

    use super::HELPER;
    use crate::exec::{CmdSpec, CommandRunner};
    use crate::voice::capture::{
        Launcher, RecordCommand, Source, has_node, pw_record_source, pw_record_system, run_dump,
        spawn_recorder,
    };
    use crate::voice::stt::local::helper_path;
    use crate::voice::tts::{
        PiperConfig, PiperSpeaker, SpeakEvent, Speaker, check_owner, check_owner_or_root,
    };
    use crate::voice::{LauncherFactory, VoiceError};

    pub(super) fn helper_file(exe: &Path) -> Option<PathBuf> {
        helper_path(exe)
    }

    pub(super) fn piper_file(paths: &Paths, _exe: &Path) -> Option<PathBuf> {
        Some(paths.data_dir.join("piper").join("piper"))
    }

    /// El ayudante y su carpeta, del usuario o de root y sin escritura ajena.
    pub(super) fn check_programs(exe: &Path) -> Result<(), VoiceError> {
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
        Ok(())
    }

    /// Del usuario y sin escritura de grupo ni de otros.
    pub(crate) fn check_user_dir(path: &Path) -> Result<(), String> {
        safe(path, check_owner)
    }

    /// `stat` (sigue enlaces, como `check_piper`) y el chequeo de dueño y modo.
    fn safe(path: &Path, check: fn(u32, u32) -> Result<(), &'static str>) -> Result<(), String> {
        let st = rustix::fs::stat(path).map_err(|e| e.to_string())?;
        check(st.st_uid, st.st_mode).map_err(str::to_owned)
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

    /// Fuente de PipeWire con el micrófono limpio (guía P-20).
    pub const CLEAN_SOURCE: &str = "dayana_microfono_limpio";

    /// Una vez por arranque: pregunta a `pw-dump` (`dump`, en producción `pw_dump_spec()`) si existe
    /// [`CLEAN_SOURCE`]. Con ella devuelve `base` grabando de ahí. Sin ella, `base` tal cual y un
    /// `info!` (es lo normal sin la guía P-20); si la consulta falla, `base` y un único `warn!`. Ninguno
    /// cita el volcado.
    // shortcut: la fuente solo se mira al arrancar el demonio; si aparece o desaparece después (PipeWire
    // reiniciado, el módulo de eco que llega tarde al iniciar sesión) no se nota hasta reiniciar Dayana.
    // Si desaparece con la voz en marcha, `pw-record` apunta a un nodo que ya no existe: el vigilante de
    // audio avisa y relanza, pero con la misma fuente hasta reiniciar Dayana (comprobarlo en la G3 en el
    // PC). Mejorarlo si en el PC se ve que llega tarde; F6 ordena `dayana.service` tras pipewire y
    // wireplumber.
    pub async fn pick_recorder<R: CommandRunner>(
        runner: &R,
        cancel: &CancellationToken,
        dump: io::Result<CmdSpec>,
        base: RecordCommand,
    ) -> RecordCommand {
        let found = match dump {
            Ok(spec) => run_dump(runner, &spec, cancel)
                .await
                .and_then(|out| has_node(&out, CLEAN_SOURCE).map_err(|e| e.to_string())),
            Err(e) => Err(format!("no se pudo preparar pw-dump: {e}")),
        };
        let why = match found {
            Ok(true) => match pw_record_source(base.clone(), CLEAN_SOURCE) {
                Ok(command) => {
                    tracing::info!("voz: se graba de la fuente {CLEAN_SOURCE}");
                    return command;
                }
                Err(e) => e.to_string(),
            },
            Ok(false) => {
                tracing::info!(
                    "voz: PipeWire no tiene la fuente {CLEAN_SOURCE}; se graba de la entrada por defecto"
                );
                return base;
            }
            Err(e) => e,
        };
        tracing::warn!(
            "voz: sin la fuente {CLEAN_SOURCE} ({why}); se graba de la entrada por defecto"
        );
        base
    }

    /// Como [`launcher`], con la orden ya resuelta: cada intento la lanza igual, sin volver a detectar.
    pub fn launcher_from(command: RecordCommand) -> LauncherFactory {
        Box::new(move || -> Launcher {
            let command = command.clone();
            Box::new(move || Ok(Box::new(spawn_recorder(&command)?) as Box<dyn Source>))
        })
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
}

/// El detector de «Dayana» con las referencias de `models_dir/wake/` y el umbral de `[voice]`.
/// Sin la carpeta es `Missing(DETECTOR)`; si no es del usuario o la pueden escribir otros,
/// `Missing(WAKE_DIR)`; un umbral fuera de rango o una referencia mala es `Detector`.
pub fn detector(paths: &Paths, voice: &VoiceConfig) -> Result<Box<dyn WakeDetector>, VoiceError> {
    let dir = paths.models_dir.join("wake");
    check_user_dir(&dir).map_err(|e| {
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
    // #147: «Dayana» solo si Silero oye voz en la misma trama y a la 2.ª evaluación seguida. Silero
    // propio y perezoso (no el del hilo, que se suelta en reposo).
    let vad = LazyVad::new(paths.models_dir.join(SILERO_MODEL));
    Ok(Box::new(VoiceGated::new(Box::new(detector), Box::new(vad))))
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

/// Silero se carga en la primera trama de `Listen`, nunca al arrancar: ONNX Runtime no se descarga
/// una vez cargado, y el reposo no debe pagarlo (U03, CC-01). Un fallo de carga se guarda y el
/// modelo no se relee hasta pasada una espera (de `VAD_RETRY_BASE`, duplicándose hasta
/// `VAD_RETRY_MAX`); mientras, el hilo lo trata como silencio y acaba en `VadFailed`.
struct LazyVad {
    model: PathBuf,
    loader: Loader,
    vad: Option<Result<Box<dyn SpeechDetector>, String>>,
    /// Solo tras un fallo: (cuándo se puede releer, espera usada).
    retry: Option<(Instant, Duration)>,
    /// Ya se cargó alguna vez: la próxima carga es una recarga tras `release` (para el registro).
    loaded: bool,
}

/// Cómo se carga el VAD desde su modelo (en las pruebas, un doble).
type Loader = Box<dyn FnMut(&Path) -> Result<Box<dyn SpeechDetector>, VadError> + Send>;

const VAD_RETRY_BASE: Duration = Duration::from_secs(30);
const VAD_RETRY_MAX: Duration = Duration::from_secs(300);

impl LazyVad {
    fn new(model: PathBuf) -> LazyVad {
        LazyVad::with_loader(
            model,
            Box::new(|m| Ok(Box::new(Vad::load(m)?) as Box<dyn SpeechDetector>)),
        )
    }

    fn with_loader(model: PathBuf, loader: Loader) -> LazyVad {
        LazyVad {
            model,
            loader,
            vad: None,
            retry: None,
            loaded: false,
        }
    }

    /// `is_speech` con el reloj inyectado (el hilo de audio no tiene runtime de tokio).
    fn is_speech_at(&mut self, frame: &[f32], now: Instant) -> Result<bool, VadError> {
        let vad = match self.vad.take() {
            None => self.load(now),
            Some(Err(_)) if self.retry.is_some_and(|(at, _)| now >= at) => self.load(now),
            Some(vad) => vad,
        };
        match self.vad.insert(vad) {
            Ok(vad) => vad.is_speech(frame),
            Err(e) => Err(VadError::Model(e.clone())),
        }
    }

    /// Lee el modelo; si falla, fija la próxima espera (el primer fallo es `error!`, los
    /// reintentos fallidos `warn!`: uno por intento, no por trama).
    // shortcut: la recarga tras `release` bloquea el hilo de audio; medirla en el PC con este
    // `info!` y, si pasa de ~1 s, precargar el VAD en el `switch(Listen)`.
    fn load(&mut self, now: Instant) -> Result<Box<dyn SpeechDetector>, String> {
        let started = Instant::now();
        let e = match (self.loader)(&self.model) {
            Ok(vad) => {
                let ms = started.elapsed().as_millis();
                let kind = if self.loaded {
                    "recarga"
                } else {
                    "primera carga"
                };
                tracing::info!(ms, kind, "voz: Silero cargado en {ms} ms ({kind})");
                self.retry = None;
                self.loaded = true;
                return Ok(vad);
            }
            Err(e) => e,
        };
        let wait = match self.retry {
            None => {
                tracing::error!("voz: no se pudo cargar Silero: {e}");
                VAD_RETRY_BASE
            }
            Some((_, last)) => {
                let wait = (last * 2).min(VAD_RETRY_MAX);
                tracing::warn!("voz: Silero sigue sin cargar (otro intento en {wait:?}): {e}");
                wait
            }
        };
        self.retry = Some((now + wait, wait));
        Err(e.to_string())
    }
}

impl SpeechDetector for LazyVad {
    fn is_speech(&mut self, frame: &[f32]) -> Result<bool, VadError> {
        self.is_speech_at(frame, Instant::now())
    }

    fn reset(&mut self) {
        if let Some(Ok(vad)) = &mut self.vad {
            vad.reset();
        }
    }

    fn end_listen(&mut self) {
        if let Some(Ok(vad)) = &mut self.vad {
            vad.end_listen();
        }
    }

    /// Suelta la sesión de Silero (AR-18); la próxima trama de `Listen` la vuelve a cargar. Un fallo
    /// guardado se conserva: así no se releería el modelo antes de su espera.
    fn release(&mut self) {
        if matches!(self.vad, Some(Ok(_))) {
            self.vad = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Quiet;

    impl SpeechDetector for Quiet {
        fn is_speech(&mut self, _: &[f32]) -> Result<bool, VadError> {
            Ok(true)
        }
        fn reset(&mut self) {}
    }

    /// AR-18: tras `release` la sesión se suelta y la trama siguiente vuelve a cargarla; sin
    /// `release`, no se recarga.
    #[test]
    fn lazy_vad_recarga_tras_release() {
        let loads = Arc::new(AtomicUsize::new(0));
        let n = loads.clone();
        let mut lazy = LazyVad::with_loader(
            PathBuf::from("modelo"),
            Box::new(move |_| {
                n.fetch_add(1, Ordering::SeqCst);
                Ok(Box::new(Quiet))
            }),
        );
        assert!(lazy.is_speech(&[]).expect("carga"));
        assert!(lazy.is_speech(&[]).expect("sin recargar"));
        assert_eq!(loads.load(Ordering::SeqCst), 1);
        lazy.release();
        assert!(lazy.vad.is_none(), "release no soltó la sesión");
        assert!(lazy.is_speech(&[]).expect("recarga"));
        assert_eq!(loads.load(Ordering::SeqCst), 2, "no recargó tras release");
    }

    /// AR-18: `release` no borra un fallo guardado; dentro de la espera no se relee el modelo y,
    /// pasada, sí.
    #[test]
    fn release_conserva_el_fallo_y_su_espera() {
        let loads = Arc::new(AtomicUsize::new(0));
        let n = loads.clone();
        let mut lazy = LazyVad::with_loader(
            PathBuf::from("modelo"),
            Box::new(move |_| {
                n.fetch_add(1, Ordering::SeqCst);
                Err(VadError::Model("roto".into()))
            }),
        );
        let t0 = Instant::now();
        assert!(lazy.is_speech_at(&[], t0).is_err());
        assert_eq!(loads.load(Ordering::SeqCst), 1);
        lazy.release();
        assert!(lazy.is_speech_at(&[], t0 + Duration::from_secs(1)).is_err());
        assert_eq!(
            loads.load(Ordering::SeqCst),
            1,
            "releyó el modelo antes de su espera"
        );
        assert!(lazy.is_speech_at(&[], t0 + VAD_RETRY_BASE).is_err());
        assert_eq!(
            loads.load(Ordering::SeqCst),
            2,
            "no reintentó pasada la espera"
        );
    }

    /// PT del cierre de F3: no carga al construirse, y un modelo malo falla una vez y se queda
    /// guardado (no se relee en cada trama). Falla antes de cargar ONNX Runtime: el sha256 no casa.
    // Con el modelo basura llega a la comprobación del sha256: en Windows fallaría antes (la DLL).
    #[cfg(unix)]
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

    /// Modelo basura con permisos 0600 (con umask 002 el modelo se rechazaría por otra causa).
    #[cfg(unix)]
    fn junk(model: &Path) {
        use std::os::unix::fs::PermissionsExt;
        fs::write(model, b"no es un modelo").expect("modelo basura");
        fs::set_permissions(model, fs::Permissions::from_mode(0o600)).expect("permisos");
    }

    /// M4 (D-6), PT M1: tras un fallo, el modelo se relee pasada la espera, no en cada trama; la
    /// espera dobla (30, 60, 120, 240 s) y se queda en 300 s. El modelo alterna entre basura y
    /// ausente tras cada relectura, así que un mensaje distinto delata que se releyó.
    #[cfg(unix)]
    #[test]
    fn lazy_vad_dobla_la_espera_hasta_el_tope() {
        let dir = tempfile::tempdir().expect("tempdir");
        let model = dir.path().join(SILERO_MODEL);
        junk(&model);
        let mut lazy = LazyVad::new(model.clone());
        let t0 = Instant::now();
        let mut last = lazy.is_speech_at(&[], t0).expect_err("basura").to_string();
        fs::remove_file(&model).expect("borrar el modelo");
        let mut present = false;
        // (segundos desde t0, ¿relee?): un segundo antes de cada plazo sigue en caché.
        let steps = [
            (1, false),
            (29, false),
            (30, true),
            (89, false),
            (90, true),
            (209, false),
            (210, true),
            (449, false),
            (450, true),
            (749, false),
            (750, true),
            (1049, false),
            (1050, true),
        ];
        for (secs, reload) in steps {
            let got = lazy
                .is_speech_at(&[], t0 + Duration::from_secs(secs))
                .expect_err("sigue fallando")
                .to_string();
            if reload {
                assert_ne!(got, last, "no releyó a los {secs} s");
                last = got;
                if present {
                    fs::remove_file(&model).expect("borrar el modelo");
                } else {
                    junk(&model);
                }
                present = !present;
            } else {
                assert_eq!(got, last, "releyó antes de tiempo, a los {secs} s");
            }
        }
    }
}
