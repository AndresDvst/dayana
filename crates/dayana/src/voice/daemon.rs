//! Controlador de voz, supervisión y cierre del demonio (fases 3 y 4). Portable (W-09c): el audio, el
//! transcriptor y la voz van inyectados.

use std::convert::Infallible;
use std::future::{Future, pending};
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;

use super::capture::{AudioConfig, Launcher, Pieces};
use super::stt::fallback::Fallback;
use super::tts::{SpeakEvent, Speaker, TtsError};
use super::verified::VerifyError;
use super::voice_loop::{LockState, Phase};
use crate::alerts::{AlertStore, Level};
use crate::daemon::{Request, TurnSlot, VoiceLink, VoiceState};
use crate::policy::approval::Approvals;
use dayana_common::dbus_api::WireMood;
use dayana_voice::wake::WakeError;

/// El nombre de la pieza que falta sin las referencias de «Dayana» (`start::DETECTOR`).
pub const DETECTOR: &str = "el detector de \"Dayana\"";

/// Cada `CloseMic` / `OpenMic` pide un `Launcher` nuevo a la fábrica.
pub type LauncherFactory = Box<dyn FnMut() -> Launcher + Send>;

/// Cada cuánto llega `Tick` al bucle, y solo cuando `needs_tick` (CC-01).
pub const TICK: Duration = Duration::from_millis(200);

