//! MB-09 (RF-06.7, RF-05, ADR-45): «Buscar voces», «Descargar» y «Eliminar» de la pestaña Voz,
//! partes puras. CONTRATO en `dayana_ui`:
//!   type CatalogVoice = (String, String, u64)            // (clave, etiqueta, bytes)
//!   catalog_rows(&[CatalogVoice], installed: &[String]) -> Vec<CatalogVoice>
//!   size_text(u64) -> String                              // «512 bytes», «63,2 MB»
//!   delete_enabled(selected, configured: &str, installed: &[String], busy: bool) -> bool
//!   catalog_error_text(&zbus::Result<Vec<CatalogVoice>>) / download_error_text(&zbus::Result<()>)
//!     / delete_error_text(&zbus::Result<()>) -> Option<&'static str>   (texto fijo; `Ok` -> None)
//!   VoiceOps (Idle | Confirming(key) | Working) con `step(VoiceEvent) -> Option<VoiceEffect>`.
//!   response_event(&str) -> VoiceEvent                   // solo «delete» confirma
//!   catalog_notice(total, shown: usize) -> Option<&'static str>
#![cfg(target_os = "linux")]

use dayana_ui::{
    CatalogVoice, VoiceEffect, VoiceEvent, VoiceOps, catalog_error_text, catalog_notice,
    catalog_rows, delete_enabled, delete_error_text, download_error_text, response_event,
    size_text,
};
use zbus::fdo::Error as Fdo;

const SECRET: &str = "clave-secreta-del-demonio";

fn fdo_err<T>(e: Fdo) -> zbus::Result<T> {
    Err(zbus::Error::FDO(Box::new(e)))
}

/// El error que da zbus por el bus a una respuesta de error con `name` (como `preview_voice.rs`).
#[allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje
fn method_error<T>(name: &str, detail: &str) -> zbus::Result<T> {
    let call = zbus::Message::method_call("/", "VoiceCatalog")
        .destination(":1.2")
        .build(&())
        .expect("llamada");
    Err(zbus::Message::error(&call.header(), name)
        .build(&detail)
        .expect("respuesta de error")
        .into())
}

fn voice(key: &str, bytes: u64) -> CatalogVoice {
    (key.to_owned(), format!("Etiqueta de {key}"), bytes)
}

fn strings(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| (*s).to_owned()).collect()
}

// --- catalog_rows ---------------------------------------------------------------------------

#[test]
fn catalog_rows_drops_installed_and_invalid_keys_keeping_order_and_size() {
    let catalog = vec![
        voice("es_ES-a", 10),
        voice("es_ES-b", 20),
        voice("../malo", 30),
        voice("es_ES-c", 40),
        voice("", 50),
        voice("con espacio", 60),
    ];
    let rows = catalog_rows(&catalog, &strings(&["es_ES-b"]));
    assert_eq!(rows, vec![voice("es_ES-a", 10), voice("es_ES-c", 40)]);
}

#[test]
fn catalog_rows_is_empty_when_everything_is_installed_or_there_is_nothing() {
    let catalog = vec![voice("es_ES-a", 1), voice("es_ES-b", 2)];
    assert!(catalog_rows(&catalog, &strings(&["es_ES-b", "es_ES-a", "otra"])).is_empty());
    assert!(catalog_rows(&[], &[]).is_empty());
}

// --- size_text ------------------------------------------------------------------------------

#[test]
fn size_text_gives_bytes_below_a_megabyte_and_megabytes_above() {
    assert_eq!(size_text(0), "0 bytes");
    assert_eq!(size_text(512), "512 bytes");
    assert_eq!(size_text(999_999), "999999 bytes");
    assert_eq!(size_text(1_000_000), "1,0 MB");
    assert_eq!(size_text(63_201_294), "63,2 MB");
    // Un valor enorme no desborda ni entra en pánico.
    assert_eq!(size_text(u64::MAX), "18446744073709,6 MB");
}

// --- delete_enabled -------------------------------------------------------------------------

