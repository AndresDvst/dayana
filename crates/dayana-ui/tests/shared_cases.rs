//! Casos compartidos con la isla (extension/…/tests/*.tsv): las mismas reglas, leídas por las pruebas de
//! tests/shared.test.js, para que la copia en JS no diverja de la de Rust sin que nada falle.

#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

use dayana_common::dbus_api::WireState;
use dayana_common::is_unsafe_char;
use dayana_ui::{STATE_COLORS, state_color, state_view};
use std::path::PathBuf;

const STYLE_CSS: &str = include_str!("../src/window/style.css");

/// Las líneas de un .tsv de la isla (sin comentarios), partidas por el tabulador (mismo lector que `mb17a_g2::cases`
/// de window_view.rs, copiado para no chocar con él).
fn cases(name: &str) -> Vec<Vec<String>> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../extension/dayana@andresdvst.github.io/tests")
        .join(name);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    text.lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| l.split('\t').map(str::to_owned).collect())
        .collect()
}

/// El color de fondo que `style.css` da al `.dayana-dot` dentro de la clase `class` (o el base si no tiene regla).
fn dot_color(class: &str) -> String {
    let mut css = String::new();
    let mut rest = STYLE_CSS;
    while let Some(start) = rest.find("/*") {
        css.push_str(&rest[..start]);
        let end = rest[start..].find("*/").expect("comentario CSS sin cerrar");
        rest = &rest[start + end + 2..];
    }
    css.push_str(rest);
    let wanted = format!(".{class} .dayana-dot");
    let mut color = None;
    let mut base = None;
    for block in css.split('}') {
        let Some((selectors, body)) = block.split_once('{') else {
            continue;
        };
        let value = body
            .split(';')
            .find_map(|d| d.trim().strip_prefix("background-color:"))
            .map(|v| v.trim().to_owned());
        for sel in selectors.split(',').map(str::trim) {
            if sel == wanted {
                color = value.clone().or(color);
            } else if sel == ".dayana-dot" {
                base = value.clone().or(base);
            }
        }
    }
    color.or(base).expect("style.css sin color base del punto")
}

#[test]
fn state_colors_match_the_island_and_the_dot() {
    let all = cases("state_color_cases.tsv");
    for state in WireState::ALL {
        assert!(
            all.iter().any(|c| c[0] == state.as_str()),
            "falta {} en state_color_cases.tsv",
            state.as_str()
        );
    }
    assert_eq!(
        all.len(),
        WireState::ALL.len() + 2,
        "los 9 estados, «-» y «bogus»"
    );
    for c in &all {
        let (state, color, dot) = (c[0].as_str(), &c[1], &c[2]);
        assert!(STATE_COLORS.contains(&color.as_str()), "{state}: {color}");
        let wire = match state {
            "-" => None,
            s => Some(s),
        };
        assert_eq!(state_color(wire), color, "personaje de {state}");
        // La clase que aplica la ventana: «-» (desconectada) y «bogus» dan `dayana-unknown`, como en window/mod.rs.
        let class = state_view(state).class;
        assert_eq!(
            dot_color(&class).to_uppercase(),
            dot.to_uppercase(),
            "punto de {state}"
        );
    }
}

fn parse_cp(text: &str) -> u32 {
    let hex = text.strip_prefix("U+").unwrap_or_else(|| panic!("{text}"));
    u32::from_str_radix(hex, 16).unwrap_or_else(|e| panic!("{text}: {e}"))
}

#[test]
fn unsafe_chars_match_the_island() {
    let all = cases("unsafe_char_cases.tsv");
    let mut ranges = Vec::new();
    for c in &all {
        let unsafe_ = match c[1].as_str() {
            "unsafe" => true,
            "safe" => false,
            other => panic!("{other}"),
        };
        match c[0].split_once('-') {
            Some((a, b)) => {
                assert!(unsafe_, "un rango solo puede ser unsafe: {}", c[0]);
                ranges.push((parse_cp(a), parse_cp(b)));
            }
            None => {
                let ch = char::from_u32(parse_cp(&c[0])).expect("code point válido");
                assert_eq!(is_unsafe_char(ch), unsafe_, "{}", c[0]);
            }
        }
    }
    assert!(ranges.len() > 10);
    // Todo el espacio Unicode: lo inseguro es exactamente la unión de los rangos del archivo.
    let mut wrong = Vec::new();
    for cp in 0..=0x10FFFF_u32 {
        let Some(ch) = char::from_u32(cp) else {
            continue;
        };
        let listed = ranges.iter().any(|&(a, b)| (a..=b).contains(&cp));
        if is_unsafe_char(ch) != listed {
            wrong.push(format!("U+{cp:04X} (Rust dice {})", is_unsafe_char(ch)));
        }
    }
    assert!(
        wrong.is_empty(),
        "Rust y unsafe_char_cases.tsv divergen: {wrong:?}"
    );
}

/// A12b: el prefijo del aviso de la ventana es el de la isla (untyped_notice.tsv) y el del demonio
/// (`UNTYPED_RECIPIENT_NOTICE` de crates/dayana/src/policy/approval.rs, leído como texto porque
/// dayana-ui no depende de dayana).
#[test]
fn untyped_notice_matches_the_island_and_the_daemon() {
    let rows = cases("untyped_notice.tsv");
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(dayana_ui::UNTYPED_RECIPIENT_NOTICE, rows[0][0]);
    let daemon = include_str!("../../dayana/src/policy/approval.rs");
    let decl = format!(
        "pub const UNTYPED_RECIPIENT_NOTICE: &str = \"{}\";",
        dayana_ui::UNTYPED_RECIPIENT_NOTICE
    );
    assert!(daemon.contains(&decl), "el demonio no declara {decl}");
}
