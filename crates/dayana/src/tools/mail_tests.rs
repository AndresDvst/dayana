//! MC-02 (RF-07.16, RF-05.11, ADR-50): la validación de `gmail.send` en la frontera del modelo.
//! Todo lo que el modelo manda se rechaza si no es exactamente lo que se va a enseñar y a enviar:
//! sin cabeceras colgadas, sin nombres visibles, sin `bcc` y con un texto de aprobación que cabe.

use serde_json::{Value, json};

use super::{GmailAction, Mail, REPLY_MARGIN, Reply, ReplyPlan};
use crate::policy::approval::{MAX_ACTION_BYTES, approval_len, describe};
use crate::policy::risk::{PolicyEnv, Reason, Risk};
use crate::tools::Action;

fn env() -> PolicyEnv {
    PolicyEnv::for_tests("/home/prueba", 1)
}

fn parse(args: &Value) -> Result<Action, String> {
    Action::parse("gmail", args, &env()).map_err(|e| e.message().to_owned())
}

fn send(to: Value, cc: Value, subject: &str, body: &str) -> Value {
    json!({ "action": "send", "to": to, "cc": cc, "subject": subject, "body": body })
}

fn ok_with_to(to: Value) -> Value {
    json!({ "action": "send", "to": to, "subject": "s", "body": "b" })
}

fn with_body(body: &str) -> Value {
    json!({ "action": "send", "to": ["a@b.com"], "subject": "s", "body": body })
}

fn with_subject(subject: &str) -> Value {
    json!({ "action": "send", "to": ["a@b.com"], "subject": subject, "body": "b" })
}

/// Una dirección válida de exactamente `len` bytes: `u@` + etiquetas de 63 como mucho.
fn address_of(len: usize) -> String {
    let domain = len - 2;
    // 63 + 1 + 63 + 1 + 63 + 1 + resto
    let rest = domain - 63 * 3 - 3;
    format!(
        "u@{}.{}.{}.{}",
        "d".repeat(63),
        "d".repeat(63),
        "d".repeat(63),
        "d".repeat(rest)
    )
}

fn numbered(n: usize, prefix: &str) -> Vec<String> {
    (0..n).map(|i| format!("{prefix}{i}@ejemplo.com")).collect()
}

// ---------------------------------------------------------------- lo que sí vale

#[test]
fn un_envio_valido_se_analiza_con_to_cc_asunto_y_cuerpo_tal_cual() {
    let got = parse(&send(
        json!(["a@b.com", "c@d.org"]),
        json!(["e@f.net"]),
        "Hola ñandú",
        "línea 1\nlínea 2\n\n  con sangría",
    ));
    assert_eq!(
        got,
        Ok(Action::Gmail(GmailAction::Send(Mail::for_test(
            &["a@b.com", "c@d.org"],
            &["e@f.net"],
            "Hola ñandú",
            "línea 1\nlínea 2\n\n  con sangría",
        ))))
    );
}

#[test]
fn cc_es_opcional_y_vale_vacio_o_nulo() {
    for cc in [json!([]), Value::Null] {
        let got = parse(&send(json!(["a@b.com"]), cc.clone(), "s", "b"));
        assert!(
            matches!(&got, Ok(Action::Gmail(GmailAction::Send(m))) if m.cc().is_empty()),
            "{cc}: {got:?}"
        );
    }
    let sin_cc = parse(&ok_with_to(json!(["a@b.com"])));
    assert!(sin_cc.is_ok(), "{sin_cc:?}");
}

#[test]
fn diez_destinatarios_entre_to_y_cc_valen() {
    for (n_to, n_cc) in [(10, 0), (5, 5), (1, 9)] {
        let got = parse(&send(
            json!(numbered(n_to, "t")),
            json!(numbered(n_cc, "c")),
            "s",
            "b",
        ));
        assert!(got.is_ok(), "{n_to}+{n_cc}: {got:?}");
    }
}

// ---------------------------------------------------------------- direcciones

