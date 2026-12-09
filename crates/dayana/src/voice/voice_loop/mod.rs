//! Bucle de voz de la conversación (F3-U06b): una máquina de estados PURA. `step` recibe un evento
//! y devuelve órdenes; no hay tokio, procesos ni hilos, y el reloj (`now`) llega de fuera.
//! Lo que ejecuta las órdenes (hilo de audio, ayudante, piper, cola del demonio) es de U07b.
//! (RF-03.2, RF-03.3, RF-03.5, RF-08.1, RF-08.2, D-7, CC-10.3, ADR-24.)
//! F3-U06c: aprobar por voz (RF-05.4, RF-05.5, D-4, D-6, ADR-25). Solo se contesta una `Normal`
//! cuya pregunta sonó entera, apuntada al empezar la frase, con la pantalla desbloqueada y lo oído
//! fiable; `sudo` nunca. Con una aprobación pendiente nada se encola y todo se transcribe en local.
//! F3-U08: con la pantalla bloqueada (D-6) el micrófono se cierra y la voz para en `PausedLocked`
//! cuando acaba el turno en curso, sin cancelarlo.
//! F5-U03b: avisos hablados (CC-07.4, D-24, P-28). En reposo, silenciada o en la pausa se dicen sin
//! cambiar de fase y Piper se suelta al acabar el último; en una conversación o sin oído, solo se ven.
//! Cierre de F5 (D1): con Meet en marcha ninguna aprobación se contesta por voz; la voz dice dónde
//! aprobar y no abre la escucha del «sí / no». Las órdenes siguen.

mod handlers;
mod transition;

use handlers::{cut_announcements, idle_phase, rest};
use std::fmt;
use std::time::{Duration, Instant};
use transition::{name, transition};

use crate::daemon::{EnqueueError, VoiceSample, clean_line};
use crate::policy::approval::{ApprovalId, ApprovalKind};
use crate::voice::capture::{AudioEvent, Mode};
use crate::voice::stt::{Heard, SttError};
use crate::voice::text::{
    self, Answer, BUSY, HERE, IN_ISLAND, MEET_APPROVALS, MEET_WHISPER_BUSY, NO_MEMORY,
    NO_VOICE_APPROVALS, SAY_YES_NO, STT_FAILED, WINDOW_OPENED,
};
use crate::voice::tts::Cue;

/// Plazo de la escucha tras «Dayana» y del seguimiento tras hablar: 8 s sin voz (RF-03.3).
pub const LISTEN_WINDOW: Duration = Duration::from_secs(8);
/// Plazo de seguridad con una frase empezada, por si su cierre se perdió: mayor que la frase
/// más larga que deja pasar el segmentador (~28,9 s, U03).
pub const SPEECH_WINDOW: Duration = Duration::from_secs(35);
/// Tope de una escucha desde que empieza, para que el ruido descartado no la alargue sin fin.
pub const LISTEN_MAX: Duration = Duration::from_secs(60);
/// Plazo de seguridad de una transcripción: por encima del peor caso de ~43 s (8 s del remoto,
/// 10 s de arranque del ayudante y hasta 25 s del local).
pub const TRANSCRIBE_WINDOW: Duration = Duration::from_secs(45);
/// Plazo de seguridad de la habla desde el último `Speak` o `SentenceStarted`.
pub const SPEAK_WINDOW: Duration = Duration::from_secs(60);

/// Guarda tras `SpeechDone` en la que se ignora `SpeechStart`: el eco de la propia voz (SEC MEDIO 2).
pub const ECHO_GUARD: Duration = Duration::from_millis(400);
/// Un «Dayana» antes de este margen tras acabar la propia voz pudo ser su eco (la cola del altavoz y
/// la latencia del detector): la pregunta ya oída deja de contar y se repite (AR-03, RF-05.4).
pub const SELF_ECHO_WINDOW: Duration = Duration::from_millis(1500);
/// Una respuesta de aprobación con más `no_speech` que esto (o sin él) cuenta como no oída.
pub const NO_SPEECH_MAX: f32 = 0.5;

