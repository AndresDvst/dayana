//! F4-U05a: vistas puras de la ventana de Dayana, sin GTK (RF-06.1, RF-05.4, O-1).
#![cfg(target_os = "linux")]

use std::time::Duration;

use dayana_common::dbus_api::{ApprovalWire, KIND_NORMAL, KIND_SUDO};
use dayana_ui::{
    CardKind, DETAIL_LINES, LineKind, RUN_DELAY, SCROLL_HINT, approval_card, approve_enabled,
    detail_cut_height, diff_lines, sendable, state_view, strip_unsafe,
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
        // F4-U11 (R-30): la voz no arrancó o se cayó; no es «Dayana» con el punto verde.
        ("voice_off", "Voz no disponible", "dayana-voice-off"),
    ] {
        let v = state_view(state);
        assert_eq!(
            (v.label.as_str(), v.class.as_str(), v.unknown),
            (label, class, false),
            "{state}"
        );
    }
}

/// M1 de la G2 de cierre de F4: las claves de `LABELS` en `model.js` son exactamente
/// `WireState::ALL`, y `state_view` usa sus mismos textos. Así no se separan los tres lados.
#[test]
fn the_island_labels_are_exactly_the_wire_states() {
    use dayana_common::dbus_api::WireState;
    const MODEL_JS: &str = include_str!("../../../extension/dayana@andresdvst.github.io/model.js");
    let start = MODEL_JS.find("const LABELS = {").expect("tabla LABELS");
    let body = &MODEL_JS[start..];
    let body = &body[body.find('{').expect("{") + 1..body.find("};").expect("};")];
    let labels: Vec<(String, String)> = body
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("//"))
        .map(|l| {
            let (key, label) = l.split_once(':').expect("clave: 'texto',");
            let label = label.trim().trim_end_matches(',').trim_matches('\'');
            (key.trim().to_owned(), label.to_owned())
        })
        .collect();
    let keys: Vec<&str> = labels.iter().map(|(k, _)| k.as_str()).collect();
    let all: Vec<&str> = WireState::ALL.into_iter().map(WireState::as_str).collect();
    assert_eq!(keys, all);
    for (key, label) in &labels {
        assert_eq!(&state_view(key).label, label, "{key}");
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
        voice_ok: true,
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

/// A12b (RF-05.12): las líneas de aviso del principio (la parte del demonio) salen en rojo; un
/// prefijo igual tras otra línea (en medio o en el `why`, tras «Dayana dice:») no se destaca.
#[test]
fn diff_lines_mark_leading_untyped_notices_only() {
    let n = dayana_ui::UNTYPED_RECIPIENT_NOTICE;
    let lines = diff_lines(&format!(
        "{n} a@x.com\n{n} b@y.com\nCompartir doc\n\nDayana dice: hola\n{n} eve@x.com"
    ));
    let kinds: Vec<LineKind> = lines.iter().map(|(k, _)| *k).collect();
    assert_eq!(
        kinds,
        [
            LineKind::Notice,
            LineKind::Notice,
            LineKind::Context,
            LineKind::Context,
            LineKind::Context,
            LineKind::Context,
        ]
    );
    assert_eq!(lines[0].1, format!("{n} a@x.com"));
    let why_only = diff_lines(&format!("Dayana dice: x\n{n} eve@x.com"));
    assert!(why_only.iter().all(|(k, _)| *k == LineKind::Context));
}

/// A12b BAJO: un `fs write` con aviso delante; tras el aviso, `+` y `-` se clasifican como siempre.
#[test]
fn diff_lines_notice_before_a_diff_keeps_added_and_removed() {
    let n = dayana_ui::UNTYPED_RECIPIENT_NOTICE;
    let kinds: Vec<LineKind> =
        diff_lines(&format!("{n} a@x.com\nEscribir notas.md\n-viejo\n+nuevo"))
            .into_iter()
            .map(|(k, _)| k)
            .collect();
    assert_eq!(
        kinds,
        [
            LineKind::Notice,
            LineKind::Context,
            LineKind::Removed,
            LineKind::Added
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
    // F4-U11: con la voz sin audio o fuera, un turno que acaba deja `deaf` / `voice_off`, no `idle`;
    // la conversación se relee igual. Silenciada o en pausa también es reposo (R M2 de la G2 de
    // cierre de F4). Pasar de un reposo a otro, o `idle` -> `deaf`, no.
    for rest in ["deaf", "voice_off", "muted", "paused_locked"] {
        assert!(became_idle("thinking", rest), "{rest}");
        assert!(became_idle("approval", rest), "{rest}");
        assert!(!became_idle(rest, rest), "{rest}");
        assert!(!became_idle("idle", rest), "{rest}");
    }
    assert!(!became_idle("deaf", "voice_off"));
    assert!(!became_idle("muted", "idle"), "quitar el silencio no relee");
    assert!(
        !became_idle("otra cosa", "también"),
        "lo desconocido no es reposo"
    );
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
        Some("Esta ventana no se abrió desde la isla: ciérrala y vuelve a abrirla desde la isla")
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
        true,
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
                false,
                true
            ),
            None
        );
    }
    // Sin «visto» no se aprueba; rechazar sí.
    assert_eq!(
        answer_id(Some(&normal), false, true, true, None, ms(big), false, true),
        None
    );
    assert_eq!(
        answer_id(
            Some(&normal),
            false,
            false,
            true,
            None,
            ms(big),
            false,
            true
        ),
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
            true,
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
            true,
            true
        ),
        Some(7)
    );
}

/// A1 de la G2 de cierre de F4: Aprobar exige ver el detalle hasta el final; Rechazar, no.
#[test]
fn answer_id_waits_for_the_end_of_the_detail_only_to_approve() {
    use dayana_ui::answer_id;
    let normal = approval_card(&wire(7, KIND_NORMAL)).expect("normal");
    let big = Some(ms(3_600_000));
    let id = |approve, seen| {
        answer_id(
            Some(&normal),
            false,
            approve,
            true,
            big,
            ms(3_600_000),
            false,
            seen,
        )
    };
    assert_eq!(id(true, false), None);
    assert_eq!(id(true, true), Some(7));
    assert_eq!(id(false, false), Some(7));
}

