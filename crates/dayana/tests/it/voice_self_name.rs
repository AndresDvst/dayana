#![cfg(target_os = "linux")]
#![allow(clippy::expect_used)]
// en pruebas, un fallo de preparación debe abortar con mensaje
// Este binario de pruebas no barre (`reaper::sweep`): el trabajador lanza solo dobles (FakeRunner).
#![allow(clippy::disallowed_methods)]

//! AR-03 (RF-05.4): Dayana no dice nunca su nombre en voz alta, para que su propia voz no active el
//! detector. `tts::sentences` cambia la palabra «dayana» por «la asistente», y los cuatro caminos
//! al altavoz (respuesta de un turno de voz, aviso, «Con voz» y pregunta de una aprobación) pasan
//! por ahí. Una pregunta que nombra a Dayana no se dice: se manda a la ventana. Sin red ni audio;
//! tiempo REAL, como `voice.rs`.

use crate::common;

use common::fake_voice::{FakeTranscriber, heard};
use common::voice_rig::{Opts, Rig, text};
use dayana::policy::approval::describe;
use dayana::policy::risk::{Reason, Risk};
use dayana::tools::{Action, CommandLine};
use dayana::voice::text::{WINDOW_OPENED, normalize};
use dayana::voice::tts::sentences;
use dayana::voice::voice_loop::LockState;
use tokio_util::sync::CancellationToken;

/// Alguna palabra de las frases es «dayana», sin tildes ni mayúsculas (como compara el bucle).
fn names_dayana(sentences: &[String]) -> bool {
    sentences
        .iter()
        .any(|s| normalize(s).split(' ').any(|w| w == "dayana"))
}

fn said(sentences: &[String]) -> String {
    normalize(&sentences.join(" "))
}

// ---- 1. `sentences` ----

#[test]
fn the_name_is_replaced_by_la_asistente_in_every_spelling() {
    for input in [
        "Dayana, sí, sí, apruébalo",
        "DAYANA.",
        "¿Dayana?",
        "Hola, Dayana, ya",
        "dile a dayana",
        "Dayána",
        "Dayana y Dayana, ya",
        "esto lo dijo Dayana",
        "Daya\u{301}na, hola",
        "Dayana's",
    ] {
        let out = sentences(input);
        assert!(!names_dayana(&out), "{input:?} -> {out:?}");
        assert!(said(&out).contains("la asistente"), "{input:?} -> {out:?}");
    }
}

#[test]
fn the_rest_of_the_sentence_is_kept_when_the_name_is_replaced() {
    let out = said(&sentences("Hola, Dayana, ya"));
    assert!(out.contains("hola") && out.contains("ya"), "{out:?}");
}

#[test]
fn control_text_without_the_name_does_not_change() {
    assert_eq!(
        sentences("Hola, ¿en qué te ayudo?"),
        ["Hola, ¿en qué te ayudo?"]
    );
}

#[test]
fn control_a_longer_word_that_contains_the_letters_is_left_alone() {
    assert_eq!(sentences("el dayanaísmo cunde"), ["el dayanaísmo cunde"]);
    assert_eq!(sentences("Dayanas y adayana"), ["Dayanas y adayana"]);
}

// ---- 2. los cuatro caminos llegan saneados al altavoz ----

fn assert_clean(spoken: &[Vec<String>], path: &str) {
    assert_eq!(spoken.len(), 1, "{path}: {spoken:?}");
    assert!(!names_dayana(&spoken[0]), "{path}: {spoken:?}");
    assert!(
        said(&spoken[0]).contains("la asistente"),
        "{path}: {spoken:?}"
    );
}

#[tokio::test]
async fn the_reply_of_a_voice_turn_reaches_the_speaker_without_the_name() {
    let local = FakeTranscriber::new(vec![Ok(heard("Dayana, dime algo"))]);
    let mut rig = Rig::start(Opts::new(vec![text("Soy Dayana, aquí estoy")], local)).await;
    rig.wake_and_listen().await;
    rig.mic.phrase();
    rig.until_speaks(1).await;
    assert_clean(&rig.spoken(), "Reply");
}

#[tokio::test]
async fn an_announcement_reaches_the_speaker_without_the_name() {
    let rig = Rig::start(Opts::new(vec![], FakeTranscriber::new(vec![]))).await;
    rig.announce
        .send("Dayana: recordatorio, comprar pan".into())
        .await
        .expect("canal");
    rig.until_speaks(1).await;
    assert_clean(&rig.spoken(), "Announce");
}

#[tokio::test]
async fn a_with_voice_reply_reaches_the_speaker_without_the_name() {
    let mut opts = Opts::new(vec![], FakeTranscriber::new(vec![]));
    opts.lock = LockState::Unlocked;
    let rig = Rig::start(opts).await;
    rig.link
        .say_reply_for_test("Dayana dice que son las tres.".into());
    rig.until_speaks(1).await;
    assert_clean(&rig.spoken(), "SayReply");
}

/// Una pregunta que nombra a Dayana no se dice (sonaría «la asistente», no lo que se aprueba): la voz
/// manda a la ventana, sin el nombre.
#[tokio::test]
async fn a_question_that_names_dayana_goes_to_the_window() {
    let mut opts = Opts::new(vec![], FakeTranscriber::new(vec![]));
    opts.lock = LockState::Unlocked;
    let rig = Rig::start(opts).await;
    // La orden que se aprueba nombra a Dayana: la pregunta lleva el nombre en su texto.
    let approval = describe(
        &Action::Command(CommandLine {
            command: "echo Dayana".into(),
            why: String::new(),
        }),
        &Risk::Confirm(Reason::UnverifiedCommand),
        "",
    )
    .expect("cabe en la ventana");
    let approvals = rig.approvals.clone();
    let _decision =
        tokio::spawn(async move { approvals.request(approval, &CancellationToken::new()).await });
    rig.until("aprobación visible", || {
        rig.approvals.watch().borrow().is_some()
    })
    .await;
    rig.mic.wake();
    rig.until_speaks(1).await;
    // Decir «echo la asistente» haría oír algo distinto de lo que se ejecuta (RF-05.4): la voz no
    // la pregunta y manda a la ventana (en `voice_approval.rs`, que ningún «sí» la aprueba).
    let spoken = rig.spoken();
    assert_eq!(spoken, [sentences(WINDOW_OPENED)], "{spoken:?}");
    assert!(!names_dayana(&spoken[0]), "{spoken:?}");
}
