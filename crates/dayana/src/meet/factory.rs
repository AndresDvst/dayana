//! La fábrica de cada reunión (F5-U08b, ADR-37, RF-02.1b): lo que `main` entrega a `run_branch`.
//! El mismo `[voice].stt` y la MISMA ranura del Whisper local que la voz (CC-01.3); Silero y
//! `pw-record` solo viven durante la reunión.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use dayana_common::config::VoiceConfig;
use dayana_common::db::Db;
use dayana_common::secrets::Secrets;
use dayana_voice::vad::{SILERO_MODEL, SpeechDetector, Vad};
use tokio::sync::{Semaphore, watch};

use super::Wires;
use super::capture::{EdgeDump, pw_record_target};
use super::queue::MeetQueue;
use super::session::{MeetError, SessionDeps};
use crate::daemon::{TurnState, VoiceState};
use crate::exec::{CmdSpec, CommandRunner};
use crate::voice::capture::{Source, pw_record_system, spawn_recorder};
use crate::voice::stt::fallback::from_config;

const MISSING: &str = "el modelo de voz o el ayudante de Whisper";

/// Lo que comparten todas las reuniones del demonio.
pub struct Factory<'a, R: CommandRunner> {
    pub runner: &'a R,
    pub db: &'a Db,
    pub voice: &'a VoiceConfig,
    pub secrets: &'a Secrets,
    pub models_dir: &'a Path,
    /// `dayana-stt`, junto al binario del demonio.
    pub helper: Option<PathBuf>,
    /// La ranura de la voz (ADR-37): nunca una nueva, o habría dos Whisper locales a la vez.
    pub local_slot: Arc<Semaphore>,
    pub turn: watch::Receiver<TurnState>,
    pub voice_state: watch::Receiver<VoiceState>,
    pub home: PathBuf,
    /// La orden de `pw-dump` (`capture::pw_dump_spec` en producción; las pruebas, sin PipeWire).
    pub dump: fn() -> io::Result<CmdSpec>,
}

