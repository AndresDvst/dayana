#![cfg(target_os = "linux")]
#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje
//! MB-18: el sonido corto que sube al EMPEZAR a escuchar y el que baja al DEJAR de escuchar
//! (CC-11.15, CC-10.3, RF-05.4, CC-03.3). Tabla estado × evento → órdenes, como `voice_loop.rs`, y
//! el ejecutor con el hablante falso.
//!
//! Contrato que fijan estas pruebas:
//! - `dayana::voice::tts::Cue { Start, End }` (`Debug + Clone + Copy + PartialEq`) y
//!   `Command::Cue(Cue)`; `Speaker::cue(&mut self, Cue) -> Fut<Result<(), TtsError>>`.
//! - `Cue::Start` va en la misma tanda que cada `SetMode(Listen)`, justo antes de él y después de
//!   `StopSpeaking`, `CancelOwn`, `StartHelper`, `PublishState` y `PauseMedia`. Ninguna orden
//!   `SetMode(Listen)` sale sin él.
//! - `Cue::End` va después de `SetMode(DetectorOnly)`, `Transcribe`, `ReleaseHelpers` y
//!   `PublishState`, y antes del primer `Speak`/`Preview` (o al final, antes de `ResumeMedia`),
//!   cuando se cierra una escucha por frase, por plazo (también 8 s sin voz) o por `Cancel`. No
//!   suena al silenciar, bloquear ni con `Deaf`.
//! - Un sonido no es un evento: no hay `Event` de «sonido acabado», así que nunca cuenta como
//!   pregunta oída (RF-05.4).

use crate::common;

use std::time::{Duration, Instant};

use common::fake_voice::{FakeTranscriber, SpeakMode, SpeakerCall, heard};
use common::voice_rig::{Opts, Rig, capture_logs, text};
use dayana::daemon::VoiceSample;
use dayana::policy::approval::{ApprovalId, ApprovalKind};
use dayana::voice::capture::Mode;
use dayana::voice::stt::Heard;
use dayana::voice::text::SAY_YES_NO;
use dayana::voice::tts::Cue;
use dayana::voice::voice_loop::{
    Audio, Command, ECHO_GUARD, Event, LISTEN_WINDOW, LockState, Phase, SPEECH_WINDOW,
    VoiceApproval, VoiceLoop, step,
};

use Command as C;
use Phase as P;

struct H {
    lp: VoiceLoop,
    base: Instant,
    ms: u64,
    turn: u64,
}

impl H {
    fn new() -> H {
        H {
            lp: VoiceLoop::new(false),
            base: Instant::now(),
            ms: 0,
            turn: 0,
        }
    }
    fn advance(&mut self, ms: u64) {
        self.ms += ms;
    }
    fn step(&mut self, ev: Event) -> Vec<Command> {
        let now = self.base + Duration::from_millis(self.ms);
        let cmds = step(&mut self.lp, now, ev);
        for c in &cmds {
            if let C::Transcribe { turn, .. } = c {
                self.turn = *turn;
            }
        }
        cmds
    }
    fn heard(&mut self, t: &str) -> Vec<Command> {
        let turn = self.turn;
        self.step(Event::Heard {
            turn,
            result: Ok(Heard {
                text: t.into(),
                no_speech: Some(0.1),
            }),
        })
    }
    fn phase(&self) -> Phase {
        self.lp.phase()
    }
}

fn audio() -> Audio {
    Audio(vec![0.1; 8000])
}

fn pos(cmds: &[Command], c: &Command) -> Option<usize> {
    cmds.iter().position(|x| x == c)
}
fn cues(cmds: &[Command]) -> Vec<Cue> {
    cmds.iter()
        .filter_map(|c| match c {
            C::Cue(q) => Some(*q),
            _ => None,
        })
        .collect()
}
/// `a` está en la lista y va antes que `b`.
fn before(cmds: &[Command], a: &Command, b: &Command) {
    match (pos(cmds, a), pos(cmds, b)) {
        (Some(i), Some(j)) => assert!(i < j, "{a:?} debía ir antes que {b:?}: {cmds:?}"),
        _ => panic!("faltan {a:?} o {b:?}: {cmds:?}"),
    }
}

const START: Command = C::Cue(Cue::Start);
const END: Command = C::Cue(Cue::End);
const LISTEN: Command = C::SetMode(Mode::Listen);
const DETECTOR: Command = C::SetMode(Mode::DetectorOnly);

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
    let turn = h.turn;
    h.step(Event::Enqueued {
        turn,
        result: Ok(()),
    });
    assert_eq!(h.phase(), P::Thinking);
}
fn to_speaking(h: &mut H) {
    to_thinking(h);
    let turn = h.turn;
    h.step(Event::Reply {
        turn,
        result: Ok("Listo".into()),
    });
    assert_eq!(h.phase(), P::Speaking);
}
fn to_followup(h: &mut H) {
    to_speaking(h);
    h.advance(1000);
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
        P::Deaf => {
            h.step(Event::Deaf);
        }
    }
    assert_eq!(h.phase(), p);
}

fn aid(n: u64) -> ApprovalId {
    ApprovalId::new(n).expect("id no nulo")
}
fn approval(n: u64) -> VoiceApproval {
    VoiceApproval {
        id: aid(n),
        kind: ApprovalKind::Normal,
        title: "Mover un archivo".into(),
        action_line: "De /tmp/a a /tmp/b".into(),
        voice_ok: true,
    }
}

// ---- empezar a escuchar ----

