#![cfg(target_os = "linux")]
#![allow(clippy::expect_used)]
// en pruebas, un fallo de preparación debe abortar con mensaje
// Este binario de pruebas no barre (`reaper::sweep`): el trabajador lanza solo dobles (FakeRunner).
#![allow(clippy::disallowed_methods)]

//! F3-U07b: el controlador de voz del demonio (RF-02.1 a RF-02.3, RF-02.1c, RF-03.1 a RF-03.3,
//! RF-03.5, RF-05.4, RF-08.1, RF-08.2, CC-01.2 a CC-01.5, CC-10.1, ADR-24, ADR-25). El hilo de audio es
//! el de verdad, con un micrófono de sockets (`common::voice_rig`); el trabajador, `run_worker`; el
//! proveedor, el ejecutor, los transcriptores y el hablante, dobles. Sin red, sin PipeWire, sin D-Bus.
//! Tiempo REAL: con `tokio::time::pause` el reloj avanzaría solo mientras se espera al hilo de audio.
//! Las aprobaciones de punta a punta (CC-03.3) están en `voice_approval.rs`.

use crate::common;

use std::time::Duration;

use std::fs;
use std::path::{Path, PathBuf};

use common::fake_voice::{FakeTranscriber, SpeakMode, SpeakerCall, heard};
use common::fake_voice::{fast, quiet};
use common::voice_rig::{
    MarkerWake, Mic, Opts, PHRASE_FRAMES, Rig, SILENCE, VOICE, approval_text, capture_logs,
    capture_trace_logs, test_pieces, text, within,
};
use dayana::agent::TurnError;
use dayana::alerts::AlertStore;
use dayana::daemon::{VoiceSample, VoiceState};
use dayana::meet_win::WHOLE_SYSTEM_TEXT;
use dayana::policy::approval::{ApprovedBy, Decision};
use dayana::policy::risk::Reason;
use dayana::voice::start::{DETECTOR, MODELS, WAKE_DIR, check_pieces, detector};
use dayana::voice::text::{BUSY, HERE, NO_VOICE_APPROVALS, PREVIEW};
use dayana::voice::tts::{SpeakEvent, sentences};
use dayana::voice::voice_loop::{DictateError, LockState, Phase};
use dayana::voice::{VoiceError, needs_tick, run_branch, voice_state, wait_stopped};
use dayana_common::config::VoiceConfig;
use dayana_common::dbus_api::WireMood;
use dayana_common::paths::Paths;
use dayana_voice::wake::WakeError;
use tokio::sync::mpsc::error::TryRecvError;
use tokio_util::sync::CancellationToken;

const HELLO: &str = "Hola, ¿en qué te ayudo?";
const SECOND: &str = "Claro, aquí tienes lo otro";

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

/// Espera (hasta 5 s) a que `cond` sea cierta, para las pruebas que no tienen `Rig`.
async fn wait_for(what: &str, mut cond: impl FnMut() -> bool) {
    within(what, async {
        while !cond() {
            tokio::time::sleep(ms(5)).await;
        }
    })
    .await;
}

// ---- la conversación completa ----

#[tokio::test]
async fn a_full_conversation_goes_from_dayana_to_the_spoken_reply_and_back_to_rest() {
    let local = FakeTranscriber::new(vec![
        Ok(heard("Dayana, dime algo")),
        Ok(heard("y otra cosa")),
        Ok(heard("para")),
    ]);
    let mut rig = Rig::start(Opts::new(vec![text(HELLO), text(SECOND)], local)).await;

    // «Dayana» -> escucha, sin pitido (CC-10.3: ya no existe). Con `stt = local`, el ayudante
    // arranca al oírla.
    rig.wake_and_listen().await;
    rig.until("el ayudante local arranca", || rig.local.starts() == 1)
        .await;

    // La frase -> texto -> turno -> respuesta hablada.
    rig.mic.phrase();
    rig.until_speaks(1).await;
    assert_eq!(rig.spoken()[0], sentences(HELLO));
    assert_eq!(*rig.link.transcript().borrow(), "dime algo");

    // Seguimiento sin «Dayana»: la misma sesión de voz.
    rig.listen_ready().await;
    rig.mic.phrase();
    rig.until_speaks(2).await;
    assert_eq!(rig.spoken()[1], sentences(SECOND));
    assert_eq!(*rig.link.transcript().borrow(), "y otra cosa");
    assert_eq!(
        rig.provider_calls.load(std::sync::atomic::Ordering::SeqCst),
        2
    );
    let (sessions, roles) = rig.voice_session();
    assert_eq!(sessions, 1, "el seguimiento no abre otra sesión");
    assert_eq!(roles.len(), 4, "{roles:?}");
    assert_eq!(rig.local.starts(), 1, "el ayudante no se reinicia a mitad");
    assert_eq!(rig.local.releases(), 0, "ni se suelta a mitad");

    // «Para» cierra la conversación: se sueltan el ayudante y piper, y `Transcript` vuelve a "".
    rig.listen_ready().await;
    rig.mic.phrase();
    rig.until("se suelta el ayudante", || rig.local.releases() >= 1)
        .await;
    rig.until("se suelta piper", || rig.count(&SpeakerCall::Release) >= 1)
        .await;
    rig.until_state(VoiceState::Idle).await;
    assert_eq!(*rig.link.transcript().borrow(), "");
}

// ---- privacidad (RF-02.1c) ----

#[tokio::test]
async fn the_remote_only_gets_listen_phrases_never_audio_from_before_the_detection() {
    let remote = FakeTranscriber::saying("Dayana, ¿qué hora es?", 3);
    let mut opts = Opts::new(vec![text("Son las tres")], FakeTranscriber::new(vec![]));
    opts.remote = Some(remote);
    let mut rig = Rig::start(opts).await;
    let remote = rig.remote.clone().expect("hay remoto");

    // Mucho audio antes de «Dayana» (más que el anillo de 10 tramas): nada sale al remoto.
    rig.mic.secret(40);
    rig.until("el detector vio el audio previo", || {
        rig.wake_probe.fed() >= 40
    })
    .await;
    assert_eq!(remote.calls(), 0, "sin «Dayana» no se transcribe nada");

    rig.wake_and_listen().await;
    rig.mic.phrase();
    rig.until("llega la frase al remoto", || remote.calls() == 1)
        .await;
    let audios = remote.audios();
    assert_eq!(audios.len(), 1);
    assert!(audios[0].contains(&VOICE), "la frase lleva la voz");
    assert!(
        audios[0].iter().all(|s| *s == SILENCE || *s == VOICE),
        "al remoto solo llega lo posterior a la detección (nada del audio previo ni la trama de «Dayana»)"
    );
    assert_eq!(
        rig.local.calls(),
        0,
        "el remoto responde: el local no se toca"
    );
    assert_eq!(
        rig.local.starts(),
        0,
        "con un remoto configurado el ayudante local no se precarga"
    );

    // Tras la respuesta, más audio sin voz de la orden no genera otra llamada.
    rig.until_speaks(1).await;
    rig.mic.secret(40);
    tokio::time::sleep(ms(200)).await;
    assert_eq!(remote.calls(), 1);
}

#[tokio::test]
async fn a_yes_no_answer_never_goes_to_the_remote_even_with_a_remote_configured() {
    let mut opts = Opts::new(vec![], FakeTranscriber::new(vec![Ok(heard("sí"))]));
    opts.remote = Some(FakeTranscriber::saying("sí", 5));
    opts.lock = LockState::Unlocked;
    let mut rig = Rig::start(opts).await;
    let remote = rig.remote.clone().expect("hay remoto");
    let decision = rig.pend(Reason::UnverifiedCommand);
    rig.until("aprobación visible", || {
        rig.approvals.watch().borrow().is_some()
    })
    .await;

    rig.wake_and_listen().await; // la pregunta suena entera y se pasa a escuchar la respuesta
    rig.mic.phrase();
    let decision = within("la decisión", decision).await.expect("tarea");
    match decision {
        Decision::Approved(granted) => assert_eq!(granted.by(), ApprovedBy::Voice),
        other => panic!("debía aprobarla la voz: {other:?}"),
    }
    assert_eq!(remote.calls(), 0, "CC-10.1: el «sí / no» no sale del PC");
    assert_eq!(rig.local.calls(), 1);
    assert!(
        rig.local.starts() >= 1,
        "con una aprobación pendiente el ayudante local arranca aunque stt sea remoto"
    );
}

// ---- cancelar ----

#[tokio::test]
async fn cancel_while_thinking_cancels_the_voice_turn_and_says_nothing() {
    let mut opts = Opts::new(
        vec![text("tarde")],
        FakeTranscriber::new(vec![Ok(heard("Dayana, dime algo"))]),
    );
    opts.provider_delay = Some(Duration::from_secs(30));
    let mut rig = Rig::start(opts).await;
    rig.wake_and_listen().await;
    rig.mic.phrase();
    rig.until("el turno de voz está en curso", || rig.slot.is_published())
        .await;

    // Solo el aviso de la voz: el `TurnSlot` lo cancela el demonio aparte, y aquí no se toca.
    rig.link.cancel_for_test();
    rig.until("el turno propio se cancela", || !rig.slot.is_published())
        .await;
    rig.until_state(VoiceState::Idle).await;
    assert!(
        rig.count(&SpeakerCall::Stop) >= 1,
        "Cancel() siempre corta la voz"
    );
    tokio::time::sleep(ms(100)).await;
    assert!(rig.spoken().is_empty(), "un turno cancelado no se dice");
}

