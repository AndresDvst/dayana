//! La voz en Windows: la fuente WASAPI cumple el trait `Source` de `crate::voice::capture` (que vive
//! en este crate porque ve tanto a `dayana-voice` como a `Source`; W-09b) y las piezas con las que
//! `crate::voice::start` arranca la voz (W-09c). `whisper-cli.exe` y `piper.exe` van cada uno en su
//! carpeta junto al demonio: Piper trae su propia `onnxruntime.dll`, distinta de la del VAD.

use std::fs::OpenOptions;
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use dayana_common::config::VoiceConfig;
use dayana_common::paths::Paths;
use dayana_common::secrets::Secrets;
use dayana_voice::audio::capture::WasapiSource;
use dayana_voice::audio::lock::LockWatcher;
use dayana_voice::vad::SILERO_MODEL;
use tokio::sync::{Semaphore, mpsc, watch};

use crate::voice::capture::{Launcher, Source};
use crate::voice::helper::BarrierLauncher;
use crate::voice::start::{HELPER, ORT, PIPER, SILERO, WHISPER};
use crate::voice::stt::cli::{CliTranscriber, WHISPER_EXE, WhisperFiles};
use crate::voice::stt::fallback::{Fallback, with_local};
use crate::voice::stt::local_threads;
use crate::voice::tts::speaker_win::{PIPER_EXE, PiperFiles, WasapiOutput, WinSpeaker};
use crate::voice::tts::{SpeakEvent, Speaker};
use crate::voice::verified::{check_bin_dir, d95_reason};
use crate::voice::voice_loop::LockState;
use crate::voice::{LauncherFactory, VoiceError};

/// Carpeta de `whisper-cli.exe` y sus DLL, junto al ejecutable del demonio.
const WHISPER_DIR: &str = "whisper";
/// Carpeta de `piper.exe`, sus DLL y `espeak-ng-data`, junto al ejecutable del demonio.
const PIPER_DIR: &str = "piper";

impl Source for dayana_voice::audio::capture::WasapiSource {
    /// Delega en `WasapiSource::wait_readable`, que ya cumple el contrato de `Source`.
    fn wait_readable(&mut self, timeout: Duration) -> io::Result<bool> {
        dayana_voice::audio::capture::WasapiSource::wait_readable(self, timeout)
    }

    fn dropped_samples(&self) -> u64 {
        dayana_voice::audio::capture::WasapiSource::dropped_samples(self)
    }
}

/// La carpeta `name` junto a `exe`; `None` si `exe` no tiene una carpeta absoluta.
fn bin_dir(exe: &Path, name: &str) -> Option<PathBuf> {
    exe.parent()
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
}

pub(crate) fn helper_file(exe: &Path) -> Option<PathBuf> {
    bin_dir(exe, WHISPER_DIR).map(|dir| dir.join(WHISPER_EXE))
}

pub(crate) fn piper_file(_paths: &Paths, exe: &Path) -> Option<PathBuf> {
    bin_dir(exe, PIPER_DIR).map(|dir| dir.join(PIPER_EXE))
}

/// Las carpetas de Whisper y de Piper solo las pueden escribir el usuario y los administradores
/// (D-95). Se repite antes de cada lanzamiento (`check_bin_dir` en `cli` y `speaker_win`).
pub(crate) fn check_programs(exe: &Path) -> Result<(), VoiceError> {
    for (piece, name) in [(HELPER, WHISPER_DIR), (PIPER, PIPER_DIR)] {
        let dir = bin_dir(exe, name).ok_or(VoiceError::Missing(piece))?;
        check_bin_dir(&dir).map_err(|e| {
            tracing::warn!("voz: {e}");
            VoiceError::Missing(piece)
        })?;
    }
    Ok(())
}

