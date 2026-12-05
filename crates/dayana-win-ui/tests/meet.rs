//! W-12a, tanda B2 (#48, RF-06.5, RF-07.13): lo que la isla de Windows decide sobre Meet, sin Windows.

use std::io;
use std::time::{Duration, Instant};

use dayana_common::pipe::MeetProp;
use dayana_win_ui::LinkError;
use dayana_win_ui::meet::{
    MEET_LIST_FAILED, MEET_NO_REPLY, MEET_NO_WINDOWS, MEET_REFUSED, MEET_SEND_FAILED, MEET_SETTLE,
    MEET_TOO_SOON, MeetButton, MeetUi, Press, meet_apps, without_shell,
};

const NOTICE: &str = "No grabo solo la reunión: grabo todo el sonido del equipo";
const OWN: u32 = 7;

type Listed = io::Result<Vec<(u32, String)>>;

fn prop(state: &str, started_at: u64, pending: u32, notice: Option<&str>) -> MeetProp {
    MeetProp {
        state: state.to_owned(),
        started_at,
        pending,
        notice: notice.map(str::to_owned),
    }
}

fn windows() -> Listed {
    Ok(vec![
        (10, "Meet - Edge".to_owned()),
        (11, "Notas".to_owned()),
    ])
}

/// Meet apagado y asentado: ya se puede pulsar.
fn resting(t0: Instant) -> (MeetUi, Instant) {
    let mut ui = MeetUi::default();
    ui.on_prop(prop("off", 0, 0, None), t0);
    (ui, t0 + MEET_SETTLE)
}

fn picking(t0: Instant) -> (MeetUi, Instant) {
    let (mut ui, t) = resting(t0);
    assert_eq!(ui.press(t), Press::ListWindows);
    ui.open_picker(windows(), OWN, t);
    (ui, t + MEET_SETTLE)
}

#[test]
fn without_a_prop_or_with_meet_disabled_nothing_is_shown() {
    let mut ui = MeetUi::default();
    for disabled in [false, true] {
        if disabled {
            ui.on_prop(prop("disabled", 0, 0, None), Instant::now());
        }
        let lines = ui.lines(100);
        assert_eq!(lines.button, None);
        assert!(!lines.wide(), "{lines:?}");
        assert_eq!(ui.press(Instant::now()), Press::Nothing);
    }
}

#[test]
fn each_state_has_its_texts_and_button() {
    let mut ui = MeetUi::default();
    let t = Instant::now();
    ui.on_prop(prop("off", 0, 0, None), t);
    let off = ui.lines(100);
    assert_eq!(off.button, Some(MeetButton::Start));
    assert!(off.enabled && off.wide() && !off.has_details(), "{off:?}");
    assert_eq!(MeetButton::Start.label(), "Reunión");
    assert_eq!(MeetButton::Stop.label(), "Parar");

    ui.on_prop(prop("recording", 100, 0, Some(NOTICE)), t);
    let rec = ui.lines(100 + 75);
    assert_eq!(rec.button, Some(MeetButton::Stop));
    assert_eq!(rec.status, "Meet · grabando 01:15");
    assert_eq!(rec.notice, NOTICE);
    assert_eq!(rec.hint, "Recuerda avisar a los participantes");
    assert!(ui.ticking());
    assert_eq!(ui.lines(100 + 3725).status, "Meet · grabando 1:02:05");
    // Un reloj atrasado no da un número absurdo.
    assert_eq!(ui.lines(5).status, "Meet · grabando 00:00");

    // Sin hora de inicio no se inventa una, pero se puede parar.
    ui.on_prop(prop("recording", 0, 0, None), t);
    assert_eq!(ui.lines(100).status, "Meet · grabando");
    assert_eq!(ui.lines(100).button, Some(MeetButton::Stop));
    assert!(!ui.ticking());

    for (pending, text) in [(1, "Terminando · 1 parte"), (3, "Terminando · 3 partes")] {
        ui.on_prop(prop("finishing", 100, pending, Some(NOTICE)), t);
        let lines = ui.lines(200);
        assert_eq!((lines.button, lines.status.as_str()), (None, text));
        assert_eq!(lines.notice, NOTICE, "el aviso dura lo que la reunión");
    }

    // Lo desconocido no arranca ni para a ciegas, y no enseña texto de fuera como estado.
    ui.on_prop(prop("levitating", 100, 0, Some("a\nb\u{202e}c")), t);
    let odd = ui.lines(200);
    assert_eq!(odd.button, None);
    assert_eq!(odd.status, "Meet: estado desconocido");
    assert_eq!(odd.notice, "a bc");
}

#[test]
fn the_window_list_leaves_dayana_out_and_cleans_titles() {
    let apps = meet_apps(
        [
            (OWN, "otra cosa".to_owned()),
            (1, "Dayana".to_owned()),
            (2, "Program Manager".to_owned()),
            (3, "Meet\n- Edge\u{202e}".to_owned()),
            (4, "\u{202e}".to_owned()),
            (5, "x".repeat(300)),
        ],
        OWN,
    );
    let seen: Vec<(u32, &str)> = apps.iter().map(|a| (a.pid, a.title.as_str())).collect();
    assert_eq!(seen[..2], [(3, "Meet - Edge"), (4, "(sin título)")]);
    assert_eq!(seen[2].0, 5);
    assert_eq!(seen[2].1.chars().count(), 80);
    assert_eq!(seen.len(), 3);
}