#[test]
fn una_direccion_con_crlf_y_una_cabecera_colgada_se_rechaza() {
    let malo = "a@b.com\r\nBcc: x@y";
    for to in [json!([malo]), json!(["a@b.com\nBcc: x@y.com"])] {
        let msg = parse(&ok_with_to(to)).expect_err("debía fallar");
        // El texto de error vuelve al modelo y al registro: no repite el CRLF.
        assert!(!msg.contains('\r') && !msg.contains('\n'), "{msg:?}");
    }
    let en_cc = parse(&send(json!(["a@b.com"]), json!([malo]), "s", "b"));
    assert!(en_cc.is_err(), "{en_cc:?}");
}

#[test]
fn varias_direcciones_en_un_solo_texto_se_rechazan() {
    for malo in [
        "a@b.com, c@d.com",
        "a@b.com,c@d.com",
        "a@b.com; c@d.com",
        "a@b.com c@d.com",
    ] {
        assert!(parse(&ok_with_to(json!([malo]))).is_err(), "{malo}");
    }
    // Y la misma lista con `c@d` pegado como segunda dirección del mismo texto.
    assert!(parse(&ok_with_to(json!(["a@b.com, c@d"]))).is_err());
}

#[test]
fn una_direccion_con_letras_que_parecen_latinas_se_rechaza() {
    // La «а» es cirílica (U+0430).
    assert!(parse(&ok_with_to(json!(["аna@b.com"]))).is_err());
    assert!(parse(&ok_with_to(json!(["ana@bücher.de"]))).is_err());
    assert!(parse(&ok_with_to(json!(["ana@b.com\u{200b}"]))).is_err());
    assert!(parse(&ok_with_to(json!(["ana@b.com\u{202e}"]))).is_err());
}

#[test]
fn un_nombre_visible_se_rechaza() {
    for malo in [
        "Ana <a@b.com>",
        "\"Ana\" <a@b.com>",
        "<a@b.com>",
        "a@b.com (Ana)",
    ] {
        assert!(parse(&ok_with_to(json!([malo]))).is_err(), "{malo}");
    }
}

#[test]
fn direcciones_mal_formadas_o_de_otro_tipo_se_rechazan() {
    for malo in [
        json!(["sin-arroba"]),
        json!(["a@@b.com"]),
        json!(["@b.com"]),
        json!(["a@"]),
        json!([""]),
        json!(["   "]),
    ] {
        assert!(parse(&ok_with_to(malo.clone())).is_err(), "{malo}");
    }
    // `to` obligatorio, lista y de textos.
    for malo in [
        json!([]),
        json!("a@b"),
        json!([5]),
        json!([null]),
        json!({"a": "b"}),
    ] {
        assert!(parse(&ok_with_to(malo.clone())).is_err(), "{malo}");
    }
    let sin_to = parse(&json!({ "action": "send", "subject": "s", "body": "b" }));
    assert!(sin_to.is_err(), "{sin_to:?}");
}

#[test]
fn una_direccion_de_254_bytes_vale_y_de_255_no() {
    assert_eq!(address_of(254).len(), 254);
    assert!(parse(&ok_with_to(json!([address_of(254)]))).is_ok());
    assert!(parse(&ok_with_to(json!([address_of(255)]))).is_err());
}

#[test]
fn mas_de_diez_destinatarios_entre_to_y_cc_se_rechazan() {
    let once_en_to = parse(&send(json!(numbered(11, "t")), json!([]), "s", "b"));
    assert!(once_en_to.is_err(), "{once_en_to:?}");
    let seis_y_cinco = parse(&send(
        json!(numbered(6, "t")),
        json!(numbered(5, "c")),
        "s",
        "b",
    ));
    assert!(seis_y_cinco.is_err(), "{seis_y_cinco:?}");
    let uno_y_diez = parse(&send(
        json!(["a@b.com"]),
        json!(numbered(10, "c")),
        "s",
        "b",
    ));
    assert!(uno_y_diez.is_err(), "{uno_y_diez:?}");
}