#[test]
fn dayana_en_reposo_suena_el_de_empezar_tras_pausar_la_musica_y_antes_de_escuchar() {
    let mut h = H::new();
    let cmds = h.step(Event::Wake);
    assert_eq!(cues(&cmds), vec![Cue::Start], "{cmds:?}");
    before(&cmds, &C::PauseMedia, &START);
    before(&cmds, &START, &LISTEN);
    assert_eq!(h.phase(), P::Listening);
}

#[test]
fn dayana_en_cada_estado_que_abre_la_escucha_suena_una_vez_y_antes_de_escuchar() {
    for p in [P::Thinking, P::Speaking, P::Transcribing, P::FollowUp] {
        let mut h = H::new();
        reach(&mut h, p);
        let cmds = h.step(Event::Wake);
        assert_eq!(cues(&cmds), vec![Cue::Start], "{p:?}: {cmds:?}");
        before(&cmds, &START, &LISTEN);
        match p {
            P::Speaking => before(&cmds, &C::StopSpeaking, &START),
            P::Thinking => {
                let own = cmds
                    .iter()
                    .position(|c| matches!(c, C::CancelOwn { .. }))
                    .expect("cancela la petición");
                assert!(own < pos(&cmds, &START).expect("suena"), "{cmds:?}");
            }
            _ => {}
        }
        assert_eq!(h.phase(), P::Listening, "{p:?}");
    }
}

#[test]
fn donde_no_se_escucha_no_suena_nada() {
    // Silenciada, en pausa por bloqueo y ya escuchando: «Dayana» no abre nada.
    for p in [P::Muted, P::PausedLocked, P::Listening] {
        let mut h = H::new();
        reach(&mut h, p);
        let cmds = h.step(Event::Wake);
        assert!(cues(&cmds).is_empty(), "{p:?}: {cmds:?}");
    }
}

/// AR-03: lo que nombra a Dayana suena con «la asistente», así que «Dayana» lo corta y escucha, con
/// su sonido de empezar, como cualquier otra voz suya (RF-08.1).
#[test]
fn un_wake_sobre_algo_que_nombra_a_dayana_corta_y_suena_el_de_empezar() {
    let mut h = H::new();
    h.step(Event::Lock(LockState::Unlocked));
    h.step(Event::Announce("Dayana, tienes una reunión".into()));
    let cmds = h.step(Event::Wake);
    assert_eq!(cues(&cmds), vec![Cue::Start], "aviso: {cmds:?}");
    assert!(cmds.contains(&C::StopSpeaking), "aviso: {cmds:?}");
    let mut h = H::new();
    to_speaking(&mut h);
    h.step(Event::SentenceStarted("Dayana, ya terminé".into()));
    let cmds = h.step(Event::Wake);
    assert_eq!(cues(&cmds), vec![Cue::Start], "respuesta: {cmds:?}");
    assert!(cmds.contains(&C::StopSpeaking), "respuesta: {cmds:?}");
}

#[test]
fn en_la_conversacion_seguida_suena_el_de_empezar_cada_vez_que_se_abre_el_seguimiento() {
    let mut h = H::new();
    to_speaking(&mut h);
    h.advance(1000);
    let cmds = h.step(Event::SpeechDone);
    assert_eq!(h.phase(), P::FollowUp);
    assert_eq!(cues(&cmds), vec![Cue::Start], "{cmds:?}");
    before(&cmds, &START, &LISTEN);
}

#[test]
fn si_el_seguimiento_no_abre_la_escucha_no_suena() {
    // Sorda: no hay seguimiento.
    let mut h = H::new();
    to_speaking(&mut h);
    h.step(Event::Deaf);
    let cmds = h.step(Event::SpeechDone);
    assert!(cues(&cmds).is_empty(), "sorda: {cmds:?}");
    // Pantalla bloqueada a mitad de la respuesta: no se escucha (D-6).
    let mut h = H::new();
    to_speaking(&mut h);
    h.step(Event::Lock(LockState::Locked));
    let cmds = h.step(Event::SpeechDone);
    assert!(cues(&cmds).is_empty(), "bloqueada: {cmds:?}");
}

#[test]
fn durante_meet_suena_igual() {
    let mut h = H::new();
    h.step(Event::Meet(true));
    let cmds = h.step(Event::Wake);
    assert_eq!(cues(&cmds), vec![Cue::Start], "{cmds:?}");
    before(&cmds, &START, &LISTEN);
    h.step(Event::SpeechStart);
    let cmds = h.step(Event::Phrase(audio()));
    assert_eq!(cues(&cmds), vec![Cue::End], "{cmds:?}");
}

// ---- antes del «sí / no» ----

#[test]
fn con_la_pregunta_sin_oir_se_dice_primero_y_el_sonido_va_al_abrir_la_escucha_despues() {
    let mut h = H::new();
    h.step(Event::Lock(LockState::Unlocked));
    h.step(Event::Approval(Some(approval(1))));
    let cmds = h.step(Event::Wake);
    assert!(cmds.iter().any(|c| matches!(c, C::Speak(_))), "{cmds:?}");
    assert!(!cmds.contains(&LISTEN), "{cmds:?}");
    assert!(
        cues(&cmds).is_empty(),
        "antes de la pregunta no suena: {cmds:?}"
    );
    assert_eq!(h.phase(), P::Speaking);
    h.advance(1000);
    let cmds = h.step(Event::SpeechDone);
    assert_eq!(h.phase(), P::FollowUp);
    assert_eq!(cues(&cmds), vec![Cue::Start], "{cmds:?}");
    before(&cmds, &START, &LISTEN);
}

