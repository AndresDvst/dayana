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

use std::fmt;
use std::time::{Duration, Instant};

use crate::daemon::EnqueueError;
use crate::policy::approval::{ApprovalId, ApprovalKind};
use crate::voice::capture::{AudioEvent, Mode};
use crate::voice::stt::{Heard, SttError};
use crate::voice::text::{
    self, Answer, BUSY, HERE, MEET_APPROVALS, MEET_WHISPER_BUSY, NO_VOICE_APPROVALS, SAY_YES_NO,
    WINDOW_OPENED,
};

/// Plazo de la escucha tras «Dayana» y del seguimiento tras hablar: 8 s sin voz (RF-03.3).
pub const LISTEN_WINDOW: Duration = Duration::from_secs(8);
/// Plazo de seguridad con una frase empezada, por si su cierre se perdió: mayor que la frase
/// más larga que deja pasar el segmentador (~28,9 s, U03).
pub const SPEECH_WINDOW: Duration = Duration::from_secs(35);
/// Tope de una escucha desde que empieza, para que el ruido descartado no la alargue sin fin.
pub const LISTEN_MAX: Duration = Duration::from_secs(60);
/// Plazo de seguridad de una transcripción: por encima del peor caso de ~38 s (8 s del remoto,
/// 10 s de arranque del ayudante y 20 s del local).
pub const TRANSCRIBE_WINDOW: Duration = Duration::from_secs(45);
/// Plazo de seguridad de la habla desde el último `Speak` o `SentenceStarted`.
pub const SPEAK_WINDOW: Duration = Duration::from_secs(60);

/// Guarda tras `SpeechDone` en la que se ignora `SpeechStart`: el eco de la propia voz (SEC MEDIO 2).
pub const ECHO_GUARD: Duration = Duration::from_millis(400);
/// Una respuesta de aprobación con más `no_speech` que esto (o sin él) cuenta como no oída.
pub const NO_SPEECH_MAX: f32 = 0.5;

/// Estado de la pantalla; empieza en `Unknown`. Solo `Unlocked` deja aprobar por voz (D-6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockState {
    Unknown,
    Locked,
    Unlocked,
}

/// La aprobación pendiente tal como la ve la voz; `action_line` es la parte del demonio.
#[derive(Clone, PartialEq, Eq)]
pub struct VoiceApproval {
    pub id: ApprovalId,
    pub kind: ApprovalKind,
    pub title: String,
    pub action_line: String,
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
    /// Empieza a sonar una frase de la respuesta (su texto, para la autoactivación).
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
    /// Meet empieza (`true`) o termina (D1 del cierre de F5).
    Meet(bool),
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
    /// `names_dayana`: la frase que suena contiene «dayana» (autoactivación).
    Speaking {
        names_dayana: bool,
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
    /// Alguno de esos avisos contiene «dayana»: su eco no es un «Dayana» (como `names_dayana`).
    announce_echo: bool,
    /// Hay una reunión de Meet: nada se aprueba por voz (D1).
    meet: bool,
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
            .finish_non_exhaustive()
    }
}

