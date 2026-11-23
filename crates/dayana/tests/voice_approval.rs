#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje
//! F3-U06a: `parse_answer` decide una aprobación por voz (RF-05.4, ADR-25, F3.5 punto 5, CC-03.3).
//! Regla: normalizado, como mucho 3 palabras, todas conocidas, y exactamente una clase
//! (sí / no / parar); las palabras neutras (por, favor, dayana, ya) no cuentan como clase, y «ya»
//! solo vale con «no» o «parar» («ya vale» suele ser «basta»).

mod common;

use std::io;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use dayana::agent::turn::SYSTEM_VOICE;
use dayana::policy::approval::{ApprovalId, ApprovalKind};
use dayana::voice::capture::Mode;
use dayana::voice::stt::{Heard, SttError};
use dayana::voice::text::{
    Answer, MEET_APPROVALS, NO_VOICE_APPROVALS, SAY_YES_NO, WINDOW_OPENED, approval_prompt,
    parse_answer,
};
use dayana::voice::voice_loop::{
    Audio, Command, ECHO_GUARD, Event, LockState, NO_SPEECH_MAX, Phase, SELF_ECHO_WINDOW,
    VoiceApproval, VoiceLoop, step,
};
use dayana_voice::segment::MIN_PHRASE_FRAMES;
use dayana_voice::wake::FRAME_SAMPLES;

use ApprovalKind::{Normal, Sudo};
use Command as C;
use LockState::{Locked, Unknown, Unlocked};
use Phase as P;

fn check(inputs: &[&str], want: Option<Answer>) {
    for t in inputs {
        assert_eq!(parse_answer(t), want, "{t:?}");
    }
}

#[test]
fn afirmativos() {
    check(
        &[
            "sí",
            "si",
            "Sí.",
            "SÍ",
            "sí, por favor",
            "apruébalo",
            "adelante",
            "hazlo",
            "apruebo",
            "confirmo",
            "Dayana, sí",
            "¡Sí!",
            "sí sí sí",
        ],
        Some(Answer::Yes),
    );
}

/// M4: para aprobar por voz solo valen confirmaciones explícitas; «vale», «claro», «dale» y «ok»
/// se dicen sin pensar y no aprueban.
#[test]
fn confirmaciones_ambiguas_no_aprueban() {
    check(
        &[
            "vale",
            "claro",
            "dale",
            "ok",
            "OK.",
            "Dayana, vale",
            "vale, sí",
        ],
        None,
    );
    check(
        &["sí, hazlo", "adelante", "confirmo", "hazlo"],
        Some(Answer::Yes),
    );
}

#[test]
fn negativos() {
    check(
        &["no", "no, recházalo", "rechazo", "niego", "NO."],
        Some(Answer::No),
    );
}

#[test]
fn parar() {
    check(
        &[
            "para",
            "Dayana, para",
            "cancela ya",
            "detente",
            "basta",
            "basta ya",
        ],
        Some(Answer::Stop),
    );
}

#[test]
fn mezcla_de_clases_no_vale() {
    check(
        &[
            "sí no",
            "sí, claro que no",
            "sí cancela",
            "dale no",
            "sí, para",
            "no sí para",
        ],
        None,
    );
}

/// «No» con «para» deniega igual: gana `Stop`, que además corta.
#[test]
fn no_con_parar_es_parar() {
    check(
        &[
            "no, para",
            "no, cancela",
            "no para por",
            "para no",
            "no, basta ya",
        ],
        Some(Answer::Stop),
    );
}

#[test]
fn palabras_desconocidas_no_valen() {
    check(
        &[
            "sí, bórralo",
            "no sé",
            "claro que no",
            "quizá",
            "abre el navegador",
        ],
        None,
    );
}

#[test]
fn mas_de_tres_palabras_no_vale() {
    check(
        &["sí sí sí sí", "sí por favor ya mismo", "no no no no"],
        None,
    );
    // tres palabras exactas, con neutras, sí vale
    check(&["sí por favor"], Some(Answer::Yes));
    check(&["dayana sí por"], Some(Answer::Yes));
}

#[test]
fn ya_no_vale_con_el_si() {
    check(
        &["ya vale", "vale ya", "ya claro", "dayana sí ya", "ya, sí"],
        None,
    );
    check(&["no ya", "ya no"], Some(Answer::No));
    check(&["ya basta", "para ya"], Some(Answer::Stop));
}

/// Variantes que Whisper (o un texto mal formado) podría dar: solo es `Yes` lo que, tras
/// `normalize`, es exactamente una palabra del «sí»; los invisibles y bidi cuentan como espacio.
#[test]
fn variantes_adversarias_del_si() {
    // Otros alfabetos y anchos no se confunden con el latino: no es una palabra conocida.
    check(
        &[
            "s\u{456}",          // «і» cirílica
            "\u{FF53}\u{FF49}",  // «ｓｉ» de ancho completo
            "sí\u{200B}bórralo", // «sí bórralo»: dos palabras, una desconocida
            "no\u{200B}sé",      // «no sé»
            "\u{202E}is",        // «si» que solo se ve así al revés: el texto es «is»
            "\u{202E}on",
        ],
        None,
    );
    // Se normalizan a «si» exacto, así que valen como «sí».
    check(
        &[
            "si\u{301}",  // NFD: la tilde va suelta y se descarta
            "s\u{130}",   // «sİ»: la «İ» turca es «i» + U+0307 en minúscula
            "sí\u{200B}", // ancho cero junto a la palabra: cuenta como espacio
            "\u{200B}sí",
            "\u{202E}sí\u{202C}", // bidi alrededor: también son espacio
        ],
        Some(Answer::Yes),
    );
    // Igual con el «no»: invisible al lado vale; «ｏ» de ancho completo, no.
    check(&["no\u{200B}"], Some(Answer::No));
    check(&["n\u{FF4F}"], None);
}

#[test]
fn solo_neutras_o_vacio_no_vale() {
    check(&["", "   ", "¿?", "por favor", "dayana", "ya"], None);
}

#[test]
fn system_voice_lleva_la_fecha() {
    assert!(SYSTEM_VOICE.contains("{fecha_hora}"));
}

// ======================================================================================
// F3-U06c: aprobar por voz en el bucle (RF-05.4, RF-05.5, D-4, D-6, ADR-25, R-25, R-33, CC-03.3)
//
// Decisiones que fijan estas pruebas (las del plan, más las marcadas «extra»):
// - Solo contesta una `Normal` con el bloqueo en `Unlocked`, `no_speech` <= `NO_SPEECH_MAX` y
//   `parse_answer` en sí o no. Falla cerrado: `None`, NaN o cualquier duda = no oído.
// - `Sudo` y las `Normal` que `approval_prompt` no deja leer entera: nunca `Answer`; solo «para»
//   actúa (`CancelTurnSlot`) y lo demás dice `WINDOW_OPENED`.
// - Extra: el bloqueo cuenta al empezar la frase y también al llegar `Heard`.
// - Extra: toda frase con aprobación pendiente al empezar o al cerrarse se transcribe en local.
// - Extra: aprobación y bloqueo se anotan también con la voz silenciada.
// ======================================================================================

/// Reloj propio de la prueba; el demonio real lo pone fuera de la función pura.
struct H {
    lp: VoiceLoop,
    base: Instant,
    ms: u64,
    turn: u64,
    /// Número de turno de la petición propia (`Enqueue`), con el que llega su `Reply`.
    own: u64,
}

