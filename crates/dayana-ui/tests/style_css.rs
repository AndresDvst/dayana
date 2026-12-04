//! AR-25: el CSS de la ventana no puede traer selectores de fotograma que GTK rechace.
// shortcut: no carga el CSS con GTK porque la VPS no tiene pantalla (ni gtk4-broadwayd ni Xvfb),
// cambiarlo por un `gtk::CssProvider` con `parsing-error` cuando haya un backend sin pantalla.
#![cfg(target_os = "linux")]

const CSS: &str = include_str!("../src/window/style.css");

/// Los selectores (lo que va antes de `{`) de cada fotograma dentro de los `@keyframes`.
fn keyframe_selectors(css: &str) -> Vec<String> {
    let css = strip_comments(css);
    let mut out = Vec::new();
    let mut rest = css.as_str();
    while let Some(at) = rest.find("@keyframes") {
        let after = &rest[at..];
        let Some(open) = after.find('{') else { break };
        let mut depth = 1;
        let mut end = open + 1;
        let mut start = end;
        for (i, c) in after[open + 1..].char_indices() {
            match c {
                '{' => {
                    depth += 1;
                    if depth == 2 {
                        out.push(after[start..open + 1 + i].trim().to_string());
                    }
                }
                '}' => {
                    depth -= 1;
                    if depth == 1 {
                        start = open + 2 + i;
                    }
                    if depth == 0 {
                        end = open + 1 + i;
                        break;
                    }
                }
                _ => {}
            }
        }
        rest = &after[end..];
    }
    out
}

/// Quita los comentarios `/* … */`, que pueden nombrar `@keyframes` sin serlo.
fn strip_comments(css: &str) -> String {
    let mut out = String::new();
    let mut rest = css;
    while let Some(open) = rest.find("/*") {
        out.push_str(&rest[..open]);
        rest = rest[open + 2..]
            .find("*/")
            .map_or("", |close| &rest[open + 2 + close + 2..]);
    }
    out.push_str(rest);
    out
}

fn valid_selector(s: &str) -> bool {
    s == "from"
        || s == "to"
        || s.strip_suffix('%')
            .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit() || c == '.'))
}

#[test]
fn keyframe_selectors_are_single_and_valid() {
    let selectors = keyframe_selectors(CSS);
    assert!(
        !selectors.is_empty(),
        "el CSS debería tener algún @keyframes"
    );
    for s in &selectors {
        assert!(
            !s.contains(','),
            "GTK no admite comas en un fotograma: «{s}»"
        );
        assert!(valid_selector(s), "selector de fotograma no válido: «{s}»");
    }
}

#[test]
fn keyframe_parser_reads_selectors() {
    let css = "/* @keyframes z { 0%, 100% { } } */ @keyframes a { from { x: 1; } 50% { x: 2; } } \
               .b { y: 1; } @keyframes c { to { z: 1; } }";
    assert_eq!(keyframe_selectors(css), ["from", "50%", "to"]);
}
