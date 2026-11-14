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

// ---------- F4-U05b: lo puro de la ventana GTK ----------

#[test]
fn became_idle_only_on_the_change_to_idle() {
    use dayana_ui::became_idle;
    assert!(became_idle("thinking", "idle"));
    assert!(became_idle("", "idle"), "el primer valor también relee");
    assert!(became_idle("approval", "idle"));
    assert!(!became_idle("idle", "idle"), "un aviso repetido no relee");
    assert!(!became_idle("idle", "thinking"));
    assert!(!became_idle("thinking", "speaking"));
    assert!(!became_idle("thinking", "Idle"));
}

#[test]
fn approve_wait_says_how_long_until_approve_is_enabled() {
    use dayana_ui::approve_wait;
    assert_eq!(
        approve_wait(false, ms(0), ms(0)),
        None,
        "inactiva: no se espera"
    );
    assert_eq!(approve_wait(true, ms(1500), ms(1500)), None, "ya se puede");
    assert_eq!(approve_wait(true, ms(0), ms(60_000)), Some(ms(1500)));
    assert_eq!(approve_wait(true, ms(1000), ms(200)), Some(ms(1300)));
    assert_eq!(approve_wait(true, ms(60_000), ms(1490)), Some(ms(10)));
    // Tras esperar lo que dice, `approve_enabled` da `true`.
    let (shown, activated) = (ms(400), ms(900));
    let wait = approve_wait(true, shown, activated).expect("espera");
    assert!(approve_enabled(true, shown + wait, activated + wait));
}

#[test]
fn skipped_text_counts_parts() {
    use dayana_ui::skipped_text;
    assert_eq!(skipped_text(0), None);
    assert_eq!(
        skipped_text(1).as_deref(),
        Some("(1 parte no se puede mostrar)")
    );
    assert_eq!(
        skipped_text(3).as_deref(),
        Some("(3 partes no se pueden mostrar)")
    );
}

#[test]
fn banner_text_says_dayana_is_not_running_and_cleans_the_reason() {
    use dayana_ui::{ClientError, banner_text};
    assert_eq!(
        banner_text(&ClientError::NotRunning),
        "Dayana no está activa"
    );
    let e = ClientError::Dbus("bus\u{200B} roto\n<b>x</b>".to_owned());
    assert_eq!(banner_text(&e), "Dayana no está activa (bus roto <b>x</b>)");
    assert!(banner_text(&ClientError::Impostor).starts_with("Dayana no está activa ("));
}

#[test]
fn answer_text_after_approve_or_reject() {
    use dayana_ui::{ClientError, answer_text};
    assert_eq!(answer_text(&Ok(true)), None);
    assert_eq!(
        answer_text(&Ok(false)).as_deref(),
        Some("Ya no estaba pendiente")
    );
    let e = answer_text(&Err(ClientError::Dbus(
        "Dayana rechazó\u{FEFF} la petición".into(),
    )));
    assert_eq!(
        e.as_deref(),
        Some("La respuesta no llegó a Dayana: Dayana rechazó la petición")
    );
    // F4-U09: una ventana que no abrió la isla no puede contestar; se dice cómo abrir una que sí.
    assert_eq!(
        answer_text(&Err(ClientError::Unauthorized)).as_deref(),
        Some("No autorizado: abre la ventana desde la isla o desde Aplicaciones")
    );
    // No pudo comprobarla: se puede reintentar, y no dice «no llegó».
    assert_eq!(
        answer_text(&Err(ClientError::Unverified)).as_deref(),
        Some("Dayana no pudo comprobar la ventana; inténtalo de nuevo")
    );
}

// ---------- F4-U05b, ronda 1: qué se responde y cuándo ----------

/// `answer_id` con el reloj en `(visto, activada)` y sin caducar ni respuesta en curso.
fn answer(
    card: Option<&dayana_ui::Card>,
    approve: bool,
    active: bool,
    shown: u64,
    activated: u64,
) -> Option<u64> {
    dayana_ui::answer_id(
        card,
        false,
        approve,
        active,
        Some(ms(shown)),
        ms(activated),
        false,
    )
}

