//! F4-U05a: vistas puras de la ventana de Dayana, sin GTK (RF-06.1, RF-05.4, O-1).

use std::time::Duration;

use dayana_common::dbus_api::{ApprovalWire, KIND_NORMAL, KIND_SUDO};
use dayana_ui::{
    CardKind, LineKind, RUN_DELAY, approval_card, approve_enabled, diff_lines, sendable,
    state_view, strip_unsafe,
};

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

// ---------- state_view: la misma tabla que la isla (model.js) ----------

#[test]
fn state_view_matches_the_island_table() {
    for (state, label, class) in [
        ("idle", "Dayana", "dayana-idle"),
        ("listening", "Escuchando", "dayana-listening"),
        ("thinking", "Pensando", "dayana-thinking"),
        ("approval", "Esperando aprobación", "dayana-approval"),
        ("speaking", "Hablando", "dayana-speaking"),
        ("muted", "Silenciada", "dayana-muted"),
        ("paused_locked", "En pausa", "dayana-paused-locked"),
        ("deaf", "Micrófono sin audio", "dayana-deaf"),
    ] {
        let v = state_view(state);
        assert_eq!(
            (v.label.as_str(), v.class.as_str(), v.unknown),
            (label, class, false),
            "{state}"
        );
    }
}

#[test]
fn state_view_unknown_values_are_labelled_unknown() {
    for state in ["", "Idle", "idle ", "paused-locked", "\u{0}", "otra cosa"] {
        let v = state_view(state);
        assert_eq!(v.label, "Estado desconocido", "{state:?}");
        assert!(v.unknown, "{state:?}");
        // La clase no se construye con el texto de fuera: nunca lleva el valor recibido.
        assert!(!v.class.contains("otra"), "{}", v.class);
        assert!(v.class.starts_with("dayana-"), "{}", v.class);
    }
}

// ---------- approval_card ----------

fn wire(id: u64, kind: &str) -> ApprovalWire {
    ApprovalWire {
        id,
        kind: kind.to_owned(),
        title: "Borrar\u{1b}[2J archivo".to_owned(),
        detail: "Mover a la papelera: ~/prueba.txt\u{202e}".to_owned(),
        expires_at: 1_800_000_000,
    }
}

#[test]
fn no_pending_approval_has_no_card() {
    assert_eq!(approval_card(&ApprovalWire::default()), None);
    assert_eq!(approval_card(&wire(0, KIND_NORMAL)), None);
    assert_eq!(approval_card(&wire(0, KIND_SUDO)), None);
}

#[test]
fn a_normal_approval_has_buttons_and_a_clean_title_and_detail() {
    let card = approval_card(&wire(7, KIND_NORMAL)).expect("tarjeta");
    assert_eq!(card.kind, CardKind::Normal);
    assert_eq!(card.approve_id, Some(7));
    assert_eq!(card.title, "Borrar[2J archivo");
    assert_eq!(card.text, "Mover a la papelera: ~/prueba.txt");
}

#[test]
fn a_sudo_approval_only_points_to_the_admin_window() {
    let mut w = wire(7, KIND_SUDO);
    w.detail = "sudo apt install -y cowsay".to_owned();
    let card = approval_card(&w).expect("tarjeta");
    assert_eq!(card.kind, CardKind::Sudo);
    assert_eq!(
        card.approve_id, None,
        "un sudo nunca se aprueba desde la ventana"
    );
    assert!(
        card.text.contains("Revisa la ventana de administrador"),
        "{}",
        card.text
    );
    assert!(
        !card.text.contains("cowsay"),
        "el comando no se muestra aquí"
    );
}

#[test]
fn a_sudo_card_does_not_show_a_command_put_in_the_title() {
    let mut w = wire(7, KIND_SUDO);
    w.title = "sudo rm -rf /home".to_owned();
    let card = approval_card(&w).expect("tarjeta");
    assert_eq!(card.title, "Permiso de administrador");
    assert!(!card.text.contains("rm -rf"), "{}", card.text);
}

#[test]
fn an_unknown_kind_fails_closed_and_says_it_cannot_be_answered() {
    for kind in ["", "Normal", "root", "normal ", "\u{0}"] {
        let card = approval_card(&wire(3, kind)).expect("tarjeta");
        assert_eq!(card.kind, CardKind::Unknown, "{kind:?}");
        assert_eq!(card.approve_id, None, "{kind:?}");
        assert_eq!(
            card.text, "Tipo de aprobación desconocido: no se puede responder desde aquí",
            "{kind:?}"
        );
        assert!(!card.text.contains("administrador"), "{kind:?}");
    }
}

