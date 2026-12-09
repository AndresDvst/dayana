//! Los manejadores de los eventos que piden más que un cambio de estado: transcripción, pantalla, Meet, aprobaciones y habla.

use super::*;

/// El texto transcrito: «¿estás ahí?», «para» u orden (F3.1, paso 4).
pub(super) fn on_heard(
    lp: &mut VoiceLoop,
    now: Instant,
    heard: Result<Heard, SttError>,
) -> Vec<Command> {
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
        Err(SttError::NoMemory) => {
            tracing::warn!("la orden de voz no se transcribió: sin memoria para el Whisper local");
            // El mismo texto va a la isla (ADR-73): quien no tenga la voz activa también se entera. Se borra solo al volver a reposo.
            let mut cmds = speak(lp, now, NO_MEMORY.to_string());
            cmds.push(Command::PublishTranscript(NO_MEMORY.to_string()));
            return cmds;
        }
        Err(e) => {
            tracing::warn!(error = %e, "la voz no pudo transcribir");
            // Demasiado largo o cancelado por el usuario: no hay nada que repetir en voz alta.
            if matches!(e, SttError::TooLong | SttError::Cancelled) {
                return rest(lp, Phase::Idle);
            }
            return speak(lp, now, STT_FAILED.to_string());
        }
    };
    match text::kind(&heard.text) {
        None => {
            // Solo la longitud: el texto oído no va al registro (privacidad).
            let n = heard.text.chars().count();
            tracing::info!("voz: texto oído que no es una orden ({n} caracteres); vuelve a reposo");
            rest(lp, Phase::Idle)
        }
        Some(text::Phrase::AreYouThere) => {
            let mut cmds = speak(lp, now, HERE.to_string());
            cmds.push(Command::Wink);
            cmds
        }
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

/// Lo que devolvió el Whisper para un dictado (PN4b): el texto tal cual (lo sanea el controlador) o
/// por qué no hay. Nunca se mira qué dice.
pub(super) fn on_dictated(lp: &mut VoiceLoop, heard: Result<Heard, SttError>) -> Vec<Command> {
    let result = match heard {
        Ok(h) => Ok(Dictation::new(h.text)),
        // `SttError` nunca lleva texto transcrito.
        Err(SttError::Empty) => {
            tracing::info!("voz: el dictado salió vacío");
            Err(DictateError::NothingHeard)
        }
        Err(SttError::Cancelled) => {
            tracing::debug!("voz: la transcripción del dictado se canceló");
            Err(DictateError::Cancelled)
        }
        // ADR-73: sin memoria no se manda el audio a ningún remoto; la ventana pone el texto.
        Err(SttError::NoMemory) => {
            tracing::warn!("voz: sin memoria para el Whisper local; el dictado no se transcribe");
            Err(DictateError::NoMemory)
        }
        Err(e) => {
            tracing::warn!(error = %e, "la voz no pudo transcribir el dictado");
            Err(DictateError::Failed)
        }
    };
    end_dictation(lp, result)
}

/// Da el resultado del dictado y vuelve al reposo (suelta el Whisper, CC-01.3).
pub(super) fn end_dictation(
    lp: &mut VoiceLoop,
    result: Result<Dictation, DictateError>,
) -> Vec<Command> {
    lp.dictating = false;
    let mut cmds = vec![Command::Dictated(result)];
    cmds.extend(rest(lp, Phase::Idle));
    cmds
}

/// La frase que empieza ahora; `prev`, la que estaba abierta (su aprobación sigue contando).
pub(super) fn start(lp: &VoiceLoop, prev: Option<Start>) -> Start {
    Start {
        target: lp.pending.as_ref().map(|a| (a.id, a.kind)),
        unlocked: lp.lock == LockState::Unlocked,
        approval: lp.pending.is_some() || prev.is_some_and(|s| s.approval),
    }
}

/// La pregunta que la voz puede leer y contestar; `None` para `sudo`, para un correo (CC-11.10) o
/// si no cabe entera.
fn prompt_of(a: &VoiceApproval) -> Option<String> {
    if a.kind != ApprovalKind::Normal || !a.voice_ok {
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
        // Se anuncia una vez: con `asked` puesto, `wake_say` no lo repite; `on_answer` nunca aprueba.
        Some(_) if !lp.stt_gives_no_speech => (IN_ISLAND.to_string(), Some(a.id)),
        Some(p) => (p, Some(a.id)),
    }
}

/// Lo que dice un «Dayana» con una aprobación pendiente antes de escuchar, en cualquier estado.
/// `None`: escucha ya, porque la pregunta contestable ya sonó entera.
pub(super) fn wake_say(lp: &VoiceLoop) -> Option<(String, Option<ApprovalId>)> {
    let a = lp.pending.as_ref()?;
    match notice(lp, a) {
        (_, Some(id)) if lp.asked == Some(id) => None,
        n => Some(n),
    }
}

/// La pantalla cambia. Si deja de estar desbloqueada, la pregunta oída deja de contar y la que
/// suena se corta: al desbloquear se vuelve a decir entera antes de aceptar un «sí».
/// Bloquear cierra el micrófono; el turno en curso acaba (sin cancelarse) y luego `PausedLocked`.
pub(super) fn on_lock(lp: &mut VoiceLoop, now: Instant, lock: LockState) -> Vec<Command> {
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
        // AV-BLOQ: un aviso que suena en reposo termina de decirse; su `SpeechDone` o `SpeechFailed`
        // suelta Piper. La muestra de voz, en cambio, se corta.
        // `leave` solo emite un `ReleaseHelpers` (el de `rest`); si emitiera otro, este `retain`
        // también lo quitaría.
        if lp.announcing > 0 && !lp.replying && !lp.previewing {
            cmds.retain(|c| *c != C::ReleaseHelpers);
        }
    }
    // MB-17e: la respuesta «Con voz» no sigue con la pantalla que deja de estar desbloqueada; en
    // `Muted` nada más la cortaría. Un aviso sí sigue (P-28, CC-07.4).
    // shortcut: `announcing` es un contador común, así que un aviso encadenado con la respuesta se
    // corta con ella; separar los contadores si molesta.
    if lp.replying && cut_announcements(lp) {
        if !cmds.contains(&C::StopSpeaking) {
            cmds.push(C::StopSpeaking);
        }
        if !cmds.contains(&C::ReleaseHelpers) {
            cmds.push(C::ReleaseHelpers);
        }
    }
    cmds
}

