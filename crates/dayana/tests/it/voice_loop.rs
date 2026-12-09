#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje
//! F3-U06b: `voice_loop::step`, tabla estado × evento → órdenes (RF-03.2, RF-03.3, RF-03.5,
//! RF-08.1, RF-08.2, D-7, CC-10.3, ADR-24, CC-03.3). Función pura: el reloj lo pone la prueba.
//!
//! Decisiones que fijan estas pruebas:
//! - Un texto que `kind` descarta, `Heard(Err(_))` (también `Empty`) y un `Enqueued` que falla
//!   (salvo `Busy`) vuelven al reposo sin decir nada ni pitar: así el ruido no alarga la escucha.
//! - Solo `Tick` cumple los plazos. GREEN: corrección del orquestador — 8 s sin voz; con frase
//!   empezada, plazo de seguridad de 35 s (desde su `SpeechStart`). Cerrada la frase sin
//!   transcribir (`SpeechDiscarded`), vuelven a contar 8 s desde el cierre.
//! - `Wake` se acepta en reposo, en `Transcribing`, en `Thinking`, en `Speaking` y en `FollowUp`;
//!   en `Listening` y `Muted` no hace nada.
//! - G2 ronda 1: cada petición lleva su número de turno; un resultado con otro número es rezagado.
//!   Plazos de seguridad: 85 s en `Transcribing`, 60 s en `Speaking` y tope de 60 s de escucha.
//! - Un `Phrase` solo vale tras su `SpeechStart` abierto, y solo en `Listening`.
//! - «para»: `CancelOwn` si la voz tiene una petición suya viva (de `Enqueue` a `Reply`), y si no,
//!   `CancelTurnSlot`; después, reposo.
//! - Silenciar no cancela turnos: cierra el micrófono (`CloseMic`), calla y suelta ayudantes.

use std::io;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use dayana::daemon::{EnqueueError, VoiceSample};
use dayana::policy::approval::{ApprovalId, ApprovalKind};
use dayana::voice::capture::{AudioEvent, Mode};
use dayana::voice::stt::{Heard, SttError};
use dayana::voice::text::{
    self, BUSY, HERE, MEET_WHISPER_BUSY, NO_MEMORY, NO_PROVIDERS, PREVIEW, STT_FAILED,
};
use dayana::voice::tts::Cue;
use dayana::voice::voice_loop::{
    Audio, Command, DictateError, Dictation, ECHO_GUARD, Event, LockState, Phase, ReplyError,
    VoiceApproval, VoiceLoop, step,
};

use Command as C;
use Phase as P;

struct H {
    lp: VoiceLoop,
    base: Instant,
    now: Instant,
    /// Número de la última `Transcribe` emitida: el que traen los resultados «al día».
    turn: u64,
    /// Instante del último `SpeechDone`, para pasar la guarda de eco (U06c).
    done: Option<Instant>,
    /// Todas las órdenes que ha dado `step`, en orden (MA-06).
    all: Vec<Command>,
}

impl H {
    fn new(stt_local: bool) -> H {
        let base = Instant::now();
        H {
            lp: VoiceLoop::new(stt_local),
            base,
            now: base,
            turn: 0,
            done: None,
            all: Vec::new(),
        }
    }
    /// Fija el reloj a `ms` milisegundos desde el origen.
    fn at(&mut self, ms: u64) -> &mut H {
        self.now = self.base + Duration::from_millis(ms);
        self
    }
    fn step(&mut self, ev: Event) -> Vec<Command> {
        // Un `SpeechStart` dentro de la guarda de eco se ignora (U06c): estas pruebas no lo
        // buscan, así que el reloj salta la guarda. Las de la guarda están en `voice_approval`.
        if matches!(ev, Event::SpeechStart)
            && let Some(d) = self.done
            && self.now < d + ECHO_GUARD
        {
            self.now = d + ECHO_GUARD;
        }
        if matches!(ev, Event::SpeechDone) {
            self.done = Some(self.now);
        }
        let cmds = step(&mut self.lp, self.now, ev);
        for c in &cmds {
            if let C::Transcribe { turn, .. } = c {
                self.turn = *turn;
            }
        }
        self.all.extend(cmds.iter().cloned());
        cmds
    }
    /// Resultados con el número del turno actual.
    fn heard_r(&mut self, result: Result<Heard, SttError>) -> Vec<Command> {
        let turn = self.turn;
        self.step(Event::Heard { turn, result })
    }
    fn heard(&mut self, t: &str) -> Vec<Command> {
        let turn = self.turn;
        self.step(heard_ev(turn, t))
    }
    fn enqueued(&mut self, result: Result<(), EnqueueError>) -> Vec<Command> {
        let turn = self.turn;
        self.step(Event::Enqueued { turn, result })
    }
    fn reply(&mut self, result: Result<String, ReplyError>) -> Vec<Command> {
        let turn = self.turn;
        self.step(Event::Reply { turn, result })
    }
    fn phase(&self) -> Phase {
        self.lp.phase()
    }
}

fn audio() -> Audio {
    Audio(vec![0.1; 8000])
}
fn heard_ev(turn: u64, t: &str) -> Event {
    Event::Heard {
        turn,
        result: Ok(Heard {
            text: t.into(),
            no_speech: None,
        }),
    }
}
/// Volver al reposo desde una conversación: reanuda la música al final (MA-06).
fn rest() -> Vec<Command> {
    vec![
        C::SetMode(Mode::DetectorOnly),
        C::ReleaseHelpers,
        C::PublishState(P::Idle),
        C::ResumeMedia,
    ]
}
/// Cerrar una escucha abierta y volver al reposo: suena el de dejar de escuchar (MB-18).
fn closing() -> Vec<Command> {
    vec![
        C::SetMode(Mode::DetectorOnly),
        C::ReleaseHelpers,
        C::PublishState(P::Idle),
        C::Cue(Cue::End),
        C::ResumeMedia,
    ]
}
fn transcribes(cmds: &[Command]) -> usize {
    cmds.iter()
        .filter(|c| matches!(c, C::Transcribe { .. }))
        .count()
}
fn speaks(cmds: &[Command]) -> bool {
    cmds.iter().any(|c| matches!(c, C::Speak(_)))
}
fn enqueues(cmds: &[Command]) -> bool {
    cmds.iter().any(|c| matches!(c, C::Enqueue { .. }))
}
fn cancels(cmds: &[Command]) -> bool {
    cmds.iter()
        .any(|c| matches!(c, C::CancelOwn { .. } | C::CancelTurnSlot))
}

// ---- recorridos hasta cada estado ----

const ALL: [Phase; 8] = [
    P::Idle,
    P::Listening,
    P::Transcribing,
    P::Thinking,
    P::Speaking,
    P::FollowUp,
    P::Muted,
    P::PausedLocked,
];

fn to_listening(h: &mut H) {
    h.step(Event::Wake);
    assert_eq!(h.phase(), P::Listening);
}
fn to_transcribing(h: &mut H) {
    to_listening(h);
    h.step(Event::SpeechStart);
    h.step(Event::Phrase(audio()));
    assert_eq!(h.phase(), P::Transcribing);
}
fn to_thinking(h: &mut H) {
    to_transcribing(h);
    h.heard("abre el navegador");
    h.enqueued(Ok(()));
    assert_eq!(h.phase(), P::Thinking);
}
fn to_speaking(h: &mut H) {
    to_thinking(h);
    h.reply(Ok("Listo".into()));
    assert_eq!(h.phase(), P::Speaking);
}
fn to_followup(h: &mut H) {
    to_speaking(h);
    h.step(Event::SpeechDone);
    assert_eq!(h.phase(), P::FollowUp);
}
fn reach(h: &mut H, p: Phase) {
    match p {
        P::Idle => {}
        P::Listening => to_listening(h),
        P::Transcribing => to_transcribing(h),
        P::Thinking => to_thinking(h),
        P::Speaking => to_speaking(h),
        P::FollowUp => to_followup(h),
        P::Muted => {
            h.step(Event::Muted(true));
        }
        P::PausedLocked => {
            h.step(Event::Lock(LockState::Locked));
        }
        // El reposo sin audio: `phase()` lo da por `lp.deaf` (A4 de la G2 de cierre de F4).
        P::Deaf => {
            h.step(Event::Deaf);
        }
    }
    assert_eq!(h.phase(), p);
}

// ---- recorrido completo ----

#[test]
fn recorrido_completo_de_una_orden() {
    let mut h = H::new(false);
    assert_eq!(
        h.step(Event::Wake),
        vec![
            C::PublishState(P::Listening),
            C::PauseMedia,
            C::Cue(Cue::Start),
            C::SetMode(Mode::Listen)
        ]
    );
    assert_eq!(h.step(Event::SpeechStart), vec![]);
    assert_eq!(
        h.step(Event::Phrase(audio())),
        vec![
            C::SetMode(Mode::DetectorOnly),
            C::Transcribe {
                audio: audio(),
                local_only: false,
                turn: 1
            },
            C::PublishState(P::Transcribing),
            C::Cue(Cue::End)
        ]
    );
    // `clean` quita el «Dayana» del principio.
    assert_eq!(
        h.heard("Dayana, abre el navegador"),
        vec![
            C::PublishTranscript("abre el navegador".into()),
            C::Enqueue {
                text: "abre el navegador".into(),
                new_session: true,
                turn: 1
            },
            C::PublishState(P::Thinking)
        ]
    );
    assert_eq!(h.enqueued(Ok(())), vec![]);
    assert_eq!(
        h.reply(Ok("Listo".into())),
        vec![C::Speak("Listo".into()), C::PublishState(P::Speaking)]
    );
    assert_eq!(h.step(Event::SentenceStarted("Listo".into())), vec![]);
    assert_eq!(
        h.step(Event::SpeechDone),
        vec![
            C::PublishState(P::FollowUp),
            C::Cue(Cue::Start),
            C::SetMode(Mode::Listen)
        ]
    );
    h.at(8000);
    assert_eq!(h.step(Event::Tick), closing());
    assert_eq!(h.phase(), P::Idle);
}

#[test]
fn start_helper_solo_con_stt_local() {
    let mut local = H::new(true);
    assert_eq!(
        local.step(Event::Wake),
        vec![
            C::StartHelper,
            C::PublishState(P::Listening),
            C::PauseMedia,
            C::Cue(Cue::Start),
            C::SetMode(Mode::Listen)
        ]
    );
    // Un recorrido entero sin `stt = local` no arranca el ayudante nunca.
    let mut remote = H::new(false);
    let mut all = remote.step(Event::Wake);
    all.extend(remote.step(Event::SpeechStart));
    all.extend(remote.step(Event::Phrase(audio())));
    all.extend(remote.heard("hola"));
    all.extend(remote.enqueued(Ok(())));
    all.extend(remote.reply(Ok("Hola".into())));
    all.extend(remote.step(Event::SpeechDone));
    all.extend(remote.step(Event::Wake));
    assert!(!all.contains(&C::StartHelper), "{all:?}");
}

#[test]
fn el_ayudante_no_se_relanza_dentro_de_una_conversacion() {
    // Ya está cargado: «Dayana» en Thinking, Speaking o FollowUp no lo arranca otra vez.
    for p in [P::Thinking, P::Speaking, P::FollowUp] {
        let mut h = H::new(true);
        reach(&mut h, p);
        let cmds = h.step(Event::Wake);
        assert!(!cmds.contains(&C::StartHelper), "{p:?}: {cmds:?}");
        assert_eq!(h.phase(), P::Listening, "{p:?}");
    }
}

// ---- plazos ----

#[test]
fn plazo_de_la_escucha_a_8_s() {
    let mut h = H::new(false);
    h.at(1000);
    to_listening(&mut h);
    assert_eq!(h.at(1000 + 7999).step(Event::Tick), vec![]);
    assert_eq!(h.phase(), P::Listening);
    assert_eq!(h.at(1000 + 8000).step(Event::Tick), closing());
    assert_eq!(h.phase(), P::Idle);
}

#[test]
fn plazo_del_seguimiento_a_8_s() {
    let mut h = H::new(false);
    to_speaking(&mut h);
    h.at(5000);
    h.step(Event::SpeechDone);
    assert_eq!(h.at(5000 + 7999).step(Event::Tick), vec![]);
    assert_eq!(h.phase(), P::FollowUp);
    assert_eq!(h.at(5000 + 8000).step(Event::Tick), closing());
    assert_eq!(h.phase(), P::Idle);
}

#[test]
fn el_plazo_no_aplica_fuera_de_la_escucha() {
    // Thinking no tiene plazo: una aprobación puede esperar minutos.
    for p in [P::Idle, P::Thinking, P::Muted] {
        let mut h = H::new(false);
        reach(&mut h, p);
        assert_eq!(h.at(10 * 60_000).step(Event::Tick), vec![], "{p:?}");
        assert_eq!(h.phase(), p);
    }
}

// GREEN: corrección del orquestador — 8 s sin voz; con frase empezada, plazo de seguridad de 35 s
#[test]
fn el_plazo_de_seguridad_cierra_una_frase_empezada_a_35_s_y_el_phrase_tardio_se_ignora() {
    let mut h = H::new(false);
    to_listening(&mut h);
    h.at(7900).step(Event::SpeechStart);
    assert_eq!(h.at(7900 + 35_000).step(Event::Tick), closing());
    assert_eq!(h.phase(), P::Idle);
    let late = h.at(7900 + 36_000).step(Event::Phrase(audio()));
    assert_eq!(transcribes(&late), 0, "{late:?}");
    assert_eq!(h.phase(), P::Idle);
}

// GREEN: corrección del orquestador — 8 s sin voz; con frase empezada, plazo de seguridad de 35 s
#[test]
fn una_frase_empezada_sigue_viva_pasados_los_8_s_y_se_transcribe() {
    for p in [P::Listening, P::FollowUp] {
        let mut h = H::new(false);
        reach(&mut h, p);
        // El plazo de 8 s se armó en el instante 0 (Wake o SpeechDone).
        h.at(7900).step(Event::SpeechStart);
        assert_eq!(h.at(8000).step(Event::Tick), vec![], "{p:?}");
        assert_eq!(h.at(7900 + 34_999).step(Event::Tick), vec![], "{p:?}");
        assert_eq!(h.phase(), P::Listening, "{p:?}");
        let cmds = h.step(Event::Phrase(audio()));
        assert_eq!(transcribes(&cmds), 1, "{p:?}: {cmds:?}");
        assert_eq!(h.phase(), P::Transcribing, "{p:?}");
    }
}

// GREEN: corrección del orquestador — cerrada la frase sin transcribir, otra vez 8 s sin voz
#[test]
fn tras_una_frase_descartada_vuelven_a_contar_8_s() {
    let mut h = H::new(false);
    to_listening(&mut h);
    h.at(7000).step(Event::SpeechStart);
    h.at(9000).step(Event::SpeechDiscarded);
    assert_eq!(h.at(9000 + 7999).step(Event::Tick), vec![]);
    assert_eq!(h.phase(), P::Listening);
    assert_eq!(h.at(9000 + 8000).step(Event::Tick), closing());
    assert_eq!(h.phase(), P::Idle);
}

// ---- sesiones ----

#[test]
fn voz_en_el_seguimiento_encola_en_la_misma_sesion() {
    let mut h = H::new(false);
    to_followup(&mut h);
    // Hablar en el seguimiento no necesita «Dayana» ni pita.
    assert_eq!(h.at(3000).step(Event::SpeechStart), vec![]);
    assert_eq!(h.phase(), P::Listening);
    assert_eq!(transcribes(&h.step(Event::Phrase(audio()))), 1);
    assert_eq!(
        h.heard("y ahora el correo"),
        vec![
            C::PublishTranscript("y ahora el correo".into()),
            C::Enqueue {
                text: "y ahora el correo".into(),
                new_session: false,
                turn: h.turn
            },
            C::PublishState(P::Thinking)
        ]
    );
}

#[test]
fn la_primera_orden_tras_el_reposo_abre_sesion_nueva() {
    let mut h = H::new(false);
    to_followup(&mut h);
    h.at(8000).step(Event::Tick);
    assert_eq!(h.phase(), P::Idle);
    h.step(Event::Wake);
    h.step(Event::SpeechStart);
    h.step(Event::Phrase(audio()));
    let cmds = h.heard("otra cosa");
    assert!(
        cmds.contains(&C::Enqueue {
            text: "otra cosa".into(),
            new_session: true,
            turn: h.turn
        }),
        "{cmds:?}"
    );
}

#[test]
fn una_orden_tras_interrumpir_sigue_en_la_misma_sesion() {
    for p in [P::Thinking, P::Speaking, P::FollowUp] {
        let mut h = H::new(false);
        reach(&mut h, p);
        h.step(Event::Wake);
        h.step(Event::SpeechStart);
        h.step(Event::Phrase(audio()));
        let cmds = h.heard("mejor esto otro");
        assert!(
            cmds.contains(&C::Enqueue {
                text: "mejor esto otro".into(),
                new_session: false,
                turn: h.turn
            }),
            "{p:?}: {cmds:?}"
        );
    }
}

#[test]
fn desde_el_silencio_la_primera_orden_abre_sesion_nueva() {
    let mut h = H::new(false);
    to_thinking(&mut h);
    h.step(Event::Muted(true));
    h.step(Event::Muted(false));
    h.step(Event::Wake);
    h.step(Event::SpeechStart);
    h.step(Event::Phrase(audio()));
    let cmds = h.heard("hola");
    assert!(
        cmds.contains(&C::Enqueue {
            text: "hola".into(),
            new_session: true,
            turn: h.turn
        }),
        "{cmds:?}"
    );
}

// ---- «¿estás ahí?» y textos descartados ----

#[test]
fn estas_ahi_responde_sin_encolar() {
    for said in ["¿Estás ahí?", "Dayana, ¿estás ahí?"] {
        let mut h = H::new(false);
        to_transcribing(&mut h);
        let cmds = h.heard(said);
        assert_eq!(
            cmds,
            vec![
                C::Speak("Aquí estoy".into()),
                C::PublishState(P::Speaking),
                C::Wink
            ],
            "{said}"
        );
        assert_eq!(HERE, "Aquí estoy");
        assert!(!enqueues(&cmds));
        // Tras decirlo, vuelve el seguimiento como con cualquier respuesta.
        h.step(Event::SpeechDone);
        assert_eq!(h.phase(), P::FollowUp);
    }
}

// MB-16 (RF-06.8, D-38, ADR-46). Contrato para el implementador:
// - `Command::Wink` nuevo en `voice_loop`; `Phrase::AreYouThere` lo añade AL FINAL de lo que da
//   `speak` (después de `PublishState(Speaking)`). Solo ahí: ninguna otra rama lo emite.
// - `Controller` gana el campo `mood: mpsc::Sender<WireMood>`; al ejecutar `Command::Wink` hace
//   `try_send(WireMood::Wink)` (lleno o cerrado: aviso y sigue, nunca bloquea ni falla la voz).
// - El doble de pruebas (`Rig`) expone el receptor como `rig.mood`.

#[test]
fn solo_estas_ahi_guina() {
    for said in ["abre el navegador", "para", "hola", "Gracias.", ""] {
        let mut h = H::new(false);
        to_transcribing(&mut h);
        h.heard(said);
        assert!(!h.all.contains(&C::Wink), "{said:?}: {:?}", h.all);
    }
    // Un turno cancelado vuelve al reposo sin guiño.
    let mut h = H::new(false);
    to_thinking(&mut h);
    h.reply(Err(ReplyError::Cancelled));
    assert!(!h.all.contains(&C::Wink), "{:?}", h.all);
    // Las otras ramas que hablan tampoco guiñan: Meet con el Whisper local…
    let mut h = H::new(false);
    to_transcribing(&mut h);
    let cmds = h.heard_r(Err(SttError::Busy));
    assert!(
        cmds.contains(&C::Speak(MEET_WHISPER_BUSY.into())),
        "{cmds:?}"
    );
    assert!(!h.all.contains(&C::Wink), "{:?}", h.all);
    // …y la respuesta de un turno propio que llega en reposo (silenciar en `Thinking` no lo corta).
    let mut h = H::new(false);
    to_thinking(&mut h);
    h.step(Event::Muted(true));
    h.step(Event::Muted(false));
    assert_eq!(h.phase(), P::Idle);
    let cmds = h.reply(Ok("Listo".into()));
    assert!(cmds.contains(&C::Speak("Listo".into())), "{cmds:?}");
    assert!(!h.all.contains(&C::Wink), "{:?}", h.all);
}