impl VoiceLoop {
    /// `stt_local`: con `stt = local`, «Dayana» también arranca el ayudante.
    pub fn new(stt_local: bool) -> VoiceLoop {
        VoiceLoop {
            state: State::Idle,
            stt_local,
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
            announce_echo: false,
            meet: false,
        }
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
    let mut cmds = transition(lp, now, event);
    // Lo que cortan o sueltan la habla vacía también los eventos de los avisos que sonaban.
    if cmds
        .iter()
        .any(|c| matches!(c, Command::StopSpeaking | Command::ReleaseHelpers))
    {
        cut_announcements(lp);
    }
    // Bloqueada, el micrófono está cerrado: no hay modo de escucha que poner.
    if lp.lock_closed {
        cmds.retain(|c| !matches!(c, Command::SetMode(_)));
    }
    cmds
}

fn transition(lp: &mut VoiceLoop, now: Instant, event: Event) -> Vec<Command> {
    use Command as C;
    use State as S;
    let event = match event {
        Event::Approval(a) => return on_approval(lp, now, a),
        Event::Lock(l) => return on_lock(lp, now, l),
        Event::Meet(m) => return on_meet(lp, now, m),
        e => e,
    };
    // El `Reply` propio que llega fuera de `Thinking` (p. ej. antes del `Approval(None)`) no se
    // pierde: en reposo se dice ya; en plena escucha o habla se guarda hasta `leave`.
    if let Event::Reply {
        turn,
        result: Ok(t) | Err(ReplyError::Other(t)),
    } = &event
        && lp.own_turn == Some(*turn)
        && !lp.own_cancelled
        && !matches!(lp.state, S::Thinking | S::Muted)
    {
        if t.trim().is_empty() {
            tracing::warn!("la respuesta del turno de voz llegó vacía");
            lp.own_turn = None;
            return vec![];
        }
        let t = t.clone();
        if matches!(lp.state, S::Idle | S::PausedLocked) {
            lp.own_turn = None;
            return speak(lp, now, t);
        }
        lp.held = Some(t);
        return vec![];
    }
    // La petición en vuelo vale aunque `turn` haya subido luego con otra transcripción; `Heard`
    // no (solo `Reply` y `Enqueued` pueden ser `own`).
    let own = matches!(&event, Event::Reply { turn, .. } | Event::Enqueued { turn, .. }
        if lp.own_turn == Some(*turn));
    // Contabilidad que vale en cualquier estado y con cualquier número.
    match &event {
        // La petición propia acaba con su respuesta o con un fallo al encolar.
        Event::Reply { turn, .. }
        | Event::Enqueued {
            turn,
            result: Err(_),
        } if lp.own_turn == Some(*turn) => {
            lp.own_turn = None;
        }
        // Algo de esta conversación entró en la cola: la sesión ya existe. Lo de antes del
        // reposo trae otro número y no gasta la sesión nueva.
        Event::Enqueued {
            turn,
            result: Ok(()),
        } if *turn == lp.turn => lp.fresh = false,
        Event::Deaf => lp.deaf = true,
        Event::Recovered => lp.deaf = false,
        _ => {}
    }
    if let Event::Heard { turn, .. } | Event::Enqueued { turn, .. } | Event::Reply { turn, .. } =
        &event
        && *turn != lp.turn
        && !own
    {
        tracing::debug!(
            event = name(&event),
            turn,
            current = lp.turn,
            "resultado rezagado de otro turno de voz"
        );
        return vec![];
    }
    match (lp.state, event) {
        // Silenciada: solo cuentan quitar el silencio y `Cancel`.
        // Con la pantalla aún bloqueada el micrófono sigue cerrado.
        (S::Muted, Event::Muted(false)) if lp.lock_closed => rest(lp, Phase::Idle),
        (S::Muted, Event::Muted(false)) => reopen(lp),
        (_, Event::Muted(false)) | (S::Muted, Event::Muted(true)) => vec![],
        (_, Event::Muted(true)) => {
            // Con el micrófono cerrado no se dice: la respuesta guardada se pierde, como en `Thinking`.
            if lp.held.take().is_some() {
                lp.own_turn = None;
            }
            lp.state = S::Muted;
            // El hilo nuevo nace con su vigilante a cero y no daría `Recovered`: si sigue sordo,
            // vuelve a avisar `Deaf` a los ~3 s (A1 de U11).
            lp.deaf = false;
            vec![
                C::CloseMic,
                C::StopSpeaking,
                C::ReleaseHelpers,
                C::PublishState(Phase::Muted),
            ]
        }
        (state, Event::Cancel) => {
            let mut cmds = vec![C::StopSpeaking];
            cmds.extend(cancel_own(lp));
            if !matches!(state, S::Idle | S::Muted | S::PausedLocked) {
                cmds.extend(rest(lp, Phase::Idle));
            }
            cmds
        }
        // Avisos hablados (P-28): solo en reposo con oído, silenciada o en la pausa por bloqueo.
        // Sin plazo propio (aquí no hay `Tick`): toda tanda de Piper acaba en `SpeechDone` o
        // `SpeechFailed` (`LINE_TIMEOUT` y `PLAY_TIMEOUT` por frase en `tts.rs`), salvo si se corta,
        // y todo corte (`StopSpeaking`, `ReleaseHelpers`) pone el contador a 0 en `step`.
        (S::Idle | S::Muted | S::PausedLocked, Event::Announce(t)) if lp.phase() != Phase::Deaf => {
            lp.announcing += 1;
            // shortcut: con varios avisos encadenados vale para todos, no solo el que suena; afinarlo por frase si molesta
            lp.announce_echo |= names_dayana(&t);
            vec![C::Speak(t)]
        }
        (_, Event::Announce(_)) => {
            tracing::debug!("aviso sin decir: la voz no está en reposo");
            vec![]
        }
        (S::Idle | S::Muted | S::PausedLocked, Event::SpeechDone) if lp.announcing > 0 => {
            lp.announcing -= 1;
            if lp.announcing == 0 {
                lp.announce_echo = false;
                vec![C::ReleaseHelpers]
            } else {
                vec![]
            }
        }
        // Las frases de un aviso que suena en reposo: nada que hacer (ni que registrar).
        (S::Idle, Event::SentenceStarted(_)) if lp.announcing > 0 => vec![],
        (S::Idle | S::Muted | S::PausedLocked, Event::SpeechFailed) if lp.announcing > 0 => {
            // `ReleaseHelpers` mata Piper: los avisos encadenados detrás ya no sonarán.
            tracing::warn!(
                sin_decir = lp.announcing,
                "la voz no pudo decir los avisos en curso"
            );
            vec![C::ReleaseHelpers]
        }
        (state @ (S::Muted | S::PausedLocked), Event::Wake) => {
            tracing::debug!(estado = ?state, "«Dayana» ignorado: voz silenciada o en pausa");
            vec![]
        }
        (S::Muted | S::PausedLocked, _) => vec![],
        (_, Event::Wake) if lp.lock_closed => {
            tracing::debug!("«Dayana» ignorado: la pantalla bloqueada cerró el micrófono");
            vec![]
        }
        // Rezagados del hilo de audio ya parado (el turno sigue en `Thinking` o `Speaking`).
        (
            _,
            Event::Wake
            | Event::SpeechStart
            | Event::Phrase(_)
            | Event::SpeechDiscarded
            | Event::VadFailed
            | Event::Deaf
            | Event::Recovered,
        ) if lp.lock_closed => vec![],

        // «Dayana». El eco de un aviso que dice «dayana» se ignora, como en `Speaking`.
        (S::Idle, Event::Wake) if lp.announcing > 0 && lp.announce_echo => {
            tracing::debug!("«Dayana» ignorado: eco de un aviso que lo nombra");
            vec![]
        }
        (S::Idle, Event::Wake) => {
            let say = wake_say(lp);
            let mut cmds = vec![];
            // «Dayana» corta el aviso que suena, como corta a Dayana al hablar.
            if cut_announcements(lp) {
                cmds.push(C::StopSpeaking);
            }
            if say.is_none() {
                cmds.push(C::SetMode(Mode::Listen));
            }
            // El «sí / no» va siempre al Whisper local, sea cual sea `stt`; con Meet no se escucha.
            if lp.stt_local || (lp.pending.is_some() && !lp.meet) {
                cmds.push(C::StartHelper);
            }
            match say {
                // Antes de escuchar se dice lo que hay pendiente (ADR-25).
                Some((t, asking)) => cmds.extend(say_it(lp, now, t, asking)),
                None => {
                    lp.state = listening(now);
                    cmds.push(C::PublishState(Phase::Listening));
                }
            }
            cmds
        }
        (
            S::Speaking {
                names_dayana: true, ..
            },
            Event::Wake,
        ) => {
            tracing::debug!("«Dayana» ignorado: eco de la frase que suena, que lo nombra");
            vec![]
        }
        (
            state
            @ (S::Transcribing { .. } | S::Thinking | S::Speaking { .. } | S::FollowUp { .. }),
            Event::Wake,
        ) => {
            // La transcripción en vuelo, si la hay, llega después y se descarta (estado o número).
            let mut cmds = match state {
                // Con una aprobación pendiente «Dayana» no cancela: abre la escucha (§8.2).
                S::Thinking if lp.pending.is_none() => cancel_own(lp).into_iter().collect(),
                S::Speaking { .. } => vec![C::StopSpeaking],
                _ => vec![],
            };
            if lp.pending.is_some() && !lp.meet {
                cmds.push(C::StartHelper);
            }
            match wake_say(lp) {
                // Igual que en reposo: lo pendiente se dice antes de escuchar (la pregunta, otra
                // vez entera si este «Dayana» la cortó).
                Some((t, asking)) => {
                    if matches!(state, S::FollowUp { .. }) {
                        cmds.push(C::SetMode(Mode::DetectorOnly));
                    }
                    cmds.extend(say_it(lp, now, t, asking));
                }
                _ => {
                    lp.state = listening(now);
                    cmds.extend([C::SetMode(Mode::Listen), C::PublishState(Phase::Listening)]);
                }
            }
            cmds
        }

        // Escucha y seguimiento.
        (S::Listening { cap, speech, .. }, Event::SpeechStart) => {
            lp.state = S::Listening {
                deadline: now + SPEECH_WINDOW,
                speech: Some(start(lp, speech)),
                cap,
            };
            vec![]
        }
        (S::FollowUp { guard, .. }, Event::SpeechStart) if now < guard => {
            tracing::debug!("voz dentro de la guarda de eco: se ignora");
            vec![]
        }
        (S::FollowUp { .. }, Event::SpeechStart) => {
            lp.state = S::Listening {
                deadline: now + SPEECH_WINDOW,
                speech: Some(start(lp, None)),
                cap: now + LISTEN_MAX,
            };
            vec![]
        }
        (
            S::Listening {
                speech: Some(_),
                cap,
                ..
            },
            Event::SpeechDiscarded,
        ) => {
            lp.state = S::Listening {
                deadline: (now + LISTEN_WINDOW).min(cap),
                speech: None,
                cap,
            };
            vec![]
        }
        (
            S::Listening {
                speech: Some(start),
                ..
            },
            Event::Phrase(audio),
        ) => {
            lp.turn += 1;
            let local_only = start.approval || lp.pending.is_some();
            lp.state = S::Transcribing {
                deadline: now + TRANSCRIBE_WINDOW,
                start: Start {
                    approval: local_only,
                    ..start
                },
            };
            vec![
                C::SetMode(Mode::DetectorOnly),
                C::Transcribe {
                    audio,
                    local_only,
                    turn: lp.turn,
                },
                C::PublishState(Phase::Transcribing),
            ]
        }
        (state @ (S::Listening { deadline, .. } | S::FollowUp { deadline, .. }), Event::Tick)
            if now >= deadline =>
        {
            // Solo el estado y el plazo (M8): lo más común es decir «Dayana» y no seguir.
            let (what, window) = match state {
                S::Listening {
                    speech: Some(_), ..
                } => ("la frase no se cerró", SPEECH_WINDOW),
                S::Listening { .. } => ("no se oyó una orden tras «Dayana»", LISTEN_WINDOW),
                _ => ("no se oyó nada en el seguimiento", LISTEN_WINDOW),
            };
            tracing::info!("voz: {what} en {} s; fin de la escucha", window.as_secs());
            deliver(lp, now).unwrap_or_else(|| rest(lp, Phase::Idle))
        }
        (S::Transcribing { deadline, .. }, Event::Tick) if now >= deadline => {
            tracing::warn!("la transcripción de voz no respondió a tiempo");
            deliver(lp, now).unwrap_or_else(|| rest(lp, Phase::Idle))
        }
        (S::Speaking { deadline, .. }, Event::Tick) if now >= deadline => {
            tracing::warn!("la voz no terminó de hablar a tiempo");
            let mut cmds = vec![C::StopSpeaking];
            cmds.extend(rest(lp, Phase::Idle));
            cmds
        }
        (_, Event::Tick) => vec![],
        // `VadFailed` publica `Deaf` como aviso puntual y no fija `lp.deaf`: el VAD no tiene
        // `Recovered` (solo lo da el vigilante del micrófono), así que la sordera no se quitaría nunca
        // y no habría más seguimientos. La publicación siguiente ya sigue a `phase()`.
        (S::Listening { .. } | S::FollowUp { .. }, Event::VadFailed | Event::Deaf) => {
            rest(lp, Phase::Deaf)
        }
        (S::Listening { .. } | S::FollowUp { .. }, Event::Recovered) => rest(lp, Phase::Idle),
        // En reposo se publican; fuera, solo cuenta `lp.deaf`, que `rest` aplica al volver.
        (S::Idle, Event::Deaf) => vec![C::PublishState(Phase::Deaf)],
        (S::Idle, Event::Recovered) => vec![C::PublishState(Phase::Idle)],
        (_, Event::Deaf | Event::Recovered) => vec![],

        // Transcripción (el número ya se comprobó arriba).
        // Con una aprobación en algún momento de la frase, lo oído solo puede ser respuesta.
        (S::Transcribing { start, .. }, Event::Heard { result, .. })
            if start.approval || lp.pending.is_some() =>
        {
            on_answer(lp, now, start, result)
        }
        (S::Transcribing { .. }, Event::Heard { result, .. }) => on_heard(lp, now, result),

        // Cola y respuesta.
        (S::Thinking, Event::Enqueued { result: Ok(()), .. }) => vec![],
        // Lo que no entró en la cola no gasta la sesión nueva (`fresh` sigue igual).
        (
            S::Thinking,
            Event::Enqueued {
                result: Err(EnqueueError::Busy),
                ..
            },
        ) => speak(lp, now, BUSY.to_string()),
        (S::Thinking, Event::Enqueued { result: Err(e), .. }) => {
            tracing::warn!(error = %e, "la voz no pudo encolar la orden");
            rest(lp, Phase::Idle)
        }
        (S::Thinking, Event::Reply { result, .. }) => match result {
            Err(ReplyError::Cancelled) => rest(lp, Phase::Idle),
            Ok(t) | Err(ReplyError::Other(t)) if t.trim().is_empty() => {
                tracing::warn!("la respuesta del turno de voz llegó vacía");
                rest(lp, Phase::Idle)
            }
            Ok(t) | Err(ReplyError::Other(t)) => speak(lp, now, t),
        },

        // Habla.
        (S::Speaking { .. }, Event::SentenceStarted(sentence)) => {
            lp.state = S::Speaking {
                names_dayana: names_dayana(&sentence),
                deadline: now + SPEAK_WINDOW,
            };
            vec![]
        }
        (S::Speaking { .. }, Event::SpeechDone) => {
            // Solo aquí, sin `StopSpeaking` en medio, una pregunta cuenta como dicha entera.
            if let Some(id) = lp.asking.take() {
                lp.asked = Some(id);
            }
            if lp.leave_after {
                return leave(lp, now);
            }
            // Sin aprobación ya, lo que se guardó del turno propio se dice ahora.
            if lp.pending.is_none()
                && let Some(cmds) = deliver(lp, now)
            {
                return cmds;
            }
            // Con la voz sorda no hay seguimiento: no se oiría; bloqueada, no se escucha (D-6).
            if lp.deaf || lp.lock_closed {
                return rest(lp, Phase::Idle);
            }
            lp.state = S::FollowUp {
                deadline: now + LISTEN_WINDOW,
                guard: now + ECHO_GUARD,
            };
            vec![C::SetMode(Mode::Listen), C::PublishState(Phase::FollowUp)]
        }

        (S::Speaking { .. }, Event::SpeechFailed) => {
            // Falla cerrado (RF-05.4): lo que no sonó entero no es una pregunta oída. `rest` suelta
            // piper y vacía su canal, así que no queda ningún evento de esta habla.
            tracing::warn!("la voz no pudo decir la respuesta entera");
            lp.asking = None;
            lp.asked = None;
            rest(lp, Phase::Idle)
        }

        // Lo demás llega fuera de su estado (rezagados de un turno cancelado): se ignora.
        (_, other) => {
            tracing::debug!(event = name(&other), "evento de voz fuera de su estado");
            vec![]
        }
    }
}

/// Una escucha nueva (por «Dayana»): 8 s sin voz y el tope desde ahora.
fn listening(now: Instant) -> State {
    State::Listening {
        deadline: now + LISTEN_WINDOW,
        speech: None,
        cap: now + LISTEN_MAX,
    }
}

/// Solo el nombre de la variante: el registro nunca lleva texto dictado ni audio.
fn name(event: &Event) -> &'static str {
    match event {
        Event::Wake => "Wake",
        Event::SpeechStart => "SpeechStart",
        Event::Phrase(_) => "Phrase",
        Event::SpeechDiscarded => "SpeechDiscarded",
        Event::VadFailed => "VadFailed",
        Event::Deaf => "Deaf",
        Event::Recovered => "Recovered",
        Event::Heard { .. } => "Heard",
        Event::Enqueued { .. } => "Enqueued",
        Event::Reply { .. } => "Reply",
        Event::SentenceStarted(_) => "SentenceStarted",
        Event::SpeechDone => "SpeechDone",
        Event::SpeechFailed => "SpeechFailed",
        Event::Tick => "Tick",
        Event::Muted(_) => "Muted",
        Event::Cancel => "Cancel",
        Event::Approval(_) => "Approval",
        Event::Lock(_) => "Lock",
        Event::Announce(_) => "Announce",
        Event::Meet(_) => "Meet",
    }
}

