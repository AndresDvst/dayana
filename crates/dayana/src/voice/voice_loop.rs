//! Bucle de voz de la conversación (F3-U06b): una máquina de estados PURA. `step` recibe un evento
//! y devuelve órdenes; no hay tokio, procesos ni hilos, y el reloj (`now`) llega de fuera.
//! Lo que ejecuta las órdenes (hilo de audio, ayudante, piper, cola del demonio) es de U07b.
//! (RF-03.2, RF-03.3, RF-03.5, RF-08.1, RF-08.2, D-7, CC-10.3, ADR-24.)

use std::fmt;
use std::time::{Duration, Instant};

use crate::daemon::EnqueueError;
use crate::voice::capture::{AudioEvent, Mode};
use crate::voice::stt::{Heard, SttError};
use crate::voice::text::{self, BUSY, HERE};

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
    // Del demonio.
    /// Pasa el tiempo: es lo único que cumple los plazos.
    Tick,
    Muted(bool),
    /// `Cancel` por D-Bus.
    Cancel,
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
    /// Pitido de «Dayana» aceptada (CC-10.3).
    Beep,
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
    /// Silenciar: se cierra el micrófono (R-34: desaparece su indicador).
    CloseMic,
    /// Reabre el micrófono en `DetectorOnly` (el bucle sale del silencio al reposo).
    OpenMic,
}

#[derive(Debug, Clone, Copy)]
enum State {
    Idle,
    /// `speech`: hay un `SpeechStart` abierto; solo entonces vale un `Phrase`. `deadline` es
    /// `LISTEN_WINDOW` sin frase y `SPEECH_WINDOW` con ella. `cap`: `LISTEN_MAX` desde que se
    /// entró a escuchar; acota lo que rearma `SpeechDiscarded`.
    Listening {
        deadline: Instant,
        speech: bool,
        cap: Instant,
    },
    Transcribing {
        deadline: Instant,
    },
    Thinking,
    /// `names_dayana`: la frase que suena contiene «dayana» (autoactivación).
    Speaking {
        names_dayana: bool,
        deadline: Instant,
    },
    FollowUp {
        deadline: Instant,
    },
    Muted,
}

/// Estado del bucle. Se crea en reposo.
#[derive(Debug)]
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
        }
    }

    pub fn phase(&self) -> Phase {
        match self.state {
            State::Idle => Phase::Idle,
            State::Listening { .. } => Phase::Listening,
            State::Transcribing { .. } => Phase::Transcribing,
            State::Thinking => Phase::Thinking,
            State::Speaking { .. } => Phase::Speaking,
            State::FollowUp { .. } => Phase::FollowUp,
            State::Muted => Phase::Muted,
        }
    }
}

