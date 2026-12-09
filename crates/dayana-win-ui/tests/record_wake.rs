//! #110 (RF-02, RF-03; W2-T3): el botón «Grabar "Dayana"» de Ajustes, sin Slint ni micrófono.
//! El hijo es un doble: estas pruebas NUNCA lanzan `dayana.exe` ni abren el micrófono.
//! Los textos de error son los reales de `dayana --record-wake` (`crates/dayana/src/voice/record_wake.rs`).

use std::cell::RefCell;
use std::collections::VecDeque;
use std::io;
use std::rc::Rc;

use dayana_win_ui::record_wake::{
    WAKE_BUTTON_LABEL, WAKE_BUTTON_NAME, WAKE_DONE, WAKE_ELEVATED, WAKE_FAILED, WAKE_LAUNCH_FAILED,
    WAKE_NO_MIC, WAKE_NO_VOICE, WAKE_RECORDING, WakeExit, WakeLauncher, WakeRecordUi, WakeRun,
    WakeTick, failure_note,
};

const MIC_OPEN: &str = "dayana: no se pudo abrir el micrófono: Acceso denegado (0x80070005)";
const MIC_MUTE: &str = "dayana: el micrófono no da audio";
const NO_VOICE: &str =
    "dayana: la toma 2 no salió en 3 intentos; no se ha guardado nada de esta tanda";
const ELEVATED: &str = "dayana: Las referencias serían de Administradores y la voz no arrancaría: usa una PowerShell normal, no «como administrador».";

/// Lo que el doble va a decir en cada vistazo, y cuántas veces se lanzó.
#[derive(Default)]
struct Script {
    ticks: VecDeque<WakeTick>,
    launches: usize,
    launch_error: Option<io::Error>,
}

type Shared = Rc<RefCell<Script>>;

struct Fake(Shared);

impl WakeLauncher for Fake {
    fn start(&mut self) -> io::Result<Box<dyn WakeRun>> {
        let mut s = self.0.borrow_mut();
        if let Some(e) = s.launch_error.take() {
            return Err(e);
        }
        s.launches += 1;
        Ok(Box::new(Run(self.0.clone())))
    }
}

struct Run(Shared);

impl WakeRun for Run {
    fn poll(&mut self) -> WakeTick {
        self.0
            .borrow_mut()
            .ticks
            .pop_front()
            .unwrap_or(WakeTick::Running { line: None })
    }
}

fn ui() -> (WakeRecordUi, Shared) {
    let shared = Shared::default();
    (WakeRecordUi::new(Box::new(Fake(shared.clone()))), shared)
}

fn line(text: &str) -> WakeTick {
    WakeTick::Running {
        line: Some(text.to_owned()),
    }
}

fn done(success: bool, error: &str) -> WakeTick {
    WakeTick::Done(WakeExit {
        success,
        error: error.to_owned(),
    })
}

/// Pulsa y deja que el hijo diga `ticks`, mirando una vez por cada uno.
fn run(ui: &mut WakeRecordUi, shared: &Shared, ticks: Vec<WakeTick>) {
    assert!(ui.press());
    let n = ticks.len();
    shared.borrow_mut().ticks.extend(ticks);
    for _ in 0..n {
        ui.poll();
    }
}

#[test]
fn at_rest_the_button_is_enabled_and_nothing_is_said_or_launched() {
    let (mut ui, shared) = ui();
    assert!(ui.button_enabled());
    assert_eq!(ui.status(), "");
    assert!(!ui.poll(), "sin grabación no hay nada que repintar");
    assert_eq!(shared.borrow().launches, 0);
    assert_eq!(WAKE_BUTTON_LABEL, "Grabar \"Dayana\"");
}

#[test]
fn pressing_launches_once_disables_the_button_and_says_recording() {
    let (mut ui, shared) = ui();
    assert!(ui.press());
    assert_eq!(shared.borrow().launches, 1);
    assert!(!ui.button_enabled());
    assert!(!WAKE_RECORDING.is_empty());
    assert!(ui.status().contains(WAKE_RECORDING), "{}", ui.status());
}

#[test]
fn a_second_press_while_recording_does_not_launch_another() {
    let (mut ui, shared) = ui();
    assert!(ui.press());
    assert!(!ui.press());
    assert!(!ui.press());
    assert_eq!(shared.borrow().launches, 1);
    assert!(!ui.button_enabled());
}

#[test]
fn progress_lines_of_the_child_are_shown_and_a_quiet_poll_changes_nothing() {
    let (mut ui, shared) = ui();
    assert!(ui.press());
    shared
        .borrow_mut()
        .ticks
        .extend([line("Toma 1 de 5 (intento 1 de 3)."), line("3")]);
    assert!(ui.poll());
    assert!(ui.status().contains("Toma 1 de 5"), "{}", ui.status());
    assert!(ui.poll());
    assert!(ui.status().contains('3'), "{}", ui.status());
    // Sin línea nueva, no hay repintado y el estado sigue siendo el de la última.
    let before = ui.status();
    assert!(!ui.poll());
    assert_eq!(ui.status(), before);
    assert!(!ui.button_enabled());
}

