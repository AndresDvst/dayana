//! F1-U10: partes puras del cliente de terminal (RF-08.4, RNF-04). Sin D-Bus real.

use std::path::{Path, PathBuf};

use dayana_ui::{
    ClientError, Command, Signal, exit_code, expected_daemon, owner_is_dayana, parse_args,
    pick_reply, reply_to, strip_controls, usage,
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
        &[][..],
        &["--send"],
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
fn usage_mentions_the_options() {
    assert!(usage().contains("--send"));
    assert!(usage().contains("--new"));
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
        ClientError::Timeout,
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