#[test]
fn answer_id_table() {
    use dayana_ui::answer_id;
    let normal = approval_card(&wire(7, KIND_NORMAL)).expect("normal");
    let sudo = approval_card(&wire(8, KIND_SUDO)).expect("sudo");
    let unknown = approval_card(&wire(9, "root")).expect("desconocida");
    let big = 3_600_000;
    for approve in [true, false] {
        // Un sudo o un tipo desconocido nunca se responden desde aquí, ni con tiempos enormes.
        assert_eq!(answer(Some(&sudo), approve, true, big, big), None);
        assert_eq!(answer(Some(&unknown), approve, true, big, big), None);
        // Sin tarjeta, nada.
        assert_eq!(answer(None, approve, true, big, big), None);
        // Con una respuesta en curso, ningún botón.
        assert_eq!(
            answer_id(
                Some(&normal),
                true,
                approve,
                true,
                Some(ms(big)),
                ms(big),
                false
            ),
            None
        );
    }
    // Sin «visto» no se aprueba; rechazar sí.
    assert_eq!(
        answer_id(Some(&normal), false, true, true, None, ms(big), false),
        None
    );
    assert_eq!(
        answer_id(Some(&normal), false, false, true, None, ms(big), false),
        Some(7)
    );
    // Inactiva: no aprueba, sí rechaza.
    assert_eq!(answer(Some(&normal), true, false, big, big), None);
    assert_eq!(answer(Some(&normal), false, false, big, big), Some(7));
    // 1 499 y 1 500 ms en cada eje.
    assert_eq!(answer(Some(&normal), true, true, 1499, big), None);
    assert_eq!(answer(Some(&normal), true, true, 1500, big), Some(7));
    assert_eq!(answer(Some(&normal), true, true, big, 1499), None);
    assert_eq!(answer(Some(&normal), true, true, big, 1500), Some(7));
    // Rechazar a 0 ms.
    assert_eq!(answer(Some(&normal), false, true, 0, 0), Some(7));
    // Caducada: no aprueba (rechazar sigue, el demonio dirá si aún estaba).
    assert_eq!(
        answer_id(
            Some(&normal),
            false,
            true,
            true,
            Some(ms(big)),
            ms(big),
            true
        ),
        None
    );
    assert_eq!(
        answer_id(
            Some(&normal),
            false,
            false,
            true,
            Some(ms(big)),
            ms(big),
            true
        ),
        Some(7)
    );
}

#[test]
fn shown_restarts_the_count_only_when_the_approval_changes() {
    use dayana_ui::Shown;
    use std::time::Instant;
    let t0 = Instant::now();
    let t1 = t0 + ms(5000);
    let mut shown = Shown::default();
    assert!(
        !shown.set(ApprovalWire::default(), t0),
        "la vista por defecto ya estaba"
    );
    assert_eq!(shown.shown_at, None);

    assert!(shown.set(wire(7, KIND_NORMAL), t0));
    assert_eq!(shown.shown_at, Some(t0));
    assert_eq!(shown.card.as_ref().and_then(|c| c.approve_id), Some(7));
    shown.answering = true;
    // La misma vista otra vez: nada cambia.
    assert!(!shown.set(wire(7, KIND_NORMAL), t1));
    assert_eq!(shown.shown_at, Some(t0));
    assert!(shown.answering);
    // El mismo id con otro detalle: la cuenta empieza de nuevo.
    let mut other = wire(7, KIND_NORMAL);
    other.detail = "otra cosa".to_owned();
    assert!(shown.set(other.clone(), t1));
    assert_eq!(shown.shown_at, Some(t1));
    assert!(!shown.answering);
    // El mismo id con otro `expires_at`, también.
    let t2 = t1 + ms(10);
    let mut later = other.clone();
    later.expires_at += 60;
    assert!(shown.set(later, t2));
    assert_eq!(shown.shown_at, Some(t2));
    // Otro id.
    let t3 = t2 + ms(10);
    assert!(shown.set(wire(8, KIND_NORMAL), t3));
    assert_eq!(shown.shown_at, Some(t3));
    // La vista por defecto: sin tarjeta, sin cuenta y sin respuesta en curso.
    shown.answering = true;
    assert!(shown.set(ApprovalWire::default(), t3));
    assert_eq!(
        (shown.card.as_ref(), shown.shown_at, shown.answering),
        (None, None, false)
    );
}