#[test]
fn bcc_y_las_claves_de_mas_se_rechazan() {
    let mut con_bcc = ok_with_to(json!(["a@b.com"]));
    con_bcc["bcc"] = json!(["oculto@b.com"]);
    let msg = parse(&con_bcc).expect_err("bcc no existe");
    assert!(msg.contains("bcc"), "{msg}");
    // C1 no lee ni `id` ni `query` ni adjuntos.
    for (k, v) in [
        ("id", json!("abc")),
        ("query", json!("x")),
        ("attachments", json!(["/etc/passwd"])),
        ("zzz", json!(1)),
    ] {
        let mut extra = ok_with_to(json!(["a@b.com"]));
        extra[k] = v;
        let msg = parse(&extra).expect_err(k);
        assert!(msg.contains(&format!("`{k}`")), "{k}: {msg}");
    }
}

#[test]
fn fuera_de_las_acciones_de_gmail_no_existe_ninguna_otra() {
    // `reply` y `draft` existen desde MC-06: sus pruebas están al final del archivo.
    for action in ["SEND", " send", "LIST", " read", "REPLY", " draft"] {
        let mut v = ok_with_to(json!(["a@b.com"]));
        v["action"] = json!(action);
        assert!(parse(&v).is_err(), "{action}");
    }
}

// ---------------------------------------------------------------- asunto y cuerpo

#[test]
fn un_asunto_con_cr_lf_o_control_se_rechaza() {
    for malo in [
        "a\rb",
        "a\nb",
        "a\r\nBcc: x@y.com",
        "a\0b",
        "a\u{202e}b",
        "a\u{2028}b",
        // Formato Cf y selector mongol (saneado ampliado): mismo rechazo que los demás invisibles.
        "a\u{0600}b",
        "a\u{206A}b",
        "a\u{180B}b",
    ] {
        let msg = parse(&with_subject(malo)).expect_err("debía fallar");
        assert!(
            msg.contains("sin caracteres de control ni invisibles"),
            "{malo:?}: {msg}"
        );
        assert!(!msg.contains('\r') && !msg.contains('\u{202e}'), "{msg:?}");
    }
    // Un asunto normal con acentos, emojis y espacios sí vale.
    assert!(parse(&with_subject("Reunión ñandú 🎉 del lunes")).is_ok());
}

#[test]
fn el_cuerpo_admite_hasta_4_kib_en_bytes_y_ni_un_byte_mas() {
    assert!(parse(&with_body(&"a".repeat(4096))).is_ok());
    assert!(parse(&with_body(&"a".repeat(4097))).is_err());
    // Son bytes, no caracteres: 2048 «ñ» son 4096 bytes y 2049, 4098.
    assert!(parse(&with_body(&"ñ".repeat(2048))).is_ok());
    assert!(parse(&with_body(&"ñ".repeat(2049))).is_err());
}

#[test]
fn el_cuerpo_admite_saltos_de_linea_pero_no_control_ni_bidi() {
    assert!(parse(&with_body("uno\ndos\n\ntres")).is_ok());
    // Un cuerpo vacío es un valor del modelo, no un fallo (`un_nombre_vacio_*` de `tools`).
    assert!(parse(&with_body("")).is_ok());
    for malo in ["a\0b", "a\u{202e}b", "a\u{1b}[31mb", "a\u{2066}b"] {
        assert!(parse(&with_body(malo)).is_err(), "{malo:?}");
    }
}

// ---------------------------------------------------------------- el texto de aprobación cabe

#[test]
fn si_el_texto_de_aprobacion_no_cabe_en_8_kib_parse_falla_y_no_lo_deja_a_describe() {
    // 4000 saltos son 4000 líneas de «  » + `\n`: unos 12 KB una vez montado.
    let saltos = parse(&with_body(&"\n".repeat(4000)));
    assert!(saltos.is_err(), "no debía llegar a describe: {saltos:?}");
    // Cada `\` se enseña como `\\`: 4096 son 8192 bytes y con las cabeceras pasa de 8 KiB.
    let barras = parse(&with_body(&"\\".repeat(4096)));
    assert!(barras.is_err(), "{barras:?}");
}