#[test]
fn delete_is_enabled_only_for_an_installed_voice_other_than_the_configured_one() {
    let installed = strings(&["es_ES-a", "es_ES-b"]);
    assert!(delete_enabled("es_ES-b", "es_ES-a", &installed, false));
    assert!(
        !delete_enabled("es_ES-a", "es_ES-a", &installed, false),
        "la configurada"
    );
    assert!(
        !delete_enabled("es_ES-z", "es_ES-a", &installed, false),
        "no instalada"
    );
    assert!(
        !delete_enabled("es_ES-b", "es_ES-a", &installed, true),
        "con una operación en curso"
    );
    assert!(
        !delete_enabled("", "es_ES-a", &installed, false),
        "sin selección"
    );
}

// --- VoiceOps -------------------------------------------------------------------------------

fn click(k: &str) -> VoiceEvent {
    VoiceEvent::ClickDelete(k.to_owned())
}

#[test]
fn a_confirmed_delete_sends_the_key_captured_at_the_click() {
    let mut ops = VoiceOps::default();
    assert_eq!(
        ops.step(click("a")),
        Some(VoiceEffect::AskConfirm("a".into()))
    );
    assert_eq!(ops, VoiceOps::Confirming("a".into()));
    assert_eq!(
        ops.step(VoiceEvent::Confirm),
        Some(VoiceEffect::SendDelete("a".into()))
    );
    assert_eq!(ops, VoiceOps::Working);
    assert_eq!(ops.step(VoiceEvent::Done), None);
    assert_eq!(ops, VoiceOps::Idle);
}

#[test]
fn another_click_while_confirming_does_not_change_the_captured_key() {
    let mut ops = VoiceOps::default();
    ops.step(click("a"));
    assert_eq!(ops.step(click("b")), None);
    assert_eq!(
        ops.step(VoiceEvent::Confirm),
        Some(VoiceEffect::SendDelete("a".into()))
    );
}

#[test]
fn cancel_and_a_loose_confirm_never_delete_and_a_second_confirm_does_not_repeat() {
    let mut ops = VoiceOps::default();
    assert_eq!(
        ops.step(VoiceEvent::Confirm),
        None,
        "Confirm suelto en Idle"
    );
    ops.step(click("a"));
    assert_eq!(ops.step(VoiceEvent::Cancel), None);
    assert_eq!(ops, VoiceOps::Idle);
    assert_eq!(ops.step(VoiceEvent::Confirm), None, "Confirm tras cancelar");
    ops.step(click("a"));
    assert!(ops.step(VoiceEvent::Confirm).is_some());
    assert_eq!(ops.step(VoiceEvent::Confirm), None, "segundo Confirm");
    assert_eq!(
        ops.step(click("b")),
        None,
        "con una operación en curso no se pide otra"
    );
}

/// Todas las secuencias de hasta 4 eventos: un `SendDelete(k)` solo sale al `Confirm` que sigue
/// a un `AskConfirm(k)` ya emitido y no cancelado, una sola vez por cada pregunta.
#[test]
fn send_delete_never_comes_without_a_confirm_after_the_click_for_every_short_sequence() {
    let alphabet = [
        click("a"),
        click("b"),
        VoiceEvent::Confirm,
        VoiceEvent::Cancel,
        VoiceEvent::Done,
    ];
    let mut checked = 0;
    let mut seqs: Vec<Vec<VoiceEvent>> = vec![vec![]];
    for _ in 0..4 {
        let mut next = Vec::new();
        for seq in &seqs {
            for e in &alphabet {
                let mut s = seq.clone();
                s.push(e.clone());
                next.push(s);
            }
        }
        seqs = next;
        for seq in &seqs {
            let mut ops = VoiceOps::default();
            let mut asked: Option<String> = None;
            for e in seq {
                let effect = ops.step(e.clone());
                match (&effect, e) {
                    (Some(VoiceEffect::AskConfirm(k)), VoiceEvent::ClickDelete(c)) => {
                        assert_eq!(k, c, "{seq:?}");
                        assert!(asked.is_none(), "dos preguntas a la vez: {seq:?}");
                        asked = Some(k.clone());
                    }
                    (Some(VoiceEffect::SendDelete(k)), VoiceEvent::Confirm) => {
                        assert_eq!(
                            asked.take().as_ref(),
                            Some(k),
                            "sin pregunta previa: {seq:?}"
                        );
                    }
                    (None, VoiceEvent::Cancel) => asked = None,
                    (None, _) => {}
                    (other, e) => panic!("efecto {other:?} inesperado ante {e:?} en {seq:?}"),
                }
            }
            checked += 1;
        }
    }
    assert_eq!(checked, 5 + 25 + 125 + 625);
}