/// Por qué la voz no arranca o se detiene.
#[derive(Debug, thiserror::Error)]
pub enum VoiceError {
    /// Falta una pieza fija (§0.2.13); el texto es el que va al registro.
    #[error("la voz no arrancó: falta {0}")]
    Missing(&'static str),
    /// Falta la voz de Piper de `[voice] piper_voice`: un nombre de archivo ya validado, no una ruta.
    #[error(
        "la voz no arrancó: falta la voz de Piper «{0}» (.onnx y .onnx.json en models/); instálala o elige otra en [voice] piper_voice"
    )]
    PiperVoice(String),
    #[error("la voz no arrancó: no se pudo lanzar el hilo de audio: {0}")]
    Audio(#[source] io::Error),
    /// Piper no se puede preparar (p. ej. sin `XDG_RUNTIME_DIR`); el texto no lleva rutas.
    #[error("la voz no arrancó: piper: {0}")]
    Speaker(#[source] TtsError),
    /// Windows: un binario o un modelo de voz que no está en la lista de confianza
    /// ([`VerifyError::Unknown`]); el texto lleva el nombre del archivo, nunca la ruta.
    #[error("la voz no arrancó: {0}")]
    Unpinned(#[source] VerifyError),
    /// Windows (RF-05): sin el vigilante del bloqueo (no arrancó o murió) no se escucha. El texto es
    /// el aviso tal cual lo ve el usuario.
    #[error(
        "No puedo saber si la sesión está bloqueada; la voz queda parada hasta reiniciar Dayana"
    )]
    NoLockWatch,
    /// El detector de «Dayana» no carga (referencias o umbral); `WakeError` no lleva rutas.
    #[error("la voz no arrancó: detector: {0}")]
    Detector(#[source] WakeError),
}

type MediaFut<'a> = Pin<Box<dyn Future<Output = ()> + Send + 'a>>;

/// Pausa y reanuda la música al salir y al volver al reposo (RF-08.14, ADR-41). No pasa por la
/// política ni por aprobaciones: solo manda `Pause`/`Play` a reproductores MPRIS.
pub trait MediaPauser: Send + Sync {
    /// Pausa los reproductores que suenan. `meet`: hay una reunión de Meet (D-33).
    fn pause_playing(&self, meet: bool) -> MediaFut<'_>;
    /// Reanuda solo los que Dayana pausó y siguen en pausa.
    fn resume_paused(&self) -> MediaFut<'_>;
}

/// El controlador de voz con todo lo que usa inyectado (F3-U07b).
pub struct Controller {
    pub launcher: LauncherFactory,
    pub pieces: Pieces,
    pub audio: AudioConfig,
    /// Sin remoto (`stt = local` o sin su clave), «Dayana» arranca el ayudante (`StartHelper`).
    pub stt: Fallback,
    pub speaker: Box<dyn Speaker>,
    /// El receptor que dio el constructor de ESTE `speaker` (p. ej. `PiperSpeaker::new`): con otro,
    /// `StopSpeaking` no vaciaría sus eventos y un `Done` viejo daría por oída una pregunta.
    pub speak_events: mpsc::Receiver<SpeakEvent>,
    pub link: Arc<VoiceLink>,
    pub approvals: Arc<Approvals>,
    pub queue: mpsc::Sender<Request>,
    pub slot: Arc<TurnSlot>,
    pub shutdown: CancellationToken,
    /// Fuente de bloqueo (U08): empieza en `Unknown`; la mueve `lock::feed`.
    pub lock: watch::Receiver<LockState>,
    /// Avisos para decir en voz alta (F5-U03b): los manda `AlertStore::with_announcer`.
    pub announce: mpsc::Receiver<String>,
    /// ¿Hay una reunión en curso? Entonces los avisos solo se ven (P-28).
    pub meet: watch::Receiver<bool>,
    /// La música que se pausa al oír «Dayana» (MA-06); `None` si no hay bus de sesión.
    pub media: Option<Arc<dyn MediaPauser>>,
    /// Las emociones hacia la señal `Mood` (MB-16): aquí, el guiño de «¿estás ahí?».
    pub mood: mpsc::Sender<WireMood>,
}

impl Controller {
    /// Corre hasta que se cancele `shutdown`. `Err` solo si no puede arrancar el hilo de audio.
    pub async fn run(self) -> Result<(), VoiceError> {
        super::controller::run(self).await
    }
}

/// `Phase` → `VoiceState` (decisiones de U07b). Sin `_`: una fase nueva obliga a decidir.
#[must_use]
pub fn voice_state(phase: Phase) -> VoiceState {
    match phase {
        Phase::Idle => VoiceState::Idle,
        Phase::Listening | Phase::Transcribing | Phase::FollowUp => VoiceState::Listening,
        // El «pensando» lo pone el turno, vía `combined`.
        Phase::Thinking => VoiceState::Idle,
        Phase::Speaking => VoiceState::Speaking,
        Phase::Muted => VoiceState::Muted,
        Phase::Deaf => VoiceState::Deaf,
        Phase::PausedLocked => VoiceState::PausedLocked,
    }
}

/// ¿Hace falta `Tick` en esta fase? No en reposo, silenciada ni en la pausa por bloqueo (CC-01).
#[must_use]
pub fn needs_tick(phase: Phase) -> bool {
    match phase {
        Phase::Idle | Phase::Muted | Phase::Deaf | Phase::PausedLocked => false,
        Phase::Listening
        | Phase::Transcribing
        | Phase::Thinking
        | Phase::Speaking
        | Phase::FollowUp => true,
    }
}

/// La rama de `serve` (un futuro más del `select!`): con `Err` registra el error («la voz no arrancó:
/// falta …») y queda inerte; con `Ok` corre el controlador y, cuando éste termina (con o sin error,
/// registrado), también queda inerte. NO TERMINA NUNCA: que la voz falle no puede acabar el `select!`.
/// Al quedar inerte cancela `stopped`: ya no hay hilo de audio, ayudante ni piper (F4-U10). Si la
/// voz no arrancó, publica `VoiceState::Off` en `link` (R-30): la isla no dice «Dayana». `Off` es
/// terminal: nada lo quita hasta un `ReloadConfig` o reiniciar el demonio. El error también va a la
/// isla como aviso (F3.6). Si solo falta el detector, en Linux no se avisa: `voice_off` ya lo dice
/// (O-10). En Windows sí, porque la isla solo dice «Voz no disponible».
pub async fn run_branch(
    controller: Result<Controller, VoiceError>,
    stopped: CancellationToken,
    link: Arc<VoiceLink>,
    alerts: Arc<AlertStore>,
) -> Infallible {
    let ran = match controller {
        Ok(c) => c.run().await,
        Err(e) => Err(e),
    };
    if let Err(e) = ran {
        tracing::error!("{e}");
        link.set_state(VoiceState::Off);
        if let Some(text) = alert_text(&e, cfg!(windows)) {
            alerts.push(Level::Warn, &text);
        }
    }
    stopped.cancel();
    pending().await
}

/// Texto del aviso cuando la voz no arranca. `None` solo en Linux si falta el detector.
fn alert_text(e: &VoiceError, windows: bool) -> Option<String> {
    use dayana_common::ui_text::{DELETE_WAKE_CLIP_HINT, EMPTY_WAKE_FOLDER_HINT};
    let hinted = |hint: &str| {
        // El aviso se corta a 300 (`TEXT_MAX` de `alerts`): se recorta el error, no la pista.
        let room = 300 - 2 - hint.chars().count();
        let text = dayana_common::sanitize_line(&capitalized(&e.to_string()), room);
        Some(format!("{}. {hint}", text.trim_end_matches('.')))
    };
    match (e, windows) {
        (VoiceError::Missing(DETECTOR), false) => None,
        (VoiceError::Missing(DETECTOR), true) => {
            Some(dayana_common::ui_text::MISSING_WAKE_RECORDINGS.to_owned())
        }
        (VoiceError::Detector(WakeError::Reference(_)), true) => hinted(DELETE_WAKE_CLIP_HINT),
        (VoiceError::Detector(WakeError::Folder(_)), true) => hinted(EMPTY_WAKE_FOLDER_HINT),
        _ => Some(capitalized(&e.to_string())),
    }
}

/// `text` con la inicial en mayúscula: el registro dice «la voz…» y la isla, «La voz…».
fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// El cierre ordenado de la voz antes de salir o del re-exec (F4-U10): con `shutdown` ya cancelado,
/// sigue moviendo `branch` (la de [`run_branch`]) hasta que el controlador cierra (micrófono parado
/// y recogido, ayudante y piper soltados) o vence `grace`. `true` si cerró a tiempo; si no, quien
/// llama suelta `branch` y el `Drop` del controlador para el hilo de audio.
pub async fn wait_stopped(
    branch: Pin<&mut impl Future<Output = Infallible>>,
    stopped: &CancellationToken,
    grace: Duration,
) -> bool {
    let stop = async {
        tokio::select! {
            never = branch => match never {},
            () = stopped.cancelled() => {}
        }
    };
    tokio::time::timeout(grace, stop).await.is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alert_text_names_the_missing_recordings_on_windows() {
        assert_eq!(
            alert_text(&VoiceError::Missing(DETECTOR), true).as_deref(),
            Some(dayana_common::ui_text::MISSING_WAKE_RECORDINGS)
        );
    }

    #[test]
    fn alert_text_stays_quiet_when_only_the_detector_is_missing_on_linux() {
        assert_eq!(alert_text(&VoiceError::Missing(DETECTOR), false), None);
    }

    #[test]
    fn alert_text_capitalizes_any_other_error() {
        let err = VoiceError::Missing("el ayudante");
        let expected = Some("La voz no arrancó: falta el ayudante");
        assert_eq!(alert_text(&err, false).as_deref(), expected);
        assert_eq!(alert_text(&err, true).as_deref(), expected);
    }

    #[test]
    fn alert_text_tells_windows_to_delete_unusable_wake_clips() {
        use dayana_common::ui_text::{DELETE_WAKE_CLIP_HINT, EMPTY_WAKE_FOLDER_HINT};
        let folder = VoiceError::Detector(WakeError::Folder("número de .wav no admitido".into()));
        let reference = VoiceError::Detector(WakeError::Reference("«a.wav»: duración".into()));
        for (err, hint) in [
            (&reference, DELETE_WAKE_CLIP_HINT),
            (&folder, EMPTY_WAKE_FOLDER_HINT),
        ] {
            let text = alert_text(err, true).expect("aviso en Windows");
            assert_eq!(text, format!("{}. {hint}", capitalized(&err.to_string())));
        }
        let dotted = VoiceError::Detector(WakeError::Reference("«a.wav»: audio corrupto.".into()));
        let text = alert_text(&dotted, true).expect("aviso en Windows");
        assert!(!text.contains(".."), "{text}");
        let long = VoiceError::Detector(WakeError::Reference("x".repeat(400)));
        let store = AlertStore::new();
        store.push(
            Level::Warn,
            &alert_text(&long, true).expect("aviso en Windows"),
        );
        assert!(store.snapshot()[0].text.ends_with(DELETE_WAKE_CLIP_HINT));
    }

    #[test]
    fn alert_text_skips_the_wake_hints_for_threshold_and_on_linux() {
        let threshold = VoiceError::Detector(WakeError::Threshold(2.0));
        let on_windows = alert_text(&threshold, true).expect("aviso en Windows");
        assert_eq!(on_windows, capitalized(&threshold.to_string()));

        let folder = VoiceError::Detector(WakeError::Folder("número de .wav no admitido".into()));
        let reference = VoiceError::Detector(WakeError::Reference("«a.wav»: duración".into()));
        for err in [&folder, &reference] {
            let on_linux = alert_text(err, false).expect("aviso en Linux");
            assert_eq!(on_linux, capitalized(&err.to_string()));
        }
    }
}