/// Estado de la pantalla; empieza en `Unknown`. Solo `Unlocked` deja aprobar por voz (D-6). Es el
/// del vigilante de Windows; en Linux lo manda `voice::lock`.
pub use dayana_voice::audio::lock::LockState;

/// La aprobación pendiente tal como la ve la voz; `action_line` es la parte del demonio.
#[derive(Clone, PartialEq, Eq)]
pub struct VoiceApproval {
    pub id: ApprovalId,
    pub kind: ApprovalKind,
    pub title: String,
    pub action_line: String,
    /// `false` en un correo (CC-11.10): la voz no la pregunta ni la contesta, solo dice que abrió
    /// una ventana. Entonces `title` y `action_line` llegan vacíos.
    pub voice_ok: bool,
}

/// Sin `title` ni `action_line`: lo que se aprueba no sale por el registro.
impl fmt::Debug for VoiceApproval {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VoiceApproval")
            .field("id", &self.id)
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

/// Audio 16 kHz mono. Su `Debug` no vuelca las muestras: el audio no sale ni por el registro.
#[derive(Clone, PartialEq)]
pub struct Audio(pub Vec<f32>);

impl fmt::Debug for Audio {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Audio({} muestras)", self.0.len())
    }
}

/// Texto dictado desde la ventana (PN4b). Su `Debug` no lo vuelca: lo dictado no sale por el registro.
/// El texto solo sale saneado, con [`Dictation::into_clean`] (TD M1).
#[derive(Clone, PartialEq)]
pub struct Dictation(String);

impl Dictation {
    /// Lo que devolvió el Whisper, tal cual.
    #[must_use]
    pub fn new(text: impl Into<String>) -> Dictation {
        Dictation(text.into())
    }

    /// El texto en una línea segura de `max` caracteres como mucho (`clean_line`). Si no queda nada,
    /// `NothingHeard`: la ventana nunca recibe un dictado vacío.
    pub fn into_clean(self, max: usize) -> Result<String, DictateError> {
        let text = clean_line(&self.0, max);
        if text.trim().is_empty() {
            return Err(DictateError::NothingHeard);
        }
        Ok(text)
    }
}

impl fmt::Debug for Dictation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Dictation({} caracteres)", self.0.chars().count())
    }
}

pub use crate::daemon::DictateError;

/// Lo que se publica de la voz (para la isla, F4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Idle,
    Listening,
    Transcribing,
    Thinking,
    Speaking,
    FollowUp,
    Muted,
    /// «La voz no oye»: el micrófono no da audio o el VAD falla. El bucle está en reposo.
    Deaf,
    /// Pantalla bloqueada (D-6): micrófono cerrado y sin conversación de voz.
    PausedLocked,
}

/// Por qué un turno de voz no dio respuesta.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplyError {
    /// Lo cancelaron (un «Dayana», «para», D-Bus): no se dice nada.
    Cancelled,
    /// Fallo del turno; el texto es lo que se le dice al usuario.
    Other(String),
}

