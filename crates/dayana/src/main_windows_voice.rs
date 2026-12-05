//! La voz del demonio de Windows (W-09c T4, #108): monta el `Controller` con las piezas de
//! `dayana::voice::start`, como hace `main_linux`. Sin alguna pieza el demonio sigue sin voz.

use std::convert::Infallible;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use dayana::alerts::{AlertStore, Level};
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
use dayana_voice::vad::{VadError, ort_lib_path};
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
    /// `true` con una reunión en curso: se callan los avisos (P-28).
    pub(crate) meet: watch::Receiver<bool>,
    /// La ranura del Whisper local, la misma que usa Meet (ADR-37).
    pub(crate) local_whisper: Arc<Semaphore>,
}

/// La rama de la voz: como [`voice::run_branch`], no termina nunca; sin voz publica `Off`, lo registra
/// y avisa. Al cancelar `shutdown` para el micrófono y los hijos, y entonces cancela `stopped`.
pub(crate) async fn run_branch(
    setup: VoiceSetup<'_>,
    alerts: Arc<AlertStore>,
    stopped: CancellationToken,
) -> Infallible {
    run_with(setup, ort_lib_path(), lock_watch, alerts, stopped).await
}

/// [`run_branch`] con la ruta de ONNX Runtime y el vigilante del bloqueo inyectados.
async fn run_with<W: Send + 'static>(
    setup: VoiceSetup<'_>,
    ort: Result<PathBuf, VadError>,
    lock_watch: impl FnOnce() -> Watching<W> + Send + 'static,
    alerts: Arc<AlertStore>,
    stopped: CancellationToken,
) -> Infallible {
    let link = Arc::clone(&setup.link);
    // El vigilante del bloqueo vive en este futuro, tanto como la voz: soltarlo la deja bloqueada.
    let (controller, _watcher) = match build(setup, ort, lock_watch).await {
        Ok((controller, watcher)) => (Ok(controller), Some(watcher)),
        Err(e) => (Err(e), None),
    };
    run_voice(controller, link, alerts, stopped).await
}

/// Corre la voz ya montada y, si su vigilante del bloqueo muere en marcha, lo dice.
async fn run_voice(
    controller: Result<Controller, VoiceError>,
    link: Arc<VoiceLink>,
    alerts: Arc<AlertStore>,
    stopped: CancellationToken,
) -> Infallible {
    let watched = controller
        .as_ref()
        .ok()
        .map(|c| (c.lock.clone(), c.shutdown.clone()));
    let death = async {
        if let Some((lock, shutdown)) = watched {
            report_lock_death(lock, shutdown, &alerts).await;
        }
    };
    let voice = voice::run_branch(controller, stopped, link, Arc::clone(&alerts));
    let (never, ()) = tokio::join!(voice, death);
    match never {}
}

/// La fuente del bloqueo solo se cierra con el demonio en marcha si su vigilante murió. El
/// micrófono ya está suelto (fallo cerrado: `LockSink` manda «bloqueada» antes de cerrarla); aquí se
/// registra y se avisa.
async fn report_lock_death(
    mut lock: watch::Receiver<LockState>,
    shutdown: CancellationToken,
    alerts: &AlertStore,
) {
    while lock.changed().await.is_ok() {}
    if shutdown.is_cancelled() {
        return;
    }
    tracing::error!("voz: el vigilante del bloqueo murió en marcha; el micrófono queda suelto");
    alerts.push(Level::Warn, &VoiceError::NoLockWatch.to_string());
}

/// Lo que da [`lock_watch`]: el vigilante, si arrancó, y el estado del bloqueo.
type Watching<W> = (Option<W>, watch::Receiver<LockState>);

