//! Arranque del demonio sin D-Bus (F1-U09a): comprobaciones previas, cola de peticiones y trabajador.

use std::ffi::OsString;
#[cfg(target_os = "linux")]
use std::fs::{DirBuilder, Permissions};
use std::io::{self, BufRead, Write};
#[cfg(target_os = "linux")]
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use dayana_common::accent::Accent;
use dayana_common::config::{AlertsConfig, AppsOff, Config, ConfigError, VoiceConfig};
use dayana_common::db::{Db, DbError};
use dayana_common::dbus_api::{WireMood, WireState};
use dayana_common::island::IslandPosition;
use dayana_common::paths::Paths;
use dayana_common::secrets::{Secrets, SecretsError};
use dayana_common::{cut_chars, is_unsafe_char};
use dayana_voice::wake::MAX_REFS;
use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::{mpsc, oneshot, watch};
use tokio_util::sync::CancellationToken;
use tracing::Level as LogLevel;
use tracing_subscriber::filter::Targets;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::{SubscriberInitExt, TryInitError};

use crate::agent::session::Session;
use crate::agent::turn::{Input, close_cut_turn};
use crate::agent::{Conversation, SessionId, ToolCtx, TurnChannel, TurnError};
use crate::alerts::{AlertStore, Level};
use crate::exec::CommandRunner;
use crate::google::GoogleApp;
use crate::logging::RedactingMakeWriter;
use crate::providers::Router;
use crate::voice::record_wake;

/// Por qué un dictado no dio texto (PN4b).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DictateError {
    /// No se pudo abrir: la voz no está en reposo, hay Meet, una aprobación o ya se dicta.
    Busy,
    /// Algo lo cortó (`Cancel`, bloqueo, Meet, silencio, «Dayana», micrófono, aprobación).
    Cancelled,
    /// No se oyó voz en el plazo o el Whisper no sacó texto.
    NothingHeard,
    /// No hay voz: no arrancó, se paró o su controlador ya no está.
    Unavailable,
    /// El Whisper falló o no respondió a tiempo.
    Failed,
    /// No hay memoria para cargar el Whisper local (ADR-73, W-13a): nunca se manda el audio a un
    /// remoto que el usuario no eligió.
    NoMemory,
}

/// Peticiones pendientes como máximo (arquitectura §5.3).
pub const QUEUE_CAP: usize = 4;

/// Texto máximo de una petición, en bytes: protege la RAM en reposo (CC-01) y los tokens.
pub const MAX_TEXT_BYTES: usize = 32 * 1024;

/// Cuánto espera SIGTERM al trabajador antes de salir: más que los 2 s entre SIGTERM y SIGKILL
/// de los grupos de procesos de `exec` (ADR-20).
pub const SHUTDOWN_GRACE: Duration = Duration::from_secs(5);

/// Lo que publica la propiedad `State` de D-Bus: `combined` de `TurnState` y `VoiceState`. Nadie lo
/// escribe directamente.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Idle,
    Thinking,
    /// Hay una aprobación pendiente.
    Approval,
    /// La voz oye la orden (F3-U07a).
    Listening,
    /// La voz habla.
    Speaking,
    /// La voz está silenciada con `SetMuted`.
    Muted,
    /// La voz está en pausa con la sesión bloqueada.
    PausedLocked,
    /// El micrófono no da audio (RF-03.4, F4-U11).
    Deaf,
    /// La voz no arrancó o se cayó (R-30, F4-U11).
    VoiceOff,
}

/// El estado del turno: lo escriben el trabajador (`Thinking`) y el bucle con herramientas
/// (`Approval`, F2-U07). Un tipo aparte para que el turno no pueda escribir un estado de la voz:
///
/// ```compile_fail
/// use dayana::daemon::{TurnState, VoiceState};
/// let turn = tokio::sync::watch::Sender::new(TurnState::Idle);
/// turn.send_replace(VoiceState::Speaking);
/// ```
///
/// Control (sí compila): lo mismo con un estado del turno.
///
/// ```
/// use dayana::daemon::TurnState;
/// let turn = tokio::sync::watch::Sender::new(TurnState::Idle);
/// turn.send_replace(TurnState::Thinking);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnState {
    Idle,
    Thinking,
    Approval,
}

/// El estado de la voz: solo lo escribe el controlador de voz, con `VoiceLink::set_state`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoiceState {
    Idle,
    Listening,
    Speaking,
    /// Lo deriva la voz de `VoiceLink::muted()`; `SetMuted` solo cambia el `bool`.
    Muted,
    PausedLocked,
    /// El micrófono no da audio (`Phase::Deaf`).
    Deaf,
    /// Sin voz: no arrancó o se cayó el hilo de audio. El modo texto sigue.
    Off,
}

/// El estado que publica D-Bus. Prioridad: Approval > Speaking > Thinking > Listening >
/// PausedLocked > Muted > Deaf > VoiceOff > Idle.
#[must_use]
pub fn combined(turn: TurnState, voice: VoiceState) -> State {
    match (turn, voice) {
        (TurnState::Approval, _) => State::Approval,
        (_, VoiceState::Speaking) => State::Speaking,
        (TurnState::Thinking, _) => State::Thinking,
        (TurnState::Idle, VoiceState::Listening) => State::Listening,
        (TurnState::Idle, VoiceState::PausedLocked) => State::PausedLocked,
        (TurnState::Idle, VoiceState::Muted) => State::Muted,
        (TurnState::Idle, VoiceState::Deaf) => State::Deaf,
        (TurnState::Idle, VoiceState::Off) => State::VoiceOff,
        (TurnState::Idle, VoiceState::Idle) => State::Idle,
    }
}

/// El valor de la propiedad `State` para `state`: el texto de [`WireState`], el mismo tipo que
/// leen la ventana y la isla (por D-Bus en Linux y por la tubería en Windows).
pub fn state_str(state: State) -> &'static str {
    let wire = match state {
        State::Idle => WireState::Idle,
        State::Thinking => WireState::Thinking,
        State::Approval => WireState::Approval,
        State::Listening => WireState::Listening,
        State::Speaking => WireState::Speaking,
        State::Muted => WireState::Muted,
        State::PausedLocked => WireState::PausedLocked,
        State::Deaf => WireState::Deaf,
        State::VoiceOff => WireState::VoiceOff,
    };
    wire.as_str()
}

/// ¿Se puede reiniciar el demonio con `ReloadConfig` (F4-U10)? Solo sin turno, sin aprobación y
/// sin que la voz oiga o hable: el re-exec cortaría lo que esté en marcha.
#[must_use]
pub fn may_reload(state: State) -> bool {
    // Sin `_ =>`: un estado nuevo debe decidir si deja recargar. Sin audio o sin voz no hay nada
    // que cortar, y recargar puede arreglarlo (O-10).
    match state {
        State::Idle | State::Muted | State::PausedLocked | State::Deaf | State::VoiceOff => true,
        State::Thinking | State::Approval | State::Listening | State::Speaking => false,
    }
}

/// Argumentos del demonio que no se entienden.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error(
    "uso: dayana [--muted | --record-wake [1-8] | --google-login [<client_secret.json>] [calendar] [gmail] [drive]] (en Windows: dayana --text | --pipe | --record-wake [1-8])"
)]
pub struct UsageError;

/// Qué hace el proceso según sus argumentos.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DaemonMode {
    /// El demonio; `muted` = arranca silenciada (lo añade el re-exec de `ReloadConfig`).
    Run { muted: bool },
    /// `--google-login [<ruta>] [calendar] [gmail]` (MB-10a, MC-02): el consentimiento de Google, sin
    /// D-Bus ni voz. Sin ruta, usa el cliente guardado; sin apps, todas las de `GoogleApp::ALL`.
    GoogleLogin {
        json: Option<PathBuf>,
        apps: Vec<GoogleApp>,
    },
    /// `--text` (W-04c): el demonio de Windows en modo texto, por la consola. En Linux no existe.
    Text,
    /// `--pipe` (W-05, D5): el demonio de Windows con la tubería con nombre y aprobaciones de verdad.
    /// En Linux no existe. `muted`: el reinicio tras `ReloadConfig` conserva el silencio (`--pipe --muted`).
    Pipe { muted: bool },
    /// `--record-wake [N]` (#119): graba `takes` referencias de «Dayana» por la consola y sale. En
    /// los dos sistemas.
    RecordWake { takes: usize },
}

/// Los argumentos del demonio, sin el nombre del programa: nada, solo `--muted`, solo `--text`, solo `--pipe`,
/// `--record-wake` con como mucho un número de 1 a `MAX_REFS`,
/// `--google-login` con como mucho una ruta (no vacía ni con forma de opción) y nombres de apps, o
/// el alias de siempre, `--calendar-login` con exactamente una ruta.
pub fn parse_daemon_args(args: &[OsString]) -> Result<DaemonMode, UsageError> {
    let is_path = |a: &OsString| !a.is_empty() && !a.as_encoded_bytes().starts_with(b"-");
    match args {
        [] => Ok(DaemonMode::Run { muted: false }),
        [one] if one == "--muted" => Ok(DaemonMode::Run { muted: true }),
        [one] if one == "--text" => Ok(DaemonMode::Text),
        [one] if one == "--pipe" => Ok(DaemonMode::Pipe { muted: false }),
        [one, two] if one == "--pipe" && two == "--muted" => Ok(DaemonMode::Pipe { muted: true }),
        [flag] if flag == "--record-wake" => Ok(DaemonMode::RecordWake {
            takes: record_wake::DEFAULT_TAKES,
        }),
        [flag, n] if flag == "--record-wake" => (1..=MAX_REFS)
            .find(|takes| n.to_str() == Some(takes.to_string().as_str()))
            .map(|takes| DaemonMode::RecordWake { takes })
            .ok_or(UsageError),
        [flag, path] if flag == "--calendar-login" && is_path(path) => {
            Ok(DaemonMode::GoogleLogin {
                json: Some(PathBuf::from(path)),
                apps: vec![GoogleApp::Calendar],
            })
        }
        [flag, rest @ ..] if flag == "--google-login" => {
            let (mut json, mut apps) = (None, Vec::new());
            for a in rest {
                if let Some(app) = a.to_str().and_then(GoogleApp::from_key) {
                    if !apps.contains(&app) {
                        apps.push(app);
                    }
                } else if is_path(a) && json.is_none() {
                    json = Some(PathBuf::from(a));
                } else {
                    return Err(UsageError);
                }
            }
            if apps.is_empty() {
                apps.extend(GoogleApp::ALL);
            }
            Ok(DaemonMode::GoogleLogin { json, apps })
        }
        _ => Err(UsageError),
    }
}

