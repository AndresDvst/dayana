//! La voz del demonio de Windows (W-09c T4, #108): monta el `Controller` con las piezas de
//! `dayana::voice::start`, como hace `main_linux`. Sin alguna pieza el demonio sigue sin voz.

use std::convert::Infallible;
use std::path::Path;
use std::sync::Arc;

use dayana::alerts::AlertStore;
use dayana::daemon::{Request, TurnSlot, VoiceLink};
use dayana::platform::windows::voice::lock_watch;
use dayana::policy::approval::Approvals;
use dayana::voice::capture::AudioConfig;
use dayana::voice::voice_loop::LockState;
use dayana::voice::{self, Controller, MediaPauser, VoiceError, start};
use dayana_common::config::VoiceConfig;
use dayana_common::dbus_api::WireMood;
use dayana_common::paths::Paths;
use dayana_common::secrets::Secrets;
use dayana_voice::audio::lock::LockWatcher;
use dayana_voice::vad::ort_lib_path;
use tokio::sync::{Semaphore, mpsc, watch};
use tokio_util::sync::CancellationToken;

/// Lo que la voz toma del demonio.
pub(crate) struct VoiceSetup<'a> {
    pub(crate) paths: &'a Paths,
    pub(crate) config: VoiceConfig,
    pub(crate) secrets: &'a Secrets,
    /// El ejecutable del demonio: `whisper\` y `piper\` van junto a él.
    pub(crate) exe: &'a Path,
    pub(crate) link: Arc<VoiceLink>,
    pub(crate) approvals: Arc<Approvals>,
    pub(crate) queue: mpsc::Sender<Request>,
    pub(crate) slot: Arc<TurnSlot>,
    pub(crate) shutdown: CancellationToken,
    pub(crate) announce: mpsc::Receiver<String>,
    pub(crate) media: Option<Arc<dyn MediaPauser>>,
    pub(crate) mood: mpsc::Sender<WireMood>,
}

/// La rama de la voz: como [`voice::run_branch`], no termina nunca; sin voz publica `Off`, lo registra
/// y avisa. Al cancelar `shutdown` para el micrófono y los hijos, y entonces cancela `stopped`.
pub(crate) async fn run_branch(
    setup: VoiceSetup<'_>,
    alerts: Arc<AlertStore>,
    stopped: CancellationToken,
) -> Infallible {
    let link = Arc::clone(&setup.link);
    // El vigilante del bloqueo vive en este futuro, tanto como la voz: soltarlo la deja bloqueada.
    let (controller, _watcher) = match build(setup).await {
        Ok((controller, watcher)) => (Ok(controller), watcher),
        Err(e) => (Err(e), None),
    };
    voice::run_branch(controller, stopped, link, alerts).await
}

/// Comprueba las piezas y monta el controlador. Con un error, lo que no se usa de `s` se suelta aquí.
async fn build(s: VoiceSetup<'_>) -> Result<(Controller, Option<LockWatcher>), VoiceError> {
    let ort = ort_lib_path().map_err(|e| {
        tracing::warn!("voz: {e}");
        VoiceError::Missing(start::ORT)
    })?;
    start::check_pieces(s.paths, &s.config, s.exe, &ort)?;
    let detector = start::detector(s.paths, &s.config)?;
    let (speaker, speak_events) = start::speaker(s.paths, &s.config, s.exe)?;
    // shortcut: sin Meet en Windows, la ranura del Whisper local (ADR-37) es solo de la voz; W-12a
    // tanda B debe compartirla.
    let local_whisper = Arc::new(Semaphore::new(1));
    let stt = start::stt(s.paths, &s.config, s.secrets, s.exe, local_whisper)?;
    // Lo último: sin las demás piezas no hay nada que vigilar. `lock_watch` espera hasta 5 s, así
    // que va fuera del hilo del runtime.
    let (watcher, lock) = match tokio::task::spawn_blocking(lock_watch).await {
        Ok(watching) => watching,
        // Falla cerrado (RF-05): sin vigilante, bloqueada.
        Err(e) => {
            tracing::error!(
                "voz: no se pudo arrancar el vigilante del bloqueo; se suelta el micrófono: {e}"
            );
            (None, watch::channel(LockState::Locked).1)
        }
    };
    let controller = Controller {
        launcher: start::launcher(),
        pieces: start::pieces(&s.paths.models_dir, detector),
        audio: AudioConfig::default(),
        stt,
        speaker,
        speak_events,
        link: s.link,
        approvals: s.approvals,
        queue: s.queue,
        slot: s.slot,
        shutdown: s.shutdown,
        lock,
        announce: s.announce,
        // shortcut: sin Meet en Windows hasta W-12a tanda B; esa tanda conecta aquí su estado (P-28).
        meet: watch::channel(false).1,
        media: s.media,
        mood: s.mood,
    };
    Ok((controller, watcher))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use dayana::alerts::announcing_store_if;
    use dayana::daemon::VoiceState;
    use dayana::policy::approval::Approvals;

    use super::*;

    /// Falta una pieza (aquí, todas): no se cae, la voz queda apagada, el aviso lo dice en español y
    /// el resto del demonio no se cierra.
    #[tokio::test]
    async fn without_a_piece_the_daemon_runs_without_voice_and_says_so() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        let paths = Paths::resolve_windows(root, &root.join("roaming"), &root.join("local"));
        let (alerts, announce) = announcing_store_if(true, |_| {});
        let link = VoiceLink::new();
        let shutdown = CancellationToken::new();
        let stopped = CancellationToken::new();
        let setup = VoiceSetup {
            paths: &paths,
            config: VoiceConfig::default(),
            secrets: &Secrets::default(),
            exe: &root.join("dayana.exe"),
            link: Arc::clone(&link),
            approvals: Approvals::new(),
            queue: mpsc::channel(1).0,
            slot: Arc::new(TurnSlot::default()),
            shutdown: shutdown.clone(),
            announce,
            media: None,
            mood: mpsc::channel(1).0,
        };
        tokio::select! {
            never = run_branch(setup, Arc::clone(&alerts), stopped.clone()) => match never {},
            () = stopped.cancelled() => {}
            () = tokio::time::sleep(Duration::from_secs(10)) => panic!("la voz no se dio por parada"),
        }
        assert_eq!(*link.state().borrow(), VoiceState::Off);
        let said: Vec<String> = alerts.snapshot().into_iter().map(|a| a.text).collect();
        assert_eq!(said, ["La voz no arrancó: falta Whisper (whisper-cli.exe)"]);
        assert!(!shutdown.is_cancelled(), "el demonio sigue");
    }
}