fn names_dayana(t: &str) -> bool {
    text::normalize(t).contains("dayana")
}

/// El texto transcrito: «¿estás ahí?», «para» u orden (F3.1, paso 4).
fn on_heard(lp: &mut VoiceLoop, now: Instant, heard: Result<Heard, SttError>) -> Vec<Command> {
    let heard = match heard {
        Ok(h) => h,
        // `SttError` nunca lleva texto transcrito. `Empty` es lo normal con ruido: `info!`, no avisa.
        Err(SttError::Empty) => {
            tracing::info!("voz: la transcripción salió vacía; vuelve a reposo");
            return rest(lp, Phase::Idle);
        }
        // Meet tiene el Whisper local (ADR-37): la orden no se pierde en silencio (TD M3).
        Err(SttError::Busy) => {
            tracing::warn!("la orden de voz no se transcribió: Meet tiene el Whisper local");
            return speak(lp, now, MEET_WHISPER_BUSY.to_string());
        }
        Err(e) => {
            tracing::warn!(error = %e, "la voz no pudo transcribir");
            return rest(lp, Phase::Idle);
        }
    };
    match text::kind(&heard.text) {
        None => {
            // Solo la longitud: el texto oído no va al registro (privacidad).
            let n = heard.text.chars().count();
            tracing::info!("voz: texto oído que no es una orden ({n} caracteres); vuelve a reposo");
            rest(lp, Phase::Idle)
        }
        Some(text::Phrase::AreYouThere) => speak(lp, now, HERE.to_string()),
        Some(text::Phrase::Stop) => {
            let mut cmds = vec![cancel_own(lp).unwrap_or(Command::CancelTurnSlot)];
            cmds.extend(rest(lp, Phase::Idle));
            cmds
        }
        Some(text::Phrase::Order(t)) => {
            lp.state = State::Thinking;
            lp.own_turn = Some(lp.turn);
            lp.own_cancelled = false;
            if lp.held.take().is_some() {
                tracing::debug!("la orden nueva sustituye a la respuesta guardada");
            }
            vec![
                Command::PublishTranscript(t.clone()),
                Command::Enqueue {
                    text: t,
                    new_session: lp.fresh,
                    turn: lp.turn,
                },
                Command::PublishState(Phase::Thinking),
            ]
        }
    }
}