/// Si el proceso debe tener una consola visible (ADR-77): solo el demonio `--pipe` (o el que lanza el
/// reinicio, `--pipe --muted`) va sin ella. Mira los argumentos crudos, no el parseo: `--pipe` con
/// cualquier otra cosa NO es el modo pipe. `args` llega sin el nombre del programa.
pub fn wants_console(args: &[std::ffi::OsString]) -> bool {
    // Un `--pipe` con más argumentos no es ese modo (ADR-77), así que sí abre consola.
    !matches!(args, [a] if a == "--pipe")
        && !matches!(args, [a, b] if a == "--pipe" && b == "--muted")
}

/// Lo que comparten el demonio y el controlador de voz (F3-U07a): el estado de la voz, el silencio,
/// la última transcripción y el aviso de `Cancel()`. Los `watch` guardan el valor aunque nadie mire.
/// Los campos son privados: cada lado solo escribe lo suyo.
#[derive(Debug)]
pub struct VoiceLink {
    state: watch::Sender<VoiceState>,
    /// `SetMuted`; empieza en `false` y no se guarda entre reinicios, salvo el re-exec de
    /// `ReloadConfig`, que lo pasa con `--muted`.
    muted: watch::Sender<bool>,
    /// `Cancel()` lo despierta con `send_replace(())`.
    cancel: watch::Sender<()>,
    transcript: watch::Sender<String>,
    /// `PreviewVoice` deja aquí la muestra; el controlador de voz la recoge (MB-07b).
    preview: watch::Sender<Option<VoiceSample>>,
    /// Hay una muestra pedida o sonando: otra da `LimitsExceeded` hasta `finish_preview`.
    previewing: AtomicBool,
    /// `Send` con `aloud=true` deja aquí la respuesta que Dayana debe decir; el controlador la
    /// recoge y la vacía (MB-17e, ADR-59 de PN.5). Si llegan dos, gana la última.
    say: watch::Sender<Option<String>>,
    /// `Dictate` deja aquí por dónde contestar; el controlador de voz lo recoge y lo vacía (PN4b).
    dictation: watch::Sender<Option<DictationSlot>>,
    /// Hay un dictado pedido o en marcha: otro da `Busy` hasta `finish_dictation`.
    dictating: AtomicBool,
    /// `cancel_dictation` lo despierta: quien dictaba se fue.
    dictation_cancel: watch::Sender<()>,
}

/// Por donde vuelve el texto dictado (ya saneado) a quien lo pidió (PN4b).
pub type DictationSlot = oneshot::Sender<Result<String, DictateError>>;

/// Una muestra de voz de Ajustes (MB-07b, RF-06.7): la voz (un nombre ya validado, no una ruta) y los
/// tres parámetros de Piper, ya dentro de sus `*_RANGE`. Vale para un solo lanzamiento de Piper.
#[derive(Debug, Clone, PartialEq)]
pub struct VoiceSample {
    pub voice: String,
    pub length_scale: f32,
    pub noise_scale: f32,
    pub noise_w: f32,
}

/// Ya hay una muestra pedida o sonando.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreviewBusy;

/// Máximo de caracteres de `Transcript`.
pub const MAX_TRANSCRIPT_CHARS: usize = 500;
/// Máximo de caracteres de un dictado (PN4b).
pub const MAX_DICTATION_CHARS: usize = 2_000;

/// Una línea segura para mostrar: `\n` y `\t` pasan a espacio, se quitan los de `is_unsafe_char` y
/// queda en `max` caracteres como mucho («…» incluido, con `cut_chars`).
pub(crate) fn clean_line(text: &str, max: usize) -> String {
    cut_chars(
        text.chars()
            .map(|c| if matches!(c, '\n' | '\t') { ' ' } else { c })
            .filter(|c| !is_unsafe_char(*c)),
        max,
    )
}

impl VoiceLink {
    pub fn new() -> Arc<Self> {
        Self::with_muted(false)
    }

    /// Como [`VoiceLink::new`], ya silenciada si `muted`: el arranque con `--muted` tras un
    /// `ReloadConfig` (F4-U10).
    pub fn with_muted(muted: bool) -> Arc<Self> {
        Arc::new(Self {
            state: watch::Sender::new(VoiceState::Idle),
            muted: watch::Sender::new(muted),
            cancel: watch::Sender::new(()),
            transcript: watch::Sender::new(String::new()),
            preview: watch::Sender::new(None),
            previewing: AtomicBool::new(false),
            say: watch::Sender::new(None),
            dictation: watch::Sender::new(None),
            dictating: AtomicBool::new(false),
            dictation_cancel: watch::Sender::new(()),
        })
    }

    /// Lo escribe solo el controlador de voz. `Off` es final: tras él no se vuelve a ningún otro
    /// valor, porque la voz de este demonio ya no corre (cada re-exec crea un `VoiceLink` nuevo).
    pub(crate) fn set_state(&self, state: VoiceState) {
        // Como `send_replace` (avisa también con el mismo valor), salvo después de `Off`.
        self.state.send_if_modified(|now| {
            let open = *now != VoiceState::Off;
            if open {
                *now = state;
            }
            open
        });
    }

    /// Solo para las pruebas: lo mismo que escribe el controlador de voz. No es API.
    #[doc(hidden)]
    pub fn set_state_for_test(&self, state: VoiceState) {
        self.set_state(state);
    }

    pub fn state(&self) -> watch::Receiver<VoiceState> {
        self.state.subscribe()
    }

    /// El valor actual, sin suscribirse (la propiedad `State`).
    pub(crate) fn current_state(&self) -> VoiceState {
        *self.state.borrow()
    }

    pub fn muted(&self) -> watch::Receiver<bool> {
        self.muted.subscribe()
    }

    /// `SetMuted`: solo el demonio (D-Bus en Linux, la bandeja en Windows).
    pub fn set_muted(&self, muted: bool) {
        self.muted.send_replace(muted);
    }

    /// Un receptor nuevo, que no ve los `Cancel()` de antes: la voz pide uno por orden, así un
    /// «para» viejo no corta la siguiente.
    pub fn cancelled(&self) -> watch::Receiver<()> {
        self.cancel.subscribe()
    }

    /// `Cancel()`: solo el demonio.
    pub(crate) fn cancel(&self) {
        self.cancel.send_replace(());
    }

    /// Solo para las pruebas: lo mismo que `Cancel()` por D-Bus. No es API.
    #[doc(hidden)]
    pub fn cancel_for_test(&self) {
        self.cancel();
    }

    /// Solo para las pruebas: lo mismo que `SetMuted` por D-Bus. No es API.
    #[doc(hidden)]
    pub fn set_muted_for_test(&self, muted: bool) {
        self.set_muted(muted);
    }

    /// Guarda la transcripción saneada: `\n` y `\t` pasan a espacio, se quitan los de
    /// `is_unsafe_char` y queda en `MAX_TRANSCRIPT_CHARS` como mucho. Con `cut_chars` el total no pasa
    /// del tope aunque se corte («…» incluido).
    pub fn set_transcript(&self, text: &str) {
        self.transcript
            .send_replace(clean_line(text, MAX_TRANSCRIPT_CHARS));
    }

    pub fn transcript(&self) -> watch::Receiver<String> {
        self.transcript.subscribe()
    }

    /// Un receptor de las muestras (MB-07b): el controlador de voz lo pide al arrancar.
    pub fn previews(&self) -> watch::Receiver<Option<VoiceSample>> {
        self.preview.subscribe()
    }

    /// `PreviewVoice`: reserva el hueco de la muestra y la publica. `Err` si ya hay una (el hueco se
    /// libera con [`VoiceLink::finish_preview`]). Solo el demonio.
    pub(crate) fn request_preview(&self, sample: VoiceSample) -> Result<(), PreviewBusy> {
        // `swap`: dos llamadas a la vez no toman las dos el hueco.
        if self.previewing.swap(true, Ordering::AcqRel) {
            return Err(PreviewBusy);
        }
        self.preview.send_replace(Some(sample));
        Ok(())
    }

    /// Solo para las pruebas: lo mismo que hace `PreviewVoice` tras validar. No es API.
    #[doc(hidden)]
    pub fn request_preview_for_test(&self, sample: VoiceSample) -> Result<(), PreviewBusy> {
        self.request_preview(sample)
    }

    /// Un receptor de las respuestas a decir (MB-17e): el controlador de voz lo pide al arrancar.
    pub fn say_replies(&self) -> watch::Receiver<Option<String>> {
        self.say.subscribe()
    }

    /// `Send` con `aloud=true`: publica la respuesta de un turno para decirla. Solo el demonio. Sin
    /// controlador de voz que la recoja no se publica: no se queda en RAM (CC-01, privacidad).
    pub(crate) fn say_reply(&self, text: String) {
        if self.say.receiver_count() == 0 {
            tracing::debug!("voz: respuesta «Con voz» sin decir: no hay controlador de voz");
            return;
        }
        self.say.send_replace(Some(text));
    }

    /// El controlador de voz: recoge la respuesta a decir y la vacía del enlace (CC-01, privacidad).
    pub(crate) fn take_say_reply(&self) -> Option<String> {
        // Sin aviso si ya estaba vacío: `send_replace` avisa siempre y el bucle giraría (AR-02).
        let mut taken = None;
        self.say.send_if_modified(|v| {
            taken = v.take();
            taken.is_some()
        });
        taken
    }

    /// Solo para las pruebas: lo mismo que hace `Send` con `aloud=true` y un turno bueno. No es API.
    #[doc(hidden)]
    pub fn say_reply_for_test(&self, text: String) {
        self.say_reply(text);
    }

    /// El controlador de voz: la muestra acabó, se cortó o se descartó; vuelve a haber hueco.
    pub(crate) fn finish_preview(&self) {
        self.previewing.store(false, Ordering::Release);
    }

    /// Un receptor de las peticiones de dictado (PN4b): el controlador de voz lo pide al arrancar.
    pub(crate) fn dictations(&self) -> watch::Receiver<Option<DictationSlot>> {
        self.dictation.subscribe()
    }

    /// Un receptor del aviso de «quien dictaba se fue».
    pub(crate) fn dictation_cancels(&self) -> watch::Receiver<()> {
        self.dictation_cancel.subscribe()
    }