/// Lo que el bucle recibe. `now` va aparte, en `step`. Los resultados de los ejecutores traen el
/// número de turno de su petición: si no es el actual, son rezagados y se ignoran.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    // Del hilo de audio (véase `From<AudioEvent>`).
    Wake,
    SpeechStart,
    Phrase(Audio),
    SpeechDiscarded,
    VadFailed,
    Deaf,
    Recovered,
    // De los ejecutores.
    Heard {
        turn: u64,
        result: Result<Heard, SttError>,
    },
    Enqueued {
        turn: u64,
        result: Result<(), EnqueueError>,
    },
    Reply {
        turn: u64,
        result: Result<String, ReplyError>,
    },
    /// Empieza a sonar una frase de la respuesta (renueva el plazo; su texto no se mira, AR-03).
    SentenceStarted(String),
    SpeechDone,
    /// La habla acabó sin sonar entera o no pudo empezar (`SpeakEvent::Failed`, `speak` con `Err`).
    SpeechFailed,
    // Del demonio.
    /// Pasa el tiempo: es lo único que cumple los plazos.
    Tick,
    Muted(bool),
    /// `Cancel` por D-Bus.
    Cancel,
    /// La aprobación pendiente cambia (`None`: ya no hay ninguna).
    Approval(Option<VoiceApproval>),
    Lock(LockState),
    /// Un aviso de la isla para decir en voz alta (F5-U03b).
    Announce(String),
    /// La muestra de voz de Ajustes (MB-07b): como un aviso, solo en reposo con oído.
    Preview(VoiceSample),
    /// La respuesta de un turno de texto «Con voz» (MB-17e): como un aviso, solo en reposo con oído,
    /// pantalla desbloqueada, sin Meet, sin aprobación pendiente ni muestra. Nunca aprueba nada.
    SayReply(String),
    /// Meet empieza (`true`) o termina (D1 del cierre de F5).
    Meet(bool),
    /// Dictar con el micrófono desde la ventana (PN4b): lo oído vuelve como `Dictated`, nunca como
    /// orden ni como respuesta a una aprobación (RF-05.4).
    Dictate,
}

impl From<AudioEvent> for Event {
    fn from(event: AudioEvent) -> Event {
        match event {
            AudioEvent::Wake { .. } => Event::Wake,
            AudioEvent::Deaf { .. } => Event::Deaf,
            AudioEvent::Recovered => Event::Recovered,
            AudioEvent::SpeechStart => Event::SpeechStart,
            AudioEvent::Phrase(v) => Event::Phrase(Audio(v)),
            AudioEvent::SpeechDiscarded => Event::SpeechDiscarded,
            AudioEvent::VadFailed => Event::VadFailed,
        }
    }
}

/// Lo que el bucle manda hacer.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    SetMode(Mode),
    /// Arranca el ayudante `dayana-stt`; solo con `stt = local`.
    StartHelper,
    /// Suelta el ayudante y piper (`Fallback::release`).
    ReleaseHelpers,
    /// `turn`: el número nuevo de esta petición; vuelve en `Event::Heard`.
    Transcribe {
        audio: Audio,
        local_only: bool,
        turn: u64,
    },
    /// `turn`: el de la transcripción que lo produjo; vuelve en `Enqueued` y `Reply`.
    Enqueue {
        text: String,
        new_session: bool,
        turn: u64,
    },
    /// Cancela la petición propia de la voz con ese número.
    CancelOwn {
        turn: u64,
    },
    /// Cancela lo que ocupe el turno (p. ej. uno de texto).
    CancelTurnSlot,
    Speak(String),
    StopSpeaking,
    PublishState(Phase),
    PublishTranscript(String),
    /// Contesta la aprobación `id`: `approve` es sí o no (solo `normal`, nunca `sudo`).
    Answer {
        id: ApprovalId,
        approve: bool,
    },
    /// Silenciar: se cierra el micrófono (R-34: desaparece su indicador).
    CloseMic,
    /// Reabre el micrófono en `DetectorOnly` (el bucle sale del silencio al reposo).
    OpenMic,
    /// Sale del reposo: pausa la música que suena (MA-06, RF-08.14).
    PauseMedia,
    /// Vuelve al reposo: reanuda lo que Dayana pausó (MA-06).
    ResumeMedia,
    /// Dice `text` con la voz y los parámetros de `sample`, solo para este lanzamiento de Piper
    /// (MB-07b). No pausa la música: no sale del reposo.
    Preview {
        text: String,
        sample: VoiceSample,
    },
    /// El guiño de la isla por el canal de emociones (MB-16, D-38): solo tras «¿estás ahí?».
    Wink,
    /// El sonido de abrir (`Start`) o cerrar (`End`) la escucha (MB-18, CC-11.15). Lo pone `step`.
    Cue(Cue),
    /// El resultado del dictado, para quien lo pidió (PN4b). Sale una sola vez por `Dictate`.
    Dictated(Result<Dictation, DictateError>),
}

