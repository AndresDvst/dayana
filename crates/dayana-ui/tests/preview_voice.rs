//! MB-07c (RF-06.7, ADR-45): el botón ▶ «Escuchar» de la pestaña Voz, partes puras.
//! CONTRATO en `dayana_ui`:
//!   preview_args(voice: &str, shown: (f64, f64, f64)) -> (String, f64, f64, f64)
//!     voz y valores tal como están en la pestaña, sin cambiarlos y en orden.
//!   preview_error_text(result: &zbus::Result<()>) -> Option<&'static str>
//!     `Ok` no avisa; el resto, un texto fijo (nunca el del demonio).
//!   is_preview_error(shown: &str) -> bool
//!     si el aviso que se ve es uno de esos textos fijos (una muestra que va bien lo borra).
#![cfg(target_os = "linux")]

use dayana_ui::{is_preview_error, preview_args, preview_error_text};
use zbus::fdo::Error as Fdo;

fn fdo_err(e: Fdo) -> zbus::Result<()> {
    Err(zbus::Error::FDO(Box::new(e)))
}

/// El error que da zbus por el bus a una respuesta de error con `name`, como lo recibe la
/// ventana del demonio (igual que `method_error` de `window_view.rs`).
#[allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje
fn method_error(name: &str, detail: &str) -> zbus::Result<()> {
    let call = zbus::Message::method_call("/", "PreviewVoice")
        .destination(":1.2")
        .build(&())
        .expect("llamada");
    Err(zbus::Message::error(&call.header(), name)
        .build(&detail)
        .expect("respuesta de error")
        .into())
}

#[test]
fn preview_passes_the_values_shown_as_they_are_and_in_order() {
    let (v, l, n, w) = preview_args("es_ES-voz", (1.3, 0.5, 0.2));
    assert_eq!((v.as_str(), l, n, w), ("es_ES-voz", 1.3, 0.5, 0.2));
    // Sin sustituir nada: lo que no sirva lo rechaza el demonio.
    let (_, l, n, w) = preview_args("v", (f64::INFINITY, -1.0, 9.0));
    assert_eq!((l, n, w), (f64::INFINITY, -1.0, 9.0));
}

#[test]
fn preview_errors_have_fixed_texts_and_never_the_daemons() {
    const SECRET: &str = "clave-secreta-del-demonio";
    assert_eq!(preview_error_text(&Ok(())), None);
    let busy = fdo_err(Fdo::LimitsExceeded(SECRET.into()));
    assert_eq!(
        preview_error_text(&busy),
        Some("Ahora no puedo: estoy hablando, en una reunión o con el micrófono sin audio.")
    );
    let invalid = fdo_err(Fdo::InvalidArgs(SECRET.into()));
    assert_eq!(
        preview_error_text(&invalid),
        Some("Esa voz o esos valores no son válidos.")
    );
    for other in [
        fdo_err(Fdo::AccessDenied(SECRET.into())),
        fdo_err(Fdo::Failed(SECRET.into())),
        fdo_err(Fdo::NoReply(SECRET.into())),
        Err(zbus::Error::Failure(SECRET.into())),
    ] {
        assert_eq!(
            preview_error_text(&other),
            Some("No se pudo reproducir la muestra.")
        );
    }
}

#[test]
fn preview_errors_from_the_bus_have_their_fixed_texts() {
    const SECRET: &str = "clave-secreta-del-demonio";
    for (name, want) in [
        (
            "org.freedesktop.DBus.Error.LimitsExceeded",
            "Ahora no puedo: estoy hablando, en una reunión o con el micrófono sin audio.",
        ),
        (
            "org.freedesktop.DBus.Error.InvalidArgs",
            "Esa voz o esos valores no son válidos.",
        ),
        (
            "org.freedesktop.DBus.Error.AccessDenied",
            "No se pudo reproducir la muestra.",
        ),
        (
            "org.example.Error.Oops",
            "No se pudo reproducir la muestra.",
        ),
    ] {
        assert_eq!(
            preview_error_text(&method_error(name, SECRET)),
            Some(want),
            "{name}"
        );
    }
}

#[test]
fn only_a_preview_error_is_cleared_by_a_good_preview() {
    for e in [
        method_error("org.freedesktop.DBus.Error.LimitsExceeded", "x"),
        method_error("org.freedesktop.DBus.Error.InvalidArgs", "x"),
        method_error("org.freedesktop.DBus.Error.Failed", "x"),
    ] {
        let Some(text) = preview_error_text(&e) else {
            panic!("un error debe avisar");
        };
        assert!(is_preview_error(text), "{text}");
    }
    // Los avisos de Guardar o Aplicar, o ninguno, se quedan.
    for kept in ["", "Guardado; se aplicará al arrancar Dayana", "Guardado"] {
        assert!(!is_preview_error(kept), "{kept}");
    }
}