impl H {
    fn new(stt_local: bool) -> H {
        H {
            lp: VoiceLoop::new(stt_local),
            base: Instant::now(),
            ms: 0,
            turn: 0,
            own: 0,
        }
    }
    fn at(&mut self, ms: u64) -> &mut H {
        self.ms = ms;
        self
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
    fn heard(&mut self, text: &str, no_speech: Option<f32>) -> Vec<Command> {
        let turn = self.turn;
        self.step(heard_ev(turn, text, no_speech))
    }
    fn phase(&self) -> Phase {
        self.lp.phase()
    }
}

fn heard_ev(turn: u64, text: &str, no_speech: Option<f32>) -> Event {
    Event::Heard {
        turn,
        result: Ok(Heard {
            text: text.into(),
            no_speech,
        }),
    }
}
fn audio() -> Audio {
    Audio(vec![0.1; 8000])
}
fn aid(n: u64) -> ApprovalId {
    ApprovalId::new(n).expect("id no nulo")
}
fn approval(n: u64, kind: ApprovalKind) -> VoiceApproval {
    VoiceApproval {
        id: aid(n),
        kind,
        title: "Mover un archivo".into(),
        action_line: "De /tmp/a a /tmp/b".into(),
        voice_ok: true,
    }
}
/// Lo que el demonio manda cuando la acción no cabe en lo que se lee por voz (4 líneas).
fn unreadable(n: u64) -> VoiceApproval {
    VoiceApproval {
        action_line: "uno\ndos\ntres\ncuatro".into(),
        ..approval(n, Normal)
    }
}
fn set_approval(h: &mut H, a: &VoiceApproval) -> Vec<Command> {
    h.step(Event::Approval(Some(a.clone())))
}
fn answers(cmds: &[Command]) -> Vec<(ApprovalId, bool)> {
    cmds.iter()
        .filter_map(|c| match c {
            C::Answer { id, approve } => Some((*id, *approve)),
            _ => None,
        })
        .collect()
}
fn spoken(cmds: &[Command]) -> Vec<&str> {
    cmds.iter()
        .filter_map(|c| match c {
            C::Speak(t) => Some(t.as_str()),
            _ => None,
        })
        .collect()
}
fn enqueues(cmds: &[Command]) -> bool {
    cmds.iter().any(|c| matches!(c, C::Enqueue { .. }))
}
fn local_only_of(cmds: &[Command]) -> Vec<bool> {
    cmds.iter()
        .filter_map(|c| match c {
            C::Transcribe { local_only, .. } => Some(*local_only),
            _ => None,
        })
        .collect()
}

/// «Dayana» y, si la voz dice la pregunta de la aprobación, esperar a que acabe de sonar entera.
/// Si queda en el seguimiento, pasa también la guarda de eco.
fn wake(h: &mut H) {
    h.step(Event::Wake);
    if h.phase() == P::Speaking {
        h.advance(1000);
        h.step(Event::SpeechDone);
    }
    if h.phase() == P::FollowUp {
        h.advance(ECHO_GUARD.as_millis() as u64);
    }
}

/// Una frase entera hasta `Heard`. Desde el reposo pasa por `wake` (y por la pregunta, si hay una
/// aprobación sin decir); desde el seguimiento pasa la guarda de eco. Devuelve las órdenes del
/// `Phrase` y las del `Heard`.
fn hear(h: &mut H, text: &str, no_speech: Option<f32>) -> (Vec<Command>, Vec<Command>) {
    match h.phase() {
        P::Idle => wake(h),
        P::FollowUp => h.advance(ECHO_GUARD.as_millis() as u64),
        _ => {}
    }
    h.step(Event::SpeechStart);
    let phrase = h.step(Event::Phrase(audio()));
    let heard = h.heard(text, no_speech);
    (phrase, heard)
}
/// Reposo con la aprobación pendiente y el bloqueo dado; una frase; las órdenes del `Heard`.
fn from_idle(
    kind: ApprovalKind,
    lock: LockState,
    text: &str,
    no_speech: Option<f32>,
) -> Vec<Command> {
    let mut h = H::new(false);
    h.step(Event::Lock(lock));
    set_approval(&mut h, &approval(1, kind));
    hear(&mut h, text, no_speech).1
}

fn to_thinking(h: &mut H) {
    h.step(Event::Wake);
    h.step(Event::SpeechStart);
    h.step(Event::Phrase(audio()));
    h.heard("abre el navegador", Some(0.1));
    h.own = h.turn;
    let turn = h.turn;
    h.step(Event::Enqueued {
        turn,
        result: Ok(()),
    });
    assert_eq!(h.phase(), P::Thinking);
}
fn to_followup(h: &mut H) {
    to_thinking(h);
    let turn = h.turn;
    h.step(Event::Reply {
        turn,
        result: Ok("Listo".into()),
    });
    h.advance(1000);
    h.step(Event::SpeechDone);
    assert_eq!(h.phase(), P::FollowUp);
}
/// Conversación de voz en `Thinking`, aparece la aprobación, Dayana la dice y acaba: seguimiento.
fn to_followup_asking(h: &mut H, a: &VoiceApproval) {
    to_thinking(h);
    set_approval(h, a);
    assert_eq!(h.phase(), P::Speaking, "Dayana debía decir la aprobación");
    h.advance(1000);
    h.step(Event::SpeechDone);
    assert_eq!(h.phase(), P::FollowUp);
}

// ---- constantes ----

#[test]
fn constantes_de_seguridad() {
    assert_eq!(ECHO_GUARD, Duration::from_millis(400));
    assert!((NO_SPEECH_MAX - 0.5).abs() < f32::EPSILON);
    // Duración mínima de voz (SEC MEDIO 1): el segmentador no deja pasar menos de 300 ms.
    let frame_ms = FRAME_SAMPLES * 1000 / 16_000;
    assert!(MIN_PHRASE_FRAMES * frame_ms >= 300);
}

// ---- «sí» y «no» válidos ----

#[test]
fn si_y_no_claros_contestan_a_la_aprobacion_normal() {
    for (text, approve) in [("sí", true), ("Dayana, sí", true), ("no", false)] {
        let cmds = from_idle(Normal, Unlocked, text, Some(0.1));
        assert_eq!(answers(&cmds), vec![(aid(1), approve)], "{text:?}");
        assert!(!enqueues(&cmds), "{text:?}");
    }
}

#[test]
fn si_y_no_claros_contestan_tambien_en_el_seguimiento() {
    for (text, approve) in [("sí", true), ("no", false)] {
        let mut h = H::new(false);
        h.step(Event::Lock(Unlocked));
        to_followup_asking(&mut h, &approval(7, Normal));
        let (_, cmds) = hear(&mut h, text, Some(0.0));
        assert_eq!(answers(&cmds), vec![(aid(7), approve)], "{text:?}");
    }
}

#[test]
fn una_sola_respuesta_por_frase() {
    let mut h = H::new(false);
    h.step(Event::Lock(Unlocked));
    set_approval(&mut h, &approval(1, Normal));
    let (_, first) = hear(&mut h, "sí", Some(0.1));
    assert_eq!(answers(&first).len(), 1);
    // Un `Heard` repetido con el mismo número no contesta otra vez.
    assert!(answers(&h.heard("sí", Some(0.1))).is_empty());
}

// ---- lo que se dice al aparecer la aprobación ----

#[test]
fn al_aparecer_arranca_el_ayudante_local_con_cualquier_stt() {
    for stt_local in [false, true] {
        for kind in [Normal, Sudo] {
            let mut h = H::new(stt_local);
            let cmds = set_approval(&mut h, &approval(1, kind));
            assert!(
                cmds.contains(&C::StartHelper),
                "stt_local={stt_local} {kind:?}: {cmds:?}"
            );
        }
    }
    // También dentro de una conversación.
    let mut h = H::new(false);
    to_thinking(&mut h);
    assert!(set_approval(&mut h, &approval(1, Normal)).contains(&C::StartHelper));
}

#[test]
fn la_voz_dice_la_pregunta_solo_en_thinking_o_seguimiento() {
    let a = approval(1, Normal);
    let want = approval_prompt(&a.title, &a.action_line).expect("cabe entera");
    let mut h = H::new(false);
    h.step(Event::Lock(Unlocked));
    to_thinking(&mut h);
    let cmds = set_approval(&mut h, &a);
    assert_eq!(spoken(&cmds), vec![want.as_str()]);
    assert_eq!(h.phase(), P::Speaking);

    let mut h = H::new(false);
    h.step(Event::Lock(Unlocked));
    to_followup(&mut h);
    assert_eq!(spoken(&set_approval(&mut h, &a)), vec![want.as_str()]);

    // En el resto de estados no interrumpe ni habla encima.
    for reach in [0, 1, 2] {
        let mut h = H::new(false);
        match reach {
            0 => {}
            1 => {
                h.step(Event::Wake);
            }
            _ => {
                h.step(Event::Wake);
                h.step(Event::SpeechStart);
                h.step(Event::Phrase(audio()));
            }
        }
        let cmds = set_approval(&mut h, &a);
        assert!(spoken(&cmds).is_empty(), "{reach}: {cmds:?}");
    }
}

#[test]
fn un_sudo_dice_la_ventana_y_nunca_el_comando() {
    for conv in [to_thinking as fn(&mut H), to_followup] {
        let mut h = H::new(false);
        conv(&mut h);
        let cmds = set_approval(&mut h, &approval(1, Sudo));
        assert_eq!(spoken(&cmds), vec![WINDOW_OPENED], "{cmds:?}");
    }
}

#[test]
fn si_no_cabe_entera_dice_la_ventana() {
    let mut h = H::new(false);
    to_thinking(&mut h);
    assert_eq!(
        spoken(&set_approval(&mut h, &unreadable(1))),
        vec![WINDOW_OPENED]
    );
}

#[test]
fn lo_que_no_se_leyo_entero_no_se_aprueba_por_voz() {
    // En conversación (se dijo la ventana) y en reposo (no se dijo nada): ningún «sí» vale.
    let mut h = H::new(false);
    h.step(Event::Lock(Unlocked));
    to_followup_asking(&mut h, &unreadable(1));
    let (_, cmds) = hear(&mut h, "sí", Some(0.0));
    assert!(answers(&cmds).is_empty(), "{cmds:?}");
    assert!(!enqueues(&cmds));

    let mut h = H::new(false);
    h.step(Event::Lock(Unlocked));
    set_approval(&mut h, &unreadable(2));
    let (_, cmds) = hear(&mut h, "sí", Some(0.0));
    assert!(answers(&cmds).is_empty(), "{cmds:?}");
    assert!(!enqueues(&cmds));
}

/// AR-03: lo que nombra a Dayana se diría «la asistente» y no sería lo que se aprueba: no hay
/// pregunta de voz ni «sí» que valga, como con lo que no cabe entero.
#[test]
fn lo_que_nombra_a_dayana_no_se_pregunta_ni_se_aprueba_por_voz() {
    let names = |n| VoiceApproval {
        action_line: "echo Dayana".into(),
        ..approval(n, Normal)
    };
    let mut h = H::new(false);
    h.step(Event::Lock(Unlocked));
    to_thinking(&mut h);
    assert_eq!(
        spoken(&set_approval(&mut h, &names(1))),
        vec![WINDOW_OPENED]
    );
    h.advance(1000);
    h.step(Event::SpeechDone);
    let (_, cmds) = hear(&mut h, "sí", Some(0.0));
    assert!(answers(&cmds).is_empty(), "{cmds:?}");
    assert!(!enqueues(&cmds));

    // En reposo, «Dayana» no lee la pregunta: dice la ventana y ningún «sí» aprueba.
    let mut h = H::new(false);
    h.step(Event::Lock(Unlocked));
    set_approval(&mut h, &names(2));
    assert_eq!(spoken(&h.step(Event::Wake)), vec![WINDOW_OPENED]);
    h.advance(1000);
    h.step(Event::SpeechDone);
    let (_, cmds) = hear(&mut h, "sí", Some(0.0));
    assert!(answers(&cmds).is_empty(), "{cmds:?}");
    assert!(!enqueues(&cmds));
}

// ---- MC-02 (CC-11.10): un correo nunca se pregunta ni se aprueba por voz ----

/// Un correo con su texto puesto a propósito: aunque llegara, la voz no debe leerlo (el controlador
/// ya lo manda vacío).
fn mail(n: u64) -> VoiceApproval {
    VoiceApproval {
        title: "Enviar un correo".into(),
        action_line: "Para: ana@ejemplo.com\nAsunto: Hola".into(),
        voice_ok: false,
        ..approval(n, Normal)
    }
}

#[test]
fn un_correo_dice_la_ventana_y_nunca_lee_el_correo_ni_pide_si_o_no() {
    for conv in [to_thinking as fn(&mut H), to_followup] {
        let mut h = H::new(false);
        h.step(Event::Lock(Unlocked));
        conv(&mut h);
        let cmds = set_approval(&mut h, &mail(1));
        assert_eq!(spoken(&cmds), vec![WINDOW_OPENED], "{cmds:?}");
        for said in spoken(&cmds) {
            assert!(!said.contains("ana@") && !said.contains("Hola"), "{said}");
            assert!(!said.contains(SAY_YES_NO), "{said}");
        }
    }
    // Con `voice_ok` verdadero, la misma aprobación sí se pregunta.
    let readable = VoiceApproval {
        voice_ok: true,
        ..mail(2)
    };
    let mut h = H::new(false);
    h.step(Event::Lock(Unlocked));
    to_thinking(&mut h);
    let want = approval_prompt(&readable.title, &readable.action_line).expect("cabe");
    assert_eq!(
        spoken(&set_approval(&mut h, &readable)),
        vec![want.as_str()]
    );
}

#[test]
fn un_si_por_voz_a_un_correo_no_contesta_nada() {
    for text in ["sí", "Dayana, sí", "no"] {
        // En conversación (se dijo la ventana) y en reposo.
        let mut h = H::new(false);
        h.step(Event::Lock(Unlocked));
        to_followup_asking(&mut h, &mail(1));
        let (_, cmds) = hear(&mut h, text, Some(0.0));
        assert!(answers(&cmds).is_empty(), "{text}: {cmds:?}");
        assert!(!enqueues(&cmds), "{text}");

        let mut h = H::new(false);
        h.step(Event::Lock(Unlocked));
        set_approval(&mut h, &mail(2));
        let (_, cmds) = hear(&mut h, text, Some(0.0));
        assert!(answers(&cmds).is_empty(), "{text}: {cmds:?}");
        assert!(!enqueues(&cmds), "{text}");
    }
}

// ---- D1 del cierre de F5: durante Meet, nada se aprueba por voz ----

#[test]
fn durante_meet_una_aprobacion_no_se_pregunta_ni_abre_la_escucha_del_si_no() {
    // En una conversación: se dice dónde aprobar, sin el ayudante local, y al acabar no se escucha.
    for conv in [to_thinking as fn(&mut H), to_followup] {
        let mut h = H::new(false);
        h.step(Event::Lock(Unlocked));
        conv(&mut h);
        assert!(h.step(Event::Meet(true)).is_empty());
        let cmds = set_approval(&mut h, &approval(1, Normal));
        assert_eq!(spoken(&cmds), vec![MEET_APPROVALS], "{cmds:?}");
        assert!(!cmds.contains(&C::StartHelper), "{cmds:?}");
        h.advance(1000);
        let done = h.step(Event::SpeechDone);
        assert_ne!(
            h.phase(),
            P::FollowUp,
            "no abre la escucha del «sí / no»: {done:?}"
        );
        assert!(!done.contains(&C::SetMode(Mode::Listen)), "{done:?}");
    }
    // En reposo: no dice nada al llegar; con «Dayana», dónde aprobar, y no escucha.
    let mut h = H::new(false);
    h.step(Event::Lock(Unlocked));
    h.step(Event::Meet(true));
    let cmds = set_approval(&mut h, &approval(2, Normal));
    assert!(spoken(&cmds).is_empty(), "{cmds:?}");
    assert!(!cmds.contains(&C::StartHelper), "{cmds:?}");
    let woke = h.step(Event::Wake);
    assert_eq!(spoken(&woke), vec![MEET_APPROVALS], "{woke:?}");
    assert!(!woke.contains(&C::StartHelper), "{woke:?}");
    h.advance(1000);
    h.step(Event::SpeechDone);
    assert_eq!(h.phase(), P::Idle);
}

#[test]
fn durante_meet_un_si_oido_no_aprueba_nada() {
    // La pregunta sonó entera ANTES de Meet: aun así, un «sí» durante Meet no vale.
    let mut h = H::new(false);
    h.step(Event::Lock(Unlocked));
    to_followup_asking(&mut h, &approval(7, Normal));
    h.step(Event::Meet(true));
    let (_, cmds) = hear(&mut h, "sí", Some(0.0));
    assert!(answers(&cmds).is_empty(), "{cmds:?}");
    assert!(!enqueues(&cmds), "{cmds:?}");
    assert_eq!(spoken(&cmds), vec![MEET_APPROVALS], "{cmds:?}");
    // Y no se queda pidiendo «sí o no».
    h.advance(1000);
    let done = h.step(Event::SpeechDone);
    assert!(!done.contains(&C::SetMode(Mode::Listen)), "{done:?}");
    // Desde el reposo, con «Dayana» y una frase: tampoco.
    for text in ["sí", "Dayana, sí", "no"] {
        let mut h = H::new(false);
        h.step(Event::Lock(Unlocked));
        h.step(Event::Meet(true));
        set_approval(&mut h, &approval(1, Normal));
        h.step(Event::Wake);
        h.advance(1000);
        h.step(Event::SpeechDone);
        let (_, cmds) = hear(&mut h, text, Some(0.0));
        assert!(answers(&cmds).is_empty(), "{text}: {cmds:?}");
    }
}

#[test]
fn meet_que_empieza_mientras_suena_la_pregunta_la_corta() {
    let mut h = H::new(false);
    h.step(Event::Lock(Unlocked));
    to_thinking(&mut h);
    set_approval(&mut h, &approval(3, Normal));
    assert_eq!(h.phase(), P::Speaking);
    let cmds = h.step(Event::Meet(true));
    assert!(cmds.contains(&C::StopSpeaking), "{cmds:?}");
    assert_eq!(h.phase(), P::Thinking, "vuelve a esperar su turno");
}

#[test]
fn la_aprobacion_desde_la_isla_durante_meet_cierra_lo_pendiente_de_la_voz() {
    // La isla resuelve (`Approval(None)`): la voz sale sin contestar nada ella.
    let mut h = H::new(false);
    h.step(Event::Lock(Unlocked));
    to_thinking(&mut h);
    h.step(Event::Meet(true));
    set_approval(&mut h, &approval(4, Normal));
    h.advance(1000);
    h.step(Event::SpeechDone);
    let cmds = h.step(Event::Approval(None));
    assert!(answers(&cmds).is_empty(), "{cmds:?}");
    // M-PT2: ni habla ni carga el Whisper local por la aprobación que resolvió la isla.
    assert!(spoken(&cmds).is_empty(), "{cmds:?}");
    assert!(!cmds.contains(&C::StartHelper), "{cmds:?}");
    assert_eq!(
        h.phase(),
        P::Thinking,
        "el turno sigue con la respuesta de la isla"
    );
}

/// M-PT2: Meet empieza entre la frase y su transcripción; el «sí» que llega después no aprueba.
#[test]
fn meet_que_empieza_entre_la_frase_y_lo_oido_no_deja_aprobar() {
    let mut h = H::new(false);
    h.step(Event::Lock(Unlocked));
    to_followup_asking(&mut h, &approval(8, Normal));
    h.advance(ECHO_GUARD.as_millis() as u64);
    h.step(Event::SpeechStart);
    h.step(Event::Phrase(audio()));
    h.step(Event::Meet(true));
    let cmds = h.heard("sí", Some(0.0));
    assert!(answers(&cmds).is_empty(), "{cmds:?}");
    assert_eq!(spoken(&cmds), vec![MEET_APPROVALS], "{cmds:?}");
}

/// M-PT2 (decisión): la aprobación que llega durante Meet se queda en la isla y en la ventana; al
/// acabar Meet la voz no la pregunta sola, solo al oír «Dayana».
#[test]
fn una_aprobacion_de_durante_meet_se_pregunta_tras_meet_solo_con_dayana() {
    let a = approval(9, Normal);
    let prompt = approval_prompt(&a.title, &a.action_line).expect("cabe entera");
    let mut h = H::new(false);
    h.step(Event::Lock(Unlocked));
    h.step(Event::Meet(true));
    assert!(spoken(&set_approval(&mut h, &a)).is_empty());
    let ended = h.step(Event::Meet(false));
    assert!(
        ended.is_empty(),
        "al acabar Meet no se pregunta sola: {ended:?}"
    );
    assert_eq!(h.phase(), P::Idle);
    let woke = h.step(Event::Wake);
    assert_eq!(spoken(&woke), vec![prompt.as_str()], "{woke:?}");
    assert!(woke.contains(&C::StartHelper), "{woke:?}");
    h.advance(1000);
    h.step(Event::SpeechDone);
    let (_, cmds) = hear(&mut h, "sí", Some(0.0));
    assert_eq!(answers(&cmds), vec![(aid(9), true)], "{cmds:?}");
}

/// M-PT2: un `sudo` durante Meet dice la ventana, nunca el comando, no carga el local ni escucha,
/// y un «sí» no lo contesta.
#[test]
fn un_sudo_durante_meet_dice_la_ventana_y_nunca_se_contesta() {
    let mut h = H::new(false);
    h.step(Event::Lock(Unlocked));
    to_thinking(&mut h);
    h.step(Event::Meet(true));
    let cmds = set_approval(&mut h, &approval(10, Sudo));
    assert_eq!(spoken(&cmds), vec![WINDOW_OPENED], "{cmds:?}");
    assert!(!cmds.contains(&C::StartHelper), "{cmds:?}");
    h.advance(1000);
    let done = h.step(Event::SpeechDone);
    assert!(!done.contains(&C::SetMode(Mode::Listen)), "{done:?}");
    // Con «Dayana» y un «sí» claro: nada.
    h.step(Event::Wake);
    h.advance(1000);
    h.step(Event::SpeechDone);
    let (_, cmds) = hear(&mut h, "sí", Some(0.0));
    assert!(answers(&cmds).is_empty(), "{cmds:?}");
}

#[test]
fn al_acabar_meet_la_voz_vuelve_a_aprobar() {
    let mut h = H::new(false);
    h.step(Event::Lock(Unlocked));
    h.step(Event::Meet(true));
    assert!(h.step(Event::Meet(false)).is_empty());
    let cmds = from_idle_with(&mut h, "sí");
    assert_eq!(answers(&cmds), vec![(aid(1), true)], "{cmds:?}");
}

fn from_idle_with(h: &mut H, text: &str) -> Vec<Command> {
    set_approval(h, &approval(1, Normal));
    hear(h, text, Some(0.1)).1
}

// ---- sudo: nunca por voz (RF-05.5) ----

#[test]
fn sudo_nunca_se_contesta_ni_con_un_si_claro() {
    let cmds = from_idle(Sudo, Unlocked, "sí", Some(0.0));
    assert!(answers(&cmds).is_empty(), "{cmds:?}");
    assert_eq!(spoken(&cmds), vec![WINDOW_OPENED]);
    assert!(!enqueues(&cmds));
    // Tampoco un «no» (lo demás, a la ventana) ni dentro de una conversación.
    let cmds = from_idle(Sudo, Unlocked, "no", Some(0.0));
    assert!(answers(&cmds).is_empty());
    assert_eq!(spoken(&cmds), vec![WINDOW_OPENED]);

    let mut h = H::new(false);
    h.step(Event::Lock(Unlocked));
    to_followup_asking(&mut h, &approval(3, Sudo));
    let (_, cmds) = hear(&mut h, "sí", Some(0.0));
    assert!(answers(&cmds).is_empty());
    assert_eq!(spoken(&cmds), vec![WINDOW_OPENED]);
}

#[test]
fn sudo_solo_deja_actuar_a_para() {
    let cmds = from_idle(Sudo, Unlocked, "para", Some(0.0));
    assert!(cmds.contains(&C::CancelTurnSlot), "{cmds:?}");
    assert!(answers(&cmds).is_empty());
}

// ---- bloqueo (D-6, R-33) ----

#[test]
fn sin_saber_el_bloqueo_no_hay_aprobaciones_por_voz() {
    // Sin ningún `Lock` el estado es `Unknown`.
    let mut h = H::new(false);
    set_approval(&mut h, &approval(1, Normal));
    let (_, cmds) = hear(&mut h, "sí", Some(0.0));
    assert!(answers(&cmds).is_empty(), "{cmds:?}");
    assert_eq!(spoken(&cmds), vec![NO_VOICE_APPROVALS]);
}

#[test]
fn con_la_pantalla_bloqueada_o_desconocida_nunca_hay_answer() {
    for lock in [Unknown, Locked] {
        for text in ["sí", "no"] {
            let cmds = from_idle(Normal, lock, text, Some(0.0));
            assert!(answers(&cmds).is_empty(), "{lock:?} {text:?}: {cmds:?}");
            // F3-U08: bloqueada no se oye nada, así que tampoco se dice nada.
            let want = if lock == Locked {
                vec![]
            } else {
                vec![NO_VOICE_APPROVALS]
            };
            assert_eq!(spoken(&cmds), want, "{lock:?} {text:?}");
            assert!(!enqueues(&cmds));
        }
    }
}

#[test]
fn el_bloqueo_se_mira_al_llegar_la_respuesta() {
    for later in [Locked, Unknown] {
        let mut h = H::new(false);
        h.step(Event::Lock(Unlocked));
        set_approval(&mut h, &approval(1, Normal));
        wake(&mut h);
        h.step(Event::SpeechStart);
        h.step(Event::Phrase(audio()));
        h.step(Event::Lock(later));
        let cmds = h.heard("sí", Some(0.0));
        assert!(answers(&cmds).is_empty(), "{later:?}: {cmds:?}");
    }
}

/// Extra: una frase dicha con la pantalla bloqueada no se vuelve válida porque se desbloquee
/// mientras se transcribe.
#[test]
fn el_bloqueo_tambien_se_mira_al_empezar_la_frase() {
    let mut h = H::new(false);
    h.step(Event::Lock(Unlocked));
    set_approval(&mut h, &approval(1, Normal));
    wake(&mut h); // la pregunta suena entera con la pantalla desbloqueada
    h.step(Event::Lock(Locked));
    h.step(Event::SpeechStart);
    h.step(Event::Lock(Unlocked));
    h.step(Event::Phrase(audio()));
    let cmds = h.heard("sí", Some(0.0));
    assert!(answers(&cmds).is_empty(), "{cmds:?}");
}

// ---- ruido: Whisper inventa respuestas (SEC MEDIO 1) ----

#[test]
fn no_speech_alto_o_ausente_cuenta_como_no_oido() {
    for ns in [None, Some(0.51), Some(0.9), Some(1.0), Some(f32::NAN)] {
        let cmds = from_idle(Normal, Unlocked, "sí", ns);
        assert!(answers(&cmds).is_empty(), "{ns:?}: {cmds:?}");
        assert_eq!(spoken(&cmds), vec![SAY_YES_NO], "{ns:?}");
        assert!(!enqueues(&cmds));
    }
    // Lo mismo con un «no»: el ruido tampoco rechaza.
    assert!(answers(&from_idle(Normal, Unlocked, "no", None)).is_empty());
}

#[test]
fn no_speech_en_el_limite() {
    // 0,5 exacto vale (el umbral es «por encima»); lo siguiente no.
    for ns in [0.0, 0.5] {
        let cmds = from_idle(Normal, Unlocked, "sí", Some(ns));
        assert_eq!(answers(&cmds), vec![(aid(1), true)], "{ns}");
    }
    let cmds = from_idle(Normal, Unlocked, "sí", Some(0.500_001));
    assert!(answers(&cmds).is_empty());
}

#[test]
fn nada_claro_dice_di_si_o_no_y_sigue_escuchando() {
    for text in ["quizá", "sí, bórralo", "sí no", "abre el navegador"] {
        let mut h = H::new(false);
        h.step(Event::Lock(Unlocked));
        set_approval(&mut h, &approval(1, Normal));
        let (_, cmds) = hear(&mut h, text, Some(0.0));
        assert!(answers(&cmds).is_empty(), "{text:?}");
        assert_eq!(spoken(&cmds), vec![SAY_YES_NO], "{text:?}");
        assert!(!enqueues(&cmds), "{text:?}");
        // Al acabar de hablar escucha otra vez y un «sí» claro ya contesta.
        h.advance(1000);
        h.step(Event::SpeechDone);
        assert_eq!(h.phase(), P::FollowUp, "{text:?}");
        let (_, cmds) = hear(&mut h, "sí", Some(0.0));
        assert_eq!(answers(&cmds), vec![(aid(1), true)], "{text:?}");
    }
}

// ---- «para» ----

#[test]
fn para_cancela_el_turno_y_nunca_contesta() {
    for kind in [Normal, Sudo] {
        for text in ["para", "Dayana, para", "no, para"] {
            let cmds = from_idle(kind, Unlocked, text, Some(0.0));
            assert!(
                cmds.contains(&C::CancelTurnSlot),
                "{kind:?} {text:?}: {cmds:?}"
            );
            assert!(answers(&cmds).is_empty(), "{kind:?} {text:?}");
            assert!(!enqueues(&cmds));
        }
    }
    // En plena conversación de voz cancela la petición propia, como `on_heard` (SF M1); el
    // demonio marca la aprobación `Cancelled`.
    let mut h = H::new(false);
    h.step(Event::Lock(Unlocked));
    to_followup_asking(&mut h, &approval(2, Normal));
    let (_, cmds) = hear(&mut h, "para", Some(0.0));
    assert!(cmds.contains(&C::CancelOwn { turn: h.own }), "{cmds:?}");
    assert!(!cmds.contains(&C::CancelTurnSlot), "{cmds:?}");
    assert!(answers(&cmds).is_empty());
}

// ---- «Dayana» durante la aprobación ----

#[test]
fn dayana_con_una_aprobacion_pendiente_no_cancela_y_abre_la_escucha() {
    for kind in [Normal, Sudo] {
        let mut h = H::new(false);
        to_thinking(&mut h);
        set_approval(&mut h, &approval(1, kind));
        // Dayana está diciendo la pregunta: se calla y escucha, sin cancelar el turno.
        let cmds = h.step(Event::Wake);
        assert!(
            !cmds
                .iter()
                .any(|c| matches!(c, C::CancelOwn { .. } | C::CancelTurnSlot)),
            "{kind:?}: {cmds:?}"
        );
        // Dice lo pendiente, como en reposo (aquí, sin saber el bloqueo, que no aprueba por voz),
        // y después escucha.
        let want = if kind == Normal {
            NO_VOICE_APPROVALS
        } else {
            WINDOW_OPENED
        };
        assert_eq!(spoken(&cmds), vec![want], "{kind:?}");
        h.advance(1000);
        h.step(Event::SpeechDone);
        assert_eq!(h.phase(), P::FollowUp);
        // Y en el seguimiento y en la transcripción, igual.
        let mut h = H::new(false);
        to_followup(&mut h);
        set_approval(&mut h, &approval(2, kind));
        let cmds = h.step(Event::Wake);
        assert!(
            !cmds
                .iter()
                .any(|c| matches!(c, C::CancelOwn { .. } | C::CancelTurnSlot)),
            "{cmds:?}"
        );
    }
    // Un turno quieto en Thinking sí hace cancelar a un «Dayana»; es la aprobación la que lo evita.
    let mut h = H::new(false);
    to_thinking(&mut h);
    assert!(
        h.step(Event::Wake)
            .iter()
            .any(|c| matches!(c, C::CancelOwn { .. }))
    );
}

// ---- nada se encola con una aprobación pendiente ----

#[test]
fn con_una_aprobacion_pendiente_ninguna_frase_se_encola() {
    for kind in [Normal, Sudo] {
        for lock in [Unknown, Locked, Unlocked] {
            for text in ["abre el navegador", "¿estás ahí?", "hola", "borra todo"] {
                let cmds = from_idle(kind, lock, text, Some(0.0));
                assert!(!enqueues(&cmds), "{kind:?} {lock:?} {text:?}: {cmds:?}");
                assert!(answers(&cmds).is_empty() || text.is_empty());
            }
        }
    }
    // Resuelta la aprobación, el reposo vuelve a encolar con transcripción normal.
    let mut h = H::new(false);
    set_approval(&mut h, &approval(1, Normal));
    h.step(Event::Approval(None));
    let (phrase, heard) = hear(&mut h, "abre el navegador", Some(0.0));
    assert_eq!(local_only_of(&phrase), vec![false]);
    assert!(enqueues(&heard), "{heard:?}");
}

#[test]
fn frase_empezada_sin_aprobacion_que_acaba_con_una_pendiente_no_se_encola() {
    for text in ["sí", "abre el navegador"] {
        let mut h = H::new(false);
        h.step(Event::Lock(Unlocked));
        h.step(Event::Wake);
        h.step(Event::SpeechStart);
        set_approval(&mut h, &approval(1, Normal));
        h.step(Event::Phrase(audio()));
        let cmds = h.heard(text, Some(0.0));
        assert!(answers(&cmds).is_empty(), "{text:?}: {cmds:?}");
        assert!(!enqueues(&cmds), "{text:?}: {cmds:?}");
        assert_eq!(spoken(&cmds), vec![SAY_YES_NO], "{text:?}");
    }
}

// ---- transcripción siempre local ----

#[test]
fn con_aprobacion_al_empezar_la_frase_se_transcribe_en_local() {
    for stt_local in [false, true] {
        for kind in [Normal, Sudo] {
            for lock in [Unknown, Locked, Unlocked] {
                let mut h = H::new(stt_local);
                h.step(Event::Lock(lock));
                set_approval(&mut h, &approval(1, kind));
                let (phrase, _) = hear(&mut h, "sí", Some(0.0));
                // F3-U08: bloqueada, el micrófono está cerrado y no se transcribe nada.
                let want = if lock == Locked { vec![] } else { vec![true] };
                assert_eq!(
                    local_only_of(&phrase),
                    want,
                    "{stt_local} {kind:?} {lock:?}"
                );
            }
        }
    }
    // Desde el seguimiento también.
    let mut h = H::new(false);
    to_followup_asking(&mut h, &approval(1, Normal));
    let (phrase, _) = hear(&mut h, "sí", Some(0.0));
    assert_eq!(local_only_of(&phrase), vec![true]);
}

#[test]
fn sin_aprobacion_se_transcribe_como_diga_el_stt() {
    let mut h = H::new(false);
    h.step(Event::Wake);
    h.step(Event::SpeechStart);
    assert_eq!(local_only_of(&h.step(Event::Phrase(audio()))), vec![false]);
}

/// Extra: ningún camino manda al remoto una frase que pudo ser una respuesta.
#[test]
fn la_aprobacion_que_aparece_o_se_resuelve_a_mitad_de_frase_tambien_va_en_local() {
    // Aparece entre `SpeechStart` y `Phrase`.
    let mut h = H::new(false);
    h.step(Event::Wake);
    h.step(Event::SpeechStart);
    set_approval(&mut h, &approval(1, Normal));
    assert_eq!(local_only_of(&h.step(Event::Phrase(audio()))), vec![true]);
    // Estaba al empezar y se resuelve antes del cierre.
    let mut h = H::new(false);
    set_approval(&mut h, &approval(1, Normal));
    wake(&mut h);
    h.step(Event::SpeechStart);
    h.step(Event::Approval(None));
    assert_eq!(local_only_of(&h.step(Event::Phrase(audio()))), vec![true]);
}

// ---- atada al id ----

#[test]
fn la_respuesta_no_salta_de_la_aprobacion_a_a_la_b() {
    for between_none in [false, true] {
        let mut h = H::new(false);
        h.step(Event::Lock(Unlocked));
        set_approval(&mut h, &approval(1, Normal));
        wake(&mut h);
        h.step(Event::SpeechStart);
        h.step(Event::Phrase(audio()));
        // Antes de `Heard`, A se resuelve y aparece B.
        if between_none {
            h.step(Event::Approval(None));
        }
        set_approval(&mut h, &approval(2, Normal));
        let cmds = h.heard("sí", Some(0.0));
        assert!(
            !answers(&cmds).iter().any(|(id, _)| *id == aid(2)),
            "B no puede recibir el sí de A: {cmds:?}"
        );
        // A ya no está pendiente: no hay respuesta para nadie.
        assert!(answers(&cmds).is_empty(), "{cmds:?}");
        assert!(!enqueues(&cmds));
    }
}

#[test]
fn una_normal_que_cede_su_sitio_a_un_sudo_no_se_contesta() {
    let mut h = H::new(false);
    h.step(Event::Lock(Unlocked));
    set_approval(&mut h, &approval(1, Normal));
    wake(&mut h);
    h.step(Event::SpeechStart);
    h.step(Event::Phrase(audio()));
    set_approval(&mut h, &approval(2, Sudo));
    let cmds = h.heard("sí", Some(0.0));
    assert!(answers(&cmds).is_empty(), "{cmds:?}");
}

#[test]
fn un_heard_rezagado_nunca_contesta() {
    // Otro número de turno.
    let mut h = H::new(false);
    h.step(Event::Lock(Unlocked));
    set_approval(&mut h, &approval(1, Normal));
    wake(&mut h);
    h.step(Event::SpeechStart);
    h.step(Event::Phrase(audio()));
    let stale = h.turn - 1;
    assert!(answers(&h.step(heard_ev(stale, "sí", Some(0.0)))).is_empty());
    // «Dayana» en plena transcripción descarta la frase en vuelo (nueva escucha, nuevo número).
    h.step(Event::Wake);
    let turn = h.turn;
    assert!(answers(&h.step(heard_ev(turn, "sí", Some(0.0)))).is_empty());
}

// ---- eco de Dayana (SEC MEDIO 2) ----

#[test]
fn guarda_de_eco_de_400_ms() {
    for asking in [false, true] {
        for (gap, listens) in [(0, false), (399, false), (400, true), (401, true)] {
            let mut h = H::new(false);
            h.step(Event::Lock(Unlocked));
            if asking {
                to_followup_asking(&mut h, &approval(1, Normal));
            } else {
                to_followup(&mut h);
            }
            let done = h.ms;
            h.at(done + gap);
            h.step(Event::SpeechStart);
            let want = if listens { P::Listening } else { P::FollowUp };
            assert_eq!(h.phase(), want, "asking={asking} gap={gap}");
            let phrase = h.step(Event::Phrase(audio()));
            assert_eq!(
                phrase
                    .iter()
                    .filter(|c| matches!(c, C::Transcribe { .. }))
                    .count(),
                usize::from(listens),
                "asking={asking} gap={gap}"
            );
        }
    }
}

#[test]
fn el_eco_ignorado_no_alarga_el_seguimiento() {
    let mut h = H::new(false);
    to_followup(&mut h);
    let done = h.ms;
    h.at(done + 100).step(Event::SpeechStart);
    assert_eq!(h.at(done + 7999).step(Event::Tick), vec![]);
    assert_eq!(h.phase(), P::FollowUp);
    h.at(done + 8000).step(Event::Tick);
    assert_eq!(h.phase(), P::Idle);
}

#[test]
fn el_eco_de_la_pregunta_no_contesta_la_aprobacion() {
    // La pregunta suena, acaba, y su eco entra por el micrófono dentro de la guarda: ni
    // siquiera llega a transcribirse, y mucho menos a contestar.
    let mut h = H::new(false);
    h.step(Event::Lock(Unlocked));
    to_followup_asking(&mut h, &approval(1, Normal));
    let done = h.ms;
    h.at(done + 150).step(Event::SpeechStart);
    let cmds = h.step(Event::Phrase(audio()));
    assert!(local_only_of(&cmds).is_empty() && answers(&cmds).is_empty());
}

// ---- reposo y ayudantes ----

#[test]
fn resuelta_en_reposo_libera_los_ayudantes() {
    let mut h = H::new(false);
    set_approval(&mut h, &approval(1, Normal));
    assert!(h.step(Event::Approval(None)).contains(&C::ReleaseHelpers));
    // Dentro de una conversación no: el cierre de la conversación los suelta.
    let mut h = H::new(false);
    to_thinking(&mut h);
    set_approval(&mut h, &approval(2, Normal));
    assert!(!h.step(Event::Approval(None)).contains(&C::ReleaseHelpers));
}

/// Extra: pasado el reposo (que suelta los ayudantes) con la aprobación aún pendiente, un nuevo
/// «Dayana» tiene que volver a cargar el local aunque `stt` sea remoto.
#[test]
fn dayana_con_aprobacion_pendiente_vuelve_a_cargar_el_ayudante() {
    let mut h = H::new(false);
    set_approval(&mut h, &approval(1, Normal));
    let cmds = h.step(Event::Wake);
    assert!(cmds.contains(&C::StartHelper), "{cmds:?}");
}

// ---- silencio ----

#[test]
fn silenciada_anota_la_aprobacion_pero_no_habla_ni_arranca_nada() {
    let mut h = H::new(false);
    h.step(Event::Muted(true));
    assert!(h.step(Event::Lock(Unlocked)).is_empty());
    assert!(
        h.step(Event::Approval(Some(approval(1, Normal))))
            .is_empty()
    );
    // Al quitar el silencio la aprobación sigue pendiente: local y contestable.
    h.step(Event::Muted(false));
    let (phrase, heard) = hear(&mut h, "sí", Some(0.0));
    assert_eq!(local_only_of(&phrase), vec![true]);
    assert_eq!(answers(&heard), vec![(aid(1), true)]);
}

// ---- recorridos aleatorios con invariantes de RF-05 ----

/// Secuencias de eventos pseudoaleatorias (semilla fija). Pase lo que pase:
/// - con una aprobación pendiente, ninguna transcripción es remota ni se encola nada;
/// - una `Answer` es solo para una `Normal` que sigue pendiente, que ya lo era al empezar la
///   frase y cuya pregunta sonó entera, con el bloqueo en `Unlocked`.
#[test]
fn invariantes_de_rf05_en_recorridos_aleatorios() {
    let mut rng = 0x9E37_79B9_7F4A_7C15_u64;
    let mut next = move |n: u64| {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng % n
    };
    let texts = [
        "sí",
        "no",
        "para",
        "abre el navegador",
        "sí por favor",
        "quizá",
    ];
    let speeds = [None, Some(0.1), Some(0.9)];
    let prompt = approval_prompt("Mover un archivo", "De /tmp/a a /tmp/b").expect("cabe entera");
    let mut answered = 0;
    for run in 0..4000 {
        let mut h = H::new(run % 2 == 0);
        // Empieza desbloqueada y con pasos guion: el camino feliz tiene que darse (PT-1).
        h.step(Event::Lock(Unlocked));
        let mut lock = Unlocked;
        let mut opened = false;
        let mut pending: Option<ApprovalId> = None;
        let mut at_start: Option<ApprovalId> = None;
        let mut kinds: Vec<ApprovalKind> = Vec::new();
        // Qué pregunta de cada id suena y cuál sonó entera (ADR-25).
        let mut prompts: Vec<Option<String>> = Vec::new();
        let mut speaking_q: Option<ApprovalId> = None;
        let mut asked: Option<ApprovalId> = None;
        let mut trace: Vec<String> = Vec::new();
        for _ in 0..16 {
            h.advance([0, 100, 500, 3000, 9000][next(5) as usize]);
            if h.phase() != P::Listening {
                opened = false;
            }
            let roll = next(20);
            // Paso guion (5 de cada 20): lo que hace avanzar el camino feliz desde la fase actual.
            let pick = if roll < 15 {
                roll
            } else {
                match h.phase() {
                    P::Idle | P::Thinking if pending.is_none() => 3,
                    P::Idle | P::Thinking | P::Deaf => 0,
                    P::Listening if opened => 2,
                    P::Listening => 1,
                    P::Transcribing => 15,
                    P::Speaking => 8,
                    P::FollowUp => {
                        h.advance(ECHO_GUARD.as_millis() as u64);
                        1
                    }
                    P::Muted => 16,
                    P::PausedLocked => 17,
                }
            };
            let turn = h.turn;
            let ev = match pick {
                0 => Event::Wake,
                1 => {
                    at_start = pending;
                    Event::SpeechStart
                }
                2 => Event::Phrase(audio()),
                3 | 4 => {
                    // Ids nuevos y crecientes: un id resuelto no vuelve.
                    kinds.push(if next(2) == 0 { Normal } else { Sudo });
                    prompts.push(approval_prompt("Mover un archivo", "De /tmp/a a /tmp/b"));
                    let id = aid(kinds.len() as u64);
                    pending = Some(id);
                    Event::Approval(Some(VoiceApproval {
                        id,
                        kind: kinds[kinds.len() - 1],
                        title: "Mover un archivo".into(),
                        action_line: "De /tmp/a a /tmp/b".into(),
                        voice_ok: true,
                    }))
                }
                5 => {
                    pending = None;
                    Event::Approval(None)
                }
                6 | 7 => heard_ev(turn, texts[next(6) as usize], speeds[next(3) as usize]),
                8 => {
                    // Si suena la pregunta y nada la cortó, esta vez acaba entera.
                    asked = speaking_q.or(asked);
                    Event::SpeechDone
                }
                9 => Event::Reply {
                    turn,
                    result: Ok("Listo".into()),
                },
                10 => Event::Enqueued {
                    turn,
                    result: Ok(()),
                },
                11 => {
                    lock = [Unknown, Locked, Unlocked][next(3) as usize];
                    Event::Lock(lock)
                }
                12 => Event::Tick,
                13 => Event::Muted(next(4) == 0),
                14 => heard_ev(turn.wrapping_sub(1), "sí", Some(0.0)),
                15 => heard_ev(turn, ["sí", "no"][next(2) as usize], Some(0.1)),
                // F3-U08: de la pausa por bloqueo solo se sale desbloqueando.
                17 => {
                    lock = Unlocked;
                    Event::Lock(lock)
                }
                _ => Event::Muted(false),
            };
            let start = matches!(ev, Event::SpeechStart);
            let phrase = matches!(ev, Event::Phrase(_));
            trace.push(format!("{}ms {ev:?}", h.ms));
            let cmds = h.step(ev);
            if start && h.phase() == P::Listening {
                opened = true;
            }
            if phrase {
                opened = false;
            }
            for c in cmds {
                match c {
                    C::Transcribe { local_only, .. } => {
                        assert!(!(pending.is_some() && !local_only), "run {run}: {trace:?}");
                    }
                    C::Enqueue { .. } => assert!(pending.is_none(), "run {run}: {trace:?}"),
                    C::StopSpeaking => speaking_q = None,
                    C::Speak(ref t) => {
                        // SEC M1: sin la pantalla desbloqueada nunca se lee la pregunta.
                        assert!(
                            !(lock != Unlocked && *t == prompt),
                            "pregunta leída con {lock:?}: run {run}: {trace:?}"
                        );
                        speaking_q = pending.filter(|id| {
                            prompts[id.get() as usize - 1].as_deref() == Some(t.as_str())
                        });
                    }
                    C::Answer { id, .. } => {
                        assert_eq!(Some(id), pending, "run {run}: {trace:?}");
                        assert_eq!(Some(id), at_start, "run {run}: {trace:?}");
                        assert_eq!(
                            Some(id),
                            asked,
                            "pregunta no dicha entera: run {run}: {trace:?}"
                        );
                        assert_eq!(kinds[id.get() as usize - 1], Normal, "run {run}: {trace:?}");
                        assert_eq!(lock, Unlocked, "run {run}: {trace:?}");
                        answered += 1;
                    }
                    _ => {}
                }
            }
        }
    }
    // El camino feliz se recorre de verdad: si nunca hubiera `Answer`, lo de arriba no probaría nada.
    assert!(
        answered >= 50,
        "solo {answered} respuestas en 4000 recorridos"
    );
}

// ---- matriz: cuándo hay Answer ----

/// Todas las combinaciones de clase, bloqueo, ruido y texto: solo contesta una `Normal` con el
/// bloqueo en `Unlocked`, `no_speech` <= 0,5 y `parse_answer` en sí o no; y siempre la `id` de la
/// aprobación. Lo que dice la voz en cada caso, también.
#[test]
fn matriz_de_respuestas() {
    let texts = [
        "sí",
        "no",
        "dale",
        "apruébalo",
        "rechazo",
        "para",
        "Dayana, sí",
        "sí no",
        "sí, bórralo",
        "abre el navegador",
        "quizá",
        "sí sí sí sí",
    ];
    let speeds = [
        None,
        Some(0.0),
        Some(0.5),
        Some(0.51),
        Some(1.0),
        Some(f32::NAN),
    ];
    for kind in [Normal, Sudo] {
        for lock in [Unknown, Locked, Unlocked] {
            for ns in speeds {
                for text in texts {
                    let cmds = from_idle(kind, lock, text, ns);
                    let heard_ok = matches!(ns, Some(x) if x <= NO_SPEECH_MAX);
                    let parsed = parse_answer(text);
                    let ctx = format!("{kind:?} {lock:?} {ns:?} {text:?}: {cmds:?}");
                    let want = match (kind == Normal && lock == Unlocked && heard_ok, parsed) {
                        (true, Some(Answer::Yes)) => vec![(aid(1), true)],
                        (true, Some(Answer::No)) => vec![(aid(1), false)],
                        _ => vec![],
                    };
                    assert_eq!(answers(&cmds), want, "{ctx}");
                    assert!(!enqueues(&cmds), "{ctx}");
                    // Lo que dice, salvo «para» (que no habla) y las respuestas aceptadas.
                    let yes_no = matches!(parsed, Some(Answer::Yes | Answer::No));
                    let said: Option<&str> = match (kind, lock, parsed) {
                        (_, _, Some(Answer::Stop)) => continue,
                        // F3-U08: bloqueada no se oye nada.
                        (_, Locked, _) => None,
                        (Sudo, _, _) => Some(WINDOW_OPENED),
                        (Normal, Unknown, _) if yes_no => Some(NO_VOICE_APPROVALS),
                        (Normal, Unknown, _) => continue,
                        (Normal, Unlocked, _) if want.is_empty() => Some(SAY_YES_NO),
                        (Normal, Unlocked, _) => None,
                    };
                    let expected: Vec<&str> = said.into_iter().collect();
                    assert_eq!(spoken(&cmds), expected, "{ctx}");
                }
            }
        }
    }
}

// ======================================================================================
// Tras el RED: decisiones del orquestador (ADR-25 cerrado, qué pasa tras `Answer`, «para»
// bloqueado, errores de STT).
// ======================================================================================

fn readable_prompt(a: &VoiceApproval) -> String {
    approval_prompt(&a.title, &a.action_line).expect("cabe entera")
}
fn no_answer_in(all: &[Vec<Command>]) -> bool {
    all.iter().all(|c| answers(c).is_empty())
}

// ---- solo se contesta lo que sonó entero (ADR-25) ----

#[test]
fn dayana_en_reposo_con_la_pregunta_sin_decir_la_dice_antes_de_escuchar() {
    for (a, want) in [
        (approval(1, Normal), readable_prompt(&approval(1, Normal))),
        (approval(2, Sudo), WINDOW_OPENED.to_string()),
        (unreadable(3), WINDOW_OPENED.to_string()),
    ] {
        let mut h = H::new(false);
        h.step(Event::Lock(Unlocked));
        set_approval(&mut h, &a);
        let cmds = h.step(Event::Wake);
        assert_eq!(spoken(&cmds), vec![want.as_str()], "{a:?}");
        assert_eq!(h.phase(), P::Speaking, "{a:?}");
        // Al acabar de sonar, escucha.
        h.advance(1000);
        let cmds = h.step(Event::SpeechDone);
        assert!(cmds.contains(&C::SetMode(Mode::Listen)), "{cmds:?}");
        assert_eq!(h.phase(), P::FollowUp);
    }
}

#[test]
fn con_la_pregunta_ya_dicha_dayana_no_la_repite_y_el_si_contesta() {
    let mut h = H::new(false);
    h.step(Event::Lock(Unlocked));
    set_approval(&mut h, &approval(1, Normal));
    wake(&mut h);
    let (_, cmds) = hear(&mut h, "Dayana, sí", Some(0.0));
    assert_eq!(answers(&cmds), vec![(aid(1), true)], "{cmds:?}");
}

#[test]
fn un_si_nada_mas_decir_dayana_sin_oir_la_pregunta_no_contesta() {
    let mut h = H::new(false);
    h.step(Event::Lock(Unlocked));
    set_approval(&mut h, &approval(1, Normal));
    let mut all = vec![h.step(Event::Wake)];
    all.push(h.step(Event::SpeechStart));
    all.push(h.step(Event::Phrase(audio())));
    all.push(h.heard("sí", Some(0.0)));
    assert!(no_answer_in(&all), "{all:?}");
    assert!(!all.iter().any(|c| enqueues(c)));
}

#[test]
fn un_si_mientras_suena_la_pregunta_no_contesta() {
    let mut h = H::new(false);
    h.step(Event::Lock(Unlocked));
    to_thinking(&mut h);
    set_approval(&mut h, &approval(1, Normal));
    assert_eq!(h.phase(), P::Speaking);
    let mut all = vec![h.step(Event::SpeechStart)];
    all.push(h.step(Event::Phrase(audio())));
    all.push(h.heard("sí", Some(0.0)));
    assert!(no_answer_in(&all), "{all:?}");
}

#[test]
fn la_pregunta_cortada_por_wake_no_deja_contestar() {
    let mut h = H::new(false);
    h.step(Event::Lock(Unlocked));
    to_thinking(&mut h);
    set_approval(&mut h, &approval(1, Normal));
    let mut all = vec![h.step(Event::Wake)]; // corta la pregunta a medias
    all.push(h.step(Event::SpeechStart));
    all.push(h.step(Event::Phrase(audio())));
    all.push(h.heard("sí", Some(0.0)));
    assert!(no_answer_in(&all), "{all:?}");
    assert!(!all.iter().any(|c| enqueues(c)));
}

#[test]
fn la_pregunta_cortada_por_cancel_no_deja_contestar_hasta_repetirla_entera() {
    let mut h = H::new(false);
    h.step(Event::Lock(Unlocked));
    to_thinking(&mut h);
    let a = approval(1, Normal);
    set_approval(&mut h, &a);
    h.step(Event::Cancel); // corta la pregunta a medias
    // «Dayana»: la pregunta no sonó entera, así que se dice otra vez, y un «sí» al vuelo no vale.
    let cmds = h.step(Event::Wake);
    assert_eq!(
        spoken(&cmds),
        vec![readable_prompt(&a).as_str()],
        "{cmds:?}"
    );
    let mut all = vec![h.step(Event::SpeechStart)];
    all.push(h.step(Event::Phrase(audio())));
    all.push(h.heard("sí", Some(0.0)));
    assert!(no_answer_in(&all), "{all:?}");
    // Cuando suena entera, ya se puede contestar.
    h.advance(1000);
    h.step(Event::SpeechDone);
    let (_, cmds) = hear(&mut h, "sí", Some(0.0));
    assert_eq!(answers(&cmds), vec![(aid(1), true)], "{cmds:?}");
}

/// G2 del cierre de F3 (ALTO): la pregunta que el TTS no pudo decir entera no cuenta como oída.
/// La voz vuelve al reposo ya; un «Dayana» la dice otra vez y un «sí» al vuelo no contesta.
#[test]
fn la_pregunta_cortada_por_un_fallo_del_tts_no_deja_contestar() {
    let mut h = H::new(false);
    h.step(Event::Lock(Unlocked));
    to_thinking(&mut h);
    let a = approval(1, Normal);
    set_approval(&mut h, &a);
    assert_eq!(h.phase(), P::Speaking);
    let mut all = vec![h.step(Event::SentenceStarted(readable_prompt(&a)))];
    all.push(h.step(Event::SpeechFailed));
    assert_eq!(h.phase(), P::Idle, "{all:?}");
    let cmds = h.step(Event::Wake);
    assert_eq!(
        spoken(&cmds),
        vec![readable_prompt(&a).as_str()],
        "{cmds:?}"
    );
    all.push(cmds);
    all.push(h.step(Event::SpeechStart));
    all.push(h.step(Event::Phrase(audio())));
    all.push(h.heard("sí", Some(0.0)));
    assert!(no_answer_in(&all), "{all:?}");
    assert!(!all.iter().any(|c| enqueues(c)));
}

/// Una pregunta ya oída deja de contar si lo que suena después falla (falla cerrado): con el
/// «di sí o no» roto, el «Dayana» siguiente vuelve a decir la pregunta.
#[test]
fn un_fallo_del_tts_tras_la_pregunta_oida_borra_la_pregunta_oida() {
    let mut h = H::new(false);
    h.step(Event::Lock(Unlocked));
    let a = approval(1, Normal);
    to_followup_asking(&mut h, &a);
    let (_, cmds) = hear(&mut h, "quizá", Some(0.0));
    assert_eq!(spoken(&cmds), vec![SAY_YES_NO], "{cmds:?}");
    h.step(Event::SpeechFailed);
    assert_eq!(h.phase(), P::Idle);
    let cmds = h.step(Event::Wake);
    assert_eq!(
        spoken(&cmds),
        vec![readable_prompt(&a).as_str()],
        "{cmds:?}"
    );
}

#[test]
fn una_aprobacion_que_aparece_mientras_se_escucha_no_se_contesta_sin_decirla() {
    let mut h = H::new(false);
    h.step(Event::Lock(Unlocked));
    h.step(Event::Wake);
    h.step(Event::SpeechStart);
    set_approval(&mut h, &approval(1, Normal));
    h.step(Event::Phrase(audio()));
    let cmds = h.heard("sí", Some(0.0));
    assert!(answers(&cmds).is_empty() && !enqueues(&cmds), "{cmds:?}");
}

// ---- después de Answer o de resolverse fuera ----

#[test]
fn tras_answer_con_turno_propio_vuelve_a_thinking_y_se_dice_el_reply() {
    let mut h = H::new(false);
    h.step(Event::Lock(Unlocked));
    to_followup_asking(&mut h, &approval(1, Normal));
    let (_, cmds) = hear(&mut h, "sí", Some(0.0));
    assert_eq!(answers(&cmds), vec![(aid(1), true)]);
    assert_eq!(h.phase(), P::Thinking);
    // El `Reply` de la petición propia (su número, el del `Enqueue`) se dice.
    let own = h.own;
    let cmds = h.step(Event::Reply {
        turn: own,
        result: Ok("Hecho".into()),
    });
    assert_eq!(spoken(&cmds), vec!["Hecho"], "{cmds:?}");
}

#[test]
fn tras_answer_sin_turno_propio_va_al_reposo() {
    for (text, approve) in [("sí", true), ("no", false)] {
        let mut h = H::new(false);
        h.step(Event::Lock(Unlocked));
        set_approval(&mut h, &approval(1, Normal));
        let (_, cmds) = hear(&mut h, text, Some(0.0));
        assert_eq!(answers(&cmds), vec![(aid(1), approve)]);
        assert_eq!(h.phase(), P::Idle, "{text:?}");
    }
}

#[test]
fn aprobacion_resuelta_fuera_vuelve_a_thinking_o_al_reposo() {
    // Con turno propio: en el seguimiento y en la escucha, a Thinking.
    for listening in [false, true] {
        let mut h = H::new(false);
        h.step(Event::Lock(Unlocked));
        to_followup_asking(&mut h, &approval(1, Normal));
        if listening {
            h.step(Event::Wake);
            assert_eq!(h.phase(), P::Listening);
        }
        h.step(Event::Approval(None));
        assert_eq!(h.phase(), P::Thinking, "listening={listening}");
    }
    // Sin turno propio: al reposo.
    for listening in [false, true] {
        let mut h = H::new(false);
        h.step(Event::Lock(Unlocked));
        set_approval(&mut h, &approval(1, Normal));
        wake(&mut h);
        assert_eq!(h.phase(), P::FollowUp);
        if listening {
            h.step(Event::Wake);
            assert_eq!(h.phase(), P::Listening);
        }
        h.step(Event::Approval(None));
        assert_eq!(h.phase(), P::Idle, "listening={listening}");
    }
}

// ---- «para» con el bloqueo no abierto, y errores de STT ----

#[test]
fn para_actua_aunque_el_bloqueo_no_este_abierto() {
    // Bloqueada (F3-U08) el micrófono está cerrado: «para» no se oye y solo queda `Cancel` por
    // D-Bus (`voice_loop`: `cancel_con_la_pantalla_bloqueada_cancela_y_acaba_en_pausa`).
    for kind in [Normal, Sudo] {
        let lock = Unknown;
        let cmds = from_idle(kind, lock, "para", Some(0.0));
        assert!(
            cmds.contains(&C::CancelTurnSlot),
            "{kind:?} {lock:?}: {cmds:?}"
        );
        assert!(answers(&cmds).is_empty(), "{kind:?} {lock:?}");
    }
}

#[test]
fn un_error_de_transcripcion_con_aprobacion_pendiente_dice_di_si_o_no_y_sigue_escuchando() {
    for e in [
        SttError::Empty,
        SttError::Timeout,
        SttError::TooLong,
        SttError::Helper("murió".into()),
    ] {
        let mut h = H::new(false);
        h.step(Event::Lock(Unlocked));
        set_approval(&mut h, &approval(1, Normal));
        wake(&mut h);
        h.step(Event::SpeechStart);
        h.step(Event::Phrase(audio()));
        let turn = h.turn;
        let cmds = h.step(Event::Heard {
            turn,
            result: Err(e.clone()),
        });
        assert_eq!(spoken(&cmds), vec![SAY_YES_NO], "{e:?}: {cmds:?}");
        assert!(answers(&cmds).is_empty() && !enqueues(&cmds));
        // Sigue escuchando: al acabar, un «sí» claro contesta.
        h.advance(1000);
        h.step(Event::SpeechDone);
        assert_eq!(h.phase(), P::FollowUp, "{e:?}");
        let (_, cmds) = hear(&mut h, "sí", Some(0.0));
        assert_eq!(answers(&cmds), vec![(aid(1), true)], "{e:?}");
    }
}

// ======================================================================================
// G2 de U06c, ronda 1: arreglos (SEC M1, SF A1, SF M1–M4, R 3/7, TD M1, PT-1/3/4 y los BAJO).
// ======================================================================================

fn first_cancel(cmds: &[Command]) -> Option<Command> {
    cmds.iter()
        .find(|c| matches!(c, C::CancelOwn { .. } | C::CancelTurnSlot))
        .cloned()
}
fn reply_own(h: &mut H, text: &str) -> Vec<Command> {
    let turn = h.own;
    h.step(Event::Reply {
        turn,
        result: Ok(text.into()),
    })
}

// ---- SEC M1: con la pantalla sin desbloquear no se lee la pregunta ni cuenta ----

#[test]
fn con_la_pantalla_sin_desbloquear_la_voz_no_lee_la_pregunta() {
    // F3-U08: con la pantalla bloqueada no empieza ninguna conversación; se bloquea en ella. En
    // `Thinking` el turno sigue y dice el aviso; el seguimiento bloqueado ya acabó y calla.
    let thinking = to_thinking as fn(&mut H);
    let followup = to_followup as fn(&mut H);
    for (lock, conv, name, want) in [
        (Unknown, thinking, "thinking", vec![NO_VOICE_APPROVALS]),
        (Unknown, followup, "followup", vec![NO_VOICE_APPROVALS]),
        (Locked, thinking, "thinking", vec![NO_VOICE_APPROVALS]),
        (Locked, followup, "followup", vec![]),
    ] {
        let mut h = H::new(false);
        conv(&mut h);
        h.step(Event::Lock(lock));
        let cmds = set_approval(&mut h, &approval(1, Normal));
        assert_eq!(spoken(&cmds), want, "{lock:?} {name}: {cmds:?}");
    }
}

#[test]
fn la_pregunta_oida_antes_de_bloquear_no_vale_al_desbloquear() {
    let a = approval(1, Normal);
    // F3-U08: bloquear acaba el seguimiento; al desbloquear, «Dayana» repite la pregunta entera.
    let mut h = H::new(false);
    h.step(Event::Lock(Unlocked));
    set_approval(&mut h, &a);
    wake(&mut h);
    h.step(Event::Lock(Locked));
    h.step(Event::Lock(Unlocked));
    assert_eq!(h.phase(), P::Idle);
    assert_eq!(
        spoken(&h.step(Event::Wake)),
        vec![readable_prompt(&a).as_str()]
    );

    // Con `Unknown` el seguimiento sigue, pero la pregunta oída tampoco vale.
    let mut h = H::new(false);
    h.step(Event::Lock(Unlocked));
    set_approval(&mut h, &a);
    wake(&mut h); // la pregunta suena entera
    h.step(Event::Lock(Unknown));
    h.step(Event::Lock(Unlocked));
    // Desde el seguimiento: «Dayana, sí» no contesta y la pregunta se repite entera.
    let (_, cmds) = hear(&mut h, "Dayana, sí", Some(0.0));
    assert!(answers(&cmds).is_empty(), "{cmds:?}");
    assert_eq!(spoken(&cmds), vec![readable_prompt(&a).as_str()]);
    h.advance(1000);
    h.step(Event::SpeechDone);
    let (_, cmds) = hear(&mut h, "sí", Some(0.0));
    assert_eq!(answers(&cmds), vec![(aid(1), true)]);

    // Desde el reposo: «Dayana» repite la pregunta antes de escuchar.
    let mut h = H::new(false);
    h.step(Event::Lock(Unlocked));
    set_approval(&mut h, &a);
    wake(&mut h);
    h.at(h.ms + 9000).step(Event::Tick);
    assert_eq!(h.phase(), P::Idle);
    h.step(Event::Lock(Locked));
    h.step(Event::Lock(Unlocked));
    assert_eq!(
        spoken(&h.step(Event::Wake)),
        vec![readable_prompt(&a).as_str()]
    );
}

#[test]
fn si_se_bloquea_mientras_suena_la_pregunta_se_corta_y_no_cuenta() {
    let mut h = H::new(false);
    h.step(Event::Lock(Unlocked));
    to_thinking(&mut h);
    set_approval(&mut h, &approval(1, Normal));
    assert_eq!(h.phase(), P::Speaking);
    let cmds = h.step(Event::Lock(Locked));
    assert!(cmds.contains(&C::StopSpeaking), "{cmds:?}");
    assert_eq!(h.phase(), P::Thinking);
    // Un `SpeechDone` tardío de la pregunta cortada no la da por oída.
    h.step(Event::Lock(Unlocked));
    h.step(Event::SpeechDone);
    let cmds = h.step(Event::Wake);
    assert_eq!(
        spoken(&cmds),
        vec![readable_prompt(&approval(1, Normal)).as_str()]
    );
}

// ---- SF A1: el `Reply` propio que llega fuera de `Thinking` no se pierde ----

#[test]
fn el_reply_propio_que_llega_antes_de_approval_none_se_dice() {
    // En el seguimiento y en la escucha: se guarda y se dice al resolverse la aprobación.
    for listening in [false, true] {
        let mut h = H::new(false);
        h.step(Event::Lock(Unlocked));
        to_followup_asking(&mut h, &approval(1, Normal));
        if listening {
            h.step(Event::Wake);
            assert_eq!(h.phase(), P::Listening);
        }
        assert!(spoken(&reply_own(&mut h, "Hecho")).is_empty());
        let cmds = h.step(Event::Approval(None));
        assert_eq!(
            spoken(&cmds),
            vec!["Hecho"],
            "listening={listening}: {cmds:?}"
        );
    }
    // En reposo (el seguimiento venció): se dice en cuanto llega.
    let mut h = H::new(false);
    h.step(Event::Lock(Unlocked));
    to_followup_asking(&mut h, &approval(1, Normal));
    h.at(h.ms + 9000).step(Event::Tick);
    assert_eq!(h.phase(), P::Idle);
    assert_eq!(spoken(&reply_own(&mut h, "Hecho")), vec!["Hecho"]);
    // En plena transcripción de la respuesta: el «sí» contesta y después se dice el `Reply`.
    let mut h = H::new(false);
    h.step(Event::Lock(Unlocked));
    to_followup_asking(&mut h, &approval(1, Normal));
    h.advance(ECHO_GUARD.as_millis() as u64);
    h.step(Event::SpeechStart);
    h.step(Event::Phrase(audio()));
    assert!(reply_own(&mut h, "Hecho").is_empty());
    let cmds = h.heard("sí", Some(0.0));
    assert_eq!(answers(&cmds), vec![(aid(1), true)]);
    assert_eq!(spoken(&cmds), vec!["Hecho"], "{cmds:?}");
    // Entregado, la petición propia ya acabó: «para» cancela el hueco y nada vuelve a `Thinking`.
    h.advance(1000);
    h.step(Event::SpeechDone);
    h.step(Event::Approval(None));
    assert_eq!(h.phase(), P::Idle);
    let (_, cmds) = hear(&mut h, "para", Some(0.0));
    assert_eq!(first_cancel(&cmds), Some(C::CancelTurnSlot), "{cmds:?}");
    // Al acabar el seguimiento sin aprobación, si nada lo dijo antes, lo dice el plazo.
    let mut h = H::new(false);
    h.step(Event::Lock(Unlocked));
    to_followup_asking(&mut h, &approval(1, Normal));
    reply_own(&mut h, "Hecho");
    assert_eq!(spoken(&h.at(h.ms + 9000).step(Event::Tick)), vec!["Hecho"]);
}

// ---- SF M1: «para» cancela la petición propia, y sin ella viva no se vuelve a Thinking ----

#[test]
fn sin_peticion_propia_viva_no_se_vuelve_a_thinking() {
    // Cancel por D-Bus y «para» cancelan la petición propia; resuelta luego, va al reposo.
    for by_voice in [false, true] {
        let mut h = H::new(false);
        h.step(Event::Lock(Unlocked));
        to_followup_asking(&mut h, &approval(1, Normal));
        let cmds = if by_voice {
            hear(&mut h, "para", Some(0.0)).1
        } else {
            h.step(Event::Cancel)
        };
        assert!(cmds.contains(&C::CancelOwn { turn: h.own }), "{cmds:?}");
        assert_eq!(h.phase(), P::Idle);
        // Vuelve a escuchar (la pregunta ya sonó) y se resuelve fuera: al reposo, no a `Thinking`.
        h.step(Event::Wake);
        assert_eq!(h.phase(), P::Listening);
        h.step(Event::Approval(None));
        assert_eq!(h.phase(), P::Idle, "by_voice={by_voice}");
    }
}

// ---- SF M4: «Dayana» fuera del reposo dice lo mismo que en reposo ----

#[test]
fn dayana_fuera_del_reposo_avisa_de_la_ventana_o_del_bloqueo() {
    // F3-U08: bloqueada no hay seguimiento ni «Dayana»: no se dice nada.
    for kind in [Sudo, Normal] {
        let mut h = H::new(false);
        h.step(Event::Lock(Locked));
        set_approval(&mut h, &approval(1, kind));
        assert!(spoken(&h.step(Event::Wake)).is_empty(), "{kind:?}");
        assert_eq!(h.phase(), P::PausedLocked, "{kind:?}");
    }
    for (lock, kind, want) in [
        (Unlocked, Sudo, WINDOW_OPENED),
        (Unknown, Sudo, WINDOW_OPENED),
        (Unknown, Normal, NO_VOICE_APPROVALS),
    ] {
        let ctx = format!("{lock:?} {kind:?}");
        let mut h = H::new(false);
        h.step(Event::Lock(lock));
        to_followup_asking(&mut h, &approval(1, kind));
        // En el seguimiento, en la habla y en la transcripción.
        let cmds = h.step(Event::Wake);
        assert_eq!(spoken(&cmds), vec![want], "{ctx}: {cmds:?}");
        assert_eq!(spoken(&h.step(Event::Wake)), vec![want], "{ctx}");
        h.advance(1000);
        h.step(Event::SpeechDone);
        h.advance(ECHO_GUARD.as_millis() as u64);
        h.step(Event::SpeechStart);
        h.step(Event::Phrase(audio()));
        assert_eq!(spoken(&h.step(Event::Wake)), vec![want], "{ctx}");
    }
}

// ---- SF M2 y el tope: al agotarse los reintentos avisa de la ventana y sale ----

#[test]
fn agotados_los_reintentos_avisa_de_la_ventana_y_vuelve_a_thinking() {
    let mut h = H::new(false);
    h.step(Event::Lock(Unlocked));
    to_followup_asking(&mut h, &approval(1, Normal));
    let (_, cmds) = hear(&mut h, "quizá", Some(0.0));
    assert_eq!(spoken(&cmds), vec![SAY_YES_NO]);
    h.advance(1000);
    h.step(Event::SpeechDone);
    h.advance(60_000);
    let (_, cmds) = hear(&mut h, "quizá", Some(0.0));
    assert_eq!(spoken(&cmds), vec![WINDOW_OPENED], "{cmds:?}");
    h.advance(1000);
    h.step(Event::SpeechDone);
    assert_eq!(h.phase(), P::Thinking);
    // «Dayana» con la aprobación aún pendiente no cancela el turno, y el tope vuelve a empezar.
    // Pasado `SELF_ECHO_WINDOW`: antes sería el posible eco del aviso y repetiría la pregunta (AR-03).
    h.advance(SELF_ECHO_WINDOW.as_millis() as u64);
    let cmds = h.step(Event::Wake);
    assert!(
        !cmds.iter().any(|c| matches!(c, C::CancelOwn { .. })),
        "{cmds:?}"
    );
    assert_eq!(h.phase(), P::Listening);
    h.step(Event::SpeechStart);
    h.step(Event::Phrase(audio()));
    assert_eq!(spoken(&h.heard("quizá", Some(0.0))), vec![SAY_YES_NO]);
}

// ---- SF M3: registro de los errores de STT de una respuesta, sin texto ----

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

/// Registro de esta prueba (hilo actual); el segundo despachador evita la caché de interés de
/// tracing-core entre pruebas en paralelo (véase `tests/voice_stt.rs`).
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

impl Log {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().expect("mutex")).into_owned()
    }
}