/// La frase que empieza ahora; `prev`, la que estaba abierta (su aprobación sigue contando).
fn start(lp: &VoiceLoop, prev: Option<Start>) -> Start {
    Start {
        target: lp.pending.as_ref().map(|a| (a.id, a.kind)),
        unlocked: lp.lock == LockState::Unlocked,
        approval: lp.pending.is_some() || prev.is_some_and(|s| s.approval),
    }
}

/// La pregunta que la voz puede leer y contestar; `None` para `sudo` o si no cabe entera.
fn prompt_of(a: &VoiceApproval) -> Option<String> {
    if a.kind != ApprovalKind::Normal {
        return None;
    }
    text::approval_prompt(&a.title, &a.action_line)
}

/// Lo que la voz dice de `a`, y si es su pregunta (`Some(id)`). Con la pantalla sin desbloquear
/// nunca se lee la pregunta ni `action_line` (D-6); con Meet, tampoco (D1).
fn notice(lp: &VoiceLoop, a: &VoiceApproval) -> (String, Option<ApprovalId>) {
    match prompt_of(a) {
        None => (WINDOW_OPENED.to_string(), None),
        Some(_) if lp.meet => (MEET_APPROVALS.to_string(), None),
        Some(_) if lp.lock != LockState::Unlocked => (NO_VOICE_APPROVALS.to_string(), None),
        Some(p) => (p, Some(a.id)),
    }
}