/// PT ALTO de MB-16: con la pantalla bloqueada a mitad de la escucha, un «¿estás ahí?» rezagado no
/// se contesta ni guiña.
#[test]
fn bloqueada_la_pantalla_no_contesta_aqui_estoy_ni_guina() {
    let mut h = H::new(false);
    to_transcribing(&mut h);
    h.step(Event::Lock(LockState::Locked));
    assert_eq!(h.phase(), P::PausedLocked);
    h.heard("¿estás ahí?");
    assert!(!h.all.contains(&C::Wink), "{:?}", h.all);
    assert!(!h.all.contains(&C::Speak(HERE.into())), "{:?}", h.all);
}

#[test]
fn silenciada_la_voz_no_contesta_aqui_estoy_ni_guina() {
    let mut h = H::new(false);
    to_transcribing(&mut h);
    h.step(Event::Muted(true));
    h.heard("¿estás ahí?");
    assert!(!h.all.contains(&C::Wink), "{:?}", h.all);
    assert!(!h.all.contains(&C::Speak(HERE.into())), "{:?}", h.all);
}

#[test]
fn texto_descartado_vuelve_al_reposo_en_silencio() {
    // `kind` = None: alucinaciones de Whisper, solo «Dayana» y vacíos.
    for said in ["Gracias.", "Dayana", "   ", "", "Suscríbete"] {
        let mut h = H::new(true);
        to_transcribing(&mut h);
        assert_eq!(h.heard(said), rest(), "{said:?}");
        assert_eq!(h.phase(), P::Idle);
    }
}

#[test]
fn texto_descartado_en_el_seguimiento_tambien_cierra() {
    let mut h = H::new(false);
    to_followup(&mut h);
    h.step(Event::SpeechStart);
    h.step(Event::Phrase(audio()));
    assert_eq!(h.heard("Gracias."), rest());
}

#[test]
fn error_al_transcribir_vuelve_al_reposo_sin_decir_nada() {
    for e in [SttError::Empty, SttError::TooLong, SttError::Cancelled] {
        let mut h = H::new(true);
        to_transcribing(&mut h);
        let cmds = h.heard_r(Err(e.clone()));
        assert_eq!(cmds, rest(), "{e:?}");
        assert_eq!(h.phase(), P::Idle);
    }
}

// ---- interrupciones ----

/// AR-03: Dayana nunca dice su nombre (`tts::sentences` lo cambia), así que ya no se filtra un
/// «Dayana» por el texto que suena: siempre la corta y escucha (RF-08.1).
#[test]
fn un_wake_corta_aunque_la_frase_que_suena_nombre_a_dayana() {
    for sentence in ["Dayana, ya terminé", "te lo dijo DAYANA ayer", "dayana."] {
        let mut h = H::new(false);
        to_speaking(&mut h);
        h.step(Event::SentenceStarted(sentence.into()));
        assert_eq!(
            h.step(Event::Wake),
            vec![
                C::StopSpeaking,
                C::PublishState(P::Listening),
                C::Cue(Cue::Start),
                C::SetMode(Mode::Listen)
            ],
            "{sentence}"
        );
        assert_eq!(h.phase(), P::Listening);
    }
}

#[test]
fn un_wake_corta_la_frase_que_suena() {
    let mut h = H::new(false);
    to_speaking(&mut h);
    h.step(Event::SentenceStarted("Dayana, ya terminé".into()));
    h.step(Event::SentenceStarted("Otra frase sin nombre".into()));
    assert_eq!(
        h.step(Event::Wake),
        vec![
            C::StopSpeaking,
            C::PublishState(P::Listening),
            C::Cue(Cue::Start),
            C::SetMode(Mode::Listen)
        ]
    );
}

#[test]
fn wake_en_thinking_cancela_la_peticion_propia() {
    let mut h = H::new(false);
    to_thinking(&mut h);
    assert_eq!(
        h.step(Event::Wake),
        vec![
            C::CancelOwn { turn: 1 },
            C::PublishState(P::Listening),
            C::Cue(Cue::Start),
            C::SetMode(Mode::Listen)
        ]
    );
    // La respuesta de la petición cancelada llega tarde y no se dice.
    assert_eq!(h.reply(Err(ReplyError::Cancelled)), vec![]);
    assert_eq!(h.phase(), P::Listening);
}

#[test]
fn una_respuesta_tardia_tras_interrumpir_no_se_dice() {
    let mut h = H::new(false);
    to_thinking(&mut h);
    h.step(Event::Wake);
    assert_eq!(h.reply(Ok("ya está".into())), vec![]);
    assert_eq!(h.phase(), P::Listening);
}

#[test]
fn wake_en_speaking_calla_y_escucha() {
    let mut h = H::new(false);
    to_speaking(&mut h);
    h.step(Event::SentenceStarted("Listo".into()));
    assert_eq!(
        h.step(Event::Wake),
        vec![
            C::StopSpeaking,
            C::PublishState(P::Listening),
            C::Cue(Cue::Start),
            C::SetMode(Mode::Listen)
        ]
    );
    // El `SpeechDone` de lo que se calló no lleva a un seguimiento.
    assert_eq!(h.step(Event::SpeechDone), vec![]);
    assert_eq!(h.phase(), P::Listening);
}

#[test]
fn wake_donde_no_toca_no_hace_nada() {
    for p in [P::Listening, P::Muted] {
        let mut h = H::new(true);
        reach(&mut h, p);
        assert_eq!(h.step(Event::Wake), vec![], "{p:?}");
        assert_eq!(h.phase(), p);
    }
}

#[test]
fn wake_en_el_seguimiento_suena_y_reabre_el_plazo() {
    let mut h = H::new(false);
    to_followup(&mut h);
    assert_eq!(
        h.at(4000).step(Event::Wake),
        vec![
            C::PublishState(P::Listening),
            C::Cue(Cue::Start),
            C::SetMode(Mode::Listen)
        ]
    );
    // 8 s desde el nuevo «Dayana», no desde el seguimiento anterior.
    assert_eq!(h.at(4000 + 7999).step(Event::Tick), vec![]);
    assert_eq!(h.at(4000 + 8000).step(Event::Tick), closing());
}

// ---- «para» y Cancel ----

fn say_stop(h: &mut H) -> Vec<Command> {
    h.step(Event::SpeechStart);
    h.step(Event::Phrase(audio()));
    h.heard("Para")
}

#[test]
fn para_con_peticion_de_voz_viva_cancela_la_propia() {
    let mut h = H::new(true);
    to_thinking(&mut h);
    h.step(Event::Wake); // CancelOwn, pero el Reply aún no ha llegado
    let cmds = say_stop(&mut h);
    let mut want = vec![C::CancelOwn { turn: 1 }];
    want.extend(rest());
    assert_eq!(cmds, want);
    assert_eq!(h.phase(), P::Idle);
}

#[test]
fn para_sin_peticion_de_voz_cancela_el_turno_del_hueco() {
    // Solo «Dayana, para» desde el reposo: el turno vivo, si lo hay, es de texto.
    let mut h = H::new(true);
    to_listening(&mut h);
    let mut want = vec![C::CancelTurnSlot];
    want.extend(rest());
    assert_eq!(say_stop(&mut h), want);
    assert_eq!(h.phase(), P::Idle);
}

#[test]
fn para_tras_acabar_la_peticion_de_voz_cancela_el_hueco() {
    let mut h = H::new(false);
    to_thinking(&mut h);
    h.step(Event::Wake);
    h.reply(Err(ReplyError::Cancelled));
    let mut want = vec![C::CancelTurnSlot];
    want.extend(rest());
    assert_eq!(say_stop(&mut h), want);
}

#[test]
fn para_en_el_seguimiento_libera_y_no_encola() {
    let mut h = H::new(true);
    to_followup(&mut h);
    let cmds = say_stop(&mut h);
    assert!(cmds.contains(&C::CancelTurnSlot), "{cmds:?}");
    assert!(cmds.contains(&C::ReleaseHelpers), "{cmds:?}");
    assert!(!enqueues(&cmds) && !speaks(&cmds), "{cmds:?}");
    assert_eq!(h.phase(), P::Idle);
}

#[test]
fn cancel_por_dbus_calla_y_cancela() {
    // En Speaking la petición propia ya acabó (llegó su `Reply`): no hay `CancelOwn`.
    for (p, own) in [(P::Thinking, true), (P::Speaking, false)] {
        let mut h = H::new(false);
        reach(&mut h, p);
        let mut want = vec![C::StopSpeaking];
        if own {
            want.push(C::CancelOwn { turn: 1 });
        }
        want.extend(rest());
        assert_eq!(h.step(Event::Cancel), want, "{p:?}");
        assert_eq!(h.phase(), P::Idle);
        // La respuesta cancelada llega tarde y no se dice.
        assert_eq!(h.reply(Err(ReplyError::Cancelled)), vec![]);
    }
}

#[test]
fn cancel_en_reposo_y_silenciada_no_cambia_de_estado() {
    for p in [P::Idle, P::Muted] {
        let mut h = H::new(false);
        reach(&mut h, p);
        assert_eq!(h.step(Event::Cancel), vec![C::StopSpeaking], "{p:?}");
        assert_eq!(h.phase(), p);
    }
}

#[test]
fn cancel_en_escucha_transcripcion_o_seguimiento_vuelve_al_reposo() {
    for p in [P::Listening, P::Transcribing, P::FollowUp] {
        let mut h = H::new(false);
        reach(&mut h, p);
        let cmds = h.step(Event::Cancel);
        assert_eq!(&cmds[..1], &[C::StopSpeaking], "{p:?}");
        // Solo cerrar una escucha abierta suena (MB-18).
        let want = if p == P::Transcribing {
            rest()
        } else {
            closing()
        };
        assert_eq!(&cmds[1..], &want[..], "{p:?}");
        assert_eq!(h.phase(), P::Idle);
    }
}

// ---- silenciar ----

#[test]
fn silenciar_desde_cada_estado_cierra_el_microfono_sin_cancelar() {
    for p in ALL.into_iter().filter(|p| *p != P::Muted) {
        let mut h = H::new(true);
        reach(&mut h, p);
        let cmds = h.step(Event::Muted(true));
        let mut want = vec![
            C::CloseMic,
            C::StopSpeaking,
            C::ReleaseHelpers,
            C::PublishState(P::Muted),
        ];
        // Desde el reposo o la pausa por bloqueo no había música pausada que reanudar (MA-06).
        if !matches!(p, P::Idle | P::PausedLocked) {
            want.push(C::ResumeMedia);
        }
        assert_eq!(cmds, want, "{p:?}");
        assert!(!cancels(&cmds), "{p:?}: un turno de texto sigue");
        assert_eq!(h.phase(), P::Muted);
    }
}

#[test]
fn silenciar_dos_veces_no_repite_ordenes() {
    let mut h = H::new(false);
    h.step(Event::Muted(true));
    assert_eq!(h.step(Event::Muted(true)), vec![]);
    assert_eq!(h.phase(), P::Muted);
}

#[test]
fn quitar_el_silencio_desde_cada_estado() {
    for p in ALL {
        let mut h = H::new(false);
        reach(&mut h, p);
        let cmds = h.step(Event::Muted(false));
        if p == P::Muted {
            assert_eq!(
                cmds,
                vec![
                    C::OpenMic,
                    C::SetMode(Mode::DetectorOnly),
                    C::PublishState(P::Idle)
                ]
            );
            assert_eq!(h.phase(), P::Idle);
        } else {
            assert_eq!(cmds, vec![], "{p:?}: no estaba silenciada");
            assert_eq!(h.phase(), p);
        }
    }
}

#[test]
fn silenciada_ignora_el_audio_y_las_respuestas() {
    let mut h = H::new(false);
    to_thinking(&mut h);
    h.step(Event::Muted(true));
    for ev in [
        Event::Wake,
        Event::SpeechStart,
        Event::Phrase(audio()),
        Event::SpeechDiscarded,
        Event::VadFailed,
        Event::Deaf,
        Event::Recovered,
        Event::SpeechDone,
        Event::SentenceStarted("hola".into()),
        Event::Tick,
        Event::Enqueued {
            turn: h.turn,
            result: Ok(()),
        },
        // La respuesta del turno que seguía vivo no se dice con el micrófono cerrado.
        Event::Reply {
            turn: h.turn,
            result: Ok("Listo".into()),
        },
    ] {
        assert_eq!(h.step(ev.clone()), vec![], "{ev:?}");
        assert_eq!(h.phase(), P::Muted);
    }
}

// ---- transcribir solo en Listening ----

#[test]
fn solo_se_transcribe_en_listening() {
    for p in ALL.into_iter().filter(|p| *p != P::Listening) {
        let mut h = H::new(false);
        reach(&mut h, p);
        // Con y sin `SpeechStart` delante.
        let a = h.step(Event::Phrase(audio()));
        h.step(Event::SpeechStart);
        let b = h.step(Event::Phrase(audio()));
        let expected = if p == P::FollowUp { 1 } else { 0 };
        // Tras `SpeechStart` en el seguimiento sí hay frase; en el resto, nunca.
        assert_eq!(transcribes(&a), 0, "{p:?}: sin SpeechStart");
        assert_eq!(transcribes(&b), expected, "{p:?}: con SpeechStart");
    }
}

#[test]
fn phrase_sin_speech_start_no_se_transcribe_ni_en_listening() {
    let mut h = H::new(false);
    to_listening(&mut h);
    let cmds = h.step(Event::Phrase(audio()));
    assert_eq!(cmds, vec![]);
    assert_eq!(h.phase(), P::Listening);
}

// ---- cierres implícitos de SpeechStart ----

#[test]
fn speech_discarded_cierra_la_frase_y_sigue_escuchando() {
    let mut h = H::new(false);
    to_listening(&mut h);
    h.step(Event::SpeechStart);
    assert_eq!(h.step(Event::SpeechDiscarded), vec![]);
    assert_eq!(h.phase(), P::Listening);
    assert_eq!(transcribes(&h.step(Event::Phrase(audio()))), 0);
    // Y una frase nueva sí se transcribe, dentro del mismo plazo.
    h.step(Event::SpeechStart);
    assert_eq!(transcribes(&h.step(Event::Phrase(audio()))), 1);
}

#[test]
fn un_speech_start_nuevo_sustituye_al_anterior() {
    let mut h = H::new(false);
    to_listening(&mut h);
    h.step(Event::SpeechStart);
    h.step(Event::SpeechStart);
    assert_eq!(transcribes(&h.step(Event::Phrase(audio()))), 1);
}

#[test]
fn vad_failed_vuelve_al_reposo_y_publica_que_no_oye() {
    for p in [P::Listening, P::FollowUp] {
        let mut h = H::new(true);
        reach(&mut h, p);
        h.step(Event::SpeechStart);
        let deaf = vec![
            C::SetMode(Mode::DetectorOnly),
            C::ReleaseHelpers,
            C::PublishState(P::Deaf),
            C::ResumeMedia,
        ];
        assert_eq!(h.step(Event::VadFailed), deaf, "{p:?}");
        assert_eq!(h.phase(), P::Idle);
        // No se transcribe nada de lo que llegue después.
        assert_eq!(transcribes(&h.step(Event::Phrase(audio()))), 0);
    }
}

/// Lo último que publican `cmds`, si publican algo.
fn published(cmds: &[Command]) -> Option<Phase> {
    cmds.iter().rev().find_map(|c| match c {
        C::PublishState(p) => Some(*p),
        _ => None,
    })
}

/// G2 de cierre de F4 (TD): `VadFailed` es un aviso puntual. Publica `Deaf` una vez, pero la fase
/// sigue en `Idle` porque el VAD no tiene `Recovered`. Desde la publicación siguiente, lo publicado
/// y `phase()` coinciden: «Dayana» escucha, el plazo vuelve a `Idle` sin esperar `Recovered`, y el
/// seguimiento sigue disponible.
#[test]
fn vad_failed_is_a_one_off_notice_and_the_next_publications_follow_the_phase() {
    for p in [P::Listening, P::FollowUp] {
        let mut h = H::new(false);
        reach(&mut h, p);
        assert_eq!(h.step(Event::VadFailed), deaf_rest(), "{p:?}");
        assert_eq!(h.phase(), P::Idle, "{p:?}: aviso, no estado");
        h.at(100_000);
        let cmds = h.step(Event::Wake);
        assert_eq!(published(&cmds), Some(P::Listening), "{p:?}");
        assert_eq!(h.phase(), P::Listening, "{p:?}");
        let cmds = h.at(100_000 + 8000).step(Event::Tick);
        assert_eq!(cmds, closing(), "{p:?}: reposo en Idle, sin Recovered");
        assert_eq!(published(&cmds), Some(h.phase()), "{p:?}");
        // Sin sordera puesta, el seguimiento tras una respuesta sigue existiendo.
        to_followup(&mut h);
        assert_eq!(h.phase(), P::FollowUp, "{p:?}");
    }
}

#[test]
fn vad_failed_fuera_de_la_escucha_se_ignora() {
    for p in [P::Idle, P::Transcribing, P::Thinking, P::Speaking] {
        let mut h = H::new(false);
        reach(&mut h, p);
        assert_eq!(h.step(Event::VadFailed), vec![], "{p:?}");
        assert_eq!(h.phase(), p);
    }
}

#[test]
fn deaf_y_recovered_cierran_la_escucha_en_curso() {
    for ev in [Event::Deaf, Event::Recovered] {
        let publish = if ev == Event::Deaf { P::Deaf } else { P::Idle };
        let mut h = H::new(false);
        to_listening(&mut h);
        h.step(Event::SpeechStart);
        assert_eq!(
            h.step(ev.clone()),
            vec![
                C::SetMode(Mode::DetectorOnly),
                C::ReleaseHelpers,
                C::PublishState(publish),
                C::ResumeMedia
            ],
            "{ev:?}"
        );
        assert_eq!(h.phase(), publish, "la fase dice lo mismo que se publicó");
        assert_eq!(transcribes(&h.step(Event::Phrase(audio()))), 0);
    }
}

#[test]
fn deaf_y_recovered_en_reposo_se_publican() {
    let mut h = H::new(false);
    assert_eq!(h.step(Event::Deaf), vec![C::PublishState(P::Deaf)]);
    // A4 de la G2 de cierre de F4: en reposo, la fase es la que se publica.
    assert_eq!(h.phase(), P::Deaf, "en reposo, la sordera se ve en la fase");
    assert_eq!(h.step(Event::Recovered), vec![C::PublishState(P::Idle)]);
}

/// M1 de la G2 de U11: en plena transcripción, turno o habla, `Deaf` no pisa lo que se ve (ni deja
/// recargar a media frase); lo publica el reposo al acabar.
#[test]
fn deaf_y_recovered_fuera_del_reposo_no_publican_nada() {
    for p in [P::Transcribing, P::Thinking, P::Speaking] {
        let mut h = H::new(false);
        reach(&mut h, p);
        assert_eq!(h.step(Event::Deaf), vec![], "{p:?}");
        assert_eq!(h.phase(), p, "Deaf no cambia el estado");
        assert_eq!(h.step(Event::Recovered), vec![], "{p:?}");
    }
    // Sorda mientras habla: al acabar la frase, el reposo dice `Deaf`.
    let mut h = H::new(false);
    to_speaking(&mut h);
    assert_eq!(h.step(Event::Deaf), vec![]);
    assert_eq!(h.step(Event::SpeechDone), deaf_rest());
}