    /// `Dictate`: toma el hueco y publica la petición. `Busy` si ya hay uno; si no, `Unavailable` sin
    /// controlador de voz o con la voz en `Off`, sin dejar nada publicado ni el hueco tomado. Solo el
    /// demonio.
    pub(crate) fn request_dictation(
        &self,
    ) -> Result<oneshot::Receiver<Result<String, DictateError>>, DictateError> {
        // `swap`: dos llamadas a la vez no toman las dos el hueco.
        if self.dictating.swap(true, Ordering::AcqRel) {
            return Err(DictateError::Busy);
        }
        if self.voice_gone() {
            self.finish_dictation();
            return Err(DictateError::Unavailable);
        }
        let (tx, rx) = oneshot::channel();
        self.dictation.send_replace(Some(tx));
        // La voz pudo pararse entre la primera mirada y la publicación, con su barrido final ya hecho
        // (`Exec::drop_dictation`): nadie la recogería. Si sigue aquí se retira; si ya la recogió el
        // controlador, él contesta.
        if self.voice_gone() && self.take_dictation().is_some() {
            self.finish_dictation();
            return Err(DictateError::Unavailable);
        }
        Ok(rx)
    }

    /// No queda quien recoja un dictado: ni controlador suscrito ni voz que no esté en `Off`.
    fn voice_gone(&self) -> bool {
        self.dictation.receiver_count() == 0 || self.current_state() == VoiceState::Off
    }

    /// Solo para las pruebas: lo mismo que `Dictate` tras comprobar quién llama. No es API.
    #[doc(hidden)]
    pub fn request_dictation_for_test(
        &self,
    ) -> Result<oneshot::Receiver<Result<String, DictateError>>, DictateError> {
        self.request_dictation()
    }

    /// Solo para las pruebas: lo que hace `Dictate` si quien llama se va. No es API.
    #[doc(hidden)]
    pub fn cancel_dictation_for_test(&self) {
        self.cancel_dictation();
    }

    /// El controlador de voz recoge la petición y la vacía del enlace (una sola vez).
    pub(crate) fn take_dictation(&self) -> Option<DictationSlot> {
        // Sin aviso si ya estaba vacío, como `take_say_reply` (AR-02).
        let mut taken = None;
        self.dictation.send_if_modified(|v| {
            taken = v.take();
            taken.is_some()
        });
        taken
    }

    /// El controlador de voz: el dictado acabó o se cortó; vuelve a haber hueco.
    pub(crate) fn finish_dictation(&self) {
        self.dictating.store(false, Ordering::Release);
    }

    /// La ventana se fue: el controlador corta el dictado en marcha (no `cancel`: no corta habla ajena).
    pub(crate) fn cancel_dictation(&self) {
        self.dictation_cancel.send_replace(());
    }
}

/// Respuesta de un turno: la sesión y el texto del asistente, o el error para el usuario.
pub type Reply = Result<(SessionId, String), TurnError>;

/// Una petición de texto en la cola, con su canal de respuesta.
#[derive(Debug)]
pub struct Request {
    pub text: String,
    pub new_session: bool,
    /// Decide qué conversación atiende la petición.
    pub channel: TurnChannel,
    /// Id de la sesión que se quiere retomar dentro de ella misma (ADR-59 de PN.5); `None` sigue
    /// el flujo de siempre. La cabeza de la cadena la resuelve el trabajador con `Db::resume_target`.
    pub resume: Option<SessionId>,
    /// Ruta absoluta de un archivo que el usuario adjuntó (PN4a, ADR-61); `None` sin adjunto. El
    /// demonio la lee y la clasifica; la ventana no decide nada.
    pub attachment: Option<String>,
    pub reply: oneshot::Sender<Reply>,
    /// Token de esta petición, hijo del de cierre del demonio (lo crea `enqueue_with`). Lo cancelan
    /// `Cancel()`, la desconexión de quien la pidió y SIGTERM.
    pub cancel: CancellationToken,
}

/// El token del turno en curso, para que `Cancel()` lo alcance. Solo lo publica el trabajador
/// (con `Published`) y solo lo retira el propio turno o `cancel`; con la cola vacía no hay token.
#[derive(Debug, Default)]
pub struct TurnSlot {
    current: Mutex<Option<CancellationToken>>,
}

impl TurnSlot {
    /// Dentro solo hay un `Option`, que ningún pánico deja a medias, y negarse dejaría un turno
    /// al que `Cancel()` no llega.
    fn lock(&self) -> MutexGuard<'_, Option<CancellationToken>> {
        lock_recovering(&self.current, "del turno en curso")
    }

    /// `true` mientras hay un turno publicado.
    pub fn is_published(&self) -> bool {
        self.lock().is_some()
    }

    /// Cancela el turno publicado y lo retira; `false` si no había ninguno (no que esté parado:
    /// entre sacar la petición de la cola y publicarla también es `false`).
    pub(crate) fn cancel(&self) -> bool {
        let turn = self.lock().take();
        turn.inspect(CancellationToken::cancel).is_some()
    }

    /// Solo para las pruebas: lo mismo que `Cancel()` por D-Bus. No es API.
    #[doc(hidden)]
    pub fn cancel_for_test(&self) -> bool {
        self.cancel()
    }

    /// Solo para las pruebas: publica `token` como lo haría el trabajador. No es API.
    #[doc(hidden)]
    pub fn publish_for_test(&self, token: CancellationToken) {
        *self.lock() = Some(token);
    }
}

/// Un candado envenenado se recupera con un `error!` y se limpia, para no repetir el aviso en
/// cada uso. Solo para datos que un pánico no deja a medias.
pub(crate) fn lock_recovering<'a, T>(mutex: &'a Mutex<T>, what: &str) -> MutexGuard<'a, T> {
    mutex.lock().unwrap_or_else(|poisoned| {
        tracing::error!("el candado {what} estaba envenenado; se recupera");
        mutex.clear_poison();
        PoisonError::into_inner(poisoned)
    })
}

/// Publica el token del turno en `TurnSlot` y lo retira al soltarse: también si el turno falla,
/// entra en pánico o se suelta el futuro (cierre), para que `Cancel()` no alcance otro turno.
struct Published<'a>(&'a TurnSlot);

impl<'a> Published<'a> {
    fn new(slot: &'a TurnSlot, token: &CancellationToken) -> Self {
        *slot.lock() = Some(token.clone());
        Published(slot)
    }
}