// --- Eliminar pasa siempre por el diálogo -----------------------------------------------------

#[test]
fn only_the_delete_response_of_the_dialog_confirms() {
    assert_eq!(response_event("delete"), VoiceEvent::Confirm);
    assert_eq!(response_event("cancel"), VoiceEvent::Cancel);
    assert_eq!(response_event(""), VoiceEvent::Cancel);
    assert_eq!(response_event("Delete"), VoiceEvent::Cancel, "otra cadena");
}

const VOICE_TAB: &str = include_str!("../src/window/settings/voice.rs");

#[test]
fn delete_voice_is_ordered_only_from_the_send_delete_arm() {
    assert_eq!(
        VOICE_TAB.matches("Order::DeleteVoice").count(),
        1,
        "`Order::DeleteVoice` debe salir de un solo sitio"
    );
    let arm = VOICE_TAB.find("Some(VoiceEffect::SendDelete(key)) => {");
    let order = VOICE_TAB.find("Order::DeleteVoice");
    let (Some(arm), Some(order)) = (arm, order) else {
        panic!("falta el brazo `SendDelete` o la orden de borrar");
    };
    assert!(
        arm < order,
        "la orden de borrar va dentro del brazo `SendDelete`"
    );
    // Entre la cabecera del brazo y la orden no empieza otro brazo ni otra función.
    let between = &VOICE_TAB[arm + "Some(VoiceEffect::SendDelete(key)) =>".len()..order];
    assert!(
        !between.contains("=>") && !between.contains("fn "),
        "la orden de borrar no está en el brazo `SendDelete`: {between:?}"
    );
}

#[test]
fn the_window_never_confirms_by_itself_only_through_response_event() {
    assert!(
        !VOICE_TAB.contains("VoiceEvent::Confirm"),
        "el `Confirm` solo sale de `response_event`"
    );
    assert_eq!(
        VOICE_TAB.matches("response_event(").count(),
        1,
        "la respuesta del AdwAlertDialog pasa por `response_event`"
    );
}

// --- catalog_notice ---------------------------------------------------------------------------

#[test]
fn catalog_notice_tells_an_empty_catalog_from_nothing_new() {
    assert_eq!(catalog_notice(0, 0), Some("El catálogo no trae voces."));
    assert_eq!(
        catalog_notice(3, 0),
        Some("No hay voces nuevas para descargar.")
    );
    assert_eq!(catalog_notice(3, 2), None);
    assert_eq!(catalog_notice(1, 1), None);
}

// --- Tablas de error --------------------------------------------------------------------------

const CATALOG_BUSY: &str = "Ya hay una búsqueda en curso; espera un momento.";
const CATALOG_SLOW: &str = "El catálogo tardó demasiado; inténtalo otra vez.";
const CATALOG_OTHER: &str = "No se pudo consultar el catálogo; revisa la conexión.";
const DOWNLOAD_BAD: &str = "Esa voz no es válida.";
const DOWNLOAD_BUSY: &str =
    "Ahora no puedo descargar: hay otra descarga en curso o Dayana está ocupada.";
const DOWNLOAD_SLOW: &str = "Dayana no contestó a tiempo; puede que la descarga siga.";
const DOWNLOAD_OTHER: &str = "No se pudo descargar la voz.";
const DELETE_BAD: &str = "Esa voz no es válida.";
const DELETE_BUSY: &str = "Ahora no puedo borrar: Dayana está ocupada.";
const DELETE_SLOW: &str = "Dayana no contestó a tiempo; puede que sí se haya borrado.";
const DELETE_OTHER: &str = "No se pudo borrar la voz.";

const FDO_NAME: &str = "org.freedesktop.DBus.Error.";

fn cases(
    limits: &'static str,
    invalid: &'static str,
    no_reply: &'static str,
    other: &'static str,
) -> [(&'static str, &'static str); 6] {
    [
        ("LimitsExceeded", limits),
        ("InvalidArgs", invalid),
        ("NoReply", no_reply),
        ("Timeout", no_reply),
        ("AccessDenied", other),
        ("Failed", other),
    ]
}