// ---- errores de la cola y de la respuesta ----

#[test]
fn ocupada_se_dice_y_no_gasta_la_sesion_nueva() {
    let mut h = H::new(false);
    to_transcribing(&mut h);
    h.heard("abre el navegador");
    assert_eq!(
        h.enqueued(Err(EnqueueError::Busy)),
        vec![C::Speak(BUSY.into()), C::PublishState(P::Speaking)]
    );
    assert_eq!(h.phase(), P::Speaking);
    // Nada llegó a la cola: la primera orden que sí entre sigue abriendo sesión.
    h.step(Event::SpeechDone);
    h.step(Event::SpeechStart);
    h.step(Event::Phrase(audio()));
    let cmds = h.heard("abre el navegador");
    assert!(
        cmds.contains(&C::Enqueue {
            text: "abre el navegador".into(),
            new_session: true,
            turn: h.turn
        }),
        "{cmds:?}"
    );
}

#[test]
fn otros_fallos_de_la_cola_vuelven_al_reposo_en_silencio() {
    for e in [
        EnqueueError::Empty,
        EnqueueError::TooLong,
        EnqueueError::Closed,
    ] {
        let mut h = H::new(false);
        to_transcribing(&mut h);
        h.heard("abre el navegador");
        assert_eq!(h.enqueued(Err(e)), rest(), "{e:?}");
        assert_eq!(h.phase(), P::Idle);
    }
}

#[test]
fn respuesta_cancelada_en_thinking_no_se_dice() {
    let mut h = H::new(false);
    to_thinking(&mut h);
    let cmds = h.reply(Err(ReplyError::Cancelled));
    assert!(!speaks(&cmds), "{cmds:?}");
    assert_eq!(cmds, rest());
    assert_eq!(h.phase(), P::Idle);
}

#[test]
fn error_del_turno_se_dice_tal_cual() {
    let mut h = H::new(false);
    to_thinking(&mut h);
    assert_eq!(
        h.reply(Err(ReplyError::Other("No pude hacerlo".into()))),
        vec![
            C::Speak("No pude hacerlo".into()),
            C::PublishState(P::Speaking)
        ]
    );
    assert_eq!(h.phase(), P::Speaking);
}

#[test]
fn respuesta_en_blanco_no_se_dice() {
    let mut h = H::new(false);
    to_thinking(&mut h);
    let cmds = h.reply(Ok("  \n".into()));
    assert_eq!(cmds, rest());
    assert_eq!(h.phase(), P::Idle);
}

/// G2 del cierre de F3: si la voz no puede decir la respuesta entera, vuelve al reposo ya (sin
/// esperar los 60 s ni pasar al seguimiento), y lo que suene después empieza limpio.
#[test]
fn speech_failed_en_speaking_vuelve_al_reposo_al_momento() {
    let mut h = H::new(false);
    to_speaking(&mut h);
    h.step(Event::SentenceStarted("Listo".into()));
    assert_eq!(h.step(Event::SpeechFailed), rest());
    assert_eq!(h.phase(), P::Idle);
    // Un `SpeechDone` o `SpeechFailed` rezagado ya no hace nada.
    assert_eq!(h.step(Event::SpeechDone), vec![]);
    assert_eq!(h.step(Event::SpeechFailed), vec![]);
    assert_eq!(h.phase(), P::Idle);
}

#[test]
fn eventos_de_ejecutores_fuera_de_su_estado_se_ignoran() {
    // Rezagados de un turno ya cancelado: ni órdenes ni cambio de estado.
    for p in [P::Idle, P::Listening, P::FollowUp] {
        let mut h = H::new(false);
        reach(&mut h, p);
        for ev in [
            // Con el número actual: se ignoran por el estado, no por el número.
            heard_ev(h.turn, "abre el navegador"),
            Event::Enqueued {
                turn: h.turn,
                result: Ok(()),
            },
            Event::Reply {
                turn: h.turn,
                result: Ok("tarde".into()),
            },
            Event::SentenceStarted("hola".into()),
            Event::SpeechDone,
            Event::SpeechFailed,
        ] {
            assert_eq!(h.step(ev.clone()), vec![], "{p:?} {ev:?}");
            assert_eq!(h.phase(), p);
        }
    }
}

// ---- avisos hablados (F5-U03b, CC-07.4, D-24, P-28) ----
//
// CONTRATO de F5-U03b (para `gan-generator`):
// - `Event::Announce(String)`: un aviso de la isla que el demonio quiere decir en voz alta.
// - Fases que lo dicen: `Idle`, `Muted` y `PausedLocked`. Devuelve EXACTAMENTE `[Speak(texto)]`: ni
//   `PublishState` ni cambio de fase (la voz sigue en su fase y `phase()` no se mueve).
// - Fases que NO lo dicen (solo se ve, P-28): `Listening`, `Transcribing`, `Thinking`, `Speaking`,
//   `FollowUp` y `Deaf` (reposo sin oído, `phase() == Deaf`). Ninguna orden y ninguna otra huella.
// - «Después soltar Piper»: el bucle recuerda que lo que suena es un aviso. Su `SpeechDone` o
//   `SpeechFailed`, en esas mismas fases, da EXACTAMENTE `[ReleaseHelpers]` y borra la marca. Un
//   `SpeechDone` sin aviso previo sigue sin dar nada (ya lo cubre otra prueba).

#[test]
fn announce_is_spoken_at_rest_muted_and_paused_locked() {
    for p in [P::Idle, P::Muted, P::PausedLocked] {
        let mut h = H::new(false);
        reach(&mut h, p);
        assert_eq!(
            h.step(Event::Announce("Batería al 20 %".into())),
            vec![C::Speak("Batería al 20 %".into())],
            "{p:?}"
        );
        assert_eq!(h.phase(), p, "el aviso no cambia la fase");
    }
}

#[test]
fn announce_is_never_spoken_in_a_conversation_or_when_deaf() {
    for p in [
        P::Listening,
        P::Transcribing,
        P::Thinking,
        P::Speaking,
        P::FollowUp,
        P::Deaf,
    ] {
        let mut h = H::new(false);
        reach(&mut h, p);
        assert_eq!(h.step(Event::Announce("Aviso".into())), vec![], "{p:?}");
        assert_eq!(h.phase(), p);
        // Sin huella: un `SpeechDone` suelto no suelta nada por culpa del aviso ignorado.
        if p == P::Deaf {
            assert_eq!(h.step(Event::SpeechDone), vec![], "{p:?}");
        }
    }
}

#[test]
fn piper_is_released_when_the_announcement_ends_or_fails() {
    for end in [Event::SpeechDone, Event::SpeechFailed] {
        for p in [P::Idle, P::Muted, P::PausedLocked] {
            let mut h = H::new(false);
            reach(&mut h, p);
            h.step(Event::Announce("Aviso".into()));
            assert_eq!(
                h.step(end.clone()),
                vec![C::ReleaseHelpers],
                "{p:?} {end:?}"
            );
            assert_eq!(
                h.step(end.clone()),
                vec![],
                "la marca se borra: {p:?} {end:?}"
            );
            assert_eq!(h.phase(), p);
        }
    }
}

// Decisiones del orquestador para F5-U03b.

#[test]
fn dayana_cuts_an_announcement_and_listens_as_usual() {
    for stt_local in [false, true] {
        let mut h = H::new(stt_local);
        h.step(Event::Announce("Aviso".into()));
        let mut want = vec![C::StopSpeaking];
        if stt_local {
            want.push(C::StartHelper);
        }
        want.extend([
            C::PublishState(P::Listening),
            C::PauseMedia,
            C::Cue(Cue::Start),
            C::SetMode(Mode::Listen),
        ]);
        assert_eq!(h.step(Event::Wake), want, "stt_local={stt_local}");
        assert_eq!(h.phase(), P::Listening);
    }
}

#[test]
fn two_announcements_are_both_said_and_piper_is_released_after_the_last() {
    let mut h = H::new(false);
    assert_eq!(
        h.step(Event::Announce("uno".into())),
        vec![C::Speak("uno".into())]
    );
    assert_eq!(
        h.step(Event::Announce("dos".into())),
        vec![C::Speak("dos".into())]
    );
    assert_eq!(h.step(Event::SpeechDone), vec![], "aún suena el segundo");
    assert_eq!(h.step(Event::SpeechDone), vec![C::ReleaseHelpers]);
    assert_eq!(h.step(Event::SpeechDone), vec![]);

    // Un fallo suelta Piper ya: lo encadenado detrás no sonará ni dará más eventos.
    h.step(Event::Announce("uno".into()));
    h.step(Event::Announce("dos".into()));
    assert_eq!(h.step(Event::SpeechFailed), vec![C::ReleaseHelpers]);
    assert_eq!(h.step(Event::SpeechDone), vec![]);
    assert_eq!(h.phase(), P::Idle);
}

#[test]
fn muting_during_an_announcement_keeps_its_commands_and_muted_still_announces() {
    let mut h = H::new(false);
    h.step(Event::Announce("Aviso".into()));
    assert_eq!(
        h.step(Event::Muted(true)),
        vec![
            C::CloseMic,
            C::StopSpeaking,
            C::ReleaseHelpers,
            C::PublishState(P::Muted)
        ]
    );
    assert_eq!(h.step(Event::SpeechDone), vec![], "la marca se borró");
    assert_eq!(
        h.step(Event::Announce("Otro".into())),
        vec![C::Speak("Otro".into())]
    );
    assert_eq!(h.step(Event::SpeechDone), vec![C::ReleaseHelpers]);
    assert_eq!(h.phase(), P::Muted);
}

#[test]
fn an_own_reply_at_rest_cuts_the_announcement_and_owns_the_next_speech_done() {
    let mut h = H::new(false);
    // Silenciar en `Thinking` no cancela el turno: al volver al reposo su `Reply` sigue siendo propio.
    to_thinking(&mut h);
    h.step(Event::Muted(true));
    h.step(Event::Muted(false));
    assert_eq!(h.phase(), P::Idle);
    h.step(Event::Announce("Aviso".into()));
    assert_eq!(
        h.reply(Ok("Listo".into())),
        vec![
            C::StopSpeaking,
            C::Speak("Listo".into()),
            C::PublishState(P::Speaking),
            // Dayana habla: la música se pausa (MA-06).
            C::PauseMedia
        ]
    );
    // El `SpeechDone` es el de la respuesta: seguimiento, no el soltar del aviso.
    assert_eq!(
        h.step(Event::SpeechDone),
        vec![
            C::PublishState(P::FollowUp),
            C::Cue(Cue::Start),
            C::SetMode(Mode::Listen)
        ]
    );
}

// AR-03 (antes M1 de la G2): el aviso que nombra a Dayana suena con «la asistente», así que no hay
// eco del nombre que filtrar: «Dayana, para» lo corta y escucha, como cualquier aviso (RF-08.1).
#[test]
fn dayana_cuts_an_announcement_that_names_dayana_and_listens() {
    let mut h = H::new(false);
    h.step(Event::Announce("Dayana no pudo leer el calendario".into()));
    assert_eq!(
        h.step(Event::Wake),
        vec![
            C::StopSpeaking,
            C::PublishState(P::Listening),
            C::PauseMedia,
            C::Cue(Cue::Start),
            C::SetMode(Mode::Listen)
        ]
    );
    assert_eq!(h.phase(), P::Listening);
    // El `SpeechDone` del aviso cortado ya no suelta nada.
    assert_eq!(h.step(Event::SpeechDone), vec![]);
}

// M4 de la G2: lo que corta o suelta la habla deja el contador a 0, y un `SpeechDone` rezagado
// del aviso cortado no suelta nada de más.
#[test]
fn cancel_lock_or_a_resolved_approval_at_rest_forget_the_announcement() {
    // Cancelar por D-Bus en reposo.
    let mut h = H::new(false);
    h.step(Event::Announce("Aviso".into()));
    assert!(h.step(Event::Cancel).contains(&C::StopSpeaking));
    assert_eq!(h.step(Event::SpeechDone), vec![], "Cancel");
    assert_eq!(h.phase(), P::Idle);

    // Bloquear (AV-BLOQ): el aviso termina de decirse; su `SpeechDone` suelta Piper y el
    // siguiente rezagado ya no cuenta.
    let mut h = H::new(false);
    h.step(Event::Announce("Aviso".into()));
    let cmds = h.step(Event::Lock(LockState::Locked));
    assert!(cmds.contains(&C::CloseMic), "{cmds:?}");
    assert!(!cmds.contains(&C::StopSpeaking), "{cmds:?}");
    assert!(!cmds.contains(&C::ReleaseHelpers), "{cmds:?}");
    assert_eq!(h.phase(), P::PausedLocked);
    assert_eq!(h.step(Event::SpeechDone), vec![C::ReleaseHelpers], "Lock");
    assert_eq!(h.step(Event::SpeechDone), vec![], "Lock, rezagado");

    // Una aprobación que se resuelve en reposo suelta los ayudantes (y con ellos Piper).
    let mut h = H::new(false);
    assert_eq!(
        h.step(Event::Approval(Some(approval(1)))),
        vec![C::StartHelper]
    );
    h.step(Event::Announce("Aviso".into()));
    assert_eq!(h.step(Event::Approval(None)), vec![C::ReleaseHelpers]);
    assert_eq!(h.step(Event::SpeechDone), vec![], "aprobación");
    assert_eq!(h.phase(), P::Idle);
}

// ---- eventos del hilo de audio ----

#[test]
fn eventos_de_audio_se_mapean() {
    assert_eq!(Event::from(AudioEvent::Wake { at: 5 }), Event::Wake);
    assert_eq!(Event::from(AudioEvent::SpeechStart), Event::SpeechStart);
    assert_eq!(
        Event::from(AudioEvent::Phrase(vec![0.5, -0.5])),
        Event::Phrase(Audio(vec![0.5, -0.5]))
    );
    assert_eq!(
        Event::from(AudioEvent::SpeechDiscarded),
        Event::SpeechDiscarded
    );
    assert_eq!(Event::from(AudioEvent::VadFailed), Event::VadFailed);
    assert_eq!(Event::from(AudioEvent::Deaf { restarts: 3 }), Event::Deaf);
    // #147: «micrófono apagado o sin permiso» llega a la isla por el mismo estado que `Deaf`.
    assert_eq!(
        Event::from(AudioEvent::MicDenied { restarts: 1 }),
        Event::Deaf
    );
    assert_eq!(Event::from(AudioEvent::Recovered), Event::Recovered);
}

#[test]
fn el_debug_del_audio_no_vuelca_las_muestras() {
    // Esta no pasa por `step`: es la superficie del tipo (CC-03), y ya pasa en RED.
    let s = format!("{:?}", Event::Phrase(Audio(vec![0.123456; 4])));
    assert!(!s.contains("0.1234"), "{s}");
    assert!(s.contains('4'), "{s}");
}

// ======== G2 de U06b, ronda 1 ========

fn deaf_rest() -> Vec<Command> {
    vec![
        C::SetMode(Mode::DetectorOnly),
        C::ReleaseHelpers,
        C::PublishState(P::Deaf),
        C::ResumeMedia,
    ]
}
fn first_cancel(cmds: &[Command]) -> Option<Command> {
    cmds.iter()
        .find(|c| matches!(c, C::CancelOwn { .. } | C::CancelTurnSlot))
        .cloned()
}
/// La frase entera desde la escucha hasta la orden: devuelve las órdenes de `Heard`.
fn say(h: &mut H, t: &str) -> Vec<Command> {
    h.step(Event::SpeechStart);
    h.step(Event::Phrase(audio()));
    h.heard(t)
}
fn new_session_of(cmds: &[Command]) -> Option<bool> {
    cmds.iter().find_map(|c| match c {
        C::Enqueue { new_session, .. } => Some(*new_session),
        _ => None,
    })
}
/// Thinking sin el `Enqueued` aún: `fresh` sigue sin gastar.
fn to_thinking_unconfirmed(h: &mut H) {
    to_transcribing(h);
    h.heard("abre el navegador");
    assert_eq!(h.phase(), P::Thinking);
}

// ---- 1. número de turno ----

#[test]
fn cada_transcripcion_lleva_un_numero_nuevo_y_la_orden_el_suyo() {
    let mut h = H::new(false);
    to_transcribing(&mut h);
    assert_eq!(h.turn, 1);
    h.heard("¿estás ahí?");
    h.step(Event::SpeechDone);
    h.step(Event::SpeechStart);
    let cmds = h.step(Event::Phrase(audio()));
    assert!(
        cmds.contains(&C::Transcribe {
            audio: audio(),
            local_only: false,
            turn: 2
        }),
        "{cmds:?}"
    );
    let cmds = h.heard("abre el correo");
    assert!(
        cmds.contains(&C::Enqueue {
            text: "abre el correo".into(),
            new_session: true,
            turn: 2
        }),
        "{cmds:?}"
    );
}

// PT E: rezagados con número viejo.
#[test]
fn un_heard_viejo_no_se_toma_por_el_de_la_frase_nueva() {
    let mut h = H::new(false);
    to_transcribing(&mut h); // turno 1 en vuelo
    h.step(Event::Wake);
    h.step(Event::SpeechStart);
    h.step(Event::Phrase(audio())); // turno 2
    assert_eq!(h.step(heard_ev(1, "borra todo")), vec![]);
    assert_eq!(h.phase(), P::Transcribing);
    let cmds = h.heard("abre el correo");
    assert!(
        cmds.contains(&C::Enqueue {
            text: "abre el correo".into(),
            new_session: true,
            turn: 2
        }),
        "{cmds:?}"
    );
}

#[test]
fn un_reply_viejo_no_corta_el_turno_nuevo_ni_limpia_su_own_turn() {
    let mut h = H::new(false);
    to_thinking(&mut h); // turno 1
    h.step(Event::Wake); // CancelOwn { 1 }
    say(&mut h, "mejor el correo"); // turno 2
    assert_eq!(h.phase(), P::Thinking);
    for ev in [
        Event::Reply {
            turn: 1,
            result: Err(ReplyError::Cancelled),
        },
        Event::Enqueued {
            turn: 1,
            result: Err(EnqueueError::Busy),
        },
        Event::Enqueued {
            turn: 1,
            result: Ok(()),
        },
        heard_ev(1, "para"),
    ] {
        assert_eq!(h.step(ev.clone()), vec![], "{ev:?}");
        assert_eq!(h.phase(), P::Thinking, "{ev:?}");
    }
    // La petición viva sigue siendo la 2.
    assert_eq!(
        first_cancel(&h.step(Event::Wake)),
        Some(C::CancelOwn { turn: 2 })
    );
}

#[test]
fn rezagados_en_speaking_no_hacen_nada() {
    let mut h = H::new(false);
    to_thinking(&mut h);
    h.step(Event::Wake);
    say(&mut h, "¿estás ahí?"); // turno 2, Speaking
    assert_eq!(h.phase(), P::Speaking);
    for ev in [
        Event::Reply {
            turn: 1,
            result: Ok("tarde".into()),
        },
        Event::Reply {
            turn: 1,
            result: Err(ReplyError::Other("fallo viejo".into())),
        },
        Event::Enqueued {
            turn: 1,
            result: Err(EnqueueError::Busy),
        },
        heard_ev(1, "abre el navegador"),
    ] {
        assert_eq!(h.step(ev.clone()), vec![], "{ev:?}");
        assert_eq!(h.phase(), P::Speaking, "{ev:?}");
    }
}