impl Drop for Published<'_> {
    fn drop(&mut self) {
        *self.0.lock() = None;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum EnqueueError {
    #[error("el mensaje está vacío")]
    Empty,
    #[error("el mensaje es demasiado largo (máx. 32 KiB)")]
    TooLong,
    #[error("Dayana está ocupada")]
    Busy,
    /// Se pidió el cierre o el trabajador ya terminó.
    #[error("Dayana se está cerrando")]
    Closed,
}

/// Encola sin esperar. Devuelve el receptor de la respuesta del turno y el token de la
/// petición (hijo de `shutdown`), para cancelarla si quien la pidió desaparece. Con el cierre
/// pedido es `Closed`: el trabajador ya no la atendería.
pub fn enqueue(
    tx: &mpsc::Sender<Request>,
    shutdown: &CancellationToken,
    text: &str,
    new_session: bool,
    channel: TurnChannel,
) -> Result<(oneshot::Receiver<Reply>, CancellationToken), EnqueueError> {
    enqueue_with(tx, shutdown, text, new_session, channel, None)
}

/// Como `enqueue_with`, con la ruta de un adjunto (PN4a, ADR-61). El texto puede ir vacío: el
/// adjunto por sí solo es una entrada válida.
pub fn enqueue_attached(
    tx: &mpsc::Sender<Request>,
    shutdown: &CancellationToken,
    text: &str,
    new_session: bool,
    channel: TurnChannel,
    resume: Option<SessionId>,
    attachment: Option<String>,
) -> Result<(oneshot::Receiver<Reply>, CancellationToken), EnqueueError> {
    enqueue_full(tx, shutdown, text, new_session, channel, resume, attachment)
}

/// Como `enqueue`, pero además pide retomar la sesión `resume` dentro de la vieja (ADR-59 de
/// PN.5). La voz no la usa: sigue llamando a `enqueue` con `resume = None`.
pub fn enqueue_with(
    tx: &mpsc::Sender<Request>,
    shutdown: &CancellationToken,
    text: &str,
    new_session: bool,
    channel: TurnChannel,
    resume: Option<SessionId>,
) -> Result<(oneshot::Receiver<Reply>, CancellationToken), EnqueueError> {
    enqueue_full(tx, shutdown, text, new_session, channel, resume, None)
}

/// El tronco común de `enqueue_with` y `enqueue_attached`.
fn enqueue_full(
    tx: &mpsc::Sender<Request>,
    shutdown: &CancellationToken,
    text: &str,
    new_session: bool,
    channel: TurnChannel,
    resume: Option<SessionId>,
    attachment: Option<String>,
) -> Result<(oneshot::Receiver<Reply>, CancellationToken), EnqueueError> {
    if shutdown.is_cancelled() {
        return Err(EnqueueError::Closed);
    }
    if text.len() > MAX_TEXT_BYTES {
        return Err(EnqueueError::TooLong);
    }
    // Con un adjunto, un texto vacío vale (el adjunto por sí solo es la entrada).
    if text.trim().is_empty() && attachment.is_none() {
        return Err(EnqueueError::Empty);
    }
    let (reply, rx) = oneshot::channel();
    let request = Request {
        text: text.to_owned(),
        new_session,
        channel,
        resume,
        attachment,
        reply,
        cancel: shutdown.child_token(),
    };
    let cancel = request.cancel.clone();
    tx.try_send(request).map_err(|e| match e {
        TrySendError::Full(_) => EnqueueError::Busy,
        TrySendError::Closed(_) => EnqueueError::Closed,
    })?;
    Ok((rx, cancel))
}

/// Una línea para la consola: lo que dicen el modelo o los errores no debe poder mover el cursor ni
/// escribir con secuencias de escape, así que se quita lo invisible y los controles (menos el salto
/// y el tabulador). Va en una sola escritura, para que el redactor de claves de stderr no vea una
/// clave partida en dos.
pub fn write_console<W: Write>(w: &mut W, text: &str) -> io::Result<()> {
    let safe: String = text
        .chars()
        .filter(|c| matches!(c, '\n' | '\t') || !is_unsafe_char(*c))
        .collect();
    w.write_all(format!("{safe}\n").as_bytes())?;
    w.flush()
}

/// El bucle del modo texto (W-04c): cada línea no vacía de `input` es un turno de texto; la respuesta
/// va a `out` y un fallo del turno (o una línea que no se puede encolar o leer) a `err`, sin parar el
/// bucle. Termina en el EOF, al pedir el cierre o si falla la lectura (`Err`). `input` se lee con
/// `spawn_blocking`, porque tokio no tiene `io-std`; un hilo bloqueado esperando una línea no retrasa
/// el cierre (lo recoge `shutdown_background` del runtime).
// shortcut: una línea sin salto de línea se lee entera en memoria (hasta que el usuario la corte);
// acotarla con `take` si algún día la entrada no es la consola del propio usuario.
pub async fn serve_text<R, W, E>(
    input: R,
    out: &mut W,
    err: &mut E,
    tx: &mpsc::Sender<Request>,
    shutdown: &CancellationToken,
) -> io::Result<()>
where
    R: BufRead + Send + 'static,
    W: Write,
    E: Write,
{
    // `None` = una línea que no es UTF-8.
    let (lines, mut lines_rx) = mpsc::channel::<io::Result<Option<String>>>(1);
    tokio::task::spawn_blocking(move || {
        let mut input = input;
        loop {
            let mut buf = Vec::new();
            let line = match input.read_until(b'\n', &mut buf) {
                Ok(0) => return,
                // CC-03, `.ok()` justificado: una línea que no es UTF-8 no es un error de lectura; el
                // bucle la avisa y sigue (`None`).
                Ok(_) => Ok(String::from_utf8(buf).ok()),
                // La consola de Windows con UTF-16 inválido da `InvalidData`: es una línea no válida,
                // no el fin de la entrada. shortcut: si el error fuera permanente se avisaría sin
                // parar; acotarlo si algún lector real lo hace.
                Err(e) if e.kind() == io::ErrorKind::InvalidData => Ok(None),
                Err(e) => Err(e),
            };
            let failed = line.is_err();
            // Sin lector (el bucle terminó): no hay nadie a quien leer.
            if lines.blocking_send(line).is_err() || failed {
                return;
            }
        }
    });
    loop {
        // `biased`: con el cierre pedido no se atiende nada más.
        let line = tokio::select! {
            biased;
            () = shutdown.cancelled() => break,
            line = lines_rx.recv() => match line {
                Some(line) => line,
                None => break,
            },
        };
        let Some(line) = line? else {
            write_console(err, "Línea ignorada: no es texto UTF-8.")?;
            continue;
        };
        let text = line.trim();
        if text.is_empty() {
            continue;
        }
        let reply = match enqueue(tx, shutdown, text, false, TurnChannel::Text) {
            Ok((reply, _cancel)) => reply,
            Err(EnqueueError::Closed) => break,
            Err(e) => {
                write_console(err, &format!("No se pudo atender la línea: {e}."))?;
                continue;
            }
        };
        match reply.await {
            Ok(Ok((_, answer))) => write_console(out, &answer)?,
            Ok(Err(TurnError::Cancelled)) if shutdown.is_cancelled() => break,
            Ok(Err(e)) => write_console(err, &e.to_string())?,
            // El trabajador soltó la petición sin responder: con el cierre pedido es lo normal.
            Err(_) if shutdown.is_cancelled() => break,
            Err(_) => {
                return Err(io::Error::other(
                    "el trabajador de turnos terminó sin responder",
                ));
            }
        }
    }
    Ok(())
}

/// Resuelve la cabeza de la cadena de `req.resume`, la valida y, si la voz la tenía, suelta la
/// voz (orden segura, ADR-59 de PN.5). `None` si no se pide retomar (o si se pide `new_session`,
/// que `dbus.rs` ya impide junto con `resume`, pero se defiende por si cambia). Un rechazo (no hay
/// sesión que retomar) devuelve `Refused` sin tocar la voz ni la BD; un fallo de lectura devuelve
/// `Internal`. La voz se suelta justo DESPUÉS de una carga correcta y antes de devolver la sesión:
/// el trabajador es de un solo hilo, así que nunca escriben dos `Session` para la misma fila
/// (chocarían en `UNIQUE(session_id, seq)`), y si `Session::load` falla la voz conserva su sesión
/// (el cierre del cortado va en transacción y se deshace). La `Session` ya cargada se entrega
/// directa: `Conversation::run` la adopta sin releer (cierra la doble lectura).
fn resolve_resume(
    db: &Db,
    req: &Request,
    voice: &mut Conversation,
) -> Result<Option<Session>, TurnError> {
    // `new_session` ignora la conversación actual: no se retoma nada (dbus.rs ya lo impide).
    if req.new_session {
        return Ok(None);
    }
    let Some(req_id) = req.resume else {
        return Ok(None);
    };
    let head = match db.resume_target(req_id.get()) {
        Ok(Some(h)) => SessionId(h),
        Ok(None) => {
            tracing::info!(sesion = req_id.get(), "retomar: no hay sesión que retomar");
            return Err(TurnError::Refused(
                "esa conversación no se puede retomar (no existe o no tiene turnos)",
            ));
        }
        Err(e) => {
            tracing::error!(sesion = req_id.get(), error = %e, "retomar: no se pudo leer la cabeza");
            return Err(TurnError::Internal);
        }
    };
    // Carga la sesión: lee, valida y escribe el cierre del cortado. Si falla, la voz no se toca.
    let loaded = Session::load(db, head)?;
    // Cargada: se suelta de la voz antes de devolverla, para que solo una `Session` escriba la fila.
    if voice.current_id() == Some(head) {
        tracing::info!(
            sesion = head.get(),
            "retomar: la voz tenía la sesión; se suelta de la voz"
        );
        voice.release();
    }
    tracing::info!(
        sesion = head.get(),
        retomada_de = req_id.get(),
        "se retoma la sesión"
    );
    Ok(Some(loaded))
}

/// Atiende la cola en orden hasta que se cierre el canal o se cancele `shutdown`. `conv` atiende el
/// texto; la conversación de voz la crea aquí (F3-U07a), y cada petición va a la de su canal. Publica
/// `Thinking` mientras atiende y `Idle` al terminar; un error del turno va a la respuesta y no
/// detiene el bucle. El token de cada turno (`Request.cancel`) se publica en `slot`. Al cancelarse
/// `shutdown` el turno en curso termina cancelado y el trabajador no acepta más peticiones. La
/// emoción de cada turno correcto que la tenga (MB-16) es un suceso para `dbus::publish_mood`.
// shortcut: 8 parámetros por `mood`; agruparlos en una estructura si crece otra vez.
#[allow(clippy::too_many_arguments)]
pub async fn run_worker<R: CommandRunner>(
    mut rx: mpsc::Receiver<Request>,
    db: &Db,
    router: &Router,
    mut text: Conversation,
    tools: &ToolCtx<'_, R>,
    slot: &TurnSlot,
    shutdown: &CancellationToken,
    mood: mpsc::Sender<WireMood>,
) {
    // shortcut: las dos Conversation viven hasta el fin del proceso; con la voz, el reposo incluye ONNX Runtime y ya no mide la conversación: soltarlas si, tras una conversación larga, el RSS sube más de ~40 MB sobre el reposo medido antes de ella (CC-01 permite 100 en total).
    let mut voice = Conversation::new_for(TurnChannel::Voice);
    // Antes de la primera petición: un cierre que agotó su plazo pudo dejar un turno sin respuesta.
    match close_cut_turn(db) {
        Ok(true) => tracing::warn!(
            "la última sesión acababa en un turno sin respuesta (cierre cortado): se añadió el marcador de cancelada"
        ),
        Ok(false) => {}
        // Cada arranque abre una sesión nueva: la cortada no vuelve a enviarse a un proveedor.
        Err(e) => {
            tracing::error!(error = %e, "no se pudo cerrar el turno cortado de la sesión anterior")
        }
    }
    loop {
        // `biased`: con el cierre pedido no se saca nada más de la cola. Al volver, `rx` se
        // suelta con lo que quedaba: esas peticiones se descartan sin respuesta.
        let req = tokio::select! {
            biased;
            () = shutdown.cancelled() => break,
            req = rx.recv() => match req {
                Some(req) => req,
                None => break,
            },
        };
        // Quien la pidió se fue mientras esperaba: ni BD ni proveedor.
        if req.cancel.is_cancelled() {
            deliver(req.reply, Err(TurnError::Cancelled), &req.cancel);
            continue;
        }
        let _thinking = Thinking::start(tools.state);
        let published = Published::new(slot, &req.cancel);
        // shortcut: SQLite síncrona en el único hilo: mientras escribe, D-Bus no atiende otras llamadas (ms); spawn_blocking si la latencia se nota.
        // Un texto vacío (un `Request` hecho sin `enqueue`) lo rechaza `Conversation::send`
        // antes de tocar la BD o el proveedor.
        let reply = match db.local_now() {
            Ok(now) => {
                let channel = req.channel;
                // Si pide retomar (solo `Send`, canal de texto), resuelve la cabeza de la cadena,
                // la valida SIN escribir y suelta la voz si la tenía (orden segura, ADR-59 de PN.5).
                // La voz no retoma; solo el texto entra aquí con `resume`.
                let resume = match channel {
                    TurnChannel::Text => resolve_resume(db, &req, &mut voice),
                    TurnChannel::Voice => Ok(None),
                };
                match resume {
                    Err(e) => Err(e),
                    Ok(resume) => {
                        let input = Input {
                            text: &req.text,
                            new_session: req.new_session,
                            resume,
                            attachment: req.attachment.as_deref(),
                        };
                        // Hijo del de cierre (lo crea `enqueue`): SIGTERM también acaba este turno.
                        let conv = match channel {
                            TurnChannel::Text => &mut text,
                            TurnChannel::Voice => &mut voice,
                        };
                        match conv.send(db, router, tools, input, &now, &req.cancel).await {
                            // Tras un turno correcto siempre hay sesión; si no, es un fallo de programación.
                            Ok(text) => match conv.current() {
                                Some(s) => {
                                    send_mood(&mood, conv.last_mood());
                                    Ok((s.id(), text))
                                }
                                None => {
                                    tracing::error!("turno correcto sin sesión actual");
                                    Err(TurnError::Internal)
                                }
                            },
                            Err(e) => Err(e),
                        }
                    }
                }
            }
            // shortcut: rama sin prueba (sin doble de BD); probarla si `Db` gana un doble de pruebas.
            Err(e) => {
                tracing::error!(error = %e, "no se pudo leer la hora local");
                Err(TurnError::Internal)
            }
        };
        // Antes de responder: un `Cancel()` que llegue con la respuesta ya lista da `false`.
        drop(published);
        deliver(req.reply, reply, &req.cancel);
    }
}

/// Capacidad del canal de `Mood` (MB-16): unos pocos sucesos; si la isla no los recoge, sobran.
pub const MOOD_CAP: usize = 8;

/// La emoción de un turno correcto, sin esperar: con el canal lleno, o sin quien lo lea, se pierde
/// (es un gesto de la isla, no un dato).
pub(crate) fn send_mood(to: &mpsc::Sender<WireMood>, mood: Option<WireMood>) {
    let Some(mood) = mood else { return };
    match to.try_send(mood) {
        Ok(()) => {}
        Err(TrySendError::Full(_)) => {
            tracing::warn!(
                emocion = mood.as_str(),
                "cola de emociones llena: se descarta"
            );
        }
        // Lo normal en el cierre: el `select!` de `serve` ya soltó `publish_mood` y el trabajador
        // sigue vaciando la cola.
        Err(TrySendError::Closed(_)) => {
            tracing::debug!(
                emocion = mood.as_str(),
                "nadie publica emociones: se descarta"
            );
        }
    }
}

/// Entrega la respuesta; sin texto ni error en el registro, que pueden citar la conversación.
/// Si nadie la espera y el turno se canceló (el emisor se fue, `Cancel()` o el cierre) es lo
/// previsto. Si no se canceló, `SendText` se soltó sin que la vigilancia del emisor lo viera.
fn deliver(to: oneshot::Sender<Reply>, reply: Reply, cancel: &CancellationToken) {
    if to.send(reply).is_err() {
        if cancel.is_cancelled() {
            tracing::info!("quien pidió el turno ya no está: la respuesta se descarta");
        } else {
            tracing::warn!(
                "quien pidió el turno ya no espera la respuesta y el turno no se canceló: la vigilancia del emisor no lo vio"
            );
        }
    }
}

/// Cierre por SIGTERM: cancela `shutdown`, espera a `worker` como mucho `grace` y devuelve
/// `true` si terminó a tiempo. Si no, devuelve `false` y el proceso sale igualmente con 0.
pub async fn drain_worker(
    shutdown: &CancellationToken,
    worker: impl Future<Output = ()>,
    grace: Duration,
) -> bool {
    shutdown.cancel();
    tokio::time::timeout(grace, worker).await.is_ok()
}

/// Publica `Thinking` y vuelve a `Idle` al soltarse: también si el turno se cancela
/// (se suelta el futuro) o entra en pánico.
struct Thinking<'a>(&'a watch::Sender<TurnState>);