#[test]
fn el_peor_caso_que_parse_acepta_cabe_siempre_en_describe() {
    // 10 destinatarios de 254 bytes y un cuerpo de 4 KiB en una línea.
    let todos: Vec<String> = (0..10).map(|_| address_of(254)).collect();
    let (to, cc) = todos.split_at(5);
    let args = send(json!(to), json!(cc), &"s".repeat(100), &"a".repeat(4096));
    let action = parse(&args).expect("el máximo válido se acepta");
    let text = describe(&action, &Risk::Confirm(Reason::External), "");
    assert!(
        text.is_ok(),
        "parse aceptó lo que describe no puede enseñar: {text:?}"
    );
}

#[test]
fn el_aviso_de_a12_cuenta_para_el_tope_y_falla_cerrado() {
    // 10 destinatarios distintos que no escribió el usuario: con sus avisos ya no cabe (SEC B3).
    let todos: Vec<String> = (b'a'..b'k')
        .map(|c| format!("{}{}", c as char, &address_of(254)[1..]))
        .collect();
    let (to, cc) = todos.split_at(5);
    let args = send(json!(to), json!(cc), &"s".repeat(100), &"a".repeat(4096));
    let action = parse(&args).expect("el máximo válido se acepta");
    let risk = Risk::Confirm(Reason::External);
    assert!(describe(&action, &risk, "").is_ok());
    let untyped = crate::policy::recipients::unverified(&action, &[]);
    assert_eq!(untyped.iter().count(), 10);
    assert!(matches!(
        crate::policy::approval::describe_for(&action, &risk, "", &untyped),
        Err(crate::policy::approval::DescribeError::TooLong)
    ));
}

#[test]
fn todo_lo_que_parse_acepta_lo_puede_mostrar_describe() {
    for body in [
        "x".to_owned(),
        "\n".repeat(1000),
        "\\".repeat(1000),
        "línea\n".repeat(500),
    ] {
        if let Ok(action) = parse(&with_body(&body)) {
            let text = describe(&action, &Risk::Confirm(Reason::External), "");
            assert!(text.is_ok(), "{:?}: {text:?}", body.len());
        }
    }
}

// ---------------------------------------------------------------- G2 de MC-02

#[test]
fn from_bcc_y_adjuntos_dan_error_no_se_ignoran() {
    for (k, v) in [
        ("from", json!("otro@b.com")),
        ("bcc", json!(["oculto@b.com"])),
        ("attachments", json!(["/etc/passwd"])),
    ] {
        let mut extra = ok_with_to(json!(["a@b.com"]));
        extra[k] = v;
        let msg = parse(&extra).expect_err(k);
        assert!(msg.contains(&format!("`{k}`")), "{k}: {msg}");
    }
}

#[test]
fn tabuladores_y_retornos_de_carro_se_rechazan() {
    for malo in ["a\tb", "a\rb", "a\r\nb"] {
        assert!(parse(&with_body(malo)).is_err(), "cuerpo {malo:?}");
        assert!(parse(&with_subject(malo)).is_err(), "asunto {malo:?}");
    }
}

#[test]
fn dominios_sin_punto_o_con_puntos_mal_puestos_se_rechazan() {
    for malo in ["a@localhost", "a@.com", "a@b.", "a@b..com"] {
        assert!(parse(&ok_with_to(json!([malo]))).is_err(), "{malo}");
    }
}

#[test]
fn el_asunto_admite_200_caracteres_y_ni_uno_mas() {
    assert!(parse(&with_subject(&"ñ".repeat(200))).is_ok());
    let msg = parse(&with_subject(&"ñ".repeat(201))).expect_err("demasiado largo");
    assert!(msg.contains("`subject`") && msg.contains("200"), "{msg}");
}