// PT B: `own_turn` tras fallos al encolar, «¿estás ahí?» y silenciar.
#[test]
fn para_tras_busy_o_fallo_al_encolar_cancela_el_hueco() {
    let mut h = H::new(false);
    to_thinking_unconfirmed(&mut h);
    h.enqueued(Err(EnqueueError::Busy));
    h.step(Event::SpeechDone);
    assert_eq!(first_cancel(&say(&mut h, "para")), Some(C::CancelTurnSlot));

    let mut h = H::new(false);
    to_thinking_unconfirmed(&mut h);
    h.enqueued(Err(EnqueueError::Closed));
    h.step(Event::Wake);
    assert_eq!(first_cancel(&say(&mut h, "para")), Some(C::CancelTurnSlot));
}

#[test]
fn para_tras_estas_ahi_cancela_el_hueco() {
    let mut h = H::new(false);
    to_transcribing(&mut h);
    h.heard("¿estás ahí?");
    h.step(Event::SpeechDone);
    assert_eq!(first_cancel(&say(&mut h, "para")), Some(C::CancelTurnSlot));
}

#[test]
fn para_tras_silenciar_en_thinking_cancela_la_peticion_propia() {
    let mut h = H::new(false);
    to_thinking(&mut h);
    h.step(Event::Muted(true));
    h.step(Event::Muted(false));
    h.step(Event::Wake);
    assert_eq!(
        first_cancel(&say(&mut h, "para")),
        Some(C::CancelOwn { turn: 1 })
    );
}

#[test]
fn cancel_por_dbus_tras_interrumpir_cancela_la_peticion_aun_viva() {
    let mut h = H::new(false);
    to_thinking(&mut h);
    h.step(Event::Wake); // el Reply aún no ha llegado
    let mut want = vec![C::StopSpeaking, C::CancelOwn { turn: 1 }];
    want.extend(closing());
    assert_eq!(h.step(Event::Cancel), want);
}

// PT C: sesiones.
#[test]
fn para_y_la_orden_siguiente_abren_sesion_nueva() {
    let mut h = H::new(false);
    to_followup(&mut h);
    say(&mut h, "para");
    h.step(Event::Wake);
    assert_eq!(new_session_of(&say(&mut h, "abre el correo")), Some(true));
}

#[test]
fn busy_a_mitad_de_conversacion_conserva_la_sesion() {
    let mut h = H::new(false);
    to_followup(&mut h);
    assert_eq!(new_session_of(&say(&mut h, "y el correo")), Some(false));
    h.enqueued(Err(EnqueueError::Busy));
    h.step(Event::SpeechDone);
    assert_eq!(new_session_of(&say(&mut h, "y el correo")), Some(false));
}

#[test]
fn estas_ahi_no_toca_fresh() {
    for (warm, want) in [(false, true), (true, false)] {
        let mut h = H::new(false);
        if warm {
            to_followup(&mut h);
        } else {
            to_listening(&mut h);
        }
        say(&mut h, "¿estás ahí?");
        h.step(Event::SpeechDone);
        assert_eq!(
            new_session_of(&say(&mut h, "abre el correo")),
            Some(want),
            "warm={warm}"
        );
    }
}

// PT D: un `Enqueued(Ok)` tardío gasta `fresh` aunque llegue fuera de su estado y con otro número.
#[test]
fn un_enqueued_ok_tardio_tras_interrumpir_gasta_la_sesion_nueva() {
    let mut h = H::new(false);
    to_thinking_unconfirmed(&mut h); // turno 1, la sesión aún no consta
    h.step(Event::Wake);
    assert_eq!(
        h.step(Event::Enqueued {
            turn: 1,
            result: Ok(())
        }),
        vec![]
    );
    assert_eq!(new_session_of(&say(&mut h, "mejor esto")), Some(false));
}

// ---- 2. plazos de seguridad ----

#[test]
fn transcribing_vence_a_85_s() {
    let mut h = H::new(false);
    h.at(1000);
    to_transcribing(&mut h);
    assert_eq!(h.at(1000 + 84_999).step(Event::Tick), vec![]);
    assert_eq!(h.phase(), P::Transcribing);
    assert_eq!(h.at(1000 + 85_000).step(Event::Tick), rest());
    assert_eq!(h.phase(), P::Idle);
    // La transcripción que llega tarde ya no hace nada.
    assert_eq!(h.heard("abre el navegador"), vec![]);
}

#[test]
fn speaking_vence_a_60_s_desde_speak() {
    let mut h = H::new(false);
    to_thinking(&mut h);
    h.at(1000).reply(Ok("Listo".into()));
    assert_eq!(h.at(1000 + 59_999).step(Event::Tick), vec![]);
    assert_eq!(h.phase(), P::Speaking);
    let mut want = vec![C::StopSpeaking];
    want.extend(rest());
    assert_eq!(h.at(1000 + 60_000).step(Event::Tick), want);
    assert_eq!(h.phase(), P::Idle);
    assert_eq!(h.step(Event::SpeechDone), vec![]);
}

#[test]
fn speaking_rearma_el_plazo_con_cada_frase() {
    let mut h = H::new(false);
    to_speaking(&mut h); // Speak en 0
    h.at(30_000)
        .step(Event::SentenceStarted("Segunda frase".into()));
    assert_eq!(h.at(60_000).step(Event::Tick), vec![]);
    assert_eq!(h.at(30_000 + 59_999).step(Event::Tick), vec![]);
    assert_eq!(h.phase(), P::Speaking);
    let cmds = h.at(30_000 + 60_000).step(Event::Tick);
    assert_eq!(cmds.first(), Some(&C::StopSpeaking), "{cmds:?}");
    assert_eq!(h.phase(), P::Idle);
}

#[test]
fn wake_en_transcribing_suena_y_vuelve_a_escuchar_8_s() {
    let mut h = H::new(true);
    to_transcribing(&mut h);
    assert_eq!(
        h.at(2000).step(Event::Wake),
        vec![
            C::PublishState(P::Listening),
            C::Cue(Cue::Start),
            C::SetMode(Mode::Listen)
        ]
    );
    assert_eq!(h.phase(), P::Listening);
    // Lo transcrito antes del «Dayana» llega después y se descarta.
    assert_eq!(h.heard("borra todo"), vec![]);
    assert_eq!(h.phase(), P::Listening);
    assert_eq!(h.at(2000 + 7999).step(Event::Tick), vec![]);
    assert_eq!(h.at(2000 + 8000).step(Event::Tick), closing());
}

// ---- 3. tope de escucha ----

#[test]
fn el_ruido_periodico_no_alarga_la_escucha_mas_de_60_s() {
    let mut h = H::new(false);
    to_listening(&mut h); // en 0
    for i in 1..=11u64 {
        h.at(i * 5000).step(Event::SpeechStart);
        h.at(i * 5000 + 1000).step(Event::SpeechDiscarded);
        assert_eq!(h.step(Event::Tick), vec![], "ruido {i}");
    }
    // El último descarte (56 s) armaría 64 s; el tope lo deja en 60 s.
    assert_eq!(h.at(59_999).step(Event::Tick), vec![]);
    assert_eq!(h.phase(), P::Listening);
    assert_eq!(h.at(60_000).step(Event::Tick), closing());
}

#[test]
fn una_frase_empezada_conserva_sus_35_s_pasado_el_tope() {
    let mut h = H::new(false);
    to_listening(&mut h);
    h.at(50_000).step(Event::SpeechStart);
    assert_eq!(h.at(60_000).step(Event::Tick), vec![]);
    assert_eq!(h.at(50_000 + 34_999).step(Event::Tick), vec![]);
    assert_eq!(transcribes(&h.step(Event::Phrase(audio()))), 1);
}

#[test]
fn un_descarte_pasado_el_tope_cierra_en_el_siguiente_tick() {
    let mut h = H::new(false);
    to_listening(&mut h);
    h.at(58_000).step(Event::SpeechStart);
    h.at(62_000).step(Event::SpeechDiscarded);
    assert_eq!(h.step(Event::Tick), closing());
}

#[test]
fn el_tope_cuenta_desde_que_se_entra_a_escuchar_en_el_seguimiento() {
    let mut h = H::new(false);
    to_followup(&mut h); // SpeechDone en 0
    h.at(7000).step(Event::SpeechStart); // tope: 67 s
    h.at(9000).step(Event::SpeechDiscarded);
    for t in (10_000..=60_000).step_by(5000) {
        h.at(t).step(Event::SpeechStart);
        h.at(t + 1000).step(Event::SpeechDiscarded);
    }
    assert_eq!(h.at(66_999).step(Event::Tick), vec![]);
    assert_eq!(h.at(67_000).step(Event::Tick), closing());
}

// ---- 5. registro sin texto ----

#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl io::Write for Log {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().expect("mutex").extend_from_slice(buf);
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

impl Log {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().expect("mutex")).into_owned()
    }
}

/// Registro de esta prueba (hilo actual). El segundo despachador fijo evita la caché de interés
/// de tracing-core entre pruebas en paralelo (véase `tests/voice_stt.rs`).
fn capture() -> (Log, tracing::subscriber::DefaultGuard) {
    static OTHER: std::sync::OnceLock<tracing::Dispatch> = std::sync::OnceLock::new();
    OTHER.get_or_init(|| tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default()));
    let log = Log::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(log.clone())
        .with_ansi(false)
        .with_max_level(tracing::Level::DEBUG)
        .finish();
    (log, tracing::subscriber::set_default(subscriber))
}

#[test]
fn el_comodin_y_los_rezagados_registran_solo_el_nombre_del_evento() {
    let (log, _guard) = capture();
    let mut h = H::new(false);
    h.step(Event::SentenceStarted("frase secreta uno".into()));
    h.step(Event::Reply {
        turn: 7,
        result: Ok("respuesta secreta dos".into()),
    });
    let text = log.text();
    assert!(text.contains("DEBUG"), "{text}");
    assert!(text.contains("SentenceStarted"), "{text}");
    assert!(text.contains("Reply"), "{text}");
    assert!(!text.contains("secreta"), "{text}");
}

/// M8 (a): un texto que no es una orden vuelve a reposo y lo deja en el registro, con su LONGITUD
/// en caracteres (formato acordado: `<n> caracteres`) y nunca el texto (privacidad).
#[test]
fn un_texto_que_no_es_orden_vuelve_a_reposo_y_registra_solo_su_longitud() {
    let (log, _guard) = capture();
    let mut h = H::new(false);
    to_transcribing(&mut h);
    let cmds = h.heard("Dayana, gracias"); // 15 caracteres
    assert_eq!(cmds, rest());
    assert_eq!(h.phase(), P::Idle);
    let text = log.text();
    assert!(
        text.lines().any(|l| l.contains(" INFO ")
            && l.contains("voz: texto oído que no es una orden (15 caracteres)")),
        "{text}"
    );
    assert!(!text.contains("gracias"), "{text}");
}

/// M8 (SF A): el plazo que vence en la escucha o en el seguimiento deja una línea `INFO` con el
/// estado y el plazo antes de volver a reposo.
#[test]
fn un_plazo_vencido_en_la_escucha_o_el_seguimiento_deja_una_linea_info() {
    type Reach = fn(&mut H);
    let cases: [(Reach, u64, &str); 3] = [
        (
            to_listening,
            8_000,
            "voz: no se oyó una orden tras «Dayana» en 8 s",
        ),
        (
            |h| {
                to_listening(h);
                h.step(Event::SpeechStart);
            },
            35_000,
            "voz: la frase no se cerró en 35 s",
        ),
        (
            to_followup,
            8_000,
            "voz: no se oyó nada en el seguimiento en 8 s",
        ),
    ];
    for (reach, ms, line) in cases {
        let (log, _guard) = capture();
        let mut h = H::new(false);
        reach(&mut h);
        assert_eq!(h.at(ms).step(Event::Tick), closing(), "{line}");
        let text = log.text();
        assert!(
            text.lines()
                .any(|l| l.contains(" INFO ") && l.contains(line)),
            "{line}: {text}"
        );
    }
}

/// PT BAJO del cierre de F5 (G3): las frases de un aviso dicho en reposo no son eventos «fuera de su
/// estado».
#[test]
fn las_frases_de_un_aviso_en_reposo_no_dejan_el_aviso_de_fuera_de_su_estado() {
    let (log, _guard) = capture();
    let mut h = H::new(false);
    assert_eq!(
        h.step(Event::Announce("Batería al 20 %".into())),
        vec![C::Speak("Batería al 20 %".into())]
    );
    assert!(
        h.step(Event::SentenceStarted("Batería al 20 %".into()))
            .is_empty()
    );
    assert_eq!(h.step(Event::SpeechDone), vec![C::ReleaseHelpers]);
    let text = log.text();
    assert!(!text.contains("fuera de su estado"), "{text}");
    assert_eq!(h.phase(), P::Idle);

    // PT BAJO: silenciada y en la pausa por bloqueo, tampoco.
    for p in [P::Muted, P::PausedLocked] {
        let (log, _guard) = capture();
        let mut h = H::new(false);
        reach(&mut h, p);
        h.step(Event::Announce("Batería al 20 %".into()));
        assert!(
            h.step(Event::SentenceStarted("Batería al 20 %".into()))
                .is_empty()
        );
        h.step(Event::SpeechDone);
        let text = log.text();
        assert!(!text.contains("fuera de su estado"), "{p:?}: {text}");
        assert_eq!(h.phase(), p);
    }
}

/// TD M3 del cierre de F5: si Meet tiene el Whisper local, la orden de voz no se pierde en silencio.
#[test]
fn con_el_whisper_local_ocupado_por_meet_la_voz_lo_dice() {
    let mut h = H::new(true);
    to_transcribing(&mut h);
    let cmds = h.heard_r(Err(SttError::Busy));
    assert!(
        cmds.contains(&C::Speak(MEET_WHISPER_BUSY.into())),
        "{cmds:?}"
    );
    assert!(!enqueues(&cmds));
    assert_eq!(h.phase(), P::Speaking);
}

/// AR-06: si la transcripción falla o vence el plazo, la voz lo dice (frase corta y fija).
#[test]
fn un_fallo_de_transcripcion_lo_dice_la_voz_en_vez_de_callar() {
    for e in [SttError::Timeout, SttError::Helper("murió".into())] {
        let mut h = H::new(true);
        to_transcribing(&mut h);
        let cmds = h.heard_r(Err(e.clone()));
        assert!(
            cmds.contains(&C::Speak(STT_FAILED.into())),
            "{e:?}: {cmds:?}"
        );
        assert!(!enqueues(&cmds), "{e:?}");
        assert_eq!(h.phase(), P::Speaking, "{e:?}");
    }
}

/// G2 de AR-06 (D-6): con la pantalla ya bloqueada, el fallo no se dice ni reabre el micrófono.
#[test]
fn un_fallo_de_transcripcion_con_la_pantalla_bloqueada_no_habla() {
    let mut h = H::new(true);
    to_transcribing(&mut h);
    lock(&mut h, Locked);
    let cmds = h.heard_r(Err(SttError::Timeout));
    assert!(
        !speaks(&cmds) && !enqueues(&cmds) && !opens_mic(&cmds) && !listens(&cmds),
        "{cmds:?}"
    );
    assert_eq!(h.phase(), P::PausedLocked);
    assert!(!h.all.contains(&C::Speak(STT_FAILED.into())));
}

/// G2 de AR-06: con Meet en marcha el fallo se dice y la voz vuelve a reposo sin encolar nada.
#[test]
fn un_fallo_de_transcripcion_con_meet_lo_dice_y_vuelve_a_reposo() {
    let mut h = H::new(true);
    to_transcribing(&mut h);
    h.step(Event::Meet(true));
    let cmds = h.heard_r(Err(SttError::Timeout));
    assert!(cmds.contains(&C::Speak(STT_FAILED.into())), "{cmds:?}");
    assert_eq!(h.phase(), P::Speaking);
    h.step(Event::SpeechDone);
    // El seguimiento vence sin frase: reposo.
    h.at(600_000).step(Event::Tick);
    assert_eq!(h.phase(), P::Idle);
    assert!(!enqueues(&h.all), "{:?}", h.all);
}

/// W-13a (ADR-73): sin memoria para el Whisper local, la voz lo dice (y no el «no te pude entender»,
/// que mandaría a repetir). No encola nada, también con Meet en marcha.
#[test]
fn sin_memoria_para_el_whisper_la_voz_lo_dice_y_no_encola_nada() {
    for meet in [false, true] {
        let mut h = H::new(true);
        to_transcribing(&mut h);
        if meet {
            h.step(Event::Meet(true));
        }
        let cmds = h.heard_r(Err(SttError::NoMemory));
        assert!(
            cmds.contains(&C::Speak(NO_MEMORY.into())),
            "meet {meet}: {cmds:?}"
        );
        // #139: la isla también lo enseña (la transcripción se borra al volver a reposo).
        assert!(
            cmds.contains(&C::PublishTranscript(NO_MEMORY.into())),
            "meet {meet}: {cmds:?}"
        );
        assert!(
            !cmds.contains(&C::Speak(STT_FAILED.into())),
            "meet {meet}: {cmds:?}"
        );
        assert!(!enqueues(&cmds), "meet {meet}: {cmds:?}");
        assert_eq!(h.phase(), P::Speaking, "meet {meet}");
    }
}

/// Como con cualquier fallo de transcripción (D-6): con la pantalla bloqueada no se dice nada.
#[test]
fn sin_memoria_con_la_pantalla_bloqueada_no_habla() {
    let mut h = H::new(true);
    to_transcribing(&mut h);
    lock(&mut h, Locked);
    let cmds = h.heard_r(Err(SttError::NoMemory));
    assert!(
        !speaks(&cmds) && !enqueues(&cmds) && !opens_mic(&cmds),
        "{cmds:?}"
    );
    assert!(!h.all.contains(&C::Speak(NO_MEMORY.into())));
}

#[test]
fn la_frase_de_falta_de_memoria_es_corta_no_dice_dayana_y_dice_lo_pactado() {
    assert!(!NO_MEMORY.to_lowercase().contains("dayana"), "{NO_MEMORY}");
    assert!(
        !NO_MEMORY.is_empty() && NO_MEMORY.chars().count() <= 60,
        "{NO_MEMORY}"
    );
    assert!(
        NO_MEMORY
            .to_lowercase()
            .contains("no hay memoria para entenderte ahora"),
        "{NO_MEMORY}"
    );
}

#[test]
fn la_frase_de_fallo_de_stt_es_corta_y_no_dice_dayana() {
    // Si dijera «Dayana», el detector de activación se oiría a sí mismo.
    assert!(
        !STT_FAILED.to_lowercase().contains("dayana"),
        "{STT_FAILED}"
    );
    assert!(
        !STT_FAILED.is_empty() && STT_FAILED.chars().count() <= 60,
        "{STT_FAILED}"
    );
}

#[test]
fn la_frase_de_fallo_de_proveedores_es_corta_y_no_dice_dayana() {
    assert!(
        !NO_PROVIDERS.to_lowercase().contains("dayana"),
        "{NO_PROVIDERS}"
    );
    assert!(
        !NO_PROVIDERS.is_empty() && NO_PROVIDERS.chars().count() <= 80,
        "{NO_PROVIDERS}"
    );
}

#[test]
fn stt_empty_va_a_info_y_los_demas_errores_a_warn() {
    let (log, _guard) = capture();
    let mut h = H::new(false);
    to_transcribing(&mut h);
    h.heard_r(Err(SttError::Empty));
    let text = log.text();
    // M8 (SF B): a `INFO`, para que se vea sin `debug`; nunca un aviso.
    assert!(
        text.lines().any(|l| l.contains(" INFO ")
            && l.contains("voz: la transcripción salió vacía; vuelve a reposo")),
        "{text}"
    );
    assert!(!text.contains("WARN"), "{text}");

    let (log, _guard) = capture();
    let mut h = H::new(false);
    to_transcribing(&mut h);
    h.heard_r(Err(SttError::Timeout));
    assert!(log.text().contains("WARN"), "{}", log.text());
}