#[test]
fn an_answer_is_only_delivered_to_the_daemon_it_was_shown_with() {
    use dayana_ui::deliverable;
    assert!(deliverable(3, 3));
    assert!(!deliverable(2, 3));
    assert!(!deliverable(4, 3));
}

#[test]
fn unconfirmed_answers_and_cancels_do_not_say_they_did_not_arrive() {
    use dayana_ui::{ClientError, answer_text, cancel_text};
    let late = Err(ClientError::Unconfirmed { secs: 10 });
    let text = "Dayana no confirmó en 10 s; revisa si se aplicó";
    assert_eq!(answer_text(&late).as_deref(), Some(text));
    assert_eq!(cancel_text(&late).as_deref(), Some(text));
    assert_eq!(cancel_text(&Ok(true)), None);
    assert_eq!(
        cancel_text(&Ok(false)).as_deref(),
        Some("No había nada que detener")
    );
    assert_eq!(
        cancel_text(&Err(ClientError::NotRunning)).as_deref(),
        Some("No se pudo detener: Dayana no está activa")
    );
}

// ---------- F4-U06: Historial y Registro ----------

#[test]
fn channel_label_names_each_channel_and_shows_unknown_values_cleaned() {
    use dayana_ui::channel_label;
    assert_eq!(channel_label("voice"), "Voz");
    assert_eq!(channel_label("text"), "Texto");
    assert_eq!(channel_label("meet_summary"), "Resumen de Meet");
    // Uno desconocido se ve, limpio y sin markup (las filas llevan `use_markup(false)`).
    assert_eq!(channel_label("<b>raro</b>"), "Canal: <b>raro</b>");
    assert_eq!(channel_label("otro\u{200B}\ncanal"), "Canal: otro canal");
}

fn action_row(
    approval: &str,
    by: Option<&str>,
    outcome: &str,
    code: Option<i64>,
) -> dayana_common::db::ActionRow {
    dayana_common::db::ActionRow {
        ts_local: "2026-11-04 11:00:00".into(),
        tool: "run_command".into(),
        summary: "apt update".into(),
        risk: "critico".into(),
        approval: approval.into(),
        approved_by: by.map(Into::into),
        outcome: outcome.into(),
        exit_code: code,
    }
}

#[test]
fn action_subtitle_says_who_approved_and_how_it_ended() {
    use dayana_ui::action_subtitle;
    assert_eq!(
        action_subtitle(&action_row(
            "aprobada",
            Some("sudo_window"),
            "error",
            Some(100)
        )),
        "2026-11-04 11:00:00 · run_command · riesgo critico · aprobada por la ventana de administrador · error (código 100)"
    );
    assert_eq!(
        action_subtitle(&action_row("no_requerida", None, "ok", Some(0))),
        "2026-11-04 11:00:00 · run_command · riesgo critico · sin aprobación · bien (código 0)"
    );
    for (approval, by, outcome, want) in [
        ("aprobada", Some("voice"), "ok", "aprobada por voz · bien"),
        (
            "aprobada",
            Some("island"),
            "ok",
            "aprobada por la isla · bien",
        ),
        (
            "aprobada",
            Some("window"),
            "cancelada",
            "aprobada por la ventana · cancelada",
        ),
        (
            "aprobada",
            Some("sudo_window"),
            "auth_cancelada",
            "aprobada por la ventana de administrador · contraseña cancelada",
        ),
        (
            "rechazada",
            None,
            "no_ejecutada",
            "rechazada · no se ejecutó",
        ),
        ("caducada", None, "no_ejecutada", "caducada · no se ejecutó"),
        (
            "cancelada",
            None,
            "no_ejecutada",
            "cancelada · no se ejecutó",
        ),
    ] {
        let got = action_subtitle(&action_row(approval, by, outcome, None));
        assert!(got.ends_with(want), "{got}");
    }
}