impl<'a, R: CommandRunner> Factory<'a, R> {
    /// Lo de UNA reunión. Las capturas y Silero se lanzan después, en `Session::start`.
    pub fn deps(&self, wires: Wires) -> Result<SessionDeps<'a, EdgeDump<'a, R>>, MeetError> {
        let silero = self.models_dir.join(SILERO_MODEL);
        let helper = self
            .helper
            .clone()
            .filter(|h| h.is_file() && silero.is_file())
            .ok_or(MeetError::Missing(MISSING))?;
        Ok(SessionDeps {
            presence: EdgeDump {
                runner: self.runner,
                spec: (self.dump)().map_err(|e| MeetError::Dump(e.to_string()))?,
            },
            launch_me: Box::new(|| {
                Ok(Box::new(spawn_recorder(&pw_record_system()?)?) as Box<dyn Source>)
            }),
            launch_others: Box::new(|serial| {
                Ok(Box::new(spawn_recorder(&pw_record_target(serial)?)?) as Box<dyn Source>)
            }),
            make_vad: Box::new(move || {
                Vad::load(&silero)
                    .map(|vad| Box::new(vad) as Box<dyn SpeechDetector>)
                    .map_err(io::Error::other)
            }),
            fallback: from_config(
                self.voice,
                self.secrets,
                self.models_dir,
                helper,
                Arc::clone(&self.local_slot),
            ),
            queue: MeetQueue::new(),
            turn: self.turn.clone(),
            voice: self.voice_state.clone(),
            db: self.db,
            dir: self.home.join("Documentos").join("Reuniones"),
            view: wires.view,
            stop: wires.stop,
            shutdown: wires.shutdown,
            wrap_file: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio_util::sync::CancellationToken;

    use super::*;
    use crate::exec::{CmdEnv, CmdMode, RealRunner};
    use crate::meet::MeetView;

    fn fake_dump() -> io::Result<CmdSpec> {
        Ok(CmdSpec {
            argv: vec!["/usr/bin/pw-dump".to_owned()],
            arg0: None,
            pipe: Vec::new(),
            env: CmdEnv::Clean(Vec::new()),
            workdir: PathBuf::from("/"),
            timeout: Duration::from_secs(5),
            mode: CmdMode::CaptureUpTo(4 << 20),
            read_only: Vec::new(),
        })
    }

    fn wires() -> Wires {
        Wires {
            app: None,
            view: watch::Sender::new(MeetView::default()),
            stop: CancellationToken::new(),
            shutdown: CancellationToken::new(),
        }
    }

    struct Fx {
        dir: tempfile::TempDir,
        db: Db,
        voice: VoiceConfig,
        secrets: Secrets,
        turn: watch::Sender<TurnState>,
        voice_state: watch::Sender<VoiceState>,
    }

    impl Fx {
        fn new() -> Fx {
            let dir = tempfile::tempdir().expect("tempdir");
            let db = Db::open(&dir.path().join("dayana.db")).expect("BD");
            std::fs::write(dir.path().join(SILERO_MODEL), b"onnx").expect("modelo");
            std::fs::write(dir.path().join("dayana-stt"), b"").expect("ayudante");
            Fx {
                dir,
                db,
                voice: VoiceConfig::default(),
                secrets: Secrets::default(),
                turn: watch::Sender::new(TurnState::Idle),
                voice_state: watch::Sender::new(VoiceState::Idle),
            }
        }

        fn factory<'a>(&'a self, slot: &Arc<Semaphore>) -> Factory<'a, RealRunner> {
            Factory {
                runner: &RealRunner,
                db: &self.db,
                voice: &self.voice,
                secrets: &self.secrets,
                models_dir: self.dir.path(),
                helper: Some(self.dir.path().join("dayana-stt")),
                local_slot: Arc::clone(slot),
                turn: self.turn.subscribe(),
                voice_state: self.voice_state.subscribe(),
                home: self.dir.path().to_path_buf(),
                dump: fake_dump,
            }
        }
    }

    #[test]
    fn each_meeting_uses_the_voice_whisper_slot_and_not_a_new_one() {
        let fx = Fx::new();
        let slot = Arc::new(Semaphore::new(1));
        let factory = fx.factory(&slot);
        let before = Arc::strong_count(&slot);
        let first = factory.deps(wires()).expect("primera reunión");
        // El `Fallback` de la reunión guarda la ranura que se le dio: una referencia más, la misma.
        assert_eq!(Arc::strong_count(&slot), before + 1);
        drop(first);
        assert_eq!(Arc::strong_count(&slot), before);
        let second = factory.deps(wires()).expect("segunda reunión");
        assert_eq!(Arc::strong_count(&slot), before + 1);
        drop(second);
    }

    #[test]
    fn without_the_helper_or_the_silero_model_it_says_what_is_missing() {
        let slot = Arc::new(Semaphore::new(1));
        let fx = Fx::new();
        let mut no_helper = fx.factory(&slot);
        no_helper.helper = None;
        assert!(matches!(
            no_helper.deps(wires()),
            Err(MeetError::Missing(_))
        ));
        drop(no_helper);
        std::fs::remove_file(fx.dir.path().join("dayana-stt")).expect("quitar ayudante");
        assert!(matches!(
            fx.factory(&slot).deps(wires()),
            Err(MeetError::Missing(_))
        ));
        let fx = Fx::new();
        std::fs::remove_file(fx.dir.path().join(SILERO_MODEL)).expect("quitar modelo");
        assert!(matches!(
            fx.factory(&slot).deps(wires()),
            Err(MeetError::Missing(_))
        ));
        // Nada de esto toca el Whisper: la ranura no se queda con referencias.
        assert_eq!(Arc::strong_count(&slot), 1);
    }
}