/// Comprueba las piezas y monta el controlador. Con un error, lo que no se usa de `s` se suelta aquí.
async fn build<W: Send + 'static>(
    s: VoiceSetup<'_>,
    ort: Result<PathBuf, VadError>,
    lock_watch: impl FnOnce() -> Watching<W> + Send + 'static,
) -> Result<(Controller, W), VoiceError> {
    let ort = ort.map_err(|e| {
        tracing::warn!("voz: {e}");
        VoiceError::Missing(start::ORT)
    })?;
    start::check_pieces(s.paths, &s.config, s.exe, &ort)?;
    let detector = start::detector(s.paths, &s.config)?;
    let (speaker, speak_events) = start::speaker(s.paths, &s.config, s.exe)?;
    let stt = start::stt(s.paths, &s.config, s.secrets, s.exe, s.local_whisper)?;
    // Lo último: sin las demás piezas no hay nada que vigilar. `lock_watch` espera hasta 5 s, así
    // que va fuera del hilo del runtime.
    let (watcher, lock) = tokio::task::spawn_blocking(lock_watch).await.map_err(|e| {
        tracing::error!("voz: no se pudo arrancar el vigilante del bloqueo: {e}");
        VoiceError::NoLockWatch
    })?;
    // Falla cerrado (RF-05): sin vigilante no se abre el micrófono, y `voice::run_branch` lo avisa.
    let watcher = watcher.ok_or(VoiceError::NoLockWatch)?;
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
        meet: s.meet,
        media: s.media,
        mood: s.mood,
    };
    Ok((controller, watcher))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::future::Future;
    use std::io;
    use std::pin::Pin;
    use std::time::Duration;

    use dayana::alerts::announcing_store_if;
    use dayana::daemon::VoiceState;
    use dayana::policy::approval::Approvals;
    use dayana::voice::capture::{Launcher, Source};

    use super::*;

    const NO_WATCH: &str =
        "No puedo saber si la sesión está bloqueada; la voz queda parada hasta reiniciar Dayana";

    /// Las carpetas y el `exe` de una instalación; vacía, o completa con archivos de relleno.
    struct Install {
        dir: tempfile::TempDir,
        paths: Paths,
        exe: PathBuf,
        ort: PathBuf,
    }

    impl Install {
        fn empty() -> Install {
            let dir = tempfile::tempdir().expect("tempdir");
            let root = dir.path();
            let paths = Paths::resolve_windows(root, &root.join("roaming"), &root.join("local"));
            let bin = root.join("bin");
            Install {
                paths,
                exe: bin.join("dayana.exe"),
                ort: bin.join("onnxruntime.dll"),
                dir,
            }
        }

        fn complete() -> Install {
            let i = Install::empty();
            let bin = i.dir.path().join("bin");
            let models = &i.paths.models_dir;
            let config = VoiceConfig::default();
            let voice = config.piper_voice();
            for file in [
                bin.join("whisper").join("whisper-cli.exe"),
                bin.join("piper").join("piper.exe"),
                i.ort.clone(),
                models.join(config.whisper_model()),
                models.join("silero_vad.onnx"),
                models.join(format!("{voice}.onnx")),
                models.join(format!("{voice}.onnx.json")),
                models.join("wake").join("dayana.wav"),
            ] {
                fs::create_dir_all(file.parent().expect("padre")).expect("carpeta");
                fs::write(&file, b"x").expect("pieza");
            }
            fs::write(models.join("wake").join("dayana.wav"), reference_wav()).expect("referencia");
            i
        }
    }

    /// Una referencia que el detector acepta: un barrido de 0,6 s entre silencios.
    fn reference_wav() -> Vec<u8> {
        let rate = 16_000_f64;
        let tone: Vec<f32> = (0..(0.6 * rate) as usize)
            .map(|n| {
                let t = n as f64 / rate;
                let phase =
                    2.0 * std::f64::consts::PI * (300.0 * t + (3000.0 - 300.0) * t * t / 1.2);
                0.5 * phase.sin() as f32
            })
            .collect();
        let silence = vec![0.0_f32; (0.2 * rate) as usize];
        let samples = [silence.as_slice(), tone.as_slice(), silence.as_slice()].concat();
        dayana_voice::wav::wav_bytes(&samples, 16_000).expect("cabe")
    }

    struct NoMedia;

    impl MediaPauser for NoMedia {
        fn pause_playing(&self, _meet: bool) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
            Box::pin(async {})
        }
        fn resume_paused(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
            Box::pin(async {})
        }
    }

    /// Un micrófono mudo; vive mientras alguien tenga su `Arc`.
    struct Mic(#[allow(dead_code)] Arc<()>);

    impl io::Read for Mic {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Ok(0)
        }
    }

    impl Source for Mic {
        fn wait_readable(&mut self, timeout: Duration) -> io::Result<bool> {
            std::thread::sleep(timeout.min(Duration::from_millis(5)));
            Ok(false)
        }
    }

    fn setup<'a>(
        i: &'a Install,
        secrets: &'a Secrets,
        announce: mpsc::Receiver<String>,
    ) -> VoiceSetup<'a> {
        VoiceSetup {
            paths: &i.paths,
            config: VoiceConfig::default(),
            secrets,
            exe: &i.exe,
            link: VoiceLink::new(),
            approvals: Approvals::new(),
            queue: mpsc::channel(1).0,
            slot: Arc::new(TurnSlot::default()),
            shutdown: CancellationToken::new(),
            announce,
            media: None,
            mood: mpsc::channel(1).0,
            meet: watch::channel(false).1,
            local_whisper: Arc::new(Semaphore::new(1)),
        }
    }

    fn said(alerts: &AlertStore) -> Vec<(Level, String)> {
        alerts
            .snapshot()
            .into_iter()
            .map(|a| (a.level, a.text))
            .collect()
    }

    /// Espera como mucho 5 s a que `ok` sea cierto.
    async fn until(what: &str, mut ok: impl FnMut() -> bool) {
        for _ in 0..1000 {
            if ok() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("no ocurrió en 5 s: {what}");
    }

    /// Corre `run_with` hasta que la voz se dé por parada y comprueba: apagada, un único aviso y el
    /// demonio sigue.
    async fn ends_off<W: Send + 'static>(
        i: &Install,
        lock_watch: impl FnOnce() -> Watching<W> + Send + 'static,
        warning: &str,
    ) {
        let (alerts, announce) = announcing_store_if(true, |_| {});
        let secrets = Secrets::default();
        let setup = setup(i, &secrets, announce);
        let link = Arc::clone(&setup.link);
        let shutdown = setup.shutdown.clone();
        let stopped = CancellationToken::new();
        let branch = run_with(
            setup,
            Ok(i.ort.clone()),
            lock_watch,
            Arc::clone(&alerts),
            stopped.clone(),
        );
        tokio::select! {
            never = branch => match never {},
            () = stopped.cancelled() => {}
            () = tokio::time::sleep(Duration::from_secs(10)) => panic!("la voz no se dio por parada"),
        }
        assert_eq!(*link.state().borrow(), VoiceState::Off);
        assert_eq!(said(&alerts), [(Level::Warn, warning.to_owned())]);
        assert!(!shutdown.is_cancelled(), "el demonio sigue");
    }

    /// Falta una pieza (aquí, todas): no se cae, la voz queda apagada, el aviso lo dice en español y
    /// el resto del demonio no se cierra.
    #[tokio::test]
    async fn without_a_piece_the_daemon_runs_without_voice_and_says_so() {
        ends_off(
            &Install::empty(),
            || -> Watching<()> { panic!("sin piezas no hay nada que vigilar") },
            "La voz no arrancó: falta Whisper (whisper-cli.exe)",
        )
        .await;
    }

    /// RF-05: si el vigilante no arranca (error o plazo) o su tarea cae, no se abre la voz y se dice.
    #[tokio::test]
    async fn without_a_lock_watcher_the_voice_stays_off_and_says_so() {
        let i = Install::complete();
        ends_off(
            &i,
            || -> Watching<()> { (None, watch::channel(LockState::Locked).1) },
            NO_WATCH,
        )
        .await;
        ends_off(
            &i,
            || -> Watching<()> { panic!("vigilante roto") },
            NO_WATCH,
        )
        .await;
    }

    #[tokio::test]
    async fn with_every_piece_the_controller_gets_the_watcher_and_the_daemon_pieces() {
        let i = Install::complete();
        let secrets = Secrets::default();
        let media: Arc<dyn MediaPauser> = Arc::new(NoMedia);
        let mut setup = setup(&i, &secrets, mpsc::channel(1).1);
        setup.media = Some(Arc::clone(&media));
        let link = Arc::clone(&setup.link);
        let approvals = Arc::clone(&setup.approvals);
        let (lock, rx) = watch::channel(LockState::Unlocked);
        let (meet_busy, meet_on) = watch::channel(false);
        setup.meet = meet_on;
        let slot = Arc::clone(&setup.local_whisper);

        let (c, _watcher) = build(setup, Ok(i.ort.clone()), move || (Some(()), rx))
            .await
            .expect("monta el controlador");

        // W-12a: la voz ve la reunión y su Whisper local usa la ranura que comparte con Meet.
        meet_busy.send(true).expect("el controlador escucha a Meet");
        assert!(*c.meet.borrow());
        assert!(Arc::strong_count(&slot) > 1);

        for state in [LockState::Unlocked, LockState::Locked, LockState::Unlocked] {
            lock.send(state)
                .expect("el controlador escucha al vigilante");
            assert_eq!(*c.lock.borrow(), state);
        }
        assert!(Arc::ptr_eq(&c.link, &link));
        assert!(Arc::ptr_eq(&c.approvals, &approvals));
        assert!(Arc::ptr_eq(c.media.as_ref().expect("media"), &media));
    }

    /// La voz montada, con un micrófono de mentira y el bloqueo en la mano de la prueba.
    async fn running(
        i: &Install,
    ) -> (
        watch::Sender<LockState>,
        Arc<()>,
        Arc<AlertStore>,
        Arc<VoiceLink>,
        CancellationToken,
        tokio::task::JoinHandle<()>,
    ) {
        let (alerts, announce) = announcing_store_if(true, |_| {});
        let secrets = Secrets::default();
        let (lock, rx) = watch::channel(LockState::Unlocked);
        let (mut c, _) = build(setup(i, &secrets, announce), Ok(i.ort.clone()), move || {
            (Some(()), rx)
        })
        .await
        .expect("monta el controlador");
        let mic = Arc::new(());
        let opened = Arc::clone(&mic);
        c.launcher = Box::new(move || -> Launcher {
            let opened = Arc::clone(&opened);
            Box::new(move || Ok(Box::new(Mic(Arc::clone(&opened))) as Box<dyn Source>))
        });
        let link = Arc::clone(&c.link);
        let shutdown = c.shutdown.clone();
        let store = Arc::clone(&alerts);
        let voice_link = Arc::clone(&link);
        let branch = tokio::spawn(async move {
            match run_voice(Ok(c), voice_link, store, CancellationToken::new()).await {}
        });
        (lock, mic, alerts, link, shutdown, branch)
    }

    /// Referencias a `mic` con el micrófono suelto (la prueba y la fábrica) y abierto (además, el
    /// `Launcher` del hilo y su fuente).
    const CLOSED: usize = 2;
    const OPEN: usize = 4;

    /// RF-05: si el vigilante muere en marcha, el micrófono queda suelto y sale el aviso.
    #[tokio::test]
    async fn if_the_lock_watcher_dies_the_mic_stays_closed_and_it_says_so() {
        let i = Install::complete();
        let (lock, mic, alerts, link, shutdown, branch) = running(&i).await;
        until("micrófono abierto", || Arc::strong_count(&mic) == OPEN).await;
        assert!(said(&alerts).is_empty());

        // Como `LockSink` al soltarse: «bloqueada» y la fuente cerrada, sin que el demonio se cierre.
        lock.send_replace(LockState::Locked);
        drop(lock);

        until("aviso", || !said(&alerts).is_empty()).await;
        until("micrófono suelto", || {
            *link.state().borrow() == VoiceState::PausedLocked && Arc::strong_count(&mic) == CLOSED
        })
        .await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(
            Arc::strong_count(&mic) == CLOSED,
            "volvió a abrir el micrófono"
        );
        assert_eq!(said(&alerts), [(Level::Warn, NO_WATCH.to_owned())]);
        assert!(!shutdown.is_cancelled(), "el demonio sigue");
        branch.abort();
    }

    /// Al cerrarse el demonio, que el vigilante se suelte no es un fallo: no se avisa.
    #[tokio::test]
    async fn closing_the_daemon_does_not_warn_about_the_watcher() {
        let i = Install::complete();
        let (lock, mic, alerts, link, shutdown, branch) = running(&i).await;
        until("micrófono abierto", || Arc::strong_count(&mic) == OPEN).await;

        shutdown.cancel();
        lock.send_replace(LockState::Locked);
        drop(lock);

        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(said(&alerts).is_empty(), "{:?}", said(&alerts));
        assert_ne!(*link.state().borrow(), VoiceState::Off);
        branch.abort();
    }
}