fn log_of_heard_err(e: SttError) -> String {
    let (log, _guard) = capture();
    let mut h = H::new(false);
    h.step(Event::Lock(Unlocked));
    set_approval(&mut h, &approval(1, Normal));
    wake(&mut h);
    h.step(Event::SpeechStart);
    h.step(Event::Phrase(audio()));
    let turn = h.turn;
    h.step(Event::Heard {
        turn,
        result: Err(e),
    });
    let text = log.0.lock().expect("mutex").clone();
    String::from_utf8_lossy(&text).into_owned()
}

#[test]
fn errores_de_stt_en_la_respuesta_empty_a_info_y_el_resto_a_warn() {
    let text = log_of_heard_err(SttError::Empty);
    // M8 (SF B): a `INFO`, para que se vea sin `debug`; nunca un aviso.
    assert!(
        text.lines().any(|l| l.contains(" INFO ")
            && l.contains("voz: la transcripción de la respuesta salió vacía")),
        "{text}"
    );
    assert!(!text.contains("WARN"), "{text}");
    let text = log_of_heard_err(SttError::Timeout);
    assert!(text.contains("WARN"), "{text}");
    // Ni el título ni `action_line` llegan al registro.
    assert!(!text.contains("Mover") && !text.contains("/tmp"), "{text}");
}

