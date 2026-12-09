#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

//! W-05 (#32, RNF-04, RF-05, ADR-65), fase RED: el contrato de la tubería de Windows y la
//! clasificación del cliente. Puro: corre en la G1 de Linux y en Wine.
//!
//! CONTRATO que fijan estas pruebas (para `gan-generator`), en `dayana_common::pipe` (módulo nuevo;
//! `serde_json` ya está en `[dependencies]` de `dayana-common`):
//!
//! - `pub const MAX_LINE: usize = 1024 * 1024;`
//! - `pub fn read_bounded_line<R: BufRead>(reader: &mut R, max: usize) -> io::Result<Option<Vec<u8>>>`:
//!   una línea SIN el `\n`; `Ok(None)` en un EOF limpio; `Err(InvalidData)` si la línea pasa de `max`
//!   bytes, y entonces NO consume más de `max + 1` bytes del lector; `Err(UnexpectedEof)` si el
//!   EOF llega a media línea.
//! - `pub enum PipeError` (`Debug` + `Display` + `std::error::Error`). Ni `Display` ni `Debug` repiten
//!   nunca nada de la línea que falló: puede llevar el *nonce* (serde_json repite los valores).
//! - Del cliente al servidor (`Debug`, `Clone`, `PartialEq`, `Serialize`, `Deserialize`; todos con
//!   `#[serde(deny_unknown_fields)]`; los `nonce` y `digest` van en 64 caracteres hexadecimales y en
//!   memoria son `[u8; 32]`):
//!   - `enum Opening { Hello { nonce: [u8; 32] }, OpenWindow }`. El `Debug` de `Hello` es a mano
//!     y NO muestra el *nonce* (ni en hex ni en decimal), como `Nonce` de `dayana-win-ui`.
//!   - `struct Call { pub id: u64, pub call: CallKind }`.
//!   - `enum CallKind { SendText { text: String, resume: Option<i64> }, Approve { approval: u64, digest: [u8; 32] },
//!     Reject { approval: u64 }, Cancel }`. Es lo que usa el `Link` de `dayana-win-ui`.
//! - Del servidor al cliente (`Debug`, `Clone`, `PartialEq`, `Serialize`, `Deserialize`):
//!   - `enum ServerMsg { Reply { id: u64, ok: bool, error: Option<String> }, Prop(Prop),
//!     Message { role: Role, text: String } }`, con `enum Role { Assistant, Error }` (`"assistant"` o `"error"` en el cable); `error` se omite del JSON si es `None`.
//!   - `enum Prop { Approval(Option<ApprovalWire>), State(String), Accent(String), IslandPosition(String) }`
//!     (`None`: no hay aprobación pendiente; `State` lleva el texto de `WireState`, `Accent` el de
//!     `Accent::as_config_str` e `IslandPosition` el de `IslandPosition::as_str`, W-10d).
//! - `pub fn parse_opening(line: &[u8]) -> Result<Opening, PipeError>`, `parse_call(&[u8]) ->
//!   Result<Call, PipeError>` y `parse_server_msg(&[u8]) -> Result<ServerMsg, PipeError>`: la línea
//!   SIN el `\n`. Nunca hacen pánico.
//! - `pub fn encode_line<T: Serialize>(msg: &T) -> Result<Vec<u8>, PipeError>`: el JSON y UN `\n` al
//!   final; ningún otro salto de línea.
//! - `enum NonceRole { Window, Island, SudoWindow(ApprovalId) }` y
//!   `enum Access { OpenWindowOnly, Class(CallerClass) }` (`Debug`, `Clone`, `Copy`,
//!   `PartialEq`, `Eq`) y `pub fn classify_pipe_client(nonce: Option<NonceRole>) -> Access`.
//!
//! Forma en el cable (JSON, nombres en `snake_case`, enums con etiqueta externa de serde):
//!   Opening:   `{"hello":{"nonce":"<64 hex>"}}` | `"open_window"`
//!   Call:      `{"id":7,"call":{"send_text":{"text":"hola"}}}` |
//!              `{"id":8,"call":{"approve":{"approval":3,"digest":"<64 hex>"}}}` |
//!              `{"id":9,"call":{"reject":{"approval":3}}}` | `{"id":10,"call":"cancel"}`
//!   ServerMsg: `{"reply":{"id":7,"ok":true}}` | `{"reply":{"id":7,"ok":false,"error":"…"}}` |
//!              `{"prop":{"approval":null}}` | `{"prop":{"approval":{<ApprovalWire>}}}` |
//!              `{"prop":{"state":"thinking"}}` | `{"prop":{"accent":"#A78BFA"}}` |
//!              `{"prop":{"island_position":"left"}}` |
//!              `{"message":{"role":"assistant","text":"…"}}`