/// Cómo empezó la frase abierta: a qué aprobación puede responder y con qué bloqueo.
#[derive(Debug, Clone, Copy)]
struct Start {
    /// La aprobación pendiente en el `SpeechStart`: la única a la que la frase puede contestar.
    target: Option<(ApprovalId, ApprovalKind)>,
    /// El bloqueo estaba en `Unlocked` al empezar.
    unlocked: bool,
    /// Hubo una aprobación pendiente en algún momento de la frase: va al Whisper local.
    approval: bool,
}

#[derive(Debug, Clone, Copy)]
enum State {
    Idle,
    /// `speech`: hay un `SpeechStart` abierto; solo entonces vale un `Phrase`. `deadline` es
    /// `LISTEN_WINDOW` sin frase y `SPEECH_WINDOW` con ella. `cap`: `LISTEN_MAX` desde que se
    /// entró a escuchar; acota lo que rearma `SpeechDiscarded`.
    Listening {
        deadline: Instant,
        speech: Option<Start>,
        cap: Instant,
    },
    Transcribing {
        deadline: Instant,
        start: Start,
    },
    Thinking,
    Speaking {
        deadline: Instant,
    },
    /// `guard`: hasta entonces se ignora `SpeechStart`, el eco de lo que acaba de decir.
    FollowUp {
        deadline: Instant,
        guard: Instant,
    },
    Muted,
    PausedLocked,
}

/// Estado del bucle. Se crea en reposo.
pub struct VoiceLoop {
    state: State,
    stt_local: bool,
    /// El STT da `no_speech`. Sin él, ningún «sí» se da por fiable y la voz no aprueba (RF-05).
    stt_gives_no_speech: bool,
    /// La próxima orden abre sesión (`new_session`): verdadero desde el reposo.
    fresh: bool,
    /// Número de la última `Transcribe` (o del último reposo); lo que traiga otro es rezagado.
    turn: u64,
    /// La petición propia viva en el demonio (de `Enqueue` a su `Reply` o fallo al encolar).
    own_turn: Option<u64>,
    /// La voz no oye (`Deaf` sin `Recovered`): el reposo lo publica y no hay seguimiento.
    deaf: bool,
    /// La aprobación pendiente (se anota en cualquier estado, también silenciada).
    pending: Option<VoiceApproval>,
    lock: LockState,
    /// El bloqueo cerró el micrófono: solo `Unlocked` lo reabre; «no sé» (`Unknown`) no es
    /// «desbloqueada» (G2 de U08).
    lock_closed: bool,
    /// La aprobación cuya pregunta suena ahora; pasa a `asked` solo con su `SpeechDone`.
    asking: Option<ApprovalId>,
    /// La aprobación cuya pregunta sonó entera: la única que se puede contestar (ADR-25).
    asked: Option<ApprovalId>,
    /// Tope de los «di sí o no» de una aprobación, para que el ruido no los repita sin fin.
    retry_until: Option<Instant>,
    /// Ya se pidió cancelar `own_turn`: no lleva a `Thinking` ni se guarda su `Reply`.
    own_cancelled: bool,
    /// El `Reply` propio que llegó fuera de `Thinking`; se dice al salir de la escucha
    /// (`leave`, plazos). `own_turn` sigue puesto hasta entregarlo.
    held: Option<String>,
    /// Lo que suena es el último aviso de los reintentos: al acabar, `leave`.
    leave_after: bool,
    /// Avisos dichos en reposo cuyo `SpeechDone` aún no llegó: con el último se suelta Piper. Lo
    /// pone a 0 todo `StopSpeaking` o `ReleaseHelpers`, que vacían los eventos de habla (`step`).
    announcing: u32,
    /// Cuándo acabó (`SpeechDone` o `SpeechFailed`) la última tanda de la propia voz.
    spoke_at: Option<Instant>,
    /// Hay una reunión de Meet: nada se aprueba por voz (D1).
    meet: bool,
    /// Suena una muestra de voz (MB-07b): es el único «aviso» de `announcing`. Lo apaga todo corte
    /// (`cut_announcements`), igual que el contador.
    previewing: bool,
    /// Suena una respuesta «Con voz» (MB-17e) en reposo: solo eso corta el bloqueo; un aviso sigue
    /// (P-28). Se apaga con todo corte (`cut_announcements`) y al acabar `announcing`.
    replying: bool,
    /// Se dicta desde la ventana (PN4b): la escucha abierta es de un dictado. Lo apaga quien da su
    /// `Dictated`; si otra cosa saca de la escucha, el cierre de `step`.
    // shortcut: dictating es un bool paralelo al estado; pasarlo a un propósito dentro de
    // Listening/Transcribing si crecen los cortes.
    dictating: bool,
}