#[test]
fn si_no_cabe_el_error_dice_cuanto_ocupa_y_que_pesa_mas() {
    let msg = parse(&with_body(&"\n".repeat(4000))).expect_err("no cabe");
    assert!(msg.contains("8192"), "{msg}");
    assert!(
        msg.contains("`body`") && msg.contains("4000 bytes"),
        "{msg}"
    );
    assert!(msg.contains("destinatarios"), "{msg}");
}

#[test]
fn describe_falla_cerrado_con_un_correo_que_parse_nunca_dejaria_pasar() {
    let grande = Mail::for_test(&["a@b.com"], &[], "s", &"\n".repeat(5000));
    let r = describe(
        &Action::Gmail(GmailAction::Send(grande)),
        &Risk::Confirm(Reason::External),
        "",
    );
    assert_eq!(
        r.err(),
        Some(crate::policy::approval::DescribeError::TooLong)
    );
}

#[test]
fn el_debug_de_un_correo_no_lleva_el_cuerpo() {
    let m = Mail::for_test(&["a@b.com"], &["c@d.com"], "Asunto", "CUERPO-SECRETO");
    let shown = format!("{:?}", Action::Gmail(GmailAction::Send(m)));
    assert!(!shown.contains("CUERPO-SECRETO"), "{shown}");
    for needle in ["a@b.com", "c@d.com", "Asunto"] {
        assert!(shown.contains(needle), "{shown}");
    }
}

// ---------------------------------------------------------------- MC-05: listar y leer (RF-07.16)

fn list(query: Value) -> Value {
    json!({ "action": "list", "query": query })
}

fn read(id: &str) -> Value {
    json!({ "action": "read", "id": id })
}

#[test]
fn listar_sin_query_o_con_query_vacia_deja_la_bandeja_al_demonio() {
    for args in [
        json!({ "action": "list" }),
        list(Value::Null),
        list(json!("")),
    ] {
        assert_eq!(
            parse(&args),
            Ok(Action::Gmail(GmailAction::List { query: None })),
            "{args}"
        );
    }
}

#[test]
fn listar_con_query_la_pasa_tal_cual_hasta_200_caracteres() {
    for q in ["from:ana newer_than:2d", &"ñ".repeat(200)] {
        assert_eq!(
            parse(&list(json!(q))),
            Ok(Action::Gmail(GmailAction::List {
                query: Some(q.to_owned())
            })),
        );
    }
}

#[test]
fn una_query_larga_con_control_o_bidi_o_que_no_es_texto_se_rechaza() {
    for malo in [
        json!("x".repeat(201)),
        json!("a\nb"),
        json!("a\u{0}b"),
        json!("a\u{202e}b"),
        json!(5),
        json!(["a"]),
    ] {
        let msg = parse(&list(malo.clone())).expect_err(&malo.to_string());
        assert!(msg.contains("`query`"), "{malo}: {msg}");
    }
}

#[test]
fn listar_y_leer_rechazan_los_campos_de_envio_y_los_ajenos() {
    for (k, v) in [
        ("to", json!(["a@b.com"])),
        ("body", json!("x")),
        ("subject", json!("x")),
        ("id", json!("abc")),
    ] {
        let mut args = json!({ "action": "list" });
        args[k] = v;
        let msg = parse(&args).expect_err(k);
        assert!(msg.contains(&format!("`{k}`")), "list {k}: {msg}");
    }
    for (k, v) in [
        ("query", json!("x")),
        ("to", json!(["a@b.com"])),
        ("cc", json!([])),
    ] {
        let mut args = read("abc123");
        args[k] = v;
        let msg = parse(&args).expect_err(k);
        assert!(msg.contains(&format!("`{k}`")), "read {k}: {msg}");
    }
}