use std::io::{self, BufRead, Cursor, Read};

use dayana_common::callers::{ApprovalId, CallerClass, approver};
use dayana_common::db::ApprovedBy;
use dayana_common::dbus_api::{ApprovalWire, WireState};
use dayana_common::island::IslandPosition;
use dayana_common::pipe::{
    Access, Call, CallKind, MAX_LINE, MeetProp, NonceRole, Opening, Prop, Role, ServerMsg,
    classify_pipe_client, encode_line, parse_call, parse_opening, parse_server_msg,
    read_bounded_line,
};
use dayana_common::{WINDOW_TITLE_MAX, window_title};
use serde_json::{Value, json};

const NONCE: [u8; 32] = [0xAB; 32];

fn nonce_hex() -> String {
    "ab".repeat(32)
}

fn digest() -> [u8; 32] {
    std::array::from_fn(|i| u8::try_from(i).expect("i < 32"))
}

fn digest_hex() -> String {
    digest().iter().map(|b| format!("{b:02x}")).collect()
}

fn id(n: u64) -> ApprovalId {
    ApprovalId::new(n).expect("el id de prueba no es 0")
}

fn wire() -> ApprovalWire {
    ApprovalWire {
        id: 3,
        kind: "normal".to_owned(),
        title: "Ejecutar un comando".to_owned(),
        detail: "ls -la\nañade 😀".to_owned(),
        expires_at: 99,
        voice_ok: true,
    }
}

// ---- read_bounded_line ----

#[test]
fn lines_come_without_the_newline_and_clean_eof_is_none() {
    let mut input = Cursor::new(b"uno\ndos\n".to_vec());
    assert_eq!(
        read_bounded_line(&mut input, 100).expect("línea 1"),
        Some(b"uno".to_vec())
    );
    assert_eq!(
        read_bounded_line(&mut input, 100).expect("línea 2"),
        Some(b"dos".to_vec())
    );
    assert_eq!(read_bounded_line(&mut input, 100).expect("EOF"), None);
    let mut empty = Cursor::new(Vec::new());
    assert_eq!(read_bounded_line(&mut empty, 100).expect("vacío"), None);
}

#[test]
fn an_empty_line_is_an_empty_line_not_eof() {
    let mut input = Cursor::new(b"\nx\n".to_vec());
    assert_eq!(
        read_bounded_line(&mut input, 100).expect("vacía"),
        Some(Vec::new())
    );
    assert_eq!(
        read_bounded_line(&mut input, 100).expect("x"),
        Some(b"x".to_vec())
    );
}

#[test]
fn eof_in_the_middle_of_a_line_is_an_error_not_a_message() {
    let mut input = Cursor::new(b"sin salto".to_vec());
    let err = read_bounded_line(&mut input, 100).expect_err("truncada");
    assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof, "{err}");
}

#[test]
fn a_line_of_exactly_max_fits_and_one_byte_more_is_an_error() {
    let mut exact = Cursor::new([vec![b'a'; 10], b"\n".to_vec()].concat());
    assert_eq!(
        read_bounded_line(&mut exact, 10).expect("10 caben"),
        Some(vec![b'a'; 10])
    );
    let mut over = Cursor::new([vec![b'a'; 11], b"\n".to_vec()].concat());
    let err = read_bounded_line(&mut over, 10).expect_err("11 no caben");
    assert_eq!(err.kind(), io::ErrorKind::InvalidData, "{err}");
    // Sin salto de línea, la línea que pasa del tope también es un error de tamaño.
    let mut open = Cursor::new(vec![b'a'; 11]);
    let err = read_bounded_line(&mut open, 10).expect_err("11 sin salto");
    assert_eq!(err.kind(), io::ErrorKind::InvalidData, "{err}");
}

/// Un lector que da bytes sin fin y cuenta los que se le sacan.
struct Endless {
    consumed: usize,
}

impl Read for Endless {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        buf.fill(b'a');
        self.consumed += buf.len();
        Ok(buf.len())
    }
}

impl BufRead for Endless {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        Ok(&[b'a'; 4096])
    }

    fn consume(&mut self, n: usize) {
        self.consumed += n;
    }
}

#[test]
fn an_endless_reader_is_cut_without_reading_more_than_max_plus_one() {
    for max in [0usize, 1, 10, 4096, 5000] {
        let mut endless = Endless { consumed: 0 };
        let err = read_bounded_line(&mut endless, max).expect_err("sin fin");
        assert_eq!(err.kind(), io::ErrorKind::InvalidData, "max {max}: {err}");
        assert!(
            endless.consumed <= max + 1,
            "max {max}: se leyeron {} bytes (tope {})",
            endless.consumed,
            max + 1
        );
    }
}

