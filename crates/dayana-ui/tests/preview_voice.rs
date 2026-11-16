//! MB-07c (RF-06.7, ADR-45): el botón ▶ «Escuchar» de la pestaña Voz, partes puras.
//! CONTRATO en `dayana_ui`:
//!   preview_args(voice: &str, shown: (f64, f64, f64)) -> (String, f64, f64, f64)
//!     voz y valores tal como están en la pestaña; uno no finito se cambia por el de `SPEECH_DEFAULT`.
//!   preview_error_text(result: &zbus::Result<()>) -> Option<&'static str>
//!     `Ok` no avisa; el resto, un texto fijo (nunca el del demonio).

use dayana_ui::{SPEECH_DEFAULT, preview_args, preview_error_text};
use zbus::fdo::Error as Fdo;

fn fdo_err(e: Fdo) -> zbus::Result<()> {
    Err(zbus::Error::FDO(Box::new(e)))
}

#[test]
fn preview_uses_the_values_shown_even_if_unsaved() {
    let (v, l, n, w) = preview_args("es_ES-voz", (1.3, 0.5, 0.2));
    assert_eq!((v.as_str(), l, n, w), ("es_ES-voz", 1.3, 0.5, 0.2));
}

#[test]
fn preview_falls_back_to_the_default_of_a_value_not_set() {
    let (l0, n0, w0) = SPEECH_DEFAULT;
    let (_, l, n, w) = preview_args("v", (f64::NAN, f64::INFINITY, f64::NEG_INFINITY));
    assert_eq!((l, n, w), (l0, n0, w0));
    // Solo cambia el que no es finito.
    let (_, l, n, w) = preview_args("v", (f64::NAN, 0.5, 0.6));
    assert_eq!((l, n, w), (l0, 0.5, 0.6));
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