#[tokio::test]
async fn cancel_while_speaking_stops_the_voice_and_goes_back_to_rest() {
    let mut opts = Opts::new(
        vec![text(HELLO)],
        FakeTranscriber::new(vec![Ok(heard("Dayana, dime algo"))]),
    );
    opts.speaker = SpeakMode::Manual;
    let mut rig = Rig::start(opts).await;
    rig.wake_and_listen().await;
    rig.mic.phrase();
    rig.until_speaks(1).await;
    rig.until_state(VoiceState::Speaking).await;

    rig.link.cancel_for_test();
    rig.until("StopSpeaking", || rig.count(&SpeakerCall::Stop) == 1)
        .await;
    rig.until_state(VoiceState::Idle).await;
    // El `Done` rezagado que dejó `stop` en el canal no hace nada (y no habla de nuevo).
    tokio::time::sleep(ms(150)).await;
    assert_eq!(rig.spoken().len(), 1);
    assert_eq!(*rig.link.state().borrow(), VoiceState::Idle);
}

/// MB-16 (RF-06.8, D-38): «Dayana, ¿estás ahí?» manda exactamente un guiño por el canal de
/// emociones; una orden normal no manda ninguno.
#[tokio::test]
async fn are_you_there_sends_exactly_one_wink() {
    let mut opts = Opts::new(
        vec![],
        FakeTranscriber::new(vec![Ok(heard("Dayana, ¿estás ahí?")), Ok(heard("para"))]),
    );
    opts.lock = LockState::Unlocked;
    let mut rig = Rig::start(opts).await;
    rig.wake_and_listen().await;
    rig.mic.phrase();
    rig.until_speaks(1).await;
    assert_eq!(rig.spoken()[0], sentences(HERE));
    rig.until("llega el guiño", || !rig.mood.is_empty()).await;
    assert_eq!(rig.mood.try_recv().ok(), Some(WireMood::Wink));
    // Sin plazo fijo: «Aquí estoy» acaba, el seguimiento oye «para» y la voz vuelve al reposo. Lo
    // que hubiera mandado esa conversación ya está en el canal.
    rig.listen_ready().await;
    rig.mic.phrase();
    rig.until_state(VoiceState::Idle).await;
    assert_eq!(rig.spoken().len(), 1, "«para» no dice nada");
    let rest = rig.mood.try_recv();
    assert!(
        matches!(rest, Err(TryRecvError::Empty)),
        "un solo guiño y el canal sigue abierto: {rest:?}"
    );
}

/// SF MEDIO de MB-16: si Piper no puede decir «Aquí estoy», no hay guiño.
#[tokio::test]
async fn are_you_there_without_voice_sends_no_wink() {
    let mut opts = Opts::new(
        vec![],
        FakeTranscriber::new(vec![Ok(heard("Dayana, ¿estás ahí?"))]),
    );
    opts.speaker = SpeakMode::Failing;
    opts.lock = LockState::Unlocked;
    let mut rig = Rig::start(opts).await;
    rig.wake_and_listen().await;
    rig.mic.phrase();
    rig.until_speaks(1).await;
    assert_eq!(rig.spoken()[0], sentences(HERE));
    // `SpeechFailed` va tras la tanda de `Speak`: en reposo, la tanda ya se ejecutó entera.
    rig.until_state(VoiceState::Idle).await;
    let rest = rig.mood.try_recv();
    assert!(
        matches!(rest, Err(TryRecvError::Empty)),
        "sin «Aquí estoy» no hay guiño: {rest:?}"
    );
}

/// SEC M2 de U06c: tras `stop().await` hay que vaciar el canal de eventos. Si no, el `Done` que ya
/// estaba dentro llega con la pregunta nueva sonando y la da por oída entera: se aceptaría un «sí»
/// a una pregunta que nadie oyó.
#[tokio::test]
async fn a_done_left_in_the_channel_by_stop_never_ends_the_next_speech() {
    let mut opts = Opts::new(
        vec![],
        FakeTranscriber::new(vec![Ok(heard("Dayana, ¿estás ahí?"))]),
    );
    opts.speaker = SpeakMode::Manual;
    opts.lock = LockState::Unlocked;
    let mut rig = Rig::start(opts).await;
    rig.wake_and_listen().await;
    rig.mic.phrase();
    rig.until_speaks(1).await; // «Aquí estoy», sonando (modo manual: nunca termina solo)
    assert_eq!(rig.spoken()[0], sentences(HERE));

    // Aparece una aprobación y el usuario dice «Dayana» encima: se corta lo que suena y se dice la
    // pregunta, en la misma tanda de órdenes.
    let _decision = rig.pend(Reason::UnverifiedCommand);
    rig.until("aprobación visible", || {
        rig.approvals.watch().borrow().is_some()
    })
    .await;
    rig.mic.wake();
    rig.until_speaks(2).await;
    assert!(rig.count(&SpeakerCall::Stop) >= 1);

    tokio::time::sleep(ms(300)).await;
    assert_eq!(
        *rig.link.state().borrow(),
        VoiceState::Speaking,
        "la pregunta sigue sonando: el `Done` viejo no pudo terminarla"
    );
}

#[tokio::test]
async fn a_piper_failure_never_counts_as_speech_done() {
    let mut opts = Opts::new(vec![], FakeTranscriber::new(vec![]));
    opts.speaker = SpeakMode::Failing;
    opts.lock = LockState::Unlocked;
    let rig = Rig::start(opts).await;
    let _decision = rig.pend(Reason::UnverifiedCommand);
    rig.until("aprobación visible", || {
        rig.approvals.watch().borrow().is_some()
    })
    .await;

    rig.mic.wake();
    rig.until_speaks(1).await; // se intentó decir la pregunta y Piper falló
    // G2 del cierre de F3 (MEDIO): vuelve al reposo enseguida, sin esperar los 60 s.
    rig.until_state(VoiceState::Idle).await;
    tokio::time::sleep(ms(300)).await;
    // Una pregunta muda no cuenta como oída: ni seguimiento ni escucha de la respuesta.
    assert_eq!(*rig.link.state().borrow(), VoiceState::Idle);
    assert_eq!(
        rig.vad_resets.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "no se pasó a Listen"
    );
    assert!(rig.approvals.watch().borrow().is_some(), "sigue pendiente");
}

/// G2 del cierre de F3 (ALTO): la pregunta que se corta a mitad (`SpeakEvent::Failed`) no cuenta
/// como oída: la voz vuelve al reposo ya, sin escuchar la respuesta, y la aprobación sigue pendiente.
#[tokio::test]
async fn a_question_cut_by_a_tts_failure_never_counts_as_heard() {
    let mut opts = Opts::new(vec![], FakeTranscriber::new(vec![]));
    opts.speaker = SpeakMode::Manual;
    opts.lock = LockState::Unlocked;
    let rig = Rig::start(opts).await;
    let _decision = rig.pend(Reason::UnverifiedCommand);
    rig.until("aprobación visible", || {
        rig.approvals.watch().borrow().is_some()
    })
    .await;

    rig.mic.wake();
    rig.until_speaks(1).await;
    rig.until_state(VoiceState::Speaking).await;
    rig.speak_tx
        .send(SpeakEvent::SentenceStarted(0))
        .await
        .expect("evento");
    rig.speak_tx.send(SpeakEvent::Failed).await.expect("evento");
    rig.until_state(VoiceState::Idle).await;
    assert_eq!(
        rig.vad_resets.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "no se pasó a Listen"
    );
    assert!(rig.approvals.watch().borrow().is_some(), "sigue pendiente");
}

#[tokio::test]
async fn cancel_cuts_a_transcription_in_flight_and_releases_the_helpers() {
    let local = FakeTranscriber::new(vec![Ok(heard("Dayana, dime algo"))])
        .with_delay(Duration::from_secs(30));
    let mut rig = Rig::start(Opts::new(vec![], local)).await;
    rig.wake_and_listen().await;
    rig.mic.phrase();
    rig.until("la transcripción empieza", || rig.local.calls() == 1)
        .await;

    rig.link.cancel_for_test();
    // Se cancela lo que esté en curso y se espera a ello antes de soltar el ayudante.
    rig.until("se suelta el ayudante", || rig.local.releases() >= 1)
        .await;
    rig.until_state(VoiceState::Idle).await;
    assert_eq!(
        *rig.link.transcript().borrow(),
        "",
        "nunca llegó a haber texto"
    );
}

#[tokio::test]
async fn dayana_does_not_touch_a_text_turn_in_flight() {
    let mut opts = Opts::new(
        vec![text("respuesta de texto")],
        FakeTranscriber::new(vec![]),
    );
    opts.provider_delay = Some(ms(1500));
    let rig = Rig::start(opts).await;
    let reply = rig.send_text("hola");
    rig.until("el turno de texto está en curso", || {
        rig.slot.is_published()
    })
    .await;

    rig.mic.wake();
    rig.until_state(VoiceState::Listening).await;
    assert!(
        rig.slot.is_published(),
        "«Dayana» no cancela el turno de texto"
    );

    let reply = within("la respuesta de texto", reply)
        .await
        .expect("respuesta");
    let (_, answer) = reply.expect("el turno de texto termina bien");
    assert_eq!(answer, "respuesta de texto");
}

/// PT MEDIO M11 (RF-08.1): «para» por voz, sin turno de voz propio, corta el turno de TEXTO en curso.
#[tokio::test]
async fn stop_by_voice_cancels_a_text_turn_in_flight() {
    let mut opts = Opts::new(
        vec![text("tarde")],
        FakeTranscriber::new(vec![Ok(heard("para"))]),
    );
    opts.provider_delay = Some(Duration::from_secs(3));
    let mut rig = Rig::start(opts).await;
    let reply = rig.send_text("hola");
    rig.until("el turno de texto está en curso", || {
        rig.slot.is_published()
    })
    .await;

    rig.wake_and_listen().await;
    rig.mic.phrase(); // «para»
    let reply = within("la respuesta de texto", reply)
        .await
        .expect("respuesta");
    assert!(matches!(reply, Err(TurnError::Cancelled)), "{reply:?}");
}