#[test]
fn leer_con_un_id_valido_lo_pasa_y_con_uno_raro_se_rechaza() {
    for id in ["18c3f0a1b2c3d4e5", "a-B_9", &"a".repeat(128)] {
        assert_eq!(
            parse(&read(id)),
            Ok(Action::Gmail(GmailAction::Read { id: id.to_owned() })),
            "{id}"
        );
    }
    for malo in [
        "",
        "a b",
        "../x",
        "a/b",
        "a?b=c",
        "a\n",
        "ñandú",
        &"a".repeat(129),
    ] {
        let msg = parse(&read(malo)).expect_err(malo);
        assert!(msg.contains("`id`"), "{malo:?}: {msg}");
    }
    assert!(parse(&json!({ "action": "read" })).is_err(), "sin id");
    assert!(
        parse(&json!({ "action": "read", "id": 7 })).is_err(),
        "id no es texto"
    );
}

/// RF-05: listar y leer son de solo lectura (sin aprobación), con la conversación limpia o
/// contaminada; lo que sí hacen es contaminarla (lo prueba `tests/turn.rs`).
#[test]
fn listar_y_leer_no_piden_aprobacion_limpios_ni_contaminados() {
    for args in [list(json!("x")), read("abc123")] {
        let action = parse(&args).expect("válida");
        for tainted in [false, true] {
            let env = PolicyEnv { tainted, ..env() };
            assert_eq!(
                crate::policy::risk::classify(&action, &env),
                Risk::Allow,
                "{args} tainted={tainted}"
            );
        }
    }
}

// ================================================================ MC-06: responder y borradores

const ORIGINAL: &str = "18c3f0a1b2c3d4e5";

fn reply(id: &str, body: &str) -> Value {
    json!({ "action": "reply", "id": id, "body": body })
}

fn draft(to: Value, subject: &str, body: &str) -> Value {
    json!({ "action": "draft", "to": to, "subject": subject, "body": body })
}

/// `reply` solo lleva el id del original y el cuerpo; el destinatario y el asunto no se piden.
#[test]
fn responder_se_analiza_con_solo_id_y_cuerpo_y_sin_plan() {
    assert_eq!(
        parse(&reply(ORIGINAL, "Gracias,\n\n  hasta el lunes")),
        Ok(Action::Gmail(GmailAction::Reply(Reply::for_test(
            ORIGINAL,
            "Gracias,\n\n  hasta el lunes"
        ))))
    );
}

/// El modelo no elige a quién se responde: `to`, `cc`, `subject` o `bcc` con valor se rechazan, y
/// vacíos o nulos (un esquema relleno entero) cuentan como ausentes.
#[test]
fn responder_rechaza_to_cc_asunto_y_bcc_del_modelo_pero_no_si_vienen_vacios() {
    for (k, v) in [
        ("to", json!(["otro@b.com"])),
        ("cc", json!(["otro@b.com"])),
        ("subject", json!("Re: algo")),
        ("bcc", json!(["oculto@b.com"])),
    ] {
        let mut args = reply(ORIGINAL, "b");
        args[k] = v;
        let msg = parse(&args).expect_err(k);
        assert!(msg.contains(&format!("`{k}`")), "{k}: {msg}");
    }
    let mut vacios = reply(ORIGINAL, "b");
    vacios["subject"] = json!("");
    vacios["to"] = Value::Null;
    assert!(parse(&vacios).is_ok());
}

#[test]
fn responder_pide_un_id_valido_y_un_cuerpo() {
    for id in [
        "",
        "a b",
        "../x",
        "a\r\nBcc: x@y.com",
        &"a".repeat(129),
        "ñ",
    ] {
        assert!(parse(&reply(id, "b")).is_err(), "id {id:?}");
    }
    assert!(parse(&json!({ "action": "reply", "body": "b" })).is_err());
    assert!(parse(&json!({ "action": "reply", "id": ORIGINAL })).is_err());
    assert!(parse(&reply(ORIGINAL, &"x".repeat(4097))).is_err());
    assert!(parse(&reply(ORIGINAL, &"x".repeat(4096))).is_ok());
    for malo in ["a\u{0}b", "a\u{202e}b", "a\rb"] {
        assert!(parse(&reply(ORIGINAL, malo)).is_err(), "{malo:?}");
    }
}