// ---- R 3, SEC B2/B3 y los BAJO M17/M34: qué cuenta como aprobación nueva ----

/// SEC N1 (y R 3): si la aprobación cambia mientras suena su pregunta, la vieja se corta y se
/// dice la nueva; también con el mismo id y otro texto.
#[test]
fn si_la_aprobacion_cambia_mientras_suena_se_corta_y_se_dice_la_nueva() {
    let a = approval(1, Normal);
    let same_id = VoiceApproval {
        action_line: "De /tmp/a a /etc/passwd".into(),
        ..a.clone()
    };
    for new in [same_id, approval(2, Normal)] {
        let mut h = H::new(false);
        h.step(Event::Lock(Unlocked));
        to_thinking(&mut h);
        set_approval(&mut h, &a); // suena la pregunta de `a`
        let cmds = set_approval(&mut h, &new);
        let stop = cmds.iter().position(|c| *c == C::StopSpeaking);
        let say = cmds.iter().position(|c| matches!(c, C::Speak(_)));
        assert!(stop.is_some() && stop < say, "{new:?}: {cmds:?}");
        assert_eq!(spoken(&cmds), vec![readable_prompt(&new).as_str()]);
        // La nueva suena entera: ahora sí se contesta, y a la nueva.
        h.advance(1000);
        h.step(Event::SpeechDone);
        let (_, cmds) = hear(&mut h, "sí", Some(0.0));
        assert_eq!(answers(&cmds), vec![(new.id, true)], "{new:?}");
    }
}