/// Sin `pending` ni `held`: llevan lo que se aprueba y la respuesta.
impl fmt::Debug for VoiceLoop {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VoiceLoop")
            .field("state", &self.state)
            .field("turn", &self.turn)
            .field("own_turn", &self.own_turn)
            .field("lock", &self.lock)
            .field("meet", &self.meet)
            .field("dictating", &self.dictating)
            .finish_non_exhaustive()
    }
}

impl VoiceLoop {
    /// `stt_local`: con `stt = local`, «Dayana» también arranca el ayudante.
    pub fn new(stt_local: bool) -> VoiceLoop {
        VoiceLoop {
            state: State::Idle,
            stt_local,
            stt_gives_no_speech: true,
            fresh: true,
            turn: 0,
            own_turn: None,
            deaf: false,
            pending: None,
            lock: LockState::Unknown,
            lock_closed: false,
            asking: None,
            asked: None,
            retry_until: None,
            own_cancelled: false,
            held: None,
            leave_after: false,
            announcing: 0,
            spoke_at: None,
            meet: false,
            previewing: false,
            replying: false,
            dictating: false,
        }
    }

    /// Dice si el STT en uso da `no_speech` (por defecto sí). Con `false`, la voz solo anuncia
    /// dónde aprobar y nunca aprueba (#111).
    pub fn set_stt_gives_no_speech(&mut self, gives: bool) {
        self.stt_gives_no_speech = gives;
    }

    /// ¿Suena (o se acaba de pedir) una muestra de voz? El controlador libera el hueco de
    /// `PreviewVoice` cuando esto pasa a `false` (MB-07b).
    pub fn previewing(&self) -> bool {
        self.previewing
    }

    /// Lo que se ve ahora. En reposo es [`Phase::Deaf`] mientras la voz no oiga: la misma regla que
    /// publica `rest` (`idle_phase`), para que no haya dos fuentes de verdad.
    pub fn phase(&self) -> Phase {
        match self.state {
            State::Idle => idle_phase(self, Phase::Idle),
            State::Listening { .. } => Phase::Listening,
            State::Transcribing { .. } => Phase::Transcribing,
            State::Thinking => Phase::Thinking,
            State::Speaking { .. } => Phase::Speaking,
            State::FollowUp { .. } => Phase::FollowUp,
            State::Muted => Phase::Muted,
            State::PausedLocked => Phase::PausedLocked,
        }
    }
}

