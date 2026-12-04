// En pruebas, un fallo de preparación debe abortar con mensaje.
#![allow(clippy::expect_used, clippy::unwrap_used)]

//! W-12a tanda A: `open_others`, los avisos y la heurística de OneDrive. Todo puro: sin audio ni red.

use std::cell::Cell;
use std::io;
use std::path::Path;

use super::*;

/// Una fuente cualquiera: lo que importa es qué apertura se usó.
#[derive(Debug, PartialEq, Eq)]
enum Fake {
    App,
    System,
}

#[test]
fn a_valid_pid_opens_the_app_and_never_the_system() {
    let system_calls = Cell::new(0);
    let opened = open_others(
        Some(4242),
        |pid| {
            assert_eq!(pid, 4242, "se abre justo el PID dado");
            Ok(Fake::App)
        },
        || {
            system_calls.set(system_calls.get() + 1);
            Ok(Fake::System)
        },
    )
    .expect("abrir");
    assert_eq!(opened.scope, OthersScope::App(4242));
    assert_eq!(opened.source, Fake::App);
    assert_eq!(
        system_calls.get(),
        0,
        "con la app abierta no se toca el sistema"
    );
}

#[test]
fn a_failing_app_falls_back_to_the_whole_system_once() {
    let system_calls = Cell::new(0);
    let opened = open_others(
        Some(4242),
        |_| Err(io::Error::other("build anterior a 20348")),
        || {
            system_calls.set(system_calls.get() + 1);
            Ok(Fake::System)
        },
    )
    .expect("abrir");
    assert_eq!(opened.scope, OthersScope::WholeSystem);
    assert_eq!(opened.source, Fake::System);
    assert_eq!(system_calls.get(), 1);
}

#[test]
fn without_a_pid_it_goes_straight_to_the_whole_system() {
    let app_calls = Cell::new(0);
    let opened = open_others(
        None,
        |_| {
            app_calls.set(app_calls.get() + 1);
            Ok(Fake::App)
        },
        || Ok(Fake::System),
    )
    .expect("abrir");
    assert_eq!(opened.scope, OthersScope::WholeSystem);
    assert_eq!(app_calls.get(), 0);
}

#[test]
fn pid_zero_is_not_an_app() {
    let app_calls = Cell::new(0);
    let opened = open_others(
        Some(0),
        |_| {
            app_calls.set(app_calls.get() + 1);
            Ok(Fake::App)
        },
        || Ok(Fake::System),
    )
    .expect("abrir");
    assert_eq!(opened.scope, OthersScope::WholeSystem);
    assert_eq!(app_calls.get(), 0, "el PID 0 no se intenta abrir");
}

#[test]
fn if_both_fail_the_system_error_comes_out() {
    let err = open_others::<Fake>(
        Some(4242),
        |_| Err(io::Error::other("fallo de la app")),
        || {
            Err(io::Error::new(
                io::ErrorKind::NotFound,
                "sin salida de audio",
            ))
        },
    )
    .err()
    .expect("tiene que fallar");
    assert_eq!(err.kind(), io::ErrorKind::NotFound);
    assert!(err.to_string().contains("sin salida de audio"), "{err}");
}

#[test]
fn only_the_whole_system_has_a_notice() {
    assert_eq!(
        scope_notice(OthersScope::WholeSystem),
        Some(WHOLE_SYSTEM_TEXT)
    );
    assert_eq!(scope_notice(OthersScope::App(4242)), None);
}

#[test]
fn the_notice_texts_carry_no_paths_pids_or_format_markers() {
    for text in [WHOLE_SYSTEM_TEXT, ONEDRIVE_TEXT] {
        assert!(!text.is_empty());
        assert!(!text.contains('{') && !text.contains('}'), "{text}");
        assert!(!text.contains('/') && !text.contains('\\'), "{text}");
        assert!(!text.chars().any(|c| c.is_ascii_digit()), "{text}");
    }
}

#[test]
fn onedrive_is_detected_by_the_prefix_of_a_component() {
    for (path, expected) in [
        ("/home/u/OneDrive/Documents/Reuniones", true),
        ("/home/u/OneDrive - Empresa/Documentos/Reuniones", true),
        ("/home/u/onedrive/x", true),
        ("/home/u/Documents/Reuniones", false),
        // Solo cuenta el prefijo de un componente, no una coincidencia a mitad.
        ("/home/u/MiOneDrive/Reuniones", false),
    ] {
        assert_eq!(under_onedrive(Path::new(path)), expected, "{path}");
    }
}

#[cfg(windows)]
#[test]
fn onedrive_is_detected_in_a_windows_path() {
    assert!(under_onedrive(Path::new(
        r"C:\Users\u\OneDrive\Documents\Reuniones"
    )));
    assert!(!under_onedrive(Path::new(
        r"C:\Users\u\Documents\Reuniones"
    )));
}

/// Una ruta que solo se mira por sus componentes: no hace falta que exista.
const ONEDRIVE_DIR: &str = "/home/u/OneDrive - Empresa/Reuniones";

#[test]
fn outside_onedrive_there_is_no_notice_and_no_marker() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let marker = tmp.path().join("onedrive-avisado");
    assert!(!take_onedrive_notice(&marker, Path::new("/home/u/Documents/Reuniones")).expect("ok"));
    assert!(!marker.exists());
}

#[test]
fn under_onedrive_the_notice_is_given_once() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let marker = tmp.path().join("onedrive-avisado");
    assert!(take_onedrive_notice(&marker, Path::new(ONEDRIVE_DIR)).expect("primera"));
    assert!(marker.is_file(), "el marcador queda escrito");
    assert!(!take_onedrive_notice(&marker, Path::new(ONEDRIVE_DIR)).expect("segunda"));
}

#[test]
fn an_existing_marker_outside_onedrive_gives_false() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let marker = tmp.path().join("onedrive-avisado");
    std::fs::write(&marker, b"").expect("marcador");
    assert!(!take_onedrive_notice(&marker, Path::new("/home/u/Documents/Reuniones")).expect("ok"));
}

#[test]
fn a_marker_that_cannot_be_created_is_an_error_not_a_silent_ok() {
    let tmp = tempfile::tempdir().expect("tempdir");
    // El padre del marcador es un archivo: no se puede crear dentro.
    let not_a_dir = tmp.path().join("archivo");
    std::fs::write(&not_a_dir, b"x").expect("archivo");
    let marker = not_a_dir.join("onedrive-avisado");
    assert!(take_onedrive_notice(&marker, Path::new(ONEDRIVE_DIR)).is_err());
}