#[test]
fn una_respuesta_en_blanco_deja_un_warn_sin_texto() {
    let (log, _guard) = capture();
    let mut h = H::new(false);
    to_thinking(&mut h);
    assert_eq!(h.reply(Err(ReplyError::Other(" \t ".into()))), rest());
    assert!(log.text().contains("WARN"), "{}", log.text());
}

#[test]
fn el_texto_dictado_no_llega_al_registro() {
    let (log, _guard) = capture();
    let mut h = H::new(false);
    to_transcribing(&mut h);
    h.heard("abre la carpeta privadísima");
    h.reply(Ok("abrí la carpeta privadísima".into()));
    h.step(Event::SentenceStarted("abrí la carpeta privadísima".into()));
    h.at(70_000).step(Event::Tick); // vence el plazo de la habla: warn!
    assert!(log.text().contains("WARN"), "{}", log.text());
    assert!(!log.text().contains("privad"), "{}", log.text());
}

// ---- 6. la voz sorda ----

#[test]
fn con_la_voz_sorda_no_hay_seguimiento_y_el_reposo_publica_deaf() {
    for p in [P::Thinking, P::Speaking] {
        let mut h = H::new(false);
        reach(&mut h, p);
        h.step(Event::Deaf);
        if p == P::Thinking {
            h.reply(Ok("Listo".into()));
        }
        assert_eq!(h.step(Event::SpeechDone), deaf_rest(), "{p:?}");
        assert_eq!(h.phase(), P::Deaf);
    }
}

#[test]
fn con_la_voz_sorda_cualquier_reposo_publica_deaf() {
    let mut h = H::new(false);
    to_transcribing(&mut h);
    h.step(Event::Deaf);
    assert_eq!(h.heard("Gracias."), deaf_rest());
}

/// A1 de la G2 de U11: cerrar el micrófono olvida la sordera. El hilo nuevo nace con el vigilante a
/// cero y nunca daría `Recovered`; si sigue sin oír, vuelve a avisar `Deaf`.
#[test]
fn cerrar_el_microfono_olvida_la_voz_sorda() {
    let reopened = vec![
        C::OpenMic,
        C::SetMode(Mode::DetectorOnly),
        C::PublishState(P::Idle),
    ];
    // Silenciar y quitar el silencio.
    let mut h = H::new(false);
    h.step(Event::Deaf);
    h.step(Event::Muted(true));
    assert_eq!(h.step(Event::Muted(false)), reopened);
    assert_eq!(
        h.step(Event::Deaf),
        vec![C::PublishState(P::Deaf)],
        "vuelve a avisar"
    );
    // Bloquear y desbloquear.
    let mut h = H::new(false);
    h.step(Event::Deaf);
    lock(&mut h, Locked);
    assert_eq!(h.phase(), P::PausedLocked);
    assert_eq!(lock(&mut h, Unlocked), reopened);
    // Bloquear en pleno turno: al acabar, el reposo bloqueado; al desbloquear, sin `Deaf`.
    let mut h = H::new(false);
    to_speaking(&mut h);
    h.step(Event::Deaf);
    lock(&mut h, Locked);
    h.step(Event::SpeechDone);
    assert_eq!(h.phase(), P::PausedLocked);
    assert_eq!(lock(&mut h, Unlocked), reopened);
}

#[test]
fn recovered_limpia_la_voz_sorda() {
    let mut h = H::new(false);
    to_speaking(&mut h);
    h.step(Event::Deaf);
    h.step(Event::Recovered);
    assert_eq!(
        h.step(Event::SpeechDone),
        vec![
            C::PublishState(P::FollowUp),
            C::Cue(Cue::Start),
            C::SetMode(Mode::Listen)
        ]
    );
}

// PT A: sin `SpeechStart` delante, en la escucha y en el seguimiento.
#[test]
fn vad_failed_deaf_y_recovered_sin_frase_abierta() {
    for p in [P::Listening, P::FollowUp] {
        for ev in [Event::VadFailed, Event::Deaf, Event::Recovered] {
            let mut h = H::new(false);
            reach(&mut h, p);
            let want = if ev == Event::Recovered {
                rest()
            } else {
                deaf_rest()
            };
            assert_eq!(h.step(ev.clone()), want, "{p:?} {ev:?}");
            // `VadFailed` avisa una vez y no deja la sordera puesta: solo `Deaf` la deja.
            let phase = if ev == Event::Deaf { P::Deaf } else { P::Idle };
            assert_eq!(h.phase(), phase, "{p:?} {ev:?}");
        }
    }
}

// PT F: `SpeechDiscarded` sin frase abierta.
#[test]
fn speech_discarded_sin_frase_abierta_no_hace_nada() {
    for p in ALL {
        let mut h = H::new(false);
        reach(&mut h, p);
        assert_eq!(h.at(5000).step(Event::SpeechDiscarded), vec![], "{p:?}");
        assert_eq!(h.phase(), p, "{p:?}");
    }
    // Tampoco rearma el plazo de la escucha.
    let mut h = H::new(false);
    to_listening(&mut h);
    h.at(5000).step(Event::SpeechDiscarded);
    assert_eq!(h.at(8000).step(Event::Tick), closing());
}

// ---- 7. «Dayana» desde `Speak` ----

/// AR-03: una respuesta que nombra a Dayana se corta ya antes de su primera frase (RF-08.1).
#[test]
fn un_wake_corta_antes_de_la_primera_frase_aunque_la_respuesta_nombre_a_dayana() {
    let mut h = H::new(false);
    to_thinking(&mut h);
    h.reply(Ok("Hola. Soy Dayana, dime".into()));
    assert_eq!(h.step(Event::Wake).first(), Some(&C::StopSpeaking));
    assert_eq!(h.phase(), P::Listening);
}

// Decisión del orquestador: el reposo es una conversación nueva; un `Enqueued(Ok)` de antes no
// gasta su `new_session`.
fn late_ok_then_order(h: &mut H) -> Option<bool> {
    h.step(Event::Enqueued {
        turn: 1,
        result: Ok(()),
    });
    if h.phase() == P::Idle {
        h.step(Event::Wake);
    }
    new_session_of(&say(h, "abre el correo"))
}

#[test]
fn un_enqueued_ok_tardio_tras_para_o_cancel_no_gasta_la_sesion_nueva() {
    for by_voice in [false, true] {
        let mut h = H::new(false);
        to_thinking_unconfirmed(&mut h); // turno 1
        if by_voice {
            h.step(Event::Wake);
            say(&mut h, "para");
        } else {
            h.step(Event::Cancel);
        }
        assert_eq!(h.phase(), P::Idle);
        assert_eq!(late_ok_then_order(&mut h), Some(true), "voz={by_voice}");
    }
}

#[test]
fn un_enqueued_ok_tardio_tras_wake_desde_el_reposo_no_gasta_la_sesion_nueva() {
    for by_voice in [false, true] {
        let mut h = H::new(false);
        to_thinking_unconfirmed(&mut h); // turno 1
        if by_voice {
            h.step(Event::Wake);
            say(&mut h, "para");
        } else {
            h.step(Event::Cancel);
        }
        h.step(Event::Wake); // nueva escucha antes de que llegue el tardío
        assert_eq!(h.phase(), P::Listening);
        assert_eq!(late_ok_then_order(&mut h), Some(true), "voz={by_voice}");
    }
}

#[test]
fn un_enqueued_ok_tardio_tras_quitar_el_silencio_no_gasta_la_sesion_nueva() {
    let mut h = H::new(false);
    to_thinking_unconfirmed(&mut h); // turno 1
    h.step(Event::Muted(true));
    h.step(Event::Muted(false));
    assert_eq!(late_ok_then_order(&mut h), Some(true));
}

// ======== F3-U08: pausa con la pantalla bloqueada (D-6, ADR-25) ========
//
// Decisiones que fijan estas pruebas:
// - Bloquear cierra el micrófono (`CloseMic`; `SetMode(Stop)` no existe) y suelta los ayudantes.
//   Un turno en `Thinking` o `Speaking` NO se cancela: acaba, se dice y después `PausedLocked`.
// - Solo `Unlocked` reabre el micrófono y vuelve al reposo; `Unknown` no (G2 de U08, ronda 1) y
//   con `Muted` tampoco.
// - En `PausedLocked` no entra nada: ni «Dayana», ni audio, ni plazos, ni aprobaciones.

use LockState::{Locked, Unknown, Unlocked};

fn locked_rest() -> Vec<Command> {
    vec![
        C::CloseMic,
        C::ReleaseHelpers,
        C::PublishState(P::PausedLocked),
    ]
}
fn unlocked_rest() -> Vec<Command> {
    vec![
        C::OpenMic,
        C::SetMode(Mode::DetectorOnly),
        C::PublishState(P::Idle),
    ]
}
fn lock(h: &mut H, l: LockState) -> Vec<Command> {
    h.step(Event::Lock(l))
}
fn opens_mic(cmds: &[Command]) -> bool {
    cmds.contains(&C::OpenMic)
}
fn listens(cmds: &[Command]) -> bool {
    cmds.contains(&C::SetMode(Mode::Listen))
}
fn answers_any(cmds: &[Command]) -> bool {
    cmds.iter().any(|c| matches!(c, C::Answer { .. }))
}
fn approval(n: u64) -> VoiceApproval {
    VoiceApproval {
        id: ApprovalId::new(n).expect("id no nulo"),
        kind: ApprovalKind::Normal,
        title: "Mover un archivo".into(),
        action_line: "De /tmp/a a /tmp/b".into(),
        voice_ok: true,
    }
}

#[test]
fn bloquear_en_reposo_cierra_el_microfono_y_pausa() {
    let mut h = H::new(false);
    assert_eq!(lock(&mut h, Locked), locked_rest());
    assert_eq!(h.phase(), P::PausedLocked);
}

#[test]
fn desbloquear_reabre_el_microfono_y_vuelve_al_reposo() {
    let mut h = H::new(false);
    lock(&mut h, Locked);
    assert_eq!(lock(&mut h, Unlocked), unlocked_rest());
    assert_eq!(h.phase(), P::Idle);
    // Y la voz vuelve a atender: «Dayana» escucha.
    h.step(Event::Wake);
    assert_eq!(h.phase(), P::Listening);
}

#[test]
fn bloquear_dos_veces_no_repite_ordenes() {
    let mut h = H::new(false);
    lock(&mut h, Locked);
    assert_eq!(lock(&mut h, Locked), vec![]);
    assert_eq!(h.phase(), P::PausedLocked);
}

#[test]
fn desbloquear_sin_pausa_no_hace_nada() {
    for p in [P::Idle, P::Thinking, P::Speaking] {
        let mut h = H::new(false);
        reach(&mut h, p);
        let cmds = lock(&mut h, Unlocked);
        assert!(!opens_mic(&cmds), "{p:?}: el micrófono nunca se cerró");
        assert_eq!(h.phase(), p);
    }
}

#[test]
fn bloquear_en_la_escucha_termina_sin_enviar_nada_al_modelo() {
    for p in [P::Listening, P::Transcribing, P::FollowUp] {
        let mut h = H::new(false);
        reach(&mut h, p);
        let cmds = lock(&mut h, Locked);
        assert!(cmds.contains(&C::CloseMic), "{p:?}");
        assert!(cmds.contains(&C::ReleaseHelpers), "{p:?}");
        assert!(cmds.contains(&C::PublishState(P::PausedLocked)), "{p:?}");
        assert!(!enqueues(&cmds) && !cancels(&cmds), "{p:?}");
        assert_eq!(h.phase(), P::PausedLocked, "{p:?}");
        // Lo que llegue rezagado (la transcripción en vuelo, una frase) no se encola ni se oye.
        let late = h.heard("abre el navegador");
        h.step(Event::SpeechStart);
        let phrase = h.step(Event::Phrase(audio()));
        for c in [&late, &phrase] {
            assert!(!enqueues(c) && transcribes(c) == 0 && !speaks(c), "{p:?}");
        }
        assert_eq!(h.phase(), P::PausedLocked, "{p:?}");
    }
}

#[test]
fn bloquear_en_thinking_no_cancela_y_se_dice_la_respuesta_antes_de_pausar() {
    let mut h = H::new(false);
    to_thinking(&mut h);
    let cmds = lock(&mut h, Locked);
    assert!(cmds.contains(&C::CloseMic));
    assert!(!cancels(&cmds), "el turno («bloquea la pantalla») sigue");
    assert!(!cmds.contains(&C::StopSpeaking) && !cmds.contains(&C::ReleaseHelpers));
    assert_eq!(h.phase(), P::Thinking);
    let said = h.reply(Ok("Pantalla bloqueada".into()));
    assert!(said.contains(&C::Speak("Pantalla bloqueada".into())));
    assert!(!cancels(&said));
    assert_eq!(h.phase(), P::Speaking);
    let done = h.step(Event::SpeechDone);
    assert!(done.contains(&C::ReleaseHelpers));
    assert!(done.contains(&C::PublishState(P::PausedLocked)));
    assert!(!listens(&done) && !opens_mic(&done), "no hay seguimiento");
    assert_eq!(h.phase(), P::PausedLocked);
}

#[test]
fn bloquear_mientras_habla_deja_acabar_y_no_hay_seguimiento() {
    let mut h = H::new(false);
    to_speaking(&mut h);
    let cmds = lock(&mut h, Locked);
    assert!(!cmds.contains(&C::StopSpeaking) && !cancels(&cmds));
    assert_eq!(h.phase(), P::Speaking);
    let done = h.step(Event::SpeechDone);
    assert!(!listens(&done));
    assert_eq!(h.phase(), P::PausedLocked);
}

#[test]
fn un_turno_bloqueado_que_acaba_sin_respuesta_tambien_pausa() {
    for result in [Err(ReplyError::Cancelled), Ok("  ".into())] {
        let mut h = H::new(false);
        to_thinking(&mut h);
        lock(&mut h, Locked);
        let cmds = h.reply(result);
        assert!(!speaks(&cmds));
        assert!(cmds.contains(&C::PublishState(P::PausedLocked)));
        assert!(!opens_mic(&cmds));
        assert_eq!(h.phase(), P::PausedLocked);
    }
}

#[test]
fn cancel_con_la_pantalla_bloqueada_cancela_y_acaba_en_pausa() {
    let mut h = H::new(false);
    to_thinking(&mut h);
    lock(&mut h, Locked);
    let cmds = h.step(Event::Cancel);
    // El turno es de la voz: se cancela el suyo (el hueco lo cancela el `Cancel` de D-Bus).
    assert!(cmds.contains(&C::CancelOwn { turn: h.turn }), "{cmds:?}");
    assert!(cmds.contains(&C::PublishState(P::PausedLocked)), "{cmds:?}");
    assert!(!opens_mic(&cmds) && !listens(&cmds));
    assert_eq!(h.phase(), P::PausedLocked);
}

#[test]
fn desbloquear_antes_de_que_acabe_el_turno_reabre_el_microfono() {
    let mut h = H::new(false);
    to_thinking(&mut h);
    lock(&mut h, Locked);
    let cmds = lock(&mut h, Unlocked);
    assert!(opens_mic(&cmds));
    assert!(!cancels(&cmds));
    assert_eq!(h.phase(), P::Thinking);
    // Ya no se pausa al acabar: sigue la conversación.
    h.reply(Ok("Listo".into()));
    h.step(Event::SpeechDone);
    assert_eq!(h.phase(), P::FollowUp);
}

#[test]
fn en_pausa_no_entra_nada() {
    let mut h = H::new(true);
    lock(&mut h, Locked);
    h.step(Event::SpeechStart);
    for ev in [
        Event::Wake,
        Event::SpeechStart,
        Event::Phrase(audio()),
        Event::SpeechDiscarded,
        Event::Tick,
        heard_ev(h.turn, "abre el navegador"),
        Event::SpeechDone,
    ] {
        assert_eq!(h.at(120_000).step(ev.clone()), vec![], "{ev:?}");
        assert_eq!(h.phase(), P::PausedLocked, "{ev:?}");
    }
}

#[test]
fn en_pausa_cancel_no_reabre_el_microfono() {
    let mut h = H::new(false);
    lock(&mut h, Locked);
    let cmds = h.step(Event::Cancel);
    assert!(!opens_mic(&cmds) && !listens(&cmds));
    assert_eq!(h.phase(), P::PausedLocked);
}

// G2 de U08, ronda 1: «no sé» no es «desbloqueada». Solo `Unlocked` saca de la pausa.
#[test]
fn unknown_desde_la_pausa_no_reabre_y_solo_unlocked_sale() {
    let mut h = H::new(false);
    lock(&mut h, Locked);
    assert_eq!(lock(&mut h, Unknown), vec![]);
    assert_eq!(h.phase(), P::PausedLocked);
    // Vuelve a `Locked` sin cerrar otra vez: ya estaba cerrado.
    assert_eq!(lock(&mut h, Locked), vec![]);
    lock(&mut h, Unknown);
    assert_eq!(h.step(Event::Wake), vec![]);
    assert_eq!(lock(&mut h, Unlocked), unlocked_rest());
    assert_eq!(h.phase(), P::Idle);
    // Desde el reposo desbloqueado, `Unknown` no cambia nada: las órdenes siguen.
    assert_eq!(lock(&mut h, Unknown), vec![]);
    assert_eq!(h.phase(), P::Idle);
    h.step(Event::Wake);
    assert_eq!(h.phase(), P::Listening);
}

#[test]
fn unknown_tras_bloquear_en_un_turno_no_reabre_y_acaba_en_pausa() {
    for p in [P::Thinking, P::Speaking] {
        let mut h = H::new(false);
        reach(&mut h, p);
        lock(&mut h, Locked);
        let cmds = lock(&mut h, Unknown);
        assert!(!opens_mic(&cmds), "{p:?}");
        if p == P::Thinking {
            h.reply(Ok("Listo".into()));
        }
        let done = h.step(Event::SpeechDone);
        assert!(!listens(&done) && !opens_mic(&done), "{p:?}");
        assert_eq!(h.phase(), P::PausedLocked, "{p:?}");
    }
}

#[test]
fn con_unknown_las_ordenes_siguen_y_las_aprobaciones_no_se_contestan() {
    let mut h = H::new(false);
    lock(&mut h, Unknown);
    to_thinking(&mut h);
    h.reply(Ok("Listo".into()));
    h.step(Event::SpeechDone);
    h.step(Event::Approval(Some(approval(1))));
    h.step(Event::Wake);
    // Cualquier «sí» que llegue, también tras decir el aviso, no contesta nada.
    for _ in 0..3 {
        h.step(Event::SpeechStart);
        h.step(Event::Phrase(audio()));
        let cmds = h.heard("sí");
        assert!(!answers_any(&cmds));
        assert!(!enqueues(&cmds));
        if speaks(&cmds) {
            h.step(Event::SpeechDone);
        }
        h.step(Event::Wake);
    }
}