#[test]
fn the_limit_is_one_mebibyte_and_the_boundary_holds() {
    assert_eq!(MAX_LINE, 1_048_576);
    let mut exact = Cursor::new([vec![b'a'; MAX_LINE], b"\n".to_vec()].concat());
    let line = read_bounded_line(&mut exact, MAX_LINE)
        .expect("1 MiB cabe")
        .expect("hay línea");
    assert_eq!(line.len(), MAX_LINE);
    let mut over = Cursor::new([vec![b'a'; MAX_LINE + 1], b"\n".to_vec()].concat());
    let err = read_bounded_line(&mut over, MAX_LINE).expect_err("1 MiB + 1 byte");
    assert_eq!(err.kind(), io::ErrorKind::InvalidData, "{err}");
}

// ---- ida y vuelta y forma en el cable ----

fn assert_roundtrip_opening(msg: &Opening) {
    let line = encode_line(msg).expect("codificar");
    assert_eq!(line.last(), Some(&b'\n'), "termina en salto de línea");
    assert_eq!(line.iter().filter(|b| **b == b'\n').count(), 1, "solo uno");
    let back = parse_opening(&line[..line.len() - 1]).expect("leer");
    assert_eq!(&back, msg);
}

fn assert_roundtrip_call(msg: &Call) {
    let line = encode_line(msg).expect("codificar");
    assert_eq!(line.last(), Some(&b'\n'));
    assert_eq!(line.iter().filter(|b| **b == b'\n').count(), 1, "solo uno");
    let back = parse_call(&line[..line.len() - 1]).expect("leer");
    assert_eq!(&back, msg);
}

fn assert_roundtrip_server(msg: &ServerMsg) {
    let line = encode_line(msg).expect("codificar");
    assert_eq!(line.last(), Some(&b'\n'));
    assert_eq!(line.iter().filter(|b| **b == b'\n').count(), 1, "solo uno");
    let back = parse_server_msg(&line[..line.len() - 1]).expect("leer");
    assert_eq!(&back, msg);
}

#[test]
fn opening_messages_roundtrip() {
    assert_roundtrip_opening(&Opening::Hello { nonce: NONCE });
    assert_roundtrip_opening(&Opening::Hello { nonce: [0; 32] });
    assert_roundtrip_opening(&Opening::OpenWindow);
}

#[test]
fn every_call_roundtrips_including_awkward_text() {
    let texts = [
        "hola",
        "",
        "dos\nlíneas\r\ny \"comillas\" y \\ barra",
        "ñandú 日本語 😀 \u{2028} \u{202e} \u{0}",
    ];
    for text in texts {
        assert_roundtrip_call(&Call {
            id: 7,
            call: CallKind::SendText {
                text: text.to_owned(),
                resume: None,
            },
        });
    }
    assert_roundtrip_call(&Call {
        id: u64::MAX,
        call: CallKind::Approve {
            approval: 3,
            digest: digest(),
        },
    });
    assert_roundtrip_call(&Call {
        id: 9,
        call: CallKind::Reject { approval: 3 },
    });
    assert_roundtrip_call(&Call {
        id: 0,
        call: CallKind::Cancel,
    });
    assert_roundtrip_call(&Call {
        id: 11,
        call: CallKind::ReloadUi,
    });
    assert_roundtrip_call(&Call {
        id: 12,
        call: CallKind::ReloadConfig,
    });
}

