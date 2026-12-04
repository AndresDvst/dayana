//! F1-U10: partes puras del cliente de terminal (RF-08.4, RNF-04). Sin D-Bus real.
#![cfg(target_os = "linux")]

use std::path::{Path, PathBuf};

use dayana_common::dbus_api::{ApprovalWire, KIND_NORMAL, KIND_SUDO};
use dayana_ui::{
    ClientError, Command, Signal, Step, UNKNOWN_KIND_NOTICE, exit_code, expected_daemon, next_step,
    outcome_text, owner_is_dayana, parse_args, pick_reply, reply_to, strip_controls, usage,
};

fn parse(args: &[&str]) -> Result<Command, ClientError> {
    parse_args(args.iter().map(|s| s.to_string()))
}

fn send(text: &str, new_session: bool) -> Command {
    Command::Send {
        text: text.into(),
        new_session,
    }
}

#[test]
fn parses_plain_send() {
    assert_eq!(parse(&["--send", "hola"]), Ok(send("hola", false)));
}

#[test]
fn parses_send_new_with_spaces() {
    assert_eq!(
        parse(&["--send", "--new", "hola mundo"]),
        Ok(send("hola mundo", true))
    );
}

#[test]
fn text_may_start_with_a_dash() {
    assert_eq!(parse(&["--send", "-x"]), Ok(send("-x", false)));
}

#[test]
fn bad_usage_is_rejected() {
    for args in [
        &["--send"][..],
        &["--send", "   "],
        &["--foo"],
        &["--send", "--new"],
        &["--send", "a", "b"],
        &["--send", "--new", "  "],
    ] {
        assert_eq!(parse(args), Err(ClientError::Usage), "{args:?}");
    }
}

#[test]
fn no_arguments_open_the_window() {
    assert_eq!(parse(&[]), Ok(Command::Window));
}

#[test]
fn usage_mentions_the_options() {
    assert!(usage().contains("--send"));
    assert!(usage().contains("--new"));
    assert!(
        usage().contains("ventana"),
        "sin argumentos abre la ventana"
    );
}

#[test]
fn expected_daemon_is_the_sibling_binary() {
    assert_eq!(
        expected_daemon(Path::new("/a/b/dayana-ui")),
        Some(PathBuf::from("/a/b/dayana"))
    );
}

#[test]
fn owner_with_same_uid_and_exe_is_accepted() {
    let exe = Path::new("/a/b/dayana");
    assert_eq!(owner_is_dayana(Some(1000), 1000, exe, exe), Ok(()));
}

#[test]
fn owner_with_other_uid_none_uid_or_other_exe_is_an_impostor() {
    let exe = Path::new("/a/b/dayana");
    let other = Path::new("/tmp/evil");
    assert_eq!(
        owner_is_dayana(Some(1001), 1000, exe, exe),
        Err(ClientError::Impostor)
    );
    // Sin uid no se puede verificar: se rechaza, con un motivo distinto.
    assert_eq!(
        owner_is_dayana(None, 1000, exe, exe),
        Err(ClientError::IncompleteCredentials)
    );
    assert_eq!(
        owner_is_dayana(Some(1000), 1000, other, exe),
        Err(ClientError::Impostor)
    );
}

fn msg(sender: &str, session: u64, role: &str, text: &str) -> Signal {
    Signal {
        sender: sender.into(),
        session,
        role: role.into(),
        text: text.into(),
    }
}

#[test]
fn pick_reply_takes_the_assistant_message_of_owner_and_session() {
    let msgs = [
        msg(":1.5", 7, "user", "pregunta"),
        msg(":1.9", 7, "assistant", "del impostor"),
        msg(":1.5", 8, "assistant", "otra sesión"),
        msg(":1.5", 7, "assistant", "respuesta"),
        msg(":1.5", 7, "assistant", "segunda"),
    ];
    assert_eq!(pick_reply(&msgs, ":1.5", 7), Some("respuesta"));
}

#[test]
fn pick_reply_without_match_is_none() {
    let msgs = [
        msg(":1.5", 7, "user", "x"),
        msg(":1.9", 7, "assistant", "y"),
    ];
    assert_eq!(pick_reply(&msgs, ":1.5", 7), None);
    assert_eq!(pick_reply(&[], ":1.5", 7), None);
}

#[test]
fn exit_codes() {
    assert_eq!(exit_code(&ClientError::Usage), 2);
    for e in [
        ClientError::NotRunning,
        ClientError::Impostor,
        ClientError::IncompleteCredentials,
        ClientError::Dbus("x".into()),
        ClientError::NoReply,
        ClientError::Unconfirmed { secs: 10 },
    ] {
        assert_eq!(exit_code(&e), 1, "{e:?}");
    }
}