#[tokio::test]
async fn a_full_queue_makes_dayana_say_she_is_busy() {
    let mut opts = Opts::new(
        vec![text("a"), text("b")],
        FakeTranscriber::new(vec![Ok(heard("Dayana, dime algo"))]),
    );
    opts.queue_cap = 1;
    opts.provider_delay = Some(ms(2500));
    let mut rig = Rig::start(opts).await;
    let _first = rig.send_text("uno");
    rig.until("el primero está en curso", || rig.slot.is_published())
        .await;
    let _second = rig.send_text("dos"); // llena la cola de 1

    rig.wake_and_listen().await;
    rig.mic.phrase();
    rig.until_speaks(1).await;
    assert_eq!(rig.spoken()[0], sentences(BUSY));
}

// ---- bloqueo ----

#[tokio::test]
async fn the_initial_lock_value_and_its_changes_reach_the_loop() {
    let mut opts = Opts::new(vec![], FakeTranscriber::new(vec![]));
    opts.lock = LockState::Unlocked;
    let rig = Rig::start(opts).await;
    let _decision = rig.pend(Reason::UnverifiedCommand);
    rig.until("aprobación visible", || {
        rig.approvals.watch().borrow().is_some()
    })
    .await;

    // Desbloqueada desde el arranque: la pregunta entera.
    rig.mic.wake();
    rig.until_speaks(1).await;
    let question = rig.spoken()[0].join(" ");
    assert!(question.contains("Sí o no"), "{question:?}");
    assert_ne!(rig.spoken()[0], sentences(NO_VOICE_APPROVALS));

    // Sin saber el bloqueo, la pregunta ya no se lee. (Con `Locked` el micrófono se cierra y no se
    // oiría «Dayana»: eso lo prueba `locking_closes_the_mic_…`.)
    rig.lock
        .send(LockState::Unknown)
        .expect("el controlador escucha");
    // shortcut: el bucle de voz copia el bloqueo en su propio estado y no hay forma de observarlo
    // desde la prueba; 150 ms dan margen de sobra. Mejorar si el bucle expone un contador.
    tokio::time::sleep(ms(150)).await;
    rig.mic.wake();
    rig.until_speaks(2).await;
    assert_eq!(rig.spoken()[1], sentences(NO_VOICE_APPROVALS));
}

/// SF ALTO 1 de la G2: sin fuente de bloqueo no se sabe si la pantalla sigue desbloqueada. Falla
/// cerrado: pasa a `Unknown` y ningún «sí» contesta, aunque la pregunta ya sonara entera.
#[tokio::test]
async fn a_closed_lock_source_falls_back_to_unknown_and_no_yes_is_answered() {
    let (_guard, log) = capture_logs();
    let mut opts = Opts::new(vec![], FakeTranscriber::new(vec![Ok(heard("sí"))]));
    opts.lock = LockState::Unlocked;
    let mut rig = Rig::start(opts).await;
    let decision = rig.pend(Reason::UnverifiedCommand);
    rig.until("aprobación visible", || {
        rig.approvals.watch().borrow().is_some()
    })
    .await;
    rig.wake_and_listen().await; // la pregunta suena entera y se pasa a escuchar la respuesta
    assert!(rig.spoken()[0].join(" ").contains("Sí o no"));

    // Se suelta el único emisor de la fuente de bloqueo.
    rig.lock = tokio::sync::watch::channel(LockState::Unlocked).0;
    rig.until("warn! de la fuente cerrada", || {
        log.text()
            .lines()
            .any(|l| l.contains("WARN") && l.contains("fuente de bloqueo se cerró"))
    })
    .await;
    rig.mic.phrase(); // «sí»
    rig.until("el local oye el «sí»", || rig.local.calls() == 1)
        .await;
    rig.until_speaks(2).await;
    assert_eq!(rig.spoken()[1], sentences(NO_VOICE_APPROVALS));
    tokio::time::sleep(ms(100)).await;
    assert!(
        rig.approvals.watch().borrow().is_some(),
        "ningún answer: sigue pendiente"
    );
    assert!(!decision.is_finished());
}

/// PT BAJO M16: una aprobación que ya estaba pendiente al arrancar el controlador llega al bucle.
#[tokio::test]
async fn an_approval_pending_before_the_controller_starts_reaches_the_loop() {
    let mut opts = Opts::new(vec![], FakeTranscriber::new(vec![]));
    opts.lock = LockState::Unlocked;
    opts.pending_at_start = Some(Reason::UnverifiedCommand);
    let rig = Rig::start(opts).await;
    rig.mic.wake();
    rig.until_speaks(1).await;
    let question = rig.spoken()[0].join(" ");
    assert!(question.contains("Sí o no"), "{question:?}");
}

/// F3-U08 (D-6): bloquear cierra el micrófono y la voz queda en `PausedLocked`; desbloquear lo
/// reabre en `DetectorOnly`.
#[tokio::test]
async fn locking_closes_the_mic_and_unlocking_reopens_it_in_detector_only() {
    let mut opts = Opts::new(vec![], FakeTranscriber::new(vec![]));
    opts.lock = LockState::Unlocked;
    let mut rig = Rig::start(opts).await;
    rig.until("el hilo abre el micrófono", || rig.mic.opened() == 1)
        .await;

    rig.lock
        .send(LockState::Locked)
        .expect("el controlador escucha");
    rig.until_state(VoiceState::PausedLocked).await;
    rig.until("el micrófono se cierra", || {
        rig.mic.try_send(SILENCE, 1).is_err()
    })
    .await;
    // Bloqueada no se oye «Dayana».
    assert_eq!(rig.mic.factory_calls(), 1, "cerrado, no se relanza");

    rig.lock
        .send(LockState::Unlocked)
        .expect("el controlador escucha");
    rig.until("la captura se relanza con la fábrica", || {
        rig.mic.factory_calls() == 2 && rig.mic.opened() == 2
    })
    .await;
    rig.until_state(VoiceState::Idle).await;
    // Reabre en `DetectorOnly`: una frase sin «Dayana» no se transcribe...
    let fed = rig.wake_probe.fed();
    rig.mic.phrase();
    rig.until("el detector vio la frase entera", || {
        rig.wake_probe.fed() >= fed + PHRASE_FRAMES
    })
    .await;
    assert_eq!(rig.local.calls(), 0);
    // ...y «Dayana» sí funciona.
    rig.wake_and_listen().await;
}

/// F3-U08: bloqueada desde el arranque, el micrófono se cierra enseguida; `Unknown` después no lo
/// reabre (solo desbloquear).
#[tokio::test]
async fn locked_at_start_pauses_and_unknown_does_not_reopen() {
    let mut opts = Opts::new(vec![], FakeTranscriber::new(vec![]));
    opts.lock = LockState::Locked;
    let rig = Rig::start(opts).await;
    rig.until_state(VoiceState::PausedLocked).await;
    rig.until("el micrófono se cierra", || {
        rig.mic.try_send(SILENCE, 1).is_err()
    })
    .await;
    rig.lock
        .send(LockState::Unknown)
        .expect("el controlador escucha");
    tokio::time::sleep(ms(300)).await;
    assert_eq!(*rig.link.state().borrow(), VoiceState::PausedLocked);
    assert_eq!(rig.mic.factory_calls(), 1, "con `Unknown` sigue cerrado");
}

// ---- silenciar ----

#[tokio::test]
async fn muting_closes_the_mic_and_unmuting_reopens_it_in_detector_only() {
    let mut rig = Rig::start(Opts::new(vec![], FakeTranscriber::new(vec![]))).await;
    rig.until("el hilo abre el micrófono", || rig.mic.opened() == 1)
        .await;
    assert_eq!(rig.mic.factory_calls(), 1);

    rig.link.set_muted_for_test(true);
    rig.until_state(VoiceState::Muted).await;
    rig.until("el micrófono se cierra (R-34)", || {
        rig.mic.try_send(SILENCE, 1).is_err()
    })
    .await;
    rig.until("se suelta piper y el ayudante", || {
        rig.count(&SpeakerCall::Release) >= 1 && rig.local.releases() >= 1
    })
    .await;

    rig.link.set_muted_for_test(false);
    rig.until("la captura se relanza con la fábrica", || {
        rig.mic.factory_calls() == 2 && rig.mic.opened() == 2
    })
    .await;
    rig.until_state(VoiceState::Idle).await;

    // Reabre en `DetectorOnly`: una frase sin «Dayana» no se segmenta ni se transcribe...
    let fed = rig.wake_probe.fed();
    rig.mic.phrase();
    rig.until("el detector vio la frase entera", || {
        rig.wake_probe.fed() >= fed + PHRASE_FRAMES
    })
    .await;
    assert_eq!(rig.local.calls(), 0);
    assert_eq!(rig.vad_resets.load(std::sync::atomic::Ordering::SeqCst), 0);
    // ...y «Dayana» sí funciona.
    rig.wake_and_listen().await;
}

/// M11: tras una conversación, Silenciar y Activar relanzan el hilo con las MISMAS piezas
/// (`close_mic` -> `pieces` -> `open_mic` -> `spawn`) y su contador de muestras vuelve a 0. Las dos
/// «Dayana» son la 1.ª trama de su hilo: misma marca, así que sin el `refractory.reset()` de `open()`
/// la segunda se descartaría (ventana de 1 muestra) y la voz quedaría sorda.
#[tokio::test]
async fn after_a_conversation_mute_and_unmute_a_second_dayana_still_wakes_the_voice() {
    let local = FakeTranscriber::new(vec![Ok(heard("para"))]);
    let mut rig = Rig::start(Opts::new(vec![], local)).await;
    rig.wake_and_listen().await;
    rig.mic.phrase();
    rig.until("se suelta el ayudante", || rig.local.releases() >= 1)
        .await;
    rig.until_state(VoiceState::Idle).await;

    rig.link.set_muted_for_test(true);
    rig.until_state(VoiceState::Muted).await;
    rig.link.set_muted_for_test(false);
    rig.until("la captura se relanza con las mismas piezas", || {
        rig.mic.factory_calls() == 2 && rig.mic.opened() == 2
    })
    .await;
    rig.until_state(VoiceState::Idle).await;

    // Sin `wake_and_listen`: el `vad.reset()` de la reapertura ya movió su contador.
    let resets = rig.vad_resets.load(std::sync::atomic::Ordering::SeqCst);
    rig.mic.wake();
    rig.until_state(VoiceState::Listening).await;
    rig.until("el hilo de audio pasa a Listen", || {
        rig.vad_resets.load(std::sync::atomic::Ordering::SeqCst) > resets
    })
    .await;
}