fn fdo_of(name: &str) -> Fdo {
    match name {
        "LimitsExceeded" => Fdo::LimitsExceeded(SECRET.into()),
        "InvalidArgs" => Fdo::InvalidArgs(SECRET.into()),
        "NoReply" => Fdo::NoReply(SECRET.into()),
        "Timeout" => Fdo::Timeout(SECRET.into()),
        "AccessDenied" => Fdo::AccessDenied(SECRET.into()),
        _ => Fdo::Failed(SECRET.into()),
    }
}

#[test]
fn catalog_errors_have_fixed_texts_and_never_the_daemons() {
    let ok: zbus::Result<Vec<CatalogVoice>> = Ok(vec![]);
    assert_eq!(catalog_error_text(&ok), None);
    // El catálogo no tiene «valores no válidos»: `InvalidArgs` cae en el texto general.
    let table = [
        ("LimitsExceeded", CATALOG_BUSY),
        ("InvalidArgs", CATALOG_OTHER),
        ("NoReply", CATALOG_SLOW),
        ("Timeout", CATALOG_SLOW),
        ("AccessDenied", CATALOG_OTHER),
        ("Failed", CATALOG_OTHER),
    ];
    for (name, want) in table {
        assert_eq!(
            catalog_error_text(&fdo_err(fdo_of(name))),
            Some(want),
            "{name}"
        );
        let bus = method_error(&format!("{FDO_NAME}{name}"), SECRET);
        assert_eq!(catalog_error_text(&bus), Some(want), "bus {name}");
    }
    let other = method_error("org.example.Error.Oops", SECRET);
    assert_eq!(catalog_error_text(&other), Some(CATALOG_OTHER));
    let failure: zbus::Result<Vec<CatalogVoice>> = Err(zbus::Error::Failure(SECRET.into()));
    assert_eq!(catalog_error_text(&failure), Some(CATALOG_OTHER));
}

#[test]
fn download_errors_have_fixed_texts_and_never_the_daemons() {
    assert_eq!(download_error_text(&Ok(())), None);
    for (name, want) in cases(DOWNLOAD_BUSY, DOWNLOAD_BAD, DOWNLOAD_SLOW, DOWNLOAD_OTHER) {
        assert_eq!(
            download_error_text(&fdo_err(fdo_of(name))),
            Some(want),
            "{name}"
        );
        let bus = method_error(&format!("{FDO_NAME}{name}"), SECRET);
        assert_eq!(download_error_text(&bus), Some(want), "bus {name}");
    }
    assert_eq!(
        download_error_text(&method_error("org.example.Error.Oops", SECRET)),
        Some(DOWNLOAD_OTHER)
    );
    assert_eq!(
        download_error_text(&Err(zbus::Error::Failure(SECRET.into()))),
        Some(DOWNLOAD_OTHER)
    );
}

#[test]
fn delete_errors_have_fixed_texts_and_never_the_daemons() {
    assert_eq!(delete_error_text(&Ok(())), None);
    for (name, want) in cases(DELETE_BUSY, DELETE_BAD, DELETE_SLOW, DELETE_OTHER) {
        assert_eq!(
            delete_error_text(&fdo_err(fdo_of(name))),
            Some(want),
            "{name}"
        );
        let bus = method_error(&format!("{FDO_NAME}{name}"), SECRET);
        assert_eq!(delete_error_text(&bus), Some(want), "bus {name}");
    }
    assert_eq!(
        delete_error_text(&method_error("org.example.Error.Oops", SECRET)),
        Some(DELETE_OTHER)
    );
    assert_eq!(
        delete_error_text(&Err(zbus::Error::Failure(SECRET.into()))),
        Some(DELETE_OTHER)
    );
}

#[test]
fn no_error_text_ever_contains_the_daemons_text() {
    for t in [
        CATALOG_BUSY,
        CATALOG_SLOW,
        CATALOG_OTHER,
        DOWNLOAD_BAD,
        DOWNLOAD_BUSY,
        DOWNLOAD_SLOW,
        DOWNLOAD_OTHER,
        DELETE_BAD,
        DELETE_BUSY,
        DELETE_SLOW,
        DELETE_OTHER,
    ] {
        assert!(!t.contains(SECRET));
    }
}