#[test]
fn una_aprobacion_identica_no_repite_nada() {
    let a = approval(1, Normal);
    let mut h = H::new(false);
    h.step(Event::Lock(Unlocked));
    to_followup_asking(&mut h, &a);
    assert_eq!(set_approval(&mut h, &a), vec![]);
    // Sigue contestable: no se borró lo oído.
    let (_, cmds) = hear(&mut h, "sí", Some(0.0));
    assert_eq!(answers(&cmds), vec![(aid(1), true)]);
}

#[test]
fn un_id_que_vuelve_tras_resolverse_exige_otra_vez_la_pregunta() {
    let a = approval(1, Normal);
    let mut h = H::new(false);
    h.step(Event::Lock(Unlocked));
    set_approval(&mut h, &a);
    wake(&mut h);
    h.step(Event::Approval(None));
    set_approval(&mut h, &a);
    assert_eq!(
        spoken(&h.step(Event::Wake)),
        vec![readable_prompt(&a).as_str()]
    );
}

// ---- R 7: la pregunta se corta al resolverse; los avisos, no ----

#[test]
fn al_resolverse_se_corta_la_pregunta_que_suena_y_no_un_aviso() {
    // Pregunta sin turno propio (dicha por «Dayana» en reposo): se corta y va al reposo.
    let mut h = H::new(false);
    h.step(Event::Lock(Unlocked));
    set_approval(&mut h, &approval(1, Normal));
    h.step(Event::Wake);
    assert_eq!(h.phase(), P::Speaking);
    let cmds = h.step(Event::Approval(None));
    assert!(cmds.contains(&C::StopSpeaking), "{cmds:?}");
    assert_eq!(h.phase(), P::Idle);
    // Un aviso (aquí, el del bloqueo) con turno propio se deja acabar.
    let mut h = H::new(false);
    to_thinking(&mut h);
    set_approval(&mut h, &approval(1, Normal));
    assert_eq!(h.phase(), P::Speaking);
    assert!(!h.step(Event::Approval(None)).contains(&C::StopSpeaking));
}