impl<'a> Thinking<'a> {
    fn start(state: &'a watch::Sender<TurnState>) -> Self {
        state.send_replace(TurnState::Thinking);
        Thinking(state)
    }
}

impl Drop for Thinking<'_> {
    fn drop(&mut self) {
        self.0.send_replace(TurnState::Idle);
    }
}

/// Fallos de arranque. Ningún mensaje contiene el valor de una clave.
#[derive(Debug, thiserror::Error)]
pub enum StartError {
    #[error("la variable HOME no está definida, está vacía o no es una ruta absoluta")]
    Home,
    #[error("Dayana no debe ejecutarse como root")]
    Root,
    #[error("no se pudo preparar la carpeta {}: {source}", path.display())]
    Dir {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("configuración no válida: {0}")]
    Config(#[from] ConfigError),
    #[error("secretos no válidos: {0}")]
    Secrets(#[from] SecretsError),
    #[error("base de datos: {0}")]
    Db(#[from] DbError),
    /// El nombre del bus ya lo tiene otro demonio.
    #[error("ya hay un Dayana en marcha")]
    AlreadyRunning,
    /// Cualquier otro fallo al conectar con el bus de sesión.
    #[error("no se pudo conectar con el bus de sesión: {0}")]
    #[cfg(target_os = "linux")]
    Bus(#[source] zbus::Error),
    /// `current_exe()`: sin él no se puede reconocer a `dayana-ui`.
    #[error("no se pudo leer la ruta del ejecutable del demonio: {0}")]
    Exe(#[source] std::io::Error),
    /// `PR_SET_CHILD_SUBREAPER` falló: sin él un `dayana-ui` suelto podría hacerse pasar por la
    /// ventana (R-21, RF-05), así que el demonio no arranca.
    #[error("no se pudo declarar al demonio recolector de procesos huérfanos (subreaper): {0}")]
    #[cfg(target_os = "linux")]
    Subreaper(#[source] std::io::Error),
    #[error("no se pudieron instalar los manejadores de SIGTERM/SIGINT/SIGCHLD: {0}")]
    Signals(#[source] std::io::Error),
    /// Ya en marcha, algo vital terminó sin que nadie lo pidiera: se sale con error para que
    /// el gestor de servicios lo reinicie.
    #[error("Dayana se detuvo: {0}")]
    Stopped(&'static str),
    /// El token del proceso está elevado (C8): como `Root` en Linux.
    #[error("Dayana no se ejecuta como administrador.")]
    Elevated,
    /// No se pudo leer si el token está elevado: falla cerrado.
    #[error("no se pudo comprobar si Dayana se ejecuta como administrador: {0}")]
    Token(#[source] io::Error),
    /// D-95: algo que Dayana carga o guarda lo puede escribir quien no es de confianza, o no se pudo
    /// comprobar. El motivo no lleva datos personales más allá de la ruta.
    #[error("la ruta {} no es segura o no se pudo comprobar: {source}", path.display())]
    InsecureAcl { path: PathBuf, source: io::Error },
    /// W-07b T3: no se pudo proteger el proceso o el escritorio del usuario contra los hijos de la
    /// barrera. Falla cerrado: sin esa protección, `run_command` no tendría barrera.
    #[error("no se pudo proteger {step} de los comandos: {source}")]
    Protect {
        step: &'static str,
        source: io::Error,
    },
    /// W-05: no se pudo crear la primera instancia de la tubería (otro proceso ya tiene el nombre o
    /// no se pudo aplicar la DACL): el demonio no arranca.
    #[error("no se pudo crear la tubería del demonio (¿ya hay un Dayana en marcha?): {0}")]
    Pipe(#[source] io::Error),
}

/// Código de salida de un arranque fallido (el mismo para todo `StartError`).
pub const START_FAILED: u8 = 2;

impl StartError {
    /// Código de salida del proceso: el mismo en todos los casos.
    pub fn exit_code(&self) -> u8 {
        START_FAILED
    }
}

/// `HOME` debe existir, no estar vacía y ser absoluta.
pub fn check_home(home: Option<OsString>) -> Result<PathBuf, StartError> {
    match home.map(PathBuf::from) {
        // Una cadena vacía no es absoluta.
        Some(home) if home.is_absolute() => Ok(home),
        _ => Err(StartError::Home),
    }
}

/// `config.toml` y `secrets.toml`, estricta: la usa `ReloadConfig` (F4-U10), que solo reinicia si los
/// dos valen (sin `secrets.toml`, no). El arranque usa [`load_degraded`] (ADR-36).
pub fn load_files(paths: &Paths) -> Result<(Config, Secrets), StartError> {
    let config = Config::load(&paths.config_file)?;
    let secrets = Secrets::load(&paths.secrets_file)?;
    Ok((config, secrets))
}

/// Lo que carga el arranque degradado (ADR-36): la configuración si valió, las claves (vacías si
/// fallaron) y un aviso por cada fallo. Campos privados: solo lo construye [`load_degraded`], así no
/// hay un `Loaded` degradado sin su aviso.
pub struct Loaded {
    config: Option<Config>,
    secrets: Secrets,
    /// El `Display` de cada error de carga: nunca lleva valores, solo ruta y línea.
    warnings: Vec<String>,
}

/// El aviso de un trío `gcal_*` incompleto (sin nombrar valores).
pub const GCAL_PARTIAL: &str = "Faltan claves de Google Calendar: ejecuta `dayana --google-login <client_secret.json>` o conéctalo en Ajustes > Apps";

/// El arranque degradado (ADR-36, F5-U01): nunca falla. `config.toml` y `secrets.toml` se cargan por
/// separado y cada fallo deja su aviso, para que la isla diga qué arreglar en vez de un bucle de
/// reinicios de systemd. `ReloadConfig` sigue con [`load_files`], estricto. Un trío `gcal_*`
/// incompleto también deja el suyo (F5-U05b).
pub fn load_degraded(paths: &Paths) -> Loaded {
    let mut warnings = Vec::new();
    let config = match Config::load(&paths.config_file) {
        Ok(config) => Some(config),
        Err(e) => {
            // Sin configuración, `apps_off()` las apaga todas (R-65): el aviso lo dice.
            warnings.push(format!(
                "{e}; todas las apps quedan apagadas hasta arreglar la configuración"
            ));
            None
        }
    };
    // CC-03, valor por defecto justificado (ADR-36): sin claves, cada posición queda «sin clave» y
    // el fallo no se oculta, va en `warnings` y de ahí a la isla.
    let secrets = Secrets::load(&paths.secrets_file).unwrap_or_else(|e| {
        warnings.push(e.to_string());
        Secrets::default()
    });
    if secrets.has_partial_google() {
        warnings.push(GCAL_PARTIAL.to_owned());
    }
    Loaded {
        config,
        secrets,
        warnings,
    }
}

impl Loaded {
    /// CC-03, valor por defecto justificado (ADR-36): sin configuración, un enrutador vacío, que a
    /// cada `SendText` contesta «ningún proveedor disponible»; el aviso ya está en `warnings`.
    #[must_use]
    pub fn router(&self) -> Router {
        match &self.config {
            Some(config) => Router::from_config(config, &self.secrets),
            None => Router::new(Vec::new()),
        }
    }

    /// CC-03, valor por defecto justificado (ADR-36): sin configuración, la voz por defecto; el
    /// aviso ya está en `warnings`.
    #[must_use]
    pub fn voice(&self) -> VoiceConfig {
        self.config
            .as_ref()
            .map_or_else(VoiceConfig::default, |c| c.voice().clone())
    }

    /// CC-03, valor por defecto justificado (ADR-36): sin configuración, sin repositorios que
    /// vigilar; el aviso ya está en `warnings`.
    #[must_use]
    pub fn alerts(&self) -> AlertsConfig {
        self.config
            .as_ref()
            .map_or_else(AlertsConfig::default, |c| c.alerts().clone())
    }

    /// CC-03, valor por defecto justificado (R-65): sin configuración, todas apagadas; el aviso ya
    /// está en `warnings`.
    #[must_use]
    pub fn apps_off(&self) -> AppsOff {
        self.config.as_ref().map_or(AppsOff::ALL, Config::apps_off)
    }

    /// CC-03, valor por defecto justificado (RF-06.12): sin configuración, la isla va arriba; el
    /// aviso ya está en `warnings`.
    #[must_use]
    pub fn island_position(&self) -> IslandPosition {
        self.config
            .as_ref()
            .map_or(IslandPosition::Top, Config::island_position)
    }

    /// CC-03, valor por defecto justificado (RF-06.9): sin configuración, el acento por defecto; el
    /// aviso ya está en `warnings`.
    #[must_use]
    pub fn accent(&self) -> Accent {
        self.config
            .as_ref()
            .map_or_else(Accent::default, Config::accent)
    }

    /// Las claves: las de `secrets.toml`, o ninguna si no cargó.
    #[must_use]
    pub fn secrets(&self) -> &Secrets {
        &self.secrets
    }

    /// Un texto por cada fallo de carga, primero el de `config.toml` y después el de `secrets.toml`.
    #[must_use]
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// Lleva cada fallo de carga a la isla, como `Warn` y en el mismo orden.
    pub fn push_warnings(&self, alerts: &AlertStore) {
        for warning in &self.warnings {
            alerts.push(Level::Warn, warning);
        }
    }
}

/// C8: el demonio no arranca con un token elevado, ni si no se puede saber (fallo cerrado).
pub fn refuse_elevated(elevated: io::Result<bool>) -> Result<(), StartError> {
    match elevated {
        Ok(false) => Ok(()),
        Ok(true) => Err(StartError::Elevated),
        Err(e) => Err(StartError::Token(e)),
    }
}

/// W-07b T3: lo primero del arranque, antes de crear el *runtime* de tokio: `own` es
/// `dayana_win32::protect_own_process` y `desktop`, `protect_interactive_desktop` (se reciben para poder
/// probar el orden sin Windows). Se llama a `own` y, solo si salió bien, a `desktop`. El primer fallo
/// aborta el arranque con `StartError::Protect` (`step` = `el proceso` o `el escritorio`) y NO se sigue.
pub fn protect_process(
    own: impl FnOnce() -> io::Result<()>,
    desktop: impl FnOnce() -> io::Result<()>,
) -> Result<(), StartError> {
    own().map_err(|source| StartError::Protect {
        step: "el proceso",
        source,
    })?;
    desktop().map_err(|source| StartError::Protect {
        step: "el escritorio",
        source,
    })
}

/// D-95, antes de cargar nada: la carpeta del exe, `data_dir`, `config_dir` y, si existen,
/// `dayana.db`, `secrets.bin` y `config.toml`, en ese orden y parando en el primero que falle.
/// `check` es `dayana_win32::check_not_writable_by_others`; se recibe para poder probar el orden sin
/// Windows.
// shortcut: no se comprueban las carpetas padre de `exe_dir`, `data_dir` ni `config_dir`; lo hará el
// instalador o una unidad posterior.
pub fn check_startup_acls(
    exe_dir: &Path,
    paths: &Paths,
    check: impl Fn(&Path) -> io::Result<()>,
) -> Result<(), StartError> {
    let insecure = |path: &Path, source| StartError::InsecureAcl {
        path: path.to_path_buf(),
        source,
    };
    let mut targets = vec![exe_dir, &paths.data_dir, &paths.config_dir];
    for file in [&paths.db_file, &paths.secrets_file, &paths.config_file] {
        // `exists()` daría `false` ante un error de permisos y se saltaría la comprobación.
        match file.try_exists() {
            Ok(true) => targets.push(file),
            Ok(false) => {}
            Err(e) => return Err(insecure(file, e)),
        }
    }
    targets
        .into_iter()
        .try_for_each(|path| check(path).map_err(|e| insecure(path, e)))
}

/// El registro hacia stderr con las claves ocultas (RF-05, CC-03): `DAYANA_DEBUG=1` activa DEBUG solo
/// para los crates `dayana*`; hyper, reqwest y el resto siguen en INFO. Lo usan los dos `main`.
///
/// `reserve` (ADR-77, solo Windows): si no hay consola donde escribir stderr, el registro va a ese
/// archivo; en Linux y en Windows con stderr, `None` y se escribe en stderr como siempre.
pub fn init_logging(
    keys: impl IntoIterator<Item = String>,
    reserve: Option<PathBuf>,
) -> Result<(), TryInitError> {
    let debug = std::env::var_os("DAYANA_DEBUG").is_some_and(|v| v == "1");
    let level = if debug {
        LogLevel::DEBUG
    } else {
        LogLevel::INFO
    };
    let targets = Targets::new()
        .with_default(LogLevel::INFO)
        .with_target("dayana", level);
    // En Windows sin consola, stderr no tiene manejador válido: el evento iría a la nada.
    let writer = match log_target(reserve, stderr_is_usable()) {
        Some(path) => RedactingMakeWriter::to_file(keys, log_file(path)),
        None => RedactingMakeWriter::new(keys),
    };
    tracing_subscriber::fmt()
        .with_writer(writer)
        .with_max_level(level)
        .finish()
        .with(targets)
        .try_init()
}

/// El destino del registro (ADR-77): al archivo reservado solo si hay reserva Y stderr no sirve.
/// Con stderr usable (o sin reserva) se registra en stderr, como siempre.
#[must_use]
pub fn log_target(reserve: Option<PathBuf>, stderr_usable: bool) -> Option<PathBuf> {
    match reserve {
        Some(path) if !stderr_usable => Some(path),
        _ => None,
    }
}

/// El registro de archivo con el tope de tamaño de producción (ADR-77).
fn log_file(path: PathBuf) -> crate::logging::LogFile {
    crate::logging::LogFile::new(path, crate::logging::LOG_MAX_BYTES)
}

/// Los avisos de arranque degradado (ADR-36): en `--pipe` no hay consola, así que su texto se pierde
/// si solo va a stderr; aquí se registran además como `warn!`. En modo texto no se llama (sus avisos
/// ya salen por stderr, `serve`), para no duplicarlos.
pub fn log_startup_warnings(warnings: &[String]) {
    for warning in warnings {
        tracing::warn!(aviso = %warning, "aviso al arrancar");
    }
}

/// Si se puede escribir en stderr. Solo en Windows stderr puede faltar (subsistema GUI): fuera de
/// ahí siempre es verdadero y el coste es nulo.
#[cfg(windows)]
pub fn stderr_is_usable() -> bool {
    use std::os::windows::io::AsRawHandle;
    // `0` es el manejador nulo y `-1` (`INVALID_HANDLE_VALUE`) el inválido: ninguno sirve.
    let raw = std::io::stderr().as_raw_handle() as isize;
    raw != 0 && raw != -1
}

#[cfg(not(windows))]
fn stderr_is_usable() -> bool {
    true
}

/// Rechaza el uid 0.
pub fn refuse_root(uid: u32) -> Result<(), StartError> {
    if uid == 0 {
        return Err(StartError::Root);
    }
    Ok(())
}

/// Al arrancar (MB-08b): `models_dir` en 0700 y sin `.part` de descargas que murieron con el demonio.
/// Nunca falla: cada paso que no sale se registra y se sigue (sin voces, Piper ya avisa al hablar).
#[cfg(target_os = "linux")]
pub fn prepare_models_dir(models_dir: &Path) {
    if let Err(e) = ensure_private_dir(models_dir) {
        tracing::warn!("voces: {e}");
    }
    match crate::voices::remove_stale_parts(models_dir) {
        Ok(0) => {}
        Ok(n) => tracing::info!("voces: {n} archivos a medias de descargas anteriores borrados"),
        Err(e) => tracing::warn!("voces: no se pudieron borrar las descargas a medias: {e}"),
    }
}

/// Crea la carpeta si falta y la deja con modo 0700 (aunque ya existiera con otro).
#[cfg(target_os = "linux")]
pub fn ensure_private_dir(path: &Path) -> Result<(), StartError> {
    let dir = |source| StartError::Dir {
        path: path.to_path_buf(),
        source,
    };
    // Sobre un archivo que ya existe, `create` falla con `AlreadyExists`.
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .map_err(dir)?;
    // `chmod` sigue los enlaces: cerraría el destino, no esta ruta.
    // shortcut: queda una carrera entre lstat y chmod, aceptable porque el atacante sería el mismo usuario; fchmod con O_NOFOLLOW si algún día se usa rustix::fs.
    let meta = std::fs::symlink_metadata(path).map_err(dir)?;
    if meta.file_type().is_symlink() {
        return Err(dir(io::Error::other(
            "es un enlace simbólico; debe ser una carpeta real",
        )));
    }
    if meta.uid() != rustix::process::getuid().as_raw() {
        return Err(dir(io::Error::other("es de otro usuario")));
    }
    // `create` no cambia el modo de una carpeta que ya existía.
    std::fs::set_permissions(path, Permissions::from_mode(0o700)).map_err(dir)
}

/// Borra lo que haya DENTRO de `dir` (restos de una ejecución anterior, ADR-67 y R-151) sin borrar la
/// carpeta, que lleva la DACL del instalador. Devuelve cuántas entradas quitó.
/// La raíz tampoco se sigue: si es un enlace, una unión o no es una carpeta, no se toca nada.
pub fn clear_tmp(dir: &Path) -> io::Result<usize> {
    match std::fs::symlink_metadata(dir) {
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "la carpeta temporal debe ser una carpeta real",
            ));
        }
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e),
    }
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e),
    };
    let (mut removed, mut first_error) = (0, None);
    for entry in entries {
        let result = entry.and_then(|e| remove_entry(&e.path()));
        match result {
            Ok(()) => removed += 1,
            Err(e) => {
                first_error.get_or_insert(e);
            }
        }
    }
    first_error.map_or(Ok(removed), Err)
}

/// Abre la tubería y, solo si salió bien, limpia `Dayana-tmp`: ya se sabe que no hay otro demonio
/// que esté usando esa carpeta.
pub fn open_then_clear<T>(
    open: impl FnOnce() -> Result<T, StartError>,
    clear: impl FnOnce(),
) -> Result<T, StartError> {
    let opened = open()?;
    clear();
    Ok(opened)
}

/// Hasta `attempts` intentos de `f` con `pause` entre ellos; devuelve el primer éxito o el último error.
pub fn retry<T, E>(
    attempts: u32,
    pause: Duration,
    mut f: impl FnMut() -> Result<T, E>,
) -> Result<T, E> {
    let mut tried = 1;
    loop {
        match f() {
            Err(_) if tried < attempts => {
                tried += 1;
                // Hilo bloqueante a propósito: se usa tras soltar el runtime de tokio.
                std::thread::sleep(pause);
            }
            done => return done,
        }
    }
}

/// Quita una entrada sin seguir enlaces ni uniones: se borran ellos, nunca su destino.
fn remove_entry(path: &Path) -> io::Result<()> {
    let kind = std::fs::symlink_metadata(path)?.file_type();
    if kind.is_symlink() {
        // En Windows un enlace o unión a carpeta se quita con `remove_dir`, sin recorrerlo.
        std::fs::remove_file(path).or_else(|_| std::fs::remove_dir(path))
    } else if kind.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(target_os = "linux")]
    use std::os::unix::fs::PermissionsExt;

    #[cfg(target_os = "linux")]
    fn mode(p: &Path) -> u32 {
        std::fs::metadata(p).expect("metadata").permissions().mode() & 0o7777
    }

    /// #117 T9: relanzar el demonio reintenta (el hijo recibe el error 5 hasta ~18 ms después de que el
    /// padre suelta la tubería), para al primer éxito y devuelve el último error si todos fallan.
    #[test]
    fn retry_tries_again_stops_at_the_first_success_and_gives_the_last_error() {
        let mut calls = 0;
        let ok = retry(3, Duration::ZERO, || {
            calls += 1;
            if calls < 3 { Err(calls) } else { Ok(calls) }
        });
        assert_eq!((ok, calls), (Ok(3), 3));

        let mut calls = 0;
        let first = retry(3, Duration::ZERO, || {
            calls += 1;
            Ok::<_, u32>(calls)
        });
        assert_eq!((first, calls), (Ok(1), 1), "no sigue tras el éxito");

        let mut calls = 0;
        let all_fail = retry(3, Duration::ZERO, || -> Result<(), u32> {
            calls += 1;
            Err(calls)
        });
        assert_eq!((all_fail, calls), (Err(3), 3), "el último error, y no más");

        let mut calls = 0;
        let once = retry(1, Duration::ZERO, || -> Result<(), u32> {
            calls += 1;
            Err(calls)
        });
        assert_eq!((once, calls), (Err(1), 1));
    }

    /// La pausa se hace entre intentos, no antes del primero ni después del último.
    #[test]
    fn retry_pauses_between_attempts_only() {
        let start = std::time::Instant::now();
        let pause = Duration::from_millis(40);
        let first = retry(3, pause, || Ok::<_, ()>(()));
        assert!(first.is_ok() && start.elapsed() < pause, "pausó sin fallar");
        let start = std::time::Instant::now();
        let failed = retry(3, pause, || Err::<(), _>(()));
        assert!(failed.is_err());
        let took = start.elapsed();
        assert!(took >= pause * 2, "menos de 2 pausas: {took:?}");
        assert!(took < pause * 6, "pausó tras el último intento: {took:?}");
    }

    /// W-07b T3: restos de una ejecución anterior en `Dayana-tmp`.
    #[test]
    fn clear_tmp_removes_contents_and_keeps_the_folder() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dir = tmp.path().join("Dayana-tmp");
        std::fs::create_dir_all(dir.join("abc/sub")).expect("subcarpetas");
        std::fs::write(dir.join("abc/sub/adjunto.bin"), b"datos").expect("archivo hondo");
        std::fs::write(dir.join("suelto.txt"), b"x").expect("archivo suelto");
        assert_eq!(clear_tmp(&dir).expect("limpia"), 2);
        assert!(dir.is_dir(), "la carpeta misma se queda");
        assert_eq!(std::fs::read_dir(&dir).expect("lee").count(), 0);
    }

    #[test]
    fn clear_tmp_of_a_missing_folder_is_zero() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dir = tmp.path().join("no-existe");
        assert_eq!(clear_tmp(&dir).expect("no es error"), 0);
        assert!(!dir.exists(), "no la crea");
    }

    #[test]
    fn clear_tmp_of_an_empty_folder_is_zero() {
        let tmp = tempfile::tempdir().expect("tempdir");
        assert_eq!(clear_tmp(tmp.path()).expect("limpia"), 0);
    }

    /// CVE-2022-21658: un enlace dentro se borra como enlace; su destino, fuera, no se toca.
    #[cfg(unix)]
    #[test]
    fn clear_tmp_removes_a_symlink_without_following_it() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let outside = tmp.path().join("fuera");
        std::fs::create_dir(&outside).expect("fuera");
        std::fs::write(outside.join("valioso.txt"), b"no me borres").expect("archivo");
        let dir = tmp.path().join("Dayana-tmp");
        std::fs::create_dir(&dir).expect("dir");
        std::os::unix::fs::symlink(&outside, dir.join("enlace")).expect("enlace");
        std::fs::write(dir.join("resto"), b"x").expect("resto");
        assert_eq!(clear_tmp(&dir).expect("limpia"), 2);
        assert_eq!(std::fs::read_dir(&dir).expect("lee").count(), 0);
        assert_eq!(
            std::fs::read(outside.join("valioso.txt")).expect("sigue"),
            b"no me borres"
        );
    }

