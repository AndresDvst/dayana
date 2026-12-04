//! MB-11: filas de cuentas de Google en Ajustes → Apps, parte pura y proxy (RF-06.7, RF-08.10).
//!
//! CONTRATO (todo nuevo, `pub` y sin GTK; las funciones van en `view/settings.rs` y se reexportan):
//! - `DayanaProxy` (dayana-common): `start_google_login(&str, &[&str]) -> String`,
//!   `finish_google_login() -> ()`, `disconnect_google() -> bool` y
//!   `account_status() -> Vec<(String, String, i64, Vec<String>)>` (nombre, estado, desde, concedidos).
//! - `GOOGLE_TOKEN_DAYS: i64` = 7 (app en «Testing»).
//! - `google_expiry_days(since: i64, now: i64) -> Option<i64>`: `None` si `since <= 0`; si no, los
//!   días que faltan hasta `since + 7 días`, redondeados hacia arriba (puede ser <= 0).
//! - `account_status_text(state: &str, since: i64, now: i64, testing: bool) -> String`.
//!   `testing` lo decide quien llama (el demonio no dice en qué modo está la app de Google).
//! - `disconnect_outcome_text(erased_remotely: bool) -> &'static str`: el `bool` de `DisconnectGoogle`.
//! - `AccountActions { connect, reconnect, disconnect: bool }` y `account_actions(state: &str)`.
//! - `google_apps_to_request(off: AppsOff) -> Vec<&'static str>`: las apps de la sección Google
//!   encendidas, por su `key` del demonio. `can_connect(&[&str]) -> bool`: vacío = no se puede.
#![cfg(target_os = "linux")]

use dayana_common::config::{App, AppsOff};
use dayana_common::dbus_api::DayanaProxy;
use dayana_ui::{
    ACCOUNT_UNKNOWN, AccountActions, AccountRow, GOOGLE_TOKEN_DAYS, account_actions,
    account_error_text, account_status_text, account_view, can_connect, disconnect_outcome_text,
    google_apps_to_request, google_expiry_days, is_consent_url, login_unapplied_text,
};

const DAY: i64 = 86_400;
const NOW: i64 = 1_800_000_000;

// ---------- proxy ----------

#[allow(dead_code)]
async fn proxy_contract(p: &DayanaProxy<'_>) -> zbus::Result<()> {
    let _url: String = p.start_google_login("", &["calendar"]).await?;
    let () = p.finish_google_login().await?;
    let _erased: bool = p.disconnect_google().await?;
    let _rows: Vec<(String, String, i64, Vec<String>)> = p.account_status().await?;
    Ok(())
}

// ---------- caducidad (Testing) ----------

#[test]
fn expiry_counts_days_to_seven_after_login() {
    assert_eq!(GOOGLE_TOKEN_DAYS, 7);
    assert_eq!(google_expiry_days(NOW, NOW), Some(7));
    assert_eq!(google_expiry_days(NOW - 3 * DAY, NOW), Some(4));
    // Falta medio día: aún no ha caducado, cuenta como 1 (redondeo hacia arriba).
    assert_eq!(google_expiry_days(NOW - 7 * DAY + DAY / 2, NOW), Some(1));
}

#[test]
fn expiry_is_zero_or_negative_when_past() {
    assert_eq!(google_expiry_days(NOW - 7 * DAY, NOW), Some(0));
    assert_eq!(google_expiry_days(NOW - 9 * DAY, NOW), Some(-2));
}

#[test]
fn expiry_saturates_with_extreme_values() {
    assert_eq!(
        google_expiry_days(i64::MAX, i64::MIN),
        Some(i64::MAX.div_euclid(DAY))
    );
    assert!(google_expiry_days(1, i64::MAX).is_some_and(|d| d < 0));
    assert!(google_expiry_days(i64::MAX, 0).is_some_and(|d| d > 0));
}

#[test]
fn expiry_is_unknown_without_since() {
    assert_eq!(google_expiry_days(0, NOW), None);
    assert_eq!(google_expiry_days(-5, NOW), None);
}

// ---------- texto de cada estado ----------

#[test]
fn connected_shows_days_only_in_testing_with_a_known_date() {
    let t = |since, testing| account_status_text("connected", since, NOW, testing);
    assert_eq!(t(NOW - 3 * DAY, true), "Conectado · caduca en 4 días");
    assert_eq!(t(NOW - 6 * DAY, true), "Conectado · caduca en 1 día");
    assert_eq!(t(NOW - 8 * DAY, true), "Caducada");
    assert_eq!(t(NOW - 7 * DAY, true), "Caducada");
    assert_eq!(t(0, true), "Conectado");
    assert_eq!(t(NOW - 3 * DAY, false), "Conectado");
}

