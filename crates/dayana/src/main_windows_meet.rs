//! Meet del demonio de Windows (W-12a, #48; RF-07.13, ADR-69): el escritorio real de
//! [`dayana::meet_win`] (WASAPI, ventanas y carpeta de documentos) y lo que toma del demonio.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use dayana::alerts::AlertStore;
use dayana::daemon::{TurnState, VoiceState};
use dayana::meet::session::MeetError;
use dayana::meet_win::{AliveFn, Desktop, WinMeet};
use dayana::voice::capture::Source;
use dayana::voice::start;
use dayana_common::config::VoiceConfig;
use dayana_common::db::Db;
use dayana_common::paths::Paths;
use dayana_common::secrets::Secrets;
use dayana_voice::audio::capture::WasapiSource;
use dayana_voice::vad::{SILERO_MODEL, SpeechDetector, Vad, ort_lib_path};
use dayana_win32::audio::default_output_id;
use dayana_win32::window_list::{ProcessWatch, is_shell_process, visible_windows};
use dayana_win32::{KnownFolder, known_folder};
use tokio::sync::{Semaphore, watch};

const MISSING: &str = "el modelo de voz o el ayudante de Whisper";

// shortcut: abrir WASAPI bloquea el hilo del runtime (hasta 5 s con el audio colgado), como
// `Vad::load`; `spawn_blocking` si `StartMeet` tarda en el PC.
struct RealDesktop;

impl Desktop for RealDesktop {
    fn watch(&self, pid: u32) -> io::Result<AliveFn> {
        let watch = ProcessWatch::open(pid)?;
        Ok(Arc::new(move || watch.alive()))
    }

    fn is_shell(&self, pid: u32) -> io::Result<bool> {
        is_shell_process(pid)
    }

    fn visible_pids(&self) -> io::Result<Vec<u32>> {
        // Los títulos son de terceros y aquí no hacen falta.
        Ok(visible_windows()?.into_iter().map(|w| w.pid).collect())
    }

    fn default_output_id(&self) -> io::Result<String> {
        default_output_id()
    }

    fn open_mic(&self) -> io::Result<Box<dyn Source>> {
        Ok(Box::new(WasapiSource::open()?))
    }

    fn open_app(&self, pid: u32) -> io::Result<Box<dyn Source>> {
        Ok(Box::new(WasapiSource::open_app_loopback(pid)?))
    }

    fn open_system(&self) -> io::Result<Box<dyn Source>> {
        Ok(Box::new(WasapiSource::open_system_loopback()?))
    }

    fn meetings_dir(&self) -> io::Result<PathBuf> {
        Ok(known_folder(KnownFolder::Documents)?.join("Reuniones"))
    }
}

/// Lo que Meet toma del demonio.
pub(crate) struct MeetSetup<'a> {
    pub(crate) paths: &'a Paths,
    pub(crate) config: VoiceConfig,
    pub(crate) secrets: &'a Secrets,
    /// El ejecutable del demonio: `whisper\` va junto a él.
    pub(crate) exe: &'a Path,
    pub(crate) db: &'a Db,
    pub(crate) alerts: Arc<AlertStore>,
    /// La ranura del Whisper local de la voz (ADR-37).
    pub(crate) local_slot: Arc<Semaphore>,
    pub(crate) turn: watch::Receiver<TurnState>,
    pub(crate) voice: watch::Receiver<VoiceState>,
}

/// La fábrica de cada reunión. El Whisper y Silero solo se cargan al empezar una (CC-01.3).
pub(crate) fn factory(s: MeetSetup<'_>, whole_system: watch::Sender<bool>) -> WinMeet<'_> {
    let MeetSetup {
        paths,
        config,
        secrets,
        exe,
        db,
        alerts,
        local_slot,
        turn,
        voice,
    } = s;
    let silero = paths.models_dir.join(SILERO_MODEL);
    WinMeet {
        desktop: Arc::new(RealDesktop),
        own_pid: std::process::id(),
        alerts,
        whole_system,
        onedrive_marker: paths.data_dir.join("onedrive-avisado"),
        db,
        make_vad: Arc::new(move || {
            Vad::load(&silero)
                .map(|vad| Box::new(vad) as Box<dyn SpeechDetector>)
                .map_err(io::Error::other)
        }),
        fallback: Box::new(move || {
            let missing = |e: &dyn std::fmt::Display| {
                tracing::warn!("meet: {e}");
                MeetError::Missing(MISSING)
            };
            let ort = ort_lib_path().map_err(|e| missing(&e))?;
            start::meet_stt(paths, &config, secrets, exe, &ort, Arc::clone(&local_slot))
                .map_err(|e| missing(&e))
        }),
        turn,
        voice,
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use dayana::meet;
    use tokio_util::sync::CancellationToken;

    use super::*;

    fn wires(app: u32) -> meet::Wires {
        meet::Wires {
            app: Some(app),
            view: watch::Sender::new(meet::MeetView::default()),
            stop: CancellationToken::new(),
            shutdown: CancellationToken::new(),
        }
    }

    /// El escritorio real: el propio PID y uno que no existe se rechazan antes de abrir audio.
    #[test]
    fn the_real_factory_rejects_itself_and_a_missing_pid() {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths =
            Paths::resolve_windows(dir.path(), &dir.path().join("r"), &dir.path().join("l"));
        let db = Db::open(&dir.path().join("dayana.db")).expect("BD");
        let secrets = Secrets::default();
        let exe = dir.path().join("dayana.exe");
        let factory = factory(
            MeetSetup {
                paths: &paths,
                config: VoiceConfig::default(),
                secrets: &secrets,
                exe: &exe,
                db: &db,
                alerts: AlertStore::new(),
                local_slot: Arc::new(Semaphore::new(1)),
                turn: watch::channel(TurnState::Idle).1,
                voice: watch::channel(VoiceState::Idle).1,
            },
            watch::Sender::new(false),
        );
        for pid in [std::process::id(), 0xFFFF_FFF0] {
            assert!(
                matches!(factory.deps(wires(pid)), Err(MeetError::BadApp)),
                "{pid}"
            );
        }
    }

    /// Sin piezas instaladas, Meet dice que falta algo antes de crear nada; completas, monta el
    /// respaldo con la ranura que se le dio.
    #[test]
    fn meeting_pieces_are_checked_before_starting() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        let paths = Paths::resolve_windows(root, &root.join("r"), &root.join("l"));
        let config = VoiceConfig::default();
        let secrets = Secrets::default();
        let exe = root.join("bin").join("dayana.exe");
        let ort = root.join("bin").join("onnxruntime.dll");
        let slot = Arc::new(Semaphore::new(1));
        let stt = || start::meet_stt(&paths, &config, &secrets, &exe, &ort, Arc::clone(&slot));
        assert!(stt().is_err());
        let pieces = [
            root.join("bin").join("whisper").join("whisper-cli.exe"),
            ort.clone(),
            paths.models_dir.join(config.whisper_model()),
            paths.models_dir.join(SILERO_MODEL),
        ];
        for piece in &pieces {
            fs::create_dir_all(piece.parent().expect("padre")).expect("carpeta");
            fs::write(piece, b"x").expect("pieza");
        }
        let fallback = stt().expect("con todas las piezas");
        assert_eq!(Arc::strong_count(&slot), 2, "la misma ranura");
        drop(fallback);
        for piece in &pieces {
            fs::remove_file(piece).expect("quitar");
            assert!(stt().is_err(), "{}", piece.display());
            fs::write(piece, b"x").expect("reponer");
        }
    }
}
