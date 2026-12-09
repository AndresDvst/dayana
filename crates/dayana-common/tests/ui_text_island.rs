//! W-06a (AR-21): `dayana_common::ui_text` dice lo mismo que la copia de la isla (`model.js` y los `.tsv` de sus pruebas).

#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

use dayana_common::dbus_api::{MeetWire, WireState};
use dayana_common::ui_text::{
    ALERT_MAX, AlertLevel, AlertsView, CardKind, FIELD_MAX, LOOP_CLASS, NO_MEMORY, SCROLL_HINT,
    STATE_COLORS, VOICE_HINT, alerts_view, character_classes, character_layers, character_parts,
    heard_state, model_label, one_line, provider_label, provider_line, sidebar_state_label,
    state_color, state_view, strip_controls, strip_unsafe, voice_hint_visible,
};

const MODEL_JS: &str = include_str!("../../../extension/dayana@andresdvst.github.io/model.js");
const UI_TEXT_RS: &str = include_str!("../src/ui_text.rs");

/// Las líneas de un .tsv de la isla (sin comentarios), partidas por el tabulador (copia del lector de dayana-ui). Los `.tsv` entran con `include_str!`: así corre también donde el repo no está (el PC).
fn cases(text: &str) -> Vec<Vec<String>> {
    text.lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| l.split('\t').map(str::to_owned).collect())
        .collect()
}

/// `\uXXXX` → el carácter (el mismo escape que lee model.test.js).
fn unescape(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find("\\u") {
        out.push_str(&rest[..at]);
        let hex = &rest[at + 2..at + 6];
        let code = u32::from_str_radix(hex, 16).unwrap_or_else(|e| panic!("{hex}: {e}"));
        out.push(char::from_u32(code).unwrap_or_else(|| panic!("{hex}")));
        rest = &rest[at + 6..];
    }
    out.push_str(rest);
    out
}

/// El cuerpo de `const NAME = {` … `};` de model.js, como pares (clave, texto).
fn js_table(name: &str) -> Vec<(String, String)> {
    let start = MODEL_JS
        .find(&format!("const {name} = {{"))
        .unwrap_or_else(|| panic!("tabla {name}"));
    let body = &MODEL_JS[start..];
    let body = &body[body.find('{').expect("{") + 1..body.find("};").expect("};")];
    body.split(',')
        .map(str::trim)
        .filter(|e| !e.is_empty() && !e.starts_with("//"))
        .map(|e| {
            let (key, value) = e.split_once(':').expect("clave: 'texto'");
            (
                key.trim().to_owned(),
                value.trim().trim_matches('\'').to_owned(),
            )
        })
        .collect()
}

/// El valor de `const NAME = <valor>;` o `export const NAME = <valor>;` de model.js, sin comillas.
fn js_const(name: &str) -> String {
    let at = MODEL_JS
        .find(&format!("const {name} = "))
        .unwrap_or_else(|| panic!("const {name}"));
    let rest = &MODEL_JS[at + format!("const {name} = ").len()..];
    rest[..rest.find(';').expect(";")]
        .trim()
        .trim_matches('\'')
        .to_owned()
}

/// «-» es `None`; lo que no es un estado conocido, también.
fn state(s: &str) -> Option<WireState> {
    (s != "-").then(|| WireState::parse(s)).flatten()
}

// ---------- estados ----------

/// Las claves de `LABELS` en model.js son exactamente `WireState::ALL` y `state_view` usa sus textos.
#[test]
fn the_island_labels_are_exactly_the_wire_states() {
    let labels = js_table("LABELS");
    let keys: Vec<&str> = labels.iter().map(|(k, _)| k.as_str()).collect();
    let all: Vec<&str> = WireState::ALL.into_iter().map(WireState::as_str).collect();
    assert_eq!(keys, all);
    for (key, label) in &labels {
        assert_eq!(&state_view(key).label, label, "{key}");
        let side = if key == "idle" { "Escuchando" } else { label };
        assert_eq!(sidebar_state_label(key), side, "{key}");
    }
}

#[test]
fn unknown_states_are_labelled_unknown_without_leaking_the_value() {
    for s in ["", "Idle", "paused-locked", "otra cosa"] {
        let v = state_view(s);
        assert_eq!((v.label.as_str(), v.unknown), ("Estado desconocido", true));
        assert_eq!(v.class, "dayana-unknown", "{s:?}");
    }
}

/// Solo la columna del personaje: la del punto depende del CSS de la ventana y se queda en dayana-ui.
#[test]
fn state_colors_match_the_island() {
    let all = cases(include_str!(
        "../../../extension/dayana@andresdvst.github.io/tests/state_color_cases.tsv"
    ));
    assert_eq!(all.len(), WireState::ALL.len() + 2, "los 9, «-» y «bogus»");
    for c in &all {
        assert!(STATE_COLORS.contains(&c[1].as_str()), "{c:?}");
        let wire = (c[0] != "-").then_some(c[0].as_str());
        assert_eq!(state_color(wire), c[1], "personaje de {}", c[0]);
    }
}