    /// Un enlace anidado en una subcarpeta tampoco se sigue.
    #[cfg(unix)]
    #[test]
    fn clear_tmp_does_not_follow_a_nested_symlink() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let outside = tmp.path().join("fuera");
        std::fs::create_dir(&outside).expect("fuera");
        std::fs::write(outside.join("valioso.txt"), b"a").expect("archivo");
        let dir = tmp.path().join("Dayana-tmp");
        std::fs::create_dir_all(dir.join("sub")).expect("sub");
        std::os::unix::fs::symlink(&outside, dir.join("sub/enlace")).expect("enlace");
        assert_eq!(clear_tmp(&dir).expect("limpia"), 1);
        assert!(outside.join("valioso.txt").is_file());
    }

    /// Una entrada que falla no impide borrar las demás, y el error se devuelve.
    #[cfg(target_os = "linux")]
    #[test]
    fn clear_tmp_continues_after_a_failure_and_reports_it() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dir = tmp.path().join("Dayana-tmp");
        let locked = dir.join("cerrada");
        std::fs::create_dir_all(locked.join("dentro")).expect("cerrada");
        std::fs::write(dir.join("otro.txt"), b"x").expect("otro");
        // Sin escritura en `cerrada`, no se puede borrar `dentro`.
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o500)).expect("chmod");
        let r = clear_tmp(&dir);
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700)).expect("chmod");
        if running_as_root() {
            return; // root salta los permisos: la prueba no aplica
        }
        assert!(r.is_err(), "el primer error se devuelve");
        assert!(!dir.join("otro.txt").exists(), "las demás se borraron");
    }

    #[cfg(target_os = "linux")]
    fn running_as_root() -> bool {
        std::fs::metadata("/proc/self")
            .map(|m| m.uid() == 0)
            .unwrap_or(false)
    }

    /// Wine no crea uniones: solo en el PC real.
    #[cfg(windows)]
    #[test]
    #[ignore = "PC real: unión NTFS (mklink /J)"]
    #[allow(clippy::disallowed_methods)] // `mklink` es de la prueba, sin `reaper` (no hay demonio)
    fn clear_tmp_removes_an_ntfs_junction_without_following_it() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let outside = tmp.path().join("fuera");
        std::fs::create_dir(&outside).expect("fuera");
        std::fs::write(outside.join("valioso.txt"), b"no me borres").expect("archivo");
        let dir = tmp.path().join("Dayana-tmp");
        std::fs::create_dir(&dir).expect("dir");
        let link = dir.join("union");
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&outside)
            .output()
            .expect("mklink");
        assert!(status.status.success(), "mklink /J falló");
        assert_eq!(clear_tmp(&dir).expect("limpia"), 1);
        assert!(!link.exists(), "la unión ya no está");
        assert_eq!(
            std::fs::read(outside.join("valioso.txt")).expect("sigue"),
            b"no me borres"
        );
    }

    /// La raíz no se sigue: un enlace puesto EN `Dayana-tmp` haría vaciar su destino.
    #[cfg(unix)]
    #[test]
    fn clear_tmp_refuses_a_symlink_as_root() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let outside = tmp.path().join("fuera");
        std::fs::create_dir(&outside).expect("fuera");
        std::fs::write(outside.join("valioso.txt"), b"no me borres").expect("archivo");
        let dir = tmp.path().join("Dayana-tmp");
        std::os::unix::fs::symlink(&outside, &dir).expect("enlace");
        let err = clear_tmp(&dir).expect_err("no limpia un enlace");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert!(outside.join("valioso.txt").is_file(), "el destino sigue");
        assert!(dir.symlink_metadata().is_ok(), "el enlace sigue");
    }

    #[test]
    fn clear_tmp_refuses_a_file_as_root() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dir = tmp.path().join("Dayana-tmp");
        std::fs::write(&dir, b"x").expect("archivo");
        let err = clear_tmp(&dir).expect_err("no es una carpeta");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert!(dir.is_file(), "no se toca");
    }

    /// Wine no crea uniones: solo en el PC real.
    #[cfg(windows)]
    #[test]
    #[ignore = "PC real: unión NTFS (mklink /J)"]
    #[allow(clippy::disallowed_methods)] // `mklink` es de la prueba, sin `reaper` (no hay demonio)
    fn clear_tmp_refuses_an_ntfs_junction_as_root() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let outside = tmp.path().join("fuera");
        std::fs::create_dir(&outside).expect("fuera");
        std::fs::write(outside.join("valioso.txt"), b"no me borres").expect("archivo");
        let dir = tmp.path().join("Dayana-tmp");
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&dir)
            .arg(&outside)
            .output()
            .expect("mklink");
        assert!(status.status.success(), "mklink /J falló");
        let err = clear_tmp(&dir).expect_err("no limpia una unión");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert!(outside.join("valioso.txt").is_file(), "el destino sigue");
    }

    /// La limpieza va DESPUÉS de crear la tubería (ya no hay otro demonio) y solo si salió bien.
    #[test]
    fn open_then_clear_cleans_only_after_a_successful_open() {
        let log = std::cell::RefCell::new(Vec::new());
        let ok = open_then_clear(
            || {
                log.borrow_mut().push("abre");
                Ok(7)
            },
            || log.borrow_mut().push("limpia"),
        );
        assert_eq!(ok.expect("abre"), 7);
        assert_eq!(*log.borrow(), ["abre", "limpia"]);

        log.borrow_mut().clear();
        let failed = open_then_clear(
            || -> Result<(), StartError> {
                log.borrow_mut().push("abre");
                Err(StartError::Stopped("otro demonio"))
            },
            || log.borrow_mut().push("limpia"),
        );
        assert!(failed.is_err());
        assert_eq!(*log.borrow(), ["abre"], "sin tubería no se limpia");
    }

    /// `prepare()` ya no limpia: el único sitio es `serve`, tras abrir la tubería. Solo se mira el
    /// código de producción (`main_windows.rs` no tiene módulo de pruebas).
    #[test]
    fn windows_main_cleans_tmp_only_after_opening_the_pipe() {
        let src = include_str!("main_windows.rs");
        let prepare = src
            .split(concat!("fn ", "prepare()"))
            .nth(1)
            .and_then(|rest| rest.split(concat!("fn ", "install_policy")).next())
            .expect("prepare existe");
        assert!(
            !prepare.contains(concat!("clear", "_tmp")),
            "prepare no limpia"
        );
        let serve = src
            .split(concat!("async fn ", "serve("))
            .nth(1)
            .expect("serve existe");
        let open = serve
            .find(concat!("open_then", "_clear("))
            .expect("serve abre y limpia");
        let pipe = serve
            .find(concat!("open_", "pipe(ui_exe"))
            .expect("abre la tubería");
        assert!(open < pipe, "la tubería se abre dentro de open_then_clear");
        assert!(
            src.matches(concat!("clear", "_tmp(")).count() == 1,
            "una sola llamada a clear_tmp en producción"
        );
    }

    /// M6 de la G2: con `--muted`, la voz arranca ya silenciada.
    #[test]
    fn a_voice_link_built_muted_starts_muted() {
        assert!(*VoiceLink::with_muted(true).muted().borrow());
        assert!(!*VoiceLink::with_muted(false).muted().borrow());
        assert!(!*VoiceLink::new().muted().borrow());
    }

    #[test]
    fn check_home_rejects_missing_empty_and_relative() {
        assert!(matches!(check_home(None), Err(StartError::Home)));
        assert!(matches!(check_home(Some("".into())), Err(StartError::Home)));
        assert!(matches!(
            check_home(Some("rel/path".into())),
            Err(StartError::Home)
        ));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn check_home_accepts_absolute() {
        assert_eq!(
            check_home(Some("/home/x".into())).expect("ok"),
            PathBuf::from("/home/x")
        );
    }

    #[test]
    fn refuse_root_only_rejects_uid_0() {
        assert!(matches!(refuse_root(0), Err(StartError::Root)));
        assert!(refuse_root(1000).is_ok());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn ensure_private_dir_creates_with_0700() {
        let tmp = tempfile::tempdir().expect("tmp");
        let dir = tmp.path().join("a").join("dayana");
        ensure_private_dir(&dir).expect("crea");
        assert_eq!(mode(&dir), 0o700);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn ensure_private_dir_tightens_existing_0755() {
        let tmp = tempfile::tempdir().expect("tmp");
        let dir = tmp.path().join("dayana");
        std::fs::create_dir(&dir).expect("mkdir");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        ensure_private_dir(&dir).expect("ok");
        assert_eq!(mode(&dir), 0o700);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn ensure_private_dir_rejects_a_symlink_and_leaves_its_target_alone() {
        let tmp = tempfile::tempdir().expect("tmp");
        let target = tmp.path().join("real");
        std::fs::create_dir(&target).expect("mkdir");
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        let link = tmp.path().join("dayana");
        std::os::unix::fs::symlink(&target, &link).expect("symlink");
        assert!(matches!(
            ensure_private_dir(&link),
            Err(StartError::Dir { .. })
        ));
        assert_eq!(mode(&target), 0o755);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn ensure_private_dir_rejects_a_file() {
        let tmp = tempfile::tempdir().expect("tmp");
        let file = tmp.path().join("f");
        std::fs::write(&file, "x").expect("write");
        assert!(matches!(
            ensure_private_dir(&file),
            Err(StartError::Dir { .. })
        ));
    }

    #[test]
    fn a_poisoned_lock_is_recovered_and_cleared() {
        let mutex = Mutex::new(1);
        let poisoned = std::panic::catch_unwind(|| {
            let _guard = mutex.lock().expect("mutex");
            panic!("envenena");
        });
        assert!(poisoned.is_err());
        assert!(mutex.is_poisoned());
        *lock_recovering(&mutex, "de la prueba") += 1;
        assert!(
            !mutex.is_poisoned(),
            "tras recuperarlo no debía seguir envenenado"
        );
        assert_eq!(*mutex.lock().expect("ya no está envenenado"), 2);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn start_error_never_leaks_key_text_and_exits_with_2() {
        use dayana_common::secrets::Secrets;
        let tmp = tempfile::tempdir().expect("tmp");
        let path = tmp.path().join("secrets.toml");
        // Mal formado a propósito: el error de toml citaría este fragmento.
        std::fs::write(&path, "groq = sk-secreta-123\n").expect("write");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).expect("chmod");
        let err = StartError::from(Secrets::load(&path).expect_err("debe fallar"));
        assert!(!err.to_string().contains("sk-secreta-123"), "{err}");
        assert_eq!(err.exit_code(), 2);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn subreaper_failure_exits_with_2() {
        let err = StartError::Subreaper(std::io::Error::other("prctl falló"));
        assert_eq!(err.exit_code(), 2);
        assert!(err.to_string().contains("subreaper"), "{err}");
    }

    /// #119: sin número, 5 tomas; con número, de 1 a 8; cualquier otra cosa es un error de uso.
    #[test]
    fn record_wake_takes_from_one_to_eight_and_five_by_default() {
        let parse = |list: &[&str]| {
            parse_daemon_args(&list.iter().map(|s| OsString::from(*s)).collect::<Vec<_>>())
        };
        assert_eq!(
            parse(&["--record-wake"]),
            Ok(DaemonMode::RecordWake { takes: 5 })
        );
        for n in [1, 8] {
            assert_eq!(
                parse(&["--record-wake", &n.to_string()]),
                Ok(DaemonMode::RecordWake { takes: n })
            );
        }
        for bad in ["0", "9", "-1", "tres", "", "+3 "] {
            assert_eq!(parse(&["--record-wake", bad]), Err(UsageError), "{bad:?}");
        }
        assert_eq!(parse(&["--record-wake", "3", "4"]), Err(UsageError));
    }

    /// ADR-77: solo el demonio `--pipe` (él solo) va sin consola; todo lo demás la abre.
    #[test]
    fn wants_console_only_says_no_to_a_lone_pipe() {
        let a = |list: &[&str]| list.iter().map(|s| OsString::from(*s)).collect::<Vec<_>>();
        assert!(!wants_console(&a(&["--pipe"])));
        assert!(wants_console(&a(&[])));
        assert!(wants_console(&a(&["--text"])));
        assert!(wants_console(&a(&["--detect"])));
        assert!(wants_console(&a(&["--set-key", "x"])));
        assert!(wants_console(&a(&["--init-config"])));
        assert!(wants_console(&a(&["--pipe", "--text"])));
        assert!(wants_console(&a(&["--pipe", "x"])));
    }

    /// #117, T9b: el demonio que lanza el reinicio (`--pipe --muted`) tampoco debe abrir una consola.
    #[test]
    fn wants_console_also_says_no_to_the_restarted_muted_pipe() {
        let a = |list: &[&str]| list.iter().map(|s| OsString::from(*s)).collect::<Vec<_>>();
        assert!(!wants_console(&a(&["--pipe", "--muted"])));
        assert!(wants_console(&a(&["--muted", "--pipe"])));
        assert!(wants_console(&a(&["--pipe", "--muted", "--muted"])));
        assert!(wants_console(&a(&["--pipe", "--muted", "x"])));
    }

    /// ADR-77: el archivo reservado se usa solo si hay reserva y stderr no sirve. Los cuatro casos:
    /// sin reserva y con stderr; sin reserva y sin stderr; con reserva y con stderr; con reserva y sin.
    #[test]
    fn log_target_picks_the_file_only_without_stderr() {
        let path = PathBuf::from("C:\\Dayana\\dayana.log");
        assert_eq!(log_target(None, true), None, "sin reserva, a stderr");
        assert_eq!(log_target(None, false), None, "sin reserva no hay dónde");
        assert_eq!(
            log_target(Some(path.clone()), true),
            None,
            "con stderr, stderr manda"
        );
        assert_eq!(
            log_target(Some(path.clone()), false),
            Some(path),
            "sin stderr, al archivo"
        );
    }

    /// Los avisos del arranque degradado (ADR-36) se registran como `warn!`: en `--pipe` no hay
    /// consola, así que el texto no puede quedarse solo en stderr.
    #[test]
    fn startup_warnings_go_to_the_log() {
        let (log, guard) = capture_log();
        log_startup_warnings(&["no hay proveedores".to_owned(), "faltan apps".to_owned()]);
        drop(guard);
        let text = log.text();
        assert!(text.contains("aviso al arrancar"), "{text}");
        assert!(text.contains("no hay proveedores"), "{text}");
        assert!(text.contains("faltan apps"), "{text}");
    }

    /// Un registro de `tracing` en memoria, solo para este hilo (mismo patrón que `alerts.rs`).
    #[derive(Clone, Default)]
    struct Log(Arc<Mutex<Vec<u8>>>);

    impl Log {
        fn text(&self) -> String {
            String::from_utf8_lossy(&self.0.lock().expect("log")).into_owned()
        }
    }

    impl io::Write for Log {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.lock().expect("log").extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl tracing_subscriber::fmt::MakeWriter<'_> for Log {
        type Writer = Log;
        fn make_writer(&self) -> Log {
            self.clone()
        }
    }

    /// Sin un segundo despachador vivo, `tracing-core` cachea el interés del primer `tracing::…!`
    /// según el hilo que lo toca: la prueba que registra no lo vería (mismo motivo que `alerts.rs`).
    fn pin_dispatchers() {
        static OTHER: std::sync::OnceLock<tracing::Dispatch> = std::sync::OnceLock::new();
        OTHER.get_or_init(|| tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default()));
    }

    fn capture_log() -> (Log, tracing::subscriber::DefaultGuard) {
        pin_dispatchers();
        let log = Log::default();
        let sub = tracing_subscriber::fmt()
            .with_writer(log.clone())
            .with_max_level(tracing::Level::DEBUG)
            .with_ansi(false)
            .finish();
        (log, tracing::subscriber::set_default(sub))
    }
}