#[test]
fn a_successful_exit_says_done_and_allows_retrying() {
    let (mut ui, shared) = ui();
    run(&mut ui, &shared, vec![done(true, "")]);
    assert!(!WAKE_DONE.is_empty());
    assert!(ui.status().contains(WAKE_DONE), "{}", ui.status());
    assert!(ui.button_enabled());
    // Una vez terminada, mirar de nuevo no cambia nada.
    assert!(!ui.poll());
    // Reintentar lanza otra grabación.
    assert!(ui.press());
    assert_eq!(shared.borrow().launches, 2);
    assert!(!ui.button_enabled());
    assert!(ui.status().contains(WAKE_RECORDING), "{}", ui.status());
}

#[test]
fn a_failed_exit_re_enables_the_button_and_a_retry_can_succeed() {
    let (mut ui, shared) = ui();
    run(&mut ui, &shared, vec![done(false, MIC_OPEN)]);
    assert!(ui.button_enabled());
    assert!(!ui.status().contains(WAKE_DONE), "{}", ui.status());
    run(&mut ui, &shared, vec![done(true, "")]);
    assert!(ui.status().contains(WAKE_DONE), "{}", ui.status());
    assert_eq!(shared.borrow().launches, 2);
}

#[test]
fn each_known_failure_gets_its_own_clear_reason() {
    for (stderr, expected) in [
        (MIC_OPEN, WAKE_NO_MIC),
        (MIC_MUTE, WAKE_NO_MIC),
        (
            "dayana: falló la captura del micrófono: el dispositivo ya no existe",
            WAKE_NO_MIC,
        ),
        (NO_VOICE, WAKE_NO_VOICE),
        (ELEVATED, WAKE_ELEVATED),
    ] {
        assert!(!expected.is_empty());
        let note = failure_note(stderr);
        assert!(note.contains(expected), "{stderr:?} -> {note:?}");
        let (mut ui, shared) = ui();
        run(&mut ui, &shared, vec![done(false, stderr)]);
        assert!(
            ui.status().contains(expected),
            "{stderr:?} -> {}",
            ui.status()
        );
    }
    // Los motivos no se confunden entre sí.
    assert!(!failure_note(MIC_OPEN).contains(WAKE_NO_VOICE));
    assert!(!failure_note(NO_VOICE).contains(WAKE_NO_MIC));
}

#[test]
fn an_unknown_failure_keeps_the_childs_reason_in_one_clean_capped_line() {
    let hostile = format!(
        "dayana: la carpeta models/wake no se puede usar: \u{1b}[31mmala\u{1b}[0m\r\n\u{202e}segunda línea {}",
        "ñ".repeat(10_000)
    );
    let note = failure_note(&hostile);
    assert!(note.contains(WAKE_FAILED), "{note:?}");
    assert!(note.contains("models/wake"), "{note:?}");
    assert!(!note.chars().any(char::is_control), "{note:?}");
    assert!(!note.contains('\u{202e}'), "{note:?}");
    assert!(note.chars().count() <= 400, "{}", note.chars().count());
    // Sin texto del hijo, igualmente hay una razón.
    assert!(failure_note("").contains(WAKE_FAILED));
    assert!(failure_note("   \n").contains(WAKE_FAILED));
}

#[test]
fn progress_lines_are_cleaned_and_capped_too() {
    let (mut ui, shared) = ui();
    assert!(ui.press());
    shared.borrow_mut().ticks.push_back(line(&format!(
        "\u{1b}[2Jdi \"Dayana\"\r\n{}",
        "x".repeat(5_000)
    )));
    assert!(ui.poll());
    let status = ui.status();
    assert!(status.contains("Dayana"), "{status}");
    assert!(!status.chars().any(char::is_control), "{status:?}");
    assert!(status.chars().count() <= 400, "{}", status.chars().count());
}

#[test]
fn if_the_child_cannot_be_started_the_user_is_told_without_paths_and_can_retry() {
    let (mut ui, shared) = ui();
    shared.borrow_mut().launch_error = Some(io::Error::new(
        io::ErrorKind::NotFound,
        r"no encuentro C:\Users\alguien\AppData\Local\Dayana\dayana.exe",
    ));
    assert!(!ui.press(), "no se lanzó nada");
    assert_eq!(shared.borrow().launches, 0);
    assert!(!WAKE_LAUNCH_FAILED.is_empty());
    assert!(ui.status().contains(WAKE_LAUNCH_FAILED), "{}", ui.status());
    assert!(!ui.status().contains("alguien"), "{}", ui.status());
    assert!(ui.button_enabled());
    // Se puede reintentar.
    assert!(ui.press());
    assert_eq!(shared.borrow().launches, 1);
}

#[test]
fn the_button_and_the_status_have_accessible_names() {
    assert!(!WAKE_BUTTON_NAME.is_empty());
    assert!(WAKE_BUTTON_NAME.contains("Grabar"), "{WAKE_BUTTON_NAME}");
    for ticks in [vec![], vec![done(false, NO_VOICE)], vec![done(true, "")]] {
        let (mut ui, shared) = ui();
        run(&mut ui, &shared, ticks);
        let name = ui.status_name();
        assert!(!name.is_empty());
        assert!(name.contains(&ui.status()), "{name:?} / {:?}", ui.status());
    }
}