#[test]
fn reply_to_takes_the_answer_after_our_own_question() {
    let msgs = [
        msg(":1.5", 7, "user", "otra"),
        msg(":1.5", 7, "assistant", "de otro cliente"),
        msg(":1.9", 7, "user", "hola"),
        msg(":1.5", 7, "user", "hola"),
        msg(":1.5", 7, "assistant", "mía"),
        msg(":1.5", 7, "user", "después"),
        msg(":1.5", 7, "assistant", "de otro, más tarde"),
    ];
    assert_eq!(reply_to(&msgs, ":1.5", 7, "hola"), Some("mía"));
}

#[test]
fn reply_to_with_the_same_text_twice_takes_the_last_answer() {
    let msgs = [
        msg(":1.5", 7, "user", "hola"),
        msg(":1.5", 7, "assistant", "primera"),
        msg(":1.5", 7, "user", "hola"),
        msg(":1.5", 7, "assistant", "última"),
    ];
    assert_eq!(reply_to(&msgs, ":1.5", 7, "hola"), Some("última"));
}

#[test]
fn reply_to_without_our_user_signal_or_with_empty_answer_is_none() {
    // Sin nuestra señal de usuario no se adivina: la del asistente puede ser de otro cliente.
    let foreign = [
        msg(":1.5", 7, "user", "otra"),
        msg(":1.5", 7, "assistant", "de otro cliente"),
    ];
    assert_eq!(reply_to(&foreign, ":1.5", 7, "hola"), None);
    assert_eq!(reply_to(&foreign[1..], ":1.5", 7, "hola"), None);
    assert_eq!(reply_to(&[], ":1.5", 7, "hola"), None);
    let empty = [
        msg(":1.5", 7, "user", "hola"),
        msg(":1.5", 7, "assistant", "  "),
    ];
    assert_eq!(reply_to(&empty, ":1.5", 7, "hola"), None);
}

#[test]
fn strip_controls_removes_c0_del_and_c1_but_keeps_newline_tab_and_text() {
    let raw = "\x1b]52;c;ZXZpbA==\x07hola\x1b[31m rojo\u{9b}2J\r\n\tfin\x7f\u{0}ñ€";
    assert_eq!(
        strip_controls(raw),
        "]52;c;ZXZpbA==hola[31m rojo2J\n\tfinñ€"
    );
    assert_eq!(strip_controls("sin cambios\n"), "sin cambios\n");
}

#[test]
fn strip_controls_removes_bidi_marks_and_line_separators() {
    let raw = "a\u{202E}b\u{2066}c\u{2069}d\u{200E}e\u{200F}f\u{061C}g\u{2028}h\u{2029}i\u{202A}j";
    assert_eq!(strip_controls(raw), "abcdefghij");
    // El ZWJ de los emojis no es una marca bidi.
    assert_eq!(strip_controls("👩\u{200D}💻"), "👩\u{200D}💻");
}

// ---- aprobaciones en --send (F4-U09, RF-05.4, P-26): `--send` ya no aprueba nada ----
//
// Antes preguntaba «¿Apruebas? [s/N]» en la TTY; eso era el "gesto humano" que R-22 demostró que un
// pty falsifica. Ahora solo avisa y sigue esperando: aprueban la isla, la ventana o la voz.

fn pending(id: u64, kind: &str) -> ApprovalWire {
    ApprovalWire {
        id,
        kind: kind.to_owned(),
        title: "Ejecutar\u{1b}[2J un comando".to_owned(),
        detail: "Comando: ls".to_owned(),
        expires_at: 1_800_000_000,
        voice_ok: true,
    }
}

const NORMAL_NOTICE: &str =
    "Apruébalo en la isla, en la ventana o di «sí» / «no» si la voz está activa";
const SUDO_NOTICE: &str = "Revisa la ventana de administrador";
/// Dos minutos antes de que caduque `pending`.
const NOW: i64 = 1_800_000_000 - 120;

#[test]
fn next_step_ignores_no_pending_and_the_one_already_handled() {
    assert_eq!(next_step(&ApprovalWire::default(), 0, NOW), Step::Ignore);
    assert_eq!(next_step(&pending(0, KIND_NORMAL), 3, NOW), Step::Ignore);
    // La misma pendiente otra vez no se avisa dos veces.
    for kind in [KIND_NORMAL, KIND_SUDO, "raro"] {
        assert_eq!(next_step(&pending(3, kind), 3, NOW), Step::Ignore, "{kind}");
    }
}