/// Lo que dice un «Dayana» con una aprobación pendiente antes de escuchar, en cualquier estado.
/// `None`: escucha ya, porque la pregunta contestable ya sonó entera.
fn wake_say(lp: &VoiceLoop) -> Option<(String, Option<ApprovalId>)> {
    let a = lp.pending.as_ref()?;
    match notice(lp, a) {
        (_, Some(id)) if lp.asked == Some(id) => None,
        n => Some(n),
    }
}

/// La pantalla cambia. Si deja de estar desbloqueada, la pregunta oída deja de contar y la que
/// suena se corta: al desbloquear se vuelve a decir entera antes de aceptar un «sí».
/// Bloquear cierra el micrófono; el turno en curso acaba (sin cancelarse) y luego `PausedLocked`.
fn on_lock(lp: &mut VoiceLoop, now: Instant, lock: LockState) -> Vec<Command> {
    use Command as C;
    use State as S;
    let was = std::mem::replace(&mut lp.lock, lock);
    if was == lock {
        return vec![];
    }
    if lock == LockState::Unlocked {
        if !std::mem::take(&mut lp.lock_closed) {
            return vec![];
        }
        return match lp.state {
            S::Muted => vec![],
            S::PausedLocked => reopen(lp),
            _ => vec![C::OpenMic, C::SetMode(Mode::DetectorOnly)],
        };
    }
    lp.asked = None;
    let cut = lp.asking.take().is_some() && matches!(lp.state, S::Speaking { .. });
    // Solo el primer `Locked` cierra: tras `Locked` → `Unknown` → `Locked` ya está cerrado.
    let close = lock == LockState::Locked && !lp.lock_closed;
    lp.lock_closed |= close;
    let mut cmds = vec![];
    // Silenciada ya está cerrado.
    if close && !matches!(lp.state, S::Muted) {
        cmds.push(C::CloseMic);
    }
    // Como al silenciar: el hilo que se reabra no daría `Recovered` (A1 de U11).
    if close {
        lp.deaf = false;
    }
    if cut {
        cmds.push(C::StopSpeaking);
    }
    // Lo que no es un turno en curso termina ya; el turno, al acabar (véase `rest`).
    let ends = close
        && matches!(
            lp.state,
            S::Idle | S::Listening { .. } | S::Transcribing { .. } | S::FollowUp { .. }
        );
    if cut || ends {
        cmds.extend(leave(lp, now));
    }
    cmds
}