/// D-43 / decisión 4: el `Para`, el asunto y los avisos se conocen después, así que `parse` deja un
/// margen fijo, calculado para el peor caso (`REPLY_MARGIN`), y el modelo recibe el error útil, no un
/// `TooLong`. La frontera es exacta: el cuerpo más largo que cabe pasa y una línea más no.
#[test]
fn responder_deja_el_margen_del_peor_caso_para_las_lineas_que_pone_la_preparacion() {
    // Sin `Para` ni asunto: lo que `parse` mide antes de saberlos.
    let shown = |n: usize| approval_len(&Mail::for_test(&[], &[], "", &"a\n".repeat(n)));
    let fits = (1..=2048)
        .rev()
        .find(|n| shown(*n) + REPLY_MARGIN <= MAX_ACTION_BYTES)
        .expect("n");
    assert!(parse(&reply(ORIGINAL, &"a\n".repeat(fits))).is_ok());
    let msg = parse(&reply(ORIGINAL, &"a\n".repeat(fits + 1))).expect_err("sin margen");
    assert!(msg.contains("no cabe en la ventana de aprobación"), "{msg}");
}

/// A3: con el cuerpo más largo que acepta `parse` y el plan del peor caso (direcciones de 254 bytes,
/// asunto de 200 caracteres de 4 bytes y los dos avisos), `describe` no da `TooLong`.
#[test]
fn el_peor_caso_de_una_respuesta_cabe_en_la_ventana() {
    let largest = |unit: &str| {
        (1..=4096)
            .rev()
            .map(|n| unit.repeat(n))
            .find(|body| parse(&reply(ORIGINAL, body)).is_ok())
            .expect("algún cuerpo cabe")
    };
    let to = format!("{}@ejemplo.com", "a".repeat(254 - "@ejemplo.com".len()));
    let from = format!("{}@ejemplo.com", "b".repeat(254 - "@ejemplo.com".len()));
    assert_eq!((to.len(), from.len()), (254, 254));
    let subject = format!("Re: {}", "\u{1d11e}".repeat(196));
    for body in [largest("a\n"), largest("\\"), largest("   x\n")] {
        let plan = ReplyPlan::for_test(
            ORIGINAL,
            &to,
            &subject,
            "17aa00bb11cc22dd",
            None,
            &[],
            Some(&from),
        );
        let a = Action::Gmail(GmailAction::Reply(
            Reply::for_test(ORIGINAL, &body).with_plan(plan),
        ));
        let got = describe(&a, &Risk::Confirm(Reason::External), "");
        assert!(
            got.is_ok(),
            "{} bytes de cuerpo: {:?}",
            body.len(),
            got.err()
        );
    }
}

/// Decisión 3: `draft` es `to` + `subject` + `body`, sin `id`.
#[test]
fn un_borrador_se_analiza_con_to_asunto_y_cuerpo_y_no_admite_id() {
    assert_eq!(
        parse(&draft(json!(["a@b.com"]), "Asunto", "Cuerpo")),
        Ok(Action::Gmail(GmailAction::Draft(Mail::for_test(
            &["a@b.com"],
            &[],
            "Asunto",
            "Cuerpo"
        ))))
    );
    let mut con_id = draft(json!(["a@b.com"]), "s", "b");
    con_id["id"] = json!(ORIGINAL);
    assert!(parse(&con_id).expect_err("id").contains("`id`"));
}

/// Un borrador pasa por la misma validación que un envío: mismas direcciones, asunto y cuerpo.
#[test]
fn un_borrador_valida_igual_que_un_envio() {
    // Control: lo válido se acepta; si no, los rechazos de abajo no probarían nada.
    assert!(parse(&draft(json!(["a@b.com"]), "s", "b")).is_ok());
    for args in [
        draft(json!(["Ana <a@b.com>"]), "s", "b"),
        draft(json!(["a@b.com\r\nBcc: x@y.com"]), "s", "b"),
        draft(json!([]), "s", "b"),
        draft(json!(["a@b.com"]), "uno\r\nBcc: x@y.com", "b"),
        draft(json!(["a@b.com"]), "s", &"x".repeat(4097)),
        draft(json!(["a@b.com"]), "s", "a\u{202e}b"),
        json!({ "action": "draft", "to": ["a@b.com"], "body": "b" }),
    ] {
        assert!(parse(&args).is_err(), "{args}");
    }
    let a = parse(&draft(json!(numbered(11, "u")), "s", "b"));
    assert!(a.is_err(), "más de 10 destinatarios");
}