#[test]
fn each_state_has_its_own_text() {
    let t = |s: &str| account_status_text(s, 0, NOW, true);
    assert_eq!(t("disconnected"), "Sin conectar");
    assert_eq!(t("expired"), "Caducada: vuelve a conectar");
    assert_eq!(t("partial"), "Permisos incompletos: vuelve a conectar");
    assert_eq!(t("unknown"), "No se pudo comprobar");
    assert_eq!(t("missing_tool"), "Falta la herramienta en el PC");
}

#[test]
fn unknown_state_gets_a_safe_text_and_never_echoes_the_wire() {
    for s in ["", "bogus", "connected\u{202e}x", "CONNECTED"] {
        let text = account_status_text(s, NOW, NOW, true);
        assert_eq!(text, "No se pudo comprobar", "{s:?}");
    }
}

// ---------- la fila entera a partir de AccountStatus ----------

fn row(id: &str, state: &str) -> AccountRow {
    (id.to_owned(), state.to_owned(), 0, vec![])
}

#[test]
fn a_failure_or_a_missing_google_row_is_unknown_never_disconnected() {
    let none = AccountActions::default();
    let failed = account_view(None, NOW, false);
    assert_eq!(
        (failed.text.as_str(), failed.actions, failed.warning),
        (ACCOUNT_UNKNOWN, none, None)
    );
    for rows in [vec![], vec![row("github", "disconnected")]] {
        let v = account_view(Some(&rows), NOW, false);
        assert_eq!(
            (v.text.as_str(), v.actions),
            (ACCOUNT_UNKNOWN, none),
            "{rows:?}"
        );
        assert!(v.warning.is_some(), "{rows:?}");
    }
    assert_eq!(ACCOUNT_UNKNOWN, "No se pudo comprobar");
}

#[test]
fn only_the_google_row_counts() {
    let rows = [
        row("github", "connected"),
        row("google", "disconnected"),
        row("gitlab", "connected"),
    ];
    let v = account_view(Some(&rows), NOW, false);
    assert_eq!(v.text, "Sin conectar");
    assert_eq!(v.actions, account_actions("disconnected"));
    assert_eq!(v.warning, None);
    let rows = [row("gitlab", "disconnected"), row("google", "connected")];
    assert_eq!(account_view(Some(&rows), NOW, false).text, "Conectado");
}

#[test]
fn an_odd_google_state_is_unknown_and_warned() {
    let v = account_view(Some(&[row("google", "bogus")]), NOW, false);
    assert_eq!(v.text, ACCOUNT_UNKNOWN);
    assert_eq!(v.actions, AccountActions::default());
    assert!(v.warning.is_some());
    // «unknown» es un estado del demonio, no uno raro.
    assert_eq!(
        account_view(Some(&[row("google", "unknown")]), NOW, false).warning,
        None
    );
}

#[test]
fn a_login_whose_reload_did_not_happen_says_so() {
    assert!(login_unapplied_text(true).contains("pulsa Aplicar"));
    assert!(!login_unapplied_text(false).contains("Aplicar"));
    for offer in [true, false] {
        assert!(login_unapplied_text(offer).starts_with("Cuenta de Google conectada"));
    }
}

// ---------- desconectar ----------

#[test]
fn disconnect_texts() {
    assert_eq!(
        disconnect_outcome_text(false),
        "Borrado del PC; quítale el acceso a Dayana en tu cuenta de Google"
    );
    assert_eq!(
        disconnect_outcome_text(true),
        "Cuenta de Google desconectada"
    );
}

// ---------- botones ----------

#[test]
fn actions_per_state() {
    let a = |connect, reconnect, disconnect| AccountActions {
        connect,
        reconnect,
        disconnect,
    };
    assert_eq!(account_actions("disconnected"), a(true, false, false));
    for s in ["connected", "expired", "partial"] {
        assert_eq!(account_actions(s), a(false, true, true), "{s}");
    }
    for s in ["unknown", "missing_tool", "", "bogus"] {
        assert_eq!(account_actions(s), a(false, false, false), "{s}");
    }
}

// ---------- apps que se piden al conectar ----------

