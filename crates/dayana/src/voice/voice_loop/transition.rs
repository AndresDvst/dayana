//! La transición de estados: el `match` entero de un evento, y sus ayudas más pequeñas.

use super::handlers::{
    cancel_own, cut_announcements, deliver, end_dictation, leave, on_answer, on_approval,
    on_dictated, on_heard, on_lock, on_meet, reopen, rest, say_it, speak, start, wake_say,
};
use super::*;

pub(super) fn transition(lp: &mut VoiceLoop, now: Instant, event: Event) -> Vec<Command> {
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
    // El fin de una tanda de la propia voz (una respuesta, un aviso o una muestra). El de la pregunta
    // misma no cuenta: su cola («¿sí o no?») no aprueba nada y «Dayana» justo después es lo normal.
    if matches!(event, Event::SpeechDone | Event::SpeechFailed)
        && (matches!(lp.state, S::Speaking { .. }) || lp.announcing > 0)
    {
        lp.spoke_at = lp.asking.is_none().then_some(now);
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
            // En reposo solo se cortaba: la muestra suelta también Piper (CC-01.3).
            if lp.previewing {
                cmds.push(C::ReleaseHelpers);
            }
            cmds.extend(cancel_own(lp));
            if !matches!(state, S::Idle | S::Muted | S::PausedLocked) {
                cmds.extend(rest(lp, Phase::Idle));
            }
            cmds
        }
        // Mientras suena una muestra, el Piper vivo lleva su voz: un aviso la heredaría.
        (_, Event::Announce(_) | Event::Preview(_)) if lp.previewing => {
            tracing::debug!("aviso o muestra sin decir: suena una muestra de voz");
            vec![]
        }
        // Avisos hablados (P-28): solo en reposo con oído, silenciada o en la pausa por bloqueo.
        // Sin plazo propio (aquí no hay `Tick`): toda tanda de Piper acaba en `SpeechDone` o
        // `SpeechFailed` (`LINE_TIMEOUT` y `PLAY_TIMEOUT` por frase en `voice/tts/`), salvo si se corta,
        // y todo corte (`StopSpeaking`, `ReleaseHelpers`) pone el contador a 0 en `step`.
        (S::Idle | S::Muted | S::PausedLocked, Event::Announce(t)) if lp.phase() != Phase::Deaf => {
            lp.announcing += 1;
            vec![C::Speak(t)]
        }
        // MB-07b: la muestra de voz, con la misma regla que un aviso. Corta el aviso que suena y
        // ocupa `announcing` ella sola: su `SpeechDone` o `SpeechFailed` suelta Piper.
        (S::Idle | S::Muted | S::PausedLocked, Event::Preview(sample))
            if lp.phase() != Phase::Deaf =>
        {
            let mut cmds = vec![];
            if cut_announcements(lp) {
                cmds.push(C::StopSpeaking);
            }
            lp.announcing = 1;
            lp.previewing = true;
            cmds.push(C::Preview {
                text: crate::voice::text::PREVIEW.to_owned(),
                sample,
            });
            cmds
        }
        (_, Event::Preview(_)) => {
            tracing::debug!("muestra de voz sin decir: la voz no está en reposo");
            vec![]
        }
        (_, Event::Announce(_)) => {
            tracing::debug!("aviso sin decir: la voz no está en reposo");
            vec![]
        }
        // MB-17e: la respuesta «Con voz» se dice como un aviso, pero solo en reposo con oído, con la
        // pantalla desbloqueada (`Unknown` falla cerrado), sin Meet, sin aprobación pendiente ni
        // muestra. No toca `asking` ni `asked`: nunca aprueba nada (RF-05, ADR-25).
        (S::Idle | S::Muted, Event::SayReply(t)) => {
            let ready = lp.phase() != Phase::Deaf
                && !lp.lock_closed
                && lp.lock == LockState::Unlocked
                && !lp.meet
                && lp.pending.is_none()
                && !lp.previewing;
            match ready
                .then(|| crate::voice::text::spoken_reply(&t))
                .flatten()
            {
                Some(cut) => {
                    lp.announcing += 1;
                    lp.replying = true;
                    vec![C::Speak(cut)]
                }
                None => {
                    // Sin el texto: nunca va al registro.
                    tracing::debug!(listo = ready, "respuesta «Con voz» sin decir");
                    vec![]
                }
            }
        }
        (_, Event::SayReply(_)) => {
            tracing::debug!("respuesta «Con voz» sin decir: la voz no está en reposo");
            vec![]
        }
        // PN4b: dictar abre la escucha como «Dayana», con las condiciones de `SayReply` y nada sonando
        // ni turno de voz vivo. Siempre contesta: `Busy` si no se abre (la llamada D-Bus espera).
        (state, Event::Dictate) => {
            let ready = matches!(state, S::Idle)
                && lp.phase() != Phase::Deaf
                && !lp.lock_closed
                && lp.lock == LockState::Unlocked
                && !lp.meet
                && lp.pending.is_none()
                && !lp.previewing
                && !lp.replying
                && lp.announcing == 0
                && lp.own_turn.is_none()
                && !lp.dictating;
            if !ready {
                tracing::debug!(estado = ?state, "dictado no abierto: la voz está ocupada");
                return vec![C::Dictated(Err(DictateError::Busy))];
            }
            lp.dictating = true;
            lp.state = listening(now);
            // RF-02.1c: sin el audio de antes de pulsar (el previo del anillo), que iría al remoto.
            let mut cmds = vec![C::SetMode(Mode::Dictate)];
            if lp.stt_local {
                cmds.push(C::StartHelper);
            }
            cmds.push(C::PublishState(Phase::Listening));
            cmds
        }
        (S::Idle | S::Muted | S::PausedLocked, Event::SpeechDone) if lp.announcing > 0 => {
            lp.announcing -= 1;
            if lp.announcing == 0 {
                lp.replying = false;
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

        // «Dayana». Nunca se filtra por el texto que suena: Dayana no dice su nombre (AR-03).
        (S::Idle, Event::Wake) => {
            // AR-03: si corta la propia voz, o llega justo tras ella, el «Dayana» pudo salir de
            // ella; la pregunta ya oída deja de contar y se repite entera antes de escuchar (RF-05.4).
            if lp.announcing > 0 || just_spoke(lp, now) {
                lp.asked = None;
            }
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
            state
            @ (S::Transcribing { .. } | S::Thinking | S::Speaking { .. } | S::FollowUp { .. }),
            Event::Wake,
        ) => {
            // Como en reposo: justo tras la propia voz, el «Dayana» pudo ser su eco.
            if just_spoke(lp, now) {
                lp.asked = None;
            }
            // La transcripción en vuelo, si la hay, llega después y se descarta (estado o número).
            let mut cmds = match state {
                // Con una aprobación pendiente «Dayana» no cancela: abre la escucha (§8.2).
                S::Thinking if lp.pending.is_none() => cancel_own(lp).into_iter().collect(),
                // AR-03: como en reposo con avisos, cortar la propia voz anula la pregunta oída.
                S::Speaking { .. } => {
                    lp.asked = None;
                    vec![C::StopSpeaking]
                }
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
        // PN4b: los plazos del dictado acaban en su `Dictated`, no en una respuesta guardada.
        (S::Listening { deadline, .. }, Event::Tick) if lp.dictating && now >= deadline => {
            tracing::info!("voz: no se oyó nada que dictar; fin del dictado");
            end_dictation(lp, Err(DictateError::NothingHeard))
        }
        (S::Transcribing { deadline, .. }, Event::Tick) if lp.dictating && now >= deadline => {
            tracing::warn!("la transcripción del dictado no respondió a tiempo");
            end_dictation(lp, Err(DictateError::Failed))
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
        // PN4b: lo dictado vuelve a quien lo pidió tal cual: ni `text::kind`, ni cola, ni respuesta a
        // una aprobación (RF-05.4). Va antes que los otros dos `Heard`.
        (S::Transcribing { .. }, Event::Heard { result, .. }) if lp.dictating => {
            on_dictated(lp, result)
        }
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
        (S::Speaking { .. }, Event::SentenceStarted(_)) => {
            lp.state = S::Speaking {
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
pub(super) fn name(event: &Event) -> &'static str {
    match event {
        Event::Wake => "Wake",
        Event::Dictate => "Dictate",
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
        Event::Preview(_) => "Preview",
        Event::SayReply(_) => "SayReply",
        Event::Meet(_) => "Meet",
    }
}

/// La propia voz acabó hace menos de [`SELF_ECHO_WINDOW`].
fn just_spoke(lp: &VoiceLoop, now: Instant) -> bool {
    lp.spoke_at
        .is_some_and(|t| now.saturating_duration_since(t) < SELF_ECHO_WINDOW)
}