// ---- TD M1: el `Debug` no lleva lo que se aprueba ----

#[test]
fn el_debug_no_lleva_el_titulo_ni_la_accion() {
    let a = approval(1, Normal);
    let mut h = H::new(false);
    set_approval(&mut h, &a);
    for text in [format!("{a:?}"), format!("{:?}", h.lp)] {
        assert!(!text.contains("Mover") && !text.contains("/tmp"), "{text}");
    }
}

// ---- PT-3 y los huecos de la G1: ninguna respuesta llega al modelo como orden ----

#[test]
fn una_aprobacion_fugaz_en_transcribing_impide_encolar() {
    let mut h = H::new(false);
    h.step(Event::Lock(Unlocked));
    h.step(Event::Wake);
    h.step(Event::SpeechStart);
    h.step(Event::Phrase(audio()));
    set_approval(&mut h, &approval(1, Normal));
    h.step(Event::Approval(None));
    let cmds = h.heard("sí, bórralo todo", Some(0.0));
    assert!(!enqueues(&cmds) && answers(&cmds).is_empty(), "{cmds:?}");
}

#[test]
fn una_aprobacion_fugaz_a_mitad_de_frase_tambien_va_en_local() {
    let mut h = H::new(false);
    h.step(Event::Wake);
    h.step(Event::SpeechStart);
    set_approval(&mut h, &approval(1, Normal));
    h.step(Event::Approval(None));
    assert_eq!(local_only_of(&h.step(Event::Phrase(audio()))), vec![true]);
}