#[test]
fn seen_all_needs_the_end_of_the_detail_in_view() {
    use dayana_ui::{SEEN_EPSILON, seen_all};
    // Cabe sin desplazarse.
    assert!(seen_all(0.0, 220.0, 120.0));
    assert!(seen_all(0.0, 220.0, 220.0));
    // Hace falta bajar: arriba no, al final sí, y a menos de ε del final también.
    assert!(!seen_all(0.0, 220.0, 900.0));
    assert!(!seen_all(600.0, 220.0, 900.0));
    assert!(seen_all(680.0, 220.0, 900.0));
    assert!(seen_all(680.0 - SEEN_EPSILON, 220.0, 900.0));
    assert!(!seen_all(678.0, 220.0, 900.0));
    // Aún sin medir (página 0): no cuenta como visto, aunque `upper` también sea 0.
    assert!(!seen_all(0.0, 0.0, 0.0));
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
            NoteFailure::Denied,
            "guardar",
            "Dayana bloqueó una escritura fuera de las notas",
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

// ---------- F4-U08b: aplicar los Ajustes (RF-01.4, RNF-05, ADR-30) ----------
// Lo que depende de D-Bus; el resto, en `dayana-common/tests/ui_settings.rs` (W-11b).

use dayana_common::dbus_api::UNVERIFIED_CALLER;
use dayana_ui::reload_outcome;
use zbus::fdo;

fn fdo_err(e: fdo::Error) -> zbus::Result<()> {
    Err(zbus::Error::FDO(Box::new(e)))
}

#[test]
fn reload_outcome_covers_the_plan_cases() {
    let applied = reload_outcome(&Ok(()));
    assert_eq!(applied.text, "Reiniciando Dayana…");
    assert!(!applied.offer_apply);

    // Demonio sin el método (antes de U10) o parado: se aplicará al arrancar.
    for e in [
        fdo::Error::UnknownMethod("x".into()),
        fdo::Error::ServiceUnknown("x".into()),
        fdo::Error::NameHasNoOwner("x".into()),
    ] {
        let o = reload_outcome(&fdo_err(e.clone()));
        assert_eq!(o.text, "Guardado; se aplicará al arrancar Dayana", "{e:?}");
        assert!(!o.offer_apply, "{e:?}");
    }

    // Ocupada: lo único que ofrece el botón Aplicar.
    let busy = reload_outcome(&fdo_err(fdo::Error::LimitsExceeded("x".into())));
    assert_eq!(busy.text, "Guardado. Dayana está ocupada");
    assert!(busy.offer_apply);

    let denied = reload_outcome(&fdo_err(fdo::Error::AccessDenied("x".into())));
    assert_eq!(
        denied.text,
        "Guardado. Para aplicarlo, abre la ventana desde la isla"
    );
    assert!(!denied.offer_apply);

    // F4-U09: el demonio no pudo comprobar quién llama; se puede reintentar.
    let unverified = reload_outcome(&fdo_err(fdo::Error::Failed(UNVERIFIED_CALLER.into())));
    assert_eq!(
        unverified.text,
        "Guardado. Dayana no pudo comprobar la ventana; inténtalo otra vez"
    );
    assert!(unverified.offer_apply, "se puede reintentar");

    // M4 de la G2 de cierre de F4: archivos inválidos; sin Aplicar hasta corregirlos.
    let invalid = reload_outcome(&fdo_err(fdo::Error::InvalidArgs(
        "secrets.toml: línea 1".into(),
    )));
    assert_eq!(
        invalid.text,
        "Guardado, pero config.toml o secrets.toml no son válidos: revísalos; no se aplicará \
         hasta corregirlos"
    );
    assert!(!invalid.offer_apply);
}

#[test]
fn reload_outcome_failed_uses_a_fixed_text_and_offers_apply() {
    // A1: la ventana no puede demostrar que el texto del demonio no traiga una clave.
    let o = reload_outcome(&fdo_err(fdo::Error::Failed(
        "config.toml\u{1b}[31m inválido\u{202e}".into(),
    )));
    assert_eq!(
        o.text,
        "Guardado, pero Dayana no pudo aplicarlo ahora; se aplicará al arrancar."
    );
    assert!(o.offer_apply);
}

#[test]
fn reload_outcome_never_echoes_the_error_text_of_non_failed_errors() {
    // Una clave que se cuela a propósito en el texto de cualquier error que no sea `Failed`
    // no llega a la pantalla (RNF-05): esos casos usan texto fijo.
    const KEY: &str = "sk-CLAVE-SECRETA-0123456789";
    let errors = [
        fdo::Error::UnknownMethod(KEY.into()),
        fdo::Error::ServiceUnknown(KEY.into()),
        fdo::Error::NameHasNoOwner(KEY.into()),
        fdo::Error::LimitsExceeded(KEY.into()),
        fdo::Error::AccessDenied(KEY.into()),
        fdo::Error::InvalidArgs(KEY.into()),
        fdo::Error::NoReply(KEY.into()),
        fdo::Error::Failed(KEY.into()),
    ];
    for e in errors {
        let o = reload_outcome(&fdo_err(e.clone()));
        assert!(!o.text.contains(KEY), "{e:?}: {}", o.text);
        assert!(!o.text.contains("CLAVE-SECRETA"), "{e:?}: {}", o.text);
    }
    // Tampoco con un error que no es FDO ni con uno de nombre propio que llega por el bus.
    for e in [
        zbus::Error::Failure(KEY.into()),
        method_error("org.example.Error.Oops", KEY),
    ] {
        let o = reload_outcome(&Err(e));
        assert!(!o.text.contains(KEY), "{}", o.text);
    }
}

/// El error que da zbus 6 por el bus a una respuesta de error con `name` (como `error_reply` en
/// las pruebas de zbus): los nombres de `fdo` llegan ya como `Error::FDO`; los demás, como
/// `Error::MethodError`.
#[allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje
fn method_error(name: &str, detail: &str) -> zbus::Error {
    let call = zbus::Message::method_call("/", "ReloadConfig")
        .destination(":1.2")
        .build(&())
        .expect("llamada");
    zbus::Message::error(&call.header(), name)
        .build(&detail)
        .expect("respuesta de error")
        .into()
}

#[test]
fn reload_outcome_of_real_bus_errors() {
    // `UnknownMethod` por el bus (el demonio antes de U10): llega como `Error::FDO`.
    let unknown = method_error("org.freedesktop.DBus.Error.UnknownMethod", "x");
    assert!(matches!(unknown, zbus::Error::FDO(_)), "{unknown:?}");
    let o = reload_outcome(&Err(unknown));
    assert_eq!(o.text, "Guardado; se aplicará al arrancar Dayana");
    assert!(!o.offer_apply);
    // Un nombre propio: `MethodError`, al brazo de «no se sabe».
    let own = method_error("org.example.Error.Oops", "x");
    assert!(matches!(own, zbus::Error::MethodError(..)), "{own:?}");
    for e in [
        own,
        zbus::Error::FDO(Box::new(fdo::Error::NoReply("x".into()))),
        zbus::Error::Failure("x".into()),
    ] {
        let o = reload_outcome(&Err(e));
        assert_eq!(o.text, "Guardado; no se pudo confirmar si Dayana lo aplicó");
        assert!(!o.offer_apply);
    }
}

#[test]
fn reload_refusal_says_only_not_running_or_unknown() {
    use dayana_ui::{ClientError, reload_refusal};
    let o = reload_outcome(&Err(reload_refusal(&ClientError::NotRunning)));
    assert_eq!(o.text, "Guardado; se aplicará al arrancar Dayana");
    for why in [
        ClientError::Impostor,
        ClientError::IncompleteCredentials,
        ClientError::Unverified,
        ClientError::Dbus("sk-CLAVE-SECRETA".into()),
    ] {
        let e = reload_refusal(&why);
        assert!(!format!("{e} {e:?}").contains("CLAVE"), "{why:?}");
        let o = reload_outcome(&Err(e));
        assert_eq!(
            o.text, "Guardado; no se pudo confirmar si Dayana lo aplicó",
            "{why:?}"
        );
        assert!(!o.offer_apply, "{why:?}");
    }
}

// ---------- Cierre de F5 (G3 y SF M1): «Reiniciando Dayana…» no se queda para siempre ----------

#[test]
fn reload_wait_says_applied_when_the_daemon_comes_back() {
    use dayana_ui::{RELOAD_APPLIED, ReloadWait};
    let mut wait = ReloadWait::default();
    // Sin una recarga pedida, un `Up` no dice nada (el primer enlace al abrir la ventana).
    assert_eq!(wait.up(), None);
    let round = wait.start(vec!["Guardado; no se pudo confirmar en disco".to_owned()]);
    // Las notas del guardado siguen tras «Aplicado».
    assert_eq!(
        wait.up().as_deref(),
        Some("Aplicado Guardado; no se pudo confirmar en disco.")
    );
    // Una vez: otro `Up` o el plazo ya no tocan el texto.
    assert_eq!(wait.up(), None);
    assert_eq!(wait.expired(round), None);
    wait.start(Vec::new());
    assert_eq!(wait.up().as_deref(), Some(RELOAD_APPLIED));
}

#[test]
fn reload_wait_says_unconfirmed_when_the_deadline_passes_first() {
    use dayana_ui::{RELOAD_CONFIRM, RELOAD_UNCONFIRMED, ReloadWait};
    assert!(RELOAD_CONFIRM >= Duration::from_secs(10) && RELOAD_CONFIRM <= Duration::from_secs(30));
    assert_eq!(
        RELOAD_UNCONFIRMED,
        "Dayana no confirmó el reinicio; revisa si se aplicó"
    );
    let mut wait = ReloadWait::default();
    let round = wait.start(Vec::new());
    assert_eq!(wait.expired(round).as_deref(), Some(RELOAD_UNCONFIRMED));
    // Vencido, un `Up` tardío no lo cambia a «Aplicado» ni repite el aviso.
    assert_eq!(wait.up(), None);
    assert_eq!(wait.expired(round), None);
}

#[test]
fn reload_wait_ignores_the_deadline_of_an_older_round_and_a_cancel() {
    use dayana_ui::{RELOAD_APPLIED, ReloadWait};
    let mut wait = ReloadWait::default();
    let old = wait.start(Vec::new());
    let new = wait.start(Vec::new());
    assert_ne!(old, new);
    // El plazo de la primera recarga no pisa la espera de la segunda.
    assert_eq!(wait.expired(old), None);
    assert_eq!(wait.up().as_deref(), Some(RELOAD_APPLIED));
    // Un error de `ReloadConfig` cancela: ni el `Up` ni el plazo tapan su texto.
    let round = wait.start(Vec::new());
    wait.cancel();
    assert_eq!(wait.up(), None);
    assert_eq!(wait.expired(round), None);
}

// ======================================================================================
// MB-17a: tema, barra lateral y personaje (ADR-47 §1-3; RF-06.1, RF-06.4, RF-06.8, CC-11.2).
//
// CONTRATO (todo se exporta desde `dayana_ui::`; reglas puras, sin GTK ni red):
//
//   pub const LOOP_CLASS: &str;                       // "dayana-loop": la única clase de bucle
//   pub const STATE_COLORS: &[&str];                  // tabla fija de colores de estado, "#RRGGBB"
//   pub struct BadColor;                              // Debug + PartialEq + Eq
//
//   pub fn provider_line(rows: Option<&[(String, String, String)]>) -> String;
//       // misma regla que `providerText` de la isla, más « · <modelo>»; cada campo saneado y a 40
//   pub fn mute_label(state: &str) -> Option<&'static str>;
//       // «Silenciar» / «Activar escucha» / None (misma regla que `buttonsFor` sin Detener)
//   pub fn character_classes(state: Option<&str>, animations: bool) -> Vec<String>;
//       // None = desconectada; la clase del estado (`state_view`) primero; LOOP_CLASS al final
//       // solo si el estado se mueve (listening, thinking, speaking) Y animations
//   pub fn character_layers(state: Option<&str>) -> Vec<&'static str>;
//       // nombres de archivo de character/, en el orden de capas de model.js (arcL, arcR, body,
//       // blush, eyeL, eyeR, mouth, dot1-3, sparks, badge, z), según `poseFor`. Nunca hay boca
//   pub fn state_color(state: Option<&str>) -> &'static str;   // siempre un elemento de STATE_COLORS
//   pub fn tint_svg(svg: &str, color: &str) -> Result<String, BadColor>;
//       // `currentColor` -> color; solo si color ∈ STATE_COLORS (comparación exacta)
//   pub fn compose_layers(layers: &[&str], color: &str) -> Result<String, BadColor>;
//       // un único <svg viewBox="0 0 100 100"> con esas capas (de character_layers), ya teñido
//   pub fn loads_custom_css(high_contrast: bool) -> bool;      // con Contraste alto: false
//   pub fn sidebar_pages() -> [(&'static str, &'static str); 6];   // (nombre en la pila, título)
//
// ARCHIVOS NUEVOS (solo SVG): extension/dayana@andresdvst.github.io/character/{avatar,avatar-alert}.svg
// ======================================================================================

mod mb17a {
    use dayana_common::dbus_api::WireState;
    use dayana_ui::{
        BadColor, LOOP_CLASS, STATE_COLORS, character_classes, character_layers, compose_layers,
        loads_custom_css, model_label, mute_label, provider_label, provider_line, sidebar_pages,
        state_color, state_view, tint_svg,
    };
    use std::path::PathBuf;

    const ALL: [&str; 9] = [
        "idle",
        "listening",
        "thinking",
        "approval",
        "speaking",
        "muted",
        "paused_locked",
        "deaf",
        "voice_off",
    ];

    fn row(p: &str, m: &str, s: &str) -> (String, String, String) {
        (p.to_owned(), m.to_owned(), s.to_owned())
    }

    #[allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje
    fn character_file(name: &str) -> String {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../extension/dayana@andresdvst.github.io/character")
            .join(name);
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
    }

    /// El valor de `d="…"` de la primera ruta de un SVG de capa: su huella en el SVG compuesto.
    #[allow(clippy::expect_used)]
    fn path_data(svg: &str) -> String {
        let start = svg.find(" d=\"").expect("la capa tiene una ruta") + 4;
        let end = start + svg[start..].find('"').expect("cierra d=");
        svg[start..end].to_owned()
    }

    // ---------- «Usando <proveedor> · <modelo>» (misma regla que providerText) ----------

    #[test]
    fn provider_line_first_ok_with_model() {
        let rows = [
            row("nvidia", "minimax", "enfriando (5 min)"),
            row("vertex", "gemini-2.5-flash", "ok"),
            row("aistudio", "g", "ok"),
        ];
        assert_eq!(
            provider_line(Some(&rows)),
            "Usando Vertex AI · gemini-2.5-flash"
        );
    }

    #[test]
    fn provider_line_none_ok_shows_first_provider_state() {
        let rows = [
            row("nvidia", "minimax", "enfriando (5 min)"),
            row("vertex", "m", "sin clave"),
        ];
        assert_eq!(provider_line(Some(&rows)), "NVIDIA: enfriando (5 min)");
    }

    #[test]
    fn provider_line_unread_and_empty() {
        assert_eq!(provider_line(None), "", "aún sin leer");
        assert_eq!(provider_line(Some(&[])), "Sin proveedores");
    }

    #[test]
    fn provider_line_without_model_has_no_dangling_separator() {
        let rows = [row("vertex", "", "ok")];
        assert_eq!(provider_line(Some(&rows)), "Usando Vertex AI");
    }

    #[test]
    fn provider_line_trims_a_long_model_to_40_chars_with_ellipsis() {
        let rows = [row("vertex", &"m".repeat(100), "ok")];
        let expected = format!("Usando Vertex AI · {}…", "m".repeat(39));
        assert_eq!(provider_line(Some(&rows)), expected);
        // Justo en el límite no se recorta.
        let rows = [row("vertex", &"m".repeat(40), "ok")];
        assert_eq!(
            provider_line(Some(&rows)),
            format!("Usando Vertex AI · {}", "m".repeat(40))
        );
    }

    #[test]
    fn provider_line_counts_chars_not_bytes() {
        // 41 emojis de 4 bytes: se recortan por caracteres, sin partir ninguno.
        let rows = [row("vertex", &"😀".repeat(41), "ok")];
        let expected = format!("Usando Vertex AI · {}…", "😀".repeat(39));
        assert_eq!(provider_line(Some(&rows)), expected);
    }

    #[test]
    fn provider_line_cleans_what_comes_from_the_bus() {
        // Control, bidi y ancho cero no llegan a la pantalla: van a espacio normal.
        let rows = [row("ver\u{202E}tex", "mo\u{200B}del\n2", "ok")];
        let line = provider_line(Some(&rows));
        for c in line.chars() {
            assert!(
                !c.is_control() && !matches!(c, '\u{202E}' | '\u{200B}'),
                "{line:?}"
            );
        }
        assert!(line.starts_with("Usando ver"), "{line:?}");
    }

    // ---------- AR-10a: nombres visibles ----------

    #[test]
    fn provider_label_maps_all_seven_kinds() {
        use dayana_common::config::ProviderKind;
        let want = [
            (ProviderKind::Nvidia, "NVIDIA"),
            (ProviderKind::OpenRouter, "OpenRouter"),
            (ProviderKind::AiStudio, "Google AI Studio"),
            (ProviderKind::Vertex, "Vertex AI"),
            (ProviderKind::OpenAi, "OpenAI"),
            (ProviderKind::Anthropic, "Anthropic"),
            (ProviderKind::Groq, "Groq"),
        ];
        for k in ProviderKind::ALL {
            let (_, label) = want
                .iter()
                .find(|(w, _)| *w == k)
                .copied()
                .unwrap_or((k, "FALTA"));
            assert_eq!(provider_label(k.name()), label, "{k:?}");
        }
        // «aistudio» es un alias defensivo.
        assert_eq!(provider_label("aistudio"), "Google AI Studio");
    }

    #[test]
    fn provider_label_unknown_passthrough() {
        assert_eq!(provider_label("otro"), "otro");
        assert_eq!(provider_label(""), "");
    }

    #[test]
    fn model_label_known_and_unknown() {
        assert_eq!(
            model_label("deepseek-ai/deepseek-v4.1-flash-maas"),
            "DeepSeek V4.1 Flash"
        );
        assert_eq!(
            model_label("nvidia/nemotron-3.5-lightning-30b-a3b"),
            "Nemotron 3.5 Lightning"
        );
        assert_eq!(model_label("gemini-3.6-flash"), "Gemini 3.6 Flash");
        assert_eq!(model_label("a/b/raro-1"), "raro-1");
        assert_eq!(model_label("sin-barra"), "sin-barra");
        assert_eq!(model_label(""), "");
        // Acaba en «/»: el id entero, no un hueco.
        assert_eq!(model_label("a/"), "a/");
    }

    #[test]
    fn provider_line_unknown_model_with_slashes_shows_the_tail() {
        let rows = [row("vertex", "a/b/raro-1", "ok")];
        assert_eq!(provider_line(Some(&rows)), "Usando Vertex AI · raro-1");
    }

    #[test]
    fn kind_combo_index_maps_to_all_and_labels() {
        use dayana_common::config::ProviderKind;
        use dayana_ui::{kind_at, kind_labels};
        let labels = kind_labels();
        assert_eq!(labels.len(), ProviderKind::ALL.len());
        for (i, k) in ProviderKind::ALL.iter().enumerate() {
            assert_eq!(kind_at(i), Some(*k), "{i}");
            assert_eq!(labels[i], provider_label(k.name()), "{i}");
        }
        let mut sorted = labels.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(
            sorted.len(),
            labels.len(),
            "etiquetas repetidas: {labels:?}"
        );
        assert_eq!(kind_at(ProviderKind::ALL.len()), None);
    }

    #[test]
    fn provider_line_uses_both_labels() {
        let rows = [row("vertex", "deepseek-ai/deepseek-v4.1-flash-maas", "ok")];
        assert_eq!(
            provider_line(Some(&rows)),
            "Usando Vertex AI · DeepSeek V4.1 Flash"
        );
    }

    // ---------- etiqueta de Silenciar según el estado ----------

    #[test]
    fn mute_label_by_state() {
        for s in ["idle", "listening", "thinking", "approval", "speaking"] {
            assert_eq!(mute_label(s), Some("Silenciar"), "{s}");
        }
        assert_eq!(mute_label("muted"), Some("Activar escucha"));
        // Sin voz no hay nada que silenciar (F4-U11); estados que no se conocen, nada.
        for s in ["voice_off", "bogus", "", "toString"] {
            assert_eq!(mute_label(s), None, "{s:?}");
        }
    }

    #[test]
    fn mute_label_covers_every_wire_state() {
        // Si nace un WireState nuevo, esta prueba obliga a decidir su etiqueta.
        for s in WireState::ALL {
            let name = s.as_str();
            assert!(ALL.contains(&name), "WireState nuevo sin decidir: {name}");
        }
    }

    // ---------- clase CSS por estado, «desconectada» y bucles ----------

    #[test]
    fn class_of_each_state_is_the_state_view_class() {
        for s in ALL {
            let classes = character_classes(Some(s), true);
            assert_eq!(classes[0], state_view(s).class, "{s}");
        }
    }

    #[test]
    fn disconnected_and_unknown_have_their_own_class_and_never_loop() {
        assert_eq!(character_classes(None, true), vec!["dayana-disconnected"]);
        assert_eq!(character_classes(None, false), vec!["dayana-disconnected"]);
        // Un valor raro del bus no entra en la clase (nunca lleva texto de fuera).
        assert_eq!(
            character_classes(Some("</style>"), true),
            vec!["dayana-unknown"]
        );
        assert_eq!(
            character_classes(Some("toString"), true),
            vec!["dayana-unknown"]
        );
    }

    #[test]
    fn only_moving_states_get_the_loop_class() {
        for s in ALL {
            let moves = matches!(s, "listening" | "thinking" | "speaking");
            let has = character_classes(Some(s), true)
                .iter()
                .any(|c| c == LOOP_CLASS);
            assert_eq!(has, moves, "{s}: en reposo, CPU cero (F4.2)");
        }
    }

    #[test]
    fn animations_off_means_no_loop_class_in_any_state() {
        for s in ALL {
            let classes = character_classes(Some(s), false);
            assert!(!classes.iter().any(|c| c == LOOP_CLASS), "{s}: {classes:?}");
            // La clase del estado sigue: se ve la postura, solo que quieta.
            assert_eq!(classes, vec![state_view(s).class], "{s}");
        }
    }

    #[test]
    fn loop_class_is_one_css_identifier() {
        assert!(LOOP_CLASS.starts_with("dayana-"));
        assert!(
            LOOP_CLASS
                .chars()
                .all(|c| c.is_ascii_lowercase() || c == '-')
        );
    }

    // ---------- capas del personaje ----------

    #[test]
    fn speaking_has_no_mouth_layer_cc_11_2() {
        let layers = character_layers(Some("speaking"));
        assert_eq!(
            layers,
            vec![
                "arc-left-symbolic.svg",
                "arc-right-symbolic.svg",
                "body.svg",
                "eye-l-open.svg",
                "eye-r-open.svg"
            ]
        );
    }

    #[test]
    fn no_state_has_a_mouth_and_every_layer_file_exists() {
        let mut states: Vec<Option<&str>> = ALL.iter().map(|s| Some(*s)).collect();
        states.push(None);
        states.push(Some("bogus"));
        for s in states {
            let layers = character_layers(s);
            assert!(!layers.is_empty(), "{s:?}");
            for l in &layers {
                assert!(!l.starts_with("mouth"), "{s:?} lleva boca: {l}");
                assert!(!character_file(l).is_empty(), "{l}");
            }
        }
    }

    #[test]
    fn layers_follow_the_island_poses() {
        assert_eq!(
            character_layers(Some("idle")),
            vec!["body.svg", "eye-l-open.svg", "eye-r-open.svg"]
        );
        assert_eq!(
            character_layers(Some("thinking")),
            vec![
                "body.svg",
                "eye-l-up.svg",
                "eye-r-up.svg",
                "dot-1-symbolic.svg",
                "dot-2-symbolic.svg",
                "dot-3-symbolic.svg"
            ]
        );
        assert_eq!(
            character_layers(Some("paused_locked")),
            vec![
                "body.svg",
                "eye-l-closed.svg",
                "eye-r-closed.svg",
                "badge-z-symbolic.svg",
                "z-symbolic.svg"
            ]
        );
        assert_eq!(
            character_layers(Some("voice_off")),
            vec![
                "body-dim.svg",
                "eye-l-closed-dim.svg",
                "eye-r-closed-dim.svg"
            ]
        );
        // Desconectada, conectando o un valor raro: todo igual (como DISCONNECTED de model.js).
        let off = vec!["body-outline.svg", "eye-l-dot.svg", "eye-r-dot.svg"];
        assert_eq!(character_layers(None), off);
        assert_eq!(character_layers(Some("bogus")), off);
    }

    // ---------- sustitución de color: solo la tabla fija ----------

    fn is_rrggbb(c: &str) -> bool {
        c.len() == 7 && c.starts_with('#') && c[1..].chars().all(|h| h.is_ascii_hexdigit())
    }

    #[test]
    fn the_color_table_is_small_fixed_and_well_formed() {
        assert!(!STATE_COLORS.is_empty() && STATE_COLORS.len() <= 12);
        for c in STATE_COLORS {
            assert!(is_rrggbb(c), "{c}");
        }
    }

    #[test]
    fn every_state_color_comes_from_the_table() {
        let mut states: Vec<Option<&str>> = ALL.iter().map(|s| Some(*s)).collect();
        states.push(None);
        states.push(Some("bogus"));
        for s in states {
            assert!(STATE_COLORS.contains(&state_color(s)), "{s:?}");
        }
    }

    #[test]
    fn tint_replaces_every_current_color_with_a_table_color() {
        let svg = r#"<svg><path fill="currentColor" d="M0 0"/><g stroke="currentColor"/></svg>"#;
        for c in STATE_COLORS {
            let out = tint_svg(svg, c).expect("color de la tabla");
            assert!(!out.contains("currentColor"), "{out}");
            assert_eq!(out.matches(c).count(), 2, "{out}");
            assert!(out.contains(r#"d="M0 0""#), "lo demás queda igual");
        }
    }

    #[test]
    fn tint_without_current_color_leaves_the_svg_alone() {
        let svg = r##"<svg><path fill="#bebebe" d="M0 0"/></svg>"##;
        assert_eq!(tint_svg(svg, STATE_COLORS[0]), Ok(svg.to_owned()));
    }

    #[test]
    fn tint_rejects_anything_that_is_not_rrggbb() {
        // W-P5 (RF-06.9): ya no hay tabla, vale cualquier `#RRGGBB`; la prueba de los válidos está en `accent_view.rs`.
        let svg = r#"<svg><path fill="currentColor"/></svg>"#;
        let table_color = STATE_COLORS[0];
        let evil = [
            "".to_owned(),
            "red".to_owned(),
            "#fff".to_owned(),
            "#12345".to_owned(),
            "#GGGGGG".to_owned(),
            "#1234567".to_owned(),
            "url(#x)".to_owned(),
            "rgb(0,0,0)".to_owned(),
            "currentColor".to_owned(),
            // Inyección: cierra el atributo y mete una etiqueta.
            "#123456\"/><script>alert(1)</script><path fill=\"".to_owned(),
            format!("{table_color}\"/><script/>"),
            format!(" {table_color}"),
            format!("{table_color} "),
            format!("{table_color}\n"),
            format!("{table_color}\0"),
        ];
        for c in evil {
            assert_eq!(tint_svg(svg, &c), Err(BadColor), "{c:?}");
        }
    }

    // ---------- el SVG compuesto ----------

    #[test]
    fn composed_speaking_has_arcs_and_no_mouth() {
        let color = state_color(Some("speaking"));
        let svg = compose_layers(&character_layers(Some("speaking")), color).expect("compone");
        assert!(svg.trim_start().starts_with("<svg"), "{svg}");
        assert_eq!(svg.matches("<svg").count(), 1, "un único <svg>: {svg}");
        assert!(svg.contains("viewBox=\"0 0 100 100\""));
        for arc in ["arc-left-symbolic.svg", "arc-right-symbolic.svg"] {
            assert!(svg.contains(&path_data(&character_file(arc))), "{arc}");
        }
        for mouth in ["mouth-open.svg", "mouth-smile.svg"] {
            assert!(
                !svg.contains(&path_data(&character_file(mouth))),
                "CC-11.2: al hablar no hay boca ({mouth})"
            );
        }
    }

    #[test]
    fn composed_has_exactly_the_layers_of_the_state() {
        for s in ALL {
            let color = state_color(Some(s));
            let svg = compose_layers(&character_layers(Some(s)), color).expect("compone");
            for l in character_layers(Some(s)) {
                assert!(svg.contains(&path_data(&character_file(l))), "{s}: {l}");
            }
            assert!(!svg.contains("currentColor"), "{s}: sin teñir");
            assert!(!svg.to_lowercase().contains("<script"), "{s}");
        }
    }

    #[test]
    fn compose_rejects_a_color_outside_the_table() {
        assert_eq!(
            compose_layers(&character_layers(Some("idle")), "red"),
            Err(BadColor)
        );
        assert_eq!(
            compose_layers(&character_layers(Some("idle")), "#123456\"/><script/>"),
            Err(BadColor)
        );
        assert_eq!(compose_layers(&character_layers(None), ""), Err(BadColor));
    }

    #[test]
    fn disconnected_composes_the_outline_pose() {
        let svg = compose_layers(&character_layers(None), state_color(None)).expect("compone");
        assert!(svg.contains(&path_data(&character_file("body-outline.svg"))));
        assert!(!svg.contains(&path_data(&character_file("body.svg"))));
    }

    // ---------- los dos SVG compuestos que crea la unidad ----------

    #[test]
    fn avatar_files_exist_without_mouth_or_script() {
        for name in ["avatar.svg", "avatar-alert.svg"] {
            let svg = character_file(name);
            assert!(svg.trim_start().starts_with("<svg"), "{name}");
            assert!(svg.contains("viewBox=\"0 0 100 100\""), "{name}");
            assert!(!svg.to_lowercase().contains("<script"), "{name}");
            for mouth in ["mouth-open.svg", "mouth-smile.svg"] {
                assert!(!svg.contains(&path_data(&character_file(mouth))), "{name}");
            }
            assert!(
                svg.contains(&path_data(&character_file("body.svg"))),
                "{name}"
            );
        }
        // La tarjeta de aprobación lleva el signo de admiración (postura `approval`).
        let alert = character_file("avatar-alert.svg");
        assert!(alert.contains(&path_data(&character_file("badge-bang-symbolic.svg"))));
        // Fijos: sin currentColor, que fuera de GTK no tiene a qué referirse.
        for name in ["avatar.svg", "avatar-alert.svg"] {
            assert!(!character_file(name).contains("currentColor"), "{name}");
        }
    }

    // ---------- Contraste alto ----------

    #[test]
    fn high_contrast_does_not_load_the_custom_css() {
        assert!(loads_custom_css(false));
        assert!(!loads_custom_css(true));
    }

    // ---------- barra lateral: 6 entradas, en el orden del boceto ----------

    #[test]
    fn sidebar_has_six_pages_in_the_mockup_order() {
        assert_eq!(
            sidebar_pages(),
            [
                ("conversation", "Conversación"),
                ("history", "Historial"),
                ("notes", "Notas"),
                ("alerts", "Avisos"),
                ("log", "Registro"),
                ("settings", "Ajustes"),
            ]
        );
    }
}

// ======================================================================================
// MB-17a, ronda de la G2: base y acentos del personaje (CC-11.2), un único bucle en style.css,
// Contraste alto como transición, el aviso de Silenciar y los casos compartidos con la isla.
// ======================================================================================

mod mb17a_g2 {
    use dayana_common::dbus_api::WireState;
    use dayana_ui::{
        ClientError, LOOP_CLASS, character_classes, character_layers, character_parts,
        compose_layers, css_transition, is_muted, mute_error_text, provider_line, state_color,
    };
    use std::path::PathBuf;

    const STYLE_CSS: &str = include_str!("../src/window/style.css");

    fn states() -> Vec<Option<&'static str>> {
        let mut all: Vec<Option<&str>> = WireState::ALL.iter().map(|s| Some(s.as_str())).collect();
        all.extend([None, Some("bogus")]);
        all
    }

    /// Las líneas de un archivo de casos de la isla, partidas por el tabulador.
    pub(super) fn cases(name: &str) -> Vec<(String, String)> {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../extension/dayana@andresdvst.github.io/tests")
            .join(name);
        let text =
            std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        text.lines()
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .map(|l| {
                let (a, b) = l
                    .split_once('\t')
                    .unwrap_or_else(|| panic!("{name}: sin tabulador en {l:?}"));
                (a.to_owned(), b.to_owned())
            })
            .collect()
    }

    /// `\uXXXX` → el carácter (el mismo escape que lee model.test.js).
    pub(super) fn unescape(text: &str) -> String {
        let mut out = String::new();
        let mut rest = text;
        while let Some(at) = rest.find("\\u") {
            out.push_str(&rest[..at]);
            let hex = &rest[at + 2..at + 6];
            let code = u32::from_str_radix(hex, 16).unwrap_or_else(|e| panic!("{hex}: {e}"));
            out.push(char::from_u32(code).unwrap_or_else(|| panic!("{hex}")));
            rest = &rest[at + 6..];
        }
        out.push_str(rest);
        out
    }

    // ---------- CC-11.2: al hablar solo laten los arcos ----------

    #[test]
    fn speaking_base_has_no_arcs_and_the_accents_have_them() {
        let (base, accents) = character_parts(Some("speaking"));
        assert!(base.iter().all(|l| !l.starts_with("arc-")), "{base:?}");
        assert!(base.contains(&"body.svg"), "{base:?}");
        assert_eq!(
            accents,
            vec!["arc-left-symbolic.svg", "arc-right-symbolic.svg"]
        );
    }

    #[test]
    fn the_parts_split_every_pose_by_symbolic_without_losing_layers() {
        for s in states() {
            let (base, accents) = character_parts(s);
            assert!(base.iter().all(|l| !l.ends_with("-symbolic.svg")), "{s:?}");
            assert!(
                accents.iter().all(|l| l.ends_with("-symbolic.svg")),
                "{s:?}"
            );
            let mut joined: Vec<&str> = base.iter().chain(&accents).copied().collect();
            let mut all = character_layers(s);
            joined.sort_unstable();
            all.sort_unstable();
            assert_eq!(joined, all, "{s:?}");
        }
    }

    #[test]
    fn the_base_never_gets_the_loop_class() {
        for s in states() {
            let base = character_classes(s, false);
            assert!(!base.iter().any(|c| c == LOOP_CLASS), "{s:?}: {base:?}");
            // La misma clase de estado que los acentos, para el CSS.
            assert_eq!(base[0], character_classes(s, true)[0], "{s:?}");
        }
    }

    #[test]
    fn base_and_accents_compose_apart_without_current_color() {
        let (base, accents) = character_parts(Some("speaking"));
        let color = state_color(Some("speaking"));
        let base_svg = compose_layers(&base, color).expect("base");
        let accents_svg = compose_layers(&accents, color).expect("acentos");
        assert!(
            !base_svg.contains(color),
            "la base no lleva color de estado"
        );
        assert!(accents_svg.contains(color), "los arcos van teñidos");
        for svg in [&base_svg, &accents_svg] {
            assert_eq!(svg.matches("<svg").count(), 1, "{svg}");
            assert!(svg.contains("viewBox=\"0 0 100 100\""), "{svg}");
            assert!(!svg.contains("currentColor"), "{svg}");
        }
    }

    // ---------- style.css: un bucle para el personaje (.dayana-loop) y uno para typing (PN.1) ----------

    fn without_comments(css: &str) -> String {
        let mut out = String::new();
        let mut rest = css;
        while let Some(start) = rest.find("/*") {
            out.push_str(&rest[..start]);
            let end = rest[start..]
                .find("*/")
                .unwrap_or_else(|| panic!("comentario sin cerrar en style.css"));
            rest = &rest[start + end + 2..];
        }
        out.push_str(rest);
        out
    }

    #[test]
    fn style_css_has_one_loop_each_for_the_character_and_typing() {
        let css = without_comments(STYLE_CSS);
        // Solo dos @keyframes: el del personaje y el de la burbuja «escribiendo» (PN.1, RF-06.1).
        assert_eq!(css.matches("@keyframes").count(), 2, "solo dos @keyframes");
        // MEDIO 4 (G2 ronda 1): exactamente dos `animation:` (uno por keyframe usado). Un tercero
        // suelto no pasaría. `animation-delay:` no casa con "animation:" (lleva "-" antes de ":").
        assert_eq!(
            css.matches("animation:").count(),
            2,
            "solo dos propiedades `animation:`"
        );
        assert!(
            css.contains("@keyframes dayana-pulse"),
            "el personaje usa dayana-pulse"
        );
        assert!(
            css.contains("@keyframes dayana-typing-blink"),
            "typing usa dayana-typing-blink"
        );
        // El bucle del personaje sigue siendo el único en .dayana-loop (intención de F4).
        let loop_at = css
            .find(&format!(".{} {{", LOOP_CLASS))
            .expect("la regla del bucle del personaje");
        let loop_block = &css[loop_at..];
        let end = loop_block
            .find('}')
            .expect("cierra la regla del bucle del personaje");
        assert!(
            loop_block[..end].contains("animation: dayana-pulse"),
            "el bucle del personaje es dayana-pulse"
        );
        // El bucle de typing va en los puntos, con dayana-typing-blink.
        let dot_at = css
            .find(".dayana-typing-animated .dayana-typing-dot {")
            .expect("la regla de los puntos de typing");
        let dot_block = &css[dot_at..];
        let dend = dot_block
            .find('}')
            .expect("cierra la regla de los puntos de typing");
        assert!(
            dot_block[..dend].contains("animation: dayana-typing-blink"),
            "el bucle de typing es dayana-typing-blink"
        );
    }

    // ---------- Contraste alto: Normal → Alto → Normal ----------

    #[test]
    fn high_contrast_transitions_add_and_remove_the_css_once() {
        // Al abrir, sin Contraste alto: se añade.
        assert_eq!(css_transition(false, false), Some(true));
        // Ya cargado y sigue igual: nada (no se añade dos veces).
        assert_eq!(css_transition(true, false), None);
        // Normal → Alto: se quita.
        assert_eq!(css_transition(true, true), Some(false));
        assert_eq!(css_transition(false, true), None);
        // Alto → Normal: vuelve.
        assert_eq!(css_transition(false, false), Some(true));
    }

    // ---------- Silenciar ----------

    #[test]
    fn an_unconfirmed_mute_does_not_say_it_failed() {
        let text = mute_error_text(&ClientError::Unconfirmed { secs: 10 });
        assert!(text.starts_with("No se confirmó"), "{text}");
        assert!(!text.contains("No se pudo"), "{text}");
        let text = mute_error_text(&ClientError::Dbus("ca\u{202E}ído\n2".into()));
        assert!(text.starts_with("No se pudo cambiar el silencio"), "{text}");
        assert!(
            !text.contains('\u{202E}') && !text.contains('\n'),
            "{text:?}"
        );
    }

    #[test]
    fn muted_comes_from_the_wire_state() {
        assert!(is_muted(Some("muted")));
        for s in states() {
            assert_eq!(is_muted(s), s == Some("muted"), "{s:?}");
        }
        assert!(!is_muted(Some("muted ")));
    }

    // ---------- casos compartidos con la isla ----------

    #[test]
    fn provider_line_matches_the_island_cases_without_model() {
        let all = cases("provider_cases.tsv");
        assert!(all.len() >= 10, "{all:?}");
        for (rows, expected) in all {
            let parsed: Option<Vec<(String, String, String)>> = match rows.as_str() {
                "null" => None,
                "[]" => Some(Vec::new()),
                _ => Some(
                    rows.split(';')
                        .map(|r| {
                            let f: Vec<String> = r.split('|').map(unescape).collect();
                            assert_eq!(f.len(), 3, "{r}");
                            // La isla no muestra el modelo: aquí va vacío.
                            (f[0].clone(), String::new(), f[2].clone())
                        })
                        .collect(),
                ),
            };
            let expected = if expected == "\"\"" { "" } else { &expected };
            assert_eq!(provider_line(parsed.as_deref()), expected, "{rows}");
        }
    }

    #[test]
    fn character_layers_match_the_island_poses() {
        let all = cases("pose_cases.tsv");
        assert_eq!(all.len(), 10, "los 9 estados y sin conexión");
        for (state, layers) in &all {
            let state = (state != "-").then_some(state.as_str());
            assert_eq!(character_layers(state).join(" "), *layers, "{state:?}");
        }
        for s in WireState::ALL {
            assert!(
                all.iter().any(|(state, _)| state == s.as_str()),
                "pose_cases.tsv sin {}",
                s.as_str()
            );
        }
    }
}

// ======================================================================================
// MB-17b (RF-06.1, D-64): la vista de Avisos de la ventana, igual que `alertsView` de la isla.
//
// CONTRATO (dayana-ui/src/view/alerts.rs; hoy en `dayana_common::ui_text`, `mod alerts; pub use alerts::*;` en view.rs):
//   pub const ALERT_MAX: usize = 300;                  // como ALERT_MAX de model.js
//   #[derive(Debug, Clone, Copy, PartialEq, Eq)]
//   pub enum AlertLevel { Info, Warn }                 // un nivel desconocido es Info
//   #[derive(Debug, Clone, PartialEq, Eq)]
//   pub struct AlertItem { pub id: u64, pub level: AlertLevel, pub label: String }
//   #[derive(Debug, Clone, PartialEq, Eq)]
//   pub enum AlertsView { Unavailable, Malformed, List(Vec<AlertItem>) }   // (ronda de la G2)
//   impl AlertsView { pub fn items(&self) -> &[AlertItem]; pub fn badge(&self) -> Option<usize>;
//                     pub fn warn(&self) -> bool; }
//   /// `None` = aún sin leer (`Unavailable`). Todo o nada: una fila rara (id 0 o > 2^53-1) o un id
//   /// repetido da `Malformed`. `label` = texto con cada carácter de `is_unsafe_char` cambiado por
//   /// un espacio y recortado a ALERT_MAX con «…» (como `clean`).
//   pub fn alerts_view(alerts: Option<&[(u64, String, String)]>) -> AlertsView;
//   /// «Avisos no disponibles», «Avisos ilegibles» o «Sin avisos».
//   pub fn alerts_empty_text(view: &AlertsView) -> &'static str;
//   /// Nombre accesible del contador: «1 aviso», «N avisos», con « (importante)» si N = 1 y warn
//   /// o « (alguno importante)» si N > 1 y warn; «Avisos ilegibles» si malformed; «Avisos no
//   /// disponibles» sin leer; None si no hay.
//   pub fn alerts_badge_name(view: &AlertsView) -> Option<String>;
//   pub fn dismiss_order(item: &AlertItem) -> u64;     // DismissAlert(id)
//   /// Texto fijo (nunca el del error): Ok(_) -> None; AccessDenied -> «No se pudo quitar el aviso:
//   /// abre la ventana desde la isla»; cualquier otro error -> «No se pudo quitar el aviso».
//   pub fn dismiss_error_text(result: &zbus::Result<bool>) -> Option<&'static str>;
// ======================================================================================

mod mb17b {
    use dayana_ui::{
        ALERT_MAX, AlertItem, AlertLevel, AlertsView, alerts_badge_name, alerts_badge_text,
        alerts_card_text, alerts_empty_text, alerts_view, dismiss_error_text, dismiss_order,
        notes_badge_name, reminder_line,
    };
    use zbus::fdo;

    fn row(id: u64, level: &str, text: &str) -> (u64, String, String) {
        (id, level.to_owned(), text.to_owned())
    }

    fn view(rows: &[(u64, String, String)]) -> dayana_ui::AlertsView {
        alerts_view(Some(rows))
    }

    #[test]
    fn unread_malformed_empty_and_listed_are_four_different_states() {
        // Sin leer (sin demonio, cambiando de demonio o la lectura falló): no es «sin avisos».
        let unread = alerts_view(None);
        assert_eq!(unread, AlertsView::Unavailable);
        assert!(unread.items().is_empty() && unread.badge().is_none() && !unread.warn());
        assert_eq!(alerts_empty_text(&unread), "Avisos no disponibles");
        assert_eq!(
            alerts_badge_name(&unread).as_deref(),
            Some("Avisos no disponibles")
        );
        assert_eq!(
            alerts_badge_text(&unread).as_deref(),
            Some("–"),
            "sin número"
        );
        assert_eq!(alerts_card_text(&unread), "Avisos no disponibles");

        let bad = view(&[row(0, "info", "x")]);
        assert_eq!(bad, AlertsView::Malformed);
        assert!(bad.items().is_empty() && bad.badge().is_none() && !bad.warn());
        assert_eq!(alerts_empty_text(&bad), "Avisos ilegibles");
        assert_eq!(alerts_badge_name(&bad).as_deref(), Some("Avisos ilegibles"));
        assert_eq!(alerts_badge_text(&bad).as_deref(), Some("?"));
        assert_eq!(alerts_card_text(&bad), "Avisos ilegibles");

        let empty = view(&[]);
        assert_eq!(empty, AlertsView::List(Vec::new()));
        assert!(empty.badge().is_none() && !empty.warn());
        assert_eq!(alerts_empty_text(&empty), "Sin avisos");
        assert_eq!(alerts_badge_name(&empty), None);
        assert_eq!(alerts_badge_text(&empty), None, "contador oculto");
        assert_eq!(alerts_card_text(&empty), "Sin avisos");

        let listed = view(&[row(1, "info", "a"), row(2, "warn", "b")]);
        assert!(matches!(&listed, AlertsView::List(items) if items.len() == 2));
        assert_eq!(listed.badge(), Some(2));
        assert!(listed.warn());
        assert_eq!(alerts_badge_text(&listed).as_deref(), Some("2"));
        assert_eq!(
            alerts_card_text(&listed),
            "Avisos sin leer: 2 avisos (alguno importante)"
        );
        assert_eq!(
            alerts_card_text(&view(&[row(5, "info", "a")])),
            "Avisos sin leer: 1 aviso"
        );
    }

    #[test]
    fn note_count_and_next_reminder_texts() {
        assert_eq!(notes_badge_name(0), "0 notas");
        assert_eq!(notes_badge_name(1), "1 nota");
        assert_eq!(notes_badge_name(12), "12 notas");
        assert_eq!(reminder_line(None), "Sin recordatorios pendientes");
        assert_eq!(
            reminder_line(Some(("2099-01-02 09:30", "Comprar pan"))),
            "Próximo recordatorio: 2099-01-02 09:30 · Comprar pan"
        );
        // Controles y bidi fuera, en una línea: un título no reordena ni rompe la tarjeta.
        let dirty = reminder_line(Some((
            "2099-01-02 09:30",
            "a\u{202E}b\nc\u{1B}[31md\u{200B}e",
        )));
        assert!(
            !dirty.chars().any(|c| c.is_control()
                || matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200B}')),
            "{dirty:?}"
        );
        assert!(
            dirty.starts_with("Próximo recordatorio: 2099-01-02 09:30 · a"),
            "{dirty:?}"
        );
        // Más de 80: el título queda en 80 con «…»; 80 justos caben enteros.
        let prefix = "Próximo recordatorio: 2099-01-02 09:30 · ";
        let long = reminder_line(Some(("2099-01-02 09:30", &"t".repeat(200))));
        let title = long.strip_prefix(prefix).expect("prefijo");
        assert_eq!(title.chars().count(), 80);
        assert!(title.ends_with('…'));
        let exact = "t".repeat(80);
        assert_eq!(
            reminder_line(Some(("2099-01-02 09:30", &exact))),
            format!("{prefix}{exact}")
        );
    }

    #[test]
    fn levels_keep_order_and_amber_follows_any_warn() {
        let rows: Vec<_> = (1..=5)
            .map(|i| row(i, if i == 4 { "warn" } else { "info" }, &format!("a{i}")))
            .collect();
        let v = view(&rows);
        assert_eq!(v.badge(), Some(5));
        assert!(v.warn() && v != AlertsView::Malformed);
        let ids: Vec<u64> = v.items().iter().map(|i| i.id).collect();
        assert_eq!(
            ids,
            [1, 2, 3, 4, 5],
            "del más viejo al más nuevo, sin reordenar"
        );
        let levels: Vec<AlertLevel> = v.items().iter().map(|i| i.level).collect();
        assert_eq!(
            levels,
            [
                AlertLevel::Info,
                AlertLevel::Info,
                AlertLevel::Info,
                AlertLevel::Warn,
                AlertLevel::Info
            ]
        );
        let one = view(&[row(7, "info", "Recordatorio: pan")]);
        assert_eq!(one.badge(), Some(1));
        assert!(!one.warn(), "info no es ámbar");
        assert_eq!(one.items()[0].label, "Recordatorio: pan");
    }

    #[test]
    fn an_unknown_or_empty_level_is_info_and_not_amber() {
        for level in ["grave", "", "WARN", "warn "] {
            let v = view(&[row(1, level, "x")]);
            assert_eq!(v.items()[0].level, AlertLevel::Info, "{level:?}");
            assert!(!v.warn(), "{level:?}");
        }
    }

    #[test]
    fn long_text_is_cut_to_300_with_an_ellipsis_and_300_fit_whole() {
        assert_eq!(ALERT_MAX, 300);
        let long = view(&[row(1, "warn", &"á".repeat(400))]).items()[0]
            .label
            .clone();
        assert_eq!(long.chars().count(), 300);
        assert!(long.ends_with('…'));
        assert_eq!(long.chars().filter(|c| *c == 'á').count(), 299);
        let exact = "a".repeat(300);
        assert_eq!(view(&[row(1, "info", &exact)]).items()[0].label, exact);
        let two_hundred = "b".repeat(200);
        assert_eq!(
            view(&[row(1, "info", &two_hundred)]).items()[0].label,
            two_hundred
        );
        // Un texto enorme no se recorre entero y también queda en 300.
        let huge = view(&[row(1, "info", &"z".repeat(100_000))]).items()[0]
            .label
            .clone();
        assert_eq!(huge.chars().count(), 300);
    }

    #[test]
    fn text_is_sanitised_each_unsafe_char_becomes_a_space() {
        let v = view(&[row(1, "info", "a\u{202E}b\nc")]);
        assert_eq!(v.items()[0].label, "a b c");
        for bad in [
            "\u{200B}",
            "\u{00A0}",
            "\u{3000}",
            "\u{FE0F}",
            "\u{E0041}",
            "\t",
            "\r",
        ] {
            let label = view(&[row(1, "info", &format!("x{bad}y"))]).items()[0]
                .label
                .clone();
            assert_eq!(label, "x y", "{bad:?}");
        }
        // El marcado de Pango no se interpreta aquí: el texto va tal cual (la etiqueta no usa markup).
        assert_eq!(
            view(&[row(1, "info", "<b>hola</b> & 🙂")]).items()[0].label,
            "<b>hola</b> & 🙂"
        );
    }

    #[test]
    fn one_odd_row_or_a_repeated_id_empties_the_whole_list() {
        type Row = (u64, String, String);
        let cases: Vec<(&str, Vec<Row>)> = vec![
            ("id 0", vec![row(0, "info", "x")]),
            ("id 2^53", vec![row(1 << 53, "info", "x")]),
            ("u64::MAX", vec![row(u64::MAX, "info", "x")]),
            (
                "buena y mala",
                vec![row(1, "info", "x"), row(0, "info", "y")],
            ),
            (
                "id repetido",
                vec![row(3, "info", "x"), row(3, "warn", "y")],
            ),
            (
                "repetido no contiguo",
                vec![
                    row(3, "info", "x"),
                    row(4, "info", "z"),
                    row(3, "info", "y"),
                ],
            ),
        ];
        for (name, rows) in cases {
            let v = view(&rows);
            assert_eq!(v, AlertsView::Malformed, "{name}");
            assert_eq!(alerts_empty_text(&v), "Avisos ilegibles", "{name}");
            assert_eq!(
                alerts_badge_name(&v).as_deref(),
                Some("Avisos ilegibles"),
                "{name}"
            );
        }
        // El mayor id seguro vale.
        let ok = view(&[row((1 << 53) - 1, "info", "x")]);
        assert_eq!(ok.badge(), Some(1));
    }

    #[test]
    fn the_badge_name_says_the_count_and_the_amber_in_words() {
        let n = |rows: &[(u64, String, String)]| alerts_badge_name(&view(rows)).expect("nombre");
        assert_eq!(n(&[row(1, "info", "a")]), "1 aviso");
        assert_eq!(n(&[row(1, "warn", "a")]), "1 aviso (importante)");
        assert_eq!(n(&[row(1, "info", "a"), row(2, "info", "b")]), "2 avisos");
        assert_eq!(
            n(&[row(1, "info", "a"), row(2, "warn", "b")]),
            "2 avisos (alguno importante)"
        );
    }

    #[test]
    fn entendido_orders_dismiss_with_the_id_of_its_own_row() {
        let v = view(&[
            row(11, "info", "a"),
            row(22, "warn", "b"),
            row(33, "info", "a"),
        ]);
        let orders: Vec<u64> = v.items().iter().map(dismiss_order).collect();
        assert_eq!(
            orders,
            [11, 22, 33],
            "un texto repetido no mezcla las filas"
        );
        let lone = AlertItem {
            id: 9,
            level: AlertLevel::Warn,
            label: String::new(),
        };
        assert_eq!(dismiss_order(&lone), 9);
    }

    #[test]
    fn dismiss_errors_use_fixed_text_and_never_echo_the_error() {
        assert_eq!(dismiss_error_text(&Ok(true)), None);
        // Un id que ya no existe no es un fallo: la lista se relee y el aviso ya no está.
        assert_eq!(dismiss_error_text(&Ok(false)), None);
        let denied = zbus::Error::FDO(Box::new(fdo::Error::AccessDenied("clave-secreta".into())));
        assert_eq!(
            dismiss_error_text(&Err(denied)),
            Some("No se pudo quitar el aviso: abre la ventana desde la isla")
        );
        for e in [
            zbus::Error::FDO(Box::new(fdo::Error::NoReply("clave-secreta".into()))),
            zbus::Error::FDO(Box::new(fdo::Error::Failed("clave-secreta".into()))),
            zbus::Error::Failure("clave-secreta".into()),
        ] {
            assert_eq!(
                dismiss_error_text(&Err(e)),
                Some("No se pudo quitar el aviso")
            );
        }
    }

    // ---------- casos compartidos con la isla (alertsView de model.js) ----------

    #[test]
    fn alerts_view_matches_the_island_cases() {
        use super::mb17a_g2::{cases, unescape};
        let all = cases("alerts_cases.tsv");
        assert_eq!(all.len(), 20, "los mismos casos que exige model.test.js");
        for (rows, expected) in all {
            let parsed: Option<Vec<(u64, String, String)>> = match rows.as_str() {
                "null" => None,
                "[]" => Some(Vec::new()),
                _ => Some(
                    rows.split(';')
                        .map(|r| {
                            let f: Vec<String> = r.split('|').map(unescape).collect();
                            assert_eq!(f.len(), 3, "{r}");
                            let id = f[0].parse().unwrap_or_else(|e| panic!("{r}: {e}"));
                            (id, f[1].clone(), f[2].clone())
                        })
                        .collect(),
                ),
            };
            let v = alerts_view(parsed.as_deref());
            let expected = unescape(&expected);
            match expected.as_str() {
                "sin leer" => assert_eq!(v, AlertsView::Unavailable, "{rows}"),
                "ilegible" => assert_eq!(v, AlertsView::Malformed, "{rows}"),
                "vacío" => assert_eq!(v, AlertsView::List(Vec::new()), "{rows}"),
                _ => {
                    let shown: Vec<String> = v
                        .items()
                        .iter()
                        .map(|i| {
                            let level = match i.level {
                                AlertLevel::Info => "info",
                                AlertLevel::Warn => "warn",
                            };
                            format!("{}|{level}|{}", i.id, i.label)
                        })
                        .collect();
                    assert_eq!(shown.join(";"), expected, "{rows}");
                    assert!(matches!(v, AlertsView::List(_)), "{rows}");
                    assert_eq!(v.badge(), Some(v.items().len()), "{rows}");
                    assert_eq!(v.warn(), expected.contains("|warn|"), "{rows}");
                }
            }
        }
    }
}

/// MB-16 (RF-06.8, ADR-46): los nombres de `Mood(s)` del cable son exactamente las claves de `MOODS`
/// en `model.js`; si cambia un lado sin el otro, la isla ignoraría la emoción.
#[test]
fn the_island_moods_are_exactly_the_wire_moods() {
    use dayana_common::dbus_api::WireMood;
    const MODEL_JS: &str = include_str!("../../../extension/dayana@andresdvst.github.io/model.js");
    let wire: Vec<&str> = WireMood::ALL.iter().map(|m| m.as_str()).collect();
    assert_eq!(wire, ["happy", "celebrate", "wink"]);
    let start = MODEL_JS.find("const MOODS = {").expect("tabla MOODS");
    let body = &MODEL_JS[start + "const MOODS = {".len()..];
    // Las claves de primer nivel: las líneas con 4 espacios de sangría que abren `nombre: {`.
    let end = body.find("\n};").expect("fin de MOODS");
    let keys: Vec<&str> = body[..end]
        .lines()
        .filter(|l| l.starts_with("    ") && !l.starts_with("     "))
        .filter_map(|l| l.trim().split_once(':').map(|(k, _)| k))
        .collect();
    assert_eq!(keys, wire);
}

// ---------- MB-17c (RF-06.1, RF-05.4, ADR-47 §1, §4 y §6): Conversación del boceto ----------
//
// CONTRATO (funciones puras de `dayana-ui/src/view/conversation.rs` (parte hoy en `dayana_common::ui_text`), re-exportadas por `dayana_ui`):
//   meeting_text(m: Option<&NextMeeting>, hhmm: &str) -> Option<String>
//       `hhmm` ya viene formateado en hora local (la prueba no depende de la zona). `None` como
//       entrada = la propiedad no existe (UnknownProperty, sin MB-17d) -> `None` = tarjeta oculta.
//   voice_hint_visible(heard: Option<WireState>, meet: Option<MeetWire>, kind: Option<CardKind>,
//                      voice_ok: bool) -> bool
//   VOICE_HINT: &str
//   bubble_side(role: ShownRole) -> BubbleSide          // enum { Start, End }; Historial usa la misma
// style.css declara en `:root`: --dayana-approve-bg/-fg y --dayana-user-bubble-bg/-fg (`#RRGGBB`),
// y `button.dayana-approve` y `.dayana-bubble-user` pintan su fondo y su texto solo con ellas.
// dayana-common: el proxy gana `fn meet(&self) -> zbus::Result<(String, i64, u32)>` (propiedad).
// La lógica de Aprobar (approval_card, approve_enabled, detail_cut_height, RUN_DELAY...) NO cambia: sus pruebas de arriba.
mod mb17c {
    use dayana_common::db::ShownRole;
    use dayana_common::dbus_api::{MeetWire, Meeting, NextMeeting, WireState};
    use dayana_ui::{
        BubbleSide, CardKind, VOICE_HINT, bubble_side, meeting_text, voice_hint_visible,
    };

    const STYLE_CSS: &str = include_str!("../src/window/style.css");

    // El contraste WCAG 2.x del CSS solo lo miden estas pruebas.
    /// El contraste WCAG 2.x entre dos colores `#RRGGBB`; `None` si alguno no tiene esa forma.
    fn contrast_ratio(fg: &str, bg: &str) -> Option<f64> {
        let (a, b) = (luminance(fg)?, luminance(bg)?);
        Some((a.max(b) + 0.05) / (a.min(b) + 0.05))
    }

    /// La luminancia relativa de `#RRGGBB`.
    fn luminance(color: &str) -> Option<f64> {
        let hex = color.strip_prefix('#')?;
        // `from_str_radix` aceptaría un `+` delante: se mira cada carácter.
        if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let channel = |i: usize| {
            let c = f64::from(u8::from_str_radix(&hex[i..i + 2], 16).ok()?) / 255.0;
            Some(if c <= 0.039_28 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            })
        };
        Some(0.2126 * channel(0)? + 0.7152 * channel(2)? + 0.0722 * channel(4)?)
    }

    #[test]
    fn meeting_text_has_the_five_texts_of_the_design() {
        let at = NextMeeting::At(Meeting::new(1_700_000_000, "Reunión de equipo"));
        for (m, want) in [
            (&at, "12:15 · Reunión de equipo"),
            (&NextMeeting::NoneToday, "Nada más hoy"),
            (&NextMeeting::Off, "Calendar está apagado en Ajustes"),
            (
                &NextMeeting::Disconnected,
                "Conecta Google Calendar en Ajustes",
            ),
            (&NextMeeting::Unknown, "No pude leer Calendar"),
        ] {
            assert_eq!(meeting_text(Some(m), "12:15").as_deref(), Some(want));
        }
    }

    #[test]
    fn a_missing_property_hides_the_meeting_card() {
        assert_eq!(meeting_text(None, "12:15"), None);
    }

    #[test]
    fn a_title_with_markup_is_shown_as_is() {
        let m = NextMeeting::At(Meeting::new(0, "<b>Plan</b> & más"));
        assert_eq!(
            meeting_text(Some(&m), "09:00").as_deref(),
            Some("09:00 · <b>Plan</b> & más")
        );
    }

    #[test]
    fn the_voice_hint_text_is_honest() {
        assert_eq!(
            VOICE_HINT,
            "Si Dayana te lo pregunta en voz alta, también vale «sí» / «no»"
        );
    }

    #[test]
    fn the_voice_hint_only_shows_when_the_voice_listens() {
        use WireState::*;
        let (off, normal) = (Some(MeetWire::Off), Some(CardKind::Normal));
        for s in [Idle, Listening, Thinking, Approval, Speaking] {
            assert!(voice_hint_visible(Some(s), off, normal, true), "{s:?} oye");
            for meet in [MeetWire::Recording, MeetWire::Finishing, MeetWire::Unknown] {
                assert!(
                    !voice_hint_visible(Some(s), Some(meet), normal, true),
                    "{s:?} {meet:?}"
                );
            }
            assert!(
                !voice_hint_visible(Some(s), None, normal, true),
                "{s:?} Meet sin leer"
            );
            assert!(
                !voice_hint_visible(Some(s), off, Some(CardKind::Sudo), true),
                "{s:?} en sudo"
            );
            assert!(
                !voice_hint_visible(Some(s), off, None, true),
                "{s:?} sin tarjeta"
            );
        }
        for s in [Muted, PausedLocked, Deaf, VoiceOff] {
            assert!(
                !voice_hint_visible(Some(s), off, normal, true),
                "{s:?} no oye"
            );
        }
        assert!(
            !voice_hint_visible(None, off, normal, true),
            "estado desconocido"
        );
        assert!(
            !voice_hint_visible(Some(Idle), off, normal, false),
            "no apta para voz (un correo)"
        );
        assert!(
            !voice_hint_visible(Some(Approval), off, normal, false),
            "no apta para voz (un correo)"
        );
    }

    #[test]
    fn contrast_ratio_known_values() {
        let r = |a, b| contrast_ratio(a, b).expect("colores válidos");
        assert!((r("#000000", "#FFFFFF") - 21.0).abs() < 1e-6);
        assert!((r("#FFFFFF", "#000000") - 21.0).abs() < 1e-6);
        assert!((r("#A78BFA", "#a78bfa") - 1.0).abs() < 1e-9);
    }

    #[test]
    fn contrast_ratio_rejects_unreadable_colors() {
        for bad in [
            "",
            "#FFF",
            "FFFFFF",
            "#GGGGGG",
            "#FFFFFFF",
            "#FFFFFF ",
            "rgb(0,0,0)",
        ] {
            assert_eq!(contrast_ratio(bad, "#000000"), None, "{bad:?}");
            assert_eq!(contrast_ratio("#000000", bad), None, "{bad:?}");
        }
    }

    /// El valor `#RRGGBB` de `--name:` dentro de `:root` en style.css.
    #[allow(clippy::expect_used)] // en pruebas, un style.css sin la variable es un error del test
    fn css_var(name: &str) -> String {
        let root = &STYLE_CSS[STYLE_CSS.find(":root").expect(":root")..];
        let root = &root[..root.find('}').expect("cierra :root")];
        let at = root
            .find(&format!("{name}:"))
            .unwrap_or_else(|| panic!("style.css no declara {name} en :root"));
        let rest = &root[at + name.len() + 1..];
        rest[..rest.find(';').expect("`;`")].trim().to_owned()
    }

    #[test]
    fn approve_text_has_7_to_1_contrast_in_the_real_css() {
        let r = contrast_ratio(
            &css_var("--dayana-approve-fg"),
            &css_var("--dayana-approve-bg"),
        );
        assert!(r.expect("colores legibles") >= 7.0, "{r:?}");
    }

    #[test]
    fn user_bubble_text_has_4_5_to_1_contrast_in_the_real_css() {
        let r = contrast_ratio(
            &css_var("--dayana-user-bubble-fg"),
            &css_var("--dayana-user-bubble-bg"),
        );
        assert!(r.expect("colores legibles") >= 4.5, "{r:?}");
    }

    /// Las declaraciones `propiedad: valor` de los bloques que tienen `selector` en su lista
    /// (sin comentarios). Falla si no hay ninguno: la prueba no puede pasar en vacío.
    #[allow(clippy::expect_used)] // en pruebas, un style.css sin la regla es un error del test
    fn css_rules(selector: &str) -> Vec<(String, String)> {
        let mut css = String::new();
        let mut rest = STYLE_CSS;
        while let Some(at) = rest.find("/*") {
            css.push_str(&rest[..at]);
            let end = rest[at..].find("*/").expect("cierra el comentario");
            rest = &rest[at + end + 2..];
        }
        css.push_str(rest);
        let mut found = Vec::new();
        let mut blocks = css.as_str();
        while let Some(open) = blocks.find('{') {
            let close = open + blocks[open..].find('}').expect("cierra el bloque");
            // Tras el `}` de un bloque anidado (`@keyframes`) queda otro `}` antes del selector.
            let list = blocks[..open].rsplit('}').next().unwrap_or_default();
            if list.split(',').any(|s| s.trim() == selector) {
                found.extend(blocks[open + 1..close].split(';').filter_map(|d| {
                    let (k, v) = d.split_once(':')?;
                    Some((k.trim().to_owned(), v.trim().to_owned()))
                }));
            }
            blocks = &blocks[close + 1..];
        }
        assert!(!found.is_empty(), "style.css no tiene la regla {selector}");
        found
    }

    /// Lo que se mide arriba es lo que se pinta: fondo y texto, solo con las variables medidas.
    #[test]
    fn approve_and_user_bubble_paint_with_the_measured_variables() {
        for (selector, bg, fg) in [
            (
                "button.dayana-approve",
                "--dayana-approve-bg",
                "--dayana-approve-fg",
            ),
            (
                ".dayana-bubble-user",
                "--dayana-user-bubble-bg",
                "--dayana-user-bubble-fg",
            ),
        ] {
            let rules = css_rules(selector);
            for (prop, var) in [("background-color", bg), ("color", fg)] {
                let values: Vec<&str> = rules
                    .iter()
                    .filter(|(k, _)| k == prop)
                    .map(|(_, v)| v.as_str())
                    .collect();
                assert_eq!(values, [format!("var({var})")], "{selector} {prop}");
            }
            // Un `background` corto pisaría el fondo medido.
            assert!(
                rules.iter().all(|(k, _)| k != "background"),
                "{selector} declara `background`"
            );
        }
    }

    #[test]
    fn user_bubbles_go_to_the_end_and_dayanas_to_the_start() {
        assert_eq!(bubble_side(ShownRole::User), BubbleSide::End);
        assert_eq!(bubble_side(ShownRole::Assistant), BubbleSide::Start);
    }
}

// ======================================================================================
// MB-15, ronda de la G2 (RF-05.4, ADR-47 §6): la pista de voz de la ventana con los mismos casos que
// la isla (`voiceHint` y `heardState` de model.js, tests/a11y.test.js).
// ======================================================================================

mod mb15 {
    use super::mb17a_g2::cases;
    use dayana_common::dbus_api::{MeetWire, WireState};
    use dayana_ui::{CardKind, heard_state, voice_hint_visible};

    /// «-» es `None`; lo que no es un estado conocido, también.
    fn state(s: &str) -> Option<WireState> {
        (s != "-").then(|| WireState::parse(s)).flatten()
    }

    /// Las columnas de una línea: `cases` parte solo por el primer tabulador.
    fn columns(a: String, rest: String) -> Vec<String> {
        std::iter::once(a)
            .chain(rest.split('\t').map(str::to_owned))
            .collect()
    }

    #[test]
    fn voice_hint_matches_the_island_cases() {
        let all: Vec<Vec<String>> = cases("voice_hint_cases.tsv")
            .into_iter()
            .map(|(a, b)| columns(a, b))
            .collect();
        assert!(all.len() >= 30, "{}", all.len());
        for c in &all {
            assert_eq!(c.len(), 5, "{c:?}");
            let meet = (c[1] != "-").then(|| MeetWire::parse(&c[1]));
            let kind = match c[2].as_str() {
                "-" => None,
                "normal" => Some(CardKind::Normal),
                "sudo" => Some(CardKind::Sudo),
                _ => Some(CardKind::Unknown),
            };
            assert_eq!(
                voice_hint_visible(state(&c[0]), meet, kind, c[3] == "1"),
                c[4] == "1",
                "{c:?}"
            );
        }
        for s in WireState::ALL
            .iter()
            .map(|s| s.as_str())
            .chain(["__proto__", "constructor"])
        {
            assert!(
                all.iter().any(|c| c[0] == s),
                "voice_hint_cases.tsv sin {s}"
            );
        }
    }

    #[test]
    fn heard_state_matches_the_island_cases() {
        let all: Vec<Vec<String>> = cases("heard_state_cases.tsv")
            .into_iter()
            .map(|(a, b)| columns(a, b))
            .collect();
        for c in &all {
            assert_eq!(c.len(), 3, "{c:?}");
            let raw = (c[1] != "-").then_some(c[1].as_str());
            assert_eq!(heard_state(state(&c[0]), raw), state(&c[2]), "{c:?}");
        }
        for s in WireState::ALL
            .iter()
            .map(|s| s.as_str())
            .chain(["__proto__", "constructor"])
        {
            assert!(
                all.iter().any(|c| c[1] == s),
                "heard_state_cases.tsv sin {s}"
            );
        }
    }
}

#[test]
fn scroll_hint_text_mentions_approve() {
    assert_eq!(
        SCROLL_HINT,
        "Hay más abajo: baja hasta el final para poder aprobar"
    );
}

#[test]
fn detail_cut_height_cuts_the_next_line_in_half() {
    let h = detail_cut_height(20, 8);
    assert_eq!(h, 8 + DETAIL_LINES * 20 + 10);
    // Ni en el borde de una línea ni en el siguiente.
    assert_ne!((h - 8) % 20, 0);
}

/// AR-10c: el estado bajo «Dayana» y el contador de Notas de la barra lateral.
mod ar10c {
    use dayana_ui::{notes_badge_text, sidebar_state_label, state_view};

    #[test]
    fn sidebar_state_idle_is_escuchando() {
        assert_eq!(sidebar_state_label("idle"), "Escuchando");
    }

    #[test]
    fn sidebar_state_others_match_state_view() {
        for s in [
            "listening",
            "thinking",
            "approval",
            "speaking",
            "muted",
            "paused_locked",
            "deaf",
            "voice_off",
            "raro",
        ] {
            assert_eq!(sidebar_state_label(s), state_view(s).label, "{s}");
        }
    }

    #[test]
    fn notes_badge_hidden_at_zero() {
        assert_eq!(notes_badge_text(0), None);
    }

    #[test]
    fn notes_badge_shows_count() {
        assert_eq!(notes_badge_text(3).as_deref(), Some("3"));
    }
}