/// Meet empieza o termina (D1). Al empezar, la pregunta oída deja de contar y la que suena se
/// corta, como al bloquear: un «sí» de después no aprueba nada. Al terminar, nada que hacer.
fn on_meet(lp: &mut VoiceLoop, now: Instant, meet: bool) -> Vec<Command> {
    if std::mem::replace(&mut lp.meet, meet) == meet || !meet {
        return vec![];
    }
    lp.asked = None;
    if lp.asking.take().is_some() && matches!(lp.state, State::Speaking { .. }) {
        let mut cmds = vec![Command::StopSpeaking];
        cmds.extend(leave(lp, now));
        return cmds;
    }
    vec![]
}

/// La aprobación pendiente cambia: se anota siempre; fuera del silencio, carga el local, la dice
/// en una conversación o, si se resolvió, sale de la escucha de la respuesta.
fn on_approval(lp: &mut VoiceLoop, now: Instant, new: Option<VoiceApproval>) -> Vec<Command> {
    use Command as C;
    use State as S;
    // Entera, no solo el id: un id reutilizado con otro texto es otra pregunta.
    if lp.pending == new {
        return vec![];
    }
    lp.pending = new;
    let was_asking = lp.asking.take().is_some();
    lp.asked = None;
    lp.retry_until = None;
    match (lp.state, &lp.pending) {
        (S::Muted | S::PausedLocked, _) => vec![],
        (state, Some(a)) => {
            let said = notice(lp, a);
            // Invariante: `start.approval` marca toda frase que convivió con una aprobación,
            // también la que ya se está transcribiendo; esa frase nunca se encola.
            match state {
                S::Listening {
                    deadline,
                    speech: Some(s),
                    cap,
                } => {
                    lp.state = S::Listening {
                        deadline,
                        speech: Some(Start {
                            approval: true,
                            ..s
                        }),
                        cap,
                    };
                }
                S::Transcribing { deadline, start } => {
                    lp.state = S::Transcribing {
                        deadline,
                        start: Start {
                            approval: true,
                            ..start
                        },
                    };
                }
                _ => {}
            }
            // Con Meet no se escucha el «sí / no»: no hace falta el Whisper local (D1).
            let mut cmds = if lp.meet {
                vec![]
            } else {
                vec![C::StartHelper]
            };
            // Una pregunta vieja a medias se corta: el bloqueo ya no podría cortarla.
            let cut = was_asking && matches!(state, S::Speaking { .. });
            if cut {
                cmds.push(C::StopSpeaking);
            }
            if cut || matches!(state, S::Thinking | S::FollowUp { .. }) {
                if matches!(state, S::FollowUp { .. }) {
                    cmds.push(C::SetMode(Mode::DetectorOnly));
                }
                cmds.extend(say_it(lp, now, said.0, said.1));
            }
            cmds
        }
        (S::Idle, None) if !own_alive(lp) => vec![C::ReleaseHelpers],
        (S::Idle | S::FollowUp { .. } | S::Listening { speech: None, .. }, None) => leave(lp, now),
        // Sonaba la pregunta de la aprobación resuelta: se corta.
        (S::Speaking { .. }, None) if was_asking => {
            let mut cmds = vec![C::StopSpeaking];
            cmds.extend(leave(lp, now));
            cmds
        }
        // Una frase abierta o en transcripción la decide su `Heard`.
        (_, None) => vec![],
    }
}