#[test]
fn con_la_pregunta_ya_oida_dayana_suena_y_escucha_sin_repetirla() {
    let mut h = H::new();
    h.step(Event::Lock(LockState::Unlocked));
    to_thinking(&mut h);
    h.step(Event::Approval(Some(approval(1))));
    assert_eq!(h.phase(), P::Speaking, "Dayana dice la pregunta");
    h.advance(1000);
    h.step(Event::SpeechDone);
    assert_eq!(h.phase(), P::FollowUp);
    let cmds = h.step(Event::Wake);
    assert!(!cmds.iter().any(|c| matches!(c, C::Speak(_))), "{cmds:?}");
    assert_eq!(cues(&cmds), vec![Cue::Start], "{cmds:?}");
    before(&cmds, &START, &LISTEN);
}

#[test]
fn una_respuesta_poco_clara_repite_di_si_o_no_y_suena_al_volver_a_escuchar() {
    let mut h = H::new();
    h.step(Event::Lock(LockState::Unlocked));
    to_thinking(&mut h);
    h.step(Event::Approval(Some(approval(1))));
    h.advance(1000);
    h.step(Event::SpeechDone);
    h.advance(ECHO_GUARD.as_millis() as u64);
    h.step(Event::SpeechStart);
    h.step(Event::Phrase(audio()));
    let cmds = h.heard("quizás");
    assert!(cmds.contains(&C::Speak(SAY_YES_NO.to_string())), "{cmds:?}");
    assert!(
        cues(&cmds).is_empty(),
        "antes de «di sí o no» no suena: {cmds:?}"
    );
    h.advance(1000);
    let cmds = h.step(Event::SpeechDone);
    assert_eq!(cues(&cmds), vec![Cue::Start], "{cmds:?}");
    before(&cmds, &START, &LISTEN);
}

/// RF-05.4: el sonido no es una pregunta oída. Una pregunta que no sonó entera no se contesta,
/// aunque ya haya sonado el de empezar a escuchar de otra vuelta.
#[test]
fn un_sonido_nunca_cuenta_como_pregunta_oida() {
    let mut h = H::new();
    h.step(Event::Lock(LockState::Unlocked));
    h.step(Event::Approval(Some(approval(1))));
    let cmds = h.step(Event::Wake); // dice la pregunta
    assert!(cues(&cmds).is_empty(), "{cmds:?}");
    h.step(Event::SpeechFailed); // no sonó entera
    assert_eq!(h.phase(), P::Idle);
    // «Dayana» otra vez: se repite la pregunta, sin sonido ni escucha.
    let cmds = h.step(Event::Wake);
    assert!(cmds.iter().any(|c| matches!(c, C::Speak(_))), "{cmds:?}");
    assert!(cues(&cmds).is_empty(), "{cmds:?}");
    // Entera esta vez: ahora sí se abre la escucha, y un «sí» contesta.
    h.advance(1000);
    h.step(Event::SpeechDone);
    h.advance(ECHO_GUARD.as_millis() as u64);
    h.step(Event::SpeechStart);
    let phrase = h.step(Event::Phrase(audio()));
    assert_eq!(cues(&phrase), vec![Cue::End], "{phrase:?}");
    let cmds = h.heard("sí");
    assert!(
        cmds.iter()
            .any(|c| matches!(c, C::Answer { approve: true, .. })),
        "{cmds:?}"
    );
}

// ---- dejar de escuchar ----

#[test]
fn al_cerrarse_la_frase_suena_el_de_dejar_despues_de_cerrar_la_escucha() {
    let mut h = H::new();
    to_listening(&mut h);
    h.step(Event::SpeechStart);
    let cmds = h.step(Event::Phrase(audio()));
    assert_eq!(cues(&cmds), vec![Cue::End], "{cmds:?}");
    before(&cmds, &DETECTOR, &END);
}

#[test]
fn al_vencer_el_plazo_suena_el_de_dejar_tambien_sin_haber_hablado() {
    // 8 s sin voz tras «Dayana».
    let mut h = H::new();
    to_listening(&mut h);
    h.advance(LISTEN_WINDOW.as_millis() as u64);
    let cmds = h.step(Event::Tick);
    assert_eq!(h.phase(), P::Idle);
    assert_eq!(cues(&cmds), vec![Cue::End], "8 s sin voz: {cmds:?}");
    before(&cmds, &DETECTOR, &END);
    // 8 s sin voz en el seguimiento.
    let mut h = H::new();
    to_followup(&mut h);
    h.advance(LISTEN_WINDOW.as_millis() as u64);
    let cmds = h.step(Event::Tick);
    assert_eq!(cues(&cmds), vec![Cue::End], "seguimiento: {cmds:?}");
    before(&cmds, &DETECTOR, &END);
    // Frase empezada que no se cerró: plazo de seguridad.
    let mut h = H::new();
    to_listening(&mut h);
    h.step(Event::SpeechStart);
    h.advance(SPEECH_WINDOW.as_millis() as u64);
    let cmds = h.step(Event::Tick);
    assert_eq!(cues(&cmds), vec![Cue::End], "frase abierta: {cmds:?}");
    before(&cmds, &DETECTOR, &END);
}

