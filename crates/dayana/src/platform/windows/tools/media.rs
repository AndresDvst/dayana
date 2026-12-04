//! Música en Windows (`media_{play, pause, next, prev, status}`, SMTC; RF-07.5). Cada llamada mira las
//! sesiones de ese momento y elige una (CC-01: nada queda residente entre llamadas). Todo lo que manda
//! la app (id, título, artista) se sanea con `clean_field` antes de llegar al modelo.

use std::io;
use std::sync::Arc;

use super::{Os, call, failed, raw};
use crate::exec::{ToolOutput, unavailable};
use crate::policy::Authorized;
use crate::tools::validate::clean_field;
use crate::tools::{Action, DesktopAction, done};
use dayana_common::db::Outcome;
use dayana_win32::media::{MediaOrder, MediaSession, MediaStatus};
use tokio_util::sync::CancellationToken;

const NO_PLAYER: &str = "no hay ningún reproductor con música sonando ni en pausa";
const GONE: &str = "el reproductor ya no está abierto";
const REFUSED: &str = "el reproductor rechazó la orden";
const NOT_CONFIRMED: &str = "el reproductor no confirmó la orden; pudo llegar: no la repitas sin comprobarlo con media_status";
const MAYBE_SENT: &str = "cancelado; la orden pudo llegar ya al reproductor";

pub(crate) async fn run(
    os: Option<&Arc<dyn Os>>,
    a: &Authorized,
    cancel: &CancellationToken,
) -> ToolOutput {
    let Action::Desktop(action) = a.action() else {
        tracing::error!(
            action = a.action().kind(),
            "media: la acción autorizada no es de música"
        );
        return done(
            Outcome::NotExecuted,
            "no es una acción de música; no se ejecutó",
        );
    };
    let order = match action {
        DesktopAction::MediaStatus => None,
        DesktopAction::MediaPlay => Some((MediaOrder::Play, "Reproducir")),
        DesktopAction::MediaPause => Some((MediaOrder::Pause, "Pausa")),
        DesktopAction::MediaNext => Some((MediaOrder::Next, "Siguiente")),
        DesktopAction::MediaPrev => Some((MediaOrder::Prev, "Anterior")),
        // Explícitas, para que una variante nueva no compile sin decidir qué hace aquí.
        DesktopAction::Wallpaper { .. }
        | DesktopAction::OpenPath { .. }
        | DesktopAction::OpenUrl { .. }
        | DesktopAction::WebSearch { .. }
        | DesktopAction::Youtube { .. }
        | DesktopAction::OpenApp { .. }
        | DesktopAction::CloseApp { .. }
        | DesktopAction::ListApps
        | DesktopAction::ClipboardRead
        | DesktopAction::ClipboardWrite { .. }
        | DesktopAction::Screenshot => return unavailable(),
    };
    let Some(os) = os else {
        return unavailable();
    };
    let sessions = match call(os, cancel, None, "consultar los reproductores", |os| {
        os.media_sessions()
    })
    .await
    {
        Ok(sessions) => sessions,
        Err(out) => return out,
    };
    let Some(player) = select_player(&sessions) else {
        // Para `media_status` es una respuesta; para una orden, no se hizo nada.
        let outcome = if order.is_none() {
            Outcome::Ok
        } else {
            Outcome::Error
        };
        return done(outcome, NO_PLAYER);
    };
    let label = clean_field(&player.app_id);
    let Some((order, said)) = order else {
        return done(Outcome::Ok, status_text(&label, player));
    };
    // El id va tal cual: es lo que SMTC necesita para encontrar la sesión.
    let app_id = player.app_id.clone();
    match raw(
        os,
        cancel,
        Some(MAYBE_SENT),
        "enviar la orden al reproductor",
        move |os| os.media_send(&app_id, order),
    )
    .await
    {
        Ok(Ok(true)) => done(Outcome::Ok, order_text(said, &label)),
        Ok(Ok(false)) => done(Outcome::Error, REFUSED),
        Ok(Err(e)) => {
            tracing::warn!(
                kind = ?e.kind(),
                "media: falló la orden: {}",
                clean_field(&e.to_string())
            );
            match e.kind() {
                io::ErrorKind::NotFound => done(Outcome::Error, GONE),
                io::ErrorKind::TimedOut => done(Outcome::Error, NOT_CONFIRMED),
                _ => failed("enviar la orden al reproductor"),
            }
        }
        Err(out) => out,
    }
}

/// El reproductor sobre el que actuar: el que suena y, si no suena ninguno, uno en pausa; en los dos
/// casos, el primero por nombre. Parados y desconocidos, nunca.
// shortcut: no recuerda el último que controló Dayana (sin estado residente, CC-01); si en la prueba real
// elige mal entre varios, guardar su id entre llamadas.
fn select_player(sessions: &[MediaSession]) -> Option<&MediaSession> {
    let first_in = |status| {
        sessions
            .iter()
            .filter(|s| s.status == status)
            .min_by(|a, b| a.app_id.cmp(&b.app_id))
    };
    first_in(MediaStatus::Playing).or_else(|| first_in(MediaStatus::Paused))
}

/// «Suena en Spotify.exe: "título" — artista». Título y artista se sanean aquí.
fn status_text(label: &str, player: &MediaSession) -> String {
    let state = if player.status == MediaStatus::Playing {
        "Suena en"
    } else {
        "En pausa en"
    };
    let mut out = if player.title.is_empty() {
        format!("{state} {label}: (sin título)")
    } else {
        format!("{state} {label}: \"{}\"", clean_field(&player.title))
    };
    if !player.artist.is_empty() {
        out.push_str(" — ");
        out.push_str(&clean_field(&player.artist));
    }
    out
}

/// Solo consta que la orden salió: lo que suena se sabe con `media_status`.
fn order_text(order: &str, name: &str) -> String {
    format!(
        "orden {order} enviada a {name}; no sé qué suena: compruébalo con media_status antes de decirlo"
    )
}
