#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

//! F5-U05a (RF-08.10, D-20, ADR-33, CC-03.5, R-45, R-46, R-51): la parte pura del núcleo de Google
//! Calendar y de `dayana --google-login` (MB-10a; `--calendar-login` sigue como alias). Solo API
//! pública, sin red ni disco. Lo que necesita HTTP (`test_server` es `cfg(test)` del crate) está
//! en `src/calendar_tests.rs`, `src/google_tests.rs` y `src/calendar_login_tests.rs`; las horas
//! locales, en `dayana-common/tests/localtime.rs`.
//!
//! Contrato fijado (RED), que sigue `gan-generator`. Los errores solo tienen que ser
//! `Debug + Display` (los nombres de variante que no se citan los decide el implementador) y
//! **ninguno lleva un valor secreto, un código ni un cuerpo de Google**.
//!
//! `dayana_common` (ver también `tests/settings_write.rs` y `tests/localtime.rs`):
//! - `secrets::GoogleCreds { client_id, secret, refresh: ApiKey }`, `Secrets::google()`,
//!   `Secrets::set_google`, `secrets::save_google_since(&Path, GoogleCreds, u64)` (MB-10a).
//! - `localtime::day_bounds_utc(&str, &str) -> Option<DayRange { min, max }>` y
//!   `localtime::event_time(&str) -> Option<(i64, String)>` (G2 de U05a, M5: `None` si no valen).
//!
//! `dayana_voice::vad::sha256(&[u8]) -> [u8; 32]` (`pub`; `sha256_hex` se apoya en ella).
//!
//! `dayana::calendar` (MB-10a: el *token* y sus errores pasaron a `dayana::google`, ver
//! `src/google_tests.rs`):
//! - `Calendar::new(auth: Arc<GoogleAuth>, api_base: String, zone: Option<String>) -> Calendar`
//!   (`Debug` sin valores). `api_base` no lleva barra final: la petición es
//!   `GET {api_base}/calendars/primary/events?...`.
//! - `async Calendar::access_token(&self) -> Result<ApiKey, GoogleError>`.
//! - `async Calendar::events(&self, time_min: &str, time_max: &str) -> Result<Vec<Event>, GoogleError>`
//!   (también devuelve los rechazados; los quita `format_events`).
//! - `enum GoogleError { Revoked, .., MissingPermission }` (`invalid_grant`; apaga la cuenta hasta reiniciar) con
//!   `is_transient() -> bool`: `false` para `Revoked` y para los errores del token que no se arreglan
//!   solos (`invalid_client`, `unauthorized_client`, `invalid_request`); `true` para el resto (red,
//!   estados HTTP, respuestas raras): se reintenta en el tic siguiente. Un 401 de la API vacía la
//!   caché y se reintenta una vez dentro de `GoogleAuth::get_authed`.
//! - `struct Event { id: String, title: String, start: When, end: When, mine: bool, response: Option<Reply> }`
//!   (`Debug + Clone + PartialEq`). `mine` = `organizer.self`. `response` = `responseStatus` del
//!   asistente con `self: true`, y `None` si no hay (un evento propio sin invitados). `title` ya
//!   viene limpio de `events` (una línea, sin control, bidi ni invisibles, 80 caracteres).
//! - `enum When { At { unix: i64, hhmm: String /*HH:MM local*/ }, AllDay, Unknown }` (`Unknown`: sin
//!   fecha o con una que no se entiende; se lista y nunca avisa).
//! - `enum Reply { Accepted, Tentative, NeedsAction, Declined }` (`Copy`).
//! - `format_events(&[Event]) -> String`: una línea por evento, sin rechazados, 50 como mucho y
//!   «… y N más» si sobran; «10:00–10:30 · Título (aceptada|pendiente|tentativa)», «todo el día ·
//!   Título» o «hora desconocida · Título»; sin nada que mostrar, «No hay eventos».
//! - `should_alert(&Event, now_unix: i64) -> bool`: el inicio cae en `(now, now + 660 s]` **y**
//!   (`Accepted`, `Tentative` o `mine && response == None`). Un evento de todo el día nunca avisa.
//!   (F5-U05b la abrió por abajo, antes `[600, 660)`: un tic perdido, el arranque o la vuelta de una
//!   suspensión ya no pierden el aviso. Lo ya avisado lo recuerda `alerts::CalendarMonitor`.)
//! - `zone_from_link(&Path) -> Option<String>`: acepta `/usr/share/zoneinfo/<zona>` y el enlace
//!   relativo `../usr/share/zoneinfo/<zona>` (así lo deja `timedatectl`); la zona solo con
//!   `[A-Za-z0-9/_+-]`, no vacía y sin `..`.
//!
//! **Pendiente de U05b** (no es de esta unidad): recordar los `id` ya avisados para no repetir el
//! aviso de −10 min, y avisar en la isla tras N sondeos fallidos seguidos (con `is_transient`).
//!
//! `dayana::calendar_login`:
//! - `parse_client_json(&[u8]) -> Result<(ApiKey /*client_id*/, ApiKey /*client_secret*/), ClientJsonError>`.
//! - `pkce(&[u8; 32]) -> (String /*verifier*/, String /*challenge*/)`: base64url sin relleno; el
//!   challenge es SHA-256 del verifier (S256).
//! - `auth_url(client_id: &str, port: u16, state: &str, challenge: &str) -> String`.
//! - `parse_redirect(request: &[u8], state: &str) -> Result<String /*code*/, RedirectError>`.
//! - MB-10a: `prepare(json: Option<&Path>, secrets_path, apps) -> Result<PendingLogin, LoginError>`,
//!   `async finish(pending, token_url, cancel, out)` y `async run(json: Option<&Path>, secrets_path,
//!   token_url: &str, apps: &[GoogleApp], out: &mut impl Write) -> Result<(), LoginError>`: la URL
//!   de autorización es la de Google (constante); solo la del token se inyecta, para las pruebas.
//!   Ver `src/calendar_login_tests.rs`.