#[test]
fn cancelar_mientras_se_escucha_suena_el_de_dejar_y_en_los_demas_estados_nada() {
    for p in [P::Listening, P::FollowUp] {
        let mut h = H::new();
        reach(&mut h, p);
        let cmds = h.step(Event::Cancel);
        assert_eq!(cues(&cmds), vec![Cue::End], "{p:?}: {cmds:?}");
        before(&cmds, &DETECTOR, &END);
    }
    for p in [P::Idle, P::Transcribing, P::Thinking, P::Speaking, P::Muted] {
        let mut h = H::new();
        reach(&mut h, p);
        let cmds = h.step(Event::Cancel);
        assert!(cues(&cmds).is_empty(), "{p:?}: {cmds:?}");
    }
}

#[test]
fn silenciar_bloquear_o_quedarse_sordo_no_suenan() {
    for p in [P::Listening, P::FollowUp] {
        for ev in [
            Event::Muted(true),
            Event::Lock(LockState::Locked),
            Event::Deaf,
            Event::VadFailed,
            Event::Recovered,
        ] {
            let mut h = H::new();
            reach(&mut h, p);
            let cmds = h.step(ev.clone());
            assert!(cues(&cmds).is_empty(), "{p:?} + {ev:?}: {cmds:?}");
        }
    }
    // Y al salir del silencio o de la pausa tampoco.
    let mut h = H::new();
    h.step(Event::Muted(true));
    assert!(cues(&h.step(Event::Muted(false))).is_empty());
    let mut h = H::new();
    h.step(Event::Lock(LockState::Locked));
    assert!(cues(&h.step(Event::Lock(LockState::Unlocked))).is_empty());
}

// ---- el sonido no retrasa nada (R 1, SF M3) ----

#[test]
fn el_de_empezar_va_tras_publicar_escuchando_y_arrancar_el_ayudante() {
    for stt_local in [false, true] {
        let mut h = H {
            lp: VoiceLoop::new(stt_local),
            ..H::new()
        };
        let cmds = h.step(Event::Wake);
        before(&cmds, &C::PublishState(P::Listening), &START);
        if stt_local {
            before(&cmds, &C::StartHelper, &START);
        }
        assert_eq!(
            cmds.last(),
            Some(&LISTEN),
            "suena y enseguida escucha: {cmds:?}"
        );
        // Seguimiento: la isla ya marca «escuchando» cuando suena.
        let mut h = H::new();
        to_speaking(&mut h);
        h.advance(1000);
        let cmds = h.step(Event::SpeechDone);
        before(&cmds, &C::PublishState(P::FollowUp), &START);
        assert_eq!(cmds.last(), Some(&LISTEN), "{cmds:?}");
    }
}

#[test]
fn el_de_dejar_va_tras_transcribir_y_publicar() {
    let mut h = H::new();
    to_listening(&mut h);
    h.step(Event::SpeechStart);
    let cmds = h.step(Event::Phrase(audio()));
    let transcribe = cmds
        .iter()
        .position(|c| matches!(c, C::Transcribe { .. }))
        .expect("transcribe");
    let end = pos(&cmds, &END).expect("suena");
    assert!(transcribe < end, "{cmds:?}");
    before(&cmds, &C::PublishState(P::Transcribing), &END);
    assert_eq!(cmds.last(), Some(&END), "{cmds:?}");
}

#[test]
fn al_volver_al_reposo_el_de_dejar_va_tras_soltar_y_publicar_y_antes_de_la_musica() {
    let mut h = H::new();
    to_listening(&mut h);
    h.advance(LISTEN_WINDOW.as_millis() as u64);
    let cmds = h.step(Event::Tick);
    before(&cmds, &C::ReleaseHelpers, &END);
    before(&cmds, &C::PublishState(P::Idle), &END);
    before(&cmds, &END, &C::ResumeMedia);
}

#[test]
fn si_la_tanda_habla_el_de_dejar_va_antes_de_lo_que_se_dice() {
    // Una aprobación llega en el seguimiento: se cierra la escucha y se dice la pregunta.
    let mut h = H::new();
    h.step(Event::Lock(LockState::Unlocked));
    to_followup(&mut h);
    let cmds = h.step(Event::Approval(Some(approval(1))));
    assert_eq!(h.phase(), P::Speaking, "{cmds:?}");
    assert_eq!(cues(&cmds), vec![Cue::End], "{cmds:?}");
    before(&cmds, &DETECTOR, &END);
    let speak = cmds
        .iter()
        .position(|c| matches!(c, C::Speak(_)))
        .expect("habla");
    assert!(pos(&cmds, &END).expect("suena") < speak, "{cmds:?}");
}

// ---- invariante sobre todas las combinaciones ----