#[test]
fn invisible_characters_are_removed_from_the_card_and_the_diff() {
    let hidden = "a\u{200B}b\u{FEFF}c\u{E0041}d";
    let mut w = wire(5, KIND_NORMAL);
    w.title = format!("Borrar {hidden}");
    w.detail = format!("+{hidden}\n-{hidden}");
    let card = approval_card(&w).expect("tarjeta");
    assert_eq!(card.title, "Borrar abcd");
    assert_eq!(card.text, "+abcd\n-abcd");
    assert_eq!(
        diff_lines(&w.detail),
        [
            (LineKind::Added, "+abcd".to_owned()),
            (LineKind::Removed, "-abcd".to_owned()),
        ]
    );
    let mut u = wire(6, "otro");
    u.title = hidden.to_owned();
    assert_eq!(approval_card(&u).expect("tarjeta").title, "abcd");
}

#[test]
fn strip_unsafe_keeps_lines_and_turns_odd_spaces_into_spaces() {
    assert_eq!(strip_unsafe("10\u{00A0}km\n\tok\u{1b}"), "10 km\n\tok");
}

// ---------- diff_lines ----------

#[test]
fn diff_lines_classify_by_prefix_and_keep_it() {
    let lines = diff_lines("+nuevo\n-viejo\n igual\nsin prefijo");
    assert_eq!(
        lines,
        [
            (LineKind::Added, "+nuevo".to_owned()),
            (LineKind::Removed, "-viejo".to_owned()),
            (LineKind::Context, " igual".to_owned()),
            (LineKind::Context, "sin prefijo".to_owned()),
        ]
    );
}

#[test]
fn diff_lines_strip_controls_in_every_line() {
    let lines = diff_lines("+a\u{1b}[31mb\n-c\u{202e}d\n\u{7}e");
    assert_eq!(
        lines,
        [
            (LineKind::Added, "+a[31mb".to_owned()),
            (LineKind::Removed, "-cd".to_owned()),
            (LineKind::Context, "e".to_owned()),
        ]
    );
}

#[test]
fn diff_lines_edge_cases() {
    assert_eq!(diff_lines(""), []);
    // Una línea vacía en medio se conserva como contexto vacío.
    assert_eq!(
        diff_lines("+a\n\n-b"),
        [
            (LineKind::Added, "+a".to_owned()),
            (LineKind::Context, String::new()),
            (LineKind::Removed, "-b".to_owned()),
        ]
    );
    // Un detalle grande (~10 KB) no se recorta.
    let big = format!("+{}", "y".repeat(10_000));
    let lines = diff_lines(&big);
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].1, big);
}

// ---------- approve_enabled (O-1: ventana activa, 1,5 s desde que se vio y desde la activación) ----------

#[test]
fn approve_needs_active_and_both_delays() {
    let delay = RUN_DELAY;
    assert_eq!(delay, ms(1500));
    // (activa, desde que se vio, desde la activación, esperado)
    for (active, shown, activated, expected) in [
        (false, ms(60_000), ms(60_000), false),
        (false, delay, delay, false),
        (true, ms(1490), ms(60_000), false),
        (true, ms(60_000), ms(1490), false),
        (true, ms(1490), ms(1490), false),
        (true, ms(0), ms(0), false),
        (true, delay, delay, true),
        (true, ms(60_000), ms(1500), true),
        (true, ms(1500), ms(60_000), true),
    ] {
        assert_eq!(
            approve_enabled(active, shown, activated),
            expected,
            "activa={active} visto={shown:?} activada={activated:?}"
        );
    }
}

// ---------- sendable ----------

#[test]
fn sendable_trims_and_rejects_blank_text() {
    assert_eq!(sendable("hola"), Some("hola"));
    assert_eq!(sendable("  hola mundo \n"), Some("hola mundo"));
    assert_eq!(sendable("-x"), Some("-x"));
    assert_eq!(sendable("👩\u{200D}💻 ñ"), Some("👩\u{200D}💻 ñ"));
    for blank in ["", " ", "\n", "\t \r\n"] {
        assert_eq!(sendable(blank), None, "{blank:?}");
    }
}