/// Un paso de la máquina. `now` solo lo usan los plazos (`Tick`) y al armarlos.
pub fn step(lp: &mut VoiceLoop, now: Instant, event: Event) -> Vec<Command> {
    let was_resting = at_rest(lp);
    let was_listening = listening(lp);
    // Sin oído la escucha se cierra por un fallo, no porque acabe: no suena (MB-18).
    let mic_trouble = matches!(event, Event::Deaf | Event::VadFailed | Event::Recovered);
    // PN4b: lo que por sí solo no saca de la escucha corta aquí el dictado, y luego cuenta como en
    // reposo. «Dayana» solo corta: abrir otra escucha haría orden de lo que se sigue dictando.
    let cut = lp.dictating && cuts_dictation(&event);
    // Sin texto: solo el nombre del evento, para saber qué cortó un dictado (SF BAJO).
    let event_name = name(&event);
    let mut cmds = if cut {
        let shown = if matches!(event, Event::VadFailed) {
            Phase::Deaf
        } else {
            Phase::Idle
        };
        rest(lp, shown)
    } else {
        vec![]
    };
    if !(cut && matches!(event, Event::Wake)) {
        cmds.extend(transition(lp, now, event));
    }
    // PN4b: cierre único del dictado. Si se salió de la escucha sin dar su `Dictated` (cancelar,
    // silenciar, bloquear, el corte de arriba), quien llamó recibe `Cancelled`, una sola vez, y el
    // Whisper se suelta (CC-01.3).
    if lp.dictating
        && !matches!(
            lp.state,
            State::Listening { .. } | State::Transcribing { .. }
        )
    {
        lp.dictating = false;
        tracing::debug!(evento = event_name, "voz: un corte terminó el dictado");
        cmds.push(Command::Dictated(Err(DictateError::Cancelled)));
        if !cmds.contains(&Command::ReleaseHelpers) {
            cmds.push(Command::ReleaseHelpers);
        }
    }
    // Lo que cortan o sueltan la habla vacía también los eventos de los avisos que sonaban. La
    // muestra ya cortó lo de antes en `transition` y se apuntó a sí misma: no se borra.
    if cmds
        .iter()
        .any(|c| matches!(c, Command::StopSpeaking | Command::ReleaseHelpers))
        && !cmds.iter().any(|c| matches!(c, Command::Preview { .. }))
    {
        cut_announcements(lp);
    }
    // Bloqueada, el micrófono está cerrado: no hay modo de escucha que poner.
    if lp.lock_closed {
        cmds.retain(|c| !matches!(c, Command::SetMode(_)));
    }
    // MB-18: cada escucha que se abre suena antes de abrirse, ya callada la voz, para que el sonido
    // no entre en la frase; la que se cierra suena tras cerrarse. Se calcula aquí, una vez, para
    // que ninguna rama se olvide. Silenciar o bloquear cierran el micrófono: ahí no suena.
    if let Some(i) = cmds
        .iter()
        .position(|c| matches!(c, Command::SetMode(Mode::Listen | Mode::Dictate)))
    {
        // El ayudante y la isla («escuchando») van antes: el sonido no los retrasa (R 1).
        let listen = cmds.remove(i);
        let j = i + cmds[i..]
            .iter()
            .take_while(|c| matches!(c, Command::StartHelper | Command::PublishState(_)))
            .count();
        cmds.splice(j..j, [Command::Cue(Cue::Start), listen]);
    }
    if was_listening
        && !listening(lp)
        && !mic_trouble
        && !cmds.contains(&Command::CloseMic)
        && let Some(i) = cmds
            .iter()
            .position(|c| *c == Command::SetMode(Mode::DetectorOnly))
    {
        // Tras transcribir, soltar y publicar, para no retrasarlos (SF M3); antes de lo que se
        // diga, para no pisarse con la respuesta.
        let at = cmds[i..]
            .iter()
            .position(|c| matches!(c, Command::Speak(_) | Command::Preview { .. }))
            .map_or(cmds.len(), |k| i + k);
        cmds.insert(at, Command::Cue(Cue::End));
    }
    // MA-06: la música se pausa al salir del reposo y se reanuda al volver, al final de la tanda.
    // La pausa va antes del sonido de empezar, para que no suene encima de la música.
    match (was_resting, at_rest(lp)) {
        (true, false) => match cmds.iter().position(|c| *c == Command::Cue(Cue::Start)) {
            Some(i) => cmds.insert(i, Command::PauseMedia),
            None => cmds.push(Command::PauseMedia),
        },
        (false, true) => cmds.push(Command::ResumeMedia),
        _ => {}
    }
    cmds
}