/// Meet empieza o termina (D1). Al empezar, la pregunta oída deja de contar y la que suena se
/// corta, como al bloquear: un «sí» de después no aprueba nada. Al terminar, nada que hacer.
pub(super) fn on_meet(lp: &mut VoiceLoop, now: Instant, meet: bool) -> Vec<Command> {
    if std::mem::replace(&mut lp.meet, meet) == meet || !meet {
        return vec![];
    }
    lp.asked = None;
    if lp.asking.take().is_some() && matches!(lp.state, State::Speaking { .. }) {
        let mut cmds = vec![Command::StopSpeaking];
        cmds.extend(leave(lp, now));
        return cmds;
    }
    // La muestra y la respuesta «Con voz» (MB-17e) no siguen sonando en la reunión: se cortan y se
    // suelta Piper, como al cancelarlas. Un aviso también: comparte `announcing` con ellas.
    if cut_announcements(lp) {
        return vec![Command::StopSpeaking, Command::ReleaseHelpers];
    }
    vec![]
}

/// La aprobación pendiente cambia: se anota siempre; fuera del silencio, carga el local, la dice
/// en una conversación o, si se resolvió, sale de la escucha de la respuesta.
pub(super) fn on_approval(
    lp: &mut VoiceLoop,
    now: Instant,
    new: Option<VoiceApproval>,
) -> Vec<Command> {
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
pub(super) fn on_answer(
    lp: &mut VoiceLoop,
    now: Instant,
    start: Start,
    heard: Result<Heard, SttError>,
) -> Vec<Command> {
    // Falla cerrado: un error, `no_speech` ausente, NaN o por encima del umbral es «no oído».
    // Sin `no_speech` en el STT solo se lee «para» (cancelar nunca aprueba); el «sí» se descarta más abajo.
    let parsed = match &heard {
        Ok(h) if !lp.stt_gives_no_speech || h.no_speech.is_some_and(|n| n <= NO_SPEECH_MAX) => {
            text::parse_answer(&h.text)
        }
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
    // Sin `no_speech` un «sí» no es fiable: no se contesta ni se pide, solo vale «para» (arriba).
    if !lp.stt_gives_no_speech {
        tracing::debug!("la voz no aprueba: el STT no da no_speech");
        return leave(lp, now);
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
pub(super) fn cancel_own(lp: &mut VoiceLoop) -> Option<Command> {
    if lp.held.take().is_some() {
        lp.own_turn = None;
        return None;
    }
    let turn = lp.own_turn?;
    lp.own_cancelled = true;
    Some(Command::CancelOwn { turn })
}

/// Dice el `Reply` propio guardado, si lo hay; así se entrega.
pub(super) fn deliver(lp: &mut VoiceLoop, now: Instant) -> Option<Vec<Command>> {
    let t = lp.held.take()?;
    lp.own_turn = None;
    let mut cmds = vec![Command::SetMode(Mode::DetectorOnly)];
    cmds.extend(speak(lp, now, t));
    Some(cmds)
}

/// Sale de la escucha de una respuesta: dice el `Reply` propio si ya llegó; si no, al `Thinking`
/// mientras la petición propia siga viva, que espera su `Reply`; si no, al reposo.
pub(super) fn leave(lp: &mut VoiceLoop, now: Instant) -> Vec<Command> {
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
pub(super) fn say_it(
    lp: &mut VoiceLoop,
    now: Instant,
    t: String,
    asking: Option<ApprovalId>,
) -> Vec<Command> {
    let cmds = speak(lp, now, t);
    lp.asking = asking;
    lp.leave_after = lp.meet && lp.pending.is_some();
    cmds
}

/// Corta antes el aviso que suene: si no, su `SpeechDone` contaría como el de esta habla.
pub(super) fn speak(lp: &mut VoiceLoop, now: Instant, t: String) -> Vec<Command> {
    lp.asking = None;
    lp.leave_after = false;
    lp.state = State::Speaking {
        deadline: now + SPEAK_WINDOW,
    };
    let mut cmds = vec![];
    if cut_announcements(lp) {
        cmds.push(Command::StopSpeaking);
    }
    cmds.extend([Command::Speak(t), Command::PublishState(Phase::Speaking)]);
    cmds
}

/// Olvida los avisos (la muestra y la respuesta «Con voz») que sonaban; `true` si había alguno.
pub(super) fn cut_announcements(lp: &mut VoiceLoop) -> bool {
    lp.previewing = false;
    lp.replying = false;
    std::mem::take(&mut lp.announcing) > 0
}

/// Lo que se publica en reposo: `Deaf` mientras la voz no oiga.
pub(super) fn idle_phase(lp: &VoiceLoop, shown: Phase) -> Phase {
    if lp.deaf { Phase::Deaf } else { shown }
}

/// Sale del silencio o de la pausa: reabre el micrófono y vuelve al reposo.
pub(super) fn reopen(lp: &mut VoiceLoop) -> Vec<Command> {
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
pub(super) fn rest(lp: &mut VoiceLoop, shown: Phase) -> Vec<Command> {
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