#[test]
fn requests_only_enabled_google_apps_by_key() {
    // MC-02 y MC-03: Calendar, Gmail y Drive, en el orden de la sección y por su `key` del demonio.
    assert_eq!(
        google_apps_to_request(AppsOff::default()),
        vec!["calendar", "gmail", "drive"]
    );
    // Apagar apps de otras secciones no cambia nada.
    let others = AppsOff::default().with(App::Music).with(App::Github);
    assert_eq!(
        google_apps_to_request(others),
        vec!["calendar", "gmail", "drive"]
    );
    // Con una de Google apagada se piden solo las otras.
    let calendar_off = AppsOff::default().with(App::Calendar);
    assert_eq!(google_apps_to_request(calendar_off), vec!["gmail", "drive"]);
    let gmail_off = AppsOff::default().with(App::Gmail);
    assert_eq!(google_apps_to_request(gmail_off), vec!["calendar", "drive"]);
    let drive_off = AppsOff::default().with(App::Drive);
    assert_eq!(google_apps_to_request(drive_off), vec!["calendar", "gmail"]);
    // Con las tres apagadas, las apps encendidas de otras secciones no se piden a Google.
    let both_off = calendar_off.with(App::Gmail).with(App::Drive);
    assert!(!both_off.is_off(App::Github) && !both_off.is_off(App::Music));
    assert!(google_apps_to_request(both_off).is_empty());
}

#[test]
fn nothing_requested_when_all_google_apps_are_off() {
    let off = AppsOff::default()
        .with(App::Calendar)
        .with(App::Gmail)
        .with(App::Drive);
    assert!(google_apps_to_request(off).is_empty());
    assert!(google_apps_to_request(AppsOff::ALL).is_empty());
}

#[test]
fn cannot_connect_without_apps() {
    assert!(can_connect(&["calendar"]));
    assert!(!can_connect(&[]));
}

// ---------- GREEN: errores del demonio y URL que se abre ----------

fn fdo(e: zbus::fdo::Error) -> zbus::Error {
    zbus::Error::FDO(Box::new(e))
}

#[test]
fn daemon_texts_are_shown_cleaned_and_the_rest_are_fixed() {
    use zbus::fdo::Error as Fdo;
    // El texto del demonio, en una línea, sin controles ni bidi, y con mayúscula.
    let busy = fdo(Fdo::LimitsExceeded(
        "ya hay una conexión\ncon Google\u{202e} en marcha".into(),
    ));
    assert_eq!(
        account_error_text(&busy),
        "Ya hay una conexión con Google en marcha"
    );
    let long = account_error_text(&fdo(Fdo::Failed("x".repeat(1_000))));
    assert_eq!(long.chars().count(), 300);
    assert!(long.ends_with('…'), "{long:?}");
    // Sin texto, o con errores que no son del demonio, textos fijos.
    let generic = "No se pudo hablar con Dayana de la cuenta de Google";
    assert_eq!(account_error_text(&fdo(Fdo::Failed("  ".into()))), generic);
    assert_eq!(
        account_error_text(&zbus::Error::Failure("detalle interno".into())),
        generic
    );
    assert_eq!(
        account_error_text(&fdo(Fdo::NoReply("x".into()))),
        "Dayana no contestó a tiempo; inténtalo otra vez"
    );
    assert!(account_error_text(&fdo(Fdo::AccessDenied("x".into()))).contains("isla"));
    let unverified = fdo(Fdo::Failed(
        dayana_common::dbus_api::UNVERIFIED_CALLER.into(),
    ));
    assert_eq!(
        account_error_text(&unverified),
        "Dayana no pudo comprobar la ventana; inténtalo otra vez"
    );
}

#[test]
fn only_the_google_consent_url_is_opened() {
    assert!(is_consent_url(
        "https://accounts.google.com/o/oauth2/v2/auth?client_id=x&state=y"
    ));
    for bad in [
        "",
        "http://accounts.google.com/o/oauth2/v2/auth",
        "https://accounts.google.com.evil.example/",
        "file:///etc/passwd",
        "https://accounts.google.com/ x",
        "https://accounts.google.com@evil.example/",
        "HTTPS://accounts.google.com/o/oauth2/v2/auth",
        "https://ACCOUNTS.google.com/o/oauth2/v2/auth",
        "https://accounts.google.com:443/o/oauth2/v2/auth",
        "https://accounts.google.com",
        "https://accounts.google.com\\@evil/",
        "javascript:alert(1)",
        "https://accounts.google.com/o\tx",
        "https://accounts.google.com/o\nx",
        "https://accounts.google.com/o\0x",
        "https://accounts.google.com/o\u{202e}x",
    ] {
        assert!(!is_consent_url(bad), "{bad:?}");
    }
}