#[test]
fn a_new_normal_approval_only_tells_where_to_approve_it() {
    assert_eq!(
        next_step(&pending(4, KIND_NORMAL), 3, NOW),
        Step::Notice(format!("{NORMAL_NOTICE} (caduca en 2 min)"))
    );
}

#[test]
fn the_notice_says_how_long_is_left_before_it_expires() {
    let at = |now: i64| match next_step(&pending(4, KIND_NORMAL), 0, now) {
        Step::Notice(text) => text,
        Step::Ignore => panic!("debía avisar"),
    };
    let exp = 1_800_000_000;
    assert!(
        at(exp - 61).ends_with("(caduca en 2 min)"),
        "{}",
        at(exp - 61)
    );
    assert!(
        at(exp - 60).ends_with("(caduca en 1 min)"),
        "{}",
        at(exp - 60)
    );
    assert!(
        at(exp - 40).ends_with("(caduca en 40 s)"),
        "{}",
        at(exp - 40)
    );
    // Ya caducada (o con el reloj adelantado): no da una cuenta negativa.
    for now in [exp, exp + 5] {
        assert!(at(now).ends_with("(caduca ya)"), "{}", at(now));
    }
}

#[test]
fn a_sudo_approval_only_points_at_the_admin_window() {
    assert_eq!(
        next_step(&pending(4, KIND_SUDO), 0, NOW),
        Step::Notice(format!("{SUDO_NOTICE} (caduca en 2 min)"))
    );
}

#[test]
fn an_unknown_or_empty_kind_gets_a_generic_notice_and_is_never_answered() {
    for kind in ["", "Normal", "root", "normal ", "\u{0}"] {
        let Step::Notice(text) = next_step(&pending(4, kind), 0, NOW) else {
            panic!("{kind:?}: un tipo desconocido solo avisa, sin responder");
        };
        assert_eq!(
            text,
            "Tipo de aprobación desconocido: no se puede responder; caducará sola"
        );
        assert_eq!(text, UNKNOWN_KIND_NOTICE);
        assert!(!text.trim().is_empty(), "{kind:?}");
        assert_ne!(text, NORMAL_NOTICE, "{kind:?}");
        assert_ne!(text, SUDO_NOTICE, "{kind:?}");
        // Nada del tipo ni del título (que viene de fuera) llega a la terminal.
        assert!(!text.chars().any(char::is_control), "{text:?}");
        assert!(!text.contains("Ejecutar"), "{text:?}");
    }
}

#[test]
fn the_notice_never_carries_terminal_control_characters() {
    for kind in [KIND_NORMAL, KIND_SUDO] {
        let Step::Notice(text) = next_step(&pending(4, kind), 0, NOW) else {
            panic!("{kind}");
        };
        assert!(!text.contains('\u{1b}'), "{text:?}");
    }
}

/// PT de la G2 de F4-U09: `--send` no aprueba ni rechaza; si vuelve una llamada, esto falla.
#[test]
fn the_terminal_client_never_calls_approve_or_reject() {
    let main = include_str!("../src/main.rs");
    for call in [".approve(", ".reject(", "respond("] {
        assert!(!main.contains(call), "main.rs no debe contener {call}");
    }
}

/// `Step` ya no puede pedir una respuesta: este `match` sin `_ =>` no compila si vuelve `Ask` o
/// `Reject`, y exige decidir cualquier variante nueva.
#[test]
fn step_only_has_ignore_and_notice() {
    let describe = |s: Step| match s {
        Step::Ignore => "ignore",
        Step::Notice(_) => "notice",
    };
    assert_eq!(describe(Step::Ignore), "ignore");
    assert_eq!(describe(Step::Notice(String::new())), "notice");
}

#[test]
fn outcome_text_is_silent_only_when_the_answer_resolved_it() {
    assert_eq!(outcome_text(&Ok(true)), None);
    assert_eq!(
        outcome_text(&Ok(false)).as_deref(),
        Some("tu respuesta no se aplicó (caducó, ya tenía respuesta o no te tocaba)")
    );
    let lost = outcome_text(&Err(ClientError::Dbus("bus caído".into()))).expect("aviso");
    assert!(lost.contains("no llegó"), "{lost}");
    assert!(lost.contains("bus caído"), "{lost}");
    assert!(
        lost.contains("el turno puede seguir en el demonio"),
        "{lost}"
    );
}