/// PT MEDIO M8 (CC-01): en reposo y silenciada no corre el `Tick`; escuchando, sí.
#[tokio::test]
async fn there_are_no_ticks_at_rest_or_muted() {
    let (_guard, log) = capture_trace_logs();
    let ticks = || {
        log.text()
            .lines()
            .filter(|l| l.contains("voz: tick"))
            .count()
    };
    let mut rig = Rig::start(Opts::new(vec![], FakeTranscriber::new(vec![]))).await;
    tokio::time::sleep(ms(1000)).await;
    assert_eq!(ticks(), 0, "en reposo");

    rig.link.set_muted_for_test(true);
    rig.until_state(VoiceState::Muted).await;
    tokio::time::sleep(ms(1000)).await;
    assert_eq!(ticks(), 0, "silenciada");

    // Control: escuchando hay plazos, así que hay `Tick`.
    rig.link.set_muted_for_test(false);
    rig.until("la captura se relanza", || rig.mic.opened() == 2)
        .await;
    rig.wake_and_listen().await;
    assert!(ticks() > 0, "escuchando");
}

// ---- fallos ----

#[tokio::test]
async fn an_audio_thread_that_dies_alone_logs_one_error_and_does_not_take_the_daemon_down() {
    let (_guard, log) = capture_logs();
    let mut opts = Opts::new(vec![text("hola")], FakeTranscriber::new(vec![]));
    opts.panicking_detector = true;
    let rig = Rig::start(opts).await;
    rig.until("el hilo abre el micrófono", || rig.mic.opened() == 1)
        .await;

    rig.mic.silence(1); // el detector revienta con esta trama y el hilo muere
    rig.until("error! por el hilo de audio caído", || {
        log.text()
            .lines()
            .any(|l| l.contains("ERROR") && l.contains("hilo de audio"))
    })
    .await;
    tokio::time::sleep(ms(500)).await;
    let errors = log
        .text()
        .lines()
        .filter(|l| l.contains("ERROR") && l.contains("hilo de audio"))
        .count();
    assert_eq!(errors, 1, "un solo error!, no uno por cada Tick o evento");

    // La voz queda inerte y el demonio sigue: el modo texto responde.
    let reply = within("el modo texto", rig.send_text("hola"))
        .await
        .expect("respuesta");
    assert!(reply.is_ok());
}

/// SF ALTO 2 de la G2: si al cerrar el micrófono el hilo no devuelve sus piezas, no se puede
/// reabrir. Un solo `error!`, se sueltan el ayudante y piper, `Idle`, y el controlador termina.
#[tokio::test]
async fn a_mic_that_cannot_be_reopened_stops_the_voice_with_one_error() {
    let (_guard, log) = capture_logs();
    let mut opts = Opts::new(vec![text("hola")], FakeTranscriber::new(vec![]));
    opts.panicking_source = true;
    let mut rig = Rig::start(opts).await;
    let controller = rig.controller.take().expect("controlador");

    rig.link.set_muted_for_test(true);
    let ended = within("el controlador termina", controller)
        .await
        .expect("sin pánico");
    assert!(ended.is_ok(), "{ended:?}");
    let errors: Vec<String> = log
        .text()
        .lines()
        .filter(|l| l.contains("ERROR") && l.contains("hilo de audio"))
        .map(str::to_owned)
        .collect();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(
        errors[0].contains("revienta al soltarla"),
        "la causa del pánico va al registro: {errors:?}"
    );
    // U11 (R-30): sin hilo de audio la voz no está «en reposo»: está fuera.
    assert_eq!(*rig.link.state().borrow(), VoiceState::Off);
    assert_eq!(*rig.link.transcript().borrow(), "");
    assert!(rig.count(&SpeakerCall::Release) >= 1);
    assert!(rig.local.releases() >= 1);

    let reply = within("el modo texto", rig.send_text("hola"))
        .await
        .expect("respuesta");
    assert!(reply.is_ok());
}

/// R MEDIO 2 de la G2: con SIGTERM, el `select!` de `serve` suelta el futuro del controlador sin
/// pasar por `shutdown`. Soltarlo también para el hilo de audio y cierra el micrófono.
#[tokio::test]
async fn dropping_the_controller_future_stops_the_audio_thread() {
    let mut rig = Rig::start(Opts::new(vec![], FakeTranscriber::new(vec![]))).await;
    let controller = rig.controller.take().expect("controlador");
    controller.abort();
    let ended = within("la tarea se suelta", controller).await;
    assert!(ended.is_err_and(|e| e.is_cancelled()));
    assert!(
        rig.mic.try_send(SILENCE, 1).is_err(),
        "el hilo de audio soltó el micrófono al soltar el controlador"
    );
}

#[tokio::test]
async fn the_shutdown_ends_the_controller_and_closes_the_mic() {
    let mut rig = Rig::start(Opts::new(vec![], FakeTranscriber::new(vec![]))).await;
    rig.until("el hilo abre el micrófono", || rig.mic.opened() == 1)
        .await;
    let controller = rig.controller.take().expect("controlador");
    rig.shutdown.cancel();
    let ended = within("el controlador termina", controller)
        .await
        .expect("sin pánico");
    assert!(ended.is_ok(), "{ended:?}");
    assert!(
        rig.mic.try_send(SILENCE, 1).is_err(),
        "el hilo de audio se paró"
    );
}

// ---- funciones puras ----

#[test]
fn each_phase_maps_to_the_voice_state_of_the_plan() {
    for (phase, want) in [
        (Phase::Idle, VoiceState::Idle),
        (Phase::Listening, VoiceState::Listening),
        (Phase::Transcribing, VoiceState::Listening),
        (Phase::FollowUp, VoiceState::Listening),
        // El «pensando» lo pone el turno (`combined`), no la voz.
        (Phase::Thinking, VoiceState::Idle),
        (Phase::Speaking, VoiceState::Speaking),
        (Phase::Muted, VoiceState::Muted),
        // U11: sin audio se ve (RF-03.4); `Recovered` vuelve a `Phase::Idle`, o sea a `Idle`.
        (Phase::Deaf, VoiceState::Deaf),
        (Phase::PausedLocked, VoiceState::PausedLocked),
    ] {
        assert_eq!(voice_state(phase), want, "{phase:?}");
    }
}

#[test]
fn ticks_only_run_outside_rest_muted_and_paused() {
    for phase in [Phase::Idle, Phase::Muted, Phase::Deaf, Phase::PausedLocked] {
        assert!(
            !needs_tick(phase),
            "{phase:?}: el reposo no gasta CPU (CC-01)"
        );
    }
    for phase in [
        Phase::Listening,
        Phase::Transcribing,
        Phase::Thinking,
        Phase::Speaking,
        Phase::FollowUp,
    ] {
        assert!(needs_tick(phase), "{phase:?}: tiene plazos que cumplir");
    }
}

// ---- arranque (start.rs): las piezas fijas del §0.2.13 ----

/// Todas las piezas en su sitio bajo un `home` de mentira.
struct Fixture {
    _dir: tempfile::TempDir,
    paths: Paths,
    voice: VoiceConfig,
    exe: PathBuf,
    ort: PathBuf,
}

impl Fixture {
    fn complete() -> Fixture {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = Paths::resolve(&dir.path().join("home"), None, None);
        let voice = VoiceConfig::default();
        let exe = dir.path().join("bin/dayana");
        let ort = dir.path().join("lib/libonnxruntime.so.1.21");
        let f = Fixture {
            _dir: dir,
            paths,
            voice,
            exe,
            ort,
        };
        for file in f.files().map(|(_, file)| file) {
            fs::create_dir_all(file.parent().expect("padre")).expect("carpeta");
            fs::write(&file, b"x").expect("pieza");
        }
        // El modo no depende del `umask` de quien corre la prueba (0002 da 0775, con escritura del
        // grupo): la carpeta de modelos tiene que ser del usuario y sin escritura ajena.
        use std::os::unix::fs::PermissionsExt;
        let helper = f.exe.with_file_name("dayana-stt");
        let bin = f.exe.parent().expect("carpeta del ejecutable");
        for path in [f.paths.models_dir.as_path(), helper.as_path(), bin] {
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("chmod");
        }
        f
    }