/// Cada `SetMode(Listen)` lleva su `Cue(Start)` delante en la tanda y ningún `Cue(Start)` sale
/// sin él; `Cue(End)` solo sale tras `SetMode(DetectorOnly)` y desde una escucha abierta. Y al revés:
/// toda escucha que se cierra sin silenciar, bloquear ni fallar el micrófono suena una vez.
#[test]
fn el_sonido_acompana_siempre_a_abrir_y_a_cerrar_la_escucha() {
    let phases = [
        P::Idle,
        P::Listening,
        P::Transcribing,
        P::Thinking,
        P::Speaking,
        P::FollowUp,
        P::Muted,
        P::PausedLocked,
    ];
    let events = |turn: u64| {
        vec![
            Event::Wake,
            Event::SpeechStart,
            Event::Phrase(audio()),
            Event::SpeechDiscarded,
            Event::SpeechDone,
            Event::SpeechFailed,
            Event::Tick,
            Event::Cancel,
            Event::Muted(true),
            Event::Muted(false),
            Event::Lock(LockState::Locked),
            Event::Lock(LockState::Unlocked),
            Event::Deaf,
            Event::VadFailed,
            Event::Recovered,
            Event::Meet(true),
            Event::Meet(false),
            Event::Approval(Some(approval(1))),
            Event::Approval(None),
            Event::Announce("Batería al 20 %".into()),
            Event::SayReply("Hecho".into()),
            Event::Preview(sample()),
            Event::Heard {
                turn,
                result: Ok(Heard {
                    text: "sí".into(),
                    no_speech: Some(0.1),
                }),
            },
            Event::Enqueued {
                turn,
                result: Ok(()),
            },
            Event::Reply {
                turn,
                result: Ok("Listo".into()),
            },
            Event::SentenceStarted("Listo".into()),
        ]
    };
    // Con la pantalla en `Unknown` y desbloqueada; y con una aprobación pendiente de antes.
    for (unlocked, pending) in [(false, false), (true, false), (true, true)] {
        for p in phases {
            for (i, ev) in events(0).into_iter().enumerate() {
                let mut h = H::new();
                if unlocked {
                    h.step(Event::Lock(LockState::Unlocked));
                }
                if pending {
                    h.step(Event::Approval(Some(approval(9))));
                    h.advance(1000);
                    // Si la pregunta empezó a sonar, que acabe y se oiga entera antes de seguir.
                    if h.phase() == P::Speaking {
                        h.step(Event::SpeechDone);
                        h.advance(LISTEN_WINDOW.as_millis() as u64);
                        h.step(Event::Tick);
                    }
                }
                if !pending {
                    reach(&mut h, p);
                } else if !try_reach(&mut h, p) {
                    continue;
                }
                h.advance(60_000); // todos los plazos vencidos
                // Los eventos de turno van con el número vigente, para que no se descarten.
                let ev = match ev {
                    Event::Heard { result, .. } => Event::Heard {
                        turn: h.turn,
                        result,
                    },
                    Event::Enqueued { result, .. } => Event::Enqueued {
                        turn: h.turn,
                        result,
                    },
                    Event::Reply { result, .. } => Event::Reply {
                        turn: h.turn,
                        result,
                    },
                    ev => ev,
                };
                let listening_before = matches!(h.phase(), P::Listening | P::FollowUp);
                let mic_trouble = matches!(
                    ev,
                    Event::Deaf
                        | Event::VadFailed
                        | Event::Recovered
                        | Event::Muted(true)
                        | Event::Lock(LockState::Locked)
                );
                let cmds = h.step(ev.clone());
                let listening_after = matches!(h.phase(), P::Listening | P::FollowUp);
                let ctx = format!(
                    "unlocked={unlocked} pending={pending} {p:?} + {ev:?} (#{i}): {cmds:?}"
                );
                let starts = cues(&cmds).iter().filter(|c| **c == Cue::Start).count();
                let listens = cmds.iter().filter(|c| **c == LISTEN).count();
                assert_eq!(starts, listens, "{ctx}");
                if listens == 1 {
                    before(&cmds, &START, &LISTEN);
                }
                let ends = cues(&cmds).iter().filter(|c| **c == Cue::End).count();
                assert!(ends <= 1, "{ctx}");
                if ends == 1 {
                    assert!(listening_before, "End sin escucha abierta: {ctx}");
                    before(&cmds, &DETECTOR, &END);
                    assert!(
                        !cmds.contains(&C::CloseMic),
                        "End al cerrar el micrófono: {ctx}"
                    );
                    if let Some(speak) = cmds
                        .iter()
                        .position(|c| matches!(c, C::Speak(_) | C::Preview { .. }))
                    {
                        assert!(pos(&cmds, &END).expect("suena") < speak, "{ctx}");
                    }
                }
                // La inversa: una escucha que se cierra por su curso suena exactamente una vez.
                if listening_before
                    && !listening_after
                    && !mic_trouble
                    && !cmds.contains(&C::CloseMic)
                {
                    assert_eq!(ends, 1, "escucha cerrada sin sonido: {ctx}");
                }
            }
        }
    }
}

/// Como [`reach`], para cuando hay una aprobación pendiente: `false` si esa fase no se alcanza así.
fn try_reach(h: &mut H, p: Phase) -> bool {
    let ok = match p {
        P::Idle | P::Muted | P::PausedLocked => true,
        P::Listening | P::FollowUp => {
            h.step(Event::Wake);
            if h.phase() == P::Speaking {
                h.advance(1000);
                h.step(Event::SpeechDone);
            }
            if p == P::Listening && h.phase() == P::FollowUp {
                return false;
            }
            true
        }
        _ => return false,
    };
    match p {
        P::Muted => {
            h.step(Event::Muted(true));
        }
        P::PausedLocked => {
            h.step(Event::Lock(LockState::Locked));
        }
        _ => {}
    }
    ok && h.phase() == p
}

fn sample() -> VoiceSample {
    VoiceSample {
        voice: "otra".into(),
        length_scale: 1.25,
        noise_scale: 0.5,
        noise_w: 0.75,
    }
}

// ====================================================================================
// El ejecutor, con el hablante falso (sin audio ni `pw-play` reales)
// ====================================================================================

const HELLO: &str = "Hola, ¿en qué te ayudo?";
/// El campo fijo de los avisos del sonido (SF M1): así no vale cualquier `WARN`.
const SOUND_MARK: &str = "marca=\"sonido\"";

fn cue_calls(rig: &Rig) -> Vec<SpeakerCall> {
    rig.calls()
        .into_iter()
        .filter(|c| matches!(c, SpeakerCall::Cue(_)))
        .collect()
}