// Mudo y pantalla bloqueada a la vez: quitar uno solo no reabre el micrófono.
#[test]
fn silenciada_y_bloqueada_se_abre_solo_al_quitar_las_dos_cosas() {
    // Bloqueada, luego silenciada.
    let mut h = H::new(false);
    lock(&mut h, Locked);
    let muted = h.step(Event::Muted(true));
    assert!(!opens_mic(&muted));
    assert_eq!(h.phase(), P::Muted);
    let unmuted = h.step(Event::Muted(false));
    assert!(!opens_mic(&unmuted), "sigue bloqueada");
    assert_eq!(h.phase(), P::PausedLocked);
    assert_eq!(lock(&mut h, Unlocked), unlocked_rest());

    // Bloqueada, silenciada y desbloqueada: sigue en silencio.
    let mut h = H::new(false);
    lock(&mut h, Locked);
    h.step(Event::Muted(true));
    assert!(!opens_mic(&lock(&mut h, Unlocked)));
    assert_eq!(h.phase(), P::Muted);
    assert_eq!(
        h.step(Event::Muted(false)),
        vec![
            C::OpenMic,
            C::SetMode(Mode::DetectorOnly),
            C::PublishState(P::Idle)
        ]
    );

    // Silenciada, luego bloqueada: no se vuelve a cerrar ni a publicar nada distinto de Muted.
    let mut h = H::new(false);
    h.step(Event::Muted(true));
    let cmds = lock(&mut h, Locked);
    assert_eq!(
        cmds,
        vec![],
        "silenciada ya está cerrado: ni CloseMic ni nada"
    );
    assert_eq!(h.phase(), P::Muted);
    let unmuted = h.step(Event::Muted(false));
    assert!(!opens_mic(&unmuted), "sigue bloqueada");
    assert!(!unmuted.contains(&C::CloseMic), "{unmuted:?}");
    assert_eq!(h.phase(), P::PausedLocked);
    assert_eq!(lock(&mut h, Unlocked), unlocked_rest());
}

#[test]
fn una_aprobacion_pendiente_no_se_contesta_con_la_pantalla_bloqueada() {
    let mut h = H::new(false);
    lock(&mut h, Unlocked);
    h.step(Event::Approval(Some(approval(1))));
    // La pregunta suena entera: con la pantalla desbloqueada un «sí» valdría.
    let wake = h.step(Event::Wake);
    let question = wake.iter().find_map(|c| match c {
        C::Speak(t) => Some(t.clone()),
        _ => None,
    });
    assert!(question.is_some());
    h.step(Event::SpeechDone);
    // Se bloquea: en pausa ni «Dayana» ni la respuesta hacen nada.
    lock(&mut h, Locked);
    assert_eq!(h.phase(), P::PausedLocked);
    for ev in [Event::Wake, Event::SpeechStart, Event::Phrase(audio())] {
        let cmds = h.step(ev);
        assert!(!answers_any(&cmds) && !speaks(&cmds));
    }
    let cmds = h.heard("sí");
    assert!(!answers_any(&cmds));
    // Al desbloquear, la pregunta hay que oírla otra vez entera antes de aceptar un «sí».
    lock(&mut h, Unlocked);
    let wake = h.step(Event::Wake);
    assert!(wake.iter().any(|c| matches!(c, C::Speak(_))), "{wake:?}");
}

#[test]
fn bloquear_mientras_suena_la_pregunta_la_corta_y_pausa() {
    let mut h = H::new(false);
    lock(&mut h, Unlocked);
    h.step(Event::Approval(Some(approval(1))));
    h.step(Event::Wake);
    assert_eq!(h.phase(), P::Speaking);
    let cmds = lock(&mut h, Locked);
    assert!(cmds.contains(&C::StopSpeaking));
    assert!(!answers_any(&cmds) && !listens(&cmds));
    assert_eq!(h.phase(), P::PausedLocked);
}

#[test]
fn en_pausa_las_aprobaciones_se_anotan_pero_no_se_dicen() {
    let mut h = H::new(false);
    lock(&mut h, Locked);
    let cmds = h.step(Event::Approval(Some(approval(1))));
    assert!(!speaks(&cmds) && !cmds.contains(&C::StartHelper));
    assert_eq!(h.phase(), P::PausedLocked);
    // Resolverse tampoco saca de la pausa.
    let cmds = h.step(Event::Approval(None));
    assert!(!opens_mic(&cmds) && !listens(&cmds) && !speaks(&cmds));
    assert_eq!(h.phase(), P::PausedLocked);
}

// G2 de U08, ronda 1 (R MEDIO): un «sí» rezagado del hilo de audio ya parado, en `Thinking` o en
// `Speaking` con la pantalla bloqueada y una aprobación pendiente, no contesta nada.
#[test]
fn un_si_rezagado_bloqueada_en_un_turno_no_contesta() {
    for p in [P::Thinking, P::Speaking] {
        // La aprobación, antes y después de bloquear.
        for before in [true, false] {
            let ctx = format!("{p:?} antes={before}");
            let mut h = H::new(false);
            lock(&mut h, Unlocked);
            reach(&mut h, p);
            if before {
                h.step(Event::Approval(Some(approval(1))));
            }
            lock(&mut h, Locked);
            if !before {
                h.step(Event::Approval(Some(approval(1))));
            }
            assert!(
                matches!(h.phase(), P::Thinking | P::Speaking),
                "{ctx}: {:?}",
                h.phase()
            );
            let mut all = vec![
                h.step(Event::SpeechStart),
                h.step(Event::Phrase(audio())),
                h.heard("sí"),
            ];
            all.push(h.step(Event::SpeechDone));
            all.push(h.heard("sí"));
            for cmds in &all {
                assert!(!answers_any(cmds), "{ctx}: {cmds:?}");
                assert_eq!(transcribes(cmds), 0, "{ctx}: {cmds:?}");
            }
        }
    }
}

// PT (G2 de U08, M5): bloqueada en un turno, lo que llegue del hilo de audio ya parado no hace
// nada (sin el filtro, «Dayana» en `Thinking` cancelaba el turno y abría la escucha).
#[test]
fn rezagados_del_audio_bloqueada_en_un_turno_no_hacen_nada() {
    for p in [P::Thinking, P::Speaking] {
        for ev in [
            Event::Wake,
            Event::SpeechDiscarded,
            Event::VadFailed,
            Event::Deaf,
            Event::Recovered,
        ] {
            let mut h = H::new(false);
            reach(&mut h, p);
            lock(&mut h, Locked);
            assert_eq!(h.step(ev.clone()), vec![], "{p:?} {ev:?}");
            assert_eq!(h.phase(), p, "{p:?} {ev:?}");
        }
    }
}

// ======== MA-06: pausar la música al oír «Dayana» (RF-08.14, ADR-41, D-33) ========
//
// Decisiones que fijan estas pruebas:
// - `step` compara el estado de reposo (`Idle | Muted | PausedLocked`) antes y después de la
//   transición: de reposo a no reposo añade `PauseMedia` al final; de no reposo a reposo,
//   `ResumeMedia` al final. Un `Wake` dentro de la conversación no repite la pausa.
// - Un `Announce` en reposo no cambia el estado: no pausa. Un `Reply` propio en `Idle` pasa a
//   `Speaking` (Dayana habla): SÍ pausa, y al volver al reposo reanuda.
// - Un `Wake` con la pantalla bloqueada no sale del reposo (`PausedLocked`): no pausa.

fn count(cmds: &[Command], what: &Command) -> usize {
    cmds.iter().filter(|c| *c == what).count()
}

#[test]
fn wake_desde_el_reposo_pausa_la_musica_una_vez() {
    let mut h = H::new(false);
    assert_eq!(
        h.step(Event::Wake),
        vec![
            C::PublishState(P::Listening),
            C::PauseMedia,
            C::Cue(Cue::Start),
            C::SetMode(Mode::Listen)
        ]
    );
}

#[test]
fn wake_dentro_de_la_conversacion_no_pausa_otra_vez() {
    for p in [
        P::Listening,
        P::Transcribing,
        P::Thinking,
        P::Speaking,
        P::FollowUp,
    ] {
        let mut h = H::new(false);
        reach(&mut h, p);
        let before = count(&h.all, &C::PauseMedia);
        assert_eq!(before, 1, "{p:?}: la conversación pausó una vez al entrar");
        let cmds = h.step(Event::Wake);
        assert_eq!(count(&cmds, &C::PauseMedia), 0, "{p:?}: {cmds:?}");
        assert_eq!(count(&cmds, &C::ResumeMedia), 0, "{p:?}: {cmds:?}");
    }
}

/// Un recorrido completo de «Dayana» a una salida distinta; devuelve todas las órdenes.
fn exit_by(name: &str) -> Vec<Command> {
    let mut h = H::new(false);
    match name {
        "fin normal" => {
            to_speaking(&mut h);
            h.step(Event::SpeechDone);
            h.at(8000).step(Event::Tick);
        }
        "cancel" => {
            to_listening(&mut h);
            h.step(Event::Cancel);
        }
        "para" => {
            to_listening(&mut h);
            say_stop(&mut h);
        }
        "fallo de stt" => {
            to_transcribing(&mut h);
            h.heard_r(Err(SttError::Empty));
        }
        "fallo de piper" => {
            to_speaking(&mut h);
            h.step(Event::SpeechFailed);
        }
        "plazo de la escucha" => {
            to_listening(&mut h);
            h.at(8000).step(Event::Tick);
        }
        "plazo de la transcripción" => {
            to_transcribing(&mut h);
            h.at(85_000).step(Event::Tick);
        }
        "plazo del habla" => {
            to_speaking(&mut h);
            h.at(60_000).step(Event::Tick);
        }
        "silenciar" => {
            to_listening(&mut h);
            h.step(Event::Muted(true));
        }
        "bloquear" => {
            to_listening(&mut h);
            h.step(Event::Lock(LockState::Locked));
        }
        other => panic!("salida desconocida: {other}"),
    }
    h.all
}

#[test]
fn cada_salida_da_exactamente_un_pause_y_un_resume() {
    for name in [
        "fin normal",
        "cancel",
        "para",
        "fallo de stt",
        "fallo de piper",
        "plazo de la escucha",
        "plazo de la transcripción",
        "plazo del habla",
        "silenciar",
        "bloquear",
    ] {
        let all = exit_by(name);
        assert_eq!(count(&all, &C::PauseMedia), 1, "{name}: {all:?}");
        assert_eq!(count(&all, &C::ResumeMedia), 1, "{name}: {all:?}");
        let pause = all.iter().position(|c| *c == C::PauseMedia);
        let resume = all.iter().position(|c| *c == C::ResumeMedia);
        assert!(
            pause < resume,
            "{name}: se pausa antes de reanudar: {all:?}"
        );
    }
}

#[test]
fn la_reanudacion_cierra_la_tanda_de_la_salida() {
    let mut h = H::new(false);
    to_listening(&mut h);
    let cmds = h.at(8000).step(Event::Tick);
    assert_eq!(cmds.last(), Some(&C::ResumeMedia), "{cmds:?}");
    assert_eq!(cmds, closing());
}

#[test]
fn un_announce_en_reposo_no_pausa_ni_reanuda() {
    for p in [P::Idle, P::Muted, P::PausedLocked] {
        let mut h = H::new(false);
        reach(&mut h, p);
        let cmds = h.step(Event::Announce("Batería al 20 %".into()));
        assert_eq!(cmds, vec![C::Speak("Batería al 20 %".into())], "{p:?}");
        assert_eq!(count(&h.all, &C::PauseMedia), 0, "{p:?}");
        assert_eq!(count(&h.all, &C::ResumeMedia), 0, "{p:?}");
    }
}

#[test]
fn un_wake_con_la_pantalla_bloqueada_no_pausa() {
    let mut h = H::new(false);
    reach(&mut h, P::PausedLocked);
    h.step(Event::Wake);
    assert_eq!(h.phase(), P::PausedLocked);
    assert_eq!(count(&h.all, &C::PauseMedia), 0, "{:?}", h.all);
    assert_eq!(count(&h.all, &C::ResumeMedia), 0, "{:?}", h.all);
}

#[test]
fn un_reply_propio_en_reposo_pausa_porque_dayana_habla_y_luego_reanuda() {
    let mut h = H::new(false);
    // Silenciar en `Thinking` no cancela el turno: al quitar el silencio el `Reply` llega en `Idle`.
    to_thinking(&mut h);
    h.step(Event::Muted(true));
    h.step(Event::Muted(false));
    assert_eq!(h.phase(), P::Idle);
    let before = h.all.len();
    let cmds = h.reply(Ok("Listo".into()));
    assert_eq!(h.phase(), P::Speaking);
    assert_eq!(count(&cmds, &C::PauseMedia), 1, "{cmds:?}");
    h.step(Event::SpeechDone);
    h.at(8000).step(Event::Tick);
    assert_eq!(h.phase(), P::Idle);
    let tail = &h.all[before..];
    assert_eq!(count(tail, &C::PauseMedia), 1, "{tail:?}");
    assert_eq!(count(tail, &C::ResumeMedia), 1, "{tail:?}");
}

#[test]
fn silenciar_desde_el_reposo_y_quitar_el_silencio_no_tocan_la_musica() {
    let mut h = H::new(false);
    h.step(Event::Muted(true));
    h.step(Event::Muted(false));
    assert_eq!(count(&h.all, &C::PauseMedia), 0, "{:?}", h.all);
    assert_eq!(count(&h.all, &C::ResumeMedia), 0, "{:?}", h.all);
}

// ---- la muestra de voz de Ajustes (MB-07b, RF-06.7, CC-01.3, ADR-45) ----
//
// CONTRATO (para `gan-generator`):
// - `Event::Preview(VoiceSample)` entra como un `Announce` con otra orden: en `Idle`, `Muted` y
//   `PausedLocked` (con oído) da EXACTAMENTE `[Command::Preview { text: PREVIEW, sample }]`: ni
//   `PublishState`, ni `PauseMedia`, ni cambio de fase (no sale del reposo, MA-06).
// - Fuera de ahí (conversación o `Deaf`) no hace nada y se registra con un `debug!` que dice «muestra».
// - `previewing()` es `true` desde que se acepta hasta que acaba o se corta.
// - Su `SpeechDone` o `SpeechFailed` da `[ReleaseHelpers]` (el hablante restaura la voz al soltarse).
// - Un corte (`Cancel`, silenciar, bloquear, «Dayana») apaga `previewing()`; `Cancel` además suelta
//   Piper con `ReleaseHelpers`, porque en reposo solo daba `StopSpeaking`.
// - Mientras suena, un `Announce` u otra `Preview` se descartan: el Piper vivo lleva la voz de la
//   muestra y un aviso la heredaría. Una `Preview` con un aviso sonando lo corta antes
//   (`StopSpeaking`), como hace «Dayana».

fn sample(voice: &str) -> VoiceSample {
    VoiceSample {
        voice: voice.to_owned(),
        length_scale: 1.25,
        noise_scale: 0.5,
        noise_w: 0.75,
    }
}

fn preview_cmd(voice: &str) -> Command {
    C::Preview {
        text: PREVIEW.to_owned(),
        sample: sample(voice),
    }
}

const REST_WITH_EARS: [Phase; 3] = [P::Idle, P::Muted, P::PausedLocked];

#[test]
fn the_fixed_phrase_does_not_name_dayana() {
    assert!(!text::normalize(PREVIEW).contains("dayana"), "{PREVIEW}");
    assert_eq!(PREVIEW, "Hola. Así sonará mi voz cuando te responda.");
}

#[test]
fn preview_is_spoken_at_rest_muted_and_paused_locked_without_touching_the_music() {
    for p in REST_WITH_EARS {
        let mut h = H::new(false);
        reach(&mut h, p);
        let before = h.all.len();
        assert_eq!(
            h.step(Event::Preview(sample("otra"))),
            vec![preview_cmd("otra")],
            "{p:?}"
        );
        assert_eq!(h.phase(), p, "la muestra no cambia la fase");
        assert!(h.lp.previewing(), "{p:?}");
        assert_eq!(h.step(Event::SpeechDone), vec![C::ReleaseHelpers], "{p:?}");
        assert!(!h.lp.previewing(), "{p:?}");
        assert_eq!(h.phase(), p);
        let tail = &h.all[before..];
        assert_eq!(count(tail, &C::PauseMedia), 0, "{p:?} {tail:?}");
        assert_eq!(count(tail, &C::ResumeMedia), 0, "{p:?} {tail:?}");
    }
}

#[test]
fn preview_ending_in_failure_also_releases_piper_once() {
    for p in REST_WITH_EARS {
        let mut h = H::new(false);
        reach(&mut h, p);
        h.step(Event::Preview(sample("otra")));
        assert_eq!(
            h.step(Event::SpeechFailed),
            vec![C::ReleaseHelpers],
            "{p:?}"
        );
        assert!(!h.lp.previewing());
        assert_eq!(
            h.step(Event::SpeechDone),
            vec![],
            "la marca se borra: {p:?}"
        );
    }
}

#[test]
fn preview_is_discarded_in_a_conversation_or_when_deaf() {
    for p in [
        P::Listening,
        P::Transcribing,
        P::Thinking,
        P::Speaking,
        P::FollowUp,
        P::Deaf,
    ] {
        let mut h = H::new(false);
        reach(&mut h, p);
        assert_eq!(h.step(Event::Preview(sample("otra"))), vec![], "{p:?}");
        assert!(!h.lp.previewing(), "{p:?}");
        assert_eq!(h.phase(), p);
        if p == P::Deaf {
            // Sin huella: un `SpeechDone` suelto no suelta nada por culpa de la muestra descartada.
            assert_eq!(h.step(Event::SpeechDone), vec![], "{p:?}");
        }
    }
}

#[test]
fn a_discarded_preview_leaves_a_debug_line() {
    let (log, _guard) = capture();
    let mut h = H::new(false);
    to_thinking(&mut h);
    assert_eq!(h.step(Event::Preview(sample("otra"))), vec![]);
    let text = log.text();
    assert!(text.contains("DEBUG") && text.contains("muestra"), "{text}");
    assert!(!text.contains("otra"), "el registro no cita la voz: {text}");
}

#[test]
fn a_cut_preview_forgets_the_mark_and_releases_piper() {
    // Silenciar: las mismas órdenes que con un aviso (ya suelta Piper).
    let mut h = H::new(false);
    h.step(Event::Preview(sample("otra")));
    assert_eq!(
        h.step(Event::Muted(true)),
        vec![
            C::CloseMic,
            C::StopSpeaking,
            C::ReleaseHelpers,
            C::PublishState(P::Muted)
        ]
    );
    assert!(!h.lp.previewing());
    assert_eq!(
        h.step(Event::SpeechDone),
        vec![],
        "el rezagado ya no cuenta"
    );

    // `Cancel` por D-Bus: en reposo solo daba `StopSpeaking`; con la muestra, también suelta Piper.
    let mut h = H::new(false);
    h.step(Event::Preview(sample("otra")));
    let cmds = h.step(Event::Cancel);
    assert!(cmds.contains(&C::StopSpeaking), "{cmds:?}");
    assert!(cmds.contains(&C::ReleaseHelpers), "{cmds:?}");
    assert!(!h.lp.previewing());
    assert_eq!(h.step(Event::SpeechDone), vec![], "Cancel");

    // Bloquear la pantalla.
    let mut h = H::new(false);
    h.step(Event::Preview(sample("otra")));
    let cmds = h.step(Event::Lock(LockState::Locked));
    assert!(cmds.contains(&C::ReleaseHelpers), "{cmds:?}");
    assert!(!h.lp.previewing());
    assert_eq!(h.step(Event::SpeechDone), vec![], "Lock");

    // «Dayana» corta la muestra como corta un aviso: el hablante mata a Piper con `StopSpeaking`.
    let mut h = H::new(false);
    h.step(Event::Preview(sample("otra")));
    assert_eq!(
        h.step(Event::Wake),
        vec![
            C::StopSpeaking,
            C::PublishState(P::Listening),
            C::PauseMedia,
            C::Cue(Cue::Start),
            C::SetMode(Mode::Listen)
        ]
    );
    assert!(!h.lp.previewing());
}

#[test]
fn a_meeting_that_starts_cuts_the_preview_and_releases_piper() {
    let mut h = H::new(false);
    h.step(Event::Preview(sample("otra")));
    assert_eq!(
        h.step(Event::Meet(true)),
        vec![C::StopSpeaking, C::ReleaseHelpers]
    );
    assert!(!h.lp.previewing());
    assert_eq!(
        h.step(Event::SpeechDone),
        vec![],
        "el rezagado ya no cuenta"
    );
    // Sin muestra, empezar Meet en reposo sigue sin dar órdenes.
    let mut h = H::new(false);
    assert_eq!(h.step(Event::Meet(true)), vec![]);
}