    /// (nombre en el error, archivo) de cada pieza. El detector es la carpeta `models/wake/` con algo dentro.
    /// La voz de piper son dos archivos: el `.onnx` y su `.onnx.json` (G2 del cierre de F3).
    fn files(&self) -> [(&'static str, PathBuf); 8] {
        let models = &self.paths.models_dir;
        [
            (
                "el ayudante dayana-stt",
                self.exe.with_file_name("dayana-stt"),
            ),
            (
                "el modelo de Whisper",
                models.join(self.voice.whisper_model()),
            ),
            ("ONNX Runtime", self.ort.clone()),
            ("el modelo Silero", models.join("silero_vad.onnx")),
            ("el detector de \"Dayana\"", models.join("wake/modelo.bin")),
            ("piper", self.paths.data_dir.join("piper/piper")),
            (
                "la voz de piper",
                models.join(format!("{}.onnx", self.voice.piper_voice())),
            ),
            (
                "la voz de piper",
                models.join(format!("{}.onnx.json", self.voice.piper_voice())),
            ),
        ]
    }

    fn check(&self) -> Result<(), VoiceError> {
        check_pieces(&self.paths, &self.voice, &self.exe, &self.ort)
    }
}

#[test]
fn with_every_fixed_piece_in_place_the_voice_can_start() {
    let f = Fixture::complete();
    assert!(f.check().is_ok(), "{:?}", f.check());
}

#[test]
fn each_missing_piece_stops_the_voice_and_is_named() {
    // Por posición: la voz de piper tiene dos archivos con el mismo nombre en el error.
    for i in 0..Fixture::complete().files().len() {
        let f = Fixture::complete();
        let (name, file) = f.files()[i].clone();
        fs::remove_file(&file).expect("quitar la pieza");
        if name.starts_with("el detector") {
            // Sin modelo, la carpeta del detector queda vacía: sigue faltando.
            assert!(file.parent().is_some_and(Path::exists));
        }
        let err = f.check().expect_err(name);
        if name == "la voz de piper" {
            // Su texto lo fija `a_missing_piper_voice_names_it_and_where_to_choose_another`.
            assert!(
                matches!(&err, VoiceError::PiperVoice(v) if v == f.voice.piper_voice()),
                "{name}: {err:?}"
            );
            continue;
        }
        assert!(
            matches!(err, VoiceError::Missing(n) if n == name),
            "{name}: {err:?}"
        );
        assert_eq!(err.to_string(), format!("la voz no arrancó: falta {name}"));
    }
}

/// G2 de MA-09: sin el `.onnx` o el `.onnx.json` de la voz, el aviso nombra la voz esperada y dice
/// dónde elegir otra (los equipos con la voz anterior a `es_AR-daniela-high`).
#[test]
fn a_missing_piper_voice_names_it_and_where_to_choose_another() {
    for ext in ["onnx", "onnx.json"] {
        let f = Fixture::complete();
        let voice = f.voice.piper_voice();
        fs::remove_file(f.paths.models_dir.join(format!("{voice}.{ext}"))).expect("quitar la voz");
        let err = f.check().expect_err(ext);
        assert!(
            matches!(&err, VoiceError::PiperVoice(v) if v == voice),
            "{ext}: {err:?}"
        );
        assert_eq!(
            err.to_string(),
            "la voz no arrancó: falta la voz de Piper «es_AR-daniela-high» (.onnx y .onnx.json en \
             models/); instálala o elige otra en [voice] piper_voice"
        );
    }
}

/// Sin `models/wake/`, `check_pieces` ya da `Missing(DETECTOR)` antes de cargar nada.
#[test]
fn without_the_wake_folder_at_all_the_detector_is_missing() {
    let f = Fixture::complete();
    fs::remove_dir_all(f.paths.models_dir.join("wake")).expect("quitar la carpeta");
    let err = f.check().expect_err("falta el detector");
    assert_eq!(
        err.to_string(),
        "la voz no arrancó: falta el detector de \"Dayana\""
    );
}

// ---- F3-U04b: el detector de «Dayana» desde `models/wake/` ----

/// Barrido de tonos de 0,6 s a 16 kHz, mono, con silencio a los lados: pasa el recorte de 35 dB.
fn reference_wav() -> Vec<u8> {
    let rate = 16_000_f64;
    let tone: Vec<f32> = (0..(0.6 * rate) as usize)
        .map(|i| {
            let t = i as f64 / rate;
            let phase = 2.0 * std::f64::consts::PI * (300.0 * t + (3000.0 - 300.0) * t * t / 1.2);
            0.5 * phase.sin() as f32
        })
        .collect();
    let silence = vec![0.0_f32; (0.2 * rate) as usize];
    let samples = [silence.as_slice(), tone.as_slice(), silence.as_slice()].concat();
    dayana_voice::wav::wav_bytes(&samples, 16_000).expect("cabe")
}

/// Fixture con `models/wake/` solo con `contenido` como `dayana.wav` (600) y modos 755.
fn with_wake_reference(contenido: &[u8]) -> Fixture {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::complete();
    let wake = f.paths.models_dir.join("wake");
    fs::remove_file(wake.join("modelo.bin")).expect("quitar el relleno");
    let wav = wake.join("dayana.wav");
    fs::write(&wav, contenido).expect("referencia");
    fs::set_permissions(&wav, fs::Permissions::from_mode(0o600)).expect("chmod");
    fs::set_permissions(&wake, fs::Permissions::from_mode(0o755)).expect("chmod");
    f
}

#[test]
fn a_valid_reference_loads_the_detector() {
    let f = with_wake_reference(&reference_wav());
    let loaded = detector(&f.paths, &f.voice);
    assert!(loaded.is_ok(), "{:?}", loaded.err());
}

/// Sin `wake_threshold` se usa de verdad `DEFAULT_WAKE_THRESHOLD` (0.55); con él, el suyo.
#[test]
fn the_detector_logs_its_references_and_the_effective_threshold() {
    let f = with_wake_reference(&reference_wav());
    let with_half = dayana_common::config::Config::parse(
        "[[providers]]\nkind = \"groq\"\nmodel = \"m\"\n\n[voice]\nwake_threshold = 0.5\n",
    )
    .expect("válida")
    .voice()
    .clone();
    assert_eq!(f.voice.wake_threshold(), None);
    for (voice, umbral) in [(&f.voice, "0.55"), (&with_half, "0.5")] {
        let (_guard, log) = capture_logs();
        assert!(detector(&f.paths, voice).is_ok());
        let esperado = format!("con 1 referencias y umbral {umbral}");
        assert!(log.text().contains(&esperado), "{}", log.text());
    }
}

#[test]
fn a_corrupt_reference_is_a_detector_error() {
    let f = with_wake_reference(b"esto no es un WAV");
    assert!(matches!(
        detector(&f.paths, &f.voice),
        Err(VoiceError::Detector(_))
    ));
}

#[test]
fn a_wake_folder_that_others_can_write_is_refused_without_loading() {
    use std::os::unix::fs::PermissionsExt;
    for mode in [0o777, 0o775, 0o757] {
        let f = with_wake_reference(&reference_wav());
        let wake = f.paths.models_dir.join("wake");
        fs::set_permissions(&wake, fs::Permissions::from_mode(mode)).expect("chmod");
        // La referencia es válida: si falla es por la carpeta, no por el contenido.
        assert!(
            matches!(
                detector(&f.paths, &f.voice),
                Err(VoiceError::Missing(WAKE_DIR))
            ),
            "{mode:o}"
        );
    }
}

#[test]
fn a_threshold_out_of_range_is_a_threshold_error() {
    let f = with_wake_reference(&reference_wav());
    for valor in ["0.2", "0.96"] {
        let text = format!(
            "[[providers]]\nkind = \"groq\"\nmodel = \"m\"\n\n[voice]\nwake_threshold = {valor}\n"
        );
        let voice = dayana_common::config::Config::parse(&text)
            .expect("parsea: el rango no es de config")
            .voice()
            .clone();
        assert!(
            matches!(
                detector(&f.paths, &voice),
                Err(VoiceError::Detector(WakeError::Threshold(_)))
            ),
            "{valor}"
        );
    }
}

#[test]
fn without_the_wake_folder_the_detector_does_not_load() {
    let f = Fixture::complete();
    fs::remove_dir_all(f.paths.models_dir.join("wake")).expect("quitar la carpeta");
    assert!(matches!(
        detector(&f.paths, &f.voice),
        Err(VoiceError::Missing(DETECTOR))
    ));
}

/// SEC M2 de la G2: el ayudante y su carpeta, del usuario o de root y sin escritura ajena.
#[test]
fn a_helper_the_group_can_write_stops_the_voice() {
    use std::os::unix::fs::PermissionsExt;
    let helper_dir = Fixture::complete();
    let helper = helper_dir.exe.with_file_name("dayana-stt");
    fs::set_permissions(&helper, fs::Permissions::from_mode(0o775)).expect("chmod");
    let err = helper_dir
        .check()
        .expect_err("ayudante escribible por el grupo");
    assert_eq!(
        err.to_string(),
        "la voz no arrancó: falta el ayudante dayana-stt"
    );

    // Lo mismo si la que se puede escribir es su carpeta.
    let folder = Fixture::complete();
    let dir = folder.exe.parent().expect("carpeta del ejecutable");
    fs::set_permissions(dir, fs::Permissions::from_mode(0o777)).expect("chmod");
    let err = folder
        .check()
        .expect_err("carpeta del ayudante escribible por otros");
    assert_eq!(
        err.to_string(),
        "la voz no arrancó: falta el ayudante dayana-stt"
    );
}

/// SEC M2 de la G2: como piper (U05), una carpeta de modelos que otros pueden escribir no vale.
#[test]
fn a_models_folder_that_others_can_write_stops_the_voice() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::complete();
    fs::set_permissions(&f.paths.models_dir, fs::Permissions::from_mode(0o777)).expect("chmod");
    let err = f
        .check()
        .expect_err("carpeta de modelos escribible por otros");
    assert_eq!(
        err.to_string(),
        format!("la voz no arrancó: falta {MODELS}")
    );
}

#[tokio::test]
async fn a_voice_that_does_not_start_logs_the_error_and_the_text_mode_keeps_working() {
    voice_fails_and_text_keeps_working(
        Err(VoiceError::Missing(DETECTOR)),
        "la voz no arrancó: falta el detector de \"Dayana\"",
    )
    .await;
}

/// CC-03.3: el `Detector` real de una referencia corrupta tampoco tumba el modo texto.
#[tokio::test]
async fn a_corrupt_wake_reference_stops_the_voice_and_the_text_mode_keeps_working() {
    let f = with_wake_reference(b"esto no es un WAV");
    let err = detector(&f.paths, &f.voice)
        .err()
        .expect("referencia corrupta");
    voice_fails_and_text_keeps_working(Err(err), "la voz no arrancó: detector: ").await;
}

