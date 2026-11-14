//! F1-U10: partes puras del cliente de terminal (RF-08.4, RNF-04). Sin D-Bus real.

use std::io::{Read, Write};
use std::os::fd::AsFd;
use std::path::{Path, PathBuf};

use dayana_common::dbus_api::{ApprovalWire, KIND_NORMAL, KIND_SUDO};
use dayana_ui::{
    ApprovalPlan, ClientError, Command, Signal, Step, approves, exit_code, expected_daemon,
    next_step, outcome_text, owner_is_dayana, parse_args, pick_reply, plan_for, prompt_text,
    read_line_unbuffered, reply_to, strip_controls, usage,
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

// ---- aprobaciones en --send (F2-U05a, RF-05.4) ----

#[test]
fn approves_accepts_only_s_si_and_si_with_accent_in_any_case() {
    for yes in [
        "s", "S", "si", "SI", "Si", "sí", "SÍ", " s ", "\tsí\n", "si\r\n",
    ] {
        assert!(approves(yes), "{yes:?} debía aprobar");
    }
}

#[test]
fn approves_rejects_everything_else() {
    for no in [
        "",
        " ",
        "\n",
        "n",
        "N",
        "no",
        "y",
        "yes",
        "sí.",
        "sii",
        "s s",
        "ss",
        "claro",
        "1",
        "ok",
        "s\u{0}",
        "\u{1b}[As",
    ] {
        assert!(!approves(no), "{no:?} no debía aprobar");
    }
}

#[test]
fn a_normal_approval_asks_only_on_a_tty() {
    assert_eq!(plan_for("normal", true), ApprovalPlan::Ask);
    assert_eq!(plan_for("normal", false), ApprovalPlan::Reject);
}

#[test]
fn a_sudo_approval_is_never_asked_in_the_terminal() {
    for tty in [true, false] {
        assert_eq!(
            plan_for("sudo", tty),
            ApprovalPlan::WaitForSudoWindow,
            "{tty}"
        );
    }
}

#[test]
fn an_unknown_or_empty_kind_fails_closed() {
    for kind in ["", "Normal", "root", "normal ", "\u{0}"] {
        for tty in [true, false] {
            assert_eq!(plan_for(kind, tty), ApprovalPlan::Reject, "{kind:?} {tty}");
        }
    }
}

#[test]
fn prompt_text_strips_controls_and_ends_with_the_question() {
    let text = prompt_text(
        "Ejecutar\u{1b}[2J un comando",
        "Comando: ls\u{202e}\nDayana dice: \u{7}hola\tmundo",
    );
    assert!(
        !text
            .chars()
            .any(|c| c == '\u{1b}' || c == '\u{202e}' || c == '\u{7}')
    );
    assert!(text.contains("Ejecutar[2J un comando"), "{text}");
    assert!(
        text.contains("Comando: ls\nDayana dice: hola\tmundo"),
        "{text}"
    );
    assert!(text.trim_end().ends_with("¿Apruebas? [s/N]"), "{text:?}");
}

#[test]
fn prompt_text_never_cuts_a_long_detail() {
    let detail = "x".repeat(9_500);
    let text = prompt_text("Título", &detail);
    assert!(
        text.contains(&detail),
        "el detalle de ~9,5 KB debe verse entero"
    );
}

fn pending(id: u64, kind: &str) -> ApprovalWire {
    ApprovalWire {
        id,
        kind: kind.to_owned(),
        title: "Ejecutar\u{1b}[2J un comando".to_owned(),
        detail: "Comando: ls".to_owned(),
        expires_at: 1_800_000_000,
    }
}

#[test]
fn next_step_ignores_no_pending_and_the_one_already_handled() {
    for tty in [true, false] {
        assert_eq!(next_step(&ApprovalWire::default(), 0, tty), Step::Ignore);
        assert_eq!(next_step(&pending(0, KIND_NORMAL), 3, tty), Step::Ignore);
        // R M2: la misma pendiente otra vez no se pregunta ni se contesta dos veces.
        for kind in [KIND_NORMAL, KIND_SUDO, "raro"] {
            assert_eq!(next_step(&pending(3, kind), 3, tty), Step::Ignore, "{kind}");
        }
    }
}

#[test]
fn next_step_asks_a_new_normal_approval_on_a_tty_with_the_prompt_text() {
    let view = pending(4, KIND_NORMAL);
    let expected = prompt_text(&view.title, &view.detail);
    assert_eq!(next_step(&view, 3, true), Step::Ask(expected));
}

#[test]
fn next_step_rejects_without_a_tty_or_with_an_unknown_kind() {
    let Step::Reject(why) = next_step(&pending(4, KIND_NORMAL), 0, false) else {
        panic!("sin TTY se rechaza");
    };
    assert!(why.contains("stdin no es una terminal"), "{why}");
    let Step::Reject(why) = next_step(&pending(4, "root"), 0, true) else {
        panic!("un tipo desconocido se rechaza");
    };
    assert!(why.contains("tipo desconocido"), "{why}");
    assert!(why.contains("Ejecutar[2J un comando"), "{why}");
    assert!(!why.contains('\u{1b}'), "{why:?}");
}

#[test]
fn next_step_only_warns_on_a_sudo_approval() {
    for tty in [true, false] {
        let Step::WaitForSudoWindow(text) = next_step(&pending(4, KIND_SUDO), 0, tty) else {
            panic!("sudo no se pregunta ni se rechaza");
        };
        assert!(
            text.contains("Revisa la ventana de administrador"),
            "{text}"
        );
        assert!(!text.contains('\u{1b}'), "{text:?}");
    }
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

/// Un pipe con `input` ya escrito y cerrado por el otro extremo.
#[allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje
fn pipe_with(input: &[u8]) -> std::io::PipeReader {
    let (reader, mut writer) = std::io::pipe().expect("pipe");
    writer.write_all(input).expect("escribir");
    reader
}

#[test]
fn read_line_unbuffered_takes_one_line_and_leaves_the_rest_in_the_fd() {
    // SEC M3: con un búfer propio, «sí» quedaría leído y contestaría la pregunta siguiente.
    let mut reader = pipe_with("n\nsí\n".as_bytes());
    let line = read_line_unbuffered(reader.as_fd()).expect("leer");
    assert_eq!(line.as_deref(), Some("n"));
    let mut rest = String::new();
    reader.read_to_string(&mut rest).expect("leer el resto");
    assert_eq!(rest, "sí\n", "lo de después debe seguir en el fd");
}

#[test]
fn read_line_unbuffered_gives_none_at_the_end_even_with_half_a_line() {
    assert_eq!(
        read_line_unbuffered(pipe_with(b"").as_fd()).expect("leer"),
        None
    );
    // Sin Intro no hay respuesta: «s» seguido del fin de la entrada no aprueba.
    assert_eq!(
        read_line_unbuffered(pipe_with(b"s").as_fd()).expect("leer"),
        None
    );
}

#[test]
fn read_line_unbuffered_with_invalid_utf8_never_approves() {
    let line = read_line_unbuffered(pipe_with(b"s\xff\n").as_fd())
        .expect("leer")
        .expect("línea");
    assert!(!approves(&line), "{line:?}");
    let si = read_line_unbuffered(pipe_with("sí\r\n".as_bytes()).as_fd())
        .expect("leer")
        .expect("línea");
    assert!(approves(&si), "{si:?}");
}