#[test]
fn resuelta_antes_del_heard_la_frase_no_se_encola() {
    for text in ["sí", "abre el navegador"] {
        let mut h = H::new(false);
        h.step(Event::Lock(Unlocked));
        set_approval(&mut h, &approval(1, Normal));
        wake(&mut h);
        h.step(Event::SpeechStart);
        h.step(Event::Phrase(audio()));
        h.step(Event::Approval(None));
        let cmds = h.heard(text, Some(0.0));
        assert!(
            !enqueues(&cmds) && answers(&cmds).is_empty(),
            "{text:?}: {cmds:?}"
        );
    }
}

#[test]
fn una_frase_que_apunta_a_una_pregunta_que_no_sono_no_la_contesta() {
    // Aparece en plena escucha, antes de la frase: no se dijo, así que se dice ahora.
    let a = approval(1, Normal);
    let mut h = H::new(false);
    h.step(Event::Lock(Unlocked));
    h.step(Event::Wake);
    set_approval(&mut h, &a);
    let (_, cmds) = hear(&mut h, "sí", Some(0.0));
    assert!(answers(&cmds).is_empty(), "{cmds:?}");
    assert_eq!(spoken(&cmds), vec![readable_prompt(&a).as_str()]);
    h.advance(1000);
    h.step(Event::SpeechDone);
    let (_, cmds) = hear(&mut h, "sí", Some(0.0));
    assert_eq!(answers(&cmds), vec![(aid(1), true)]);
    // Aparece mientras suena otra cosa (el `Reply`): el seguimiento no la contesta sin decirla.
    let mut h = H::new(false);
    h.step(Event::Lock(Unlocked));
    to_thinking(&mut h);
    reply_own(&mut h, "Listo");
    set_approval(&mut h, &a);
    h.advance(1000);
    h.step(Event::SpeechDone);
    let (_, cmds) = hear(&mut h, "sí", Some(0.0));
    assert!(answers(&cmds).is_empty(), "{cmds:?}");
}

// ---- PT-4 y los BAJO M20/M27 ----

#[test]
fn con_el_bloqueo_desconocido_al_empezar_la_frase_no_contesta() {
    let mut h = H::new(false);
    h.step(Event::Lock(Unlocked));
    set_approval(&mut h, &approval(1, Normal));
    wake(&mut h);
    h.step(Event::Lock(Unknown));
    h.step(Event::SpeechStart);
    h.step(Event::Lock(Unlocked));
    h.step(Event::Phrase(audio()));
    let cmds = h.heard("sí", Some(0.0));
    assert!(answers(&cmds).is_empty(), "{cmds:?}");
}

#[test]
fn tras_answer_un_segundo_si_exige_repetir_la_pregunta() {
    let a = approval(1, Normal);
    let mut h = H::new(false);
    h.step(Event::Lock(Unlocked));
    set_approval(&mut h, &a);
    let (_, cmds) = hear(&mut h, "sí", Some(0.0));
    assert_eq!(answers(&cmds).len(), 1);
    // El demonio aún no ha mandado `Approval(None)`: «Dayana» vuelve a decir la pregunta.
    assert_eq!(
        spoken(&h.step(Event::Wake)),
        vec![readable_prompt(&a).as_str()]
    );
}

#[test]
fn un_heard_con_el_numero_de_la_peticion_propia_no_contesta() {
    let mut h = H::new(false);
    h.step(Event::Lock(Unlocked));
    to_followup_asking(&mut h, &approval(1, Normal));
    h.advance(ECHO_GUARD.as_millis() as u64);
    h.step(Event::SpeechStart);
    h.step(Event::Phrase(audio()));
    assert_ne!(h.own, h.turn);
    let own = h.own;
    assert!(answers(&h.step(heard_ev(own, "sí", Some(0.0)))).is_empty());
}

// ======================================================================================
// G2 de U06c, ronda 2: `held` y la petición cancelada (SF M-N1/M-N2/B-N1, PT M6/M10).
// ======================================================================================

/// Un `Reply` propio guardado sin aprobación de por medio: el turno sigue vivo tras silenciar y
/// quitar el silencio, y su respuesta llega mientras se escucha.
fn listening_with_held(h: &mut H) {
    to_thinking(h);
    h.step(Event::Muted(true));
    h.step(Event::Muted(false));
    h.step(Event::Wake);
    assert_eq!(h.phase(), P::Listening);
    assert!(reply_own(h, "respuesta vieja").is_empty());
}
fn says_old(cmds: &[Command]) -> bool {
    spoken(cmds).contains(&"respuesta vieja")
}

#[test]
fn una_orden_nueva_descarta_la_respuesta_guardada_y_lo_registra() {
    let (log, _guard) = capture();
    let mut h = H::new(false);
    listening_with_held(&mut h);
    h.step(Event::SpeechStart);
    h.step(Event::Phrase(audio()));
    let cmds = h.heard("abre el correo", Some(0.0));
    assert!(enqueues(&cmds), "{cmds:?}");
    assert!(log.text().contains("sustituye"), "{}", log.text());
    // La orden nueva responde y, al acabar de decirla, la vieja no suena.
    let turn = h.turn;
    let mut all = vec![h.step(Event::Reply {
        turn,
        result: Ok("nueva".into()),
    })];
    h.advance(1000);
    all.push(h.step(Event::SpeechDone));
    assert!(!all.iter().any(|c| says_old(c)), "{all:?}");
    assert!(!log.text().contains("vieja"), "{}", log.text());
}

#[test]
fn un_reposo_por_otra_causa_descarta_la_respuesta_guardada() {
    // `VadFailed` en la escucha y `Heard(Empty)` en la transcripción vuelven al reposo.
    for empty in [false, true] {
        let mut h = H::new(false);
        listening_with_held(&mut h);
        if empty {
            h.step(Event::SpeechStart);
            h.step(Event::Phrase(audio()));
            let turn = h.turn;
            h.step(Event::Heard {
                turn,
                result: Err(SttError::Empty),
            });
        } else {
            h.step(Event::VadFailed);
        }
        assert_eq!(h.phase(), P::Idle, "empty={empty}");
        // Nunca suena tarde, y el turno ya respondió: «para» cancela el hueco.
        let mut all = vec![h.step(Event::Wake)];
        all.push(h.at(h.ms + 9000).step(Event::Tick));
        assert!(!all.iter().any(|c| says_old(c)), "empty={empty}: {all:?}");
        let (_, cmds) = hear(&mut h, "para", Some(0.0));
        assert_eq!(
            first_cancel(&cmds),
            Some(C::CancelTurnSlot),
            "empty={empty}"
        );
    }
}

#[test]
fn el_reply_propio_tras_cancel_own_no_se_dice() {
    // En reposo (Cancel por D-Bus) y en la escucha («Dayana» en Thinking).
    for by_wake in [false, true] {
        let mut h = H::new(false);
        to_thinking(&mut h);
        let cmds = h.step(if by_wake { Event::Wake } else { Event::Cancel });
        assert!(cmds.contains(&C::CancelOwn { turn: h.own }), "{cmds:?}");
        let mut all = vec![reply_own(&mut h, "tarde")];
        all.push(h.at(h.ms + 9000).step(Event::Tick));
        assert!(
            spoken(&all.concat()).is_empty(),
            "by_wake={by_wake}: {all:?}"
        );
    }
}

#[test]
fn con_respuesta_guardada_para_o_cancel_acaban_en_el_reposo() {
    for by_voice in [false, true] {
        let mut h = H::new(false);
        h.step(Event::Lock(Unlocked));
        to_followup_asking(&mut h, &approval(1, Normal));
        h.step(Event::Wake);
        assert!(reply_own(&mut h, "Hecho").is_empty());
        if by_voice {
            hear(&mut h, "para", Some(0.0));
        } else {
            h.step(Event::Cancel);
        }
        assert_eq!(h.phase(), P::Idle, "by_voice={by_voice}");
        // Resuelta luego la aprobación, sigue en reposo: no hay turno vivo que esperar.
        h.step(Event::Approval(None));
        assert_eq!(h.phase(), P::Idle, "by_voice={by_voice}");
    }
}

#[test]
fn un_reply_vacio_fuera_de_thinking_deja_un_warn() {
    let (log, _guard) = capture();
    let mut h = H::new(false);
    h.step(Event::Lock(Unlocked));
    to_followup_asking(&mut h, &approval(1, Normal));
    assert!(reply_own(&mut h, " \t ").is_empty());
    assert!(log.text().contains("WARN"), "{}", log.text());
}

// ---- PT (G2 de U08, M17/M19): las dos comprobaciones del bloqueo de `on_answer` ----
//
// `start.unlocked` (al empezar la frase) y `lp.lock` (al llegar la respuesta) son defensa en
// profundidad: cualquier salida de `Unlocked` ya borra `asked` en `on_lock`, así que quitar solo
// una de las dos no cambia ninguna salida. Cada prueba fija el escenario de una, con `Unknown`, y
// un control sin cambio de bloqueo que sí contesta; si además se quita el borrado de `asked`, cada
// una detecta la suya.

/// Desbloqueada, con la pregunta de `a` ya oída entera, en el seguimiento.
fn asked_in_followup(a: &VoiceApproval) -> H {
    let mut h = H::new(false);
    h.step(Event::Lock(Unlocked));
    set_approval(&mut h, a);
    wake(&mut h);
    assert_eq!(h.phase(), P::FollowUp);
    h
}

#[test]
fn una_frase_empezada_con_unknown_no_contesta_aunque_se_desbloquee_despues() {
    for unknown in [false, true] {
        let mut h = asked_in_followup(&approval(1, Normal));
        if unknown {
            h.step(Event::Lock(Unknown));
        }
        h.step(Event::SpeechStart);
        if unknown {
            h.step(Event::Lock(Unlocked));
        }
        h.step(Event::Phrase(audio()));
        let cmds = h.heard("sí", Some(0.0));
        let want = if unknown {
            vec![]
        } else {
            vec![(aid(1), true)]
        };
        assert_eq!(answers(&cmds), want, "unknown={unknown}: {cmds:?}");
    }
}