async fn voice_fails_and_text_keeps_working(
    controller: Result<dayana::voice::Controller, VoiceError>,
    logged: &str,
) {
    let (_guard, log) = capture_logs();
    let mut opts = Opts::new(vec![text("hola")], FakeTranscriber::new(vec![]));
    opts.start_voice = false;
    let rig = Rig::start(opts).await;

    let stopped = CancellationToken::new();
    let branch = tokio::spawn(run_branch(
        controller,
        stopped.clone(),
        rig.link.clone(),
        AlertStore::new(),
    ));
    rig.until("error! de la voz que no arrancó", || {
        log.text()
            .lines()
            .any(|l| l.contains("ERROR") && l.contains(logged))
    })
    .await;
    tokio::time::sleep(ms(200)).await;
    assert!(
        !branch.is_finished(),
        "la rama queda inerte: no acaba el select! del demonio"
    );

    // Sin voz no hay nada que parar: el cierre no la espera.
    assert!(stopped.is_cancelled());
    // U11 (R-30): la isla no puede decir «Dayana» con el punto verde si la voz no arrancó.
    assert_eq!(*rig.link.state().borrow(), VoiceState::Off);

    // `SendText` sigue funcionando.
    let reply = within("el modo texto", rig.send_text("hola"))
        .await
        .expect("respuesta");
    let (_, answer) = reply.expect("el turno de texto termina bien");
    assert_eq!(answer, "hola");
    branch.abort();
}

/// F4-U10 (A1 de R): antes del re-exec, `serve` cancela `shutdown` y espera con `wait_stopped`. Al
/// volver `true`, el hilo de audio ya está recogido y el micrófono cerrado: `execve` no deja un
/// `pw-record` huérfano.
#[tokio::test]
async fn wait_stopped_returns_once_the_mic_is_closed_after_the_shutdown() {
    let mut opts = Opts::new(vec![], FakeTranscriber::new(vec![]));
    opts.start_voice = false;
    let mut rig = Rig::start(opts).await;
    let controller = rig.unstarted.take().expect("controlador sin lanzar");
    let stopped = CancellationToken::new();
    let mut branch = std::pin::pin!(run_branch(
        Ok(controller),
        stopped.clone(),
        rig.link.clone(),
        AlertStore::new()
    ));
    // La rama corre (como en el `select!` de `serve`) hasta que el hilo abre el micrófono.
    let mic = rig.mic.clone();
    tokio::select! {
        never = branch.as_mut() => match never {},
        () = rig.until("el hilo abre el micrófono", move || mic.opened() == 1) => {}
    }
    assert!(!stopped.is_cancelled());

    rig.shutdown.cancel();
    assert!(wait_stopped(branch.as_mut(), &stopped, Duration::from_secs(5)).await);
    assert!(
        rig.mic.try_send(SILENCE, 1).is_err(),
        "el hilo de audio soltó el micrófono antes de volver"
    );
    // M4 de la G2 de U11: un cierre limpio no es «voz no disponible».
    assert_eq!(*rig.link.state().borrow(), VoiceState::Idle);
}

/// M4 de la G2 de U11: el controlador arranca pero no puede lanzar el hilo de audio (`run` da
/// `Err`): también es «voz no disponible».
#[tokio::test]
async fn a_controller_that_cannot_spawn_the_audio_thread_publishes_voice_off() {
    let mut opts = Opts::new(vec![], FakeTranscriber::new(vec![]));
    opts.start_voice = false;
    // `spawn` rechaza un `poll` de 0.
    opts.audio.poll = Duration::ZERO;
    let mut rig = Rig::start(opts).await;
    let controller = rig.unstarted.take().expect("controlador sin lanzar");
    let stopped = CancellationToken::new();
    let alerts = AlertStore::new();
    let branch = tokio::spawn(run_branch(
        Ok(controller),
        stopped.clone(),
        rig.link.clone(),
        alerts.clone(),
    ));
    within("la rama queda inerte", stopped.cancelled()).await;
    assert_eq!(*rig.link.state().borrow(), VoiceState::Off);
    // F5-U01 (F3.6): también un `Err` de `run` avisa en la isla.
    let rows = alerts.watch().borrow().clone();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert!(rows[0].text.starts_with("La voz no arrancó: "), "{rows:?}");
    branch.abort();
}

/// M3 de la G2 de U11, de punta a punta: el micrófono calla -> `deaf`; vuelve el audio -> `idle`.
#[tokio::test]
async fn a_silent_mic_publishes_deaf_and_audio_back_publishes_idle() {
    let mut opts = Opts::new(vec![], FakeTranscriber::new(vec![]));
    opts.audio = fast();
    let rig = Rig::start(opts).await;
    // Sin tramas, el vigilante relanza a los 150 ms y avisa `Deaf`.
    rig.until_state(VoiceState::Deaf).await;
    // Tramas seguidas (más de los 100 ms de `recovery`) a la fuente relanzada.
    within("vuelve a idle", async {
        while *rig.link.state().borrow() != VoiceState::Idle {
            // Puede fallar mientras se relanza la fuente: la siguiente vuelta escribe en la nueva.
            if rig.mic.try_send(SILENCE, 1).is_err() {
                tracing::debug!("fuente aún sin abrir");
            }
            tokio::time::sleep(ms(10)).await;
        }
    })
    .await;
}

/// Sin `shutdown`, el controlador no cierra: `wait_stopped` vence su plazo y da `false`.
#[tokio::test]
async fn wait_stopped_without_the_shutdown_times_out() {
    let mut opts = Opts::new(vec![], FakeTranscriber::new(vec![]));
    opts.start_voice = false;
    let mut rig = Rig::start(opts).await;
    let controller = rig.unstarted.take().expect("controlador sin lanzar");
    let stopped = CancellationToken::new();
    let mut branch = std::pin::pin!(run_branch(
        Ok(controller),
        stopped.clone(),
        rig.link.clone(),
        AlertStore::new()
    ));
    assert!(!wait_stopped(branch.as_mut(), &stopped, ms(200)).await);
}

// ---- control del banco (pasan sin controlador): el micrófono falso y el hilo de audio de verdad ----

/// Si esto falla, el error es del banco y no del controlador: comprueba que, con las tramas de
/// `Mic::phrase`, la frase que sale del hilo solo lleva voz y silencio posteriores a «Dayana».
#[tokio::test]
async fn control_the_mic_fixture_yields_one_clean_phrase_after_the_wake() {
    let mic = Mic::default();
    let (wake, _probe) = MarkerWake::new();
    let (pieces, resets) = test_pieces(Box::new(wake));
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    let thread =
        dayana::voice::capture::spawn((mic.factory())(), pieces, tx, quiet()).expect("hilo");
    wait_for("el hilo abre el micrófono", || mic.opened() == 1).await;
    mic.secret(40);
    mic.wake();
    let wake = within("Wake", rx.recv()).await.expect("evento");
    assert!(
        matches!(wake, dayana::voice::capture::AudioEvent::Wake { .. }),
        "{wake:?}"
    );
    thread
        .set_mode(dayana::voice::capture::Mode::Listen)
        .expect("hilo vivo");
    wait_for("el VAD se reinicia al pasar a Listen", || {
        resets.load(std::sync::atomic::Ordering::SeqCst) > 0
    })
    .await;
    mic.phrase();
    let start = within("SpeechStart", rx.recv()).await.expect("evento");
    assert!(
        matches!(start, dayana::voice::capture::AudioEvent::SpeechStart),
        "{start:?}"
    );
    let phrase = within("Phrase", rx.recv()).await.expect("evento");
    let dayana::voice::capture::AudioEvent::Phrase(audio) = phrase else {
        panic!("debía ser Phrase: {phrase:?}");
    };
    assert!(audio.contains(&VOICE));
    assert!(
        audio.iter().all(|s| *s == SILENCE || *s == VOICE),
        "{audio:?}"
    );
    drop(thread);
}

// ---- F5-U03b: avisos hablados (CC-07.4, D-24, P-28) ----
//
// CONTRATO: `Controller` gana `pub announce: mpsc::Receiver<String>` y `pub meet: watch::Receiver<bool>`.
// Un texto de `announce` llega al bucle como `Event::Announce`, salvo con `*meet.borrow() == true`
// (reunión en curso): entonces se descarta sin decirse. El bucle decide según la fase (véase
// `voice/voice_loop/transition.rs`). El banco gana `Rig::announce: mpsc::Sender<String>` (capacidad 4) y
// `Rig::meet: watch::Sender<bool>` (empieza en `false`).

#[tokio::test]
async fn an_announcement_at_rest_is_spoken_once_and_piper_is_released() {
    let rig = Rig::start(Opts::new(vec![], FakeTranscriber::new(vec![]))).await;
    assert_eq!(rig.count(&SpeakerCall::Release), 0);
    rig.announce
        .send("Se desconectó el cargador".into())
        .await
        .expect("canal");
    rig.until_speaks(1).await;
    rig.until("se suelta piper", || rig.count(&SpeakerCall::Release) == 1)
        .await;
    assert_eq!(rig.spoken(), [sentences("Se desconectó el cargador")]);
    // Sigue en reposo y no vuelve a hablar ni a soltar: exactamente decir y después soltar.
    tokio::time::sleep(ms(200)).await;
    assert_eq!(
        rig.calls(),
        [
            SpeakerCall::Speak(sentences("Se desconectó el cargador")),
            SpeakerCall::Release
        ]
    );
    assert_eq!(*rig.link.state().borrow(), VoiceState::Idle);
}

#[tokio::test]
async fn with_a_meeting_in_progress_nothing_is_said_and_it_resumes_afterwards() {
    let rig = Rig::start(Opts::new(vec![], FakeTranscriber::new(vec![]))).await;
    rig.meet.send(true).expect("receptor vivo");
    rig.announce
        .send("Batería al 20 %".into())
        .await
        .expect("canal");
    tokio::time::sleep(ms(300)).await;
    assert!(rig.spoken().is_empty(), "en una reunión solo se ve");
    assert_eq!(rig.count(&SpeakerCall::Release), 0);

    // Control: al acabar la reunión, los avisos nuevos vuelven a oírse (el de antes no).
    rig.meet.send(false).expect("receptor vivo");
    rig.announce
        .send("Recordatorio: pan".into())
        .await
        .expect("canal");
    rig.until_speaks(1).await;
    assert_eq!(rig.spoken(), [sentences("Recordatorio: pan")]);
}