#[test]
fn character_layers_match_the_island_poses() {
    let all = cases(include_str!(
        "../../../extension/dayana@andresdvst.github.io/tests/pose_cases.tsv"
    ));
    assert_eq!(all.len(), 10, "los 9 estados y sin conexión");
    for c in &all {
        let state = (c[0] != "-").then_some(c[0].as_str());
        assert_eq!(character_layers(state).join(" "), c[1], "{state:?}");
        // La base es lo quieto y los acentos lo que se mueve: juntos son las mismas capas.
        let (base, accents) = character_parts(state);
        assert_eq!(base.len() + accents.len(), character_layers(state).len());
        assert!(accents.iter().all(|l| l.ends_with("-symbolic.svg")));
    }
}

#[test]
fn character_classes_follow_the_state_view() {
    for s in WireState::ALL {
        assert_eq!(
            character_classes(Some(s.as_str()), true)[0],
            state_view(s.as_str()).class
        );
    }
    assert_eq!(character_classes(None, true), vec!["dayana-disconnected"]);
    assert_eq!(
        character_classes(Some("thinking"), true)
            .last()
            .map(String::as_str),
        Some(LOOP_CLASS)
    );
    assert_eq!(character_classes(Some("thinking"), false).len(), 1);
    assert_eq!(character_classes(Some("idle"), true).len(), 1);
}

// ---------- proveedores ----------

#[test]
fn provider_labels_and_field_max_match_the_island() {
    let table = js_table("PROVIDER_LABELS");
    for (key, label) in &table {
        assert_eq!(provider_label(key), label, "{key}");
    }
    // Al revés: las claves de los brazos de `provider_label` (leídas del fuente) son las mismas de la isla.
    let body = &UI_TEXT_RS[UI_TEXT_RS
        .find("pub fn provider_label")
        .expect("provider_label")..];
    let body = &body[..body.find("other => other").expect("brazo final")];
    let mut rust_keys: Vec<&str> = body
        .lines()
        .filter_map(|l| l.split_once("=>"))
        .flat_map(|(keys, _)| keys.split('"').skip(1).step_by(2))
        .collect();
    let mut js_keys: Vec<&str> = table.iter().map(|(k, _)| k.as_str()).collect();
    rust_keys.sort_unstable();
    js_keys.sort_unstable();
    assert!(!rust_keys.is_empty());
    assert_eq!(rust_keys, js_keys);
    assert_eq!(provider_label("otro"), "otro");
    assert_eq!(FIELD_MAX.to_string(), js_const("FIELD_MAX"));
    assert_eq!(ALERT_MAX.to_string(), js_const("ALERT_MAX"));
    assert_eq!(model_label("a/"), "a/");
}

#[test]
fn provider_line_matches_the_island_cases_without_model() {
    let all = cases(include_str!(
        "../../../extension/dayana@andresdvst.github.io/tests/provider_cases.tsv"
    ));
    assert!(all.len() >= 10, "{all:?}");
    for c in all {
        let parsed: Option<Vec<(String, String, String)>> = match c[0].as_str() {
            "null" => None,
            "[]" => Some(Vec::new()),
            rows => Some(
                rows.split(';')
                    .map(|r| {
                        let f: Vec<String> = r.split('|').map(unescape).collect();
                        assert_eq!(f.len(), 3, "{r}");
                        // La isla no muestra el modelo: aquí va vacío.
                        (f[0].clone(), String::new(), f[2].clone())
                    })
                    .collect(),
            ),
        };
        let expected = if c[1] == "\"\"" { "" } else { &c[1] };
        assert_eq!(provider_line(parsed.as_deref()), expected, "{}", c[0]);
    }
}

// ---------- pista de voz y de desplazamiento ----------

#[test]
fn hints_match_the_island_texts() {
    assert_eq!(VOICE_HINT, js_const("VOICE_HINT"));
    assert_eq!(SCROLL_HINT, js_const("SCROLL_HINT"));
    assert_eq!(NO_MEMORY, js_const("NO_MEMORY"));
}

#[test]
fn voice_hint_matches_the_island_cases() {
    let all = cases(include_str!(
        "../../../extension/dayana@andresdvst.github.io/tests/voice_hint_cases.tsv"
    ));
    assert!(all.len() >= 30, "{}", all.len());
    for c in &all {
        assert_eq!(c.len(), 5, "{c:?}");
        let meet = (c[1] != "-").then(|| MeetWire::parse(&c[1]));
        let kind = match c[2].as_str() {
            "-" => None,
            "normal" => Some(CardKind::Normal),
            "sudo" => Some(CardKind::Sudo),
            _ => Some(CardKind::Unknown),
        };
        assert_eq!(
            voice_hint_visible(state(&c[0]), meet, kind, c[3] == "1"),
            c[4] == "1",
            "{c:?}"
        );
    }
}