#[test]
fn while_a_preview_sounds_announcements_and_other_previews_are_discarded() {
    for p in REST_WITH_EARS {
        let mut h = H::new(false);
        reach(&mut h, p);
        h.step(Event::Preview(sample("otra")));
        assert_eq!(h.step(Event::Announce("Aviso".into())), vec![], "{p:?}");
        assert_eq!(h.step(Event::Preview(sample("tercera"))), vec![], "{p:?}");
        // Solo cuenta la primera: un único `SpeechDone` la cierra.
        assert_eq!(h.step(Event::SpeechDone), vec![C::ReleaseHelpers], "{p:?}");
        assert_eq!(h.step(Event::SpeechDone), vec![], "{p:?}");
        // Acabada la muestra, los avisos vuelven a decirse.
        assert_eq!(
            h.step(Event::Announce("Aviso".into())),
            vec![C::Speak("Aviso".into())],
            "{p:?}"
        );
    }
}

#[test]
fn a_preview_cuts_an_announcement_that_is_sounding_and_owns_the_next_speech_done() {
    let mut h = H::new(false);
    h.step(Event::Announce("Aviso".into()));
    assert_eq!(
        h.step(Event::Preview(sample("otra"))),
        vec![C::StopSpeaking, preview_cmd("otra")]
    );
    // El `SpeechDone` es el de la muestra: el del aviso cortado no llega nunca.
    assert_eq!(h.step(Event::SpeechDone), vec![C::ReleaseHelpers]);
    assert_eq!(h.step(Event::SpeechDone), vec![]);
}

#[test]
fn the_echo_of_a_preview_is_not_a_wake_word_because_it_never_says_dayana() {
    let mut h = H::new(false);
    h.step(Event::Preview(sample("otra")));
    // Sin «dayana» en la frase, un `Wake` es de verdad del usuario y la corta.
    let cmds = h.step(Event::Wake);
    assert!(cmds.contains(&C::StopSpeaking), "{cmds:?}");
    assert_eq!(h.phase(), P::Listening);
}

// ======== MB-17e-d: «Con voz», `Event::SayReply` (RF-06.1, RF-08.4, RF-05, ADR-47 §7, ADR-25) ========
//
// CONTRATO (para `gan-generator`):
// - `Event::SayReply(String)` es la respuesta de un turno de TEXTO que Dayana dice en voz alta. No es
//   `Event::Reply` (la respuesta de un turno de voz). Se dice como un `Announce`: EXACTAMENTE
//   `[Speak(texto)]`, sin cambio de fase, sin `PublishState`, sin `PauseMedia` ni `ResumeMedia`.
// - Solo con la fase `Idle` o `Muted` (no `Deaf`) Y el bloqueo en `Unlocked` (`Unknown` falla
//   cerrado) Y sin `lock_closed` Y sin Meet Y sin aprobación pendiente Y sin muestra sonando. En
//   cualquier otro caso no hace nada y no deja huella (un `SpeechDone` suelto no suelta nada).
// - `SpeechDone` y `SpeechFailed` dan `[ReleaseHelpers]`; `Cancel` corta (`StopSpeaking`); «Dayana»
//   la corta y escucha, también si la respuesta nombra a «Dayana» (se dice «la asistente», AR-03).
// - RF-05: no toca `asking` ni `asked` (véase `voice_approval.rs`).

fn unlocked(h: &mut H) {
    h.step(Event::Lock(Unlocked));
}

fn say_ev(text: &str) -> Event {
    Event::SayReply(text.into())
}

/// Reposo con la pantalla desbloqueada, en la fase `p` de reposo.
fn ready(p: Phase) -> H {
    let mut h = H::new(false);
    unlocked(&mut h);
    reach(&mut h, p);
    h
}

#[test]
fn say_reply_is_spoken_at_idle_and_muted_without_leaving_rest_or_touching_the_music() {
    for p in [P::Idle, P::Muted] {
        let mut h = ready(p);
        assert_eq!(
            h.step(say_ev("Son las tres.")),
            vec![C::Speak("Son las tres.".into())],
            "{p:?}"
        );
        assert_eq!(h.phase(), p, "no cambia de fase");
        assert!(
            !h.all
                .iter()
                .any(|c| matches!(c, C::PauseMedia | C::ResumeMedia)),
            "{p:?}: {:?}",
            h.all
        );
    }
}

#[test]
fn say_reply_is_never_spoken_in_a_conversation_when_deaf_or_paused_locked() {
    for p in [
        P::Listening,
        P::Transcribing,
        P::Thinking,
        P::Speaking,
        P::FollowUp,
        P::Deaf,
        P::PausedLocked,
    ] {
        let mut h = H::new(false);
        if p != P::PausedLocked {
            unlocked(&mut h);
        }
        reach(&mut h, p);
        assert_eq!(h.step(say_ev("Hola")), vec![], "{p:?}");
        assert_eq!(h.phase(), p);
        // Sin huella: el `SpeechDone` de después no suelta nada por culpa de la respuesta ignorada.
        if matches!(p, P::Deaf | P::PausedLocked) {
            assert_eq!(h.step(Event::SpeechDone), vec![], "{p:?}");
        }
    }
}

#[test]
fn say_reply_is_not_spoken_with_the_screen_locked_or_unknown_even_when_muted() {
    // `Unknown` (nunca se supo, o la fuente se cerró) falla cerrado, como las aprobaciones.
    let mut h = H::new(false);
    assert_eq!(h.lp.phase(), P::Idle);
    assert_eq!(
        h.step(say_ev("Hola")),
        vec![],
        "bloqueo desconocido de partida"
    );
    unlocked(&mut h);
    h.step(Event::Lock(Unknown));
    assert_eq!(h.step(say_ev("Hola")), vec![], "Unlocked -> Unknown");

    // Silenciada y bloqueada: `lock_closed` está puesto y no se habla.
    let mut h = ready(P::Muted);
    lock(&mut h, Locked);
    assert_eq!(h.phase(), P::Muted);
    assert_eq!(h.step(say_ev("Hola")), vec![], "Muted + Locked");
    assert_eq!(h.step(Event::SpeechDone), vec![], "sin huella");
    // Al desbloquear vuelve a valer.
    lock(&mut h, Unlocked);
    assert_eq!(h.step(say_ev("Hola")), vec![C::Speak("Hola".into())]);
}

#[test]
fn say_reply_is_not_spoken_during_meet_with_a_pending_approval_or_while_a_sample_plays() {
    let mut h = ready(P::Idle);
    h.step(Event::Meet(true));
    assert_eq!(h.step(say_ev("Hola")), vec![], "Meet");
    assert_eq!(h.step(Event::SpeechDone), vec![], "sin huella");
    h.step(Event::Meet(false));
    assert_eq!(
        h.step(say_ev("Hola")),
        vec![C::Speak("Hola".into())],
        "control"
    );

    let mut h = ready(P::Idle);
    h.step(Event::Approval(Some(approval(1))));
    assert_eq!(h.step(say_ev("Hola")), vec![], "aprobación pendiente");
    assert!(!h.all.contains(&C::Speak("Hola".into())), "{:?}", h.all);

    let mut h = ready(P::Idle);
    h.step(Event::Preview(sample("otra")));
    assert!(h.lp.previewing());
    assert_eq!(h.step(say_ev("Hola")), vec![], "suena una muestra");
    assert!(h.lp.previewing(), "la muestra sigue su curso");
    // La muestra sigue siendo el único «aviso»: su fin suelta Piper una sola vez.
    assert_eq!(h.step(Event::SpeechDone), vec![C::ReleaseHelpers]);
    assert_eq!(h.step(Event::SpeechDone), vec![]);
}

#[test]
fn piper_is_released_when_the_spoken_reply_ends_or_fails() {
    for end in [Event::SpeechDone, Event::SpeechFailed] {
        for p in [P::Idle, P::Muted] {
            let mut h = ready(p);
            h.step(say_ev("Listo."));
            assert_eq!(
                h.step(end.clone()),
                vec![C::ReleaseHelpers],
                "{p:?} {end:?}"
            );
            assert_eq!(h.step(end.clone()), vec![], "se borra la marca: {p:?}");
            // Acabar de hablar no abre el seguimiento: sigue en reposo y sin escuchar.
            assert_eq!(h.phase(), p);
            assert!(
                !h.all.iter().any(|c| matches!(
                    c,
                    C::SetMode(Mode::Listen)
                        | C::PublishState(P::FollowUp)
                        | C::PublishState(P::Speaking)
                )),
                "{p:?} {end:?}: {:?}",
                h.all
            );
        }
    }
}

#[test]
fn cancel_cuts_the_spoken_reply_and_releases_piper() {
    let mut h = ready(P::Idle);
    h.step(say_ev("Listo."));
    let cmds = h.step(Event::Cancel);
    assert!(cmds.contains(&C::StopSpeaking), "{cmds:?}");
    assert_eq!(h.phase(), P::Idle);
    assert_eq!(
        h.step(Event::SpeechDone),
        vec![],
        "el rezagado no suelta de más"
    );
}

#[test]
fn dayana_cuts_the_spoken_reply_and_listens() {
    let mut h = ready(P::Idle);
    h.step(say_ev("Listo."));
    let cmds = h.step(Event::Wake);
    assert_eq!(cmds[0], C::StopSpeaking, "{cmds:?}");
    assert!(cmds.contains(&C::SetMode(Mode::Listen)), "{cmds:?}");
    assert_eq!(h.phase(), P::Listening);
}

/// AR-03: la respuesta que nombra a Dayana se dice con «la asistente», así que no hay eco del nombre
/// que filtrar y «Dayana» la corta y escucha, como cualquier otra (RF-08.1).
#[test]
fn a_spoken_reply_naming_dayana_says_la_asistente_and_dayana_cuts_it() {
    let mut h = ready(P::Idle);
    assert_eq!(
        h.step(say_ev("Dayana no encontró ese archivo.")),
        vec![C::Speak("la asistente no encontró ese archivo.".into())]
    );
    let cmds = h.step(Event::Wake);
    assert_eq!(cmds[0], C::StopSpeaking, "{cmds:?}");
    assert!(cmds.contains(&C::SetMode(Mode::Listen)), "{cmds:?}");
    assert_eq!(h.phase(), P::Listening);
}

// G2 de MB-17e-d (SEC MEDIO): la pantalla que deja de estar desbloqueada corta la respuesta «Con
// voz» que suena en reposo, también silenciada (`Muted`) y con `Unknown`.
#[test]
fn locking_cuts_the_spoken_reply_even_when_muted() {
    for (p, to) in [
        (P::Muted, Locked),
        (P::Muted, Unknown),
        (P::Idle, Locked),
        (P::Idle, Unknown),
    ] {
        let mut h = ready(p);
        h.step(say_ev("Son las tres."));
        let cmds = lock(&mut h, to);
        assert!(cmds.contains(&C::StopSpeaking), "{p:?} {to:?}: {cmds:?}");
        assert!(cmds.contains(&C::ReleaseHelpers), "{p:?} {to:?}: {cmds:?}");
        assert_eq!(
            h.step(Event::SpeechDone),
            vec![],
            "{p:?} {to:?}: la marca se apaga"
        );
    }
    // Control: sin nada sonando, silenciada, bloquear no toca Piper.
    let mut h = ready(P::Muted);
    assert_eq!(lock(&mut h, Locked), vec![]);
}

// P-28 / CC-07.4: con la pantalla bloqueada los avisos se siguen diciendo; bloquear no corta el que
// suena (solo la respuesta «Con voz»), tampoco en `Idle` con `Locked` (AV-BLOQ).
#[test]
fn locking_does_not_cut_an_announcement() {
    for (p, to) in [
        (P::Muted, Locked),
        (P::Muted, Unknown),
        (P::Idle, Locked),
        (P::Idle, Unknown),
    ] {
        let mut h = ready(p);
        h.step(Event::Announce("Batería al 20 %".into()));
        let cmds = lock(&mut h, to);
        assert!(!cmds.contains(&C::StopSpeaking), "{p:?} {to:?}: {cmds:?}");
        assert!(!cmds.contains(&C::ReleaseHelpers), "{p:?} {to:?}: {cmds:?}");
        assert_eq!(
            h.step(Event::SpeechDone),
            vec![C::ReleaseHelpers],
            "{p:?} {to:?}: el aviso acaba con su propio `ReleaseHelpers`"
        );
    }
}

// AV-BLOQ: el micrófono se cierra igual (D-6) aunque el aviso siga sonando.
#[test]
fn locking_with_an_announcement_closes_the_mic_but_does_not_cut_it() {
    let mut h = ready(P::Idle);
    h.step(Event::Announce("Batería al 20 %".into()));
    let cmds = lock(&mut h, Locked);
    assert!(cmds.contains(&C::CloseMic), "{cmds:?}");
    assert!(!cmds.contains(&C::StopSpeaking), "{cmds:?}");
    assert!(!cmds.contains(&C::ReleaseHelpers), "{cmds:?}");
    assert_eq!(h.phase(), P::PausedLocked);
}

// AV-BLOQ: dos avisos encadenados se dicen enteros; solo el último suelta Piper.
#[test]
fn chained_announcements_survive_locking_and_the_last_one_releases() {
    let mut h = ready(P::Idle);
    h.step(Event::Announce("Primero".into()));
    h.step(Event::Announce("Segundo".into()));
    lock(&mut h, Locked);
    assert_eq!(h.step(Event::SpeechDone), vec![]);
    assert_eq!(h.step(Event::SpeechDone), vec![C::ReleaseHelpers]);
    assert_eq!(h.phase(), P::PausedLocked);
}

// AV-BLOQ: con la pantalla bloqueada y el aviso sonando, «Dayana» se ignora.
#[test]
fn a_wake_is_ignored_while_a_locked_announcement_keeps_sounding() {
    let mut h = ready(P::Idle);
    h.step(Event::Announce("Aviso".into()));
    lock(&mut h, Locked);
    assert_eq!(h.step(Event::Wake), vec![]);
    assert_eq!(h.phase(), P::PausedLocked);
    assert_eq!(h.step(Event::SpeechDone), vec![C::ReleaseHelpers]);
}

// AV-BLOQ: si el aviso falla con la pantalla bloqueada, también se suelta Piper.
#[test]
fn a_failed_announcement_after_locking_releases_piper() {
    let mut h = ready(P::Idle);
    h.step(Event::Announce("Aviso".into()));
    lock(&mut h, Locked);
    assert_eq!(h.step(Event::SpeechFailed), vec![C::ReleaseHelpers]);
    assert_eq!(h.phase(), P::PausedLocked);
}

// G2 de AV-BLOQ: la muestra de voz no sigue al bloquear; el propio `Lock` suelta Piper.
#[test]
fn locking_with_a_preview_releases_piper_at_once() {
    let mut h = ready(P::Idle);
    h.step(Event::Preview(sample("otra")));
    let cmds = lock(&mut h, Locked);
    assert!(cmds.contains(&C::ReleaseHelpers), "{cmds:?}");
    assert!(!h.lp.previewing());
    assert_eq!(
        h.step(Event::SpeechDone),
        vec![],
        "el rezagado ya no cuenta"
    );
}

// G2 de AV-BLOQ: desbloquear antes de que acabe el aviso reabre el micrófono; su `SpeechDone`
// sigue soltando Piper.
#[test]
fn unlocking_before_the_announcement_ends_reopens_the_mic_and_its_end_releases_piper() {
    let mut h = ready(P::Idle);
    h.step(Event::Announce("Aviso".into()));
    lock(&mut h, Locked);
    let cmds = lock(&mut h, Unlocked);
    assert!(opens_mic(&cmds), "{cmds:?}");
    assert!(!cmds.contains(&C::ReleaseHelpers), "{cmds:?}");
    assert_eq!(h.phase(), P::Idle);
    assert_eq!(h.step(Event::SpeechDone), vec![C::ReleaseHelpers]);
}

// G2 de AV-BLOQ: con una aprobación pendiente en reposo pasa igual; Piper se suelta al acabar.
#[test]
fn locking_with_a_pending_approval_and_an_announcement_releases_piper_on_speech_done() {
    let mut h = ready(P::Idle);
    h.step(Event::Approval(Some(approval(1))));
    assert_eq!(h.phase(), P::Idle);
    assert_eq!(
        h.step(Event::Announce("Aviso".into())),
        vec![C::Speak("Aviso".into())]
    );
    let cmds = lock(&mut h, Locked);
    assert!(!cmds.contains(&C::ReleaseHelpers), "{cmds:?}");
    assert!(!cmds.contains(&C::StopSpeaking), "{cmds:?}");
    assert_eq!(h.phase(), P::PausedLocked);
    assert_eq!(h.step(Event::SpeechDone), vec![C::ReleaseHelpers]);
}

// G2 de MB-17e-d (SEC BAJO): Meet que empieza mientras suena la respuesta la corta, como la muestra.
#[test]
fn a_meeting_that_starts_cuts_the_spoken_reply() {
    for p in [P::Idle, P::Muted] {
        let mut h = ready(p);
        h.step(say_ev("Son las tres."));
        assert_eq!(
            h.step(Event::Meet(true)),
            vec![C::StopSpeaking, C::ReleaseHelpers],
            "{p:?}"
        );
        assert_eq!(
            h.step(Event::SpeechDone),
            vec![],
            "{p:?}: la marca se apaga"
        );
    }
    // Control: sin nada sonando, Meet no toca Piper.
    let mut h = ready(P::Idle);
    assert_eq!(h.step(Event::Meet(true)), vec![]);
}

#[test]
fn a_reply_without_the_name_does_not_ignore_dayana() {
    let mut h = ready(P::Idle);
    h.step(say_ev("Son las tres."));
    assert!(h.step(Event::Wake).contains(&C::SetMode(Mode::Listen)));
}

// ---- el corte de lo que se dice (`text::spoken_reply`) ----

/// Una frase de `n` caracteres exactos (con su punto).
fn sentence_of(n: usize, c: char) -> String {
    format!("{}.", c.to_string().repeat(n - 1))
}

#[test]
fn a_short_reply_is_said_whole_without_the_window_remark() {
    assert_eq!(
        text::spoken_reply("Hola. Son las tres."),
        Some("Hola. Son las tres.".to_owned())
    );
}

#[test]
fn a_long_reply_is_cut_at_whole_sentences_up_to_800_chars_and_points_to_the_window() {
    // 10 frases de 99 caracteres: caben 8 (8 x 99 + 7 espacios = 799); la 9.ª no.
    let all: Vec<String> = ('a'..='j').map(|c| sentence_of(99, c)).collect();
    let said = text::spoken_reply(&all.join(" ")).expect("hay frases");
    let kept = all[..8].join(" ");
    assert_eq!(said, format!("{kept} {}", text::REST_IN_WINDOW));
    assert!(kept.chars().count() <= text::MAX_SPOKEN_REPLY);
    assert_eq!(text::MAX_SPOKEN_REPLY, 800);
}

#[test]
fn the_cut_is_exact_at_800_chars() {
    // 7 frases de 99 y una de 100, con 7 espacios: 800 justos, entra todo y no sobra nada.
    let mut parts: Vec<String> = ('a'..='g').map(|c| sentence_of(99, c)).collect();
    parts.push(sentence_of(100, 'h'));
    let exact = parts.join(" ");
    assert_eq!(exact.chars().count(), 800);
    assert_eq!(text::spoken_reply(&exact), Some(exact.clone()));

    // Con 801 la última no cabe: se queda fuera y se avisa de que el resto está en la ventana.
    parts[7] = sentence_of(101, 'h');
    let over = parts.join(" ");
    assert_eq!(over.chars().count(), 801);
    assert_eq!(
        text::spoken_reply(&over),
        Some(format!("{} {}", parts[..7].join(" "), text::REST_IN_WINDOW))
    );
}