/// RF-07.13 (ADR-69, W-12a): el aviso de que se graba todo el sistema se dice aunque Meet ya cuente
/// como en marcha (llega justo cuando se abre la captura). Los demás avisos siguen callados.
#[tokio::test]
async fn the_whole_system_notice_is_spoken_even_with_the_meeting_just_started() {
    let rig = Rig::start(Opts::new(vec![], FakeTranscriber::new(vec![]))).await;
    // Los dos a la vez, como en la reunión: el `select!` no puede cortar el aviso con el `Meet`.
    rig.meet.send(true).expect("receptor vivo");
    rig.announce
        .send(WHOLE_SYSTEM_TEXT.into())
        .await
        .expect("canal");
    rig.until_speaks(1).await;
    tokio::time::sleep(ms(200)).await;
    assert_eq!(rig.spoken(), [sentences(WHOLE_SYSTEM_TEXT)]);
    assert_eq!(
        rig.count(&SpeakerCall::Stop),
        0,
        "nada corta el aviso: {:?}",
        rig.calls()
    );
}

#[tokio::test]
async fn an_announcement_in_the_middle_of_a_conversation_is_not_said() {
    let local = FakeTranscriber::new(vec![Ok(heard("dime algo"))]);
    let mut rig = Rig::start(Opts::new(vec![text(HELLO)], local)).await;
    rig.wake_and_listen().await;
    rig.announce
        .send("Batería al 20 %".into())
        .await
        .expect("canal");
    tokio::time::sleep(ms(300)).await;
    assert!(rig.spoken().is_empty(), "escuchando, el aviso solo se ve");
    assert_eq!(rig.count(&SpeakerCall::Release), 0, "ni se toca Piper");
}

// ---- MB-07b: la muestra de voz por el `select!` de `Controller::run` (RF-06.7, CC-01.3) ----

fn voice_sample() -> VoiceSample {
    VoiceSample {
        voice: "otra".into(),
        length_scale: 1.25,
        noise_scale: 0.5,
        noise_w: 0.75,
    }
}

fn samples(rig: &Rig) -> usize {
    rig.calls()
        .iter()
        .filter(|c| matches!(c, SpeakerCall::Sample(..)))
        .count()
}

#[tokio::test]
async fn a_requested_preview_reaches_the_speaker_and_its_end_frees_the_slot() {
    let rig = Rig::start(Opts::new(vec![], FakeTranscriber::new(vec![]))).await;
    rig.link
        .request_preview_for_test(voice_sample())
        .expect("hueco libre");
    rig.until("suena la muestra", || samples(&rig) == 1).await;
    assert_eq!(
        rig.calls(),
        [SpeakerCall::Sample(
            vec![PREVIEW.to_owned()],
            voice_sample()
        )]
    );
    assert!(rig.link.request_preview_for_test(voice_sample()).is_err());
    // El hablante falso no avisa del final de la muestra: se le da a mano.
    rig.speak_tx.send(SpeakEvent::Done).await.expect("canal");
    rig.until("se suelta piper", || rig.count(&SpeakerCall::Release) == 1)
        .await;
    rig.until("el hueco se libera", || {
        rig.link.request_preview_for_test(voice_sample()).is_ok()
    })
    .await;
}

#[tokio::test]
async fn with_a_meeting_the_preview_is_not_said_and_the_slot_frees() {
    let rig = Rig::start(Opts::new(vec![], FakeTranscriber::new(vec![]))).await;
    rig.meet.send(true).expect("receptor vivo");
    rig.link
        .request_preview_for_test(voice_sample())
        .expect("hueco libre");
    // Cada sonda que entra se publica otra vez y el controlador la vuelve a descartar.
    rig.until("el hueco se libera", || {
        rig.link.request_preview_for_test(voice_sample()).is_ok()
    })
    .await;
    tokio::time::sleep(ms(200)).await;
    assert_eq!(samples(&rig), 0, "en una reunión la muestra no suena");
    assert_eq!(rig.count(&SpeakerCall::Release), 0, "ni se toca Piper");
}

/// MB-01 (M1 de la G2): `dayana-voice` no depende de `dayana-common`, así que lleva su copia del
/// rango del umbral; tiene que ser la misma que valida la ventana. MB-06 (SF M3): y el umbral por
/// defecto, el que muestra Ajustes si `[voice]` no pone ninguno.
#[test]
fn the_wake_threshold_range_is_the_same_in_voice_and_common() {
    assert_eq!(
        dayana_voice::wake::WAKE_THRESHOLD_RANGE,
        dayana_common::config::WAKE_THRESHOLD_RANGE
    );
    assert_eq!(
        dayana_voice::wake::DEFAULT_WAKE_THRESHOLD,
        dayana_common::config::DEFAULT_WAKE_THRESHOLD
    );
}

// ---- MB-17e-d: «Con voz» por el `select!` de `Controller::run` (RF-06.1, RF-08.4, CC-01.3) ----
//
// CONTRATO: `VoiceLink::say_reply_for_test(texto)` hace lo que `Send` con `aloud=true` y un turno
// bueno, y `VoiceLink::say_replies()` es el receptor. El controlador recoge el texto, lo vacía del enlace con
// `take_say_reply` (CC-01 y privacidad) y lo entrega al bucle como `Event::SayReply` salvo con
// Meet, donde lo descarta. Se dice recortado por `text::spoken_reply`.

async fn rig_unlocked() -> Rig {
    let mut opts = Opts::new(vec![], FakeTranscriber::new(vec![]));
    opts.lock = LockState::Unlocked;
    Rig::start(opts).await
}

#[tokio::test]
async fn a_reply_to_say_is_picked_up_spoken_and_piper_is_released() {
    let rig = rig_unlocked().await;
    rig.link
        .say_reply_for_test("Son las tres. Todo en orden.".into());
    rig.until_speaks(1).await;
    rig.until("se suelta piper", || rig.count(&SpeakerCall::Release) == 1)
        .await;
    assert_eq!(rig.spoken(), [sentences("Son las tres. Todo en orden.")]);
    // El texto no se queda en el enlace.
    assert!(rig.link.say_replies().borrow().is_none());
    // Sigue en reposo, sin escuchar y sin volver a hablar: decir y soltar, nada más.
    tokio::time::sleep(ms(200)).await;
    assert_eq!(
        rig.calls(),
        [
            SpeakerCall::Speak(sentences("Son las tres. Todo en orden.")),
            SpeakerCall::Release
        ]
    );
    assert_eq!(*rig.link.state().borrow(), VoiceState::Idle);
}

#[tokio::test]
async fn a_long_reply_is_cut_before_it_reaches_piper() {
    let rig = rig_unlocked().await;
    let long = (0..40)
        .map(|i| format!("Frase número {i} de la respuesta larga."))
        .collect::<Vec<_>>()
        .join(" ");
    rig.link.say_reply_for_test(long.clone());
    rig.until_speaks(1).await;
    let said = dayana::voice::text::spoken_reply(&long).expect("hay frases");
    assert!(said.ends_with(dayana::voice::text::REST_IN_WINDOW));
    assert_eq!(rig.spoken(), [sentences(&said)]);
}

#[tokio::test]
async fn with_a_meeting_the_reply_is_not_said_and_leaves_the_link() {
    let rig = rig_unlocked().await;
    rig.meet.send(true).expect("receptor vivo");
    rig.link.say_reply_for_test("Son las tres.".into());
    rig.until("el texto sale del enlace", || {
        rig.link.say_replies().borrow().is_none()
    })
    .await;
    tokio::time::sleep(ms(200)).await;
    assert!(rig.spoken().is_empty(), "en una reunión no se habla");
    assert_eq!(rig.count(&SpeakerCall::Release), 0, "ni se toca Piper");

    // Control: acabada la reunión, la siguiente sí se dice (la de antes no).
    rig.meet.send(false).expect("receptor vivo");
    rig.link.say_reply_for_test("Ya acabó.".into());
    rig.until_speaks(1).await;
    assert_eq!(rig.spoken(), [sentences("Ya acabó.")]);
}

#[tokio::test]
async fn without_knowing_the_lock_the_reply_is_not_said_and_leaves_the_link() {
    // Bloqueo `Unknown` (el de partida del banco): falla cerrado.
    let rig = Rig::start(Opts::new(vec![], FakeTranscriber::new(vec![]))).await;
    rig.link.say_reply_for_test("Son las tres.".into());
    rig.until("el texto sale del enlace", || {
        rig.link.say_replies().borrow().is_none()
    })
    .await;
    tokio::time::sleep(ms(200)).await;
    assert!(rig.spoken().is_empty());
    assert_eq!(rig.count(&SpeakerCall::Release), 0);
}

#[tokio::test]
async fn a_reply_without_sentences_says_nothing() {
    let rig = rig_unlocked().await;
    rig.link.say_reply_for_test("```".into());
    rig.until("el texto sale del enlace", || {
        rig.link.say_replies().borrow().is_none()
    })
    .await;
    tokio::time::sleep(ms(200)).await;
    assert!(rig.spoken().is_empty(), "sin frases no se habla");
    assert_eq!(
        rig.count(&SpeakerCall::Release),
        0,
        "y no queda un Piper a medias"
    );
}

// G2 de MB-17e-d (R MEDIO): el `select!` es aleatorio. Un bloqueo o una aprobación publicados y aún
// sin entregar al bucle van antes que la respuesta: si no, se diría con la pantalla ya bloqueada o
// con una aprobación pendiente. Las dos cosas se publican en el mismo paso (el runtime de la prueba
// es de un hilo), así que el controlador las ve listas a la vez; varias vueltas, porque sin el
// arreglo solo falla cuando el `select!` elige antes la respuesta.