/// Al decir «Dayana» el hablante reproduce el de empezar una vez, y no se carga ni se suelta Piper.
#[tokio::test]
async fn the_executor_plays_the_start_cue_once_without_loading_piper() {
    let mut rig = Rig::start(Opts::new(vec![], FakeTranscriber::new(vec![]))).await;
    rig.wake_and_listen().await;
    assert_eq!(
        rig.calls(),
        vec![SpeakerCall::Cue(Cue::Start)],
        "ni `speak` ni `release` por un sonido"
    );
}

/// Frase -> el de dejar de escuchar, antes de la respuesta hablada y sin pasar por Piper.
#[tokio::test]
async fn the_executor_plays_the_end_cue_when_the_phrase_closes_and_before_the_reply() {
    let local = FakeTranscriber::new(vec![Ok(heard("dime algo"))]);
    let mut opts = Opts::new(vec![text(HELLO)], local);
    // La respuesta no acaba sola: con su `SpeechDone` se abriría el seguimiento, que suena otra vez.
    opts.speaker = SpeakMode::Manual;
    let mut rig = Rig::start(opts).await;
    rig.wake_and_listen().await;
    rig.mic.phrase();
    rig.until_speaks(1).await;
    let calls = rig.calls();
    let end = calls
        .iter()
        .position(|c| *c == SpeakerCall::Cue(Cue::End))
        .expect("suena el de dejar de escuchar");
    let speak = calls
        .iter()
        .position(|c| matches!(c, SpeakerCall::Speak(_)))
        .expect("habla");
    assert!(end < speak, "{calls:?}");
    assert_eq!(
        cue_calls(&rig),
        vec![SpeakerCall::Cue(Cue::Start), SpeakerCall::Cue(Cue::End)]
    );
}

/// Si el sonido falla, la escucha se abre igual y queda un `warn!`.
#[tokio::test]
async fn a_failing_cue_does_not_block_listening_and_leaves_a_warn() {
    let (_guard, log) = capture_logs();
    let mut opts = Opts::new(vec![], FakeTranscriber::new(vec![]));
    opts.speaker = SpeakMode::CueFailing;
    let mut rig = Rig::start(opts).await;
    rig.wake_and_listen().await; // `listen_ready` espera al modo `Listen` del hilo de audio
    rig.until("un warn! del sonido", || {
        log.text()
            .lines()
            .any(|l| l.contains("WARN") && l.contains(SOUND_MARK))
    })
    .await;
}

/// Un sonido colgado pasa su plazo (1 s como mucho): la escucha se abre y queda un `warn!`.
#[tokio::test]
async fn a_hanging_cue_hits_its_deadline_and_listening_still_opens() {
    let (_guard, log) = capture_logs();
    let mut opts = Opts::new(vec![], FakeTranscriber::new(vec![]));
    opts.speaker = SpeakMode::CueHanging;
    let mut rig = Rig::start(opts).await;
    rig.wake_and_listen().await;
    rig.until("un warn! del plazo del sonido", || {
        log.text()
            .lines()
            .any(|l| l.contains("WARN") && l.contains(SOUND_MARK))
    })
    .await;
}

/// PT M4: con la respuesta que acaba sola, el hablante oye `Start`, `End`, la respuesta y el
/// `Start` del seguimiento, por ese orden: el sonido nunca se pisa con lo que se dice.
#[tokio::test]
async fn the_executor_plays_start_end_the_reply_and_then_the_follow_up_start() {
    let local = FakeTranscriber::new(vec![Ok(heard("dime algo"))]);
    let mut rig = Rig::start(Opts::new(vec![text(HELLO)], local)).await;
    rig.wake_and_listen().await;
    rig.mic.phrase();
    rig.until("el sonido del seguimiento", || cue_calls(&rig).len() >= 3)
        .await;
    let calls: Vec<SpeakerCall> = rig
        .calls()
        .into_iter()
        .filter(|c| matches!(c, SpeakerCall::Cue(_) | SpeakerCall::Speak(_)))
        .collect();
    assert!(
        matches!(
            calls.as_slice(),
            [
                SpeakerCall::Cue(Cue::Start),
                SpeakerCall::Cue(Cue::End),
                SpeakerCall::Speak(_),
                SpeakerCall::Cue(Cue::Start),
                ..
            ]
        ),
        "{calls:?}"
    );
}

/// PT M5: durante Meet suenan igual (P2).
#[tokio::test]
async fn the_executor_plays_both_cues_during_meet() {
    let local = FakeTranscriber::new(vec![Ok(heard("dime algo"))]);
    let mut opts = Opts::new(vec![text(HELLO)], local);
    opts.speaker = SpeakMode::Manual;
    let mut rig = Rig::start(opts).await;
    rig.meet.send(true).expect("receptor vivo");
    tokio::time::sleep(Duration::from_millis(100)).await;
    rig.wake_and_listen().await;
    rig.mic.phrase();
    rig.until("el sonido de dejar de escuchar", || {
        cue_calls(&rig).len() >= 2
    })
    .await;
    assert_eq!(
        cue_calls(&rig),
        vec![SpeakerCall::Cue(Cue::Start), SpeakerCall::Cue(Cue::End)]
    );
}

// ---- AR-03: un «Dayana» que corta su propia voz no deja pasar un «sí» (RF-05.4, RF-08.1) ----
//
// Contrato: cuando un `Wake` corta la voz de Dayana (en `Speaking`, o en `Idle` con avisos
// sonando) con una aprobación pendiente, la pregunta que ya sonó deja de contar (`asked = None`):
// el `Wake` repite la pregunta entera (`StopSpeaking` + `Speak(pregunta)`, sin `SetMode(Listen)`
// ni `Cue(Start)`) y ningún «sí» posterior sale como `Command::Answer`.