/// Lo oído con una aprobación en la frase: F3.5 y ADR-25. Nunca encola. Solo contesta una `Normal`
/// pendiente, apuntada al empezar la frase, cuya pregunta sonó entera, con la pantalla
/// desbloqueada al empezar y ahora, y lo oído fiable.
fn on_answer(
    lp: &mut VoiceLoop,
    now: Instant,
    start: Start,
    heard: Result<Heard, SttError>,
) -> Vec<Command> {
    // Falla cerrado: un error, `no_speech` ausente, NaN o por encima del umbral es «no oído».
    let parsed = match &heard {
        Ok(h) if h.no_speech.is_some_and(|n| n <= NO_SPEECH_MAX) => text::parse_answer(&h.text),
        Ok(_) => None,
        // `SttError` nunca lleva texto transcrito. `Empty` es lo normal con ruido: `info!`, no avisa.
        Err(SttError::Empty) => {
            tracing::info!("voz: la transcripción de la respuesta salió vacía");
            None
        }
        Err(e) => {
            tracing::warn!(error = %e, "la voz no pudo transcribir la respuesta");
            None
        }
    };
    if parsed == Some(Answer::Stop) {
        // Cancelar nunca es aprobar: vale también con `sudo` y con la pantalla bloqueada.
        let mut cmds = vec![cancel_own(lp).unwrap_or(Command::CancelTurnSlot)];
        cmds.extend(rest(lp, Phase::Idle));
        return cmds;
    }
    let Some(a) = lp.pending.clone() else {
        // Lo plantea el plan: una frase que convivió con una aprobación nunca se encola.
        tracing::debug!("la aprobación se resolvió antes de oír la respuesta");
        return leave(lp, now);
    };
    // D1: durante Meet un «sí» nunca aprueba; se dice dónde aprobar y no se vuelve a escuchar.
    if lp.meet {
        return say_it(lp, now, MEET_APPROVALS.to_string(), None);
    }
    let Some(prompt) = prompt_of(&a) else {
        return retry(lp, now, WINDOW_OPENED.to_string(), None);
    };
    // `start.unlocked` es defensa en profundidad: bloquear ya borra `asked`.
    if !(start.unlocked && lp.lock == LockState::Unlocked) {
        return retry(lp, now, NO_VOICE_APPROVALS.to_string(), None);
    }
    if lp.asked != Some(a.id) {
        // Sin la pregunta entera no hay respuesta: se dice si la frase ya apuntaba a una.
        return match start.target {
            Some(_) => retry(lp, now, prompt, Some(a.id)),
            None => retry(lp, now, SAY_YES_NO.to_string(), None),
        };
    }
    match parsed {
        Some(answer @ (Answer::Yes | Answer::No))
            if start.target == Some((a.id, ApprovalKind::Normal)) =>
        {
            // Una sola respuesta por pregunta: otra exige volver a decirla.
            lp.asked = None;
            let mut cmds = vec![Command::Answer {
                id: a.id,
                approve: answer == Answer::Yes,
            }];
            cmds.extend(leave(lp, now));
            cmds
        }
        _ => retry(lp, now, SAY_YES_NO.to_string(), None),
    }
}

/// Vuelve a preguntar y a escuchar, dentro de `LISTEN_MAX` desde el primer intento. Agotado,
/// avisa de la ventana y sale al acabar de decirlo.
fn retry(lp: &mut VoiceLoop, now: Instant, t: String, asking: Option<ApprovalId>) -> Vec<Command> {
    let until = *lp.retry_until.get_or_insert(now + LISTEN_MAX);
    if now >= until {
        tracing::warn!("la voz deja de pedir la respuesta: queda la ventana");
        let cmds = speak(lp, now, WINDOW_OPENED.to_string());
        lp.leave_after = true;
        return cmds;
    }
    say_it(lp, now, t, asking)
}