const RACE_ROUNDS: usize = 12;

#[tokio::test]
async fn a_lock_not_yet_delivered_goes_before_the_reply() {
    let rig = rig_unlocked().await;
    for round in 0..RACE_ROUNDS {
        rig.lock.send(LockState::Locked).expect("receptor vivo");
        rig.link.say_reply_for_test("Son las tres.".into());
        rig.until_state(VoiceState::PausedLocked).await;
        rig.until("el texto sale del enlace", || {
            rig.link.say_replies().borrow().is_none()
        })
        .await;
        tokio::time::sleep(ms(20)).await;
        assert!(
            rig.spoken().is_empty(),
            "vuelta {round}: con la pantalla bloqueada no se habla"
        );
        rig.lock.send(LockState::Unlocked).expect("receptor vivo");
        rig.until_state(VoiceState::Idle).await;
    }
    // Control: desbloqueada, la respuesta sí se dice.
    rig.link.say_reply_for_test("Ya.".into());
    rig.until_speaks(1).await;
}

#[tokio::test]
async fn an_approval_not_yet_delivered_goes_before_the_reply() {
    let rig = rig_unlocked().await;
    let cancel = CancellationToken::new();
    for round in 0..RACE_ROUNDS {
        let mut request = Box::pin(
            rig.approvals
                .request(approval_text(Reason::UnverifiedCommand), &cancel),
        );
        // Un solo sondeo publica la aprobación ya, en el mismo paso que la respuesta.
        std::future::poll_fn(|cx| {
            assert!(request.as_mut().poll(cx).is_pending(), "queda pendiente");
            std::task::Poll::Ready(())
        })
        .await;
        rig.link.say_reply_for_test("Son las tres.".into());
        rig.until("el texto sale del enlace", || {
            rig.link.say_replies().borrow().is_none()
        })
        .await;
        tokio::time::sleep(ms(20)).await;
        assert!(
            rig.spoken().is_empty(),
            "vuelta {round}: con una aprobación pendiente no se habla: {:?}",
            rig.calls()
        );
        // Soltar la petición retira la aprobación.
        drop(request);
        assert!(rig.approvals.watch().borrow().is_none());
        tokio::time::sleep(ms(20)).await;
    }
    rig.link.say_reply_for_test("Ya.".into());
    rig.until_speaks(1).await;
}

// ---- PN4b: `Dictate` por el `select!` de `Controller::run` (RF-02.1, RF-02.1c, RF-05.4, CC-01.3) ----
//
// CONTRATO: `VoiceLink::request_dictation_for_test()` hace lo que `Dictate` tras comprobar quién
// llama y da la respuesta; `cancel_dictation_for_test()`, lo que hace si quien llama se va. El
// controlador recoge la petición, pone al día Meet, el bloqueo y la aprobación (`catch_up`) y la da
// al bucle como `Event::Dictate`.

fn resets(rig: &Rig) -> usize {
    rig.vad_resets.load(std::sync::atomic::Ordering::SeqCst)
}

type Answer = tokio::sync::oneshot::Receiver<Result<String, DictateError>>;

async fn answer_of(answer: Answer) -> Result<String, DictateError> {
    within("la respuesta del dictado", answer)
        .await
        .expect("el controlador contesta")
}

/// PT ALTO (a): Meet publicado y aún sin entregar al bucle en el instante del `Dictate` va antes:
/// `Busy` y no se abre la escucha (RF-05.4). Varias vueltas, porque el `select!` es aleatorio. Sin
/// `catch_up` en el brazo de los dictados, falla.
#[tokio::test]
async fn a_meeting_not_yet_delivered_makes_a_dictation_busy_and_opens_nothing() {
    let rig = rig_unlocked().await;
    for round in 0..RACE_ROUNDS {
        let before = resets(&rig);
        rig.meet.send(true).expect("receptor vivo");
        let answer = rig.link.request_dictation_for_test().expect("hueco libre");
        assert_eq!(
            answer_of(answer).await,
            Err(DictateError::Busy),
            "vuelta {round}"
        );
        tokio::time::sleep(ms(20)).await;
        assert_eq!(resets(&rig), before, "vuelta {round}: se abrió la escucha");
        rig.meet.send(false).expect("receptor vivo");
        tokio::time::sleep(ms(20)).await;
    }
}

/// PT ALTO (a): lo mismo con una aprobación recién publicada.
#[tokio::test]
async fn an_approval_not_yet_delivered_makes_a_dictation_busy_and_opens_nothing() {
    let rig = rig_unlocked().await;
    let cancel = CancellationToken::new();
    for round in 0..RACE_ROUNDS {
        let before = resets(&rig);
        let mut request = Box::pin(
            rig.approvals
                .request(approval_text(Reason::UnverifiedCommand), &cancel),
        );
        // Un solo sondeo publica la aprobación ya, en el mismo paso que el dictado.
        std::future::poll_fn(|cx| {
            assert!(request.as_mut().poll(cx).is_pending(), "queda pendiente");
            std::task::Poll::Ready(())
        })
        .await;
        let answer = rig.link.request_dictation_for_test().expect("hueco libre");
        assert_eq!(
            answer_of(answer).await,
            Err(DictateError::Busy),
            "vuelta {round}"
        );
        tokio::time::sleep(ms(20)).await;
        assert_eq!(resets(&rig), before, "vuelta {round}: se abrió la escucha");
        drop(request);
        assert!(rig.approvals.watch().borrow().is_none());
        tokio::time::sleep(ms(20)).await;
    }
}

/// PT ALTO (b): si quien dictaba se va antes de que el controlador recoja la petición, no se abre
/// el micrófono y el hueco queda libre: el siguiente dictado se abre y da su texto.
#[tokio::test]
async fn a_dictation_dropped_before_pickup_opens_nothing_and_frees_the_slot() {
    let mut opts = Opts::new(vec![], FakeTranscriber::new(vec![Ok(heard("hola"))]));
    opts.lock = LockState::Unlocked;
    let mut rig = Rig::start(opts).await;
    let before = resets(&rig);
    drop(rig.link.request_dictation_for_test().expect("hueco libre"));
    tokio::time::sleep(ms(200)).await;
    assert_eq!(
        resets(&rig),
        before,
        "se abrió la escucha sin nadie que la espere"
    );
    assert_eq!(*rig.link.state().borrow(), VoiceState::Idle);

    // Control: el hueco quedó libre y el dictado siguiente funciona de punta a punta.
    let answer = rig
        .link
        .request_dictation_for_test()
        .expect("el hueco quedó libre");
    rig.listen_ready().await;
    rig.mic.phrase();
    assert_eq!(answer_of(answer).await, Ok("hola".to_owned()));
    rig.until_state(VoiceState::Idle).await;
}

/// PT ALTO (c): `cancel_dictation` corta un dictado en marcha (`Cancelled`); en reposo o mientras
/// Dayana habla no corta nada.
#[tokio::test]
async fn cancel_dictation_cuts_only_a_running_dictation() {
    let mut opts = Opts::new(vec![], FakeTranscriber::new(vec![]));
    opts.lock = LockState::Unlocked;
    opts.speaker = SpeakMode::Manual;
    let mut rig = Rig::start(opts).await;

    // En reposo: nada que cortar.
    rig.link.cancel_dictation_for_test();
    tokio::time::sleep(ms(100)).await;
    assert_eq!(*rig.link.state().borrow(), VoiceState::Idle);
    assert!(rig.calls().is_empty(), "{:?}", rig.calls());

    // Escuchando un dictado: se corta.
    let answer = rig.link.request_dictation_for_test().expect("hueco libre");
    rig.listen_ready().await;
    assert_eq!(*rig.link.state().borrow(), VoiceState::Listening);
    rig.link.cancel_dictation_for_test();
    assert_eq!(answer_of(answer).await, Err(DictateError::Cancelled));
    rig.until_state(VoiceState::Idle).await;

    // Hablando («Con voz»): no se para la habla de nadie.
    rig.link.say_reply_for_test("Son las tres.".into());
    rig.until_speaks(1).await;
    let calls = rig.calls();
    rig.link.cancel_dictation_for_test();
    tokio::time::sleep(ms(100)).await;
    assert_eq!(rig.calls(), calls, "cortó la habla o soltó Piper");
    // Control: la respuesta sigue viva y acaba como siempre, soltando Piper.
    rig.speak_tx
        .send(SpeakEvent::Done)
        .await
        .expect("canal vivo");
    rig.until("se suelta piper", || rig.count(&SpeakerCall::Release) >= 1)
        .await;
}

/// SEC MEDIO (RF-02.1c): el dictado empieza sin el previo del anillo: nada de lo que el micrófono oyó
/// antes de pulsar llega al Whisper remoto, aunque la voz empiece en la primera trama.
#[tokio::test]
async fn a_dictation_never_sends_audio_from_before_the_button() {
    let mut opts = Opts::new(vec![], FakeTranscriber::new(vec![]));
    opts.remote = Some(FakeTranscriber::saying("hola", 1));
    opts.lock = LockState::Unlocked;
    let mut rig = Rig::start(opts).await;
    let remote = rig.remote.clone().expect("hay remoto");

    rig.mic.secret(40);
    rig.until("el detector vio el audio previo", || {
        rig.wake_probe.fed() >= 40
    })
    .await;
    let answer = rig.link.request_dictation_for_test().expect("hueco libre");
    rig.listen_ready().await;
    // Sin silencio de relleno: con el previo, la frase empezaría con las tramas secretas.
    rig.mic.send(VOICE, 20);
    rig.mic.silence(26);
    assert_eq!(answer_of(answer).await, Ok("hola".to_owned()));
    let audios = remote.audios();
    assert_eq!(audios.len(), 1);
    assert!(audios[0].contains(&VOICE), "la frase lleva la voz");
    assert!(
        audios[0].iter().all(|s| *s == SILENCE || *s == VOICE),
        "al remoto llegó audio de antes de pulsar"
    );
}