#[test]
fn action_subtitle_cleans_text_from_the_database() {
    use dayana_ui::action_subtitle;
    let mut row = action_row("rara\u{200B}", Some("x"), "otro\u{1b}[2J", None);
    row.tool = "run\ncommand\u{FEFF}".into();
    let got = action_subtitle(&row);
    assert!(got.contains("run command"), "{got}");
    assert!(
        got.ends_with("rara · aprobador inesperado: x · otro[2J"),
        "{got}"
    );
    assert!(!got.chars().any(dayana_common::is_unsafe_char), "{got}");
}

#[test]
fn action_subtitle_flags_incoherent_approvals() {
    use dayana_ui::action_subtitle;
    let got = action_subtitle(&action_row("aprobada", None, "ok", None));
    assert!(
        got.ends_with("aprobada (sin aprobador registrado) · bien"),
        "{got}"
    );
    for approval in ["no_requerida", "rechazada", "caducada", "cancelada"] {
        let got = action_subtitle(&action_row(
            approval,
            Some("island\u{200B}"),
            "no_ejecutada",
            None,
        ));
        assert!(
            got.contains(" · aprobador inesperado: island · "),
            "{approval}: {got}"
        );
    }
    let fine = action_subtitle(&action_row("aprobada", Some("island"), "ok", None));
    assert!(!fine.contains("inesperado"), "{fine}");
}

// ---------- F4-U07: Notas ----------