/// RF-08.3: ni el `Debug` de la acción ni el de su plan llevan el cuerpo.
#[test]
fn el_debug_de_una_respuesta_no_lleva_el_cuerpo() {
    let r = GmailAction::Reply(Reply::for_test(ORIGINAL, "SECRETO-DEL-CUERPO"));
    let shown = format!("{r:?}");
    assert!(!shown.contains("SECRETO"), "{shown}");
    assert!(shown.contains(ORIGINAL), "{shown}");
}

/// Falla cerrado: una respuesta sin preparar no se puede describir (no hay a quién va).
#[test]
fn describir_una_respuesta_sin_preparar_falla_cerrado() {
    let action = parse(&reply(ORIGINAL, "b")).expect("válida");
    assert!(matches!(
        describe(&action, &Risk::Confirm(Reason::External), ""),
        Err(crate::policy::approval::DescribeError::NotPrepared)
    ));
}

// ---------------------------------------------------------------- AR-04a

#[test]
fn gmail_send_without_subject_says_subject_and_body() {
    for action in ["send", "draft"] {
        let msg = parse(&json!({"action": action, "to": ["a@b.com"], "query": "hola"}))
            .expect_err("sin asunto");
        assert!(msg.contains("`subject`") && msg.contains("`body`"), "{msg}");
        assert!(msg.contains("query") && !msg.contains("hola"), "{msg}");
    }
}

#[test]
fn gmail_to_bare_number_is_an_error() {
    let msg = parse(&ok_with_to(json!(5))).expect_err("un número no es una dirección");
    assert!(msg.contains("`to`"), "{msg}");
}

#[test]
fn gmail_to_single_address_string_is_a_one_item_list() {
    for action in ["send", "draft"] {
        let args = json!({"action": action, "to": "ana@ejemplo.com", "cc": "c@d.org",
                          "subject": "s", "body": "b"});
        let got = parse(&args).expect("una sola dirección vale");
        let (Action::Gmail(GmailAction::Send(mail)) | Action::Gmail(GmailAction::Draft(mail))) =
            &got
        else {
            panic!("{got:?}");
        };
        assert_eq!(mail.to(), ["ana@ejemplo.com"]);
        assert_eq!(mail.cc(), ["c@d.org"]);
    }
    // Lo que se aprueba (RF-05) enseña el destinatario real.
    let got = parse(&ok_with_to(json!("ana@ejemplo.com"))).expect("vale");
    let text = describe(&got, &Risk::Confirm(Reason::External), "").expect("cabe");
    assert!(text.detail().contains("ana@ejemplo.com"), "{text:?}");
    // Y el `cc` dado como cadena también se enseña.
    let args = json!({"action": "send", "to": "ana@ejemplo.com", "cc": "c@d.org",
                      "subject": "s", "body": "b"});
    let got = parse(&args).expect("vale");
    let text = describe(&got, &Risk::Confirm(Reason::External), "").expect("cabe");
    assert!(text.detail().contains("ana@ejemplo.com"), "{text:?}");
    assert!(text.detail().contains("c@d.org"), "{text:?}");
}

#[test]
fn gmail_to_comma_string_is_still_an_error() {
    for malo in [
        "a@b.com, c@d.com",
        "a@b.com,c@d.com",
        "a@b.com; c@d.com",
        "a@b.com c@d.com",
        "",
        "Ana <a@b.com>",
    ] {
        let msg = parse(&ok_with_to(json!(malo))).expect_err(malo);
        assert!(msg.contains(r#"["ana@ejemplo.com"]"#), "{msg}");
    }
}