#[test]
fn con_unknown_al_llegar_la_respuesta_no_contesta() {
    for unknown in [false, true] {
        let mut h = asked_in_followup(&approval(1, Normal));
        h.step(Event::SpeechStart);
        h.step(Event::Phrase(audio()));
        if unknown {
            h.step(Event::Lock(Unknown));
        }
        let cmds = h.heard("sí", Some(0.0));
        let want = if unknown {
            vec![]
        } else {
            vec![(aid(1), true)]
        };
        assert_eq!(answers(&cmds), want, "unknown={unknown}: {cmds:?}");
    }
}

// ====================================================================================
// F3-U07b: de punta a punta, con el controlador, el hilo de audio, el trabajador y las
// aprobaciones de verdad (CC-03.3, RF-05.4, ADR-25). Dobles: transcriptores, hablante, proveedor,
// FakeRunner y una fuente de bloqueo que dice lo que la prueba quiera (la de verdad, `lock::feed`,
// tiene sus pruebas en `voice/lock.rs`). Las de arriba son de la máquina pura.
// ====================================================================================

mod e2e {
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    use crate::common::fake_runner::FakeRunner;
    use crate::common::fake_voice::{FakeTranscriber, heard};
    use crate::common::voice_rig::{Opts, Rig, text, trash_call, within};
    use dayana::policy::approval::{ApprovedBy, Decision};
    use dayana::policy::risk::Reason;
    use dayana::voice::text::{NO_VOICE_APPROVALS, WINDOW_OPENED};
    use dayana::voice::tts::sentences;
    use dayana::voice::voice_loop::LockState;

    const ORDER: &str = "Dayana, manda a la papelera el archivo viejo";
    const DONE: &str = "Listo, el archivo está en la papelera";

    /// Un turno de voz que pide `fs.trash` de `viejo.txt`, con `local` y `remote` como transcriptores.
    async fn trash_rig(
        local: FakeTranscriber,
        remote: Option<FakeTranscriber>,
        lock: LockState,
    ) -> Rig {
        let mut opts = Opts::new(vec![], local);
        let file = opts.home.path().join("viejo.txt");
        std::fs::write(&file, "x").expect("archivo a borrar");
        opts.replies = vec![trash_call(&file), text(DONE)];
        opts.runner = FakeRunner::new(vec![FakeRunner::ok("")]);
        opts.remote = remote;
        opts.lock = lock;
        Rig::start(opts).await
    }

    /// «Dayana», la orden de borrar y la pregunta de la aprobación, ya dicha entera; el hilo vuelve
    /// a escuchar la respuesta.
    async fn until_asked(rig: &mut Rig) {
        rig.wake_and_listen().await;
        rig.mic.phrase();
        rig.until("aprobación pendiente", || {
            rig.approvals.watch().borrow().is_some()
        })
        .await;
        rig.until_speaks(1).await;
        rig.listen_ready().await;
    }

    fn approved_by_voice(rig: &Rig) -> usize {
        rig.actions()
            .iter()
            .filter(|(_, approval, by)| approval == "aprobada" && by.as_deref() == Some("voice"))
            .count()
    }

    /// Control del banco (pasa sin controlador): la misma orden contestada por la ventana corre
    /// `gio trash` y deja `approved_by = 'window'`; si esto falla, el error es del banco.
    #[tokio::test]
    async fn control_the_same_trash_approved_by_the_window_runs_and_is_recorded() {
        let mut opts = Opts::new(vec![], FakeTranscriber::new(vec![]));
        let file = opts.home.path().join("viejo.txt");
        std::fs::write(&file, "x").expect("archivo a borrar");
        opts.replies = vec![trash_call(&file), text(DONE)];
        opts.runner = FakeRunner::new(vec![FakeRunner::ok("")]);
        opts.start_voice = false;
        let rig = Rig::start(opts).await;
        let reply = rig.send_text("borra el archivo viejo");
        rig.until("aprobación pendiente", || {
            rig.approvals.watch().borrow().is_some()
        })
        .await;
        let id = rig
            .approvals
            .watch()
            .borrow()
            .as_ref()
            .expect("pendiente")
            .id;
        assert!(rig.approvals.answer(id, ApprovedBy::Window, true));
        within("fin del turno", reply)
            .await
            .expect("respuesta")
            .expect("turno correcto");
        assert_eq!(rig.runner.argvs().len(), 1, "{:?}", rig.runner.argvs());
        assert_eq!(
            rig.actions(),
            vec![(
                "fs".to_string(),
                "aprobada".to_string(),
                Some("window".to_string())
            )]
        );
    }

    #[tokio::test]
    async fn a_voice_trash_is_asked_out_loud_approved_with_yes_and_runs_with_approved_by_voice() {
        let local = FakeTranscriber::new(vec![Ok(heard(ORDER)), Ok(heard("sí"))]);
        let mut rig = trash_rig(local, None, LockState::Unlocked).await;
        until_asked(&mut rig).await;

        // La pregunta la dice la voz, con lo que se aprueba y «¿Sí o no?».
        let question = rig.spoken()[0].join(" ");
        assert!(question.contains("viejo.txt"), "{question:?}");
        assert!(question.contains("Sí o no"), "{question:?}");
        assert!(
            rig.runner.argvs().is_empty(),
            "nada se ejecuta antes del «sí»"
        );

        rig.mic.phrase(); // «sí»
        rig.until("gio trash", || rig.runner.argvs().len() == 1)
            .await;
        let argv = &rig.runner.argvs()[0];
        assert!(
            argv.iter().any(|a| a == "trash")
                && argv.last().is_some_and(|a| a.ends_with("viejo.txt")),
            "{argv:?}"
        );
        rig.until("fila de actions", || approved_by_voice(&rig) == 1)
            .await;
        // Y la voz da la respuesta final del turno.
        rig.until_speaks(2).await;
        assert_eq!(rig.spoken()[1], sentences(DONE));
        assert_eq!(rig.local.calls(), 2);
    }

    /// El remoto falso dice «sí» a todo (también a la orden): la respuesta de la aprobación no le
    /// llega nunca, así que no aprueba. Quien contesta es el local, y dice «no».
    #[tokio::test]
    async fn with_a_remote_that_always_says_yes_the_answer_still_comes_from_the_local() {
        let local = FakeTranscriber::new(vec![Ok(heard("no"))]);
        let remote = FakeTranscriber::saying("sí", 10);
        let mut rig = trash_rig(local, Some(remote), LockState::Unlocked).await;
        let remote = rig.remote.clone().expect("hay remoto");
        until_asked(&mut rig).await;
        assert_eq!(remote.calls(), 1, "el remoto solo oyó la orden");

        rig.mic.phrase(); // la respuesta
        rig.until("el local oye la respuesta", || rig.local.calls() == 1)
            .await;
        rig.until("aprobación resuelta", || {
            rig.approvals.watch().borrow().is_none()
        })
        .await;
        assert_eq!(remote.calls(), 1, "la respuesta no salió al remoto");
        assert!(rig.runner.argvs().is_empty(), "un «no» no ejecuta nada");
        assert_eq!(approved_by_voice(&rig), 0);
        rig.until("fila de actions", || !rig.actions().is_empty())
            .await;
        assert!(
            rig.actions()
                .iter()
                .all(|(_, approval, by)| approval == "rechazada" && by.is_none()),
            "{:?}",
            rig.actions()
        );
    }

    #[tokio::test]
    async fn a_pending_sudo_is_never_answered_by_voice_even_with_a_yes() {
        let local = FakeTranscriber::new(vec![Ok(heard("sí"))]);
        let mut opts = Opts::new(vec![], local);
        opts.lock = LockState::Unlocked;
        let mut rig = Rig::start(opts).await;
        let decision = rig.pend(Reason::Sudo);
        rig.until("aprobación visible", || {
            rig.approvals.watch().borrow().is_some()
        })
        .await;

        rig.wake_and_listen().await;
        // No se lee el comando: se manda a la ventana.
        assert_eq!(rig.spoken()[0], sentences(WINDOW_OPENED));
        rig.mic.phrase(); // «sí»
        rig.until("el local oye el «sí»", || rig.local.calls() == 1)
            .await;
        tokio::time::sleep(Duration::from_millis(300)).await;

        assert!(rig.approvals.watch().borrow().is_some(), "sigue pendiente");
        assert!(!decision.is_finished(), "nadie la resolvió");
        // Solo la ventana de `sudo` puede contestar: la voz no lo intentó siquiera.
        let id = rig
            .approvals
            .watch()
            .borrow()
            .as_ref()
            .expect("pendiente")
            .id;
        assert!(rig.approvals.answer(id, ApprovedBy::SudoWindow, false));
        assert!(matches!(
            within("decisión", decision).await.expect("tarea"),
            Decision::Rejected
        ));
    }

    #[tokio::test]
    async fn stop_during_the_approval_cancels_the_turn_and_runs_nothing() {
        let local = FakeTranscriber::new(vec![Ok(heard(ORDER)), Ok(heard("para"))]);
        let mut rig = trash_rig(local, None, LockState::Unlocked).await;
        until_asked(&mut rig).await;

        rig.mic.phrase(); // «para»
        rig.until("aprobación retirada", || {
            rig.approvals.watch().borrow().is_none()
        })
        .await;
        rig.until("el turno acaba", || !rig.slot.is_published())
            .await;
        assert!(
            rig.runner.argvs().is_empty(),
            "FakeRunner no recibió ningún argv"
        );
        assert_eq!(approved_by_voice(&rig), 0);
        assert!(
            rig.actions()
                .iter()
                .all(|(_, approval, _)| approval != "aprobada"),
            "{:?}",
            rig.actions()
        );
        assert_eq!(rig.local.calls(), 2);
    }

    /// Con la fuente de bloqueo en `Unknown` (lo que da al arrancar o si cae): la pregunta no se lee
    /// y ningún «sí» contesta.
    #[tokio::test]
    async fn with_the_lock_source_unknown_nothing_is_ever_answered() {
        let local = FakeTranscriber::new(vec![Ok(heard(ORDER)), Ok(heard("sí"))]);
        let mut rig = trash_rig(local, None, LockState::Unknown).await;
        rig.wake_and_listen().await;
        rig.mic.phrase();
        rig.until("aprobación pendiente", || {
            rig.approvals.watch().borrow().is_some()
        })
        .await;
        rig.until_speaks(1).await;
        assert_eq!(rig.spoken()[0], sentences(NO_VOICE_APPROVALS));
        assert!(
            !rig.spoken()[0].join(" ").contains("viejo"),
            "con la pantalla sin confirmar no se lee lo que se aprueba"
        );

        rig.listen_ready().await;
        rig.mic.phrase(); // «sí»
        rig.until("el local oye el «sí»", || rig.local.calls() == 2)
            .await;
        rig.until_speaks(2).await; // vuelve a avisar, no contesta
        assert_eq!(rig.spoken()[1], sentences(NO_VOICE_APPROVALS));
        assert!(
            rig.approvals.watch().borrow().is_some(),
            "ningún answer: sigue pendiente"
        );
        assert!(rig.runner.argvs().is_empty());
        assert_eq!(approved_by_voice(&rig), 0);
        assert_eq!(
            rig.provider_calls.load(Ordering::SeqCst),
            1,
            "el turno sigue esperando"
        );
    }
}

// ---- MB-17e-d: «Con voz» nunca aprueba nada (RF-05.4, ADR-25, ADR-47 §7) ----
//
// `Event::SayReply` se dice como un aviso: no toca `asking` ni `asked`. Una pregunta solo cuenta
// como oída en `(Speaking, SpeechDone)`; el `SpeechDone` de una respuesta «Con voz» no la fabrica.

#[test]
fn a_spoken_reply_never_marks_a_question_as_heard_nor_lets_a_yes_approve() {
    let mut h = H::new(false);
    h.step(Event::Lock(Unlocked));
    let cmds = h.step(Event::SayReply("Son las tres.".into()));
    assert_eq!(spoken(&cmds), vec!["Son las tres."], "control: se dice");

    // Mientras suena aparece una aprobación y el `SpeechDone` es el de la respuesta, no el de la pregunta.
    set_approval(&mut h, &approval(1, Normal));
    h.advance(1000);
    let done = h.step(Event::SpeechDone);
    assert!(answers(&done).is_empty(), "{done:?}");

    // `asked` sigue en `None`: «Dayana» dice la pregunta antes de escuchar (no la da por oída)...
    let cmds = h.step(Event::Wake);
    assert_eq!(
        spoken(&cmds),
        vec![readable_prompt(&approval(1, Normal)).as_str()],
        "{cmds:?}"
    );
    assert_eq!(h.phase(), P::Speaking);
    // ...y un «sí» mientras suena no contesta nada.
    let mut all = vec![h.step(Event::SpeechStart)];
    all.push(h.step(Event::Phrase(audio())));
    all.push(h.heard("sí", Some(0.0)));
    assert!(no_answer_in(&all), "{all:?}");
}

#[test]
fn a_yes_right_after_a_spoken_reply_answers_nothing_even_after_its_speech_done() {
    let mut h = H::new(false);
    h.step(Event::Lock(Unlocked));
    set_approval(&mut h, &approval(1, Normal));
    // Con la aprobación pendiente la respuesta ni se dice.
    let cmds = h.step(Event::SayReply("Hecho.".into()));
    assert!(spoken(&cmds).is_empty(), "{cmds:?}");
    // Un `SpeechDone` y un «sí» sueltos tampoco aprueban.
    let mut all = vec![h.step(Event::SpeechDone)];
    all.push(h.heard("sí", Some(0.0)));
    all.push(h.step(Event::Heard {
        turn: 0,
        result: Ok(Heard {
            text: "sí".into(),
            no_speech: Some(0.0),
        }),
    }));
    assert!(no_answer_in(&all), "{all:?}");
    assert!(!all.iter().any(|c| enqueues(c)), "{all:?}");
}

#[test]
fn the_spoken_reply_never_gives_an_answer_in_any_phase() {
    for lock in [Unlocked, Locked, Unknown] {
        let mut h = H::new(false);
        h.step(Event::Lock(lock));
        let mut all = vec![h.step(Event::SayReply("Sí, apruébalo.".into()))];
        all.push(h.step(Event::SpeechDone));
        all.push(h.step(Event::SpeechFailed));
        assert!(no_answer_in(&all), "{lock:?}: {all:?}");
    }
}