/// T8 (#117): `resume` es opcional en el cable. Un cliente viejo (sin él) sigue valiendo, y un cliente
/// nuevo que no retoma no lo manda, para que un demonio viejo (`deny_unknown_fields`) no lo rechace.
#[test]
fn send_text_resume_is_optional_on_the_wire() {
    let call = |resume| Call {
        id: 7,
        call: CallKind::SendText {
            text: "hola".to_owned(),
            resume,
        },
    };
    assert_roundtrip_call(&call(Some(5)));
    assert_roundtrip_call(&call(None));

    // Sin `resume` (un cliente de antes) y con `null`: es no retomar.
    for line in [
        &br#"{"id":7,"call":{"send_text":{"text":"hola"}}}"#[..],
        &br#"{"id":7,"call":{"send_text":{"text":"hola","resume":null}}}"#[..],
    ] {
        assert_eq!(parse_call(line).expect("sin resume"), call(None));
    }
    assert_eq!(
        parse_call(br#"{"id":7,"call":{"send_text":{"text":"hola","resume":5}}}"#).expect("con"),
        call(Some(5))
    );

    // Sin retomar no se escribe la clave; retomando, sí.
    let none = String::from_utf8(encode_line(&call(None)).expect("codificar")).expect("utf8");
    assert!(!none.contains("resume"), "no debía ir `resume`: {none}");
    let some = String::from_utf8(encode_line(&call(Some(5))).expect("codificar")).expect("utf8");
    assert!(some.contains(r#""resume":5"#), "{some}");

    // Lo que no es un entero no se admite.
    for bad in [r#""5""#, "5.5", "true", "[5]"] {
        let line = format!(r#"{{"id":7,"call":{{"send_text":{{"text":"hola","resume":{bad}}}}}}}"#);
        assert!(parse_call(line.as_bytes()).is_err(), "{bad}");
    }
}

#[test]
fn every_server_message_roundtrips() {
    assert_roundtrip_server(&ServerMsg::Reply {
        id: 7,
        ok: true,
        error: None,
    });
    assert_roundtrip_server(&ServerMsg::Reply {
        id: 7,
        ok: false,
        error: Some("Dayana está ocupada".to_owned()),
    });
    assert_roundtrip_server(&ServerMsg::Prop(Prop::Approval(None)));
    assert_roundtrip_server(&ServerMsg::Prop(Prop::Approval(Some(wire()))));
    for state in WireState::ALL {
        assert_roundtrip_server(&ServerMsg::Prop(Prop::State(state.as_str().to_owned())));
    }
    assert_roundtrip_server(&ServerMsg::Prop(Prop::Accent("system".to_owned())));
    assert_roundtrip_server(&ServerMsg::Prop(Prop::Accent("#A78BFA".to_owned())));
    for position in IslandPosition::ALL {
        assert_roundtrip_server(&ServerMsg::Prop(Prop::IslandPosition(
            position.as_str().to_owned(),
        )));
    }
    assert_roundtrip_server(&ServerMsg::Message {
        role: Role::Assistant,
        text: "línea 1\nlínea 2 😀".to_owned(),
    });
    for notice in [None, Some("grabo todo".to_owned())] {
        assert_roundtrip_server(&ServerMsg::Prop(Prop::Meet(MeetProp {
            state: "recording".to_owned(),
            started_at: 9,
            pending: 2,
            notice,
        })));
    }
}

/// W-12a (RF-06.5, RF-07.13): la forma en el cable de Meet.
#[test]
fn the_meet_calls_and_prop_have_their_documented_form() {
    let start = Call {
        id: 12,
        call: CallKind::StartMeet { pid: 4242 },
    };
    let stop = Call {
        id: 13,
        call: CallKind::StopMeet,
    };
    assert_roundtrip_call(&start);
    assert_roundtrip_call(&stop);
    for (call, wire) in [
        (
            start,
            json!({"id": 12, "call": {"start_meet": {"pid": 4242}}}),
        ),
        (stop, json!({"id": 13, "call": "stop_meet"})),
    ] {
        let line = encode_line(&call).expect("línea");
        let value: Value = serde_json::from_slice(&line).expect("JSON");
        assert_eq!(value, wire);
    }
    let prop = ServerMsg::Prop(Prop::Meet(MeetProp {
        state: "off".to_owned(),
        started_at: 0,
        pending: 0,
        notice: None,
    }));
    let line = encode_line(&prop).expect("línea");
    let value: Value = serde_json::from_slice(&line).expect("JSON");
    assert_eq!(
        value,
        json!({"prop": {"meet": {"state": "off", "started_at": 0, "pending": 0}}})
    );
    for bad in [
        r#"{"id":1,"call":"start_meet"}"#,
        r#"{"id":1,"call":{"start_meet":{"pid":-1}}}"#,
        r#"{"id":1,"call":{"start_meet":{"pid":4294967296}}}"#,
        r#"{"id":1,"call":{"start_meet":{"pid":7,"extra":1}}}"#,
    ] {
        assert!(parse_call(bad.as_bytes()).is_err(), "{bad}");
    }
    assert!(
        parse_server_msg(br#"{"prop":{"meet":{"state":"off","started_at":0,"pending":0,"x":1}}}"#)
            .is_err()
    );
}

/// El título de una ventana es de terceros: una línea, sin controles ni bidi, y como mucho 80.
#[test]
fn a_window_title_is_cleaned_and_cut() {
    let title = format!("Reunión\r\n\u{202E}gpj.exe\u{7}{}", "x".repeat(200));
    let shown = window_title(&title);
    assert_eq!(shown.chars().count(), WINDOW_TITLE_MAX);
    assert!(shown.starts_with("Reunión  gpj.exex"), "{shown}");
    assert!(shown.ends_with('…'), "{shown}");
    assert!(!shown.chars().any(|c| c.is_control() || c == '\u{202E}'));
    assert_eq!(window_title("Meet - Edge"), "Meet - Edge");
}

/// Lo que el cliente de `dayana-win-ui` (W-06b) escribirá a mano: la forma en el cable no cambia.
#[test]
fn the_wire_format_is_the_documented_one() {
    let hello = format!(r#"{{"hello":{{"nonce":"{}"}}}}"#, nonce_hex());
    assert_eq!(
        parse_opening(hello.as_bytes()).expect("hello"),
        Opening::Hello { nonce: NONCE }
    );
    assert_eq!(
        parse_opening(br#""open_window""#).expect("open_window"),
        Opening::OpenWindow
    );
    assert_eq!(
        parse_call(br#"{"id":7,"call":{"send_text":{"text":"hola"}}}"#).expect("send_text"),
        Call {
            id: 7,
            call: CallKind::SendText {
                text: "hola".to_owned(),
                resume: None
            }
        }
    );
    let approve = format!(
        r#"{{"id":8,"call":{{"approve":{{"approval":3,"digest":"{}"}}}}}}"#,
        digest_hex()
    );
    assert_eq!(
        parse_call(approve.as_bytes()).expect("approve"),
        Call {
            id: 8,
            call: CallKind::Approve {
                approval: 3,
                digest: digest()
            }
        }
    );
    assert_eq!(
        parse_call(br#"{"id":9,"call":{"reject":{"approval":3}}}"#).expect("reject"),
        Call {
            id: 9,
            call: CallKind::Reject { approval: 3 }
        }
    );
    assert_eq!(
        parse_call(br#"{"id":10,"call":"cancel"}"#).expect("cancel"),
        Call {
            id: 10,
            call: CallKind::Cancel
        }
    );
    // W-11b: sin argumentos; el demonio relee `[ui]` de su propio archivo.
    assert_eq!(
        parse_call(br#"{"id":11,"call":"reload_ui"}"#).expect("reload_ui"),
        Call {
            id: 11,
            call: CallKind::ReloadUi
        }
    );
    // #117 T9: como `reload_ui`, sin argumentos; el demonio relee sus propios archivos.
    assert_eq!(
        parse_call(br#"{"id":12,"call":"reload_config"}"#).expect("reload_config"),
        Call {
            id: 12,
            call: CallKind::ReloadConfig
        }
    );
    assert_eq!(
        parse_server_msg(br#"{"reply":{"id":7,"ok":true}}"#).expect("reply"),
        ServerMsg::Reply {
            id: 7,
            ok: true,
            error: None
        }
    );
    assert_eq!(
        parse_server_msg(br#"{"reply":{"id":7,"ok":false,"error":"mal"}}"#).expect("reply error"),
        ServerMsg::Reply {
            id: 7,
            ok: false,
            error: Some("mal".to_owned())
        }
    );
    assert_eq!(
        parse_server_msg(br#"{"prop":{"approval":null}}"#).expect("sin aprobación"),
        ServerMsg::Prop(Prop::Approval(None))
    );
    let prop = r#"{"prop":{"approval":{"id":3,"kind":"normal","title":"Ejecutar un comando","detail":"ls -la\nañade 😀","expires_at":99,"voice_ok":true}}}"#;
    assert_eq!(
        parse_server_msg(prop.as_bytes()).expect("aprobación"),
        ServerMsg::Prop(Prop::Approval(Some(wire())))
    );
    assert_eq!(
        parse_server_msg(br#"{"prop":{"state":"thinking"}}"#).expect("estado"),
        ServerMsg::Prop(Prop::State("thinking".to_owned()))
    );
    assert_eq!(
        parse_server_msg(br##"{"prop":{"accent":"#A78BFA"}}"##).expect("acento"),
        ServerMsg::Prop(Prop::Accent("#A78BFA".to_owned()))
    );
    assert_eq!(
        parse_server_msg(br#"{"prop":{"island_position":"left"}}"#).expect("posición"),
        ServerMsg::Prop(Prop::IslandPosition("left".to_owned()))
    );
    assert_eq!(
        parse_server_msg(br#"{"message":{"role":"assistant","text":"hola"}}"#).expect("mensaje"),
        ServerMsg::Message {
            role: Role::Assistant,
            text: "hola".to_owned()
        }
    );
    // Lo que se escribe es lo mismo, sin `"error":null` cuando no hay error.
    let line = encode_line(&ServerMsg::Reply {
        id: 7,
        ok: true,
        error: None,
    })
    .expect("codificar");
    let value: Value = serde_json::from_slice(&line).expect("JSON");
    assert_eq!(value, json!({"reply": {"id": 7, "ok": true}}));
    let line = encode_line(&Opening::Hello { nonce: NONCE }).expect("codificar");
    let value: Value = serde_json::from_slice(&line).expect("JSON");
    assert_eq!(value, json!({"hello": {"nonce": nonce_hex()}}));
    for (prop, want) in [
        (
            Prop::State("thinking".to_owned()),
            json!({"state": "thinking"}),
        ),
        (
            Prop::Accent("system".to_owned()),
            json!({"accent": "system"}),
        ),
    ] {
        let line = encode_line(&ServerMsg::Prop(prop)).expect("codificar");
        let value: Value = serde_json::from_slice(&line).expect("JSON");
        assert_eq!(value, json!({"prop": want}));
    }
}

/// Un estado que no es de esta versión llega como texto: el cliente decide qué hace (la tabla de
/// `ui_text::state_view` lo llama «Estado desconocido»), pero el análisis no se rompe.
#[test]
fn an_unknown_state_or_accent_text_arrives_as_text_and_does_not_break_the_parse() {
    for text in ["", "levitating", "Idle", "estado raro 😀", "#zzzzzz"] {
        assert_roundtrip_server(&ServerMsg::Prop(Prop::State(text.to_owned())));
        assert_roundtrip_server(&ServerMsg::Prop(Prop::Accent(text.to_owned())));
    }
    let line = br#"{"prop":{"state":"levitating"}}"#;
    assert_eq!(
        parse_server_msg(line).expect("estado desconocido"),
        ServerMsg::Prop(Prop::State("levitating".to_owned()))
    );
}

// ---- error sin pánico ----

fn with_extra(mut value: Value, path: &[&str]) -> Vec<u8> {
    let mut cur = &mut value;
    for key in path {
        cur = cur.get_mut(*key).expect("la ruta existe");
    }
    cur.as_object_mut()
        .expect("es un objeto")
        .insert("extra".to_owned(), json!(1));
    serde_json::to_vec(&value).expect("JSON")
}

#[test]
fn unknown_fields_are_an_error_in_every_message_type() {
    let hello = json!({"hello": {"nonce": nonce_hex()}});
    for path in [vec![], vec!["hello"]] {
        let line = with_extra(hello.clone(), &path);
        assert!(parse_opening(&line).is_err(), "hello {path:?}");
    }
    assert!(parse_opening(br#"{"open_window":{"extra":1}}"#).is_err());

    let calls = [
        (
            json!({"id": 7, "call": {"send_text": {"text": "x"}}}),
            vec!["call", "send_text"],
        ),
        (
            json!({"id": 8, "call": {"approve": {"approval": 3, "digest": digest_hex()}}}),
            vec!["call", "approve"],
        ),
        (
            json!({"id": 9, "call": {"reject": {"approval": 3}}}),
            vec!["call", "reject"],
        ),
    ];
    for (base, inner) in calls {
        for path in [vec![], inner.clone()] {
            let line = with_extra(base.clone(), &path);
            assert!(parse_call(&line).is_err(), "{base} {path:?}");
        }
    }
    assert!(parse_call(br#"{"id":10,"call":"cancel","extra":1}"#).is_err());
    assert!(parse_call(br#"{"id":10,"call":{"cancel":{"extra":1}}}"#).is_err());

    let servers = [
        (
            json!({"reply": {"id": 7, "ok": true}}),
            vec![vec![], vec!["reply"]],
        ),
        (
            json!({"prop": {"approval": null}}),
            vec![vec![], vec!["prop"]],
        ),
        (
            json!({"prop": {"state": "idle"}}),
            vec![vec![], vec!["prop"]],
        ),
        (
            json!({"prop": {"accent": "system"}}),
            vec![vec![], vec!["prop"]],
        ),
        (
            json!({"message": {"role": "assistant", "text": "x"}}),
            vec![vec![], vec!["message"]],
        ),
    ];
    for (base, paths) in servers {
        for path in paths {
            let line = with_extra(base.clone(), &path);
            assert!(parse_server_msg(&line).is_err(), "{base} {path:?}");
        }
    }
}

#[test]
fn an_unknown_call_or_a_malformed_call_is_an_error() {
    for line in [
        r#"{"id":1,"call":{"format_disk":{}}}"#,
        r#"{"id":1,"call":"format_disk"}"#,
        r#"{"id":1,"call":{}}"#,
        r#"{"id":1,"call":null}"#,
        r#"{"id":1}"#,
        r#"{"call":"cancel"}"#,
        r#"{"id":-1,"call":"cancel"}"#,
        r#"{"id":1.5,"call":"cancel"}"#,
        r#"{"id":"7","call":"cancel"}"#,
        r#"{"id":18446744073709551616,"call":"cancel"}"#,
        r#"{"id":1,"call":{"reject":{"approval":-1}}}"#,
        r#"{"id":1,"call":{"reject":{}}}"#,
        r#"{"id":1,"call":{"send_text":{"text":5}}}"#,
        r#"{"id":1,"call":{"send_text":{}}}"#,
        // `reload_ui` no admite argumentos: nadie le pasa una ruta ni un valor.
        r#"{"id":1,"call":{"reload_ui":{"path":"x"}}}"#,
        r#"{"id":1,"call":{"reload_ui":"top"}}"#,
        // Ni `reload_config`: nadie le pasa una ruta ni un valor.
        r#"{"id":1,"call":{"reload_config":{"path":"x"}}}"#,
        r#"{"id":1,"call":{"reload_config":"top"}}"#,
        // Sin dígest, una aprobación no es válida (M10).
        r#"{"id":1,"call":{"approve":{"approval":3}}}"#,
    ] {
        assert!(parse_call(line.as_bytes()).is_err(), "{line}");
    }
    for line in [
        r#"{"reply":{"id":1}}"#,
        r#"{"reply":{"ok":true}}"#,
        r#"{"nada":{}}"#,
        r#"{"prop":{"otra":null}}"#,
        r#"{"message":{"role":"assistant"}}"#,
    ] {
        assert!(parse_server_msg(line.as_bytes()).is_err(), "{line}");
    }
}

/// Cadenas que NO son 64 dígitos hexadecimales.
fn bad_hex() -> Vec<String> {
    vec![
        String::new(),
        "ab".to_owned(),
        "a".repeat(63),
        "a".repeat(65),
        "g".repeat(64),
        // 32 caracteres de 2 bytes: 64 bytes, pero no son dígitos.
        "é".repeat(32),
        format!("{} ", "a".repeat(63)),
        format!("0x{}", "a".repeat(62)),
        format!("-{}", "a".repeat(63)),
    ]
}

#[test]
fn a_nonce_or_digest_that_is_not_64_hex_digits_is_an_error() {
    for bad in bad_hex() {
        let hello = json!({"hello": {"nonce": bad}}).to_string();
        assert!(parse_opening(hello.as_bytes()).is_err(), "nonce {bad:?}");
        let approve =
            json!({"id": 1, "call": {"approve": {"approval": 3, "digest": bad}}}).to_string();
        assert!(parse_call(approve.as_bytes()).is_err(), "digest {bad:?}");
    }
    // Una lista de 32 números tampoco es un hex.
    let list: Vec<u8> = vec![7; 32];
    let hello = json!({"hello": {"nonce": list.clone()}}).to_string();
    assert!(parse_opening(hello.as_bytes()).is_err());
    let approve =
        json!({"id": 1, "call": {"approve": {"approval": 3, "digest": list}}}).to_string();
    assert!(parse_call(approve.as_bytes()).is_err());
}

#[test]
fn a_line_that_is_not_utf8_is_an_error() {
    let lines: [&[u8]; 4] = [
        b"\xff\xfe",
        b"{\"hello\":{\"nonce\":\"\xff\"}}",
        b"{\"id\":1,\"call\":{\"send_text\":{\"text\":\"\xc3(\"}}}",
        b"{\"message\":{\"role\":\"a\",\"text\":\"\xe2\x82\"}}",
    ];
    for line in lines {
        assert!(parse_opening(line).is_err(), "{line:?}");
        assert!(parse_call(line).is_err(), "{line:?}");
        assert!(parse_server_msg(line).is_err(), "{line:?}");
    }
}

#[test]
fn broken_json_is_an_error_for_all_three_parsers_and_never_a_panic() {
    let deep_arrays = "[".repeat(500_000);
    let deep_objects = r#"{"a":"#.repeat(100_000);
    let broken = [
        "",
        " ",
        "{",
        "}",
        "null",
        "true",
        "[]",
        "123",
        "\u{0}",
        r#""open_window" extra"#,
        r#"{"hello":"#,
        r#"{"hello":{"nonce":"abab""#,
        r#"{"id":1,"call":"cancel"} {"id":2,"call":"cancel"}"#,
        deep_arrays.as_str(),
        deep_objects.as_str(),
    ];
    for line in broken {
        assert!(
            parse_opening(line.as_bytes()).is_err(),
            "opening {line:.40}"
        );
        assert!(parse_call(line.as_bytes()).is_err(), "call {line:.40}");
        assert!(
            parse_server_msg(line.as_bytes()).is_err(),
            "server {line:.40}"
        );
    }
}

/// «Un `Call` sin `Hello`»: en el contrato, un `Call` no es un `Opening` y al revés. Un cliente que
/// abre la conversación con un `Approve` no es un mensaje válido de apertura.
#[test]
fn a_call_is_not_an_opening_and_an_opening_is_not_a_call() {
    let approve = format!(
        r#"{{"id":8,"call":{{"approve":{{"approval":3,"digest":"{}"}}}}}}"#,
        digest_hex()
    );
    assert!(parse_opening(approve.as_bytes()).is_err());
    assert!(parse_opening(br#"{"id":10,"call":"cancel"}"#).is_err());
    let hello = format!(r#"{{"hello":{{"nonce":"{}"}}}}"#, nonce_hex());
    assert!(parse_call(hello.as_bytes()).is_err());
    assert!(parse_call(br#""open_window""#).is_err());
}

#[test]
fn errors_never_repeat_the_line_they_failed_on() {
    let secret = "SECRETONONCE".repeat(6);
    let lines = [
        json!({"hello": {"nonce": secret.clone()}}).to_string(),
        json!({"hello": {"nonce": nonce_hex(), "extra": secret.clone()}}).to_string(),
        json!({"hello": secret.clone()}).to_string(),
        format!(
            r#"{{"hello":{{"nonce":"{}""#,
            nonce_hex().replace("ab", "SECRETO")
        ),
    ];
    for line in lines {
        let err = parse_opening(line.as_bytes()).expect_err("no es válida");
        for shown in [err.to_string(), format!("{err:?}")] {
            assert!(!shown.contains("SECRETO"), "{shown}");
            assert!(!shown.contains(&nonce_hex()), "{shown}");
        }
    }
    let line = json!({"id": 1, "call": {"approve": {"approval": 3, "digest": secret}}}).to_string();
    let err = parse_call(line.as_bytes()).expect_err("digest no válido");
    for shown in [err.to_string(), format!("{err:?}")] {
        assert!(!shown.contains("SECRETO"), "{shown}");
    }
}

#[test]
fn the_debug_of_a_hello_never_shows_the_nonce() {
    let shown = format!("{:?}", Opening::Hello { nonce: NONCE });
    assert!(!shown.contains("171"), "decimal: {shown}");
    assert!(!shown.to_lowercase().contains("abab"), "hex: {shown}");
    assert!(
        !shown.contains("0xab") && !shown.contains("0xAB"),
        "{shown}"
    );
    assert!(shown.contains("Hello"), "{shown}");
}

// ---- classify_pipe_client ----

#[test]
fn no_nonce_can_only_open_the_window() {
    assert_eq!(classify_pipe_client(None), Access::OpenWindowOnly);
}

#[test]
fn a_nonce_fixes_the_role() {
    assert_eq!(
        classify_pipe_client(Some(NonceRole::Window)),
        Access::Class(CallerClass::Window)
    );
    assert_eq!(
        classify_pipe_client(Some(NonceRole::Island)),
        Access::Class(CallerClass::Island)
    );
    assert_eq!(
        classify_pipe_client(Some(NonceRole::SudoWindow(id(5)))),
        Access::Class(CallerClass::SudoWindow(id(5)))
    );
}

#[test]
fn a_sudo_nonce_answers_only_its_own_id() {
    for own in [1, 5, u64::MAX] {
        let Access::Class(class) = classify_pipe_client(Some(NonceRole::SudoWindow(id(own))))
        else {
            panic!("un nonce de sudo da una clase");
        };
        assert_eq!(approver(class, id(own)), Some(ApprovedBy::SudoWindow));
        for other in [1, 6, u64::MAX - 1] {
            if other != own {
                assert_eq!(approver(class, id(other)), None, "{own} vs {other}");
            }
        }
    }
}

#[test]
fn the_pipe_never_classifies_a_client_as_terminal() {
    let nonces = [
        None,
        Some(NonceRole::Window),
        Some(NonceRole::Island),
        Some(NonceRole::SudoWindow(id(1))),
        Some(NonceRole::SudoWindow(id(u64::MAX))),
    ];
    for nonce in nonces {
        assert_ne!(
            classify_pipe_client(nonce),
            Access::Class(CallerClass::Terminal),
            "{nonce:?}"
        );
    }
}

// ---- W-06b (tanda C): el nombre de la tubería, común al demonio y a la ventana ----

#[test]
fn the_pipe_name_is_the_dayana_prefix_plus_the_user_sid() {
    assert_eq!(
        dayana_common::pipe::pipe_name("S-1-5-21-111-222-333-1001"),
        r"\\.\pipe\dayana-S-1-5-21-111-222-333-1001"
    );
}