#[test]
fn a_reply_without_sentences_says_nothing() {
    for t in ["", "   ", "\n\n", "```", "***", "# ", " \t\n "] {
        assert_eq!(text::spoken_reply(t), None, "{t:?}");
    }
}

#[test]
fn the_spoken_reply_has_no_markdown_markers() {
    let said = text::spoken_reply("**Hecho.** Mira `ls` y # listo.").expect("hay frases");
    assert!(!said.contains(['*', '`', '#']), "{said}");
    assert!(said.contains("Hecho."), "{said}");
}

// ======== PN4b: `Event::Dictate`, dictar con el micrófono desde la ventana (RF-02.1, RF-05.4, CC-10.2,
// CC-11.15, CC-01.3, CC-13.7, ADR-61) ========
//
// CONTRATO (para `gan-generator`):
// - `Event::Dictate` responde SIEMPRE con `Command::Dictated(..)`; nunca `vec![]`.
// - Solo se abre en `Idle` con oído, con la pantalla `Unlocked` (`Unknown` falla cerrado), sin Meet, sin
//   aprobación pendiente, sin habla (aviso, muestra, «Con voz») ni turno de voz. Si no, EXACTAMENTE
//   `[Dictated(Err(Busy))]`: sin `SetMode`, `Cue` ni cambio de fase. Vale también en `Muted`,
//   `PausedLocked` y con un dictado ya en marcha (el primero sigue).
// - Si se abre: lo mismo que «Dayana» (`PublishState(Listening)`, `PauseMedia`, `Cue(Start)`,
//   `SetMode(Listen)`; `StartHelper` solo con `stt = local`) y los mismos plazos. La frase va a
//   `Transcribe { local_only: false }` (el Whisper de Ajustes con el local de respaldo).
// - `Heard(Ok)` -> `Dictated(Ok(Dictation(texto tal cual)))`, y se vuelve al reposo (`rest`: suelta
//   ayudantes, publica `Idle`, reanuda la música). NUNCA `Enqueue`, `Answer`, `CancelOwn`,
//   `CancelTurnSlot`, `Wink` ni `Speak`: lo dictado es texto, no una orden ni un «sí» (RF-05.4).
// - Errores: sin voz en el plazo (`LISTEN_WINDOW`) -> `NothingHeard`; `Heard(Err(Empty))` ->
//   `NothingHeard`; otro fallo del Whisper o su plazo -> `Failed`.
// - Corta con `Dictated(Err(Cancelled))` y suelta lo cargado (`ReleaseHelpers`): `Cancel`, `Lock`
//   (cualquier valor que no sea `Unlocked`), `Meet(true)`, `Muted(true)`, `Wake`, `Deaf`, `VadFailed`
//   y `Approval(Some)`. Un `Heard` rezagado tras el corte no produce nada.
// - `Dictation` lleva un `Debug` redactado: el texto no sale por el registro.

fn dictated_all(cmds: &[Command]) -> Vec<Result<Dictation, DictateError>> {
    cmds.iter()
        .filter_map(|c| match c {
            C::Dictated(r) => Some(r.clone()),
            _ => None,
        })
        .collect()
}
fn busy_only() -> Vec<Command> {
    vec![C::Dictated(Err(DictateError::Busy))]
}
fn ok_text(t: &str) -> Result<Dictation, DictateError> {
    Ok(Dictation::new(t))
}
/// Nada de lo que hace una orden o una respuesta de aprobación (RF-05.4).
fn acts_on_anything(cmds: &[Command]) -> bool {
    enqueues(cmds)
        || answers_any(cmds)
        || cancels(cmds)
        || cmds
            .iter()
            .any(|c| matches!(c, C::Wink | C::Speak(_) | C::PublishTranscript(_)))
}

/// Reposo desbloqueado con el dictado abierto, aún sin voz.
fn dictating_listening(stt_local: bool) -> H {
    let mut h = H::new(stt_local);
    unlocked(&mut h);
    let cmds = h.step(Event::Dictate);
    assert_eq!(h.phase(), P::Listening, "{cmds:?}");
    assert!(dictated_all(&cmds).is_empty(), "{cmds:?}");
    h
}
/// Dictado con la frase ya entregada al Whisper.
fn dictating_transcribing() -> H {
    let mut h = dictating_listening(false);
    h.step(Event::SpeechStart);
    h.step(Event::Phrase(audio()));
    assert_eq!(h.phase(), P::Transcribing);
    h
}
/// Las dos mitades del dictado en que algo puede cortarlo.
fn dictating_at(transcribing: bool) -> H {
    if transcribing {
        dictating_transcribing()
    } else {
        let mut h = dictating_listening(false);
        h.step(Event::SpeechStart);
        h
    }
}

/// RF-02.1c (SEC MEDIO, ronda 1): el dictado abre con `Mode::Dictate`, que empieza la frase sin el
/// previo del anillo (audio de antes de pulsar); «Dayana» sigue con `Listen` y su previo.
#[test]
fn dictate_opens_listening_with_start_cue_and_transcribes_with_settings_whisper() {
    let mut h = H::new(false);
    unlocked(&mut h);
    assert_eq!(
        h.step(Event::Dictate),
        vec![
            C::PublishState(P::Listening),
            C::PauseMedia,
            C::Cue(Cue::Start),
            C::SetMode(Mode::Dictate)
        ]
    );
    h.step(Event::SpeechStart);
    assert_eq!(
        h.step(Event::Phrase(audio())),
        vec![
            C::SetMode(Mode::DetectorOnly),
            C::Transcribe {
                audio: audio(),
                local_only: false,
                turn: 1
            },
            C::PublishState(P::Transcribing),
            C::Cue(Cue::End)
        ]
    );
}

#[test]
fn dictate_loads_the_local_helper_only_with_stt_local() {
    for local in [false, true] {
        let mut h = H::new(local);
        unlocked(&mut h);
        let cmds = h.step(Event::Dictate);
        assert_eq!(cmds.contains(&C::StartHelper), local, "{cmds:?}");
    }
}

#[test]
fn dictated_phrase_is_returned_not_enqueued() {
    let mut h = dictating_transcribing();
    let cmds = h.heard("escribe un correo a Ana");
    assert_eq!(
        dictated_all(&cmds),
        vec![ok_text("escribe un correo a Ana")],
        "{cmds:?}"
    );
    assert!(!acts_on_anything(&cmds), "{cmds:?}");
    assert!(!acts_on_anything(&h.all), "{:?}", h.all);
    assert_eq!(h.phase(), P::Idle);
}

/// Lo dictado es texto: «para», «¿estás ahí?», «sí» o un «Dayana» al principio no se vuelven acción.
#[test]
fn dictated_commands_are_text_not_actions() {
    for said in [
        "para",
        "Dayana, para",
        "¿Estás ahí?",
        "Dayana, ¿estás ahí?",
        "sí",
        "no",
        "apaga el equipo",
    ] {
        let mut h = dictating_transcribing();
        let cmds = h.heard(said);
        assert_eq!(dictated_all(&cmds), vec![ok_text(said)], "{said}: {cmds:?}");
        assert!(!acts_on_anything(&h.all), "{said}: {:?}", h.all);
        assert_eq!(h.phase(), P::Idle, "{said}");
    }
}

#[test]
fn dictation_ends_with_end_cue_and_releases_helpers() {
    let mut h = dictating_transcribing();
    let done = h.heard("hola");
    assert!(done.contains(&C::ReleaseHelpers), "{done:?}");
    assert!(done.contains(&C::PublishState(P::Idle)), "{done:?}");
    assert!(done.contains(&C::ResumeMedia), "{done:?}");
    // Un pitido al abrir y uno al cerrar la escucha; ninguno de más (CC-11.15).
    assert_eq!(count(&h.all, &C::Cue(Cue::Start)), 1, "{:?}", h.all);
    assert_eq!(count(&h.all, &C::Cue(Cue::End)), 1, "{:?}", h.all);
    assert_eq!(h.phase(), P::Idle);
}

#[test]
fn nothing_heard_returns_an_error_after_the_listening_deadline() {
    let mut h = H::new(false);
    unlocked(&mut h);
    h.at(0).step(Event::Dictate);
    assert_eq!(
        h.at(7_000).step(Event::Tick),
        vec![],
        "aún dentro del plazo"
    );
    let cmds = h.at(8_001).step(Event::Tick);
    assert_eq!(
        dictated_all(&cmds),
        vec![Err(DictateError::NothingHeard)],
        "{cmds:?}"
    );
    assert!(cmds.contains(&C::Cue(Cue::End)), "{cmds:?}");
    assert!(cmds.contains(&C::ReleaseHelpers), "{cmds:?}");
    assert!(!acts_on_anything(&cmds), "{cmds:?}");
    assert_eq!(h.phase(), P::Idle);
    // Ya acabó: otro tick no repite la respuesta.
    assert_eq!(dictated_all(&h.at(20_000).step(Event::Tick)), vec![]);
}

#[test]
fn a_failed_transcription_ends_the_dictation_with_an_error_and_releases() {
    for (result, want) in [
        (SttError::Empty, DictateError::NothingHeard),
        (SttError::Cancelled, DictateError::Cancelled),
        (SttError::Timeout, DictateError::Failed),
        (SttError::Helper("x".into()), DictateError::Failed),
        // #77: sin memoria, el dictado lo dice aparte (ADR-73); la ventana pone el texto.
        (SttError::NoMemory, DictateError::NoMemory),
    ] {
        let mut h = dictating_transcribing();
        let cmds = h.heard_r(Err(result.clone()));
        assert_eq!(dictated_all(&cmds), vec![Err(want)], "{result:?}: {cmds:?}");
        assert!(cmds.contains(&C::ReleaseHelpers), "{cmds:?}");
        assert!(!acts_on_anything(&cmds), "{cmds:?}");
        assert_eq!(h.phase(), P::Idle);
    }
}

#[test]
fn a_transcription_that_never_returns_ends_the_dictation_at_its_deadline() {
    let mut h = H::new(false);
    unlocked(&mut h);
    h.at(0).step(Event::Dictate);
    h.at(100).step(Event::SpeechStart);
    h.at(1_000).step(Event::Phrase(audio()));
    let cmds = h.at(87_000).step(Event::Tick);
    let all = dictated_all(&cmds);
    assert!(matches!(all.as_slice(), [Err(_)]), "{cmds:?}");
    assert!(cmds.contains(&C::ReleaseHelpers), "{cmds:?}");
    assert_eq!(h.phase(), P::Idle);
}

#[test]
fn a_second_dictation_works_after_the_first_ends() {
    let mut h = dictating_transcribing();
    h.heard("uno");
    let cmds = h.step(Event::Dictate);
    assert!(dictated_all(&cmds).is_empty(), "{cmds:?}");
    assert_eq!(h.phase(), P::Listening);
    h.step(Event::SpeechStart);
    h.step(Event::Phrase(audio()));
    assert_eq!(dictated_all(&h.heard("dos")), vec![ok_text("dos")]);
}

#[test]
fn cancel_during_dictation_returns_cancelled_and_releases() {
    for transcribing in [false, true] {
        let mut h = dictating_at(transcribing);
        let cmds = h.step(Event::Cancel);
        assert_eq!(
            dictated_all(&cmds),
            vec![Err(DictateError::Cancelled)],
            "transcribing={transcribing}: {cmds:?}"
        );
        assert!(cmds.contains(&C::ReleaseHelpers), "{cmds:?}");
        assert_eq!(h.phase(), P::Idle);
        // El texto que llegue tarde ni se devuelve ni se encola.
        let late = h.heard("hola");
        assert!(dictated_all(&late).is_empty(), "{late:?}");
        assert!(!acts_on_anything(&h.all), "{:?}", h.all);
    }
}

/// Cada cosa que cambia el contexto corta el dictado: nunca queda abierto el micrófono ni cargado el
/// Whisper, y la respuesta llega una sola vez.
#[test]
fn lock_meet_mute_wake_and_mic_failures_cut_a_dictation() {
    // Con lo que se publica (lo que ve la isla) tras el corte. `VadFailed` publica `Deaf` como aviso
    // puntual sin dejar la voz sorda (`phase()` vuelve a `Idle`).
    let cuts: [(&str, Event, P); 7] = [
        ("Lock(Locked)", Event::Lock(Locked), P::PausedLocked),
        ("Lock(Unknown)", Event::Lock(Unknown), P::Idle),
        ("Meet(true)", Event::Meet(true), P::Idle),
        ("Muted(true)", Event::Muted(true), P::Muted),
        ("Wake", Event::Wake, P::Idle),
        ("Deaf", Event::Deaf, P::Deaf),
        ("VadFailed", Event::VadFailed, P::Deaf),
    ];
    for transcribing in [false, true] {
        for (name, ev, shown) in &cuts {
            // SEC BAJO (ronda 1): con la frase ya en el Whisper, `Deaf` no la tira (otra prueba).
            if transcribing && *name == "Deaf" {
                continue;
            }
            let mut h = dictating_at(transcribing);
            let cmds = h.step(ev.clone());
            let published = cmds.iter().rev().find_map(|c| match c {
                C::PublishState(p) => Some(*p),
                _ => None,
            });
            assert_eq!(
                published,
                Some(*shown),
                "{name} transcribing={transcribing}: {cmds:?}"
            );
            // Ninguna escucha nueva: ni `SetMode` de escucha ni fase de escucha (sobre todo `Wake`).
            assert!(
                !cmds.iter().any(|c| matches!(
                    c,
                    C::SetMode(Mode::Listen | Mode::Dictate) | C::Cue(Cue::Start)
                )),
                "{name} transcribing={transcribing}: {cmds:?}"
            );
            assert!(
                !matches!(h.phase(), P::Listening | P::Transcribing | P::FollowUp),
                "{name} transcribing={transcribing}: {:?}",
                h.phase()
            );
            assert_eq!(
                dictated_all(&cmds),
                vec![Err(DictateError::Cancelled)],
                "{name} transcribing={transcribing}: {cmds:?}"
            );
            assert!(
                cmds.contains(&C::ReleaseHelpers),
                "{name} transcribing={transcribing}: {cmds:?}"
            );
            assert!(!acts_on_anything(&cmds), "{name}: {cmds:?}");
            // Un `Heard` rezagado no resucita el dictado ni encola nada.
            let late = h.heard("hola");
            assert!(dictated_all(&late).is_empty(), "{name}: {late:?}");
            assert!(!enqueues(&late), "{name}: {late:?}");
        }
    }
}

/// SEC BAJO (ronda 1): `Deaf` con la frase ya entregada al Whisper no tira el dictado; el texto
/// llega. En `Listening` sí lo corta (arriba).
#[test]
fn deaf_while_transcribing_a_dictation_keeps_it() {
    let mut h = dictating_transcribing();
    let cmds = h.step(Event::Deaf);
    assert!(dictated_all(&cmds).is_empty(), "{cmds:?}");
    assert_eq!(h.phase(), P::Transcribing);
    let done = h.heard("hola");
    assert_eq!(dictated_all(&done), vec![ok_text("hola")], "{done:?}");
    assert_eq!(h.phase(), P::Deaf, "la voz sigue sorda al volver al reposo");
}

#[test]
fn approval_during_dictation_cuts_it_and_releases() {
    for transcribing in [false, true] {
        let mut h = dictating_at(transcribing);
        let cmds = h.step(Event::Approval(Some(approval(1))));
        assert_eq!(
            dictated_all(&cmds),
            vec![Err(DictateError::Cancelled)],
            "transcribing={transcribing}: {cmds:?}"
        );
        assert!(cmds.contains(&C::ReleaseHelpers), "{cmds:?}");
        assert!(!acts_on_anything(&cmds), "{cmds:?}");
        assert_eq!(h.phase(), P::Idle);
    }
}

/// RF-05.4 (CC-03.3): una aprobación aparece a mitad del dictado y la frase es «sí». Nada se aprueba,
/// nada se encola y nada se devuelve como texto.
#[test]
fn dictated_yes_never_answers_an_approval() {
    for transcribing in [false, true] {
        for said in ["sí", "Sí, apruébalo", "no"] {
            let mut h = dictating_at(transcribing);
            h.step(Event::Approval(Some(approval(1))));
            // La frase que ya estaba en marcha llega entera: Phrase (ignorada si ya se cortó) y su Heard.
            h.step(Event::Phrase(audio()));
            h.heard(said);
            assert!(!answers_any(&h.all), "{said}: {:?}", h.all);
            assert!(!enqueues(&h.all), "{said}: {:?}", h.all);
            let all = dictated_all(&h.all);
            assert!(
                matches!(all.as_slice(), [Err(_)]),
                "{said} transcribing={transcribing}: {:?}",
                h.all
            );
        }
    }
}

#[test]
fn dictate_with_a_pending_approval_is_busy_and_opens_nothing() {
    let mut h = ready(P::Idle);
    h.step(Event::Approval(Some(approval(1))));
    assert_eq!(h.step(Event::Dictate), busy_only());
    assert_eq!(h.phase(), P::Idle);
    // Sin huella: la aprobación sigue a lo suyo y no hay dictado que cortar.
    assert!(dictated_all(&h.step(Event::Cancel)).is_empty());
}

#[test]
fn dictate_outside_idle_is_busy() {
    for p in [
        P::Listening,
        P::Transcribing,
        P::Thinking, // con turno de voz vivo
        P::Speaking,
        P::FollowUp,
        P::Muted,
        P::PausedLocked,
        P::Deaf,
    ] {
        let mut h = H::new(false);
        if p != P::PausedLocked {
            unlocked(&mut h);
        }
        reach(&mut h, p);
        assert_eq!(h.step(Event::Dictate), busy_only(), "{p:?}");
        assert_eq!(h.phase(), p, "no cambia de fase");
    }
}

#[test]
fn dictate_is_busy_with_meet_an_unknown_lock_or_something_being_said() {
    // Meet en marcha.
    let mut h = ready(P::Idle);
    h.step(Event::Meet(true));
    assert_eq!(h.step(Event::Dictate), busy_only(), "Meet");
    // Pantalla de la que no se sabe nada (falla cerrado).
    let mut h = H::new(false);
    assert_eq!(h.step(Event::Dictate), busy_only(), "bloqueo desconocido");
    // Suena un aviso, una muestra o una respuesta «Con voz».
    for (name, ev) in [
        ("aviso", Event::Announce("Aviso".into())),
        ("muestra", Event::Preview(sample("otra"))),
        ("respuesta", say_ev("Hola")),
    ] {
        let mut h = ready(P::Idle);
        let said = h.step(ev);
        assert!(!said.is_empty(), "{name}: control {said:?}");
        assert_eq!(h.step(Event::Dictate), busy_only(), "{name}");
        assert_eq!(h.phase(), P::Idle, "{name}");
    }
}

#[test]
fn second_dictate_while_one_runs_is_busy() {
    let mut h = dictating_listening(false);
    assert_eq!(h.step(Event::Dictate), busy_only(), "escuchando");
    h.step(Event::SpeechStart);
    h.step(Event::Phrase(audio()));
    assert_eq!(h.step(Event::Dictate), busy_only(), "transcribiendo");
    // El primero sigue su curso y termina bien.
    assert_eq!(dictated_all(&h.heard("hola")), vec![ok_text("hola")]);
}

#[test]
fn a_dictation_never_shows_its_text_in_debug() {
    let secret = "la clave es zanahoria";
    let cmd = C::Dictated(Ok(Dictation::new(secret)));
    for shown in [format!("{cmd:?}"), format!("{:?}", Dictation::new(secret))] {
        assert!(!shown.contains("zanahoria"), "{shown}");
    }
}