/// Un paso de la máquina. `now` solo lo usan los plazos (`Tick`) y al armarlos.
pub fn step(lp: &mut VoiceLoop, now: Instant, event: Event) -> Vec<Command> {
    use Command as C;
    use State as S;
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
        (S::Muted, Event::Muted(false)) => {
            lp.state = S::Idle;
            lp.fresh = true;
            lp.turn += 1;
            vec![
                C::OpenMic,
                C::SetMode(Mode::DetectorOnly),
                C::PublishState(idle_phase(lp, Phase::Idle)),
            ]
        }
        (_, Event::Muted(false)) | (S::Muted, Event::Muted(true)) => vec![],
        (_, Event::Muted(true)) => {
            lp.state = S::Muted;
            vec![
                C::CloseMic,
                C::StopSpeaking,
                C::ReleaseHelpers,
                C::PublishState(Phase::Muted),
            ]
        }
        (state, Event::Cancel) => {
            let mut cmds = vec![C::StopSpeaking];
            cmds.extend(lp.own_turn.map(|turn| C::CancelOwn { turn }));
            if !matches!(state, S::Idle | S::Muted) {
                cmds.extend(rest(lp, Phase::Idle));
            }
            cmds
        }
        (S::Muted, _) => vec![],

        // «Dayana».
        (S::Idle, Event::Wake) => {
            lp.state = listening(now);
            let mut cmds = vec![C::Beep, C::SetMode(Mode::Listen)];
            if lp.stt_local {
                cmds.push(C::StartHelper);
            }
            cmds.push(C::PublishState(Phase::Listening));
            cmds
        }
        (
            S::Speaking {
                names_dayana: true, ..
            },
            Event::Wake,
        ) => vec![],
        (
            state
            @ (S::Transcribing { .. } | S::Thinking | S::Speaking { .. } | S::FollowUp { .. }),
            Event::Wake,
        ) => {
            lp.state = listening(now);
            // La transcripción en vuelo, si la hay, llega después y se descarta (estado o número).
            let mut cmds = match state {
                S::Thinking => lp
                    .own_turn
                    .map(|turn| C::CancelOwn { turn })
                    .into_iter()
                    .collect(),
                S::Speaking { .. } => vec![C::StopSpeaking],
                _ => vec![],
            };
            cmds.extend([
                C::Beep,
                C::SetMode(Mode::Listen),
                C::PublishState(Phase::Listening),
            ]);
            cmds
        }

        // Escucha y seguimiento.
        (S::Listening { cap, .. }, Event::SpeechStart) => {
            lp.state = S::Listening {
                deadline: now + SPEECH_WINDOW,
                speech: true,
                cap,
            };
            vec![]
        }
        (S::FollowUp { .. }, Event::SpeechStart) => {
            lp.state = S::Listening {
                deadline: now + SPEECH_WINDOW,
                speech: true,
                cap: now + LISTEN_MAX,
            };
            vec![]
        }
        (
            S::Listening {
                speech: true, cap, ..
            },
            Event::SpeechDiscarded,
        ) => {
            lp.state = S::Listening {
                deadline: (now + LISTEN_WINDOW).min(cap),
                speech: false,
                cap,
            };
            vec![]
        }
        (S::Listening { speech: true, .. }, Event::Phrase(audio)) => {
            lp.turn += 1;
            lp.state = S::Transcribing {
                deadline: now + TRANSCRIBE_WINDOW,
            };
            vec![
                C::SetMode(Mode::DetectorOnly),
                C::Transcribe {
                    audio,
                    local_only: false,
                    turn: lp.turn,
                },
                C::PublishState(Phase::Transcribing),
            ]
        }
        (S::Listening { deadline, .. } | S::FollowUp { deadline }, Event::Tick)
            if now >= deadline =>
        {
            rest(lp, Phase::Idle)
        }
        (S::Transcribing { deadline }, Event::Tick) if now >= deadline => {
            tracing::warn!("la transcripción de voz no respondió a tiempo");
            rest(lp, Phase::Idle)
        }
        (S::Speaking { deadline, .. }, Event::Tick) if now >= deadline => {
            tracing::warn!("la voz no terminó de hablar a tiempo");
            let mut cmds = vec![C::StopSpeaking];
            cmds.extend(rest(lp, Phase::Idle));
            cmds
        }
        (_, Event::Tick) => vec![],
        (S::Listening { .. } | S::FollowUp { .. }, Event::VadFailed | Event::Deaf) => {
            rest(lp, Phase::Deaf)
        }
        (S::Listening { .. } | S::FollowUp { .. }, Event::Recovered) => rest(lp, Phase::Idle),
        // Fuera de la escucha `Deaf` y `Recovered` solo se publican; el estado sigue.
        (_, Event::Deaf) => vec![C::PublishState(Phase::Deaf)],
        (_, Event::Recovered) => vec![C::PublishState(lp.phase())],

        // Transcripción (el número ya se comprobó arriba).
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
        // Con la voz sorda no hay seguimiento: no se oiría.
        (S::Speaking { .. }, Event::SpeechDone) if lp.deaf => rest(lp, Phase::Idle),
        (S::Speaking { .. }, Event::SpeechDone) => {
            lp.state = S::FollowUp {
                deadline: now + LISTEN_WINDOW,
            };
            vec![C::SetMode(Mode::Listen), C::PublishState(Phase::FollowUp)]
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
        speech: false,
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
        Event::Tick => "Tick",
        Event::Muted(_) => "Muted",
        Event::Cancel => "Cancel",
    }
}

fn names_dayana(t: &str) -> bool {
    text::normalize(t).contains("dayana")
}

/// El texto transcrito: «¿estás ahí?», «para» u orden (F3.1, paso 4).
fn on_heard(lp: &mut VoiceLoop, now: Instant, heard: Result<Heard, SttError>) -> Vec<Command> {
    let heard = match heard {
        Ok(h) => h,
        // `SttError` nunca lleva texto transcrito. `Empty` es lo normal con ruido: no avisa.
        Err(SttError::Empty) => {
            tracing::debug!("la voz no oyó nada que transcribir");
            return rest(lp, Phase::Idle);
        }
        Err(e) => {
            tracing::warn!(error = %e, "la voz no pudo transcribir");
            return rest(lp, Phase::Idle);
        }
    };
    match text::kind(&heard.text) {
        None => rest(lp, Phase::Idle),
        Some(text::Phrase::AreYouThere) => speak(lp, now, HERE.to_string()),
        Some(text::Phrase::Stop) => {
            let cancel = match lp.own_turn {
                Some(turn) => Command::CancelOwn { turn },
                None => Command::CancelTurnSlot,
            };
            let mut cmds = vec![cancel];
            cmds.extend(rest(lp, Phase::Idle));
            cmds
        }
        Some(text::Phrase::Order(t)) => {
            lp.state = State::Thinking;
            lp.own_turn = Some(lp.turn);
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

/// `names_dayana` sale ya del texto entero: el eco puede llegar antes del primer `SentenceStarted`.
fn speak(lp: &mut VoiceLoop, now: Instant, t: String) -> Vec<Command> {
    lp.state = State::Speaking {
        names_dayana: names_dayana(&t),
        deadline: now + SPEAK_WINDOW,
    };
    vec![Command::Speak(t), Command::PublishState(Phase::Speaking)]
}

/// Lo que se publica en reposo: `Deaf` mientras la voz no oiga.
fn idle_phase(lp: &VoiceLoop, shown: Phase) -> Phase {
    if lp.deaf { Phase::Deaf } else { shown }
}

/// Vuelve al reposo; `shown` es lo que se publica (`Idle`, o `Deaf` si la voz no oye).
fn rest(lp: &mut VoiceLoop, shown: Phase) -> Vec<Command> {
    lp.state = State::Idle;
    lp.fresh = true;
    // El reposo abre conversación: nada de antes vuelve a coincidir con el número actual.
    lp.turn += 1;
    vec![
        Command::SetMode(Mode::DetectorOnly),
        Command::ReleaseHelpers,
        Command::PublishState(idle_phase(lp, shown)),
    ]
}