use crate::common;

use std::path::Path;

use common::policy_env::env_at;
use dayana::calendar::{Event, Reply, When, format_events, should_alert, zone_from_link};
#[cfg(target_os = "linux")]
use dayana::calendar_login::{auth_url, parse_client_json, parse_redirect, pkce};
use dayana::policy::authorize;
use dayana::policy::risk::{Risk, classify};
use dayana::tools::{Action, CalendarAction};
#[cfg(target_os = "linux")]
use dayana_voice::vad::sha256;
#[cfg(target_os = "linux")]
use reqwest::Url;
use serde_json::json;
#[cfg(target_os = "linux")]
use std::fmt::{Debug, Display};

#[cfg(target_os = "linux")]
fn shown<E: Display + Debug>(e: &E) -> String {
    format!("{e} | {e:?}")
}

// ---------------------------------------------------------------- sha256 pública

#[cfg(target_os = "linux")]
#[test]
fn sha256_is_public_and_matches_the_known_vectors() {
    let hex = |d: [u8; 32]| d.iter().map(|b| format!("{b:02x}")).collect::<String>();
    assert_eq!(
        hex(sha256(b"")),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        hex(sha256(b"abc")),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

// ---------------------------------------------------------------- pkce

#[cfg(target_os = "linux")]
/// RFC 7636, apéndice B: los 32 octetos del ejemplo y su verifier y challenge.
const RFC_OCTETS: [u8; 32] = [
    116, 24, 223, 180, 151, 153, 224, 37, 79, 250, 96, 125, 216, 173, 187, 186, 22, 212, 37, 77,
    105, 214, 191, 240, 91, 88, 5, 88, 83, 132, 141, 121,
];

#[cfg(target_os = "linux")]
#[test]
fn pkce_matches_the_rfc_7636_vector() {
    let (verifier, challenge) = pkce(&RFC_OCTETS);
    assert_eq!(verifier, "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk");
    assert_eq!(challenge, "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
}

#[cfg(target_os = "linux")]
#[test]
fn pkce_output_is_url_safe_unpadded_and_in_the_rfc_length_range() {
    for random in [[0u8; 32], [0xff; 32]] {
        let (verifier, challenge) = pkce(&random);
        // RFC 7636: el verifier mide entre 43 y 128; 32 octetos dan 43. El challenge, 43.
        assert_eq!(verifier.len(), 43);
        assert_eq!(challenge.len(), 43);
        for v in [&verifier, &challenge] {
            assert!(
                v.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'),
                "{v}"
            );
        }
    }
    assert_ne!(pkce(&[0; 32]).0, pkce(&[1; 32]).0);
}

// ---------------------------------------------------------------- auth_url

#[cfg(target_os = "linux")]
const SCOPE: &str = "https://www.googleapis.com/auth/calendar.events.readonly";

#[cfg(target_os = "linux")]
#[test]
fn auth_url_has_exactly_the_expected_parameters() {
    let url = auth_url(
        "123-abc.apps.googleusercontent.com",
        41234,
        "ST4TE",
        "CHALL3NGE",
    );
    let parsed = Url::parse(&url).expect("URL válida");
    assert_eq!(parsed.scheme(), "https");
    assert_eq!(parsed.host_str(), Some("accounts.google.com"));
    let pairs: Vec<(String, String)> = parsed
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    let get = |k: &str| {
        let all: Vec<&str> = pairs
            .iter()
            .filter(|(key, _)| key == k)
            .map(|(_, v)| v.as_str())
            .collect();
        assert_eq!(
            all.len(),
            1,
            "`{k}` tiene que salir una sola vez: {pairs:?}"
        );
        all[0].to_owned()
    };
    assert_eq!(get("client_id"), "123-abc.apps.googleusercontent.com");
    assert_eq!(get("redirect_uri"), "http://127.0.0.1:41234");
    assert_eq!(get("response_type"), "code");
    assert_eq!(get("scope"), SCOPE);
    assert_eq!(get("access_type"), "offline");
    assert_eq!(get("prompt"), "consent");
    assert_eq!(get("code_challenge"), "CHALL3NGE");
    assert_eq!(get("code_challenge_method"), "S256");
    assert_eq!(get("state"), "ST4TE");
    assert_eq!(pairs.len(), 9, "ni un parámetro más: {pairs:?}");
}

#[cfg(target_os = "linux")]
#[test]
fn auth_url_asks_for_one_scope_and_never_cloud_platform() {
    let url = auth_url("id", 1, "s", "c");
    assert!(!url.contains("cloud-platform"), "{url}");
    assert!(!url.contains("calendar.readonly"), "{url}");
    let parsed = Url::parse(&url).expect("URL");
    let scopes: Vec<String> = parsed
        .query_pairs()
        .filter(|(k, _)| k == "scope")
        .map(|(_, v)| v.into_owned())
        .collect();
    assert_eq!(scopes, [SCOPE]);
    assert!(!scopes[0].contains(' '), "un solo scope");
}

// ---------------------------------------------------------------- parse_redirect

#[cfg(target_os = "linux")]
fn get_request(query: &str) -> Vec<u8> {
    format!("GET /?{query} HTTP/1.1\r\nHost: 127.0.0.1:41234\r\nUser-Agent: x\r\n\r\n").into_bytes()
}

#[cfg(target_os = "linux")]
#[test]
fn parse_redirect_returns_the_decoded_code() {
    let r = parse_redirect(
        &get_request("state=ST4TE&code=4%2F0AFAKE-code_1&scope=x"),
        "ST4TE",
    );
    assert_eq!(r.expect("válida"), "4/0AFAKE-code_1");
}

#[cfg(target_os = "linux")]
#[test]
fn parse_redirect_accepts_a_request_of_exactly_8_kib_and_rejects_9() {
    // Un parámetro de relleno al final de la query, como mandaría un navegador raro.
    let mut ok = b"GET /?state=ST4TE&code=CODE1&pad=".to_vec();
    let tail = b" HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n";
    let fill = 8192 - ok.len() - tail.len();
    ok.extend(std::iter::repeat_n(b'a', fill));
    ok.extend_from_slice(tail);
    assert_eq!(ok.len(), 8192);
    assert_eq!(parse_redirect(&ok, "ST4TE").expect("8 KiB valen"), "CODE1");

    let mut big = ok.clone();
    big.extend(std::iter::repeat_n(b'a', 1024));
    assert_eq!(big.len(), 9216);
    let e = parse_redirect(&big, "ST4TE").expect_err("9 KiB no");
    let text = shown(&e);
    assert!(!text.contains("CODE1") && !text.contains("ST4TE"), "{text}");
}

#[cfg(target_os = "linux")]
#[test]
fn parse_redirect_rejects_a_wrong_state_without_showing_either_state() {
    let e = parse_redirect(
        &get_request("state=OTRO-ESTADO&code=SECRETCODE"),
        "ST4TE-REAL",
    )
    .expect_err("state malo");
    let text = shown(&e);
    for v in ["OTRO-ESTADO", "ST4TE-REAL", "SECRETCODE"] {
        assert!(!text.contains(v), "{v} en {text}");
    }
    // Sin `state`, tampoco.
    assert!(parse_redirect(&get_request("code=SECRETCODE"), "ST4TE").is_err());
}

#[cfg(target_os = "linux")]
#[test]
fn parse_redirect_reports_the_google_error_field_only() {
    let e = parse_redirect(
        &get_request("error=access_denied&state=ST4TE&error_description=SECRETDESC"),
        "ST4TE",
    )
    .expect_err("el usuario dijo que no");
    let text = shown(&e);
    assert!(text.contains("access_denied"), "{text}");
    assert!(!text.contains("SECRETDESC"), "{text}");
}

#[cfg(target_os = "linux")]
#[test]
fn parse_redirect_rejects_repeated_parameters() {
    for q in [
        "state=OTRO&state=ST4TE&code=CODE1",
        "state=ST4TE&state=OTRO&code=CODE1",
        "state=ST4TE&code=CODE1&code=CODE2",
        "state=ST4TE&error=a&error=b",
    ] {
        let e = parse_redirect(&get_request(q), "ST4TE").expect_err(q);
        let text = shown(&e);
        assert!(!text.contains("CODE") && !text.contains("ST4TE"), "{text}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn parse_redirect_without_code_is_an_error() {
    assert!(parse_redirect(&get_request("state=ST4TE"), "ST4TE").is_err());
    assert!(parse_redirect(&get_request("state=ST4TE&code="), "ST4TE").is_err());
    assert!(parse_redirect(b"GET /favicon.ico HTTP/1.1\r\n\r\n", "ST4TE").is_err());
}

#[cfg(target_os = "linux")]
#[test]
fn parse_redirect_only_accepts_get() {
    let post = b"POST /?state=ST4TE&code=CODE1 HTTP/1.1\r\nContent-Length: 0\r\n\r\n";
    assert!(parse_redirect(post, "ST4TE").is_err());
    let put = b"PUT /?state=ST4TE&code=CODE1 HTTP/1.1\r\n\r\n";
    assert!(parse_redirect(put, "ST4TE").is_err());
    // Basura que no es HTTP ni UTF-8.
    assert!(parse_redirect(&[0xff, 0xfe, 0x00, 0x80], "ST4TE").is_err());
    assert!(parse_redirect(b"", "ST4TE").is_err());
}

// ---------------------------------------------------------------- parse_client_json

#[cfg(target_os = "linux")]
const GOOD_JSON: &str = r#"{"installed":{"client_id":"123-abc.apps.googleusercontent.com","project_id":"p","auth_uri":"https://accounts.google.com/o/oauth2/auth","token_uri":"https://oauth2.googleapis.com/token","client_secret":"GOCSPX-fake_secret","redirect_uris":["http://localhost"]}}"#;

#[cfg(target_os = "linux")]
#[test]
fn parse_client_json_reads_the_installed_client() {
    let (id, secret) = parse_client_json(GOOD_JSON.as_bytes()).expect("válido");
    assert_eq!(id.expose(), "123-abc.apps.googleusercontent.com");
    assert_eq!(secret.expose(), "GOCSPX-fake_secret");
}

#[cfg(target_os = "linux")]
#[test]
fn parse_client_json_rejects_what_is_not_an_installed_client_without_the_values() {
    let web = GOOD_JSON.replace("\"installed\"", "\"web\"");
    let empty_id = GOOD_JSON.replace("123-abc.apps.googleusercontent.com", "");
    let empty_secret = GOOD_JSON.replace("GOCSPX-fake_secret", "");
    let bad_id = GOOD_JSON.replace("123-abc.apps.googleusercontent.com", "SECRETO id malo");
    let bad_secret = GOOD_JSON.replace("GOCSPX-fake_secret", "SECRETO\\\"malo");
    let no_secret = GOOD_JSON.replace("client_secret", "otra_cosa");
    let not_ascii = GOOD_JSON.replace("GOCSPX-fake_secret", "SECRETOñ");
    for (name, json) in [
        ("web", &web),
        ("id vacío", &empty_id),
        ("secret vacío", &empty_secret),
        ("id con espacios", &bad_id),
        ("secret con comillas", &bad_secret),
        ("sin client_secret", &no_secret),
        ("secret no ASCII", &not_ascii),
    ] {
        let e = parse_client_json(json.as_bytes()).expect_err(name);
        let text = shown(&e);
        for v in ["SECRETO", "GOCSPX-fake_secret", "123-abc"] {
            assert!(!text.contains(v), "{name}: `{v}` en {text}");
        }
    }
    for junk in [
        &b""[..],
        b"no es json",
        b"[]",
        b"{\"installed\":null}",
        &[0xff, 0xfe],
    ] {
        assert!(parse_client_json(junk).is_err(), "{junk:?}");
    }
}

// ---------------------------------------------------------------- format_events

fn at(unix: i64, hh_mm: &str) -> When {
    When::At {
        unix,
        hhmm: hh_mm.to_owned(),
    }
}

fn timed(title: &str, response: Option<Reply>) -> Event {
    Event {
        id: format!("id-{title}"),
        title: title.to_owned(),
        start: at(1_000, "10:00"),
        end: at(2_800, "10:30"),
        mine: false,
        response,
    }
}

#[test]
fn format_events_shows_the_reply_of_each_kind() {
    let list = [
        timed("Aceptada", Some(Reply::Accepted)),
        timed("Pendiente", Some(Reply::NeedsAction)),
        timed("Tentativa", Some(Reply::Tentative)),
    ];
    let text = format_events(&list);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(
        lines,
        [
            "10:00–10:30 · Aceptada (aceptada)",
            "10:00–10:30 · Pendiente (pendiente)",
            "10:00–10:30 · Tentativa (tentativa)",
        ]
    );
}

#[test]
fn format_events_all_day_and_declined_and_empty() {
    let all_day = Event {
        id: "d".into(),
        title: "Cumpleaños".into(),
        start: When::AllDay,
        end: When::AllDay,
        mine: true,
        response: None,
    };
    let list = [
        all_day,
        timed("Rechazada", Some(Reply::Declined)),
        timed("Sigue", Some(Reply::Accepted)),
    ];
    let text = format_events(&list);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 2, "los rechazados no salen: {text}");
    assert!(lines[0].starts_with("todo el día · Cumpleaños"), "{text}");
    assert!(lines[1].contains("Sigue"), "{text}");
    assert!(!text.contains("Rechazada"), "{text}");

    assert_eq!(format_events(&[]), "No hay eventos");
    assert_eq!(
        format_events(&[timed("Nada", Some(Reply::Declined))]),
        "No hay eventos"
    );
}

#[test]
fn format_events_caps_at_50_lines() {
    let list: Vec<Event> = (0..60)
        .map(|i| timed(&format!("E{i}"), Some(Reply::Accepted)))
        .collect();
    let text = format_events(&list);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 51, "50 y la de los que sobran: {text}");
    assert!(
        text.contains("E49") && !text.contains("E50"),
        "tope de 50, en orden"
    );
    assert_eq!(lines[50], "… y 10 más");
    // Los rechazados no cuentan para el tope.
    let mut mixed: Vec<Event> = (0..10)
        .map(|i| timed(&format!("R{i}"), Some(Reply::Declined)))
        .collect();
    mixed.extend(list.clone());
    assert_eq!(format_events(&mixed).lines().last(), Some("… y 10 más"));
    // Justo 50: sin la línea de más.
    let text = format_events(&list[..50]);
    assert_eq!(text.lines().count(), 50);
    assert!(!text.contains("más"), "{text}");
}

#[test]
fn unknown_times_are_listed_and_never_alert() {
    let e = Event {
        id: "u".into(),
        title: "Sin hora".into(),
        start: When::Unknown,
        end: When::Unknown,
        mine: true,
        response: Some(Reply::Accepted),
    };
    assert_eq!(
        format_events(std::slice::from_ref(&e)),
        "hora desconocida · Sin hora (aceptada)"
    );
    assert!(!should_alert(&e, NOW));
}

// ---------------------------------------------------------------- should_alert

const NOW: i64 = 1_800_000_000;

fn starting_in(secs: i64, mine: bool, response: Option<Reply>) -> Event {
    Event {
        id: "x".into(),
        title: "Reunión".into(),
        start: at(NOW + secs, "10:00"),
        end: at(NOW + secs + 1_800, "10:30"),
        mine,
        response,
    }
}

#[test]
fn should_alert_window_is_up_to_eleven_minutes_ahead_until_it_starts() {
    let acc = Some(Reply::Accepted);
    for (secs, want) in [
        (0, false),
        (1, true),
        (7 * 60, true),
        (9 * 60, true),
        (10 * 60 - 1, true),
        (10 * 60, true),
        (10 * 60 + 30, true),
        (11 * 60 - 1, true),
        (11 * 60, true),
        (11 * 60 + 1, false),
        (30 * 60, false),
        (-60, false),
    ] {
        assert_eq!(
            should_alert(&starting_in(secs, false, acc), NOW),
            want,
            "a {secs} s"
        );
    }
}

#[test]
fn should_alert_depends_on_who_answered() {
    let t = 10 * 60 + 30;
    assert!(should_alert(
        &starting_in(t, false, Some(Reply::Accepted)),
        NOW
    ));
    assert!(should_alert(
        &starting_in(t, false, Some(Reply::Tentative)),
        NOW
    ));
    // Propia y sin respuesta: la creó el usuario.
    assert!(should_alert(&starting_in(t, true, None), NOW));
    // La invitación de un extraño sin contestar (D-29): no avisa.
    assert!(!should_alert(
        &starting_in(t, false, Some(Reply::NeedsAction)),
        NOW
    ));
    assert!(!should_alert(&starting_in(t, false, None), NOW));
    // Rechazada: no avisa ni siendo propia.
    assert!(!should_alert(
        &starting_in(t, false, Some(Reply::Declined)),
        NOW
    ));
    assert!(!should_alert(
        &starting_in(t, true, Some(Reply::Declined)),
        NOW
    ));
}

#[test]
fn should_alert_never_fires_for_all_day_events() {
    let e = Event {
        id: "d".into(),
        title: "Festivo".into(),
        start: When::AllDay,
        end: When::AllDay,
        mine: true,
        response: Some(Reply::Accepted),
    };
    assert!(!should_alert(&e, NOW));
}

// ---------------------------------------------------------------- zone_from_link

#[test]
fn zone_from_link_accepts_zoneinfo_links_both_forms() {
    for (link, zone) in [
        ("/usr/share/zoneinfo/America/Bogota", "America/Bogota"),
        ("../usr/share/zoneinfo/Europe/Madrid", "Europe/Madrid"),
        ("/usr/share/zoneinfo/UTC", "UTC"),
        ("/usr/share/zoneinfo/Etc/GMT+5", "Etc/GMT+5"),
        (
            "/usr/share/zoneinfo/America/Argentina/Buenos_Aires",
            "America/Argentina/Buenos_Aires",
        ),
        (
            "/usr/share/zoneinfo/America/Port-au-Prince",
            "America/Port-au-Prince",
        ),
    ] {
        assert_eq!(
            zone_from_link(Path::new(link)).as_deref(),
            Some(zone),
            "{link}"
        );
    }
}

#[test]
fn zone_from_link_rejects_anything_else() {
    for link in [
        "/etc/x",
        "..",
        "",
        "/usr/share/zoneinfo/",
        "/usr/share/zoneinfo/../../etc/passwd",
        "/usr/share/zoneinfo/America/../Bogota",
        "/usr/share/zoneinfo/Am erica/Bogota",
        "/usr/share/zoneinfo/America/Bogotá",
        "/usr/share/zoneinfo/America/Bogota\n",
        "/usr/share/zoneinfo/America/Bogota;rm",
        "/usr/share/zoneinfo/America/Bogota&x=1",
        "/usr/share/zoneinfo/Am%65rica",
        "/usr/share/zoneinfo/America//Bogota",
        "/usr/share/zoneinfo/America/",
        "/usr/share/zoneinfo//America",
        "/tmp/zoneinfo/America/Bogota",
        "zoneinfo/America/Bogota",
        "America/Bogota",
    ] {
        assert_eq!(zone_from_link(Path::new(link)), None, "{link:?}");
    }
}

// ---------------------------------------------------------------- F5-U05b: la herramienta `calendar`
//
// Contrato (RED) de U05b que se prueba aquí, con API pública:
// - `Action::parse("calendar", {action: "range", from, to})`: `from` y `to` son fechas
//   `AAAA-MM-DD` reales (la misma validación de calendario que `remind_at` de las notas), con
//   `to >= from` y 31 días como mucho contando los dos extremos (`from..=to`, o sea `to - from <= 30`).
//   Si no, `Err(ToolError)` con un texto para el modelo. `today` no cambia.
// - `exec::Executor::with_calendar(self, Arc<Calendar>) -> Executor<R>`; sin él, `Action::Calendar`
//   da `Outcome::Error` con el texto de `tests/exec.rs`. Con `Revoked`, `Outcome::Error` y
//   `CALENDAR_RECONNECT` (MB-10a: nombra `dayana --google-login`); si va bien, `Outcome::Ok`
//   con `format_events` (ver `src/calendar_tests.rs`). La salida contamina como cualquier
//   resultado de herramienta (`push_result`): no hay prueba nueva.
// - `daemon::DaemonMode` y `parse_daemon_args`: ver `tests/dbus.rs`.
// - `alerts::CalendarMonitor`: ver `src/calendar_tests.rs`.

fn parse_range(from: &str, to: &str) -> Result<Action, dayana::tools::ToolError> {
    let env = env_at("/home/dayana", 1);
    Action::parse(
        "calendar",
        &json!({ "action": "range", "from": from, "to": to }),
        &env,
    )
}

fn range(from: &str, to: &str) -> Action {
    Action::Calendar(CalendarAction::Range {
        from: from.into(),
        to: to.into(),
    })
}

#[test]
fn a_valid_range_parses_with_equal_dates_and_up_to_31_days() {
    for (from, to) in [
        ("2026-11-15", "2026-11-15"),
        ("2026-11-15", "2026-11-16"),
        // 31 días con los dos extremos: del 1 al 31 de diciembre.
        ("2026-12-01", "2026-12-31"),
        // Cruza de mes y de año.
        ("2026-12-20", "2027-01-19"),
        // Bisiesto.
        ("2028-02-29", "2028-03-01"),
    ] {
        assert_eq!(
            parse_range(from, to).expect(from),
            range(from, to),
            "{from}..{to}"
        );
    }
}

#[test]
fn a_range_with_a_date_that_does_not_exist_is_an_error() {
    for (from, to) in [
        ("2026-02-30", "2026-03-01"),
        ("2026-02-28", "2026-02-30"),
        ("2027-02-29", "2027-03-01"),
        ("2026-13-01", "2026-13-02"),
        ("2026-00-10", "2026-01-10"),
        ("2026-04-31", "2026-05-01"),
    ] {
        let e = parse_range(from, to).expect_err(&format!("{from}..{to}"));
        assert!(!e.message().is_empty());
    }
}

#[test]
fn a_range_that_ends_before_it_starts_is_an_error() {
    assert!(parse_range("2026-11-16", "2026-11-15").is_err());
    assert!(parse_range("2027-01-01", "2026-12-31").is_err());
}

#[test]
fn a_range_of_32_days_is_an_error_and_31_is_not() {
    assert!(parse_range("2026-12-01", "2026-12-31").is_ok(), "31 días");
    assert!(parse_range("2026-12-01", "2027-01-01").is_err(), "32 días");
    assert!(parse_range("2026-01-01", "2026-12-31").is_err());
}

#[test]
fn text_that_is_not_a_plain_date_is_an_error() {
    for bad in [
        "mañana",
        "",
        "hoy",
        "2026-11-15 10:00",
        "2026-11-15T10:00:00Z",
        "2026-1-5",
        "26-11-15",
        "2026/11/15",
        "2026-11-15 ",
        " 2026-11-15",
        "2026-11-15\n",
        "2026-11-1x",
    ] {
        assert!(parse_range(bad, "2026-11-20").is_err(), "from={bad:?}");
        assert!(parse_range("2026-11-10", bad).is_err(), "to={bad:?}");
    }
}

#[test]
fn a_range_without_from_or_to_or_with_non_text_is_an_error() {
    let env = env_at("/home/dayana", 1);
    for args in [
        json!({ "action": "range" }),
        json!({ "action": "range", "from": "2026-11-15" }),
        json!({ "action": "range", "to": "2026-11-15" }),
        json!({ "action": "range", "from": 20261115, "to": "2026-11-16" }),
    ] {
        assert!(Action::parse("calendar", &args, &env).is_err(), "{args}");
    }
    let today = json!({ "action": "today" });
    assert_eq!(
        Action::parse("calendar", &today, &env).expect("today"),
        Action::Calendar(CalendarAction::Today)
    );
}

// ---------------------------------------------------------------- F5-U05b: seguridad (CC-03.3)

/// `calendar` es de solo lectura: se autoriza sin aprobación, con el entorno limpio y con texto
/// ajeno en la conversación (`tainted`). Nada pide ventana ni voz.
#[test]
fn calendar_is_allowed_without_approval_even_when_tainted() {
    for action in [
        Action::Calendar(CalendarAction::Today),
        range("2026-11-15", "2026-11-16"),
    ] {
        for tainted in [false, true] {
            let mut env = env_at("/home/dayana", 1);
            env.tainted = tainted;
            // Lo que decide la política, antes de cualquier aprobación.
            assert_eq!(
                classify(&action, &env),
                Risk::Allow,
                "{action:?} tainted={tainted}"
            );
            // Sin decisión del usuario: se autoriza, libre y sin aprobación guardada.
            let authorized = authorize(action.clone(), &env, None)
                .unwrap_or_else(|e| panic!("{action:?} tainted={tainted}: {e:?}"));
            assert_eq!(authorized.risk(), Risk::Allow);
            assert!(
                authorized.approval().is_none(),
                "{action:?} tainted={tainted}"
            );
        }
    }
}