/// El Explorador (y el escritorio) no se ofrece; si no se puede saber, tampoco.
#[test]
fn the_shell_and_the_unknown_are_not_offered() {
    let listed = vec![
        (1, "Descargas".to_owned()),
        (2, "Meet - Edge".to_owned()),
        (3, "?".to_owned()),
    ];
    let kept = without_shell(listed, |pid| match pid {
        1 => Ok(true),
        2 => Ok(false),
        _ => Err(io::ErrorKind::PermissionDenied.into()),
    });
    assert_eq!(kept, [(2, "Meet - Edge".to_owned())]);
}

#[test]
fn picking_a_window_gives_its_pid_once() {
    let (mut ui, t) = picking(Instant::now());
    let titles: Vec<&str> = ui
        .picker()
        .expect("lista")
        .iter()
        .map(|a| a.title.as_str())
        .collect();
    assert_eq!(titles, ["Meet - Edge", "Notas"]);
    assert_eq!(ui.pick(5, t), None, "fuera de la lista");
    assert_eq!(ui.pick(1, t), Some(11));
    assert!(ui.picker().is_none());
    assert_eq!(ui.pick(1, t), None);
}

/// RF-06.5: un doble clic no graba lo que apareció bajo el cursor.
#[test]
fn a_click_right_after_a_change_does_nothing() {
    let t0 = Instant::now();
    let mut ui = MeetUi::default();
    ui.on_prop(prop("off", 0, 0, None), t0);
    assert_eq!(ui.press(t0 + Duration::from_millis(100)), Press::Nothing);
    assert_eq!(ui.lines(0).message, MEET_TOO_SOON);
    assert_eq!(ui.press(t0 + MEET_SETTLE), Press::ListWindows);
    assert_eq!(ui.lines(0).message, "");
    ui.open_picker(windows(), OWN, t0 + MEET_SETTLE);
    assert_eq!(ui.pick(0, t0 + MEET_SETTLE), None);
    assert!(ui.picker().is_some(), "la lista sigue");
    // Un cambio de «Reunión» a «Parar» también espera; repetir el mismo estado, no.
    ui.on_prop(prop("recording", 1, 0, None), t0 + Duration::from_secs(1));
    ui.on_prop(prop("recording", 1, 0, None), t0 + Duration::from_secs(2));
    assert_eq!(ui.press(t0 + Duration::from_millis(1100)), Press::Nothing);
    assert_eq!(ui.press(t0 + Duration::from_millis(2001)), Press::Stop);
}

#[test]
fn the_list_closes_when_meet_stops_being_off() {
    for state in ["recording", "disabled", "finishing", "levitating"] {
        let (mut ui, t) = picking(Instant::now());
        ui.on_prop(prop(state, 1, 0, None), t);
        assert!(ui.picker().is_none(), "{state}");
    }
    let (mut ui, t) = picking(Instant::now());
    ui.on_prop(prop("off", 0, 0, None), t);
    assert!(ui.picker().is_some());
}

#[test]
fn a_list_that_cannot_be_shown_says_why() {
    let cases: [(Listed, &str); 2] = [
        (Err(io::ErrorKind::Other.into()), MEET_LIST_FAILED),
        (Ok(vec![(OWN, "yo".to_owned())]), MEET_NO_WINDOWS),
    ];
    for (listed, why) in cases {
        let (mut ui, t) = resting(Instant::now());
        ui.open_picker(listed, OWN, t);
        assert!(ui.picker().is_none());
        assert_eq!(ui.lines(0).message, why);
    }
}

#[test]
fn a_call_in_flight_blocks_the_button_and_its_error_is_shown() {
    let (mut ui, t) = resting(Instant::now());
    ui.sent(Ok(4));
    assert!(!ui.lines(0).enabled);
    assert_eq!(ui.press(t), Press::Nothing);
    assert!(!ui.on_reply(3, false, None), "la respuesta de otra llamada");
    assert!(ui.on_reply(4, false, Some("No puedo\ngrabar esa app".to_owned())));
    let lines = ui.lines(0);
    assert!(lines.enabled);
    assert_eq!(lines.message, "No puedo grabar esa app");
    assert!(lines.has_details());
    ui.clear_message();
    assert_eq!(ui.lines(0).message, "");

    ui.sent(Ok(5));
    assert!(ui.on_reply(5, false, None));
    assert_eq!(ui.lines(0).message, MEET_REFUSED);

    ui.sent(Ok(6));
    assert!(ui.on_reply(6, true, None));
    assert_eq!(ui.lines(0).message, "");

    // Sin respuesta se desbloquea y lo dice; la tardía ya no cuenta.
    ui.sent(Ok(8));
    assert!(!ui.reply_late(7));
    assert!(ui.reply_late(8));
    assert_eq!(ui.lines(0).message, MEET_NO_REPLY);
    assert!(ui.lines(0).enabled);
    assert!(!ui.on_reply(8, true, None));

    ui.sent(Err(LinkError::Closed));
    assert_eq!(ui.lines(0).message, MEET_SEND_FAILED);
    assert!(ui.lines(0).enabled);
}

#[test]
fn the_wide_pill_grows_with_its_texts() {
    use dayana_common::island::Size;
    use dayana_win_ui::meet::wide_pill;
    assert_eq!(wide_pill(0.0), Size { w: 320, h: 40 });
    assert_eq!(wide_pill(50.2), Size { w: 320, h: 91 });
    assert_eq!(wide_pill(f32::NAN), Size { w: 320, h: 40 });
}