/// Como `check_owner` en Linux: la carpeta es del usuario actual y nadie de fuera puede escribirla
/// (D-95). El motivo no lleva la ruta ni el SID.
pub(crate) fn check_user_dir(path: &Path) -> Result<(), String> {
    /// Sin esta marca `CreateFileW` no abre carpetas.
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;

    // Primero por ruta: también rechaza una ruta relativa, UNC o de dispositivo antes de abrirla.
    dayana_win32::check_not_writable_by_others(path).map_err(|e| d95_reason(&e))?;
    let dir = OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
        .map_err(|e| format!("no se pudo abrir: {e}"))?;
    let owner = dayana_win32::file_owner_sid(&dir)
        .map_err(|e| format!("no se pudo saber su dueño: {e}"))?;
    let user = dayana_win32::current_user_sid()
        .map_err(|e| format!("no se pudo saber el usuario actual: {e}"))?;
    if owner != user {
        return Err("es de otro usuario".to_owned());
    }
    Ok(())
}

/// Cada `Launcher` abre el micrófono por defecto en cada intento: si falla, el vigilante del hilo lo
/// reintenta y lo avisa con su calendario.
pub fn launcher() -> LauncherFactory {
    Box::new(|| -> Launcher { Box::new(|| Ok(Box::new(WasapiSource::open()?) as Box<dyn Source>)) })
}

/// El respaldo de `[voice]` con `whisper-cli.exe` de local. `local_slot` es la ranura del Whisper
/// local que comparten todos los `Fallback` del demonio (ADR-37).
///
/// # Errors
/// `Unpinned` si `[voice] whisper_model` no está en la lista de confianza.
pub fn stt(
    paths: &Paths,
    voice: &VoiceConfig,
    secrets: &Secrets,
    exe: &Path,
    local_slot: Arc<Semaphore>,
) -> Result<Fallback, VoiceError> {
    let dir = bin_dir(exe, WHISPER_DIR).ok_or(VoiceError::Missing(HELPER))?;
    let files = WhisperFiles::pinned(dir, paths.models_dir.clone(), voice.whisper_model())
        .map_err(VoiceError::Unpinned)?;
    let local = CliTranscriber::new(
        BarrierLauncher,
        files,
        local_threads(),
        local_slot,
        dayana_common::ram::read_ram,
    );
    Ok(with_local(voice, secrets, Box::new(local)))
}

/// [`stt`] para una reunión (W-12a): antes comprueba que estén `whisper-cli.exe`, el modelo, ONNX
/// Runtime (`ort`) y Silero, para decirlo al arrancar y no al primer trozo.
///
/// # Errors
/// `Missing` con la pieza que falta; los de [`stt`].
pub fn meet_stt(
    paths: &Paths,
    voice: &VoiceConfig,
    secrets: &Secrets,
    exe: &Path,
    ort: &Path,
    local_slot: Arc<Semaphore>,
) -> Result<Fallback, VoiceError> {
    let models = &paths.models_dir;
    for (name, path) in [
        (HELPER, helper_file(exe)),
        (WHISPER, Some(models.join(voice.whisper_model()))),
        (ORT, Some(ort.to_path_buf())),
        (SILERO, Some(models.join(SILERO_MODEL))),
    ] {
        if !path.is_some_and(|p| p.is_file()) {
            return Err(VoiceError::Missing(name));
        }
    }
    stt(paths, voice, secrets, exe, local_slot)
}

/// `piper.exe` con la barrera y la salida WASAPI.
///
/// # Errors
/// `Unpinned` si `[voice] piper_voice` no está en la lista de confianza.
pub fn speaker(
    paths: &Paths,
    voice: &VoiceConfig,
    exe: &Path,
) -> Result<(Box<dyn Speaker>, mpsc::Receiver<SpeakEvent>), VoiceError> {
    let dir = bin_dir(exe, PIPER_DIR).ok_or(VoiceError::Missing(PIPER))?;
    let files = PiperFiles::pinned(dir, paths.models_dir.clone()).map_err(VoiceError::Unpinned)?;
    // Se dice al arrancar, no en la primera respuesta.
    files
        .voice(voice.piper_voice())
        .map_err(VoiceError::Unpinned)?;
    let (speaker, events) = WinSpeaker::new(BarrierLauncher, WasapiOutput, files, voice.clone());
    Ok((Box::new(speaker), events))
}