#[test]
fn reminder_input_accepts_empty_or_the_exact_shape() {
    use dayana_ui::reminder_input;
    assert_eq!(reminder_input(""), Ok(None));
    assert_eq!(reminder_input("   "), Ok(None));
    assert_eq!(
        reminder_input("2026-11-20 09:30"),
        Ok(Some("2026-11-20 09:30"))
    );
    assert_eq!(
        reminder_input(" 2026-11-20 09:30\n"),
        Ok(Some("2026-11-20 09:30"))
    );
    // La forma vale aunque la fecha no exista: eso lo decide la BD.
    assert_eq!(
        reminder_input("2031-02-30 10:00"),
        Ok(Some("2031-02-30 10:00"))
    );
    for bad in [
        "2026-11-20",
        "2026-11-20T09:30",
        "20-11-2026 09:30",
        "2026-11-20 9:30",
        "2026-11-20 09:30:00",
        "mañana",
        "２０２６-11-20 09:30",
    ] {
        assert!(reminder_input(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn note_subtitle_shows_creation_reminder_and_about_you() {
    use dayana_common::db::StoredNote;
    use dayana_ui::note_subtitle;
    let mut note = StoredNote {
        id: 1,
        created_at: "2026-11-04 10:00".into(),
        title: "t".into(),
        body: String::new(),
        remind_local: None,
        about_user: false,
    };
    assert_eq!(note_subtitle(&note), "creada 2026-11-04 10:00");
    note.remind_local = Some("2026-11-20 09:30".into());
    note.about_user = true;
    assert_eq!(
        note_subtitle(&note),
        "creada 2026-11-04 10:00 · aviso 2026-11-20 09:30 · sobre ti"
    );
    note.created_at = "2026\u{200B}-11-04\n10:00".into();
    assert_eq!(
        note_subtitle(&note).split(" · ").next(),
        Some("creada 2026-11-04 10:00")
    );
}

#[test]
fn note_error_text_table() {
    use dayana_common::db::NoteFailure;
    use dayana_ui::note_error_text;
    for (failure, what, want) in [
        (
            NoteFailure::Busy,
            "guardar",
            "Dayana está guardando; inténtalo de nuevo",
        ),
        (
            NoteFailure::Busy,
            "borrar",
            "Dayana está guardando; inténtalo de nuevo",
        ),
        (
            NoteFailure::InvalidReminder,
            "guardar",
            "El aviso no vale: esa hora local no existe o no es válida",
        ),
        (
            NoteFailure::Other("disco\u{200B} lleno\n<b>".into()),
            "borrar",
            "No se pudo borrar la nota: disco lleno <b>",
        ),
    ] {
        assert_eq!(note_error_text(&failure, what), want, "{failure:?}");
    }
}

#[test]
fn editable_text_keeps_every_visible_or_joining_character_byte_for_byte() {
    use dayana_ui::editable_text;
    for text in [
        "👩\u{200D}💻 programa",
        "te quiero ❤\u{FE0F}",
        "10\u{00A0}km",
        "می\u{200C}خواهم",
        "línea 1\n\tlínea 2",
        "\u{202E} bidi \u{202C} también, se ve tal cual",
    ] {
        let (shown, removed) = editable_text(text);
        assert_eq!(shown.as_bytes(), text.as_bytes(), "{text:?}");
        assert_eq!(removed, dayana_ui::Cleaned::default(), "{text:?}");
    }
    assert_eq!(
        editable_text("a\u{1b}[2Jb\u{0}c\r\nd"),
        (
            "a[2Jbc\nd".to_owned(),
            dayana_ui::Cleaned {
                line_ends: 1,
                controls: 2
            }
        )
    );
}

#[test]
fn cleaned_notice_tells_line_ends_apart_from_other_controls() {
    use dayana_ui::{Cleaned, cleaned_notice, editable_text};
    let (text, only_crlf) = editable_text("uno\r\ndos\r\n");
    assert_eq!(text, "uno\ndos\n");
    assert_eq!(
        cleaned_notice(only_crlf).as_deref(),
        Some("Se normalizaron los saltos de línea de esta nota; al guardar quedarán así.")
    );
    // Un `\r` suelto no es un salto de línea de Windows: es un control.
    let (text, lone) = editable_text("a\rb");
    assert_eq!((text.as_str(), lone.controls), ("ab", 1));
    let mixed = only_crlf + lone;
    assert_eq!(
        cleaned_notice(mixed).as_deref(),
        Some("Se quitaron 3 caracteres de control de esta nota; al guardar ya no estarán.")
    );
    assert_eq!(cleaned_notice(Cleaned::default()), None);
}

#[test]
fn form_changed_compares_what_was_loaded_with_the_form() {
    use dayana_ui::{NoteForm, form_changed};
    let loaded = NoteForm {
        title: "t".into(),
        body: "b".into(),
        remind: "2026-11-20 09:30".into(),
        about_user: false,
    };
    assert!(!form_changed(&loaded, &loaded.clone()));
    let mut spaced = loaded.clone();
    spaced.remind = " 2026-11-20 09:30 ".into();
    assert!(
        !form_changed(&loaded, &spaced),
        "los espacios del aviso no cuentan"
    );
    for change in [
        |f: &mut NoteForm| f.title.push('x'),
        |f: &mut NoteForm| f.body.push('\n'),
        |f: &mut NoteForm| f.remind.clear(),
        |f: &mut NoteForm| f.about_user = true,
    ] {
        let mut now = loaded.clone();
        change(&mut now);
        assert!(form_changed(&loaded, &now), "{now:?}");
    }
    assert!(!form_changed(&NoteForm::default(), &NoteForm::default()));
}

#[test]
fn note_too_long_counts_code_points() {
    use dayana_ui::{NOTE_BODY_MAX, NOTE_TITLE_MAX, note_too_long};
    let title = "ñ".repeat(NOTE_TITLE_MAX);
    let body = "👩".repeat(NOTE_BODY_MAX);
    assert_eq!(note_too_long(&title, &body), None, "justo en el tope");
    assert_eq!(
        note_too_long(&format!("{title}a"), ""),
        Some("El título pasa de 200 caracteres (tiene 201).".to_owned())
    );
    assert_eq!(
        note_too_long("t", &format!("{body}a")),
        Some("El cuerpo pasa de 8000 caracteres (tiene 8001).".to_owned())
    );
}