/// La petición propia sigue viva: encolada, sin `Reply` entregado y sin cancelar.
fn own_alive(lp: &VoiceLoop) -> bool {
    lp.own_turn.is_some() && !lp.own_cancelled
}

/// `CancelOwn` de la petición propia, si queda algo que cancelar. Si su `Reply` ya llegó
/// (guardado), no: se descarta y el llamador cancela el hueco.
fn cancel_own(lp: &mut VoiceLoop) -> Option<Command> {
    if lp.held.take().is_some() {
        lp.own_turn = None;
        return None;
    }
    let turn = lp.own_turn?;
    lp.own_cancelled = true;
    Some(Command::CancelOwn { turn })
}

/// Dice el `Reply` propio guardado, si lo hay; así se entrega.
fn deliver(lp: &mut VoiceLoop, now: Instant) -> Option<Vec<Command>> {
    let t = lp.held.take()?;
    lp.own_turn = None;
    let mut cmds = vec![Command::SetMode(Mode::DetectorOnly)];
    cmds.extend(speak(lp, now, t));
    Some(cmds)
}

/// Sale de la escucha de una respuesta: dice el `Reply` propio si ya llegó; si no, al `Thinking`
/// mientras la petición propia siga viva, que espera su `Reply`; si no, al reposo.
fn leave(lp: &mut VoiceLoop, now: Instant) -> Vec<Command> {
    // Un «Dayana» posterior vuelve a tener su tope entero.
    lp.retry_until = None;
    if let Some(cmds) = deliver(lp, now) {
        return cmds;
    }
    if !own_alive(lp) {
        return rest(lp, Phase::Idle);
    }
    lp.state = State::Thinking;
    vec![
        Command::SetMode(Mode::DetectorOnly),
        Command::PublishState(Phase::Thinking),
    ]
}

/// `speak` que recuerda si lo que suena es la pregunta de `asking`. Con Meet y una aprobación
/// pendiente, lo que se dice es dónde aprobar: al acabar se sale sin abrir la escucha (D1).
fn say_it(lp: &mut VoiceLoop, now: Instant, t: String, asking: Option<ApprovalId>) -> Vec<Command> {
    let cmds = speak(lp, now, t);
    lp.asking = asking;
    lp.leave_after = lp.meet && lp.pending.is_some();
    cmds
}

/// `names_dayana` sale ya del texto entero: el eco puede llegar antes del primer `SentenceStarted`.
/// Corta antes el aviso que suene: si no, su `SpeechDone` contaría como el de esta habla.
fn speak(lp: &mut VoiceLoop, now: Instant, t: String) -> Vec<Command> {
    lp.asking = None;
    lp.leave_after = false;
    lp.state = State::Speaking {
        names_dayana: names_dayana(&t),
        deadline: now + SPEAK_WINDOW,
    };
    let mut cmds = vec![];
    if cut_announcements(lp) {
        cmds.push(Command::StopSpeaking);
    }
    cmds.extend([Command::Speak(t), Command::PublishState(Phase::Speaking)]);
    cmds
}

/// Olvida los avisos que sonaban; `true` si había alguno.
fn cut_announcements(lp: &mut VoiceLoop) -> bool {
    lp.announce_echo = false;
    std::mem::take(&mut lp.announcing) > 0
}

/// Lo que se publica en reposo: `Deaf` mientras la voz no oiga.
fn idle_phase(lp: &VoiceLoop, shown: Phase) -> Phase {
    if lp.deaf { Phase::Deaf } else { shown }
}

/// Sale del silencio o de la pausa: reabre el micrófono y vuelve al reposo.
fn reopen(lp: &mut VoiceLoop) -> Vec<Command> {
    lp.state = State::Idle;
    lp.fresh = true;
    lp.turn += 1;
    vec![
        Command::OpenMic,
        Command::SetMode(Mode::DetectorOnly),
        Command::PublishState(idle_phase(lp, Phase::Idle)),
    ]
}

/// Vuelve al reposo; `shown` es lo que se publica (`Idle`, o `Deaf` si la voz no oye). Con la
/// pantalla bloqueada el reposo es `PausedLocked` (D-6).
fn rest(lp: &mut VoiceLoop, shown: Phase) -> Vec<Command> {
    let locked = lp.lock_closed;
    lp.state = if locked {
        State::PausedLocked
    } else {
        State::Idle
    };
    lp.fresh = true;
    lp.retry_until = None;
    lp.leave_after = false;
    // Lo que entrega lo guardado pasa antes por `deliver`; aquí sonaría tarde y fuera de contexto.
    if lp.held.take().is_some() {
        tracing::debug!("se descarta la respuesta guardada del turno de voz");
        lp.own_turn = None;
    }
    // El reposo abre conversación: nada de antes vuelve a coincidir con el número actual.
    lp.turn += 1;
    vec![
        Command::SetMode(Mode::DetectorOnly),
        Command::ReleaseHelpers,
        Command::PublishState(if locked {
            Phase::PausedLocked
        } else {
            idle_phase(lp, shown)
        }),
    ]
}