/// Lo que corta un dictado sin sacar por sí solo de la escucha (PN4b). Los demás cortes (`Cancel`,
/// `Muted(true)`, `Lock(Locked)`, y `Deaf` en `Listening`) ya vuelven al reposo y los recoge el cierre
/// de `step`. `Deaf` con la frase ya en el Whisper no corta: el audio ya está entero (SEC BAJO).
fn cuts_dictation(event: &Event) -> bool {
    matches!(
        event,
        Event::Wake
            | Event::VadFailed
            | Event::Meet(true)
            | Event::Lock(LockState::Unknown)
            | Event::Approval(Some(_))
    )
}

/// La escucha está abierta: tras «Dayana» o en el seguimiento (MB-18).
fn listening(lp: &VoiceLoop) -> bool {
    matches!(lp.state, State::Listening { .. } | State::FollowUp { .. })
}

/// Reposo para la música (MA-06): sin conversación ni Dayana hablando.
fn at_rest(lp: &VoiceLoop) -> bool {
    matches!(lp.state, State::Idle | State::Muted | State::PausedLocked)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// G2 de MB-17e-d (PT BAJO, RF-05): la respuesta «Con voz» suena sin dejar ninguna pregunta en
    /// curso ni oída, así que su `SpeechDone` no puede habilitar un «sí».
    #[test]
    fn a_spoken_reply_leaves_asking_and_asked_empty() {
        let mut lp = VoiceLoop::new(false);
        let now = Instant::now();
        step(&mut lp, now, Event::Lock(LockState::Unlocked));
        let cmds = step(&mut lp, now, Event::SayReply("Son las tres.".into()));
        assert_eq!(cmds, vec![Command::Speak("Son las tres.".into())]);
        assert_eq!((lp.asking, lp.asked), (None, None));
        step(&mut lp, now, Event::SpeechDone);
        assert_eq!((lp.asking, lp.asked), (None, None));
    }

    // ---- #111 T3: un STT sin `no_speech` (whisper-cli y remotos en Windows) nunca aprueba (RF-05) ----

    /// El texto fijo que sustituye a la pregunta y al «Di sí o no» (el nombre de la constante lo
    /// decide la GREEN; aquí va el literal del plan).
    const IN_ISLAND: &str = "Apruébalo en la isla";

    /// Conversación de voz con la pantalla desbloqueada. `gives_no_speech`: el dato de T3.
    struct Talk {
        lp: VoiceLoop,
        base: Instant,
        ms: u64,
        turn: u64,
        own: u64,
    }

    impl Talk {
        fn step(&mut self, ev: Event) -> Vec<Command> {
            let cmds = step(&mut self.lp, self.base + Duration::from_millis(self.ms), ev);
            for c in &cmds {
                if let Command::Transcribe { turn, .. } = c {
                    self.turn = *turn;
                }
            }
            cmds
        }

        /// Hasta `Thinking` con una orden de voz («abre el navegador», fiable).
        fn thinking(gives_no_speech: bool) -> Talk {
            let mut lp = VoiceLoop::new(false);
            lp.set_stt_gives_no_speech(gives_no_speech);
            let mut t = Talk {
                lp,
                base: Instant::now(),
                ms: 0,
                turn: 0,
                own: 0,
            };
            t.step(Event::Lock(LockState::Unlocked));
            t.step(Event::Wake);
            t.step(Event::SpeechStart);
            t.step(Event::Phrase(Audio(vec![0.1; 8000])));
            t.heard("abre el navegador", Some(0.1));
            t.own = t.turn;
            let turn = t.turn;
            t.step(Event::Enqueued {
                turn,
                result: Ok(()),
            });
            assert_eq!(t.lp.phase(), Phase::Thinking);
            t
        }

        fn heard(&mut self, text: &str, no_speech: Option<f32>) -> Vec<Command> {
            let turn = self.turn;
            let result = Ok(Heard {
                text: text.into(),
                no_speech,
            });
            self.step(Event::Heard { turn, result })
        }

        /// Aparece una aprobación normal y legible; devuelve lo que ordena la voz.
        fn approval(&mut self) -> Vec<Command> {
            let a = VoiceApproval {
                id: ApprovalId::new(1).expect("id no nulo"),
                kind: ApprovalKind::Normal,
                title: "Mover un archivo".into(),
                action_line: "De /tmp/a a /tmp/b".into(),
                voice_ok: true,
            };
            self.step(Event::Approval(Some(a)))
        }

        /// Acaba lo que suena y pasa la guarda de eco; la voz queda escuchando.
        fn finish_speaking(&mut self) {
            self.ms += 1000;
            self.step(Event::SpeechDone);
            assert_eq!(
                self.lp.phase(),
                Phase::FollowUp,
                "debe seguir escuchando (para)"
            );
            self.ms += ECHO_GUARD.as_millis() as u64;
        }

        /// Una frase entera hasta su `Heard`.
        fn say(&mut self, text: &str, no_speech: Option<f32>) -> Vec<Command> {
            self.step(Event::SpeechStart);
            self.step(Event::Phrase(Audio(vec![0.1; 8000])));
            self.heard(text, no_speech)
        }
    }

    fn spoken(cmds: &[Command]) -> Vec<&str> {
        cmds.iter()
            .filter_map(|c| match c {
                Command::Speak(t) => Some(t.as_str()),
                _ => None,
            })
            .collect()
    }

    fn answered(cmds: &[Command]) -> bool {
        cmds.iter().any(|c| matches!(c, Command::Answer { .. }))
    }

    #[test]
    fn without_no_speech_the_approval_is_announced_once_in_the_island() {
        let mut t = Talk::thinking(false);
        let cmds = t.approval();
        // Ni la pregunta ni «Di sí o no»: nadie puede contestar por voz.
        assert_eq!(spoken(&cmds), vec![IN_ISLAND], "{cmds:?}");
        t.finish_speaking();
        // Una frase que no es «para» no repite el aviso ni pide «sí o no».
        let cmds = t.say("quizá", None);
        assert!(!spoken(&cmds).contains(&SAY_YES_NO), "{cmds:?}");
        assert!(
            !spoken(&cmds).contains(&IN_ISLAND),
            "no se repite: {cmds:?}"
        );
    }

    #[test]
    fn without_no_speech_a_yes_never_approves() {
        for text in ["sí", "Dayana, sí", "no"] {
            let mut t = Talk::thinking(false);
            t.approval();
            t.finish_speaking();
            let cmds = t.say(text, None);
            assert!(!answered(&cmds), "{text:?}: {cmds:?}");
            assert!(!spoken(&cmds).contains(&SAY_YES_NO), "{text:?}: {cmds:?}");
        }
    }

    #[test]
    fn without_no_speech_stop_still_cancels() {
        let mut t = Talk::thinking(false);
        t.approval();
        t.finish_speaking();
        let cmds = t.say("para", None);
        assert!(
            cmds.contains(&Command::CancelOwn { turn: t.own }),
            "{cmds:?}"
        );
        assert!(!answered(&cmds), "{cmds:?}");
    }

    #[test]
    fn with_no_speech_everything_stays_as_before() {
        // El dato por defecto es «este STT da no_speech»: se pregunta y un «sí» fiable aprueba.
        let mut t = Talk::thinking(true);
        let cmds = t.approval();
        assert_eq!(
            spoken(&cmds),
            vec![
                text::approval_prompt("Mover un archivo", "De /tmp/a a /tmp/b")
                    .expect("cabe entera")
                    .as_str()
            ],
            "{cmds:?}"
        );
        t.finish_speaking();
        // Con `None` sigue fallando cerrado, con «Di sí o no».
        assert_eq!(spoken(&t.say("sí", None)), vec![SAY_YES_NO]);
        t.ms += 1000;
        t.step(Event::SpeechDone);
        t.ms += ECHO_GUARD.as_millis() as u64;
        assert!(answered(&t.say("sí", Some(0.0))));
    }
}