fn answers(cmds: &[Command]) -> Vec<&Command> {
    cmds.iter()
        .filter(|c| matches!(c, C::Answer { .. }))
        .collect()
}

/// Pregunta de la aprobación 1 dicha entera y oída: `asked == id`, en `FollowUp`, desbloqueada.
/// Devuelve el texto de la pregunta.
fn question_heard(h: &mut H) -> String {
    h.step(Event::Lock(LockState::Unlocked));
    h.step(Event::Approval(Some(approval(1))));
    let cmds = h.step(Event::Wake);
    let q = cmds
        .iter()
        .find_map(|c| match c {
            C::Speak(t) => Some(t.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("el Wake debía decir la pregunta: {cmds:?}"));
    h.step(Event::SentenceStarted(q.clone()));
    h.advance(1000);
    h.step(Event::SpeechDone);
    assert_eq!(h.phase(), P::FollowUp);
    q
}

/// Después del `Wake`, lo que haría quien dice «sí»: ninguna orden puede ser `Answer`.
fn say_yes_after_wake(h: &mut H) -> Vec<Command> {
    h.advance(ECHO_GUARD.as_millis() as u64);
    let mut all = h.step(Event::SpeechStart);
    all.extend(h.step(Event::Phrase(audio())));
    all.extend(h.heard("sí, apruébalo"));
    all
}

#[test]
fn ar03_a_un_aviso_sin_el_nombre_y_un_wake_no_dejan_aprobar_y_se_repite_la_pregunta() {
    let mut h = H::new();
    let q = question_heard(&mut h);
    // El seguimiento caduca: reposo, con la aprobación aún pendiente y la pregunta ya oída.
    h.advance(LISTEN_WINDOW.as_millis() as u64 + 1);
    h.step(Event::Tick);
    assert_eq!(h.phase(), P::Idle);
    // Un aviso que dice «sí, apruébalo».
    let cmds = h.step(Event::Announce("sí, apruébalo".into()));
    assert!(cmds.contains(&C::Speak("sí, apruébalo".into())), "{cmds:?}");
    // El detector se dispara con la propia voz de Dayana.
    let wake = h.step(Event::Wake);
    let after = say_yes_after_wake(&mut h);
    assert!(
        answers(&wake).is_empty() && answers(&after).is_empty(),
        "la voz de Dayana aprobó: {wake:?} / {after:?}"
    );
    assert!(wake.contains(&C::StopSpeaking), "{wake:?}");
    assert!(wake.contains(&C::Speak(q)), "repite la pregunta: {wake:?}");
    assert!(!wake.contains(&LISTEN), "no abre la escucha: {wake:?}");
    assert!(cues(&wake).is_empty(), "sin sonido de empezar: {wake:?}");
    assert_eq!(h.phase(), P::Speaking);
}

#[test]
fn ar03_b_una_reply_de_voz_y_un_wake_no_dejan_aprobar_y_se_repite_la_pregunta() {
    let mut h = H::new();
    h.step(Event::Lock(LockState::Unlocked));
    to_thinking(&mut h);
    let turn = h.turn;
    // La aprobación llega con el turno en vuelo: se dice la pregunta y se oye entera.
    let cmds = h.step(Event::Approval(Some(approval(1))));
    let q = cmds
        .iter()
        .find_map(|c| match c {
            C::Speak(t) => Some(t.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("la aprobación debía decirse: {cmds:?}"));
    h.advance(1000);
    h.step(Event::SpeechDone);
    assert_eq!(h.phase(), P::FollowUp);
    // Nadie habla: reposo, con el turno aún vivo. Su `Reply` llega y se dice: `Speaking`.
    h.advance(LISTEN_WINDOW.as_millis() as u64 + 1);
    h.step(Event::Tick);
    assert_eq!(h.phase(), P::Idle);
    h.step(Event::Reply {
        turn,
        result: Ok("sí, apruébalo".into()),
    });
    assert_eq!(h.phase(), P::Speaking);
    // El detector se dispara con esa voz.
    let wake = h.step(Event::Wake);
    let after = say_yes_after_wake(&mut h);
    assert!(
        answers(&wake).is_empty() && answers(&after).is_empty(),
        "la voz de Dayana aprobó: {wake:?} / {after:?}"
    );
    assert!(wake.contains(&C::StopSpeaking), "{wake:?}");
    assert!(wake.contains(&C::Speak(q)), "repite la pregunta: {wake:?}");
    assert!(!wake.contains(&LISTEN), "no abre la escucha: {wake:?}");
    assert!(cues(&wake).is_empty(), "sin sonido de empezar: {wake:?}");
    assert_eq!(h.phase(), P::Speaking);
}

/// Control (pasa también hoy): contestar a la pregunta oída entera sigue aprobando.
#[test]
fn ar03_control_tras_repetir_la_pregunta_entera_un_si_aprueba() {
    let mut h = H::new();
    let q = question_heard(&mut h);
    h.advance(LISTEN_WINDOW.as_millis() as u64 + 1);
    h.step(Event::Tick);
    h.step(Event::Announce("Batería al 20 %".into()));
    h.step(Event::Wake);
    // Con la defensa, el `Wake` repite la pregunta y hay que dejarla acabar; sin ella, ya escucha.
    if h.phase() == P::Speaking {
        h.step(Event::SentenceStarted(q));
        h.advance(1000);
        h.step(Event::SpeechDone);
        assert_eq!(h.phase(), P::FollowUp);
    }
    let after = say_yes_after_wake(&mut h);
    assert_eq!(
        answers(&after),
        vec![&C::Answer {
            id: aid(1),
            approve: true
        }],
        "{after:?}"
    );
}

/// Control RF-08.1: sin aprobación pendiente, «Dayana» sigue cortando la voz y abre la escucha.
#[test]
fn ar03_control_sin_aprobacion_el_wake_corta_y_escucha() {
    // En `Speaking`.
    let mut h = H::new();
    to_speaking(&mut h);
    let cmds = h.step(Event::Wake);
    assert!(cmds.contains(&C::StopSpeaking), "{cmds:?}");
    assert!(cmds.contains(&LISTEN), "{cmds:?}");
    assert_eq!(cues(&cmds), vec![Cue::Start], "{cmds:?}");
    assert_eq!(h.phase(), P::Listening);
    // En `Idle` con un aviso sonando.
    let mut h = H::new();
    h.step(Event::Announce("Batería al 20 %".into()));
    let cmds = h.step(Event::Wake);
    assert!(cmds.contains(&C::StopSpeaking), "{cmds:?}");
    assert!(cmds.contains(&LISTEN), "{cmds:?}");
    assert_eq!(cues(&cmds), vec![Cue::Start], "{cmds:?}");
    assert_eq!(h.phase(), P::Listening);
}

// ---- AR-03 (SEC MEDIO 1): un «Dayana» justo después de que acabe su propia voz ----
//
// Contrato: si un `Wake` llega menos de `SELF_ECHO_WINDOW` (1,5 s) después del `SpeechDone` o
// `SpeechFailed` de la propia voz, pudo ser su eco: con la pregunta ya oída, deja de contar y se
// repite entera antes de escuchar. Pasado ese margen, «Dayana» abre la escucha como siempre.

/// Pregunta oída; luego Dayana dice otra cosa («sí, apruébalo»), que acaba entera. `follow_up`:
/// lo dice como `Reply` de su turno y queda en `FollowUp`; si no, como aviso en reposo.
fn other_speech_done_after_the_question(h: &mut H, follow_up: bool) -> String {
    if follow_up {
        h.step(Event::Lock(LockState::Unlocked));
        to_thinking(h);
        let turn = h.turn;
        let cmds = h.step(Event::Approval(Some(approval(1))));
        let q = cmds
            .iter()
            .find_map(|c| match c {
                C::Speak(t) => Some(t.clone()),
                _ => None,
            })
            .unwrap_or_else(|| panic!("la aprobación debía decirse: {cmds:?}"));
        h.advance(1000);
        h.step(Event::SpeechDone);
        h.advance(LISTEN_WINDOW.as_millis() as u64 + 1);
        h.step(Event::Tick);
        assert_eq!(h.phase(), P::Idle);
        h.step(Event::Reply {
            turn,
            result: Ok("sí, apruébalo".into()),
        });
        assert_eq!(h.phase(), P::Speaking);
        h.advance(2000);
        h.step(Event::SpeechDone);
        assert_eq!(h.phase(), P::FollowUp);
        q
    } else {
        let q = question_heard(h);
        h.advance(LISTEN_WINDOW.as_millis() as u64 + 1);
        h.step(Event::Tick);
        h.step(Event::Announce("sí, apruébalo".into()));
        h.advance(2000);
        assert_eq!(h.step(Event::SpeechDone), vec![C::ReleaseHelpers]);
        assert_eq!(h.phase(), P::Idle);
        q
    }
}

#[test]
fn ar03_c_un_wake_medio_segundo_tras_su_propia_voz_repite_la_pregunta() {
    for follow_up in [false, true] {
        let mut h = H::new();
        let q = other_speech_done_after_the_question(&mut h, follow_up);
        h.advance(500);
        let wake = h.step(Event::Wake);
        let after = say_yes_after_wake(&mut h);
        assert!(
            answers(&wake).is_empty() && answers(&after).is_empty(),
            "follow_up={follow_up}: la voz de Dayana aprobó: {wake:?} / {after:?}"
        );
        assert!(
            wake.contains(&C::Speak(q)),
            "follow_up={follow_up}: repite la pregunta: {wake:?}"
        );
        assert!(!wake.contains(&LISTEN), "follow_up={follow_up}: {wake:?}");
        assert!(!wake.contains(&START), "follow_up={follow_up}: {wake:?}");
    }
}

/// Control: 3 s después ya no es eco; «Dayana» abre la escucha y el «sí» aprueba.
#[test]
fn ar03_c_control_un_wake_tres_segundos_despues_escucha_como_siempre() {
    for follow_up in [false, true] {
        let mut h = H::new();
        let q = other_speech_done_after_the_question(&mut h, follow_up);
        h.advance(3000);
        let wake = h.step(Event::Wake);
        assert!(
            !wake.contains(&C::Speak(q)),
            "follow_up={follow_up}: {wake:?}"
        );
        assert!(wake.contains(&LISTEN), "follow_up={follow_up}: {wake:?}");
        assert_eq!(h.phase(), P::Listening, "follow_up={follow_up}");
        let after = say_yes_after_wake(&mut h);
        assert_eq!(
            answers(&after),
            vec![&C::Answer {
                id: aid(1),
                approve: true
            }],
            "follow_up={follow_up}: {after:?}"
        );
    }
}