/// El bloqueo de la sesión para `Controller::lock`. El vigilante se guarda mientras viva la voz:
/// soltarlo la deja como bloqueada. En Windows falla cerrado (RF-05): si muere o no se sabe el estado
/// (también con la sesión desconectada), la voz lo trata como bloqueada y suelta el micrófono; sin
/// vigilante (`None`) la voz no arranca. El demonio avisa de las dos cosas.
// shortcut: si WTS no arranca o muere no se reintenta y la voz queda parada hasta reiniciar el
// demonio; reintentar como en Linux si se ve en el PC.
pub fn lock_watch() -> (Option<LockWatcher>, watch::Receiver<LockState>) {
    lock_watch_from(LockWatcher::start)
}

type LockEmit = Box<dyn Fn(LockState) + Send + Sync>;

fn lock_watch_from<W>(
    start: impl FnOnce(LockEmit) -> io::Result<W>,
) -> (Option<W>, watch::Receiver<LockState>) {
    let (tx, rx) = watch::channel(LockState::Unknown);
    let feed = LockSink(tx);
    let watcher = match start(Box::new(move |state| feed.send(state))) {
        Ok(watcher) => Some(watcher),
        Err(e) => {
            tracing::error!(
                "voz: no arrancó el vigilante del bloqueo; se suelta el micrófono: {e}"
            );
            None
        }
    };
    (watcher, rx)
}

/// El extremo que escribe el vigilante.
struct LockSink(watch::Sender<LockState>);

impl LockSink {
    fn send(&self, state: LockState) {
        let state = match state {
            LockState::Unknown => {
                tracing::warn!(
                    "voz: no se sabe si la sesión está bloqueada; se suelta el micrófono"
                );
                LockState::Locked
            }
            known => known,
        };
        // `send_replace` no falla aunque la voz ya no escuche.
        self.0.send_replace(state);
    }
}

impl Drop for LockSink {
    /// El vigilante soltó su aviso (se paró o su hilo cayó): que lo último no sea «desbloqueada».
    fn drop(&mut self) {
        tracing::info!("voz: el vigilante del bloqueo se paró; se suelta el micrófono");
        self.0.send_replace(LockState::Locked);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use LockState::{Locked, Unknown, Unlocked};

    type Emit = Box<dyn Fn(LockState) + Send + Sync>;

    /// El doble del vigilante: guarda el aviso, como el hilo real, hasta que se suelta.
    fn watching(first: LockState) -> (Option<Emit>, watch::Receiver<LockState>) {
        lock_watch_from(move |emit: Emit| {
            emit(first);
            Ok(emit)
        })
    }

    #[test]
    fn lo_que_dice_el_vigilante_llega_y_lo_desconocido_cuenta_como_bloqueada() {
        let (watcher, rx) = watching(Unlocked);
        let emit = watcher.expect("arrancó");
        assert_eq!(*rx.borrow(), Unlocked);
        for (said, seen) in [(Locked, Locked), (Unlocked, Unlocked), (Unknown, Locked)] {
            emit(said);
            assert_eq!(*rx.borrow(), seen, "{said:?}");
        }
    }

    #[test]
    fn si_el_vigilante_no_arranca_queda_como_bloqueada() {
        let (watcher, rx) = lock_watch_from(|emit: Emit| -> io::Result<()> {
            emit(Unknown);
            Err(io::Error::other("WTS"))
        });
        assert!(watcher.is_none());
        assert_eq!(*rx.borrow(), Locked);
    }

    #[test]
    fn si_el_vigilante_muere_sin_avisar_queda_como_bloqueada() {
        let (watcher, rx) = watching(Unlocked);
        drop(watcher);
        assert_eq!(*rx.borrow(), Locked);
        assert!(rx.has_changed().is_err(), "la fuente queda cerrada");
    }

    #[test]
    #[ignore = "PC real: WTS en la sesión interactiva desbloqueada; no la bloquea"]
    fn el_estado_real_es_unlocked_varias_veces_en_el_mismo_hilo_y_en_hilos_nuevos() {
        fn read() {
            let (watcher, rx) = lock_watch();
            assert!(watcher.is_some(), "el vigilante no arrancó");
            assert_eq!(*rx.borrow(), Unlocked);
        }
        for _ in 0..5 {
            read();
        }
        for _ in 0..5 {
            std::thread::spawn(read).join().expect("hilo nuevo");
        }
    }
}