#[test]
fn heard_state_matches_the_island_cases() {
    let all = cases(include_str!(
        "../../../extension/dayana@andresdvst.github.io/tests/heard_state_cases.tsv"
    ));
    assert!(!all.is_empty());
    for c in &all {
        assert_eq!(c.len(), 3, "{c:?}");
        let raw = (c[1] != "-").then_some(c[1].as_str());
        assert_eq!(heard_state(state(&c[0]), raw), state(&c[2]), "{c:?}");
    }
}

// ---------- avisos ----------

#[test]
fn alerts_view_matches_the_island_cases() {
    let all = cases(include_str!(
        "../../../extension/dayana@andresdvst.github.io/tests/alerts_cases.tsv"
    ));
    assert_eq!(all.len(), 20, "los mismos casos que exige model.test.js");
    for c in all {
        let rows = c[0].as_str();
        let parsed: Option<Vec<(u64, String, String)>> = match rows {
            "null" => None,
            "[]" => Some(Vec::new()),
            _ => Some(
                rows.split(';')
                    .map(|r| {
                        let f: Vec<String> = r.split('|').map(unescape).collect();
                        assert_eq!(f.len(), 3, "{r}");
                        let id = f[0].parse().unwrap_or_else(|e| panic!("{r}: {e}"));
                        (id, f[1].clone(), f[2].clone())
                    })
                    .collect(),
            ),
        };
        let v = alerts_view(parsed.as_deref());
        let expected = unescape(&c[1]);
        match expected.as_str() {
            "sin leer" => assert_eq!(v, AlertsView::Unavailable, "{rows}"),
            "ilegible" => assert_eq!(v, AlertsView::Malformed, "{rows}"),
            "vacío" => assert_eq!(v, AlertsView::List(Vec::new()), "{rows}"),
            _ => {
                let shown: Vec<String> = v
                    .items()
                    .iter()
                    .map(|i| {
                        let level = match i.level {
                            AlertLevel::Info => "info",
                            AlertLevel::Warn => "warn",
                        };
                        format!("{}|{level}|{}", i.id, i.label)
                    })
                    .collect();
                assert_eq!(shown.join(";"), expected, "{rows}");
                assert_eq!(v.badge(), Some(v.items().len()), "{rows}");
                assert_eq!(v.warn(), expected.contains("|warn|"), "{rows}");
            }
        }
    }
}

// ---------- saneado ----------

/// Cada punto de código de `unsafe_char_cases.tsv`: `strip_unsafe` deja lo seguro (y `\n`, `\t`) tal cual,
/// cambia por un espacio lo que la tabla marca `space` y quita lo que marca `drop` (la isla hace lo mismo).
#[test]
fn strip_unsafe_matches_the_island_unsafe_chars() {
    let cp = |t: &str| u32::from_str_radix(t.trim_start_matches("U+"), 16).expect("U+XXXX");
    let all = cases(include_str!(
        "../../../extension/dayana@andresdvst.github.io/tests/unsafe_char_cases.tsv"
    ));
    assert!(all.len() >= 25, "{}", all.len());
    let mut visited = 0_u32;
    for c in all {
        let (a, b) = match c[0].split_once('-') {
            Some((a, b)) => (cp(a), cp(b)),
            None => (cp(&c[0]), cp(&c[0])),
        };
        for ch in (a..=b).filter_map(char::from_u32) {
            visited += 1;
            let text = format!("a{ch}b");
            // La clase se valida antes de la excepción de \n y \t: una errata no puede pasar por ahí.
            let class = c[1].as_str();
            assert!(
                matches!(class, "safe" | "space" | "drop"),
                "clase desconocida «{class}» en la fila {}",
                c[0]
            );
            let expected = match class {
                "safe" => text.clone(),
                // Rust los conserva a propósito: la isla, de una sola línea, los pasa a espacio.
                _ if matches!(ch, '\n' | '\t') => text.clone(),
                "space" => "a b".to_owned(),
                _ => "ab".to_owned(),
            };
            assert_eq!(
                strip_unsafe(&text),
                expected,
                "{} U+{:04X}",
                c[0],
                ch as u32
            );
        }
    }
    assert!(visited >= 200, "{visited}");
    assert_eq!(strip_unsafe("a\u{AD}b"), "ab");
    assert_eq!(strip_unsafe("a\u{A0}b"), "a b");
}

#[test]
fn control_characters_are_stripped_and_one_line_joins_lines() {
    assert_eq!(strip_controls("a\u{1b}[0mb\n\t\u{202E}c"), "a[0mb\n\tc");
    assert_eq!(one_line("a\nb\tc\u{7}"), "a b c");
}
